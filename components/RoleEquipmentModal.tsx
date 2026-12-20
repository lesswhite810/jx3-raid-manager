import React, { useEffect, useMemo, useState } from 'react';
import { createPortal } from 'react-dom';
import { Package, Star, X } from 'lucide-react';
import { LoadingSpinner } from './LoadingSpinner';
import { EquipmentIcon } from './EquipmentIcon';
import {
  EquipmentAttribute,
  EquipmentItem,
  EquipmentSuit,
  RoleEquipmentDetail,
  getRoleEquipment,
  getRoleEquipmentIconUrls,
} from '../services/equipmentLibrary';
import { getBaseServerName } from '../utils/serverUtils';
import {
  CHANGJIAN_FORCE_ID,
  LIGHT_SWORD_SLOT,
  SLOT_ORDER,
  SUIT_LABELS,
  formatEquipmentNumber,
  frameIconUrl,
  getBigEnchantRawText,
  getSpecialNoteRawText,
  getUseEffectRawText,
  getUseIntervalRawText,
  simplifyAttributeNames,
  splitEffectSentences,
} from '../utils/equipmentSlots';
import { qualityHexColor } from '../utils/equipmentQuality';

/**
 * 游戏内富文本图标 frame（FEPanel.UITex / fromiconid），可直接拼 jx3box 图标 URL：
 * 41=小附魔、42=未强化、44=大附魔；镶嵌孔 7529、五彩石 2341 由 desc 解析得出。
 */
const ICON_SMALL_ENCHANT = 41;
const ICON_NOT_STRENGTHENED = 42;
const ICON_PERMANENT_ENCHANT = 44;

const formatNumber = (value: number): string => value.toLocaleString('zh-CN');

const formatScore = (value: number): string => (value > 0 ? formatNumber(value) : '—');

/** 选中装备的名称用配装器同款红色高亮（采样自参考图，约 #980000） */
const SELECTED_NAME_COLOR = '#c92a2a';

/** 装备图标右上角显示的精炼/上限，与配装器 `(6/6)` 写法一致 */
const refineLabel = (item: EquipmentItem): string => `${item.strength}/${item.maxStrength || 6}`;

const getQualityStar = (star: number): string => '★'.repeat(Math.max(0, Math.min(5, star)));

/** 属性分区小标题（镶嵌孔 / 属性合计等） */
const SectionLabel: React.FC<{ children: React.ReactNode }> = ({ children }) => (
  <p className="mb-1 text-ds-xs font-medium tracking-wide text-ds-fg-mute">{children}</p>
);

/** 装备栏单个槽位（配装器左栏样式：图标 + 灰色部位小字 + 装备名(精炼/上限)，选中名红色） */
export const SlotCell: React.FC<{
  slotLabel: string;
  item?: EquipmentItem;
  iconUrl?: string;
  selected: boolean;
  onSelect: () => void;
}> = ({ slotLabel, item, iconUrl, selected, onSelect }) => {
  if (!item) {
    return (
      <div className="flex items-center gap-2 rounded-tag border border-dashed border-base px-2 py-1.5">
        <span className="h-9 w-9 shrink-0 rounded-tag border border-dashed border-base bg-base/30" />
        <div className="min-w-0">
          <p className="truncate text-ds-xs text-muted">{slotLabel}</p>
          <p className="truncate text-xs text-muted">空</p>
        </div>
      </div>
    );
  }

  return (
    <button
      type="button"
      onClick={onSelect}
      aria-pressed={selected}
      title={`${item.name}（${slotLabel}）`}
      className={`flex w-full items-center gap-2 rounded-tag border px-2 py-1.5 text-left transition-colors ${
        selected
          ? 'border-ds-success-soft bg-ds-success-soft/40'
          : 'border-base bg-surface hover:bg-base/60'
      }`}
    >
      <span className="relative shrink-0">
        <EquipmentIcon name={item.name} iconUrl={iconUrl} />
        <span className="absolute -bottom-0.5 -right-0.5 rounded bg-base/90 px-0.5 font-mono text-ds-xs leading-tight text-main">
          {refineLabel(item)}
        </span>
      </span>
      <div className="min-w-0 flex-1">
        <p className="truncate text-ds-xs text-muted">{slotLabel}</p>
        <p
          className="truncate text-xs font-medium"
          style={{ color: selected ? SELECTED_NAME_COLOR : qualityHexColor(item.star, item.qualityLevel) }}
        >
          {item.name || slotLabel}
        </p>
      </div>
    </button>
  );
};

