import { beforeEach, describe, expect, it, vi } from 'vitest';

const { getCacheMock, saveCacheMock } = vi.hoisted(() => ({
  getCacheMock: vi.fn(),
  saveCacheMock: vi.fn(),
}));

vi.mock('./db', () => ({
  db: { getCache: getCacheMock, saveCache: saveCacheMock },
}));

import { isSameRaidList, readWeeklyRaidCache, saveWeeklyRaidCache } from './weeklyRaidCache';

// 北京时间 2026-11-11（周三），所属周从 2026-11-09（周一）起
const WEDNESDAY = new Date('2026-11-11T12:00:00Z');

describe('weeklyRaidCache', () => {
  beforeEach(() => {
    getCacheMock.mockReset();
    saveCacheMock.mockReset();
  });

  it('本周缓存可以直接读回名单', async () => {
    getCacheMock.mockResolvedValue({
      value: { weekId: '2026-11-09', date: '2026-11-11', raids: ['洛阳之战', '达摩洞'] },
      updatedAt: '2026-11-11 20:00:00',
    });

    await expect(readWeeklyRaidCache(WEDNESDAY)).resolves.toEqual(['洛阳之战', '达摩洞']);
  });

  it('换周后缓存失效', async () => {
    getCacheMock.mockResolvedValue({
      value: { weekId: '2026-11-02', date: '2026-11-08', raids: ['洛阳之战'] },
      updatedAt: '2026-11-08 20:00:00',
    });

    await expect(readWeeklyRaidCache(WEDNESDAY)).resolves.toBeNull();
  });

  it('内容损坏或名单为空时按无缓存处理', async () => {
    getCacheMock.mockResolvedValueOnce({ value: { weekId: '2026-11-09', raids: [] } });
    await expect(readWeeklyRaidCache(WEDNESDAY)).resolves.toBeNull();

    getCacheMock.mockResolvedValueOnce({ value: { weekId: '2026-11-09', raids: [null, 828] } });
    await expect(readWeeklyRaidCache(WEDNESDAY)).resolves.toBeNull();

    getCacheMock.mockResolvedValueOnce({ value: 'oops' });
    await expect(readWeeklyRaidCache(WEDNESDAY)).resolves.toBeNull();

    getCacheMock.mockResolvedValueOnce(null);
    await expect(readWeeklyRaidCache(WEDNESDAY)).resolves.toBeNull();
  });

  it('保存时带上本周标识与接口日期', async () => {
    saveCacheMock.mockResolvedValue(undefined);

    await saveWeeklyRaidCache('2026-11-11', ['洛阳之战', '达摩洞'], WEDNESDAY);

    expect(saveCacheMock).toHaveBeenCalledWith('weekly_raids', {
      weekId: '2026-11-09',
      date: '2026-11-11',
      raids: ['洛阳之战', '达摩洞'],
    });
  });

  it('空名单不写入缓存，写入失败不抛错', async () => {
    await saveWeeklyRaidCache('2026-11-11', [], WEDNESDAY);
    expect(saveCacheMock).not.toHaveBeenCalled();

    saveCacheMock.mockRejectedValue(new Error('db down'));
    await expect(
      saveWeeklyRaidCache('2026-11-11', ['洛阳之战'], WEDNESDAY),
    ).resolves.toBeUndefined();
  });

  it('名单比对按顺序判断，用于跳过重复写入与重渲染', () => {
    expect(isSameRaidList(['洛阳之战', '达摩洞'], ['洛阳之战', '达摩洞'])).toBe(true);
    expect(isSameRaidList(['洛阳之战', '达摩洞'], ['达摩洞', '洛阳之战'])).toBe(false);
    expect(isSameRaidList(['洛阳之战'], ['洛阳之战', '达摩洞'])).toBe(false);
    expect(isSameRaidList([], [])).toBe(true);
  });
});
