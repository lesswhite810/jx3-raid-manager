import React, { useEffect, useMemo, useState } from 'react';
import { ChevronDown, ChevronUp, Loader2, Pencil, Trash2, TrendingDown, TrendingUp } from 'lucide-react';
import { BaizhanRecord, RaidRecord, TrialPlaceRecord } from '../../types';
import { MoneyBar } from '../MoneyBar';
import { SPECIAL_DROP_DEFINITIONS } from '../../utils/rareDropUtils';
import { getTrialRecordFlipSamples } from '../../utils/trialRecordUtils';
import { toRecordTimestamp, type RoleSourceKey } from '../../utils/roleDetailUtils';

export type RoleRecordFlowFilter = 'all' | 'income' | 'expense';
export type RoleRecordKindFilter = 'all' | RoleSourceKey;

interface RoleRecordListProps {
  records: RaidRecord[];
  baizhanRecords: BaizhanRecord[];
  trialRecords: TrialPlaceRecord[];
  flowFilter: RoleRecordFlowFilter;
  kindFilter: RoleRecordKindFilter;
  onFlowFilterChange: (filter: RoleRecordFlowFilter) => void;
  onKindFilterChange: (filter: RoleRecordKindFilter) => void;
  refreshing?: boolean;
  onEditRecord: (record: RaidRecord) => void;
  onEditBaizhanRecord?: (record: BaizhanRecord) => void;
  onDeleteRecord: (recordId: string, isBaizhan?: boolean, isTrial?: boolean) => Promise<void> | void;
}

type ListItem =
  | {
      key: string;
      kind: 'raid';
      timestamp: number | null;
      date: string | number;
      income: number;
      expense: number;
      record: RaidRecord;
    }
  | {
      key: string;
      kind: 'baizhan';
      timestamp: number | null;
      date: string | number;
      income: number;
      expense: number;
      record: BaizhanRecord;
    }
  | {
      key: string;
      kind: 'trial';
      timestamp: number | null;
      date: string | number;
      income: number;
      expense: number;
      record: TrialPlaceRecord;
    };

const PAGE_SIZE = 20;

const toAmount = (value: unknown): number => {
  if (typeof value === 'number' && Number.isFinite(value)) return value;
  if (typeof value === 'string' && value.trim() !== '') {
    const parsed = Number(value);
    return Number.isFinite(parsed) ? parsed : 0;
  }
  return 0;
};

const formatDate = (date: string | number): string => {
  const timestamp = toRecordTimestamp(date);
  if (timestamp === null) return '日期未知';
  const parsed = new Date(timestamp);
  const month = String(parsed.getMonth() + 1).padStart(2, '0');
  const day = String(parsed.getDate()).padStart(2, '0');
  return `${parsed.getFullYear()}-${month}-${day}`;
};

const FLOW_LABELS: Record<RoleRecordFlowFilter, string> = {
  all: '全部',
  income: '收入',
  expense: '支出',
};

const KIND_LABELS: Record<RoleRecordKindFilter, string> = {
  all: '全部来源',
  raid: '团队副本',
  baizhan: '百战',
  trial: '试炼',
};

const RaidStatusTag: React.FC<{ record: RaidRecord }> = ({ record }) => {
  const isAutoPending = record.source === 'auto' && (record.status === 'pending' || record.status === 'scanning');
  const isRejected = record.source === 'auto' && record.status === 'rejected';
  if (isAutoPending) {
    return (
      <span className="inline-flex items-center rounded-tag border border-ds-warning-soft bg-ds-warning-soft px-1.5 py-0.5 text-[11px] text-ds-warning-strong">
        待确认
      </span>
    );
  }
  if (isRejected) {
    return (
      <span className="inline-flex items-center rounded-tag border border-base bg-base/50 px-1.5 py-0.5 text-[11px] text-muted">
        已拒绝
      </span>
    );
  }
  return (
    <span className="inline-flex items-center rounded-tag border border-ds-success-soft bg-ds-success-soft px-1.5 py-0.5 text-[11px] text-ds-success-strong">
      已确认
    </span>
  );
};

