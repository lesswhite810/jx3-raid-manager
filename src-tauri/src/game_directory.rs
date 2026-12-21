use chrono::NaiveDateTime;
use regex::Regex;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use winreg::enums::*;
use winreg::RegKey;

// 引入 db 模块用于数据库操作
use crate::db;

// 引入 kungfu_data 模块获取统一的心法数据
use crate::kungfu_data;

const GKP_BASE_PATH: &str = r"interface\my#data";
const USERDATA_BASE_PATH: &str = "userdata";
const GAME_RUNTIME_SUFFIX: [&str; 4] = ["Game", "JX3", "bin", "zhcn_hd"];

/// 茗伊账号目录基础路径（pub 以供 mingyi::active_detector 复用）
pub const MINGYI_ACCOUNTS_BASE_PATH: &str = GKP_BASE_PATH;

/// 茗伊全局统计目录（pub 以供 mingyi::equipment_library 复用）
pub const MINGYI_ROLE_STATISTICS_DIR: &str =
    r"Interface\MY#DATA\!all-users@zhcn_hd\userdata\role_statistics";

/// 茗伊秘境统计库相对游戏运行目录的路径（pub 以供 mingyi::dungeon_stat 复用）
pub const MINGYI_DUNGEON_STAT_DB: &str =
    r"Interface\MY#DATA\!all-users@zhcn_hd\userdata\role_statistics\dungeon_stat.v3.db";

// 茗伊数据库路径常量
const MING_YI_DB_PATH: &str =
    r"Interface\MY#DATA\!all-users@zhcn_hd\userdata\role_statistics\equip_stat.v4.db";

// 预编译正则表达式，避免重复编译开销
static KUNGFU_DESC_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"推荐心法[：:]([^()]+)\(([^()]+)\)").unwrap());

// 茗伊数据库的角色信息
#[derive(Debug, Clone)]
pub struct MingYiRoleInfo {
    // 角色 uid（OwnerInfo.ownerkey）：稳定身份，改名/卖号不变，用于同名角色去重
    pub owner_key: i64,
    pub owner_name: String,
    pub server_name: String,
    pub force_id: i32,
    pub level: i32,
    pub scores: Vec<i32>,            // 4套装备分数
    pub effective_suit: i32,         // 当前使用套装的索引 (1-4)
    pub kungfu_id: Option<i32>,      // 心法ID
    pub kungfu_name: Option<String>, // 心法名称
}

// 解析 ownerscore 字段，支持多种格式：
// - 数组格式: "[100,200,300,400]"
// - 字典格式: "{1:100,2:200,3:300,4:400}"
// - 单值格式: "{404898}" (等价于第1套)
// - 稀疏格式: "{[2]=515657}" 或 "{0,0,0,671428,[7]=4608}"
// - 混合格式: "{520999,[3]=527449}"
fn parse_ownerscore(ownerscore: &str) -> Vec<i32> {
    let trimmed = ownerscore.trim();

    // 如果为空或为 "0.0"，返回空数组
    if trimmed.is_empty() || trimmed == "0.0" || trimmed == "0" {
        return vec![0, 0, 0, 0];
    }

    // 尝试解析数组格式 [100,200,300,400]
    if trimmed.starts_with('[') {
        let content = trimmed.trim_start_matches('[').trim_end_matches(']');
        let values: Vec<i32> = content
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();

        // 确保有4个值
        let mut result = vec![0; 4];
        for (i, v) in values.into_iter().take(4).enumerate() {
            result[i] = v;
        }
        return result;
    }

    // 解析字典/稀疏格式 {key:value,...} 或 {[index]=value,...} 或 {value,value,...}
    if trimmed.starts_with('{') {
        let content = trimmed.trim_start_matches('{').trim_end_matches('}');
        let mut scores = vec![0; 4];
        let mut sequential_index: usize = 0; // 用于裸数值的顺序索引

        for pair in content.split(',') {
            let pair = pair.trim();
            if pair.is_empty() {
                continue;
            }

            // 情况1: 括号索引格式 {[2]=515657}
            if pair.starts_with('[') {
                if let Some(bracket_end) = pair.find("]=") {
                    let inner = &pair[1..bracket_end];
                    if let (Ok(index), Ok(value)) = (
                        inner.parse::<usize>(),
                        pair[bracket_end + 2..].parse::<i32>(),
                    ) {
                        if (1..=4).contains(&index) {
                            scores[index - 1] = value;
                        }
                    }
                }
                continue;
            }

            // 情况2: 字典格式 {3:520351}
            if let Some(colon_pos) = pair.find(':') {
                let key_str = &pair[..colon_pos];
                let value_str = &pair[colon_pos + 1..];
                if let (Ok(key), Ok(value)) = (
                    key_str.trim().parse::<usize>(),
                    value_str.trim().parse::<i32>(),
                ) {
                    if (1..=4).contains(&key) {
                        scores[key - 1] = value;
                    }
                }
                continue;
            }

            // 情况3: 裸数值 {520999} - 按顺序映射到第1,2,3,4套
            if let Ok(value) = pair.parse::<i32>() {
                sequential_index += 1;
                if sequential_index <= 4 {
                    scores[sequential_index - 1] = value;
                }
            }
        }
        return scores;
    }

    vec![0, 0, 0, 0]
}

// 从 desc 中用正则匹配 "推荐心法：门派(心法)" 格式
// 返回 (force_id, kungfu_name) 元组
fn parse_recommended_kungfu_from_desc(desc: &str) -> Option<(i32, String)> {
    let caps = KUNGFU_DESC_REGEX.captures(desc)?;

    let force_name = caps.get(1)?.as_str().trim();
    let kungfu_name = caps.get(2)?.as_str().trim();

    let force_id = kungfu_data::get_force_id_by_name(force_name)?;
    Some((force_id, kungfu_name.to_string()))
}

// 从装备描述中解析心法
// 特殊处理无相楼：如果检测到"推荐心法：无相楼(幽罗引)"，直接返回幽罗引，不需要校验门派一致性
fn resolve_kungfu_from_descs(descs: &[String], role_force_id: i32) -> Option<(i32, String)> {
    // 直接使用静态引用，避免重复 clone
    let kungfu_map = kungfu_data::get_kungfu_force_name_to_id_map();

    // 特殊处理无相楼：如果检测到"推荐心法：无相楼(幽罗引)"，直接返回幽罗引，不需要校验门派一致性
    const TANGJIAN_FORCE_ID: i32 = 8; // 藏剑门派ID

    for desc in descs {
        if desc.contains("推荐心法：无相楼(幽罗引)") {
            // 无相楼特殊处理：直接返回幽罗引，不需要校验门派一致性
            const YOULUOYIN_ID: i32 = 10821;
            return Some((YOULUOYIN_ID, "幽罗引".to_string()));
        }

        if let Some((force_id, kungfu_name)) = parse_recommended_kungfu_from_desc(desc) {
            if force_id == role_force_id {
                // 特殊处理藏剑：如果门派为藏剑且心法为"均可"，返回问水诀
                let final_kungfu_name = if force_id == TANGJIAN_FORCE_ID && kungfu_name == "均可"
                {
                    "问水诀".to_string()
                } else {
                    kungfu_name
                };
                if let Some(&kungfu_id) = kungfu_map.get(&(force_id, final_kungfu_name.clone())) {
                    return Some((kungfu_id, final_kungfu_name));
                }
            }
        }
    }
    None
}

// 装分取值优先级：茗伊装备库（当前穿戴套装） > 角色目录 userdata.db
//
// 原因：装备库的 ownerscore 是「当前穿戴套装」逐件装备分数（基础 + 精炼 + 镶嵌附魔）求和，
// 可以按装备逐件复算核对；userdata.db 的 equip_score 口径额外叠加马具等加成，
// 且写入时机更滞后（只在角色下线/切号时落盘），因此仅作为兜底。
//
// 返回 (最终装分, 数据来源描述)
fn pick_equipment_score(mingyi_score: Option<i32>, userdata_score: i32) -> (i32, &'static str) {
    match mingyi_score {
        Some(score) if score > 0 => (score, "装备库"),
        _ => (userdata_score, "角色目录"),
    }
}

// 读取茗伊数据库中的角色信息
// 从茗伊数据库的 owner_name 中提取真实角色名
// 兼容 "角色名·区服" 格式，例如 "秦算卦·唯我独尊" -> "秦算卦"
fn normalize_mingyi_role_name(owner_name: &str, server_name: &str) -> String {
    // 检查是否包含 "·区服" 格式（通常包含服务器名称）
    if let Some(idx) = owner_name.find('·') {
        let potential_server = &owner_name[idx + '·'.len_utf8()..];
        // 如果 "·" 后面的内容与 server_name 匹配，说明是带区服后缀的格式
        if potential_server == server_name {
            return owner_name[..idx].to_string();
        }
    }
    // 如果不匹配，返回原名称
    owner_name.to_string()
}

