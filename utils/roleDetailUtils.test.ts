import { describe, expect, it } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { BaizhanRecord, RaidRecord, TrialDraw, TrialPlaceRecord } from '../types';
import { useRoleDetailData } from '../hooks/useRoleDetailData';
import type { RoleDetailData, UseRoleDetailDataInput } from '../hooks/useRoleDetailData';
import {
  RARE_DROP_ENTRIES,
  aggregateRoleIncome,
  buildSourceBreakdown,
  buildTrialSummary,
  buildWeeklyTrend,
  countRareDrops,
  countTrialFlippedDraws,
  createRoleRecordMatcher,
  filterByPeriod,
  isCountedRaidRecord,
  matchesRoleRecord,
  normalizeRoleNameForMatch,
  normalizeServerForMatch,
  resolvePeriodStartTime,
  sortRecordsByDateDesc,
  toRecordTimestamp,
} from './roleDetailUtils';
import type { RoleIdentity } from './roleDetailUtils';

let sequence = 0;
const nextId = (prefix: string): string => `${prefix}-${++sequence}`;

const ROLE: RoleIdentity = {
  roleId: 'role-1',
  accountId: 'acc-1',
  roleName: '风间',
  server: '电信区 梦江南',
};

const makeRaid = (overrides: Partial<RaidRecord> = {}): RaidRecord => ({
  id: nextId('raid'),
  accountId: ROLE.accountId,
  roleId: ROLE.roleId,
  roleName: ROLE.roleName,
  server: '梦江南',
  raidName: '10人普通洛阳之战',
  date: new Date(2026, 11, 8, 12, 0, 0, 0).getTime(),
  goldIncome: 0,
  hasXuanjing: false,
  source: 'manual',
  status: 'confirmed',
  ...overrides,
});

const makeBaizhan = (overrides: Partial<BaizhanRecord> = {}): BaizhanRecord => ({
  id: nextId('baizhan'),
  accountId: ROLE.accountId,
  roleId: ROLE.roleId,
  roleName: ROLE.roleName,
  server: '梦江南',
  date: new Date(2026, 11, 9, 12, 0, 0, 0).getTime(),
  goldIncome: 0,
  type: 'baizhan',
  ...overrides,
});

const makeDraw = (flippedIndex: number, source: 'auto' | 'manual' = 'auto'): TrialDraw => {
  const id = nextId('draw');
  return {
    id,
    sourceKey: id,
    sequence: 1,
    source,
    receiptTime: 0,
    flippedIndex,
    rewardItems: [],
    card1: '',
    card2: '',
    card3: '',
    card4: '',
    card5: '',
  };
};

const makeTrial = (overrides: Partial<TrialPlaceRecord> = {}): TrialPlaceRecord => ({
  id: nextId('trial'),
  accountId: ROLE.accountId,
  roleId: ROLE.roleId,
  roleName: ROLE.roleName,
  server: '梦江南',
  date: new Date(2026, 11, 10, 12, 0, 0, 0).getTime(),
  layer: 50,
  bosses: ['', '', ''],
  card1: '',
  card2: '',
  card3: '',
  card4: '',
  card5: '',
  flippedIndex: 0,
  type: 'trial',
  source: 'manual',
  status: 'confirmed',
  draws: [],
  ...overrides,
});

describe('resolvePeriodStartTime', () => {
  it('本周起点复用 getLastMonday（周一 07:00 本地时区）', () => {
    const expectedThisWeek = new Date(2026, 11, 14, 7, 0, 0, 0).getTime();
    const expectedLastWeek = new Date(2026, 11, 7, 7, 0, 0, 0).getTime();

    expect(resolvePeriodStartTime('week', undefined, new Date(2026, 11, 16, 12, 0, 0, 0)))
      .toBe(expectedThisWeek);
    expect(resolvePeriodStartTime('week', null, new Date(2026, 11, 15, 0, 0, 0, 0)))
      .toBe(expectedThisWeek);
    // 周一 07:00 前仍属于上一周
    expect(resolvePeriodStartTime('week', null, new Date(2026, 11, 14, 3, 0, 0, 0)))
      .toBe(expectedLastWeek);
    // 周一 07:00 整进入新一周
    expect(resolvePeriodStartTime('week', null, new Date(2026, 11, 14, 7, 0, 0, 0)))
      .toBe(expectedThisWeek);
    // 周日晚上仍属于本周
    expect(resolvePeriodStartTime('week', null, new Date(2026, 11, 13, 23, 0, 0, 0)))
      .toBe(expectedLastWeek);
  });

  it('赛季起点直接使用赛季开始时间，兼容秒 / 毫秒并拒绝缺失或非法日期', () => {
    const startMs = new Date(2026, 9, 1, 8, 0, 0, 0).getTime();
    expect(resolvePeriodStartTime('season', { startDate: startMs / 1000 }, new Date()))
      .toBe(startMs);
    expect(resolvePeriodStartTime('season', { startDate: startMs }, new Date()))
      .toBe(startMs);
    expect(resolvePeriodStartTime('season', null, new Date())).toBeNull();
    expect(resolvePeriodStartTime('season', undefined, new Date())).toBeNull();
    expect(resolvePeriodStartTime('season', { startDate: Number.NaN }, new Date())).toBeNull();
    expect(resolvePeriodStartTime('season', { startDate: Number.POSITIVE_INFINITY }, new Date()))
      .toBeNull();
  });

  it('全部周期与非法 now 返回 null', () => {
    expect(resolvePeriodStartTime('all', { startDate: 123 }, new Date())).toBeNull();
    expect(resolvePeriodStartTime('week', null, new Date('not-a-date'))).toBeNull();
    expect(resolvePeriodStartTime('week', null, new Date(Number.NaN))).toBeNull();
  });
});

