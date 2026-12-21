//! 官网公告 → 新团队副本的每周增量解析
//!
//! 流程：
//! 1. 拉取官网公告列表（`get_customer_article_list`），只处理尚未扫描过的文章 ID；
//! 2. 逐篇取详情（`get_customer_article_detail`），从正文中解析「全新…团队秘境」块；
//! 3. 解析出的副本以 `is_static = 0` 写入 raids / raid_bosses，并在 `announcement_ingest` 记录来源；
//! 4. 已写进 `announcement_articles` 的文章不会再解析第二次（按公告去重、不重复解析）。
//!
//! 公告来源的副本与静态副本共用同一套 raids 表：用户可在「公告副本」面板查看、修改、删除。
//! 删除后 `announcement_ingest` 留痕且该文章已扫描，不会被重新入库。

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::time::Duration;

const LIST_API: &str = "https://jx3.xoyo.com/api.php?op=search_api&order=auto&action=get_customer_article_list&game=jx3&num=30&page=1";
const DETAIL_API_PREFIX: &str =
    "https://jx3.xoyo.com/api.php?op=search_api&action=get_customer_article_detail&game=jx3&kid=";
/// 两次自动扫描之间的最少间隔（秒）：每周一次。
const SCAN_INTERVAL_SECONDS: i64 = 7 * 24 * 3600;

/// 从公告正文解析出来的一个新团队副本
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedRaid {
    pub name: String,
    pub player_count: i64,
    pub difficulty: String,
    pub bosses: Vec<String>,
    pub entrance: String,
}

/// 扫描结果（`announcement_scan_now` 返回值）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementScanResult {
    pub articles_checked: usize,
    pub articles_parsed: usize,
    pub new_raids: usize,
    pub new_raid_names: Vec<String>,
    pub message: String,
}

/// 公告来源副本（前端「公告副本」面板展示用）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementIngestedRaid {
    pub article_id: String,
    pub article_title: String,
    pub article_time: String,
    pub raid_id: String,
    pub raid_name: String,
    pub difficulty: String,
    pub player_count: i64,
    pub notes: String,
    pub is_active: bool,
    pub ingested_at: String,
    pub boss_names: Vec<String>,
}

/// 公告同步状态
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementStatus {
    pub last_scan_at: String,
    pub last_message: String,
    pub ingested_count: i64,
    pub scanned_article_count: i64,
}

/// 创建公告解析相关表（`run_post_init_repairs` 中调用，幂等）
pub fn ensure_announcement_tables(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS announcement_scan_state (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            last_scan_at TEXT NOT NULL DEFAULT '',
            last_message TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS announcement_articles (
            article_id TEXT PRIMARY KEY,
            title TEXT NOT NULL DEFAULT '',
            published_at TEXT NOT NULL DEFAULT '',
            scanned_at TEXT NOT NULL DEFAULT '',
            new_raids INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS announcement_ingest (
            article_id TEXT NOT NULL,
            raid_id TEXT NOT NULL,
            raid_name TEXT NOT NULL,
            difficulty TEXT NOT NULL,
            player_count INTEGER NOT NULL,
            article_title TEXT NOT NULL DEFAULT '',
            article_time TEXT NOT NULL DEFAULT '',
            ingested_at TEXT NOT NULL DEFAULT '',
            PRIMARY KEY (article_id, raid_id)
        );
        "#,
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// 清理 `raid_bosses` 里同一副本下重复的首领行（历史 bug 遗留：公告来源副本保存后
/// 又与启动时补回的静态首领行叠加）。同名首领只保留一条，并按原顺序重新连续编号；
/// 没有重复时直接返回 0。幂等，可在每次启动时调用。
pub fn dedupe_raid_bosses(conn: &Connection) -> Result<usize, String> {
    let duplicate_names: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM (
                 SELECT raid_name, name FROM raid_bosses
                  GROUP BY raid_name, name HAVING COUNT(*) > 1
             )",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if duplicate_names == 0 {
        return Ok(0);
    }
    conn.execute_batch(
        r#"
        DELETE FROM raid_bosses
        WHERE rowid IN (
            SELECT rid FROM (
                SELECT rowid AS rid,
                       ROW_NUMBER() OVER (
                           PARTITION BY raid_name, name ORDER BY boss_order ASC, rowid ASC
                       ) AS rn
                  FROM raid_bosses
            ) WHERE rn > 1
        );
        WITH ordered AS (
            SELECT rowid AS rid,
                   ROW_NUMBER() OVER (PARTITION BY raid_name ORDER BY boss_order ASC, rowid ASC) AS rn
              FROM raid_bosses
        )
        UPDATE raid_bosses
           SET boss_order = (SELECT rn FROM ordered WHERE ordered.rid = raid_bosses.rowid)
         WHERE rowid IN (SELECT rid FROM ordered);
        "#,
    )
    .map_err(|e| e.to_string())?;
    Ok(duplicate_names as usize)
}

fn heading_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r"^\s*(?:\d+|[一二三四五六七八九十]+)\s*[、.．]\s*全新\s*(\d+)\s*人\s*(.+?)\s*团队秘境\s*[·・]\s*(.+?)\s*$",
        )
        .expect("公告标题正则无效")
    })
}

fn block_boundary_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"^\s*(?:\d+|[一二三四五六七八九十]+)\s*[、.．]")
            .expect("公告分块正则无效")
    })
}