/// 通过 uid 在茗伊装备数据库（equip_stat.v4.db）的 OwnerInfo 表查询角色名
///
/// 用于 info.jx3dat 缺失 `name` 字段时的回退：
/// 部分账号的 info.jx3dat 在新版茗伊插件下未写入 name/id 字段（仅含 uid+server），
/// 但茗伊装备数据库始终记录完整的 ownerkey/ownername 映射，可作为可信回退源。
///
/// 返回 None 表示：装备数据库不存在、查询失败、或未找到对应 uid。
pub fn lookup_role_name_by_uid(game_directory: &Path, uid: &str) -> Option<String> {
    if uid.is_empty() {
        return None;
    }

    let db_path = game_directory.join(MING_YI_DB_PATH);
    if !db_path.exists() {
        log::warn!(
            "[GameDirectory] 茗伊装备数据库不存在: {}",
            db_path.display()
        );
        return None;
    }

    let conn = rusqlite::Connection::open(&db_path).ok()?;
    let owner_key: i64 = uid.parse().ok()?;
    let name: String = conn
        .query_row(
            "SELECT ownername FROM OwnerInfo WHERE ownerkey = ? LIMIT 1",
            params![owner_key],
            |row| row.get(0),
        )
        .ok()?;
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// 从茗伊装备数据库的 OwnerInfo 表读取全部「角色 uid → 等级」映射
///
/// 这是扫描阶段唯一可信的 uid→等级数据源：
/// - `roles` 表的主键是角色 UUID，与茗伊 uid 不是同一套标识，无法直接映射；
/// - `equip_stat.v4.db` 的 `OwnerInfo.ownerkey` 就是茗伊 uid，且包含全部角色。
///
/// 返回空 Map 表示数据库缺失或读取失败，调用方应按「无法判定等级」处理。
pub fn read_mingyi_owner_levels(game_directory: &Path) -> std::collections::HashMap<String, i64> {
    let mut levels = std::collections::HashMap::new();
    let db_path = game_directory.join(MING_YI_DB_PATH);
    if !db_path.exists() {
        return levels;
    }
    let Ok(conn) =
        rusqlite::Connection::open_with_flags(&db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        log::warn!(
            "[GameDirectory] 打开茗伊装备数据库失败: {}",
            db_path.display()
        );
        return levels;
    };
    let Ok(mut stmt) = conn.prepare("SELECT ownerkey, ownerlevel FROM OwnerInfo") else {
        log::warn!("[GameDirectory] 查询 OwnerInfo 等级失败，将跳过等级过滤");
        return levels;
    };
    let Ok(rows) = stmt.query_map([], |row| {
        let owner_key: String = row.get(0)?;
        let level: Option<i64> = row.get(1).ok();
        Ok((owner_key, level))
    }) else {
        return levels;
    };
    for (owner_key, level) in rows.flatten() {
        if let Some(level) = level {
            levels.insert(owner_key.trim().to_string(), level);
        }
    }
    levels
}

/// 从角色目录的 userdata.db 解析出的角色统计信息
///
/// 字段来源：茗伊插件 MY_RoleStatistics_RoleStat.lua 的 COLUMN_LIST
/// BLOB 由 JX3 引擎 EncodeByteData API 序列化，顶层结构为 `{ d=<数据 table>, v=<版本号> }`
/// 其中 d 包含所有角色统计字段，v 为数据格式版本号（如 "29.0.0"）
#[derive(Debug, Clone)]
struct RoleStatData {
    // ===== 标识字段 =====
    /// 角色稳定身份：快照 guid 非空用 guid，否则用目录名（见 select_authoritative_role_stats）
    uid: String,
    guid: String,
    /// 角色归属账号（茗伊快照 account 字段，与游戏 userdata 账号目录同名）
    account: String,
    #[allow(dead_code)]
    region: String,
    server: String,
    name: String,

    // ===== 基础属性 =====
    force_id: i32,
    level: i32,
    equip_score: i32,
    #[allow(dead_code)]
    achievement_score: i32,
    #[allow(dead_code)]
    pet_score: i32,

    // ===== 货币 =====
    #[allow(dead_code)]
    money_gold: i64,
    #[allow(dead_code)]
    money_silver: i64,
    #[allow(dead_code)]
    money_copper: i64,
    #[allow(dead_code)]
    justice: i32,

    // ===== 体力/精力 =====
    #[allow(dead_code)]
    account_stamina_current: i32,
    #[allow(dead_code)]
    account_stamina_max: i32,
    #[allow(dead_code)]
    role_stamina_current: i32,
    #[allow(dead_code)]
    role_stamina_max: i32,

    // ===== 元数据 =====
    /// 快照落盘时间（Unix 秒），仅随角色本人登录更新，用于权威身份判定
    time: i64,
    #[allow(dead_code)]
    version: String,
}

/// KLua BLOB 类型标记字节
/// 这些标记紧跟在 key 字符串之后，标识字段值的类型
const KLUA_NUMBER: u8 = 0x6e; // 'n' — 8 字节 little-endian double
const KLUA_STRING: u8 = 0x73; // 's' — 无长度前缀，以下一个 0x73 标记结束

/// 在 haystack 中查找 needle 子序列，返回起始位置
fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// 从 KLua 序列化的 BLOB 中提取数值字段
///
/// KLua 格式：key 字符串 + 'n'(0x6e) + 8字节 little-endian double
/// 注意：key 可能是其他字段名的子串（如 "name" 在 "contribution_remain" 中），
/// 因此需要遍历所有匹配位置，找到真正紧跟 'n' 标记的那个
fn extract_double_from_blob(buf: &[u8], key: &str) -> Option<f64> {
    let key_bytes = key.as_bytes();
    let mut search_start = 0;
    while let Some(idx) = find_subsequence(&buf[search_start..], key_bytes) {
        let abs_idx = search_start + idx;
        let after = &buf[abs_idx + key_bytes.len()..];
        if !after.is_empty() && after[0] == KLUA_NUMBER && after.len() >= 9 {
            let bytes: [u8; 8] = after[1..9].try_into().ok()?;
            return Some(f64::from_le_bytes(bytes));
        }
        search_start = abs_idx + 1;
    }
    None
}

/// 从 KLua 序列化的 BLOB 中提取字符串字段
///
/// KLua 格式：key 字符串 + 's'(0x73) + 类型字节(0x06/0x08等) + 字符串内容 + 下一个 's'(0x73) 标记
/// 字符串无长度前缀，以下一个字段起始标记 's'(0x73) 作为结束
fn extract_string_from_blob(buf: &[u8], key: &str) -> Option<String> {
    let key_bytes = key.as_bytes();
    let mut search_start = 0;
    while let Some(idx) = find_subsequence(&buf[search_start..], key_bytes) {
        let abs_idx = search_start + idx;
        let after = &buf[abs_idx + key_bytes.len()..];
        // 字符串标记：'s'(0x73) + 非零类型字节（0x06/0x08 等均可能出现）
        if after.len() >= 2 && after[0] == KLUA_STRING && after[1] != 0x00 {
            let content_start = 2;
            // 查找下一个 's'(0x73) 作为字符串结束
            let content_end = after[content_start..]
                .iter()
                .position(|&b| b == KLUA_STRING)
                .map(|p| content_start + p)
                .unwrap_or(after.len());
            let bytes = &after[content_start..content_end];
            if bytes.is_empty() {
                return None;
            }
            // 茗伊中文字符串以 GBK 或 UTF-8 存储，尝试 UTF-8 解码失败时回退 GBK
            // 注意：BLOB 中字符串内容可能包含前导 0x00 空字节，需同时去除首尾空字节
            return match std::str::from_utf8(bytes) {
                Ok(s) => Some(s.trim_matches('\0').to_string()),
                Err(_) => {
                    let (cow, _, _) = encoding_rs::GBK.decode(bytes);
                    Some(cow.trim_matches('\0').to_string())
                }
            };
        }
        search_start = abs_idx + 1;
    }
    None
}

/// 在父字段之后搜索嵌套 table 中的数值子字段
///
/// 用于解析 KLua 嵌套 table，如 `account_stamina = { current=100, max=200 }`
/// 先定位父字段 parent_key 的位置，再在其后搜索 child_key + 'n' + double
fn extract_nested_double(buf: &[u8], parent_key: &str, child_key: &str) -> Option<f64> {
    let parent_bytes = parent_key.as_bytes();
    let parent_pos = find_subsequence(buf, parent_bytes)?;
    let search_start = parent_pos + parent_bytes.len();
    if search_start >= buf.len() {
        return None;
    }
    let child_bytes = child_key.as_bytes();
    let child_idx = find_subsequence(&buf[search_start..], child_bytes)?;
    let abs_idx = search_start + child_idx;
    let after = &buf[abs_idx + child_bytes.len()..];
    if !after.is_empty() && after[0] == KLUA_NUMBER && after.len() >= 9 {
        let bytes: [u8; 8] = after[1..9].try_into().ok()?;
        return Some(f64::from_le_bytes(bytes));
    }
    None
}

/// 解析 MY_RoleStatistics_RoleStat.tAlertTodayVal 的 BLOB 内容
///
/// BLOB 顶层结构为 `{ d=<数据 table>, v=<版本号 string> }`（由茗伊 Storage.UserSettings.lua 确认）
/// d 包含所有角色统计字段，v 为数据格式版本号
fn parse_role_stat_blob(blob: &[u8]) -> Option<RoleStatData> {
    // 顶层版本号 v（字符串），仅用于日志和兼容性校验
    // 注意："v" 是单字节 key(0x76)，在 double 数据流中极易误匹配
    // 因此对解析结果做版本号格式校验（仅接受数字和点），不合法则丢弃
    let version = extract_string_from_blob(blob, "v")
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.'));

    // 标识字段
    let name = extract_string_from_blob(blob, "name")?;
    let guid = extract_string_from_blob(blob, "guid").unwrap_or_default();
    let account = extract_string_from_blob(blob, "account").unwrap_or_default();
    let region = extract_string_from_blob(blob, "region").unwrap_or_default();
    let server = extract_string_from_blob(blob, "server").unwrap_or_default();

    // 基础属性
    let force_id = extract_double_from_blob(blob, "force").unwrap_or(0.0) as i32;
    let level = extract_double_from_blob(blob, "level").unwrap_or(0.0) as i32;
    let equip_score = extract_double_from_blob(blob, "equip_score").unwrap_or(0.0) as i32;
    let achievement_score =
        extract_double_from_blob(blob, "achievement_score").unwrap_or(0.0) as i32;
    let pet_score = extract_double_from_blob(blob, "pet_score").unwrap_or(0.0) as i32;

    // 货币（money 为嵌套 table { nGold, nSilver, nCopper }，通过父字段定位子字段避免误匹配）
    let money_gold = extract_nested_double(blob, "money", "nGold").unwrap_or(0.0) as i64;
    let money_silver = extract_nested_double(blob, "money", "nSilver").unwrap_or(0.0) as i64;
    let money_copper = extract_nested_double(blob, "money", "nCopper").unwrap_or(0.0) as i64;
    let justice = extract_double_from_blob(blob, "justice").unwrap_or(0.0) as i32;

    // 体力/精力（嵌套 table { current, max }，current/max 子字段名太通用，必须通过父字段定位）
    let account_stamina_current =
        extract_nested_double(blob, "account_stamina", "current").unwrap_or(0.0) as i32;
    let account_stamina_max =
        extract_nested_double(blob, "account_stamina", "max").unwrap_or(0.0) as i32;
    let role_stamina_current =
        extract_nested_double(blob, "role_stamina", "current").unwrap_or(0.0) as i32;
    let role_stamina_max = extract_nested_double(blob, "role_stamina", "max").unwrap_or(0.0) as i32;

    // 元数据
    let time = extract_double_from_blob(blob, "time").unwrap_or(0.0) as i64;

    if name.is_empty() {
        return None;
    }

    log::debug!(
        "[AnalyzeRoles] 解析角色: {} (server={}, force={}, level={}, equip={}, v={})",
        name,
        server,
        force_id,
        level,
        equip_score,
        version.as_deref().unwrap_or("")
    );

    Some(RoleStatData {
        uid: String::new(), // 由调用方按目录名回填（guid 缺失时的身份兜底）
        guid,
        account,
        region,
        server,
        name,
        force_id,
        level,
        equip_score,
        achievement_score,
        pet_score,
        money_gold,
        money_silver,
        money_copper,
        justice,
        account_stamina_current,
        account_stamina_max,
        role_stamina_current,
        role_stamina_max,
        time,
        version: version.unwrap_or_default(),
    })
}

/// 遍历所有 *@zhcn_hd/userdata/userdata.db，从 RoleStat BLOB 读取角色装分
///
/// 覆盖所有角色目录（含非满级、未登录角色），与 !all-users 全局库互补。
/// 返回原始快照列表（含同名/同身份多目录残留），身份去重与权威身份选择
/// 统一由 select_authoritative_role_stats 处理，不再在此处按 guid 首见去重。
fn read_role_stat_from_all_userdata(game_directory: &Path) -> Vec<RoleStatData> {
    let my_data_path = game_directory.join(GKP_BASE_PATH);
    let mut results = Vec::new();

    let entries = match read_directory_entries(&my_data_path) {
        Ok(e) => e,
        Err(err) => {
            log::warn!("[AnalyzeRoles] 读取 MY#DATA 目录失败: {}", err);
            return results;
        }
    };

    for entry in entries {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }

        let dir_name = entry.file_name().to_string_lossy().to_string();
        // 只处理 *@zhcn_hd 目录，跳过 !all-users、#cache 等
        if !dir_name.ends_with("@zhcn_hd") || dir_name.starts_with('!') || dir_name.starts_with('#')
        {
            continue;
        }

        let db_path = entry.path().join("userdata").join("userdata.db");
        if !db_path.exists() {
            continue;
        }

        let conn = match rusqlite::Connection::open(&db_path) {
            Ok(c) => c,
            Err(e) => {
                log::warn!("[AnalyzeRoles] 打开 {} 失败: {}", db_path.display(), e);
                continue;
            }
        };

        let blob: Vec<u8> = match conn.query_row(
            "SELECT value FROM data WHERE key = 'MY_RoleStatistics_RoleStat.tAlertTodayVal'",
            [],
            |row| row.get(0),
        ) {
            Ok(b) => b,
            Err(_) => continue, // 该角色目录无 RoleStat 数据
        };

        log::info!(
            "[AnalyzeRoles] 目录 {} 的 RoleStat BLOB 长度 {}",
            dir_name,
            blob.len()
        );

        match parse_role_stat_blob(&blob) {
            Some(mut stat) => {
                // 稳定身份：快照 guid 优先（改名/卖号均不变），缺失时回退目录名
                // （注意旧账号迁移残留目录内可能存有当前角色 guid 的旧写入）
                if stat.uid.is_empty() {
                    stat.uid = if stat.guid.is_empty() {
                        dir_name.trim_end_matches("@zhcn_hd").to_string()
                    } else {
                        stat.guid.clone()
                    };
                }
                log::info!(
                    "[AnalyzeRoles] 解析成功: {} (server={}, uid={}, score={}, time={})",
                    stat.name,
                    stat.server,
                    stat.uid,
                    stat.equip_score,
                    stat.time
                );
                results.push(stat);
            }
            None => {
                log::warn!("[AnalyzeRoles] 目录 {} 的 BLOB 解析失败", dir_name);
            }
        }
    }

    log::info!(
        "[AnalyzeRoles] 从角色目录 userdata.db 读取到 {} 条原始快照",
        results.len()
    );
    results
}

fn read_mingyi_role_info(game_directory: &Path) -> Result<Vec<MingYiRoleInfo>, String> {
    let db_path = game_directory.join(MING_YI_DB_PATH);

    if !db_path.exists() {
        return Ok(Vec::new()); // 数据库不存在不算错误
    }

    let conn =
        rusqlite::Connection::open(&db_path).map_err(|e| format!("打开茗伊数据库失败: {}", e))?;

    // 查询所有角色信息（等级过滤只发生在前端显示层，这里全量读取入库）
    let mut stmt = conn
        .prepare(
            "SELECT ownerkey, ownername, servername, ownerforce, ownerlevel, ownerscore, ownersuitindex
             FROM OwnerInfo",
        )
        .map_err(|e| format!("准备查询失败: {}", e))?;

    let role_iter = stmt
        .query_map([], |row| {
            let owner_key_str: String = row.get(0)?;
            let owner_name: String = row.get(1)?;
            let server_name: String = row.get(2)?;
            let force_id: i32 = row.get(3)?;
            let level: i32 = row.get(4)?;
            let ownerscore: String = row.get(5)?;
            let suit_index: Option<i32> = row.get(6).ok();
            Ok((
                owner_key_str,
                owner_name,
                server_name,
                force_id,
                level,
                ownerscore,
                suit_index,
            ))
        })
        .map_err(|e| format!("查询失败: {}", e))?;

    // 第一步：收集所有角色及其有效套装的 ownerkey
    #[derive(Debug)]
    struct RoleBasicInfo {
        owner_key: i64,
        owner_name: String,
        server_name: String,
        force_id: i32,
        level: i32,
        scores: Vec<i32>,
        effective_suit: Option<i32>,
    }

    let mut role_basic_infos: Vec<RoleBasicInfo> = Vec::new();
    let mut equip_query_params: Vec<(i64, i32)> = Vec::new(); // (owner_key, suit_index)

    for role_result in role_iter {
        let (owner_key_str, owner_name, server_name, force_id, level, ownerscore, suit_index) =
            role_result.map_err(|e| format!("读取数据失败: {}", e))?;
        let owner_key: i64 = owner_key_str.parse().unwrap_or(0);
        let scores = parse_ownerscore(&ownerscore);

        // 确定使用哪套装备解析心法
        let effective_suit = suit_index
            .filter(|&idx| (1..=4).contains(&idx))
            .or_else(|| {
                scores
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, &score)| score)
                    .map(|(i, _)| (i + 1) as i32)
                    .filter(|&idx| (1..=4).contains(&idx) && scores[(idx - 1) as usize] > 0)
            });

        if let Some(suit) = effective_suit {
            equip_query_params.push((owner_key, suit));
        }

        role_basic_infos.push(RoleBasicInfo {
            owner_key,
            owner_name,
            server_name,
            force_id,
            level,
            scores,
            effective_suit,
        });
    }

    // 第二步：批量查询所有角色对应套装的装备描述
    use std::collections::HashMap;
    let mut equip_descs_map: HashMap<(i64, i32), Vec<String>> = HashMap::new();

    if !equip_query_params.is_empty() {
        // 构建批量查询 SQL
        let placeholders: Vec<String> = equip_query_params
            .iter()
            .map(|_| "(ownerkey = ? AND suitindex = ? AND boxtype = 0)".to_string())
            .collect();
        let sql = format!(
            "SELECT ownerkey, suitindex, `desc` FROM EquipItems WHERE {}",
            placeholders.join(" OR ")
        );

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("准备装备查询失败: {}", e))?;

        let mut params: Vec<String> = Vec::with_capacity(equip_query_params.len() * 2);
        for (owner_key, suit_index) in &equip_query_params {
            params.push(owner_key.to_string());
            params.push(suit_index.to_string());
        }

        let param_refs: Vec<&dyn rusqlite::ToSql> =
            params.iter().map(|p| p as &dyn rusqlite::ToSql).collect();

        let rows = stmt
            .query_map(param_refs.as_slice(), |row| {
                let ownerkey_str: String = row.get(0)?;
                let suitindex: i32 = row.get(1)?;
                let desc: String = row.get(2)?;
                Ok((ownerkey_str, suitindex, desc))
            })
            .map_err(|e| format!("查询装备描述失败: {}", e))?;

        for (ownerkey_str, suitindex, desc) in rows.flatten() {
            if let Ok(ok) = ownerkey_str.parse::<i64>() {
                equip_descs_map
                    .entry((ok, suitindex))
                    .or_default()
                    .push(desc);
            }
        }
    }

    // 第三步：处理每个角色，解析心法
    let mut roles = Vec::new();
    for role_info in role_basic_infos {
        let normalized_name =
            normalize_mingyi_role_name(&role_info.owner_name, &role_info.server_name);

        // 从预加载的装备描述中解析心法
        let (kungfu_id, kungfu_name) = if let Some(suit) = role_info.effective_suit {
            let descs = equip_descs_map
                .get(&(role_info.owner_key, suit))
                .cloned()
                .unwrap_or_default();
            resolve_kungfu_from_descs(&descs, role_info.force_id)
                .map(|(k_id, k_name)| (Some(k_id), Some(k_name)))
                .unwrap_or((None, None))
        } else {
            (None, None)
        };

        roles.push(MingYiRoleInfo {
            owner_key: role_info.owner_key,
            owner_name: normalized_name,
            server_name: role_info.server_name,
            force_id: role_info.force_id,
            level: role_info.level,
            scores: role_info.scores,
            effective_suit: role_info.effective_suit.unwrap_or(1),
            kungfu_id,
            kungfu_name,
        });
    }

    Ok(roles)
}

/// 权威身份表：(角色名, 区服) → 当前持有该名字的角色 uid
type RoleAuthority = std::collections::HashMap<(String, String), String>;

/// 判断茗伊装备库某一行是否属于当前持有该名字的角色
///
/// 没有权威信息（该名字在角色目录里没有任何快照）时视为可用，
/// 维持旧行为，避免只有全局库数据的用户被误伤。
fn is_authoritative_mingyi_row(mingyi_role: &MingYiRoleInfo, authority: &RoleAuthority) -> bool {
    match authority.get(&(
        mingyi_role.owner_name.clone(),
        mingyi_role.server_name.clone(),
    )) {
        Some(uid) => mingyi_role.owner_key.to_string() == *uid,
        None => true,
    }
}

/// 在茗伊装备库中查找角色信息（权威身份优先）
///
/// - (name, server) 命中权威身份时，**仅按 uid 精确匹配**，匹配不到直接返回 None：
///   同名旧角色（已卖号 / 名字被新角色改名复用）的装备库行绝不能串到当前角色；
/// - 无权威信息时维持原有 name+server 匹配，并在区服名写法不一致时回退仅按名字。
fn find_mingyi_role<'a>(
    mingyi_roles: &'a [MingYiRoleInfo],
    authority: &RoleAuthority,
    role_name: &str,
    server_name: &str,
) -> Option<&'a MingYiRoleInfo> {
    if let Some(uid) = authority.get(&(role_name.to_string(), server_name.to_string())) {
        // 解析一次 uid，避免对每个候选角色都做一次 i64 → String 分配
        return uid
            .trim()
            .parse::<i64>()
            .ok()
            .and_then(|owner_key| mingyi_roles.iter().find(|r| r.owner_key == owner_key));
    }
    mingyi_roles
        .iter()
        .find(|r| r.owner_name == role_name && r.server_name == server_name)
        .or_else(|| mingyi_roles.iter().find(|r| r.owner_name == role_name))
}

/// 按 uid 精确匹配装备库记录
///
/// uid 是角色实体身份，改名、换账号都不变，是消歧的首选依据。
fn find_mingyi_role_by_uid<'a>(
    mingyi_roles: &'a [MingYiRoleInfo],
    uid: Option<&str>,
) -> Option<&'a MingYiRoleInfo> {
    let owner_key = uid?.trim().parse::<i64>().ok()?;
    mingyi_roles.iter().find(|r| r.owner_key == owner_key)
}

