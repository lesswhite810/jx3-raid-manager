import { beforeEach, describe, expect, it, vi } from 'vitest';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));

vi.mock('./invoke', () => ({
  invokeCommand: invokeMock,
}));

import { announcementRaidService } from './announcementRaid';

describe('announcementRaidService', () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it('扫描结果为空时回落为结构完整的对象', async () => {
    invokeMock.mockResolvedValueOnce(null);

    await expect(announcementRaidService.scanNow()).resolves.toEqual({
      articlesChecked: 0,
      articlesParsed: 0,
      newRaids: 0,
      newRaidNames: [],
      message: '当前环境不支持公告解析',
    });
    expect(invokeMock).toHaveBeenCalledWith('announcement_scan_now');
  });

  it('状态字段缺失时补默认值', async () => {
    invokeMock.mockResolvedValueOnce({ lastScanAt: '2026-12-12 10:00:00' });

    await expect(announcementRaidService.getStatus()).resolves.toEqual({
      lastScanAt: '2026-12-12 10:00:00',
      lastMessage: '',
      ingestedCount: 0,
      scannedArticleCount: 0,
    });
  });

  it('状态接口返回 null 时使用全空状态', async () => {
    invokeMock.mockResolvedValueOnce(null);

    await expect(announcementRaidService.getStatus()).resolves.toEqual({
      lastScanAt: '',
      lastMessage: '',
      ingestedCount: 0,
      scannedArticleCount: 0,
    });
  });

  it('副本列表不是数组时按空列表处理', async () => {
    invokeMock.mockResolvedValueOnce(null);

    await expect(announcementRaidService.listIngested()).resolves.toEqual([]);
  });

  it('修改副本时把参数包进 args 传给后端', async () => {
    invokeMock.mockResolvedValueOnce(undefined);

    const input = {
      raidIds: ['10人普通浮屠寂庐', '25人挑战浮屠寂庐'],
      name: '浮屠寂庐',
      notes: '秘境入口：陕州',
      bossNames: ['东方未暝', '安婉儿'],
    };
    await announcementRaidService.update(input);

    expect(invokeMock).toHaveBeenCalledWith('announcement_update_ingested', { args: input });
  });

  it('新增难度时把参数包进 args 并返回新难度 id', async () => {
    invokeMock.mockResolvedValueOnce('25人普通浮屠寂庐');

    const input = { raidId: '25人挑战浮屠寂庐', difficulty: '普通' as const, playerCount: 25 };
    await expect(announcementRaidService.addDifficulty(input)).resolves.toBe('25人普通浮屠寂庐');

    expect(invokeMock).toHaveBeenCalledWith('announcement_add_difficulty', { args: input });
  });

  it('删除副本时透传公告与副本 id', async () => {
    invokeMock.mockResolvedValueOnce(undefined);

    await announcementRaidService.remove('1335992', '25人挑战浮屠寂庐');

    expect(invokeMock).toHaveBeenCalledWith('announcement_delete_ingested', {
      articleId: '1335992',
      raidId: '25人挑战浮屠寂庐',
    });
  });
});
