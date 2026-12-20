/**
 * 茗伊装备库展示层共享常量与纯函数。
 *
 * 角色详情页内「配装方案」与原有装备弹窗共用这里的部位顺序、套装文案与图标地址拼接逻辑，
 * 避免两个入口对同一份快照数据产生不同的解释。
 */
import type { EquipmentItem } from '../services/equipmentLibrary';

/** 游戏内富文本图标 frame 拼 jx3box 图标地址。 */
export const frameIconUrl = (frame: number): string => `https://icon.jx3box.com/icon/${frame}.png`;

/**
 * 装备栏槽位顺序与配装器一致：帽子 → 上衣 → 腰带 → 护腕 → 下装 → 鞋子
 * → 项链 → 腰坠 → 戒指1 → 戒指2 → 暗器 → 武器。
 * 轻剑（boxindex 1）是藏剑的第二把武器，放在武器之后，其它门派不占位。
 */
export const SLOT_ORDER: ReadonlyArray<{ index: number; label: string }> = [
  { index: 4, label: '帽子' },
  { index: 3, label: '上衣' },
  { index: 8, label: '腰带' },
  { index: 12, label: '护腕' },
  { index: 10, label: '下装' },
  { index: 11, label: '鞋子' },
  { index: 5, label: '项链' },
  { index: 9, label: '腰坠' },
  { index: 6, label: '戒指1' },
  { index: 7, label: '戒指2' },
  { index: 2, label: '暗器' },
  { index: 0, label: '武器' },
  // boxindex 1 是藏剑的第二把武器「轻剑」，其它门派该槽为空，不在装备栏占位
  { index: 1, label: '轻剑' },
];

/** 套装展示名（与游戏内配装器一致的「第 N 套」写法）。 */
export const SUIT_LABELS: Record<number, string> = {
  1: '第 1 套',
  2: '第 2 套',
  3: '第 3 套',
  4: '第 4 套',
};

/** 藏剑（forceId=8）的轻剑槽位为 1；配装页已装备计数上限 13，其余心法 12。 */
export const CHANGJIAN_FORCE_ID = 8;
export const LIGHT_SWORD_SLOT = 1;
export const NORMAL_SLOT_COUNT = 12;
export const CHANGJIAN_SLOT_COUNT = 13;

/** 取某个槽位的展示名；未收录的槽位回退到「物品」。 */
export const getSlotLabel = (index: number): string => {
  return SLOT_ORDER.find((slot) => slot.index === index)?.label ?? '物品';
};

/** 是否为装备栏中的有效部位（仅这些部位在配装方案列表中逐行展示）。 */
export const isEquipmentSlot = (index: number): boolean => {
  return SLOT_ORDER.some((slot) => slot.index === index);
};

/** 心法默认可穿戴部位总数：藏剑双武器为 13，其余为 12。 */
export const getSlotCountForForce = (forceId?: number | null): number => {
  return forceId === CHANGJIAN_FORCE_ID ? CHANGJIAN_SLOT_COUNT : NORMAL_SLOT_COUNT;
};

/** 千分位整数格式（与旧装备弹窗一致，用于属性、装分、耐久等数值）。 */
export const formatEquipmentNumber = (value: number): string => {
  if (typeof value !== 'number' || !Number.isFinite(value)) return '0';
  return value.toLocaleString('zh-CN');
};

/* -------------------------------------------------------------------------- */
/* 装备说明文本：特效识别、大 / 小附魔归属与属性短词提取                          */
/* -------------------------------------------------------------------------- */

/** 马具的使用提示行，不是特效装备的主动效果。 */
export const isMountUseHintText = (text?: string | null): boolean =>
  (text ?? '').trim().startsWith('使用：右键点击装备该马具');

/** 以「使用：」开头且不是马具提示的主动效果原文。 */
export const isActiveUseEffectText = (text?: string | null): boolean => {
  const trimmed = (text ?? '').trim();
  return trimmed.startsWith('使用：') && !isMountUseHintText(trimmed);
};

/**
 * 是否拥有可主动使用的特效：
 * - 新数据优先看 hasUseEffect / useEffectText；
 * - 旧数据（没有 hasUseEffect 字段）回退判断 specialText 是否为「使用：」效果行。
 */
export const hasActiveUseEffect = (
  item: Partial<Pick<EquipmentItem, 'hasUseEffect' | 'useEffectText' | 'specialText'>>,
): boolean => {
  if (item.hasUseEffect === false) return false;
  if (item.hasUseEffect === true) return true;
  if ((item.useEffectText ?? '').trim().length > 0) return true;
  return isActiveUseEffectText(item.specialText);
};

