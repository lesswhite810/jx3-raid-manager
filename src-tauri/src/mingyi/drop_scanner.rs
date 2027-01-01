use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::Datelike;

use crate::app_config;
use crate::db;
use crate::game_directory::{
    find_registered_role_id_by_uid, find_registered_role_row, read_mingyi_owner_levels,
    sync_registered_role_identity, MINGYI_ACCOUNTS_BASE_PATH,
};
use crate::mingyi::active_detector::parse_info_jx3dat;
use crate::trial_capture;

pub(crate) mod live;
mod settlement;
pub(crate) mod trial;
#[cfg(test)]
mod trial_draw_replay;
mod trial_receipt;

const TRIAL_DISPLAY_NAME: &str = "试炼之地";
/// 保持已有短会话跨周一刷新边界的回看能力。
const TRIAL_BOUNDARY_LOOKBACK_MS: i64 = 3 * trial::TRIAL_RUN_GAP_MS;
/// 一次正常自动轮询的间隔是 30 秒。终局 JCL 已落盘、但 ChatLog 的翻牌入包晚到时，
/// 只在这一小段窗口内重查近期聊天库；绝不为此重新枚举/解码整周 JCL。
const TRIAL_RECEIPT_RETRY_MS: i64 = 16 * 60_000;

/// 子翻牌有新增或补齐时递增。扫描 API 的传统返回值仍只统计父记录，调用方可
/// 用该修订号决定是否刷新试炼列表，而不会把四次翻牌误报成四次通关。
static TRIAL_DRAW_REVISION: AtomicU64 = AtomicU64::new(0);
static RECENT_TRIAL_TERMINALS: LazyLock<Mutex<HashMap<String, Vec<trial::TrialScanCandidate>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn trial_draw_revision() -> u64 {
    TRIAL_DRAW_REVISION.load(Ordering::Relaxed)
}

fn mark_trial_draws_changed() {
    TRIAL_DRAW_REVISION.fetch_add(1, Ordering::Relaxed);
}

fn retain_recent_trial_candidates(
    account_scope: &str,
    candidates: &[trial::TrialScanCandidate],
    now_ms: i64,
) -> Vec<trial::TrialScanCandidate> {
    let Ok(mut terminals) = RECENT_TRIAL_TERMINALS.lock() else {
        // 截图/翻牌补扫是附加能力；锁异常不能阻断主扫描。
        return candidates.to_vec();
    };
    let entries = terminals.entry(account_scope.to_owned()).or_default();
    entries.retain(|candidate| {
        candidate.completed_at_ms > 0
            && candidate
                .completed_at_ms
                .saturating_add(TRIAL_RECEIPT_RETRY_MS)
                >= now_ms
    });
    for candidate in candidates {
        if candidate.completed_at_ms > 0
            && candidate
                .completed_at_ms
                .saturating_add(TRIAL_RECEIPT_RETRY_MS)
                >= now_ms
            && !entries
                .iter()
                .any(|saved| saved.dedupe_key == candidate.dedupe_key)
        {
            entries.push(candidate.clone());
        }
    }
    entries.sort_by_key(|candidate| candidate.completed_at_ms);
    entries.clone()
}

/// 实时游戏运行时才使用短期缓存重试晚到 ChatLog。退出扫描必须消费其当前已
/// 解析到的全部会话候选，哪怕终局距今超过连续翻牌窗口。
fn trial_candidates_for_scan(
    realtime_session: bool,
    account_scope: &str,
    parsed: &[trial::TrialScanCandidate],
    now_ms: i64,
) -> Vec<trial::TrialScanCandidate> {
    if realtime_session {
        retain_recent_trial_candidates(account_scope, parsed, now_ms)
    } else {
        parsed.to_vec()
    }
}

/// 迟到回执对账窗口：超过标准 15 分钟回执窗口后仍允许补查的上限。
/// 茗伊封存式落盘的时刻不可预测，可能在几分钟到数小时之后。
const TRIAL_LATE_RECONCILE_WINDOW_MS: i64 = 2 * 60 * 60_000;

/// 补查截图采集端登记的未对账终局的迟到翻牌回执。
///
/// 每次自动/手动扫描都会调用：从 `trial_capture_runs` 找出本账号 `reconciled=0`
/// 的终局，用放宽窗口（下一登记终局或 2 小时）重新走全量聊天库查询。找到回执
/// 后按普通路径入库并通知截图端；随后无论是否找到都标记已对账，避免每 30 秒
/// 轮询反复全量枚举聊天库。历史手动扫描同样受益：游戏关闭后 ChatLog 才封存
/// 落盘的终局能在下一次"扫描本周"时补齐。
///
/// `account_id` 是茗伊 UID（采集端与聊天库身份）；`db_account_id` 是当前账号
/// 目录解析出的数据库账号 UUID（`trial_records.account_id` 存的是它，两者不同）。
fn reconcile_pending_trial_capture_runs(
    conn: &mut rusqlite::Connection,
    account_dir: &Path,
    account_id: &str,
    db_account_id: &str,
    live_trial_capture: bool,
    changed_draws: &mut usize,
) {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let pending = match db::db_pending_trial_capture_runs_with_connection(
        conn,
        now_ms - TRIAL_LATE_RECONCILE_WINDOW_MS,
        now_ms,
    ) {
        Ok(pending) => pending,
        Err(error) => {
            log::warn!("[DropScanner] 读取未对账试炼采集会话失败: {error}");
            return;
        }
    };
    let pending: Vec<_> = pending
        .into_iter()
        .filter(|run| run.uid == account_id)
        .collect();
    if pending.is_empty() {
        return;
    }
    log::info!(
        "[DropScanner] 账号 {} 对账 {} 轮未补齐翻牌的试炼采集（迟到回执补查）",
        account_id,
        pending.len()
    );
    // 多轮迟到对账共享一次聊天库元数据索引，与候选循环同样的按窗口筛选。
    let chatlog_index = trial_receipt::TrialChatlogIndex::build(account_dir);
    for (index, run) in pending.iter().enumerate() {
        // 下一登记终局是本轮回执的硬上界，避免快速连打时把下一轮的入包误归本轮。
        let next_terminal_ms = pending
            .iter()
            .skip(index + 1)
            .find(|next| next.terminal_ms > run.terminal_ms)
            .map(|next| next.terminal_ms);
        // trial_draws 的 source_key 必须与 trial_records.source_key 一致
        // （trial:{JCL角色全局ID}:{map}:{terminal_ms}）。trial_records.account_id
        // 存的是数据库账号 UUID（db_identity.account_id），与茗伊 UID 不同，反查
        // 必须用 db_account_id。父记录不存在（例如用户已手动删除该记录）时跳过
        // 补录，避免为已删除的记录凭空造子笔。
        let source_key = db::db_find_trial_record_source_key_with_connection(
            conn,
            db_account_id,
            run.terminal_ms,
        );
        let Some(source_key) = source_key else {
            log::info!(
                "[DropScanner] 账号 {} 的试炼终局 {} 无对应通关记录，跳过迟到翻牌补查",
                account_id,
                run.terminal_ms
            );
            if let Err(error) =
                db::db_mark_trial_capture_run_reconciled_with_connection(conn, &run.run_key)
            {
                log::warn!(
                    "[DropScanner] 标记试炼采集会话已对账失败（run_key={}）: {}",
                    run.run_key,
                    error
                );
            }
            continue;
        };
        let draws = trial_receipt::collect_trial_draws_late_with_index(
            account_dir,
            account_id,
            run.terminal_ms,
            next_terminal_ms,
            TRIAL_LATE_RECONCILE_WINDOW_MS,
            &chatlog_index,
        );
        for draw in &draws {
            let auto_draws = vec![draw.to_auto_trial_draw()];
            match db::db_upsert_auto_trial_draws_with_connection(conn, &source_key, &auto_draws) {
                Ok(changed) => {
                    *changed_draws += changed;
                    if live_trial_capture && changed > 0 {
                        trial_capture::finished_draw(
                            account_id,
                            run.map_id,
                            run.terminal_ms,
                            &source_key,
                            &draw.draw_key,
                            draw.receipt_at_ms,
                            next_terminal_ms,
                        );
                    }
                }
                Err(error) => {
                    log::warn!(
                        "[DropScanner] 账号 {} 迟到翻牌入库失败（terminal={}）: {}",
                        account_id,
                        run.terminal_ms,
                        error
                    );
                }
            }
        }
        if let Err(error) =
            db::db_mark_trial_capture_run_reconciled_with_connection(conn, &run.run_key)
        {
            log::warn!(
                "[DropScanner] 标记试炼采集会话已对账失败（run_key={}）: {}",
                run.run_key,
                error
            );
        }
        if !draws.is_empty() {
            log::info!(
                "[DropScanner] 账号 {} 迟到补录 {} 笔试炼翻牌（终局 {}）",
                account_id,
                draws.len(),
                run.terminal_ms
            );
        }
    }
}

// === 正则表达式预编译 ===

// parse_jcl_filename 用
static JCL_FILENAME_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"^(\d{4})-(\d{2})-(\d{2})-(\d{2})-(\d{2})-(\d{2})-(.+?)\((\d+)\)-(.*?)\((\d+)\)\.jcl$",
    )
    .unwrap()
});

// parse_money_from_msg 用
static GOLDB_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#"text="(\d+)"[^>]*name="Text_GoldB""#).unwrap());
static GOLD_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#"text="(\d+)"[^>]*name="Text_Gold""#).unwrap());
static SILVER_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#"text="(\d+)"[^>]*name="Text_Silver""#).unwrap());
static COPPER_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#"text="(\d+)"[^>]*name="Text_Copper""#).unwrap());

// type=21 的 result 表中，13/14 分别是对目标的有效伤害/有效治疗。
// 这里只解析原始数值，不从文本、成就或副本进度推断击杀。
static DAMAGE_EFF_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\[13\]\s*=\s*(-?\d+)").unwrap());
static HEAL_EFF_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\[14\]\s*=\s*(-?\d+)").unwrap());

// parse_expense_amount 用
static BRICK_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(\d+)金砖").unwrap());
static EXPENSE_GOLD_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(\d+)金").unwrap());

// extract_drops_from_chatlog 用
static ITEM_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"分配者将：\[([^\]]+)\]分配给").unwrap());
static SALARY_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"每人底薪[：:]\s*(\d+)金").unwrap());
static EXPENSE_MSG_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\[([^\]]+)\]花费\[([^\]]+)\]购买了\[([^\]]+)\]").unwrap());
static PURCHASED_ITEM_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"购买了\[([^\]]+)\]").unwrap());
/// 拍团追加资金公告：`[X]于 25人普通洛阳之战 向团队里追加了[1金砖5000金]，...`
/// 拍团系统播报（非玩家手打），金额直接进入拍团团池，是拍卖收入之外的
/// 团收入来源；金额格式支持金砖组合（如 `56金砖`、`1金砖9215金`）。
static APPEND_GOLD_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"向团队里追加了\[([^\]]+)\]").unwrap());
/// 追加公告中的副本名：`[X]于 25人英雄洛阳之战 向团队里追加了[...]`。
/// 拍团惯例先拍黑本/赞助再进本，这类公告会出现在首场 JCL 之前，需要靠
/// 公告自带的副本名判断归属（与后续 JCL 的副本一致 → 归入该副本）。
static APPEND_RAID_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"于 (.+?) 向团队里追加了\[").unwrap());
/// "记录给了"格式：[分配者]将[物品名]以[金额]记录给了[接收者]
/// 当团长手动分配物品时使用此格式，有时不生成"花费购买了"消息
static ALLOCATE_TO_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\[([^\]]+)\]将\[([^\]]+)\]以\[([^\]]+)\]记录给了\[([^\]]+)\]").unwrap()
});
/// 拍卖叫价播报：`[房间][X·服]：[Y·服]以[1000金]叫价[物品名]`。
/// 捕获 1 = 叫价人全名（「名字·服务器」，可能带 @称号），捕获 2 = 物品名。
/// 金额支持金砖组合（`1金砖2000金`）。闲聊文本不会出现「]以[..]叫价[」精确格式。
static BID_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"：\[([^\]]+)\]以\[[0-9金砖银铜]+\]叫价\[([^\]]+)\]").unwrap()
});
/// 本地角色入包日志：`你获得：[物品名]。` / `你获得：[物品名] × 17。`
/// 仅匹配 MSG_ITEM 中以"你获得："开头的行（本地视角），其他玩家的"XX获得："不匹配。
/// ×N 后缀为真实数量，缺失时视为 1。
static GAIN_QTY_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^你获得：\[([^\]]+)\](?:\s*×\s*(\d+))?").unwrap());

/// 散件材料白名单（硬编码 11 种副本材料）
/// 这些材料无人竞拍时通常由散件老板统一接收
/// 五彩石系列覆盖全部等级（壹/贰/叁/肆/伍/陆级）
const SCRAPS_MATERIAL_WHITELIST: [&str; 11] = [
    "上品茶饼·兑",
    "维峰丹",
    "玛瑙",
    "猫眼石",
    "壹级五彩石",
    "贰级五彩石",
    "叁级五彩石",
    "五行石（六级）",
    "肆级五彩石",
    "伍级五彩石",
    "陆级五彩石",
];

/// 当前角色购买物品的信息（同物品多次购买累加）
#[derive(Debug, Clone, Default)]
struct PurchaseInfo {
    /// 购买数量：由购买消息前后 2 秒内的"你获得：[物品] × N。"到账事件配对求和；
    /// 无到账事件时按 1 笔计。可堆叠材料一次交易可到账多个，故为数量而非次数。
    count: u32,
    /// 累计购买价（用于判断 0 金购买=散件）
    total_price: i64,
}

/// 散件清单项（写入 RaidRecord JSON 的 scrapsItems）
///
/// 序列化为 camelCase（unitPrice / priceSource），与前端 types.ts 的 ScrapsItem 对齐。
/// v2.1.53 曾因缺少 rename_all 输出 snake_case 键，导致前端读不到单价与来源（已修复）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ScrapsItem {
    name: String,
    count: u32,
    /// 单价（金）。None 表示需用户在前端手填
    unit_price: Option<i64>,
    /// 该物品的累计实际购买价（金），来自"花费[..]购买了"消息；0 金购买（免费散件）为 0
    total_price: i64,
    /// "material" | "equipment"
    category: String,
    /// "jx3box" | "npc" | "manual"
    price_source: String,
}

/// 铜 → 金换算（四舍五入），与 drop_table::median_price_gold 口径一致
fn copper_to_gold(copper: i64) -> i64 {
    (copper + 5000) / 10000
}

/// 查询 drop_items 表中已缓存物品的单价（装备估价用）
///
/// 返回 (item_name -> price) 的映射，仅包含已缓存的物品。
/// 调用方对未命中的物品保持 unit_price = None（前端手填）。
fn query_prices_by_names(conn: &Connection, names: &[String]) -> HashMap<String, i64> {
    let mut result = HashMap::new();
    for name in names {
        if let Ok(price) = conn.query_row(
            "SELECT price FROM drop_items WHERE item_name = ?1 AND price IS NOT NULL",
            params![name],
            |row| row.get::<_, i64>(0),
        ) {
            result.insert(name.clone(), price);
        }
    }
    result
}

/// 构建 notes 中的购买记录段：当前角色拍下的全部物品名（按名称排序）。
///
/// **与物品分类解耦**：分类成功与否不影响记录——分类失败（unknown）的物品
/// （如 JX3Box 掉落表未收录的秘籍类）同样必须出现在购买记录中，否则用户
/// 拍了东西却在记录里看不到任何购买痕迹。无购买时返回 None（不写该栏目）。
fn purchases_note(purchased_items: &HashMap<String, PurchaseInfo>) -> Option<String> {
    let mut names: Vec<&str> = purchased_items.keys().map(|s| s.as_str()).collect();
    names.sort();
    if names.is_empty() {
        None
    } else {
        Some(format!("购买: {}", names.join("、")))
    }
}

/// 计算散件清单 + 估价 + 散件支出
///
/// 输入：
/// - purchased_items：当前角色购买的物品映射（来自 chatlog 解析）
/// - item_categories：物品名 -> 分类（来自 classify_drops_sync）
/// - role_server：角色所在服务器（用于 JX3Box 交易行价格查询）
///
/// 规则：
/// - 散件材料：物品名 ∈ 白名单
/// - 散件装备：category == "equipment" && total_price == 0
///
/// 估价：
/// - 散件材料：调用 JX3Box 交易行成交聚合接口获取最新市场价（真实成交），
///   失败时降级为手填。
/// - 散件装备：直接使用 drop_items.Price（NPC 卖价，单位为铜需换算为金，
///   v2.1.53 曾直接当金使用导致估价虚高上万倍），无记录时手填。
///   装备不查询交易行市场价。
///
/// 散件支出（scraps_expense）：
/// - 仅统计白名单材料的实际购买花费合计（来自"花费[..]购买了"消息的金额）。
/// - 0 金装备为免费获取，不计支出；其他装备/小铁等购买属于非散件支出，计入
///   goldExpense（总支出）但不计入散件支出。
///
/// 返回：散件清单（已按名称排序）、scrapsValue（仅含已获取单价的物品）、scrapsExpense。
fn compute_scraps_items(
    conn: &Connection,
    purchased_items: &HashMap<String, PurchaseInfo>,
    item_categories: &HashMap<String, String>,
    role_server: &str,
) -> (Vec<ScrapsItem>, i64, i64) {
    if purchased_items.is_empty() {
        return (Vec::new(), 0, 0);
    }

    // 收集所有购买的物品名，用于批量查 drop_items.Price（装备 NPC 卖价）
    let purchased_names: Vec<String> = purchased_items.keys().cloned().collect();
    let price_map = query_prices_by_names(conn, &purchased_names);

    // 仅白名单材料批量查 JX3Box 交易行市场价（装备直接用 NPC 卖价，不查市场价）
    let market_names: Vec<String> = purchased_items
        .keys()
        .filter(|name| SCRAPS_MATERIAL_WHITELIST.contains(&name.as_str()))
        .cloned()
        .collect();
    let jx3box_price_map =
        crate::drop_table::fetch_market_prices_sync(conn, &market_names, role_server);

    let mut items: Vec<ScrapsItem> = Vec::new();
    let mut total_value: i64 = 0;
    let mut scraps_expense: i64 = 0;

    for (name, info) in purchased_items {
        let category = item_categories.get(name).map(|s| s.as_str()).unwrap_or("");
        let is_material = SCRAPS_MATERIAL_WHITELIST.contains(&name.as_str());
        let is_zero_price_equipment = category == "equipment" && info.total_price == 0;

        if !is_material && !is_zero_price_equipment {
            continue;
        }

        let (unit_price, price_source) = if is_material {
            // 散件材料：优先使用 JX3Box 交易行价格
            match jx3box_price_map.get(name).copied() {
                Some(p) => (Some(p), "jx3box".to_string()),
                None => (None, "manual".to_string()),
            }
        } else {
            // 散件装备：直接使用 NPC 卖价（铜→金），无记录则手填
            match price_map.get(name).copied() {
                Some(p) => (Some(copper_to_gold(p)), "npc".to_string()),
                None => (None, "manual".to_string()),
            }
        };

        if let Some(p) = unit_price {
            total_value += info.count as i64 * p;
        }
        if is_material {
            scraps_expense += info.total_price;
        }

        items.push(ScrapsItem {
            name: name.clone(),
            count: info.count,
            unit_price,
            total_price: info.total_price,
            category: if is_material {
                "material".to_string()
            } else {
                "equipment".to_string()
            },
            price_source,
        });
    }

    // 按名称排序，保证输出稳定
    items.sort_by(|a, b| a.name.cmp(&b.name));

    (items, total_value, scraps_expense)
}

/// JCL 文件名解析结果
#[derive(Debug, Clone)]
pub(crate) struct JclFileInfo {
    /// 文件名（不含路径）
    file_name: String,
    /// 时间戳（毫秒）
    timestamp: i64,
    /// JCL 副本名（如 "25人英雄阆风悬城"）
    raid_display_name: String,
    /// 副本 ID（与 JX3Box 掉落接口的 MapID 同源，如阆风悬城=795）
    raid_id: i64,
    /// BOSS 名
    boss_name: String,
    /// BOSS 模板 ID（来自文件名，用于 JCL 内容中 NPC_INFO 的 dwTemplateID 匹配）
    boss_id: i64,
}

/// 从已按本进程会话过滤、但尚未按用户副本配置过滤的 JCL 中取最后一个场景信号。
///
/// JCL 文件名只能说明最近一场战斗，不是实时地图。相同时间戳若同时有试炼和
/// 非试炼文件，无法证明当前仍在试炼，必须按非试炼处理。
fn latest_current_session_scene(jcl_files: &[JclFileInfo]) -> Option<(i64, bool)> {
    let latest_at_ms = jcl_files.iter().map(|jcl| jcl.timestamp).max()?;
    let is_trial = jcl_files
        .iter()
        .filter(|jcl| jcl.timestamp == latest_at_ms)
        .all(|jcl| jcl.raid_display_name == TRIAL_DISPLAY_NAME);
    Some((latest_at_ms, is_trial))
}

/// JCL 文件内容分析结果
///
/// 通过解析 JCL 文件内容提取以下信息：
/// - 真实 BOSS 名（当文件名 BOSS 不在 raid_bosses 配置中时，从内容搜索）
/// - 战斗开始/结束时间（来自 FIGHT_TIME 事件，比文件名时间更精确）
/// - BOSS 击杀状态（基于同一运行时实体的参战加 type=28/HP=0 终局死亡，或专属宝箱判定）
#[derive(Debug, Clone)]
pub(super) struct JclAnalysis {
    /// 真实 BOSS 名（从 JCL 内容解析，当文件名 BOSS 不在配置中时使用）
    pub(super) boss_name: Option<String>,
    /// 战斗开始时间（毫秒，Unix timestamp）
    /// 来自首个 FIGHT_TIME 事件（bFighting=true）的时间戳
    pub(super) fight_start_ms: i64,
    /// 战斗结束时间（毫秒，Unix timestamp）
    /// 来自最后 FIGHT_TIME 事件（bFighting=false）的时间戳
    pub(super) fight_end_ms: i64,
    /// 是否按当前解析规则确认击杀；false 也可能是证据不足，并不等于确认拉脱。
    /// 宝箱与首领战斗事件参与判定，成就和奖励消息不参与。
    pub(super) is_kill: bool,
}

/// 伤害兜底与外部奖励补强共用的完整战斗证据候选。
///
/// 两条消费路径：
/// - 击杀兜底：`ExactDamage` 校验通过（有效伤害打满唯一观测 maxHP，溢出也算）即置
///   `is_kill=true`，与 HP=0 / 死亡通知 / 专属宝箱任一成立即可确认击杀；
/// - 奖励补强：同角色 10 金入账（严格 10 金优先，其次换零形式）把战斗窗口内的
///   奖励并入结算。
///
/// 它不写入 SQLite 的 JCL 缓存：缓存里的 `is_kill` 仍只代表 JCL 内的强证据，
/// 兜底判定每轮扫描基于文件内容重新计算，本结构只在单次扫描的聚类阶段消耗。
#[derive(Debug, Clone, PartialEq, Eq)]
struct DamageCompletionCandidate {
    boss_name: String,
    fight_end_ms: i64,
    /// 击杀瞬间：JCL 内对首领最后一次非零伤害的秒级时间。
    /// 打完有剧情演出的 BOSS（如史朝义）结算奖励最早可提前到这一刻附近，
    /// 结算窗口必须从这里起扫，而不是从 type=1 false 的 fight_end 起。
    kill_sec: i64,
    /// JCL 内出现了该首领的专属宝箱 NPC（“XX宝箱”或别名模板）。
    /// 茗伊在剧情演出/死亡事件丢失场景可能漏写死亡证据，但宝箱 NPC 仍会生成；
    /// 宝箱与 10 金是两条独立的兜底证据，任一成立即判击杀。
    chest_seen: bool,
}

/// 单个运行时 NPC 的击杀证据。
///
/// 仅接受同一 dwID 的参战和终局死亡（死亡通知或 HP=0）。若其后再次进入战斗或
/// 报告正血量，则前面的死亡证据已不再是终局证据。
#[derive(Default)]
struct RuntimeEntityEvidence {
    participated: bool,
    terminal_death: bool,
}

impl RuntimeEntityEvidence {
    fn observe_fight_hint(&mut self, in_fight: bool, hp: f64) {
        if in_fight {
            self.participated = true;
            self.terminal_death = false;
        } else if hp > 0.0 && self.terminal_death {
            // 终局死亡后同一 dwID 又以满血脱战，说明此前死亡不再能代表终局；
            // 后续死亡必须先有新的 bFight=true。普通脱战本身不推断新的战斗轮次。
            self.participated = false;
            self.terminal_death = false;
        }
        if hp == 0.0 {
            self.terminal_death = true;
        }
    }

    fn observe_death_notify(&mut self) {
        self.terminal_death = true;
    }

    fn is_confirmed_kill(&self) -> bool {
        self.participated && self.terminal_death
    }
}

/// chatlog 预加载记录（单条 ChatLog 行的内存表示）
///
/// 用于 scan_raid_drops_with_raids 入口处一次性加载所有 chatlog 文件中的相关记录，
/// 避免后续每个副本实例重复打开 SQLite 连接和全表扫描。
#[derive(Clone, Debug)]
pub(super) struct ChatlogRecord {
    /// 消息类型：MSG_ITEM / MSG_MONEY / MSG_ROOM / MSG_WHISPER
    msg_type: String,
    /// text 字段（消息文本）
    text: String,
    /// msg 字段（XML 格式的金额信息）
    msg: String,
    /// 时间戳（秒级）
    time_sec: i64,
    /// ChatInfo.user_global_id 与当前扫描 UID 精确匹配时为 true。
    /// legacy 主扫描仍保留未验证行；财务候选只消费 verified 行。
    identity_verified: bool,
}

/// 可供待确认记录核对的非首领奖励候选。
/// 金额保留到铜，避免 27 金 70 银 11 铜在后端候选阶段被截成 27 金。
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
struct IncomeCandidate {
    id: String,
    #[serde(rename = "time")]
    time_sec: i64,
    #[serde(rename = "amount")]
    gold: i64,
    silver: i64,
    copper: i64,
    #[serde(rename = "amountCopper")]
    amount_copper: i64,
}

/// 副本实例（聚类后的一场副本）
#[derive(Debug)]
pub(super) struct RaidInstance {
    /// 账号 UID
    account_id: String,
    /// JCL 副本名（如 "25人英雄阆风悬城"）
    pub(super) raid_display_name: String,
    /// 副本 MapID（与 JX3Box 掉落接口同源，如阆风悬城=795）
    /// 取自 JCL 文件名的副本 ID，用于查询理论掉落表
    map_id: i64,
    /// 副本开始时间：第一个成功击杀 JCL 的文件名时间（毫秒）
    pub(super) start_time: i64,
    /// 副本结束时间：最后一个成功击杀 JCL 的战斗结束时间（毫秒）
    #[allow(dead_code)]
    end_time: i64,
    /// 最后一个 JCL（含拉托）的文件名时间（毫秒），用于确定聊天记录结束范围
    last_jcl_time: i64,
    /// 已击杀 BOSS 名列表（按 raid_bosses 顺序）
    pub(super) bosses_killed: Vec<String>,
    /// 成功击杀的 JCL 文件名列表（仅通关的）
    jcl_files: Vec<String>,
    /// 每个成功 JCL 对应的 BOSS 名（与 jcl_files 一一对应）
    jcl_boss_names: Vec<String>,
    /// 成功击杀 BOSS 数（=通关 JCL 数）
    pub(super) boss_kill_count: u32,
    /// 聊天记录分析的起始时间（毫秒）
    /// 取首个成功 JCL 的战斗开始时间（fight_start_ms），比文件名时间更精确
    first_gold_time: i64,
}

/// 游戏目录缓存。
///
/// `get_game_directory` 会读 app_config 并做路径补全，而 app_config 的读取内部会
/// `db::init_db()`。单轮「扫描本周」里它被调用 40+ 次（每账号一次 + live 轮询每轮两次），
/// 每次都白白重开一次数据库连接并重新探测目录。这里缓存补全结果，
/// 仅在 `set_game_directory` / `reset_setup` 修改配置时失效。
static GAME_DIRECTORY_CACHE: Mutex<Option<String>> = Mutex::new(None);

/// 使游戏目录缓存失效（配置变更时调用）
pub(crate) fn invalidate_game_directory_cache() {
    if let Ok(mut guard) = GAME_DIRECTORY_CACHE.lock() {
        *guard = None;
    }
}

/// 从 app_config 获取游戏目录（自动补全为 bin/zhcn_hd 运行目录）
/// 茗伊进度补齐（progress.rs）复用同一目录来源。
pub(crate) fn get_game_directory() -> Result<String, String> {
    // 测试会在同一进程内反复改写 game_directory 配置，缓存会导致串场，测试下直读。
    if !cfg!(test) {
        if let Some(cached) = GAME_DIRECTORY_CACHE
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
        {
            return Ok(cached);
        }
    }

    let config = app_config::get_app_config_internal()?;
    let raw = config
        .game_directory
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "未配置游戏目录".to_string())?;
    // 补全路径（如 E:\Game\SeasunGame → E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd）
    let resolved = crate::game_directory::resolve_game_runtime_directory(&raw);
    if resolved != raw {
        log::info!("[DropScanner] 游戏目录补全: {} → {}", raw, resolved);
    }
    if !cfg!(test) {
        if let Ok(mut guard) = GAME_DIRECTORY_CACHE.lock() {
            *guard = Some(resolved.clone());
        }
    }
    Ok(resolved)
}

/// 角色在数据库中的 UUID 身份
struct DbRoleIdentity {
    /// roles.id（UUID）
    role_id: String,
    /// accounts.id（UUID）
    account_id: String,
    /// 角色名（用于匹配 chatlog 支出消息中的买家）
    role_name: String,
    /// 服务器（用于扫描记录 JSON 的 server 字段）
    server: String,
    /// 大区（用于扫描记录 JSON 的 region 字段）
    region: String,
}

/// 把「角色名·区服」规范化为角色名（区别于按空格清洗的 `normalize_role_name`）。
///
/// 茗伊装备库 OwnerInfo.ownername 可能是「发白少·梦江南」格式，而 roles 表
/// 只存角色名（如"发白少"）。这里只做**名字清洗**：仅当「·」后缀与本次解析出的
/// 区服完全一致时才剥掉后缀；后缀不一致说明「·」属于角色名本身，原样返回，
/// 不猜测、不剥离。
///
/// 清洗后仍然按「角色名 + 区服」严格匹配 —— 这只是把同一个身份用统一写法
/// 表达出来，并没有放宽区服条件，也不会产生任何回退分支。
fn strip_matching_server_suffix<'a>(role_name: &'a str, server: &str) -> &'a str {
    match role_name.split_once('·') {
        Some((name_part, suffix)) if !name_part.is_empty() && suffix == server => name_part,
        _ => role_name,
    }
}

/// 查询库中与 `role_name` 同名、但区服不匹配的角色，返回它们实际登记的区服。
///
/// 只用于**诊断提示**，绝不参与匹配决策：不同区服可能存在同名角色，
/// 任何「只按角色名」的兜底都会把副本记录写到别的区服的角色身上。
///
/// 返回去重后的区服列表；NULL / 空值统一显示为「(空)」，让「区服没填」
/// 这种肉眼看不出来的情况也能被用户认出来。
fn stored_servers_for_role_name(conn: &Connection, role_name: &str) -> Vec<String> {
    let mut statement = match conn.prepare(
        "SELECT DISTINCT COALESCE(NULLIF(TRIM(r.server), ''), '(空)') AS stored_server \
         FROM roles r \
         WHERE REPLACE(REPLACE(r.name, ' ', ''), '\u{3000}', '') = REPLACE(REPLACE(?1, ' ', ''), '\u{3000}', '') \
         ORDER BY stored_server",
    ) {
        Ok(statement) => statement,
        Err(error) => {
            log::warn!(
                "[DropScanner] 查询同名角色区服失败 name={}: {}",
                role_name,
                error
            );
            return Vec::new();
        }
    };

    let rows = match statement.query_map(params![role_name], |row| row.get::<_, String>(0)) {
        Ok(rows) => rows,
        Err(error) => {
            log::warn!(
                "[DropScanner] 查询同名角色区服失败 name={}: {}",
                role_name,
                error
            );
            return Vec::new();
        }
    };

    rows.filter_map(|row| match row {
        Ok(server) => Some(server),
        Err(error) => {
            log::warn!(
                "[DropScanner] 读取同名角色区服失败 name={}: {}",
                role_name,
                error
            );
            None
        }
    })
    .collect()
}

/// `resolve_db_role_identity` 的结果。
///
/// 三种情况必须分开：解析失败是文件问题，未登记是数据问题，
/// 混成一个 None 会让用户完全看不出该去哪里修。
enum RoleIdentityLookup {
    /// 严格按「角色名 + 区服」命中 roles 表。
    Matched(DbRoleIdentity),
    /// `info.jx3dat` 无法解析（文件缺失 / 无 uid 字段）。
    Unparsed,
    /// 解析成功，但 roles 表中没有「该角色名 + 该区服」的行。
    Unregistered(UnregisteredRoleInfo),
}

/// info.jx3dat 提供数字 uid + role_name + server，
/// 但 records 表的 account_id/role_id 是 UUID 格式。
/// 必须通过 role_name + server 查询 roles 表得到 UUID。
///
/// **严格匹配**：角色名（去空格、清掉「·区服」后缀后）+ 区服必须同时相等；
/// 不同账号在同一区服可有同名角色，因此账号目录名可对上时联表 `accounts`
/// 精确消歧。不做「只按角色名」匹配，也不对 NULL 区服做兜底 ——
/// 不同区服存在同名角色，任何放宽都会把副本记录写到别的角色身上。
/// 匹配失败只产出诊断信息，由用户修正登记的区服。
fn resolve_db_role_identity(
    conn: &Connection,
    account_dir: &Path,
    game_path: &Path,
) -> Result<RoleIdentityLookup, String> {
    let info_path = account_dir.join("info.jx3dat");
    let identity = match parse_info_jx3dat(&info_path, Some(game_path)) {
        Some(id) => id,
        None => {
            log::warn!(
                "[DropScanner] 无法解析 info.jx3dat: {}",
                info_path.display()
            );
            return Ok(RoleIdentityLookup::Unparsed);
        }
    };

    // 角色名（先清掉「·区服」后缀与空格）+ 区服必须同时相等。
    // 名字清洗只改变写法，区服条件始终参与比对。
    // 不同账号在同一区服可以有同名角色（角色名只在同账号同区服唯一），
    // 因此先按账号目录名精确消歧，避免把副本记录挂到另一个账号的同名角色。
    let normalized_name = strip_matching_server_suffix(&identity.role_name, &identity.server);
    // 账号名用于按账号消歧：茗伊目录名只是角色 uid（如 432345564255147961@zhcn_hd），
    // 不是游戏账号名；真实账号取自角色快照的 account 字段，取不到时才退回目录名。
    let account_name = crate::mingyi::role_snapshot::read_role_snapshot_from_dir(account_dir)
        .map(|snapshot| snapshot.account.trim().to_string())
        .filter(|account| !account.is_empty())
        .unwrap_or_else(|| {
            account_dir
                .file_name()
                .map(|name| {
                    name.to_string_lossy()
                        .trim_end_matches("@zhcn_hd")
                        .to_string()
                })
                .unwrap_or_default()
        });

    let (resolved, matched_by_account) = match find_registered_role_id_by_uid(conn, &identity.uid)
        .and_then(|role_id| {
            conn.query_row(
                "SELECT account_id FROM roles WHERE id = ?1",
                params![role_id],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .map(|account_id| (role_id, account_id))
        }) {
        // uid 命中：角色改名 / 转服后仍指向同一条角色记录，
        // 顺便把库里的角色名与区服同步为当前身份（改名跟随）
        Some(row) => {
            if let Err(error) = sync_registered_role_identity(
                conn,
                &identity.uid,
                normalized_name,
                &identity.server,
                &db::get_local_timestamp(),
            ) {
                log::warn!(
                    "[DropScanner] 同步角色名/区服失败 uid={}: {}",
                    identity.uid,
                    error
                );
            }
            (Some(row), true)
        }
        None => find_registered_role_row(conn, normalized_name, &identity.server, &account_name),
    };

    if !matched_by_account && resolved.is_some() {
        // 账号名对不上时（旧数据账号名与登录账号写法不一致）退回按名字 + 区服匹配，
        // 但同服同名多于一个时结果仍然不可靠，留下可排查的告警
        let same_name_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM roles r \
                 WHERE REPLACE(REPLACE(r.name, ' ', ''), '\u{3000}', '') = REPLACE(REPLACE(?1, ' ', ''), '\u{3000}', '') \
                 AND r.server = ?2",
                params![normalized_name, identity.server],
                |row| row.get(0),
            )
            .unwrap_or(0);
        if same_name_count > 1 {
            log::warn!(
                "[DropScanner] 区服 {} 下存在 {} 个同名角色，账号目录 {} 无法确定归属，已按查询顺序取第一个，请检查账号名是否与游戏账号一致",
                identity.server,
                same_name_count,
                account_dir.display()
            );
        }
    }

    match resolved {
        Some((role_id, account_id)) => {
            log::info!(
                "[DropScanner] 角色身份映射: uid={}, name={}, server={} -> role_id={}, account_id={}",
                identity.uid,
                identity.role_name,
                identity.server,
                role_id,
                account_id
            );

            // 修复孤儿记录：role_id 匹配但 account_id 不一致的记录
            // 场景：账号被删除后重新添加（手动/导入），account_id 变了但 role_id 不变
            let orphan_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM records WHERE role_id = ?1 AND account_id != ?2",
                    params![&role_id, &account_id],
                    |row| row.get(0),
                )
                .unwrap_or(0);

            if orphan_count > 0 {
                // 更新表列
                let updated = conn.execute(
                    "UPDATE records SET account_id = ?1 WHERE role_id = ?2 AND account_id != ?1",
                    params![&account_id, &role_id],
                ).map_err(|e| format!("更新孤儿记录 account_id 失败: {}", e))?;
                // 同步更新 JSON data 中的 accountId 字段（前端从 data 读取）
                // 过滤条件改用 account_id 列（已存在），避免 json_extract 全表扫描
                conn.execute(
                    "UPDATE records SET data = json_set(data, '$.accountId', ?1) \
                     WHERE role_id = ?2 AND account_id != ?1",
                    params![&account_id, &role_id],
                )
                .map_err(|e| format!("更新孤儿记录 JSON accountId 失败: {}", e))?;
                log::info!(
                    "[DropScanner] 修复 {} 条孤儿记录: role_id={} -> account_id={} (rows affected: {})",
                    orphan_count,
                    role_id,
                    account_id,
                    updated
                );
            }

            Ok(RoleIdentityLookup::Matched(DbRoleIdentity {
                role_id,
                account_id,
                role_name: identity.role_name.clone(),
                server: identity.server.clone(),
                region: identity.region.clone(),
            }))
        }
        None => {
            // 严格按「角色名 + 区服」匹配失败。区分两种原因并给出可执行提示：
            // 库中无同名角色 → 需要添加；库中有同名角色 → 区服登记值不一致。
            // 诊断查询同样用清洗后的名字，否则「发白少·梦江南」会误报成「无同名角色」。
            let stored_servers = stored_servers_for_role_name(conn, normalized_name);
            if stored_servers.is_empty() {
                log::warn!(
                    "[DropScanner] 角色未在数据库中登记，跳过: uid={}, name={}, server={}（库中无同名角色，请在角色管理中新增该角色）",
                    identity.uid,
                    identity.role_name,
                    identity.server
                );
            } else {
                log::warn!(
                    "[DropScanner] 角色区服与数据库登记值不一致，跳过: uid={}, name={}, server={}（库中同名角色登记的区服: {}，请核对后修正该角色的区服）",
                    identity.uid,
                    identity.role_name,
                    identity.server,
                    stored_servers.join(" / ")
                );
            }
            Ok(RoleIdentityLookup::Unregistered(UnregisteredRoleInfo {
                uid: identity.uid,
                role_name: identity.role_name,
                server: identity.server,
                stored_servers,
            }))
        }
    }
}

/// 解析 JCL 文件名
///
/// 格式：YYYY-MM-DD-HH-MM-SS-副本名(副本ID)-BOSS名(BOSS ID).jcl
/// 从 JCL 文件名提取日期前缀（YYYY-MM-DD）
/// 文件名格式：YYYY-MM-DD-HH-MM-SS-副本名(副本ID)-BOSS名(BOSS ID).jcl
/// 仅做轻量字符串提取，不做 regex/chrono 解析，用于快速范围过滤
fn extract_date_prefix(file_name: &str) -> Option<String> {
    // 文件名至少需要 10 个字符来包含 YYYY-MM-DD
    if file_name.len() < 10 {
        return None;
    }
    let prefix = &file_name[..10];
    // 验证格式：YYYY-MM-DD
    let bytes = prefix.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    // 验证年月日均为数字
    for (index, byte) in bytes.iter().enumerate() {
        if index == 4 || index == 7 {
            continue;
        }
        if !byte.is_ascii_digit() {
            return None;
        }
    }
    Some(prefix.to_string())
}

/// 将 Unix 毫秒时间戳转换为本地时区（UTC+8）的日期字符串 YYYY-MM-DD
/// 用于与 JCL 文件名前缀做字符串比较
fn timestamp_to_local_date_string(ms: i64) -> String {
    // 转换为 UTC+8 的秒级时间戳
    let local_secs = (ms / 1000) + 8 * 3600;
    let days = local_secs.div_euclid(86400);
    // 1970-01-01 起的天数转日期
    let (year, month, day) = days_to_ymd(days);
    format!("{:04}-{:02}-{:02}", year, month, day)
}

/// 将 1970-01-01 起的天数转换为年月日
fn days_to_ymd(days: i64) -> (i32, u32, u32) {
    // 使用 chrono 做转换，确保正确性
    let date = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap() + chrono::Duration::days(days);
    (date.year(), date.month(), date.day())
}

fn parse_jcl_filename(file_name: &str) -> Option<JclFileInfo> {
    // 先尝试 UTF-8 解析，如果不是则可能是 GBK 编码的 bytes
    // 但由于 Rust 的 OsString 在 Windows 上可能是 WTF-8/UTF-8，
    // 我们直接用正则解析字符串形式
    let caps = JCL_FILENAME_RE.captures(file_name)?;

    let year: i32 = caps[1].parse().ok()?;
    let month: u32 = caps[2].parse().ok()?;
    let day: u32 = caps[3].parse().ok()?;
    let hour: u32 = caps[4].parse().ok()?;
    let min: u32 = caps[5].parse().ok()?;
    let sec: u32 = caps[6].parse().ok()?;

    // 构建时间戳（毫秒）
    // JCL 文件名为本地时间（UTC+8），将其视为 UTC+8 时间后转换为 Unix 毫秒时间戳
    let dt = chrono::NaiveDateTime::new(
        chrono::NaiveDate::from_ymd_opt(year, month, day)?,
        chrono::NaiveTime::from_hms_opt(hour, min, sec)?,
    );
    // dt.and_utc() 把 dt 当作 UTC，得到的 timestamp_millis 比"UTC+8 时间对应的 Unix 时间戳"多 8 小时
    // 因此需要减去 8*3600*1000 毫秒，得到正确的 Unix 时间戳
    let timestamp = dt.and_utc().timestamp_millis() - 8 * 3600 * 1000;

    Some(JclFileInfo {
        file_name: file_name.to_string(),
        timestamp,
        raid_display_name: caps[7].to_string(),
        raid_id: caps[8].parse().unwrap_or(0),
        boss_name: caps[9].to_string(),
        boss_id: caps[10].parse().unwrap_or(0),
    })
}

/// 旧扫描接口仅供回归/诊断测试复用；生产入口统一走带试炼上下文的单次枚举。
///
/// 这里把两个列表合并返回，保持测试夹具「一次拿到全部 JCL」的历史行为；
/// 生产路径必须显式区分常规窗口与试炼上下文，不得复用本函数。
#[cfg(test)]
fn scan_jcl_files(
    account_dir: &Path,
    since_ms: i64,
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<JclFileInfo>, String> {
    let (mut jcl_files, trial_jcl_files, _) =
        scan_jcl_files_with_trial_context(account_dir, since_ms, start_ms, end_ms, 0)?;
    jcl_files.extend(trial_jcl_files);
    jcl_files.sort_by_key(|file| file.timestamp);
    Ok(jcl_files)
}

/// 一次目录遍历同时构建常规团本的原窗口和试炼的本游戏周上下文。
///
/// 常规团本仍完全遵守原有的 `since_ms`（文件 mtime）及 `start_ms/end_ms`（文件名
/// 时间）限制；只有文件名明确为试炼之地的 JCL 可以越过 `since_ms`，供跨进程续打
/// 恢复前序关卡。终局是否输出由调用方传给试炼解析器的独立范围控制。
///
/// 两个返回列表互斥：试炼之地的 JCL 只会出现在 `trial_jcl_files`，绝不进入
/// `regular_jcl_files`。需要「任意下一场战斗（含试炼）」的调用方自行合并两个列表。
#[cfg(test)]
fn scan_jcl_files_with_trial_context(
    account_dir: &Path,
    since_ms: i64,
    start_ms: i64,
    end_ms: i64,
    trial_context_start_ms: i64,
) -> Result<(Vec<JclFileInfo>, Vec<JclFileInfo>, bool), String> {
    let scanned = scan_jcl_files_with_trial_history(
        account_dir,
        since_ms,
        start_ms,
        end_ms,
        trial_context_start_ms,
    )?;
    Ok((
        scanned.regular,
        scanned.trial_context,
        scanned.has_current_session_trial,
    ))
}

/// 一次目录枚举的结果。试炼日志分为当前解析上下文与更早的历史候选：
/// 历史只提供文件名和元数据，只有试炼解析器发现待补终局时才按需回读内容。
struct ScannedJclFiles {
    regular: Vec<JclFileInfo>,
    trial_context: Vec<JclFileInfo>,
    trial_history: Vec<JclFileInfo>,
    has_current_session_trial: bool,
}

fn scan_jcl_files_with_trial_history(
    account_dir: &Path,
    since_ms: i64,
    start_ms: i64,
    end_ms: i64,
    trial_context_start_ms: i64,
) -> Result<ScannedJclFiles, String> {
    let combat_logs_dir = account_dir.join("userdata").join("combat_logs");
    if !combat_logs_dir.exists() {
        return Ok(ScannedJclFiles {
            regular: Vec::new(),
            trial_context: Vec::new(),
            trial_history: Vec::new(),
            has_current_session_trial: false,
        });
    }
    // 没有任何本进程新增 JCL 时，不必为了试炼上下文每 30 秒枚举、探测并解析
    // 本周旧日志；下一份新 JCL 写入会更新目录 mtime，再走完整的单次枚举。
    if since_ms > 0 {
        if let Ok(dir_mtime) = std::fs::metadata(&combat_logs_dir).and_then(|meta| meta.modified())
        {
            let dir_mtime_ms = dir_mtime
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0);
            if dir_mtime_ms < since_ms {
                return Ok(ScannedJclFiles {
                    regular: Vec::new(),
                    trial_context: Vec::new(),
                    trial_history: Vec::new(),
                    has_current_session_trial: false,
                });
            }
        }
    }

    // 离线路径（「扫描本周」等，since_ms=0）也走完整枚举。
    //
    // 这里曾经用「目录 mtime + 扫描窗口」做缓存键复用上一次枚举结果，但 Windows
    // 上目录 mtime 并不可靠（同一目录连续写入文件，实测约 99% 的情况 mtime 不变），
    // 命中后会返回过期枚举，漏掉新产生的 JCL。而完整枚举只做 read_dir 和文件名
    // 解析，不打开任何 JCL 内容，相对本函数后续的文件解析可以忽略，因此不再缓存。
    scan_jcl_files_full_range(
        &combat_logs_dir,
        since_ms,
        start_ms,
        end_ms,
        trial_context_start_ms,
    )
}

/// 完整枚举 combat_logs 目录：按文件名日期窗口过滤并分类常规/试炼 JCL。
///
/// `since_ms > 0`（实时会话）时额外按文件 mtime 过滤本会话文件；
/// 离线路径传 0（离线语义本就不做 mtime 过滤，仅靠目录 mtime 缓存去重）。
fn scan_jcl_files_full_range(
    combat_logs_dir: &Path,
    since_ms: i64,
    start_ms: i64,
    end_ms: i64,
    trial_context_start_ms: i64,
) -> Result<ScannedJclFiles, String> {
    let start_date = (start_ms > 0).then(|| timestamp_to_local_date_string(start_ms));
    let end_date = (end_ms > 0).then(|| timestamp_to_local_date_string(end_ms));
    let mut regular_jcl_files = Vec::new();
    let mut trial_context_files = Vec::new();
    let mut trial_history_files = Vec::new();
    let mut skipped_old = 0u32;
    let mut skipped_out_of_range = 0u32;
    let mut failed_parse = 0u32;
    let mut has_current_session_trial = false;

    let entries = std::fs::read_dir(combat_logs_dir).map_err(|e| {
        format!(
            "读取 combat_logs 目录失败: {} - {}",
            combat_logs_dir.display(),
            e
        )
    })?;

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("jcl") {
            continue;
        }

        let file_name = entry.file_name().to_string_lossy().to_string();
        let is_trial = file_name.contains("-试炼之地(");
        let in_regular_date_range = extract_date_prefix(&file_name).is_none_or(|date| {
            start_date
                .as_ref()
                .is_none_or(|start| date.as_str() >= start.as_str())
                && end_date
                    .as_ref()
                    .is_none_or(|end| date.as_str() <= end.as_str())
        });
        // 试炼历史不设起始日期：只要在本次输出上界之前，都先保留文件名候选，
        // 内容是否读取由解析器按需决定。常规团本仍严格受 start_date 约束。
        let in_trial_date_range = is_trial
            && end_date.as_ref().is_none_or(|end| {
                extract_date_prefix(&file_name).is_none_or(|date| date.as_str() <= end.as_str())
            });
        if !in_regular_date_range && !in_trial_date_range {
            skipped_out_of_range += 1;
            continue;
        }

        let Some(info) = parse_jcl_filename(&file_name) else {
            failed_parse += 1;
            log::warn!("[DropScanner] 无法解析 JCL 文件名: {}", file_name);
            continue;
        };

        let in_regular_range = (start_ms <= 0 || info.timestamp >= start_ms)
            && (end_ms <= 0 || info.timestamp < end_ms);
        let in_trial_context = info.raid_display_name == TRIAL_DISPLAY_NAME
            && (trial_context_start_ms <= 0 || info.timestamp >= trial_context_start_ms)
            && (end_ms <= 0 || info.timestamp < end_ms);
        let in_trial_history = info.raid_display_name == TRIAL_DISPLAY_NAME
            && !in_trial_context
            && (end_ms <= 0 || info.timestamp < end_ms);
        // 常规团本仍按原窗口读取 mtime；试炼则只为可能作为本次终局来源的周内
        // 文件读取一次 mtime。这样文件名早于扫描下界、但终局消息晚于下界的
        // JCL（例如 06:59 开战、07:01 结算）不会被错过。
        let session_eligible = if since_ms > 0 && (in_regular_range || in_trial_context) {
            match entry.metadata().and_then(|meta| meta.modified()) {
                Ok(mtime) => mtime
                    .duration_since(UNIX_EPOCH)
                    .map(|duration| duration.as_millis() as i64 >= since_ms)
                    .unwrap_or(true),
                Err(_) => true,
            }
        } else {
            true
        };
        let is_trial_log = info.raid_display_name == TRIAL_DISPLAY_NAME;
        let regular_session_eligible = !in_regular_range || session_eligible;
        let trial_session_eligible = in_trial_context && session_eligible;
        if is_trial_log && trial_session_eligible {
            has_current_session_trial = true;
        }
        // 试炼之地不属于团本统计：它只进入试炼上下文列表，绝不混入常规窗口。
        // 一旦混入，会连带污染结算补强窗口的截断点、歧义邻居扫描与团本聚类。
        if !is_trial_log {
            if regular_session_eligible && in_regular_range {
                regular_jcl_files.push(info.clone());
            } else if !regular_session_eligible {
                skipped_old += 1;
            }
        }

        if in_trial_context {
            trial_context_files.push(info);
        } else if in_trial_history {
            trial_history_files.push(info);
        }
    }

    regular_jcl_files.sort_by_key(|file| file.timestamp);
    trial_context_files.sort_by_key(|file| file.timestamp);
    trial_history_files.sort_by_key(|file| file.timestamp);
    log::info!(
        "[DropScanner] JCL 单次扫描完成: 常规窗口 {} 个, 试炼周上下文 {} 个, 试炼历史候选 {} 个, 跳过历史 {} 个, 跳过范围外 {} 个, 解析失败 {} 个",
        regular_jcl_files.len(),
        trial_context_files.len(),
        trial_history_files.len(),
        skipped_old,
        skipped_out_of_range,
        failed_parse
    );
    Ok(ScannedJclFiles {
        regular: regular_jcl_files,
        trial_context: trial_context_files,
        trial_history: trial_history_files,
        has_current_session_trial,
    })
}

/// 查找指定账号在 `after_ms` 时间戳之后的第一个 JCL 文件时间戳
///
/// 用于历史记录复核：判断某副本实例之后是否产生了新 JCL（副本切换信号）。
/// 仅遍历目录并解析文件名，不读取文件内容。
///
/// - `account_dir`：茗伊账号目录（如 `.../{uid}@zhcn_hd`）
/// - `after_ms`：JCL 时间戳下限（毫秒），查找 timestamp > after_ms 的最小时间戳
///
/// 返回 `Ok(None)` 表示无后续 JCL 或目录不存在。
fn find_next_jcl_time_after(account_dir: &Path, after_ms: i64) -> Result<Option<i64>, String> {
    let combat_logs_dir = account_dir.join("userdata").join("combat_logs");
    if !combat_logs_dir.exists() {
        return Ok(None);
    }

    let mut next: Option<i64> = None;
    let entries = std::fs::read_dir(&combat_logs_dir).map_err(|e| {
        format!(
            "读取 combat_logs 目录失败: {} - {}",
            combat_logs_dir.display(),
            e
        )
    })?;

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("jcl") {
            continue;
        }
        let file_name = match path.file_name().and_then(|s| s.to_str()) {
            Some(n) => n,
            None => continue,
        };
        if let Some(jcl) = parse_jcl_filename(file_name) {
            if jcl.timestamp > after_ms {
                next = Some(next.map_or(jcl.timestamp, |n| n.min(jcl.timestamp)));
            }
        }
    }
    Ok(next)
}

/// 解析副本实例的"下一条 JCL"时间戳（副本切换信号）
///
/// 取值优先级：
/// 1. 本次扫描区间内的 JCL 时间戳（严格晚于 `last_jcl_time`）。批量路径的区间覆盖整个
///    CD 窗口，可以完整观察到后续副本产生的 JCL，所以优先采用扫描结果；
/// 2. 区间内找不到时，回退到调用方已知的 `known_next_jcl_time`。复核路径的扫描上界
///    `scan_end_ms` 就是它，而 `scan_jcl_files` 的上界是开区间
///    （`timestamp >= end_ms` 即跳过），该 JCL 必然不出现在扫描结果中，必须由调用方提供；
///    否则"副本已切换"信号会在被消费前被自己截断（条件 6 恒不成立、副本一直停在 scanning，
///    同时 chatlog 窗口回退到 now_ms 而吞掉后一副本的拍卖/结算事件）。
///
/// 两种来源都要求 `> last_jcl_time`，保证该信号只作用于时间上确实位于其之前的实例，
/// 避免误判同一次扫描产出的其他实例。
///
/// `scanned_timestamps` 需按升序排列（调用处已排序），这样返回的是最小的可用切换点。
fn resolve_next_jcl_time(
    scanned_timestamps: &[i64],
    last_jcl_time: i64,
    known_next_jcl_time: Option<i64>,
) -> Option<i64> {
    scanned_timestamps
        .iter()
        .find(|&&t| t > last_jcl_time)
        .copied()
        .or_else(|| known_next_jcl_time.filter(|&t| t > last_jcl_time))
}

/// 将 JCL 文件列表聚类为副本实例
///
/// 聚类规则（基于 JCL 内容分析的方案）：
/// 1. 按时间戳升序排序所有 JCL
/// 2. 按 JCL 顺序遍历，连续相同 raid_display_name 的 JCL 归为同一组
///    （raid_display_name 变化即开始新组，不再使用30分钟间隔聚类）
/// 3. 对每组使用 JclAnalysis.is_kill 筛选已确认击杀的 JCL
/// 4. 构建 RaidInstance（只含通关 JCL）
///
/// 副本会话时间间隔阈值（毫秒）
///
/// 当两个相邻 JCL 的时间间隔超过此阈值时，即使副本名相同也视为不同的副本会话。
/// 一次副本会话通常 30~90 分钟，相邻 JCL 间隔通常 < 30 分钟（含拉托重打）。
/// 2 小时阈值可稳定区分同副本的多次独立会话（含跨天、跨周场景）。
const RAID_SESSION_GAP_MS: i64 = 2 * 60 * 60 * 1000;

/// 检查指定时间范围内 chatlog 是否有"每人底薪"记录
/// 用于 2 小时阈值分割决策和中间工资检查
#[allow(dead_code)]
fn has_salary_between(chatlogs: &[ChatlogMeta], start_ms: i64, end_ms: i64) -> bool {
    let start_sec = start_ms / 1000;
    let end_sec = end_ms / 1000;
    for meta in chatlogs {
        if !meta.covers_range(start_ms, end_ms) {
            continue;
        }
        if let Ok(conn) = Connection::open(&meta.path) {
            let has = conn.query_row(
                "SELECT COUNT(*) FROM ChatLog WHERE time >= ?1 AND time <= ?2 AND type IN ('MSG_ROOM', 'MSG_WHISPER', 'MSG_TEAM') AND text LIKE '%每人底薪%'",
                params![start_sec, end_sec],
                |row| row.get::<_, i64>(0),
            ).unwrap_or(0) > 0;
            if has {
                return true;
            }
        }
    }
    false
}

/// 在预加载的 chatlog 记录中检查指定时间范围是否有"每人底薪"记录
/// 用于 cluster_raid_instances，避免重复打开 SQLite 连接
pub(super) fn has_salary_in_records(records: &[ChatlogRecord], start_ms: i64, end_ms: i64) -> bool {
    let start_sec = start_ms / 1000;
    let end_sec = end_ms / 1000;
    // 二分查找时间范围起点
    let start_idx = records.partition_point(|r| r.time_sec < start_sec);
    records[start_idx..]
        .iter()
        .take_while(|r| r.time_sec <= end_sec)
        .any(|r| is_salary_channel(&r.msg_type) && r.text.contains("每人底薪"))
}

pub(super) fn cluster_raid_instances(
    account_id: &str,
    jcl_files: Vec<JclFileInfo>,
    jcl_analyses: &HashMap<String, JclAnalysis>,
    preloaded_records: &[ChatlogRecord],
) -> Vec<RaidInstance> {
    // 1. 按时间戳排序
    let mut sorted_files = jcl_files;
    sorted_files.sort_by_key(|f| f.timestamp);

    let mut instances: Vec<RaidInstance> = Vec::new();
    let mut current_group: Vec<JclFileInfo> = Vec::new();
    let mut current_raid_name: Option<String> = None;

    for jcl in sorted_files {
        // 判定是否需要开始新组：
        // 1) 副本名变化，或
        // 2) 与当前组最后一个 JCL 的时间间隔超过会话阈值（防止跨天/跨周的相同副本被合并）
        let name_changed = current_raid_name.as_deref() != Some(&jcl.raid_display_name);
        let time_gap_exceeded = current_group
            .last()
            .map(|last: &JclFileInfo| jcl.timestamp - last.timestamp > RAID_SESSION_GAP_MS)
            .unwrap_or(false);

        // 2小时阈值智能分组：
        // - 副本名变化 → 必定分割
        // - 时间间隔 > 2h 且前组有 boss 击杀 → 分割（无论是否有工资）
        // - 时间间隔 > 2h 但前组无击杀 → 不分割（避免对无已确认击杀的组做无谓分割）
        // - 时间间隔 <= 2h 但中间有工资记录 → 强制分割（发工资说明上个副本已结算）
        let should_split = if name_changed {
            true
        } else if time_gap_exceeded {
            // 2小时阈值增强：前一组必须有 boss 击杀才分割
            let prev_has_kill = current_group.iter().any(|jcl| {
                jcl_analyses
                    .get(&jcl.file_name)
                    .map(|a| a.is_kill)
                    .unwrap_or(false)
            });
            if !prev_has_kill {
                log::info!(
                    "[DropScanner] 副本 {} 时间间隔 > {}h 但前组无击杀，不分割",
                    jcl.raid_display_name,
                    RAID_SESSION_GAP_MS / 3600000,
                );
                false
            } else {
                // 检查中间是否发过工资
                let gap_start = current_group.last().unwrap().timestamp;
                let gap_end = jcl.timestamp;
                let has_salary = has_salary_in_records(preloaded_records, gap_start, gap_end);
                if has_salary {
                    log::info!(
                        "[DropScanner] 副本 {} 时间间隔 > {}h 且中间有工资记录，分割",
                        jcl.raid_display_name,
                        RAID_SESSION_GAP_MS / 3600000,
                    );
                }
                true // 前组有击杀就分割（无论是否有工资，超过2h都应分割）
            }
        } else {
            // 时间间隔未超过2小时，但检查中间是否发过工资
            if !current_group.is_empty() {
                let gap_start = current_group.last().unwrap().timestamp;
                let gap_end = jcl.timestamp;
                // 只有前组有击杀时才做工资检查（避免对无已确认击杀的组做无谓查询）
                let prev_has_kill = current_group.iter().any(|jcl| {
                    jcl_analyses
                        .get(&jcl.file_name)
                        .map(|a| a.is_kill)
                        .unwrap_or(false)
                });
                if prev_has_kill && has_salary_in_records(preloaded_records, gap_start, gap_end) {
                    log::info!(
                        "[DropScanner] 副本 {} 中间有工资记录，强制分割为两个副本",
                        jcl.raid_display_name,
                    );
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };

        if should_split {
            if !current_group.is_empty() {
                if let Some(instance) =
                    build_raid_instance(account_id, &current_group, jcl_analyses)
                {
                    instances.push(instance);
                }
                current_group.clear();
            }
            current_raid_name = Some(jcl.raid_display_name.clone());
        }
        current_group.push(jcl);
    }
    // 处理最后一组
    if !current_group.is_empty() {
        if let Some(instance) = build_raid_instance(account_id, &current_group, jcl_analyses) {
            instances.push(instance);
        }
    }

    // 按开始时间排序
    instances.sort_by_key(|i| i.start_time);
    instances
}

/// 获取 JCL 的有效 BOSS 名（优先使用 JclAnalysis 的内容搜索结果，回退到文件名 BOSS）
fn get_effective_boss_name(
    jcl: &JclFileInfo,
    jcl_analyses: &HashMap<String, JclAnalysis>,
) -> String {
    jcl_analyses
        .get(&jcl.file_name)
        .and_then(|a| a.boss_name.clone())
        .unwrap_or_else(|| jcl.boss_name.clone())
}

/// 从一组同副本名的 JCL 构建一个 RaidInstance
///
/// 通关判定只使用专属宝箱，或同一运行时实体的参战加终局死亡（type=28/HP=0）证据。
/// 每个连续相同 BOSS 的子组只取最后一份已确认击杀的 JCL，不根据名称差异或文件顺序补记击杀。
/// 若整组没有可计入的击杀（包括证据不足），返回 None 跳过。
fn build_raid_instance(
    account_id: &str,
    group: &[JclFileInfo],
    jcl_analyses: &HashMap<String, JclAnalysis>,
) -> Option<RaidInstance> {
    // 1. 按连续相同 BOSS 名分组
    let mut boss_groups: Vec<Vec<&JclFileInfo>> = Vec::new();
    let mut current_boss_name: Option<String> = None;
    for jcl in group {
        let boss_name = get_effective_boss_name(jcl, jcl_analyses);
        if current_boss_name.as_deref() != Some(&boss_name) {
            boss_groups.push(Vec::new());
            current_boss_name = Some(boss_name);
        }
        boss_groups.last_mut().unwrap().push(jcl);
    }

    // 2. 对每个 BOSS 子组，确定通关 JCL
    //    每个 BOSS 子组只取 1 个击杀 JCL（避免同一 BOSS 多次拉托+击杀导致重复计数）
    let mut success_jcls: Vec<&JclFileInfo> = Vec::new();
    for boss_group in &boss_groups {
        // 先尝试 JCL 内部信号（is_kill=true），取最后一个明确击杀的 JCL
        // 一个 BOSS 子组内可能有多次尝试或重复日志，按最后一份已确认击杀的记录去重。
        let last_definite_kill: Option<&&JclFileInfo> = boss_group.iter().rev().find(|jcl| {
            jcl_analyses
                .get(&jcl.file_name)
                .map(|a| a.is_kill)
                .unwrap_or(false)
        });

        if let Some(kill_jcl) = last_definite_kill {
            // 有明确击杀信号，只取这一个 JCL（不 extend 所有 is_kill=true）
            success_jcls.push(*kill_jcl);
        }
    }

    if success_jcls.is_empty() {
        // 整组没有可计入的击杀，跳过；不能据此断言所有战斗都是拉脱。
        log::debug!(
            "[DropScanner] 副本 {} 的一个组没有可计入的击杀，跳过（共{}个JCL）",
            group
                .first()
                .map(|j| j.raid_display_name.as_str())
                .unwrap_or(""),
            group.len()
        );
        return None;
    }

    let raid_display_name = success_jcls[0].raid_display_name.clone();
    // map_id 取自 JCL 文件名的副本 ID（与 JX3Box 掉落接口同源）
    let map_id = success_jcls[0].raid_id;
    // 使用组内第一个 JCL 的时间戳作为稳定的去重键，避免进行中副本因新 JCL 产生导致 start_time 变化
    let start_time = group
        .first()
        .map(|j| j.timestamp)
        .unwrap_or(success_jcls[0].timestamp);
    // last_jcl_time 取整组最后一个 JCL（含拉托），用于确定聊天记录结束范围
    let last_jcl_time = group.last().map(|j| j.timestamp).unwrap_or(0);

    // end_time = 最后一个通关 JCL 的 fight_end_ms（来自 FIGHT_TIME bFighting=false）
    let end_time = success_jcls
        .last()
        .and_then(|jcl| jcl_analyses.get(&jcl.file_name).map(|a| a.fight_end_ms))
        .filter(|t| *t > 0)
        .unwrap_or(last_jcl_time);

    // first_gold_time = 首个通关 JCL 的 fight_start_ms（来自 FIGHT_TIME bFighting=true）
    let first_gold_time = success_jcls
        .first()
        .and_then(|jcl| jcl_analyses.get(&jcl.file_name).map(|a| a.fight_start_ms))
        .filter(|t| *t > 0)
        .unwrap_or(start_time);

    // 收集 jcl_files, jcl_boss_names, bosses_killed
    // boss_name 优先使用 JclAnalysis 的内容搜索结果，回退到文件名 BOSS
    let mut jcl_files: Vec<String> = Vec::new();
    let mut jcl_boss_names: Vec<String> = Vec::new();
    for jcl in &success_jcls {
        let boss_name = jcl_analyses
            .get(&jcl.file_name)
            .and_then(|a| a.boss_name.clone())
            .unwrap_or_else(|| jcl.boss_name.clone());
        jcl_files.push(jcl.file_name.clone());
        jcl_boss_names.push(boss_name);
    }
    let bosses_killed = jcl_boss_names.clone();
    let boss_kill_count = success_jcls.len() as u32;

    log::info!(
        "[DropScanner] 副本 {} 聚类完成: 组内 {} 个JCL, 通关 {} 个, start={}, end={}, first_gold={}",
        raid_display_name,
        group.len(),
        boss_kill_count,
        start_time,
        end_time,
        first_gold_time
    );

    Some(RaidInstance {
        account_id: account_id.to_string(),
        raid_display_name,
        map_id,
        start_time,
        end_time,
        last_jcl_time,
        bosses_killed,
        jcl_files,
        jcl_boss_names,
        boss_kill_count,
        first_gold_time,
    })
}

/// 副本信息（从 raids 表加载）
#[derive(Clone)]
pub struct RaidEntry {
    /// raids.name（如 "阆风悬城"）
    pub name: String,
    /// raids.id（格式：{playerCount}人{difficulty}{name}，如 "25人普通阆风悬城"）
    pub raid_id: String,
    /// BOSS 列表（可能为空）
    pub bosses: Vec<(String, String)>,
}

/// 副本配置缓存（应用生命周期内有效，副本配置不会频繁变化）
static RAIDS_CACHE: OnceLock<Mutex<Option<Vec<RaidEntry>>>> = OnceLock::new();

fn get_cached_raids(conn: &Connection) -> Result<Vec<RaidEntry>, String> {
    let cache = RAIDS_CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = cache.lock().unwrap();
    if let Some(raids) = guard.as_ref() {
        return Ok(raids.clone());
    }
    let raids = load_raids_with_bosses(conn)?;
    *guard = Some(raids.clone());
    Ok(raids)
}

/// 清空副本配置缓存（副本配置变更时调用）
/// 同时清空 JCL 解析缓存，因为 BOSS 配置变化会影响 JCL 分析结果
pub fn invalidate_raids_cache() {
    if let Some(cache) = RAIDS_CACHE.get() {
        let mut guard = cache.lock().unwrap();
        *guard = None;
    }
    // 清空 JCL 解析缓存表，避免副本配置变更后使用旧的 BOSS 分析结果
    if let Ok(conn) = crate::db::init_db() {
        let before = count_jcl_cache_rows(&conn);
        match conn.execute("DELETE FROM jcl_cache", []) {
            Err(e) => log::warn!("[DropScanner] 清空 JCL 缓存失败: {}", e),
            Ok(deleted) => log::info!(
                "[DropScanner] 已清空 JCL 解析缓存（副本配置变更）: 删除 {} 条，清空前 {} 条",
                deleted,
                before
            ),
        }
    }
}

/// 统计 jcl_cache 当前行数（观测用，失败返回 -1）
fn count_jcl_cache_rows(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM jcl_cache", [], |row| {
        row.get::<_, i64>(0)
    })
    .unwrap_or(-1)
}

/// 从 raids 表和 raid_bosses 表加载副本信息
///
/// raids 表存储所有副本，raid_bosses 表存储配置了 BOSS 追踪的副本的 BOSS 信息。
/// 即使没有配置 BOSS 追踪，副本也应该能被匹配（bosses 为空）。
fn load_raids_with_bosses(conn: &Connection) -> Result<Vec<RaidEntry>, String> {
    // 1. 从 raid_bosses 表加载 BOSS 信息
    // 新表结构：raid_name 列存 raids.name（副本基础名），同名副本天然共享同一组 BOSS 记录。
    // 因此 bosses_map 的 key 用 raids.name。
    let mut bosses_map: HashMap<String, Vec<(String, String)>> = HashMap::new();

    let mut stmt = conn
        .prepare("SELECT raid_name, boss_id, name FROM raid_bosses ORDER BY boss_order")
        .map_err(|e| e.to_string())?;

    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?, // raid_name（raids.name，如 "阆风悬城"）
                row.get::<_, String>(1)?, // boss_id
                row.get::<_, String>(2)?, // boss_name
            ))
        })
        .map_err(|e| e.to_string())?;

    for row in rows {
        let (raid_name, boss_id, boss_name) = row.map_err(|e| e.to_string())?;
        bosses_map
            .entry(raid_name)
            .or_default()
            .push((boss_id, boss_name));
    }

    // 2. 从 raids 表加载所有副本
    let mut entries: Vec<RaidEntry> = Vec::new();

    let mut stmt = conn
        .prepare("SELECT id, name FROM raids")
        .map_err(|e| e.to_string())?;

    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?, // id（如 "25人普通阆风悬城"）
                row.get::<_, String>(1)?, // name（如 "阆风悬城"）
            ))
        })
        .map_err(|e| e.to_string())?;

    for row in rows {
        let (raid_id, name) = row.map_err(|e| e.to_string())?;

        // 用 raids.name 作为 key 查找 BOSS 配置（同名副本共享）
        let bosses = bosses_map.get(&name).cloned().unwrap_or_default();
        entries.push(RaidEntry {
            name: name.clone(),
            raid_id,
            bosses,
        });
    }

    // 3. Fallback：如果某个 raid 仍无 BOSS 配置（数据库未配置），
    // 尝试从同 name 的其他 raid 复制 BOSS 列表。
    // 新表结构下同名副本已天然共享，此分支通常不会触发，仅作兜底。
    let mut fallback_count = 0u32;
    for i in 0..entries.len() {
        if !entries[i].bosses.is_empty() {
            continue;
        }
        let name = entries[i].name.clone();
        let raid_id = entries[i].raid_id.clone();
        if let Some(fallback) = entries
            .iter()
            .find(|e| e.name == name && !e.bosses.is_empty() && e.raid_id != raid_id)
            .map(|e| e.bosses.clone())
        {
            log::info!(
                "[DropScanner] BOSS 配置 fallback: raid_id='{}' 使用同名 raid 的 BOSS 配置 ({} 个 BOSS)",
                entries[i].raid_id,
                fallback.len()
            );
            entries[i].bosses = fallback;
            fallback_count += 1;
        }
    }
    if fallback_count > 0 {
        log::info!(
            "[DropScanner] BOSS 配置 fallback 完成: 共 {} 个 raid 使用了同名 raid 的 BOSS 配置",
            fallback_count
        );
    }

    Ok(entries)
}

/// 从 raid_id 中解析人数
/// raid_id 格式：{playerCount}人{difficulty}{name}，如 "25人普通阆风悬城"
fn parse_player_count_from_raid_id(raid_id: &str) -> i32 {
    if let Some(pos) = raid_id.find('人') {
        if let Ok(n) = raid_id[..pos].parse::<i32>() {
            return n;
        }
    }
    25 // 默认25人
}

/// 难度优先级：普通(1) < 英雄(2) < 挑战(3)
fn difficulty_rank(raid_id: &str) -> u8 {
    if raid_id.contains("挑战") {
        3
    } else if raid_id.contains("英雄") {
        2
    } else {
        1 // 普通或其他
    }
}

/// 从 JCL 副本名中解析人数前缀
/// 返回 None 表示无人数前缀（如 "阆风悬城"）
/// 返回 Some(n) 表示有人数前缀（如 "25人普通阆风悬城" → Some(25)）
fn parse_jcl_player_count(jcl_raid_name: &str) -> Option<i32> {
    let chars = jcl_raid_name.chars();
    let mut num_str = String::new();
    for c in chars {
        if c.is_ascii_digit() {
            num_str.push(c);
        } else if c == '人' && !num_str.is_empty() {
            return num_str.parse().ok();
        } else {
            break;
        }
    }
    None
}

/// 从 JCL 副本名中检测难度前缀
/// 返回 None 表示无难度前缀
fn detect_jcl_difficulty(jcl_raid_name: &str) -> Option<u8> {
    if jcl_raid_name.contains("挑战") {
        Some(3)
    } else if jcl_raid_name.contains("英雄") {
        Some(2)
    } else if jcl_raid_name.contains("普通") {
        Some(1)
    } else {
        None
    }
}

/// 匹配 JCL 副本名到 raids 表的副本配置
///
/// JCL 副本名格式：
/// - 完整格式：{人数}人{难度}{副本名}，如 "25人普通阆风悬城"
/// - 无人数前缀：{难度}{副本名} 或 {副本名}，如 "阆风悬城"
///
/// 匹配策略：
/// 1. 精确匹配 raids.id
/// 2. 收集所有后缀匹配的候选（raids.id 双向后缀 + raids.name 后缀）
/// 3. 单候选直接返回
/// 4. 多候选时，根据 JCL 是否包含人数/难度前缀选择最佳匹配：
///    - JCL 无人数前缀 → 选择最低人数的候选
///    - JCL 无难度前缀 → 选择最低难度的候选
///    - JCL 有人数前缀 → 优先匹配相同人数
///    - JCL 有难度前缀 → 优先匹配相同难度
fn match_raid_name<'a>(jcl_raid_name: &str, raids: &'a [RaidEntry]) -> Option<&'a RaidEntry> {
    // 1. 精确匹配 raids.id
    for entry in raids {
        if entry.raid_id == jcl_raid_name {
            return Some(entry);
        }
    }

    // 2. 收集所有后缀匹配的候选
    //    raids.id 双向后缀匹配：处理 JCL 名是 raid_id 的子串或超串的情况
    //    raids.name 后缀匹配：处理 JCL 名包含完整副本基础名的情况
    let mut candidates: Vec<&RaidEntry> = raids
        .iter()
        .filter(|e| {
            jcl_raid_name.ends_with(&e.raid_id)
                || e.raid_id.ends_with(jcl_raid_name)
                || (!e.name.is_empty() && jcl_raid_name.ends_with(&e.name))
        })
        .collect();

    if candidates.is_empty() {
        return None;
    }

    // 3. 单候选直接返回
    if candidates.len() == 1 {
        return Some(candidates[0]);
    }

    // 4. 多候选时，根据 JCL 前缀信息选择最佳匹配
    //    - JCL 有人数前缀 → 人数为主排序键，难度为次排序键
    //    - JCL 无人数前缀 → 难度为主排序键（若有），人数为次排序键
    let jcl_player_count = parse_jcl_player_count(jcl_raid_name);
    let jcl_difficulty = detect_jcl_difficulty(jcl_raid_name);

    candidates.sort_by(|a, b| {
        let a_pc = parse_player_count_from_raid_id(&a.raid_id);
        let b_pc = parse_player_count_from_raid_id(&b.raid_id);
        let a_diff = difficulty_rank(&a.raid_id);
        let b_diff = difficulty_rank(&b.raid_id);

        // 人数比较：有人数前缀时按差值升序，无前缀时按人数升序
        let pc_cmp = match jcl_player_count {
            Some(jcl_pc) => (a_pc - jcl_pc).abs().cmp(&(b_pc - jcl_pc).abs()),
            None => a_pc.cmp(&b_pc),
        };

        // 难度比较：有难度前缀时按差值升序，无前缀时按难度升序
        let diff_cmp = match jcl_difficulty {
            Some(jcl_diff) => {
                let a_dist = (a_diff as i32 - jcl_diff as i32).abs();
                let b_dist = (b_diff as i32 - jcl_diff as i32).abs();
                a_dist.cmp(&b_dist)
            }
            None => a_diff.cmp(&b_diff),
        };

        // 有人数前缀时人数优先，否则难度优先
        if jcl_player_count.is_some() {
            pc_cmp.then(diff_cmp)
        } else {
            diff_cmp.then(pc_cmp)
        }
    });

    log::debug!(
        "[DropScanner] match_raid_name 多候选匹配: jcl='{}', jcl_pc={:?}, jcl_diff={:?}, candidates={:?}, selected='{}'",
        jcl_raid_name,
        jcl_player_count,
        jcl_difficulty,
        candidates.iter().map(|c| c.raid_id.as_str()).collect::<Vec<_>>(),
        candidates.first().map(|c| c.raid_id.as_str()).unwrap_or("")
    );

    candidates.first().copied()
}

/// 判断 JCL BOSS 名是否为有效 BOSS（精确/模糊匹配 raid_bosses 表）
///
/// 当 raid_bosses 为空（副本未配置 BOSS 追踪）时返回 true，含义是"不做过滤"。
/// 这样无配置副本的 JCL 也会走 analyze_jcl 路径 A（文件名 BOSS 即真实 BOSS），
/// 通过同一运行时实体的参战加终局死亡或专属宝箱判定击杀，从而能正常扫描记录。
fn is_valid_boss(boss_name: &str, raid_bosses: &[(String, String)]) -> bool {
    // 无 BOSS 配置时，不做过滤（所有 BOSS 名都视为有效）
    if raid_bosses.is_empty() {
        return true;
    }
    // 精确匹配
    if raid_bosses.iter().any(|(_, name)| name == boss_name) {
        return true;
    }
    // 模糊匹配
    if raid_bosses
        .iter()
        .any(|(_, name)| boss_name.contains(name.as_str()) || name.contains(boss_name))
    {
        return true;
    }
    false
}

/// 宝箱名称兼容中点和英文点号；保留其他字符，避免把不同首领合并。
fn normalize_treasure_boss_name(name: &str) -> String {
    name.chars().filter(|c| !matches!(c, '·' | '.')).collect()
}

// 不同难度的宝箱模板。洛阳原始 JCL 中，垂天浮屠宝箱与阿史那承庆宝箱曾同秒同坐标出现。
// 使用当前副本的业务首领 ID，以区分阆风悬城的同名首领。
// 141646=10人本、141647=25人普通、141651=25人英雄，三档模板各不相同。
const TREASURE_BOX_ALIASES: &[(i64, &str, &str)] = &[
    (141646, "垂天浮屠", "luoyangzhizhan_4"),
    (141647, "垂天浮屠", "luoyangzhizhan_4"),
    (141651, "垂天浮屠", "luoyangzhizhan_4"),
];

fn match_treasure_box_alias<'a>(
    template_id: i64,
    prefix: &str,
    raid_bosses: &'a [(String, String)],
) -> Option<&'a str> {
    let (_, _, owner_id) = TREASURE_BOX_ALIASES
        .iter()
        .find(|(id, name, _)| *id == template_id && *name == prefix)?;
    raid_bosses
        .iter()
        .find(|(id, _)| id == owner_id)
        .map(|(_, name)| name.as_str())
}

/// 先直接匹配完整首领名，再尝试唯一的去点匹配。
/// 例如“伊曼寂夜”可匹配“伊曼·寂夜”；去点后存在多个候选时不猜测归属。
fn match_treasure_box_boss<'a>(
    chest_boss_name: &str,
    raid_bosses: &'a [(String, String)],
) -> Option<&'a str> {
    if chest_boss_name.is_empty() {
        return None;
    }
    if let Some((_, name)) = raid_bosses.iter().find(|(_, name)| name == chest_boss_name) {
        return Some(name.as_str());
    }

    let normalized = normalize_treasure_boss_name(chest_boss_name);
    if normalized.is_empty() {
        return None;
    }
    let mut candidates = raid_bosses
        .iter()
        .filter(|(_, name)| normalize_treasure_boss_name(name) == normalized);
    let (_, name) = candidates.next()?;
    if candidates.next().is_some() {
        return None;
    }
    Some(name.as_str())
}

/// 将 BOSS 名列表映射为 BOSS ID 列表
fn map_boss_names_to_ids(
    bosses_killed: &[String],
    raid_bosses: &[(String, String)],
) -> (Vec<String>, Vec<String>) {
    let mut boss_ids: Vec<String> = Vec::new();
    let mut boss_names: Vec<String> = Vec::new();
    // 去重集合：同一 boss_id 只保留首次出现，避免同一 BOSS 多次拉托+击杀导致重复计数
    let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    // 无 BOSS 配置时，不显示 BOSS 列表（bossIds/bossNames 均为空）
    if raid_bosses.is_empty() {
        return (boss_ids, boss_names);
    }

    for boss_name in bosses_killed {
        // 精确匹配
        let found = raid_bosses.iter().find(|(_, name)| name == boss_name);
        if let Some((id, name)) = found {
            if seen_ids.insert(id.clone()) {
                boss_ids.push(id.clone());
                boss_names.push(name.clone());
            }
            continue;
        }

        // 模糊匹配：JCL BOSS 名包含 raid_bosses 中的名（或反过来）
        // 例如 JCL="阿史那承庆"，raid_bosses.name="阿史那承庆"（配置已与 JCL 对齐）
        // 显示名优先使用 JCL 中的完整名
        let fuzzy = raid_bosses.iter().find(|(_, name)| {
            boss_name.contains(name.as_str()) || name.contains(boss_name.as_str())
        });
        if let Some((id, _)) = fuzzy {
            if seen_ids.insert(id.clone()) {
                boss_ids.push(id.clone());
                boss_names.push(boss_name.clone());
            }
            continue;
        }

        // 未匹配（小怪或非追踪 BOSS），跳过不加入列表
        log::debug!("[DropScanner] BOSS 名未在配置中，跳过: {}", boss_name);
    }

    (boss_ids, boss_names)
}

/// 分析 JCL 文件内容，提取战斗时间、BOSS 击杀状态和真实 BOSS 名
///
/// JCL 是 GBK 编码的 TAB 分隔文本（CRLF 换行），每行格式：
/// `CRC校验码\t游戏逻辑帧\tUnix时间戳\t客户端毫秒数\t事件类型\t{LUA_DATA}`
///
/// 本函数解析以下事件类型：
/// - FIGHT_TIME (type=1)：`{ bFighting, szUUID, nDuring }`
///   - bFighting=true 标记战斗开始，bFighting=false 标记战斗结束
///   - 用于提取 fight_start_ms / fight_end_ms（比文件名时间更精确）
/// - NPC_INFO (type=8)：`{ dwID, szName, dwTemplateID, ... }`
///   - 通过 dwTemplateID 匹配文件名中的 boss_id，找到 BOSS 的运行时 dwID
/// - NPC_FIGHT_HINT (type=9)：`{ dwID, bFight, fCurrentLife, ... }`
///   - 仅用 `bFight=true` 确认该运行时实体实际参战
///   - 击杀还必须由该实体的 type=28 或 HP=0 终局死亡确认
///
/// 同时支持双 BOSS 模型（路径 B）：
/// 当文件名 BOSS 名不在 raid_bosses 配置中时（小怪 JCL，如"须罗巨傀"对应唐怀仁战斗），
/// 从 NPC_INFO 事件中匹配配置中的真实 BOSS 名，并要求真实 BOSS 进入战斗（bFight=true）
/// 才认为该 JCL 包含该 BOSS 的战斗。不以对话文本/NPC_INFO 文本作为依据，
/// 避免出场对话 JCL 被误判为该 BOSS 的战斗。
///
/// 性能优化：
/// - 逐行读取（BufReader），避免一次性读入大文件（45MB+）
/// - 字节级事件类型预过滤，跳过不相关的事件类型
/// - GBK 解码仅对相关事件行执行
///
/// 参数：
/// - jcl_path: JCL 文件完整路径
/// - boss_template_id: BOSS 模板 ID（来自 JCL 文件名，如 137005）
/// - raid_bosses: raid_bosses 表的 (boss_id, boss_name) 列表
///
/// 所有副本共用解析版本，确保曾将服务器文本作为击杀依据的旧结果不会命中。
/// 名单缓存（players/early_dead）与解析缓存共用本版本号与同一张 jcl_cache 表
/// （2026-12-14 合并，用户裁决「一份缓存包含所有内容」）；名单语义变更同样
/// bump 本版本号整体失效。
const JCL_ANALYSIS_CACHE_VERSION: &str = "jcl-analysis-v9|";

/// JCL 解析缓存命中/未命中计数（跨线程累加，扫描开始时重置）
static JCL_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static JCL_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);

/// 重置并返回上一次扫描的缓存统计（命中数，未命中数）
fn take_jcl_cache_stats() -> (u64, u64) {
    (
        JCL_CACHE_HITS.swap(0, Ordering::Relaxed),
        JCL_CACHE_MISSES.swap(0, Ordering::Relaxed),
    )
}

fn jcl_cache_key(jcl_path: &Path) -> String {
    format!(
        "{}{}",
        JCL_ANALYSIS_CACHE_VERSION,
        jcl_path.to_string_lossy()
    )
}

/// 从 SQLite 缓存读取 JCL 解析结果（跨会话复用）。
/// 所有副本使用版本化 path + mtime，旧缓存无需迁移或删除。
fn get_jcl_cache(conn: &Connection, file_path: &str, file_mtime: i64) -> Option<JclAnalysis> {
    let result: rusqlite::Result<(Option<String>, i64, i64, i64)> = conn.query_row(
        "SELECT boss_name, fight_start_ms, fight_end_ms, is_kill FROM jcl_cache WHERE file_path = ?1 AND file_mtime = ?2",
        params![file_path, file_mtime],
        |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        },
    );

    match result {
        Ok((boss_name, fight_start_ms, fight_end_ms, is_kill)) => {
            log::debug!("[DropScanner] JCL 缓存命中: {}", file_path);
            Some(JclAnalysis {
                boss_name,
                fight_start_ms,
                fight_end_ms,
                is_kill: is_kill != 0,
            })
        }
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => {
            log::warn!("[DropScanner] JCL 缓存读取失败: {}", e);
            None
        }
    }
}

/// 将 JCL 解析结果写入 SQLite 缓存（战斗字段）。
///
/// 用 ON CONFLICT DO UPDATE 而非 INSERT OR REPLACE：同一行的 players/early_dead
/// 名单列由名单路径按需补写，解析写入不得覆盖；mtime 变化（文件被改写）时
/// 旧名单失效置 NULL，待名单路径回源重解析。
fn set_jcl_cache(conn: &Connection, file_path: &str, file_mtime: i64, analysis: &JclAnalysis) {
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    if let Err(e) = conn.execute(
        "INSERT INTO jcl_cache (file_path, file_mtime, boss_name, fight_start_ms, fight_end_ms, is_kill, cached_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(file_path) DO UPDATE SET
            file_mtime = excluded.file_mtime,
            boss_name = excluded.boss_name,
            fight_start_ms = excluded.fight_start_ms,
            fight_end_ms = excluded.fight_end_ms,
            is_kill = excluded.is_kill,
            players = CASE WHEN jcl_cache.file_mtime = excluded.file_mtime THEN jcl_cache.players ELSE NULL END,
            early_dead = CASE WHEN jcl_cache.file_mtime = excluded.file_mtime THEN jcl_cache.early_dead ELSE NULL END,
            cached_at = excluded.cached_at",
        params![
            file_path,
            file_mtime,
            analysis.boss_name,
            analysis.fight_start_ms,
            analysis.fight_end_ms,
            if analysis.is_kill { 1 } else { 0 },
            now
        ],
    ) {
        log::warn!("[DropScanner] JCL 缓存写入失败: {}", e);
    }
}

/// 单份 JCL 的参战名单与老板证据（文件级，缓存于 jcl_cache 表的 players/early_dead 列）。
#[derive(Debug, Clone, Default, PartialEq)]
struct JclFileRoster {
    /// 该文件内出现的全部玩家名（归一化后），无序
    players: Vec<String>,
    /// 团灭护栏通过后的早期死亡玩家（老板证据，文件级）；团灭重开文件为空
    early_dead_owners: Vec<String>,
}

/// 名单缓存读取结果：
/// - `None`：无匹配键+mtime 的行（名单与战斗字段都未缓存，直接回源解析）；
/// - `Some(None)`：行存在但名单列尚未解析（players IS NULL），需补解析后回写；
/// - `Some(Some(roster))`：名单缓存命中。
fn get_jcl_cache_roster(
    conn: &Connection,
    file_path: &str,
    file_mtime: i64,
) -> Option<Option<JclFileRoster>> {
    let result: rusqlite::Result<(Option<String>, Option<String>)> = conn.query_row(
        "SELECT players, early_dead FROM jcl_cache WHERE file_path = ?1 AND file_mtime = ?2",
        params![file_path, file_mtime],
        |row| Ok((row.get(0)?, row.get(1)?)),
    );
    match result {
        Ok((players_json, early_dead_json)) => match (players_json, early_dead_json) {
            (Some(players_json), Some(early_dead_json)) => {
                let players: Vec<String> = serde_json::from_str(&players_json).unwrap_or_default();
                let early_dead_owners: Vec<String> =
                    serde_json::from_str(&early_dead_json).unwrap_or_default();
                Some(Some(JclFileRoster {
                    players,
                    early_dead_owners,
                }))
            }
            // 任一列缺失都视为未解析（两列始终成对写入）
            _ => Some(None),
        },
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => {
            log::warn!("[DropScanner] JCL 名单缓存读取失败: {}", e);
            None
        }
    }
}

/// 将单份 JCL 的名单解析结果写入 jcl_cache 表（UPDATE 已有行的名单列）。
///
/// 仅在键+mtime 匹配的行已存在（解析路径先行建立）时写入；行不存在则跳过，
/// 等解析路径建行后下轮补写——名单路径不得用占位战斗字段建行，否则会污染
/// 击杀判定缓存。
fn set_jcl_cache_roster(
    conn: &Connection,
    file_path: &str,
    file_mtime: i64,
    roster: &JclFileRoster,
) {
    let players_json = serde_json::to_string(&roster.players).unwrap_or_else(|_| "[]".to_string());
    let early_dead_json =
        serde_json::to_string(&roster.early_dead_owners).unwrap_or_else(|_| "[]".to_string());
    match conn.execute(
        "UPDATE jcl_cache SET players = ?3, early_dead = ?4, cached_at = ?5
         WHERE file_path = ?1 AND file_mtime = ?2",
        params![
            file_path,
            file_mtime,
            players_json,
            early_dead_json,
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
        ],
    ) {
        Ok(0) => {
            log::debug!(
                "[DropScanner] JCL 名单缓存写入跳过（缓存行不存在或 mtime 已变）: {}",
                file_path
            );
        }
        Ok(_) => {}
        Err(e) => {
            log::warn!("[DropScanner] JCL 名单缓存写入失败: {}", e);
        }
    }
}

/// JCL 缓存清理标记键（app_config 表）：值为「解析版本|赛季起点秒」，
/// 任一变化时执行一次清理并写回。实时扫描 30 秒一轮，标记未变化时只做
/// 一次单行 SELECT，避免反复全表 DELETE。
const JCL_CACHE_CLEANUP_MARKER_KEY: &str = "jcl_cache_cleanup_marker";

/// 清理 JCL 解析缓存（名单缓存已并入 jcl_cache 表，用户裁决的两条规则）：
/// 1. **版本变更清理**——bump 解析缓存版本号后，旧前缀的键永远无法命中，
///    按前缀删除避免表无限膨胀；
/// 2. **赛季时间清理**——当前生效赛季开始之前的缓存条目全部删除（旧赛季的
///    战斗不会再出现在扫描窗口内，缓存没有复用价值）。赛季起点取 seasons 表
///    中覆盖当前时间的赛季 start_date（秒），×1000 与 file_mtime（毫秒）比较；
///    未配置生效赛季时跳过赛季清理（防止误清），版本清理照常执行。
///
/// 任何一步失败只 warn 不阻断扫描（缓存清理是非关键路径）。
fn cleanup_stale_jcl_caches(conn: &Connection) {
    let now_sec = chrono::Utc::now().timestamp();
    // 当前生效赛季起点（秒）；无配置或查询失败（如测试内存库无 seasons 表）→ None
    let season_start_sec: Option<i64> = conn
        .query_row(
            "SELECT start_date FROM seasons WHERE start_date <= ?1 AND (end_date IS NULL OR end_date = 0 OR end_date > ?2) ORDER BY sort_order DESC LIMIT 1",
            params![now_sec, now_sec],
            |row| row.get(0),
        )
        .ok();
    let marker = format!(
        "{}|{}",
        JCL_ANALYSIS_CACHE_VERSION,
        season_start_sec.unwrap_or(-1)
    );
    let stored_marker: Option<String> = conn
        .query_row(
            "SELECT value FROM app_config WHERE key = ?1",
            params![JCL_CACHE_CLEANUP_MARKER_KEY],
            |row| row.get(0),
        )
        .ok();
    if stored_marker.as_deref() == Some(marker.as_str()) {
        return;
    }

    // 1) 版本变更清理：旧版本前缀的条目已不可命中，删除腾出空间
    let version_deleted = conn
        .execute(
            "DELETE FROM jcl_cache WHERE file_path NOT LIKE ?1",
            params![format!("{}%", JCL_ANALYSIS_CACHE_VERSION)],
        )
        .unwrap_or(0);

    // 2) 赛季时间清理：当前赛季开始之前的缓存条目全部删除
    let mut season_deleted = 0usize;
    if let Some(start_sec) = season_start_sec {
        let start_ms = start_sec.saturating_mul(1000);
        season_deleted += conn
            .execute(
                "DELETE FROM jcl_cache WHERE file_mtime > 0 AND file_mtime < ?1",
                params![start_ms],
            )
            .unwrap_or(0);
    }

    // 写回清理标记（失败不影响本轮已执行的清理，下轮重试）
    if let Err(e) = conn.execute(
        "INSERT INTO app_config (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![
            JCL_CACHE_CLEANUP_MARKER_KEY,
            marker,
            chrono::Local::now().to_rfc3339()
        ],
    ) {
        log::warn!("[DropScanner] JCL 缓存清理标记写入失败: {}", e);
    }
    log::info!(
        "[DropScanner] JCL 缓存清理: 旧版本 {} 行, 赛季前条目 {} 行（赛季起点 {:?}）",
        version_deleted,
        season_deleted,
        season_start_sec
    );
}

/// 获取文件的修改时间（Unix 毫秒）
fn get_file_mtime(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|t| {
            t.duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0)
        })
        .unwrap_or(0)
}

/// 带缓存的 JCL 分析：优先查 SQLite 缓存，未命中则解析文件并写回缓存
fn analyze_jcl_cached(
    conn: &Connection,
    jcl_path: &Path,
    jcl_boss_name: &str,
    boss_template_id: i64,
    raid_bosses: &[(String, String)],
) -> Option<JclAnalysis> {
    let cache_key = jcl_cache_key(jcl_path);
    let file_mtime = get_file_mtime(jcl_path);

    // 1. 查缓存
    if file_mtime > 0 {
        if let Some(cached) = get_jcl_cache(conn, &cache_key, file_mtime) {
            JCL_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
            return Some(cached);
        }
    }

    // 2. 缓存未命中，解析文件
    JCL_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    let analysis = analyze_jcl(jcl_path, jcl_boss_name, boss_template_id, raid_bosses)?;

    // 3. 写回缓存
    if file_mtime > 0 {
        set_jcl_cache(conn, &cache_key, file_mtime, &analysis);
    }

    Some(analysis)
}

/// 解析 JCL 文件，提取 BOSS 击杀状态和战斗时间
pub(super) fn analyze_jcl(
    jcl_path: &Path,
    jcl_boss_name: &str,
    boss_template_id: i64,
    raid_bosses: &[(String, String)],
) -> Option<JclAnalysis> {
    use std::io::BufRead;
    let file = std::fs::File::open(jcl_path).ok()?;
    let reader = std::io::BufReader::new(file);
    let gbk = encoding_rs::GBK;

    // 预编码所有 BOSS 名为 GBK 字节串，避免在循环中重复编码
    let needles: Vec<(&str, Vec<u8>)> = raid_bosses
        .iter()
        .filter(|(_, name)| !name.is_empty())
        .map(|(_, name)| {
            let (bytes, _, _) = gbk.encode(name);
            (name.as_str(), bytes.to_vec())
        })
        .collect();

    // 判断文件名 BOSS 是否在 raid_bosses 配置中（基于 BOSS 名称匹配）。
    // boss_id 是字符串格式（如 "langfengxuancheng_1"），不能用数值 template_id 比对。
    // 不在配置中说明是"小怪 JCL"（如"须罗巨傀"对应唐怀仁战斗），需要从 JCL 内容
    // 搜索配置中的真实 BOSS 名，并跟踪其状态。
    let file_boss_in_config = is_valid_boss(jcl_boss_name, raid_bosses);

    let mut fight_start_ms: i64 = 0;
    let mut fight_end_ms: i64 = 0;
    let mut boss_dwid: i64 = 0;
    let mut file_boss_evidence = RuntimeEntityEvidence::default();
    // 已发现的 BOSS 专属宝箱 NPC（"BOSS名+宝箱"），用于路径 A/B 判定
    let mut treasure_box_bosses: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let mut observed_alias_chests = HashSet::new();

    // 真实 BOSS（仅当文件名 BOSS 不在配置中时使用）
    // 例：唐怀仁战斗的 JCL 文件名是"须罗巨傀"（小怪），需从 NPC_INFO 中找"唐怀仁"
    // 通过"小怪路径"判定通关：
    // - 双 BOSS 死亡（须罗巨傀 + 唐怀仁 都死）
    // - 或"唐怀仁宝箱"NPC 出现
    let mut real_boss_dwid: i64 = 0;
    let mut real_boss_name: Option<String> = None;
    let mut real_boss_evidence = RuntimeEntityEvidence::default();
    // 归属映射与当前一轮的击杀证据分离：实体曾经参战即可识别归属，复位只会撤销击杀资格。
    let mut real_boss_ever_participated = false;
    // 同名实体只能否定，不能把其中一者的参战和另一者的死亡拼成击杀。
    let mut same_name_dwids: HashSet<i64> = HashSet::new();
    let mut same_name_resumed_after_file_death = false;

    for line in reader.split(b'\n') {
        let line_bytes: Vec<u8> = match line {
            Ok(l) => l,
            Err(_) => continue,
        };

        // 按 TAB 分割列：CRC\tframe\tunix_ts\tclient_ms\tevent_type\t{LUA_DATA}
        // 只需提取第3列（unix_ts）、第5列（event_type）、第6列（LUA_DATA）
        let mut parts: Vec<&[u8]> = Vec::with_capacity(6);
        let mut start = 0;
        for (i, &b) in line_bytes.iter().enumerate() {
            if b == b'\t' {
                parts.push(&line_bytes[start..i]);
                start = i + 1;
                if parts.len() >= 5 {
                    break;
                }
            }
        }
        if parts.len() >= 5 {
            parts.push(&line_bytes[start..]);
        }
        if parts.len() < 6 {
            continue;
        }

        // 解析事件类型，处理相关类型（基于茗伊 MY_CombatLogs.lua 源码）：
        // 1=FIGHT_TIME, 8=NPC_INFO, 9=NPC_FIGHT_HINT, 28=SYS_MSG_UI_OME_DEATH_NOTIFY
        let event_type: u8 = match std::str::from_utf8(parts[4])
            .ok()
            .and_then(|s| s.parse().ok())
        {
            Some(t) => t,
            None => continue,
        };
        if event_type != 1 && event_type != 8 && event_type != 9 && event_type != 28 {
            continue;
        }

        // 解析 Unix 时间戳（秒）
        let timestamp_sec: i64 = match std::str::from_utf8(parts[2])
            .ok()
            .and_then(|s| s.parse().ok())
        {
            Some(t) => t,
            None => continue,
        };

        // GBK 解码 LUA_DATA 部分
        let lua_str = gbk.decode(parts[5]).0;
        // 去除首尾花括号和空白
        let lua_trimmed = lua_str.trim();
        let lua_inner = lua_trimmed
            .strip_prefix('{')
            .and_then(|s| s.strip_suffix('}'))
            .unwrap_or(lua_trimmed);
        // 按逗号分割（简单分割，BOSS 名不含逗号）
        let fields: Vec<&str> = lua_inner.split(',').collect();

        match event_type {
            1 => {
                // FIGHT_TIME: { bFighting, szUUID, nDuring }
                if fields.is_empty() {
                    continue;
                }
                let bfight = fields[0].trim() == "true";
                if bfight && fight_start_ms == 0 {
                    fight_start_ms = timestamp_sec * 1000;
                }
                if !bfight {
                    fight_end_ms = timestamp_sec * 1000;
                }
            }
            8 => {
                // NPC_INFO: { dwID, szName, dwTemplateID, dwEmployer, nX, nY, nZ }
                // 用途 1：在未找到 BOSS dwID 时，通过 template_id 匹配找到 BOSS 运行时 dwID
                // 用途 2：检测"BOSS名+宝箱"NPC（击杀掉落的可靠信号，**精确匹配**配置 BOSS）
                // 用途 3：当文件名 BOSS 不在配置中时，从 NPC 名中匹配 raid_bosses 配置的 BOSS
                //        找到"真实 BOSS"dwID（如"须罗巨傀"JCL 中的"唐怀仁"）
                if fields.len() < 3 {
                    continue;
                }
                let dwid: i64 = fields[0].trim().parse().unwrap_or(0);
                let name = fields[1].trim();
                let template_id: i64 = fields[2].trim().parse().unwrap_or(0);

                // 用途 1：通过 template_id 匹配文件名 BOSS 的 dwID
                if boss_dwid == 0 && boss_template_id != 0 && template_id == boss_template_id {
                    boss_dwid = dwid;
                }

                // 用途 3：当文件名 BOSS 不在配置中时，通过 NPC 名匹配配置中的"真实 BOSS"
                if !file_boss_in_config && real_boss_dwid == 0 {
                    for (boss_name, needle) in &needles {
                        if needle.is_empty() || needle.len() > line_bytes.len() {
                            continue;
                        }
                        // NPC 名为 "XXX"（带引号），需检查 name 是否等于或包含配置 BOSS 名
                        let name_trimmed = name.trim_matches('"');
                        if name_trimmed == *boss_name {
                            real_boss_dwid = dwid;
                            real_boss_name = Some((*boss_name).to_string());
                            break;
                        }
                    }
                }

                // 用途 2：检测"BOSS名+宝箱"NPC（完整名称直接匹配或唯一去点匹配）
                // 例如：NPC 名为 "笑妆娘宝箱" 时，提取前缀 "笑妆娘"，
                //       若在 raid_bosses 配置中则记为对应 BOSS 的宝箱已出现
                let name_trimmed = name.trim_matches('"');
                if name_trimmed.ends_with("宝箱") {
                    let prefix_len = name_trimmed.len() - "宝箱".len();
                    let prefix = &name_trimmed[..prefix_len];
                    if let Some(boss_name) = match_treasure_box_boss(prefix, raid_bosses) {
                        treasure_box_bosses.insert(boss_name.to_string());
                    } else if let Some(owner) =
                        match_treasure_box_alias(template_id, prefix, raid_bosses)
                    {
                        // NPC_INFO 也可能是旧宝箱的重复快照，只接受首领参战后首次出现的宝箱。
                        let first_seen = observed_alias_chests.insert(dwid);
                        let owner_participated = (owner == jcl_boss_name
                            && file_boss_evidence.participated)
                            || (real_boss_name.as_deref() == Some(owner)
                                && real_boss_ever_participated);
                        if dwid != 0
                            && first_seen
                            && fight_start_ms > 0
                            && fight_end_ms == 0
                            && owner_participated
                        {
                            treasure_box_bosses.insert(owner.to_string());
                        }
                    }
                    // 无 BOSS 配置时也支持去点后的完整名称匹配，并保留联名宝箱兼容。
                    // 例如 "罗芬和胡汤宝箱" 仍能匹配文件名 BOSS "罗芬"。
                    if raid_bosses.is_empty() && !jcl_boss_name.is_empty() {
                        let normalized_boss = normalize_treasure_boss_name(jcl_boss_name);
                        if prefix.contains(jcl_boss_name)
                            || (!normalized_boss.is_empty()
                                && normalize_treasure_boss_name(prefix) == normalized_boss)
                        {
                            treasure_box_bosses.insert(jcl_boss_name.to_string());
                        }
                    }
                }

                if file_boss_in_config && name_trimmed == jcl_boss_name {
                    same_name_dwids.insert(dwid);
                }
            }
            9 => {
                // NPC_FIGHT_HINT: { dwID, bFight, fCurrentLife, fMaxLife, nCurrentMana, nMaxMana }
                // 茗伊源码: D.InsertLog(LOG_TYPE.NPC_FIGHT_HINT, { dwID, bFight, fCurrentLife, fMaxLife, ... })
                // 跟踪 BOSS 的战斗开始/结束信号 + HP=0 击杀信号
                if fields.len() < 2 {
                    continue;
                }
                let dwid: i64 = fields[0].trim().parse().unwrap_or(0);
                let bfight = fields[1].trim() == "true";
                // fCurrentLife=0 是可靠击杀信号（BOSS 血量归零）
                let hp: f64 = if fields.len() >= 3 {
                    fields[2].trim().parse().unwrap_or(-1.0)
                } else {
                    -1.0
                };
                // 文件名 BOSS（小怪路径下是小怪 dwID）的 bFight 状态
                if boss_dwid != 0 && dwid == boss_dwid {
                    file_boss_evidence.observe_fight_hint(bfight, hp);
                } else if file_boss_evidence.terminal_death
                    && same_name_dwids.contains(&dwid)
                    && bfight
                {
                    same_name_resumed_after_file_death = true;
                }
                // 真实 BOSS（小怪路径下追踪唐怀仁等配置 BOSS）的 bFight 状态
                if !file_boss_in_config && real_boss_dwid != 0 && dwid == real_boss_dwid {
                    if bfight {
                        real_boss_ever_participated = true;
                    }
                    real_boss_evidence.observe_fight_hint(bfight, hp);
                }
            }
            28 => {
                // SYS_MSG_UI_OME_DEATH_NOTIFY: { dwCharacterID, dwKiller }
                // 茗伊源码: D.InsertLog(LOG_TYPE.SYS_MSG_UI_OME_DEATH_NOTIFY, { dwCharacterID, dwKiller })
                // 这是 JCL 中唯一的真正死亡事件，fields[0]=死亡目标ID
                if fields.is_empty() {
                    continue;
                }
                let dead_dwid: i64 = fields[0].trim().parse().unwrap_or(0);
                if boss_dwid != 0 && dead_dwid == boss_dwid {
                    file_boss_evidence.observe_death_notify();
                }
                // 真实 BOSS 死亡（路径 B）
                if !file_boss_in_config && real_boss_dwid != 0 && dead_dwid == real_boss_dwid {
                    real_boss_evidence.observe_death_notify();
                }
            }
            _ => {}
        }
    }

    // 通关判定只使用专属宝箱，或同一运行时实体的“参战 + 终局死亡”证据。
    // SYS_MSG_UI_OME_DEATH_NOTIFY (type=28) 和 NPC_FIGHT_HINT 的 HP=0 是死亡证据；
    // 脱战、离场、朝向和成就消息都不参与判定。
    //
    // 路径 A：文件名 BOSS 已在配置中（或该副本无 BOSS 配置）。
    // 路径 B：文件名是小怪时，文件实体和配置首领必须分别满足相同的强证据；
    // 若两者已解析为同一 dwID，则按同一实体处理，避免把同名但不同实体拼接为击杀。
    let is_kill = if file_boss_in_config {
        let treasure_ok = if raid_bosses.is_empty() {
            !treasure_box_bosses.is_empty()
        } else {
            treasure_box_bosses.contains(jcl_boss_name)
        };
        treasure_ok
            || (boss_dwid != 0
                && file_boss_evidence.is_confirmed_kill()
                && !same_name_resumed_after_file_death)
    } else {
        let real_treasure_ok = real_boss_name
            .as_ref()
            .map(|name| treasure_box_bosses.contains(name))
            .unwrap_or(false);
        real_boss_dwid != 0
            && real_boss_ever_participated
            && (real_treasure_ok
                || if boss_dwid == real_boss_dwid {
                    real_boss_evidence.is_confirmed_kill()
                } else {
                    boss_dwid != 0
                        && file_boss_evidence.is_confirmed_kill()
                        && real_boss_evidence.is_confirmed_kill()
                })
    };

    // 确定返回的 boss_name：
    // - 路径 A（文件名 BOSS 在配置中）：直接用文件名 BOSS 名
    // - 路径 B（文件名 BOSS 不在配置中，小怪 JCL）：
    //   * 仅当真实 BOSS 的运行时实体进入战斗时才返回 real_boss_name
    //   * 否则返回 None（小怪 JCL，effective boss name 回退到文件名）
    //   注意：不以对话/NPC_INFO 文本作为依据，避免出场对话 JCL 被误判为该 BOSS 的战斗。
    let final_boss_name = if file_boss_in_config {
        Some(jcl_boss_name.to_string())
    } else if real_boss_ever_participated {
        real_boss_name.clone()
    } else {
        None
    };

    Some(JclAnalysis {
        boss_name: final_boss_name,
        fight_start_ms,
        fight_end_ms,
        is_kill,
    })
}

/// 从一个 JCL 提取可由同角色结算奖励补强的战斗候选。
///
/// 这是保守的独立路径，不影响 `analyze_jcl` 的强证据语义，也不持久化候选或金币：
/// - 只接受文件名与副本配置**精确唯一**对应的首领，避免小怪/别名/多实体拼接；
/// - type=1 必须恰有一组同 UUID 的开始和结束，且 UUID 精确对应当前账号目录 UID；
/// - 只计算该首领运行时实体、战斗区间内的 type=21 result[13]/[14]；
/// - 不校验血量（type=9 状态行、maxHP、血量单调性都不参与判定），只要求战斗区间内
///   存在净伤害 > 0，作为「确实打过这场」的旁证；击杀真伪交给宝箱、死亡通知与
///   同角色 10 金结算把关。
///
/// `None` 只表示不能安全补强，不会否定已有的 JCL 强击杀证据。
#[derive(Clone, Copy)]
enum CompletionProof {
    EncounterSettlement { map_id: i64 },
}

/// 结算补漏共用角色、实体、时间边界和有效伤害校验。
/// 结算补漏还需调用方验证该副本的奖励和对应首领的物品记录，此处只校验战斗。
///
/// 生产扫描走 `analyze_completion_candidate_cached`（复用本轮证据包）；
/// 本函数保留为不带缓存的一次性入口，目前仅测试与外部单次校验使用。
#[allow(dead_code)]
fn analyze_completion_candidate(
    jcl_path: &Path,
    jcl_boss_name: &str,
    boss_template_id: i64,
    raid_bosses: &[(String, String)],
    expected_uid: &str,
    proof: CompletionProof,
) -> Option<DamageCompletionCandidate> {
    if expected_uid.is_empty() || boss_template_id == 0 {
        return None;
    }

    // 只有文件名首领在该副本配置中精确且唯一时，才允许补强。
    // 模糊名、无配置副本、由小怪文件推导出的真实首领都只保留强证据路径。
    if raid_bosses
        .iter()
        .filter(|(_, name)| name == jcl_boss_name)
        .count()
        != 1
    {
        return None;
    }

    let scan = scan_completion_evidence(
        jcl_path,
        expected_uid,
        jcl_boss_name,
        boss_template_id,
        raid_bosses,
    )?;
    evaluate_completion(&scan, proof, jcl_boss_name, expected_uid)
}

/// `analyze_completion_candidate` 的缓存版本：同一轮扫描内按 `(路径, mtime)`
/// 复用解析结果，避免伤害补漏与结算补强各读一遍同一个 JCL。
fn analyze_completion_candidate_cached(
    evidence: &EvidenceCache,
    jcl_path: &Path,
    jcl_boss_name: &str,
    boss_template_id: i64,
    raid_bosses: &[(String, String)],
    expected_uid: &str,
    proof: CompletionProof,
) -> Option<DamageCompletionCandidate> {
    if expected_uid.is_empty() || boss_template_id == 0 {
        return None;
    }
    if raid_bosses
        .iter()
        .filter(|(_, name)| name == jcl_boss_name)
        .count()
        != 1
    {
        return None;
    }
    // 走到这里 boss_template_id 必非 0，必须是带真实首领参数的完整结果。
    // `anchors_only` 必须为 false：结束锚的轻量扫描 strict_ok 恒为 false，
    // 交给 `evaluate_completion` 只会直接返回 None。
    let scan = evidence.get_or_scan(
        jcl_path,
        expected_uid,
        jcl_boss_name,
        boss_template_id,
        raid_bosses,
        false,
    )?;
    evaluate_completion(&scan, proof, jcl_boss_name, expected_uid)
}

/// 单轮账号扫描内共享的 JCL 证据包缓存。
///
/// 同一个 JCL 在一次扫描里会被三个消费者读取：主循环的伤害补漏
/// （`ExactDamage`）、结算补强（`EncounterSettlement`）、以及尝试结束锚
/// （`collect_type1_end_anchors`）。此前三者各自全量逐行读文件，一个
/// 139 文件 / 1.48 GB 的账号一轮会触发 400 次以上的重复读取。
///
/// 键是 `(路径, 文件 mtime)`。账号内同一文件的副本首领参数恒定，因此伤害补漏
/// 与结算补强可以共用首趟结果；`type1_ends` / `anchors_ok` 只由 type=1 行决定，
/// 与首领参数无关，未配置副本用占位参数扫描同样得到正确锚点。
///
/// `full` 标记该结果是否带真实首领参数：结束锚只需引用任何已有结果，
/// 而补漏判定必须有 `full` 结果（占位扫描的 `boss_dwid` 为空，不能用于判定）。
pub(super) struct EvidenceCache {
    #[allow(clippy::type_complexity)]
    scans: Mutex<HashMap<(PathBuf, u64), (Arc<CompletionScan>, bool)>>,
}

impl EvidenceCache {
    pub(super) fn new() -> Self {
        Self {
            scans: Mutex::new(HashMap::new()),
        }
    }

    /// 取缓存命中的证据包；未命中时扫描并写入。
    ///
    /// `anchors_only` 为真时只解析 type=1 结束锚（与旧版
    /// `collect_type1_end_anchors` 成本一致），不对补漏判定可用；
    /// 反之要求结果带真实首领参数，避免把结束锚的轻量扫描误用为补漏输入。
    fn get_or_scan(
        &self,
        jcl_path: &Path,
        expected_uid: &str,
        jcl_boss_name: &str,
        boss_template_id: i64,
        raid_bosses: &[(String, String)],
        anchors_only: bool,
    ) -> Option<Arc<CompletionScan>> {
        let require_full = !anchors_only;
        let full = boss_template_id != 0;
        let mtime = std::fs::metadata(jcl_path)
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|elapsed| elapsed.as_nanos() as u64)
            .unwrap_or(0);
        let key = (jcl_path.to_path_buf(), mtime);
        if let Ok(guard) = self.scans.lock() {
            if let Some((cached, cached_full)) = guard.get(&key) {
                if !require_full || *cached_full {
                    return Some(cached.clone());
                }
            }
        }
        let raw = if anchors_only {
            scan_type1_anchors(jcl_path, expected_uid)
        } else {
            scan_completion_evidence(
                jcl_path,
                expected_uid,
                jcl_boss_name,
                boss_template_id,
                raid_bosses,
            )
        };
        // 解析整体失败（文件打不开）时直接返回，不缓存：同一文件稍后可能被其它
        // 消费者以不同参数再试，缓存 None 只会让语义变复杂。
        let scan = Arc::new(raw?);
        if let Ok(mut guard) = self.scans.lock() {
            // 已有真实参数结果时不降级覆盖。
            let keep_full = guard
                .get(&key)
                .map(|(_, cached_full)| *cached_full)
                .unwrap_or(false);
            if !keep_full {
                guard.insert(key, (scan.clone(), full));
            }
        }
        Some(scan)
    }
}

/// 单次解析得到的补漏证据。
///
/// 此前 `analyze_completion_candidate`（两条证据通道各调一次）与
/// `collect_type1_end_anchors` 各自把同一个 JCL 从头逐行读一遍，
/// 一个 139 文件、1.48 GB 的账号一轮扫描里因此产生 400 次以上的全量读取。
/// 这里把三者需要的字段一次解析完，再由 `evaluate_completion` /
/// `scan_jcl_evidence` 分别出结论。
struct CompletionScan {
    /// 严格模式：所有相关行都能解析（completion 路径要求）
    strict_ok: bool,
    /// type=21 出现重复记录，completion 通道视为不可信
    duplicate_type21: bool,
    fight_start: Option<(i64, i64, String, usize)>,
    fight_end: Option<(i64, i64, String, usize)>,
    invalid_attempt: bool,
    boss_dwid: Option<i64>,
    has_multiple_boss_runtime: bool,
    has_template_name_mismatch: bool,
    fight_hints: Vec<(i64, i64, i64, bool, f64, i64, usize)>,
    effects: Vec<(i64, i64, i64, i64, usize)>,
    malformed_effect: bool,
    chest_seen: bool,
    /// 每条 type=1 行携带的 map_id（供 EncounterSettlement 校验）
    type1_map_ids: Vec<Option<i64>>,
    /// `collect_type1_end_anchors` 的严格性（只对 type=1 行敏感）
    anchors_ok: bool,
    type1_ends: Vec<i64>,
}

/// 只收集 type=1 结束锚的轻量扫描。
///
/// 旧版 `collect_type1_end_anchors` 在 `event_type != 1` 时会在 GBK 解码**之前**
/// 直接 continue；若复用 `scan_completion_evidence`，每条 type=21 行
/// （实测占本周 JCL 的 52–57%）都要解码 + 切分，单个 38 万行文件的光这一项
/// 就让一个账号的补漏从秒级涨到分钟级。
///
/// 这里只解析 type=1，其余行直接跳过；严格性语义与
/// `scan_completion_evidence` 的锚点部分完全一致（解析失败只把 `anchors_ok`
/// 置 false，不中断读取），因此两者可以互相替代。
/// `strict_ok` 恒为 false，确保它永远不会被当作补漏判定输入。
fn scan_type1_anchors(jcl_path: &Path, expected_uid: &str) -> Option<CompletionScan> {
    let file = std::fs::File::open(jcl_path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let gbk = encoding_rs::GBK;
    let mut ends: Vec<i64> = Vec::new();
    let mut anchors_ok = true;
    let mut last_event_ms = 0i64;
    // 复用同一个行缓冲，避免每行新分配一个 Vec<u8>：单个账号一周上千万行，
    // 每行一次分配足以把「只找 type=1」这件小事拖成秒级开销。
    let mut line: Vec<u8> = Vec::with_capacity(1024);
    loop {
        line.clear();
        match std::io::BufRead::read_until(&mut reader, b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => return None,
        }
        while line.last() == Some(&b'\r') || line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.is_empty() {
            continue;
        }
        // 只切前 6 段并惰性取值：`collect::<Vec<_>>()` 每行都要堆分配，
        // 这里改成迭代器逐个取，用不到的段直接丢弃。
        let mut split = line.splitn(6, |byte| *byte == b'\t');
        let (_crc, _frame, ts, _client_ms, event_type, payload) = (
            split.next(),
            split.next(),
            split.next(),
            split.next(),
            split.next(),
            split.next(),
        );
        let (Some(ts), Some(event_type), Some(payload)) = (ts, event_type, payload) else {
            anchors_ok = false;
            continue;
        };
        if let Ok(raw) = std::str::from_utf8(ts) {
            if let Ok(ms) = raw.parse::<i64>() {
                last_event_ms = ms.saturating_mul(1000);
            }
        }
        let event_type = match std::str::from_utf8(event_type)
            .ok()
            .and_then(|raw| raw.parse::<u8>().ok())
        {
            Some(event_type) => event_type,
            None => {
                anchors_ok = false;
                continue;
            }
        };
        // 只有 type=1 需要 GBK 解码；这一步必须放在类型判定之后，
        // 否则每条 type=21 的伤害记录都会白白解码一次。
        if event_type != 1 {
            continue;
        }
        let timestamp = match std::str::from_utf8(ts)
            .ok()
            .and_then(|raw| raw.parse::<i64>().ok())
        {
            Some(value) => value,
            None => {
                anchors_ok = false;
                continue;
            }
        };
        let (lua, _, errors) = gbk.decode(payload);
        if errors {
            anchors_ok = false;
            continue;
        }
        let inner = lua
            .trim()
            .strip_prefix('{')
            .and_then(|value| value.strip_suffix('}'))
            .unwrap_or(lua.trim());
        let mut fields = inner.splitn(3, ',');
        let (Some(flag), Some(uuid)) = (fields.next(), fields.next()) else {
            anchors_ok = false;
            continue;
        };
        match flag.trim() {
            "true" => {}
            "false" if jcl_uuid_matches_uid(uuid.trim().trim_matches('"'), expected_uid) => {
                ends.push(timestamp.saturating_mul(1000))
            }
            "false" => {}
            _ => anchors_ok = false,
        }
    }
    if ends.is_empty() && last_event_ms > 0 {
        ends.push(last_event_ms);
    }
    Some(CompletionScan {
        strict_ok: false,
        duplicate_type21: false,
        fight_start: None,
        fight_end: None,
        invalid_attempt: false,
        boss_dwid: None,
        has_multiple_boss_runtime: false,
        has_template_name_mismatch: false,
        fight_hints: Vec::new(),
        effects: Vec::new(),
        malformed_effect: false,
        chest_seen: false,
        type1_map_ids: Vec::new(),
        anchors_ok,
        type1_ends: ends,
    })
}

fn scan_completion_evidence(
    jcl_path: &Path,
    expected_uid: &str,
    jcl_boss_name: &str,
    boss_template_id: i64,
    raid_bosses: &[(String, String)],
) -> Option<CompletionScan> {
    type Effect = (i64, i64, i64, i64, usize);
    type PendingEffect = (i64, i64, i64, Option<i64>, Option<i64>, usize);
    type FightHint = (i64, i64, i64, bool, f64, i64, usize);
    let file = std::fs::File::open(jcl_path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let gbk = encoding_rs::GBK;

    let mut fight_start: Option<(i64, i64, String, usize)> = None;
    let mut fight_end: Option<(i64, i64, String, usize)> = None;
    let mut invalid_attempt = false;
    let mut boss_dwid: Option<i64> = None;
    let mut has_multiple_boss_runtime = false;
    let mut has_template_name_mismatch = false;
    let mut fight_hints: Vec<FightHint> = Vec::new();
    let mut effects: Vec<Effect> = Vec::new();
    // NPC_INFO 有时晚于同秒的首批 type=21；先暂存，确认唯一运行时首领后再归属。
    // 只在尚未找到目标实体时缓存，避免大 JCL 为无关战斗事件持续占用内存。
    let mut pending_effects: Vec<PendingEffect> = Vec::new();
    let mut malformed_effect = false;
    let mut seen_type21_records: HashSet<Vec<u8>> = HashSet::new();
    // 结算补强的宝箱证据：JCL 内出现当前首领的专属宝箱 NPC。
    // 剧情演出/死亡事件丢失时主判定会漏记，但宝箱 NPC 仍会生成，是独立兜底证据。
    let mut chest_seen = false;
    // 严格性改为「记录标记而不立即中断」：同一个文件既要供补漏判定使用，也要供
    // `collect_type1_end_anchors` 的结束锚使用，两者容忍度不同。
    // `strict_ok` 只影响补漏通道，`anchors_ok` 只影响 type=1 结束锚。
    let mut strict_ok = true;
    let mut anchors_ok = true;
    let mut duplicate_type21 = false;
    let mut type1_map_ids: Vec<Option<i64>> = Vec::new();
    let mut type1_ends: Vec<i64> = Vec::new();
    let mut last_event_ms = 0i64;

    // 复用同一个行缓冲逐行读取：`BufRead::split` 会给每一行新分配一个 `Vec<u8>`，
    // 单个 38 万行的 JCL 就要分配 38 万次，这部分开销在慢账号上会直接把解析
    // 时间放大到秒级。分列结果也用定长数组承接，避免每行再分配一个 `Vec`。
    let mut line_bytes: Vec<u8> = Vec::with_capacity(1024);
    let mut line_number = 0usize;
    loop {
        line_bytes.clear();
        match std::io::BufRead::read_until(&mut reader, b'\n', &mut line_bytes) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => {
                strict_ok = false;
                anchors_ok = false;
                break;
            }
        }
        while line_bytes.last() == Some(&b'\r') || line_bytes.last() == Some(&b'\n') {
            line_bytes.pop();
        }
        line_number += 1;
        // 用 `splitn` 切前 6 段：它内部走 memchr 批量找分隔符，比逐字节扫描
        // 快一个量级。这里每个 JCL 动辄 30 万行、单行上 KB，逐字节循环会成为
        // 整个账号扫描的主要成本（旧实现同样用 `splitn`）。
        let mut parts: [&[u8]; 6] = [&[]; 6];
        let mut part_count = 0usize;
        for (index, part) in line_bytes.splitn(6, |byte| *byte == b'\t').enumerate() {
            parts[index] = part;
            part_count = index + 1;
        }
        if part_count < 6 {
            if !line_bytes.is_empty() {
                strict_ok = false;
                anchors_ok = false;
            }
            continue;
        }

        // 末事件时间只做事后兜底，解析失败不影响主判定，也不放宽 type=1 的严格校验。
        if let Ok(raw) = std::str::from_utf8(parts[2]) {
            if let Ok(ms) = raw.parse::<i64>() {
                last_event_ms = ms.saturating_mul(1000);
            }
        }

        let event_type = match std::str::from_utf8(parts[4])
            .ok()
            .and_then(|raw| raw.parse::<u8>().ok())
        {
            Some(event_type) => event_type,
            None => {
                strict_ok = false;
                anchors_ok = false;
                continue;
            }
        };
        if !matches!(event_type, 1 | 8 | 9 | 21) {
            continue;
        }
        // 补漏判定已经不可信（strict_ok=false）时，除 type=1 外的行都不再产生
        // 任何有用结果：`evaluate_completion` 会在入口直接返回 None，而结束锚只
        // 依赖 type=1。此处提前跳过后面的 GBK 解码与逗号切分——单个 38 万行 JCL
        // 里 type=21 往往占一半以上，这是最贵的一步。
        if !strict_ok && event_type != 1 {
            continue;
        }
        let timestamp_sec = match std::str::from_utf8(parts[2])
            .ok()
            .and_then(|raw| raw.parse::<i64>().ok())
        {
            Some(value) => value,
            None => {
                strict_ok = false;
                if event_type == 1 {
                    anchors_ok = false;
                }
                continue;
            }
        };
        let client_ms = match std::str::from_utf8(parts[3])
            .ok()
            .and_then(|raw| raw.parse::<i64>().ok())
        {
            Some(value) => value,
            None => {
                strict_ok = false;
                continue;
            }
        };
        let (lua_str, _, decode_errors) = gbk.decode(parts[5]);
        if decode_errors {
            strict_ok = false;
            if event_type == 1 {
                anchors_ok = false;
            }
            continue;
        }
        let lua_trimmed = lua_str.trim();
        let lua_inner = lua_trimmed
            .strip_prefix('{')
            .and_then(|value| value.strip_suffix('}'))
            .unwrap_or(lua_trimmed);
        let fields: Vec<&str> = lua_inner.split(',').collect();

        match event_type {
            1 => {
                if fields.len() < 2 {
                    invalid_attempt = true;
                    anchors_ok = false;
                    continue;
                }
                let in_fight = match fields[0].trim() {
                    "true" => true,
                    "false" => false,
                    _ => {
                        invalid_attempt = true;
                        anchors_ok = false;
                        continue;
                    }
                };
                let uuid = fields[1].trim().trim_matches('"').to_string();
                type1_map_ids.push(
                    fields
                        .get(3)
                        .and_then(|value| value.trim().parse::<i64>().ok()),
                );
                let uuid_matches = jcl_uuid_matches_uid(&uuid, expected_uid);
                if !in_fight && uuid_matches {
                    type1_ends.push(timestamp_sec.saturating_mul(1000));
                }
                if in_fight {
                    if fight_start.is_some() || !uuid_matches {
                        invalid_attempt = true;
                    } else {
                        fight_start = Some((timestamp_sec, client_ms, uuid, line_number));
                    }
                } else if fight_end.is_some() || !uuid_matches {
                    invalid_attempt = true;
                } else {
                    fight_end = Some((timestamp_sec, client_ms, uuid, line_number));
                }
            }
            8 => {
                if fields.len() < 3 {
                    strict_ok = false;
                    continue;
                }
                let dwid = match fields[0].trim().parse::<i64>() {
                    Ok(value) => value,
                    Err(_) => {
                        strict_ok = false;
                        continue;
                    }
                };
                let template_id = match fields[2].trim().parse::<i64>() {
                    Ok(value) => value,
                    Err(_) => {
                        strict_ok = false;
                        continue;
                    }
                };
                // 结算补强宝箱证据：名字以“宝箱”结尾的 NPC，且前缀能唯一匹配
                // 当前首领（完整名或唯一去点名）。这只是补漏的旁证，
                // 因此不再按通道裁剪，两条通道共享同一份解析结果。
                let npc_name = fields[1].trim().trim_matches('"');
                if let Some(prefix) = npc_name.strip_suffix("宝箱") {
                    let chest_owner = match_treasure_box_alias(template_id, prefix, raid_bosses)
                        .or_else(|| match_treasure_box_boss(prefix, raid_bosses));
                    if chest_owner == Some(jcl_boss_name) {
                        chest_seen = true;
                    }
                }
                if dwid != 0 && template_id == boss_template_id {
                    if npc_name != jcl_boss_name {
                        // 同模板但不同名字的实体不能借用文件名首领的伤害。
                        has_template_name_mismatch = true;
                    } else {
                        match boss_dwid {
                            Some(existing) if existing != dwid => has_multiple_boss_runtime = true,
                            Some(_) => {}
                            None => {
                                boss_dwid = Some(dwid);
                                for (
                                    target_dwid,
                                    timestamp_sec,
                                    client_ms,
                                    damage,
                                    heal,
                                    line_number,
                                ) in pending_effects.drain(..)
                                {
                                    if target_dwid != dwid {
                                        continue;
                                    }
                                    // 首领被治疗（heal > 0）是合法现象（自愈、转阶段回血、
                                    // 治疗职业误加血），不能据此把整份 JCL 判为不可信。
                                    // 只有数值缺失或为负才是畸形数据。
                                    match (damage, heal) {
                                        (Some(damage), Some(heal)) if damage >= 0 && heal >= 0 => {
                                            effects.push((
                                                timestamp_sec,
                                                client_ms,
                                                damage,
                                                heal,
                                                line_number,
                                            ))
                                        }
                                        _ => malformed_effect = true,
                                    }
                                }
                            }
                        }
                    }
                }
            }
            9 => {
                if fields.len() < 4 {
                    strict_ok = false;
                    continue;
                }
                let dwid = match fields[0].trim().parse::<i64>() {
                    Ok(value) => value,
                    Err(_) => {
                        strict_ok = false;
                        continue;
                    }
                };
                let in_fight = match fields[1].trim() {
                    "true" => true,
                    "false" => false,
                    _ => {
                        strict_ok = false;
                        continue;
                    }
                };
                let current_hp = match fields[2]
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite() && *value >= 0.0)
                {
                    Some(value) => value,
                    None => {
                        strict_ok = false;
                        continue;
                    }
                };
                let max_hp = match fields[3]
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite() && *value > 0.0)
                    .and_then(|value| {
                        let rounded = value.round();
                        ((value - rounded).abs() < 0.0001).then_some(rounded as i64)
                    }) {
                    Some(value) => value,
                    None => {
                        strict_ok = false;
                        continue;
                    }
                };
                fight_hints.push((
                    dwid,
                    timestamp_sec,
                    client_ms,
                    in_fight,
                    current_hp,
                    max_hp,
                    line_number,
                ));
            }
            21 => {
                // type=21: {sourceDwid, targetDwid, ..., result={[13]=damageEff,[14]=healEff}}
                // 判定已不可信时不再为后续 type=21 分配去重键，避免 20 万行的
                // 大文件继续堆内存（type=21 常占单个 JCL 的一半以上）。
                let mut skip_payload = false;
                if strict_ok && !duplicate_type21 {
                    let mut duplicate_key = Vec::with_capacity(
                        parts[0].len() + parts[1].len() + parts[3].len() + parts[5].len() + 3,
                    );
                    duplicate_key.extend_from_slice(parts[0]);
                    duplicate_key.push(0);
                    duplicate_key.extend_from_slice(parts[1]);
                    duplicate_key.push(0);
                    duplicate_key.extend_from_slice(parts[3]);
                    duplicate_key.push(0);
                    duplicate_key.extend_from_slice(parts[5]);
                    if !seen_type21_records.insert(duplicate_key) {
                        duplicate_type21 = true;
                        skip_payload = true;
                    }
                }
                if skip_payload {
                    continue;
                }
                let target_dwid = match fields
                    .get(1)
                    .and_then(|value| value.trim().parse::<i64>().ok())
                {
                    Some(value) => value,
                    None => {
                        strict_ok = false;
                        continue;
                    }
                };
                let damage = DAMAGE_EFF_RE
                    .captures(lua_inner)
                    .and_then(|captures| captures[1].parse::<i64>().ok());
                let heal = HEAL_EFF_RE
                    .captures(lua_inner)
                    .and_then(|captures| captures[1].parse::<i64>().ok());
                if Some(target_dwid) == boss_dwid {
                    // 同上一处：首领被治疗不等于数据畸形，治疗量留给净伤害口径处理。
                    match (damage, heal) {
                        (Some(damage), Some(heal)) if damage >= 0 && heal >= 0 => {
                            effects.push((timestamp_sec, client_ms, damage, heal, line_number))
                        }
                        _ => malformed_effect = true,
                    }
                } else if boss_dwid.is_none() {
                    pending_effects.push((
                        target_dwid,
                        timestamp_sec,
                        client_ms,
                        damage,
                        heal,
                        line_number,
                    ));
                }
            }
            _ => unreachable!(),
        }
    }

    if type1_ends.is_empty() && last_event_ms > 0 {
        type1_ends.push(last_event_ms);
    }

    Some(CompletionScan {
        strict_ok,
        duplicate_type21,
        fight_start,
        fight_end,
        invalid_attempt,
        boss_dwid,
        has_multiple_boss_runtime,
        has_template_name_mismatch,
        fight_hints,
        effects,
        malformed_effect,
        chest_seen,
        type1_map_ids,
        anchors_ok,
        type1_ends,
    })
}

/// 由 `scan_completion_evidence` 的单次解析结果判定是否可补强。
///
/// 所有与通道相关的严格性检查都在这里完成，解析层只负责收集事实。
fn evaluate_completion(
    scan: &CompletionScan,
    proof: CompletionProof,
    jcl_boss_name: &str,
    expected_uid: &str,
) -> Option<DamageCompletionCandidate> {
    if !scan.strict_ok || scan.duplicate_type21 {
        return None;
    }
    // 结算通道还要求所有 type=1 行都属于同一张地图。
    let CompletionProof::EncounterSettlement { map_id } = proof;
    if scan
        .type1_map_ids
        .iter()
        .any(|value| *value != Some(map_id))
    {
        return None;
    }

    let (start_sec, start_client_ms, start_uuid, start_line) = scan.fight_start.clone()?;
    let (end_sec, _end_client_ms, end_uuid, end_line) = scan.fight_end.clone()?;
    if scan.invalid_attempt
        || start_uuid != end_uuid
        || !jcl_uuid_matches_uid(&start_uuid, expected_uid)
        || !jcl_uuid_matches_uid(&end_uuid, expected_uid)
        || end_sec < start_sec
        || end_line <= start_line
        || scan.boss_dwid.is_none()
        || scan.has_multiple_boss_runtime
        || scan.has_template_name_mismatch
        || scan.malformed_effect
    {
        return None;
    }

    let boss_dwid = scan.boss_dwid?;
    // 血量不参与判定：type=9 状态行只用来识别「脱战后再次进战」这种跨场拼接，
    // 不再核对 maxHP 一致性、血量单调性，也不再要求至少存在一条首领状态行。
    // 击杀真伪由宝箱、死亡通知与同角色 10 金结算把关。
    let mut seen_in_fight = false;
    let mut first_false_line: Option<usize> = None;
    for (dwid, timestamp_sec, client_ms, in_fight, _current_hp, _max_hp, line_number) in
        scan.fight_hints.iter().copied()
    {
        if dwid != boss_dwid {
            continue;
        }
        let in_import_prefix = line_number < start_line
            && timestamp_sec >= start_sec.saturating_sub(1)
            && timestamp_sec <= start_sec
            && client_ms >= start_client_ms.saturating_sub(1000)
            && client_ms <= start_client_ms;
        if line_number >= end_line
            || (!in_import_prefix
                && (line_number <= start_line
                    || timestamp_sec < start_sec
                    || timestamp_sec > end_sec))
        {
            return None;
        }
        if in_fight {
            if first_false_line.is_some() {
                return None;
            }
            seen_in_fight = true;
        } else if seen_in_fight {
            first_false_line.get_or_insert(line_number);
        }
    }

    let mut total_damage = 0i64;
    let mut total_heal = 0i64;
    let mut kill_sec = 0i64;
    for (timestamp_sec, client_ms, damage, heal, line_number) in scan.effects.iter().copied() {
        // 文件头/尾不完整或跨战斗的伤害不能参与，也不能忽略后伪造完整击杀。
        let in_import_prefix = line_number < start_line
            && timestamp_sec >= start_sec.saturating_sub(1)
            && timestamp_sec <= start_sec
            && client_ms >= start_client_ms.saturating_sub(1000)
            && client_ms <= start_client_ms;
        if line_number >= end_line
            || (!in_import_prefix
                && (line_number <= start_line
                    || timestamp_sec < start_sec
                    || timestamp_sec > end_sec))
        {
            if damage != 0 || heal != 0 {
                return None;
            }
            continue;
        }
        if first_false_line.is_some_and(|false_line| line_number > false_line) && damage > 0 {
            return None;
        }
        total_damage = total_damage.checked_add(damage)?;
        total_heal = total_heal.checked_add(heal)?;
        if damage > 0 {
            kill_sec = timestamp_sec;
        }
    }

    // 血量不参与判定：只要求战斗区间内确实造成过净伤害，作为「确实打过这场」的
    // 旁证。是否击杀由宝箱、死亡通知与同角色 10 金结算给出。
    let net_damage = total_damage.saturating_sub(total_heal);
    if net_damage <= 0 {
        return None;
    }

    Some(DamageCompletionCandidate {
        boss_name: jcl_boss_name.to_string(),
        fight_end_ms: end_sec.saturating_mul(1000),
        kill_sec,
        chest_seen: scan.chest_seen,
    })
}

/// type=1 的 szUUID 带有运行时包装，例如 `服务器::U123456/1`；ChatInfo 保存的是
/// 数字 user_global_id。只接受完整 U 段，绝不做数字子串匹配。
fn jcl_uuid_matches_uid(jcl_uuid: &str, expected_uid: &str) -> bool {
    let with_u = if let Some((_, suffix)) = jcl_uuid.rsplit_once("::U") {
        suffix
    } else if let Some(suffix) = jcl_uuid.strip_prefix('U') {
        suffix
    } else {
        return false;
    };
    let Some((uid, instance)) = with_u.split_once('/') else {
        return false;
    };
    !uid.is_empty()
        && uid.bytes().all(|byte| byte.is_ascii_digit())
        && !instance.is_empty()
        && instance.bytes().all(|byte| byte.is_ascii_digit())
        && uid == expected_uid
}

/// 收集本轮每份 JCL 中同角色的全部 type=1 结束时间，以排除外部奖励归属不明的尝试。
/// 它不判首领、不写缓存；任一文件损坏时调用方必须禁用补漏，不能把该文件附近的
/// 10 金借给别的候选。
///
/// 掉线、切场景或客户端异常退出会让 JCL 缺少 type=1 的 `false` 行。实测 388 份
/// 真实日志中，有结束行的 386 份其「最后一条事件时间」与最后一条 `false` 完全同秒，
/// 因此缺少结束行时改用最后一条事件时间兜底，避免把「读不到结束行」误判成
/// 「战斗还没结束」而让同窗口内后续候选永久失格。
///
/// 生产扫描走 `collect_type1_end_anchors_cached`（复用本轮证据包）；
/// 本函数保留为不带缓存的一次性入口，目前仅测试与外部单次校验使用。
#[allow(dead_code)]
/// 不带缓存的版本，仅测试与一次性调用使用；扫描主流程走 `anchors_of` + `EvidenceCache`。
fn collect_type1_end_anchors(jcl_path: &Path, expected_uid: &str) -> Option<Vec<i64>> {
    let scan = scan_completion_evidence(jcl_path, expected_uid, "", 0, &[])?;
    anchors_of(&scan)
}

/// 从证据包取出 type=1 结束锚。任一 type=1 行解析失败即视为不可用，
/// 调用方必须禁用本轮补漏，不能把该文件附近的 10 金借给别的候选。
fn anchors_of(scan: &CompletionScan) -> Option<Vec<i64>> {
    if !scan.anchors_ok {
        return None;
    }
    Some(scan.type1_ends.clone())
}

/// `collect_type1_end_anchors` 的缓存版本：只走 type=1 轻量扫描，
/// `type1_ends` / `anchors_ok` 只由 type=1 行决定，与首领参数无关。
fn collect_type1_end_anchors_cached(
    evidence: &EvidenceCache,
    jcl_path: &Path,
    expected_uid: &str,
) -> Option<Vec<i64>> {
    let scan = evidence.get_or_scan(jcl_path, expected_uid, "", 0, &[], true)?;
    anchors_of(&scan)
}

/// BOSS 击杀奖励（单位：金）。JX3 金币单位为 砖/金/银/铜，
/// 1 金砖 = 10000 金，1 金 = 100 银，1 银 = 100 铜。
/// BOSS 击杀奖励固定为 10 金，在 chatlog 收入统计中需排除（不计入其他收入）。
const BOSS_KILL_REWARD_GOLD: i64 = 10;

/// 从 chatlog 数据库的 msg 字段解析金币的 金/银/铜 分量。
///
/// chatlog 的 `text` 字段（如 `你获得：1000。`）中的数字是
/// Gold/Silver/Copper 值的**字符串拼接**（如 Gold="10", Silver="0", Copper="0"
/// 拼成 "1000"），不是真实金额。必须解析 `msg` 字段中的 UI 标记
/// （`name="Text_Gold"` / `name="Text_Silver"` / `name="Text_Copper"`）
/// 才能获得真实的金/银/铜值。
///
/// 返回 (金, 银, 铜)，解析失败返回 None。
fn parse_money_from_msg(msg: &str) -> Option<(i64, i64, i64)> {
    // JX3 chatlog 的 msg 字段为 XML 格式，金额通过多个 text 节点展示：
    //   text="1"    name="Text_GoldB"   → 万金部分（≥10000金时出现）
    //   text="6082" name="Text_Gold"    → 金部分（<10000金）
    //   text="0"    name="Text_Silver"  → 银
    //   text="0"    name="Text_Copper" → 铜
    // 实际金额 = GoldB × 10000 + Gold
    let goldb = GOLDB_RE
        .captures(msg)
        .and_then(|c| c[1].parse::<i64>().ok())
        .unwrap_or(0);
    let gold = GOLD_RE
        .captures(msg)
        .and_then(|c| c[1].parse::<i64>().ok())
        .unwrap_or(0);
    let silver = SILVER_RE
        .captures(msg)
        .and_then(|c| c[1].parse::<i64>().ok())
        .unwrap_or(0);
    let copper = COPPER_RE
        .captures(msg)
        .and_then(|c| c[1].parse::<i64>().ok())
        .unwrap_or(0);

    // 万金部分合并到金
    let total_gold = goldb * 10000 + gold;

    // 如果三个分量都为 0 且没有匹配到任何 Text_Gold 标记，说明 msg 格式不符
    if total_gold == 0 && silver == 0 && copper == 0 && !msg.contains("Text_Gold") {
        return None;
    }

    Some((total_gold, silver, copper))
}

/// 候选 JCL 结束与同角色结算奖励的时间窗（非对称）。
///
/// 结算奖励最早可在 fight_end 前（战斗内掉落结算，如 10 人本伊曼·寂夜在
/// fight_end 前 5 秒、洛阳之战突利和顺在 fight_end 前 11~12 秒），最晚因剧情
/// 演出与茗伊落盘延迟可推迟到 fight_end 后一分钟内（如 25 人本史朝义在
/// fight_end 后 20 秒）。
///
/// 前置窗口取 45 秒来自 3378 份 JCL 的实测分布：10 金到账时刻集中在
/// `[end-10s, end]`（736 场），但仍有 195 场落在 `[end-20s, end-11s]`、
/// 109 场落在 `[end-40s, end-31s]`。取 15 秒会丢掉这批提前结算的奖励，
/// 取 45 秒可覆盖实测最早到账时刻。窗口只决定「哪笔钱算候选」，
/// 唯一归属与伤害校验仍按原样把关，不降低任何 JCL 侧门槛。
const COMPLETION_REWARD_BEFORE_SECS: i64 = 45;
const COMPLETION_REWARD_AFTER_SECS: i64 = 60;

/// 工资入账窗口：只认结算锚点（底薪播报 / 拍卖活动结束）之后 10 分钟内的整金入账。
///
/// 拍卖途中卖家卖装备的入账在锚点之前，副本结束后交易、邮件收入通常在锚点很久
/// 之后，两者都会混进「你获得」；10 分钟按实测拍团结算节奏设定，慢结算的团留了
/// 余量，并且窗口为空时会回退到原候选集，不会因此漏记。
const WAGE_INCOME_WINDOW_SECS: i64 = 10 * 60;

/// 击杀结算奖励的换零形式：10 金 41 银 67 铜（铜单位 104167）。
///
/// 25 人普通洛阳之战史朝义等首领的奖励有时不按整 10 金发放，而是混入银/铜零头。
/// 它只在奖励补强通道里与严格 10 金并列当作候选，且优先级低于 10 金；
/// 财务统计（排除击杀奖励）仍只认严格 10 金，避免把普通收入当成击杀奖励。
const BOSS_KILL_REWARD_COPPER_NOISE: i64 = 104_167;

/// 从已核实角色身份的聊天库读取精确 10 金首领击杀奖励的时间。
///
/// 这是完成候选的补充证据，故不能复用财务预加载：预加载允许多个可读文件参与收入
/// 统计，而这里逐库要求 ChatInfo.user_global_id 与当前 JCL UUID 精确相同。未知、缺失
/// 或不匹配的 DB 整库跳过，且不影响现有收入/掉落逻辑。
fn read_role_verified_completion_reward_times(
    chatlogs: &[ChatlogMeta],
    expected_uid: &str,
    candidates: &[DamageCompletionCandidate],
) -> Vec<i64> {
    if expected_uid.is_empty() || candidates.is_empty() {
        return Vec::new();
    }

    let first_sec = candidates
        .iter()
        .map(|candidate| candidate.fight_end_ms / 1000)
        .min()
        .unwrap_or(0)
        .saturating_sub(COMPLETION_REWARD_BEFORE_SECS);
    let last_sec = candidates
        .iter()
        .map(|candidate| candidate.fight_end_ms / 1000)
        .max()
        .unwrap_or(0)
        .saturating_add(COMPLETION_REWARD_AFTER_SECS);

    // 严格 10 金优先：先尝试用严格 10 金命中；换零形式（10 金 41 银 67 铜）只在
    // 严格 10 金没有命中任何候选时兜底。
    let mut exact_ten_gold_times: Vec<i64> = Vec::new();
    let mut loose_ten_gold_times: Vec<i64> = Vec::new();
    for meta in chatlogs {
        let path = &meta.path;
        // 先用元数据排除时间范围不覆盖与角色不匹配的库，避免无谓开库
        if !meta.covers_range(
            first_sec.saturating_mul(1000),
            last_sec.saturating_mul(1000),
        ) {
            continue;
        }
        if !meta.matches_uid(expected_uid) {
            log::debug!(
                "[DropScanner] 补漏跳过非当前角色或未标识 chatlog: {}",
                path.display()
            );
            continue;
        }
        let conn =
            match Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) {
                Ok(conn) => conn,
                Err(error) => {
                    log::warn!(
                        "[DropScanner] 补漏打开 chatlog 失败: {} - {}",
                        path.display(),
                        error
                    );
                    continue;
                }
            };

        let mut statement = match conn.prepare(
            "SELECT type, text, msg, time FROM ChatLog \
             WHERE time BETWEEN ?1 AND ?2 \
             AND type = 'MSG_MONEY' AND text LIKE '你获得：%'",
        ) {
            Ok(statement) => statement,
            Err(error) => {
                log::warn!(
                    "[DropScanner] 补漏查询 chatlog 失败: {} - {}",
                    path.display(),
                    error
                );
                continue;
            }
        };
        let rows = statement.query_map(params![first_sec, last_sec], |row| {
            let tier = row
                .get::<_, Option<String>>(2)?
                .as_deref()
                .and_then(boss_kill_reward_tier);
            Ok((tier, row.get::<_, i64>(3)?))
        });
        if let Ok(rows) = rows {
            for (tier, time) in rows.flatten() {
                match tier {
                    Some(BossKillRewardTier::ExactTenGold) => exact_ten_gold_times.push(time),
                    Some(BossKillRewardTier::LooseTenGold) => loose_ten_gold_times.push(time),
                    None => {}
                }
            }
        }
    }
    let mut reward_times = exact_ten_gold_times;
    if reward_times.is_empty() {
        reward_times = loose_ten_gold_times;
    }
    reward_times.sort_unstable();
    reward_times.dedup();
    reward_times
}

/// 仅供完成补漏使用的严格 10 金格式：金、银、铜三项必须实际出现在消息 XML 中。
/// 财务统计继续使用兼容旧日志的 `parse_money_from_msg`，这里不能把缺失字段默认成 0。
fn is_exact_boss_kill_reward_msg(msg: &str) -> bool {
    let gold = GOLD_RE
        .captures(msg)
        .and_then(|captures| captures[1].parse::<i64>().ok());
    let silver = SILVER_RE
        .captures(msg)
        .and_then(|captures| captures[1].parse::<i64>().ok());
    let copper = COPPER_RE
        .captures(msg)
        .and_then(|captures| captures[1].parse::<i64>().ok());
    let gold_brick = GOLDB_RE
        .captures(msg)
        .and_then(|captures| captures[1].parse::<i64>().ok())
        .unwrap_or(0);
    matches!((gold, silver, copper), (Some(gold), Some(0), Some(0)) if gold_brick == 0 && gold == BOSS_KILL_REWARD_GOLD)
}

/// 击杀奖励的换零形式（10 金 41 银 67 铜）同样要求金/银/铜三项都出现在 XML 中，
/// 但允许银、铜为非零零头。仅用于奖励补强，优先级低于严格 10 金。
///
/// 这里不能用会把缺失字段当 0 的 parse_money_from_msg：缺字段的旧日志一旦被
/// 当成「10 金 0 银 67 铜」就会误命中换零口径。
fn is_loose_boss_kill_reward_msg(msg: &str) -> bool {
    let gold = GOLD_RE
        .captures(msg)
        .and_then(|captures| captures[1].parse::<i64>().ok());
    let silver = SILVER_RE
        .captures(msg)
        .and_then(|captures| captures[1].parse::<i64>().ok());
    let copper = COPPER_RE
        .captures(msg)
        .and_then(|captures| captures[1].parse::<i64>().ok());
    let gold_brick = GOLDB_RE
        .captures(msg)
        .and_then(|captures| captures[1].parse::<i64>().ok())
        .unwrap_or(0);
    let (Some(gold), Some(silver), Some(copper)) = (gold, silver, copper) else {
        return false;
    };
    gold_brick == 0
        && gold == BOSS_KILL_REWARD_GOLD
        && gold
            .saturating_mul(10_000)
            .saturating_add(silver.saturating_mul(100))
            .saturating_add(copper)
            == BOSS_KILL_REWARD_COPPER_NOISE
}

/// 奖励补强的候选等级：严格 10 金优先，其次换零形式（10 金 41 银 67 铜）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BossKillRewardTier {
    ExactTenGold,
    LooseTenGold,
}

fn boss_kill_reward_tier(msg: &str) -> Option<BossKillRewardTier> {
    if is_exact_boss_kill_reward_msg(msg) {
        Some(BossKillRewardTier::ExactTenGold)
    } else if is_loose_boss_kill_reward_msg(msg) {
        Some(BossKillRewardTier::LooseTenGold)
    } else {
        None
    }
}

/// ChatInfo 的 user_global_id 在不同茗伊版本中可能是裸数字，也可能是 JSON 字符串。
/// 仅接受这两种完整数字表示，拒绝任意引号裁剪或数字子串匹配。
pub(super) fn normalize_chatlog_user_global_id(value: &str) -> Option<String> {
    let normalized = if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        value.to_string()
    } else {
        serde_json::from_str::<String>(value).ok()?
    };
    (!normalized.is_empty() && normalized.bytes().all(|byte| byte.is_ascii_digit()))
        .then_some(normalized)
}

/// 将同角色的奖励时间匹配到唯一的尝试。两场结束都靠近同一条奖励时跳过；
/// 同一场即使有多条奖励，也只补记一次。
fn select_damage_reward_promotions(
    candidates: &HashMap<String, DamageCompletionCandidate>,
    attempt_end_times: &[i64],
    reward_times: &[i64],
) -> HashSet<String> {
    let mut result = HashSet::new();
    for (file_name, candidate) in candidates {
        let end_sec = candidate.fight_end_ms / 1000;
        let has_exclusive_reward = reward_times.iter().any(|reward_time| {
            let claimable = *reward_time >= end_sec.saturating_sub(COMPLETION_REWARD_BEFORE_SECS)
                && *reward_time <= end_sec.saturating_add(COMPLETION_REWARD_AFTER_SECS);
            // 唯一归属：能认领这条奖励的尝试结束锚范围与认领窗口互为镜像
            // （reward ∈ [end-15, end+60] 等价于 end ∈ [reward-60, reward+15]）。
            // 其他尝试的结束锚也落在该范围内时，这条奖励归属有歧义，不能借用。
            // 其他尝试的结束锚也落在该范围内时，这条奖励归属有歧义，不能借用。
            let exclusive = attempt_end_times
                .iter()
                .filter(|end_ms| {
                    let end = **end_ms / 1000;
                    end >= reward_time.saturating_sub(COMPLETION_REWARD_AFTER_SECS)
                        && end <= reward_time.saturating_add(COMPLETION_REWARD_BEFORE_SECS)
                })
                .count()
                == 1;
            claimable && exclusive
        });
        if has_exclusive_reward {
            result.insert(file_name.clone());
        }
    }
    result
}

/// 1 金砖 = 10000 金（JX3 标准换算）
const GOLD_PER_BRICK: i64 = 10000;

/// 从支出金额字符串解析总金币数。
///
/// 支出消息格式：`[角色名·服务器]花费[XX金砖XX金]购买了[物品名]`
/// 金额部分可能为：
///   - `2000金` → 2000
///   - `1金砖` → 10000
///   - `1金砖6000金` → 16000
///   - `0金` → 0
fn parse_expense_amount(amount_str: &str) -> i64 {
    let mut total = 0i64;

    // 先提取金砖部分
    if let Some(caps) = BRICK_RE.captures(amount_str) {
        total += caps[1].parse::<i64>().unwrap_or(0) * GOLD_PER_BRICK;
    }

    // 移除“X金砖”后，提取剩余的金部分
    let remaining = BRICK_RE.replace_all(amount_str, "");
    if let Some(caps) = EXPENSE_GOLD_RE.captures(&remaining) {
        total += caps[1].parse::<i64>().unwrap_or(0);
    }

    total
}

/// 去除角色名中的空格（全角/半角），用于 chatlog 匹配
fn normalize_role_name(name: &str) -> String {
    name.replace([' ', '\u{3000}'], "")
}

/// 从 chatlog 数据库提取副本期间的物品分配、金币收入和支出。
///
/// chatlog 的 time 字段为**秒级** Unix 时间戳（非毫秒），调用方传入毫秒级时间戳，
/// 内部转换为秒级后查询。
///
/// 提取三类信息：
/// 1. **物品分配**（type='MSG_ITEM'）：格式 `分配者将：[物品名]分配给角色名·服务器。`
///    正则提取方括号内的物品名，作为 drops 列表。
/// 2. **金币收入**（type='MSG_MONEY'，text 以"你获得："开头）：
///    - BOSS 击杀奖励（Gold=10, Silver=0, Copper=0）不计入收入，仅计数 boss_kill_count。
///    - 其余"你获得："金币累加为 other_income_gold（排除 10 金）。
/// 3. **拍团底薪**（type='MSG_ROOM' 或 'MSG_WHISPER'，text 含"每人底薪：XXX金"）：
///    若存在则 base_salary = Some(XXX)，收入优先取底薪值。
/// 4. **支出**（type='MSG_ROOM' 或 'MSG_WHISPER'，text 含"[角色名]花费[XX金砖XX金]购买了[物品名]"）：
///    仅统计当前角色（role_name 匹配）的花费，金砖按 1金砖=10000金 换算。
///    支出消息可能出现在房间频道(MSG_ROOM)或密语频道(MSG_WHISPER)，均需查询。
///    注意：仅"花费了...购买了"格式计为支出；"记录给了"格式仅提取物品名加入 drops，不计入支出
///    （团长分配记录不代表角色实际购买了该物品）。
/// 5. **购买数量补充**：每条"购买了"消息以前后 2 秒内的本地入包日志
///    `你获得：[物品名] × N。`（MSG_ITEM）配对真实数量，多条到账累加且每条只消费一次；
///    找不到到账事件时数量回退为 1。无独立到账且与已接受交易同物品+同金额+间隔 ≤3 秒的
///    消息视为双频道回显并丢弃。
///
/// 返回 (drops, base_salary, other_income_gold, expense_gold, boss_kill_count, income_records, boss_kill_times, purchased_items)。
/// income_records 为非 BOSS 10金的收入记录列表 (time_sec, gold)，用于精确收入匹配。
/// boss_kill_times 为每个 BOSS 击杀（10金收入）的 time_sec 列表，用于击杀数验证。
/// purchased_items 为当前角色购买的物品映射（物品名 → PurchaseInfo），用于散件老板功能。
/// 调用方根据 base_salary 是否存在决定最终收入：
///   - 有底薪 → 在 income_records 中找 gold >= base_salary 的第一条记录，用该 gold 作为收入
///   - 无底薪 → 在 income_records 中找 time_sec > last_jcl_sec 的第一条记录（拍卖工资只发一次）
///     找不到时回退到收入总和
#[allow(dead_code)]
#[allow(clippy::type_complexity)]
fn extract_drops_from_chatlog(
    chatlog_path: &PathBuf,
    start_time_ms: i64,
    end_time_ms: i64,
    role_name: &str,
) -> Result<
    (
        Vec<String>,
        Option<i64>,
        i64,
        i64,
        u32,
        Vec<(i64, i64)>,
        Vec<i64>,
        HashMap<String, PurchaseInfo>,
    ),
    String,
> {
    if !chatlog_path.exists() {
        return Ok((
            Vec::new(),
            None,
            0,
            0,
            0,
            Vec::new(),
            Vec::new(),
            HashMap::new(),
        ));
    }

    let conn = Connection::open(chatlog_path).map_err(|e| {
        format!(
            "打开 chatlog 数据库失败: {} - {}",
            chatlog_path.display(),
            e
        )
    })?;

    // chatlog 的 time 是秒级时间戳，将毫秒级参数转换为秒级
    let start_sec = start_time_ms / 1000;
    let end_sec = end_time_ms / 1000;

    // 查询 MSG_ITEM（物品分配）、MSG_MONEY（金币获得）和 MSG_ROOM/MSG_WHISPER（底薪/支出）
    // MSG_MONEY 只查询 text 以"你获得："开头的收入消息（精确过滤，跳过修理等支出）
    // MSG_ROOM/MSG_WHISPER 查询包含"每人底薪"、"本次分配确认"（团长补贴）、"花费["且"购买了"（直接购买支出）、"记录给了"（团长分配支出）的消息
    // 支出消息可能出现在 MSG_ROOM（房间频道）或 MSG_WHISPER（密语频道），两种都需要查询
    let mut stmt = conn
        .prepare(
            "SELECT type, text, msg, time FROM ChatLog \
             WHERE time >= ?1 AND time <= ?2 AND ( \
               type = 'MSG_ITEM' \
               OR (type = 'MSG_MONEY' AND text LIKE '你获得：%') \
               OR ((type = 'MSG_ROOM' OR type = 'MSG_WHISPER') AND ( \
                 (text LIKE '%花费[%' AND text LIKE '%购买了%') \
                 OR text LIKE '%记录给了%' \
                 OR text LIKE '%追加了[%' \
                 OR text LIKE '%]叫价[%' \
               )) \
               OR (type IN ('MSG_ROOM', 'MSG_WHISPER', 'MSG_TEAM') AND ( \
                 text LIKE '%每人底薪%' \
                 OR text LIKE '%本次分配确认%' \
                 OR text LIKE '%【团队倒计时】%' \
                 OR text LIKE '%开始拍卖%' \
               )) \
             )",
        )
        .map_err(|e| format!("准备 chatlog 查询失败: {}", e))?;

    let rows = stmt
        .query_map(params![start_sec, end_sec], |row| {
            Ok(ChatlogRecord {
                msg_type: row.get::<_, String>(0)?,
                text: row.get::<_, String>(1)?,
                msg: row.get::<_, String>(2)?,
                time_sec: row.get::<_, i64>(3)?,
                identity_verified: false,
            })
        })
        .map_err(|e| format!("执行 chatlog 查询失败: {}", e))?;

    let mut records: Vec<ChatlogRecord> = Vec::new();
    for row in rows {
        match row {
            Ok(r) => records.push(r),
            Err(e) => log::warn!("[DropScanner] 读取 chatlog 行失败: {}", e),
        }
    }

    Ok(extract_drops_from_records(
        &records,
        start_time_ms,
        end_time_ms,
        role_name,
    ))
}

/// 预加载账号下所有 chatlog 文件中的相关记录到内存
///
/// 在 scan_raid_drops_with_raids 入口处调用一次，避免后续每个副本实例重复打开
/// SQLite 连接和全表扫描。返回按 time_sec 升序排序的记录列表。
///
/// 时间范围：[scan_start_ms, scan_end_ms + 2h]，2h 缓冲用于覆盖最后一个副本实例
/// 的 chatlog_end 扩展（last_jcl_time + 2h 或 now_ms）。
fn preload_chatlog_records(
    chatlogs: &[ChatlogMeta],
    scan_start_ms: i64,
    scan_end_ms: i64,
    expected_uid: &str,
) -> Vec<ChatlogRecord> {
    // 预加载范围：scan_end_ms + 2h，覆盖最后副本实例的 chatlog_end 扩展
    let buffer_ms: i64 = 2 * 60 * 60 * 1000;
    let preload_end_ms = scan_end_ms.saturating_add(buffer_ms);
    let preload_start_sec = scan_start_ms / 1000;
    let preload_end_sec = preload_end_ms / 1000;

    let mut all_records: Vec<ChatlogRecord> = Vec::new();
    let mut total_files_queried = 0u32;

    for meta in chatlogs {
        // 用 ChatlogMeta 里已缓存的时间范围过滤不覆盖预加载范围的文件
        if !meta.covers_range(scan_start_ms, preload_end_ms) {
            continue;
        }
        total_files_queried += 1;

        let path = &meta.path;
        let conn = match Connection::open(path) {
            Ok(c) => c,
            Err(e) => {
                log::warn!(
                    "[DropScanner] 预加载打开 chatlog 失败: {} - {}",
                    path.display(),
                    e
                );
                continue;
            }
        };

        // 财务与掉落候选必须来自当前角色的聊天库。ChatInfo 缺失或 UID 不匹配时整库跳过，
        // 避免同一账号多角色的金币/工资串入当前记录。
        let identity_verified = meta.matches_uid(expected_uid);
        if !identity_verified {
            log::debug!(
                "[DropScanner] 预加载保留未核验 chatlog（仅 legacy 使用）: {}",
                path.display()
            );
        }

        let mut stmt = match conn.prepare(
            "SELECT type, text, msg, time FROM ChatLog \
             WHERE time >= ?1 AND time <= ?2 AND ( \
               type = 'MSG_ITEM' \
               OR (type = 'MSG_MONEY' AND text LIKE '你获得：%') \
               OR ((type = 'MSG_ROOM' OR type = 'MSG_WHISPER') AND ( \
                 (text LIKE '%花费[%' AND text LIKE '%购买了%') \
                 OR text LIKE '%记录给了%' \
                 OR text LIKE '%追加了[%' \
                 OR text LIKE '%]叫价[%' \
               )) \
               OR (type IN ('MSG_ROOM', 'MSG_WHISPER', 'MSG_TEAM') AND ( \
                 text LIKE '%每人底薪%' \
                 OR text LIKE '%本次分配确认%' \
                 OR text LIKE '%【团队倒计时】%' \
                 OR text LIKE '%开始拍卖%' \
               )) \
             )",
        ) {
            Ok(s) => s,
            Err(e) => {
                log::warn!(
                    "[DropScanner] 预加载 prepare 失败: {} - {}",
                    path.display(),
                    e
                );
                continue;
            }
        };

        let rows = stmt.query_map(params![preload_start_sec, preload_end_sec], |row| {
            Ok(ChatlogRecord {
                msg_type: row.get::<_, String>(0)?,
                text: row.get::<_, String>(1)?,
                msg: row.get::<_, String>(2)?,
                time_sec: row.get::<_, i64>(3)?,
                identity_verified,
            })
        });

        if let Ok(rows) = rows {
            for row in rows.flatten() {
                all_records.push(row);
            }
        }
    }

    // 按 time_sec 升序排序，支持后续二分查找
    all_records.sort_by_key(|r| r.time_sec);

    log::info!(
        "[DropScanner] chatlog 预加载完成: 查询 {} 个文件, 共 {} 条记录, 范围 [{}~{}+2h]",
        total_files_queried,
        all_records.len(),
        scan_start_ms,
        scan_end_ms
    );

    all_records
}

/// 从预加载的 chatlog 记录中提取掉落物、金币收入和支出（纯内存操作）
///
/// 这是 extract_drops_from_chatlog 的核心逻辑，接受预加载的记录列表，
/// 通过二分查找定位时间范围内的记录，避免重复打开 SQLite 连接。
///
/// 返回 (drops, base_salary, other_income_gold, expense_gold, boss_kill_count,
///       income_records, boss_kill_times, purchased_items)。
/// purchased_items 为当前角色购买的物品映射（物品名 → PurchaseInfo），用于散件老板功能。
#[allow(clippy::type_complexity)]
fn extract_drops_from_records(
    records: &[ChatlogRecord],
    start_time_ms: i64,
    end_time_ms: i64,
    role_name: &str,
) -> (
    Vec<String>,
    Option<i64>,
    i64,
    i64,
    u32,
    Vec<(i64, i64)>,
    Vec<i64>,
    HashMap<String, PurchaseInfo>,
) {
    let start_sec = start_time_ms / 1000;
    let end_sec = end_time_ms / 1000;

    // 二分查找时间范围 [start_sec, end_sec]
    let start_idx = records.partition_point(|r| r.time_sec < start_sec);
    let end_idx = records.partition_point(|r| r.time_sec <= end_sec);
    let relevant = &records[start_idx..end_idx];

    let mut drops_set: HashSet<String> = HashSet::new();
    let mut base_salary: Option<i64> = None;
    // 非底薪的金币收入（排除 BOSS 10金），以铜为单位累加
    let mut other_income_copper: i64 = 0;
    let mut expense_gold: i64 = 0;
    let mut item_count = 0u32;
    let mut money_count = 0u32;
    let mut boss_kill_count = 0u32;
    // 每个 BOSS 击杀（10金收入）的 time_sec 列表，用于击杀数验证
    let mut boss_kill_times: Vec<i64> = Vec::new();
    // 非 BOSS 10金的收入记录列表：(time_sec, gold)，用于精确收入匹配
    let mut income_records: Vec<(i64, i64)> = Vec::new();

    let target_name = normalize_role_name(role_name);

    // 到账事件预收集：本地角色 MSG_ITEM 入包日志（你获得：[物品] × N。）
    // 用于给"花费购买了"消息补充真实数量（每条到账事件只被配对消费一次）。
    // (物品名, 数量, 时间秒, 是否已消费)
    let mut gain_events: Vec<(String, u32, i64, bool)> = Vec::new();
    for r in relevant.iter() {
        if r.msg_type == "MSG_ITEM" {
            if let Some(caps) = GAIN_QTY_RE.captures(&r.text) {
                let qty: u32 = caps
                    .get(2)
                    .and_then(|m| m.as_str().parse().ok())
                    .filter(|&q| q > 0)
                    .unwrap_or(1);
                gain_events.push((caps[1].to_string(), qty, r.time_sec, false));
            }
        }
    }

    // 当前角色花钱购买的物品映射（物品名 → PurchaseInfo，用于散件老板功能）
    let mut purchased_items_map: HashMap<String, PurchaseInfo> = HashMap::new();
    // 已接受的购买交易：(物品名, 金额, 时间秒)，用于回显抑制：
    // 同一交易可能在 MSG_ROOM 和 MSG_WHISPER 双频道近乎同时播报，
    // 无独立到账事件且与已接受交易同物品+同金额+间隔 ≤3 秒的消息视为回显并丢弃。
    let mut accepted_purchases: Vec<(String, i64, i64)> = Vec::new();

    for record in relevant {
        let msg_type = &record.msg_type;
        let text = &record.text;
        let _msg = &record.msg;
        let time_sec = record.time_sec;

        if msg_type == "MSG_ITEM" {
            // 提取分配的物品名
            if let Some(caps) = ITEM_RE.captures(text) {
                let item_name = caps[1].to_string();
                drops_set.insert(item_name);
                item_count += 1;
            }
        } else if msg_type == "MSG_MONEY" {
            if !record.identity_verified {
                continue;
            }
            // SQL 已过滤 text LIKE '你获得：%'，此处直接解析金额
            // 解析 msg 字段获取真实的金/银/铜值
            if let Some((gold, silver, copper)) = parse_money_from_msg(_msg) {
                money_count += 1;
                // BOSS 击杀奖励：固定 10 金，不计入收入，仅计数
                if gold == BOSS_KILL_REWARD_GOLD && silver == 0 && copper == 0 {
                    boss_kill_count += 1;
                    boss_kill_times.push(time_sec);
                } else {
                    // 其他收入累加（以铜为单位）
                    other_income_copper += gold * 10000 + silver * 100 + copper;
                    // 记录非 BOSS 10金的收入记录，用于精确收入匹配
                    income_records.push((time_sec, gold));
                }
            }
        } else if is_salary_channel(msg_type) {
            // 拍团底薪/补贴确认可能出现在房间频道(MSG_ROOM)、密语(MSG_WHISPER)
            // 或团队频道(MSG_TEAM)：团长在房间发公告、在团队频道补确认时要能接上，
            // 否则补贴漏算会让推算到手额偏高、最终回退成公告底薪。
            // 金融字段只接受当前 UID 已核验的 chatlog；MSG_ROOM 的物品分配
            // 仍保留 legacy 解析，避免历史掉落记录丢失。
            if record.identity_verified {
                // 拍团底薪消息：取最后一条（最终分配金额）
                if let Some(caps) = SALARY_RE.captures(text) {
                    let salary: i64 = caps[1].parse().unwrap_or(0);
                    base_salary = Some(salary);
                }
            }
            // 支出消息（直接购买格式）：[角色名]花费[金额]购买了[物品名]
            // 这是唯一确认的支出格式，"记录给了"只是团长分配记录不代表实际购买。
            // 只认房间/密语频道，团队频道的闲聊不能当成支出。
            if record.identity_verified && (msg_type == "MSG_ROOM" || msg_type == "MSG_WHISPER") {
                if let Some(caps) = EXPENSE_MSG_RE.captures(text) {
                    let buyer_name = normalize_role_name(&caps[1]);
                    // 匹配角色名（buyer_name 格式为"角色名·服务器"，检查前缀）
                    if buyer_name == target_name
                        || buyer_name.starts_with(&format!("{}·", target_name))
                    {
                        let amount = parse_expense_amount(&caps[2]);
                        let item_name = caps[3].to_string();

                        // 数量补充：优先取购买消息前后 2 秒内同物品的未消费到账事件
                        // （你获得：[物品] × N。，可多条累加，每条只消费一次）。
                        // 找不到到账事件时回退数量 1。
                        const GAIN_PAIR_WINDOW_SECS: i64 = 2;
                        let mut qty: u32 = 0;
                        for g in gain_events.iter_mut() {
                            if g.3 || g.0 != item_name {
                                continue;
                            }
                            if (g.2 - time_sec).abs() <= GAIN_PAIR_WINDOW_SECS {
                                g.3 = true;
                                qty += g.1;
                            }
                        }

                        // 回显抑制：无独立到账事件、且与已接受交易同物品+同金额+间隔 ≤3 秒，
                        // 视为 MSG_ROOM/MSG_WHISPER 双频道对同一笔交易的重复播报，跳过。
                        const ECHO_WINDOW_SECS: i64 = 3;
                        let is_echo = qty == 0
                            && accepted_purchases.iter().any(|(name, amt, t)| {
                                *name == item_name
                                    && *amt == amount
                                    && (*t - time_sec).abs() <= ECHO_WINDOW_SECS
                            });
                        if !is_echo {
                            if qty == 0 {
                                qty = 1; // 到账日志缺失时回退为 1 笔
                            }
                            expense_gold += amount;
                            accepted_purchases.push((item_name.clone(), amount, time_sec));
                            // 记录购买的物品（count=真实数量，total_price 累加金额，用于散件老板功能）
                            let info = purchased_items_map.entry(item_name.clone()).or_default();
                            info.count += qty;
                            info.total_price += amount;
                            // 当前角色购买的物品也加入 drops（属于副本掉落物分配）
                            drops_set.insert(item_name);
                        }
                    }
                }
            }
            // 团长分配记录和拍卖物品名提取仅在 MSG_ROOM（团队频道）处理
            // MSG_WHISPER（密语频道）可能包含玩家间私人交易或闲聊中的"购买了[X]"，
            // 不能作为副本掉落物，否则会导致 drops 数量虚高
            if msg_type == "MSG_ROOM" {
                // 团长分配记录：[分配者]将[物品名]以[金额]记录给了[接收者]
                // 仅提取物品名加入 drops（掉落物记录），不计入支出（分配不等于实际购买）
                if let Some(caps) = ALLOCATE_TO_RE.captures(text) {
                    let item_name = caps[2].to_string();
                    drops_set.insert(item_name);
                }
                // 拍卖物品名提取：MSG_ROOM 中的"购买了[物品名]"都是副本掉落物分配
                // （包括帮别人购买的情况，用于检测玄晶等稀有掉落）
                if let Some(caps) = PURCHASED_ITEM_RE.captures(text) {
                    let item_name = caps[1].to_string();
                    drops_set.insert(item_name);
                }
            }
        }
    }

    // HashSet 转 Vec
    let drops: Vec<String> = drops_set.into_iter().collect();

    // 铜转金（整数，截断银铜部分）
    let other_income_gold = other_income_copper / 10000;

    // 购买物品总件数（含重复购买）
    let purchased_total_count: u32 = purchased_items_map.values().map(|i| i.count).sum();

    log::info!(
        "[DropScanner] chatlog 提取完成: {} 个物品分配, {} 条金币获得, 底薪={:?}, 其他收入 {} 金, 支出 {} 金, BOSS击杀奖励 {} 次, 购买物品 {} 种 {} 件",
        item_count,
        money_count,
        base_salary,
        other_income_gold,
        expense_gold,
        boss_kill_count,
        purchased_items_map.len(),
        purchased_total_count
    );

    (
        drops,
        base_salary,
        other_income_gold,
        expense_gold,
        boss_kill_count,
        income_records,
        boss_kill_times,
        purchased_items_map,
    )
}

/// 收集扫描窗口内的非首领奖励候选，供待确认记录审计与人工选择。
/// 该列表不改变现有 `goldIncome` 兼容字段，也不把普通金币通知自动认定为工资。
fn collect_income_candidates(
    records: &[ChatlogRecord],
    start_time_ms: i64,
    end_time_ms: i64,
) -> Vec<IncomeCandidate> {
    let start_sec = start_time_ms / 1000;
    let end_sec = end_time_ms / 1000;
    let mut seen = HashSet::new();
    records
        .iter()
        .filter(|record| {
            record.identity_verified
                && record.msg_type == "MSG_MONEY"
                && record.time_sec >= start_sec
                && record.time_sec <= end_sec
        })
        .filter_map(|record| {
            let dedupe_key = (record.time_sec, record.msg.clone());
            if !seen.insert(dedupe_key) {
                return None;
            }
            let (gold, silver, copper) = parse_money_from_msg(&record.msg)?;
            // 低于 10 金的小额到账不作为工资候选，避免零钱导致整场收入待核对。
            if gold < 10 {
                return None;
            }
            // 首领击杀奖励固定 10 金，不是可分配收入。
            if gold == BOSS_KILL_REWARD_GOLD && silver == 0 && copper == 0 {
                return None;
            }
            // 待选收入只保留整金入账（0 银 0 铜）：带银/铜的金额是零钱拾取，
            // 既不能作为工资结算，混进候选列表还会让用户误选。
            if silver != 0 || copper != 0 {
                return None;
            }
            let amount_copper = gold * 10_000 + silver * 100 + copper;
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            record.msg.hash(&mut hasher);
            let source_fingerprint = hasher.finish();
            Some(IncomeCandidate {
                id: format!(
                    "money-{}-{}-{:016x}",
                    record.time_sec, amount_copper, source_fingerprint
                ),
                time_sec: record.time_sec,
                gold,
                silver,
                copper,
                amount_copper,
            })
        })
        .collect()
}

/// 底薪收入判定结果。
/// `salary_fallback_candidate` 在两种推算场景下非空：
/// - 有底薪公告但没有任何 ≥ 底薪的整金入账：收入回退填入公告底薪值；
/// - 无底薪公告且战后没有任何整金入账（工资以带零头方式到账或聊天记录缺失）：
///   收入预填按拍卖成交汇总估算的平均工资。
///
/// 两种场景都以伪候选（`salary-announce-` / `salary-estimate-` 前缀）注入确认弹窗，
/// 强制用户核对后再入账——推算值不能静默当成真实到账。
#[derive(Debug, PartialEq)]
struct IncomeResolution {
    total_gold: i64,
    income_matched: bool,
    income_review_required: bool,
    income_time_sec: Option<i64>,
    salary_fallback_candidate: Option<IncomeCandidate>,
}

/// 拍团分配公告明细（`每人底薪` 同一条消息里的完整分配信息）：
/// `拍团目前总收入为：772700金，补贴总费用：0金，实际可用分配金额：772700金，
///  分配人数：25，每人底薪：30908金。`
#[derive(Debug, Clone, Copy, PartialEq)]
struct SalaryDistribution {
    total_income: i64,
    /// 公告里声明的补贴总费用（团长可能在公告后再追加补贴，需与确认消息取较大值）
    declared_subsidy: i64,
    headcount: i64,
    /// 公告里的「实际可用分配金额」（= 总收入 - 已声明的补贴总费用），
    /// 游戏结算就是按这个金额平分的，优先用它推算实际到手。
    available_income: Option<i64>,
}

static TOTAL_INCOME_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"总收入为：(\d+)金").unwrap());
static SUBSIDY_TOTAL_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"补贴总费用：(\d+)金").unwrap());
static AVAILABLE_INCOME_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"实际可用分配金额：(\d+)金").unwrap());
static HEADCOUNT_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"分配人数：(\d+)").unwrap());
/// 单条补贴确认：`本次分配确认：[苗疆小火锅]的补贴为[3金砖8635金]。`
static SUBSIDY_CONFIRM_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"的补贴为\[([^\]]+)\]").unwrap());
/// 聊天文本的发言人：`[房间][木零五·天鹅坪]：...` 的第二个方括号。
static CHAT_SPEAKER_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^\[[^\]]+\]\[([^\]]+)\]：").unwrap());

/// 可能承载「拍团底薪公告 / 补贴确认」的聊天频道。
///
/// 底薪公告通常出现在团队房间（拍团），但补贴确认也可能被团长发到团队频道：
/// 两类消息不在同一频道时，只认房间/密语会让补贴漏算，推算到手额偏高，
/// 最终回退成公告底薪（收入虚高）。
///
/// 只扩大分配/补贴消息的频道范围；购买与分配播报仍严格限定在原有频道，
/// 避免团队频道的闲聊被当成掉落或支出。
fn is_salary_channel(msg_type: &str) -> bool {
    matches!(msg_type, "MSG_ROOM" | "MSG_WHISPER" | "MSG_TEAM")
}

/// 提取聊天文本里的发言人（去频道前缀），用于把补贴确认限定到公告的同一团长。
fn chat_speaker(text: &str) -> Option<&str> {
    CHAT_SPEAKER_RE
        .captures(text)
        .and_then(|captures| captures.get(1))
        .map(|matched| matched.as_str())
}

fn resolve_income_amount(
    candidates: &[IncomeCandidate],
    last_jcl_sec: i64,
    base_salary: Option<i64>,
    salary_announce_sec: Option<i64>,
    subsidized_salary: Option<i64>,
) -> IncomeResolution {
    let post_jcl: Vec<&IncomeCandidate> = candidates
        .iter()
        .filter(|candidate| candidate.time_sec > last_jcl_sec)
        .collect();
    if base_salary.is_none() && !post_jcl.is_empty() {
        // 无底薪公告时保守自动核对：最后一战之后恰好一笔整金入账才视为工资
        // 直接入账（单候选场景，如团长未发结算公告但只发了一笔工资）；
        // 多笔或含银/铜的入账无法确定归属，仍转人工核对。
        if post_jcl.len() == 1 && post_jcl[0].amount_copper % 10_000 == 0 {
            let candidate = post_jcl[0];
            return IncomeResolution {
                total_gold: candidate.gold,
                income_matched: true,
                income_review_required: false,
                income_time_sec: Some(candidate.time_sec),
                salary_fallback_candidate: None,
            };
        }
        return IncomeResolution {
            total_gold: 0,
            income_matched: false,
            income_review_required: true,
            income_time_sec: None,
            salary_fallback_candidate: None,
        };
    }
    match base_salary {
        Some(salary) => {
            // 低于公告底薪的唯一合法场景是「补贴」：团长在公告后再给特定成员发补贴，
            // 补贴从总收入中扣除后重新平均，导致其余成员实际到账小于公告底薪。
            // 该差额由 `subsidized_salary`（按补贴公告推算出的实际到手额）精确匹配，
            // 不用百分比容差，避免把拍卖分成等小额入账误当工资。
            let matched = candidates
                .iter()
                .find(|candidate| candidate.gold >= salary)
                .or_else(|| {
                    subsidized_salary.and_then(|expected| {
                        candidates
                            .iter()
                            .find(|candidate| candidate.gold == expected)
                    })
                });
            match matched {
                Some(candidate) => IncomeResolution {
                    total_gold: candidate.gold,
                    income_matched: true,
                    income_review_required: false,
                    income_time_sec: Some(candidate.time_sec),
                    salary_fallback_candidate: None,
                },
                None => {
                    // 有底薪公告但没匹配到实际到账：回退填入公告底薪值并强制核对。
                    // 伪候选时间取底薪播报时间（播报即分配时刻），ID 含时间戳保证重扫稳定。
                    let salary_fallback_candidate =
                        salary_announce_sec.map(|announce_sec| IncomeCandidate {
                            id: format!("salary-announce-{}", announce_sec),
                            time_sec: announce_sec,
                            gold: salary,
                            silver: 0,
                            copper: 0,
                            amount_copper: salary * 10_000,
                        });
                    IncomeResolution {
                        total_gold: salary,
                        income_matched: false,
                        income_review_required: true,
                        income_time_sec: None,
                        salary_fallback_candidate,
                    }
                }
            }
        }
        None => IncomeResolution {
            total_gold: 0,
            income_matched: false,
            income_review_required: false,
            income_time_sec: None,
            salary_fallback_candidate: None,
        },
    }
}

/// 拍卖主持人（团长）识别结果。
struct AuctionLeader {
    name: String,
    /// 1 = 团队倒计时发起人，2 = 开始拍卖喊话人，3 = 分配喊话人（越靠越可信）
    #[allow(dead_code)]
    weight: u8,
}

/// 从窗口内的团队/房间消息识别本场拍卖主持人。
///
/// 三类消息的可信度递增：发「【团队倒计时】」的人可能只负责开怪；喊「[物品]开始拍卖」
/// 的人通常是团长；真正执行分配、并在结算后发放工资的一般正是分配喊话的人。
/// 因此优先取分配喊话者，其次是开始拍卖喊话者，最后才是倒计时发起人。
/// 取最高可信度一类中出现次数最多的发送者，次数相同取最后发言的人。
fn detect_auction_leader(
    records: &[ChatlogRecord],
    start_time_ms: i64,
    end_time_ms: i64,
) -> Option<AuctionLeader> {
    let start_sec = start_time_ms / 1000;
    let end_sec = end_time_ms / 1000;
    let start_idx = records.partition_point(|r| r.time_sec < start_sec);
    let end_idx = records.partition_point(|r| r.time_sec <= end_sec);
    // 名字 → (最高权重, 该权重下的次数, 最后出现时间)
    let mut stats: HashMap<String, (u8, u32, i64)> = HashMap::new();
    for record in &records[start_idx..end_idx] {
        if !record.identity_verified || !is_salary_channel(&record.msg_type) {
            continue;
        }
        let weight = if record.text.contains("记录给了") {
            3
        } else if record.text.contains("开始拍卖") {
            2
        } else if record.text.contains("【团队倒计时】") {
            1
        } else {
            continue;
        };
        let Some(speaker) = chat_speaker(&record.text) else {
            continue;
        };
        let entry = stats.entry(speaker.to_string()).or_insert((0, 0, 0));
        if weight > entry.0 {
            *entry = (weight, 1, record.time_sec);
        } else if weight == entry.0 {
            entry.1 += 1;
            entry.2 = record.time_sec;
        }
    }
    stats
        .into_iter()
        .max_by_key(|(_, (weight, count, last))| (*weight, *count, *last))
        .map(|(name, (weight, _, _))| AuctionLeader { name, weight })
}

/// 窗口内最后一条底薪播报（`每人底薪：XXX金`）。
struct SalaryAnnouncement {
    salary: i64,
    time_sec: i64,
}

/// 查找窗口内最后一条底薪播报。
///
/// 识别到拍卖主持人时只采信主持人本人的播报：团队里他人复述、吐槽工资数额都很常见，
/// 误采信会直接把错误的底薪当成收入。发言人解析失败（插件转发等）时不加限制，
/// 避免因为拿不到前缀而漏掉真实公告。
fn find_salary_announcement(
    records: &[ChatlogRecord],
    start_time_ms: i64,
    end_time_ms: i64,
    leader: Option<&str>,
) -> Option<SalaryAnnouncement> {
    let start_sec = start_time_ms / 1000;
    let end_sec = end_time_ms / 1000;
    let start_idx = records.partition_point(|r| r.time_sec < start_sec);
    let end_idx = records.partition_point(|r| r.time_sec <= end_sec);
    records[start_idx..end_idx].iter().rev().find_map(|record| {
        if !record.identity_verified || !is_salary_channel(&record.msg_type) {
            return None;
        }
        let captures = SALARY_RE.captures(&record.text)?;
        if let (Some(leader), Some(speaker)) = (leader, chat_speaker(&record.text)) {
            if speaker != leader {
                return None;
            }
        }
        Some(SalaryAnnouncement {
            salary: captures.get(1)?.as_str().parse::<i64>().ok()?,
            time_sec: record.time_sec,
        })
    })
}

/// 窗口内最后一条拍卖活动（物品分配 / 购买 / 分配播报）的时间（秒）。
///
/// 拍团里的「你获得：XXX」既有结算工资，也有玩家把个人掉落卖给团队后收到的转账：
/// 后者发生在拍卖进行中，时间早于发工资。只看「最后一场 JCL 之后」无法区分两者，
/// 需要以最后一条拍卖活动为界，把拍卖期间的卖家入账排除出工资候选。
///
/// 回归来源：2026-12-13 唐宝宝 25人英雄洛阳之战，02:29 卖装备入账 5 万金、
/// 02:34 发工资 7656 金，两笔都在最后 JCL 之后，旧逻辑判成「两笔战后收入」
/// 要求人工核对，且实时扫描时 5 万金一度被当成唯一候选自动入账。
fn last_auction_activity_sec(
    records: &[ChatlogRecord],
    start_time_ms: i64,
    end_time_ms: i64,
) -> Option<i64> {
    let start_sec = start_time_ms / 1000;
    let end_sec = end_time_ms / 1000;
    let start_idx = records.partition_point(|r| r.time_sec < start_sec);
    let end_idx = records.partition_point(|r| r.time_sec <= end_sec);
    records[start_idx..end_idx]
        .iter()
        .rev()
        .find(|record| {
            record.identity_verified
                && ((record.msg_type == "MSG_ITEM" && ITEM_RE.is_match(&record.text))
                    || (matches!(record.msg_type.as_str(), "MSG_ROOM" | "MSG_WHISPER")
                        && (EXPENSE_MSG_RE.is_match(&record.text)
                            || record.text.contains("记录给了"))))
        })
        .map(|record| record.time_sec)
}

/// 解析拍团分配公告的完整明细（取不到总收入或人数时返回 None）。
fn parse_salary_distribution(text: &str) -> Option<SalaryDistribution> {
    let total_income = TOTAL_INCOME_RE
        .captures(text)?
        .get(1)?
        .as_str()
        .parse::<i64>()
        .ok()?;
    let headcount = HEADCOUNT_RE
        .captures(text)?
        .get(1)?
        .as_str()
        .parse::<i64>()
        .ok()?;
    let declared_subsidy = SUBSIDY_TOTAL_RE
        .captures(text)
        .and_then(|captures| captures.get(1)?.as_str().parse::<i64>().ok())
        .unwrap_or(0);
    let available_income = AVAILABLE_INCOME_RE
        .captures(text)
        .and_then(|captures| captures.get(1)?.as_str().parse::<i64>().ok());
    if total_income <= 0 || headcount <= 0 {
        return None;
    }
    Some(SalaryDistribution {
        total_income,
        declared_subsidy,
        headcount,
        available_income,
    })
}

/// 推算「扣除补贴后每人实际到手工资」。
///
/// 拍团分配流程：先公告 `每人底薪`，随后团长逐条确认补贴
/// （`本次分配确认：[X]的补贴为[Y]`），补贴先从总收入中扣除，剩余金额再按人数平分，
/// 因此实际到账 = (实际可用分配金额 - 公告后追加的补贴) ÷ 人数（向下取整），
/// 可能小于公告底薪。
/// 实测两场：
/// - 887100 金 / 公告补贴 23500 金 / 25 人 → 34544 金（与公告底薪一致）；
/// - 772700 金 / 公告补贴 0 金、公告后追加 38635 金 / 25 人 → 29362 金（公告 30908）。
///
/// 补贴确认只统计「与公告发言人相同的团长」发出的消息：同一场可能有团员复述或
/// 其他团长消息，混入会把到手金额算低。补贴取公告声明值与同团长确认合计的较大值。
fn subsidized_income_per_member(
    records: &[ChatlogRecord],
    announce_sec: i64,
    window_end_sec: i64,
) -> Option<i64> {
    let start_idx = records.partition_point(|r| r.time_sec < announce_sec);
    let end_idx = records.partition_point(|r| r.time_sec <= window_end_sec);
    let window = &records[start_idx..end_idx];
    let announcement = window
        .iter()
        .find(|record| record.time_sec == announce_sec && SALARY_RE.is_match(&record.text))?;
    let distribution = parse_salary_distribution(&announcement.text)?;
    let leader = chat_speaker(&announcement.text);
    let confirmed_subsidy: i64 = window
        .iter()
        .filter(|record| {
            record.identity_verified
                && is_salary_channel(&record.msg_type)
                // 团长是同一个人：只认公告发言人自己发的确认，避免团员复述/他人消息混入
                && leader.is_some()
                && chat_speaker(&record.text) == leader
        })
        .filter_map(|record| {
            let amount = SUBSIDY_CONFIRM_RE.captures(&record.text)?.get(1)?.as_str();
            Some(parse_expense_amount(amount.trim()))
        })
        .sum();
    // 公告里已扣除的补贴 = max(声明值, 同团长确认合计)，超出部分才是公告后追加的
    let extra_subsidy = (confirmed_subsidy - distribution.declared_subsidy).max(0);
    let distributable = distribution
        .available_income
        .unwrap_or(distribution.total_income - distribution.declared_subsidy);
    let expected = (distributable - extra_subsidy) / distribution.headcount;
    if expected > 0 {
        Some(expected)
    } else {
        None
    }
}

/// JCL 参战名单与收入估算分母所需信息。
pub(super) struct JclRoster {
    /// 跨文件去重玩家集合：拍卖购买/分配的角色白名单。换人成员也要计入，
    /// 「老板」可能购买拍品，不能因扣除分母而移出白名单。
    pub players: std::collections::HashSet<String>,
    /// 单份 JCL（一场 BOSS 战）的去重参战人数最大值。
    ///
    /// 一份 JCL 对应一场 BOSS 战，同一场战斗里同队人数不可能超过副本人数
    /// 上限（10 人本 ≤10、25 人本 ≤25），因此该值天然封顶，可直接用作收入
    /// 估算的分母——跨文件去重反而会因中途换人混入离场成员而超编。
    pub max_single_file_players: usize,
    /// 确认的「老板」玩家：同一玩家在 ≥2 份 JCL 中出现「开局前已死或开场
    /// 10 秒内死亡」（type=5 玩家状态行 HP=0）。单一 JCL 命中不成立；估算
    /// 分母须扣除这些人。
    pub confirmed_owners: std::collections::HashSet<String>,
}

/// 从击杀 JCL 文件中提取参战玩家信息（type=4 玩家信息、type=5 玩家状态事件）。
///
/// **调用前提：`jcl_paths` 必须只包含击杀 JCL**（`build_raid_instance` 收集的
/// `success_jcls`，即 `is_kill=true` 的文件；拉托、团灭等未击杀战斗不在此列）。
/// 老板判定只允许在击杀 JCL 上进行：非击杀战斗里「开场即死」可能是团灭重开
/// 时上一场没爬起来的真减员（如 2026-11-04 洛阳之战，大半团员以 HP=0 进战），
/// 证据不可信。若未来新增调用点传入非击杀文件，老板判定会引入误扣。
///
/// JCL 每行按 TAB 分列：
/// - `event_type=4` 玩家信息：`{玩家ID,"名字·服务器",...}`。玩家名含"·服务器"
///   后缀，与聊天频道消息里的名字格式一致；归一化空格后返回。
/// - `event_type=5` 玩家状态：`{玩家ID, bFight, 当前HP, 最大HP, ...}`，在进场、
///   死亡、复活、脱战时触发。`当前HP=0`（且最大HP为真实值）即死亡观测；
///   `{255, ..., 1073741823, 0}` 是未加载哨兵，不算死亡。
///
/// 解析失败或文件不可读的条目静默跳过，`players` 为空表示无法估算。
/// 单份 JCL 的名单解析（参战玩家 type=4、玩家状态 type=5）。
/// 文件不可读时返回 None（聚合时跳过）。
fn analyze_jcl_file_roster(path: &Path) -> Option<JclFileRoster> {
    use std::io::BufRead;
    let gbk = encoding_rs::GBK;
    /// 未加载哨兵的最大 HP 值（0x3FFFFFFF），此时 HP 无意义
    const HP_SENTINEL_MAX: i64 = 1_073_741_823;
    /// 开场判定窗口（秒）：开局前已死或开场 10 秒内死亡视为老板特征
    const EARLY_DEATH_WINDOW_SECS: i64 = 10;

    let file = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::new(file);
    let mut file_players = std::collections::HashSet::new();
    let mut dwid_to_name: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut file_start_sec: Option<i64> = None;
    let mut early_dead_in_file = std::collections::HashSet::new();
    let mut file_hp_zero_players = std::collections::HashSet::new();
    for line in reader.split(b'\n') {
        let Ok(line_bytes) = line else { continue };
        // 按最少 TAB 分列，第 5 列为 event_type、第 6 列为 LUA_DATA
        let mut fields_of_line: Vec<&[u8]> = Vec::with_capacity(6);
        let mut start = 0;
        for (i, &b) in line_bytes.iter().enumerate() {
            if b == b'\t' {
                fields_of_line.push(&line_bytes[start..i]);
                start = i + 1;
                if fields_of_line.len() >= 5 {
                    break;
                }
            }
        }
        if fields_of_line.len() >= 5 {
            fields_of_line.push(&line_bytes[start..]);
        }
        if fields_of_line.len() < 6 {
            continue;
        }
        let event_type = String::from_utf8_lossy(fields_of_line[4]).to_string();
        let ts_sec: i64 = String::from_utf8_lossy(fields_of_line[2])
            .trim()
            .parse()
            .unwrap_or(0);
        if file_start_sec.is_none() && ts_sec > 0 {
            file_start_sec = Some(ts_sec);
        }
        let lua = gbk.decode(fields_of_line[5]).0;
        let inner = lua
            .trim()
            .strip_prefix('{')
            .and_then(|s| s.strip_suffix('}'))
            .unwrap_or(lua.trim());
        let lua_fields: Vec<&str> = inner.split(',').collect();
        match event_type.as_str() {
            // 玩家信息 {玩家ID,"名字·服务器",...}：第 2 个字段为玩家名
            "4" => {
                if let Some(name_field) = lua_fields.get(1) {
                    let name = normalize_role_name(name_field.trim().trim_matches('"'));
                    if !name.is_empty() {
                        dwid_to_name.insert(lua_fields[0].trim().to_string(), name.clone());
                        file_players.insert(name);
                    }
                }
            }
            // 玩家状态 {玩家ID, bFight, 当前HP, 最大HP, ...}
            "5" => {
                if lua_fields.len() < 4 {
                    continue;
                }
                let max_hp: i64 = lua_fields[3].trim().parse().unwrap_or(0);
                if max_hp <= 0 || max_hp == HP_SENTINEL_MAX {
                    // 未加载哨兵或非法值，不作为死亡证据
                    continue;
                }
                let hp: i64 = lua_fields[2].trim().parse().unwrap_or(-1);
                if hp != 0 {
                    continue;
                }
                if let Some(name) = dwid_to_name.get(lua_fields[0].trim()) {
                    // 开局前已死（首条观测即 HP=0）或开场 10 秒内死亡
                    let start = file_start_sec.unwrap_or(ts_sec);
                    if ts_sec - start <= EARLY_DEATH_WINDOW_SECS {
                        early_dead_in_file.insert(name.clone());
                    }
                    file_hp_zero_players.insert(name.clone());
                }
            }
            _ => {}
        }
    }
    // 团灭护栏：HP=0 人数超过在场人数一半的战斗是团灭重开（上一场灭团
    // 还没爬起来就再次进战，大半团员以 HP=0 进战），不是老板躺尸场景，
    // 该文件的早期死亡不作为老板证据。
    let is_mass_casualty =
        !file_players.is_empty() && file_hp_zero_players.len() * 2 > file_players.len();
    let early_dead_owners = if is_mass_casualty {
        Vec::new()
    } else {
        early_dead_in_file.into_iter().collect()
    };
    Some(JclFileRoster {
        players: file_players.into_iter().collect(),
        early_dead_owners,
    })
}

/// 聚合各文件的名单：玩家并集、单文件最大去重人数、跨 ≥2 份文件的老板确认。
fn aggregate_jcl_rosters(files: impl IntoIterator<Item = Option<JclFileRoster>>) -> JclRoster {
    /// 老板确认所需的最少 JCL 文件数（单一文件不成立）
    const OWNER_MIN_FILES: usize = 2;

    let mut roster = JclRoster {
        players: std::collections::HashSet::new(),
        max_single_file_players: 0,
        confirmed_owners: std::collections::HashSet::new(),
    };
    // 玩家名 → 出现早期死亡的 JCL 文件数
    let mut early_dead_file_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for file in files.into_iter().flatten() {
        roster.max_single_file_players = roster.max_single_file_players.max(file.players.len());
        roster.players.extend(file.players);
        for name in file.early_dead_owners {
            *early_dead_file_counts.entry(name).or_insert(0) += 1;
        }
    }
    roster.confirmed_owners = early_dead_file_counts
        .into_iter()
        .filter(|(_, count)| *count >= OWNER_MIN_FILES)
        .map(|(name, _)| name)
        .collect();
    roster
}

#[cfg(test)]
fn extract_jcl_player_names(jcl_paths: &[PathBuf]) -> JclRoster {
    aggregate_jcl_rosters(jcl_paths.iter().map(|p| analyze_jcl_file_roster(p)))
}

/// `extract_jcl_player_names` 的持久缓存版本：逐文件先查 SQLite（按版本化
/// path + mtime 键），未命中才解析并写回；文件未变更的稳态下完全不读 JCL。
/// 同样只应传入击杀 JCL（见上函数的调用前提说明）。
fn extract_jcl_player_names_cached(conn: &Connection, jcl_paths: &[PathBuf]) -> JclRoster {
    aggregate_jcl_rosters(jcl_paths.iter().map(|path| {
        let file_mtime = get_file_mtime(path);
        // 名单缓存与解析缓存同表同键（jcl_cache，版本化 path + mtime）：
        // 行存在且名单列已写入 → 命中；名单列 NULL 或行不存在 → 回源解析。
        let cache_key = jcl_cache_key(path);
        if file_mtime > 0 {
            match get_jcl_cache_roster(conn, &cache_key, file_mtime) {
                Some(Some(cached)) => return Some(cached),
                Some(None) => {
                    // 行已存在（解析路径建立）但名单未解析，只补名单
                    if let Some(roster) = analyze_jcl_file_roster(path) {
                        set_jcl_cache_roster(conn, &cache_key, file_mtime, &roster);
                        return Some(roster);
                    }
                    return None;
                }
                None => {}
            }
        }
        let parsed = analyze_jcl_file_roster(path);
        if file_mtime > 0 {
            if let Some(roster) = &parsed {
                set_jcl_cache_roster(conn, &cache_key, file_mtime, roster);
            }
        }
        parsed
    }))
}

/// 全场拍卖购买总额估算结果。
#[derive(Debug, Clone, Copy, PartialEq)]
struct SalaryEstimate {
    /// 估算的平均每人工资（金，整数除法向下取整）
    average_gold: i64,
    /// 最后一条合格购买消息的时间（秒），用作估算伪候选的展示时间
    last_purchase_sec: Option<i64>,
}

/// 估算分母（分配人数）：优先用 JCL 参战成员去重数——它是真实到场人数，
/// 与拍团结算的「分配人数」语义一致，且不依赖 JCL 文件名是否带
/// 「10人/25人」模式前缀（现代 JCL 文件名如 `武狱黑牢(636)` 是裸名，
/// 旧逻辑据此推断人数会得到 0，导致整条估算链静默断掉）。
/// JCL 解析失败时退回按副本名推断的固定人数；两者都不可用返回 0。
/// 估算分母（参战人数）。取单份 JCL（一场 BOSS 战）的去重参战人数最大值：
/// 同一场战斗里同队人数不可能超过副本人数上限（10 人本 ≤10、25 人本 ≤25），
/// 天然满足封顶要求，也无需按副本配置消歧；全部 JCL 解析失败时退回副本名
/// 推断，两者都不可用返回 0（估算链跳过）。
///
/// `confirmed_owners` 是确认的「老板」人数（同一玩家在 ≥2 份 JCL 中出现
/// 「开局前已死或开场 10 秒内死亡」）：老板躺在门口全程不参战，不参与工资
/// 分配，需从分母中扣除；扣除后为 0 说明名单异常，估算链跳过。
fn estimate_member_count(
    max_single_file_players: usize,
    confirmed_owners: usize,
    raid_display_name: &str,
) -> i64 {
    let base = if max_single_file_players > 0 {
        max_single_file_players as i64
    } else if raid_display_name.contains("10人") {
        10
    } else if raid_display_name.contains("25人") {
        25
    } else {
        0
    };
    (base - confirmed_owners as i64).max(0)
}

/// 用全场拍卖购买记录与拍团追加资金估算副本总收入。
///
/// 规则（与实际拍团结算一致）：
/// - 汇总时间窗内 MSG_ROOM 的 `[买家]花费[金额]购买了[物品]` 消息；
/// - 买家必须是 JCL 中出现的参战角色（防混入其他副本的购买消息）；
/// - 物品必须有对应的团长分配记录 `[分配者]将[物品]以[金额]记录给了[接收者]`，
///   且分配者与接收者都必须是 JCL 参战角色（确保是本场掉落的实际成交）；
/// - 另汇总拍团追加资金 `[X]于 <副本> 向团队里追加了[金额]`（系统播报，
///   金额直接进团池）：追加者可能是场外老板，不要求在 JCL 参战名单内，
///   仅以 identity_verified 与时间窗约束；
/// - 金额支持金砖格式（如"27金砖600金"=270600金）；
/// - 追加公告的副本名必须与当前实例匹配（见 `append_raid_matches`）：
///   相邻实例的聊天窗口可能重叠（前一副本 chatlog_end = 最后 JCL + 2h，
///   可能盖住下一副本进本前的追加播报），名称校验防止串场。
///
/// 返回总收入（购买合计 + 追加合计，金）与最后一条合格进账的时间。时间窗
/// 结束点由调用方传入（最后一个 JCL 之后的底薪播报时间，无底薪时为
/// chatlog_end）。
fn estimate_raid_income_from_purchases(
    records: &[ChatlogRecord],
    start_time_ms: i64,
    end_time_ms: i64,
    jcl_players: &std::collections::HashSet<String>,
    raid_full_name: &str,
    raid_family_name: &str,
) -> (i64, Option<i64>) {
    let start_sec = start_time_ms / 1000;
    let end_sec = end_time_ms / 1000;
    let start_idx = records.partition_point(|r| r.time_sec < start_sec);
    let end_idx = records.partition_point(|r| r.time_sec <= end_sec);
    let relevant = &records[start_idx..end_idx];

    // 第一遍：收集合格分配记录的物品名（分配者与接收者都是 JCL 参战角色）
    let mut allocated_items: std::collections::HashSet<String> = std::collections::HashSet::new();
    for record in relevant {
        if record.msg_type != "MSG_ROOM" || !record.identity_verified {
            continue;
        }
        if let Some(caps) = ALLOCATE_TO_RE.captures(&record.text) {
            let allocater = normalize_role_name(&caps[1]);
            let receiver = normalize_role_name(&caps[4]);
            if jcl_players.contains(&allocater) && jcl_players.contains(&receiver) {
                allocated_items.insert(caps[2].to_string());
            }
        }
    }

    // 第二遍：累加合格购买金额（买家是 JCL 角色，物品有对应分配记录）
    let mut total_income_gold: i64 = 0;
    let mut last_purchase_sec: Option<i64> = None;
    for record in relevant {
        if record.msg_type != "MSG_ROOM" || !record.identity_verified {
            continue;
        }
        let Some(caps) = EXPENSE_MSG_RE.captures(&record.text) else {
            continue;
        };
        let buyer = normalize_role_name(&caps[1]);
        if !jcl_players.contains(&buyer) {
            continue;
        }
        if !allocated_items.contains(caps[3].trim_matches('"')) {
            continue;
        }
        total_income_gold += parse_expense_amount(&caps[2]);
        last_purchase_sec = Some(record.time_sec);
    }

    // 第三遍：累加拍团追加资金。追加者是拍团系统播报的进账方（可能是场外
    // 老板），不要求在 JCL 参战名单内；与购买汇总共用 identity_verified +
    // 时间窗约束。追加同样进团池参与工资分配，计入总收入并更新最后进账时间。
    // 追加公告自带副本名（`于 25人英雄洛阳之战 向团队里追加了[...]`），名称
    // 与当前实例不一致的不计入——相邻实例的聊天窗口可能重叠（前一副本
    // chatlog_end = 最后 JCL + 2h，可能盖住下一副本进本前的追加），名称校验
    // 防止把下一副本的进本前追加算进前一副本。
    for record in relevant {
        if record.msg_type != "MSG_ROOM" || !record.identity_verified {
            continue;
        }
        if let Some(caps) = APPEND_GOLD_RE.captures(&record.text) {
            if !append_raid_matches(&record.text, raid_full_name, raid_family_name) {
                continue;
            }
            total_income_gold += parse_expense_amount(&caps[1]);
            last_purchase_sec = Some(record.time_sec);
        }
    }
    (total_income_gold, last_purchase_sec)
}

/// chatlog 窗口尾部余量（毫秒）：副本战斗结束（JCL 的 fight_end_ms）之后无拍卖
/// 活动时的兜底窗长。底薪与结算播报通常在副本结束后 30-60 分钟内发送，45 分钟
/// 覆盖绝大多数场次；有叫价/分配活动的场由 `resolve_auction_extended_end_ms`
/// 按实际活动动态延长。
const CHATLOG_TAIL_WINDOW_MS: i64 = 45 * 60 * 1000;
/// 叫价延迟窗（毫秒）：末次合格叫价之后出现分配/购买 → 窗口延长到其后 30 分钟。
const BID_ALLOC_TAIL_WINDOW_MS: i64 = 30 * 60 * 1000;
/// 叫价延迟硬上限（毫秒）：末次合格叫价之后始终等不到分配/购买时的封顶。
/// 与实例聚类的 >2h 间隔同口径——中间不存在下一副本的消息，不会串场。
const BID_ALLOC_HARD_CAP_MS: i64 = 2 * 60 * 60 * 1000;

/// 进本前追加资金回溯窗口（秒）。拍团惯例先拍黑本/赞助再进本，追加公告
/// 出现在首场战斗（first_gold_time）之前几分钟内；10 分钟足够覆盖，
/// 窗口过大会把更早时段其他团/其他副本的追加误挂到本副本。
const PRE_RAID_APPEND_LOOKBACK_SECS: i64 = 10 * 60;

/// 按拍卖叫价动态延长 chatlog 窗口上界。
///
/// 基础上界（max(last_jcl, end_time) + 45 分钟）只覆盖无拍卖尾场的副本；拍团在副本结束后
/// 仍会继续拍卖，玄晶/大件叫价可能僵持数分钟甚至更久，叫价之后还有分配与
/// 底薪结算。规则（用户裁决）：
/// - 只统计**叫价者是 JCL 参战成员**的叫价播报（BID_RE，MSG_ROOM 或 MSG_WHISPER）——
///   聊天记录简略模式下房间频道可能只剩占位符，叫价播报会落在密语频道；场外转发、
///   闲聊不触发延迟；
/// - 末次合格叫价之后已出现物品分配或购买（MSG_ITEM「分配给」、MSG_ROOM
///   「记录给了」或「花费[..]购买了[..]」）→ 上界 = max(基础, 末次分配/购买 + 30 分钟)；
/// - 末次合格叫价之后始终没有分配/购买（分配播报缺失或流拍僵持）→
///   上界顶到 hard_cap，等价于按 30 分钟持续延迟直到分配出现；
/// - 所有叫价（不限玄晶）都触发延迟。
///
/// `hard_cap_ms` 由调用方传入 min(下一份 JCL − 1s, max(last_jcl, end_time) + 2h)，
/// 无下一份时为 max(last_jcl, end_time) + 2h。聚类保证相邻实例间隔 > 2h，硬上限
/// 不会吞进下一副本消息。
/// 副本仍在进行中（上界 = now）的实例不调用本函数：now 天然覆盖后续分配。
///
/// 调用前提：调用方先用「扫描范围内存在 MSG_ROOM/MSG_WHISPER 叫价消息」预判，
/// 仅在有叫价时才构造 `jcl_players`（extract_jcl_player_names 读 JCL 文件有 IO 开销）。
/// 返回值单位毫秒，且不小于 base_end_ms、不超过 hard_cap_ms。
fn resolve_auction_extended_end_ms(
    records: &[ChatlogRecord],
    chatlog_start_ms: i64,
    base_end_ms: i64,
    hard_cap_ms: i64,
    jcl_players: &std::collections::HashSet<String>,
) -> i64 {
    let start_sec = chatlog_start_ms / 1000;
    let hard_cap_sec = hard_cap_ms / 1000;
    let lo = records.partition_point(|r| r.time_sec < start_sec);
    let hi = records.partition_point(|r| r.time_sec <= hard_cap_sec);
    let mut last_bid_sec: Option<i64> = None;
    let mut last_alloc_sec: Option<i64> = None;
    for r in &records[lo..hi.max(lo)] {
        if r.msg_type == "MSG_ROOM" || r.msg_type == "MSG_WHISPER" {
            if let Some(caps) = BID_RE.captures(&r.text) {
                let bidder = caps[1].trim();
                // 叫价者必须是 JCL 参战成员：先按全名精确匹配，再按叫价人自己的
                // 服务器后缀对齐（兼容 JCL 裸名 vs 播报全名的写法差异）。
                let bidder_server = bidder
                    .split_once('·')
                    .map(|(_, server)| server)
                    .unwrap_or("");
                let is_jcl_member = jcl_players.contains(bidder)
                    || jcl_players.iter().any(|p| {
                        strip_matching_server_suffix(p, bidder_server)
                            == strip_matching_server_suffix(bidder, bidder_server)
                    });
                if is_jcl_member && last_bid_sec.is_none_or(|t| r.time_sec >= t) {
                    last_bid_sec = Some(r.time_sec);
                }
            }
        }
        if r.msg_type == "MSG_ROOM" {
            if EXPENSE_MSG_RE.is_match(&r.text) || r.text.contains("记录给了") {
                last_alloc_sec = Some(r.time_sec);
            }
        } else if r.msg_type == "MSG_ITEM" && r.text.contains("分配给") {
            last_alloc_sec = Some(r.time_sec);
        }
    }
    let Some(bid_sec) = last_bid_sec else {
        return base_end_ms;
    };
    let extended_sec = match last_alloc_sec.filter(|t| *t >= bid_sec) {
        Some(alloc_sec) => (alloc_sec + BID_ALLOC_TAIL_WINDOW_MS / 1000)
            .max(base_end_ms / 1000)
            .min(hard_cap_sec),
        // 叫价之后始终没有分配：顶到硬上限持续等待分配出现
        None => hard_cap_sec,
    };
    extended_sec * 1000
}

/// 判断追加公告里的副本名是否属于当前实例。
///
/// 公告副本名由拍团系统生成，带完整人数/难度前缀（`25人英雄洛阳之战`）；
/// JCL 显示名匹配配置后也是完整名（`{人数}人{难度}{名}`）。匹配规则：
/// - 公告名与实例全名一方以另一方结尾（含完全相等）→ 匹配；
/// - 公告名以副本基础名（剥掉人数/难度前缀的 family 名）结尾 → 匹配，
///   兼容裸名 JCL 被 match_raid_name 匹配到其他难度配置的情况；
/// - 公告文本里没有副本名（格式异常）→ 放行，不因解析失败漏掉真实进账。
fn append_raid_matches(text: &str, raid_full_name: &str, raid_family_name: &str) -> bool {
    let Some(caps) = APPEND_RAID_RE.captures(text) else {
        return true;
    };
    let append_raid = caps[1].trim();
    append_raid == raid_full_name
        || append_raid.ends_with(raid_full_name)
        || raid_full_name.ends_with(append_raid)
        || append_raid.ends_with(raid_family_name)
}

/// 汇总「进本前追加」：追加公告出现在首场 JCL 之前（拍黑本/开团前赞助），
/// 落在估算窗 [chatlog_start, …] 之外会被漏掉。回溯窗口为
/// `[lookback_start_sec, chatlog_start)`，公告自带的副本名与当前实例
/// 匹配（`append_raid_matches`）才计入；追加者不要求在 JCL 参战名单内
/// （追加往往是场外老板）。
///
/// `lookback_start_sec` 由调用方传入 `max(chatlog_start - 10分钟, 前一实例
/// last_jcl + 2h)`：下界不早于前一实例的估算窗上界，避免同一条追加同时
/// 落进前一副本的窗内汇总与本副本的进本前回溯而被重复计入。
fn estimate_pre_raid_appends(
    records: &[ChatlogRecord],
    chatlog_start_ms: i64,
    lookback_start_sec: i64,
    raid_full_name: &str,
    raid_family_name: &str,
) -> i64 {
    let end_sec = chatlog_start_ms / 1000;
    let start_sec = lookback_start_sec.min(end_sec);
    let start_idx = records.partition_point(|r| r.time_sec < start_sec);
    let end_idx = records.partition_point(|r| r.time_sec < end_sec);
    let mut total = 0i64;
    for record in &records[start_idx..end_idx] {
        if record.msg_type != "MSG_ROOM" || !record.identity_verified {
            continue;
        }
        if !APPEND_GOLD_RE.is_match(&record.text) {
            continue;
        }
        if append_raid_matches(&record.text, raid_full_name, raid_family_name) {
            if let Some(caps) = APPEND_GOLD_RE.captures(&record.text) {
                total += parse_expense_amount(&caps[1]);
            }
        }
    }
    total
}

/// 按工资阈值过滤收入候选并完成收入判定。
///
/// 阈值来源：有底薪公告时用公告值（公告本身就是 总收入÷人数 的结果）；
/// 无公告时用购买汇总估算的平均工资。明显小于阈值的战后候选（拍卖分成、
/// 零钱拾取）不是工资，直接排除；唯一例外是按补贴公告推算出的实际到手额
/// （见 `subsidized_income_per_member`），它会小于公告底薪但确实是工资：
/// - 过滤后恰好剩一条整金候选 → 走单候选自动入账；
/// - 无底薪且战后没有任何整金候选（工资以带零头方式到账、或聊天记录缺失）→
///   收入预填拍卖估算工资并注入 `salary-estimate-` 伪候选强制核对
///   （推算值不能静默入账）。
///
/// 返回 (过滤后候选, 收入判定)。
fn filter_and_resolve_income(
    income_candidates: &[IncomeCandidate],
    last_jcl_sec: i64,
    base_salary: Option<i64>,
    salary_announce_sec: Option<i64>,
    salary_estimate: Option<SalaryEstimate>,
    subsidized_salary: Option<i64>,
) -> (Vec<IncomeCandidate>, IncomeResolution) {
    let threshold = base_salary.or_else(|| salary_estimate.map(|estimate| estimate.average_gold));
    let filtered: Vec<IncomeCandidate> = match threshold {
        Some(threshold) => income_candidates
            .iter()
            .filter(|candidate| {
                candidate.gold >= threshold || Some(candidate.gold) == subsidized_salary
            })
            .cloned()
            .collect(),
        None => income_candidates.to_vec(),
    };
    let mut resolution = resolve_income_amount(
        &filtered,
        last_jcl_sec,
        base_salary,
        salary_announce_sec,
        subsidized_salary,
    );

    let filtered_post_jcl_count = filtered
        .iter()
        .filter(|candidate| candidate.time_sec > last_jcl_sec)
        .count();
    if base_salary.is_none() && filtered_post_jcl_count == 0 {
        if let Some(estimate) = salary_estimate {
            log::info!(
                "[DropScanner] 战后没有整金收入候选，收入预填拍卖估算值 {} 金待核对",
                estimate.average_gold
            );
            let anchor_sec = estimate.last_purchase_sec.unwrap_or(last_jcl_sec);
            resolution = IncomeResolution {
                total_gold: estimate.average_gold,
                income_matched: false,
                income_review_required: true,
                income_time_sec: None,
                salary_fallback_candidate: Some(IncomeCandidate {
                    id: format!("salary-estimate-{}", anchor_sec),
                    time_sec: anchor_sec,
                    gold: estimate.average_gold,
                    silver: 0,
                    copper: 0,
                    amount_copper: estimate.average_gold * 10_000,
                }),
            };
        }
    }
    (filtered, resolution)
}

/// chatlog 文件的元数据：每个文件只打开一次，读取时间范围与角色 UID。
///
/// 早前每个副本实例都会重新枚举并打开全部 chatlog 文件查询 `ChatInfo`，
/// 在 41 个文件 × 数十个候选首领的场景下会累积成数十秒的开库成本。
/// 这里把「文件 → 时间范围 / UID」在账号级构建一次，供预加载、补漏与结算复用。
#[derive(Clone, Debug)]
pub(super) struct ChatlogMeta {
    pub path: PathBuf,
    /// (min_time, max_time) 秒级；None 表示无法读取，调用方应保守保留
    pub time_range: Option<(i64, i64)>,
    /// ChatInfo.user_global_id 归一化后的角色 UID；None 表示未标识
    pub uid: Option<String>,
}

impl ChatlogMeta {
    /// 判断该文件是否可能包含 [start_ms, end_ms] 的记录（毫秒入参）。
    fn covers_range(&self, start_ms: i64, end_ms: i64) -> bool {
        let start_sec = start_ms / 1000;
        let end_sec = end_ms / 1000;
        match self.time_range {
            Some((min_time, max_time)) => {
                let effective_max = if max_time == 0 { i64::MAX } else { max_time };
                min_time <= end_sec && effective_max >= start_sec
            }
            None => true, // 无法读取 ChatInfo 时保守保留
        }
    }

    /// 该文件是否属于指定角色；文件未标识 UID 时返回 false（与结算语义一致）。
    fn matches_uid(&self, expected_uid: &str) -> bool {
        !expected_uid.is_empty() && self.uid.as_deref() == Some(expected_uid)
    }
}

/// 一次性扫描账号目录下的全部 chatlog 文件，构建元数据列表。
///
/// 每个文件只建立一次连接，同时读取 min_time / max_time / user_global_id，
/// 相比逐项重复开库可以减少约 2/3 的连接开销。
pub(super) fn build_chatlog_meta(chatlog_files: &[PathBuf]) -> Vec<ChatlogMeta> {
    let mut metas = Vec::with_capacity(chatlog_files.len());
    for path in chatlog_files {
        let Ok(conn) =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        else {
            log::debug!(
                "[DropScanner] chatlog 元数据读取跳过（无法打开）: {}",
                path.display()
            );
            metas.push(ChatlogMeta {
                path: path.clone(),
                time_range: None,
                uid: None,
            });
            continue;
        };
        let read_info = |key: &str| -> Option<String> {
            conn.query_row(
                "SELECT value FROM ChatInfo WHERE key = ?1",
                params![key],
                |row| row.get::<_, String>(0),
            )
            .ok()
        };
        let min_time = read_info("min_time").and_then(|v| v.parse::<i64>().ok());
        let max_time = read_info("max_time").and_then(|v| v.parse::<i64>().ok());
        let uid = read_info("user_global_id")
            .as_deref()
            .and_then(normalize_chatlog_user_global_id);
        let time_range = match (min_time, max_time) {
            (Some(min_time), Some(max_time)) => Some((min_time, max_time)),
            _ => None,
        };
        metas.push(ChatlogMeta {
            path: path.clone(),
            time_range,
            uid,
        });
    }
    metas
}

/// 扫描账号目录下所有 chatlog 数据库文件
pub(super) fn find_chatlog_files(account_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let chat_log_dir = account_dir.join("userdata").join("chat_log");

    if !chat_log_dir.exists() {
        return Ok(Vec::new());
    }

    let mut files = Vec::new();
    let entries = std::fs::read_dir(&chat_log_dir)
        .map_err(|e| format!("读取 chat_log 目录失败: {} - {}", chat_log_dir.display(), e))?;

    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            if name.starts_with("chatlog_") && name.ends_with(".v2.db") {
                files.push(path);
            }
        }
    }

    Ok(files)
}

/// 从 chatlog 数据库提取角色 ID（user_global_id）
///
/// 注意：当前未使用，role_id 改为通过 info.jx3dat + roles 表查询获取 UUID。
/// 保留此函数以备未来调试或交叉验证使用。
#[allow(dead_code)]
fn extract_role_id_from_chatlog(chatlog_path: &PathBuf) -> Result<Option<String>, String> {
    if !chatlog_path.exists() {
        return Ok(None);
    }

    let conn =
        Connection::open(chatlog_path).map_err(|e| format!("打开 chatlog 数据库失败: {}", e))?;

    let result: Result<Option<String>, rusqlite::Error> = conn.query_row(
        "SELECT value FROM ChatInfo WHERE key = 'user_global_id'",
        [],
        |row| row.get(0),
    );

    match result {
        Ok(value) => Ok(value),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(format!("查询 user_global_id 失败: {}", e)),
    }
}

/// 计算 CD 窗口起止时间（毫秒时间戳）
///
/// 25人本：周一 07:00 ~ 下周一 07:00（周 CD）
/// 10人本：周一 07:00 ~ 周五 07:00 或 周五 07:00 ~ 下周一 07:00（半月 CD）
///
/// 用于检查同一 CD 窗口内是否已存在手工记录，避免重复创建 pending。
/// 茗伊进度补齐（progress.rs）复用同一窗口口径。
pub(crate) fn calculate_cd_window(record_time_ms: i64, is_ten_person: bool) -> (i64, i64) {
    use chrono::{Datelike, Local, TimeZone, Timelike};

    let dt = match Local.timestamp_millis_opt(record_time_ms).single() {
        Some(d) => d,
        None => return (0, i64::MAX),
    };

    let day = dt.weekday().num_days_from_monday() as i64; // 0=Mon, 6=Sun
    let hour = dt.hour() as i64;

    // 计算到"本周一 07:00"需要回退的天数
    // 周一 07:00 前（hour < 7）回退到上周一
    let days_to_monday = if day == 0 && hour < 7 { 7 } else { day };

    let monday_date = dt.date_naive() - chrono::Duration::days(days_to_monday);
    let monday_07 = monday_date.and_hms_opt(7, 0, 0).unwrap();
    let monday_07_local = Local.from_local_datetime(&monday_07).unwrap();
    let window_start = monday_07_local.timestamp_millis();

    let next_monday_date = monday_date + chrono::Duration::days(7);
    let next_monday_07 = next_monday_date.and_hms_opt(7, 0, 0).unwrap();
    let next_monday_07_local = Local.from_local_datetime(&next_monday_07).unwrap();
    let next_monday_ms = next_monday_07_local.timestamp_millis();

    if is_ten_person {
        let friday_date = monday_date + chrono::Duration::days(4);
        let friday_07 = friday_date.and_hms_opt(7, 0, 0).unwrap();
        let friday_07_local = Local.from_local_datetime(&friday_07).unwrap();
        let friday_ms = friday_07_local.timestamp_millis();

        if record_time_ms >= window_start && record_time_ms < friday_ms {
            // 上半周：周一 07:00 ~ 周五 07:00
            (window_start, friday_ms)
        } else {
            // 下半周：周五 07:00 ~ 下周一 07:00
            (friday_ms, next_monday_ms)
        }
    } else {
        // 25人本：周一 07:00 ~ 下周一 07:00
        (window_start, next_monday_ms)
    }
}

/// 角色在线判断阈值：chatlog 最新 mtime 在此窗口内视为在线（毫秒）
const ROLE_ONLINE_THRESHOLD_MS: i64 = 5 * 60 * 1000; // 5 分钟
/// 无 BOSS 配置副本的「场次静默」阈值：最后一条 JCL 距今超过此值，视为该场次已结束（毫秒）。
/// 无 BOSS 配置时无法用「首领全清」判定完成，只能靠 JCL 长时间无新增收尾；
/// 30 分钟足以覆盖首领之间的讲解/休息，远小于 6 小时兜底
const RAID_INACTIVE_THRESHOLD_MS: i64 = 30 * 60 * 1000; // 30 分钟
/// 副本"过期"阈值：副本最后一个 JCL 距今超过此值，视为已完成（毫秒）
/// 6 小时足以覆盖绝大多数副本时长（含多次拉托），超过此时间说明副本早已结束
const RAID_STALE_THRESHOLD_MS: i64 = 6 * 60 * 60 * 1000; // 6 小时

/// 手工记录对某个副本的覆盖情况，粒度到 BOSS。
///
/// 历史实现是「整副本粒度」：同一角色同一副本同一 CD 周期只要已有 confirmed 手工记录，
/// 就认为整个副本已被覆盖。实测 25 人英雄洛阳之战踩到这个坑：两条手工记录分别只确认了
/// 前三号和四号首领，都没有史朝义；整副本被判覆盖后，史朝义的伤害补漏与结算奖励补强
/// 从头就不会启动，于是它永远识别不出来。
///
/// 现在只有「这个首领本身被某条手工记录确认过」才跳过它。
///
/// `bossNames` 为空的记录表示「打了但没通关，只发了工资/底薪」，**不代表任何
/// 首领被确认**；配置里找不到的 `bossIds` 同样无法证明首领被击杀。这两种情况
/// 都不产生覆盖，否则会把后续真正的击杀永久挡住。
#[derive(Debug, Default, Clone)]
pub(super) struct RaidBossCoverage {
    /// 已被手工记录确认击杀的 BOSS 显示名
    bosses: HashSet<String>,
}

impl RaidBossCoverage {
    /// 该首领是否已被手工记录确认（`boss_name` 为 JCL 里的 BOSS 显示名）
    pub(super) fn covers(&self, boss_name: &str) -> bool {
        self.bosses.contains(boss_name)
    }
}

/// 查同 CD 窗口内该账号+角色的 confirmed 手工记录，解析 data JSON 的
/// bossNames（或可换算的 bossIds）汇总为已确认首领并集。
///
/// `raid_full_name` 是 `match_raid_name` 得到的完整副本名（如 "10人普通洛阳之战"），
/// 与手工记录 `data.raidName` 同一格式；`role_filter` 为空串时不按角色过滤。
fn manual_record_boss_coverage(
    conn: &Connection,
    account_id: &str,
    raid_full_name: &str,
    raid_bosses: &[(String, String)],
    record_time_ms: i64,
    role_filter: &str,
) -> RaidBossCoverage {
    let mut coverage = RaidBossCoverage::default();
    let is_ten_person = raid_full_name.contains("10人");
    let (window_start, window_end) = calculate_cd_window(record_time_ms, is_ten_person);
    let Ok(mut stmt) = conn.prepare(
        "SELECT data FROM records
         WHERE account_id = ?1
           AND record_date >= ?2
           AND record_date < ?3
           AND status = 'confirmed'
           AND (?4 = '' OR role_id = ?4)",
    ) else {
        return coverage;
    };
    let Ok(rows) = stmt.query_map(
        params![account_id, window_start, window_end, role_filter],
        |row| row.get::<_, String>(0),
    ) else {
        return coverage;
    };
    for row in rows.flatten() {
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&row) else {
            continue;
        };
        if json["raidName"].as_str() != Some(raid_full_name) {
            continue;
        }
        let mut names: Vec<String> = json["bossNames"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str())
                    .map(|name| name.to_string())
                    .collect()
            })
            .unwrap_or_default();
        if names.is_empty() {
            // 老记录只存了配置 BOSS id（如 "luoyangzhizhan_5"），按本副本配置换算成显示名。
            let ids: Vec<String> = json["bossIds"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str())
                        .map(|id| id.to_string())
                        .collect()
                })
                .unwrap_or_default();
            for id in &ids {
                // 配置里没有这个 id：无法定位具体首领，不能据此宣称首领已确认。
                if let Some((_, name)) = raid_bosses.iter().find(|(boss_id, _)| boss_id == id) {
                    names.push(name.clone());
                }
            }
        }
        // 没有 bossNames 也没有可换算的 bossIds（例如「打了没过但发了工资」的记录），
        // 不产生任何覆盖；只有明确确认过的首领才计入。
        coverage.bosses.extend(names);
    }
    coverage
}

/// 预判本轮每个副本已被手工记录确认到哪些 BOSS。
///
/// 返回「完整副本名 → 覆盖情况」。调用方据此按 BOSS 粒度跳过伤害补漏，
/// 避免做完全部重读后才发现结果会被 CD 检查丢弃；同时保证「只确认了部分首领」
/// 的副本里，没被确认的首领仍然会被补。结算补强不参考该预判，始终执行。
///
/// 判定刻意保守，只有同时满足以下条件才参与预判：
/// 1. 该副本本轮的**所有** JCL 落在同一个 CD 窗口内（跨窗口即放弃预判）；
/// 2. 该窗口内已存在同角色的 confirmed 手工记录。
///
/// 第 1 条是为了与 `upsert_raid_drop_record` 的窗口基准对齐：那边用
/// `instance.start_time`（本组最早 JCL）计算窗口，若本轮 JCL 跨了 CD 边界，
/// 用任意单个 JCL 时间推出的窗口可能与写入时不同，此时宁可放弃优化。
///
/// anchors 的值为 (最早 JCL 时间, 最晚 JCL 时间, 配置 BOSS 列表)。
type RaidCoverageAnchor = (i64, i64, Vec<(String, String)>);

fn covered_raid_bosses(
    conn: &Connection,
    account_id: &str,
    jcl_files: &[JclFileInfo],
    raids: &[RaidEntry],
    role_filter: &str,
) -> HashMap<String, RaidBossCoverage> {
    // 副本名 → (最早 JCL 时间, 最晚 JCL 时间, 配置 BOSS 列表)
    let mut anchors: HashMap<String, RaidCoverageAnchor> = HashMap::new();
    for jcl in jcl_files {
        let Some(raid) = match_raid_name(&jcl.raid_display_name, raids) else {
            continue;
        };
        anchors
            .entry(raid.raid_id.clone())
            .and_modify(|(min_ts, max_ts, _)| {
                *min_ts = (*min_ts).min(jcl.timestamp);
                *max_ts = (*max_ts).max(jcl.timestamp);
            })
            .or_insert((jcl.timestamp, jcl.timestamp, raid.bosses.clone()));
    }

    let mut covered: HashMap<String, RaidBossCoverage> = HashMap::new();
    for (raid_full_name, (min_ts, max_ts, raid_bosses)) in anchors {
        let is_ten_person = raid_full_name.contains("10人");
        let (min_window, _) = calculate_cd_window(min_ts, is_ten_person);
        let (max_window, _) = calculate_cd_window(max_ts, is_ten_person);
        // 本轮 JCL 跨了 CD 边界：写入时的窗口基准与这里不一致，放弃优化。
        if min_window != max_window {
            continue;
        }
        let coverage = manual_record_boss_coverage(
            conn,
            account_id,
            &raid_full_name,
            &raid_bosses,
            min_ts,
            role_filter,
        );
        if !coverage.bosses.is_empty() {
            covered.insert(raid_full_name, coverage);
        }
    }
    covered
}

/// 判断角色是否在线（基于 chatlog 最新 mtime）
///
/// 用户要求：不能用 combat_logs mtime（挂机不打本时无新 JCL），
/// 改用 chatlog 最新记录时间。若 chatlog 文件 mtime 在最近 5 分钟内，
/// 视为角色仍在线（持续接收聊天消息）；否则视为离线。
///
/// 注意：传入的 `jx3_running` 仅作为辅助判断，主信号是 chatlog mtime。
/// 即使 JX3 进程在运行，若 chatlog 长时间无更新，也认为角色已离线（如切换角色、断线挂机）。
fn is_role_online(account_dir: &Path, jx3_running: bool) -> bool {
    if !jx3_running {
        return false;
    }

    let chat_log_dir = account_dir.join("userdata").join("chat_log");
    if !chat_log_dir.exists() {
        return false;
    }

    // 取 chat_log 目录 mtime 与目录内最新 chatlog_*.v2.db 文件 mtime 的较大值
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let threshold = now_ms - ROLE_ONLINE_THRESHOLD_MS;

    let dir_mtime_ms = std::fs::metadata(&chat_log_dir)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    if dir_mtime_ms >= threshold {
        return true;
    }

    // 目录 mtime 不够新，再检查最新 chatlog 文件 mtime
    let latest_file_mtime_ms = std::fs::read_dir(&chat_log_dir)
        .ok()
        .and_then(|entries| {
            let mut latest: i64 = 0;
            for entry in entries.flatten() {
                let path = entry.path();
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    if !name.starts_with("chatlog_") || !name.ends_with(".v2.db") {
                        continue;
                    }
                } else {
                    continue;
                }
                if let Ok(m) = std::fs::metadata(&path).and_then(|m| m.modified()) {
                    if let Ok(d) = m.duration_since(UNIX_EPOCH) {
                        let ms = d.as_millis() as i64;
                        if ms > latest {
                            latest = ms;
                        }
                    }
                }
            }
            if latest > 0 {
                Some(latest)
            } else {
                None
            }
        })
        .unwrap_or(0);

    latest_file_mtime_ms >= threshold
}

/// 判断副本实例是否已完成扫描
///
/// 完成条件（满足任一即视为完成，记录可转为 pending 供用户确认）：
/// 1. 配置中的 BOSS 全部击杀：bosses_killed 中属于 raid_bosses 配置的 BOSS 数量 >= raid_bosses.len()
///    （只统计配置内的 BOSS，避免把"墨家机侍""狼牙士兵"等非配置 BOSS 的 JCL 计入）
/// 2. 出现底薪结算消息：has_salary = true（聊天记录中检测到"每人底薪：XXX金"）
/// 3. 收入命中 + 存在掉落分配：income_matched = true 且 has_drops = true
///    （无底薪副本已匹配到最后一个 JCL 后的第一条工资收入且已有掉落分配，
///    说明拍卖与结算完成，无需等待进程退出、角色离线或 6 小时兜底）
/// 4. 无 BOSS 配置副本的 JCL 静默兜底：raid_bosses 为空且最后一条 JCL 距今超过
///    RAID_INACTIVE_THRESHOLD_MS（30 分钟）。无配置时条件 1 永远不成立，角色又可能
///    仍在城里做日常/客户端一直开着，副本打完后再无任何信号，记录会长期停在 scanning
/// 5. JX3 进程退出：jx3_running = false
/// 6. 角色离线：role_online = false（以活跃检测的 per-role 状态为准，
///    角色切走/退出后 Active 会降为 Recent，此时即视为离线）
/// 7. 副本已切换：has_next_jcl = true（存在比当前实例 last_jcl_time 更晚的 JCL 时间戳，
///    说明用户已切换到其他副本，当前副本必然已结束。与 chatlog_end 截断逻辑保持一致）
/// 8. 时间兜底：副本最后一个 JCL 距今超过 RAID_STALE_THRESHOLD_MS（6 小时），
///    无论进程/角色状态如何均视为已完成。避免历史副本因当前 JX3 运行而被误判为"进行中"。
///
/// 由于通关判定改为基于 JCL 的运行时实体证据（参战加终局死亡或专属宝箱），
/// 不再依赖 chatlog 10金，所有条件均可可靠检查。
#[allow(clippy::too_many_arguments)]
fn is_raid_complete(
    instance: &RaidInstance,
    raid_bosses: &[(String, String)],
    has_salary: bool,
    jx3_running: bool,
    role_online: bool,
    has_next_jcl: bool,
    income_matched: bool,
    has_drops: bool,
) -> bool {
    // 条件 1：配置中的 BOSS 全部击杀
    // 只统计 bosses_killed 中属于 raid_bosses 配置列表的 BOSS，避免非配置 BOSS（如小怪、特殊 NPC）
    // 的击杀 JCL 被误计入，导致 boss_kill_count 虚高误判副本完成。
    // 必须按「不同的首领」去重：同一个首领重复击杀（复活再打、分段重进）会产生多条
    // 同名击杀记录，按条数累加会让只清了 3 个首领的副本凑够 5 条而误判全通。
    if !raid_bosses.is_empty() {
        let killed_configured: std::collections::HashSet<&str> = instance
            .bosses_killed
            .iter()
            .filter(|name| raid_bosses.iter().any(|(_, boss_name)| boss_name == *name))
            .map(|name| name.as_str())
            .collect();
        let all_configured_killed = raid_bosses
            .iter()
            .all(|(_, boss_name)| killed_configured.contains(boss_name.as_str()));
        if all_configured_killed {
            return true;
        }
        log::debug!(
            "[DropScanner] 首领未全清: 副本 '{}' 已击杀 {}/{} 个首领（{:?}），不按全通计算",
            instance.raid_display_name,
            killed_configured.len(),
            raid_bosses.len(),
            instance.bosses_killed
        );
    }
    // 条件 2：出现底薪结算消息
    if has_salary {
        return true;
    }
    // 条件 3：收入命中 + 存在掉落分配（无底薪副本的结算完成信号）
    // 无底薪副本没有底薪消息、也常因 BOSS 未全清而不满足条件 1；当已匹配到最后一条
    // JCL 后的工资收入且已有掉落分配时，拍卖与结算均已完成，无需再等进程退出或 6 小时兜底。
    if income_matched && has_drops {
        log::info!(
            "[DropScanner] 收入命中+有分配: 副本 '{}' 已匹配收入且存在掉落分配，判定已完成",
            instance.raid_display_name
        );
        return true;
    }
    // 条件 4：无 BOSS 配置副本的 JCL 静默兜底
    // 无配置副本走不到条件 1：即使 JCL 已证明全部首领都被击杀，也没有可对比的配置
    // 首领列表。此时角色若仍在线（在城里做日常）或客户端一直开着，记录就会一直停在
    // scanning。最后一条 JCL 已静默 30 分钟即视为该场次结束。
    if raid_bosses.is_empty() && instance.last_jcl_time > 0 {
        let now_ms = chrono::Local::now().timestamp_millis();
        let elapsed = now_ms - instance.last_jcl_time;
        if elapsed > RAID_INACTIVE_THRESHOLD_MS {
            log::info!(
                "[DropScanner] 无 BOSS 配置副本静默兜底: 副本 '{}' 最后JCL距今 {}ms > 阈值 {}ms，判定已完成",
                instance.raid_display_name,
                elapsed,
                RAID_INACTIVE_THRESHOLD_MS
            );
            return true;
        }
    }
    // 条件 5：JX3 进程退出
    if !jx3_running {
        return true;
    }
    // 条件 6：角色离线
    if !role_online {
        return true;
    }
    // 条件 7：副本已切换 — 存在比当前实例 last_jcl_time 更晚的 JCL 时间戳
    // 说明用户已经切换到其他副本（或开始新副本），当前副本必然已结束。
    // 与 chatlog_end 截断逻辑保持一致：next_jcl_time.is_some() 即视为新副本活动已开始。
    // 解决场景：用户在第一个副本中途退出（未全清、无底薪）后进入第二个副本，
    // JX3 仍在运行、角色仍在线、6 小时兜底未触发，导致第一个副本一直显示"进行中"。
    if has_next_jcl {
        log::info!(
            "[DropScanner] 副本切换: 副本 '{}' 后续存在更晚的 JCL，判定已完成",
            instance.raid_display_name
        );
        return true;
    }
    // 条件 8：时间兜底 — 副本最后一个 JCL 距今超过阈值，视为已完成
    // 防止历史副本因当前 JX3 运行中 + 角色在线而被误判为"进行中"（scanning）
    if instance.last_jcl_time > 0 {
        let now_ms = chrono::Local::now().timestamp_millis();
        let elapsed = now_ms - instance.last_jcl_time;
        if elapsed > RAID_STALE_THRESHOLD_MS {
            log::info!(
                "[DropScanner] 时间兜底: 副本 '{}' 最后JCL距今 {}ms > 阈值 {}ms，判定已完成",
                instance.raid_display_name,
                elapsed,
                RAID_STALE_THRESHOLD_MS
            );
            return true;
        }
    }
    false
}

/// 从 pending/scanning 自动记录中移除指定 JCL 覆盖证据。
///
/// 用于按工资结算拆分场次：旧记录若在历史扫描中被错误合并进了下一场的 JCL，
/// 拆分时需要把这些文件移出，否则同一条 JCL 会同时挂在两条记录上。
fn detach_jcl_files_from_record(
    conn: &Connection,
    record_id: &str,
    files: &[String],
    now: &str,
) -> Result<(), String> {
    if files.is_empty() {
        return Ok(());
    }
    // 记录可能已被删除（例如同一次扫描里被判为重复 pending），此时无需剥离。
    let Ok(data) = conn.query_row(
        "SELECT data FROM records WHERE id = ?1",
        params![record_id],
        |row| row.get::<_, String>(0),
    ) else {
        return Ok(());
    };
    let Some(mut value) = serde_json::from_str::<serde_json::Value>(&data).ok() else {
        return Ok(());
    };
    let Some(list) = value
        .get_mut("jclFiles")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return Ok(());
    };
    let before = list.len();
    list.retain(|item| {
        item.as_str()
            .map(|file| !files.iter().any(|removed| removed == file))
            .unwrap_or(true)
    });
    if list.len() == before {
        return Ok(());
    }
    let removed = before - list.len();
    let jcl_files_json = serde_json::to_string(list).unwrap_or_else(|_| "[]".to_string());
    conn.execute(
        "UPDATE records SET data = ?1, jcl_files = ?2, updated_at = ?3 WHERE id = ?4",
        params![value.to_string(), jcl_files_json, now, record_id],
    )
    .map_err(|e| format!("拆分场次时更新旧自动记录失败: {}", e))?;
    log::info!(
        "[DropScanner] 拆分场次: 从旧记录 {} 移出 {} 个属于新场次的 JCL",
        record_id,
        removed
    );
    Ok(())
}

/// 构造 RaidRecord JSON 并写入 records 表
#[allow(clippy::too_many_arguments)]
fn upsert_raid_drop_record(
    conn: &Connection,
    instance: &RaidInstance,
    drops: &[String],
    purchased_items: &HashMap<String, PurchaseInfo>,
    boss_ids: &[String],
    boss_names: &[String],
    role_id: &Option<String>,
    role_name: &str,
    role_server: &str,
    role_region: &str,
    raid_name: &str,
    raid_full_name: &str,
    gold_income: i64,
    income_time_sec: Option<i64>,
    income_candidates: &[IncomeCandidate],
    // 收入是否需要人工核对（多候选/底薪回退）。用于 incomeSelection 标记，
    // 前端虽不直接读该字段，但保持数据口径与 UI 强制核对机制一致。
    income_review_required: bool,
    gold_expense: i64,
    filtered_jcl_files: &[String],
    record_status: &str,
    // 预加载的 chatlog 记录（按时间升序）：归属判定中用于检查候选与实例之间
    // 是否有「每人底薪」播报，判断前一场次是否已结算
    preloaded_records: &[ChatlogRecord],
) -> Result<(), String> {
    let now = chrono::Local::now().to_rfc3339();

    // 检查 records 表是否已存在同账号、同副本难度、同 CD 周期的 auto_scan 记录（任意状态）
    // 注意：raid_name 列存储的是 raids.name 短名（如 "阆风悬城"），不区分 10人/25人/普通/英雄。
    // 仅用 raid_name 匹配会导致 10人记录被 25人实例误匹配（CD 窗口起点相同）。
    // 因此额外用 json_extract(data, '$.raidName') 匹配完整副本名（如 "25人普通阆风悬城"）。
    // 使用 CD 窗口范围匹配：同一 CD 周期内同一副本只保留一条记录。
    // 查询所有状态（含 confirmed/rejected），避免已确认/已拒绝的记录被重复创建。
    // 优先返回 pending/scanning（用于更新），其次 confirmed/rejected（用于跳过）。
    // 使用 raid_full_name 判断人数（含 "10人" 前缀），而非 JCL 原始显示名
    let is_ten_person = raid_full_name.contains("10人");
    let (window_start, window_end) = calculate_cd_window(instance.start_time, is_ten_person);

    // 按角色过滤：不同角色在同一账号下有独立的 CD
    let role_filter = role_id.as_ref().map(|rid| rid.as_str()).unwrap_or("");

    // 归属判定：同 CD 窗口内同副本可能已有多条 auto_scan 记录（分段打 + 每次发
    // 工资各自成条）。不再简单 LIMIT 1，而是逐条判断本实例应归属（合并更新）、
    // 新建（独立场次）还是被终态记录阻塞（跳过）：
    // 1. 终态记录（confirmed/rejected）：JCL 证据有交集（或实例/候选无 JCL，
    //    无法区分场次）→ 本实例已处理过，跳过；无交集 → 不阻塞新建档。
    // 2. pending/scanning：JCL 文件名有交集 → 归属该候选合并更新。
    // 3. 无交集且时间不交错（候选整体在先 / 实例整体在后）：候选场次已结算——
    //    候选带 incomeTime 且早于本实例最早 JCL，或候选无 incomeTime 但间隔内
    //    有底薪播报——本实例是新场次，单独新建记录。
    // 4. 时间交错 / 无终结信号 → 保守归并到 record_date 最接近实例起点的候选
    //    （兜底，避免证据被拆散丢失）。
    let mut existing: Option<(String, String)> = None;
    // owner（归属候选）的 jclFiles：供手工记录分支判断「该 pending 的证据是否已被
    // 手工记录覆盖」，未覆盖的 pending 属于另一分段，不能误删。
    let mut existing_jcl_files: Vec<String> = Vec::new();

    /// 同 CD 窗口内一条 auto_scan 记录的归属判定所需的摘要信息
    struct AutoCandidate {
        id: String,
        status: String,
        record_date: i64,
        jcl_files: Vec<String>,
        /// data.incomeTime（秒）；None 或 0 视为未发工资
        income_time_sec: Option<i64>,
    }

    let mut candidates: Vec<AutoCandidate> = Vec::new();
    match conn.prepare(
        "SELECT id, status, data, record_date FROM records
         WHERE account_id = ?1 AND raid_name = ?2
           AND record_date >= ?3 AND record_date < ?4
           AND source = 'auto_scan'
           AND json_extract(data, '$.raidName') = ?5
           AND (?6 = '' OR role_id = ?6)",
    ) {
        Ok(mut stmt) => {
            if let Ok(rows) = stmt.query_map(
                params![
                    instance.account_id,
                    raid_name,
                    window_start,
                    window_end,
                    raid_full_name,
                    role_filter
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                },
            ) {
                for row in rows.flatten() {
                    let (id, status, data_json, record_date) = row;
                    let value = serde_json::from_str::<serde_json::Value>(&data_json).ok();
                    let jcl_files = value
                        .as_ref()
                        .and_then(|v| v.get("jclFiles"))
                        .and_then(serde_json::Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(serde_json::Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let income_time_sec = value
                        .as_ref()
                        .and_then(|v| v.get("incomeTime"))
                        .and_then(serde_json::Value::as_i64);
                    candidates.push(AutoCandidate {
                        id,
                        status,
                        record_date,
                        jcl_files,
                        income_time_sec,
                    });
                }
            }
        }
        Err(e) => return Err(format!("查询同 CD 窗口自动记录失败: {}", e)),
    }

    // 本实例 JCL 证据与候选证据是否同名交集
    let intersects = |candidate: &AutoCandidate| {
        filtered_jcl_files
            .iter()
            .any(|file| candidate.jcl_files.contains(file))
    };
    let inst_times: Vec<i64> = filtered_jcl_files
        .iter()
        .filter_map(|file| parse_jcl_filename(file).map(|info| info.timestamp))
        .collect();
    let inst_min_ms = inst_times.iter().copied().min();
    let inst_max_ms = inst_times.iter().copied().max();

    // 1. 终态记录阻塞判定
    for candidate in candidates
        .iter()
        .filter(|c| c.status == "confirmed" || c.status == "rejected")
    {
        let blocked = if filtered_jcl_files.is_empty() {
            // 实例无 JCL 证据，无法区分场次，保持旧行为跳过
            true
        } else {
            candidate.jcl_files.is_empty() || intersects(candidate)
        };
        if blocked {
            log::info!(
                "[DropScanner] CD 窗口内已有 {} 的 auto_scan 记录且证据重叠，跳过: {} (window: {}~{})",
                candidate.status,
                instance.raid_display_name,
                window_start,
                window_end
            );
            return Ok(());
        }
    }

    // 候选场次相对本实例是否已结算（用于无交集时的分场判断）
    let candidate_settled = |candidate: &AutoCandidate| -> bool {
        let times: Vec<i64> = candidate
            .jcl_files
            .iter()
            .filter_map(|file| parse_jcl_filename(file).map(|info| info.timestamp))
            .collect();
        let candidate_min = times.iter().copied().min();
        let candidate_max = times.iter().copied().max();
        if let (Some(candidate_max), Some(inst_min)) = (candidate_max, inst_min_ms) {
            if candidate_max < inst_min {
                // 实例整体晚于候选：候选已发工资（早于本实例最早 JCL）→ 新场次
                if candidate
                    .income_time_sec
                    .map(|t| t > 0 && t * 1000 < inst_min)
                    .unwrap_or(false)
                {
                    return true;
                }
                // 候选无 incomeTime 但间隔内有底薪播报 → 新场次
                if candidate.income_time_sec.is_none()
                    && has_salary_in_records(preloaded_records, candidate_max, inst_min)
                {
                    return true;
                }
                return false;
            }
        }
        if let (Some(inst_max), Some(candidate_min)) = (inst_max_ms, candidate_min) {
            if inst_max < candidate_min {
                // 实例整体早于候选：间隔内有底薪播报 → 本实例是早前已结算的场次
                return has_salary_in_records(preloaded_records, inst_max, candidate_min);
            }
        }
        false
    };

    let pending: Vec<&AutoCandidate> = candidates
        .iter()
        .filter(|c| c.status == "pending" || c.status == "scanning")
        .collect();

    // 与候选有 JCL 交集、但本实例其实晚于该候选的工资结算点时，说明候选是历史
    // 错误合并的跨场次记录（例如「1-5 发工资 + 老六」被并成一条）：按新场次拆分。
    // 判据只看交集部分之前（严格早于本实例最早 JCL）的候选证据是否已结算，
    // 避免把同场重扫误判成新场次。
    let candidate_settled_before = |candidate: &AutoCandidate| -> bool {
        let Some(inst_min) = inst_min_ms else {
            return false;
        };
        let prior_max = candidate
            .jcl_files
            .iter()
            .filter_map(|file| parse_jcl_filename(file).map(|info| info.timestamp))
            .filter(|t| *t < inst_min)
            .max();
        let Some(prior_max) = prior_max else {
            return false;
        };
        if candidate
            .income_time_sec
            .map(|t| t > 0 && t * 1000 < inst_min)
            .unwrap_or(false)
        {
            return true;
        }
        has_salary_in_records(preloaded_records, prior_max, inst_min)
    };

    let mut owner: Option<&AutoCandidate> = None;
    let (settled_overlaps, mut intersecting): (Vec<&AutoCandidate>, Vec<&AutoCandidate>) = pending
        .iter()
        .copied()
        .filter(|c| intersects(c))
        .partition(|c| candidate_settled_before(c));
    if !intersecting.is_empty() {
        // 2. JCL 文件名交集 → 归属合并（重叠最多者优先，其次 record_date 最接近）
        intersecting.sort_by_key(|c| {
            let overlap = filtered_jcl_files
                .iter()
                .filter(|f| c.jcl_files.contains(f))
                .count();
            (
                std::cmp::Reverse(overlap),
                (c.record_date - instance.start_time).abs(),
            )
        });
        owner = Some(intersecting[0]);
    } else if pending.is_empty()
        || pending
            .iter()
            .all(|c| candidate_settled(c) || candidate_settled_before(c))
    {
        // 3. 无候选 / 与所有候选都是不同场次（前场已结算）→ 单独新建
        log::info!(
            "[DropScanner] 窗口内 {} 条 pending 候选均已结算，本实例为新场次，单独新建记录: {} (window: {}~{})",
            pending.len(),
            instance.raid_display_name,
            window_start,
            window_end
        );
    } else if let Some(nearest) = pending
        .iter()
        .min_by_key(|c| (c.record_date - instance.start_time).abs())
    {
        // 4. 保守兜底：时间交错或无终结信号，归并到时间最近的候选
        log::info!(
            "[DropScanner] 实例与窗口内 pending 候选时间交错且无结算信号，保守归并到最近候选 (id={}): {}",
            nearest.id,
            instance.raid_display_name
        );
        owner = Some(nearest);
    }

    if let Some(candidate) = owner {
        existing = Some((candidate.id.clone(), candidate.status.clone()));
        existing_jcl_files = candidate.jcl_files.clone();
    }

    // 无论是否存在 pending auto_scan 记录，都检查同 CD 窗口内是否已有同角色的手工记录。
    // 已有手工记录时跳过 pending 创建/更新，避免重复占用 CD。
    // 注意：之前曾用 `if existing.is_none()` 包裹此检查，导致已存在 pending 记录时
    // 跳过手工检查，即使手工记录已存在也会继续 UPDATE pending，造成重复记录。
    //
    // 注意：手工记录的 raid_name 列存的是 JSON raidName 完整名（如 "25人英雄阆风悬城"），
    // 而 auto 记录的 raid_name 列存的是 raids.name 短名（如 "阆风悬城"）。
    // 因此不能用 raid_name 列精确匹配，需查询同角色同 CD 窗口内所有 confirmed 记录，
    // 在 Rust 中解析 JSON data 字段的 raidName 比较。
    // 按 role_id 过滤：不同角色有独立 CD，同一账号下不同角色的手工记录不应互斥。
    log::info!(
        "[DropScanner] CD 检查: account_id={}, raid_display='{}', start_time={}, is_ten={}, window=[{}, {}]",
        instance.account_id,
        instance.raid_display_name,
        instance.start_time,
        is_ten_person,
        window_start,
        window_end
    );

    let mut stmt = conn
        .prepare(
            "SELECT data, jcl_files, created_at FROM records
             WHERE account_id = ?1
               AND record_date >= ?2
               AND record_date < ?3
               AND status = 'confirmed'
               AND (?4 = '' OR role_id = ?4)",
        )
        .map_err(|e| format!("准备手工记录查询失败: {}", e))?;

    let rows = stmt
        .query_map(
            params![instance.account_id, window_start, window_end, role_filter],
            // jcl_files / created_at 允许为 NULL：前端手工新增记录不写这两列，
            // 按 String 读取会让整行被丢弃，手工记录就永远匹配不上。
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .map_err(|e| format!("查询手工记录失败: {}", e))?;

    let mut manual_count = 0;
    let mut matched = false;
    // 匹配到的手工记录中最晚的创建时间（RFC3339）：手工新增的记录没有 jclFiles，
    // 无法用文件覆盖判断「扫描段是否已入账」，改用「扫描匹配到的工资时间是否早于
    // 手工记录创建时间」判断——早于则这份工资在用户手工记录时已经到账，属于同一份。
    let mut manual_created_at_max: Option<chrono::DateTime<chrono::Local>> = None;
    // 本 CD 周期内该副本所有已确认记录覆盖到的首领（并集）：用来判断本轮自动打到的首领
    // 里还有哪些是「没记录过的新击杀」。按击杀识别分条，而不是按 JCL 条数。
    let mut confirmed_bosses: Vec<String> = Vec::new();
    // 匹配到的手工记录已覆盖的 JCL 文件集合：判断「本段」是否只是重扫已确认过的老证据。
    // 「扫描本周」会把整个 CD 窗口内的历史 JCL 重新扫一遍，若本段 JCL 全部已被手工记录
    // 覆盖，则本段的收入也是当时已入账的那份，不能再触发分金单独建档（否则每次扫描都会
    // 给已确认副本重复建一条 pending）。
    let mut covered_jcl_files: std::collections::HashSet<String> = std::collections::HashSet::new();
    // 手工记录里是否带首领信息：老记录的 data 没有 bossNames 时无从判断，
    // 此时退回「零星证据」口径（单 JCL + 无收入 → 合并），避免把每条都当成新首领。
    let mut confirmed_bosses_known = false;
    // 工资终结点（秒）：确认记录带 incomeTime（工资发放时间）时，工资之后的
    // 未覆盖 JCL 属于新场次，一律不再并入该记录（工资一发记录即关闭）。
    // 历史记录没有 incomeTime，回退用「新首领 + 晚于已覆盖最晚 JCL」近似判断。
    let mut confirmed_income_time_sec: Option<i64> = None;
    // 手工记录（无 jclFiles）的副本日期（毫秒）：用于隐式覆盖窗口——
    // 手工记录是照着某一场记的，该场前后的 JCL 属于同一份历史证据。
    let mut confirmed_record_dates_ms: Vec<i64> = Vec::new();
    // 逐条手工记录合并成一行 debug，避免单实例刷屏（此前每条记录打一行 info）
    let mut manual_lines: Vec<String> = Vec::new();
    for row in rows {
        let (data_json, jcl_files_json, created_at) = match row {
            Ok(triple) => triple,
            Err(e) => {
                log::warn!("[DropScanner] 读取手工记录行失败: {}", e);
                continue;
            }
        };
        if let Some(created_at) = created_at.as_deref() {
            if let Ok(created) = chrono::DateTime::parse_from_rfc3339(created_at) {
                let created = created.with_timezone(&chrono::Local);
                manual_created_at_max = Some(match manual_created_at_max {
                    Some(kept) if kept > created => kept,
                    _ => created,
                });
            }
        }
        manual_count += 1;
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&data_json) {
            let manual_raid_name = json["raidName"].as_str().unwrap_or("");
            let manual_date = json["date"].as_i64().unwrap_or(0);
            let is_match = manual_raid_name == raid_full_name;
            manual_lines.push(format!(
                "#{} raidName='{}' date={} match={}",
                manual_count, manual_raid_name, manual_date, is_match
            ));
            if is_match {
                matched = true;
                // 收集匹配记录的 jcl_files（覆盖证据），无论是否带首领信息都要收集；
                // 前端手工新增记录不写该列，NULL 视为「无覆盖证据」。
                if let Some(files) = jcl_files_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
                {
                    covered_jcl_files.extend(files);
                }
                let manual_bosses: Vec<String> = json["bossNames"]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.as_str())
                            .map(|name| name.to_string())
                            .collect::<Vec<String>>()
                    })
                    .unwrap_or_default();
                if manual_bosses.is_empty() {
                    // 这条手工记录没记首领（升级前的老记录），无法判断哪些首领已确认，
                    // 后续只能退回「零星证据」口径。
                    log::debug!(
                        "[DropScanner] 手工记录无首领信息，分条退回零星证据口径: raidName='{}'",
                        manual_raid_name
                    );
                } else {
                    confirmed_bosses_known = true;
                    for name in manual_bosses {
                        if !confirmed_bosses.iter().any(|kept| kept == &name) {
                            confirmed_bosses.push(name);
                        }
                    }
                }
                if let Some(income_time) = json["incomeTime"].as_i64() {
                    confirmed_income_time_sec = Some(
                        confirmed_income_time_sec
                            .map_or(income_time, |kept: i64| kept.max(income_time)),
                    );
                }
                if manual_date > 0 {
                    confirmed_record_dates_ms.push(manual_date);
                }
            }
        }
    }
    if !manual_lines.is_empty() {
        log::debug!(
            "[DropScanner] CD 检查手工记录: raid_display='{}', 共 {} 条 [{}]",
            instance.raid_display_name,
            manual_count,
            manual_lines.join("; ")
        );
    }

    if matched {
        // 分条粒度按「连续击杀」而不是「每个首领一条」，也不按 JCL 条数：
        // 一段（两次结算之间的连续战斗）里打掉几个首领就是一条记录；
        // 上一段已经确认过的首领在这一段又被击杀，属于重复击杀，不算新内容。
        //
        // 判据只看「本段还有没有手工记录里没出现过的首领」：
        // - 有 → 这一段补上了新首领，必须单独建档；
        // - 没有（全是重复击杀已确认的首领）但有到账收入 → 又打了一遍并且分了钱，
        //   同样单独建档，否则这笔收入会跟着被合并掉；
        // - 没有且没有收入 → 纯零碎证据，合并进手工记录，跳过建档。
        //
        // 手工记录不带首领信息（升级前的老记录）时无法按首领判断，退回旧口径：
        // 单 JCL 且无收入才合并。
        // 本段是否有手工记录未覆盖的新 JCL：
        // - 手工记录没带 jcl_files（覆盖未知）时保守视为有新证据，维持「有收入即单独建档」的口径不回退；
        // - 把窗口内全部证据 JCL（已覆盖 + 未覆盖）按时间排序、以 2 小时无战斗间隙切分成
        //   连续副本段：未覆盖 JCL 只有落在「不含任何已覆盖 JCL」的段里才算新证据。
        //
        // 为什么不能只比时间先后：确认记录的 jcl_files 可能只带了同一场里部分首领的 JCL
        // （如小如旧 25人普通确认记录只有 2/6 个），未覆盖的最后一个 JCL 会晚于已覆盖的
        // 最晚 JCL，但仍在同一场内；分段重进的副本（发白少 25人普通先打 3 个退出再打完）
        // 前一段 JCL 也未被覆盖但与后一段交错。这两种都是已确认历史证据，不应重复建档。
        // 只有与所有已覆盖 JCL 隔了 2 小时以上的独立新段（真正的新一场 + 分金）才建档。
        const SEGMENT_GAP_MS: i64 = 2 * 3600 * 1000;
        let covered_jcl_times: Vec<i64> = covered_jcl_files
            .iter()
            .filter_map(|file| parse_jcl_filename(file).map(|info| info.timestamp))
            .collect();
        // (时间, 是否已覆盖)，排序后按间隙切段
        let mut evidence: Vec<(i64, bool)> = covered_jcl_times.iter().map(|t| (*t, true)).collect();
        for file in filtered_jcl_files.iter() {
            if covered_jcl_files.contains(file) {
                continue;
            }
            if let Some(info) = parse_jcl_filename(file) {
                evidence.push((info.timestamp, false));
            }
        }
        evidence.sort_by_key(|(t, _)| *t);
        // 段表示为 (start, end, 段内已覆盖 JCL 数)
        let mut segments: Vec<(i64, i64, usize)> = Vec::new();
        for (t, is_covered) in &evidence {
            match segments.last_mut() {
                Some(seg) if t - seg.1 <= SEGMENT_GAP_MS => {
                    seg.1 = *t;
                    if *is_covered {
                        seg.2 += 1;
                    }
                }
                _ => segments.push((*t, *t, usize::from(*is_covered))),
            }
        }
        // 段内新首领数：boss_names（本段击杀，小怪已过滤）里不在确认记录首领集合中的数量
        let new_boss_count = boss_names
            .iter()
            .filter(|name| !confirmed_bosses.iter().any(|kept| kept == *name))
            .count();
        let has_new_jcl_evidence = if covered_jcl_files.is_empty() {
            // 手工新增的记录没有 jclFiles，无法用文件覆盖判断本段是否已入账。
            // 规则一（隐式覆盖窗口）：手工记录是照着某一场记的，其 record_date ±12 小时
            // 内的同副本 JCL 属于同一场的历史证据；段内无新首领且全部 JCL 落在窗口内
            // → 同一份收入已被手工记录涵盖 → 跳过。段内有新首领（确认后单刷新首领）
            // 或存在窗口外的 JCL（真正的新一场）→ 仍视为新证据，不漏记。
            const MANUAL_IMPLICIT_WINDOW_MS: i64 = 12 * 3600 * 1000;
            let within_implicit_window = |ts: i64| {
                confirmed_record_dates_ms
                    .iter()
                    .any(|date| (ts - date).abs() <= MANUAL_IMPLICIT_WINDOW_MS)
            };
            let all_jcls_implicitly_covered = !filtered_jcl_files.is_empty()
                && filtered_jcl_files.iter().all(|file| {
                    parse_jcl_filename(file)
                        .map(|info| within_implicit_window(info.timestamp))
                        // 时间解析不了的 JCL（非常规文件名）保守视为新证据
                        .unwrap_or(false)
                });
            if confirmed_bosses_known && new_boss_count == 0 && all_jcls_implicitly_covered {
                log::info!(
                    "[DropScanner] 手工记录无 jclFiles，本段 {} 个JCL全部落在手工记录日期±12小时内且无新首领，视为同一场历史证据，跳过建档: {}",
                    filtered_jcl_files.len(),
                    instance.raid_display_name
                );
                false
            } else if confirmed_bosses_known
                && new_boss_count == 0
                && gold_income > 0
                && income_time_sec.is_some()
                && manual_created_at_max.is_some()
                && (income_time_sec.unwrap() * 1000)
                    < manual_created_at_max.unwrap().timestamp_millis()
            {
                // 规则二（工资时间 vs 创建时间）：工资发放早于手工记录创建时间 →
                // 这份工资在用户手工记录时已经到账，属于同一份收入 → 跳过。
                log::info!(
                    "[DropScanner] 手工记录无 jclFiles，但本段工资({})早于手工记录创建时间({})，视为同一份收入，跳过建档: {}",
                    income_time_sec.unwrap(),
                    manual_created_at_max.unwrap().to_rfc3339(),
                    instance.raid_display_name
                );
                false
            } else {
                true
            }
        } else {
            let covered_max_time: Option<i64> = covered_jcl_times.iter().copied().max();
            filtered_jcl_files.iter().any(|file| {
                if covered_jcl_files.contains(file) {
                    return false;
                }
                let info = match parse_jcl_filename(file) {
                    Some(info) => info,
                    // 时间解析不了的 JCL（非常规文件名）保守视为新证据
                    None => return true,
                };
                // 独立段（不含任何已覆盖 JCL）→ 真正的新一场
                let in_covered_segment = segments.iter().any(|(start, end, covered)| {
                    covered > &0 && info.timestamp >= *start && info.timestamp <= *end
                });
                if !in_covered_segment {
                    return true;
                }
                // 工资终结点：确认记录带 incomeTime（工资发放时间）时，工资一发记录即关闭，
                // 之后的未覆盖 JCL（单刷新首领、重复旧首领分金）一律属于新场次
                if let Some(boundary_sec) = confirmed_income_time_sec {
                    if info.timestamp > boundary_sec * 1000 {
                        return true;
                    }
                }
                // 同段内的未覆盖 JCL 默认是历史证据（分段重进、确认记录 jcl_files 不完整），
                // 但「新首领 + 晚于已覆盖最晚 JCL」是确认之后新增的击杀进度
                //（如 23:30 确认 1-4 后，00:30 单刷 5 号再发一次工资）→ 必须单独建档，
                // 否则第二次工资会丢。旧首领的同段 JCL（ wiping、补扫）仍是历史证据。
                confirmed_bosses_known
                    && !confirmed_bosses.iter().any(|kept| kept == &info.boss_name)
                    && covered_max_time
                        .map(|max| info.timestamp > max)
                        .unwrap_or(false)
            })
        };
        let old_only_fragment = if confirmed_bosses_known {
            new_boss_count == 0 && gold_income <= 0
        } else {
            filtered_jcl_files.len() <= 1 && gold_income <= 0
        };
        let only_fragment = !has_new_jcl_evidence || old_only_fragment;
        if only_fragment {
            if !has_new_jcl_evidence {
                log::info!(
                    "[DropScanner] 本段 {} 个JCL全部已被手工记录覆盖，收入为已入账的旧收入，跳过建档: {} (window: {}~{})",
                    filtered_jcl_files.len(),
                    instance.raid_display_name,
                    window_start,
                    window_end
                );
            }
            // 若存在 pending/scanning auto_scan 记录但已有手工记录，删除多余的自动记录。
            // 注意：此前只匹配 status = 'pending'，而上面的 existing 查询按
            // CASE status WHEN 'scanning' THEN 0 ... 会优先返回 scanning，
            // 导致 scanning 记录命中手工记录后既没被删除也没有其它翻转路径，一直卡在「扫描中」。
            if let Some((existing_id, existing_status)) = &existing {
                // owner 的证据已被手工记录覆盖（或手工记录无 jclFiles 无法判断）时，
                // 该 pending 是建档前的重复证据，删除；否则它的证据未被覆盖——
                // 属于另一分段（例如用户先确认了后打的场次），保留不删，
                // 避免误删另一场工资的记录。
                let owner_covered = existing_jcl_files.is_empty()
                    || covered_jcl_files.is_empty()
                    || existing_jcl_files
                        .iter()
                        .all(|f| covered_jcl_files.contains(f));
                if !owner_covered {
                    log::info!(
                        "[DropScanner] 本段证据已由手工记录覆盖，但已有 {} 记录包含未被覆盖的证据（属于另一分段），保留不删: {} (pending_id={})",
                        existing_status,
                        instance.raid_display_name,
                        existing_id
                    );
                    return Ok(());
                }
                let deleted = conn
                    .execute(
                        "DELETE FROM records
                         WHERE id = ?1 AND status IN ('pending', 'scanning') AND source = 'auto_scan'",
                        params![existing_id],
                    )
                    .map_err(|e| format!("删除重复 pending 记录失败: {}", e))?;
                if deleted > 0 {
                    log::info!(
                        "[DropScanner] CD 窗口内已存在手工记录，清除多余 {} 记录: {} (window: {}~{}, pending_id={})",
                        existing_status,
                        instance.raid_display_name,
                        window_start,
                        window_end,
                        existing_id
                    );
                } else {
                    log::warn!(
                        "[DropScanner] CD 窗口内已存在手工记录，但未能清除自动记录 {}（状态 {}）: {}",
                        existing_id,
                        existing_status,
                        instance.raid_display_name
                    );
                }
            } else {
                log::info!(
                    "[DropScanner] CD 窗口内已存在手工记录，跳过 pending: {} (window: {}~{}, 共 {} 条手工记录)",
                    instance.raid_display_name,
                    window_start,
                    window_end,
                    manual_count
                );
            }
            return Ok(());
        }
        // 单独建档与手工记录并存：先清掉与手工记录重叠的历史 pending/scanning
        // （它们是建档前的重复证据，留着会重复占用 CD），再插入新记录。
        log::info!(
            "[DropScanner] 先手动后自动，本段新增 {} 个未记录首领、收入 {} 金，单独建档与手工记录并存: {} (本段 {} 个JCL/{} 个首领={:?}, 已确认首领={:?}, 首领判据可用={}, window: {}~{})",
            new_boss_count,
            gold_income,
            instance.raid_display_name,
            filtered_jcl_files.len(),
            boss_names.len(),
            boss_names,
            confirmed_bosses,
            confirmed_bosses_known,
            window_start,
            window_end
        );
        if let Some((existing_id, existing_status)) = &existing {
            let deleted = conn
                .execute(
                    "DELETE FROM records
                     WHERE id = ?1 AND status IN ('pending', 'scanning') AND source = 'auto_scan'",
                    params![existing_id],
                )
                .map_err(|e| format!("删除重复 pending 记录失败: {}", e))?;
            if deleted > 0 {
                log::info!(
                    "[DropScanner] 单独建档前清除与手工记录重叠的 {} 记录: {} (pending_id={})",
                    existing_status,
                    instance.raid_display_name,
                    existing_id
                );
            }
            // 该 pending 已被删除，强制走「插入新记录」路径，避免 UPDATE 已删行。
            existing = None;
        }
    }

    if !matched {
        log::info!(
            "[DropScanner] CD 检查: 未找到匹配手工记录（共 {} 条），将创建/更新 pending",
            manual_count
        );
    }

    // 使用 existing_id（更新）或新生成的 UUID（插入）作为记录 ID。
    let record_id = existing
        .clone()
        .map(|(id, _)| id)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    // 掉落物分类（单表 drop_items + 批量 item_merged 接口）
    // 流程：drop/v2 获取副本可能掉落 → 与实际掉落取交集 → 缓存过滤 → 仅查未命中物品 → 纯字段分类
    // 网络请求失败不阻塞主流程，仅记录警告，降级为 unknown
    let mut has_xuanjing = false;
    let mut has_mount = false;
    let mut has_secret_book = false;
    let mut has_pet = false;
    let mut has_maju = false;
    let mut has_pendant = false;
    let mut has_appearance = false;
    let mut has_title = false;
    // 分类结果（name -> category），用于构建 notes
    let mut item_categories: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();

    if instance.map_id > 0 {
        let drop_names: Vec<String> = drops.to_vec();

        match crate::drop_table::classify_drops_sync(instance.map_id, Some(raid_name), &drop_names)
        {
            Ok(categories) => {
                log::info!(
                    "[DropScanner] 副本 {} 掉落分类完成: MapID={}, 实际掉落 {} 条, 分类命中 {} 条",
                    instance.raid_display_name,
                    instance.map_id,
                    drop_names.len(),
                    categories.len()
                );

                for (name, category) in &categories {
                    item_categories.insert(name.clone(), category.clone());
                    match category.as_str() {
                        "xuanjing" => has_xuanjing = true,
                        "mount" => has_mount = true,
                        "secret_book" => has_secret_book = true,
                        "pet" => has_pet = true,
                        "maju" => has_maju = true,
                        "pendant" => has_pendant = true,
                        "appearance" => has_appearance = true,
                        "title" => has_title = true,
                        _ => {}
                    }
                }
            }
            Err(e) => {
                log::warn!(
                    "[DropScanner] 副本 {} 掉落分类失败，降级为 unknown: MapID={}, 错误={}",
                    instance.raid_display_name,
                    instance.map_id,
                    e
                );
            }
        }
    } else {
        log::debug!(
            "[DropScanner] 副本 {} 无 MapID，跳过掉落分类",
            instance.raid_display_name
        );
    }

    // 构建 notes：特殊掉落名称 + 购买记录
    // 特殊掉落：分类为 xuanjing/mount/secret_book/pet/maju/pendant/appearance/title 的物品
    // 购买记录：当前角色拍下的全部物品。**与分类解耦**——分类失败（unknown，
    // 如掉落表数据缺口未收录的秘籍类）也必须记录，不能因分类缺失而漏记购买。
    let special_categories = [
        "xuanjing",
        "mount",
        "secret_book",
        "pet",
        "maju",
        "pendant",
        "appearance",
        "title",
    ];
    let mut special_drops: Vec<&str> = Vec::new();

    for (name, category) in &item_categories {
        if special_categories.contains(&category.as_str()) {
            special_drops.push(name.as_str());
        }
    }
    special_drops.sort();
    let purchase_part = purchases_note(purchased_items);

    // 计算散件清单 + 估价 + 散件支出（白名单材料 + 0 金装备，详见 compute_scraps_items）
    let (scraps_items, scraps_value, scraps_expense) =
        compute_scraps_items(conn, purchased_items, &item_categories, role_server);
    if !scraps_items.is_empty() {
        log::info!(
            "[DropScanner] 副本 {} 散件清单: {} 项, 估价 {} 金, 散件支出 {} 金（确认时默认标记散件老板，用户可取消）",
            instance.raid_display_name,
            scraps_items.len(),
            scraps_value,
            scraps_expense
        );
    }

    let notes = {
        let mut parts: Vec<String> = Vec::new();
        if !special_drops.is_empty() {
            parts.push(format!("特殊掉落: {}", special_drops.join("、")));
        }
        if let Some(purchase_text) = &purchase_part {
            parts.push(purchase_text.clone());
        }
        if parts.is_empty() {
            // 标题用副本开始时间而非扫描时刻：扫描可能发生在副本结束数小时后，
            // 用扫描时间会让用户误以为记录时间错了（副本时间以 record_date 展示为准）
            let start_time = chrono::DateTime::from_timestamp_millis(instance.start_time)
                .map(|dt| {
                    dt.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_else(|| now.clone());
            format!("自动扫描记录 - {}", start_time)
        } else {
            parts.join(" | ")
        }
    };

    // dropTable 字段保留为 null（新设计不再使用旧的理论掉落表结构）
    let drop_table: Option<crate::drop_table::DropItem> = None;

    // 构造 RaidRecord JSON
    // goldIncome 使用 chatlog 提取的分配金额作为默认值，用户确认时可在 UI 编辑。
    //
    // 更新已有 pending/scanning 记录时，必须与旧记录的证据字段合并：live 轮询会以
    // 更晚的战斗为起点重建实例（JCL 列表收窄、date 后移），直接覆盖会把
    // 「扫描本周」等先前写入的 jclFiles/bossNames/起点证据抹掉（2026-12-02
    // 突利和顺案：pending 起点 22:34:36 被 live 重置为 22:42:30，老一证据丢失）。
    // 此处并集合并 jclFiles/bossIds/bossNames、date 取更早值；掉落与收入仍以
    // 本次扫描结果为准。插入新记录时合并结果与原值相同。
    let mut merged_jcl_files: Vec<String> = filtered_jcl_files.to_vec();
    let mut merged_boss_ids: Vec<String> = boss_ids.to_vec();
    let mut merged_boss_names: Vec<String> = boss_names.to_vec();
    let mut record_date_ms = instance.start_time;
    let mut existing_value: Option<serde_json::Value> = None;
    if let Some((existing_id, _)) = &existing {
        let (existing_data, existing_record_date) = conn
            .query_row(
                "SELECT data, record_date FROM records WHERE id = ?1",
                params![existing_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap_or_else(|_| (String::new(), 0));
        if existing_record_date > 0 {
            record_date_ms = record_date_ms.min(existing_record_date);
        }
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&existing_data) {
            existing_value = Some(parsed);
        }
        if let Some(existing_value) = existing_value.as_ref() {
            fn merge_unique(mut base: Vec<String>, incoming: &[String]) -> Vec<String> {
                // 旧值在前、新值在后，保序去重。
                for item in incoming {
                    if !base.contains(item) {
                        base.push(item.clone());
                    }
                }
                base
            }
            let existing_strings = |key: &str| -> Vec<String> {
                existing_value
                    .get(key)
                    .and_then(serde_json::Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(serde_json::Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default()
            };
            merged_jcl_files = merge_unique(existing_strings("jclFiles"), filtered_jcl_files);
            merged_boss_ids = merge_unique(existing_strings("bossIds"), boss_ids);
            merged_boss_names = merge_unique(existing_strings("bossNames"), boss_names);
        }
    }

    // 状态只能收敛、不能回退：记录一旦判定完成（pending），后续轮询不能因为
    // 新出现的收入候选（补贴、补发工资等）让收入变成「待人工核对」而退回 scanning。
    // 否则副本已结算、角色仍在线时记录会一直锁在「副本进行中」，直到角色下线
    // 或 6 小时兜底才恢复（2026-12-13 唐宝宝：02:32 已 pending，02:35 第二笔
    // 整金入账后回退 scanning，02:38 角色切走才重新 pending）。
    let record_status = if record_status == "scanning"
        && existing
            .as_ref()
            .map(|(_, status)| status == "pending")
            .unwrap_or(false)
    {
        log::info!(
            "[DropScanner] 保持已完成状态: 副本 '{}' 本次重算为 scanning，但记录已是 pending，不回退",
            instance.raid_display_name
        );
        "pending"
    } else {
        record_status
    };

    let mut record = serde_json::json!({
        "id": record_id,
        "accountId": instance.account_id,
        "roleId": role_id,
        "roleName": role_name,
        "server": role_server,
        "region": role_region,
        "raidName": raid_full_name,
        "mapId": instance.map_id,
        "date": record_date_ms,
        "goldIncome": gold_income,
        "incomeTime": income_time_sec,
        "incomeCandidates": income_candidates,
        "incomeSelection": if income_review_required {
            "review-required"
        } else if income_candidates.len() == 1 {
            "automatic-single-candidate"
        } else {
            "none"
        },
        "goldExpense": gold_expense,
        "hasXuanjing": has_xuanjing,
        "hasMount": has_mount,
        "hasSecretBook": has_secret_book,
        "hasPet": has_pet,
        "hasMaJu": has_maju,
        "hasPendant": has_pendant,
        "hasAppearance": has_appearance,
        "hasTitle": has_title,
        "bossIds": merged_boss_ids,
        "bossNames": merged_boss_names,
        "type": "raid",
        "source": "auto",
        "status": record_status,
        "drops": drops,
        "dropTable": drop_table,
        "jclFiles": merged_jcl_files,
        "scrapsItems": scraps_items,
        "scrapsValue": scraps_value,
        "scrapsExpense": scraps_expense,
        "isScrapsBoss": false,
        "notes": notes,
    });

    // 合并更新时，本实例可能只是同场的局部重扫：它的窗口里没有收入/掉落证据，
    // 不能用 0 覆盖旧记录已经算出的收入与掉落（实测「1-5 发工资 + 老六」场次，
    // 第二段把第一段的 210 金和 14 条掉落一起清成了 0）。
    if let Some(old) = existing_value.as_ref() {
        let old_income = old
            .get("goldIncome")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);
        if gold_income == 0 && income_candidates.is_empty() && old_income > 0 {
            for key in [
                "goldIncome",
                "incomeTime",
                "incomeCandidates",
                "incomeSelection",
            ] {
                if let Some(value) = old.get(key) {
                    record[key] = value.clone();
                }
            }
            log::info!(
                "[DropScanner] 合并更新保留旧记录收入: {} 金（本实例窗口内无收入证据）",
                old_income
            );
        }
        let old_drops_empty = old
            .get("drops")
            .and_then(serde_json::Value::as_array)
            .map(|items| items.is_empty())
            .unwrap_or(true);
        if drops.is_empty() && !old_drops_empty {
            for key in [
                "drops",
                "hasXuanjing",
                "hasMount",
                "hasSecretBook",
                "hasPet",
                "hasMaJu",
                "hasPendant",
                "hasAppearance",
                "hasTitle",
                "scrapsItems",
                "scrapsValue",
                "scrapsExpense",
                "notes",
            ] {
                if let Some(value) = old.get(key) {
                    record[key] = value.clone();
                }
            }
            log::info!("[DropScanner] 合并更新保留旧记录掉落与备注（本实例窗口内无掉落证据）");
        }
    }

    let record_str = record.to_string();
    let drops_json = serde_json::to_string(&record["drops"]).unwrap_or_else(|_| "[]".to_string());
    let jcl_files_json =
        serde_json::to_string(&merged_jcl_files).unwrap_or_else(|_| "[]".to_string());

    if let Some((existing_id, _)) = existing {
        // pending/scanning 状态，覆盖更新（含 status 字段）；record_date 取
        // 与旧记录更早的起点，避免 live 重建实例把证据起点推后。
        conn.execute(
            "UPDATE records SET
                data = ?1, drops = ?2, jcl_files = ?3, status = ?4, updated_at = ?5, record_date = ?6
             WHERE id = ?7",
            params![
                record_str,
                drops_json,
                jcl_files_json,
                record_status,
                now,
                record_date_ms,
                existing_id
            ],
        )
        .map_err(|e| format!("更新待确认记录失败: {}", e))?;

        log::info!(
            "[DropScanner] 更新待确认记录 [{}]: {} - {}（合并后 jclFiles={} bossNames={:?} date={}）",
            record_status,
            instance.raid_display_name,
            instance.start_time,
            merged_jcl_files.len(),
            merged_boss_names,
            record_date_ms
        );
    } else {
        // 确认要单独建档后，才把属于本场的 JCL 从被误合并的旧 pending 里剥离，
        // 避免同一条 JCL 同时挂在两条记录上；若插入前就返回（例如被手工记录覆盖），
        // 不能提前剥离，否则旧记录会丢失覆盖证据。
        for candidate in &settled_overlaps {
            detach_jcl_files_from_record(conn, &candidate.id, filtered_jcl_files, &now)?;
        }
        // 插入新记录
        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, drops, jcl_files, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'auto_scan', ?8, ?9, ?10, ?11, ?12)",
            params![
                record_id,
                record_str,
                raid_name,
                instance.account_id,
                role_id,
                instance.start_time,
                "raid",
                record_status,
                drops_json,
                jcl_files_json,
                now,
                now
            ],
        )
        .map_err(|e| format!("插入待确认记录失败: {}", e))?;

        log::info!(
            "[DropScanner] 新增 {} 记录: {} - {}",
            record_status,
            instance.raid_display_name,
            instance.start_time
        );
    }

    Ok(())
}

/// 扫描指定账号的掉落记录
///
/// 新流程（基于10金匹配 + 增量状态）：
/// 1. 扫描 combat_logs/*.jcl
/// 2. 查询 chatlog 获取所有10金记录
/// 3. 聚类为副本实例（带10金匹配，只计入识别到的击杀）
/// 4. 对每个副本实例，提取 chatlog 物品分配和金币收入
/// 5. 写入 records 表（source='auto_scan'）：
///    - 副本未完成（BOSS未全击杀 / 无底薪 / 进程在跑 / 角色在线）→ status='scanning'，UI 锁定不可确认
///    - 副本已完成（BOSS全击杀 / 有底薪 / 进程退出 / 角色离线）→ status='pending'，UI 可确认
///
/// 参数：
/// - `account_id`: 茗伊账号 UID
/// - `jx3_running`: JX3 进程是否运行（影响副本完成判断）
/// - `role_online`: 角色是否在线（基于 chatlog mtime，影响副本完成判断）
/// - `process_start_ms`: JX3 进程启动时间（用于 mtime 下限过滤，0 表示不过滤）
/// - `start_ms`: 副本时间下限（基于 JCL 文件名解析的副本开始时间，0 表示不过滤）
/// - `end_ms`: 副本时间上限（开区间，0 表示不过滤）
pub fn scan_raid_drops_internal(
    account_id: &str,
    jx3_running: bool,
    role_online: bool,
    process_start_ms: i64,
    start_ms: i64,
    end_ms: i64,
) -> Result<RaidScanOutcome, String> {
    scan_raid_drops_with_raids(
        account_id,
        jx3_running,
        role_online,
        process_start_ms,
        start_ms,
        end_ms,
        None,
        None,
    )
}

/// scan_raid_drops_internal 的扩展版本，支持传入预加载的副本配置
///
/// `pre_loaded_raids`: 若 Some，则跳过 init_db + get_cached_raids，直接使用传入的配置
///
/// `known_next_jcl_time`: 调用方已知的"下一条 JCL"时间戳（复核路径传入）。
/// 复核路径的 `end_ms` 就等于该值，而 `scan_jcl_files` 的上界是开区间
/// （`timestamp >= end_ms` 即丢弃），因此这条 JCL 必然不在本次扫描的
/// `all_jcl_timestamps` 中。若不显式传入，`has_next_jcl` 会恒为 false（条件 6 失效），
/// 且 `chatlog_end` 会回退到 `now_ms` 而把后一副本的结算事件并入当前副本。
/// 批量扫描路径的区间覆盖整个 CD 窗口，可自行观察到后续 JCL，传 None 即可。
/// Computes the trial scan window for one drop scan.
///
/// Returns `(trial_scan_start_ms, trial_context_start_ms)`. The scan start is
/// the terminal lower bound passed to `trial::scan_trial_records`; the context
/// start feeds `scan_jcl_files_with_trial_history` for filename range checks.
/// Offline catch-up scans ("扫描本周") look back one extra game week so trial
/// runs completed before the app was opened still get imported; realtime
/// sessions keep the original tighter window so settled logs are never
/// re-imported.
fn trial_scan_window(
    start_ms: i64,
    trial_output_start_ms: i64,
    realtime_trial_session: bool,
) -> (i64, i64) {
    const TRIAL_OFFLINE_LOOKBACK_MS: i64 = 7 * 24 * 60 * 60 * 1000;
    let trial_scan_start_ms = if realtime_trial_session {
        trial_output_start_ms
    } else {
        trial::game_week_start_ms(start_ms)
            .saturating_sub(TRIAL_OFFLINE_LOOKBACK_MS)
            .min(trial_output_start_ms)
    };
    let trial_context_start_ms = if trial_output_start_ms > 0 {
        // 周起点允许跨进程长时续打；短回看则保留跨周一刷新前后仍在同一轮内
        // 结束的既有行为。没有调用方下界时保持全量历史扫描语义。
        trial::game_week_start_ms(trial_output_start_ms)
            .min(trial_output_start_ms.saturating_sub(TRIAL_BOUNDARY_LOOKBACK_MS))
            .min(trial_scan_start_ms)
    } else {
        0
    };
    (trial_scan_start_ms, trial_context_start_ms)
}

/// 角色未在数据库登记的诊断信息。
///
/// 严格匹配（角色名 + 区服）失败时，必须让用户知道「为什么」：
/// - `stored_servers` 为空：库里根本没有这个角色名，需要去角色管理里添加；
/// - `stored_servers` 非空：库里有同名角色，但登记的区服与 `info.jx3dat`
///   读到的区服不一致，需要把那一行的区服改对。
///
/// 这里不做「只按角色名匹配」的兜底：不同区服可能存在同名角色，
/// 放宽匹配会把副本记录写到别的区服的角色上。
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnregisteredRoleInfo {
    /// 茗伊账号 UID（`{uid}@zhcn_hd` 目录名的数字部分）。
    pub uid: String,
    /// `info.jx3dat` 读到的角色名。
    pub role_name: String,
    /// `info.jx3dat` 读到的区服。
    pub server: String,
    /// 库中同名角色实际登记的区服（已去重；NULL / 空值显示为「(空)」）。
    pub stored_servers: Vec<String>,
}

/// 单个账号一次扫描的总结果：常规副本与试炼通关的写入数量，以及解析出的
/// 「进行中试炼」提示（仅实时轮询/范围扫描时可能有值，供 UI 展示）。
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct RaidScanOutcome {
    /// 写入/更新的记录总数（常规副本实例 + 试炼通关记录）。
    pub inserted_count: usize,
    /// 正在打但尚未出终局的试炼（None 表示没有进行中的试炼）。
    pub trial_in_progress: Option<trial::TrialInProgress>,
    /// 角色身份未匹配成功而跳过整轮扫描时的诊断信息。
    /// 有值时本轮没有写入任何记录，调用方不应把它统计成「扫描成功」。
    pub unregistered_role: Option<UnregisteredRoleInfo>,
}

#[allow(clippy::too_many_arguments)]
pub fn scan_raid_drops_with_raids(
    account_id: &str,
    jx3_running: bool,
    role_online: bool,
    process_start_ms: i64,
    start_ms: i64,
    end_ms: i64,
    pre_loaded_raids: Option<&[RaidEntry]>,
    known_next_jcl_time: Option<i64>,
) -> Result<RaidScanOutcome, String> {
    log::info!(
        "[DropScanner] 开始扫描账号 {} 的掉落记录 (jx3_running={}, role_online={}, process_start_ms={}, start_ms={}, end_ms={}, known_next_jcl={:?})",
        account_id, jx3_running, role_online, process_start_ms, start_ms, end_ms, known_next_jcl_time
    );

    let game_dir = get_game_directory()?;
    let game_path = PathBuf::from(&game_dir);
    let accounts_base = game_path.join(MINGYI_ACCOUNTS_BASE_PATH);

    // 查找账号目录
    let account_dir_name = format!("{}@zhcn_hd", account_id);
    let account_dir = accounts_base.join(&account_dir_name);

    if !account_dir.exists() {
        return Err(format!("账号目录不存在: {}", account_dir.display()));
    }
    // 同 UID 可能来自不同游戏目录/账号副本。实时翻牌重试缓存必须按目录隔离，
    // 不能让配置切换后的另一份 chatlog 继承旧窗口。
    let trial_cache_scope = account_dir.to_string_lossy().into_owned();
    let realtime_trial_session = jx3_running && process_start_ms > 0;

    // 0. 加载副本配置（用于在聚类前过滤未配置的副本，避免无谓的10金匹配和"拉托"日志）
    let raids: Vec<RaidEntry> = if let Some(pre_loaded) = pre_loaded_raids {
        // 使用预加载的配置，跳过 init_db + get_cached_raids
        log::debug!(
            "[DropScanner] 账号 {} 使用预加载的 {} 个副本配置",
            account_id,
            pre_loaded.len()
        );
        pre_loaded.to_vec()
    } else {
        let conn = match db::init_db() {
            Ok(c) => c,
            Err(e) => {
                log::error!("[DropScanner] 账号 {} 初始化数据库失败: {}", account_id, e);
                return Err(e);
            }
        };
        // JCL 双缓存清理（版本变更 + 赛季前条目）：标记未变化时仅一次单行
        // SELECT，实时 30 秒轮询下开销可忽略。
        cleanup_stale_jcl_caches(&conn);
        match get_cached_raids(&conn) {
            Ok(r) => {
                log::info!(
                    "[DropScanner] 账号 {} 加载 {} 个副本配置",
                    account_id,
                    r.len()
                );
                r
            }
            Err(e) => {
                log::error!("[DropScanner] 账号 {} 加载副本信息失败: {}", account_id, e);
                return Err(e);
            }
        }
    };

    // 1. 只枚举一次。试炼可能在上一进程先保存进度、随后跨时段续打，因此要读取
    // 本游戏周从周一 07:00 起的同角色日志作为上下文；常规团本仍严格使用原有的
    // mtime 会话资格和调用方时间窗口，绝不让周历史进入团本聚类。
    let trial_output_start_ms = if process_start_ms > 0 {
        start_ms.max(process_start_ms)
    } else {
        start_ms
    };
    let (trial_scan_start_ms, trial_context_start_ms) =
        trial_scan_window(start_ms, trial_output_start_ms, realtime_trial_session);
    let scanned_trial_files = scan_jcl_files_with_trial_history(
        &account_dir,
        process_start_ms,
        start_ms,
        end_ms,
        trial_context_start_ms,
    )?;
    let jcl_files = scanned_trial_files.regular;
    let trial_jcl_files = scanned_trial_files.trial_context;
    let trial_history_jcl_files = scanned_trial_files.trial_history;
    let has_current_session_trial = scanned_trial_files.has_current_session_trial;

    // 常规窗口已剔除试炼之地，但有两处语义刻意要求「任意下一场战斗（不限试炼）」：
    // 实时场景广播与试炼翻牌窗口上界。这里合并一次，避免它们各自重建列表。
    let all_session_jcl_files: Vec<JclFileInfo> = {
        let mut merged: Vec<JclFileInfo> = jcl_files
            .iter()
            .chain(trial_jcl_files.iter())
            .cloned()
            .collect();
        merged.sort_by_key(|file| file.timestamp);
        merged
    };
    // 只在真实运行中的进程会话广播该弱场景信号。历史复核和范围扫描传入
    // `jx3_running=false`，不会在此处修改实时截图状态。没有本会话 JCL 时发送
    // `at_ms=0` 的未知重置，绝不伪造一个会压过迟到试炼日志的“当前非试炼”时间。
    if realtime_trial_session {
        let (scene_at_ms, is_trial) =
            latest_current_session_scene(&all_session_jcl_files).unwrap_or((0, false));
        trial_capture::observe_scene(account_id, scene_at_ms, is_trial);
    }
    let cached_trial_candidates = if realtime_trial_session {
        trial_candidates_for_scan(
            true,
            &trial_cache_scope,
            &[],
            chrono::Utc::now().timestamp_millis(),
        )
    } else {
        Vec::new()
    };
    if jcl_files.is_empty() && trial_jcl_files.is_empty() && cached_trial_candidates.is_empty() {
        log::info!("[DropScanner] 账号 {} 本次会话无 JCL 文件", account_id);
        return Ok(RaidScanOutcome::default());
    }

    log::info!(
        "[DropScanner] 账号 {} 扫描到 {} 个 JCL 文件（常规 {}，试炼 {}）",
        account_id,
        jcl_files.len() + trial_jcl_files.len(),
        jcl_files.len(),
        trial_jcl_files.len()
    );

    // 1.5 先处理试炼之地。它不属于 raids 表，不能跟团本一起过滤掉。
    //
    // 试炼上下文跳过 mtime 下限，但终局仍必须落在本次请求时间段；自动轮询和
    // 进程退出扫描还必须晚于本次进程启动，避免把上一会话已经结束的通关重新导入。
    // trial 模块以 path + mtime 缓存已解析事件，30 秒轮询不会反复解码未变化的 GBK
    // 战斗日志。
    let trial_scan_result = if has_current_session_trial {
        trial::scan_trial_records_with_history(
            &trial_jcl_files,
            &trial_history_jcl_files,
            &account_dir,
            account_id,
            trial_scan_start_ms,
            end_ms,
        )
    } else {
        Ok(trial::TrialScanResult::default())
    };

    // 1.6 过滤未配置的副本（如5人副本）。试炼已经在上方单独处理。
    //     在聚类前过滤，避免对未配置副本做10金匹配和"拉托"判定
    let mut skipped_unconfigured: Vec<String> = Vec::new();
    let configured_jcl_files: Vec<JclFileInfo> = jcl_files
        .iter()
        .filter(|jcl| {
            // 即使用户意外建立了同名自定义团队副本，也不得让试炼进入常规
            // 团本聚类路径。上方已独立解析并写入 trial_records。
            if jcl.raid_display_name == "试炼之地" {
                false
            } else if match_raid_name(&jcl.raid_display_name, &raids).is_some() {
                true
            } else {
                skipped_unconfigured.push(jcl.raid_display_name.clone());
                false
            }
        })
        .cloned()
        .collect();

    if !skipped_unconfigured.is_empty() {
        let unique_names: HashSet<&str> = skipped_unconfigured.iter().map(|s| s.as_str()).collect();
        log::info!(
            "[DropScanner] 账号 {} 跳过 {} 个未配置副本的 JCL: {}",
            account_id,
            skipped_unconfigured.len(),
            unique_names.into_iter().collect::<Vec<_>>().join(", ")
        );
    }

    // 纯试炼会话无候选时不打开数据库，也不报告为一次成功的记录写入。
    // 如果试炼解析确实失败而没有团本可继续处理，向调用方返回错误，避免静默漏记。
    let mut trial_scan = match trial_scan_result {
        Ok(scan) => scan,
        Err(error) if configured_jcl_files.is_empty() => {
            return Err(format!("试炼日志解析失败: {}", error));
        }
        Err(error) => {
            // 一个账号同时有团本时，保留团本路径。试炼候选留待下一轮重试。
            log::warn!(
                "[DropScanner] 账号 {} 试炼日志解析失败，将在后续扫描重试: {}",
                account_id,
                error
            );
            trial::TrialScanResult::default()
        }
    };

    // 截图观察只服务正在运行的这一个游戏进程。战斗活动和所有关卡信号只终止
    // 旧终局的翻牌观察；只有正式终局能开启新的观察。每批先提交战斗和第一、二关
    // 边界，再提交终局；第三关不能先作为边界退休自己的终局代际。
    let live_trial_capture = realtime_trial_session && trial_capture::is_enabled();
    if live_trial_capture {
        for anchor in &trial_scan.capture_anchors {
            trial_capture::battle_boundary(account_id, anchor.map_id, anchor.occurred_at_ms);
        }
        for signal in trial_scan.preterminal_capture_boundaries() {
            trial_capture::battle_boundary(account_id, signal.map_id, signal.occurred_at_ms);
        }
        for candidate in trial_scan.completion_capture_candidates() {
            // JCL 终局事件自带层号，直接交给采集端，免去页眉 OCR。
            trial_capture::cleared(
                account_id,
                candidate.map_id,
                candidate.completed_at_ms,
                candidate.layer.map(|value| value.clamp(0, 255) as u8),
            );
        }
    }
    // 关卡系统事件比文件名起始时间精确。缓存的旧终局在下一次试炼关卡已出现时，
    // 必须以它为边界，不能再把后续轮次的入包当作继续翻牌。
    let trial_stage_boundary_times = trial_scan
        .stage_signals
        .iter()
        .map(|signal| signal.occurred_at_ms)
        .collect::<Vec<_>>();
    // 自动轮询首次看到终局时，ChatLog 可能尚未落盘完整的连续翻牌。把最多十六分钟的
    // 已验证终局留在内存里，后续轮询只查询近期聊天库补子记录；这不会让 30 秒
    // 轮询重新打开整周的 JCL，也不会把历史手动扫描缓存进实时窗口。
    let mut trial_candidates = if realtime_trial_session {
        trial_candidates_for_scan(
            true,
            &trial_cache_scope,
            &trial_scan.candidates,
            chrono::Utc::now().timestamp_millis(),
        )
    } else {
        trial_scan.candidates
    };
    trial_candidates.sort_by_key(|candidate| candidate.completed_at_ms);

    // 「进行中试炼」提示只在玩家确实还站在试炼里时展示。三个否定条件任一成立
    // 即隐藏：
    // 1. 非实时会话（扫描本周 / JX3 退出后补扫）——历史数据没有"现在"可言；
    // 2. 角色已离线且本会话没有晚于最后试炼事件的任何 JCL——例如 8 点打了
    //    半场后退出游戏，徽标应立即消失而不是等 45 分钟超时；
    // 3. 本会话在最后试炼事件之后出现了非试炼的 JCL——玩家转场去打别的副本，
    //    试炼进度链已经中断。
    let trial_in_progress = trial_scan.in_progress.take_if(|progress| {
        if !realtime_trial_session {
            return false;
        }
        let has_later_any_jcl = all_session_jcl_files
            .iter()
            .any(|file| file.timestamp > progress.last_event_at_ms);
        let has_later_non_trial_jcl = jcl_files
            .iter()
            .any(|file| file.timestamp > progress.last_event_at_ms);
        if has_later_non_trial_jcl {
            return false;
        }
        role_online || has_later_any_jcl
    });

    if configured_jcl_files.is_empty() && trial_candidates.is_empty() {
        log::info!(
            "[DropScanner] 账号 {} 过滤后无已配置副本的 JCL 文件",
            account_id
        );
        return Ok(RaidScanOutcome {
            inserted_count: 0,
            trial_in_progress,
            unregistered_role: None,
        });
    }

    // records 与 trial_records 都需要数据库 UUID。延后到确认需要写入后才解析，
    // 使只有试炼失败/无候选的 30 秒轮询无需做额外数据库 I/O。
    let mut conn =
        db::init_db().map_err(|error| format!("初始化数据库失败，无法处理自动扫描: {}", error))?;
    let db_identity = match resolve_db_role_identity(&conn, &account_dir, &game_path) {
        Ok(RoleIdentityLookup::Matched(identity)) => identity,
        Ok(RoleIdentityLookup::Unparsed) => {
            // 与「未登记」区分开：这是 info.jx3dat 读不出来（文件缺失 / 无 uid），
            // 属于环境问题，不是用户漏登记角色，提示不能混为一谈。
            log::warn!(
                "[DropScanner] 账号 {} 的 info.jx3dat 无法解析，跳过自动扫描",
                account_id
            );
            return Ok(RaidScanOutcome {
                inserted_count: 0,
                trial_in_progress,
                unregistered_role: None,
            });
        }
        Ok(RoleIdentityLookup::Unregistered(info)) => {
            log::warn!(
                "[DropScanner] 账号 {} 角色未在数据库登记，跳过自动扫描：{}",
                account_id,
                describe_unregistered_role(&info)
            );
            return Ok(RaidScanOutcome {
                inserted_count: 0,
                trial_in_progress,
                unregistered_role: Some(info),
            });
        }
        Err(error) => {
            log::error!(
                "[DropScanner] 账号 {} 解析角色身份失败: {}",
                account_id,
                error
            );
            return Err(error);
        }
    };

    let trial_records: Vec<db::AutoTrialRecord> = trial_candidates
        .iter()
        .map(|candidate| db::AutoTrialRecord {
            source_key: candidate.dedupe_key.clone(),
            account_id: db_identity.account_id.clone(),
            role_id: db_identity.role_id.clone(),
            role_name: db_identity.role_name.clone(),
            server: db_identity.server.clone(),
            layer: i64::from(candidate.layer.unwrap_or(0)),
            bosses: candidate.bosses.clone(),
            status: match candidate.status {
                trial::TrialCandidateStatus::Confirmed => "confirmed".to_string(),
                trial::TrialCandidateStatus::Pending => "pending".to_string(),
            },
            date: candidate.completed_at_ms,
            notes: None,
        })
        .collect();
    // 手动范围扫描（“扫描本周”等）是用户的显式补录动作：即使此前手动删除过
    // 同一条记录（tombstone），也应清除删除标记并重新导入；实时轮询仍尊重删除。
    // 父记录删除时其翻牌子笔的 source_key 也被写成 tombstone，因此手动扫描
    // 统一清空试炼删除标记（该表只存试炼数据，不会误伤其他模块）。
    if !realtime_trial_session {
        db::db_clear_trial_auto_scan_tombstones_with_connection(&mut conn, &[])?;
    }
    let trial_inserted_count = match db::db_upsert_auto_trial_records_with_connection(
        &mut conn,
        &trial_records,
    ) {
        Ok(inserted) => {
            if inserted > 0 {
                log::info!(
                    "[DropScanner] 账号 {} 自动写入 {} 条试炼通关记录",
                    account_id,
                    inserted
                );
            }
            // 无论截图开关是否开启，翻牌回执、同秒多笔奖励和精力扣除都必须落库。
            // 自动实时扫描仅查询刚写入的聊天库；“扫描本周”则允许补扫历史库。
            let receipt_search = if realtime_trial_session {
                trial_receipt::TrialReceiptSearch::Realtime
            } else {
                trial_receipt::TrialReceiptSearch::Historical
            };
            // 一次枚举 + 一次元数据读取建立账号级索引；之后每个试炼候选只打开
            // 覆盖其翻牌窗口的聊天库，避免「候选数 × 文件数」次重复 SQLite 打开。
            // 无聊天库的账号直接复用空索引，跳过构建成本。
            let trial_chatlog_index = trial_receipt::TrialChatlogIndex::build(&account_dir);
            if !trial_chatlog_index.is_empty() {
                log::info!(
                    "[DropScanner] 账号 {} 建立聊天库元数据索引: {} 个文件",
                    account_id,
                    trial_chatlog_index.len()
                );
            }
            let mut changed_draws = 0usize;
            let mut trial_draw_error = None;
            for (candidate_index, candidate) in trial_candidates.iter().enumerate() {
                // 终局以时间严格排序。下一次终局是本轮所有翻牌回执的硬上界，避免
                // 快速再开一轮时把下一轮的银叶子/精力误归给前一轮。
                let next_terminal_at_ms = trial_candidates
                    .iter()
                    .skip(candidate_index + 1)
                    .find_map(|next| {
                        (next.completed_at_ms > candidate.completed_at_ms)
                            .then_some(next.completed_at_ms)
                    });
                // 下一场同角色战斗（不限试炼）同样会切断旧终局的翻牌窗口。当前
                // 目录单次枚举已带回其 JCL 起始时间，无需为每笔翻牌再次遍历目录。
                let next_battle_at_ms = all_session_jcl_files
                    .iter()
                    .filter(|jcl| jcl.timestamp > candidate.completed_at_ms)
                    .map(|jcl| jcl.timestamp)
                    .min();
                let next_stage_at_ms = trial_stage_boundary_times
                    .iter()
                    .copied()
                    .filter(|time| *time > candidate.completed_at_ms)
                    .min();
                let next_boundary_at_ms =
                    [next_terminal_at_ms, next_battle_at_ms, next_stage_at_ms]
                        .into_iter()
                        .flatten()
                        .min();
                let draws = trial_receipt::collect_trial_draws_with_index(
                    &account_dir,
                    account_id,
                    candidate.completed_at_ms,
                    next_boundary_at_ms,
                    receipt_search,
                    &trial_chatlog_index,
                );
                if draws.is_empty() {
                    continue;
                }
                let auto_draws = draws
                    .iter()
                    .map(|draw| draw.to_auto_trial_draw())
                    .collect::<Vec<_>>();
                match db::db_upsert_auto_trial_draws_with_connection(
                    &mut conn,
                    &candidate.dedupe_key,
                    &auto_draws,
                ) {
                    Ok(changed) => {
                        changed_draws += changed;
                        // 截图观察只消费已落库、按稳定回执源键排序的单笔翻牌。
                        // 关闭开关不会影响上面的日志证据入库。
                        if live_trial_capture {
                            for draw in &draws {
                                trial_capture::finished_draw(
                                    account_id,
                                    candidate.map_id,
                                    candidate.completed_at_ms,
                                    &candidate.dedupe_key,
                                    &draw.draw_key,
                                    draw.receipt_at_ms,
                                    next_boundary_at_ms,
                                );
                            }
                        }
                    }
                    Err(error) => {
                        // 父记录已经成功写入，子记录下一轮可安全幂等补写；不要让一笔
                        // 损坏聊天库阻塞同账号的常规团本扫描。
                        log::warn!(
                            "[DropScanner] 账号 {} 试炼翻牌入库失败（source_key={}），后续扫描将重试: {}",
                            account_id,
                            candidate.dedupe_key,
                            error
                        );
                        if configured_jcl_files.is_empty() && trial_draw_error.is_none() {
                            trial_draw_error = Some(error);
                        }
                    }
                }
            }
            // 迟到对账：截图采集端把每轮终局登记在 trial_capture_runs（reconciled=0）。
            // 茗伊封存式落盘会让回执在任何时刻才可见，超过 16 分钟重试缓存后旧的
            // 候选已被丢弃。这里按持久化登记重查这些终局的迟到回执：窗口放宽到
            // 下一登记终局或 2 小时，且不受实时 mtime 过滤影响。
            reconcile_pending_trial_capture_runs(
                &mut conn,
                &account_dir,
                account_id,
                &db_identity.account_id,
                live_trial_capture,
                &mut changed_draws,
            );
            if changed_draws > 0 {
                mark_trial_draws_changed();
                log::info!(
                    "[DropScanner] 账号 {} 自动写入或补齐 {} 笔试炼翻牌（不计入通关数）",
                    account_id,
                    changed_draws
                );
            }
            // “扫描本周”等纯试炼路径没有其它副本结果可供用户判断。即便此前
            // 已有若干子笔成功提交，也要明确反馈仍有翻牌待补，下一次重扫会按
            // source_key 幂等续写；混合团本扫描则沿用既有容错，仅记录告警。
            if let Some(error) = trial_draw_error {
                return Err(format!("试炼翻牌入库部分失败，请重试扫描: {error}"));
            }
            inserted
        }
        Err(error) if configured_jcl_files.is_empty() => {
            return Err(format!("试炼自动记录入库失败: {}", error));
        }
        Err(error) => {
            log::error!(
                "[DropScanner] 账号 {} 试炼自动记录入库失败，将在后续扫描重试: {}",
                account_id,
                error
            );
            0
        }
    };

    if configured_jcl_files.is_empty() {
        return Ok(RaidScanOutcome {
            inserted_count: trial_inserted_count,
            trial_in_progress,
            unregistered_role: None,
        });
    }

    // 角色在线状态由调用方按「角色」维度传入（来自 active_detector 的 per-role is_online），
    // 不再用 jx3_running 兜底。旧逻辑 `role_online || jx3_running` 实际表达的是
    // 「游戏客户端还开着 = 某个角色在线」，会把已经下线/切走的角色也判成在线
    //（实测：少年白了发 23:45 打完巨冥湾后切到唐宝宝，客户端仍开着，
    // 该角色记录一直被强制在线，直到手动「扫描本周」才结束）。

    // 2. 查找 chatlog 文件
    // 阶段耗时：慢账号一轮能跑几十秒，凭日志看不出钱花在哪一阶段。
    // 这里只记录毫秒数，末尾汇总成一条 INFO，正常日志量几乎不受影响。
    let mut phase_marks: Vec<(&'static str, u128)> = Vec::new();
    let mut phase_started = std::time::Instant::now();
    let chatlog_files = find_chatlog_files(&account_dir)?;

    // 预缓存所有 chatlog 文件的元数据（时间范围 + 角色 UID），
    // 避免后续预加载、补漏与结算阶段重复打开同一批 SQLite 文件
    let chatlogs = build_chatlog_meta(&chatlog_files);
    phase_marks.push(("chatlog_meta", phase_started.elapsed().as_millis()));
    phase_started = std::time::Instant::now();

    // 2.5 预加载所有 chatlog 文件中的相关记录到内存
    //     避免后续每个副本实例重复打开 SQLite 连接和全表扫描
    //     性能优化：将 O(N*M) 次 SQLite 查询降为 O(M) 次（M=chatlog文件数）
    let preloaded_records = preload_chatlog_records(&chatlogs, start_ms, end_ms, account_id);
    phase_marks.push(("preload", phase_started.elapsed().as_millis()));
    phase_started = std::time::Instant::now();

    // 3. 分析每个 JCL 文件内容，提取战斗时间和击杀状态
    //    替代原 10金查询方案：通过 JCL 的运行时实体证据判定通关
    //    每个 JCL 只解析一次，结果缓存到 jcl_analyses
    //    同时使用 SQLite 持久化缓存（jcl_cache 表），跨会话复用解析结果
    let combat_logs_dir = account_dir.join("userdata").join("combat_logs");
    let mut jcl_analyses: HashMap<String, JclAnalysis> = HashMap::new();
    let mut damage_candidates: HashMap<String, DamageCompletionCandidate> = HashMap::new();
    // 本轮账号扫描共享的证据包缓存：伤害补漏、结算补强、尝试结束锚三者复用同一次解析。
    let evidence = EvidenceCache::new();
    // CD 预判：先算出本轮每个副本已被手工记录明确确认到哪些 BOSS。
    // 只有「首领本身被确认过」才跳过它的伤害补漏；bossNames 为空的记录（打了没过、
    // 只发工资/底薪）不产生覆盖。结算补强不再参考这份预判——它是击杀证据的最后兜底，
    // 任何情况下都必须执行（实测：底薪记录曾把整副本判成已确认，导致田承嗣击杀永久丢失）。
    let covered_raids = covered_raid_bosses(
        &conn,
        &db_identity.account_id,
        &jcl_files,
        &raids,
        &db_identity.role_id,
    );
    if !covered_raids.is_empty() {
        let mut lines: Vec<String> = covered_raids
            .iter()
            .map(|(raid_full_name, coverage)| {
                let mut bosses: Vec<&str> =
                    coverage.bosses.iter().map(|name| name.as_str()).collect();
                bosses.sort_unstable();
                format!("{}（{}）", raid_full_name, bosses.join("/"))
            })
            .collect();
        lines.sort_unstable();
        log::info!(
            "[DropScanner] CD 预判: {} 个副本本周期已有首领被手工记录确认，仅跳过这些首领的伤害补漏: {}",
            covered_raids.len(),
            lines.join(", ")
        );
    }
    // 该首领是否已被手工记录确认：只有确认过才跳过，未确认的首领照常补强。
    let is_boss_covered = |raid_full_name: &str, boss_name: &str| -> bool {
        covered_raids
            .get(raid_full_name)
            .map(|coverage| coverage.covers(boss_name))
            .unwrap_or(false)
    };
    for jcl in &configured_jcl_files {
        // 查找 JCL 对应的 raid_entry，获取 raid_bosses 配置
        let raid_entry = match match_raid_name(&jcl.raid_display_name, &raids) {
            Some(entry) => entry,
            None => continue, // 已过滤，理论上必匹配
        };
        let raid_bosses = &raid_entry.bosses;
        let jcl_path = combat_logs_dir.join(&jcl.file_name);
        let mut analysis =
            analyze_jcl_cached(&conn, &jcl_path, &jcl.boss_name, jcl.boss_id, raid_bosses)
                .unwrap_or(JclAnalysis {
                    boss_name: None,
                    fight_start_ms: 0,
                    fight_end_ms: 0,
                    is_kill: false,
                });
        // BOSS 名优先级：文件名 BOSS 在 raid_bosses 配置中时使用文件名，
        // 否则使用 JCL 内容搜索结果（处理"须罗巨傀"→"唐怀仁"等小怪 JCL 情况）
        if is_valid_boss(&jcl.boss_name, raid_bosses) {
            analysis.boss_name = Some(jcl.boss_name.clone());
        }
        // 逐 JCL 诊断降到 debug：一周 200 个 JCL 时这行会占满 INFO 日志，
        // 真正需要看的是结尾的聚类结果、补强击杀与缓存命中统计。
        log::debug!(
            "[DropScanner] JCL 分析: 文件='{}', BOSS='{}', is_kill={}, fight_start={}, fight_end={}, content_boss={:?}",
            jcl.file_name,
            jcl.boss_name,
            analysis.is_kill,
            analysis.fight_start_ms,
            analysis.fight_end_ms,
            analysis.boss_name
        );
        // 强证据（死亡通知 / HP=0 / 专属宝箱）已足够时不需要金币；否则登记奖励
        // 没有强证据时统一登记奖励窗口候选（锚定 JCL 脱战时间）：同角色在窗口内
        // 唯一归属的精确 10 金入账即确认击杀。血量不参与判定，type=9 状态行、
        // maxHP 与血量单调性都不再作为门槛，也不存在「伤害打满 maxHP」这条独立
        // 通道。候选走共享证据包，确保 SQLite 缓存命中时也能拿到本轮补漏所需的
        // type=21 证据。只有「这个首领」已被手工记录确认过才不建候选：
        // 同副本其他未确认首领照常补漏。
        let effective_boss_name = analysis
            .boss_name
            .clone()
            .unwrap_or_else(|| jcl.boss_name.clone());
        if !analysis.is_kill
            && !is_boss_covered(&raid_entry.raid_id, &effective_boss_name)
            && analysis.fight_end_ms > 0
        {
            damage_candidates.insert(
                jcl.file_name.clone(),
                DamageCompletionCandidate {
                    boss_name: effective_boss_name.clone(),
                    fight_end_ms: analysis.fight_end_ms,
                    kill_sec: analysis.fight_end_ms / 1000,
                    chest_seen: false,
                },
            );
        }
        jcl_analyses.insert(jcl.file_name.clone(), analysis);
    }
    phase_marks.push(("jcl_analyze", phase_started.elapsed().as_millis()));
    phase_started = std::time::Instant::now();

    // 同角色的精确 10 金入账把伤害候选（含伤害校验未过的奖励窗口候选）
    // 并入结算奖励：窗口内唯一归属的入账即确认击杀。SQLite 缓存和后续财务
    // 收入统计不被改写。
    let (verified_reward_times, promoted_files) = if damage_candidates.is_empty() {
        (Vec::new(), HashSet::new())
    } else {
        let candidate_values: Vec<DamageCompletionCandidate> =
            damage_candidates.values().cloned().collect();
        let verified_reward_times =
            read_role_verified_completion_reward_times(&chatlogs, account_id, &candidate_values);
        let mut attempt_end_times = Vec::new();
        let mut anchors_complete = true;
        for jcl in &jcl_files {
            match collect_type1_end_anchors_cached(
                &evidence,
                &combat_logs_dir.join(&jcl.file_name),
                account_id,
            ) {
                Some(ends) => attempt_end_times.extend(ends),
                None => {
                    anchors_complete = false;
                    log::warn!(
                        "[DropScanner] 结算奖励补漏停用：无法完整读取尝试结束锚 '{}'",
                        jcl.file_name
                    );
                }
            }
        }
        let promoted = if anchors_complete {
            select_damage_reward_promotions(
                &damage_candidates,
                &attempt_end_times,
                &verified_reward_times,
            )
        } else {
            HashSet::new()
        };
        (verified_reward_times, promoted)
    };
    let mut effective_jcl_analyses = jcl_analyses.clone();
    for file_name in &promoted_files {
        if let (Some(candidate), Some(effective)) = (
            damage_candidates.get(file_name),
            effective_jcl_analyses.get_mut(file_name),
        ) {
            effective.is_kill = true;
            log::info!(
                "[DropScanner] 结算奖励补强击杀: 文件='{}', BOSS='{}', end={}, window=-{}s/+{}s",
                file_name,
                candidate.boss_name,
                candidate.fight_end_ms,
                COMPLETION_REWARD_BEFORE_SECS,
                COMPLETION_REWARD_AFTER_SECS
            );
        }
    }
    if !damage_candidates.is_empty() {
        log::info!(
            "[DropScanner] 伤害与结算奖励补漏: 候选={}，同角色奖励时间点={}，补强={}",
            damage_candidates.len(),
            verified_reward_times.len(),
            promoted_files.len()
        );
    }
    phase_marks.push(("damage_topup", phase_started.elapsed().as_millis()));
    phase_started = std::time::Instant::now();

    // 4. 聚类（按 JCL 顺序，使用 is_kill 筛选已确认击杀，2小时阈值智能分组）
    //    使用预加载的 chatlog 记录进行工资检测，避免重复打开 SQLite
    //    预提取全部 JCL（含未配置副本与试炼）的时间戳（排序），用于后续 chatlog_end 截断：
    //    不管下一个副本是否通关、是否配置，只要有 JCL 产生就说明新副本活动已开始，
    //    应截断 chatlog。若只用已配置 JCL，中间穿插的 5 人小本（如英雄昊渊极）会被
    //    过滤掉，其切换点缺失导致前一副本窗口被放宽到 +2h，把小本期间的入账
    //    误并入前一副本的收入候选（表现为"多笔待核对"）。
    let all_jcl_timestamps: Vec<i64> = {
        let mut ts: Vec<i64> = all_session_jcl_files.iter().map(|j| j.timestamp).collect();
        ts.sort_unstable();
        ts
    };
    // 结算补强是击杀证据的最后兜底，不参考 CD 预判、任何情况下都执行：
    // 底薪/未通关记录（bossNames 为空）不代表首领没被击杀，若在这里按覆盖跳过，
    // 就会把已经拿到 10 金击杀奖励的首领永久漏掉。
    let settlement_promotions = settlement::select_settlement_promotions(
        &chatlogs,
        account_id,
        &jcl_files,
        &jcl_analyses,
        &raids,
        &combat_logs_dir,
        end_ms,
        known_next_jcl_time,
        &evidence,
    );
    for file_name in &settlement_promotions {
        if let Some(analysis) = effective_jcl_analyses.get_mut(file_name) {
            analysis.is_kill = true;
            log::info!("[DropScanner] 独立结算补强击杀: 文件='{}'", file_name);
        }
    }
    phase_marks.push(("settlement", phase_started.elapsed().as_millis()));
    phase_started = std::time::Instant::now();
    let mut instances = cluster_raid_instances(
        account_id,
        configured_jcl_files,
        &effective_jcl_analyses,
        &preloaded_records,
    );
    // 统一用聚类完成时刻做"副本是否仍在进行"判断，避免窗口计算与
    // chatlog_end_is_now 各自取 now 在跨毫秒边界上得出相反结果。
    let scan_now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    log::info!(
        "[DropScanner] 账号 {} 聚类为 {} 个副本实例",
        account_id,
        instances.len()
    );
    phase_marks.push(("cluster", phase_started.elapsed().as_millis()));
    if !phase_marks.is_empty() {
        let total: u128 = phase_marks.iter().map(|(_, ms)| *ms).sum();
        let detail: Vec<String> = phase_marks
            .iter()
            .map(|(name, ms)| format!("{}={}ms", name, ms))
            .collect();
        log::info!(
            "[DropScanner] 账号 {} 阶段耗时: {}（合计 {}ms）",
            account_id,
            detail.join(", "),
            total
        );
    }

    // 用 UUID 覆盖每个实例的 account_id（聚类时用的是数字 uid，仅用于日志）
    for instance in instances.iter_mut() {
        instance.account_id = db_identity.account_id.clone();
    }

    // 7. 处理每个副本实例
    let mut inserted_count = 0;

    // 各实例的最后 JCL 时间（进本前追加回溯的下界依赖前一实例的窗口上界，
    // 先收集避免在 iter_mut 循环里再借 instances）。
    let instance_last_jcl_times: Vec<i64> =
        instances.iter().map(|inst| inst.last_jcl_time).collect();

    for (instance_idx, instance) in instances.iter_mut().enumerate() {
        // 匹配 raids.name
        let raid_entry = match match_raid_name(&instance.raid_display_name, &raids) {
            Some(entry) => entry,
            None => {
                log::warn!("[DropScanner] 副本名未匹配: {}", instance.raid_display_name);
                continue;
            }
        };
        // 当 JCL 文件名不含人数/难度时（如 "阆风悬城(793)"），match_raid_name 已按
        // 人数/难度优先级匹配到正确副本（如 10人普通阆风悬城）。用匹配到的完整副本名
        // （raid_entry.raid_id，格式 "{playerCount}人{difficulty}{name}"）覆盖原始 JCL 显示名，
        // 确保：
        // 1. records.data.raidName 与手工记录格式一致（手工记录用 constructRaidName 生成完整名）
        // 2. is_ten_person 判断（contains("10人")）正确选择 10/25 人 CD 周期
        // 3. 前端 RaidDetail/RoleRecordsModal 按 playerCount/difficulty 过滤时能命中
        instance.raid_display_name = raid_entry.raid_id.clone();
        let raid_name = &raid_entry.name;
        let raid_bosses = &raid_entry.bosses;

        // BOSS 识别：将 jcl_boss_names 映射到 raid_bosses 表的 BOSS ID
        // （JCL 内容解析已在聚类前完成，boss_name 已是最佳值）
        let (boss_ids, boss_names) = map_boss_names_to_ids(&instance.bosses_killed, raid_bosses);

        // 诊断信息合并为一条 debug：此前每个实例固定输出 4 行 info（匹配调试 /
        // 配置 BOSS / JCL BOSS / 映射结果），一个账号几十个实例就会把日志刷满。
        log::debug!(
            "[DropScanner] BOSS 匹配: raid_display='{}', matched_raid_id='{}', matched_raid_name='{}', 配置BOSS={:?}, JCL_BOSS={:?}, 击杀数={}, 映射结果={:?}={:?}",
            instance.raid_display_name,
            raid_entry.raid_id,
            raid_entry.name,
            raid_bosses
                .iter()
                .map(|(id, name)| format!("{}={}", id, name))
                .collect::<Vec<_>>(),
            instance.bosses_killed,
            instance.boss_kill_count,
            boss_ids,
            boss_names
        );

        // 聊天记录分析范围：
        // 开始 = instance.first_gold_time（首个BOSS击杀时间）
        // 结束 = 下一个 JCL 产生时间（不管是否通关），或（最后一个 JCL）副本结束后 2 小时
        // （底薪通常在副本结束后30-60分钟内发送，2小时窗口足够覆盖）
        // 注意：用 JCL 时间戳而非实例 start_time，避免未通关副本（如白帝江关无 BOSS 配置）
        //       虽然不形成实例但其 JCL 仍能正确截断 chatlog 窗口
        // 首个通关 JCL 未记录开战时间时 first_gold_time 回退为 start_time（文件名时间戳），
        // 而 end_time 取 fight_end_ms，两者可能不在同一时间基准上；战斗结束不应早于开始，
        // 这里保证窗口下界不越过 end_time。
        let chatlog_start = instance.first_gold_time.min(instance.end_time);
        // 下一个 JCL 时间戳（副本切换信号，条件 6 与 chatlog 窗口截断都依赖它）
        // 详见 resolve_next_jcl_time 的说明：复核路径必须回退到调用方已知的切换点
        let next_jcl_time = resolve_next_jcl_time(
            &all_jcl_timestamps,
            instance.last_jcl_time,
            known_next_jcl_time,
        );

        // 战斗结束时间：end_time 取最后一个通关 JCL 的 fight_end_ms（战斗真正结束时刻），
        // 而 last_jcl_time 是整组最后一个 JCL 的**文件名开始时间戳**（含拉托），
        // 用它做基础上界会把窗口提前到战斗结束之前（实测 12-21 洛阳之战提前 11 分钟，
        // 工资到账被截掉）。两者取较大值，兼容 end_time 缺失（回退为 last_jcl_time）的情况。
        let raid_end_time = instance.end_time.max(instance.last_jcl_time);
        let now_ms = scan_now_ms;
        let chatlog_end = if let Some(next_ts) = next_jcl_time {
            // 有下一个 JCL → 窗口上界取「副本切换点」与「战斗结束 + 45 分钟」的较小值。
            // 相邻副本实例的间隔必然 > 2h（聚类按间隔 > 2h 分割），切换点可能远至
            // 数十小时后；仅用切换点会把间隔期内**其他副本**的追加、拍卖、底薪
            // 等消息错误并入当前记录（实测：12-08 黑牢之后隔 28h 才打洛阳之战，
            // 洛阳进本前 4 分钟的 14金砖6000金 追加被并入了黑牢窗口）。兜底窗长
            // 45 分钟（CHATLOG_TAIL_WINDOW_MS）覆盖无拍卖尾场的副本；有叫价活动
            // 的场由下方叫价延迟扩窗按实际分配进度延长。
            next_ts.min(raid_end_time + CHATLOG_TAIL_WINDOW_MS)
        } else {
            // 没有后续 JCL：根据副本是否仍在进行中选择结束时间
            let raid_stale = instance.last_jcl_time > 0
                && now_ms - instance.last_jcl_time > RAID_STALE_THRESHOLD_MS;
            if jx3_running && role_online && !raid_stale {
                // 副本可能仍在进行（JX3运行 + 角色在线 + 最后JCL在6小时内）
                // 使用当前时间以覆盖实时底薪发送
                now_ms
            } else {
                // 副本已结束：使用 战斗结束 + 45 分钟 作为结束时间
                // 避免使用 SystemTime::now() 导致纳入后续家园活动等无关收入
                raid_end_time + CHATLOG_TAIL_WINDOW_MS
            }
        };
        // 副本是否「进行中」（上界 = now）：now 天然覆盖后续分配，无需扩窗。
        // roster_cache：叫价扩窗时已读过击杀 JCL，估算分母直接复用，避免二次 IO。
        let mut roster_cache: Option<JclRoster> = None;
        let chatlog_end_is_now = next_jcl_time.is_none()
            && jx3_running
            && role_online
            && instance.last_jcl_time > 0
            && now_ms.saturating_sub(instance.last_jcl_time) <= RAID_STALE_THRESHOLD_MS;
        // 叫价延迟扩窗：副本结束后拍团仍会继续拍卖（玄晶/大件叫价可能僵持更久），
        // 叫价之后还有分配与底薪结算。窗口 [chatlog_start, 硬上限) 内存在叫价播报时，
        // 上界延长到末次分配/购买之后 30 分钟；分配迟迟不出现则顶到硬上限持续等待。
        // 硬上限 = min(下一份 JCL − 1s, max(last_jcl, end_time) + 2h)：聚类保证相邻实例间隔 > 2h，
        // 不会吞进下一副本的消息。
        let chatlog_end = if chatlog_end_is_now {
            chatlog_end
        } else {
            let auction_hard_cap_ms = match next_jcl_time {
                Some(next_ts) => next_ts
                    .saturating_sub(1000)
                    .min(raid_end_time + BID_ALLOC_HARD_CAP_MS),
                None => raid_end_time + BID_ALLOC_HARD_CAP_MS,
            };
            let lo = preloaded_records.partition_point(|r| r.time_sec < chatlog_start / 1000);
            let hi =
                preloaded_records.partition_point(|r| r.time_sec <= auction_hard_cap_ms / 1000);
            let has_bid = preloaded_records[lo..hi.max(lo)].iter().any(|r| {
                (r.msg_type == "MSG_ROOM" || r.msg_type == "MSG_WHISPER")
                    && BID_RE.is_match(&r.text)
            });
            if has_bid {
                let jcl_paths: Vec<PathBuf> = instance
                    .jcl_files
                    .iter()
                    .map(|file_name| combat_logs_dir.join(file_name))
                    .collect();
                let roster = extract_jcl_player_names_cached(&conn, &jcl_paths);
                let extended = resolve_auction_extended_end_ms(
                    &preloaded_records,
                    chatlog_start,
                    chatlog_end,
                    auction_hard_cap_ms,
                    &roster.players,
                );
                if extended > chatlog_end {
                    log::info!(
                        "[DropScanner] 叫价延迟扩窗: 副本 '{}' 窗口上界 {} → {}（存在 JCL 成员叫价，延长至分配/购买后 30 分钟，硬上限 {}）",
                        instance.raid_display_name,
                        chatlog_end,
                        extended,
                        auction_hard_cap_ms
                    );
                }
                roster_cache = Some(roster);
                extended
            } else {
                chatlog_end
            }
        };

        // 从 chatlog 提取掉落物、金币收入和支出
        // 优化：直接复用预加载的 chatlog 记录进行内存处理，避免重复打开 SQLite 连接
        // （预加载在 scan_raid_drops_with_raids 入口完成，覆盖范围 [scan_start, scan_end+2h]）
        let mut drops: HashSet<String> = HashSet::new();
        let mut base_salary: Option<i64> = None;

        // 合并所有 chatlog 文件的收入记录 (time_sec, gold)，用于精确收入匹配
        let mut all_income_records: Vec<(i64, i64)> = Vec::new();

        // 累加所有 chatlog 文件的 boss_kill_times，用于击杀数验证
        let mut all_boss_kill_times: Vec<i64> = Vec::new();
        // 合并所有 chatlog 文件的购买物品映射（物品名 → PurchaseInfo，用于散件老板功能）
        let mut all_purchased_items: HashMap<String, PurchaseInfo> = HashMap::new();

        // 单次调用处理预加载记录，时间范围 [chatlog_start, chatlog_end] 通过二分查找定位
        let (
            chatlog_drops,
            salary,
            income,
            expense,
            _,
            income_records,
            boss_kill_times,
            purchased_items,
        ) = extract_drops_from_records(
            &preloaded_records,
            chatlog_start,
            chatlog_end,
            &db_identity.role_name,
        );
        drops.extend(chatlog_drops);
        // 合并购买物品映射：同物品累加 count 和 total_price
        for (name, info) in purchased_items {
            let entry = all_purchased_items.entry(name).or_default();
            entry.count += info.count;
            entry.total_price += info.total_price;
        }
        if salary.is_some() {
            base_salary = salary;
        }
        let other_income: i64 = income;
        let total_expense: i64 = expense;
        all_income_records.extend(income_records);
        all_boss_kill_times.extend(boss_kill_times);
        let income_candidates: Vec<IncomeCandidate> =
            collect_income_candidates(&preloaded_records, chatlog_start, chatlog_end);
        // 以下逐实例诊断信息统一降到 debug：一个账号几十个实例时，这些行会把
        // INFO 级日志刷满，真正需要关注的是写入结果与 CD 结论。
        log::debug!(
            "[DropScanner] chatlog 内存处理: 预加载 {} 条记录, 查询 1 次",
            preloaded_records.len()
        );

        // 10 金不再反向裁剪 JCL 强证据。它只在聚类前与同角色、完整有效伤害候选
        // 联合使用；这里保留诊断计数，避免漏盘、跨文件或非击杀的同额收入删掉真击杀。
        let boss_all_killed = !raid_bosses.is_empty() && {
            let configured_names: std::collections::HashSet<&str> =
                raid_bosses.iter().map(|(_, name)| name.as_str()).collect();
            let killed_configured = instance
                .bosses_killed
                .iter()
                .filter(|name| configured_names.contains(name.as_str()))
                .count() as u32;
            killed_configured >= raid_bosses.len() as u32
        };

        log::debug!(
            "[DropScanner] 副本 {} 击杀证据: JCL有效={}, chatlog 10金诊断={}，不以10金反向裁剪",
            instance.raid_display_name,
            instance.boss_kill_count,
            all_boss_kill_times.len()
        );

        // 最终收入计算：
        // - 有底薪：在收入记录中找金额 >= 底薪值的第一条记录，用该金额作为收入
        //   （团长发放底薪时的"你获得：XXX金"记录，金额通常等于或略大于底薪）
        // - 无底薪：最后一战之后恰好一笔整金入账时自动入账（单候选自动核对）；
        //   多笔或含银/铜时保留为候选，待用户核对
        // - 找不到匹配记录时：有底薪回退到底薪值（推算值，注入"公告底薪"伪候选强制
        //   核对），无底薪收入记为 0（不虚高）
        // income_matched 表示是否命中真实收入记录，供副本完成判定使用；
        // income_time_sec 是命中工资的发放时间（秒），写入 data.incomeTime 作为
        // 「工资终结点」——后续扫描判定新场次时使用；未经核对的候选不能作为收入命中信号。
        all_income_records.sort_by_key(|(t, _)| *t);
        let last_jcl_sec = instance.last_jcl_time / 1000;
        // 拍卖主持人识别：底薪公告只采信主持人本人的播报，工资也由其发放。
        // 识别不到主持人（单人开团、插件转发等）时退回原有的全量播报口径。
        let auction_leader = detect_auction_leader(&preloaded_records, chatlog_start, chatlog_end);
        let leader_name = auction_leader.as_ref().map(|leader| leader.name.as_str());
        let salary_announcement =
            find_salary_announcement(&preloaded_records, chatlog_start, chatlog_end, leader_name);
        let salary_announce_sec = salary_announcement.as_ref().map(|a| a.time_sec);
        let base_salary = match (&salary_announcement, leader_name) {
            (Some(announcement), _) => {
                if base_salary != Some(announcement.salary) {
                    log::info!(
                        "[DropScanner] 底薪播报核验: 拍卖主持人={:?}, 播报底薪={} 金（原提取 {:?}）",
                        leader_name,
                        announcement.salary,
                        base_salary
                    );
                }
                Some(announcement.salary)
            }
            (None, Some(leader)) => {
                // 有主持人时，他人复述的「每人底薪」不作数；只有窗口内完全没有播报
                // 记录（消息缺少发送者前缀等）才沿用原提取结果。
                if find_salary_announcement(&preloaded_records, chatlog_start, chatlog_end, None)
                    .is_some()
                {
                    log::info!(
                        "[DropScanner] 底薪播报不是拍卖主持人({})所发，忽略该金额",
                        leader
                    );
                    None
                } else {
                    base_salary
                }
            }
            (None, None) => base_salary,
        };
        // 工资候选边界：
        // - 有底薪播报：只保留播报之后 10 分钟内到账的整金。底薪发布之前的收入是
        //   拍卖途中卖家所得或交易入账，太久之后的入账则是副本外的交易/邮件，
        //   都不是工资；即使窗口内没有候选也不回退，宁可待核对。
        // - 无底薪播报：以最后一条拍卖活动为界排除拍卖期间入账，同样只取结算后
        //   10 分钟内的整金；窗口为空时回退原候选集，避免工资先于尾部交易发放时漏记。
        let income_candidates: Vec<IncomeCandidate> = {
            let auction_end_sec =
                last_auction_activity_sec(&preloaded_records, chatlog_start, chatlog_end);
            let base_anchor_sec = last_jcl_sec.max(auction_end_sec.unwrap_or(last_jcl_sec));
            let wage_anchor_sec = salary_announce_sec
                .map(|announce_sec| base_anchor_sec.max(announce_sec))
                .unwrap_or(base_anchor_sec);
            let wage_deadline_sec = wage_anchor_sec + WAGE_INCOME_WINDOW_SECS;
            let filtered: Vec<IncomeCandidate> = income_candidates
                .iter()
                .filter(|candidate| {
                    candidate.time_sec > wage_anchor_sec && candidate.time_sec <= wage_deadline_sec
                })
                .cloned()
                .collect();
            if filtered.len() < income_candidates.len() {
                log::info!(
                    "[DropScanner] 工资候选边界: 锚点={}，截止={}（最后JCL={}, 拍卖结束={:?}, 底薪播报={:?}），排除 {} 笔，剩余 {} 笔",
                    wage_anchor_sec,
                    wage_deadline_sec,
                    last_jcl_sec,
                    auction_end_sec,
                    salary_announce_sec,
                    income_candidates.len() - filtered.len(),
                    filtered.len()
                );
            }
            if filtered.is_empty() && salary_announce_sec.is_none() {
                income_candidates
            } else {
                filtered
            }
        };
        // 无底薪公告时用全场拍卖购买汇总估算平均工资（作为候选过滤阈值，也用于
        // 战后没有整金候选时预填待核对收入）：购买/分配双方都必须是 JCL 中出现的
        // 参战角色，时间窗覆盖 [chatlog_start, 最后底薪播报（无则 chatlog_end)]。
        // 有底薪公告时公告值本身就是 平均工资，直接作为阈值，无需估算。
        // 分母取单份 JCL（一场 BOSS 战）的去重参战人数最大值：同一战斗里
        // 同队人数不可能超过副本人数上限（10 人本 ≤10、25 人本 ≤25），天然
        // 满足封顶要求。不能跨文件去重——中途换人会混入离场成员，让分母
        // 超过副本人数；也不能只依赖副本名，否则裸名 JCL（如 `武狱黑牢(636)`）
        // 会因人数取 0 而让估算链整体失效。
        // 开局前已死或开场 10 秒内死亡、且在 ≥2 份 JCL 中都出现的玩家是
        // 「老板」（全程躺门口不参战不分工资），从分母中扣除；老板仍保留在
        // 购买白名单里，因为老板会花钱拍装备。
        //
        // 触发条件用「窗口内存在拍卖成交或拍团追加消息」而不是「存在战后整金候选」：
        // 工资可能以带银/铜的零头方式到账，或在聊天记录里缺失，只看整金候选会
        // 让估算链完全跳过，导致这类场次收入恒为 0。
        let salary_estimate: Option<SalaryEstimate> = if base_salary.is_none() {
            let estimate_window_end_ms = salary_announce_sec
                .map(|sec| sec * 1000)
                .unwrap_or(chatlog_end);
            // 进本前追加（拍黑本/开团前赞助，公告在首场 JCL 之前）：回溯窗口
            // 下界不早于前一实例的估算窗上界（last_jcl + 2h），防止同一条追加
            // 在前一副本的窗内汇总与本副本的回溯中被重复计入。
            let pre_raid_lookback_start_sec = if instance_idx > 0 {
                let prev_last_jcl_sec = instance_last_jcl_times[instance_idx - 1] / 1000;
                (chatlog_start / 1000 - PRE_RAID_APPEND_LOOKBACK_SECS)
                    .max(prev_last_jcl_sec + 2 * 3600)
            } else {
                chatlog_start / 1000 - PRE_RAID_APPEND_LOOKBACK_SECS
            };
            let pre_raid_append_gold = estimate_pre_raid_appends(
                &preloaded_records,
                chatlog_start,
                pre_raid_lookback_start_sec,
                &instance.raid_display_name,
                raid_name,
            );
            // 二分定位估算窗 [chatlog_start, estimate_window_end_ms]，避免全量
            // 遍历预加载记录（全账号范围，一次遍历对每实例都是 O(N) 正则）。
            let est_lo = preloaded_records.partition_point(|r| r.time_sec < chatlog_start / 1000);
            let est_hi =
                preloaded_records.partition_point(|r| r.time_sec <= estimate_window_end_ms / 1000);
            let has_purchase_record = pre_raid_append_gold > 0
                || preloaded_records[est_lo..est_hi.max(est_lo)]
                    .iter()
                    .any(|record| {
                        record.identity_verified
                            && record.msg_type == "MSG_ROOM"
                            && (EXPENSE_MSG_RE.is_match(&record.text)
                                || APPEND_GOLD_RE.is_match(&record.text))
                    });
            if !has_purchase_record {
                None
            } else {
                let jcl_paths: Vec<PathBuf> = instance
                    .jcl_files
                    .iter()
                    .map(|file_name| combat_logs_dir.join(file_name))
                    .collect();
                let roster = match roster_cache.take() {
                    Some(cached) => cached,
                    None => extract_jcl_player_names_cached(&conn, &jcl_paths),
                };
                let member_count = estimate_member_count(
                    roster.max_single_file_players,
                    roster.confirmed_owners.len(),
                    &instance.raid_display_name,
                );
                if !roster.confirmed_owners.is_empty() && member_count > 0 {
                    let mut owners: Vec<&String> = roster.confirmed_owners.iter().collect();
                    owners.sort();
                    log::info!(
                        "[DropScanner] 估算分母扣除老板 {} 人: {:?}（≥2 份 JCL 开局前已死或开场 10 秒内死亡）",
                        owners.len(),
                        owners
                    );
                }
                if member_count > 0 {
                    let (mut total_income_gold, last_purchase_sec) =
                        estimate_raid_income_from_purchases(
                            &preloaded_records,
                            chatlog_start,
                            estimate_window_end_ms,
                            &roster.players,
                            &instance.raid_display_name,
                            raid_name,
                        );
                    // 进本前追加并入总收入（拍黑本/赞助先于首场战斗发生）。
                    total_income_gold += pre_raid_append_gold;
                    if pre_raid_append_gold > 0 {
                        log::info!(
                            "[DropScanner] 进本前追加资金 {} 金并入估算总收入（公告副本名匹配 {}）",
                            pre_raid_append_gold,
                            instance.raid_display_name
                        );
                    }
                    if total_income_gold > 0 {
                        let average_gold = total_income_gold / member_count;
                        if average_gold > 0 {
                            log::info!(
                                "[DropScanner] 购买汇总估算工资: 总收入 {} 金 ÷ {} 人(单份JCL最大参战人数) = 平均 {} 金（合格购买角色均来自 JCL）",
                                total_income_gold,
                                member_count,
                                average_gold
                            );
                            Some(SalaryEstimate {
                                average_gold,
                                last_purchase_sec,
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        } else {
            None
        };
        // 补贴推算：团长发放工资时可能先给特定成员发补贴（如团长补贴 = 总收入 5%），
        // 补贴从总收入扣除后再平分，实际到账必然小于公告底薪。只有这条路径允许
        // 「小于底薪」的到账被当作工资，不再用百分比容差。
        let subsidized_salary = match (base_salary, salary_announce_sec) {
            (Some(_), Some(announce_sec)) => {
                let window_end_sec = (announce_sec + 300).min(chatlog_end / 1000);
                log::debug!(
                    "[DropScanner] 补贴推算窗口: announce_sec={}, window_end_sec={}, chatlog_end={}",
                    announce_sec,
                    window_end_sec,
                    chatlog_end
                );
                let expected =
                    subsidized_income_per_member(&preloaded_records, announce_sec, window_end_sec);
                if let Some(expected) = expected {
                    log::info!(
                        "[DropScanner] 检测到拍团补贴分配，按（总收入 - 补贴）÷ 人数 推算每人实际到手 {} 金",
                        expected
                    );
                }
                expected
            }
            _ => None,
        };
        let (filtered_income_candidates, resolution) = filter_and_resolve_income(
            &income_candidates,
            last_jcl_sec,
            base_salary,
            salary_announce_sec,
            salary_estimate,
            subsidized_salary,
        );
        let total_gold = resolution.total_gold;
        let income_matched = resolution.income_matched;
        let income_review_required = resolution.income_review_required;
        let income_time_sec = resolution.income_time_sec;
        let post_jcl_income_count = income_candidates
            .iter()
            .filter(|candidate| candidate.time_sec > last_jcl_sec)
            .count();
        if income_review_required {
            match &resolution.salary_fallback_candidate {
                Some(pseudo) if pseudo.id.starts_with("salary-estimate-") => log::info!(
                    "[DropScanner] 战后无整金入账，收入预填拍卖估算工资并待核对: amount={}金, anchor={}",
                    pseudo.gold,
                    pseudo.time_sec
                ),
                Some(pseudo) => log::info!(
                    "[DropScanner] 有底薪公告但未匹配到实际到账，收入回退为公告底薪并待核对: amount={}金, announce_sec={}",
                    pseudo.gold,
                    pseudo.time_sec
                ),
                None => log::info!(
                    "[DropScanner] 收入候选需人工确认: last_jcl_sec={}, candidates={}",
                    last_jcl_sec,
                    post_jcl_income_count
                ),
            }
        } else if base_salary.is_none() && post_jcl_income_count == 1 {
            log::info!(
                "[DropScanner] 无底薪公告，最后一战后单笔整金入账自动入账: last_jcl_sec={}, amount={}金",
                last_jcl_sec,
                total_gold
            );
        }
        log::debug!(
            "[DropScanner] 收入汇总: 底薪={:?}, 其他收入总和={}, 最终收入={}, 支出={}, 收入记录数={}",
            base_salary,
            other_income,
            total_gold,
            total_expense,
            all_income_records.len()
        );

        // 过滤小怪 JCL 文件：只保留 BOSS 名在 raid_bosses 表中的 JCL 文件
        // （如"墨家机侍"、"狼牙士兵"、"须罗巨傀"等小怪 JCL 不出现在 jclFiles 中）
        let filtered_jcl_files: Vec<String> = instance
            .jcl_files
            .iter()
            .zip(instance.jcl_boss_names.iter())
            .filter(|(_, boss_name)| is_valid_boss(boss_name, raid_bosses))
            .map(|(file, _)| file.clone())
            .collect();

        log::debug!(
            "[DropScanner] JCL 过滤: 原始 {} 个, 过滤后 {} 个",
            instance.jcl_files.len(),
            filtered_jcl_files.len()
        );

        // 写入 records 表（使用数据库 UUID，而非茗伊数字 uid）
        // 副本完成判断：根据 BOSS 击杀数、底薪、进程状态、角色在线状态决定 status
        // - scanning：副本进行中，UI 锁定不可确认，等待后续扫描补充
        // - pending：副本已完成，UI 可确认
        let raid_complete = is_raid_complete(
            instance,
            raid_bosses,
            base_salary.is_some(),
            jx3_running,
            role_online,
            next_jcl_time.is_some(),
            income_matched,
            !drops.is_empty(),
        );
        let record_status = if raid_complete { "pending" } else { "scanning" };

        log::debug!(
            "[DropScanner] 副本完成判断: raid='{}', boss_kill={}/{}, boss_all_killed={}, has_salary={}, jx3_running={}, role_online={}, has_next_jcl={}, income_matched={}, has_drops={} -> status='{}'",
            instance.raid_display_name,
            instance.boss_kill_count,
            raid_bosses.len(),
            boss_all_killed,
            base_salary.is_some(),
            jx3_running,
            role_online,
            next_jcl_time.is_some(),
            income_matched,
            !drops.is_empty(),
            record_status
        );

        let role_id_opt: Option<String> = Some(db_identity.role_id.clone());
        let drops_vec: Vec<String> = drops.into_iter().collect();
        let mut review_income_candidates: Vec<IncomeCandidate> = if income_review_required {
            filtered_income_candidates
                .iter()
                .filter(|candidate| candidate.time_sec > last_jcl_sec)
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        // 工资推算伪候选（公告底薪回退 / 无底薪购买汇总估算）：注入确认弹窗
        // 强制用户核对，避免静默把推算值当真实到账入账。
        if let Some(pseudo) = resolution.salary_fallback_candidate {
            if !review_income_candidates.iter().any(|c| c.id == pseudo.id) {
                review_income_candidates.push(pseudo);
            }
        }

        if let Err(e) = upsert_raid_drop_record(
            &conn,
            instance,
            &drops_vec,
            &all_purchased_items,
            &boss_ids,
            &boss_names,
            &role_id_opt,
            &db_identity.role_name,
            &db_identity.server,
            &db_identity.region,
            raid_name,
            &instance.raid_display_name,
            total_gold,
            income_time_sec,
            &review_income_candidates,
            income_review_required,
            total_expense,
            &filtered_jcl_files,
            record_status,
            &preloaded_records,
        ) {
            log::error!(
                "[DropScanner] 写入记录失败: {} - {}",
                instance.raid_display_name,
                e
            );
            continue;
        }

        inserted_count += 1;
    }

    log::info!(
        "[DropScanner] 账号 {} 扫描完成，处理 {} 个副本实例",
        account_id,
        inserted_count
    );

    Ok(RaidScanOutcome {
        inserted_count: inserted_count + trial_inserted_count,
        trial_in_progress,
        unregistered_role: None,
    })
}

/// Tauri 命令：扫描指定账号的掉落记录
///
/// 使用 async + spawn_blocking 将耗时的文件扫描移到后台线程，
/// 避免阻塞 Tauri 主线程导致 UI 卡死。
///
/// 自动获取 JX3 进程状态和角色在线状态（基于 chatlog mtime），
/// 传递给 `scan_raid_drops_internal` 用于副本完成判断。
#[tauri::command]
pub async fn scan_raid_drops(account_id: String) -> Result<RaidScanOutcome, String> {
    tokio::task::spawn_blocking(move || {
        let game_dir = get_game_directory()?;
        let game_path = PathBuf::from(&game_dir);
        let accounts_base = game_path.join(MINGYI_ACCOUNTS_BASE_PATH);
        let account_dir_name = format!("{}@zhcn_hd", account_id);
        let account_dir = accounts_base.join(&account_dir_name);

        // 先完成一次真实的活跃检测。它会给截图捕获发布单实例 UID 或未知；
        // 本扫描只消费其后的场景信号，不从 info.jx3dat 猜测实时地图。
        let active_result =
            crate::mingyi::active_detector::detect_accounts_active_internal(&game_dir);

        // 与刚完成的活跃检测复用同一份进程会话，避免二次进程查询在切换瞬间
        // 产生与 UID 归属不一致的场景信号。
        let jx3_running = active_result.jx3_running;
        let process_start_ms = restart_catchup_since_ms(
            i64::try_from(active_result.jx3_start_time_unix)
                .unwrap_or(0)
                .saturating_mul(1_000),
        );

        // 基于 chatlog mtime 判断角色在线状态
        // 角色在线状态以本次活跃检测结果为准；检测结果缺少该角色时回退到 chatlog mtime
        let role_online = active_result
            .roles
            .iter()
            .find(|role| role.uid == account_id)
            .map(|role| role.is_online)
            .unwrap_or_else(|| is_role_online(&account_dir, jx3_running));

        scan_raid_drops_internal(
            &account_id,
            jx3_running,
            role_online,
            process_start_ms,
            0,
            0,
        )
    })
    .await
    .map_err(|e| format!("扫描线程异常: {}", e))?
}

/// 单个账号的扫描结果（用于批量扫描返回值）
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountScanResult {
    /// 茗伊账号 UID
    pub account_id: String,
    /// 是否扫描成功
    pub success: bool,
    /// 扫描到的副本实例数量（成功时）
    pub instance_count: Option<usize>,
    /// 本次扫描是否写入或补齐了子翻牌。与 `instance_count` 独立，后者始终只
    /// 代表父通关/副本记录变化，保持既有统计口径。
    #[serde(default)]
    pub trial_draws_changed: bool,
    /// 该账号正在打但尚未出终局的试炼（None 表示没有），仅用于 UI 提示。
    #[serde(default)]
    pub trial_in_progress: Option<trial::TrialInProgress>,
    /// 扫描到的角色名（批量实时扫描路径可提供，用于前端按角色定位；离线范围扫描为 None）。
    #[serde(default)]
    pub role_name: Option<String>,
    /// 扫描到的角色所在服务器（与 role_name 配套，用于前端匹配）。
    #[serde(default)]
    pub server: Option<String>,
    /// 角色身份未匹配成功（未登记 / 区服不一致）而整轮跳过的诊断信息。
    ///
    /// 有值时本账号**没有扫描任何文件**，`success` 为 false，
    /// 前端应把「未登记」和「扫描出错」分开提示。
    #[serde(default)]
    pub unregistered_role: Option<UnregisteredRoleInfo>,
    /// 失败原因（失败时）
    pub error: Option<String>,
}

/// 批量扫描的单个角色条目：在扫描结果外附带角色名与服务器，
/// 供命令层组装 `AccountScanResult` 时一并返回给前端。
pub struct BatchScanEntry {
    pub account_id: String,
    pub role_name: Option<String>,
    pub server: Option<String>,
    pub result: Result<RaidScanOutcome, String>,
}

/// 已扫描的 Recent 角色 UID 集合（内存态，每次应用启动重置）
///
/// Recent 角色表示本次会话登录过但已切换走/下线，不会再产生新 JCL，
/// 因此只需扫描一次。Active 角色可能正在打本，需要每次轮询都扫描。
///
/// 当 Recent 角色重新变为 Active（玩家切回该角色）时，从集合中移除，
/// 这样下次变为 Recent 时会重新扫描一次。
static SCANNED_RECENT_UIDS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn scanned_recent_uids() -> &'static Mutex<HashSet<String>> {
    SCANNED_RECENT_UIDS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 批量扫描所有活跃角色的掉落记录
///
/// 使用 `active_detector::detect_accounts_active_internal` 的活跃检测结果，
/// 只扫描本次 JX3 会话期间登录过的角色（`is_recently_active()` = Active 或 Recent），
/// 不扫描历史会话的 Idle 账号。
///
/// 扫描策略：
/// - **Active 角色**：每次轮询都扫描（可能正在打本，会产生新 JCL）
/// - **Recent 角色**：只扫描一次（已切换走，不会产生新 JCL），扫描后记入 `SCANNED_RECENT_UIDS`
///   当 Recent 角色重新变为 Active 时，从集合中移除，下次变为 Recent 时会重新扫描
///
/// 活跃检测信号（与前端 useActivePoller 一致）：
/// - info.jx3dat 登录写入
/// - userdata.db 持续更新
/// - chat_log 目录 mtime
/// - gkp 目录 mtime
/// - combat_logs 目录 mtime
///
/// 副本完成判断依赖两个外部信号：
/// - `jx3_running`: 整个批量扫描共用，来自 JX3 进程状态
/// - `role_online`: 每个账号独立计算，基于该账号 chatlog 最新 mtime（5 分钟阈值）
pub fn scan_all_active_raid_drops_internal() -> Result<Vec<BatchScanEntry>, String> {
    let scan_started_at_outer = std::time::Instant::now();
    let game_dir_outer = get_game_directory()?;

    // 1. 调用 active_detector 获取活跃检测结果
    let active_result_outer =
        crate::mingyi::active_detector::detect_accounts_active_internal(&game_dir_outer);
    if !active_result_outer.jx3_running {
        return Err("JX3 进程未运行".to_string());
    }

    // cutoff_ms：本次 JX3 启动时间（毫秒）
    // 轮询只在 JX3 运行时触发，jx3_start_time_unix 必然存在
    let cutoff_ms = (active_result_outer.jx3_start_time_unix as i64) * 1000;

    // 预加载副本配置（复核阶段和本次会话扫描共用）
    let preloaded_raids_outer: Option<Vec<RaidEntry>> = match db::init_db() {
        Ok(conn) => match get_cached_raids(&conn) {
            Ok(raids) => {
                log::info!(
                    "[DropScanner] 预加载副本配置完成，共 {} 个副本，将复用于复核和扫描",
                    raids.len()
                );
                Some(raids)
            }
            Err(e) => {
                log::warn!(
                    "[DropScanner] 预加载副本配置失败，降级为每账号独立加载: {}",
                    e
                );
                None
            }
        },
        Err(e) => {
            log::warn!(
                "[DropScanner] 预热数据库连接失败，降级为每账号独立加载: {}",
                e
            );
            None
        }
    };

    // ===== 复核阶段：处理历史遗留记录 =====
    let verify_started_at = std::time::Instant::now();
    let verify_result = verify_stale_records(
        cutoff_ms,
        &game_dir_outer,
        preloaded_raids_outer.as_deref(),
        &active_result_outer,
    );
    match &verify_result {
        Ok(stats) => {
            if stats.total > 0 {
                log::info!(
                    "[DropScanner] 复核阶段完成：共 {} 条, 翻转/补充 {} 条, 保留原数据 {} 条, 保留原状 {} 条, 失败 {} 条, 耗时 {}ms",
                    stats.total, stats.flipped, stats.preserved, stats.kept, stats.failed,
                    verify_started_at.elapsed().as_millis()
                );
            }
        }
        Err(e) => {
            log::warn!("[DropScanner] 复核阶段失败，继续本次会话扫描: {}", e);
        }
    }
    // ===== 复核阶段结束 =====

    // 委托给内部实现，避免重复 active_detector 调用
    scan_all_active_raid_drops_internal_impl(
        game_dir_outer,
        active_result_outer,
        preloaded_raids_outer.as_deref(),
        scan_started_at_outer,
    )
}

/// 检测游戏进程重启，返回本周期实时扫描应使用的 mtime 下限。
///
/// 实时轮询只扫 mtime >= 进程启动时间的 JCL。游戏崩溃重启后，重启间隙落盘的
/// 孤儿 JCL（崩溃前最后一战）mtime 早于新进程启动，会被永久挡在扫描之外；而
/// 游戏关闭后活跃角色列表清空，同样没有自动补扫窗口（2026-12-02 唐枫漠：老一
/// 22:39:51 落盘、22:39:58 崩溃重启，live 永久漏扫）。因此记录上次见到的进程
/// 启动时间：一旦变化（崩溃重启、管理器启动时游戏已在运行、管理器自身重启），
/// 本周期把 mtime 下限放开为 0，用 CD 窗口兜底整窗补扫一次。已确认/已拒绝的
/// 记录由 upsert 的 CD 窗口查询跳过，pending 记录由并集合并，不会重复建记录。
fn restart_catchup_since_ms(process_start_ms: i64) -> i64 {
    static LAST_SEEN_PROCESS_START_MS: AtomicI64 = AtomicI64::new(0);
    let normalized = process_start_ms.max(0);
    let last_seen = LAST_SEEN_PROCESS_START_MS.swap(normalized, Ordering::Relaxed);
    if normalized > 0 && normalized != last_seen {
        log::info!(
            "[DropScanner] 检测到游戏进程启动时间变化（上次 {}, 本次 {}），本周期放开 mtime 过滤补扫重启间隙",
            last_seen,
            normalized
        );
        0
    } else {
        normalized
    }
}

/// `scan_all_active_raid_drops_internal` 的内部实现
///
/// 接收外部已获取的 active_result 和 preloaded_raids，避免复核阶段重复调用。
fn scan_all_active_raid_drops_internal_impl(
    game_dir: String,
    active_result: crate::mingyi::active_detector::BatchActiveResult,
    preloaded_raids: Option<&[RaidEntry]>,
    scan_started_at: std::time::Instant,
) -> Result<Vec<BatchScanEntry>, String> {
    let jx3_running = active_result.jx3_running;

    // 从 active_result 获取进程启动时间（用于过滤 JCL 文件，只扫描本次会话产生的）
    // 直接使用 UNIX 时间戳，避免 RFC3339 字符串往返解析导致的 0 值问题
    let process_start_ms = (active_result.jx3_start_time_unix as i64) * 1000;

    // 计算当前 CD 窗口（本周一 07:00 ~ 下周一 07:00），
    // 作为 start_ms/end_ms 传入 scan_jcl_files 的日期前缀 + 精确时间过滤，
    // 即使 process_start_ms 过滤因故失效，CD 窗口仍能拦截历史 JCL 文件
    let now_ms = chrono::Local::now().timestamp_millis();
    let (cd_start_ms, cd_end_ms) = calculate_cd_window(now_ms, false);

    // 进程重启检测周期放在日志之后：补扫周期只影响传给扫描器的 mtime 下限，
    // 诊断日志仍如实展示进程自身的启动时间。
    let scan_process_start_ms = restart_catchup_since_ms(process_start_ms);

    log::info!(
        "[DropScanner] 批量扫描: JX3 启动时间={}, process_start_ms={}, CD窗口=[{},{}], 检测到 {} 个角色",
        active_result.jx3_start_time.as_deref().unwrap_or("未知"),
        process_start_ms,
        cd_start_ms,
        cd_end_ms,
        active_result.roles.len()
    );

    // 2. 筛选本次会话登录过的角色（Active 或 Recent），不扫描 Idle 账号
    let active_roles: Vec<&crate::mingyi::active_detector::RoleActiveState> = active_result
        .roles
        .iter()
        .filter(|r| r.is_recently_active)
        .collect();

    // 获取已扫描 Recent UID 集合，用于跳过已扫描的 Recent 角色
    let mut scanned_set = scanned_recent_uids()
        .lock()
        .map_err(|e| format!("锁定 scanned_recent_uids 失败: {}", e))?;

    // 统计 Active 和 Recent 角色数量
    // 用 role.is_online 字段（被 active_detector 重排序设为 false for Recent），
    // 而非 active_level.is_online() 方法（对 Recent 也返回 true）
    let active_count = active_roles.iter().filter(|r| r.is_online).count();
    let recent_count = active_roles.len() - active_count;

    // 统计需要跳过的 Recent 角色数量
    let skipped_recent = active_roles
        .iter()
        .filter(|r| !r.is_online && scanned_set.contains(&r.uid))
        .count();

    log::info!(
        "[DropScanner] 活跃角色 {} 个（Active={}, Recent={}），跳过已扫描 Recent={}，Idle 角色已跳过",
        active_roles.len(),
        active_count,
        recent_count,
        skipped_recent
    );

    // 3. 对每个活跃角色执行扫描
    let mut results: Vec<BatchScanEntry> = Vec::new();
    let game_path = PathBuf::from(&game_dir);
    let accounts_base = game_path.join(MINGYI_ACCOUNTS_BASE_PATH);

    for role in active_roles {
        let uid = &role.uid;
        let account_dir = accounts_base.join(format!("{}@zhcn_hd", uid));
        let is_active = role.is_online;

        // Recent 角色通常只扫描一次；但若它刚切走时已有终局、ChatLog 仍可能在
        // 十五分钟翻牌窗口内迟到，必须继续只读补扫该角色自己的近期聊天库。
        // Active 角色每次都扫描，并从已扫描集合中移除（以便后续变为 Recent 时重新扫描）
        if !is_active {
            let trial_cache_scope = account_dir.to_string_lossy().into_owned();
            let has_pending_trial_receipts = !trial_candidates_for_scan(
                true,
                &trial_cache_scope,
                &[],
                chrono::Utc::now().timestamp_millis(),
            )
            .is_empty();
            if scanned_set.contains(uid) && !has_pending_trial_receipts {
                log::info!(
                    "[DropScanner] 跳过已扫描的 Recent 角色: uid={}, name={}",
                    uid,
                    role.role_name
                );
                continue;
            } else if has_pending_trial_receipts {
                log::debug!(
                    "[DropScanner] Recent 角色 {} 保留试炼翻牌延迟入包补扫窗口",
                    uid
                );
            }
        } else {
            // Active 角色从已扫描集合中移除（玩家切回了该角色）
            scanned_set.remove(uid);
        }

        // 角色在线状态以活跃检测结果为准（per-role）：
        // Active = 当前登录角色；Recent/Idle = 已切走或已下线，不能因为客户端还开着
        // 就把这个角色的副本记录继续当成"进行中"。
        let role_online = role.is_online;

        log::info!(
            "[DropScanner] 扫描活跃角色: uid={}, name={}, server={}, active_level={:?}, role_online={}",
            uid,
            role.role_name,
            role.server,
            role.active_level,
            role_online
        );

        // 传入预加载的 raids，跳过 scan_raid_drops_with_raids 内部的 init_db + get_cached_raids 调用
        let result = scan_raid_drops_with_raids(
            uid,
            jx3_running,
            role_online,
            scan_process_start_ms,
            cd_start_ms,
            cd_end_ms,
            preloaded_raids,
            None, // 批量路径：区间覆盖整个 CD 窗口，可自行观察到后续 JCL
        );
        results.push(BatchScanEntry {
            account_id: uid.clone(),
            // 角色名/服务器用于前端把「试炼进行中」匹配到概览表对应角色行；
            // 名字可能为空（如 OwnerInfo 缺行），此时前端退化为不匹配。
            role_name: (!role.role_name.trim().is_empty()).then(|| role.role_name.clone()),
            server: (!role.server.trim().is_empty()).then(|| role.server.clone()),
            result,
        });

        // Recent 角色扫描完成后记入集合，后续轮询跳过
        if !is_active {
            scanned_set.insert(uid.clone());
        }
    }

    // 角色身份未匹配的账号既没扫到东西、也不是程序出错，单独统计；
    // 否则它会被计进「成功」，用户在「成功 72，失败 0」里永远看不到问题。
    let unregistered_count = results
        .iter()
        .filter(|entry| {
            entry
                .result
                .as_ref()
                .ok()
                .map(|outcome| outcome.unregistered_role.is_some())
                .unwrap_or(false)
        })
        .count();
    let success_count =
        results.iter().filter(|entry| entry.result.is_ok()).count() - unregistered_count;
    let failed_count = results.len() - success_count - unregistered_count;
    let total_instances: usize = results
        .iter()
        .filter_map(|entry| {
            entry
                .result
                .as_ref()
                .ok()
                .map(|outcome| outcome.inserted_count)
        })
        .sum();
    let elapsed_ms = scan_started_at.elapsed().as_millis();

    log::info!(
        "[DropScanner] 批量扫描完成：活跃角色 {} 个（成功 {}，失败 {}，角色未匹配 {}），副本实例 {} 个，耗时 {}ms",
        results.len(),
        success_count,
        failed_count,
        unregistered_count,
        total_instances,
        elapsed_ms
    );
    Ok(results)
}

/// 待复核的历史记录（status='scanning' 或 无掉落无工资的 pending）
struct StaleRecord {
    id: String,
    account_id: String,
    data: String,
    drops: String,
    // record_date 为副本开始时间（INTEGER 毫秒），用于查询筛选；
    // 复核逻辑当前不直接读取（保留用于未来扩展）
    #[allow(dead_code)]
    record_date: i64,
    status: String,
}

/// 查询需要复核的历史记录
///
/// 复核范围：
/// - `status='scanning'`：上次会话未收尾的副本，需判定是否已结束
/// - `status='pending' AND drops='[]' AND goldIncome=0`：孤儿 pending 记录，需补充掉落/工资
///
/// 通过 `record_date < cutoff_ms` 隔离本次 JX3 会话产生的记录（交给原轮询逻辑）。
/// 通过 `record_date >= stale_floor_ms`（7 天前）排除过期记录——
/// 超过 7 天的记录已在上游直接翻转 pending（扫描完成），无需重扫。
///
/// 为什么用 record_date 而非 created_at：
/// - `record_date` 为 INTEGER 毫秒，与 cutoff_ms 类型匹配，比较语义正确
/// - `created_at` 为 TEXT (ISO 8601 字符串)，与 INTEGER 比较时 SQLite 做字典序比较，
///   导致 "2026-08-03..." > "1723376400000"（'2' > '1'），历史记录永远进不了复核
/// - `record_date` 在 INSERT 时必有值；`created_at` 在 V14 迁移未回填旧记录，可能为 NULL
/// - 现有 `idx_records_pending(status, record_date DESC)` 复合索引完美匹配查询模式
fn query_stale_records_for_verify(
    conn: &Connection,
    cutoff_ms: i64,
    stale_floor_ms: i64,
) -> Result<Vec<StaleRecord>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, account_id, data, drops, record_date, status FROM records
             WHERE record_date < ?1 AND record_date >= ?2 AND (
               status = 'scanning'
               OR (status = 'pending' AND drops = '[]' AND json_extract(data, '$.goldIncome') = 0)
             )",
        )
        .map_err(|e| format!("查询待复核记录失败: {}", e))?;

    let records = stmt
        .query_map(params![cutoff_ms, stale_floor_ms], |row| {
            Ok(StaleRecord {
                id: row.get(0)?,
                account_id: row.get(1)?,
                data: row.get(2)?,
                drops: row.get(3)?,
                record_date: row.get(4)?,
                status: row.get(5)?,
            })
        })
        .map_err(|e| format!("遍历待复核记录失败: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    Ok(records)
}

/// 复核阶段统计
struct VerifyStats {
    /// 待复核记录总数
    total: usize,
    /// scanning→pending 或 pending 补充了数据
    flipped: usize,
    /// 新扫描未识别到掉落/工资，保留了原数据（仅 scanning 翻转 status）
    preserved: usize,
    /// 保留原状（pending 空记录仍空，或 scanning 仍 scanning）
    kept: usize,
    /// 复核失败的记录数
    failed: usize,
}

/// 单条记录复核结果
#[derive(Debug)]
enum VerifyOutcome {
    /// scanning→pending 或 pending 补充了数据
    Flipped,
    /// 新扫描未识别到掉落/工资，保留了原数据
    PreservedOriginal,
    /// 保留原状（无变化）
    Kept,
}

/// 超过 7 天的 scanning 记录直接翻转为 pending（扫描完成）
///
/// 副本"过期"阈值（RAID_STALE_THRESHOLD_MS）是 6 小时，超过 7 天几乎肯定是异常数据，
/// 无需重扫（JCL/chatlog 大概率已不可用），保留原 data/drops 仅改状态。
/// 返回翻转的记录数。
fn flip_expired_scanning_records(conn: &Connection) -> Result<usize, String> {
    let seven_days_ago_ms: i64 = chrono::Local::now().timestamp_millis() - 7 * 24 * 3600 * 1000;
    let timestamp = db::get_local_timestamp();
    conn.execute(
        "UPDATE records SET status = 'pending', updated_at = ?1 \
         WHERE status = 'scanning' AND record_date < ?2",
        rusqlite::params![timestamp, seven_days_ago_ms],
    )
    .map_err(|e| format!("翻转过期 scanning 记录失败: {}", e))
}

/// 打印 JCL 缓存现场快照（表行数 + 数据库文件大小 / mtime）。
///
/// 用于区分「缓存被代码清空」与「数据库文件被外部替换」这两种情况：
/// 后者会表现为行数归零、文件尺寸与目录里的备份副本完全一致、且没有任何清空日志。
pub fn log_jcl_cache_snapshot(context: &str) {
    let conn = match db::init_db() {
        Ok(conn) => conn,
        Err(e) => {
            log::warn!("[DropScanner] {} 读取 JCL 缓存现场失败: {}", context, e);
            return;
        }
    };
    let rows = count_jcl_cache_rows(&conn);
    drop(conn);
    match db::get_db_path() {
        Ok(path) => {
            let meta = std::fs::metadata(&path).ok();
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let mtime = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .map(|t| {
                    chrono::DateTime::<chrono::Local>::from(t)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_else(|| "未知".to_string());
            log::info!(
                "[DropScanner] {} JCL 缓存现场: 表内 {} 行，数据库 {} 字节，mtime {}",
                context,
                rows,
                size,
                mtime
            );
        }
        Err(e) => log::info!(
            "[DropScanner] {} JCL 缓存现场: 表内 {} 行（读取数据库路径失败: {}）",
            context,
            rows,
            e
        ),
    }
}

/// 不依赖游戏运行状态的兜底翻转入口（7 天阈值）。
///
/// 此前 `flip_expired_scanning_records` 只在 `verify_stale_records` 里调用，
/// 而 `verify_stale_records` 的唯一调用点 `scan_all_active_raid_drops_internal`
/// 开头就有 `if !jx3_running { return Err("JX3 进程未运行") }`，
/// 因此游戏一关，卡在 scanning 的记录就再没有任何翻转机会，
/// 界面上会长期显示「扫描中」（用户实测遇到过）。
///
/// 现在在每次「扫描本周」开始时跑一次，保证游戏没开也能收敛。
pub fn settle_stale_scanning_records() {
    let conn = match db::init_db() {
        Ok(conn) => conn,
        Err(e) => {
            log::warn!(
                "[DropScanner] 兜底翻转过期 scanning 记录失败（数据库不可用）: {}",
                e
            );
            return;
        }
    };
    match flip_expired_scanning_records(&conn) {
        Ok(0) => log::debug!("[DropScanner] 无超过 7 天的 scanning 记录需要翻转"),
        Ok(flipped) => log::info!(
            "[DropScanner] {} 条超过 7 天的 scanning 记录已直接标记为扫描完成（pending）",
            flipped
        ),
        Err(e) => log::warn!("[DropScanner] 兜底翻转过期 scanning 记录失败: {}", e),
    }
}

/// 不加时间阈值，把当前所有 scanning 记录翻成 pending。
///
/// 用于应用启动时收敛「上一轮扫描被中断」的残留状态：应用重启意味着扫描流程
/// 已结束、内存里的进度也丢了，这条记录不可能再自行走到完成。只改状态，
/// 不动 data/drops，用户可在待确认列表里自行确认或拒绝。
/// 返回翻转的记录数。
fn flip_all_scanning_records(conn: &Connection) -> Result<usize, String> {
    let timestamp = db::get_local_timestamp();
    conn.execute(
        "UPDATE records SET status = 'pending', updated_at = ?1 WHERE status = 'scanning'",
        rusqlite::params![timestamp],
    )
    .map_err(|e| format!("翻转残留 scanning 记录失败: {}", e))
}

/// 应用启动时翻转全部残留的 scanning 记录。
///
/// 应用重新启动意味着上一次扫描流程被中断，「扫描中」这个中间状态不可能再
/// 自行走到完成：扫描已结束、内存里的进度也丢了。若继续留在 scanning，
/// 界面上会长期显示「扫描中」且按钮不可用（用户反馈：关掉游戏后一直卡着）。
///
/// 这里不加时间阈值直接翻成 pending，把决定权交给用户确认或拒绝；
/// 只改状态不动 data/drops，不会丢失已识别的内容。
pub fn flip_interrupted_scanning_records() {
    let conn = match db::init_db() {
        Ok(conn) => conn,
        Err(e) => {
            log::warn!(
                "[DropScanner] 启动时翻转 scanning 记录失败（数据库不可用）: {}",
                e
            );
            return;
        }
    };
    match flip_all_scanning_records(&conn) {
        Ok(0) => log::debug!("[DropScanner] 启动时无遗留的 scanning 记录"),
        Ok(flipped) => log::info!(
            "[DropScanner] 启动时发现 {} 条上次未完成的 scanning 记录，已转为待确认（pending）",
            flipped
        ),
        Err(e) => log::warn!("[DropScanner] 启动时翻转 scanning 记录失败: {}", e),
    }
}

/// 复核历史遗留记录的入口函数
///
/// 在 `scan_all_active_raid_drops_internal` 的本次会话扫描之前调用。
/// 对每条历史记录复用 `scan_raid_drops_with_raids` 重扫其副本实例时间范围，
/// 并采用"按需保留原数据"策略防止数据丢失。
///
/// - `cutoff_ms`：本次 JX3 启动时间（毫秒），只复核 `record_date < cutoff_ms` 的记录
/// - `game_dir`：游戏目录
/// - `preloaded_raids`：预加载的副本配置（与本次会话扫描共用）
/// - `active_result`：active_detector 扫描结果，复用以避免重复扫描游戏目录。
///   仅用 `roles` 字段构建 `(role_name, server) -> uid` 的查找表。
///
/// 性能与兜底：
/// - 7 天前的 scanning 记录直接翻转为 pending（扫描完成），进入用户确认流程
/// - 单次复核成本 O(stale_records)，不再遍历全部 130+ 账号目录
fn verify_stale_records(
    cutoff_ms: i64,
    game_dir: &str,
    preloaded_raids: Option<&[RaidEntry]>,
    active_result: &crate::mingyi::active_detector::BatchActiveResult,
) -> Result<VerifyStats, String> {
    let conn = db::init_db()?;

    // 兜底：超过 7 天的 scanning 记录直接翻转 pending（扫描完成），交给用户确认
    let expired = flip_expired_scanning_records(&conn)?;
    let seven_days_ago_ms: i64 = chrono::Local::now().timestamp_millis() - 7 * 24 * 3600 * 1000;
    if expired > 0 {
        log::info!(
            "[DropScanner] {} 条超过 7 天的 scanning 记录已直接标记为扫描完成（pending）",
            expired
        );
    }

    let stale_records = query_stale_records_for_verify(&conn, cutoff_ms, seven_days_ago_ms)?;
    drop(conn);

    // 从 active_result 构建 (role_name, server) -> uid 查找表
    // 避免对每条 scanning 记录都遍历游戏目录、读 info.jx3dat
    let mut uid_map: HashMap<(String, String), String> = HashMap::new();
    for role in &active_result.roles {
        let key = (role.role_name.trim().to_string(), role.server.clone());
        // 重复 (role_name, server) 时记录首个，避免歧义日志
        uid_map.entry(key).or_insert_with(|| role.uid.clone());
    }
    log::debug!(
        "[DropScanner] 复用 active_detector 结果构建 uid_map: {} 个账号",
        uid_map.len()
    );

    // uid -> 当前是否在线（per-role，Recent/Idle 均为 false）。
    // 复核历史记录时不能因为客户端还开着就把已切走/下线的角色当成在线。
    let role_online_map: HashMap<String, bool> = active_result
        .roles
        .iter()
        .map(|role| (role.uid.clone(), role.is_online))
        .collect();

    if stale_records.is_empty() {
        return Ok(VerifyStats {
            total: 0,
            flipped: 0,
            preserved: 0,
            kept: 0,
            failed: 0,
        });
    }

    log::info!(
        "[DropScanner] 轮询开始：发现 {} 条历史记录待复核",
        stale_records.len()
    );

    let game_path = PathBuf::from(game_dir);
    let accounts_base = game_path.join(MINGYI_ACCOUNTS_BASE_PATH);

    let mut stats = VerifyStats {
        total: stale_records.len(),
        flipped: 0,
        preserved: 0,
        kept: 0,
        failed: 0,
    };

    for record in &stale_records {
        match verify_single_record(
            record,
            &accounts_base,
            preloaded_raids,
            &uid_map,
            &role_online_map,
        ) {
            Ok(VerifyOutcome::Flipped) => stats.flipped += 1,
            Ok(VerifyOutcome::PreservedOriginal) => stats.preserved += 1,
            Ok(VerifyOutcome::Kept) => stats.kept += 1,
            Err(e) => {
                log::warn!("[DropScanner] 复核记录 [{}] 失败: {}", record.id, e);
                stats.failed += 1;
            }
        }
    }

    Ok(stats)
}

/// 从内存 uid_map 查找茗伊 uid
///
/// 查找顺序：
/// 1. 精确匹配 `(role_name, server)`
/// 2. 回退：去除空格后比较（游戏名字不允许包含空格，解析侧可能引入空格）
fn lookup_mingyi_uid(
    uid_map: &HashMap<(String, String), String>,
    role_name: &str,
    server: &str,
) -> Option<String> {
    if let Some(uid) = uid_map.get(&(role_name.to_string(), server.to_string())) {
        return Some(uid.clone());
    }
    // 回退：去除空格后比较（含全角空格）
    let strip = |s: &str| s.replace([' ', '\u{3000}'], "");
    let target_name = strip(role_name);
    let target_server = strip(server);
    uid_map
        .iter()
        .find(|((n, s), _)| strip(n) == target_name && strip(s) == target_server)
        .map(|(_, v)| v.clone())
}

/// 无法定位茗伊账号目录时的兜底：直接将记录标记为扫描完成（status='pending'）
///
/// 适用场景：uid_map 查不到映射（如角色已删、active_detector 未识别）、账号目录不存在。
/// 保留原 data/drops 仅改状态，交给用户在 UI 确认或删除。
fn mark_record_scan_complete(record: &StaleRecord, reason: &str) -> Result<VerifyOutcome, String> {
    let conn = db::init_db()?;
    mark_record_scan_complete_with_conn(&conn, record, reason)
}

/// [`mark_record_scan_complete`] 的连接参数化版本，便于测试注入临时数据库
fn mark_record_scan_complete_with_conn(
    conn: &Connection,
    record: &StaleRecord,
    reason: &str,
) -> Result<VerifyOutcome, String> {
    let now_ms = chrono::Local::now().timestamp_millis();
    conn.execute(
        "UPDATE records SET status = 'pending', updated_at = ?1 WHERE id = ?2",
        params![now_ms, &record.id],
    )
    .map_err(|e| format!("标记扫描完成失败: {}", e))?;

    log::info!(
        "[DropScanner] 复核记录 [{}]: {}，直接标记为扫描完成（pending），保留原数据",
        record.id,
        reason
    );
    Ok(VerifyOutcome::Flipped)
}

/// 复核单条历史记录
///
/// 流程：
/// 1. 保存原记录的 data/drops（用于按需保留）
/// 2. 从 data 字段解析副本实例时间范围
/// 3. 动态计算 scan_end_ms（有下一个 JCL 用 next_jcl_time，否则 last_jcl_time + 2h）
/// 4. 调用 scan_raid_drops_with_raids 重扫（process_start_ms=0 绕过 mtime 过滤）
/// 5. 比较新旧数据，新扫描未识别到掉落/工资但原记录有 → 恢复原 data/drops，只改 status
/// 6. 否则接受 upsert 的结果
///
/// `uid_map`：`(role_name, server) -> 茗伊 uid` 查找表（来自 active_detector 内存结果）。
/// records 表的 account_id 是 UUID，不能直接用于拼接 `{uid}@zhcn_hd` 目录；
/// uid 不存数据库，运行时通过记录 data JSON 中的 roleName/server 查回茗伊 uid。
fn verify_single_record(
    record: &StaleRecord,
    accounts_base: &Path,
    preloaded_raids: Option<&[RaidEntry]>,
    uid_map: &HashMap<(String, String), String>,
    role_online_map: &HashMap<String, bool>,
) -> Result<VerifyOutcome, String> {
    // 1. 保存原记录的 data 和 drops（用于按需保留）
    let original_data = record.data.clone();
    let original_drops = record.drops.clone();
    let original_has_data = has_drops_or_salary(&original_data, &original_drops);
    let was_scanning = record.status == "scanning";

    // 2. 解析 data 字段
    let data: serde_json::Value =
        serde_json::from_str(&record.data).map_err(|e| format!("解析 data JSON 失败: {}", e))?;

    let scan_start_ms = data["date"].as_i64().unwrap_or(0);
    if scan_start_ms == 0 {
        return Err("data.date 为 0，无法确定扫描起始时间".to_string());
    }

    // 3. 从 jclFiles 解析 last_jcl_time（成功击杀 JCL 的最大时间戳）
    let last_jcl_time = data["jclFiles"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .filter_map(|f| f.as_str())
                .filter_map(|name| parse_jcl_filename(name).map(|j| j.timestamp))
                .max()
        })
        .unwrap_or(scan_start_ms);

    // 3.5 通过 data 中的 roleName/server 从内存 uid_map 查回茗伊 uid
    //     records.account_id 是 UUID，无法直接定位茗伊账号目录；
    //     uid 不存数据库，运行时由 active_detector 的内存结果提供映射
    let role_name = data["roleName"].as_str().unwrap_or("").trim().to_string();
    let server = data["server"].as_str().unwrap_or("").trim().to_string();
    let mingyi_uid = match lookup_mingyi_uid(uid_map, &role_name, &server) {
        Some(uid) => uid,
        None => {
            // 查不到映射：不再报错跳过，直接标记扫描完成，交给用户确认
            return mark_record_scan_complete(
                record,
                &format!(
                    "无法映射角色到茗伊账号（roleName={}, server={}）",
                    role_name, server
                ),
            );
        }
    };

    // 4. 查找下一个 JCL 时间戳
    let account_dir = accounts_base.join(format!("{}@zhcn_hd", mingyi_uid));
    if !account_dir.exists() {
        return mark_record_scan_complete(
            record,
            &format!("茗伊账号目录不存在: {}", account_dir.display()),
        );
    }

    let next_jcl_time = find_next_jcl_time_after(&account_dir, last_jcl_time)?;

    // 5. 动态计算 scan_end_ms
    // - 有下一个 JCL → 副本已切换，scan 范围到切换点即可
    // - 无下一个 JCL → 最后一个实例，+2h 兜底工资记录（chatlog flush 延迟）
    let scan_end_ms = if let Some(next_t) = next_jcl_time {
        next_t
    } else {
        last_jcl_time + 2 * 3600 * 1000
    };

    log::info!(
        "[DropScanner] 复核记录 [{}]: account(uuid)={}, mingyi_uid={}, status={}, scan_range=[{},{}], next_jcl={:?}",
        record.id,
        record.account_id,
        mingyi_uid,
        record.status,
        scan_start_ms,
        scan_end_ms,
        next_jcl_time
            .map(|t| t.to_string())
            .unwrap_or_else(|| "None".to_string())
    );

    // 6. 复用 scan_raid_drops_with_raids 重扫
    // - jx3_running=true：复核只在 JX3 运行时触发
    // - role_online：以活跃检测的 per-role 在线状态为准，缺失时回退 chatlog mtime
    // - process_start_ms=0：绕过 mtime 过滤，必须扫到历史 JCL
    // - account_id 传茗伊 uid（函数内部按 `{uid}@zhcn_hd` 定位账号目录，
    //   并通过 roles 表将 uid 换回 UUID 写入 records）
    // - known_next_jcl_time=next_jcl_time：scan_end_ms 恰好等于该值，而扫描区间上界是
    //   开区间，该 JCL 不会进入扫描结果；必须显式传入才能让 has_next_jcl（条件 6）
    //   与 chatlog 窗口截断拿到"副本已切换"信号
    let role_online = role_online_map
        .get(&mingyi_uid)
        .copied()
        .unwrap_or_else(|| is_role_online(&account_dir, true));
    let result = scan_raid_drops_with_raids(
        &mingyi_uid,
        true, // jx3_running
        role_online,
        0, // process_start_ms=0，绕过 mtime 过滤
        scan_start_ms,
        scan_end_ms,
        preloaded_raids,
        next_jcl_time,
    );

    match result {
        Ok(_instance_count) => {
            // 7. 扫描后查询新记录的 data、drops、status
            let conn = db::init_db()?;
            let row_result: rusqlite::Result<(String, String, String)> = conn.query_row(
                "SELECT data, drops, status FROM records WHERE id = ?1",
                params![&record.id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            );

            match row_result {
                Ok((new_data, new_drops, new_status)) => {
                    let new_has_data = has_drops_or_salary(&new_data, &new_drops);

                    // 8. 按需保留原数据
                    //    新扫描未识别到掉落/工资，但原记录有 → 恢复原 data/drops，只改 status
                    if !new_has_data && original_has_data {
                        let now_ms = chrono::Local::now().timestamp_millis();
                        // 对于 scanning 记录，翻转 status='pending'
                        // 对于 pending 记录，status 保持 'pending'（恢复原数据即可）
                        conn.execute(
                            "UPDATE records SET data = ?1, drops = ?2, status = ?3, updated_at = ?4 WHERE id = ?5",
                            params![original_data, original_drops, "pending", now_ms, &record.id],
                        )
                        .map_err(|e| format!("恢复原数据失败: {}", e))?;

                        log::info!(
                            "[DropScanner] 复核记录 [{}]: 新扫描未识别到掉落/工资，保留原数据，status='pending'",
                            record.id
                        );
                        return Ok(VerifyOutcome::PreservedOriginal);
                    }

                    // 9. 新扫描有数据或原记录也无数据 → 接受 upsert 的结果
                    // scanning→pending（翻转）与 pending 补充了数据（补充）都算变更；
                    // pending 空记录仍空、scanning 保留 scanning 都算保留原状。
                    let should_flip = (was_scanning && new_status == "pending")
                        || (!was_scanning && new_has_data);
                    let outcome = if should_flip {
                        VerifyOutcome::Flipped
                    } else {
                        VerifyOutcome::Kept
                    };

                    log::info!(
                        "[DropScanner] 复核记录 [{}]: {} (status={})",
                        record.id,
                        match &outcome {
                            VerifyOutcome::Flipped => "翻转/补充",
                            VerifyOutcome::PreservedOriginal => "保留原数据",
                            VerifyOutcome::Kept => "保留原状",
                        },
                        new_status
                    );
                    Ok(outcome)
                }
                Err(rusqlite::Error::QueryReturnedNoRows) => {
                    // upsert 可能删除了该记录（如同 CD 窗口出现手工 confirmed 记录）
                    log::info!(
                        "[DropScanner] 复核记录 [{}]: 记录已被删除（可能被手工记录冲突清理）",
                        record.id
                    );
                    Ok(VerifyOutcome::Kept)
                }
                Err(e) => Err(format!("查询复核后记录失败: {}", e)),
            }
        }
        Err(e) => Err(format!("重扫失败: {}", e)),
    }
}

/// 判断记录是否有掉落或工资数据
///
/// 用于"按需保留原数据"策略：比较新旧记录是否识别到掉落/工资。
/// - drops 不为空数组
/// - 或 goldIncome > 0
/// - 或 goldExpense > 0
fn has_drops_or_salary(data: &str, drops: &str) -> bool {
    let drops_nonempty = drops != "[]" && !drops.is_empty();
    let gold_income = serde_json::from_str::<serde_json::Value>(data)
        .ok()
        .and_then(|v| v["goldIncome"].as_i64())
        .unwrap_or(0);
    let gold_expense = serde_json::from_str::<serde_json::Value>(data)
        .ok()
        .and_then(|v| v["goldExpense"].as_i64())
        .unwrap_or(0);
    drops_nonempty || gold_income > 0 || gold_expense > 0
}

/// 把「角色未匹配」的诊断信息翻译成用户能直接照做的提示文案。
///
/// - 库中无同名角色 → 让用户去角色管理里新增；
/// - 库中有同名角色但区服不一致 → 把库里的区服原样摆出来，让用户改哪一行一目了然。
fn describe_unregistered_role(info: &UnregisteredRoleInfo) -> String {
    if info.stored_servers.is_empty() {
        format!(
            "角色「{}」未在数据库登记，已跳过扫描；请在角色管理中新增该角色（区服填「{}」）",
            info.role_name, info.server
        )
    } else {
        format!(
            "角色「{}」登记的区服与当前登录区服不一致（当前登录「{}」，数据库登记「{}」），已跳过扫描；请修正该角色的区服",
            info.role_name,
            info.server,
            info.stored_servers.join(" / ")
        )
    }
}

/// Tauri 命令：批量扫描所有活跃账号的掉落记录
#[tauri::command]
pub async fn scan_all_active_raid_drops() -> Result<Vec<AccountScanResult>, String> {
    tokio::task::spawn_blocking(|| {
        let draw_revision_before = trial_draw_revision();
        let raw = scan_all_active_raid_drops_internal()?;
        let trial_draws_changed = trial_draw_revision() != draw_revision_before;
        Ok(raw
            .into_iter()
            .map(|entry| {
                let BatchScanEntry {
                    account_id,
                    role_name,
                    server,
                    result,
                } = entry;
                match result {
                    Ok(outcome) => {
                        // 角色未匹配成功时整轮没有扫过任何文件，不能算「成功」，
                        // 否则用户在「成功 72，失败 0」的假象里永远发现不了问题。
                        let unregistered = outcome.unregistered_role;
                        AccountScanResult {
                            account_id,
                            success: unregistered.is_none(),
                            instance_count: Some(outcome.inserted_count),
                            trial_draws_changed,
                            trial_in_progress: outcome.trial_in_progress,
                            role_name,
                            server,
                            error: unregistered.as_ref().map(describe_unregistered_role),
                            unregistered_role: unregistered,
                        }
                    }
                    Err(e) => AccountScanResult {
                        account_id,
                        success: false,
                        instance_count: None,
                        // 子翻牌可能已部分写入后才报告剩余一笔失败，前端仍应刷新以
                        // 展示已持久化的部分，并把错误交给用户重扫补齐。
                        trial_draws_changed,
                        trial_in_progress: None,
                        role_name,
                        server,
                        error: Some(e),
                        unregistered_role: None,
                    },
                }
            })
            .collect())
    })
    .await
    .map_err(|e| format!("批量扫描线程异常: {}", e))?
}

/// 判断某个角色目录是否应当参与扫描（满级过滤）。
///
/// 与前端 `shouldShowRoleByLevel` 保持同一语义：
/// - 未配置等级上限（`level_cap` 为 None / <= 0）时不过滤；
/// - 查不到该 uid 的等级时保守保留，避免 `OwnerInfo` 缺行把本该扫的角色整批吞掉；
/// - 否则只有 `等级 == 上限` 才算满级，低于上限的练级号与高于上限的旧赛季
///   遗留角色都跳过。
fn should_scan_account_level(
    uid: &str,
    owner_levels: &HashMap<String, i64>,
    level_cap: Option<i64>,
) -> bool {
    let Some(cap) = level_cap.filter(|cap| *cap > 0) else {
        return true;
    };
    match owner_levels.get(uid).copied() {
        Some(level) => level == cap,
        None => true,
    }
}

/// 读取当前赛季的等级上限。
///
/// 取 `game_versions` 里 `sort_order` 最大的那条记录的 `level_cap`，
/// 与前端 `getCurrentVersionLevelCap` 的语义保持一致。
/// 返回 None 表示无法确定，调用方应跳过满级过滤而不是把所有角色都过滤掉。
fn latest_level_cap(conn: &Connection) -> Option<i64> {
    match conn.query_row(
        "SELECT level_cap FROM game_versions ORDER BY sort_order DESC LIMIT 1",
        [],
        |row| row.get::<_, Option<i64>>(0),
    ) {
        Ok(Some(cap)) if cap > 0 => Some(cap),
        Ok(_) => None,
        Err(e) => {
            log::warn!(
                "[DropScanner] 读取当前赛季等级上限失败，跳过满级过滤: {}",
                e
            );
            None
        }
    }
}

/// 按时间范围扫描所有账号的掉落记录（离线扫描，不依赖 JX3 进程状态）
///
/// 用于"扫描本周"等离线场景：扫描 `interface/my#data/` 下所有 `{uid}@zhcn_hd` 目录，
/// 对每个账号调用 `scan_raid_drops_internal`，传入副本时间范围 [start_ms, end_ms)。
///
/// 与 `scan_all_active_raid_drops` 的差异：
/// - 不依赖 JX3 进程运行状态（离线扫描）
/// - 扫描所有账号（不限于活跃角色）
/// - 按副本时间（JCL 文件名解析的副本开始时间）过滤，而非 mtime
/// - 副本完成判断使用 jx3_running=false, role_online=false（视为已离线，全部记为 pending）
///
/// 参数：
/// - `start_ms`: 副本时间下限（毫秒，闭区间）
/// - `end_ms`: 副本时间上限（毫秒，开区间）
/// - `process_start_ms`: JX3 进程启动时间（毫秒），> 0 时按 mtime 过滤 JCL 文件，仅扫描本次会话产生的文件
#[tauri::command]
pub async fn scan_raids_in_range(
    start_ms: i64,
    end_ms: i64,
    process_start_ms: i64,
) -> Result<Vec<AccountScanResult>, String> {
    tokio::task::spawn_blocking(move || {
        let scan_started_at = std::time::Instant::now();
        log::info!(
            "[DropScanner] 时间范围扫描开始：start_ms={}, end_ms={}, process_start_ms={}",
            start_ms, end_ms, process_start_ms
        );

        // 0. 兜底翻转过期 scanning 记录（不依赖游戏运行状态）。
        // 历史遗留的 scanning 记录若只在 live 复核路径里翻转，游戏关闭后就永远卡在「扫描中」，
        // 这里在每次「扫描本周」开始时先收敛一次：超过 7 天的直接翻转，
        // 本次扫描真正开始前也把上一轮残留的清成待确认（本轮会重新写回结果）。
        settle_stale_scanning_records();

        // 0.1 jcl_cache 现场快照：区分「代码主动清空」与「数据库文件被外部替换」。
        // 历史上出现过命中率突然从 100% 掉到 0% 却查不到任何清空日志的情况，
        // 根因是库文件被同名副本覆盖，只能靠行数 + 文件大小 + mtime 三者对照才能看出来。
        log_jcl_cache_snapshot("扫描本周开始前");

        // 1. 扫描茗伊账号目录，提取所有 uid
        let game_dir = get_game_directory()?;
        let game_path = PathBuf::from(&game_dir);
        let accounts_base = game_path.join(MINGYI_ACCOUNTS_BASE_PATH);

        // 只有形如纯数字的 `{uid}@zhcn_hd` 才是真实角色目录；`#` 前缀的分区目录、
        // `all-users`、`!all-users` 等是茗伊自己维护的合成目录，里面没有角色数据，
        // 扫它们只会白跑一遍目录枚举与数据库初始化。
        let mut account_ids: Vec<String> = Vec::new();
        if accounts_base.exists() {
            let entries = std::fs::read_dir(&accounts_base).map_err(|e| {
                format!("读取茗伊账号目录失败: {} - {}", accounts_base.display(), e)
            })?;
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let dir_name = match path.file_name().and_then(|s| s.to_str()) {
                    Some(n) => n,
                    None => continue,
                };
                // 茗伊账号目录格式：{uid}@zhcn_hd
                if let Some(uid) = dir_name.strip_suffix("@zhcn_hd") {
                    if !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit()) {
                        account_ids.push(uid.to_string());
                    }
                }
            }
        }
        let real_account_total = account_ids.len();

        log::info!(
            "[DropScanner] 时间范围扫描: 共 {} 个茗伊账号（已排除合成目录）",
            account_ids.len()
        );

        // 2. 预加载副本配置一次，传引用给各线程
        // 避免每个账号独立调用 init_db + get_cached_raids
        let pre_loaded_conn = match db::init_db() {
            Ok(c) => c,
            Err(e) => return Err(format!("预加载副本配置失败: {}", e)),
        };
        let pre_loaded_raids = match get_cached_raids(&pre_loaded_conn) {
            Ok(r) => r,
            Err(e) => return Err(format!("预加载副本配置失败: {}", e)),
        };

        // 2.1 过滤非满级角色。茗伊的 OwnerInfo 表是唯一能拿到 uid → 角色等级的来源
        //（roles 表的主键是应用内 UUID，和茗伊 uid 不是同一套编号）。
        // 最新赛季的等级上限从 game_versions 里 sort_order 最大的那条读，例如
        //「苍生铸世」把等级上限压到 50。判定与前端 `shouldShowRoleByLevel` 保持一致：
        // 只有 `等级 == 上限` 才算满级，等级低于以及高于上限（旧赛季遗留的高等级角色）
        // 都不参与扫描。
        let level_cap = latest_level_cap(&pre_loaded_conn);
        let owner_levels = read_mingyi_owner_levels(&game_path);
        drop(pre_loaded_conn); // 释放连接，各线程按需创建自己的写连接

        if let Some(cap) = level_cap {
            let mut skipped: Vec<String> = Vec::new();
            account_ids.retain(|uid| {
                let keep = should_scan_account_level(uid, &owner_levels, Some(cap));
                if !keep {
                    let level = owner_levels.get(uid).copied().unwrap_or(0);
                    skipped.push(format!("{}({}级)", uid, level));
                }
                keep
            });
            if skipped.is_empty() {
                log::info!(
                    "[DropScanner] 满级过滤（等级上限 {}）: {} 个角色全部保留",
                    cap,
                    real_account_total
                );
            } else {
                log::info!(
                    "[DropScanner] 满级过滤（等级上限 {}）: 保留 {} 个，跳过 {} 个非满级角色: {}",
                    cap,
                    account_ids.len(),
                    skipped.len(),
                    skipped.join(", ")
                );
            }
        } else {
            log::info!("[DropScanner] 未取到当前赛季等级上限，跳过满级过滤");
        }
        if account_ids.len() != real_account_total {
            log::info!(
                "[DropScanner] 本轮实际扫描 {} 个角色（原始账号目录 {} 个）",
                account_ids.len(),
                real_account_total
            );
        }

        log::info!(
            "[DropScanner] 预加载 {} 个副本配置，将共享给各扫描线程",
            pre_loaded_raids.len()
        );

        // 3. 对每个账号执行扫描（离线模式：jx3_running=false, role_online=false）
        //
        // 动态派发而不是静态切块：账号耗时差异极大（实测同一轮里普通账号 <1s，
        // 单个热门账号要 30s+），静态分块会让最慢账号所在的那条线程成为唯一瓶颈，
        // 其余线程早早空转。这里用共享的下标计数器，谁先做完谁取下一个账号。
        const NUM_THREADS: usize = 4;
        let worker_count = NUM_THREADS.min(account_ids.len()).max(1);
        let next_account = std::sync::atomic::AtomicUsize::new(0);

        let raids_ref = &pre_loaded_raids;
        let account_ref = &account_ids;
        let chunk_results: Vec<Vec<AccountScanResult>> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..worker_count)
                .map(|_| {
                    let next_account_ref = &next_account;
                    s.spawn(move || {
                        let mut local_results: Vec<AccountScanResult> = Vec::new();
                        loop {
                            let index = next_account_ref.fetch_add(1, Ordering::Relaxed);
                            let Some(account_id) = account_ref.get(index) else {
                                break;
                            };
                            log::info!(
                                "[DropScanner] 时间范围扫描账号: {} (start_ms={}, end_ms={})",
                                account_id, start_ms, end_ms
                            );
                            let draw_revision_before = trial_draw_revision();
                            let result = scan_raid_drops_with_raids(
                                account_id,
                                false, // 离线扫描：JX3 进程未运行
                                false, // 离线扫描：角色不在线
                                process_start_ms, // > 0 时按 mtime 过滤本次会话 JCL
                                start_ms,
                                end_ms,
                                Some(raids_ref),
                                None, // 范围扫描路径：区间由调用方给定，不注入额外的切换点信号
                            );
                            match result {
                                Ok(outcome) => {
                                    log::info!(
                                        "[DropScanner] 账号 {} 时间范围扫描完成: {} 个副本实例",
                                        account_id, outcome.inserted_count
                                    );
                                    // 角色未匹配成功时整轮没有扫过任何文件，与批处理路径
                                    // 保持一致：不能算「成功」，并把原因交给前端展示。
                                    let unregistered = outcome.unregistered_role;
                                    if unregistered.is_some() {
                                        log::warn!(
                                            "[DropScanner] 账号 {} 时间范围扫描跳过：角色身份未匹配",
                                            account_id
                                        );
                                    }
                                    local_results.push(AccountScanResult {
                                        account_id: account_id.clone(),
                                        success: unregistered.is_none(),
                                        instance_count: Some(outcome.inserted_count),
                                        trial_draws_changed: trial_draw_revision()
                                            != draw_revision_before,
                                        trial_in_progress: outcome.trial_in_progress,
                                        role_name: None,
                                        server: None,
                                        error: unregistered.as_ref().map(describe_unregistered_role),
                                        unregistered_role: unregistered,
                                    });
                                }
                                Err(e) => {
                                    log::warn!(
                                        "[DropScanner] 账号 {} 时间范围扫描失败: {}",
                                        account_id, e
                                    );
                                    local_results.push(AccountScanResult {
                                        account_id: account_id.clone(),
                                        success: false,
                                        instance_count: None,
                                        trial_draws_changed: trial_draw_revision()
                                            != draw_revision_before,
                                        trial_in_progress: None,
                                        role_name: None,
                                        server: None,
                                        error: Some(e),
                                        unregistered_role: None,
                                    });
                                }
                            }
                        }
                        local_results
                    })
                })
                .collect();

            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .collect()
        });

        // 合并结果（按 account_id 排序，保证输出稳定）
        let mut results: Vec<AccountScanResult> = chunk_results.into_iter().flatten().collect();
        results.sort_by(|a, b| a.account_id.cmp(&b.account_id));

        let total_instances: usize = results.iter().filter_map(|r| r.instance_count).sum();
        // 同批量扫描路径：未匹配的账号单独计数，不混进「成功」也不混进「失败」。
        let unregistered_count = results.iter().filter(|r| r.unregistered_role.is_some()).count();
        let success_count = results.iter().filter(|r| r.success).count();
        let failed_count = results.len() - success_count - unregistered_count;
        let elapsed_ms = scan_started_at.elapsed().as_millis();

        log::info!(
            "[DropScanner] 时间范围扫描完成：账号 {} 个（成功 {}，失败 {}，角色未匹配 {}），副本实例 {} 个，耗时 {}ms",
            results.len(),
            success_count,
            failed_count,
            unregistered_count,
            total_instances,
            elapsed_ms
        );

        // JCL 解析缓存观测：命中率高说明跨会话复用在生效，命中率归零往往意味着
        // 缓存表被清空（副本配置变更、手动清理、库文件被替换），下一轮会退化成全量解析。
        let (cache_hits, cache_misses) = take_jcl_cache_stats();
        let cache_total = cache_hits + cache_misses;
        log::info!(
            "[DropScanner] JCL 解析缓存：命中 {}，未命中 {}，命中率 {:.1}%",
            cache_hits,
            cache_misses,
            if cache_total == 0 {
                0.0
            } else {
                cache_hits as f64 * 100.0 / cache_total as f64
            }
        );

        Ok(results)
    })
    .await
    .map_err(|e| format!("时间范围扫描线程异常: {}", e))?
}

/// Tauri 命令：确认 pending 记录
///
/// 1. 从 records 读取 pending 记录的 data JSON
/// 2. 合并可选的编辑数据；有散件清单的 auto/pending 记录默认标记为散件老板
///    （编辑数据显式指定 isScrapsBoss 时以用户选择为准）
/// 3. UPDATE records（更新 data、source、status、updated_at）
///
/// 可选传入 edit_data（RaidRecord 部分字段的 JSON 字符串），用于在确认时
/// 编辑收支金额、BOSS 选择、标记位等。提供时会合并到 data JSON 后再置为 confirmed。
#[tauri::command]
pub fn confirm_record(record_id: String, edit_data: Option<String>) -> Result<(), String> {
    let conn = db::init_db()?;
    confirm_record_with_conn(&conn, &record_id, edit_data.as_deref())
}

fn has_non_empty_scraps_items(record: &serde_json::Value) -> bool {
    record
        .get("scrapsItems")
        .and_then(|value| value.as_array())
        .map(|items| !items.is_empty())
        .unwrap_or(false)
}

fn is_auto_pending_record(current_source: &str, current_status: &str) -> bool {
    current_status == "pending" && (current_source == "auto_scan" || current_source == "auto")
}

fn confirm_record_with_conn(
    conn: &rusqlite::Connection,
    record_id: &str,
    edit_data: Option<&str>,
) -> Result<(), String> {
    // 从 records 读取当前 data JSON、source 和 status；后两个字段必须在
    // 确认前读取，防止已确认的用户明确 false 在重试时被默认逻辑翻回 true。
    let (current_data, current_source, current_status): (String, String, String) = conn
        .query_row(
            "SELECT data, source, status FROM records WHERE id = ?1",
            params![record_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|e| format!("查询 records 记录失败: {}", e))?;

    // 副本进行中（scanning）的记录不允许确认，UI 应禁用确认按钮
    // 此处再次校验作为防御性兜底
    if current_status == "scanning" {
        return Err("副本仍在进行中，无法确认记录".to_string());
    }

    let mut current_json: serde_json::Value = serde_json::from_str(&current_data)
        .map_err(|e| format!("解析当前 data JSON 失败: {}", e))?;

    // 若提供编辑数据，合并到 current_json。显式携带 false 代表用户取消默认，
    // 必须和 true 一样视为用户选择。
    let mut scraps_boss_explicitly_selected = false;
    if let Some(edit_json_str) = edit_data {
        let edit_json: serde_json::Value =
            serde_json::from_str(edit_json_str).map_err(|e| format!("解析编辑数据失败: {}", e))?;

        if let (Some(current_obj), Some(edit_obj)) =
            (current_json.as_object_mut(), edit_json.as_object())
        {
            scraps_boss_explicitly_selected = edit_obj.contains_key("isScrapsBoss");
            for (key, value) in edit_obj {
                current_obj.insert(key.clone(), value.clone());
            }
        }
    }

    // 历史自动扫描记录把 isScrapsBoss 初始化为 false。确认时才依据合并后的
    // 清单补默认值，统一直接确认和编辑确认；不改金额、估价或物品价格快照。
    if is_auto_pending_record(&current_source, &current_status)
        && !scraps_boss_explicitly_selected
        && has_non_empty_scraps_items(&current_json)
    {
        if let Some(obj) = current_json.as_object_mut() {
            obj.insert("isScrapsBoss".to_string(), serde_json::json!(true));
        }
    }

    // 强制设置 source='manual', status='confirmed'
    if let Some(obj) = current_json.as_object_mut() {
        obj.insert("source".to_string(), serde_json::json!("manual"));
        obj.insert("status".to_string(), serde_json::json!("confirmed"));
    }

    let updated_data = serde_json::to_string(&current_json).unwrap_or(current_data);
    let now = chrono::Local::now().to_rfc3339();

    // UPDATE records：更新 data、source、status、updated_at
    conn.execute(
        "UPDATE records SET data = ?1, source = 'manual', status = 'confirmed', updated_at = ?2 WHERE id = ?3",
        params![updated_data, now, record_id],
    )
    .map_err(|e| format!("更新 records 记录失败: {}", e))?;

    log::info!("[DropScanner] 记录已确认: {}", record_id);
    Ok(())
}

/// 清空 JCL 缓存表（战斗判定 + 参战名单同表）与试炼缓存
///
/// 用途：当解析逻辑修复后，旧版缓存可能残留错误的判定结果。
/// 调用此命令清空 `jcl_cache` 表，下次扫描时所有 JCL 文件会重新解析。
///
/// 返回：被清除的缓存条目数量
#[tauri::command]
pub fn clear_jcl_cache() -> Result<i64, String> {
    let conn = db::init_db()?;
    let before = count_jcl_cache_rows(&conn);
    let deleted = conn
        .execute("DELETE FROM jcl_cache", [])
        .map_err(|e| format!("清空 JCL 缓存失败: {}", e))?;
    let total = deleted + trial::clear_cache()?;
    // 手动清缓存会让下一次「扫描本周」全部冷解析，属于用户可感知的性能事件，用 WARN 记录
    log::warn!(
        "[DropScanner] 用户手动清空 JCL 缓存，删除 {} 条记录（清空前 {} 条）",
        total,
        before
    );
    Ok(total as i64)
}

/// Tauri 命令：拒绝 pending 记录（CD 释放）
#[tauri::command]
pub fn reject_record(record_id: String) -> Result<(), String> {
    let conn = db::init_db()?;

    let now = chrono::Local::now().to_rfc3339();

    // 更新 records 状态和 data JSON
    if let Ok(data) = conn.query_row(
        "SELECT data FROM records WHERE id = ?1",
        params![record_id],
        |row| row.get::<_, String>(0),
    ) {
        if let Ok(mut json) = serde_json::from_str::<serde_json::Value>(&data) {
            if let Some(obj) = json.as_object_mut() {
                obj.insert("status".to_string(), serde_json::json!("rejected"));
                let updated_data = serde_json::to_string(&json).unwrap_or(data);
                conn.execute(
                    "UPDATE records SET data = ?1, status = 'rejected', updated_at = ?2 WHERE id = ?3",
                    params![updated_data, now, record_id],
                )
                .map_err(|e| format!("驳回记录失败: {}", e))?;
                log::info!("[DropScanner] 记录已拒绝: {}", record_id);
                return Ok(());
            }
        }
    }

    // 如果 data JSON 解析失败，至少更新 status 列
    conn.execute(
        "UPDATE records SET status = 'rejected', updated_at = ?1 WHERE id = ?2",
        params![now, record_id],
    )
    .map_err(|e| format!("驳回记录失败: {}", e))?;

    log::info!("[DropScanner] 记录已拒绝: {}", record_id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params as sql_params;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};
    use uuid::Uuid;

    /// 创建临时测试数据库，返回 (Connection, temp_dir_path)
    /// 调用方必须持有 temp_dir_path 直到测试结束，否则目录会被提前删除。
    fn create_scan_test_db() -> (rusqlite::Connection, std::path::PathBuf) {
        let dir_name = format!(
            "jx3-raid-manager-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let temp_path = std::env::temp_dir().join(&dir_name);
        fs::create_dir_all(&temp_path).expect("temp dir should be created");

        let db_path = temp_path.join("test.db");
        let conn =
            crate::db::init_db_with_path(&db_path).expect("init_db_with_path should succeed");
        (conn, temp_path)
    }

    /// 写入一份仅用于 JCL 解析回归的 GBK 临时文件。
    ///
    /// 测试不能依赖玩家的真实战斗日志；调用方在断言后负责删除返回的目录。
    fn write_gbk_jcl_fixture(
        file_name: &str,
        contents: &str,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir_name = format!("jx3-raid-manager-jcl-test-{}", Uuid::new_v4());
        let temp_dir = std::env::temp_dir().join(dir_name);
        fs::create_dir_all(&temp_dir).expect("JCL fixture temp dir should be created");
        let path = temp_dir.join(file_name);
        let (gbk_bytes, _, _) = encoding_rs::GBK.encode(contents);
        fs::write(&path, gbk_bytes.as_ref()).expect("GBK JCL fixture should be written");
        (temp_dir, path)
    }

    fn create_in_memory_trial_auto_scan_db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory database should open");
        conn.execute_batch(
            "CREATE TABLE trial_records (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                role_id TEXT NOT NULL,
                role_name TEXT NOT NULL,
                server TEXT NOT NULL,
                layer INTEGER NOT NULL,
                bosses TEXT NOT NULL,
                card_1 TEXT NOT NULL,
                card_2 TEXT NOT NULL,
                card_3 TEXT NOT NULL,
                card_4 TEXT NOT NULL,
                card_5 TEXT NOT NULL,
                flipped_index INTEGER NOT NULL,
                record_type TEXT NOT NULL,
                source TEXT NOT NULL,
                status TEXT NOT NULL,
                source_key TEXT,
                date INTEGER NOT NULL,
                notes TEXT,
                updated_at TEXT NOT NULL
            );
            CREATE UNIQUE INDEX idx_trial_records_source_key
                ON trial_records(source_key) WHERE source_key IS NOT NULL;
            CREATE TABLE trial_auto_scan_tombstones (
                source_key TEXT PRIMARY KEY,
                deleted_at TEXT NOT NULL
            );
            CREATE TABLE trial_auto_scan_manual_matches (
                source_key TEXT PRIMARY KEY,
                manual_record_id TEXT NOT NULL UNIQUE,
                matched_at TEXT NOT NULL
            );",
        )
        .expect("trial auto scan schema should be created");
        conn
    }

    /// 「角色名·区服」名字清洗的回归测试。
    ///
    /// 茗伊装备库 ownername 实测出现「发白少·梦江南」格式，而 roles 表只存
    /// 「发白少」；不清洗会匹配失败导致整个账号被跳过。
    ///
    /// 关键约束：清洗**只剥名字后缀**，区服条件始终参与匹配，且清洗后依然
    /// 走唯一一次严格查询 —— 不存在任何「匹配不上再换条件」的回退。
    #[test]
    fn normalize_role_name_strips_only_matching_server_suffix() {
        // 后缀与区服一致 → 剥掉后缀
        assert_eq!(
            strip_matching_server_suffix("发白少·梦江南", "梦江南"),
            "发白少"
        );

        // 后缀与区服不一致（「·」属于名字本身）→ 原样保留，不猜
        assert_eq!(strip_matching_server_suffix("风·闪", "梦江南"), "风·闪");
        assert_eq!(
            strip_matching_server_suffix("墨斓斓·唯我独尊", "梦江南"),
            "墨斓斓·唯我独尊"
        );

        // 无后缀 → 原样返回
        assert_eq!(strip_matching_server_suffix("发白少", "梦江南"), "发白少");

        // 后缀为空 → 不产生空名字
        assert_eq!(strip_matching_server_suffix("发白少·", "梦江南"), "发白少·");
        assert_eq!(strip_matching_server_suffix("·梦江南", "梦江南"), "·梦江南");
    }

    /// 清洗后仍必须按角色名 + 区服严格匹配：同名不同区服不得串记录。
    #[test]
    fn strict_match_never_crosses_servers_for_same_role_name() {
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory db should open");
        conn.execute_batch(
            "CREATE TABLE roles (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                name TEXT NOT NULL,
                server TEXT
            );
            INSERT INTO roles (id, account_id, name, server) VALUES
                ('role-mj', 'account-mj', '涣昭昭', '梦江南'),
                ('role-ww', 'account-ww', '涣昭昭', '唯我独尊');",
        )
        .expect("roles fixture should be created");

        let query = |role_name: &str, server: &str| -> Option<String> {
            let normalized = strip_matching_server_suffix(role_name, server);
            conn.query_row(
                "SELECT r.id FROM roles r \
                 WHERE REPLACE(REPLACE(r.name, ' ', ''), '\u{3000}', '') = REPLACE(REPLACE(?1, ' ', ''), '\u{3000}', '') \
                 AND r.server = ?2 LIMIT 1",
                params![normalized, server],
                |row| row.get::<_, String>(0),
            )
            .ok()
        };

        assert_eq!(query("涣昭昭", "唯我独尊"), Some("role-ww".to_string()));
        assert_eq!(query("涣昭昭", "梦江南"), Some("role-mj".to_string()));
        // 带后缀的写法清洗后仍然只命中本区服那一行
        assert_eq!(
            query("涣昭昭·唯我独尊", "唯我独尊"),
            Some("role-ww".to_string())
        );
        // 区服对不上就什么都不返回，绝不落到另一个区服的同名行
        assert_eq!(query("涣昭昭", "眉间雪"), None);
        // NULL 区服不参与匹配
        conn.execute(
            "INSERT INTO roles (id, account_id, name, server) VALUES ('role-null', 'account-null', '无区服', NULL)",
            [],
        )
        .expect("null-server row should be inserted");
        assert_eq!(query("无区服", "(空)"), None, "NULL 区服不应被任何输入命中");
    }

    /// 同名多区服时必须同时看到全部登记值，用户才能判断该改哪一行。
    #[test]
    fn stored_servers_for_role_name_reports_every_registered_server() {
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory db should open");
        conn.execute_batch(
            "CREATE TABLE roles (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                name TEXT NOT NULL,
                server TEXT
            );
            INSERT INTO roles (id, account_id, name, server) VALUES
                ('role-1', 'account-1', '涣昭昭', '梦江南'),
                ('role-2', 'account-2', '涣昭昭', '唯我独尊 电信区'),
                ('role-3', 'account-3', '涣昭昭', NULL),
                ('role-4', 'account-4', '涣昭昭', '   '),
                ('role-5', 'account-5', '涣昭昭', '梦江南'),
                ('role-6', 'account-6', '涣 昭昭', '眉间雪');",
        )
        .expect("roles fixture should be created");

        let servers = stored_servers_for_role_name(&conn, "涣昭昭");
        // SQLite 默认 BINARY 排序即 UTF-8 码点序，这里只要求「稳定且去重」，
        // 顺序本身不影响提示文案的可读性。
        assert_eq!(
            servers,
            vec![
                "(空)".to_string(),
                "唯我独尊 电信区".to_string(),
                "梦江南".to_string(),
                "眉间雪".to_string(),
            ],
            "应去重并合并 NULL / 空白区服为「(空)」；名字里的空格不影响匹配"
        );

        // 库中完全没有该角色名时返回空，区分「未登记」与「区服不一致」
        assert!(
            stored_servers_for_role_name(&conn, "查无此名").is_empty(),
            "库中无同名角色时应返回空列表"
        );
    }

    /// 两种跳过错因必须给出不同的、可照做的文案。
    #[test]
    fn describe_unregistered_role_distinguishes_missing_and_mismatched_server() {
        let missing = UnregisteredRoleInfo {
            uid: "342273571692005313".to_string(),
            role_name: "涣昭昭".to_string(),
            server: "唯我独尊".to_string(),
            stored_servers: Vec::new(),
        };
        let missing_text = describe_unregistered_role(&missing);
        assert!(
            missing_text.contains("未在数据库登记") && missing_text.contains("新增"),
            "库中无同名角色时应提示新增，实际: {}",
            missing_text
        );
        assert!(
            missing_text.contains("涣昭昭") && missing_text.contains("唯我独尊"),
            "文案应带出角色名与当前登录区服，实际: {}",
            missing_text
        );

        let mismatched = UnregisteredRoleInfo {
            uid: "342273571692005313".to_string(),
            role_name: "涣昭昭".to_string(),
            server: "唯我独尊".to_string(),
            stored_servers: vec!["唯我独尊 电信区".to_string()],
        };
        let mismatched_text = describe_unregistered_role(&mismatched);
        assert!(
            mismatched_text.contains("不一致") && mismatched_text.contains("修正"),
            "区服不一致时应提示修正，实际: {}",
            mismatched_text
        );
        assert!(
            mismatched_text.contains("唯我独尊 电信区"),
            "文案应原样带出库中登记的区服，实际: {}",
            mismatched_text
        );
        assert_ne!(
            missing_text, mismatched_text,
            "两种跳过错因不能共用一句提示"
        );
    }

    fn to_auto_trial_record(candidate: trial::TrialScanCandidate) -> db::AutoTrialRecord {
        db::AutoTrialRecord {
            source_key: candidate.dedupe_key,
            account_id: "account-1".to_string(),
            role_id: "role-1".to_string(),
            role_name: "测试角色".to_string(),
            server: "测试服".to_string(),
            layer: i64::from(candidate.layer.unwrap_or(0)),
            bosses: candidate.bosses,
            status: match candidate.status {
                trial::TrialCandidateStatus::Confirmed => "confirmed".to_string(),
                trial::TrialCandidateStatus::Pending => "pending".to_string(),
            },
            date: candidate.completed_at_ms,
            notes: None,
        }
    }

    #[test]
    fn exit_scan_keeps_explicit_old_session_terminal_outside_realtime_retry_window() {
        let now_ms = 2_000_000_000_000;
        let terminal = trial::TrialScanCandidate {
            dedupe_key: "trial:exit-check:144:old".to_string(),
            map_id: 144,
            completed_at_ms: now_ms - TRIAL_RECEIPT_RETRY_MS - 1,
            layer: Some(6),
            bosses: ["寅".to_string(), "濯尘".to_string(), "叶冬辰".to_string()],
            status: trial::TrialCandidateStatus::Confirmed,
        };
        let scope = format!("exit-terminal-{}", Uuid::new_v4());
        assert!(
            trial_candidates_for_scan(true, &scope, std::slice::from_ref(&terminal), now_ms)
                .is_empty(),
            "运行中实时重试窗口必须排除超时终局"
        );
        assert_eq!(
            trial_candidates_for_scan(false, &scope, std::slice::from_ref(&terminal), now_ms),
            vec![terminal],
            "退出扫描必须保留本会话明确解析到的终局，并改走历史 ChatLog 查询"
        );
    }

    fn scene_jcl(timestamp: i64, raid_display_name: &str) -> JclFileInfo {
        JclFileInfo {
            file_name: format!("{}-scene.jcl", timestamp),
            timestamp,
            raid_display_name: raid_display_name.to_string(),
            raid_id: 0,
            boss_name: String::new(),
            boss_id: 0,
        }
    }

    #[test]
    fn latest_current_session_scene_uses_unfiltered_latest_and_fails_closed_on_ties() {
        assert_eq!(latest_current_session_scene(&[]), None);
        assert_eq!(
            latest_current_session_scene(&[
                scene_jcl(1_000, "25人英雄洛阳之战"),
                scene_jcl(2_000, TRIAL_DISPLAY_NAME),
            ]),
            Some((2_000, true)),
            "最新的未过滤 JCL 是试炼时才允许标记试炼"
        );
        assert_eq!(
            latest_current_session_scene(&[
                scene_jcl(2_000, TRIAL_DISPLAY_NAME),
                scene_jcl(2_000, "25人英雄洛阳之战"),
            ]),
            Some((2_000, false)),
            "同秒来源无法排序时不能继续保留试炼状态"
        );
    }

    #[test]
    fn trial_context_skips_old_logs_when_current_process_has_no_trial() {
        let temp_dir =
            std::env::temp_dir().join(format!("trial-context-window-{}", Uuid::new_v4()));
        let combat_logs = temp_dir.join("userdata").join("combat_logs");
        fs::create_dir_all(&combat_logs).expect("combat logs directory should be created");
        let trial_file = "2026-11-03-00-56-00-试炼之地(144)-寅(17616).jcl";
        let regular_file = "2026-11-03-00-56-00-25人英雄洛阳之战(835)-伊曼·逐焰(61001).jcl";
        fs::write(combat_logs.join(trial_file), b"trial").expect("trial fixture should be written");
        fs::write(combat_logs.join(regular_file), b"raid").expect("raid fixture should be written");

        let trial_timestamp = parse_jcl_filename(trial_file).unwrap().timestamp;
        let week_start = trial::game_week_start_ms(trial_timestamp);
        let (regular_files, trial_files, has_current_session_trial) =
            scan_jcl_files_with_trial_context(
                &temp_dir,
                i64::MAX,
                week_start,
                trial_timestamp.saturating_add(1),
                week_start,
            )
            .expect("single directory scan should succeed");

        assert!(
            regular_files.is_empty(),
            "先前进程的常规团本必须仍受 mtime 限制"
        );
        assert!(trial_files.is_empty(), "无本进程试炼时不应解析周内旧试炼");
        assert!(!has_current_session_trial, "旧进程试炼不得触发本轮解析");
        assert_eq!(
            latest_current_session_scene(&regular_files),
            None,
            "历史 JCL 不得成为本次会话的场景信号"
        );
        fs::remove_dir_all(temp_dir).expect("temporary fixture should be removed");
    }

    #[test]
    fn trial_terminal_after_range_start_keeps_earlier_filename() {
        let temp_dir = std::env::temp_dir().join(format!("trial-left-boundary-{}", Uuid::new_v4()));
        let combat_logs = temp_dir.join("userdata").join("combat_logs");
        fs::create_dir_all(&combat_logs).expect("combat logs directory should be created");
        let uid = "123456";
        let file_name = "2026-11-03-06-59-00-试炼之地(144)-叶冬辰(129671).jcl";
        let file_time = parse_jcl_filename(file_name).unwrap().timestamp;
        let output_start = file_time + 60_000;
        let terminal_time = output_start + 1_000;
        let process_start_mtime_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after Unix epoch")
            .as_millis() as i64;
        std::thread::sleep(std::time::Duration::from_millis(25));
        let contents = format!(
            "1\t1\t{}\t0\t1\t{{true,\"服务器::U{}/1\",0}}\n1\t1\t{}\t0\t18\t{{\"恭喜你通过了所有的关卡。\",\"MSG_SYS\"}}\n",
            terminal_time / 1_000 - 1,
            uid,
            terminal_time / 1_000,
        );
        let (gbk, _, _) = encoding_rs::GBK.encode(&contents);
        fs::write(combat_logs.join(file_name), gbk.as_ref())
            .expect("GBK fixture should be written");

        let context_start = trial::game_week_start_ms(output_start)
            .min(output_start.saturating_sub(TRIAL_BOUNDARY_LOOKBACK_MS));
        let (regular_files, trial_files, has_current_session_trial) =
            scan_jcl_files_with_trial_context(
                &temp_dir,
                process_start_mtime_ms,
                output_start,
                terminal_time + 1_000,
                context_start,
            )
            .expect("single directory scan should succeed");
        assert!(regular_files.is_empty(), "文件名早于下界不能进入常规团本");
        assert_eq!(trial_files.len(), 1, "试炼终局仍应作为跨左界候选保留");
        assert!(has_current_session_trial, "新进程的跨左界试炼必须触发解析");
        let records = trial::scan_trial_records(
            &trial_files,
            &temp_dir,
            uid,
            output_start,
            terminal_time + 1_000,
        )
        .expect("trial terminal should parse");
        assert_eq!(records.len(), 1, "终局时间晚于请求下界必须输出");
        assert_eq!(records[0].completed_at_ms, terminal_time);
        fs::remove_dir_all(temp_dir).expect("temporary fixture should be removed");
    }

    /// 进程重启检测：启动时间变化（含管理器首次观察到运行中的进程）时，本周期
    /// 放开 mtime 过滤补扫重启间隙；同一会话保持 mtime 过滤；游戏退出归零。
    ///
    /// 回归来源：2026-12-02 唐枫漠，老一 22:39:51 落盘、22:39:58 崩溃重启，
    /// live 轮询的 mtime 下限（新进程启动时间）永久挡住孤儿 JCL。
    #[test]
    fn test_restart_catchup_reopens_mtime_filter_on_process_change() {
        // 管理器启动、游戏未运行：无过滤需求，也不记录水位。
        assert_eq!(restart_catchup_since_ms(0), 0);
        // 管理器启动时游戏已在运行（或游戏刚重启）：上次水位 0 ≠ 本次启动时间，
        // 放开过滤补扫一次，覆盖崩溃会话落在重启间隙的孤儿 JCL。
        assert_eq!(restart_catchup_since_ms(1_000), 0);
        // 同一会话持续轮询：维持 mtime 过滤，不重复整窗扫描。
        assert_eq!(restart_catchup_since_ms(1_000), 1_000);
        // 进程重启：再次补扫。
        assert_eq!(restart_catchup_since_ms(2_000), 0);
        assert_eq!(restart_catchup_since_ms(2_000), 2_000);
        // 游戏退出（启动时间归零）：清空水位，下次启动再次补扫。
        assert_eq!(restart_catchup_since_ms(0), 0);
        assert_eq!(restart_catchup_since_ms(3_000), 0);
        assert_eq!(restart_catchup_since_ms(3_000), 3_000);
    }

    #[test]
    fn trial_scan_window_keeps_realtime_tight_and_offline_looks_back_one_week() {
        let file_time = parse_jcl_filename("2026-11-03-22-00-00-试炼之地(144)-雷神(18138).jcl")
            .unwrap()
            .timestamp;
        // 下一游戏周（周一 07:00 起）补扫上周试炼的典型入参。
        let start_ms = trial::game_week_start_ms(file_time * 1_000 + 8 * 24 * 60 * 60 * 1_000);
        let trial_output_start_ms = start_ms;
        let file_week_start = trial::game_week_start_ms(file_time * 1_000);

        // 实时会话：保持原语义，只看本输出窗口（start_ms 已是周初，
        // game_week_start_ms(输出起点)==其自身，min 取短回看边界）。
        let (realtime_scan_start, realtime_context_start) =
            trial_scan_window(start_ms, trial_output_start_ms, true);
        assert_eq!(realtime_scan_start, trial_output_start_ms);
        assert_eq!(
            realtime_context_start,
            trial_output_start_ms.saturating_sub(TRIAL_BOUNDARY_LOOKBACK_MS)
        );

        // 离线补扫：回看一个游戏周，扫描下界放宽到上周周初。
        let (offline_scan_start, offline_context_start) =
            trial_scan_window(start_ms, trial_output_start_ms, false);
        assert_eq!(
            offline_scan_start,
            file_week_start.min(trial_output_start_ms),
            "离线扫描下界必须覆盖上一个游戏周"
        );
        assert!(
            offline_scan_start <= file_time * 1_000,
            "上周试炼文件的终局必须落在放宽后的扫描窗口内"
        );
        assert_eq!(offline_context_start, offline_scan_start);
    }

    #[test]
    fn offline_catchup_scan_imports_last_game_week_trial_terminal() {
        let temp_dir = std::env::temp_dir().join(format!("trial-offline-week-{}", Uuid::new_v4()));
        let combat_logs = temp_dir.join("userdata").join("combat_logs");
        fs::create_dir_all(&combat_logs).expect("combat logs directory should be created");
        let uid = "123456";
        // 试炼在上游戏周内完成（2026-11-03 是游戏周周一），打的时候没开应用。
        // 三个关卡各一份 JCL（同文件多关会因 Boss 归属歧义落成待确认）。
        let first_file = "2026-11-03-22-00-00-试炼之地(144)-雷神(18138).jcl";
        let second_file = "2026-11-03-22-05-00-试炼之地(144)-苏髓(129690).jcl";
        let final_file = "2026-11-03-22-10-00-试炼之地(144)-藤原樱奈(129670).jcl";
        let first_time = parse_jcl_filename(first_file).unwrap().timestamp / 1_000;
        let second_time = parse_jcl_filename(second_file).unwrap().timestamp / 1_000;
        let final_time = parse_jcl_filename(final_file).unwrap().timestamp / 1_000;
        let write_stage_jcl = |file_name: &str,
                               timestamp: i64,
                               message: &str,
                               generic_finish: bool| {
            let mut content = format!(
                "1\t1\t{}\t0\t1\t{{true,\"服务器::U{}/1\",0}}\n",
                timestamp - 1,
                uid,
            );
            if generic_finish {
                content.push_str(&format!(
                    "1\t1\t{}\t0\t15\t{{\"MSG_NOTICE_GREEN\",\"{}\"}}\n1\t1\t{}\t0\t18\t{{\"{}\\n\",\"MSG_SYS\"}}\n",
                    timestamp, message, timestamp, message,
                ));
            } else {
                content.push_str(&format!(
                    "1\t1\t{}\t0\t18\t{{\"{}\",\"MSG_SYS\"}}\n",
                    timestamp, message,
                ));
            }
            let (gbk, _, _) = encoding_rs::GBK.encode(&content);
            fs::write(combat_logs.join(file_name), gbk.as_ref())
                .expect("GBK fixture should be written");
        };
        write_stage_jcl(first_file, first_time, "你通过了第6层的第1关。", false);
        write_stage_jcl(second_file, second_time, "你通过了第6层的第2关。", false);
        write_stage_jcl(final_file, final_time, "恭喜你通过了所有的关卡。", true);
        let terminal_time = final_time;

        // 「扫描本周」在下一游戏周离线补扫：start_ms=下一周周一 07:00，
        // process_start_ms=0（前端「扫描本周」的典型入参）。
        let week_ms: i64 = 7 * 24 * 60 * 60 * 1_000;
        let start_ms = trial::game_week_start_ms((terminal_time + 1) * 1_000) + week_ms;
        let end_ms = start_ms + week_ms;
        let trial_output_start_ms = start_ms;
        let (trial_scan_start_ms, trial_context_start_ms) =
            trial_scan_window(start_ms, trial_output_start_ms, false);
        let (_, trial_files, has_current_session_trial) = scan_jcl_files_with_trial_context(
            &temp_dir,
            0,
            start_ms,
            end_ms,
            trial_context_start_ms,
        )
        .expect("offline scan should succeed");
        assert!(
            has_current_session_trial,
            "离线补扫（since_ms=0）必须把上周试炼文件纳入解析"
        );
        assert_eq!(trial_files.len(), 3, "上周试炼文件不得被文件名范围过滤");

        let records =
            trial::scan_trial_records(&trial_files, &temp_dir, uid, trial_scan_start_ms, end_ms)
                .expect("offline trial terminal should parse");
        assert_eq!(records.len(), 1, "放宽扫描下界后上周终局必须输出");
        assert_eq!(records[0].completed_at_ms, terminal_time * 1_000);
        assert_eq!(records[0].status, trial::TrialCandidateStatus::Confirmed);

        // 对照：实时会话语义（扫描下界=本输出窗口起点）仍把上周终局挡在窗口外。
        let realtime_records =
            trial::scan_trial_records(&trial_files, &temp_dir, uid, trial_output_start_ms, end_ms)
                .expect("realtime trial scan should parse");
        assert!(
            realtime_records.is_empty(),
            "实时语义不得重新导入已对账的上周终局"
        );
        fs::remove_dir_all(temp_dir).expect("temporary fixture should be removed");
    }

    #[test]
    fn trial_context_links_old_saved_stage_to_current_process_terminal_only() {
        let temp_dir = std::env::temp_dir().join(format!("trial-resume-window-{}", Uuid::new_v4()));
        let combat_logs = temp_dir.join("userdata").join("combat_logs");
        fs::create_dir_all(&combat_logs).expect("combat logs directory should be created");
        let uid = "123456";
        let historic_file = "2026-11-03-00-40-00-试炼之地(145)-藤原樱奈(129670).jcl";
        let first_file = "2026-11-03-00-56-00-试炼之地(144)-寅(17616).jcl";
        let regular_file = "2026-11-03-00-56-00-25人英雄洛阳之战(835)-伊曼·逐焰(61001).jcl";
        let second_file = "2026-11-03-23-05-00-试炼之地(144)-濯尘(17619).jcl";
        let final_file = "2026-11-03-23-10-00-试炼之地(144)-叶冬辰(129671).jcl";
        let historic_time = parse_jcl_filename(historic_file).unwrap().timestamp / 1_000;
        let first_time = parse_jcl_filename(first_file).unwrap().timestamp / 1_000;
        let second_time = parse_jcl_filename(second_file).unwrap().timestamp / 1_000;
        let final_time = parse_jcl_filename(final_file).unwrap().timestamp / 1_000;
        let write_gbk = |file_name: &str, content: String| {
            let (gbk, _, _) = encoding_rs::GBK.encode(&content);
            fs::write(combat_logs.join(file_name), gbk.as_ref())
                .expect("GBK fixture should be written");
        };

        write_gbk(
            historic_file,
            format!(
                "1\t1\t{}\t0\t1\t{{true,\"服务器::U{}/1\",0}}\n1\t1\t{}\t0\t18\t{{\"恭喜你通过了所有的关卡。\",\"MSG_SYS\"}}\n",
                historic_time - 1,
                uid,
                historic_time,
            ),
        );
        write_gbk(
            first_file,
            format!(
                "1\t1\t{}\t0\t1\t{{true,\"服务器::U{}/1\",0}}\n1\t1\t{}\t0\t18\t{{\"你通过了第6层的第1关。\",\"MSG_SYS\"}}\n1\t1\t{}\t0\t18\t{{\"当前进度已保存。\",\"MSG_SYS\"}}\n",
                first_time - 1,
                uid,
                first_time,
                first_time,
            ),
        );
        fs::write(combat_logs.join(regular_file), b"old regular raid")
            .expect("regular fixture should be written");

        // 让旧文件的 mtime 严格早于模拟的新进程启动时间；随后创建的两份试炼日志
        // 只进入试炼上下文，永远不进常规团本窗口，首关同样只作为试炼上下文。
        std::thread::sleep(std::time::Duration::from_millis(25));
        let process_start_mtime_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after Unix epoch")
            .as_millis() as i64;
        std::thread::sleep(std::time::Duration::from_millis(25));
        write_gbk(
            second_file,
            format!(
                "1\t1\t{}\t0\t1\t{{true,\"服务器::U{}/1\",0}}\n1\t1\t{}\t0\t18\t{{\"你通过了第6层的第2关。\",\"MSG_SYS\"}}\n",
                second_time - 1,
                uid,
                second_time,
            ),
        );
        write_gbk(
            final_file,
            format!(
                "1\t1\t{}\t0\t1\t{{true,\"服务器::U{}/1\",0}}\n1\t1\t{}\t0\t15\t{{\"MSG_NOTICE_GREEN\",\"恭喜你通过了所有的关卡。\"}}\n1\t1\t{}\t0\t18\t{{\"恭喜你通过了所有的关卡。\\n\",\"MSG_SYS\"}}\n",
                final_time - 1,
                uid,
                final_time,
                final_time,
            ),
        );

        let week_start = trial::game_week_start_ms(first_time * 1_000);
        let (regular_files, trial_files, has_current_session_trial) =
            scan_jcl_files_with_trial_context(
                &temp_dir,
                process_start_mtime_ms,
                week_start,
                (final_time + 1) * 1_000,
                week_start,
            )
            .expect("single directory scan should succeed");
        assert!(
            regular_files.is_empty(),
            "试炼之地 JCL 一律不得进入常规团本窗口，即使由本进程写入"
        );
        assert_eq!(
            trial_files.len(),
            4,
            "试炼上下文应保留旧进程日志，终局是否导入由输出窗口决定"
        );
        assert!(has_current_session_trial, "本进程第二、三关应触发试炼解析");

        // 只喂本进程写入的迟到日志（第 2、3 关），复现「续打中途还没有终局」的判定。
        let late_files: Vec<JclFileInfo> = trial_files
            .iter()
            .filter(|file| file.timestamp >= second_time * 1_000)
            .cloned()
            .collect();
        assert_eq!(late_files.len(), 2, "迟到会话只含本进程写入的两关");
        let late_only_records = trial::scan_trial_records(
            &late_files,
            &temp_dir,
            uid,
            second_time * 1_000,
            (final_time + 1) * 1_000,
        )
        .expect("late session should parse");
        assert_eq!(late_only_records.len(), 1);
        assert_eq!(
            late_only_records[0].status,
            trial::TrialCandidateStatus::Pending
        );
        let mut conn = create_in_memory_trial_auto_scan_db();
        assert_eq!(
            db::db_upsert_auto_trial_records_with_connection(
                &mut conn,
                &[to_auto_trial_record(late_only_records[0].clone())],
            )
            .expect("pending late session should insert"),
            1
        );

        let records = trial::scan_trial_records(
            &trial_files,
            &temp_dir,
            uid,
            second_time * 1_000,
            (final_time + 1) * 1_000,
        )
        .expect("trial context should parse");
        assert_eq!(records.len(), 1, "历史终局不得在本次请求中重出");
        assert_eq!(records[0].status, trial::TrialCandidateStatus::Confirmed);
        assert_eq!(records[0].bosses, ["寅", "濯尘", "叶冬辰"]);
        assert_eq!(records[0].completed_at_ms, final_time * 1_000);
        assert_eq!(
            db::db_upsert_auto_trial_records_with_connection(
                &mut conn,
                &[to_auto_trial_record(records[0].clone())],
            )
            .expect("full context should upgrade pending record"),
            1
        );
        assert_eq!(
            db::db_upsert_auto_trial_records_with_connection(
                &mut conn,
                &[to_auto_trial_record(records[0].clone())],
            )
            .expect("unchanged full context should be idempotent"),
            0
        );
        let (status, bosses): (String, String) = conn
            .query_row("SELECT status, bosses FROM trial_records", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .expect("upgraded record should remain");
        assert_eq!(status, "confirmed");
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&bosses).expect("bosses should remain JSON"),
            vec!["寅", "濯尘", "叶冬辰"]
        );
        fs::remove_dir_all(temp_dir).expect("temporary fixture should be removed");
    }

    #[test]
    fn trial_history_backfills_saved_stages_from_an_earlier_game_week() {
        let temp_dir =
            std::env::temp_dir().join(format!("trial-history-backfill-{}", Uuid::new_v4()));
        let combat_logs = temp_dir.join("userdata").join("combat_logs");
        fs::create_dir_all(&combat_logs).expect("combat logs directory should be created");
        let uid = "123456";
        let first_file = "2026-11-29-12-41-37-试炼之地(143)-雷神(18138).jcl";
        let second_file = "2026-11-29-13-51-54-试炼之地(143)-濯尘(17619).jcl";
        let final_file = "2026-12-17-00-51-20-试炼之地(143)-藤原樱奈(129670).jcl";
        let first_ms = parse_jcl_filename(first_file).unwrap().timestamp;
        let second_ms = parse_jcl_filename(second_file).unwrap().timestamp;
        let final_ms = parse_jcl_filename(final_file).unwrap().timestamp;
        let write_gbk = |file_name: &str, content: String| {
            let (gbk, _, _) = encoding_rs::GBK.encode(&content);
            fs::write(combat_logs.join(file_name), gbk.as_ref())
                .expect("GBK fixture should be written");
        };
        let stage_log = |timestamp_ms: i64, message: &str| {
            format!(
                "1\t1\t{}\t0\t1\t{{true,\"服务器::U{}/1\",0}}\n1\t1\t{}\t0\t18\t{{\"{}\",\"MSG_SYS\"}}\n1\t1\t{}\t0\t18\t{{\"当前进度已保存。\",\"MSG_SYS\"}}\n",
                timestamp_ms / 1_000 - 1,
                uid,
                timestamp_ms / 1_000,
                message,
                timestamp_ms / 1_000,
            )
        };

        // 前两关在更早的游戏周完成并显式存档；文件 mtime 也早于本进程启动。
        write_gbk(first_file, stage_log(first_ms, "你通过了第3层的第1关。"));
        write_gbk(second_file, stage_log(second_ms, "你通过了第3层的第2关。"));
        std::thread::sleep(std::time::Duration::from_millis(25));
        let process_start_mtime_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after Unix epoch")
            .as_millis() as i64;
        std::thread::sleep(std::time::Duration::from_millis(25));
        write_gbk(
            final_file,
            format!(
                "1\t1\t{}\t0\t1\t{{true,\"服务器::U{}/1\",0}}\n1\t1\t{}\t0\t15\t{{\"MSG_NOTICE_GREEN\",\"你通过了第3层的所有关卡。\"}}\n",
                final_ms / 1_000 - 1,
                uid,
                final_ms / 1_000,
            ),
        );

        let context_start_ms = trial::game_week_start_ms(final_ms);
        let start_ms = final_ms - 60_000;
        let end_ms = final_ms + 1_000;
        let scanned = scan_jcl_files_with_trial_history(
            &temp_dir,
            process_start_mtime_ms,
            start_ms,
            end_ms,
            context_start_ms,
        )
        .expect("directory scan should succeed");
        assert!(scanned.regular.is_empty(), "试炼日志不得进入常规团本窗口");
        assert!(
            scanned.has_current_session_trial,
            "本进程终局应触发试炼解析"
        );
        assert_eq!(scanned.trial_context.len(), 1, "本轮上下文只含终局所在文件");
        assert_eq!(
            scanned.trial_history.len(),
            2,
            "更早游戏周的已存档关卡应作为候选历史保留"
        );

        let context_only =
            trial::scan_trial_records(&scanned.trial_context, &temp_dir, uid, start_ms, end_ms)
                .expect("context-only scan should parse");
        assert_eq!(context_only.len(), 1);
        assert_eq!(context_only[0].status, trial::TrialCandidateStatus::Pending);
        assert_eq!(context_only[0].bosses, ["", "", "藤原樱奈"]);

        let backfilled = trial::scan_trial_records_with_history(
            &scanned.trial_context,
            &scanned.trial_history,
            &temp_dir,
            uid,
            start_ms,
            end_ms,
        )
        .expect("history backfill should parse");
        assert_eq!(backfilled.len(), 1, "历史补全不得重新导入历史终局");
        assert_eq!(backfilled[0].status, trial::TrialCandidateStatus::Confirmed);
        assert_eq!(backfilled[0].bosses, ["雷神", "濯尘", "藤原樱奈"]);
        assert_eq!(backfilled[0].layer, Some(3));
        assert_eq!(backfilled[0].completed_at_ms, final_ms);
        assert_eq!(
            backfilled[0].dedupe_key,
            format!("trial:{uid}:143:{final_ms}")
        );
        assert_eq!(
            backfilled.stage_signals,
            vec![trial::TrialStageSignal {
                map_id: 143,
                stage: 3,
                occurred_at_ms: final_ms,
            }],
            "历史关卡只能用于补全首领，不得成为本轮的关卡/截图信号"
        );

        let missing_history = vec![JclFileInfo {
            file_name: "missing-trial-history.jcl".to_string(),
            timestamp: first_ms,
            raid_display_name: "试炼之地".to_string(),
            raid_id: 143,
            boss_name: "雷神".to_string(),
            boss_id: 0,
        }];
        let mut complete_context = scanned.trial_history.clone();
        complete_context.extend(scanned.trial_context.clone());
        let complete = trial::scan_trial_records_with_history(
            &complete_context,
            &missing_history,
            &temp_dir,
            uid,
            0,
            0,
        )
        .expect("已完整的一轮不应读取历史");
        assert_eq!(complete.candidates.len(), 1);
        assert_eq!(
            complete.candidates[0].status,
            trial::TrialCandidateStatus::Confirmed
        );

        let history_read_error = trial::scan_trial_records_with_history(
            &scanned.trial_context,
            &missing_history,
            &temp_dir,
            uid,
            start_ms,
            end_ms,
        )
        .expect_err("待确认终局应按需读取历史");
        assert!(
            history_read_error.contains("missing-trial-history.jcl"),
            "回读失败应指向对应历史文件: {history_read_error}"
        );
        fs::remove_dir_all(temp_dir).expect("temporary fixture should be removed");
    }

    #[test]
    fn trial_jcl_scan_writes_confirmed_and_pending_records_idempotently() {
        let temp_dir = std::env::temp_dir().join(format!("trial-scan-wire-{}", Uuid::new_v4()));
        let combat_logs = temp_dir.join("userdata").join("combat_logs");
        fs::create_dir_all(&combat_logs).expect("combat logs directory should be created");
        let uid = "123456";
        let write_trial_jcl = |file_name: &str,
                               timestamp: i64,
                               message: &str,
                               generic_finish: bool| {
            let mut content = format!(
                "1\t1\t{}\t0\t1\t{{true,\"服务器::U{}/1\",0}}\n",
                timestamp - 1,
                uid,
            );
            if generic_finish {
                content.push_str(&format!(
                    "1\t1\t{}\t0\t15\t{{\"MSG_NOTICE_GREEN\",\"{}\"}}\n1\t1\t{}\t0\t18\t{{\"{}\\n\",\"MSG_SYS\"}}\n",
                    timestamp, message, timestamp, message,
                ));
            } else {
                content.push_str(&format!(
                    "1\t1\t{}\t0\t18\t{{\"{}\",\"MSG_SYS\"}}\n",
                    timestamp, message,
                ));
            }
            let (gbk, _, _) = encoding_rs::GBK.encode(&content);
            fs::write(combat_logs.join(file_name), gbk.as_ref())
                .expect("GBK JCL should be written");
        };

        write_trial_jcl(
            "2026-11-03-22-00-00-试炼之地(144)-雷神(18138).jcl",
            1_793_714_400,
            "你通过了第6层的第1关。",
            false,
        );
        write_trial_jcl(
            "2026-11-03-22-05-00-试炼之地(144)-苏髓(129690).jcl",
            1_793_714_700,
            "你通过了第6层的第2关。",
            false,
        );
        write_trial_jcl(
            "2026-11-03-22-10-00-试炼之地(144)-藤原樱奈(129670).jcl",
            1_793_715_000,
            "恭喜你通过了所有的关卡。",
            true,
        );

        let first_jcl_files =
            scan_jcl_files(&temp_dir, 0, 0, 0).expect("complete trial JCL files should scan");
        let complete = trial::scan_trial_records(&first_jcl_files, &temp_dir, uid, 0, 0)
            .expect("complete trial should scan");
        assert_eq!(complete.len(), 1);
        assert_eq!(complete[0].layer, Some(6));
        assert_eq!(complete[0].bosses, ["雷神", "苏髓", "藤原樱奈"]);
        assert_eq!(complete[0].status, trial::TrialCandidateStatus::Confirmed);

        let mut conn = create_in_memory_trial_auto_scan_db();
        let complete_records = complete
            .into_iter()
            .map(to_auto_trial_record)
            .collect::<Vec<_>>();
        assert_eq!(
            db::db_upsert_auto_trial_records_with_connection(&mut conn, &complete_records).unwrap(),
            1
        );
        assert_eq!(
            db::db_upsert_auto_trial_records_with_connection(&mut conn, &complete_records).unwrap(),
            0
        );
        let complete_row: (String, i64, String, String, String) = conn
            .query_row(
                "SELECT status, flipped_index, card_1, card_5, bosses FROM trial_records",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(complete_row.0, "confirmed");
        assert_eq!(complete_row.1, 0);
        assert_eq!(complete_row.2, "");
        assert_eq!(complete_row.3, "");
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&complete_row.4).unwrap(),
            vec!["雷神", "苏髓", "藤原樱奈"]
        );

        write_trial_jcl(
            "2026-11-03-23-00-00-试炼之地(145)-寅(17616).jcl",
            1_793_718_000,
            "你通过了第7层的第1关。",
            false,
        );
        write_trial_jcl(
            "2026-11-03-23-05-00-试炼之地(145)-藤原樱奈(129670).jcl",
            1_793_718_300,
            "你通过了第7层的所有关卡。",
            false,
        );
        let all_jcl_files =
            scan_jcl_files(&temp_dir, 0, 0, 0).expect("partial trial JCL files should scan");
        let all_candidates = trial::scan_trial_records(&all_jcl_files, &temp_dir, uid, 0, 0)
            .expect("partial trial should scan");
        let partial = all_candidates
            .into_iter()
            .find(|candidate| candidate.dedupe_key.contains(":145:"))
            .expect("partial candidate should exist");
        assert_eq!(partial.status, trial::TrialCandidateStatus::Pending);
        assert_eq!(partial.bosses, ["寅", "", "藤原樱奈"]);
        assert_eq!(
            db::db_upsert_auto_trial_records_with_connection(
                &mut conn,
                &[to_auto_trial_record(partial)]
            )
            .unwrap(),
            1
        );
        let pending_status: String = conn
            .query_row(
                "SELECT status FROM trial_records WHERE source_key LIKE 'trial:123456:145:%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending_status, "pending");

        fs::remove_dir_all(temp_dir).expect("trial fixture directory should be removed");
    }

    /// 迟到对账反查父记录必须用数据库账号 UUID，而不是茗伊 UID。
    ///
    /// 回归背景：`trial_records.account_id` 写入的是 `db_identity.account_id`
    /// （数据库 UUID），而采集端登记的 `trial_capture_runs.uid` 是茗伊 UID。
    /// 反查若误用茗伊 UID 会恒返回 None，迟到回执永远补不进 trial_draws，
    /// 且该轮被标记 reconciled 后不再重试。
    #[test]
    fn reconcile_uses_db_account_uuid_for_trial_record_source_key_lookup() {
        let conn = create_in_memory_trial_auto_scan_db();
        let mingyi_uid = "432345564241026543";
        let db_account_uuid = "3913bc21-4623-4e3b-92cb-bc231dbabe7c";
        let terminal_ms = 1_794_321_089_000i64;
        let source_key = format!("trial:{mingyi_uid}:143:{terminal_ms}");
        conn.execute(
            "INSERT INTO trial_records
                (id, account_id, role_id, role_name, server, layer, bosses,
                 card_1, card_2, card_3, card_4, card_5, flipped_index,
                 record_type, source, status, source_key, date, updated_at)
             VALUES ('trial-record-1', ?1, 'role-1', '发白少', '梦江南', 6, '[]',
                 '', '', '', '', '', 0, 'trial', 'auto_scan', 'confirmed', ?2, ?3, '')",
            sql_params![db_account_uuid, source_key, terminal_ms],
        )
        .expect("trial record fixture should insert");

        // 反查必须命中：传数据库 UUID 找得到，传茗伊 UID 找不到。
        assert_eq!(
            db::db_find_trial_record_source_key_with_connection(
                &conn,
                db_account_uuid,
                terminal_ms,
            ),
            Some(source_key.clone()),
            "数据库账号 UUID 反查必须命中父记录"
        );
        assert_eq!(
            db::db_find_trial_record_source_key_with_connection(&conn, mingyi_uid, terminal_ms),
            None,
            "茗伊 UID 与 trial_records.account_id 永不相等，反查必须失败"
        );
    }

    /// 将脱敏的 GBK 回归 fixture 写回其原始文件名，以覆盖生产用的文件名副本识别逻辑。
    fn write_luoyang_fixture(
        fixture_file: &str,
        source_file_name: &str,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        let fixture_bytes: &[u8] = match fixture_file {
            "01-tuli-success.jcl" => {
                include_bytes!("drop_scanner/fixtures/luoyang/01-tuli-success.jcl")
            }
            "02-tian-success.jcl" => {
                include_bytes!("drop_scanner/fixtures/luoyang/02-tian-success.jcl")
            }
            "03-shenshi-minion.jcl" => {
                include_bytes!("drop_scanner/fixtures/luoyang/03-shenshi-minion.jcl")
            }
            "04-shibing-minion.jcl" => {
                include_bytes!("drop_scanner/fixtures/luoyang/04-shibing-minion.jcl")
            }
            "05-zhuyan-reset.jcl" => {
                include_bytes!("drop_scanner/fixtures/luoyang/05-zhuyan-reset.jcl")
            }
            "06-jingye-success.jcl" => {
                include_bytes!("drop_scanner/fixtures/luoyang/06-jingye-success.jcl")
            }
            "07-ashina-reset.jcl" => {
                include_bytes!("drop_scanner/fixtures/luoyang/07-ashina-reset.jcl")
            }
            "08-ashina-success.jcl" => {
                include_bytes!("drop_scanner/fixtures/luoyang/08-ashina-success.jcl")
            }
            "09-shiyi-success.jcl" => {
                include_bytes!("drop_scanner/fixtures/luoyang/09-shiyi-success.jcl")
            }
            _ => panic!("未知洛阳 fixture: {}", fixture_file),
        };
        let dir_name = format!(
            "jx3-raid-manager-luoyang-fixture-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let temp_dir = std::env::temp_dir().join(dir_name);
        fs::create_dir_all(&temp_dir).expect("洛阳 fixture 临时目录应可创建");
        let path = temp_dir.join(source_file_name);
        fs::write(&path, fixture_bytes).expect("洛阳 GBK fixture 应可写入");
        (temp_dir, path)
    }

    /// 在测试数据库中创建测试账号和角色
    fn create_test_account_role(conn: &rusqlite::Connection) -> (String, String) {
        let account_id = Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO accounts (id, account_name, account_type) VALUES (?1, ?2, 'OWN')",
            sql_params![account_id, "test_account"],
        )
        .expect("should insert account");

        let role_id = Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO roles (id, account_id, name, server) VALUES (?1, ?2, ?3, ?4)",
            sql_params![role_id, account_id, "少年白了发", "测试服"],
        )
        .expect("should insert role");

        (account_id, role_id)
    }

    /// 插入一条 pending 状态的 records 记录（source='auto_scan'），返回 record_id 和 record_date
    fn insert_pending_scan_record(
        conn: &rusqlite::Connection,
        account_id: &str,
        role_id: &str,
    ) -> (String, i64) {
        let record_id = Uuid::new_v4().to_string();
        let now = chrono::Local::now().to_rfc3339();
        let record_date: i64 = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;

        let data = serde_json::json!({
            "id": record_id,
            "accountId": account_id,
            "roleId": role_id,
            "raidName": "25人普通阆风悬城",
            "date": record_date,
            "type": "raid",
            "source": "auto",
            "status": "pending",
            "gold": 5000,
            "drops": ["笑妆娘", "唐醉", "张幼归", "无方", "阿史那承庆", "安䘵山"],
        })
        .to_string();

        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'raid', 'auto_scan', 'pending', ?7, ?8)",
            sql_params![record_id, data, "阆风悬城", account_id, role_id, record_date, now, now],
        )
        .expect("should insert scan record");

        (record_id, record_date)
    }

    fn insert_confirmation_test_record(
        conn: &rusqlite::Connection,
        account_id: &str,
        role_id: &str,
        source: &str,
        status: &str,
        mut data: serde_json::Value,
    ) -> String {
        let record_id = Uuid::new_v4().to_string();
        let now = chrono::Local::now().to_rfc3339();
        let record_date = 1_790_000_000_000_i64;
        let data_obj = data.as_object_mut().expect("确认测试 data 应为对象");
        data_obj.insert("id".to_string(), serde_json::json!(record_id));
        data_obj.insert("accountId".to_string(), serde_json::json!(account_id));
        data_obj.insert("roleId".to_string(), serde_json::json!(role_id));

        conn.execute(
            "INSERT INTO records
             (id, data, raid_name, account_id, role_id, record_date, record_type,
              source, status, drops, jcl_files, created_at, updated_at)
             VALUES (?1, ?2, '25人普通阆风悬城', ?3, ?4, ?5, 'raid', ?6, ?7,
                     '[\"掉落\"]', '[\"fixture.jcl\"]', ?8, ?8)",
            sql_params![
                record_id,
                data.to_string(),
                account_id,
                role_id,
                record_date,
                source,
                status,
                now
            ],
        )
        .expect("应写入确认测试记录");
        record_id
    }

    /// 确认逻辑只依赖 records 表。使用内存库隔离这组回归，避免测试迁移或读取任何真实数据。
    fn create_confirmation_test_db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().expect("应创建内存确认测试数据库");
        conn.execute_batch(
            "CREATE TABLE records (
                id TEXT PRIMARY KEY,
                data TEXT NOT NULL,
                raid_name TEXT,
                account_id TEXT,
                role_id TEXT,
                record_date INTEGER,
                record_type TEXT,
                source TEXT,
                status TEXT,
                drops TEXT,
                jcl_files TEXT,
                created_at TEXT,
                updated_at TEXT
            );",
        )
        .expect("应创建确认测试 records 表");
        conn
    }

    fn confirmation_json_without_mutable_fields(value: &serde_json::Value) -> serde_json::Value {
        let mut result = value.clone();
        if let Some(obj) = result.as_object_mut() {
            obj.remove("isScrapsBoss");
            obj.remove("source");
            obj.remove("status");
        }
        result
    }

    #[test]
    fn confirm_auto_pending_scraps_defaults_to_boss_without_changing_snapshots() {
        let conn = create_confirmation_test_db();
        let account_id = "confirmation-account";
        let role_id = "confirmation-role";
        let record_id = insert_confirmation_test_record(
            &conn,
            account_id,
            role_id,
            "auto_scan",
            "pending",
            serde_json::json!({
                "source": "auto",
                "status": "pending",
                "isScrapsBoss": false,
                "goldIncome": 1234,
                "goldExpense": 56,
                "scrapsValue": 78,
                "scrapsExpense": 9,
                "items": ["价格快照"],
                "scrapsItems": [{ "name": "上品茶饼·兑", "count": 1, "unitPrice": 78 }]
            }),
        );
        #[allow(clippy::type_complexity)]
        let (before_data, before_metadata): (String, (String, String, String, i64, String, String, String)) = conn
            .query_row(
                "SELECT data, raid_name, account_id, role_id, record_date, record_type, drops, jcl_files
                 FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| Ok((
                    row.get(0)?,
                    (row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?),
                )),
            )
            .expect("应读取确认前记录");

        confirm_record_with_conn(&conn, &record_id, None).expect("直接确认应成功");

        #[allow(clippy::type_complexity)]
        let (after_data, after_metadata, source, status): (String, (String, String, String, i64, String, String, String), String, String) = conn
            .query_row(
                "SELECT data, raid_name, account_id, role_id, record_date, record_type, drops, jcl_files, source, status
                 FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| Ok((
                    row.get(0)?,
                    (row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?),
                    row.get(8)?,
                    row.get(9)?,
                )),
            )
            .expect("应读取确认后记录");
        let before_json: serde_json::Value =
            serde_json::from_str(&before_data).expect("确认前 JSON 应合法");
        let after_json: serde_json::Value =
            serde_json::from_str(&after_data).expect("确认后 JSON 应合法");
        assert_eq!(after_json["isScrapsBoss"], true);
        assert_eq!(after_json["source"], "manual");
        assert_eq!(after_json["status"], "confirmed");
        assert_eq!(
            confirmation_json_without_mutable_fields(&after_json),
            confirmation_json_without_mutable_fields(&before_json)
        );
        assert_eq!(
            after_metadata, before_metadata,
            "确认不得改写 records 元数据快照"
        );
        assert_eq!(
            (source, status),
            ("manual".to_string(), "confirmed".to_string())
        );
    }

    #[test]
    fn confirm_explicit_scraps_boss_false_persists_across_retry() {
        let conn = create_confirmation_test_db();
        let account_id = "confirmation-account";
        let role_id = "confirmation-role";
        let record_id = insert_confirmation_test_record(
            &conn,
            account_id,
            role_id,
            "auto_scan",
            "pending",
            serde_json::json!({
                "source": "auto",
                "status": "pending",
                "isScrapsBoss": false,
                "scrapsItems": [{ "name": "散件", "count": 1 }]
            }),
        );

        confirm_record_with_conn(&conn, &record_id, Some(r#"{"isScrapsBoss":false}"#))
            .expect("编辑确认应成功");
        confirm_record_with_conn(&conn, &record_id, None).expect("重复确认应成功");
        let data: String = conn
            .query_row(
                "SELECT data FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| row.get(0),
            )
            .expect("应读取确认记录");
        let json: serde_json::Value = serde_json::from_str(&data).expect("确认 JSON 应合法");
        assert_eq!(
            json["isScrapsBoss"], false,
            "用户明确取消不得被重试翻回 true"
        );
    }

    #[test]
    fn confirm_edit_without_scraps_choice_uses_the_same_default_as_direct_confirmation() {
        let conn = create_confirmation_test_db();
        let account_id = "confirmation-account";
        let role_id = "confirmation-role";
        let record_id = insert_confirmation_test_record(
            &conn,
            account_id,
            role_id,
            "auto_scan",
            "pending",
            serde_json::json!({
                "source": "auto",
                "status": "pending",
                "isScrapsBoss": false,
                "scrapsItems": [{ "name": "散件", "count": 1 }]
            }),
        );

        // 模拟编辑入口仅改备注、没有指定散件老板选择；应与直接确认同样补默认。
        confirm_record_with_conn(&conn, &record_id, Some(r#"{"notes":"已核对"}"#))
            .expect("编辑确认应成功");
        let data: String = conn
            .query_row(
                "SELECT data FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| row.get(0),
            )
            .expect("应读取确认记录");
        let json: serde_json::Value = serde_json::from_str(&data).expect("确认 JSON 应合法");
        assert_eq!(json["isScrapsBoss"], true);
        assert_eq!(json["notes"], "已核对");
    }

    #[test]
    fn confirm_empty_scraps_items_uses_stable_default() {
        let conn = create_confirmation_test_db();
        let account_id = "confirmation-account";
        let role_id = "confirmation-role";
        let empty_record = insert_confirmation_test_record(
            &conn,
            account_id,
            role_id,
            "auto_scan",
            "pending",
            serde_json::json!({ "source": "auto", "status": "pending", "isScrapsBoss": false, "scrapsItems": [] }),
        );
        let explicit_true_record = insert_confirmation_test_record(
            &conn,
            account_id,
            role_id,
            "auto_scan",
            "pending",
            serde_json::json!({ "source": "auto", "status": "pending", "isScrapsBoss": false, "scrapsItems": [] }),
        );

        confirm_record_with_conn(&conn, &empty_record, None).expect("空清单确认应成功");
        confirm_record_with_conn(
            &conn,
            &explicit_true_record,
            Some(r#"{"isScrapsBoss":true}"#),
        )
        .expect("显式选中确认应成功");
        let empty_flag: bool = conn
            .query_row(
                "SELECT json_extract(data, '$.isScrapsBoss') FROM records WHERE id = ?1",
                sql_params![empty_record],
                |row| row.get(0),
            )
            .expect("应读取空清单标记");
        let explicit_true_flag: bool = conn
            .query_row(
                "SELECT json_extract(data, '$.isScrapsBoss') FROM records WHERE id = ?1",
                sql_params![explicit_true_record],
                |row| row.get(0),
            )
            .expect("应读取显式选中标记");
        assert!(!empty_flag, "空清单不得默认散件老板");
        assert!(explicit_true_flag, "用户显式选中应优先于空清单默认值");
    }

    /// 插入一条指定状态的扫描记录，返回 (record_id, record_date)
    /// data 中包含 roleName/server（复核 uid 映射依赖这两个字段）
    fn insert_scan_record_with_status(
        conn: &rusqlite::Connection,
        account_id: &str,
        role_id: &str,
        status: &str,
        record_date: i64,
        drops: &str,
    ) -> String {
        let record_id = Uuid::new_v4().to_string();
        let now = chrono::Local::now().to_rfc3339();
        let data = serde_json::json!({
            "id": record_id,
            "accountId": account_id,
            "roleId": role_id,
            "roleName": "少年白了发",
            "server": "梦江南",
            "raidName": "25人英雄阆风悬城",
            "date": record_date,
            "type": "raid",
            "source": "auto",
            "status": status,
            "goldIncome": 0,
            "goldExpense": 0,
        })
        .to_string();

        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, drops, created_at, updated_at)
             VALUES (?1, ?2, '阆风悬城', ?3, ?4, ?5, 'raid', 'auto_scan', ?6, ?7, ?8, ?9)",
            sql_params![record_id, data, account_id, role_id, record_date, status, drops, now, now],
        )
        .expect("should insert scan record");
        record_id
    }

    /// 验证 uid_map 查找：精确匹配、trim 匹配、去空格回退、未命中
    #[test]
    fn test_lookup_mingyi_uid() {
        let mut uid_map: HashMap<(String, String), String> = HashMap::new();
        uid_map.insert(
            ("少年白了发".to_string(), "梦江南".to_string()),
            "342273571708094124".to_string(),
        );
        uid_map.insert(
            ("风 闪".to_string(), "梦江南".to_string()),
            "999999999999999999".to_string(),
        );

        // 1. 精确匹配
        assert_eq!(
            lookup_mingyi_uid(&uid_map, "少年白了发", "梦江南"),
            Some("342273571708094124".to_string())
        );

        // 2. 查询侧带空格 → 精确匹配失败，去空格回退命中（游戏名不允许空格）
        assert_eq!(
            lookup_mingyi_uid(&uid_map, " 少年白了发 ", "梦江南"),
            Some("342273571708094124".to_string())
        );

        // 3. map 侧 key 带空格 → 去空格回退命中（含全角空格）
        assert_eq!(
            lookup_mingyi_uid(&uid_map, "风闪", "梦江南"),
            Some("999999999999999999".to_string())
        );

        // 4. 未命中：服务器不同
        assert_eq!(lookup_mingyi_uid(&uid_map, "少年白了发", "电信区"), None);

        // 5. 未命中：角色名不同
        assert_eq!(lookup_mingyi_uid(&uid_map, "糯闪", "梦江南"), None);

        // 6. 空 map
        let empty: HashMap<(String, String), String> = HashMap::new();
        assert_eq!(lookup_mingyi_uid(&empty, "少年白了发", "梦江南"), None);
    }

    /// 验证超过 7 天的 scanning 记录直接翻转 pending（扫描完成）
    #[test]
    fn test_flip_expired_scanning_records() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);

        let now_ms = chrono::Local::now().timestamp_millis();
        let eight_days_ago = now_ms - 8 * 24 * 3600 * 1000;
        let two_days_ago = now_ms - 2 * 24 * 3600 * 1000;

        // 8 天前的 scanning（应翻转）、2 天前的 scanning（应保留）、8 天前的 pending（不受影响）
        let expired_id = insert_scan_record_with_status(
            &conn,
            &account_id,
            &role_id,
            "scanning",
            eight_days_ago,
            "[]",
        );
        let recent_id = insert_scan_record_with_status(
            &conn,
            &account_id,
            &role_id,
            "scanning",
            two_days_ago,
            "[]",
        );
        let old_pending_id = insert_scan_record_with_status(
            &conn,
            &account_id,
            &role_id,
            "pending",
            eight_days_ago,
            "[]",
        );

        let flipped = flip_expired_scanning_records(&conn).expect("翻转应成功");
        assert_eq!(flipped, 1, "应只翻转 1 条超过 7 天的 scanning 记录");

        let status_of = |id: &str| -> String {
            conn.query_row(
                "SELECT status FROM records WHERE id = ?1",
                sql_params![id],
                |row| row.get(0),
            )
            .expect("should query status")
        };
        assert_eq!(
            status_of(&expired_id),
            "pending",
            "8 天前的 scanning 应翻转 pending"
        );
        assert_eq!(
            status_of(&recent_id),
            "scanning",
            "2 天前的 scanning 应保留待复核"
        );
        assert_eq!(
            status_of(&old_pending_id),
            "pending",
            "8 天前的 pending 不应被重复处理"
        );

        // 幂等：再次执行不产生新的翻转
        let flipped_again = flip_expired_scanning_records(&conn).expect("二次翻转应成功");
        assert_eq!(flipped_again, 0, "二次执行应无翻转（幂等）");
    }

    /// 验证启动时的全量翻转：不看记录年龄，所有 scanning 都转 pending，
    /// 只改状态不动 drops/data。
    #[test]
    fn test_flip_interrupted_scanning_records() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);

        let now_ms = chrono::Local::now().timestamp_millis();
        let two_days_ago = now_ms - 2 * 24 * 3600 * 1000;

        // 两天前的 scanning：7 天阈值不会碰它，但启动翻转必须处理
        let recent_scanning = insert_scan_record_with_status(
            &conn,
            &account_id,
            &role_id,
            "scanning",
            two_days_ago,
            r#"["掉落A"]"#,
        );
        // 已确认的记录不受影响
        let confirmed_id = insert_scan_record_with_status(
            &conn,
            &account_id,
            &role_id,
            "confirmed",
            two_days_ago,
            "[]",
        );

        let flipped = flip_all_scanning_records(&conn).expect("启动翻转应成功");
        assert_eq!(flipped, 1, "应翻转全部 scanning 记录，不看年龄");

        let status_of = |id: &str| -> String {
            conn.query_row(
                "SELECT status FROM records WHERE id = ?1",
                sql_params![id],
                |row| row.get(0),
            )
            .expect("should query status")
        };
        assert_eq!(
            status_of(&recent_scanning),
            "pending",
            "残留的 scanning 记录应转为待确认"
        );
        assert_eq!(
            status_of(&confirmed_id),
            "confirmed",
            "已确认记录不应被改动"
        );

        let drops: String = conn
            .query_row(
                "SELECT drops FROM records WHERE id = ?1",
                sql_params![&recent_scanning],
                |row| row.get(0),
            )
            .expect("should query drops");
        assert_eq!(drops, r#"["掉落A"]"#, "翻转只改状态，不应丢失已识别掉落");

        // 幂等
        assert_eq!(
            flip_all_scanning_records(&conn).expect("二次翻转应成功"),
            0,
            "二次执行应无翻转"
        );
    }

    #[test]
    fn level_filter_keeps_only_max_level_roles() {
        let mut levels: HashMap<String, i64> = HashMap::new();
        levels.insert("1001".into(), 50); // 当前赛季满级
        levels.insert("1002".into(), 30); // 练级中
        levels.insert("1003".into(), 130); // 旧赛季遗留的高等级角色
                                           // 1004 不在 OwnerInfo 里，等级未知

        assert!(
            should_scan_account_level("1001", &levels, Some(50)),
            "等级等于上限的角色必须扫描"
        );
        assert!(
            !should_scan_account_level("1002", &levels, Some(50)),
            "低于上限的角色不应扫描"
        );
        assert!(
            !should_scan_account_level("1003", &levels, Some(50)),
            "高于上限的旧赛季角色不应扫描"
        );
        assert!(
            should_scan_account_level("1004", &levels, Some(50)),
            "查不到等级的账号应保守保留"
        );
        assert!(
            should_scan_account_level("1002", &levels, None),
            "没有等级上限时不应过滤任何角色"
        );
        assert!(
            should_scan_account_level("1002", &levels, Some(0)),
            "等级上限非法时不应过滤任何角色"
        );
    }

    /// 验证 CD 预判：按 BOSS 粒度，只跳过「已被手工记录确认过的那个首领」。
    #[test]
    fn cd_preview_skips_only_bosses_covered_by_manual_record() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);

        let raids = vec![
            RaidEntry {
                name: "洛阳之战".to_string(),
                raid_id: "10人普通洛阳之战".to_string(),
                bosses: vec![
                    ("luoyangzhizhan_4".to_string(), "阿史那承庆".to_string()),
                    ("luoyangzhizhan_5".to_string(), "史朝义".to_string()),
                ],
            },
            RaidEntry {
                name: "范阳夜变".to_string(),
                raid_id: "10人普通范阳夜变".to_string(),
                bosses: vec![("fanyangyebian_1".to_string(), "史朝义".to_string())],
            },
        ];

        // 手工记录只确认了 4 号首领阿史那承庆，5 号史朝义没有确认。
        // 这正是实测的坑：整副本粒度下史朝义会被永久跳过，BOSS 粒度下它必须继续补。
        let now_ms = chrono::Local::now().timestamp_millis();
        let record_id = Uuid::new_v4().to_string();
        let now = chrono::Local::now().to_rfc3339();
        let data = serde_json::json!({
            "id": record_id,
            "accountId": account_id,
            "roleId": role_id,
            "roleName": "少年白了发",
            "server": "测试服",
            "raidName": "10人普通洛阳之战",
            "date": now_ms,
            "type": "raid",
            "source": "manual",
            "status": "confirmed",
            "bossIds": ["luoyangzhizhan_4"],
            "bossNames": ["阿史那承庆"],
        })
        .to_string();
        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, drops, created_at, updated_at)
             VALUES (?1, ?2, '洛阳之战', ?3, ?4, ?5, 'raid', 'manual', 'confirmed', '[]', ?6, ?6)",
            sql_params![record_id, data, account_id, role_id, now_ms, now],
        )
        .expect("should insert manual record");

        let jcl_of = |raid_full_name: &str, boss_name: &str| JclFileInfo {
            file_name: format!("{}-{}.jcl", raid_full_name, boss_name),
            timestamp: now_ms,
            raid_display_name: raid_full_name.to_string(),
            raid_id: 0,
            boss_name: boss_name.to_string(),
            boss_id: 0,
        };

        let covered = covered_raid_bosses(
            &conn,
            &account_id,
            &[
                jcl_of("10人普通洛阳之战", "阿史那承庆"),
                jcl_of("10人普通洛阳之战", "史朝义"),
                jcl_of("10人普通范阳夜变", "史朝义"),
            ],
            &raids,
            &role_id,
        );
        let luoyang = covered
            .get("10人普通洛阳之战")
            .expect("本周已有手工记录的副本应被预判命中");
        assert!(luoyang.covers("阿史那承庆"), "手工记录已确认的首领应被跳过");
        assert!(
            !luoyang.covers("史朝义"),
            "同副本里未被手工记录确认的首领不能被跳过，否则永久漏记"
        );
        assert!(
            !covered.contains_key("10人普通范阳夜变"),
            "没有手工记录的副本不能被跳过"
        );

        // 换一个角色 ID 查询：CD 按角色隔离，不应命中
        let other_covered = covered_raid_bosses(
            &conn,
            &account_id,
            &[jcl_of("10人普通洛阳之战", "阿史那承庆")],
            &raids,
            "another-role-id",
        );
        assert!(
            other_covered.is_empty(),
            "CD 按角色隔离，其他角色的手工记录不应影响本角色"
        );
    }

    /// bossNames 为空的手工记录（打了没过、只发工资/底薪）不代表任何首领被确认：
    /// 不应产生覆盖，更不能据此跳过结算补强。
    #[test]
    fn cd_preview_ignores_records_without_boss_info() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);

        let raids = vec![RaidEntry {
            name: "洛阳之战".to_string(),
            raid_id: "10人普通洛阳之战".to_string(),
            bosses: vec![("luoyangzhizhan_5".to_string(), "史朝义".to_string())],
        }];

        let now_ms = chrono::Local::now().timestamp_millis();
        let record_id = Uuid::new_v4().to_string();
        let now = chrono::Local::now().to_rfc3339();
        let data = serde_json::json!({
            "id": record_id,
            "accountId": account_id,
            "roleId": role_id,
            "raidName": "10人普通洛阳之战",
            "date": now_ms,
            "type": "raid",
            "source": "manual",
            "status": "confirmed",
        })
        .to_string();
        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, drops, created_at, updated_at)
             VALUES (?1, ?2, '洛阳之战', ?3, ?4, ?5, 'raid', 'manual', 'confirmed', '[]', ?6, ?6)",
            sql_params![record_id, data, account_id, role_id, now_ms, now],
        )
        .expect("should insert legacy manual record");

        let jcl = JclFileInfo {
            file_name: "legacy.jcl".to_string(),
            timestamp: now_ms,
            raid_display_name: "10人普通洛阳之战".to_string(),
            raid_id: 0,
            boss_name: "史朝义".to_string(),
            boss_id: 0,
        };
        let covered = covered_raid_bosses(&conn, &account_id, &[jcl], &raids, &role_id);
        assert!(covered.is_empty(), "无首领信息的手工记录不应产生任何覆盖");
    }

    /// 验证复核兜底：无法定位账号目录时直接标记扫描完成，保留原 data/drops
    #[test]
    fn test_mark_record_scan_complete() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);

        let now_ms = chrono::Local::now().timestamp_millis();
        let record_date = now_ms - 3 * 24 * 3600 * 1000;
        let record_id = insert_scan_record_with_status(
            &conn,
            &account_id,
            &role_id,
            "scanning",
            record_date,
            "[]",
        );

        // 用库中实际 data/drops 构造 StaleRecord，验证"保留原数据"语义
        let (db_data, db_drops): (String, String) = conn
            .query_row(
                "SELECT data, drops FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("should query record");
        let record = StaleRecord {
            id: record_id.clone(),
            account_id: account_id.clone(),
            data: db_data.clone(),
            drops: db_drops.clone(),
            record_date,
            status: "scanning".to_string(),
        };

        let outcome =
            mark_record_scan_complete_with_conn(&conn, &record, "测试：无法映射角色到茗伊账号")
                .expect("标记扫描完成应成功");
        assert!(matches!(outcome, VerifyOutcome::Flipped));

        // 状态翻转为 pending，data/drops 保留原值
        let (status, data, drops): (String, String, String) = conn
            .query_row(
                "SELECT status, data, drops FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("should query record");
        assert_eq!(status, "pending", "记录应被标记为扫描完成（pending）");
        assert_eq!(data, db_data, "原 data 应保留");
        assert_eq!(drops, db_drops, "原 drops 应保留");
    }

    /// 验证复核查询的 7 天下限：过期记录不再进入复核重扫范围
    #[test]
    fn test_query_stale_records_floor() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);

        let now_ms = chrono::Local::now().timestamp_millis();
        let cutoff_ms = now_ms; // 本次 JX3 启动时间
        let seven_days_ago_ms = now_ms - 7 * 24 * 3600 * 1000;

        // 3 天前的 scanning（在复核范围内）、8 天前的空 pending（超过下限，应排除）、
        // 3 天前的有掉落 pending（有数据，不属于孤儿记录，应排除）
        insert_scan_record_with_status(
            &conn,
            &account_id,
            &role_id,
            "scanning",
            now_ms - 3 * 24 * 3600 * 1000,
            "[]",
        );
        insert_scan_record_with_status(
            &conn,
            &account_id,
            &role_id,
            "pending",
            now_ms - 8 * 24 * 3600 * 1000,
            "[]",
        );
        insert_scan_record_with_status(
            &conn,
            &account_id,
            &role_id,
            "pending",
            now_ms - 3 * 24 * 3600 * 1000,
            r#"[{"name":"玄晶"}]"#,
        );

        let records = query_stale_records_for_verify(&conn, cutoff_ms, seven_days_ago_ms)
            .expect("查询应成功");
        assert_eq!(
            records.len(),
            1,
            "应只有 1 条记录进入复核（3 天前的 scanning）"
        );
        assert_eq!(records[0].status, "scanning");
    }

    /// 测试完整 confirm 流程：
    /// 插入 pending 记录 → 确认 → 验证记录在 records 表中状态已更新
    #[test]
    fn test_scan_records_confirm_flow() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let (record_id, _record_date) = insert_pending_scan_record(&conn, &account_id, &role_id);

        // 验证 pending 记录存在
        let pending_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM records WHERE status = 'pending'",
                [],
                |row| row.get(0),
            )
            .expect("should query pending count");
        assert_eq!(pending_count, 1, "应有 1 条 pending 记录");

        // === 模拟 confirm_record 逻辑 ===
        let current_data: String = conn
            .query_row(
                "SELECT data FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| row.get(0),
            )
            .expect("should read record data");

        let mut current_json: serde_json::Value =
            serde_json::from_str(&current_data).expect("should parse JSON");

        if let Some(obj) = current_json.as_object_mut() {
            obj.insert("source".to_string(), serde_json::json!("manual"));
            obj.insert("status".to_string(), serde_json::json!("confirmed"));
        }

        let updated_data = serde_json::to_string(&current_json).unwrap_or(current_data);
        let now = chrono::Local::now().to_rfc3339();

        conn.execute(
            "UPDATE records SET data = ?1, source = 'manual', status = 'confirmed', updated_at = ?2 WHERE id = ?3",
            sql_params![updated_data, now, record_id],
        )
        .expect("should update records");

        // 验证 records 表有 1 条记录
        let records_count_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM records", [], |row| row.get(0))
            .expect("should query records count");
        assert_eq!(records_count_after, 1, "confirm 后 records 表应有 1 条记录");

        // 验证 records 表中的 data 包含 confirmed 状态
        let confirmed_data: String = conn
            .query_row(
                "SELECT data FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| row.get(0),
            )
            .expect("should read confirmed record data");
        let confirmed_json: serde_json::Value =
            serde_json::from_str(&confirmed_data).expect("should parse confirmed JSON");
        assert_eq!(
            confirmed_json["status"], "confirmed",
            "data 中 status 应为 confirmed"
        );
        assert_eq!(
            confirmed_json["source"], "manual",
            "data 中 source 应为 manual"
        );
    }

    /// 测试指定角色和时间参数的完整流程：
    /// 角色=少年白了发, 时间=2026-06-28 12:00 (CST)
    #[test]
    fn test_scan_records_shaonianbailaofa_noon() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);

        // 使用 2026-06-28 12:00:00 CST (UTC+8) 作为开始时间
        // UTC: 2026-06-28 04:00:00 → Unix 秒: 1782619200 → 毫秒: 1782619200000
        let record_date: i64 = 1782619200000;

        let record_id = Uuid::new_v4().to_string();
        let now = chrono::Local::now().to_rfc3339();

        let data = serde_json::json!({
            "id": record_id,
            "accountId": account_id,
            "roleId": role_id,
            "raidName": "25人普通阆风悬城",
            "date": record_date,
            "type": "raid",
            "source": "auto",
            "status": "pending",
            "gold": 5000,
            "drops": ["笑妆娘", "唐醉", "张幼归", "无方", "阿史那承庆", "安䘵山"],
            "roleName": "少年白了发",
        })
        .to_string();

        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'raid', 'auto_scan', 'pending', ?7, ?8)",
            sql_params![record_id, data, "阆风悬城", account_id, role_id, record_date, now, now],
        )
        .expect("should insert scan record");

        // 验证 pending 记录的时间戳
        let stored_date: i64 = conn
            .query_row(
                "SELECT record_date FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| row.get(0),
            )
            .expect("should query record_date");
        assert_eq!(
            stored_date, record_date,
            "record_date 应为 2026-06-28 12:00 CST"
        );

        let pending_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM records WHERE status = 'pending' AND account_id = ?1",
                sql_params![account_id],
                |row| row.get(0),
            )
            .expect("should query pending count");
        assert_eq!(pending_count, 1, "少年白了发 应有 1 条 pending 记录");

        // 确认记录
        let current_data: String = conn
            .query_row(
                "SELECT data FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| row.get(0),
            )
            .expect("should read record data");

        let mut current_json: serde_json::Value =
            serde_json::from_str(&current_data).expect("should parse JSON");

        if let Some(obj) = current_json.as_object_mut() {
            obj.insert("source".to_string(), serde_json::json!("manual"));
            obj.insert("status".to_string(), serde_json::json!("confirmed"));
        }

        let updated_data = serde_json::to_string(&current_json).unwrap_or(current_data);

        conn.execute(
            "UPDATE records SET data = ?1, source = 'manual', status = 'confirmed', updated_at = ?2 WHERE id = ?3",
            sql_params![updated_data, now, record_id],
        ).expect("should update records");

        // 验证最终状态
        let records_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| row.get(0),
            )
            .expect("should query records");
        assert_eq!(records_count, 1, "少年白了发 的记录应仍在 records 表中");

        let confirmed_data: String = conn
            .query_row(
                "SELECT data FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| row.get(0),
            )
            .expect("should read confirmed data");
        let confirmed_json: serde_json::Value =
            serde_json::from_str(&confirmed_data).expect("should parse confirmed JSON");
        assert_eq!(confirmed_json["roleName"], "少年白了发");
        assert_eq!(confirmed_json["status"], "confirmed");
        assert_eq!(confirmed_json["date"].as_i64(), Some(record_date));
    }

    /// 测试完整 reject 流程：
    /// 插入 pending 记录 → 驳回 → 验证状态更新为 rejected
    #[test]
    fn test_scan_records_reject_flow() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let (record_id, _record_date) = insert_pending_scan_record(&conn, &account_id, &role_id);

        // 验证 pending 记录存在
        let pending_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM records WHERE status = 'pending'",
                [],
                |row| row.get(0),
            )
            .expect("should query pending count");
        assert_eq!(pending_count, 1, "应有 1 条 pending 记录");

        // === 模拟 reject_record 逻辑 ===
        let now = chrono::Local::now().to_rfc3339();

        if let Ok(data) = conn.query_row(
            "SELECT data FROM records WHERE id = ?1",
            sql_params![record_id],
            |row| row.get::<_, String>(0),
        ) {
            if let Ok(mut json) = serde_json::from_str::<serde_json::Value>(&data) {
                if let Some(obj) = json.as_object_mut() {
                    obj.insert("status".to_string(), serde_json::json!("rejected"));
                    let updated_data = serde_json::to_string(&json).unwrap_or(data);
                    conn.execute(
                        "UPDATE records SET data = ?1, status = 'rejected', updated_at = ?2 WHERE id = ?3",
                        sql_params![updated_data, now, record_id],
                    )
                    .expect("should reject record");
                }
            }
        }

        // 验证 records 状态已更新为 rejected
        let status: String = conn
            .query_row(
                "SELECT status FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| row.get(0),
            )
            .expect("should query status");
        assert_eq!(status, "rejected", "记录应被标记为 rejected");

        // 验证 records 表仍有 1 条记录（驳回不删除记录，只更新状态）
        let records_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM records", [], |row| row.get(0))
            .expect("should query records count");
        assert_eq!(records_count, 1, "驳回后 records 表应仍有 1 条记录");

        // 验证 data JSON 中也包含 rejected 状态
        let rejected_data: String = conn
            .query_row(
                "SELECT data FROM records WHERE id = ?1",
                sql_params![record_id],
                |row| row.get(0),
            )
            .expect("should read rejected data");
        let rejected_json: serde_json::Value =
            serde_json::from_str(&rejected_data).expect("should parse rejected JSON");
        assert_eq!(
            rejected_json["status"], "rejected",
            "data 中 status 应为 rejected"
        );
    }

    #[test]
    fn test_parse_jcl_filename_normal() {
        let result =
            parse_jcl_filename("2026-06-13-18-13-59-25人普通阆风悬城(794)-笑妆娘(137088).jcl");
        assert!(result.is_some());
        let info = result.unwrap();
        assert_eq!(info.raid_display_name, "25人普通阆风悬城");
        assert_eq!(info.boss_name, "笑妆娘");
        assert_eq!(info.raid_id, 794);
        assert_eq!(info.boss_id, 137088);
    }

    #[test]
    fn test_parse_jcl_filename_with_special_boss() {
        let result =
            parse_jcl_filename("2026-06-14-16-50-08-英雄天龙寺(683)-枯荣大师·幻影(129124).jcl");
        assert!(result.is_some());
        let info = result.unwrap();
        assert_eq!(info.raid_display_name, "英雄天龙寺");
        assert_eq!(info.boss_name, "枯荣大师·幻影");
    }

    #[test]
    fn test_parse_jcl_filename_empty_boss() {
        // BOSS 名为空的格式：副本名(副本ID)-(BOSS ID).jcl
        let result = parse_jcl_filename("2024-05-25-17-01-57-天山碎冰谷(127)-(46297).jcl");
        assert!(result.is_some());
        let info = result.unwrap();
        assert_eq!(info.raid_display_name, "天山碎冰谷");
        assert_eq!(info.raid_id, 127);
        assert_eq!(info.boss_name, "");
        assert_eq!(info.boss_id, 46297);
    }

    #[test]
    fn test_parse_jcl_filename_empty_boss_zero_id() {
        // BOSS ID 为 0 且 BOSS 名为空
        let result = parse_jcl_filename("2024-05-19-23-49-12-华山之巅(129)-(0).jcl");
        assert!(result.is_some());
        let info = result.unwrap();
        assert_eq!(info.raid_display_name, "华山之巅");
        assert_eq!(info.raid_id, 129);
        assert_eq!(info.boss_name, "");
        assert_eq!(info.boss_id, 0);
    }

    #[test]
    fn test_parse_jcl_filename_with_dot_in_name() {
        // 副本名包含 ·
        let result = parse_jcl_filename("2024-09-22-15-06-48-英雄上阳宫·观风殿(248)-(53903).jcl");
        assert!(result.is_some());
        let info = result.unwrap();
        assert_eq!(info.raid_display_name, "英雄上阳宫·观风殿");
        assert_eq!(info.raid_id, 248);
        assert_eq!(info.boss_id, 53903);
    }

    #[test]
    fn test_parse_jcl_filename_invalid() {
        assert!(parse_jcl_filename("invalid.jcl").is_none());
        assert!(parse_jcl_filename("2026-06-13-invalid.jcl").is_none());
    }

    #[test]
    fn test_match_raid_name_exact() {
        let raids = vec![RaidEntry {
            name: "阆风悬城".to_string(),
            raid_id: "25人普通阆风悬城".to_string(),
            bosses: vec![("1".to_string(), "笑妆娘".to_string())],
        }];

        let result = match_raid_name("25人普通阆风悬城", &raids);
        assert!(result.is_some());
        assert_eq!(result.unwrap().name, "阆风悬城");
    }

    #[test]
    fn test_match_raid_name_suffix() {
        let raids = vec![RaidEntry {
            name: "阆风悬城".to_string(),
            raid_id: "25人英雄阆风悬城".to_string(),
            bosses: vec![("1".to_string(), "笑妆娘".to_string())],
        }];

        // JCL 名后缀匹配 raids.id
        let result = match_raid_name("25人英雄阆风悬城", &raids);
        assert!(result.is_some());
        assert_eq!(result.unwrap().name, "阆风悬城");

        // raids.name 后缀匹配
        let result2 = match_raid_name("25人普通阆风悬城", &raids);
        assert!(result2.is_some());
        assert_eq!(result2.unwrap().name, "阆风悬城");
    }

    #[test]
    fn test_match_raid_name_no_match() {
        let raids: Vec<RaidEntry> = vec![];
        assert!(match_raid_name("不存在的副本", &raids).is_none());
    }

    #[test]
    fn test_match_raid_name_multi_candidates_no_prefix() {
        // JCL 无人数和难度前缀（如 "阆风悬城"），应匹配最低人数+最低难度
        let raids = vec![
            RaidEntry {
                name: "阆风悬城".to_string(),
                raid_id: "25人普通阆风悬城".to_string(),
                bosses: vec![],
            },
            RaidEntry {
                name: "阆风悬城".to_string(),
                raid_id: "10人普通阆风悬城".to_string(),
                bosses: vec![],
            },
            RaidEntry {
                name: "阆风悬城".to_string(),
                raid_id: "25人英雄阆风悬城".to_string(),
                bosses: vec![],
            },
        ];

        let result = match_raid_name("阆风悬城", &raids);
        assert!(result.is_some());
        assert_eq!(result.unwrap().raid_id, "10人普通阆风悬城");
    }

    #[test]
    fn test_match_raid_name_multi_candidates_with_player_count() {
        // JCL 有人数无难度（如 "25人阆风悬城"），应匹配相同人数+最低难度
        let raids = vec![
            RaidEntry {
                name: "阆风悬城".to_string(),
                raid_id: "10人普通阆风悬城".to_string(),
                bosses: vec![],
            },
            RaidEntry {
                name: "阆风悬城".to_string(),
                raid_id: "25人普通阆风悬城".to_string(),
                bosses: vec![],
            },
            RaidEntry {
                name: "阆风悬城".to_string(),
                raid_id: "25人英雄阆风悬城".to_string(),
                bosses: vec![],
            },
        ];

        let result = match_raid_name("25人阆风悬城", &raids);
        assert!(result.is_some());
        assert_eq!(result.unwrap().raid_id, "25人普通阆风悬城");
    }

    #[test]
    fn test_match_raid_name_multi_candidates_with_difficulty() {
        // JCL 有难度无人数（如 "英雄阆风悬城"），应匹配最低人数+相同难度
        let raids = vec![
            RaidEntry {
                name: "阆风悬城".to_string(),
                raid_id: "10人普通阆风悬城".to_string(),
                bosses: vec![],
            },
            RaidEntry {
                name: "阆风悬城".to_string(),
                raid_id: "25人普通阆风悬城".to_string(),
                bosses: vec![],
            },
            RaidEntry {
                name: "阆风悬城".to_string(),
                raid_id: "25人英雄阆风悬城".to_string(),
                bosses: vec![],
            },
        ];

        let result = match_raid_name("英雄阆风悬城", &raids);
        assert!(result.is_some());
        assert_eq!(result.unwrap().raid_id, "25人英雄阆风悬城");
    }

    #[test]
    fn test_cluster_raid_instances_single() {
        let jcl_files = vec![
            JclFileInfo {
                file_name: "2026-06-13-18-13-59-25人普通阆风悬城(794)-笑妆娘(137088).jcl"
                    .to_string(),
                timestamp: 1718265239000,
                raid_display_name: "25人普通阆风悬城".to_string(),
                raid_id: 794,
                boss_name: "笑妆娘".to_string(),
                boss_id: 137088,
            },
            JclFileInfo {
                file_name: "2026-06-13-18-30-00-25人普通阆风悬城(794)-唐醉(137089).jcl".to_string(),
                timestamp: 1718266200000,
                raid_display_name: "25人普通阆风悬城".to_string(),
                raid_id: 794,
                boss_name: "唐醉".to_string(),
                boss_id: 137089,
            },
        ];

        // 两个 JCL 都通关（is_kill=true）
        let mut jcl_analyses: HashMap<String, JclAnalysis> = HashMap::new();
        jcl_analyses.insert(
            "2026-06-13-18-13-59-25人普通阆风悬城(794)-笑妆娘(137088).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("笑妆娘".to_string()),
                fight_start_ms: 1718265239000,
                fight_end_ms: 1718265299000,
                is_kill: true,
            },
        );
        jcl_analyses.insert(
            "2026-06-13-18-30-00-25人普通阆风悬城(794)-唐醉(137089).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("唐醉".to_string()),
                fight_start_ms: 1718266200000,
                fight_end_ms: 1718266260000,
                is_kill: true,
            },
        );

        let instances = cluster_raid_instances("test_account", jcl_files, &jcl_analyses, &[]);
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].bosses_killed.len(), 2);
        assert_eq!(instances[0].boss_kill_count, 2);
    }

    #[test]
    fn test_cluster_raid_instances_different_raids() {
        let jcl_files = vec![
            JclFileInfo {
                file_name: "2026-06-13-18-13-59-25人普通阆风悬城(794)-笑妆娘(137088).jcl"
                    .to_string(),
                timestamp: 1718265239000,
                raid_display_name: "25人普通阆风悬城".to_string(),
                raid_id: 794,
                boss_name: "笑妆娘".to_string(),
                boss_id: 137088,
            },
            JclFileInfo {
                file_name: "2026-06-13-19-00-00-英雄天龙寺(683)-枯荣大师(129124).jcl".to_string(),
                timestamp: 1718266800000,
                raid_display_name: "英雄天龙寺".to_string(),
                raid_id: 683,
                boss_name: "枯荣大师".to_string(),
                boss_id: 129124,
            },
        ];

        // 两个 JCL 都通关
        let mut jcl_analyses: HashMap<String, JclAnalysis> = HashMap::new();
        jcl_analyses.insert(
            "2026-06-13-18-13-59-25人普通阆风悬城(794)-笑妆娘(137088).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("笑妆娘".to_string()),
                fight_start_ms: 1718265239000,
                fight_end_ms: 1718265299000,
                is_kill: true,
            },
        );
        jcl_analyses.insert(
            "2026-06-13-19-00-00-英雄天龙寺(683)-枯荣大师(129124).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("枯荣大师".to_string()),
                fight_start_ms: 1718266800000,
                fight_end_ms: 1718266860000,
                is_kill: true,
            },
        );

        let instances = cluster_raid_instances("test_account", jcl_files, &jcl_analyses, &[]);
        assert_eq!(instances.len(), 2);
    }

    #[test]
    fn test_cluster_raid_instances_filter_wipes() {
        // 第二条 JCL is_kill=false（拉托），应被过滤
        let jcl_files = vec![
            JclFileInfo {
                file_name: "2026-06-13-18-13-59-25人普通阆风悬城(794)-笑妆娘(137088).jcl"
                    .to_string(),
                timestamp: 1718265239000,
                raid_display_name: "25人普通阆风悬城".to_string(),
                raid_id: 794,
                boss_name: "笑妆娘".to_string(),
                boss_id: 137088,
            },
            JclFileInfo {
                file_name: "2026-06-13-18-30-00-25人普通阆风悬城(794)-唐醉(137089).jcl".to_string(),
                timestamp: 1718266200000,
                raid_display_name: "25人普通阆风悬城".to_string(),
                raid_id: 794,
                boss_name: "唐醉".to_string(),
                boss_id: 137089,
            },
        ];

        // 第一条通关，第二条拉托
        let mut jcl_analyses: HashMap<String, JclAnalysis> = HashMap::new();
        jcl_analyses.insert(
            "2026-06-13-18-13-59-25人普通阆风悬城(794)-笑妆娘(137088).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("笑妆娘".to_string()),
                fight_start_ms: 1718265239000 + 60_000,
                fight_end_ms: 1718265239000 + 120_000,
                is_kill: true,
            },
        );
        jcl_analyses.insert(
            "2026-06-13-18-30-00-25人普通阆风悬城(794)-唐醉(137089).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("唐醉".to_string()),
                fight_start_ms: 1718266200000 + 60_000,
                fight_end_ms: 1718266200000 + 120_000,
                is_kill: false,
            },
        );

        let instances = cluster_raid_instances("test_account", jcl_files, &jcl_analyses, &[]);
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].bosses_killed.len(), 1);
        assert_eq!(instances[0].boss_kill_count, 1);
        // 第一个成功 JCL 的文件名时间 = start_time
        assert_eq!(instances[0].start_time, 1718265239000);
        // fight_start_ms = first_gold_time
        assert_eq!(instances[0].first_gold_time, 1718265239000 + 60_000);
        // 最后一个成功 JCL 的 fight_end_ms = end_time
        assert_eq!(instances[0].end_time, 1718265239000 + 120_000);
        // last_jcl_time 仍为最后一个 JCL（含拉托）的文件名时间
        assert_eq!(instances[0].last_jcl_time, 1718266200000);
    }

    #[test]
    fn test_cluster_raid_instances_all_wipes_skipped() {
        // 整组全为拉托（is_kill=false），应跳过不创建实例
        let jcl_files = vec![
            JclFileInfo {
                file_name: "2026-06-13-18-13-59-25人普通阆风悬城(794)-笑妆娘(137088).jcl"
                    .to_string(),
                timestamp: 1718265239000,
                raid_display_name: "25人普通阆风悬城".to_string(),
                raid_id: 794,
                boss_name: "笑妆娘".to_string(),
                boss_id: 137088,
            },
            JclFileInfo {
                file_name: "2026-06-13-18-30-00-25人普通阆风悬城(794)-唐醉(137089).jcl".to_string(),
                timestamp: 1718266200000,
                raid_display_name: "25人普通阆风悬城".to_string(),
                raid_id: 794,
                boss_name: "唐醉".to_string(),
                boss_id: 137089,
            },
        ];

        // 两个 JCL 都拉托
        let mut jcl_analyses: HashMap<String, JclAnalysis> = HashMap::new();
        jcl_analyses.insert(
            "2026-06-13-18-13-59-25人普通阆风悬城(794)-笑妆娘(137088).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("笑妆娘".to_string()),
                fight_start_ms: 1718265239000,
                fight_end_ms: 1718265299000,
                is_kill: false,
            },
        );
        jcl_analyses.insert(
            "2026-06-13-18-30-00-25人普通阆风悬城(794)-唐醉(137089).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("唐醉".to_string()),
                fight_start_ms: 1718266200000,
                fight_end_ms: 1718266260000,
                is_kill: false,
            },
        );

        let instances = cluster_raid_instances("test_account", jcl_files, &jcl_analyses, &[]);
        assert_eq!(instances.len(), 0, "全为拉托应跳过不创建实例");
    }

    #[test]
    fn test_cluster_raid_instances_require_confirmed_kill_for_every_raid() {
        let raids = [
            ("10人普通洛阳之战", 828, "伊曼·寂夜", "伊曼·逐焰"),
            ("25人普通洛阳之战", 828, "伊曼·寂夜", "伊曼·逐焰"),
            ("25人英雄洛阳之战", 828, "伊曼·寂夜", "伊曼·逐焰"),
            ("25人英雄阆风悬城", 795, "唐怀仁", "须罗巨傀"),
        ];
        // None 表示缺少解析结果；明确成功后出现未确认或缺失日志，不应覆盖已有击杀。
        let scenarios: &[(&[Option<bool>], Option<usize>)] = &[
            (&[Some(false)], None),
            (&[Some(false), Some(false)], None),
            (&[None, None], None),
            (&[Some(false), Some(false), Some(true)], Some(2)),
            (&[Some(false), Some(true), Some(false)], Some(1)),
            (&[Some(true), Some(true)], Some(1)),
            (&[Some(true), None], Some(0)),
        ];

        for (raid_name, map_id, boss_name, entity_name) in raids {
            for file_boss_name in [boss_name, entity_name] {
                for &(outcomes, expected_index) in scenarios {
                    let mut analyses = HashMap::new();
                    let files: Vec<JclFileInfo> = outcomes
                        .iter()
                        .enumerate()
                        .map(|(index, outcome)| {
                            let timestamp = 1_700_000_000_000 + index as i64 * 60_000;
                            let file_name =
                                format!("{}-{}-{}.jcl", raid_name, file_boss_name, index);
                            if let Some(is_kill) = outcome {
                                analyses.insert(
                                    file_name.clone(),
                                    JclAnalysis {
                                        boss_name: Some(boss_name.to_string()),
                                        fight_start_ms: timestamp,
                                        fight_end_ms: timestamp + 30_000,
                                        is_kill: *is_kill,
                                    },
                                );
                            }
                            JclFileInfo {
                                file_name,
                                timestamp,
                                raid_display_name: raid_name.to_string(),
                                raid_id: map_id,
                                boss_name: file_boss_name.to_string(),
                                boss_id: 1,
                            }
                        })
                        .collect();

                    let instances =
                        cluster_raid_instances("test_account", files.clone(), &analyses, &[]);
                    let context = format!("{} / {} / {:?}", raid_name, file_boss_name, outcomes);
                    if let Some(index) = expected_index {
                        assert_eq!(instances.len(), 1, "{}", context);
                        let instance = &instances[0];
                        assert_eq!(instance.boss_kill_count, 1, "{}", context);
                        assert_eq!(
                            instance.jcl_files,
                            vec![files[index].file_name.clone()],
                            "{}",
                            context
                        );
                        assert_eq!(instance.jcl_boss_names, vec![boss_name], "{}", context);
                        assert_eq!(
                            instance.end_time,
                            files[index].timestamp + 30_000,
                            "{}",
                            context
                        );
                        assert_eq!(
                            instance.last_jcl_time,
                            files.last().unwrap().timestamp,
                            "{}",
                            context
                        );
                    } else {
                        assert!(instances.is_empty(), "无确认击杀不得补记：{}", context);
                    }
                }
            }
        }
    }

    /// 洛阳之战逐焰文件仍映射为寂夜本体，但无明确完成信号时不能由聚类兜底记为击杀。
    #[test]
    fn test_analyze_jcl_luoyang_clone_uses_generic_boss_resolution() {
        let raid_bosses = vec![("luoyangzhizhan_3".to_string(), "伊曼·寂夜".to_string())];
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture(
            "luoyang-clone-only.jcl",
            concat!(
                "crc\t1\t1700000000\t0\t1\t{true,\"fight\",0}\n",
                "crc\t2\t1700000001\t0\t8\t{101,\"伊曼·逐焰\",61001,0,0,0,0,0}\n",
                "crc\t3\t1700000002\t0\t8\t{202,\"伊曼·寂夜\",61002,0,0,0,0,0}\n",
                "crc\t4\t1700000003\t0\t9\t{101,true,100}\n",
                "crc\t5\t1700000004\t0\t9\t{202,true,100}\n",
                "crc\t6\t1700000005\t0\t28\t{101,999}\n",
                "crc\t7\t1700000006\t0\t7\t{101}\n",
            ),
        );

        let analysis =
            analyze_jcl(&jcl_path, "伊曼·逐焰", 61001, &raid_bosses).expect("临时 JCL 应可解析");
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");

        assert_eq!(analysis.boss_name.as_deref(), Some("伊曼·寂夜"));
        assert!(
            !analysis.is_kill,
            "仅解析单份 JCL 时，逐焰的死亡/离场不产生寂夜的明确击杀信号"
        );

        // 覆盖静态配置中的 10人普通、25人普通、25人英雄三种副本显示名。
        // 逐焰拉脱不能仅因文件名与内容首领不同而提前计入寂夜。
        for raid_display_name in ["10人普通洛阳之战", "25人普通洛阳之战", "25人英雄洛阳之战"]
        {
            let clone_file = format!("{}-逐焰.jcl", raid_display_name);
            let next_boss_file = format!("{}-阿史那承庆.jcl", raid_display_name);
            let clone_timestamp = 1_700_000_000_000;
            let mut analyses = HashMap::new();
            analyses.insert(clone_file.clone(), analysis.clone());
            analyses.insert(
                next_boss_file.clone(),
                JclAnalysis {
                    boss_name: Some("阿史那承庆".to_string()),
                    fight_start_ms: clone_timestamp + 60_000,
                    fight_end_ms: clone_timestamp + 90_000,
                    is_kill: true,
                },
            );
            let instances = cluster_raid_instances(
                "test_account",
                vec![
                    JclFileInfo {
                        file_name: clone_file,
                        timestamp: clone_timestamp,
                        raid_display_name: raid_display_name.to_string(),
                        raid_id: 900,
                        boss_name: "伊曼·逐焰".to_string(),
                        boss_id: 61001,
                    },
                    JclFileInfo {
                        file_name: next_boss_file,
                        timestamp: clone_timestamp + 60_000,
                        raid_display_name: raid_display_name.to_string(),
                        raid_id: 900,
                        boss_name: "阿史那承庆".to_string(),
                        boss_id: 62001,
                    },
                ],
                &analyses,
                &[],
            );

            assert_eq!(
                instances.len(),
                1,
                "{} 应产出后续 BOSS 的副本实例",
                raid_display_name
            );
            assert_eq!(
                instances[0].jcl_boss_names,
                vec!["阿史那承庆"],
                "{} 中无完成信号的逐焰文件不能由聚类兜底解析为寂夜击杀",
                raid_display_name
            );
        }
    }

    #[test]
    fn test_generic_reset_signals_are_raid_metadata_invariant() {
        let contents = concat!(
            "crc\t1\t1700000000\t0\t1\t{true,\"fight\",0}\n",
            "crc\t2\t1700000001\t0\t8\t{101,\"测试首领\",138376,0,0,0,0,192}\n",
            "crc\t3\t1700000002\t0\t9\t{101,true,100,100}\n",
            "crc\t4\t1700000003\t0\t9\t{101,false,100,100}\n",
            "crc\t5\t1700000004\t0\t7\t{101}\n",
            "crc\t6\t1700000005\t0\t1\t{false,\"fight\",5}\n",
        );
        for (raid_name, map_id, business_id) in [
            ("洛阳之战", 828, "luoyangzhizhan_4"),
            ("25人英雄阆风悬城", 795, "other_1"),
        ] {
            let file_name = format!(
                "2026-10-29-22-22-20-{}({})-测试首领(138376).jcl",
                raid_name, map_id
            );
            let raid_bosses = vec![(business_id.to_string(), "测试首领".to_string())];
            let (temp_dir, jcl_path) = write_gbk_jcl_fixture(&file_name, contents);
            let analysis = analyze_jcl(&jcl_path, "测试首领", 138376, &raid_bosses)
                .expect("临时 JCL 应可解析");
            fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
            assert!(
                !analysis.is_kill,
                "仅脱战、离场和朝向 192 不能判定击杀：{} / {} / {}",
                raid_name, map_id, business_id
            );
        }
    }

    #[test]
    fn test_luoyang_accepts_jiye_chest_without_achievement() {
        let raid_bosses = vec![("luoyangzhizhan_3".to_string(), "伊曼·寂夜".to_string())];
        let (chest_dir, chest_path) = write_gbk_jcl_fixture(
            "2026-10-29-22-09-07-洛阳之战(828)-伊曼·寂夜(138932).jcl",
            concat!(
                "crc\t1\t1700000200\t0\t1\t{true,\"fight\",0}\n",
                "crc\t2\t1700000201\t0\t8\t{202,\"伊曼·寂夜\",138932,0,0,0,0,0}\n",
                "crc\t3\t1700000202\t0\t9\t{202,true,100,100}\n",
                "crc\t4\t1700000203\t0\t8\t{303,\"伊曼寂夜宝箱\",0,0,0,0,0,0}\n",
                "crc\t5\t1700000204\t0\t1\t{false,\"fight\",4}\n",
            ),
        );
        let chest =
            analyze_jcl(&chest_path, "伊曼·寂夜", 138932, &raid_bosses).expect("宝箱 JCL 应可解析");
        fs::remove_dir_all(chest_dir).expect("临时 JCL 目录应可删除");
        assert!(chest.is_kill, "没有成就消息时也应根据对应首领宝箱识别成功");
    }

    #[test]
    fn test_achievement_messages_do_not_affect_either_boss_path() {
        let raid_bosses = vec![
            ("luoyangzhizhan_3".to_string(), "伊曼·寂夜".to_string()),
            ("luoyangzhizhan_4".to_string(), "阿史那承庆".to_string()),
        ];
        let cases = [
            (
                "阿史那承庆", 138376,
                concat!(
                    "crc\t2\t1700000301\t0\t8\t{101,\"阿史那承庆\",138376,0,0,0,0,0}\n",
                    "crc\t3\t1700000302\t0\t9\t{101,true,100,100}\n",
                ),
                "crc\t7\t1700000306\t0\t8\t{303,\"阿史那承庆宝箱\",140033,0,0,0,0,0}\n",
                "crc\t6\t1700000305\t0\t18\t{\"[全胜！洛阳之战]：4/5，击败阿史那承庆(完成)\\n\",\"MSG_SYS\"}\n",
            ),
            (
                "伊曼·逐焰", 138933,
                concat!(
                    "crc\t2\t1700000301\t0\t8\t{101,\"伊曼·逐焰\",138933,0,0,0,0,0}\n",
                    "crc\t3\t1700000302\t0\t8\t{202,\"伊曼·寂夜\",138932,0,0,0,0,0}\n",
                    "crc\t4\t1700000303\t0\t9\t{101,true,100,100}\n",
                    "crc\t5\t1700000304\t0\t9\t{202,true,100,100}\n",
                ),
                "crc\t7\t1700000306\t0\t8\t{303,\"伊曼寂夜宝箱\",140032,0,0,0,0,0}\n",
                "crc\t6\t1700000305\t0\t18\t{\"[全胜！洛阳之战]：3/5，击败伊曼寂夜、伊曼逐焰(完成)\\n\",\"MSG_SYS\"}\n",
            ),
        ];
        for (boss_name, boss_id, actors, chest, achievement) in cases {
            for with_chest in [false, true] {
                let mut baseline = None;
                for repetitions in [0, 1, 3] {
                    let mut contents =
                        String::from("crc\t1\t1700000300\t0\t1\t{true,\"fight\",0}\n");
                    contents.push_str(actors);
                    for _ in 0..repetitions {
                        contents.push_str(achievement);
                    }
                    if with_chest {
                        contents.push_str(chest);
                    }
                    contents.push_str("crc\t8\t1700000307\t0\t1\t{false,\"fight\",7}\n");
                    let file_name = format!(
                        "2026-10-29-22-09-07-洛阳之战(828)-{}({}).jcl",
                        boss_name, boss_id
                    );
                    let (temp_dir, jcl_path) = write_gbk_jcl_fixture(&file_name, &contents);
                    let analysis = analyze_jcl(&jcl_path, boss_name, boss_id, &raid_bosses)
                        .expect("成就不变性样本应可解析");
                    fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
                    assert_eq!(analysis.is_kill, with_chest, "成就消息不能补充击杀依据");
                    let snapshot = (
                        analysis.boss_name,
                        analysis.fight_start_ms,
                        analysis.fight_end_ms,
                        analysis.is_kill,
                    );
                    if let Some(expected) = &baseline {
                        assert_eq!(
                            &snapshot, expected,
                            "成就出现、缺失或重复不应改变任何解析结果"
                        );
                    } else {
                        baseline = Some(snapshot);
                    }
                }
            }
        }
    }

    #[test]
    fn test_jcl_cache_key_versions_all_raids_after_analysis_changes() {
        for file_name in [
            "2026-10-29-22-29-08-洛阳之战(828)-阿史那承庆(138376).jcl",
            "2026-10-29-22-29-08-25人英雄阆风悬城(795)-阿史那承庆(138376).jcl",
        ] {
            assert_eq!(
                jcl_cache_key(Path::new(file_name)),
                format!("{}{}", JCL_ANALYSIS_CACHE_VERSION, file_name),
                "解析规则更新后，旧缓存均须重算"
            );
        }
    }

    #[test]
    fn test_jcl_versioned_cache_ignores_old_entries_and_still_uses_mtime() {
        let raid_bosses = vec![("business_1".to_string(), "普通首领".to_string())];
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture(
            "2026-10-30-10-00-00-任意副本(999)-普通首领(61001).jcl",
            concat!(
                "crc\t1\t1700001100\t0\t1\t{true,\"fight\",0}\n",
                "crc\t2\t1700001101\t0\t8\t{101,\"普通首领\",61001,0,0,0,0,0}\n",
                "crc\t3\t1700001102\t0\t9\t{101,true,100,100}\n",
            ),
        );
        let conn = Connection::open_in_memory().expect("内存数据库应可创建");
        conn.execute_batch(
            "CREATE TABLE jcl_cache (
                file_path TEXT PRIMARY KEY,
                file_mtime INTEGER NOT NULL,
                boss_name TEXT,
                fight_start_ms INTEGER NOT NULL,
                fight_end_ms INTEGER NOT NULL,
                is_kill INTEGER NOT NULL,
                players TEXT,
                early_dead TEXT,
                cached_at TEXT NOT NULL
            )",
        )
        .expect("内存缓存表应可创建");
        let mtime = get_file_mtime(&jcl_path);
        let raw_path = jcl_path.to_string_lossy().to_string();
        for old_key in [
            raw_path.clone(),
            format!("jcl-luoyang-v2|{}", raw_path),
            format!("jcl-analysis-v3|{}", raw_path),
            format!("jcl-analysis-v4|{}", raw_path),
            format!("jcl-analysis-v5|{}", raw_path),
            format!("jcl-analysis-v6|{}", raw_path),
            format!("jcl-analysis-v7|{}", raw_path),
            format!("jcl-analysis-v8|{}", raw_path),
        ] {
            set_jcl_cache(
                &conn,
                &old_key,
                mtime,
                &JclAnalysis {
                    boss_name: Some("普通首领".to_string()),
                    fight_start_ms: 1,
                    fight_end_ms: 2,
                    is_kill: true,
                },
            );
        }

        let first = analyze_jcl_cached(&conn, &jcl_path, "普通首领", 61001, &raid_bosses)
            .expect("版本化缓存首次应重新解析");
        assert!(!first.is_kill, "旧版缓存必须按当前规则重新解析");
        let cache_key = jcl_cache_key(&jcl_path);
        assert!(
            get_jcl_cache(&conn, &cache_key, mtime).is_some(),
            "新键应写入并复用"
        );
        assert!(
            get_jcl_cache(&conn, &cache_key, mtime + 1).is_none(),
            "文件 mtime 改变时版本化缓存仍须失效"
        );
        let second = analyze_jcl_cached(&conn, &jcl_path, "普通首领", 61001, &raid_bosses)
            .expect("新键缓存命中应可读取");
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
        assert!(!second.is_kill);
    }

    #[test]
    fn test_false_cache_hit_can_promote_without_cache_writeback() {
        let bosses = vec![("boss_1".to_string(), "测试首领".to_string())];
        let (temp_dir, path) = write_gbk_jcl_fixture(
            "cached-candidate.jcl",
            concat!(
                "crc\t1\t1700000000\t0\t1\t{true,\"fixture::U123456/1\",0}\n",
                "crc\t2\t1700000001\t0\t8\t{9001,\"测试首领\",61001,0,0,0,0}\n",
                "crc\t3\t1700000002\t0\t9\t{9001,true,100,100,0,0}\n",
                "crc\t4\t1700000003\t0\t21\t{111,9001,0,0,0,0,0,0,{[13]=100,[14]=0}}\n",
                "crc\t5\t1700000004\t0\t9\t{9001,false,100,100,0,0}\n",
                "crc\t6\t1700000005\t0\t1\t{false,\"fixture::U123456/1\",5}\n",
            ),
        );
        let conn = Connection::open_in_memory().expect("内存数据库应可创建");
        conn.execute_batch("CREATE TABLE jcl_cache (file_path TEXT PRIMARY KEY, file_mtime INTEGER NOT NULL, boss_name TEXT, fight_start_ms INTEGER NOT NULL, fight_end_ms INTEGER NOT NULL, is_kill INTEGER NOT NULL, players TEXT, early_dead TEXT, cached_at TEXT NOT NULL)")
            .expect("缓存表应可创建");
        let first = analyze_jcl_cached(&conn, &path, "测试首领", 61001, &bosses).expect("首次解析");
        assert!(!first.is_kill);
        let cached = analyze_jcl_cached(&conn, &path, "测试首领", 61001, &bosses)
            .expect("未确认击杀的缓存命中");
        assert!(!cached.is_kill, "缓存只存JCL强证据");
        let candidate = DamageCompletionCandidate {
            boss_name: "测试首领".to_string(),
            fight_end_ms: cached.fight_end_ms,
            kill_sec: cached.fight_end_ms / 1000,
            chest_seen: false,
        };
        let mut candidates = HashMap::new();
        candidates.insert("cached-candidate.jcl".to_string(), candidate.clone());
        assert_eq!(
            select_damage_reward_promotions(
                &candidates,
                &[candidate.fight_end_ms],
                &[candidate.fight_end_ms / 1000 - 5]
            ),
            HashSet::from(["cached-candidate.jcl".to_string()])
        );
        let cache = get_jcl_cache(&conn, &jcl_cache_key(&path), get_file_mtime(&path))
            .expect("强证据缓存仍存在");
        assert!(!cache.is_kill, "外部补强不得回写JCL缓存");
        fs::remove_dir_all(temp_dir).expect("临时目录应可删除");
    }

    #[test]
    fn settlement_candidate_requires_a_map_bound_finished_attempt() {
        let bosses = vec![("boss_1".into(), "首领".into())];
        let (dir, path) = write_gbk_jcl_fixture(
            "settlement.jcl",
            concat!(
                "crc\t1\t100\t0\t1\t{true,\"test::U123/1\",0,835}\n",
                "crc\t2\t101\t1\t8\t{9001,\"首领\",61001,0,0,0,0}\n",
                "crc\t3\t101\t2\t9\t{9001,true,100,100}\n",
                "crc\t4\t102\t3\t21\t{111,9001,0,0,0,0,0,0,{[13]=70,[14]=0}}\n",
                "crc\t5\t103\t4\t9\t{9001,false,30,100}\n",
                "crc\t6\t104\t5\t1\t{false,\"test::U123/1\",4,835}\n",
            ),
        );

        for (map_id, uid, expected) in
            [(835, "123", true), (828, "123", false), (835, "124", false)]
        {
            let attempt = analyze_completion_candidate(
                &path,
                "首领",
                61001,
                &bosses,
                uid,
                CompletionProof::EncounterSettlement { map_id },
            );
            assert_eq!(attempt.is_some(), expected);
        }
        fs::remove_dir_all(dir).expect("临时目录应可删除");
    }

    #[test]
    fn test_treasure_box_alias_requires_configured_owner_and_fresh_chest() {
        let boss = "阿史那承庆";
        let owner = "luoyangzhizhan_4";
        let enter = "crc\t3\t1700000002\t2\t9\t{100,true,100,100}\n";
        for (template, prefix, boss_id, participates, stale, expected) in [
            (141647, "垂天浮屠", owner, true, false, true),
            (141646, "垂天浮屠", owner, true, false, true),
            (141651, "垂天浮屠", owner, true, false, true),
            (141648, "垂天浮屠", owner, true, false, false),
            (141647, "垂天浮屠幻影", owner, true, false, false),
            (
                141647,
                "垂天浮屠",
                "langfengxuancheng_4",
                true,
                false,
                false,
            ),
            (141647, "垂天浮屠", owner, false, false, false),
            (141647, "垂天浮屠", owner, true, true, false),
        ] {
            let chest = format!("{{101,\"{prefix}宝箱\",{template},0,0,0,0}}");
            let mut contents = String::new();
            if stale {
                contents.push_str(&format!("crc\t0\t1699999999\t0\t8\t{chest}\n"));
            }
            contents.push_str("crc\t1\t1700000000\t0\t1\t{true,\"fight\",0}\n");
            contents.push_str("crc\t2\t1700000001\t1\t8\t{100,\"阿史那承庆\",139323,0,0,0,0}\n");
            if participates {
                contents.push_str(enter);
            }
            contents.push_str(&format!("crc\t4\t1700000003\t3\t8\t{chest}\n"));
            contents.push_str("crc\t5\t1700000004\t4\t1\t{false,\"fight\",4}\n");
            let (temp_dir, path) = write_gbk_jcl_fixture("alias.jcl", &contents);
            let bosses = vec![(boss_id.to_string(), boss.to_string())];
            let analysis = analyze_jcl(&path, boss, 139323, &bosses).expect("宝箱样本应可解析");
            fs::remove_dir_all(temp_dir).expect("临时目录应可删除");
            assert_eq!(
                analysis.is_kill, expected,
                "{template} {prefix} {boss_id} {participates} {stale}"
            );
        }
    }

    #[test]
    fn test_treasure_box_name_matches_directly_or_without_dots() {
        let bosses = vec![("boss_1".to_string(), "伊曼·寂夜".to_string())];
        for name in ["伊曼·寂夜", "伊曼寂夜", "伊曼.寂夜", "伊·曼.寂夜"] {
            assert_eq!(match_treasure_box_boss(name, &bosses), Some("伊曼·寂夜"));
        }
        for name in ["", ".·", "伊曼寂夜幻影", "伊曼寂", "伊曼-寂夜"] {
            assert_eq!(match_treasure_box_boss(name, &bosses), None, "{}", name);
        }
        let plain = vec![("boss_1".to_string(), "伊曼寂夜".to_string())];
        assert_eq!(
            match_treasure_box_boss("伊曼·寂夜", &plain),
            Some("伊曼寂夜")
        );
        let ascii = vec![("boss_1".to_string(), "伊曼.寂夜".to_string())];
        assert_eq!(
            match_treasure_box_boss("伊曼寂夜", &ascii),
            Some("伊曼.寂夜")
        );
    }

    #[test]
    fn test_treasure_box_name_prefers_exact_match_and_rejects_dot_collisions() {
        let bosses = vec![
            ("boss_1".to_string(), "甲·乙".to_string()),
            ("boss_2".to_string(), "甲乙".to_string()),
        ];
        assert_eq!(match_treasure_box_boss("甲乙", &bosses), Some("甲乙"));
        assert_eq!(match_treasure_box_boss("甲·乙", &bosses), Some("甲·乙"));
        assert_eq!(match_treasure_box_boss("甲.乙", &bosses), None);
    }

    #[test]
    fn test_treasure_box_name_matching_is_generic_with_or_without_config() {
        for configured in [true, false] {
            for (boss_name, chest_name, expected_kill) in [
                ("伊曼·寂夜", "伊曼·寂夜宝箱", true),
                ("伊曼·寂夜", "伊曼寂夜宝箱", true),
                ("伊曼.寂夜", "伊曼寂夜宝箱", true),
                ("伊曼寂夜", "伊曼·寂夜宝箱", true),
                ("伊曼·寂夜", "伊曼寂夜幻影宝箱", false),
            ] {
                let bosses = if configured {
                    vec![("other_1".to_string(), boss_name.to_string())]
                } else {
                    Vec::new()
                };
                let file_name = format!(
                    "2026-10-30-10-00-00-测试副本(999)-{}(138932).jcl",
                    boss_name
                );
                let contents = format!(
                    concat!(
                        "crc\t1\t1700000200\t0\t1\t{{true,\"fight\",0}}\n",
                        "crc\t2\t1700000201\t0\t8\t{{101,\"{}\",138932,0,0,0,0,0}}\n",
                        "crc\t3\t1700000202\t0\t9\t{{101,true,100,100}}\n",
                        "crc\t4\t1700000203\t0\t8\t{{303,\"{}\",140032,0,0,0,0,0}}\n",
                        "crc\t5\t1700000204\t0\t1\t{{false,\"fight\",4}}\n"
                    ),
                    boss_name, chest_name
                );
                let (temp_dir, jcl_path) = write_gbk_jcl_fixture(&file_name, &contents);
                let analysis = analyze_jcl(&jcl_path, boss_name, 138932, &bosses)
                    .expect("宝箱匹配样本应可解析");
                fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
                assert_eq!(
                    analysis.is_kill, expected_kill,
                    "配置={}，首领={}，宝箱={}",
                    configured, boss_name, chest_name
                );
            }
        }
    }

    #[test]
    fn test_treasure_box_naming_contract_holds_for_all_configured_raids() {
        // 契约：宝箱 NPC 按「首领名+宝箱」命名，因此新副本落地时**不需要**登记宝箱模板。
        // 该契约成立的唯一前提是：每个首领名在所属副本内能唯一解析成该首领。
        // 本测试直接以 static_raids.json 为输入守住这条前提，避免新增副本时
        // 出现重名/近名首领，导致「X宝箱」被误认领或识别不到。
        let raids: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../db/static_raids.json"))
                .expect("静态副本 JSON 应合法");

        let mut configured: Vec<(String, Vec<(String, String)>)> = Vec::new();
        for raid in raids.iter() {
            let raid_name = raid["name"].as_str().unwrap_or_default().to_string();
            let pairs: Vec<(String, String)> = raid["bosses"]
                .as_array()
                .map(|bosses| {
                    bosses
                        .iter()
                        .filter_map(|boss| {
                            Some((
                                boss["id"].as_str()?.to_string(),
                                boss["name"].as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !pairs.is_empty() {
                configured.push((raid_name, pairs));
            }
        }
        assert!(
            !configured.is_empty(),
            "static_raids.json 应至少有一个副本配置了首领"
        );

        for (raid_name, pairs) in configured.iter() {
            for (boss_id, boss_name) in pairs.iter() {
                assert!(
                    is_valid_boss(boss_name, pairs),
                    "副本 {} 的首领 {}（{}）未通过 is_valid_boss，该首领的 JCL 会被过滤",
                    raid_name,
                    boss_name,
                    boss_id
                );
                assert_eq!(
                    match_treasure_box_boss(boss_name, pairs),
                    Some(boss_name.as_str()),
                    "副本 {} 的「{}宝箱」无法唯一解析到首领 {}（{}），宝箱取证会失效",
                    raid_name,
                    boss_name,
                    boss_name,
                    boss_id
                );
            }
        }

        // 别名表只服务「宝箱名 ≠ 首领名」的例外，必须指向真实存在且能解析的首领。
        for (template_id, prefix, owner_id) in TREASURE_BOX_ALIASES {
            let owner_raid = configured
                .iter()
                .find(|(_, pairs)| pairs.iter().any(|(id, _)| id == owner_id));
            let (raid_name, pairs) = owner_raid.unwrap_or_else(|| {
                panic!(
                    "宝箱别名 {}「{}」的归属首领 {} 未在任何副本配置中",
                    template_id, prefix, owner_id
                )
            });

            let owner_name = pairs
                .iter()
                .find(|(id, _)| id == owner_id)
                .map(|(_, name)| name.as_str())
                .expect("归属首领名应存在");
            assert_eq!(
                match_treasure_box_alias(*template_id, prefix, pairs),
                Some(owner_name),
                "副本 {} 的宝箱别名 {}「{}」未解析到首领 {}",
                raid_name,
                template_id,
                prefix,
                owner_name
            );
            assert!(
                match_treasure_box_boss(prefix, pairs).is_none(),
                "副本 {} 中「{}」已能被首领名直连解析，别名配置成为死配置，应删除",
                raid_name,
                prefix
            );
        }
    }

    #[test]
    fn test_luoyang_real_fixtures_and_prefix_clustering() {
        let raid_bosses = vec![
            ("luoyangzhizhan_1".to_string(), "突利和顺".to_string()),
            ("luoyangzhizhan_2".to_string(), "田承嗣".to_string()),
            ("luoyangzhizhan_3".to_string(), "伊曼·寂夜".to_string()),
            ("luoyangzhizhan_4".to_string(), "阿史那承庆".to_string()),
            ("luoyangzhizhan_5".to_string(), "史朝义".to_string()),
        ];
        let fixtures = [
            (
                "01-tuli-success.jcl",
                "2026-10-29-21-43-36-洛阳之战(828)-突利和顺(137976).jcl",
                Some("突利和顺"),
                true,
            ),
            (
                "02-tian-success.jcl",
                "2026-10-29-21-53-40-洛阳之战(828)-田承嗣(139113).jcl",
                Some("田承嗣"),
                true,
            ),
            (
                "03-shenshi-minion.jcl",
                "2026-10-29-22-00-50-洛阳之战(828)-拜火燎原团神使(140546).jcl",
                None,
                false,
            ),
            (
                "04-shibing-minion.jcl",
                "2026-10-29-22-01-49-洛阳之战(828)-拜火燎原团士兵(140545).jcl",
                None,
                false,
            ),
            (
                "05-zhuyan-reset.jcl",
                "2026-10-29-22-05-01-洛阳之战(828)-伊曼·逐焰(138933).jcl",
                Some("伊曼·寂夜"),
                false,
            ),
            (
                "06-jingye-success.jcl",
                "2026-10-29-22-09-07-洛阳之战(828)-伊曼·寂夜(138932).jcl",
                Some("伊曼·寂夜"),
                true,
            ),
            (
                "07-ashina-reset.jcl",
                "2026-10-29-22-22-20-洛阳之战(828)-阿史那承庆(138376).jcl",
                Some("阿史那承庆"),
                false,
            ),
            (
                "08-ashina-success.jcl",
                "2026-10-29-22-29-08-洛阳之战(828)-阿史那承庆(138376).jcl",
                Some("阿史那承庆"),
                true,
            ),
            (
                "09-shiyi-success.jcl",
                "2026-10-29-22-40-04-洛阳之战(828)-史朝义(138261).jcl",
                Some("史朝义"),
                true,
            ),
        ];
        let expected_prefix_counts = [1, 2, 2, 2, 2, 3, 3, 4, 5];
        let ten_gold_fixture: serde_json::Value =
            serde_json::from_str(include_str!("drop_scanner/fixtures/luoyang/ten-gold.json"))
                .expect("10金 fixture 应为合法 JSON");
        let reward_times: Vec<i64> = ten_gold_fixture["times"]
            .as_array()
            .expect("10金 fixture 应含 times")
            .iter()
            .map(|value| value.as_i64().expect("10金时间必须为整数"))
            .collect();
        let mut jcl_files = Vec::new();
        let mut analyses = HashMap::new();
        let mut candidates = HashMap::new();

        for (index, (fixture_file, source_file, expected_boss, expected_kill)) in
            fixtures.iter().enumerate()
        {
            let info = parse_jcl_filename(source_file).expect("fixture 源文件名应可解析");
            let (temp_dir, jcl_path) = write_luoyang_fixture(fixture_file, source_file);
            let analysis = analyze_jcl(&jcl_path, &info.boss_name, info.boss_id, &raid_bosses)
                .expect("真实脱敏 fixture 应可解析");
            if *fixture_file == "09-shiyi-success.jcl" {
                assert!(
                    !analysis.is_kill,
                    "史朝义的 fixture 强证据应保持不足，由伤害+10金单独补强"
                );
                let candidate = DamageCompletionCandidate {
                    boss_name: analysis
                        .boss_name
                        .clone()
                        .unwrap_or_else(|| info.boss_name.clone()),
                    fight_end_ms: analysis.fight_end_ms,
                    kill_sec: analysis.fight_end_ms / 1000,
                    chest_seen: false,
                };
                candidates.insert(info.file_name.clone(), candidate);
            }
            fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");

            assert_eq!(
                analysis.boss_name.as_deref(),
                *expected_boss,
                "{} BOSS 归属",
                fixture_file
            );
            assert_eq!(
                analysis.is_kill,
                *expected_kill && *fixture_file != "09-shiyi-success.jcl",
                "{} JCL 强击杀判定",
                fixture_file
            );
            analyses.insert(info.file_name.clone(), analysis);
            jcl_files.push(info);

            let attempt_end_times: Vec<i64> = analyses
                .values()
                .filter(|analysis| {
                    analysis.fight_start_ms > 0 && analysis.fight_end_ms >= analysis.fight_start_ms
                })
                .map(|analysis| analysis.fight_end_ms)
                .collect();
            let promotions =
                select_damage_reward_promotions(&candidates, &attempt_end_times, &reward_times);
            let mut effective_analyses = analyses.clone();
            for file_name in promotions {
                effective_analyses
                    .get_mut(&file_name)
                    .expect("补强文件必须存在")
                    .is_kill = true;
            }
            let instances =
                cluster_raid_instances("test_account", jcl_files.clone(), &effective_analyses, &[]);
            let actual_count = instances
                .first()
                .map(|instance| instance.boss_kill_count)
                .unwrap_or(0);
            assert_eq!(
                actual_count, expected_prefix_counts[index],
                "{} 前缀聚类",
                fixture_file
            );
        }
    }

    #[test]
    fn test_damage_money_promotions_rejects_nearby_attempt_and_ambiguous_rewards() {
        let candidate = |end_sec: i64| DamageCompletionCandidate {
            boss_name: "测试首领".to_string(),
            fight_end_ms: end_sec * 1000,
            kill_sec: end_sec,
            chest_seen: false,
        };
        let mut candidates = HashMap::new();
        candidates.insert("candidate.jcl".to_string(), candidate(1_000));

        assert_eq!(
            select_damage_reward_promotions(&candidates, &[1_000_000], &[955]),
            HashSet::from(["candidate.jcl".to_string()]),
            "前 45 秒边界应包含"
        );
        assert_eq!(
            select_damage_reward_promotions(&candidates, &[1_000_000], &[1_060]),
            HashSet::from(["candidate.jcl".to_string()]),
            "后 60 秒边界应包含"
        );
        assert!(
            select_damage_reward_promotions(&candidates, &[1_000_000], &[954]).is_empty(),
            "前 46 秒必须排除"
        );
        assert!(
            select_damage_reward_promotions(&candidates, &[1_000_000], &[1_061]).is_empty(),
            "后 61 秒必须排除"
        );
        assert!(
            select_damage_reward_promotions(&candidates, &[1_000_000, 1_012_000], &[1_005])
                .is_empty(),
            "同一笔钱同时邻近强证据或未达标的另一尝试时不能借用"
        );
        assert_eq!(
            select_damage_reward_promotions(&candidates, &[1_000_000], &[1_005, 1_007]),
            HashSet::from(["candidate.jcl".to_string()]),
            "同一场多笔 10 金只要存在唯一归属的一笔，仍只补强一次"
        );
    }

    #[test]
    fn test_type1_end_anchors_include_all_attempts_even_without_boss_config() {
        let contents = concat!(
            "crc\t1\t1700000000\t0\t1\t{true,\"fixture::U123456/1\",0}\n",
            "crc\t2\t1700000010\t0\t1\t{false,\"fixture::U123456/1\",10}\n",
            "crc\t3\t1700000020\t0\t1\t{true,\"fixture::U123456/1\",0}\n",
            "crc\t4\t1700000030\t0\t1\t{false,\"fixture::U123456/1\",10}\n",
        );
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture("unconfigured-two-attempts.jcl", contents);
        assert_eq!(
            collect_type1_end_anchors(&jcl_path, "123456"),
            Some(vec![1_700_000_010_000, 1_700_000_030_000]),
            "同文件多次 type1 false 都必须成为金额争用锚"
        );
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
    }

    #[test]
    fn test_type1_end_anchors_fall_back_to_last_event_without_end_row() {
        // 掉线/切场景中断的日志只有开战行，没有任何 type=1 false。
        let contents = concat!(
            "crc\t1\t1700000000\t0\t1\t{true,\"fixture::U123456/1\",0}\n",
            "crc\t2\t1700000010\t0\t21\t{123,456,789,1}\n",
            "crc\t3\t1700000044\t0\t18\t{\"某条系统消息。\",\"MSG_SYS\"}\n",
        );
        let (temp_dir, jcl_path) =
            write_gbk_jcl_fixture("interrupted-single-attempt.jcl", contents);
        assert_eq!(
            collect_type1_end_anchors(&jcl_path, "123456"),
            Some(vec![1_700_000_044_000]),
            "缺少 type=1 false 时必须以最后一条事件时间兜底，不能返回空锚"
        );
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
    }

    #[test]
    fn test_type1_end_anchors_prefer_end_row_over_last_event() {
        // 正常日志中末事件时间与最后一条 false 同秒；有结束行时必须只认结束行。
        let contents = concat!(
            "crc\t1\t1700000000\t0\t1\t{true,\"fixture::U123456/1\",0}\n",
            "crc\t2\t1700000010\t0\t1\t{false,\"fixture::U123456/1\",10}\n",
            "crc\t3\t1700000012\t0\t18\t{\"战斗结束后的系统消息。\",\"MSG_SYS\"}\n",
        );
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture("finished-then-notice.jcl", contents);
        assert_eq!(
            collect_type1_end_anchors(&jcl_path, "123456"),
            Some(vec![1_700_000_010_000]),
            "已有 type=1 false 时末事件兜底不得参与"
        );
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
    }

    #[test]
    fn only_exact_ten_gold_confirms_damage_candidates() {
        let path = std::env::temp_dir().join(format!("jx3-reward-{}.db", uuid::Uuid::new_v4()));
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE ChatInfo(key TEXT, value TEXT);
             INSERT INTO ChatInfo VALUES ('user_global_id', '123456');
             CREATE TABLE ChatLog(type TEXT, text TEXT, msg TEXT, time INTEGER);",
        )
        .unwrap();
        let ten_gold_msg = r#"<Text text="10" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="0" name="Text_Copper"/>"#;
        for (kind, message, msg, time) in [
            // 侠行点入账不再作为完成补强证据。
            ("MSG_XIAXING", "你获得了侠行点：150\n", None, 995),
            ("MSG_XIAXING", "你获得了侠行点：150\n", None, 995),
            ("MSG_XIAXING", "你获得了侠行点：250\n", None, 1016),
            ("MSG_XIAXING", "你消耗侠行点：150", None, 998),
            ("MSG_XIAXING", "你的侠行点已达到本周获取上限", None, 998),
            ("MSG_XIAXING", "你获得了侠行点：150，今日总计", None, 998),
            ("MSG_CONTRIBUTE", "你获得了休闲点：150", None, 998),
            ("MSG_ROOM", "你获得了侠行点：150", None, 998),
            ("MSG_SYS", "获得了150点历练值。", None, 998),
            // 精确 10 金首领奖励：唯一有效的完成证据。
            ("MSG_MONEY", "你获得：10", Some(ten_gold_msg), 995),
            // 金额不符或字段缺失的入账不是精确 10 金。
            (
                "MSG_MONEY",
                "你获得：150",
                Some(r#"<Text text="150" name="Text_Gold"/>"#),
                997,
            ),
            ("MSG_XIAXING", "你获得了侠行点：150", None, 1016),
        ] {
            conn.execute(
                "INSERT INTO ChatLog VALUES (?1, ?2, ?3, ?4)",
                params![kind, message, msg, time],
            )
            .unwrap();
        }
        drop(conn);
        let files = build_chatlog_meta(std::slice::from_ref(&path));
        let candidate = DamageCompletionCandidate {
            boss_name: "首领".into(),
            fight_end_ms: 1_000_000,
            kill_sec: 1_000,
            chest_seen: false,
        };
        let candidates = std::slice::from_ref(&candidate);
        assert!(
            read_role_verified_completion_reward_times(&files, "654321", candidates).is_empty()
        );
        let rewards = read_role_verified_completion_reward_times(&files, "123456", candidates);
        // 只有 995 的精确 10 金入选；侠行点与金额不符的入账一律不计。
        assert_eq!(rewards, vec![995]);
        let by_file = HashMap::from([("首领.jcl".to_string(), candidate)]);
        assert_eq!(
            select_damage_reward_promotions(&by_file, &[1_000_000], &rewards).len(),
            1
        );
        assert!(
            select_damage_reward_promotions(&by_file, &[1_000_000, 998_000], &rewards).is_empty()
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn test_chatlog_user_global_id_normalization_is_strict() {
        assert_eq!(
            normalize_chatlog_user_global_id("123456"),
            Some("123456".to_string())
        );
        assert_eq!(
            normalize_chatlog_user_global_id("\"123456\""),
            Some("123456".to_string())
        );
        assert_eq!(
            normalize_chatlog_user_global_id("\"999999\""),
            Some("999999".to_string()),
            "错 UID 必须保留给调用方精确比较"
        );
        assert_eq!(normalize_chatlog_user_global_id("null"), None);
        assert_eq!(normalize_chatlog_user_global_id("\"12x\""), None);
        assert_eq!(normalize_chatlog_user_global_id("prefix123456"), None);
    }

    #[test]
    fn income_candidates_keep_precision_and_dedupe_exact_chatlog_rows() {
        let mut first = chat_rec("MSG_MONEY", "你获得：277011", 100);
        first.msg = r#"<Text text="27" name="Text_Gold"/><Text text="70" name="Text_Silver"/><Text text="11" name="Text_Copper"/>"#.to_string();
        let duplicate = first.clone();
        let mut second = chat_rec("MSG_MONEY", "你获得：154000", 101);
        second.msg = r#"<Text text="1540" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="0" name="Text_Copper"/>"#.to_string();
        let candidates = collect_income_candidates(&[first, duplicate, second], 0, 200_000);
        // 带银/铜的入账不是工资候选；整金入账保留，重复行仍去重
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].gold, 1540);
        assert_eq!(candidates[0].silver, 0);
        assert_eq!(candidates[0].copper, 0);
        assert_eq!(candidates[0].amount_copper, 15_400_000);
        assert!(candidates[0].id.starts_with("money-101-15400000-"));
        // 真实扫描中其他 UID/缺失 ChatInfo 的行仍可供 legacy 逻辑使用，
        // 但不能进入工资候选；这里用原始记录验证该隔离边界。
        let mut foreign = chat_rec("MSG_MONEY", "你获得：999", 103);
        foreign.identity_verified = false;
        let filtered = collect_income_candidates(&[foreign], 0, 200_000);
        assert!(filtered.is_empty());
    }

    #[test]
    fn income_candidates_exclude_small_receipts_before_salary_resolution() {
        let records: Vec<ChatlogRecord> = [0, 1, 9, 10, 11, 12565]
            .into_iter()
            .enumerate()
            .map(|(index, gold)| {
                let mut record = chat_rec("MSG_MONEY", "", 100 + index as i64);
                record.msg = format!(
                    r#"<Text text="{}" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="0" name="Text_Copper"/>"#,
                    gold
                );
                record
            })
            .collect();
        let candidates = collect_income_candidates(&records, 0, 200_000);
        assert_eq!(
            candidates
                .iter()
                .map(|candidate| candidate.gold)
                .collect::<Vec<_>>(),
            vec![11, 12565]
        );
        // 糖闪场景：工资之后又到账 1 金，仍应自动识别唯一一笔工资。
        let mut small_receipt = records[1].clone();
        small_receipt.time_sec = 110;
        let salary_and_small_receipt = vec![records[5].clone(), small_receipt];
        let candidates = collect_income_candidates(&salary_and_small_receipt, 0, 200_000);
        let resolution = resolve_income_amount(&candidates, 90, None, None, None);
        assert_eq!(candidates.len(), 1);
        assert_eq!(resolution.total_gold, 12565);
        assert!(resolution.income_matched);
        assert!(!resolution.income_review_required);
        assert!(collect_income_candidates(&records[..4], 0, 200_000).is_empty());
    }

    #[test]
    fn income_candidates_drop_non_whole_gold_amounts() {
        // 27 金 70 银 11 铜：零钱拾取，不是工资候选
        let mut loose = chat_rec("MSG_MONEY", "你获得：277011", 100);
        loose.msg = r#"<Text text="27" name="Text_Gold"/><Text text="70" name="Text_Silver"/><Text text="11" name="Text_Copper"/>"#.to_string();
        // 30 金 0 银 1 铜：铜不为 0，同样过滤
        let mut copper_only = chat_rec("MSG_MONEY", "你获得：300001", 101);
        copper_only.msg = r#"<Text text="30" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="1" name="Text_Copper"/>"#.to_string();
        // 30 金 0 银 0 铜：整金入账，保留
        let mut whole = chat_rec("MSG_MONEY", "你获得：300000", 102);
        whole.msg = r#"<Text text="30" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="0" name="Text_Copper"/>"#.to_string();

        let candidates = collect_income_candidates(&[loose, copper_only, whole], 0, 200_000);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].gold, 30);
        assert_eq!(candidates[0].amount_copper, 300_000);
    }

    #[test]
    fn auction_period_seller_income_is_excluded_from_salary_candidates() {
        // 02:29 把个人掉落卖给团队入账 5 万金（拍卖途中），02:33 最后一条分配，
        // 02:34 发放工资 7656 金：两笔都在最后一场 JCL 之后，但只有后者是工资。
        let mut seller_income = chat_rec("MSG_MONEY", "你获得：50000", 100);
        seller_income.msg = r#"<Text text="5" name="Text_GoldB"/><Text text="0" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="0" name="Text_Copper"/>"#.to_string();
        let mut salary = chat_rec("MSG_MONEY", "你获得：7656", 130);
        salary.msg = r#"<Text text="7656" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="0" name="Text_Copper"/>"#.to_string();
        let allocation = chat_rec(
            "MSG_ROOM",
            "[房间][团长·梦江南]：[团长·梦江南]将[肆级五彩石]以[4000金]记录给了[唐宝宝·梦江南]",
            120,
        );
        let records = vec![seller_income, allocation, salary];

        let candidates = collect_income_candidates(&records, 0, 200_000);
        assert_eq!(candidates.len(), 2, "两笔整金入账先进入候选");

        let auction_end_sec =
            last_auction_activity_sec(&records, 0, 200_000).expect("应识别到拍卖活动结束时间");
        assert_eq!(auction_end_sec, 120);

        let post_auction: Vec<IncomeCandidate> = candidates
            .into_iter()
            .filter(|candidate| candidate.time_sec > auction_end_sec)
            .collect();
        assert_eq!(post_auction.len(), 1, "拍卖期间的卖家入账应被排除");
        let resolution = resolve_income_amount(&post_auction, 90, None, None, None);
        assert!(resolution.income_matched);
        assert!(!resolution.income_review_required);
        assert_eq!(resolution.total_gold, 7656);
        assert_eq!(resolution.income_time_sec, Some(130));
    }

    #[test]
    fn auction_activity_detection_ignores_non_auction_chat() {
        // 团队频道闲聊不算拍卖活动；购买与分配都算，取其中最后一条
        let trade = chat_rec(
            "MSG_ROOM",
            "[房间][唐宝宝·梦江南]：[唐宝宝·梦江南]花费[5金砖1000金]购买了[动寒星]",
            100,
        );
        let team_chat = chat_rec("MSG_TEAM", "[团队][队友·梦江南]：收到", 110);
        let reallocate = chat_rec("MSG_ITEM", "分配者将：[元元鞋·霸刀]分配给你。", 105);
        let records = vec![trade, team_chat, reallocate];
        assert_eq!(last_auction_activity_sec(&records, 0, 200_000), Some(105));
    }

    #[test]
    fn ambiguous_post_jcl_income_requires_review() {
        let candidates = vec![
            IncomeCandidate {
                id: "a".into(),
                time_sec: 101,
                gold: 27,
                silver: 70,
                copper: 11,
                amount_copper: 277_011,
            },
            IncomeCandidate {
                id: "b".into(),
                time_sec: 102,
                gold: 1540,
                silver: 0,
                copper: 0,
                amount_copper: 15_400_000,
            },
        ];
        // 多笔战后入账：无法确定归属，仍需人工核对
        assert_eq!(
            resolve_income_amount(&candidates, 100, None, None, None),
            IncomeResolution {
                total_gold: 0,
                income_matched: false,
                income_review_required: true,
                income_time_sec: None,
                salary_fallback_candidate: None,
            }
        );
        // 恰好一笔整金入账（b，0银0铜）：单候选自动入账
        assert_eq!(
            resolve_income_amount(&candidates[1..], 100, None, None, None),
            IncomeResolution {
                total_gold: 1540,
                income_matched: true,
                income_review_required: false,
                income_time_sec: Some(102),
                salary_fallback_candidate: None,
            }
        );
        // 恰好一笔但带银/铜（a）：零钱拾取不能自动当作工资
        assert_eq!(
            resolve_income_amount(&candidates[..1], 100, None, None, None),
            IncomeResolution {
                total_gold: 0,
                income_matched: false,
                income_review_required: true,
                income_time_sec: None,
                salary_fallback_candidate: None,
            }
        );
        assert_eq!(
            resolve_income_amount(&candidates, 100, Some(100), None, None),
            IncomeResolution {
                total_gold: 1540,
                income_matched: true,
                income_review_required: false,
                income_time_sec: Some(102),
                salary_fallback_candidate: None,
            }
        );
    }

    /// 构造一条已核验的房间频道消息记录。
    fn room_rec(text: &str, time_sec: i64) -> ChatlogRecord {
        let mut record = chat_rec("MSG_ROOM", text, time_sec);
        record.identity_verified = true;
        record
    }

    /// 叫价延迟扩窗：基础上界 30 分钟；JCL 成员叫价后已分配 → 分配+30min；
    /// 叫价后无分配 → 顶到硬上限持续等待；叫价者不在 JCL 名单 → 不扩窗。
    #[test]
    fn resolve_auction_extended_end_follows_bid_then_alloc() {
        let roster: std::collections::HashSet<String> =
            ["麦碗·梦江南".to_string()].into_iter().collect();
        let start = 1_000_000i64;
        let base_end = start + CHATLOG_TAIL_WINDOW_MS; // last_jcl + 30min
        let hard_cap = start + BID_ALLOC_HARD_CAP_MS; // last_jcl + 2h

        // 无叫价 → 基础上界原样
        let records = vec![room_rec(
            "[房间][甲·梦江南]：[甲·梦江南]花费[100金]购买了[文曲戒]",
            1100,
        )];
        assert_eq!(
            resolve_auction_extended_end_ms(&records, start, base_end, hard_cap, &roster),
            base_end
        );

        // 叫价后已分配（记录给了）→ 分配时间 + 30min
        let records = vec![
            room_rec(
                "[房间][麦碗·梦江南]：[麦碗·梦江南]以[4金砖]叫价[淬心护腰·尊]",
                1500,
            ),
            room_rec(
                "[房间][甲·梦江南]：[甲·梦江南]将[淬心护腰·尊]以[4金砖]记录给了[麦碗·梦江南]",
                1900,
            ),
        ];
        assert_eq!(
            resolve_auction_extended_end_ms(&records, start, base_end, hard_cap, &roster),
            (1900 + BID_ALLOC_TAIL_WINDOW_MS / 1000) * 1000
        );

        // 叫价后无分配 → 顶到硬上限（继续等待分配出现）
        let records = vec![room_rec(
            "[房间][麦碗·梦江南]：[麦碗·梦江南]以[4金砖]叫价[淬心护腰·尊]",
            1500,
        )];
        assert_eq!(
            resolve_auction_extended_end_ms(&records, start, base_end, hard_cap, &roster),
            hard_cap
        );

        // 分配在叫价之前（拍卖仍在推进、大件未成交）→ 仍视为未分配，顶到硬上限
        let records = vec![
            room_rec(
                "[房间][甲·梦江南]：[甲·梦江南]花费[100金]购买了[文曲戒]",
                1100,
            ),
            room_rec(
                "[房间][麦碗·梦江南]：[麦碗·梦江南]以[4金砖]叫价[淬心护腰·尊]",
                1500,
            ),
        ];
        assert_eq!(
            resolve_auction_extended_end_ms(&records, start, base_end, hard_cap, &roster),
            hard_cap
        );

        // 叫价者不在 JCL 名单（场外/转发）→ 不触发扩窗
        let outsider: std::collections::HashSet<String> =
            ["甲·梦江南".to_string()].into_iter().collect();
        let records = vec![
            room_rec(
                "[房间][路人甲·天鹅坪]：[路人甲·天鹅坪]以[4金砖]叫价[淬心护腰·尊]",
                1500,
            ),
            room_rec(
                "[房间][甲·梦江南]：[甲·梦江南]将[淬心护腰·尊]以[4金砖]记录给了[乙·梦江南]",
                1900,
            ),
        ];
        assert_eq!(
            resolve_auction_extended_end_ms(&records, start, base_end, hard_cap, &outsider),
            base_end
        );

        // MSG_ITEM 分配也算分配完成信号；叫价者按裸名（剥服务器后缀）匹配名单
        let bare_roster: std::collections::HashSet<String> =
            ["麦碗".to_string()].into_iter().collect();
        let records = vec![
            room_rec(
                "[房间][麦碗·梦江南]：[麦碗·梦江南]以[4金砖]叫价[淬心护腰·尊]",
                1500,
            ),
            chat_rec(
                "MSG_ITEM",
                "分配者将：[淬心护腰·尊]分配给麦碗·梦江南。",
                2000,
            ),
        ];
        assert_eq!(
            resolve_auction_extended_end_ms(&records, start, base_end, hard_cap, &bare_roster),
            (2000 + BID_ALLOC_TAIL_WINDOW_MS / 1000) * 1000
        );

        // MSG_WHISPER 里的叫价同样触发扩窗：聊天记录简略模式下房间频道只剩占位符，
        // 叫价播报实际落在密语频道（12-21 我的大老婆 25人英雄洛阳之战）。
        let whisper_bid = ChatlogRecord {
            msg_type: "MSG_WHISPER".to_string(),
            ..room_rec(
                "[房间][麦碗·梦江南]：[麦碗·梦江南]以[1金砖]叫价[《冰心诀·秘卷》]",
                1500,
            )
        };
        let records = vec![whisper_bid];
        assert_eq!(
            resolve_auction_extended_end_ms(&records, start, base_end, hard_cap, &roster),
            hard_cap
        );

        // 密语频道里的叫价 + 分配 → 分配时间 + 30min；普通密语闲聊不触发
        let records = vec![
            ChatlogRecord {
                msg_type: "MSG_WHISPER".to_string(),
                ..room_rec(
                    "[房间][麦碗·梦江南]：[麦碗·梦江南]以[4金砖]叫价[淬心护腰·尊]",
                    1500,
                )
            },
            room_rec(
                "[房间][甲·梦江南]：[甲·梦江南]将[淬心护腰·尊]以[4金砖]记录给了[麦碗·梦江南]",
                1900,
            ),
        ];
        assert_eq!(
            resolve_auction_extended_end_ms(&records, start, base_end, hard_cap, &roster),
            (1900 + BID_ALLOC_TAIL_WINDOW_MS / 1000) * 1000
        );
        let chitchat = vec![ChatlogRecord {
            msg_type: "MSG_WHISPER".to_string(),
            ..room_rec("麦碗·梦江南：我以[100金]叫价[淬心护腰·尊]吗？", 1500)
        }];
        assert_eq!(
            resolve_auction_extended_end_ms(&chitchat, start, base_end, hard_cap, &roster),
            base_end
        );
    }

    /// 离线扫描窗口：基础上界必须取战斗结束时间（end_time），而不是 JCL 文件名
    /// 的开始时间戳（last_jcl_time）。回归 12-21 我的大老婆 25人英雄洛阳之战：
    /// 最后一战 20:44:57 开始、20:55:50 结束，工资 21:15:35 到账；
    /// 旧的 last_jcl + 30min = 21:14:57 把到账截断，收入为 0。
    #[test]
    fn offline_scan_window_uses_fight_end_time_as_base_end() {
        let fight_start = 1_797_857_097_000i64;
        let fight_end = 1_797_857_750_000i64;
        let wage_sec = 1_797_858_935i64;
        let jcl_files = vec![JclFileInfo {
            file_name: "2026-12-21-20-44-57-25人英雄洛阳之战(835)-伊曼·逐焰.jcl".to_string(),
            timestamp: fight_start,
            raid_display_name: "25人英雄洛阳之战".to_string(),
            raid_id: 835,
            boss_name: "伊曼·逐焰".to_string(),
            boss_id: 1,
        }];
        let mut jcl_analyses: HashMap<String, JclAnalysis> = HashMap::new();
        jcl_analyses.insert(
            jcl_files[0].file_name.clone(),
            JclAnalysis {
                boss_name: Some("伊曼·逐焰".to_string()),
                fight_start_ms: fight_start,
                fight_end_ms: fight_end,
                is_kill: true,
            },
        );
        let instances = cluster_raid_instances("test_account", jcl_files, &jcl_analyses, &[]);
        assert_eq!(instances.len(), 1);
        let instance = &instances[0];
        assert_eq!(instance.last_jcl_time, fight_start);
        assert_eq!(instance.end_time, fight_end);

        let raid_end_time = instance.end_time.max(instance.last_jcl_time);
        let base_end = raid_end_time + CHATLOG_TAIL_WINDOW_MS;
        assert!(base_end >= wage_sec * 1000, "工资到账必须落在基础窗口内");
        assert!(
            instance.last_jcl_time + 30 * 60 * 1000 < wage_sec * 1000,
            "旧口径（last_jcl + 30min）确实截断了本场工资"
        );
        // 战斗结束 20:55:50 + 45min = 21:40:50，覆盖 21:15:35 到账。
        assert_eq!(base_end, 1_797_860_450_000);

        let mut wage = chat_rec("MSG_MONEY", "你获得：23688金", wage_sec);
        wage.identity_verified = true;
        wage.msg = r#"<Text text="2" name="Text_GoldB"/><Text text="3688" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="0" name="Text_Copper"/>"#.to_string();
        let candidates = collect_income_candidates(&[wage], instance.first_gold_time, base_end);
        assert_eq!(candidates.len(), 1);
        let (filtered, resolution) = filter_and_resolve_income(
            &candidates,
            instance.last_jcl_time / 1000,
            None,
            None,
            None,
            None,
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(resolution.total_gold, 23688);
        assert!(resolution.income_matched);
        assert!(!resolution.income_review_required);
        assert_eq!(resolution.income_time_sec, Some(wage_sec));
    }

    /// 估算购买汇总：买家与分配双方都必须是 JCL 参战角色，物品必须有
    /// 对应的团长分配记录，金额支持金砖格式。
    ///
    /// 回归场景：2026-12-08 少年白了发 10人洛阳之战，全场购买汇总 7600 金。
    #[test]
    fn estimate_raid_income_requires_jcl_roles_and_allocation_records() {
        let mut players = std::collections::HashSet::new();
        players.insert("桃蜜·梦江南".to_string());
        players.insert("玄盾·破阵子".to_string());
        players.insert("砚予予·绝代天骄".to_string());

        let records = vec![
            // 合格分配 + 对应购买：1000 金
            room_rec("[桃蜜·梦江南]将[泽天陨铁]以[1000金]记录给了[砚予予·绝代天骄]", 200),
            room_rec("[砚予予·绝代天骄]花费[1000金]购买了[泽天陨铁]", 201),
            // 合格分配 + 金砖购买：1金砖500金 = 10500 金
            room_rec("[桃蜜·梦江南]将[镇渊石]以[10500金]记录给了[玄盾·破阵子]", 202),
            room_rec("[玄盾·破阵子]花费[1金砖500金]购买了[镇渊石]", 203),
            // 买家不在 JCL 玩家中：不计入（其他副本的消息）
            room_rec("[路人甲·梦江南]花费[500金]购买了[泽天陨铁]", 204),
            // 分配者不在 JCL 玩家中：物品不进分配集合，对应购买不计入
            room_rec("[陌生人·梦江南]将[幻影甲]以[300金]记录给了[玄盾·破阵子]", 205),
            room_rec("[玄盾·破阵子]花费[300金]购买了[幻影甲]", 206),
            // 物品无任何分配记录：不计入
            room_rec("[玄盾·破阵子]花费[200金]购买了[无分配物]", 207),
            // 拍团追加（金砖格式）：系统播报，直接计入
            room_rec("[药药要不要药·龙争虎斗]于 25人普通洛阳之战 向团队里追加了[1金砖5000金]，请前往 25人普通洛阳之战 打开拍团记录界面查看。", 208),
            // 场外老板追加：追加者不在 JCL 参战名单内，仍计入（拍团系统播报）
            room_rec("[场外老板·长安城]于 25人普通洛阳之战 向团队里追加了[3000金]，请前往 25人普通洛阳之战 打开拍团记录界面查看。", 209),
            // 追加公告副本名与实例不一致：不计入（相邻实例窗口重叠时防串场）
            room_rec("[隔壁团老板·长安城]于 25人英雄武狱黑牢 向团队里追加了[9900金]，请前往 25人英雄武狱黑牢 打开拍团记录界面查看。", 210),
            // 时间窗外（估算窗口 [0, 300秒]）的追加：不计入
            room_rec("[桃蜜·梦江南]于 25人普通洛阳之战 向团队里追加了[800金]，请前往 25人普通洛阳之战 打开拍团记录界面查看。", 400),
            // 时间窗外（估算窗口 [0, 300秒]）的合格购买：不计入
            room_rec("[桃蜜·梦江南]将[窗外物]以[800金]记录给了[玄盾·破阵子]", 400),
            room_rec("[玄盾·破阵子]花费[800金]购买了[窗外物]", 401),
        ];

        let (total, last_sec) = estimate_raid_income_from_purchases(
            &records,
            0,
            300_000,
            &players,
            "25人普通洛阳之战",
            "洛阳之战",
        );
        // 时间窗 [0, 300s]：窗内合格购买 = 泽天陨铁(1000) + 镇渊石(10500)，
        // 追加 = 1金砖5000金(15000) + 3000；武狱黑牢的追加（9900）副本名不匹配不计入
        assert_eq!(
            total, 29_500,
            "购买合计（1000+10500）+ 拍团追加（15000+3000，追加者不要求在名单内）"
        );
        assert_eq!(last_sec, Some(209), "最后一条合格进账为窗内追加消息");
    }

    /// 进本前追加（拍黑本/赞助，公告在首场 JCL 之前）按公告副本名归属当前
    /// 实例：名称匹配的计入，不匹配与回溯窗外的跳过。
    ///
    /// 回归来源：2026-12-09 糯闪 25人英雄洛阳之战，老板进本前 4 分钟追加
    /// 146000 金（14金砖6000金），落在估算窗 [first_gold_time, …] 之前被漏掉。
    #[test]
    fn estimate_pre_raid_appends_matches_raid_name() {
        let records = vec![
            // 回溯窗外（早于下界 100）：不计入
            room_rec("[早期老板·长安城]于 25人英雄洛阳之战 向团队里追加了[999金]，请前往 25人英雄洛阳之战 打开拍团记录界面查看。", 90),
            // 回溯窗 [100, 200) 内、公告副本名与实例一致：计入
            room_rec("[我可太得劲了·梦江南]于 25人英雄洛阳之战 向团队里追加了[14金砖6000金]，请前往 25人英雄洛阳之战 打开拍团记录界面查看。", 150),
            // 公告副本名与实例不一致：不计入
            room_rec("[隔壁团老板·长安城]于 25人英雄武狱黑牢 向团队里追加了[9900金]，请前往 25人英雄武狱黑牢 打开拍团记录界面查看。", 160),
            // 公告副本名是实例 family 名的另一种难度写法（裸名 JCL 可能被
            // 匹配到其他难度配置）：以 family 名结尾 → 计入
            room_rec("[同团老板·长安城]于 10人普通洛阳之战 向团队里追加了[500金]，请前往 10人普通洛阳之战 打开拍团记录界面查看。", 170),
            // 窗内但在 chatlog_start（200）之后：属于窗内汇总的职责，这里不计入
            room_rec("[窗内老板·长安城]于 25人英雄洛阳之战 向团队里追加了[888金]，请前往 25人英雄洛阳之战 打开拍团记录界面查看。", 220),
        ];

        // 实例全名 = raid_id（{人数}人{难度}{family 名}），family 名为裸副本名
        let total =
            estimate_pre_raid_appends(&records, 200_000, 100, "25人英雄洛阳之战", "洛阳之战");
        assert_eq!(
            total,
            146_000 + 500,
            "进本前追加：14金砖6000金(146000) + 500金；武狱黑牢的追加不计入"
        );
    }

    /// 估算分母取单份 JCL 的去重参战人数最大值，扣除确认的老板人数；
    /// 全部 JCL 解析失败（0）时退回副本名推断，两者都不可用返回 0。
    ///
    /// 回归来源：2026-12-09 风闪 武狱黑牢（JCL 文件名是裸名 `武狱黑牢(636)`，
    /// 不含「10人/25人」前缀），旧逻辑据此推断人数得 0，购买汇总 2600 金的
    /// 估算链在分母处静默断掉，收入恒为 0。
    #[test]
    fn estimate_member_count_uses_max_single_file_roster() {
        assert_eq!(
            estimate_member_count(10, 0, "武狱黑牢"),
            10,
            "有 JCL 名单时用单文件最大参战人数，不依赖副本名前缀"
        );
        assert_eq!(
            estimate_member_count(10, 0, "25人普通武狱黑牢"),
            10,
            "副本名前缀与 JCL 名单冲突时以 JCL 名单为准"
        );
        assert_eq!(
            estimate_member_count(10, 2, "武狱黑牢"),
            8,
            "确认的老板从分母中扣除（10 人本 2 个老板 → 8 人分）"
        );
        assert_eq!(
            estimate_member_count(3, 5, "武狱黑牢"),
            0,
            "扣除后不足 0 时归 0，估算链跳过"
        );
        assert_eq!(
            estimate_member_count(0, 0, "10人普通武狱黑牢"),
            10,
            "JCL 解析失败时退回副本名推断"
        );
        assert_eq!(
            estimate_member_count(0, 0, "25人英雄洛阳之战"),
            25,
            "JCL 解析失败时退回副本名推断（25人）"
        );
        assert_eq!(
            estimate_member_count(0, 0, "武狱黑牢"),
            0,
            "两者都不可用时返回 0，估算链跳过"
        );
    }

    /// extract_jcl_player_names：返回跨文件去重集合 + 单文件最大去重人数 +
    /// 确认老板集合。同一场战斗同队人数不可能超过副本上限（10/25），单文件
    /// 最大值天然封顶；跨文件集合会因中途换人混入离场成员而超过上限，仅用
    /// 作购买匹配白名单。
    ///
    /// 老板判定：type=5 玩家状态行 HP=0（真实最大HP，排除未加载哨兵）且时间
    /// 在开场 10 秒内（含首条观测即 HP=0 的「开局前已死」），同一玩家在 ≥2 份
    /// JCL 中命中才确认；单一 JCL 命中或死亡发生在 10 秒之外均不算。
    #[test]
    fn extract_jcl_player_names_tracks_per_file_max_and_owners() {
        let dir = std::env::temp_dir().join(format!(
            "jx3rm_test_jcl_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let write_jcl = |name: &str, body: &str| {
            let path = dir.join(name);
            std::fs::write(&path, body).unwrap();
            path
        };
        let player_line = |n: u32| {
            format!(
                "0\t0\t1796794703\t0\t4\t{{{},\"Player{}\"}}",
                n + 100,
                n + 100
            )
        };
        let status_line = |ts: i64, dwid: u32, hp: i64| {
            format!(
                "0\t0\t{}\t0\t5\t{{{},true,{},{},9000,9000}}",
                ts,
                dwid,
                hp,
                60000 + dwid as i64
            )
        };
        // 文件 A（起始 1796794703）：P0~P9 共 10 人；P0 开局即死（老板特征）
        let mut a: Vec<String> = (0..10).map(player_line).collect();
        a.push(status_line(1796794703, 100, 0)); // P0 开局前已死
        let file_a = write_jcl("a.jcl", &a.join("\n"));
        // 文件 B：P0~P7 + S1、S2（换人 2 名，仍 10 人）；P0 再次开局 5 秒内死亡
        let mut b: Vec<String> = (0..8)
            .map(player_line)
            .chain(
                ["S1", "S2"]
                    .iter()
                    .enumerate()
                    .map(|(i, n)| format!("0\t0\t1796794703\t0\t4\t{{{},\"{}\"}}", 200 + i, n)),
            )
            .collect();
        b.push(status_line(1796794708, 100, 0)); // P0 开场 5 秒死亡
        b.push(status_line(1796794712, 201, 0)); // S1 开场 9 秒死亡（仅此一份）
        let file_b = write_jcl("b.jcl", &b.join("\n"));
        // 文件 C：P0~P6 共 7 人；P0 开局 30 秒才死亡（超出 10 秒窗口，不算老板证据）
        let mut c: Vec<String> = (0..7).map(player_line).collect();
        c.push(status_line(1796794733, 100, 0)); // +30s，超出窗口
                                                 // 未加载哨兵行：HP=255/最大HP=1073741823，不能当死亡
        c.push("0\t0\t1796794704\t0\t5\t{103,true,255,1073741823,9000,9000}".to_string());
        let file_c = write_jcl("c.jcl", &c.join("\n"));
        // 文件 D（团灭重开）：4 人在场、3 人开场即死 → HP=0 人数过半，
        // 是上一场灭团后没爬起来再次进战，不提供老板证据
        let mut d: Vec<String> = (0..4)
            .map(|i| format!("0\t0\t1796794703\t0\t4\t{{{},\"Wipe{}\"}}", 300 + i, i))
            .collect();
        for i in 0..3u32 {
            d.push(status_line(1796794703, 300 + i, 0));
        }
        let file_d = write_jcl("d.jcl", &d.join("\n"));
        // 不可读文件：静默跳过
        let missing = dir.join("missing.jcl");

        let roster = extract_jcl_player_names(&[file_a, file_b, file_c, file_d, missing]);

        assert_eq!(
            roster.max_single_file_players, 10,
            "单文件最大去重人数 = 10"
        );
        assert_eq!(
            roster.players.len(),
            16,
            "跨文件去重集合包含换人成员与团灭文件成员（P0~P9 + S1 + S2 + Wipe0~3）"
        );
        assert_eq!(
            roster.confirmed_owners.len(),
            1,
            "只有 P0 在 2 份 JCL 中命中早期死亡"
        );
        assert!(
            roster.confirmed_owners.contains("Player100"),
            "P0 开局前已死 + 开场 5 秒死亡（≥2 份）→ 确认老板"
        );
        assert!(
            !roster.confirmed_owners.contains("S1"),
            "S1 仅 1 份 JCL 命中，不确认"
        );
        assert!(
            !roster.confirmed_owners.contains("Wipe0"),
            "团灭重开文件（HP=0 过半）不提供老板证据"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 名单解析缓存（与解析缓存同表同键）：缓存行不存在时解析但跳写（名单路径
    /// 不建行，防占位战斗字段污染击杀缓存）；解析行存在（players NULL）时补解析
    /// 并回写名单列；同键同 mtime 命中时直接返回缓存内容（预写伪造名单即可证明
    /// 没有读文件）；解析写入不覆盖名单列，mtime 变化时名单失效置 NULL。
    #[test]
    fn extract_jcl_player_names_cached_roundtrip_and_hit() {
        let dir = std::env::temp_dir().join(format!(
            "jx3rm_test_rostercache_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("roster.jcl");
        // 10 名玩家，P0 开局前已死（单份文件不足以确认老板）
        let mut lines: Vec<String> = (0..10)
            .map(|n| {
                format!(
                    "0\t0\t1796794703\t0\t4\t{{{},\"Player{}\"}}",
                    n + 100,
                    n + 100
                )
            })
            .collect();
        lines.push("0\t0\t1796794703\t0\t5\t{100,true,0,60000,9000,9000}".to_string());
        std::fs::write(&path, lines.join("\n")).unwrap();

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE jcl_cache (
                file_path TEXT PRIMARY KEY,
                file_mtime INTEGER NOT NULL,
                boss_name TEXT,
                fight_start_ms INTEGER NOT NULL,
                fight_end_ms INTEGER NOT NULL,
                is_kill INTEGER NOT NULL,
                players TEXT,
                early_dead TEXT,
                cached_at TEXT NOT NULL
            )",
        )
        .unwrap();

        let mtime = get_file_mtime(&path);
        let cache_key = jcl_cache_key(&path);
        let uncached = extract_jcl_player_names(std::slice::from_ref(&path));
        assert_eq!(uncached.max_single_file_players, 10);

        // 场景 1：缓存行不存在 → 返回真实名单，但跳写（名单路径不建行）
        let parsed = extract_jcl_player_names_cached(&conn, std::slice::from_ref(&path));
        assert_eq!(parsed.players, uncached.players, "行缺失应回源解析");
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM jcl_cache", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0, "名单路径不得用占位战斗字段建行");

        // 场景 2：解析路径先建行（模拟 analyze_jcl_cached），名单列 NULL →
        // 补解析并回写名单列；再次调用命中缓存
        set_jcl_cache(
            &conn,
            &cache_key,
            mtime,
            &JclAnalysis {
                boss_name: Some("Boss".to_string()),
                fight_start_ms: mtime,
                fight_end_ms: mtime,
                is_kill: true,
            },
        );
        let first = extract_jcl_player_names_cached(&conn, std::slice::from_ref(&path));
        assert_eq!(first.players, uncached.players, "名单列 NULL 应补解析");
        assert_eq!(
            first.confirmed_owners, uncached.confirmed_owners,
            "老板判定走同一聚合逻辑"
        );
        let (players_json, early_dead_json): (String, String) = conn
            .query_row(
                "SELECT players, early_dead FROM jcl_cache WHERE file_path = ?1",
                params![cache_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(players_json.contains("Player1"), "名单列应写回缓存");
        // early_dead 存文件级早期死亡证据（≥2 份确认老板在聚合层进行）
        assert!(
            early_dead_json.contains("Player100"),
            "文件级老板证据应写回缓存"
        );

        // 场景 3：同键同 mtime 预写伪造名单 → 命中缓存返回伪造值（证明未读文件）
        let fake = JclFileRoster {
            players: vec!["FakeA".to_string(), "FakeB".to_string()],
            early_dead_owners: Vec::new(),
        };
        set_jcl_cache_roster(&conn, &cache_key, mtime, &fake);
        let hit = extract_jcl_player_names_cached(&conn, std::slice::from_ref(&path));
        let expected_fake: std::collections::HashSet<String> =
            ["FakeA".to_string(), "FakeB".to_string()]
                .into_iter()
                .collect();
        assert_eq!(hit.players, expected_fake, "命中缓存时不应读取文件内容");

        // 场景 4：解析写入（同 mtime）不得覆盖名单列
        set_jcl_cache(
            &conn,
            &cache_key,
            mtime,
            &JclAnalysis {
                boss_name: Some("Boss".to_string()),
                fight_start_ms: mtime,
                fight_end_ms: mtime,
                is_kill: true,
            },
        );
        let hit_again = extract_jcl_player_names_cached(&conn, std::slice::from_ref(&path));
        assert_eq!(
            hit_again.players, expected_fake,
            "解析写入应保留已缓存的名单列"
        );

        // 场景 5：mtime 变化（文件被改写）→ 名单失效置 NULL，重新解析真实内容
        conn.execute(
            "UPDATE jcl_cache SET file_mtime = ?2 WHERE file_path = ?1",
            params![cache_key, mtime + 1000],
        )
        .unwrap();
        let refreshed = extract_jcl_player_names_cached(&conn, std::slice::from_ref(&path));
        assert_eq!(
            refreshed.players, uncached.players,
            "mtime 变化后名单缓存失效，应回源得到真实名单"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 构造含 JCL 缓存 / app_config / seasons 的最小内存库。
    fn create_jcl_cache_cleanup_db(with_seasons: bool) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE jcl_cache (
                file_path TEXT PRIMARY KEY,
                file_mtime INTEGER NOT NULL,
                boss_name TEXT,
                fight_start_ms INTEGER NOT NULL,
                fight_end_ms INTEGER NOT NULL,
                is_kill INTEGER NOT NULL,
                players TEXT,
                early_dead TEXT,
                cached_at TEXT NOT NULL
            );
            CREATE TABLE app_config (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );",
        )
        .unwrap();
        if with_seasons {
            conn.execute_batch("CREATE TABLE seasons (id INTEGER PRIMARY KEY, name TEXT, version_id TEXT, start_date INTEGER, end_date INTEGER, sort_order INTEGER, trial_equip_level_min INTEGER, trial_equip_level_max INTEGER);")
                .unwrap();
        }
        conn
    }

    fn insert_jcl_cache_rows(conn: &rusqlite::Connection, rows: &[(&str, i64)]) {
        for (path, mtime) in rows {
            conn.execute(
                "INSERT INTO jcl_cache (file_path, file_mtime, boss_name, fight_start_ms, fight_end_ms, is_kill, players, early_dead, cached_at) VALUES (?1, ?2, NULL, 0, 0, 0, '[]', '[]', '')",
                params![path, mtime],
            )
            .unwrap();
        }
    }

    fn count_cache_rows(conn: &rusqlite::Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM jcl_cache", [], |r| r.get(0))
            .unwrap()
    }

    /// 缓存清理：版本变更清理旧前缀条目；赛季起点之前的条目删除、之后的保留；
    /// 标记写入后重复调用为空操作；无 seasons 表时只做版本清理且不报错。
    #[test]
    fn cleanup_stale_jcl_caches_removes_old_versions_and_pre_season_rows() {
        let now_sec = chrono::Utc::now().timestamp();
        let season_start_sec = now_sec - 86_400; // 赛季一天前开始
        let before_season_ms = (season_start_sec - 3_600) * 1000; // 赛季前 1 小时
        let after_season_ms = (season_start_sec + 3_600) * 1000; // 赛季内

        // 场景 1+2：有赛季配置 → 旧版本前缀删除、赛季前删除、当前版本赛季内保留
        let conn = create_jcl_cache_cleanup_db(true);
        conn.execute(
            "INSERT INTO seasons (name, version_id, start_date, end_date, sort_order) VALUES ('当前赛季', 'v1', ?1, NULL, 0)",
            params![season_start_sec],
        )
        .unwrap();
        insert_jcl_cache_rows(
            &conn,
            &[
                // 旧版本前缀（任一时间）→ 版本清理删除
                ("jcl-analysis-v8|old.jcl", after_season_ms),
                // 当前版本 + 赛季前 → 赛季清理删除
                (jcl_cache_key(Path::new("pre.jcl")).leak(), before_season_ms),
                // 当前版本 + 赛季内 → 保留
                (jcl_cache_key(Path::new("cur.jcl")).leak(), after_season_ms),
            ],
        );

        cleanup_stale_jcl_caches(&conn);
        assert_eq!(count_cache_rows(&conn), 1, "仅剩当前版本且赛季内的一条");
        let remaining: String = conn
            .query_row("SELECT file_path FROM jcl_cache", [], |r| r.get(0))
            .unwrap();
        assert!(
            remaining.starts_with(JCL_ANALYSIS_CACHE_VERSION) && remaining.contains("cur.jcl"),
            "保留的应是当前版本赛季内条目: {}",
            remaining
        );

        // 场景 3：标记已写入 → 重复调用不再删除（即使再写入旧数据也不清理）
        insert_jcl_cache_rows(&conn, &[("jcl-analysis-v8|late.jcl", after_season_ms)]);
        cleanup_stale_jcl_caches(&conn);
        assert_eq!(
            count_cache_rows(&conn),
            2,
            "标记未变化时重复调用应跳过（旧前缀行未被清理）"
        );

        // 场景 4：无 seasons 表 → 只做版本清理，不 panic
        let conn = create_jcl_cache_cleanup_db(false);
        insert_jcl_cache_rows(&conn, &[("jcl-analysis-v8|old.jcl", after_season_ms)]);
        cleanup_stale_jcl_caches(&conn);
        assert_eq!(count_cache_rows(&conn), 0, "无赛季配置时版本清理仍应生效");
    }

    /// 无底薪时用购买汇总估算平均工资过滤候选：全部候选小于估算工资时，
    /// 收入预填估算值并注入估算伪候选强制核对。
    ///
    /// 回归场景：少年白了发 10人洛阳之战，9 条整金候选（100/64/32×4/64/1/1）
    /// 全部是拍卖分成，小于估算平均工资，应全部排除。
    #[test]
    fn estimate_salary_filters_out_all_split_income_candidates() {
        let candidates: Vec<IncomeCandidate> = [100, 64, 32, 32, 32, 32, 64, 1, 1]
            .iter()
            .enumerate()
            .map(|(idx, gold)| IncomeCandidate {
                id: format!("c-{}", idx),
                time_sec: 200 + idx as i64,
                gold: *gold,
                silver: 0,
                copper: 0,
                amount_copper: gold * 10_000,
            })
            .collect();
        let (filtered, resolution) = filter_and_resolve_income(
            &candidates,
            100, // last_jcl_sec：全部候选都在战后
            None,
            None,
            Some(SalaryEstimate {
                average_gold: 760,
                last_purchase_sec: Some(207),
            }),
            None,
        );
        assert!(
            filtered.iter().filter(|c| c.time_sec > 100).count() == 0,
            "小于估算工资的战后候选应全部被过滤"
        );
        assert_eq!(resolution.total_gold, 760, "收入预填估算平均工资");
        assert!(resolution.income_review_required, "估算值必须强制核对");
        assert_eq!(resolution.income_time_sec, None, "推算值不能作为工资终结点");
        let pseudo = resolution
            .salary_fallback_candidate
            .expect("应注入估算伪候选");
        assert_eq!(pseudo.id, "salary-estimate-207");
        assert_eq!(pseudo.gold, 760);
    }

    /// 候选中大于估算工资的那条保留：过滤后恰好一条整金 → 自动入账。
    #[test]
    fn estimate_salary_keeps_candidate_above_threshold() {
        let candidates = vec![
            IncomeCandidate {
                id: "small".into(),
                time_sec: 101,
                gold: 100,
                silver: 0,
                copper: 0,
                amount_copper: 1_000_000,
            },
            IncomeCandidate {
                id: "salary".into(),
                time_sec: 102,
                gold: 800,
                silver: 0,
                copper: 0,
                amount_copper: 8_000_000,
            },
        ];
        let (filtered, resolution) = filter_and_resolve_income(
            &candidates,
            100,
            None,
            None,
            Some(SalaryEstimate {
                average_gold: 706,
                last_purchase_sec: Some(105),
            }),
            None,
        );
        assert_eq!(
            filtered.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec!["salary"],
            "小于估算工资的候选被过滤，大于的保留"
        );
        assert_eq!(resolution.total_gold, 800);
        assert!(resolution.income_matched, "过滤后单条整金候选自动入账");
        assert!(!resolution.income_review_required);
        assert_eq!(resolution.income_time_sec, Some(102));
    }

    /// 有底薪公告时公告值即过滤阈值：小于底薪的分成候选被过滤，
    /// 大于底薪的候选正常匹配入账。
    #[test]
    fn announced_salary_used_as_filter_threshold() {
        let candidates = vec![
            IncomeCandidate {
                id: "split".into(),
                time_sec: 101,
                gold: 100,
                silver: 0,
                copper: 0,
                amount_copper: 1_000_000,
            },
            IncomeCandidate {
                id: "salary".into(),
                time_sec: 102,
                gold: 1540,
                silver: 0,
                copper: 0,
                amount_copper: 15_400_000,
            },
        ];
        let (filtered, resolution) =
            filter_and_resolve_income(&candidates, 100, Some(1290), None, None, None);
        assert_eq!(filtered.len(), 1, "小于底薪的候选被过滤");
        assert_eq!(resolution.total_gold, 1540);
        assert!(resolution.income_matched);
    }

    /// 战后没有任何整金候选（工资以带零头方式到账或聊天记录缺失）时，
    /// 仍要用拍卖估算值注入待核对伪候选，而不是静默记 0。
    ///
    /// 回归来源：2026-12-09 武狱黑牢 10人本，全场成交 2900 金（估算 290/人），
    /// 工资以 71金2银84铜 等三笔带零头入账，被整金规则排除后收入恒为 0。
    #[test]
    fn no_post_jcl_integer_candidate_injects_estimate_pseudo_candidate() {
        let candidates = vec![IncomeCandidate {
            id: "pre-jcl".into(),
            time_sec: 50, // 战斗中入账，非战后候选
            gold: 100,
            silver: 0,
            copper: 0,
            amount_copper: 1_000_000,
        }];
        let (_, resolution) = filter_and_resolve_income(
            &candidates,
            100,
            None,
            None,
            Some(SalaryEstimate {
                average_gold: 290,
                last_purchase_sec: Some(207),
            }),
            None,
        );
        assert_eq!(
            resolution.total_gold, 290,
            "无战后整金候选时预填拍卖估算工资"
        );
        assert!(
            resolution.income_review_required,
            "估算值是推算值，必须强制用户核对"
        );
        assert_eq!(resolution.income_time_sec, None, "推算值不能作为工资终结点");
        let pseudo = resolution
            .salary_fallback_candidate
            .expect("应注入估算伪候选，让用户核对");
        assert_eq!(pseudo.id, "salary-estimate-207");
        assert_eq!(pseudo.gold, 290);
    }

    /// 完全没有原始候选时，只要存在拍卖估算，同样要注入待核对伪候选。
    #[test]
    fn empty_candidates_still_use_estimation_for_review() {
        let (_, resolution) = filter_and_resolve_income(
            &[],
            100,
            None,
            None,
            Some(SalaryEstimate {
                average_gold: 760,
                last_purchase_sec: Some(207),
            }),
            None,
        );
        assert_eq!(resolution.total_gold, 760);
        assert!(resolution.income_review_required);
        assert!(resolution.salary_fallback_candidate.is_some());
    }

    /// 有底薪公告但没有任何 ≥ 底薪的整金入账（如分成邮件金额均小于公告值）：
    /// 收入回退填入公告底薪值，并生成"公告底薪"伪候选强制用户核对，
    /// 而不是静默把推算值当真实到账。
    ///
    /// 回归来源：2026-12-08 洛阳之战 10人本，公告底薪与实际分成入账对不上，
    /// 旧逻辑静默回退导致确认时毫无感知。
    #[test]
    fn salary_fallback_without_matching_income_injects_pseudo_candidate() {
        let candidates = vec![IncomeCandidate {
            id: "split-1".into(),
            time_sec: 102,
            gold: 100,
            silver: 0,
            copper: 0,
            amount_copper: 1_000_000,
        }];
        // 底薪 1290，唯一候选 100 < 1290 → 回退并注入伪候选
        let resolution = resolve_income_amount(&candidates, 100, Some(1290), Some(2_000), None);
        assert_eq!(resolution.total_gold, 1290, "收入应回退为公告底薪值");
        assert!(
            !resolution.income_matched,
            "回退不是真实命中，不能作为收入命中信号"
        );
        assert!(
            resolution.income_review_required,
            "回退场景必须标记待核对，让用户在确认弹窗里核对"
        );
        assert_eq!(resolution.income_time_sec, None, "推算值不能作为工资终结点");
        let pseudo = resolution
            .salary_fallback_candidate
            .expect("应生成公告底薪伪候选");
        assert_eq!(pseudo.id, "salary-announce-2000");
        assert_eq!(pseudo.time_sec, 2_000);
        assert_eq!(pseudo.gold, 1290);
        assert_eq!(
            pseudo.amount_copper, 12_900_000,
            "伪候选必须是整金，保证 UI 可勾选"
        );
    }

    /// 拍团补贴造成的「实际到账小于公告底薪」：按补贴公告推算出的到手额精确命中。
    /// 回归来源：2026-12-11 25 人英雄洛阳之战，公告底薪 30908 金，
    /// 团长随后确认 38635 金补贴，实际到账 (772700-38635)÷25 = 29362 金。
    #[test]
    fn salary_match_accepts_subsidized_actual_income() {
        let candidates = vec![IncomeCandidate {
            id: "actual".into(),
            time_sec: 102,
            gold: 29362,
            silver: 0,
            copper: 0,
            amount_copper: 293_620_000,
        }];
        let resolution =
            resolve_income_amount(&candidates, 100, Some(30908), Some(2_000), Some(29362));
        assert_eq!(
            resolution.total_gold, 29362,
            "应采用真实到账而不是公告推算值"
        );
        assert!(resolution.income_matched, "补贴推算值命中视为真实到账");
        assert!(!resolution.income_review_required, "真实命中不需要再核对");
        assert_eq!(resolution.income_time_sec, Some(102));
        assert!(resolution.salary_fallback_candidate.is_none());
    }

    /// 没有补贴依据时，小于公告底薪的入账（如拍卖分成）不能被当工资。
    #[test]
    fn salary_match_rejects_lower_income_without_subsidy() {
        let candidates = vec![IncomeCandidate {
            id: "split".into(),
            time_sec: 102,
            gold: 1000,
            silver: 0,
            copper: 0,
            amount_copper: 10_000_000,
        }];
        let resolution = resolve_income_amount(&candidates, 100, Some(30908), Some(2_000), None);
        assert_eq!(resolution.total_gold, 30908, "无补贴依据仍回退公告值");
        assert!(resolution.income_review_required);
        assert!(resolution.salary_fallback_candidate.is_some());
    }

    /// 解析分配公告与补贴确认，并推算实际到手工资（公告后才追加补贴的场景）。
    #[test]
    fn subsidized_income_uses_subsidy_confirmation_after_announcement() {
        let records = vec![
            chat_rec(
                "MSG_ROOM",
                "[房间][头像是我聊不·梦江南]：拍团目前总收入为：772700金，补贴总费用：0金， 实际可用分配金额：772700金， 分配人数：25， 每人底薪：30908金。 ",
                2_000,
            ),
            chat_rec(
                "MSG_ROOM",
                "[房间][头像是我聊不·梦江南]：本次分配确认：[苗疆小火锅]的补贴为[3金砖8635金]。 ",
                2_029,
            ),
        ];
        assert_eq!(
            parse_salary_distribution(&records[0].text),
            Some(SalaryDistribution {
                total_income: 772_700,
                declared_subsidy: 0,
                headcount: 25,
                available_income: Some(772_700),
            })
        );
        assert_eq!(
            subsidized_income_per_member(&records, 2_000, 2_300),
            Some(29362),
            "(772700 - 38635) ÷ 25 = 29362"
        );
    }

    /// 补贴确认发在团队频道（公告仍在房间频道）：频道不同也必须算入补贴，
    /// 否则推算到手额偏高、退回公告底薪。
    #[test]
    fn subsidized_income_reads_confirmation_from_team_channel() {
        let records = vec![
            chat_rec(
                "MSG_ROOM",
                "[房间][头像是我聊不·梦江南]：拍团目前总收入为：772700金，补贴总费用：0金， 实际可用分配金额：772700金， 分配人数：25， 每人底薪：30908金。 ",
                2_000,
            ),
            chat_rec(
                "MSG_TEAM",
                "[团队][头像是我聊不·梦江南]：本次分配确认：[苗疆小火锅]的补贴为[3金砖8635金]。 ",
                2_029,
            ),
        ];
        assert_eq!(
            subsidized_income_per_member(&records, 2_000, 2_300),
            Some(29362),
            "团队频道的补贴确认必须计入，频道不同不能漏算"
        );
    }

    /// 底薪公告本身也可能发在团队频道，播报时间与金额都要能被识别。
    #[test]
    fn salary_announcement_in_team_channel_is_recognized() {
        let mut record = chat_rec(
            "MSG_TEAM",
            "[团队][木零五·天鹅坪]：拍团目前总收入为：887100金，每人底薪：35484金。",
            200,
        );
        record.identity_verified = true;
        assert_eq!(
            find_salary_announcement(&[record], 0, 400_000, None).map(|a| a.time_sec),
            Some(200),
            "团队频道的底薪公告也应作为播报时间"
        );
    }

    /// 补贴在公告前已确认（公告已扣除补贴）：直接按公告的「实际可用分配金额」平分，
    /// 与图片实证一致——887100 金、补贴 23500 金、25 人 → 每人 34544 金。
    #[test]
    fn subsidized_income_uses_available_income_from_announcement() {
        let leader = "[房间][木零五·天鹅坪]：";
        let records = vec![
            chat_rec(
                "MSG_ROOM",
                &format!(
                    "{}拍团目前总收入为：887100金，补贴总费用：23500金， 实际可用分配金额：863600金， 分配人数：25， 每人底薪：34544金。 ",
                    leader
                ),
                2_000,
            ),
            chat_rec(
                "MSG_ROOM",
                &format!("{}本次分配确认：[站着把钱挣了]的补贴为[3500金]。 ", leader),
                2_004,
            ),
            chat_rec(
                "MSG_ROOM",
                &format!("{}本次分配确认：[秦丘]的补贴为[3000金]。 ", leader),
                2_004,
            ),
            chat_rec(
                "MSG_ROOM",
                &format!("{}本次分配确认：[木零五]的补贴为[8000金]。 ", leader),
                2_004,
            ),
        ];
        assert_eq!(
            subsidized_income_per_member(&records, 2_000, 2_300),
            Some(34544),
            "863600 ÷ 25 = 34544，已声明的补贴不重复扣减"
        );
    }

    /// 团长是同一个人：其他发言人的「补贴为」消息不计入，避免到手金额被算低。
    #[test]
    fn subsidized_income_ignores_other_speakers_subsidy_confirmation() {
        let leader = "[房间][木零五·天鹅坪]：";
        let records = vec![
            chat_rec(
                "MSG_ROOM",
                &format!(
                    "{}拍团目前总收入为：887100金，补贴总费用：23500金， 实际可用分配金额：863600金， 分配人数：25， 每人底薪：34544金。 ",
                    leader
                ),
                2_000,
            ),
            chat_rec(
                "MSG_ROOM",
                "[房间][路人甲·天鹅坪]：本次分配确认：[路人甲]的补贴为[30000金]。 ",
                2_004,
            ),
            chat_rec(
                "MSG_ROOM",
                &format!("{}本次分配确认：[木零五]的补贴为[8000金]。 ", leader),
                2_005,
            ),
        ];
        assert_eq!(
            subsidized_income_per_member(&records, 2_000, 2_300),
            Some(34544),
            "同一团长只看公告发言人自己的确认，其他人发言不影响结果"
        );
    }

    /// 公告里已声明补贴总费用时，取公告值与确认合计的较大者，不重复相加。
    #[test]
    fn subsidized_income_uses_declared_subsidy_total() {
        let records = vec![
            chat_rec(
                "MSG_ROOM",
                "[房间][宴鸢·梦江南]：拍团目前总收入为：788400金，补贴总费用：5000金， 实际可用分配金额：783400金， 分配人数：24， 每人底薪：32850金。 ",
                2_000,
            ),
            chat_rec(
                "MSG_ROOM",
                "[房间][宴鸢·梦江南]：本次分配确认：[宴鸢]的补贴为[5000金]。 ",
                2_018,
            ),
        ];
        assert_eq!(
            subsidized_income_per_member(&records, 2_000, 2_300),
            Some(32641),
            "(788400 - 5000) ÷ 24 = 32641，与确认合计一致不重复扣减"
        );
    }

    /// 拿不到底薪播报时间时回退不再注入伪候选，但仍标记待核对。
    #[test]
    fn salary_fallback_without_announce_time_still_requires_review() {
        let candidates: Vec<IncomeCandidate> = Vec::new();
        let resolution = resolve_income_amount(&candidates, 100, Some(710), None, None);
        assert_eq!(resolution.total_gold, 710);
        assert!(resolution.income_review_required);
        assert!(resolution.salary_fallback_candidate.is_none());
    }

    /// 无底薪播报时间的场景：last_salary_announce_sec 与底薪提取口径一致，
    /// 取窗口内最后一条已核验的「每人底薪」播报。
    #[test]
    fn last_salary_announce_sec_takes_latest_verified_announcement() {
        let mut early = chat_rec("MSG_ROOM", "【团队】每人底薪：500金，都有都有", 100);
        early.identity_verified = true;
        let mut late = chat_rec(
            "MSG_ROOM",
            "拍团目前总收入为：7100金，每人底薪：710金。",
            200,
        );
        late.identity_verified = true;
        let mut unverified = chat_rec("MSG_ROOM", "【团队】每人底薪：999金", 300);
        unverified.identity_verified = false;

        let records = vec![early, late, unverified];
        assert_eq!(
            find_salary_announcement(&records, 0, 400_000, None).map(|a| a.time_sec),
            Some(200),
            "应取窗口内最后一条已核验播报，未核验消息不计"
        );
        assert!(find_salary_announcement(&records, 400_000, 800_000, None).is_none());
    }

    /// 拍卖主持人识别：倒计时、开始拍卖、分配喊话可能由不同的人发出，
    /// 取最可信的一类——分配喊话者（工资一般由其实发）。
    #[test]
    fn auction_leader_prefers_distributor_over_countdown_and_auction_caller() {
        let records = vec![
            chat_rec(
                "MSG_TEAM",
                "[团队][开怪手·梦江南]：【团队倒计时】战斗开始！",
                100,
            ),
            chat_rec("MSG_ROOM", "[房间][拍卖助手·梦江南]：[抱火衣]开始拍卖", 110),
            chat_rec(
                "MSG_ROOM",
                "[房间][拍卖助手·梦江南]：[清暮腰带]开始拍卖",
                111,
            ),
            chat_rec(
                "MSG_ROOM",
                "[房间][团长·梦江南]：[团长·梦江南]将[泽天陨铁]以[3000金]记录给了[避谶·斗转星移]",
                300,
            ),
        ];
        let leader = detect_auction_leader(&records, 0, 600_000).expect("应识别出拍卖主持人");
        assert_eq!(leader.name, "团长·梦江南");
        assert_eq!(leader.weight, 3, "分配喊话优先于开始拍卖与倒计时");
    }

    /// 同可信度下取出现次数最多的发送者；次数相同取最后发言的人。
    #[test]
    fn auction_leader_breaks_ties_by_count_then_latest() {
        let records = vec![
            chat_rec(
                "MSG_TEAM",
                "[团队][甲·梦江南]：【团队倒计时】战斗开始！",
                100,
            ),
            chat_rec(
                "MSG_TEAM",
                "[团队][乙·梦江南]：【团队倒计时】战斗开始！",
                101,
            ),
            chat_rec(
                "MSG_TEAM",
                "[团队][乙·梦江南]：【团队倒计时】战斗开始！",
                102,
            ),
        ];
        let leader = detect_auction_leader(&records, 0, 600_000).expect("应识别出倒计时发起人");
        assert_eq!(leader.name, "乙·梦江南");
    }

    /// 识别到主持人后，其他人的「每人底薪」复述不采信。
    #[test]
    fn salary_announcement_only_trusts_auction_leader() {
        let records = vec![
            chat_rec(
                "MSG_ROOM",
                "[房间][团长·梦江南]：[团长·梦江南]将[泽天陨铁]以[3000金]记录给了[避谶·斗转星移]",
                100,
            ),
            chat_rec(
                "MSG_ROOM",
                "[房间][路人·梦江南]：每人底薪：9999金，别信他们",
                200,
            ),
            chat_rec(
                "MSG_ROOM",
                "[房间][团长·梦江南]：拍团目前总收入为：7100金，每人底薪：710金。",
                300,
            ),
        ];
        let leader = detect_auction_leader(&records, 0, 600_000).expect("应识别出拍卖主持人");
        let announcement =
            find_salary_announcement(&records, 0, 600_000, Some(leader.name.as_str()))
                .expect("应找到主持人本人的底薪播报");
        assert_eq!(announcement.salary, 710);
        assert_eq!(announcement.time_sec, 300);
    }

    /// 工资入账窗口：锚点之后 10 分钟内的整金才算工资，更晚的场外交易入账要排除。
    #[test]
    fn wage_candidates_stop_at_ten_minute_window() {
        let mut in_window = chat_rec("MSG_MONEY", "你获得：7656", 690);
        in_window.msg = r#"<Text text="7656" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="0" name="Text_Copper"/>"#.to_string();
        let mut late = chat_rec("MSG_MONEY", "你获得：30000", 691);
        late.msg = r#"<Text text="3" name="Text_GoldB"/><Text text="0" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="0" name="Text_Copper"/>"#.to_string();
        let records = vec![in_window, late];

        let anchor = 90i64;
        let deadline = anchor + WAGE_INCOME_WINDOW_SECS;
        assert_eq!(deadline, 690, "窗口为锚点后 10 分钟");
        let filtered: Vec<IncomeCandidate> = collect_income_candidates(&records, 0, 2_000_000)
            .into_iter()
            .filter(|candidate| candidate.time_sec > anchor && candidate.time_sec <= deadline)
            .collect();
        assert_eq!(filtered.len(), 1, "超出 10 分钟的场外交易入账应被排除");
        assert_eq!(filtered[0].gold, 7656);
        assert_eq!(filtered[0].time_sec, 690);
    }

    /// 有底薪播报时，播报之前的卖装备收入不能算工资候选。
    #[test]
    fn income_before_salary_announcement_is_excluded_from_wage_candidates() {
        let mut seller_income = chat_rec("MSG_MONEY", "你获得：50000", 100);
        seller_income.msg = r#"<Text text="5" name="Text_GoldB"/><Text text="0" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="0" name="Text_Copper"/>"#.to_string();
        let mut salary = chat_rec("MSG_MONEY", "你获得：710", 310);
        salary.msg = r#"<Text text="710" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="0" name="Text_Copper"/>"#.to_string();
        let records = vec![
            chat_rec(
                "MSG_ROOM",
                "[房间][团长·梦江南]：[团长·梦江南]将[泽天陨铁]以[3000金]记录给了[避谶·斗转星移]",
                90,
            ),
            seller_income,
            chat_rec(
                "MSG_ROOM",
                "[房间][团长·梦江南]：拍团目前总收入为：17750金，每人底薪：710金。",
                300,
            ),
            salary,
        ];
        let leader = detect_auction_leader(&records, 0, 600_000).expect("应识别出拍卖主持人");
        let announcement =
            find_salary_announcement(&records, 0, 600_000, Some(leader.name.as_str()))
                .expect("应找到底薪播报");
        let candidates = collect_income_candidates(&records, 0, 600_000);
        assert_eq!(candidates.len(), 2, "两笔整金先进入候选");
        let filtered: Vec<IncomeCandidate> = candidates
            .into_iter()
            .filter(|candidate| candidate.time_sec > announcement.time_sec)
            .collect();
        assert_eq!(filtered.len(), 1, "底薪播报之前的卖装备收入应被排除");
        let resolution = resolve_income_amount(
            &filtered,
            90,
            Some(announcement.salary),
            Some(announcement.time_sec),
            None,
        );
        assert!(resolution.income_matched);
        assert!(!resolution.income_review_required);
        assert_eq!(resolution.total_gold, 710);
        assert_eq!(resolution.income_time_sec, Some(310));
    }

    #[test]
    fn non_whole_gold_single_post_jcl_candidate_still_requires_review() {
        // 单候选但带银/铜（零钱拾取），不能自动当作工资
        let candidates = vec![IncomeCandidate {
            id: "a".into(),
            time_sec: 102,
            gold: 1540,
            silver: 30,
            copper: 50,
            amount_copper: 15_403_050,
        }];
        assert_eq!(
            resolve_income_amount(&candidates, 100, None, None, None),
            IncomeResolution {
                total_gold: 0,
                income_matched: false,
                income_review_required: true,
                income_time_sec: None,
                salary_fallback_candidate: None,
            }
        );
    }

    #[test]
    fn unverified_chatlog_cannot_contribute_financial_fields() {
        let mut money = chat_rec("MSG_MONEY", "你获得：1000", 100);
        money.msg = r#"<Text text="100" name="Text_Gold"/><Text text="0" name="Text_Silver"/><Text text="0" name="Text_Copper"/>"#.to_string();
        money.identity_verified = false;
        let mut expense = chat_rec("MSG_ROOM", "[测试角色]花费[600金]购买了[测试装备]", 101);
        expense.identity_verified = false;
        let result = extract_drops_from_records(&[money, expense], 0, 200_000, "测试角色");
        assert_eq!(result.1, None);
        assert_eq!(result.2, 0);
        assert_eq!(result.3, 0);
    }

    #[test]
    fn test_exact_boss_reward_requires_all_currency_components() {
        let exact = r#"<text text="10" name="Text_Gold"/><text text="0" name="Text_Silver"/><text text="0" name="Text_Copper"/>"#;
        let missing_copper =
            r#"<text text="10" name="Text_Gold"/><text text="0" name="Text_Silver"/>"#;
        let non_zero_silver = r#"<text text="10" name="Text_Gold"/><text text="1" name="Text_Silver"/><text text="0" name="Text_Copper"/>"#;
        assert!(is_exact_boss_kill_reward_msg(exact));
        assert!(
            !is_exact_boss_kill_reward_msg(missing_copper),
            "补漏不能把缺省币种当成0"
        );
        assert!(!is_exact_boss_kill_reward_msg(non_zero_silver));
    }

    /// 25 人普通洛阳之战实测：史朝义的击杀结算奖励被换零成 10 金 41 银 67 铜
    /// （msg 中 Text_Gold=10、Text_Silver=41、Text_Copper=67），不是严格 10 金。
    #[test]
    fn test_loose_boss_reward_accepts_ten_gold_with_silver_copper_change() {
        let change = r#"<text text="10" name="Text_Gold"/><text text="41" name="Text_Silver"/><text text="67" name="Text_Copper"/>"#;
        assert!(
            is_loose_boss_kill_reward_msg(change),
            "10 金 41 银 67 铜应作为兜底候选"
        );
        assert!(
            !is_exact_boss_kill_reward_msg(change),
            "换零形式不能挤占严格 10 金的判断"
        );
        // 缺省银/铜时不能按 0 处理：这里铜=67 已给出，银缺失即不成立。
        let missing_silver =
            r#"<text text="10" name="Text_Gold"/><text text="67" name="Text_Copper"/>"#;
        assert!(!is_loose_boss_kill_reward_msg(missing_silver));
        let missing_copper =
            r#"<text text="10" name="Text_Gold"/><text text="41" name="Text_Silver"/>"#;
        assert!(!is_loose_boss_kill_reward_msg(missing_copper));
        // 其他零头不是击杀奖励，不能引入宽松匹配。
        let other_change = r#"<text text="10" name="Text_Gold"/><text text="42" name="Text_Silver"/><text text="67" name="Text_Copper"/>"#;
        assert!(!is_loose_boss_kill_reward_msg(other_change));
        // 金砖出现在消息里同样不算。
        let brick = r#"<text text="1" name="Text_GoldB"/><text text="10" name="Text_Gold"/><text text="41" name="Text_Silver"/><text text="67" name="Text_Copper"/>"#;
        assert!(!is_loose_boss_kill_reward_msg(brick));
    }

    /// 优先级：严格 10 金排在换零形式之前，二者都能命中时只用 10 金。
    #[test]
    fn test_boss_reward_tier_prefers_exact_ten_gold() {
        let exact = r#"<text text="10" name="Text_Gold"/><text text="0" name="Text_Silver"/><text text="0" name="Text_Copper"/>"#;
        let change = r#"<text text="10" name="Text_Gold"/><text text="41" name="Text_Silver"/><text text="67" name="Text_Copper"/>"#;
        assert_eq!(
            boss_kill_reward_tier(exact),
            Some(BossKillRewardTier::ExactTenGold)
        );
        assert_eq!(
            boss_kill_reward_tier(change),
            Some(BossKillRewardTier::LooseTenGold)
        );
        assert_eq!(
            boss_kill_reward_tier("<text text=\"1\" name=\"Text_Gold\"/>"),
            None
        );
    }

    /// 路径 B：仅出现寂夜 NPC_INFO（如出场对话）时，不能归属给寂夜。
    #[test]
    fn test_analyze_jcl_luoyang_dialogue_only_is_not_attributed_to_jiye() {
        let raid_bosses = vec![("luoyangzhizhan_3".to_string(), "伊曼·寂夜".to_string())];
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture(
            "luoyang-dialogue-only.jcl",
            concat!(
                "crc\t1\t1700000100\t0\t8\t{101,\"伊曼·逐焰\",61001,0,0,0,0,0}\n",
                "crc\t2\t1700000101\t0\t8\t{202,\"伊曼·寂夜\",61002,0,0,0,0,0}\n",
            ),
        );

        let analysis =
            analyze_jcl(&jcl_path, "伊曼·逐焰", 61001, &raid_bosses).expect("临时 JCL 应可解析");
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");

        assert_eq!(analysis.boss_name, None, "未实际进战的寂夜不能归属");
        assert!(!analysis.is_kill, "出场对话不能记为击杀");
    }

    /// 两份逐焰文件都记录到同一个寂夜完成信号时，只计一次寂夜，且全通仍为 5 个正式 BOSS。
    #[test]
    fn test_luoyang_jcl_path_b_maps_jiye_and_deduplicates_full_clear() {
        let raid_bosses = vec![
            ("luoyangzhizhan_1".to_string(), "突利和顺".to_string()),
            ("luoyangzhizhan_2".to_string(), "田承嗣".to_string()),
            ("luoyangzhizhan_3".to_string(), "伊曼·寂夜".to_string()),
            ("luoyangzhizhan_4".to_string(), "阿史那承庆".to_string()),
            ("luoyangzhizhan_5".to_string(), "史朝义".to_string()),
        ];
        let clear_jcl = concat!(
            "crc\t1\t1700000200\t0\t1\t{true,\"fight\",0}\n",
            "crc\t2\t1700000201\t0\t8\t{101,\"伊曼·逐焰\",61001,0,0,0,0,0}\n",
            "crc\t3\t1700000202\t0\t8\t{202,\"伊曼·寂夜\",61002,0,0,0,0,0}\n",
            "crc\t4\t1700000203\t0\t9\t{101,true,100}\n",
            "crc\t5\t1700000204\t0\t9\t{202,true,100}\n",
            "crc\t6\t1700000205\t0\t28\t{101,999}\n",
            "crc\t7\t1700000206\t0\t28\t{202,999}\n",
            "crc\t8\t1700000207\t0\t1\t{false,\"fight\",7}\n",
        );
        let source_file = "2026-10-29-22-09-07-洛阳之战(828)-伊曼·逐焰(138933).jcl";
        let (first_dir, first_path) = write_gbk_jcl_fixture(source_file, clear_jcl);
        let (second_dir, second_path) = write_gbk_jcl_fixture(source_file, clear_jcl);
        let first_analysis = analyze_jcl(&first_path, "伊曼·逐焰", 61001, &raid_bosses)
            .expect("首份逐焰 JCL 应可解析");
        let second_analysis = analyze_jcl(&second_path, "伊曼·逐焰", 61001, &raid_bosses)
            .expect("第二份逐焰 JCL 应可解析");
        fs::remove_dir_all(first_dir).expect("首份临时 JCL 目录应可删除");
        fs::remove_dir_all(second_dir).expect("第二份临时 JCL 目录应可删除");

        assert!(
            first_analysis.is_kill && second_analysis.is_kill,
            "双实体完成应判定为击杀"
        );
        assert_eq!(first_analysis.boss_name.as_deref(), Some("伊曼·寂夜"));
        assert_eq!(second_analysis.boss_name.as_deref(), Some("伊曼·寂夜"));

        let timestamp = |offset_minutes: i64| 1_700_000_000_000 + offset_minutes * 60_000;
        let names = ["突利和顺", "田承嗣", "阿史那承庆", "史朝义"];
        let mut jcl_files = Vec::new();
        let mut analyses = HashMap::new();
        for (index, boss_name) in names.iter().enumerate().take(2) {
            let file_name = format!("luoyang-{}-{}.jcl", index, boss_name);
            jcl_files.push(JclFileInfo {
                file_name: file_name.clone(),
                timestamp: timestamp(index as i64),
                raid_display_name: "25人英雄洛阳之战".to_string(),
                raid_id: 900,
                boss_name: (*boss_name).to_string(),
                boss_id: 62000 + index as i64,
            });
            analyses.insert(
                file_name,
                JclAnalysis {
                    boss_name: Some((*boss_name).to_string()),
                    fight_start_ms: timestamp(index as i64),
                    fight_end_ms: timestamp(index as i64) + 30_000,
                    is_kill: true,
                },
            );
        }
        for (index, analysis) in [first_analysis, second_analysis].into_iter().enumerate() {
            let file_name = format!("luoyang-jiyen-{}.jcl", index);
            jcl_files.push(JclFileInfo {
                file_name: file_name.clone(),
                timestamp: timestamp(2 + index as i64),
                raid_display_name: "25人英雄洛阳之战".to_string(),
                raid_id: 900,
                boss_name: "伊曼·逐焰".to_string(),
                boss_id: 61001,
            });
            analyses.insert(file_name, analysis);
        }
        for (index, boss_name) in names.iter().enumerate().skip(2) {
            let file_name = format!("luoyang-{}-{}.jcl", index + 2, boss_name);
            jcl_files.push(JclFileInfo {
                file_name: file_name.clone(),
                timestamp: timestamp(4 + index as i64),
                raid_display_name: "25人英雄洛阳之战".to_string(),
                raid_id: 900,
                boss_name: (*boss_name).to_string(),
                boss_id: 62000 + index as i64,
            });
            analyses.insert(
                file_name,
                JclAnalysis {
                    boss_name: Some((*boss_name).to_string()),
                    fight_start_ms: timestamp(4 + index as i64),
                    fight_end_ms: timestamp(4 + index as i64) + 30_000,
                    is_kill: true,
                },
            );
        }

        let instances = cluster_raid_instances("test_account", jcl_files, &analyses, &[]);
        assert_eq!(instances.len(), 1, "同一次洛阳之战应只形成一个副本实例");
        let instance = &instances[0];
        assert_eq!(
            instance.boss_kill_count, 5,
            "同本体两份日志不能把全通多计为 6 杀"
        );
        assert_eq!(
            instance.jcl_boss_names,
            vec!["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆", "史朝义"],
            "逐焰应映射为正式 BOSS 寂夜"
        );
        let (boss_ids, boss_names) = map_boss_names_to_ids(&instance.bosses_killed, &raid_bosses);
        assert_eq!(boss_ids.len(), 5, "全通应映射为 5 个正式 BOSS ID");
        assert_eq!(boss_ids[2], "luoyangzhizhan_3");
        assert_eq!(boss_names[2], "伊曼·寂夜");
    }

    #[test]
    fn test_path_a_accepts_death_notify_or_hp_zero_for_any_raid_metadata() {
        let raid_bosses = vec![(
            "business_id_changes_do_not_matter".to_string(),
            "测试首领".to_string(),
        )];
        let death_signals = [
            "crc\t4\t1700000403\t0\t28\t{101,999}\n",
            "crc\t4\t1700000403\t0\t9\t{101,false,0,100}\n",
        ];
        for death_signal in death_signals {
            let contents = format!(
                "crc\t1\t1700000400\t0\t1\t{{true,\"fight\",0}}\n\
                 crc\t2\t1700000401\t0\t8\t{{101,\"测试首领\",139113,0,0,0,0,0}}\n\
                 crc\t3\t1700000402\t0\t9\t{{101,true,100,100}}\n{}",
                death_signal
            );
            let (temp_dir, jcl_path) = write_gbk_jcl_fixture(
                "2026-10-29-21-53-40-任意副本(999)-测试首领(139113).jcl",
                &contents,
            );
            let analysis = analyze_jcl(&jcl_path, "测试首领", 139113, &raid_bosses)
                .expect("路径 A 可靠死亡 JCL 应可解析");
            fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
            assert!(analysis.is_kill, "路径 A 的可靠死亡证据应判定为击杀");
        }
    }

    #[test]
    fn test_path_b_requires_reliable_death_for_both_entities() {
        let raid_bosses = vec![("unrelated_business_id".to_string(), "配置首领".to_string())];
        let prefix = concat!(
            "crc\t1\t1700000500\t0\t1\t{true,\"fight\",0}\n",
            "crc\t2\t1700000501\t0\t8\t{101,\"文件实体\",61001,0,0,0,0,0}\n",
            "crc\t3\t1700000502\t0\t8\t{202,\"配置首领\",61002,0,0,0,0,0}\n",
            "crc\t4\t1700000503\t0\t9\t{101,true,100,100}\n",
            "crc\t5\t1700000504\t0\t9\t{202,true,100,100}\n",
        );
        let source_file = "2026-10-29-22-09-07-任意副本(999)-文件实体(61001).jcl";
        let two_hp_zero = format!(
            "{}crc\t6\t1700000505\t0\t9\t{{101,false,0,100}}\n\
             crc\t7\t1700000506\t0\t9\t{{202,false,0,100}}\n",
            prefix
        );
        let (success_dir, success_path) = write_gbk_jcl_fixture(source_file, &two_hp_zero);
        let success = analyze_jcl(&success_path, "文件实体", 61001, &raid_bosses)
            .expect("路径 B 双实体死亡 JCL 应可解析");
        fs::remove_dir_all(success_dir).expect("临时 JCL 目录应可删除");
        assert!(success.is_kill, "路径 B 两个实体均 HP 归零应判定为击杀");

        let only_clone_died = format!("{}crc\t6\t1700000505\t0\t28\t{{101,999}}\n", prefix);
        let (wipe_dir, wipe_path) = write_gbk_jcl_fixture(source_file, &only_clone_died);
        let wipe = analyze_jcl(&wipe_path, "文件实体", 61001, &raid_bosses)
            .expect("路径 B 单实体死亡 JCL 应可解析");
        fs::remove_dir_all(wipe_dir).expect("临时 JCL 目录应可删除");
        assert!(!wipe.is_kill, "路径 B 仅一方死亡不能判定配置首领完成");

        let real_reset_without_refight = format!(
            "{}crc\t6\t1700000505\t0\t9\t{{101,false,0,100}}\n\
             crc\t7\t1700000506\t0\t9\t{{202,false,0,100}}\n\
             crc\t8\t1700000507\t0\t9\t{{202,false,100,100}}\n\
             crc\t9\t1700000508\t0\t28\t{{202,999}}\n",
            prefix
        );
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture(source_file, &real_reset_without_refight);
        let analysis = analyze_jcl(&jcl_path, "文件实体", 61001, &raid_bosses)
            .expect("路径 B 复位反例应可解析");
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
        assert!(
            !analysis.is_kill,
            "配置实体复位后未重新参战，不能复用前一轮参战与后一轮死亡"
        );

        let merged_runtime_id = concat!(
            "crc\t1\t1700000520\t0\t8\t{101,\"文件实体\",61001,0,0,0,0,0}\n",
            "crc\t2\t1700000521\t0\t8\t{101,\"配置首领\",61002,0,0,0,0,0}\n",
            "crc\t3\t1700000522\t0\t9\t{101,true,100,100}\n",
            "crc\t4\t1700000523\t0\t28\t{101,999}\n",
        );
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture(source_file, merged_runtime_id);
        let analysis = analyze_jcl(&jcl_path, "文件实体", 61001, &raid_bosses)
            .expect("路径 B 同一实体反例应可解析");
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
        assert!(
            analysis.is_kill,
            "路径 B 的文件实体与配置实体明确解析为同一 dwID 时，可按单一正式实体确认"
        );

        let chest_without_real_participation = concat!(
            "crc\t1\t1700000510\t0\t8\t{101,\"文件实体\",61001,0,0,0,0,0}\n",
            "crc\t2\t1700000511\t0\t8\t{202,\"配置首领\",61002,0,0,0,0,0}\n",
            "crc\t3\t1700000512\t0\t9\t{101,true,100,100}\n",
            "crc\t4\t1700000513\t0\t8\t{303,\"配置首领宝箱\",0,0,0,0,0,0}\n",
        );
        let (temp_dir, jcl_path) =
            write_gbk_jcl_fixture(source_file, chest_without_real_participation);
        let analysis = analyze_jcl(&jcl_path, "文件实体", 61001, &raid_bosses)
            .expect("未参战的配置首领宝箱反例应可解析");
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
        assert!(
            !analysis.is_kill,
            "配置首领未参战时，宝箱文本不能将小怪文件确认成首领击杀"
        );

        let chest_after_real_disengage = concat!(
            "crc\t1\t1700000530\t0\t8\t{101,\"文件实体\",61001,0,0,0,0,0}\n",
            "crc\t2\t1700000531\t0\t8\t{202,\"配置首领\",61002,0,0,0,0,0}\n",
            "crc\t3\t1700000532\t0\t9\t{202,true,100,100}\n",
            "crc\t4\t1700000533\t0\t28\t{202,999}\n",
            "crc\t5\t1700000534\t0\t9\t{202,false,100,100}\n",
            "crc\t6\t1700000535\t0\t8\t{303,\"配置首领宝箱\",0,0,0,0,0,0}\n",
        );
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture(source_file, chest_after_real_disengage);
        let analysis = analyze_jcl(&jcl_path, "文件实体", 61001, &raid_bosses)
            .expect("配置首领宝箱正例应可解析");
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
        assert!(
            analysis.is_kill,
            "曾参战的配置首领离战后出现专属宝箱仍应确认"
        );
        assert_eq!(analysis.boss_name.as_deref(), Some("配置首领"));
    }

    #[test]
    fn test_path_a_requires_the_same_participating_runtime_entity() {
        let raid_bosses = vec![("business_id".to_string(), "测试首领".to_string())];
        let prefix = concat!(
            "crc\t1\t1700000600\t0\t1\t{true,\"fight\",0}\n",
            "crc\t2\t1700000601\t0\t8\t{101,\"测试首领\",61001,0,0,0,0,0}\n",
            "crc\t3\t1700000602\t0\t8\t{202,\"测试首领\",61002,0,0,0,0,0}\n",
            "crc\t4\t1700000603\t0\t9\t{101,true,100,100}\n",
        );
        let cases = [
            ("陌生实体死亡", format!("{}crc\t5\t1700000604\t0\t28\t{{303,999}}\n", prefix)),
            ("同名另一实体死亡", format!("{}crc\t5\t1700000604\t0\t28\t{{202,999}}\n", prefix)),
            (
                "死亡后同一实体重新参战",
                format!(
                    "{}crc\t5\t1700000604\t0\t28\t{{101,999}}\ncrc\t6\t1700000605\t0\t9\t{{101,true,100,100}}\n",
                    prefix
                ),
            ),
        ];
        for (case_name, contents) in cases {
            let (temp_dir, jcl_path) = write_gbk_jcl_fixture(
                "2026-10-29-23-00-00-任意副本(999)-测试首领(61001).jcl",
                &contents,
            );
            let analysis = analyze_jcl(&jcl_path, "测试首领", 61001, &raid_bosses)
                .expect("路径 A 反例应可解析");
            fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
            assert!(!analysis.is_kill, "{} 不得确认击杀", case_name);
        }

        let no_participation = concat!(
            "crc\t1\t1700000600\t0\t8\t{101,\"测试首领\",61001,0,0,0,0,0}\n",
            "crc\t2\t1700000601\t0\t28\t{101,999}\n",
        );
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture(
            "2026-10-29-23-00-00-任意副本(999)-测试首领(61001).jcl",
            no_participation,
        );
        let analysis =
            analyze_jcl(&jcl_path, "测试首领", 61001, &raid_bosses).expect("未参战反例应可解析");
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
        assert!(!analysis.is_kill, "未参战实体的死亡通知不能确认击杀");

        let death_then_reset_then_death = concat!(
            "crc\t1\t1700000600\t0\t8\t{101,\"测试首领\",61001,0,0,0,0,0}\n",
            "crc\t2\t1700000601\t0\t9\t{101,true,100,100}\n",
            "crc\t3\t1700000602\t0\t28\t{101,999}\n",
            "crc\t4\t1700000603\t0\t9\t{101,false,100,100}\n",
            "crc\t5\t1700000604\t0\t28\t{101,999}\n",
        );
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture(
            "2026-10-29-23-00-00-任意副本(999)-测试首领(61001).jcl",
            death_then_reset_then_death,
        );
        let analysis = analyze_jcl(&jcl_path, "测试首领", 61001, &raid_bosses)
            .expect("复位后无重战的死亡反例应可解析");
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
        assert!(
            !analysis.is_kill,
            "同一实体复位后无重新参战的死亡不能确认击杀"
        );

        let other_same_name_disengages = format!(
            "{}crc\t5\t1700000604\t0\t28\t{{101,999}}\ncrc\t6\t1700000605\t0\t9\t{{202,false,100,100}}\n",
            prefix
        );
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture(
            "2026-10-29-23-00-00-任意副本(999)-测试首领(61001).jcl",
            &other_same_name_disengages,
        );
        let analysis = analyze_jcl(&jcl_path, "测试首领", 61001, &raid_bosses)
            .expect("同名实体脱战正例应可解析");
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
        assert!(
            analysis.is_kill,
            "另一同名实体的满血脱战不能撤销正式实体的终局死亡"
        );

        let other_same_name_refights = format!(
            "{}crc\t5\t1700000604\t0\t28\t{{101,999}}\ncrc\t6\t1700000605\t0\t9\t{{202,true,100,100}}\n",
            prefix
        );
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture(
            "2026-10-29-23-00-00-任意副本(999)-测试首领(61001).jcl",
            &other_same_name_refights,
        );
        let analysis = analyze_jcl(&jcl_path, "测试首领", 61001, &raid_bosses)
            .expect("同名实体重新参战反例应可解析");
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
        assert!(!analysis.is_kill, "另一同名实体继续参战时保守不确认击杀");

        let reset_then_refight = concat!(
            "crc\t1\t1700000610\t0\t8\t{101,\"测试首领\",61001,0,0,0,0,0}\n",
            "crc\t2\t1700000611\t0\t9\t{101,true,100,100}\n",
            "crc\t3\t1700000612\t0\t28\t{101,999}\n",
            "crc\t4\t1700000613\t0\t9\t{101,false,100,100}\n",
            "crc\t5\t1700000614\t0\t9\t{101,true,100,100}\n",
            "crc\t6\t1700000615\t0\t28\t{101,999}\n",
        );
        let (temp_dir, jcl_path) = write_gbk_jcl_fixture(
            "2026-10-29-23-00-00-任意副本(999)-测试首领(61001).jcl",
            reset_then_refight,
        );
        let analysis = analyze_jcl(&jcl_path, "测试首领", 61001, &raid_bosses)
            .expect("重新参战后的死亡正例应可解析");
        fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
        assert!(analysis.is_kill, "复位后重新参战再死亡可确认击杀");
    }

    #[test]
    fn test_system_messages_do_not_change_entity_evidence() {
        let raid_bosses = vec![("business_1".to_string(), "测试首领".to_string())];
        let base = concat!(
            "crc\t1\t1700001000\t0\t1\t{true,\"fight\",0}\n",
            "crc\t2\t1700001001\t0\t8\t{101,\"测试首领\",61001,0,0,0,0,0}\n",
            "crc\t3\t1700001002\t0\t9\t{101,true,100,100}\n",
        );
        let messages = [
            "crc\t4\t1700001003\t0\t18\t{\"和徒弟共同完成满级团队秘境，增加师徒值。\\n\",\"MSG_SYS\"}\n",
            "crc\t4\t1700001003\t0\t18\t{\"[全胜！任意副本]：1/1，击败测试首领(完成)\\n\",\"MSG_SYS\"}\n",
            "crc\t4\t1700001003\t0\t18\t{\"和徒弟共同完成武林通鉴·团队秘境，增加师徒值。\\n\",\"MSG_SYS\"}\n",
            "crc\t4\t1700001003\t0\t18\t{\"你获得10金。\\n\",\"MSG_SYS\"}\n",
        ];

        for message in messages {
            let (temp_dir, jcl_path) = write_gbk_jcl_fixture(
                "2026-10-30-10-00-00-任意副本(999)-测试首领(61001).jcl",
                &format!("{}{}", base, message),
            );
            let analysis = analyze_jcl(&jcl_path, "测试首领", 61001, &raid_bosses)
                .expect("消息无实体证据反例应可解析");
            fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
            assert!(!analysis.is_kill, "消息不能替代实体完成证据");
        }

        let death = "crc\t4\t1700001003\t0\t28\t{101,999}\n";
        let chest = "crc\t4\t1700001003\t0\t8\t{303,\"测试首领宝箱\",0,0,0,0,0,0}\n";
        for evidence in [death, chest] {
            for suffix in ["", messages[0]] {
                let (temp_dir, jcl_path) = write_gbk_jcl_fixture(
                    "2026-10-30-10-00-00-任意副本(999)-测试首领(61001).jcl",
                    &format!("{}{}{}", base, evidence, suffix),
                );
                let analysis = analyze_jcl(&jcl_path, "测试首领", 61001, &raid_bosses)
                    .expect("独立实体证据正例应可解析");
                fs::remove_dir_all(temp_dir).expect("临时 JCL 目录应可删除");
                assert!(analysis.is_kill, "消息增加或删除不应改变独立实体证据");
            }
        }
    }

    /// 测试按 JCL 顺序聚类：连续相同副本名归为一组，副本名变化开始新组。
    /// 不再使用30分钟间隔聚类。
    #[test]
    fn test_cluster_raid_instances_sequential_order() {
        // 时间戳（毫秒），基于 2026-06-29 UTC+8
        let ts = |h: u32, m: u32, s: u32| -> i64 {
            (1782691200 + (h as i64) * 3600 + (m as i64) * 60 + s as i64) * 1000
        };

        let jcl_files = vec![
            // 22:10 笑妆娘 — 拉托
            JclFileInfo {
                file_name: "2026-06-29-22-10-53-25人英雄阆风悬城(795)-笑妆娘(137205).jcl"
                    .to_string(),
                timestamp: ts(22, 10, 53),
                raid_display_name: "25人英雄阆风悬城".to_string(),
                raid_id: 795,
                boss_name: "笑妆娘".to_string(),
                boss_id: 137205,
            },
            // 22:33 笑妆娘 — 成功
            JclFileInfo {
                file_name: "2026-06-29-22-33-51-25人英雄阆风悬城(795)-笑妆娘(137205).jcl"
                    .to_string(),
                timestamp: ts(22, 33, 51),
                raid_display_name: "25人英雄阆风悬城".to_string(),
                raid_id: 795,
                boss_name: "笑妆娘".to_string(),
                boss_id: 137205,
            },
            // 22:41 唐醉 — 成功
            JclFileInfo {
                file_name: "2026-06-29-22-41-58-25人英雄阆风悬城(795)-唐醉(137117).jcl".to_string(),
                timestamp: ts(22, 41, 58),
                raid_display_name: "25人英雄阆风悬城".to_string(),
                raid_id: 795,
                boss_name: "唐醉".to_string(),
                boss_id: 137117,
            },
            // 22:52 柳公子 — 成功
            JclFileInfo {
                file_name: "2026-06-29-22-52-20-25人英雄阆风悬城(795)-柳公子(137135).jcl"
                    .to_string(),
                timestamp: ts(22, 52, 20),
                raid_display_name: "25人英雄阆风悬城".to_string(),
                raid_id: 795,
                boss_name: "柳公子".to_string(),
                boss_id: 137135,
            },
            // 23:03 阿史那承庆 — 成功
            JclFileInfo {
                file_name: "2026-06-29-23-03-37-25人英雄阆风悬城(795)-阿史那承庆(137130).jcl"
                    .to_string(),
                timestamp: ts(23, 3, 37),
                raid_display_name: "25人英雄阆风悬城".to_string(),
                raid_id: 795,
                boss_name: "阿史那承庆".to_string(),
                boss_id: 137130,
            },
            // 23:14 须罗巨傀（唐怀仁战斗中的小怪）— 成功
            JclFileInfo {
                file_name: "2026-06-29-23-14-04-25人英雄阆风悬城(795)-须罗巨傀(137175).jcl"
                    .to_string(),
                timestamp: ts(23, 14, 4),
                raid_display_name: "25人英雄阆风悬城".to_string(),
                raid_id: 795,
                boss_name: "须罗巨傀".to_string(),
                boss_id: 137175,
            },
        ];

        // 构造 JCL 分析结果
        let mut jcl_analyses: HashMap<String, JclAnalysis> = HashMap::new();
        // 22:10 笑妆娘 — 拉托
        jcl_analyses.insert(
            "2026-06-29-22-10-53-25人英雄阆风悬城(795)-笑妆娘(137205).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("笑妆娘".to_string()),
                fight_start_ms: ts(22, 10, 53),
                fight_end_ms: ts(22, 16, 0),
                is_kill: false,
            },
        );
        // 22:33 笑妆娘 — 通关
        jcl_analyses.insert(
            "2026-06-29-22-33-51-25人英雄阆风悬城(795)-笑妆娘(137205).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("笑妆娘".to_string()),
                fight_start_ms: ts(22, 33, 51),
                fight_end_ms: ts(22, 38, 20),
                is_kill: true,
            },
        );
        // 22:41 唐醉 — 通关
        jcl_analyses.insert(
            "2026-06-29-22-41-58-25人英雄阆风悬城(795)-唐醉(137117).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("唐醉".to_string()),
                fight_start_ms: ts(22, 41, 58),
                fight_end_ms: ts(22, 47, 24),
                is_kill: true,
            },
        );
        // 22:52 柳公子 — 通关
        jcl_analyses.insert(
            "2026-06-29-22-52-20-25人英雄阆风悬城(795)-柳公子(137135).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("柳公子".to_string()),
                fight_start_ms: ts(22, 52, 20),
                fight_end_ms: ts(22, 58, 28),
                is_kill: true,
            },
        );
        // 23:03 阿史那承庆 — 通关
        jcl_analyses.insert(
            "2026-06-29-23-03-37-25人英雄阆风悬城(795)-阿史那承庆(137130).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("阿史那承庆".to_string()),
                fight_start_ms: ts(23, 3, 37),
                fight_end_ms: ts(23, 10, 22),
                is_kill: true,
            },
        );
        // 23:14 须罗巨傀 — 通关（内容搜索到"唐怀仁"）
        jcl_analyses.insert(
            "2026-06-29-23-14-04-25人英雄阆风悬城(795)-须罗巨傀(137175).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("唐怀仁".to_string()),
                fight_start_ms: ts(23, 14, 4),
                fight_end_ms: ts(23, 21, 59),
                is_kill: true,
            },
        );

        let instances = cluster_raid_instances("test_account", jcl_files, &jcl_analyses, &[]);

        // 应该只有1个副本实例（连续相同副本名）
        assert_eq!(instances.len(), 1, "应聚类为1个副本实例");
        let inst = &instances[0];

        // 通关 JCL 数应为5（22:10 拉托被过滤）
        assert_eq!(
            inst.boss_kill_count, 5,
            "通关 JCL 数应为5（22:10 笑妆娘拉托被过滤）"
        );

        // 成功JCL文件应为5个（不含22:10 拉托）
        assert_eq!(inst.jcl_files.len(), 5, "成功JCL文件数应为5");
        assert!(
            !inst.jcl_files.iter().any(|f| f.contains("22-10-53")),
            "22:10 拉托 JCL 不应出现在成功JCL列表中"
        );

        // 验证BOSS名列表（须罗巨傀 JCL 的 boss_name 应为"唐怀仁"）
        assert_eq!(
            inst.jcl_boss_names,
            vec!["笑妆娘", "唐醉", "柳公子", "阿史那承庆", "唐怀仁"]
        );
    }

    /// 测试 parse_money_from_msg 解析万金（Text_GoldB）字段
    ///
    /// JX3 chatlog 中金额≥10000金时，msg 字段会拆分为 Text_GoldB（万金）和 Text_Gold（金）。
    /// 例如 16082金 = Text_GoldB="1" + Text_Gold="6082"
    #[test]
    fn test_parse_money_with_goldb() {
        // 真实 msg：16082金（1万金 + 6082金）
        let msg = r#"<text>text="你获得：" font= font=10 r=170 g=150 b=30 </text><text>text="1"  font=10 r=170 g=150 b=30  name="Text_GoldB" eventid=0 valign=1 </text><animate>path="UI/Image/Common/Money.UITex"  name="Image_GoldB" eventid=0 group=41  </animate><text>text="6082"  font=10 r=170 g=150 b=30  name="Text_Gold" eventid=0 valign=1 </text><image>path="UI/Image/Common/Money.UITex"  name="Image_Gold" eventid=0 frame=0  </image><text>text="0"  font=10 r=170 g=150 b=30  name="Text_Silver" eventid=0 valign=1 </text><image>path="UI/Image/Common/Money.UITex"  name="Image_Silver" eventid=0 frame=2  </image><text>text="0"  font=10 r=170 g=150 b=30  name="Text_Copper" eventid=0 valign=1 </text><image>path="UI/Image/Common/Money.UITex"  name="Image_Copper" eventid=0 frame=1  </image><text>text="。" font= font=10 r=170 g=150 b=30 </text>"#;

        let result = parse_money_from_msg(msg).expect("应解析成功");
        assert_eq!(result, (16082, 0, 0), "1万金+6082金=16082金");
    }

    /// 测试 parse_money_from_msg 解析普通金额（无 Text_GoldB）
    #[test]
    fn test_parse_money_without_goldb() {
        // 10金（BOSS击杀奖励）
        let msg = r#"<text>text="你获得：" font= font=10 r=170 g=150 b=30 </text><text>text="10"  font=10 r=170 g=150 b=30  name="Text_Gold" eventid=0 valign=1 </text><image>path="UI/Image/Common/Money.UITex"  name="Image_Gold" eventid=0 frame=0  </image><text>text="0"  font=10 r=170 g=150 b=30  name="Text_Silver" eventid=0 valign=1 </text><text>text="0"  font=10 r=170 g=150 b=30  name="Text_Copper" eventid=0 valign=1 </text>"#;
        let result = parse_money_from_msg(msg).expect("应解析成功");
        assert_eq!(result, (10, 0, 0), "10金");

        // 147金76银53铜
        let msg2 = r#"<text>text="你获得：" font= font=10 r=170 g=150 b=30 </text><text>text="147"  font=10 r=170 g=150 b=30  name="Text_Gold" eventid=0 valign=1 </text><text>text="76"  font=10 r=170 g=150 b=30  name="Text_Silver" eventid=0 valign=1 </text><text>text="53"  font=10 r=170 g=150 b=30  name="Text_Copper" eventid=0 valign=1 </text>"#;
        let result2 = parse_money_from_msg(msg2).expect("应解析成功");
        assert_eq!(result2, (147, 76, 53), "147金76银53铜");
    }

    /// 测试 parse_expense_amount 解析支出金额字符串
    #[test]
    fn test_parse_expense_amount() {
        // 纯金
        assert_eq!(parse_expense_amount("2000金"), 2000, "纯金");
        // 0金
        assert_eq!(parse_expense_amount("0金"), 0, "0金");
        // 纯金砖
        assert_eq!(parse_expense_amount("1金砖"), 10000, "1金砖=10000金");
        assert_eq!(parse_expense_amount("4金砖"), 40000, "4金砖=40000金");
        // 金砖+金
        assert_eq!(
            parse_expense_amount("1金砖6000金"),
            16000,
            "1金砖6000金=16000金"
        );
        assert_eq!(
            parse_expense_amount("9金砖9000金"),
            99000,
            "9金砖9000金=99000金"
        );
        assert_eq!(
            parse_expense_amount("2金砖9000金"),
            29000,
            "2金砖9000金=29000金"
        );
    }

    // ============== extract_drops_from_records 购买数量配对单元测试 ==============

    /// 测试辅助：构造一条 chatlog 记录
    fn chat_rec(msg_type: &str, text: &str, time_sec: i64) -> ChatlogRecord {
        ChatlogRecord {
            msg_type: msg_type.to_string(),
            text: text.to_string(),
            msg: String::new(),
            time_sec,
            identity_verified: true,
        }
    }

    /// 测试辅助：调用 extract_drops_from_records 并返回 purchased_items
    /// （时间范围按记录本身的最小/最大时间各放宽 60 秒）
    fn extract_purchased(records: Vec<ChatlogRecord>) -> HashMap<String, PurchaseInfo> {
        let lo = records.iter().map(|r| r.time_sec).min().unwrap_or(0);
        let hi = records.iter().map(|r| r.time_sec).max().unwrap_or(0);
        let (_, _, _, _, _, _, _, purchased) =
            extract_drops_from_records(&records, (lo - 60) * 1000, (hi + 60) * 1000, "少年白了发");
        purchased
    }

    /// 购买消息前后 2 秒内的"你获得 ×N"应补充真实数量（含多条累加）
    #[test]
    fn test_purchase_qty_paired_from_gain_events() {
        let t = 1787587544i64;
        let records = vec![
            chat_rec("MSG_ITEM", "你获得：[玛瑙] × 17。", t),
            chat_rec(
                "MSG_ROOM",
                "[房间][少年白了发·梦江南]：[少年白了发·梦江南]花费[0金]购买了[玛瑙]",
                t + 1,
            ),
            // 同秒两条独立到账，被同一笔购买消息吸收
            chat_rec("MSG_ITEM", "你获得：[肆级五彩石]。", t + 5),
            chat_rec("MSG_ITEM", "你获得：[肆级五彩石]。", t + 5),
            chat_rec(
                "MSG_ROOM",
                "[房间][少年白了发·梦江南]：[少年白了发·梦江南]花费[0金]购买了[肆级五彩石]",
                t + 6,
            ),
            // 带后缀 ×2 的单条到账
            chat_rec("MSG_ITEM", "你获得：[上品茶饼·兑] × 2。", t + 10),
            chat_rec(
                "MSG_WHISPER",
                "[房间][少年白了发·梦江南]：[少年白了发·梦江南]花费[0金]购买了[上品茶饼·兑]",
                t + 11,
            ),
        ];
        let p = extract_purchased(records);
        assert_eq!(p["玛瑙"].count, 17, "×17 到账应计入数量");
        assert_eq!(p["玛瑙"].total_price, 0);
        assert_eq!(p["肆级五彩石"].count, 2, "同秒两条 ×1 到账应累加");
        assert_eq!(p["上品茶饼·兑"].count, 2, "×2 后缀应解析为 2");
    }

    /// ±2 秒窗口边界：恰好 2 秒内可配对，3 秒外不可
    #[test]
    fn test_purchase_qty_pair_window_boundary() {
        let t = 1700000000i64;
        let records = vec![
            chat_rec("MSG_ITEM", "你获得：[猫眼石] × 6。", t - 2), // 恰好 2 秒前 → 配对
            chat_rec(
                "MSG_ROOM",
                "[房间][少年白了发·梦江南]：[少年白了发·梦江南]花费[0金]购买了[猫眼石]",
                t,
            ),
        ];
        let p = extract_purchased(records);
        assert_eq!(p["猫眼石"].count, 6, "|Δt|=2 应在窗口内");

        let records2 = vec![
            chat_rec("MSG_ITEM", "你获得：[猫眼石] × 6。", t - 3), // 3 秒前 → 窗口外
            chat_rec(
                "MSG_ROOM",
                "[房间][少年白了发·梦江南]：[少年白了发·梦江南]花费[0金]购买了[猫眼石]",
                t,
            ),
        ];
        let p2 = extract_purchased(records2);
        assert_eq!(p2["猫眼石"].count, 1, "|Δt|=3 应超出窗口，回退数量 1");
    }

    /// 双频道回显：无独立到账事件、同物品+同金额+间隔 ≤3 秒的第二条消息应丢弃
    #[test]
    fn test_echo_duplicate_suppressed_without_grant() {
        let t = 1700000100i64;
        let records = vec![
            chat_rec(
                "MSG_ROOM",
                "[房间][少年白了发·梦江南]：[少年白了发·梦江南]花费[5000金]购买了[雨夜禅]",
                t,
            ),
            chat_rec(
                "MSG_WHISPER",
                "[房间][少年白了发·梦江南]：[少年白了发·梦江南]花费[5000金]购买了[雨夜禅]",
                t + 1,
            ),
        ];
        let p = extract_purchased(records);
        assert_eq!(p["雨夜禅"].count, 1, "回显消息不应重复计数");
        assert_eq!(p["雨夜禅"].total_price, 5000, "回显消息不应重复累计金额");
    }

    /// 有独立到账事件时，间隔很近的两笔真实交易都应保留
    #[test]
    fn test_two_real_deals_with_own_grants_both_counted() {
        let t = 1700000200i64;
        let records = vec![
            chat_rec("MSG_ITEM", "你获得：[玄阙帽·五毒]。", t),
            chat_rec(
                "MSG_ROOM",
                "[房间][少年白了发·梦江南]：[少年白了发·梦江南]花费[0金]购买了[玄阙帽·五毒]",
                t,
            ),
            chat_rec("MSG_ITEM", "你获得：[玄阙帽·五毒]。", t + 1),
            chat_rec(
                "MSG_ROOM",
                "[房间][少年白了发·梦江南]：[少年白了发·梦江南]花费[0金]购买了[玄阙帽·五毒]",
                t + 1,
            ),
        ];
        let p = extract_purchased(records);
        assert_eq!(p["玄阙帽·五毒"].count, 2, "两笔交易各有到账，均应计数");
    }

    /// 无到账日志的孤立购买回退数量 1；他人购买不统计
    #[test]
    fn test_fallback_and_other_buyer_filtered() {
        let t = 1700000300i64;
        let records = vec![
            chat_rec(
                "MSG_ROOM",
                "[房间][少年白了发·梦江南]：[少年白了发·梦江南]花费[0金]购买了[神藏链]",
                t,
            ),
            chat_rec(
                "MSG_ROOM",
                "[房间][糯闪·梦江南]：[糯闪·梦江南]花费[0金]购买了[神藏链]",
                t + 1,
            ),
        ];
        let p = extract_purchased(records);
        assert_eq!(p["神藏链"].count, 1, "仅统计目标角色，且回退数量 1");
    }

    /// 其他玩家的"XX获得："不是本地视角，不参与数量配对
    #[test]
    fn test_other_player_gain_not_paired() {
        let t = 1700000400i64;
        let records = vec![
            chat_rec("MSG_ITEM", "宴鸢·梦江南获得：[玛瑙] × 17。", t),
            chat_rec(
                "MSG_ROOM",
                "[房间][少年白了发·梦江南]：[少年白了发·梦江南]花费[0金]购买了[玛瑙]",
                t + 1,
            ),
        ];
        let p = extract_purchased(records);
        assert_eq!(p["玛瑙"].count, 1, "他人到账不应配对，回退数量 1");
    }

    // ============== compute_scraps_items 单元测试 ==============

    /// 测试辅助：确保 drop_items 表存在（init_db_with_path 当前未创建该表）
    fn ensure_drop_items_table_for_test(conn: &rusqlite::Connection) {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS drop_items (
                id                INTEGER PRIMARY KEY AUTOINCREMENT,
                item_type         INTEGER NOT NULL,
                item_id           INTEGER NOT NULL,
                item_name         TEXT NOT NULL UNIQUE,
                price             INTEGER,
                category          TEXT NOT NULL DEFAULT 'unknown',
                created_at        TEXT NOT NULL
            );
            "#,
        )
        .expect("should ensure drop_items table");
    }

    /// 插入测试用 drop_items 记录
    fn insert_test_drop_item(
        conn: &rusqlite::Connection,
        name: &str,
        price: Option<i64>,
        category: &str,
    ) {
        ensure_drop_items_table_for_test(conn);
        let now = chrono::Local::now().to_rfc3339();
        conn.execute(
            "INSERT INTO drop_items (item_type, item_id, item_name, price, category, created_at)
             VALUES (5, 0, ?1, ?2, ?3, ?4)",
            sql_params![name, price, category, now],
        )
        .expect("should insert drop_item");
    }

    /// 构造购买记录
    fn make_purchase(count: u32, total_price: i64) -> PurchaseInfo {
        PurchaseInfo { count, total_price }
    }

    /// 测试：购买记录段不依赖分类——分类缺失（unknown）的物品也必须记录
    ///（2026-12-13 发白少案：拍下《惊羽诀·秘卷》5000 金，因掉落表缺口分类失败，
    /// 旧逻辑 notes 只列分类成功的装备，购买痕迹丢失）
    #[test]
    fn test_purchases_note_independent_of_classification() {
        let mut purchased = HashMap::new();
        // 两个物品均无分类信息（模拟分类失败/unknown）
        purchased.insert("《惊羽诀·秘卷》".to_string(), make_purchase(1, 5000));
        purchased.insert("飒野指环".to_string(), make_purchase(1, 2000));

        let note = purchases_note(&purchased).expect("有购买记录时 notes 应包含购买段");
        assert!(
            note.contains("《惊羽诀·秘卷》"),
            "分类失败的物品也必须出现在购买记录: {}",
            note
        );
        assert!(note.contains("飒野指环"), "全部购买物品都应列出: {}", note);
        assert!(
            note.starts_with("购买: "),
            "购买段前缀应为「购买:」: {}",
            note
        );
        // 名称排序稳定
        let idx_book = note.find("《惊羽诀·秘卷》").unwrap();
        let idx_ring = note.find("飒野指环").unwrap();
        assert!(idx_book < idx_ring, "物品应按名称排序");
    }

    /// 测试：无购买记录时购买段为 None（notes 不写该栏目）
    #[test]
    fn test_purchases_note_empty() {
        let purchased: HashMap<String, PurchaseInfo> = HashMap::new();
        assert!(purchases_note(&purchased).is_none());
    }

    /// 测试：空购买记录应返回空散件清单
    #[test]
    fn test_compute_scraps_items_empty() {
        let (conn, _temp_dir) = create_scan_test_db();
        let purchased: HashMap<String, PurchaseInfo> = HashMap::new();
        let categories: HashMap<String, String> = HashMap::new();
        let (items, value, expense) = compute_scraps_items(&conn, &purchased, &categories, "");
        assert!(items.is_empty(), "空购买记录应返回空散件清单");
        assert_eq!(value, 0, "空清单估价应为 0");
        assert_eq!(expense, 0, "空清单散件支出应为 0");
    }

    /// 测试：白名单材料识别正确（无网络时降级 -> manual 手填）
    #[test]
    fn test_compute_scraps_items_whitelist_material() {
        let (conn, _temp_dir) = create_scan_test_db();
        let mut purchased = HashMap::new();
        purchased.insert("维峰丹".to_string(), make_purchase(2, 0));
        let categories = HashMap::new();
        let (items, value, expense) = compute_scraps_items(&conn, &purchased, &categories, "");
        assert_eq!(items.len(), 1, "应识别 1 项白名单材料");
        assert_eq!(items[0].name, "维峰丹");
        assert_eq!(items[0].count, 2, "count 应为 2");
        assert_eq!(items[0].category, "material");
        assert_eq!(items[0].unit_price, None, "无网络时 unitPrice=None");
        assert_eq!(items[0].price_source, "manual");
        assert_eq!(value, 0, "unitPrice=None 按 0 计入");
        assert_eq!(expense, 0, "0 金获取的材料不计散件支出");
    }

    /// 测试：白名单材料非 0 金购买也计入（按设计 §1.2：0 金或非 0 金都算）
    #[test]
    fn test_compute_scraps_items_whitelist_material_nonzero_price() {
        let (conn, _temp_dir) = create_scan_test_db();
        let mut purchased = HashMap::new();
        // 玛瑙 500 金购买（白名单材料，无论价格都计入）
        purchased.insert("玛瑙".to_string(), make_purchase(1, 500));
        let categories = HashMap::new();
        let (items, _value, expense) = compute_scraps_items(&conn, &purchased, &categories, "");
        assert_eq!(items.len(), 1, "白名单材料无论价格都应计入散件");
        assert_eq!(items[0].name, "玛瑙");
        assert_eq!(items[0].category, "material");
        assert_eq!(expense, 500, "白名单材料的实际购买价应计入散件支出");
    }

    /// 测试：0 金装备（drop_items 有 Price）→ npc 卖价（铜→金换算）
    #[test]
    fn test_compute_scraps_items_zero_price_equipment_npc() {
        let (conn, _temp_dir) = create_scan_test_db();
        // drop_items.Price 单位为铜（JX3 接口原始单位），1,704,984 铜 ≈ 170 金
        insert_test_drop_item(&conn, "流漓腰带", Some(1704984), "equipment");
        let mut purchased = HashMap::new();
        purchased.insert("流漓腰带".to_string(), make_purchase(1, 0));
        let mut categories = HashMap::new();
        categories.insert("流漓腰带".to_string(), "equipment".to_string());
        let (items, value, expense) = compute_scraps_items(&conn, &purchased, &categories, "");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "流漓腰带");
        assert_eq!(items[0].category, "equipment");
        assert_eq!(items[0].unit_price, Some(170), "NPC 卖价应从铜换算为金");
        assert_eq!(items[0].price_source, "npc");
        assert_eq!(value, 170);
        assert_eq!(expense, 0, "0 金装备不计散件支出");
    }

    /// 测试：0 金装备（drop_items 无 Price）→ manual 手填
    #[test]
    fn test_compute_scraps_items_zero_price_equipment_no_price() {
        let (conn, _temp_dir) = create_scan_test_db();
        insert_test_drop_item(&conn, "无价装备", None, "equipment");
        let mut purchased = HashMap::new();
        purchased.insert("无价装备".to_string(), make_purchase(1, 0));
        let mut categories = HashMap::new();
        categories.insert("无价装备".to_string(), "equipment".to_string());
        let (items, value, expense) = compute_scraps_items(&conn, &purchased, &categories, "");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].unit_price, None);
        assert_eq!(items[0].price_source, "manual");
        assert_eq!(value, 0);
        assert_eq!(expense, 0);
    }

    /// 测试：非 0 金装备不计入散件
    #[test]
    fn test_compute_scraps_items_nonzero_equipment_excluded() {
        let (conn, _temp_dir) = create_scan_test_db();
        insert_test_drop_item(&conn, "竞拍装备", Some(50000), "equipment");
        let mut purchased = HashMap::new();
        purchased.insert("竞拍装备".to_string(), make_purchase(1, 50000));
        let mut categories = HashMap::new();
        categories.insert("竞拍装备".to_string(), "equipment".to_string());
        let (items, value, expense) = compute_scraps_items(&conn, &purchased, &categories, "");
        assert!(items.is_empty(), "非 0 金装备不应计入散件");
        assert_eq!(value, 0);
        assert_eq!(expense, 0, "付费购买的装备属于非散件支出");
    }

    /// 测试：不在白名单的材料不计入散件
    #[test]
    fn test_compute_scraps_items_non_whitelist_material_excluded() {
        let (conn, _temp_dir) = create_scan_test_db();
        let mut purchased = HashMap::new();
        // 副本外的杂物材料（不在白名单）
        purchased.insert("杂物材料".to_string(), make_purchase(1, 0));
        let mut categories = HashMap::new();
        categories.insert("杂物材料".to_string(), "material".to_string());
        let (items, value, expense) = compute_scraps_items(&conn, &purchased, &categories, "");
        assert!(items.is_empty(), "不在白名单的材料不应计入散件");
        assert_eq!(value, 0);
        assert_eq!(expense, 0, "非白名单材料（如小铁）不计散件支出");
    }

    /// 测试：0 金装备但 category 非 equipment 不计入
    #[test]
    fn test_compute_scraps_items_zero_price_non_equipment_excluded() {
        let (conn, _temp_dir) = create_scan_test_db();
        insert_test_drop_item(&conn, "神秘物品", Some(1000), "unknown");
        let mut purchased = HashMap::new();
        purchased.insert("神秘物品".to_string(), make_purchase(1, 0));
        let mut categories = HashMap::new();
        categories.insert("神秘物品".to_string(), "unknown".to_string());
        let (items, value, expense) = compute_scraps_items(&conn, &purchased, &categories, "");
        assert!(items.is_empty(), "0 金但非 equipment 类别不应计入散件");
        assert_eq!(value, 0);
        assert_eq!(expense, 0);
    }

    /// 测试：0 金装备但 drop_items 无 category 记录 → 保守策略不计入（设计 §8.4）
    #[test]
    fn test_compute_scraps_items_zero_price_no_category_excluded() {
        let (conn, _temp_dir) = create_scan_test_db();
        // 不插入 drop_items 记录，category 缺失
        let mut purchased = HashMap::new();
        purchased.insert("未知装备".to_string(), make_purchase(1, 0));
        let categories = HashMap::new();
        let (items, value, expense) = compute_scraps_items(&conn, &purchased, &categories, "");
        assert!(items.is_empty(), "category 缺失时按保守策略不计入散件");
        assert_eq!(value, 0);
        assert_eq!(expense, 0);
    }

    /// 测试：同物品多次购买 count 累加正确
    #[test]
    fn test_compute_scraps_items_count_accumulation() {
        let (conn, _temp_dir) = create_scan_test_db();
        let mut purchased = HashMap::new();
        // 模拟同物品多次购买：count=3, total_price=0（3 次 0 金购买）
        purchased.insert("维峰丹".to_string(), make_purchase(3, 0));
        let categories = HashMap::new();
        let (items, value, expense) = compute_scraps_items(&conn, &purchased, &categories, "");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].count, 3, "count 应累加为 3");
        assert_eq!(value, 0, "unitPrice=None 时 scrapsValue=0");
        assert_eq!(expense, 0);
    }

    /// 测试：混合场景（白名单材料 + 0 金装备 + 非 0 金装备 + 非白名单材料）
    /// 验证 scrapsValue 求和正确性（含 unitPrice=None 按 0 计入）
    #[test]
    fn test_compute_scraps_items_mixed() {
        let (conn, _temp_dir) = create_scan_test_db();
        // drop_items 记录（Price 单位为铜）
        insert_test_drop_item(&conn, "流漓腰带", Some(1704984), "equipment");
        insert_test_drop_item(&conn, "无价装备", None, "equipment");
        // 购买记录
        let mut purchased = HashMap::new();
        purchased.insert("维峰丹".to_string(), make_purchase(2, 0)); // 白名单材料 ×2
        purchased.insert("玛瑙".to_string(), make_purchase(1, 500)); // 白名单材料（非 0 金也计入）
        purchased.insert("流漓腰带".to_string(), make_purchase(1, 0)); // 0 金装备（NPC 估价 1704984 铜 ≈ 170 金）
        purchased.insert("无价装备".to_string(), make_purchase(1, 0)); // 0 金装备（无价 → manual）
        purchased.insert("竞拍装备".to_string(), make_purchase(1, 50000)); // 非 0 金装备（不计入）
        purchased.insert("杂物材料".to_string(), make_purchase(1, 0)); // 非白名单材料（不计入）
                                                                       // 分类
        let mut categories = HashMap::new();
        categories.insert("流漓腰带".to_string(), "equipment".to_string());
        categories.insert("无价装备".to_string(), "equipment".to_string());
        categories.insert("竞拍装备".to_string(), "equipment".to_string());
        categories.insert("杂物材料".to_string(), "material".to_string());
        let (items, value, expense) = compute_scraps_items(&conn, &purchased, &categories, "");
        // 应识别 4 项（维峰丹、玛瑙、流漓腰带、无价装备）
        assert_eq!(
            items.len(),
            4,
            "应识别 4 项散件（白名单材料 2 + 0 金装备 2）"
        );
        // 按名称排序：无价装备、流漓腰带、玛瑙、维峰丹
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["无价装备", "流漓腰带", "玛瑙", "维峰丹"],
            "应按名称排序"
        );
        // 估价：流漓腰带 1×170 + 玛瑙 1×0 + 维峰丹 2×0 + 无价装备 1×0 = 170
        assert_eq!(value, 170, "scrapsValue 应为 170（仅含已获取单价的物品）");
        // 散件支出：仅玛瑙 500 金（维峰丹 0 金、装备均 0 金）
        assert_eq!(expense, 500, "scrapsExpense 应为白名单材料实际购买价合计");
    }

    /// 测试：ScrapsItem 序列化为 camelCase（与前端 types.ts 的 ScrapsItem 对齐）
    ///
    /// v2.1.53 曾因缺少 rename_all 输出 snake_case（unit_price / price_source），
    /// 导致前端读不到单价与来源、散件估价合计恒为 0。
    #[test]
    fn test_scraps_item_serializes_camel_case() {
        let item = ScrapsItem {
            name: "流漓腰带".to_string(),
            count: 2,
            unit_price: Some(170),
            total_price: 0,
            category: "equipment".to_string(),
            price_source: "npc".to_string(),
        };
        let json: serde_json::Value = serde_json::to_value(&item).expect("序列化失败");
        assert_eq!(json["unitPrice"], 170, "应输出 camelCase 键 unitPrice");
        assert_eq!(
            json["priceSource"], "npc",
            "应输出 camelCase 键 priceSource"
        );
        assert_eq!(json["totalPrice"], 0, "应输出 camelCase 键 totalPrice");
        assert!(
            json.get("unit_price").is_none(),
            "不应残留 snake_case 键 unit_price"
        );
        assert!(
            json.get("price_source").is_none(),
            "不应残留 snake_case 键 price_source"
        );
    }

    /// 测试：输出按名称排序（UTF-8 字节序）
    #[test]
    fn test_compute_scraps_items_sorted_by_name() {
        let (conn, _temp_dir) = create_scan_test_db();
        let mut purchased = HashMap::new();
        // 故意以乱序插入
        purchased.insert("猫眼石".to_string(), make_purchase(1, 0));
        purchased.insert("维峰丹".to_string(), make_purchase(1, 0));
        purchased.insert("玛瑙".to_string(), make_purchase(1, 0));
        let categories = HashMap::new();
        let (items, _, _) = compute_scraps_items(&conn, &purchased, &categories, "");
        assert_eq!(items.len(), 3);
        // 期望按 UTF-8 字节序排序：猫眼石、玛瑙、维峰丹
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, vec!["猫眼石", "玛瑙", "维峰丹"], "应按名称排序");
    }

    /// 真实数据验证（干运行，不写数据库）：少年白了发 2026-06-29 25人英雄阆风悬城
    ///
    /// 验证内容：
    /// 1. 副本识别：应识别出 25人英雄阆风悬城
    /// 2. BOSS记录：应识别 5 个 BOSS（笑妆娘、唐醉、柳公子、阿史那承庆、须罗巨傀）
    /// 3. 收入：应从 chatlog 提取金币收入（与手工记录 16082 金对比）
    #[test]
    #[ignore]
    fn test_scan_shaonianbailaofa_dry_run() {
        let game_dir = PathBuf::from(r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd");
        let account_dir = game_dir
            .join("interface")
            .join("my#data")
            .join("432345564243886337@zhcn_hd");

        assert!(
            account_dir.exists(),
            "账号目录不存在: {}",
            account_dir.display()
        );

        // 1. 扫描 JCL 文件
        let jcl_files = scan_jcl_files(&account_dir, 0, 0, 0).expect("扫描 JCL 失败");
        println!("[DRY RUN] JCL 文件数: {}", jcl_files.len());
        for jcl in &jcl_files {
            println!("  JCL: {} | boss={}", jcl.file_name, jcl.boss_name);
        }

        // 2. 查找 chatlog 文件
        let chatlog_files = find_chatlog_files(&account_dir).expect("查找 chatlog 失败");
        println!("[DRY RUN] chatlog 文件数: {}", chatlog_files.len());

        // 3. 加载副本配置并分析每个 JCL
        let conn = db::init_db().expect("初始化数据库失败");
        let raids = load_raids_with_bosses(&conn).expect("加载副本信息失败");
        let combat_logs_dir = account_dir.join("userdata").join("combat_logs");
        let mut jcl_analyses: HashMap<String, JclAnalysis> = HashMap::new();
        for jcl in &jcl_files {
            let raid_entry = match match_raid_name(&jcl.raid_display_name, &raids) {
                Some(entry) => entry,
                None => continue,
            };
            let raid_bosses = &raid_entry.bosses;
            let jcl_path = combat_logs_dir.join(&jcl.file_name);
            let mut analysis =
                analyze_jcl_cached(&conn, &jcl_path, &jcl.boss_name, jcl.boss_id, raid_bosses)
                    .unwrap_or(JclAnalysis {
                        boss_name: None,
                        fight_start_ms: 0,
                        fight_end_ms: 0,
                        is_kill: false,
                    });
            if is_valid_boss(&jcl.boss_name, raid_bosses) {
                analysis.boss_name = Some(jcl.boss_name.clone());
            }
            jcl_analyses.insert(jcl.file_name.clone(), analysis);
        }
        println!("[DRY RUN] JCL 分析完成: {} 个", jcl_analyses.len());

        // 4. 聚类
        let instances = cluster_raid_instances("432345564243886337", jcl_files, &jcl_analyses, &[]);
        println!("[DRY RUN] 副本实例数: {}", instances.len());

        let mut heroic_gold: i64 = 0;
        for (i, inst) in instances.iter().enumerate() {
            println!(
                "\n=== 副本实例 #{} ===\n  副本名: {}\n  BOSS击杀数: {}\n  BOSS列表: {:?}\n  JCL文件数: {}",
                i + 1,
                inst.raid_display_name,
                inst.boss_kill_count,
                inst.jcl_boss_names,
                inst.jcl_files.len()
            );

            // 5. 从 chatlog 提取掉落和金币
            let chatlog_start = inst.first_gold_time;
            let chatlog_end = inst.last_jcl_time + 2 * 60 * 60 * 1000;
            let mut drops: Vec<String> = Vec::new();
            let mut base_salary: Option<i64> = None;
            let mut other_income: i64 = 0;
            let mut total_expense: i64 = 0;
            for chatlog_path in &chatlog_files {
                if let Ok((chatlog_drops, salary, income, expense, _, _, _, _)) =
                    extract_drops_from_chatlog(
                        chatlog_path,
                        chatlog_start,
                        chatlog_end,
                        "少年白了发",
                    )
                {
                    for drop in chatlog_drops {
                        if !drops.contains(&drop) {
                            drops.push(drop);
                        }
                    }
                    if salary.is_some() {
                        base_salary = salary;
                    }
                    other_income += income;
                    total_expense += expense;
                }
            }
            let total_gold = base_salary.unwrap_or(other_income);
            println!("  掉落物: {:?}", drops);
            println!(
                "  底薪: {:?}, 其他收入: {}, 支出: {}",
                base_salary, other_income, total_expense
            );
            println!("  金币收入: {} (手工记录: 16082)", total_gold);

            if inst.raid_display_name == "25人英雄阆风悬城" {
                heroic_gold = total_gold;
            }
        }

        // 验证：应识别出 25人英雄阆风悬城
        let heroic = instances
            .iter()
            .find(|i| i.raid_display_name == "25人英雄阆风悬城")
            .expect("应识别出 25人英雄阆风悬城");

        // 验证：25人英雄阆风悬城应有 5 个 BOSS 击杀
        assert_eq!(heroic.boss_kill_count, 5, "BOSS击杀数应为5");

        // 验证：BOSS列表应包含笑妆娘、唐醉、柳公子、阿史那承庆
        assert!(
            heroic.jcl_boss_names.contains(&"笑妆娘".to_string()),
            "应包含笑妆娘"
        );
        assert!(
            heroic.jcl_boss_names.contains(&"唐醉".to_string()),
            "应包含唐醉"
        );
        assert!(
            heroic.jcl_boss_names.contains(&"柳公子".to_string()),
            "应包含柳公子"
        );
        assert!(
            heroic.jcl_boss_names.contains(&"阿史那承庆".to_string()),
            "应包含阿史那承庆"
        );

        // 验证：不应包含墨家机侍（小怪）
        assert!(
            !heroic.jcl_boss_names.contains(&"墨家机侍".to_string()),
            "不应包含墨家机侍（小怪）"
        );

        // 验证：金币收入应大于0（与手工记录16082对比，允许差异）
        assert!(heroic_gold > 0, "金币收入应大于0，实际: {}", heroic_gold);
        println!(
            "\n[验证] 金币收入对比: 扫描={} vs 手工=16082 (差异={})",
            heroic_gold,
            heroic_gold - 16082
        );
    }

    /// 验证去重逻辑：已存在手工记录时，自动扫描不创建新 pending
    ///
    /// 手工记录：2026-06-30 00:12, 25人英雄阆风悬城, 收入16082金
    /// 扫描应检测到该手工记录并跳过 pending 创建
    #[test]
    #[ignore]
    fn test_scan_shaonianbailaofa_dedup() {
        // 少年白了发的数据库 UUID（account_id）
        let db_account_id = "3913bc21-4623-4e3b-92cb-bc231dbabe7c";

        // 1. 查询 records (pending) 之前的状态
        let conn = db::init_db().expect("初始化数据库失败");

        let before_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM records WHERE account_id = ?1 AND status IN ('pending', 'scanning')",
                params![db_account_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        println!("[DEDUP] records (pending) before: {} 条", before_count);

        // 2. 运行扫描（历史数据回放：JX3 进程未运行，角色离线，记录应为 pending）
        let result = scan_raid_drops_internal("432345564243886337", false, false, 0, 0, 0);
        println!("[DEDUP] 扫描结果: {:?}", result);

        // 3. 查询 records (pending) 之后的状态
        let after_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM records WHERE account_id = ?1 AND status IN ('pending', 'scanning')",
                params![db_account_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        println!("[DEDUP] records (pending) after: {} 条", after_count);

        // 4. 检查是否有阆风悬城的新 pending
        //    raid_name 列存储 raids.name 短名（如 "阆风悬城"）
        let pending_langfeng: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM records \
                 WHERE account_id = ?1 AND raid_name = '阆风悬城' AND status = 'pending'",
                params![db_account_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        println!("[DEDUP] 阆风悬城 pending 记录数: {}", pending_langfeng);

        // 验证：不应为阆风悬城创建新 pending（因为已有手工记录）
        // 如果 before == after，说明完全没创建新记录（理想情况）
        // 如果 after > before，需确认新记录不是阆风悬城的 pending
        if after_count > before_count {
            assert_eq!(
                pending_langfeng, 0,
                "已存在手工记录时，不应为阆风悬城创建新 pending"
            );
        }
        println!("[DEDUP] 去重验证通过：未为阆风悬城创建新 pending");
    }

    /// 验证 info.jx3dat 缺失 name 字段时，scan_raid_drops 仍能正确识别糯闪账号
    ///
    /// 复现条件：糯闪账号（uid=342273571708094124）的 info.jx3dat 缺失 name 字段，
    /// 修复前 resolve_db_role_identity 返回 None 导致整个账号被跳过。
    ///
    /// 验证点：
    /// 1. resolve_db_role_identity 对糯闪账号返回 Some，role_name="糯闪"
    /// 2. scan_jcl_files 能扫描到 7-25 的 25 英雄阆风 JCL
    /// 3. cluster_raid_instances 能聚类出 25 人英雄阆风悬城实例
    ///
    /// 注意：此测试不写入 records 表，仅验证扫描流程到聚类阶段
    #[test]
    #[ignore]
    fn test_scan_nuoshan_fallback_identity() {
        let game_dir = PathBuf::from(r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd");
        let account_dir = game_dir
            .join("interface")
            .join("my#data")
            .join("342273571708094124@zhcn_hd");

        assert!(
            account_dir.exists(),
            "账号目录不存在: {}",
            account_dir.display()
        );

        // 1. 验证 resolve_db_role_identity 能识别糯闪（修复前返回 None）
        let conn = db::init_db().expect("初始化数据库失败");
        let identity = match resolve_db_role_identity(&conn, &account_dir, &game_dir)
            .expect("resolve_db_role_identity 失败")
        {
            RoleIdentityLookup::Matched(identity) => identity,
            RoleIdentityLookup::Unparsed => {
                panic!("糯闪账号 info.jx3dat 应可解析（修复前会被跳过）")
            }
            RoleIdentityLookup::Unregistered(info) => panic!(
                "糯闪账号应能被识别（修复前会被跳过），实际未登记: name={}, server={}, 库中登记区服={:?}",
                info.role_name, info.server, info.stored_servers
            ),
        };

        assert_eq!(identity.role_name, "糯闪", "role_name 应为 '糯闪'");
        assert_eq!(identity.server, "梦江南", "server 应为 '梦江南'");
        assert_eq!(identity.region, "电信区", "region 应为 '电信区'");
        println!(
            "[NUOSHAN] 角色身份: role_id={}, account_id={}, name={}",
            identity.role_id, identity.account_id, identity.role_name
        );

        // 2. 扫描 JCL 文件（CD 窗口：7-21 07:00 ~ 7-28 07:00，覆盖 7-25 副本）
        //    用 process_start_ms=0 表示不做进程时间过滤，仅用 CD 窗口过滤
        let cd_start = chrono::NaiveDate::from_ymd_opt(2026, 7, 20)
            .unwrap()
            .and_hms_opt(7, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis();
        let cd_end = chrono::NaiveDate::from_ymd_opt(2026, 7, 27)
            .unwrap()
            .and_hms_opt(7, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis();

        let jcl_files = scan_jcl_files(&account_dir, 0, cd_start, cd_end).expect("扫描 JCL 失败");
        println!("[NUOSHAN] CD 窗口内 JCL 文件数: {}", jcl_files.len());
        for jcl in &jcl_files {
            println!("  JCL: {} | boss={}", jcl.file_name, jcl.boss_name);
        }

        // 应扫描到 7-25 的 25 英雄阆风 JCL（9 个：笑妆娘、唐醉、墨家机侍、柳公子×2、狼牙士兵、阿史那承庆、唐怀仁、须罗巨傀）
        assert!(!jcl_files.is_empty(), "应扫描到糯闪的 JCL 文件");
        let has_langfeng = jcl_files
            .iter()
            .any(|j| j.raid_display_name == "25人英雄阆风悬城");
        assert!(has_langfeng, "应包含 25人英雄阆风悬城 JCL");

        // 3. 加载副本配置并分析 JCL
        let raids = load_raids_with_bosses(&conn).expect("加载副本配置失败");
        let combat_logs_dir = account_dir.join("userdata").join("combat_logs");
        let mut jcl_analyses: HashMap<String, JclAnalysis> = HashMap::new();
        for jcl in &jcl_files {
            let raid_entry = match match_raid_name(&jcl.raid_display_name, &raids) {
                Some(entry) => entry,
                None => continue,
            };
            let raid_bosses = &raid_entry.bosses;
            let jcl_path = combat_logs_dir.join(&jcl.file_name);
            let mut analysis =
                analyze_jcl_cached(&conn, &jcl_path, &jcl.boss_name, jcl.boss_id, raid_bosses)
                    .unwrap_or(JclAnalysis {
                        boss_name: None,
                        fight_start_ms: 0,
                        fight_end_ms: 0,
                        is_kill: false,
                    });
            if is_valid_boss(&jcl.boss_name, raid_bosses) {
                analysis.boss_name = Some(jcl.boss_name.clone());
            }
            jcl_analyses.insert(jcl.file_name.clone(), analysis);
        }

        // 4. 聚类
        let instances = cluster_raid_instances("342273571708094124", jcl_files, &jcl_analyses, &[]);
        println!("[NUOSHAN] 副本实例数: {}", instances.len());
        for (i, inst) in instances.iter().enumerate() {
            println!(
                "=== 实例 #{}: {} | BOSS击杀={} | JCL数={} ===",
                i + 1,
                inst.raid_display_name,
                inst.boss_kill_count,
                inst.jcl_files.len()
            );
        }

        // 应聚类出 25 人英雄阆风悬城实例
        let langfeng = instances
            .iter()
            .find(|i| i.raid_display_name == "25人英雄阆风悬城")
            .expect("应聚类出 25人英雄阆风悬城");

        // 25 英雄阆风应有 5 个 BOSS 击杀（笑妆娘、唐醉、柳公子、阿史那承庆、唐怀仁）
        assert!(
            langfeng.boss_kill_count >= 5,
            "25英雄阆风击杀数应 >= 5，实际: {}",
            langfeng.boss_kill_count
        );
        println!(
            "[NUOSHAN] 验证通过：糯闪账号被正确识别，25英雄阆风 {} 个 BOSS 击杀",
            langfeng.boss_kill_count
        );

        // 5. 从 chatlog 提取掉落和金币（仿照 dry_run 测试）
        let chatlog_files = find_chatlog_files(&account_dir).expect("查找 chatlog 失败");
        println!("[NUOSHAN] chatlog 文件数: {}", chatlog_files.len());

        // chatlog 窗口：首个金币时间 ~ last_jcl_time + 2h
        // 注意：修复后副本已结束时用 last_jcl_time + 2h 而非 SystemTime::now()
        let chatlog_start = langfeng.first_gold_time;
        let chatlog_end = langfeng.last_jcl_time + 2 * 60 * 60 * 1000;

        // 时间戳格式化（用 NaiveDateTime，避免引入 TimeZone trait）
        let fmt_ts = |ms: i64| {
            #[allow(deprecated)]
            chrono::NaiveDateTime::from_timestamp_millis(ms)
                .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
                .unwrap_or_else(|| format!("ts={}", ms))
        };
        println!(
            "[NUOSHAN] chatlog 窗口: {} ~ {}",
            fmt_ts(chatlog_start),
            fmt_ts(chatlog_end)
        );

        let mut drops: Vec<String> = Vec::new();
        let mut base_salary: Option<i64> = None;
        let mut other_income: i64 = 0;
        let mut total_expense: i64 = 0;
        for chatlog_path in &chatlog_files {
            if let Ok((chatlog_drops, salary, income, expense, _, _, _, _)) =
                extract_drops_from_chatlog(chatlog_path, chatlog_start, chatlog_end, "糯闪")
            {
                for drop in chatlog_drops {
                    if !drops.contains(&drop) {
                        drops.push(drop);
                    }
                }
                if salary.is_some() {
                    base_salary = salary;
                }
                other_income += income;
                total_expense += expense;
            }
        }
        let total_gold = base_salary.unwrap_or(other_income);

        println!("\n[NUOSHAN] === 25 英雄阆风收入统计 ===");
        println!("  掉落物数量: {}", drops.len());
        println!("  掉落物列表: {:?}", drops);
        println!("  底薪: {:?}", base_salary);
        println!("  其他收入合计: {} 金", other_income);
        println!("  支出合计: {} 金", total_expense);
        println!("  最终收入: {} 金", total_gold);
        println!("  副本开始: {}", fmt_ts(langfeng.first_gold_time));
        println!("  最后 JCL: {}", fmt_ts(langfeng.last_jcl_time));
    }

    /// 验证 is_valid_boss 在 raid_bosses 为空时返回 true（不过滤）
    /// 这是无 BOSS 配置副本能正常扫描的核心前提
    #[test]
    fn test_is_valid_boss_empty_config() {
        let empty_bosses: Vec<(String, String)> = vec![];
        assert!(is_valid_boss("任意BOSS名", &empty_bosses));
        assert!(is_valid_boss("", &empty_bosses));
        assert!(is_valid_boss("史朝义", &empty_bosses));
    }

    /// 验证 is_valid_boss 在 raid_bosses 非空时仍按精确/模糊匹配
    #[test]
    fn test_is_valid_boss_non_empty_config() {
        let bosses = vec![
            ("1".to_string(), "笑妆娘".to_string()),
            ("2".to_string(), "唐醉".to_string()),
        ];
        assert!(is_valid_boss("笑妆娘", &bosses));
        assert!(is_valid_boss("笑妆娘·幻影", &bosses)); // 模糊匹配
        assert!(!is_valid_boss("未知BOSS", &bosses));
    }

    /// 验证无 BOSS 配置的副本能正常聚类产出实例
    /// 模拟场景：副本"西津渡"未配置 raid_bosses，JCL 的 is_kill=true 且 boss_name=文件名
    #[test]
    fn test_cluster_raid_instances_unconfigured_raid() {
        let jcl_files = vec![
            JclFileInfo {
                file_name: "2026-07-10-20-00-00-25人普通西津渡(800)-史朝义(140000).jcl".to_string(),
                timestamp: 1752168000000,
                raid_display_name: "25人普通西津渡".to_string(),
                raid_id: 800,
                boss_name: "史朝义".to_string(),
                boss_id: 140000,
            },
            JclFileInfo {
                file_name: "2026-07-10-20-15-00-25人普通西津渡(800)-慕容野(140001).jcl".to_string(),
                timestamp: 1752168900000,
                raid_display_name: "25人普通西津渡".to_string(),
                raid_id: 800,
                boss_name: "慕容野".to_string(),
                boss_id: 140001,
            },
        ];

        // 模拟 analyze_jcl 路径 A 的返回值：
        // raid_bosses 为空 → file_boss_in_config=true → boss_name=文件名，is_kill=true
        let mut jcl_analyses: HashMap<String, JclAnalysis> = HashMap::new();
        jcl_analyses.insert(
            "2026-07-10-20-00-00-25人普通西津渡(800)-史朝义(140000).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("史朝义".to_string()),
                fight_start_ms: 1752168000000,
                fight_end_ms: 1752168060000,
                is_kill: true,
            },
        );
        jcl_analyses.insert(
            "2026-07-10-20-15-00-25人普通西津渡(800)-慕容野(140001).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("慕容野".to_string()),
                fight_start_ms: 1752168900000,
                fight_end_ms: 1752168960000,
                is_kill: true,
            },
        );

        let instances = cluster_raid_instances("test_account", jcl_files, &jcl_analyses, &[]);

        // 核心断言：无配置副本也能产出实例（修复前 build_raid_instance 返回 None → 0 个实例）
        assert_eq!(instances.len(), 1, "无 BOSS 配置的副本应产出 1 个实例");
        assert_eq!(instances[0].boss_kill_count, 2, "应识别 2 个 BOSS 击杀");
        assert!(
            instances[0].jcl_boss_names.contains(&"史朝义".to_string()),
            "应包含史朝义"
        );
        assert!(
            instances[0].jcl_boss_names.contains(&"慕容野".to_string()),
            "应包含慕容野"
        );
        assert_eq!(
            instances[0].raid_display_name, "25人普通西津渡",
            "副本名应正确"
        );
    }

    /// 验证无 BOSS 配置的副本在拉托时（is_kill=false）不产出实例
    /// 修复后仍应保持保守判定：无击杀信号 = 灭团 = 不生成记录
    #[test]
    fn test_cluster_raid_instances_unconfigured_all_wipes() {
        let jcl_files = vec![JclFileInfo {
            file_name: "2026-07-10-20-00-00-25人普通西津渡(800)-史朝义(140000).jcl".to_string(),
            timestamp: 1752168000000,
            raid_display_name: "25人普通西津渡".to_string(),
            raid_id: 800,
            boss_name: "史朝义".to_string(),
            boss_id: 140000,
        }];

        // is_kill=false（拉托），boss_name=文件名（路径 A 返回）
        let mut jcl_analyses: HashMap<String, JclAnalysis> = HashMap::new();
        jcl_analyses.insert(
            "2026-07-10-20-00-00-25人普通西津渡(800)-史朝义(140000).jcl".to_string(),
            JclAnalysis {
                boss_name: Some("史朝义".to_string()),
                fight_start_ms: 1752168000000,
                fight_end_ms: 1752168060000,
                is_kill: false,
            },
        );

        let instances = cluster_raid_instances("test_account", jcl_files, &jcl_analyses, &[]);

        // 灭团时不产出实例（保守判定，与有配置副本行为一致）
        assert_eq!(instances.len(), 0, "无 BOSS 配置副本全灭团时不应产出实例");
    }

    /// 真实数据扫描：扫描本月（2026-07-01 ~ 2026-08-01）所有账号副本记录
    ///
    /// 用途：手动触发本月扫描，会写入 D:\Tools\Jx3RaidManager 数据库的 pending 记录
    /// 运行方式：
    ///   cargo test --package jx3-raid-manager --lib test_scan_this_month_real_data -- --ignored --nocapture
    ///
    /// 注意：此测试依赖 D:\Tools\Jx3RaidManager 下的应用数据库（通过 data-dir.json 配置）。
    /// 完成后请在应用内查看 PendingRecordsPanel 的待确认记录。
    #[test]
    #[ignore]
    fn test_scan_this_month_real_data() {
        use chrono::TimeZone;

        // 本月时间范围（北京时间）：
        //   start = 2026-07-01 00:00:00 +08:00
        //   end   = 2026-08-01 00:00:00 +08:00
        let start_ms = chrono::Local
            .from_local_datetime(
                &chrono::NaiveDate::from_ymd_opt(2026, 7, 1)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap(),
            )
            .unwrap()
            .timestamp_millis();
        let end_ms = chrono::Local
            .from_local_datetime(
                &chrono::NaiveDate::from_ymd_opt(2026, 8, 1)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap(),
            )
            .unwrap()
            .timestamp_millis();

        println!(
            "[本月扫描] 时间范围 (ms): start={}, end={}",
            start_ms, end_ms
        );
        println!(
            "[本月扫描] 本地起始: {}",
            chrono::Local.timestamp_millis_opt(start_ms).unwrap()
        );
        println!(
            "[本月扫描] 本地结束: {}",
            chrono::Local.timestamp_millis_opt(end_ms).unwrap()
        );

        // 初始化数据库（基于 data-dir.json 配置，应使用 D:\Tools\Jx3RaidManager）
        let _conn = crate::db::init_db().expect("初始化数据库失败");
        println!("[本月扫描] 数据库初始化完成");

        // 创建多线程 runtime 调用 async 函数
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("创建 tokio runtime 失败");

        let results = rt
            .block_on(async { scan_raids_in_range(start_ms, end_ms, 0).await })
            .expect("scan_raids_in_range 调用失败");

        println!("[本月扫描] 扫描完成，账号数: {}", results.len());
        let total_scanned: usize = results.iter().map(|r| r.instance_count.unwrap_or(0)).sum();
        let failed_count = results.iter().filter(|r| !r.success).count();
        println!("[本月扫描] 处理副本实例总数: {}", total_scanned);
        println!("[本月扫描] 失败账号数: {}", failed_count);

        for r in &results {
            if r.success {
                println!(
                    "  账号 {} -> 成功, 实例数 = {}",
                    r.account_id,
                    r.instance_count.unwrap_or(0)
                );
            } else {
                println!(
                    "  账号 {} -> 失败, 原因 = {}",
                    r.account_id,
                    r.error.as_deref().unwrap_or("未知")
                );
            }
        }

        assert!(
            results.iter().any(|r| r.success),
            "应至少有一个账号扫描成功"
        );
    }

    /// 验证扫描后 records 表的掉落数量是否合理
    ///
    /// 运行：cargo test --bin jx3-raid-manager test_verify_drops_count -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_verify_drops_count() {
        let conn = crate::db::init_db().expect("初始化数据库失败");

        let mut stmt = conn
            .prepare(
                "SELECT data,
                        datetime(record_date/1000, 'unixepoch', '+08 hours') as start,
                        drops, status
                 FROM records
                 WHERE source='auto_scan'
                 ORDER BY record_date DESC
                 LIMIT 30",
            )
            .expect("prepare 失败");

        let rows: Vec<(String, String, String, String)> = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .expect("query_map 失败")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect 失败");

        println!("[验证] 共 {} 条自动扫描记录\n", rows.len());
        for (data_json, start, drops_json, status) in &rows {
            let data: serde_json::Value = serde_json::from_str(data_json).unwrap_or_default();
            let raid = data.get("raidName").and_then(|v| v.as_str()).unwrap_or("");
            let role = data.get("roleName").and_then(|v| v.as_str()).unwrap_or("");
            let gold = data.get("goldIncome").and_then(|v| v.as_i64()).unwrap_or(0);
            let expense = data
                .get("goldExpense")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let purchased: Vec<String> = data
                .get("purchasedItems")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let drops: Vec<String> = serde_json::from_str(drops_json).unwrap_or_default();
            println!(
                "{} | {} | {} | 收入={}金 支出={}金 | drops={}件 purchased={}件 | {}",
                raid,
                role,
                start,
                gold,
                expense,
                drops.len(),
                purchased.len(),
                status
            );
            if !drops.is_empty() && drops.len() <= 30 {
                println!("  drops: {}", drops.join(", "));
            }
            if !purchased.is_empty() {
                println!("  purchased: {}", purchased.join(", "));
            }
        }
    }

    /// 重新扫描 7-12 风闪的副本，触发 pending 记录覆盖更新
    ///
    /// 用途：笑妆娘 JCL 缓存已修复（is_kill=true），需重新扫描覆盖旧的 pending 记录，
    /// 让 bossNames 字段包含笑妆娘。
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_rescan_fengshan_712 -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_rescan_fengshan_712() {
        use chrono::TimeZone;

        // 时间范围：2026-07-12 00:00 ~ 2026-07-13 00:00 (北京时间)
        let start_ms = chrono::Local
            .from_local_datetime(
                &chrono::NaiveDate::from_ymd_opt(2026, 7, 12)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap(),
            )
            .unwrap()
            .timestamp_millis();
        let end_ms = chrono::Local
            .from_local_datetime(
                &chrono::NaiveDate::from_ymd_opt(2026, 7, 13)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap(),
            )
            .unwrap()
            .timestamp_millis();

        println!("[7-12 重扫] 时间范围: {} ~ {}", start_ms, end_ms);

        let _conn = crate::db::init_db().expect("初始化数据库失败");
        println!("[7-12 重扫] 数据库初始化完成");

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("创建 tokio runtime 失败");

        let results = rt
            .block_on(async { scan_raids_in_range(start_ms, end_ms, 0).await })
            .expect("scan_raids_in_range 调用失败");

        println!("\n[7-12 重扫] 扫描完成，账号数: {}", results.len());
        let total_scanned: usize = results.iter().map(|r| r.instance_count.unwrap_or(0)).sum();
        println!("[7-12 重扫] 处理副本实例总数: {}", total_scanned);

        for r in &results {
            if r.success {
                println!(
                    "  账号 {} -> 成功, 实例数 = {}",
                    r.account_id,
                    r.instance_count.unwrap_or(0)
                );
            } else {
                println!(
                    "  账号 {} -> 失败, 原因 = {}",
                    r.account_id,
                    r.error.as_deref().unwrap_or("未知")
                );
            }
        }

        // 验证：重新读取风闪 7-12 pending 记录，确认 bossNames 包含笑妆娘
        let conn = crate::db::init_db().expect("再次初始化数据库失败");
        let data: String = conn
            .query_row(
                "SELECT data FROM records
                 WHERE role_id = '293f3c1f-9a2e-44c8-8911-f541074b0c7e'
                   AND source = 'auto_scan'
                   AND status = 'pending'
                   AND record_date >= ?1 AND record_date < ?2",
                sql_params![start_ms, end_ms],
                |r| r.get::<_, String>(0),
            )
            .expect("应找到风闪 7-12 pending 记录");

        let data_val: serde_json::Value = serde_json::from_str(&data).expect("解析 data JSON 失败");
        let boss_names = data_val["bossNames"]
            .as_array()
            .expect("bossNames 应为数组");
        println!("\n[验证] 重扫后 bossNames = {:?}", boss_names);

        let has_xiaozhuangniang = boss_names.iter().any(|v| v.as_str() == Some("笑妆娘"));
        assert!(
            has_xiaozhuangniang,
            "重扫后 bossNames 应包含笑妆娘，实际: {:?}",
            boss_names
        );
        println!("[验证] ✓ bossNames 已包含笑妆娘");
    }

    /// 读取风闪 7-12 pending 记录的 bossNames 字段
    ///
    /// 用途：诊断为什么该 pending 记录没有笑妆娘 BOSS
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_read_fengshan_712_pending -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_read_fengshan_712_pending() {
        let conn = crate::db::init_db().expect("初始化数据库失败");

        // 先打印所有 pending 记录，确认数据库状态
        println!("=== 所有 pending 记录 ===");
        let mut stmt = conn
            .prepare(
                "SELECT id, role_id, record_date, raid_name FROM records
                 WHERE source='auto_scan' AND status='pending' ORDER BY record_date DESC",
            )
            .expect("prepare 失败");
        let pending_rows: Vec<(String, String, i64, String)> = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .expect("query_map 失败")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect 失败");
        for r in &pending_rows {
            let dt = chrono::DateTime::<chrono::Local>::from(
                std::time::UNIX_EPOCH + std::time::Duration::from_millis(r.2 as u64),
            );
            println!("  id={} role={} raid={} date={}", r.0, r.1, r.3, dt);
        }
        println!("pending 记录总数: {}", pending_rows.len());

        // 找风闪 7-12 14:52:51 那条（role_id=293f3c1f-9a2e-44c8-8911-f541074b0c7e）
        let target = pending_rows
            .iter()
            .find(|r| r.1 == "293f3c1f-9a2e-44c8-8911-f541074b0c7e")
            .expect("应能找到风闪 7-12 pending 记录");

        let data: String = conn
            .query_row(
                "SELECT data FROM records WHERE id=?1",
                sql_params![&target.0],
                |r| r.get::<_, String>(0),
            )
            .expect("读取 data 失败");

        println!("\n=== Target Pending Record ===");
        println!("id: {}", target.0);
        println!("role_id: {}", target.1);
        println!("record_date: {}", target.2);
        println!("raid_name: {}", target.3);
        let dt = chrono::DateTime::<chrono::Local>::from(
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(target.2 as u64),
        );
        println!("record_date_local: {}", dt);

        let data_val: serde_json::Value = serde_json::from_str(&data).expect("解析 data JSON 失败");
        println!("\n=== data pretty ===");
        println!("{}", serde_json::to_string_pretty(&data_val).unwrap());

        if let Some(boss_names) = data_val.get("bossNames") {
            println!("\n=== bossNames ===");
            println!("{}", serde_json::to_string_pretty(boss_names).unwrap());
        } else {
            println!("\n[bossNames 字段不存在]");
        }

        if let Some(jcl_files) = data_val.get("jclFiles") {
            println!("\n=== jclFiles ===");
            println!("{}", serde_json::to_string_pretty(jcl_files).unwrap());
        }

        if let Some(drops) = data_val.get("drops") {
            println!("\n=== drops ===");
            println!("{}", serde_json::to_string_pretty(drops).unwrap());
        }
    }

    /// 批量清空 JCL 缓存表（一次性维护操作）
    ///
    /// 用途：当 analyze_jcl 逻辑修复后，旧版缓存可能残留错误的 is_kill 判定，
    /// 调用此测试一次性清空所有缓存，下次扫描时所有 JCL 文件会重新解析。
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_clear_all_jcl_cache -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_clear_all_jcl_cache() {
        let conn = crate::db::init_db().expect("初始化数据库失败");

        // 先统计当前缓存状态
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM jcl_cache", [], |r| r.get::<_, i64>(0))
            .expect("查询总数失败");
        let is_kill_zero: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jcl_cache WHERE is_kill = 0",
                [],
                |r| r.get::<_, i64>(0),
            )
            .expect("查询 is_kill=0 失败");
        println!(
            "[清缓存] 当前 jcl_cache: 总计 {} 条, is_kill=0 共 {} 条",
            total, is_kill_zero
        );

        // 调用 clear_jcl_cache 函数（与 Tauri 命令共用同一实现）
        let deleted = super::clear_jcl_cache().expect("清空 JCL 缓存失败");
        println!("[清缓存] 已删除 {} 条缓存", deleted);

        // 验证
        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM jcl_cache", [], |r| r.get::<_, i64>(0))
            .expect("查询剩余总数失败");
        println!("[清缓存] 剩余 {} 条", remaining);
        assert_eq!(remaining, 0, "清空后 jcl_cache 应为空");
        println!("[清缓存] ✓ 已清空所有 JCL 缓存，下次扫描会重新解析");
    }

    /// 验证 jcl_cache 表清理后再扫描的状态
    ///
    /// 用途：执行 test_clear_all_jcl_cache + test_scan_this_month_real_data 后，
    /// 检查重新解析后的 jcl_cache 状态，确认 is_kill=0 的记录都是真正的灭团。
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_verify_jcl_cache_after_clear -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_verify_jcl_cache_after_clear() {
        let conn = crate::db::init_db().expect("初始化数据库失败");

        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM jcl_cache", [], |r| r.get::<_, i64>(0))
            .expect("查询总数失败");
        let is_kill_zero: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jcl_cache WHERE is_kill = 0",
                [],
                |r| r.get::<_, i64>(0),
            )
            .expect("查询 is_kill=0 失败");
        let is_kill_one: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jcl_cache WHERE is_kill = 1",
                [],
                |r| r.get::<_, i64>(0),
            )
            .expect("查询 is_kill=1 失败");
        println!(
            "[验证] 重新解析后 jcl_cache: 总计 {} 条, is_kill=1 共 {} 条, is_kill=0 共 {} 条",
            total, is_kill_one, is_kill_zero
        );

        // 列出 is_kill=0 的 BOSS 分布（应都是真正灭团）
        let mut stmt = conn
            .prepare(
                "SELECT boss_name, COUNT(*) as cnt FROM jcl_cache
                 WHERE is_kill = 0 AND boss_name IS NOT NULL
                 GROUP BY boss_name ORDER BY cnt DESC",
            )
            .expect("prepare 失败");
        let boss_counts: Vec<(String, i64)> = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .expect("query_map 失败")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect 失败");
        println!("\n[验证] is_kill=0 的 BOSS 分布（应为真正灭团）:");
        for (boss, cnt) in &boss_counts {
            println!("  {} - {} 条", boss, cnt);
        }
    }

    /// 诊断风闪 7-12 14:52:51 笑妆娘 JCL 的击杀判定信号
    ///
    /// 用途：测试 analyze_jcl 各信号状态，看为什么 is_kill=false
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_analyze_fengshan_xiaozhuangniang_jcl -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_analyze_fengshan_xiaozhuangniang_jcl() {
        use std::path::PathBuf;
        let conn = crate::db::init_db().expect("初始化数据库失败");

        // 笑妆娘 JCL 路径
        let jcl_path = PathBuf::from(
            r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd\interface\my#data\432345564258532896@zhcn_hd\userdata\combat_logs\2026-07-12-14-52-51-25人普通阆风悬城(794)-笑妆娘(137088).jcl",
        );
        assert!(jcl_path.exists(), "JCL 文件不存在: {}", jcl_path.display());

        // 加载 raids 配置
        let raids = load_raids_with_bosses(&conn).expect("加载副本配置失败");
        let raid_entry = raids
            .iter()
            .find(|r| r.raid_id == "25人普通阆风悬城")
            .expect("应找到 25人普通阆风悬城 配置");
        let raid_bosses: Vec<(String, String)> = raid_entry.bosses.clone();
        println!("raid_bosses={:?}", raid_bosses);

        // 笑妆娘 template_id=137088（从 JCL 文件名提取）
        let boss_template_id: i64 = 137088;

        // 删除笑妆娘 JCL 的缓存（强制重新解析）
        let path_str = jcl_path.to_string_lossy().to_string();
        conn.execute(
            "DELETE FROM jcl_cache WHERE file_path = ?1",
            sql_params![&path_str],
        )
        .expect("删除缓存失败");
        println!("[诊断] 已删除笑妆娘 JCL 缓存，准备重新解析");

        // 调用 analyze_jcl_cached 重新解析（会触发 log::info! 诊断日志）
        let analysis =
            analyze_jcl_cached(&conn, &jcl_path, "笑妆娘", boss_template_id, &raid_bosses)
                .expect("分析 JCL 失败");

        println!("\n=== 笑妆娘 JCL 分析结果 ===");
        println!("boss_name: {:?}", analysis.boss_name);
        println!("fight_start_ms: {}", analysis.fight_start_ms);
        println!("fight_end_ms: {}", analysis.fight_end_ms);
        println!("is_kill: {}", analysis.is_kill);

        // 同时打印相邻 JCL 的分析结果作为对比
        // (jcl_file_name, boss_name, template_id)
        let adjacent_jcls: [(&str, &str, i64); 3] = [
            (
                "2026-07-12-14-58-39-25人普通阆风悬城(794)-唐醉(137005).jcl",
                "唐醉",
                137005,
            ),
            (
                "2026-07-12-15-08-29-25人普通阆风悬城(794)-柳公子(137019).jcl",
                "柳公子",
                137019,
            ),
            (
                "2026-07-12-15-15-43-25人普通阆风悬城(794)-阿史那承庆(137017).jcl",
                "阿史那承庆",
                137017,
            ),
        ];
        for (jcl_name, boss_name, template_id) in &adjacent_jcls {
            let p = jcl_path.parent().unwrap().join(jcl_name);
            if !p.exists() {
                println!("[对比] JCL 不存在: {}", p.display());
                continue;
            }
            let p_str = p.to_string_lossy().to_string();
            conn.execute(
                "DELETE FROM jcl_cache WHERE file_path = ?1",
                sql_params![&p_str],
            )
            .expect("删除缓存失败");
            let a = analyze_jcl_cached(&conn, &p, boss_name, *template_id, &raid_bosses)
                .expect("分析失败");
            println!(
                "\n[对比] {} → boss={:?} is_kill={} start={} end={}",
                jcl_name, a.boss_name, a.is_kill, a.fight_start_ms, a.fight_end_ms
            );
        }
    }

    /// 诊断：列出本月所有账号目录下的 JCL 文件，对比 records 表，定位哪些 JCL 被漏扫
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_list_month_jcl_files -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_list_month_jcl_files() {
        use chrono::TimeZone;
        let conn = crate::db::init_db().expect("初始化数据库失败");

        // 本月时间范围
        let start_ms = chrono::Local
            .from_local_datetime(
                &chrono::NaiveDate::from_ymd_opt(2026, 7, 1)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap(),
            )
            .unwrap()
            .timestamp_millis();
        let end_ms = chrono::Local
            .from_local_datetime(
                &chrono::NaiveDate::from_ymd_opt(2026, 8, 1)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap(),
            )
            .unwrap()
            .timestamp_millis();

        // 加载 raids 配置
        let raids = load_raids_with_bosses(&conn).expect("load_raids_with_bosses 失败");
        println!("[配置] 共 {} 个副本", raids.len());

        // 获取游戏目录
        let game_dir = crate::mingyi::drop_scanner::get_game_directory().expect("获取游戏目录失败");
        let game_path = std::path::PathBuf::from(&game_dir);
        let accounts_base = game_path.join(crate::mingyi::drop_scanner::MINGYI_ACCOUNTS_BASE_PATH);

        println!("[扫描] 账号目录: {}", accounts_base.display());

        // 遍历所有账号目录
        let account_dirs = std::fs::read_dir(&accounts_base)
            .expect("读取账号目录失败")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with("@zhcn_hd"))
            .collect::<Vec<_>>();

        println!("[扫描] 共 {} 个账号目录\n", account_dirs.len());

        let mut total_jcl = 0usize;
        let mut configured_count = 0usize;
        let mut unconfigured_count = 0usize;
        let mut unconfigured_raids: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();

        for acc_dir in account_dirs {
            let acc_name = acc_dir.file_name().to_string_lossy().to_string();
            let combat_logs_dir = acc_dir.path().join("userdata").join("combat_logs");
            if !combat_logs_dir.exists() {
                continue;
            }

            // 用 scan_jcl_files 扫描本月 JCL（不传 process_start_ms 限制）
            match crate::mingyi::drop_scanner::scan_jcl_files(
                &acc_dir.path(),
                0, // 不限制进程启动时间
                start_ms,
                end_ms,
            ) {
                Ok(jcl_files) => {
                    if jcl_files.is_empty() {
                        continue;
                    }
                    println!("[账号 {}] 本月 JCL {} 个:", acc_name, jcl_files.len());
                    for jcl in &jcl_files {
                        total_jcl += 1;
                        let dt = chrono::Local.timestamp_millis_opt(jcl.timestamp).unwrap();
                        let matched = match_raid_name(&jcl.raid_display_name, &raids);
                        let status = if matched.is_some() {
                            let bosses_count = matched.map(|m| m.bosses.len()).unwrap_or(0);
                            if bosses_count == 0 {
                                configured_count += 1;
                                "已配置(无BOSS)"
                            } else {
                                configured_count += 1;
                                "已配置(有BOSS)"
                            }
                        } else {
                            unconfigured_count += 1;
                            *unconfigured_raids
                                .entry(jcl.raid_display_name.clone())
                                .or_insert(0) += 1;
                            "未配置"
                        };
                        println!(
                            "  - {} | {} | {}",
                            dt.format("%m-%d %H:%M"),
                            jcl.raid_display_name,
                            status
                        );
                    }
                }
                Err(e) => {
                    println!("[账号 {}] 扫描失败: {}", acc_name, e);
                }
            }
        }

        println!(
            "\n[汇总] 总 JCL: {} | 已配置副本: {} | 未配置副本: {}",
            total_jcl, configured_count, unconfigured_count
        );
        println!("\n[未配置副本 JCL 分布]:");
        for (name, cnt) in unconfigured_raids
            .iter()
            .collect::<std::collections::BTreeMap<_, _>>()
        {
            println!("  - {} : {} 个 JCL", name, cnt);
        }
    }

    /// 诊断：分析指定路径 JCL 的击杀判定信号，定位无 BOSS 配置副本 is_kill=false 的原因
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_analyze_unconfigured_raid_jcl -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_analyze_unconfigured_raid_jcl() {
        use std::path::PathBuf;
        let conn = crate::db::init_db().expect("初始化数据库失败");

        // 测试 JCL：白帝江关、敖龙岛、西津渡、雷域大泽、狼牙堡·狼神殿（无 BOSS 配置）
        // 路径模式：E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd\interface\my#data\{uid}@zhcn_hd\userdata\combat_logs\*.jcl
        let combat_logs_dir = PathBuf::from(
            r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd\interface\my#data\432345564258532896@zhcn_hd\userdata\combat_logs",
        );
        assert!(
            combat_logs_dir.exists(),
            "目录不存在: {}",
            combat_logs_dir.display()
        );

        // 列出该目录下本月白帝江关、敖龙岛、西津渡、雷域大泽的 JCL 文件
        let target_keywords = ["白帝江关", "敖龙岛", "西津渡", "雷域大泽", "狼牙堡·狼神殿"];
        let mut jcl_files: Vec<String> = std::fs::read_dir(&combat_logs_dir)
            .expect("读取目录失败")
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                if name.ends_with(".jcl")
                    && name.starts_with("2026-07-")
                    && target_keywords.iter().any(|k| name.contains(k))
                {
                    Some(name)
                } else {
                    None
                }
            })
            .collect();
        jcl_files.sort();
        println!("[扫描] 找到 {} 个候选 JCL 文件", jcl_files.len());

        // 加载 raids 配置
        let raids = load_raids_with_bosses(&conn).expect("load_raids_with_bosses 失败");

        // 清空这些 JCL 的缓存，强制重新解析
        for fname in &jcl_files {
            let full_path = combat_logs_dir.join(fname);
            let path_str = full_path.to_string_lossy().to_string();
            conn.execute(
                "DELETE FROM jcl_cache WHERE file_path = ?1",
                sql_params![&path_str],
            )
            .expect("删除缓存失败");
        }
        println!("[诊断] 已清空相关 JCL 缓存\n");

        for fname in &jcl_files {
            let full_path = combat_logs_dir.join(fname);
            // 解析文件名获取 BOSS 名和 ID
            let parsed = parse_jcl_filename(fname).expect("解析文件名失败");
            // 匹配 raids
            let raid_entry = match_raid_name(&parsed.raid_display_name, &raids);
            let raid_bosses: Vec<(String, String)> =
                raid_entry.map(|e| e.bosses.clone()).unwrap_or_default();
            let in_raids = raid_entry.is_some();
            let bosses_count = raid_bosses.len();

            println!("=== JCL: {} ===", fname);
            println!(
                "  raid='{}' boss='{}'(id={}) | in_raids={} bosses_count={}",
                parsed.raid_display_name, parsed.boss_name, parsed.boss_id, in_raids, bosses_count
            );

            // 调用 analyze_jcl 分析
            let analysis = analyze_jcl(&full_path, &parsed.boss_name, parsed.boss_id, &raid_bosses)
                .expect("analyze_jcl 失败");
            println!(
                "  → is_kill={} boss_name={:?} fight_start={} fight_end={}",
                analysis.is_kill,
                analysis.boss_name,
                analysis.fight_start_ms,
                analysis.fight_end_ms
            );
            println!();
        }
    }

    /// 诊断：列出 raids 表配置 / raid_bosses 配置 / 本月扫描记录，定位"未配置 BOSS 副本被跳过"问题
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_check_unconfigured_raids -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_check_unconfigured_raids() {
        use chrono::TimeZone;
        let conn = crate::db::init_db().expect("初始化数据库失败");

        // 1. raids 表中所有副本
        let mut stmt = conn
            .prepare("SELECT id, name FROM raids ORDER BY name")
            .expect("prepare raids 失败");
        let raids: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .expect("query_map 失败")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect 失败");
        println!("[raids] 共 {} 个副本", raids.len());
        for (id, name) in &raids {
            println!("  - id='{}' name='{}'", id, name);
        }

        // 2. raid_bosses 表中配置了 BOSS 的 raid_name（去重）
        let mut stmt = conn
            .prepare("SELECT DISTINCT raid_name FROM raid_bosses ORDER BY raid_name")
            .expect("prepare raid_bosses 失败");
        let bossed: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .expect("query_map 失败")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect 失败");
        println!(
            "\n[raid_bosses] 已配置 BOSS 的副本短名共 {} 个:",
            bossed.len()
        );
        for n in &bossed {
            println!("  - {}", n);
        }

        // 3. raids 表中无 BOSS 配置的副本
        let no_boss: Vec<&(String, String)> = raids
            .iter()
            .filter(|(_, name)| !bossed.iter().any(|b| b == name))
            .collect();
        println!(
            "\n[无 BOSS 配置] raids 表中无 BOSS 配置的副本共 {} 个:",
            no_boss.len()
        );
        for (id, name) in &no_boss {
            println!("  - id='{}' name='{}'", id, name);
        }

        // 4. 本月扫描记录
        let start_ms = chrono::Local
            .from_local_datetime(
                &chrono::NaiveDate::from_ymd_opt(2026, 7, 1)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap(),
            )
            .unwrap()
            .timestamp_millis();
        let end_ms = chrono::Local
            .from_local_datetime(
                &chrono::NaiveDate::from_ymd_opt(2026, 8, 1)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap(),
            )
            .unwrap()
            .timestamp_millis();
        let mut stmt = conn
            .prepare(
                "SELECT id, account_id, raid_name, status, source, record_date,
                        json_extract(data, '$.raidName') AS data_raidName,
                        json_extract(data, '$.roleName') AS data_roleName,
                        json_extract(data, '$.bossKillCount') AS bossKillCount,
                        json_extract(data, '$.bossNames') AS bossNames
                 FROM records
                 WHERE record_date >= ?1 AND record_date < ?2
                 ORDER BY record_date",
            )
            .expect("prepare records 失败");
        #[allow(clippy::type_complexity)]
        let rows: Vec<(
            String,
            String,
            String,
            String,
            String,
            i64,
            String,
            String,
            Option<i64>,
            String,
        )> = stmt
            .query_map(sql_params![start_ms, end_ms], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, Option<i64>>(8)?,
                    r.get::<_, String>(9)?,
                ))
            })
            .expect("query_map 失败")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect 失败");
        println!("\n[本月 records] 共 {} 条记录:", rows.len());
        for (id, acc, raid_name, status, source, ts, drn, role, bkc, bns) in &rows {
            let dt = chrono::Local.timestamp_millis_opt(*ts).unwrap();
            println!(
                "  - {} | acc={} | raid='{}' dataRaid='{}' role='{}' | status={} source={} | killCount={} bossNames={} | {}",
                dt.format("%m-%d %H:%M"),
                &acc[..acc.len().min(8)],
                raid_name,
                drn,
                role,
                status,
                source,
                bkc.unwrap_or(0),
                bns,
                &id[..id.len().min(8)]
            );
        }

        // 5. 加载 load_raids_with_bosses 的实际结果
        let entries = load_raids_with_bosses(&conn).expect("load_raids_with_bosses 失败");
        let no_boss_entries: Vec<&RaidEntry> =
            entries.iter().filter(|e| e.bosses.is_empty()).collect();
        println!(
            "\n[load_raids_with_bosses] 共 {} 个 RaidEntry，其中无 BOSS 配置 {} 个:",
            entries.len(),
            no_boss_entries.len()
        );
        for e in &no_boss_entries {
            println!("  - raid_id='{}' name='{}'", e.raid_id, e.name);
        }
    }

    /// 验证须罗巨傀 JCL（路径 B：文件名 BOSS 不在配置中，真实 BOSS 为唐怀仁）的击杀判定。
    ///
    /// 场景：唐怀仁在 +97s 中途离场（阶段转换，state=0 存活），+394s 才真正死亡（state=192），
    ///       +441s 击杀后离场。修复前用 +97s 中途离场误判为击杀信号，修复后要求
    ///       LEAVE_SCENE 发生在 state=192 死亡之后，并以 state=192 作为直接死亡信号。
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_analyze_xuluojuwei_tanghuairen -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_analyze_xuluojuwei_tanghuairen() {
        use std::path::PathBuf;
        let conn = crate::db::init_db().expect("初始化数据库失败");

        let jcl_path = PathBuf::from(
            r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd\Interface\MY#DATA\432345564255147961@zhcn_hd\userdata\combat_logs\2026-07-29-21-52-04-25人英雄阆风悬城(795)-须罗巨傀(137175).jcl",
        );
        assert!(jcl_path.exists(), "JCL 文件不存在: {}", jcl_path.display());

        // 加载 raids 配置
        let raids = load_raids_with_bosses(&conn).expect("加载副本配置失败");
        let raid_entry = raids
            .iter()
            .find(|r| r.raid_id == "25人英雄阆风悬城")
            .expect("应找到 25人英雄阆风悬城 配置");
        let raid_bosses: Vec<(String, String)> = raid_entry.bosses.clone();
        println!("raid_bosses={:?}", raid_bosses);

        // 须罗巨傀 template_id=137175（从 JCL 文件名提取）
        let boss_template_id: i64 = 137175;

        // 删除 JCL 缓存（强制重新解析）
        let path_str = jcl_path.to_string_lossy().to_string();
        conn.execute(
            "DELETE FROM jcl_cache WHERE file_path = ?1",
            sql_params![&path_str],
        )
        .expect("删除缓存失败");

        let analysis =
            analyze_jcl_cached(&conn, &jcl_path, "须罗巨傀", boss_template_id, &raid_bosses)
                .expect("分析 JCL 失败");

        println!("\n=== 须罗巨傀 JCL 分析结果 ===");
        println!("boss_name: {:?}", analysis.boss_name);
        println!("fight_start_ms: {}", analysis.fight_start_ms);
        println!("fight_end_ms: {}", analysis.fight_end_ms);
        println!("is_kill: {}", analysis.is_kill);

        // 须罗巨傀不在 raid_bosses 配置中，应通过路径 B 识别真实 BOSS 为唐怀仁
        assert_eq!(
            analysis.boss_name.as_deref(),
            Some("唐怀仁"),
            "应识别真实 BOSS 为唐怀仁"
        );
        // 唐怀仁在 +394s state=192 死亡且未重生，应判定为击杀
        assert!(
            analysis.is_kill,
            "唐怀仁被击杀（state=192 且未重生），is_kill 应为 true"
        );
    }

    /// 回归测试：糯闪 8/1 阆风悬城唐怀仁多 JCL 场景。
    ///
    /// 场景：4 个唐怀仁 JCL（唐怀仁/须罗巨傀 交替），前 3 个为拉脱，
    /// 唐怀仁在战斗中途阶段转换 LEAVE_SCENE（state=0 存活），无 state=192 死亡信号。
    /// 修复前：无 state=192 时 LEAVE_SCENE 被当作击杀信号，拉脱 JCL 误判为 is_kill=true。
    /// 修复后：无 state=192 时 LEAVE_SCENE 不作为击杀信号（不依赖时间阈值），
    ///        击杀判定由 state=192 / bFight=false / HP=0 等本质信号承担。
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_nuoshan_0801_tanghuairen_wipes -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_nuoshan_0801_tanghuairen_wipes() {
        use std::path::PathBuf;
        let conn = crate::db::init_db().expect("初始化数据库失败");

        let base = r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd\Interface\MY#DATA\342273571708094124@zhcn_hd\userdata\combat_logs";

        // (文件名, 文件名BOSS, template_id, 期望is_kill)
        let jcls: Vec<(&str, &str, i64, bool)> = vec![
            // 22:45 唐怀仁 — 12s 拉脱（战斗过短）
            (
                "2026-08-01-22-45-34-25人英雄阆风悬城(795)-唐怀仁(137163).jcl",
                "唐怀仁",
                137163,
                false,
            ),
            // 22:47 须罗巨傀（唐怀仁）— 371s 拉脱，+97s 中途离场
            (
                "2026-08-01-22-47-44-25人英雄阆风悬城(795)-须罗巨傀(137175).jcl",
                "须罗巨傀",
                137175,
                false,
            ),
            // 22:56 唐怀仁 — 270s 拉脱，+95s 中途离场
            (
                "2026-08-01-22-56-36-25人英雄阆风悬城(795)-唐怀仁(137163).jcl",
                "唐怀仁",
                137163,
                false,
            ),
            // 23:07 须罗巨傀（唐怀仁）— 481s 击杀，state=192 + 死亡后离场
            (
                "2026-08-01-23-07-04-25人英雄阆风悬城(795)-须罗巨傀(137175).jcl",
                "须罗巨傀",
                137175,
                true,
            ),
        ];

        let raids = load_raids_with_bosses(&conn).expect("加载副本配置失败");
        let raid_entry = raids
            .iter()
            .find(|r| r.raid_id == "25人英雄阆风悬城")
            .expect("应找到 25人英雄阆风悬城 配置");
        let raid_bosses: Vec<(String, String)> = raid_entry.bosses.clone();

        for (fname, file_boss, template_id, expected_kill) in &jcls {
            let jcl_path = PathBuf::from(base).join(fname);
            assert!(jcl_path.exists(), "JCL 文件不存在: {}", jcl_path.display());

            let path_str = jcl_path.to_string_lossy().to_string();
            conn.execute(
                "DELETE FROM jcl_cache WHERE file_path = ?1",
                sql_params![&path_str],
            )
            .expect("删除缓存失败");

            let analysis =
                analyze_jcl_cached(&conn, &jcl_path, file_boss, *template_id, &raid_bosses)
                    .expect("分析 JCL 失败");

            let dur = if analysis.fight_end_ms > analysis.fight_start_ms {
                (analysis.fight_end_ms - analysis.fight_start_ms) / 1000
            } else {
                0
            };
            println!(
                "{}: fight={}s, is_kill={} (期望={})",
                fname, dur, analysis.is_kill, expected_kill
            );
            assert_eq!(
                analysis.is_kill, *expected_kill,
                "JCL {} 的 is_kill 判定错误: 期望 {}, 实际 {}",
                fname, expected_kill, analysis.is_kill
            );
        }
    }

    /// 回归测试：respawned=true 团灭 JCL 不应被误判为击杀。
    ///
    /// 场景：须罗巨傀触发 state=192（死亡），但 state 又变回 0（重生），
    /// 说明团灭后 BOSS 复位。这种情况虽然也有"分身陆续离场"信号，
    /// 但应通过 boss_respawned=true 排除击杀判定。
    ///
    /// 修复前：clone_leave_signal=true 单独判定击杀，导致 4 个 respawned 团灭 JCL
    ///        全部误判为 is_kill=true。
    /// 修复后：death_ok 前置条件增加 !boss_respawned，团灭 JCL 正确判 false。
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_respawned_wipes_not_kill -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_respawned_wipes_not_kill() {
        use std::path::PathBuf;

        let conn = crate::db::init_db().expect("初始化数据库失败");

        // 4 个 JCL（分布在不同账号目录下，自动定位）
        // 使用 match_raid_name 查找 raid 配置（与生产代码一致），须罗巨傀走路径 B（真实 BOSS 为唐怀仁）。
        // (文件名, 期望is_kill)
        // - JCL 1/2: 唐怀仁重生或无死亡信号 → 团灭/未击杀
        // - JCL 3: 唐怀仁 state=192 后未重生且离场 → 合法击杀（旧路径 A 误判为灭团因追踪了须罗巨傀小怪的重生）
        // - JCL 4: 待验证
        let jcls: Vec<(&str, bool)> = vec![
            (
                "2026-07-01-23-44-25-25人英雄阆风悬城(795)-须罗巨傀(137175).jcl",
                false,
            ),
            (
                "2026-07-01-23-54-00-25人英雄阆风悬城(795)-须罗巨傀(137175).jcl",
                false,
            ),
            (
                "2026-07-08-21-33-56-25人英雄阆风悬城(795)-须罗巨傀(137175).jcl",
                true,
            ),
            (
                "2026-07-16-21-31-53-25人普通阆风悬城(794)-须罗巨傀(137067).jcl",
                false,
            ),
        ];

        let my_data_root =
            PathBuf::from(r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd\Interface\MY#DATA");
        let raids = load_raids_with_bosses(&conn).expect("加载副本配置失败");

        for (fname, expected_kill) in &jcls {
            // 跨账号定位 JCL
            let mut found: Option<PathBuf> = None;
            if let Ok(entries) = std::fs::read_dir(&my_data_root) {
                for entry in entries.flatten() {
                    let candidate = entry
                        .path()
                        .join("userdata")
                        .join("combat_logs")
                        .join(fname);
                    if candidate.exists() {
                        found = Some(candidate);
                        break;
                    }
                }
            }
            let jcl_path = found.unwrap_or_else(|| {
                panic!("未在 MY#DATA 下找到 JCL: {}", fname);
            });

            let info = parse_jcl_filename(fname).expect("文件名解析失败");
            let raid_entry = match_raid_name(&info.raid_display_name, &raids);
            let raid_bosses: Vec<(String, String)> =
                raid_entry.map(|e| e.bosses.clone()).unwrap_or_default();

            let path_str = jcl_path.to_string_lossy().to_string();
            conn.execute(
                "DELETE FROM jcl_cache WHERE file_path = ?1",
                sql_params![&path_str],
            )
            .expect("删除缓存失败");

            let analysis = analyze_jcl_cached(
                &conn,
                &jcl_path,
                &info.boss_name,
                info.boss_id,
                &raid_bosses,
            )
            .expect("分析 JCL 失败");

            println!(
                "{}: fight={}s, is_kill={} (期望={})",
                fname,
                (analysis.fight_end_ms - analysis.fight_start_ms) / 1000,
                analysis.is_kill,
                expected_kill
            );
            assert_eq!(
                analysis.is_kill, *expected_kill,
                "JCL {} 的 is_kill 判定错误: 期望 {}, 实际 {}",
                fname, expected_kill, analysis.is_kill
            );
        }
    }

    /// 诊断：分析用户指定的 2026-08-01 25人英雄阆风悬城 笑妆娘 JCL 为何未识别为击杀。
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_analyze_0801_xiaozhuangniang -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_analyze_0801_xiaozhuangniang() {
        use std::path::PathBuf;
        let conn = crate::db::init_db().expect("初始化数据库失败");

        let jcl_path = PathBuf::from(
            r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd\interface\my#data\342273571708094124@zhcn_hd\userdata\combat_logs\2026-08-01-22-03-28-25人英雄阆风悬城(795)-笑妆娘(137205).jcl",
        );
        assert!(jcl_path.exists(), "JCL 文件不存在: {}", jcl_path.display());

        let raids = load_raids_with_bosses(&conn).expect("加载副本配置失败");
        let raid_entry = raids
            .iter()
            .find(|r| r.raid_id == "25人英雄阆风悬城")
            .expect("应找到 25人英雄阆风悬城 配置");
        let raid_bosses: Vec<(String, String)> = raid_entry.bosses.clone();
        println!("raid_bosses={:?}", raid_bosses);

        // 笑妆娘 template_id=137205（从 JCL 文件名提取）
        let boss_template_id: i64 = 137205;

        // 删除该 JCL 的缓存（强制重新解析）
        let path_str = jcl_path.to_string_lossy().to_string();
        conn.execute(
            "DELETE FROM jcl_cache WHERE file_path = ?1",
            sql_params![&path_str],
        )
        .expect("删除缓存失败");
        println!("[诊断] 已删除该 JCL 缓存，准备重新解析");

        let analysis =
            analyze_jcl_cached(&conn, &jcl_path, "笑妆娘", boss_template_id, &raid_bosses)
                .expect("分析 JCL 失败");

        println!("\n=== 0801 笑妆娘 JCL 分析结果 ===");
        println!("boss_name: {:?}", analysis.boss_name);
        println!("fight_start_ms: {}", analysis.fight_start_ms);
        println!("fight_end_ms: {}", analysis.fight_end_ms);
        println!(
            "fight_duration: {}s",
            if analysis.fight_end_ms > analysis.fight_start_ms {
                (analysis.fight_end_ms - analysis.fight_start_ms) / 1000
            } else {
                0
            }
        );
        println!("is_kill: {}", analysis.is_kill);
        // 修复前 is_kill=false（boss_respawned=true 阻止 clone_leave_signal 生效），
        // 修复后 is_kill=true（clone_leave_signal=true, 20 个分身跨度 199s）。
        assert!(analysis.is_kill, "笑妆娘 0801 JCL 应判定为击杀");
    }

    /// 全量扫描所有 JCL 文件，检查击杀识别是否正确
    ///
    /// 两阶段策略：
    /// 1. 阶段1：用现有缓存快速扫描所有 JCL，统计识别情况
    /// 2. 阶段2：对 is_kill=false 的已配置副本 JCL，清空缓存重新解析，确认修复后是否仍为 false
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_scan_all_jcl_check_kill -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_scan_all_jcl_check_kill() {
        use std::collections::HashMap;
        let conn = crate::db::init_db().expect("初始化数据库失败");

        // 加载 raids 配置
        let raids = load_raids_with_bosses(&conn).expect("load_raids_with_bosses 失败");
        println!("[配置] 共 {} 个副本配置", raids.len());

        // 获取游戏目录：优先从配置读取，失败时使用硬编码路径（测试环境后备）
        let game_dir = crate::mingyi::drop_scanner::get_game_directory()
            .unwrap_or_else(|_| r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd".to_string());
        let game_path = std::path::PathBuf::from(&game_dir);
        let accounts_base = game_path.join(crate::mingyi::drop_scanner::MINGYI_ACCOUNTS_BASE_PATH);
        println!("[扫描] 游戏目录: {}", game_dir);
        println!("[扫描] 账号目录: {}\n", accounts_base.display());

        // 遍历所有账号目录
        let account_dirs: Vec<std::fs::DirEntry> = std::fs::read_dir(&accounts_base)
            .expect("读取账号目录失败")
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_type().map(|t| t.is_dir()).unwrap_or(false)
                    && e.file_name().to_string_lossy().contains("@zhcn_hd")
            })
            .collect();
        println!("[扫描] 共 {} 个账号目录\n", account_dirs.len());

        // 统计数据
        let mut total_jcl = 0usize;
        let mut configured_jcl = 0usize;
        let mut unconfigured_jcl = 0usize;
        let mut kill_count = 0usize;
        let mut wipe_count = 0usize;
        let mut parse_fail_count = 0usize;
        // 按副本名分组统计：(击杀数, 拉托数)
        let mut raid_stats: HashMap<String, (usize, usize)> = HashMap::new();
        // 需要重新解析的 JCL（is_kill=false 的已配置副本）
        #[allow(clippy::type_complexity)]
        let mut need_reparse: Vec<(
            std::path::PathBuf,
            String,
            i64,
            Vec<(String, String)>,
        )> = Vec::new();

        // 阶段1：用缓存快速扫描
        println!("=== 阶段1：用缓存快速扫描所有 JCL ===");
        for acc_dir in &account_dirs {
            let acc_name = acc_dir.file_name().to_string_lossy().to_string();
            let jcl_files = match scan_jcl_files(&acc_dir.path(), 0, 0, 0) {
                Ok(f) => f,
                Err(e) => {
                    println!("[账号 {}] 扫描失败: {}", acc_name, e);
                    continue;
                }
            };
            if jcl_files.is_empty() {
                continue;
            }
            println!("[账号 {}] JCL 文件数: {}", acc_name, jcl_files.len());

            for jcl in &jcl_files {
                total_jcl += 1;
                let full_path = acc_dir
                    .path()
                    .join("userdata")
                    .join("combat_logs")
                    .join(&jcl.file_name);
                let raid_entry = match_raid_name(&jcl.raid_display_name, &raids);
                let raid_bosses: Vec<(String, String)> =
                    raid_entry.map(|e| e.bosses.clone()).unwrap_or_default();

                if raid_entry.is_none() {
                    unconfigured_jcl += 1;
                    continue;
                }
                configured_jcl += 1;

                // 调用 analyze_jcl_cached（利用缓存）
                let analysis = analyze_jcl_cached(
                    &conn,
                    &full_path,
                    &jcl.boss_name,
                    jcl.boss_id,
                    &raid_bosses,
                );

                match analysis {
                    Some(a) => {
                        if a.is_kill {
                            kill_count += 1;
                            let stat = raid_stats
                                .entry(jcl.raid_display_name.clone())
                                .or_insert((0, 0));
                            stat.0 += 1;
                        } else {
                            wipe_count += 1;
                            let stat = raid_stats
                                .entry(jcl.raid_display_name.clone())
                                .or_insert((0, 0));
                            stat.1 += 1;
                            // 记录需要重新解析的 JCL
                            need_reparse.push((
                                full_path,
                                jcl.boss_name.clone(),
                                jcl.boss_id,
                                raid_bosses.clone(),
                            ));
                        }
                    }
                    None => {
                        parse_fail_count += 1;
                    }
                }
            }
        }

        println!("\n=== 阶段1 统计结果 ===");
        println!("总 JCL 数: {}", total_jcl);
        println!("已配置副本 JCL: {}", configured_jcl);
        println!("未配置副本 JCL: {}", unconfigured_jcl);
        println!("击杀 (is_kill=true): {}", kill_count);
        println!("拉托 (is_kill=false): {}", wipe_count);
        println!("解析失败 (None): {}", parse_fail_count);
        println!("需要重新解析的 JCL (is_kill=false): {}", need_reparse.len());

        println!("\n[按副本名分组统计] (击杀/拉托):");
        let mut sorted_stats: Vec<_> = raid_stats.iter().collect();
        sorted_stats.sort_by(|a, b| a.0.cmp(b.0));
        for (name, (kill, wipe)) in &sorted_stats {
            println!("  - {}: 击杀={}, 拉托={}", name, kill, wipe);
        }

        // 阶段2：清空缓存重新解析 is_kill=false 的 JCL
        if need_reparse.is_empty() {
            println!("\n=== 阶段2：无需重新解析，所有已配置副本 JCL 均为击杀 ===");
            return;
        }

        println!("\n=== 阶段2：清空缓存重新解析 is_kill=false 的 JCL ===");
        let mut reparse_kill = 0usize;
        let mut reparse_wipe = 0usize;
        let mut reparse_fail = 0usize;
        let mut still_wipe: Vec<(String, bool)> = Vec::new();

        for (path, boss_name, boss_id, raid_bosses) in &need_reparse {
            let path_str = path.to_string_lossy().to_string();
            // 清空该 JCL 的缓存
            let _ = conn.execute(
                "DELETE FROM jcl_cache WHERE file_path = ?1",
                sql_params![&path_str],
            );
            // 重新解析
            match analyze_jcl(path, boss_name, *boss_id, raid_bosses) {
                Some(a) => {
                    if a.is_kill {
                        reparse_kill += 1;
                        still_wipe.push((
                            path.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string(),
                            false,
                        ));
                    } else {
                        reparse_wipe += 1;
                        still_wipe.push((
                            path.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string(),
                            true,
                        ));
                    }
                }
                None => {
                    reparse_fail += 1;
                    still_wipe.push((
                        path.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string(),
                        false,
                    ));
                }
            }
        }

        println!("\n=== 阶段2 重新解析结果 ===");
        println!("重新解析 JCL 数: {}", need_reparse.len());
        println!("修复后变为击杀: {}", reparse_kill);
        println!("仍为拉托: {}", reparse_wipe);
        println!("解析失败: {}", reparse_fail);

        if reparse_wipe > 0 {
            println!("\n[仍为拉托的 JCL 列表] (可能为真实团灭):");
            for (name, is_wipe) in &still_wipe {
                if *is_wipe {
                    println!("  - {}", name);
                }
            }
        }

        // 最终统计
        println!("\n=== 最终统计 ===");
        println!("总 JCL 数: {}", total_jcl);
        println!("已配置副本 JCL: {}", configured_jcl);
        println!("未配置副本 JCL: {}", unconfigured_jcl);
        println!("最终击杀数: {}", kill_count + reparse_kill);
        println!("最终拉托数: {}", reparse_wipe);
        println!("解析失败数: {}", parse_fail_count + reparse_fail);
    }

    /// 诊断：分析 7-26 阿史那承庆 JCL 的击杀判定信号
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_analyze_0726_ashina -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_analyze_0726_ashina() {
        use std::path::PathBuf;
        let conn = crate::db::init_db().expect("初始化数据库失败");

        // 获取 raid_bosses 配置
        let raids = load_raids_with_bosses(&conn).expect("load_raids_with_bosses 失败");
        let raid_entry =
            match_raid_name("25人英雄阆风悬城", &raids).expect("未匹配到 25人英雄阆风悬城");
        let raid_bosses = raid_entry.bosses.clone();
        println!("raid_id={}", raid_entry.raid_id);
        println!("raid_bosses={:?}", raid_bosses);

        let jcl_path = PathBuf::from(
            r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd\interface\my#data\432345564255147961@zhcn_hd\userdata\combat_logs\2026-07-26-15-42-35-25人英雄阆风悬城(795)-阿史那承庆(137130).jcl",
        );
        assert!(jcl_path.exists(), "JCL 文件不存在: {}", jcl_path.display());

        // 清空缓存
        let path_str = jcl_path.to_string_lossy().to_string();
        let _ = conn.execute(
            "DELETE FROM jcl_cache WHERE file_path = ?1",
            sql_params![&path_str],
        );
        println!("[诊断] 已删除该 JCL 缓存，准备重新解析\n");

        let analysis =
            analyze_jcl(&jcl_path, "阿史那承庆", 137130, &raid_bosses).expect("analyze_jcl 失败");

        println!("=== 7-26 阿史那承庆 JCL 分析结果 ===");
        println!("boss_name: {:?}", analysis.boss_name);
        println!("fight_start_ms: {}", analysis.fight_start_ms);
        println!("fight_end_ms: {}", analysis.fight_end_ms);
        println!(
            "fight_duration: {}s",
            if analysis.fight_end_ms > analysis.fight_start_ms {
                (analysis.fight_end_ms - analysis.fight_start_ms) / 1000
            } else {
                0
            }
        );
        println!("is_kill: {}", analysis.is_kill);

        // 进一步分析 JCL 原始事件，统计各类事件
        use std::io::BufRead;
        let file = std::fs::File::open(&jcl_path).expect("打开文件失败");
        let reader = std::io::BufReader::new(file);
        let gbk = encoding_rs::GBK;

        let mut event_counts: std::collections::HashMap<u32, u32> =
            std::collections::HashMap::new();
        let mut boss_npc_info_count = 0u32;
        let mut boss_fight_hint_count = 0u32;
        let mut boss_enter_scene_count = 0u32;
        let mut boss_leave_scene_count = 0u32;
        let mut boss_death_notify_count = 0u32;
        let mut boss_face_dir_192_count = 0u32;
        let mut boss_face_dir_changes: Vec<(i64, i64)> = Vec::new();
        let mut boss_fight_states: Vec<(i64, bool, i64)> = Vec::new();
        let mut boss_hp_zero_times: Vec<i64> = Vec::new();
        let mut same_name_npc_ids: std::collections::HashSet<i64> =
            std::collections::HashSet::new();
        let mut same_name_leave_times: Vec<i64> = Vec::new();
        let mut treasure_box_seen = false;
        let mut boss_dwid_found: i64 = 0;

        for line in reader.split(b'\n') {
            let line_bytes = match line {
                Ok(l) => l,
                Err(_) => continue,
            };
            let mut parts: Vec<&[u8]> = Vec::with_capacity(6);
            let mut start = 0;
            for (i, &b) in line_bytes.iter().enumerate() {
                if b == b'\t' {
                    parts.push(&line_bytes[start..i]);
                    start = i + 1;
                    if parts.len() >= 5 {
                        break;
                    }
                }
            }
            parts.push(&line_bytes[start..]);
            if parts.len() < 5 {
                continue;
            }
            let event_type: u32 = std::str::from_utf8(parts[4])
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            *event_counts.entry(event_type).or_insert(0) += 1;

            let lua_str = gbk.decode(parts[5]).0;
            let lua_trimmed = lua_str.trim();
            let lua_inner = lua_trimmed
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .unwrap_or(lua_trimmed);
            let fields: Vec<&str> = lua_inner.split(',').collect();
            let ts_sec: i64 = std::str::from_utf8(parts[2])
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);

            match event_type {
                6 => {
                    // NPC_ENTER_SCENE: { dwID, szName, dwTemplateID, ... }
                    if fields.len() >= 2 {
                        let name = fields[1].trim().trim_matches('"');
                        if name == "阿史那承庆" {
                            boss_enter_scene_count += 1;
                        }
                    }
                }
                7 => {
                    // NPC_LEAVE_SCENE: { dwID, szName, ... }
                    if fields.len() >= 2 {
                        let name = fields[1].trim().trim_matches('"');
                        // dwID 当前仅用于解析校验，不参与统计
                        let _dwid: i64 = fields[0].trim().parse().unwrap_or(0);
                        if name == "阿史那承庆" {
                            boss_leave_scene_count += 1;
                            same_name_leave_times.push(ts_sec);
                        }
                    }
                }
                8 => {
                    // NPC_INFO: { dwID, szName, dwTemplateID, dwEmployer, nX, nY, nZ, nFaceDirection }
                    if fields.len() >= 3 {
                        let dwid: i64 = fields[0].trim().parse().unwrap_or(0);
                        let name = fields[1].trim().trim_matches('"');
                        let template_id: i64 = fields[2].trim().parse().unwrap_or(0);
                        if name == "阿史那承庆" {
                            boss_npc_info_count += 1;
                            same_name_npc_ids.insert(dwid);
                            if boss_dwid_found == 0 && template_id == 137130 {
                                boss_dwid_found = dwid;
                            }
                            if fields.len() >= 8 {
                                let face_dir: i64 = fields[7].trim().parse().unwrap_or(-1);
                                if face_dir == 192 {
                                    boss_face_dir_192_count += 1;
                                }
                                boss_face_dir_changes.push((ts_sec, face_dir));
                            }
                        }
                        if name.ends_with("宝箱") && name.contains("阿史那承庆") {
                            treasure_box_seen = true;
                        }
                    }
                }
                9 => {
                    // NPC_FIGHT_HINT: { bFight, szName, ..., nCurrentLife }
                    // 注意：茗伊源码 fields 顺序需验证
                    if fields.len() >= 2 {
                        let name = fields[1].trim().trim_matches('"');
                        if name == "阿史那承庆" {
                            boss_fight_hint_count += 1;
                            let b_fight = fields[0].trim() == "true";
                            // nCurrentLife 可能在 fields[2] 或其他位置
                            let n_current_life: i64 = if fields.len() >= 3 {
                                fields[2].trim().parse().unwrap_or(-1)
                            } else {
                                -1
                            };
                            boss_fight_states.push((ts_sec, b_fight, n_current_life));
                            if n_current_life == 0 {
                                boss_hp_zero_times.push(ts_sec);
                            }
                        }
                    }
                }
                28 => {
                    // SYS_MSG_UI_OME_DEATH_NOTIFY: { dwCharacterID, dwKiller }
                    if !fields.is_empty() {
                        let dwid: i64 = fields[0].trim().parse().unwrap_or(0);
                        if same_name_npc_ids.contains(&dwid) {
                            boss_death_notify_count += 1;
                        }
                    }
                }
                _ => {}
            }
        }

        println!("\n=== JCL 原始事件统计 ===");
        println!("[事件类型分布]:");
        let mut sorted_events: Vec<_> = event_counts.iter().collect();
        sorted_events.sort_by_key(|(k, _)| **k);
        for (evt, cnt) in &sorted_events {
            println!("  type={}: {}", evt, cnt);
        }
        println!("\n[阿史那承庆相关事件]:");
        println!("  NPC_ENTER_SCENE: {}", boss_enter_scene_count);
        println!("  NPC_LEAVE_SCENE: {}", boss_leave_scene_count);
        println!("  NPC_INFO: {}", boss_npc_info_count);
        println!("  NPC_FIGHT_HINT: {}", boss_fight_hint_count);
        println!("  DEATH_NOTIFY: {}", boss_death_notify_count);
        println!("  face_dir=192 次数: {}", boss_face_dir_192_count);
        println!("  宝箱 NPC 出现: {}", treasure_box_seen);
        println!("  BOSS dwID: {}", boss_dwid_found);
        println!("  同名 NPC dwID 数: {}", same_name_npc_ids.len());
        println!("  同名 NPC 离场次数: {}", same_name_leave_times.len());
        if !same_name_leave_times.is_empty() {
            let span =
                same_name_leave_times.last().unwrap() - same_name_leave_times.first().unwrap();
            println!("  同名 NPC 离场跨度: {}s", span);
        }

        println!("\n[face_dir 变化（前30个）]:");
        for (ts, fd) in boss_face_dir_changes.iter().take(30) {
            println!("  ts={} face_dir={}", ts, fd);
        }
        if boss_face_dir_changes.len() > 30 {
            println!("  ...");
            println!("[face_dir 变化（最后10个）]:");
            for (ts, fd) in boss_face_dir_changes.iter().rev().take(10) {
                println!("  ts={} face_dir={}", ts, fd);
            }
        }

        println!("\n[FIGHT_HINT 状态变化（前20个）]:");
        for (ts, bf, hp) in boss_fight_states.iter().take(20) {
            println!("  ts={} bFight={} hp={}", ts, bf, hp);
        }
        if boss_fight_states.len() > 20 {
            println!("  ...");
            println!("[FIGHT_HINT 状态变化（最后10个）]:");
            for (ts, bf, hp) in boss_fight_states.iter().rev().take(10) {
                println!("  ts={} bFight={} hp={}", ts, bf, hp);
            }
        }

        if !boss_hp_zero_times.is_empty() {
            println!("\n[HP=0 时刻]:");
            for ts in &boss_hp_zero_times {
                println!("  ts={}", ts);
            }
        }

        // 查询数据库中该账号 7-26 的记录
        println!("\n=== 数据库记录查询 ===");

        // 先查 accounts 表
        println!("[accounts 表中包含 '432345564' 的账号]:");
        let mut stmt_acc = conn
            .prepare("SELECT id, account_name FROM accounts WHERE id LIKE '%432345564%' OR account_name LIKE '%432345564%'")
            .expect("查询 accounts 失败");
        let acc_rows = stmt_acc
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .expect("查询 accounts 失败");
        let mut target_acc_id: Option<String> = None;
        for row in acc_rows {
            let (id, name) = row.unwrap();
            println!("  id={} account_name={}", id, name);
            target_acc_id = Some(id);
        }

        // 查 7-25 ~ 7-27 的记录（record_date 是毫秒时间戳）
        let ts_start = chrono::NaiveDate::from_ymd_opt(2026, 7, 25)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis();
        let ts_end = chrono::NaiveDate::from_ymd_opt(2026, 7, 28)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis();

        // 先查所有 pending 记录
        println!("\n=== 所有 pending 记录 ===");
        let mut stmt_pending = conn
            .prepare(
                "SELECT id, account_id, raid_name, record_date, status, source, data
                 FROM records
                 WHERE status = 'pending' OR status = 'scanning'
                 ORDER BY record_date DESC",
            )
            .expect("查询 pending 失败");
        let pending_rows = stmt_pending
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            })
            .expect("查询 pending 失败");
        for row in pending_rows {
            let (id, acc, raid, date_ts, status, source, data) = row.unwrap();
            let date_str = chrono::DateTime::from_timestamp_millis(date_ts)
                .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| date_ts.to_string());
            println!("\n  --- pending id={} ---", id);
            println!(
                "  acc={} raid={} date={} status={} source={}",
                acc, raid, date_str, status, source
            );
            // 解析 data JSON 的关键字段
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&data) {
                println!(
                    "  raidName: {:?}",
                    v.get("raidName").and_then(|x| x.as_str())
                );
                println!("  bossNames: {:?}", v.get("bossNames"));
                println!("  bossKillCount: {:?}", v.get("bossKillCount"));
                println!("  dropsCount: {:?}", v.get("dropsCount"));
                println!("  jclFiles: {:?}", v.get("jclFiles"));
            }
        }

        println!(
            "\n[7-25 ~ 7-27 records 表记录] (ts {}~{}):",
            ts_start, ts_end
        );
        let mut stmt = conn
            .prepare(
                "SELECT id, account_id, raid_name, record_date, status, source,
                        json_extract(data, '$.raidName') as raid_full,
                        json_extract(data, '$.bossNames') as boss_names,
                        json_extract(data, '$.bossKillCount') as boss_kill_count,
                        data
                 FROM records
                 WHERE record_date >= ?1 AND record_date < ?2
                 ORDER BY record_date",
            )
            .expect("查询失败");
        let rows = stmt
            .query_map(sql_params![ts_start, ts_end], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, String>(9)?,
                ))
            })
            .expect("查询失败");
        for row in rows {
            let (
                id,
                account_id,
                raid_name,
                record_date_ts,
                status,
                source,
                raid_full,
                boss_names,
                boss_kill_count,
                data,
            ) = row.unwrap();
            let date_str = chrono::DateTime::from_timestamp_millis(record_date_ts)
                .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| record_date_ts.to_string());
            println!(
                "\n  --- record id={} ---\n  acc={} raid={} date={} status={} source={}",
                id, account_id, raid_name, date_str, status, source
            );
            println!("    raidFull={:?}", raid_full);
            println!("    bossNames={:?}", boss_names);
            println!("    bossKillCount={:?}", boss_kill_count);
            // 解析完整 data
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&data) {
                println!("    dropsCount: {:?}", v.get("dropsCount"));
                println!("    jclFiles: {:?}", v.get("jclFiles"));
                if let Some(boss_names_arr) = v.get("bossNames").and_then(|x| x.as_array()) {
                    println!("    bossNames (array):");
                    for (i, bn) in boss_names_arr.iter().enumerate() {
                        println!("      [{}] {:?}", i, bn);
                    }
                }
            }
        }

        // 查 jcl_cache 中阿史那承庆的缓存
        println!("\n[jcl_cache 中阿史那承庆的缓存]:");
        let mut stmt_cache = conn
            .prepare(
                "SELECT file_path, is_kill, boss_name
                 FROM jcl_cache
                 WHERE file_path LIKE '%432345564%' AND file_path LIKE '%阿史那承庆%'
                 ORDER BY file_path",
            )
            .expect("查询 jcl_cache 失败");
        let cache_rows = stmt_cache
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .expect("查询 jcl_cache 失败");
        for row in cache_rows {
            let (file_path, is_kill, boss_name) = row.unwrap();
            println!(
                "  is_kill={} boss={} file={}",
                is_kill, boss_name, file_path
            );
        }

        // 查该账号 7-25~7-27 的所有 records（不限于阆风悬城）
        if let Some(acc_id) = target_acc_id {
            println!("\n[该账号 7-25~7-27 所有 records]:");
            let mut stmt2 = conn
                .prepare(
                    "SELECT id, raid_name, record_date, status, source,
                            json_extract(data, '$.bossNames') as boss_names
                     FROM records
                     WHERE account_id = ?1 AND record_date >= ?2 AND record_date < ?3
                     ORDER BY record_date",
                )
                .expect("查询失败");
            let rows2 = stmt2
                .query_map(sql_params![acc_id, ts_start, ts_end], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, Option<String>>(5)?,
                    ))
                })
                .expect("查询失败");
            for row in rows2 {
                let (id, raid_name, date_ts, status, source, boss_names) = row.unwrap();
                let date_str = chrono::DateTime::from_timestamp_millis(date_ts)
                    .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                    .unwrap_or_else(|| date_ts.to_string());
                println!(
                    "  id={} raid={} date={} status={} source={} bossNames={:?}",
                    id, raid_name, date_str, status, source, boss_names
                );
            }
        }

        // 查所有账号
        println!("\n[所有 accounts]:");
        let mut stmt_all_acc = conn
            .prepare("SELECT id, account_name FROM accounts ORDER BY id")
            .expect("查询 accounts 失败");
        let all_acc_rows = stmt_all_acc
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .expect("查询 accounts 失败");
        for row in all_acc_rows {
            let (id, name) = row.unwrap();
            println!("  id={} name={}", id, name);
        }

        // 查最近10条 records
        println!("\n[最近 10 条 records]:");
        let mut stmt_recent = conn
            .prepare(
                "SELECT id, account_id, raid_name, record_date, status, source,
                        json_extract(data, '$.bossNames') as boss_names
                 FROM records
                 ORDER BY record_date DESC
                 LIMIT 10",
            )
            .expect("查询 records 失败");
        let recent_rows = stmt_recent
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            })
            .expect("查询 records 失败");
        for row in recent_rows {
            let (id, acc, raid, date_ts, status, source, boss_names) = row.unwrap();
            let date_str = chrono::DateTime::from_timestamp_millis(date_ts)
                .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| date_ts.to_string());
            println!(
                "  id={} acc={} raid={} date={} status={} source={} bossNames={:?}",
                id, acc, raid, date_str, status, source, boss_names
            );
        }

        // 查 jcl_cache 总数
        let cache_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM jcl_cache", [], |row| row.get(0))
            .unwrap_or(0);
        println!("\n[jcl_cache 总记录数]: {}", cache_count);

        // 查 7-26 confirmed 手动记录的 bossIds
        println!("\n[7-26 confirmed 手动记录的 bossIds]:");
        let mut stmt_bossids = conn
            .prepare(
                "SELECT id, account_id, raid_name,
                        json_extract(data, '$.raidName') as raid_full,
                        json_extract(data, '$.bossIds') as boss_ids,
                        json_extract(data, '$.bossNames') as boss_names,
                        json_extract(data, '$.jclFiles') as jcl_files
                 FROM records
                 WHERE record_date >= ?1 AND record_date < ?2
                   AND status = 'confirmed'
                 ORDER BY record_date",
            )
            .expect("查询失败");
        let bossids_rows = stmt_bossids
            .query_map(sql_params![ts_start, ts_end], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            })
            .expect("查询失败");
        for row in bossids_rows {
            let (id, acc, raid, raid_full, boss_ids, boss_names, jcl_files) = row.unwrap();
            println!(
                "\n  id={} acc={} raid={} raidFull={:?}",
                id, acc, raid, raid_full
            );
            println!("    bossIds={:?}", boss_ids);
            println!("    bossNames={:?}", boss_names);
            if let Some(jf) = jcl_files {
                if jf.contains("阿史那承庆") {
                    println!("    jclFiles含阿史那承庆: YES");
                }
            }
        }
    }

    /// 诊断：分析 7-29 阿史那承庆 JCL 的击杀判定信号
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_analyze_0729_ashina -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_analyze_0729_ashina() {
        use std::path::PathBuf;
        let conn = crate::db::init_db().expect("初始化数据库失败");

        let raids = load_raids_with_bosses(&conn).expect("load_raids_with_bosses 失败");
        let raid_entry =
            match_raid_name("25人英雄阆风悬城", &raids).expect("未匹配到 25人英雄阆风悬城");
        let raid_bosses = raid_entry.bosses.clone();

        let jcl_files = vec![
            (
                "21:40:23",
                PathBuf::from(
                    r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd\interface\my#data\432345564255147961@zhcn_hd\userdata\combat_logs\2026-07-29-21-40-23-25人英雄阆风悬城(795)-阿史那承庆(137130).jcl",
                ),
            ),
            (
                "21:41:54",
                PathBuf::from(
                    r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd\interface\my#data\432345564255147961@zhcn_hd\userdata\combat_logs\2026-07-29-21-41-54-25人英雄阆风悬城(795)-阿史那承庆(137130).jcl",
                ),
            ),
        ];

        for (label, jcl_path) in &jcl_files {
            println!("\n\n========== JCL {} ==========", label);
            if !jcl_path.exists() {
                println!("文件不存在，跳过");
                continue;
            }
            let file_size = std::fs::metadata(jcl_path).map(|m| m.len()).unwrap_or(0);
            println!("文件大小: {} bytes", file_size);

            let path_str = jcl_path.to_string_lossy().to_string();
            let _ = conn.execute(
                "DELETE FROM jcl_cache WHERE file_path = ?1",
                sql_params![&path_str],
            );

            let analysis = analyze_jcl(jcl_path, "阿史那承庆", 137130, &raid_bosses)
                .expect("analyze_jcl 失败");

            println!("fight_start_ms: {}", analysis.fight_start_ms);
            println!("fight_end_ms: {}", analysis.fight_end_ms);
            println!(
                "fight_duration: {}s",
                if analysis.fight_end_ms > analysis.fight_start_ms {
                    (analysis.fight_end_ms - analysis.fight_start_ms) / 1000
                } else {
                    0
                }
            );
            println!("is_kill: {}", analysis.is_kill);

            // 分析原始事件
            use std::io::BufRead;
            let file = std::fs::File::open(jcl_path).expect("打开文件失败");
            let reader = std::io::BufReader::new(file);
            let gbk = encoding_rs::GBK;

            let mut event_counts: std::collections::HashMap<u32, u32> =
                std::collections::HashMap::new();
            let mut boss_npc_info_count = 0u32;
            let mut boss_fight_hint_count = 0u32;
            let mut boss_enter_scene_count = 0u32;
            let mut boss_leave_scene_count = 0u32;
            let mut boss_death_notify_count = 0u32;
            let mut boss_face_dir_192_count = 0u32;
            let mut boss_face_dir_changes: Vec<(i64, i64)> = Vec::new();
            let mut boss_fight_states: Vec<(i64, bool, i64)> = Vec::new();
            let mut boss_hp_zero_times: Vec<i64> = Vec::new();
            let mut same_name_npc_ids: std::collections::HashSet<i64> =
                std::collections::HashSet::new();
            let mut same_name_leave_times: Vec<i64> = Vec::new();
            let mut treasure_box_seen = false;
            let mut boss_dwid_found: i64 = 0;
            let mut all_npc_names: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            let mut player_fight_states: Vec<(i64, bool)> = Vec::new();
            let mut death_notify_events: Vec<(i64, String)> = Vec::new();
            let mut _boss_last_npc_info: Vec<(i64, String)> = Vec::new();
            let mut all_boss_npc_info: Vec<(i64, String)> = Vec::new();
            // 统计涉及 BOSS dwID 的技能事件
            let boss_dwid_const: i64 = 1074278014;
            let mut boss_skill_effect_count = 0u32;
            let mut boss_skill_effect_times: Vec<(i64, bool, bool)> = Vec::new();
            let mut boss_skill_hit_count = 0u32;
            let mut boss_skill_hit_times: Vec<(i64, bool, bool)> = Vec::new();
            let mut boss_skill_cast_count = 0u32;
            let mut boss_skill_cast_times: Vec<i64> = Vec::new();
            // 统计所有事件的时间分布，检测记录中断
            let mut all_event_times: Vec<i64> = Vec::new();
            let mut total_line_count = 0u32;

            for line in reader.split(b'\n') {
                let line_bytes = match line {
                    Ok(l) => l,
                    Err(_) => continue,
                };
                let mut parts: Vec<&[u8]> = Vec::with_capacity(6);
                let mut start = 0;
                for (i, &b) in line_bytes.iter().enumerate() {
                    if b == b'\t' {
                        parts.push(&line_bytes[start..i]);
                        start = i + 1;
                        if parts.len() >= 5 {
                            break;
                        }
                    }
                }
                parts.push(&line_bytes[start..]);
                if parts.len() < 5 {
                    continue;
                }
                let event_type: u32 = std::str::from_utf8(parts[4])
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                *event_counts.entry(event_type).or_insert(0) += 1;
                total_line_count += 1;

                let lua_str = gbk.decode(parts[5]).0;
                let lua_trimmed = lua_str.trim();
                let lua_inner = lua_trimmed
                    .strip_prefix('{')
                    .and_then(|s| s.strip_suffix('}'))
                    .unwrap_or(lua_trimmed);
                let fields: Vec<&str> = lua_inner.split(',').collect();
                let ts_sec: i64 = std::str::from_utf8(parts[2])
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                all_event_times.push(ts_sec);

                match event_type {
                    1 => {
                        if !fields.is_empty() {
                            let b_fight = fields[0].trim() == "true";
                            player_fight_states.push((ts_sec, b_fight));
                        }
                    }
                    6 => {
                        if fields.len() >= 2 {
                            let name = fields[1].trim().trim_matches('"');
                            if name == "阿史那承庆" {
                                boss_enter_scene_count += 1;
                            }
                        }
                    }
                    7 => {
                        if fields.len() >= 2 {
                            let name = fields[1].trim().trim_matches('"');
                            if name == "阿史那承庆" {
                                boss_leave_scene_count += 1;
                                same_name_leave_times.push(ts_sec);
                            }
                        }
                    }
                    8 => {
                        if fields.len() >= 3 {
                            let dwid: i64 = fields[0].trim().parse().unwrap_or(0);
                            let name = fields[1].trim().trim_matches('"');
                            let template_id: i64 = fields[2].trim().parse().unwrap_or(0);
                            if name == "阿史那承庆" {
                                boss_npc_info_count += 1;
                                same_name_npc_ids.insert(dwid);
                                if boss_dwid_found == 0 && template_id == 137130 {
                                    boss_dwid_found = dwid;
                                }
                                if fields.len() >= 8 {
                                    let face_dir: i64 = fields[7].trim().parse().unwrap_or(-1);
                                    if face_dir == 192 {
                                        boss_face_dir_192_count += 1;
                                    }
                                    boss_face_dir_changes.push((ts_sec, face_dir));
                                }
                                // 记录所有 BOSS NPC_INFO 的完整字段
                                all_boss_npc_info.push((ts_sec, lua_inner.to_string()));
                            }
                            all_npc_names.insert(name.to_string());
                            if name.contains("宝箱") {
                                treasure_box_seen = true;
                                println!("[!] 发现宝箱NPC: {} ts={}", name, ts_sec);
                            }
                        }
                    }
                    9 => {
                        if fields.len() >= 2 {
                            let name = fields[1].trim().trim_matches('"');
                            if name == "阿史那承庆" {
                                boss_fight_hint_count += 1;
                                let b_fight = fields[0].trim() == "true";
                                let n_current_life: i64 = if fields.len() >= 3 {
                                    fields[2].trim().parse().unwrap_or(-1)
                                } else {
                                    -1
                                };
                                boss_fight_states.push((ts_sec, b_fight, n_current_life));
                                if n_current_life == 0 {
                                    boss_hp_zero_times.push(ts_sec);
                                }
                            }
                        }
                    }
                    28 => {
                        // 记录所有 DEATH_NOTIFY 事件
                        death_notify_events.push((ts_sec, lua_inner.to_string()));
                        if !fields.is_empty() {
                            let dwid: i64 = fields[0].trim().parse().unwrap_or(0);
                            if same_name_npc_ids.contains(&dwid) {
                                boss_death_notify_count += 1;
                                println!("[!] DEATH_NOTIFY 匹配 BOSS dwID={} ts={}", dwid, ts_sec);
                            }
                        }
                    }
                    19 => {
                        // SKILL_CAST_LOG: fields[0]=施法者dwID
                        if !fields.is_empty() {
                            let caster: i64 = fields[0].trim().parse().unwrap_or(0);
                            if caster == boss_dwid_const {
                                boss_skill_cast_count += 1;
                                boss_skill_cast_times.push(ts_sec);
                            }
                        }
                    }
                    21 => {
                        // SKILL_EFFECT_LOG: fields[0]=施法者, fields[1]=目标
                        if fields.len() >= 2 {
                            let caster: i64 = fields[0].trim().parse().unwrap_or(0);
                            let target: i64 = fields[1].trim().parse().unwrap_or(0);
                            if caster == boss_dwid_const || target == boss_dwid_const {
                                boss_skill_effect_count += 1;
                                boss_skill_effect_times.push((
                                    ts_sec,
                                    caster == boss_dwid_const,
                                    target == boss_dwid_const,
                                ));
                            }
                        }
                    }
                    25 => {
                        // SKILL_HIT_LOG: fields[0]=施法者, fields[1]=目标
                        if fields.len() >= 2 {
                            let caster: i64 = fields[0].trim().parse().unwrap_or(0);
                            let target: i64 = fields[1].trim().parse().unwrap_or(0);
                            if caster == boss_dwid_const || target == boss_dwid_const {
                                boss_skill_hit_count += 1;
                                boss_skill_hit_times.push((
                                    ts_sec,
                                    caster == boss_dwid_const,
                                    target == boss_dwid_const,
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }

            println!("\n[事件类型分布]:");
            let mut sorted_events: Vec<_> = event_counts.iter().collect();
            sorted_events.sort_by_key(|(k, _)| **k);
            for (evt, cnt) in &sorted_events {
                println!("  type={}: {}", evt, cnt);
            }
            println!("\n[阿史那承庆相关事件]:");
            println!("  NPC_ENTER_SCENE: {}", boss_enter_scene_count);
            println!("  NPC_LEAVE_SCENE: {}", boss_leave_scene_count);
            println!("  NPC_INFO: {}", boss_npc_info_count);
            println!("  NPC_FIGHT_HINT: {}", boss_fight_hint_count);
            println!("  DEATH_NOTIFY(匹配BOSS): {}", boss_death_notify_count);
            println!("  face_dir=192 次数: {}", boss_face_dir_192_count);
            println!("  宝箱 NPC 出现: {}", treasure_box_seen);
            println!("  BOSS dwID: {}", boss_dwid_found);
            println!("  同名 NPC dwID 数: {}", same_name_npc_ids.len());
            println!("  同名 NPC 离场次数: {}", same_name_leave_times.len());
            if !same_name_leave_times.is_empty() {
                let span =
                    same_name_leave_times.last().unwrap() - same_name_leave_times.first().unwrap();
                println!("  同名 NPC 离场跨度: {}s", span);
            }

            println!("\n[含宝箱/阿史/承庆的 NPC 名称]:");
            let mut names: Vec<_> = all_npc_names.iter().collect();
            names.sort();
            for n in names {
                if n.contains("宝箱") || n.contains("阿史") || n.contains("承庆") {
                    println!("  {}", n);
                }
            }

            println!("\n[face_dir 变化（前20个）]:");
            for (ts, fd) in boss_face_dir_changes.iter().take(20) {
                println!("  ts={} face_dir={}", ts, fd);
            }
            if boss_face_dir_changes.len() > 20 {
                println!("  ...");
                println!("[face_dir 变化（最后10个）]:");
                for (ts, fd) in boss_face_dir_changes.iter().rev().take(10) {
                    println!("  ts={} face_dir={}", ts, fd);
                }
            }

            println!("\n[FIGHT_HINT 状态变化（前20个）]:");
            for (ts, bf, hp) in boss_fight_states.iter().take(20) {
                println!("  ts={} bFight={} hp={}", ts, bf, hp);
            }
            if boss_fight_states.len() > 20 {
                println!("  ...");
                println!("[FIGHT_HINT 状态变化（最后10个）]:");
                for (ts, bf, hp) in boss_fight_states.iter().rev().take(10) {
                    println!("  ts={} bFight={} hp={}", ts, bf, hp);
                }
            }

            if !boss_hp_zero_times.is_empty() {
                println!("\n[HP=0 时刻]:");
                for ts in &boss_hp_zero_times {
                    println!("  ts={}", ts);
                }
            }

            println!("\n[玩家 FIGHT_TIME 状态变化]:");
            for (ts, bf) in player_fight_states.iter().take(10) {
                println!("  ts={} bFight={}", ts, bf);
            }
            if player_fight_states.len() > 10 {
                println!("  ...");
                for (ts, bf) in player_fight_states.iter().rev().take(5) {
                    println!("  ts={} bFight={}", ts, bf);
                }
            }

            // 打印所有 DEATH_NOTIFY 事件
            println!("\n[所有 DEATH_NOTIFY 事件]:");
            for (ts, data) in &death_notify_events {
                println!("  ts={} data={}", ts, data);
            }

            // 打印所有 BOSS NPC_INFO 的完整字段
            println!("\n[所有阿史那承庆 NPC_INFO 完整字段]:");
            for (ts, data) in &all_boss_npc_info {
                println!("  ts={} fields={}", ts, data);
            }

            // 打印涉及 BOSS 的技能事件统计
            println!("\n[涉及BOSS的技能事件统计]:");
            println!("  SKILL_CAST(BOSS施法): {}", boss_skill_cast_count);
            println!("  SKILL_EFFECT(BOSS参与): {}", boss_skill_effect_count);
            println!("  SKILL_HIT(BOSS参与): {}", boss_skill_hit_count);
            println!("  总事件行数: {}", total_line_count);

            // 统计所有事件的时间分布，检测记录中断
            if !all_event_times.is_empty() {
                all_event_times.sort();
                let first_ts = *all_event_times.first().unwrap();
                let last_ts = *all_event_times.last().unwrap();
                let total_span = last_ts - first_ts;
                println!("\n[所有事件时间分布（检测记录中断）]:");
                println!("  首事件 ts={}", first_ts);
                println!("  末事件 ts={}", last_ts);
                println!("  时间跨度: {}s", total_span);
                println!(
                    "  平均事件密度: {:.1} 次/秒",
                    all_event_times.len() as f64 / total_span as f64
                );
                // 按30秒一个桶统计
                println!("  [按30秒桶分布]:");
                let mut bucket = first_ts;
                loop {
                    let bucket_end = bucket + 30;
                    let count = all_event_times
                        .iter()
                        .filter(|ts| **ts >= bucket && **ts < bucket_end)
                        .count();
                    let skill_effect_in_bucket = boss_skill_effect_times
                        .iter()
                        .filter(|(ts, _, _)| *ts >= bucket && *ts < bucket_end)
                        .count();
                    println!(
                        "    ts={}~{}: 总事件={}次, BOSS技能事件={}次",
                        bucket, bucket_end, count, skill_effect_in_bucket
                    );
                    if bucket_end >= last_ts {
                        break;
                    }
                    bucket = bucket_end;
                }
            }
            if !boss_skill_effect_times.is_empty() {
                let first = boss_skill_effect_times.first().unwrap().0;
                let last = boss_skill_effect_times.last().unwrap().0;
                println!(
                    "  SKILL_EFFECT 时间范围: ts={} ~ ts={} (跨度{}s)",
                    first,
                    last,
                    last - first
                );
                // 按时间段统计：每60秒一个桶
                let bucket_start = first;
                let mut bucket = bucket_start;
                println!("  [SKILL_EFFECT 按时间段分布(每60秒)]:");
                loop {
                    let bucket_end = bucket + 60;
                    let count = boss_skill_effect_times
                        .iter()
                        .filter(|(ts, _, _)| *ts >= bucket && *ts < bucket_end)
                        .count();
                    if count > 0 {
                        println!("    ts={}~{}: {}次", bucket, bucket_end, count);
                    }
                    if bucket_end >= last {
                        break;
                    }
                    bucket = bucket_end;
                }
            }
            if !boss_skill_hit_times.is_empty() {
                let first = boss_skill_hit_times.first().unwrap().0;
                let last = boss_skill_hit_times.last().unwrap().0;
                println!(
                    "  SKILL_HIT 时间范围: ts={} ~ ts={} (跨度{}s)",
                    first,
                    last,
                    last - first
                );
            }
        }
    }

    /// 提取 JCL 关键信号（简化版，用于新旧逻辑对比）
    /// 只提取 is_kill 判定所需的信号，不处理 real_boss 路径（路径 B）
    struct KillSignals {
        treasure_box_count: u32,
        boss_fight_true_seen: bool,
        boss_fight_false_seen: bool,
        boss_hp_zero_seen: bool,
        boss_death_notify_seen: bool,
        boss_face_dir_dead: bool,
        boss_face_dir_respawned: bool,
        boss_leave_scene_seen: bool,
        same_name_leave_scene_count: u32,
        clone_leave_span_sec: i64,
    }

    fn extract_kill_signals(
        jcl_path: &std::path::Path,
        boss_name: &str,
        boss_template_id: i64,
        raid_bosses: &[(String, String)],
    ) -> Option<KillSignals> {
        use std::io::BufRead;
        let file = std::fs::File::open(jcl_path).ok()?;
        let reader = std::io::BufReader::new(file);
        let gbk = encoding_rs::GBK;

        let file_boss_in_config = is_valid_boss(boss_name, raid_bosses);

        let mut boss_dwid: i64 = 0;
        let mut boss_fight_true_seen = false;
        let mut boss_fight_false_seen = false;
        let mut boss_hp_zero_seen = false;
        let mut boss_death_notify_seen = false;
        let mut boss_face_dir_dead = false;
        let mut boss_face_dir_respawned = false;
        let mut boss_leave_scene_seen = false;
        let mut treasure_box_count: u32 = 0;
        let mut same_name_dwids: std::collections::HashSet<i64> = std::collections::HashSet::new();
        let mut same_name_leave_scene_count: u32 = 0;
        let mut first_clone_leave_ms: i64 = 0;
        let mut last_clone_leave_ms: i64 = 0;

        for line in reader.split(b'\n') {
            let line_bytes = line.ok()?;
            let mut parts: Vec<&[u8]> = Vec::with_capacity(6);
            let mut start = 0;
            for (i, &b) in line_bytes.iter().enumerate() {
                if b == b'\t' {
                    parts.push(&line_bytes[start..i]);
                    start = i + 1;
                    if parts.len() >= 5 {
                        break;
                    }
                }
            }
            if parts.len() >= 5 {
                parts.push(&line_bytes[start..]);
            }
            if parts.len() < 6 {
                continue;
            }

            let event_type: u8 = match std::str::from_utf8(parts[4])
                .ok()
                .and_then(|s| s.parse().ok())
            {
                Some(t) => t,
                None => continue,
            };
            if event_type != 1
                && event_type != 7
                && event_type != 8
                && event_type != 9
                && event_type != 28
            {
                continue;
            }

            let timestamp_sec: i64 = match std::str::from_utf8(parts[2])
                .ok()
                .and_then(|s| s.parse().ok())
            {
                Some(t) => t,
                None => continue,
            };

            let lua_str = gbk.decode(parts[5]).0;
            let lua_trimmed = lua_str.trim();
            let lua_inner = lua_trimmed
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .unwrap_or(lua_trimmed);
            let fields: Vec<&str> = lua_inner.split(',').collect();

            match event_type {
                1 => {
                    if !fields.is_empty() {
                        let bfight = fields[0].trim() == "true";
                        if raid_bosses.is_empty() && bfight {
                            boss_fight_true_seen = true;
                        }
                    }
                }
                8 => {
                    if fields.len() < 3 {
                        continue;
                    }
                    let dwid: i64 = fields[0].trim().parse().unwrap_or(0);
                    let name = fields[1].trim();
                    let template_id: i64 = fields[2].trim().parse().unwrap_or(0);
                    let name_trimmed = name.trim_matches('"');

                    if boss_dwid == 0 && boss_template_id != 0 && template_id == boss_template_id {
                        boss_dwid = dwid;
                    }

                    // 同名 NPC（分身/幻影）
                    if file_boss_in_config && name_trimmed == boss_name {
                        same_name_dwids.insert(dwid);
                    }

                    // 宝箱检测
                    if name_trimmed.ends_with("宝箱") {
                        let prefix_len = name_trimmed.len() - "宝箱".len();
                        let prefix = &name_trimmed[..prefix_len];
                        for (_bid, bname) in raid_bosses {
                            if prefix == *bname {
                                treasure_box_count += 1;
                                break;
                            }
                        }
                        if raid_bosses.is_empty()
                            && !boss_name.is_empty()
                            && prefix.contains(boss_name)
                        {
                            treasure_box_count += 1;
                        }
                    }

                    // face_dir 追踪
                    if boss_dwid != 0 && dwid == boss_dwid && fields.len() >= 8 {
                        let face_dir: i64 = fields[7].trim().parse().unwrap_or(0);
                        if face_dir == 192 {
                            boss_face_dir_dead = true;
                        } else if face_dir == 0 && boss_face_dir_dead {
                            boss_face_dir_respawned = true;
                        }
                    }
                }
                9 => {
                    if fields.len() < 3 {
                        continue;
                    }
                    let dwid: i64 = fields[0].trim().parse().unwrap_or(0);
                    let bfight = fields[1].trim() == "true";
                    let hp: f64 = fields[2].trim().parse().unwrap_or(-1.0);
                    if same_name_dwids.contains(&dwid) || dwid == boss_dwid {
                        if bfight {
                            boss_fight_true_seen = true;
                        } else {
                            boss_fight_false_seen = true;
                        }
                        if hp == 0.0 {
                            boss_hp_zero_seen = true;
                        }
                    }
                }
                28 => {
                    if fields.is_empty() {
                        continue;
                    }
                    let dead_dwid: i64 = fields[0].trim().parse().unwrap_or(0);
                    if same_name_dwids.contains(&dead_dwid) || dead_dwid == boss_dwid {
                        boss_death_notify_seen = true;
                    }
                }
                7 => {
                    if fields.is_empty() {
                        continue;
                    }
                    let dwid: i64 = fields[0].trim().parse().unwrap_or(0);
                    if dwid == boss_dwid {
                        boss_leave_scene_seen = true;
                    } else if same_name_dwids.contains(&dwid) {
                        same_name_leave_scene_count += 1;
                        let ts_ms = timestamp_sec * 1000;
                        if first_clone_leave_ms == 0 {
                            first_clone_leave_ms = ts_ms;
                        }
                        last_clone_leave_ms = ts_ms;
                    }
                }
                _ => {}
            }
        }

        let clone_leave_span_sec = if first_clone_leave_ms > 0 {
            (last_clone_leave_ms - first_clone_leave_ms) / 1000
        } else {
            0
        };

        Some(KillSignals {
            treasure_box_count,
            boss_fight_true_seen,
            boss_fight_false_seen,
            boss_hp_zero_seen,
            boss_death_notify_seen,
            boss_face_dir_dead,
            boss_face_dir_respawned,
            boss_leave_scene_seen,
            same_name_leave_scene_count,
            clone_leave_span_sec,
        })
    }

    /// 计算新旧 is_kill
    /// use_new=true 用新逻辑（!respawned），use_new=false 用旧逻辑（span>=120）
    fn eval_is_kill_with_signals(s: &KillSignals, use_new: bool) -> bool {
        let treasure_ok = s.treasure_box_count > 0;
        let has_death_sign =
            s.boss_death_notify_seen || s.boss_hp_zero_seen || s.boss_face_dir_dead;
        let no_respawn = !s.boss_face_dir_respawned;

        let clone_leave_signal = if use_new {
            s.same_name_leave_scene_count > 0 && has_death_sign && no_respawn
        } else {
            s.same_name_leave_scene_count > 0 && s.clone_leave_span_sec >= 120 && has_death_sign
        };

        let bfight_false_is_kill = s.boss_fight_false_seen && !s.boss_leave_scene_seen;
        let leave_scene_is_kill = s.boss_leave_scene_seen
            && !s.boss_fight_false_seen
            && no_respawn
            && s.boss_face_dir_dead;

        let death_ok = s.boss_fight_true_seen
            && (s.boss_death_notify_seen
                || s.boss_hp_zero_seen
                || bfight_false_is_kill
                || clone_leave_signal
                || leave_scene_is_kill);

        treasure_ok || death_ok
    }

    /// 一致性测试：扫描所有 JCL，对比新旧 clone_leave_signal 逻辑的 is_kill 判定
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_consistency_old_vs_new -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_consistency_old_vs_new() {
        let conn = crate::db::init_db().expect("初始化数据库失败");
        let raids = load_raids_with_bosses(&conn).expect("load_raids_with_bosses 失败");

        let game_dir = crate::mingyi::drop_scanner::get_game_directory()
            .unwrap_or_else(|_| r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd".to_string());
        let game_path = std::path::PathBuf::from(&game_dir);
        let accounts_base = game_path.join(crate::mingyi::drop_scanner::MINGYI_ACCOUNTS_BASE_PATH);

        let account_dirs: Vec<std::fs::DirEntry> = std::fs::read_dir(&accounts_base)
            .expect("读取账号目录失败")
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_type().map(|t| t.is_dir()).unwrap_or(false)
                    && e.file_name().to_string_lossy().contains("@zhcn_hd")
            })
            .collect();

        let mut total = 0usize;
        let mut changed = 0usize;
        let mut old_kill_new_false = 0usize; // 旧误判为击杀，新修正为拉托
        let mut old_false_new_kill = 0usize; // 旧漏判，新识别为击杀
        let mut by_boss: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut details: Vec<(String, String, bool, bool, KillSignals)> = Vec::new();

        for acc_dir in &account_dirs {
            let acc_name = acc_dir.file_name().to_string_lossy().to_string();
            let jcl_files = match scan_jcl_files(&acc_dir.path(), 0, 0, 0) {
                Ok(f) => f,
                Err(_) => continue,
            };
            if jcl_files.is_empty() {
                continue;
            }

            for jcl in &jcl_files {
                let raid_entry = match_raid_name(&jcl.raid_display_name, &raids);
                if raid_entry.is_none() {
                    continue;
                }
                let raid_bosses = raid_entry.unwrap().bosses.clone();

                let full_path = acc_dir
                    .path()
                    .join("userdata")
                    .join("combat_logs")
                    .join(&jcl.file_name);

                total += 1;

                let signals = match extract_kill_signals(
                    &full_path,
                    &jcl.boss_name,
                    jcl.boss_id,
                    &raid_bosses,
                ) {
                    Some(s) => s,
                    None => continue,
                };

                let old_kill = eval_is_kill_with_signals(&signals, false);
                let new_kill = eval_is_kill_with_signals(&signals, true);

                if old_kill != new_kill {
                    changed += 1;
                    if old_kill && !new_kill {
                        old_kill_new_false += 1;
                    } else {
                        old_false_new_kill += 1;
                    }
                    *by_boss.entry(jcl.boss_name.clone()).or_insert(0) += 1;
                    details.push((
                        acc_name.clone(),
                        jcl.file_name.clone(),
                        old_kill,
                        new_kill,
                        signals,
                    ));
                }
            }
        }

        println!("\n=== JCL is_kill 新旧逻辑一致性报告 ===");
        println!("总 JCL 文件数: {}", total);
        println!("判定变化文件数: {}", changed);
        println!(
            "  旧=True->新=False (旧误判为击杀，新修正): {}",
            old_kill_new_false
        );
        println!("  旧=False->新=True (新逻辑多识别): {}", old_false_new_kill);

        if !by_boss.is_empty() {
            println!("\n按 BOSS 分类变化数:");
            let mut sorted: Vec<_> = by_boss.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(b.0));
            for (name, count) in &sorted {
                println!("  {} : {} 个", name, count);
            }
        }

        if !details.is_empty() {
            println!("\n=== 不一致详情 ===");
            let mut report = String::new();
            report.push_str("=== JCL is_kill 新旧逻辑一致性报告 ===\n");
            report.push_str(&format!("总 JCL 文件数: {}\n", total));
            report.push_str(&format!("判定变化文件数: {}\n", changed));
            report.push_str(&format!(
                "  旧=True->新=False (旧误判为击杀，新修正): {}\n",
                old_kill_new_false
            ));
            report.push_str(&format!(
                "  旧=False->新=True (新逻辑多识别): {}\n",
                old_false_new_kill
            ));
            report.push_str("\n按 BOSS 分类变化数:\n");
            let mut sorted: Vec<_> = by_boss.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(b.0));
            for (name, count) in &sorted {
                report.push_str(&format!("  {} : {} 个\n", name, count));
            }
            report.push_str("\n=== 不一致详情 ===\n");
            for (acc, file, old_k, new_k, s) in &details {
                let line = format!("\n[{}] {}\n  信号: hp0={} death={} face192={} respawn={} box={} fight_false={} leave={} clone={} span={}s\n  旧 IS_KILL={} -> 新 IS_KILL={}\n",
                    acc, file,
                    s.boss_hp_zero_seen, s.boss_death_notify_seen, s.boss_face_dir_dead,
                    s.boss_face_dir_respawned, s.treasure_box_count,
                    s.boss_fight_false_seen, s.boss_leave_scene_seen,
                    s.same_name_leave_scene_count, s.clone_leave_span_sec,
                    old_k, new_k);
                report.push_str(&line);
                print!("{}", line);
            }
            let report_path = std::env::temp_dir().join("jcl_consistency_report.txt");
            std::fs::write(&report_path, &report).expect("写入报告失败");
            println!("\n报告已写入: {}", report_path.display());
        } else {
            println!("\n*** 所有 JCL 新旧逻辑完全一致 ***");
        }
    }

    /// 复核路径场景：扫描区间上界恰为下一条 JCL（开区间把它排除），
    /// 必须依赖调用方传入的 known_next_jcl_time 才能识别"副本已切换"。
    /// 时间戳取自 2026-09-13 实机记录：九老洞 20:07:44~20:19:05，下一条 JCL 为 20:25:29。
    #[test]
    fn test_resolve_next_jcl_time_falls_back_to_known_switch_point() {
        let scanned = vec![
            1789301264000, // 20:07:44 魏华
            1789301378000, // 20:09:38 钟不归
            1789301513000, // 20:11:53 新月卫
            1789301544000, // 20:12:24 岑伤
            1789301670000, // 20:14:30 鬼筹
            1789301803000, // 20:16:43 麒麟
            1789301945000, // 20:19:05 暗梦仙体（本实例最后一个 JCL）
        ];
        let last_jcl_time = 1789301945000;
        let known = Some(1789302329000); // 20:25:29 勒齐那，等于 scan_end_ms，被开区间排除
        assert_eq!(
            resolve_next_jcl_time(&scanned, last_jcl_time, known),
            Some(1789302329000)
        );
    }

    /// 批量路径场景：区间内即可观察到后续副本的 JCL，优先采用扫描结果
    #[test]
    fn test_resolve_next_jcl_time_prefers_scanned_timestamp() {
        let scanned = vec![1000, 2000, 3500];
        assert_eq!(
            resolve_next_jcl_time(&scanned, 2000, Some(9999)),
            Some(3500)
        );
    }

    /// known_next_jcl_time 不晚于 last_jcl_time 时不生效（守卫），避免误判其他实例
    #[test]
    fn test_resolve_next_jcl_time_ignores_stale_known() {
        let scanned = vec![1000, 2000];
        assert_eq!(resolve_next_jcl_time(&scanned, 2000, Some(2000)), None);
        assert_eq!(resolve_next_jcl_time(&scanned, 2000, Some(1500)), None);
    }

    /// 无后续 JCL（最后一个实例）→ None，交由进程退出/角色离线/时间兜底等条件判定
    #[test]
    fn test_resolve_next_jcl_time_none_without_switch() {
        let scanned = vec![1000, 2000];
        assert_eq!(resolve_next_jcl_time(&scanned, 2000, None), None);
    }

    /// 构造"进行中"的测试副本实例：last_jcl_time 为 5 分钟前，
    /// 不会触发 6 小时时间兜底，也不会触发无 BOSS 配置副本的 30 分钟静默兜底
    fn build_incomplete_scan_raid_instance() -> RaidInstance {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        RaidInstance {
            account_id: "test_account".to_string(),
            raid_display_name: "测试副本".to_string(),
            map_id: 0,
            start_time: now_ms - 3_600_000,
            end_time: now_ms - 300_000,
            last_jcl_time: now_ms - 300_000,
            bosses_killed: vec![],
            jcl_files: vec![],
            jcl_boss_names: vec![],
            boss_kill_count: 0,
            first_gold_time: now_ms - 3_600_000,
        }
    }

    /// 验证无底薪 + 收入命中 + 已有掉落分配 → 立即判定完成 (pending)
    #[test]
    fn test_is_raid_complete_income_hit_with_drops_pending() {
        let instance = build_incomplete_scan_raid_instance();
        let empty_bosses: Vec<(String, String)> = vec![];
        assert!(is_raid_complete(
            &instance,
            &empty_bosses,
            false, // 无底薪
            true,  // jx3_running
            true,  // role_online
            false, // has_next_jcl
            true,  // income_matched
            true,  // has_drops
        ));
    }

    /// 验证有分配但收入未命中（老一刚分配工资未发，或新 JCL 更新 last_jcl 后旧收入不再匹配）
    /// → 保持 scanning，不误判完成
    #[test]
    fn test_is_raid_complete_drops_without_income_stays_scanning() {
        let instance = build_incomplete_scan_raid_instance();
        let empty_bosses: Vec<(String, String)> = vec![];
        assert!(!is_raid_complete(
            &instance,
            &empty_bosses,
            false,
            true,
            true,
            false,
            false, // income_matched = false
            true,  // has_drops = true
        ));
    }

    /// 验证收入命中但无任何分配记录 → 保持 scanning（不因误命中收入提前完成）
    #[test]
    fn test_is_raid_complete_income_hit_without_drops_stays_scanning() {
        let instance = build_incomplete_scan_raid_instance();
        let empty_bosses: Vec<(String, String)> = vec![];
        assert!(!is_raid_complete(
            &instance,
            &empty_bosses,
            false,
            true,
            true,
            false,
            true,  // income_matched
            false, // has_drops = false
        ));
    }

    /// 回归保护：有底薪时底薪条件恒优先，不受新增 income_matched 参数影响
    #[test]
    fn test_is_raid_complete_salary_flow_unchanged() {
        let instance = build_incomplete_scan_raid_instance();
        let empty_bosses: Vec<(String, String)> = vec![];
        assert!(is_raid_complete(
            &instance,
            &empty_bosses,
            true, // 有底薪 → 条件 2 直接判定完成
            true,
            true,
            false,
            false, // income_matched = false
            false, // has_drops = false
        ));
    }

    /// 无 BOSS 配置的副本：最后一条 JCL 静默超过 30 分钟 → 判定该场次已结束。
    ///
    /// 回归来源：10人普通尘归海·巨冥湾没有 raid_bosses 配置，条件 1 永远不成立；
    /// 副本打完时既无底薪、无掉落、无收入，角色又还在线（在城里做日常），
    /// 记录会一直停在 scanning，只能靠手动「扫描本周」或 6 小时兜底结束。
    #[test]
    fn test_is_raid_complete_no_boss_config_inactive_jcl_pending() {
        let mut instance = build_incomplete_scan_raid_instance();
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        instance.last_jcl_time = now_ms - 31 * 60 * 1000;
        let empty_bosses: Vec<(String, String)> = vec![];
        assert!(is_raid_complete(
            &instance,
            &empty_bosses,
            false, // 无底薪
            true,  // jx3_running
            true,  // role_online（角色仍在线也要收尾）
            false, // has_next_jcl
            false, // income_matched
            false, // has_drops
        ));
    }

    /// 无 BOSS 配置的副本：最后一条 JCL 仍在 30 分钟内 → 保持扫描中，不提前收尾。
    #[test]
    fn test_is_raid_complete_no_boss_config_recent_jcl_stays_scanning() {
        let instance = build_incomplete_scan_raid_instance();
        let empty_bosses: Vec<(String, String)> = vec![];
        assert!(!is_raid_complete(
            &instance,
            &empty_bosses,
            false,
            true,
            true,
            false,
            false,
            false,
        ));
    }

    /// 有 BOSS 配置的副本不受「无配置静默兜底」影响：
    /// 首领没清完且角色在线时仍保持 scanning，避免把进行中的副本提前结束。
    #[test]
    fn test_is_raid_complete_configured_bosses_ignore_inactive_fallback() {
        let mut instance = build_incomplete_scan_raid_instance();
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        instance.last_jcl_time = now_ms - 31 * 60 * 1000;
        instance.bosses_killed = vec!["首领甲".to_string()];
        let raid_bosses = vec![
            ("boss_1".to_string(), "首领甲".to_string()),
            ("boss_2".to_string(), "首领乙".to_string()),
        ];
        assert!(!is_raid_complete(
            &instance,
            &raid_bosses,
            false,
            true,
            true,
            false,
            false,
            false,
        ));
    }

    /// 同一个首领被重复击杀时，条数够多也不等于全通。
    ///
    /// 回归来源：历史上按「击杀条数 ≥ 配置首领数」判定，只清了 3 个首领的副本
    /// 因为重复击打同一个首领凑够 5 条也被判成整场完成。
    #[test]
    fn test_is_raid_complete_ignores_duplicate_boss_kills() {
        let mut instance = build_incomplete_scan_raid_instance();
        // 配置 3 个首领，实际只打了 2 个，但其中第一个被反复打了 4 次
        instance.bosses_killed = vec![
            "首领甲".to_string(),
            "首领甲".to_string(),
            "首领甲".to_string(),
            "首领甲".to_string(),
            "首领乙".to_string(),
        ];
        let raid_bosses = vec![
            ("boss_1".to_string(), "首领甲".to_string()),
            ("boss_2".to_string(), "首领乙".to_string()),
            ("boss_3".to_string(), "首领丙".to_string()),
        ];
        assert!(
            !is_raid_complete(
                &instance,
                &raid_bosses,
                false, // 无底薪
                true,  // jx3_running
                true,  // role_online
                false, // has_next_jcl
                false, // income_matched
                false, // has_drops
            ),
            "还有首领没清，不能因为重复击杀凑够条数就算全通"
        );
    }

    /// 同一个首领重复击杀但配置首领确实全清 → 仍然判定完成。
    #[test]
    fn test_is_raid_complete_when_all_bosses_killed_with_duplicates() {
        let mut instance = build_incomplete_scan_raid_instance();
        instance.bosses_killed = vec![
            "首领甲".to_string(),
            "首领甲".to_string(),
            "首领乙".to_string(),
            "首领丙".to_string(),
        ];
        let raid_bosses = vec![
            ("boss_1".to_string(), "首领甲".to_string()),
            ("boss_2".to_string(), "首领乙".to_string()),
            ("boss_3".to_string(), "首领丙".to_string()),
        ];
        assert!(is_raid_complete(
            &instance,
            &raid_bosses,
            false,
            true,
            true,
            false,
            false,
            false,
        ));
    }

    // ---- upsert_raid_drop_record 手工守卫分条回归测试 ----

    /// 构造 upsert 测试用的副本实例：map_id=0 跳过掉落分类网络请求。
    fn build_upsert_test_instance(
        account_id: &str,
        raid_display_name: &str,
        start_time: i64,
    ) -> RaidInstance {
        RaidInstance {
            account_id: account_id.to_string(),
            raid_display_name: raid_display_name.to_string(),
            map_id: 0,
            start_time,
            end_time: start_time + 1_800_000,
            last_jcl_time: start_time + 1_800_000,
            bosses_killed: vec![],
            jcl_files: vec![],
            jcl_boss_names: vec![],
            boss_kill_count: 0,
            first_gold_time: start_time,
        }
    }

    /// 插入一条 confirmed 手工记录；`boss_names` 为 None 时模拟无首领信息的老记录。
    fn insert_confirmed_manual_record(
        conn: &rusqlite::Connection,
        account_id: &str,
        role_id: &str,
        record_id: &str,
        raid_full_name: &str,
        record_date: i64,
        boss_names: Option<&[&str]>,
    ) {
        let now = chrono::Local::now().to_rfc3339();
        let bosses: Vec<String> = boss_names
            .map(|names| names.iter().map(|n| n.to_string()).collect())
            .unwrap_or_default();
        let data = serde_json::json!({
            "id": record_id,
            "accountId": account_id,
            "roleId": role_id,
            "roleName": "少年白了发",
            "server": "测试服",
            "raidName": raid_full_name,
            "date": record_date,
            "type": "raid",
            "source": "manual",
            "status": "confirmed",
            "goldIncome": 0,
            "bossNames": bosses,
        })
        .to_string();
        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, drops, jcl_files, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'raid', 'manual', 'confirmed', '[]', '[]', ?7, ?7)",
            sql_params![record_id, data, raid_full_name, account_id, role_id, record_date, now],
        )
        .expect("应写入 confirmed 手工记录");
    }

    /// 插入一条带 jcl_files 覆盖证据的 confirmed 手工记录（模拟从自动记录确认而来的记录）。
    #[allow(clippy::too_many_arguments)]
    fn insert_confirmed_manual_record_with_jcl(
        conn: &rusqlite::Connection,
        account_id: &str,
        role_id: &str,
        record_id: &str,
        raid_full_name: &str,
        record_date: i64,
        boss_names: Option<&[&str]>,
        jcl_files: &[&str],
    ) {
        let now = chrono::Local::now().to_rfc3339();
        let bosses: Vec<String> = boss_names
            .map(|names| names.iter().map(|n| n.to_string()).collect())
            .unwrap_or_default();
        let data = serde_json::json!({
            "id": record_id,
            "accountId": account_id,
            "roleId": role_id,
            "roleName": "少年白了发",
            "server": "测试服",
            "raidName": raid_full_name,
            "date": record_date,
            "type": "raid",
            "source": "manual",
            "status": "confirmed",
            "goldIncome": 0,
            "bossNames": bosses,
        })
        .to_string();
        let jcl_json =
            serde_json::to_string(&jcl_files.iter().map(|f| f.to_string()).collect::<Vec<_>>())
                .expect("jcl_files 应可序列化");
        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, drops, jcl_files, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'raid', 'manual', 'confirmed', '[]', ?7, ?8, ?8)",
            sql_params![record_id, data, raid_full_name, account_id, role_id, record_date, jcl_json, now],
        )
        .expect("应写入带 jcl_files 的 confirmed 手工记录");
    }

    /// 手工新增风格的确认记录（无 jclFiles，可指定 created_at）：用于手工记录跳过回归测试。
    #[allow(clippy::too_many_arguments)]
    fn insert_confirmed_manual_record_with_created_at(
        conn: &rusqlite::Connection,
        account_id: &str,
        role_id: &str,
        record_id: &str,
        raid_full_name: &str,
        record_date: i64,
        boss_names: Option<&[&str]>,
        created_at: &str,
    ) {
        let bosses: Vec<String> = boss_names
            .map(|names| names.iter().map(|n| n.to_string()).collect())
            .unwrap_or_default();
        let data = serde_json::json!({
            "id": record_id,
            "accountId": account_id,
            "roleId": role_id,
            "roleName": "少年白了发",
            "server": "测试服",
            "raidName": raid_full_name,
            "date": record_date,
            "type": "raid",
            "source": "manual",
            "status": "confirmed",
            "goldIncome": 0,
            "bossNames": bosses,
        })
        .to_string();
        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, drops, jcl_files, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'raid', 'manual', 'confirmed', '[]', '[]', ?7, ?7)",
            sql_params![record_id, data, raid_full_name, account_id, role_id, record_date, created_at],
        )
        .expect("应写入无 jclFiles 的 confirmed 手工记录");
    }

    /// 前端「新增记录」风格的确认记录：jcl_files / created_at 均为 NULL，
    /// 用于回归「CD 检查按 String 读取导致整行被丢弃」。
    fn insert_confirmed_manual_record_without_timestamps(
        conn: &rusqlite::Connection,
        account_id: &str,
        role_id: &str,
        record_id: &str,
        raid_full_name: &str,
        record_date: i64,
        boss_names: Option<&[&str]>,
    ) {
        let bosses: Vec<String> = boss_names
            .map(|names| names.iter().map(|n| n.to_string()).collect())
            .unwrap_or_default();
        let data = serde_json::json!({
            "id": record_id,
            "accountId": account_id,
            "roleId": role_id,
            "roleName": "少年白了发",
            "server": "测试服",
            "raidName": raid_full_name,
            "date": record_date,
            "type": "raid",
            "source": "manual",
            "status": "confirmed",
            "goldIncome": 0,
            "bossNames": bosses,
        })
        .to_string();
        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, drops)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'raid', 'manual', 'confirmed', '[]')",
            sql_params![record_id, data, raid_full_name, account_id, role_id, record_date],
        )
        .expect("应写入 jcl_files/created_at 为 NULL 的 confirmed 手工记录");
    }

    /// 带 incomeTime（工资发放时间，秒）的确认记录：用于「工资终结点」回归测试。
    #[allow(clippy::too_many_arguments)]
    fn insert_confirmed_manual_record_with_income_time(
        conn: &rusqlite::Connection,
        account_id: &str,
        role_id: &str,
        record_id: &str,
        raid_full_name: &str,
        record_date: i64,
        boss_names: Option<&[&str]>,
        jcl_files: &[&str],
        income_time_sec: i64,
    ) {
        let now = chrono::Local::now().to_rfc3339();
        let bosses: Vec<String> = boss_names
            .map(|names| names.iter().map(|n| n.to_string()).collect())
            .unwrap_or_default();
        let data = serde_json::json!({
            "id": record_id,
            "accountId": account_id,
            "roleId": role_id,
            "roleName": "少年白了发",
            "server": "测试服",
            "raidName": raid_full_name,
            "date": record_date,
            "type": "raid",
            "source": "manual",
            "status": "confirmed",
            "goldIncome": 0,
            "bossNames": bosses,
            "incomeTime": income_time_sec,
        })
        .to_string();
        let jcl_json =
            serde_json::to_string(&jcl_files.iter().map(|f| f.to_string()).collect::<Vec<_>>())
                .expect("jcl_files 应可序列化");
        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, drops, jcl_files, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'raid', 'manual', 'confirmed', '[]', ?7, ?8, ?8)",
            sql_params![record_id, data, raid_full_name, account_id, role_id, record_date, jcl_json, now],
        )
        .expect("应写入带 incomeTime 的 confirmed 手工记录");
    }

    /// 以固定参数直调 `upsert_raid_drop_record`，可变项仅收入 / 首领 / JCL 列表。
    #[allow(clippy::too_many_arguments)]
    fn run_upsert_with(
        conn: &rusqlite::Connection,
        instance: &RaidInstance,
        role_id: &str,
        jcl_files: &[String],
        gold_income: i64,
        boss_names: &[String],
    ) {
        run_upsert_with_income_time(
            conn,
            instance,
            role_id,
            jcl_files,
            gold_income,
            None,
            boss_names,
        );
    }

    fn run_upsert_with_income_time(
        conn: &rusqlite::Connection,
        instance: &RaidInstance,
        role_id: &str,
        jcl_files: &[String],
        gold_income: i64,
        income_time_sec: Option<i64>,
        boss_names: &[String],
    ) {
        run_upsert_with_salary_records(
            conn,
            instance,
            role_id,
            jcl_files,
            gold_income,
            income_time_sec,
            boss_names,
            &[],
        );
    }

    /// 同 `run_upsert_with_income_time`，但可传入预加载的 chatlog 记录，
    /// 供归属判定检查候选与实例之间是否有底薪播报。
    #[allow(clippy::too_many_arguments)]
    fn run_upsert_with_salary_records(
        conn: &rusqlite::Connection,
        instance: &RaidInstance,
        role_id: &str,
        jcl_files: &[String],
        gold_income: i64,
        income_time_sec: Option<i64>,
        boss_names: &[String],
        preloaded_records: &[ChatlogRecord],
    ) {
        let raid_full_name = &instance.raid_display_name;
        let raid_name = raid_full_name
            .trim_start_matches("10人普通")
            .trim_start_matches("25人普通")
            .trim_start_matches("25人英雄")
            .to_string();
        upsert_raid_drop_record(
            conn,
            instance,
            &[],
            &HashMap::new(),
            &[],
            boss_names,
            &Some(role_id.to_string()),
            "少年白了发",
            "测试服",
            "电信区",
            &raid_name,
            raid_full_name,
            gold_income,
            income_time_sec,
            &[],
            false,
            0,
            jcl_files,
            "pending",
            preloaded_records,
        )
        .expect("upsert 应成功");
    }

    /// 插入一条 pending 自动记录（模拟历史扫描写入的结果）。
    #[allow(clippy::too_many_arguments)]
    fn insert_pending_auto_record(
        conn: &rusqlite::Connection,
        account_id: &str,
        role_id: &str,
        record_id: &str,
        raid_full_name: &str,
        record_date: i64,
        gold_income: i64,
        income_time_sec: Option<i64>,
        jcl_files: &[&str],
        drops: &[&str],
    ) {
        let now = chrono::Local::now().to_rfc3339();
        let raid_name = raid_full_name
            .trim_start_matches("10人普通")
            .trim_start_matches("25人普通")
            .trim_start_matches("25人英雄")
            .to_string();
        let data = serde_json::json!({
            "id": record_id,
            "accountId": account_id,
            "roleId": role_id,
            "roleName": "少年白了发",
            "server": "测试服",
            "raidName": raid_full_name,
            "date": record_date,
            "type": "raid",
            "source": "auto",
            "status": "pending",
            "goldIncome": gold_income,
            "incomeTime": income_time_sec,
            "incomeCandidates": [],
            "incomeSelection": if gold_income > 0 {
                "automatic-single-candidate"
            } else {
                "none"
            },
            "bossNames": [],
            "drops": drops,
            "jclFiles": jcl_files,
        })
        .to_string();
        let jcl_json =
            serde_json::to_string(&jcl_files.iter().collect::<Vec<_>>()).expect("jcl 应可序列化");
        let drops_json =
            serde_json::to_string(&drops.iter().collect::<Vec<_>>()).expect("drops 应可序列化");
        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, drops, jcl_files, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'raid', 'auto_scan', 'pending', ?7, ?8, ?9, ?9)",
            sql_params![
                record_id,
                data,
                raid_name,
                account_id,
                role_id,
                record_date,
                drops_json,
                jcl_json,
                now
            ],
        )
        .expect("应写入 pending 自动记录");
    }

    fn record_count(conn: &rusqlite::Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM records", [], |row| row.get(0))
            .expect("records 计数查询应成功")
    }

    fn pending_count(conn: &rusqlite::Connection) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM records WHERE status = 'pending' AND source = 'auto_scan'",
            [],
            |row| row.get(0),
        )
        .expect("pending 计数查询应成功")
    }

    /// 无特殊掉落时标题使用副本开始时间（本地时区 "YYYY-MM-DD HH:MM"），而非扫描时刻。
    ///
    /// 回归来源：2026-12-08 用户反馈 13:03 打的 10人洛阳之战，标题却显示
    /// 「自动扫描记录 - 2026-12-08T21:58:12」（扫描发生在副本结束数小时后），
    /// 被误认为记录时间错误。record_date 本身一直是准确的副本起点。
    #[test]
    fn test_upsert_notes_fallback_uses_instance_start_time() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        let instance = build_upsert_test_instance(&account_id, "10人普通洛阳之战", start_time);
        let jcl_files = vec!["boss-1.jcl".to_string()];

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            0,
            &["史朝义".to_string()],
        );

        let notes: String = conn
            .query_row(
                "SELECT json_extract(data, '$.notes') FROM records WHERE status = 'pending'",
                [],
                |row| row.get(0),
            )
            .expect("应能读取 pending 记录的 notes");
        let expected_start = chrono::DateTime::from_timestamp_millis(start_time)
            .expect("测试时间戳应合法")
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
        assert_eq!(
            notes,
            format!("自动扫描记录 - {}", expected_start),
            "无特殊掉落时标题应为副本开始时间，而非扫描时刻"
        );
        assert!(
            !notes.contains('T'),
            "标题不应包含 RFC3339 扫描时刻（如 2026-...T21:58:12）: {}",
            notes
        );
    }

    /// 已有手工确认记录（1-5 打完）+ 单 JCL 重复打 5 且有 12000 金分账 → 单独建一条 pending。
    ///
    /// 回归来源：重复打同一个首领只会产生一场战斗日志，旧守卫无条件把整段并进手工记录，
    /// 那一场分到的金就丢了。
    #[test]
    fn test_upsert_builds_record_for_repeated_boss_kill_with_income() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        insert_confirmed_manual_record(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "10人普通洛阳之战",
            start_time,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆", "史朝义"]),
        );
        let instance = build_upsert_test_instance(&account_id, "10人普通洛阳之战", start_time);
        let jcl_files = vec!["boss-1-again.jcl".to_string()];

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            12_000,
            &["史朝义".to_string()],
        );

        assert_eq!(
            record_count(&conn),
            2,
            "重复击杀但有收入时应单独建档，否则这笔收入会跟着被合并掉"
        );
        assert_eq!(pending_count(&conn), 1, "单独建档的记录应为 pending 状态");
    }

    /// 同场景但无收入 → 合并跳过，不建多余待确认。
    #[test]
    fn test_upsert_merges_repeated_boss_kill_without_income() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        insert_confirmed_manual_record(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "10人普通洛阳之战",
            start_time,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆", "史朝义"]),
        );
        let instance = build_upsert_test_instance(&account_id, "10人普通洛阳之战", start_time);
        let jcl_files = vec!["boss-1-again.jcl".to_string()];

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            0,
            &["史朝义".to_string()],
        );

        assert_eq!(
            record_count(&conn),
            1,
            "重复击杀已确认首领且无收入时应合并，不再新增记录"
        );
    }

    /// live 轮询更新 pending 记录时不得覆盖先前写入的证据：jclFiles/bossIds/bossNames
    /// 取并集、date 与 record_date 取更早值。
    ///
    /// 回归来源：2026-12-02 唐枫漠，pending 起点 22:34:36（突利和顺）被 live 扫描
    /// 以 22:42:30（田承嗣）重建覆盖，jclFiles 被收窄为后段文件，老一证据丢失。
    #[test]
    fn test_upsert_update_merges_pending_evidence_fields() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let first_start = 1_700_000_000_000_i64;
        let second_start = first_start + 480_000;
        let record_id = Uuid::new_v4().to_string();
        let now = chrono::Local::now().to_rfc3339();
        let old_jcl = "2026-12-02-22-34-36-10人普通洛阳之战(835)-突利和顺(139306).jcl";
        let new_jcl = "2026-12-02-22-42-30-10人普通洛阳之战(835)-田承嗣(139329).jcl";
        let old_data = serde_json::json!({
            "id": record_id,
            "accountId": account_id,
            "roleId": role_id,
            "roleName": "少年白了发",
            "server": "测试服",
            "raidName": "10人普通洛阳之战",
            "date": first_start,
            "type": "raid",
            "source": "auto",
            "status": "pending",
            "goldIncome": 0,
            "bossIds": ["luoyangzhizhan_1"],
            "bossNames": ["突利和顺"],
            "jclFiles": [old_jcl],
        })
        .to_string();
        conn.execute(
            "INSERT INTO records (id, data, raid_name, account_id, role_id, record_date, record_type, source, status, drops, jcl_files, created_at, updated_at)
             VALUES (?1, ?2, '洛阳之战', ?3, ?4, ?5, 'raid', 'auto_scan', 'pending', '[]', ?6, ?7, ?7)",
            sql_params![
                record_id,
                old_data,
                account_id,
                role_id,
                first_start,
                format!("\"{old_jcl}\""),
                now
            ],
        )
        .expect("应写入带证据的 pending 记录");

        // live 扫描以更晚的战斗为起点重建实例：JCL 列表只剩新文件、首领只剩田承嗣。
        let instance = build_upsert_test_instance(&account_id, "10人普通洛阳之战", second_start);
        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &[new_jcl.to_string()],
            0,
            &["田承嗣".to_string()],
        );

        assert_eq!(record_count(&conn), 1, "更新不应新建记录");
        assert_eq!(pending_count(&conn), 1, "记录应保持 pending");
        let (data, record_date, jcl_files): (String, i64, String) = conn
            .query_row(
                "SELECT data, record_date, jcl_files FROM records WHERE id = ?1",
                params![record_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("应能读取更新后的记录");
        let value: serde_json::Value = serde_json::from_str(&data).expect("data 应为 JSON");
        assert_eq!(
            value["date"], first_start,
            "date 应保留更早的「扫描本周」起点，不被 live 重置"
        );
        assert_eq!(record_date, first_start, "record_date 列应取更早起点");
        assert_eq!(
            value["jclFiles"],
            serde_json::json!([old_jcl, new_jcl]),
            "jclFiles 应为并集，旧证据不得丢失"
        );
        let jcl_list: Vec<String> =
            serde_json::from_str(&jcl_files).expect("jcl_files 列应为 JSON 数组");
        assert_eq!(
            jcl_list,
            vec![old_jcl.to_string(), new_jcl.to_string()],
            "jcl_files 列应与 JSON 一致"
        );
        assert_eq!(
            value["bossNames"],
            serde_json::json!(["突利和顺", "田承嗣"]),
            "bossNames 应为并集"
        );
        assert_eq!(
            value["bossIds"],
            serde_json::json!(["luoyangzhizhan_1"]),
            "bossIds 应保留旧值并与新值合并"
        );
    }

    /// 记录已判定 pending 后，后续轮询即使因新增收入候选需人工核对而重算为
    /// scanning，也不得把状态回退——否则副本已结算、角色仍在线时会长期锁在
    /// 「副本进行中」。
    ///
    /// 回归来源：2026-12-13 唐宝宝 25人英雄洛阳之战，02:32 收入单候选自动入账
    /// 判 pending；02:35 第二笔整金（补贴/补发）入账后候选变 2 笔待核对，记录被
    /// 更新回 scanning，直到 02:38 角色切走才恢复 pending。
    #[test]
    fn test_upsert_keeps_pending_when_rescan_requires_income_review() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        let record_id = "auto-record-1";
        let jcl = "2026-12-13-01-16-17-25人英雄洛阳之战(836)-突利和顺(139360).jcl";
        insert_pending_auto_record(
            &conn,
            &account_id,
            &role_id,
            record_id,
            "25人英雄洛阳之战",
            start_time,
            50_000,
            None,
            &[jcl],
            &["掉落A"],
        );

        let instance = build_upsert_test_instance(&account_id, "25人英雄洛阳之战", start_time);
        upsert_raid_drop_record(
            &conn,
            &instance,
            &["掉落A".to_string()],
            &HashMap::new(),
            &[],
            &["突利和顺".to_string()],
            &Some(role_id.clone()),
            "唐宝宝",
            "梦江南",
            "电信区",
            "洛阳之战",
            "25人英雄洛阳之战",
            0,
            None,
            &[],
            true, // 收入候选需人工核对
            0,
            &[jcl.to_string()],
            "scanning",
            &[],
        )
        .expect("upsert 应成功");

        let (status, data): (String, String) = conn
            .query_row(
                "SELECT status, data FROM records WHERE id = ?1",
                params![record_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("应能读取记录");
        assert_eq!(status, "pending", "已完成记录不得回退为 scanning");
        let value: serde_json::Value = serde_json::from_str(&data).expect("data 应为 JSON");
        assert_eq!(
            value["status"], "pending",
            "data.status 也必须与表状态一致，保持 pending"
        );
    }

    /// 打完前几个首领后角色下线、记录被判 pending；重新上线继续补打剩余首领时，
    /// 应命中原记录合并证据，而不是另建一条。
    ///
    /// 回归来源：10人普通尘归海·巨冥湾打完 1-2 号后切号下线，记录会被离线判定收成
    /// pending；随后同一场 2 小时内继续补打 3-4 号，若因为记录已 pending 就新建记录，
    /// 会出现同一场副本两条记录、工资与掉落各挂一半。
    #[test]
    fn test_upsert_resume_after_offline_merges_into_existing_record() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        let jcl_1 = "2026-12-06-23-46-56-尘归海·巨冥湾(364)-钱宗龙(65012).jcl".to_string();
        let jcl_2 = "2026-12-06-23-49-37-尘归海·巨冥湾(364)-伍藏野(65346).jcl".to_string();
        let jcl_3 = "2026-12-06-23-51-19-尘归海·巨冥湾(364)-邢不僵(64856).jcl".to_string();
        let jcl_4 = "2026-12-06-23-56-08-尘归海·巨冥湾(364)-鬼首(64859).jcl".to_string();

        let instance = build_upsert_test_instance(&account_id, "10人普通尘归海·巨冥湾", start_time);
        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &[jcl_1.clone(), jcl_2.clone()],
            0,
            &["钱宗龙".to_string(), "伍藏野".to_string()],
        );
        assert_eq!(record_count(&conn), 1, "前半场应先生成一条记录");

        // 下线期间记录被离线判定收尾，重新上线后继续补打 3-4 号
        let mut resumed =
            build_upsert_test_instance(&account_id, "10人普通尘归海·巨冥湾", start_time);
        resumed.end_time = instance.end_time + 900_000;
        resumed.last_jcl_time = resumed.end_time;
        run_upsert_with(
            &conn,
            &resumed,
            &role_id,
            &[jcl_1, jcl_2, jcl_3, jcl_4],
            0,
            &[
                "钱宗龙".to_string(),
                "伍藏野".to_string(),
                "邢不僵".to_string(),
                "鬼首".to_string(),
            ],
        );

        assert_eq!(
            record_count(&conn),
            1,
            "重新上线继续补打应合并回同一条记录，不能因为中间 pending 就另建一条"
        );
        let data: String = conn
            .query_row("SELECT data FROM records", [], |row| row.get(0))
            .expect("应能读取记录 data");
        let value: serde_json::Value = serde_json::from_str(&data).expect("data 应为合法 JSON");
        assert_eq!(
            value["jclFiles"].as_array().map(|items| items.len()),
            Some(4),
            "合并后 jclFiles 应取并集，包含先打的 1-2 号与补打的 3-4 号"
        );
    }

    /// 老手工记录无首领信息时退回旧口径：单 JCL 且无收入才合并；
    /// 有到账收入时同样单独建档，收入不丢。
    #[test]
    fn test_upsert_builds_record_when_legacy_manual_record_has_income() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        insert_confirmed_manual_record(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "10人普通洛阳之战",
            start_time,
            None,
        );
        let instance = build_upsert_test_instance(&account_id, "10人普通洛阳之战", start_time);
        let jcl_files = vec!["repeat-kill.jcl".to_string()];

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            12_000,
            &["突利和顺".to_string()],
        );

        assert_eq!(
            record_count(&conn),
            2,
            "本段有到账收入，说明是独立的一场，必须单独建档"
        );
    }

    /// 老手工记录无首领信息 + 单 JCL 无收入：退回旧口径合并，不刷待确认。
    #[test]
    fn test_upsert_merges_single_jcl_without_income_for_legacy_records() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        insert_confirmed_manual_record(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "10人普通洛阳之战",
            start_time,
            None,
        );
        let instance = build_upsert_test_instance(&account_id, "10人普通洛阳之战", start_time);
        let jcl_files = vec!["repeat-kill.jcl".to_string()];

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            0,
            &["突利和顺".to_string()],
        );

        assert_eq!(record_count(&conn), 1, "无收入的单 JCL 段应合并进手工记录");
    }

    /// 手工记录带 jcl_files 且本段 JCL 全部已被覆盖时，即使有收入也按零碎证据合并。
    ///
    /// 回归来源：「扫描本周」会把 CD 窗口内的历史 JCL 重新扫一遍，已确认副本的老 JCL
    /// 与老收入被当成"重复击杀 + 分金"，每次扫描都给已确认副本重复建一条 pending，
    /// 待确认列表看起来像"已确认记录被刷回待确认"。
    #[test]
    fn test_upsert_merges_when_segment_jcl_fully_covered_by_manual_record() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        insert_confirmed_manual_record_with_jcl(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "10人普通洛阳之战",
            start_time,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆", "史朝义"]),
            &[
                "2026-11-27-20-07-38-boss-1.jcl",
                "2026-11-27-20-32-30-boss-2.jcl",
            ],
        );
        let instance = build_upsert_test_instance(&account_id, "10人普通洛阳之战", start_time);
        // 本段 JCL 是手工记录已覆盖的老证据（扫描本周重扫）
        let jcl_files = vec![
            "2026-11-27-20-07-38-boss-1.jcl".to_string(),
            "2026-11-27-20-32-30-boss-2.jcl".to_string(),
        ];

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            36_004,
            &["突利和顺".to_string(), "伊曼·寂夜".to_string()],
        );

        assert_eq!(
            record_count(&conn),
            1,
            "本段 JCL 全部已被手工记录覆盖时不应重复建档"
        );
        assert_eq!(pending_count(&conn), 0, "不应产生多余的待确认记录");
    }

    /// 同服同名角色分属不同账号时，必须按账号目录名精确消歧。
    /// 回归来源：两个账号都有「戏鲤」，副本身份被映射到另一个账号，
    /// 副本记录挂错账号。
    #[test]
    fn test_resolve_role_identity_disambiguates_same_name_by_account() {
        let conn = Connection::open_in_memory().expect("创建内存数据库失败");
        conn.execute_batch(
            "CREATE TABLE accounts (id TEXT PRIMARY KEY, account_name TEXT NOT NULL);
             CREATE TABLE roles (id TEXT PRIMARY KEY, account_id TEXT NOT NULL, name TEXT NOT NULL, server TEXT, updated_at TEXT);
             INSERT INTO accounts (id, account_name) VALUES ('acc-a', '18857159762');
             INSERT INTO accounts (id, account_name) VALUES ('acc-b', 'dengdeng0614');
             INSERT INTO roles (id, account_id, name, server, updated_at) VALUES ('role-a', 'acc-a', '戏鲤', '绝代天骄', '2026-01-01 00:00:00');
             INSERT INTO roles (id, account_id, name, server, updated_at) VALUES ('role-b', 'acc-b', '戏鲤', '绝代天骄', '2026-01-02 00:00:00');",
        )
        .expect("初始化测试库失败");

        assert_eq!(
            crate::game_directory::find_registered_role_row(
                &conn,
                "戏鲤",
                "绝代天骄",
                "18857159762"
            ),
            (Some(("role-a".to_string(), "acc-a".to_string())), true),
            "必须按账号名命中自己的角色"
        );
        assert_eq!(
            crate::game_directory::find_registered_role_row(
                &conn,
                "戏鲤",
                "绝代天骄",
                "dengdeng0614"
            ),
            (Some(("role-b".to_string(), "acc-b".to_string())), true),
            "另一个账号必须命中它自己的同名角色"
        );

        // 账号名对不上时退回按名字 + 区服匹配，并标记为非精确命中
        let (fallback, exact) =
            crate::game_directory::find_registered_role_row(&conn, "戏鲤", "绝代天骄", "unknown");
        assert!(fallback.is_some(), "应退回按名字 + 区服匹配");
        assert!(!exact, "退回匹配不得标记为账号精确命中");
    }

    /// uid 是角色的稳定身份：改名、转服后仍应命中同一条角色记录，
    /// 并把库里登记的角色名与区服同步为当前身份。
    #[test]
    fn test_resolve_role_identity_prefers_uid_and_follows_rename() {
        let conn = Connection::open_in_memory().expect("创建内存数据库失败");
        conn.execute_batch(
            "CREATE TABLE accounts (id TEXT PRIMARY KEY, account_name TEXT NOT NULL);
             CREATE TABLE roles (id TEXT PRIMARY KEY, account_id TEXT NOT NULL, name TEXT NOT NULL,
                                 server TEXT NOT NULL, mingyi_uid TEXT, updated_at TEXT);
             CREATE TABLE records (id TEXT PRIMARY KEY, role_id TEXT, account_id TEXT, data TEXT);
             INSERT INTO accounts (id, account_name) VALUES ('acc-a', 'werhua520');
             INSERT INTO roles (id, account_id, name, server, mingyi_uid)
                 VALUES ('role-a', 'acc-a', '旧名字', '旧区服', '888');",
        )
        .expect("初始化测试库失败");

        let temp_dir = std::env::temp_dir().join(format!("p2-uid-identity-{}", Uuid::new_v4()));
        fs::create_dir_all(&temp_dir).expect("创建临时目录失败");
        let info = "return {region=\"电信区\",uid=\"888\",name=\"新名字\",server=\"梦江南\"}";
        let (encoded, _, _) = encoding_rs::GBK.encode(info);
        fs::write(temp_dir.join("info.jx3dat"), encoded.as_ref()).expect("写入 info.jx3dat 失败");

        let result = match resolve_db_role_identity(&conn, &temp_dir, &temp_dir)
            .expect("身份解析应成功")
        {
            RoleIdentityLookup::Matched(identity) => identity,
            RoleIdentityLookup::Unparsed => panic!("info.jx3dat 应可解析"),
            RoleIdentityLookup::Unregistered(info) => panic!(
                "uid 命中时应匹配到角色，实际未登记: name={}, server={}",
                info.role_name, info.server
            ),
        };
        assert_eq!(result.role_id, "role-a");
        assert_eq!(result.account_id, "acc-a");

        let (name, server): (String, String) = conn
            .query_row(
                "SELECT name, server FROM roles WHERE id = 'role-a'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("读取角色记录失败");
        assert_eq!(name, "新名字", "应按 uid 跟随改名");
        assert_eq!(server, "梦江南", "应按 uid 跟随转服");

        fs::remove_dir_all(&temp_dir).ok();
    }

    /// 隐式覆盖窗口（±12h）：手工记录无 jclFiles 时，record_date 前后 12 小时内的
    /// 同副本 JCL 属于同一场历史证据；无新首领 → 跳过，不重复建档。
    /// 回归来源：历史手工记录（6~7 月阆风悬城）无 jclFiles、无 incomeTime，
    /// 同期目录有 JCL + 工资，若周期被重扫不应多建一条。
    #[test]
    fn test_upsert_skips_jcls_within_manual_record_implicit_window() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let first_jcl = "2026-11-24-23-07-41-25人普通洛阳之战(835)-突利和顺(139306).jcl";
        let record_date = parse_jcl_filename(first_jcl)
            .expect("fixture 文件名应可解析")
            .timestamp;
        // 手工新增记录：无 jclFiles，date 取自首场 JCL，创建于 23:42（工资之后）
        let created_at = chrono::DateTime::from_timestamp(record_date / 1000 + 2_100, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .to_rfc3339();
        insert_confirmed_manual_record_with_created_at(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "25人普通洛阳之战",
            record_date,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆"]),
            &created_at,
        );
        let instance = build_upsert_test_instance(&account_id, "25人普通洛阳之战", record_date);
        let jcl_files = vec![
            first_jcl.to_string(),
            "2026-11-24-23-15-22-25人普通洛阳之战(835)-阿史那承庆(139323).jcl".to_string(),
        ];

        run_upsert_with_income_time(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            7_120,
            Some(record_date / 1000 + 800), // 23:20 工资，同一场
            &[
                "突利和顺".to_string(),
                "田承嗣".to_string(),
                "伊曼·寂夜".to_string(),
                "阿史那承庆".to_string(),
            ],
        );

        assert_eq!(
            record_count(&conn),
            1,
            "窗口内同场 JCL + 无新首领，不应重复建档"
        );
        assert_eq!(pending_count(&conn), 0);
    }

    /// 手工记录 jcl_files / created_at 为 NULL（前端「新增记录」不写这两列）时
    /// 仍必须参与 CD 匹配，否则会重复建一条 pending。
    #[test]
    fn test_upsert_matches_manual_record_with_null_timestamps() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let first_jcl = "2026-11-24-23-07-41-25人普通洛阳之战(835)-突利和顺(139306).jcl";
        let record_date = parse_jcl_filename(first_jcl)
            .expect("fixture 文件名应可解析")
            .timestamp;
        insert_confirmed_manual_record_without_timestamps(
            &conn,
            &account_id,
            &role_id,
            "manual-null-ts",
            "25人普通洛阳之战",
            record_date,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆"]),
        );
        let instance = build_upsert_test_instance(&account_id, "25人普通洛阳之战", record_date);
        let jcl_files = vec![
            first_jcl.to_string(),
            "2026-11-24-23-15-22-25人普通洛阳之战(835)-阿史那承庆(139323).jcl".to_string(),
        ];

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            0,
            &[
                "突利和顺".to_string(),
                "田承嗣".to_string(),
                "伊曼·寂夜".to_string(),
                "阿史那承庆".to_string(),
            ],
        );

        assert_eq!(
            record_count(&conn),
            1,
            "jcl_files/created_at 为 NULL 的手工记录仍应参与匹配，不应重复建档"
        );
        assert_eq!(pending_count(&conn), 0);
    }

    /// 回归：1-4 发工资后补打老六（没有第二笔工资）时，老六单独建档；
    /// 旧记录必须保留工资收入与掉落，且不再覆盖老六的 JCL。
    #[test]
    fn test_upsert_splits_post_salary_boss_and_keeps_income() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let jcl_1 = "2026-11-24-23-00-00-10人普通洛阳之战(835)-突利和顺(139306).jcl";
        let jcl_2 = "2026-11-24-23-05-00-10人普通洛阳之战(835)-田承嗣(139310).jcl";
        let jcl_3 = "2026-11-24-23-10-00-10人普通洛阳之战(835)-伊曼·寂夜(139311).jcl";
        let jcl_4 = "2026-11-24-23-15-00-10人普通洛阳之战(835)-阿史那承庆(139323).jcl";
        let jcl_5 = "2026-11-24-23-20-00-10人普通洛阳之战(835)-史朝义(139324).jcl";
        let times: Vec<i64> = [jcl_1, jcl_2, jcl_3, jcl_4, jcl_5]
            .iter()
            .map(|file| {
                parse_jcl_filename(file)
                    .expect("fixture 文件名应可解析")
                    .timestamp
            })
            .collect();
        // 历史上被错误合并的记录：1-4 的工资 210 金 + 老六的 JCL 同时挂在一条记录上。
        insert_pending_auto_record(
            &conn,
            &account_id,
            &role_id,
            "auto-1",
            "10人普通洛阳之战",
            times[0],
            210,
            None,
            &[jcl_1, jcl_2, jcl_3, jcl_4, jcl_5],
            &["玄晶"],
        );
        // 1-4 打完后发了底薪，之后才去打老六。
        let salary = ChatlogRecord {
            msg_type: "MSG_ROOM".to_string(),
            text: "每人底薪：210金".to_string(),
            msg: String::new(),
            time_sec: (times[3] + 60_000) / 1000,
            identity_verified: true,
        };
        let instance = build_upsert_test_instance(&account_id, "10人普通洛阳之战", times[4]);

        run_upsert_with_salary_records(
            &conn,
            &instance,
            &role_id,
            &[jcl_5.to_string()],
            0,
            None,
            &["史朝义".to_string()],
            &[salary],
        );

        assert_eq!(record_count(&conn), 2, "发工资后的老六应单独建档");
        let (old_income, old_jcl, old_drops): (i64, String, String) = conn
            .query_row(
                "SELECT json_extract(data,'$.goldIncome'), jcl_files, drops FROM records WHERE id = 'auto-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("旧记录应仍存在");
        assert_eq!(old_income, 210, "旧记录的工资收入不能被老六的 0 收入覆盖");
        assert!(!old_jcl.contains("史朝义"), "老六的 JCL 应从旧记录中剥离");
        assert!(old_drops.contains("玄晶"), "旧记录的掉落不能被清空");

        let (new_jcl, new_income): (String, i64) = conn
            .query_row(
                "SELECT jcl_files, json_extract(data,'$.goldIncome') FROM records WHERE id <> 'auto-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("新记录应存在");
        assert!(new_jcl.contains("史朝义"), "新记录应包含老六的 JCL");
        assert_eq!(new_income, 0, "老六没有工资，新记录收入应为 0");
    }

    /// 同场局部重扫时窗口内没有收入证据，也不允许把旧记录的收入与掉落清零。
    #[test]
    fn test_upsert_keeps_existing_income_when_incoming_has_none() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let jcl_1 = "2026-11-24-23-00-00-10人普通洛阳之战(835)-突利和顺(139306).jcl";
        let start = parse_jcl_filename(jcl_1)
            .expect("fixture 文件名应可解析")
            .timestamp;
        insert_pending_auto_record(
            &conn,
            &account_id,
            &role_id,
            "auto-1",
            "10人普通洛阳之战",
            start,
            210,
            Some((start + 60_000) / 1000),
            &[jcl_1],
            &["玄晶"],
        );
        let instance = build_upsert_test_instance(&account_id, "10人普通洛阳之战", start);

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &[jcl_1.to_string()],
            0,
            &["突利和顺".to_string()],
        );

        assert_eq!(record_count(&conn), 1, "同场重扫不应新建记录");
        let (income, income_time, drops): (i64, Option<i64>, String) = conn
            .query_row(
                "SELECT json_extract(data,'$.goldIncome'), json_extract(data,'$.incomeTime'), drops FROM records WHERE id = 'auto-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("记录应仍存在");
        assert_eq!(income, 210, "无收入证据的重扫不能把已有工资清零");
        assert_eq!(
            income_time,
            Some((start + 60_000) / 1000),
            "incomeTime 不能被清空"
        );
        assert!(drops.contains("玄晶"), "无掉落证据的重扫不能把已有掉落清空");
    }

    /// 窗口外的真正新一场：手工记录无 jclFiles，5 天后重复打同副本且有分金 →
    /// 超出 ±12h 隐式窗口 → 新证据 → 单独建档（31e7feb 意图保留）。
    #[test]
    fn test_upsert_builds_for_session_outside_implicit_window() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let first_jcl = "2026-11-24-23-07-41-25人普通洛阳之战(835)-突利和顺(139306).jcl";
        let record_date = parse_jcl_filename(first_jcl)
            .expect("fixture 文件名应可解析")
            .timestamp;
        let created_at = chrono::DateTime::from_timestamp(record_date / 1000 + 2_100, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .to_rfc3339();
        insert_confirmed_manual_record_with_created_at(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "25人普通洛阳之战",
            record_date,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆"]),
            &created_at,
        );
        let instance = build_upsert_test_instance(&account_id, "25人普通洛阳之战", record_date);
        let jcl_files =
            vec!["2026-11-29-21-10-33-25人普通洛阳之战(835)-突利和顺(139306).jcl".to_string()];

        run_upsert_with_income_time(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            3_000,
            Some(record_date / 1000 + 5 * 86_400),
            &["突利和顺".to_string()],
        );

        assert_eq!(record_count(&conn), 2, "窗口外的新一场 + 分金应单独建档");
        assert_eq!(pending_count(&conn), 1);
    }

    /// 窗口内但出现新首领：手工记录只记了 1-4，同夜单刷 5 号 + 第二次工资 →
    /// 隐式窗口不适用（有新首领）→ 单独建档，第二次工资不丢。
    #[test]
    fn test_upsert_builds_for_new_boss_within_implicit_window() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let first_jcl = "2026-11-24-23-07-41-25人普通洛阳之战(835)-突利和顺(139306).jcl";
        let record_date = parse_jcl_filename(first_jcl)
            .expect("fixture 文件名应可解析")
            .timestamp;
        let created_at = chrono::DateTime::from_timestamp(record_date / 1000 + 2_100, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .to_rfc3339();
        insert_confirmed_manual_record_with_created_at(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "25人普通洛阳之战",
            record_date,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆"]),
            &created_at,
        );
        let instance = build_upsert_test_instance(&account_id, "25人普通洛阳之战", record_date);
        let jcl_files =
            vec!["2026-11-25-00-30-22-25人普通洛阳之战(835)-史朝义(139312).jcl".to_string()];

        run_upsert_with_income_time(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            6_000,
            Some(record_date / 1000 + 5_000),
            &["史朝义".to_string()],
        );

        assert_eq!(
            record_count(&conn),
            2,
            "窗口内单刷新首领 + 第二次工资应单独建档"
        );
        assert_eq!(pending_count(&conn), 1);
    }

    /// 手工新增的记录（无 jclFiles）：扫描段无新首领、匹配到的工资发放时间早于
    /// 手工记录创建时间 → 同一份工资已被手工记录涵盖 → 跳过，不重复建档。
    ///
    /// 回归来源：用户手工记录 1-4 打完工资后新增，扫描重扫同段 JCL + 同一笔工资，
    /// 不应再多建一条 1-4 的待确认记录。
    #[test]
    fn test_upsert_skips_when_manual_record_already_covers_salary() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        let salary_sec = 1_700_003_600_i64; // 23:20 工资发放
                                            // 手工新增记录：无 jclFiles，创建于 23:42（工资之后）
        let created_at = chrono::DateTime::from_timestamp(1_700_004_920, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .to_rfc3339();
        insert_confirmed_manual_record_with_created_at(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "25人普通洛阳之战",
            start_time,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆"]),
            &created_at,
        );
        let instance = build_upsert_test_instance(&account_id, "25人普通洛阳之战", start_time);
        let jcl_files = vec![
            "2026-11-24-23-07-41-25人普通洛阳之战(835)-突利和顺(139306).jcl".to_string(),
            "2026-11-24-23-15-22-25人普通洛阳之战(835)-阿史那承庆(139323).jcl".to_string(),
        ];

        run_upsert_with_income_time(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            7_120,
            Some(salary_sec),
            &[
                "突利和顺".to_string(),
                "田承嗣".to_string(),
                "伊曼·寂夜".to_string(),
                "阿史那承庆".to_string(),
            ],
        );

        assert_eq!(
            record_count(&conn),
            1,
            "同一份工资已被手工记录涵盖，不应重复建档"
        );
        assert_eq!(pending_count(&conn), 0);
    }

    /// 手工新增的记录之后才到账的工资（补发/分金）：扫描段无新首领但工资晚于
    /// 手工记录创建时间 → 新收入 → 单独建档。
    #[test]
    fn test_upsert_builds_when_salary_arrives_after_manual_record() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        let salary_sec = 1_700_004_600_i64; // 23:30 补发工资
                                            // 手工新增记录：创建于 23:10（工资之前）
        let created_at = chrono::DateTime::from_timestamp(1_700_002_200, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .to_rfc3339();
        insert_confirmed_manual_record_with_created_at(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "25人普通洛阳之战",
            start_time,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆"]),
            &created_at,
        );
        let instance = build_upsert_test_instance(&account_id, "25人普通洛阳之战", start_time);
        let jcl_files =
            vec!["2026-11-24-23-07-41-25人普通洛阳之战(835)-突利和顺(139306).jcl".to_string()];

        run_upsert_with_income_time(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            3_000,
            Some(salary_sec),
            &["突利和顺".to_string()],
        );

        assert_eq!(record_count(&conn), 2, "手工记录之后到账的新工资应单独建档");
        assert_eq!(pending_count(&conn), 1);
    }

    /// 工资终结点：确认记录带 incomeTime 时，工资发放后的未覆盖 JCL 属于新场次。
    /// 回归来源：用户规则「发了工资记录就结束」——23:00 打 1-4 发工资，之后
    /// 单刷旧首领补分金（间隔 <2h 同段），不应并入已确认记录，而应单独建档。
    #[test]
    fn test_upsert_builds_record_for_post_salary_repeat_kill_with_income() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        // 确认记录：1-4 已打，工资 23:20 发放
        insert_confirmed_manual_record_with_income_time(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "25人普通洛阳之战",
            start_time,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆"]),
            &[
                "2026-11-24-23-07-41-25人普通洛阳之战(835)-突利和顺(139306).jcl",
                "2026-11-24-23-15-22-25人普通洛阳之战(835)-阿史那承庆(139323).jcl",
            ],
            1_700_003_600, // 23:20 工资
        );
        let instance = build_upsert_test_instance(&account_id, "25人普通洛阳之战", start_time);
        // 工资后 23:25 重复打旧首领 + 分金（间隔 <2h，同段）
        let jcl_files = vec![
            "2026-11-24-23-07-41-25人普通洛阳之战(835)-突利和顺(139306).jcl".to_string(),
            "2026-11-24-23-25-18-25人普通洛阳之战(835)-突利和顺(139306).jcl".to_string(),
        ];

        run_upsert_with_income_time(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            3_000,
            Some(1_700_004_600), // 本段工资 23:30 发放
            &["突利和顺".to_string()],
        );

        assert_eq!(
            record_count(&conn),
            2,
            "工资后的旧首领击杀 + 分金应单独建档"
        );
        assert_eq!(pending_count(&conn), 1, "应产生 1 条待确认记录");
    }

    /// 单刷新首领 + 第二次工资：确认记录只覆盖 1-4 号首领，之后 2 小时内单刷 5 号。
    /// 未覆盖的 5 号 JCL 虽与已覆盖 JCL 同段（间隔 <2h），但它是新首领且晚于
    /// 已覆盖最晚 JCL → 新证据 → 单独建档，保证第二次工资不丢。
    #[test]
    fn test_upsert_builds_record_for_new_boss_kill_within_covered_segment() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        insert_confirmed_manual_record_with_jcl(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "25人普通洛阳之战",
            start_time,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆"]),
            &[
                "2026-11-24-23-07-41-25人普通洛阳之战(835)-突利和顺(139306).jcl",
                "2026-11-24-23-20-51-25人普通洛阳之战(835)-伊曼·寂夜(139319).jcl",
                "2026-11-24-23-30-05-25人普通洛阳之战(835)-阿史那承庆(139323).jcl",
            ],
        );
        let instance = build_upsert_test_instance(&account_id, "25人普通洛阳之战", start_time);
        let jcl_files = vec![
            "2026-11-24-23-07-41-25人普通洛阳之战(835)-突利和顺(139306).jcl".to_string(),
            "2026-11-24-23-20-51-25人普通洛阳之战(835)-伊曼·寂夜(139319).jcl".to_string(),
            "2026-11-24-23-30-05-25人普通洛阳之战(835)-阿史那承庆(139323).jcl".to_string(),
            "2026-11-25-00-30-22-25人普通洛阳之战(835)-史朝义(139312).jcl".to_string(),
        ];

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            6_000,
            &[
                "突利和顺".to_string(),
                "伊曼·寂夜".to_string(),
                "阿史那承庆".to_string(),
                "史朝义".to_string(),
            ],
        );

        assert_eq!(
            record_count(&conn),
            2,
            "单刷 5 号新首领应单独建档（确认记录 + 新 pending）"
        );
        assert_eq!(pending_count(&conn), 1, "应产生 1 条待确认记录");
    }

    /// 乱序打 BOSS（先老三后老一）且每个 BOSS 打完都发工资：聚类应按「底薪播报」
    /// 强制分割为 2 个副本实例——BOSS 编号顺序不影响识别，只看时间戳与播报文本。
    ///
    /// 同时验证：间隔内只有实际到账的 10 金（MSG_MONEY）而没有"每人底薪"播报时，
    /// 不分割（has_salary_in_records 只认播报文本，10 金到账还会被当作击杀奖励排除）。
    #[test]
    fn test_cluster_raid_instances_salary_broadcast_splits_out_of_order_bosses() {
        // 23:00 先打老三（伊曼·寂夜），23:30 再打老一（突利和顺），间隔 <2h
        let base_ms = 1_700_000_000_000_i64;
        let jcl3 = "2026-11-24-23-00-00-25人英雄洛阳之战(835)-伊曼·寂夜(139319).jcl".to_string();
        let jcl1 = "2026-11-24-23-30-00-25人英雄洛阳之战(835)-突利和顺(139306).jcl".to_string();
        let make_files = || {
            vec![
                JclFileInfo {
                    file_name: jcl3.clone(),
                    timestamp: base_ms,
                    raid_display_name: "25人英雄洛阳之战".to_string(),
                    raid_id: 835,
                    boss_name: "伊曼·寂夜".to_string(),
                    boss_id: 139319,
                },
                JclFileInfo {
                    file_name: jcl1.clone(),
                    timestamp: base_ms + 1_800_000,
                    raid_display_name: "25人英雄洛阳之战".to_string(),
                    raid_id: 835,
                    boss_name: "突利和顺".to_string(),
                    boss_id: 139306,
                },
            ]
        };
        let mut analyses: HashMap<String, JclAnalysis> = HashMap::new();
        analyses.insert(
            jcl3.clone(),
            JclAnalysis {
                boss_name: Some("伊曼·寂夜".to_string()),
                fight_start_ms: base_ms,
                fight_end_ms: base_ms + 600_000,
                is_kill: true,
            },
        );
        analyses.insert(
            jcl1.clone(),
            JclAnalysis {
                boss_name: Some("突利和顺".to_string()),
                fight_start_ms: base_ms + 1_800_000,
                fight_end_ms: base_ms + 2_400_000,
                is_kill: true,
            },
        );

        // 场景一：两个 BOSS 之间有"每人底薪"播报 → 强制分割为 2 个实例
        let salary_between = vec![chat_rec(
            "MSG_ROOM",
            "【团队】每人底薪：500金，都有都有",
            base_ms / 1000 + 600, // 23:10 发底薪公告
        )];
        let instances =
            cluster_raid_instances("test_account", make_files(), &analyses, &salary_between);
        assert_eq!(
            instances.len(),
            2,
            "间隔 <2h 但中间有每人底薪播报，应强制分割为 2 个副本实例"
        );
        assert_eq!(
            instances[0].jcl_boss_names,
            vec!["伊曼·寂夜".to_string()],
            "第一个实例应只含先打的老三"
        );
        assert_eq!(
            instances[1].jcl_boss_names,
            vec!["突利和顺".to_string()],
            "第二个实例应只含后打的老一"
        );

        // 场景二：间隔内只有实际到账的 10 金（无播报）→ 不分割，仍是 1 个实例
        let ten_gold_only = vec![chat_rec(
            "MSG_MONEY",
            "你获得：10金。",
            base_ms / 1000 + 600,
        )];
        let instances =
            cluster_raid_instances("test_account", make_files(), &analyses, &ten_gold_only);
        assert_eq!(
            instances.len(),
            1,
            "只有 10 金到账而没有每人底薪播报时不应分割"
        );
        assert_eq!(instances[0].boss_kill_count, 2, "两个 BOSS 应在同一实例");
    }

    /// 同 CD 内先打老三发工资、再打老一发工资（未经用户确认，一次性扫描）：
    /// 两个实例应各自成条，各带各的工资。
    ///
    /// 回归来源：25人英雄洛阳之战先打老三发工资、再打老一发工资，用户中途不确认时
    /// 实例 2 曾命中实例 1 的 pending 被并集合并，第一笔工资 500 金丢失。
    #[test]
    fn test_upsert_splits_two_salary_settled_instances_into_two_records() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        // base_ms 与 JCL 文件名 2023-11-14-23-00-00（UTC+8）解析出的时间戳一致
        let base_ms = 1_699_974_000_000_i64;
        let jcl3 = "2023-11-14-23-00-00-25人英雄洛阳之战(835)-伊曼·寂夜(139319).jcl".to_string();
        let jcl1 = "2023-11-14-23-30-00-25人英雄洛阳之战(835)-突利和顺(139306).jcl".to_string();

        // 实例 1：23:00 打完老三，23:15 发第一笔工资 500 金
        let instance1 = build_upsert_test_instance(&account_id, "25人英雄洛阳之战", base_ms);
        run_upsert_with_income_time(
            &conn,
            &instance1,
            &role_id,
            std::slice::from_ref(&jcl3),
            500,
            Some(base_ms / 1000 + 900),
            &["伊曼·寂夜".to_string()],
        );
        assert_eq!(pending_count(&conn), 1, "实例 1 应写入 1 条 pending");

        // 实例 2：23:30 打完老一，23:45 发第二笔工资 800 金（间隔 <2h，同 CD 窗口）
        let instance2 =
            build_upsert_test_instance(&account_id, "25人英雄洛阳之战", base_ms + 1_800_000);
        run_upsert_with_income_time(
            &conn,
            &instance2,
            &role_id,
            std::slice::from_ref(&jcl1),
            800,
            Some(base_ms / 1000 + 2_700),
            &["突利和顺".to_string()],
        );

        assert_eq!(
            record_count(&conn),
            2,
            "两个工资已结算的实例应各自成条，第一笔工资不再被合并丢失"
        );
        assert_eq!(pending_count(&conn), 2, "两条记录均应为待确认");
        assert_two_salary_records(&conn, base_ms, &jcl3, &jcl1);
    }

    /// 同上场景，但候选记录没有 incomeTime（工资只识别到底薪播报、未提取到金额）：
    /// 候选与实例之间有「每人底薪」播报同样应分场新建，第一笔工资不丢。
    #[test]
    fn test_upsert_splits_instances_when_salary_broadcast_between_candidates() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let base_ms = 1_699_974_000_000_i64;
        let jcl3 = "2023-11-14-23-00-00-25人英雄洛阳之战(835)-伊曼·寂夜(139319).jcl".to_string();
        let jcl1 = "2023-11-14-23-30-00-25人英雄洛阳之战(835)-突利和顺(139306).jcl".to_string();
        // 23:10 团队频道底薪播报（金额未提取，incomeTime 为 None）
        let records = vec![chat_rec(
            "MSG_ROOM",
            "【团队】每人底薪：500金，都有都有",
            base_ms / 1000 + 600,
        )];

        let instance1 = build_upsert_test_instance(&account_id, "25人英雄洛阳之战", base_ms);
        run_upsert_with_salary_records(
            &conn,
            &instance1,
            &role_id,
            std::slice::from_ref(&jcl3),
            500,
            None,
            &["伊曼·寂夜".to_string()],
            &records,
        );
        let instance2 =
            build_upsert_test_instance(&account_id, "25人英雄洛阳之战", base_ms + 1_800_000);
        run_upsert_with_salary_records(
            &conn,
            &instance2,
            &role_id,
            std::slice::from_ref(&jcl1),
            800,
            None,
            &["突利和顺".to_string()],
            &records,
        );

        assert_eq!(
            record_count(&conn),
            2,
            "候选与实例之间有底薪播报时应分场新建，不合并"
        );
        assert_eq!(pending_count(&conn), 2);
    }

    /// 重复扫描幂等：两个已分场的实例再全量重扫一遍，仍保持恰好 2 条记录，
    /// 各自的收入与工资时间不被互相覆盖。
    #[test]
    fn test_upsert_rescan_keeps_two_salary_records_idempotent() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let base_ms = 1_699_974_000_000_i64;
        let jcl3 = "2023-11-14-23-00-00-25人英雄洛阳之战(835)-伊曼·寂夜(139319).jcl".to_string();
        let jcl1 = "2023-11-14-23-30-00-25人英雄洛阳之战(835)-突利和顺(139306).jcl".to_string();
        let instance1 = build_upsert_test_instance(&account_id, "25人英雄洛阳之战", base_ms);
        let instance2 =
            build_upsert_test_instance(&account_id, "25人英雄洛阳之战", base_ms + 1_800_000);

        let scan_all = || {
            run_upsert_with_income_time(
                &conn,
                &instance1,
                &role_id,
                std::slice::from_ref(&jcl3),
                500,
                Some(base_ms / 1000 + 900),
                &["伊曼·寂夜".to_string()],
            );
            run_upsert_with_income_time(
                &conn,
                &instance2,
                &role_id,
                std::slice::from_ref(&jcl1),
                800,
                Some(base_ms / 1000 + 2_700),
                &["突利和顺".to_string()],
            );
        };
        scan_all();
        scan_all();

        assert_eq!(record_count(&conn), 2, "重复扫描不应新增记录");
        assert_eq!(pending_count(&conn), 2, "两条记录均应保持待确认");
        assert_two_salary_records(&conn, base_ms, &jcl3, &jcl1);
    }

    /// 校验「先老三 500 金、后老一 800 金」两条分段记录的内容正确性。
    fn assert_two_salary_records(
        conn: &rusqlite::Connection,
        base_ms: i64,
        jcl3: &str,
        jcl1: &str,
    ) {
        let mut stmt = conn
            .prepare("SELECT data, record_date FROM records ORDER BY record_date")
            .expect("应能查询记录");
        let mut rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .expect("应能读取记录行");
        let first = rows
            .next()
            .expect("应存在第一条记录")
            .expect("第一条应可读");
        let second = rows
            .next()
            .expect("应存在第二条记录")
            .expect("第二条应可读");
        assert!(rows.next().is_none(), "不应存在第三条记录");

        let parse = |(data, record_date): (String, i64)| -> (
            Vec<String>,
            Vec<String>,
            i64,
            Option<i64>,
            i64,
        ) {
            let json: serde_json::Value =
                serde_json::from_str(&data).expect("data 应为合法 JSON");
            let bosses: Vec<String> = json["bossNames"]
                .as_array()
                .expect("bossNames 应为数组")
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            let files: Vec<String> = json["jclFiles"]
                .as_array()
                .expect("jclFiles 应为数组")
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            (
                bosses,
                files,
                json["goldIncome"].as_i64().expect("goldIncome 应为数字"),
                json["incomeTime"].as_i64(),
                record_date,
            )
        };
        let (bosses1, files1, income1, income_time1, record_date1) = parse(first);
        let (bosses2, files2, income2, income_time2, record_date2) = parse(second);

        assert_eq!(bosses1, vec!["伊曼·寂夜".to_string()], "记录 1 应只含老三");
        assert_eq!(files1, vec![jcl3.to_string()], "记录 1 应只含老三的 JCL");
        assert_eq!(income1, 500, "记录 1 应保留第一笔工资 500 金");
        assert_eq!(
            income_time1,
            Some(base_ms / 1000 + 900),
            "记录 1 的工资时间应为 23:15"
        );
        assert_eq!(record_date1, base_ms, "记录 1 起点应为 23:00");

        assert_eq!(bosses2, vec!["突利和顺".to_string()], "记录 2 应只含老一");
        assert_eq!(files2, vec![jcl1.to_string()], "记录 2 应只含老一的 JCL");
        assert_eq!(income2, 800, "记录 2 应为第二笔工资 800 金");
        assert_eq!(
            income_time2,
            Some(base_ms / 1000 + 2_700),
            "记录 2 的工资时间应为 23:45"
        );
        assert_eq!(record_date2, base_ms + 1_800_000, "记录 2 起点应为 23:30");
    }

    /// 同一场连续副本、确认记录 jcl_files 不完整：未覆盖 JCL 虽有晚于已覆盖最晚时间的，
    /// 但仍落在含已覆盖 JCL 的连续段（间隙 ≤2 小时）内 → 合并跳过。
    ///
    /// 回归来源：小如旧 25人普通 23:07 进本打到 23:35，确认记录只带 23:07/23:27 两个 JCL；
    /// 「扫描本周」重扫时未覆盖的 23:35 晚于已覆盖最晚的 23:27，被误判为新一场单独建档，
    /// 7852 金收入重复计入。
    #[test]
    fn test_upsert_merges_uncovered_jcl_within_same_continuous_segment() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        insert_confirmed_manual_record_with_jcl(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "25人普通洛阳之战",
            start_time,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆", "史朝义"]),
            &[
                "2026-11-24-23-07-41-25人普通洛阳之战(835)-突利和顺(139306).jcl",
                "2026-11-24-23-27-16-25人普通洛阳之战(835)-阿史那承庆(139323).jcl",
            ],
        );
        let instance = build_upsert_test_instance(&account_id, "25人普通洛阳之战", start_time);
        // 同一场的 6 个 JCL（含 2 个已覆盖），未覆盖的都落在同一连续段内
        let jcl_files = vec![
            "2026-11-24-23-07-41-25人普通洛阳之战(835)-突利和顺(139306).jcl".to_string(),
            "2026-11-24-23-13-02-25人普通洛阳之战(835)-田承嗣(139329).jcl".to_string(),
            "2026-11-24-23-20-51-25人普通洛阳之战(835)-伊曼·寂夜(139319).jcl".to_string(),
            "2026-11-24-23-27-16-25人普通洛阳之战(835)-阿史那承庆(139323).jcl".to_string(),
            "2026-11-24-23-35-56-25人普通洛阳之战(835)-史朝义(139312).jcl".to_string(),
        ];

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            7_852,
            &["突利和顺".to_string(), "田承嗣".to_string()],
        );

        assert_eq!(
            record_count(&conn),
            1,
            "未覆盖 JCL 落在含已覆盖 JCL 的连续段内时应合并跳过"
        );
        assert_eq!(pending_count(&conn), 0, "不应产生多余的待确认记录");
    }

    /// 分段重进的副本：手工确认记录只带后一段的 jcl_files，扫描重新识别出的
    /// 前一段 JCL 虽未被覆盖但时间更早，其首领与收入已被确认记录涵盖 → 合并跳过。
    ///
    /// 回归来源：25人普通洛阳之战分两段打完，确认记录 bossNames 有全部 5 个首领但
    /// jcl_files 只有后一段 3 个 JCL；「扫描本周」把前一段重扫后误判为重复击杀 + 分金，
    /// 每次都单独建一条只有前 3 个首领的 pending，且 7120 金收入重复计入。
    #[test]
    fn test_upsert_merges_earlier_segment_jcl_covered_later_by_manual_record() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        // 手工确认记录：bossNames 全 5 个，jcl_files 只有后一段（23:25 之后）
        insert_confirmed_manual_record_with_jcl(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "25人普通洛阳之战",
            start_time,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆", "史朝义"]),
            &[
                "2026-11-25-23-25-30-25人普通洛阳之战(835)-伊曼·寂夜(139319).jcl",
                "2026-11-25-23-32-35-25人普通洛阳之战(835)-阿史那承庆(139323).jcl",
                "2026-11-25-23-43-10-25人普通洛阳之战(835)-史朝义(139312).jcl",
            ],
        );
        let instance = build_upsert_test_instance(&account_id, "25人普通洛阳之战", start_time);
        // 本段是前一分段（23:07/23:16）+ 与后一段重叠的 23:32，全部早于已覆盖的最晚 JCL
        let jcl_files = vec![
            "2026-11-25-23-07-00-25人普通洛阳之战(835)-突利和顺(139306).jcl".to_string(),
            "2026-11-25-23-16-32-25人普通洛阳之战(835)-田承嗣(139329).jcl".to_string(),
            "2026-11-25-23-32-35-25人普通洛阳之战(835)-阿史那承庆(139323).jcl".to_string(),
        ];

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            7_120,
            &[
                "突利和顺".to_string(),
                "田承嗣".to_string(),
                "阿史那承庆".to_string(),
            ],
        );

        assert_eq!(
            record_count(&conn),
            1,
            "前一分段的 JCL 早于已确认记录覆盖的最晚 JCL，应合并跳过不重复建档"
        );
        assert_eq!(pending_count(&conn), 0, "不应产生多余的待确认记录");
    }

    /// 手工记录带 jcl_files 但本段存在未覆盖的新 JCL（新的一场 + 分金）→ 仍单独建档。
    #[test]
    fn test_upsert_builds_record_when_segment_has_jcl_not_covered_by_manual_record() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        let start_time = 1_700_000_000_000_i64;
        insert_confirmed_manual_record_with_jcl(
            &conn,
            &account_id,
            &role_id,
            "manual-1",
            "10人普通洛阳之战",
            start_time,
            Some(&["突利和顺", "田承嗣", "伊曼·寂夜", "阿史那承庆", "史朝义"]),
            &["2026-11-27-20-07-38-boss-1.jcl"],
        );
        let instance = build_upsert_test_instance(&account_id, "10人普通洛阳之战", start_time);
        // 第一段是已覆盖的老 JCL，第二段是重复击杀产生的新 JCL
        let jcl_files = vec![
            "2026-11-27-20-07-38-boss-1.jcl".to_string(),
            "2026-11-28-22-00-00-boss-1-again.jcl".to_string(),
        ];

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            12_000,
            &["史朝义".to_string()],
        );

        assert_eq!(
            record_count(&conn),
            2,
            "本段存在手工记录未覆盖的新 JCL 且有收入时应单独建档"
        );
    }

    /// JCL 时间与手工记录不在同一个 CD 窗口的真正另一场 → 自动记录与手工记录并存。
    #[test]
    fn test_upsert_creates_record_for_new_raid_in_different_cd_window() {
        let (conn, _temp_dir) = create_scan_test_db();
        let (account_id, role_id) = create_test_account_role(&conn);
        // 手工记录落在 4 个 CD 周（28 天）之前
        let manual_time = 1_700_000_000_000_i64;
        let start_time = manual_time + 28 * 24 * 3600 * 1000;
        insert_confirmed_manual_record(
            &conn,
            &account_id,
            &role_id,
            "manual-old",
            "10人普通洛阳之战",
            manual_time,
            Some(&["突利和顺", "史朝义"]),
        );
        let instance = build_upsert_test_instance(&account_id, "10人普通洛阳之战", start_time);
        let jcl_files = vec!["new-raid.jcl".to_string()];

        run_upsert_with(
            &conn,
            &instance,
            &role_id,
            &jcl_files,
            0,
            &["突利和顺".to_string()],
        );

        assert_eq!(
            record_count(&conn),
            2,
            "不同 CD 周期的新一场应正常建档，与手工记录并存"
        );
        assert_eq!(pending_count(&conn), 1, "新周期的自动记录应为 pending 状态");
    }

    /// 全量真实验证：遍历所有角色（账号目录）的全部 JCL 与聊天记录，按最新
    /// 击杀判定规则（强证据 / 伤害兜底 ≥maxHP / 精确 10 金）输出每份配置副本
    /// JCL 的证据通道结论，供人工核对漏判与误判。只读数据，不写任何记录。
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_validate_all_characters_kill_evidence -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_validate_all_characters_kill_evidence() {
        let conn = crate::db::init_db().expect("初始化数据库失败");
        let raids = load_raids_with_bosses(&conn).expect("load_raids_with_bosses 失败");
        let game_dir = crate::mingyi::drop_scanner::get_game_directory().expect("获取游戏目录失败");
        let accounts_base = std::path::PathBuf::from(&game_dir).join(MINGYI_ACCOUNTS_BASE_PATH);
        println!(
            "[配置] 副本 {} 个 | 账号目录: {}",
            raids.len(),
            accounts_base.display()
        );

        let account_dirs = std::fs::read_dir(&accounts_base)
            .expect("读取账号目录失败")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with("@zhcn_hd"))
            .collect::<Vec<_>>();

        let mut totals = (0usize, 0usize, 0usize, 0usize, 0usize); // 强证据/伤害/10金/未确认/其他
        for acc_dir in account_dirs {
            let dir_name = acc_dir.file_name().to_string_lossy().to_string();
            let uid = dir_name
                .strip_suffix("@zhcn_hd")
                .unwrap_or(&dir_name)
                .to_string();
            let combat_logs_dir = acc_dir.path().join("userdata").join("combat_logs");
            if !combat_logs_dir.exists() {
                continue;
            }
            let jcl_files = match scan_jcl_files(&acc_dir.path(), 0, 0, 0) {
                Ok(files) if !files.is_empty() => files,
                Ok(_) => continue,
                Err(error) => {
                    println!("[账号 {uid}] JCL 扫描失败: {error}");
                    continue;
                }
            };
            let chatlog_metas = match find_chatlog_files(&acc_dir.path()) {
                Ok(files) => build_chatlog_meta(&files),
                Err(_) => Vec::new(),
            };
            let evidence = EvidenceCache::new();

            let mut lines: Vec<String> = Vec::new();
            let mut candidates: HashMap<String, DamageCompletionCandidate> = HashMap::new();
            let mut attempt_ends: Vec<i64> = Vec::new();
            let mut anchors_complete = true;
            let mut counts = (0usize, 0usize, 0usize, 0usize, 0usize);

            for jcl in &jcl_files {
                let path = combat_logs_dir.join(&jcl.file_name);
                let Some(raid_entry) = match_raid_name(&jcl.raid_display_name, &raids) else {
                    counts.4 += 1;
                    continue;
                };
                let raid_bosses = &raid_entry.bosses;
                // 结束锚失败与生产一致：禁用本轮 10 金补强。
                match collect_type1_end_anchors_cached(&evidence, &path, &uid) {
                    Some(ends) => attempt_ends.extend(ends),
                    None => anchors_complete = false,
                }
                let Some(analysis) = analyze_jcl(&path, &jcl.boss_name, jcl.boss_id, raid_bosses)
                else {
                    counts.4 += 1;
                    lines.push(format!(
                        "  [解析失败] {} | {} | {}",
                        jcl.file_name, jcl.raid_display_name, jcl.boss_name
                    ));
                    continue;
                };
                if analysis.is_kill {
                    counts.0 += 1;
                    continue;
                }
                // 血量不参与判定：没有强证据时一律登记奖励窗口候选，
                // 等同角色 10 金的唯一归属统一判定。
                if analysis.fight_end_ms > 0 {
                    candidates.insert(
                        jcl.file_name.clone(),
                        DamageCompletionCandidate {
                            boss_name: jcl.boss_name.clone(),
                            fight_end_ms: analysis.fight_end_ms,
                            kill_sec: analysis.fight_end_ms / 1000,
                            chest_seen: false,
                        },
                    );
                }
            }

            let reward_times = if candidates.is_empty() {
                Vec::new()
            } else {
                let values: Vec<DamageCompletionCandidate> = candidates.values().cloned().collect();
                read_role_verified_completion_reward_times(&chatlog_metas, &uid, &values)
            };
            let gold_promoted = if candidates.is_empty() || !anchors_complete {
                HashSet::new()
            } else {
                select_damage_reward_promotions(&candidates, &attempt_ends, &reward_times)
            };
            for file_name in &gold_promoted {
                counts.2 += 1;
                let candidate = &candidates[file_name];
                lines.push(format!(
                    "  [10金兜底→击杀] {} | {} | 脱战={} | 奖励时间={:?}",
                    file_name, candidate.boss_name, candidate.fight_end_ms, reward_times
                ));
            }
            counts.3 = jcl_files.len() - counts.0 - counts.2 - counts.4;
            totals.0 += counts.0;
            totals.1 += counts.2;
            totals.3 += counts.3;
            totals.4 += counts.4;

            println!(
                "[账号 {uid}] JCL {} 个 | 聊天库 {} 个 | 强证据击杀 {} | 10金兜底 {} | 未确认 {} | 其他 {} | 锚完整={}",
                jcl_files.len(),
                chatlog_metas.len(),
                counts.0,
                counts.2,
                counts.3,
                counts.4,
                anchors_complete
            );
            for line in lines {
                println!("{line}");
            }
        }

        println!(
            "\n[汇总] 强证据击杀 {} | 10金兜底 {} | 未确认(拉脱/证据不足) {} | 其他 {}",
            totals.0, totals.1, totals.3, totals.4
        );
    }

    /// 浮屠寂庐（挑战）JCL 落地后的一键校验。
    ///
    /// 该副本首次出现在本机战斗日志后运行一次，一条命令确认整条链路：
    /// 文件名解析 → 副本匹配 → 首领归属 → 宝箱取证 → 击杀判定。
    /// 本机还没有浮屠寂庐 JCL 时只打印待验证清单，不算失败。
    ///
    /// 运行：
    ///   cargo test --bin jx3-raid-manager test_verify_futujilu_jcl_landing -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_verify_futujilu_jcl_landing() {
        const RAID_NAME: &str = "浮屠寂庐";

        /// 只取 type=8（NPC_INFO）里以「宝箱」结尾的 NPC，返回 (模板ID, 名称)。
        fn chest_npcs(path: &Path) -> Vec<(i64, String)> {
            use std::io::BufRead;
            let Ok(file) = std::fs::File::open(path) else {
                return Vec::new();
            };
            let mut found: Vec<(i64, String)> = Vec::new();
            for line in std::io::BufReader::new(file).split(b'\n').flatten() {
                let mut parts: Vec<&[u8]> = Vec::with_capacity(6);
                let mut start = 0;
                for (i, &b) in line.iter().enumerate() {
                    if b == b'\t' {
                        parts.push(&line[start..i]);
                        start = i + 1;
                        if parts.len() >= 5 {
                            break;
                        }
                    }
                }
                if parts.len() >= 5 {
                    parts.push(&line[start..]);
                }
                if parts.len() < 6 || parts[4] != b"8" {
                    continue;
                }
                let lua = encoding_rs::GBK.decode(parts[5]).0;
                let inner = lua.trim().trim_start_matches('{').trim_end_matches('}');
                let fields: Vec<&str> = inner.split(',').collect();
                if fields.len() < 3 {
                    continue;
                }
                let name = fields[1].trim().trim_matches('"');
                if !name.ends_with("宝箱") {
                    continue;
                }
                let template_id = fields[2].trim().parse().unwrap_or(0);
                found.push((template_id, name.to_string()));
            }
            found
        }

        let conn = crate::db::init_db().expect("初始化数据库失败");
        let raids = load_raids_with_bosses(&conn).expect("load_raids_with_bosses 失败");
        let configured: Vec<&RaidEntry> = raids
            .iter()
            .filter(|entry| entry.name.ends_with(RAID_NAME))
            .collect();
        assert!(
            !configured.is_empty(),
            "raids 表没有 {} 配置，static_raids.json 未同步到本机数据库",
            RAID_NAME
        );
        for entry in &configured {
            println!(
                "[配置] {} | raid_id={} | 首领 {} 个: {:?}",
                entry.name,
                entry.raid_id,
                entry.bosses.len(),
                entry
                    .bosses
                    .iter()
                    .map(|(_, name)| name.as_str())
                    .collect::<Vec<_>>()
            );
        }
        let boss_pairs = configured[0].bosses.clone();
        assert!(
            !boss_pairs.is_empty(),
            "{} 未配置首领，掉落与击杀都无法归属",
            RAID_NAME
        );

        let game_dir = get_game_directory().expect("获取游戏目录失败");
        let accounts_base = PathBuf::from(&game_dir).join(MINGYI_ACCOUNTS_BASE_PATH);
        let account_dirs = std::fs::read_dir(&accounts_base)
            .expect("读取账号目录失败")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with("@zhcn_hd"))
            .collect::<Vec<_>>();

        let mut jcl_total = 0usize;
        let mut boss_with_jcl: HashSet<String> = HashSet::new();
        let mut boss_confirmed: HashSet<String> = HashSet::new();
        let mut unresolved_chests: Vec<String> = Vec::new();

        for acc_dir in account_dirs {
            let dir_name = acc_dir.file_name().to_string_lossy().to_string();
            let uid = dir_name.trim_end_matches("@zhcn_hd").to_string();
            let account_dir = acc_dir.path();
            let Ok(files) = scan_jcl_files(&account_dir, 0, 0, 0) else {
                continue;
            };
            let combat_logs_dir = account_dir.join("userdata").join("combat_logs");
            for jcl in files
                .iter()
                .filter(|jcl| jcl.raid_display_name.contains(RAID_NAME))
            {
                jcl_total += 1;
                let path = combat_logs_dir.join(&jcl.file_name);
                let Some(entry) = match_raid_name(&jcl.raid_display_name, &raids) else {
                    println!(
                        "[匹配失败] {} | 副本名「{}」没匹配到任何配置",
                        jcl.file_name, jcl.raid_display_name
                    );
                    continue;
                };
                let Some(analysis) = analyze_jcl(&path, &jcl.boss_name, jcl.boss_id, &entry.bosses)
                else {
                    println!("[解析失败] {} | 首领 {}", jcl.file_name, jcl.boss_name);
                    continue;
                };

                let chests = chest_npcs(&path);
                let mut chest_note: Vec<String> = Vec::new();
                for (template_id, name) in &chests {
                    let prefix = name.trim_end_matches("宝箱");
                    let resolved = match_treasure_box_boss(prefix, &entry.bosses)
                        .or_else(|| match_treasure_box_alias(*template_id, prefix, &entry.bosses));
                    match resolved {
                        Some(owner) => chest_note.push(format!("{}→{}", name, owner)),
                        None => {
                            chest_note.push(format!("{}→未归属", name));
                            let hint = format!("{}（模板 {}）", name, template_id);
                            if !unresolved_chests.contains(&hint) {
                                unresolved_chests.push(hint);
                            }
                        }
                    }
                }

                let in_config = is_valid_boss(&jcl.boss_name, &entry.bosses);
                if in_config {
                    boss_with_jcl.insert(jcl.boss_name.clone());
                } else if let Some(real) = analysis.boss_name.as_deref() {
                    boss_with_jcl.insert(real.to_string());
                }
                if analysis.is_kill {
                    if in_config {
                        boss_confirmed.insert(jcl.boss_name.clone());
                    } else if let Some(real) = analysis.boss_name.as_deref() {
                        boss_confirmed.insert(real.to_string());
                    }
                }

                println!(
                    "[JCL] {} | 账号 {} | 副本={} | 首领={}（{}）| 判定击杀={} | 宝箱[{}]",
                    jcl.file_name,
                    uid,
                    entry.raid_id,
                    analysis.boss_name.as_deref().unwrap_or(&jcl.boss_name),
                    if in_config {
                        "配置内"
                    } else {
                        "小怪路径"
                    },
                    analysis.is_kill,
                    if chest_note.is_empty() {
                        "无".to_string()
                    } else {
                        chest_note.join("、")
                    }
                );
            }
        }

        println!("\n[首领覆盖] {} 共 {} 个首领", RAID_NAME, boss_pairs.len());
        for (boss_id, boss_name) in &boss_pairs {
            println!(
                "  - {}（{}）| 有 JCL={} | 确认击杀={}",
                boss_name,
                boss_id,
                boss_with_jcl.contains(boss_name),
                boss_confirmed.contains(boss_name)
            );
        }

        if !unresolved_chests.is_empty() {
            println!("\n[宝箱别名待补] 以下宝箱名无法归属到首领：");
            for hint in &unresolved_chests {
                println!("  - {}", hint);
            }
            println!("  若确属某个首领，请补进 TREASURE_BOX_ALIASES（模板ID, 宝箱前缀, 首领ID）。");
        }

        if jcl_total == 0 {
            println!(
                "\n[待验证] 本机还没有 {} 的 JCL。开荒首场战斗结束后重跑本命令即可一键校验。",
                RAID_NAME
            );
            println!("  仍需人工确认的外部前提：");
            println!("  1. 掉落接口 /fb/drop/v2/<map_id> 是否已支持该副本（未支持时掉落表为空，不影响击杀判定）；");
            println!("  2. data/raidBosses.ts 的 DEFAULT_BOSSES 是否补入该副本（仅影响未同步静态数据的前端兜底）。");
            return;
        }

        assert!(
            jcl_total > 0,
            "{} 的 JCL 已找到，但没有任何一份通过副本匹配",
            RAID_NAME
        );
        println!(
            "\n[结论] 共校验 {} 份 {} JCL，链路可解析。",
            jcl_total, RAID_NAME
        );
    }
}
