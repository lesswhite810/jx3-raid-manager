/**
 * RaidDetail 角色卡片凭证区渲染测试
 *
 * 玩家进副本详情页最常做的事就是复制账号密码去上号，所以这里断言
 * 角色卡片上确实带着账号、备注与密码（密码只出掩码）的展示与复制入口。
 */

import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { Account, AccountType, Raid } from '../types';
import { injectDefaultBosses } from '../data/raidBosses';
import { RaidDetail } from './RaidDetail';
import { MingyiProgressCoverage } from '../services/mingyiProgress';

const RAID: Raid = injectDefaultBosses({
  name: '洛阳之战',
  version: '苍生铸世',
  seasonId: 1,
  playerCount: 25,
  difficulty: '普通',
  isActive: true,
});

const OWN_ACCOUNT: Account = {
  id: 'account-1',
  accountName: 'werhua520',
  password: 'secret123',
  type: AccountType.OWN,
  roles: [{ id: 'role-1', name: '张三', server: '天鹅坪', region: '电信五区' }],
};

const CLIENT_ACCOUNT: Account = {
  id: 'account-2',
  accountName: 'daqinghao',
  password: 'clientpw',
  type: AccountType.CLIENT,
  notes: '周三晚才能上',
  roles: [{ id: 'role-2', name: '李四', server: '天鹅坪', region: '电信五区' }],
};

const renderDetail = (accounts: Account[], mingyiProgressCoverage?: MingyiProgressCoverage[]) =>
  renderToStaticMarkup(
    <RaidDetail
      raid={RAID}
      accounts={accounts}
      records={[]}
      onBack={() => {}}
      mingyiProgressCoverage={mingyiProgressCoverage}
    />,
  );

describe('RaidDetail - 角色卡片账号与密码', () => {
  it('角色卡片展示账号与密码复制入口，密码只出掩码', () => {
    const markup = renderDetail([OWN_ACCOUNT]);

    expect(markup).toContain('账号');
    expect(markup).toContain('werhua520');
    expect(markup).toContain('复制账号');
    expect(markup).toContain('密码');
    expect(markup).toContain('复制密码');
    // 密码只出掩码，不明文渲染
    expect(markup).not.toContain('secret123');
  });

  it('代清账号的备注一并展示在角色卡片上', () => {
    const markup = renderDetail([CLIENT_ACCOUNT]);

    expect(markup).toContain('daqinghao');
    expect(markup).toContain('备注');
    expect(markup).toContain('周三晚才能上');
  });

  it('账号没有密码时提示未配置密码', () => {
    const markup = renderDetail([{ ...OWN_ACCOUNT, password: undefined }]);

    expect(markup).toContain('未配置密码');
    expect(markup).not.toContain('复制密码');
  });
});

/** 从渲染结果里取出「未清 / 部分清 / 完全清」等四态统计的数字 */
const statCount = (markup: string, label: string): number | null => {
  const matched = markup.match(new RegExp(`>(\\d+)</span><span class="text-muted text-xs">${label}</span>`));
  return matched ? Number(matched[1]) : null;
};

const makeCoverage = (
  confirmedBossNames: string[],
  window: { windowStart: number; windowEnd: number },
): MingyiProgressCoverage => ({
  roleId: 'role-1',
  roleName: '张三',
  accountId: 'account-1',
  canonicalRaidKey: 'luoyangzhizhan_25_normal',
  raidFullName: '25人普通洛阳之战',
  playerCount: 25,
  windowStart: window.windowStart,
  windowEnd: window.windowEnd,
  confirmedBossNames,
});

const NOW_MS = Date.now();
const ACTIVE_WINDOW = { windowStart: NOW_MS - 3600_000, windowEnd: NOW_MS + 3600_000 };
const EXPIRED_WINDOW = { windowStart: NOW_MS - 7200_000, windowEnd: NOW_MS - 3600_000 };

/**
 * 跨机 CD：本机一条记录都没有，只有茗伊进度。
 * 详情页必须和 CD 概览给出同一个结论，否则用户会在详情页看到「未清」而重复进本。
 */
describe('RaidDetail - 茗伊进度并入 CD 判定', () => {
  const ALL_BOSSES = ['突利和顺', '田承嗣', '伊曼·寂夜', '阿史那承庆', '史朝义'];

  it('本机无记录、茗伊显示全部打完时判为完全清', () => {
    const markup = renderDetail([OWN_ACCOUNT], [makeCoverage(ALL_BOSSES, ACTIVE_WINDOW)]);

    expect(statCount(markup, '完全清')).toBe(1);
    expect(statCount(markup, '未清')).toBe(0);
  });

  it('茗伊只显示部分首领时判为部分清', () => {
    const markup = renderDetail([OWN_ACCOUNT], [makeCoverage(ALL_BOSSES.slice(0, 2), ACTIVE_WINDOW)]);

    expect(statCount(markup, '部分清')).toBe(1);
    expect(statCount(markup, '完全清')).toBe(0);
  });

  it('过期周期的进度不再计入，仍显示未清', () => {
    const markup = renderDetail([OWN_ACCOUNT], [makeCoverage(ALL_BOSSES, EXPIRED_WINDOW)]);

    expect(statCount(markup, '未清')).toBe(1);
    expect(statCount(markup, '完全清')).toBe(0);
  });

  it('没有进度数据时行为与改动前一致', () => {
    const markup = renderDetail([OWN_ACCOUNT]);

    expect(statCount(markup, '未清')).toBe(1);
  });
});
