//! 茗伊装备库读取：角色装备列表、套装分数与属性聚合
//!
//! 数据来源：
//! - `equip_stat.v4.db`：`OwnerInfo` 提供角色与各套装分数，`EquipItems`（boxtype=0）提供装备行
//! - `bag_stat.v4.db`：`ItemInfo` 按 `(tabtype, tabindex, tabsubindex)` 提供物品名称
//!
//! 装分口径：`装备分数N (+a+b)` 中 N 为基础分、a 为精炼加成、b 为镶嵌附魔加成，
//! 与 `OwnerInfo.ownerscore` 为同一套口径，可逐件复算。

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::game_directory::MINGYI_ROLE_STATISTICS_DIR;
use crate::kungfu_data;

/// 装备槽位名称（boxtype=0 的 boxindex 语义，已用真实数据验证）
///
/// boxindex 1 在游戏里是藏剑的第二把武器（轻剑），与 boxindex 0 的重剑成对出现，
/// 并不是「副手」；其它门派该槽位永远为空。前端只在藏剑或该槽有装备时展示它。
const SLOT_NAMES: [&str; 13] = [
    "武器", "轻剑", "暗器", "上衣", "帽子", "项链", "戒指一", "戒指二", "腰带", "腰坠", "下装",
    "鞋子", "护腕",
];

/// 装备栏最多 13 个槽位（boxindex 0..=12），之后是包裹与马具，不计入装分
const MAX_EQUIP_SLOT: i32 = 12;

/// 提取文本节点时连带捕获 font 属性（105=绿色战斗属性、106=白色基础属性）。
/// font 属性可缺失（如「需要等级50」等尾部节点），缺失时按 0 处理。
static TEXT_NODE_FONT_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"text="((?:[^"\\]|\\.)*)"(?:\s*font=(\d+))?"#).unwrap());
/// 富文本节点流：image 图标节点与 text 文本节点交错出现。
///
/// image 的属性既可能在开标签内（`<image frame=5 ...>`），也可能在 `>` 之后、
/// `</image>` 之前（茗伊实际写法 `<image>w=24 h=24 frame=7529</image>`），两种都要兼容。
static NODE_STREAM_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"<image\b[^>]*?frame=(\d+)[^>]*>|<image\b[^>]*>[^<]*?frame=(\d+)|text="((?:[^"\\]|\\.)*)"(?:\s*font=(\d+))?"#,
    )
    .unwrap()
});
static SCORE_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"装备分数(\d+)").unwrap());
static SCORE_BONUS_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"装备分数\d+\s*\(([^)]*)\)").unwrap());
static BONUS_NUMBER_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)").unwrap());
/// 纯括号加成节点，如 " (+150+189)" / " (+83)"
static PAREN_BONUS_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\(([^)]*)\)$").unwrap());
static QUALITY_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"品质等级(\d+)").unwrap());
static ATTRIBUTE_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([^0-9:：]+?)(提高|增加)(\d+)$").unwrap()
});
static ATTRIBUTE_BONUS_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\(\+(\d+)\)$").unwrap());
/// 需要等级 50 / 需要等级50
static REQUIRE_LEVEL_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"需要等级\s*(\d+)").unwrap());
/// 套装档位前缀，如 "[2]"
static SET_TIER_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[(\d+)\]$").unwrap());
/// 套装名 + 件数，如 "元元·掠隐(4/5)"
static SET_TITLE_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+?)\((\d+)/(\d+)\)$").unwrap());
/// 耐久度行，如 "耐久度：2221/2221"
static DURABILITY_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^耐久度[：:]\s*(\d+)").unwrap());
/// desc 头部的精炼行，如 "装备栏精炼 5 / 8"（8 是该槽位精炼上限）
static MAX_STRENGTH_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"装备栏精炼\s*(\d+)\s*/\s*(\d+)").unwrap());
/// 特效装备的使用间隔行，如 "使用间隔3分钟"
static USE_INTERVAL_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^使用间隔\s*\d+\s*分钟").unwrap());

/// 大附魔行是橙色的触发类限制说明；新版文案也出现过「不在名剑大会中生效」
fn is_effect_restriction_text(text: &str) -> bool {
    text.contains("无法生效") || text.contains("不在名剑大会中生效")
}

/// 马具的使用提示「使用：右键点击装备该马具」不是特效装备的主动效果
fn is_mount_use_hint(trimmed: &str) -> bool {
    trimmed
        .strip_prefix("使用：")
        .is_some_and(|rest| rest.trim_start().starts_with("右键点击装备"))
}

/// 单条属性（基础值 + 精炼/镶嵌加成）
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentAttribute {
    pub name: String,
    pub base: i32,
    pub bonus: i32,
    /// 游戏内显示色：`green`=战斗属性（font 105）、`white`=基础属性（font 106）
    pub color: String,
}

/// 单件装备
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentItem {
    /// 装备栏下标（0..=12）
    pub slot_index: i32,
    /// 槽位名称
    pub slot_name: String,
    pub item_id: i64,
    /// 物品名称（来自 ItemInfo，取不到时为空串）
    pub name: String,
    /// jx3box 装备 ID（即 `EquipItems.tabindex`），用于远端查询装备图标
    pub jx3_id: i32,
    /// jx3box 装备类别：`weapon` / `armor` / `trinket`，取不到时为空串
    pub item_type: String,
    /// 品质星级 0..=5（来自 ItemInfo.quality）
    pub star: i32,
    /// 品质等级（如 1110）
    pub quality_level: Option<i32>,
    /// 精炼等级
    pub strength: i32,
    /// 基础装备分数
    pub base_score: i32,
    /// 精炼加成
    pub refine_bonus: i32,
    /// 镶嵌附魔加成
    pub gem_bonus: i32,
    /// 合计装分
    pub total_score: i32,
    /// 装备自带属性
    pub attributes: Vec<EquipmentAttribute>,
    /// 熔嵌孔属性（已镶嵌的孔）
    pub gems: Vec<EquipmentAttribute>,
    /// 全部镶嵌孔（含空孔），按游戏内显示顺序：图标 + 效果文本
    pub gem_sockets: Vec<EquipmentGemSocket>,
    /// 五彩石图标 frame ID（desc 里五彩石效果行前的 image 节点；无则为 0）
    pub stone_icon_frame: u32,
    /// 当前耐久度（饰品等无耐久装备为 0）
    pub durability: i32,
    /// 五彩石 ID（对应 jx3box `/enchant/stone` 表；无五彩石为 0）
    pub fea_enchant: i32,
    /// 五彩石效果文本行（desc 里熔嵌孔之后的属性行，与 fea_enchant 对应）
    pub fea_enchant_lines: Vec<String>,
    /// 需要等级
    pub require_level: Option<i32>,
    /// 临时附魔（小附魔）效果文本，如「外功攻击提高39」；无临时附魔为 None
    pub temporary_enchant_text: Option<String>,
    /// 临时附魔（小附魔）物品 ID（EquipItems.temporary_enchant，用于反查图标）
    pub temporary_enchant_item_id: i32,
    /// 大附魔效果文本，如「内功攻击提高849」；无大附魔为 None
    pub permanent_enchant_text: Option<String>,
    /// 大附魔物品 ID（EquipItems.permanent_enchant，用于反查图标）
    pub permanent_enchant_item_id: i32,
    /// 特效装备的主动使用效果原文，如「使用：大幅提升自身全破防等级，持续15秒。名剑大会中无法生效。」
    pub use_effect_text: Option<String>,
    /// 特效装备的使用间隔原文，如「使用间隔3分钟」
    pub use_interval_text: Option<String>,
    /// 大附魔（橙色触发类说明）原文，如「释放伤害招式命中目标有20%几率…名剑大会中无法生效。」
    pub big_enchant_text: Option<String>,
    /// 未强化状态：`1`=未强化(限时)（灰色），`0`=已强化
    pub not_strengthened: bool,
    /// 五行石数量（diamond_enchant 数组长度；编码含义未破解，仅展示颗数）
    pub diamond_count: i32,
    /// 套装已激活件数（套装标题 `(2/5)` 的 2）；无套装为 None
    pub set_active: Option<i32>,
    /// 获取途径（如「秘境掉落」「装备物资(侠行·兑换牌)」）
    pub source_entries: Vec<String>,
    /// 精炼上限（武器 8、其余 6；desc 缺失时回退 6）
    pub max_strength: i32,
    /// 装备的额外说明（游戏内红字，如触发条件类效果）
    pub special_text: Option<String>,
    /// 所属套装名称（非套装装备为空）
    pub set_name: Option<String>,
    /// 套装已激活件数 / 总件数，如 `4/5`
    pub set_count: Option<String>,
    /// 套装包含的全部部件名称
    pub set_pieces: Vec<String>,
    /// 套装效果（按件数档位）
    pub set_effects: Vec<EquipmentSetEffect>,
    /// 推荐心法
    pub recommend_kungfu: Option<String>,
    /// 外观名称
    pub appearance_name: Option<String>,
}

/// 套装效果档位，如 `[2] 全会心等级提高381`
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentSetEffect {
    /// 需要的套装件数档位，如 2 / 4
    pub tier: i32,
    /// 该档位的效果描述
    pub text: String,
}

/// 一套装备
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentSuit {
    pub suit_index: i32,
    /// 茗伊记录的权威装分
    pub authoritative_score: i32,
    /// 按逐件装备分数复算的装分
    pub computed_score: i32,
    pub items: Vec<EquipmentItem>,
    /// 本套装备属性合计
    pub attributes: Vec<EquipmentAttribute>,
}

