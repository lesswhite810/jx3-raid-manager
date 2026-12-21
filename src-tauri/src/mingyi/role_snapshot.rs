//! 茗伊角色统计快照读取：侠行值、金币、装分等角色维度统计
//!
//! 数据来源：每个账号目录 `<uid>@zhcn_hd\userdata\userdata.db` 的 `data` 表，
//! key 为 `MY_RoleStatistics_RoleStat.tAlertTodayVal`，value 是茗伊自定义
//! 序列化的 BLOB。快照仅在角色登录时落盘，非实时数据。
//!
//! 序列化格式（已用真实数据验证）：
//! - `t`：表，tag + u16 LE 数量，后跟 count 组 k/v 对（k、v 各自递归带 tag）
//! - `s`：字符串，tag + u16 LE 长度 + GBK（或 UTF-8）字节
//! - `n`：数字，tag + 8 字节 LE f64
//! - `b`：布尔，tag + 1 字节
//! - 顶层是表：键 `v` 为空串，键 `d` 为数据表

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::OptionalExtension;
use serde::Serialize;

use crate::game_directory::MINGYI_ACCOUNTS_BASE_PATH;

/// 角色统计快照所在的 key
const SNAPSHOT_KEY: &str = "MY_RoleStatistics_RoleStat.tAlertTodayVal";

/// 账号目录名形如 `123456789@zhcn_hd`；排除 `!all-users@zhcn_hd`、`#cache` 等非账号目录
static ACCOUNT_DIR_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+@zhcn_hd$").unwrap());

/// 单个角色的统计快照
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoleSnapshot {
    pub guid: String,
    /// 角色名（可能带后缀，如「七星海棠@千古风流」，匹配时由前端剥离）
    pub name: String,
    /// 区服短名（如「梦江南」，应用内为「电信区 梦江南」）
    pub server: String,
    pub region: String,
    pub account: String,
    pub gold: i64,
    pub silver: i64,
    pub copper: i64,
    /// 侠行值余额
    pub justice: f64,
    /// 本周还可获得的侠行值（0 表示本周已拿满）
    pub justice_remain: f64,
    /// 装备分数
    pub equip_score: f64,
    /// 快照落盘时间（Unix 秒）
    pub snapshot_time: i64,
}

/// 茗伊序列化值（只需区分表、字符串、数字、布尔四种）
#[derive(Debug, Clone)]
enum MingYiValue {
    Table(HashMap<String, MingYiValue>),
    Str(String),
    Num(f64),
    /// 布尔只占位参与解析跳过，快照字段不消费其值
    Bool,
}

impl MingYiValue {
    fn as_table(&self) -> Option<&HashMap<String, MingYiValue>> {
        match self {
            MingYiValue::Table(map) => Some(map),
            _ => None,
        }
    }

    fn as_str(&self) -> &str {
        match self {
            MingYiValue::Str(s) => s,
            _ => "",
        }
    }

    fn as_num(&self) -> f64 {
        match self {
            MingYiValue::Num(n) => *n,
            _ => 0.0,
        }
    }
}

/// BLOB 字节流读取器
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        if self.pos + len > self.data.len() {
            return Err("数据提前结束".to_string());
        }
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, String> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn read_f64(&mut self) -> Result<f64, String> {
        let bytes = self.take(8)?;
        let mut arr = [0u8; 8];
        arr.copy_from_slice(bytes);
        Ok(f64::from_le_bytes(arr))
    }

    /// 字符串解码：优先 UTF-8，失败回退 GBK（与 game_directory 同一套口径）
    fn decode_string(bytes: &[u8]) -> String {
        match std::str::from_utf8(bytes) {
            Ok(s) => s.to_string(),
            Err(_) => {
                let (cow, _, _) = encoding_rs::GBK.decode(bytes);
                cow.into_owned()
            }
        }
    }

    fn parse_value(&mut self) -> Result<MingYiValue, String> {
        let tag = self.read_u8()?;
        match tag {
            b't' => {
                let count = self.read_u16()? as usize;
                let mut map = HashMap::with_capacity(count);
                for _ in 0..count {
                    let key = self.parse_value()?;
                    let value = self.parse_value()?;
                    map.insert(key.as_str().to_string(), value);
                }
                Ok(MingYiValue::Table(map))
            }
            b's' => {
                let len = self.read_u16()? as usize;
                let bytes = self.take(len)?;
                Ok(MingYiValue::Str(Self::decode_string(bytes)))
            }
            b'n' => Ok(MingYiValue::Num(self.read_f64()?)),
            b'b' => {
                // 消费 1 字节布尔值，但快照统计字段不使用布尔，不保留其内容
                let _ = self.read_u8()?;
                Ok(MingYiValue::Bool)
            }
            other => Err(format!("未知的数据类型标记: 0x{other:02X}")),
        }
    }
}

