import React, { useMemo } from 'react';
import { BossRecord, Raid, RaidRecord } from '../../types';
import { calculateBossCooldowns } from '../../utils/bossCooldownManager';
import {
  calculateCooldown,
  getLastMonday,
  getNextMonday,
  getServerStandardTime,
  getTenPersonCycle,
} from '../../utils/cooldownManager';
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

const getCycleWindow = (raid: Raid, now: Date): { start: Date; end: Date } => {
  if (raid.playerCount === 10) return getTenPersonCycle(now);
  return { start: getLastMonday(now), end: getNextMonday(now) };
};

const toBossRecords = (records: RaidRecord[], roleId: string): BossRecord[] => {
  const expanded: BossRecord[] = [];
  records.forEach(record => {
    const bossIds = Array.isArray(record.bossIds) && record.bossIds.length > 0
      ? record.bossIds
      : record.bossId
        ? [record.bossId]
        : [];
    if (bossIds.length === 0) {
      expanded.push({
        id: `${record.id}-no-boss`,
        raidRecordId: record.id,
        bossId: '',
        bossName: '',
        date: record.date,
        roleId: record.roleId || roleId,
        accountId: record.accountId,
        bossIds: [],
        bossNames: [],
        status: record.status,
      });
      return;
    }
    bossIds.forEach((bossId, index) => {
      expanded.push({
        id: `${record.id}-${bossId}-${index}`,
        raidRecordId: record.id,
        bossId,
        bossName: record.bossName ?? '',
        date: record.date,
        roleId: record.roleId || roleId,
        accountId: record.accountId,
        bossIds: record.bossIds,
        bossNames: record.bossNames,
        status: record.status,
      });
    });
  });
  return expanded;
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
      // 入参 records 已由父级按角色过滤（含旧数据缺 roleId 时的回退匹配）
      const roleRecords = safeRecords.filter(record => !record.roleId || record.roleId === roleId);
      const countRecords = roleRecords.filter(record => !isExcludedFromProgress(record));
      const window = getCycleWindow(raid, now);
      const hasPending = roleRecords.some(record => {
        if (!isPendingAutoRecord(record)) return false;
        const recordTime = new Date(record.date).getTime();
        return Number.isFinite(recordTime) && recordTime >= window.start.getTime() && recordTime < window.end.getTime();
      });

      if (hasPending) {
        return {
          raid,
          status: 'pending' as CardStatus,
          label: '待确认',
          clearedCount: 0,
          totalCount: Array.isArray(raid.bosses) ? raid.bosses.length : 0,
          action: 'view' as const,
        };
      }

      const cooldown = calculateCooldown(raid, countRecords, now);
      if (!cooldown.hasRecordInCurrentCycle) {
        return {
          raid,
          status: 'none' as CardStatus,
          label: '未清',
          clearedCount: 0,
          totalCount: Array.isArray(raid.bosses) ? raid.bosses.length : 0,
          action: 'add' as const,
        };
      }

      const bosses = Array.isArray(raid.bosses) ? raid.bosses : [];
      if (bosses.length > 0) {
        const bossCooldowns = calculateBossCooldowns(raid, toBossRecords(countRecords, roleId), roleId, now);
        const clearedCount = bossCooldowns.filter(info => info.hasRecord).length;
        const totalCount = bossCooldowns.length;
        if (totalCount > 0 && clearedCount === totalCount) {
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
      }

      return {
        raid,
        status: 'complete' as CardStatus,
        label: '已清',
        clearedCount: 1,
        totalCount: 1,
        action: 'view' as const,
      };
    });
  }, [raids, records, seasonId, roleId]);

  return (
    <section className="bg-surface rounded-card border border-base p-4 h-full">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm font-bold text-main">团队副本进度</h3>
        <span className="text-xs text-muted">当前 CD 周期</span>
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
