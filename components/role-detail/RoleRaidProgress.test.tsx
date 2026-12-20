/**
 * RoleRaidProgress 单元测试
 *
 * 这一块曾经有三个问题，用例专门锁住：
 * 1. 记录没有按「本副本」过滤，别的副本打掉的 BOSS 会被算进来，偶发显示「部分清 0/2」；
 * 2. 进度跟着收支的统计周期变，切到「本赛季 / 全部」时进度数字会跳；
 * 3. 10 人本按整周算，周五已刷新的半周记录仍被当成已清。
 *
 * 现在进度固定按副本自身的 CD 判定，与上方统计周期无关。
 */

import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Raid, RaidRecord } from '../../types';
import { injectDefaultBosses } from '../../data/raidBosses';
import { RoleRaidProgress } from './RoleRaidProgress';

/** 2026-11-09 是周一，21:00 仍在当周窗口内（周界为周一 07:00） */
const NOW = new Date(2026, 10, 9, 21, 0);
const THIS_WEEK = new Date(2026, 10, 9, 10, 0).getTime();
const LAST_WEEK = new Date(2026, 10, 2, 10, 0).getTime();
const LAST_FRIDAY = new Date(2026, 10, 6, 10, 0).getTime();

const ROLE_ID = 'role-1';

function makeRaid(playerCount: 10 | 25 = 25): Raid {
  return injectDefaultBosses({
    name: '洛阳之战',
    version: '苍生铸世',
    seasonId: 1,
    playerCount,
    difficulty: '普通',
    isActive: true,
  });
}

const RAID = makeRaid(25);
const BOSS_IDS = (RAID.bosses ?? []).map(boss => boss.id);

function raidNameOf(raid: Raid): string {
  return `${raid.playerCount}人${raid.difficulty}${raid.name}`;
}

function makeRecord(raid: Raid, overrides: Partial<RaidRecord> = {}): RaidRecord {
  return {
    id: `record-${overrides.date ?? THIS_WEEK}`,
    roleId: ROLE_ID,
    accountId: 'account-1',
    raidName: raidNameOf(raid),
    date: THIS_WEEK,
    goldIncome: 0,
    hasXuanjing: false,
    source: 'manual',
    status: 'confirmed',
    ...overrides,
  };
}

interface RenderOptions {
  records?: RaidRecord[];
  raids?: Raid[];
}

function renderProgress(options: RenderOptions = {}): string {
  const { records = [], raids = [RAID] } = options;
  return renderToStaticMarkup(
    <RoleRaidProgress
      roleId={ROLE_ID}
      accountId="account-1"
      raids={raids}
      records={records}
      seasonId={1}
      onOpenRecords={() => undefined}
      onAddRecord={() => undefined}
    />
  );
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(NOW);
});

afterEach(() => {
  vi.useRealTimers();
});

describe('RoleRaidProgress - 状态判定', () => {
  it('没有记录时显示未清', () => {
    expect(renderProgress()).toContain('未清');
  });

  it('打完全部 BOSS 显示已清', () => {
    const markup = renderProgress({ records: [makeRecord(RAID, { bossIds: BOSS_IDS })] });
    expect(markup).toContain('已清');
    expect(markup).not.toContain('部分清');
  });

  it('只打部分 BOSS 显示部分清并带进度数字', () => {
    const markup = renderProgress({
      records: [makeRecord(RAID, { bossIds: BOSS_IDS.slice(0, 2) })],
    });
    expect(markup).toContain(`部分清 2/${BOSS_IDS.length}`);
  });

  it('记录来自别的副本时本副本仍是未清，不会出现「部分清 0/N」', () => {
    // 别的副本（同名但不同难度）打掉了同样的 BOSS ID，不能算进本副本
    const otherRaid = makeRaid(25);
    const otherInstance: Raid = { ...otherRaid, difficulty: '英雄' };
    const markup = renderProgress({
      records: [
        makeRecord(otherInstance, { bossIds: BOSS_IDS.slice(0, 2) }),
        makeRecord(RAID, { raidName: '25人普通阆风悬城', bossIds: BOSS_IDS.slice(0, 2) }),
      ],
    });
    expect(markup).toContain('未清');
    expect(markup).not.toContain('部分清');
  });

  it('待确认记录优先于任何进度结论，且不当作已清', () => {
    const markup = renderProgress({
      records: [
        makeRecord(RAID, {
          source: 'auto',
          status: 'pending',
          bossIds: BOSS_IDS,
        }),
      ],
    });
    expect(markup).toContain('待确认');
    expect(markup).not.toContain('已清');
  });

  it('已拒绝的扫描记录不参与进度', () => {
    const markup = renderProgress({
      records: [makeRecord(RAID, { source: 'auto', status: 'rejected', bossIds: BOSS_IDS })],
    });
    expect(markup).toContain('未清');
  });
});

describe('RoleRaidProgress - 固定按当前 CD 判定', () => {
  it('副标题固定为「当前 CD」，不再暴露统计周期文案', () => {
    const markup = renderProgress();
    expect(markup).toContain('统计范围：当前 CD');
    expect(markup).not.toContain('本赛季');
    expect(markup).not.toContain('统计范围：全部');
  });

  it('上周的清完记录不算本轮 CD 已清', () => {
    const markup = renderProgress({
      records: [makeRecord(RAID, { date: LAST_WEEK, bossIds: BOSS_IDS })],
    });
    expect(markup).toContain('未清');
  });

  it('本周内的清完记录算已清', () => {
    const markup = renderProgress({
      records: [makeRecord(RAID, { date: THIS_WEEK, bossIds: BOSS_IDS })],
    });
    expect(markup).toContain('已清');
  });

  it('10 人本按半周 CD 判定，周五之前的记录在周一已刷新', () => {
    const tenPerson = makeRaid(10);
    const tenBossIds = (tenPerson.bosses ?? []).map(boss => boss.id);
    const markup = renderProgress({
      raids: [tenPerson],
      records: [makeRecord(tenPerson, { date: LAST_FRIDAY, bossIds: tenBossIds })],
    });
    expect(markup).toContain('未清');
  });
});
