//! 茗伊秘境统计补齐副本 CD：进度候选与账本。
//!
//! 数据流：只读茗伊 `dungeon_stat.v3.db` 的 `progress_info` → 按 guid 唯一匹配
//! 应用角色 → 对照本机 `records` 覆盖（L）与已处理裁定（H），计算待补集合
//! `R = M − (L ∪ H)` → 每个作用域 `(role_id, canonical_raid_key, window_start)`
//! 在 `mingyi_progress_ledger` 维护最多一条活动候选。
//!
//! 硬性约束（设计稿 `tmp/mingyi-cd-pending-design.md`）：
//! - 绝不写 `records` 表：进度候选确认后只写账本，财务/掉率/场次统计天然隔离。
//! - 茗伊只增不减：同周期内 `true` 变 `false` 不撤销已提示的正面证据。
//! - 用户确认/忽略过的 BOSS 同周期不复活；只有真正新增 BOSS 才形成新提示。
//! - 本机记录缺 BOSS 明细时暂缓生成（不把空明细当零覆盖）。
//!
//! 窗口口径沿用 `drop_scanner::calculate_cd_window`：
//! 25 人 = 周一 07:00 ~ 下周一 07:00；10 人 = 周一/周五 07:00 分半周。

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::dungeon_stat::{read_all_progress, DungeonProgress};

/// 目录版本：BOSS 顺序、副本映射或难度/人数归属变化时递增
/// （预留升级判定用，当前目录仅一版）
#[allow(dead_code)]
pub const MINGYI_MAP_CATALOG_VERSION: u32 = 1;

/// 内置副本目录（Rust 单一来源；前端通过 `get_mingyi_map_catalog` 命令读取）
const MAP_CATALOG_JSON: &str = include_str!("map_catalog.json");

/// 单轮扫描最多记录的诊断条数（防止结果刷屏）
const MAX_DIAGNOSTICS: usize = 50;
/// 快照时间允许超出当前时间的安全余量（毫秒），超出视为时钟异常并跳过
const SNAPSHOT_FUTURE_TOLERANCE_MS: i64 = 5 * 60 * 1000;

/// 本机 `records` 中对茗伊进度有意义的记录状态：
/// pending / scanning / confirmed 视为本机覆盖（L），rejected 视为已处理（H）
const LOCAL_COVERED_STATUSES: [&str; 3] = ["pending", "scanning", "confirmed"];
const LOCAL_HANDLED_STATUSES: [&str; 1] = ["rejected"];

// ============ 副本目录 ============

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogBoss {
    pub boss_id: String,
    pub name: String,
    pub order: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapCatalogEntry {
    /// mapId 以 JSON 的键形式给出（`"828": {...}`），条目体内不重复存储，
    /// 因此反序列化时给默认值，再由 `load_map_catalog` 用键回填。
    #[serde(default)]
    pub map_id: i64,
    pub canonical_raid_key: String,
    pub raid_name: String,
    pub player_count: i64,
    pub difficulty: String,
    pub bosses: Vec<CatalogBoss>,
    /// 与 `bosses.len()` 冗余，允许目录维护时省略
    #[serde(default)]
    pub expected_boss_count: usize,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_catalog_version")]
    pub catalog_version: u32,
}

fn default_true() -> bool {
    true
}

fn default_catalog_version() -> u32 {
    MINGYI_MAP_CATALOG_VERSION
}

impl MapCatalogEntry {
    /// `records.data.raidName` / `raids.id` 使用的完整副本名（如 "10人普通洛阳之战"）
    pub fn raid_full_name(&self) -> String {
        format!(
            "{}人{}{}",
            self.player_count, self.difficulty, self.raid_name
        )
    }

    /// 10 人本使用半周窗口口径
    pub fn is_ten_person(&self) -> bool {
        self.player_count == 10
    }

    /// 按目录顺序返回 `(boss_id, 显示名)`
    pub fn ordered_bosses(&self) -> Vec<(String, String)> {
        self.bosses
            .iter()
            .map(|boss| (boss.boss_id.clone(), boss.name.clone()))
            .collect()
    }

    /// boss_id → 显示名
    pub fn boss_name_map(&self) -> HashMap<&str, &str> {
        self.bosses
            .iter()
            .map(|boss| (boss.boss_id.as_str(), boss.name.as_str()))
            .collect()
    }

    /// 按目录顺序把 boss_id 集合排列成有序列表
    pub fn order_boss_ids(&self, ids: impl IntoIterator<Item = String>) -> Vec<String> {
        let wanted: std::collections::HashSet<String> = ids.into_iter().collect();
        self.bosses
            .iter()
            .filter(|boss| wanted.contains(&boss.boss_id))
            .map(|boss| boss.boss_id.clone())
            .collect()
    }
}

static CATALOG_CACHE: OnceLock<Vec<MapCatalogEntry>> = OnceLock::new();

/// 解析内置副本目录（进程内缓存）
pub fn load_map_catalog() -> Vec<MapCatalogEntry> {
    if let Some(cached) = CATALOG_CACHE.get() {
        return cached.clone();
    }
    let raw: HashMap<String, serde_json::Value> =
        serde_json::from_str(MAP_CATALOG_JSON).unwrap_or_default();
    let mut entries: Vec<MapCatalogEntry> = raw
        .into_iter()
        .filter_map(|(key, value)| {
            let map_id = key.parse::<i64>().ok()?;
            let mut entry: MapCatalogEntry = serde_json::from_value(value).ok()?;
            entry.map_id = map_id;
            // 目录维护时允许省略 expectedBossCount：缺省以实际 BOSS 数补齐，
            // 避免「期望数 0」把整条目录判成不可用。
            if entry.expected_boss_count == 0 {
                entry.expected_boss_count = entry.bosses.len();
            }
            if entry.bosses.is_empty() || !entry.enabled {
                return None;
            }
            Some(entry)
        })
        .collect();
    entries.sort_by_key(|entry| (entry.canonical_raid_key.clone(), entry.player_count));
    let _ = CATALOG_CACHE.set(entries.clone());
    entries
}

/// Tauri 命令：返回版本化 mapId → 副本/BOSS 目录
#[tauri::command]
pub fn get_mingyi_map_catalog() -> Vec<MapCatalogEntry> {
    load_map_catalog()
}

// ============ 账本行与视图模型 ============

/// 账本行状态
pub const STATE_ACTIVE: &str = "active";
pub const STATE_CONFIRMED: &str = "confirmed";
pub const STATE_REJECTED: &str = "rejected";
pub const STATE_WITHDRAWN: &str = "withdrawn";
pub const STATE_EXPIRED: &str = "expired";

#[derive(Debug, Clone)]
/// 账本行完整投影（部分字段用于诊断/升级，当前读取面较小）
#[allow(dead_code)]
pub(crate) struct LedgerRow {
    pub id: String,
    pub guid: String,
    pub role_id: String,
    pub account_id: String,
    pub role_name: String,
    pub map_id: i64,
    pub canonical_raid_key: String,
    pub raid_full_name: String,
    pub player_count: i64,
    pub difficulty: String,
    pub window_start: i64,
    pub window_end: i64,
    pub observed_at_sec: i64,
    pub observed_fingerprint: String,
    pub catalog_version: u32,
    pub claimed: Vec<String>,
    pub pending: Vec<String>,
    pub confirmed: Vec<String>,
    pub handled: Vec<String>,
    pub state: String,
    pub revision: i64,
}

impl LedgerRow {
    fn scope_id(role_id: &str, canonical_raid_key: &str, window_start: i64) -> String {
        format!("mingyi-progress:{role_id}:{canonical_raid_key}:{window_start}")
    }
}

fn parse_id_list(json: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(json).unwrap_or_default()
}

fn serialize_id_list(ids: &[String]) -> String {
    serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_string())
}

fn union_ids(base: &[String], extra: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen: std::collections::HashSet<String> = base.iter().cloned().collect();
    let mut merged = base.to_vec();
    for id in extra {
        if seen.insert(id.clone()) {
            merged.push(id);
        }
    }
    merged
}

fn contains_id(ids: &[String], target: &str) -> bool {
    ids.iter().any(|id| id == target)
}