/// 为某个角色解析装备库记录：已知 uid 时**只按 uid 匹配**，未知时回退权威身份。
///
/// 已知 uid 却不按 uid 命中的情况只有两种：该角色没有装备库记录（从未被
/// 装备库采集），或装备库数据过期。此时直接返回 None，绝不回退到名字匹配 ——
/// 否则同名角色分属不同账号时，会把另一个角色的门派/装分写进来。
fn find_mingyi_role_for<'a>(
    mingyi_roles: &'a [MingYiRoleInfo],
    authority: &RoleAuthority,
    uid: Option<&str>,
    role_name: &str,
    server_name: &str,
) -> Option<&'a MingYiRoleInfo> {
    match uid.map(str::trim) {
        Some(uid) if !uid.is_empty() => find_mingyi_role_by_uid(mingyi_roles, Some(uid)),
        _ => find_mingyi_role(mingyi_roles, authority, role_name, server_name),
    }
}

/// 同名角色身份去重与权威身份选择（纯函数，便于回归测试）
///
/// 背景：JX3 同区服角色名唯一，但名字可以跨时间被复用（角色被卖、新角色改名顶上），
/// my#data 下会残留同名旧角色的冻结快照；角色目录快照仅随本人登录更新，
/// 因此「同名中快照时间最新者」即当前持有该名字的角色。
///
/// 规则：
/// 1. 同 uid（快照 guid，缺失时用目录名）的多条快照取时间最新 —— 旧账号迁移残留
///    目录会保留同一角色的旧写入；
/// 2. 同 (name, server) 的多个 uid 取时间最新 —— 被卖掉的旧角色文件夹永远冻结
///    在卖出前，绝不应再胜出。
///
/// 返回 (权威快照列表, 权威身份表)。
fn select_authoritative_role_stats(stats: Vec<RoleStatData>) -> (Vec<RoleStatData>, RoleAuthority) {
    // 第一步：同 uid 取快照时间最新（时间相同时按 uid 排序保证确定性）
    let mut best_by_uid: std::collections::HashMap<String, RoleStatData> =
        std::collections::HashMap::new();
    for stat in stats {
        let newer = match best_by_uid.get(&stat.uid) {
            Some(prev) => (stat.time, &stat.uid) > (prev.time, &prev.uid),
            None => true,
        };
        if newer {
            best_by_uid.insert(stat.uid.clone(), stat);
        }
    }

    // 第二步：同 (name, server) 取快照时间最新 → 当前持有该名字的角色
    let mut best_by_name: std::collections::HashMap<(String, String), RoleStatData> =
        std::collections::HashMap::new();
    for stat in best_by_uid.into_values() {
        let key = (stat.name.clone(), stat.server.clone());
        let newer = match best_by_name.get(&key) {
            Some(prev) => (stat.time, &stat.uid) > (prev.time, &prev.uid),
            None => true,
        };
        if newer {
            best_by_name.insert(key, stat);
        }
    }

    let authority: RoleAuthority = best_by_name
        .iter()
        .map(|(key, stat)| (key.clone(), stat.uid.clone()))
        .collect();
    (best_by_name.into_values().collect(), authority)
}

/// 角色 uid 索引
///
/// - `by_account`：(账号, 角色名, 区服) → uid，精确匹配，回填历史 roles 行只能用它；
/// - `by_name_server`：(角色名, 区服) → (uid, 候选数)，用于快照 account 是历史账号、
///   账号维度匹配不到时的唯一候选回退（同服同名一般唯一，存在多个候选则不猜）。
#[derive(Debug, Clone, Default)]
struct UidIndex {
    by_account: std::collections::HashMap<(String, String, String), String>,
    by_name_server: std::collections::HashMap<(String, String), (String, usize)>,
}

impl UidIndex {
    /// 是否没有任何可回填的账号维度映射
    fn is_empty(&self) -> bool {
        self.by_account.is_empty()
    }

    /// 解析某账号下某角色对应的 uid
    ///
    /// 1. 账号维度精确命中；
    /// 2. 快照 account 可能是历史账号（角色改过账号名或长期未登录），
    ///    此时若该（名字, 区服）只有一个候选 uid，直接采用（同服角色名唯一）；
    /// 3. 存在多个候选说明确有名重复，返回 None，交给权威身份兜底，绝不猜测。
    fn resolve(&self, account: &str, name: &str, server: &str) -> Option<&str> {
        let trimmed_name = name.trim();
        let trimmed_server = server.trim();
        if let Some(uid) = self.by_account.get(&(
            account.to_string(),
            trimmed_name.to_string(),
            trimmed_server.to_string(),
        )) {
            return Some(uid);
        }
        match self
            .by_name_server
            .get(&(trimmed_name.to_string(), trimmed_server.to_string()))
        {
            Some((uid, 1)) => Some(uid),
            _ => None,
        }
    }
}

/// 从角色目录快照中选出「每个账号下每个角色名」当前对应的 uid
///
/// 规则与 select_authoritative_role_stats 一致：
/// 1. 同 uid 的多条快照取时间最新（旧账号迁移残留目录）；
/// 2. 同 (账号, 角色名, 区服) 的多个 uid 取时间最新（改名前的旧角色不会胜出）。
///
/// account 或 guid 缺失的快照无法用于回填，直接跳过。
fn select_uid_index(stats: &[RoleStatData]) -> UidIndex {
    // 第一步：同 uid 取快照时间最新
    let mut best_by_uid: std::collections::HashMap<&str, &RoleStatData> =
        std::collections::HashMap::new();
    for stat in stats {
        if stat.account.is_empty() || stat.guid.is_empty() {
            continue;
        }
        let newer = match best_by_uid.get(stat.uid.as_str()) {
            Some(prev) => (stat.time, stat.uid.as_str()) > (prev.time, prev.uid.as_str()),
            None => true,
        };
        if newer {
            best_by_uid.insert(stat.uid.as_str(), stat);
        }
    }

    // 第二步：同 (账号, 角色名, 区服) 取快照时间最新
    let mut best_by_account: std::collections::HashMap<(&str, &str, &str), &RoleStatData> =
        std::collections::HashMap::new();
    for stat in best_by_uid.into_values() {
        let key = (stat.account.as_str(), stat.name.trim(), stat.server.trim());
        let newer = match best_by_account.get(&key) {
            Some(prev) => (stat.time, stat.uid.as_str()) > (prev.time, prev.uid.as_str()),
            None => true,
        };
        if newer {
            best_by_account.insert(key, stat);
        }
    }

    let mut index = UidIndex::default();
    for ((account, name, server), stat) in best_by_account {
        index.by_account.insert(
            (account.to_string(), name.to_string(), server.to_string()),
            stat.guid.clone(),
        );

        // 同（名字, 区服）的候选计数：只有唯一候选时 resolve 才会采用该 uid
        let entry = index
            .by_name_server
            .entry((name.to_string(), server.to_string()))
            .or_insert_with(|| (stat.guid.clone(), 0));
        entry.1 += 1;
    }
    index
}

/// 角色目录快照派生出的身份信息
///
/// 一次读取同时产出两份映射：
/// - authority：同名角色只保留当前持有人，用于解析门派/心法/装分；
/// - uids：账号维度 uid 索引，用于回填 roles.mingyi_uid 与扫描/导入时识别角色。
#[derive(Debug, Clone, Default)]
struct RoleIdentities {
    authority: RoleAuthority,
    uids: UidIndex,
}

/// 读取角色身份信息（权威身份 + uid 索引）
fn read_role_identities(game_directory: &Path) -> RoleIdentities {
    let stats = read_role_stat_from_all_userdata(game_directory);
    let uids = select_uid_index(&stats);
    let (_, authority) = select_authoritative_role_stats(stats);
    RoleIdentities { authority, uids }
}

/// 回填历史 roles 行的 mingyi_uid（幂等）
///
/// 只填 mingyi_uid 为空的记录，已有 uid 的行绝不覆盖（避免把当前身份写回历史角色）；
/// 通过 accounts.account_name 限定账号，同名角色分属不同账号时各填各的 uid。
/// 角色名按去掉空格（含全角空格）归一化后比较，兼容目录名残留空格。
///
/// 返回实际回填的行数。
fn backfill_role_mingyi_uids(
    conn: &rusqlite::Connection,
    index: &UidIndex,
) -> Result<usize, String> {
    if index.is_empty() {
        return Ok(0);
    }
    // 单事务批量回填：每条 UPDATE 单独提交会产生 N 次 WAL 写入与锁获取，
    // 并在与其它命令并发时放大 SQLITE_BUSY 概率
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("回填角色 uid 事务开启失败: {}", e))?;
    let mut updated = 0;
    for ((account, name, server), uid) in &index.by_account {
        let affected = tx
            .execute(
                "UPDATE roles SET mingyi_uid = ?1 \
                 WHERE mingyi_uid IS NULL \
                   AND server = ?3 \
                   AND REPLACE(REPLACE(name, ' ', ''), '　', '') = REPLACE(REPLACE(?2, ' ', ''), '　', '') \
                   AND account_id IN (SELECT id FROM accounts WHERE account_name = ?4)",
                params![uid, name, server, account],
            )
            .map_err(|e| format!("回填角色 uid 失败: {}", e))?;
        updated += affected;
    }
    tx.commit()
        .map_err(|e| format!("回填角色 uid 提交失败: {}", e))?;
    if updated > 0 {
        log::info!("[GameDirectory] 已回填 {} 个历史角色的茗伊 uid", updated);
    }
    Ok(updated)
}

/// 按茗伊 uid 查已登记角色的主键
///
/// uid 绑定角色实体：改名、转服都不变，因此是读取侧最可靠的身份线索。
/// 同一 uid 存在重复行（历史重复导入）时取最近更新的那一条。
/// 返回 None 表示库中没有该 uid（历史数据未回填或不是本机登记的角色）。
pub(crate) fn find_registered_role_id_by_uid(
    conn: &rusqlite::Connection,
    uid: &str,
) -> Option<String> {
    let uid = uid.trim();
    if uid.is_empty() {
        return None;
    }
    conn.query_row(
        "SELECT id FROM roles WHERE mingyi_uid = ? ORDER BY updated_at DESC, id DESC LIMIT 1",
        params![uid],
        |row| row.get(0),
    )
    .ok()
}

/// 按 uid 同步已登记角色的角色名与区服（改名、转服跟随）
///
/// 仅当 uid 命中且名称/区服确实变化时才更新，返回是否发生更新。
/// 名称或区服为空时跳过，避免把快照里的空值写成正式数据。
pub(crate) fn sync_registered_role_identity(
    conn: &rusqlite::Connection,
    uid: &str,
    name: &str,
    server: &str,
    timestamp: &str,
) -> Result<bool, String> {
    let uid = uid.trim();
    let name = name.trim();
    let server = server.trim();
    if uid.is_empty() || name.is_empty() || server.is_empty() {
        return Ok(false);
    }
    let affected = conn
        .execute(
            "UPDATE OR IGNORE roles SET name = ?2, server = ?3, updated_at = ?4 \
             WHERE mingyi_uid = ?1 AND (name <> ?2 OR server <> ?3)",
            params![uid, name, server, timestamp],
        )
        .map_err(|e| format!("同步角色身份失败: {}", e))?;
    if affected == 0 {
        // 区分「本来就不需要更新」与「目标名字已被同账号另一个角色占用」
        let pending: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM roles WHERE mingyi_uid = ?1 AND (name <> ?2 OR server <> ?3)",
                params![uid, name, server],
                |row| row.get(0),
            )
            .unwrap_or(0);
        if pending > 0 {
            log::warn!(
                "[GameDirectory] 角色改名/转服被唯一约束阻止（目标名字已存在）: uid={}, name={}, server={}",
                uid,
                name,
                server
            );
        }
        return Ok(false);
    }
    Ok(true)
}

