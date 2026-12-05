// 本周团队秘境名单的按周缓存。
//
// 名单按周轮换（周一 07:00），一周内不会变；10 人本 CD 的半周刷新不影响名单。
// 因此把成功获取到的名单按周存一份：同一周内再次启动、接口临时不可用或断网时，
// 仍能显示本周团队秘境；名单没变时不再重复写库。

import { db } from './db';
import { getWeeklyRaidWeekId } from './weeklyRaidApi';

const CACHE_KEY = 'weekly_raids';

interface WeeklyRaidCachePayload {
  /** 所属周标识（周一日期），换周后缓存自然失效 */
  weekId: string;
  /** 首次拿到该名单的接口日期，便于排查 */
  date: string;
  raids: string[];
}

const normalizeNames = (value: unknown): string[] | null => {
  if (!Array.isArray(value)) return null;
  const names = value
    .filter((item): item is string => typeof item === 'string')
    .map(item => item.trim())
    .filter(Boolean);
  return names.length > 0 ? names : null;
};

/** 两份名单是否完全一致（顺序敏感），用于跳过无意义的缓存写入与界面重渲染。 */
export function isSameRaidList(left: string[], right: string[]): boolean {
  if (left.length !== right.length) return false;
  return left.every((name, index) => name === right[index]);
}

/**
 * 读取本周缓存；不是本周、内容损坏或读取失败时返回 null。
 */
export async function readWeeklyRaidCache(now: Date = new Date()): Promise<string[] | null> {
  try {
    const cached = await db.getCache(CACHE_KEY);
    const payload = cached?.value;
    if (!payload || typeof payload !== 'object') return null;
    const record = payload as Partial<WeeklyRaidCachePayload>;
    if (record.weekId !== getWeeklyRaidWeekId(now)) return null;
    return normalizeNames(record.raids);
  } catch (error) {
    console.warn('读取本周团队秘境缓存失败:', error);
    return null;
  }
}

/**
 * 保存本周名单；失败只记日志，不影响界面展示。
 * 换周后由调用方判断名单是否变化，跨周即使名单相同也要写入（周标识已变）。
 */
export async function saveWeeklyRaidCache(
  date: string,
  raids: string[],
  now: Date = new Date(),
): Promise<void> {
  if (raids.length === 0) return;
  try {
    const payload: WeeklyRaidCachePayload = {
      weekId: getWeeklyRaidWeekId(now),
      date,
      raids,
    };
    await db.saveCache(CACHE_KEY, payload);
  } catch (error) {
    console.warn('保存本周团队秘境缓存失败:', error);
  }
}
