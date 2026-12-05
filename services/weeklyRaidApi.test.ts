import { beforeEach, describe, expect, it, vi } from 'vitest';

const { fetchMock } = vi.hoisted(() => ({ fetchMock: vi.fn() }));

vi.mock('@tauri-apps/plugin-http', () => ({ fetch: fetchMock }));

vi.mock('./systemProxy', () => ({
    getSystemProxyInfo: async () => ({ enabled: false, server: null, autoConfigUrl: null }),
}));

import {
    getNextWeeklyRaidRefreshDelay,
    getWeeklyRaidDungeons,
    getWeeklyRaidWeekId,
    isWeeklyRaidDateCurrent,
} from './weeklyRaidApi';

describe('getWeeklyRaidDungeons', () => {
    beforeEach(() => fetchMock.mockReset());

    it('读取团队秘境周常并去除重复名称', async () => {
        fetchMock.mockResolvedValue({
            ok: true,
            status: 200,
            json: async () => ({
                code: 200,
                data: {
                    date: '2026-11-05',
                    weekly: { raid: ['洛阳之战', '敖龙岛', '洛阳之战'] },
                },
            }),
        });

        await expect(getWeeklyRaidDungeons()).resolves.toEqual({
            ok: true,
            result: { date: '2026-11-05', raids: ['洛阳之战', '敖龙岛'] },
        });
        expect(fetchMock).toHaveBeenCalledWith(
            'https://www.jx3api.com/active/calendar?num=0',
            expect.objectContaining({
                method: 'GET',
                signal: expect.any(AbortSignal),
            }),
        );
    });

    it('兼容新版 status/detail 返回结构', async () => {
        fetchMock.mockResolvedValue({
            ok: true,
            status: 200,
            json: async () => ({
                status: 200,
                detail: {
                    date: '2026-11-14',
                    weekly: { raid: ['洛阳之战', '达摩洞', '范阳夜变'] },
                },
            }),
        });

        await expect(getWeeklyRaidDungeons()).resolves.toEqual({
            ok: true,
            result: { date: '2026-11-14', raids: ['洛阳之战', '达摩洞', '范阳夜变'] },
        });
    });

    it('HTTP 错误和网络异常返回可区分的失败原因', async () => {
        fetchMock.mockResolvedValueOnce({ ok: false, status: 503 });
        await expect(getWeeklyRaidDungeons()).resolves.toEqual({
            ok: false,
            failure: { reason: 'http', message: '接口返回 HTTP 503', status: 503 },
        });

        fetchMock.mockRejectedValueOnce(new Error('offline'));
        await expect(getWeeklyRaidDungeons()).resolves.toEqual({
            ok: false,
            failure: { reason: 'network', message: '网络请求异常：offline' },
        });
    });

    it('业务码或字段类型无效时不返回部分数据', async () => {
        fetchMock.mockResolvedValue({
            ok: true,
            status: 200,
            json: async () => ({ code: 200, data: { date: '2026-11-05', weekly: { raid: ['洛阳之战', 828] } } }),
        });
        await expect(getWeeklyRaidDungeons()).resolves.toEqual({
            ok: false,
            failure: { reason: 'payload', message: '接口返回结构无效' },
        });

        fetchMock.mockResolvedValueOnce({
            ok: true,
            status: 200,
            json: async () => ({ code: 200, data: { date: '2026-02-30', weekly: { raid: ['洛阳之战'] } } }),
        });
        await expect(getWeeklyRaidDungeons()).resolves.toEqual({
            ok: false,
            failure: { reason: 'payload', message: '接口返回结构无效' },
        });

        fetchMock.mockResolvedValueOnce({
            ok: true,
            status: 200,
            json: async () => ({ code: 500, data: { date: '2026-11-05', weekly: { raid: ['洛阳之战'] } } }),
        });
        await expect(getWeeklyRaidDungeons()).resolves.toEqual({
            ok: false,
            failure: { reason: 'api', message: '接口业务状态异常（500）', status: 500 },
        });

        fetchMock.mockResolvedValueOnce({
            ok: true,
            status: 200,
            json: async () => ({ status: 500, detail: { date: '2026-11-05', weekly: { raid: ['洛阳之战'] } } }),
        });
        await expect(getWeeklyRaidDungeons()).resolves.toEqual({
            ok: false,
            failure: { reason: 'api', message: '接口业务状态异常（500）', status: 500 },
        });

        fetchMock.mockResolvedValueOnce({
            ok: true,
            status: 200,
            json: async () => ({ status: 200, detail: { date: '2026-11-05', weekly: { raid: ['洛阳之战', null] } } }),
        });
        await expect(getWeeklyRaidDungeons()).resolves.toEqual({
            ok: false,
            failure: { reason: 'payload', message: '接口返回结构无效' },
        });
    });

    it('按北京时间周一 07:00 判断接口日期是否属于当前周', () => {
        expect(isWeeklyRaidDateCurrent('2026-11-08', new Date('2026-11-08T22:59:00Z'))).toBe(true);
        expect(isWeeklyRaidDateCurrent('2026-11-09', new Date('2026-11-08T22:59:00Z'))).toBe(false);
        expect(isWeeklyRaidDateCurrent('2026-11-09', new Date('2026-11-08T23:00:00Z'))).toBe(true);
        expect(isWeeklyRaidDateCurrent('2026-11-08', new Date('2026-11-08T23:00:00Z'))).toBe(false);
        // 周五 07:00 之后仍属本周，10 人 CD 的半周刷新不影响周常名单
        expect(isWeeklyRaidDateCurrent('2026-11-10', new Date('2026-11-13T00:00:00Z'))).toBe(true);
        expect(isWeeklyRaidDateCurrent('2026-11-14', new Date('2026-11-13T00:00:00Z'))).toBe(false);
        expect(isWeeklyRaidDateCurrent('2026-11-12', new Date('2026-11-12T16:58:00Z'))).toBe(true);
        expect(isWeeklyRaidDateCurrent('2026-11-02', new Date('2026-11-12T16:58:00Z'))).toBe(false);
    });

    it('按周切换标识，用于按周缓存周常名单', () => {
        expect(getWeeklyRaidWeekId(new Date('2026-11-08T22:59:00Z'))).toBe('2026-11-02');
        expect(getWeeklyRaidWeekId(new Date('2026-11-08T23:00:00Z'))).toBe('2026-11-09');
        expect(getWeeklyRaidWeekId(new Date('2026-11-13T00:00:00Z'))).toBe('2026-11-09');
    });

    it('计算下一个周一 07:00 的刷新倒计时', () => {
        const week = 7 * 24 * 60 * 60 * 1000;
        expect(getNextWeeklyRaidRefreshDelay(new Date('2026-11-08T22:59:00Z'))).toBe(60 * 1000);
        expect(getNextWeeklyRaidRefreshDelay(new Date('2026-11-08T23:00:00Z'))).toBe(week);
        expect(getNextWeeklyRaidRefreshDelay(new Date('2026-11-13T00:00:00Z'))).toBe(
            3 * 24 * 60 * 60 * 1000 - 60 * 60 * 1000,
        );
    });
});
