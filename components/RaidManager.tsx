import React, { useState, useMemo, useEffect, useRef, useCallback } from 'react';
import { Raid, Config } from '../types';
import { Trash2, Shield, Power, Star, RefreshCw, Pencil } from 'lucide-react';
import { getRaidKey } from '../utils/raidUtils';
import { toast } from '../utils/toastManager';
import { announcementRaidService, AnnouncementIngestedRaid } from '../services/announcementRaid';
import { injectDefaultBossesForRaids } from '../data/raidBosses';
import { RaidEditModal } from './RaidEditModal';
import { TrialPlaceManager } from './TrialPlaceManager';
import { BaizhanManager } from './BaizhanManager';
import { VersionSelect } from './VersionSelect';
import { TrialPlaceRecord, Account, BaizhanRecord, RaidRecord } from '../types';
import { db } from '../services/db';
import { TrialInProgressWithAccount } from '../services/dropScanner';
import { MingyiProgressCandidate, MingyiProgressCoverage } from '../services/mingyiProgress';
import { useCancellableEffect } from '../hooks/useCancellableEffect';
import { RaidDetail } from './RaidDetail';
import { RaidCdOverview } from './RaidCdOverview';
import { PendingRecordsPanel } from './PendingRecordsPanel';
import { AddRecordModal } from './AddRecordModal';
import { RoleRecordsModal } from './RoleRecordsModal';
import { AddTrialRecordModal } from './AddTrialRecordModal';
import { TrialRoleRecordsModal } from './TrialRoleRecordsModal';
import { AddBaizhanRecordModal } from './AddBaizhanRecordModal';
import { BaizhanRoleRecordsModal } from './BaizhanRoleRecordsModal';
import { useTrialSeasonProgress } from '../hooks/useTrialSeasonProgress';
import { CdCellStatus, CdOverviewRow, PendingRecordScope, resolveActivityCellMode } from '../utils/raidCdOverview';
import { buildRaidRoleVisibilityMap, RaidRoleVisibilityMap } from '../utils/raidRoleUtils';
import { buildWeeklyRaidGroups, SeasonContext, WeeklyRaidGroup } from '../utils/weeklyRaids';
import { getCurrentVersionLevelCap, shouldShowRoleByLevel } from '../utils/roleLevelFilter';
import { DIFFICULTY_COLORS, DIFFICULTY_LABELS, MergedRaid, isStaticRaid } from '../utils/raidDisplay';
import { RaidCollectionView } from './RaidCollectionView';
import { useAppConfig } from '../contexts/AppConfigContext';
import staticRaidsData from '../src-tauri/src/db/static_raids.json';

// 副本卡片的展示顺序按 static_raids.json 的配置顺序（配置越靠后，展示越靠前）。
// 不能依赖 db_get_raids 的返回顺序：新增难度会往 raids 表末尾插一行，改名也会换 id，
// 按插入顺序会把整个副本卡片顶到最前面。这里按静态配置顺序把展示顺序固定住。
const STATIC_RAID_ORDER = new Map<string, number>(
  (staticRaidsData as Array<{ name?: string }>).map((raid, index) => [raid.name ?? '', index]),
);

interface RaidManagerProps {
  raids: Raid[];
  setRaids: React.Dispatch<React.SetStateAction<Raid[]>>;
  records: RaidRecord[];
  setRecords: React.Dispatch<React.SetStateAction<RaidRecord[]>>;
  pendingRecords?: RaidRecord[];
  onEditRecord?: (record: RaidRecord) => void;
  onEditBaizhanRecord?: (record: BaizhanRecord) => void;
  trialRecords: TrialPlaceRecord[];
  baizhanRecords: BaizhanRecord[];
  accounts: Account[];
  config?: Config;
  onRefreshRecords?: () => void;
  onRefreshTrialRecords?: () => void;
  onRefreshBaizhanRecords?: () => void;
  /** 配置变更上抛给 App，避免子组件直连数据库形成双写 */
  onConfigChange?: (updater: (prev: Config) => Config) => void;
  weeklyRaidNames: string[];
  weeklyRaidStatus?: 'loading' | 'success' | 'error';
  /** 本周名单获取失败的具体原因，展示在提示条下方，便于判断是网络还是接口问题 */
  weeklyRaidErrorDetail?: string | null;
  /** 重新获取本周团队秘境，失败后不用重启应用 */
  onReloadWeeklyRaids?: () => void;
  /** 正在打但尚未出终局的试炼列表（来自自动轮询扫描） */
  trialInProgressList?: TrialInProgressWithAccount[];
  /** 茗伊进度候选列表（跨机 CD 补齐，纯进度项），透传给待确认面板 */
  mingyiProgressCandidates?: MingyiProgressCandidate[];
  /** 本周期已确认的茗伊进度覆盖，并入 CD 概览的已清判定 */
  mingyiProgressCoverage?: MingyiProgressCoverage[];
  /** 茗伊进度候选确认/忽略后的刷新回调，透传给待确认面板 */
  onRefreshMingyiProgress?: () => void;
  /** 点击 CD 概览中的角色名称时进入角色详情页 */
  onOpenRoleDetail?: (row: CdOverviewRow) => void;
}

interface RaidCellAction {
  mode: 'add' | 'view';
  raid: Raid;
  row: CdOverviewRow;
}

/** 试炼之地 / 百战单元格的点击目标；record 存在时表示正打开某条待确认记录的确认表单 */
interface ActivityCellAction {
  mode: 'add' | 'view';
  row: CdOverviewRow;
  record?: TrialPlaceRecord;
}

// 用于在下拉框中标识「概览」视图，避免与真实赛季名冲突。
// 概览 = CD 概览表；其余版本值仍按赛季展示副本卡片。
const OVERVIEW_VIEW = '__favorite__';



