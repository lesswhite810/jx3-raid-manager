import React, { useMemo, useState } from 'react';
import { ArrowLeft } from 'lucide-react';
import { TrialPlaceRecord } from '../types';
import { calculateTrialFlipStats } from '../utils/trialFlipStats';
import { getTrialCardEquipmentId, getTrialRecordFlipSamples, hasRecordedTrialFlipSample } from '../utils/trialRecordUtils';
import { TrialBossEquipmentStatsSection } from './TrialBossEquipmentStatsSection';

interface TrialFlipDetailProps {
  trialRecords: TrialPlaceRecord[];
  equipments: Record<string, unknown>[];
  onBack: () => void;
}

export const TrialFlipDetail: React.FC<TrialFlipDetailProps> = ({ trialRecords, equipments, onBack }) => {
  // 内容分区：位置明细 / Boss 出装备统计
  const [contentTab, setContentTab] = useState<'positions' | 'bossEquip'>('positions');

  const findEquipmentById = (id: string | undefined) => {
    if (!id || !id.trim()) return null;

    let equip = equipments.find(e => e.ID?.toString() === id);
    if (equip) return equip;

    if (id.includes('_')) {
      const numericPart = id.split('_')[1];
      if (numericPart) {
        equip = equipments.find(e => e.ID?.toString() === numericPart);
        if (equip) return equip;
      }
    }

    return null;
  };

  const safeTrialRecords = Array.isArray(trialRecords) ? trialRecords : [];
  const stats = useMemo(() => calculateTrialFlipStats(safeTrialRecords), [safeTrialRecords]);

  const tradableEquipCount = useMemo(() => {
    let count = 0;
    safeTrialRecords.forEach(record => {
      getTrialRecordFlipSamples(record).forEach(sample => {
        if (!hasRecordedTrialFlipSample(sample)) {
          return;
        }
        const equipId = getTrialCardEquipmentId(sample, sample.flippedIndex);
        const equip = findEquipmentById(equipId);
        const bindType = equip?.BindType;
        if (typeof bindType === 'number' && (bindType === 1 || bindType === 2)) {
          count += 1;
        }
      });
    });
    return count;
  }, [safeTrialRecords, equipments]);

  const formatEquipmentRate = (rate: number, denominator: number): string => {
    if (denominator > 0) {
      return `${(rate * 100).toFixed(1)}%`;
    }
    return stats.drawCount > 0 && stats.equipmentReviewedRecords === 0 ? '待补录' : '—';
  };

  const formatEquipmentCount = (count: number, denominator: number): string => {
    if (denominator > 0) {
      return `${count} / ${denominator}`;
    }
    return stats.drawCount > 0 && stats.equipmentReviewedRecords === 0 ? '待补录' : '—';
  };

  return (
    <div className="flex flex-col h-full gap-5">
      <div className="flex items-start justify-between gap-4 flex-shrink-0">
        <div className="flex items-center gap-4">
          <button
            onClick={onBack}
            className="rounded-lg p-2 transition-colors hover:bg-base"
          >
            <ArrowLeft className="w-5 h-5 text-muted" />
          </button>
          <div>
            <h2 className="text-ds-2xl font-bold font-display text-main">试炼翻牌统计</h2>
            <p className="mt-1 text-sm text-muted">
              全部历史 {stats.totalRecords} 轮通关，共 {stats.drawCount} 次翻牌（已确认牌位 {stats.knownPositionDrawCount} 次），用于概率统计
            </p>
          </div>
        </div>
        <div className="rounded-tag border border-base bg-surface px-3 py-1 text-xs text-muted">
          全部历史
        </div>
      </div>

      <div className="flex-1 min-h-0 overflow-y-auto pr-1 space-y-5">
      <div className="grid grid-cols-1 gap-4 md:grid-cols-5">
        <div className="rounded-card border border-base bg-surface p-5 shadow-sm">
          <div className="text-sm font-medium text-muted">总记录数</div>
          <div className="mt-2 text-ds-3xl font-bold font-mono tabular-nums text-main">{stats.totalRecords}</div>
        </div>
        <div className="rounded-card border border-base bg-surface p-5 shadow-sm">
          <div className="text-sm font-medium text-muted">概率样本数</div>
          <div className="mt-2 text-ds-3xl font-bold font-mono tabular-nums text-main">{stats.equipmentReviewedRecords}</div>
        </div>
        <div className="rounded-card border border-base bg-surface p-5 shadow-sm">
          <div className="text-sm font-medium text-muted">可交易装备数</div>
          <div className="mt-2 text-ds-3xl font-bold font-mono tabular-nums text-main">{tradableEquipCount}</div>
        </div>
        <div className="rounded-card border border-base bg-surface p-5 shadow-sm">
          <div className="text-sm font-medium text-muted">翻牌装备率最高</div>
          <div className="mt-2 text-xl font-bold text-main">
            {stats.bestFlipPosition ? `${stats.bestFlipPosition.position}号位` : '-'}
          </div>
          <div className="mt-1 text-sm text-ds-success-strong">
            {stats.bestFlipPosition
              ? `${formatEquipmentRate(
                stats.bestFlipPosition.flipEquipmentRate,
                stats.bestFlipPosition.equipmentReviewCount,
              )}（${stats.bestFlipPosition.flippedEquipmentCount}/${stats.bestFlipPosition.equipmentReviewCount}）`
              : formatEquipmentRate(0, 0)}
          </div>
        </div>
        <div className="rounded-card border border-base bg-surface p-5 shadow-sm">
          <div className="text-sm font-medium text-muted">位置出现率最高</div>
          <div className="mt-2 text-xl font-bold text-main">
            {stats.bestAppearancePosition ? `${stats.bestAppearancePosition.position}号位` : '-'}
          </div>
          <div className="mt-1 text-sm text-main">
            {stats.bestAppearancePosition
              ? `${formatEquipmentRate(
                stats.bestAppearancePosition.appearanceRate,
                stats.equipmentReviewedRecords,
              )}（${stats.bestAppearancePosition.appearanceCount}/${stats.equipmentReviewedRecords}）`
              : formatEquipmentRate(0, 0)}
          </div>
        </div>
      </div>

      {/* 内容分区 Tab：位置明细 / Boss 出装备统计 */}
      <div className="flex items-center gap-1 bg-base rounded-lg p-1 border border-base w-fit">
        {([
          { key: 'positions', label: '位置明细' },
          { key: 'bossEquip', label: 'Boss出装备统计' },
        ] as const).map((tab) => (
          <button
            key={tab.key}
            onClick={() => setContentTab(tab.key)}
            className={`px-4 py-1.5 rounded-md text-sm font-medium transition-all ${contentTab === tab.key
              ? 'bg-surface text-primary shadow-sm ring-1 ring-base'
              : 'text-muted hover:text-main'
              }`}
          >
            {tab.label}
          </button>
        ))}
      </div>

      {contentTab === 'positions' && (
      <div className="rounded-card border border-base bg-surface p-5 shadow-sm">
        <div className="mb-4">
          <h3 className="text-lg font-semibold text-main">位置明细</h3>
          <p className="mt-1 text-sm text-muted">按位置统计翻牌次数、翻中装备次数与出现次数</p>
        </div>

        {stats.totalRecords === 0 ? (
          <div className="rounded-card border border-dashed border-base px-4 py-10 text-center">
            <p className="text-muted">暂无试炼翻牌记录</p>
          </div>
        ) : (
          <>
            <div className="hidden overflow-hidden rounded-card border border-base md:block">
              <div className="grid grid-cols-[88px_96px_110px_116px_110px_116px] bg-base/50 text-xs font-medium text-muted">
                <div className="px-4 py-3">位置</div>
                <div className="px-4 py-3">翻牌次数</div>
                  <div className="px-4 py-3">翻中装备/已确认</div>
                <div className="px-4 py-3">翻牌装备率</div>
                  <div className="px-4 py-3">出现次数/已确认</div>
                <div className="px-4 py-3">位置出现率</div>
              </div>
              {stats.positions.map(position => (
                <div
                  key={`trial-flip-detail-${position.position}`}
                  className="grid grid-cols-[88px_96px_110px_116px_110px_116px] border-t border-base text-sm text-main"
                >
                  <div className="px-4 py-3 font-medium">{position.position}号位</div>
                  <div className="px-4 py-3">{position.flipCount}</div>
                  <div className="px-4 py-3">{formatEquipmentCount(position.flippedEquipmentCount, position.equipmentReviewCount)}</div>
                  <div className="px-4 py-3 font-medium text-ds-success">{formatEquipmentRate(position.flipEquipmentRate, position.equipmentReviewCount)}</div>
                  <div className="px-4 py-3">{formatEquipmentCount(position.appearanceCount, stats.equipmentReviewedRecords)}</div>
                  <div className="px-4 py-3">{formatEquipmentRate(position.appearanceRate, stats.equipmentReviewedRecords)}</div>
                </div>
              ))}
            </div>

            <div className="space-y-3 md:hidden">
              {stats.positions.map(position => (
                <div key={`trial-flip-detail-mobile-${position.position}`} className="rounded-card border border-base p-4">
                  <div className="flex items-center justify-between mb-3">
                    <div className="font-medium text-main">{position.position}号位</div>
                    <div className="text-xs font-semibold text-ds-success-strong">
                      翻牌装备率 {formatEquipmentRate(position.flipEquipmentRate, position.equipmentReviewCount)}
                    </div>
                  </div>
                  <div className="grid grid-cols-2 gap-3">
                    <div className="rounded-lg bg-base/40 px-3 py-2">
                      <div className="text-ds-xs text-muted">翻牌次数</div>
                      <div className="mt-1 font-semibold text-main">{position.flipCount}</div>
                    </div>
                    <div className="rounded-lg bg-base/40 px-3 py-2">
                      <div className="text-ds-xs text-muted">翻中装备/已确认</div>
                      <div className="mt-1 font-semibold text-main">{formatEquipmentCount(position.flippedEquipmentCount, position.equipmentReviewCount)}</div>
                    </div>
                    <div className="rounded-lg bg-base/40 px-3 py-2">
                      <div className="text-ds-xs text-muted">出现次数/已确认</div>
                      <div className="mt-1 font-semibold text-main">{formatEquipmentCount(position.appearanceCount, stats.equipmentReviewedRecords)}</div>
                    </div>
                    <div className="rounded-lg bg-base/40 px-3 py-2">
                      <div className="text-ds-xs text-muted">位置出现率</div>
                      <div className="mt-1 font-semibold text-main">{formatEquipmentRate(position.appearanceRate, stats.equipmentReviewedRecords)}</div>
                    </div>
                  </div>
                </div>
              ))}
            </div>
          </>
        )}
      </div>
      )}

      {contentTab === 'bossEquip' && (
        <TrialBossEquipmentStatsSection
          stats={stats.bossEquipmentStats}
          equipmentReviewedRecords={stats.equipmentReviewedRecords}
        />
      )}
      </div>
    </div>
  );
};