/// 角色装备详情
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleEquipmentDetail {
    pub owner_key: String,
    pub role_name: String,
    pub server_name: String,
    pub force_id: i32,
    pub force_name: Option<String>,
    pub level: i32,
    pub scores: Vec<i32>,
    pub worn_suit: i32,
    pub suits: Vec<EquipmentSuit>,
}

/// 解析 `OwnerInfo.ownerscore`（与 `game_directory::parse_ownerscore` 口径一致）
pub fn parse_ownerscore(ownerscore: &str) -> Vec<i32> {
    let mut scores = vec![0; 4];
    let trimmed = ownerscore.trim();

    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        let values: Vec<i32> = trimmed[1..trimmed.len() - 1]
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();
        for (i, v) in values.into_iter().take(4).enumerate() {
            scores[i] = v;
        }
        return scores;
    }

    if trimmed.starts_with('{') {
        let content = trimmed.trim_start_matches('{').trim_end_matches('}');
        let mut sequential_index = 0usize;
        for pair in content.split(',') {
            let pair = pair.trim();
            if pair.is_empty() {
                continue;
            }
            if pair.starts_with('[') {
                if let Some(bracket_end) = pair.find("]=") {
                    if let (Ok(index), Ok(value)) = (
                        pair[1..bracket_end].parse::<usize>(),
                        pair[bracket_end + 2..].parse::<i32>(),
                    ) {
                        if (1..=4).contains(&index) {
                            scores[index - 1] = value;
                        }
                    }
                }
                continue;
            }
            if let Some(colon_pos) = pair.find(':') {
                if let (Ok(key), Ok(value)) = (
                    pair[..colon_pos].trim().parse::<usize>(),
                    pair[colon_pos + 1..].trim().parse::<i32>(),
                ) {
                    if (1..=4).contains(&key) {
                        scores[key - 1] = value;
                    }
                }
                continue;
            }
            if let Ok(value) = pair.parse::<i32>() {
                sequential_index += 1;
                if sequential_index <= 4 {
                    scores[sequential_index - 1] = value;
                }
            }
        }
        return scores;
    }

    if let Ok(value) = trimmed.parse::<i32>() {
        if value > 0 {
            scores[0] = value;
        }
    }
    scores
}

/// 由套分数与 `ownersuitindex` 推导当前穿戴的套装序号
pub fn resolve_worn_suit(scores: &[i32], suit_index: Option<i32>) -> i32 {
    if let Some(idx) = suit_index.filter(|&i| (1..=4).contains(&i)) {
        return idx;
    }
    let mut best = 0i32;
    let mut best_score = 0;
    for (i, &score) in scores.iter().enumerate() {
        if score > best_score {
            best_score = score;
            best = (i + 1) as i32;
        }
    }
    best
}

/// 把 desc 中的 `\` + 换行 / `\` + 制表符 还原为真实字符
fn unescape_desc(desc: &str) -> String {
    let mut out = String::with_capacity(desc.len());
    let mut chars = desc.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.peek() {
                Some('\n') => {
                    chars.next();
                    out.push('\n');
                    continue;
                }
                Some('\t') => {
                    chars.next();
                    out.push('\t');
                    continue;
                }
                Some('"') => {
                    chars.next();
                    out.push('"');
                    continue;
                }
                _ => {}
            }
        }
        out.push(ch);
    }
    out
}

/// 提取 desc 富文本中的文本节点并附带 font 编码。
///
/// 茗伊 desc 用 font 区分属性颜色：105=绿色战斗属性（攻击/会心/破防/无双等）、
/// 106=白色基础属性（体质/力道/防御等）；无 font 属性的节点按 0 处理。
fn extract_text_nodes_with_font(desc: &str) -> Vec<(String, u32)> {
    let unescaped = unescape_desc(desc);
    TEXT_NODE_FONT_REGEX
        .captures_iter(&unescaped)
        .filter_map(|caps| {
            let text = caps.get(1)?.as_str().to_string();
            let font = caps.get(2).and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
            Some((text, font))
        })
        .collect()
}

