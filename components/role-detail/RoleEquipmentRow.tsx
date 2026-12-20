import React, { useEffect, useId, useMemo, useState } from 'react';
import { ChevronDown } from 'lucide-react';
import type { EquipmentItem } from '../../services/equipmentLibrary';
import { getEnchantPrimaryInfos, getItemIconIdsByName } from '../../services/jx3BoxApi';
import type { JX3EnchantPrimary } from '../../services/jx3BoxApi';
import { EquipmentIcon } from '../EquipmentIcon';
import { ItemDetailCard } from '../RoleEquipmentModal';
import {
  formatEquipmentNumber,
  frameIconUrl,
  getBigEnchantRawText,
  getSlotLabel,
  hasActiveUseEffect,
  simplifyBigEnchantText,
  simplifyFeaEnchantLines,
  simplifySmallEnchantText,
} from '../../utils/equipmentSlots';
import { qualityBorderColor, qualityColor } from '../../utils/equipmentQuality';

/* -------------------------------------------------------------------------- */
/* 附魔主表名称：会话内按 ID 缓存，同批请求复用，失败静默降级                      */
/* -------------------------------------------------------------------------- */

const enchantPrimaryCache = new Map<number, JX3EnchantPrimary | null>();
let pendingEnchantPrimaryRequest: Promise<void> | null = null;

/**
 * 附魔图标：按名称反查，会话内缓存。
 *
 * `/enchant/primary` 的 `icon` 字段不可靠（大附魔全为 null、小附魔约三分之一有值），
 * 附魔图标主要靠名称查 `/item/search` 的 `IconID`（`getItemIconIdsByName`）。
 */
const enchantIconCache = new Map<string, number>();
let pendingEnchantIconRequest: Promise<void> | null = null;

const ensureEnchantPrimaryLoaded = (ids: number[]): Promise<void> => {
  const missing = ids.filter((id) => id > 0 && !enchantPrimaryCache.has(id));
  if (missing.length === 0) return Promise.resolve();
  if (pendingEnchantPrimaryRequest) {
    return pendingEnchantPrimaryRequest.then(() => ensureEnchantPrimaryLoaded(missing));
  }
  pendingEnchantPrimaryRequest = getEnchantPrimaryInfos(missing)
    .then((infos) => {
      missing.forEach((id) => enchantPrimaryCache.set(id, infos.get(id) ?? null));
    })
    .catch(() => {
      missing.forEach((id) => enchantPrimaryCache.set(id, null));
    })
    .finally(() => {
      pendingEnchantPrimaryRequest = null;
    });
  return pendingEnchantPrimaryRequest;
};

/** 按名称批量补齐附魔图标；查不到的名称记为 0，不再重复请求。 */
const ensureEnchantIconsLoaded = (names: string[]): Promise<void> => {
  const missing = Array.from(new Set(names.filter((name) => name.length > 0 && !enchantIconCache.has(name))));
  if (missing.length === 0) return Promise.resolve();
  if (pendingEnchantIconRequest) {
    return pendingEnchantIconRequest.then(() => ensureEnchantIconsLoaded(missing));
  }
  pendingEnchantIconRequest = getItemIconIdsByName(missing)
    .then((iconIds) => {
      missing.forEach((name) => enchantIconCache.set(name, iconIds.get(name) ?? 0));
    })
    .catch(() => {
      missing.forEach((name) => enchantIconCache.set(name, 0));
    })
    .finally(() => {
      pendingEnchantIconRequest = null;
    });
  return pendingEnchantIconRequest;
};

/** 仅测试用：预置附魔主表缓存（服务端渲染不触发 useEffect，可取到名称）。 */
export const seedEnchantPrimaryCacheForTest = (
  entries: Array<[number, JX3EnchantPrimary | null]>,
): void => {
  entries.forEach(([id, info]) => enchantPrimaryCache.set(id, info));
};

/** 仅测试用：预置附魔图标缓存（服务端渲染不触发 useEffect，可取到图标）。 */
export const seedEnchantIconCacheForTest = (entries: Array<[string, number]>): void => {
  entries.forEach(([name, iconFrame]) => enchantIconCache.set(name, iconFrame));
};

/** 仅测试用：清空附魔主表与图标缓存（避免用例间互相影响）。 */
export const resetEnchantPrimaryCacheForTest = (): void => {
  enchantPrimaryCache.clear();
  pendingEnchantPrimaryRequest = null;
  enchantIconCache.clear();
  pendingEnchantIconRequest = null;
};

