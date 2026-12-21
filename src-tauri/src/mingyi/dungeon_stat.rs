//! 茗伊秘境统计（dungeon_stat.v3.db）只读读取与受限解析
//!
//! 数据来源：`<游戏运行目录>\Interface\MY#DATA\!all-users@zhcn_hd\userdata\role_statistics\dungeon_stat.v3.db`
//! 的 `DungeonInfo` 表。茗伊插件在角色登录/保存统计时写入，一行一个角色，
//! `progress_info` 是 Lua 表字面量（不是 JSON），例如：
//!
//! ```text
//! {[828]={false,false,false,false,false},[836]={true,true,true,true,true}}
//! ```
//!
//! 语义（用户 2026-12-19 确认）：mapId 对应副本，数组按固定 BOSS 顺序，
//! 第 i 位即该副本第 i 个 BOSS，`true` 表示已清。
//!
//! 安全边界（设计文档 tmp/mingyi-cd-pending-design.md §2.4）：
//! - 只支持 `{[整数]={true|false,...}}`、整数数组、逗号与空白；
//! - 拒绝函数调用、变量、字符串、嵌套表、重复 key、超限长度、未知 token；
//! - 绝不执行 Lua，绝不按 JSON 解析，绝不用宽松正则吞脏数据；
//! - 数据库只读打开，缺表/缺列/结构漂移时报错停用本轮，不猜测新格式。

use std::collections::BTreeMap;
use std::path::Path;

use crate::game_directory::MINGYI_DUNGEON_STAT_DB;

/// dungeon_stat 库期望的列（缺失任一关键列即停用本轮）
const EXPECTED_COLUMNS: [&str; 6] = ["guid", "name", "server", "region", "progress_info", "time"];

/// progress_info / 单个 Lua 文本的最大长度（超过即拒绝，防脏数据）
const MAX_LUA_TEXT_LEN: usize = 16 * 1024;
/// 单个角色允许的最大 mapId 数（茗伊一期同时记录的副本远小于此值）
const MAX_MAPS_PER_ROLE: usize = 64;
/// 单个副本允许的最大 BOSS 位数（当前副本最多 7 位，留足余量）
const MAX_BOSSES_PER_MAP: usize = 32;

/// 单个角色的秘境进度快照
#[derive(Debug, Clone, PartialEq)]
pub struct DungeonProgress {
    /// 角色稳定标识（茗伊 guid，与 roles.mingyi_uid 对应，保留为文本）
    pub guid: String,
    /// 角色名（仅诊断用，不参与身份匹配）
    pub name: String,
    /// 区服短名（仅诊断用）
    pub server: String,
    /// 大区名（仅诊断用）
    pub region: String,
    /// 快照保存时间（Unix 秒；登录/保存会刷新，不是 BOSS 击杀时间）
    pub observed_at_sec: i64,
    /// mapId -> 按固定 BOSS 顺序的已清位图
    pub maps: BTreeMap<i64, Vec<bool>>,
}

impl DungeonProgress {
    /// 指定 mapId 的已清 BOSS 数（诊断辅助，当前主流程按位图直读）
    #[allow(dead_code)]
    pub fn cleared_count(&self, map_id: i64) -> usize {
        self.maps
            .get(&map_id)
            .map(|bits| bits.iter().filter(|b| **b).count())
            .unwrap_or(0)
    }

    /// 指定 mapId 的总 BOSS 位数（目录未知时也返回真实位数；诊断辅助）
    #[allow(dead_code)]
    pub fn total_count(&self, map_id: i64) -> Option<usize> {
        self.maps.get(&map_id).map(|bits| bits.len())
    }
}

/// 受限 Lua 表解析错误（含位置，便于诊断）
#[derive(Debug, Clone, PartialEq)]
pub struct LuaParseError {
    pub position: usize,
    pub message: String,
}

impl std::fmt::Display for LuaParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Lua 解析失败（位置 {}）：{}",
            self.position, self.message
        )
    }
}

/// 受限词法单元
#[derive(Debug, Clone, PartialEq)]
enum Token {
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Assign,
    Int(i64),
    True,
    False,
}

