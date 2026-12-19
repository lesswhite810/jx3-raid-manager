import { BaizhanRecord, RaidRecord, Season, TrialPlaceRecord } from '../types';
import { getLastMonday, getSeasonStartTimeMs } from './cooldownManager';
import { SPECIAL_DROP_DEFINITIONS, SpecialDropField } from './rareDropUtils';
import { getRecordScrapsExpense, getRecordScrapsValue } from './scrapsUtils';
import { getBaseServerName } from './serverUtils';
import { calculateTrialFlipStats } from './trialFlipStats';
import {
  getTrialRecordFlipSamples,
  isConfirmedTrialRecord,
} from './trialRecordUtils';

/** 角色详情统计周期：本周 / 本赛季 / 全部 */
export type RoleStatsPeriod = 'week' | 'season' | 'all';

/** 用于匹配记录的角色身份（server 可选，仅旧记录回退匹配时用于避免同名跨服误匹配） */
export interface RoleIdentity {
  roleId: string;
  accountId: string;
  roleName: string;
  server?: string | null;
}

/** 角色记录中与匹配相关的字段；旧数据可能缺少 roleId / roleName / server */
export interface RoleRecordLike {
  roleId?: string | null;
  accountId?: string | null;
  roleName?: string | null;
  server?: string | null;
}

export interface DatedRecordLike {
  date?: string | number | null;
}

export interface RoleIncomeSummary {
  totalIncome: number;
  totalExpense: number;
  totalNet: number;
  /** 散件估价合计（仅 isScrapsBoss 且计入统计的记录；不并入 totalIncome） */
  scrapsValue: number;
  /** 散件支出合计（白名单材料实际购买花费） */
  scrapsExpense: number;
  scrapsNet: number;
}

export type RoleSourceKey = 'raid' | 'baizhan' | 'trial';

export interface RoleSourceBreakdownRow {
  key: RoleSourceKey;
  label: string;
  count: number;
  income: number;
  expense: number;
  net: number;
}

export interface WeeklyTrendPoint {
  /** 该周起始时间戳（周一 07:00 本地时区，与 getLastMonday 及本周统计口径一致） */
  weekStart: number;
  /** 简短周标签，如 `12/08` */
  label: string;
  income: number;
  expense: number;
}

export interface RareDropCounts {
  xuanjing: number;
  maju: number;
  pet: number;
  pendant: number;
  mount: number;
  appearance: number;
  title: number;
  secretBook: number;
  /** 各类稀有掉落计数之和（一条记录可命中多类） */
  total: number;
}

/** 稀有掉落字段与中文标签，供 UI 按固定顺序渲染 */
export const RARE_DROP_ENTRIES: ReadonlyArray<{
  key: Exclude<keyof RareDropCounts, 'total'>;
  field: SpecialDropField;
  label: string;
}> = SPECIAL_DROP_DEFINITIONS.map((definition) => {
  const keyByField: Record<SpecialDropField, Exclude<keyof RareDropCounts, 'total'>> = {
    hasXuanjing: 'xuanjing',
    hasMaJu: 'maju',
    hasPet: 'pet',
    hasPendant: 'pendant',
    hasMount: 'mount',
    hasAppearance: 'appearance',
    hasTitle: 'title',
    hasSecretBook: 'secretBook',
  };
  return {
    key: keyByField[definition.field],
    field: definition.field,
    label: definition.label,
  };
});

export interface RoleTrialSummary {
  /** 周期内已确认的试炼通关记录数（pending 不计入正式统计） */
  periodTrialCount: number;
  /** 翻牌次数（同 calculateTrialFlipStats.drawCount：优先子笔；旧记录父 flippedIndex 合法时兼容计 1 次） */
  totalDraws: number;
  /** 已确认牌位（1-5）的翻牌样本数 */
  knownPositionDraws: number;
  /** 已确认通关的最高层数；无有效层数时为 0 */
  maxLayer: number;
  hasRecords: boolean;
  /**
   * 可交易装备数需要装备表核对，本纯数据模块与 Hook 不接收 equipments，
   * 因此不填充该字段；调用方可根据装备数据另行补充。
   */
  tradableEquipCount?: number;
}