/** 游戏内小图标（五行石孔 / 附魔）：加载失败隐藏图片但保留文本。 */
const FrameIcon: React.FC<{ frame: number; className?: string }> = ({ frame, className }) => {
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    setFailed(false);
  }, [frame]);
  if (!(frame > 0) || failed) return null;
  return (
    <img
      src={frameIconUrl(frame)}
      alt=""
      aria-hidden="true"
      loading="lazy"
      className={className}
      onError={() => setFailed(true)}
    />
  );
};

/** ③ 品质等级 + 装备分数一行文本；省略空品质与为 0 的精炼 / 镶嵌加成。 */
const buildScoreLine = (item: EquipmentItem): string => {
  const segments: string[] = [];
  if (item.qualityLevel !== null && item.qualityLevel !== undefined && item.qualityLevel > 0) {
    segments.push(`品质等级 ${formatEquipmentNumber(item.qualityLevel)}`);
  }
  const extras: string[] = [];
  if (item.refineBonus > 0) extras.push(`精炼 +${formatEquipmentNumber(item.refineBonus)}`);
  if (item.gemBonus > 0) extras.push(`镶嵌 +${formatEquipmentNumber(item.gemBonus)}`);
  let scoreText = `装备分数 ${formatEquipmentNumber(item.totalScore)}`;
  if (extras.length > 0) {
    scoreText += `（基础 ${formatEquipmentNumber(item.baseScore)}，${extras.join('，')}）`;
  }
  segments.push(scoreText);
  return segments.join(' · ');
};

/** 第二行属性短词：只取绿色（战斗）属性名，去掉「等级」二字，按出现顺序去重。 */
const getAttributeShortWords = (item: EquipmentItem): string[] => {
  const attributes = Array.isArray(item.attributes) ? item.attributes : [];
  const words: string[] = [];
  attributes.forEach((attribute) => {
    if (attribute.color !== 'green') return;
    const word = (attribute.name ?? '').replace(/等级$/, '').trim();
    if (word.length > 0 && !words.includes(word)) words.push(word);
  });
  return words;
};

interface EnchantEntry {
  id: number;
  name: string;
  iconFrame: number;
}

export interface RoleEquipmentRowProps {
  item: EquipmentItem;
  iconUrl?: string;
  expanded: boolean;
  onToggle: () => void;
  /** 当前套装已穿戴的装备名集合，用于套装件高亮 */
  wornNames?: Set<string>;
}

