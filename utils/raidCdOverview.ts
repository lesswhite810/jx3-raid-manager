import { Account, AccountType, BaizhanRecord, BossCooldownInfo, BossRecord, Raid, RaidRecord, Role, TrialPlaceRecord } from '../types';
import { calculateCooldown, getLastMonday, getNextMonday } from './cooldownManager';
import { calculateBossCooldowns } from './bossCooldownManager';
import { getRaidKey } from './raidUtils';
import { shouldShowClientRoleInRaid } from './raidVersionUtils';
import { buildWeeklyRaidGroups, isCurrentSeasonRaid, SeasonContext } from './weeklyRaids';
import { getTrialWeeklyDrawProgress, TRIAL_WEEKLY_DRAW_TARGET } from './trialWeeklyDrawProgress';
import { TrialProgressPeriod } from './trialProgress';
import { shouldShowRoleByLevel } from './roleLevelFilter';
import { isRaidRoleDisabled, RaidRoleVisibilityMap } from './raidRoleUtils';
import { TrialInProgressWithAccount } from '../services/dropScanner';
import { MingyiProgressCandidate, MingyiProgressCoverage } from '../services/mingyiProgress';

/**
 * CD 概览单元格状态。
 * - none：本周尚未清（还需要打）
 * - partial：部分 BOSS 已清
 * - pending：有自动扫描记录待确认或扫描中（确认前、扫描完成前都不算已清）
 * - complete：本周已清完
 * - na：该副本难度不适用该角色（10 人本不展示代清号角色）
 */
export type CdCellStatus = 'none' | 'partial' | 'pending' | 'complete' | 'na';

export interface CdCell {
  status: CdCellStatus;
  /** 已击杀 BOSS 数 */
  clearedCount: number;
  /** BOSS 总数（没有 BOSS 配置时为 0） */
  totalCount: number;
  /**
   * 该角色在该副本的 BOSS 冷却明细。
   * 添加记录弹窗用它默认勾选「还没打的 BOSS」，避免用户手动去掉已打过的。
   */
  bossCooldowns?: BossCooldownInfo[];
}

export interface CdOverviewColumn {
  /** 与记录 raidName 一致的实例键 */
  key: string;
  raid: Raid;
  /** 副本名（同名不同难度共用） */
  raidName: string;
  /**
   * 列的来源：
   * - weekly：本周团队秘境
   * - favorite：收藏副本
   * - season：当前赛季副本（未在本周名单或收藏里时也补上，可在表头菜单里关闭）
   * - version：按版本过滤时的该版本副本（此时只统计这一个版本的副本）
   */
  source: 'weekly' | 'favorite' | 'season' | 'version';
  /** 该列已清的角色数 */
  clearedCount: number;
  /** 参与统计的角色数（不含不适用） */
  totalCount: number;
}

/**
 * 试炼之地 / 百战这类"按周次数"进度的单元格。
 *
 * 与副本列的区别：副本按 BOSS 完成度算，这两列按本周完成次数算，
 * 因此 `totalCount` 是本周目标次数而不是 BOSS 总数。
 */
export interface CdActivityCell {
  status: CdCellStatus;
  /** 本周已完成次数 */
  clearedCount: number;
  /** 本周目标次数 */
  totalCount: number;
  /** 试炼列专用：本周层首通提供的额外翻牌次数，不占周额度。 */
  extraCount?: number;
  /**
   * 试炼列专用：该角色是否有正在打但尚未出终局的试炼。
   * 进行中还没出终局，与翻牌次数是正交信息，叠加在四态之上展示。
   */
  inProgress?: boolean;
  /** 试炼列专用：进行中进度文案，如「第9层第1关」；无层信息时为 undefined */
  inProgressLabel?: string;
}

export interface CdOverviewRow {
  roleId: string;
  roleName: string;
  server: string;
  /** 大区，构造各记录弹窗的角色信息时需要 */
  region: string;
  sect?: string;
  martial?: string;
  accountId: string;
  accountName: string;
  accountType: AccountType;
  /** 装分；未填写时为 undefined，排序时排在最后 */
  equipmentScore?: number;
  /** 所属账号密码；未配置时为 undefined（用于操作列的复制按钮） */
  password?: string;
  cells: Record<string, CdCell>;
  /** 试炼之地本周翻牌进度 */
  trial: CdActivityCell;
  /** 百战本周进度 */
  baizhan: CdActivityCell;
  noneClearedCount: number;
  partialClearedCount: number;
  pendingClearedCount: number;
  completeClearedCount: number;
}

export interface CdOverviewResult {
  columns: CdOverviewColumn[];
  rows: CdOverviewRow[];
  /** 被隐藏的已禁用副本数量，用于界面说明 */
  disabledColumnCount: number;
  /** 被用户在「显示列」里关掉的副本列数量，用于界面说明 */
  hiddenColumnCount: number;
  /** 是否有角色参与试炼之地；为 false 时界面不展示试炼之地列 */
  hasTrialParticipants: boolean;
  /** 是否有角色参与百战；为 false 时界面不展示百战列 */
  hasBaizhanParticipants: boolean;
  /**
   * 没有任何副本列时，各来源被挤空的原因统计。
   *
   * 界面据此说明「为什么没有副本列」，避免把「周常被关闭 / 副本被禁用」
   * 误报成「没有账号角色」。
   */
  emptyColumnReasons: CdEmptyColumnReasons;
}