/** 将记录日期（毫秒时间戳数字或可解析字符串）安全转换为毫秒时间戳；非法返回 null */
export const toRecordTimestamp = (date: unknown): number | null => {
  if (typeof date === 'number') {
    if (!Number.isFinite(date)) return null;
    const time = new Date(date).getTime();
    return Number.isFinite(time) ? time : null;
  }
  if (typeof date === 'string') {
    const trimmed = date.trim();
    if (!trimmed) return null;
    // 纯数字字符串按毫秒时间戳处理（Date 无法直接解析这类字符串）
    if (/^-?\d+$/.test(trimmed)) {
      return toRecordTimestamp(Number(trimmed));
    }
    const time = new Date(trimmed).getTime();
    return Number.isFinite(time) ? time : null;
  }
  return null;
};

const toFiniteAmount = (value: unknown): number => {
  if (typeof value === 'number') return Number.isFinite(value) ? value : 0;
  if (typeof value === 'string' && value.trim() !== '') {
    const parsed = Number(value);
    return Number.isFinite(parsed) ? parsed : 0;
  }
  return 0;
};

const asTrimmedString = (value: unknown): string => (
  typeof value === 'string' ? value.trim() : ''
);

/**
 * 规范化角色名用于匹配：
 * - 去掉首尾空白
 * - 去掉 `·服务器` / `@服务器` 后缀（旧记录常见 `风间·梦江南`）
 * - 折叠 `风间 风间` 这类 cleanRoleName 处理的重复名
 */
export const normalizeRoleNameForMatch = (name: unknown): string => {
  if (typeof name !== 'string') return '';
  const trimmed = name.trim();
  if (!trimmed) return '';
  const suffixIndex = trimmed.search(/[·@]/);
  const withoutSuffix = (suffixIndex >= 0 ? trimmed.slice(0, suffixIndex) : trimmed).trim();
  if (!withoutSuffix) return '';
  const parts = withoutSuffix.split(/\s+/).filter(Boolean);
  if (parts.length === 0) return '';
  if (parts.length > 1 && parts.every(part => part === parts[0])) return parts[0];
  return parts.join(' ');
};

/** 服务器名规范化：`电信区 梦江南` 与 `梦江南` 视为同一区服；空值返回空串 */
export const normalizeServerForMatch = (server: unknown): string => {
  const trimmed = asTrimmedString(server);
  if (!trimmed) return '';
  return getBaseServerName(trimmed);
};

interface PreparedRoleIdentity {
  roleId: string;
  accountId: string;
  roleName: string;
  server: string;
}

const prepareRoleIdentity = (role: RoleIdentity | null | undefined): PreparedRoleIdentity => ({
  roleId: asTrimmedString(role?.roleId),
  accountId: asTrimmedString(role?.accountId),
  roleName: normalizeRoleNameForMatch(role?.roleName),
  server: normalizeServerForMatch(role?.server),
});

const matchPreparedRole = (
  record: RoleRecordLike | null | undefined,
  role: PreparedRoleIdentity
): boolean => {
  if (!record || typeof record !== 'object') return false;
  const recordRoleId = asTrimmedString(record.roleId);
  // 记录带有 roleId 时以 roleId 为唯一依据，即使账号/角色名相同也不跨角色误匹配
  if (recordRoleId) {
    return role.roleId !== '' && recordRoleId === role.roleId;
  }
  // 旧数据缺少 roleId（或为空）时才回退到账号 + 角色名 + 区服
  if (!role.accountId || !role.roleName) return false;
  if (asTrimmedString(record.accountId) !== role.accountId) return false;
  if (normalizeRoleNameForMatch(record.roleName) !== role.roleName) return false;
  if (role.server) {
    const recordServer = normalizeServerForMatch(record.server);
    if (recordServer && recordServer !== role.server) return false;
  }
  return true;
};

/**
 * 角色记录匹配纯函数。
 * 优先 `record.roleId === roleId`；仅当记录缺少/空 roleId 时回退到
 * `accountId + 规范化 roleName`，双方都有 server 时还要求基础区服一致。
 */
export const matchesRoleRecord = (
  record: RoleRecordLike | null | undefined,
  role: RoleIdentity
): boolean => matchPreparedRole(record, prepareRoleIdentity(role));

/** 预计算角色身份，生成可复用的匹配函数（供 Hook / 列表过滤使用） */
export const createRoleRecordMatcher = (
  role: RoleIdentity
): ((record: RoleRecordLike | null | undefined) => boolean) => {
  const prepared = prepareRoleIdentity(role);
  return (record) => matchPreparedRole(record, prepared);
};