/// 解析单件装备的 desc
fn parse_equipment_desc(desc: &str) -> ParsedDesc {
    // 节点流同时承担「文本 + font」与「图标 frame 关联」两种职责：
    // 每个文本节点（含空白节点，保证与下标对齐）记录其前面挂着的图标 frame。
    let stream = extract_node_stream(desc);
    let mut nodes: Vec<(String, u32)> = Vec::with_capacity(stream.len());
    let mut icon_frame_of: Vec<Option<u32>> = Vec::with_capacity(stream.len());
    let mut pending_icon: Option<u32> = None;
    for node in &stream {
        match node {
            DescNode::Image(frame) => {
                pending_icon = Some(*frame);
            }
            DescNode::Text(text, font) => {
                nodes.push((text.clone(), *font));
                icon_frame_of.push(pending_icon.take());
            }
        }
    }
    let mut parsed = ParsedDesc::default();

    for (idx, (node, font)) in nodes.iter().enumerate() {
        let trimmed = node.trim();
        if trimmed.is_empty() {
            continue;
        }
        // 本行文本前面挂着的图标 frame（镶嵌孔 7529 / 五彩石 2341 / 小附魔 41 / 未强化 42 / 大附魔 44）
        let row_icon = icon_frame_of.get(idx).copied().flatten();
        // 游戏内属性色：105=绿色战斗属性，106=白色基础属性，其余按白色处理
        let attr_color = if *font == 105 { "green" } else { "white" };

        if let Some(caps) = SCORE_REGEX.captures(trimmed) {
            if parsed.base_score == 0 {
                if let Ok(value) = caps[1].parse::<i32>() {
                    parsed.base_score = value;
                }
                // 精炼/镶嵌加成在紧随其后的节点，形如 " (+150+189)"
                if let Some(next) = nodes.get(idx + 1) {
                    let next_trimmed = next.0.trim();
                    if let Some(caps) = PAREN_BONUS_REGEX.captures(next_trimmed) {
                        let inner = &caps[1];
                        if inner.starts_with('+') {
                            let mut numbers = Vec::new();
                            for num in BONUS_NUMBER_REGEX.captures_iter(inner) {
                                if let Ok(value) = num[1].parse::<i32>() {
                                    numbers.push(value);
                                }
                            }
                            parsed.refine_bonus = numbers.first().copied().unwrap_or(0);
                            parsed.gem_bonus = numbers.get(1).copied().unwrap_or(0);
                        }
                    }
                }
            }
            continue;
        }

        if let Some(caps) = SCORE_BONUS_REGEX.captures(trimmed) {
            let mut numbers = Vec::new();
            for num in BONUS_NUMBER_REGEX.captures_iter(&caps[1]) {
                if let Ok(value) = num[1].parse::<i32>() {
                    numbers.push(value);
                }
            }
            parsed.refine_bonus = numbers.first().copied().unwrap_or(0);
            parsed.gem_bonus = numbers.get(1).copied().unwrap_or(0);
            continue;
        }

        if parsed.quality_level.is_none() {
            if let Some(caps) = QUALITY_REGEX.captures(trimmed) {
                if let Ok(value) = caps[1].parse::<i32>() {
                    parsed.quality_level = Some(value);
                }
            }
        }

        // desc 头部的精炼行：「装备栏精炼 5 / 8」，第二个数字是精炼上限
        if let Some(caps) = MAX_STRENGTH_REGEX.captures(trimmed) {
            if let Ok(value) = caps[2].parse::<i32>() {
                parsed.max_strength = Some(value);
            }
            continue;
        }

        // 特效装备的主动效果行：「使用：…」，马具的「右键点击装备」提示除外
        if trimmed.starts_with("使用：") {
            if !is_mount_use_hint(trimmed) && parsed.use_effect_text.is_none() {
                parsed.use_effect_text = Some(trimmed.to_string());
            }
            parsed.in_temporary_enchant_zone = false;
            parsed.in_permanent_enchant_zone = false;
            continue;
        }
        // 特效装备的使用间隔行：「使用间隔3分钟」
        if USE_INTERVAL_REGEX.is_match(trimmed) {
            if parsed.use_interval_text.is_none() {
                parsed.use_interval_text = Some(trimmed.to_string());
            }
            continue;
        }
        // 橙色触发类大附魔说明：图标 frame=44（或橙色 font=113 的限制说明），
        // 不是「使用：」行，也不再混入 special_text
        let is_big_enchant = (row_icon == Some(44)
            || (*font == 113 && is_effect_restriction_text(trimmed)))
            && !trimmed.starts_with("使用：");
        if is_big_enchant {
            if parsed.big_enchant_text.is_none() {
                parsed.big_enchant_text = Some(trimmed.to_string());
            }
            parsed.in_temporary_enchant_zone = false;
            parsed.in_permanent_enchant_zone = false;
            continue;
        }

        // 装备自带属性区结束：需要等级 / 套装效果 / 特殊说明
        if trimmed.starts_with("需要等级") {
            if let Some(caps) = REQUIRE_LEVEL_REGEX.captures(trimmed) {
                parsed.require_level = caps[1].parse::<i32>().ok();
            }
            parsed.attribute_zone_closed = true;
            // 需要等级之后、红字之前的第一个属性行是「临时附魔（小附魔）」效果
            parsed.in_temporary_enchant_zone = true;
            continue;
        }
        if trimmed.starts_with("能激活套装属性") || trimmed.starts_with("套装属性效果") {
            parsed.attribute_zone_closed = true;
            parsed.in_set_zone = true;
            parsed.in_temporary_enchant_zone = false;
            continue;
        }

        // 临时附魔区：需要等级之后、红字/套装之前，最多一行属性行（如「外功攻击提高39」）
        if parsed.in_temporary_enchant_zone {
            if trimmed.contains("无法生效")
                || trimmed.starts_with("能激活套装属性")
                || trimmed.starts_with('<')
            {
                parsed.in_temporary_enchant_zone = false;
            } else if parsed.temporary_enchant_text.is_none() {
                if ATTRIBUTE_REGEX.captures(trimmed).is_some() {
                    parsed.temporary_enchant_text = Some(trimmed.to_string());
                    continue;
                }
            }
        }

        // 耐久度之后、未强化/红字之前的属性行是「大附魔（permanent enchant）」效果
        if let Some(caps) = DURABILITY_REGEX.captures(trimmed) {
            if let Ok(value) = caps[1].parse::<i32>() {
                parsed.durability = Some(value);
            }
            parsed.in_permanent_enchant_zone = true;
            parsed.in_temporary_enchant_zone = false;
            continue;
        }
        if parsed.in_permanent_enchant_zone {
            if trimmed.starts_with("未强化")
                || trimmed.starts_with('<')
                || trimmed.starts_with("品质等级")
                || trimmed.contains("无法生效")
                || trimmed.starts_with("能激活套装属性")
                || trimmed.starts_with("套装属性效果")
                || trimmed.starts_with("推荐心法")
                || trimmed.starts_with("外观名称")
                || trimmed.starts_with("获取途径")
            {
                // 「未强化(限时)」：游戏内灰色状态行，记录后关闭大附魔区
                if trimmed.starts_with("未强化") {
                    parsed.not_strengthened = true;
                }
                parsed.in_permanent_enchant_zone = false;
            } else if parsed.permanent_enchant_text.is_none()
                && ATTRIBUTE_REGEX.captures(trimmed).is_some()
            {
                parsed.permanent_enchant_text = Some(trimmed.to_string());
                continue;
            }
        }

        // 获取途径段：`获取途径:` 之后逐行列出（秘境掉落/商店/装备物资(侠行·兑换牌) 等）
        if let Some(rest) = trimmed.strip_prefix("获取途径") {
            let rest = rest.trim_start_matches([':', '：']).trim();
            if !rest.is_empty() {
                parsed.source_entries.push(rest.to_string());
            }
            parsed.in_source_zone = true;
            continue;
        }
        if parsed.in_source_zone {
            if trimmed.starts_with('<') || trimmed.starts_with("品质等级") {
                parsed.in_source_zone = false;
            } else if !trimmed.starts_with('<') {
                parsed.source_entries.push(trimmed.to_string());
                continue;
            }
        }

        // 套装效果档位：`[2]` 后面紧跟效果文本节点，逗号分成多个节点
        if parsed.in_set_zone {
            if let Some(caps) = SET_TIER_REGEX.captures(trimmed) {
                if let Ok(tier) = caps[1].parse::<i32>() {
                    // 同一档位重复出现说明进入第二段（另一套效果），只保留前一段
                    if parsed.set_effects.iter().any(|effect| effect.tier == tier) {
                        parsed.set_zone_done = true;
                    } else {
                        parsed.set_effects.push(EquipmentSetEffect {
                            tier,
                            text: String::new(),
                        });
                        parsed.set_zone_done = false;
                    }
                }
                continue;
            }
            if trimmed.starts_with('<') || trimmed.starts_with("外观名称") {
                parsed.in_set_zone = false;
            } else if !parsed.set_zone_done {
                if let Some(effect) = parsed.set_effects.last_mut() {
                    effect.text.push_str(trimmed);
                    continue;
                }
            }
        }

        if let Some(rest) = trimmed.strip_prefix("熔嵌孔：") {
            // 空孔（未镶嵌）：游戏内文本以「？」结尾，效果数值尚未确定
            let is_empty = rest.contains('？');
            if let Some(caps) = ATTRIBUTE_REGEX.captures(rest) {
                if let Ok(value) = caps[3].parse::<i32>() {
                    parsed.gems.push(EquipmentAttribute {
                        name: caps[1].trim().to_string(),
                        base: value,
                        bonus: 0,
                        color: "green".to_string(),
                    });
                }
            }
            // 镶嵌孔行：图标 frame 挂在文本前（游戏内 fromiconid 7529），缺失时用同款图标兜底
            let icon_frame = row_icon.unwrap_or(7529);
            parsed.gem_sockets.push(EquipmentGemSocket {
                icon_frame,
                text: rest.trim().to_string(),
                is_empty,
            });
            // 熔嵌孔之后紧跟着五彩石效果（首段无缩进 + 后续带前导空格的行）
            parsed.in_fea_enchant_zone = true;
            continue;
        }

        // 五彩石效果区：熔嵌孔之后、「需要等级」之前的属性行。
        // 首段无缩进（如「外功会心等级提高52」），后两段带前导空格（如「      外功攻击提高104」）。
        if parsed.in_fea_enchant_zone {
            if trimmed.starts_with("需要等级")
                || trimmed.starts_with("耐久度")
                || trimmed.starts_with("能激活套装属性")
                || trimmed.starts_with('<')
            {
                parsed.in_fea_enchant_zone = false;
            } else if ATTRIBUTE_REGEX.captures(trimmed).is_some() {
                // 五彩石首行前面的图标节点是五彩石图标（游戏内 fromiconid 2341）
                if parsed.fea_enchant_lines.is_empty() {
                    if let Some(frame) = row_icon {
                        parsed.stone_icon_frame = frame;
                    }
                }
                parsed.fea_enchant_lines.push(trimmed.to_string());
                continue;
            } else {
                // 非属性行（如空说明）也视为五彩石区结束
                parsed.in_fea_enchant_zone = false;
            }
        }

        if let Some(rest) = trimmed.strip_prefix("外观名称：") {
            parsed.appearance_name = Some(rest.trim().to_string());
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("推荐心法：") {
            parsed.recommend_kungfu = Some(rest.trim().to_string());
            continue;
        }

        // 尾部信息节点（品质等级/装备分数/诗句菜单提示等）不参与属性解析
        if trimmed.starts_with('<')
            || trimmed.starts_with("品质等级")
            || trimmed.starts_with("装备分数")
            || trimmed.starts_with("(+")
            || trimmed.starts_with(" (+")
        {
            continue;
        }

        if parsed.attribute_zone_closed {
            // 属性区之后的红字说明：既不是套装文本，也不是属性行。
            // 只认「名剑大会中无法生效」这类效果说明，避免把诗句/菜单提示当成说明。
            if parsed.special_text.is_none()
                && !parsed.in_set_zone
                && trimmed.contains("无法生效")
            {
                parsed.special_text = Some(trimmed.to_string());
            }
            continue;
        }

        if let Some(caps) = ATTRIBUTE_REGEX.captures(trimmed) {
            if let Ok(value) = caps[3].parse::<i32>() {
                let mut bonus = 0;
                if let Some(next) = nodes.get(idx + 1) {
                    if let Some(bonus_caps) = ATTRIBUTE_BONUS_REGEX.captures(next.0.trim()) {
                        bonus = bonus_caps[1].parse::<i32>().unwrap_or(0);
                    }
                }
                parsed.attributes.push(EquipmentAttribute {
                    name: caps[1].trim().to_string(),
                    base: value,
                    bonus,
                    color: attr_color.to_string(),
                });
            }
        }
    }

    parsed
}

#[derive(Debug, Default)]
struct ParsedDesc {
    base_score: i32,
    refine_bonus: i32,
    gem_bonus: i32,
    quality_level: Option<i32>,
    attributes: Vec<EquipmentAttribute>,
    gems: Vec<EquipmentAttribute>,
    /// 全部镶嵌孔（含空孔），带图标 frame 与空孔标记
    gem_sockets: Vec<EquipmentGemSocket>,
    /// 五彩石图标 frame ID（desc 里五彩石效果行前的 image 节点；无则为 0）
    stone_icon_frame: u32,
    attribute_zone_closed: bool,
    require_level: Option<i32>,
    special_text: Option<String>,
    /// 特效装备的主动使用效果原文（「使用：…」行，不含马具提示）
    use_effect_text: Option<String>,
    /// 特效装备的使用间隔原文（「使用间隔N分钟」行）
    use_interval_text: Option<String>,
    /// 大附魔（橙色触发类说明）原文，不再混入 special_text
    big_enchant_text: Option<String>,
    set_effects: Vec<EquipmentSetEffect>,
    in_set_zone: bool,
    /// 同一档位再次出现说明进入了第二段套装效果，后续文本不再收集
    set_zone_done: bool,
    /// 临时附魔（小附魔）效果文本，如「外功攻击提高39」
    temporary_enchant_text: Option<String>,
    /// 五彩石效果文本行（首段+后续缩进段，如「外功会心等级提高52」「外功攻击提高104」）
    fea_enchant_lines: Vec<String>,
    /// 大附魔（permanent enchant）效果文本，如「内功攻击提高849」
    permanent_enchant_text: Option<String>,
    /// 获取途径列表（如「秘境掉落」「装备物资(侠行·兑换牌)」）
    source_entries: Vec<String>,
    /// EquipItems 侧的推荐心法 / 外观名称（ItemInfo 侧更全，优先用后者）
    recommend_kungfu: Option<String>,
    appearance_name: Option<String>,
    /// 区间状态：正在收集临时附魔 / 大附魔 / 获取途径 / 五彩石效果
    in_temporary_enchant_zone: bool,
    in_permanent_enchant_zone: bool,
    in_source_zone: bool,
    in_fea_enchant_zone: bool,
    /// 「未强化(限时)」状态行（游戏内灰色；出现即视为未强化）
    not_strengthened: bool,
    /// 耐久度（desc 里的「耐久度：2221/2221」；EquipItems.durability 优先）
    durability: Option<i32>,
    /// 精炼上限（desc 头部「装备栏精炼 5 / 8」的 8；武器 8、其余 6）
    max_strength: Option<i32>,
}

/// 合并属性列表（同名累加），按总数值降序
fn merge_attributes(items: impl Iterator<Item = EquipmentAttribute>) -> Vec<EquipmentAttribute> {
    let mut merged: Vec<EquipmentAttribute> = Vec::new();
    for attr in items {
        match merged.iter_mut().find(|existing| existing.name == attr.name) {
            Some(existing) => {
                existing.base += attr.base;
                existing.bonus += attr.bonus;
            }
            None => merged.push(attr),
        }
    }
    merged.sort_by(|a, b| (b.base + b.bonus).cmp(&(a.base + a.bonus)));
    merged
}

fn equipment_db_path(game_directory: &Path, file_name: &str) -> std::path::PathBuf {
    game_directory
        .join(MINGYI_ROLE_STATISTICS_DIR)
        .join(file_name)
}

/// 以只读方式打开茗伊 SQLite 数据库（pub(crate) 供 role_snapshot 复用）
pub(crate) fn open_readonly(path: &Path) -> Result<rusqlite::Connection, String> {
    rusqlite::Connection::open(path).map_err(|e| {
        format!(
            "打开茗伊装备库失败（游戏运行中可能被占用，请关闭游戏后重试）: {}",
            e
        )
    })
}

/// 物品基础信息（来自 `bag_stat.v4.db` 的 `ItemInfo`）
#[derive(Debug, Clone, Default)]
struct ItemMeta {
    name: String,
    /// 品质星级 0..=5
    quality: i32,
    /// ItemInfo.desc（套装名/件数/部件、推荐心法、外观名称只在这里有）
    desc: String,
}

/// ItemInfo.desc 里比 EquipItems.desc 多出来的信息
#[derive(Debug, Clone, Default)]
struct ItemInfoExtra {
    set_name: Option<String>,
    set_count: Option<String>,
    /// 套装已激活件数（套装标题 `(2/5)` 的 2）
    set_active: Option<i32>,
    set_pieces: Vec<String>,
    recommend_kungfu: Option<String>,
    appearance_name: Option<String>,
    /// 物品库说明里的特效主动效果行（「使用：…」，不含马具提示）
    use_effect_text: Option<String>,
    /// 物品库说明里的使用间隔行（「使用间隔N分钟」）
    use_interval_text: Option<String>,
    /// 物品库说明里位于需要等级之后的大附魔触发说明
    big_enchant_text: Option<String>,
    /// 物品库说明头部的「装备栏精炼 N / M」上限
    max_strength: Option<i32>,
}

/// 解析 ItemInfo.desc 的套装与说明信息
///
/// ItemInfo 的排版是一行一条：套装名带件数（`元元·掠隐(4/5)`），紧跟若干
/// `本角色件 / 套装件` 形式的部件行；推荐心法与外观名称为 `键：值` 形式。
fn parse_item_info_desc(desc: &str) -> ItemInfoExtra {
    let mut extra = ItemInfoExtra::default();
    let mut in_set_pieces = false;
    // 需要等级之后先是小附魔属性行/耐久度/未强化，再是大附魔触发说明；
    // 需要等级之前的「·进入战斗后…」等词条说明不是大附魔。
    let mut after_require_level = false;

    for line in desc.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            in_set_pieces = false;
            continue;
        }

        // 物品库说明与装备 desc 相同识别：使用效果行（含马具提示排除）、使用间隔行
        if trimmed.starts_with("使用：") {
            if !is_mount_use_hint(trimmed) && extra.use_effect_text.is_none() {
                extra.use_effect_text = Some(trimmed.to_string());
            }
            in_set_pieces = false;
            continue;
        }
        if USE_INTERVAL_REGEX.is_match(trimmed) {
            if extra.use_interval_text.is_none() {
                extra.use_interval_text = Some(trimmed.to_string());
            }
            in_set_pieces = false;
            continue;
        }

        // 物品库说明第一行形如「装备名\t装备栏精炼 6 / 8」
        if extra.max_strength.is_none() {
            if let Some(caps) = MAX_STRENGTH_REGEX.captures(trimmed) {
                if let Ok(value) = caps[2].parse::<i32>() {
                    extra.max_strength = Some(value);
                }
            }
        }

        if trimmed.starts_with("需要等级") {
            after_require_level = true;
            in_set_pieces = false;
            continue;
        }
        if after_require_level {
            if trimmed.starts_with("能激活套装属性")
                || trimmed.starts_with("套装属性效果")
                || trimmed.starts_with('<')
                || trimmed.starts_with("品质等级")
                || trimmed.starts_with("装备分数")
                || trimmed.starts_with("推荐心法")
                || trimmed.starts_with("外观名称")
                || trimmed.starts_with("获取途径")
            {
                after_require_level = false;
            } else if is_effect_restriction_text(trimmed) {
                if extra.big_enchant_text.is_none() {
                    extra.big_enchant_text = Some(trimmed.to_string());
                }
                continue;
            }
        }

        if let Some(rest) = trimmed.strip_prefix("推荐心法：") {
            extra.recommend_kungfu = Some(rest.trim().to_string());
            in_set_pieces = false;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("外观名称：") {
            extra.appearance_name = Some(rest.trim().to_string());
            in_set_pieces = false;
            continue;
        }

        if extra.set_name.is_none() {
            if let Some(caps) = SET_TITLE_REGEX.captures(trimmed) {
                extra.set_name = Some(caps[1].trim().to_string());
                extra.set_count = Some(format!("{}/{}", &caps[2], &caps[3]));
                extra.set_active = caps[2].parse::<i32>().ok();
                in_set_pieces = true;
                continue;
            }
        } else if in_set_pieces {
            if trimmed.contains(" / ") {
                extra.set_pieces.push(trimmed.to_string());
                continue;
            }
            in_set_pieces = false;
        }
    }

    extra
}

