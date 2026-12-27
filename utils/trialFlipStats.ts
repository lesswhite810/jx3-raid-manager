import {
  TrialBossFlipAdvice,
  TrialBossEquipmentPositionStats,
  TrialBossEquipmentStats,
  TrialFlipPositionStats,
  TrialFlipStatsSummary,
  TrialPlaceRecord
} from '../types';
import {
  getTrialCardEquipmentId,
  getTrialRecordFlipSamples,
  getTrialRecordEquipmentEntries,
  hasRecordedTrialFlipSample,
  isConfirmedTrialRecord,
  isTrialFlipSampleEquipmentAppearanceReviewed,
  isTrialFlipSampleEquipmentOutcomeReviewed,
} from './trialRecordUtils';

const TRIAL_POSITIONS = [1, 2, 3, 4, 5] as const;
const TRIAL_BOSS_KEY_SEPARATOR = '\u001f';

const createEmptyPositionStats = (position: number): TrialFlipPositionStats => ({
  position,
  flipCount: 0,
  equipmentReviewCount: 0,
  flippedEquipmentCount: 0,
  appearanceCount: 0,
  flipEquipmentRate: 0,
  appearanceRate: 0
});

const createEmptyBossPositionStats = (position: number): TrialBossEquipmentPositionStats => ({
  position,
  flipCount: 0,
  equipmentReviewCount: 0,
  flippedEquipmentCount: 0,
  flippedEquipmentRate: 0,
  appearanceCount: 0,
  appearanceRate: 0
});

const createEmptyBossEquipmentStats = (
  bossKey: string,
  bosses: [string, string, string]
): TrialBossEquipmentStats => ({
  bossKey,
  bosses,
  totalRecords: 0,
  drawCount: 0,
  reviewedOutcomeCount: 0,
  flippedEquipmentCount: 0,
  equipmentCount: 0,
  positions: TRIAL_POSITIONS.map(position => createEmptyBossPositionStats(position)),
  bestEquipmentPosition: null,
  bestFlipPosition: null
});

export const normalizeTrialBossSequence = (
  bosses: readonly string[] | undefined
): [string, string, string] | null => {
  if (!bosses || bosses.length !== 3) {
    return null;
  }

  const normalized = bosses.map(boss => typeof boss === 'string' ? boss.trim() : '');
  return normalized.every(Boolean) ? normalized as [string, string, string] : null;
};

export const getTrialBossSequenceKey = (bosses: readonly string[] | undefined): string | null => {
  const normalized = normalizeTrialBossSequence(bosses);
  return normalized ? normalized.join(TRIAL_BOSS_KEY_SEPARATOR) : null;
};

export const formatTrialBossSequence = (bosses: readonly [string, string, string]) =>
  bosses.map((boss, index) => `${index + 1}.${boss}`).join('  ');

export const formatTrialEquipmentRate = (rate: number, denominator: number) =>
  denominator > 0 ? `${(rate * 100).toFixed(1)}%` : '—';

/** 牌位出现装备的比例：该位置带装备的牌面次数 / 该牌位被看见的次数。 */
export const getTrialEquipmentAppearanceRate = (
  position: TrialBossEquipmentPositionStats,
  drawCount: number,
) => drawCount > 0 ? position.appearanceCount / drawCount : 0;

const isOutcomeReviewed = (
  sample: Parameters<typeof isTrialFlipSampleEquipmentOutcomeReviewed>[0],
  isLegacyManual: boolean,
): boolean => isTrialFlipSampleEquipmentOutcomeReviewed(sample)
  || (isLegacyManual && !getTrialCardEquipmentId(sample, sample.flippedIndex));

const isBetterRate = (
  candidate: number,
  candidateCount: number,
  candidatePosition: number,
  bestRate: number,
  bestCount: number,
  bestPosition: number,
): boolean => candidate > bestRate
  || (candidate === bestRate && candidateCount > bestCount)
  || (candidate === bestRate && candidateCount === bestCount && candidatePosition < bestPosition);

