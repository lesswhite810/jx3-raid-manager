import React, { useMemo, useState } from 'react';
import { ArrowLeft } from 'lucide-react';
import { TrialPlaceRecord } from '../types';
import { calculateTrialFlipStats, filterTrialFlipStatsByBoss, formatTrialBossSequence, formatTrialEquipmentRate, getTrialBossSequenceKey } from '../utils/trialFlipStats';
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
  const [selectedBossKey, setSelectedBossKey] = useState<string | null>(null);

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
  const selectedBossStats = selectedBossKey ? stats.bossEquipmentStats.find(stat => stat.bossKey === selectedBossKey) ?? null : null;
  const filteredStats = selectedBossKey ? filterTrialFlipStatsByBoss(safeTrialRecords, selectedBossKey) : stats;
  const filteredRecords = useMemo(() => (
    selectedBossKey ? safeTrialRecords.filter(record => getTrialBossSequenceKey(record.bosses) === selectedBossKey) : safeTrialRecords
  ), [safeTrialRecords, selectedBossKey]);
  const displayedPositions = filteredStats.positions;
  const displayedBestFlip = filteredStats.bestFlipPosition;
  const displayedBestAppearance = filteredStats.bestAppearancePosition;
  const displayedAppearanceReviews = filteredStats.equipmentReviewedRecords;
  const displayedDrawCount = filteredStats.drawCount;
  const displayedKnownPositionCount = filteredStats.knownPositionDrawCount;

  const tradableEquipCount = useMemo(() => {
    let count = 0;
    filteredRecords.forEach(record => {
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
  }, [filteredRecords, equipments]);

  const formatEquipmentRate = (rate: number, denominator: number): string => {
    return formatTrialEquipmentRate(rate, denominator);
  };

  const formatEquipmentCount = (count: number, denominator: number): string => {
    return `${count} / ${denominator}`;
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
              {selectedBossStats
                ? `${formatTrialBossSequence(selectedBossStats.bosses)} · ${selectedBossStats.totalRecords} 轮通关，${displayedKnownPositionCount} 次已记录翻牌位`
                : `全部历史 ${stats.totalRecords} 轮通关，共 ${stats.drawCount} 次翻牌（已确认牌位 ${stats.knownPositionDrawCount} 次）`}
            </p>
          </div>
        </div>
        <div className="flex items-center gap-2">
          {selectedBossKey && (
            <button
              type="button"
              onClick={() => setSelectedBossKey(null)}
              className="rounded-lg border border-base px-3 py-1.5 text-xs text-muted transition-colors hover:text-main"
            >
              清除 Boss 筛选
            </button>
          )}
          <div className="rounded-tag border border-base bg-surface px-3 py-1 text-xs text-muted">
            全部历史
          </div>
        </div>
      </div>

      <div className="flex-1 min-h-0 overflow-y-auto pr-1 space-y-5">
      <div className="grid grid-cols-1 gap-4 md:grid-cols-5">
        <div className="rounded-card border border-base bg-surface p-5 shadow-sm">
          <div className="text-sm font-medium text-muted">总记录数</div>
          <div className="mt-2 text-ds-3xl font-bold font-mono tabular-nums text-main">{selectedBossKey ? filteredStats.totalRecords : stats.totalRecords}</div>
        </div>
        <div className="rounded-card border border-base bg-surface p-5 shadow-sm">
          <div className="text-sm font-medium text-muted">概率样本数</div>
          <div className="mt-2 text-ds-3xl font-bold font-mono tabular-nums text-main">{filteredStats.positions.reduce((total, item) => total + item.equipmentReviewCount, 0)}</div>
          <div className="mt-1 text-ds-xs text-muted">各位置结果已明确的翻牌合计</div>
        </div>
        <div className="rounded-card border border-base bg-surface p-5 shadow-sm">
          <div className="text-sm font-medium text-muted">可交易装备数</div>
          <div className="mt-2 text-ds-3xl font-bold font-mono tabular-nums text-main">{tradableEquipCount}</div>
          <div className="mt-1 text-ds-xs text-muted">{selectedBossStats ? '当前 Boss 组合内翻中的可交易装备' : '全部记录中翻中的可交易装备'}</div>
        </div>
        <div className="rounded-card border border-base bg-surface p-5 shadow-sm">
          <div className="text-sm font-medium text-muted">翻牌装备率最高</div>
          <div className="mt-2 text-xl font-bold text-main">
            {displayedBestFlip ? `${displayedBestFlip.position}号位` : '-'}
          </div>
          <div className="mt-1 text-sm text-ds-success-strong">
            {displayedBestFlip
              ? `${formatEquipmentRate(
                displayedBestFlip.flipEquipmentRate,
                displayedBestFlip.equipmentReviewCount,
              )}（${displayedBestFlip.flippedEquipmentCount}/${displayedBestFlip.equipmentReviewCount}）`
              : '—'}
          </div>
        </div>
        <div className="rounded-card border border-base bg-surface p-5 shadow-sm">
          <div className="text-sm font-medium text-muted">位置出现率最高</div>
          <div className="mt-2 text-xl font-bold text-main">
            {displayedBestAppearance ? `${displayedBestAppearance.position}号位` : '-'}
          </div>
          <div className="mt-1 text-sm text-main">
            {displayedBestAppearance
              ? `${formatEquipmentRate(
                displayedBestAppearance.appearanceRate,
                displayedAppearanceReviews,
              )}（${displayedBestAppearance.appearanceCount}/${displayedAppearanceReviews}）`
              : '—'}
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

        {displayedDrawCount === 0 ? (
          <div className="rounded-card border border-dashed border-base px-4 py-10 text-center">
            <p className="text-muted">{selectedBossStats ? '此 Boss 组合暂无已记录牌位的翻牌' : '暂无试炼翻牌记录'}</p>
          </div>
        ) : (
          <>
            <div className="hidden overflow-x-auto rounded-card border border-base md:block">
              <table className="w-full text-left text-sm">
                <thead className="bg-base/50 text-xs text-muted">
                  <tr>
                    <th scope="col" className="px-4 py-3 font-medium">位置</th>
                    <th scope="col" className="px-4 py-3 font-medium">翻牌次数</th>
                    <th scope="col" className="px-4 py-3 font-medium">翻中装备/已知牌位翻牌</th>
                    <th scope="col" className="px-4 py-3 font-medium">翻牌装备率</th>
                    <th scope="col" className="px-4 py-3 font-medium">{selectedBossStats ? '露出次数/有效翻牌' : '露出次数/已确认翻牌'}</th>
                    <th scope="col" className="px-4 py-3 font-medium">位置露出率</th>
                  </tr>
                </thead>
                <tbody>
                  {displayedPositions.map(position => (
                    <tr key={`trial-flip-detail-${position.position}`} className="border-t border-base text-main">
                      <th scope="row" className="px-4 py-3 text-left font-medium">{position.position}号位</th>
                      <td className="px-4 py-3">{position.flipCount}</td>
                      <td className="px-4 py-3">{position.equipmentReviewCount > 0 ? formatEquipmentCount(position.flippedEquipmentCount, position.equipmentReviewCount) : '—'}</td>
                      <td className="px-4 py-3 font-medium text-ds-success-strong">{formatEquipmentRate(position.flipEquipmentRate, position.equipmentReviewCount)}</td>
                      <td className="px-4 py-3">{formatEquipmentCount(position.appearanceCount, displayedAppearanceReviews)}</td>
                      <td className="px-4 py-3">{formatEquipmentRate(position.appearanceRate, displayedAppearanceReviews)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>

            <div className="space-y-3 md:hidden">
              {displayedPositions.map(position => (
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
                      <div className="text-ds-xs text-muted">翻中装备/结果明确</div>
                      <div className="mt-1 font-semibold text-main">{position.equipmentReviewCount > 0 ? formatEquipmentCount(position.flippedEquipmentCount, position.equipmentReviewCount) : '—'}</div>
                    </div>
                    <div className="rounded-lg bg-base/40 px-3 py-2">
                      <div className="text-ds-xs text-muted">{selectedBossStats ? '露出次数/有效翻牌' : '露出次数/已确认翻牌'}</div>
                      <div className="mt-1 font-semibold text-main">{formatEquipmentCount(position.appearanceCount, displayedAppearanceReviews)}</div>
                    </div>
                    <div className="rounded-lg bg-base/40 px-3 py-2">
                      <div className="text-ds-xs text-muted">位置露出率</div>
                      <div className="mt-1 font-semibold text-main">{formatEquipmentRate(position.appearanceRate, displayedAppearanceReviews)}</div>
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
        <div className="rounded-card border border-base bg-surface p-5">
          <h3 className="text-lg font-semibold text-main">Boss 翻牌明细</h3>
          <p className="mt-1 mb-4 text-sm text-muted">可选择 Boss 顺序查看牌位；翻中率只计翻中装备或明确核实为空的牌位，露出率使用全部已确认牌位的翻牌。</p>
          <TrialBossEquipmentStatsSection
            stats={stats.bossEquipmentStats}
            equipmentReviewedRecords={stats.equipmentReviewedRecords}
            selectedBossKey={selectedBossKey}
            onSelectBoss={setSelectedBossKey}
          />
        </div>
      )}
      </div>
    </div>
  );
};
