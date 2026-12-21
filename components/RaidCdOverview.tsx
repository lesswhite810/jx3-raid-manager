import React, { useEffect, useMemo, useState } from 'react';
import { Copy, KeyRound, Loader2, Settings2, Star, X } from 'lucide-react';
import { Account, AccountType, BaizhanRecord, Raid, RaidRecord, TrialPlaceRecord } from '../types';
import { CdAccountTypeFilter, CdActivityCell, CdCell, CdCellStatus, CdEmptyColumnReasons, CdOverviewRow, buildRaidCdOverview, listCurrentSeasonRaidColumns, matchesCdAccountTypeFilter, resolveCdCellClickTarget } from '../utils/raidCdOverview';
import { RaidRoleVisibilityMap } from '../utils/raidRoleUtils';
import { TrialInProgressWithAccount } from '../services/dropScanner';
import { MingyiProgressCandidate, MingyiProgressCoverage } from '../services/mingyiProgress';
import {
  RoleSnapshot,
  formatSnapshotTime,
  getRoleSnapshots,
  matchRoleSnapshot,
  resolveWeeklyJustice,
} from '../services/roleSnapshot';
import { SeasonContext } from '../utils/weeklyRaids';
import { getRaidKey } from '../utils/raidUtils';
import { getBaseServerName } from '../utils/serverUtils';
import { TrialProgressPeriod } from '../utils/trialProgress';
import { toast } from '../utils/toastManager';
import { useAppConfig } from '../contexts/AppConfigContext';
import { SectIcon } from './SectIcon';
import { FilterSelect, FilterSelectOption } from './FilterSelect';

interface RaidCdOverviewProps {
  raids: Raid[];
  accounts: Account[];
  records: RaidRecord[];
  trialRecords: TrialPlaceRecord[];
  baizhanRecords: BaizhanRecord[];
  /** undefined 表示试炼周期仍在加载，此时试炼列不参与统计 */
  trialProgressPeriod?: TrialProgressPeriod | null;
  /** 各账号正在进行的试炼（自动扫描得到），用于试炼列标出「进行中」状态 */
  trialInProgressList?: TrialInProgressWithAccount[];
  /** 本周期已确认的茗伊进度覆盖：本机没打过的 BOSS 也并入「已清」判定 */
  mingyiCoverage?: MingyiProgressCoverage[];
  /** 茗伊进度候选：有候选但未确认时，单元格按「待确认」提示 */
  mingyiCandidates?: MingyiProgressCandidate[];
  /** 单副本级别的角色禁用配置：被禁用的角色在该副本列显示为「不适用」 */
  raidRoleVisibility?: RaidRoleVisibilityMap;
  weeklyRaidNames: string[];
  favoriteRaids: ReadonlySet<string>;
  seasonContext: SeasonContext;
  /** 大版本名 → 新旧排名（0 最新），用于把周常副本列按离现在最近的赛季排序 */
  versionOrder?: Record<string, number>;
  /** 是否展示周常副本列（默认 true）。关闭时所有周常列（含 10 人洛阳之战）都隐藏，收藏列与当前赛季副本列不受影响 */
  showWeeklyRaids?: boolean;
  /** 当前版本等级上限（null/undefined 表示未配置，不做等级过滤） */
  levelCap?: number | null;
  /** 是否隐藏非满级角色（默认 false）。开启时等级已知且未达上限的角色不进入概览 */
  hideNonMaxLevelRoles?: boolean;
  /**
   * 只看某个大版本：只统计该版本下的副本列，并隐藏试炼之地 / 百战列，
   * 用于在具体赛季视图里也展示表格形式的 CD 概览。
   */
  versionFilter?: string;
  /** 面板标题，默认「CD 概览」；按版本展示时可传入带版本名的标题 */
  title?: string;
  /**
   * 没有任何副本列或角色行时的占位文案。
   * 不传时整块不渲染（概览页保持原有行为，不占页面空间）。
   */
  emptyLabel?: string;
  /**
   * 外部已拉取的茗伊角色统计快照（用于侠行周列）。
   * 不传时组件按游戏目录自行拉取；快照仅在角色登录时落盘，非实时数据。
   */
  roleSnapshots?: RoleSnapshot[];
  /** 数据是否仍在加载：加载中且暂无行时显示轻骨架，避免空态一闪而过 */
  loading?: boolean;
  /** 点击副本列头时进入对应副本详情 */
  onOpenRaid: (raid: Raid) => void;
  /** 点击「试炼之地」列头时切换到试炼之地页面 */
  onOpenTrial: () => void;
  /** 点击「百战」列头时切换到百战页面 */
  onOpenBaizhan: () => void;
  /** 点击团队副本的「待确认」单元格时打开该角色该副本的待确认记录确认框 */
  onRequestConfirmRaid: (scope: { roleId: string; raid: Raid }) => void;
  /** 点击副本单元格：未清 / 部分清 → 添加记录，已清 → 查看该角色该副本的记录 */
  onOpenRaidCell: (raid: Raid, row: CdOverviewRow, status: CdCellStatus) => void;
  /** 点击试炼单元格：待确认 / 已清 → 查看该角色的试炼记录，其余 → 添加记录 */
  onOpenTrialCell: (row: CdOverviewRow, status: CdCellStatus) => void;
  /** 点击百战单元格：待确认 / 已清 → 查看该角色的百战记录，其余 → 添加记录 */
  onOpenBaizhanCell: (row: CdOverviewRow, status: CdCellStatus) => void;
  /** 点击角色名称单元格时进入该角色的详情页（不传时角色名保持纯文本） */
  onOpenRoleDetail?: (row: CdOverviewRow) => void;
}

/** 单元格四态配色：与详情页卡片保持同一套语义（未清 success / 部分清 info / 待确认 warning / 完全清 neutral） */
const CELL_CLASS: Record<CdCellStatus, string> = {
  none: 'bg-ds-success-soft text-ds-success-strong border-ds-success-soft',
  partial: 'bg-ds-info-soft text-ds-info-strong border-ds-info-soft',
  pending: 'bg-ds-warning-soft text-ds-warning-strong border-ds-warning-soft',
  complete: 'bg-base text-ds-neutral border-ds-neutral-soft',
  na: 'bg-transparent text-muted border-transparent',
};