/**
 * 本周起点 / 赛季起点 / 全部。
 * - week：复用 `getLastMonday(now)`（项目口径：上一个周一 07:00 本地时区）
 * - season：`getSeasonStartTimeMs(season.startDate)`；赛季为空或日期非法返回 null
 * - all：null
 */
export const resolvePeriodStartTime = (
  period: RoleStatsPeriod,
  season?: Pick<Season, 'startDate'> | null,
  now: Date = new Date()
): number | null => {
  if (period === 'week') {
    if (!(now instanceof Date) || !Number.isFinite(now.getTime())) return null;
    const weekStart = getLastMonday(now).getTime();
    return Number.isFinite(weekStart) ? weekStart : null;
  }
  if (period === 'season') {
    if (!season) return null;
    const startTime = getSeasonStartTimeMs(season.startDate);
    return typeof startTime === 'number' && Number.isFinite(startTime) ? startTime : null;
  }
  return null;
};

/**
 * 按周期起点过滤（startTime 为 null 或非有限数字时不过滤）。
 * 非法日期的记录在过滤生效时被排除；不过滤时保持原样，不修改入参。
 */
export const filterByPeriod = <T extends DatedRecordLike>(
  records: readonly T[] | null | undefined,
  startTime: number | null | undefined
): T[] => {
  if (!Array.isArray(records)) return [];
  if (typeof startTime !== 'number' || !Number.isFinite(startTime)) {
    return [...records];
  }
  return records.filter((record) => {
    const timestamp = toRecordTimestamp(record?.date);
    return timestamp !== null && timestamp >= startTime;
  });
};

/** 按日期降序排序的副本；非法日期排在最后，相同时间戳保持原顺序，不修改入参 */
export const sortRecordsByDateDesc = <T extends DatedRecordLike>(
  records: readonly T[] | null | undefined
): T[] => {
  if (!Array.isArray(records)) return [];
  return records
    .map((record, index) => ({ record, index, timestamp: toRecordTimestamp(record?.date) }))
    .sort((a, b) => {
      if (a.timestamp === null && b.timestamp === null) return a.index - b.index;
      if (a.timestamp === null) return 1;
      if (b.timestamp === null) return -1;
      if (a.timestamp !== b.timestamp) return b.timestamp - a.timestamp;
      return a.index - b.index;
    })
    .map(entry => entry.record);
};

/**
 * 团队副本记录是否计入统计。
 * 与 Dashboard 口径一致：仅排除 `source === 'auto'` 且 `status` 为 pending/rejected 的记录。
 * 手动 pending、auto scanning、旧数据（无 source/status）均计入。
 */
export const isCountedRaidRecord = (
  record: Pick<RaidRecord, 'source' | 'status'> | null | undefined
): boolean => {
  if (!record || typeof record !== 'object') return false;
  return !(record.source === 'auto' && (record.status === 'pending' || record.status === 'rejected'));
};

const safeGetScrapsValue = (record: RaidRecord): number => {
  try {
    return toFiniteAmount(getRecordScrapsValue(record));
  } catch {
    return 0;
  }
};

const safeGetScrapsExpense = (record: RaidRecord): number => {
  try {
    return toFiniteAmount(getRecordScrapsExpense(record));
  } catch {
    return 0;
  }
};

/**
 * 金额聚合：团队副本（仅计入统计的记录）+ 百战（全部）。
 * 收入 = goldIncome，支出 = goldExpense（不按记账人/账号类型过滤）。
 * 散件仅统计 `isScrapsBoss` 且计入统计的团队副本；scrapsValue 不并入 totalIncome。
 */
