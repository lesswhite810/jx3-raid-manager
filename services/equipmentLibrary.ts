import { invokeCommand } from './invoke';
import { EquipType, type EquipIconQuery } from './jx3BoxApi';
import { ensureEquipIcons, readEquipIcon } from './jx3boxCache';
import type { EnsureEquipIconOptions } from './jx3boxCache';

/** 单条装备属性（基础值 + 精炼/镶嵌加成） */
export interface EquipmentAttribute {
  name: string;
  base: number;
  bonus: number;
  /** 游戏内显示色：green=战斗属性（绿），white=基础属性（白） */
  color: string;
}

/** 单颗镶嵌孔（含空孔），图标为游戏内五行石孔 frame ID */
export interface EquipmentGemSocket {
  /** 五行石孔图标 frame ID（7529），可直接拼 jx3box 图标 URL */
  iconFrame: number;
  /** 效果文本（已镶嵌如「外功会心等级提高26」，空孔如「力道提高？」） */
  text: string;
  /** 是否为空孔（未镶嵌） */
  isEmpty: boolean;
}

/** 单件装备 */
export interface EquipmentItem {
  slotIndex: number;
  slotName: string;
  itemId: number;
  name: string;
  /** jx3box 装备 ID（茗伊 tabindex），用于反查装备图标 */
  jx3Id: number;
  /** 装备类别：weapon / armor / trinket，取不到时为空串 */
  itemType: string;
  /** 品质星级 0..=5 */
  star: number;
  qualityLevel: number | null;
  strength: number;
  baseScore: number;
  refineBonus: number;
  gemBonus: number;
  totalScore: number;
  attributes: EquipmentAttribute[];
  /** 已镶嵌的五行石属性行（空孔不在此列表，见 gemSockets） */
  gems: EquipmentAttribute[];
  /** 全部镶嵌孔（含空孔），按游戏内顺序排列 */
  gemSockets: EquipmentGemSocket[];
  /** 五彩石图标 frame ID（2341；无五彩石为 0，需降级为纯文字） */
  stoneIconFrame: number;
  /** 未强化（限时）标记：大附魔存在但未强化时游戏内显示灰色状态行 */
  notStrengthened: boolean;
  /** 当前耐久度（饰品等无耐久装备为 0） */
  durability: number;
  /** 五彩石 ID（对应 jx3box /enchant/stone 表；无五彩石为 0） */
  feaEnchant: number;
  /** 五彩石效果文本行（与 feaEnchant 对应） */
  feaEnchantLines: string[];
  /** 需要等级 */
  requireLevel: number | null;
  /** 临时附魔（小附魔）效果文本，如「外功攻击提高39」 */
  temporaryEnchantText: string | null;
  /** 大附魔（橙色触发类说明）物品 ID（现对应茗伊 EquipItems.temporary_enchant；历史字段名沿用，用于反查图标；无附魔为 0） */
  temporaryEnchantItemId: number;
  /** 历史字段：大附魔效果文本，如「内功攻击提高849」；仅部分说明会赋值，完整大附魔原文优先看 bigEnchantText，再回退 specialText */
  permanentEnchantText: string | null;
  /** 小附魔（蓝色图标）物品 ID（现对应茗伊 EquipItems.permanent_enchant；历史字段名沿用，用于反查图标；无附魔为 0） */
  permanentEnchantItemId: number;
  /** 五行石数量（仅颗数；茗伊编码含义未破解，等级无法显示） */
  diamondCount: number;
  /** 获取途径（如「秘境掉落」「装备物资(侠行·兑换牌)」） */
  sourceEntries: string[];
  /** 精炼上限（武器 8、其余 6） */
  maxStrength: number;
  /** 装备额外说明（游戏内红字，如触发条件类效果） */
  specialText: string | null;
  /** 大附魔（橙色触发类）完整原文；旧数据可能缺失，此时可回退到 specialText 中非「使用：」的触发说明 */
  bigEnchantText?: string | null;
  /** 是否拥有可主动使用的特效（兼容旧数据时可回退判断 specialText / useEffectText） */
  hasUseEffect?: boolean;
  /** 特效装备的主动使用效果原文，如「使用：大幅提升自身全破防等级，持续15秒。名剑大会中无法生效。」 */
  useEffectText?: string | null;
  /** 特效装备的使用间隔原文，如「使用间隔3分钟」 */
  useIntervalText?: string | null;
  /** 所属套装名称（非套装装备为空） */
  setName: string | null;
  /** 套装已激活件数 / 总件数，如 `4/5` */
  setCount: string | null;
  /** 套装已激活件数（套装标题 `(2/5)` 的 2；无套装为 null） */
  setActive: number | null;
  /** 套装包含的全部部件名称 */
  setPieces: string[];
  /** 套装效果（按件数档位） */
  setEffects: EquipmentSetEffect[];
  /** 推荐心法 */
  recommendKungfu: string | null;
  /** 外观名称 */
  appearanceName: string | null;
}

