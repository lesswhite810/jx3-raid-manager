import { GOLD_PER_ZHUAN } from '../utils/goldFormat';

/**
 * 游戏风格金钱栏：金额按 砖/金/银/铜 拆段，数字后跟对应货币图标。
 *
 * - 数据层仍以「金」为单位（1砖 = 10000金，1金 = 100银 = 10000铜）。
 * - 零值段自动省略（与游戏内金钱栏一致）；金额为 0 时显示「0 + 金图标」。
 * - 负数在首个数字前显示「-」。
 * - 金额含小数时自动折算银/铜；整数金额不会出现银/铜段。
 *
 * 图标尺寸按数字字号的 em 计算（略高于 x-height、低于数字高度），
 * 这样大字号场景不会把位图图标放大到发糊、也不会让扁宽元宝压过数字。
 */

/** 1 金对应的铜（最小单位），用于整数化拆分，避免浮点误差 */
const COPPER_PER_GOLD = 10000;

interface MoneySegment {
  kind: 'zhuan' | 'gold' | 'silver' | 'copper';
  value: number;
}

/**
 * 图标高度相对数字字号的倍率。0.6em 介于 x-height（约 0.5em）与数字高度
 * （约 0.7em）之间，让图标随所在文本字号缩放并作为「单位」而非「主角」。
 */
const DEFAULT_ICON_EM = 0.6;

interface MoneyBarProps {
  /** 金额，单位：金（支持小数，小数部分折算银/铜） */
  amount: number;
  /**
   * 图标高度 = 数字字号 × iconEm × 光学因子。默认 0.6。
   */
  iconEm?: number;
  /** 数字与图标、段与段之间的附加 class（如颜色用 ds-success） */
  className?: string;
}

/** 拆分为 砖/金/银/铜 各段（仅保留非零段；全零时保留金段） */
const splitSegments = (amount: number): MoneySegment[] => {
  const safe = Number.isFinite(amount) ? amount : 0;
  const negative = safe < 0;
  const copper = Math.round(Math.abs(safe) * COPPER_PER_GOLD);

  const zhuan = Math.floor(copper / (GOLD_PER_ZHUAN * COPPER_PER_GOLD));
  const gold = Math.floor(copper / COPPER_PER_GOLD) % GOLD_PER_ZHUAN;
  const silver = Math.floor(copper / 100) % 100;
  const copperPart = copper % 100;

  const segments: MoneySegment[] = [];
  if (zhuan > 0) segments.push({ kind: 'zhuan', value: zhuan });
  if (gold > 0 || zhuan > 0) segments.push({ kind: 'gold', value: gold });
  if (silver > 0) segments.push({ kind: 'silver', value: silver });
  if (copperPart > 0) segments.push({ kind: 'copper', value: copperPart });
  if (segments.length === 0) segments.push({ kind: 'gold', value: 0 });

  if (negative) segments[0] = { ...segments[0], value: -segments[0].value };
  return segments;
};

const ICON_BY_KIND: Record<MoneySegment['kind'], string> = {
  zhuan: '/money-icons/zhuan.png',
  gold: '/money-icons/jin.png',
  silver: '/money-icons/yin.png',
  copper: '/money-icons/tong.png',
};

const ALT_BY_KIND: Record<MoneySegment['kind'], string> = {
  zhuan: '砖',
  gold: '金',
  silver: '银',
  copper: '铜',
};

/**
 * 视觉均衡因子：四种源图形状差异大（元宝扁宽 20x13、铜钱方正 18x18、金砖斜置条 22x24），
 * 等高渲染会造成体量不一（同为 16px 高时，金元宝不透明像素面积约为金砖的 1.8 倍）。
 * 因子按各图标墨水面积（不透明像素量）归一计算，再向等高方向折中 50%：
 * 折中既抵消圆形图案的视觉膨胀偏误（圆在等面积下显大），也避免金砖超过数字行高。
 */
const OPTICAL_HEIGHT_FACTOR: Record<MoneySegment['kind'], number> = {
  zhuan: 1.1,
  gold: 0.86,
  silver: 0.87,
  copper: 1.0,
};

export const MoneyBar = ({ amount, iconEm, className = '' }: MoneyBarProps) => {
  const segments = splitSegments(amount);
  const em = iconEm ?? DEFAULT_ICON_EM;

  return (
    <span className={`inline-flex items-center gap-1 align-baseline ${className}`}>
      {segments.map((seg) => {
        const factor = OPTICAL_HEIGHT_FACTOR[seg.kind];
        const height = `${Math.round(em * factor * 100) / 100}em`;
        return (
          <span key={seg.kind} className="inline-flex items-center gap-0.5">
            <span className="tabular-nums">{seg.value.toLocaleString('zh-CN')}</span>
            <img
              src={ICON_BY_KIND[seg.kind]}
              alt={ALT_BY_KIND[seg.kind]}
              draggable={false}
              style={{ height }}
            />
          </span>
        );
      })}
    </span>
  );
};
