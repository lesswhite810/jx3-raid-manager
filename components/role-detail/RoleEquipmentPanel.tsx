import React, { useEffect, useMemo, useRef, useState } from 'react';
import { Loader2, RefreshCw } from 'lucide-react';
import type { EquipmentSuit, RoleEquipmentDetail } from '../../services/equipmentLibrary';
import { useRoleEquipment } from '../../hooks/useRoleEquipment';
import {
  formatEquipmentNumber,
  getSlotCountForForce,
  isEquipmentSlot,
} from '../../utils/equipmentSlots';
import { RoleEquipmentSummary } from './RoleEquipmentSummary';
import { RoleEquipmentList } from './RoleEquipmentList';

export interface RoleEquipmentPanelProps {
  gameDirectory: string;
  roleName: string;
  serverName: string;
  /** 心法图标兜底：detail.forceName 为空时按 forceId 反查门派名 */
  forceId?: number;
  /** 心法名（role.martial）；摘要卡心法行优先显示它，detail.forceName 是门派名仅作兜底 */
  martial?: string;
  /** 未配置游戏目录时「前往设置」按钮的回调，未提供则不显示按钮 */
  onOpenConfig?: () => void;
  /** 装备快照成功读取（更新）后回调 */
  onLoaded?: (detail: RoleEquipmentDetail) => void;
}

const getSuitScore = (suit: EquipmentSuit): number =>
  suit.authoritativeScore > 0 ? suit.authoritativeScore : suit.computedScore;

interface SuitSelection {
  detail: RoleEquipmentDetail;
  suitIndex: number;
}