/// 解析快照 BLOB，提取 `d` 数据表中的角色统计字段
pub fn parse_role_snapshot_blob(blob: &[u8]) -> Result<RoleSnapshot, String> {
    // BLOB 可能带前导 0x00 空字节（与 game_directory 的历史观察一致）。
    // 只剥离前导：尾随零字节可能是合法数据（表计数、f64 尾字节），不能动。
    let start = blob.iter().position(|&b| b != 0).unwrap_or(blob.len());
    let trimmed = &blob[start..];
    if trimmed.is_empty() {
        return Err("快照数据为空".to_string());
    }

    let mut reader = Reader::new(trimmed);
    let root = reader.parse_value()?;
    let data = root
        .as_table()
        .and_then(|map| map.get("d"))
        .and_then(|v| v.as_table())
        .ok_or_else(|| "快照数据缺少 d 表".to_string())?;

    let money = data
        .get("money")
        .and_then(|v| v.as_table())
        .map(|money| {
            (
                money.get("nGold").map(|v| v.as_num()).unwrap_or(0.0),
                money.get("nSilver").map(|v| v.as_num()).unwrap_or(0.0),
                money.get("nCopper").map(|v| v.as_num()).unwrap_or(0.0),
            )
        })
        .unwrap_or((0.0, 0.0, 0.0));

    let num_field = |key: &str| data.get(key).map(|v| v.as_num()).unwrap_or(0.0);
    let str_field = |key: &str| {
        data.get(key)
            .map(|v| v.as_str().to_string())
            .unwrap_or_default()
    };

    Ok(RoleSnapshot {
        guid: str_field("guid"),
        name: str_field("name"),
        server: str_field("server"),
        region: str_field("region"),
        account: str_field("account"),
        gold: money.0.round() as i64,
        silver: money.1.round() as i64,
        copper: money.2.round() as i64,
        justice: num_field("justice"),
        justice_remain: num_field("justice_remain"),
        equip_score: num_field("equip_score"),
        snapshot_time: num_field("nTime") as i64,
    })
}

/// 从单个账号的 userdata.db 读取角色统计快照；无记录时返回 None
fn read_snapshot_from_db(db_path: &Path) -> Result<Option<RoleSnapshot>, String> {
    let conn = super::equipment_library::open_readonly(db_path)?;
    let blob: Option<Vec<u8>> = conn
        .query_row(
            "SELECT value FROM data WHERE key = ?1 LIMIT 1",
            [SNAPSHOT_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| format!("查询角色统计快照失败: {e}"))?;
    blob.map(|bytes| parse_role_snapshot_blob(&bytes))
        .transpose()
}

/// 遍历游戏运行时目录下的全部账号，读取各自的角色统计快照。
///
/// 单个账号解析失败只记录告警并跳过，不影响其余账号。
pub fn read_all_role_snapshots(runtime_dir: &Path) -> Result<Vec<RoleSnapshot>, String> {
    let accounts_dir = runtime_dir.join(MINGYI_ACCOUNTS_BASE_PATH);
    if !accounts_dir.is_dir() {
        return Err(format!("茗伊数据目录不存在: {}", accounts_dir.display()));
    }

    let entries = std::fs::read_dir(&accounts_dir)
        .map_err(|e| format!("读取茗伊账号目录失败: {} ({e})", accounts_dir.display()))?;

    let mut snapshots = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let dir_name = match path.file_name().and_then(|n| n.to_str()) {
            Some(name) => name,
            None => continue,
        };
        if !ACCOUNT_DIR_REGEX.is_match(dir_name) {
            continue;
        }
        let db_path = path.join("userdata").join("userdata.db");
        if !db_path.is_file() {
            continue;
        }
        match read_snapshot_from_db(&db_path) {
            Ok(Some(snapshot)) => snapshots.push(snapshot),
            Ok(None) => {}
            Err(error) => {
                log::warn!(
                    "解析角色统计快照失败（已跳过）: {} ({error})",
                    db_path.display()
                );
            }
        }
    }
    Ok(snapshots)
}

/// 读取单个茗伊账号/角色目录（`{uid}@zhcn_hd`）的统计快照
///
/// 目录内没有 `userdata.db`、无快照或解析失败时返回 None。
/// 供需要「该角色目录归属哪个游戏账号」的调用方使用（目录名只是茗伊 uid，
/// 不是游戏账号名，真实账号只能从快照的 `account` 字段获得）。
pub fn read_role_snapshot_from_dir(account_dir: &Path) -> Option<RoleSnapshot> {
    let db_path = account_dir.join("userdata").join("userdata.db");
    if !db_path.is_file() {
        return None;
    }
    match read_snapshot_from_db(&db_path) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            log::warn!(
                "解析角色统计快照失败（已跳过）: {} ({error})",
                db_path.display()
            );
            None
        }
    }
}

