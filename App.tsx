import React, { useState, useEffect, useRef, useCallback, Suspense, lazy } from 'react';
import { LayoutDashboard, Users, Download, Shield, Settings, AlertTriangle, RefreshCw } from 'lucide-react';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { useAppConfig } from './contexts/AppConfigContext';
import { Dashboard } from './components/Dashboard';
import { IncomeDetail } from './components/IncomeDetail';
import { AccountManager } from './components/AccountManager';
import { RaidManager } from './components/RaidManager';
import { SetupGuide } from './components/SetupGuide';
import { RoleDetail } from './components/role-detail/RoleDetail';

import { CrystalDetail } from './components/CrystalDetail';
import { TrialFlipDetail } from './components/TrialFlipDetail';
import { UpdateDialog } from './components/UpdateDialog';


import { ToastContainer } from './components/ToastContainer';
import { LoadingSpinner } from './components/LoadingSpinner';
import { AddRecordModal } from './components/AddRecordModal';
import { AddBaizhanRecordModal } from './components/AddBaizhanRecordModal';
import { WindowControls } from './components/WindowControls';
import { CloseConfirmDialog } from './components/CloseConfirmDialog';
import { useDropScanner } from './hooks/useDropScanner';
import {
  Account,
  RaidRecord,
  Raid,
  Config,
  TrialPlaceRecord,
  BaizhanRecord,
  InstanceType,
  RoleInstanceVisibility,
  UpdateCheckResult,
  UpdateProgressPayload,
  UpdateRuntimeInfo,
  UpdateStatus,
  CloseBehavior
} from './types';
import {
  DEFAULT_CONFIG
} from './utils/configUtils';
import { injectDefaultBossesForRaids } from './data/raidBosses';
import { sortAccounts, preserveRoleOrder } from './utils/accountUtils';
import { focusPageSearchInput, isPageFindShortcut } from './utils/pageSearchUtils';
import { db } from './services/db';
import { appConfigService } from './services/appConfig';
import { isTauriRuntime, invokeCommand } from './services/invoke';
import { analyzeRoles } from './services/gameDirectoryScanner';
import { checkLocalStorageData, migrateLocalStorageData } from './services/migration';
import { updaterService } from './services/updater';
import { getNextWeeklyRaidRefreshDelay, getWeeklyRaidDungeons, isWeeklyRaidDateCurrent } from './services/weeklyRaidApi';
import type { WeeklyRaidFailure } from './services/weeklyRaidApi';
import { isSameRaidList, readWeeklyRaidCache, saveWeeklyRaidCache } from './services/weeklyRaidCache';
import { hydrateJx3boxCache } from './services/jx3boxCache';
import { warn } from '@tauri-apps/plugin-log';
import { toast } from './utils/toastManager';
import { getTrialBossFlipAdvice, getTrialBossSequenceKey } from './utils/trialFlipStats';
import { formatTrialFlipAdviceText } from './utils/trialFlipAdvice';
import { isConfirmedTrialRecord } from './utils/trialRecordUtils';
import { trialRecordNeedsReview } from './utils/trialReviewState';

const ConfigManagerModal = lazy(async () => import('./components/ConfigManagerModal').then(module => ({ default: module.ConfigManagerModal })));

// PWA beforeinstallprompt 事件类型（仅在非 Tauri 环境的浏览器中触发）
interface BeforeInstallPromptEvent extends Event {
  prompt: () => Promise<void>;
  userChoice: Promise<{ outcome: 'accepted' | 'dismissed' }>;
}

