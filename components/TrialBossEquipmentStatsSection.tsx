import React, { useId, useState } from 'react';
import { ChevronDown } from 'lucide-react';
import { TrialBossEquipmentPositionStats, TrialBossEquipmentStats } from '../types';
import {
  formatTrialBossSequence,
  formatTrialEquipmentRate,
} from '../utils/trialFlipStats';

interface TrialBossEquipmentStatsSectionProps {
  stats: TrialBossEquipmentStats[];
  equipmentReviewedRecords: number;
  selectedBossKey?: string | null;
  onSelectBoss?: (bossKey: string | null) => void;
}

const formatFlipSummary = (position: TrialBossEquipmentPositionStats | null) =>
  position && position.equipmentReviewCount > 0
    ? `${position.position}号位 · ${formatTrialEquipmentRate(position.flippedEquipmentRate, position.equipmentReviewCount)}（${position.flippedEquipmentCount}/${position.equipmentReviewCount}）`
    : '—';

const BossPositionTable: React.FC<{ stat: TrialBossEquipmentStats }> = ({ stat }) => (
  <div className="mt-3">
    <div className="overflow-x-auto">
      <table className="w-full min-w-[620px] text-left text-sm">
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
              <th scope="row" className="px-3 py-2 text-left font-medium">{position.position}号位</th>
              <td className="px-3 py-2">{position.flipCount}</td>
              <td className="px-3 py-2">{position.flippedEquipmentCount}</td>
              <td className="px-3 py-2 font-medium text-ds-success-strong">
                {formatTrialEquipmentRate(position.flippedEquipmentRate, position.equipmentReviewCount)}
              </td>
              <td className="px-3 py-2">{position.equipmentReviewCount}</td>
              <td className="px-3 py-2">{position.appearanceCount} / {stat.drawCount}</td>
              <td className="px-3 py-2">{formatTrialEquipmentRate(position.appearanceRate, stat.drawCount)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
    <p className="mt-3 text-xs text-muted">
      翻中率以该牌位结果明确的翻牌为分母，没有明确结果的牌位显示为 — 且不参与比较；露出率以该组合下所有已知牌位的翻牌为分母。
    </p>
  </div>
);

export const TrialBossEquipmentStatsSection: React.FC<TrialBossEquipmentStatsSectionProps> = ({
  stats,
  equipmentReviewedRecords,
  selectedBossKey = null,
  onSelectBoss = () => undefined,
}) => {
  const [expandedBossKey, setExpandedBossKey] = useState<string | null>(null);
  const detailsId = useId();

  return (
    <section aria-label="Boss 出装备统计" className="rounded-card border border-base bg-surface p-4 sm:p-5">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h3 className="text-base font-semibold text-main">按 Boss 选择</h3>
          <p className="mt-1 text-sm text-muted">先选本轮三个 Boss 的顺序，再看该组合下每个牌位的出货表现。</p>
        </div>
        {selectedBossKey !== null && (
          <button
            type="button"
            onClick={() => onSelectBoss(null)}
            className="rounded-lg border border-base px-3 py-1.5 text-xs text-muted transition-colors hover:text-main"
          >
            清除 Boss 筛选
          </button>
        )}
      </div>

      {stats.length === 0 ? (
        <div className="mt-4 rounded-card border border-dashed border-base px-4 py-6 text-center text-sm text-muted">
          {equipmentReviewedRecords === 0
            ? '暂无已确认牌位的样本，尚不能选择 Boss。'
            : '暂无已确认 Boss 顺序和牌位的记录。'}
        </div>
      ) : (
        <>
          <div className="mt-4 flex flex-wrap gap-2" role="group" aria-label="按 Boss 顺序筛选">
            {stats.map(stat => {
              const isSelected = stat.bossKey === selectedBossKey;
              const isExpanded = stat.bossKey === expandedBossKey;
              const panelId = `${detailsId}-${stat.bossKey}`;
              return (
                <div key={stat.bossKey} className="max-w-full rounded-lg border border-base bg-base/40 p-1">
                  <div className="flex items-center gap-1">
                    <button
                      type="button"
                      aria-pressed={isSelected}
                      onClick={() => onSelectBoss(isSelected ? null : stat.bossKey)}
                      className={`min-w-0 max-w-full break-words rounded-md px-3 py-2 text-left text-sm font-medium transition-colors ${
                        isSelected ? 'bg-ds-success-soft text-ds-success-strong' : 'text-main hover:bg-surface'
                      }`}
                    >
                      {formatTrialBossSequence(stat.bosses)}
                    </button>
                    <button
                      type="button"
                      aria-label={`查看 ${formatTrialBossSequence(stat.bosses)} 的翻牌数据`}
                      aria-expanded={isExpanded}
                      aria-controls={panelId}
                      onClick={() => setExpandedBossKey(isExpanded ? null : stat.bossKey)}
                      className="rounded-md p-2 text-muted transition-colors hover:bg-surface hover:text-main"
                    >
                      <ChevronDown className={`h-4 w-4 transition-transform ${isExpanded ? 'rotate-180' : ''}`} aria-hidden="true" />
                    </button>
                  </div>
                  <div id={panelId} hidden={!isExpanded} className="p-4">
                    <div className="text-sm font-medium text-main break-words">{formatTrialBossSequence(stat.bosses)}</div>
                    <BossPositionTable stat={stat} />
                  </div>
                </div>
              );
            })}
          </div>

          <div className="mt-4 hidden overflow-x-auto rounded-card border border-base md:block">
            <table className="w-full text-left text-sm">
              <thead className="bg-base/50 text-xs text-muted">
                <tr>
                  <th scope="col" className="px-4 py-3 font-medium">Boss 顺序</th>
                  <th scope="col" className="px-4 py-3 font-medium">已知牌位翻牌</th>
                  <th scope="col" className="px-4 py-3 font-medium">翻中装备</th>
                  <th scope="col" className="px-4 py-3 font-medium">翻中率最高</th>
                  <th scope="col" className="px-4 py-3 font-medium">露出装备最多</th>
                </tr>
              </thead>
              <tbody>
                {stats.map(stat => (
                  <tr key={stat.bossKey} className="border-t border-base text-main">
                    <th scope="row" className="px-4 py-3 text-left font-medium break-words">
                      <button type="button" onClick={() => onSelectBoss(stat.bossKey)} className="text-left underline decoration-border underline-offset-4 hover:text-ds-success-strong">
                        {formatTrialBossSequence(stat.bosses)}
                      </button>
                    </th>
                    <td className="px-4 py-3">{stat.drawCount}</td>
                    <td className="px-4 py-3">{stat.flippedEquipmentCount}</td>
                    <td className="px-4 py-3 text-ds-success-strong">{formatFlipSummary(stat.bestFlipPosition)}</td>
                    <td className="px-4 py-3">{stat.bestEquipmentPosition ? `${stat.bestEquipmentPosition.position}号位 · ${stat.bestEquipmentPosition.appearanceCount} 次` : '—'}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>

          <div className="mt-4 space-y-3 md:hidden">
            {stats.map(stat => {
              const isSelected = stat.bossKey === selectedBossKey;
              const isExpanded = stat.bossKey === expandedBossKey;
              const panelId = `${detailsId}-${stat.bossKey}-mobile`;
              return (
                <div key={stat.bossKey} className="rounded-card border border-base p-4">
                  <button
                    type="button"
                    aria-pressed={isSelected}
                    onClick={() => onSelectBoss(isSelected ? null : stat.bossKey)}
                    className="text-left font-medium text-main break-words underline decoration-border underline-offset-4 hover:text-ds-success-strong"
                  >
                    {formatTrialBossSequence(stat.bosses)}
                  </button>
                  <div className="mt-3 flex justify-between gap-3 text-sm text-muted">
                    <span>已知牌位翻牌 {stat.drawCount} 次</span>
                    <span>翻中 {stat.flippedEquipmentCount} 次</span>
                  </div>
                  <div className="mt-3 flex flex-wrap items-center gap-2 rounded-lg bg-base/40 px-3 py-2 text-sm">
                    <span className="text-muted">翻中率最高：</span>
                    <span className="font-medium text-ds-success-strong">{formatFlipSummary(stat.bestFlipPosition)}</span>
                    <button
                      type="button"
                      aria-label={`查看 ${formatTrialBossSequence(stat.bosses)} 的翻牌数据`}
                      aria-expanded={isExpanded}
                      aria-controls={panelId}
                      onClick={() => setExpandedBossKey(isExpanded ? null : stat.bossKey)}
                      className="text-xs text-muted underline underline-offset-4"
                    >
                      {isExpanded ? '收起牌位' : '查看牌位'}
                    </button>
                  </div>
                  <div id={panelId} hidden={!isExpanded}>
                    <BossPositionTable stat={stat} />
                  </div>
                </div>
              );
            })}
          </div>

          <p className="mt-3 text-xs text-muted">
            Boss 顺序须完整且与本轮一致。历史记录缺少 Boss、牌位或结果时不参与对应比例；翻中率不作显著性检验，小样本仅供参考。
          </p>
        </>
      )}
    </section>
  );
};