fn load_ledger_row(conn: &Connection, scope_id: &str) -> Result<Option<LedgerRow>, String> {
    conn.query_row(
        "SELECT id, guid, role_id, account_id, role_name, map_id, canonical_raid_key,
                raid_full_name, player_count, difficulty, window_start, window_end,
                observed_at_sec, observed_fingerprint, catalog_version,
                claimed_boss_ids_json, pending_boss_ids_json, confirmed_boss_ids_json,
                handled_boss_ids_json, state, revision
         FROM mingyi_progress_ledger WHERE id = ?1",
        params![scope_id],
        |row| {
            Ok(LedgerRow {
                id: row.get(0)?,
                guid: row.get(1)?,
                role_id: row.get(2)?,
                account_id: row.get(3)?,
                role_name: row.get(4)?,
                map_id: row.get(5)?,
                canonical_raid_key: row.get(6)?,
                raid_full_name: row.get(7)?,
                player_count: row.get(8)?,
                difficulty: row.get(9)?,
                window_start: row.get(10)?,
                window_end: row.get(11)?,
                observed_at_sec: row.get(12)?,
                observed_fingerprint: row.get(13)?,
                catalog_version: row.get::<_, i64>(14)? as u32,
                claimed: parse_id_list(&row.get::<_, String>(15)?),
                pending: parse_id_list(&row.get::<_, String>(16)?),
                confirmed: parse_id_list(&row.get::<_, String>(17)?),
                handled: parse_id_list(&row.get::<_, String>(18)?),
                state: row.get(19)?,
                revision: row.get(20)?,
            })
        },
    )
    .optional()
    .map_err(|e| format!("读取茗伊进度账本失败: {}", e))
}

// ============ 本机覆盖（L / H） ============

#[derive(Debug, Default)]
struct LocalBossDetails {
    /// 本机 pending/scanning/confirmed 记录明确列出的 BOSS（boss_id）
    covered: Vec<String>,
    /// 本机 rejected 记录明确列出的 BOSS（boss_id），进入已处理集合
    handled: Vec<String>,
    /// 作用域内是否存在匹配该完整副本名的本机记录
    has_records: bool,
    /// 是否至少一条记录带有可解析的 BOSS 明细
    has_details: bool,
}

/// 汇总本机 `records` 对该作用域的覆盖与裁定。
///
/// 与 `drop_scanner::manual_record_boss_coverage` 同一取数口径：
/// `data.raidName` 匹配完整副本名，`bossNames` 优先，为空时用 `bossIds`
/// 按目录换算；两者皆空（如「打了没过只发工资」）不产生任何覆盖。
fn local_boss_details(
    conn: &Connection,
    account_id: &str,
    role_id: &str,
    raid_full_name: &str,
    ordered_bosses: &[(String, String)],
    window_start: i64,
    window_end: i64,
) -> Result<LocalBossDetails, String> {
    let mut details = LocalBossDetails::default();
    let boss_id_by_name: HashMap<&str, &str> = ordered_bosses
        .iter()
        .map(|(boss_id, name)| (name.as_str(), boss_id.as_str()))
        .collect();

    let mut stmt = conn
        .prepare(
            "SELECT status, data FROM records
             WHERE account_id = ?1
               AND record_date >= ?2
               AND record_date < ?3
               AND role_id = ?4",
        )
        .map_err(|e| format!("查询本机记录覆盖失败: {}", e))?;

    let rows = stmt
        .query_map(
            params![account_id, window_start, window_end, role_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(|e| format!("读取本机记录覆盖失败: {}", e))?;

    for (status, data) in rows.flatten() {
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&data) else {
            continue;
        };
        if json["raidName"].as_str() != Some(raid_full_name) {
            continue;
        }
        details.has_records = true;

        let names: Vec<String> = json["bossNames"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str())
                    .map(|name| name.to_string())
                    .collect()
            })
            .unwrap_or_default();
        let mut ids: Vec<String> = json["bossIds"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str())
                    .map(|id| id.to_string())
                    .collect()
            })
            .unwrap_or_default();

        // bossIds 与 bossNames 同存的记录（历史数据两种都有）：并集，避免漏掉任一口径
        let resolved_ids: Vec<String> = names
            .iter()
            .filter_map(|name| boss_id_by_name.get(name.as_str()).copied())
            .map(|id| id.to_string())
            .collect();
        ids.extend(resolved_ids);
        ids.sort();
        ids.dedup();

        if !names.is_empty() || !json["bossIds"].as_array().unwrap_or(&vec![]).is_empty() {
            details.has_details = true;
        }

        let target: &mut Vec<String> = if LOCAL_COVERED_STATUSES.contains(&status.as_str()) {
            &mut details.covered
        } else if LOCAL_HANDLED_STATUSES.contains(&status.as_str()) {
            &mut details.handled
        } else {
            continue;
        };
        for id in ids {
            if !contains_id(target, &id) {
                target.push(id);
            }
        }
    }
    Ok(details)
}

// ============ 差集协调 ============

#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MingyiProgressScanResult {
    /// 读到的角色快照数（按 guid 去重后）
    pub snapshots: usize,
    /// 唯一匹配到应用角色的快照数
    pub matched_roles: usize,
    /// 参与差集计算的 (角色, 副本) 作用域数
    pub evaluated_scopes: usize,
    /// 扫描后的活动候选数
    pub active_candidates: usize,
    /// 本轮自动撤回的候选数
    pub withdrawn: usize,
    pub diagnostics: Vec<String>,
}

struct ScopeReconcile<'a> {
    guid: &'a str,
    role_id: &'a str,
    account_id: &'a str,
    role_name: &'a str,
    entry: &'a MapCatalogEntry,
    window_start: i64,
    window_end: i64,
    observed_at_sec: i64,
    claimed_new: Vec<String>,
}

#[derive(Debug, PartialEq)]
enum ScopeOutcome {
    /// 本机有记录但缺 BOSS 明细，暂缓生成（设计稿 §4.5）
    Deferred,
    /// 无变化（候选不变 / 无候选且无事可做）
    Unchanged,
    /// 新建活动候选
    Created,
    /// 更新活动候选（BOSS 集合变化）
    Updated,
    /// 本机覆盖补齐，自动撤回
    Withdrawn,
}