function App() {
  const [dashboardStatsPeriod, setDashboardStatsPeriod] = useState<'week' | 'season' | 'all'>('week');
  const [activeTab, setActiveTab] = useState<'dashboard' | 'accounts' | 'raidManager'>('dashboard');
  const [isConfigModalOpen, setIsConfigModalOpen] = useState(false);
    const [showIncomeDetail, setShowIncomeDetail] = useState(false);
  const [showCrystalDetail, setShowCrystalDetail] = useState(false);
  const [showTrialFlipDetail, setShowTrialFlipDetail] = useState(false);

  const [deferredPrompt, setDeferredPrompt] = useState<BeforeInstallPromptEvent | null>(null);
  const [isInitialized, setIsInitialized] = useState(false);
  const initStartedRef = useRef(false);
  const updaterInitializedRef = useRef(false);
  const equipRefreshStartedRef = useRef(false);

  // 关闭按钮行为：是否正在展示关闭确认弹窗、是否正在提交选择
  const [isCloseConfirmOpen, setIsCloseConfirmOpen] = useState(false);
  const [isCloseConfirmSubmitting, setIsCloseConfirmSubmitting] = useState(false);

  // 应用配置（引导流程与活跃检测依赖）
  const { appConfig, isLoading: appConfigLoading, configLoadError, reloadConfig, setCloseBehavior } = useAppConfig();

  // 启动自检把数据库从快照恢复时提示一次：提示后清除标记，避免每次启动重复打扰
  const dbRecoveryNoticeShownRef = useRef(false);
  useEffect(() => {
    const notice = appConfig?.dbRecoveryNotice;
    if (!notice || dbRecoveryNoticeShownRef.current) return;
    dbRecoveryNoticeShownRef.current = true;
    toast.warning(notice, 10000);
    void appConfigService.clearDbRecoveryNotice().catch(error => {
      console.error('清除数据库恢复提示失败:', error);
    });
  }, [appConfig?.dbRecoveryNotice]);

  // 用于跟踪是否是初始加载，避免首次加载数据时触发保存
  const initialSaveSkipped = useRef({
    accounts: true,
    records: true,
    raids: true,
    config: true,
  });

  

  const [accounts, setAccounts] = useState<Account[]>([]);
  const [records, setRecords] = useState<RaidRecord[]>([]);
  const [pendingRecords, setPendingRecords] = useState<RaidRecord[]>([]);
  const [trialRecords, setTrialRecords] = useState<TrialPlaceRecord[]>([]);
  const [baizhanRecords, setBaizhanRecords] = useState<BaizhanRecord[]>([]);
  const [raids, setRaids] = useState<Raid[]>([]);
  const [weeklyRaidNames, setWeeklyRaidNames] = useState<string[]>([]);
  const [weeklyRaidStatus, setWeeklyRaidStatus] = useState<'loading' | 'success' | 'error'>('loading');
  // 失败原因（面向排查的中文描述）：同时写应用日志与提示条，避免只看到一句笼统的失败
  const [weeklyRaidErrorDetail, setWeeklyRaidErrorDetail] = useState<string | null>(null);
  const weeklyRaidStatusRef = useRef<'loading' | 'success' | 'error'>('loading');
  const weeklyRaidNamesRef = useRef<string[]>([]);
  const reloadWeeklyRaidsRef = useRef<(() => void) | null>(null);
  /** 手动重新获取本周团队秘境（接口偶发失败后不必重启应用） */
  const reloadWeeklyRaids = useCallback(() => {
    reloadWeeklyRaidsRef.current?.();
  }, []);
  // 装备数据：与账号/记录等一起在启动时并行加载，避免子组件单独异步加载导致数字先显示 0 再跳变
  const [equipments, setEquipments] = useState<any[]>([]);
  const [config, setConfig] = useState<Config>(DEFAULT_CONFIG);
  const [editingRecord, setEditingRecord] = useState<RaidRecord | null>(null);
  const [editingBaizhanRecord, setEditingBaizhanRecord] = useState<BaizhanRecord | null>(null);
  const [selectedRoleDetail, setSelectedRoleDetail] = useState<{ roleId: string; accountId: string } | null>(null);
  const [instanceTypes, setInstanceTypes] = useState<InstanceType[]>([]);
  const [updateRuntimeInfo, setUpdateRuntimeInfo] = useState<UpdateRuntimeInfo | null>(null);
  const [updateCheckResult, setUpdateCheckResult] = useState<UpdateCheckResult | null>(null);
  const [updateStatus, setUpdateStatus] = useState<UpdateStatus>('idle');
  const [showUpdateDialog, setShowUpdateDialog] = useState(false);
  const [updateProgress, setUpdateProgress] = useState<UpdateProgressPayload | null>(null);

  // 周常只在本次运行中展示，不写入固定收藏。
  // 接口偶发失败时按 2s / 6s 退避重试，仍失败则保留提示并允许手动「重新获取」或切回窗口时重试，
  // 避免一次网络抖动就让 CD 概览整周缺少本周团队秘境。
  useEffect(() => {
    let disposed = false;
    let sequence = 0;
    let refreshTimer: ReturnType<typeof setTimeout>;
    let lastRetryAt = 0;

    const setStatus = (next: 'loading' | 'success' | 'error') => {
      weeklyRaidStatusRef.current = next;
      setWeeklyRaidStatus(next);
    };

    // 名单与当前一致就不触发重渲染，避免后台刷新把整块 CD 概览重算一遍
    const applyNames = (names: string[]) => {
      if (isSameRaidList(weeklyRaidNamesRef.current, names)) return;
      weeklyRaidNamesRef.current = names;
      setWeeklyRaidNames(names);
    };

    // 只有「再试一次可能变好」的失败才重试：4xx（限流除外）与结构异常直接等下次时机
    const shouldRetry = (failure: WeeklyRaidFailure): boolean => {
      if (failure.reason === 'network' || failure.reason === 'api') return true;
      if (failure.reason === 'http') return !failure.status || failure.status >= 500 || failure.status === 429;
      return false;
    };

    const loadWeeklyRaids = async () => {
      const request = ++sequence;
      // 先用本周缓存占位：换周（周一 07:00）后缓存自动失效，同一周内即便接口不可用也能照常显示
      const cachedRaids = await readWeeklyRaidCache();
      if (disposed || request !== sequence) return;
      if (cachedRaids) {
        applyNames(cachedRaids);
        setStatus('success');
      } else {
        applyNames([]);
        setStatus('loading');
      }
      setWeeklyRaidErrorDetail(null);

      const retryDelays = [2000, 6000];
      let lastFailure: WeeklyRaidFailure | null = null;
      for (let attempt = 0; attempt <= retryDelays.length; attempt += 1) {
        if (attempt > 0) {
          await new Promise(resolve => setTimeout(resolve, retryDelays[attempt - 1]));
          if (disposed || request !== sequence) return;
        }
        const outcome = await getWeeklyRaidDungeons();
        if (disposed || request !== sequence) return;
        if (outcome.ok) {
          if (!isWeeklyRaidDateCurrent(outcome.result.date, new Date())) {
            // 接口数据还停在上周：短时间内重试没意义，等定时刷新或用户手动重试
            lastFailure = { reason: 'stale', message: `接口日期 ${outcome.result.date} 不属于本周` };
            break;
          }
          applyNames(outcome.result.raids);
          setStatus('success');
          setWeeklyRaidErrorDetail(null);
          // 同一周内名单没变就不重写缓存；换周时缓存读取为空，即使名单相同也会写入新周标识
          if (!cachedRaids || !isSameRaidList(cachedRaids, outcome.result.raids)) {
            void saveWeeklyRaidCache(outcome.result.date, outcome.result.raids);
          }
          return;
        }
        lastFailure = outcome.failure;
        if (!shouldRetry(outcome.failure)) break;
      }
      if (disposed || request !== sequence) return;
      if (lastFailure) {
        const text = `获取本周团队秘境失败：${lastFailure.message}`;
        console.warn(text);
        if (isTauriRuntime()) {
          void warn(text).catch(() => undefined);
        }
      }
      if (cachedRaids) {
        // 已有本周缓存时不打扰用户，继续用缓存名单，只留日志
        return;
      }
      applyNames([]);
      if (lastFailure) setWeeklyRaidErrorDetail(lastFailure.message);
      setStatus('error');
    };

    const scheduleRefresh = () => {
      refreshTimer = setTimeout(() => {
        void loadWeeklyRaids();
        scheduleRefresh();
      }, getNextWeeklyRaidRefreshDelay());
    };

    // 切回窗口时若还停留在失败状态，再补一次（60s 内不重复请求，避免反复切窗口刷接口）
    const retryOnRefocus = () => {
      if (weeklyRaidStatusRef.current !== 'error') return;
      if (Date.now() - lastRetryAt < 60_000) return;
      lastRetryAt = Date.now();
      void loadWeeklyRaids();
    };
    const handleVisibilityChange = () => {
      if (document.visibilityState === 'visible') retryOnRefocus();
    };

    reloadWeeklyRaidsRef.current = () => {
      lastRetryAt = Date.now();
      void loadWeeklyRaids();
    };

    void loadWeeklyRaids();
    scheduleRefresh();
    window.addEventListener('focus', retryOnRefocus);
    document.addEventListener('visibilitychange', handleVisibilityChange);
    return () => {
      disposed = true;
      reloadWeeklyRaidsRef.current = null;
      clearTimeout(refreshTimer);
      window.removeEventListener('focus', retryOnRefocus);
      document.removeEventListener('visibilitychange', handleVisibilityChange);
    };
  }, []);

  // 重新从数据库加载记录
  const reloadRecords = useCallback(async () => {
    try {
      const [loadedRecords, loadedPending] = await Promise.all([
        db.getRecords(),
        db.getPendingRecords(),
      ]);
      console.log(`重新加载记录: ${loadedRecords.length} 条，待确认: ${loadedPending.length} 条`);
      setRecords(loadedRecords);
      setPendingRecords(loadedPending);
    } catch (error) {
      console.error('重新加载记录失败:', error);
      toast.error('重新加载副本记录失败');
    }
  }, []);

  // 配置的唯一写入口：子组件不再直连 db.saveConfig，
  // 统一走这里改 state，再由下面的自动保存 effect 落库，避免双写互相覆盖。
  const updateConfig = useCallback((updater: (prev: Config) => Config) => {
    setConfig(prev => updater(prev));
  }, []);

  // 重新从数据库加载账号（含可见性与排序），用于装分刷新后刷新 UI
  const reloadAccounts = useCallback(async () => {
    try {
      const [loadedAccounts, loadedRoleVisibility] = await Promise.all([
        db.getAccounts(),
        db.getAllRoleVisibility(),
      ]);
      if (loadedAccounts.length > 0) {
        const accountsWithVisibility = loadedAccounts.map(acc => ({
          ...acc,
          roles: acc.roles.map((role: any) => ({
            ...role,
            visibility: buildVisibilityMap(role.id, loadedRoleVisibility, instanceTypes)
          }))
        }));
        // 装分刷新后保持角色原有顺序，避免按新装分重新排序导致顺序错乱
        // 账号顺序仍由 sortAccounts 维持，角色顺序按旧 accounts 的 role.id 顺序归并
        setAccounts(prev => {
          const sortedAccounts = sortAccounts(accountsWithVisibility);
          return sortedAccounts.map(newAcc => {
            const oldAcc = prev.find(a => a.id === newAcc.id);
            if (!oldAcc) return newAcc;
            return {
              ...newAcc,
              roles: preserveRoleOrder(oldAcc.roles || [], newAcc.roles || [])
            };
          });
        });
      } else {
        // 读到空列表时不覆盖现有状态：
        // db.getAccounts() 在 IPC 失败时返回 []，无法与「真的没有账号」区分。
        // 直接 setAccounts([]) 会让用户看到账号全没了，且后续自动保存会把这
        // 个空状态当成真相（现在后端已有 allow_delete 护栏兜底，但界面仍会误导）。
        console.warn('[reloadAccounts] 读到空账号列表，保留当前状态不做覆盖');
      }
    } catch (error) {
      console.error('重新加载账号失败:', error);
    }
  }, [instanceTypes]);

  // 重新从数据库加载试炼记录
  const trialReloadSequence = useRef(0);
  const reloadTrialRecords = useCallback(async () => {
    const sequence = ++trialReloadSequence.current;
    try {
      const loadedTrialRecords = await db.getTrialRecords();
      if (sequence !== trialReloadSequence.current) return;
      console.log(`重新加载试炼记录: ${loadedTrialRecords.length} 条`);
      setTrialRecords(loadedTrialRecords);
    } catch (error) {
      console.error('重新加载试炼记录失败:', error);
      toast.error('重新加载试炼记录失败');
    }
  }, []);

  // 自动扫描写入新的通关记录后，如果三个 Boss 都已识别且这一轮还需要翻牌，
  // 在应用内提示一次建议先翻的牌位。历史记录在首次加载时只登记、不提醒。
  const seenTrialRecordIdsRef = useRef<Set<string> | null>(null);
  useEffect(() => {
    if (!isInitialized) return;
    const currentRecords = trialRecords;
    if (seenTrialRecordIdsRef.current === null) {
      seenTrialRecordIdsRef.current = new Set(currentRecords.map(record => record.id));
      return;
    }

    const seenIds = seenTrialRecordIdsRef.current;
    const newRecords = currentRecords.filter(record => !seenIds.has(record.id));
    newRecords.forEach(record => seenIds.add(record.id));

    newRecords.forEach(record => {
      if (!isConfirmedTrialRecord(record)) return;
      if (!getTrialBossSequenceKey(record.bosses)) return;
      if (!trialRecordNeedsReview(record)) return;
      const roleRecords = currentRecords.filter(item => item.roleId === record.roleId);
      const advice = getTrialBossFlipAdvice(roleRecords, record.bosses, [record.id]);
      if (!advice) return;
      const bossNames = record.bosses.map(boss => boss.trim()).join('、');
      toast.info(
        `${record.roleName} 新一轮试炼已识别（${bossNames}）：${formatTrialFlipAdviceText(advice)}`,
        advice.recommendedPosition ? 15000 : 8000,
      );
    });
  }, [isInitialized, trialRecords]);

  const {
    trialInProgressList,
    mingyiProgressCandidates,
    mingyiProgressCoverage,
    refreshMingyiProgress,
  } = useDropScanner({
    autoScanEnabled: appConfig?.autoScanEnabled ?? false,
    onRecordsUpdated: (instanceCount) => {
      if (instanceCount > 0) void reloadRecords();
      void reloadTrialRecords();
    },
  });

  // 截图补录翻牌位或某张牌的装备后，刷新详情与统计。
  // 浏览器预览没有 Tauri 事件总线，跳过注册以保持 mock 可用。
  useEffect(() => {
    if (!isTauriRuntime()) return;

    let disposed = false;
    let unlisten: (() => void) | undefined;

    void listen('trial-flip-updated', () => {
      if (!disposed) {
        void reloadTrialRecords();
      }
    }).then(listener => {
      if (disposed) {
        void listener();
      } else {
        unlisten = listener;
      }
    }).catch(error => {
      console.warn('注册试炼翻牌更新监听失败:', error);
    });

    return () => {
      disposed = true;
      void unlisten?.();
    };
  }, [reloadTrialRecords]);

  // 关闭按钮行为：默认 ask（每次询问），用户可在设置中固定为最小化到托盘或直接退出。
  // 用 ref 保存最新值，避免事件回调因闭包捕获旧配置而给出过期行为。
  const closeBehaviorRef = useRef<CloseBehavior>('ask');
  useEffect(() => {
    closeBehaviorRef.current = appConfig?.closeBehavior ?? 'ask';
  }, [appConfig?.closeBehavior]);

  // 拦截窗口关闭请求：由前端决定隐藏到托盘、弹窗询问还是真正退出。
  // 浏览器预览没有 Tauri 窗口事件，跳过注册以保持 mock 可用。
  useEffect(() => {
    if (!isTauriRuntime()) return;

    let disposed = false;
    let unlisten: (() => void) | undefined;

    void getCurrentWindow().onCloseRequested(async event => {
      if (disposed) return;
      const behavior = closeBehaviorRef.current;

      // 先拦截系统默认关闭，再按用户配置决定后续动作
      event.preventDefault();

      if (behavior === 'exit') {
        await invokeCommand('quit_app');
        return;
      }

      if (behavior === 'minimize') {
        await invokeCommand('hide_main_window');
        return;
      }

      setIsCloseConfirmOpen(true);
    }).then(listener => {
      if (disposed) {
        void listener();
      } else {
        unlisten = listener;
      }
    }).catch(error => {
      console.warn('注册窗口关闭监听失败:', error);
    });

    return () => {
      disposed = true;
      void unlisten?.();
    };
  }, []);

  // 关闭确认弹窗的确认动作：按选择隐藏到托盘或退出，按需记住选择
  const handleCloseConfirm = useCallback(async (behavior: 'minimize' | 'exit', remember: boolean) => {
    setIsCloseConfirmSubmitting(true);
    try {
      if (remember) {
        await setCloseBehavior(behavior);
      }
      setIsCloseConfirmOpen(false);
      if (behavior === 'minimize') {
        await invokeCommand('hide_main_window');
      } else {
        await invokeCommand('quit_app');
      }
    } catch (error) {
      console.error('处理关闭操作失败:', error);
      toast.error('处理关闭操作失败，请重试');
    } finally {
      setIsCloseConfirmSubmitting(false);
    }
  }, [setCloseBehavior]);

  // 重新从数据库加载百战记录
  const reloadBaizhanRecords = useCallback(async () => {
    try {
      const loadedBaizhanRecords = await db.getBaizhanRecords();
      console.log(`重新加载百战记录: ${loadedBaizhanRecords.length} 条`);
      setBaizhanRecords(loadedBaizhanRecords);
    } catch (error) {
      console.error('重新加载百战记录失败:', error);
      toast.error('重新加载百战记录失败');
    }
  }, []);

  const applyUpdateCheckResult = useCallback((result: UpdateCheckResult, silent = false) => {
    setUpdateCheckResult(result);
    setUpdateProgress(null);

    if (!result.updaterConfigured) {
      setShowUpdateDialog(false);
      setUpdateStatus('idle');
      if (!silent) {
        toast.warning('当前构建未启用自动更新');
      }
      return;
    }

    if (!result.available) {
      setShowUpdateDialog(false);
      setUpdateStatus('upToDate');
      if (!silent) {
        toast.success('当前已是最新版本');
      }
      return;
    }

    setUpdateStatus(result.isPortable ? 'portableManualOnly' : 'available');
    setShowUpdateDialog(true);
  }, []);

  const handleCheckForUpdates = useCallback(async (silent = false) => {
    try {
      const runtimeInfo = await updaterService.getRuntimeInfo();
      setUpdateRuntimeInfo(runtimeInfo);

      if (!runtimeInfo.updaterConfigured) {
        setUpdateStatus('idle');
        if (!silent) {
          toast.warning('当前构建未启用自动更新');
        }
        return;
      }

      setUpdateStatus('checking');
      const result = await updaterService.check();
      applyUpdateCheckResult(result, silent);
    } catch (error) {
      console.error('检查更新失败:', error);
      setUpdateStatus('error');
      if (!silent) {
        toast.error('检查更新失败，请稍后重试');
      }
    }
  }, [applyUpdateCheckResult]);

  const handleStartUpdate = useCallback(async () => {
    if (!updateCheckResult) {
      return;
    }

    if (updateCheckResult.isPortable) {
      await updaterService.openReleasePage(updateCheckResult.releaseUrl);
      toast.info('已打开 Gitee 发行版下载页');
      setShowUpdateDialog(false);
      return;
    }

    try {
      setUpdateStatus('downloading');
      setUpdateProgress(null);
      await updaterService.downloadAndInstall(payload => {
        setUpdateProgress(payload);
        if (payload.event === 'finished') {
          setUpdateStatus('installing');
        }
      });
    } catch (error) {
      console.error('下载安装更新失败:', error);
      setUpdateStatus('error');
      toast.error(error instanceof Error ? error.message : '下载安装更新失败');
    }
  }, [updateCheckResult]);

  useEffect(() => {
    if (initStartedRef.current) {
      return;
    }
    initStartedRef.current = true;

    const initApp = async () => {
      try {
        console.log('正在初始化数据库...');
        await db.init();
        console.log('数据库初始化完成');

        // 预热 jx3box 元数据缓存（装备图标、附魔名称与图标）。
        // 缓存读取是纯本地 SQLite 查询，不阻塞首屏；预热后角色详情首次展开时
        // 附魔名称与图标可直接命中，不会再出现先空白、后补齐的跳变。
        void hydrateJx3boxCache();

        // 获取版本信息（用于调试）
        const versionInfo = await db.getVersionInfo();
        if (versionInfo) {
          console.log(`数据库版本: V${versionInfo.schemaVersion}, 最新版本: V${versionInfo.currentVersion}`);
          console.log(`localStorage 迁移状态: ${versionInfo.localStorageMigrated ? '已完成' : '未完成'}`);

          // 数据库版本高于应用版本 = 用户装回了旧版客户端。
          // 后端此时只记录一条 warn 日志，用户看不到任何提示，但实际后果是：
          // 旧版界面不渲染 trial_draws 明细（新版本编辑的牌面不可见），
          // 旧版删除记录不写 tombstone（新版本自动扫描会把记录复活）。
          // 因此必须在这里显式告知用户，而不是让它静默发生。
          if (versionInfo.schemaVersion > versionInfo.currentVersion) {
            console.warn(
              `数据库版本 V${versionInfo.schemaVersion} 高于应用版本 V${versionInfo.currentVersion}，可能已降级`
            );
            toast.warning(
              `数据库版本（V${versionInfo.schemaVersion}）高于当前应用版本（V${versionInfo.currentVersion}）。` +
                '你可能安装了更旧版本的客户端：新版本中编辑的试炼翻牌明细将无法显示，' +
                '在此版本中删除的试炼记录也可能被自动扫描重新识别。建议升级到最新版本。',
              8000
            );
          }
        }

        // 检查是否需要执行 localStorage 迁移
        const localData = await checkLocalStorageData();
        if (localData.totalItems > 0) {
          console.log(`发现 localStorage 数据，开始迁移...`);
          console.log(`  账号: ${localData.accountsCount}`);
          console.log(`  记录: ${localData.recordsCount}`);
          console.log(`  副本: ${localData.raidsCount}`);

          const result = await migrateLocalStorageData();

          if (result.success) {
            console.log('✓ localStorage 迁移成功！');
            // 输出详细的迁移日志
            if (result.details && result.details.length > 0) {
              result.details.forEach((detail: string) => console.log(`  - ${detail}`));
            }
          } else {
            console.error('✗ localStorage 迁移失败:', result.message);
            toast.error(`旧数据迁移失败: ${result.message}`);
            if (result.details && result.details.length > 0) {
              result.details.forEach((detail: string) => console.error(`  - ${detail}`));
            }
          }
        } else {
          console.log('无需迁移 localStorage，无本地数据');
        }

        console.log('\n正在加载数据库数据...');
        const [loadedAccounts, loadedRecords, loadedPending, loadedRaids, loadedConfig, loadedTrialRecords, loadedBaizhanRecords, loadedInstanceTypes, loadedRoleVisibility, loadedEquipments] = await Promise.all([
          db.getAccounts(),
          db.getRecords(),
          db.getPendingRecords(),
          db.getRaids(),
          db.getConfig(),
          db.getTrialRecords().catch(() => {
            toast.error('加载试炼记录失败');
            return [];
          }),
          db.getBaizhanRecords(),
          db.getInstanceTypes(),
          db.getAllRoleVisibility(),
          db.getEquipments()
        ]);

        // 装备数据：反序列化后统一存储，供 Dashboard / TrialFlipDetail 等子组件直接使用
        setEquipments(loadedEquipments.map(d => typeof d === 'string' ? JSON.parse(d) : d));

        console.log(`加载完成: 账号 ${loadedAccounts.length}, 记录 ${loadedRecords.length}, 待确认 ${loadedPending.length}, 副本 ${loadedRaids.length}, 试炼 ${loadedTrialRecords.length}, 百战 ${loadedBaizhanRecords.length}, 装备 ${loadedEquipments.length}`);

        // 保存副本类型
        setInstanceTypes(loadedInstanceTypes);

        const parsedAccounts = loadedAccounts;
        const parsedRecords = loadedRecords;
        const parsedRaids = loadedRaids;

        if (parsedAccounts.length > 0) {
          // 合并可见性数据到角色
          const accountsWithVisibility = parsedAccounts.map(acc => ({
            ...acc,
            roles: acc.roles.map((role: any) => ({
              ...role,
              visibility: buildVisibilityMap(role.id, loadedRoleVisibility, loadedInstanceTypes)
            }))
          }));
          const sortedAccounts = sortAccounts(accountsWithVisibility);
          setAccounts(sortedAccounts);
          console.log(`设置账号: ${sortedAccounts.length} 个`);
        } else {
          console.log('没有账号数据');
        }

        // 自动为已知副本注入默认 BOSS 配置
        const raidsWithBosses = injectDefaultBossesForRaids(parsedRaids);
        setRaids(raidsWithBosses);

        if (loadedConfig) {
          // 数据库有配置，使用它
          const configData = typeof loadedConfig === 'string' ? JSON.parse(loadedConfig) : loadedConfig;
          setConfig(configData);
          console.log('使用数据库配置');
        }
        // 如果数据库没有配置，保持使用 DEFAULT_CONFIG（不写入数据库）
        // config 迁移已在 migrateLocalStorageData() 中完成

        if (parsedRecords.length > 0) {
          // Filter out any legacy trial records if they exist in standard records
          const raidRecords = parsedRecords.filter((record: RaidRecord) => record.type !== 'trial');
          setRecords(raidRecords);
        }

        // 加载待确认记录（来自 scan_records 表，与 records 分离存储）
        setPendingRecords(loadedPending);

        // Set trial records from the dedicated table source
        if (loadedTrialRecords && loadedTrialRecords.length > 0) {
          setTrialRecords(loadedTrialRecords as TrialPlaceRecord[]);
        }

        // Set baizhan records from the dedicated table source
        if (loadedBaizhanRecords && loadedBaizhanRecords.length > 0) {
          setBaizhanRecords(loadedBaizhanRecords as BaizhanRecord[]);
        }

        setIsInitialized(true);
        console.log('\n✓ 应用初始化完成');
      } catch (error) {
        console.error('初始化失败:', error);
        toast.error('初始化失败，请查看日志');
        setIsInitialized(true);
      }
    };

    initApp();
  }, []);

  useEffect(() => {
    if (!isInitialized || updaterInitializedRef.current) return;

    updaterInitializedRef.current = true;
    handleCheckForUpdates(true).catch(error => {
      console.error('启动时检查更新失败:', error);
    });
  }, [isInitialized, handleCheckForUpdates]);

  // 启动后自动刷新已导入角色装分（可在配置页关闭）；窗口从游戏切回时同样刷新
  const lastEquipRefreshAtRef = useRef(0);
  const runEquipScoreRefresh = useCallback(async () => {
    if (!appConfig?.gameDirectory) return;
    try {
      console.log('[刷新角色数据] 开始刷新已导入角色装分...');
      const result = await analyzeRoles(appConfig.gameDirectory);
      if (result.success) {
        if (result.updatedRoles > 0) {
          console.log(`[刷新角色数据] 已更新 ${result.updatedRoles} 个角色装分，重新加载账号数据`);
          await reloadAccounts();
          toast.success(`已自动刷新 ${result.updatedRoles} 个角色的装分`);
        } else {
          console.log('[刷新角色数据] 没有需要更新的角色装分');
        }
      } else {
        console.warn('[刷新角色数据] 刷新失败:', result.error);
      }
    } catch (error) {
      console.error('[刷新角色数据] 异常:', error);
    }
  }, [appConfig, reloadAccounts]);

  useEffect(() => {
    if (equipRefreshStartedRef.current) return;
    if (!isInitialized) return;
    if (!appConfig?.setupCompleted || !appConfig?.gameDirectory) return;
    if (!appConfig.autoRefreshEquipScore) return;

    equipRefreshStartedRef.current = true;
    lastEquipRefreshAtRef.current = Date.now();
    runEquipScoreRefresh();
  }, [isInitialized, appConfig, runEquipScoreRefresh]);

  // 窗口重新聚焦 / 从托盘恢复时重新执行角色数据同步：角色装分、等级都在登录游戏时更新，
  // 切回软件后应显示最新数值；12 小时节流，避免频繁切窗口反复扫盘
  useEffect(() => {
    if (!isInitialized) return;
    if (!appConfig?.setupCompleted || !appConfig?.gameDirectory) return;
    if (!appConfig.autoRefreshEquipScore) return;

    const EQUIP_REFRESH_MIN_INTERVAL = 12 * 60 * 60 * 1000;
    const tryRefreshOnRefocus = () => {
      if (Date.now() - lastEquipRefreshAtRef.current < EQUIP_REFRESH_MIN_INTERVAL) return;
      lastEquipRefreshAtRef.current = Date.now();
      runEquipScoreRefresh();
    };
    const handleRefocus = () => tryRefreshOnRefocus();
    const handleVisibilityChange = () => {
      if (document.visibilityState === 'visible') handleRefocus();
    };
    window.addEventListener('focus', handleRefocus);
    document.addEventListener('visibilitychange', handleVisibilityChange);
    return () => {
      window.removeEventListener('focus', handleRefocus);
      document.removeEventListener('visibilitychange', handleVisibilityChange);
    };
  }, [isInitialized, appConfig, runEquipScoreRefresh]);

  useEffect(() => {
    if (!isInitialized) return;

    // 跳过初始加载时的保存，避免不必要的数据操作
    if (initialSaveSkipped.current.accounts) {
      initialSaveSkipped.current.accounts = false;
      return;
    }

    const saveData = async () => {
      try {
        await db.saveAccounts(accounts);
      } catch (error) {
        console.error('保存账号失败:', error);
        toast.error('保存账号失败');
      }
    };
    saveData();
  }, [accounts, isInitialized]);

  useEffect(() => {
    if (!isInitialized) return;

    // 跳过初始加载时的保存
    if (initialSaveSkipped.current.records) {
      initialSaveSkipped.current.records = false;
      return;
    }

    const saveData = async () => {
      try {
        // Only save raid records to the legacy 'records' table
        // Trial records are handled individually via db.addTrialRecord / db.deleteTrialRecord
        await db.saveRecords(records);
      } catch (error) {
        console.error('保存副本记录失败:', error);
        toast.error('保存副本记录失败');
      }
    };
    saveData();
  }, [records, isInitialized]); // Removed trialRecords dependency

  useEffect(() => {
    if (!isInitialized) return;

    // 跳过初始加载时的保存
    if (initialSaveSkipped.current.raids) {
      initialSaveSkipped.current.raids = false;
      return;
    }

    const saveData = async () => {
      try {
        await db.saveRaids(raids);
      } catch (error) {
        console.error('保存副本失败:', error);
        toast.error('保存副本失败');
      }
    };
    saveData();
  }, [raids, isInitialized]);

  useEffect(() => {
    if (!isInitialized) return;

    // 跳过初始加载时的保存
    if (initialSaveSkipped.current.config) {
      initialSaveSkipped.current.config = false;
      return;
    }

    const saveData = async () => {
      try {
        await db.saveConfig(config);
      } catch (error) {
        console.error('保存配置失败:', error);
        toast.error('保存配置失败');
      }
    };
    saveData();
  }, [config, isInitialized]);





  useEffect(() => {
    const handleFindShortcut = (event: KeyboardEvent) => {
      if (!isPageFindShortcut(event)) {
        return;
      }

      event.preventDefault(); // 始终阻止默认的浏览器查找，在全应用中都不显示原生框
      focusPageSearchInput(document);
    };

    window.addEventListener('keydown', handleFindShortcut, true);
    return () => {
      window.removeEventListener('keydown', handleFindShortcut, true);
    };
  }, []);

  // 处理标签页切换，添加过渡效果
  const handleTabChange = (tab: typeof activeTab) => {
    setActiveTab(tab);
    setShowIncomeDetail(false);
    setShowCrystalDetail(false);
    setShowTrialFlipDetail(false);
    setSelectedRoleDetail(null);
  };

  // 仅在浏览器环境中添加PWA相关事件监听
  useEffect(() => {
    // 检查是否是Tauri环境
    const isTauri = typeof window !== 'undefined' && window.__TAURI_INTERNALS__ !== undefined;

    if (!isTauri) {
      const handler = (e: Event) => {
        e.preventDefault();
        setDeferredPrompt(e as BeforeInstallPromptEvent);
      };
      window.addEventListener('beforeinstallprompt', handler);
      return () => window.removeEventListener('beforeinstallprompt', handler);
    }
    return undefined;
  }, []);

  const handleInstall = async () => {
    if (!deferredPrompt) return;
    deferredPrompt.prompt();
    const { outcome } = await deferredPrompt.userChoice;
    if (outcome === 'accepted') {
      setDeferredPrompt(null);
    }
  };

  const handleDeleteRecord = async (recordId: string, isBaizhan?: boolean, isTrial?: boolean) => {
    if (isTrial) {
      try {
        await db.deleteTrialRecord(recordId);
        setTrialRecords(prev => prev.filter(r => r.id !== recordId));
      } catch (error) {
        console.error('删除试炼记录失败:', error);
        toast.error('删除试炼记录失败');
      }
    } else if (isBaizhan) {
      try {
        await db.deleteBaizhanRecord(recordId);
        setBaizhanRecords(prev => prev.filter(r => r.id !== recordId));
      } catch (error) {
        console.error('删除百战记录失败:', error);
        toast.error('删除百战记录失败');
      }
    } else {
      try {
        await db.deleteRecord(recordId);
        await reloadRecords();
      } catch (error) {
        console.error('删除副本记录失败:', error);
        toast.error('删除副本记录失败');
      }
    }
  };

  const handleUpdateRecord = async (updatedRecord: Partial<RaidRecord>) => {
    if (!editingRecord) return;

    const mergedRecord = { ...editingRecord, ...updatedRecord } as RaidRecord;

    try {
      await db.addRecord(mergedRecord);
      await reloadRecords();
    } catch (error) {
      console.error('更新副本记录失败:', error);
      toast.error('更新副本记录失败');
    }

    setEditingRecord(null);
  };

  // 关闭确认弹窗需要在所有渲染分支中都可用：
  // 引导页与加载页没有自定义标题栏，但用户仍可能用 Alt+F4 关闭窗口，
  // 事件已被拦截，若此时不渲染弹窗就会变成无法关闭。
  const closeConfirmDialog = (
    <CloseConfirmDialog
      isOpen={isCloseConfirmOpen}
      submitting={isCloseConfirmSubmitting}
      onConfirm={handleCloseConfirm}
      onCancel={() => setIsCloseConfirmOpen(false)}
    />
  );

  // AppConfig 加载中：显示 loading
  if (appConfigLoading) {
    return (
      <div className="min-h-screen bg-base flex items-center justify-center">
        <LoadingSpinner size="lg" text="正在加载应用配置..." />
        {closeConfirmDialog}
      </div>
    );
  }

  // 配置读取失败：不能当成「首次使用」而进入引导页，否则老用户会被要求重新配置，
  // 甚至覆盖原有游戏目录。这里展示可重试的错误提示，并明确说明数据没有丢失。
  if (!appConfig) {
    return (
      <div className="min-h-screen bg-base flex items-center justify-center p-4">
        <div className="w-full max-w-lg bg-surface border border-base rounded-card p-6 space-y-4">
          <div className="flex items-center gap-2 text-ds-warning-strong">
            <AlertTriangle size={18} />
            <h2 className="text-base font-semibold">读取应用配置失败</h2>
          </div>
          <p className="text-sm text-main">
            你的数据没有丢失，通常是数据库文件被占用、磁盘读写异常或上次异常关机导致。请点击下方按钮重试；如果持续失败，请确认数据目录没有被其他程序占用、磁盘空间正常。
          </p>
          {configLoadError && (
            <p className="text-xs text-muted break-all bg-base border border-base rounded-lg px-3 py-2">
              {configLoadError}
            </p>
          )}
          <button
            onClick={() => {
              void reloadConfig();
            }}
            className="px-4 py-2 text-sm bg-primary text-primary-text rounded-lg hover:bg-primary-hover transition-colors flex items-center gap-1"
          >
            <RefreshCw size={14} />
            重新读取配置
          </button>
        </div>
        {closeConfirmDialog}
      </div>
    );
  }

  // 引导未完成：显示 SetupGuide
  // 注意：仅当 setupCompleted=false 或 gameDirectory 为空时显示
  if (!appConfig.setupCompleted || !appConfig.gameDirectory) {
    return (
      <>
        <SetupGuide />
        {closeConfirmDialog}
      </>
    );
  }

  if (!isInitialized) {
    return (
      <div className="min-h-screen bg-base flex items-center justify-center">
        <LoadingSpinner size="lg" text="正在初始化数据库..." />
        {closeConfirmDialog}
      </div>
    );
  }

  return (
    <div className="h-screen flex flex-col bg-base text-main pb-20 md:pb-0 transition-colors duration-200">
      {/* Sidebar / Topbar */}
      {/* added app-region-drag to allow moving the window, but we must exclude buttons */}
      {/* Sidebar / Topbar */}
      {/* added app-region-drag to allow moving the window, but we must exclude buttons */}
      <nav className="bg-surface/80 backdrop-blur-md border-b border-border sticky top-0 z-50 pl-4 md:pl-8 pr-0 h-16 flex items-stretch justify-between app-region-drag select-none transition-colors duration-200">
        <div className="flex items-center gap-3">
          <div className="w-8 h-8 bg-primary rounded-lg flex items-center justify-center text-primary-foreground font-bold text-lg shadow-sm">
            剑
          </div>
          <h1 className="text-xl font-bold tracking-tight text-main">副本管家 <span className="text-xs font-normal text-muted bg-base px-2 py-0.5 rounded-tag border border-border">JX3</span></h1>
        </div>
        <div className="flex items-stretch app-region-no-drag">
          <div className="flex items-center gap-3 pr-3">
            <div className="hidden md:flex gap-1">
              <NavButton active={activeTab === 'dashboard'} onClick={() => handleTabChange('dashboard')} icon={<LayoutDashboard size={18} />} label="概览" />
              <NavButton active={activeTab === 'raidManager'} onClick={() => handleTabChange('raidManager')} icon={<Shield size={18} />} label="副本管理" />
              <NavButton active={activeTab === 'accounts'} onClick={() => handleTabChange('accounts')} icon={<Users size={18} />} label="账号管理" />
            </div>
            <button
              onClick={() => setIsConfigModalOpen(true)}
              className="p-2 rounded-lg text-muted hover:text-main hover:bg-base transition-colors app-region-no-drag"
              title="打开系统配置"
              aria-label="打开系统配置"
            >
              <Settings size={20} />
            </button>
            {deferredPrompt && (
              <button
                onClick={handleInstall}
                className="hidden md:flex items-center gap-2 px-3 py-1.5 bg-primary text-primary-text text-sm rounded-lg hover:bg-primary-hover transition-colors shadow-sm"
                title="安装到 Windows"
              >
                <Download size={16} />
                <span className="font-medium">安装应用</span>
              </button>
            )}
          </div>
          <WindowControls />
        </div>
      </nav>

      {/* Main Content */}
      <main className="flex-1 min-h-0 w-full mx-auto p-4 md:p-8 select-text flex flex-col overflow-hidden">
        <>
            {selectedRoleDetail ? (
              <RoleDetail
                roleId={selectedRoleDetail.roleId}
                accountId={selectedRoleDetail.accountId}
                accounts={accounts}
                records={records}
                baizhanRecords={baizhanRecords}
                trialRecords={trialRecords}
                raids={raids}
                equipments={equipments}
                gameDirectory={appConfig.gameDirectory}
                statsPeriod={dashboardStatsPeriod}
                onStatsPeriodChange={setDashboardStatsPeriod}
                onBack={() => setSelectedRoleDetail(null)}
                onEditRecord={setEditingRecord}
                onEditBaizhanRecord={setEditingBaizhanRecord}
                onDeleteRecord={handleDeleteRecord}
                onRefreshRecords={reloadRecords}
                onOpenConfig={() => setIsConfigModalOpen(true)}
                onGoRaidManager={() => {
                  setSelectedRoleDetail(null);
                  setActiveTab('raidManager');
                }}
              />
            ) : (
            <>
            {activeTab === 'dashboard' && (
              showIncomeDetail ? (
                <IncomeDetail
                  records={records}
                  baizhanRecords={baizhanRecords}
                  accounts={accounts}
                  initialPeriod={dashboardStatsPeriod}
                  onPeriodChange={setDashboardStatsPeriod}
                  onBack={() => setShowIncomeDetail(false)}
                  onDeleteRecord={handleDeleteRecord}
                  onEditRecord={setEditingRecord}
                  onEditBaizhanRecord={setEditingBaizhanRecord}
                />
              ) : showCrystalDetail ? (
                <CrystalDetail
                  records={records}
                  accounts={accounts}
                  initialPeriod={dashboardStatsPeriod}
                  onPeriodChange={setDashboardStatsPeriod}
                  onBack={() => setShowCrystalDetail(false)}
                />
              ) : showTrialFlipDetail ? (
                <TrialFlipDetail
                  trialRecords={trialRecords}
                  equipments={equipments}
                  onBack={() => setShowTrialFlipDetail(false)}
                />
              ) : (
                <Dashboard
                  records={records}
                  accounts={accounts}
                  baizhanRecords={baizhanRecords}
                  trialRecords={trialRecords}
                  equipments={equipments}
                  statsPeriod={dashboardStatsPeriod}
                  onStatsPeriodChange={setDashboardStatsPeriod}
                  onShowIncomeDetail={() => setShowIncomeDetail(true)}
                  onShowCrystalDetail={() => setShowCrystalDetail(true)}
                  onShowTrialFlipDetail={() => setShowTrialFlipDetail(true)}
                />
              )
            )}
            {activeTab === 'accounts' && (
              <AccountManager accounts={accounts} setAccounts={setAccounts} instanceTypes={instanceTypes} />
            )}
            {activeTab === 'raidManager' && (
              <RaidManager
                raids={raids}
                weeklyRaidNames={weeklyRaidNames}
                weeklyRaidStatus={weeklyRaidStatus}
                weeklyRaidErrorDetail={weeklyRaidErrorDetail}
                onReloadWeeklyRaids={reloadWeeklyRaids}
                setRaids={setRaids}
                records={records}
                setRecords={setRecords}
                pendingRecords={pendingRecords}
                onEditRecord={setEditingRecord}
                trialRecords={trialRecords}
                baizhanRecords={baizhanRecords}
                accounts={accounts}
                config={config}
                onRefreshRecords={reloadRecords}
                onRefreshTrialRecords={reloadTrialRecords}
                onRefreshBaizhanRecords={reloadBaizhanRecords}
                onConfigChange={updateConfig}
                trialInProgressList={trialInProgressList}
                mingyiProgressCandidates={mingyiProgressCandidates}
                mingyiProgressCoverage={mingyiProgressCoverage}
                onRefreshMingyiProgress={refreshMingyiProgress}
                onOpenRoleDetail={row => setSelectedRoleDetail({ roleId: row.roleId, accountId: row.accountId })}
              />
            )}
            </>
            )}
        </>
      </main>

      {/* Mobile Bottom Nav */}
      {/* Mobile Bottom Nav */}
      <div className="md:hidden fixed bottom-0 left-0 right-0 bg-surface border-t border-base h-16 flex items-center justify-around z-20 shadow-[0_-4px_6px_-1px_rgba(0,0,0,0.05)] pb-safe app-region-no-drag">
        <MobileNavButton active={activeTab === 'dashboard'} onClick={() => handleTabChange('dashboard')} icon={<LayoutDashboard size={20} />} label="概览" />
        <MobileNavButton active={activeTab === 'raidManager'} onClick={() => handleTabChange('raidManager')} icon={<Shield size={20} />} label="副本" />
        <MobileNavButton active={activeTab === 'accounts'} onClick={() => handleTabChange('accounts')} icon={<Users size={20} />} label="账号" />
      </div>



      {/* Edit Record Modal */}
      {editingRecord && (() => {
        // 从 accounts 中查找角色信息，避免自动扫描记录缺失 roleName/server 时回退到"未知角色"
        const editAccount = accounts.find(a => a.id === editingRecord.accountId);
        const editRole = editAccount?.roles.find(r => r.id === editingRecord.roleId);

        // 从 raidName 解析副本信息，格式如 "25人英雄会战弓月城"
        const raidName = editingRecord.raidName;
        let playerCount: 10 | 25 = 25;
        let difficulty: '普通' | '英雄' | '挑战' = '普通';
        let name = '未知';

        if (raidName.includes('10人')) {
          playerCount = 10;
        } else if (raidName.includes('25人')) {
          playerCount = 25;
        }

        if (raidName.includes('英雄')) {
          difficulty = '英雄';
        } else if (raidName.includes('挑战')) {
          difficulty = '挑战';
        } else if (raidName.includes('普通')) {
          difficulty = '普通';
        }

        // 提取副本名称：移除人数和难度前缀
        name = raidName
          .replace(/10人|25人/g, '')
          .replace(/普通|英雄|挑战/g, '')
          .trim() || '未知';

        // 尝试从raids配置中找到匹配的副本获取boss信息
        const matchedRaid = raids.find(r =>
          r.name === name && r.difficulty === difficulty && r.playerCount === playerCount
        );

        const raidForEdit = matchedRaid || {
          name,
          difficulty,
          playerCount,
          isActive: true
        };

        return (
          <AddRecordModal
            isOpen={true}
            onClose={() => setEditingRecord(null)}
            onSubmit={handleUpdateRecord}
            initialData={editingRecord}
            role={{
              id: editingRecord.roleId,
              name: editRole?.name || editingRecord.roleName || '未知角色',
              server: editRole?.server || editingRecord.server?.split(' ')[1] || '未知服务器',
              region: editRole?.region || editingRecord.server?.split(' ')[0] || '未知大区',
              sect: editRole?.sect || '未知',
              accountId: editingRecord.accountId,
              accountName: editAccount?.accountName || ''
            }}
            raid={raidForEdit}
          />
        );
      })()}

      {/* Edit Baizhan Record Modal */}
      {editingBaizhanRecord && (
        <AddBaizhanRecordModal
          isOpen={true}
          onClose={() => setEditingBaizhanRecord(null)}
          onSubmit={(updatedRecord) => {
            setBaizhanRecords(prev => {
              const exists = prev.some(r => r.id === updatedRecord.id);
              if (exists) {
                return prev.map(r => r.id === updatedRecord.id ? updatedRecord : r);
              }
              return [updatedRecord, ...prev];
            });
            setEditingBaizhanRecord(null);
          }}
          accounts={accounts}
          initialData={editingBaizhanRecord}
        />
      )}

      <UpdateDialog
        isOpen={showUpdateDialog}
        updateInfo={updateCheckResult}
        updateStatus={updateStatus}
        downloadedBytes={updateProgress?.downloadedBytes ?? 0}
        totalBytes={updateProgress?.totalBytes}
        onClose={() => {
          if (updateStatus === 'downloading' || updateStatus === 'installing') {
            return;
          }
          setShowUpdateDialog(false);
        }}
        onConfirm={handleStartUpdate}
      />

      <Suspense fallback={null}>
        <ConfigManagerModal
          isOpen={isConfigModalOpen}
          onClose={() => setIsConfigModalOpen(false)}
          updateRuntimeInfo={updateRuntimeInfo}
          updateStatus={updateStatus}
          updateCheckResult={updateCheckResult}
          onCheckForUpdates={() => handleCheckForUpdates(false)}
        />
      </Suspense>

      {/* 关闭确认：首次点击关闭时询问最小化到托盘还是直接退出 */}
      {closeConfirmDialog}

      {/* Toast Container */}
      <ToastContainer />
    </div>
  );
}