/** 特效 / 特殊说明原文：逐句展示，含「无法生效」的限制句使用警示色，其它句子保持正文色。 */
export const EffectSentences: React.FC<{ text?: string | null }> = ({ text }) => {
  const raw = (text ?? '').trim();
  if (raw.length === 0) return <span className="text-ds-fg-mute">无</span>;
  return (
    <>
      {splitEffectSentences(raw).map((sentence, index) => (
        <span
          key={`${index}-${sentence.text}`}
          className={sentence.warning ? 'text-ds-warning-strong' : 'text-ds-fg'}
        >
          {sentence.text}
        </span>
      ))}
    </>
  );
};

/** 单件装备详情（游戏内物品浮层样式） */
export const ItemDetailCard: React.FC<{
  item: EquipmentItem;
  slotLabel: string;
  iconUrl?: string;
  /** 当前套装已穿戴的装备名集合：套装部件命中即高亮绿色 */
  wornNames?: Set<string>;
  /**
   * full：角色装备弹窗中的完整物品卡（默认，保持原有展示不变）；
   * detail：页内装备行的展开详情，只展示套装 / 推荐心法 / 外观 / 耐久 / 需要等级 / 获取途径 /
   *         特效与附魔原文等完整说明，不截断、不省略。
   */
  variant?: 'full' | 'detail';
}> = ({ item, slotLabel, iconUrl, wornNames, variant = 'full' }) => {
  /** 套装部件行形如「苍黎·化影衣/元素·幻真衣」（两套套装名共用槽位的候选），
   *  任一候选名与已穿戴装备名一致即视为该部件已穿戴 */
  const isPieceWorn = (piece: string): boolean => {
    if (!wornNames || wornNames.size === 0) return false;
    return piece.split('/').some((alt) => wornNames.has(alt.trim()));
  };

  // 属性名统一去掉「外功」「内功」前缀（防御系除外）；撞名时后一条回退原名。
  const attributeDisplayNames = useMemo(
    () => simplifyAttributeNames(item.attributes.map((attribute) => attribute.name ?? '')),
    [item.attributes],
  );

  if (variant === 'detail') {
    const smallEnchantRaw = (item.temporaryEnchantText ?? '').trim() || null;
    const bigEnchantRaw = getBigEnchantRawText(item);
    const useEffectRaw = getUseEffectRawText(item);
    const useIntervalRaw = getUseIntervalRawText(item);
    const specialNoteRaw = getSpecialNoteRawText(item);
    const recommendKungfu = (item.recommendKungfu ?? '').trim();
    const appearanceName = (item.appearanceName ?? '').trim();
    const setName = (item.setName ?? '').trim();
    const sourceEntries = Array.isArray(item.sourceEntries) ? item.sourceEntries : [];
    const setPieces = Array.isArray(item.setPieces) ? item.setPieces : [];
    const setEffects = Array.isArray(item.setEffects) ? item.setEffects : [];
    const setCountText = (item.setCount ?? '').trim();
    const missing = <span className="text-ds-fg-mute">无</span>;

    return (
      <div className="flex flex-col gap-y-1 text-xs leading-relaxed text-ds-fg">
        {setName.length > 0 ? (
          <div>
            <p className="font-medium text-ds-fg">
              套装：{setName}
              {setCountText.length > 0 && (
                <span className="ml-1 font-mono tabular-nums text-ds-fg-mute">（{setCountText}）</span>
              )}
            </p>
            {setPieces.length > 0 && (
              <div className="mt-0.5 flex flex-col gap-y-0.5">
                <p className="text-ds-fg-mute">套装件</p>
                {setPieces.map((piece) => {
                  const worn = isPieceWorn(piece);
                  return (
                    <p
                      key={piece}
                      className={worn ? 'font-medium text-ds-success-strong' : 'text-ds-fg-mute'}
                    >
                      {piece}
                    </p>
                  );
                })}
              </div>
            )}
            {setEffects.length > 0 && (
              <div className="mt-0.5 flex flex-col gap-y-0.5">
                <p className="text-ds-fg-mute">档位效果</p>
                {setEffects.map((effect) => {
                  const active = item.setActive !== null && item.setActive >= effect.tier;
                  return (
                    <p
                      key={effect.tier}
                      className={active ? 'text-ds-success-strong' : 'text-ds-fg-mute'}
                    >
                      <span className="font-mono font-semibold">[{effect.tier}]</span> {effect.text}
                    </p>
                  );
                })}
              </div>
            )}
          </div>
        ) : (
          <p>
            <span className="text-ds-fg-mute">套装：</span>
            {missing}
          </p>
        )}

        <p>
          <span className="text-ds-fg-mute">推荐心法：</span>
          {recommendKungfu.length > 0 ? recommendKungfu : missing}
        </p>
        <p>
          <span className="text-ds-fg-mute">外观名称：</span>
          {appearanceName.length > 0 ? appearanceName : missing}
        </p>
        <p>
          <span className="text-ds-fg-mute">耐久度：</span>
          {item.durability > 0
            ? `${formatEquipmentNumber(item.durability)}/${formatEquipmentNumber(item.durability)}`
            : missing}
        </p>
        <p>
          <span className="text-ds-fg-mute">需要等级：</span>
          {item.requireLevel !== null && item.requireLevel !== undefined ? item.requireLevel : missing}
        </p>
        {sourceEntries.length > 0 ? (
          <div>
            <p className="text-ds-fg-mute">获取途径：</p>
            <div className="flex flex-col gap-y-0.5">
              {sourceEntries.map((entry) => (
                <p key={entry} className="break-words text-ds-fg">
                  {entry}
                </p>
              ))}
            </div>
          </div>
        ) : (
          <p>
            <span className="text-ds-fg-mute">获取途径：</span>
            {missing}
          </p>
        )}
        {useEffectRaw && (
          <p className="break-words">
            <span className="text-ds-fg-mute">特效效果：</span>
            <EffectSentences text={useEffectRaw} />
          </p>
        )}
        {useIntervalRaw && (
          <p>
            <span className="text-ds-fg-mute">使用间隔：</span>
            {useIntervalRaw}
          </p>
        )}
        {smallEnchantRaw && (
          <p className="break-words">
            <span className="text-ds-fg-mute">小附魔效果：</span>
            {smallEnchantRaw}
          </p>
        )}
        {bigEnchantRaw && (
          <p className="break-words">
            <span className="text-ds-fg-mute">大附魔效果：</span>
            {bigEnchantRaw}
          </p>
        )}
        {specialNoteRaw !== null && (
          <p className="break-words">
            <span className="text-ds-fg-mute">特殊说明：</span>
            <EffectSentences text={specialNoteRaw} />
          </p>
        )}
      </div>
    );
  }

  return (
    <div className="rounded-card border border-base bg-surface px-3 py-2.5">
    <div className="flex items-start gap-2">
      <EquipmentIcon name={item.name} iconUrl={iconUrl} />
      <div className="min-w-0 flex-1">
        <p
          className="truncate text-sm font-semibold"
          style={{ color: qualityHexColor(item.star, item.qualityLevel) }}
        >
          {item.name || slotLabel}
          {item.star > 0 && (
            <span className="ml-1 inline-flex items-center gap-0.5 align-middle text-ds-warning-strong">
              <Star size={10} className="fill-current" />
              {getQualityStar(item.star)}
            </span>
          )}
        </p>
        <p className="mt-0.5 text-ds-xs text-muted">
          {`装备栏精炼 ${item.strength}/${item.maxStrength || 6}`}
          {item.durability > 0 && (
            <span className="ml-2">
              {`耐久度 ${formatNumber(item.durability)}/${formatNumber(item.durability)}`}
            </span>
          )}
        </p>
        <p className="mt-0.5 text-ds-xs text-muted">{slotLabel}</p>
      </div>
    </div>

    {item.attributes.length > 0 && (
      <div className="mt-2 flex flex-wrap items-baseline gap-x-3 gap-y-0.5">
        {item.attributes.map((attribute, index) => (
          <span
            key={`${attribute.name}-${attribute.base}`}
            className={
              attribute.color === 'green'
                ? 'whitespace-nowrap text-ds-xs leading-relaxed text-ds-success-strong'
                : 'whitespace-nowrap text-ds-xs leading-relaxed text-ds-fg'
            }
          >
            {attributeDisplayNames[index] ?? attribute.name}+
            <span className="font-mono tabular-nums font-medium">{formatNumber(attribute.base)}</span>
            {attribute.bonus > 0 && (
              <span className="ml-0.5 font-mono tabular-nums text-ds-success-strong">
                (+{formatNumber(attribute.bonus)})
              </span>
            )}
          </span>
        ))}
      </div>
    )}

    {item.gemSockets.length > 0 && (
      <div className="mt-2 flex flex-col gap-y-0.5">
        {item.gemSockets.map((socket, index) => (
          <p
            key={`${socket.text}-${index}`}
            className="flex items-center gap-1.5 text-ds-xs leading-relaxed"
          >
            <img
              src={frameIconUrl(socket.iconFrame)}
              alt=""
              className="h-3.5 w-3.5 shrink-0"
              loading="lazy"
            />
            {socket.isEmpty ? (
              <span className="text-ds-fg-mute">{socket.text}</span>
            ) : (
              <span className="text-ds-success-strong">{socket.text}</span>
            )}
          </p>
        ))}
      </div>
    )}

    {item.feaEnchantLines.length > 0 && (
      <div className="mt-2 flex flex-col gap-y-0.5">
        {item.feaEnchantLines.map((line) => (
          <p key={line} className="text-ds-xs leading-relaxed text-ds-success-strong">
            {item.stoneIconFrame > 0 && (
              <img
                src={frameIconUrl(item.stoneIconFrame)}
                alt=""
                className="mr-1 inline-block h-3.5 w-3.5 align-text-bottom"
                loading="lazy"
              />
            )}
            {line.trim()}
          </p>
        ))}
      </div>
    )}

    {item.requireLevel !== null && (
      <p className="mt-2 text-ds-xs leading-relaxed text-ds-fg">需要等级 {item.requireLevel}</p>
    )}

    {item.temporaryEnchantText && (
      <p className="mt-2 flex items-center gap-1.5 text-ds-xs leading-relaxed text-ds-success-strong">
        <img
          src={frameIconUrl(ICON_SMALL_ENCHANT)}
          alt=""
          className="h-3.5 w-3.5 shrink-0"
          loading="lazy"
        />
        {item.temporaryEnchantText}
      </p>
    )}

    {item.permanentEnchantText && (
      <p className="mt-2 flex items-start gap-1.5 text-ds-xs leading-relaxed">
        <img
          src={frameIconUrl(ICON_PERMANENT_ENCHANT)}
          alt=""
          className="mt-0.5 h-3.5 w-3.5 shrink-0"
          loading="lazy"
        />
        <span className="text-ds-danger">{item.permanentEnchantText}</span>
        {item.notStrengthened && (
          <span className="inline-flex items-center gap-1 text-ds-fg-mute">
            <img
              src={frameIconUrl(ICON_NOT_STRENGTHENED)}
              alt=""
              className="h-3.5 w-3.5 shrink-0"
              loading="lazy"
            />
            未强化
          </span>
        )}
      </p>
    )}

    {item.setName && (
      <div className="mt-2">
        <p className="text-ds-xs font-medium text-ds-warning-strong">
          能激活套装属性的内功：{item.setName}
          {item.setCount && (
            <span
              className={`ml-1 font-mono ${
                item.setActive !== null && item.setActive > 0 ? 'text-ds-success-strong' : ''
              }`}
            >
              ({item.setCount})
            </span>
          )}
        </p>
        {item.setPieces.length > 0 && (
          <div className="mt-0.5 flex flex-col gap-y-0">
            {item.setPieces.map((piece) => {
              const worn = isPieceWorn(piece);
              return (
                <p
                  key={piece}
                  className={`text-ds-xs leading-relaxed ${
                    worn ? 'font-medium text-ds-success-strong' : 'text-muted'
                  }`}
                >
                  {piece}
                </p>
              );
            })}
          </div>
        )}
        {item.setEffects.length > 0 && (
          <p className="mt-1 text-ds-xs font-medium text-ds-fg">套装属性效果</p>
        )}
        {item.setEffects.map((effect) => {
          // 游戏内规则：已激活件数 ≥ 档位件数时该档效果生效（绿色），否则灰色
          const active = item.setActive !== null && item.setActive >= effect.tier;
          return (
            <p
              key={effect.tier}
              className={`mt-0.5 text-ds-xs leading-relaxed ${
                active ? 'text-ds-success-strong' : 'text-ds-fg-mute'
              }`}
            >
              <span className="font-mono font-semibold text-main">[{effect.tier}]</span> {effect.text}
            </p>
          );
        })}
      </div>
    )}

    {item.specialText && (
      <p className="mt-2 text-ds-xs leading-relaxed text-ds-danger">{item.specialText}</p>
    )}

    <div className="mt-2 flex flex-col gap-y-0.5 text-ds-xs text-muted">
      {item.qualityLevel !== null && item.qualityLevel > 0 && (
        <p>{`品质等级 ${formatNumber(item.qualityLevel)}`}</p>
      )}
      <p>
        {`装备分数 ${formatNumber(item.baseScore)}`}
        {item.refineBonus > 0 && (
          <span className="text-ds-success-strong"> (+{formatNumber(item.refineBonus)}</span>
        )}
        {item.gemBonus > 0 && (
          <span className="text-ds-success-strong">+{formatNumber(item.gemBonus)})</span>
        )}
        {item.refineBonus > 0 && item.gemBonus === 0 && (
          <span className="text-ds-success-strong">)</span>
        )}
      </p>
      {item.recommendKungfu && <p>推荐心法：{item.recommendKungfu}</p>}
      {item.appearanceName && <p>外观名称：{item.appearanceName}</p>}
    </div>

    {item.sourceEntries.length > 0 && (
      <div className="mt-2">
        <p className="text-ds-xs font-medium text-ds-fg">获取途径</p>
        <div className="mt-0.5 flex flex-col gap-y-0.5">
          {item.sourceEntries.map((entry) => (
            <p key={entry} className="text-ds-xs leading-relaxed text-muted">
              {entry}
            </p>
          ))}
        </div>
      </div>
    )}
    </div>
  );
};