/// 单作用域协调：计算 R = M − (L ∪ H) 并维护账本行。
/// 调用方须在事务内执行。
fn reconcile_scope(
    conn: &Connection,
    scope: &ScopeReconcile<'_>,
) -> Result<(ScopeOutcome, Option<String>), String> {
    let ordered_bosses = scope.entry.ordered_bosses();
    let local = local_boss_details(
        conn,
        scope.account_id,
        scope.role_id,
        &scope.entry.raid_full_name(),
        &ordered_bosses,
        scope.window_start,
        scope.window_end,
    )?;

    // 设计稿 §4.5：本机已有记录但全部缺 BOSS 明细 → 不把空当零覆盖，暂缓生成，
    // 等本机扫描补齐明细后再算，避免同一本重复提示。
    if local.has_records && !local.has_details {
        return Ok((ScopeOutcome::Deferred, None));
    }

    let scope_id = LedgerRow::scope_id(
        scope.role_id,
        &scope.entry.canonical_raid_key,
        scope.window_start,
    );
    let existing = load_ledger_row(conn, &scope_id)?;
    let now = chrono::Local::now().to_rfc3339();
    let fingerprint = format!("{}|{}", scope.observed_at_sec, scope.claimed_new.join(","));

    let (claimed, handled_base, confirmed, revision) = match &existing {
        Some(row) => (
            union_ids(&row.claimed, scope.claimed_new.iter().cloned()),
            row.handled.clone(),
            row.confirmed.clone(),
            row.revision,
        ),
        None => (scope.claimed_new.clone(), Vec::new(), Vec::new(), 0),
    };
    let handled = union_ids(&handled_base, local.handled.iter().cloned());

    // R = M(累计) − (本机覆盖 ∪ 已处理 ∪ 已确认)
    let blocked = union_ids(
        &union_ids(&local.covered, handled.iter().cloned()),
        confirmed.iter().cloned(),
    );
    let pending: Vec<String> = scope
        .entry
        .order_boss_ids(claimed.iter().cloned())
        .into_iter()
        .filter(|id| !contains_id(&blocked, id))
        .collect();

    let mut outcome = ScopeOutcome::Unchanged;
    let mut diagnostic: Option<String> = None;

    match &existing {
        None => {
            if pending.is_empty() {
                return Ok((ScopeOutcome::Unchanged, None));
            }
            conn.execute(
                "INSERT INTO mingyi_progress_ledger
                 (id, guid, role_id, account_id, role_name, map_id, canonical_raid_key,
                  raid_full_name, player_count, difficulty, window_start, window_end,
                  observed_at_sec, observed_fingerprint, catalog_version,
                  claimed_boss_ids_json, pending_boss_ids_json, confirmed_boss_ids_json,
                  handled_boss_ids_json, state, revision, created_at, updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,'[]',?18,?19,1,?20,?20)",
                params![
                    scope_id,
                    scope.guid,
                    scope.role_id,
                    scope.account_id,
                    scope.role_name,
                    scope.entry.map_id,
                    scope.entry.canonical_raid_key,
                    scope.entry.raid_full_name(),
                    scope.entry.player_count,
                    scope.entry.difficulty,
                    scope.window_start,
                    scope.window_end,
                    scope.observed_at_sec,
                    fingerprint,
                    scope.entry.catalog_version,
                    serialize_id_list(&claimed),
                    serialize_id_list(&pending),
                    serialize_id_list(&handled),
                    STATE_ACTIVE,
                    now,
                ],
            )
            .map_err(|e| format!("写入茗伊进度候选失败: {}", e))?;
            outcome = ScopeOutcome::Created;
        }
        Some(row) => {
            if pending.is_empty() {
                if row.state == STATE_ACTIVE && !row.pending.is_empty() {
                    // 设计稿 §4：R 为空且存在活动候选 → 自动撤回（withdrawn，不是用户拒绝）
                    conn.execute(
                        "UPDATE mingyi_progress_ledger
                         SET pending_boss_ids_json = '[]', state = ?2, revision = revision + 1,
                             claimed_boss_ids_json = ?3, handled_boss_ids_json = ?4,
                             observed_at_sec = ?5, observed_fingerprint = ?6, updated_at = ?7
                         WHERE id = ?1",
                        params![
                            scope_id,
                            STATE_WITHDRAWN,
                            serialize_id_list(&claimed),
                            serialize_id_list(&handled),
                            scope.observed_at_sec,
                            fingerprint,
                            now,
                        ],
                    )
                    .map_err(|e| format!("撤回茗伊进度候选失败: {}", e))?;
                    outcome = ScopeOutcome::Withdrawn;
                } else {
                    // 快照刷新（时间/指纹变化）但不改变候选集合：静默更新观测字段
                    conn.execute(
                        "UPDATE mingyi_progress_ledger
                         SET observed_at_sec = ?2, observed_fingerprint = ?3,
                             claimed_boss_ids_json = ?4, handled_boss_ids_json = ?5,
                             updated_at = ?6
                         WHERE id = ?1",
                        params![
                            scope_id,
                            scope.observed_at_sec,
                            fingerprint,
                            serialize_id_list(&claimed),
                            serialize_id_list(&handled),
                            now,
                        ],
                    )
                    .map_err(|e| format!("更新茗伊进度观测失败: {}", e))?;
                }
            } else {
                let pending_changed = row.pending != pending || row.state != STATE_ACTIVE;
                if pending_changed {
                    conn.execute(
                        "UPDATE mingyi_progress_ledger
                         SET pending_boss_ids_json = ?2, state = ?3, revision = revision + 1,
                             claimed_boss_ids_json = ?4, handled_boss_ids_json = ?5,
                             observed_at_sec = ?6, observed_fingerprint = ?7, updated_at = ?8
                         WHERE id = ?1",
                        params![
                            scope_id,
                            serialize_id_list(&pending),
                            STATE_ACTIVE,
                            serialize_id_list(&claimed),
                            serialize_id_list(&handled),
                            scope.observed_at_sec,
                            fingerprint,
                            now,
                        ],
                    )
                    .map_err(|e| format!("更新茗伊进度候选失败: {}", e))?;
                    if row.state != STATE_ACTIVE {
                        diagnostic = Some(format!(
                            "角色「{}」{}：本周期裁定后出现新增已清首领，重新生成候选",
                            scope.role_name,
                            scope.entry.raid_full_name()
                        ));
                    }
                    outcome = ScopeOutcome::Updated;
                } else {
                    // 候选集合未变：只刷新观测字段，不推进 revision，避免前端无谓重渲染
                    conn.execute(
                        "UPDATE mingyi_progress_ledger
                         SET claimed_boss_ids_json = ?2, handled_boss_ids_json = ?3,
                             observed_at_sec = ?4, observed_fingerprint = ?5, updated_at = ?6
                         WHERE id = ?1",
                        params![
                            scope_id,
                            serialize_id_list(&claimed),
                            serialize_id_list(&handled),
                            scope.observed_at_sec,
                            fingerprint,
                            now,
                        ],
                    )
                    .map_err(|e| format!("更新茗伊进度观测失败: {}", e))?;
                }
            }
        }
    }

    let _ = revision;
    Ok((outcome, diagnostic))
}

/// 扫描核心（可注入连接，便于测试）：`progress_list` 为茗伊快照（按 guid 去重后）。
pub(crate) fn scan_progress_with_conn(
    conn: &Connection,
    progress_list: &[DungeonProgress],
) -> Result<MingyiProgressScanResult, String> {
    let mut result = MingyiProgressScanResult::default();
    let now_ms = chrono::Local::now().timestamp_millis();
    let now_local = chrono::Local::now().to_rfc3339();

    // 启动/扫描时先清理过期活动候选（设计稿 §6：周期结束自动退出待确认）
    conn.execute(
        "UPDATE mingyi_progress_ledger
         SET state = ?2, pending_boss_ids_json = '[]', revision = revision + 1, updated_at = ?3
         WHERE state = ?1 AND window_end <= ?4",
        params![STATE_ACTIVE, STATE_EXPIRED, now_local, now_ms],
    )
    .map_err(|e| format!("清理过期茗伊进度候选失败: {}", e))?;

    let catalog = load_map_catalog();
    let by_map_id: HashMap<i64, &MapCatalogEntry> =
        catalog.iter().map(|entry| (entry.map_id, entry)).collect();

    // 每个角色取最新一条快照（设计稿 §3.3：登录/保存会刷新 time，取最新即可）
    let mut latest: BTreeMap<&str, &DungeonProgress> = BTreeMap::new();
    for progress in progress_list {
        match latest.get(progress.guid.as_str()) {
            Some(old) if old.observed_at_sec >= progress.observed_at_sec => {}
            _ => {
                latest.insert(progress.guid.as_str(), progress);
            }
        }
    }
    result.snapshots = latest.len();

    for progress in latest.values() {
        if progress.guid.is_empty() {
            continue;
        }
        // 设计稿 §3.1：guid 必须唯一匹配一个应用角色；未匹配/多匹配/已删除一律跳过
        let roles: Vec<(String, String, String)> = {
            let mut stmt = match conn
                .prepare("SELECT id, account_id, name FROM roles WHERE mingyi_uid = ?1")
            {
                Ok(stmt) => stmt,
                Err(e) => return Err(format!("查询应用角色失败: {}", e)),
            };
            let rows = stmt
                .query_map(params![progress.guid], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| format!("查询应用角色失败: {}", e))?;
            rows.filter_map(|row| row.ok()).collect()
        };
        if roles.len() != 1 {
            if roles.is_empty() {
                push_diagnostic(
                    &mut result,
                    format!(
                        "茗伊角色 {}（{}）未绑定应用角色，跳过",
                        progress.name, progress.guid
                    ),
                );
            } else {
                push_diagnostic(
                    &mut result,
                    format!(
                        "茗伊角色 {}（{}）匹配到多个应用角色，跳过",
                        progress.name, progress.guid
                    ),
                );
            }
            continue;
        }
        let (role_id, account_id, role_name) = &roles[0];
        result.matched_roles += 1;

        for (map_id, bits) in &progress.maps {
            let entry = match by_map_id.get(map_id) {
                Some(entry) => *entry,
                None => {
                    push_diagnostic(
                        &mut result,
                        format!("角色「{}」的 mapId {} 不在目录中，跳过", role_name, map_id),
                    );
                    continue;
                }
            };
            if bits.len() != entry.bosses.len() {
                push_diagnostic(
                    &mut result,
                    format!(
                        "角色「{}」{}：进度位数 {} 与目录 BOSS 数 {} 不符，跳过",
                        role_name,
                        entry.raid_full_name(),
                        bits.len(),
                        entry.bosses.len()
                    ),
                );
                continue;
            }

            let observed_at_ms = progress.observed_at_sec.saturating_mul(1000);
            if observed_at_ms > now_ms + SNAPSHOT_FUTURE_TOLERANCE_MS {
                push_diagnostic(
                    &mut result,
                    format!("角色「{}」快照时间异常（晚于当前时间），跳过", role_name),
                );
                continue;
            }
            // 窗口按快照时间推导；只处理当前活动周期，不追溯历史周期
            let (window_start, window_end) =
                super::drop_scanner::calculate_cd_window(observed_at_ms, entry.is_ten_person());
            if window_start == 0 || now_ms < window_start || now_ms >= window_end {
                continue;
            }

            // M：按固定 BOSS 顺序把 true 位映射到目录 BOSS
            let claimed_new: Vec<String> = entry
                .bosses
                .iter()
                .zip(bits.iter())
                .filter(|(_, cleared)| **cleared)
                .map(|(boss, _)| boss.boss_id.clone())
                .collect();

            result.evaluated_scopes += 1;
            let scope = ScopeReconcile {
                guid: &progress.guid,
                role_id,
                account_id,
                role_name,
                entry,
                window_start,
                window_end,
                observed_at_sec: progress.observed_at_sec,
                claimed_new,
            };

            let tx = match conn.unchecked_transaction() {
                Ok(tx) => tx,
                Err(e) => return Err(format!("开启事务失败: {}", e)),
            };
            let (outcome, diagnostic) = match reconcile_scope(&tx, &scope) {
                Ok(pair) => pair,
                Err(e) => {
                    let _ = tx.rollback();
                    return Err(e);
                }
            };
            tx.commit()
                .map_err(|e| format!("提交茗伊进度候选失败: {}", e))?;

            if outcome == ScopeOutcome::Withdrawn {
                result.withdrawn += 1;
            }
            if let Some(message) = diagnostic {
                push_diagnostic(&mut result, message);
            }
        }
    }

    result.active_candidates = count_active_candidates(conn)?;
    Ok(result)
}