export const RoleEquipmentPanel: React.FC<RoleEquipmentPanelProps> = ({
  gameDirectory,
  roleName,
  serverName,
  forceId,
  martial,
  onOpenConfig,
  onLoaded,
}) => {
  const { status, detail, error, iconUrls, refresh } = useRoleEquipment(
    gameDirectory,
    roleName,
    serverName,
  );

  // 默认选中穿戴中套装；detail 更新（重新读取）后自动回到默认选择
  const [selection, setSelection] = useState<SuitSelection | null>(null);
  const suits = detail && Array.isArray(detail.suits) ? detail.suits : [];
  const defaultSuit = detail
    ? suits.find((suit) => suit.suitIndex === detail.wornSuit) ?? suits[0] ?? null
    : null;
  const activeSuit =
    selection && detail && selection.detail === detail
      ? suits.find((suit) => suit.suitIndex === selection.suitIndex) ?? defaultSuit
      : defaultSuit;

  // 父组件传入的内联回调不触发重复 onLoaded
  const onLoadedRef = useRef(onLoaded);
  useEffect(() => {
    onLoadedRef.current = onLoaded;
  }, [onLoaded]);

  useEffect(() => {
    if (status === 'success' && detail) {
      onLoadedRef.current?.(detail);
    }
  }, [status, detail]);

  const activeItems = useMemo(() => {
    return activeSuit && Array.isArray(activeSuit.items) ? activeSuit.items : [];
  }, [activeSuit]);
  const wornNames = useMemo(() => {
    const names = new Set<string>();
    activeItems.forEach((item) => {
      if (item && isEquipmentSlot(item.slotIndex) && item.name) names.add(item.name);
    });
    return names;
  }, [activeItems]);

  const hasDirectory = gameDirectory.trim().length > 0;

  const handleSelectSuit = (suitIndex: number): void => {
    if (!detail) return;
    setSelection({ detail, suitIndex });
  };

  const renderStateBody = (): React.ReactNode => {
    if (status === 'idle') {
      return (
        <div className="mt-3 rounded-card border border-dashed border-base bg-base/30 px-4 py-4">
          <p className="text-sm leading-relaxed text-main">
            {hasDirectory
              ? '缺少角色或区服信息，暂时无法读取配装方案。'
              : '尚未配置游戏目录，无法读取配装方案。'}
          </p>
          {!hasDirectory && onOpenConfig && (
            <button
              type="button"
              onClick={onOpenConfig}
              className="mt-3 inline-flex items-center rounded-tag border border-ds-success-soft bg-ds-success-soft px-3 py-1.5 text-xs font-medium text-ds-success-strong transition-colors hover:bg-ds-success-soft/70"
            >
              前往设置
            </button>
          )}
        </div>
      );
    }

    if (status === 'loading') {
      return (
        <div
          role="status"
          aria-live="polite"
          className="mt-3 flex items-center gap-2 px-1 py-4 text-sm text-muted"
        >
          <Loader2 className="h-4 w-4 shrink-0 animate-spin text-ds-success-strong" aria-hidden="true" />
          <span>正在读取配装方案…</span>
        </div>
      );
    }

    if (status === 'empty') {
      const emptyMessage =
        error && error.trim().length > 0 ? error : '装备库中暂无该角色的装备记录。';
      return (
        <div className="mt-3 rounded-card border border-base bg-base/30 px-4 py-4">
          <p className="break-words text-sm leading-relaxed text-main">{emptyMessage}</p>
          <p className="mt-1 text-xs leading-relaxed text-muted">
            登录游戏并打开茗伊装备库后，点击「重新读取」再试一次。
          </p>
        </div>
      );
    }

    if (status === 'error') {
      return (
        <div
          role="alert"
          className="mt-3 rounded-card border border-ds-danger/30 bg-ds-danger-soft px-4 py-3"
        >
          <p className="break-words text-sm leading-relaxed text-ds-danger">
            {error && error.trim().length > 0 ? error : '读取角色装备失败'}
          </p>
          <p className="mt-1 text-xs leading-relaxed text-muted">
            请确认游戏目录、角色名与区服正确，并在游戏内登录过该角色后重试。
          </p>
          <button
            type="button"
            onClick={refresh}
            className="mt-3 inline-flex items-center rounded-tag border border-base bg-surface px-3 py-1.5 text-xs font-medium text-main transition-colors hover:bg-base/60"
          >
            重新读取
          </button>
        </div>
      );
    }

    // status === 'success'
    if (!detail || suits.length === 0 || !activeSuit) {
      return (
        <div className="mt-3 rounded-card border border-base bg-base/30 px-4 py-4 text-sm text-muted">
          该角色的装备库快照中暂无可展示的套装装备。
        </div>
      );
    }

    if (activeItems.length === 0) {
      return (
        <div className="mt-3 rounded-card border border-base bg-base/30 px-4 py-4 text-sm text-muted">
          该套装暂无可展示的装备。
        </div>
      );
    }

    return (
      <div className="mt-3 grid gap-4 lg:grid-cols-[minmax(0,1fr)_minmax(0,2fr)] items-start">
        <RoleEquipmentSummary
          key={`summary-${activeSuit.suitIndex}`}
          detail={detail}
          suit={activeSuit}
          forceId={forceId}
          martial={martial}
        />
        <RoleEquipmentList
          key={`list-${activeSuit.suitIndex}`}
          items={activeItems}
          iconUrls={iconUrls}
          wornNames={wornNames}
          maxSlots={getSlotCountForForce(detail.forceId > 0 ? detail.forceId : forceId)}
        />
      </div>
    );
  };

  return (
    <section
      aria-label="配装方案"
      data-status={status}
      className="rounded-card border border-base bg-surface p-4"
    >
      <header className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-3">
          <h3 className="text-sm font-bold text-main">配装方案</h3>
          {status === 'success' && detail && suits.length > 0 && (
            <div role="group" aria-label="切换套装" className="flex flex-wrap gap-1.5">
              {suits.map((suit) => {
                const worn = detail.wornSuit === suit.suitIndex;
                const selected = activeSuit !== null && activeSuit.suitIndex === suit.suitIndex;
                const suitScore = formatEquipmentNumber(getSuitScore(suit));
                const actionTitle = `套装 ${suit.suitIndex}${worn ? '（穿戴中）' : ''}，装分 ${suitScore}`;
                return (
                  <button
                    key={suit.suitIndex}
                    type="button"
                    aria-pressed={selected}
                    title={actionTitle}
                    onClick={() => handleSelectSuit(suit.suitIndex)}
                    className={`inline-flex h-7 min-w-7 items-center justify-center gap-1 rounded-tag border px-2 text-xs font-mono transition-colors ${
                      selected
                        ? 'border-ds-success-soft bg-ds-success-soft text-ds-success-strong'
                        : 'border-base bg-surface text-muted hover:bg-base/60'
                    }`}
                  >
                    <span className="tabular-nums">{suit.suitIndex}</span>
                    {worn && <span className="text-ds-xs font-normal">穿戴中</span>}
                  </button>
                );
              })}
            </div>
          )}
        </div>
        <div className="flex items-center gap-2 text-xs text-muted">
          <span>数据来自茗伊装备库，为游戏内上次登录时的快照，不随上方统计周期变化</span>
          <button
            type="button"
            aria-label="重新读取装备"
            title="重新读取装备"
            onClick={refresh}
            disabled={status === 'loading'}
            className="rounded-tag p-1.5 transition-colors hover:bg-base disabled:cursor-not-allowed disabled:opacity-50"
          >
            <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      </header>

      {renderStateBody()}
    </section>
  );
};

export default RoleEquipmentPanel;