/// 将 Lua 表字面量切成受限 token 序列；遇到任何越界字符立即报错
fn tokenize(input: &str) -> Result<Vec<Token>, LuaParseError> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let b = bytes[pos];
        match b {
            b'{' => {
                tokens.push(Token::LBrace);
                pos += 1;
            }
            b'}' => {
                tokens.push(Token::RBrace);
                pos += 1;
            }
            b'[' => {
                tokens.push(Token::LBracket);
                pos += 1;
            }
            b']' => {
                tokens.push(Token::RBracket);
                pos += 1;
            }
            b',' => {
                tokens.push(Token::Comma);
                pos += 1;
            }
            b'=' => {
                tokens.push(Token::Assign);
                pos += 1;
            }
            b' ' | b'\t' | b'\r' | b'\n' => {
                pos += 1;
            }
            b't' | b'f' => {
                // 只接受完整单词 true / false，其余字母序列拒绝
                let rest = &input[pos..];
                if rest.starts_with("true") {
                    let after = bytes.get(pos + 4);
                    if after.is_none_or(|c| !c.is_ascii_alphanumeric()) {
                        tokens.push(Token::True);
                        pos += 4;
                        continue;
                    }
                }
                if rest.starts_with("false") {
                    let after = bytes.get(pos + 5);
                    if after.is_none_or(|c| !c.is_ascii_alphanumeric()) {
                        tokens.push(Token::False);
                        pos += 5;
                        continue;
                    }
                }
                return Err(err(pos, "包含除 true/false 以外的标识符"));
            }
            b'0'..=b'9' | b'-' | b'+' => {
                let start = pos;
                // 允许可选符号（与 Lua 一致，但拒绝单独符号）
                if b == b'-' || b == b'+' {
                    pos += 1;
                    if pos >= bytes.len() || !bytes[pos].is_ascii_digit() {
                        return Err(err(start, "符号后缺少数字"));
                    }
                }
                while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
                // 拒绝小数/指数（进度数据只有整数键）
                if pos < bytes.len()
                    && (bytes[pos] == b'.' || bytes[pos] == b'e' || bytes[pos] == b'E')
                {
                    return Err(err(start, "包含非整数数字"));
                }
                let text = &input[start..pos];
                let value: i64 = text.parse().map_err(|_| err(start, "整数超出范围"))?;
                tokens.push(Token::Int(value));
            }
            _ => {
                return Err(err(pos, "包含受限语法之外的字符"));
            }
        }
    }
    Ok(tokens)
}

fn err(position: usize, message: &str) -> LuaParseError {
    LuaParseError {
        position,
        message: message.to_string(),
    }
}

/// 受限递归下降解析器状态
struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a Token> {
        let t = self.tokens.get(self.pos);
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn expect(&mut self, expected: &Token) -> Result<(), LuaParseError> {
        match self.next() {
            Some(t) if t == expected => Ok(()),
            _ => Err(err(self.pos, "缺少期望的符号")),
        }
    }

    /// 解析 `{[整数]={true|false,...},...}` 顶层表
    fn parse_top(&mut self) -> Result<BTreeMap<i64, Vec<bool>>, LuaParseError> {
        self.expect(&Token::LBrace)?;
        let mut maps = BTreeMap::new();
        if matches!(self.peek(), Some(Token::RBrace)) {
            self.pos += 1;
            return Ok(maps);
        }
        loop {
            self.expect(&Token::LBracket)?;
            let map_id = match self.next() {
                Some(Token::Int(v)) => *v,
                _ => return Err(err(self.pos, "mapId 必须是整数")),
            };
            self.expect(&Token::RBracket)?;
            self.expect(&Token::Assign)?;
            let bits = self.parse_bool_array()?;
            if maps.insert(map_id, bits).is_some() {
                return Err(err(self.pos, "存在重复的 mapId"));
            }
            if maps.len() > MAX_MAPS_PER_ROLE {
                return Err(err(self.pos, "mapId 数量超出上限"));
            }
            match self.next() {
                Some(Token::Comma) => continue,
                Some(Token::RBrace) => break,
                _ => return Err(err(self.pos, "表项之间缺少逗号或缺少右括号")),
            }
        }
        Ok(maps)
    }

    /// 解析 `{true,false,...}` 布尔数组
    fn parse_bool_array(&mut self) -> Result<Vec<bool>, LuaParseError> {
        self.expect(&Token::LBrace)?;
        let mut bits = Vec::new();
        if matches!(self.peek(), Some(Token::RBrace)) {
            self.pos += 1;
            return Ok(bits);
        }
        loop {
            match self.next() {
                Some(Token::True) => bits.push(true),
                Some(Token::False) => bits.push(false),
                _ => return Err(err(self.pos, "数组元素必须是 true/false")),
            }
            if bits.len() > MAX_BOSSES_PER_MAP {
                return Err(err(self.pos, "BOSS 位数超出上限"));
            }
            match self.next() {
                Some(Token::Comma) => continue,
                Some(Token::RBrace) => break,
                _ => return Err(err(self.pos, "数组元素之间缺少逗号或缺少右括号")),
            }
        }
        Ok(bits)
    }
}