describe('角色记录匹配', () => {
  it('优先按 roleId 匹配，即使账号 / 角色名不同', () => {
    expect(matchesRoleRecord({
      roleId: 'role-1',
      accountId: 'other-account',
      roleName: '别的角色',
      server: '电信区 剑胆琴心',
    }, ROLE)).toBe(true);
  });

  it('记录带有不匹配的非空 roleId 时绝不回退到账号 + 角色名', () => {
    expect(matchesRoleRecord({
      roleId: 'role-2',
      accountId: 'acc-1',
      roleName: '风间',
      server: '电信区 梦江南',
    }, ROLE)).toBe(false);
  });

  it('旧数据缺少 roleId 时回退到账号 + 角色名 + 区服', () => {
    expect(matchesRoleRecord({ accountId: 'acc-1', roleName: '风间' }, ROLE)).toBe(true);
    expect(matchesRoleRecord({
      roleId: '',
      accountId: 'acc-1',
      roleName: '风间',
      server: '梦江南',
    }, ROLE)).toBe(true);
    expect(matchesRoleRecord({
      roleId: '   ',
      accountId: 'acc-1',
      roleName: '风间',
      server: '电信区 梦江南',
    }, ROLE)).toBe(true);
    // 旧记录缺少区服时不因此拒绝
    expect(matchesRoleRecord({
      roleId: '',
      accountId: 'acc-1',
      roleName: '风间',
      server: undefined,
    }, ROLE)).toBe(true);
  });

  it('旧记录回退时账号 / 角色名 / 基础区服任一不一致则不匹配', () => {
    expect(matchesRoleRecord({ accountId: 'acc-2', roleName: '风间' }, ROLE)).toBe(false);
    expect(matchesRoleRecord({ accountId: 'acc-1', roleName: '风雪' }, ROLE)).toBe(false);
    expect(matchesRoleRecord({
      accountId: 'acc-1',
      roleName: '风间',
      server: '电信区 剑胆琴心',
    }, ROLE)).toBe(false);
    expect(matchesRoleRecord({ accountId: 'acc-1', roleName: '' }, ROLE)).toBe(false);
    expect(matchesRoleRecord({ accountId: '', roleName: '风间' }, ROLE)).toBe(false);
  });

  it('角色未提供区服时不过滤记录区服', () => {
    const roleWithoutServer: RoleIdentity = { ...ROLE, server: undefined };
    expect(matchesRoleRecord({
      accountId: 'acc-1',
      roleName: '风间',
      server: '电信区 剑胆琴心',
    }, roleWithoutServer)).toBe(true);
  });

  it('规范化角色名：去掉 ·服务器 / @服务器 后缀并折叠重复名', () => {
    expect(normalizeRoleNameForMatch('风间·梦江南')).toBe('风间');
    expect(normalizeRoleNameForMatch('风间@梦江南')).toBe('风间');
    expect(normalizeRoleNameForMatch('风间 风间')).toBe('风间');
    expect(normalizeRoleNameForMatch('  风间  ')).toBe('风间');
    expect(normalizeRoleNameForMatch('风间 风间·梦江南')).toBe('风间');
    expect(normalizeRoleNameForMatch('')).toBe('');
    expect(normalizeRoleNameForMatch('·梦江南')).toBe('');
    expect(normalizeRoleNameForMatch(undefined)).toBe('');
    expect(normalizeRoleNameForMatch(123)).toBe('');
    expect(normalizeServerForMatch('电信区 梦江南')).toBe('梦江南');
    expect(normalizeServerForMatch('梦江南')).toBe('梦江南');
    expect(normalizeServerForMatch('')).toBe('');
    expect(normalizeServerForMatch(null)).toBe('');
  });

  it('旧记录角色名带后缀或重复名仍可匹配', () => {
    expect(matchesRoleRecord({
      roleId: '',
      accountId: 'acc-1',
      roleName: '风间·梦江南',
      server: '梦江南',
    }, ROLE)).toBe(true);
    expect(matchesRoleRecord({
      roleId: '',
      accountId: 'acc-1',
      roleName: '风间 风间',
    }, ROLE)).toBe(true);
    expect(matchesRoleRecord({
      roleId: '',
      accountId: 'acc-1',
      roleName: '风间@梦江南',
    }, ROLE)).toBe(true);
    // 传入的目标角色名本身带后缀 / 重复名时同样规范化
    expect(matchesRoleRecord({
      roleId: '',
      accountId: 'acc-1',
      roleName: '风间',
    }, { ...ROLE, roleName: '风间·梦江南' })).toBe(true);
    expect(matchesRoleRecord({
      roleId: '',
      accountId: 'acc-1',
      roleName: '风间',
    }, { ...ROLE, roleName: '风间 风间' })).toBe(true);
  });

  it('目标缺少账号或角色名时旧记录无法回退匹配，但直接 roleId 匹配仍成立', () => {
    const namelessRole: RoleIdentity = { roleId: 'role-1', accountId: 'acc-1', roleName: '' };
    expect(matchesRoleRecord({ accountId: 'acc-1', roleName: '风间' }, namelessRole)).toBe(false);
    expect(matchesRoleRecord({ roleId: 'role-1' }, namelessRole)).toBe(true);
    expect(matchesRoleRecord({ roleId: 'other', accountId: 'acc-1', roleName: '风间' }, {
      ...ROLE,
      accountId: '',
    })).toBe(false);
  });

  it('空记录安全返回 false，createRoleRecordMatcher 可复用', () => {
    expect(matchesRoleRecord(null, ROLE)).toBe(false);
    expect(matchesRoleRecord(undefined, ROLE)).toBe(false);
    expect(matchesRoleRecord({}, ROLE)).toBe(false);

    const matcher = createRoleRecordMatcher(ROLE);
    expect(matcher({ roleId: 'role-1' })).toBe(true);
    expect(matcher({ accountId: 'acc-1', roleName: '风间·梦江南' })).toBe(true);
    expect(matcher({ roleId: 'role-2', accountId: 'acc-1', roleName: '风间' })).toBe(false);
    expect(matcher(null)).toBe(false);
    expect(matcher(undefined)).toBe(false);
  });
});

