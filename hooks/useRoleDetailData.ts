import { useMemo } from 'react';
import { BaizhanRecord, RaidRecord, TrialPlaceRecord } from '../types';
import {
  aggregateRoleIncome,
  buildSourceBreakdown,
  buildTrialSummary,
  buildWeeklyTrend,
  countRareDrops,
  createRoleRecordMatcher,
  filterByPeriod,
  isCountedRaidRecord,
  sortRecordsByDateDesc,
} from '../utils/roleDetailUtils';
import type {
  RareDropCounts,
  RoleIncomeSummary,
  RoleSourceBreakdownRow,
  RoleTrialSummary,
  WeeklyTrendPoint,
} from '../utils/roleDetailUtils';
import { isConfirmedTrialRecord } from '../utils/trialRecordUtils';

export type {
  RareDropCounts,
  RoleIncomeSummary,
  RoleSourceBreakdownRow,
  RoleTrialSummary,
  WeeklyTrendPoint,
} from '../utils/roleDetailUtils';

/** useRoleDetailData 的入参 */
export interface UseRoleDetailDataInput {
  records: RaidRecord[];
  baizhanRecords: BaizhanRecord[];
  trialRecords: TrialPlaceRecord[];
  roleId: string;
  accountId: string;
  roleName: string;
  server?: string;
  /** 周期起点（毫秒）；null 表示全部周期不过滤 */
  periodStartTime: number | null;
}

/** 角色详情页概览数据（全部为纯计算，不含 UI 状态） */
export interface RoleDetailData {
  /** 全部该角色团队副本记录（含 pending / rejected / scanning），按日期降序 */
  allRoleRaidRecords: RaidRecord[];
  /** 全部该角色百战记录，按日期降序 */
  allRoleBaizhanRecords: BaizhanRecord[];
  /** 全部该角色试炼记录（含 pending），按日期降序 */
  allRoleTrialRecords: TrialPlaceRecord[];
  /** 计入统计且落在周期内的团队副本记录（排除 auto + pending/rejected） */
  countedRaidRecords: RaidRecord[];
  /** 落在周期内的百战记录 */
  countedBaizhanRecords: BaizhanRecord[];
  /**
   * 落在周期内的已确认试炼记录。
   * pending 为自动扫描待确认候选，不参与正式进度 / 翻牌 / 来源统计；
   * 如需展示待确认试炼，请使用 allRoleTrialRecords。
   */
  countedTrialRecords: TrialPlaceRecord[];
  /** 金额聚合（团队 + 百战；含散件估价/支出拆分，scrapsValue 不并入 totalIncome） */
  income: RoleIncomeSummary;
  /** 来源构成三行：团队副本 / 百战异闻录 / 试炼之地 */
  sources: RoleSourceBreakdownRow[];
  /** 按周（周一 07:00 本地时区，与本周统计口径一致）聚合的收支趋势，升序 */
  weeklyTrend: WeeklyTrendPoint[];
  /** 周期内稀有掉落计数（仅计入统计的团队副本） */
  rareDrops: RareDropCounts;
  /** 周期内试炼摘要（已确认记录；可交易装备数需装备表，Hook 不填充 tradableEquipCount） */
  trialSummary: RoleTrialSummary;
}

/**
 * 角色详情页纯数据 Hook。
 *
 * 统计口径与概览（Dashboard）保持一致：
 * - 团队副本：仅排除 `source === 'auto'` 且 `status` 为 pending / rejected 的记录；
 * - 角色匹配：优先 roleId，旧记录缺少 roleId 时回退到账号 + 规范化角色名（+ 区服）；
 * - 周期：由调用方传入 periodStartTime（null 为全部）；
 * - 不依赖 UI 组件或 db，可在测试 / SSR 外单独验证纯工具函数。
 */
export const useRoleDetailData = (input: UseRoleDetailDataInput): RoleDetailData => {
  const {
    records,
    baizhanRecords,
    trialRecords,
    roleId,
    accountId,
    roleName,
    server,
    periodStartTime,
  } = input;

  const roleMatcher = useMemo(
    () => createRoleRecordMatcher({ roleId, accountId, roleName, server }),
    [roleId, accountId, roleName, server]
  );

  const allRoleRaidRecords = useMemo(() => {
    if (!Array.isArray(records)) return [];
    return sortRecordsByDateDesc(records.filter(record => roleMatcher(record)));
  }, [records, roleMatcher]);

  const allRoleBaizhanRecords = useMemo(() => {
    if (!Array.isArray(baizhanRecords)) return [];
    return sortRecordsByDateDesc(baizhanRecords.filter(record => roleMatcher(record)));
  }, [baizhanRecords, roleMatcher]);

  const allRoleTrialRecords = useMemo(() => {
    if (!Array.isArray(trialRecords)) return [];
    return sortRecordsByDateDesc(trialRecords.filter(record => roleMatcher(record)));
  }, [trialRecords, roleMatcher]);

  const countedRaidRecords = useMemo(
    () => filterByPeriod(
      allRoleRaidRecords.filter(record => isCountedRaidRecord(record)),
      periodStartTime
    ),
    [allRoleRaidRecords, periodStartTime]
  );

  const countedBaizhanRecords = useMemo(
    () => filterByPeriod(allRoleBaizhanRecords, periodStartTime),
    [allRoleBaizhanRecords, periodStartTime]
  );

  const countedTrialRecords = useMemo(
    () => filterByPeriod(
      allRoleTrialRecords.filter(record => isConfirmedTrialRecord(record)),
      periodStartTime
    ),
    [allRoleTrialRecords, periodStartTime]
  );

  const income = useMemo(
    () => aggregateRoleIncome(countedRaidRecords, countedBaizhanRecords),
    [countedRaidRecords, countedBaizhanRecords]
  );

  const sources = useMemo(
    () => buildSourceBreakdown(countedRaidRecords, countedBaizhanRecords, countedTrialRecords),
    [countedRaidRecords, countedBaizhanRecords, countedTrialRecords]
  );

  const weeklyTrend = useMemo(
    () => buildWeeklyTrend(countedRaidRecords, countedBaizhanRecords),
    [countedRaidRecords, countedBaizhanRecords]
  );

  const rareDrops = useMemo(
    () => countRareDrops(countedRaidRecords),
    [countedRaidRecords]
  );

  const trialSummary = useMemo(
    () => buildTrialSummary(countedTrialRecords),
    [countedTrialRecords]
  );

  return {
    allRoleRaidRecords,
    allRoleBaizhanRecords,
    allRoleTrialRecords,
    countedRaidRecords,
    countedBaizhanRecords,
    countedTrialRecords,
    income,
    sources,
    weeklyTrend,
    rareDrops,
    trialSummary,
  };
};