/** 特效效果的完整原文；没有则返回 null。 */
export const getUseEffectRawText = (
  item: Partial<Pick<EquipmentItem, 'hasUseEffect' | 'useEffectText' | 'specialText'>>,
): string | null => {
  if (item.hasUseEffect === false) return null;
  const effectText = (item.useEffectText ?? '').trim();
  if (effectText.length > 0) return effectText;
  const special = (item.specialText ?? '').trim();
  return isActiveUseEffectText(special) ? special : null;
};

/** 使用间隔原文（如「使用间隔3分钟」）；没有则返回 null。 */
export const getUseIntervalRawText = (
  item: Partial<Pick<EquipmentItem, 'useIntervalText' | 'specialText' | 'permanentEnchantText'>>,
): string | null => {
  const interval = (item.useIntervalText ?? '').trim();
  if (interval.length > 0) return interval;
  // 旧数据可能把使用间隔混在说明文本里，尝试抽出一行原文。
  const haystack = `${item.specialText ?? ''}\n${item.permanentEnchantText ?? ''}`;
  const match = haystack.match(/使用间隔\s*\d+\s*(?:分钟|秒|小时)/);
  return match ? match[0] : null;
};

/**
 * 大附魔（橙色触发类说明）原文：
 * 优先新字段 bigEnchantText；旧数据回退到 specialText 中不以「使用：」开头的触发说明，
 * 马具提示与使用间隔行不算大附魔。
 */
export const getBigEnchantRawText = (
  item: Partial<Pick<EquipmentItem, 'bigEnchantText' | 'specialText'>>,
): string | null => {
  const big = (item.bigEnchantText ?? '').trim();
  if (big.length > 0) return big;
  const special = (item.specialText ?? '').trim();
  if (special.length === 0) return null;
  if (isActiveUseEffectText(special) || isMountUseHintText(special)) return null;
  if (/^使用间隔/.test(special)) return null;
  return special;
};

/** 不属于大附魔 / 主动效果原文的其它说明文字（用于展开区「特殊说明」）。 */
export const getSpecialNoteRawText = (
  item: Partial<Pick<EquipmentItem, 'bigEnchantText' | 'specialText'>>,
): string | null => {
  const special = (item.specialText ?? '').trim();
  if (special.length === 0) return null;
  if (isActiveUseEffectText(special) || isMountUseHintText(special)) return null;
  const big = getBigEnchantRawText(item);
  if (big !== null && big === special) return null;
  return special;
};

export interface EffectSentence {
  text: string;
  /** 含「无法生效」的限制句，展示时使用警示色 */
  warning: boolean;
}

/** 按句号 / 分号 / 换行拆句，便于只把含「无法生效」的限制句标为警示色。 */
export const splitEffectSentences = (raw: string): EffectSentence[] => {
  const text = raw.trim();
  if (text.length === 0) return [];
  const matches = text.match(/[^。！？!?；;\n]+[。！？!?；;\n]?/g);
  const sentences = (matches ?? []).filter((part) => part.length > 0);
  if (sentences.length === 0) return [{ text, warning: text.includes('无法生效') }];
  return sentences.map((part) => ({ text: part, warning: part.includes('无法生效') }));
};

const cleanAttributeName = (raw: string): string => {
  let cleaned = raw.trim();
  // 去掉触发说明里的主语 / 使动前缀，例如「使自身全破防」→「全破防」。
  cleaned = cleaned.replace(/^.*(?:使自身|使目标|使友方|使小队|令自身|令目标|令|使|自身|自己)/, '');
  // 条件从句只保留结论：「会心效果则破防」→「破防」，避免出现「则破防」这种半句。
  const clauses = cleaned.split(/[，,。；;、则]/).filter((part) => part.trim().length > 0);
  if (clauses.length > 0) cleaned = clauses[clauses.length - 1].trim();
  cleaned = cleaned.replace(/^(?:且|并|同时|额外|再)+/, '');
  cleaned = cleaned.replace(/^[的之其\s]+/, '');
  cleaned = cleaned.replace(/[的之\s，,。；;]+$/, '');
  return cleaned.trim();
};

/**
 * 从「…等级提高 N」「…攻击提高 N」这类文本中提取属性名（去掉数值，不换算）。
 * 返回提取到的属性名列表（已去重，保留出现顺序）。
 */
export const extractAttributeWords = (line: string): string[] => {
  const pattern = /([\u4e00-\u9fa5]+?)(?:等级)?提高\s*[+＋]?\d+(?:\.\d+)?%?(?:\s*点)?/g;
  const words: string[] = [];
  let match: RegExpExecArray | null = pattern.exec(line);
  while (match !== null) {
    const cleaned = cleanAttributeName(match[1]);
    if (cleaned.length > 0 && !words.includes(cleaned)) words.push(cleaned);
    match = pattern.exec(line);
  }
  return words;
};

