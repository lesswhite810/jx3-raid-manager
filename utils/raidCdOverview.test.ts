/**
 * raidCdOverview 单元测试
 *
 * 概览表存在的意义是「不点进详情也能看出 CD 有没有清」，所以判定口径必须
 * 和 RaidDetail 完全一致：待确认优先、部分 BOSS 算部分清、10 人本不展示代清号。
 * 这些用例锁住上述口径，避免以后两处逻辑漂移。
 */

import { describe, expect, it } from 'vitest';
import { Account, AccountType, Raid, RaidRecord } from '../types';
import { injectDefaultBosses } from '../data/raidBosses';
import { applyMingyiCoverageToBossCooldowns, buildMingyiCoverageIndex, buildRaidCdOverview, hasMingyiCoverageOnRaid, listCurrentSeasonRaidColumns, matchesCdAccountTypeFilter, matchesPendingRecordScope, PendingRecordScope, raidFullNameOf, resolveActivityCellMode, resolveCdCellClickTarget } from './raidCdOverview';
import { buildRaidRoleVisibilityMap } from './raidRoleUtils';

/** 2026-11-09 是周一，21:00 仍在当周窗口内（周界为周一 07:00） */
const NOW = new Date(2026, 10, 9, 21, 0);
const IN_WEEK = new Date(2026, 10, 9, 10, 0).getTime();
const LAST_WEEK = new Date(2026, 10, 2, 10, 0).getTime();

const SEASON_CONTEXT = { currentSeasonId: 1, currentVersionName: '苍生铸世' };

const RAID_NAME = '洛阳之战';
const BOSS_IDS = [
  'luoyangzhizhan_1',
  'luoyangzhizhan_2',
  'luoyangzhizhan_3',
  'luoyangzhizhan_4',
  'luoyangzhizhan_5',
];

function makeRaid(playerCount: 10 | 25, name = RAID_NAME, difficulty: Raid['difficulty'] = '普通'): Raid {
  return injectDefaultBosses({
    name,
    version: '苍生铸世',
    seasonId: 1,
    playerCount,
    difficulty,
    isActive: true,
  });
}

function makeAccount(overrides: Partial<Account> & { roles: Account['roles'] }): Account {
  return {
    id: 'account-1',
    accountName: '大号',
    type: AccountType.OWN,
    ...overrides,
  };
}

function makeRole(id: string, name = '角色') {
  return { id, name, server: '天鹅坪', region: '电信五区' };
}

function makeRecord(overrides: Partial<RaidRecord> & { roleId: string }): RaidRecord {
  return {
    id: `record-${overrides.roleId}-${overrides.date ?? IN_WEEK}`,
    accountId: 'account-1',
    raidName: '25人普通洛阳之战',
    date: IN_WEEK,
    goldIncome: 0,
    hasXuanjing: false,
    source: 'manual',
    status: 'confirmed',
    ...overrides,
  };
}

/** 一条覆盖全部 5 个 BOSS 的记录 */
function makeFullClear(roleId: string, date = IN_WEEK): RaidRecord {
  return makeRecord({
    roleId,
    date,
    bossIds: BOSS_IDS,
    bossNames: ['突利和顺', '田承嗣', '伊曼·寂夜', '阿史那承庆', '史朝义'],
  });
}

describe('buildRaidCdOverview - 四态判定', () => {
  it('25 人本无本周记录时，角色列为未清', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.columns).toHaveLength(1);
    expect(result.columns[0].key).toBe('25人普通洛阳之战');
    expect(result.rows).toHaveLength(1);
    expect(result.rows[0].cells['25人普通洛阳之战'].status).toBe('none');
    expect(result.rows[0].noneClearedCount).toBe(1);
    expect(result.columns[0].clearedCount).toBe(0);
    expect(result.columns[0].totalCount).toBe(1);
  });

  it('打完全部 BOSS 记为已清', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [makeFullClear('role-1')],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    const cell = result.rows[0].cells['25人普通洛阳之战'];
    expect(cell.status).toBe('complete');
    expect(cell.clearedCount).toBe(5);
    expect(cell.totalCount).toBe(5);
    expect(result.rows[0].completeClearedCount).toBe(1);
    expect(result.columns[0].clearedCount).toBe(1);
  });

  it('只打了部分 BOSS 记为部分清，并带 N/M 计数', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });
    const partial = makeRecord({
      roleId: 'role-1',
      bossIds: ['luoyangzhizhan_1', 'luoyangzhizhan_2'],
      bossNames: ['突利和顺', '田承嗣'],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [partial],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    const cell = result.rows[0].cells['25人普通洛阳之战'];
    expect(cell.status).toBe('partial');
    expect(cell.clearedCount).toBe(2);
    expect(cell.totalCount).toBe(5);
    expect(result.rows[0].partialClearedCount).toBe(1);
    // 部分清不计入列头的已清数
    expect(result.columns[0].clearedCount).toBe(0);
  });

  it('自动扫描的待确认记录优先显示为待确认，而不是已清', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });
    const pending = makeFullClear('role-1');
    pending.source = 'auto';
    pending.status = 'pending';

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [pending],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows[0].cells['25人普通洛阳之战'].status).toBe('pending');
    expect(result.rows[0].pendingClearedCount).toBe(1);
    expect(result.columns[0].clearedCount).toBe(0);
  });

  it('扫描中的记录与待确认一致：显示为待确认，不参与已清统计，点击不再弹添加界面', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });
    const scanning = makeFullClear('role-1');
    scanning.source = 'auto';
    scanning.status = 'scanning';

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [scanning],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    // 单元格按「待确认」处理，点击会走待确认面板而不是添加记录弹窗
    expect(result.rows[0].cells['25人普通洛阳之战'].status).toBe('pending');
    expect(result.rows[0].pendingClearedCount).toBe(1);
    // 扫描中的记录不算已清
    expect(result.columns[0].clearedCount).toBe(0);
    expect(resolveCdCellClickTarget('raid', result.rows[0].cells['25人普通洛阳之战'].status)).toEqual({ kind: 'raid-confirm' });
  });

  it('上周的记录不计入本周 CD', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [makeFullClear('role-1', LAST_WEEK)],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows[0].cells['25人普通洛阳之战'].status).toBe('none');
  });
});