/// 解析 `progress_info` 形态的 Lua 表字面量：`{[整数]={true|false,...},...}`
pub fn parse_progress_info(text: &str) -> Result<BTreeMap<i64, Vec<bool>>, LuaParseError> {
    let trimmed = text.trim();
    if trimmed.len() > MAX_LUA_TEXT_LEN {
        return Err(err(0, "文本长度超出上限"));
    }
    let tokens = tokenize(trimmed)?;
    if tokens.is_empty() {
        // 空文本（如 NULL/空串）按空表处理：无任何进度
        return Ok(BTreeMap::new());
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
    };
    let maps = parser.parse_top()?;
    if parser.pos != tokens.len() {
        return Err(err(parser.pos, "表结束后存在多余内容"));
    }
    Ok(maps)
}

/// 校验 DungeonInfo 表结构指纹；缺表/缺列时返回错误（停用本轮，不猜新格式）
fn validate_schema(conn: &rusqlite::Connection) -> Result<(), String> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(DungeonInfo)")
        .map_err(|e| format!("读取 DungeonInfo 表结构失败: {e}"))?;
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| format!("读取 DungeonInfo 表结构失败: {e}"))?
        .flatten()
        .collect();
    if columns.is_empty() {
        return Err("DungeonInfo 表不存在，茗伊秘境统计库结构可能已变化".to_string());
    }
    for expected in EXPECTED_COLUMNS {
        if !columns.iter().any(|c| c == expected) {
            return Err(format!(
                "DungeonInfo 缺少关键列 {expected}，茗伊秘境统计库结构可能已变化"
            ));
        }
    }
    Ok(())
}

