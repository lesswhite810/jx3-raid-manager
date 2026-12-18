import React, { useCallback, useEffect, useState } from 'react';
import { FolderOpen, Search, Check, Loader2, ChevronRight, Shield, Download, AlertTriangle } from 'lucide-react';
import { open } from '@tauri-apps/plugin-dialog';
import { useAppConfig } from '../contexts/AppConfigContext';
import { scanJx3Clients, Jx3ClientInfo } from '../services/gameDirectoryScanner';
import { isValidGamePath } from '../utils/configUtils';
import { db } from '../services/db';
import { toast } from '../utils/toastManager';
import { ImportRolesModal } from './ImportRolesModal';

interface StepStatus {
  state: 'idle' | 'loading' | 'success' | 'error';
  message?: string;
}

export const SetupGuide: React.FC = () => {
  const { appConfig, updateGameDirectory, markSetupCompleted } = useAppConfig();

  const [gameDirectory, setGameDirectory] = useState<string>(appConfig?.gameDirectory ?? '');
  const [pathValidation, setPathValidation] = useState<'idle' | 'checking' | 'valid' | 'invalid'>('idle');

  const [scanStatus, setScanStatus] = useState<StepStatus>({ state: 'idle' });
  const [scanResult, setScanResult] = useState<{ accounts: number; roles: number } | null>(null);
  const [scanningClients, setScanningClients] = useState(false);
  const [clientResults, setClientResults] = useState<Jx3ClientInfo[]>([]);
  const [showClientResults, setShowClientResults] = useState(false);

  const [isImportRolesModalOpen, setIsImportRolesModalOpen] = useState(false);
  const [completing, setCompleting] = useState(false);
  // 库里已有账号数据时，引导页应表现为「重新指定游戏目录」，
  // 避免异常关机后的老用户误以为数据被清空、被重新当成首次使用
  const [existingData, setExistingData] = useState<{ accounts: number; roles: number } | null>(null);

  useEffect(() => {
    let cancelled = false;
    const detectExistingData = async () => {
      try {
        const accounts = await db.getAccounts();
        if (cancelled || accounts.length === 0) {
          return;
        }
        const roles = accounts.reduce((total, account) => total + (account.roles?.length ?? 0), 0);
        setExistingData({ accounts: accounts.length, roles });
      } catch (error) {
        console.error('检测历史数据失败:', error);
      }
    };
    void detectExistingData();
    return () => {
      cancelled = true;
    };
  }, []);

  // 初始化时使用 appConfig 中的目录
  useEffect(() => {
    if (appConfig?.gameDirectory && !gameDirectory) {
      setGameDirectory(appConfig.gameDirectory);
    }
  }, [appConfig, gameDirectory]);

  // 校验游戏目录
  useEffect(() => {
    if (!gameDirectory.trim()) {
      setPathValidation('idle');
      return;
    }
    setPathValidation('checking');
    let cancelled = false;
    isValidGamePath(gameDirectory).then(result => {
      if (!cancelled) {
        setPathValidation(result.isValid ? 'valid' : 'invalid');
      }
    });
    return () => {
      cancelled = true;
    };
  }, [gameDirectory]);

  const handleBrowse = useCallback(async () => {
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        title: '选择剑网3游戏目录',
      });
      if (typeof selected === 'string') {
        setGameDirectory(selected);
      }
    } catch (error) {
      console.error('选择目录失败:', error);
      toast.error('选择目录失败');
    }
  }, []);

  const handleScanClients = useCallback(async () => {
    setScanningClients(true);
    setShowClientResults(false);
    try {
      const result = await scanJx3Clients();
      if (result.success && result.clients.length > 0) {
        setClientResults(result.clients);
        setShowClientResults(true);
        if (result.clients.length === 1 && !gameDirectory) {
          const client = result.clients[0];
          setGameDirectory(client.workDirectory);
          toast.success(`已自动填入 ${client.displayName} 的安装目录`);
        } else if (result.clients.length > 1) {
          toast.info(`检测到 ${result.clients.length} 个客户端，请选择`);
        }
      } else {
        toast.error(result.error || '未检测到剑网3客户端，请确认游戏已安装');
      }
    } catch (error) {
      console.error('扫描客户端失败:', error);
      toast.error('扫描失败: ' + (error instanceof Error ? error.message : String(error)));
    } finally {
      setScanningClients(false);
    }
  }, [gameDirectory]);

  const handleSelectClient = useCallback((client: Jx3ClientInfo) => {
    setGameDirectory(client.workDirectory);
    setShowClientResults(false);
    toast.success(`已选择 ${client.displayName}`);
  }, []);

  // 保存游戏目录到 app_config 表
  const handleSaveDirectory = useCallback(async () => {
    if (pathValidation !== 'valid') {
      toast.warning('请先填写有效的游戏目录');
      return;
    }
    try {
      await updateGameDirectory(gameDirectory);
      toast.success('游戏目录已保存');
    } catch (error) {
      console.error('保存游戏目录失败:', error);
    }
  }, [gameDirectory, pathValidation, updateGameDirectory]);

  // 打开导入本地角色弹窗（与账号管理一致）
  const handleScanRoles = useCallback(async () => {
    if (pathValidation !== 'valid' || !gameDirectory.trim()) {
      toast.warning('请先设置有效的游戏目录');
      return;
    }
    // 未点过「保存游戏目录」时，直接用输入框里的最新目录落库，避免用户被卡在必须手动保存这一步
    if (appConfig?.gameDirectory !== gameDirectory) {
      try {
        await updateGameDirectory(gameDirectory);
      } catch {
        return;
      }
    }
    setIsImportRolesModalOpen(true);
  }, [appConfig, gameDirectory, pathValidation, updateGameDirectory]);

  // 导入完成后回调：统计账号与角色总数用于展示
  const handleImportedRoles = useCallback(async () => {
    try {
      const accounts = await db.getAccounts();

      // 统计账号与角色总数用于展示
      let roleCount = 0;
      for (const acc of accounts) {
        const roles = await db.getRolesByAccount(acc.id);
        roleCount += roles.length;
      }
      setScanResult({ accounts: accounts.length, roles: roleCount });
      setScanStatus({ state: 'success' });
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      setScanStatus({ state: 'error', message });
      toast.error('刷新账号列表失败: ' + message);
    }
  }, []);

  const handleComplete = useCallback(async () => {
    if (pathValidation !== 'valid' || !gameDirectory.trim()) {
      toast.warning('请先设置有效的游戏目录');
      return;
    }
    setCompleting(true);
    try {
      // 用户可能没点「保存游戏目录」，进入应用前先落库，避免下次启动又回到引导页
      if (appConfig?.gameDirectory !== gameDirectory) {
        await updateGameDirectory(gameDirectory);
      }
      await markSetupCompleted();
      // App.tsx 会监听 appConfig.setupCompleted 变化，自动切换主界面
    } catch (error) {
      console.error('完成引导失败:', error);
    } finally {
      setCompleting(false);
    }
  }, [appConfig, gameDirectory, markSetupCompleted, pathValidation, updateGameDirectory]);

  const directorySaved = (appConfig?.gameDirectory ?? '') === gameDirectory && pathValidation === 'valid';
  // 目录校验通过即可继续：未保存时点后续按钮会自动落库，不强制先点「保存游戏目录」
  const canContinue = pathValidation === 'valid';
  // 导入角色是可选步骤：只要游戏目录校验通过即可完成引导
  const canComplete = canContinue;

  return (
    <div className="min-h-screen bg-base flex items-center justify-center p-4">
      <div className="w-full max-w-2xl bg-surface rounded-card border border-base shadow-sm overflow-hidden">
        {/* 顶部标题区 */}
        <div className="px-8 pt-8 pb-6 border-b border-base">
          <div className="flex items-center gap-3 mb-3">
            <div className="w-10 h-10 bg-primary rounded-lg flex items-center justify-center text-primary-foreground font-bold text-lg">
              剑
            </div>
            <h1 className="text-2xl font-bold text-main">
              {existingData ? '重新指定游戏目录' : '欢迎使用副本管家'}
            </h1>
          </div>
          <p className="text-sm text-muted">
            {existingData
              ? '检测到本机已有数据，只需重新指定游戏目录即可继续使用，原有记录不会丢失。'
              : '请按以下步骤完成初始配置，配置完成后可随时在"配置"页面修改。'}
          </p>
          {existingData && (
            <div className="mt-4 flex items-start gap-2 px-3 py-2 rounded-lg bg-ds-warning-soft text-xs text-ds-warning-strong">
              <AlertTriangle size={14} className="mt-0.5 shrink-0" />
              <span>
                已检测到 {existingData.accounts} 个账号、{existingData.roles} 个角色及此前的收益记录，本次无需重新导入角色，只把游戏目录指回原来安装位置即可。
              </span>
            </div>
          )}
        </div>

        {/* 步骤区 */}
        <div className="px-8 py-6 space-y-6">
          {/* 步骤 1：游戏目录 */}
          <section>
            <div className="flex items-center gap-2 mb-3">
              <StepBadge number={1} active={!directorySaved} done={directorySaved} />
              <h2 className="text-base font-semibold text-main">设置游戏目录</h2>
            </div>
            <div className="space-y-2">
              <div className="flex gap-2">
                <input
                  type="text"
                  value={gameDirectory}
                  onChange={e => setGameDirectory(e.target.value)}
                  placeholder="例如：E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd"
                  className="flex-1 px-3 py-2 text-sm bg-base border border-base rounded-lg text-main placeholder:text-muted focus:outline-none focus:border-primary"
                />
                <button
                  onClick={handleBrowse}
                  className="px-3 py-2 text-sm bg-base border border-base rounded-lg text-main hover:bg-surface transition-colors flex items-center gap-1"
                  title="浏览"
                >
                  <FolderOpen size={16} />
                  <span className="hidden sm:inline">浏览</span>
                </button>
                <button
                  onClick={handleScanClients}
                  disabled={scanningClients}
                  className="px-3 py-2 text-sm bg-base border border-base rounded-lg text-main hover:bg-surface transition-colors flex items-center gap-1 disabled:opacity-50"
                  title="扫描已安装客户端"
                >
                  {scanningClients ? <Loader2 size={16} className="animate-spin" /> : <Search size={16} />}
                  <span className="hidden sm:inline">扫描客户端</span>
                </button>
              </div>

              {/* 路径校验状态 */}
              {pathValidation === 'checking' && (
                <div className="text-xs text-muted flex items-center gap-1">
                  <Loader2 size={12} className="animate-spin" />
                  正在校验目录...
                </div>
              )}
              {pathValidation === 'valid' && (
                <div className="text-xs text-ds-success-strong flex items-center gap-1">
                  <Check size={12} />
                  游戏目录有效
                </div>
              )}
              {pathValidation === 'invalid' && (
                <div className="text-xs text-ds-warning-strong">目录无效，请确认路径包含 SeasunGame\Game\JX3\bin\zhcn_hd</div>
              )}

              {/* 多客户端结果 */}
              {showClientResults && clientResults.length > 0 && (
                <div className="mt-2 p-3 bg-base border border-base rounded-lg space-y-1">
                  <div className="text-xs text-muted mb-2">检测到 {clientResults.length} 个客户端，请选择：</div>
                  {clientResults.map(client => (
                    <button
                      key={client.clientType}
                      onClick={() => handleSelectClient(client)}
                      className="w-full text-left px-3 py-2 text-sm bg-surface border border-base rounded hover:border-primary transition-colors"
                    >
                      <div className="font-medium text-main">{client.displayName}</div>
                      <div className="text-xs text-muted truncate">{client.workDirectory}</div>
                    </button>
                  ))}
                </div>
              )}

              {/* 保存按钮 */}
              {pathValidation === 'valid' && !directorySaved && (
                <button
                  onClick={handleSaveDirectory}
                  className="px-4 py-2 text-sm bg-primary text-primary-text rounded-lg hover:bg-primary-hover transition-colors flex items-center gap-1"
                >
                  <Check size={14} />
                  保存游戏目录
                </button>
              )}
              {directorySaved && (
                <div className="text-xs text-ds-success-strong flex items-center gap-1">
                  <Check size={12} />
                  游戏目录已保存
                </div>
              )}
            </div>
          </section>

          {/* 步骤 2：导入本地角色（可选） */}
          <section>
            <div className="flex items-center gap-2 mb-3">
              <StepBadge number={2} active={canContinue && scanStatus.state !== 'success'} done={scanStatus.state === 'success'} />
              <h2 className="text-base font-semibold text-main">导入本地角色 <span className="text-xs font-normal text-muted">（可选）</span></h2>
            </div>
            <div className="space-y-2">
              <button
                onClick={handleScanRoles}
                disabled={!canContinue}
                className="px-4 py-2 text-sm bg-primary text-primary-text rounded-lg hover:bg-primary-hover transition-colors flex items-center gap-1 disabled:opacity-50"
              >
                <Download size={14} />
                导入本地角色
              </button>

              {scanStatus.state === 'success' && scanResult && (
                <div className="text-xs text-ds-success-strong flex items-center gap-1">
                  <Check size={12} />
                  导入完成：当前共 {scanResult.accounts} 个账号、{scanResult.roles} 个角色
                </div>
              )}
              {scanStatus.state === 'error' && (
                <div className="text-xs text-ds-warning-strong">{scanStatus.message ?? '导入失败'}</div>
              )}
              <p className="text-xs text-muted">
                将读取茗伊插件目录下的角色信息供你选择导入，不会修改游戏文件。
              </p>
            </div>
          </section>

          {/* 步骤 3：完成 */}
          <section>
            <div className="flex items-center gap-2 mb-3">
              <StepBadge number={3} active={canComplete} done={false} />
              <h2 className="text-base font-semibold text-main">完成</h2>
            </div>
            <button
              onClick={handleComplete}
              disabled={!canComplete || completing}
              className="px-4 py-2 text-sm bg-primary text-primary-text rounded-lg hover:bg-primary-hover transition-colors flex items-center gap-1 disabled:opacity-50"
            >
              {completing ? <Loader2 size={14} className="animate-spin" /> : <ChevronRight size={14} />}
              进入应用
            </button>
            {!canComplete && (
              <p className="text-xs text-muted mt-2">请先设置有效的游戏目录</p>
            )}
            <p className="text-xs text-muted mt-3">
              数据默认存储在应用安装目录下，后续可在"配置 → 路径设置"中修改数据存储位置。
            </p>
          </section>
        </div>

        {/* 底部说明 */}
        <div className="px-8 py-4 bg-base border-t border-base">
          <div className="flex items-start gap-2 text-xs text-muted">
            <Shield size={14} className="mt-0.5 flex-shrink-0" />
            <span>所有数据均存储在本地，不会上传到服务器。后续可在"配置"页面修改游戏目录或重新初始化。</span>
          </div>
        </div>
      </div>
      <ImportRolesModal
        isOpen={isImportRolesModalOpen}
        onClose={() => setIsImportRolesModalOpen(false)}
        gameDirectory={gameDirectory || (appConfig?.gameDirectory ?? '')}
        onImported={handleImportedRoles}
      />
    </div>
  );
};

const StepBadge: React.FC<{ number: number; active: boolean; done: boolean }> = ({ number, active, done }) => {
  if (done) {
    return (
      <span className="w-6 h-6 rounded-full bg-ds-success text-ds-fg-inverse text-xs font-bold flex items-center justify-center">
        <Check size={12} />
      </span>
    );
  }
  return (
    <span
      className={`w-6 h-6 rounded-full text-xs font-bold flex items-center justify-center ${
        active ? 'bg-primary text-primary-text' : 'bg-base text-muted border border-base'
      }`}
    >
      {number}
    </span>
  );
};
