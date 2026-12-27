import type { TrialBossFlipAdvice, TrialPlaceRecord } from '../types';
import { formatTrialBossSequence, formatTrialEquipmentRate, getTrialBossFlipAdvice, getTrialBossSequenceKey, getTrialEquipmentAppearanceRate } from './trialFlipStats';
import { isConfirmedTrialRecord } from './trialRecordUtils';
import { trialRecordNeedsReview } from './trialReviewState';
import { toTrialProgressTimestamp } from './trialProgress';

export interface TrialFlipAdviceCandidate {
  record: TrialPlaceRecord;
  advice: TrialBossFlipAdvice;
}

const getRecordTimestamp = (record: TrialPlaceRecord): number => {
  const timestamp = toTrialProgressTimestamp(record.date);
  return timestamp === null ? Number.NEGATIVE_INFINITY : timestamp;
};

/**
 * 找出某角色最新一轮“已确认且仍需翻牌/补录”的通关记录，并给出该 Boss 组合的建议牌位。
 *
 * 只有三个 Boss 都已识别、且这一轮仍有未确定牌位时才给建议：已经翻完的轮次
 * 不再提示。计算建议时排除这一轮自身。
 */
export const getLatestTrialFlipAdviceCandidate = (
  records: readonly TrialPlaceRecord[],
  roleId: string,
): TrialFlipAdviceCandidate | null => {
  let latest: TrialPlaceRecord | null = null;
  let latestTimestamp = Number.NEGATIVE_INFINITY;

  for (const record of records) {
    if (record.roleId !== roleId) continue;
    if (!isConfirmedTrialRecord(record)) continue;
    if (!getTrialBossSequenceKey(record.bosses)) continue;
    if (!trialRecordNeedsReview(record)) continue;
    const timestamp = getRecordTimestamp(record);
    if (timestamp > latestTimestamp || (timestamp === latestTimestamp && latest !== null && record.id > latest.id)) {
      latest = record;
      latestTimestamp = timestamp;
    }
  }

  if (!latest) {
    return null;
  }

  const advice = getTrialBossFlipAdvice(records, latest.bosses, [latest.id]);
  return advice ? { record: latest, advice } : null;
};

export const formatTrialFlipAdviceText = (advice: TrialBossFlipAdvice): string => {
  const best = advice.bestEquipmentPosition;
  const position = advice.recommendedPosition;
  if (!position || !best) {
    return '当前 Boss 组合还没有可用的牌面样本，暂时算不出哪个位置出现装备概率最高';
  }
  const appearanceRate = getTrialEquipmentAppearanceRate(best, advice.drawCount);
  return `当前 Boss 组合下，第 ${position} 张出现装备概率最高：${best.appearanceCount}/${advice.drawCount} 次翻牌（${formatTrialEquipmentRate(appearanceRate, advice.drawCount)}）`;
};

export const describeTrialFlipAdvice = (advice: TrialBossFlipAdvice): string => {
  const lines = [
    `Boss 顺序：${formatTrialBossSequence(advice.bosses)}`,
    formatTrialFlipAdviceText(advice),
  ];
  if (advice.bestFlipPosition) {
    const flip = advice.bestFlipPosition;
    lines.push(`历史实际翻中率最高：第 ${flip.position} 张 ${formatTrialEquipmentRate(flip.flippedEquipmentRate, flip.equipmentReviewCount)}（${flip.flippedEquipmentCount}/${flip.equipmentReviewCount} 次翻牌结果明确）`);
  }
  lines.push('“出现装备概率”指该牌位在历史牌面里带装备的比例，不是下一次翻中的保证；依据同角色、同 Boss 顺序的已确认记录，已排除当前这一轮，样本较少时仅供参考。');
  return lines.join('\n');
};
