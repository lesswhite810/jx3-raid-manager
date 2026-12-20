import React from 'react';
import {
  Bar,
  BarChart,
  CartesianGrid,
  Legend,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from 'recharts';
import { formatGold, formatGoldNumber } from '../../utils/goldFormat';
import type { WeeklyTrendPoint } from '../../utils/roleDetailUtils';

interface RoleIncomeTrendChartProps {
  data: WeeklyTrendPoint[];
  roleName: string;
  periodLabel: string;
  showHistoryHint: boolean;
}

export const RoleIncomeTrendChart: React.FC<RoleIncomeTrendChartProps> = ({
  data,
  roleName,
  periodLabel,
  showHistoryHint,
}) => {
  const hasData = Array.isArray(data) && data.length > 0;

  return (
    <section className="bg-surface rounded-card border border-base p-4 h-full">
      <div className="flex items-center justify-between gap-2 flex-wrap">
        <h3 className="text-sm font-bold text-main">收支趋势</h3>
        <span className="text-xs text-muted">按周聚合 · 收入 / 支出</span>
      </div>
      {hasData ? (
        <div className="mt-3 h-60">
          <ResponsiveContainer width="100%" height="100%">
            <BarChart data={data} margin={{ top: 8, right: 12, left: 0, bottom: 4 }} barGap={4}>
              <CartesianGrid strokeDasharray="3 3" vertical={false} stroke="rgb(var(--border-base))" />
              <XAxis
                dataKey="label"
                fontSize={11}
                tickLine={false}
                axisLine={false}
                tick={{ fill: 'rgb(var(--text-muted))' }}
                interval="preserveStartEnd"
                minTickGap={12}
              />
              <YAxis
                fontSize={11}
                width={64}
                tickLine={false}
                axisLine={false}
                tick={{ fill: 'rgb(var(--text-muted))' }}
                tickFormatter={formatGoldNumber}
              />
              <Tooltip
                cursor={{ fill: 'rgb(var(--text-muted))', opacity: 0.1 }}
                contentStyle={{
                  backgroundColor: 'rgb(var(--bg-surface))',
                  borderColor: 'rgb(var(--border-base))',
                  borderRadius: '0.5rem',
                  color: 'rgb(var(--text-main))',
                }}
                itemStyle={{ color: 'rgb(var(--text-main))' }}
                formatter={(value: number, name: string) => [formatGold(value), name]}
                labelFormatter={(label) => `${label} 起当周`}
              />
              <Legend wrapperStyle={{ fontSize: 12 }} iconSize={10} />
              <Bar dataKey="income" name="收入" fill="rgb(var(--chart-income))" radius={[4, 4, 0, 0]} maxBarSize={34} />
              <Bar dataKey="expense" name="支出" fill="rgb(var(--chart-expense))" radius={[4, 4, 0, 0]} maxBarSize={34} />
            </BarChart>
          </ResponsiveContainer>
        </div>
      ) : (
        <div className="mt-3 min-h-40 flex flex-col items-center justify-center py-10 text-center">
          <p className="text-sm text-muted">{roleName} 在{periodLabel}还没有收支记录</p>
          {showHistoryHint && (
            <p className="mt-1.5 text-xs text-muted">切换到「全部」可以查看历史记录</p>
          )}
        </div>
      )}
    </section>
  );
};

export default RoleIncomeTrendChart;
