import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Account, AccountType, Role, InstanceType } from '../types';
import { Plus, Trash2, User, UserCheck, Eye, EyeOff, Clipboard, Check, Loader2, CheckCircle2, XCircle, Search, X, Settings, ChevronDown, ChevronRight, Key, FileText, Pencil, Download, ArrowLeftRight, Package } from 'lucide-react';
import {
  canStartAccountDrag,
  getAccountReorderAnimationDuration,
  reorderAccounts,
  sortRoles,
} from '../utils/accountUtils';
import { toast } from '../utils/toastManager';
import { AddAccountModal } from './AddAccountModal';
import { AddRoleModal } from './AddRoleModal';
import { ImportRolesModal } from './ImportRolesModal';
import { CharSyncModal } from './CharSyncModal';
import { RoleEquipmentModal } from './RoleEquipmentModal';
import { SectIcon } from './SectIcon';
import { SectSelect } from './SectSelect';
import { db } from '../services/db';
import { deleteAccountDirectory, deleteRoleDirectory } from '../services/accountDirectoryCleanup';
import { getBaseServerName } from '../utils/serverUtils';
import { useAppConfig } from '../contexts/AppConfigContext';



interface AccountManagerProps {
  accounts: Account[];
  setAccounts: React.Dispatch<React.SetStateAction<Account[]>>;
  instanceTypes: InstanceType[];
}

interface AccountDragPointerPosition {
  clientX: number;
  clientY: number;
}

interface AccountDragPointerPayload extends AccountDragPointerPosition {
  pointerId: number;
}