/// 由茗伊 `tabtype` 推导 jx3box 装备类别：6=武器、7=防具、8=饰品
fn item_type_from_tab_type(tab_type: i32) -> &'static str {
    match tab_type {
        6 => "weapon",
        7 => "armor",
        8 => "trinket",
        _ => "",
    }
}

/// 解析 diamond_enchant 的五行石数量，格式如 `[6224,6224,6224]`（3 颗）/ `[]`（0 颗）。
///
/// 数组元素是茗伊内部编码，含义未破解，只取数组长度展示颗数。
fn parse_diamond_count(diamond_enchant: &str) -> i32 {
    let trimmed = diamond_enchant.trim();
    if !trimmed.starts_with('[') {
        return 0;
    }
    let inner = trimmed.trim_start_matches('[').trim_end_matches(']');
    if inner.trim().is_empty() {
        return 0;
    }
    inner.split(',').filter(|s| !s.trim().is_empty()).count() as i32
}

/// desc 富文本节点流：图标 frame（image 节点）与文本节点交错。
#[derive(Debug, Clone)]
enum DescNode {
    /// `<image ... frame=N>` 图标节点
    Image(u32),
    /// `text="..."` 文本节点（font 可缺失，按 0）
    Text(String, u32),
}

/// 按出现顺序提取 desc 的完整节点流（图标 + 文本），供图标-文本关联解析
fn extract_node_stream(desc: &str) -> Vec<DescNode> {
    let unescaped = unescape_desc(desc);
    NODE_STREAM_REGEX
        .captures_iter(&unescaped)
        .filter_map(|caps| {
            // 组1=开标签内 frame；组2=开标签后 frame；组3=text；组4=font
            if let Some(frame) = caps.get(1).or_else(|| caps.get(2)) {
                return frame.as_str().parse::<u32>().ok().map(DescNode::Image);
            }
            let text = caps.get(3)?.as_str().to_string();
            let font = caps.get(4).and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
            Some(DescNode::Text(text, font))
        })
        .collect()
}

/// 单颗镶嵌孔的展示信息
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentGemSocket {
    /// 五行石图标 frame ID（直接作为 jx3box 图标 URL 的 iconId 使用）
    pub icon_frame: u32,
    /// 效果文本（已镶嵌如「外功会心等级提高26」，空孔如「力道提高？」）
    pub text: String,
    /// 是否为空孔（未镶嵌，游戏内文本以「？」结尾）
    pub is_empty: bool,
}

/// 读取 ItemInfo 物品信息映射：(tabtype, tabindex, tabsubindex) -> ItemMeta
fn read_item_names(game_directory: &Path) -> Result<HashMap<(i32, i32, i32), ItemMeta>, String> {
    let db_path = equipment_db_path(game_directory, "bag_stat.v4.db");
    if !db_path.exists() {
        return Ok(HashMap::new());
    }
    let conn = open_readonly(&db_path)?;
    let mut stmt = conn
        .prepare("SELECT tabtype, tabindex, tabsubindex, name, quality, desc FROM ItemInfo")
        .map_err(|e| format!("准备物品名称查询失败: {}", e))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i32>(0)?,
                row.get::<_, i32>(1)?,
                row.get::<_, i32>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i32>(4).unwrap_or(0),
                row.get::<_, String>(5).unwrap_or_default(),
            ))
        })
        .map_err(|e| format!("查询物品名称失败: {}", e))?;

    let mut names = HashMap::new();
    for row in rows.flatten() {
        names.insert(
            (row.0, row.1, row.2),
            ItemMeta {
                name: row.3,
                quality: row.4,
                desc: row.5,
            },
        );
    }
    Ok(names)
}

