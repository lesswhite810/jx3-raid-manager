//! 测试版预置：把「苍生铸世」赛季的预制副本转成可编辑、可删除的公告来源副本。
//!
//! 只在 `test-build` feature 下被调用（`db::run_post_init_repairs`），正式构建完全不参与，
//! 因此不会影响发布版本里「预制副本不能修改 / 不能删除」的既有约束。
//!
//! 做法：`init_static_raids` 之后，把该赛季的静态副本行改成 `is_static = 0`，
//! 并补一条 `announcement_ingest` 记录——前端「公告来源副本」的修改 / 删除按钮正是靠
//! 这两个条件放行的，所以不需要改任何前端代码。
//!
//! 删除需要额外防「重启复活」：`init_static_raids` 用 `INSERT OR IGNORE` 每次启动都会把
//! 静态副本补回来，所以删除时写一条 `test_seed_removed` 墓碑，启动时按墓碑把行再删掉。

use rusqlite::{params, Connection, OptionalExtension};

/// 预置副本所属赛季（与 `static_raids.json` 中的 `season` 字段一致）
pub const SEED_SEASON: &str = "苍生铸世";

/// 预置副本挂在哪个「公告」名下：仅测试版使用，不会出现在真实公告里
pub const SEED_ARTICLE_ID: &str = "test-build-cangsheng-zhushi";

const SEED_ARTICLE_TITLE: &str = "测试版预置：苍生铸世赛季副本";

/// 建墓碑表（幂等）
fn ensure_seed_tables(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS test_seed_removed (
            raid_id TEXT PRIMARY KEY,
            removed_at TEXT NOT NULL DEFAULT ''
        );
        "#,
    )
    .map_err(|e| e.to_string())
}

/// 从 `static_raids.json` 里取出该赛季的全部副本 id（与 `init_static_raids` 的 id 规则一致）
fn seeded_raid_ids() -> Vec<String> {
    let raw = include_str!("db/static_raids.json");
    let Ok(raids) = serde_json::from_str::<Vec<serde_json::Value>>(raw) else {
        return Vec::new();
    };

    let mut ids = Vec::new();
    for raid in raids {
        if raid["season"].as_str().unwrap_or_default() != SEED_SEASON {
            continue;
        }
        let name = raid["name"].as_str().unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        if let Some(configs) = raid["configurations"].as_array() {
            for config in configs {
                let player_count = config["playerCount"].as_i64().unwrap_or(25);
                let difficulty = config["difficulty"].as_str().unwrap_or("普通");
                ids.push(format!("{}人{}{}", player_count, difficulty, name));
            }
        }
    }
    ids
}

