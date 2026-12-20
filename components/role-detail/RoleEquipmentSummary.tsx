import React, { useEffect, useMemo, useState } from 'react';
import type {
  EquipmentAttribute,
  EquipmentSuit,
  RoleEquipmentDetail,
} from '../../services/equipmentLibrary';
import { SectIcon } from '../SectIcon';
import { FORCE_NAME_TO_ID } from '../../utils/sectConfig';
import { formatEquipmentNumber, getSlotCountForForce, simplifyAttributeNames } from '../../utils/equipmentSlots';

/** 桌面端（≥1024px）每组默认展示条数；窄屏每组 5 条。 */
const WIDE_DEFAULT_LIMIT = 8;
const NARROW_DEFAULT_LIMIT = 5;
const WIDE_MEDIA_QUERY = '(min-width: 1024px)';

/** forceId → 门派名（仅用于 detail.forceName 缺失时的图标与名称兜底）。 */
const FORCE_NAME_BY_ID: Record<number, string> = (() => {
  const map: Record<number, string> = {};
  Object.keys(FORCE_NAME_TO_ID).forEach((name) => {
    const id = FORCE_NAME_TO_ID[name];
    if (map[id] === undefined) map[id] = name;
  });
  return map;
})();

const readDefaultLimit = (): number => {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return WIDE_DEFAULT_LIMIT;
  }
  return window.matchMedia(WIDE_MEDIA_QUERY).matches ? WIDE_DEFAULT_LIMIT : NARROW_DEFAULT_LIMIT;
};

/** 监听 matchMedia('(min-width: 1024px)')，在 8 条 / 5 条之间切换每组默认展示条数。 */
const useDefaultAttributeLimit = (): number => {
  const [limit, setLimit] = useState<number>(readDefaultLimit);

  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return;
    const mediaQuery = window.matchMedia(WIDE_MEDIA_QUERY);
    const update = () => {
      setLimit(mediaQuery.matches ? WIDE_DEFAULT_LIMIT : NARROW_DEFAULT_LIMIT);
    };
    update();
    if (typeof mediaQuery.addEventListener === 'function') {
      mediaQuery.addEventListener('change', update);
      return () => mediaQuery.removeEventListener('change', update);
    }
    return undefined;
  }, []);

  return limit;
};

const AttributeGroup: React.FC<{
  title: string;
  attributes: EquipmentAttribute[];
  defaultLimit: number;
}> = ({ title, attributes, defaultLimit }) => {
  const [expanded, setExpanded] = useState(false);
  const overLimit = attributes.length > defaultLimit;
  const visible = expanded ? attributes : attributes.slice(0, defaultLimit);
  // 按整组算展示名，避免「展开全部」后同名兜底结果变化导致名称跳动。
  const displayNames = useMemo(
    () => simplifyAttributeNames(attributes.map((attribute) => attribute.name ?? '')),
    [attributes],
  );

  return (
    <div>
      <p className="text-xs font-medium text-muted">{title}</p>
      <div className="mt-1 flex flex-col gap-y-1">
        {visible.map((attribute, index) => (
          <div
            key={`${attribute.name}-${index}`}
            className="grid grid-cols-[minmax(0,1fr)_auto] items-baseline gap-x-3"
          >
            <span className="break-words text-xs leading-relaxed text-ds-fg">
              {displayNames[index] ?? attribute.name}
            </span>
            <span className="whitespace-nowrap text-right font-mono text-xs tabular-nums leading-relaxed text-ds-fg">
              {formatEquipmentNumber(attribute.base)}
              {attribute.bonus > 0 && (
                <span className="text-ds-success-strong">
                  {' '}
                  {`(+${formatEquipmentNumber(attribute.bonus)})`}
                </span>
              )}
            </span>
          </div>
        ))}
      </div>
      {overLimit && (
        <button
          type="button"
          onClick={() => setExpanded((value) => !value)}
          aria-expanded={expanded}
          className="-ml-1.5 mt-1.5 rounded-tag px-1.5 py-0.5 text-xs font-medium text-ds-success-strong transition-colors hover:bg-ds-success-soft/40"
        >
          {expanded ? '收起' : '展开全部'}
        </button>
      )}
    </div>
  );
};

export interface RoleEquipmentSummaryProps {
  detail: RoleEquipmentDetail;
  suit: EquipmentSuit;
  /** 心法图标兜底：detail.forceName 为空时按 forceId 反查门派名 */
  forceId?: number;
  /** 心法名（role.martial）；detail.forceName 是门派名，只在心法名缺失时兜底显示 */
  martial?: string;
}

export const RoleEquipmentSummary: React.FC<RoleEquipmentSummaryProps> = ({
  detail,
  suit,
  forceId,
  martial,
}) => {
  const defaultLimit = useDefaultAttributeLimit();
  const items = Array.isArray(suit.items) ? suit.items : [];
  const attributes = Array.isArray(suit.attributes) ? suit.attributes : [];
  const resolvedForceId = detail.forceId > 0 ? detail.forceId : forceId;
  const maxSlots = getSlotCountForForce(resolvedForceId);

  const detailForceName = (detail.forceName ?? '').trim();
  const martialName = (martial ?? '').trim();
  const fallbackForceName =
    resolvedForceId !== undefined ? FORCE_NAME_BY_ID[resolvedForceId] ?? '' : '';
  // 心法名（role.martial）优先；detail.forceName 是门派名，只在心法名缺失时兜底显示。
  // 心法名为空且 detail.forceName 也为空时，仅用 forceId 反查名称补图标，不显示名称。
  const displayForceName = martialName || detailForceName;
  const sectIconName = displayForceName || fallbackForceName;
  const showForceName = displayForceName.length > 0;

  const score = suit.authoritativeScore > 0 ? suit.authoritativeScore : suit.computedScore;
  const baseAttributes = attributes.filter((attribute) => attribute.color !== 'green');
  const battleAttributes = attributes.filter((attribute) => attribute.color === 'green');

  return (
    <div className="rounded-card border border-base bg-base/30 p-4">
      <div className="flex flex-col gap-y-0.5">
        {sectIconName.length > 0 && (
          <div className="flex items-center gap-1.5">
            <SectIcon sectName={sectIconName} size="sm" />
            {showForceName && (
              <span className="text-sm font-bold text-main">{displayForceName}</span>
            )}
          </div>
        )}
        <p className="text-xs leading-relaxed text-muted">
          {`等级 ${detail.level} · 已装备 ${items.length}/${maxSlots}`}
        </p>
      </div>

      <div className="mt-2 flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
        <span className="text-xs text-muted">装备分数</span>
        <span className="font-mono text-2xl font-bold tabular-nums leading-tight text-main">
          {formatEquipmentNumber(score)}
        </span>
      </div>

      {(baseAttributes.length > 0 || battleAttributes.length > 0) ? (
        <div className="mt-3 flex flex-col gap-y-3">
          {baseAttributes.length > 0 && (
            <AttributeGroup
              title="基础属性加成"
              attributes={baseAttributes}
              defaultLimit={defaultLimit}
            />
          )}
          {battleAttributes.length > 0 && (
            <AttributeGroup
              title="战斗属性加成"
              attributes={battleAttributes}
              defaultLimit={defaultLimit}
            />
          )}
        </div>
      ) : (
        <p className="mt-3 text-xs text-muted">属性加成：无</p>
      )}
    </div>
  );
};

export default RoleEquipmentSummary;