describe('buildRaidCdOverview - 角色与列过滤', () => {
  it('10 人本对代清账号角色显示为不适用', () => {
    const raid = makeRaid(10);
    const own = makeAccount({ roles: [makeRole('role-own', '自己的号')] });
    const client = makeAccount({
      id: 'account-2',
      accountName: '老板号',
      type: AccountType.CLIENT,
      roles: [makeRole('role-client', '老板角色')],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [own, client],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    const key = '10人普通洛阳之战';
    expect(result.rows).toHaveLength(2);
    expect(result.rows[1].cells[key].status).toBe('na');
    // 不适用不计入列统计
    expect(result.columns[0].totalCount).toBe(1);
  });

  it('禁用账号、禁用角色与三个模块都隐藏的角色都不出现在表里', () => {
    const raid = makeRaid(25);
    const disabledAccount = makeAccount({
      id: 'account-disabled',
      accountName: '停用账号',
      disabled: true,
      roles: [makeRole('role-1')],
    });
    const account = makeAccount({
      id: 'account-2',
      roles: [
        makeRole('role-2', '禁用角色'),
        // 只有三个模块都关闭时才彻底隐藏；只关团队副本的角色仍会出现在试炼/百战列
        { ...makeRole('role-3', '全隐藏角色'), visibility: { raid: false, trial: false, baizhan: false } },
        makeRole('role-4', '正常角色'),
      ],
    });
    account.roles[0] = { ...account.roles[0], disabled: true };

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [disabledAccount, account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows.map(row => row.roleId)).toEqual(['role-4']);
  });

  it('只隐藏团队副本的角色仍保留行，但副本列显示为不适用', () => {
    const raid = makeRaid(25);
    const account = makeAccount({
      roles: [{ ...makeRole('role-1'), visibility: { raid: false } }],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      trialProgressPeriod: { start: LAST_WEEK },
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows.map(row => row.roleId)).toEqual(['role-1']);
    expect(result.rows[0].cells['25人普通洛阳之战'].status).toBe('na');
    // 不参团不影响试炼 / 百战列：周期已就绪时必须给出真实状态而不是「不适用」
    expect(result.rows[0].trial.status).not.toBe('na');
    expect(result.rows[0].baizhan.status).not.toBe('na');
  });

  it('在某个副本里被禁用的角色，该副本列显示为不适用而不是未清', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      // 详情页把该角色在这个副本里禁用后的配置
      raidRoleVisibility: buildRaidRoleVisibilityMap([
        { roleId: 'role-1', raidKey: '25人普通洛阳之战', visible: false },
      ]),
      now: NOW,
    });

    expect(result.rows[0].cells['25人普通洛阳之战'].status).toBe('na');
    // 不适用不计入该列的已清/总数统计
    expect(result.columns[0].totalCount).toBe(0);
    expect(result.rows[0].noneClearedCount).toBe(0);
  });

  it('单副本禁用只影响被禁用的那个副本，其他副本列照常统计', () => {
    const normal = makeRaid(25);
    const heroic = makeRaid(25, RAID_NAME, '英雄');
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [normal, heroic],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      raidRoleVisibility: buildRaidRoleVisibilityMap([
        { roleId: 'role-1', raidKey: '25人普通洛阳之战', visible: false },
      ]),
      now: NOW,
    });

    expect(result.rows[0].cells['25人普通洛阳之战'].status).toBe('na');
    expect(result.rows[0].cells['25人英雄洛阳之战'].status).toBe('none');
    expect(result.rows[0].noneClearedCount).toBe(1);
  });

  it('单副本禁用只影响被禁用的角色，同账号其他角色照常未清', () => {
    const raid = makeRaid(25);
    const account = makeAccount({
      roles: [makeRole('role-1', '张三'), makeRole('role-2', '李四')],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      raidRoleVisibility: buildRaidRoleVisibilityMap([
        { roleId: 'role-1', raidKey: '25人普通洛阳之战', visible: false },
      ]),
      now: NOW,
    });

    // 有未清的角色排在前面，因此按 roleId 取对应行，不依赖下标
    const disabledRow = result.rows.find(row => row.roleId === 'role-1');
    const normalRow = result.rows.find(row => row.roleId === 'role-2');
    expect(disabledRow?.cells['25人普通洛阳之战'].status).toBe('na');
    expect(normalRow?.cells['25人普通洛阳之战'].status).toBe('none');
    expect(result.columns[0].totalCount).toBe(1);
  });

  it('被重新启用的角色（visible 为 true）不受禁用配置影响', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      raidRoleVisibility: buildRaidRoleVisibilityMap([
        { roleId: 'role-1', raidKey: '25人普通洛阳之战', visible: true },
      ]),
      now: NOW,
    });

    expect(result.rows[0].cells['25人普通洛阳之战'].status).toBe('none');
  });

  it('被禁用的副本难度不进入列，并统计跳过数量', () => {    const activeRaid = makeRaid(25);
    const disabledRaid = { ...makeRaid(25, RAID_NAME, '英雄'), isActive: false };
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [activeRaid, disabledRaid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual(['25人普通洛阳之战']);
    expect(result.disabledColumnCount).toBe(1);
  });
});

