import { describe, expect, it } from 'vitest';
import type { TrialPlaceRecord } from '../types';
import { formatTrialFlipAdviceText, getLatestTrialFlipAdviceCandidate } from './trialFlipAdvice';

const createRecord = (overrides: Partial<TrialPlaceRecord> = {}): TrialPlaceRecord => ({
  id: 'record-1',
  accountId: 'account-1',
  roleId: 'role-1',
  roleName: '阿试',
  server: '梦江南',
  date: 1_800_000_000_000,
  layer: 10,
  bosses: ['一号', '二号', '三号'],
  card1: '',
  card2: '',
  card3: '',
  card4: '',
  card5: '',
  flippedIndex: 0,
  type: 'trial',
  source: 'auto',
  status: 'confirmed',
  draws: [],
  ...overrides,
});

describe('getLatestTrialFlipAdviceCandidate', () => {
  it('gives advice for the latest confirmed run when all bosses are known and draws are unresolved', () => {
    const records = [
      createRecord({ id: 'history', card3: 'equip-3', flippedIndex: 1, draws: [
        { id: 'd0', sourceKey: 'd0', sequence: 1, receiptTime: 1, rewardItems: [], flippedIndex: 1, card1: '', card2: '', card3: 'equip-3', card4: '', card5: '' },
      ] }),
      createRecord({ id: 'current', date: 1_800_000_100_000, draws: [
        { id: 'd1', sourceKey: 'd1', sequence: 1, receiptTime: 2, rewardItems: [], flippedIndex: 0, card1: '', card2: '', card3: '', card4: '', card5: '' },
      ] }),
    ];

    const candidate = getLatestTrialFlipAdviceCandidate(records, 'role-1');
    expect(candidate?.record.id).toBe('current');
    expect(candidate?.advice.recommendedPosition).toBe(3);
    expect(formatTrialFlipAdviceText(candidate!.advice))
      .toBe('当前 Boss 组合下，第 3 张出现装备概率最高：1/1 次翻牌（100.0%）');
  });

  it('skips records with missing bosses or already resolved draws', () => {
    const records = [
      createRecord({ id: 'missing-boss', bosses: ['', '二号', '三号'], draws: [
        { id: 'd1', sourceKey: 'd1', sequence: 1, receiptTime: 1, rewardItems: [], flippedIndex: 0, card1: '', card2: '', card3: '', card4: '', card5: '' },
      ] }),
      createRecord({ id: 'resolved', draws: [
        { id: 'd2', sourceKey: 'd2', sequence: 1, receiptTime: 1, rewardItems: [], flippedIndex: 2, card1: '', card2: '', card3: '', card4: '', card5: '' },
      ] }),
    ];

    expect(getLatestTrialFlipAdviceCandidate(records, 'role-1')).toBeNull();
  });

  it('reports no recommendation when the boss combination has no history yet', () => {
    const records = [
      createRecord({ id: 'current', draws: [
        { id: 'd1', sourceKey: 'd1', sequence: 1, receiptTime: 1, rewardItems: [], flippedIndex: 0, card1: '', card2: '', card3: '', card4: '', card5: '' },
      ] }),
    ];

    const candidate = getLatestTrialFlipAdviceCandidate(records, 'role-1');
    expect(candidate?.advice.recommendedPosition).toBeNull();
    expect(formatTrialFlipAdviceText(candidate!.advice)).toContain('暂时算不出哪个位置出现装备概率最高');
  });
});
