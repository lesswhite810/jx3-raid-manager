import React, { useEffect, useMemo, useState } from 'react';
import type { EquipmentItem } from '../../services/equipmentLibrary';
import { getSlotCountForForce, isEquipmentSlot, SLOT_ORDER } from '../../utils/equipmentSlots';
import { RoleEquipmentRow } from './RoleEquipmentRow';

export interface RoleEquipmentListProps {
  /** 当前套装的装备列表（含未装备部位，按 SLOT_ORDER 排序后仅渲染已装备部位） */
  items?: EquipmentItem[] | null;
  /** 图标地址：由 useRoleEquipment 返回，键为 jx3Id（字符串）；兼容按部位序号传入 */
  iconUrls?: Record<string, string> | null;
  /** 当前套装已穿戴的装备名，用于套装件高亮 */
  wornNames?: Set<string>;
  /** 该心法的装备栏位总数（藏剑 13，其余 12），用于汇总未装备部位数 */
  maxSlots?: number;
}

const slotRank = (slotIndex: number): number => {
  const rank = SLOT_ORDER.findIndex((slot) => slot.index === slotIndex);
  return rank === -1 ? SLOT_ORDER.length : rank;
};

const getItemKey = (item: EquipmentItem, index: number): string => {
  return `slot:${item.slotIndex}:item:${item.itemId}:${item.jx3Id}:${index}`;
};

/** 五行石图标 20px + 间距 4px（与 RoleEquipmentRow 第 3 列的 `h-5 w-5` / `gap-1` 对应）。 */
const SOCKET_ICON_SIZE = 20;
const SOCKET_ICON_GAP = 4;

/**
 * 第 3 列（部位名 + 五行石）的固定宽度。
 * 每个装备行是独立栅格，列宽 `auto` 会按该行孔数计算，导致 1 孔 / 2 孔 / 3 孔行的
 * 部位名与右侧附魔列左右错位；这里按全表最多孔数算一次，所有行共用同一宽度。
 */
const getSocketColumnWidth = (items: EquipmentItem[]): number => {
  let maxSockets = 0;
  items.forEach((item) => {
    const sockets = Array.isArray(item.gemSockets) ? item.gemSockets : [];
    const equipped = sockets.filter((socket) => !socket.isEmpty).length;
    if (equipped > maxSockets) maxSockets = equipped;
  });
  if (maxSockets === 0) return 0;
  return maxSockets * SOCKET_ICON_SIZE + (maxSockets - 1) * SOCKET_ICON_GAP;
};

export const RoleEquipmentList: React.FC<RoleEquipmentListProps> = ({
  items,
  iconUrls,
  wornNames,
  maxSlots,
}) => {
  const urlMap = iconUrls ?? {};

  const equippedEntries = useMemo(() => {
    const safeItems = Array.isArray(items) ? items : [];
    return safeItems
      .map((item, index) => ({ item, index }))
      .filter(({ item }) => item && isEquipmentSlot(item.slotIndex))
      .sort((a, b) => {
        const rankDiff = slotRank(a.item.slotIndex) - slotRank(b.item.slotIndex);
        if (rankDiff !== 0) return rankDiff;
        if (a.item.slotIndex !== b.item.slotIndex) return a.item.slotIndex - b.item.slotIndex;
        return a.index - b.index;
      })
      .map(({ item, index }) => ({ item, key: getItemKey(item, index) }));
  }, [items]);

  const listSignature = equippedEntries.map((entry) => entry.key).join('|');
  const [expandedKey, setExpandedKey] = useState<string | null>(null);

  // 套装切换或重新读取后（列表条目变化）收起已展开行
  useEffect(() => {
    setExpandedKey(null);
  }, [listSignature]);

  const slotLimit = maxSlots !== undefined && maxSlots > 0 ? maxSlots : getSlotCountForForce(undefined);
  const filledSlotCount = new Set(equippedEntries.map(({ item }) => item.slotIndex)).size;
  const skippedCount = Math.max(0, slotLimit - filledSlotCount);

  const socketColumnWidth = useMemo(
    () => getSocketColumnWidth(equippedEntries.map(({ item }) => item)),
    [equippedEntries],
  );

  return (
    <div className="space-y-1">
      {equippedEntries.map(({ item, key }) => {
        const iconUrl = urlMap[String(item.jx3Id)] ?? urlMap[String(item.slotIndex)];
        return (
          <RoleEquipmentRow
            key={key}
            item={item}
            iconUrl={iconUrl}
            expanded={expandedKey === key}
            onToggle={() => setExpandedKey((previous) => (previous === key ? null : key))}
            wornNames={wornNames}
            socketColumnWidth={socketColumnWidth}
          />
        );
      })}
      {skippedCount > 0 && (
        <p className="px-1 pt-1 text-xs text-muted">{`另有 ${skippedCount} 个部位未装备`}</p>
      )}
    </div>
  );
};

export default RoleEquipmentList;