const NavButton = ({ active, onClick, icon, label }: { active: boolean, onClick: () => void, icon: React.ReactNode, label: string }) => (
  <button
    onClick={onClick}
    className={`flex items-center gap-2 px-3 py-2 rounded-tag text-sm font-medium transition-colors ${active ? 'bg-ds-success-soft text-ds-success-strong' : 'text-muted hover:text-main hover:bg-base/50'
      }`}
  >
    {icon} {label}
  </button>
);

const MobileNavButton = ({ active, onClick, icon, label }: { active: boolean, onClick: () => void, icon: React.ReactNode, label: string }) => (
  <button
    onClick={onClick}
    className={`flex flex-col items-center justify-center w-full h-full gap-1 transition-colors ${active ? 'text-ds-success-strong' : 'text-muted'
      }`}
  >
    {icon}
    <span className="text-ds-xs font-medium">{label}</span>
  </button>
);

// 构建角色可见性映射
function buildVisibilityMap(
  roleId: string,
  allVisibility: RoleInstanceVisibility[],
  types: InstanceType[]
): Record<string, boolean> {
  const map: Record<string, boolean> = {};

  // 默认全部可见
  types.forEach(type => {
    map[type.type] = true;
  });

  // 覆盖有记录的配置
  allVisibility
    .filter(v => v.roleId === roleId)
    .forEach(v => {
      map[v.instanceType] = v.visible;
    });

  return map;
}

export default App;
