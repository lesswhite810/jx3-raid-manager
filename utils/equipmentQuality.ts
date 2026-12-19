/**
 * 装备品质色：仅用于装备名称、品质星与装备图标边框（见 specs/design-tokens.md §1.6）。
 *
 * 品质颜色来自剑网 3 游戏内定义，不用于按钮、Tag 或通用状态。
 * 实际色值由 index.css 中亮 / 暗主题的 `--equip-quality-1..5` 变量提供。
 */

/** 品质档位 1..5 对应的静态 Tailwind 类名（必须完整书写，便于 Tailwind 扫描生成）。 */
const QUALITY_TEXT_CLASSES: readonly [string, string, string, string, string] = [
  'text-ds-quality-1',
  'text-ds-quality-2',
  'text-ds-quality-3',
  'text-ds-quality-4',
  'text-ds-quality-5',
];

const QUALITY_BORDER_CLASSES: readonly [string, string, string, string, string] = [
  'border-ds-quality-1',
  'border-ds-quality-2',
  'border-ds-quality-3',
  'border-ds-quality-4',
  'border-ds-quality-5',
];

/** 品质色在旧版装备弹窗中的十六进制取值（亮色主题的参考值，仅弹窗内联样式兼容使用）。 */
const QUALITY_HEX_COLORS: readonly [string, string, string, string, string] = [
  '#c8c8c8',
  '#2f9e44',
  '#1971c2',
  '#ae3ec9',
  '#f08c00',
];

/** 把任意数字品质档位夹到 1..5。 */
const clampQuality = (value: number): 1 | 2 | 3 | 4 | 5 => {
  if (!Number.isFinite(value)) return 1;
  const rounded = Math.round(value);
  if (rounded <= 1) return 1;
  if (rounded >= 5) return 5;
  return rounded as 1 | 2 | 3 | 4 | 5;
};

/**
 * 把品质值映射到 1..5 档：优先用 star（1..5）；缺失或越界时按本地品级 qualityLevel 回退分档。
 * 品级阈值沿用原装备弹窗：≥1500 橙、≥1200 紫、≥600 蓝，其余有品级为绿；都缺失按 1 品。
 */
export const resolveQualityTier = (
  star?: number | null,
  qualityLevel?: number | null,
): 1 | 2 | 3 | 4 | 5 => {
  if (typeof star === 'number' && Number.isFinite(star) && star >= 1 && star <= 5) {
    return clampQuality(star);
  }
  if (typeof qualityLevel !== 'number' || !Number.isFinite(qualityLevel) || qualityLevel <= 0) {
    return 1;
  }
  if (qualityLevel >= 1500) return 5;
  if (qualityLevel >= 1200) return 4;
  if (qualityLevel >= 600) return 3;
  return 2;
};

/** 装备名称 / 品质星使用的语义文本色类名。 */
export const qualityColor = (star?: number | null, qualityLevel?: number | null): string => {
  return QUALITY_TEXT_CLASSES[resolveQualityTier(star, qualityLevel) - 1];
};

/** 装备图标使用的语义边框色类名。 */
export const qualityBorderColor = (star?: number | null, qualityLevel?: number | null): string => {
  return QUALITY_BORDER_CLASSES[resolveQualityTier(star, qualityLevel) - 1];
};

/** 旧版装备弹窗内联样式使用的品质色十六进制值；新组件请改用 qualityColor / qualityBorderColor。 */
export const qualityHexColor = (star?: number | null, qualityLevel?: number | null): string => {
  return QUALITY_HEX_COLORS[resolveQualityTier(star, qualityLevel) - 1];
};