export const RaidManager: React.FC<RaidManagerProps> = ({
  raids,
  setRaids,
  records,
  setRecords,
  pendingRecords,
  onEditRecord,
  onEditBaizhanRecord,
  trialRecords,
  baizhanRecords,
  accounts,
  config,
  onRefreshRecords,
  onRefreshTrialRecords,
  onRefreshBaizhanRecords,
  onConfigChange,
  weeklyRaidNames,
  weeklyRaidStatus = 'success',
  weeklyRaidErrorDetail = null,
  onReloadWeeklyRaids,
  trialInProgressList,
  mingyiProgressCandidates,
  mingyiProgressCoverage,
  onRefreshMingyiProgress,
  onOpenRoleDetail,
}) => {
  // 当前页面：概览（含 CD 概览表与赛季副本卡片）/ 试炼之地 / 百战 / 单个副本详情由 selectedRaid 控制。
  // 试炼之地与百战不再占据顶部页签，只通过 CD 概览表的列头进入。
  const [activeTab, setActiveTab] = useState<'raid' | 'trial' | 'baizhan'>('raid');
  const [selectedRaid, setSelectedRaid] = useState<Raid | null>(null);
  // 点击 CD 概览里的「待确认」单元格时递增，用于命令式打开待确认弹窗
  const [pendingPanelOpenSignal, setPendingPanelOpenSignal] = useState(0);
  // 打开待确认弹窗时附带的目标范围（某角色某副本）：弹窗只显示范围内的记录
  const [pendingPanelOpenScope, setPendingPanelOpenScope] = useState<PendingRecordScope | null>(null);

  // 具体赛季视图下的面板形态：CD 概览表 / 副本卡片。
  // 默认表格，便于先看进度；需要启用/禁用、收藏或删除副本时切到「副本卡片」。
  const [raidPanelView, setRaidPanelView] = useState<'cd' | 'raids'>('cd');

  // 待删除的副本（副本卡片里的删除按钮触发）：用内联确认弹窗代替原生 confirm。
  // 存的是一组同难度副本（同名同赛季），删除时逐个落库。
  const [pendingDeleteRaid, setPendingDeleteRaid] = useState<Raid[] | null>(null);

  // 待修改的副本（副本卡片里的编辑按钮触发，仅公告来源副本可改）
  const [editingRaid, setEditingRaid] = useState<Raid | null>(null);
  // 公告来源副本索引：raidId → 公告记录，用于判断某条副本是否来自公告解析
  const [ingestedRaids, setIngestedRaids] = useState<AnnouncementIngestedRaid[]>([]);

  // CD 概览单元格点击目标：未清/部分清 → 添加记录，已清 → 查看该角色在该副本的记录
  const [raidCellAction, setRaidCellAction] = useState<RaidCellAction | null>(null);
  const [trialCellAction, setTrialCellAction] = useState<ActivityCellAction | null>(null);
  const [baizhanCellAction, setBaizhanCellAction] = useState<ActivityCellAction | null>(null);

  // 检查是否有角色启用了试炼之地 / 百战
  // 「隐藏非满级角色」开关开启时，等级已知且未达当前版本上限的角色不计入
  const { appConfig } = useAppConfig();
  const hideNonMaxLevelRoles = appConfig?.hideNonMaxLevelRoles ?? false;
  // 当前版本等级上限（sortOrder 最大版本的 levelCap；null 表示未配置，不做等级过滤）
  const [currentLevelCap, setCurrentLevelCap] = useState<number | null>(null);
  const { hasTrialEnabled, hasBaizhanEnabled } = useMemo(() => {
    let trial = false;
    let baizhan = false;
    for (const acc of accounts) {
      if (acc.disabled) continue;
      for (const role of acc.roles) {
        if (role.disabled || role.isClient) continue;
        if (!shouldShowRoleByLevel(role, currentLevelCap, hideNonMaxLevelRoles)) continue;
        if (role.visibility?.trial !== false) trial = true;
        if (role.visibility?.baizhan !== false) baizhan = true;
        if (trial && baizhan) break;
      }
      if (trial && baizhan) break;
    }
    return { hasTrialEnabled: trial, hasBaizhanEnabled: baizhan };
  }, [accounts, currentLevelCap, hideNonMaxLevelRoles]);

  // 当前页面因没有启用角色而不可用时，自动切回概览
  useEffect(() => {
    if (activeTab === 'trial' && !hasTrialEnabled) {
      setActiveTab('raid');
    } else if (activeTab === 'baizhan' && !hasBaizhanEnabled) {
      setActiveTab('raid');
    }
  }, [hasTrialEnabled, hasBaizhanEnabled, activeTab]);

  // 试炼进度周期与试炼之地页共用同一份数据，避免两处次数不一致
  const { trialProgressPeriod } = useTrialSeasonProgress();

  // 副本管理显示模式：current = 直接 CD 概览（无页签）；history = 旧版三页签 + 收藏界面
  const raidViewMode = appConfig?.raidViewMode ?? 'current';
  const isHistoryMode = raidViewMode === 'history';

  const [versionOrderMap, setVersionOrderMap] = useState<Record<string, number>>({});
  const [isOrderLoaded, setIsOrderLoaded] = useState(false);

  // 收藏状态
  const [favoriteRaids, setFavoriteRaids] = useState<Set<string>>(new Set());
  // 标记收藏是否已加载完成，避免在 selectedVersion 初始化时被空状态误导
  const favoritesLoadedRef = useRef(false);
  // 当前赛季上下文：赛季 id 用于同版本内区分新旧赛季，大版本名用于兜底
  // （早期预置副本只写了 version、库中 season_id 为 NULL，只能按大版本判断）。
  const [seasonContext, setSeasonContext] = useState<SeasonContext>({
    currentSeasonId: null,
    currentVersionName: null,
  });

  useCancellableEffect((signal) => {
    const loadSeasonContext = async () => {
      try {
        const season = await db.getCurrentSeason();
        if (signal.cancelled) return;
        const seasonId = Number.isInteger(season?.id) ? (season?.id ?? null) : null;

        let versionName: string | null = null;
        if (season && Number.isInteger(season.versionId)) {
          const versions = await db.getGameVersions();
          if (signal.cancelled) return;
          versionName = versions.find(version => version.id === season.versionId)?.name ?? null;
        }

        setSeasonContext({ currentSeasonId: seasonId, currentVersionName: versionName });
      } catch (err) {
        console.error('Failed to load current season:', err);
      }
    };
    loadSeasonContext();
  }, []);

  // 加载收藏列表
  useCancellableEffect((signal) => {
    const loadFavorites = async () => {
      try {
        const favorites = await db.getFavoriteRaids();
        if (signal.cancelled) return;
        setFavoriteRaids(new Set(favorites));
      } catch (err) {
        console.error('Failed to load favorite raids:', err);
      } finally {
        favoritesLoadedRef.current = true;
      }
    };
    loadFavorites();
  }, []);

  // 切换收藏状态
  const toggleFavorite = async (raidName: string) => {
    try {
      if (favoriteRaids.has(raidName)) {
        await db.removeFavoriteRaid(raidName);
        setFavoriteRaids(prev => {
          const newSet = new Set(prev);
          newSet.delete(raidName);
          return newSet;
        });
        toast.success(`已取消收藏 ${raidName}`);
      } else {
        await db.addFavoriteRaid(raidName);
        setFavoriteRaids(prev => {
          const newSet = new Set(prev);
          newSet.add(raidName);
          return newSet;
        });
        toast.success(`已收藏 ${raidName}`);
      }
    } catch (err) {
      console.error('Failed to toggle favorite:', err);
      toast.error('操作失败，请重试');
    }
  };

  useCancellableEffect((signal) => {
    const fetchVersions = async () => {
      try {
        const cacheKey = 'raid_versions_cache_v2';
        const cache = await db.getCache(cacheKey);
        if (signal.cancelled) return;

        let shouldFetch = true;

        if (cache && cache.updatedAt) {
          const now = new Date();
          const lastUpdate = new Date(cache.updatedAt);
          // 每天早上7点刷新
          const refreshTime = new Date(now);
          refreshTime.setHours(7, 0, 0, 0);

          if (now.getTime() < refreshTime.getTime()) {
            refreshTime.setDate(refreshTime.getDate() - 1);
          }

          if (lastUpdate.getTime() > refreshTime.getTime()) {
            shouldFetch = false;
            const orderMap: Record<string, number> = {};
            (cache.value as string[]).forEach((v: string, i: number) => {
              orderMap[v] = i;
            });
            setVersionOrderMap(orderMap);
          }
        }

        if (shouldFetch) {
          const versions = await db.getRaidVersions();
          if (signal.cancelled) return;
          const orderMap: Record<string, number> = {};
          versions.forEach((v: string, i: number) => {
            orderMap[v] = i;
          });
          setVersionOrderMap(orderMap);
          await db.saveCache(cacheKey, versions);
        }
        if (signal.cancelled) return;
        setIsOrderLoaded(true);
      } catch (err) {
        console.error('Failed to fetch raid versions order', err);
        if (!signal.cancelled) setIsOrderLoaded(true);
      }
    };

    fetchVersions();
  }, []);

  // 加载版本字典（GameVersion[]，含 levelCap），推导当前版本等级上限用于「隐藏非满级角色」过滤
  useCancellableEffect((signal) => {
    const loadLevelCap = async () => {
      try {
        const gameVersions = await db.getGameVersions();
        if (signal.cancelled) return;
        setCurrentLevelCap(getCurrentVersionLevelCap(gameVersions));
      } catch (err) {
        console.error('Failed to load game versions for level cap:', err);
        if (!signal.cancelled) setCurrentLevelCap(null);
      }
    };
    loadLevelCap();
  }, []);

  // 单副本级别的角色禁用配置（详情页的启用/禁用开关）。
  // 概览表按列判定「不适用」需要它，口径与详情页一致，因此在概览可见时加载。
  // 依赖 selectedRaid：从详情页返回（selectedRaid 变回 null）时重新拉取，保证刚刚的启用/禁用立刻生效。
  const [raidRoleVisibility, setRaidRoleVisibility] = useState<RaidRoleVisibilityMap>(new Map());
  useCancellableEffect((signal) => {
    const loadRaidRoleVisibility = async () => {
      try {
        const entries = await db.getAllRaidRoleVisibility();
        if (signal.cancelled) return;
        setRaidRoleVisibility(buildRaidRoleVisibilityMap(entries));
      } catch (err) {
        console.error('Failed to load raid role visibility:', err);
        if (!signal.cancelled) setRaidRoleVisibility(new Map());
      }
    };
    loadRaidRoleVisibility();
  }, [selectedRaid]);

  const versions = useMemo(() => {
    const versionSet = new Set<string>();
    raids.forEach(raid => {
      if (raid.version) {
        versionSet.add(raid.version);
      }
    });

    return Array.from(versionSet).sort((a, b) => {
      const orderA = versionOrderMap[a] !== undefined ? versionOrderMap[a] : 999;
      const orderB = versionOrderMap[b] !== undefined ? versionOrderMap[b] : 999;
      return orderA - orderB;
    });
  }, [raids, versionOrderMap]);

  // 默认选择最新版本（由于需要等待后端字典加载完毕，故初始化为空/降级值，随后通过效应重置）
  const [selectedVersion, setSelectedVersion] = useState<string>('all');

  const weeklyRaidGroups = useMemo<WeeklyRaidGroup[]>(
    () => buildWeeklyRaidGroups(raids, weeklyRaidNames, favoriteRaids, seasonContext),
    [raids, weeklyRaidNames, favoriteRaids, seasonContext],
  );

  // 本周团队秘境区域已经展示过的难度（按副本难度 key）。
  // 收藏区按 key 去重，而不是按副本名：历史赛季副本在本周区只展示 10 人难度，
  // 其 25 人难度仍需留在收藏区，否则用户会失去这些难度的入口。
  const weeklyCoveredRaidKeys = useMemo(
    () => new Set(weeklyRaidGroups.flatMap(group => group.raids.map(getRaidKey))),
    [weeklyRaidGroups],
  );

  // 计算收藏的副本列表（只显示激活的难度）
  // 顺序由后端按版本排序返回；已在本周团队秘境展示过的难度不再重复
  const favoriteMergedRaids = useMemo(() => {
    const favoriteList: MergedRaid[] = [];

    // 按副本名称分组，保持 favoriteRaids 的顺序（后端已按版本排序）
    const nameGroups = new Map<string, Raid[]>();
    raids.forEach(raid => {
      // 只处理收藏的副本
      if (!favoriteRaids.has(raid.name)) return;
      // 该难度已在本周团队秘境区域展示
      if (weeklyCoveredRaidKeys.has(getRaidKey(raid))) return;
      // 只显示激活的难度
      if (!raid.isActive) return;

      const key = raid.name;
      if (!nameGroups.has(key)) {
        nameGroups.set(key, []);
      }
      nameGroups.get(key)!.push(raid);
    });

    // 按照 favoriteRaids 的顺序（Set 保持插入顺序，后端已按版本排序）
    favoriteRaids.forEach(raidName => {
      const raidList = nameGroups.get(raidName);
      if (!raidList || raidList.length === 0) return;

      const difficultyLabels: { [key: string]: string } = {};
      const hasMultiplePlayerCounts = new Set(raidList.map(r => r.playerCount)).size > 1;

      raidList.forEach(raid => {
        const key = getRaidKey(raid);
        const difficultyLabel = DIFFICULTY_LABELS[raid.difficulty];
        if (hasMultiplePlayerCounts) {
          difficultyLabels[key] = `${raid.playerCount}人${difficultyLabel}`;
        } else {
          difficultyLabels[key] = difficultyLabel;
        }
      });

      const sortedRaids = [...raidList].sort((a, b) => {
        const playerCountOrder = { 10: 0, 25: 1 };
        const difficultyOrder: Record<string, number> = { '普通': 0, '英雄': 1, '挑战': 2 };
        if (playerCountOrder[a.playerCount] !== playerCountOrder[b.playerCount]) {
          return playerCountOrder[a.playerCount] - playerCountOrder[b.playerCount];
        }
        return difficultyOrder[a.difficulty] - difficultyOrder[b.difficulty];
      });

      favoriteList.push({
        name: raidName,
        version: sortedRaids[0].version || '其他',
        raids: sortedRaids,
        isActive: true,
        disabled: false,
        difficultyLabels
      });
    });

    return favoriteList;
  }, [raids, favoriteRaids, weeklyCoveredRaidKeys]);

  const hasCollectionEntries = favoriteMergedRaids.length > 0 || weeklyRaidGroups.length > 0 || weeklyRaidStatus !== 'success';

  // 初始化 / 校正 selectedVersion：等收藏与版本字典都加载完后再决定默认视图
  useEffect(() => {
    if (!favoritesLoadedRef.current || !isOrderLoaded || versions.length === 0) {
      return;
    }

    setSelectedVersion((prev) => {
      // 概览视图但已无任何可展示内容：回退到最新版本
      if (prev === OVERVIEW_VIEW && !hasCollectionEntries) {
        return versions[0];
      }
      // 概览视图且有内容：保留
      if (prev === OVERVIEW_VIEW) {
        return prev;
      }
      // 用户已主动选择一个真实赛季：保留
      if (versions.includes(prev)) {
        return prev;
      }
      // 初始值 'all' 或不在现存列表里：有内容则默认进入概览视图，否则推到数组首位（最新版本）
      return hasCollectionEntries ? OVERVIEW_VIEW : versions[0];
    });
  }, [versions, isOrderLoaded, favoriteMergedRaids, hasCollectionEntries]);

  // 删除确认弹窗支持 Esc 取消（与项目内其他对话框一致）
  useEffect(() => {
    if (!pendingDeleteRaid) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setPendingDeleteRaid(null);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [pendingDeleteRaid]);

  // 读取公告来源副本索引：卡片上据此决定「编辑」按钮是否可用、删除走哪条命令。
  // 读取失败不打扰用户——退化为「全部当作手动副本」，编辑按钮自然不可用。
  const reloadIngestedRaids = useCallback(async () => {
    try {
      const list = await announcementRaidService.listIngested();
      setIngestedRaids(list);
    } catch (error) {
      console.error('Failed to load announcement raids:', error);
    }
  }, []);

  useEffect(() => {
    reloadIngestedRaids();
  }, [reloadIngestedRaids]);

  const ingestedRaidIds = useMemo(
    () => new Set(ingestedRaids.map(item => item.raidId)),
    [ingestedRaids],
  );

  // 保存修改后重新拉取副本：名称/难度/人数可能变了，主键与 BOSS 行都会跟着变
  const handleRaidSaved = useCallback(async () => {
    try {
      const latest = await db.getRaids();
      setRaids(injectDefaultBossesForRaids(latest));
      await reloadIngestedRaids();
    } catch (error) {
      console.error('Failed to reload raids:', error);
      toast.error('副本已保存，但列表刷新失败，请重启应用后查看');
    }
  }, [reloadIngestedRaids, setRaids]);

  const filteredRaids = useMemo(() => {
    return raids.filter(raid => raid.version === selectedVersion);
  }, [raids, selectedVersion]);

  const groupedRaids = useMemo(() => {
    const groups: Record<string, Raid[]> = {};
    filteredRaids.forEach(raid => {
      const version = raid.version || '其他';
      if (!groups[version]) {
        groups[version] = [];
      }
      groups[version].push(raid);
    });

    Object.keys(groups).forEach(version => {
      groups[version].reverse();
      groups[version].sort((a, b) => {
        const orderA = STATIC_RAID_ORDER.get(a.name);
        const orderB = STATIC_RAID_ORDER.get(b.name);
        if (orderA !== undefined && orderB !== undefined) return orderB - orderA;
        if (orderA === undefined && orderB === undefined) return 0;
        return orderA === undefined ? -1 : 1;
      });
    });

    return groups;
  }, [filteredRaids]);

  const mergedGroupedRaids = useMemo(() => {
    const mergedGroups: Record<string, MergedRaid[]> = {};

    Object.entries(groupedRaids).forEach(([version, versionRaids]) => {
      const mergedRaids: MergedRaid[] = [];

      // 首先按人数类型分组
      const raidsByPlayerCount: Record<number, Raid[]> = {
        10: [],
        25: []
      };

      versionRaids.forEach(raid => {
        raidsByPlayerCount[raid.playerCount].push(raid);
      });

      // 处理每个副本名称
      const nameGroups = new Map<string, Raid[]>();
      versionRaids.forEach(raid => {
        const key = raid.name;
        if (!nameGroups.has(key)) {
          nameGroups.set(key, []);
        }
        nameGroups.get(key)!.push(raid);
      });

      nameGroups.forEach((raids, name) => {
        const difficultyLabels: { [key: string]: string } = {};

        // 只处理难度标签，不修改 isActive 状态
        const hasMultiplePlayerCounts = new Set(raids.map(r => r.playerCount)).size > 1;

        raids.forEach(raid => {
          const key = getRaidKey(raid);
          const difficultyLabel = DIFFICULTY_LABELS[raid.difficulty];

          // 如果存在多种人数版本，在标签中添加人数标识
          if (hasMultiplePlayerCounts) {
            difficultyLabels[key] = `${raid.playerCount}人${difficultyLabel}`;
          } else {
            difficultyLabels[key] = difficultyLabel;
          }
        });

        const sortedRaids = raids.sort((a, b) => {
          const playerCountOrder = { 10: 0, 25: 1 };
          const difficultyOrder: Record<string, number> = { '普通': 0, '英雄': 1, '挑战': 2 };

          if (playerCountOrder[a.playerCount] !== playerCountOrder[b.playerCount]) {
            return playerCountOrder[a.playerCount] - playerCountOrder[b.playerCount];
          }

          return difficultyOrder[a.difficulty] - difficultyOrder[b.difficulty];
        });

        const mergedRaid: MergedRaid = {
          name,
          version: raids[0].version || '其他',
          raids: sortedRaids,
          isActive: sortedRaids.some(r => r.isActive),
          disabled: sortedRaids.every(r => !r.isActive),
          difficultyLabels
        };
        mergedRaids.push(mergedRaid);
      });

      // 这里不再需要对版本下的副本数组按版本再次排序，因为它们本身就是同一个版本的副本。
      // 如果是为了某种内部顺序，我们可以保留原状或按名称排序
      mergedGroups[version] = mergedRaids;
    });

    return mergedGroups;
  }, [groupedRaids]);



  const toggleRaidStatus = (name: string) => {
    const raidsWithName = raids.filter(r => r.name === name);
    if (raidsWithName.length === 0) return;

    const currentActiveCount = raidsWithName.filter(r => r.isActive).length;
    const newStatus = currentActiveCount === 0;

    setRaids(prev => prev.map(r => {
      if (r.name === name) {
        return { ...r, isActive: newStatus };
      }
      return r;
    }));

    const raidName = raidsWithName[0].name;
    toast.success(`${raidName} 已${newStatus ? '启用所有难度' : '禁用所有难度'}`);
  };

  const toggleRaidDifficultyStatus = (key: string) => {
    setRaids(prev => prev.map(r => {
      if (getRaidKey(r) === key) {
        const newStatus = !r.isActive;
        return { ...r, isActive: newStatus };
      }
      return r;
    }));

    const raid = raids.find(r => getRaidKey(r) === key);
    if (raid) {
      const isNowActive = !raid.isActive;
      toast.success(`${raid.name} - ${DIFFICULTY_LABELS[raid.difficulty]} 已${isNowActive ? '启用' : '禁用'}`);
    }
  };

  // 确认删除副本：先落库再改 UI（自动保存默认不删行，必须显式调用删除命令）
  const confirmDeleteRaid = () => {
    if (!pendingDeleteRaid) return;
    const deleting = pendingDeleteRaid;
    setPendingDeleteRaid(null);
    deleting.forEach(raid => {
      const key = getRaidKey(raid);
      const fromAnnouncement = ingestedRaids.find(item => item.raidId === key);
      // 公告来源副本必须走公告删除命令：它会同时清掉 announcement_ingest 记录，
      // 否则下次扫描同一条公告会把副本重新入库。
      const removeTask = fromAnnouncement
        ? announcementRaidService.remove(fromAnnouncement.articleId, fromAnnouncement.raidId)
        : db.deleteRaidStructured(key);
      removeTask
        .then(() => {
          setRaids(prev => prev.filter(r => getRaidKey(r) !== key));
          if (fromAnnouncement) {
            setIngestedRaids(prev => prev.filter(item => item.raidId !== key));
          }
        })
        .catch(error => {
          console.error('删除副本失败:', error);
          toast.error(`删除「${raid.name}」失败，请重试`);
        });
    });
  };

  // ==== CD 概览单元格点击：未清/部分清去补记录，已清去看记录 ====

  const handleRaidCellClick = (raid: Raid, row: CdOverviewRow, status: CdCellStatus) => {
    setRaidCellAction({ mode: status === 'complete' ? 'view' : 'add', raid, row });
  };

  const handleTrialCellClick = (row: CdOverviewRow, status: CdCellStatus) => {
    const mode = resolveActivityCellMode(status);
    if (mode === null) return;
    // 待确认 / 已清都进记录列表：待确认要在列表里选中记录再确认，不能当成一次新增直接补录
    if (mode === 'add') {
      // 试炼记录要挂在某个大版本的进度周期下，周期没就绪时先不让补录，避免记到错误赛季
      if (trialProgressPeriod === undefined) {
        toast.info('试炼进度数据正在加载，请稍后再试');
        return;
      }
      if (trialProgressPeriod === null) {
        toast.error('无法确定当前试炼大版本，请检查赛季配置后重试');
        return;
      }
    }
    setTrialCellAction({ mode, row });
  };

  const handleBaizhanCellClick = (row: CdOverviewRow, status: CdCellStatus) => {
    const mode = resolveActivityCellMode(status);
    if (mode === null) return;
    setBaizhanCellAction({ mode, row });
  };

  // 在试炼记录列表里点「补录确认」等按钮：复用新增弹窗的 initialRecord 确认流程
  const handleConfirmTrialRecord = (record: TrialPlaceRecord) => {
    setTrialCellAction(prev => (prev ? { mode: 'add', row: prev.row, record } : null));
  };

  const handleAddRaidRecord = async (recordData: Partial<RaidRecord>) => {
    try {
      await db.addRecord(recordData as RaidRecord);
      onRefreshRecords?.();
      toast.success('记录添加成功');
    } catch (error) {
      console.error('添加记录失败:', error);
      toast.error('添加记录失败，请重试');
    }
  };

  const handleAddTrialRecord = async (
    record: TrialPlaceRecord,
    options?: { preserveFlippedIndex?: boolean }
  ) => {
    try {
      await db.addTrialRecord(record, options?.preserveFlippedIndex);
      onRefreshTrialRecords?.();
    } catch (error) {
      console.error('添加试炼记录失败:', error);
      toast.error('添加试炼记录失败，请重试');
    }
  };

  const handleAddBaizhanRecord = async (record: BaizhanRecord) => {
    try {
      await db.addBaizhanRecord(record);
      onRefreshBaizhanRecords?.();
    } catch (error) {
      console.error('添加百战记录失败:', error);
      toast.error('添加百战记录失败，请重试');
    }
  };

  const handleDeleteTrialRecord = async (recordId: string) => {
    try {
      await db.deleteTrialRecord(recordId);
      onRefreshTrialRecords?.();
      toast.success('删除试炼记录成功');
    } catch (error) {
      console.error('删除试炼记录失败:', error);
      toast.error('删除试炼记录失败');
    }
  };

  const handleDeleteBaizhanRecord = async (recordId: string) => {
    try {
      await db.deleteBaizhanRecord(recordId);
      onRefreshBaizhanRecords?.();
      toast.success('删除百战记录成功');
    } catch (error) {
      console.error('删除百战记录失败:', error);
      toast.error('删除百战记录失败');
    }
  };

  const handleUpdateTrialDrawFlippedIndex = async (
    _recordId: string,
    drawId: string,
    flippedIndex: number | null
  ) => {
    try {
      await db.updateTrialDrawFlippedIndex(_recordId, drawId, flippedIndex);
      onRefreshTrialRecords?.();
    } catch (error) {
      console.error('更新翻牌牌位失败:', error);
      toast.error('更新翻牌牌位失败');
    }
  };

  const handleUpdateTrialDrawEquipment = async (
    _recordId: string,
    drawId: string,
    cardIndex: number,
    equipmentId: string | null
  ) => {
    // 失败要抛回装备选择弹窗，由弹窗就地提示并保留草稿，避免用户以为已经保存。
    try {
      await db.updateTrialDrawEquipment(drawId, cardIndex, equipmentId);
      onRefreshTrialRecords?.();
    } catch (error) {
      console.error('更新翻牌装备失败:', error);
      throw error;
    }
  };

  return (
    <div className="flex flex-col h-full gap-4">
      {/* 历史模式还原旧版页签；当前模式无页签，试炼之地与百战从 CD 概览表头进入 */}
      {isHistoryMode && (
        <div className="flex gap-2 border-b border-base pb-1 flex-shrink-0">
          <button
            onClick={() => { setActiveTab('raid'); setSelectedRaid(null); }}
            className={`px-4 py-2 text-sm font-medium rounded-t-lg transition-colors relative top-px ${activeTab === 'raid' ? 'bg-base text-primary border border-base border-b-transparent' : 'text-muted hover:text-main hover:bg-base/50'}`}
          >
            团队副本
          </button>
          {hasTrialEnabled && (
            <button
              onClick={() => { setActiveTab('trial'); setSelectedRaid(null); }}
              className={`px-4 py-2 text-sm font-medium rounded-t-lg transition-colors relative top-px ${activeTab === 'trial' ? 'bg-base text-primary border border-base border-b-transparent' : 'text-muted hover:text-main hover:bg-base/50'}`}
            >
              试炼之地
            </button>
          )}
          {hasBaizhanEnabled && (
            <button
              onClick={() => { setActiveTab('baizhan'); setSelectedRaid(null); }}
              className={`px-4 py-2 text-sm font-medium rounded-t-lg transition-colors relative top-px ${activeTab === 'baizhan' ? 'bg-base text-primary border border-base border-b-transparent' : 'text-muted hover:text-main hover:bg-base/50'}`}
            >
              百战
            </button>
          )}
        </div>
      )}
      <div
        id="raid-panel-content"
        role={!isHistoryMode && selectedVersion !== OVERVIEW_VIEW ? 'tabpanel' : undefined}
        aria-labelledby={!isHistoryMode && selectedVersion !== OVERVIEW_VIEW
          ? (raidPanelView === 'cd' ? 'raid-panel-tab-cd' : 'raid-panel-tab-raids')
          : undefined}
        className="flex-1 min-h-0 overflow-y-auto pr-1 space-y-6"
      >
      {activeTab === 'baizhan' ? (
        <div className="space-y-4">
          {!isHistoryMode && (
            <button
              onClick={() => setActiveTab('raid')}
              className="flex items-center gap-2 text-sm text-muted hover:text-main transition-colors"
            >
              ← 返回概览
            </button>
          )}
          <BaizhanManager
            records={baizhanRecords}
            accounts={accounts}
            onEditRecord={onEditBaizhanRecord}
            onRefreshRecords={onRefreshBaizhanRecords}
          />
        </div>
      ) : activeTab === 'trial' ? (
        <div className="space-y-4">
          {!isHistoryMode && (
            <button
              onClick={() => setActiveTab('raid')}
              className="flex items-center gap-2 text-sm text-muted hover:text-main transition-colors"
            >
              ← 返回概览
            </button>
          )}
          <TrialPlaceManager
            records={trialRecords}
            accounts={accounts}
            config={config}
            onRefreshRecords={onRefreshTrialRecords}
            onConfigChange={onConfigChange}
          />
        </div>
      ) : selectedRaid ? (
        <RaidDetail
          key={`raidDetail-${getRaidKey(selectedRaid)}`}
          raid={selectedRaid}
          accounts={accounts}
          records={records}
          onBack={() => setSelectedRaid(null)}
          setRecords={setRecords}
          onEditRecord={onEditRecord}
          onRefreshRecords={onRefreshRecords}
          mingyiProgressCoverage={mingyiProgressCoverage}
        />
      ) : (
        <>
          <div className="flex flex-col sm:flex-row justify-between items-start sm:items-center gap-4">
              <h2 className="text-ds-2xl font-bold font-display text-main">副本管理</h2>
            <div className="flex gap-2 items-center flex-wrap justify-end">
              <PendingRecordsPanel
                records={pendingRecords ?? []}
                raids={raids}
                accounts={accounts}
                onRefreshRecords={onRefreshRecords}
                onRefreshTrialRecords={onRefreshTrialRecords}
                openSignal={pendingPanelOpenSignal}
                openScope={pendingPanelOpenScope}
                trialInProgressList={trialInProgressList}
                mingyiProgressCandidates={mingyiProgressCandidates}
                onRefreshMingyiProgress={onRefreshMingyiProgress}
              />
              {versions.length > 0 && (
                <VersionSelect
                  value={selectedVersion}
                  onChange={setSelectedVersion}
                  options={[
                    ...(hasCollectionEntries
                      ? [{ value: OVERVIEW_VIEW, label: isHistoryMode ? '收藏' : '概览' }]
                      : []),
                    ...versions.map(version => ({ value: version, label: version })),
                  ]}
                />
              )}
            </div>
          </div>

          {/* 当前模式下选定具体赛季：视图切换单独成一行页签，与右上角的操作按钮
              （扫描本周 / 待确认 / 版本下拉）分开，避免把「看什么」和「做什么」混在一起。
              只在切到具体赛季时渲染；概览视图没有视图切换，不再用空占位撑高，
              否则标题与表格之间会多出一段明显空白。 */}
          {!isHistoryMode && selectedVersion !== OVERVIEW_VIEW && (
            <div className="flex-shrink-0">
              <div className="flex gap-2 border-b border-base pb-1" role="tablist" aria-label="切换当前版本的展示方式">
                <button
                  id="raid-panel-tab-cd"
                  type="button"
                  role="tab"
                  aria-selected={raidPanelView === 'cd'}
                  aria-controls="raid-panel-content"
                  tabIndex={raidPanelView === 'cd' ? 0 : -1}
                  onClick={() => setRaidPanelView('cd')}
                  className={`px-4 py-2 text-sm font-medium rounded-t-lg transition-colors relative top-px ${raidPanelView === 'cd' ? 'bg-base text-primary border border-base border-b-transparent' : 'text-muted hover:text-main hover:bg-base/50'}`}
                >
                  CD 概览
                </button>
                <button
                  id="raid-panel-tab-raids"
                  type="button"
                  role="tab"
                  aria-selected={raidPanelView === 'raids'}
                  aria-controls="raid-panel-content"
                  tabIndex={raidPanelView === 'raids' ? 0 : -1}
                  onClick={() => setRaidPanelView('raids')}
                  className={`px-4 py-2 text-sm font-medium rounded-t-lg transition-colors relative top-px ${raidPanelView === 'raids' ? 'bg-base text-primary border border-base border-b-transparent' : 'text-muted hover:text-main hover:bg-base/50'}`}
                >
                  副本卡片
                </button>
              </div>
            </div>
          )}

          {/* 历史模式沿用旧版的右键提示条；当前模式用概览表内的说明文字代替 */}
          {isHistoryMode && (
            <div className="bg-ds-info-soft border border-ds-info/40 rounded-card p-3 text-center text-ds-md text-ds-info-strong">
              右键难度框可单独禁用/启用
            </div>
          )}

          {/* 历史模式：团队副本页保持旧版收藏界面（本周末团队秘境 + 收藏副本卡片）。
              当前模式：CD 概览，一眼看出各角色在本周团队秘境、收藏副本、试炼之地与百战的进度。 */}
          {isHistoryMode ? (
            selectedVersion === OVERVIEW_VIEW && (
              <RaidCollectionView
                weeklyRaidGroups={weeklyRaidGroups}
                weeklyRaidStatus={weeklyRaidStatus}
                weeklyRaidErrorDetail={weeklyRaidErrorDetail}
                onReloadWeeklyRaids={onReloadWeeklyRaids}
                favoriteMergedRaids={favoriteMergedRaids}
                favoriteRaids={favoriteRaids}
                onToggleFavorite={toggleFavorite}
                onToggleRaidStatus={toggleRaidStatus}
                onToggleRaidDifficultyStatus={toggleRaidDifficultyStatus}
                onSelectRaid={setSelectedRaid}
                setRaids={setRaids}
              />
            )
          ) : (
            selectedVersion === OVERVIEW_VIEW && (
              <RaidCdOverview
                raids={raids}
                accounts={accounts}
                records={records}
                trialRecords={trialRecords}
                baizhanRecords={baizhanRecords}
                trialProgressPeriod={trialProgressPeriod}
                trialInProgressList={trialInProgressList}
                mingyiCoverage={mingyiProgressCoverage}
                mingyiCandidates={mingyiProgressCandidates}
                raidRoleVisibility={raidRoleVisibility}
                weeklyRaidNames={weeklyRaidNames}
                favoriteRaids={favoriteRaids}
                seasonContext={seasonContext}
                versionOrder={versionOrderMap}
                showWeeklyRaids={appConfig?.showWeeklyRaids ?? true}
                levelCap={currentLevelCap}
                hideNonMaxLevelRoles={hideNonMaxLevelRoles}
                loading={weeklyRaidStatus === 'loading'}
                emptyLabel="暂无 CD 数据：请先在「账号管理」添加账号与角色，或在右上角切换到具体赛季查看「副本卡片」。"
                onOpenRaid={setSelectedRaid}
                onOpenTrial={() => setActiveTab('trial')}
                onOpenBaizhan={() => setActiveTab('baizhan')}
                onRequestConfirmRaid={scope => {
                  setPendingPanelOpenScope(scope);
                  setPendingPanelOpenSignal(prev => prev + 1);
                }}
                onOpenRaidCell={handleRaidCellClick}
                onOpenTrialCell={handleTrialCellClick}
                onOpenBaizhanCell={handleBaizhanCellClick}
                onOpenRoleDetail={onOpenRoleDetail}
              />
            )
          )}

          {/* 历史模式的提示由收藏界面自己给出，这里只负责当前模式的 CD 概览，避免同一句提示出现两次 */}
          {selectedVersion === OVERVIEW_VIEW && !isHistoryMode && weeklyRaidStatus !== 'success' && (
            <div className="rounded-card border border-ds-warning-soft bg-ds-warning-soft px-3 py-2 text-sm text-ds-warning-strong">
              <div className="flex items-start justify-between gap-3">
                <span>
                  {weeklyRaidStatus === 'loading'
                    ? '正在获取本周团队秘境…'
                    : '本周团队秘境获取失败，CD 概览仅包含已收藏副本。'}
                </span>
                {weeklyRaidStatus === 'error' && onReloadWeeklyRaids && (
                  <button
                    type="button"
                    onClick={onReloadWeeklyRaids}
                    className="shrink-0 flex items-center gap-1 rounded-tag border border-ds-warning-strong px-2 py-0.5 text-xs hover:bg-ds-warning-soft transition-colors"
                  >
                    <RefreshCw size={12} />
                    重新获取
                  </button>
                )}
              </div>
              {weeklyRaidStatus === 'error' && weeklyRaidErrorDetail && (
                <p className="mt-1 text-xs opacity-80 break-all">{weeklyRaidErrorDetail}</p>
              )}
            </div>
          )}

          {/* 当前模式下选定具体赛季：默认铺一张只含该赛季副本的 CD 概览表，
              切到「副本卡片」再显示可启用/禁用、收藏、删除的副本卡片。 */}
          {!isHistoryMode && selectedVersion !== OVERVIEW_VIEW && raidPanelView === 'cd' && (
            <RaidCdOverview
              raids={raids}
              accounts={accounts}
              records={records}
              trialRecords={trialRecords}
              baizhanRecords={baizhanRecords}
              trialProgressPeriod={trialProgressPeriod}
              trialInProgressList={trialInProgressList}
              mingyiCoverage={mingyiProgressCoverage}
              mingyiCandidates={mingyiProgressCandidates}
              raidRoleVisibility={raidRoleVisibility}
              weeklyRaidNames={weeklyRaidNames}
              favoriteRaids={favoriteRaids}
              seasonContext={seasonContext}
              versionOrder={versionOrderMap}
              showWeeklyRaids={appConfig?.showWeeklyRaids ?? true}
              levelCap={currentLevelCap}
              hideNonMaxLevelRoles={hideNonMaxLevelRoles}
              versionFilter={selectedVersion}
              title={`${selectedVersion} CD 概览`}
              emptyLabel="该版本下没有已启用的副本，切换到「副本卡片」可启用副本难度。"
              onOpenRaid={setSelectedRaid}
              onOpenTrial={() => setActiveTab('trial')}
              onOpenBaizhan={() => setActiveTab('baizhan')}
              onRequestConfirmRaid={scope => {
                setPendingPanelOpenScope(scope);
                setPendingPanelOpenSignal(prev => prev + 1);
              }}
              onOpenRaidCell={handleRaidCellClick}
              onOpenTrialCell={handleTrialCellClick}
              onOpenBaizhanCell={handleBaizhanCellClick}
              onOpenRoleDetail={onOpenRoleDetail}
            />
          )}

          {selectedVersion !== OVERVIEW_VIEW && (isHistoryMode || raidPanelView === 'raids') && (Object.keys(mergedGroupedRaids).length > 0 ? (
            versions.map(version => {
              const versionRaids = mergedGroupedRaids[version];
              if (!versionRaids) return null;

              return (
                <div key={version} className="space-y-4">
                  <div className="flex items-center gap-3">
                    <div className="h-px bg-border flex-1"></div>
                    <h3 className="text-sm font-bold text-muted uppercase tracking-wider bg-base px-3 py-1 rounded-tag border border-border">
                      {version}
                    </h3>
                    <div className="h-px bg-border flex-1"></div>
                  </div>
                  <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4 gap-3 sm:gap-4">
                    {versionRaids.map(mergedRaid => {
                      const isRaidActive = mergedRaid.isActive && mergedRaid.raids.some(r => r.isActive);
                      const isStatic = mergedRaid.raids.some(r => isStaticRaid(r));
                      const isDisabled = mergedRaid.disabled;
                      return (
                        <div
                          key={getRaidKey(mergedRaid.raids[0])}
                          className={`p-4 rounded-card border transition-all duration-200 relative group
                        ${isDisabled
                              ? 'border-base bg-base opacity-70'
                              : 'bg-surface border-base hover:border-primary/50 hover:shadow-sm'
                            }`}
                        >
                          <div className="flex justify-between items-start mb-3">
                            <div className="flex items-center gap-2">
                              <span className={`p-1.5 rounded-lg ${isDisabled ? 'bg-base text-muted' : 'bg-primary/10 text-primary'}`}>
                                <Shield size={16} />
                              </span>
                              <div>
                                <h3 className={`font-semibold text-sm ${isDisabled ? 'text-muted' : 'text-main'}`}>{mergedRaid.name}</h3>
                              </div>
                            </div>
                            <div className="flex items-center gap-2">
                              <button
                                onClick={(e) => {
                                  e.stopPropagation();
                                  toggleFavorite(mergedRaid.name);
                                }}
                                className={`transition-all p-1 rounded-md ${
                                  favoriteRaids.has(mergedRaid.name)
                                    ? 'text-ds-warning-strong hover:text-ds-warning-strong hover:bg-ds-warning-soft'
                                    : 'text-muted hover:text-ds-warning-strong hover:bg-ds-warning-soft/50'
                                }`}
                                title={favoriteRaids.has(mergedRaid.name) ? '取消收藏' : '收藏此副本'}
                              >
                                <Star size={16} fill={favoriteRaids.has(mergedRaid.name) ? 'currentColor' : 'none'} />
                              </button>
                              <button
                                type="button"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  toggleRaidStatus(mergedRaid.name);
                                }}
                                className={`transition-all p-1 rounded-md ${isDisabled
                                  ? 'text-muted hover:text-main hover:bg-base'
                                  : isRaidActive
                                    ? 'text-ds-success-strong hover:text-ds-success-strong hover:bg-ds-success-soft'
                                    : 'text-muted hover:text-main hover:bg-base'
                                  }`}
                                title={isDisabled ? '启用此副本' : '禁用此副本（所有难度）'}
                                aria-label={`${mergedRaid.name}：${isDisabled ? '已禁用，点击启用' : isRaidActive ? '启用中，点击禁用所有难度' : '部分禁用，点击禁用所有难度'}`}
                                aria-pressed={!isDisabled && isRaidActive}
                              >
                                <Power size={16} />
                              </button>
                              <button
                                type="button"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  if (isStatic) return;
                                  setEditingRaid(mergedRaid.raids[0]);
                                }}
                                disabled={isStatic || !mergedRaid.raids.some(r => ingestedRaidIds.has(getRaidKey(r)))}
                                className={`transition-colors p-1 rounded-md ${isStatic || !mergedRaid.raids.some(r => ingestedRaidIds.has(getRaidKey(r)))
                                  ? 'text-muted cursor-not-allowed opacity-50'
                                  : 'text-muted hover:text-primary hover:bg-base'
                                  }`}
                                title={
                                  isStatic
                                    ? '预制副本不能修改'
                                    : mergedRaid.raids.some(r => ingestedRaidIds.has(getRaidKey(r)))
                                      ? `修改「${mergedRaid.name}」`
                                      : '只有从官网公告解析出的副本可以修改'
                                }
                                aria-label={`修改「${mergedRaid.name}」`}
                              >
                                <Pencil size={16} />
                              </button>
                              <button
                                type="button"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  if (isStatic) return; // 预制副本不可删除，按钮已 disabled
                                  setPendingDeleteRaid(mergedRaid.raids);
                                }}
                                disabled={isStatic}
                                className={`transition-colors p-1 rounded-md ${isStatic
                                  ? 'text-muted cursor-not-allowed opacity-50'
                                  : 'text-muted hover:text-red-500 dark:hover:text-red-400 hover:bg-red-50 dark:hover:bg-red-950/40'
                                  }`}
                                title={isStatic ? '预制副本不能删除，只能禁用' : `删除「${mergedRaid.name}」`}
                                aria-label={isStatic ? '预制副本不能删除，只能禁用' : `删除「${mergedRaid.name}」`}
                              >
                                <Trash2 size={16} />
                              </button>
                            </div>
                          </div>

                          <div className="flex items-center gap-2 mb-3 flex-wrap justify-center sm:justify-start">
                            {mergedRaid.raids.map(raid => {
                              const label = mergedRaid.difficultyLabels[getRaidKey(raid)] || DIFFICULTY_LABELS[raid.difficulty];
                              const isSpecialRaid = raid.name === '会战弓月城' || raid.name === '缚罪之渊';
                              const difficultyTitle = raid.isActive
                                ? `${label} - 点击进入详情，可用右侧开关或右键切换状态`
                                : `已禁用 - ${label} - 可用右侧开关或右键启用${!isSpecialRaid ? '（默认禁用）' : ''}`;
                              return (
                                <div
                                  key={getRaidKey(raid)}
                                  className={`inline-flex items-center justify-center rounded border transition-all min-w-[60px] ${raid.isActive
                                    ? DIFFICULTY_COLORS[raid.difficulty]
                                    : 'bg-base text-muted border-base opacity-60'
                                    }`}
                                >
                                  <button
                                    type="button"
                                    onClick={() => setSelectedRaid(raid)}
                                    onContextMenu={(e) => {
                                      e.preventDefault();
                                      e.stopPropagation();
                                      toggleRaidDifficultyStatus(getRaidKey(raid));
                                    }}
                                    className="px-2 py-1 text-xs font-medium text-center cursor-pointer"
                                    title={difficultyTitle}
                                    aria-label={`${label}${raid.isActive ? '（已启用）' : '（已禁用）'}，点击进入详情`}
                                  >
                                    {label}
                                  </button>
                                  {/* 显式启停开关常驻显示，避免图标隐藏导致文字看起来偏左，也不靠右键这一隐藏交互 */}
                                  <button
                                    type="button"
                                    onClick={(e) => {
                                      e.stopPropagation();
                                      toggleRaidDifficultyStatus(getRaidKey(raid));
                                    }}
                                    className="p-1 mr-0.5 rounded text-current hover:bg-ds-surface-2 transition-colors shrink-0"
                                    title={raid.isActive ? `禁用${label}` : `启用${label}`}
                                    aria-label={raid.isActive ? `禁用${label}` : `启用${label}`}
                                  >
                                    <Power size={12} />
                                  </button>
                                </div>
                              );
                            })}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>
              );
            })
          ) : (
            <div className="text-center py-12 text-muted bg-surface rounded-card border border-base">
              <Shield className="w-12 h-12 mx-auto mb-2 opacity-20" />
              <p>暂无副本数据</p>
            </div>
          ))}
        </>
      )}
      </div>

      {/* 修改副本弹窗：仅公告来源副本可改（名称/首领/备注为整组通用；难度只能新增或删除） */}
      {editingRaid && (
        <RaidEditModal
          raid={editingRaid}
          candidates={
            mergedGroupedRaids[editingRaid.version || '其他']?.find(
              group => group.name === editingRaid.name,
            )?.raids ?? [editingRaid]
          }
          onClose={() => setEditingRaid(null)}
          onSaved={handleRaidSaved}
        />
      )}

      {/* 删除副本确认弹窗：统一用项目内的对话框样式，替换原生 confirm */}
      {pendingDeleteRaid && (
        <div
          className="fixed inset-0 bg-ds-scrim flex items-center justify-center z-[110]"
          onMouseDown={(e) => { if (e.target === e.currentTarget) setPendingDeleteRaid(null); }}
        >
          <div
            role="dialog"
            aria-modal="true"
            aria-labelledby="delete-raid-dialog-title"
            className="bg-surface p-6 border border-base rounded-card shadow-ds-modal max-w-sm w-full mx-4"
          >
            <h3 id="delete-raid-dialog-title" className="text-lg font-bold text-main mb-2">
              删除副本
            </h3>
            <p className="text-sm text-muted leading-relaxed">
              确认删除「{pendingDeleteRaid[0]?.name}」及其全部难度吗？此操作不可撤销。
              {pendingDeleteRaid.some(raid => ingestedRaidIds.has(getRaidKey(raid))) &&
                '该副本来自官网公告，删除后同一条公告不会再次自动入库。'}
            </p>
            <div className="flex justify-end gap-2 mt-6">
              <button
                type="button"
                onClick={() => setPendingDeleteRaid(null)}
                className="px-4 py-2 rounded-lg border border-base text-sm text-main hover:bg-base transition-colors"
                autoFocus
              >
                取消
              </button>
              <button
                type="button"
                onClick={confirmDeleteRaid}
                className="px-4 py-2 rounded-lg bg-red-600 text-white text-sm font-medium hover:bg-red-700 transition-colors"
              >
                确认删除
              </button>
            </div>
          </div>
        </div>
      )}

      {/* CD 概览单元格点击后弹出的记录弹窗：未清/部分清 → 添加记录，已清 → 该角色在该副本的记录明细 */}
      {raidCellAction && raidCellAction.mode === 'add' && (
        <AddRecordModal
          isOpen
          onClose={() => setRaidCellAction(null)}
          onSubmit={handleAddRaidRecord}
          raid={raidCellAction.raid}
          role={{
            id: raidCellAction.row.roleId,
            name: raidCellAction.row.roleName,
            server: raidCellAction.row.server,
            region: raidCellAction.row.region,
            sect: raidCellAction.row.sect,
            accountId: raidCellAction.row.accountId,
            accountName: raidCellAction.row.accountName,
            bossCooldowns: raidCellAction.row.cells[getRaidKey(raidCellAction.raid)]?.bossCooldowns,
          }}
        />
      )}

      {raidCellAction && raidCellAction.mode === 'view' && (
        <RoleRecordsModal
          isOpen
          onClose={() => setRaidCellAction(null)}
          role={{
            id: raidCellAction.row.roleId,
            name: raidCellAction.row.roleName,
            server: raidCellAction.row.server,
            region: raidCellAction.row.region,
            sect: raidCellAction.row.sect,
            accountId: raidCellAction.row.accountId,
            accountName: raidCellAction.row.accountName,
          }}
          records={records}
          raid={raidCellAction.raid}
          setRecords={setRecords}
          isAdmin={true}
          onEditRecord={onEditRecord}
          onRefreshRecords={onRefreshRecords}
        />
      )}

      {trialCellAction && trialCellAction.mode === 'add' && (
        <AddTrialRecordModal
          isOpen
          onClose={() => setTrialCellAction(null)}
          onSubmit={handleAddTrialRecord}
          accounts={accounts}
          initialRole={{
            id: trialCellAction.row.roleId,
            name: trialCellAction.row.roleName,
            server: trialCellAction.row.server,
            region: trialCellAction.row.region,
            accountId: trialCellAction.row.accountId,
            accountName: trialCellAction.row.accountName,
            sect: trialCellAction.row.sect ?? '',
          }}
          autoFillEnabled={config?.trial?.autoFillEnabled ?? false}
          records={trialRecords}
          trialProgressPeriod={trialProgressPeriod}
          initialRecord={trialCellAction.record}
        />
      )}

      {trialCellAction && trialCellAction.mode === 'view' && (
        <TrialRoleRecordsModal
          isOpen
          onClose={() => setTrialCellAction(null)}
          role={{
            id: trialCellAction.row.roleId,
            name: trialCellAction.row.roleName,
            server: trialCellAction.row.server,
            sect: trialCellAction.row.sect,
            martial: trialCellAction.row.martial,
            accountName: trialCellAction.row.accountName,
          }}
          records={trialRecords}
          onConfirmRecord={handleConfirmTrialRecord}
          onDeleteRecord={handleDeleteTrialRecord}
          onUpdateDrawFlippedIndex={handleUpdateTrialDrawFlippedIndex}
          onUpdateDrawEquipment={handleUpdateTrialDrawEquipment}
        />
      )}

      {baizhanCellAction && baizhanCellAction.mode === 'add' && (
        <AddBaizhanRecordModal
          isOpen
          onClose={() => setBaizhanCellAction(null)}
          onSubmit={handleAddBaizhanRecord}
          accounts={accounts}
          initialRole={{
            id: baizhanCellAction.row.roleId,
            name: baizhanCellAction.row.roleName,
            server: baizhanCellAction.row.server,
            region: baizhanCellAction.row.region,
            accountId: baizhanCellAction.row.accountId,
            accountName: baizhanCellAction.row.accountName,
            sect: baizhanCellAction.row.sect ?? '',
            equipmentScore: baizhanCellAction.row.equipmentScore,
          }}
        />
      )}

      {baizhanCellAction && baizhanCellAction.mode === 'view' && (
        <BaizhanRoleRecordsModal
          isOpen
          onClose={() => setBaizhanCellAction(null)}
          role={{
            id: baizhanCellAction.row.roleId,
            name: baizhanCellAction.row.roleName,
            server: baizhanCellAction.row.server,
            sect: baizhanCellAction.row.sect,
            martial: baizhanCellAction.row.martial,
            accountName: baizhanCellAction.row.accountName,
          }}
          records={baizhanRecords}
          onDeleteRecord={handleDeleteBaizhanRecord}
          onEditRecord={onEditBaizhanRecord}
        />
      )}
    </div>
  );
};
