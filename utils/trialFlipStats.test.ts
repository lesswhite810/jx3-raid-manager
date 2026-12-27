import { describe, expect, it } from 'vitest';
import { TrialPlaceRecord } from '../types';
import { calculateTrialFlipStats, filterTrialFlipStatsByBoss, findTrialBossEquipmentStats, formatTrialBossSequence, formatTrialEquipmentRate, getTrialBossFlipAdvice, getTrialBossSequenceKey } from './trialFlipStats';

const createTrialRecord = (overrides: Partial<TrialPlaceRecord> = {}): TrialPlaceRecord => ({
  id: 'record-1',
  accountId: 'account-1',
  roleId: 'role-1',
  roleName: '阿试',
  server: '梦江南',
  date: Date.now(),
  layer: 10,
  bosses: ['一号', '二号', '三号'],
  card1: '',
  card2: '',
  card3: '',
  card4: '',
  card5: '',
  flippedIndex: 1,
  type: 'trial',
  ...overrides
});

describe('calculateTrialFlipStats', () => {
  it('counts flipped equipment when flipped position contains equipment', () => {
    const stats = calculateTrialFlipStats([
      createTrialRecord({
        card1: '1001',
        flippedIndex: 1
      })
    ]);

    expect(stats.totalRecords).toBe(1);
    expect(stats.positions[0]).toMatchObject({
      position: 1,
      flipCount: 1,
      flippedEquipmentCount: 1,
      appearanceCount: 1,
      flipEquipmentRate: 1,
      appearanceRate: 1
    });
  });

  it('separates flipped count from equipment appearance on other positions', () => {
    const stats = calculateTrialFlipStats([
      createTrialRecord({
        card3: '3001',
        flippedIndex: 1
      })
    ]);

    expect(stats.positions[0]).toMatchObject({
      position: 1,
      flipCount: 1,
      flippedEquipmentCount: 0,
      appearanceCount: 0,
      flipEquipmentRate: 0,
      appearanceRate: 0
    });
    expect(stats.positions[2]).toMatchObject({
      position: 3,
      flipCount: 0,
      flippedEquipmentCount: 0,
      appearanceCount: 1,
      flipEquipmentRate: 0,
      appearanceRate: 1
    });
  });

  it('aggregates mixed records across all five positions', () => {
    const stats = calculateTrialFlipStats([
      createTrialRecord({ id: '1', card1: '1001', card3: '3001', flippedIndex: 1 }),
      createTrialRecord({ id: '2', card2: '2001', flippedIndex: 2 }),
      createTrialRecord({ id: '3', card2: '2002', card5: '5001', flippedIndex: 4 })
    ]);

    expect(stats.totalRecords).toBe(3);
    expect(stats.positions[0]).toMatchObject({
      position: 1,
      flipCount: 1,
      flippedEquipmentCount: 1,
      appearanceCount: 1
    });
    expect(stats.positions[1]).toMatchObject({
      position: 2,
      flipCount: 1,
      flippedEquipmentCount: 1,
      appearanceCount: 2
    });
    expect(stats.positions[3]).toMatchObject({
      position: 4,
      flipCount: 1,
      flippedEquipmentCount: 0,
      appearanceCount: 0
    });
    expect(stats.positions[4]).toMatchObject({
      position: 5,
      appearanceCount: 1
    });
  });

  it('returns zeroed positions for empty input', () => {
    const stats = calculateTrialFlipStats([]);

    expect(stats.totalRecords).toBe(0);
    expect(stats.positions).toHaveLength(5);
    expect(stats.positions.every(position => position.flipCount === 0 && position.appearanceCount === 0)).toBe(true);
    expect(stats.bestFlipPosition).toBeNull();
    expect(stats.bestAppearancePosition).toBeNull();
    expect(stats.bossEquipmentStats).toEqual([]);
  });

  it('reads legacy snake_case card fields via shared trial record utils', () => {
    const record = {
      ...createTrialRecord({
        card1: '',
        card2: '',
        card3: '',
        card4: '',
        card5: '',
        flippedIndex: 3
      }),
      card_3: '3003',
      card_4: '4004'
    } as TrialPlaceRecord & {
      card_3?: string;
      card_4?: string;
    };

    const stats = calculateTrialFlipStats([record]);
    expect(stats.positions[2]).toMatchObject({
      position: 3,
      flipCount: 1,
      flippedEquipmentCount: 1,
      appearanceCount: 1
    });
    expect(stats.positions[3]).toMatchObject({
      position: 4,
      appearanceCount: 1
    });
  });

  it('counts equipment positions by ordered boss sequence', () => {
    const records = [
      createTrialRecord({
        id: 'boss-1',
        bosses: ['寅', '叶冬辰', '韦柔丝'],
        card2: 'equip-a',
        card4: 'equip-b',
        flippedIndex: 2
      }),
      createTrialRecord({
        id: 'boss-2',
        bosses: ['寅', '叶冬辰', '韦柔丝'],
        card2: 'equip-c',
        flippedIndex: 1
      }),
      createTrialRecord({
        id: 'boss-3',
        bosses: ['雷神', '叶冬辰', '韦柔丝'],
        card5: 'equip-d',
        flippedIndex: 5
      })
    ];

    const stats = calculateTrialFlipStats(records);
    const bossStats = findTrialBossEquipmentStats(records, ['寅', '叶冬辰', '韦柔丝']);

    expect(stats.bossEquipmentStats).toHaveLength(2);
    expect(bossStats?.totalRecords).toBe(2);
    expect(bossStats?.equipmentCount).toBe(3);
    expect(bossStats?.bestEquipmentPosition?.position).toBe(2);
    expect(bossStats?.positions.find(position => position.position === 2)?.appearanceCount).toBe(2);
  });

  it('keeps boss order as part of the grouping key', () => {
    const records = [
      createTrialRecord({
        id: 'order-1',
        bosses: ['寅', '叶冬辰', '韦柔丝'],
        card2: 'equip-a',
        flippedIndex: 2
      }),
      createTrialRecord({
        id: 'order-2',
        bosses: ['寅', '韦柔丝', '叶冬辰'],
        card3: 'equip-b',
        flippedIndex: 3
      })
    ];

    const firstOrder = findTrialBossEquipmentStats(records, ['寅', '叶冬辰', '韦柔丝']);
    const secondOrder = findTrialBossEquipmentStats(records, ['寅', '韦柔丝', '叶冬辰']);

    expect(firstOrder?.bestEquipmentPosition?.position).toBe(2);
    expect(secondOrder?.bestEquipmentPosition?.position).toBe(3);
  });

  it('keeps confirmed parent completions separate from unknown-position flip metrics', () => {
    const stats = calculateTrialFlipStats([
      createTrialRecord({ id: 'confirmed', card1: '1001', flippedIndex: 1, status: 'confirmed' }),
      createTrialRecord({ id: 'pending', card2: '2001', flippedIndex: 2, status: 'pending' }),
      createTrialRecord({ id: 'unknown-flip', card3: '3001', flippedIndex: 0, status: 'confirmed' }),
    ]);

    expect(stats.totalRecords).toBe(2);
    expect(stats.drawCount).toBe(1);
    expect(stats.knownPositionDrawCount).toBe(1);
    expect(stats.positions[0]).toMatchObject({ flipCount: 1, flippedEquipmentCount: 1, appearanceCount: 1 });
    expect(stats.positions[1]).toMatchObject({ flipCount: 0, appearanceCount: 0 });
    expect(stats.positions[2]).toMatchObject({ flipCount: 0, appearanceCount: 0 });
    expect(stats.bossEquipmentStats[0]).toMatchObject({ totalRecords: 2, equipmentCount: 1, drawCount: 1 });
  });

  it('keeps legacy manual records without equipment as confirmed no-equipment samples', () => {
    const stats = calculateTrialFlipStats([
      createTrialRecord({ id: 'auto', flippedIndex: 2 }),
      createTrialRecord({ id: 'manual-no-equipment', source: 'manual', flippedIndex: 1 }),
    ]);

    expect(stats.totalRecords).toBe(2);
    expect(stats.equipmentReviewedRecords).toBe(2);
    expect(stats.positions[0]).toMatchObject({
      flipCount: 1,
      equipmentReviewCount: 1,
      flippedEquipmentCount: 0,
      flipEquipmentRate: 0,
      appearanceRate: 0,
    });
    expect(stats.positions[1]).toMatchObject({
      flipCount: 1,
      equipmentReviewCount: 0,
      flipEquipmentRate: 0,
    });
    expect(stats.bestFlipPosition?.position).toBe(1);
  });

  it('counts one completion with multiple reliable draws without double-counting parent cards', () => {
    const record = {
      ...createTrialRecord({
        source: 'auto',
        flippedIndex: 5,
        card5: 'parent-card-must-not-be-counted',
      }),
      draws: [
        {
          card1: '', card2: '', card3: '', card4: '', card5: '',
          flippedIndex: 0,
        },
        {
          card1: '', card2: 'second-draw-selected', card3: '', card4: '', card5: '',
          flippedIndex: 2,
        },
        {
          card1: '', card2: 'third-draw-observed-only', card3: '', card4: '', card5: '',
          flippedIndex: 2,
        },
        {
          card1: '', card2: '', card3: '', card4: '', card5: 'fourth-draw-other-position',
          flippedIndex: 4,
        },
      ],
    } as TrialPlaceRecord & { draws: Array<{
      card1: string; card2: string; card3: string; card4: string; card5: string;
      flippedIndex: number;
    }> };

    const stats = calculateTrialFlipStats([record]);

    expect(stats.totalRecords).toBe(1);
    expect(stats.drawCount).toBe(4);
    expect(stats.knownPositionDrawCount).toBe(3);
    expect(stats.equipmentReviewedRecords).toBe(3);
    expect(stats.positions[1]).toMatchObject({
      flipCount: 2,
      equipmentReviewCount: 2,
      flippedEquipmentCount: 2,
      appearanceCount: 2,
    });
    expect(stats.positions[3]).toMatchObject({
      flipCount: 1,
      equipmentReviewCount: 0,
      flippedEquipmentCount: 0,
      appearanceCount: 0,
    });
    expect(stats.positions[4]).toMatchObject({ appearanceCount: 1 });
    expect(stats.positions[4].appearanceCount).not.toBe(2);
    expect(stats.bossEquipmentStats[0]).toMatchObject({ totalRecords: 1, equipmentCount: 3, drawCount: 3, reviewedOutcomeCount: 2 });
  });

  it('does not double-count unassigned manual draws when automatic receipts exist in the same round', () => {
    const record = {
      ...createTrialRecord({ source: 'auto', flippedIndex: 0 }),
      draws: [
        {
          card1: 'manual-card', card2: '', card3: '', card4: '', card5: '',
          flippedIndex: 1, source: 'manual' as const,
        },
        {
          card1: '', card2: 'auto-card', card3: '', card4: '', card5: '',
          flippedIndex: 2, source: 'auto' as const,
        },
      ],
    } as TrialPlaceRecord & { draws: Array<{
      card1: string; card2: string; card3: string; card4: string; card5: string;
      flippedIndex: number; source: 'manual' | 'auto';
    }> };

    const stats = calculateTrialFlipStats([record]);
    expect(stats.totalRecords).toBe(1);
    expect(stats.drawCount).toBe(1);
    expect(stats.knownPositionDrawCount).toBe(1);
    expect(stats.equipmentReviewedRecords).toBe(1);
    expect(stats.positions[0]).toMatchObject({ flipCount: 0, appearanceCount: 0 });
    expect(stats.positions[1]).toMatchObject({ flipCount: 1, flippedEquipmentCount: 1, appearanceCount: 1 });
  });

  it('keeps old manual single-card statistics when the migrated draw array is empty', () => {
    const record = {
      ...createTrialRecord({ source: 'manual', flippedIndex: 1, card1: 'legacy-manual-card' }),
      draws: [],
    } as TrialPlaceRecord & { draws: unknown[] };

    const stats = calculateTrialFlipStats([record]);
    expect(stats.totalRecords).toBe(1);
    expect(stats.drawCount).toBe(1);
    expect(stats.knownPositionDrawCount).toBe(1);
    expect(stats.positions[0]).toMatchObject({ flipCount: 1, appearanceCount: 1 });
  });

  it('keeps a historical automatic single-card record when its draw array is empty', () => {
    const record = {
      ...createTrialRecord({ source: 'auto', flippedIndex: 2, card2: 'stale-parent-card' }),
      draws: [],
    } as TrialPlaceRecord & { draws: unknown[] };

    const stats = calculateTrialFlipStats([record]);
    expect(stats.totalRecords).toBe(1);
    expect(stats.drawCount).toBe(1);
    expect(stats.knownPositionDrawCount).toBe(1);
    expect(stats.equipmentReviewedRecords).toBe(1);
    expect(stats.positions[1]).toMatchObject({ flipCount: 1, appearanceCount: 1 });
  });

  it('uses confirmed no-equipment outcomes but excludes only-identified automatic draws from the flip rate', () => {
    const stats = calculateTrialFlipStats([
      { ...createTrialRecord({ id: 'auto-no-evidence', source: 'auto', flippedIndex: 1 }), draws: [
        { id: 'only-position', sourceKey: 'only-position', sequence: 1, receiptTime: 1, rewardItems: [], flippedIndex: 1, card1: '', card2: '', card3: '', card4: '', card5: '' },
      ] },
      createTrialRecord({ id: 'manual-no-equipment', source: 'manual', flippedIndex: 1 }),
      createTrialRecord({ id: 'auto-hit', source: 'auto', card1: 'equip-1', flippedIndex: 1 }),
    ]);
    const boss = stats.bossEquipmentStats[0];
    expect(stats.positions[0]).toMatchObject({ flipCount: 3, equipmentReviewCount: 2, flippedEquipmentCount: 1, flipEquipmentRate: 0.5, appearanceCount: 1, appearanceRate: 1 / 3 });
    expect(stats.positions[1]).toMatchObject({ flipCount: 0, equipmentReviewCount: 0, flipEquipmentRate: 0, appearanceCount: 0 });
    expect(boss).toMatchObject({ totalRecords: 3, drawCount: 3, reviewedOutcomeCount: 2, flippedEquipmentCount: 1 });
    // 每个牌位用自己的“结果明确”次数作分母，2 号位没有任何明确结果，不能因为 0/0 被当成 0%。
    expect(boss.positions[0]).toMatchObject({ flipCount: 3, equipmentReviewCount: 2, flippedEquipmentCount: 1, flippedEquipmentRate: 0.5 });
    expect(boss.positions[1]).toMatchObject({ flipCount: 0, equipmentReviewCount: 0, flippedEquipmentRate: 0 });
    expect(boss.bestFlipPosition?.position).toBe(1);
    expect(boss.bestEquipmentPosition?.position).toBe(1);
  });

  it('does not create a zero-percent opportunity from appearance-only samples', () => {
    const stats = calculateTrialFlipStats([createTrialRecord({ card5: 'equip-5', flippedIndex: 1 })]);
    expect(stats.bestFlipPosition).toBeNull();
    expect(stats.bestAppearancePosition?.position).toBe(5);
    expect(stats.bossEquipmentStats[0].bestFlipPosition).toBeNull();
    expect(stats.bossEquipmentStats[0].positions[4]).toMatchObject({ flipCount: 0, flippedEquipmentCount: 0, appearanceCount: 1 });
  });

  it('ranks by actual outcomes and does not double count multiple draws or accidentally handle unknown bosses', () => {
    const records = [
      createTrialRecord({ id: 'multi', bosses: ['甲', '乙', '丙'], source: 'auto', card1: 'parent-card', flippedIndex: 4, draws: [
        { id: 'd1', sourceKey: 'd1', sequence: 1, receiptTime: 1, rewardItems: [], flippedIndex: 1, card1: 'hit-1', card2: '', card3: '', card4: '', card5: '' },
        { id: 'd2', sourceKey: 'd2', sequence: 2, receiptTime: 2, rewardItems: [], flippedIndex: 2, card1: '', card2: '', card3: '', card4: '', card5: 'appearance-5' },
        { id: 'd3', sourceKey: 'd3', sequence: 3, receiptTime: 3, rewardItems: [], flippedIndex: 5, card1: '', card2: '', card3: '', card4: '', card5: 'hit-5' },
      ] }),
      createTrialRecord({ id: 'other', bosses: ['乙', '甲', '丙'], card2: 'hit-2', flippedIndex: 2 }),
      createTrialRecord({ id: 'unknown', bosses: ['', '甲', '丙'], card1: 'hit-1', flippedIndex: 1 }),
    ];
    const stats = calculateTrialFlipStats(records);
    const key = getTrialBossSequenceKey(['甲', '乙', '丙'])!;
    expect(key).not.toBeNull();
    expect(stats.totalRecords).toBe(3);
    expect(stats.positions[1]).toMatchObject({ flipCount: 2, equipmentReviewCount: 1, flippedEquipmentCount: 1, appearanceCount: 1, flipEquipmentRate: 1 });
    expect(stats.bestFlipPosition?.position).toBe(1);
    expect(stats.bossEquipmentStats[0].bosses).toEqual(['甲', '乙', '丙']);
    expect(filterTrialFlipStatsByBoss(records, key)).toMatchObject({
      totalRecords: 1, drawCount: 3,
      positions: [
        { flipCount: 1, flippedEquipmentCount: 1, appearanceCount: 1 },
        { flipCount: 1, flippedEquipmentCount: 0, appearanceCount: 0 },
        { flipCount: 0, appearanceCount: 0 },
        { flipCount: 0, appearanceCount: 0 },
        { flipCount: 1, flippedEquipmentCount: 1, appearanceCount: 2 },
      ],
    });
    expect(filterTrialFlipStatsByBoss(records, null).totalRecords).toBe(3);
    // 缺少 Boss 的记录不会按顺序被猜进任何组合。
    expect(getTrialBossSequenceKey(['', '甲', '丙'])).toBeNull();
    expect(stats.bossEquipmentStats).toHaveLength(2);
    expect(stats.bossEquipmentStats.every(item => item.bosses.every(Boolean))).toBe(true);
    expect(filterTrialFlipStatsByBoss(records, '甲\u001f乙\u001f丙').bossEquipmentStats).toHaveLength(1);
  });

  it('keeps per-position reviewed outcomes separate from their observation counts', () => {
    const stats = calculateTrialFlipStats([
      createTrialRecord({ id: 'hit-1', card1: 'equip-1', flippedIndex: 1 }),
      createTrialRecord({ id: 'hit-2', card2: 'equip-2', flippedIndex: 2 }),
      { ...createTrialRecord({ id: 'empty-draw', source: 'auto', card1: '', flippedIndex: 1 }), draws: [
        { id: 'd1', sourceKey: 'd1', sequence: 1, receiptTime: 1, rewardItems: [], card1: '', card2: '', card3: '', card4: '', card5: '', source: 'auto', flippedIndex: 1 },
        { id: 'd2', sourceKey: 'd2', sequence: 2, receiptTime: 2, rewardItems: [], card1: '', card2: '', card3: '', card4: '', card5: '', source: 'auto', flippedIndex: 1 },
      ] },
    ]);
    expect(stats.positions[0]).toMatchObject({ flipCount: 3, equipmentReviewCount: 1, flippedEquipmentCount: 1, flipEquipmentRate: 1, appearanceCount: 1, appearanceRate: 1 / 4 });
    expect(stats.positions[1]).toMatchObject({ flipCount: 1, equipmentReviewCount: 1, flippedEquipmentCount: 1, flipEquipmentRate: 1 });
    expect(stats.bestFlipPosition?.position).toBe(1);
    const boss = stats.bossEquipmentStats[0];
    expect(boss.positions[0]).toMatchObject({ flipCount: 3, equipmentReviewCount: 1, flippedEquipmentCount: 1, flippedEquipmentRate: 1 });
    expect(boss.positions[1]).toMatchObject({ flipCount: 1, equipmentReviewCount: 1, flippedEquipmentCount: 1, flippedEquipmentRate: 1 });
    expect(boss.positions[2]).toMatchObject({ flipCount: 0, equipmentReviewCount: 0, flippedEquipmentRate: 0 });
    expect(boss.bestFlipPosition?.position).toBe(1);
  });

  it('lists groups without equipment and groups with only identified draws for filtering', () => {
    const records = [
      createTrialRecord({ id: 'miss', bosses: ['甲', '乙', '丙'], flippedIndex: 1, source: 'manual' }),
      createTrialRecord({ id: 'hit', bosses: ['甲', '丙', '乙'], card3: 'equip-3', flippedIndex: 3 }),
      createTrialRecord({ id: 'unobserved', bosses: ['丙', '乙', '甲'], flippedIndex: 4 }),
    ];
    const stats = calculateTrialFlipStats(records);
    expect(stats.bossEquipmentStats).toHaveLength(3);
    const noEquipment = stats.bossEquipmentStats.find(item => item.bosses[0] === '甲' && item.bosses[2] === '丙');
    expect(noEquipment).toMatchObject({ totalRecords: 1, drawCount: 1, reviewedOutcomeCount: 1, flippedEquipmentCount: 0, equipmentCount: 0 });
    expect(noEquipment?.bestFlipPosition?.position).toBe(1);
    expect(noEquipment?.bestEquipmentPosition).toBeNull();
    const unobserved = stats.bossEquipmentStats.find(item => item.bosses[0] === '丙');
    expect(unobserved?.bestFlipPosition).toBeNull();
    const noDataKey = getTrialBossSequenceKey(['乙', '甲', '丙'])!;
    expect(filterTrialFlipStatsByBoss(records, noDataKey)).toMatchObject({ totalRecords: 0, drawCount: 0, bossEquipmentStats: [] });
    expect(filterTrialFlipStatsByBoss(records, unobserved!.bossKey)).toMatchObject({ totalRecords: 1, knownPositionDrawCount: 1 });
  });

  it('prefers reviewed misses over positions with no reviewed outcome, and formats rates accurately', () => {
    const stats = calculateTrialFlipStats([
      createTrialRecord({ id: 'miss-1', flippedIndex: 1, source: 'manual' }),
      createTrialRecord({ id: 'unreviewed-2', flippedIndex: 2, source: 'auto' }),
      createTrialRecord({ id: 'miss-3', flippedIndex: 3, source: 'manual' }),
      createTrialRecord({ id: 'auto-hit-unrecorded', card1: 'equip-1', flippedIndex: 1, source: 'auto' }),
    ]);
    expect(stats.bestFlipPosition?.position).toBe(1);
    expect(stats.bossEquipmentStats[0].bestFlipPosition?.position).toBe(1);
    expect(formatTrialEquipmentRate(0, 0)).toBe('—');
    expect(formatTrialEquipmentRate(1 / 3, 3)).toBe('33.3%');
    expect(formatTrialBossSequence(['寅', '叶冬辰', '韦柔丝'])).toBe('1.寅  2.叶冬辰  3.韦柔丝');
  });

  it('counts manually cleared and automatic positive positions only when no manual draws preempt them', () => {
    const stats = calculateTrialFlipStats([
      { ...createTrialRecord({ id: 'cleared', source: 'auto', card1: '', flippedIndex: 1 }), draws: [
        { id: 'cleared-draw', sourceKey: 'cleared-draw', sequence: 1, receiptTime: 1, rewardItems: [], card1: '', card2: '', card3: '', card4: '', card5: '', flippedIndex: 1, source: 'auto', manualEquipmentCardIndexes: [1] },
        { id: 'positive-draw', sourceKey: 'positive-draw', sequence: 2, receiptTime: 2, rewardItems: [], card1: '', card2: 'equip-2', card3: '', card4: '', card5: '', flippedIndex: 2, source: 'auto', manualEquipmentCardIndexes: [2] },
      ] },
      { ...createTrialRecord({ id: 'mixed-source', source: 'auto', card3: 'parent-card', flippedIndex: 3 }), draws: [
        { id: 'manual-source', sourceKey: 'manual-source', sequence: 1, receiptTime: 1, rewardItems: [], card1: '', card2: '', card3: 'manual-card', card4: '', card5: '', flippedIndex: 3, source: 'manual' },
        { id: 'automatic-source', sourceKey: 'automatic-source', sequence: 2, receiptTime: 2, rewardItems: [], card1: '', card2: '', card3: 'auto-card', card4: '', card5: '', flippedIndex: 3, source: 'auto' },
      ] },
    ]);
    expect(stats.positions[0]).toMatchObject({ flipCount: 1, equipmentReviewCount: 1, flippedEquipmentCount: 0 });
    expect(stats.positions[1]).toMatchObject({ flipCount: 1, equipmentReviewCount: 1, flippedEquipmentCount: 1 });
    expect(stats.positions[2]).toMatchObject({ flipCount: 1, equipmentReviewCount: 1, flippedEquipmentCount: 1 });
    expect(stats.totalRecords).toBe(2);
    expect(stats.equipmentReviewedRecords).toBe(3);
    expect(stats.bossEquipmentStats[0]).toMatchObject({ totalRecords: 2, drawCount: 3, reviewedOutcomeCount: 3, flippedEquipmentCount: 2 });
  });

  it('recommends the position where equipment appears most often for the same boss order', () => {
    const records = [
      createTrialRecord({ id: 'history-1', card1: 'equip-1', card3: 'equip-3', flippedIndex: 1 }),
      createTrialRecord({ id: 'history-2', card3: 'equip-3b', card1: 'equip-1', flippedIndex: 2 }),
      createTrialRecord({ id: 'history-3', card3: 'equip-3c', flippedIndex: 4 }),
      createTrialRecord({ id: 'other-boss', bosses: ['丙', '乙', '甲'], card5: 'equip-5', flippedIndex: 5 }),
    ];

    const advice = getTrialBossFlipAdvice(records, ['一号', '二号', '三号']);
    expect(advice).not.toBeNull();
    expect(advice?.recommendedPosition).toBe(3);
    expect(advice?.bestEquipmentPosition).toMatchObject({
      position: 3,
      appearanceCount: 3,
      appearanceRate: 1,
    });
    expect(advice?.sampleRecordCount).toBe(3);
    // 翻中率最高的位置单独保留，供界面同时解释两个口径。
    expect(advice?.bestFlipPosition).toBeTruthy();
  });

  it('excludes the current run from its own advice', () => {
    const records = [
      createTrialRecord({ id: 'history-1', card2: 'equip-2', flippedIndex: 2 }),
      createTrialRecord({ id: 'history-2', card2: 'equip-2b', flippedIndex: 3 }),
      createTrialRecord({ id: 'current', card1: 'equip-1', flippedIndex: 1 }),
    ];

    expect(getTrialBossFlipAdvice(records, ['一号', '二号', '三号'])?.recommendedPosition).toBe(2);
    expect(getTrialBossFlipAdvice(records, ['一号', '二号', '三号'], ['current'])?.recommendedPosition).toBe(2);
    expect(getTrialBossFlipAdvice(records, ['一号', '二号', '三号'], ['history-1', 'history-2'])?.recommendedPosition).toBe(1);
    expect(getTrialBossFlipAdvice(records, ['一号', '二号', '三号'], ['history-1', 'history-2', 'current']))
      .toMatchObject({ drawCount: 0, recommendedPosition: null, bestEquipmentPosition: null, bestFlipPosition: null });
  });

  it('returns no suggestion when any boss is unknown or there is no sample', () => {
    const records = [createTrialRecord({ id: 'history', card2: 'equip-2', flippedIndex: 2 })];

    expect(getTrialBossFlipAdvice(records, ['一号', '二号', ''])).toBeNull();
    expect(getTrialBossFlipAdvice(records, ['一号', '二号', '三号', '四号'])).toBeNull();
    expect(getTrialBossFlipAdvice(records, ['戊', '己', '庚'])).toMatchObject({
      recommendedPosition: null,
      sampleRecordCount: 0,
      drawCount: 0,
    });
  });

  it('does not treat unconfirmed records as advice samples', () => {
    const records = [
      createTrialRecord({ id: 'pending', status: 'pending', card1: 'equip-1', flippedIndex: 1 }),
      createTrialRecord({ id: 'confirmed', card4: 'equip-4', flippedIndex: 4 }),
    ];

    const advice = getTrialBossFlipAdvice(records, ['一号', '二号', '三号']);
    expect(advice?.sampleRecordCount).toBe(1);
    expect(advice?.recommendedPosition).toBe(4);
  });
});