export const RoleEquipmentRow: React.FC<RoleEquipmentRowProps> = ({
  item,
  iconUrl,
  expanded,
  onToggle,
  wornNames,
}) => {
  const idBase = useId();
  const nameId = `${idBase}-name`;
  const detailsId = `${idBase}-details`;

  const slotLabel =
    getSlotLabel(item.slotIndex) || (item.slotName ?? '').trim() || `部位 ${item.slotIndex}`;
  const qualityTextClass = qualityColor(item.star, item.qualityLevel);
  const qualityBorderClass = qualityBorderColor(item.star, item.qualityLevel);
  const hasEffect = hasActiveUseEffect(item);

  const attributes = Array.isArray(item.attributes) ? item.attributes : [];
  const sockets = Array.isArray(item.gemSockets) ? item.gemSockets : [];
  const equippedSockets = sockets.filter((socket) => !socket.isEmpty);

  const feaWords = simplifyFeaEnchantLines(item.feaEnchantLines);
  const smallEnchantShort = simplifySmallEnchantText(item.temporaryEnchantText);
  const bigEnchantShort = simplifyBigEnchantText(getBigEnchantRawText(item));
  const attributeWords = getAttributeShortWords(item);

  const enchantIds = useMemo(
    () =>
      [item.feaEnchant, item.temporaryEnchantItemId, item.permanentEnchantItemId].filter((id) => id > 0),
    [item.feaEnchant, item.temporaryEnchantItemId, item.permanentEnchantItemId],
  );
  const enchantKey = enchantIds.join(',');
  const [, setEnchantVersion] = useState(0);

  useEffect(() => {
    if (enchantIds.length === 0) return;
    let cancelled = false;
    void ensureEnchantPrimaryLoaded(enchantIds).then(() => {
      if (!cancelled) setEnchantVersion((value) => value + 1);
    });
    return () => {
      cancelled = true;
    };
  }, [enchantIds, enchantKey]);

  const enchantEntries: EnchantEntry[] = [];
  const pushEnchant = (
    id: number,
    fallbackName: string,
    fallbackIcon: number,
    preferFallback = false,
  ): void => {
    if (!(id > 0)) return;
    const info = enchantPrimaryCache.get(id) ?? null;
    const name = (info?.Name ?? '').trim() || fallbackName;
    const iconFromInfo = typeof info?.icon === 'number' && info.icon > 0 ? info.icon : 0;
    const iconFromName = name.length > 0 ? enchantIconCache.get(name) ?? 0 : 0;
    if (name.length === 0 && iconFromInfo === 0 && fallbackIcon === 0) return;
    const iconFrame = preferFallback
      ? fallbackIcon || iconFromInfo || iconFromName
      : iconFromInfo || iconFromName || fallbackIcon;
    enchantEntries.push({ id, name, iconFrame });
  };
  // 五彩石图标本地就有（stoneIconFrame），优先用它；
  // 大小附魔没有本地图标，且 41 / 44 是界面贴图而非附魔图标，查不到时宁可不显示图标。
  pushEnchant(item.feaEnchant, feaWords.join(' · '), item.stoneIconFrame, true);
  pushEnchant(item.temporaryEnchantItemId, bigEnchantShort ?? '', 0);
  pushEnchant(item.permanentEnchantItemId, smallEnchantShort ?? '', 0);

  // 名称齐了再按名称补齐图标：命中前该行只显示名称，不阻塞列表渲染。
  // 已经有本地图标的（五彩石 stoneIconFrame）不参与名称反查。
  const enchantNamesKey = enchantEntries
    .filter((entry) => entry.iconFrame <= 0 && entry.name.length > 0)
    .map((entry) => entry.name)
    .join('\n');
  const hasEnchantNameWithoutIcon = enchantNamesKey
    .split('\n')
    .some((name) => name.length > 0 && !enchantIconCache.has(name));

  useEffect(() => {
    if (!hasEnchantNameWithoutIcon) return;
    const names = enchantNamesKey.split('\n').filter((name) => name.length > 0);
    if (names.length === 0) return;
    let cancelled = false;
    void ensureEnchantIconsLoaded(names).then(() => {
      if (!cancelled) setEnchantVersion((value) => value + 1);
    });
    return () => {
      cancelled = true;
    };
  }, [enchantNamesKey, hasEnchantNameWithoutIcon]);

  const scoreLine = buildScoreLine(item);

  return (
    <div
      role="region"
      aria-labelledby={nameId}
      className={`rounded-tag border transition-colors ${
        expanded
          ? 'border-ds-success-soft bg-ds-success-soft/40'
          : 'border-transparent hover:bg-base/60'
      }`}
    >
      {/* 四列紧凑摘要行（整行可点展开详情） */}
      <div
        role="button"
        tabIndex={0}
        aria-label={expanded ? `收起${item.name || slotLabel}详情` : `展开${item.name || slotLabel}详情`}
        aria-expanded={expanded}
        aria-controls={detailsId}
        title={expanded ? '收起详情' : '展开详情'}
        onClick={onToggle}
        onKeyDown={(event) => {
          if (event.key === 'Enter' || event.key === ' ') {
            event.preventDefault();
            onToggle();
          }
        }}
        className="grid min-h-16 cursor-pointer grid-cols-[auto_minmax(0,1fr)_auto_minmax(0,1fr)_auto] items-center gap-x-3 px-3 py-2"
      >
        <EquipmentIcon
          name={item.name || slotLabel}
          iconUrl={iconUrl}
          size="lg"
          borderClassName={qualityBorderClass}
        />

        {/* 第 2 列：名称 + 精炼 / 品质等级 + 属性短词 */}
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-x-1.5 gap-y-1">
            <span id={nameId} className={`break-words text-sm font-medium ${qualityTextClass}`}>
              {item.name || slotLabel}
            </span>
            <span className={`whitespace-nowrap text-xs tabular-nums ${qualityTextClass}`}>
              {`(${item.strength})`}
            </span>
            {item.notStrengthened && (
              <span className="rounded-tag bg-ds-warning-soft px-1.5 text-ds-xs leading-5 text-ds-warning-strong">
                未强化(限时)
              </span>
            )}
            {hasEffect && (
              <span className="rounded-tag bg-ds-success-soft px-1.5 text-ds-xs leading-5 text-ds-success-strong">
                特效
              </span>
            )}
          </div>
          <div className="mt-0.5 flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
            {item.qualityLevel !== null && item.qualityLevel !== undefined && item.qualityLevel > 0 && (
              <span className="font-mono text-xs tabular-nums text-muted">
                {formatEquipmentNumber(item.qualityLevel)}
              </span>
            )}
            {attributeWords.length > 0 && (
              <span className="text-xs text-ds-fg">{attributeWords.join('、')}</span>
            )}
          </div>
        </div>

        {/* 第 3 列：部位名 + 已镶嵌五行石图标 */}
        <div className="min-w-0">
          <p className="text-xs leading-5 text-ds-fg">{slotLabel}</p>
          <div className="mt-0.5 flex flex-wrap items-center gap-1">
            {equippedSockets.map((socket, index) => (
              <FrameIcon
                key={`${socket.iconFrame}-${index}`}
                frame={socket.iconFrame}
                className="h-5 w-5 shrink-0"
              />
            ))}
          </div>
        </div>

        {/* 第 4 列：五彩石 → 大附魔 → 小附魔 名称堆叠 */}
        <div className="flex min-w-0 flex-col gap-y-0.5">
          {enchantEntries.map((entry) => (
            <span key={entry.id} className="flex min-w-0 items-center gap-1.5 text-xs">
              <FrameIcon frame={entry.iconFrame} className="h-4 w-4 shrink-0" />
              <span className="break-words text-ds-quality-4">{entry.name}</span>
            </span>
          ))}
        </div>

        <ChevronDown
          aria-hidden="true"
          className={`h-3.5 w-3.5 shrink-0 text-muted transition-transform ${
            expanded ? 'rotate-180' : ''
          }`}
        />
      </div>

      {expanded && (
        <div id={detailsId} className="border-t border-base px-3 pb-3 pt-2">
          {/* 折叠态隐藏的完整数值与文本：装备分数 / 全部属性 / 五行石 / 五彩石 */}
          <div className="flex flex-col gap-y-1 text-xs leading-relaxed">
            <p className="break-words text-muted">{scoreLine}</p>
            {attributes.length > 0 && (
              <div className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5">
                <span className="shrink-0 font-medium text-muted">属性</span>
                {attributes.map((attribute, index) => (
                  <span key={`${attribute.name}-${index}`} className="whitespace-nowrap">
                    <span className="text-ds-fg">
                      {`${attribute.name} ${formatEquipmentNumber(attribute.base)}`}
                    </span>
                    {attribute.bonus > 0 && (
                      <span className="font-mono tabular-nums text-ds-success-strong">
                        {` (+${formatEquipmentNumber(attribute.bonus)})`}
                      </span>
                    )}
                  </span>
                ))}
              </div>
            )}

            {sockets.length > 0 && (
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                <span className="shrink-0 font-medium text-muted">五行石</span>
                {sockets.map((socket, index) => {
                  const rawText = (socket.text ?? '').trim();
                  let displayText = rawText;
                  if (socket.isEmpty) {
                    displayText = rawText.includes('（空孔）') ? rawText : `${rawText}（空孔）`;
                  } else if (displayText.length === 0) {
                    displayText = '无';
                  }
                  return (
                    <span
                      key={`${socket.iconFrame}-${index}`}
                      className="inline-flex max-w-full items-center gap-1"
                    >
                      <FrameIcon frame={socket.iconFrame} className="h-4 w-4 shrink-0" />
                      <span className={`break-words ${socket.isEmpty ? 'text-ds-fg-mute' : 'text-ds-fg'}`}>
                        {displayText}
                      </span>
                    </span>
                  );
                })}
              </div>
            )}

            {feaWords.length > 0 && (
              <div className="flex flex-wrap items-center gap-x-1.5 gap-y-0.5">
                <span className="shrink-0 font-medium text-muted">五彩石</span>
                <FrameIcon
                  frame={enchantEntries[0]?.id === item.feaEnchant && enchantEntries[0]?.iconFrame > 0
                    ? enchantEntries[0].iconFrame
                    : item.stoneIconFrame}
                  className="h-4 w-4 shrink-0"
                />
                <span className="min-w-0 break-words">
                  {enchantEntries[0]?.id === item.feaEnchant && enchantEntries[0]?.name && (
                    <>
                      <span className="text-ds-fg">{enchantEntries[0].name}</span>
                      <span className="text-muted">{' · '}</span>
                    </>
                  )}
                  <span className="text-ds-fg-mute">{feaWords.join(' · ')}</span>
                </span>
              </div>
            )}

            {smallEnchantShort && (
              <p className="break-words">
                <span className="font-medium text-muted">小附魔：</span>
                <span className="text-ds-fg">{smallEnchantShort}</span>
              </p>
            )}
            {bigEnchantShort && (
              <p className="break-words">
                <span className="font-medium text-muted">大附魔：</span>
                <span className="text-ds-fg">{bigEnchantShort}</span>
              </p>
            )}
          </div>

          <div className="mt-2">
            <ItemDetailCard
              item={item}
              slotLabel={slotLabel}
              iconUrl={iconUrl}
              wornNames={wornNames}
              variant="detail"
            />
          </div>
        </div>
      )}
    </div>
  );
};

export default RoleEquipmentRow;
