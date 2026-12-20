import { beforeEach, describe, expect, it, vi } from 'vitest';

const {
  getEnchantPrimaryInfosMock,
  getEquipIconIdsMock,
  getItemIconIdsByNameMock,
  getCacheMock,
  saveCacheMock
} = vi.hoisted(() => ({
  getEnchantPrimaryInfosMock: vi.fn(),
  getEquipIconIdsMock: vi.fn(),
  getItemIconIdsByNameMock: vi.fn(),
  getCacheMock: vi.fn(),
  saveCacheMock: vi.fn()
}));

vi.mock('./jx3BoxApi', () => ({
  getEnchantPrimaryInfos: getEnchantPrimaryInfosMock,
  getEquipIconIds: getEquipIconIdsMock,
  getItemIconIdsByName: getItemIconIdsByNameMock
}));

vi.mock('./db', () => ({
  db: {
    getCache: getCacheMock,
    saveCache: saveCacheMock
  }
}));

import {
  JX3BOX_CACHE_KEYS,
  ensureEnchantIcons,
  ensureEnchantPrimary,
  ensureEquipIcons,
  flushJx3boxCacheForTest,
  hasEnchantIcon,
  hydrateJx3boxCache,
  isJx3boxCacheHydrated,
  readEnchantIcon,
  readEnchantPrimary,
  readEquipIcon,
  resetJx3boxCacheForTest,
  seedEnchantIconForTest,
  seedEnchantPrimaryForTest,
  seedEquipIconForTest
} from './jx3boxCache';
import type { JX3EnchantPrimary } from './jx3BoxApi';

const enchantInfo = (id: number, name: string): JX3EnchantPrimary => ({
  ID: id,
  Name: name,
  subtype: 2,
  icon: null,
  UIID: null,
  AttriName: null
});