describe('buildRaidCdOverview - 行顺序', () => {
  it('装分高的角色排在前面', () => {
    const raid = makeRaid(25, RAID_NAME);
    const account = makeAccount({
      roles: [
        { ...makeRole('role-low', '低装分'), equipmentScore: 180000 },
        { ...makeRole('role-high', '高装分'), equipmentScore: 240000 },
      ],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows.map(row => row.roleId)).toEqual(['role-high', 'role-low']);
  });

  it('未填装分的角色排在最后', () => {
    const raid = makeRaid(25, RAID_NAME);
    const account = makeAccount({
      roles: [
        makeRole('role-none', '无装分'),
        { ...makeRole('role-low', '低装分'), equipmentScore: 1000 },
      ],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows.map(row => row.roleId)).toEqual(['role-low', 'role-none']);
  });

  it('装分为 0 与未填装分一样，都排在最后', () => {
    const raid = makeRaid(25, RAID_NAME);
    const account = makeAccount({
      roles: [
        { ...makeRole('role-zero', '零装分'), equipmentScore: 0 },
        { ...makeRole('role-low', '低装分'), equipmentScore: 1000 },
      ],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows.map(row => row.roleId)).toEqual(['role-low', 'role-zero']);
  });

  it('装分相同时欠 CD 越多的角色排得越前，方便先补最缺的号', () => {
    const raidA = makeRaid(25, RAID_NAME);
    const raidB = makeRaid(25, '会战弓月城');
    const account = makeAccount({
      roles: [
        { ...makeRole('role-full', '已清号'), equipmentScore: 200000 },
        { ...makeRole('role-none', '未清号'), equipmentScore: 200000 },
      ],
    });

    const result = buildRaidCdOverview({
      raids: [raidA, raidB],
      accounts: [account],
      records: [
        makeFullClear('role-full'),
        makeRecord({ roleId: 'role-full', raidName: '25人普通会战弓月城', bossIds: BOSS_IDS, bossNames: [] }),
      ],
      weeklyRaidNames: [RAID_NAME, '会战弓月城'],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows.map(row => row.roleId)).toEqual(['role-none', 'role-full']);
  });

  it('行数据带上装分与账号密码，供装分列与操作列渲染', () => {
    const raid = makeRaid(25, RAID_NAME);
    const account = makeAccount({
      password: 'secret',
      roles: [{ ...makeRole('role-1'), equipmentScore: 213456 }],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows[0].equipmentScore).toBe(213456);
    expect(result.rows[0].password).toBe('secret');
    expect(result.rows[0].accountName).toBe('大号');
  });
});

describe('buildRaidCdOverview - 列来源', () => {
  it('本周团队秘境与收藏副本各占一列，重复的副本只出现一次', () => {
    const weeklyRaid = makeRaid(25, RAID_NAME);
    const favoriteRaid = makeRaid(25, '会战弓月城');
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [weeklyRaid, favoriteRaid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>([RAID_NAME, '会战弓月城']),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.columns.map(column => column.raid.name)).toEqual([RAID_NAME, '会战弓月城']);
    expect(result.columns[0].source).toBe('weekly');
    expect(result.columns[1].source).toBe('favorite');
  });

  it('收藏副本里被禁用的难度不进入列', () => {
    // 收藏副本本身不在本周团队秘境里，只可能在收藏分支进入列
    const favoriteRaid = makeRaid(25, '会战弓月城');
    const disabledFavorite = { ...makeRaid(25, '会战弓月城', '英雄'), isActive: false };
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [favoriteRaid, disabledFavorite],
      accounts: [account],
      records: [],
      weeklyRaidNames: [],
      favoriteRaids: new Set<string>(['会战弓月城']),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual(['25人普通会战弓月城']);
    expect(result.columns[0].source).toBe('favorite');
    expect(result.disabledColumnCount).toBe(1);
  });

  it('收藏的历史赛季副本，周常区只展示 10 人时其余已启用难度仍由收藏列补齐', () => {
    // 历史赛季副本（达摩洞）本周进了周常名单：周常区只展示 10 人难度，
    // 收藏该副本后，本地已启用的 25 人难度不能跟着一起消失。
    const raids = [
      { ...makeRaid(10, '达摩洞'), version: '奉天证道', seasonId: undefined },
      { ...makeRaid(25, '达摩洞'), version: '奉天证道', seasonId: undefined },
      { ...makeRaid(25, '达摩洞', '英雄'), version: '奉天证道', seasonId: undefined },
    ];
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids,
      accounts: [account],
      records: [],
      weeklyRaidNames: ['达摩洞'],
      favoriteRaids: new Set<string>(['达摩洞']),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual([
      '10人普通达摩洞',
      '25人普通达摩洞',
      '25人英雄达摩洞',
    ]);
    expect(result.columns.map(column => column.source)).toEqual(['weekly', 'favorite', 'favorite']);
  });
});

describe('buildRaidCdOverview - 列顺序', () => {
  /** 造一个指定大版本的副本难度 */
  function makeVersionRaid(name: string, version: string, playerCount: 10 | 25, difficulty: Raid['difficulty'] = '普通'): Raid {
    return { ...makeRaid(playerCount, name, difficulty), version, seasonId: undefined };
  }

  it('周常副本按赛季由新到旧排序，同赛季内按人数与难度排序', () => {
    // 本周名单故意按「旧赛季在前」给出，验证排序不受接口返回顺序影响
    const raids = [
      makeVersionRaid('达摩洞', '奉天证道', 10),
      makeVersionRaid('洛阳之战', '苍生铸世', 25, '英雄'),
      makeVersionRaid('洛阳之战', '苍生铸世', 10),
      makeVersionRaid('洛阳之战', '苍生铸世', 25),
      makeVersionRaid('范阳夜变', '世外蓬莱', 10),
    ];
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids,
      accounts: [account],
      records: [],
      weeklyRaidNames: ['达摩洞', '洛阳之战', '范阳夜变'],
      favoriteRaids: new Set<string>(),
      seasonContext: { currentSeasonId: 1, currentVersionName: '苍生铸世' },
      versionOrder: { '苍生铸世': 0, '奉天证道': 1, '世外蓬莱': 2 },
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual([
      '10人普通洛阳之战',
      '25人普通洛阳之战',
      '25人英雄洛阳之战',
      '10人普通达摩洞',
      '10人普通范阳夜变',
    ]);
  });

  it('版本不在已知顺序里时排在最后', () => {
    const raids = [
      makeVersionRaid('洛阳之战', '苍生铸世', 10),
      makeVersionRaid('达摩洞', '未知版本', 10),
    ];
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids,
      accounts: [account],
      records: [],
      weeklyRaidNames: ['达摩洞', '洛阳之战'],
      favoriteRaids: new Set<string>(),
      seasonContext: { currentSeasonId: 1, currentVersionName: '苍生铸世' },
      versionOrder: { '苍生铸世': 0 },
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual(['10人普通洛阳之战', '10人普通达摩洞']);
  });

  it('收藏副本排在周常副本之后', () => {
    const raids = [
      makeVersionRaid('会战弓月城', '横刀断浪', 25),
      makeVersionRaid('洛阳之战', '苍生铸世', 25),
    ];
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids,
      accounts: [account],
      records: [],
      weeklyRaidNames: ['洛阳之战'],
      favoriteRaids: new Set<string>(['洛阳之战', '会战弓月城']),
      seasonContext: { currentSeasonId: 1, currentVersionName: '苍生铸世' },
      versionOrder: { '苍生铸世': 0, '横刀断浪': 1 },
      now: NOW,
    });

    expect(result.columns.map(column => column.source)).toEqual(['weekly', 'favorite']);
    expect(result.columns.map(column => column.key)).toEqual(['25人普通洛阳之战', '25人普通会战弓月城']);
  });
});

describe('buildRaidCdOverview - 当前赛季副本列', () => {
  it('未进本周名单的当前赛季副本也补成列，来源标记为 season', () => {
    const weeklyRaid = makeRaid(25, RAID_NAME);
    const futu = makeRaid(25, '浮屠寂庐', '挑战');
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [weeklyRaid, futu],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual([
      '25人普通洛阳之战',
      '25人挑战浮屠寂庐',
    ]);
    expect(result.columns.map(column => column.source)).toEqual(['weekly', 'season']);
  });

  it('当前赛季的 10 人难度同样补成列，历史赛季副本不补', () => {
    const weeklyRaid = makeRaid(25, RAID_NAME);
    const tenPlayer = makeRaid(10, '浮屠寂庐');
    const historyRaid = { ...makeRaid(25, '会战弓月城'), version: '横刀断浪', seasonId: undefined };
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [weeklyRaid, tenPlayer, historyRaid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    // 10 人难度也成列（在周常区按原顺序排列），历史赛季副本仍不补
    expect(result.columns.map(column => column.key)).toEqual([
      '25人普通洛阳之战',
      '10人普通浮屠寂庐',
    ]);
    // 10 人难度留在周常区（source=weekly），25 人本由赛季列补上
    expect(result.columns.map(column => column.source)).toEqual(['weekly', 'season']);
  });

  it('隐藏某个赛季列后该列消失，统计不再包含它', () => {
    const weeklyRaid = makeRaid(25, RAID_NAME);
    const futu = makeRaid(25, '浮屠寂庐', '挑战');
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [weeklyRaid, futu],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      hiddenColumnKeys: ['25人挑战浮屠寂庐'],
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual(['25人普通洛阳之战']);
    expect(result.hiddenColumnCount).toBe(1);
    expect(result.rows[0].cells['25人挑战浮屠寂庐']).toBeUndefined();
  });

  it('隐藏键也作用于周常与收藏列，且只按 key 精确匹配', () => {
    const weeklyRaid = makeRaid(25, RAID_NAME);
    const favoriteRaid = makeRaid(25, '会战弓月城');
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [weeklyRaid, favoriteRaid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(['会战弓月城']),
      seasonContext: SEASON_CONTEXT,
      hiddenColumnKeys: ['25人普通会战弓月城', '不存在的副本'],
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual(['25人普通洛阳之战']);
    expect(result.hiddenColumnCount).toBe(1);
  });

  it('版本过滤视图不追加赛季列，也不受隐藏键影响', () => {
    const versionRaid = makeRaid(25, RAID_NAME);
    const futu = makeRaid(25, '浮屠寂庐', '挑战');
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [versionRaid, futu],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      versionFilter: '苍生铸世',
      hiddenColumnKeys: ['25人普通洛阳之战'],
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual([
      '25人普通洛阳之战',
      '25人挑战浮屠寂庐',
    ]);
    expect(result.columns.every(column => column.source === 'version')).toBe(true);
    expect(result.hiddenColumnCount).toBe(0);
  });

  it('赛季上下文缺失时不补赛季列，避免把历史副本误当本赛季', () => {
    const weeklyRaid = makeRaid(25, RAID_NAME);
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [weeklyRaid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: { currentSeasonId: null, currentVersionName: null },
      now: NOW,
    });

    expect(result.columns.map(column => column.source)).toEqual(['weekly']);
  });
});

describe('listCurrentSeasonRaidColumns', () => {
  it('收当前赛季已启用的全部难度（含 10 人），按人数与难度排序', () => {
    const raids = [
      makeRaid(25, '浮屠寂庐', '挑战'),
      makeRaid(25, RAID_NAME, '英雄'),
      makeRaid(10, RAID_NAME),
      { ...makeRaid(25, '会战弓月城'), version: '横刀断浪', seasonId: undefined },
      { ...makeRaid(25, '洛阳之战', '挑战'), isActive: false },
    ];

    expect(listCurrentSeasonRaidColumns(raids, SEASON_CONTEXT).map(raid => `${raid.playerCount}人${raid.difficulty}${raid.name}`))
      .toEqual(['10人普通洛阳之战', '25人英雄洛阳之战', '25人挑战浮屠寂庐']);
  });

  it('赛季上下文缺失时返回空数组', () => {
    expect(listCurrentSeasonRaidColumns([makeRaid(25)], { currentSeasonId: null, currentVersionName: null }))
      .toEqual([]);
  });

  it('表头「显示列」候选覆盖当前赛季所有副本的所有难度', () => {
    const raids = [
      makeRaid(10, '洛阳之战', '普通'),
      makeRaid(25, '洛阳之战', '普通'),
      makeRaid(25, '洛阳之战', '英雄'),
      makeRaid(25, '浮屠寂庐', '挑战'),
    ];

    // 与菜单共用同一份清单：10 人与 25 人、各难度都在，用户可逐个开关
    expect(listCurrentSeasonRaidColumns(raids, SEASON_CONTEXT).map(raid => `${raid.playerCount}人${raid.difficulty}${raid.name}`))
      .toEqual([
        '10人普通洛阳之战',
        '25人普通洛阳之战',
        '25人英雄洛阳之战',
        '25人挑战浮屠寂庐',
      ]);
  });
});

describe('buildRaidCdOverview - 展示周常开关', () => {
  /** 造一个指定大版本的副本难度（seasonId 置空以走版本名兜底判定） */
  function makeVersionRaid(name: string, version: string, playerCount: 10 | 25, difficulty: Raid['difficulty'] = '普通'): Raid {
    return { ...makeRaid(playerCount, name, difficulty), version, seasonId: undefined };
  }

  it('关闭展示周常时，所有周常列都隐藏，收藏列保留', () => {
    const raids = [
      makeRaid(10),
      makeVersionRaid('达摩洞', '奉天证道', 10),
    ];
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids,
      accounts: [account],
      records: [],
      weeklyRaidNames: ['洛阳之战', '达摩洞'],
      favoriteRaids: new Set<string>(['达摩洞']),
      seasonContext: { currentSeasonId: 1, currentVersionName: '苍生铸世' },
      versionOrder: { '苍生铸世': 0, '奉天证道': 1 },
      showWeeklyRaids: false,
      now: NOW,
    });

    // 开关只管历史赛季周常：收藏的达摩洞仍成列，当前赛季的 10 人洛阳之战也照常保留
    expect(result.columns.map(column => column.key)).toEqual(['10人普通洛阳之战', '10人普通达摩洞']);
    expect(result.columns.map(column => column.source)).toEqual(['weekly', 'favorite']);
  });

  it('关闭展示周常时，无法判定赛季归属的周常副本列仍隐藏', () => {
    const raids = [
      makeRaid(10),
      makeVersionRaid('敖龙岛', '未知版本', 10),
    ];
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids,
      accounts: [account],
      records: [],
      weeklyRaidNames: ['洛阳之战', '敖龙岛'],
      favoriteRaids: new Set<string>(),
      seasonContext: { currentSeasonId: 1, currentVersionName: '苍生铸世' },
      versionOrder: { '苍生铸世': 0 },
      showWeeklyRaids: false,
      now: NOW,
    });

    // 当前赛季的 10 人洛阳之战不受开关影响；归属不明的敖龙岛仍按历史周常隐藏
    expect(result.columns.map(column => column.key)).toEqual(['10人普通洛阳之战']);
  });

  it('关闭展示周常时，当前赛季 25 人本仍保留', () => {
    const raids = [makeRaid(25)];
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids,
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      showWeeklyRaids: false,
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual(['25人普通洛阳之战']);
    // 当前赛季难度不受开关影响，仍按周常区位置展示
    expect(result.columns[0].source).toBe('weekly');
  });

  it('关闭展示周常时，当前赛季的 10 人难度仍保留', () => {
    // 「展示周常」只负责历史赛季周常副本：当前赛季的所有难度（含 10 人）始终成列，
    // 否则关掉开关会让本赛季副本整批消失。
    const raids = [makeRaid(10), makeRaid(25), makeRaid(25, RAID_NAME, '英雄')];
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids,
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      showWeeklyRaids: false,
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual([
      '10人普通洛阳之战',
      '25人普通洛阳之战',
      '25人英雄洛阳之战',
    ]);
    expect(result.columns.map(column => column.source)).toEqual(['weekly', 'weekly', 'weekly']);
  });

  it('赛季上下文缺失时关闭展示周常不产生过滤，避免整表清空', () => {
    const raids = [
      makeVersionRaid('洛阳之战', '苍生铸世', 25),
      makeVersionRaid('达摩洞', '奉天证道', 10),
    ];
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids,
      accounts: [account],
      records: [],
      weeklyRaidNames: ['洛阳之战', '达摩洞'],
      favoriteRaids: new Set<string>(),
      seasonContext: { currentSeasonId: null, currentVersionName: null },
      versionOrder: { '苍生铸世': 0, '奉天证道': 1 },
      showWeeklyRaids: false,
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual([
      '25人普通洛阳之战',
      '10人普通达摩洞',
    ]);
  });

  it('关闭展示周常时，被禁用的周常难度不再计入「已跳过」数量', () => {
    const raids = [
      makeVersionRaid('达摩洞', '奉天证道', 10),
      { ...makeVersionRaid('敖龙岛', '奉天证道', 10), isActive: false },
    ];
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const baseOptions = {
      raids,
      accounts: [account],
      records: [],
      weeklyRaidNames: ['达摩洞', '敖龙岛'],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      versionOrder: { '苍生铸世': 0, '奉天证道': 1 },
      now: NOW,
    };

    // 开启时：禁用难度属于本周名单，会计入已跳过数量
    expect(buildRaidCdOverview({ ...baseOptions, showWeeklyRaids: true }).disabledColumnCount).toBe(1);
    // 关闭时：历史赛季周常列整体不展示，这个禁用难度也不再提示
    expect(buildRaidCdOverview({ ...baseOptions, showWeeklyRaids: false }).disabledColumnCount).toBe(0);
  });

  it('默认（未传 showWeeklyRaids）保持展示全部周常副本列', () => {
    const raids = [
      makeVersionRaid('洛阳之战', '苍生铸世', 25),
      makeVersionRaid('达摩洞', '奉天证道', 10),
    ];
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids,
      accounts: [account],
      records: [],
      weeklyRaidNames: ['洛阳之战', '达摩洞'],
      favoriteRaids: new Set<string>(),
      seasonContext: { currentSeasonId: 1, currentVersionName: '苍生铸世' },
      versionOrder: { '苍生铸世': 0, '奉天证道': 1 },
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual([
      '25人普通洛阳之战',
      '10人普通达摩洞',
    ]);
  });

  describe('列为空时的原因统计', () => {
    it('关闭展示周常且无收藏、当前赛季副本全部禁用时，说明是副本被禁用', () => {
      const raids = [
        { ...makeRaid(10), isActive: false },
        { ...makeRaid(25), isActive: false },
      ];
      const account = makeAccount({ roles: [makeRole('role-1')] });

      const result = buildRaidCdOverview({
        raids,
        accounts: [account],
        records: [],
        weeklyRaidNames: [RAID_NAME],
        favoriteRaids: new Set<string>(),
        seasonContext: SEASON_CONTEXT,
        showWeeklyRaids: false,
        now: NOW,
      });

      expect(result.columns).toEqual([]);
      // 当前赛季没有启用的难度，说明列消失的原因是难度被禁用，而不是开关
      expect(result.emptyColumnReasons.weeklyHiddenByPreference).toBe(false);
      expect(result.emptyColumnReasons.seasonDisabled).toBe(2);
    });

    it('关闭展示周常且有历史赛季周常启用时，说明是被开关隐藏', () => {
      const raids = [
        { ...makeRaid(10), isActive: false },
        { ...makeRaid(25), isActive: false },
        makeVersionRaid('达摩洞', '奉天证道', 10),
      ];
      const account = makeAccount({ roles: [makeRole('role-1')] });

      const result = buildRaidCdOverview({
        raids,
        accounts: [account],
        records: [],
        weeklyRaidNames: ['达摩洞'],
        favoriteRaids: new Set<string>(),
        seasonContext: SEASON_CONTEXT,
        versionOrder: { '苍生铸世': 0, '奉天证道': 1 },
        showWeeklyRaids: false,
        now: NOW,
      });

      expect(result.columns).toEqual([]);
      expect(result.emptyColumnReasons.weeklyHiddenByPreference).toBe(true);
      expect(result.emptyColumnReasons.seasonDisabled).toBe(2);
    });

    it('展示周常开启但历史赛季周常难度全部禁用时，统计被禁用的周常难度', () => {
      const raids = [{ ...makeVersionRaid('达摩洞', '奉天证道', 10), isActive: false }];
      const account = makeAccount({ roles: [makeRole('role-1')] });

      const result = buildRaidCdOverview({
        raids,
        accounts: [account],
        records: [],
        weeklyRaidNames: ['达摩洞'],
        favoriteRaids: new Set<string>(),
        seasonContext: SEASON_CONTEXT,
        versionOrder: { '苍生铸世': 0, '奉天证道': 1 },
        showWeeklyRaids: true,
        now: NOW,
      });

      expect(result.columns).toEqual([]);
      expect(result.emptyColumnReasons.weeklyDisabled).toBe(1);
      expect(result.emptyColumnReasons.weeklyHiddenByPreference).toBe(false);
    });

    it('收藏副本难度全部被禁用时计入收藏来源', () => {
      const raids = [
        { ...makeVersionRaid('达摩洞', '奉天证道', 10), isActive: false },
        makeRaid(25),
      ];
      const account = makeAccount({ roles: [makeRole('role-1')] });

      const result = buildRaidCdOverview({
        raids,
        accounts: [account],
        records: [],
        weeklyRaidNames: [RAID_NAME],
        favoriteRaids: new Set<string>(['达摩洞']),
        seasonContext: SEASON_CONTEXT,
        versionOrder: { '苍生铸世': 0, '奉天证道': 1 },
        showWeeklyRaids: false,
        now: NOW,
      });

      expect(result.columns.map(column => column.key)).toEqual(['25人普通洛阳之战']);
      expect(result.emptyColumnReasons.favoriteDisabled).toBe(1);
    });

    it('赛季 25 人本被「显示列」全部关掉时标记为偏好隐藏', () => {
      const raids = [makeRaid(25)];
      const account = makeAccount({ roles: [makeRole('role-1')] });

      const result = buildRaidCdOverview({
        raids,
        accounts: [account],
        records: [],
        weeklyRaidNames: [RAID_NAME],
        favoriteRaids: new Set<string>(),
        seasonContext: SEASON_CONTEXT,
        showWeeklyRaids: false,
        hiddenColumnKeys: ['25人普通洛阳之战'],
        now: NOW,
      });

      expect(result.columns).toEqual([]);
      expect(result.emptyColumnReasons.seasonHiddenByPreference).toBe(true);
    });

    it('列正常展示时不标记任何偏好隐藏', () => {
      const raids = [makeRaid(25)];
      const account = makeAccount({ roles: [makeRole('role-1')] });

      const result = buildRaidCdOverview({
        raids,
        accounts: [account],
        records: [],
        weeklyRaidNames: [RAID_NAME],
        favoriteRaids: new Set<string>(),
        seasonContext: SEASON_CONTEXT,
        showWeeklyRaids: true,
        now: NOW,
      });

      expect(result.columns.length).toBeGreaterThan(0);
      expect(result.emptyColumnReasons).toEqual({
        weeklyDisabled: 0,
        favoriteDisabled: 0,
        seasonDisabled: 0,
        weeklyHiddenByPreference: false,
        seasonHiddenByPreference: false,
      });
    });
  });
});

