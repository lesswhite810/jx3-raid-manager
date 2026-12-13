import React, { useState, useMemo, useCallback } from 'react';
import { createPortal } from 'react-dom';
import { RaidRecord, Raid } from '../types';
import { X, Search, Calendar, Sparkles, Trash2, CheckCircle, AlertCircle, Loader2, TrendingUp, TrendingDown, Wallet, Info, Anchor, Ghost, Package, Shirt, Crown, Flag, Pencil, BookOpen, Check, Clock, AlertTriangle, Boxes } from 'lucide-react';
import { MoneyBar } from './MoneyBar';
import { getRecordScrapsExpense, getRecordScrapsValue } from '../utils/scrapsUtils';
import { getLastMonday, getNextMonday, getTenPersonCycle } from '../utils/cooldownManager';
import { calculateBossCooldowns } from '../utils/bossCooldownManager';
import { BossCooldownSummary } from './BossCooldownDisplay';
import { getBaseServerName } from '../utils/serverUtils';
import { db } from '../services/db';
import { dropScannerService } from '../services/dropScanner';
import { toast } from '../utils/toastManager';

interface RoleWithStatus {
  id: string;
  name: string;
  server: string;
  region: string;
  sect?: string;
  accountId: string;
  accountName: string;
}

interface RoleRecordsModalProps {
  isOpen: boolean;
  onClose: () => void;
  role: RoleWithStatus;
  records: RaidRecord[];
  raid: Raid;
  setRecords?: React.Dispatch<React.SetStateAction<RaidRecord[]>>;
  currentUserId?: string;
  isAdmin?: boolean;
  onEditRecord?: (record: RaidRecord) => void;
  onRefreshRecords?: () => void;
}