fn push_diagnostic(result: &mut MingyiProgressScanResult, message: String) {
    if result.diagnostics.len() < MAX_DIAGNOSTICS {
        result.diagnostics.push(message);
    }
}

fn count_active_candidates(conn: &Connection) -> Result<usize, String> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mingyi_progress_ledger WHERE state = ?1",
            params![STATE_ACTIVE],
            |row| row.get(0),
        )
        .map_err(|e| format!("统计茗伊进度候选失败: {}", e))?;
    Ok(count as usize)
}

/// Tauri 命令：扫描茗伊秘境统计并协调进度候选。
///
/// 外部数据源不可用（游戏目录未配置 / 茗伊库不存在 / 库被锁）时返回 Ok + 诊断，
/// 不报错不删数据（设计稿 §7）；应用自身数据库错误才返回 Err。
#[tauri::command]
pub async fn scan_mingyi_progress() -> Result<MingyiProgressScanResult, String> {
    tokio::task::spawn_blocking(|| {
        let mut result = MingyiProgressScanResult::default();

        let game_dir = match super::drop_scanner::get_game_directory() {
            Ok(dir) => dir,
            Err(_) => {
                result
                    .diagnostics
                    .push("未配置游戏目录，跳过茗伊进度补齐".to_string());
                return Ok(result);
            }
        };
        let db_path =
            std::path::PathBuf::from(&game_dir).join(crate::game_directory::MINGYI_DUNGEON_STAT_DB);
        let progress_list = match read_all_progress(&db_path) {
            Ok(list) => list,
            Err(_) => {
                result
                    .diagnostics
                    .push("未读到茗伊秘境统计数据（未安装插件或库不可读），跳过".to_string());
                return Ok(result);
            }
        };
        if progress_list.is_empty() {
            result
                .diagnostics
                .push("茗伊秘境统计无角色快照，跳过".to_string());
            return Ok(result);
        }

        let conn = crate::db::init_db()?;
        scan_progress_with_conn(&conn, &progress_list)
    })
    .await
    .map_err(|e| format!("茗伊进度扫描任务失败: {}", e))?
}

// ============ 候选列表 / 确认 / 忽略 ============

/// 候选视图中的单个 BOSS（带目录名称，便于前端直接渲染）
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateBoss {
    pub boss_id: String,
    pub name: String,
    pub order: i64,
}

/// 活动候选视图模型（进入现有待确认面板，纯进度项不显示 0 金 / 0 掉落）
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressCandidate {
    pub id: String,
    pub role_id: String,
    pub role_name: String,
    pub account_id: String,
    pub map_id: i64,
    pub canonical_raid_key: String,
    pub raid_full_name: String,
    pub player_count: i64,
    pub difficulty: String,
    pub window_start: i64,
    pub window_end: i64,
    pub observed_at_sec: i64,
    pub revision: i64,
    pub pending_bosses: Vec<CandidateBoss>,
    /// 茗伊累计报告的已清 BOSS 总数（含已确认/已处理），用于展示
    pub claimed_count: usize,
    /// 用户已确认的 BOSS 数
    pub confirmed_count: usize,
}

fn enrich_candidates(
    conn: &Connection,
    account_id: Option<&str>,
) -> Result<Vec<ProgressCandidate>, String> {
    let now_ms = chrono::Local::now().timestamp_millis();
    let catalog = load_map_catalog();
    let by_map_id: HashMap<i64, &MapCatalogEntry> =
        catalog.iter().map(|entry| (entry.map_id, entry)).collect();

    let mut sql = "SELECT id, role_id, role_name, account_id, map_id, canonical_raid_key,
                    raid_full_name, player_count, difficulty, window_start, window_end,
                    observed_at_sec, revision, pending_boss_ids_json,
                    claimed_boss_ids_json, confirmed_boss_ids_json
             FROM mingyi_progress_ledger
             WHERE state = ?1 AND window_start <= ?2 AND window_end > ?2"
        .to_string();
    if account_id.is_some() {
        sql.push_str(" AND account_id = ?3");
    }
    sql.push_str(" ORDER BY role_name, raid_full_name");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("查询茗伊进度候选失败: {}", e))?;

    let mut bind_params: Vec<Box<dyn rusqlite::ToSql>> =
        vec![Box::new(STATE_ACTIVE.to_string()), Box::new(now_ms)];
    if let Some(account) = account_id {
        bind_params.push(Box::new(account.to_string()));
    }
    let param_refs: Vec<&dyn rusqlite::ToSql> =
        bind_params.iter().map(|value| value.as_ref()).collect();

    let rows = stmt
        .query_map(param_refs.as_slice(), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, i64>(9)?,
                row.get::<_, i64>(10)?,
                row.get::<_, i64>(11)?,
                row.get::<_, i64>(12)?,
                row.get::<_, String>(13)?,
                row.get::<_, String>(14)?,
                row.get::<_, String>(15)?,
            ))
        })
        .map_err(|e| format!("查询茗伊进度候选失败: {}", e))?;

    let mut candidates = Vec::new();
    for (
        id,
        role_id,
        role_name,
        account,
        map_id,
        _canonical,
        raid_full_name,
        player_count,
        difficulty,
        window_start,
        window_end,
        observed_at_sec,
        revision,
        pending_json,
        claimed_json,
        confirmed_json,
    ) in rows.flatten()
    {
        let pending_ids = parse_id_list(&pending_json);
        if pending_ids.is_empty() {
            continue;
        }
        let pending_bosses = match by_map_id.get(&map_id) {
            Some(entry) => entry
                .bosses
                .iter()
                .filter(|boss| contains_id(&pending_ids, &boss.boss_id))
                .map(|boss| CandidateBoss {
                    boss_id: boss.boss_id.clone(),
                    name: boss.name.clone(),
                    order: boss.order,
                })
                .collect(),
            None => pending_ids
                .iter()
                .enumerate()
                .map(|(index, id)| CandidateBoss {
                    boss_id: id.clone(),
                    name: id.clone(),
                    order: index as i64 + 1,
                })
                .collect(),
        };
        candidates.push(ProgressCandidate {
            id,
            role_id,
            role_name,
            account_id: account,
            map_id,
            canonical_raid_key: _canonical,
            raid_full_name,
            player_count,
            difficulty,
            window_start,
            window_end,
            observed_at_sec,
            revision,
            pending_bosses,
            claimed_count: parse_id_list(&claimed_json).len(),
            confirmed_count: parse_id_list(&confirmed_json).len(),
        });
    }
    Ok(candidates)
}

/// Tauri 命令：当前活动进度候选（可选按账号过滤）
#[tauri::command]
pub async fn get_mingyi_progress_candidates(
    account_id: Option<String>,
) -> Result<Vec<ProgressCandidate>, String> {
    tokio::task::spawn_blocking(move || {
        let conn = crate::db::init_db()?;
        enrich_candidates(&conn, account_id.as_deref())
    })
    .await
    .map_err(|e| format!("查询茗伊进度候选任务失败: {}", e))?
}

/// CD 覆盖视图：本周期用户确认的茗伊进度（并入 CD 判定，不进财务统计）
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressCoverage {
    pub role_id: String,
    pub role_name: String,
    pub account_id: String,
    pub canonical_raid_key: String,
    pub raid_full_name: String,
    pub player_count: i64,
    pub window_start: i64,
    pub window_end: i64,
    pub confirmed_boss_names: Vec<String>,
}

