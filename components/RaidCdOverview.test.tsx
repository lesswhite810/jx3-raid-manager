/**
 * RaidCdOverview 渲染测试
 *
 * 概览表的价值在于「不点进去就能看出哪个号没清」，所以这里直接断言渲染出来的
 * 文案与配色，确保未清、部分清、已清三种状态在界面上真的能区分开。
 */

import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { Account, AccountType, BaizhanRecord, Raid, RaidRecord, TrialPlaceRecord } from '../types';
import { injectDefaultBosses } from '../data/raidBosses';
import { RaidCdOverview, SEASON_COLUMN_PREF_KEY } from './RaidCdOverview';
import { RoleSnapshot, getWeeklyResetStart } from '../services/roleSnapshot';
import { TrialProgressPeriod } from '../utils/trialProgress';
import { buildRaidRoleVisibilityMap, RaidRoleVisibilityMap } from '../utils/raidRoleUtils';

// 组件内部通过 useAppConfig 取游戏目录并拉取快照；静态渲染不跑 effect，
// 这里 mock 成未配置目录的空上下文，侠行周列的数据用 roleSnapshots prop 注入
vi.mock('../contexts/AppConfigContext', () => ({
  useAppConfig: () => ({
    appConfig: { gameDirectory: null },
    isLoading: false,
  }),
}));

const BOSS_IDS = [
  'luoyangzhizhan_1',
  'luoyangzhizhan_2',
  'luoyangzhizhan_3',
  'luoyangzhizhan_4',
  'luoyangzhizhan_5',
];

const RAID: Raid = injectDefaultBosses({
  name: '洛阳之战',
  version: '苍生铸世',
  seasonId: 1,
  playerCount: 25,
  difficulty: '普通',
  isActive: true,
});

const ACCOUNT: Account = {
  id: 'account-1',
  accountName: '大号',
  type: AccountType.OWN,
  roles: [{ id: 'role-1', name: '张三', server: '天鹅坪', region: '电信五区' }],
};

const SEASON_CONTEXT = { currentSeasonId: 1, currentVersionName: '苍生铸世' };
const TRIAL_PERIOD: TrialProgressPeriod = { start: new Date(2026, 10, 2, 7, 0).getTime() };

function makeRecord(overrides: Partial<RaidRecord> = {}): RaidRecord {
  return {
    id: 'record-1',
    accountId: 'account-1',
    roleId: 'role-1',
    raidName: '25人普通洛阳之战',
    date: new Date().getTime(),
    goldIncome: 0,
    hasXuanjing: false,
    source: 'manual',
    status: 'confirmed',
    ...overrides,
  };
}

function makeTrialRecord(overrides: Partial<TrialPlaceRecord> = {}): TrialPlaceRecord {
  return {
    id: 'trial-1',
    accountId: 'account-1',
    roleId: 'role-1',
    roleName: '张三',
    server: '天鹅坪',
    date: new Date().getTime(),
    layer: 1,
    bosses: [],
    // 已知牌位，否则该轮会计入「待确认」而掩盖本次要断言的三态
    flippedIndex: 1,
    type: 'trial',
    ...overrides,
  } as TrialPlaceRecord;
}

function makeBaizhanRecord(overrides: Partial<BaizhanRecord> = {}): BaizhanRecord {
  return {
    id: 'baizhan-1',
    accountId: 'account-1',
    roleId: 'role-1',
    roleName: '张三',
    server: '天鹅坪',
    date: new Date().getTime(),
    goldIncome: 0,
    type: 'baizhan',
    ...overrides,
  };
}

const noop = () => undefined;
const noopConfirmRaid = (_scope: { roleId: string; raid: Raid }) => undefined;