export const AccountManager: React.FC<AccountManagerProps> = ({ accounts, setAccounts, instanceTypes }) => {
  const { appConfig } = useAppConfig();
  const ACCOUNT_DRAG_START_DISTANCE = 6;
  const ACCOUNT_REORDER_EASING = 'cubic-bezier(0.22, 0.8, 0.2, 1)';
  const ACCOUNT_DRAG_SURFACE_EASING = 'cubic-bezier(0.2, 0.85, 0.2, 1)';
  const safeAccounts = Array.isArray(accounts) ? accounts : [];

  // 账号去重改为纯渲染层派生，不再回写父组件状态。
  //
  // 原实现是在 effect 里 setAccounts(uniqueAccounts)，让本组件持有父级 accounts
  // 的写权限，形成「双所有权」：父组件自动保存、子组件静默改数据，两边都可能
  // 覆盖对方。现在改为 useMemo 派生，重复账号只在展示层剔除，不触发保存。
  const dedupedAccounts = React.useMemo(() => {
    if (safeAccounts.length === 0) return safeAccounts;
    const uniqueAccountsMap = new Map<string, Account>();
    for (const account of safeAccounts) {
      if (!uniqueAccountsMap.has(account.id)) {
        uniqueAccountsMap.set(account.id, account);
      } else {
        console.warn(
          `账户去重：发现重复账号 ${account.accountName} (ID: ${account.id})，展示层保留第一个`
        );
      }
    }
    return Array.from(uniqueAccountsMap.values());
  }, [safeAccounts]);

  // Modal State
  const [isAddAccountModalOpen, setIsAddAccountModalOpen] = useState(false);
  const [isImportRolesModalOpen, setIsImportRolesModalOpen] = useState(false);
  const [addingRoleToAccountId, setAddingRoleToAccountId] = useState<string | null>(null);
  const [expandedAccountIds, setExpandedAccountIds] = useState<Set<string>>(new Set());

  const toggleAccountExpansion = (accountId: string) => {
    setExpandedAccountIds(prev => {
      const newSet = new Set(prev);
      if (newSet.has(accountId)) {
        newSet.delete(accountId);
      } else {
        newSet.add(accountId);
      }
      return newSet;
    });
  };

  const [visiblePasswords, setVisiblePasswords] = useState<Set<string>>(new Set());
  const [copySuccess, setCopySuccess] = useState<string | null>(null);
  const [copyUsernameSuccess, setCopyUsernameSuccess] = useState<string | null>(null);

  const [selectedAccounts, setSelectedAccounts] = useState<Set<string>>(new Set());
  const [isAllSelected, setIsAllSelected] = useState(false);

  // Dialog State
  const [showBatchDeleteConfirm, setShowBatchDeleteConfirm] = useState(false);
  const [confirmDeleteAccountId, setConfirmDeleteAccountId] = useState<string | null>(null);
  const [confirmDeleteRole, setConfirmDeleteRole] = useState<{ accountId: string; roleId: string } | null>(null);
  const [isDeleting, setIsDeleting] = useState(false);
  const [batchDeleteDirectoryChecked, setBatchDeleteDirectoryChecked] = useState(false);
  const [accountDeleteDirectoryChecked, setAccountDeleteDirectoryChecked] = useState(false);
  const [roleDeleteDirectoryChecked, setRoleDeleteDirectoryChecked] = useState(false);

  // 搜索相关状态
  const [searchTerm, setSearchTerm] = useState('');
  // 跨角色设置同步：作为源角色打开同步弹窗的角色
  const [charSyncSourceRole, setCharSyncSourceRole] = useState<{ name: string; server: string } | null>(null);
  // 角色装备详情弹窗（从角色卡片进入，装备数据来自茗伊插件落盘的装备库）
  const [equipmentRole, setEquipmentRole] = useState<{ name: string; server: string } | null>(null);
  // 账号类型筛选状态：'all' | 'own' | 'client'
  const [accountTypeFilter, setAccountTypeFilter] = useState<'all' | 'own' | 'client'>('all');
  // 防抖搜索词（用于实际的筛选逻辑）
  const [debouncedSearchTerm, setDebouncedSearchTerm] = useState('');
  // 防抖定时器引用
  const debounceTimerRef = useRef<number | null>(null);
  const [dragPreviewAccounts, setDragPreviewAccounts] = useState<Account[] | null>(null);
  const [draggedAccountId, setDraggedAccountId] = useState<string | null>(null);
  const [dragOverAccountId, setDragOverAccountId] = useState<string | null>(null);
  const [isAccountDragActive, setIsAccountDragActive] = useState(false);
  const accountCardRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const previousAccountPositions = useRef<Map<string, number>>(new Map());
  const pendingAccountDragRef = useRef<{
    accountId: string;
    pointerId: number;
    startX: number;
    startY: number;
    anchorOffsetY: number;
    sourceElement: HTMLDivElement;
  } | null>(null);
  const dragPreviewAccountsRef = useRef<Account[] | null>(null);
  const draggedAccountIdRef = useRef<string | null>(null);
  const dragOverAccountIdRef = useRef<string | null>(null);
  const isAccountDragActiveRef = useRef(false);
  const dragOffsetYRef = useRef(0);
  const dragPreviewFrameRef = useRef<number | null>(null);
  const latestDragPointerRef = useRef<AccountDragPointerPosition | null>(null);
  const pendingDragPointerRef = useRef<AccountDragPointerPosition | null>(null);
  const dragAnchorOffsetYRef = useRef(0);
  const suppressNextAccountClickRef = useRef(false);
  const latestAccountsRef = useRef<Account[]>(dedupedAccounts);
  const latestSearchTermRef = useRef(searchTerm);
  const latestSetAccountsRef = useRef(setAccounts);

  useEffect(() => {
    latestAccountsRef.current = dedupedAccounts;
  }, [dedupedAccounts]);

  useEffect(() => {
    latestSearchTermRef.current = searchTerm;
  }, [searchTerm]);

  useEffect(() => {
    latestSetAccountsRef.current = setAccounts;
  }, [setAccounts]);

  useEffect(() => {
    // 监听全局指针事件，彻底防止因 DOM 元素本身因排序复用而被浏览器切断 Pointer Capture 导致的卡手/丢失事件
    const handleMove = (event: PointerEvent) => handleAccountPointerMoveInternal(event);
    const handleUp = (event: PointerEvent) => handleAccountPointerUpInternal(event);
    const handleCancel = (event: PointerEvent) => handleAccountPointerCancelInternal(event);

    window.addEventListener('pointermove', handleMove);
    window.addEventListener('pointerup', handleUp);
    window.addEventListener('pointercancel', handleCancel);
    return () => {
      window.removeEventListener('pointermove', handleMove);
      window.removeEventListener('pointerup', handleUp);
      window.removeEventListener('pointercancel', handleCancel);
    };
  }, []);

  useEffect(() => {
    return () => {
      if (dragPreviewFrameRef.current !== null) {
        cancelAnimationFrame(dragPreviewFrameRef.current);
      }
      // 清理搜索防抖定时器
      if (debounceTimerRef.current !== null) {
        window.clearTimeout(debounceTimerRef.current);
      }
    };
  }, []);

  const displayAccounts = dragPreviewAccounts ?? dedupedAccounts;

  // 应用账号类型筛选
  const typeFilteredAccounts = useMemo(() => {
    if (accountTypeFilter === 'all') {
      return displayAccounts;
    }
    const targetType = accountTypeFilter === 'own' ? AccountType.OWN : AccountType.CLIENT;
    return displayAccounts.filter(account => account.type === targetType);
  }, [displayAccounts, accountTypeFilter]);

  // 搜索筛选逻辑（使用防抖后的搜索词）
  const filteredAccounts = useMemo(() => {
    if (!debouncedSearchTerm.trim()) {
      return typeFilteredAccounts;
    }

    const term = debouncedSearchTerm.toLowerCase().trim();

    return typeFilteredAccounts.filter(account => {
      // 搜索账号名称
      if (account.accountName.toLowerCase().includes(term)) {
        return true;
      }

      if (account.username?.toLowerCase().includes(term)) {
        return true;
      }

      if (account.notes?.toLowerCase().includes(term)) {
        return true;
      }

      // 搜索角色名称
      if (Array.isArray(account.roles)) {
        return account.roles.some(role =>
          role.name.toLowerCase().includes(term) ||
          role.server.toLowerCase().includes(term) ||
          role.region.toLowerCase().includes(term) ||
          (role.sect && role.sect.toLowerCase().includes(term))
        );
      }

      return false;
    });
  }, [typeFilteredAccounts, debouncedSearchTerm]);

  // 清空搜索
  const clearSearch = () => {
    setSearchTerm('');
    setDebouncedSearchTerm('');
  };

  // 处理搜索输入（带防抖）
  const handleSearchChange = (value: string) => {
    setSearchTerm(value);
    // 清除之前的定时器
    if (debounceTimerRef.current !== null) {
      window.clearTimeout(debounceTimerRef.current);
    }
    // 设置新的定时器，150ms 防抖
    debounceTimerRef.current = window.setTimeout(() => {
      setDebouncedSearchTerm(value);
    }, 150);
  };

  const pendingDeleteAccount = useMemo(() => {
    if (!confirmDeleteAccountId) return null;
    return dedupedAccounts.find(account => account.id === confirmDeleteAccountId) || null;
  }, [confirmDeleteAccountId, dedupedAccounts]);

  const pendingDeleteRole = useMemo(() => {
    if (!confirmDeleteRole) return null;

    const account = dedupedAccounts.find(item => item.id === confirmDeleteRole.accountId);
    if (!account) return null;

    const role = account.roles.find(item => item.id === confirmDeleteRole.roleId);
    if (!role) return null;

    return { account, role };
  }, [confirmDeleteRole, dedupedAccounts]);

  const getConfiguredGameDirectory = (): string | null => {
    const gameDirectory = appConfig?.gameDirectory?.trim();
    if (!gameDirectory) {
      toast.error('\u8bf7\u5148\u914d\u7f6e\u6e38\u620f\u76ee\u5f55');
      return null;
    }
    return gameDirectory;
  };

  const getErrorMessage = (error: unknown): string => {
    return error instanceof Error ? error.message : String(error);
  };

  // 编辑角色信息弹窗
  const [editRoleModal, setEditRoleModal] = useState<{
    open: boolean;
    accountId: string;
    roleId: string;
    martial: string;
    equipmentScore: number | undefined;
  } | null>(null);

  // 编辑账号信息弹窗（密码、备注）
  const [editAccountModal, setEditAccountModal] = useState<{
    open: boolean;
    accountId: string;
    password: string;
    notes: string;
  } | null>(null);

  // 角色信息表单验证状态
  const [roleFormErrors, setRoleFormErrors] = useState<{
    sect?: string;
    equipmentScore?: string;
  }>({});

  // 全选/取消全选功能
  const handleSelectAll = () => {
    if (isAllSelected) {
      // 取消全选
      setSelectedAccounts(new Set());
      setIsAllSelected(false);
    } else {
      // 全选所有可见账户
      const allIds = dedupedAccounts.map(account => account.id);
      setSelectedAccounts(new Set(allIds));
      setIsAllSelected(true);
    }
  };

  // 单个账户选择功能
  const handleSelectAccount = (accountId: string) => {
    setSelectedAccounts(prev => {
      const newSet = new Set(prev);
      if (newSet.has(accountId)) {
        newSet.delete(accountId);
      } else {
        newSet.add(accountId);
      }
      // 更新全选状态
      setIsAllSelected(newSet.size === dedupedAccounts.length && dedupedAccounts.length > 0);
      return newSet;
    });
  };

  // 批量删除功能 - 显示确认对话框
  const handleBatchDeleteClick = () => {
    if (selectedAccounts.size === 0) return;
    setBatchDeleteDirectoryChecked(false);
    setShowBatchDeleteConfirm(true);
  };

  const handleBatchDeleteConfirm = async () => {
    if (selectedAccounts.size === 0 || isDeleting) return;

    const gameDirectory = batchDeleteDirectoryChecked ? getConfiguredGameDirectory() : null;
    if (batchDeleteDirectoryChecked && !gameDirectory) return;

    const selectedAccountIds = new Set(selectedAccounts);
    const accountsToDelete = dedupedAccounts.filter(account => selectedAccountIds.has(account.id));
    if (accountsToDelete.length === 0) {
      setShowBatchDeleteConfirm(false);
      return;
    }

    setIsDeleting(true);
    try {
      if (gameDirectory) {
        for (const account of accountsToDelete) {
          await deleteAccountDirectory(gameDirectory, account.accountName);
        }
      }

      // 先落库再改 UI：自动保存默认不删行（allow_delete=false），
      // 必须显式调用结构化删除命令，否则界面删了、库里还在。
      for (const account of accountsToDelete) {
        await db.deleteAccountStructured(account.id);
      }

      setAccounts(prev => prev.filter(account => !selectedAccountIds.has(account.id)));
      setSelectedAccounts(new Set());
      setExpandedAccountIds(new Set());
      setIsAllSelected(false);
      setShowBatchDeleteConfirm(false);
      toast.success(
        batchDeleteDirectoryChecked
          ? `\u6210\u529f\u5220\u9664 ${accountsToDelete.length} \u4e2a\u8d26\u53f7\u53ca\u5bf9\u5e94\u76ee\u5f55`
          : `\u6210\u529f\u5220\u9664 ${accountsToDelete.length} \u4e2a\u8d26\u53f7`
      );
    } catch (error) {
      console.error('Failed to delete accounts:', error);
      toast.error(`\u5220\u9664\u5931\u8d25\uff0c\u672a\u5220\u9664\u8d26\u53f7: ${getErrorMessage(error)}`);
    } finally {
      setIsDeleting(false);
    }
  };

  const handleBatchDeleteCancel = () => {
    setShowBatchDeleteConfirm(false);
    setBatchDeleteDirectoryChecked(false);
  };

  const handleOpenEditRoleModal = (accountId: string, role: Role) => {
    setEditRoleModal({
      open: true,
      accountId,
      roleId: role.id,
      martial: role.martial || role.sect || '',
      equipmentScore: role.equipmentScore
    });
    setRoleFormErrors({});
  };

  // 关闭修改角色信息弹窗
  const handleCloseEditRoleModal = () => {
    setEditRoleModal(null);
    setRoleFormErrors({});
  };

  // 打开编辑账号信息弹窗
  const handleOpenEditAccountModal = (account: Account) => {
    setEditAccountModal({
      open: true,
      accountId: account.id,
      password: account.password || '',
      notes: account.notes || '',
    });
  };

  // 关闭编辑账号信息弹窗
  const handleCloseEditAccountModal = () => {
    setEditAccountModal(null);
  };

  // 保存账号信息（密码、备注）
  const handleSaveAccountInfo = () => {
    if (!editAccountModal) return;

    const { accountId, password, notes } = editAccountModal;

    setAccounts(prev => prev.map(account => {
      if (account.id !== accountId) return account;
      return {
        ...account,
        password: password.trim(),
        notes: notes.trim(),
      };
    }));

    toast.success('账号信息更新成功');
    handleCloseEditAccountModal();
  };

  // 验证角色信息表单
  const validateRoleForm = (sect: string, equipmentScore: number | undefined): boolean => {
    const errors: { sect?: string; equipmentScore?: string } = {};
    let isValid = true;

    if (!sect.trim()) {
      errors.sect = '请选择门派';
      isValid = false;
    }

    if (equipmentScore !== undefined && equipmentScore !== null) {
      if (equipmentScore < 0) {
        errors.equipmentScore = '装分不能为负数';
        isValid = false;
      }
      if (!Number.isInteger(equipmentScore)) {
        errors.equipmentScore = '装分必须为整数';
        isValid = false;
      }
    }

    setRoleFormErrors(errors);
    return isValid;
  };

  // 保存修改后的角色信息
  const handleSaveRoleInfo = () => {
    if (!editRoleModal) return;

    const { accountId, roleId, martial, equipmentScore } = editRoleModal;

    if (!validateRoleForm(martial, equipmentScore)) {
      return;
    }

    let updatedRole: Role | null = null;

    setAccounts(prev => prev.map(account => {
      if (account.id !== accountId) return account;

      const updatedRoles = account.roles.map(role => {
        if (role.id !== roleId) return role;
        const newRole = {
          ...role,
          martial: martial.trim(),
          equipmentScore: equipmentScore !== undefined && equipmentScore !== null ? equipmentScore : undefined
        };
        updatedRole = newRole;
        return newRole;
      });

      return {
        ...account,
        roles: sortRoles(updatedRoles)
      };
    }));

    // 落库保存
    if (updatedRole) {
      db.saveRoleStructured(updatedRole).catch(error => {
        console.error('保存角色信息到数据库失败:', error);
        toast.error('保存到数据库失败，修改可能在刷新后丢失');
      });
    }

    toast.success('角色信息更新成功');
    handleCloseEditRoleModal();
  };

  // 处理装分输入变化
  const handleEquipmentScoreChange = (value: string) => {
    if (!editRoleModal) return;

    const numValue = value === '' ? undefined : parseInt(value, 10);
    if (value !== '' && (isNaN(numValue!) || numValue! < 0)) {
      setRoleFormErrors(prev => ({ ...prev, equipmentScore: '请输入有效的非负整数' }));
    } else {
      setRoleFormErrors(prev => ({ ...prev, equipmentScore: undefined }));
    }

    setEditRoleModal(prev => prev ? { ...prev, equipmentScore: numValue } : null);
  };

  // 切换角色可见性
  const handleToggleVisibility = async (roleId: string, instanceType: string, currentVisible: boolean) => {
    const newVisible = !currentVisible;

    // 乐观更新 UI
    setAccounts(prev => prev.map(account => ({
      ...account,
      roles: account.roles.map(role => {
        if (role.id === roleId) {
          return {
            ...role,
            visibility: {
              ...role.visibility,
              [instanceType]: newVisible
            }
          };
        }
        return role;
      })
    })));

    // 保存到数据库
    try {
      await db.saveRoleVisibility(roleId, instanceType, newVisible);
    } catch (error) {
      console.error('保存可见性失败:', error);
      toast.error('保存失败');
      // 回滚 UI
      setAccounts(prev => prev.map(account => ({
        ...account,
        roles: account.roles.map(role => {
          if (role.id === roleId) {
            return {
              ...role,
              visibility: {
                ...role.visibility,
                [instanceType]: currentVisible
              }
            };
          }
          return role;
        })
      })));
    }
  };



  // 导入本地角色成功后的刷新回调
  const handleImportedRoles = async () => {
    try {
      const accountsFromDb = await db.getAccounts();
      // 读到空列表时不覆盖现有状态：db.getAccounts() 失败时返回 []，
      // 与「确实没有账号」无法区分，直接覆盖会让界面误显示账号全没了。
      if (accountsFromDb.length === 0) {
        console.warn('[AccountManager] 导入后读到空账号列表，保留当前状态');
        return;
      }
      setAccounts(accountsFromDb);
    } catch (error) {
      console.error('[AccountManager] 导入后刷新账号失败:', error);
      toast.error('导入成功，但刷新账号列表失败，请手动刷新');
    }
  };

  // 打开导入本地角色弹窗
  const handleOpenImportRolesModal = () => {
    if (!appConfig?.gameDirectory) {
      toast.error('请先在配置页面设置游戏目录');
      return;
    }
    setIsImportRolesModalOpen(true);
  };

  const handleAddAccountSubmit = async (data: { accountName: string; type: AccountType; password?: string; notes?: string }) => {
    const account: Account = {
      id: await db.generateDeterministicUUID(`account:${data.accountName}`),
      accountName: data.accountName,
      type: data.type,
      username: data.accountName,
      password: data.password || '',
      notes: data.notes || '',
      roles: []
    };

    setAccounts(prev => [...prev, account]);
    toast.success('成功添加账号');
  };

  const handleAddRoleSubmit = async (data: {
    name: string;
    server: string;
    region: string;
    martial: string;
    equipmentScore?: number;
    isClient: boolean;
  }) => {
    if (!addingRoleToAccountId) return;

    const targetAccount = dedupedAccounts.find(a => a.id === addingRoleToAccountId);
    if (!targetAccount) return;

    const role: Role = {
      id: await db.generateDeterministicUUID(`role:${targetAccount.accountName}:${data.name}:${data.region}:${data.server}`),
      name: data.name,
      server: data.server,
      region: data.region,
      martial: data.martial,
      isClient: data.isClient,
      equipmentScore: data.equipmentScore
    };

    setAccounts(prev => prev.map(account => {
      if (account.id === addingRoleToAccountId) {
        return {
          ...account,
          roles: sortRoles([...account.roles, role])
        };
      }
      return account;
    }));

    toast.success('成功添加角色');
  };

  // 显示删除账号确认对话框
  const handleDeleteAccountClick = (id: string) => {
    setAccountDeleteDirectoryChecked(false);
    setConfirmDeleteAccountId(id);
  };

  const handleDeleteAccountConfirm = async () => {
    if (!pendingDeleteAccount || isDeleting) return;

    const gameDirectory = accountDeleteDirectoryChecked ? getConfiguredGameDirectory() : null;
    if (accountDeleteDirectoryChecked && !gameDirectory) return;

    setIsDeleting(true);
    try {
      if (gameDirectory) {
        await deleteAccountDirectory(gameDirectory, pendingDeleteAccount.accountName);
      }

      // 先落库再改 UI：自动保存默认不删行（allow_delete=false），
      // 必须显式调用结构化删除命令，否则界面删了、库里还在。
      await db.deleteAccountStructured(pendingDeleteAccount.id);

      setAccounts(prev => prev.filter(account => account.id !== pendingDeleteAccount.id));
      setSelectedAccounts(prev => {
        const next = new Set(prev);
        next.delete(pendingDeleteAccount.id);
        return next;
      });
      setExpandedAccountIds(prev => {
        const next = new Set(prev);
        next.delete(pendingDeleteAccount.id);
        return next;
      });
      setIsAllSelected(false);
      setConfirmDeleteAccountId(null);
      toast.success(accountDeleteDirectoryChecked ? '\u6210\u529f\u5220\u9664\u8d26\u53f7\u53ca\u5bf9\u5e94\u76ee\u5f55' : '\u6210\u529f\u5220\u9664\u8d26\u53f7');
    } catch (error) {
      console.error('Failed to delete account directory:', error);
      toast.error(`\u76ee\u5f55\u5220\u9664\u5931\u8d25\uff0c\u672a\u5220\u9664\u8d26\u53f7: ${getErrorMessage(error)}`);
    } finally {
      setIsDeleting(false);
    }
  };

  const handleDeleteAccountCancel = () => {
    setConfirmDeleteAccountId(null);
    setAccountDeleteDirectoryChecked(true);
  };

  const togglePasswordVisibility = (id: string) => {
    const newSet = new Set(visiblePasswords);
    if (newSet.has(id)) newSet.delete(id);
    else newSet.add(id);
    setVisiblePasswords(newSet);
  };

  const copyPassword = (password: string | undefined, accountId: string) => {
    if (!password) return;
    navigator.clipboard.writeText(password)
      .then(() => {
        setCopySuccess(accountId);
        setTimeout(() => setCopySuccess(null), 2000);
      })
      .catch(err => {
        console.error('复制密码失败:', err);
      });
  };

  const copyUsername = (username: string, accountId: string) => {
    if (!username) return;
    navigator.clipboard.writeText(username)
      .then(() => {
        setCopyUsernameSuccess(accountId);
        setTimeout(() => setCopyUsernameSuccess(null), 2000);
      })
      .catch(err => {
        console.error('复制账号失败:', err);
      });
  };

  const handleDeleteRoleClick = (accountId: string, roleId: string) => {
    setRoleDeleteDirectoryChecked(false);
    setConfirmDeleteRole({ accountId, roleId });
  };

  const handleDeleteRoleConfirm = async () => {
    if (!pendingDeleteRole || isDeleting) return;

    const gameDirectory = roleDeleteDirectoryChecked ? getConfiguredGameDirectory() : null;
    if (roleDeleteDirectoryChecked && !gameDirectory) return;

    setIsDeleting(true);
    try {
      if (gameDirectory) {
        await deleteRoleDirectory(gameDirectory, pendingDeleteRole.account.accountName, pendingDeleteRole.role);
      }

      // 先落库再改 UI：自动保存默认不删行（allow_delete=false），
      // 必须显式调用结构化删除命令，否则界面删了、库里还在。
      await db.deleteRoleStructured(pendingDeleteRole.role.id);

      setAccounts(prev => prev.map(account => {
        if (account.id === pendingDeleteRole.account.id) {
          return {
            ...account,
            roles: account.roles.filter(role => role.id !== pendingDeleteRole.role.id)
          };
        }
        return account;
      }));
      setConfirmDeleteRole(null);
      toast.success(roleDeleteDirectoryChecked ? '\u6210\u529f\u5220\u9664\u89d2\u8272\u53ca\u5bf9\u5e94\u76ee\u5f55' : '\u6210\u529f\u5220\u9664\u89d2\u8272');
    } catch (error) {
      console.error('Failed to delete role directory:', error);
      toast.error(`\u76ee\u5f55\u5220\u9664\u5931\u8d25\uff0c\u672a\u5220\u9664\u89d2\u8272: ${getErrorMessage(error)}`);
    } finally {
      setIsDeleting(false);
    }
  };

  const handleDeleteRoleCancel = () => {
    setConfirmDeleteRole(null);
    setRoleDeleteDirectoryChecked(true);
  };

  useEffect(() => {
    if (!isAccountDragActive) {
      return;
    }

    const previousUserSelect = document.body.style.userSelect;
    const previousCursor = document.body.style.cursor;
    document.body.style.userSelect = 'none';
    document.body.style.cursor = 'grabbing';

    return () => {
      document.body.style.userSelect = previousUserSelect;
      document.body.style.cursor = previousCursor;
    };
  }, [isAccountDragActive]);

  useLayoutEffect(() => {
    const nextPositions = new Map<string, number>();

    filteredAccounts.forEach(account => {
      const cardElement = accountCardRefs.current.get(account.id);
      if (!cardElement) {
        return;
      }

      const isDraggedCard = isAccountDragActiveRef.current && draggedAccountIdRef.current === account.id;
      const currentRectTop = cardElement.getBoundingClientRect().top;
      const currentTop = isDraggedCard ? currentRectTop - dragOffsetYRef.current : currentRectTop;
      nextPositions.set(account.id, currentTop);

      if (isDraggedCard) {
        return;
      }

      const previousTop = previousAccountPositions.current.get(account.id);
      if (previousTop === undefined) {
        return;
      }

      const deltaY = previousTop - currentTop;
      if (Math.abs(deltaY) < 1) {
        return;
      }

      cardElement.style.transition = 'none';
      cardElement.style.transform = `translate3d(0, ${deltaY}px, 0)`;

      requestAnimationFrame(() => {
        const duration = getAccountReorderAnimationDuration(deltaY);
        cardElement.style.transition = `transform ${duration}ms ${ACCOUNT_REORDER_EASING}`;
        cardElement.style.transform = '';
      });
    });

    previousAccountPositions.current = nextPositions;

    const latestPointer = latestDragPointerRef.current;
    if (isAccountDragActiveRef.current && latestPointer) {
      syncDraggedCardOffset(latestPointer.clientY);
    }
  }, [filteredAccounts]);

  const syncDraggedCardOffset = (clientY: number) => {
    const draggedId = draggedAccountIdRef.current;
    if (!draggedId) {
      return;
    }

    const draggedCard = accountCardRefs.current.get(draggedId);
    if (!draggedCard) {
      return;
    }

    const currentRectTop = draggedCard.getBoundingClientRect().top;
    const baseTop = currentRectTop - dragOffsetYRef.current;
    const nextOffsetY = clientY - baseTop - dragAnchorOffsetYRef.current;

    if (Math.abs(nextOffsetY - dragOffsetYRef.current) < 0.5) {
      return;
    }

    dragOffsetYRef.current = nextOffsetY;
    
    // 直接变异 DOM 以跳过 React 的重渲染（消除拖动顿挫感）
    draggedCard.style.transform = `translate3d(0, ${nextOffsetY}px, 0) scale(1.02)`;
  };

  const scheduleAccountDragFrame = () => {
    if (dragPreviewFrameRef.current !== null) {
      return;
    }

    dragPreviewFrameRef.current = requestAnimationFrame(() => {
      dragPreviewFrameRef.current = null;

      const pointer = pendingDragPointerRef.current;
      if (!pointer || !isAccountDragActiveRef.current) {
        return;
      }

      syncDraggedCardOffset(pointer.clientY);
      updateDragPreviewTarget(pointer.clientX, pointer.clientY);
    });
  };

  const resetAccountDragState = () => {
    const pendingDrag = pendingAccountDragRef.current;
    if (pendingDrag?.sourceElement.hasPointerCapture?.(pendingDrag.pointerId)) {
      pendingDrag.sourceElement.releasePointerCapture(pendingDrag.pointerId);
    }

    if (dragPreviewFrameRef.current !== null) {
      cancelAnimationFrame(dragPreviewFrameRef.current);
      dragPreviewFrameRef.current = null;
    }

    // 释放直接附加的 Transform，让其回推给正常布局或 FLIP 动画接管
    const draggedId = draggedAccountIdRef.current;
    if (draggedId) {
      const draggedCard = accountCardRefs.current.get(draggedId);
      if (draggedCard) {
        draggedCard.style.transform = '';
      }
    }

    pendingAccountDragRef.current = null;
    pendingDragPointerRef.current = null;
    latestDragPointerRef.current = null;
    dragPreviewAccountsRef.current = null;
    draggedAccountIdRef.current = null;
    dragOverAccountIdRef.current = null;
    isAccountDragActiveRef.current = false;
    dragAnchorOffsetYRef.current = 0;
    dragOffsetYRef.current = 0;

    setDragPreviewAccounts(null);
    setDraggedAccountId(null);
    setDragOverAccountId(null);
    setIsAccountDragActive(false);
  };

  const updateDragPreviewTarget = (clientX: number, clientY: number) => {
    const draggedId = draggedAccountIdRef.current;
    const currentPreview = dragPreviewAccountsRef.current;
    if (!draggedId || !currentPreview) {
      return;
    }

    const hoveredElement = document.elementFromPoint(clientX, clientY);
    const targetCard = hoveredElement instanceof HTMLElement
      ? hoveredElement.closest<HTMLElement>('[data-account-card-id]')
      : null;
    const targetAccountId = targetCard?.dataset.accountCardId;

    if (!targetAccountId || targetAccountId === draggedId || targetAccountId === dragOverAccountIdRef.current) {
      return;
    }

    const nextPreviewAccounts = reorderAccounts(currentPreview, draggedId, targetAccountId);
    dragPreviewAccountsRef.current = nextPreviewAccounts;
    dragOverAccountIdRef.current = targetAccountId;
    setDragPreviewAccounts(nextPreviewAccounts);
    setDragOverAccountId(targetAccountId);
  };

  const handleAccountHeaderPointerDown = (event: React.PointerEvent<HTMLDivElement>, accountId: string) => {
    if (event.button !== 0 || !canStartAccountDrag(event.target)) {
      return;
    }

    pendingAccountDragRef.current = {
      accountId,
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      anchorOffsetY: event.clientY - event.currentTarget.getBoundingClientRect().top,
      sourceElement: event.currentTarget,
    };

    pendingDragPointerRef.current = {
      clientX: event.clientX,
      clientY: event.clientY,
    };
    latestDragPointerRef.current = pendingDragPointerRef.current;
  };

  const handleAccountPointerMoveInternal = (event: AccountDragPointerPayload) => {
    const pendingDrag = pendingAccountDragRef.current;
    if (!pendingDrag || pendingDrag.pointerId !== event.pointerId) {
      return;
    }

    const nextPointerPosition = {
      clientX: event.clientX,
      clientY: event.clientY,
    };
    pendingDragPointerRef.current = nextPointerPosition;
    latestDragPointerRef.current = nextPointerPosition;

    const movedDistance = Math.hypot(event.clientX - pendingDrag.startX, event.clientY - pendingDrag.startY);

    if (!isAccountDragActiveRef.current) {
      if (movedDistance < ACCOUNT_DRAG_START_DISTANCE) {
        return;
      }

      const initialPreviewAccounts = [...latestAccountsRef.current];
      dragPreviewAccountsRef.current = initialPreviewAccounts;
      draggedAccountIdRef.current = pendingDrag.accountId;
      dragOverAccountIdRef.current = pendingDrag.accountId;
      isAccountDragActiveRef.current = true;
      dragAnchorOffsetYRef.current = pendingDrag.anchorOffsetY;
      dragOffsetYRef.current = 0;
      suppressNextAccountClickRef.current = true;

      setDragPreviewAccounts(initialPreviewAccounts);
      setDraggedAccountId(pendingDrag.accountId);
      setDragOverAccountId(pendingDrag.accountId);
      setIsAccountDragActive(true);
    }

    syncDraggedCardOffset(event.clientY);
    scheduleAccountDragFrame();
  };

  const finalizeAccountDrag = () => {
    const latestPointer = pendingDragPointerRef.current;
    if (isAccountDragActiveRef.current && latestPointer) {
      updateDragPreviewTarget(latestPointer.clientX, latestPointer.clientY);
    }

    const previewAccounts = dragPreviewAccountsRef.current;
    const currentAccounts = latestAccountsRef.current;
    const hasPreviewOrderChange = Array.isArray(previewAccounts)
      && previewAccounts.length === currentAccounts.length
      && previewAccounts.some((account, index) => account.id !== currentAccounts[index]?.id);

    if (isAccountDragActiveRef.current && previewAccounts && hasPreviewOrderChange) {
      latestSetAccountsRef.current(previewAccounts);
      if (!latestSearchTermRef.current.trim()) {
        toast.success('账号顺序已更新');
      } else {
        toast.success('已按当前拖拽结果更新账号顺序');
      }
    }

    resetAccountDragState();
  };

  const handleAccountPointerUpInternal = (event: AccountDragPointerPayload) => {
    const pendingDrag = pendingAccountDragRef.current;
    if (!pendingDrag || pendingDrag.pointerId !== event.pointerId) {
      return;
    }

    finalizeAccountDrag();
  };

  const handleAccountPointerCancelInternal = (event: AccountDragPointerPayload) => {
    const pendingDrag = pendingAccountDragRef.current;
    if (!pendingDrag || pendingDrag.pointerId !== event.pointerId) {
      return;
    }

    resetAccountDragState();
  };

  const handleAccountHeaderClick = (accountId: string) => {
    if (suppressNextAccountClickRef.current) {
      suppressNextAccountClickRef.current = false;
      return;
    }

    toggleAccountExpansion(accountId);
  };

  return (
    <div className="flex flex-col h-full gap-4">
      <div className="flex flex-col gap-4 flex-shrink-0">
        <div className="flex flex-col sm:flex-row justify-between items-start sm:items-center gap-4">
          <h2 className="text-xl font-bold text-main">账号管理</h2>
          <div className="flex items-center gap-2">
            {/* 导入本地角色按钮 */}
            {
              appConfig?.gameDirectory && (
                <button
                  onClick={handleOpenImportRolesModal}
                  className="bg-surface border border-base text-ds-success-strong hover:border-ds-success hover:text-ds-success-strong hover:bg-ds-success-soft active:scale-[0.98] px-3 py-1.5 rounded-lg flex items-center gap-2 transition-all text-sm font-medium shadow-sm"
                >
                  <Download className="w-4 h-4" />
                  <span>导入本地角色</span>
                </button>
              )
            }
          </div>
        </div>

        {/* 列表控制栏：全选与筛选、操作按钮 */}
        {
          dedupedAccounts.length > 0 && (
            <div className="flex flex-col gap-3 px-1 sm:flex-row sm:items-center sm:justify-between">
              <div className="flex flex-wrap items-center gap-4">
                {filteredAccounts.length > 0 ? (
                  <div className="flex items-center gap-2">
                    <input
                      type="checkbox"
                      checked={isAllSelected}
                      onChange={handleSelectAll}
                      className="w-4 h-4 text-primary border-base rounded focus:ring-primary cursor-pointer"
                    />
                    <label className="text-sm font-medium text-main cursor-pointer">
                      全选 ({filteredAccounts.length} 个账户)
                    </label>
                  </div>
                ) : (
                  <div className="flex items-center gap-2">
                    <input
                      type="checkbox"
                      checked={false}
                      disabled
                      className="w-4 h-4 text-primary border-base rounded cursor-not-allowed opacity-50"
                    />
                    <label className="text-sm font-medium text-muted">
                      全选 (0 个账户)
                    </label>
                  </div>
                )}

                {/* 账号类型筛选 */}
                <div className="flex items-center gap-1 bg-base rounded-lg p-0.5 border border-base">
                  <button
                    onClick={() => setAccountTypeFilter('all')}
                    className={`px-3 py-1.5 rounded-md text-xs font-medium transition-all ${
                      accountTypeFilter === 'all'
                        ? 'bg-surface text-primary shadow-sm'
                        : 'text-muted hover:text-main'
                    }`}
                  >
                    全部
                  </button>
                  <button
                    onClick={() => setAccountTypeFilter('own')}
                    className={`px-3 py-1.5 rounded-md text-xs font-medium transition-all ${
                      accountTypeFilter === 'own'
                        ? 'bg-surface text-primary shadow-sm'
                        : 'text-muted hover:text-main'
                    }`}
                  >
                    本人
                  </button>
                  <button
                    onClick={() => setAccountTypeFilter('client')}
                    className={`px-3 py-1.5 rounded-md text-xs font-medium transition-all ${
                      accountTypeFilter === 'client'
                        ? 'bg-surface text-primary shadow-sm'
                        : 'text-muted hover:text-main'
                    }`}
                  >
                    代清
                  </button>
                </div>
              </div>

              {/* 搜索框和操作按钮，靠右显示 */}
              <div className="flex flex-wrap items-center gap-2">
                {/* 搜索框 */}
                <div className="relative">
                  <Search className="w-4 h-4 absolute left-3 top-1/2 -translate-y-1/2 text-muted" />
                  <input
                    type="text"
                    data-page-search-input="true"
                    placeholder="搜索账号或角色"
                    value={searchTerm}
                    onChange={e => handleSearchChange(e.target.value)}
                    className="pl-9 pr-8 py-1.5 w-48 bg-surface border border-base rounded-lg text-sm focus:outline-none focus:ring-2 focus:ring-primary/20 focus:border-primary placeholder:text-muted text-main transition-all"
                  />
                  {searchTerm && (
                    <button
                      onClick={clearSearch}
                      className="absolute right-2 top-1/2 -translate-y-1/2 text-muted hover:text-primary p-1 rounded-md hover:bg-base/80 transition-colors"
                    >
                      <X className="w-3 h-3" />
                    </button>
                  )}
                </div>

                {/* 新增账号按钮 */}
                <button
                  onClick={() => setIsAddAccountModalOpen(true)}
                  className="bg-surface border border-base text-primary hover:border-primary hover:text-primary-hover hover:bg-primary/5 active:scale-[0.98] px-3 py-1.5 rounded-lg flex items-center gap-2 transition-all text-sm font-medium shadow-sm"
                >
                  <Plus className="w-4 h-4" /> 新增账号
                </button>

                {/* 批量删除按钮 - 始终显示，置灰逻辑 */}
                <button
                  onClick={handleBatchDeleteClick}
                  disabled={selectedAccounts.size === 0}
                  className={`px-3 py-1.5 rounded-lg flex items-center gap-2 transition-all text-sm font-medium shadow-sm ${
                    selectedAccounts.size === 0
                      ? 'bg-surface text-muted/50 border border-base cursor-not-allowed opacity-50'
                      : 'bg-surface text-red-600 dark:text-red-400 border border-red-200 dark:border-red-900/60 hover:bg-red-50 dark:hover:bg-red-950/40 hover:border-red-300 dark:hover:border-red-800 active:scale-[0.98]'
                  }`}
                >
                  <Trash2 className="w-4 h-4" />
                  删除 {selectedAccounts.size > 0 && `(${selectedAccounts.size})`}
                </button>
              </div>
            </div>
          )
        }
      </div>



      {/* 无筛选结果提示 */}
      {
        filteredAccounts.length === 0 && dedupedAccounts.length > 0 && (
          <div className="bg-surface rounded-xl shadow-sm border border-base p-8 text-center">
            <Search className="w-12 h-12 text-muted/30 mx-auto mb-3" />
            <p className="text-muted mb-2">未找到匹配的结果</p>
            <p className="text-sm text-muted/80">
              {accountTypeFilter !== 'all' && (
                <>
                  已筛选{accountTypeFilter === 'own' ? '本人' : '代清'}账号
                  {searchTerm && (
                    <>
                      ，搜索 "<span className="font-medium text-main">{searchTerm}</span>"
                    </>
                  )}
                </>
              )}
              {accountTypeFilter === 'all' && searchTerm && (
                <>
                  搜索关键词: <span className="font-medium text-main">"{searchTerm}"</span>
                </>
              )}
            </p>
            <button
              onClick={() => {
                if (accountTypeFilter !== 'all') {
                  setAccountTypeFilter('all');
                }
                if (searchTerm) {
                  clearSearch();
                }
              }}
              className="mt-4 px-4 py-2 bg-surface border border-base hover:border-primary hover:text-primary hover:bg-base/50 active:scale-[0.98] rounded-lg transition-all text-sm font-medium"
            >
              {accountTypeFilter !== 'all' && searchTerm ? '清除筛选和搜索' : accountTypeFilter !== 'all' ? '清除筛选' : '清除搜索'}
            </button>
          </div>
        )
      }

      <div className="space-y-6 flex-1 min-h-0 overflow-y-auto pr-1">
        {filteredAccounts.map(account => {
          const isExpanded = expandedAccountIds.has(account.id);
          const isDragging = isAccountDragActive && draggedAccountId === account.id;
          const isDragTarget = isAccountDragActive && dragOverAccountId === account.id && draggedAccountId !== account.id;

          const cardStyle: React.CSSProperties | undefined = isDragging
            ? {
              transformOrigin: 'top center',
              transition: `background-color 180ms ${ACCOUNT_DRAG_SURFACE_EASING}, border-color 180ms ${ACCOUNT_DRAG_SURFACE_EASING}, box-shadow 180ms ${ACCOUNT_DRAG_SURFACE_EASING}, opacity 180ms ${ACCOUNT_DRAG_SURFACE_EASING}, backdrop-filter 180ms ${ACCOUNT_DRAG_SURFACE_EASING}`,
              willChange: 'transform',
              pointerEvents: 'none',
              zIndex: 30,
            }
            : undefined;
          return (
            <div
              key={account.id}
              data-account-card-id={account.id}
              ref={node => {
                if (node) {
                  accountCardRefs.current.set(account.id, node);
                } else {
                  accountCardRefs.current.delete(account.id);
                }
              }}
              style={cardStyle}
              className={`relative bg-surface rounded-lg border transition-[background-color,border-color,box-shadow,opacity,backdrop-filter] duration-200 ease-out ${isExpanded ? 'ring-1 ring-primary/20 shadow-sm' : 'hover:border-primary/30'} ${account.disabled ? 'opacity-60' : ''} ${isDragging ? 'z-30 border-primary/40 bg-white/90 dark:bg-slate-800/90 backdrop-blur-sm shadow-ds-stack' : 'border-base'} ${isDragTarget ? '' : ''}`}
            >
              {/* 可点击的头部区域 */}
              <div
                className={`flex items-center justify-between p-4 select-none transition-colors ${isDragging ? 'cursor-grabbing' : 'cursor-grab'} ${isExpanded ? 'bg-base/50' : 'hover:bg-base/30'}`}
                onClick={() => handleAccountHeaderClick(account.id)}
                onPointerDown={(event) => handleAccountHeaderPointerDown(event, account.id)}
              >
                <div className="flex items-center gap-3 overflow-hidden">
                  {/* 展开/折叠图标 */}
                  <div className="text-muted shrink-0 transition-transform duration-200">
                    {isExpanded ? <ChevronDown className="w-4 h-4" /> : <ChevronRight className="w-4 h-4" />}
                  </div>

                  {/* 复选框 - 阻止冒泡 */}
                  <div onClick={e => e.stopPropagation()} className="flex items-center" data-no-account-drag="true">
                    <input
                      type="checkbox"
                      checked={selectedAccounts.has(account.id)}
                      onChange={() => handleSelectAccount(account.id)}
                      className="w-4 h-4 text-primary border-base rounded focus:ring-primary cursor-pointer"
                    />
                  </div>

                  {/* 账号类型图标 */}
                  <span className={`p-2 rounded-xl shrink-0 border ${account.type === AccountType.OWN ? 'bg-primary/5 text-primary border-primary/10' : 'bg-ds-success-soft text-ds-success-strong border-ds-success-soft'}`}>
                    {account.type === AccountType.OWN ? <User size={16} /> : <UserCheck size={16} />}
                  </span>

                  {/* 账号信息概要 */}
                  <div className="min-w-0 flex flex-col">
                    <div className="flex items-center gap-2 min-w-0">
                      <h3 className={`text-[1rem] font-semibold text-main truncate ${account.disabled ? 'line-through text-muted' : ''}`}>{account.accountName}</h3>
                      {account.type === AccountType.CLIENT && (
                        <span className="text-[10px] font-medium text-ds-success-strong bg-ds-success-soft px-1.5 py-0.5 rounded-full border border-ds-success-soft shrink-0">代清</span>
                      )}
                      {account.disabled && (
                        <span className="text-[10px] font-medium text-ds-warning-strong bg-ds-warning-soft px-1.5 py-0.5 rounded-full border border-ds-warning-soft shrink-0">已禁用</span>
                      )}
                      <button
                        onClick={(e) => {
                          e.stopPropagation();
                          copyUsername(account.username || account.accountName, account.id);
                        }}
                        data-no-account-drag="true"
                        className={`p-1.5 rounded-lg transition-colors shrink-0 ${copyUsernameSuccess === account.id ? 'text-ds-success-strong bg-ds-success-soft' : 'text-muted/60 hover:text-primary hover:bg-base'}`}
                        title="复制账号"
                      >
                        {copyUsernameSuccess === account.id ? <Check size={14} /> : <Clipboard size={14} />}
                      </button>
                      {account.password && (
                        <button
                          onClick={(e) => {
                            e.stopPropagation();
                            copyPassword(account.password!, account.id);
                          }}
                          data-no-account-drag="true"
                          className={`p-1.5 rounded-lg transition-colors shrink-0 ${copySuccess === account.id ? 'text-ds-success-strong bg-ds-success-soft' : 'text-muted/60 hover:text-primary hover:bg-base'}`}
                          title="复制密码"
                        >
                          {copySuccess === account.id ? <Check size={14} /> : <Key size={14} />}
                        </button>
                      )}
                    </div>
                    <div className="flex items-center gap-1.5 mt-1 min-w-0 text-xs text-muted">
                      <span className="shrink-0">{Array.isArray(account.roles) ? account.roles.length : 0} 个角色</span>
                      {account.notes?.trim() && (
                        <>
                          <span className="text-muted/50 shrink-0">·</span>
                          <span className="truncate text-ds-success-strong">备注：{account.notes.trim()}</span>
                        </>
                      )}
                    </div>
                  </div>
                </div>

                {/* 操作按钮区域 - 阻止冒泡 */}
                <div className="flex gap-1 shrink-0 ml-2" onClick={e => e.stopPropagation()} data-no-account-drag="true">
                  <button
                    onClick={() => handleOpenEditAccountModal(account)}
                    className="p-2 rounded-xl text-muted hover:text-primary hover:bg-base/80 active:scale-95 transition-all duration-200"
                    title="编辑账号信息"
                  >
                    <Pencil size={16} />
                  </button>
                  <button
                    onClick={() => {
                      setAccounts(prev => prev.map(a => {
                        if (a.id === account.id) {
                          return {
                            ...a,
                            type: a.type === AccountType.CLIENT ? AccountType.OWN : AccountType.CLIENT
                          };
                        }
                        return a;
                      }));
                    }}
                    className={`p-2 rounded-xl transition-all active:scale-95 duration-200 ${account.type === AccountType.CLIENT ? 'text-ds-success-strong bg-ds-success-soft hover:bg-ds-success-soft' : 'text-muted hover:text-primary hover:bg-base/80'}`}
                    title={account.type === AccountType.CLIENT ? '取消代清' : '标记代清'}
                  >
                    {account.type === AccountType.CLIENT ? <UserCheck size={16} /> : <User size={16} />}
                  </button>
                  <button
                    onClick={() => {
                      setAccounts(prev => prev.map(a => {
                        if (a.id === account.id) {
                          return { ...a, disabled: !a.disabled };
                        }
                        return a;
                      }));
                    }}
                    className={`p-2 rounded-xl transition-all active:scale-95 duration-200 ${account.disabled ? 'text-ds-warning-strong bg-ds-warning-soft hover:bg-ds-warning-soft' : 'text-ds-success-strong bg-ds-success-soft hover:bg-ds-success-soft'}`}
                    title={account.disabled ? '启用账号' : '禁用账号'}
                  >
                    {account.disabled ? <XCircle size={16} /> : <CheckCircle2 size={16} />}
                  </button>
                  <button
                    onClick={() => handleDeleteAccountClick(account.id)}
                    className="p-2 rounded-xl text-muted hover:text-red-600 dark:hover:text-red-400 hover:bg-red-50 dark:hover:bg-red-950/40 active:scale-95 transition-all duration-200"
                  >
                    <Trash2 size={16} />
                  </button>
                </div>
              </div>

              {/* 折叠内容区域 */}
              {isExpanded && (
                <div className="p-4 border-t border-base animate-in slide-in-from-top-2 duration-200 fade-in cursor-default">
                  <div className="space-y-4">
                  {/* Roles Section */}
                  <div className="bg-surface rounded-xl border border-base p-4">
                    <div className="flex justify-between items-start gap-3 mb-4">
                      <div className="flex items-start gap-3 min-w-0">
                        <span className="w-9 h-9 rounded-xl bg-base/60 border border-base flex items-center justify-center shrink-0">
                          <User className="w-4 h-4 text-primary" />
                        </span>
                        <div className="min-w-0">
                          <h4 className="text-[1rem] font-semibold text-main">角色列表</h4>
                          <p className="text-xs text-muted mt-1">
                            共 {Array.isArray(account.roles) ? account.roles.length : 0} 个角色，可管理参与玩法和启用状态
                          </p>
                        </div>
                      </div>
                      <button
                        onClick={() => setAddingRoleToAccountId(account.id)}
                        className="flex items-center gap-1.5 bg-base/60 hover:bg-base border border-base hover:border-primary/50 text-main hover:text-primary px-3 py-2 rounded-lg transition-all active:scale-[0.98] text-sm font-medium shrink-0"
                      >
                        <Plus className="w-4 h-4" />
                        添加角色
                      </button>
                    </div>

                    <div className="space-y-3">
                      {!Array.isArray(account.roles) || account.roles.length === 0 ? (
                        <div className="text-center py-6 text-muted bg-base/30 rounded-lg border border-dashed border-base">
                          <p className="flex items-center justify-center gap-2">
                            <User className="w-5 h-5" />
                            暂无角色，点击上方按钮添加
                          </p>
                        </div>
                      ) : (
                        <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
                          {account.roles.map(role => (
                            <div key={role.id} className={`bg-base/30 border border-base px-3.5 py-3 rounded-lg transition-colors ${role.disabled ? 'opacity-60' : 'hover:border-primary/30 hover:bg-base/50'}`}>
                              <div className="flex justify-between items-start gap-3">
                                <div className="min-w-0 flex-1">
                                  <div className="flex flex-wrap items-center gap-2">
                                    <span className={`text-sm font-medium text-main truncate ${role.disabled ? 'line-through text-muted' : ''}`}>
                                      {role.name}·{getBaseServerName(role.server)}
                                    </span>
                                    {role.martial && (
                                      <SectIcon sectName={role.martial} />
                                    )}
                                    {role.equipmentScore !== undefined && role.equipmentScore !== null && role.equipmentScore > 0 && (
                                      <button
                                        type="button"
                                        onClick={() => setEquipmentRole({ name: role.name, server: role.server })}
                                        className="text-[11px] bg-blue-50 dark:bg-blue-950/40 text-blue-700 dark:text-blue-300 border border-blue-100 dark:border-blue-900/60 px-2 py-0.5 rounded-md font-medium hover:bg-blue-100 dark:hover:bg-blue-950/70 active:scale-95 transition-all"
                                        title="查看该角色装备"
                                      >
                                        装分 {role.equipmentScore.toLocaleString()}
                                      </button>
                                    )}
                                  </div>
                                  {role.disabled && (
                                    <p className="text-xs text-muted mt-2">
                                      该角色当前已禁用
                                    </p>
                                  )}
                                </div>
                                <div className="flex gap-1 shrink-0">
                                  <button
                                    onClick={() => setEquipmentRole({ name: role.name, server: role.server })}
                                    className="p-1.5 rounded-lg text-muted hover:text-primary transition-all duration-200 active:scale-95 hover:bg-surface"
                                    title="查看角色装备"
                                  >
                                    <Package size={15} />
                                  </button>
                                  <button
                                    onClick={() => {
                                      if (!appConfig?.gameDirectory) {
                                        toast.error('请先在配置页面设置游戏目录');
                                        return;
                                      }
                                      setCharSyncSourceRole({ name: role.name, server: role.server });
                                    }}
                                    className="p-1.5 rounded-lg text-muted hover:text-primary transition-all duration-200 active:scale-95 hover:bg-surface"
                                    title="跨角色设置同步（以此角色为源）"
                                  >
                                    <ArrowLeftRight size={15} />
                                  </button>
                                  <button
                                    onClick={() => handleOpenEditRoleModal(account.id, role)}
                                    className="p-1.5 rounded-lg text-muted hover:text-primary transition-all duration-200 active:scale-95 hover:bg-surface"
                                    title="修改角色信息"
                                  >
                                    <Settings size={15} />
                                  </button>
                                  <button
                                    onClick={() => {
                                      setAccounts(prev => prev.map(a => {
                                        if (a.id === account.id) {
                                          return {
                                            ...a,
                                            roles: a.roles.map(r => {
                                              if (r.id === role.id) {
                                                return { ...r, disabled: !r.disabled };
                                              }
                                              return r;
                                            })
                                          };
                                        }
                                        return a;
                                      }));
                                    }}
                                    className={`p-1.5 rounded-lg transition-all active:scale-95 duration-200 ${role.disabled ? 'text-ds-warning-strong bg-ds-warning-soft hover:bg-ds-warning-soft' : 'text-ds-success-strong bg-ds-success-soft hover:bg-ds-success-soft'}`}
                                    title={role.disabled ? '启用角色' : '禁用角色'}
                                  >
                                    {role.disabled ? <XCircle size={15} /> : <CheckCircle2 size={15} />}
                                  </button>
                                  <button
                                    onClick={() => handleDeleteRoleClick(account.id, role.id)}
                                    className="p-1.5 rounded-lg text-muted hover:text-red-600 dark:hover:text-red-400 hover:bg-red-50 dark:hover:bg-red-950/40 active:scale-95 transition-all duration-200"
                                    title="删除角色"
                                  >
                                    <Trash2 size={15} />
                                  </button>
                                </div>
                              </div>

                              <div className="mt-3 pt-3 border-t border-base/80 flex items-start gap-3">
                                <span className="text-xs font-medium text-muted shrink-0 pt-1">
                                  玩法
                                </span>
                                <div className="flex flex-wrap gap-2 flex-1">
                                  {instanceTypes.map(type => {
                                    const isVisible = role.visibility?.[type.type] !== false;
                                    const displayName = type.name === '团队副本' ? '副本' : type.name === '试炼之地' ? '试炼' : type.name;
                                    return (
                                      <button
                                        key={type.id}
                                        onClick={() => !role.disabled && handleToggleVisibility(role.id, type.type, isVisible)}
                                        disabled={role.disabled}
                                        className={`px-2.5 py-1 text-[11px] font-medium rounded-md border cursor-pointer transition-all min-w-[58px] text-center ${role.disabled
                                          ? 'bg-base text-muted border-base opacity-40 cursor-not-allowed'
                                          : isVisible
                                            ? 'bg-ds-success-soft text-ds-success-strong border-ds-success-soft dark:bg-ds-success-soft/30 dark:text-ds-success-strong dark:border-ds-success-soft'
                                            : 'bg-base/60 text-muted border-base hover:bg-base/80'
                                          }`}
                                        title={isVisible ? `在${type.name}中显示 (点击隐藏)` : `在${type.name}中隐藏 (点击显示)`}
                                      >
                                        {displayName}
                                      </button>
                                    );
                                  })}
                                </div>
                              </div>
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  </div>
                  </div>
                </div>
              )}
            </div>
          );
        })}
      </div>

      {/* Batch Delete Confirmation Dialog */}
      {
        showBatchDeleteConfirm && (
          <div className="fixed inset-0 bg-ds-scrim backdrop-blur-sm flex items-center justify-center z-50">
            <div className="bg-surface p-6 rounded-lg shadow-ds-modal border border-base max-w-sm w-full mx-4">
              <h3 className="text-lg font-semibold text-main mb-4">{'\u786e\u8ba4\u5220\u9664'}</h3>
              <p className="text-muted mb-4">{'\u786e\u8ba4\u5220\u9664\u9009\u4e2d\u7684 '}{selectedAccounts.size}{' \u4e2a\u8d26\u53f7\uff1f\u5173\u8054\u7684\u89d2\u8272\u548c\u526f\u672c\u8bb0\u5f55\u4e0d\u4f1a\u88ab\u5220\u9664\u3002'}</p>
              <label className="mb-6 flex items-start gap-3 rounded-lg border border-base bg-base/40 px-3 py-2 text-sm text-main">
                <input
                  type="checkbox"
                  checked={batchDeleteDirectoryChecked}
                  onChange={(event) => setBatchDeleteDirectoryChecked(event.target.checked)}
                  disabled={isDeleting}
                  className="mt-0.5 h-4 w-4 rounded border-base text-primary focus:ring-primary disabled:cursor-not-allowed"
                />
                <span>{'\u540c\u65f6\u5220\u9664\u5bf9\u5e94\u8d26\u53f7\u76ee\u5f55'}</span>
              </label>
              <div className="flex justify-end gap-3">
                <button
                  onClick={handleBatchDeleteCancel}
                  disabled={isDeleting}
                  className="px-4 py-2 bg-surface hover:bg-base border border-base text-main hover:border-primary hover:text-primary active:scale-[0.98] rounded-lg transition-all duration-200 font-medium disabled:opacity-60 disabled:cursor-not-allowed"
                >
                  {'\u53d6\u6d88'}
                </button>
                <button
                  onClick={handleBatchDeleteConfirm}
                  disabled={isDeleting}
                  className="px-4 py-2 bg-red-600 hover:bg-red-700 text-white shadow-sm hover:shadow active:scale-[0.98] rounded-lg transition-all duration-200 font-medium disabled:opacity-60 disabled:cursor-not-allowed flex items-center gap-2"
                >
                  {isDeleting && <Loader2 className="w-4 h-4 animate-spin" />}
                  {isDeleting ? '\u5220\u9664\u4e2d...' : '\u786e\u5b9a'}
                </button>
              </div>
            </div>
          </div>
        )
      }

      {/* Single Account Delete Confirmation Dialog */}
      {
        pendingDeleteAccount && (
          <div className="fixed inset-0 bg-ds-scrim backdrop-blur-sm flex items-center justify-center z-50">
            <div className="bg-surface p-6 rounded-lg shadow-ds-modal border border-base max-w-sm w-full mx-4">
              <h3 className="text-lg font-semibold text-main mb-4">{'\u786e\u8ba4\u5220\u9664'}</h3>
              <p className="text-muted mb-4">{'\u786e\u8ba4\u5220\u9664\u8d26\u53f7\u201c'}{pendingDeleteAccount.accountName}{'\u201d\uff1f\u5173\u8054\u7684\u89d2\u8272\u548c\u526f\u672c\u8bb0\u5f55\u4e0d\u4f1a\u88ab\u5220\u9664\u3002'}</p>
              <label className="mb-6 flex items-start gap-3 rounded-lg border border-base bg-base/40 px-3 py-2 text-sm text-main">
                <input
                  type="checkbox"
                  checked={accountDeleteDirectoryChecked}
                  onChange={(event) => setAccountDeleteDirectoryChecked(event.target.checked)}
                  disabled={isDeleting}
                  className="mt-0.5 h-4 w-4 rounded border-base text-primary focus:ring-primary disabled:cursor-not-allowed"
                />
                <span>{'\u540c\u65f6\u5220\u9664\u5bf9\u5e94\u8d26\u53f7\u76ee\u5f55'}</span>
              </label>
              <div className="flex justify-end gap-3">
                <button
                  onClick={handleDeleteAccountCancel}
                  disabled={isDeleting}
                  className="px-4 py-2 bg-surface hover:bg-base border border-base text-main hover:border-primary hover:text-primary active:scale-[0.98] rounded-lg transition-all duration-200 font-medium disabled:opacity-60 disabled:cursor-not-allowed"
                >
                  {'\u53d6\u6d88'}
                </button>
                <button
                  onClick={handleDeleteAccountConfirm}
                  disabled={isDeleting}
                  className="px-4 py-2 bg-red-600 hover:bg-red-700 text-white shadow-sm hover:shadow active:scale-[0.98] rounded-lg transition-all duration-200 font-medium disabled:opacity-60 disabled:cursor-not-allowed flex items-center gap-2"
                >
                  {isDeleting && <Loader2 className="w-4 h-4 animate-spin" />}
                  {isDeleting ? '\u5220\u9664\u4e2d...' : '\u786e\u5b9a'}
                </button>
              </div>
            </div>
          </div>
        )
      }

      {/* Single Role Delete Confirmation Dialog */}
      {
        pendingDeleteRole && (
          <div className="fixed inset-0 bg-ds-scrim backdrop-blur-sm flex items-center justify-center z-50">
            <div className="bg-surface p-6 rounded-lg shadow-ds-modal border border-base max-w-sm w-full mx-4">
              <h3 className="text-lg font-semibold text-main mb-4">{'\u786e\u8ba4\u5220\u9664'}</h3>
              <p className="text-muted mb-4">{'\u786e\u8ba4\u5220\u9664\u89d2\u8272\u201c'}{pendingDeleteRole.role.name}{'\u201d\uff1f\u8be5\u64cd\u4f5c\u4e0d\u4f1a\u5220\u9664\u526f\u672c\u8bb0\u5f55\u3002'}</p>
              <label className="mb-6 flex items-start gap-3 rounded-lg border border-base bg-base/40 px-3 py-2 text-sm text-main">
                <input
                  type="checkbox"
                  checked={roleDeleteDirectoryChecked}
                  onChange={(event) => setRoleDeleteDirectoryChecked(event.target.checked)}
                  disabled={isDeleting}
                  className="mt-0.5 h-4 w-4 rounded border-base text-primary focus:ring-primary disabled:cursor-not-allowed"
                />
                <span>{'\u540c\u65f6\u5220\u9664\u5bf9\u5e94\u89d2\u8272\u76ee\u5f55'}</span>
              </label>
              <div className="flex justify-end gap-3">
                <button
                  onClick={handleDeleteRoleCancel}
                  disabled={isDeleting}
                  className="px-4 py-2 bg-surface hover:bg-base border border-base text-main hover:border-primary hover:text-primary active:scale-[0.98] rounded-lg transition-all duration-200 font-medium disabled:opacity-60 disabled:cursor-not-allowed"
                >
                  {'\u53d6\u6d88'}
                </button>
                <button
                  onClick={handleDeleteRoleConfirm}
                  disabled={isDeleting}
                  className="px-4 py-2 bg-red-600 hover:bg-red-700 text-white shadow-sm hover:shadow active:scale-[0.98] rounded-lg transition-all duration-200 font-medium disabled:opacity-60 disabled:cursor-not-allowed flex items-center gap-2"
                >
                  {isDeleting && <Loader2 className="w-4 h-4 animate-spin" />}
                  {isDeleting ? '\u5220\u9664\u4e2d...' : '\u786e\u5b9a'}
                </button>
              </div>
            </div>
          </div>
        )
      }

      {/* Edit Role Info Modal */}
      {editRoleModal && editRoleModal.open && createPortal(
        <div
          className="fixed inset-0 bg-ds-scrim backdrop-blur-sm flex items-center justify-center z-[100] overflow-hidden"
          onClick={handleCloseEditRoleModal}
        >
          <div
            className="bg-surface p-6 rounded-xl shadow-ds-modal border border-base max-w-md w-full mx-4 animate-in fade-in zoom-in-95 duration-200"
            onClick={e => e.stopPropagation()}
          >
            <h3 className="text-lg font-semibold text-main mb-4">修改角色信息</h3>

            <div className="space-y-4">
              {/* 心法选择 */}
              <div>
                <label className="block text-sm font-medium text-main mb-1">
                  心法 <span className="text-red-500">*</span>
                </label>
                <SectSelect
                  value={editRoleModal.martial}
                  onChange={(martial) => {
                    setEditRoleModal(prev => prev ? { ...prev, martial } : null);
                    if (martial.trim()) {
                      setRoleFormErrors(prev => ({ ...prev, sect: undefined }));
                    }
                  }}
                  placeholder="请选择心法"
                  error={roleFormErrors.sect}
                />
              </div>

              {/* 装分输入 */}
              <div>
                <label className="block text-sm font-medium text-main mb-1">
                  装分
                </label>
                <input
                  type="number"
                  min="0"
                  className={`w-full px-3 py-2 border rounded-lg text-main focus:ring-1 focus:ring-primary focus:border-primary transition-all ${roleFormErrors.equipmentScore ? 'border-red-500 bg-surface dark:border-red-500 dark:bg-red-950/30' : 'border-base bg-base'
                    }`}
                  value={editRoleModal.equipmentScore === undefined ? '' : editRoleModal.equipmentScore}
                  onChange={(e) => handleEquipmentScoreChange(e.target.value)}
                  placeholder="请输入装备分数"
                />
                {roleFormErrors.equipmentScore ? (
                  <p className="text-xs text-red-500 mt-1">{roleFormErrors.equipmentScore}</p>
                ) : (
                  <p className="text-xs text-muted mt-1">留空表示不设置装分</p>
                )}
              </div>
            </div>

            <div className="flex justify-end gap-3 mt-6 pt-4 border-t border-border">
              <button
                onClick={handleCloseEditRoleModal}
                className="px-4 py-2 bg-surface hover:bg-base border border-base text-main hover:border-primary hover:text-primary active:scale-[0.98] rounded-lg transition-all duration-200 font-medium"
              >
                取消
              </button>
              <button
                onClick={handleSaveRoleInfo}
                className="px-4 py-2 bg-primary hover:bg-primary-hover text-white shadow-sm hover:shadow active:scale-[0.98] rounded-lg transition-all duration-200 font-medium"
              >
                保存
              </button>
            </div>
          </div>
        </div>,
        document.body
      )}

      {/* Edit Account Info Modal */}
      {editAccountModal && editAccountModal.open && createPortal(
        <div
          className="fixed inset-0 bg-ds-scrim backdrop-blur-sm flex items-center justify-center z-[100] overflow-hidden"
          onClick={handleCloseEditAccountModal}
        >
          <div
            className="bg-surface rounded-xl shadow-ds-modal border border-base max-w-md w-full mx-4 animate-in fade-in zoom-in-95 duration-200 overflow-hidden"
            onClick={e => e.stopPropagation()}
          >
            <div className="px-6 py-4 flex items-center justify-between border-b border-base">
              <div className="flex items-center gap-2 min-w-0">
                <Pencil className="w-5 h-5 text-primary shrink-0" />
                <h3 className="text-lg font-semibold text-main truncate">编辑账号信息</h3>
              </div>
              <button
                onClick={handleCloseEditAccountModal}
                className="text-muted hover:text-main hover:bg-base p-1.5 rounded-lg transition-colors shrink-0"
              >
                <X className="w-5 h-5" />
              </button>
            </div>

            <div className="p-6 space-y-5">
              {(() => {
                const editingAccount = dedupedAccounts.find(a => a.id === editAccountModal.accountId);
                return editingAccount ? (
                  <div className="text-sm text-muted bg-base/40 border border-base rounded-lg px-3 py-2 flex items-center gap-2 min-w-0">
                    <User className="w-4 h-4 text-primary shrink-0" />
                    <span className="truncate">{editingAccount.accountName}</span>
                    {editingAccount.type === AccountType.CLIENT && (
                      <span className="text-[10px] font-medium text-ds-success-strong bg-ds-success-soft px-1.5 py-0.5 rounded-full border border-ds-success-soft shrink-0">代清</span>
                    )}
                  </div>
                ) : null;
              })()}

              {/* 密码 */}
              <div className="space-y-1.5">
                <label className="block text-sm font-medium text-main ml-1">
                  游戏密码 <span className="text-xs font-normal text-muted ml-1">(本地加密存储)</span>
                </label>
                <div className="relative group">
                  <Key className="absolute left-3 top-1/2 -translate-y-1/2 w-4 h-4 text-muted group-focus-within:text-primary transition-colors" />
                  <input
                    type={visiblePasswords.has(editAccountModal.accountId) ? 'text' : 'password'}
                    value={editAccountModal.password}
                    onChange={(e) => {
                      const value = e.target.value;
                      setEditAccountModal(prev => prev ? { ...prev, password: value } : null);
                    }}
                    className="w-full pl-10 pr-10 py-2.5 bg-base border border-base rounded-lg focus:ring-1 focus:ring-primary focus:border-primary outline-none transition-all placeholder:text-muted text-main"
                    placeholder="可选"
                    autoFocus
                  />
                  <button
                    onClick={() => togglePasswordVisibility(editAccountModal.accountId)}
                    className="absolute right-2 top-1/2 -translate-y-1/2 p-1.5 text-muted hover:text-primary transition-colors active:scale-95 rounded-lg"
                    title={visiblePasswords.has(editAccountModal.accountId) ? '隐藏密码' : '显示密码'}
                  >
                    {visiblePasswords.has(editAccountModal.accountId) ? <EyeOff size={16} /> : <Eye size={16} />}
                  </button>
                </div>
              </div>

              {/* 备注 */}
              <div className="space-y-1.5">
                <label className="block text-sm font-medium text-main ml-1">
                  备注信息
                </label>
                <div className="relative group">
                  <FileText className="absolute left-3 top-3 w-4 h-4 text-muted group-focus-within:text-primary transition-colors" />
                  <textarea
                    value={editAccountModal.notes}
                    onChange={(e) => {
                      const value = e.target.value;
                      setEditAccountModal(prev => prev ? { ...prev, notes: value } : null);
                    }}
                    className="w-full pl-10 pr-4 py-2.5 bg-base border border-base rounded-lg focus:ring-1 focus:ring-primary focus:border-primary outline-none transition-all resize-none placeholder:text-muted text-main"
                    rows={3}
                    placeholder={(() => {
                      const acc = dedupedAccounts.find(a => a.id === editAccountModal.accountId);
                      return acc?.type === AccountType.CLIENT ? '可填写老板、代清要求等备注' : '可填写账号备注';
                    })()}
                  />
                </div>
              </div>
            </div>

            <div className="px-6 py-4 bg-base/50 flex justify-end gap-3 border-t border-base">
              <button
                onClick={handleCloseEditAccountModal}
                className="px-4 py-2 bg-surface hover:bg-base border border-base text-main hover:border-primary hover:text-primary active:scale-[0.98] rounded-lg transition-all duration-200 font-medium"
              >
                取消
              </button>
              <button
                onClick={handleSaveAccountInfo}
                className="px-4 py-2 bg-primary hover:bg-primary-hover text-white shadow-sm hover:shadow active:scale-[0.98] rounded-lg transition-all duration-200 font-medium"
              >
                保存
              </button>
            </div>
          </div>
        </div>,
        document.body
      )}



      {/* Add Account Modal */}
      < AddAccountModal
        isOpen={isAddAccountModalOpen}
        onClose={() => setIsAddAccountModalOpen(false)}
        onSubmit={handleAddAccountSubmit}
        existingAccountNames={dedupedAccounts.map(a => a.accountName)}
      />

      {/* Import Roles Modal */}
      <ImportRolesModal
        isOpen={isImportRolesModalOpen}
        onClose={() => setIsImportRolesModalOpen(false)}
        gameDirectory={appConfig?.gameDirectory || ''}
        onImported={handleImportedRoles}
      />

      {/* Add Role Modal */}
      < AddRoleModal
        isOpen={!!addingRoleToAccountId}
        onClose={() => setAddingRoleToAccountId(null)}
        onSubmit={handleAddRoleSubmit}
        accountTypeIsClient={
          addingRoleToAccountId
            ? dedupedAccounts.find(a => a.id === addingRoleToAccountId)?.type === AccountType.CLIENT
            : false
        }
      />

      {/* 跨角色设置同步弹窗（从角色卡片进入，该角色固定作为源角色） */}
      {charSyncSourceRole && appConfig?.gameDirectory && (
        <CharSyncModal
          isOpen={!!charSyncSourceRole}
          onClose={() => setCharSyncSourceRole(null)}
          gameDirectory={appConfig.gameDirectory}
          sourceRole={charSyncSourceRole}
          appAccounts={accounts}
        />
      )}

      {/* 角色装备详情弹窗（从角色卡片的「装分」标签或装备按钮进入） */}
      {equipmentRole && (
        <RoleEquipmentModal
          isOpen={!!equipmentRole}
          onClose={() => setEquipmentRole(null)}
          gameDirectory={appConfig?.gameDirectory || ''}
          roleName={equipmentRole.name}
          serverName={equipmentRole.server}
        />
      )}
    </div>
  );
};