/** 属性合计 */
export const AttributeSummary: React.FC<{ attributes: EquipmentAttribute[] }> = ({ attributes }) => {
  // 与装备行、物品卡保持同一套属性名简化规则。
  const displayNames = useMemo(
    () => simplifyAttributeNames(attributes.map((attribute) => attribute.name ?? '')),
    [attributes],
  );

  return (
    <div className="rounded-card border border-base bg-base/30 px-3 py-2">
      <SectionLabel>属性合计</SectionLabel>
      {attributes.length === 0 ? (
        <p className="text-xs text-ds-fg-mute">该套装没有可统计的属性</p>
      ) : (
        <div className="flex flex-col gap-y-0.5">
          {attributes.map((attribute, index) => (
            <p
              key={`${attribute.name}-${attribute.base}`}
              className="text-ds-xs leading-relaxed text-ds-fg"
            >
              {displayNames[index] ?? attribute.name}+
              <span className="font-mono tabular-nums font-medium">{formatNumber(attribute.base)}</span>
              {attribute.bonus > 0 && (
                <span className="ml-0.5 font-mono tabular-nums text-ds-success-strong">
                  (+{formatNumber(attribute.bonus)})
                </span>
              )}
            </p>
          ))}
        </div>
      )}
    </div>
  );
};