describe('buildRaidCdOverview - 玩法参与标记', () => {
  it('没有角色参与试炼 / 百战时，对应标记为 false', () => {
    const raid = makeRaid(25);
    const account = makeAccount({
      roles: [{ ...makeRole('role-1'), visibility: { raid: true, trial: false, baizhan: false } }],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.hasTrialParticipants).toBe(false);
    expect(result.hasBaizhanParticipants).toBe(false);
  });

  it('有角色参与试炼 / 百战时，对应标记为 true', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.hasTrialParticipants).toBe(true);
    expect(result.hasBaizhanParticipants).toBe(true);
  });

  it('代清号不参与试炼 / 百战，只有代清号时标记为 false', () => {
    const raid = makeRaid(25);
    const account = makeAccount({
      type: AccountType.CLIENT,
      roles: [{ ...makeRole('role-1'), isClient: true }],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.hasTrialParticipants).toBe(false);
    expect(result.hasBaizhanParticipants).toBe(false);
  });
});

describe('resolveCdCellClickTarget - 待确认单元格按模块分流', () => {
  const ALL_STATUSES = ['none', 'partial', 'pending', 'complete', 'na'] as const;

  it('只有团队副本的「待确认」打开团队副本待确认面板', () => {
    expect(resolveCdCellClickTarget('raid', 'pending')).toEqual({ kind: 'raid-confirm' });
    // 历史 bug：试炼 / 百战的待确认曾经也走团队副本的待确认回调
    expect(resolveCdCellClickTarget('trial', 'pending')).toEqual({ kind: 'trial-cell' });
    expect(resolveCdCellClickTarget('baizhan', 'pending')).toEqual({ kind: 'baizhan-cell' });
  });

  it('各模块的其余可点击状态分别回到本模块', () => {
    for (const status of ALL_STATUSES) {
      if (status === 'na' || status === 'pending') continue;
      expect(resolveCdCellClickTarget('raid', status)).toEqual({ kind: 'raid-cell' });
      expect(resolveCdCellClickTarget('trial', status)).toEqual({ kind: 'trial-cell' });
      expect(resolveCdCellClickTarget('baizhan', status)).toEqual({ kind: 'baizhan-cell' });
    }
  });

  it('「不适用」的单元格在任何模块都不响应点击', () => {
    for (const module of ['raid', 'trial', 'baizhan'] as const) {
      expect(resolveCdCellClickTarget(module, 'na')).toEqual({ kind: 'none' });
    }
  });
});