/** 副本列全部消失时的来源统计：计数为 0 表示该来源本来就没有候选列 */
export interface CdEmptyColumnReasons {
  /** 本周团队秘境名单里有、但难度全部被禁用的数量 */
  weeklyDisabled: number;
  /** 收藏副本里难度全部被禁用的数量 */
  favoriteDisabled: number;
  /** 当前赛季副本被禁用的数量 */
  seasonDisabled: number;
  /** 是否因为「展示周常」开关关闭而隐藏了周常列 */
  weeklyHiddenByPreference: boolean;
  /** 是否被用户在「显示列」里关掉了当前赛季副本列 */
  seasonHiddenByPreference: boolean;
}

export interface BuildRaidCdOverviewOptions {
  raids: Raid[];
  accounts: Account[];
  records: RaidRecord[];
  /**
   * 本周期已确认的茗伊进度覆盖（跨机 CD 补齐）。
   *
   * 只并入「已清」判定：命中的 BOSS 视为本周期已打，让在别的电脑上打过的副本
   * 也能显示为已清 / 部分清；不写 records、不进任何财务与掉率统计。
   */
  mingyiCoverage?: MingyiProgressCoverage[];
  /**
   * 待确认的茗伊进度候选。
   *
   * 命中时该格显示「待确认」而不是「已清」：茗伊统计到进度但用户还没确认，
   * 与自动扫描的待确认记录同一语义，确认后才并入已清。
   */
  mingyiCandidates?: MingyiProgressCandidate[];
  /** 试炼之地记录，用于"本周翻牌"列 */
  trialRecords?: TrialPlaceRecord[];
  /** 百战记录，用于"本周次数"列 */
  baizhanRecords?: BaizhanRecord[];
  /**
   * 试炼进度周期。undefined 表示仍在加载，此时试炼列不参与统计（全部按"不适用"处理），
   * 避免把「还没拿到周期」显示成「本周没打」。
   */
  trialProgressPeriod?: TrialProgressPeriod | null;
  weeklyRaidNames: string[];
  favoriteRaids: ReadonlySet<string>;
  seasonContext: SeasonContext;
  /**
   * 大版本名 → 新旧排名（0 最新）。用于把周常副本按「离现在最近」排序。
   * 缺省或版本名不在表里时，该副本排在所有已知版本之后。
   */
  versionOrder?: Record<string, number>;
  /**
   * 是否展示周常副本列（默认 true）。关闭时所有周常来源的列（含当前赛季的
   * 10 人 / 25 人周常副本）都不再展示；收藏列与当前赛季副本列不受影响。
   */
  showWeeklyRaids?: boolean;
  /**
   * 只看某个大版本：传入版本名时，列改为该版本下所有已启用的副本难度
   * （不再区分本周团队秘境 / 收藏），用于在具体赛季视图里也展示 CD 概览表。
   */
  versionFilter?: string;
  /**
   * 用户在表头「显示列」里关掉的副本列 key（`getRaidKey` 口径）。
   * 只影响列的展示，不影响行、统计口径与单元格判定；版本过滤视图下不生效。
   */
  hiddenColumnKeys?: readonly string[];
  /**
   * 当前版本的等级上限（null/undefined 表示未配置，不做等级过滤）。
   * 与 hideNonMaxLevelRoles 配合，用于在概览行中隐藏未满级的角色。
   */
  levelCap?: number | null;
  /**
   * 是否隐藏非满级角色（默认 false）。开启时等级已知且 ≠ levelCap 的角色
   * 不进入概览行；等级未知（老数据）的角色保留。
   */
  hideNonMaxLevelRoles?: boolean;
  /**
   * 各账号正在进行的试炼（自动扫描得到）。用于在试炼列以独立颜色
   * 标出「正在打但尚未出终局」的角色；缺省或为空时不显示进行中状态。
   */
  trialInProgressList?: TrialInProgressWithAccount[];
  /**
   * 单副本级别的角色禁用配置：raidKey → 该副本里被禁用的角色 ID。
   * 与详情页的启用/禁用开关同一份数据，被禁用的角色在该副本列显示为「不适用」。
   */
  raidRoleVisibility?: RaidRoleVisibilityMap;
  now?: Date;
}

const PLAYER_COUNT_ORDER: Record<number, number> = { 10: 0, 25: 1 };
const DIFFICULTY_ORDER: Record<string, number> = { '普通': 0, '英雄': 1, '挑战': 2 };

/** 试炼之地每周基础翻牌次数；层首通翻牌不占用该额度。 */
export const TRIAL_WEEKLY_TARGET = TRIAL_WEEKLY_DRAW_TARGET;

/** 百战每周目标次数 */
export const BAIZHAN_WEEKLY_TARGET = 1;

/** 名称归一化：去空白并统一全角/半角，供角色名宽松匹配 */
const normalizeRoleName = (value: string): string =>
  value.replace(/\s+/g, '').replace(/[Ａ-Ｚａ-ｚ０-９]/g, ch => String.fromCharCode(ch.charCodeAt(0) - 0xfee0));

/**
 * 生成进行中试炼的进度文案（如「第9层第1关」）。
 * 无层信息（试炼尚未报告层数）时返回 undefined，仅显示「进行中」。
 */
const formatTrialProgressLabel = (item: TrialInProgressWithAccount): string | undefined =>
  typeof item.layer === 'number' && item.layer > 0 ? `第${item.layer}层第${item.stage}关` : undefined;

/**
 * 建立进行中试炼到概览行角色（按账号 + 角色名 + 服务器）的映射。
 *
 * 自动扫描结果里只有茗伊 UID 与角色名/服务器，而概览行只有数据库角色 ID，
 * 因此这里按「账号 ID + 归一化角色名」匹配，服务器一致或任一方缺省都接受：
 * 角色名在同一账号内足够区分，服务器仅作加分校验。
 */