/** 一套装备：左侧装备栏 + 右侧物品详情 + 属性合计 */
export const SuitPanel: React.FC<{
  suit: EquipmentSuit;
  iconUrls?: Record<string, string>;
  forceId?: number;
}> = ({ suit, iconUrls = {}, forceId }) => {
  const itemBySlot = useMemo(() => {
    const map = new Map<number, EquipmentItem>();
    suit.items.forEach((item) => map.set(item.slotIndex, item));
    return map;
  }, [suit.items]);

  // 默认选中按配装器顺序的第一个有装备的槽位（SuitPanel 按套装 key 重挂载，切换套装自动重置）
  const firstSlotIndex = useMemo(() => {
    const slotAvailable = (index: number): boolean =>
      index !== LIGHT_SWORD_SLOT || forceId === CHANGJIAN_FORCE_ID || itemBySlot.has(LIGHT_SWORD_SLOT);
    return SLOT_ORDER.find((slot) => slotAvailable(slot.index) && itemBySlot.has(slot.index))?.index ?? null;
  }, [itemBySlot, forceId]);
  const [selectedSlot, setSelectedSlot] = useState<number | null>(firstSlotIndex);

  // 当前套装已穿戴的装备名集合：用于套装部件行「已穿戴 → 绿色高亮」
  const wornNames = useMemo(
    () => new Set(suit.items.map((item) => item.name).filter(Boolean)),
    [suit.items]
  );

  const selectedItem = selectedSlot === null ? undefined : itemBySlot.get(selectedSlot);

  if (suit.items.length === 0) {
    return (
      <div className="flex flex-col items-center gap-1 rounded-card border border-dashed border-base bg-base/30 px-4 py-10 text-center">
        <Package size={20} className="text-muted" />
        <p className="text-sm text-main">该套装在装备库中没有装备记录</p>
        <p className="text-xs text-muted">游戏内穿戴该套装并重新登录后才会写入本地装备库</p>
      </div>
    );
  }

  return (
    // 三栏布局，高度由内容决定：全屏时弹窗刚好包住内容，无滚动条也无空白；
    // 空套装时保持最小高度避免塌陷；窗口过矮时由外层弹窗兜底滚动
    <div className="grid min-h-[16rem] gap-2 lg:grid-cols-[minmax(0,18rem)_minmax(0,1fr)_minmax(0,14rem)]">
      <div className="grid grid-cols-1 gap-1 sm:grid-cols-2 lg:grid-cols-1">
          {SLOT_ORDER.filter((slot) => {
            if (slot.index !== LIGHT_SWORD_SLOT) return true;
            // 轻剑只有藏剑才有；非藏剑且该槽无装备时不占位展示
            return forceId === CHANGJIAN_FORCE_ID || itemBySlot.has(LIGHT_SWORD_SLOT);
          }).map((slot) => {
            const item = itemBySlot.get(slot.index);
            return (
              <SlotCell
                key={slot.index}
                slotLabel={slot.label}
                item={item}
                iconUrl={item ? iconUrls[String(item.jx3Id)] : undefined}
                selected={selectedSlot === slot.index}
                onSelect={() => setSelectedSlot(selectedSlot === slot.index ? null : slot.index)}
              />
            );
          })}
        </div>

        <div className="flex min-h-0 flex-col">
          {selectedItem ? (
            <ItemDetailCard
              item={selectedItem}
              slotLabel={SLOT_ORDER.find((slot) => slot.index === selectedItem.slotIndex)?.label ?? selectedItem.slotName}
              iconUrl={iconUrls[String(selectedItem.jx3Id)]}
              wornNames={wornNames}
            />
          ) : (
            <div className="flex h-full min-h-[8rem] items-center justify-center rounded-card border border-base bg-base/30 px-3 py-6 text-center text-xs text-muted">
              点击左侧装备查看属性明细
            </div>
          )}
        </div>

        <AttributeSummary attributes={suit.attributes} />
    </div>
  );
};