describe('resolveActivityCellMode - 试炼 / 百战单元格点击目标', () => {
  it('待确认与已清都进记录列表，不能把待确认当成一次新增', () => {
    expect(resolveActivityCellMode('pending')).toBe('view');
    expect(resolveActivityCellMode('complete')).toBe('view');
  });

  it('未清 / 部分清进入添加记录', () => {
    expect(resolveActivityCellMode('none')).toBe('add');
    expect(resolveActivityCellMode('partial')).toBe('add');
  });

  it('「不适用」不产生点击目标', () => {
    expect(resolveActivityCellMode('na')).toBeNull();
  });
});

describe('matchesPendingRecordScope - 待确认弹窗按角色与副本过滤', () => {
  const scopeRaid: Raid = {
    name: '洛阳之战',
    difficulty: '普通',
    playerCount: 10,
    version: 'Meta V',
    isActive: true,
  };
  const scope: PendingRecordScope = { roleId: 'role-1', raid: scopeRaid };
  const makeScopeRecord = (overrides: Partial<RaidRecord>): RaidRecord => ({
    id: 'record-1',
    accountId: 'account-1',
    roleId: 'role-1',
    raidName: 'Meta V 10人普通洛阳之战',
    date: '2026-11-10',
    goldIncome: 0,
    hasXuanjing: false,
    ...overrides,
  });

  it('同角色同副本实例的记录在范围内', () => {
    expect(matchesPendingRecordScope(makeScopeRecord({}), scope)).toBe(true);
  });

  it('其他角色的记录不在范围内', () => {
    expect(matchesPendingRecordScope(makeScopeRecord({ roleId: 'role-2' }), scope)).toBe(false);
  });

  it('其他副本实例（副本名 / 难度 / 人数不同）的记录不在范围内', () => {
    expect(matchesPendingRecordScope(makeScopeRecord({ raidName: 'Meta V 10人英雄洛阳之战' }), scope)).toBe(false);
    expect(matchesPendingRecordScope(makeScopeRecord({ raidName: 'Meta V 25人普通洛阳之战' }), scope)).toBe(false);
    expect(matchesPendingRecordScope(makeScopeRecord({ raidName: 'Meta V 10人普通范阳大战' }), scope)).toBe(false);
  });

  it('raidName 为空的记录不匹配任何范围', () => {
    expect(matchesPendingRecordScope(makeScopeRecord({ raidName: '' }), scope)).toBe(false);
  });
});