describe('isCountedRaidRecord', () => {
  it('仅排除 auto 来源的 pending / rejected 记录', () => {
    expect(isCountedRaidRecord({ source: 'auto', status: 'pending' })).toBe(false);
    expect(isCountedRaidRecord({ source: 'auto', status: 'rejected' })).toBe(false);
    expect(isCountedRaidRecord({ source: 'auto', status: 'confirmed' })).toBe(true);
    expect(isCountedRaidRecord({ source: 'auto', status: 'scanning' })).toBe(true);
  });

  it('manual 来源（包括 manual pending / rejected）与旧数据均计入', () => {
    expect(isCountedRaidRecord({ source: 'manual', status: 'pending' })).toBe(true);
    expect(isCountedRaidRecord({ source: 'manual', status: 'rejected' })).toBe(true);
    expect(isCountedRaidRecord({ source: 'manual', status: 'confirmed' })).toBe(true);
    expect(isCountedRaidRecord({ source: 'manual', status: 'scanning' })).toBe(true);
    // 旧数据缺少 source / status
    expect(isCountedRaidRecord({})).toBe(true);
    expect(isCountedRaidRecord({ status: 'pending' })).toBe(true);
    expect(isCountedRaidRecord({ source: 'manual' })).toBe(true);
    expect(isCountedRaidRecord({ source: 'auto' })).toBe(true);
  });

  it('空值安全返回 false', () => {
    expect(isCountedRaidRecord(null)).toBe(false);
    expect(isCountedRaidRecord(undefined)).toBe(false);
  });
});

describe('toRecordTimestamp / filterByPeriod / sortRecordsByDateDesc', () => {
  it('日期解析兼容毫秒数字、数字字符串与 ISO 字符串', () => {
    const ms = new Date(2026, 11, 14, 7, 0, 0, 0).getTime();
    expect(toRecordTimestamp(ms)).toBe(ms);
    expect(toRecordTimestamp(String(ms))).toBe(ms);
    expect(toRecordTimestamp(new Date(ms).toISOString())).toBe(ms);
    expect(toRecordTimestamp('')).toBeNull();
    expect(toRecordTimestamp('   ')).toBeNull();
    expect(toRecordTimestamp('not-a-date')).toBeNull();
    expect(toRecordTimestamp(Number.NaN)).toBeNull();
    expect(toRecordTimestamp(Number.POSITIVE_INFINITY)).toBeNull();
    expect(toRecordTimestamp(1e300)).toBeNull();
    expect(toRecordTimestamp(null)).toBeNull();
    expect(toRecordTimestamp(undefined)).toBeNull();
    expect(toRecordTimestamp({})).toBeNull();
  });

  it('按周期起点过滤：包含等于起点的记录，排除起点之前的记录', () => {
    const start = new Date(2026, 11, 14, 7, 0, 0, 0).getTime();
    const before = makeRaid({ date: new Date(2026, 11, 14, 6, 59, 59, 999).getTime() });
    const atStart = makeRaid({ date: start });
    const isoAtStart = makeRaid({ date: new Date(start).toISOString() });
    const numericStringAtStart = makeRaid({ date: String(start) });
    const beforeIso = makeRaid({ date: new Date(start - 1).toISOString() });
    const after = makeRaid({ date: new Date(2026, 11, 15, 0, 0, 0, 0).getTime() });

    const filtered = filterByPeriod(
      [before, atStart, isoAtStart, numericStringAtStart, beforeIso, after],
      start
    );
    expect(filtered.map(record => record.id)).toEqual([
      atStart.id,
      isoAtStart.id,
      numericStringAtStart.id,
      after.id,
    ]);
  });

  it('startTime 为 null 时不过滤，并保留非法日期记录；返回浅拷贝不修改入参', () => {
    const valid = makeRaid({ date: new Date(2026, 11, 1, 12, 0, 0, 0).getTime() });
    const invalid = makeRaid({ date: 'not-a-date' });
    const input = [invalid, valid];
    const result = filterByPeriod(input, null);
    expect(result.map(record => record.id)).toEqual([invalid.id, valid.id]);
    expect(result).not.toBe(input);
    expect(input.map(record => record.id)).toEqual([invalid.id, valid.id]);
  });

  it('过滤生效时剔除非法日期；非有限 startTime 视为不过滤', () => {
    const start = new Date(2026, 11, 14, 7, 0, 0, 0).getTime();
    const valid = makeRaid({ date: start });
    const invalidDates = [
      makeRaid({ date: 'not-a-date' }),
      makeRaid({ date: '' }),
      makeRaid({ date: Number.NaN }),
      makeRaid({ date: Number.POSITIVE_INFINITY }),
      makeRaid({ date: 1e300 }),
    ];
    expect(filterByPeriod([...invalidDates, valid], start).map(record => record.id))
      .toEqual([valid.id]);

    expect(filterByPeriod([...invalidDates, valid], Number.NaN)).toHaveLength(invalidDates.length + 1);
    expect(filterByPeriod([...invalidDates, valid], undefined)).toHaveLength(invalidDates.length + 1);
  });

  it('空数组 / null / undefined 安全返回空数组', () => {
    expect(filterByPeriod([], 0)).toEqual([]);
    expect(filterByPeriod(null, 0)).toEqual([]);
    expect(filterByPeriod(undefined, 0)).toEqual([]);
    expect(sortRecordsByDateDesc(null)).toEqual([]);
    expect(sortRecordsByDateDesc(undefined)).toEqual([]);
    expect(sortRecordsByDateDesc([])).toEqual([]);
  });

  it('按日期降序排序：非法日期排最后、相同时间保持原顺序、不修改入参', () => {
    const older = makeRaid({ date: new Date(2026, 10, 1, 12, 0, 0, 0).getTime() });
    const invalidFirst = makeRaid({ date: 'bad-date' });
    const newest = makeRaid({ date: new Date(2026, 11, 16, 12, 0, 0, 0).getTime() });
    const sameTimeLater = makeRaid({ date: newest.date });
    const invalidSecond = makeRaid({ date: Number.NaN });
    const input = [older, invalidFirst, newest, sameTimeLater, invalidSecond];

    const sorted = sortRecordsByDateDesc(input);
    expect(sorted.map(record => record.id)).toEqual([
      newest.id,
      sameTimeLater.id,
      older.id,
      invalidFirst.id,
      invalidSecond.id,
    ]);
    expect(input.map(record => record.id)).toEqual([
      older.id,
      invalidFirst.id,
      newest.id,
      sameTimeLater.id,
      invalidSecond.id,
    ]);
  });
});

