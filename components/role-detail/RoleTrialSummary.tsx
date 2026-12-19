import React, { useMemo } from 'react';
import { TrialPlaceRecord } from '../../types';
import {
  EquipmentLike,
  buildEquipmentLookup,
  getEquipmentById,
} from '../../utils/recordLookupUtils';
import {
  getTrialCardEquipmentId,
  getTrialRecordFlipSamples,
  hasRecordedTrialFlipSample,
} from '../../utils/trialRecordUtils';
import type { RoleTrialSummary as RoleTrialSummaryData } from '../../utils/roleDetailUtils';

interface RoleTrialSummaryProps {
  summary: RoleTrialSummaryData;
  periodTrialRecords: TrialPlaceRecord[];
  equipments: EquipmentLike[];
  periodLabel: string;
  onOpenFlipStats: () => void;
}

export const RoleTrialSummary: React.FC<RoleTrialSummaryProps> = ({
  summary,
  periodTrialRecords,
  equipments,
  periodLabel,
  onOpenFlipStats,
}) => {
  const equipmentLookup = useMemo(() => buildEquipmentLookup(equipments), [equipments]);

  const tradableEquipCount = useMemo(() => {
    let count = 0;
    if (!Array.isArray(periodTrialRecords)) return 0;
    periodTrialRecords.forEach(record => {
      getTrialRecordFlipSamples(record).forEach(sample => {
        if (!hasRecordedTrialFlipSample(sample)) return;
        const equipId = getTrialCardEquipmentId(sample, sample.flippedIndex);
        const equip = getEquipmentById(equipmentLookup, equipId);
        if (equip && (equip.BindType === 1 || equip.BindType === 2)) {
          count += 1;
        }
      });
    });
    return count;
  }, [periodTrialRecords, equipmentLookup]);

  if (!summary || !summary.hasRecords) return null;

  return (
    <section className="bg-surface rounded-card border border-base p-4 h-full">
      <div className="flex items-center justify-between gap-2 flex-wrap">
        <h3 className="text-sm font-bold text-main">试炼之地摘要</h3>
        <button
          type="button"
          onClick={onOpenFlipStats}
          className="text-xs text-ds-success-strong hover:underline"
        >
          查看翻牌统计
        </button>
      </div>
      <div className="mt-3 grid grid-cols-2 sm:grid-cols-4 gap-3">
        <div>
          <div className="text-xs text-muted">{periodLabel}通关</div>
          <div className="mt-1 text-base font-bold text-main font-mono tabular-nums">{summary.periodTrialCount} 次</div>
        </div>
        <div>
          <div className="text-xs text-muted">翻牌</div>
          <div className="mt-1 text-base font-bold text-main font-mono tabular-nums">{summary.totalDraws} 次</div>
        </div>
        <div>
          <div className="text-xs text-muted">最高层数</div>
          <div className="mt-1 text-base font-bold text-main font-mono tabular-nums">
            {summary.maxLayer > 0 ? `${summary.maxLayer} 层` : '—'}
          </div>
        </div>
        <div>
          <div className="text-xs text-muted">可交易装备</div>
          <div className="mt-1 text-base font-bold text-ds-success-strong font-mono tabular-nums">{tradableEquipCount}</div>
        </div>
      </div>
    </section>
  );
};

export default RoleTrialSummary;