const buildTrialInProgressRoleMap = (
  trialInProgressList: TrialInProgressWithAccount[],
  accounts: Account[],
): Map<string, TrialInProgressWithAccount> => {
  const map = new Map<string, TrialInProgressWithAccount>();
  if (!Array.isArray(trialInProgressList) || trialInProgressList.length === 0) return map;

  // accountId -> [(归一化角色名, server)] 的账号内角色索引
  const rolesByAccount = new Map<string, { name: string; server: string }[]>();
  accounts.forEach(account => {
    const roles = (Array.isArray(account.roles) ? account.roles : [])
      .filter(role => !role.disabled)
      .map(role => ({ name: normalizeRoleName(role.name), server: role.server }));
    rolesByAccount.set(account.id, roles);
  });

  trialInProgressList.forEach(item => {
    if (typeof item.stage !== 'number') return; // 防御异常数据（stage 必有）
    const candidates = rolesByAccount.get(item.accountId);
    if (!candidates) return;
    const scannedName = normalizeRoleName(item.roleName ?? '');
    if (!scannedName) return;
    const hit = candidates.find(
      candidate =>
        candidate.name === scannedName &&
        (!item.server || !candidate.server || candidate.server === item.server),
    );
    if (hit) map.set(`${item.accountId}:${scannedName}`, item);
  });
  return map;
};

const compareRaidInstance = (a: Raid, b: Raid): number => {
  const playerCountDiff = (PLAYER_COUNT_ORDER[a.playerCount] ?? 99) - (PLAYER_COUNT_ORDER[b.playerCount] ?? 99);
  if (playerCountDiff !== 0) return playerCountDiff;
  return (DIFFICULTY_ORDER[a.difficulty] ?? 99) - (DIFFICULTY_ORDER[b.difficulty] ?? 99);
};

/**
 * 当前赛季的全部副本难度（10 人 / 25 人 × 普通 / 英雄 / 挑战，按人数 → 难度排序）。
 *
 * 周常名单只包含本周开放的副本，当前赛季里像「浮屠寂庐」这类没进名单的副本
 * 在概览里完全没有列可看。这里按赛季归属补出这批副本，供概览列与表头
 * 「显示列」菜单共用同一份候选清单，避免两处口径不一致。
 * 赛季上下文缺失（赛季 id 与版本名都为空）时返回空数组，不做猜测。
 */
export const listCurrentSeasonRaidColumns = (
  raids: Raid[],
  seasonContext: SeasonContext,
): Raid[] => {
  const safeRaids = Array.isArray(raids) ? raids : [];
  return safeRaids
    .filter(raid => raid.isActive && isCurrentSeasonRaid(raid, seasonContext) === true)
    .sort(compareRaidInstance);
};

/** 与记录 raidName 的构造规则保持一致，用于判断记录是否属于某个副本难度 */
export const matchesRaidInstance = (record: RaidRecord, raid: Raid): boolean => {
  if (!record.raidName) return false;
  return (
    record.raidName.includes(raid.name) &&
    record.raidName.includes(raid.difficulty) &&
    record.raidName.includes(`${raid.playerCount}人`)
  );
};

/**
 * 副本实例的完整名（如「10人普通洛阳之战」），与茗伊目录 `raid_full_name` 同一构造规则，
 * 用于把进度覆盖/候选对到具体的副本难度列。
 */
export const raidFullNameOf = (raid: Raid): string =>
  `${raid.playerCount}人${raid.difficulty}${raid.name}`;

/** 时间窗是否覆盖当前时刻（毫秒）：进度记录只在所属周期内生效 */
const isWindowActive = (windowStart: number, windowEnd: number, now: Date): boolean => {
  const nowMs = now.getTime();
  return Number.isFinite(windowStart) && Number.isFinite(windowEnd)
    && windowStart <= nowMs && nowMs < windowEnd;
};

/**
 * 把已确认的茗伊进度按「角色 + 副本完整名」建成索引。
 *
 * 概览表与副本详情页共用同一份索引，避免两处各写一遍后判定口径漂移：
 * 只有窗口覆盖当前时刻的覆盖才生效（进度记录只在所属周期内有效）。
 */
export const buildMingyiCoverageIndex = (
  coverage: MingyiProgressCoverage[] | undefined,
  now: Date,
): Map<string, Set<string>> => {
  const index = new Map<string, Set<string>>();
  const safeCoverage = Array.isArray(coverage) ? coverage : [];
  safeCoverage.forEach(item => {
    if (!isWindowActive(item.windowStart, item.windowEnd, now)) return;
    const key = `${item.roleId}\u0000${item.raidFullName}`;
    const names = index.get(key) ?? new Set<string>();
    item.confirmedBossNames.forEach(name => names.add(name));
    index.set(key, names);
  });
  return index;
};

/**
 * 把茗伊已确认的 BOSS 名并入 BOSS 冷却明细：本机没记录的 BOSS 也视为本周期已打。
 *
 * 只改 `hasRecord` / `canAddRecord`，不动 `lastRecordDate`——茗伊进度没有时间点，
 * 不能伪造一个「最后一次击杀时间」。
 */
export const applyMingyiCoverageToBossCooldowns = (
  bossCooldowns: BossCooldownInfo[],
  coveredNames: Set<string> | undefined,
): BossCooldownInfo[] => {
  if (!coveredNames || coveredNames.size === 0) return bossCooldowns;
  return bossCooldowns.map(boss => (
    coveredNames.has(boss.bossName) && !boss.hasRecord
      ? { ...boss, hasRecord: true, canAddRecord: false }
      : boss
  ));
};

/**
 * 覆盖是否真正对上了本副本的 BOSS。
 *
 * 副本没配 BOSS 列表或名称对不上时，不能因为「存在一条覆盖记录」就判定为已清。
 */