const CELL_HOVER_CLASS: Record<CdCellStatus, string> = {
  none: 'hover:bg-ds-success-soft hover:border-ds-success',
  partial: 'hover:bg-ds-info-soft hover:border-ds-info',
  pending: 'hover:bg-ds-warning-soft hover:border-ds-warning',
  complete: 'hover:bg-ds-neutral-soft hover:border-ds-neutral',
  na: '',
};

const CELL_TEXT: Record<CdCellStatus, string> = {
  none: '未清',
  partial: '部分',
  pending: '待确认',
  complete: '已清',
  na: '—',
};

/** 角色名清洗：与详情页一致，去掉「名字 名字」这类重复 */
const cleanRoleName = (name: string): string => {
  const parts = name.trim().split(/\s+/);
  if (parts.length > 1 && parts[0] === parts[1]) return parts[0];
  return name;
};

const renderCellText = (cell: CdCell): string => {
  if (cell.status === 'partial' && cell.totalCount > 0) {
    return `${cell.clearedCount}/${cell.totalCount}`;
  }
  return CELL_TEXT[cell.status];
};

/** 试炼 / 百战这类次数型单元格：一律显示「已完成/目标」，避免只有颜色没有数字 */
const renderActivityText = (cell: CdActivityCell): string => {
  if (cell.status === 'na') return CELL_TEXT.na;
  if (cell.status === 'pending') return CELL_TEXT.pending;
  const base = `${cell.clearedCount}/${cell.totalCount}`;
  return cell.extraCount && cell.extraCount > 0 ? `${base} +${cell.extraCount}` : base;
};

const formatEquipmentScore = (score?: number): string => {
  // 0 与未填都视为没有装分，与详情页「装分大于 0 才展示」保持一致
  if (typeof score !== 'number' || !Number.isFinite(score) || score <= 0) return '—';
  return score.toLocaleString('zh-CN');
};

/**
 * 侠行周单元格文案：显示本周还可获得的侠行值。
 * 0 表示本周已拿满；过期快照或周剩余字段不可信时按满额 9,000 计；无快照显示占位符。
 */
const formatJusticeRemain = (snapshot?: RoleSnapshot | null): string => {
  if (!snapshot || !Number.isFinite(snapshot.justiceRemain)) return '—';
  const { remain } = resolveWeeklyJustice(snapshot);
  if (!Number.isFinite(remain)) return '—';
  if (remain <= 0) return '0';
  return remain.toLocaleString('zh-CN');
};

/** 侠行周列显隐的 localStorage 偏好（轻量 UI 偏好，不入后端数据库） */
const JUSTICE_COLUMN_PREF_KEY = 'jx3_cd_overview_show_justice';

const readJusticeColumnPref = (): boolean => {
  try {
    return localStorage.getItem(JUSTICE_COLUMN_PREF_KEY) !== '0';
  } catch {
    return true;
  }
};

const writeJusticeColumnPref = (visible: boolean): void => {
  try {
    localStorage.setItem(JUSTICE_COLUMN_PREF_KEY, visible ? '1' : '0');
  } catch {
    // 隐私模式等写入失败时静默忽略，仅影响下次启动的记住状态
  }
};

/**
 * 当前赛季副本列显隐偏好的 localStorage 键（存被关闭的列 key 数组）。
 * 导出给测试引用同一个键，避免测试里再写一遍字面量。
 */
export const SEASON_COLUMN_PREF_KEY = 'jx3-cd-overview-hidden-season-columns';

