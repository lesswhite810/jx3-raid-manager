import React, { useMemo } from 'react';
import { Raid, RaidRecord } from '../../types';
import {
  getLastMonday,
  getNextMonday,
  getServerStandardTime,
  getTenPersonCycle,
} from '../../utils/cooldownManager';
import { matchesRaidInstance } from '../../utils/raidCdOverview';
import {
  CardStatus,
  getAddButtonClass,
  getCardClass,
  getViewButtonClass,
} from '../../utils/cardStatusStyles';

interface RoleRaidProgressProps {
  roleId: string;
  accountId: string;
  raids: Raid[];
  records: RaidRecord[];
  seasonId?: number;
  onOpenRecords: (raid: Raid) => void;
  onAddRecord: (raid: Raid) => void;
}

interface RaidProgressItem {
  raid: Raid;
  status: CardStatus;
  label: string;
  clearedCount: number;
  totalCount: number;
  action: 'view' | 'add';
}

const isPendingAutoRecord = (record: RaidRecord): boolean =>
  record.source === 'auto' && (record.status === 'pending' || record.status === 'scanning');

const isExcludedFromProgress = (record: RaidRecord): boolean =>
  record.source === 'auto'
  && (record.status === 'pending' || record.status === 'rejected' || record.status === 'scanning');

/**
 * 本次判定使用的记录时间窗：始终是副本自身的 CD 周期。
 *
 * 副本进度回答的是「这一轮 CD 还剩什么没打」，与收支的「本周 / 本赛季 / 全部」
 * 统计口径无关，因此不接收统计周期参数，避免切周期时进度数字跟着跳。
 *
 * 10 人本周一 07:00 与周五 07:00 各刷新一次，若统一按「本周一」起算，
 * 会把已经刷新掉的半周记录仍算作已清。
 */
const getCdWindowMs = (raid: Raid, now: Date): { start: number; end: number } => {
  const cycle = raid.playerCount === 10
    ? getTenPersonCycle(now)
    : { start: getLastMonday(now), end: getNextMonday(now) };
  return { start: cycle.start.getTime(), end: cycle.end.getTime() };
};

/** 按 bossId / bossIds 收集本副本已清的首领（只认属于该副本的首领 ID） */
const collectClearedBossIds = (raid: Raid, records: RaidRecord[]): Set<string> => {
  const cleared = new Set<string>();
  const bosses = Array.isArray(raid.bosses) ? raid.bosses : [];
  if (bosses.length === 0) return cleared;
  const knownIds = new Set(bosses.map(boss => boss.id));
  records.forEach(record => {
    const bossIds = Array.isArray(record.bossIds) && record.bossIds.length > 0
      ? record.bossIds
      : record.bossId
        ? [record.bossId]
        : [];
    bossIds.forEach(bossId => {
      if (knownIds.has(bossId)) cleared.add(bossId);
    });
  });
  return cleared;
};