export const hasMingyiCoverageOnRaid = (
  bossCooldowns: BossCooldownInfo[],
  coveredNames: Set<string> | undefined,
): boolean => {
  if (!coveredNames || coveredNames.size === 0) return false;
  return bossCooldowns.some(boss => boss.hasRecord && coveredNames.has(boss.bossName));
};

/** 与 RaidDetail 一致：自动扫描的待确认 / 已拒绝 / 扫描中记录不参与"已清"统计 */
const isConfirmedRecord = (record: RaidRecord): boolean =>
  !(record.source === 'auto' && (record.status === 'pending' || record.status === 'rejected' || record.status === 'scanning'));

/** 与 RaidDetail 一致：单条记录按 bossIds 展开为多条 BOSS 记录 */
const expandBossRecords = (records: RaidRecord[]): BossRecord[] =>
  records.flatMap(record => {
    if (record.bossIds && record.bossIds.length > 0) {
      return record.bossIds.map(bossId => ({
        id: record.id,
        raidRecordId: record.id,
        bossId,
        bossName: record.bossNames?.[record.bossIds?.indexOf(bossId) || 0] || '',
        date: record.date,
        roleId: record.roleId,
        accountId: record.accountId,
      }));
    }
    return [{
      id: record.id,
      raidRecordId: record.id,
      bossId: record.bossId || '',
      bossName: record.bossName || '',
      date: record.date,
      roleId: record.roleId,
      accountId: record.accountId,
    }];
  });

/**
 * 组装团队副本 CD 概览表。
 *
 * 列 = 本周团队秘境的每个难度 + 收藏副本的每个难度（跳过已禁用的副本）；
 * 传入 `versionFilter` 时改为该版本下所有已启用的副本难度。
 * 行 = 未禁用账号下、未被 `visibility.raid` 排除的角色。
 * 单元格判定完全复用详情页的口径：待确认优先，其次按 BOSS 完成度区分未清 / 部分清 / 已清。
 */
