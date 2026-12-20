import React from 'react';
import { RARE_DROP_ENTRIES, type RareDropCounts } from '../../utils/roleDetailUtils';

interface RoleRareDropsProps {
  counts: RareDropCounts;
}

export const RoleRareDrops: React.FC<RoleRareDropsProps> = ({ counts }) => {
  if (!counts || counts.total <= 0) return null;
  const entries = RARE_DROP_ENTRIES.filter(entry => counts[entry.key] > 0);

  return (
    <section className="bg-surface rounded-card border border-base p-4 h-full">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm font-bold text-main">稀有掉落</h3>
        <span className="text-xs text-muted">共 {counts.total} 件</span>
      </div>
      <div className="mt-3 flex flex-wrap gap-2">
        {entries.map(entry => (
          <span
            key={entry.key}
            className="inline-flex items-center gap-1.5 rounded-tag border border-base bg-base/40 px-2 py-0.5 text-xs text-main"
          >
            {entry.label}
            <span className="font-mono tabular-nums text-ds-success-strong">{counts[entry.key]}</span>
          </span>
        ))}
      </div>
    </section>
  );
};

export default RoleRareDrops;