const makeSnapshot = (overrides: Partial<RoleSnapshot> = {}): RoleSnapshot => ({
  guid: '0x1234',
  name: '张三',
  server: '天鹅坪',
  region: '电信区',
  account: '大号',
  gold: 0,
  silver: 0,
  copper: 0,
  justice: 6150,
  justiceRemain: 4900,
  equipScore: 20903,
  // 默认落在当前游戏周内，避免快照被判定为过期（过期快照按满额 9,000 显示）
  snapshotTime: Math.floor(getWeeklyResetStart() / 1000) + 3600,
  ...overrides,
});

interface RenderOptions {
  records?: RaidRecord[];
  trialRecords?: TrialPlaceRecord[];
  baizhanRecords?: BaizhanRecord[];
  account?: Account | null;
  /** 需要同时渲染本人号与代清号时使用，优先级高于 account */
  accounts?: Account[];
  /** 'loading' 用来模拟「周期尚未就绪」，对应组件收到 undefined 的场景 */
  trialProgressPeriod?: TrialProgressPeriod | null | 'loading';
  /** 单副本级别的角色禁用配置 */
  raidRoleVisibility?: RaidRoleVisibilityMap;
  /** 只看某个大版本时的列过滤 */
  versionFilter?: string;
  title?: string;
  emptyLabel?: string;
  /** 数据加载中：无行时显示骨架占位 */
  loading?: boolean;
  /** 覆盖默认的副本列表，用于需要多个版本的场景 */
  raids?: Raid[];
  /** 茗伊角色统计快照（侠行周列数据源） */
  roleSnapshots?: RoleSnapshot[];
  /** 点击角色名称进入角色详情页 */
  onOpenRoleDetail?: (row: { roleId: string; accountId: string }) => void;
}

const renderOverview = ({
  records = [],
  trialRecords = [],
  baizhanRecords = [],
  account = ACCOUNT,
  accounts,
  trialProgressPeriod = TRIAL_PERIOD,
  raidRoleVisibility,
  versionFilter,
  title,
  emptyLabel,
  loading,
  raids = [RAID],
  roleSnapshots,
  onOpenRoleDetail,
}: RenderOptions = {}): string => {
  // 注意：解构默认值会把显式传入的 undefined 也替换掉，所以「加载中」用哨兵值区分
  const resolvedPeriod = trialProgressPeriod === 'loading' ? undefined : trialProgressPeriod;
  const resolvedAccounts = accounts ?? (account ? [account] : []);
  return renderToStaticMarkup(
    <RaidCdOverview
      raids={raids}
      accounts={resolvedAccounts}
      records={records}
      trialRecords={trialRecords}
      baizhanRecords={baizhanRecords}
      trialProgressPeriod={resolvedPeriod}
      raidRoleVisibility={raidRoleVisibility}
      versionFilter={versionFilter}
      title={title}
      emptyLabel={emptyLabel}
      loading={loading}
      roleSnapshots={roleSnapshots}
      weeklyRaidNames={['洛阳之战']}
      favoriteRaids={new Set<string>()}
      seasonContext={SEASON_CONTEXT}
      onOpenRaid={noop}
      onOpenTrial={noop}
      onOpenBaizhan={noop}
      onRequestConfirmRaid={noopConfirmRaid}
      onOpenRaidCell={noop}
      onOpenTrialCell={noop}
      onOpenBaizhanCell={noop}
      onOpenRoleDetail={onOpenRoleDetail}
    />,
  );
};

