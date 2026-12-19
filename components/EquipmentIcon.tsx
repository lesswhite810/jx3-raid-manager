import React, { useEffect, useState } from 'react';
import { Package } from 'lucide-react';

export type EquipmentIconSize = 'sm' | 'md' | 'lg';

export interface EquipmentIconProps {
  /** 装备名称，用于图片替代文本与降级图标的可访问名称。 */
  name: string;
  /** 完整图标地址；为空时直接渲染降级占位。 */
  iconUrl?: string | null;
  /** 图标尺寸，默认 md（36px）。 */
  size?: EquipmentIconSize;
  /** 边框色类名，默认 border-base；配装列表按装备品质传入 border-ds-quality-N。 */
  borderClassName?: string;
}

const BOX_SIZE_CLASS: Record<EquipmentIconSize, string> = {
  sm: 'h-7 w-7',
  md: 'h-9 w-9',
  lg: 'h-12 w-12',
};

const FALLBACK_ICON_SIZE: Record<EquipmentIconSize, number> = {
  sm: 13,
  md: 15,
  lg: 20,
};

/**
 * 装备图标共享组件：
 * - 有地址时渲染图片，加载失败（例如离线、图床不可达）自动降级为占位图标；
 * - 无地址时直接显示占位，不发起无效请求；
 * - iconUrl 变化（切换套装 / 重新读取）后重置失败状态再尝试。
 */
export const EquipmentIcon: React.FC<EquipmentIconProps> = ({
  name,
  iconUrl,
  size = 'md',
  borderClassName = 'border-base',
}) => {
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    setFailed(false);
  }, [iconUrl]);

  const boxSize = BOX_SIZE_CLASS[size];
  const fallbackIcon = FALLBACK_ICON_SIZE[size];

  if (!iconUrl || failed) {
    return (
      <span
        className={`${boxSize} inline-flex shrink-0 items-center justify-center rounded-tag border ${borderClassName} bg-base/50`}
        role="img"
        aria-label={name}
        title={name}
      >
        <Package size={fallbackIcon} className="text-muted" aria-hidden="true" />
      </span>
    );
  }

  return (
    <img
      src={iconUrl}
      alt={name}
      loading="lazy"
      onError={() => setFailed(true)}
      className={`${boxSize} shrink-0 rounded-tag border ${borderClassName} bg-base/50 object-cover`}
    />
  );
};

export default EquipmentIcon;