export interface RoleEquipmentModalProps {
  isOpen: boolean;
  onClose: () => void;
  gameDirectory: string;
  roleName: string;
  serverName: string;
}

export const RoleEquipmentModal: React.FC<RoleEquipmentModalProps> = ({
  isOpen,
  onClose,
  gameDirectory,
  roleName,
  serverName,
}) => {
  const [detail, setDetail] = useState<RoleEquipmentDetail | null>(null);
  const [activeSuit, setActiveSuit] = useState(1);
  const [iconUrls, setIconUrls] = useState<Record<string, string>>({});
  const [isLoading, setIsLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!isOpen) return;

    let cancelled = false;
    setIsLoading(true);
    setError(null);

    if (!gameDirectory.trim()) {
      setDetail(null);
      setError('请先在配置页面设置游戏目录');
      setIsLoading(false);
      return () => {
        cancelled = true;
      };
    }

    void (async () => {
      const result = await getRoleEquipment(gameDirectory, roleName, serverName);
      if (cancelled) return;

      if (!result.success) {
        setError(result.error ?? '读取角色装备失败');
        setDetail(null);
        setIsLoading(false);
        return;
      }

      const data = result.data ?? null;
      setDetail(data);
      setActiveSuit(data?.wornSuit && data.wornSuit >= 1 ? data.wornSuit : 1);
      setIsLoading(false);

      if (data) {
        const urls = await getRoleEquipmentIconUrls(data);
        if (!cancelled) setIconUrls(urls);
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [isOpen, gameDirectory, roleName, serverName]);

  useEffect(() => {
    if (!isOpen) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [isOpen, onClose]);

  const currentSuit = useMemo(
    () => detail?.suits.find((suit) => suit.suitIndex === activeSuit) ?? null,
    [detail, activeSuit]
  );

  if (!isOpen) return null;

  const wornScore = detail ? detail.scores[detail.wornSuit - 1] ?? 0 : 0;

  return createPortal(
    <div
      className="fixed inset-0 z-[100] flex items-center justify-center bg-ds-scrim p-4 backdrop-blur-sm"
      onClick={onClose}
    >
      <div
        className="flex max-h-[85vh] w-full max-w-[1020px] flex-col overflow-hidden rounded-card border border-base bg-surface shadow-ds-modal"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-base px-6 py-3">
          <div className="flex min-w-0 items-center gap-2">
            <Package size={18} className="shrink-0 text-primary" />
            <div className="min-w-0">
              <h2 className="truncate text-lg font-semibold text-main">
                {roleName}·{getBaseServerName(serverName)} 的装备
              </h2>
              {detail && (
                <p className="truncate text-xs text-muted">
                  {getBaseServerName(detail.serverName)} · {detail.level} 级
                  {detail.forceName ? ` · ${detail.forceName}` : ''}
                </p>
              )}
            </div>
          </div>
          <div className="flex shrink-0 items-center gap-3">
            <div className="hidden items-baseline gap-1.5 sm:flex">
              <span className="text-ds-xs text-muted">当前穿戴装分</span>
              <span className="font-mono text-lg font-bold tabular-nums text-main">
                {formatScore(wornScore)}
              </span>
            </div>
            <button
              type="button"
              onClick={onClose}
              aria-label="关闭"
              className="rounded-lg p-1.5 text-muted transition-colors hover:bg-base hover:text-main"
            >
              <X size={16} />
            </button>
          </div>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto px-6 py-3">
          {isLoading ? (
            <div className="flex min-h-[16rem] items-center justify-center">
              <LoadingSpinner text="正在读取装备数据" />
            </div>
          ) : error ? (
            <div className="flex min-h-[16rem] flex-col items-center justify-center rounded-card border border-ds-warning-soft bg-ds-warning-soft/40 px-4 py-3 text-center">
              <p className="text-sm text-ds-warning-strong">{error}</p>
              <p className="mt-1 text-xs text-muted">
                该角色的装备信息由茗伊插件在游戏内登录时写入，若从未登录过则没有数据
              </p>
            </div>
          ) : detail ? (
            <div className="flex min-h-0 flex-col gap-3">
              <div
                role="group"
                aria-label="切换套装"
                className="flex shrink-0 flex-wrap items-center gap-1.5"
              >
                {detail.suits.map((suit) => {
                  const active = suit.suitIndex === activeSuit;
                  const score = suit.authoritativeScore > 0 ? suit.authoritativeScore : suit.computedScore;
                  return (
                    <button
                      key={suit.suitIndex}
                      type="button"
                      aria-pressed={active}
                      onClick={() => setActiveSuit(suit.suitIndex)}
                      className={`rounded-tag border px-2.5 py-1 text-xs transition-colors ${
                        active
                          ? 'border-ds-success-soft bg-ds-success-soft text-ds-success-strong'
                          : 'border-base bg-surface text-muted hover:bg-base/60'
                      }`}
                    >
                      {SUIT_LABELS[suit.suitIndex] ?? `第 ${suit.suitIndex} 套`}
                      {suit.suitIndex === detail.wornSuit && '（穿戴中）'}
                      <span className="ml-1 font-mono tabular-nums">{formatScore(score)}</span>
                    </button>
                  );
                })}
              </div>

              {currentSuit && (
                <SuitPanel
                  key={currentSuit.suitIndex}
                  suit={currentSuit}
                  iconUrls={iconUrls}
                  forceId={detail.forceId}
                />
              )}
            </div>
          ) : (
            <div className="rounded-card border border-base bg-base/30 px-4 py-8 text-center">
              <p className="text-sm text-main">没有读取到该角色的装备数据</p>
              <p className="mt-1 text-xs text-muted">
                游戏内穿戴装备并重新登录后才会写入本地装备库
              </p>
            </div>
          )}
        </div>
      </div>
    </div>,
    document.body
  );
};

export default RoleEquipmentModal;
