import { useCallback, useEffect, useRef, useState } from 'react';
import {
  getRoleEquipment,
  getRoleEquipmentIconUrls,
  type RoleEquipmentDetail,
} from '../services/equipmentLibrary';

export type RoleEquipmentStatus = 'idle' | 'loading' | 'success' | 'empty' | 'error';

export interface UseRoleEquipmentOptions {
  gameDirectory: string;
  roleName: string;
  serverName: string;
}

export interface UseRoleEquipmentResult {
  /** idle=未配置目录或缺少角色定位信息；loading=读取中；success/empty/error 为结果三态 */
  status: RoleEquipmentStatus;
  detail: RoleEquipmentDetail | null;
  /** 失败时的中文错误原文（「装备库中没有…」归为 empty，不保留为错误） */
  error: string | null;
  /** 按 jx3Id 索引的图标地址；图标反查独立更新，不阻塞 detail 渲染 */
  iconUrls: Record<string, string>;
  /** 点击「重新读取」时调用，会重新读取详情并重新反查图标 */
  refresh: () => void;
}

const EMPTY_ICON_URLS: Record<string, string> = {};

const isNonEmptyText = (value: unknown): value is string =>
  typeof value === 'string' && value.trim().length > 0;

/**
 * 读取角色茗伊装备库快照。
 *
 * - 组件挂载 / gameDirectory、roleName、serverName 变化时自动读取；
 * - 每次读取分配递增序号，迟到的旧结果（含图标反查结果）一律丢弃；
 * - 详情到达立即置为 success 并渲染，图标地址反查在后台进行，失败或慢都不影响详情展示。
 */
export function useRoleEquipment(
  gameDirectory: string,
  roleName: string,
  serverName: string,
): UseRoleEquipmentResult {
  const [status, setStatus] = useState<RoleEquipmentStatus>('idle');
  const [detail, setDetail] = useState<RoleEquipmentDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [iconUrls, setIconUrls] = useState<Record<string, string>>(EMPTY_ICON_URLS);
  const [refreshToken, setRefreshToken] = useState(0);
  const requestSeqRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    const seq = requestSeqRef.current + 1;
    requestSeqRef.current = seq;
    const isCurrent = (): boolean => mountedRef.current && requestSeqRef.current === seq;

    // 依赖变化或重新读取时先清掉上一份详情与图标，避免显示过期数据。
    setDetail(null);
    setError(null);
    setIconUrls(EMPTY_ICON_URLS);

    if (!isNonEmptyText(gameDirectory) || !isNonEmptyText(roleName) || !isNonEmptyText(serverName)) {
      setStatus('idle');
      return;
    }

    setStatus('loading');
    let cancelled = false;
    const cancelledFor = (): boolean => cancelled || !isCurrent();

    void (async () => {
      let result;
      try {
        result = await getRoleEquipment(gameDirectory, roleName, serverName);
      } catch (err) {
        if (cancelledFor()) return;
        const message = err instanceof Error ? err.message : String(err);
        setError(message || '读取角色装备失败');
        setDetail(null);
        setStatus('error');
        return;
      }
      if (cancelledFor()) return;

      if (!result || !result.success) {
        const message = result?.error ?? '';
        if (message.startsWith('装备库中没有')) {
          // 预期空态：保留中性提示，按错误原文由面板展示角色名与区服。
          setError(message);
          setDetail(null);
          setStatus('empty');
          return;
        }
        setError(message || '读取角色装备失败');
        setDetail(null);
        setStatus('error');
        return;
      }

      const loaded = result.data;
      if (!loaded || !Array.isArray(loaded.suits) || loaded.suits.length === 0) {
        setError(null);
        setDetail(loaded ?? null);
        setStatus('empty');
        return;
      }

      // 详情先到先渲染；图标反查不阻塞。
      setError(null);
      setDetail(loaded);
      setStatus('success');

      try {
        const urls = await getRoleEquipmentIconUrls(loaded);
        if (cancelledFor()) return;
        if (urls && typeof urls === 'object') {
          setIconUrls(urls);
        }
      } catch {
        // 图标反查失败静默降级为占位图标。
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [gameDirectory, roleName, serverName, refreshToken]);

  const refresh = useCallback(() => {
    setRefreshToken((token) => token + 1);
  }, []);

  return { status, detail, error, iconUrls, refresh };
}

export default useRoleEquipment;