export function buildRaidCdOverview(options: BuildRaidCdOverviewOptions): CdOverviewResult {
  const { raids, accounts, records, weeklyRaidNames, favoriteRaids, seasonContext } = options;
  const versionOrder = options.versionOrder ?? {};
  const safeTrialRecords = Array.isArray(options.trialRecords) ? options.trialRecords : [];
  const safeBaizhanRecords = Array.isArray(options.baizhanRecords) ? options.baizhanRecords : [];
  const trialProgressPeriod = options.trialProgressPeriod;
  const now = options.now ?? new Date();

  const safeRaids = Array.isArray(raids) ? raids : [];
  const safeAccounts = Array.isArray(accounts) ? accounts : [];
  const safeRecords = Array.isArray(records) ? records : [];
  const activeRaids = safeRaids.filter(raid => raid.isActive);

  // 版本过滤模式：只看指定大版本的副本，列不再区分「本周团队秘境 / 收藏」，
  // 直接铺开该版本下所有已启用的副本难度，行与单元格口径保持完全一致。
  const versionFilter = options.versionFilter;

  /** 版本越新排名越小；未知版本排最后 */
  const getVersionRank = (raid: Raid): number => {
    const rank = raid.version ? versionOrder[raid.version] : undefined;
    return typeof rank === 'number' ? rank : Number.MAX_SAFE_INTEGER;
  };

  /** 周常列排序：赛季新旧 → 人数 → 难度 */
  const compareWeeklyRaid = (a: Raid, b: Raid): number => {
    const versionDiff = getVersionRank(a) - getVersionRank(b);
    if (versionDiff !== 0) return versionDiff;
    return compareRaidInstance(a, b);
  };

  let uniqueColumnRaids: { raid: Raid; source: 'weekly' | 'favorite' | 'season' | 'version' }[];
  let disabledColumnCount: number;
  let emptyColumnReasons: CdEmptyColumnReasons = {
    weeklyDisabled: 0,
    favoriteDisabled: 0,
    seasonDisabled: 0,
    weeklyHiddenByPreference: false,
    seasonHiddenByPreference: false,
  };
  /** 当前赛季副本候选（在「显示列」过滤前），用于判断是否被偏好关光 */
  let seasonColumnCandidates: Raid[] = [];

  if (versionFilter) {
    // 该版本下所有副本（含禁用），用于统计被跳过的禁用难度数量
    const versionRaids = safeRaids.filter(raid => raid.version === versionFilter);
    uniqueColumnRaids = versionRaids
      .filter(raid => raid.isActive)
      .sort(compareRaidInstance)
      .map(raid => ({ raid, source: 'version' as const }));
    disabledColumnCount = versionRaids.filter(raid => !raid.isActive).length;
  } else {
    // 1. 列：本周团队秘境 → 收藏副本 → 当前赛季副本。
    //    周常副本按赛季新旧排序（离现在最近的赛季在前），同赛季内按人数、难度排序；
    //    收藏副本排在周常之后，同样按人数、难度排序；
    //    当前赛季副本补在最后，覆盖该赛季所有副本的所有难度（10 人 / 25 人 × 普通 / 英雄 / 挑战），
    //    让没进本周名单的赛季副本（如浮屠寂庐）也有列可看。
    // 关闭「展示周常」时只隐藏历史赛季的周常列；当前赛季副本始终由赛季来源成列，
    // 不受该开关影响（10 人难度同样常驻），因此不会因为关开关而少掉当前赛季的副本。
    // 例外：赛季上下文缺失（currentSeasonId 与 currentVersionName 均为空）时当前赛季列
    // 本身就是空的，此时若再隐藏周常列会让整表清空，因此保留周常列兜底。
    const showWeeklyRaids = options.showWeeklyRaids ?? true;
    const hasSeasonContext =
      Number.isInteger(seasonContext.currentSeasonId) || Boolean(seasonContext.currentVersionName);
    const showWeeklyColumns = showWeeklyRaids || !hasSeasonContext;
    // 无论开关是否关闭都先算出候选，便于在列为空时说明「是被开关隐藏的」
    const weeklyCandidateRaids: Raid[] = buildWeeklyRaidGroups(
      safeRaids,
      weeklyRaidNames,
      favoriteRaids,
      seasonContext,
    ).flatMap(group => group.raids);
    const weeklyRaidList: Raid[] = showWeeklyColumns ? weeklyCandidateRaids : [];
    /** 判断某个难度是否属于当前赛季：这类列不受「展示周常」开关影响 */
    const isCurrentSeasonColumn = (raid: Raid): boolean =>
      isCurrentSeasonRaid(raid, seasonContext) === true;
    // 当前赛季的周常难度不受「展示周常」开关影响：开关只负责历史赛季周常副本。
    // 这样当前赛季的 10 人 / 25 人难度始终有列，同时保留它在周常区的位置与排序。
    const weeklyColumnsForDisplay = showWeeklyColumns
      ? weeklyRaidList
      : weeklyCandidateRaids.filter(raid => isCurrentSeasonColumn(raid));

    // 收藏列排除项：以实际展示的周常难度为准，按「人数 + 难度 + 副本名」逐个排除。
    // 不能用副本名整体排除：周常区对历史赛季副本只展示 10 人难度，
    // 若按名字排除，收藏的该副本 25 人难度会被一起吞掉，只剩 10 人列。
    // 关闭展示周常时周常名单为空，被收藏的副本全部由收藏列展示（收藏列不受开关影响）。
    const weeklyKeys = new Set(weeklyColumnsForDisplay.map(raid => getRaidKey(raid)));
    const favoriteRaidList = activeRaids
      .filter(raid => favoriteRaids.has(raid.name) && !weeklyKeys.has(getRaidKey(raid)))
      .sort(compareRaidInstance);

    // 当前赛季副本：与表头「显示列」菜单共用同一份候选清单。
    // 赛季上下文缺失时该清单为空，此时只保留周常 / 收藏列，不影响原有行为。
    const seasonRaidList = listCurrentSeasonRaidColumns(safeRaids, seasonContext);
    seasonColumnCandidates = seasonRaidList;

    // 列被挤空的原因统计：只统计「本来会成列」的来源，与 disabledColumnCount 口径一致
    emptyColumnReasons = {
      // 开关关闭时周常列本就不展示，此时「难度被禁用」不是列消失的原因，
      // 由 weeklyHiddenByPreference 单独表达，避免同一件事说两遍。
      weeklyDisabled: showWeeklyColumns
        ? weeklyCandidateRaids.filter(raid => !raid.isActive && !isCurrentSeasonColumn(raid)).length
        : 0,
      favoriteDisabled: safeRaids.filter(raid => favoriteRaids.has(raid.name) && !raid.isActive).length,
      seasonDisabled: safeRaids.filter(raid => (
        !raid.isActive
        && isCurrentSeasonColumn(raid)
      )).length,
      // 只要周常名单里还有启用的历史赛季副本，关闭开关就确实隐藏了本该出现的列；
      // 当前赛季副本由赛季来源常驻，不算被开关隐藏；名单为空（如本周秘境拉取失败）也不算。
      weeklyHiddenByPreference: !showWeeklyColumns
        && weeklyCandidateRaids.some(raid => raid.isActive && !isCurrentSeasonColumn(raid)),
      seasonHiddenByPreference: false,
    };

    const columnRaids: { raid: Raid; source: 'weekly' | 'favorite' | 'season' }[] = [
      ...weeklyColumnsForDisplay.filter(raid => raid.isActive).sort(compareWeeklyRaid).map(raid => ({ raid, source: 'weekly' as const })),
      ...favoriteRaidList.map(raid => ({ raid, source: 'favorite' as const })),
      ...seasonRaidList.map(raid => ({ raid, source: 'season' as const })),
    ];

    // 去重：同一副本难度只出现一次（本周区 → 收藏区 → 赛季区优先）
    const seenKeys = new Set<string>();
    uniqueColumnRaids = columnRaids.filter(item => {
      const key = getRaidKey(item.raid);
      if (seenKeys.has(key)) return false;
      seenKeys.add(key);
      return true;
    });

    // 被禁用的难度只统计「本来会成列」的来源：周常列隐藏时不再把周常副本算进来，
    // 否则表格底部会提示「已跳过 N 个被禁用的副本难度」，而用户根本没打开这批列。
    disabledColumnCount = safeRaids.filter(raid => {
      if (raid.isActive) return false;
      if (favoriteRaids.has(raid.name)) return true;
      if (isCurrentSeasonColumn(raid)) return true;
      return showWeeklyColumns && weeklyRaidNames.includes(raid.name);
    }).length;
  }

  // 用户在表头「显示列」里关掉的列：只过滤展示，不影响行与单元格判定。
  // 版本过滤视图保持「该版本全部已启用难度」的口径，不受该偏好影响。
  const hiddenKeys = versionFilter ? new Set<string>() : new Set(options.hiddenColumnKeys ?? []);
  const hiddenColumnCount = hiddenKeys.size === 0
    ? 0
    : uniqueColumnRaids.filter(item => hiddenKeys.has(getRaidKey(item.raid))).length;
  if (hiddenKeys.size > 0) {
    uniqueColumnRaids = uniqueColumnRaids.filter(item => !hiddenKeys.has(getRaidKey(item.raid)));
  }
  // 当前赛季副本列是否被「显示列」偏好全部关掉
  emptyColumnReasons.seasonHiddenByPreference = seasonColumnCandidates.length > 0
    && seasonColumnCandidates.every(raid => hiddenKeys.has(getRaidKey(raid)));

  // 2. 时间窗：与详情页保持一致，先按周窗口收集本周记录
  const periodStart = getLastMonday(now).getTime();
  const periodEnd = getNextMonday(now).getTime();

  const columns: CdOverviewColumn[] = [];
  const roleRows: (CdOverviewRow & { sourceIndex: number })[] = [];

  // 3. 行：账号下可展示的角色
  interface RowSource {
    account: Account;
    role: Role;
    roleId: string;
    roleName: string;
    server: string;
    region: string;
    equipmentScore?: number;
    /** 该角色是否参与对应模块的统计（被模块可见性关闭时不参与） */
    inRaid: boolean;
    inTrial: boolean;
    inBaizhan: boolean;
  }
  const rowSources: RowSource[] = [];
  safeAccounts.forEach(account => {
    if (account.disabled) return;
    const roles = Array.isArray(account.roles) ? account.roles : [];
    roles.forEach(role => {
      if (role.disabled) return;
      // 「隐藏非满级角色」开关开启时，等级已知且未达到当前版本上限的角色不进入概览
      if (!shouldShowRoleByLevel(role, options.levelCap, options.hideNonMaxLevelRoles ?? false)) return;
      const inRaid = role.visibility?.raid !== false;
      // 试炼 / 百战页本身会过滤掉代清号角色，这里保持同一口径
      const inTrial = role.visibility?.trial !== false && !role.isClient;
      const inBaizhan = role.visibility?.baizhan !== false && !role.isClient;
      // 三个模块都被关掉的角色不出现在概览里
      if (!inRaid && !inTrial && !inBaizhan) return;
      rowSources.push({
        account,
        role,
        roleId: role.id,
        roleName: role.name,
        server: role.server,
        region: role.region,
        equipmentScore: role.equipmentScore,
        inRaid,
        inTrial,
        inBaizhan,
      });
    });
  });

  const cellsByRole = new Map<string, Record<string, CdCell>>();

  // 该玩法没有任何角色参与时，整列不展示（列头也不出现）
  const hasTrialParticipants = rowSources.some(source => source.inTrial);
  const hasBaizhanParticipants = rowSources.some(source => source.inBaizhan);

  // 茗伊进度覆盖 / 候选按「角色 + 副本完整名」建索引，只在所属周期内生效。
  // 覆盖只并入已清判定，候选只并入待确认，两者都不写 records。
  const safeCandidates = Array.isArray(options.mingyiCandidates) ? options.mingyiCandidates : [];
  const coverageByRoleRaid = buildMingyiCoverageIndex(options.mingyiCoverage, now);
  const pendingCandidateKeys = new Set<string>();
  safeCandidates.forEach(item => {
    if (!isWindowActive(item.windowStart, item.windowEnd, now)) return;
    if (item.pendingBosses.length === 0) return;
    pendingCandidateKeys.add(`${item.roleId}\u0000${item.raidFullName}`);
  });

  uniqueColumnRaids.forEach(({ raid, source }) => {
    const weekRecords = safeRecords.filter(record => {
      if (!matchesRaidInstance(record, raid)) return false;
      const time = new Date(record.date).getTime();
      return time >= periodStart && time <= periodEnd;
    });
    const confirmedRecords = weekRecords.filter(isConfirmedRecord);
    const shouldShowClientRoles = shouldShowClientRoleInRaid(raid.playerCount, raid.version || '');
    const key = getRaidKey(raid);
    const raidFullName = raidFullNameOf(raid);
    let clearedCount = 0;
    let totalCount = 0;

    rowSources.forEach(({ account, roleId, inRaid }) => {
      const isClientAccount = account.type === AccountType.CLIENT;
      const roleRecords = confirmedRecords.filter(record => record.roleId === roleId);
      // 扫描中的记录和待确认一样不可确认，单元格同样按「待确认」处理，避免误弹添加界面
      const hasPendingRecord = weekRecords.some(
        record => record.roleId === roleId && record.source === 'auto' && (record.status === 'pending' || record.status === 'scanning'),
      );
      // 茗伊统计到进度但用户尚未确认：同样按「待确认」处理，确认后才算已清
      const hasMingyiPending = pendingCandidateKeys.has(`${roleId}\u0000${raidFullName}`);
      const mingyiCoveredNames = coverageByRoleRaid.get(`${roleId}\u0000${raidFullName}`);

      let cell: CdCell;
      // 单副本级别的禁用（详情页的启用/禁用开关）优先于模块级可见性：
      // 被禁用的角色在该副本列里压根不参与，显示为「不适用」而不是「未清」
      if (isRaidRoleDisabled(options.raidRoleVisibility, key, roleId) || !inRaid || (isClientAccount && !shouldShowClientRoles)) {
        cell = { status: 'na', clearedCount: 0, totalCount: 0 };
      } else {
        const cooldownInfo = calculateCooldown(raid, roleRecords.map(record => ({
          date: record.date,
          bossIds: record.bossIds,
          bossId: record.bossId,
        })), now);
        // 已确认的茗伊进度按 BOSS 名并入：本机没记录的 BOSS 也视为本周期已打。
        // 只有真正对上了本副本 BOSS 的覆盖才算「本周打过」——副本没配 BOSS 或名称
        // 对不上时不能因为存在覆盖记录就判定为已清。
        const bossCooldowns = applyMingyiCoverageToBossCooldowns(
          calculateBossCooldowns(raid, expandBossRecords(roleRecords), roleId, now),
          mingyiCoveredNames,
        );
        const hasMingyiCoverage = hasMingyiCoverageOnRaid(bossCooldowns, mingyiCoveredNames);
        cell = resolveCellStatus(
          hasPendingRecord || hasMingyiPending,
          !(cooldownInfo.hasRecordInCurrentCycle || hasMingyiCoverage),
          bossCooldowns,
        );
        cell.bossCooldowns = bossCooldowns;
        totalCount += 1;
        if (cell.status === 'complete') clearedCount += 1;
      }

      const roleCells = cellsByRole.get(roleId) ?? {};
      roleCells[key] = cell;
      cellsByRole.set(roleId, roleCells);
    });

    columns.push({
      key,
      raid,
      raidName: raid.name,
      source,
      clearedCount,
      totalCount,
    });
  });

  // 4. 试炼 / 百战：按本周次数统计，口径与各自页面一致
  const trialCells = new Map<string, CdActivityCell>();
  const baizhanCells = new Map<string, CdActivityCell>();
  // 周期未就绪（加载中或无法确定）时不参与统计，避免把「还不知道」显示成「本周没打」
  const trialPeriodPending = trialProgressPeriod === undefined || trialProgressPeriod === null;

  // 进行中的试炼按「账号 + 角色名」映射到概览行，供试炼列叠加显示
  const trialInProgressByRole = buildTrialInProgressRoleMap(
    options.trialInProgressList ?? [],
    safeAccounts,
  );
  const findTrialInProgress = (account: Account, roleName: string): TrialInProgressWithAccount | undefined =>
    trialInProgressByRole.get(`${account.id}:${normalizeRoleName(roleName)}`);

  rowSources.forEach(({ account, roleId, roleName, inTrial, inBaizhan }) => {
    if (!inTrial || trialPeriodPending) {
      trialCells.set(roleId, { status: 'na', clearedCount: 0, totalCount: TRIAL_WEEKLY_TARGET });
    } else {
      const progress = getTrialWeeklyDrawProgress(
        safeTrialRecords.filter(record => record.roleId === roleId),
        { weekStart: getLastMonday(now), progressPeriod: trialProgressPeriod },
      );
      const cell = resolveActivityCell(
        progress.weeklyUsedDrawCount,
        TRIAL_WEEKLY_TARGET,
        progress.pendingRunCount > 0,
      );
      cell.extraCount = progress.firstClearDrawCount;
      const inProgress = findTrialInProgress(account, roleName);
      if (inProgress) {
        cell.inProgress = true;
        cell.inProgressLabel = formatTrialProgressLabel(inProgress);
      }
      trialCells.set(roleId, cell);
    }

    if (!inBaizhan) {
      baizhanCells.set(roleId, { status: 'na', clearedCount: 0, totalCount: BAIZHAN_WEEKLY_TARGET });
    } else {
      const weeklyCount = safeBaizhanRecords.filter(record => (
        record.roleId === roleId && toTimestamp(record.date) >= periodStart
      )).length;
      baizhanCells.set(roleId, resolveActivityCell(weeklyCount, BAIZHAN_WEEKLY_TARGET, false));
    }
  });

  rowSources.forEach(({ account, role, roleId, roleName, server, region, equipmentScore }, index) => {
    const cells = cellsByRole.get(roleId) ?? {};
    let noneClearedCount = 0;
    let partialClearedCount = 0;
    let pendingClearedCount = 0;
    let completeClearedCount = 0;
    columns.forEach(column => {
      const status = cells[column.key]?.status;
      if (status === 'none') noneClearedCount += 1;
      else if (status === 'partial') partialClearedCount += 1;
      else if (status === 'pending') pendingClearedCount += 1;
      else if (status === 'complete') completeClearedCount += 1;
    });
    roleRows.push({
      roleId,
      roleName,
      server,
      region,
      sect: role.sect,
      martial: role.martial,
      accountId: account.id,
      accountName: account.accountName,
      accountType: account.type,
      equipmentScore,
      password: account.password,
      cells,
      trial: trialCells.get(roleId) ?? { status: 'na', clearedCount: 0, totalCount: TRIAL_WEEKLY_TARGET },
      baizhan: baizhanCells.get(roleId) ?? { status: 'na', clearedCount: 0, totalCount: BAIZHAN_WEEKLY_TARGET },
      noneClearedCount,
      partialClearedCount,
      pendingClearedCount,
      completeClearedCount,
      sourceIndex: index,
    });
  });

  // 行顺序：装分从高到低，未填装分的排最后；装分相同时欠 CD 多的角色排前面，
  // 再相同则保留账号与角色的原有顺序，便于对照账号管理页
  roleRows.sort((a, b) => {
    const scoreA = typeof a.equipmentScore === 'number' && a.equipmentScore > 0 ? a.equipmentScore : -1;
    const scoreB = typeof b.equipmentScore === 'number' && b.equipmentScore > 0 ? b.equipmentScore : -1;
    if (scoreB !== scoreA) return scoreB - scoreA;
    if (b.noneClearedCount !== a.noneClearedCount) return b.noneClearedCount - a.noneClearedCount;
    if (b.partialClearedCount !== a.partialClearedCount) return b.partialClearedCount - a.partialClearedCount;
    if (b.pendingClearedCount !== a.pendingClearedCount) return b.pendingClearedCount - a.pendingClearedCount;
    return a.sourceIndex - b.sourceIndex;
  });

  return {
    columns,
    rows: roleRows.map(({ sourceIndex: _sourceIndex, ...row }) => row),
    disabledColumnCount,
    hiddenColumnCount,
    hasTrialParticipants,
    hasBaizhanParticipants,
    emptyColumnReasons,
  };
}