export const aggregateRoleIncome = (
  filteredRaid: readonly RaidRecord[] | null | undefined,
  filteredBaizhan: readonly BaizhanRecord[] | null | undefined
): RoleIncomeSummary => {
  let totalIncome = 0;
  let totalExpense = 0;
  let scrapsValue = 0;
  let scrapsExpense = 0;

  if (Array.isArray(filteredRaid)) {
    for (const record of filteredRaid) {
      if (!record || typeof record !== 'object' || !isCountedRaidRecord(record)) continue;
      totalIncome += toFiniteAmount(record.goldIncome);
      totalExpense += toFiniteAmount(record.goldExpense);
      if (record.isScrapsBoss === true) {
        scrapsValue += safeGetScrapsValue(record);
        scrapsExpense += safeGetScrapsExpense(record);
      }
    }
  }

  if (Array.isArray(filteredBaizhan)) {
    for (const record of filteredBaizhan) {
      if (!record || typeof record !== 'object') continue;
      totalIncome += toFiniteAmount(record.goldIncome);
      totalExpense += toFiniteAmount(record.goldExpense);
    }
  }

  return {
    totalIncome,
    totalExpense,
    totalNet: totalIncome - totalExpense,
    scrapsValue,
    scrapsExpense,
    scrapsNet: scrapsValue - scrapsExpense,
  };
};

/**
 * 来源构成三行（固定顺序：团队副本 / 百战异闻录 / 试炼之地）。
 * - 团队副本：仅计入统计的记录（排除 auto pending/rejected）
 * - 百战异闻录：全部传入记录
 * - 试炼之地：仅已确认记录计次（pending 为自动扫描候选，不参与正式统计），无收支
 */
export const buildSourceBreakdown = (
  filteredRaid: readonly RaidRecord[] | null | undefined,
  filteredBaizhan: readonly BaizhanRecord[] | null | undefined,
  filteredTrial: readonly TrialPlaceRecord[] | null | undefined
): RoleSourceBreakdownRow[] => {
  let raidCount = 0;
  let raidIncome = 0;
  let raidExpense = 0;
  if (Array.isArray(filteredRaid)) {
    for (const record of filteredRaid) {
      if (!record || typeof record !== 'object' || !isCountedRaidRecord(record)) continue;
      raidCount += 1;
      raidIncome += toFiniteAmount(record.goldIncome);
      raidExpense += toFiniteAmount(record.goldExpense);
    }
  }

  let baizhanCount = 0;
  let baizhanIncome = 0;
  let baizhanExpense = 0;
  if (Array.isArray(filteredBaizhan)) {
    for (const record of filteredBaizhan) {
      if (!record || typeof record !== 'object') continue;
      baizhanCount += 1;
      baizhanIncome += toFiniteAmount(record.goldIncome);
      baizhanExpense += toFiniteAmount(record.goldExpense);
    }
  }

  let trialCount = 0;
  if (Array.isArray(filteredTrial)) {
    for (const record of filteredTrial) {
      if (!record || typeof record !== 'object') continue;
      if (isConfirmedTrialRecord(record)) trialCount += 1;
    }
  }

  return [
    {
      key: 'raid',
      label: '团队副本',
      count: raidCount,
      income: raidIncome,
      expense: raidExpense,
      net: raidIncome - raidExpense,
    },
    {
      key: 'baizhan',
      label: '百战异闻录',
      count: baizhanCount,
      income: baizhanIncome,
      expense: baizhanExpense,
      net: baizhanIncome - baizhanExpense,
    },
    {
      key: 'trial',
      label: '试炼之地',
      count: trialCount,
      income: 0,
      expense: 0,
      net: 0,
    },
  ];
};

const formatWeekLabel = (date: Date): string => {
  const month = String(date.getMonth() + 1).padStart(2, '0');
  const day = String(date.getDate()).padStart(2, '0');
  return `${month}/${day}`;
};

/**
 * 按周聚合收入 / 支出趋势。
 * 同时纳入团队副本（仅计入统计的记录）与百战记录；按本地时区分桶，
 * 周起点复用 `getLastMonday`（周一 07:00），与「本周」统计周期严格对齐。
 * 仅输出有有效记录落入的周，按时间升序；空输入 / 全部非法日期返回 []。
 */