describe('aggregateRoleIncome', () => {
  it('聚合团队副本与百战收支，排除 auto pending/rejected 与未计入统计的散件', () => {
    const r1 = makeRaid({
      goldIncome: 1000,
      goldExpense: 200,
      isScrapsBoss: true,
      scrapsValue: 800,
      scrapsExpense: 300,
    });
    const r2AutoPending = makeRaid({
      source: 'auto',
      status: 'pending',
      goldIncome: 5000,
      goldExpense: 0,
      isScrapsBoss: true,
      scrapsValue: 5000,
      scrapsExpense: 1000,
    });
    const r3AutoRejected = makeRaid({
      source: 'auto',
      status: 'rejected',
      goldIncome: 4000,
      isScrapsBoss: true,
      scrapsValue: 4000,
    });
    const r4NotScrapsBoss = makeRaid({
      goldIncome: 500,
      goldExpense: 100,
      isScrapsBoss: false,
      scrapsValue: 999,
      scrapsExpense: 777,
    });
    const r5ManualPending = makeRaid({
      source: 'manual',
      status: 'pending',
      goldIncome: 300,
      isScrapsBoss: true,
      scrapsValue: 40,
    });
    const r6WithItems = makeRaid({
      source: 'auto',
      status: 'confirmed',
      goldIncome: 100,
      goldExpense: 20,
      isScrapsBoss: true,
      // 清单非空时以归一化清单重算估价（50 + 20 = 70），忽略快照 999
      scrapsValue: 999,
      scrapsItems: [
        { name: '玛瑙', count: 10, unitPrice: 5, category: 'material', priceSource: 'jx3box' },
        { name: '装备', count: 1, unitPrice: 20, totalPrice: 12, category: 'equipment', priceSource: 'npc' },
      ],
    });
    const baizhan1 = makeBaizhan({ goldIncome: 300, goldExpense: 50 });
    const baizhan2 = makeBaizhan({ goldIncome: 100 });

    const result = aggregateRoleIncome(
      [r1, r2AutoPending, r3AutoRejected, r4NotScrapsBoss, r5ManualPending, r6WithItems],
      [baizhan1, baizhan2]
    );

    expect(result).toEqual({
      // 1000 + 500 + 300 + 100 + 300 + 100；散件估价不计入 totalIncome
      totalIncome: 2300,
      // 200 + 100 + 20 + 50；缺失 goldExpense 视为 0
      totalExpense: 370,
      totalNet: 1930,
      // 仅 r1(800) + r5(40) + r6(70)
      scrapsValue: 910,
      // 仅 r1(300) + r5(0) + r6(12)（r6 的 scrapsExpense 缺失时由清单 totalPrice 求和）
      scrapsExpense: 312,
      scrapsNet: 598,
    });
  });

  it('散件估价与收入分开统计，totalNet 只由收支决定', () => {
    const result = aggregateRoleIncome([
      makeRaid({ goldIncome: 0, goldExpense: 0, isScrapsBoss: true, scrapsValue: 500, scrapsExpense: 100 }),
    ], []);
    expect(result).toEqual({
      totalIncome: 0,
      totalExpense: 0,
      totalNet: 0,
      scrapsValue: 500,
      scrapsExpense: 100,
      scrapsNet: 400,
    });
  });

  it('空输入 / null / undefined 返回全零', () => {
    const zero = {
      totalIncome: 0,
      totalExpense: 0,
      totalNet: 0,
      scrapsValue: 0,
      scrapsExpense: 0,
      scrapsNet: 0,
    };
    expect(aggregateRoleIncome([], [])).toEqual(zero);
    expect(aggregateRoleIncome(null, null)).toEqual(zero);
    expect(aggregateRoleIncome(undefined, undefined)).toEqual(zero);
  });

  it('非法金额按 0 处理，不传播 NaN / Infinity', () => {
    const result = aggregateRoleIncome([
      makeRaid({
        source: 'auto',
        status: 'confirmed',
        goldIncome: Number.NaN,
        goldExpense: Number.POSITIVE_INFINITY,
        isScrapsBoss: true,
        scrapsValue: Number.POSITIVE_INFINITY,
        scrapsExpense: Number.NaN,
      }),
    ], [makeBaizhan({ goldIncome: Number.NaN, goldExpense: undefined })]);
    expect(result).toEqual({
      totalIncome: 0,
      totalExpense: 0,
      totalNet: 0,
      scrapsValue: 0,
      scrapsExpense: 0,
      scrapsNet: 0,
    });
  });

  it('异常散件清单不抛出，退化为 0', () => {
    const broken = makeRaid({
      isScrapsBoss: true,
      scrapsValue: 120,
      // 运行时脏数据：scrapsItems 不是数组但有 length，触发归一化异常
      scrapsItems: { length: 1 } as unknown as RaidRecord['scrapsItems'],
    });
    const result = aggregateRoleIncome([broken], []);
    expect(result.scrapsValue).toBe(0);
    expect(result.scrapsExpense).toBe(0);
    expect(result.totalIncome).toBe(0);
  });
});