/** 单元格四态判定：与 RaidDetail 的 getBossClearStatus 完全一致 */
function resolveCellStatus(
  hasPendingRecord: boolean,
  canRun: boolean,
  bossCooldowns: { hasRecord: boolean }[],
): CdCell {
  const totalCount = bossCooldowns.length;
  const clearedCount = bossCooldowns.filter(boss => boss.hasRecord).length;

  if (hasPendingRecord) return { status: 'pending', clearedCount, totalCount: totalCount };
  if (totalCount === 0) {
    return canRun
      ? { status: 'none', clearedCount: 0, totalCount: 0 }
      : { status: 'complete', clearedCount: 0, totalCount: 0 };
  }
  if (clearedCount === 0) return { status: 'none', clearedCount, totalCount };
  if (clearedCount === totalCount) return { status: 'complete', clearedCount, totalCount };
  return { status: 'partial', clearedCount, totalCount };
}

/**
 * 次数型进度（试炼翻牌次数、百战次数）的四态判定。
 *
 * 与副本列同一套语义：待确认优先 → 0 次未清 → 达到目标已清 → 其余部分清。
 * 目标次数固定（试炼 3 次、百战 1 次），所以 `总次数` 恒为 `totalCount`。
 */
function resolveActivityCell(
  clearedCount: number,
  totalCount: number,
  hasPending: boolean,
): CdActivityCell {
  if (hasPending) return { status: 'pending', clearedCount, totalCount };
  if (clearedCount <= 0) return { status: 'none', clearedCount: 0, totalCount };
  if (clearedCount >= totalCount) return { status: 'complete', clearedCount, totalCount };
  return { status: 'partial', clearedCount, totalCount };
}

