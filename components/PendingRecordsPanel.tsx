import React, { useState, useMemo, useCallback, useEffect, useRef } from 'react';
import { createPortal } from 'react-dom';
import {
  Clock, Check, X, Loader2, AlertTriangle, Package,
  TrendingUp, TrendingDown, Coins, Sparkles, Anchor, Ghost, Package as PackageIcon,
  Flag, Shirt, Crown, BookOpen, FileText, Pencil, Skull, Calendar, ChevronDown,
  Boxes,
} from 'lucide-react';
import { Raid, RaidRecord, ScrapsItem, Account, IncomeCandidate } from '../types';
import { dropScannerService, TrialInProgressWithAccount } from '../services/dropScanner';
import { MingyiProgressCandidate, mingyiProgressService } from '../services/mingyiProgress';
import { db } from '../services/db';
import { getLastMonday, getNextMonday, getTenPersonCycle, getMonthStart, getMonthEnd } from '../utils/cooldownManager';
import { getBaseServerName } from '../utils/serverUtils';
import { MoneyBar } from './MoneyBar';
import {
  computeScrapsExpense,
  computeScrapsValue,
  getRecordScrapsExpense,
  getRecordScrapsValue,
  normalizeScrapsItems,
} from '../utils/scrapsUtils';
import { toast } from '../utils/toastManager';
import { getDefaultBosses } from '../data/raidBosses';
import { getRaidKey } from '../utils/raidUtils';
import { useDebug } from '../contexts/DebugContext';
import { ScrapsItemsEditor } from './ScrapsItemsEditor';
import {
  hasUnreviewedIncomeCandidates,
  formatIncomeCandidateAmount,
  isEstimatedIncomeCandidate,
  selectableIncomeCandidates,
  sumIncomeCandidates,
  toggleIncomeCandidateSelection,
} from '../utils/incomeCandidateUtils';
import {
  getPendingRecordBossConfirmFields,
  getPendingRecordBossSelection,
  isPendingRecordBossSelected,
  togglePendingRecordBossSelection,
} from '../utils/pendingRecordBossSelection';
import { PendingRecordScope, matchesPendingRecordScope, raidFullNameOf } from '../utils/raidCdOverview';

interface PendingRecordsPanelProps {
  records: RaidRecord[];
  raids: Raid[];
  accounts: Account[];
  onRefreshRecords?: () => void;
  onRefreshTrialRecords?: () => void;
  /**
   * 外部请求打开待确认弹窗的信号：每次递增即打开一次。
   * 用于 CD 概览表中点击「待确认」单元格时直接进入确认流程。
   */
  openSignal?: number;
  /**
   * 打开信号附带的目标范围：只显示该角色该副本的待确认记录。
   * 不传或为 null 时展示全部待确认记录（如点击面板上的常驻按钮）。
   */
  openScope?: PendingRecordScope | null;
  /**
   * 正在打但尚未出终局的试炼列表（来自自动轮询扫描）。
   * 面板自身「扫描本周」的结果会合并进本地状态展示。
   */
  trialInProgressList?: TrialInProgressWithAccount[];
  /**
   * 茗伊进度候选列表（跨机 CD 补齐，纯进度项：无金额无掉落）。
   * 来自 useDropScanner 的 mingyiProgressCandidates。
   */
  mingyiProgressCandidates?: MingyiProgressCandidate[];
  /**
   * 茗伊进度候选确认/忽略后的刷新回调（更新 useDropScanner 的候选状态）。
   */
  onRefreshMingyiProgress?: () => void;
}

/** 格式化进行中试炼的提示文案：如「试炼之地·第6层第2关·进行中」 */
const formatTrialInProgress = (item: TrialInProgressWithAccount): string => {
  const layerText = item.layer ? `第${item.layer}层` : '';
  return `试炼之地·${layerText}第${item.stage}关·进行中`;
};

interface RoleInfo {
  name: string;
  server: string;
  accountName: string;
}

/** 确认时编辑表单的数据结构（RaidRecord 部分字段） */
interface EditFormData {
  goldIncome: number;
  goldExpense: number;
  hasXuanjing: boolean;
  hasMaJu: boolean;
  hasPet: boolean;
  hasPendant: boolean;
  hasMount: boolean;
  hasAppearance: boolean;
  hasTitle: boolean;
  hasSecretBook: boolean;
  bossIds: string[];
  notes: string;
  bossNames: string[];
  /** 只有用户切换过 BOSS 时才覆写原字段，保留未编辑的历史/自定义数据。 */
  bossSelectionChanged: boolean;
  /** 是否为散件老板（有散件清单时默认勾选，用户可取消） */
  isScrapsBoss: boolean;
  /** 散件清单（拷贝自 record.scrapsItems，允许用户编辑单价） */
  scrapsItems: ScrapsItem[];
  incomeCandidateIds: string[];
}

/**
 * 待确认记录面板
 *
 * 以按钮 + Modal 形式展示所有自动扫描产生的 pending 记录。
 * 每条记录显示角色、副本、时间、BOSS 进度、掉落物、收入（来自 chatlog）。
 * 确认时打开编辑弹窗，允许修改收支金额、标记位、备注。
 */