export const RoleRaidProgress: React.FC<RoleRaidProgressProps> = ({
  roleId,
  raids,
  records,
  seasonId,
  onOpenRecords,
  onAddRecord,
}) => {
  const items = useMemo<RaidProgressItem[]>(() => {
    const safeRaids = Array.isArray(raids) ? raids : [];
    const safeRecords = Array.isArray(records) ? records : [];
    const activeRaids = safeRaids.filter(raid => raid.isActive);
    const seasonRaids = seasonId == null
      ? activeRaids
      : activeRaids.filter(raid => raid.seasonId === seasonId);
    const displayRaids = seasonRaids.length > 0 ? seasonRaids : activeRaids;

    const now = getServerStandardTime();
    return displayRaids.map(raid => {
      const bosses = Array.isArray(raid.bosses) ? raid.bosses : [];
      const totalCount = bosses.length;
      const window = getCdWindowMs(raid, now);
      // 记录必须同时满足：属于该角色、属于该副本难度、落在本轮 CD 内。
      // 少了副本这一层，别的副本的 bossIds 会把本副本的进度算成「部分清」。
      const raidRecords = safeRecords.filter(record => {
        if (record.roleId && record.roleId !== roleId) return false;
        if (!matchesRaidInstance(record, raid)) return false;
        const recordTime = new Date(record.date).getTime();
        return Number.isFinite(recordTime) && recordTime >= window.start && recordTime < window.end;
      });

      if (raidRecords.some(isPendingAutoRecord)) {
        return {
          raid,
          status: 'pending' as CardStatus,
          label: '待确认',
          clearedCount: 0,
          totalCount,
          action: 'view' as const,
        };
      }

      const countRecords = raidRecords.filter(record => !isExcludedFromProgress(record));

      if (totalCount === 0) {
        const cleared = countRecords.length > 0;
        return {
          raid,
          status: (cleared ? 'complete' : 'none') as CardStatus,
          label: cleared ? '已清' : '未清',
          clearedCount: cleared ? 1 : 0,
          totalCount: 1,
          action: (cleared ? 'view' : 'add') as 'view' | 'add',
        };
      }

      const clearedCount = collectClearedBossIds(raid, countRecords).size;
      if (clearedCount === 0) {
        return {
          raid,
          status: 'none' as CardStatus,
          label: '未清',
          clearedCount: 0,
          totalCount,
          action: 'add' as const,
        };
      }
      if (clearedCount >= totalCount) {
        return {
          raid,
          status: 'complete' as CardStatus,
          label: '已清',
          clearedCount,
          totalCount,
          action: 'view' as const,
        };
      }
      return {
        raid,
        status: 'partial' as CardStatus,
        label: `部分清 ${clearedCount}/${totalCount}`,
        clearedCount,
        totalCount,
        action: 'add' as const,
      };
    });
  }, [raids, records, seasonId, roleId]);

  return (
    <section className="bg-surface rounded-card border border-base p-4 h-full">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm font-bold text-main">团队副本进度</h3>
        <span className="text-xs text-muted">统计范围：当前 CD</span>
      </div>
      {items.length === 0 ? (
        <p className="mt-3 text-sm text-muted">尚未配置副本，请先在副本管理中添加</p>
      ) : (
        <div className="mt-3 grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-3 gap-2">
          {items.map(item => {
            const actionHint = item.action === 'add' ? '添加记录' : '查看记录';
            return (
              <button
                key={`${item.raid.playerCount}-${item.raid.difficulty}-${item.raid.name}`}
                type="button"
                aria-label={`${item.raid.name}，${item.label}，点击${actionHint}`}
                onClick={() => {
                  if (item.action === 'add') onAddRecord(item.raid);
                  else onOpenRecords(item.raid);
                }}
                className={`rounded-card border-2 p-3 text-left transition-all flex flex-col gap-2 ${getCardClass(item.status)}`}
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="min-w-0">
                    <div className="text-sm font-medium text-main break-words">{item.raid.name}</div>
                    <div className="text-xs text-muted mt-0.5">
                      {item.raid.playerCount}人 · {item.raid.difficulty}
                    </div>
                  </div>
                  <span
                    className={`flex-shrink-0 text-xs font-medium px-2 py-0.5 rounded-tag border ${
                      item.status === 'none'
                        ? 'text-ds-success-strong border-ds-success-soft bg-ds-success-soft'
                        : item.status === 'partial'
                          ? 'text-ds-info-strong border-ds-info-soft bg-ds-info-soft'
                          : item.status === 'pending'
                            ? 'text-ds-warning-strong border-ds-warning-soft bg-ds-warning-soft'
                            : 'text-muted border-base bg-base/40'
                    }`}
                  >
                    {item.label}
                  </span>
                </div>
                <span
                  className={`self-start inline-flex items-center justify-center rounded-tag px-2.5 py-1 text-xs font-medium transition-all ${
                    item.action === 'add' ? getAddButtonClass(item.status) : getViewButtonClass(item.status)
                  }`}
                >
                  {actionHint}
                </span>
              </button>
            );
          })}
        </div>
      )}
    </section>
  );
};

export default RoleRaidProgress;
