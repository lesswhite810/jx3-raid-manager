import React from 'react';
import { TrendingDown, TrendingUp } from 'lucide-react';
import { MoneyBar } from '../MoneyBar';
import type { RoleSourceBreakdownRow, RoleSourceKey } from '../../utils/roleDetailUtils';

interface RoleIncomeSourcesProps {
  sources: RoleSourceBreakdownRow[];
  onSelectSource: (source: RoleSourceKey) => void;
}

export const RoleIncomeSources: React.FC<RoleIncomeSourcesProps> = ({ sources, onSelectSource }) => {
  const rows = Array.isArray(sources) ? sources : [];

  return (
    <section className="bg-surface rounded-card border border-base p-4 h-full">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm font-bold text-main">来源构成</h3>
        <span className="text-xs text-muted">点击查看明细</span>
      </div>
      <div className="mt-3 divide-y divide-base">
        {rows.map(row => (
          <button
            key={row.key}
            type="button"
            onClick={() => onSelectSource(row.key)}
            className="w-full py-3 first:pt-1 last:pb-0 flex items-start justify-between gap-3 text-left transition-colors hover:bg-base/30"
          >
            <div className="min-w-0">
              <div className="text-sm text-main">{row.label}</div>
              <div className="mt-1 text-xs text-muted">
                {row.key === 'trial' ? `通关 ${row.count} 次` : `记录 ${row.count} 次`}
              </div>
            </div>
            {row.key === 'trial' ? (
              <span className="text-xs text-muted flex-shrink-0 pt-0.5">无收支</span>
            ) : row.income === 0 && row.expense === 0 ? (
              <span className="text-xs text-muted flex-shrink-0 pt-0.5">无收支</span>
            ) : (
              <div className="flex flex-col items-end gap-1 flex-shrink-0">
                {row.income !== 0 && (
                  <span className="inline-flex items-center gap-1.5 text-xs font-medium text-ds-success-strong">
                    <TrendingUp className="w-3 h-3 text-ds-success" />
                    <MoneyBar amount={row.income} iconSize={12} />
                  </span>
                )}
                {row.expense !== 0 && (
                  <span className="inline-flex items-center gap-1.5 text-xs font-medium text-ds-warning-strong">
                    <TrendingDown className="w-3 h-3 text-ds-warning" />
                    <MoneyBar amount={row.expense} iconSize={12} />
                  </span>
                )}
              </div>
            )}
          </button>
        ))}
      </div>
    </section>
  );
};

export default RoleIncomeSources;