describe('buildSourceBreakdown', () => {
  it('固定输出三行，团队排除 auto pending/rejected、试炼仅已确认计次且无收支', () => {
    const raids = [
      makeRaid({ goldIncome: 100, goldExpense: 20, source: 'manual', status: 'confirmed' }),
      makeRaid({ goldIncome: 50, goldExpense: 5, source: 'manual', status: 'pending' }),
      makeRaid({ goldIncome: 30, source: 'auto', status: 'scanning' }),
      makeRaid({ goldIncome: 999, goldExpense: 99, source: 'auto', status: 'pending' }),
      makeRaid({ goldIncome: 888, goldExpense: 88, source: 'auto', status: 'rejected' }),
    ];
    const baizhanRecords = [
      makeBaizhan({ goldIncome: 300, goldExpense: 50 }),
      makeBaizhan({ goldIncome: 100 }),
    ];
    const trials = [
      makeTrial({ layer: 80, flippedIndex: 2, draws: [makeDraw(1)] }),
      makeTrial({ layer: 60, flippedIndex: 0, draws: [] }),
      makeTrial({ layer: 120, status: 'pending', flippedIndex: 1, draws: [makeDraw(1)] }),
    ];

    expect(buildSourceBreakdown(raids, baizhanRecords, trials)).toEqual([
      { key: 'raid', label: '团队副本', count: 3, income: 180, expense: 25, net: 155 },
      { key: 'baizhan', label: '百战异闻录', count: 2, income: 400, expense: 50, net: 350 },
      { key: 'trial', label: '试炼之地', count: 2, income: 0, expense: 0, net: 0 },
    ]);
  });

  it('空数组 / null / undefined 仍返回三行零值', () => {
    const expected = [
      { key: 'raid', label: '团队副本', count: 0, income: 0, expense: 0, net: 0 },
      { key: 'baizhan', label: '百战异闻录', count: 0, income: 0, expense: 0, net: 0 },
      { key: 'trial', label: '试炼之地', count: 0, income: 0, expense: 0, net: 0 },
    ];
    expect(buildSourceBreakdown([], [], [])).toEqual(expected);
    expect(buildSourceBreakdown(null, null, null)).toEqual(expected);
    expect(buildSourceBreakdown(undefined, undefined, undefined)).toEqual(expected);
  });
});

describe('buildWeeklyTrend', () => {
  it('按本地周一 07:00 分桶，升序输出团队 + 百战的收入与支出，忽略未计入统计与非法日期', () => {
    const weekNov30 = new Date(2026, 10, 30, 7, 0, 0, 0).getTime();
    const weekDec7 = new Date(2026, 11, 7, 7, 0, 0, 0).getTime();
    const weekDec14 = new Date(2026, 11, 14, 7, 0, 0, 0).getTime();

    const raids = [
      // 12/08 周二 -> 12/07 周
      makeRaid({ date: new Date(2026, 11, 8, 10, 0, 0, 0).getTime(), goldIncome: 100, goldExpense: 20 }),
      // 周一 07:00 前 -> 仍属于 12/07 周
      makeRaid({ date: new Date(2026, 11, 14, 3, 0, 0, 0).getTime(), goldIncome: 50 }),
      // 周一 07:00 后 -> 12/14 周
      makeRaid({ date: new Date(2026, 11, 14, 9, 0, 0, 0).getTime(), goldIncome: 200, goldExpense: 30 }),
      // 未计入统计的自动候选不应进入趋势
      makeRaid({
        date: new Date(2026, 11, 9, 10, 0, 0, 0).getTime(),
        goldIncome: 9999,
        goldExpense: 999,
        source: 'auto',
        status: 'pending',
      }),
      makeRaid({
        date: new Date(2026, 11, 9, 11, 0, 0, 0).getTime(),
        goldIncome: 777,
        source: 'auto',
        status: 'rejected',
      }),
      makeRaid({ date: 'not-a-date', goldIncome: 5000, goldExpense: 1 }),
      makeRaid({ date: Number.NaN, goldIncome: 5000 }),
    ];
    const baizhanRecords = [
      // 12/01 周二 -> 11/30 周
      makeBaizhan({ date: new Date(2026, 11, 1, 12, 0, 0, 0).getTime(), goldIncome: 10, goldExpense: 1 }),
      // ISO 字符串日期同样进入 12/07 周
      makeBaizhan({
        date: new Date(2026, 11, 9, 12, 0, 0, 0).toISOString(),
        goldIncome: 80,
        goldExpense: 10,
      }),
      makeBaizhan({ date: new Date(2026, 11, 16, 12, 0, 0, 0).getTime(), goldIncome: 40, goldExpense: 5 }),
      makeBaizhan({ date: '', goldIncome: 1000 }),
    ];

    expect(buildWeeklyTrend(raids, baizhanRecords)).toEqual([
      { weekStart: weekNov30, label: '11/30', income: 10, expense: 1 },
      { weekStart: weekDec7, label: '12/07', income: 230, expense: 30 },
      { weekStart: weekDec14, label: '12/14', income: 240, expense: 35 },
    ]);
  });

  it('空输入 / null / 全部非法日期返回空数组', () => {
    expect(buildWeeklyTrend([], [])).toEqual([]);
    expect(buildWeeklyTrend(null, null)).toEqual([]);
    expect(buildWeeklyTrend(undefined, undefined)).toEqual([]);
    expect(buildWeeklyTrend([makeRaid({ date: 'invalid' })], [makeBaizhan({ date: Number.NaN })]))
      .toEqual([]);
  });

  it('只有支出或只有百战的周也会生成桶，金额为 0 的有效记录生成零值点', () => {
    const weekDec7 = new Date(2026, 11, 7, 7, 0, 0, 0).getTime();
    const weekDec14 = new Date(2026, 11, 14, 7, 0, 0, 0).getTime();
    const baizhanOnly = [
      makeBaizhan({ date: new Date(2026, 11, 9, 12, 0, 0, 0).getTime(), goldIncome: 0, goldExpense: 25 }),
    ];
    const zeroRaid = [
      makeRaid({ date: new Date(2026, 11, 16, 9, 0, 0, 0).getTime(), goldIncome: 0, goldExpense: 0 }),
    ];
    expect(buildWeeklyTrend([], baizhanOnly)).toEqual([
      { weekStart: weekDec7, label: '12/07', income: 0, expense: 25 },
    ]);
    expect(buildWeeklyTrend(zeroRaid, [])).toEqual([
      { weekStart: weekDec14, label: '12/14', income: 0, expense: 0 },
    ]);
    expect(buildWeeklyTrend([makeRaid({ date: 'bad', goldIncome: 100 })], baizhanOnly)).toEqual([
      { weekStart: weekDec7, label: '12/07', income: 0, expense: 25 },
    ]);
  });
});