export const buildWeeklyTrend = (
  filteredRaid: readonly RaidRecord[] | null | undefined,
  filteredBaizhan: readonly BaizhanRecord[] | null | undefined
): WeeklyTrendPoint[] => {
  const buckets = new Map<number, { income: number; expense: number }>();

  const addToBucket = (dateValue: unknown, incomeValue: unknown, expenseValue: unknown): void => {
    const timestamp = toRecordTimestamp(dateValue);
    if (timestamp === null) return;
    const weekStart = getLastMonday(new Date(timestamp)).getTime();
    if (!Number.isFinite(weekStart)) return;
    let bucket = buckets.get(weekStart);
    if (!bucket) {
      bucket = { income: 0, expense: 0 };
      buckets.set(weekStart, bucket);
    }
    bucket.income += toFiniteAmount(incomeValue);
    bucket.expense += toFiniteAmount(expenseValue);
  };

  if (Array.isArray(filteredRaid)) {
    for (const record of filteredRaid) {
      if (!record || typeof record !== 'object' || !isCountedRaidRecord(record)) continue;
      addToBucket(record.date, record.goldIncome, record.goldExpense);
    }
  }

  if (Array.isArray(filteredBaizhan)) {
    for (const record of filteredBaizhan) {
      if (!record || typeof record !== 'object') continue;
      addToBucket(record.date, record.goldIncome, record.goldExpense);
    }
  }

  return [...buckets.entries()]
    .sort((a, b) => a[0] - b[0])
    .map(([weekStart, bucket]) => ({
      weekStart,
      label: formatWeekLabel(new Date(weekStart)),
      income: bucket.income,
      expense: bucket.expense,
    }));
};

const createEmptyRareDropCounts = (): RareDropCounts => ({
  xuanjing: 0,
  maju: 0,
  pet: 0,
  pendant: 0,
  mount: 0,
  appearance: 0,
  title: 0,
  secretBook: 0,
  total: 0,
});

/**
 * 稀有掉落计数（玄晶 / 马具 / 宠物 / 挂件 / 坐骑 / 外观 / 称号 / 秘籍）。
 * 仅统计计入统计的团队副本记录（排除 auto pending/rejected）；total 为各分类计数之和，
 * 同一条记录可同时贡献多个分类（与 Dashboard 的字段口径一致）。
 */
export const countRareDrops = (
  filteredRaid: readonly RaidRecord[] | null | undefined
): RareDropCounts => {
  const counts = createEmptyRareDropCounts();
  if (!Array.isArray(filteredRaid)) return counts;

  for (const record of filteredRaid) {
    if (!record || typeof record !== 'object' || !isCountedRaidRecord(record)) continue;
    for (const entry of RARE_DROP_ENTRIES) {
      if (record[entry.field] === true) {
        counts[entry.key] += 1;
      }
    }
  }

  counts.total = RARE_DROP_ENTRIES.reduce((sum, entry) => sum + counts[entry.key], 0);
  return counts;
};

/**
 * 试炼翻牌次数（与 Dashboard / calculateTrialFlipStats.drawCount 同口径）：
 * 待确认记录不计；新记录优先取可统计子笔（有自动子笔时仅取自动子笔，避免与手工重复计数）；
 * 旧记录 draws 为空时不虚构子笔，仅当已确认且父 flippedIndex 为 1-5 时兼容计 1 次。
 */
export const countTrialFlippedDraws = (
  records: readonly TrialPlaceRecord[] | null | undefined
): number => {
  if (!Array.isArray(records)) return 0;
  let count = 0;
  for (const record of records) {
    if (!record || typeof record !== 'object' || !isConfirmedTrialRecord(record)) continue;
    count += getTrialRecordFlipSamples(record).length;
  }
  return count;
};

/**
 * 试炼摘要：周期内已确认通关数、翻牌次数、已知牌位样本数、最高层数。
 * 空输入 / 非法数据安全返回零值摘要。可交易装备数需要装备表，不在此计算。
 */
export const buildTrialSummary = (
  records: readonly TrialPlaceRecord[] | null | undefined
): RoleTrialSummary => {
  const confirmedRecords = Array.isArray(records)
    ? records.filter((record): record is TrialPlaceRecord => (
        Boolean(record) && typeof record === 'object' && isConfirmedTrialRecord(record)
      ))
    : [];

  if (confirmedRecords.length === 0) {
    return {
      periodTrialCount: 0,
      totalDraws: 0,
      knownPositionDraws: 0,
      maxLayer: 0,
      hasRecords: false,
    };
  }

  const flipStats = calculateTrialFlipStats(confirmedRecords);
  let maxLayer = 0;
  for (const record of confirmedRecords) {
    const layer = Number(record.layer);
    if (Number.isFinite(layer) && layer > maxLayer) maxLayer = layer;
  }

  return {
    periodTrialCount: flipStats.totalRecords,
    totalDraws: flipStats.drawCount,
    knownPositionDraws: flipStats.knownPositionDrawCount,
    maxLayer,
    hasRecords: true,
  };
};