/** 兼容 ISO 字符串与秒/毫秒时间戳 */
function toTimestamp(value: string | number): number {
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) return 0;
    // 秒级时间戳约 1e9~1e10，毫秒级约 1e12
    return Math.abs(value) < 100_000_000_000 ? value * 1000 : value;
  }
  const parsed = new Date(value).getTime();
  return Number.isFinite(parsed) ? parsed : 0;
}

/** CD 概览三列点击应分发到的目标，集中定义避免各列各写一套判断。 */
export type CdCellClickTarget =
  | { kind: 'raid-confirm' }
  | { kind: 'raid-cell' }
  | { kind: 'trial-cell' }
  | { kind: 'baizhan-cell' }
  | { kind: 'none' };

/**
 * 把单元格点击按"所在模块 + 状态"映射到对应操作。
 *
 * 历史 bug：三类单元格的「待确认」都走同一个团队副本待确认回调，导致点试炼/百战
 * 的待确认错误地打开了团队副本待确认面板。现在只有团队副本的待确认才打开该面板；
 * 试炼、百战的待确认各自回到本模块的记录列表，不适用（na）一律不响应。
 */
export function resolveCdCellClickTarget(
  module: 'raid' | 'trial' | 'baizhan',
  status: CdCellStatus,
): CdCellClickTarget {
  if (status === 'na') return { kind: 'none' };
  if (module === 'raid') {
    return status === 'pending' ? { kind: 'raid-confirm' } : { kind: 'raid-cell' };
  }
  if (module === 'trial') return { kind: 'trial-cell' };
  return { kind: 'baizhan-cell' };
}

