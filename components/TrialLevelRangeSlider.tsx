import React, { useCallback, useEffect, useRef, useState } from 'react';

export interface LevelRange {
    min: number;
    max: number;
}

interface TrialLevelRangeSliderProps {
    /** 可选区间的上下界，来自当前装备目录。 */
    bounds: LevelRange;
    value: LevelRange;
    onChange: (value: LevelRange) => void;
    disabled?: boolean;
    /** 用于给两个滑块拼接 aria-label，例如「最低品级」。 */
    minLabel?: string;
    maxLabel?: string;
}

const clamp = (value: number, min: number, max: number): number => Math.max(min, Math.min(value, max));

/**
 * 品级双滑块。
 *
 * 上一版是 `div` + `onPointerDown` 自绘的，鼠标能拖但键盘完全无法操作，
 * 屏幕阅读器也读不出当前值。这里两个滑块都用 `role="slider"` + `tabIndex`，
 * 补齐方向键 / Home / End 操作与 aria 数值，鼠标拖动只是其中一种输入方式。
 */
export const TrialLevelRangeSlider: React.FC<TrialLevelRangeSliderProps> = ({
    bounds,
    value,
    onChange,
    disabled = false,
    minLabel = '最低品级',
    maxLabel = '最高品级',
}) => {
    const trackRef = useRef<HTMLDivElement>(null);
    const [dragging, setDragging] = useState<'min' | 'max' | null>(null);
    const span = Math.max(1, bounds.max - bounds.min);

    const toPercent = useCallback((level: number): number => (
        clamp(((level - bounds.min) / span) * 100, 0, 100)
    ), [bounds.min, span]);

    const emit = useCallback((edge: 'min' | 'max', level: number) => {
        const next = clamp(Math.round(level), bounds.min, bounds.max);
        if (edge === 'min') {
            onChange({ min: clamp(next, bounds.min, value.max), max: value.max });
            return;
        }
        onChange({ min: value.min, max: clamp(next, value.min, bounds.max) });
    }, [bounds.max, bounds.min, onChange, value.max, value.min]);

    /** 点击轨道时把更近的那个滑块挪到点击位置，和原生双滑块控件行为一致。 */
    const handleTrackPointerDown = (event: React.PointerEvent<HTMLDivElement>) => {
        if (disabled || !trackRef.current) return;
        const rect = trackRef.current.getBoundingClientRect();
        if (rect.width <= 0) return;
        const ratio = clamp((event.clientX - rect.left) / rect.width, 0, 1);
        const clicked = Math.round(bounds.min + ratio * span);
        const edge = Math.abs(clicked - value.min) <= Math.abs(clicked - value.max) ? 'min' : 'max';
        emit(edge, clicked);
        setDragging(edge);
    };

    useEffect(() => {
        if (!dragging) return;
        const handlePointerMove = (event: PointerEvent) => {
            const rect = trackRef.current?.getBoundingClientRect();
            if (!rect || rect.width <= 0) return;
            const ratio = clamp((event.clientX - rect.left) / rect.width, 0, 1);
            emit(dragging, bounds.min + ratio * span);
        };
        const stop = () => setDragging(null);
        window.addEventListener('pointermove', handlePointerMove);
        window.addEventListener('pointerup', stop);
        window.addEventListener('pointercancel', stop);
        return () => {
            window.removeEventListener('pointermove', handlePointerMove);
            window.removeEventListener('pointerup', stop);
            window.removeEventListener('pointercancel', stop);
        };
    }, [bounds.min, dragging, emit, span]);

    const handleKeyDown = (edge: 'min' | 'max') => (event: React.KeyboardEvent<HTMLDivElement>) => {
        if (disabled) return;
        const current = edge === 'min' ? value.min : value.max;
        const step = event.shiftKey ? 10 : 1;
        let next: number | null = null;
        switch (event.key) {
            case 'ArrowLeft':
            case 'ArrowDown':
                next = current - step;
                break;
            case 'ArrowRight':
            case 'ArrowUp':
                next = current + step;
                break;
            case 'PageDown':
                next = current - 50;
                break;
            case 'PageUp':
                next = current + 50;
                break;
            case 'Home':
                next = bounds.min;
                break;
            case 'End':
                next = bounds.max;
                break;
            default:
                return;
        }
        event.preventDefault();
        emit(edge, next);
    };

    const minPercent = toPercent(value.min);
    const maxPercent = toPercent(value.max);
    const thumbClass = (edge: 'min' | 'max'): string => [
        'absolute top-1/2 h-4 w-4 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 bg-surface',
        'transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ds-success-strong',
        disabled
            ? 'cursor-not-allowed border-base'
            : 'cursor-grab border-ds-success-strong active:cursor-grabbing hover:bg-ds-success-soft',
        dragging === edge ? 'z-30 bg-ds-success-soft' : 'z-20',
    ].join(' ');

    return (
        <div className="flex items-center gap-2">
            <div
                ref={trackRef}
                onPointerDown={handleTrackPointerDown}
                // mx-3 给两端滑块留出半个圆身的余量：滑块用 -translate-x-1/2 居中在轨道端点上，
                // 端点贴边时圆身会探出轨道、压到相邻的输入框和按钮上。用 margin 而不是 padding，
                // 是因为 padding 会被算进 getBoundingClientRect，让拖动位置换算整体偏移。
                className={`relative mx-3 h-4 flex-1 touch-none select-none ${disabled ? 'cursor-not-allowed' : 'cursor-pointer'}`}
            >
                <div className="absolute inset-x-0 top-1/2 h-1.5 -translate-y-1/2 rounded-full border border-base bg-surface" />
                <div
                    className="absolute top-1/2 h-1.5 -translate-y-1/2 rounded-full bg-ds-success-soft"
                    style={{ left: `${minPercent}%`, width: `${Math.max(0, maxPercent - minPercent)}%` }}
                />
                <div
                    role="slider"
                    tabIndex={disabled ? -1 : 0}
                    aria-label={minLabel}
                    aria-valuemin={bounds.min}
                    aria-valuemax={value.max}
                    aria-valuenow={value.min}
                    aria-valuetext={`${value.min} 品`}
                    aria-disabled={disabled || undefined}
                    onKeyDown={handleKeyDown('min')}
                    onPointerDown={event => {
                        if (disabled) return;
                        event.stopPropagation();
                        setDragging('min');
                    }}
                    className={thumbClass('min')}
                    style={{ left: `${minPercent}%` }}
                />
                <div
                    role="slider"
                    tabIndex={disabled ? -1 : 0}
                    aria-label={maxLabel}
                    aria-valuemin={value.min}
                    aria-valuemax={bounds.max}
                    aria-valuenow={value.max}
                    aria-valuetext={`${value.max} 品`}
                    aria-disabled={disabled || undefined}
                    onKeyDown={handleKeyDown('max')}
                    onPointerDown={event => {
                        if (disabled) return;
                        event.stopPropagation();
                        setDragging('max');
                    }}
                    className={thumbClass('max')}
                    style={{ left: `${maxPercent}%` }}
                />
            </div>
        </div>
    );
};
