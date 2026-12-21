import { invokeCommand } from './invoke';
import { getBaseServerName } from '../utils/serverUtils';

/** 单个角色的茗伊统计快照（快照在角色登录时落盘，非实时数据） */
export interface RoleSnapshot {
  guid: string;
  /** 角色名，可能带后缀（如「七星海棠@千古风流」） */
  name: string;
  /** 区服短名（如「梦江南」，应用内为「电信区 梦江南」） */
  server: string;
  region: string;
  account: string;
  gold: number;
  silver: number;
  copper: number;
  /** 侠行值余额 */
  justice: number;
  /** 本周还可获得的侠行值（0 表示本周已拿满） */
  justiceRemain: number;
  /** 装备分数 */
  equipScore: number;
  /** 快照落盘时间（Unix 秒） */
  snapshotTime: number;
}

/** 读取全部账号的角色统计快照（游戏目录未配置或读取失败时抛错，由调用方决定降级方式） */
export async function getRoleSnapshots(gameDirectory: string): Promise<RoleSnapshot[]> {
  const data = await invokeCommand<RoleSnapshot[]>('get_role_snapshots', { gameDirectory });
  return Array.isArray(data) ? data : [];
}

/** 角色名剥离「·」/「@」及之后的后缀（快照名可能形如「七星海棠@千古风流」） */
const stripRoleNameSuffix = (name: string): string => {
  const cut = name.search(/[·@]/);
  return (cut >= 0 ? name.slice(0, cut) : name).trim();
};

/**
 * 按角色名 + 区服匹配快照。
 *
 * 快照 server 是短名（「梦江南」），应用角色 server 是全名（「电信区 梦江南」），
 * 这里取尾段比较；快照或应用任一侧缺省区服时只按名字匹配。
 */
export function matchRoleSnapshot(
  roleName: string,
  server: string,
  snapshots: RoleSnapshot[],
): RoleSnapshot | null {
  if (!Array.isArray(snapshots) || snapshots.length === 0) return null;
  const cleanName = stripRoleNameSuffix(roleName ?? '');
  if (!cleanName) return null;
  const baseServer = (server ?? '').trim() ? getBaseServerName(server) : '';
  const hit = snapshots.find(snapshot => {
    if (stripRoleNameSuffix(snapshot.name ?? '') !== cleanName) return false;
    if (!snapshot.server || !baseServer) return true;
    return snapshot.server === baseServer;
  });
  return hit ?? null;
}

/** 快照落盘时间的展示文案（本地时区） */
export function formatSnapshotTime(snapshotTime: number): string {
  if (!Number.isFinite(snapshotTime) || snapshotTime <= 0) return '未知时间';
  return new Date(snapshotTime * 1000).toLocaleString('zh-CN');
}

/** 侠行值每周获取上限（实测 justice=0 时 justice_remain=9000，游戏内 UI 一致） */
export const JUSTICE_WEEKLY_CAP = 9000;

/**
 * JX3 游戏周起点：每周一 07:00（本地时间）刷新。
 * 周一 07:00 之前仍属于上一游戏周。返回毫秒时间戳。
 */
export function getWeeklyResetStart(now: Date = new Date()): number {
  const start = new Date(now);
  const daysSinceMonday = (start.getDay() + 6) % 7;
  start.setDate(start.getDate() - daysSinceMonday);
  start.setHours(7, 0, 0, 0);
  if (start.getTime() > now.getTime()) {
    start.setDate(start.getDate() - 7);
  }
  return start.getTime();
}

/** 本周侠行值的解析结果 */
export interface WeeklyJustice {
  /** 本周还可获得的侠行值 */
  remain: number;
  /** 快照是否过期（上周或更早落盘，说明角色本周未登录） */
  expired: boolean;
  /** 本周侠行已拿满（剩余额度为 0） */
  full: boolean;
  /**
   * 快照里的周剩余额度是否可用。
   *
   * 茗伊的 `justice_remain` 取自角色在线时的实时接口，部分角色（小号、
   * 未解锁侠行的号）落盘值恒为 0，与真实余额无关。这种 0 不能当成
   * 「本周已拿满」，否则概览会把还有额度的角色显示成 0。
   */
  remainTrusted: boolean;
}

/**
 * 判断快照里的周剩余额度是否可信。
 *
 * 正常角色的周剩余不会超过周上限；余额为 0 时周剩余必然是满额。
 * 余额明显大于 0 却记录周剩余为 0，说明该字段没取到真实值（茗伊接口
 * 对该角色返回 0），此时不能据此判定本周已拿满。
 */
function isJusticeRemainTrusted(snapshot: RoleSnapshot): boolean {
  const remain = snapshot.justiceRemain;
  if (!Number.isFinite(remain) || remain < 0) return false;
  if (remain > JUSTICE_WEEKLY_CAP) return false;
  if (remain === 0 && Number.isFinite(snapshot.justice) && snapshot.justice > 0) return false;
  return true;
}

/**
 * 由快照解析「本周还可获得的侠行值」。
 *
 * 快照仅在角色登录时落盘：过期快照（上周或更早）说明角色本周没登录过、
 * 额度尚未消耗，本周可获取按满额 9,000 计，而不是沿用快照里的旧数值。
 */
export function resolveWeeklyJustice(snapshot: RoleSnapshot, now: Date = new Date()): WeeklyJustice {
  // snapshotTime 是秒级时间戳，游戏周起点是毫秒，比较前统一单位
  const expired = snapshot.snapshotTime * 1000 < getWeeklyResetStart(now);
  const remainTrusted = !expired && isJusticeRemainTrusted(snapshot);
  // 快照过期或周剩余字段不可用时，无法得知本周已获取多少，按满额展示可获取上限，
  // 避免把「没采集到」误报成「已拿满」。
  const remain = expired || !remainTrusted ? JUSTICE_WEEKLY_CAP : snapshot.justiceRemain;
  const full = remainTrusted && remain <= 0;
  return { remain, expired, full, remainTrusted };
}