export const calculateTrialFlipStats = (records: TrialPlaceRecord[]): TrialFlipStatsSummary => {
  const positions = TRIAL_POSITIONS.map(position => createEmptyPositionStats(position));
  const statsMap = new Map<number, TrialFlipPositionStats>(positions.map(item => [item.position, item]));
  const bossEquipmentStatsMap = new Map<string, TrialBossEquipmentStats>();
  const confirmedRecordCounts = new Map<string, number>();

  const confirmedRecords = records.filter(isConfirmedTrialRecord);
  confirmedRecords.forEach(record => {
    const bossKey = getTrialBossSequenceKey(record.bosses);
    if (bossKey) {
      confirmedRecordCounts.set(bossKey, (confirmedRecordCounts.get(bossKey) ?? 0) + 1);
    }
  });
  const flipSamples = confirmedRecords.flatMap(record => (
    getTrialRecordFlipSamples(record).map(sample => ({
      record,
      sample,
      isLegacyManual: record.source === 'manual' && !(record.draws && record.draws.length > 0),
    }))
  ));
  const knownPositionSamples = flipSamples.filter(({ sample }) => hasRecordedTrialFlipSample(sample));
  const equipmentReviewedRecords = knownPositionSamples.filter(({ sample }) => (
    isTrialFlipSampleEquipmentAppearanceReviewed(sample)
  )).length;

  const getOrCreateBossEquipmentStats = (bossSequence: [string, string, string]): TrialBossEquipmentStats => {
    const bossKey = bossSequence.join(TRIAL_BOSS_KEY_SEPARATOR);
    const existing = bossEquipmentStatsMap.get(bossKey);
    if (existing) {
      return existing;
    }

    const created = createEmptyBossEquipmentStats(bossKey, bossSequence);
    created.totalRecords = confirmedRecordCounts.get(bossKey) ?? 0;
    bossEquipmentStatsMap.set(bossKey, created);
    return created;
  };

  knownPositionSamples.forEach(({ record, sample, isLegacyManual }) => {
    const outcomeReviewed = isOutcomeReviewed(sample, isLegacyManual);
    const equipmentId = outcomeReviewed ? getTrialCardEquipmentId(sample, sample.flippedIndex) : '';
    const flippedStats = statsMap.get(sample.flippedIndex);
    if (flippedStats) {
      flippedStats.flipCount += 1;
      flippedStats.equipmentReviewCount += outcomeReviewed ? 1 : 0;
      if (equipmentId) {
        flippedStats.flippedEquipmentCount += 1;
      }
    }

    const bossSequence = normalizeTrialBossSequence(record.bosses);
    const bossEquipmentStats = bossSequence ? getOrCreateBossEquipmentStats(bossSequence) : null;
    const flippedBossPosition = bossEquipmentStats?.positions.find(item => item.position === sample.flippedIndex);
    if (bossEquipmentStats && flippedBossPosition) {
      bossEquipmentStats.drawCount += 1;
      flippedBossPosition.flipCount += 1;
      flippedBossPosition.equipmentReviewCount += outcomeReviewed ? 1 : 0;
      if (outcomeReviewed) {
        bossEquipmentStats.reviewedOutcomeCount += 1;
      }
      if (equipmentId) {
        bossEquipmentStats.flippedEquipmentCount += 1;
        flippedBossPosition.flippedEquipmentCount += 1;
      }
    }

    // 未确认牌位的样本不计入装备出现统计（当前不存在待确认态，此守卫保留给历史数据）。
    if (!isTrialFlipSampleEquipmentAppearanceReviewed(sample)) {
      return;
    }

    getTrialRecordEquipmentEntries(sample).forEach(entry => {
      const positionStats = statsMap.get(entry.cardIndex);
      if (positionStats) {
        positionStats.appearanceCount += 1;
      }
      if (!bossEquipmentStats) {
        return;
      }
      const bossPositionStats = bossEquipmentStats.positions.find(item => item.position === entry.cardIndex);
      if (bossPositionStats) {
        bossPositionStats.appearanceCount += 1;
        bossEquipmentStats.equipmentCount += 1;
      }
    });
  });

  const totalRecords = confirmedRecords.length;
  positions.forEach(positionStats => {
    positionStats.flipEquipmentRate =
      positionStats.equipmentReviewCount > 0
        ? positionStats.flippedEquipmentCount / positionStats.equipmentReviewCount
        : 0;
    positionStats.appearanceRate =
      equipmentReviewedRecords > 0
        ? positionStats.appearanceCount / equipmentReviewedRecords
        : 0;
  });

  const bestFlipPosition = positions.reduce<TrialFlipPositionStats | null>((best, candidate) => {
    if (candidate.equipmentReviewCount === 0) {
      return best;
    }
    if (!best) return candidate;
    if (!isBetterRate(candidate.flipEquipmentRate, candidate.equipmentReviewCount, candidate.position,
      best.flipEquipmentRate, best.equipmentReviewCount, best.position)) return best;
    return candidate;
  }, null);

  const bestAppearancePosition = positions.reduce<TrialFlipPositionStats | null>((best, current) => {
    if (current.appearanceCount === 0) {
      return best;
    }
    if (!best || current.appearanceRate > best.appearanceRate) {
      return current;
    }
    if (best && current.appearanceRate === best.appearanceRate
      && (current.appearanceCount > best.appearanceCount
        || (current.appearanceCount === best.appearanceCount && current.position < best.position))) {
      return current;
    }
    return best;
  }, null);

  const bossEquipmentStats: TrialBossEquipmentStats[] = [];
  bossEquipmentStatsMap.forEach(item => {
    item.positions.forEach(positionStats => {
      positionStats.appearanceRate = item.drawCount > 0
        ? positionStats.appearanceCount / item.drawCount
        : 0;
      positionStats.flippedEquipmentRate = positionStats.equipmentReviewCount > 0
        ? positionStats.flippedEquipmentCount / positionStats.equipmentReviewCount
        : 0;
    });

    item.bestEquipmentPosition = item.positions.reduce<TrialBossEquipmentPositionStats | null>((best, candidate) => {
      if (candidate.appearanceCount === 0) {
        return best;
      }
      if (!best) return candidate;
      if (!isBetterRate(candidate.appearanceRate, candidate.appearanceCount, candidate.position,
        best.appearanceRate, best.appearanceCount, best.position)) return best;
      return candidate;
    }, null);

    // 只有结果明确的牌位才能成为“更容易出货”的候选，避免把完全没有核实过的牌位算成 0%。
    item.bestFlipPosition = item.positions.reduce<TrialBossEquipmentPositionStats | null>((best, candidate) => {
      if (candidate.equipmentReviewCount === 0) {
        return best;
      }
      if (!best) return candidate;
      if (!isBetterRate(candidate.flippedEquipmentRate, candidate.equipmentReviewCount, candidate.position,
        best.flippedEquipmentRate, best.equipmentReviewCount, best.position)) return best;
      return candidate;
    }, null);

    bossEquipmentStats.push(item);
  });
  bossEquipmentStats.sort((a, b) => {
    if (a.drawCount !== b.drawCount) {
      return b.drawCount - a.drawCount;
    }
    if (a.equipmentCount !== b.equipmentCount) {
      return b.equipmentCount - a.equipmentCount;
    }
    return a.bosses.join('').localeCompare(b.bosses.join(''), 'zh-CN');
  });

  return {
    totalRecords,
    drawCount: flipSamples.length,
    knownPositionDrawCount: knownPositionSamples.length,
    equipmentReviewedRecords,
    positions,
    bestFlipPosition,
    bestAppearancePosition,
    bossEquipmentStats
  };
};