export const PendingRecordsPanel: React.FC<PendingRecordsPanelProps> = ({
  records,
  raids,
  accounts,
  onRefreshRecords,
  onRefreshTrialRecords,
  openSignal,
  openScope = null,
  trialInProgressList,
  mingyiProgressCandidates = [],
  onRefreshMingyiProgress,
}) => {
  const [pendingActionId, setPendingActionId] = useState<string | null>(null);
  const [cdConflictRecord, setCdConflictRecord] = useState<RaidRecord | null>(null);
  const [cdConflictAction, setCdConflictAction] = useState<'edit' | 'direct'>('edit');
  const [isModalOpen, setIsModalOpen] = useState(false);
  const [editingRecord, setEditingRecord] = useState<RaidRecord | null>(null);
  const [editForm, setEditForm] = useState<EditFormData | null>(null);
  const [isScanningThisWeek, setIsScanningThisWeek] = useState(false);
  const [isScanMenuOpen, setIsScanMenuOpen] = useState(false);
  const scanMenuRef = useRef<HTMLDivElement>(null);
  // 面板自身手动扫描发现的进行中试炼（与外部轮询路径的 trialInProgressList 合并展示）
  const [manualTrialInProgress, setManualTrialInProgress] = useState<TrialInProgressWithAccount[]>([]);
  // 进行中试炼：本地手动扫描结果优先（更新），否则用外部轮询结果
  const displayTrialInProgress = manualTrialInProgress.length > 0 ? manualTrialInProgress : (trialInProgressList ?? []);
  // Debug 模式：仅在开启时显示「扫描本月」下拉选项
  const { debugEnabled } = useDebug();

  // 点击外部关闭扫描下拉菜单
  useEffect(() => {
    if (!isScanMenuOpen) return;
    const handleClickOutside = (e: MouseEvent) => {
      if (scanMenuRef.current && !scanMenuRef.current.contains(e.target as Node)) {
        setIsScanMenuOpen(false);
      }
    };
    document.addEventListener('mousedown', handleClickOutside);
    return () => document.removeEventListener('mousedown', handleClickOutside);
  }, [isScanMenuOpen]);

  // 筛选所有待确认记录（含 scanning 副本进行中和 pending 可确认）
  // scanning 记录显示为锁定状态，不可确认/拒绝；pending 记录可正常确认/拒绝
  const pendingRecords = useMemo(() => {
    return records.filter(r =>
      r.source === 'auto' && (r.status === 'pending' || r.status === 'scanning')
    );
  }, [records]);

  // 面板常驻按钮的显示条件：有待确认记录或有茗伊进度候选（纯进度项也算待处理内容）
  const hasPendingContent = pendingRecords.length > 0 || (mingyiProgressCandidates?.length ?? 0) > 0;

  // ============ 茗伊进度候选（跨机 CD 补齐，纯进度项） ============

  // 每个候选当前勾选的 BOSS 集合（默认全选；提交时以勾选为准）
  const [progressSelections, setProgressSelections] = useState<Record<string, Set<string>>>({});
  const [progressActionId, setProgressActionId] = useState<string | null>(null);

  // 候选默认全选：新候选出现时初始化其勾选集合
  useEffect(() => {
    setProgressSelections(prev => {
      const next: Record<string, Set<string>> = { ...prev };
      let changed = false;
      for (const candidate of mingyiProgressCandidates ?? []) {
        if (!next[candidate.id]) {
          next[candidate.id] = new Set(candidate.pendingBosses.map(boss => boss.bossId));
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [mingyiProgressCandidates]);

  // 候选列表变化的清理：移除已不存在的候选勾选状态
  useEffect(() => {
    setProgressSelections(prev => {
      const liveIds = new Set((mingyiProgressCandidates ?? []).map(c => c.id));
      const stale = Object.keys(prev).filter(id => !liveIds.has(id));
      if (stale.length === 0) return prev;
      const next = { ...prev };
      for (const id of stale) delete next[id];
      return next;
    });
  }, [mingyiProgressCandidates]);

  const toggleProgressBoss = useCallback((candidateId: string, bossId: string) => {
    setProgressSelections(prev => {
      const current = prev[candidateId] ?? new Set<string>();
      const next = new Set(current);
      if (next.has(bossId)) {
        next.delete(bossId);
      } else {
        next.add(bossId);
      }
      return { ...prev, [candidateId]: next };
    });
  }, []);

  /** 确认茗伊进度候选：以当前勾选为准（部分确认允许） */
  const handleProgressConfirm = useCallback(async (candidate: MingyiProgressCandidate) => {
    const selected = progressSelections[candidate.id];
    if (!selected || selected.size === 0) {
      toast.warning('请至少选择一个首领；如全部忽略请使用忽略按钮');
      return;
    }
    setProgressActionId(candidate.id);
    try {
      await mingyiProgressService.confirmCandidate(
        candidate.id,
        Array.from(selected),
        candidate.revision,
      );
      onRefreshMingyiProgress?.();
      toast.success('进度已确认，本周期 CD 视为已覆盖');
    } catch (error) {
      console.error('确认茗伊进度候选失败:', error);
      toast.error(error instanceof Error ? error.message : '确认失败，请重试');
    } finally {
      setProgressActionId(null);
    }
  }, [progressSelections, onRefreshMingyiProgress]);

  /** 忽略茗伊进度候选：同周期同一批不再弹出 */
  const handleProgressReject = useCallback(async (candidate: MingyiProgressCandidate) => {
    setProgressActionId(candidate.id);
    try {
      await mingyiProgressService.rejectCandidate(candidate.id, candidate.revision);
      onRefreshMingyiProgress?.();
      toast.info('已忽略该进度候选，本周期不再提示');
    } catch (error) {
      console.error('忽略茗伊进度候选失败:', error);
      toast.error(error instanceof Error ? error.message : '忽略失败，请重试');
    } finally {
      setProgressActionId(null);
    }
  }, [onRefreshMingyiProgress]);

  // 关闭弹窗时清除范围，让常驻按钮回到全量列表
  const closeModal = useCallback(() => {
    setIsModalOpen(false);
    setActiveScope(null);
  }, []);

  // 当前打开范围（某角色某副本）：从 CD 概览格子点进来时限定弹窗只显示范围内的记录
  const [activeScope, setActiveScope] = useState<PendingRecordScope | null>(null);

  // 进度候选的弹窗内过滤：有待确认范围时匹配角色 + 副本
  const modalProgressCandidates = useMemo(() => {
    const candidates = mingyiProgressCandidates ?? [];
    if (!activeScope) return candidates;
    return candidates.filter(candidate => {
      if (candidate.roleId !== activeScope.roleId) return false;
      // 与 CD 概览列的判定同一套规则：按「人数 + 难度 + 副本名」的完整名精确匹配，
      // 避免同名副本的不同难度之间串候选
      return candidate.raidFullName === raidFullNameOf(activeScope.raid);
    });
  }, [mingyiProgressCandidates, activeScope]);

  // 弹窗内展示的记录：有待确认范围时只显示该角色该副本的记录
  const modalRecords = useMemo(() => {
    if (!activeScope) return pendingRecords;
    return pendingRecords.filter(record => matchesPendingRecordScope(record, activeScope));
  }, [pendingRecords, activeScope]);

  // 待确认记录变空时自动关闭 modal，避免 modal 显示「待确认记录 (0)」然后被卸载。
  // 有范围（从 CD 概览格子点进来）时按范围内记录数判定：该角色该副本确认完后立即关闭；
  // 无范围（常驻按钮进入）时保持原来的全量判定。
  // 茗伊进度候选不计入关闭判定：候选消失由其自身的确认/忽略流程处理。
  useEffect(() => {
    if (!isModalOpen) return;
    if (activeScope ? modalRecords.length === 0 : pendingRecords.length === 0) {
      if (modalProgressCandidates.length > 0) return;
      closeModal();
    }
  }, [activeScope, modalRecords.length, pendingRecords.length, modalProgressCandidates.length, isModalOpen, closeModal]);

  // 外部（如 CD 概览表的「待确认」单元格）请求打开弹窗：只在信号递增时响应一次，
  // 同时记住这次打开的范围（某角色某副本），弹窗只展示范围内的记录。
  // 范围内已经没有待确认记录时不打开，避免弹出「待确认记录 (0)」的空弹窗。
  const lastOpenSignalRef = useRef<number | undefined>(openSignal);
  useEffect(() => {
    if (openSignal === undefined) return;
    if (lastOpenSignalRef.current === openSignal) return;
    lastOpenSignalRef.current = openSignal;
    setActiveScope(openScope);
    const scopedCount = openScope
      ? pendingRecords.filter(record => matchesPendingRecordScope(record, openScope)).length
      : pendingRecords.length;
    const scopedProgressCount = openScope
      ? (mingyiProgressCandidates ?? []).filter(candidate =>
          candidate.roleId === openScope.roleId
          && candidate.raidFullName === raidFullNameOf(openScope.raid),
        ).length
      : (mingyiProgressCandidates ?? []).length;
    if (scopedCount > 0 || scopedProgressCount > 0) {
      setIsModalOpen(true);
    }
  }, [openSignal, pendingRecords, openScope, mingyiProgressCandidates]);

  // 构建 roleId -> role 信息映射
  const roleMap = useMemo(() => {
    const map = new Map<string, RoleInfo>();
    accounts.forEach(acc => {
      acc.roles.forEach(role => {
        map.set(role.id, {
          name: role.name,
          server: role.server,
          accountName: acc.accountName,
        });
      });
    });
    return map;
  }, [accounts]);

  // 范围提示里的角色名：优先用账号数据里的角色名，取不到再退回记录上的快照
  const pendingScopeRoleName = useMemo(() => {
    if (!activeScope) return '';
    const roleInfo = roleMap.get(activeScope.roleId);
    if (roleInfo) return roleInfo.name;
    const sample = pendingRecords.find(record => record.roleId === activeScope.roleId);
    return sample?.roleName ?? '该角色';
  }, [activeScope, roleMap, pendingRecords]);

  // 编辑弹窗可选的收入候选：只保留整金（0 银 0 铜）入账
  const editableIncomeCandidates = useMemo(
    () => selectableIncomeCandidates(editingRecord?.incomeCandidates),
    [editingRecord],
  );

  const formatDate = useCallback((date: string | number) => {
    const d = new Date(date);
    return d.toLocaleDateString('zh-CN', {
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
    });
  }, []);

  /**
   * 检查 CD 冲突：同一角色、同一副本名、同一 CD 窗口内是否已存在手动记录
   */
  const checkCdConflict = useCallback((record: RaidRecord): boolean => {
    const recordDate = new Date(record.date);
    const isTenPerson = record.raidName?.includes('10人');

    let windowStart: Date;
    let windowEnd: Date;
    if (isTenPerson) {
      const cycle = getTenPersonCycle(recordDate);
      windowStart = cycle.start;
      windowEnd = cycle.end;
    } else {
      windowStart = getLastMonday(recordDate);
      windowEnd = getNextMonday(recordDate);
    }

    return records.some(r => {
      if (r.source !== 'manual') return false;
      if (r.roleId !== record.roleId) return false;
      if (r.raidName !== record.raidName) return false;
      if (r.status === 'rejected') return false;
      const rDate = new Date(r.date);
      return rDate >= windowStart && rDate < windowEnd;
    });
  }, [records]);

  /** 实际打开编辑弹窗（跳过 CD 冲突检查） */
  const doOpenEditModal = useCallback((record: RaidRecord) => {
    setEditingRecord(record);
    // 掉落物中包含"玄晶"时默认勾选玄晶
    const dropsHasXuanjing = record.drops?.some(d => d.includes('玄晶')) ?? false;
    // 散件清单归一化：兼容 v2.1.53 旧数据的 snake_case 键与 npc 单价铜→金问题
    const normalizedScraps = normalizeScrapsItems(record.scrapsItems ?? []);
    const bossSelection = getPendingRecordBossSelection(record);
    setEditForm({
      goldIncome: record.goldIncome || 0,
      goldExpense: record.goldExpense || 0,
      hasXuanjing: record.hasXuanjing || dropsHasXuanjing,
      hasMaJu: record.hasMaJu || false,
      hasPet: record.hasPet || false,
      hasPendant: record.hasPendant || false,
      hasMount: record.hasMount || false,
      hasAppearance: record.hasAppearance || false,
      hasTitle: record.hasTitle || false,
      hasSecretBook: record.hasSecretBook || false,
      notes: record.notes || '',
      bossIds: bossSelection.bossIds,
      bossNames: bossSelection.bossNames,
      bossSelectionChanged: false,
      // 扫描已识别出散件清单时默认勾选散件老板（用户可手动取消）
      isScrapsBoss: record.isScrapsBoss || normalizedScraps.length > 0,
      // 归一化后的新数组，避免直接修改 record 引用导致 React state 异常
      scrapsItems: normalizedScraps,
      // 只回填仍可选的整金候选，旧数据里带银/铜的选中项不再保留
      incomeCandidateIds: selectableIncomeCandidates(record.incomeCandidates)
        .filter(candidate => (record.selectedIncomeCandidateIds ?? []).includes(candidate.id))
        .map(candidate => candidate.id),
    });
  }, []);

  const getIncomeCandidateDate = useCallback((candidate: IncomeCandidate) => {
    const timestamp = candidate.time < 10_000_000_000 ? candidate.time * 1000 : candidate.time;
    return new Date(timestamp).toLocaleString('zh-CN', {
      month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit',
    });
  }, []);

  /** 直接确认（不打开编辑弹窗），调用 confirmRecord 不传 editData */
  const doDirectConfirm = useCallback(async (record: RaidRecord) => {
    setPendingActionId(record.id);
    try {
      await dropScannerService.confirmRecord(record.id);
      onRefreshRecords?.();
      toast.success('记录已确认');
    } catch (error) {
      console.error('确认记录失败:', error);
      toast.error('确认失败，请重试');
    } finally {
      setPendingActionId(null);
    }
  }, [onRefreshRecords]);

  /** 打开编辑弹窗，预填充自动扫描数据 */
  const openEditModal = useCallback((record: RaidRecord) => {
    if (checkCdConflict(record)) {
      setCdConflictAction('edit');
      setCdConflictRecord(record);
      return;
    }
    doOpenEditModal(record);
  }, [checkCdConflict, doOpenEditModal]);

  /** 直接确认（带 CD 冲突预检） */
  const handleDirectConfirm = useCallback((record: RaidRecord) => {
    // 有未核对的多笔收入时必须先进入编辑，避免直接确认悄悄丢弃候选。
    if (hasUnreviewedIncomeCandidates(record)) {
      openEditModal(record);
      return;
    }
    if (checkCdConflict(record)) {
      setCdConflictAction('direct');
      setCdConflictRecord(record);
      return;
    }
    doDirectConfirm(record);
  }, [checkCdConflict, doDirectConfirm, openEditModal]);

  const closeEditModal = useCallback(() => {
    setEditingRecord(null);
    setEditForm(null);
  }, []);

  /** 提交编辑表单，调用 confirmRecord 并传入编辑数据 */
  const handleSubmitEdit = useCallback(async () => {
    if (!editingRecord || !editForm) return;
    setPendingActionId(editingRecord.id);
    try {
      // 散件清单：按用户当前编辑的 unitPrice 重新计算 scrapsValue，
      // 散件支出按清单实际购买价（totalPrice）重算，保证确认后口径一致
      const scrapsValue = computeScrapsValue(editForm.scrapsItems);
      const scrapsExpense = computeScrapsExpense(editForm.scrapsItems);
      const editData: Partial<RaidRecord> = {
        goldIncome: editForm.goldIncome,
        goldExpense: editForm.goldExpense,
        hasXuanjing: editForm.hasXuanjing,
        hasMaJu: editForm.hasMaJu,
        hasPet: editForm.hasPet,
        hasPendant: editForm.hasPendant,
        hasMount: editForm.hasMount,
        hasAppearance: editForm.hasAppearance,
        hasTitle: editForm.hasTitle,
        hasSecretBook: editForm.hasSecretBook,
        notes: editForm.notes.trim() || undefined,
        scrapsItems: editForm.scrapsItems,
        scrapsValue,
        scrapsExpense,
        isScrapsBoss: editForm.isScrapsBoss,
        selectedIncomeCandidateIds: editForm.incomeCandidateIds,
      };
      if (editForm.bossSelectionChanged) {
        Object.assign(editData, getPendingRecordBossConfirmFields(editForm));
      }
      await dropScannerService.confirmRecord(editingRecord.id, editData);
      onRefreshRecords?.();
      toast.success('记录已确认');
      closeEditModal();
    } catch (error) {
      console.error('确认记录失败:', error);
      toast.error('确认失败，请重试');
    } finally {
      setPendingActionId(null);
    }
  }, [editingRecord, editForm, onRefreshRecords, closeEditModal]);

  /** CD 冲突时点击"继续"，根据原操作类型执行编辑或直接确认 */
  const continueAfterConflict = useCallback(() => {
    if (!cdConflictRecord) return;
    const record = cdConflictRecord;
    const action = cdConflictAction;
    setCdConflictRecord(null);
    if (action === 'edit') {
      doOpenEditModal(record);
    } else {
      doDirectConfirm(record);
    }
  }, [cdConflictRecord, cdConflictAction, doOpenEditModal, doDirectConfirm]);

  const handleReject = useCallback(async (record: RaidRecord) => {
    setPendingActionId(record.id);
    try {
      await dropScannerService.rejectRecord(record.id);
      onRefreshRecords?.();
      toast.success('记录已拒绝');
    } catch (error) {
      console.error('拒绝记录失败:', error);
      toast.error('拒绝失败，请重试');
    } finally {
      setPendingActionId(null);
    }
  }, [onRefreshRecords]);

  /**
   * 按时间范围扫描所有账号数据
   * 离线扫描，不依赖 JX3 运行状态，扫描所有账号
   *
   * @param startMs 副本时间下限（毫秒，闭区间）
   * @param endMs 副本时间上限（毫秒，开区间）
   * @param rangeLabel 时间范围标签（如"本周"/"本月"），用于提示文案
   */
  const handleScan = useCallback(async (startMs: number, endMs: number, rangeLabel: string) => {
    if (isScanningThisWeek) return;
    setIsScanMenuOpen(false);
    setIsScanningThisWeek(true);
    try {
      const results = await dropScannerService.scanRaidsInRange(startMs, endMs);
      const totalScanned = results.reduce((sum, r) => sum + (r.instanceCount ?? 0), 0);
      // 角色身份未匹配（未登记 / 区服不一致）既不是扫描出错，也没有扫到任何东西，
      // 必须单独提示，否则用户只会看到「没有需要更新的记录」而查不出原因。
      const unregistered = results.filter(result => result.unregisteredRole);
      const failedCount = results.filter(r => !r.success && !r.unregisteredRole).length;
      const trialDrawsChanged = results.some(result => result.trialDrawsChanged);
      // 提取进行中试炼，供扫描按钮旁的提示展示（无则清空，避免过期提示）
      setManualTrialInProgress(
        results
          .filter(result => result.success && result.trialInProgress)
          .map(result => ({
            accountId: result.accountId,
            ...(result.trialInProgress as NonNullable<typeof result.trialInProgress>),
          })),
      );
      if (totalScanned > 0) {
        toast.success(`扫描完成，处理 ${totalScanned} 条副本或试炼记录`);
        onRefreshRecords?.();
      } else if (trialDrawsChanged) {
        toast.success('已更新试炼翻牌明细');
      }
      if (totalScanned > 0 || trialDrawsChanged) {
        onRefreshTrialRecords?.();
      }
      if (failedCount > 0) {
        toast.warning(`扫描完成但有 ${failedCount} 个账号失败`);
      } else if (totalScanned === 0 && !trialDrawsChanged && unregistered.length === 0) {
        toast.info(`${rangeLabel}没有需要更新的副本或试炼记录`);
      }
      if (unregistered.length > 0) {
        // 逐条列出角色与当前登录区服，并把「该新增」还是「该修正区服」说清楚，
        // 用户照着做即可，不必再翻日志。
        const details = unregistered
          .map(result => {
            const info = result.unregisteredRole;
            if (!info) return '';
            return info.storedServers.length === 0
              ? `「${info.roleName}」未登记（当前登录区服 ${info.server}），请到角色管理中新增`
              : `「${info.roleName}」区服不一致（当前登录 ${info.server}，库里登记 ${info.storedServers.join(' / ')}），请修正该角色的区服`;
          })
          .filter(line => line.length > 0)
          .join('；');
        toast.warning(
          `${unregistered.length} 个账号未能识别副本记录：${details}`,
        );
      }
    } catch (error) {
      console.error(`扫描${rangeLabel}失败:`, error);
      const message = error instanceof Error ? error.message : String(error);
      toast.error(`扫描${rangeLabel}失败: ${message}`);
    } finally {
      setIsScanningThisWeek(false);
    }
  }, [isScanningThisWeek, onRefreshRecords, onRefreshTrialRecords]);

  /** 扫描本周（周一7:00到下周一7:00） */
  const handleScanThisWeek = useCallback(() => {
    const now = new Date();
    void handleScan(getLastMonday(now).getTime(), getNextMonday(now).getTime(), '本周');
  }, [handleScan]);

  /** 扫描本月（本月1日00:00到下月1日00:00） */
  const handleScanThisMonth = useCallback(() => {
    const now = new Date();
    void handleScan(getMonthStart(now).getTime(), getMonthEnd(now).getTime(), '本月');
  }, [handleScan]);

  /** 扫描本赛季（按数据库配置的赛季时间范围） */
  const handleScanThisSeason = useCallback(async () => {
    try {
      const season = await db.getCurrentSeason();
      if (!season || !season.startDate) {
        toast.error('未找到当前赛季配置');
        return;
      }
      const startMs = season.startDate * 1000;
      // endDate 为 0/undefined 表示赛季尚未结束，使用当前时间作为上限
      const endMs = season.endDate && season.endDate > 0
        ? season.endDate * 1000
        : Date.now();
      void handleScan(startMs, endMs, '本赛季');
    } catch (error) {
      console.error('获取当前赛季失败:', error);
      toast.error('获取当前赛季失败，请重试');
    }
  }, [handleScan]);

  const scanMenu = debugEnabled ? (
    // Debug 模式：保留下拉框，提供「扫描本周」+「扫描本月」+「扫描本赛季」三个选项
    <div className="relative" ref={scanMenuRef}>
      <button
        onClick={() => setIsScanMenuOpen(!isScanMenuOpen)}
        disabled={isScanningThisWeek}
        className="flex items-center gap-2 px-3 py-1.5 rounded-lg border border-ds-success-soft dark:border-ds-success-soft bg-ds-success-soft dark:bg-ds-success-soft/20 text-ds-success-strong dark:text-ds-success-strong hover:bg-ds-success-soft dark:hover:bg-ds-success-soft/30 transition-colors text-sm font-medium disabled:opacity-50 disabled:cursor-not-allowed"
        title="选择扫描时间范围"
      >
        {isScanningThisWeek ? (
          <Loader2 className="w-4 h-4 animate-spin" />
        ) : (
          <Calendar className="w-4 h-4" />
        )}
        <span>{isScanningThisWeek ? '扫描中...' : '扫描记录'}</span>
        {!isScanningThisWeek && <ChevronDown className="w-3.5 h-3.5" />}
      </button>
      {isScanMenuOpen && (
        <div className="absolute top-full left-0 mt-1 w-40 bg-surface border border-base rounded-lg shadow-ds-stack z-50 py-1">
          <button
            onClick={handleScanThisWeek}
            className="w-full flex items-center gap-2 px-3 py-2 text-sm text-main hover:bg-ds-success-soft dark:hover:bg-ds-success-soft/20 transition-colors"
          >
            <Calendar className="w-3.5 h-3.5 text-ds-success-strong dark:text-ds-success-strong" />
            <span>扫描本周</span>
          </button>
          <button
            onClick={handleScanThisMonth}
            className="w-full flex items-center gap-2 px-3 py-2 text-sm text-main hover:bg-ds-success-soft dark:hover:bg-ds-success-soft/20 transition-colors"
          >
            <Calendar className="w-3.5 h-3.5 text-ds-success-strong dark:text-ds-success-strong" />
            <span>扫描本月</span>
          </button>
          <button
            onClick={handleScanThisSeason}
            className="w-full flex items-center gap-2 px-3 py-2 text-sm text-main hover:bg-ds-success-soft dark:hover:bg-ds-success-soft/20 transition-colors"
          >
            <Calendar className="w-3.5 h-3.5 text-ds-success-strong dark:text-ds-success-strong" />
            <span>扫描本赛季</span>
          </button>
        </div>
      )}
    </div>
  ) : (
    // 正常模式：直接显示「扫描本周」按钮，无下拉
    <button
      onClick={handleScanThisWeek}
      disabled={isScanningThisWeek}
      className="flex items-center gap-2 px-3 py-1.5 rounded-lg border border-ds-success-soft dark:border-ds-success-soft bg-ds-success-soft dark:bg-ds-success-soft/20 text-ds-success-strong dark:text-ds-success-strong hover:bg-ds-success-soft dark:hover:bg-ds-success-soft/30 transition-colors text-sm font-medium disabled:opacity-50 disabled:cursor-not-allowed"
      title="扫描本周副本记录"
    >
      {isScanningThisWeek ? (
        <Loader2 className="w-4 h-4 animate-spin" />
      ) : (
        <Calendar className="w-4 h-4" />
      )}
      <span>{isScanningThisWeek ? '扫描中...' : '扫描本周'}</span>
    </button>
  );

  return (
    <>
      <div className="flex items-center gap-2">
        {scanMenu}

        {/* 进行中试炼提示：扫描发现玩家正在试炼但尚未出终局时显示 */}
        {displayTrialInProgress.length > 0 && (
          <div className="flex items-center gap-2 px-3 py-1.5 rounded-lg border border-ds-warning-soft dark:border-ds-warning-soft bg-ds-warning-soft dark:bg-ds-warning-soft/20 text-ds-warning-strong dark:text-ds-warning-strong text-sm font-medium">
            <Loader2 className="w-4 h-4 animate-spin" />
            <span>
              {displayTrialInProgress.length === 1
                ? formatTrialInProgress(displayTrialInProgress[0])
                : `试炼进行中（${displayTrialInProgress.length} 个角色）`}
            </span>
          </div>
        )}

        {/* 待确认按钮：仅在有待确认记录或茗伊进度候选时显示 */}
        {hasPendingContent && (
          <button
            onClick={() => {
              setActiveScope(null);
              setIsModalOpen(true);
            }}
            className="relative flex items-center gap-2 px-3 py-1.5 rounded-lg border border-ds-warning-soft dark:border-ds-warning-soft bg-ds-warning-soft dark:bg-ds-warning-soft/20 text-ds-warning-strong dark:text-ds-warning-strong hover:bg-ds-warning-soft dark:hover:bg-ds-warning-soft/30 transition-colors text-sm font-medium"
            title="查看自动扫描的待确认记录与茗伊进度候选"
          >
            <Clock className="w-4 h-4" />
            <span>待确认</span>
            <span className="inline-flex items-center justify-center min-w-[20px] h-5 px-1.5 rounded-tag bg-ds-warning text-ds-fg-inverse text-xs font-bold">
              {pendingRecords.length + (mingyiProgressCandidates?.length ?? 0)}
            </span>
          </button>
        )}
      </div>

      {/* 记录列表 Modal */}
      {isModalOpen && createPortal(
        <div
          className="fixed inset-0 bg-ds-scrim backdrop-blur-sm flex items-center justify-center z-[100] p-4"
          onClick={closeModal}
        >
          <div
            className="bg-surface border border-base rounded-card shadow-ds-modal w-full max-w-2xl max-h-[85vh] overflow-hidden flex flex-col animate-in"
            onClick={e => e.stopPropagation()}
          >
            {/* 标题栏 */}
            <div className="px-6 py-4 border-b border-base flex items-center justify-between bg-surface/50 backdrop-blur-sm flex-shrink-0">
              <div className="flex items-center gap-2">
                <Clock className="w-5 h-5 text-ds-warning dark:text-ds-warning" />
                <h2 className="text-lg font-bold text-main">
                  待确认记录
                  <span className="ml-2 text-ds-warning dark:text-ds-warning">({modalRecords.length + modalProgressCandidates.length})</span>
                </h2>
                {activeScope && (
                  <span className="text-xs text-muted">
                    仅显示 {pendingScopeRoleName} · {activeScope.raid.name} 的记录
                  </span>
                )}
              </div>
              <button
                onClick={closeModal}
                className="text-muted hover:text-main transition-colors p-2 rounded-lg hover:bg-base/50"
                aria-label="关闭"
              >
                <X className="w-5 h-5" />
              </button>
            </div>

            {/* 记录列表 */}
            <div className="flex-1 overflow-y-auto p-4 space-y-3">
              {/* 茗伊进度候选（跨机 CD 补齐，纯进度项不涉及金额） */}
              {modalProgressCandidates.map(candidate => {
                const selection = progressSelections[candidate.id] ?? new Set<string>();
                const isConfirming = progressActionId === candidate.id;
                return (
                  <div
                    key={candidate.id}
                    className={`p-3 rounded-lg border border-ds-success-soft dark:border-ds-success-soft/50 bg-ds-success-soft/20 dark:bg-ds-success-soft/5 ${isConfirming ? 'opacity-50' : ''}`}
                  >
                    {/* 第一行：角色 · 副本 · 来源标签 */}
                    <div className="flex items-center gap-2 flex-wrap mb-2">
                      <span className="text-sm font-semibold text-main">{candidate.roleName}</span>
                      <span className="text-sm text-main font-medium">{candidate.raidFullName}</span>
                      <span
                        className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-[11px] bg-ds-success-soft dark:bg-ds-success-soft/30 text-ds-success-strong border border-ds-success-soft"
                        title="来自茗伊秘境统计的跨机 CD 补齐，确认后本周期该副本视为已打"
                      >
                        <Ghost className="w-3 h-3" />
                        茗伊进度
                      </span>
                      <span className="text-xs text-muted ml-auto">
                        茗伊已清 {candidate.claimedCount} · 已确认 {candidate.confirmedCount} · 待补 {candidate.pendingBosses.length}
                      </span>
                    </div>

                    {/* 第二行：说明 */}
                    <p className="text-xs text-muted mb-2 leading-relaxed">
                      本机记录里还缺这几个首领，茗伊插件统计到了通关进度。勾选实际打过的首领后确认，
                      即可补齐本周期 CD 显示；此项不产生收入/支出记录。
                    </p>

                    {/* 第三行：BOSS 勾选 */}
                    <div className="flex items-center gap-1.5 flex-wrap mb-2">
                      <Skull className="w-3.5 h-3.5 text-rose-500 flex-shrink-0" />
                      {candidate.pendingBosses.map(boss => {
                        const checked = selection.has(boss.bossId);
                        return (
                          <button
                            key={boss.bossId}
                            type="button"
                            onClick={() => toggleProgressBoss(candidate.id, boss.bossId)}
                            disabled={isConfirming}
                            className={`px-2 py-0.5 rounded text-[11px] border transition-colors disabled:opacity-50 ${
                              checked
                                ? 'bg-rose-50 dark:bg-rose-900/20 text-rose-700 dark:text-rose-400 border-rose-200 dark:border-rose-800'
                                : 'bg-surface text-muted border-base hover:border-rose-200 dark:hover:border-rose-800'
                            }`}
                          >
                            {boss.name}
                          </button>
                        );
                      })}
                    </div>

                    {/* 第四行：按钮 */}
                    <div className="flex items-center gap-2">
                      <button
                        onClick={() => handleProgressConfirm(candidate)}
                        disabled={isConfirming || selection.size === 0}
                        className="flex items-center gap-1.5 px-3 py-1 rounded-lg text-sm font-medium text-ds-fg-inverse bg-ds-success hover:bg-ds-success transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
                      >
                        {isConfirming ? (
                          <Loader2 className="w-3.5 h-3.5 animate-spin" />
                        ) : (
                          <Check className="w-3.5 h-3.5" />
                        )}
                        确认补齐
                      </button>
                      <button
                        onClick={() => handleProgressReject(candidate)}
                        disabled={isConfirming}
                        className="flex items-center gap-1.5 px-3 py-1 rounded-lg text-sm font-medium text-muted hover:text-red-500 hover:bg-red-50 dark:hover:bg-red-900/20 border border-base hover:border-red-200 dark:hover:border-red-800 transition-colors disabled:opacity-50"
                      >
                        <X className="w-3.5 h-3.5" />
                        忽略
                      </button>
                    </div>
                  </div>
                );
              })}

              {modalRecords.map(record => {
                const roleInfo = roleMap.get(record.roleId);
                const roleName = roleInfo?.name ?? record.roleName ?? '未知角色';
                const server = roleInfo?.server ?? record.server ?? '';
                const income = record.goldIncome || 0;
                // 待确认列表估价：优先按清单重算（兼容旧数据的铜→金换算），避免显示虚高金额
                const scrapsTotal = getRecordScrapsValue(record);
                // 散件支出：白名单材料的实际购买花费（装备/小铁等其他购买不计入）
                const scrapsExpense = getRecordScrapsExpense(record);
                const bosses = record.bossNames?.filter(n => n) ?? [];
                const isScanning = record.status === 'scanning';
                const incomeCandidates = selectableIncomeCandidates(record.incomeCandidates);
                // 推算候选（公告底薪回退/估算工资）金额与已填收入相同，再提示
                // 「N 笔收入待核对」会与收入显示重复，改用单独的预估提示。
                const estimatedOnly = incomeCandidates.length > 0
                  && incomeCandidates.every(isEstimatedIncomeCandidate);

                return (
                  <div
                    key={record.id}
                    className={`p-3 rounded-lg border transition-opacity ${
                      isScanning
                        ? 'border-ds-border bg-ds-surface-2/30'
                        : 'border-ds-warning-soft dark:border-ds-warning-soft/50 bg-ds-warning-soft/30 dark:bg-ds-warning-soft/5'
                    } ${pendingActionId === record.id ? 'opacity-50' : ''}`}
                  >
                    {/* 第一行：角色 · 副本 · 时间 · 状态标签 */}
                    <div className="flex items-center gap-2 flex-wrap mb-2">
                      <span className="text-sm font-semibold text-main">{roleName}</span>
                      {server && (
                        <span className="text-muted text-xs">·{getBaseServerName(server)}</span>
                      )}
                      <span className="text-sm text-main font-medium">{record.raidName}</span>
                      {isScanning && (
                        <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-tag text-ds-xs bg-ds-surface-2 text-ds-fg-soft border border-ds-border">
                          <Loader2 className="w-3 h-3 animate-spin" />
                          扫描中
                        </span>
                      )}
                      <span className="text-xs text-muted ml-auto">{formatDate(record.date)}</span>
                    </div>

                    {/* 第二行：收支 */}
                    <div className="flex items-center gap-4 mb-2 text-sm">
                      <span className="flex items-center gap-1">
                        <TrendingUp className="w-3.5 h-3.5 text-ds-success-strong" />
                        <span className="text-muted text-xs">收入</span>
                        <span className="font-mono font-semibold text-ds-success dark:text-ds-success">
                          <MoneyBar amount={income} />
                        </span>
                      </span>
                      {incomeCandidates.length > 0 && (
                        <span className="text-xs text-ds-warning-strong" title={estimatedOnly ? '当前收入是按工资公告推算的预估金额，确认前请核对实际到账' : '扫描发现多笔待核对收入，确认前请打开编辑查看'}>
                          {estimatedOnly ? '收入为预估待核对' : `${incomeCandidates.length} 笔收入待核对`}
                        </span>
                      )}
                      <span className="flex items-center gap-1">
                        <TrendingDown className="w-3.5 h-3.5 text-ds-warning-strong" />
                        <span className="text-muted text-xs">支出</span>
                        <span className="font-mono font-semibold text-ds-warning dark:text-ds-warning">
                          <MoneyBar amount={record.goldExpense || 0} />
                        </span>
                      </span>
                      {record.scrapsItems && record.scrapsItems.length > 0 && (
                        <span className="flex items-center gap-1">
                          <Boxes className="w-3.5 h-3.5 text-muted" />
                          <span className="text-muted text-xs">散件</span>
                          <span className="font-mono font-semibold text-main">{record.scrapsItems.length}</span>
                          {scrapsTotal > 0 && (
                            <span className="text-muted text-xs ml-1">
                              ≈ <MoneyBar amount={scrapsTotal} />
                            </span>
                          )}
                          {scrapsExpense > 0 && (
                            <span
                              className="text-muted text-xs ml-1"
                              title="白名单材料的实际购买花费合计；装备/小铁等其他购买不属于散件支出"
                            >
                              支出 <MoneyBar amount={scrapsExpense} />
                            </span>
                          )}
                        </span>
                      )}
                      {record.drops && record.drops.length > 0 && (
                        <span className="flex items-center gap-1 ml-auto">
                          <Package className="w-3.5 h-3.5 text-ds-warning-strong dark:text-ds-warning-strong" />
                          <span className="text-muted text-xs">掉落</span>
                          <span className="font-mono font-semibold text-main">{record.drops.length}</span>
                        </span>
                      )}
                    </div>

                    {/* 第三行：BOSS 进度 */}
                    {bosses.length > 0 && (
                      <div className="flex items-center gap-1.5 flex-wrap mb-2">
                        <Skull className="w-3.5 h-3.5 text-rose-500 flex-shrink-0" />
                        {bosses.map((boss, idx) => (
                          <span
                            key={`${boss}-${idx}`}
                            className="px-1.5 py-0.5 rounded text-ds-xs bg-rose-50 dark:bg-rose-900/20 text-rose-700 dark:text-rose-400 border border-rose-200 dark:border-rose-800"
                          >
                            {boss}
                          </span>
                        ))}
                      </div>
                    )}

                    {/* 第四行：按钮（scanning 状态禁用确认/拒绝） */}
                    {isScanning ? (
                      <div className="flex items-center gap-2 text-xs text-muted">
                        <Loader2 className="w-3.5 h-3.5 animate-spin" />
                        <span>副本进行中，等待扫描完成后可确认</span>
                      </div>
                    ) : (
                      <div className="flex items-center gap-2">
                        <button
                          onClick={() => handleDirectConfirm(record)}
                          disabled={pendingActionId === record.id}
                          className="flex items-center gap-1.5 px-3 py-1 rounded-lg text-sm font-medium text-ds-fg-inverse bg-ds-success hover:bg-ds-success transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
                        >
                          {pendingActionId === record.id ? (
                            <Loader2 className="w-3.5 h-3.5 animate-spin" />
                          ) : (
                            <Check className="w-3.5 h-3.5" />
                          )}
                          确认
                        </button>
                        <button
                          onClick={() => openEditModal(record)}
                          disabled={pendingActionId === record.id}
                          className="flex items-center gap-1.5 px-3 py-1 rounded-lg text-sm font-medium text-ds-success-strong dark:text-ds-success-strong border border-ds-success-soft dark:border-ds-success-soft hover:bg-ds-success-soft dark:hover:bg-ds-success-soft/20 transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
                        >
                          <Pencil className="w-3.5 h-3.5" />
                          编辑
                        </button>
                        <button
                          onClick={() => handleReject(record)}
                          disabled={pendingActionId === record.id}
                          className="flex items-center gap-1.5 px-3 py-1 rounded-lg text-sm font-medium text-muted hover:text-red-500 hover:bg-red-50 dark:hover:bg-red-900/20 border border-base hover:border-red-200 dark:hover:border-red-800 transition-colors disabled:opacity-50"
                        >
                          <X className="w-3.5 h-3.5" />
                          拒绝
                        </button>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        </div>,
        document.body
      )}

      {/* 编辑弹窗 */}
      {editingRecord && editForm && createPortal(
        <div
          className="fixed inset-0 bg-ds-scrim backdrop-blur-sm z-[110] flex items-center justify-center p-4"
          onClick={closeEditModal}
        >
          <div
            className="bg-surface border border-base rounded-card shadow-ds-modal w-full max-w-lg overflow-hidden animate-in"
            onClick={e => e.stopPropagation()}
          >
            {/* 标题栏 */}
            <div className="px-6 py-4 border-b border-base flex items-center justify-between bg-surface/50 backdrop-blur-sm">
              <div>
                <h2 className="text-lg font-bold text-main">确认并编辑记录</h2>
                <p className="text-muted text-xs mt-0.5">
                  <span className="font-medium text-main">
                    {roleMap.get(editingRecord.roleId)?.name ?? editingRecord.roleName}
                  </span>
                  <span className="mx-1.5 text-muted/40">·</span>
                  {editingRecord.raidName}
                </p>
              </div>
              <button
                onClick={closeEditModal}
                className="text-muted hover:text-main transition-colors p-2 rounded-lg hover:bg-base/50"
              >
                <X className="w-5 h-5" />
              </button>
            </div>

            {/* 表单 */}
            <div className="p-5 space-y-4 max-h-[70vh] overflow-y-auto">
              {/* 收支输入 */}
              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label className="flex items-center gap-2 text-sm font-medium text-main mb-1.5">
                    <TrendingUp className="w-4 h-4 text-ds-success-strong" />
                    金币收入
                  </label>
                  <div className="relative">
                    <Coins className="absolute left-3 top-1/2 -translate-y-1/2 w-4 h-4 text-ds-success-strong" />
                    <input
                      type="number"
                      min="0"
                      value={editForm.goldIncome || ''}
                      onChange={e => setEditForm({
                        ...editForm,
                        goldIncome: Number(e.target.value),
                        // 手动输入代表用户覆盖候选汇总，清除候选选中态避免显示与金额不一致。
                        incomeCandidateIds: [],
                      })}
                      placeholder="收入金额"
                      className="w-full pl-9 pr-3 py-2.5 bg-surface border border-ds-success-soft dark:border-ds-success-soft rounded-lg text-main placeholder:text-muted focus:outline-none focus:ring-2 focus:ring-ds-success transition-all font-mono text-[1rem]"
                    />
                  </div>
                </div>
                <div>
                  <label className="flex items-center gap-2 text-sm font-medium text-main mb-1.5">
                    <TrendingDown className="w-4 h-4 text-ds-warning-strong" />
                    金币支出
                  </label>
                  <div className="relative">
                    <Coins className="absolute left-3 top-1/2 -translate-y-1/2 w-4 h-4 text-ds-warning-strong" />
                    <input
                      type="number"
                      min="0"
                      value={editForm.goldExpense || ''}
                      onChange={e => setEditForm({ ...editForm, goldExpense: Number(e.target.value) })}
                      placeholder="支出金额"
                      className="w-full pl-9 pr-3 py-2.5 bg-surface border border-ds-warning-soft dark:border-ds-warning-soft rounded-lg text-main placeholder:text-muted focus:outline-none focus:ring-2 focus:ring-ds-warning transition-all font-mono text-[1rem]"
                    />
                  </div>
                </div>
              </div>

              {/* 收入候选：没有明确工资标记时保留多笔入账，避免静默取第一笔。
                  只展示整金（0 银 0 铜）入账，零钱拾取不参与工资结算。 */}
              {editableIncomeCandidates.length > 0 && (
                <div className="rounded-lg border border-ds-warning-soft bg-ds-warning-soft/20 p-3">
                  <div className="flex items-center justify-between gap-2 mb-2">
                    <div>
                      <p className="text-sm font-medium text-main">收入候选</p>
                      <p className="text-xs text-muted mt-0.5">请选择属于本场副本的入账，可多选；无法确认时保留为 0。保存收入按整金记录。</p>
                    </div>
                    <span className="text-xs text-ds-warning-strong">待核对</span>
                  </div>
                  <div className="space-y-1.5">
                    {editableIncomeCandidates.map(candidate => {
                      const selected = editForm?.incomeCandidateIds.includes(candidate.id) ?? false;
                      return (
                        <button
                          key={candidate.id}
                          type="button"
                          className={`w-full flex items-center justify-between rounded-md border px-3 py-2 text-left text-sm transition-colors ${
                            selected
                              ? 'border-ds-success-soft bg-ds-success-soft/50 text-ds-success-strong'
                              : 'border-base bg-surface text-main hover:border-ds-warning-soft'
                          }`}
                          onClick={() => {
                            if (!editForm) return;
                            const ids = toggleIncomeCandidateSelection(editForm.incomeCandidateIds, candidate.id);
                            const total = sumIncomeCandidates(editableIncomeCandidates, ids);
                            setEditForm({ ...editForm, incomeCandidateIds: ids, goldIncome: total });
                          }}
                        >
                          <span className="flex items-center gap-2">
                            <span className={`inline-flex h-4 w-4 items-center justify-center rounded border ${selected ? 'border-ds-success bg-ds-success text-ds-fg-inverse' : 'border-base'}`}>
                              {selected && <Check className="h-3 w-3" />}
                            </span>
                            <span>{getIncomeCandidateDate(candidate)}</span>
                            {isEstimatedIncomeCandidate(candidate) && (
                              <span className="rounded border border-ds-warning-soft px-1 text-ds-xs text-ds-warning-strong">
                                预估
                              </span>
                            )}
                          </span>
                          <span className="font-mono font-semibold">{formatIncomeCandidateAmount(candidate)}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>
              )}

              {/* BOSS 进度编辑 */}
              {editingRecord && (() => {
                const raidName = editingRecord.raidName || '';
                // 保留“·元心殿”等独立副本名；旧记录可能还带有“25人普通”等前缀。
                const baseName = raidName.replace(/^(?:(?:10|25)人(?:普通|英雄|挑战)?|普通|英雄|挑战)\s*/, '');
                const configuredRaid = raids.find(raid => getRaidKey(raid) === raidName)
                  ?? raids.find(raid => raid.name === raidName);
                const bosses = configuredRaid?.bosses ?? getDefaultBosses(raidName) ?? getDefaultBosses(baseName);
                if (!bosses?.length) return null;
                return (
                  <div>
                    <label className="flex items-center gap-2 text-sm font-medium text-main mb-1.5">
                      <Skull className="w-4 h-4 text-rose-500" />
                      BOSS 进度
                    </label>
                    <div className="flex flex-wrap gap-2">
                      {bosses.map(boss => {
                        const selected = isPendingRecordBossSelected(editForm, boss);
                        return (
                          <button
                            key={boss.id}
                            type="button"
                            onClick={() => {
                              const nextSelection = togglePendingRecordBossSelection(
                                editForm,
                                boss,
                                bosses,
                              );
                              setEditForm({
                                ...editForm,
                                ...nextSelection,
                                bossSelectionChanged: true,
                              });
                            }}
                            className={`px-2.5 py-1 rounded-lg text-sm font-medium border transition-colors ${
                              selected
                                ? 'bg-ds-success-soft dark:bg-ds-success-soft/20 text-ds-success-strong dark:text-ds-success-strong border-ds-success-soft dark:border-ds-success-soft'
                                : 'bg-surface text-muted border-base hover:border-ds-success-soft dark:hover:border-ds-success-soft hover:text-main'
                            }`}
                          >
                            {boss.name}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                );
              })()}

              {/* 标记位 */}
              <div className="grid grid-cols-2 sm:grid-cols-4 gap-3 p-3 bg-base rounded-lg border border-base">
                {[
                  { key: 'hasXuanjing' as const, label: '玄晶', icon: Sparkles, color: 'text-ds-warning-strong' },
                  { key: 'hasMaJu' as const, label: '马具', icon: Anchor, color: 'text-blue-500' }, // design-scan-ignore: R10 掉落品分类色
                  { key: 'hasPet' as const, label: '宠物', icon: Ghost, color: 'text-purple-500' }, // design-scan-ignore: R10 掉落品分类色
                  { key: 'hasPendant' as const, label: '挂件', icon: PackageIcon, color: 'text-orange-500' }, // design-scan-ignore: R10 掉落品分类色
                  { key: 'hasMount' as const, label: '坐骑', icon: Flag, color: 'text-green-500' }, // design-scan-ignore: R10 掉落品分类色
                  { key: 'hasAppearance' as const, label: '外观', icon: Shirt, color: 'text-pink-500' },
                  { key: 'hasTitle' as const, label: '称号', icon: Crown, color: 'text-yellow-600' }, // design-scan-ignore: R10 掉落品分类色
                  { key: 'hasSecretBook' as const, label: '秘籍', icon: BookOpen, color: 'text-cyan-600' }, // design-scan-ignore: R10 掉落品分类色
                ].map(({ key, label, icon: Icon, color }) => (
                  <div key={key} className="flex items-center gap-2">
                    <input
                      type="checkbox"
                      checked={editForm[key]}
                      onChange={e => setEditForm({ ...editForm, [key]: e.target.checked })}
                      id={`edit-${key}`}
                      className="w-4 h-4 text-primary rounded border-base focus:ring-primary"
                    />
                    <label htmlFor={`edit-${key}`} className="flex items-center gap-1.5 cursor-pointer text-sm text-main select-none">
                      <Icon className={`w-3.5 h-3.5 ${color}`} />
                      <span>{label}</span>
                    </label>
                  </div>
                ))}
              </div>

              {/* 散件老板 */}
              <div className="space-y-3">
                <div className="flex items-center justify-between">
                  <label htmlFor="edit-isScrapsBoss" className="flex items-center gap-2 cursor-pointer select-none">
                    <div className="w-1 h-4 bg-primary rounded"></div>
                    <input
                      type="checkbox"
                      checked={editForm.isScrapsBoss}
                      onChange={e => setEditForm({ ...editForm, isScrapsBoss: e.target.checked })}
                      id="edit-isScrapsBoss"
                      className="w-4 h-4 text-ds-success-strong rounded border-base focus:ring-ds-success"
                    />
                    <Boxes className={`w-3.5 h-3.5 ${editForm.isScrapsBoss ? 'text-ds-success-strong' : 'text-muted'}`} />
                    <h3 className="text-sm font-semibold text-main">散件老板</h3>
                  </label>
                  <span className="text-ds-xs text-muted">勾选后估价计入统计</span>
                </div>
                {computeScrapsExpense(editForm.scrapsItems) > 0 && (
                  <p
                    className="text-xs text-muted flex items-center gap-1"
                    title="白名单材料的实际购买花费合计；装备/小铁等其他购买不属于散件支出"
                  >
                    <Coins className="w-3.5 h-3.5" />
                    散件支出: <MoneyBar amount={computeScrapsExpense(editForm.scrapsItems)} />
                  </p>
                )}
                <ScrapsItemsEditor
                  items={editForm.scrapsItems}
                  onChange={items => setEditForm({ ...editForm, scrapsItems: items })}
                  editable={false}
                  showSourceLabel
                  isScrapsBoss={editForm.isScrapsBoss}
                  listMaxHeightClass="none"
                />
              </div>

              {/* 备注 */}
              <div>
                <label className="block text-sm font-medium text-main mb-1.5">
                  <FileText className="w-4 h-4 inline mr-1" />
                  备注
                </label>
                <textarea
                  value={editForm.notes}
                  onChange={e => setEditForm({ ...editForm, notes: e.target.value })}
                  placeholder="可选"
                  rows={2}
                  className="w-full px-3 py-2.5 bg-surface border border-base rounded-lg text-main placeholder:text-muted focus:outline-none focus:ring-2 focus:ring-base transition-all resize-none text-sm"
                />
              </div>

              {/* 操作按钮 */}
              <div className="flex gap-2.5 pt-2">
                <button
                  onClick={closeEditModal}
                  className="flex-1 px-4 py-2.5 border border-base text-main rounded-lg font-medium hover:bg-base transition-colors text-sm"
                >
                  取消
                </button>
                <button
                  onClick={handleSubmitEdit}
                  disabled={pendingActionId === editingRecord.id}
                  className="flex-1 px-4 py-2.5 bg-primary text-white rounded-lg font-medium hover:bg-primary-hover transition-colors disabled:opacity-50 disabled:cursor-not-allowed flex items-center justify-center gap-2 text-sm"
                >
                  {pendingActionId === editingRecord.id ? (
                    <>
                      <Loader2 className="w-4 h-4 animate-spin" />
                      <span>提交中...</span>
                    </>
                  ) : (
                    <>
                      <Check className="w-4 h-4" />
                      <span>确认</span>
                    </>
                  )}
                </button>
              </div>
            </div>
          </div>
        </div>,
        document.body
      )}

      {/* CD 冲突确认弹窗 */}
      {cdConflictRecord && createPortal(
        <div
          className="fixed inset-0 bg-ds-scrim backdrop-blur-sm flex items-center justify-center z-[120] p-4"
          onClick={() => setCdConflictRecord(null)}
        >
          <div
            className="bg-surface border border-base rounded-card shadow-ds-modal w-full max-w-sm p-6 animate-in"
            onClick={e => e.stopPropagation()}
          >
            <div className="flex items-center gap-3 mb-4">
              <div className="w-10 h-10 rounded-full bg-ds-warning-soft dark:bg-ds-warning-soft/30 flex items-center justify-center flex-shrink-0">
                <AlertTriangle className="w-5 h-5 text-ds-warning dark:text-ds-warning" />
              </div>
              <h3 className="text-lg font-bold text-main">CD 冲突提醒</h3>
            </div>
            <p className="text-sm text-muted mb-2 leading-relaxed">
              角色 <span className="font-medium text-main">
                {roleMap.get(cdConflictRecord.roleId)?.name ?? cdConflictRecord.roleName}
              </span> 在当前 CD 周期内已存在
              <span className="font-medium text-main">「{cdConflictRecord.raidName}」</span>
              的手动记录。
            </p>
            <p className="text-sm text-muted mb-6 leading-relaxed">
              确认此自动记录后，两条记录将共存并共享 CD。是否继续？
            </p>
            <div className="flex gap-3 justify-end">
              <button
                onClick={() => setCdConflictRecord(null)}
                className="px-4 py-2 text-sm font-medium text-muted hover:text-main rounded-lg hover:bg-base transition-colors"
              >
                取消
              </button>
              <button
                onClick={continueAfterConflict}
                className="px-4 py-2 text-sm font-medium text-ds-fg-inverse bg-ds-warning hover:bg-ds-warning rounded-lg transition-colors flex items-center gap-1.5"
              >
                {cdConflictAction === 'edit' ? (
                  <>
                    <Pencil className="w-3.5 h-3.5" />
                    继续编辑
                  </>
                ) : (
                  <>
                    <Check className="w-3.5 h-3.5" />
                    继续确认
                  </>
                )}
              </button>
            </div>
          </div>
        </div>,
        document.body
      )}
    </>
  );
};