describe('buildRaidCdOverview - 隐藏非满级角色过滤', () => {
  /** 既有调用点未传新参数时不过滤（levelCap 缺省 + 开关默认关闭），保持向后兼容 */
  it('不传新参数时不做等级过滤', () => {
    const raid = makeRaid(25);
    const account = makeAccount({
      roles: [
        { ...makeRole('role-1', '未满级'), level: 50 },
        makeRole('role-2', '老数据'),
      ],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows).toHaveLength(2);
  });

  it('开关开启时等级未达上限的行被排除，等级未知的行保留', () => {
    const raid = makeRaid(25);
    const account = makeAccount({
      roles: [
        { ...makeRole('role-1', '未满级'), level: 120 },
        { ...makeRole('role-2', '已满级'), level: 130 },
        makeRole('role-3', '老数据'),
        { ...makeRole('role-4', '等级为 null'), level: null },
      ],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      levelCap: 130,
      hideNonMaxLevelRoles: true,
      now: NOW,
    });

    const roleNames = result.rows.map(row => row.roleName);
    expect(roleNames).toContain('已满级');
    expect(roleNames).toContain('老数据');
    expect(roleNames).toContain('等级为 null');
    expect(roleNames).not.toContain('未满级');
    expect(result.rows).toHaveLength(3);
  });

  it('版本未配置 levelCap（null）时不过滤', () => {
    const raid = makeRaid(25);
    const account = makeAccount({
      roles: [{ ...makeRole('role-1', '未满级'), level: 50 }],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      levelCap: null,
      hideNonMaxLevelRoles: true,
      now: NOW,
    });

    expect(result.rows).toHaveLength(1);
  });
});

describe('buildRaidCdOverview - 按版本过滤', () => {
  /** 造一个指定大版本的副本难度 */
  function makeVersionRaid(
    name: string,
    version: string,
    playerCount: 10 | 25,
    difficulty: Raid['difficulty'] = '普通',
    isActive = true,
  ): Raid {
    return { ...makeRaid(playerCount, name, difficulty), version, seasonId: undefined, isActive };
  }

  it('只保留指定版本的副本列，且来源统一为 version', () => {
    const current = makeVersionRaid(RAID_NAME, '苍生铸世', 25);
    const history = makeVersionRaid('会战弓月城', '一之窟', 25);
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [current, history],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME, '会战弓月城'],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      versionFilter: '苍生铸世',
      now: NOW,
    });

    expect(result.columns.map(column => column.raid.name)).toEqual([RAID_NAME]);
    expect(result.columns[0].source).toBe('version');
    // 该版本下的副本身份不受「本周团队秘境 / 收藏」限制
    expect(result.columns[0].key).toBe('25人普通洛阳之战');
  });

  it('该版本下被禁用的难度不进入列，并计入 disabledColumnCount', () => {
    const active = makeVersionRaid(RAID_NAME, '苍生铸世', 25, '普通');
    const disabled = makeVersionRaid(RAID_NAME, '苍生铸世', 25, '英雄', false);
    const otherVersion = makeVersionRaid('会战弓月城', '一之窟', 25, '普通', false);
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [active, disabled, otherVersion],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      versionFilter: '苍生铸世',
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual(['25人普通洛阳之战']);
    // 只统计当前版本里被禁用的难度，其他版本的禁用不计入
    expect(result.disabledColumnCount).toBe(1);
  });

  it('列的排序与卡片视图一致：人数在前、难度递增', () => {
    const raid25Hero = makeVersionRaid(RAID_NAME, '苍生铸世', 25, '英雄');
    const raid10 = makeVersionRaid(RAID_NAME, '苍生铸世', 10, '普通');
    const raid25Normal = makeVersionRaid(RAID_NAME, '苍生铸世', 25, '普通');
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [raid25Hero, raid10, raid25Normal],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      versionFilter: '苍生铸世',
      now: NOW,
    });

    expect(result.columns.map(column => column.key)).toEqual([
      '10人普通洛阳之战',
      '25人普通洛阳之战',
      '25人英雄洛阳之战',
    ]);
  });

  it('没有已启用副本时列与行都为空，交由界面给出占位提示', () => {
    const disabled = makeVersionRaid(RAID_NAME, '苍生铸世', 25, '普通', false);
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [disabled],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      versionFilter: '苍生铸世',
      now: NOW,
    });

    expect(result.columns).toHaveLength(0);
    expect(result.disabledColumnCount).toBe(1);
  });

  it('不传 versionFilter 时保持原有周常 + 收藏列逻辑', () => {
    const weeklyRaid = makeRaid(25, RAID_NAME);
    const favoriteRaid = makeRaid(25, '会战弓月城');
    const account = makeAccount({ roles: [makeRole('role-1')] });

    const result = buildRaidCdOverview({
      raids: [weeklyRaid, favoriteRaid],
      accounts: [account],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(['会战弓月城']),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.columns.map(column => column.source)).toEqual(['weekly', 'favorite']);
  });
});