export const filterTrialFlipStatsByBoss = (
  records: TrialPlaceRecord[],
  bossKey: string | null,
): TrialFlipStatsSummary => {
  return bossKey === null ? calculateTrialFlipStats(records) : calculateTrialFlipStats(records.filter(record => (
    getTrialBossSequenceKey(record.bosses) === bossKey
  )));
};

export const findTrialBossEquipmentStats = (
  records: readonly TrialPlaceRecord[],
  bosses: readonly string[]
): TrialBossEquipmentStats | null => {
  const bossKey = getTrialBossSequenceKey(bosses);
  if (!bossKey) {
    return null;
  }

  return calculateTrialFlipStats([...records]).bossEquipmentStats.find(item => item.bossKey === bossKey) || null;
};

/**
 * 给出某组三关 Boss 下建议先翻的牌位。
 *
 * 用“牌面出现率最高的位置”而不是“翻中率最高的位置”：翻中率只统计已经
 * 被翻过的位置，之前的选择偏差会让某个位置天然样本更多。排除当前这一轮，
 * 避免刚扫描到的记录参加自己的建议计算。
 */
export const getTrialBossFlipAdvice = (
  records: readonly TrialPlaceRecord[],
  bosses: readonly string[],
  excludedRecordIds: readonly string[] = [],
): TrialBossFlipAdvice | null => {
  const bossKey = getTrialBossSequenceKey(bosses);
  const normalizedBosses = normalizeTrialBossSequence(bosses);
  if (!bossKey || !normalizedBosses) {
    return null;
  }

  const excluded = new Set(excludedRecordIds);
  const stats = findTrialBossEquipmentStats(
    records.filter(record => !excluded.has(record.id)),
    bosses,
  );
  if (!stats) {
    return {
      bossKey,
      bosses: normalizedBosses,
      sampleRecordCount: 0,
      drawCount: 0,
      recommendedPosition: null,
      bestEquipmentPosition: null,
      bestFlipPosition: null,
    };
  }

  // 参与建议的比较口径：牌面出现比例，而不是已翻中比例。
  const bestEquipmentPosition = stats.bestEquipmentPosition;
  const recommendedPosition = bestEquipmentPosition && bestEquipmentPosition.appearanceCount > 0
    ? bestEquipmentPosition.position
    : null;
  return {
    bossKey,
    bosses: normalizedBosses,
    sampleRecordCount: stats.totalRecords,
    drawCount: stats.drawCount,
    recommendedPosition,
    bestEquipmentPosition,
    bestFlipPosition: stats.bestFlipPosition,
  };
};