/**
 * 按状态决定试炼/百战单元格打开"新增记录"还是"查看记录列表"。
 *
 * 待确认记录必须进列表由用户选中后再确认，不能当成一次"新增"直接补录；
 * 已清进列表查看，未清/部分清才进新增表单；不适用不打开任何弹窗。
 */
export function resolveActivityCellMode(status: CdCellStatus): 'add' | 'view' | null {
  if (status === 'na') return null;
  if (status === 'pending' || status === 'complete') return 'view';
  return 'add';
}

/**
 * CD 概览的账号类型过滤：全部 / 仅本人账号 / 仅代清账号。
 *
 * 概览表里本人号与代清号混在一起，代清多的用户看自己号的时候容易被别人的号干扰，
 * 因此单独提供一个按账号类型收窄的口径，与账号管理页的「全部 / 本人 / 代清」一致。
 */
export type CdAccountTypeFilter = 'all' | 'own' | 'client';

/** 判断某行是否落在当前「本人 / 代清」过滤范围内（'all' 恒为 true）。 */
export function matchesCdAccountTypeFilter(
  accountType: AccountType,
  filter: CdAccountTypeFilter,
): boolean {
  if (filter === 'all') return true;
  if (filter === 'own') return accountType === AccountType.OWN;
  return accountType === AccountType.CLIENT;
}

/**
 * 团队副本「待确认」单元格点击后要打开的记录范围。
 *
 * 用户点击某角色某副本列的「待确认」时，弹窗只应显示这一格对应的记录，
 * 而不是全部角色全部副本的待确认列表。
 */
export interface PendingRecordScope {
  /** 点击所在行的角色 ID */
  roleId: string;
  /** 点击所在列的副本实例（用 raidName 构造规则匹配记录，记录没有 raidId） */
  raid: Raid;
}

/** 判断一条记录是否落在待确认范围内：角色匹配 + 副本实例匹配（与列头判定同一套规则）。 */
export function matchesPendingRecordScope(record: RaidRecord, scope: PendingRecordScope): boolean {
  if (record.roleId !== scope.roleId) return false;
  return matchesRaidInstance(record, scope.raid);
}
