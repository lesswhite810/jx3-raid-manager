import React, { useId, useState } from 'react';
import { createPortal } from 'react-dom';
import { ChevronDown, X } from 'lucide-react';
import { TrialBossEquipmentStats, TrialFlipStatsSummary, TrialPlaceRecord } from '../types';
import {
  filterTrialFlipStatsByBoss,
  formatTrialBossSequence,
  formatTrialEquipmentRate,
} from '../utils/trialFlipStats';

interface TrialFlipStatsModalProps {
  isOpen: boolean;
  onClose: () => void;
  roleName: string;
  server: string;
  stats: TrialFlipStatsSummary;
  records?: TrialPlaceRecord[];
}

interface BossPositionMetricsProps {
  stat: TrialBossEquipmentStats;
}

const BossPositionMetrics: React.FC<BossPositionMetricsProps> = ({ stat }) => (
  <div className="overflow-x-auto p-4">
    <div className="mb-2 flex flex-wrap justify-between gap-2 text-xs text-muted">
      <span>已知牌位翻牌 {stat.drawCount} 次，翻中装备 {stat.flippedEquipmentCount} 次</span>
      <span>结果已明确 {stat.reviewedOutcomeCount} 次</span>
    </div>
    <table className="w-full min-w-[540px] text-left text-sm">
      <thead className="bg-base/50 text-xs text-muted">
        <tr>
          <th scope="col" className="px-3 py-2 font-medium">位置</th>
          <th scope="col" className="px-3 py-2 font-medium">翻牌次数</th>
          <th scope="col" className="px-3 py-2 font-medium">翻中装备</th>
          <th scope="col" className="px-3 py-2 font-medium">翻中率</th>
          <th scope="col" className="px-3 py-2 font-medium">结果明确</th>
          <th scope="col" className="px-3 py-2 font-medium">露出装备</th>
          <th scope="col" className="px-3 py-2 font-medium">露出率</th>
        </tr>
      </thead>
      <tbody>
        {stat.positions.map(position => (
          <tr key={position.position} className="border-t border-base text-main">
            <th scope="row" className="px-3 py-2 font-medium">{position.position}号位</th>
            <td className="px-3 py-2">{position.flipCount}</td>
            <td className="px-3 py-2">{position.flippedEquipmentCount}</td>
            <td className="px-3 py-2 text-ds-success-strong">{formatTrialEquipmentRate(position.flippedEquipmentRate, position.equipmentReviewCount)}</td>
            <td className="px-3 py-2">{position.equipmentReviewCount}</td>
            <td className="px-3 py-2">{position.appearanceCount} / {stat.drawCount}</td>
            <td className="px-3 py-2">{formatTrialEquipmentRate(position.appearanceRate, stat.drawCount)}</td>
          </tr>
        ))}
      </tbody>
    </table>
    <p className="mt-3 text-xs text-muted">翻中率以该牌位结果明确的翻牌为分母，没有明确结果的牌位不参与比较。</p>
  </div>
);