const AmountCell: React.FC<{ income: number; expense: number }> = ({ income, expense }) => (
  <div className="flex flex-col items-end gap-1 flex-shrink-0">
    {income !== 0 && (
      <span className="inline-flex items-center gap-1.5 text-xs font-medium text-ds-success-strong whitespace-nowrap">
        <TrendingUp className="w-3.5 h-3.5 text-ds-success" />
        收入
        <MoneyBar amount={income} iconSize={13} className="font-mono tabular-nums" />
      </span>
    )}
    {expense !== 0 && (
      <span className="inline-flex items-center gap-1.5 text-xs font-medium text-ds-warning-strong whitespace-nowrap">
        <TrendingDown className="w-3.5 h-3.5 text-ds-warning" />
        支出
        <MoneyBar amount={expense} iconSize={13} className="font-mono tabular-nums" />
      </span>
    )}
    {income === 0 && expense === 0 && (
      <span className="text-xs text-muted whitespace-nowrap">无收支</span>
    )}
  </div>
);

export const RoleRecordList: React.FC<RoleRecordListProps> = ({
  records,
  baizhanRecords,
  trialRecords,
  flowFilter,
  kindFilter,
  onFlowFilterChange,
  onKindFilterChange,
  refreshing = false,
  onEditRecord,
  onEditBaizhanRecord,
  onDeleteRecord,
}) => {
  const [expandedKey, setExpandedKey] = useState<string | null>(null);
  const [confirmKey, setConfirmKey] = useState<string | null>(null);
  const [deletingKey, setDeletingKey] = useState<string | null>(null);
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);

  useEffect(() => {
    setVisibleCount(PAGE_SIZE);
    setExpandedKey(null);
    setConfirmKey(null);
  }, [flowFilter, kindFilter]);

  const allItems = useMemo<ListItem[]>(() => {
    const items: ListItem[] = [];
    if (Array.isArray(records)) {
      records.forEach(record => {
        items.push({
          key: `raid-${record.id}`,
          kind: 'raid',
          timestamp: toRecordTimestamp(record.date),
          date: record.date,
          income: toAmount(record.goldIncome),
          expense: toAmount(record.goldExpense),
          record,
        });
      });
    }
    if (Array.isArray(baizhanRecords)) {
      baizhanRecords.forEach(record => {
        items.push({
          key: `baizhan-${record.id}`,
          kind: 'baizhan',
          timestamp: toRecordTimestamp(record.date),
          date: record.date,
          income: toAmount(record.goldIncome),
          expense: toAmount(record.goldExpense),
          record,
        });
      });
    }
    if (Array.isArray(trialRecords)) {
      trialRecords.forEach(record => {
        items.push({
          key: `trial-${record.id}`,
          kind: 'trial',
          timestamp: toRecordTimestamp(record.date),
          date: record.date,
          income: 0,
          expense: 0,
          record,
        });
      });
    }
    return items.sort((a, b) => {
      if (a.timestamp === null && b.timestamp === null) return 0;
      if (a.timestamp === null) return 1;
      if (b.timestamp === null) return -1;
      return b.timestamp - a.timestamp;
    });
  }, [records, baizhanRecords, trialRecords]);

  const filteredItems = useMemo(() => {
    return allItems.filter(item => {
      if (kindFilter !== 'all' && item.kind !== kindFilter) return false;
      if (flowFilter === 'income') {
        return item.kind !== 'trial' && item.income > 0;
      }
      if (flowFilter === 'expense') {
        return item.kind !== 'trial' && item.expense > 0;
      }
      return true;
    });
  }, [allItems, kindFilter, flowFilter]);

  const visibleItems = filteredItems.slice(0, visibleCount);
  const safeVisibleCount = Number.isFinite(visibleCount) && visibleCount > 0 ? visibleCount : PAGE_SIZE;
  const remainingCount = Math.max(0, filteredItems.length - safeVisibleCount);

  const toggleExpanded = (key: string): void => {
    setExpandedKey(prev => (prev === key ? null : key));
    setConfirmKey(null);
  };

  const handleDelete = async (item: ListItem): Promise<void> => {
    setDeletingKey(item.key);
    try {
      await onDeleteRecord(item.record.id, item.kind === 'baizhan', item.kind === 'trial');
      setConfirmKey(null);
      setExpandedKey(null);
    } catch (error) {
      console.error('删除角色记录失败:', error);
    } finally {
      setDeletingKey(null);
    }
  };

  const renderDetail = (item: ListItem): React.ReactNode => {
    if (item.kind === 'raid') {
      const record = item.record;
      const bosses = Array.isArray(record.bossNames) && record.bossNames.length > 0
        ? record.bossNames.filter(Boolean).join('、')
        : record.bossName || '';
      const drops = Array.isArray(record.drops) ? record.drops.filter(Boolean) : [];
      return (
        <>
          <div>
            <span className="text-muted">BOSS：</span>
            <span className="text-main break-words">{bosses || '无'}</span>
          </div>
          <div>
            <span className="text-muted">掉落物：</span>
            <span className="text-main break-words">{drops.length > 0 ? drops.join('、') : '无'}</span>
          </div>
          <div>
            <span className="text-muted">备注：</span>
            <span className="text-main break-words">{record.notes?.trim() || '无'}</span>
          </div>
        </>
      );
    }
    if (item.kind === 'baizhan') {
      const record = item.record;
      return (
        <div>
          <span className="text-muted">备注：</span>
          <span className="text-main break-words">{record.notes?.trim() || '无'}</span>
        </div>
      );
    }
    const record = item.record;
    const bosses = Array.isArray(record.bosses) ? record.bosses.filter(Boolean) : [];
    const drawCount = getTrialRecordFlipSamples(record).length;
    return (
      <>
        <div>
          <span className="text-muted">三关 Boss：</span>
          <span className="text-main break-words">{bosses.length > 0 ? bosses.join(' / ') : '无'}</span>
        </div>
        <div>
          <span className="text-muted">翻牌：</span>
          <span className="text-main">{drawCount} 次</span>
        </div>
        <div>
          <span className="text-muted">备注：</span>
          <span className="text-main break-words">{record.notes?.trim() || '无'}</span>
        </div>
      </>
    );
  };

  const renderTitle = (item: ListItem): React.ReactNode => {
    if (item.kind === 'raid') {
      return (
        <>
          <span className="text-sm font-medium text-main break-words">{item.record.raidName}</span>
          <RaidStatusTag record={item.record} />
        </>
      );
    }
    if (item.kind === 'baizhan') {
      return (
        <>
          <span className="text-sm font-medium text-main break-words">百战异闻录</span>
          <span className="inline-flex items-center rounded-tag border border-ds-success-soft bg-ds-success-soft px-1.5 py-0.5 text-[11px] text-ds-success-strong">
            已确认
          </span>
        </>
      );
    }
    const record = item.record;
    const isPending = record.status === 'pending';
    const layerText = Number.isFinite(record.layer) && record.layer > 0
      ? `第 ${record.layer} 层`
      : '层数待补录';
    return (
      <>
        <span className="text-sm font-medium text-main break-words">试炼之地 · {layerText}</span>
        {isPending ? (
          <span className="inline-flex items-center rounded-tag border border-ds-warning-soft bg-ds-warning-soft px-1.5 py-0.5 text-[11px] text-ds-warning-strong">
            待确认
          </span>
        ) : (
          <span className="inline-flex items-center rounded-tag border border-ds-success-soft bg-ds-success-soft px-1.5 py-0.5 text-[11px] text-ds-success-strong">
            已确认
          </span>
        )}
      </>
    );
  };

  const renderRareTags = (record: RaidRecord): React.ReactNode => {
    const rareLabels = SPECIAL_DROP_DEFINITIONS
      .filter(definition => record[definition.field] === true)
      .map(definition => definition.label);
    if (rareLabels.length === 0) return null;
    return rareLabels.map(label => (
      <span
        key={label}
        className="inline-flex items-center rounded-tag border border-ds-success-soft bg-ds-success-soft px-1.5 py-0.5 text-[11px] text-ds-success-strong"
      >
        {label}
      </span>
    ));
  };

  return (
    <section id="role-detail-records" className="bg-surface rounded-card border border-base p-4">
      <div className="flex flex-col gap-3">
        <div className="flex items-center justify-between gap-2 flex-wrap">
          <div className="flex items-center gap-2">
            <h3 className="text-sm font-bold text-main">记录明细</h3>
            {refreshing && <Loader2 className="w-3 h-3 animate-spin text-muted" aria-label="正在更新记录" />}
            <span className="text-xs text-muted">共 {filteredItems.length} 条</span>
          </div>
          <div className="flex flex-wrap items-center gap-2" role="group" aria-label="按收支类型筛选">
            {(['all', 'income', 'expense'] as RoleRecordFlowFilter[]).map(filter => {
              const active = flowFilter === filter;
              return (
                <button
                  key={filter}
                  type="button"
                  aria-pressed={active}
                  onClick={() => onFlowFilterChange(filter)}
                  className={`px-2.5 py-1 text-xs rounded-tag border transition-colors ${
                    active
                      ? 'border-ds-success-soft bg-ds-success-soft text-ds-success-strong font-medium'
                      : 'border-base bg-surface text-muted hover:bg-base/60'
                  }`}
                >
                  {FLOW_LABELS[filter]}
                </button>
              );
            })}
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2" role="group" aria-label="按来源筛选">
          {(['all', 'raid', 'baizhan', 'trial'] as RoleRecordKindFilter[]).map(filter => {
            const active = kindFilter === filter;
            return (
              <button
                key={filter}
                type="button"
                aria-pressed={active}
                onClick={() => onKindFilterChange(filter)}
                className={`px-2.5 py-1 text-xs rounded-tag border transition-colors ${
                  active
                    ? 'border-ds-success-soft bg-ds-success-soft text-ds-success-strong font-medium'
                    : 'border-base bg-surface text-muted hover:bg-base/60'
                }`}
              >
                {KIND_LABELS[filter]}
              </button>
            );
          })}
        </div>

        {visibleItems.length === 0 ? (
          <div className="py-10 text-center text-sm text-muted">当前筛选条件下没有记录</div>
        ) : (
          <div className="divide-y divide-base">
            {visibleItems.map(item => {
              const expanded = expandedKey === item.key;
              const regionId = `role-record-detail-${item.key}`;
              const isDeleting = deletingKey === item.key;
              const canEdit = item.kind === 'raid' || (item.kind === 'baizhan' && Boolean(onEditBaizhanRecord));
              return (
                <div key={item.key} className="py-3 first:pt-1 last:pb-0">
                  <div className="flex flex-col sm:flex-row sm:items-center sm:justify-between gap-2">
                    <button
                      type="button"
                      onClick={() => toggleExpanded(item.key)}
                      aria-expanded={expanded}
                      aria-controls={regionId}
                      className="flex-1 min-w-0 text-left rounded-card"
                    >
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-xs text-muted font-mono whitespace-nowrap">{formatDate(item.date)}</span>
                        {renderTitle(item)}
                        {item.kind === 'raid' && renderRareTags(item.record)}
                      </div>
                    </button>
                    <div className="flex items-center justify-between sm:justify-end gap-3 flex-shrink-0">
                      <AmountCell income={item.income} expense={item.expense} />
                      <div className="flex items-center gap-1">
                        {canEdit && (
                          <button
                            type="button"
                            aria-label="编辑记录"
                            title="编辑记录"
                            onClick={() => {
                              if (item.kind === 'raid') onEditRecord(item.record);
                              else if (item.kind === 'baizhan') onEditBaizhanRecord?.(item.record);
                            }}
                            className="inline-flex items-center gap-1 rounded-card px-2 py-1 text-xs text-muted hover:bg-base hover:text-main transition-colors"
                          >
                            <Pencil className="w-3.5 h-3.5" />
                            编辑
                          </button>
                        )}
                        <button
                          type="button"
                          aria-label="删除记录"
                          title="删除记录"
                          onClick={() => {
                            setConfirmKey(item.key);
                            setExpandedKey(item.key);
                          }}
                          className="inline-flex items-center gap-1 rounded-card px-2 py-1 text-xs text-red-600 hover:bg-red-50 transition-colors"
                        >
                          <Trash2 className="w-3.5 h-3.5" />
                          删除
                        </button>
                        <button
                          type="button"
                          aria-label={expanded ? '收起记录详情' : '展开记录详情'}
                          aria-expanded={expanded}
                          aria-controls={regionId}
                          onClick={() => toggleExpanded(item.key)}
                          className="rounded-card p-1 text-muted hover:bg-base transition-colors"
                        >
                          {expanded ? <ChevronUp className="w-4 h-4" /> : <ChevronDown className="w-4 h-4" />}
                        </button>
                      </div>
                    </div>
                  </div>

                  {expanded && (
                    <div
                      id={regionId}
                      role="region"
                      aria-label="记录详情"
                      className="mt-2 rounded-card border border-base bg-base/30 p-3 text-xs flex flex-col gap-1.5"
                    >
                      {renderDetail(item)}
                      {canEdit && (
                        <div className="mt-1.5 flex flex-wrap items-center gap-2">
                          {item.kind === 'raid' && (
                            <button
                              type="button"
                              onClick={() => onEditRecord(item.record)}
                              className="inline-flex items-center gap-1 rounded-card border border-base bg-surface px-2.5 py-1 text-xs text-main hover:bg-base/60 transition-colors"
                            >
                              <Pencil className="w-3.5 h-3.5" />
                              编辑记录
                            </button>
                          )}
                          {item.kind === 'baizhan' && onEditBaizhanRecord && (
                            <button
                              type="button"
                              onClick={() => onEditBaizhanRecord(item.record)}
                              className="inline-flex items-center gap-1 rounded-card border border-base bg-surface px-2.5 py-1 text-xs text-main hover:bg-base/60 transition-colors"
                            >
                              <Pencil className="w-3.5 h-3.5" />
                              编辑记录
                            </button>
                          )}
                        </div>
                      )}
                      {confirmKey === item.key && (
                        <div className="mt-1.5 rounded-card border border-ds-warning-soft bg-ds-warning-soft/60 p-2.5">
                          <p className="text-xs text-main">删除后无法恢复，确定要删除这条记录吗？</p>
                          <div className="mt-2 flex items-center gap-2">
                            <button
                              type="button"
                              disabled={isDeleting}
                              onClick={() => void handleDelete(item)}
                              className="inline-flex items-center gap-1 rounded-card bg-red-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-red-700 disabled:opacity-60 transition-colors"
                            >
                              {isDeleting ? '删除中…' : '确认删除'}
                            </button>
                            <button
                              type="button"
                              disabled={isDeleting}
                              onClick={() => setConfirmKey(null)}
                              className="rounded-card border border-base bg-surface px-2.5 py-1 text-xs text-main hover:bg-base/60 disabled:opacity-60 transition-colors"
                            >
                              取消
                            </button>
                          </div>
                        </div>
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}

        {remainingCount > 0 && (
          <button
            type="button"
            onClick={() => setVisibleCount(count => count + PAGE_SIZE)}
            className="self-center rounded-card border border-base bg-surface px-4 py-1.5 text-xs text-main hover:bg-base/60 transition-colors"
          >
            加载更多（剩余 {remainingCount} 条）
          </button>
        )}
      </div>
    </section>
  );
};

export default RoleRecordList;