#[derive(Clone)]
struct OwnerRow {
    owner_key: String,
    role_name: String,
    server_name: String,
    force_id: i32,
    level: i32,
    scores: Vec<i32>,
    worn_suit: i32,
}

fn read_owners(conn: &rusqlite::Connection) -> Result<Vec<OwnerRow>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT ownerkey, ownername, servername, ownerforce, ownerlevel, ownerscore, ownersuitindex
             FROM OwnerInfo",
        )
        .map_err(|e| format!("准备角色查询失败: {}", e))?;

    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i32>(3).unwrap_or(0),
                row.get::<_, i32>(4).unwrap_or(0),
                row.get::<_, String>(5).unwrap_or_default(),
                row.get::<_, Option<i32>>(6).unwrap_or(None),
            ))
        })
        .map_err(|e| format!("查询角色失败: {}", e))?;

    let mut owners = Vec::new();
    for row in rows.flatten() {
        let scores = parse_ownerscore(&row.5);
        let worn_suit = resolve_worn_suit(&scores, row.6);
        owners.push(OwnerRow {
            owner_key: row.0,
            role_name: row.1,
            server_name: row.2,
            force_id: row.3,
            level: row.4,
            scores,
            worn_suit,
        });
    }
    Ok(owners)
}

/// 按「角色名 + 区服」定位装备库中的角色。
///
/// 应用内的角色使用区服全名（如「电信区 梦江南」），茗伊 `OwnerInfo.servername`
/// 只记录短名（「梦江南」），因此比较时统一取区服末段。
fn server_short_name(server_name: &str) -> &str {
    server_name
        .split_whitespace()
        .last()
        .filter(|s| !s.is_empty())
        .unwrap_or(server_name)
}

/// 茗伊存的角色名可能带「·区服」或「@区服」后缀（如「少年白了发·梦江南」「纱蔓华1@隐客」），
/// 而应用内角色名是纯名字，匹配前把后缀剥掉
fn normalize_role_name(role_name: &str) -> &str {
    match role_name.find(['·', '@']) {
        Some(pos) => &role_name[..pos],
        None => role_name,
    }
}

/// 读取单个角色的全部套装装备（按角色名 + 区服定位，与应用内角色一一对应）
pub fn read_role_equipment(
    game_directory: &Path,
    role_name: &str,
    server_name: &str,
) -> Result<RoleEquipmentDetail, String> {
    let db_path = equipment_db_path(game_directory, "equip_stat.v4.db");
    if !db_path.exists() {
        return Err("未找到茗伊装备库，请确认游戏目录与茗伊插件数据是否完整".to_string());
    }
    let names = read_item_names(game_directory)?;
    let conn = open_readonly(&db_path)?;
    let owners = read_owners(&conn)?;

    let owner = owners
        .iter()
        .find(|o| {
            normalize_role_name(&o.role_name) == normalize_role_name(role_name)
                && server_short_name(&o.server_name) == server_short_name(server_name)
        })
        .ok_or_else(|| format!("装备库中没有「{}·{}」的装备记录", role_name, server_short_name(server_name)))?;
    let owner_key = owner.owner_key.clone();
    let owner = owner.clone();

    // 读取该角色 boxtype=0 且装备栏内的全部装备行
    let mut stmt = conn
        .prepare(
            "SELECT suitindex, boxindex, itemid, strength, tabtype, tabindex, tabsubindex, desc, durability, fea_enchant,
                    permanent_enchant, temporary_enchant, diamond_enchant
             FROM EquipItems
             WHERE ownerkey = ?1 AND boxtype = 0 AND boxindex >= 0 AND boxindex <= ?2
             ORDER BY suitindex, boxindex",
        )
        .map_err(|e| format!("准备装备查询失败: {}", e))?;

    struct EquipRow {
        suit_index: i32,
        slot_index: i32,
        item_id: i64,
        strength: i32,
        tab_type: i32,
        tab_index: i32,
        tab_sub_index: i32,
        desc: String,
        durability: i32,
        fea_enchant: i32,
        permanent_enchant: i32,
        temporary_enchant: i32,
        diamond_enchant: String,
    }

    let rows = stmt
        .query_map(rusqlite::params![owner_key, MAX_EQUIP_SLOT], |row| {
            Ok(EquipRow {
                suit_index: row.get::<_, i32>(0).unwrap_or(0),
                slot_index: row.get::<_, i32>(1).unwrap_or(0),
                item_id: row.get::<_, i64>(2).unwrap_or(0),
                strength: row.get::<_, i32>(3).unwrap_or(0),
                tab_type: row.get::<_, i32>(4).unwrap_or(0),
                tab_index: row.get::<_, i32>(5).unwrap_or(0),
                tab_sub_index: row.get::<_, i32>(6).unwrap_or(0),
                desc: row.get::<_, String>(7).unwrap_or_default(),
                durability: row.get::<_, i32>(8).unwrap_or(0),
                fea_enchant: row.get::<_, i32>(9).unwrap_or(0),
                permanent_enchant: row.get::<_, i32>(10).unwrap_or(0),
                temporary_enchant: row.get::<_, i32>(11).unwrap_or(0),
                diamond_enchant: row.get::<_, String>(12).unwrap_or_default(),
            })
        })
        .map_err(|e| format!("查询装备失败: {}", e))?;

    let mut by_suit: Vec<Vec<EquipmentItem>> = vec![Vec::new(); 4];
    for row in rows.flatten() {
        if row.item_id <= 0 {
            continue;
        }
        if !(1..=4).contains(&row.suit_index) {
            continue;
        }
        let parsed = parse_equipment_desc(&row.desc);
        let total_score = parsed.base_score + parsed.refine_bonus + parsed.gem_bonus;
        let meta = names
            .get(&(row.tab_type, row.tab_index, row.tab_sub_index))
            .cloned()
            .unwrap_or_default();
        // ItemInfo.desc 才有套装名/件数/部件列表与推荐心法、外观名称
        let extra = parse_item_info_desc(&meta.desc);

        by_suit[(row.suit_index - 1) as usize].push(EquipmentItem {
            slot_index: row.slot_index,
            slot_name: SLOT_NAMES
                .get(row.slot_index as usize)
                .copied()
                .unwrap_or("")
                .to_string(),
            item_id: row.item_id,
            name: meta.name,
            jx3_id: row.tab_index,
            item_type: item_type_from_tab_type(row.tab_type).to_string(),
            star: meta.quality,
            quality_level: parsed.quality_level,
            strength: row.strength,
            base_score: parsed.base_score,
            refine_bonus: parsed.refine_bonus,
            gem_bonus: parsed.gem_bonus,
            total_score,
            attributes: parsed.attributes.clone(),
            gems: parsed.gems.clone(),
            gem_sockets: parsed.gem_sockets.clone(),
            stone_icon_frame: parsed.stone_icon_frame,
            durability: row.durability,
            fea_enchant: row.fea_enchant,
            fea_enchant_lines: parsed.fea_enchant_lines,
            require_level: parsed.require_level,
            temporary_enchant_text: parsed.temporary_enchant_text,
            temporary_enchant_item_id: row.temporary_enchant,
            permanent_enchant_text: parsed.permanent_enchant_text,
            permanent_enchant_item_id: row.permanent_enchant,
            use_effect_text: parsed.use_effect_text.or(extra.use_effect_text),
            use_interval_text: parsed.use_interval_text.or(extra.use_interval_text),
            // 大附魔对应 temporary_enchant_item_id；自身说明缺行时回退物品库说明，
            // 没有大附魔 ID 的装备（自带词条）不借用物品库里的触发说明。
            big_enchant_text: parsed.big_enchant_text.or_else(|| {
                if row.temporary_enchant != 0 {
                    extra.big_enchant_text
                } else {
                    None
                }
            }),
            not_strengthened: parsed.not_strengthened,
            diamond_count: parse_diamond_count(&row.diamond_enchant),
            set_name: extra.set_name,
            set_count: extra.set_count,
            set_active: extra.set_active,
            set_pieces: extra.set_pieces,
            set_effects: parsed.set_effects.clone(),
            // ItemInfo.desc 的信息更全，缺失时回退到装备行 desc 里的同名条目
            recommend_kungfu: extra.recommend_kungfu.or(parsed.recommend_kungfu),
            appearance_name: extra.appearance_name.or(parsed.appearance_name),
            source_entries: parsed.source_entries,
            // 自身说明缺「装备栏精炼 N / M」时从物品库说明取上限，仍取不到才回退 6
            max_strength: parsed
                .max_strength
                .or(extra.max_strength)
                .unwrap_or(6),
            special_text: parsed.special_text.clone(),
        });
    }

    let mut suits = Vec::new();
    for (index, mut items) in by_suit.into_iter().enumerate() {
        items.sort_by_key(|item| item.slot_index);
        let computed_score: i32 = items.iter().map(|item| item.total_score).sum();
        let attributes = merge_attributes(
            items
                .iter()
                .flat_map(|item| item.attributes.iter().cloned())
                .collect::<Vec<_>>()
                .into_iter(),
        );
        suits.push(EquipmentSuit {
            suit_index: (index + 1) as i32,
            authoritative_score: owner.scores.get(index).copied().unwrap_or(0),
            computed_score,
            items,
            attributes,
        });
    }

    Ok(RoleEquipmentDetail {
        force_name: kungfu_data::get_force_name(owner.force_id),
        owner_key: owner.owner_key,
        role_name: owner.role_name,
        server_name: owner.server_name,
        force_id: owner.force_id,
        level: owner.level,
        scores: owner.scores,
        worn_suit: owner.worn_suit,
        suits,
    })
}