export const TrialFlipStatsModal: React.FC<TrialFlipStatsModalProps> = ({
  isOpen,
  onClose,
  roleName,
  server,
  stats,
  records,
}) => {
  const [selectedBossKey, setSelectedBossKey] = useState<string | null>(null);
  const [view, setView] = useState<'positions' | 'boss'>('positions');
  const [expandedBossKey, setExpandedBossKey] = useState<string | null>(null);
  const detailsId = useId();

  if (!isOpen) {
    return null;
  }

  const filteredStats = records ? filterTrialFlipStatsByBoss(records, selectedBossKey) : stats;
  const selectedBossStats = filteredStats.bossEquipmentStats.find(stat => stat.bossKey === selectedBossKey) ?? null;
  const displayedPositions = filteredStats.positions;
  const displayedBestAppearance = filteredStats.bestAppearancePosition;
  const displayedAppearanceReviews = filteredStats.equipmentReviewedRecords;
  const displayedDrawCount = filteredStats.drawCount;
  const displayedKnownPositionCount = filteredStats.knownPositionDrawCount;
  const displayedTotal = filteredStats.totalRecords;
  const dismiss = () => {
    setSelectedBossKey(null);
    setExpandedBossKey(null);
    onClose();
  };

  return createPortal(
    <div
      className="fixed inset-0 z-[100] flex items-center justify-center p-4 bg-ds-scrim backdrop-blur-sm overflow-hidden"
      onClick={dismiss}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="trial-flip-stats-title"
        className="w-full max-w-4xl overflow-hidden rounded-card border border-base bg-surface shadow-ds-modal animate-in fade-in zoom-in-95 duration-200"
        onClick={event => event.stopPropagation()}
      >
        <div className="flex items-start justify-between gap-4 border-b border-base px-6 py-5">
          <div>
            <h3 id="trial-flip-stats-title" className="text-xl font-semibold text-main">翻牌统计</h3>
            <p className="mt-1 text-sm text-muted">
              {roleName}@{server} · 全部历史
            </p>
          </div>
          <button
            type="button"
            onClick={dismiss}
            className="rounded-lg p-2 text-muted transition-colors hover:bg-base hover:text-main"
            title="关闭"
          >
            <X className="h-5 w-5" />
          </button>
        </div>

        <div className="space-y-4 px-6 py-5 max-h-[80vh] overflow-y-auto">
          <div>
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div>
                <h4 className="font-semibold text-main">按 Boss 顺序筛选</h4>
                <p className="mt-1 text-sm text-muted">三个 Boss 的顺序须与通关时一致；缺少 Boss 的历史记录不进入组合。</p>
              </div>
              {selectedBossStats && (
                <button type="button" onClick={() => setSelectedBossKey(null)} className="rounded-lg border border-base px-3 py-1.5 text-xs text-muted hover:text-main">
                  清除 Boss 筛选
                </button>
              )}
            </div>
            {filteredStats.bossEquipmentStats.length > 0 ? (
              <div className="mt-3 flex flex-wrap gap-2" role="group" aria-label="按 Boss 顺序筛选">
                {filteredStats.bossEquipmentStats.map(stat => {
                  const selected = selectedBossKey === stat.bossKey;
                  return (
                    <button
                      key={stat.bossKey}
                      type="button"
                      aria-pressed={selected}
                      onClick={() => setSelectedBossKey(selected ? null : stat.bossKey)}
                      className={`min-w-0 max-w-full break-words rounded-lg border px-3 py-2 text-left text-sm font-medium transition-colors ${selected ? 'border-ds-success bg-ds-success-soft text-ds-success-strong' : 'border-base bg-base/40 text-main hover:border-ds-success'}`}
                    >
                      {formatTrialBossSequence(stat.bosses)}
                    </button>
                  );
                })}
              </div>
            ) : (
              <p className="mt-3 text-sm text-muted">{stats.equipmentReviewedRecords > 0 ? '暂无已确认 Boss 顺序和牌位的记录' : '暂无已确认牌位的样本'}</p>
            )}
          </div>

          {selectedBossStats && (
            <div role="status" className="rounded-card border border-base bg-base/40 px-4 py-3 text-sm">
              <div className="font-medium text-main break-words">{formatTrialBossSequence(selectedBossStats.bosses)}</div>
              <div className="mt-1 text-muted">{selectedBossStats.totalRecords} 轮，已知牌位 {selectedBossStats.drawCount} 次，翻中 {selectedBossStats.flippedEquipmentCount} 次</div>
            </div>
          )}

          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex items-center gap-1 rounded-lg border border-base bg-base p-1">
              {([
                { key: 'positions', label: '牌位表现' },
                { key: 'boss', label: 'Boss 出装备榜' },
              ] as const).map(tab => (
                <button
                  key={tab.key}
                  type="button"
                  onClick={() => setView(tab.key)}
                  aria-pressed={view === tab.key}
                  className={`rounded-md px-4 py-1.5 text-sm font-medium ${view === tab.key ? 'bg-surface text-main ring-1 ring-base' : 'text-muted hover:text-main'}`}
                >
                  {tab.label}
                </button>
              ))}
            </div>
            <span className="text-xs text-muted">{selectedBossStats ? '当前按所选 Boss 统计' : '当前为全部 Boss'}</span>
          </div>

          {displayedTotal > 0 && (
            <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
              <div className="rounded-card border border-base bg-base/40 px-4 py-3">
                <div className="text-xs text-muted">通关记录</div>
                <div className="mt-1 text-2xl font-semibold text-main">{displayedTotal}</div>
                <div className="mt-1 text-xs text-muted">可靠翻牌 {displayedDrawCount} 次，已识别牌位 {displayedKnownPositionCount} 次</div>
                <div className="mt-1 text-xs text-muted">翻中率按各位置明确结果的翻牌分别计算</div>
              </div>
              <div className="rounded-card border border-base bg-base/40 px-4 py-3">
                <div className="text-xs text-muted">位置露出的已确认翻牌</div>
                <div className="mt-1 text-base font-semibold text-main">{displayedAppearanceReviews} 次</div>
                <div className="mt-1 text-xs text-muted">翻中率按各位置明确的结果计算，见牌位表现</div>
              </div>
              <div className="rounded-card border border-base bg-base/40 px-4 py-3">
                <div className="text-xs text-muted">位置露出率最高</div>
                <div className="mt-1 text-base font-semibold text-main">{displayedBestAppearance ? `${displayedBestAppearance.position}号位` : '-'}</div>
                <div className="mt-1 text-sm text-main">
                  {displayedBestAppearance ? `${formatTrialEquipmentRate(
                    displayedBestAppearance.appearanceRate,
                    displayedAppearanceReviews,
                  )}（${displayedBestAppearance.appearanceCount}/${displayedAppearanceReviews}）` : '—'}
                </div>
              </div>
            </div>
          )}

          {view === 'boss' ? (
            <>
              <div className="hidden overflow-x-auto rounded-card border border-base md:block">
                <table className="w-full text-left text-sm">
                  <thead className="bg-base/50 text-xs text-muted">
                    <tr>
                      <th scope="col" className="px-4 py-3 font-medium">Boss 顺序</th>
                      <th scope="col" className="px-4 py-3 font-medium">已知牌位翻牌</th>
                      <th scope="col" className="px-4 py-3 font-medium">翻中装备</th>
                      <th scope="col" className="px-4 py-3 font-medium">翻中率最高</th>
                      <th scope="col" className="px-4 py-3 font-medium">选此组合</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredStats.bossEquipmentStats.map(stat => {
                      const panelId = `${detailsId}-${stat.bossKey}`;
                      const expanded = expandedBossKey === stat.bossKey;
                      return (
                        <React.Fragment key={stat.bossKey}>
                          <tr className={`border-t border-base text-main ${stat.bossKey === selectedBossKey ? 'bg-ds-success-soft/40' : ''}`}>
                            <th scope="row" className="px-4 py-3 font-medium break-words">{formatTrialBossSequence(stat.bosses)}</th>
                            <td className="px-4 py-3">{stat.drawCount}</td>
                            <td className="px-4 py-3">{stat.flippedEquipmentCount}</td>
                            <td className="px-4 py-3 text-ds-success-strong">{stat.bestFlipPosition ? `${stat.bestFlipPosition.position}号位 · ${formatTrialEquipmentRate(stat.bestFlipPosition.flippedEquipmentRate, stat.bestFlipPosition.equipmentReviewCount)}（${stat.bestFlipPosition.flippedEquipmentCount}/${stat.bestFlipPosition.equipmentReviewCount}）` : '—'}</td>
                            <td className="px-4 py-3">
                              <div className="flex items-center gap-2">
                                <button type="button" onClick={() => setSelectedBossKey(stat.bossKey)} className="text-ds-success-strong underline underline-offset-4">筛选</button>
                                <button type="button" aria-label={`查看 ${formatTrialBossSequence(stat.bosses)} 的各位置数据`} aria-expanded={expanded} aria-controls={panelId} onClick={() => setExpandedBossKey(expanded ? null : stat.bossKey)} className="p-1 text-muted hover:text-main"><ChevronDown className={`h-4 w-4 transition-transform ${expanded ? 'rotate-180' : ''}`} /></button>
                              </div>
                            </td>
                          </tr>
                          <tr id={panelId} hidden={!expanded}>
                            <td colSpan={5}><BossPositionMetrics stat={stat} /></td>
                          </tr>
                        </React.Fragment>
                      );
                    })}
                  </tbody>
                </table>
              </div>
              <div className="space-y-3 md:hidden">
                {filteredStats.bossEquipmentStats.map(stat => (
                  <div key={stat.bossKey} className="rounded-card border border-base p-4">
                    <div className="font-medium text-main break-words">{formatTrialBossSequence(stat.bosses)}</div>
                    <div className="mt-2 text-sm text-muted">已知牌位 {stat.drawCount} 次，翻中 {stat.flippedEquipmentCount} 次</div>
                    <button type="button" onClick={() => setSelectedBossKey(stat.bossKey)} className="mt-3 text-sm text-ds-success-strong underline underline-offset-4">筛选此组合</button>
                    <button type="button" aria-expanded={expandedBossKey === stat.bossKey} aria-controls={`${detailsId}-${stat.bossKey}`} onClick={() => setExpandedBossKey(expandedBossKey === stat.bossKey ? null : stat.bossKey)} className="ml-4 text-sm text-muted underline underline-offset-4">{expandedBossKey === stat.bossKey ? '收起牌位' : '查看牌位'}</button>
                    <div id={`${detailsId}-${stat.bossKey}`} hidden={expandedBossKey !== stat.bossKey}><BossPositionMetrics stat={stat} /></div>
                  </div>
                ))}
              </div>
            </>
          ) : displayedDrawCount === 0 || displayedTotal === 0 ? (
            <div className="rounded-card border border-dashed border-base px-4 py-10 text-center">
              <p className="text-muted">{selectedBossStats ? '此 Boss 组合没有已知牌位的翻牌' : displayedTotal === 0 ? '暂无通关记录' : '尚未记录到可靠翻牌'}</p>
              <p className="mt-1 text-sm text-muted">{selectedBossStats ? '可切到 Boss 出装备榜查看并补录未知牌位' : '通关后会自动汇总翻牌数据，已确认牌位的翻牌用于概率统计'}</p>
            </div>
          ) : (
            <>
              <div className="hidden overflow-x-auto rounded-card border border-base md:block">
                <table className="w-full text-left text-sm">
                  <thead className="bg-base/50 text-xs text-muted">
                    <tr>
                      <th scope="col" className="px-4 py-3 font-medium">位置</th>
                      <th scope="col" className="px-4 py-3 font-medium">已知牌位翻牌</th>
                      <th scope="col" className="px-4 py-3 font-medium">翻中装备</th>
                      <th scope="col" className="px-4 py-3 font-medium">翻牌装备率</th>
                      <th scope="col" className="px-4 py-3 font-medium">结果明确</th>
                      <th scope="col" className="px-4 py-3 font-medium">{selectedBossStats ? '露出次数/有效翻牌' : '露出次数/已确认翻牌'}</th>
                      <th scope="col" className="px-4 py-3 font-medium">位置露出率</th>
                    </tr>
                  </thead>
                  <tbody>
                    {displayedPositions.map(position => (
                      <tr key={`trial-flip-modal-${position.position}`} className="border-t border-base text-main">
                        <th scope="row" className="px-4 py-3 text-left font-medium">{position.position}号位</th>
                        <td className="px-4 py-3">{position.flipCount}</td>
                        <td className="px-4 py-3">{position.flippedEquipmentCount}</td>
                        <td className="px-4 py-3 font-medium text-ds-success-strong">{formatTrialEquipmentRate(position.flipEquipmentRate, position.equipmentReviewCount)}</td>
                        <td className="px-4 py-3">{position.equipmentReviewCount}</td>
                        <td className="px-4 py-3">{position.appearanceCount} / {displayedAppearanceReviews}</td>
                        <td className="px-4 py-3">{formatTrialEquipmentRate(position.appearanceRate, displayedAppearanceReviews)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
              <div className="space-y-3 md:hidden">
                {displayedPositions.map(position => (
                  <div key={`trial-flip-modal-mobile-${position.position}`} className="rounded-card border border-base p-4">
                    <div className="flex items-center justify-between gap-3">
                      <div className="font-medium text-main">{position.position}号位</div>
                      <div className="text-xs font-semibold text-ds-success-strong">翻牌装备率 {formatTrialEquipmentRate(position.flipEquipmentRate, position.equipmentReviewCount)}</div>
                    </div>
                    <div className="mt-3 grid grid-cols-2 gap-3">
                      <div className="rounded-lg bg-base/40 px-3 py-2"><div className="text-ds-xs text-muted">翻牌次数</div><div className="mt-1 font-semibold text-main">{position.flipCount}</div></div>
                      <div className="rounded-lg bg-base/40 px-3 py-2"><div className="text-ds-xs text-muted">翻中装备/结果明确</div><div className="mt-1 font-semibold text-main">{position.flippedEquipmentCount} / {position.equipmentReviewCount}</div></div>
                      <div className="rounded-lg bg-base/40 px-3 py-2"><div className="text-ds-xs text-muted">露出次数/已确认牌位</div><div className="mt-1 font-semibold text-main">{position.appearanceCount} / {displayedAppearanceReviews}</div></div>
                      <div className="rounded-lg bg-base/40 px-3 py-2"><div className="text-ds-xs text-muted">位置露出率</div><div className="mt-1 font-semibold text-main">{formatTrialEquipmentRate(position.appearanceRate, displayedAppearanceReviews)}</div></div>
                    </div>
                  </div>
                ))}
              </div>
            </>
          )}
          <p className="text-xs text-muted">翻牌装备率只计翻中装备或明确核实为空的翻牌；仅识别出牌位和未出装备截图不算明确结果。露出率只描述已记录牌面，不能把未记录的装备当作没有；Boss 和位置按各自样本统计。历史缺少 Boss、牌位或结果不会自动补齐，小样本仅供参考，不作显著性判断。</p>
        </div>
      </div>
    </div>,
    document.body
  );
};
