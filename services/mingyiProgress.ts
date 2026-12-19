import { invokeCommand } from './invoke';

/**
 * 茗伊进度补齐服务：副本 CD 跨机识别补齐（与后端 src-tauri/src/mingyi/progress.rs 对齐）
 *
 * 数据流：只读茗伊 dungeon_stat.v3.db → 对照本机记录 → 待补 BOSS 候选 →
 * 用户确认后写入独立账本（mingyi_progress_ledger），不写 records 表，
 * 财务 / 掉率 / 场次统计天然隔离。
 */

/** 目录中的单个 BOSS（与后端 CatalogBoss 对齐） */
export interface CatalogBoss {
  bossId: string;
  name: string;
  order: number;
}

/** 副本目录条目（与后端 MapCatalogEntry 对齐） */
export interface MapCatalogEntry {
  mapId: number;
  canonicalRaidKey: string;
  raidName: string;
  playerCount: number;
  difficulty: string;
  bosses: CatalogBoss[];
  expectedBossCount: number;
  enabled: boolean;
  catalogVersion: number;
}

/** 一次进度扫描的结果（与后端 MingyiProgressScanResult 对齐） */
export interface MingyiProgressScanResult {
  /** 读到的角色快照数（按 guid 去重后） */
  snapshots: number;
  /** 唯一匹配到应用角色的快照数 */
  matchedRoles: number;
  /** 参与差集计算的 (角色, 副本) 作用域数 */
  evaluatedScopes: number;
  /** 扫描后的活动候选数 */
  activeCandidates: number;
  /** 本轮自动撤回的候选数 */
  withdrawn: number;
  /** 诊断信息（外部数据源不可用等，不视为错误） */
  diagnostics: string[];
}

/** 候选视图中的单个 BOSS（与后端 CandidateBoss 对齐） */
export interface CandidateBoss {
  bossId: string;
  name: string;
  order: number;
}

/** 活动进度候选（纯进度项，无金额无掉落） */
export interface MingyiProgressCandidate {
  id: string;
  roleId: string;
  roleName: string;
  accountId: string;
  mapId: number;
  canonicalRaidKey: string;
  raidFullName: string;
  playerCount: number;
  difficulty: string;
  windowStart: number;
  windowEnd: number;
  observedAtSec: number;
  revision: number;
  pendingBosses: CandidateBoss[];
  /** 茗伊累计报告的已清 BOSS 总数（含已确认/已处理），用于展示 */
  claimedCount: number;
  /** 用户已确认的 BOSS 数 */
  confirmedCount: number;
}

/** 本周期已确认的进度覆盖（并入 CD 判定，不进财务统计） */
export interface MingyiProgressCoverage {
  roleId: string;
  roleName: string;
  accountId: string;
  canonicalRaidKey: string;
  raidFullName: string;
  playerCount: number;
  windowStart: number;
  windowEnd: number;
  confirmedBossNames: string[];
}

/**
 * 茗伊进度补齐服务
 *
 * 包装 Tauri 后端 scan_mingyi_progress / get_mingyi_progress_candidates /
 * get_mingyi_progress_coverage / confirm_mingyi_progress_candidate /
 * reject_mingyi_progress_candidate 命令。
 * 详见 src-tauri/src/mingyi/progress.rs
 */
export const mingyiProgressService = {
  /**
   * 扫描茗伊秘境统计并协调进度候选。
   *
   * 外部数据源不可用（游戏目录未配置 / 茗伊库不存在 / 库被锁）时返回 Ok + 诊断，
   * 不报错不删数据。
   */
  async scanProgress(): Promise<MingyiProgressScanResult> {
    return invokeCommand<MingyiProgressScanResult>('scan_mingyi_progress');
  },

  /**
   * 获取当前活动进度候选（可选按账号过滤）。
   */
  async getCandidates(accountId?: string): Promise<MingyiProgressCandidate[]> {
    return invokeCommand<MingyiProgressCandidate[]>('get_mingyi_progress_candidates', {
      accountId: accountId ?? null,
    });
  },

  /**
   * 获取本周期已确认的进度覆盖。
   *
   * 不传账号时返回全部账号的覆盖，CD 概览一次取全量后按角色并入判定。
   */
  async getCoverage(accountId?: string): Promise<MingyiProgressCoverage[]> {
    return invokeCommand<MingyiProgressCoverage[]>('get_mingyi_progress_coverage', {
      accountId: accountId ?? null,
    });
  },

  /**
   * 确认进度候选：用户可增删勾选，以提交的选择为准。
   * 取消勾选的 BOSS 进入已处理集合，同周期不再重弹。
   */
  async confirmCandidate(
    candidateId: string,
    selectedBossIds: string[],
    expectedRevision: number,
  ): Promise<void> {
    await invokeCommand('confirm_mingyi_progress_candidate', {
      candidateId,
      selectedBossIds,
      expectedRevision,
    });
  },

  /**
   * 忽略进度候选：同周期同一批不再自动出现。
   * 忽略不表示游戏 CD 已释放。
   */
  async rejectCandidate(candidateId: string, expectedRevision: number): Promise<void> {
    await invokeCommand('reject_mingyi_progress_candidate', {
      candidateId,
      expectedRevision,
    });
  },
};
