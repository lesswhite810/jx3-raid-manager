import React, { useEffect, useId, useMemo, useState } from 'react';
import { Check, Loader2, Package, X } from 'lucide-react';
import { JX3Equip } from '../services/jx3BoxApi';
import {
    filterTrialDrawEquipments,
    getTrialDrawEquipmentAttributes,
    getTrialDrawEquipmentBindLabel,
    getTrialDrawEquipmentLevelBounds,
    getTrialDrawEquipmentSlot,
    TRIAL_DRAW_ATTRIBUTE_FILTERS,
    TRIAL_DRAW_SCHOOL_FILTERS,
    TrialDrawSchoolFilter,
} from '../utils/trialDrawEquipmentFilters';
import { LevelRange, TrialLevelRangeSlider } from './TrialLevelRangeSlider';

export type TrialEquipmentCatalogState = 'loading' | 'ready' | 'empty' | 'error';

interface TrialEquipmentPickerProps {
    equipments: JX3Equip[];
    catalogState: TrialEquipmentCatalogState;
    catalogMessage?: string | null;
    selectedEquipmentId?: string;
    onSelect: (equipmentId: string) => Promise<void> | void;
    onClear: () => Promise<void> | void;
    isSaving?: boolean;
    /** 选择器内最多渲染的结果数，避免历史目录过大时影响弹窗响应。 */
    maxResults?: number;
}

const clamp = (value: number, min: number, max: number): number => Math.max(min, Math.min(value, max));

const getInitialLevelRange = (bounds: { min: number; max: number } | null): { min: number; max: number } | null => (
    bounds ? { min: bounds.min, max: bounds.max } : null
);

/**
 * 清空当前这张的装备。
 *
 * 原来是夹在筛选区和结果列表之间的一条整行黄底按钮，位置既不在「当前记了什么」旁边，
 * 也不在操作结果旁边，视觉上像一条提示而不是按钮。改为跟随当前装备信息条出现，
 * 让「看到现在记的是哪件」和「把这件清掉」在同一处发生。
 */
const EquipmentClearAction: React.FC<{ disabled: boolean; onClear: () => Promise<void> | void }> = ({ disabled, onClear }) => (
    <button type="button" disabled={disabled} onClick={onClear} className="inline-flex shrink-0 items-center gap-1 rounded-tag border border-ds-warning-soft bg-surface px-2 py-1 text-ds-xs font-medium text-ds-warning-strong transition-colors hover:bg-ds-warning-soft disabled:cursor-not-allowed disabled:opacity-60">
        {disabled ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <X className="h-3.5 w-3.5" />}清空这张的装备
    </button>
);

/**
 * 「当前这张记的是哪件」+「清空」。
 *
 * 清空按钮原来单独占一条整行黄底，夹在筛选区和结果列表中间：既不在被清对象旁边，
 * 也不在结果旁边，读起来像一条提示条而不是可点的操作。现在把它绑到当前装备这一行，
 * 看到记的是哪件的同时就能清掉它，位置和语义都对齐。
 */
const SelectedEquipmentBar: React.FC<{
    equipment: JX3Equip | null;
    equipmentId: string;
    disabled: boolean;
    onClear: () => Promise<void> | void;
}> = ({ equipment, equipmentId, disabled, onClear }) => (
    <div className="flex flex-wrap items-center gap-2 rounded-card border border-ds-success-soft bg-ds-success-soft/60 px-2.5 py-2 text-xs">
        <span className="font-medium text-ds-success-strong">当前这张</span>
        <span className="min-w-0 flex-1 truncate text-main">
            {equipment ? `${equipment.Name} · ${getTrialDrawEquipmentSlot(equipment)} · ${equipment.Level} 品` : `装备 ID ${equipmentId}`}
        </span>
        <EquipmentClearAction disabled={disabled} onClear={onClear} />
    </div>
);

/**
 * 试炼装备筛选与选择面板。
 *
 * 手工记录和自动逐次翻牌共用该组件；调用方只负责提供经各自来源校验后的目录，
 * 并在选择后写入自己的草稿或当前翻牌子记录。
 */
