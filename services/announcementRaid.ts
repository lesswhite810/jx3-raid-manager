// 官网公告 → 新团队副本的服务层封装。
//
// 后端每 6 小时检查一次「距上次扫描是否已满 7 天」，满则自动解析官网公告；
// 前端只在「设置 → 游戏与应用 → 公告来源副本」里手动触发扫描、查看入库结果、修改或删除。
import { invokeCommand } from './invoke';

/** 一次扫描的结果 */
export interface AnnouncementScanResult {
  /** 本次检查过的公告篇数 */
  articlesChecked: number;
  /** 本次实际解析出副本的公告篇数 */
  articlesParsed: number;
  /** 本次新增的副本数量 */
  newRaids: number;
  /** 本次新增的副本名称 */
  newRaidNames: string[];
  /** 面向用户的一句话结果 */
  message: string;
}

/** 公告同步状态 */
export interface AnnouncementStatus {
  /** 上次扫描时间（yyyy-MM-dd HH:mm:ss），从未扫描时为空串 */
  lastScanAt: string;
  /** 上次扫描的一句话结果 */
  lastMessage: string;
  /** 公告来源副本总数 */
  ingestedCount: number;
  /** 已扫描过的公告篇数 */
  scannedArticleCount: number;
}

/** 公告来源副本 */
export interface AnnouncementIngestedRaid {
  articleId: string;
  articleTitle: string;
  articleTime: string;
  raidId: string;
  raidName: string;
  difficulty: '普通' | '英雄' | '挑战';
  playerCount: number;
  notes: string;
  isActive: boolean;
  ingestedAt: string;
  bossNames: string[];
}

/** 修改公告来源副本的入参 */
export interface UpdateIngestedRaidInput {
  articleId: string;
  raidId: string;
  name: string;
  difficulty: '普通' | '英雄' | '挑战';
  playerCount: number;
  notes: string;
  isActive: boolean;
  bossNames: string[];
}

/** 空的扫描结果，用于浏览器预览环境兜底 */
const EMPTY_SCAN_RESULT: AnnouncementScanResult = {
  articlesChecked: 0,
  articlesParsed: 0,
  newRaids: 0,
  newRaidNames: [],
  message: '当前环境不支持公告解析',
};

const EMPTY_STATUS: AnnouncementStatus = {
  lastScanAt: '',
  lastMessage: '',
  ingestedCount: 0,
  scannedArticleCount: 0,
};

/** 把后端返回的空值归一化，避免面板上出现 undefined */
const normalizeStatus = (raw: AnnouncementStatus | null): AnnouncementStatus =>
  raw && typeof raw === 'object' ? { ...EMPTY_STATUS, ...raw } : EMPTY_STATUS;

export const announcementRaidService = {
  /** 立即扫描官网公告（后端会阻塞到扫描结束） */
  async scanNow(): Promise<AnnouncementScanResult> {
    const result = await invokeCommand<AnnouncementScanResult | null>('announcement_scan_now');
    return result ?? EMPTY_SCAN_RESULT;
  },

  /** 读取上次扫描时间与入库数量 */
  async getStatus(): Promise<AnnouncementStatus> {
    return normalizeStatus(await invokeCommand<AnnouncementStatus | null>('announcement_get_status'));
  },

  /** 读取全部公告来源副本 */
  async listIngested(): Promise<AnnouncementIngestedRaid[]> {
    const list = await invokeCommand<AnnouncementIngestedRaid[] | null>('announcement_get_ingested');
    return Array.isArray(list) ? list : [];
  },

  /** 修改一个公告来源副本（名称/难度/人数/备注/启用状态/首领） */
  async update(input: UpdateIngestedRaidInput): Promise<void> {
    await invokeCommand<void>('announcement_update_ingested', { args: input });
  },

  /** 删除一个公告来源副本（不会重新入库） */
  async remove(articleId: string, raidId: string): Promise<void> {
    await invokeCommand<void>('announcement_delete_ingested', { articleId, raidId });
  },
};
