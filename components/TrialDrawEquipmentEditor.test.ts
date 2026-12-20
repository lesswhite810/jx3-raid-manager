import { describe, expect, it } from 'vitest';
import { TrialDraw } from '../types';
import { getDefaultCardIndex } from './TrialDrawEquipmentEditor';

const createDraw = (overrides: Partial<TrialDraw> = {}): TrialDraw => ({
    id: 'draw-1',
    sourceKey: 'key-1',
    sequence: 1,
    receiptTime: '2026-12-20 10:00:00',
    flippedIndex: 2,
    rewardItems: [],
    card1: '',
    card2: '',
    card3: '',
    card4: '',
    card5: '',
    ...overrides,
});

describe('getDefaultCardIndex', () => {
    it('不按翻牌位预选：牌位是第 2 张但装备未记录时不预选', () => {
        expect(getDefaultCardIndex(createDraw({ flippedIndex: 2 }))).toBeNull();
    });

    it('装备记在第 4 张、牌位是第 2 张时按装备所在位置预选', () => {
        expect(getDefaultCardIndex(createDraw({ flippedIndex: 2, card4: '51443' }))).toBe(4);
    });

    it('多张都记了装备时不预选，避免替用户猜', () => {
        expect(getDefaultCardIndex(createDraw({ card2: '51443', card5: '51444' }))).toBeNull();
    });

    it('牌位未知时也只看装备所在位置', () => {
        expect(getDefaultCardIndex(createDraw({ flippedIndex: 0, card3: '51443' }))).toBe(3);
        expect(getDefaultCardIndex(createDraw({ flippedIndex: 0 }))).toBeNull();
    });
});