describe('countRareDrops', () => {
  it('按现有分类计数并汇总 total，排除 auto pending/rejected', () => {
    const allFlags: Partial<RaidRecord> = {
      hasXuanjing: true,
      hasMaJu: true,
      hasPet: true,
      hasPendant: true,
      hasMount: true,
      hasAppearance: true,
      hasTitle: true,
      hasSecretBook: true,
    };
    const records = [
      makeRaid(allFlags),
      makeRaid({ hasXuanjing: true, hasPendant: true }),
      makeRaid({ ...allFlags, source: 'auto', status: 'pending' }),
      makeRaid({ ...allFlags, source: 'auto', status: 'rejected' }),
      makeRaid({ hasXuanjing: true, source: 'manual', status: 'pending' }),
      makeRaid({ hasSecretBook: true, source: 'auto', status: 'confirmed' }),
    ];

    expect(countRareDrops(records)).toEqual({
      xuanjing: 3,
      maju: 1,
      pet: 1,
      pendant: 2,
      mount: 1,
      appearance: 1,
      title: 1,
      secretBook: 2,
      total: 12,
    });
    expect(RARE_DROP_ENTRIES.map(entry => entry.label)).toEqual([
      '玄晶', '马具', '宠物', '挂件', '坐骑', '外观', '称号', '秘籍',
    ]);
    expect(RARE_DROP_ENTRIES.map(entry => entry.key)).toEqual([
      'xuanjing', 'maju', 'pet', 'pendant', 'mount', 'appearance', 'title', 'secretBook',
    ]);
  });

  it('空输入 / null / undefined 返回全零计数', () => {
    const empty = {
      xuanjing: 0,
      maju: 0,
      pet: 0,
      pendant: 0,
      mount: 0,
      appearance: 0,
      title: 0,
      secretBook: 0,
      total: 0,
    };
    expect(countRareDrops([])).toEqual(empty);
    expect(countRareDrops(null)).toEqual(empty);
    expect(countRareDrops(undefined)).toEqual(empty);
  });
});

