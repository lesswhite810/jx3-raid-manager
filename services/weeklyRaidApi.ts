import { fetchWithSystemProxy } from './httpFetch';

const WEEKLY_RAID_URL = 'https://www.jx3api.com/active/calendar?num=0';
const REQUEST_TIMEOUT_MS = 10_000;

/** 周常名单获取失败的分类：用于界面提示与日志定位，避免所有失败都只显示一句话 */
export type WeeklyRaidFailureReason = 'network' | 'http' | 'api' | 'payload' | 'stale';

export interface WeeklyRaidFailure {
    reason: WeeklyRaidFailureReason;
    /** 面向排查的中文描述，写入应用日志并展示在提示条上 */
    message: string;
    /** 接口返回的状态码（reason 为 http / api 时存在） */
    status?: number;
}

export interface WeeklyRaidResult {
    date: string;
    raids: string[];
}

export type WeeklyRaidOutcome =
    | { ok: true; result: WeeklyRaidResult }
    | { ok: false; failure: WeeklyRaidFailure };

// jx3api 历史返回 { code, data }，2026-11 起改为 { status, detail }，两种格式兼容解析
interface WeeklyRaidApiPayload {
    code?: number;
    status?: number;
    data?: WeeklyRaidApiDetail;
    detail?: WeeklyRaidApiDetail;
}

interface WeeklyRaidApiDetail {
    date?: unknown;
    weekly?: {
        raid?: unknown;
    };
}

const normalizeRaidNames = (value: unknown): string[] | null => {
    if (!Array.isArray(value)) return null;
    const names = value.filter((item): item is string => typeof item === 'string')
        .map(item => item.trim())
        .filter(Boolean);
    return names.length === value.length ? [...new Set(names)] : null;
};

const isValidDate = (value: string): boolean => {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(value)) return false;
    const [year, month, day] = value.split('-').map(Number);
    const date = new Date(Date.UTC(year, month - 1, day));
    return date.getUTCFullYear() === year
        && date.getUTCMonth() === month - 1
        && date.getUTCDate() === day;
};

const getChinaDateParts = (value: Date): { date: string; hour: number } => {
    const parts = new Intl.DateTimeFormat('en-CA', {
        timeZone: 'Asia/Shanghai',
        year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', hourCycle: 'h23',
    }).formatToParts(value);
    const get = (type: string): string => parts.find(part => part.type === type)?.value ?? '';
    return { date: `${get('year')}-${get('month')}-${get('day')}`, hour: Number(get('hour')) };
};

/**
 * 计算北京时间当前周窗口：起点（周一）与可用于校验的最晚接口日期。
 *
 * 注意：10 人本 CD 是半周刷新（周一 / 周五 07:00），但周常团队秘境名单按周轮换，
 * 一周内不会变，所以这里以周一 07:00 为界，周五不重新取数。
 */
const computeWeeklyRaidWindow = (now: Date): { weekStart: string; effectiveDate: string } => {
    const china = getChinaDateParts(now);
    const [year, month, day] = china.date.split('-').map(Number);
    const dayOfWeek = new Date(Date.UTC(year, month - 1, day)).getUTCDay();
    const daysSinceMonday = (dayOfWeek + 6) % 7;
    const beforeWeeklyReset = daysSinceMonday === 0 && china.hour < 7;
    const weekStartDate = Date.UTC(year, month - 1, day - (beforeWeeklyReset ? 7 : daysSinceMonday));
    const weekStart = new Date(weekStartDate).toISOString().slice(0, 10);
    const effectiveDate = beforeWeeklyReset
        ? new Date(Date.UTC(year, month - 1, day - 1)).toISOString().slice(0, 10)
        : china.date;
    return { weekStart, effectiveDate };
};

/** 当前周标识（周一 07:00 重置），用于按周缓存周常名单。 */
export function getWeeklyRaidWeekId(now: Date = new Date()): string {
    return computeWeeklyRaidWindow(now).weekStart;
}

/** 判断接口日期是否仍属于北京时间当前周（周一 07:00 重置）。 */
export function isWeeklyRaidDateCurrent(date: string, now: Date = new Date()): boolean {
    if (!isValidDate(date)) return false;
    const { weekStart, effectiveDate } = computeWeeklyRaidWindow(now);
    return date >= weekStart && date <= effectiveDate;
}

/** 返回距离北京时间下一个周一 07:00 的毫秒数；正好在边界时返回一周。 */
export function getNextWeeklyRaidRefreshDelay(now: Date = new Date()): number {
    const WEEK = 7 * 24 * 60 * 60 * 1000;
    const china = getChinaDateParts(now);
    const [year, month, day] = china.date.split('-').map(Number);
    const dayOfWeek = new Date(Date.UTC(year, month - 1, day)).getUTCDay();
    const daysUntilMonday = (8 - dayOfWeek) % 7;
    const beforeMondayReset = dayOfWeek === 1 && china.hour < 7;
    const daysToTarget = beforeMondayReset ? 0 : (daysUntilMonday || 7);
    const targetUtc = Date.UTC(year, month - 1, day + daysToTarget, 7) - 8 * 60 * 60 * 1000;
    const delay = targetUtc - now.getTime();
    return delay > 0 ? delay : WEEK;
}

/** 获取当前活动日历中的武林通鉴·团队秘境名单。 */
export async function getWeeklyRaidDungeons(): Promise<WeeklyRaidOutcome> {
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), REQUEST_TIMEOUT_MS);
    try {
        const response = await fetchWithSystemProxy(WEEKLY_RAID_URL, {
            method: 'GET',
            signal: controller.signal,
        });
        if (!response.ok) {
            return {
                ok: false,
                failure: { reason: 'http', message: `接口返回 HTTP ${response.status}`, status: response.status },
            };
        }

        const payload = await response.json() as WeeklyRaidApiPayload;
        const apiStatus = payload.status ?? payload.code;
        if (apiStatus !== 200) {
            return {
                ok: false,
                failure: {
                    reason: 'api',
                    message: `接口业务状态异常（${apiStatus ?? '缺失'}）`,
                    status: typeof apiStatus === 'number' ? apiStatus : undefined,
                },
            };
        }

        const detail = payload.detail ?? payload.data;
        const date = typeof detail?.date === 'string' ? detail.date.trim() : '';
        const raids = normalizeRaidNames(detail?.weekly?.raid);
        if (!isValidDate(date) || !raids) {
            return { ok: false, failure: { reason: 'payload', message: '接口返回结构无效' } };
        }

        return { ok: true, result: { date, raids } };
    } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        return { ok: false, failure: { reason: 'network', message: `网络请求异常：${message}` } };
    } finally {
        clearTimeout(timeout);
    }
}