/// 在 roles 表中按「角色名 + 区服」严格定位角色记录。
///
/// 不同账号在同一区服可以有同名角色（角色名只在同账号同区服唯一），
/// 因此已知账号名时联表 `accounts` 精确消歧；账号名对不上时才退回
/// 「名字 + 区服」匹配。名字比较忽略半角/全角空格。
///
/// 返回 (角色主键, 账号主键) 以及是否由账号名精确命中（供调用方判断结果是否可能歧义）。
///
/// 扫描路径（info.jx3dat 身份）与导入/刷新路径共用这一份实现，避免两处判定漂移；
/// 「仅按名字」的宽松回退只由 [`find_registered_role_id`] 在明确需要时追加。
pub(crate) fn find_registered_role_row(
    conn: &rusqlite::Connection,
    role_name: &str,
    server_name: &str,
    account_name: &str,
) -> (Option<(String, String)>, bool) {
    if !account_name.is_empty() {
        let by_account = conn
            .query_row(
                "SELECT r.id, r.account_id FROM roles r \
                 JOIN accounts a ON a.id = r.account_id \
                 WHERE REPLACE(REPLACE(r.name, ' ', ''), '\u{3000}', '') = REPLACE(REPLACE(?1, ' ', ''), '\u{3000}', '') \
                 AND r.server = ?2 AND a.account_name = ?3 \
                 ORDER BY r.updated_at DESC, r.id DESC LIMIT 1",
                params![role_name, server_name, account_name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();
        if by_account.is_some() {
            return (by_account, true);
        }
    }
    let by_name = conn
        .query_row(
            "SELECT r.id, r.account_id FROM roles r \
             WHERE REPLACE(REPLACE(r.name, ' ', ''), '\u{3000}', '') = REPLACE(REPLACE(?1, ' ', ''), '\u{3000}', '') \
             AND r.server = ?2 ORDER BY r.updated_at DESC, r.id DESC LIMIT 1",
            params![role_name, server_name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok();
    (by_name, false)
}

/// 按角色名 + 区服查已登记角色的主键
///
/// 优先级：茗伊 uid（改名/转服后仍命中）→ 账号 + 名字 + 区服 →
/// 名字 + 区服 → 仅名字。已知归属账号时必须联表 `accounts` 精确匹配，
/// 避免把门派/装分更新到另一个账号的同名角色身上。
///
/// 同一区服一般不允许多个同名角色，出现多行只可能是历史重复数据，
/// 因此每一级都按 `updated_at` 取最近更新的一行，保证结果确定。
fn find_registered_role_id(
    conn: &rusqlite::Connection,
    role_name: &str,
    server_name: &str,
    account_name: &str,
    mingyi_uid: &str,
) -> Option<String> {
    if let Some(role_id) = find_registered_role_id_by_uid(conn, mingyi_uid) {
        return Some(role_id);
    }
    if let Some((role_id, _)) =
        find_registered_role_row(conn, role_name, server_name, account_name).0
    {
        return Some(role_id);
    }
    // 回退：仅按 name 查找（server 可能为空或不一致）。
    // 这条宽松回退只用于导入/刷新装分，扫描路径不追加，避免把记录写到别的区服。
    conn.query_row(
        "SELECT id FROM roles WHERE REPLACE(REPLACE(name, ' ', ''), '\u{3000}', '') = REPLACE(REPLACE(?1, ' ', ''), '\u{3000}', '') \
         ORDER BY updated_at DESC, id DESC LIMIT 1",
        params![role_name],
        |row| row.get(0),
    )
    .ok()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedRole {
    pub name: String,
    pub region: String,
    pub server: String,
    pub force_id: Option<i32>,       // 门派ID
    pub force_name: Option<String>,  // 门派名称
    pub kungfu_id: Option<i32>,      // 心法ID
    pub kungfu_name: Option<String>, // 心法名称
    pub level: Option<i32>,          // 角色等级
    pub score: Option<i32>,          // 装备分数（第一套）
    pub scores: Option<Vec<i32>>,    // 所有套装的装备分数 [第1套, 第2套, 第3套, 第4套]
    pub mingyi_uid: Option<String>,  // 茗伊角色 uid（稳定身份，用于区分同名角色）
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedAccount {
    pub account_name: String,
    pub roles: Vec<ParsedRole>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GkpFileInfo {
    pub file_path: String,
    pub file_name: String,
    pub timestamp: i64,
    pub player_count: i32,
    pub map_name: String,
    pub role_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveRole {
    pub name: String,
    pub server: String,
    pub region: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameDirectoryScanResult {
    pub success: bool,
    pub accounts: Vec<ParsedAccount>,
    pub gkp_files: Vec<GkpFileInfo>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GamePathValidationDetails {
    pub checked_path: String,
    pub expected_structure: String,
    pub current_structure: String,
    pub missing_directories: Vec<String>,
    pub check_time: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GamePathValidationResult {
    pub is_valid: bool,
    pub message: String,
    pub details: Option<GamePathValidationDetails>,
}

fn trim_trailing_separators(path: &str) -> &str {
    path.trim_end_matches(['\\', '/'])
}

fn split_windows_path(path: &str) -> Vec<&str> {
    trim_trailing_separators(path)
        .split(['\\', '/'])
        .filter(|segment| !segment.is_empty())
        .collect()
}

pub fn resolve_game_runtime_directory(path: &str) -> String {
    let trimmed = trim_trailing_separators(path.trim());
    if trimmed.is_empty() {
        return String::new();
    }

    let segments = split_windows_path(trimmed);
    if let Some(seasun_index) = segments
        .iter()
        .position(|segment| segment.eq_ignore_ascii_case("seasungame"))
    {
        let mut resolved: Vec<&str> = segments[..=seasun_index].to_vec();
        resolved.extend(GAME_RUNTIME_SUFFIX);
        return resolved.join("\\");
    }

    trimmed.to_string()
}

fn read_directory_entries(path: &Path) -> Result<Vec<fs::DirEntry>, String> {
    fs::read_dir(path)
        .map_err(|error| format!("读取目录失败: {} ({error})", path.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("遍历目录失败: {} ({error})", path.display()))
}

fn parse_gkp_file_name(file_name: &str) -> Option<(i64, i32, String)> {
    let suffix = ".gkp.jx3dat";
    let stripped = file_name.strip_suffix(suffix)?;
    let (timestamp_str, rest) = stripped.split_once('_')?;
    let people_marker = "人";
    let marker_index = rest.find(people_marker)?;
    let player_count = rest[..marker_index].parse::<i32>().ok()?;
    let map_name = rest[marker_index + people_marker.len()..]
        .trim()
        .to_string();
    if map_name.is_empty() {
        return None;
    }

    let naive = NaiveDateTime::parse_from_str(timestamp_str, "%Y-%m-%d-%H-%M-%S").ok()?;
    Some((naive.and_utc().timestamp_millis(), player_count, map_name))
}

fn scan_userdata_directory(
    game_directory: &Path,
    mingyi_roles: &[MingYiRoleInfo],
    identities: &RoleIdentities,
) -> Result<Vec<ParsedAccount>, String> {
    let userdata_path = game_directory.join(USERDATA_BASE_PATH);
    let mut accounts = Vec::new();

    for account_entry in read_directory_entries(&userdata_path)? {
        let Ok(file_type) = account_entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }

        let account_name = account_entry.file_name().to_string_lossy().to_string();
        let mut roles = Vec::new();
        let account_path = account_entry.path();

        for region_entry in read_directory_entries(&account_path).unwrap_or_default() {
            let Ok(region_type) = region_entry.file_type() else {
                continue;
            };
            if !region_type.is_dir() {
                continue;
            }

            let region_name = region_entry.file_name().to_string_lossy().to_string();
            let region_path = region_entry.path();

            for server_entry in read_directory_entries(&region_path).unwrap_or_default() {
                let Ok(server_type) = server_entry.file_type() else {
                    continue;
                };
                if !server_type.is_dir() {
                    continue;
                }

                let server_name = server_entry.file_name().to_string_lossy().to_string();
                let server_path = server_entry.path();

                for role_entry in read_directory_entries(&server_path).unwrap_or_default() {
                    let Ok(role_type) = role_entry.file_type() else {
                        continue;
                    };
                    if !role_type.is_dir() {
                        continue;
                    }

                    let role_name = role_entry.file_name().to_string_lossy().to_string();

                    // 该账号下这个角色名对应的 uid（改名前的旧角色不会命中；
                    // 快照账号是历史账号时按同服同名唯一候选回退）
                    let mingyi_uid = identities
                        .uids
                        .resolve(&account_name, &role_name, &server_name)
                        .map(str::to_string);

                    // 从茗伊数据库获取职业和装备分数信息：uid 精确优先，
                    // 未知 uid 时才按（名字, 区服）的权威身份匹配
                    let mingyi_info = find_mingyi_role_for(
                        mingyi_roles,
                        &identities.authority,
                        mingyi_uid.as_deref(),
                        &role_name,
                        &server_name,
                    );

                    // 获取当前套装对应的装分（effective_suit 指向当前使用的套装）
                    let current_score = mingyi_info
                        .as_ref()
                        .and_then(|info| {
                            info.scores.get((info.effective_suit - 1) as usize).copied()
                        })
                        .unwrap_or(0);

                    let (force_id, force_name, kungfu_id, kungfu_name, level, score, scores) =
                        if let Some(info) = mingyi_info {
                            (
                                Some(info.force_id),
                                kungfu_data::get_force_name(info.force_id),
                                info.kungfu_id,
                                info.kungfu_name.clone(),
                                Some(info.level),
                                Some(current_score),
                                Some(info.scores.clone()),
                            )
                        } else {
                            (None, None, None, None, None, None, None)
                        };

                    // 同账号同服务器下按角色名（trim 归一化）去重
                    // 避免目录名含不可见字符或历史残留导致同一角色重复显示
                    let normalized_name = role_name.trim();
                    let duplicate_idx = roles.iter().position(|r: &ParsedRole| {
                        r.server == server_name && r.name.trim() == normalized_name
                    });

                    if let Some(idx) = duplicate_idx {
                        // 同账号同区服下重名只可能来自不可见字符目录或历史残留，
                        // 已按权威身份解析过的信息才是可信的，不再比较装分高低
                        // （旧实现保留装分更高项，会把同名旧角色的高装分顶上来）
                        if force_id.is_some() {
                            roles[idx].force_id = force_id;
                            roles[idx].force_name = force_name;
                            roles[idx].kungfu_id = kungfu_id;
                            roles[idx].kungfu_name = kungfu_name;
                            roles[idx].level = level;
                            roles[idx].score = score;
                            roles[idx].scores = scores;
                        }
                        if mingyi_uid.is_some() {
                            roles[idx].mingyi_uid = mingyi_uid;
                        }
                        log::warn!(
                            "扫描角色目录：发现重复角色 {}/{}，已合并",
                            server_name,
                            role_name
                        );
                    } else {
                        roles.push(ParsedRole {
                            name: role_name,
                            region: region_name.clone(),
                            server: server_name.clone(),
                            force_id,
                            force_name,
                            kungfu_id,
                            kungfu_name,
                            level,
                            score,
                            scores,
                            mingyi_uid,
                        });
                    }
                }
            }
        }

        if !roles.is_empty() {
            accounts.push(ParsedAccount {
                account_name,
                roles,
            });
        }
    }

    Ok(accounts)
}

/// 简单的账号角色扫描，只获取基本信息，不包含门派/心法/装分
fn scan_userdata_directory_basic(game_directory: &Path) -> Result<Vec<ParsedAccount>, String> {
    let userdata_path = game_directory.join(USERDATA_BASE_PATH);
    let mut accounts = Vec::new();

    for account_entry in read_directory_entries(&userdata_path)? {
        let Ok(file_type) = account_entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }

        let account_name = account_entry.file_name().to_string_lossy().to_string();
        let mut roles = Vec::new();
        let account_path = account_entry.path();

        for region_entry in read_directory_entries(&account_path).unwrap_or_default() {
            let Ok(region_type) = region_entry.file_type() else {
                continue;
            };
            if !region_type.is_dir() {
                continue;
            }

            let region_name = region_entry.file_name().to_string_lossy().to_string();
            let region_path = region_entry.path();

            for server_entry in read_directory_entries(&region_path).unwrap_or_default() {
                let Ok(server_type) = server_entry.file_type() else {
                    continue;
                };
                if !server_type.is_dir() {
                    continue;
                }

                let server_name = server_entry.file_name().to_string_lossy().to_string();
                let server_path = server_entry.path();

                for role_entry in read_directory_entries(&server_path).unwrap_or_default() {
                    let Ok(role_type) = role_entry.file_type() else {
                        continue;
                    };
                    if !role_type.is_dir() {
                        continue;
                    }

                    let role_name = role_entry.file_name().to_string_lossy().to_string();

                    // 只获取基本信息，不从茗伊数据库获取门派/心法/装分
                    roles.push(ParsedRole {
                        name: role_name,
                        region: region_name.clone(),
                        server: server_name.clone(),
                        force_id: None,
                        force_name: None,
                        kungfu_id: None,
                        kungfu_name: None,
                        level: None,
                        score: None,
                        scores: None,
                        mingyi_uid: None,
                    });
                }
            }
        }

        if !roles.is_empty() {
            accounts.push(ParsedAccount {
                account_name,
                roles,
            });
        }
    }

    Ok(accounts)
}

fn scan_gkp_files_directory(
    game_directory: &Path,
    active_roles: &[ActiveRole],
) -> Result<Vec<GkpFileInfo>, String> {
    let gkp_base_path = game_directory.join(GKP_BASE_PATH);
    let mut files = Vec::new();

    for entry in read_directory_entries(&gkp_base_path)? {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }

        let entry_name = entry.file_name().to_string_lossy().to_string();
        if !entry_name.ends_with("@zhcn_hd") {
            continue;
        }

        let user_dir_path = entry.path();
        let matched_role_name = if active_roles.is_empty() {
            None
        } else {
            read_directory_entries(&user_dir_path)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|sub_entry| {
                    let file_type = sub_entry.file_type().ok()?;
                    if !file_type.is_dir() {
                        return None;
                    }
                    let sub_name = sub_entry.file_name().to_string_lossy().to_string();
                    active_roles
                        .iter()
                        .find(|role| role.name == sub_name)
                        .map(|_| sub_name)
                })
                .next()
        };

        if !active_roles.is_empty() && matched_role_name.is_none() {
            continue;
        }

        let gkp_dir_path = user_dir_path.join("userdata").join("gkp");
        for gkp_entry in read_directory_entries(&gkp_dir_path).unwrap_or_default() {
            let Ok(gkp_type) = gkp_entry.file_type() else {
                continue;
            };
            if !gkp_type.is_file() {
                continue;
            }

            let file_name = gkp_entry.file_name().to_string_lossy().to_string();
            let Some((timestamp, player_count, map_name)) = parse_gkp_file_name(&file_name) else {
                continue;
            };

            files.push(GkpFileInfo {
                file_path: gkp_entry.path().display().to_string(),
                file_name,
                timestamp,
                player_count,
                map_name,
                role_name: matched_role_name.clone(),
            });
        }
    }

    Ok(files)
}

// 自动解析结果
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoParseResult {
    pub success: bool,
    pub new_accounts: i32,     // 新增账号数
    pub updated_accounts: i32, // 更新账号数
    pub new_roles: i32,        // 新增角色数
    pub updated_roles: i32,    // 更新角色数
    pub error: Option<String>,
}

// 根据复合键生成确定性 UUID
fn generate_uuid_from_key(key: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    format!("{:016x}-auto-0000-0000-000000000000", hasher.finish())
}

/// 前端调用：根据复合键生成确定性 UUID，与后端 generate_uuid_from_key 保持一致
/// 用于手动添加账号/角色时生成与自动导入相同的 ID，避免删除重建后 ID 不一致
#[tauri::command]
pub fn generate_deterministic_uuid(key: String) -> String {
    generate_uuid_from_key(&key)
}

// 自动解析游戏目录并将结果存入数据库
fn auto_parse_and_save(game_directory: &Path) -> Result<AutoParseResult, String> {
    let conn = db::init_db().map_err(|e| format!("数据库初始化失败: {}", e))?;
    let timestamp = db::get_local_timestamp();

    // 读取茗伊数据库
    let mingyi_roles = match read_mingyi_role_info(game_directory) {
        Ok(roles) => {
            log::info!("从茗伊数据库读取到 {} 个角色信息", roles.len());
            roles
        }
        Err(e) => {
            log::warn!("读取茗伊数据库失败: {}", e);
            Vec::new()
        }
    };

    // 扫描 userdata 目录（同名旧角色的门派/装分按权威身份解析）
    let identities = read_role_identities(game_directory);
    let parsed_accounts = scan_userdata_directory(game_directory, &mingyi_roles, &identities)
        .map_err(|e| format!("扫描目录失败: {}", e))?;

    // 历史数据可能没有 uid（V26 之前写入），按账号维度补齐一次
    backfill_role_mingyi_uids(&conn, &identities.uids)?;

    if parsed_accounts.is_empty() {
        return Ok(AutoParseResult {
            success: true,
            new_accounts: 0,
            updated_accounts: 0,
            new_roles: 0,
            updated_roles: 0,
            error: None,
        });
    }

    let mut new_accounts = 0;
    let updated_accounts = 0;
    let mut new_roles = 0;
    let updated_roles = 0;

    for parsed_account in &parsed_accounts {
        let account_id =
            generate_uuid_from_key(&format!("account:{}", parsed_account.account_name));

        // 检查账号是否存在（按 UUID 或按 account_name 双重检查）
        // 旧数据 UUID 是随机的，新 UUID 是确定性的，需要兼容
        let old_account_id: Option<String> = conn
            .query_row(
                "SELECT id FROM accounts WHERE account_name = ?",
                params![parsed_account.account_name.clone()],
                |row| row.get(0),
            )
            .ok();

        match old_account_id {
            Some(_) => {
                // 账号已存在，使用现有 ID，不改变其 UUID
            }
            None => {
                // 账号不存在，插入新账号
                conn.execute(
                    "INSERT INTO accounts (id, account_name, account_type, sort_order, created_at, updated_at)
                     VALUES (?, ?, 'OWN', 0, ?, ?)",
                    params![account_id, parsed_account.account_name, timestamp, timestamp],
                )
                .map_err(|e| format!("插入账号失败: {}", e))?;
                new_accounts += 1;
            }
        }

        // 使用账号 ID（如果账号已存在则是其现有 ID，如果是新插入则是新生成的 ID）
        let account_id_to_use = old_account_id.unwrap_or(account_id);

        // 处理角色
        for parsed_role in &parsed_account.roles {
            let role_id = generate_uuid_from_key(&format!(
                "role:{}:{}:{}:{}",
                parsed_account.account_name,
                parsed_role.name,
                parsed_role.region,
                parsed_role.server
            ));

            // 按角色唯一键查找旧记录：uid 优先（改名/转服后仍命中同一条记录），
            // 其次按 account_id + name + server + region
            let uid_matched_id = parsed_role
                .mingyi_uid
                .as_deref()
                .and_then(|uid| find_registered_role_id_by_uid(&conn, uid));
            if uid_matched_id.is_some() {
                sync_registered_role_identity(
                    &conn,
                    parsed_role.mingyi_uid.as_deref().unwrap_or_default(),
                    &parsed_role.name,
                    &parsed_role.server,
                    &timestamp,
                )?;
            }
            let old_role_id: Option<String> = match uid_matched_id {
                Some(role_id) => Some(role_id),
                None => conn
                    .query_row(
                        "SELECT id FROM roles WHERE account_id = ? AND name = ? AND server = ? AND region = ?",
                        params![
                            account_id_to_use,
                            parsed_role.name.clone(),
                            parsed_role.server.clone(),
                            parsed_role.region.clone()
                        ],
                        |row| row.get(0),
                    )
                    .ok(),
            };

            match old_role_id {
                Some(ref existing_role_id) => {
                    // 检查茗伊数据库是否有该角色的信息
                    if parsed_role.kungfu_name.is_none() {
                        // 茗伊数据库中没有该角色，只修正 sect
                        let old_role_data: Option<(String, String)> = conn
                            .query_row(
                                "SELECT martial, sect FROM roles WHERE id = ?",
                                params![existing_role_id],
                                |row| {
                                    let martial: String = row.get(0)?;
                                    let sect: String = row.get(1)?;
                                    Ok((martial, sect))
                                },
                            )
                            .ok();

                        if let Some((old_martial, old_sect)) = old_role_data {
                            if !old_martial.is_empty() {
                                // martial 不为空，检查 sect 是否需要修正
                                if let Some(expected_sect) =
                                    kungfu_data::get_sect_by_martial(&old_martial)
                                {
                                    if old_sect != expected_sect {
                                        // sect 不正确，修正 sect
                                        conn.execute(
                                            "UPDATE roles SET sect = ?, updated_at = ? WHERE id = ?",
                                            params![expected_sect, timestamp, existing_role_id],
                                        )
                                        .map_err(|e| format!("修正门派失败: {}", e))?;
                                        log::info!(
                                            "角色 {} 的门派已从 {} 修正为 {}",
                                            parsed_role.name,
                                            old_sect,
                                            expected_sect
                                        );
                                    }
                                }
                            }
                            // martial 为空或sect已正确，不做处理
                        }
                        // 跳过后续的通用更新逻辑
                        continue;
                    }

                    // 茗伊数据库中有该角色，正常更新门派、心法、装分、等级
                    conn.execute(
                        "UPDATE roles SET sect = ?, martial = ?, equipment_score = ?, level = ?, \
                         mingyi_uid = COALESCE(?, mingyi_uid), updated_at = ? WHERE id = ?",
                        params![
                            parsed_role.force_name.clone().unwrap_or_default(),
                            parsed_role.kungfu_name.clone().unwrap_or_default(),
                            parsed_role.score.unwrap_or(0) as i64,
                            parsed_role.level.map(|l| l as i64),
                            parsed_role.mingyi_uid.clone(),
                            timestamp,
                            existing_role_id,
                        ],
                    )
                    .map_err(|e| format!("更新角色信息失败: {}", e))?;
                }
                None => {
                    // 角色不存在，插入新角色；唯一索引兜底并发/区域差异导致的重复
                    let inserted = conn
                        .execute(
                            "INSERT OR IGNORE INTO roles (id, account_id, name, server, region, sect, martial, equipment_score, level, mingyi_uid, created_at, updated_at)
                             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                            params![
                                role_id,
                                account_id_to_use,
                                parsed_role.name.clone(),
                                parsed_role.server.clone(),
                                parsed_role.region.clone(),
                                parsed_role.force_name.clone().unwrap_or_default(),
                                parsed_role.kungfu_name.clone().unwrap_or_default(),
                                parsed_role.score.unwrap_or(0) as i64,
                                parsed_role.level.map(|l| l as i64),
                                parsed_role.mingyi_uid.clone(),
                                timestamp,
                                timestamp,
                            ],
                        )
                        .map_err(|e| format!("插入角色失败: {}", e))?;
                    if inserted > 0 {
                        new_roles += 1;
                    } else {
                        log::warn!(
                            "[AutoParse] 已存在同名角色，跳过插入: {} ({})",
                            parsed_role.name,
                            parsed_role.server
                        );
                    }
                }
            }
        }
    }

    log::info!(
        "自动解析完成：新增 {} 个账号，新增 {} 个角色",
        new_accounts,
        new_roles
    );
    Ok(AutoParseResult {
        success: true,
        new_accounts,
        updated_accounts,
        new_roles,
        updated_roles,
        error: None,
    })
}

// 自动解析并保存到数据库的命令
#[tauri::command]
pub fn auto_parse_game_directory(game_directory: String) -> Result<AutoParseResult, String> {
    let runtime_game_directory = resolve_game_runtime_directory(&game_directory);
    let runtime_path = PathBuf::from(&runtime_game_directory);

    if runtime_path.to_string_lossy().is_empty() {
        return Ok(AutoParseResult {
            success: false,
            new_accounts: 0,
            updated_accounts: 0,
            new_roles: 0,
            updated_roles: 0,
            error: Some("非剑网三目录".to_string()),
        });
    }

    auto_parse_and_save(&runtime_path)
}

/// 导入本地账号 - 只从 userdata 目录导入账号和角色基本信息，不包含门派/心法/装分
#[tauri::command]
#[allow(dead_code)]
pub fn import_local_accounts(game_directory: String) -> Result<AutoParseResult, String> {
    let runtime_game_directory = resolve_game_runtime_directory(&game_directory);
    let runtime_path = PathBuf::from(&runtime_game_directory);

    if runtime_path.to_string_lossy().is_empty() {
        return Ok(AutoParseResult {
            success: false,
            new_accounts: 0,
            updated_accounts: 0,
            new_roles: 0,
            updated_roles: 0,
            error: Some("非剑网三目录".to_string()),
        });
    }

    let conn = db::init_db().map_err(|e| format!("数据库初始化失败: {}", e))?;
    let timestamp = db::get_local_timestamp();

    // 扫描 userdata 目录，只获取基本信息
    let parsed_accounts =
        scan_userdata_directory_basic(&runtime_path).map_err(|e| format!("扫描目录失败: {}", e))?;

    if parsed_accounts.is_empty() {
        return Ok(AutoParseResult {
            success: true,
            new_accounts: 0,
            updated_accounts: 0,
            new_roles: 0,
            updated_roles: 0,
            error: None,
        });
    }

    let mut new_accounts = 0;
    let updated_accounts = 0;
    let mut new_roles = 0;
    let updated_roles = 0;

    for parsed_account in &parsed_accounts {
        let account_id =
            generate_uuid_from_key(&format!("account:{}", parsed_account.account_name));

        // 检查账号是否存在
        let old_account_id: Option<String> = conn
            .query_row(
                "SELECT id FROM accounts WHERE account_name = ?",
                params![parsed_account.account_name.clone()],
                |row| row.get(0),
            )
            .ok();

        match old_account_id {
            Some(_) => {
                // 账号已存在，不做任何更新
            }
            None => {
                // 账号不存在，插入新账号
                conn.execute(
                    "INSERT INTO accounts (id, account_name, account_type, sort_order, created_at, updated_at)
                     VALUES (?, ?, 'OWN', 0, ?, ?)",
                    params![account_id, parsed_account.account_name, timestamp, timestamp],
                )
                .map_err(|e| format!("插入账号失败: {}", e))?;
                new_accounts += 1;
            }
        }

        // 使用账号 ID（如果账号已存在则是其现有 ID，如果是新插入则是新生成的 ID）
        let account_id_to_use = old_account_id.unwrap_or(account_id);

        // 处理角色 - 只插入基本信息，不包含门派/心法/装分
        for parsed_role in &parsed_account.roles {
            let role_id = generate_uuid_from_key(&format!(
                "role:{}:{}:{}:{}",
                parsed_account.account_name,
                parsed_role.name,
                parsed_role.region,
                parsed_role.server
            ));

            // 按角色唯一键查找旧记录
            let old_role_id: Option<String> = conn
                .query_row(
                    "SELECT id FROM roles WHERE account_id = ? AND name = ? AND server = ? AND region = ?",
                    params![
                        account_id_to_use,
                        parsed_role.name.clone(),
                        parsed_role.server.clone(),
                        parsed_role.region.clone()
                    ],
                    |row| row.get(0),
                )
                .ok();

            // 只处理新角色，不更新已有角色；唯一索引兜底区域差异导致的重复
            if old_role_id.is_none() {
                let inserted = conn
                    .execute(
                        "INSERT OR IGNORE INTO roles (id, account_id, name, server, region, sect, martial, equipment_score, level, created_at, updated_at)
                         VALUES (?, ?, ?, ?, ?, '', '', 0, ?, ?, ?)",
                        params![
                            role_id,
                            account_id_to_use,
                            parsed_role.name.clone(),
                            parsed_role.server.clone(),
                            parsed_role.region.clone(),
                            parsed_role.level.map(|l| l as i64),
                            timestamp,
                            timestamp,
                        ],
                    )
                    .map_err(|e| format!("插入角色失败: {}", e))?;
                if inserted > 0 {
                    new_roles += 1;
                } else {
                    log::warn!(
                        "[ScanGameDirectory] 已存在同名角色，跳过插入: {} ({})",
                        parsed_role.name,
                        parsed_role.server
                    );
                }
            }
        }
    }

    log::info!(
        "导入本地账号完成：新增 {} 个账号，新增 {} 个角色",
        new_accounts,
        new_roles
    );

    Ok(AutoParseResult {
        success: true,
        new_accounts,
        updated_accounts,
        new_roles,
        updated_roles,
        error: None,
    })
}

/// 角色分析 - 从茗伊数据库分析角色的门派、心法、装分并更新
#[tauri::command]
#[allow(dead_code)]
pub fn analyze_roles(game_directory: String) -> Result<AutoParseResult, String> {
    let runtime_game_directory = resolve_game_runtime_directory(&game_directory);
    let runtime_path = PathBuf::from(&runtime_game_directory);

    if runtime_path.to_string_lossy().is_empty() {
        return Ok(AutoParseResult {
            success: false,
            new_accounts: 0,
            updated_accounts: 0,
            new_roles: 0,
            updated_roles: 0,
            error: Some("非剑网三目录".to_string()),
        });
    }

    let conn = db::init_db().map_err(|e| format!("数据库初始化失败: {}", e))?;
    let timestamp = db::get_local_timestamp();

    // 数据源1：茗伊全局库（!all-users），含心法解析与角色等级
    let mingyi_roles = match read_mingyi_role_info(&runtime_path) {
        Ok(roles) => {
            log::info!(
                "[AnalyzeRoles] 从茗伊全局库读取到 {} 个角色信息",
                roles.len()
            );
            roles
        }
        Err(e) => {
            log::warn!("[AnalyzeRoles] 读取茗伊全局库失败: {}", e);
            Vec::new()
        }
    };

    // 数据源2：各角色目录的 userdata.db，覆盖全量角色（含非满级、未登录）
    // 同名多目录残留（卖号/改名/旧账号迁移）经权威身份选择后，每个 (name, server)
    // 只保留当前持有该名字角色的最新快照，旧角色的冻结快照绝不再参与更新
    let raw_stats = read_role_stat_from_all_userdata(&runtime_path);
    let raw_count = raw_stats.len();
    let uids = select_uid_index(&raw_stats);
    let (role_stats, authority) = select_authoritative_role_stats(raw_stats);
    log::info!(
        "[AnalyzeRoles] 角色目录 userdata.db 读取到 {} 条原始快照，权威身份去重后 {} 个角色",
        raw_count,
        role_stats.len()
    );

    let updated_accounts = 0;
    let new_roles = 0;
    let mut updated_roles = 0;

    // 改名/转服跟随：uid 命中的历史记录先同步角色名与区服，
    // 否则后续按名字查找会一直停在旧名字上（复制目录、转服都会触发）
    let mut renamed_roles = 0;
    for stat in &role_stats {
        if sync_registered_role_identity(&conn, &stat.guid, &stat.name, &stat.server, &timestamp)? {
            renamed_roles += 1;
            log::info!(
                "[AnalyzeRoles] 已按 uid 同步角色名/区服: {} ({})",
                stat.name,
                stat.server
            );
        }
    }

    // 已通过角色目录处理过的角色名集合（避免重复处理）
    let mut processed_names: std::collections::HashSet<String> = std::collections::HashSet::new();

    // 第一阶段：更新所有匹配的已有角色的装分与等级
    // 装分取值优先级：茗伊装备库（当前穿戴套装） > 角色目录 userdata.db
    // 原因：装备库是逐件装备分数（基础+精炼+镶嵌附魔）求和，可直接复算核对；
    // userdata.db 的口径含马具等额外加成且更新时机更滞后，仅作兜底。
    // uid → 归属账号，供第二阶段把心法写回同一条角色记录（同名角色可能属于不同账号）
    let mut uid_accounts: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for stat in &role_stats {
        if !stat.account.is_empty() {
            uid_accounts.insert(stat.uid.clone(), stat.account.clone());
        }
    }

    for stat in &role_stats {
        // 已知归属账号时联表匹配，避免更新到另一账号的同名角色
        // uid 优先：角色改名/转服后仍能命中同一条记录
        let role_id =
            find_registered_role_id(&conn, &stat.name, &stat.server, &stat.account, &stat.guid);

        if let Some(existing_role_id) = role_id {
            processed_names.insert(stat.name.clone());

            let force_name = kungfu_data::get_force_name(stat.force_id);
            // 角色稳定身份：写入 mingyi_uid，供后续按 uid 识别改名/同名旧角色
            let mingyi_uid = (!stat.guid.is_empty()).then(|| stat.guid.clone());

            // 优先取茗伊装备库中「当前穿戴套装」（ownersuitindex）的装分
            // 权威身份命中时只认当前持有该名字的 uid，同名旧角色的高装分不会串进来；
            // 快照自带 uid 时按 uid 精确取，避免同名（跨大区同名区服）角色互串
            let mingyi_role = find_mingyi_role_for(
                &mingyi_roles,
                &authority,
                Some(stat.guid.as_str()),
                &stat.name,
                &stat.server,
            );
            let mingyi_score = mingyi_role
                .and_then(|mingyi_role| {
                    mingyi_role
                        .scores
                        .get((mingyi_role.effective_suit - 1) as usize)
                        .copied()
                })
                .filter(|&score| score > 0);

            let (final_score, score_source) = pick_equipment_score(mingyi_score, stat.equip_score);

            // level 无论装分是否有效都应更新（等级读取失败不会影响装分逻辑）
            if final_score > 0 {
                log::info!(
                    "[AnalyzeRoles] 第一阶段更新: {} ({}) score={} (来源={}, 角色目录值={})",
                    stat.name,
                    stat.server,
                    final_score,
                    score_source,
                    stat.equip_score
                );
                conn.execute(
                    "UPDATE roles SET sect = ?, equipment_score = ?, level = ?, \
                     mingyi_uid = COALESCE(?, mingyi_uid), updated_at = ? WHERE id = ?",
                    params![
                        force_name.unwrap_or_default(),
                        final_score as i64,
                        stat.level as i64,
                        mingyi_uid,
                        timestamp,
                        existing_role_id,
                    ],
                )
                .map_err(|e| format!("更新角色装分失败: {}", e))?;
                updated_roles += 1;
            } else {
                conn.execute(
                    "UPDATE roles SET level = ?, mingyi_uid = COALESCE(?, mingyi_uid), \
                     updated_at = ? WHERE id = ?",
                    params![stat.level as i64, mingyi_uid, timestamp, existing_role_id,],
                )
                .map_err(|e| format!("更新角色等级失败: {}", e))?;
                log::warn!(
                    "[AnalyzeRoles] 角色 {} 的装分为0，仅更新 level，跳过 equipment_score 更新",
                    stat.name
                );
            }
        } else {
            log::warn!(
                "[AnalyzeRoles] 第一阶段未匹配: {} ({})",
                stat.name,
                stat.server
            );
        }
    }

    // 第二阶段：用茗伊全局库补充心法信息（角色目录无心法数据）
    // 仅处理已通过角色目录更新过的角色，避免重复处理
    for mingyi_role in &mingyi_roles {
        // 权威身份过滤：该名字当前已属于其他 uid 时，此行是同名旧角色
        // （已卖号 / 名字被新角色改名复用）的装备库数据，跳过不回写，
        // 否则会把第一阶段刚写对的门派/心法再覆盖回旧角色
        if !is_authoritative_mingyi_row(mingyi_role, &authority) {
            log::info!(
                "[AnalyzeRoles] 跳过同名旧角色的装备库行: {} (uid={})",
                mingyi_role.owner_name,
                mingyi_role.owner_key
            );
            continue;
        }

        // 已知该 uid 归属账号时联表匹配，保证写回的是本账号的角色
        let owner_account = uid_accounts
            .get(&mingyi_role.owner_key.to_string())
            .map(String::as_str)
            .unwrap_or_default();
        let mingyi_uid = (mingyi_role.owner_key > 0).then(|| mingyi_role.owner_key.to_string());

        // 仅装备库有记录的角色（目录无快照）也按 uid 跟随改名/转服
        if sync_registered_role_identity(
            &conn,
            mingyi_uid.as_deref().unwrap_or_default(),
            &mingyi_role.owner_name,
            &mingyi_role.server_name,
            &timestamp,
        )? {
            renamed_roles += 1;
            log::info!(
                "[AnalyzeRoles] 已按 uid 同步角色名/区服: {} ({})",
                mingyi_role.owner_name,
                mingyi_role.server_name
            );
        }

        if processed_names.contains(&mingyi_role.owner_name) {
            // 已通过角色目录更新装分，这里只补充心法
            let old_role_id = find_registered_role_id(
                &conn,
                &mingyi_role.owner_name,
                &mingyi_role.server_name,
                owner_account,
                mingyi_uid.as_deref().unwrap_or_default(),
            );

            if let Some(existing_role_id) = old_role_id {
                let force_name = kungfu_data::get_force_name(mingyi_role.force_id);
                conn.execute(
                    "UPDATE roles SET sect = ?, martial = ?, level = ?, \
                     mingyi_uid = COALESCE(?, mingyi_uid), updated_at = ? WHERE id = ?",
                    params![
                        force_name.unwrap_or_default(),
                        mingyi_role.kungfu_name.clone().unwrap_or_default(),
                        mingyi_role.level as i64,
                        mingyi_uid,
                        timestamp,
                        existing_role_id,
                    ],
                )
                .map_err(|e| format!("更新角色心法失败: {}", e))?;
            }
        } else {
            // 角色目录未处理的角色（可能在全局库有但目录无），用全局库装分更新
            let old_role_id = find_registered_role_id(
                &conn,
                &mingyi_role.owner_name,
                &mingyi_role.server_name,
                owner_account,
                mingyi_uid.as_deref().unwrap_or_default(),
            );

            if let Some(existing_role_id) = old_role_id {
                let force_name = kungfu_data::get_force_name(mingyi_role.force_id);
                let current_score = mingyi_role
                    .scores
                    .get((mingyi_role.effective_suit - 1) as usize)
                    .copied()
                    .unwrap_or(0);

                if current_score > 0 {
                    conn.execute(
                        "UPDATE roles SET sect = ?, martial = ?, equipment_score = ?, level = ?, \
                         mingyi_uid = COALESCE(?, mingyi_uid), updated_at = ? WHERE id = ?",
                        params![
                            force_name.unwrap_or_default(),
                            mingyi_role.kungfu_name.clone().unwrap_or_default(),
                            current_score as i64,
                            mingyi_role.level as i64,
                            mingyi_uid,
                            timestamp,
                            existing_role_id,
                        ],
                    )
                    .map_err(|e| format!("更新角色信息失败: {}", e))?;
                    updated_roles += 1;
                } else {
                    conn.execute(
                        "UPDATE roles SET sect = ?, martial = ?, level = ?, \
                         mingyi_uid = COALESCE(?, mingyi_uid), updated_at = ? WHERE id = ?",
                        params![
                            force_name.unwrap_or_default(),
                            mingyi_role.kungfu_name.clone().unwrap_or_default(),
                            mingyi_role.level as i64,
                            mingyi_uid,
                            timestamp,
                            existing_role_id,
                        ],
                    )
                    .map_err(|e| format!("更新角色门派心法失败: {}", e))?;
                }
            }
        }
    }

    // 历史数据可能没有 uid（V26 之前写入），按账号维度补齐一次
    backfill_role_mingyi_uids(&conn, &uids)?;

    log::info!(
        "[AnalyzeRoles] 角色分析完成：更新 {} 个角色（角色目录 {} + 全局库补充），同步改名/转服 {} 个",
        updated_roles,
        role_stats.len(),
        renamed_roles
    );

    Ok(AutoParseResult {
        success: true,
        new_accounts: 0,
        updated_accounts,
        new_roles,
        updated_roles,
        error: None,
    })
}

// ========== 导入本地角色（预览 + 选择性导入）==========

/// 可导入的角色预览项
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewableRole {
    pub name: String,
    pub region: String,
    pub server: String,
    pub force_name: Option<String>,  // 门派名称
    pub kungfu_name: Option<String>, // 心法名称
    pub equipment_score: i32,        // 装分（当前有效套装）
    pub already_imported: bool,      // 是否已在应用中导入
}

/// 可导入的账号预览项（按账号分组）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewableAccount {
    pub account_name: String,
    pub roles: Vec<PreviewableRole>,
}

/// 预览结果
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewImportableRolesResult {
    pub success: bool,
    pub accounts: Vec<PreviewableAccount>,
    pub error: Option<String>,
}

/// 已导入角色的库信息（门派、心法、装分），用于实时扫描缺失时回退显示
type ImportedRoleInfo = (Option<String>, Option<String>, Option<i32>);

/// 在已登记角色索引中定位实时扫描到的角色
///
/// uid 优先：角色在游戏里改名后，库里登记的仍是旧名字，只有 uid 不变，
/// 只看 名字@区服 会把已登记角色误判成「可导入」。uid 未命中时再退回名字匹配。
fn find_imported_role_info<'a>(
    by_uid: &'a std::collections::HashMap<String, ImportedRoleInfo>,
    by_name: &'a std::collections::HashMap<String, ImportedRoleInfo>,
    role: &ParsedRole,
) -> Option<&'a ImportedRoleInfo> {
    if let Some(uid) = role
        .mingyi_uid
        .as_deref()
        .map(str::trim)
        .filter(|uid| !uid.is_empty())
    {
        if let Some(info) = by_uid.get(uid) {
            return Some(info);
        }
    }
    by_name.get(&format!("{}@{}", role.name, role.server))
}

/// 预览可导入的本地角色（不写库，仅扫描+合并茗伊信息+标记已导入）
#[tauri::command]
pub fn preview_importable_roles(
    game_directory: String,
) -> Result<PreviewImportableRolesResult, String> {
    let runtime_game_directory = resolve_game_runtime_directory(&game_directory);
    let runtime_path = PathBuf::from(&runtime_game_directory);

    if runtime_path.to_string_lossy().is_empty() {
        return Ok(PreviewImportableRolesResult {
            success: false,
            accounts: Vec::new(),
            error: Some("非剑网三目录".to_string()),
        });
    }

    // 读取茗伊数据库
    let mingyi_roles = match read_mingyi_role_info(&runtime_path) {
        Ok(roles) => {
            log::info!("预览导入：从茗伊数据库读取到 {} 个角色信息", roles.len());
            roles
        }
        Err(e) => {
            log::warn!("预览导入：读取茗伊数据库失败: {}", e);
            Vec::new()
        }
    };

    // 扫描 userdata 目录（含茗伊信息合并，同名旧角色按权威身份解析）
    let identities = read_role_identities(&runtime_path);
    let parsed_accounts = match scan_userdata_directory(&runtime_path, &mingyi_roles, &identities) {
        Ok(accounts) => accounts,
        Err(e) => {
            return Ok(PreviewImportableRolesResult {
                success: false,
                accounts: Vec::new(),
                error: Some(format!("扫描目录失败: {}", e)),
            });
        }
    };

    // 查询数据库，构建已导入角色索引：uid 索引 + 名字@区服 索引
    // 含 sect/martial/equipment_score，用于已导入角色在实时扫描缺失时回退显示
    let conn = db::init_db().map_err(|e| format!("数据库初始化失败: {}", e))?;
    let mut imported_info: std::collections::HashMap<String, ImportedRoleInfo> =
        std::collections::HashMap::new();
    let mut imported_by_uid: std::collections::HashMap<String, ImportedRoleInfo> =
        std::collections::HashMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT name, server, sect, martial, equipment_score, mingyi_uid FROM roles \
                 ORDER BY updated_at ASC, id ASC",
            )
            .map_err(|e| format!("查询角色失败: {}", e))?;
        let rows = stmt
            .query_map([], |row| {
                let name: String = row.get(0)?;
                let server: String = row.get(1)?;
                let sect: Option<String> = row.get(2)?;
                let martial: Option<String> = row.get(3)?;
                let equipment_score: Option<i32> = row.get(4)?;
                let mingyi_uid: Option<String> = row.get(5)?;
                Ok((name, server, mingyi_uid, (sect, martial, equipment_score)))
            })
            .map_err(|e| format!("查询角色失败: {}", e))?;
        for (name, server, mingyi_uid, info) in rows.flatten() {
            if let Some(uid) = mingyi_uid.filter(|uid| !uid.trim().is_empty()) {
                imported_by_uid.insert(uid, info.clone());
            }
            imported_info.insert(format!("{}@{}", name, server), info);
        }
    }

    // 构建预览结果
    let mut accounts = Vec::new();
    for parsed_account in &parsed_accounts {
        let mut roles = Vec::new();
        for parsed_role in &parsed_account.roles {
            // uid 优先识别已导入角色，改名后也不会误显示为可导入
            let db_info = find_imported_role_info(&imported_by_uid, &imported_info, parsed_role);
            let already_imported = db_info.is_some();

            // 实时扫描优先；已导入角色在实时扫描缺失时回退数据库已保存信息
            let force_name = parsed_role
                .force_name
                .clone()
                .or_else(|| db_info.and_then(|(sect, _, _)| sect.clone()));
            let kungfu_name = parsed_role
                .kungfu_name
                .clone()
                .or_else(|| db_info.and_then(|(_, martial, _)| martial.clone()));
            let equipment_score = {
                let live = parsed_role.score.unwrap_or(0);
                if live > 0 {
                    live
                } else {
                    db_info.and_then(|(_, _, es)| *es).unwrap_or(0)
                }
            };

            roles.push(PreviewableRole {
                name: parsed_role.name.clone(),
                region: parsed_role.region.clone(),
                server: parsed_role.server.clone(),
                force_name,
                kungfu_name,
                equipment_score,
                already_imported,
            });
        }
        if !roles.is_empty() {
            accounts.push(PreviewableAccount {
                account_name: parsed_account.account_name.clone(),
                roles,
            });
        }
    }

    log::info!("预览导入：扫描到 {} 个账号", accounts.len());

    Ok(PreviewImportableRolesResult {
        success: true,
        accounts,
        error: None,
    })
}

/// 用户选中的导入项
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportRoleItem {
    pub account_name: String,
    pub role_name: String,
    pub region: String,
    pub server: String,
}

/// 按用户选择导入角色（含账号自动创建 + 角色门派/心法/装分写入）
#[tauri::command]
pub fn import_selected_roles(
    game_directory: String,
    roles: Vec<ImportRoleItem>,
) -> Result<AutoParseResult, String> {
    if roles.is_empty() {
        return Ok(AutoParseResult {
            success: true,
            new_accounts: 0,
            updated_accounts: 0,
            new_roles: 0,
            updated_roles: 0,
            error: Some("未选择任何角色".to_string()),
        });
    }

    let runtime_game_directory = resolve_game_runtime_directory(&game_directory);
    let runtime_path = PathBuf::from(&runtime_game_directory);

    if runtime_path.to_string_lossy().is_empty() {
        return Ok(AutoParseResult {
            success: false,
            new_accounts: 0,
            updated_accounts: 0,
            new_roles: 0,
            updated_roles: 0,
            error: Some("非剑网三目录".to_string()),
        });
    }

    // 读取茗伊数据库获取门派/心法/装分
    let mingyi_roles = match read_mingyi_role_info(&runtime_path) {
        Ok(roles) => {
            log::info!("选择性导入：从茗伊数据库读取到 {} 个角色信息", roles.len());
            roles
        }
        Err(e) => {
            log::warn!("选择性导入：读取茗伊数据库失败: {}", e);
            Vec::new()
        }
    };

    let identities = read_role_identities(&runtime_path);

    let conn = db::init_db().map_err(|e| format!("数据库初始化失败: {}", e))?;
    let timestamp = db::get_local_timestamp();

    let mut new_accounts = 0;
    let mut new_roles = 0;
    let mut updated_roles = 0;

    // 按账号分组处理
    use std::collections::HashMap;
    let mut grouped: HashMap<String, Vec<&ImportRoleItem>> = HashMap::new();
    for item in &roles {
        grouped
            .entry(item.account_name.clone())
            .or_default()
            .push(item);
    }

    for (account_name, role_items) in grouped {
        let account_id = generate_uuid_from_key(&format!("account:{}", account_name));

        // 检查账号是否存在
        let old_account_id: Option<String> = conn
            .query_row(
                "SELECT id FROM accounts WHERE account_name = ?",
                params![account_name],
                |row| row.get(0),
            )
            .ok();

        let account_id_to_use = match old_account_id {
            Some(existing_id) => existing_id,
            None => {
                conn.execute(
                    "INSERT INTO accounts (id, account_name, account_type, sort_order, created_at, updated_at)
                     VALUES (?, ?, 'OWN', 0, ?, ?)",
                    params![account_id, account_name, timestamp, timestamp],
                )
                .map_err(|e| format!("插入账号失败: {}", e))?;
                new_accounts += 1;
                account_id
            }
        };

        for role_item in role_items {
            let role_id = generate_uuid_from_key(&format!(
                "role:{}:{}:{}:{}",
                account_name, role_item.role_name, role_item.region, role_item.server
            ));

            // 该账号下这个角色名对应的 uid（同名角色分属不同账号时各取各的）
            let mingyi_uid = identities
                .uids
                .resolve(&account_name, &role_item.role_name, &role_item.server)
                .map(str::to_string);

            // 从茗伊信息中查找门派/心法/装分：uid 精确优先，
            // 未知 uid 时才按（名字, 区服）的权威身份匹配
            let mingyi_info = find_mingyi_role_for(
                &mingyi_roles,
                &identities.authority,
                mingyi_uid.as_deref(),
                &role_item.role_name,
                &role_item.server,
            );
            let force_name =
                mingyi_info.and_then(|info| kungfu_data::get_force_name(info.force_id));
            let kungfu_name = mingyi_info.and_then(|info| info.kungfu_name.clone());
            let equipment_score = mingyi_info
                .and_then(|info| info.scores.get((info.effective_suit - 1) as usize).copied())
                .unwrap_or(0);

            // 检查角色是否已存在：uid 优先（改名/转服后仍命中同一条记录），
            // 其次按账号 + 名字 + 区服 + 大区精确匹配
            let uid_matched_id = mingyi_uid
                .as_deref()
                .and_then(|uid| find_registered_role_id_by_uid(&conn, uid));
            if uid_matched_id.is_some() {
                sync_registered_role_identity(
                    &conn,
                    mingyi_uid.as_deref().unwrap_or_default(),
                    &role_item.role_name,
                    &role_item.server,
                    &timestamp,
                )?;
            }
            let old_role_id: Option<String> = match uid_matched_id {
                Some(role_id) => Some(role_id),
                None => conn
                    .query_row(
                        "SELECT id FROM roles WHERE account_id = ? AND name = ? AND server = ? AND region = ?",
                        params![
                            account_id_to_use,
                            role_item.role_name,
                            role_item.server,
                            role_item.region
                        ],
                        |row| row.get(0),
                    )
                    .ok(),
            };

            match old_role_id {
                Some(existing_role_id) => {
                    // 更新已有角色的门派/心法/装分
                    conn.execute(
                        "UPDATE roles SET sect = ?, martial = ?, equipment_score = ?, \
                         mingyi_uid = COALESCE(?, mingyi_uid), updated_at = ? WHERE id = ?",
                        params![
                            force_name.unwrap_or_default(),
                            kungfu_name.unwrap_or_default(),
                            equipment_score as i64,
                            mingyi_uid,
                            timestamp,
                            existing_role_id,
                        ],
                    )
                    .map_err(|e| format!("更新角色信息失败: {}", e))?;
                    updated_roles += 1;
                }
                None => {
                    // 插入新角色（含门派/心法/装分）；唯一索引兜底并发重复导入
                    let inserted = conn
                        .execute(
                            "INSERT OR IGNORE INTO roles (id, account_id, name, server, region, sect, martial, equipment_score, mingyi_uid, created_at, updated_at)
                             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                            params![
                                role_id,
                                account_id_to_use,
                                role_item.role_name,
                                role_item.server,
                                role_item.region,
                                force_name.unwrap_or_default(),
                                kungfu_name.unwrap_or_default(),
                                equipment_score as i64,
                                mingyi_uid,
                                timestamp,
                                timestamp,
                            ],
                        )
                        .map_err(|e| format!("插入角色失败: {}", e))?;
                    if inserted > 0 {
                        new_roles += 1;
                    } else {
                        log::warn!(
                            "[ImportRoles] 已存在同名角色，跳过插入: {} ({})",
                            role_item.role_name,
                            role_item.server
                        );
                    }
                }
            }
        }
    }

    // 历史数据可能没有 uid（V26 之前写入），按账号维度补齐一次
    backfill_role_mingyi_uids(&conn, &identities.uids)?;

    log::info!(
        "选择性导入完成：新增 {} 个账号，新增 {} 个角色，更新 {} 个角色",
        new_accounts,
        new_roles,
        updated_roles
    );

    Ok(AutoParseResult {
        success: true,
        new_accounts,
        updated_accounts: 0,
        new_roles,
        updated_roles,
        error: None,
    })
}

#[tauri::command]
pub fn scan_game_directory(
    game_directory: String,
    active_roles: Option<Vec<ActiveRole>>,
) -> Result<GameDirectoryScanResult, String> {
    let runtime_game_directory = resolve_game_runtime_directory(&game_directory);
    let runtime_path = PathBuf::from(&runtime_game_directory);

    let mut errors = Vec::new();

    // 先读取茗伊数据库的角色信息
    let mingyi_roles = match read_mingyi_role_info(&runtime_path) {
        Ok(roles) => {
            log::info!("从茗伊数据库读取到 {} 个角色信息", roles.len());
            roles
        }
        Err(e) => {
            log::warn!("读取茗伊数据库失败: {}", e);
            Vec::new()
        }
    };

    let identities = read_role_identities(&runtime_path);
    let accounts = match scan_userdata_directory(&runtime_path, &mingyi_roles, &identities) {
        Ok(accounts) => accounts,
        Err(error) => {
            errors.push(error);
            Vec::new()
        }
    };

    let gkp_files =
        match scan_gkp_files_directory(&runtime_path, active_roles.as_deref().unwrap_or(&[])) {
            Ok(files) => files,
            Err(error) => {
                errors.push(error);
                Vec::new()
            }
        };

    Ok(GameDirectoryScanResult {
        success: true,
        accounts,
        gkp_files,
        error: if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        },
    })
}

#[tauri::command]
pub fn validate_game_directory(game_directory: String) -> Result<GamePathValidationResult, String> {
    let check_time = chrono::Utc::now().to_rfc3339();
    let runtime_path_string = resolve_game_runtime_directory(&game_directory);
    let expected_structure = r"SeasunGame\Game\JX3\bin\zhcn_hd".to_string();

    if runtime_path_string.is_empty() {
        return Ok(GamePathValidationResult {
            is_valid: false,
            message: "非剑网三目录".to_string(),
            details: Some(GamePathValidationDetails {
                checked_path: game_directory,
                expected_structure,
                current_structure: String::new(),
                missing_directories: vec!["SeasunGame".to_string()],
                check_time,
            }),
        });
    }

    let runtime_path = PathBuf::from(&runtime_path_string);
    if !runtime_path.is_absolute() {
        return Ok(GamePathValidationResult {
            is_valid: false,
            message: "非剑网三目录".to_string(),
            details: Some(GamePathValidationDetails {
                checked_path: game_directory,
                expected_structure,
                current_structure: runtime_path_string,
                missing_directories: vec!["SeasunGame".to_string()],
                check_time,
            }),
        });
    }

    let entries = match read_directory_entries(&runtime_path) {
        Ok(entries) => entries,
        Err(_) => {
            return Ok(GamePathValidationResult {
                is_valid: false,
                message: "非剑网三目录".to_string(),
                details: Some(GamePathValidationDetails {
                    checked_path: game_directory,
                    expected_structure,
                    current_structure: runtime_path.display().to_string(),
                    missing_directories: vec!["userdata".to_string(), "interface".to_string()],
                    check_time,
                }),
            })
        }
    };

    let existing_entries: Vec<String> = entries
        .iter()
        .map(|entry| entry.file_name().to_string_lossy().to_lowercase())
        .collect();
    let missing_directories = ["userdata", "interface"]
        .into_iter()
        .filter(|required| !existing_entries.iter().any(|entry| entry == required))
        .map(|value| value.to_string())
        .collect::<Vec<_>>();

    if !missing_directories.is_empty() {
        return Ok(GamePathValidationResult {
            is_valid: false,
            message: format!("目录结构不完整，请确认目录可自动补全到 {expected_structure}"),
            details: Some(GamePathValidationDetails {
                checked_path: game_directory,
                expected_structure,
                current_structure: runtime_path.display().to_string(),
                missing_directories,
                check_time,
            }),
        });
    }

    Ok(GamePathValidationResult {
        is_valid: true,
        message: "游戏目录验证成功".to_string(),
        details: Some(GamePathValidationDetails {
            checked_path: game_directory,
            expected_structure,
            current_structure: runtime_path.display().to_string(),
            missing_directories: Vec::new(),
            check_time,
        }),
    })
}

// 客户端类型枚举
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ClientType {
    #[serde(rename = "zhcn_hd")]
    ZhcnHd, // 重制版正式服
    #[serde(rename = "zhcn_exp")]
    ZhcnExp, // 重制版测试服
    #[serde(rename = "zhcn_tw")]
    ZhcnTw, // 重制版国际服
    #[serde(rename = "classic_yq")]
    ClassicYq, // 缘起正式服
    #[serde(rename = "classic_exp")]
    ClassicExp, // 缘起测试服
}

impl ClientType {
    fn display_name(&self) -> &'static str {
        match self {
            ClientType::ZhcnHd => "重制版正式服",
            ClientType::ZhcnExp => "重制版测试服",
            ClientType::ZhcnTw => "重制版国际服",
            ClientType::ClassicYq => "缘起正式服",
            ClientType::ClassicExp => "缘起测试服",
        }
    }

    // 获取注册表路径和子键名
    fn reg_info(&self) -> (String, String, String) {
        match self {
            ClientType::ZhcnHd => (
                r"SOFTWARE\Kingsoft".to_string(),
                r"SeasunGame\JX3".to_string(),
                "JX3".to_string(),
            ),
            ClientType::ZhcnExp => (
                r"SOFTWARE\Kingsoft".to_string(),
                r"SeasunGame\JX3_EXP".to_string(),
                "JX3_EXP".to_string(),
            ),
            ClientType::ZhcnTw => (
                r"SOFTWARE\WOW6432Node\kingsoft\JX3".to_string(),
                r"zhcn_tw".to_string(),
                "zhcn_tw".to_string(),
            ),
            ClientType::ClassicYq => (
                r"SOFTWARE\Kingsoft".to_string(),
                r"SeasunGame\JX3_CLASSIC".to_string(),
                "JX3_CLASSIC".to_string(),
            ),
            ClientType::ClassicExp => (
                r"SOFTWARE\Kingsoft".to_string(),
                r"SeasunGame\JX3_CLASSIC_EXP".to_string(),
                "JX3_CLASSIC_EXP".to_string(),
            ),
        }
    }

    // 获取游戏工作目录（bin/{client_name}）
    fn get_workdir(&self, install_path: &Path) -> Option<PathBuf> {
        let client_name = match self {
            ClientType::ZhcnHd => "zhcn_hd",
            ClientType::ZhcnExp => "zhcn_exp",
            ClientType::ZhcnTw => "zhcn_tw",
            ClientType::ClassicYq => "classic_yq",
            ClientType::ClassicExp => "classic_exp",
        };
        let workdir = install_path.join("bin").join(client_name);
        if workdir.is_dir() {
            Some(workdir)
        } else {
            None
        }
    }
}

// 扫描到的客户端信息
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Jx3ClientInfo {
    pub client_type: String,
    pub display_name: String,
    pub install_path: String,
    pub work_directory: String,
    pub version: Option<String>,
}

// 扫描结果
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanClientsResult {
    pub success: bool,
    pub clients: Vec<Jx3ClientInfo>,
    pub error: Option<String>,
}

// 从注册表读取字符串值
fn read_registry_string(hkey: &RegKey, subkey: &str, value_name: &str) -> Option<String> {
    hkey.open_subkey(subkey)
        .ok()?
        .enum_values()
        .filter_map(|v| v.ok())
        .find(|(name, _)| name.eq_ignore_ascii_case(value_name))
        .map(|(_, value)| {
            let winreg::RegValue { bytes, .. } = value;
            // 移除末尾的空字节并转换为字符串
            let s = String::from_utf8_lossy(&bytes);
            s.trim_end_matches('\0').to_string()
        })
        .filter(|s| !s.is_empty())
}

// 扫描单个客户端
fn scan_single_client(client_type: &ClientType) -> Option<Jx3ClientInfo> {
    let (reg_parent, _reg_subkey, _reg_name) = client_type.reg_info();

    // 尝试从 HKLM 读取
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);

    // 尝试 XLauncherV2 路径（新启动器）
    let xlauncher_path = format!(r"{}\SeasunGame\{}", reg_parent, _reg_name);
    let install_path: String = read_registry_string(&hklm, &xlauncher_path, "InstallPath")
        .or_else(|| {
            // 回退到旧路径
            read_registry_string(
                &hklm,
                &format!(r"{}\{}", reg_parent, _reg_name),
                "InstallPath",
            )
        })?;

    let install_path = PathBuf::from(&install_path);
    if !install_path.exists() {
        return None;
    }

    // 获取工作目录
    let work_directory = client_type
        .get_workdir(&install_path)
        .map(|p| p.display().to_string())?;

    // 获取版本号（从 version.cfg 读取）
    let version = if let Ok(version_cfg) =
        std::fs::read_to_string(PathBuf::from(&work_directory).join("version.cfg"))
    {
        // 解析 version.cfg 中的版本号
        // 格式: [Version]\nSword3.version=3-0-123-45678
        version_cfg
            .lines()
            .find(|line| line.starts_with("Sword3.version="))
            .map(|line| line.trim_start_matches("Sword3.version=").to_string())
    } else {
        None
    };

    Some(Jx3ClientInfo {
        client_type: serde_json::to_string(client_type)
            .ok()?
            .trim_matches('"')
            .to_string(),
        display_name: client_type.display_name().to_string(),
        install_path: install_path.display().to_string(),
        work_directory,
        version,
    })
}