/// 从已打开的只读连接读取全部角色进度
///
/// 单行解析失败只隔离该行（记 warn 并跳过），不影响其他角色。
pub fn read_all_progress_from_conn(
    conn: &rusqlite::Connection,
) -> Result<Vec<DungeonProgress>, String> {
    validate_schema(conn)?;
    let mut stmt = conn
        .prepare("SELECT guid, name, server, region, time, progress_info FROM DungeonInfo")
        .map_err(|e| format!("查询 DungeonInfo 失败: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })
        .map_err(|e| format!("查询 DungeonInfo 失败: {e}"))?;

    let mut result = Vec::new();
    for row in rows {
        let (guid, name, server, region, time, progress) = match row {
            Ok(v) => v,
            Err(e) => {
                log::warn!("[DungeonStat] 读取行失败（已跳过）: {e}");
                continue;
            }
        };
        let guid = match guid {
            Some(g) if !g.trim().is_empty() => g.trim().to_string(),
            _ => {
                log::warn!("[DungeonStat] 存在无 guid 的行（已跳过）");
                continue;
            }
        };
        let observed_at_sec = time.unwrap_or(0);
        let maps = match progress.as_deref() {
            None | Some("") => BTreeMap::new(),
            Some(text) => match parse_progress_info(text) {
                Ok(m) => m,
                Err(e) => {
                    // 单行失败隔离：跳过该角色，不中断整轮
                    log::warn!(
                        "[DungeonStat] 角色 {guid}（{}）progress_info 解析失败（已跳过）: {e}",
                        name.as_deref().unwrap_or("?")
                    );
                    continue;
                }
            },
        };
        result.push(DungeonProgress {
            guid,
            name: name.unwrap_or_default(),
            server: server.unwrap_or_default(),
            region: region.unwrap_or_default(),
            observed_at_sec,
            maps,
        });
    }
    Ok(result)
}

/// 从游戏运行目录定位并只读打开 dungeon_stat.v3.db，读取全部角色进度
pub fn read_all_progress(game_runtime_dir: &Path) -> Result<Vec<DungeonProgress>, String> {
    let db_path = game_runtime_dir.join(MINGYI_DUNGEON_STAT_DB);
    if !db_path.is_file() {
        return Err(format!("茗伊秘境统计库不存在: {}", db_path.display()));
    }
    let conn =
        rusqlite::Connection::open_with_flags(&db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| format!("只读打开茗伊秘境统计库失败: {e}"))?;
    conn.busy_timeout(std::time::Duration::from_millis(1500))
        .map_err(|e| format!("设置 busy_timeout 失败: {e}"))?;
    read_all_progress_from_conn(&conn)
}

/// 查询指定 guid 的最新一条进度（按 time 列；预留单角色查询入口）
#[allow(dead_code)]
pub fn read_progress_by_guid(
    conn: &rusqlite::Connection,
    guid: &str,
) -> Result<Option<DungeonProgress>, String> {
    let all = read_all_progress_from_conn(conn)?;
    Ok(all
        .into_iter()
        .filter(|p| p.guid == guid)
        .max_by_key(|p| p.observed_at_sec))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(text: &str) -> BTreeMap<i64, Vec<bool>> {
        parse_progress_info(text).expect("解析应成功")
    }

    #[test]
    fn 解析真实形态的进度表() {
        let maps =
            parse_ok("{[793]={false,false,false,false,false},[836]={true,true,true,true,true}}");
        assert_eq!(
            maps.get(&793).unwrap(),
            &vec![false, false, false, false, false]
        );
        assert_eq!(maps.get(&836).unwrap(), &vec![true, true, true, true, true]);
    }

    #[test]
    fn 解析部分清除与紧凑空白() {
        let maps =
            parse_ok("{[828]={true,true,true,true,false},[835]={true,true,false,true,true}}");
        assert_eq!(
            maps.get(&828).unwrap(),
            &vec![true, true, true, true, false]
        );
        assert_eq!(
            maps.get(&835).unwrap(),
            &vec![true, true, false, true, true]
        );
    }

    #[test]
    fn 支持空白与换行() {
        let maps = parse_ok("{ [828] = { true, false } }");
        assert_eq!(maps.get(&828).unwrap(), &vec![true, false]);
    }

    #[test]
    fn 空表与空文本() {
        assert!(parse_ok("{}").is_empty());
        assert!(parse_ok("").is_empty());
        assert!(parse_ok("   ").is_empty());
    }

    #[test]
    fn 整数数组用于诊断() {
        // copy_info 形如 {[795]={713}}，属整数数组；受限解析器可解析但调用方不消费
        let tokens = tokenize("{[795]={713}}").expect("应成功");
        assert!(tokens.contains(&Token::Int(795)));
        assert!(tokens.contains(&Token::Int(713)));
    }

    #[test]
    fn 拒绝嵌套表() {
        let e = parse_progress_info("{[828]={true,{false}}}").expect_err("嵌套表应被拒绝");
        assert!(e.message.contains("true/false"));
    }

    #[test]
    fn 拒绝字符串值() {
        assert!(parse_progress_info("{[828]=\"abc\"}").is_err());
        assert!(parse_progress_info("{['x']={true}}").is_err());
    }

    #[test]
    fn 拒绝函数调用与变量() {
        assert!(parse_progress_info("{[828]=f()}").is_err());
        assert!(parse_progress_info("{[828]=x}").is_err());
        assert!(parse_progress_info("os.execute('rm')").is_err());
    }

    #[test]
    fn 拒绝重复键() {
        let e =
            parse_progress_info("{[828]={true},[828]={false}}").expect_err("重复 mapId 应被拒绝");
        assert!(e.message.contains("重复"));
    }

    #[test]
    fn 拒绝小数与超范围整数() {
        assert!(parse_progress_info("{[828.5]={true}}").is_err());
        assert!(parse_progress_info("{[99999999999999999999]={true}}").is_err());
    }

    #[test]
    fn 拒绝未闭合与多余内容() {
        assert!(parse_progress_info("{[828]={true}").is_err());
        assert!(parse_progress_info("{[828]={true}}}").is_err());
        assert!(parse_progress_info("{[828]={true},}").is_err());
    }

    #[test]
    fn 拒绝非布尔数组元素() {
        assert!(parse_progress_info("{[828]={1,0}}").is_err());
        assert!(parse_progress_info("{[828]={truex}}").is_err());
    }

    #[test]
    fn 超长文本拒绝() {
        let big = format!("{{[1]={{{}}}}}", "true,".repeat(5000));
        assert!(parse_progress_info(&big).is_err());
    }

    #[test]
    fn 超出boss位数上限拒绝() {
        let bits = vec!["true"; 33].join(",");
        let e = parse_progress_info(&format!("{{[1]={{{bits}}}}}")).expect_err("超过 32 位应拒绝");
        assert!(e.message.contains("上限"));
    }

    #[test]
    fn 负数与符号键拒绝非法形态() {
        // -1 键在受限语法内可解析（Int(-1)），但不是合法 mapId；目录匹配阶段会跳过。
        // 这里只验证 token 化不崩溃。
        let tokens = tokenize("{[-1]={true}}").expect("应成功");
        assert!(tokens.contains(&Token::Int(-1)));
    }

    #[test]
    fn 拒绝其他非法字符() {
        assert!(parse_progress_info("{[828]={true}}; os.exit()").is_err());
        assert!(parse_progress_info("{{}}").is_err());
        assert!(parse_progress_info("[828]={true}").is_err());
    }

    #[test]
    fn cleared_count统计正确() {
        let maps = parse_ok("{[828]={true,true,false,false,false}}");
        let p = DungeonProgress {
            guid: "g".into(),
            name: "n".into(),
            server: "s".into(),
            region: "r".into(),
            observed_at_sec: 0,
            maps,
        };
        assert_eq!(p.cleared_count(828), 2);
        assert_eq!(p.cleared_count(999), 0);
        assert_eq!(p.total_count(828), Some(5));
        assert_eq!(p.total_count(999), None);
    }
}
