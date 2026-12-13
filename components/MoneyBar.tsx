import { GOLD_PER_ZHUAN } from '../utils/goldFormat';

/**
 * 游戏风格金钱栏：金额按 砖/金/银/铜 拆段，数字后跟对应货币图标。
 *
 * - 数据层仍以「金」为单位（1砖 = 10000金，1金 = 100银 = 10000铜）。
 * - 零值段自动省略（与游戏内金钱栏一致）；金额为 0 时显示「0 + 金图标」。
 * - 负数在首个数字前显示「-」。
 * - 金额含小数时自动折算银/铜；整数金额不会出现银/铜段。
 */

/** 1 金对应的铜（最小单位），用于整数化拆分，避免浮点误差 */
const COPPER_PER_GOLD = 10000;

interface MoneySegment {
  kind: 'zhuan' | 'gold' | 'silver' | 'copper';
  value: number;
}

interface MoneyBarProps {
  /** 金额，单位：金（支持小数，小数部分折算银/铜） */
  amount: number;
  /** 图标显示高度（px），默认 16，与正文数字等高协调 */
  iconSize?: number;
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

/** 金砖图标为竖长条，同等高度下略窄，稍作补偿使其视觉宽度与其他图标一致 */
const WIDER_ICON_KINDS: MoneySegment['kind'][] = ['zhuan'];

export const MoneyBar = ({ amount, iconSize = 16, className = '' }: MoneyBarProps) => {
  const segments = splitSegments(amount);

  return (
    <span className={`inline-flex items-center gap-1 align-baseline ${className}`}>
      {segments.map((seg) => {
        const width = WIDER_ICON_KINDS.includes(seg.kind)
          ? Math.round(iconSize * (seg.kind === 'zhuan' ? 0.9 : 1))
          : undefined;
        return (
          <span key={seg.kind} className="inline-flex items-center gap-0.5">
            <span className="tabular-nums">{seg.value.toLocaleString()}</span>
            <img
              src={ICON_BY_KIND[seg.kind]}
              alt={seg.kind}
              draggable={false}
              style={{ height: iconSize, width: width ? `${width}px` : 'auto' }}
            />
          </span>
        );
      })}
    </span>
  );
};