describe('RaidCdOverview', () => {
  it('展示概览标题、副本列与未清状态', () => {
    const markup = renderOverview();

    expect(markup).toContain('CD 概览');
    expect(markup).toContain('洛阳之战');
    expect(markup).toContain('25人普通');
    expect(markup).toContain('张三');
    expect(markup).toContain('未清');
    expect(markup).toContain('bg-ds-success-soft');
  });

  it('打完全部 BOSS 后该格子显示为已清', () => {
    const markup = renderOverview({
      records: [
        makeRecord({ bossIds: BOSS_IDS, bossNames: ['突利和顺', '田承嗣', '伊曼·寂夜', '阿史那承庆', '史朝义'] }),
      ],
      // 试炼与百战也打满，避免它们各自的「未清」绿色底干扰本用例的配色断言
      trialRecords: [
        makeTrialRecord(),
        makeTrialRecord({ id: 'trial-2' }),
        makeTrialRecord({ id: 'trial-3' }),
      ],
      baizhanRecords: [makeBaizhanRecord()],
    });

    expect(markup).toContain('已清');
    // 已清的格子用中性灰，不再出现「未清」的绿色底
    expect(markup).not.toContain('bg-ds-success-soft');
  });

  it('只打部分 BOSS 时用 已清/总数 的形式提示进度', () => {
    const markup = renderOverview({
      records: [makeRecord({ bossIds: BOSS_IDS.slice(0, 2), bossNames: ['突利和顺', '田承嗣'] })],
    });

    expect(markup).toContain('2/5');
    expect(markup).toContain('bg-ds-info-soft');
  });

  it('有待确认记录时格子显示待确认，并用警示配色', () => {
    const markup = renderOverview({
      records: [makeRecord({ source: 'auto', status: 'pending' })],
    });

    expect(markup).toContain('待确认');
    expect(markup).toContain('bg-ds-warning-soft');
  });

  it('有扫描中记录的格子同样显示待确认，不弹添加提示', () => {
    const markup = renderOverview({
      records: [makeRecord({ source: 'auto', status: 'scanning' })],
    });

    expect(markup).toContain('待确认');
    expect(markup).toContain('bg-ds-warning-soft');
    // 团队副本格子的点击提示引导处理待确认记录，而不是添加记录
    expect(markup).toContain('（点击处理该角色该副本的待确认记录）');
  });

  it('装分列展示装分，未填写时显示占位符', () => {
    const scored = renderOverview({
      account: { ...ACCOUNT, roles: [{ ...ACCOUNT.roles[0], equipmentScore: 213456 }] },
    });
    expect(scored).toContain('装分');
    expect(scored).toContain('213,456');

    const unscored = renderOverview();
    expect(unscored).toContain('—');
  });

  it('没有快照数据时不显示侠行周列，不占位置', () => {
    const markup = renderOverview();

    // 表头与恢复按钮都不出现（没有快照数据时列与入口都无意义）
    expect(markup).not.toContain('侠行周');
    expect(markup).toContain('装分');
  });

  it('角色匹配到快照时侠行周列展示本周还可获得的侠行值', () => {
    const markup = renderOverview({
      roleSnapshots: [makeSnapshot({ justiceRemain: 4900 })],
    });

    expect(markup).toContain('侠行周');
    expect(markup).toContain('4,900');
    // 悬停提示带侠行余额与快照时间
    expect(markup).toContain('侠行值 6,150');
    expect(markup).toContain('本周还可获得');
  });

  it('本周侠行已满时显示 0 并用成功色', () => {
    const weekStartMs = getWeeklyResetStart();
    const markup = renderOverview({
      roleSnapshots: [makeSnapshot({ justiceRemain: 0, justice: 0, snapshotTime: Math.floor(weekStartMs / 1000) + 3600 })],
    });

    expect(markup).toContain('text-ds-success-strong');
    expect(markup).not.toContain('已拿满');
    expect(markup).not.toContain('4,900');
  });

  it('余额不为 0 却记录周剩余为 0 时按满额显示，不误报已拿满', () => {
    // 实测 50 级小号：侠行余额 20,330，茗伊落盘的 justice_remain 却是 0。
    // 概览不能据此显示 0，否则用户会以为本周侠行已经拿满。
    const weekStartMs = getWeeklyResetStart();
    const markup = renderOverview({
      roleSnapshots: [makeSnapshot({
        justiceRemain: 0,
        justice: 20330,
        snapshotTime: Math.floor(weekStartMs / 1000) + 3600,
      })],
    });

    expect(markup).toContain('9,000');
    expect(markup).toContain('本周剩余额度未取到，按满额估算');
    // 只有「已拿满」才标成功色：这里应保持普通弱化色，不能误标成已拿满
    expect(markup).toContain('font-mono whitespace-nowrap text-muted" title="侠行值 20,330');
  });

  it('过期快照（本周未登录）按满额 9,000 显示，不沿用旧值', () => {
    const weekStartMs = getWeeklyResetStart();
    const markup = renderOverview({
      roleSnapshots: [makeSnapshot({ justiceRemain: 1560, snapshotTime: Math.floor(weekStartMs / 1000) - 3600 })],
    });

    expect(markup).toContain('9,000');
    expect(markup).not.toContain('1,560');
  });

  it('默认显示侠行周列，操作列头带显示列配置入口', () => {
    const markup = renderOverview({
      roleSnapshots: [makeSnapshot({ justiceRemain: 4900 })],
    });

    expect(markup).toContain('侠行周</th>');
    expect(markup).toContain('配置显示列');
  });

  it('隐藏偏好生效时列隐藏（配置菜单中可重新勾选）', () => {
    vi.stubGlobal('localStorage', {
      getItem: vi.fn(() => '0'),
      setItem: vi.fn(),
      removeItem: vi.fn(),
    });
    try {
      const markup = renderOverview({
        roleSnapshots: [makeSnapshot({ justiceRemain: 4900 })],
      });
      expect(markup).not.toContain('侠行周</th>');
      expect(markup).not.toContain('4,900');
      // 配置入口常驻，菜单打开后可重新勾选显示
      expect(markup).toContain('配置显示列');
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('当前赛季副本未进本周名单时也补成列', () => {
    const futu = injectDefaultBosses({
      name: '浮屠寂庐',
      version: '苍生铸世',
      seasonId: 1,
      playerCount: 25,
      difficulty: '挑战',
      isActive: true,
    });
    const markup = renderOverview({ raids: [RAID, futu] });

    expect(markup).toContain('洛阳之战');
    expect(markup).toContain('浮屠寂庐');
    expect(markup).toContain('25人挑战');
  });

  it('当前赛季的 10 人难度也补成列', () => {
    const tenPlayer = injectDefaultBosses({
      name: '浮屠寂庐',
      version: '苍生铸世',
      seasonId: 1,
      playerCount: 10,
      difficulty: '普通',
      isActive: true,
    });
    const markup = renderOverview({ raids: [RAID, tenPlayer] });

    // 10 人难度成列，不再只补 25 人
    expect(markup).toContain('10人普通');
    expect(markup).toContain('浮屠寂庐');
  });

  it('被关闭的赛季列不渲染，并在表格底部说明', () => {
    const futu = injectDefaultBosses({
      name: '浮屠寂庐',
      version: '苍生铸世',
      seasonId: 1,
      playerCount: 25,
      difficulty: '挑战',
      isActive: true,
    });
    vi.stubGlobal('localStorage', {
      getItem: vi.fn((key: string) => (key === SEASON_COLUMN_PREF_KEY ? JSON.stringify(['25人挑战浮屠寂庐']) : null)),
      setItem: vi.fn(),
      removeItem: vi.fn(),
    });
    try {
      const markup = renderOverview({ raids: [RAID, futu] });
      expect(markup).toContain('洛阳之战');
      expect(markup).not.toContain('浮屠寂庐');
      expect(markup).toContain('已隐藏 1 个当前赛季副本难度');
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('赛季列被全部隐藏时给出恢复入口，不留下无法操作的空白', () => {
    vi.stubGlobal('localStorage', {
      getItem: vi.fn((key: string) => (
        key === SEASON_COLUMN_PREF_KEY ? JSON.stringify(['25人普通洛阳之战']) : null
      )),
      setItem: vi.fn(),
      removeItem: vi.fn(),
    });
    try {
      const markup = renderOverview();
      // 角色列仍保留，只在表格底部说明列被关光并给出恢复入口
      expect(markup).toContain('<table');
      expect(markup).toContain('张三');
      expect(markup).toContain('当前赛季副本列已在「显示列」里全部关闭');
      expect(markup).toContain('恢复默认显示');
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('快照没覆盖到的角色行显示占位符（至少一个角色匹配时列仍保留）', () => {
    const markup = renderOverview({
      accounts: [
        ACCOUNT,
        {
          id: 'account-2',
          accountName: '小号',
          type: AccountType.OWN,
          roles: [{ id: 'role-2', name: '李四', server: '天鹅坪', region: '电信五区' }],
        },
      ],
      roleSnapshots: [makeSnapshot({ name: '张三' })],
    });

    expect(markup).toContain('侠行周');
    expect(markup).toContain('4,900');
    expect(markup).toContain('没有该角色的茗伊统计快照');
  });

  it('账号未配置密码时不渲染复制密码按钮', () => {
    const markup = renderOverview();

    expect(markup).toContain('复制账号');
    expect(markup).not.toContain('复制密码');
  });

  it('账号配置了密码时渲染复制密码按钮', () => {
    const markup = renderOverview({ account: { ...ACCOUNT, password: 'secret' } });

    expect(markup).toContain('复制账号');
    expect(markup).toContain('复制密码');
  });

  it('试炼之地与百战列：按本周次数展示进度', () => {
    const markup = renderOverview({
      trialRecords: [makeTrialRecord(), makeTrialRecord({ id: 'trial-2' })],
      baizhanRecords: [makeBaizhanRecord()],
    });

    expect(markup).toContain('试炼之地');
    expect(markup).toContain('百战');
    // 本周首次通关第 1 层，额外获得 1 次首通翻牌：周额度 1/3，另显示首通额外 1 次
    expect(markup).toContain('1/3 +1');
    expect(markup).not.toContain('试炼之地本周翻牌 2/4');
    // 百战每周 1 次，已完成 1 次 → 已清
    expect(markup).toContain('1/1');
  });

  it('试炼进度周期未加载完成时该列按不适用处理，不误报未清', () => {
    const markup = renderOverview({ trialProgressPeriod: 'loading' });

    expect(markup).toContain('试炼之地');
    // 周期未知时不能把「还没加载完」显示成「本周 0/3 没打」
    expect(markup).not.toContain('0/3');
  });

  it('角色只关闭团队副本可见性时仍会出现在概览里（试炼/百战仍在参与）', () => {
    const markup = renderOverview({
      account: { ...ACCOUNT, roles: [{ ...ACCOUNT.roles[0], visibility: { raid: false } }] },
    });

    expect(markup).toContain('张三');
  });

  it('三个模块都被关闭的角色不渲染，整块为空', () => {
    const markup = renderOverview({
      account: {
        ...ACCOUNT,
        roles: [{ ...ACCOUNT.roles[0], visibility: { raid: false, trial: false, baizhan: false } }],
      },
    });

    expect(markup).toBe('');
  });

  it('在某个副本里被禁用的角色，该副本列显示为不适用且不可点击', () => {
    const markup = renderOverview({
      raidRoleVisibility: buildRaidRoleVisibilityMap([
        { roleId: 'role-1', raidKey: '25人普通洛阳之战', visible: false },
      ]),
    });

    // 角色行仍在（试炼 / 百战还在参与），但副本这一格变成「不适用」
    expect(markup).toContain('张三');
    expect(markup).toContain('（不适用）');
    expect(markup).toContain('未清 0');
  });

  it('没有单副本禁用配置时副本列照常显示未清', () => {
    const markup = renderOverview();

    expect(markup).not.toContain('（不适用）');
    expect(markup).toContain('未清 1');
  });

  it('没有账号时整块不渲染，避免占位', () => {
    expect(renderOverview({ account: null })).toBe('');
  });

  it('未清单元格提示点击添加记录', () => {
    const markup = renderOverview();

    expect(markup).toContain('点击添加记录');
    expect(markup).not.toContain('点击查看记录');
  });

  it('已清单元格提示点击查看记录', () => {
    const markup = renderOverview({
      records: [
        makeRecord({ bossIds: BOSS_IDS, bossNames: ['突利和顺', '田承嗣', '伊曼·寂夜', '阿史那承庆', '史朝义'] }),
      ],
      trialRecords: [
        makeTrialRecord(),
        makeTrialRecord({ id: 'trial-2' }),
        makeTrialRecord({ id: 'trial-3' }),
      ],
      baizhanRecords: [makeBaizhanRecord()],
    });

    expect(markup).toContain('点击查看记录');
  });

  it('待确认单元格提示点击处理，不再提示添加或查看', () => {
    const markup = renderOverview({ records: [makeRecord({ source: 'auto', status: 'pending' })] });

    expect(markup).toContain('点击处理');
  });

  it('试炼之地待确认走本模块的查看并确认，不再复用团队副本待确认入口', () => {
    const markup = renderOverview({
      trialRecords: [makeTrialRecord({ status: 'pending' })],
    });

    // 试炼待确认有独立的入口文案
    expect(markup).toContain('试炼之地有记录待确认（点击查看并确认）');
    // 没有团队副本待确认记录时，不应出现团队副本专用的处理文案
    expect(markup).not.toContain('点击处理');
  });

  it('团队副本待确认仍走团队副本的处理入口，不出现试炼的确认文案', () => {
    const markup = renderOverview({
      records: [makeRecord({ source: 'auto', status: 'pending' })],
    });

    expect(markup).toContain('点击处理');
    expect(markup).not.toContain('点击查看并确认');
  });

  it('团队副本待确认单元格的提示点明只处理该角色该副本的记录', () => {
    const markup = renderOverview({
      records: [makeRecord({ source: 'auto', status: 'pending' })],
    });

    // 用户要求：点某角色某副本的「待确认」，弹窗只显示对应角色对应副本的记录
    expect(markup).toContain('（点击处理该角色该副本的待确认记录）');
  });

  describe('按版本展示（具体赛季视图）', () => {
    const HISTORY_RAID: Raid = injectDefaultBosses({
      name: '会战弓月城',
      version: '一之窟',
      playerCount: 25,
      difficulty: '普通',
      isActive: true,
    });

    it('只渲染该版本的副本列，并隐藏试炼之地 / 百战列', () => {
      const markup = renderOverview({
        versionFilter: '苍生铸世',
        title: '苍生铸世 CD 概览',
        raids: [RAID, HISTORY_RAID],
      });

      expect(markup).toContain('苍生铸世 CD 概览');
      expect(markup).toContain('洛阳之战');
      // 其他版本的副本不应出现在当前版本的表格里
      expect(markup).not.toContain('会战弓月城');
      // 版本视图只关心副本 CD，试炼/百战放回概览看
      expect(markup).not.toContain('试炼之地');
      expect(markup).not.toContain('本周翻牌');
    });

    it('版本视图不出现试炼相关列或文案', () => {
      const markup = renderOverview({ versionFilter: '苍生铸世' });

      expect(markup).not.toContain('试炼进行中');
      expect(markup).not.toContain('试炼之地');
    });

    it('该版本没有已启用副本时保留角色列，并在表格底部说明原因', () => {
      const markup = renderOverview({
        versionFilter: '苍生铸世',
        title: '苍生铸世 CD 概览',
        emptyLabel: '该版本下没有已启用的副本，切换到「副本卡片」可启用副本难度。',
        raids: [{ ...RAID, isActive: false }],
      });

      expect(markup).toContain('苍生铸世 CD 概览');
      // 角色列是表格骨架：副本列没了也要留住角色行，不能整块变空白
      expect(markup).toContain('<table');
      expect(markup).toContain('张三');
      expect(markup).toContain('该版本下没有已启用的副本难度');
    });

    it('不传 emptyLabel 时：有角色仍渲染表格，没有角色才整块不渲染', () => {
      // 副本列全空但有角色 → 保留表格骨架
      const withRole = renderOverview({ raids: [{ ...RAID, isActive: false }] });
      expect(withRole).toContain('<table');
      expect(withRole).toContain('张三');

      // 连角色都没有 → 整块不渲染
      const withoutRole = renderOverview({ account: null, raids: [{ ...RAID, isActive: false }] });
      expect(withoutRole).toBe('');
    });
  });

  describe('加载态与紧凑布局（UI/UX 优化）', () => {
    it('单元格用 ds-* 语义 token 着色，自动适配主题且不重复堆图例', () => {
      const markup = renderOverview();

      // 单元格文字直接标明状态，无需额外的色块图例/说明块
      expect(markup).not.toContain('各色含义与操作说明');
      expect(markup).toContain('未清');
      // 单元格与汇总配色用语义 token，随主题切换，不硬编码 hex
      expect(markup).toContain('bg-ds-success-soft');
      expect(markup).toContain('text-ds-warning-strong');
    });

    it('待确认汇总恒为占位，为 0 时也渲染（降低透明度避免数字跳动）', () => {
      const markup = renderOverview();

      expect(markup).toContain('待确认 0');
      expect(markup).toContain('text-ds-warning-strong opacity-50');
    });

    it('加载中且无角色行时显示骨架占位，即使未传 emptyLabel', () => {
      const markup = renderOverview({ loading: true, account: null });

      expect(markup).toContain('数据加载中');
      expect(markup).toContain('aria-busy="true"');
      expect(markup).toContain('animate-pulse');
      // 骨架态不渲染表格本体
      expect(markup).not.toContain('<table');
    });

    it('加载完成（非 loading）时表格带 aria-busy=false', () => {
      const markup = renderOverview();

      expect(markup).toContain('aria-busy="false"');
    });
  });

  describe('本人 / 代清过滤', () => {
    const CLIENT_ROLE = { id: 'role-2', name: '李四', server: '天鹅坪', region: '电信五区' };
    const CLIENT_ACCOUNT: Account = {
      id: 'account-2',
      accountName: '老板号',
      type: AccountType.CLIENT,
      roles: [CLIENT_ROLE],
    };

    it('同时存在本人与代清账号时展示按账号类型过滤的控件', () => {
      const markup = renderOverview({ accounts: [ACCOUNT, CLIENT_ACCOUNT] });

      expect(markup).toContain('按账号类型过滤角色');
      expect(markup).toContain('本人');
      expect(markup).toContain('代清');
    });

    it('只有本人账号时不展示该控件，避免出现点了没效果的筛选项', () => {
      const markup = renderOverview();

      expect(markup).not.toContain('按账号类型过滤角色');
    });

    it('只有代清账号时同样不展示该控件', () => {
      const markup = renderOverview({ accounts: [CLIENT_ACCOUNT] });

      expect(markup).not.toContain('按账号类型过滤角色');
    });

    it('默认停在「全部」，两类角色都出现在表里', () => {
      const markup = renderOverview({ accounts: [ACCOUNT, CLIENT_ACCOUNT] });

      // 三个按钮里只有「全部」处于选中态
      expect(markup.split('aria-pressed="true"').length - 1).toBe(1);
      expect(markup.split('aria-pressed="false"').length - 1).toBe(2);
      expect(markup).toContain('张三');
      expect(markup).toContain('李四');
    });
  });

  describe('角色详情入口', () => {
    it('传入 onOpenRoleDetail 时角色名称渲染为可点击按钮', () => {
      const markup = renderOverview({ onOpenRoleDetail: noop });

      expect(markup).toContain('查看 张三 的角色详情');
      expect(markup).toContain('hover:text-ds-success-strong');
      expect(markup).toContain('张三·天鹅坪');
    });

    it('未传入 onOpenRoleDetail 时保留纯文本角色名，避免不可用的按钮', () => {
      const markup = renderOverview();

      expect(markup).not.toContain('查看 张三 的角色详情');
      expect(markup).toContain('张三·天鹅坪');
    });
  });
});