export const TrialEquipmentPicker: React.FC<TrialEquipmentPickerProps> = ({
    equipments,
    catalogState,
    catalogMessage,
    selectedEquipmentId = '',
    onSelect,
    onClear,
    isSaving = false,
    maxResults = 80,
}) => {
    const [selectedType, setSelectedType] = useState('全部');
    const [selectedBindType, setSelectedBindType] = useState<number | null>(null);
    const [selectedSchool, setSelectedSchool] = useState<TrialDrawSchoolFilter>('全部');
    const [attributeFilters, setAttributeFilters] = useState<Set<string>>(new Set());
    const levelBounds = useMemo(() => getTrialDrawEquipmentLevelBounds(equipments), [equipments]);
    const [selectedLevels, setSelectedLevels] = useState<LevelRange | null>(() => getInitialLevelRange(levelBounds));
    const [minLevelInput, setMinLevelInput] = useState('');
    const [maxLevelInput, setMaxLevelInput] = useState('');
    const levelRangeDescriptionId = useId();

    useEffect(() => {
        if (!levelBounds) {
            setSelectedLevels(null);
            setMinLevelInput('');
            setMaxLevelInput('');
            return;
        }

        setSelectedLevels(current => {
            const previous = current ?? getInitialLevelRange(levelBounds);
            if (!previous) return null;
            const min = clamp(previous.min, levelBounds.min, levelBounds.max);
            const max = clamp(Math.max(previous.max, min), min, levelBounds.max);
            setMinLevelInput(String(min));
            setMaxLevelInput(String(max));
            return { min, max };
        });
    }, [levelBounds]);

    const types = useMemo(() => ['全部', ...Array.from(new Set(
        equipments.map(getTrialDrawEquipmentSlot),
    )).sort((left, right) => left.localeCompare(right, 'zh-CN'))], [equipments]);

    useEffect(() => {
        if (!types.includes(selectedType)) setSelectedType('全部');
    }, [selectedType, types]);

    const appliedLevels = selectedLevels ?? getInitialLevelRange(levelBounds);
    const matchingEquipments = useMemo(() => filterTrialDrawEquipments(equipments, {
        query: '',
        minLevel: appliedLevels?.min ?? 0,
        maxLevel: appliedLevels?.max ?? Number.MAX_SAFE_INTEGER,
        slot: selectedType,
        bindType: selectedBindType,
        school: selectedSchool,
        attributes: attributeFilters,
    }), [appliedLevels?.max, appliedLevels?.min, attributeFilters, equipments, selectedBindType, selectedSchool, selectedType]);
    const filteredEquipments = matchingEquipments.slice(0, maxResults);

    const updateLevelRange = (next: { min: number; max: number }) => {
        if (!levelBounds) return;
        const min = clamp(next.min, levelBounds.min, levelBounds.max);
        const max = clamp(Math.max(next.max, min), min, levelBounds.max);
        setSelectedLevels({ min, max });
        setMinLevelInput(String(min));
        setMaxLevelInput(String(max));
    };

    const commitLevelInput = (edge: 'min' | 'max') => {
        if (!levelBounds || !appliedLevels) return;
        const rawValue = edge === 'min' ? minLevelInput.trim() : maxLevelInput.trim();
        const fallback = edge === 'min' ? appliedLevels.min : appliedLevels.max;
        const parsed = Number(rawValue);
        const value = Number.isFinite(parsed) ? Math.round(parsed) : fallback;
        if (edge === 'min') {
            updateLevelRange({ min: clamp(value, levelBounds.min, appliedLevels.max), max: appliedLevels.max });
        } else {
            updateLevelRange({ min: appliedLevels.min, max: clamp(value, appliedLevels.min, levelBounds.max) });
        }
    };

    const clearFilters = () => {
        setSelectedType('全部');
        setSelectedBindType(null);
        setSelectedSchool('全部');
        setAttributeFilters(new Set());
        if (levelBounds) updateLevelRange({ min: levelBounds.min, max: levelBounds.max });
    };

    const selectedEquipment = useMemo(() => (
        selectedEquipmentId ? equipments.find(item => item.ID.toString() === selectedEquipmentId) ?? null : null
    ), [equipments, selectedEquipmentId]);
    const selectedBar = selectedEquipmentId ? (
        <SelectedEquipmentBar equipment={selectedEquipment} equipmentId={selectedEquipmentId} disabled={isSaving} onClear={onClear} />
    ) : null;

    if (catalogState !== 'ready') {
        const unavailableContent = catalogState === 'loading'
            ? <div className="flex min-h-36 flex-col items-center justify-center gap-2 px-4 py-6 text-sm text-muted"><Loader2 className="h-5 w-5 animate-spin" />正在读取装备目录…</div>
            : catalogState === 'error'
                ? <div className="rounded-card border border-red-200 bg-red-50 px-3 py-2.5 text-sm text-red-600 dark:border-red-900/40 dark:bg-red-900/20 dark:text-red-300">{catalogMessage || '装备目录读取失败，请关闭后重新打开记录窗口重试。'}</div>
                : <div className="rounded-card border border-ds-warning-soft bg-ds-warning-soft px-3 py-2.5 text-sm text-ds-warning-strong">{catalogMessage || '当前赛季装备目录为空，暂时无法选择装备。'}</div>;
        // 目录不可用时仍然要能清空已记错的装备，所以清空入口跟着当前装备条一起保留。
        return <div className="space-y-3">{selectedBar}{unavailableContent}</div>;
    }

    return <div className="space-y-3">
        {selectedBar}
        {/* 品级：滑块负责快速框选区间，两个输入框负责精确写值，两者双向同步。 */}
        {levelBounds && appliedLevels && <div className="rounded-card border border-base bg-base/30 px-2.5 py-2">
            <div className="flex flex-wrap items-center gap-2 text-xs">
                <span className="font-medium text-ds-fg-soft">品级</span>
                <label className="flex items-center gap-1 text-muted">
                    <span className="sr-only">最低装备品级</span>
                    <input type="text" inputMode="numeric" value={minLevelInput} onChange={event => setMinLevelInput(event.target.value)} onBlur={() => commitLevelInput('min')} onKeyDown={event => {
                        if (event.key === 'Enter') {
                            event.preventDefault();
                            commitLevelInput('min');
                            event.currentTarget.blur();
                        }
                    }} aria-label="最低装备品级" aria-describedby={levelRangeDescriptionId} className="w-16 rounded-tag border border-base bg-surface px-2 py-1 text-xs text-main outline-none focus:border-ds-success focus:ring-2 focus:ring-ds-success-soft" />
                    至
                </label>
                <label className="flex items-center gap-1 text-muted">
                    <span className="sr-only">最高装备品级</span>
                    <input type="text" inputMode="numeric" value={maxLevelInput} onChange={event => setMaxLevelInput(event.target.value)} onBlur={() => commitLevelInput('max')} onKeyDown={event => {
                        if (event.key === 'Enter') {
                            event.preventDefault();
                            commitLevelInput('max');
                            event.currentTarget.blur();
                        }
                    }} aria-label="最高装备品级" aria-describedby={levelRangeDescriptionId} className="w-16 rounded-tag border border-base bg-surface px-2 py-1 text-xs text-main outline-none focus:border-ds-success focus:ring-2 focus:ring-ds-success-soft" />
                </label>
                <span id={levelRangeDescriptionId} className="sr-only">可选品级范围 {levelBounds.min} 至 {levelBounds.max}</span>
                <span className="flex-1" />
                <button type="button" onClick={clearFilters} className="rounded-tag border border-base bg-surface px-2 py-1 text-xs text-muted transition-colors hover:bg-base hover:text-main">
                    重置
                </button>
            </div>
            <div className="mt-2">
                <TrialLevelRangeSlider bounds={levelBounds} value={appliedLevels} onChange={updateLevelRange} disabled={isSaving} />
            </div>
        </div>}

        {/* 内外功是派系归属（互斥），和下方可叠加的绿字属性分开，避免被当成同一类条件。 */}
        <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="按内外功筛选装备">
            <span className="text-xs font-medium text-ds-fg-soft">内外功</span>
            {TRIAL_DRAW_SCHOOL_FILTERS.map(option => {
                const selected = selectedSchool === option.key;
                return <button key={option.key} type="button" onClick={() => setSelectedSchool(option.key)} aria-pressed={selected} className={`rounded-tag border px-2.5 py-1 text-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ds-success-strong ${selected ? 'border-ds-success-soft bg-ds-success-soft text-ds-success-strong' : 'border-base bg-surface text-muted hover:bg-base'}`}>{option.label}</button>;
            })}
        </div>

        <div className="flex flex-wrap gap-1.5" role="group" aria-label="按部位筛选装备">
            {types.map(type => {
                const selected = selectedType === type;
                return <button key={type} type="button" onClick={() => setSelectedType(type)} aria-pressed={selected} className={`rounded-tag border px-2.5 py-1 text-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ds-success-strong ${selected ? 'border-ds-success-soft bg-ds-success-soft text-ds-success-strong' : 'border-base bg-surface text-muted hover:bg-base'}`}>{type}</button>;
            })}
        </div>

        <div className="flex flex-wrap gap-1.5" role="group" aria-label="按绑定方式筛选装备">
            {[
                { value: null, label: '全部' },
                { value: 2, label: '装备后绑定' },
                { value: 3, label: '拾取后绑定' },
            ].map(option => {
                const selected = selectedBindType === option.value;
                return <button key={option.label} type="button" onClick={() => setSelectedBindType(option.value)} aria-pressed={selected} className={`rounded-tag border px-2.5 py-1 text-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ds-success-strong ${selected ? 'border-ds-success-soft bg-ds-success-soft text-ds-success-strong' : 'border-base bg-surface text-muted hover:bg-base'}`}>{option.label}</button>;
            })}
        </div>

        <div className="flex flex-wrap gap-1.5" role="group" aria-label="按属性筛选装备">
            {/* 属性是多选，空集合就是「不筛」。给一个「全部」占位，和上面几组的读法一致。 */}
            <button type="button" onClick={() => setAttributeFilters(new Set())} aria-pressed={attributeFilters.size === 0} className={`rounded-tag border px-2 py-1 text-ds-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ds-success-strong ${attributeFilters.size === 0 ? 'border-ds-success/40 bg-ds-success-soft text-ds-success-strong' : 'border-base bg-surface text-muted hover:bg-base'}`}>全部</button>
            {TRIAL_DRAW_ATTRIBUTE_FILTERS.map(filter => {
                const selected = attributeFilters.has(filter.key);
                return <button key={filter.key} type="button" onClick={() => setAttributeFilters(current => {
                    const next = new Set(current);
                    if (next.has(filter.key)) next.delete(filter.key); else next.add(filter.key);
                    return next;
                })} aria-pressed={selected} className={`rounded-tag border px-2 py-1 text-ds-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ds-success-strong ${selected ? 'border-ds-success/40 bg-ds-success-soft text-ds-success-strong' : 'border-base bg-surface text-muted hover:bg-base'}`}>{filter.label}</button>;
            })}
        </div>

        {filteredEquipments.length > 0 ? <div className="grid grid-cols-1 gap-2 pr-1 sm:grid-cols-2 lg:grid-cols-3">
            {filteredEquipments.map(item => {
                const selected = selectedEquipmentId === item.ID.toString();
                const attributes = getTrialDrawEquipmentAttributes(item);
                const iconId = item._IconID ?? item.IconID;
                const iconUrl = iconId ? `https://icon.jx3box.com/icon/${iconId}.png` : null;
                return <button key={`${item.ID}-${item.UiID || item.Name}-${item.Level}`} type="button" disabled={isSaving} onClick={() => onSelect(item.ID.toString())}
                    className={`group min-h-24 rounded-card border p-2.5 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ds-success-strong disabled:cursor-not-allowed disabled:opacity-60 ${selected ? 'border-ds-success-soft bg-ds-success-soft/60' : 'border-base bg-surface hover:border-ds-success-soft hover:bg-base/50'}`}>
                    <div className="flex items-start gap-1.5">
                        <span className="relative mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center overflow-hidden rounded-tag border border-base bg-base/30">
                            <Package className={`h-4 w-4 ${selected ? 'text-ds-success-strong' : 'text-muted group-hover:text-ds-success-strong'}`} />
                            {iconUrl && <img src={iconUrl} alt="" loading="lazy" onError={event => { event.currentTarget.style.display = 'none'; }} className="absolute inset-0 h-full w-full object-cover" />}
                        </span>
                        {selected && <Check className="mt-0.5 h-4 w-4 shrink-0 text-ds-success-strong" aria-label="已选择" />}
                        <span className="min-w-0 flex-1 break-words text-sm font-medium text-main">{item.Name}</span>
                    </div>
                    <div className="mt-2 space-y-1 pl-10 text-ds-xs text-muted">
                        <p>{getTrialDrawEquipmentSlot(item)} · 品级 <span className="font-mono tabular-nums">{item.Level}</span></p>
                        <p>{getTrialDrawEquipmentBindLabel(item.BindType)}</p>
                        <p className="line-clamp-2">{attributes.join('、') || '属性未标注'}</p>
                    </div>
                </button>;
            })}
        </div> : <div className="flex min-h-32 flex-col items-center justify-center gap-2 rounded-card border border-dashed border-base bg-base/30 px-4 py-6 text-center text-muted">
            <Package className="h-5 w-5" />
            <span className="text-sm">没有找到匹配的装备</span>
            <span className="text-xs">请调整品级、部位、绑定方式或属性筛选</span>
        </div>}
        {matchingEquipments.length > filteredEquipments.length && <p className="text-ds-xs text-muted">当前条件匹配 {matchingEquipments.length} 条；为保持流畅，最多显示 {maxResults} 条，请继续缩小筛选条件。</p>}
    </div>;
};