/// Tauri 命令：本周期已确认的茗伊进度覆盖
///
/// 覆盖视图只读账本，绝不回写 `records`：进度确认后由 CD 概览合并展示，
/// 财务/掉率/场次统计仍只看本机记录。
fn coverage_with_conn(
    conn: &Connection,
    account_id: Option<&str>,
) -> Result<Vec<ProgressCoverage>, String> {
    let now_ms = chrono::Local::now().timestamp_millis();
    let catalog = load_map_catalog();
    // 完整副本名在目录内唯一（人数+难度+副本名），用它直接定位条目，
    // 再按目录顺序把 confirmed boss_id 还原为显示名
    let entry_by_raid_name: HashMap<String, &MapCatalogEntry> = catalog
        .iter()
        .map(|entry| (entry.raid_full_name(), entry))
        .collect();

    // CD 概览需要一次拿到全部账号的覆盖，避免按账号逐个 IPC；
    // 传入具体账号时仍只返回该账号，保持原有按账号过滤语义。
    const COLUMNS: &str =
        "SELECT role_id, role_name, account_id, canonical_raid_key, raid_full_name,
                    player_count, window_start, window_end, confirmed_boss_ids_json
             FROM mingyi_progress_ledger";
    let mut stmt = match account_id {
        Some(_) => conn.prepare(&format!(
            "{} WHERE account_id = ?1
                       AND window_start <= ?2 AND window_end > ?2
                       AND confirmed_boss_ids_json != '[]'
                       AND state IN (?3, ?4)",
            COLUMNS
        )),
        None => conn.prepare(&format!(
            "{} WHERE window_start <= ?1 AND window_end > ?1
                       AND confirmed_boss_ids_json != '[]'
                       AND state IN (?2, ?3)",
            COLUMNS
        )),
    }
    .map_err(|e| format!("查询茗伊进度覆盖失败: {}", e))?;

    let map_row = |row: &rusqlite::Row<'_>| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, i64>(7)?,
            row.get::<_, String>(8)?,
        ))
    };
    let rows = match account_id {
        Some(account_id) => stmt.query_map(
            params![account_id, now_ms, STATE_CONFIRMED, STATE_ACTIVE],
            map_row,
        ),
        None => stmt.query_map(params![now_ms, STATE_CONFIRMED, STATE_ACTIVE], map_row),
    }
    .map_err(|e| format!("查询茗伊进度覆盖失败: {}", e))?;

    let mut out = Vec::new();
    for (
        role_id,
        role_name,
        account,
        canonical_raid_key,
        raid_full_name,
        player_count,
        window_start,
        window_end,
        confirmed_json,
    ) in rows.flatten()
    {
        let ids = parse_id_list(&confirmed_json);
        if ids.is_empty() {
            continue;
        }
        // 按目录顺序还原显示名；目录未知的 id 保留原样便于诊断
        let entry = entry_by_raid_name.get(&raid_full_name);
        let names: Vec<String> = match entry {
            Some(entry) => {
                let name_map = entry.boss_name_map();
                entry
                    .order_boss_ids(ids.iter().cloned())
                    .into_iter()
                    .map(|id| {
                        name_map
                            .get(id.as_str())
                            .map(|name| name.to_string())
                            .unwrap_or(id)
                    })
                    .collect()
            }
            None => ids,
        };
        out.push(ProgressCoverage {
            role_id,
            role_name,
            account_id: account,
            canonical_raid_key,
            raid_full_name,
            player_count,
            window_start,
            window_end,
            confirmed_boss_names: names,
        });
    }
    Ok(out)
}

/// Tauri 命令：本周期已确认的茗伊进度覆盖
///
/// `account_id` 为空时返回全部账号的覆盖，供 CD 概览一次取全量后按角色并入。
#[tauri::command]
pub async fn get_mingyi_progress_coverage(
    account_id: Option<String>,
) -> Result<Vec<ProgressCoverage>, String> {
    tokio::task::spawn_blocking(move || {
        let conn = crate::db::init_db()?;
        coverage_with_conn(&conn, account_id.as_deref())
    })
    .await
    .map_err(|e| format!("查询茗伊进度覆盖任务失败: {}", e))?
}

// ============ 确认 / 忽略（事务化 + CAS） ============

fn validate_window_active(row: &LedgerRow) -> Result<(), String> {
    let now_ms = chrono::Local::now().timestamp_millis();
    if now_ms < row.window_start || now_ms >= row.window_end {
        return Err("该进度周期已结束，候选已失效".to_string());
    }
    Ok(())
}

/// 确认候选：用户可增删勾选，以提交的选择为准（设计稿 §5.3）。
/// 取消勾选的 BOSS 进入已处理集合，同周期不再重弹。
pub(crate) fn confirm_candidate_with_conn(
    conn: &Connection,
    candidate_id: &str,
    selected_boss_ids: &[String],
    expected_revision: i64,
) -> Result<(), String> {
    if selected_boss_ids.is_empty() {
        return Err("请至少选择一个首领；如全部忽略请使用忽略按钮".to_string());
    }
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("开启事务失败: {}", e))?;

    let row = load_ledger_row(&tx, candidate_id)?
        .ok_or_else(|| "进度候选不存在或已被清理，请刷新列表".to_string())?;
    if row.state != STATE_ACTIVE || row.pending.is_empty() {
        return Err("该候选已处理，请刷新列表".to_string());
    }
    if row.revision != expected_revision {
        return Err("记录已更新，请重新核对后再确认".to_string());
    }
    validate_window_active(&row)?;

    for id in selected_boss_ids {
        if !contains_id(&row.pending, id) {
            return Err(format!("所选首领 {} 不在该候选范围内", id));
        }
    }

    let now = chrono::Local::now().to_rfc3339();
    let confirmed = union_ids(&row.confirmed, selected_boss_ids.iter().cloned());
    let unchecked: Vec<String> = row
        .pending
        .iter()
        .filter(|id| !selected_boss_ids.contains(id))
        .cloned()
        .collect();
    let handled = union_ids(&row.handled, unchecked);

    tx.execute(
        "UPDATE mingyi_progress_ledger
         SET pending_boss_ids_json = '[]', state = ?2, revision = revision + 1,
             confirmed_boss_ids_json = ?3, handled_boss_ids_json = ?4, updated_at = ?5
         WHERE id = ?1 AND revision = ?6",
        params![
            candidate_id,
            STATE_CONFIRMED,
            serialize_id_list(&confirmed),
            serialize_id_list(&handled),
            now,
            expected_revision,
        ],
    )
    .map_err(|e| format!("确认茗伊进度候选失败: {}", e))?;
    tx.commit().map_err(|e| format!("提交确认失败: {}", e))?;
    Ok(())
}

/// 忽略候选：同周期同一批不再自动出现；忽略不表示游戏 CD 已释放（设计稿 §5.3）
pub(crate) fn reject_candidate_with_conn(
    conn: &Connection,
    candidate_id: &str,
    expected_revision: i64,
) -> Result<(), String> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("开启事务失败: {}", e))?;

    let row = load_ledger_row(&tx, candidate_id)?
        .ok_or_else(|| "进度候选不存在或已被清理，请刷新列表".to_string())?;
    if row.state != STATE_ACTIVE || row.pending.is_empty() {
        return Err("该候选已处理，请刷新列表".to_string());
    }
    if row.revision != expected_revision {
        return Err("记录已更新，请重新核对后再操作".to_string());
    }
    validate_window_active(&row)?;

    let now = chrono::Local::now().to_rfc3339();
    let handled = union_ids(&row.handled, row.pending.iter().cloned());

    tx.execute(
        "UPDATE mingyi_progress_ledger
         SET pending_boss_ids_json = '[]', state = ?2, revision = revision + 1,
             handled_boss_ids_json = ?3, updated_at = ?4
         WHERE id = ?1 AND revision = ?5",
        params![
            candidate_id,
            STATE_REJECTED,
            serialize_id_list(&handled),
            now,
            expected_revision
        ],
    )
    .map_err(|e| format!("忽略茗伊进度候选失败: {}", e))?;
    tx.commit().map_err(|e| format!("提交忽略失败: {}", e))?;
    Ok(())
}

/// Tauri 命令：确认进度候选（选择部分 BOSS 即部分确认）
#[tauri::command]
pub async fn confirm_mingyi_progress_candidate(
    candidate_id: String,
    selected_boss_ids: Vec<String>,
    expected_revision: i64,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let conn = crate::db::init_db()?;
        confirm_candidate_with_conn(&conn, &candidate_id, &selected_boss_ids, expected_revision)
    })
    .await
    .map_err(|e| format!("确认茗伊进度任务失败: {}", e))?
}

/// Tauri 命令：忽略进度候选
#[tauri::command]
pub async fn reject_mingyi_progress_candidate(
    candidate_id: String,
    expected_revision: i64,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let conn = crate::db::init_db()?;
        reject_candidate_with_conn(&conn, &candidate_id, expected_revision)
    })
    .await
    .map_err(|e| format!("忽略茗伊进度任务失败: {}", e))?
}