/** 套装效果档位，如 `[2] 全会心等级提高381` */
export interface EquipmentSetEffect {
  tier: number;
  text: string;
}

/** 一套装备 */
export interface EquipmentSuit {
  suitIndex: number;
  /** 茗伊记录的权威装分 */
  authoritativeScore: number;
  /** 按逐件装备分数复算的装分 */
  computedScore: number;
  items: EquipmentItem[];
  attributes: EquipmentAttribute[];
}

/** 角色装备详情 */
export interface RoleEquipmentDetail {
  ownerKey: string;
  roleName: string;
  serverName: string;
  forceId: number;
  forceName: string | null;
  level: number;
  scores: number[];
  wornSuit: number;
  suits: EquipmentSuit[];
}

export interface EquipmentLibraryResult<T> {
  success: boolean;
  data?: T;
  error?: string;
}

function toMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

const EQUIP_TYPES: EquipType[] = ['weapon', 'armor', 'trinket'];

function toEquipType(itemType: string): EquipType | null {
  return EQUIP_TYPES.find(type => type === itemType) ?? null;
}

/** 把一套装备里需要反查图标的条目摊平成查询列表（含按 armor 通道的大/小附魔物品）。 */
function buildIconQueries(detail: RoleEquipmentDetail): EquipIconQuery[] {
  const allItems = detail.suits.flatMap(suit => suit.items);
  const queries: EquipIconQuery[] = allItems
    .map(item => ({ id: item.jx3Id, type: toEquipType(item.itemType) }))
    .filter((query): query is { id: number; type: EquipType } => query.type !== null && query.id > 0);
  // 大/小附魔物品按 armor 类别反查（实测 jx3box /equip/armor?id=16234 可返回附魔详情）
  allItems.forEach(item => {
    [item.permanentEnchantItemId, item.temporaryEnchantItemId].forEach(id => {
      if (id > 0) queries.push({ id, type: 'armor' });
    });
  });
  return queries;
}

/**
 * 同步取一套装备的图标地址，只读缓存、不联网。
 *
 * 用于首帧直接渲染已缓存过的图标，避免每次进入都先空一帧再补图标；
 * 未命中的条目交给 `getRoleEquipmentIconUrls` 后台补齐。
 */
export function getCachedRoleEquipmentIconUrls(
  detail: RoleEquipmentDetail
): Record<string, string> {
  const urls: Record<string, string> = {};
  buildIconQueries(detail).forEach(({ id, type }) => {
    const key = String(id);
    if (urls[key]) return;
    const iconId = readEquipIcon(type, id);
    if (iconId > 0) urls[key] = `https://icon.jx3box.com/icon/${iconId}.png`;
  });
  return urls;
}

/**
 * 反查一套角色装备里全部物品的图标地址。
 *
 * 茗伊装备库不含图标 ID，这里按 `jx3Id + 类别` 向 jx3box 反查；
 * 大/小附魔物品 ID 走 armor 通道一并反查（附魔物品在 jx3box 归属装备表）。
 * 结果写入 `services/jx3boxCache` 的持久化缓存，二次进入不再联网；
 * 任一步失败都返回已拿到的部分结果，缺失图标的物品由调用方降级为纯文字。
 */
export async function getRoleEquipmentIconUrls(
  detail: RoleEquipmentDetail,
  options: EnsureEquipIconOptions = {}
): Promise<Record<string, string>> {
  const queries = buildIconQueries(detail);
  if (queries.length === 0) return {};

  await ensureEquipIcons(queries, options);
  return getCachedRoleEquipmentIconUrls(detail);
}

/**
 * 读取指定角色的全部套装装备（按角色名 + 区服定位，与账号管理里的角色一一对应）
 */
export async function getRoleEquipment(
  gameDirectory: string,
  roleName: string,
  serverName: string
): Promise<EquipmentLibraryResult<RoleEquipmentDetail>> {
  try {
    const data = await invokeCommand<RoleEquipmentDetail>('get_role_equipment', {
      gameDirectory,
      roleName,
      serverName
    });
    return { success: true, data };
  } catch (error) {
    const message = toMessage(error);
    // 没有记录属于正常空态而非失败，原样透传「装备库中没有…」由调用方归为 empty。
    if (message.startsWith('装备库中没有')) {
      return { success: false, error: message };
    }
    return { success: false, error: `读取角色装备失败: ${message}` };
  }
}