describe('matchesCdAccountTypeFilter - 本人 / 代清过滤口径', () => {
  it('「全部」不排除任何账号', () => {
    expect(matchesCdAccountTypeFilter(AccountType.OWN, 'all')).toBe(true);
    expect(matchesCdAccountTypeFilter(AccountType.CLIENT, 'all')).toBe(true);
  });

  it('「本人」只保留本人账号', () => {
    expect(matchesCdAccountTypeFilter(AccountType.OWN, 'own')).toBe(true);
    expect(matchesCdAccountTypeFilter(AccountType.CLIENT, 'own')).toBe(false);
  });

  it('「代清」只保留代清账号', () => {
    expect(matchesCdAccountTypeFilter(AccountType.CLIENT, 'client')).toBe(true);
    expect(matchesCdAccountTypeFilter(AccountType.OWN, 'client')).toBe(false);
  });
});

describe('buildRaidCdOverview - 行上的账号类型', () => {
  /** 概览的「本人 / 代清」过滤完全依赖行上的 accountType，这里锁住它确实按账号类型写入 */
  it('本人账号与代清账号的行分别带上各自的账号类型', () => {
    const raid = makeRaid(25);
    const ownAccount = makeAccount({
      id: 'account-own',
      accountName: '大号',
      type: AccountType.OWN,
      roles: [makeRole('role-own', '本人角色')],
    });
    const clientAccount = makeAccount({
      id: 'account-client',
      accountName: '老板号',
      type: AccountType.CLIENT,
      roles: [makeRole('role-client', '代清角色')],
    });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [ownAccount, clientAccount],
      records: [],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    const byRole = new Map(result.rows.map(row => [row.roleName, row.accountType]));
    expect(byRole.get('本人角色')).toBe(AccountType.OWN);
    expect(byRole.get('代清角色')).toBe(AccountType.CLIENT);
  });
});

