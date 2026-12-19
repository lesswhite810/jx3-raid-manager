import React from 'react';
import { TrendingDown, TrendingUp } from 'lucide-react';
import { MoneyBar } from '../MoneyBar';
import type { RoleIncomeSummary as RoleIncomeSummaryData } from '../../utils/roleDetailUtils';

export type RoleRecordFlowFilter = 'all' | 'income' | 'expense';

interface RoleIncomeSummaryProps {
  income: RoleIncomeSummaryData;
  hasScrapsRecords?: boolean;
  onSelectType: (filter: RoleRecordFlowFilter) => void;
}

export const RoleIncomeSummary: React.FC<RoleIncomeSummaryProps> = ({
  income,
  hasScrapsRecords = false,
  onSelectType,
}) => {
  const { totalIncome, totalExpense, totalNet, scrapsValue, scrapsExpense, scrapsNet } = income;

  return (
    <div>
      <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
        <button
          type="button"
          onClick={() => onSelectType('income')}
          title="查看收入明细"
          aria-label="查看收入明细"
          className="rounded-card border border-base bg-base/20 p-3 text-left transition-colors hover:border-ds-success-soft hover:bg-ds-success-soft/20"
        >
          <div className="flex items-center gap-1.5 text-xs text-ds-success-strong">
            <TrendingUp className="w-3.5 h-3.5 text-ds-success" />
            总收入
          </div>
          <div className="mt-1.5 text-base font-bold text-ds-success-strong font-mono tabular-nums">
            <MoneyBar amount={totalIncome} />
          </div>
        </button>

        <button
          type="button"
          onClick={() => onSelectType('expense')}
          title="查看支出明细"
          aria-label="查看支出明细"
          className="rounded-card border border-base bg-base/20 p-3 text-left transition-colors hover:border-ds-warning-soft hover:bg-ds-warning-soft/20"
        >
          <div className="flex items-center gap-1.5 text-xs text-ds-warning-strong">
            <TrendingDown className="w-3.5 h-3.5 text-ds-warning" />
            总支出
          </div>
          <div className="mt-1.5 text-base font-bold text-ds-warning-strong font-mono tabular-nums">
            <MoneyBar amount={totalExpense} />
          </div>
        </button>

        <div className="rounded-card border border-base bg-base/20 p-3">
          <div className="text-xs text-muted">净收入</div>
          <div className={`mt-1.5 text-base font-bold font-mono tabular-nums ${totalNet < 0 ? 'text-ds-warning-strong' : 'text-main'}`}>
            <MoneyBar amount={totalNet} />
          </div>
        </div>
      </div>
      {hasScrapsRecords && (
        <div className="mt-2 flex items-center gap-2 flex-wrap text-xs text-muted">
          <span>散件预期净收入</span>
          <MoneyBar
            amount={scrapsNet}
            iconSize={13}
            className={scrapsNet < 0 ? 'text-ds-warning-strong' : scrapsNet > 0 ? 'text-ds-success-strong' : 'text-muted'}
          />
          <span>
            （估价 {scrapsValue.toLocaleString('zh-CN')}，材料支出 {scrapsExpense.toLocaleString('zh-CN')}，不并入总收入）
          </span>
        </div>
      )}
    </div>
  );
};

export default RoleIncomeSummary;