// ============ 测试 ============

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// 25 人英雄洛阳之战：周一 07:00 ~ 下周一 07:00 一个整周窗口，便于构造当前周期
    const MAP_25H: i64 = 836;
    /// 10 人普通洛阳之战：周五 07:00 分半周
    const MAP_10N: i64 = 828;

    const BOSS_1: &str = "luoyangzhizhan_1";
    const BOSS_2: &str = "luoyangzhizhan_2";
    const BOSS_3: &str = "luoyangzhizhan_3";
    const BOSS_4: &str = "luoyangzhizhan_4";
    const BOSS_5: &str = "luoyangzhizhan_5";

    const ACCOUNT: &str = "acc-1";
    const ROLE: &str = "role-1";
    const GUID: &str = "432345564239810807";

    /// 创建带完整 schema（含 V27 账本表）的临时库，返回 (Connection, 临时目录)。
    /// 临时目录必须持有到测试结束，否则库文件会被提前删除。
    fn create_progress_test_db() -> (Connection, std::path::PathBuf) {
        let dir_name = format!(
            "jx3-progress-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let temp_path = std::env::temp_dir().join(dir_name);
        fs::create_dir_all(&temp_path).expect("临时目录应创建成功");
        let db_path = temp_path.join("test.db");
        let conn = crate::db::init_db_with_path(&db_path).expect("测试库初始化应成功");
        (conn, temp_path)
    }

    /// 写入一个绑定茗伊 guid 的应用角色
    fn seed_role(conn: &Connection) {
        conn.execute(
            "INSERT INTO accounts (id, account_name, account_type, created_at, updated_at)
             VALUES (?1, '账号', 'OWN', '2026-12-19T00:00:00+08:00', '2026-12-19T00:00:00+08:00')",
            params![ACCOUNT],
        )
        .expect("账号应写入成功");
        conn.execute(
            "INSERT INTO roles (id, account_id, name, mingyi_uid, created_at, updated_at)
             VALUES (?1, ?2, '发白少', ?3, '2026-12-19T00:00:00+08:00', '2026-12-19T00:00:00+08:00')",
            params![ROLE, ACCOUNT, GUID],
        )
        .expect("角色应写入成功");
    }

    /// 写入一条本机记录；`data` 直接给 JSON 原文，便于构造「有记录但缺 BOSS 明细」
    fn seed_record(conn: &Connection, id: &str, status: &str, data: &str, record_date: i64) {
        conn.execute(
            "INSERT INTO records
             (id, data, raid_name, account_id, role_id, record_date, record_type,
              source, status, created_at, updated_at)
             VALUES (?1, ?2, '25人英雄洛阳之战', ?3, ?4, ?5, 'raid',
                     'auto', ?6, '2026-12-19T00:00:00+08:00', '2026-12-19T00:00:00+08:00')",
            params![id, data, ACCOUNT, ROLE, record_date, status],
        )
        .expect("本机记录应写入成功");
    }

    /// 构造一条「当前周期内」的茗伊快照
    fn snapshot(map_id: i64, bits: Vec<bool>) -> DungeonProgress {
        let mut maps = BTreeMap::new();
        maps.insert(map_id, bits);
        DungeonProgress {
            guid: GUID.to_string(),
            name: "发白少".to_string(),
            server: "梦江南".to_string(),
            region: "电信一区".to_string(),
            observed_at_sec: chrono::Local::now().timestamp(),
            maps,
        }
    }

    fn ledger_row(conn: &Connection, scope_id: &str) -> LedgerRow {
        load_ledger_row(conn, scope_id)
            .expect("读取账本应成功")
            .expect("账本行应存在")
    }

    fn scope_id_of(entry_map_id: i64) -> String {
        let entry = load_map_catalog()
            .into_iter()
            .find(|item| item.map_id == entry_map_id)
            .expect("目录应包含该 mapId");
        let (window_start, _) = crate::mingyi::drop_scanner::calculate_cd_window(
            chrono::Local::now().timestamp_millis(),
            entry.is_ten_person(),
        );
        LedgerRow::scope_id(ROLE, &entry.canonical_raid_key, window_start)
    }

    /// 取「当前周期已过去部分」的中点（毫秒）。
    ///
    /// 不能用整个周期的中点：25 人本周期是整周，周一 ~ 周四期间整周中点还落在未来，
    /// 而 `scan_progress_with_conn` 会把超前当前时间超过容差的快照判为时间异常直接跳过，
    /// 导致测试在上半周必然失败。取已过去部分的中点既能保证落在当前周期内，
    /// 又能保证不晚于当前时间，同时仍远离周一 / 周五 07:00 的周期边界。
    fn current_window_elapsed_midpoint_ms(entry_map_id: i64) -> i64 {
        let now_ms = chrono::Local::now().timestamp_millis();
        let entry = load_map_catalog()
            .into_iter()
            .find(|item| item.map_id == entry_map_id)
            .expect("目录应包含该 mapId");
        let (start, end) =
            crate::mingyi::drop_scanner::calculate_cd_window(now_ms, entry.is_ten_person());
        let elapsed_end = now_ms.min(end);
        start + (elapsed_end - start) / 2
    }

    /// 茗伊全清、本机无记录 → 生成一条包含全部 BOSS 的活动候选
    #[test]
    fn scan_creates_candidate_when_local_has_no_record() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);

        let result = scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])])
            .expect("扫描应成功");
        assert_eq!(result.snapshots, 1);
        assert_eq!(result.matched_roles, 1);
        assert_eq!(result.evaluated_scopes, 1);
        assert_eq!(result.active_candidates, 1);

        let candidates = enrich_candidates(&conn, None).expect("候选查询应成功");
        assert_eq!(candidates.len(), 1);
        let candidate = &candidates[0];
        assert_eq!(candidate.role_id, ROLE);
        assert_eq!(candidate.raid_full_name, "25人英雄洛阳之战");
        assert_eq!(
            candidate
                .pending_bosses
                .iter()
                .map(|boss| boss.boss_id.as_str())
                .collect::<Vec<_>>(),
            vec![BOSS_1, BOSS_2, BOSS_3, BOSS_4, BOSS_5],
            "候选应按目录顺序列出全部 5 个首领"
        );
        assert_eq!(candidate.claimed_count, 5);
        assert_eq!(candidate.confirmed_count, 0);
    }

    /// 本机 1–3 已确认、茗伊 1–5 → 只补 4–5（核心场景）
    #[test]
    fn scan_subtracts_local_confirmed_bosses() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);
        let now_ms = chrono::Local::now().timestamp_millis();
        seed_record(
            &conn,
            "rec-1",
            "confirmed",
            r#"{"raidName":"25人英雄洛阳之战","bossNames":["突利和顺","田承嗣","伊曼·寂夜"]}"#,
            now_ms,
        );

        scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])]).expect("扫描应成功");

        let candidates = enrich_candidates(&conn, None).expect("候选查询应成功");
        assert_eq!(candidates.len(), 1);
        assert_eq!(
            candidates[0]
                .pending_bosses
                .iter()
                .map(|boss| boss.boss_id.as_str())
                .collect::<Vec<_>>(),
            vec![BOSS_4, BOSS_5],
            "本机已确认的前三个首领不应重复提示"
        );
        assert_eq!(candidates[0].claimed_count, 5);
    }

    /// 本机有记录但全部缺 BOSS 明细（只发工资）→ 暂缓生成，不把空当零覆盖
    #[test]
    fn scan_defers_when_local_record_lacks_boss_details() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);
        let now_ms = chrono::Local::now().timestamp_millis();
        seed_record(
            &conn,
            "rec-1",
            "confirmed",
            r#"{"raidName":"25人英雄洛阳之战","bossNames":[],"bossIds":[]}"#,
            now_ms,
        );

        let result = scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])])
            .expect("扫描应成功");
        assert_eq!(result.evaluated_scopes, 1);
        assert_eq!(result.active_candidates, 0);
        assert!(
            enrich_candidates(&conn, None)
                .expect("候选查询应成功")
                .is_empty(),
            "缺 BOSS 明细时不应生成候选"
        );
    }

    /// 重复扫描同一快照：不重复建行、不推进版本、候选集合不变
    #[test]
    fn repeated_scan_is_idempotent() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);

        scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])])
            .expect("首次扫描应成功");
        let scope_id = scope_id_of(MAP_25H);
        let first = ledger_row(&conn, &scope_id);

        let second_result = scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])])
            .expect("二次扫描应成功");
        let second = ledger_row(&conn, &scope_id);

        assert_eq!(second_result.active_candidates, 1);
        assert_eq!(second.revision, first.revision, "快照不变时不应推进版本号");
        assert_eq!(second.pending, first.pending);
        assert_eq!(second.state, STATE_ACTIVE);
    }

    /// 本机补齐后自动撤回活动候选（withdrawn，不是用户拒绝）
    #[test]
    fn withdraws_candidate_when_local_coverage_completes() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);
        scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])])
            .expect("首次扫描应成功");

        let now_ms = chrono::Local::now().timestamp_millis();
        seed_record(
            &conn,
            "rec-all",
            "confirmed",
            r#"{"raidName":"25人英雄洛阳之战","bossIds":["luoyangzhizhan_1","luoyangzhizhan_2","luoyangzhizhan_3","luoyangzhizhan_4","luoyangzhizhan_5"]}"#,
            now_ms,
        );

        let result = scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])])
            .expect("二次扫描应成功");
        assert_eq!(result.withdrawn, 1);
        assert_eq!(result.active_candidates, 0);

        let row = ledger_row(&conn, &scope_id_of(MAP_25H));
        assert_eq!(row.state, STATE_WITHDRAWN);
        assert!(row.pending.is_empty(), "撤回后不应残留待确认首领");
        assert!(
            enrich_candidates(&conn, None)
                .expect("候选查询应成功")
                .is_empty(),
            "撤回的候选不应出现在待确认列表"
        );
    }

    /// 用户忽略过的首领同周期不复活，但真正新增的首领仍会形成新提示
    #[test]
    fn handled_boss_never_resurrects_but_new_boss_still_prompts() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);
        let now_ms = chrono::Local::now().timestamp_millis();
        seed_record(
            &conn,
            "rec-123",
            "confirmed",
            r#"{"raidName":"25人英雄洛阳之战","bossNames":["突利和顺","田承嗣","伊曼·寂夜"]}"#,
            now_ms,
        );
        scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])])
            .expect("首次扫描应成功");

        let candidate = enrich_candidates(&conn, None)
            .expect("候选查询应成功")
            .remove(0);
        reject_candidate_with_conn(&conn, &candidate.id, candidate.revision)
            .expect("忽略候选应成功");
        assert_eq!(
            ledger_row(&conn, &scope_id_of(MAP_25H)).state,
            STATE_REJECTED
        );

        // 本机记录消失（例如误删），茗伊仍报告 1–5：已忽略的 4–5 不复活，
        // 但 1–3 此时不再被本机覆盖，属于「新增缺口」，应重新提示
        conn.execute("DELETE FROM records", [])
            .expect("清空本机记录应成功");
        scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])])
            .expect("二次扫描应成功");

        let candidates = enrich_candidates(&conn, None).expect("候选查询应成功");
        assert_eq!(candidates.len(), 1);
        assert_eq!(
            candidates[0]
                .pending_bosses
                .iter()
                .map(|boss| boss.boss_id.as_str())
                .collect::<Vec<_>>(),
            vec![BOSS_1, BOSS_2, BOSS_3],
            "已忽略的 4–5 不应复活，1–3 是新缺口"
        );
    }

    /// 本机 rejected 记录同样进入已处理集合（H）
    #[test]
    fn local_rejected_record_counts_as_handled() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);
        let now_ms = chrono::Local::now().timestamp_millis();
        seed_record(
            &conn,
            "rec-rej",
            "rejected",
            r#"{"raidName":"25人英雄洛阳之战","bossNames":["史朝义"]}"#,
            now_ms,
        );

        scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])]).expect("扫描应成功");
        let candidate = enrich_candidates(&conn, None)
            .expect("候选查询应成功")
            .remove(0);
        assert!(
            !candidate
                .pending_bosses
                .iter()
                .any(|boss| boss.boss_id == BOSS_5),
            "本机已拒绝的首领不应再提示"
        );
        assert_eq!(candidate.pending_bosses.len(), 4);
    }

    /// 确认：勾选部分首领 → 选中进 confirmed，未勾选进 handled，状态置 confirmed
    #[test]
    fn confirm_marks_partial_and_handles_unchecked() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);
        scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])]).expect("扫描应成功");

        let candidate = enrich_candidates(&conn, None)
            .expect("候选查询应成功")
            .remove(0);
        confirm_candidate_with_conn(
            &conn,
            &candidate.id,
            &[BOSS_1.to_string(), BOSS_2.to_string()],
            candidate.revision,
        )
        .expect("确认应成功");

        let row = ledger_row(&conn, &scope_id_of(MAP_25H));
        assert_eq!(row.state, STATE_CONFIRMED);
        assert_eq!(row.confirmed, vec![BOSS_1, BOSS_2]);
        assert_eq!(row.handled, vec![BOSS_3, BOSS_4, BOSS_5]);
        assert!(row.pending.is_empty());

        // 覆盖视图按目录顺序还原显示名，且只返回当前账号
        let coverage = coverage_with_conn(&conn, Some(ACCOUNT)).expect("覆盖查询应成功");
        assert_eq!(coverage.len(), 1);
        assert_eq!(coverage[0].confirmed_boss_names, vec!["突利和顺", "田承嗣"]);
        assert!(
            coverage_with_conn(&conn, Some("other-account"))
                .expect("覆盖查询应成功")
                .is_empty(),
            "其他账号不应看到该进度"
        );
    }

    /// 确认后再扫描：不复活、不新建，保持 confirmed
    #[test]
    fn confirmed_candidate_survives_rescan_without_revival() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);
        scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])]).expect("扫描应成功");
        let candidate = enrich_candidates(&conn, None)
            .expect("候选查询应成功")
            .remove(0);
        confirm_candidate_with_conn(
            &conn,
            &candidate.id,
            &[BOSS_1.to_string()],
            candidate.revision,
        )
        .expect("确认应成功");

        let result = scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])])
            .expect("二次扫描应成功");
        assert_eq!(result.active_candidates, 0, "已确认的候选不应重回待确认");
        let row = ledger_row(&conn, &scope_id_of(MAP_25H));
        assert_eq!(row.state, STATE_CONFIRMED);
        assert_eq!(row.confirmed, vec![BOSS_1]);
    }

    /// 确认时的乐观锁与参数校验
    #[test]
    fn confirm_rejects_stale_revision_and_empty_selection() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);
        scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])]).expect("扫描应成功");
        let candidate = enrich_candidates(&conn, None)
            .expect("候选查询应成功")
            .remove(0);

        let empty = confirm_candidate_with_conn(&conn, &candidate.id, &[], candidate.revision);
        assert!(empty.is_err(), "空选择应被拒绝");

        let stale = confirm_candidate_with_conn(
            &conn,
            &candidate.id,
            &[BOSS_1.to_string()],
            candidate.revision + 1,
        );
        assert!(stale.is_err(), "版本号不匹配应被拒绝");

        let outside = confirm_candidate_with_conn(
            &conn,
            &candidate.id,
            &["not-a-boss".to_string()],
            candidate.revision,
        );
        assert!(outside.is_err(), "不在候选范围的首领应被拒绝");

        // 以上失败都不应改动账本
        let row = ledger_row(&conn, &scope_id_of(MAP_25H));
        assert_eq!(row.state, STATE_ACTIVE);
        assert_eq!(row.pending.len(), 5);
    }

    /// 忽略：pending 全部进 handled，状态置 rejected，不可重复忽略
    #[test]
    fn reject_moves_pending_into_handled() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);
        scan_progress_with_conn(&conn, &[snapshot(MAP_25H, vec![true; 5])]).expect("扫描应成功");
        let candidate = enrich_candidates(&conn, None)
            .expect("候选查询应成功")
            .remove(0);

        reject_candidate_with_conn(&conn, &candidate.id, candidate.revision).expect("忽略应成功");
        let row = ledger_row(&conn, &scope_id_of(MAP_25H));
        assert_eq!(row.state, STATE_REJECTED);
        assert!(row.pending.is_empty());
        assert_eq!(row.handled.len(), 5);

        let again = reject_candidate_with_conn(&conn, &candidate.id, candidate.revision + 1);
        assert!(again.is_err(), "已处理的候选不应允许再次忽略");
    }

    /// 周期结束：扫描时把过期的活动候选置 expired 并清空 pending
    #[test]
    fn scan_expires_candidates_of_finished_window() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);
        let past_end = chrono::Local::now().timestamp_millis() - 60_000;
        conn.execute(
            "INSERT INTO mingyi_progress_ledger
             (id, guid, role_id, account_id, role_name, map_id, canonical_raid_key,
              raid_full_name, player_count, difficulty, window_start, window_end,
              observed_at_sec, observed_fingerprint, catalog_version,
              claimed_boss_ids_json, pending_boss_ids_json, confirmed_boss_ids_json,
              handled_boss_ids_json, state, revision, created_at, updated_at)
             VALUES ('stale', ?1, ?2, ?3, '发白少', 836, '洛阳之战', '25人英雄洛阳之战',
                     25, '英雄', 0, ?4, 0, 'fp', 1, '[\"luoyangzhizhan_1\"]',
                     '[\"luoyangzhizhan_1\"]', '[]', '[]', 'active', 1,
                     '2026-12-19T00:00:00+08:00', '2026-12-19T00:00:00+08:00')",
            params![GUID, ROLE, ACCOUNT, past_end],
        )
        .expect("过期候选应写入成功");

        let result = scan_progress_with_conn(&conn, &[]).expect("空快照扫描应成功");
        assert_eq!(result.active_candidates, 0);
        let row = ledger_row(&conn, "stale");
        assert_eq!(row.state, STATE_EXPIRED);
        assert!(row.pending.is_empty());
    }

    /// 快照时间落在历史周期 → 不追溯补历史 CD
    #[test]
    fn snapshot_outside_current_window_is_ignored() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);
        let mut old = snapshot(MAP_25H, vec![true; 5]);
        old.observed_at_sec -= 8 * 24 * 60 * 60;

        let result = scan_progress_with_conn(&conn, &[old]).expect("扫描应成功");
        assert_eq!(result.evaluated_scopes, 0);
        assert_eq!(result.active_candidates, 0);
    }

    /// 未绑定/多绑定角色、位数不符、未知 mapId 都只记诊断不生成候选
    #[test]
    fn unmatched_or_malformed_snapshots_are_skipped_with_diagnostics() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);

        let mut unknown_guid = snapshot(MAP_25H, vec![true; 5]);
        unknown_guid.guid = "unknown-guid".to_string();
        let result = scan_progress_with_conn(&conn, &[unknown_guid]).expect("扫描应成功");
        assert_eq!(result.matched_roles, 0);
        assert!(
            result.diagnostics.iter().any(|msg| msg.contains("未绑定")),
            "未绑定角色应产生诊断：{:?}",
            result.diagnostics
        );

        let mut bad_bits = snapshot(MAP_25H, vec![true; 3]);
        bad_bits.guid = GUID.to_string();
        let result = scan_progress_with_conn(&conn, &[bad_bits]).expect("扫描应成功");
        assert_eq!(result.evaluated_scopes, 0);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|msg| msg.contains("进度位数")),
            "位数不符应产生诊断：{:?}",
            result.diagnostics
        );

        let unknown_map = snapshot(9999, vec![true; 5]);
        let result = scan_progress_with_conn(&conn, &[unknown_map]).expect("扫描应成功");
        assert_eq!(result.evaluated_scopes, 0);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|msg| msg.contains("不在目录中")),
            "未知 mapId 应产生诊断：{:?}",
            result.diagnostics
        );
        assert!(enrich_candidates(&conn, None)
            .expect("候选查询应成功")
            .is_empty());
    }

    /// 同一角色多条快照取最新一条
    #[test]
    fn newest_snapshot_per_guid_wins() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);

        // 锚定在当前周期中点，保证两条快照都落在同一窗口内
        let midpoint_sec = current_window_elapsed_midpoint_ms(MAP_25H) / 1000;
        let mut older = snapshot(MAP_25H, vec![true; 5]);
        older.observed_at_sec = midpoint_sec;
        let mut newer = snapshot(MAP_25H, vec![true, true, false, false, false]);
        newer.observed_at_sec = midpoint_sec + 60;

        let result = scan_progress_with_conn(&conn, &[older, newer]).expect("扫描应成功");
        assert_eq!(result.snapshots, 1, "同一 guid 只应计一条快照");
        let candidate = enrich_candidates(&conn, None)
            .expect("候选查询应成功")
            .remove(0);
        assert_eq!(
            candidate.pending_bosses.len(),
            2,
            "应采用较新快照的两位已清"
        );
    }

    /// 10 人本走半周窗口：当前快照必须落在同一半周才能生成候选
    #[test]
    fn ten_person_window_uses_half_week_bucket() {
        let (conn, _dir) = create_progress_test_db();
        seed_role(&conn);

        let result = scan_progress_with_conn(&conn, &[snapshot(MAP_10N, vec![true; 5])])
            .expect("扫描应成功");
        assert_eq!(result.evaluated_scopes, 1);
        let candidate = enrich_candidates(&conn, None)
            .expect("候选查询应成功")
            .remove(0);
        assert_eq!(candidate.raid_full_name, "10人普通洛阳之战");
        assert_eq!(candidate.player_count, 10);
    }

    /// 目录自检：完整副本名唯一、BOSS 顺序递增且与位数一致
    #[test]
    fn map_catalog_is_internally_consistent() {
        let catalog = load_map_catalog();
        assert!(!catalog.is_empty(), "内置目录不应为空");

        let mut raid_names = std::collections::HashSet::new();
        for entry in &catalog {
            assert!(
                raid_names.insert(entry.raid_full_name()),
                "完整副本名必须唯一：{}",
                entry.raid_full_name()
            );
            assert_eq!(
                entry.bosses.len(),
                entry.expected_boss_count,
                "{} 的 BOSS 数与 expectedBossCount 不一致",
                entry.raid_full_name()
            );
            let orders: Vec<i64> = entry.bosses.iter().map(|boss| boss.order).collect();
            let mut sorted = orders.clone();
            sorted.sort_unstable();
            assert_eq!(
                orders,
                sorted,
                "{} 的 BOSS 顺序应递增",
                entry.raid_full_name()
            );
            for boss in &entry.bosses {
                assert!(!boss.boss_id.is_empty() && !boss.name.is_empty());
            }
        }
    }

    /// 影子运行：用真实 `dungeon_stat.v3.db` + 生产库副本跑一遍扫描，只读不写。
    ///
    /// 由环境变量启用，CI 默认跳过：
    /// `JX3_MINGYI_SHADOW_DIR` = 游戏运行目录（含 `Interface\MY#DATA\...`）
    /// `JX3_MINGYI_SHADOW_DB`  = 应用库**副本**路径（绝不可指向生产库）
    #[test]
    fn shadow_run_against_real_data() {
        let (Ok(game_dir), Ok(app_db)) = (
            std::env::var("JX3_MINGYI_SHADOW_DIR"),
            std::env::var("JX3_MINGYI_SHADOW_DB"),
        ) else {
            return;
        };
        // 安全闸：影子库必须是临时目录下的副本，避免误写生产库
        let app_db_path = std::path::Path::new(&app_db);
        assert!(
            app_db.to_lowercase().contains("shadow") || app_db.to_lowercase().contains("temp"),
            "影子库必须指向副本：{}",
            app_db
        );
        assert!(
            app_db_path.is_file(),
            "影子库不存在：{}",
            app_db_path.display()
        );

        let snapshots =
            crate::mingyi::dungeon_stat::read_all_progress(std::path::Path::new(&game_dir))
                .expect("应能只读解析真实茗伊统计库");
        println!("[影子] 读到 {} 条角色快照", snapshots.len());
        for snap in &snapshots {
            let maps: Vec<String> = snap
                .maps
                .iter()
                .map(|(map_id, bits)| {
                    format!(
                        "{}={}/{}",
                        map_id,
                        bits.iter().filter(|b| **b).count(),
                        bits.len()
                    )
                })
                .collect();
            println!(
                "[影子] guid={} name={} time={} {:?}",
                snap.guid, snap.name, snap.observed_at_sec, maps
            );
        }

        // 副本上补跑迁移（生产库仍停在 V27 之前，直接开会缺账本表）
        let conn = crate::db::init_db_with_path(app_db_path).expect("影子库副本迁移应成功");
        let result = scan_progress_with_conn(&conn, &snapshots).expect("影子扫描应成功");
        println!(
            "[影子] snapshots={} matched={} scopes={} active={} withdrawn={}",
            result.snapshots,
            result.matched_roles,
            result.evaluated_scopes,
            result.active_candidates,
            result.withdrawn
        );
        for diag in &result.diagnostics {
            println!("[影子][诊断] {}", diag);
        }

        let candidates = enrich_candidates(&conn, None).expect("候选查询应成功");
        println!("[影子] 活动候选 {} 条", candidates.len());
        for c in &candidates {
            let bosses: Vec<&str> = c.pending_bosses.iter().map(|b| b.name.as_str()).collect();
            println!(
                "[影子] {} | {} | 待确认={:?} | 茗伊已清={} 已确认={}",
                c.role_name, c.raid_full_name, bosses, c.claimed_count, c.confirmed_count
            );
        }

        // 可选：确认第一条候选后回查覆盖，验证「确认 → CD 概览可读」这条闭环。
        // 会写影子库副本，必须显式设置 JX3_MINGYI_SHADOW_CONFIRM=1 才执行。
        if std::env::var("JX3_MINGYI_SHADOW_CONFIRM").ok().as_deref() == Some("1") {
            if let Some(first) = candidates.first() {
                let ids: Vec<String> = first
                    .pending_bosses
                    .iter()
                    .map(|b| b.boss_id.clone())
                    .collect();
                confirm_candidate_with_conn(&conn, &first.id, &ids, first.revision)
                    .expect("影子确认应成功");
                println!("[影子] 已确认候选 {}（{} 个首领）", first.id, ids.len());
            }
            let coverage = coverage_with_conn(&conn, None).expect("覆盖查询应成功");
            println!("[影子] 覆盖 {} 条", coverage.len());
            for c in &coverage {
                println!(
                    "[影子] 覆盖 {} | {} | 已确认={:?}",
                    c.role_name, c.raid_full_name, c.confirmed_boss_names
                );
            }
        }
    }
}
