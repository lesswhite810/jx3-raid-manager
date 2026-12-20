import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Loader2, Package, X } from 'lucide-react';
import { JX3Equip } from '../services/jx3BoxApi';
import { TrialDraw } from '../types';
import { TrialEquipmentCatalogState, TrialEquipmentPicker } from './TrialEquipmentPicker';

export type EquipmentCatalogState = TrialEquipmentCatalogState;

interface TrialDrawEquipmentEditorProps {
    draw: TrialDraw;
    equipments: JX3Equip[];
    catalogState: EquipmentCatalogState;
    catalogMessage: string | null;
    findEquipmentById: (id: string | undefined) => JX3Equip | null;
    /** 仅保存当前翻牌子记录的指定卡位，不能写入父通关记录。 */
    onUpdateEquipment: (cardIndex: number, equipmentId: string | null) => Promise<void> | void;
}

const CARD_KEYS = ['card1', 'card2', 'card3', 'card4', 'card5'] as const;

const getEquipmentId = (draw: TrialDraw, cardIndex: number): string => {
    const key = CARD_KEYS[cardIndex - 1];
    return key ? String(draw[key] || '').trim() : '';
};

const getKnownFlippedIndex = (draw: TrialDraw): number | null => (
    draw.flippedIndex >= 1 && draw.flippedIndex <= 5 ? draw.flippedIndex : null
);

/**
 * 打开装备选择时默认选中的张数。
 * 只按「装备实际记在哪一张」推断：恰好一张已有装备时选它，其余情况不预选。
 * 不能用 draw.flippedIndex 预选——牌位只说明本次翻开的是第几张，装备可能落在别的张上。
 */
export const getDefaultCardIndex = (draw: TrialDraw): number | null => {
    const recordedCards = CARD_KEYS
        .map((key, index) => (String(draw[key] || '').trim() ? index + 1 : null))
        .filter((cardIndex): cardIndex is number => cardIndex !== null);
    return recordedCards.length === 1 ? recordedCards[0] : null;
};

/** 弹窗内的草稿：cardIndex → 装备 ID（null 表示清空该张），只有点「完成」才落库。 */
export type EquipmentDraft = Record<number, string | null>;

export interface PendingEquipmentChange {
    cardIndex: number;
    equipmentId: string | null;
}

const getDraftEquipmentId = (draw: TrialDraw, draft: EquipmentDraft, cardIndex: number): string | null => (
    draft[cardIndex] !== undefined ? draft[cardIndex] : (getEquipmentId(draw, cardIndex) || null)
);

/** 草稿与已保存装备的差异；返回空数组表示没有需要写入的改动。 */
export const getPendingEquipmentChanges = (draw: TrialDraw, draft: EquipmentDraft): PendingEquipmentChange[] => (
    CARD_KEYS.reduce<PendingEquipmentChange[]>((changes, _key, index) => {
        const cardIndex = index + 1;
        if (draft[cardIndex] === undefined) return changes;
        const saved = getEquipmentId(draw, cardIndex) || null;
        if (draft[cardIndex] === saved) return changes;
        changes.push({ cardIndex, equipmentId: draft[cardIndex] });
        return changes;
    }, [])
);