describe('试炼翻牌次数与摘要', () => {
  const withDraws = makeTrial({
    layer: 85,
    draws: [
      makeDraw(1, 'auto'),
      makeDraw(2, 'auto'),
      makeDraw(0, 'auto'),
      makeDraw(4, 'manual'),
    ],
  });
  const legacyWithParentFlip = makeTrial({ layer: 90, draws: [], flippedIndex: 4 });
  const confirmedWithoutDraw = makeTrial({ layer: 0, draws: [], flippedIndex: 0 });
  const pendingTrial = makeTrial({
    status: 'pending',
    layer: 120,
    flippedIndex: 1,
    draws: [makeDraw(1, 'auto'), makeDraw(2, 'auto')],
  });

  it('有子笔时优先取自动子笔，手工子笔不与日志收据重复计数', () => {
    // auto: flippedIndex 1, 2, 0；manual 的 flippedIndex 4 不进入统计
    expect(countTrialFlippedDraws([withDraws])).toBe(3);
  });

  it('旧记录 draws 为空时仅在已确认且父 flippedIndex 为 1-5 时兼容计 1 次', () => {
    expect(countTrialFlippedDraws([legacyWithParentFlip])).toBe(1);
    // 没有子笔且父翻牌位为 0：不虚构翻牌
    expect(countTrialFlippedDraws([confirmedWithoutDraw])).toBe(0);
    // 非法父翻牌位同样不计
    expect(countTrialFlippedDraws([makeTrial({ draws: [], flippedIndex: 6 })])).toBe(0);
    expect(countTrialFlippedDraws([makeTrial({ draws: [], flippedIndex: -1 })])).toBe(0);
    // 只有手工子笔时保留手工子笔（与 getTrialRecordFlipSamples 一致）
    expect(countTrialFlippedDraws([makeTrial({
      draws: [makeDraw(3, 'manual'), makeDraw(5, 'manual')],
    })])).toBe(2);
  });

  it('pending 自动候选与空输入不计入翻牌次数', () => {
    expect(countTrialFlippedDraws([pendingTrial])).toBe(0);
    expect(countTrialFlippedDraws([])).toBe(0);
    expect(countTrialFlippedDraws(null)).toBe(0);
    expect(countTrialFlippedDraws(undefined)).toBe(0);
  });

  it('试炼摘要：周期通关数、翻牌次数、已知牌位样本数、最高层数，排除 pending', () => {
    const records = [withDraws, legacyWithParentFlip, confirmedWithoutDraw, pendingTrial];
    const summary = buildTrialSummary(records);
    expect(summary).toEqual({
      periodTrialCount: 3,
      totalDraws: 4,
      knownPositionDraws: 3,
      maxLayer: 90,
      hasRecords: true,
    });
    expect(summary.totalDraws).toBe(countTrialFlippedDraws(records));
    expect('tradableEquipCount' in summary).toBe(false);
  });

  it('试炼摘要：空输入 / 仅 pending 返回零值；非法层数不抬高最高层', () => {
    const zero = {
      periodTrialCount: 0,
      totalDraws: 0,
      knownPositionDraws: 0,
      maxLayer: 0,
      hasRecords: false,
    };
    expect(buildTrialSummary([])).toEqual(zero);
    expect(buildTrialSummary(null)).toEqual(zero);
    expect(buildTrialSummary(undefined)).toEqual(zero);
    expect(buildTrialSummary([pendingTrial])).toEqual(zero);

    const invalidLayers = buildTrialSummary([
      makeTrial({ layer: Number.NaN, draws: [], flippedIndex: 0 }),
      makeTrial({ layer: -10, draws: [], flippedIndex: 0 }),
      makeTrial({ layer: Number.POSITIVE_INFINITY, draws: [], flippedIndex: 0 }),
    ]);
    expect(invalidLayers).toEqual({
      periodTrialCount: 3,
      totalDraws: 0,
      knownPositionDraws: 0,
      maxLayer: 0,
      hasRecords: true,
    });
  });
});