const readSeasonColumnPref = (): string[] => {
  try {
    const raw = localStorage.getItem(SEASON_COLUMN_PREF_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((item): item is string => typeof item === 'string');
  } catch {
    return [];
  }
};

const writeSeasonColumnPref = (hiddenKeys: readonly string[]): void => {
  try {
    localStorage.setItem(SEASON_COLUMN_PREF_KEY, JSON.stringify(hiddenKeys));
  } catch {
    // 隐私模式等写入失败时静默忽略，仅影响下次启动的记住状态
  }
};

/** 单元格的点击语义：未清/部分清去补记录，已清去看记录，待确认去处理 */
const cellActionHint = (status: CdCellStatus): string => {
  switch (status) {
    case 'none':
    case 'partial':
      return '点击添加记录';
    case 'complete':
      return '点击查看记录';
    case 'pending':
      return '点击处理待确认记录';
    default:
      return '';
  }
};

/** 操作列的小图标按钮：只复制内容，不展示原文 */
const COPY_ICON_BUTTON_CLASS =
  'inline-flex items-center justify-center p-1 rounded-tag text-muted hover:text-main hover:bg-ds-surface-2 transition-colors duration-ds-fast';

/**
 * 副本列全部消失时，按来源说明原因。
 *
 * 用户看到的是一张「只有角色、没有副本」的表，必须能读懂是哪一步把列关掉了，
 * 而不是被引导去检查账号角色（角色明明就在表里）。
 */
const describeEmptyColumns = (reasons: CdEmptyColumnReasons): string => {
  const parts: string[] = [];
  if (reasons.weeklyHiddenByPreference) parts.push('已关闭「展示周常」，周常副本列不显示');
  if (reasons.weeklyDisabled > 0) parts.push(`本周团队秘境有 ${reasons.weeklyDisabled} 个难度被禁用`);
  if (reasons.favoriteDisabled > 0) parts.push(`收藏副本有 ${reasons.favoriteDisabled} 个难度被禁用`);
  if (reasons.seasonDisabled > 0) parts.push(`当前赛季副本有 ${reasons.seasonDisabled} 个难度被禁用`);
  if (reasons.seasonHiddenByPreference) parts.push('当前赛季副本列已在「显示列」里全部关闭');
  if (parts.length === 0) return '当前没有可展示的副本列。';
  return `当前没有可展示的副本列：${parts.join('；')}。`;
};

/** 列头里可点击的标题按钮：文字靠左、整块可点 */
const HEADER_BUTTON_CLASS = 'flex flex-col items-center gap-0.5 w-full group';

/** 「全部 / 本人 / 代清」分段控件的选项：与账号管理页同一套叫法 */
const ACCOUNT_TYPE_FILTER_OPTIONS: { value: CdAccountTypeFilter; label: string }[] = [
  { value: 'all', label: '全部' },
  { value: 'own', label: '本人' },
  { value: 'client', label: '代清' },
];

/** 分段控件里每个按钮的选中 / 未选中样式（激活色统一走 ds-success 系） */
const SEGMENT_BUTTON_CLASS = (active: boolean): string =>
  `px-2.5 py-1 rounded-tag text-ds-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ds-success-strong ${
    active
      ? 'bg-ds-success-soft text-ds-success-strong'
      : 'text-muted hover:bg-surface hover:text-main'
  }`;

export const RaidCdOverview: React.FC<RaidCdOverviewProps> = ({
  raids,
  accounts,
  records,
  trialRecords,
  baizhanRecords,
  trialProgressPeriod,
  trialInProgressList,
  mingyiCoverage,
  mingyiCandidates,
  raidRoleVisibility,
  weeklyRaidNames,
  favoriteRaids,
  seasonContext,
  versionOrder,
  showWeeklyRaids,
  levelCap,
  hideNonMaxLevelRoles,
  versionFilter,
  title,
  emptyLabel,
  roleSnapshots: roleSnapshotsProp,
  loading = false,
  onOpenRaid,
  onOpenTrial,
  onOpenBaizhan,
  onRequestConfirmRaid,
  onOpenRaidCell,
  onOpenTrialCell,
  onOpenBaizhanCell,
  onOpenRoleDetail,
}) => {
  const [onlyUncleared, setOnlyUncleared] = useState(false);
  // 心法 / 账号过滤：空字符串 = 不过滤（全部）。选项由当前行数据去重推导，不展示已无角色的心法或账号
  const [martialFilter, setMartialFilter] = useState('');
  const [accountFilter, setAccountFilter] = useState('');
  // 本人 / 代清过滤：默认「全部」；只在行数据里两种账号都存在时才展示该控件
  const [accountTypeFilter, setAccountTypeFilter] = useState<CdAccountTypeFilter>('all');
  // 侠行周列显隐偏好：默认显示，用户可关闭（localStorage 记住选择）
  const [showJusticeColumn, setShowJusticeColumn] = useState(readJusticeColumnPref);
  useEffect(() => {
    writeJusticeColumnPref(showJusticeColumn);
  }, [showJusticeColumn]);

  // 当前赛季副本列：记录被关闭的列 key（默认全部显示）
  const [hiddenSeasonColumns, setHiddenSeasonColumns] = useState<string[]>(readSeasonColumnPref);
  useEffect(() => {
    writeSeasonColumnPref(hiddenSeasonColumns);
  }, [hiddenSeasonColumns]);

  // 表头「显示列」配置菜单：新增可隐藏列时在菜单里追加一行即可
  const [columnMenuOpen, setColumnMenuOpen] = useState(false);
  const [columnMenuPos, setColumnMenuPos] = useState({ x: 0, y: 0 });
  useEffect(() => {
    if (!columnMenuOpen) return;
    const close = (event: Event) => {
      if (event instanceof KeyboardEvent && event.key !== 'Escape') return;
      setColumnMenuOpen(false);
    };
    document.addEventListener('click', close);
    document.addEventListener('scroll', close, true);
    document.addEventListener('keydown', close);
    return () => {
      document.removeEventListener('click', close);
      document.removeEventListener('scroll', close, true);
      document.removeEventListener('keydown', close);
    };
  }, [columnMenuOpen]);

  // 茗伊角色统计快照（侠行周列数据源）：外部传入优先，否则按游戏目录自行拉取。
  // 快照读取失败只降级为隐藏该列，不打断概览本身。
  const { appConfig, setShowWeeklyRaidsEnabled } = useAppConfig();
  const gameDirectory = appConfig?.gameDirectory ?? null;
  const [fetchedSnapshots, setFetchedSnapshots] = useState<RoleSnapshot[]>([]);
  useEffect(() => {
    if (roleSnapshotsProp || !gameDirectory) return;
    let cancelled = false;
    let inFlight = false;
    const load = (clearFirst: boolean) => {
      if (inFlight) return;
      inFlight = true;
      // 聚焦刷新时保留旧值直到新数据到达，避免每次切窗口都闪一下
      if (clearFirst) setFetchedSnapshots([]);
      getRoleSnapshots(gameDirectory)
        .then(snapshots => {
          if (!cancelled) setFetchedSnapshots(snapshots);
        })
        .catch(error => {
          console.warn('[RaidCdOverview] 读取角色统计快照失败，侠行周列已隐藏:', error);
        })
        .finally(() => {
          inFlight = false;
        });
    };
    // 快照只在角色登录时落盘：窗口重新聚焦（典型场景是从游戏切回）时重新拉取，
    // 否则概览会一直显示登录前的旧快照数值
    const handleRefocus = () => load(false);
    const handleVisibilityChange = () => {
      if (document.visibilityState === 'visible') handleRefocus();
    };
    load(true);
    window.addEventListener('focus', handleRefocus);
    document.addEventListener('visibilitychange', handleVisibilityChange);
    return () => {
      cancelled = true;
      window.removeEventListener('focus', handleRefocus);
      document.removeEventListener('visibilitychange', handleVisibilityChange);
    };
  }, [gameDirectory, roleSnapshotsProp]);
  const roleSnapshots = roleSnapshotsProp ?? fetchedSnapshots;

  const overview = useMemo(
    () => buildRaidCdOverview({
      raids,
      accounts,
      records,
      trialRecords,
      baizhanRecords,
      trialProgressPeriod,
      trialInProgressList,
      mingyiCoverage,
      mingyiCandidates,
      raidRoleVisibility,
      weeklyRaidNames,
      favoriteRaids,
      seasonContext,
      versionOrder,
      showWeeklyRaids,
      levelCap,
      hideNonMaxLevelRoles,
      versionFilter,
      hiddenColumnKeys: hiddenSeasonColumns,
    }),
    [
      raids,
      accounts,
      records,
      trialRecords,
      baizhanRecords,
      trialProgressPeriod,
      trialInProgressList,
      mingyiCoverage,
      mingyiCandidates,
      raidRoleVisibility,
      weeklyRaidNames,
      favoriteRaids,
      seasonContext,
      versionOrder,
      showWeeklyRaids,
      levelCap,
      hideNonMaxLevelRoles,
      versionFilter,
      hiddenSeasonColumns,
    ],
  );

  const { columns } = overview;
  // 版本视图只关心团队副本 CD，试炼之地 / 百战放在「概览」里看，这里不再占列
  const showActivityColumns = versionFilter === undefined;

  // 表头「显示列」菜单的候选清单：从原始副本数据推导，而不是从已过滤的列推导，
  // 否则被关掉的列会从菜单里消失，用户再也打不开。版本视图不参与该偏好。
  const seasonColumnCandidates = useMemo(
    () => (showActivityColumns ? listCurrentSeasonRaidColumns(raids, seasonContext) : []),
    [raids, seasonContext, showActivityColumns],
  );
  const hiddenSeasonColumnCount = useMemo(
    () => seasonColumnCandidates.filter(raid => hiddenSeasonColumns.includes(getRaidKey(raid))).length,
    [seasonColumnCandidates, hiddenSeasonColumns],
  );

  const hasTrialParticipants = showActivityColumns && overview.hasTrialParticipants;
  const hasBaizhanParticipants = showActivityColumns && overview.hasBaizhanParticipants;

  // 整行都是「不适用」（例如 10 人本里的代清号角色）时不占位置。
  // 但副本列全部消失时没有任何单元格可判定，此时必须保留全部角色行：
  // 角色列是这张表的骨架，不能因为副本列被关掉就整块变空。
  const rows = useMemo(
    () => (columns.length === 0
      ? overview.rows
      : overview.rows.filter(row => (
        (hasTrialParticipants && row.trial.status !== 'na')
        || (hasBaizhanParticipants && row.baizhan.status !== 'na')
        || columns.some(column => (row.cells[column.key]?.status ?? 'na') !== 'na')
      ))),
    [overview.rows, columns, hasTrialParticipants, hasBaizhanParticipants],
  );

  // 侠行周列：把快照按角色匹配到概览行；任一行匹配到才展示整列，没有快照数据时不占位置
  const snapshotByRow = useMemo(() => {
    const map = new Map<string, RoleSnapshot>();
    if (roleSnapshots.length === 0) return map;
    overview.rows.forEach(row => {
      const snapshot = matchRoleSnapshot(row.roleName, row.server, roleSnapshots);
      if (snapshot) map.set(row.roleId, snapshot);
    });
    return map;
  }, [overview.rows, roleSnapshots]);
  const hasJusticeColumn = showJusticeColumn && snapshotByRow.size > 0;

  // 心法 / 账号过滤选项：从当前行数据推导去重，保持行顺序，确保只展示实际存在的心法与账号
  const martialOptions = useMemo(() => {
    const seen = new Set<string>();
    rows.forEach(row => {
      if (row.martial) seen.add(row.martial);
    });
    return Array.from(seen);
  }, [rows]);

  const accountOptions = useMemo(() => {
    const seen = new Set<string>();
    rows.forEach(row => {
      if (row.accountName) seen.add(row.accountName);
    });
    return Array.from(seen);
  }, [rows]);

  // 是否存在本人账号与代清账号：两者都有时才值得提供「本人 / 代清」过滤
  const hasOwnAccountRows = useMemo(() => rows.some(row => row.accountType === AccountType.OWN), [rows]);
  const hasClientAccountRows = useMemo(() => rows.some(row => row.accountType === AccountType.CLIENT), [rows]);
  const canFilterByAccountType = hasOwnAccountRows && hasClientAccountRows;

  // 过滤条件变化时，若所选心法 / 账号已不存在于数据中则自动重置，避免筛选永远为空
  const martialFilterValid = martialFilter === '' || martialOptions.includes(martialFilter);
  const accountFilterValid = accountFilter === '' || accountOptions.includes(accountFilter);
  useEffect(() => {
    if (!martialFilterValid) setMartialFilter('');
  }, [martialFilterValid]);
  useEffect(() => {
    if (!accountFilterValid) setAccountFilter('');
  }, [accountFilterValid]);
  // 账号类型过滤失效（例如代清号被删或禁用）时回到「全部」，避免整表永远为空
  const accountTypeFilterValid = accountTypeFilter === 'all'
    || (accountTypeFilter === 'own' ? hasOwnAccountRows : hasClientAccountRows);
  useEffect(() => {
    if (!accountTypeFilterValid) setAccountTypeFilter('all');
  }, [accountTypeFilterValid]);

  const visibleRows = useMemo(() => {
    let filtered = rows;
    if (martialFilter) {
      filtered = filtered.filter(row => row.martial === martialFilter);
    }
    if (accountFilter) {
      filtered = filtered.filter(row => row.accountName === accountFilter);
    }
    if (accountTypeFilter !== 'all') {
      filtered = filtered.filter(row => matchesCdAccountTypeFilter(row.accountType, accountTypeFilter));
    }
    if (onlyUncleared) {
      filtered = filtered.filter(
        row => row.noneClearedCount > 0 || row.partialClearedCount > 0 || row.pendingClearedCount > 0,
      );
    }
    return filtered;
  }, [rows, martialFilter, accountFilter, accountTypeFilter, onlyUncleared]);

  const hasActiveFilters = martialFilter !== '' || accountFilter !== '' || accountTypeFilter !== 'all';

  /** 一键回到「不做任何筛选」，提示条与空结果提示块共用 */
  const clearFilters = () => {
    setMartialFilter('');
    setAccountFilter('');
    setAccountTypeFilter('all');
  };

  /** 已选筛选的展示文案：账号类型用中文短标签，与控件按钮一致 */
  const activeFilterLabels = [
    ...(accountTypeFilter === 'all'
      ? []
      : [ACCOUNT_TYPE_FILTER_OPTIONS.find(option => option.value === accountTypeFilter)?.label ?? '']),
    martialFilter,
    accountFilter,
  ].filter(Boolean);

  const totals = useMemo(() => {
    let none = 0;
    let partial = 0;
    let pending = 0;
    let complete = 0;
    rows.forEach(row => {
      none += row.noneClearedCount;
      partial += row.partialClearedCount;
      pending += row.pendingClearedCount;
      complete += row.completeClearedCount;
    });
    return { none, partial, pending, complete };
  }, [rows]);

  const copyText = async (text: string, label: string) => {
    try {
      await navigator.clipboard.writeText(text);
      toast.success(`已复制${label}`);
    } catch (error) {
      console.error(`复制${label}失败:`, error);
      toast.error(`复制${label}失败，请稍后重试`);
    }
  };

  // 三类单元格统一按「所在模块 + 状态」分发，避免把试炼/百战的待确认错送到团队副本待确认面板
  const handleCellClick = (
    module: 'raid' | 'trial' | 'baizhan',
    status: CdCellStatus,
    row: CdOverviewRow,
    raid?: Raid,
  ) => {
    const target = resolveCdCellClickTarget(module, status);
    switch (target.kind) {
      case 'raid-confirm':
        if (raid) onRequestConfirmRaid({ roleId: row.roleId, raid });
        break;
      case 'raid-cell':
        if (raid) onOpenRaidCell(raid, row, status);
        break;
      case 'trial-cell':
        onOpenTrialCell(row, status);
        break;
      case 'baizhan-cell':
        onOpenBaizhanCell(row, status);
        break;
      case 'none':
        break;
    }
  };

  // 加载中且暂时没有可展示的行时给出轻骨架，避免空态一闪而过造成内容跳动。
  // 放在 emptyLabel 判断之前，让概览视图（不传 emptyLabel）也能看到加载反馈。
  if (loading && rows.length === 0) {
    return (
      <section className="rounded-card border border-base bg-surface" aria-busy="true" aria-live="polite">
        <div className="flex items-center gap-3 px-4 py-3">
          <span className="text-sm font-bold text-main shrink-0">{title ?? 'CD 概览'}</span>
          <span className="text-ds-xs text-muted shrink-0">数据加载中…</span>
        </div>
        <div className="px-4 pb-4 space-y-2" aria-hidden="true">
          {[0, 1, 2].map(i => (
            <div key={i} className="h-8 rounded bg-base/60 animate-pulse" />
          ))}
        </div>
        <span className="sr-only">CD 概览数据正在加载</span>
      </section>
    );
  }

  // 角色行是这张表的骨架：只要还有可展示的角色，表格就照常渲染。
  // 副本列因「展示周常」开关、副本被禁用或「显示列」偏好而全部消失时，
  // 只在表格底部说明原因并给出恢复入口，不能让整块界面变成空白。
  // 只有连一个可展示角色都没有（例如没有满级角色）时，才不渲染表格。
  if (rows.length === 0) {
    if (emptyLabel === undefined) return null;
    // 隐藏非满级角色开启时，最常见的「没有行」就是角色都没满级，
    // 此时直接说清楚，避免用户误以为账号或角色数据丢了。
    const noRowText = hideNonMaxLevelRoles
      ? '没有可展示的满级角色：已开启「隐藏非满级角色」，当前版本等级上限以下（或等级未知）的角色不会出现在这里。可在设置 → 游戏与应用中关闭该开关。'
      : emptyLabel;
    return (
      <section className="rounded-card border border-base bg-surface">
        <div className="flex items-center gap-3 px-4 py-3">
          <span className="text-sm font-bold text-main shrink-0">{title ?? 'CD 概览'}</span>
          <span className="text-ds-xs text-muted shrink-0">{columns.length} 个副本</span>
        </div>
        <p className="px-4 pb-4 text-ds-xs text-muted">{noRowText}</p>
      </section>
    );
  }

  const buildFilterOptions = (values: string[], allLabel: string, withIcon: boolean): FilterSelectOption[] => [
    { value: '', label: allLabel },
    ...values.map(value => ({
      value,
      label: value,
      ...(withIcon ? { leading: <SectIcon sectName={value} variant="image" size="xs" /> } : {}),
    })),
  ];

  return (
    <section className="rounded-card border border-base bg-surface">
      <div className="flex items-center gap-3 px-4 py-3">
        <span className="text-sm font-bold text-main shrink-0">{title ?? 'CD 概览'}</span>
        <span className="text-ds-xs text-muted shrink-0">
          {rows.length} 个角色 · {columns.length} 个副本
        </span>
        <span className="ml-auto flex items-center gap-3 text-ds-xs font-mono shrink-0">
          <span className="text-ds-success-strong">未清 {totals.none}</span>
          <span className="text-ds-info-strong">部分 {totals.partial}</span>
          {/* 固定占位：为 0 时也渲染（降低透明度），避免数字出现/消失导致整行抖动 */}
          <span className={`text-ds-warning-strong ${totals.pending > 0 ? '' : 'opacity-50'}`}>
            待确认 {totals.pending}
          </span>
          <span className="text-ds-neutral">已清 {totals.complete}</span>
        </span>
      </div>

      <div className="px-4 pb-4 space-y-3">
        <div className="flex items-center justify-between gap-3">
          <div className="flex items-center gap-2 shrink-0">
            {canFilterByAccountType && (
              <div
                className="flex items-center gap-1 bg-base rounded-lg p-0.5 border border-base"
                role="group"
                aria-label="按账号类型过滤角色"
              >
                {ACCOUNT_TYPE_FILTER_OPTIONS.map(option => (
                  <button
                    key={option.value}
                    type="button"
                    aria-pressed={accountTypeFilter === option.value}
                    onClick={() => setAccountTypeFilter(option.value)}
                    className={SEGMENT_BUTTON_CLASS(accountTypeFilter === option.value)}
                  >
                    {option.label}
                  </button>
                ))}
              </div>
            )}
            {martialOptions.length > 0 && (
              <FilterSelect
                value={martialFilter}
                onChange={setMartialFilter}
                options={buildFilterOptions(martialOptions, '全部心法', true)}
                ariaLabel="按心法过滤角色"
              />
            )}
            {accountOptions.length > 0 && (
              <FilterSelect
                value={accountFilter}
                onChange={setAccountFilter}
                options={buildFilterOptions(accountOptions, '全部账号', false)}
                ariaLabel="按账号过滤角色"
              />
            )}
            <label className="flex items-center gap-1.5 text-ds-xs text-muted cursor-pointer select-none">
              <input
                type="checkbox"
                checked={onlyUncleared}
                onChange={event => setOnlyUncleared(event.target.checked)}
                className="accent-current"
              />
              只看未清
            </label>
            {/* 列配置菜单：fixed 定位，避免被表格 overflow-x-auto 裁剪 */}
            {columnMenuOpen && (
              <div
                className="fixed z-50"
                style={{ top: columnMenuPos.y + 6, left: columnMenuPos.x, transform: 'translateX(-100%)' }}
                onClick={event => event.stopPropagation()}
              >
                <div className="bg-surface border border-base rounded p-2 min-w-[8rem]">
                  <div className="text-ds-xs text-muted px-1 pb-1.5">显示列</div>
                  <label className="flex items-center gap-1.5 text-ds-xs text-main cursor-pointer select-none px-1 py-1 hover:bg-ds-surface-2 rounded">
                    <input
                      type="checkbox"
                      checked={showJusticeColumn}
                      onChange={event => setShowJusticeColumn(event.target.checked)}
                      className="accent-current"
                    />
                    侠行周
                  </label>
                  {seasonColumnCandidates.length > 0 && (
                    <>
                      <div className="mt-1 border-t border-base pt-1.5 text-ds-xs text-muted px-1 pb-1">
                        当前赛季副本
                      </div>
                      {seasonColumnCandidates.map(raid => {
                        const key = getRaidKey(raid);
                        const visible = !hiddenSeasonColumns.includes(key);
                        return (
                          <label
                            key={key}
                            className="flex items-center gap-1.5 text-ds-xs text-main cursor-pointer select-none px-1 py-1 hover:bg-ds-surface-2 rounded whitespace-nowrap"
                          >
                            <input
                              type="checkbox"
                              checked={visible}
                              onChange={event => {
                                setHiddenSeasonColumns(prev => (
                                  event.target.checked
                                    ? prev.filter(item => item !== key)
                                    : [...prev, key]
                                ));
                              }}
                              className="accent-current"
                            />
                            {raid.playerCount}人{raid.difficulty}{raid.name}
                          </label>
                        );
                      })}
                    </>
                  )}
                </div>
              </div>
            )}
          </div>
        </div>

        {hasActiveFilters && visibleRows.length > 0 && (
          <div className="flex items-center gap-2 text-ds-xs text-muted">
            <span>当前筛选：{activeFilterLabels.join(' · ')}</span>
            <button
              type="button"
              onClick={clearFilters}
              className="inline-flex items-center gap-0.5 text-muted hover:text-main transition-colors"
              title="清除全部筛选"
            >
              <X size={12} />
              清除
            </button>
          </div>
        )}

        <div className="overflow-x-auto border border-base rounded-card" aria-busy={loading}>
          <table className="w-full border-collapse text-ds-sm">
            <thead>
              <tr className="bg-base">
                <th
                  scope="col"
                  className="sticky left-0 z-10 bg-base text-left font-normal text-ds-xs text-muted px-3 py-2 border-b border-base w-[9.5rem] min-w-[8rem]"
                >
                  角色
                </th>
                <th
                  scope="col"
                  className="text-right font-normal text-ds-xs text-muted px-3 py-2 border-b border-l border-base w-[5.5rem] min-w-[5rem]"
                >
                  装分
                </th>
                {hasJusticeColumn && (
                  <th
                    scope="col"
                    className="text-right font-normal text-ds-xs text-muted px-3 py-2 border-b border-l border-base w-[5.5rem] min-w-[5rem]"
                    title="本周还可获得的侠行值（取自茗伊角色统计，角色登录时更新）"
                  >
                    侠行周
                  </th>
                )}
                {columns.map(column => (
                  <th
                    key={column.key}
                    scope="col"
                    className="border-b border-l border-base px-1 py-2 align-bottom"
                  >
                    <button
                      type="button"
                      onClick={() => onOpenRaid(column.raid)}
                      className={HEADER_BUTTON_CLASS}
                      title={`${column.raidName} · ${column.raid.playerCount}人${column.raid.difficulty}（本周已清 ${column.clearedCount}/${column.totalCount}）`}
                    >
                      <span className="flex items-center gap-1 text-ds-xs font-bold text-main">
                        {column.source === 'favorite' && <Star size={10} className="text-ds-warning shrink-0" />}
                        <span className="max-w-[6rem] truncate group-hover:text-ds-accent-strong">
                          {column.raidName}
                        </span>
                      </span>
                      <span className="text-ds-xs font-mono text-muted whitespace-nowrap">
                        {column.raid.playerCount}人{column.raid.difficulty} · {column.clearedCount}/{column.totalCount}
                      </span>
                    </button>
                  </th>
                ))}
                {hasTrialParticipants && (
                  <th
                    scope="col"
                    className="border-b border-l border-base px-1 py-2 align-bottom bg-ds-surface-2/40 w-[6.5rem] min-w-[5.5rem]"
                  >
                    <button
                      type="button"
                      onClick={onOpenTrial}
                      className={HEADER_BUTTON_CLASS}
                      title="试炼之地：本周翻牌进度，点击进入试炼之地"
                    >
                      <span className="text-ds-xs font-bold text-main group-hover:text-ds-accent-strong whitespace-nowrap">
                        试炼之地
                      </span>
                      <span className="text-ds-xs text-muted whitespace-nowrap">本周翻牌</span>
                    </button>
                  </th>
                )}
                {hasBaizhanParticipants && (
                  <th
                    scope="col"
                    className="border-b border-l border-base px-1 py-2 align-bottom bg-ds-surface-2/40 w-[6.5rem] min-w-[5.5rem]"
                  >
                    <button
                      type="button"
                      onClick={onOpenBaizhan}
                      className={HEADER_BUTTON_CLASS}
                      title="百战：本周完成次数，点击进入百战"
                    >
                      <span className="text-ds-xs font-bold text-main group-hover:text-ds-accent-strong whitespace-nowrap">
                        百战
                      </span>
                      <span className="text-ds-xs text-muted whitespace-nowrap">本周次数</span>
                    </button>
                  </th>
                )}
                <th
                  scope="col"
                  className="text-center font-normal text-ds-xs text-muted px-2 py-2 border-b border-l border-base w-[4.5rem] min-w-[4rem]"
                >
                  <span className="inline-flex items-center justify-center gap-1">
                    操作
                    <button
                      type="button"
                      onClick={event => {
                        // 阻止冒泡，避免触发 document click 立即关闭菜单
                        event.stopPropagation();
                        const rect = event.currentTarget.getBoundingClientRect();
                        setColumnMenuPos({ x: rect.right, y: rect.bottom });
                        setColumnMenuOpen(open => !open);
                      }}
                      title="配置显示列"
                      aria-label="配置显示列"
                      aria-haspopup="true"
                      aria-expanded={columnMenuOpen}
                      className={`transition-colors cursor-pointer ${columnMenuOpen ? 'text-main' : 'text-muted hover:text-main'}`}
                    >
                      <Settings2 size={12} />
                    </button>
                  </span>
                </th>
              </tr>
            </thead>
            <tbody>
              {visibleRows.map(row => (
                <tr key={row.roleId} className="hover:bg-ds-surface-2">
                  <th
                    scope="row"
                    className="sticky left-0 z-10 bg-surface hover:bg-ds-surface-2 text-left font-normal px-3 py-2 border-b border-base min-w-[8rem]"
                  >
                    {onOpenRoleDetail ? (
                      <button
                        type="button"
                        onClick={() => onOpenRoleDetail(row)}
                        title={`查看 ${cleanRoleName(row.roleName)} 的角色详情`}
                        className="inline-flex max-w-full items-center gap-1.5 rounded-tag text-left text-ds-sm text-main cursor-pointer hover:text-ds-success-strong hover:underline decoration-ds-success-soft underline-offset-4 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ds-success-strong"
                      >
                        {row.martial && (
                          <SectIcon
                            sectName={row.martial}
                            variant="image"
                            size="xs"
                            className="shrink-0"
                          />
                        )}
                        <span className="truncate">
                          {cleanRoleName(row.roleName)}·{getBaseServerName(row.server)}
                        </span>
                      </button>
                    ) : (
                      <div className="flex items-center gap-1.5 text-ds-sm text-main">
                        {row.martial && (
                          <SectIcon
                            sectName={row.martial}
                            variant="image"
                            size="xs"
                            className="shrink-0"
                          />
                        )}
                        <span className="truncate">
                          {cleanRoleName(row.roleName)}·{getBaseServerName(row.server)}
                        </span>
                      </div>
                    )}
                  </th>
                  <td className="text-right px-3 py-2 border-b border-l border-base text-ds-xs font-mono text-muted whitespace-nowrap">
                    {formatEquipmentScore(row.equipmentScore)}
                  </td>
                  {hasJusticeColumn && (() => {
                    const snapshot = snapshotByRow.get(row.roleId);
                    const weekly = snapshot ? resolveWeeklyJustice(snapshot) : null;
                    const isFull = weekly?.full ?? false;
                    const justiceText = snapshot && Number.isFinite(snapshot.justice)
                      ? snapshot.justice.toLocaleString('zh-CN')
                      : '—';
                    // 周剩余字段不可信时说明取不到真实值，避免用户把 9,000 当成实际额度
                    const remainHint = weekly && !weekly.expired && !weekly.remainTrusted
                      ? '本周剩余额度未取到，按满额估算'
                      : weekly?.expired
                        ? '本周未登录，按满额估算'
                        : null;
                    return (
                      <td
                        className={`text-right px-3 py-2 border-b border-l border-base text-ds-xs font-mono whitespace-nowrap ${isFull ? 'text-ds-success-strong' : 'text-muted'}`}
                        title={snapshot
                          ? `侠行值 ${justiceText}（快照时间：${formatSnapshotTime(snapshot.snapshotTime)}）${remainHint ? `\n${remainHint}` : ''}`
                          : '没有该角色的茗伊统计快照'}
                      >
                        {formatJusticeRemain(snapshot)}
                      </td>
                    );
                  })()}
                  {columns.map(column => {
                    const cell = row.cells[column.key];
                    const status = cell?.status ?? 'na';
                    const isPending = status === 'pending';
                    return (
                      <td key={column.key} className="border-b border-l border-base p-0.5 text-center">
                        <button
                          type="button"
                          onClick={() => handleCellClick('raid', status, row, column.raid)}
                          disabled={status === 'na'}
                          className={`w-full min-w-[3.2rem] px-1 py-1 rounded-tag border text-ds-xs font-mono transition-colors duration-ds-fast ${CELL_CLASS[status]} ${CELL_HOVER_CLASS[status]} ${status === 'na' ? 'cursor-default' : ''}`}
                          title={isPending
                            ? `${cleanRoleName(row.roleName)} · ${column.raidName} ${column.raid.playerCount}人${column.raid.difficulty}（点击处理该角色该副本的待确认记录）`
                            : status === 'na'
                              ? `${cleanRoleName(row.roleName)} · ${column.raidName} ${column.raid.playerCount}人${column.raid.difficulty}（不适用）`
                              : `${cleanRoleName(row.roleName)} · ${column.raidName} ${column.raid.playerCount}人${column.raid.difficulty}（${cellActionHint(status)}）`}
                        >
                          {cell ? renderCellText(cell) : '—'}
                        </button>
                      </td>
                    );
                  })}
                  {hasTrialParticipants && (
                    <td className="border-b border-l border-base p-0.5 text-center bg-ds-surface-2/20">
                      {(() => {
                        const cell = row.trial;
                        // 进行中的试炼还没出终局、与翻牌次数是正交信息，
                        // 用强调色（沉香褐）+ spinner 覆盖在四态之上，一眼区分「正在打」
                        const isInProgress = cell.inProgress === true;
                        const statusClass = isInProgress
                          ? 'bg-ds-accent-soft text-ds-accent-strong border-ds-accent-soft hover:border-ds-accent'
                          : `${CELL_CLASS[cell.status]} ${CELL_HOVER_CLASS[cell.status]}`;
                        // 单元格宽度按「2/3」这类短文案设计，进行中只显示 3 个字；
                        // 层/关细节放悬停提示，避免撑宽整列
                        const statusText = isInProgress ? '进行中' : renderActivityText(cell);
                        return (
                          <button
                            type="button"
                            onClick={() => handleCellClick('trial', cell.status, row)}
                            disabled={cell.status === 'na'}
                            className={`w-full min-w-[3.2rem] px-1 py-1 rounded-tag border text-ds-xs font-mono transition-colors duration-ds-fast ${statusClass} ${cell.status === 'na' ? 'cursor-default' : ''}`}
                            title={cell.status === 'na'
                              ? `${cleanRoleName(row.roleName)} 未参与试炼之地`
                              : isInProgress
                                ? `${cleanRoleName(row.roleName)} · 试炼之地进行中${cell.inProgressLabel ? `（${cell.inProgressLabel}）` : ''}，尚未出终局${cell.status === 'pending' ? '；另有记录待确认' : ''}（点击查看试炼记录）`
                                : cell.status === 'pending'
                                  ? `${cleanRoleName(row.roleName)} · 试炼之地有记录待确认（点击查看并确认）`
                                  : `${cleanRoleName(row.roleName)} · 试炼之地本周翻牌 ${cell.clearedCount}/${cell.totalCount}${cell.extraCount && cell.extraCount > 0 ? `，另有层首通额外 ${cell.extraCount} 次（不占周额度）` : ''}（${cellActionHint(cell.status)}）`}
                          >
                            <span className="inline-flex items-center justify-center gap-1">
                              {isInProgress && <Loader2 size={12} className="animate-spin shrink-0" />}
                              {statusText}
                            </span>
                          </button>
                        );
                      })()}
                    </td>
                  )}
                  {hasBaizhanParticipants && (
                    <td className="border-b border-l border-base p-0.5 text-center bg-ds-surface-2/20">
                      <button
                        type="button"
                        onClick={() => handleCellClick('baizhan', row.baizhan.status, row)}
                        disabled={row.baizhan.status === 'na'}
                        className={`w-full min-w-[3.2rem] px-1 py-1 rounded-tag border text-ds-xs font-mono transition-colors duration-ds-fast ${CELL_CLASS[row.baizhan.status]} ${CELL_HOVER_CLASS[row.baizhan.status]} ${row.baizhan.status === 'na' ? 'cursor-default' : ''}`}
                        title={row.baizhan.status === 'na'
                          ? `${cleanRoleName(row.roleName)} 未参与百战`
                          : row.baizhan.status === 'pending'
                            ? `${cleanRoleName(row.roleName)} · 百战有记录待确认（点击查看记录）`
                            : `${cleanRoleName(row.roleName)} · 百战本周 ${row.baizhan.clearedCount}/${row.baizhan.totalCount}（${cellActionHint(row.baizhan.status)}）`}
                      >
                        {renderActivityText(row.baizhan)}
                      </button>
                    </td>
                  )}
                  <td className="border-b border-l border-base px-2 py-1 text-center whitespace-nowrap">
                    <span className="inline-flex items-center gap-0.5">
                      <button
                        type="button"
                        onClick={() => copyText(row.accountName, '账号')}
                        className={COPY_ICON_BUTTON_CLASS}
                        title={`复制账号（${row.accountName}）`}
                        aria-label="复制账号"
                      >
                        <Copy size={13} />
                      </button>
                      {row.password && (
                        <button
                          type="button"
                          onClick={() => copyText(row.password ?? '', '密码')}
                          className={COPY_ICON_BUTTON_CLASS}
                          title="复制密码"
                          aria-label="复制密码"
                        >
                          <KeyRound size={13} />
                        </button>
                      )}
                    </span>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>

        {visibleRows.length === 0 && (
          hasActiveFilters ? (
            <div className="flex items-center justify-center gap-2 text-ds-xs text-muted py-2">
              <span>当前筛选条件下没有角色。</span>
              <button
                type="button"
                onClick={clearFilters}
                className="inline-flex items-center gap-0.5 text-muted hover:text-main transition-colors"
              >
                <X size={12} />
                清除筛选
              </button>
            </div>
          ) : (
            <p className="text-ds-xs text-muted text-center py-2">所有角色本周都已清完。</p>
          )
        )}
        {overview.disabledColumnCount > 0 && (
          <p className="text-ds-xs text-muted">
            已跳过 {overview.disabledColumnCount} 个被禁用的副本难度。
          </p>
        )}
        {hiddenSeasonColumnCount > 0 && (
          <p className="text-ds-xs text-muted">
            已隐藏 {hiddenSeasonColumnCount} 个当前赛季副本难度，可在操作列的齿轮里重新打开。
          </p>
        )}
        {columns.length === 0 && (
          <p className="flex flex-wrap items-center gap-2 text-ds-xs text-muted">
            <span>
              {versionFilter !== undefined
                // 版本视图的列只来自该版本下已启用的难度，不存在周常 / 收藏开关，
                // 直接指向「副本卡片」这个唯一的恢复入口。
                ? '该版本下没有已启用的副本难度，切换到「副本卡片」可启用副本难度。'
                : describeEmptyColumns(overview.emptyColumnReasons)}
            </span>
            {overview.emptyColumnReasons.weeklyHiddenByPreference && (
              <button
                type="button"
                onClick={() => {
                  void setShowWeeklyRaidsEnabled(true).catch(() => undefined);
                }}
                className="text-muted hover:text-main transition-colors"
              >
                重新开启展示周常
              </button>
            )}
            {overview.emptyColumnReasons.seasonHiddenByPreference && (
              <button
                type="button"
                onClick={() => setHiddenSeasonColumns([])}
                className="text-muted hover:text-main transition-colors"
              >
                恢复默认显示
              </button>
            )}
          </p>
        )}
      </div>
    </section>
  );
};