fn is_removed(conn: &Connection, raid_id: &str) -> Result<bool, String> {
    let hit: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM test_seed_removed WHERE raid_id = ?1",
            params![raid_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(hit.is_some())
}

/// 这个 id 是否属于本测试版预置的副本（只有预置副本才需要墓碑保护）
pub fn is_seed_raid(raid_id: &str) -> bool {
    seeded_raid_ids().iter().any(|id| id == raid_id)
}

/// 把 id 从墓碑里移除（用户改回了一个曾删过的 id 时用）
pub fn clear_tombstone(conn: &Connection, raid_id: &str) -> Result<(), String> {
    ensure_seed_tables(conn)?;
    conn.execute(
        "DELETE FROM test_seed_removed WHERE raid_id = ?1",
        params![raid_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// 只写墓碑，不动 `announcement_ingest`。
///
/// 改名 / 改难度会换 id，旧 id 必须立墓碑，否则下次启动 `INSERT OR IGNORE` 会把旧副本补回来。
pub fn record_retired_id(conn: &Connection, raid_id: &str) -> Result<(), String> {
    if !is_seed_raid(raid_id) {
        return Ok(());
    }
    ensure_seed_tables(conn)?;
    conn.execute(
        "INSERT OR REPLACE INTO test_seed_removed (raid_id, removed_at) VALUES (?1, ?2)",
        params![raid_id, chrono::Local::now().to_rfc3339()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// 记录「用户在测试版里删掉（或改名）了这个预置副本」，避免下次启动被 `INSERT OR IGNORE` 复活。
///
/// 非预置副本直接跳过，不写墓碑。
pub fn record_removed(conn: &Connection, raid_id: &str) -> Result<(), String> {
    record_retired_id(conn, raid_id)?;
    // 顺带清掉可能残留的公告来源记录，避免「已删除副本」仍出现在公告列表里
    conn.execute(
        "DELETE FROM announcement_ingest WHERE raid_id = ?1",
        params![raid_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// 把该赛季的预制副本转成可编辑的公告来源副本（幂等，每次启动都会跑）。
pub fn apply_test_seed(conn: &Connection) -> Result<(), String> {
    ensure_seed_tables(conn)?;

    let season_id: Option<i64> = conn
        .query_row(
            "SELECT id FROM seasons WHERE name = ?1",
            params![SEED_SEASON],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;

    let mut converted = 0usize;
    let mut dropped = 0usize;

    for raid_id in seeded_raid_ids() {
        if is_removed(conn, &raid_id)? {
            // 用户删过：把 init_static_raids 刚刚补回来的行再删掉
            let name: Option<String> = conn
                .query_row(
                    "SELECT name FROM raids WHERE id = ?1",
                    params![raid_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let deleted = conn
                .execute("DELETE FROM raids WHERE id = ?1", params![raid_id])
                .map_err(|e| e.to_string())?;
            dropped += deleted;
            if let Some(name) = name {
                let still_used: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM raids WHERE name = ?1",
                        params![name],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())?;
                if still_used == 0 {
                    conn.execute(
                        "DELETE FROM raid_bosses WHERE raid_name = ?1",
                        params![name],
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            continue;
        }

        let row: Option<(String, String, i64)> = conn
            .query_row(
                "SELECT name, difficulty, player_count FROM raids WHERE id = ?1",
                params![raid_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((name, difficulty, player_count)) = row else {
            continue;
        };

        conn.execute(
            "UPDATE raids SET is_static = 0, season_id = COALESCE(season_id, ?2) WHERE id = ?1",
            params![raid_id, season_id],
        )
        .map_err(|e| e.to_string())?;

        conn.execute(
            "INSERT OR REPLACE INTO announcement_ingest
                (article_id, raid_id, raid_name, difficulty, player_count, article_title, article_time, ingested_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                SEED_ARTICLE_ID,
                raid_id,
                name,
                difficulty,
                player_count,
                SEED_ARTICLE_TITLE,
                "",
                chrono::Local::now().to_rfc3339()
            ],
        )
        .map_err(|e| e.to_string())?;
        converted += 1;
    }

    if converted > 0 || dropped > 0 {
        log::info!(
            "[TEST-SEED] {} 赛季预置副本：{} 条转为可编辑，{} 条按墓碑删除",
            SEED_SEASON,
            converted,
            dropped
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_conn() -> Connection {
        let conn = Connection::open_in_memory().expect("内存库");
        conn.execute_batch(
            r#"
            CREATE TABLE raids (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                difficulty TEXT NOT NULL,
                player_count INTEGER NOT NULL,
                version TEXT,
                notes TEXT,
                is_active INTEGER NOT NULL DEFAULT 1,
                is_static INTEGER NOT NULL DEFAULT 0,
                season_id INTEGER
            );
            CREATE TABLE seasons (id INTEGER PRIMARY KEY, name TEXT, version_id INTEGER, sort_order INTEGER);
            CREATE TABLE raid_bosses (
                raid_name TEXT NOT NULL,
                boss_id TEXT NOT NULL,
                name TEXT NOT NULL,
                boss_order INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (raid_name, boss_id)
            );
            "#,
        )
        .expect("建表");
        crate::announcement::ensure_announcement_tables(&conn).expect("公告表");
        conn.execute(
            "INSERT INTO seasons (id, name, version_id, sort_order) VALUES (1, ?1, 1, 6)",
            params![SEED_SEASON],
        )
        .expect("赛季");
        conn
    }

    fn insert_static(conn: &Connection, id: &str, name: &str, difficulty: &str, player_count: i64) {
        conn.execute(
            "INSERT OR IGNORE INTO raids (id, name, difficulty, player_count, version, notes, is_active, is_static, season_id)
             VALUES (?1, ?2, ?3, ?4, ?5, '', 1, 1, 1)",
            params![id, name, difficulty, player_count, SEED_SEASON],
        )
        .expect("插入静态副本");
    }

    #[test]
    fn seed_turns_cangsheng_raids_editable() {
        let conn = setup_conn();
        insert_static(&conn, "25人挑战浮屠寂庐", "浮屠寂庐", "挑战", 25);
        insert_static(&conn, "10人普通洛阳之战", "洛阳之战", "普通", 10);

        apply_test_seed(&conn).expect("预置");

        let static_flags: Vec<i64> = {
            let mut stmt = conn
                .prepare("SELECT is_static FROM raids ORDER BY id")
                .expect("查询");
            stmt.query_map([], |r| r.get(0))
                .expect("遍历")
                .filter_map(|r| r.ok())
                .collect()
        };
        assert_eq!(static_flags, vec![0, 0], "该赛季副本应全部转为可编辑");

        let ingested: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM announcement_ingest WHERE article_id = ?1",
                params![SEED_ARTICLE_ID],
                |r| r.get(0),
            )
            .expect("计数");
        assert_eq!(ingested, 2, "每个预置副本都要有公告来源记录");
    }

    #[test]
    fn removed_seed_is_not_resurrected() {
        let conn = setup_conn();
        insert_static(&conn, "25人挑战浮屠寂庐", "浮屠寂庐", "挑战", 25);
        apply_test_seed(&conn).expect("预置");

        record_removed(&conn, "25人挑战浮屠寂庐").expect("墓碑");
        conn.execute(
            "DELETE FROM raids WHERE id = ?1",
            params!["25人挑战浮屠寂庐"],
        )
        .expect("删除");

        // 模拟下次启动：init_static_raids 用 INSERT OR IGNORE 把它补回来
        insert_static(&conn, "25人挑战浮屠寂庐", "浮屠寂庐", "挑战", 25);
        apply_test_seed(&conn).expect("二次预置");

        let left: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM raids WHERE id = ?1",
                params!["25人挑战浮屠寂庐"],
                |r| r.get(0),
            )
            .expect("计数");
        assert_eq!(left, 0, "删过的预置副本不应被复活");
    }

    #[test]
    fn seed_keeps_active_state() {
        let conn = setup_conn();
        insert_static(&conn, "25人挑战浮屠寂庐", "浮屠寂庐", "挑战", 25);
        conn.execute(
            "UPDATE raids SET is_active = 0 WHERE id = ?1",
            params!["25人挑战浮屠寂庐"],
        )
        .expect("禁用");

        apply_test_seed(&conn).expect("预置");

        let active: i64 = conn
            .query_row(
                "SELECT is_active FROM raids WHERE id = ?1",
                params!["25人挑战浮屠寂庐"],
                |r| r.get(0),
            )
            .expect("查询");
        assert_eq!(active, 0, "预置不应覆盖用户手动设置的启用状态");
    }

    /// 走真实 `init_db_with_path` 初始化链路，确认预置确实挂进了启动收尾流程。
    #[test]
    fn fresh_db_init_applies_test_seed() {
        let dir = tempfile::tempdir().expect("临时目录");
        let path = dir.path().join("test-seed.db");
        let conn = crate::db::init_db_with_path(&path).expect("初始化数据库");

        for id in [
            "10人普通洛阳之战",
            "25人普通洛阳之战",
            "25人英雄洛阳之战",
            "25人挑战浮屠寂庐",
        ] {
            let is_static: i64 = conn
                .query_row(
                    "SELECT is_static FROM raids WHERE id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .unwrap_or_else(|e| panic!("缺少预置副本 {}: {}", id, e));
            assert_eq!(is_static, 0, "{} 应为可编辑状态", id);
        }

        let ingested: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM announcement_ingest WHERE article_id = ?1",
                params![SEED_ARTICLE_ID],
                |r| r.get(0),
            )
            .expect("计数");
        assert_eq!(ingested, 4, "四条预置副本都应有公告来源记录");

        let other_static: i64 = conn
            .query_row("SELECT COUNT(*) FROM raids WHERE is_static = 1", [], |r| {
                r.get(0)
            })
            .expect("计数");
        assert!(other_static > 0, "其他赛季的预制副本应保持原样（不可编辑）");
    }
}