describe('jx3boxCache 持久化缓存', () => {
  beforeEach(() => {
    getEnchantPrimaryInfosMock.mockReset();
    getEquipIconIdsMock.mockReset();
    getItemIconIdsByNameMock.mockReset();
    getCacheMock.mockReset();
    saveCacheMock.mockReset();
    getCacheMock.mockResolvedValue(null);
    saveCacheMock.mockResolvedValue(undefined);
    resetJx3boxCacheForTest();
  });

  it('装载后可从库中读到三类缓存', async () => {
    getCacheMock.mockImplementation(async (key: string) => {
      if (key === JX3BOX_CACHE_KEYS.enchantPrimary) {
        return { value: { 407: enchantInfo(407, '大附魔·破防') }, updatedAt: 'x' };
      }
      if (key === JX3BOX_CACHE_KEYS.enchantIcon) {
        return { value: { 大附魔·破防: 12345 }, updatedAt: 'x' };
      }
      if (key === JX3BOX_CACHE_KEYS.equipIcon) {
        return { value: { 'weapon:47529': 10387 }, updatedAt: 'x' };
      }
      return null;
    });

    await hydrateJx3boxCache();

    expect(isJx3boxCacheHydrated()).toBe(true);
    expect(readEnchantPrimary(407)?.Name).toBe('大附魔·破防');
    expect(readEnchantIcon('大附魔·破防')).toBe(12345);
    expect(hasEnchantIcon('大附魔·破防')).toBe(true);
    expect(readEquipIcon('weapon', 47529)).toBe(10387);
  });

  it('损坏的缓存内容被丢弃，不影响后续使用', async () => {
    getCacheMock.mockResolvedValue({ value: ['not', 'an', 'object'], updatedAt: 'x' });

    await hydrateJx3boxCache();

    expect(readEnchantPrimary(407)).toBeNull();
    expect(readEquipIcon('weapon', 47529)).toBe(0);
    // 键存在才算「查过」，损坏数据不应被当成未命中结论
    expect(hasEnchantIcon('任意名称')).toBe(false);
  });

  it('装载只执行一次，重复调用不重复读库', async () => {
    await hydrateJx3boxCache();
    await hydrateJx3boxCache();

    expect(getCacheMock).toHaveBeenCalledTimes(3);
  });

  it('装备图标只请求未命中的条目，并写回缓存', async () => {
    seedEquipIconForTest([['weapon', 47529, 10387]]);
    getEquipIconIdsMock.mockResolvedValue(new Map([[16234, 55]]));

    await ensureEquipIcons([
      { id: 47529, type: 'weapon' },
      { id: 16234, type: 'armor' },
      { id: 16234, type: 'armor' }
    ]);
    await flushJx3boxCacheForTest();

    expect(getEquipIconIdsMock).toHaveBeenCalledWith([{ id: 16234, type: 'armor' }]);
    expect(readEquipIcon('weapon', 47529)).toBe(10387);
    expect(readEquipIcon('armor', 16234)).toBe(55);
    expect(saveCacheMock).toHaveBeenCalledWith(JX3BOX_CACHE_KEYS.equipIcon, {
      'weapon:47529': 10387,
      'armor:16234': 55
    });
  });

  it('retryMisses 时把上次没查到的条目重新请求', async () => {
    // 值为 0 表示上次没查到（例如断网），默认不重复请求
    seedEquipIconForTest([['weapon', 47529, 0]]);
    getEquipIconIdsMock.mockResolvedValue(new Map([[47529, 10387]]));

    await ensureEquipIcons([{ id: 47529, type: 'weapon' }]);
    expect(getEquipIconIdsMock).not.toHaveBeenCalled();

    // 用户点「重新读取装备」时重查，断网恢复后能把空图标补回来
    await ensureEquipIcons([{ id: 47529, type: 'weapon' }], { retryMisses: true });
    await flushJx3boxCacheForTest();

    expect(getEquipIconIdsMock).toHaveBeenCalledWith([{ id: 47529, type: 'weapon' }]);
    expect(readEquipIcon('weapon', 47529)).toBe(10387);
  });

  it('反查失败不写库，避免断网时污染缓存', async () => {
    getEquipIconIdsMock.mockRejectedValue(new Error('network down'));

    await ensureEquipIcons([{ id: 47529, type: 'weapon' }]);
    await flushJx3boxCacheForTest();

    expect(readEquipIcon('weapon', 47529)).toBe(0);
    expect(saveCacheMock).not.toHaveBeenCalled();
  });

  it('附魔主表命中后写库，未命中条目不写入', async () => {
    getEnchantPrimaryInfosMock.mockResolvedValue(new Map([[407, enchantInfo(407, '大附魔·破防')]]));

    await ensureEnchantPrimary([407, 408]);
    await flushJx3boxCacheForTest();

    expect(readEnchantPrimary(407)?.Name).toBe('大附魔·破防');
    expect(readEnchantPrimary(408)).toBeNull();
    expect(saveCacheMock).toHaveBeenCalledWith(JX3BOX_CACHE_KEYS.enchantPrimary, {
      407: enchantInfo(407, '大附魔·破防')
    });
  });

  it('附魔图标按名称缓存，查不到的名称本次运行不再重复请求', async () => {
    getItemIconIdsByNameMock.mockResolvedValue(new Map([['大附魔·破防', 12345]]));

    await ensureEnchantIcons(['大附魔·破防', '小附魔·破招']);
    await ensureEnchantIcons(['大附魔·破防', '小附魔·破招']);
    await flushJx3boxCacheForTest();

    expect(getItemIconIdsByNameMock).toHaveBeenCalledTimes(1);
    expect(readEnchantIcon('大附魔·破防')).toBe(12345);
    expect(hasEnchantIcon('小附魔·破招')).toBe(true);
    expect(saveCacheMock).toHaveBeenCalledWith(JX3BOX_CACHE_KEYS.enchantIcon, {
      '大附魔·破防': 12345
    });
  });

  it('读库失败时不写库，避免用不完整数据覆盖旧缓存', async () => {
    getCacheMock.mockRejectedValue(new Error('db broken'));
    getEquipIconIdsMock.mockResolvedValue(new Map([[47529, 10387]]));

    await ensureEquipIcons([{ id: 47529, type: 'weapon' }]);
    await flushJx3boxCacheForTest();

    expect(readEquipIcon('weapon', 47529)).toBe(10387);
    expect(saveCacheMock).not.toHaveBeenCalled();
  });

  it('预置与重置只影响内存镜像', () => {
    seedEnchantPrimaryForTest([[407, enchantInfo(407, '大附魔·破防')]]);
    seedEnchantIconForTest([['大附魔·破防', 12345]]);
    seedEquipIconForTest([['weapon', 47529, 10387]]);

    expect(readEnchantPrimary(407)?.Name).toBe('大附魔·破防');
    expect(readEnchantIcon('大附魔·破防')).toBe(12345);
    expect(readEquipIcon('weapon', 47529)).toBe(10387);

    resetJx3boxCacheForTest();

    expect(readEnchantPrimary(407)).toBeNull();
    expect(readEnchantIcon('大附魔·破防')).toBe(0);
    expect(readEquipIcon('weapon', 47529)).toBe(0);
    expect(isJx3boxCacheHydrated()).toBe(false);
  });
});