/**
 * 展示用属性名简化：去掉「外功」「内功」前缀，只留「攻击」「会心」「破防等级」这类通用名。
 *
 * 例外：防御系保留前缀。同一张列表里「外功防御等级」和「内功防御等级」会同时出现，
 * 去掉前缀会变成两个同名「防御等级」，反而更难区分，因此原样保留。
 *
 * 只用于展示层。`cleanAttributeName` / `extractAttributeWords` 是试炼之地装备筛选的
 * 取值链路（筛选条件就叫「外功」「内功」），不要在这里改动它们。
 */
export const simplifyAttributeName = (raw: string): string => {
  const name = raw.trim();
  if (name.length === 0) return '';
  if (/^(?:外功|内功)防御/.test(name)) return name;
  return name.replace(/^(?:外功|内功)/, '').trim();
};

/**
 * 批量简化属性名，并处理「简化后重名」的兜底。
 *
 * 极少数装备会同时带「外功攻击」和「内功攻击」，简化后都是「攻击」，
 * 直接显示会变成两行同名、数值不同的属性。此时后出现的那条回退成原名，保证可区分。
 */
export const simplifyAttributeNames = (names: string[]): string[] => {
  const used: string[] = [];
  return names.map((name) => {
    const simplified = simplifyAttributeName(name);
    if (simplified.length === 0) return simplified;
    if (!used.includes(simplified)) {
      used.push(simplified);
      return simplified;
    }
    const fallback = name.trim();
    if (!used.includes(fallback)) used.push(fallback);
    return fallback;
  });
};

/**
 * 简化单行附魔 / 五彩石属性文本：去掉「提高 N」「(+N)」和「等级」二字，
 * 再去掉「外功」「内功」前缀（防御系除外）。
 * 例：「外功攻击提高39」→「攻击」；「无双等级提高12」→「无双」。
 * 清理后为空时保留该行原文，不省略、不留空。
 */
export const simplifyEnchantLine = (line: string): string => {
  const original = line.trim();
  if (original.length === 0) return '';
  let text = original.replace(/^[·•-]\s*/, '');
  text = text.replace(/[（(]\s*(?:提高\s*)?[+＋]?\d+(?:\.\d+)?%?(?:\s*点)?\s*[)）]/g, '');
  text = text.replace(/(?:提高|增加|提升)\s*[+＋]?\d+(?:\.\d+)?%?(?:\s*点)?/g, '');
  text = text.replace(/[+＋]\s*\d+(?:\.\d+)?%?(?:\s*点)?/g, '');
  text = text.replace(/等级/g, '');
  text = text.replace(/[，,；;\s]+$/g, '').trim();
  return text.length > 0 ? simplifyAttributeName(text) : original;
};

/** 简化多行小附魔文本（每行取属性名，用「 · 」连接）；空文本返回 null。 */
export const simplifySmallEnchantText = (raw: string | null | undefined): string | null => {
  const lines = (raw ?? '')
    .split(/\r?\n/)
    .map((line) => simplifyEnchantLine(line))
    .filter((line) => line.length > 0);
  return lines.length > 0 ? lines.join(' · ') : null;
};

/**
 * 简化大附魔原文：提取「…等级提高」前的属性名，多条用「 · 」连接；
 * 某行提取不到属性名时保留该行完整原文。
 * 提取到的属性名同样走 `simplifyAttributeName` 去掉「外功」「内功」前缀（防御系除外）。
 */
export const simplifyBigEnchantText = (raw: string | null | undefined): string | null => {
  const text = (raw ?? '').trim();
  if (text.length === 0) return null;
  const lines = text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
  const words: string[] = [];
  for (const line of lines) {
    const attributes = extractAttributeWords(line).map((word) => simplifyAttributeName(word));
    if (attributes.length === 0) {
      if (!words.includes(line)) words.push(line);
      continue;
    }
    for (const attribute of attributes) {
      if (!words.includes(attribute)) words.push(attribute);
    }
  }
  return words.length > 0 ? words.join(' · ') : text;
};

/** 五彩石三属性短词：逐行简化，过滤空行。 */
export const simplifyFeaEnchantLines = (lines: string[] | null | undefined): string[] => {
  if (!Array.isArray(lines)) return [];
  return lines
    .map((line) => simplifyEnchantLine(line))
    .filter((line) => line.length > 0);
};