// 扫描所有已安装的剑网3客户端
#[tauri::command]
pub fn scan_jx3_clients() -> ScanClientsResult {
    let client_types = vec![
        ClientType::ZhcnHd,
        ClientType::ZhcnExp,
        ClientType::ZhcnTw,
        ClientType::ClassicYq,
        ClientType::ClassicExp,
    ];

    let mut clients = Vec::new();
    let mut errors = Vec::new();

    for client_type in client_types {
        match scan_single_client(&client_type) {
            Some(info) => clients.push(info),
            None => {
                // 单个客户端不存在不记录错误，这是正常情况
                log::debug!("未检测到客户端: {:?}", client_type);
            }
        }
    }

    if clients.is_empty() {
        errors.push("未在注册表中找到任何已安装的剑网3客户端".to_string());
    }

    ScanClientsResult {
        success: !clients.is_empty(),
        clients,
        error: if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 装备库有分时优先使用装备库装分() {
        let (score, source) = pick_equipment_score(Some(20914), 20633);
        assert_eq!(score, 20914);
        assert_eq!(source, "装备库");
    }

    /// 构造测试用角色统计快照（其余统计字段与身份选择无关，取零值）
    fn test_stat(
        uid: &str,
        name: &str,
        server: &str,
        force_id: i32,
        equip: i32,
        time: i64,
    ) -> RoleStatData {
        RoleStatData {
            uid: uid.to_string(),
            guid: uid.to_string(),
            account: String::new(),
            region: String::new(),
            server: server.to_string(),
            name: name.to_string(),
            force_id,
            level: 130,
            equip_score: equip,
            achievement_score: 0,
            pet_score: 0,
            money_gold: 0,
            money_silver: 0,
            money_copper: 0,
            justice: 0,
            account_stamina_current: 0,
            account_stamina_max: 0,
            role_stamina_current: 0,
            role_stamina_max: 0,
            time,
            version: String::new(),
        }
    }

    /// 构造测试用茗伊装备库角色行
    fn test_mingyi_role(
        owner_key: i64,
        owner_name: &str,
        server: &str,
        force_id: i32,
        score: i32,
    ) -> MingYiRoleInfo {
        MingYiRoleInfo {
            owner_key,
            owner_name: owner_name.to_string(),
            server_name: server.to_string(),
            force_id,
            level: 130,
            scores: vec![score, 0, 0, 0],
            effective_suit: 1,
            kungfu_id: None,
            kungfu_name: None,
        }
    }

    /// 同名多快照时取时间最新者，旧角色冻结快照不参与（供刷新装分兜底使用）。
    #[test]
    fn 同名快照取时间最新的当前角色() {
        let sold_old = test_stat(
            "1008806316536086671",
            "奶秀",
            "梦江南",
            5,
            626373,
            1_000_000,
        );
        let renamed_new = test_stat("432345564228649001", "奶秀", "梦江南", 6, 19513, 2_000_000);

        // 正序与逆序输入都必须得到同一结论（选择不得依赖枚举顺序）
        for stats in [
            vec![sold_old.clone(), renamed_new.clone()],
            vec![renamed_new.clone(), sold_old.clone()],
        ] {
            let (authored, authority) = select_authoritative_role_stats(stats);
            assert_eq!(authored.len(), 1, "同名同区服只应保留一个权威快照");
            assert_eq!(authored[0].uid, "432345564228649001", "必须保留新角色");
            assert_eq!(authored[0].force_id, 6);
            assert_eq!(authored[0].equip_score, 19513);
            assert_eq!(
                authority
                    .get(&("奶秀".to_string(), "梦江南".to_string()))
                    .map(String::as_str),
                Some("432345564228649001"),
                "权威身份表必须指向新角色"
            );
        }
    }

    /// 同一角色的旧账号迁移残留目录（快照 guid 与新目录相同但时间更旧），
    /// 必须保留时间最新的写入，而不是先枚举者。
    #[test]
    fn 同uid残留目录保留时间最新的快照() {
        let legacy_old = test_stat("810647932959016081", "奶秀", "梦江南", 6, 18033, 1_000_000);
        let fresh = test_stat("432345564228649001", "奶秀", "梦江南", 6, 19513, 2_000_000);

        for stats in [
            vec![legacy_old.clone(), fresh.clone()],
            vec![fresh.clone(), legacy_old.clone()],
        ] {
            let (authored, _) = select_authoritative_role_stats(stats);
            assert_eq!(authored.len(), 1);
            assert_eq!(authored[0].equip_score, 19513, "必须保留时间最新的写入");
        }
    }

    /// 无权威信息时维持旧行为：按名字 + 区服匹配，区服写法不一致时回退仅按名字。
    #[test]
    fn 无权威身份时装备库回退按名字匹配() {
        let renamed = test_mingyi_role(972777519526144964, "糖闪", "梦江南", 7, 18046);
        let mingyi_roles = vec![renamed];
        let authority = RoleAuthority::new();

        let found = find_mingyi_role(&mingyi_roles, &authority, "糖闪", "梦江南");
        assert_eq!(found.map(|r| r.owner_key), Some(972777519526144964));

        assert!(
            find_mingyi_role(&mingyi_roles, &authority, "阿伏伽德螺", "梦江南").is_none(),
            "改名前的旧名字不应再命中装备库"
        );
        assert!(find_mingyi_role(&mingyi_roles, &authority, "糖闪", "梦江南区").is_some());
    }

    /// 真实案例：同服两个账号都有「戏鲤」，权威身份指向当前角色时，
    /// 装备库里的同名旧角色（七秀 626373 分）绝不能被取到。
    #[test]
    fn 权威身份命中时同名旧角色装备库行不参与匹配() {
        let old_sold = test_mingyi_role(1008806316536086671, "戏鲤", "绝代天骄", 5, 626373);
        let current = test_mingyi_role(432345564228649001, "戏鲤", "绝代天骄", 6, 19513);
        let mingyi_roles = vec![old_sold.clone(), current.clone()];

        let authority: RoleAuthority = [(
            ("戏鲤".to_string(), "绝代天骄".to_string()),
            "432345564228649001".to_string(),
        )]
        .into_iter()
        .collect();

        let found = find_mingyi_role(&mingyi_roles, &authority, "戏鲤", "绝代天骄");
        assert_eq!(
            found.map(|r| r.owner_key),
            Some(432345564228649001),
            "必须命中当前角色，而不是同名旧角色"
        );
        assert!(!is_authoritative_mingyi_row(&old_sold, &authority));
        assert!(is_authoritative_mingyi_row(&current, &authority));

        // 权威角色在装备库里没有行时必须返回 None，不能退回同名旧行
        let only_old = vec![old_sold];
        assert!(find_mingyi_role(&only_old, &authority, "戏鲤", "绝代天骄").is_none());
    }

    #[test]
    fn 装备库装分为零或缺失时回退角色目录装分() {
        let (score, source) = pick_equipment_score(Some(0), 20633);
        assert_eq!(score, 20633);
        assert_eq!(source, "角色目录");

        let (score, source) = pick_equipment_score(None, 20633);
        assert_eq!(score, 20633);
        assert_eq!(source, "角色目录");
    }

    #[test]
    fn 装备库分低于角色目录分时仍以装备库为准() {
        // 装备库是可直接复算的穿戴套装分，即使数值更低也应采信
        let (score, _) = pick_equipment_score(Some(10191), 20633);
        assert_eq!(score, 10191);
    }

    #[test]
    fn 解析稀疏格式套装分() {
        assert_eq!(parse_ownerscore("{[2]=20914}"), vec![0, 20914, 0, 0]);
        assert_eq!(parse_ownerscore("{733990}"), vec![733990, 0, 0, 0]);
        assert_eq!(
            parse_ownerscore("{0,0,0,20903,[7]=4608}"),
            vec![0, 0, 0, 20903]
        );
        assert_eq!(
            parse_ownerscore("{520999,[3]=9336}"),
            vec![520999, 0, 9336, 0]
        );
    }

    /// 同服同名角色分属不同账号时，账号维度索引必须各填各的 uid
    #[test]
    fn 账号维度uid索引按账号区分同名角色() {
        let mut account_a = test_stat(
            "432345564228649001",
            "戏鲤",
            "绝代天骄",
            6,
            19513,
            2_000_000,
        );
        account_a.account = "18857159762".to_string();
        let mut account_b = test_stat(
            "1008806316536086671",
            "戏鲤",
            "绝代天骄",
            5,
            626373,
            1_000_000,
        );
        account_b.account = "15000000000".to_string();

        let index = select_uid_index(&[account_a, account_b]);
        assert_eq!(index.by_account.len(), 2, "两个账号各有一个同名角色");
        assert_eq!(
            index
                .by_account
                .get(&(
                    "18857159762".to_string(),
                    "戏鲤".to_string(),
                    "绝代天骄".to_string()
                ))
                .map(String::as_str),
            Some("432345564228649001")
        );
        assert_eq!(
            index
                .by_account
                .get(&(
                    "15000000000".to_string(),
                    "戏鲤".to_string(),
                    "绝代天骄".to_string()
                ))
                .map(String::as_str),
            Some("1008806316536086671")
        );
    }

    /// 同账号下同一个名字出现两个 uid（改名前的旧角色）时取快照时间最新者
    #[test]
    fn 账号维度uid索引同账号取时间最新() {
        let mut old_name = test_stat("810647932959016081", "奶秀", "梦江南", 6, 18033, 1_000_000);
        old_name.account = "18857159762".to_string();
        let mut renamed = test_stat("432345564228649001", "奶秀", "梦江南", 6, 19513, 2_000_000);
        renamed.account = "18857159762".to_string();

        for stats in [
            vec![old_name.clone(), renamed.clone()],
            vec![renamed.clone(), old_name.clone()],
        ] {
            let index = select_uid_index(&stats);
            assert_eq!(
                index
                    .by_account
                    .get(&(
                        "18857159762".to_string(),
                        "奶秀".to_string(),
                        "梦江南".to_string()
                    ))
                    .map(String::as_str),
                Some("432345564228649001"),
                "必须保留时间最新的 uid"
            );
        }
    }

    /// 归属账号或角色 guid 缺失的快照无法用于回填，不进入索引
    #[test]
    fn 账号维度uid索引跳过缺失账号或guid的快照() {
        let mut no_account = test_stat(
            "432345564228649001",
            "戏鲤",
            "绝代天骄",
            6,
            19513,
            2_000_000,
        );
        no_account.account = String::new();
        let mut no_guid = test_stat(
            "1008806316536086671",
            "戏鲤",
            "绝代天骄",
            5,
            626373,
            1_000_000,
        );
        no_guid.account = "18857159762".to_string();
        no_guid.guid = String::new();

        let index = select_uid_index(&[no_account, no_guid]);
        assert!(index.is_empty(), "缺失身份字段的快照不应进入索引");
    }

    /// 快照 account 是历史账号（账号改名/角色长期未登录）时，
    /// 同服同名唯一候选仍能解析出 uid；出现多个候选则不猜
    #[test]
    fn uid索引按同服同名唯一候选回退() {
        let mut historical = test_stat(
            "432345564228649001",
            "戏鲤",
            "绝代天骄",
            6,
            19513,
            2_000_000,
        );
        historical.account = "werhua68".to_string();

        let index = select_uid_index(&[historical.clone()]);
        assert_eq!(
            index.resolve("werhua", "戏鲤", "绝代天骄"),
            Some("432345564228649001"),
            "账号维度匹配不到时应按同服同名唯一候选回退"
        );
        assert_eq!(
            index.resolve("werhua", " 戏鲤 ", "绝代天骄"),
            Some("432345564228649001"),
            "角色名带空格也能回退"
        );

        // 同服同名存在两个候选（历史重复数据）时不猜测
        let mut another = test_stat(
            "1008806316536086671",
            "戏鲤",
            "绝代天骄",
            5,
            626373,
            1_000_000,
        );
        another.account = "another_old".to_string();
        let ambiguous = select_uid_index(&[historical, another]);
        assert!(
            ambiguous.resolve("werhua", "戏鲤", "绝代天骄").is_none(),
            "多个候选时不能猜"
        );
        assert_eq!(
            ambiguous.resolve("werhua68", "戏鲤", "绝代天骄"),
            Some("432345564228649001"),
            "账号维度精确命中始终优先"
        );
    }

    /// 回填只会补齐为空的 uid，并按账号区分同名角色，且重复执行不再产生变更
    #[test]
    fn 回填角色uid只填空值且按账号匹配() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE accounts (id TEXT PRIMARY KEY, account_name TEXT NOT NULL);
             CREATE TABLE roles (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                name TEXT NOT NULL,
                server TEXT NOT NULL,
                mingyi_uid TEXT
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO accounts (id, account_name) VALUES ('a1', '18857159762'), ('a2', '15000000000')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO roles (id, account_id, name, server, mingyi_uid) VALUES \
             ('r1', 'a1', '戏鲤', '绝代天骄', NULL), \
             ('r2', 'a2', '戏鲤', '绝代天骄', NULL), \
             ('r3', 'a1', '戏鲤', '绝代天骄', '999'), \
             ('r4', 'a1', '阿胎', '绝代天骄', NULL), \
             ('r5', 'a1', '戏 鲤', '绝代天骄', NULL)",
            [],
        )
        .unwrap();

        let mut account_a = test_stat(
            "432345564228649001",
            "戏鲤",
            "绝代天骄",
            6,
            19513,
            2_000_000,
        );
        account_a.account = "18857159762".to_string();
        let mut account_b = test_stat(
            "1008806316536086671",
            "戏鲤",
            "绝代天骄",
            5,
            626373,
            1_000_000,
        );
        account_b.account = "15000000000".to_string();
        let index = select_uid_index(&[account_a, account_b]);

        let uid_of = |conn: &rusqlite::Connection, id: &str| -> Option<String> {
            conn.query_row(
                "SELECT mingyi_uid FROM roles WHERE id = ?",
                params![id],
                |row| row.get(0),
            )
            .unwrap()
        };

        // r1 / r2 / r5（角色名含空格，归一化后匹配）被回填，r3 已有 uid 不覆盖，r4 无对应账号
        assert_eq!(backfill_role_mingyi_uids(&conn, &index).unwrap(), 3);
        assert_eq!(uid_of(&conn, "r1").as_deref(), Some("432345564228649001"));
        assert_eq!(uid_of(&conn, "r2").as_deref(), Some("1008806316536086671"));
        assert_eq!(uid_of(&conn, "r3").as_deref(), Some("999"));
        assert_eq!(uid_of(&conn, "r4"), None);
        assert_eq!(uid_of(&conn, "r5").as_deref(), Some("432345564228649001"));

        // 幂等：再次执行不会再改动任何行
        assert_eq!(backfill_role_mingyi_uids(&conn, &index).unwrap(), 0);
    }

    /// 角色查找优先按 uid：改名/转服后即使名字与区服都变了也要命中同一条记录，
    /// 且同步身份时只写有值的名称/区服，重复执行不再产生更新。
    #[test]
    fn 角色查找优先按uid并跟随改名() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE accounts (id TEXT PRIMARY KEY, account_name TEXT NOT NULL);
             CREATE TABLE roles (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                name TEXT NOT NULL,
                server TEXT NOT NULL,
                mingyi_uid TEXT,
                updated_at TEXT
             );
             INSERT INTO accounts (id, account_name) VALUES ('a1', 'werhua520');
             INSERT INTO roles (id, account_id, name, server, mingyi_uid)
                 VALUES ('r1', 'a1', '旧名字', '旧区服', '888');",
        )
        .unwrap();

        // uid 命中：名字与区服都不同也能定位到同一条记录
        assert_eq!(
            find_registered_role_id(&conn, "新名字", "梦江南", "werhua520", "888").as_deref(),
            Some("r1")
        );
        // uid 缺失时回退账号 + 名字 + 区服
        assert_eq!(
            find_registered_role_id(&conn, "旧名字", "旧区服", "werhua520", "").as_deref(),
            Some("r1")
        );
        // 完全不匹配时不返回任何记录
        assert_eq!(
            find_registered_role_id(&conn, "不存在", "梦江南", "", ""),
            None
        );

        assert!(sync_registered_role_identity(
            &conn,
            "888",
            "新名字",
            "梦江南",
            "2026-01-01 00:00:00"
        )
        .unwrap());
        let (name, server): (String, String) = conn
            .query_row(
                "SELECT name, server FROM roles WHERE id = 'r1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((name.as_str(), server.as_str()), ("新名字", "梦江南"));

        // 身份未变化时不再更新；名称/区服为空时不写入
        assert!(!sync_registered_role_identity(
            &conn,
            "888",
            "新名字",
            "梦江南",
            "2026-01-01 00:00:00"
        )
        .unwrap());
        assert!(
            !sync_registered_role_identity(&conn, "888", "", "梦江南", "2026-01-01 00:00:00")
                .unwrap()
        );
    }

    /// 改名目标已被同账号另一个角色占用时，同步身份必须「只跳过不报错」：
    /// 扫描路径会顺带写库，任何 Err 都会把一次普通扫描变成失败。
    #[test]
    fn 改名与已存在角色重名时只跳过不写库() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE roles (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                name TEXT NOT NULL,
                server TEXT NOT NULL,
                mingyi_uid TEXT,
                updated_at TEXT
             );
             CREATE UNIQUE INDEX idx_roles_account_name_server
                 ON roles(account_id, name, server);
             INSERT INTO roles (id, account_id, name, server, mingyi_uid)
                 VALUES ('r1', 'a1', '旧名字', '梦江南', '888');
             INSERT INTO roles (id, account_id, name, server, mingyi_uid)
                 VALUES ('r2', 'a1', '目标名字', '梦江南', NULL);",
        )
        .unwrap();

        // 唯一索引拦住改名：返回 false 而不是 Err，扫描可以继续
        assert!(!sync_registered_role_identity(
            &conn,
            "888",
            "目标名字",
            "梦江南",
            "2026-01-01 00:00:00"
        )
        .expect("改名冲突不应让扫描失败"));

        // 两条角色记录都保持原样，不产生第三条
        let rows: Vec<(String, String)> = {
            let mut stmt = conn
                .prepare("SELECT id, name FROM roles ORDER BY id")
                .unwrap();
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap();
            rows.filter_map(|row| row.ok()).collect()
        };
        assert_eq!(
            rows,
            vec![
                ("r1".to_string(), "旧名字".to_string()),
                ("r2".to_string(), "目标名字".to_string())
            ]
        );
    }

    /// 导入预览识别已导入角色时 uid 优先：角色改名后库里仍是旧名字，
    /// 只看名字会把它误判成可导入；uid 缺失或未命中时才退回名字匹配。
    #[test]
    fn 导入预览优先按uid识别已导入角色() {
        let mut by_uid = std::collections::HashMap::new();
        by_uid.insert(
            "888".to_string(),
            (
                Some("五毒".to_string()),
                Some("毒经".to_string()),
                Some(21000),
            ),
        );
        let mut by_name = std::collections::HashMap::new();
        by_name.insert(
            "新名字@梦江南".to_string(),
            (
                Some("七秀".to_string()),
                Some("冰心诀".to_string()),
                Some(19999),
            ),
        );

        let mut renamed = ParsedRole {
            name: "新名字".to_string(),
            region: "电信区".to_string(),
            server: "梦江南".to_string(),
            force_id: None,
            force_name: None,
            kungfu_id: None,
            kungfu_name: None,
            level: None,
            score: None,
            scores: None,
            mingyi_uid: Some("888".to_string()),
        };

        let info = find_imported_role_info(&by_uid, &by_name, &renamed).expect("uid 应命中");
        assert_eq!(
            info.0.as_deref(),
            Some("五毒"),
            "改名后必须按 uid 命中库里的同一条角色"
        );

        // uid 未命中时退回名字 + 区服
        renamed.mingyi_uid = Some("999".to_string());
        let info = find_imported_role_info(&by_uid, &by_name, &renamed).expect("名字应命中");
        assert_eq!(info.0.as_deref(), Some("七秀"));

        // uid 为空时同样退回名字匹配
        renamed.mingyi_uid = Some("  ".to_string());
        let info = find_imported_role_info(&by_uid, &by_name, &renamed).expect("空 uid 应退回名字");
        assert_eq!(info.0.as_deref(), Some("七秀"));

        // 都没命中说明确实没导入过
        renamed.name = "没导入过".to_string();
        renamed.mingyi_uid = None;
        assert!(find_imported_role_info(&by_uid, &by_name, &renamed).is_none());
    }

    /// 同一区服出现两个同名角色（只可能是历史重复数据）时，
    /// 各自按 uid 取自己的装备库数据，不会互相串门派/装分；
    /// uid 未知时才回退按（名字, 区服）的权威身份取最新。
    #[test]
    fn 同名角色按uid各取各的装备数据() {
        let roles = vec![
            test_mingyi_role(888, "戏鲤", "绝代天骄", 6, 21000),
            test_mingyi_role(999, "戏鲤", "绝代天骄", 5, 62600),
        ];
        let mut authority = RoleAuthority::new();
        authority.insert(
            ("戏鲤".to_string(), "绝代天骄".to_string()),
            "999".to_string(),
        );

        assert_eq!(
            find_mingyi_role_for(&roles, &authority, Some("888"), "戏鲤", "绝代天骄")
                .map(|role| role.force_id),
            Some(6),
            "前一个账号的角色必须取自己的装备数据"
        );
        assert_eq!(
            find_mingyi_role_for(&roles, &authority, Some("999"), "戏鲤", "绝代天骄")
                .map(|role| role.force_id),
            Some(5)
        );
        assert_eq!(
            find_mingyi_role_for(&roles, &authority, None, "戏鲤", "绝代天骄")
                .map(|role| role.owner_key),
            Some(999),
            "uid 未知时回退到权威身份"
        );
        assert_eq!(
            find_mingyi_role_for(&roles, &authority, Some("  "), "戏鲤", "绝代天骄")
                .map(|role| role.owner_key),
            Some(999),
            "空白 uid 等同于未知"
        );
        assert_eq!(
            find_mingyi_role_for(&roles, &authority, Some("123"), "戏鲤", "绝代天骄")
                .map(|role| role.owner_key),
            None,
            "已知 uid 但装备库没有该角色时不做猜测，避免取到同名他人的数据"
        );
    }
}