describe('useRoleDetailData（服务端渲染冒烟）', () => {
  const renderRoleDetail = (input: UseRoleDetailDataInput): RoleDetailData => {
    const box: { value: RoleDetailData | null } = { value: null };
    const Probe = (): null => {
      box.value = useRoleDetailData(input);
      return null;
    };
    renderToStaticMarkup(createElement(Probe));
    if (!box.value) throw new Error('useRoleDetailData 未返回数据');
    return box.value;
  };

  it('返回全量列表（降序）与周期统计口径，旧记录回退匹配且不误匹配其他 roleId', () => {
    const periodStart = new Date(2026, 11, 14, 7, 0, 0, 0).getTime();
    const dec15 = new Date(2026, 11, 15, 12, 0, 0, 0).getTime();
    const dec16 = new Date(2026, 11, 16, 12, 0, 0, 0).getTime();
    const dec19 = new Date(2026, 11, 19, 12, 0, 0, 0).getTime();
    const dec20 = new Date(2026, 11, 20, 12, 0, 0, 0).getTime();
    const dec1 = new Date(2026, 11, 1, 12, 0, 0, 0).getTime();

    const raidConfirmed = makeRaid({
      date: dec15,
      goldIncome: 100,
      goldExpense: 20,
      hasXuanjing: true,
    });
    const raidAutoPending = makeRaid({
      source: 'auto',
      status: 'pending',
      date: dec20,
      goldIncome: 300,
      hasXuanjing: true,
    });
    const raidAutoRejected = makeRaid({
      source: 'auto',
      status: 'rejected',
      date: dec16,
      goldIncome: 200,
      hasXuanjing: true,
    });
    // 旧记录：roleId 为空，回退到账号 + 带后缀角色名 + 区服匹配；日期在周期外
    const raidLegacyBeforePeriod = makeRaid({
      roleId: '',
      roleName: '风间·梦江南',
      date: dec1,
      goldIncome: 50,
    });
    const raidOtherRole = makeRaid({
      roleId: 'role-2',
      accountId: 'acc-1',
      roleName: '风间',
      date: dec16,
      goldIncome: 9999,
    });

    const baizhanInPeriod = makeBaizhan({ date: dec16, goldIncome: 30, goldExpense: 5 });
    const baizhanBeforePeriod = makeBaizhan({ date: dec1, goldIncome: 999 });
    const baizhanOtherRole = makeBaizhan({
      roleId: 'role-2',
      accountId: 'acc-1',
      roleName: '风间',
      date: dec16,
      goldIncome: 888,
    });

    const trialConfirmed = makeTrial({
      date: dec16,
      layer: 80,
      draws: [makeDraw(1), makeDraw(2)],
    });
    const trialPending = makeTrial({
      date: dec19,
      layer: 100,
      status: 'pending',
      draws: [makeDraw(1)],
    });
    const trialBeforePeriod = makeTrial({ date: dec1, layer: 60, flippedIndex: 0, draws: [] });
    const trialOtherRole = makeTrial({
      roleId: 'role-2',
      accountId: 'acc-1',
      roleName: '风间',
      date: dec16,
      layer: 120,
    });

    const data = renderRoleDetail({
      records: [raidLegacyBeforePeriod, raidOtherRole, raidConfirmed, raidAutoPending, raidAutoRejected],
      baizhanRecords: [baizhanBeforePeriod, baizhanOtherRole, baizhanInPeriod],
      trialRecords: [trialBeforePeriod, trialOtherRole, trialConfirmed, trialPending],
      roleId: ROLE.roleId,
      accountId: ROLE.accountId,
      roleName: ROLE.roleName,
      server: ROLE.server ?? undefined,
      periodStartTime: periodStart,
    });

    expect(data.allRoleRaidRecords.map(record => record.id)).toEqual([
      raidAutoPending.id,
      raidAutoRejected.id,
      raidConfirmed.id,
      raidLegacyBeforePeriod.id,
    ]);
    expect(data.countedRaidRecords.map(record => record.id)).toEqual([raidConfirmed.id]);

    expect(data.allRoleBaizhanRecords.map(record => record.id)).toEqual([
      baizhanInPeriod.id,
      baizhanBeforePeriod.id,
    ]);
    expect(data.countedBaizhanRecords.map(record => record.id)).toEqual([baizhanInPeriod.id]);

    expect(data.allRoleTrialRecords.map(record => record.id)).toEqual([
      trialPending.id,
      trialConfirmed.id,
      trialBeforePeriod.id,
    ]);
    expect(data.countedTrialRecords.map(record => record.id)).toEqual([trialConfirmed.id]);

    expect(data.income).toEqual({
      totalIncome: 130,
      totalExpense: 25,
      totalNet: 105,
      scrapsValue: 0,
      scrapsExpense: 0,
      scrapsNet: 0,
    });
    expect(data.sources).toEqual([
      { key: 'raid', label: '团队副本', count: 1, income: 100, expense: 20, net: 80 },
      { key: 'baizhan', label: '百战异闻录', count: 1, income: 30, expense: 5, net: 25 },
      { key: 'trial', label: '试炼之地', count: 1, income: 0, expense: 0, net: 0 },
    ]);
    expect(data.weeklyTrend).toEqual([
      {
        weekStart: new Date(2026, 11, 14, 7, 0, 0, 0).getTime(),
        label: '12/14',
        income: 130,
        expense: 25,
      },
    ]);
    expect(data.rareDrops).toEqual({
      xuanjing: 1,
      maju: 0,
      pet: 0,
      pendant: 0,
      mount: 0,
      appearance: 0,
      title: 0,
      secretBook: 0,
      total: 1,
    });
    expect(data.trialSummary).toEqual({
      periodTrialCount: 1,
      totalDraws: 2,
      knownPositionDraws: 2,
      maxLayer: 80,
      hasRecords: true,
    });
  });

  it('periodStartTime 为 null 时不过滤周期，仅按统计状态 / 确认状态筛选', () => {
    const ancient = new Date(2024, 0, 1, 12, 0, 0, 0).getTime();
    const oldConfirmed = makeRaid({ date: ancient, goldIncome: 10 });
    const oldAutoPending = makeRaid({
      date: ancient,
      goldIncome: 99,
      source: 'auto',
      status: 'pending',
    });
    const oldBaizhan = makeBaizhan({ date: ancient, goldIncome: 5 });
    const oldConfirmedTrial = makeTrial({
      date: ancient,
      layer: 70,
      draws: [makeDraw(1)],
    });
    const oldPendingTrial = makeTrial({
      date: ancient,
      layer: 90,
      status: 'pending',
      draws: [makeDraw(1)],
    });

    const data = renderRoleDetail({
      records: [oldConfirmed, oldAutoPending],
      baizhanRecords: [oldBaizhan],
      trialRecords: [oldConfirmedTrial, oldPendingTrial],
      roleId: ROLE.roleId,
      accountId: ROLE.accountId,
      roleName: ROLE.roleName,
      periodStartTime: null,
    });

    expect(data.allRoleRaidRecords).toHaveLength(2);
    expect(data.countedRaidRecords.map(record => record.id)).toEqual([oldConfirmed.id]);
    expect(data.countedBaizhanRecords.map(record => record.id)).toEqual([oldBaizhan.id]);
    expect(data.allRoleTrialRecords).toHaveLength(2);
    expect(data.countedTrialRecords.map(record => record.id)).toEqual([oldConfirmedTrial.id]);
    expect(data.income.totalIncome).toBe(15);
    expect(data.income.totalExpense).toBe(0);
    expect(data.income.totalNet).toBe(15);
    expect(data.sources.map(row => row.count)).toEqual([1, 1, 1]);
    expect(data.weeklyTrend).toHaveLength(1);
    expect(data.weeklyTrend[0].income).toBe(15);
    expect(data.trialSummary).toEqual({
      periodTrialCount: 1,
      totalDraws: 1,
      knownPositionDraws: 1,
      maxLayer: 70,
      hasRecords: true,
    });
  });

  it('空输入返回安全零值且不抛错', () => {
    const data = renderRoleDetail({
      records: [],
      baizhanRecords: [],
      trialRecords: [],
      roleId: ROLE.roleId,
      accountId: ROLE.accountId,
      roleName: ROLE.roleName,
      periodStartTime: null,
    });
    expect(data.allRoleRaidRecords).toEqual([]);
    expect(data.countedRaidRecords).toEqual([]);
    expect(data.income).toEqual({
      totalIncome: 0,
      totalExpense: 0,
      totalNet: 0,
      scrapsValue: 0,
      scrapsExpense: 0,
      scrapsNet: 0,
    });
    expect(data.sources.map(row => row.count)).toEqual([0, 0, 0]);
    expect(data.weeklyTrend).toEqual([]);
    expect(data.rareDrops.total).toBe(0);
    expect(data.trialSummary).toEqual({
      periodTrialCount: 0,
      totalDraws: 0,
      knownPositionDraws: 0,
      maxLayer: 0,
      hasRecords: false,
    });
  });
});