/// 读取全部角色的统计快照（Tauri 命令）
#[tauri::command]
pub fn get_role_snapshots(game_directory: String) -> Result<Vec<RoleSnapshot>, String> {
    let runtime_dir = crate::game_directory::resolve_game_runtime_directory(&game_directory);
    if runtime_dir.is_empty() {
        return Err("游戏目录未配置，无法读取角色统计快照".to_string());
    }
    read_all_role_snapshots(Path::new(&runtime_dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试专用值树（含表），避免与运行时的 MingYiValue（表用 HashMap）纠缠顺序
    #[derive(Clone)]
    enum TestValue {
        Str(String),
        Num(f64),
        Bool(bool),
        Table(Vec<(String, TestValue)>),
    }

    fn write_value(buf: &mut Vec<u8>, value: &TestValue) {
        match value {
            TestValue::Table(pairs) => {
                buf.push(b't');
                buf.extend_from_slice(&(pairs.len() as u16).to_le_bytes());
                for (key, item) in pairs {
                    write_value(buf, &TestValue::Str(key.clone()));
                    write_value(buf, item);
                }
            }
            TestValue::Str(s) => {
                buf.push(b's');
                let (encoded, _, _) = encoding_rs::GBK.encode(s);
                buf.extend_from_slice(&(encoded.len() as u16).to_le_bytes());
                buf.extend_from_slice(&encoded);
            }
            TestValue::Num(n) => {
                buf.push(b'n');
                buf.extend_from_slice(&n.to_le_bytes());
            }
            TestValue::Bool(b) => {
                buf.push(b'b');
                buf.push(u8::from(*b));
            }
        }
    }

    fn str_val(text: &str) -> TestValue {
        TestValue::Str(text.to_string())
    }

    fn num_val(value: f64) -> TestValue {
        TestValue::Num(value)
    }

    /// 构造与真实快照同构的 BLOB：顶层 { v: "", d: 数据表 }
    fn build_snapshot_blob(data_pairs: Vec<(&str, TestValue)>) -> Vec<u8> {
        let data = TestValue::Table(
            data_pairs
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        );
        let mut blob = Vec::new();
        write_value(
            &mut blob,
            &TestValue::Table(vec![
                ("v".to_string(), str_val("")),
                ("d".to_string(), data),
            ]),
        );
        blob
    }

    /// 与真实快照同构的样例数据（数值取自实测角色「大老婆」）
    fn sample_data_pairs() -> Vec<(&'static str, TestValue)> {
        vec![
            ("guid", str_val("0x1234")),
            ("name", str_val("七星海棠@千古风流")),
            ("server", str_val("梦江南")),
            ("region", str_val("电信区")),
            ("account", str_val("大老婆")),
            (
                "money",
                TestValue::Table(vec![
                    ("nGold".to_string(), num_val(44313.0)),
                    ("nSilver".to_string(), num_val(1.0)),
                    ("nCopper".to_string(), num_val(58.0)),
                ]),
            ),
            ("justice", num_val(6150.0)),
            ("justice_remain", num_val(4900.0)),
            ("equip_score", num_val(20903.0)),
            ("nTime", num_val(1732924800.0)),
        ]
    }

    #[test]
    fn 解析嵌套表与gbk中文字符串() {
        let blob = build_snapshot_blob(sample_data_pairs());
        let snapshot = parse_role_snapshot_blob(&blob).expect("解析应成功");

        assert_eq!(snapshot.name, "七星海棠@千古风流");
        assert_eq!(snapshot.server, "梦江南");
        assert_eq!(snapshot.region, "电信区");
        assert_eq!(snapshot.account, "大老婆");
        assert_eq!(snapshot.guid, "0x1234");
        assert_eq!(
            (snapshot.gold, snapshot.silver, snapshot.copper),
            (44313, 1, 58)
        );
        assert!((snapshot.justice - 6150.0).abs() < 1e-9);
        assert!((snapshot.justice_remain - 4900.0).abs() < 1e-9);
        assert!((snapshot.equip_score - 20903.0).abs() < 1e-9);
        assert_eq!(snapshot.snapshot_time, 1732924800);
    }

    #[test]
    fn 缺失字段时回退默认值而不报错() {
        // d = { b1: true, e: {} }：没有业务字段，解析应得到全默认值
        let blob = build_snapshot_blob(vec![
            ("b1", TestValue::Bool(true)),
            ("e", TestValue::Table(vec![])),
        ]);
        let snapshot = parse_role_snapshot_blob(&blob).expect("缺字段也应解析成功");
        assert_eq!(snapshot.name, "");
        assert_eq!(snapshot.gold, 0);
        assert!((snapshot.justice - 0.0).abs() < 1e-9);
    }

    #[test]
    fn 顶层缺少d表时返回错误() {
        let mut blob = Vec::new();
        write_value(
            &mut blob,
            &TestValue::Table(vec![("v".to_string(), str_val(""))]),
        );
        let err = parse_role_snapshot_blob(&blob).unwrap_err();
        assert!(err.contains("缺少 d 表"));
    }

    #[test]
    fn 截断的数据返回错误而不panic() {
        let blob = build_snapshot_blob(sample_data_pairs());
        for cut in [1usize, 5, blob.len() / 2, blob.len() - 1] {
            let truncated = &blob[..cut];
            assert!(
                parse_role_snapshot_blob(truncated).is_err(),
                "截断到 {cut} 字节时应当报错"
            );
        }
    }

    #[test]
    fn 未知类型标记返回错误() {
        let mut blob = build_snapshot_blob(sample_data_pairs());
        // 把首字节（'t'）改成未知标记
        blob[0] = 0x7f;
        let err = parse_role_snapshot_blob(&blob).unwrap_err();
        assert!(err.contains("未知的数据类型标记"));
    }

    #[test]
    fn 前导空字节被剥离后仍可解析() {
        let mut blob = vec![0u8; 4];
        blob.extend(build_snapshot_blob(sample_data_pairs()));
        // 尾随零字节属于未知来源的填充，解析器读完顶层值后应忽略多余字节
        blob.extend_from_slice(&[0u8; 2]);

        let snapshot = parse_role_snapshot_blob(&blob).expect("带空字节前后缀也应解析成功");
        assert_eq!(snapshot.name, "七星海棠@千古风流");
    }

    #[test]
    fn 端到端_从账号目录读取快照并跳过无关目录() {
        let temp_dir = std::env::temp_dir().join(format!(
            "jx3-raid-manager-snapshot-test-{}",
            std::process::id()
        ));
        let accounts_dir = temp_dir.join(MINGYI_ACCOUNTS_BASE_PATH);
        std::fs::create_dir_all(&accounts_dir).expect("临时目录应创建成功");

        // 1. 合法账号目录
        let uid_dir = accounts_dir.join("123456789@zhcn_hd");
        std::fs::create_dir_all(uid_dir.join("userdata")).unwrap();
        let conn =
            rusqlite::Connection::open(uid_dir.join("userdata").join("userdata.db")).unwrap();
        conn.execute("CREATE TABLE data (key NVARCHAR, value BLOB)", [])
            .unwrap();
        conn.execute(
            "INSERT INTO data (key, value) VALUES (?1, ?2)",
            rusqlite::params![SNAPSHOT_KEY, build_snapshot_blob(sample_data_pairs())],
        )
        .unwrap();

        // 2. 非账号目录（应被正则排除，里面的垃圾数据不应产生快照或告警干扰）
        let cache_dir = accounts_dir.join("#cache");
        std::fs::create_dir_all(cache_dir.join("userdata")).unwrap();
        let conn2 =
            rusqlite::Connection::open(cache_dir.join("userdata").join("userdata.db")).unwrap();
        conn2
            .execute("CREATE TABLE data (key NVARCHAR, value BLOB)", [])
            .unwrap();
        conn2
            .execute(
                "INSERT INTO data (key, value) VALUES (?1, ?2)",
                rusqlite::params![SNAPSHOT_KEY, b"garbage"],
            )
            .unwrap();

        // 3. 账号目录但没有快照记录（应静默跳过）
        let empty_dir = accounts_dir.join("987654321@zhcn_hd");
        std::fs::create_dir_all(empty_dir.join("userdata")).unwrap();
        let conn3 =
            rusqlite::Connection::open(empty_dir.join("userdata").join("userdata.db")).unwrap();
        conn3
            .execute("CREATE TABLE data (key NVARCHAR, value BLOB)", [])
            .unwrap();

        let snapshots = read_all_role_snapshots(&temp_dir).expect("读取应成功");
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].name, "七星海棠@千古风流");
        assert_eq!(snapshots[0].guid, "0x1234");

        std::fs::remove_dir_all(&temp_dir).ok();
    }

    #[test]
    fn 茗伊数据目录不存在时返回中文错误() {
        let result = read_all_role_snapshots(Path::new("Z:\\不存在的目录"));
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("茗伊数据目录不存在"));
    }
}