export const TrialDrawEquipmentEditor: React.FC<TrialDrawEquipmentEditorProps> = ({
    draw, equipments, catalogState, catalogMessage, findEquipmentById, onUpdateEquipment,
}) => {
    const knownFlippedIndex = getKnownFlippedIndex(draw);
    const [isOpen, setIsOpen] = useState(false);
    /** null 表示还没选张数：未选时不允许直接落装备。 */
    const [selectedCard, setSelectedCard] = useState<number | null>(getDefaultCardIndex(draw));
    const [draft, setDraft] = useState<EquipmentDraft>({});
    const [isCommitting, setIsCommitting] = useState(false);
    const [saveError, setSaveError] = useState<string | null>(null);
    const [discardConfirm, setDiscardConfirm] = useState(false);
    const triggerRef = useRef<HTMLButtonElement>(null);
    const closeButtonRef = useRef<HTMLButtonElement>(null);
    const dialogRef = useRef<HTMLDivElement>(null);
    const shouldRestoreFocusRef = useRef(false);
    const operationPendingRef = useRef(false);

    const cards = useMemo(() => CARD_KEYS.map((_, index) => {
        const cardIndex = index + 1;
        const equipId = getDraftEquipmentId(draw, draft, cardIndex) || '';
        const equip = findEquipmentById(equipId);
        let label = '未记录';
        let tone = 'text-muted';
        if (equip) {
            label = equip.Name;
            tone = 'text-main';
        } else if (equipId) {
            label = catalogState === 'loading' ? '目录加载中…'
                : catalogState === 'error' ? `目录读取失败（ID ${equipId}）`
                    : catalogState === 'empty' ? `目录为空（ID ${equipId}）`
                        : `目录未找到（ID ${equipId}）`;
            tone = catalogState === 'loading' ? 'text-muted' : 'text-ds-warning-strong';
        }
        return { cardIndex, equipId, label, tone, isFlipped: knownFlippedIndex === cardIndex };
    }), [catalogState, draft, draw, findEquipmentById, knownFlippedIndex]);

    const selectedCardEntry = selectedCard === null ? null : cards[selectedCard - 1];
    const pendingChanges = useMemo(() => getPendingEquipmentChanges(draw, draft), [draft, draw]);
    const isSaving = isCommitting;
    const hasEquipment = CARD_KEYS.some((_key, index) => Boolean(getEquipmentId(draw, index + 1)));
    const hasPendingChanges = pendingChanges.length > 0;

    /** 只改草稿，不写库；写入发生在「完成」。 */
    const stageEquipment = (equipmentId: string | null) => {
        if (selectedCard === null) return;
        const cardIndex = selectedCard;
        setDraft(current => ({ ...current, [cardIndex]: equipmentId }));
        setSaveError(null);
        setDiscardConfirm(false);
    };

    const openEditor = () => {
        shouldRestoreFocusRef.current = true;
        setSaveError(null);
        setDraft({});
        setDiscardConfirm(false);
        // 每次打开都按装备实际所在的张数重算，避免沿用上次的选择或误落到翻牌位。
        setSelectedCard(getDefaultCardIndex(draw));
        setIsOpen(true);
    };

    const dismissEditor = useCallback(() => {
        if (isCommitting) return;
        setDraft({});
        setDiscardConfirm(false);
        setSaveError(null);
        setIsOpen(false);
    }, [isCommitting]);

    /** 有未提交的改动时先拦一道，避免关窗顺手丢掉刚选的装备。 */
    const requestClose = useCallback(() => {
        if (isCommitting) return;
        if (getPendingEquipmentChanges(draw, draft).length > 0) {
            setDiscardConfirm(true);
            return;
        }
        dismissEditor();
    }, [dismissEditor, draft, draw, isCommitting]);

    const commitDraft = async () => {
        if (operationPendingRef.current) return;
        const changes = getPendingEquipmentChanges(draw, draft);
        if (changes.length === 0) {
            dismissEditor();
            return;
        }
        operationPendingRef.current = true;
        setIsCommitting(true);
        setSaveError(null);
        try {
            for (const change of changes) {
                await onUpdateEquipment(change.cardIndex, change.equipmentId);
            }
            setDraft({});
            setDiscardConfirm(false);
            setIsOpen(false);
        } catch {
            setSaveError('保存装备失败，请重试');
        } finally {
            operationPendingRef.current = false;
            setIsCommitting(false);
        }
    };

    useEffect(() => {
        if (!isOpen) {
            if (shouldRestoreFocusRef.current) {
                triggerRef.current?.focus();
                shouldRestoreFocusRef.current = false;
            }
            return;
        }

        const animationFrame = window.requestAnimationFrame(() => closeButtonRef.current?.focus());
        const handleKeyDown = (event: KeyboardEvent) => {
            if (event.key === 'Escape') {
                event.preventDefault();
                requestClose();
                return;
            }
            if (event.key !== 'Tab' || !dialogRef.current) return;

            const focusable = Array.from(dialogRef.current.querySelectorAll<HTMLElement>(
                'button:not([disabled]), input:not([disabled]), [href], select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
            ));
            if (focusable.length === 0) return;
            const currentIndex = focusable.indexOf(document.activeElement as HTMLElement);
            if (event.shiftKey && (currentIndex <= 0 || document.activeElement === dialogRef.current)) {
                event.preventDefault();
                focusable[focusable.length - 1].focus();
            } else if (!event.shiftKey && currentIndex === focusable.length - 1) {
                event.preventDefault();
                focusable[0].focus();
            }
        };
        window.addEventListener('keydown', handleKeyDown);
        return () => {
            window.cancelAnimationFrame(animationFrame);
            window.removeEventListener('keydown', handleKeyDown);
        };
    }, [isOpen, requestClose]);

    return (
        <div className="mt-2 border-t border-base/60 pt-2">
            <div className="flex flex-wrap items-center gap-1.5">
                <span className="text-xs font-medium text-ds-fg-soft">装备：</span>
                {cards.filter(card => card.equipId).map(card => (
                    <span key={`${draw.id}-equipment-${card.cardIndex}`} title={`第 ${card.cardIndex} 张：${card.label}`} className={`max-w-full truncate rounded-tag border border-base bg-surface px-1.5 py-0.5 text-ds-xs ${card.isFlipped ? 'text-ds-success-strong' : card.tone}`}>
                        第 {card.cardIndex} 张：{card.label}
                    </span>
                ))}
                {!hasEquipment && <span className="text-xs text-muted">本次无装备</span>}
                <button ref={triggerRef} type="button" onClick={openEditor} aria-haspopup="dialog" aria-label={hasEquipment ? '修改装备' : '补录装备'}
                    className="ml-auto inline-flex w-32 max-w-full items-center justify-center gap-1 whitespace-nowrap rounded-tag border border-ds-success-soft bg-ds-success-soft px-2 py-1.5 text-xs font-medium text-ds-success-strong transition-colors hover:bg-ds-success-soft/70 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ds-success-strong">
                    <Package className="h-3.5 w-3.5" />{hasEquipment ? '修改装备' : '补录装备'}
                </button>
            </div>
            {isOpen && createPortal(
                <div className="fixed inset-0 z-[110] flex items-center justify-center bg-ds-scrim p-4 backdrop-blur-sm" onClick={requestClose}>
                    <div ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby={`trial-draw-equipment-title-${draw.id}`} className="flex h-[80vh] w-full max-w-5xl flex-col overflow-hidden rounded-card border border-base bg-surface shadow-ds-modal" onClick={event => event.stopPropagation()}>
                        <div className="flex items-center justify-between border-b border-base bg-base/50 px-4 py-3">
                            <h3 id={`trial-draw-equipment-title-${draw.id}`} className="flex items-center gap-2 text-[1rem] font-bold text-main">
                                <Package className="h-4 w-4 text-primary" />选择装备
                            </h3>
                            <button ref={closeButtonRef} type="button" disabled={isSaving} onClick={requestClose} aria-label="关闭装备选择" className="rounded-tag p-1.5 text-muted transition-colors hover:bg-base hover:text-main disabled:cursor-not-allowed disabled:opacity-60">
                                <X className="h-5 w-5" />
                            </button>
                        </div>
                        <div className="shrink-0 border-b border-base bg-base/30 px-4 py-3">
                            <div className="rounded-card border border-base bg-surface p-2.5">
                                {/* 一行说清两件事：没选时提示去点，选了以后只留「翻牌」徽标的含义。 */}
                                <div className="mb-1.5 flex flex-wrap items-center gap-x-2 gap-y-1">
                                    <span className={`text-xs font-medium ${selectedCard === null ? 'text-ds-warning-strong' : 'text-ds-fg-soft'}`}>
                                        {selectedCard === null ? '先点装备出现在第几张' : '装备在第几张'}
                                    </span>
                                    <span className="text-ds-xs text-muted">「翻牌」= 本次翻开的张数</span>
                                </div>
                                <div className="flex flex-wrap items-center gap-1.5" role="radiogroup" aria-label="选择装备所在的张数">
                                    {cards.map(card => (
                                        <button key={`${draw.id}-card-${card.cardIndex}`} type="button" disabled={isSaving}
                                            onClick={() => { setSelectedCard(card.cardIndex); setSaveError(null); }}
                                            role="radio" aria-checked={selectedCard === card.cardIndex}
                                            title={`第 ${card.cardIndex} 张：${card.label}`}
                                            className={`max-w-48 min-w-0 truncate rounded-tag border px-2 py-1 text-left text-ds-xs transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ds-success-strong disabled:cursor-not-allowed disabled:opacity-60 ${selectedCard === card.cardIndex ? 'border-ds-success/40 bg-ds-success-soft text-ds-success-strong' : 'border-base bg-base/30 text-main hover:bg-base'}`}>
                                            <span className="font-medium">第 {card.cardIndex} 张</span>
                                            {card.isFlipped && <span className="ml-1 rounded bg-ds-success-soft px-1 text-ds-xs text-ds-success-strong">翻牌</span>}
                                            {draft[card.cardIndex] !== undefined && <span className="ml-1 rounded bg-ds-warning-soft px-1 text-ds-xs text-ds-warning-strong">待保存</span>}
                                            {/* 只在真有装备或目录异常时补名称；「未记录」这种空态每张都写一遍纯属噪音。 */}
                                            {card.equipId ? <span className="ml-1 text-muted">{card.label}</span> : card.tone !== 'text-muted' && <span className={`ml-1 ${card.tone}`}>{card.label}</span>}
                                        </button>
                                    ))}
                                </div>
                            </div>
                        </div>
                        <div className="min-h-0 flex-1 overflow-y-auto bg-base/30 p-4">
                            {selectedCardEntry ? (
                                <TrialEquipmentPicker
                                    equipments={equipments}
                                    catalogState={catalogState}
                                    catalogMessage={catalogMessage}
                                    selectedEquipmentId={selectedCardEntry.equipId}
                                    onSelect={equipmentId => stageEquipment(equipmentId)}
                                    onClear={() => stageEquipment(null)}
                                    isSaving={isSaving}
                                />
                            ) : (
                                <div className="flex h-full min-h-40 flex-col items-center justify-center gap-2 rounded-card border border-dashed border-base bg-surface/60 px-4 py-8 text-center">
                                    <Package className="h-6 w-6 text-muted" />
                                    <p className="text-xs text-main">先在上方点一张，再从这里挑装备</p>
                                </div>
                            )}
                        </div>
                        <div className="shrink-0 border-t border-base bg-surface px-4 py-3">
                            {saveError && <div className="mb-2 rounded-card border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-600 dark:border-red-900/40 dark:bg-red-900/20 dark:text-red-300" role="alert">{saveError}</div>}
                            {discardConfirm ? (
                                <div className="flex flex-wrap items-center gap-2 rounded-card border border-ds-warning-soft bg-ds-warning-soft px-3 py-2 text-xs text-ds-warning-strong" role="alert">
                                    <span className="flex-1">有 {pendingChanges.length} 处改动还没保存，关闭后会丢失。</span>
                                    <button type="button" onClick={() => setDiscardConfirm(false)} className="rounded-tag border border-base bg-surface px-2.5 py-1 text-xs font-medium text-main transition-colors hover:bg-base">继续编辑</button>
                                    <button type="button" onClick={dismissEditor} className="rounded-tag border border-ds-warning-strong/40 bg-surface px-2.5 py-1 text-xs font-medium text-ds-warning-strong transition-colors hover:bg-base">放弃改动</button>
                                </div>
                            ) : (
                                <div className="flex flex-wrap items-center gap-2">
                                    <span className="text-xs text-muted" aria-live="polite">
                                        {isSaving ? '正在保存…' : hasPendingChanges ? `有 ${pendingChanges.length} 处改动待保存` : '选择装备后点「完成」才会保存'}
                                    </span>
                                    <div className="ml-auto flex items-center gap-2">
                                        <button type="button" disabled={isSaving} onClick={requestClose} className="rounded-tag border border-base bg-surface px-3 py-1.5 text-xs font-medium text-muted transition-colors hover:bg-base hover:text-main disabled:cursor-not-allowed disabled:opacity-60">
                                            取消
                                        </button>
                                        <button type="button" disabled={isSaving} onClick={commitDraft} className="inline-flex items-center gap-1 rounded-tag bg-primary px-4 py-1.5 text-xs font-medium text-white transition-colors hover:bg-primary/90 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ds-success-strong disabled:cursor-not-allowed disabled:opacity-60">
                                            {isSaving && <Loader2 className="h-3.5 w-3.5 animate-spin" />}完成
                                        </button>
                                    </div>
                                </div>
                            )}
                        </div>
                    </div>
                </div>,
                document.body,
            )}
        </div>
    );
};