export const RoleRecordsModal: React.FC<RoleRecordsModalProps> = ({
  isOpen,
  onClose,
  role,
  records,
  raid,
  setRecords,
  currentUserId,
  isAdmin = false,
  onEditRecord,
  onRefreshRecords
}) => {
  const [deletingRecordId, setDeletingRecordId] = useState<string | null>(null);
  const [showConfirmDialog, setShowConfirmDialog] = useState(false);
  const [recordToDelete, setRecordToDelete] = useState<RaidRecord | null>(null);
  const [showSuccess, setShowSuccess] = useState(false);
  const [showError, setShowError] = useState(false);
  const [errorMessage, setErrorMessage] = useState('');
  // pending 记录确认/拒绝的处理中状态
  const [pendingActionId, setPendingActionId] = useState<string | null>(null);
  // CD 冲突状态
  const [cdConflictRecord, setCdConflictRecord] = useState<RaidRecord | null>(null);

  const isTenPerson = raid.playerCount === 10;
  const maxRecords = isTenPerson ? 2 : 1;

  const weekInfo = useMemo(() => {
    const now = new Date();
    // 统计周期起点：周一 00:00
    const weekStart = getLastMonday(now);
    const weekEnd = getNextMonday(now);
    return { start: weekStart, end: weekEnd };
  }, []);

  const roleRecords = useMemo(() => {
    const safeRecords = Array.isArray(records) ? records : [];
    const weekStartTime = weekInfo.start.getTime();
    const weekEndTime = weekInfo.end.getTime();

    const difficultyText = raid.difficulty;

    return safeRecords
      .filter(r => {
        const matchesRole = r.roleId === role.id;
        const matchesName = r.raidName.includes(raid.name);
        const matchesDifficulty = r.raidName.includes(difficultyText);
        const matchesPlayerCount = r.raidName.includes(`${raid.playerCount}人`);
        const recordTime = new Date(r.date).getTime();
        const matchesTimeRange = recordTime >= weekStartTime && recordTime <= weekEndTime;

        return matchesRole && matchesName && matchesDifficulty && matchesPlayerCount && matchesTimeRange;
      })
      .sort((a, b) => new Date(b.date).getTime() - new Date(a.date).getTime());
  }, [records, role.id, raid, weekInfo]);

  // 用于统计的记录：排除待确认、已拒绝和扫描中的自动扫描记录
  const confirmedRoleRecords = useMemo(() => {
    return roleRecords.filter(r => {
      if (r.source === 'auto' && (r.status === 'pending' || r.status === 'rejected' || r.status === 'scanning')) return false;
      return true;
    });
  }, [roleRecords]);

  const totalIncome = confirmedRoleRecords.reduce((sum, r) => sum + (Number(r.goldIncome) || 0), 0);
  const totalExpense = confirmedRoleRecords.reduce((sum, r) => sum + (Number(r.goldExpense) || 0), 0);
  const xuanjingCount = confirmedRoleRecords.filter(r => r.hasXuanjing).length;
  // 散件估价合计：仅统计 isScrapsBoss=true 的记录（与设计文档 §7.2 一致）
  const totalScrapsValue = confirmedRoleRecords
    .filter(r => r.isScrapsBoss)
    .reduce((sum, r) => sum + getRecordScrapsValue(r), 0);
  const totalNet = totalIncome - totalExpense;

  const bossCooldowns = useMemo(() => {
    return calculateBossCooldowns(raid, confirmedRoleRecords.flatMap(r => {
      // 支持多选BOSS：为每个bossId创建一个记录
      if (r.bossIds && r.bossIds.length > 0) {
        return r.bossIds.map(bossId => ({
          id: r.id,
          raidRecordId: r.id,
          bossId: bossId,
          bossName: r.bossNames?.[r.bossIds?.indexOf(bossId) || 0] || '',
          date: r.date,
          roleId: r.roleId,
          accountId: r.accountId
        }));
      }
      // 向后兼容单选BOSS
      return [{
        id: r.id,
        raidRecordId: r.id,
        bossId: r.bossId || '',
        bossName: r.bossName || '',
        date: r.date,
        roleId: r.roleId,
        accountId: r.accountId
      }];
    }), role.id);
  }, [raid, confirmedRoleRecords, role.id]);

  const canDeleteRecord = useCallback((record: RaidRecord): boolean => {
    if (isAdmin) return true;
    if (currentUserId && record.accountId === currentUserId) return true;
    return false;
  }, [isAdmin, currentUserId]);

  const formatDate = useCallback((dateString: string | number) => {
    const date = new Date(dateString);
    return date.toLocaleDateString('zh-CN', {
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit'
    });
  }, []);

  const handleDeleteClick = useCallback((record: RaidRecord) => {
    if (!canDeleteRecord(record)) {
      setErrorMessage('您没有权限删除此记录');
      setShowError(true);
      setTimeout(() => setShowError(false), 3000);
      return;
    }
    setRecordToDelete(record);
    setShowConfirmDialog(true);
  }, [canDeleteRecord]);

  const handleDeleteConfirm = useCallback(async () => {
    if (!recordToDelete || !setRecords) {
      setShowConfirmDialog(false);
      return;
    }

    setDeletingRecordId(recordToDelete.id);
    setShowConfirmDialog(false);

    try {
      await new Promise(resolve => setTimeout(resolve, 500));

      try {
        await db.deleteRecord(recordToDelete.id);
        onRefreshRecords?.();
      } catch (error) {
        console.error('删除记录失败:', error);
        throw error;
      }

      setShowSuccess(true);
      setTimeout(() => setShowSuccess(false), 2000);

    } catch (error) {
      setErrorMessage('删除失败，请重试');
      setShowError(true);
      setTimeout(() => setShowError(false), 3000);
    } finally {
      setDeletingRecordId(null);
      setRecordToDelete(null);
    }
  }, [recordToDelete, setRecords]);

  const handleDeleteCancel = useCallback(() => {
    setShowConfirmDialog(false);
    setRecordToDelete(null);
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

    return roleRecords.some(r => {
      if (r.source !== 'manual') return false;
      if (r.roleId !== record.roleId) return false;
      if (r.raidName !== record.raidName) return false;
      if (r.status === 'rejected') return false;
      const rDate = new Date(r.date);
      return rDate >= windowStart && rDate < windowEnd;
    });
  }, [roleRecords]);

  /** 直接确认（带 CD 冲突预检） */
  const handleConfirmRecord = useCallback((record: RaidRecord) => {
    if (checkCdConflict(record)) {
      setCdConflictRecord(record);
      return;
    }
    doDirectConfirm(record);
  }, [checkCdConflict]);

  /** 实际执行确认（跳过 CD 冲突检查） */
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

  /** CD 冲突后继续确认 */
  const continueAfterConflict = useCallback(() => {
    if (!cdConflictRecord) return;
    const record = cdConflictRecord;
    setCdConflictRecord(null);
    doDirectConfirm(record);
  }, [cdConflictRecord, doDirectConfirm]);

  // 拒绝 pending 记录：status -> 'rejected'，不参与 CD 计算
  const handleRejectRecord = useCallback(async (record: RaidRecord) => {
    setPendingActionId(record.id);
    try {
      await dropScannerService.rejectRecord(record.id);
      onRefreshRecords?.();
      toast.info('记录已拒绝');
    } catch (error) {
      console.error('拒绝记录失败:', error);
      toast.error('拒绝失败，请重试');
    } finally {
      setPendingActionId(null);
    }
  }, [onRefreshRecords]);

  const handleClose = useCallback(() => {
    if (deletingRecordId) return;
    onClose();
  }, [deletingRecordId, onClose]);


  if (!isOpen) return null;

  return createPortal(
    <div className="fixed inset-0 bg-ds-scrim backdrop-blur-sm flex items-center justify-center z-[100] p-4 overflow-hidden">
      <div className="bg-surface border border-base rounded-2xl shadow-ds-modal w-full max-w-lg max-h-[85vh] overflow-hidden flex flex-col animate-in">
        <div className="px-6 py-4 border-b border-base flex items-center justify-between bg-surface/50 backdrop-blur-sm flex-shrink-0">
          <div>
            <h2 className="text-lg font-bold text-main">副本记录详情</h2>
            <p className="text-muted text-xs mt-0.5">
              <span className="font-medium text-main">{role.name}·{getBaseServerName(role.server)}</span>
              <span className="mx-1.5 text-muted/40">·</span>
              {isTenPerson ? '10人' : '25人'}{raid.difficulty}{raid.name}
            </p>
          </div>
          <button
            onClick={handleClose}
            className="text-muted hover:text-main transition-colors p-2 rounded-lg hover:bg-base/50 active:scale-95"
            aria-label="关闭"
          >
            <X className="w-5 h-5" />
          </button>
        </div>

        <div className="bg-base px-5 py-3 border-b border-base flex-shrink-0">
          <div className="flex items-start justify-between gap-3">
            <div className="flex items-center gap-4 flex-wrap">
              <div className="flex items-center gap-1.5" title="总收入">
                <TrendingUp className="w-4 h-4 text-ds-success-strong dark:text-ds-success-strong flex-shrink-0" />
                <span className="text-[1rem] font-bold text-ds-success dark:text-ds-success"><MoneyBar amount={totalIncome || 0} /></span>
              </div>
              <div className="flex items-center gap-1.5" title="总支出">
                <TrendingDown className="w-4 h-4 text-ds-warning-strong dark:text-ds-warning-strong flex-shrink-0" />
                <span className="text-[1rem] font-bold text-ds-warning dark:text-ds-warning"><MoneyBar amount={totalExpense || 0} /></span>
              </div>
              <div className="flex items-center gap-1.5" title="净收入">
                <Wallet className="w-4 h-4 text-muted flex-shrink-0" />
                <span className={`text-[1rem] font-bold ${totalNet >= 0 ? 'text-ds-success dark:text-ds-success' : 'text-ds-warning dark:text-ds-warning'}`}><MoneyBar amount={totalNet || 0} /></span>
              </div>
              {xuanjingCount > 0 && (
                <span className="text-xs bg-ds-warning-soft text-ds-warning-strong px-2 py-0.5 rounded-md font-medium flex items-center gap-1 shadow-sm">
                  <Sparkles className="w-3 h-3" />
                  {xuanjingCount}
                </span>
              )}
              {totalScrapsValue > 0 && (
                <div className="flex items-center gap-1 text-muted text-xs" title={`散件估价合计（仅含 isScrapsBoss=true 的记录）`}>
                  <Boxes className="w-3.5 h-3.5" />
                  <span className="font-mono font-semibold text-main"><MoneyBar amount={totalScrapsValue} iconSize={14} /></span>
                </div>
              )}
            </div>

            <div className="flex flex-col flex-shrink-0">
              {bossCooldowns && bossCooldowns.length > 0 ? (
                <div className="flex items-center justify-center p-1">
                  <BossCooldownSummary bossCooldowns={bossCooldowns} transparent />
                </div>
              ) : (
                <div className="flex items-center justify-center bg-surface border border-base px-3 py-1.5 rounded-md shadow-sm">
                  <span className="text-sm font-bold text-main">{confirmedRoleRecords.length} <span className="text-muted text-xs font-normal mx-0.5">/</span> {maxRecords}</span>
                </div>
              )}
            </div>
          </div>
        </div>

        <div className="flex-1 overflow-y-auto p-4 scroll-smooth">
          {roleRecords.length === 0 ? (
            <div className="flex flex-col items-center justify-center py-16 text-muted">
              <div className="w-16 h-16 bg-base rounded-full flex items-center justify-center mb-4">
                <Search className="w-8 h-8 text-muted/50" />
              </div>
              <p className="text-[1rem] font-medium mb-2">暂无记录</p>
            </div>
          ) : (
            <div className="space-y-3">
              {roleRecords.map((record) => {
                const isPending = record.source === 'auto' && record.status === 'pending';
                const isScanning = record.source === 'auto' && record.status === 'scanning';
                const isRejected = record.status === 'rejected';
                const isAutoRecord = record.source === 'auto';

                return (
                <div
                  key={record.id}
                  className={`p-4 rounded-card border-2 transition-all duration-200 hover:shadow-ds-stack ${
                    deletingRecordId === record.id || pendingActionId === record.id ? 'opacity-50' : ''
                  } ${
                    isRejected
                      ? 'border-base bg-base/30 dark:bg-base/10'
                      : isScanning
                        ? 'border-slate-200 dark:border-slate-700 bg-slate-50/50 dark:bg-slate-800/10'
                        : isPending
                          ? 'border-ds-warning-soft dark:border-ds-warning-soft bg-ds-warning-soft dark:bg-ds-warning-soft/10'
                          : record.hasXuanjing
                            ? 'border-ds-warning-soft dark:border-ds-warning-soft bg-ds-warning-soft dark:bg-ds-warning-soft/20'
                            : 'border-base bg-surface'
                  }`}
                >
                  <div className="flex items-start justify-between gap-4">
                    <div className="flex-1 min-w-0">
                      <div className="flex items-center gap-3 mb-2 flex-wrap">

                        <div className="flex items-center gap-1.5 text-xs text-muted">
                          <Calendar className="w-3.5 h-3.5 flex-shrink-0" />
                          <span className="font-medium">{formatDate(record.date)}</span>
                        </div>

                        {/* pending / scanning / rejected 状态标记 */}
                        {isScanning && (
                          <span className="px-2 py-0.5 bg-slate-100 text-slate-600 dark:bg-slate-800 dark:text-slate-400 text-xs rounded font-medium flex items-center gap-1" title="副本进行中，扫描未完成">
                            <Clock className="w-3 h-3" />扫描中
                          </span>
                        )}
                        {isPending && (
                          <span className="px-2 py-0.5 bg-ds-warning-soft text-ds-warning-strong dark:bg-ds-warning-soft/30 dark:text-ds-warning-strong text-xs rounded font-medium flex items-center gap-1" title="自动扫描记录，等待确认">
                            <Clock className="w-3 h-3" />待确认
                          </span>
                        )}
                        {isRejected && (
                          <span className="px-2 py-0.5 bg-slate-200 text-slate-500 dark:bg-slate-700/50 dark:text-slate-400 text-xs rounded font-medium" title="已拒绝，不参与 CD 计算">
                            已拒绝
                          </span>
                        )}
                        {isAutoRecord && record.status === 'confirmed' && (
                          <span className="px-2 py-0.5 bg-ds-success-soft text-ds-success-strong dark:bg-ds-success-soft/30 dark:text-ds-success-strong text-xs rounded font-medium" title="自动扫描已确认">
                            自动
                          </span>
                        )}

                        {record.goldIncome > 0 && (
                          <div className="flex items-center gap-1" title="收入">
                            <TrendingUp className="w-3.5 h-3.5 text-ds-success-strong dark:text-ds-success-strong flex-shrink-0" />
                            <span className="text-sm font-semibold text-ds-success-strong dark:text-ds-success-strong"><MoneyBar amount={record.goldIncome} iconSize={14} /></span>
                          </div>
                        )}
                        {record.goldExpense && record.goldExpense > 0 ? (
                          <div className="flex items-center gap-1" title="支出">
                            <TrendingDown className="w-3.5 h-3.5 text-ds-warning-strong dark:text-ds-warning-strong flex-shrink-0" />
                            <span className="text-sm font-semibold text-ds-warning-strong dark:text-ds-warning-strong"><MoneyBar amount={record.goldExpense} iconSize={14} /></span>
                          </div>
                        ) : null}
                        {((record.scrapsItems && record.scrapsItems.length > 0) || (record.scrapsValue ?? 0) > 0) && (
                          <div className="flex items-center gap-1" title={record.isScrapsBoss ? '散件估价（已计入统计）' : '散件估价（仅展示，未计入）'}>
                            <Boxes className="w-3.5 h-3.5 text-muted flex-shrink-0" />
                            <span className="text-sm font-semibold text-main"><MoneyBar amount={getRecordScrapsValue(record)} iconSize={14} /></span>
                            {record.isScrapsBoss && (
                              <span className="text-[11px] text-ds-success-strong dark:text-ds-success-strong">*</span>
                            )}
                          </div>
                        )}
                        {getRecordScrapsExpense(record) > 0 && (
                          <div
                            className="flex items-center gap-1"
                            title="白名单材料的实际购买花费合计；装备/小铁等其他购买不属于散件支出"
                          >
                            <Boxes className="w-3.5 h-3.5 text-muted flex-shrink-0" />
                            <span className="text-xs text-muted">散件支出</span>
                            <span className="text-sm font-semibold text-main"><MoneyBar amount={getRecordScrapsExpense(record)} iconSize={14} /></span>
                          </div>
                        )}
                      </div>

                      <div className="flex flex-col gap-2">
                        {(record.hasXuanjing || record.hasMaJu || record.hasPet || record.hasPendant || record.hasMount || record.hasAppearance || record.hasTitle || record.hasSecretBook) && (
                          <div className="flex items-center gap-2 flex-wrap">
                            {record.hasXuanjing && (
                              <span className="px-2 py-0.5 bg-ds-warning-soft text-ds-warning-strong text-xs rounded font-medium flex items-center gap-1">
                                <Sparkles className="w-3 h-3" />玄晶
                              </span>
                            )}
                            {record.hasMaJu && (
                              <span className="px-2 py-0.5 bg-ds-neutral-soft text-ds-fg-soft text-xs rounded font-medium flex items-center gap-1">
                                <Anchor className="w-3 h-3" />马具
                              </span>
                            )}
                            {record.hasPet && (
                              <span className="px-2 py-0.5 bg-ds-neutral-soft text-ds-fg-soft text-xs rounded font-medium flex items-center gap-1">
                                <Ghost className="w-3 h-3" />宠物
                              </span>
                            )}
                            {record.hasPendant && (
                              <span className="px-2 py-0.5 bg-ds-neutral-soft text-ds-fg-soft text-xs rounded font-medium flex items-center gap-1">
                                <Package className="w-3 h-3" />挂件
                              </span>
                            )}
                            {record.hasMount && (
                              <span className="px-2 py-0.5 bg-ds-neutral-soft text-ds-fg-soft text-xs rounded font-medium flex items-center gap-1">
                                <Flag className="w-3 h-3" />坐骑
                              </span>
                            )}
                            {record.hasAppearance && (
                              <span className="px-2 py-0.5 bg-ds-neutral-soft text-ds-fg-soft text-xs rounded font-medium flex items-center gap-1">
                                <Shirt className="w-3 h-3" />外观
                              </span>
                            )}
                            {record.hasTitle && (
                              <span className="px-2 py-0.5 bg-ds-neutral-soft text-ds-fg-soft text-xs rounded font-medium flex items-center gap-1">
                                <Crown className="w-3 h-3" />称号
                              </span>
                            )}
                            {record.hasSecretBook && (
                              <span className="px-2 py-0.5 bg-ds-neutral-soft text-ds-fg-soft text-xs rounded font-medium flex items-center gap-1">
                                <BookOpen className="w-3 h-3" />秘籍
                              </span>
                            )}
                          </div>
                        )}

                        {record.notes && (
                          <div className="flex items-start gap-1.5 text-xs text-muted bg-base/50 p-2 rounded-lg">
                            <Info className="w-3.5 h-3.5 flex-shrink-0 mt-0.5 text-muted/70" />
                            <p className="flex-1 break-words leading-relaxed">{record.notes}</p>
                          </div>
                        )}
                      </div>
                    </div>

                    <div className="flex flex-row items-center gap-1.5 flex-shrink-0">
                      {/* pending 记录的确认/拒绝按钮 */}
                      {isPending && (
                        <>
                          <button
                            onClick={() => handleConfirmRecord(record)}
                            disabled={pendingActionId === record.id}
                            className="p-1.5 rounded-lg text-ds-success-strong hover:text-ds-success-strong hover:bg-ds-success-soft dark:hover:bg-ds-success-soft/20 active:scale-95 transition-all duration-200 disabled:opacity-50 disabled:cursor-not-allowed"
                            title="确认记录"
                            aria-label="确认记录"
                          >
                            {pendingActionId === record.id ? (
                              <Loader2 className="w-4 h-4 animate-spin" />
                            ) : (
                              <Check className="w-4 h-4" />
                            )}
                          </button>
                          <button
                            onClick={() => handleRejectRecord(record)}
                            disabled={pendingActionId === record.id}
                            className="p-1.5 rounded-lg text-muted hover:text-red-500 hover:bg-red-50 dark:hover:bg-red-900/20 active:scale-95 transition-all duration-200 disabled:opacity-50 disabled:cursor-not-allowed"
                            title="拒绝记录（不参与 CD 计算）"
                            aria-label="拒绝记录"
                          >
                            <X className="w-4 h-4" />
                          </button>
                        </>
                      )}

                      {/* rejected 记录的接受按钮 */}
                      {isRejected && (
                        <button
                          onClick={() => handleConfirmRecord(record)}
                          disabled={pendingActionId === record.id}
                          className="p-1.5 rounded-lg text-ds-success-strong hover:text-ds-success-strong hover:bg-ds-success-soft dark:hover:bg-ds-success-soft/20 active:scale-95 transition-all duration-200 disabled:opacity-50 disabled:cursor-not-allowed"
                          title="接受此记录（恢复参与 CD 计算）"
                          aria-label="接受记录"
                        >
                          {pendingActionId === record.id ? (
                            <Loader2 className="w-4 h-4 animate-spin" />
                          ) : (
                            <Check className="w-4 h-4" />
                          )}
                        </button>
                      )}

                      {/* 非.pending 记录的编辑/删除按钮 */}
                      {!isPending && setRecords && (
                        <>
                          <button
                            onClick={() => onEditRecord?.(record)}
                            className="p-1.5 rounded-lg text-muted hover:text-primary hover:bg-base active:scale-95 transition-all duration-200"
                            title="修改记录"
                          >
                            <Pencil className="w-4 h-4" />
                          </button>
                          <button
                            onClick={() => handleDeleteClick(record)}
                            disabled={deletingRecordId === record.id}
                            className={`p-1.5 rounded-lg transition-all duration-200 ${canDeleteRecord(record)
                              ? 'text-muted hover:text-red-500 hover:bg-red-50 dark:hover:bg-red-900/20 active:scale-95'
                              : 'text-muted/50 cursor-not-allowed'
                              }`}
                            title={canDeleteRecord(record) ? '删除记录' : '无权限'}
                            aria-label={canDeleteRecord(record) ? '删除记录' : '无权限'}
                          >
                            {deletingRecordId === record.id ? (
                              <Loader2 className="w-4 h-4 animate-spin" />
                            ) : (
                              <Trash2 className="w-4 h-4" />
                            )}
                          </button>
                        </>
                      )}
                    </div>
                  </div>
                </div>
                );
              })}
            </div>
          )}
        </div>

        <div className="bg-base px-5 py-3 border-t border-base flex-shrink-0">
          <button
            onClick={handleClose}
            disabled={!!deletingRecordId}
            className="w-full py-2.5 border border-base text-main rounded-xl font-medium hover:bg-surface active:bg-base transition-all duration-200 flex items-center justify-center gap-2 text-sm disabled:opacity-50 disabled:cursor-not-allowed"
          >
            <X className="w-4 h-4" />
            关闭
          </button>
        </div>
      </div>

      {showConfirmDialog && recordToDelete && (
        <div className="fixed inset-0 bg-ds-scrim flex items-center justify-center z-[110] animate-in fade-in duration-200">
          <div className="bg-surface p-6 border border-base rounded-2xl shadow-ds-modal max-w-sm w-full mx-4 animate-in">
            <div className="flex items-center gap-3 mb-4">
              <div className="w-12 h-12 bg-red-100 dark:bg-red-900/20 rounded-full flex items-center justify-center flex-shrink-0">
                <AlertCircle className="w-6 h-6 text-red-600 dark:text-red-400" />
              </div>
              <div className="flex-1 min-w-0">
                <h3 className="text-lg font-semibold text-main">确认删除</h3>
                <p className="text-sm text-muted mt-0.5">此操作不可恢复</p>
              </div>
            </div>
            <p className="text-sm text-muted mb-5">确定要删除此记录吗？</p>
            <div className="flex justify-end gap-3">
              <button
                onClick={handleDeleteCancel}
                className="px-5 py-2.5 border border-base text-main rounded-xl font-medium hover:bg-base transition-all duration-200 text-sm"
              >
                取消
              </button>
              <button
                onClick={handleDeleteConfirm}
                className="px-5 py-2.5 bg-red-600 text-white rounded-xl font-medium hover:bg-red-700 active:bg-red-800 transition-all duration-200 flex items-center gap-2 text-sm"
              >
                <Trash2 className="w-4 h-4" />
                删除
              </button>
            </div>
          </div>
        </div>
      )}

      {showSuccess && (
        <div className="fixed bottom-8 left-1/2 -translate-x-1/2 bg-ds-success text-ds-fg-inverse px-6 py-3 rounded-xl shadow-ds-stack flex items-center gap-2 text-sm font-medium animate-in">
          <CheckCircle className="w-5 h-5" />
          记录已删除
        </div>
      )}

      {showError && (
        <div className="fixed bottom-8 left-1/2 -translate-x-1/2 bg-red-600 text-white px-6 py-3 rounded-xl shadow-ds-stack flex items-center gap-2 text-sm font-medium animate-in">
          <AlertCircle className="w-5 h-5" />
          {errorMessage}
        </div>
      )}

      {/* CD 冲突确认弹窗 */}
      {cdConflictRecord && (
        <div
          className="fixed inset-0 bg-ds-scrim backdrop-blur-sm flex items-center justify-center z-[120] p-4"
          onClick={() => setCdConflictRecord(null)}
        >
          <div
            className="bg-surface border border-base rounded-2xl shadow-ds-modal w-full max-w-sm p-6 animate-in"
            onClick={e => e.stopPropagation()}
          >
            <div className="flex items-center gap-3 mb-4">
              <div className="w-10 h-10 rounded-full bg-ds-warning-soft dark:bg-ds-warning-soft/30 flex items-center justify-center flex-shrink-0">
                <AlertTriangle className="w-5 h-5 text-ds-warning dark:text-ds-warning" />
              </div>
              <h3 className="text-lg font-bold text-main">CD 冲突提醒</h3>
            </div>
            <p className="text-sm text-muted mb-2 leading-relaxed">
              角色 <span className="font-medium text-main">{role.name}</span> 在当前 CD 周期内已存在
              <span className="font-medium text-main">「{cdConflictRecord.raidName}」</span> 的手动记录。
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
                <Check className="w-3.5 h-3.5" />
                继续确认
              </button>
            </div>
          </div>
        </div>
      )}
    </div>,
    document.body
  );
};