describe('buildRaidCdOverview - 茗伊进度覆盖', () => {
  /** 窗口判定只关心是否包含 now，这里用相对 now 的区间构造 */
  const ACTIVE_WINDOW = { windowStart: NOW.getTime() - 3600_000, windowEnd: NOW.getTime() + 3600_000 };
  const PAST_WINDOW = { windowStart: NOW.getTime() - 7200_000, windowEnd: NOW.getTime() - 3600_000 };

  const makeCoverage = (
    confirmedBossNames: string[],
    window: { windowStart: number; windowEnd: number } = ACTIVE_WINDOW,
  ) => ({
    roleId: 'role-1',
    roleName: '张三',
    accountId: 'account-1',
    canonicalRaidKey: 'luoyangzhizhan_25_normal',
    raidFullName: '25人普通洛阳之战',
    playerCount: 25,
    confirmedBossNames,
    ...window,
  });

  const makeCandidate = (window: { windowStart: number; windowEnd: number } = ACTIVE_WINDOW) => ({
    id: 'candidate-1',
    roleId: 'role-1',
    roleName: '张三',
    accountId: 'account-1',
    mapId: 836,
    canonicalRaidKey: 'luoyangzhizhan_25_normal',
    raidFullName: '25人普通洛阳之战',
    playerCount: 25,
    difficulty: '普通',
    observedAtSec: Math.floor(NOW.getTime() / 1000),
    revision: 1,
    pendingBosses: [{ bossId: 'luoyangzhizhan_1', name: '突利和顺', order: 1 }],
    claimedCount: 1,
    confirmedCount: 0,
    ...window,
  });

  it('本机没有记录时，茗伊已确认的 BOSS 也计入已清', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      mingyiCoverage: [makeCoverage(['突利和顺', '田承嗣'])],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    const cell = result.rows[0].cells['25人普通洛阳之战'];
    expect(cell.status).toBe('partial');
    expect(cell.clearedCount).toBe(2);
    expect(cell.totalCount).toBe(5);
    const covered = cell.bossCooldowns?.find(boss => boss.bossName === '突利和顺');
    expect(covered?.hasRecord).toBe(true);
    expect(covered?.canAddRecord).toBe(false);
  });

  it('茗伊覆盖全部 BOSS 时记为已清，并计入列头已清数', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      mingyiCoverage: [makeCoverage(['突利和顺', '田承嗣', '伊曼·寂夜', '阿史那承庆', '史朝义'])],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    const cell = result.rows[0].cells['25人普通洛阳之战'];
    expect(cell.status).toBe('complete');
    expect(cell.clearedCount).toBe(5);
    expect(result.columns[0].clearedCount).toBe(1);
  });

  it('覆盖不属于当前周期时不计入已清', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      mingyiCoverage: [makeCoverage(['突利和顺', '田承嗣'], PAST_WINDOW)],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows[0].cells['25人普通洛阳之战'].status).toBe('none');
  });

  it('覆盖按副本完整名匹配，不会串到其他难度列', () => {
    const raid25 = makeRaid(25);
    const raid10 = makeRaid(10);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [raid25, raid10],
      accounts: [account],
      records: [],
      mingyiCoverage: [makeCoverage(['突利和顺', '田承嗣'])],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows[0].cells['25人普通洛阳之战'].status).toBe('partial');
    expect(result.rows[0].cells['10人普通洛阳之战'].status).toBe('none');
  });

  it('有茗伊候选但尚未确认时显示待确认，且不算已清', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      mingyiCandidates: [makeCandidate()],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    const cell = result.rows[0].cells['25人普通洛阳之战'];
    expect(cell.status).toBe('pending');
    expect(cell.clearedCount).toBe(0);
    expect(result.rows[0].pendingClearedCount).toBe(1);
    expect(result.columns[0].clearedCount).toBe(0);
  });

  it('候选不属于当前周期时不触发待确认', () => {
    const raid = makeRaid(25);
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      mingyiCandidates: [makeCandidate(PAST_WINDOW)],
      weeklyRaidNames: [RAID_NAME],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows[0].cells['25人普通洛阳之战'].status).toBe('none');
  });

  it('覆盖里的 BOSS 名在本副本对不上时不判定为已清', () => {
    // 副本没有配置 BOSS 列表（或名字对不上）时，bossCooldowns 为空；
    // 此时不能因为「存在一条覆盖」就把格子判成已清，否则会凭空显示打完了。
    const raid = makeRaid(25, '无名副本');
    const account = makeAccount({ roles: [makeRole('role-1', '张三')] });

    const result = buildRaidCdOverview({
      raids: [raid],
      accounts: [account],
      records: [],
      mingyiCoverage: [makeCoverage(['突利和顺', '田承嗣'])],
      weeklyRaidNames: ['无名副本'],
      favoriteRaids: new Set<string>(),
      seasonContext: SEASON_CONTEXT,
      now: NOW,
    });

    expect(result.rows[0].cells['25人普通无名副本'].status).toBe('none');
  });
});

/**
 * 概览表与副本详情页共用这三个纯函数。
 * 只要它们的行为被锁住，两处的判定就不会各写一套后悄悄漂移。
 */
describe('茗伊覆盖判定的共用工具', () => {
  const ACTIVE_WINDOW = { windowStart: NOW.getTime() - 3600_000, windowEnd: NOW.getTime() + 3600_000 };
  const PAST_WINDOW = { windowStart: NOW.getTime() - 7200_000, windowEnd: NOW.getTime() - 3600_000 };

  const makeCoverage = (
    roleId: string,
    confirmedBossNames: string[],
    window: { windowStart: number; windowEnd: number } = ACTIVE_WINDOW,
  ) => ({
    roleId,
    roleName: '张三',
    accountId: 'account-1',
    canonicalRaidKey: 'luoyangzhizhan_25_normal',
    raidFullName: '25人普通洛阳之战',
    playerCount: 25,
    confirmedBossNames,
    ...window,
  });

  const makeBosses = (covered: string[]) => [
    { bossId: 'b1', bossName: '突利和顺', hasRecord: false, canAddRecord: true },
    { bossId: 'b2', bossName: '田承嗣', hasRecord: false, canAddRecord: true },
    { bossId: 'b3', bossName: '伊曼·寂夜', hasRecord: true, canAddRecord: false },
  ].map(boss => ({ ...boss, hasRecord: covered.includes(boss.bossName) || boss.hasRecord }));

  it('索引按角色 + 副本完整名分桶，不同角色不串', () => {
    const index = buildMingyiCoverageIndex(
      [makeCoverage('role-1', ['突利和顺']), makeCoverage('role-2', ['田承嗣'])],
      NOW,
    );

    expect([...(index.get(`role-1\u0000${raidFullNameOf(makeRaid(25))}`) ?? [])]).toEqual(['突利和顺']);
    expect([...(index.get(`role-2\u0000${raidFullNameOf(makeRaid(25))}`) ?? [])]).toEqual(['田承嗣']);
    expect(index.get('role-3\u0000洛阳之战')).toBeUndefined();
  });

  it('索引只收当前周期内的覆盖，过期窗口不进索引', () => {
    const index = buildMingyiCoverageIndex(
      [makeCoverage('role-1', ['突利和顺']), makeCoverage('role-2', ['田承嗣'], PAST_WINDOW)],
      NOW,
    );

    expect(index.size).toBe(1);
    expect(index.has(`role-2\u0000${raidFullNameOf(makeRaid(25))}`)).toBe(false);
  });

  it('并入覆盖只改 hasRecord / canAddRecord，不伪造击杀时间', () => {
    const merged = applyMingyiCoverageToBossCooldowns(makeBosses([]), new Set(['突利和顺']));
    const covered = merged.find(boss => boss.bossName === '突利和顺');

    expect(covered?.hasRecord).toBe(true);
    expect(covered?.canAddRecord).toBe(false);
    expect(covered?.lastRecordDate).toBeUndefined();
    expect(merged.find(boss => boss.bossName === '田承嗣')?.hasRecord).toBe(false);
  });

  it('没有覆盖时原样返回同一份数组，避免无意义的重渲染', () => {
    const bosses = makeBosses([]);
    expect(applyMingyiCoverageToBossCooldowns(bosses, undefined)).toBe(bosses);
    expect(applyMingyiCoverageToBossCooldowns(bosses, new Set())).toBe(bosses);
  });

  it('覆盖名对不上任何 BOSS 时不算已清', () => {
    // 真实调用顺序是「先并入、再判定」，两个调用点都遵循这个顺序
    const merged = applyMingyiCoverageToBossCooldowns(makeBosses([]), new Set(['突利和顺']));
    expect(hasMingyiCoverageOnRaid(merged, new Set(['突利和顺']))).toBe(true);
    // 名字对不上：并入后没有任何 BOSS 被标记，判定必须是未清
    expect(hasMingyiCoverageOnRaid(makeBosses([]), new Set(['不存在的首领']))).toBe(false);
    // 副本没有 BOSS 配置：即使有覆盖也不算已清
    expect(hasMingyiCoverageOnRaid([], new Set(['突利和顺']))).toBe(false);
  });
});
