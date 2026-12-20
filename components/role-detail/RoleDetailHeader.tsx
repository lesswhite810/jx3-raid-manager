import React from 'react';
import { ArrowLeft, Loader2 } from 'lucide-react';
import { Account, AccountType, Role } from '../../types';
import { getBaseServerName } from '../../utils/serverUtils';
import { normalizeRoleNameForMatch, RoleStatsPeriod } from '../../utils/roleDetailUtils';
import { SectIcon } from '../SectIcon';

interface RoleDetailHeaderProps {
  role: Role;
  account: Account;
  equipmentScore?: number;
  statsPeriod: RoleStatsPeriod;
  availablePeriods: RoleStatsPeriod[];
  onStatsPeriodChange: (period: RoleStatsPeriod) => void;
  onBack: () => void;
  refreshing?: boolean;
  lastRecordTime?: number | null;
}

const PERIOD_LABELS: Record<RoleStatsPeriod, string> = {
  week: '本周',
  season: '本赛季',
  all: '全部',
};

const formatScore = (score?: number): string => {
  if (typeof score !== 'number' || !Number.isFinite(score) || score <= 0) return '—';
  return Math.round(score).toLocaleString('zh-CN');
};

const formatDate = (timestamp?: number | null): string => {
  if (typeof timestamp !== 'number' || !Number.isFinite(timestamp)) return '';
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return '';
  const month = String(date.getMonth() + 1).padStart(2, '0');
  const day = String(date.getDate()).padStart(2, '0');
  return `${date.getFullYear()}-${month}-${day}`;
};

export const RoleDetailHeader: React.FC<RoleDetailHeaderProps> = ({
  role,
  account,
  equipmentScore,
  statsPeriod,
  availablePeriods,
  onStatsPeriodChange,
  onBack,
  refreshing = false,
  lastRecordTime,
}) => {
  const displayName = normalizeRoleNameForMatch(role.name) || role.name;
  const score = typeof equipmentScore === 'number' && equipmentScore > 0
    ? equipmentScore
    : role.equipmentScore;
  const lastRecordText = formatDate(lastRecordTime);

  return (
    <div className="flex flex-col gap-4 md:flex-row md:items-start md:justify-between">
      <div className="flex items-start gap-3 min-w-0">
        <button
          type="button"
          onClick={onBack}
          aria-label="返回概览"
          title="返回概览"
          className="mt-0.5 p-2 rounded-tag hover:bg-base transition-colors flex-shrink-0"
        >
          <ArrowLeft className="w-5 h-5 text-muted" />
        </button>
        <div className="min-w-0">
          <h2 className="text-2xl font-bold text-main break-words">
            {displayName}
            <span className="text-base font-normal text-muted ml-1.5">
              · {getBaseServerName(role.server)}
            </span>
          </h2>
          <div className="flex items-center gap-2 mt-1.5 flex-wrap">
            {role.martial && (
              <span className="inline-flex items-center gap-1.5 text-sm text-main">
                <SectIcon sectName={role.martial} variant="image" size="xs" />
                {role.martial}
              </span>
            )}
            <span className="text-sm font-mono text-muted" title="装备分数">装分 {formatScore(score)}</span>
            {role.level != null && <span className="text-sm text-muted">Lv.{role.level}</span>}
            {account.type === AccountType.CLIENT && (
              <span className="inline-flex items-center rounded-tag border border-base bg-base/50 px-2 py-0.5 text-xs text-muted">
                代清
              </span>
            )}
            {role.disabled && (
              <span className="inline-flex items-center rounded-tag border border-base bg-base/50 px-2 py-0.5 text-xs text-muted">
                已禁用
              </span>
            )}
            <span className="text-sm text-muted">所属账号：{account.accountName}</span>
          </div>
          <div className="flex items-center gap-2 mt-1.5 flex-wrap text-xs text-muted">
            {refreshing ? (
              <span className="inline-flex items-center gap-1.5">
                <Loader2 className="w-3.5 h-3.5 animate-spin text-muted" />
                正在更新记录…
              </span>
            ) : (
              <span>最近记录：{lastRecordText || '暂无记录'}</span>
            )}
          </div>
        </div>
      </div>

      <div className="flex items-center gap-1 rounded-card border border-base bg-surface p-1 self-start flex-shrink-0" role="group" aria-label="切换统计周期">
        {availablePeriods.map(period => {
          const active = statsPeriod === period;
          return (
            <button
              key={period}
              type="button"
              aria-pressed={active}
              onClick={() => onStatsPeriodChange(period)}
              className={`px-3 py-1.5 text-xs rounded-tag transition-colors ${
                active
                  ? 'border border-ds-success-soft bg-ds-success-soft text-ds-success-strong font-medium'
                  : 'border border-transparent text-muted hover:bg-base/60 hover:text-main'
              }`}
            >
              {PERIOD_LABELS[period]}
            </button>
          );
        })}
      </div>
    </div>
  );
};

export default RoleDetailHeader;