/// 把公告 HTML 转成按行可读的纯文本。
pub fn html_to_text(html: &str) -> String {
    let break_re = regex::Regex::new(r"(?i)<\s*br\s*/?\s*>").expect("br 正则无效");
    let text = break_re.replace_all(html, "\n");
    let close_block_re =
        regex::Regex::new(r"(?i)</\s*(?:p|div|li|h\d|tr)\s*>").expect("块级标签正则无效");
    let text = close_block_re.replace_all(&text, "\n");
    let tag_re = regex::Regex::new(r"<[^>]+>").expect("清标签正则无效");
    let text = tag_re.replace_all(&text, "");
    let text = text
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace('\u{3000}', " ");
    text.lines()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_boss_names(rest: &str) -> Vec<String> {
    let bracket_re = regex::Regex::new(r"【([^【】]+)】").expect("首领正则无效");
    let names: Vec<String> = bracket_re
        .captures_iter(rest)
        .map(|c| c[1].trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if !names.is_empty() {
        return names;
    }
    // 没有【】时的兜底：按顿号拆分，去掉「一号首领」等前缀
    rest.split('、')
        .map(|part| {
            part.trim()
                .trim_start_matches([
                    '一', '二', '三', '四', '五', '六', '七', '八', '九', '十', '0', '1', '2', '3',
                    '4', '5', '6', '7', '8', '9',
                ])
                .trim_start_matches('号')
                .trim_start_matches("首领")
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// 从一篇公告正文（HTML 或纯文本均可）解析「全新…团队秘境」块。
///
/// 只认带「全新」的标题块：「全难度团队秘境·洛阳之战」「25人英雄模式团队秘境·洛阳之战」
/// 这类非全新（削弱/调整）块不会被当作新副本。
pub fn parse_new_raids(content: &str) -> Vec<ParsedRaid> {
    let text = if content.contains('<') {
        html_to_text(content)
    } else {
        content.to_string()
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<ParsedRaid> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if let Some(caps) = heading_regex().captures(lines[i]) {
            let player_count: i64 = caps
                .get(1)
                .map(|m| m.as_str())
                .unwrap_or("0")
                .parse()
                .unwrap_or(0);
            let difficulty_raw = caps.get(2).map(|m| m.as_str()).unwrap_or("");
            let difficulty = difficulty_raw
                .trim()
                .trim_end_matches("模式")
                .trim()
                .to_string();
            let name = caps
                .get(3)
                .map(|m| m.as_str().trim().to_string())
                .unwrap_or_default();
            let mut bosses: Vec<String> = Vec::new();
            let mut entrance = String::new();
            let mut j = i + 1;
            while j < lines.len() && !block_boundary_regex().is_match(lines[j]) {
                let line = lines[j].trim();
                if let Some(rest) = line
                    .strip_prefix("·秘境首领：")
                    .or_else(|| line.strip_prefix("秘境首领："))
                {
                    bosses = extract_boss_names(rest);
                } else if let Some(rest) = line
                    .strip_prefix("·秘境入口：")
                    .or_else(|| line.strip_prefix("秘境入口："))
                {
                    entrance = rest.trim().to_string();
                }
                j += 1;
            }
            if !name.is_empty() && player_count > 0 {
                out.push(ParsedRaid {
                    name,
                    player_count,
                    difficulty,
                    bosses,
                    entrance,
                });
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn now_text() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// 取当前赛季的 id 与版本名（作为公告副本的归属）
fn current_season(conn: &Connection) -> Option<(i64, String)> {
    conn.query_row(
        "SELECT s.id, COALESCE(gv.name, '') FROM seasons s LEFT JOIN game_versions gv ON gv.id = s.version_id ORDER BY s.sort_order DESC LIMIT 1",
        [],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
    )
    .optional()
    .ok()
    .flatten()
}

/// 把一篇公告解析出的副本写入 raids / raid_bosses（幂等）。
///
/// 返回实际新入库的副本数：raid 已存在（同名同难度同人数）视为已存在，跳过。
pub fn ingest_parsed_raids(
    conn: &mut Connection,
    article_id: &str,
    article_title: &str,
    article_time: &str,
    parsed: &[ParsedRaid],
) -> Result<usize, String> {
    if parsed.is_empty() {
        return Ok(0);
    }
    let season = current_season(conn);
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut inserted = 0usize;
    for raid in parsed {
        let raid_id = format!("{}人{}{}", raid.player_count, raid.difficulty, raid.name);
        let exists: Option<String> = tx
            .query_row(
                "SELECT id FROM raids WHERE id = ?1",
                params![raid_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if exists.is_some() {
            continue;
        }
        tx.execute(
            "INSERT INTO raids (id, name, difficulty, player_count, version, notes, is_active, is_static, season_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 0, ?7)",
            params![
                raid_id,
                raid.name,
                raid.difficulty,
                raid.player_count,
                season.as_ref().map(|s| s.1.as_str()).unwrap_or(""),
                format!("秘境入口：{}", raid.entrance),
                season.as_ref().map(|s| s.0),
            ],
        )
        .map_err(|e| e.to_string())?;
        let mut seen_bosses: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut boss_order = 0i64;
        for boss in &raid.bosses {
            if boss.is_empty() || !seen_bosses.insert(boss.to_string()) {
                continue;
            }
            boss_order += 1;
            tx.execute(
                "INSERT OR IGNORE INTO raid_bosses (raid_name, boss_id, name, boss_order) VALUES (?1, ?2, ?3, ?4)",
                params![
                    raid.name,
                    format!("announce_{}_{}", article_id, boss_order),
                    boss,
                    boss_order
                ],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO announcement_ingest
                (article_id, raid_id, raid_name, difficulty, player_count, article_title, article_time, ingested_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                article_id,
                raid_id,
                raid.name,
                raid.difficulty,
                raid.player_count,
                article_title,
                article_time,
                now_text()
            ],
        )
        .map_err(|e| e.to_string())?;
        inserted += 1;
    }
    tx.execute(
        "INSERT OR REPLACE INTO announcement_articles (article_id, title, published_at, scanned_at, new_raids)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![article_id, article_title, article_time, now_text(), inserted as i64],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    if inserted > 0 {
        crate::mingyi::drop_scanner::invalidate_raids_cache();
    }
    Ok(inserted)
}

/// 记录「扫描过但没解析出新副本」的文章，避免下次重复解析。
fn mark_article_scanned(
    conn: &Connection,
    article_id: &str,
    title: &str,
    published_at: &str,
    new_raids: i64,
) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO announcement_articles (article_id, title, published_at, scanned_at, new_raids)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![article_id, title, published_at, now_text(), new_raids],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn article_scanned(conn: &Connection, article_id: &str) -> Result<bool, String> {
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM announcement_articles WHERE article_id = ?1",
            params![article_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    Ok(n > 0)
}

/// 拉取公告列表并返回 (id, title, asktime) 列表
fn fetch_article_list(
    client: &reqwest::blocking::Client,
) -> Result<Vec<(String, String, String)>, String> {
    let body = client
        .get(LIST_API)
        .send()
        .map_err(|e| format!("获取公告列表失败：{}", e))?
        .error_for_status()
        .map_err(|e| format!("获取公告列表失败：{}", e))?
        .text()
        .map_err(|e| format!("读取公告列表失败：{}", e))?;
    let body = body.trim_start_matches('\u{feff}');
    let json: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("解析公告列表失败：{}", e))?;
    let list = json["data"]["list"].as_array().cloned().unwrap_or_default();
    let mut out = Vec::new();
    for item in list {
        let id = match item["id"].as_i64() {
            Some(v) => v.to_string(),
            None => item["id"].as_str().unwrap_or("").to_string(),
        };
        if id.is_empty() {
            continue;
        }
        let title = item["title"].as_str().unwrap_or("").to_string();
        let time = item["asktime"].as_str().unwrap_or("").to_string();
        out.push((id, title, time));
    }
    Ok(out)
}

fn fetch_article_content(
    client: &reqwest::blocking::Client,
    article_id: &str,
) -> Result<String, String> {
    let url = format!("{}{}", DETAIL_API_PREFIX, article_id);
    let body = client
        .get(&url)
        .send()
        .map_err(|e| format!("获取公告详情失败：{}", e))?
        .error_for_status()
        .map_err(|e| format!("获取公告详情失败：{}", e))?
        .text()
        .map_err(|e| format!("读取公告详情失败：{}", e))?;
    let body = body.trim_start_matches('\u{feff}');
    let json: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("解析公告详情失败：{}", e))?;
    Ok(json["data"]["content"].as_str().unwrap_or("").to_string())
}

/// 执行一次完整扫描（阻塞网络请求，供命令与后台线程复用）。
pub fn scan_blocking() -> Result<AnnouncementScanResult, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let list = fetch_article_list(&client)?;
    let mut conn = crate::db::init_db().map_err(|e| e.to_string())?;
    let mut result = AnnouncementScanResult::default();
    let mut checked = 0usize;
    let mut parsed = 0usize;
    let mut total_new = 0usize;
    let mut names = Vec::new();
    for (id, title, time) in list.iter().take(30) {
        if article_scanned(&conn, id)? {
            continue;
        }
        checked += 1;
        match fetch_article_content(&client, id) {
            Ok(content) => {
                let raids = parse_new_raids(&content);
                if raids.is_empty() {
                    mark_article_scanned(&conn, id, title, time, 0)?;
                } else {
                    parsed += 1;
                    let n = ingest_parsed_raids(&mut conn, id, title, time, &raids)?;
                    total_new += n;
                    for r in &raids {
                        names.push(format!("{}人{}{}", r.player_count, r.difficulty, r.name));
                    }
                    if n == 0 {
                        // 全部已存在（如静态数据已补录），也要把文章记为已扫描
                        mark_article_scanned(&conn, id, title, time, 0)?;
                    }
                }
            }
            Err(e) => {
                log::warn!("[公告解析] 文章 {} 获取失败：{}", id, e);
            }
        }
    }
    result.articles_checked = checked;
    result.articles_parsed = parsed;
    result.new_raids = total_new;
    result.new_raid_names = names;
    result.message = if checked == 0 {
        "没有新公告".to_string()
    } else {
        format!("检查 {} 篇公告，新入库 {} 个副本", checked, total_new)
    };
    let now = now_text();
    conn.execute(
        "INSERT INTO announcement_scan_state (id, last_scan_at, last_message) VALUES (1, ?1, ?2)
         ON CONFLICT(id) DO UPDATE SET last_scan_at = excluded.last_scan_at, last_message = excluded.last_message",
        params![now, result.message],
    )
    .map_err(|e| e.to_string())?;
    Ok(result)
}

#[tauri::command]
pub async fn announcement_scan_now() -> Result<AnnouncementScanResult, String> {
    tauri::async_runtime::spawn_blocking(scan_blocking)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn announcement_get_status() -> Result<AnnouncementStatus, String> {
    let conn = crate::db::init_db().map_err(|e| e.to_string())?;
    let (last_scan_at, last_message): (String, String) = conn
        .query_row(
            "SELECT last_scan_at, last_message FROM announcement_scan_state WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let ingested_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM announcement_ingest", [], |r| r.get(0))
        .unwrap_or(0);
    let scanned_article_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM announcement_articles", [], |r| {
            r.get(0)
        })
        .unwrap_or(0);
    Ok(AnnouncementStatus {
        last_scan_at,
        last_message,
        ingested_count,
        scanned_article_count,
    })
}

#[tauri::command]
pub fn announcement_get_ingested() -> Result<Vec<AnnouncementIngestedRaid>, String> {
    let conn = crate::db::init_db().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT i.article_id, i.article_title, i.article_time, i.raid_id, i.raid_name,
                    i.difficulty, i.player_count, COALESCE(r.notes, ''), COALESCE(r.is_active, 1), i.ingested_at
             FROM announcement_ingest i
             LEFT JOIN raids r ON r.id = i.raid_id
             ORDER BY i.ingested_at DESC, i.raid_name ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(AnnouncementIngestedRaid {
                article_id: row.get(0)?,
                article_title: row.get(1)?,
                article_time: row.get(2)?,
                raid_id: row.get(3)?,
                raid_name: row.get(4)?,
                difficulty: row.get(5)?,
                player_count: row.get(6)?,
                notes: row.get(7)?,
                is_active: row.get::<_, i64>(8)? != 0,
                ingested_at: row.get(9)?,
                boss_names: Vec::new(),
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out: Vec<AnnouncementIngestedRaid> = rows.filter_map(|r| r.ok()).collect();
    for item in &mut out {
        let mut bs = conn
            .prepare("SELECT name FROM raid_bosses WHERE raid_name = ?1 ORDER BY boss_order ASC")
            .map_err(|e| e.to_string())?;
        let names = bs
            .query_map(params![item.raid_name], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut seen = std::collections::HashSet::new();
        item.boss_names = names
            .filter_map(|r| r.ok())
            .filter(|name| seen.insert(name.clone()))
            .collect();
    }
    Ok(out)
}

/// 删除一个公告来源的副本（只能删 `announcement_ingest` 中记录的、非静态副本）
#[tauri::command]
pub fn announcement_delete_ingested(article_id: String, raid_id: String) -> Result<(), String> {
    let mut conn = crate::db::init_db().map_err(|e| e.to_string())?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let (raid_name, is_static): (String, i64) = tx
        .query_row(
            "SELECT r.name, COALESCE(r.is_static, 0) FROM raids r WHERE r.id = ?1",
            params![raid_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "找不到要删除的副本".to_string())?;
    if is_static != 0 {
        return Err("预制副本不能通过公告入口删除".to_string());
    }
    tx.execute("DELETE FROM raids WHERE id = ?1", params![raid_id])
        .map_err(|e| e.to_string())?;
    let remaining: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM raids WHERE name = ?1",
            params![raid_name],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if remaining == 0 {
        tx.execute(
            "DELETE FROM raid_bosses WHERE raid_name = ?1",
            params![raid_name],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.execute(
        "DELETE FROM announcement_ingest WHERE article_id = ?1 AND raid_id = ?2",
        params![article_id, raid_id],
    )
    .map_err(|e| e.to_string())?;

    // 测试版：预置副本走公告入口删除时同样写墓碑，避免下次启动被复活
    #[cfg(feature = "test-build")]
    crate::test_seed::record_removed(&tx, &raid_id)?;

    tx.commit().map_err(|e| e.to_string())?;
    crate::mingyi::drop_scanner::invalidate_raids_cache();
    Ok(())
}

/// 修改公告来源副本「通用内容」的参数。
///
/// 同一个副本的多个难度共用 副本名 / 首领 / 备注：一次修改作用于该副本下的全部难度。
/// 难度本身不能改，只能整条新增（`announcement_add_difficulty`）或删除（`announcement_delete_ingested`）。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateIngestedRaidArgs {
    /// 该副本下的全部难度行 id（同属一个副本名）
    pub raid_ids: Vec<String>,
    pub name: String,
    pub notes: String,
    pub boss_names: Vec<String>,
}

fn validate_difficulty_args(difficulty: &str, player_count: i64) -> Result<(), String> {
    if !matches!(difficulty, "普通" | "英雄" | "挑战") {
        return Err("难度只能是普通、英雄或挑战".to_string());
    }
    if player_count != 10 && player_count != 25 {
        return Err("人数只能是 10 或 25".to_string());
    }
    Ok(())
}

/// 修改公告来源副本的通用内容（副本名 / 首领 / 备注），对该副本下的全部难度生效。
///
/// 名称是 raids 主键的一部分（`{人数}人{难度}{名称}`）：改名会在同一事务内
/// 换掉该副本下每个难度的 id，并同步 announcement_ingest 的指向。
pub fn update_ingested_with_conn(
    conn: &mut Connection,
    args: &UpdateIngestedRaidArgs,
) -> Result<(), String> {
    let name = args.name.trim().to_string();
    if name.is_empty() {
        return Err("副本名称不能为空".to_string());
    }
    if args.raid_ids.is_empty() {
        return Err("找不到要修改的副本".to_string());
    }
    let tx = conn.transaction().map_err(|e| e.to_string())?;

    // 该副本下的全部难度行：通用内容的修改对它们整体生效
    let mut members: Vec<(String, String, i64)> = Vec::with_capacity(args.raid_ids.len());
    let mut old_name = String::new();
    for raid_id in &args.raid_ids {
        let row: Option<(String, String, i64, i64)> = tx
            .query_row(
                "SELECT name, difficulty, player_count, COALESCE(is_static, 0) FROM raids WHERE id = ?1",
                params![raid_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((raid_name, difficulty, player_count, is_static)) = row else {
            return Err("找不到要修改的副本".to_string());
        };
        if is_static != 0 {
            return Err("预制副本不能通过公告入口修改".to_string());
        }
        if old_name.is_empty() {
            old_name = raid_name.clone();
        } else if old_name != raid_name {
            return Err("只能同时修改同一个副本下的难度".to_string());
        }
        members.push((raid_id.clone(), difficulty, player_count));
    }

    // 改名后的新 id 若已被别的副本占用，先报冲突
    for (raid_id, difficulty, player_count) in &members {
        let new_id = format!("{}人{}{}", player_count, difficulty, name);
        if &new_id != raid_id && !args.raid_ids.iter().any(|id| id == &new_id) {
            let clash: Option<String> = tx
                .query_row("SELECT id FROM raids WHERE id = ?1", params![new_id], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(|e| e.to_string())?;
            if clash.is_some() {
                return Err(format!("已存在同名副本：{}", new_id));
            }
        }
    }

    let article_id: String = tx
        .query_row(
            "SELECT article_id FROM announcement_ingest WHERE raid_id = ?1 LIMIT 1",
            params![&args.raid_ids[0]],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();

    for (raid_id, difficulty, player_count) in &members {
        let new_id = format!("{}人{}{}", player_count, difficulty, name);
        if &new_id == raid_id {
            tx.execute(
                "UPDATE raids SET name = ?1, notes = ?2 WHERE id = ?3",
                params![name, args.notes, raid_id],
            )
            .map_err(|e| e.to_string())?;
        } else {
            // 原地更新主键，保留原 rowid：改名后副本的排列顺序不能变
            // （旧实现 INSERT 新行 + DELETE 旧行会把整组顶到表末尾）。
            tx.execute(
                "UPDATE raids SET id = ?1, name = ?2, notes = ?3 WHERE id = ?4",
                params![new_id, name, args.notes, raid_id],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "UPDATE announcement_ingest SET raid_id = ?1, raid_name = ?2 WHERE raid_id = ?3",
                params![new_id, name, raid_id],
            )
            .map_err(|e| e.to_string())?;
            // 测试版：改名会换 id，旧 id 要立墓碑，否则下次启动会被静态预置补回来
            #[cfg(feature = "test-build")]
            crate::test_seed::record_retired_id(&tx, raid_id)?;
        }
        // 测试版：改回一个曾经删过的 id 时，清掉墓碑，避免又被启动逻辑删掉
        #[cfg(feature = "test-build")]
        crate::test_seed::clear_tombstone(&tx, &new_id)?;
        tx.execute(
            "UPDATE announcement_ingest SET raid_name = ?1 WHERE raid_id = ?2",
            params![name, new_id],
        )
        .map_err(|e| e.to_string())?;
    }

    // 旧名称不再被任何副本引用时清掉它的首领行，避免留下孤儿数据
    if old_name != name {
        let still_used: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM raids WHERE name = ?1",
                params![old_name],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if still_used == 0 {
            tx.execute(
                "DELETE FROM raid_bosses WHERE raid_name = ?1",
                params![old_name],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    tx.execute(
        "DELETE FROM raid_bosses WHERE raid_name = ?1",
        params![name],
    )
    .map_err(|e| e.to_string())?;
    // 首领名可能从历史重复数据里带回重复项：写入前按名称去重并连续重排，避免
    // 同一个名字被多条 boss_id 不同的行放大。
    let mut seen_bosses: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut boss_order = 0i64;
    for boss in &args.boss_names {
        let boss = boss.trim();
        if boss.is_empty() || !seen_bosses.insert(boss.to_string()) {
            continue;
        }
        boss_order += 1;
        tx.execute(
            "INSERT INTO raid_bosses (raid_name, boss_id, name, boss_order) VALUES (?1, ?2, ?3, ?4)",
            params![
                name,
                format!("announce_{}_{}", article_id, boss_order),
                boss,
                boss_order
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    crate::mingyi::drop_scanner::invalidate_raids_cache();
    Ok(())
}

#[tauri::command]
pub fn announcement_update_ingested(args: UpdateIngestedRaidArgs) -> Result<(), String> {
    let mut conn = crate::db::init_db().map_err(|e| e.to_string())?;
    update_ingested_with_conn(&mut conn, &args)
}

/// 给公告来源副本新增一个难度
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddIngestedDifficultyArgs {
    /// 该副本下任意一条难度行（用来取副本名、版本、赛季与公告来源）
    pub raid_id: String,
    pub difficulty: String,
    pub player_count: i64,
}

/// 新增难度时从 raids 表读出的副本基础字段：
/// (名称, 版本, 赛季 id, 是否预制, 备注, 是否启用)
type RaidRowForDifficulty = (String, Option<String>, Option<i64>, i64, String, i64);

/// 新增一个难度行：复制该副本的副本名 / 版本 / 赛季 / 备注 / 启用状态，
/// 并沿用同组已有的公告来源记录。成功返回新难度行的 id。
pub fn add_difficulty_with_conn(
    conn: &mut Connection,
    args: &AddIngestedDifficultyArgs,
) -> Result<String, String> {
    validate_difficulty_args(&args.difficulty, args.player_count)?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let row: Option<RaidRowForDifficulty> = tx
        .query_row(
            "SELECT name, version, season_id, COALESCE(is_static, 0), COALESCE(notes, ''), COALESCE(is_active, 1)
               FROM raids WHERE id = ?1",
            params![args.raid_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((name, version, season_id, is_static, notes, is_active)) = row else {
        return Err("找不到要添加难度的副本".to_string());
    };
    if is_static != 0 {
        return Err("预制副本不能通过公告入口修改".to_string());
    }
    let new_id = format!("{}人{}{}", args.player_count, args.difficulty, name);
    let exists: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM raids WHERE id = ?1",
            params![new_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if exists > 0 {
        return Err(format!(
            "该难度已存在：{}人{}",
            args.player_count, args.difficulty
        ));
    }
    let source: Option<(String, String, String)> = tx
        .query_row(
            "SELECT article_id, article_title, article_time FROM announcement_ingest WHERE raid_id = ?1 LIMIT 1",
            params![args.raid_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((article_id, article_title, article_time)) = source else {
        return Err("这个副本不是公告来源副本，不能新增难度".to_string());
    };

    tx.execute(
        "INSERT INTO raids (id, name, difficulty, player_count, version, notes, is_active, is_static, season_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8)",
        params![new_id, name, args.difficulty, args.player_count, version, notes, is_active, season_id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT OR REPLACE INTO announcement_ingest
            (article_id, raid_id, raid_name, difficulty, player_count, article_title, article_time, ingested_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![article_id, new_id, name, args.difficulty, args.player_count, article_title, article_time, now_text()],
    )
    .map_err(|e| e.to_string())?;

    // 测试版：新增的 id 若曾被打过墓碑，先清掉，避免下次启动又被删除
    #[cfg(feature = "test-build")]
    crate::test_seed::clear_tombstone(&tx, &new_id)?;

    tx.commit().map_err(|e| e.to_string())?;
    crate::mingyi::drop_scanner::invalidate_raids_cache();
    Ok(new_id)
}

#[tauri::command]
pub fn announcement_add_difficulty(args: AddIngestedDifficultyArgs) -> Result<String, String> {
    let mut conn = crate::db::init_db().map_err(|e| e.to_string())?;
    add_difficulty_with_conn(&mut conn, &args)
}

/// 每周自动扫描：启动后先等 60 秒，之后每 6 小时检查一次是否已过 7 天。
pub fn start_weekly_scan() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(60));
        loop {
            let due = match crate::db::init_db() {
                Ok(conn) => {
                    let last: String = conn
                        .query_row(
                            "SELECT last_scan_at FROM announcement_scan_state WHERE id = 1",
                            [],
                            |r| r.get(0),
                        )
                        .optional()
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    if last.is_empty() {
                        true
                    } else {
                        chrono::NaiveDateTime::parse_from_str(&last, "%Y-%m-%d %H:%M:%S")
                            .map(|t| {
                                chrono::Local::now()
                                    .naive_local()
                                    .signed_duration_since(t)
                                    .num_seconds()
                                    >= SCAN_INTERVAL_SECONDS
                            })
                            .unwrap_or(true)
                    }
                }
                Err(_) => false,
            };
            if due {
                match scan_blocking() {
                    Ok(r) => log::info!("[公告解析] 自动扫描完成：{}", r.message),
                    Err(e) => log::warn!("[公告解析] 自动扫描失败：{}", e),
                }
            }
            std::thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const FUTU_BLOCK: &str = r#"
<p><span>【更新内容】</span></p>
<p><span>◎ 秘境</span></p>
<p><span>1、全新25人挑战模式团队秘境·浮屠寂庐</span></p>
<p><span>·狼牙盘踞洛阳期间，于城下秘密修筑了一座规模庞大的机关军械研制中枢：浮屠寂庐。</span></p>
<p><span>·秘境入口：陕州</span></p>
<p><span>·秘境首领：一号首领【东方未暝】、二号首领【安婉儿】</span></p>
<p><span>·秘境模式：25人挑战模式</span></p>
<p><span>·25人挑战浮屠寂庐团队秘境一号首领开放时间：12月18日20:00</span></p>
<p><span>2、全难度团队秘境·洛阳之战</span></p>
<p><span>·在与首领“伊曼·寂夜”和“伊曼·逐焰”的战斗中，降低了招式伤害。</span></p>
<p><span>3、25人英雄模式团队秘境·洛阳之战</span></p>
"#;

    #[test]
    fn parse_new_raids_finds_futu_jilu_from_html() {
        let raids = parse_new_raids(FUTU_BLOCK);
        assert_eq!(raids.len(), 1);
        assert_eq!(raids[0].name, "浮屠寂庐");
        assert_eq!(raids[0].player_count, 25);
        assert_eq!(raids[0].difficulty, "挑战");
        assert_eq!(raids[0].bosses, vec!["东方未暝", "安婉儿"]);
        assert_eq!(raids[0].entrance, "陕州");
    }

    #[test]
    fn parse_new_raids_ignores_adjustment_blocks() {
        let text = "1、全难度团队秘境·洛阳之战\n·秘境入口：洛阳城\n·秘境首领：一号首领【伊曼·寂夜】\n2、25人英雄模式团队秘境·洛阳之战\n·秘境首领：一号首领【阿史那承庆】";
        assert!(parse_new_raids(text).is_empty());
    }

    #[test]
    fn parse_new_raids_multiple_blocks() {
        let text = "1、全新25人挑战模式团队秘境·浮屠寂庐\n·秘境入口：陕州\n·秘境首领：一号首领【东方未暝】、二号首领【安婉儿】\n2、全新10人普通模式团队秘境·测试秘境\n·秘境入口：长安\n·秘境首领：一号首领【张三】";
        let raids = parse_new_raids(text);
        assert_eq!(raids.len(), 2);
        assert_eq!(raids[1].name, "测试秘境");
        assert_eq!(raids[1].difficulty, "普通");
        assert_eq!(raids[1].player_count, 10);
        assert_eq!(raids[1].bosses, vec!["张三"]);
    }

    fn setup_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE raids (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, difficulty TEXT NOT NULL DEFAULT '普通',
                player_count INTEGER NOT NULL DEFAULT 25, version TEXT, notes TEXT,
                is_active INTEGER DEFAULT 1, is_static INTEGER DEFAULT 0, season_id INTEGER
            );
            CREATE TABLE raid_bosses (
                raid_name TEXT NOT NULL, boss_id TEXT NOT NULL, name TEXT NOT NULL,
                boss_order INTEGER NOT NULL, PRIMARY KEY (raid_name, boss_id)
            );
            CREATE TABLE seasons (id INTEGER PRIMARY KEY, name TEXT, version_id INTEGER, sort_order INTEGER);
            CREATE TABLE game_versions (id INTEGER PRIMARY KEY, name TEXT);
            INSERT INTO game_versions (id, name) VALUES (1, '苍生铸世');
            INSERT INTO seasons (id, name, version_id, sort_order) VALUES (1, '苍生铸世', 1, 6);
            "#,
        )
        .unwrap();
        ensure_announcement_tables(&conn).unwrap();
        conn
    }

    #[test]
    fn ingest_twice_does_not_duplicate() {
        let mut conn = setup_conn();
        let parsed = parse_new_raids(FUTU_BLOCK);
        assert_eq!(
            ingest_parsed_raids(
                &mut conn,
                "1335992",
                "测试公告",
                "2026-12-12 10:00:00",
                &parsed
            )
            .unwrap(),
            1
        );
        assert_eq!(
            ingest_parsed_raids(
                &mut conn,
                "1335992",
                "测试公告",
                "2026-12-12 10:00:00",
                &parsed
            )
            .unwrap(),
            0
        );
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM raids", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        let boss_n: i64 = conn
            .query_row("SELECT COUNT(*) FROM raid_bosses", [], |r| r.get(0))
            .unwrap();
        assert_eq!(boss_n, 2);
        let (is_static, version): (i64, String) = conn
            .query_row(
                "SELECT is_static, version FROM raids WHERE id = '25人挑战浮屠寂庐'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(is_static, 0);
        assert_eq!(version, "苍生铸世");
    }

    #[test]
    fn ingest_dedupes_repeated_boss_names() {
        let mut conn = setup_conn();
        let parsed = vec![ParsedRaid {
            name: "洛阳之战".to_string(),
            player_count: 10,
            difficulty: "普通".to_string(),
            bosses: vec![
                "突利和顺".to_string(),
                "突利和顺".to_string(),
                "田承嗣".to_string(),
            ],
            entrance: "洛阳城".to_string(),
        }];
        assert_eq!(
            ingest_parsed_raids(
                &mut conn,
                "1335993",
                "测试公告",
                "2026-12-12 10:00:00",
                &parsed
            )
            .unwrap(),
            1
        );
        let rows: Vec<(String, i64)> = conn
            .prepare("SELECT name, boss_order FROM raid_bosses WHERE raid_name = '洛阳之战' ORDER BY boss_order")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(
            rows,
            vec![("突利和顺".to_string(), 1), ("田承嗣".to_string(), 2)]
        );
    }

    #[test]
    fn article_scanned_prevents_repeat() {
        let conn = setup_conn();
        mark_article_scanned(&conn, "1335992", "测试公告", "2026-12-12 10:00:00", 0).unwrap();
        assert!(article_scanned(&conn, "1335992").unwrap());
        assert!(!article_scanned(&conn, "9999999").unwrap());
    }

    fn ingest_futu(conn: &mut Connection) -> String {
        let parsed = parse_new_raids(FUTU_BLOCK);
        ingest_parsed_raids(conn, "1335992", "测试公告", "2026-12-12 10:00:00", &parsed).unwrap();
        "25人挑战浮屠寂庐".to_string()
    }

    #[test]
    fn update_renames_raid_and_keeps_season() {
        let mut conn = setup_conn();
        let raid_id = ingest_futu(&mut conn);
        let rowid_before: i64 = conn
            .query_row("SELECT rowid FROM raids WHERE id = ?1", [&raid_id], |r| {
                r.get(0)
            })
            .unwrap();
        update_ingested_with_conn(
            &mut conn,
            &UpdateIngestedRaidArgs {
                raid_ids: vec![raid_id],
                name: "浮屠寂庐·改".to_string(),
                notes: "秘境入口：陕州".to_string(),
                boss_names: vec![
                    "东方未暝".to_string(),
                    "安婉儿".to_string(),
                    "三号首领".to_string(),
                ],
            },
        )
        .unwrap();

        let (name, season_id, version, is_active): (String, Option<i64>, String, i64) = conn
            .query_row(
                "SELECT name, season_id, version, is_active FROM raids WHERE id = '25人挑战浮屠寂庐·改'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(name, "浮屠寂庐·改");
        assert_eq!(season_id, Some(1));
        assert_eq!(version, "苍生铸世");
        assert_eq!(is_active, 1);
        let old: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM raids WHERE id = '25人挑战浮屠寂庐'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old, 0);
        let bosses: Vec<String> = conn
            .prepare(
                "SELECT name FROM raid_bosses WHERE raid_name = '浮屠寂庐·改' ORDER BY boss_order",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(bosses, vec!["东方未暝", "安婉儿", "三号首领"]);
        let (ingest_raid_id, ingest_name): (String, String) = conn
            .query_row(
                "SELECT raid_id, raid_name FROM announcement_ingest WHERE article_id = '1335992'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(ingest_raid_id, "25人挑战浮屠寂庐·改");
        assert_eq!(ingest_name, "浮屠寂庐·改");
        let rowid_after: i64 = conn
            .query_row(
                "SELECT rowid FROM raids WHERE id = '25人挑战浮屠寂庐·改'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            rowid_after, rowid_before,
            "改名应原地更新主键，rowid 不变，副本排序不会跳"
        );
    }

    #[test]
    fn update_applies_to_all_difficulties_of_raid() {
        let mut conn = setup_conn();
        let raid_id = ingest_futu(&mut conn);
        let new_id = add_difficulty_with_conn(
            &mut conn,
            &AddIngestedDifficultyArgs {
                raid_id: raid_id.clone(),
                difficulty: "普通".to_string(),
                player_count: 25,
            },
        )
        .unwrap();
        assert_eq!(new_id, "25人普通浮屠寂庐");

        update_ingested_with_conn(
            &mut conn,
            &UpdateIngestedRaidArgs {
                raid_ids: vec![raid_id, new_id],
                name: "浮屠寂庐·改".to_string(),
                notes: String::new(),
                boss_names: vec!["东方未暝".to_string()],
            },
        )
        .unwrap();

        let ids: Vec<String> = conn
            .prepare("SELECT id FROM raids ORDER BY player_count, difficulty")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"25人普通浮屠寂庐·改".to_string()));
        assert!(ids.contains(&"25人挑战浮屠寂庐·改".to_string()));
        let ingest_n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM announcement_ingest WHERE raid_name = '浮屠寂庐·改'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ingest_n, 2, "两个难度行的公告来源记录都要跟着改名");
    }

    #[test]
    fn update_dedupes_repeated_boss_names() {
        let mut conn = setup_conn();
        let raid_id = ingest_futu(&mut conn);
        update_ingested_with_conn(
            &mut conn,
            &UpdateIngestedRaidArgs {
                raid_ids: vec![raid_id],
                name: "浮屠寂庐".to_string(),
                notes: String::new(),
                boss_names: vec![
                    "东方未暝".to_string(),
                    "东方未暝".to_string(),
                    "安婉儿".to_string(),
                ],
            },
        )
        .unwrap();

        let rows: Vec<(String, i64)> = conn
            .prepare("SELECT name, boss_order FROM raid_bosses WHERE raid_name = '浮屠寂庐' ORDER BY boss_order")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![("东方未暝".to_string(), 1), ("安婉儿".to_string(), 2)]
        );
    }

    #[test]
    fn dedupe_raid_bosses_collapses_duplicates_and_renumbers() {
        let conn = setup_conn();
        conn.execute_batch(
            "INSERT INTO raid_bosses (raid_name, boss_id, name, boss_order) VALUES
                ('洛阳之战', 'announce_x_1', '突利和顺', 1),
                ('洛阳之战', 'luoyangzhizhan_1', '突利和顺', 1),
                ('洛阳之战', 'announce_x_2', '田承嗣', 2),
                ('洛阳之战', 'announce_x_3', '突利和顺', 3);",
        )
        .unwrap();

        assert_eq!(dedupe_raid_bosses(&conn).unwrap(), 1);
        let rows: Vec<(String, i64)> = conn
            .prepare("SELECT name, boss_order FROM raid_bosses WHERE raid_name = '洛阳之战' ORDER BY boss_order")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![("突利和顺".to_string(), 1), ("田承嗣".to_string(), 2)]
        );
        assert_eq!(dedupe_raid_bosses(&conn).unwrap(), 0, "再次调用应为空操作");
    }

    #[test]
    fn update_rejects_static_and_invalid_args() {
        let mut conn = setup_conn();
        conn.execute(
            "INSERT INTO raids (id, name, difficulty, player_count, is_static) VALUES ('25人英雄洛阳之战', '洛阳之战', '英雄', 25, 1)",
            [],
        )
        .unwrap();
        let static_err = update_ingested_with_conn(
            &mut conn,
            &UpdateIngestedRaidArgs {
                raid_ids: vec!["25人英雄洛阳之战".to_string()],
                name: "洛阳之战".to_string(),
                notes: String::new(),
                boss_names: vec![],
            },
        )
        .unwrap_err();
        assert!(static_err.contains("预制副本"));

        let raid_id = ingest_futu(&mut conn);
        let empty_name = update_ingested_with_conn(
            &mut conn,
            &UpdateIngestedRaidArgs {
                raid_ids: vec![raid_id.clone()],
                name: "  ".to_string(),
                notes: String::new(),
                boss_names: vec![],
            },
        )
        .unwrap_err();
        assert!(empty_name.contains("副本名称不能为空"));

        let mut conn2 = setup_conn();
        ingest_futu(&mut conn2);
        conn2
            .execute(
                "INSERT INTO raids (id, name, difficulty, player_count, is_static) VALUES ('25人英雄洛阳之战', '洛阳之战', '英雄', 25, 0)",
                [],
            )
            .unwrap();
        let mixed = update_ingested_with_conn(
            &mut conn2,
            &UpdateIngestedRaidArgs {
                raid_ids: vec![
                    "25人挑战浮屠寂庐".to_string(),
                    "25人英雄洛阳之战".to_string(),
                ],
                name: "混搭".to_string(),
                notes: String::new(),
                boss_names: vec![],
            },
        )
        .unwrap_err();
        assert!(mixed.contains("同一个副本"));
    }

    #[test]
    fn add_difficulty_creates_ingested_row() {
        let mut conn = setup_conn();
        let raid_id = ingest_futu(&mut conn);
        let new_id = add_difficulty_with_conn(
            &mut conn,
            &AddIngestedDifficultyArgs {
                raid_id: raid_id.clone(),
                difficulty: "普通".to_string(),
                player_count: 25,
            },
        )
        .unwrap();
        assert_eq!(new_id, "25人普通浮屠寂庐");

        let (is_static, version, season_id): (i64, String, Option<i64>) = conn
            .query_row(
                "SELECT is_static, version, season_id FROM raids WHERE id = ?1",
                params![new_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(is_static, 0);
        assert_eq!(version, "苍生铸世");
        assert_eq!(season_id, Some(1));
        let (article_id, raid_name, difficulty, player_count): (String, String, String, i64) = conn
            .query_row(
                "SELECT article_id, raid_name, difficulty, player_count FROM announcement_ingest WHERE raid_id = ?1",
                params![new_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(article_id, "1335992");
        assert_eq!(raid_name, "浮屠寂庐");
        assert_eq!(difficulty, "普通");
        assert_eq!(player_count, 25);

        let dup = add_difficulty_with_conn(
            &mut conn,
            &AddIngestedDifficultyArgs {
                raid_id,
                difficulty: "普通".to_string(),
                player_count: 25,
            },
        )
        .unwrap_err();
        assert!(dup.contains("已存在"));
    }

    #[test]
    fn add_difficulty_rejects_static_and_invalid_args() {
        let mut conn = setup_conn();
        conn.execute(
            "INSERT INTO raids (id, name, difficulty, player_count, is_static) VALUES ('25人英雄洛阳之战', '洛阳之战', '英雄', 25, 1)",
            [],
        )
        .unwrap();
        let static_err = add_difficulty_with_conn(
            &mut conn,
            &AddIngestedDifficultyArgs {
                raid_id: "25人英雄洛阳之战".to_string(),
                difficulty: "普通".to_string(),
                player_count: 25,
            },
        )
        .unwrap_err();
        assert!(static_err.contains("预制副本"));

        let raid_id = ingest_futu(&mut conn);
        let bad_difficulty = add_difficulty_with_conn(
            &mut conn,
            &AddIngestedDifficultyArgs {
                raid_id: raid_id.clone(),
                difficulty: "炼狱".to_string(),
                player_count: 25,
            },
        )
        .unwrap_err();
        assert!(bad_difficulty.contains("难度"));

        let bad_count = add_difficulty_with_conn(
            &mut conn,
            &AddIngestedDifficultyArgs {
                raid_id,
                difficulty: "普通".to_string(),
                player_count: 20,
            },
        )
        .unwrap_err();
        assert!(bad_count.contains("人数"));
    }
}
