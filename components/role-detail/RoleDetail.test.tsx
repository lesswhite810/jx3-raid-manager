import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { Account, AccountType, Raid, RaidRecord } from '../../types';
import { injectDefaultBosses } from '../../data/raidBosses';
import { RoleDetail, type RoleDetailProps } from './RoleDetail';

vi.mock('../../services/db', () => ({
  db: {
    getCurrentSeason: vi.fn().mockRejectedValue(new Error('测试环境不访问数据库')),
    addRecord: vi.fn(),
  },
}));

vi.mock('./RoleIncomeTrendChart', () => ({
  RoleIncomeTrendChart: () => <div data-testid="role-income-trend">收支趋势</div>,
}));

const ACCOUNT: Account = {
  id: 'account-1',
  accountName: '大号',
  type: AccountType.OWN,
  roles: [
    {
      id: 'role-1',
      name: '张三',
      server: '天鹅坪',
      region: '电信五区',
      sect: '唐门',
      equipmentScore: 23500,
    },
  ],
};

const RAID: Raid = injectDefaultBosses({
  name: '洛阳之战',
  version: '苍生铸世',
  seasonId: 1,
  playerCount: 25,
  difficulty: '普通',
  isActive: true,
});

const makeRecord = (overrides: Partial<RaidRecord> = {}): RaidRecord => ({
  id: 'record-1',
  accountId: 'account-1',
  roleId: 'role-1',
  raidName: '25人普通洛阳之战',
  date: Date.now(),
  goldIncome: 3000,
  hasXuanjing: false,
  source: 'manual',
  status: 'confirmed',
  ...overrides,
});

function renderRoleDetail(overrides: Partial<RoleDetailProps> = {}): string {
  const props: RoleDetailProps = {
    roleId: 'role-1',
    accountId: 'account-1',
    accounts: [ACCOUNT],
    records: [],
    baizhanRecords: [],
    trialRecords: [],
    raids: [RAID],
    equipments: [],
    gameDirectory: 'E:\\Game',
    statsPeriod: 'week',
    onStatsPeriodChange: vi.fn(),
    onBack: vi.fn(),
    onEditRecord: vi.fn(),
    onDeleteRecord: vi.fn(),
    ...overrides,
  };
  return renderToStaticMarkup(<RoleDetail {...props} />);
}

describe('RoleDetail', () => {
  it('角色已不在账号列表时显示整页空态和返回入口', () => {
    const markup = renderRoleDetail({ roleId: 'missing-role' });

    expect(markup).toContain('该角色已不在账号列表中');
    expect(markup).toContain('返回概览');
    expect(markup).not.toContain('配装方案');
  });

  it('角色没有任何记录时展示单一整页空态与前往副本管理入口', () => {
    const markup = renderRoleDetail({ onGoRaidManager: vi.fn() });

    expect(markup).toContain('「张三」');
    expect(markup).toContain('还没有任何记录');
    expect(markup).toContain('前往副本管理');
    expect(markup).not.toContain('配装方案');
    expect(markup).not.toContain('收支概览');
  });

  it('有记录时渲染角色头部、配装方案、收支概览、来源构成、副本进度与记录明细', () => {
    const markup = renderRoleDetail({
      records: [makeRecord()],
      onGoRaidManager: vi.fn(),
    });

    expect(markup).toContain('张三');
    expect(markup).toContain('天鹅坪');
    expect(markup).toContain('大号');
    expect(markup).toContain('配装方案');
    expect(markup).toContain('收支概览');
    expect(markup).toContain('总收入');
    expect(markup).toContain('总支出');
    expect(markup).toContain('净收入');
    expect(markup).toContain('来源构成');
    expect(markup).toContain('团队副本进度');
    expect(markup).toContain('记录明细');
    expect(markup).not.toContain('前往副本管理');
  });
});