/// 读取指定角色的装备详情（角色名 + 区服来自应用内角色记录）
#[tauri::command]
pub fn get_role_equipment(
    game_directory: String,
    role_name: String,
    server_name: String,
) -> Result<RoleEquipmentDetail, String> {
    if game_directory.trim().is_empty() {
        return Err("请先在配置中设置游戏目录".to_string());
    }
    // 配置里保存的是 SeasunGame 根目录，茗伊数据在实际运行时目录下，先做一次归一化
    let runtime_directory = crate::game_directory::resolve_game_runtime_directory(&game_directory);
    read_role_equipment(Path::new(&runtime_directory), &role_name, &server_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析稀疏套装分() {
        assert_eq!(
            parse_ownerscore("{[2]=20914}"),
            vec![0, 20914, 0, 0]
        );
        assert_eq!(parse_ownerscore("{733990}"), vec![733990, 0, 0, 0]);
        assert_eq!(
            parse_ownerscore("{21065,[3]=520351,[7]=4608}"),
            vec![21065, 0, 520351, 0]
        );
        assert_eq!(
            parse_ownerscore("{0,0,0,20903,[7]=4608}"),
            vec![0, 0, 0, 20903]
        );
        assert_eq!(parse_ownerscore("{151}"), vec![151, 0, 0, 0]);
        assert_eq!(parse_ownerscore(""), vec![0, 0, 0, 0]);
    }

    #[test]
    fn 推导当前穿戴套装() {
        assert_eq!(resolve_worn_suit(&[0, 20914, 0, 0], Some(2)), 2);
        assert_eq!(resolve_worn_suit(&[0, 20914, 0, 0], None), 2);
        assert_eq!(resolve_worn_suit(&[520999, 0, 9336, 0], None), 1);
        assert_eq!(resolve_worn_suit(&[0, 0, 0, 0], None), 0);
    }

    #[test]
    fn 反斜杠换行还原为真实换行() {
        assert_eq!(unescape_desc("上衣\\\n"), "上衣\n");
        assert_eq!(unescape_desc("套装属性效果\\\t"), "套装属性效果\t");
        assert_eq!(unescape_desc("普通文本"), "普通文本");
    }

    #[test]
    fn 角色名剥离区服后缀匹配() {
        // 茗伊存名可能带「·区服」或「@区服」后缀，应用内是纯名字
        assert_eq!(normalize_role_name("少年白了发·梦江南"), "少年白了发");
        assert_eq!(normalize_role_name("纱蔓华1@隐客"), "纱蔓华1");
        assert_eq!(normalize_role_name("小如旧"), "小如旧");
        assert_eq!(normalize_role_name(""), "");
        // 应用内名字带后缀、库内是纯名，同样能匹配
        assert_eq!(normalize_role_name("坨坨·梦江南"), "坨坨");
    }

    #[test]
    fn 解析装备分数与加成() {
        let desc = r#"<Text>text="体质提高579" font=106 </Text><text>text="(+43)" font=192</text><Text>text="品质等级1110" font=106 </Text><Text>text=" (+83)" </Text><Text>text="装备分数1998" font=106 </Text><Text>text=" (+150+189)" font=192</Text>"#;
        let parsed = parse_equipment_desc(desc);
        assert_eq!(parsed.base_score, 1998);
        assert_eq!(parsed.refine_bonus, 150);
        assert_eq!(parsed.gem_bonus, 189);
        assert_eq!(parsed.quality_level, Some(1110));
        assert_eq!(
            parsed.attributes,
            vec![EquipmentAttribute {
                name: "体质".to_string(),
                base: 579,
                bonus: 43,
                color: "white".to_string(),
            }]
        );
    }

    #[test]
    fn 套装效果不计入装备属性() {
        let desc = r#"<Text>text="体质提高405" font=106 </Text><text>text="(+22)" font=192</text><Text>text="需要等级50" </Text><Text>text="能激活套装属性的内功：唐门内功" </Text><Text>text="套装属性效果\\\t" </Text><text>text="[2]" </Text><Text>text="全会心等级提高381" </Text><Text>text="，" </Text><Text>text="装备分数1399" </Text><text>text=" (+77+146)" </Text>"#;
        let parsed = parse_equipment_desc(desc);
        assert_eq!(parsed.attributes.len(), 1);
        assert_eq!(parsed.attributes[0].name, "体质");
        assert_eq!(parsed.base_score, 1399);
        assert_eq!(parsed.refine_bonus, 77);
        assert_eq!(parsed.gem_bonus, 146);
    }

    #[test]
    fn 解析熔嵌孔属性() {
        let desc = r#"<Text>text="熔嵌孔：外功会心等级提高26" </Text><Text>text="熔嵌孔：元气提高26" </Text>"#;
        let parsed = parse_equipment_desc(desc);
        assert_eq!(parsed.gems.len(), 2);
        assert_eq!(parsed.gems[0].name, "外功会心等级");
        assert_eq!(parsed.gems[0].base, 26);
        assert_eq!(parsed.gems[1].name, "元气");
    }

    #[test]
    fn 解析镶嵌孔图标与空孔() {
        // 武器 3 孔：前两孔已镶嵌（frame 7529 + 数值），第三孔空孔（文本带「？」）
        let desc = r#"<image>w=24 h=24 path="fromiconid" frame=7529</image><text>text="熔嵌孔：外功会心效果等级提高26" font=105 </text><text>text="\\\n"</text><image>w=24 h=24 path="fromiconid" frame=7529</image><text>text="熔嵌孔：外功会心等级提高26" font=105 </text><text>text="\\\n"</text><image>w=24 h=24 path="fromiconid" frame=7529</image><text>text="熔嵌孔：力道提高？" font=105 </text>"#;
        let parsed = parse_equipment_desc(desc);
        assert_eq!(parsed.gem_sockets.len(), 3);
        assert_eq!(parsed.gem_sockets[0].icon_frame, 7529);
        assert!(!parsed.gem_sockets[0].is_empty);
        assert_eq!(parsed.gem_sockets[0].text, "外功会心效果等级提高26");
        assert_eq!(parsed.gem_sockets[2].icon_frame, 7529);
        assert!(parsed.gem_sockets[2].is_empty);
        assert_eq!(parsed.gem_sockets[2].text, "力道提高？");
        // 已镶嵌的孔仍进入 gems 属性列表，空孔不进入
        assert_eq!(parsed.gems.len(), 2);
    }

    #[test]
    fn 解析五彩石图标frame() {
        let desc = r#"<Text>text="熔嵌孔：外功会心等级提高26" font=105 </Text><image>w=24 h=24 path="fromiconid" frame=2341</image><text>text="外功会心等级提高52" font=105 </Text>"#;
        let parsed = parse_equipment_desc(desc);
        assert_eq!(parsed.stone_icon_frame, 2341);
        assert_eq!(parsed.fea_enchant_lines.len(), 1);
    }

    #[test]
    fn 解析未强化状态行() {
        // 大附魔区之后跟着 frame=42 的「未强化(限时)」灰色状态行
        let desc = r#"<Text>text="体质提高579" </Text><Text>text="需要等级50" </Text><Text>text="耐久度：2221/2221" </Text><Text>text="内功攻击提高849" </Text><image> w=24 h=24 path="ui/Image/UICommon/FEPanel.UITex" frame=42</image><text>text="未强化(限时)\\\n" font=161</text>"#;
        let parsed = parse_equipment_desc(desc);
        assert!(parsed.not_strengthened);
        assert_eq!(parsed.permanent_enchant_text.as_deref(), Some("内功攻击提高849"));
    }

    #[test]
    fn 已强化装备无未强化标记() {
        let desc = r#"<Text>text="体质提高579" </Text><Text>text="需要等级50" </Text><Text>text="耐久度：2221/2221" </Text><Text>text="品质等级1110" </Text>"#;
        let parsed = parse_equipment_desc(desc);
        assert!(!parsed.not_strengthened);
    }

    #[test]
    fn 解析五彩石效果行不混入普通属性() {
        // 熔嵌孔之后：五彩石首段无缩进 + 后两段带前导空格，随后才是需要等级
        let desc = r#"<Text>text="熔嵌孔：外功会心等级提高26" </Text><Text>text="外功会心等级提高52" </Text><Text>text="      外功攻击提高104" </Text><Text>text="      外功会心效果等级提高208" </Text><Text>text="需要等级50" </Text>"#;
        let parsed = parse_equipment_desc(desc);
        assert_eq!(
            parsed.fea_enchant_lines,
            vec![
                "外功会心等级提高52".to_string(),
                "外功攻击提高104".to_string(),
                "外功会心效果等级提高208".to_string(),
            ]
        );
        // 五彩石效果不能混进普通属性
        assert!(parsed.attributes.is_empty());
    }

    #[test]
    fn 解析临时附魔与大附魔文本() {
        // 临时附魔：需要等级之后的属性行；大附魔：耐久度之后、未强化之前的属性行
        let desc = r#"<Text>text="体质提高579" </Text><Text>text="需要等级50" </Text><Text>text="外功攻击提高39" </Text><Text>text="耐久度：2221/2221" </Text><Text>text="内功攻击提高849" </Text><Text>text="未强化(限时)" </Text><Text>text="品质等级1110" </Text>"#;
        let parsed = parse_equipment_desc(desc);
        assert_eq!(parsed.temporary_enchant_text.as_deref(), Some("外功攻击提高39"));
        assert_eq!(parsed.permanent_enchant_text.as_deref(), Some("内功攻击提高849"));
        assert_eq!(parsed.durability, Some(2221));
        // 附魔文本不能混进普通属性
        assert_eq!(parsed.attributes.len(), 1);
        assert_eq!(parsed.attributes[0].name, "体质");
    }

    #[test]
    fn 解析获取途径与精炼上限() {
        let desc = r#"<Text>text="装备栏精炼 5 / 8" </Text><Text>text="体质提高579" </Text><Text>text="需要等级50" </Text><Text>text="耐久度：2777/2777" </Text><Text>text="获取途径:" </Text><Text>text="商店" </Text><Text>text="装备物资(侠行·兑换牌)" </Text><Text>text="秘境掉落" </Text><Text>text="<按住Shift键固定Tips，点击途径快速获取>" </Text><Text>text="品质等级1110" </Text>"#;
        let parsed = parse_equipment_desc(desc);
        assert_eq!(parsed.max_strength, Some(8));
        assert_eq!(
            parsed.source_entries,
            vec!["商店".to_string(), "装备物资(侠行·兑换牌)".to_string(), "秘境掉落".to_string()]
        );
        // 提示节点与品质行不算获取途径
        assert!(!parsed
            .source_entries
            .iter()
            .any(|entry| entry.contains("Shift") || entry.contains("1110")));
    }

    #[test]
    fn 解析需要等级与红字说明() {
        let desc = r#"<Text>text="体质提高521" </Text><Text>text="(+39)" </Text><Text>text="需要等级50" </Text><Text>text="若自身当前气血值不低于最大气血值的75%，则破防等级提高81点；气血低于该比例时效果消失。名剑大会中无法生效。" </Text><Text>text="品质等级1110" </Text><Text>text=" (+83)" </Text><Text>text="装备分数1798" </Text><Text>text=" (+135+175)" </Text>"#;
        let parsed = parse_equipment_desc(desc);
        assert_eq!(parsed.require_level, Some(50));
        assert_eq!(
            parsed.special_text.as_deref(),
            Some("若自身当前气血值不低于最大气血值的75%，则破防等级提高81点；气血低于该比例时效果消失。名剑大会中无法生效。")
        );
        // 红字说明不能被当成装备属性
        assert_eq!(parsed.attributes.len(), 1);
        assert_eq!(parsed.attributes[0].name, "体质");
        assert_eq!(parsed.base_score, 1798);
    }

    #[test]
    fn 解析套装效果档位() {
        let desc = r#"<Text>text="体质提高405" </Text><Text>text="(+22)" </Text><Text>text="需要等级50" </Text><Text>text="能激活套装属性的内功：唐门内功" </Text><Text>text="[2]" </Text><Text>text="全会心等级提高381" </Text><Text>text="，" </Text><Text>text="全会心效果等级提高140" </Text><Text>text="[4]" </Text><Text>text="“暗藏杀机”伤害提高10%" </Text><Text>text="[2]" </Text><Text>text="属性效果双端一致" </Text><Text>text="装备分数1399" </Text><Text>text=" (+77+146)" </Text>"#;
        let parsed = parse_equipment_desc(desc);
        assert_eq!(
            parsed.set_effects,
            vec![
                EquipmentSetEffect {
                    tier: 2,
                    text: "全会心等级提高381，全会心效果等级提高140".to_string(),
                },
                EquipmentSetEffect {
                    tier: 4,
                    text: "“暗藏杀机”伤害提高10%".to_string(),
                },
            ]
        );
        // 套装效果不能污染装备属性
        assert_eq!(parsed.attributes.len(), 1);
        assert_eq!(parsed.base_score, 1399);
    }

    #[test]
    fn 解析_item_info套装与说明() {
        let desc = "秘境挑战\n不可交易\n上衣\n体质提高579(+43)\n需要等级50\n未强化\n自身受到的疗伤成效降低10%，基础攻击提高81点。名剑大会中无法生效。\n能激活套装属性的内功：唐门内功\n元元·掠隐(4/5)\n苍黎·敛星护腕 / 元元·掠隐护腕\n苍黎·敛星衣 / 元元·掠隐衣\n套装属性效果\t\n[2]全会心等级提高381，全会心效果等级提高140\n品质等级1110 (+83)\n装备分数1998 (+150+189)\n推荐心法：唐门(天罗诡道)\n外观名称：苍黎镝影·一·衣(已收集)\n外观：该装备只能被“唐门”门派收集";
        let extra = parse_item_info_desc(desc);
        assert_eq!(extra.set_name.as_deref(), Some("元元·掠隐"));
        assert_eq!(extra.set_count.as_deref(), Some("4/5"));
        assert_eq!(
            extra.set_pieces,
            vec![
                "苍黎·敛星护腕 / 元元·掠隐护腕".to_string(),
                "苍黎·敛星衣 / 元元·掠隐衣".to_string(),
            ]
        );
        assert_eq!(extra.recommend_kungfu.as_deref(), Some("唐门(天罗诡道)"));
        assert_eq!(
            extra.appearance_name.as_deref(),
            Some("苍黎镝影·一·衣(已收集)")
        );
    }

    #[test]
    fn 解析特效腰坠使用效果与使用间隔() {
        let effect = "使用：大幅提升自身全破防等级，持续15秒。名剑大会中无法生效。";
        let desc = r#"<Text>text="体质提高340" font=106</Text><Text>text="需要等级50" font=106</Text><image>w=24 h=24 path="ui/Image/UICommon/FEPanel.UITex" frame=41</image><text>text="体质提高90" font=113</text><text>text="<Shift+鼠标右键打开装备操作菜单>" font=105</text><text>text="使用：大幅提升自身全破防等级，持续15秒。名剑大会中无法生效。" font=105</text><text>text="使用间隔3分钟" font=106</text>"#;
        let parsed = parse_equipment_desc(desc);
        // 「使用：」行归入特效说明，不能当作大附魔或红字说明
        assert_eq!(parsed.use_effect_text.as_deref(), Some(effect));
        assert_eq!(parsed.use_interval_text.as_deref(), Some("使用间隔3分钟"));
        assert!(parsed.big_enchant_text.is_none());
        assert!(parsed.special_text.is_none());
        // 需要等级之后的属性行仍按原位置解析为小附魔
        assert_eq!(parsed.temporary_enchant_text.as_deref(), Some("体质提高90"));
        assert_eq!(parsed.attributes.len(), 1);
        assert_eq!(parsed.attributes[0].name, "体质");
        // 该腰坠的自身说明没有精炼行，上限只在物品库说明中
        assert!(parsed.max_strength.is_none());

        let item_info = "斫崖转石\t装备栏精炼 6 / 8\n秘境挑战\n腰坠\n体质提高340(+26)\n需要等级50\n体质提高90\n使用：大幅提升自身全破防等级，持续15秒。名剑大会中无法生效。\n\n品质等级1170 (+88)\n推荐心法：天策(傲血战意)\n使用间隔3分钟\n\n";
        let extra = parse_item_info_desc(item_info);
        assert_eq!(extra.max_strength, Some(8));
        assert_eq!(extra.use_effect_text.as_deref(), Some(effect));
        assert_eq!(extra.use_interval_text.as_deref(), Some("使用间隔3分钟"));
        assert!(extra.big_enchant_text.is_none());
    }

    #[test]
    fn 解析腰带大附魔与小附魔共存() {
        let big = "释放伤害招式命中目标有20%几率使自身伤害获得不稳定的增益：有30%几率使最终伤害提高1%，有70%几率使最终伤害提高5%，持续8秒。该效果每30秒最多触发一次。名剑大会中无法生效。";
        let desc = r#"<Text>text="体质提高405" font=106</Text><Text>text="需要等级50" font=106</Text><image>w=24 h=24 path="ui/Image/UICommon/FEPanel.UITex" frame=41</image><text>text="无双等级提高12" font=113</text><image>w=24 h=24 path="ui/Image/UICommon/FEPanel.UITex" frame=44</image><Text>text="释放伤害招式命中目标有20%几率使自身伤害获得不稳定的增益：有30%几率使最终伤害提高1%，有70%几率使最终伤害提高5%，持续8秒。该效果每30秒最多触发一次。名剑大会中无法生效。" font=113</Text><text>text="能激活套装属性的内功：唐门内功" font=100</text>"#;
        let parsed = parse_equipment_desc(desc);
        // 小附魔保持原解析位置；橙色触发说明单独保存，不再混入 special_text
        assert_eq!(parsed.temporary_enchant_text.as_deref(), Some("无双等级提高12"));
        assert_eq!(parsed.big_enchant_text.as_deref(), Some(big));
        assert!(parsed.special_text.is_none());
        assert!(parsed.use_effect_text.is_none());
        assert!(parsed.use_interval_text.is_none());
        // 大附魔长说明不能被当成装备属性
        assert_eq!(parsed.attributes.len(), 1);
        assert_eq!(parsed.attributes[0].name, "体质");

        // 物品库说明用纯文本，需要等级之后紧跟小附魔属性行，再是触发说明
        let item_info = format!(
            "苍黎·缄影腰带\t装备栏精炼 6 / 6\n秘境挑战\n不可交易\n腰带\n体质提高405(+30)\n需要等级50\n无双等级提高12\n{}\n\n能激活套装属性的内功：唐门内功\n元元·掠隐(4/5)\n品质等级1110 (+83)\n装备分数1399 (+105+169)\n",
            big
        );
        let extra = parse_item_info_desc(&item_info);
        assert_eq!(extra.big_enchant_text.as_deref(), Some(big));
        assert_eq!(extra.max_strength, Some(6));
        assert!(extra.use_effect_text.is_none());
    }

    #[test]
    fn 精炼上限在物品库说明中时回退() {
        // 自身装备说明没有「装备栏精炼」行
        let own = parse_equipment_desc(r#"<Text>text="体质提高340" font=106</Text><Text>text="需要等级50" font=106</Text>"#);
        assert!(own.max_strength.is_none());
        let item_info = parse_item_info_desc("斫崖转石\t装备栏精炼 6 / 8\n腰坠\n体质提高340(+26)\n需要等级50\n");
        assert_eq!(item_info.max_strength, Some(8));
        assert_eq!(own.max_strength.or(item_info.max_strength).unwrap_or(6), 8);

        // 自身说明有精炼行时优先自身，不被物品库说明覆盖
        let own_with_refine = parse_equipment_desc(r#"<Text>text="装备栏精炼 4 / 6" font=192</Text><Text>text="体质提高340" font=106</Text>"#);
        assert_eq!(own_with_refine.max_strength.or(item_info.max_strength), Some(6));

        // 两处都取不到时才回退 6
        let item_info_without = parse_item_info_desc("普通装备\t品质等级1110\n");
        assert!(item_info_without.max_strength.is_none());
        assert_eq!(own.max_strength.or(item_info_without.max_strength).unwrap_or(6), 6);
    }

    #[test]
    fn 马具使用提示不算特效说明() {
        let desc = r#"<Text>text="需要等级50" font=106</Text><Text>text="使用：右键点击装备该马具" font=105</Text><Text>text="品质等级1110" font=163</Text>"#;
        let parsed = parse_equipment_desc(desc);
        assert!(parsed.use_effect_text.is_none());
        assert!(parsed.use_interval_text.is_none());
        assert!(parsed.big_enchant_text.is_none());
        assert!(parsed.special_text.is_none());

        let extra = parse_item_info_desc("厚皮鞍饰\t装备栏精炼 6 / 6\n马具\n使用：右键点击装备该马具\n");
        assert!(extra.use_effect_text.is_none());
        assert!(extra.use_interval_text.is_none());
        assert!(extra.big_enchant_text.is_none());
        assert_eq!(extra.max_strength, Some(6));
    }

    #[test]
    fn 普通装备不带特效与附魔说明() {
        let red = "若自身当前气血值不低于最大气血值的75%，则破防等级提高81点；气血低于该比例时效果消失。名剑大会中无法生效。";
        let desc = r#"<Text>text="体质提高521" font=106</Text><Text>text="(+39)" font=192</Text><Text>text="需要等级50" font=106</Text><Text>text="若自身当前气血值不低于最大气血值的75%，则破防等级提高81点；气血低于该比例时效果消失。名剑大会中无法生效。"</Text><Text>text="品质等级1110" font=163</Text>"#;
        let parsed = parse_equipment_desc(desc);
        assert!(parsed.use_effect_text.is_none());
        assert!(parsed.use_interval_text.is_none());
        assert!(parsed.big_enchant_text.is_none());
        assert!(parsed.temporary_enchant_text.is_none());
        // 普通装备的原有红字说明行为保持不变
        assert_eq!(parsed.special_text.as_deref(), Some(red));
        assert_eq!(parsed.attributes.len(), 1);

        let extra = parse_item_info_desc("普通装备\t装备栏精炼 6 / 6\n戒指\n体质提高11364(+852)\n需要等级130\n品质等级41400 (+3105)\n");
        assert!(extra.use_effect_text.is_none());
        assert!(extra.use_interval_text.is_none());
        assert!(extra.big_enchant_text.is_none());
        assert_eq!(extra.max_strength, Some(6));
    }

    #[test]
    fn 轻剑槽位不再命名为副手() {
        assert_eq!(SLOT_NAMES[1], "轻剑");
        assert!(
            !SLOT_NAMES.contains(&"副手"),
            "槽位名称不应再出现「副手」，boxindex 1 是藏剑的轻剑"
        );
    }

    #[test]
    fn 属性同名累加并按总量降序() {
        let attrs = vec![
            EquipmentAttribute {
                name: "体质".to_string(),
                base: 100,
                bonus: 10,
                color: "white".to_string(),
            },
            EquipmentAttribute {
                name: "无双等级".to_string(),
                base: 300,
                bonus: 0,
                color: "green".to_string(),
            },
            EquipmentAttribute {
                name: "体质".to_string(),
                base: 200,
                bonus: 20,
                color: "white".to_string(),
            },
        ];
        let merged = merge_attributes(attrs.into_iter());
        assert_eq!(merged.len(), 2);
        // 体质合计 330 > 无双等级 300，故排在前面
        assert_eq!(merged[0].name, "体质");
        assert_eq!(merged[0].base, 300);
        assert_eq!(merged[0].bonus, 30);
        assert_eq!(merged[1].name, "无双等级");
        assert_eq!(merged[1].base, 300);
    }

    #[test]
    fn 槽位名称覆盖装备栏() {
        assert_eq!(SLOT_NAMES.len(), 13);
        assert_eq!(SLOT_NAMES[0], "武器");
        assert_eq!(SLOT_NAMES[3], "上衣");
        assert_eq!(SLOT_NAMES[12], "护腕");
    }

    /// 真实数据回归（需本机已安装游戏与茗伊插件，默认忽略）
    /// 运行：cargo test --release mingyi::equipment_library::tests::真实装备库回归 -- --ignored --nocapture
    #[test]
    #[ignore]
    fn 真实装备库回归() {
        let game_directory = std::path::Path::new(r"E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd");
        if !game_directory.exists() {
            return;
        }
        let summaries = {
            let db_path = equipment_db_path(game_directory, "equip_stat.v4.db");
            let conn = open_readonly(&db_path).expect("打开装备库失败");
            read_owners(&conn).expect("读取角色失败")
        };
        assert!(!summaries.is_empty(), "装备库角色列表为空");

        let mut checked = 0;
        for summary in &summaries {
            let detail = read_role_equipment(game_directory, &summary.role_name, &summary.server_name)
                .expect("读取角色装备失败");
            for suit in &detail.suits {
                // 该套在装备库里没有装备行（插件未落盘），无法复算，仅记录
                if suit.items.is_empty() {
                    if suit.authoritative_score > 0 {
                        println!(
                            "{} suit{} 权威={} 但装备库无该套装备行",
                            detail.role_name, suit.suit_index, suit.authoritative_score
                        );
                    }
                    continue;
                }
                if suit.authoritative_score == 0 && suit.computed_score == 0 {
                    continue;
                }
                // 复算值与权威值应基本一致（高等级号可能因未落盘的强化产生少量差额）
                let diff = (suit.computed_score - suit.authoritative_score).abs();
                println!(
                    "{} suit{} 权威={} 复算={} 差额={} 件数={}",
                    detail.role_name,
                    suit.suit_index,
                    suit.authoritative_score,
                    suit.computed_score,
                    diff,
                    suit.items.len()
                );
                assert!(
                    diff <= 3000,
                    "{} suit{} 复算差额过大: {}",
                    detail.role_name,
                    suit.suit_index,
                    diff
                );
                checked += 1;
            }
            // 当前穿戴套装必须能解析出装备名称
            if let Some(worn) = detail
                .suits
                .iter()
                .find(|suit| suit.suit_index == detail.worn_suit)
            {
                let unnamed = worn.items.iter().filter(|item| item.name.is_empty()).count();
                assert_eq!(unnamed, 0, "{} 当前穿戴存在未解析名称的装备", detail.role_name);
            }
        }
        assert!(checked > 0, "未校验到任何套装");
        println!("共校验 {} 个套装", checked);
    }

    /// 配置里保存的是 SeasunGame 根目录，命令层必须先归一化到运行时目录才能找到装备库。
    /// 运行：cargo test --release mingyi::equipment_library::tests::配置根目录可定位装备库 -- --ignored --nocapture
    #[test]
    #[ignore]
    fn 配置根目录可定位装备库() {
        let seasun_root = r"E:\Game\SeasunGame";
        if !std::path::Path::new(seasun_root).exists() {
            return;
        }
        let runtime_directory =
            crate::game_directory::resolve_game_runtime_directory(seasun_root);
        assert!(
            runtime_directory.ends_with(r"Game\JX3\bin\zhcn_hd"),
            "归一化结果不符合预期: {}",
            runtime_directory
        );
        assert!(
            equipment_db_path(std::path::Path::new(&runtime_directory), "equip_stat.v4.db").exists(),
            "归一化后仍未找到装备库: {}",
            runtime_directory
        );
        let detail = read_role_equipment(
            std::path::Path::new(&runtime_directory),
            "小如旧",
            "电信区 梦江南",
        )
        .expect("按配置根目录定位角色装备失败");
        assert_eq!(detail.role_name, "小如旧");
        assert_eq!(detail.worn_suit, 2);
        println!(
            "配置根目录定位成功: {} 当前穿戴第 {} 套，权威装分 {}",
            detail.role_name,
            detail.worn_suit,
            detail.scores.get((detail.worn_suit - 1) as usize).copied().unwrap_or(0)
        );
    }
}
