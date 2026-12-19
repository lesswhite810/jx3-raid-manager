import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AlertTriangle, Loader2, Plus, X } from 'lucide-react';
import { Raid } from '../types';
import { getRaidKey } from '../utils/raidUtils';
import { toast } from '../utils/toastManager';
import { announcementRaidService, AnnouncementIngestedRaid } from '../services/announcementRaid';

type Difficulty = '普通' | '英雄' | '挑战';
type PlayerCount = 10 | 25;

interface DifficultyCombo {
    playerCount: PlayerCount;
    difficulty: Difficulty;
}

const DIFFICULTIES: Difficulty[] = ['普通', '英雄', '挑战'];
const PLAYER_COUNTS: PlayerCount[] = [10, 25];
const ALL_DIFFICULTY_COMBOS: DifficultyCombo[] = PLAYER_COUNTS.flatMap(playerCount =>
    DIFFICULTIES.map(difficulty => ({ playerCount, difficulty }))
);

const comboKey = (combo: DifficultyCombo): string => `${combo.playerCount}人${combo.difficulty}`;

/** 列出还没有被占用的「人数 + 难度」组合，供「添加难度」面板选择。 */
export const getAvailableDifficultyCombos = (
    taken: Array<Pick<Raid, 'playerCount' | 'difficulty'>>
): DifficultyCombo[] => {
    const takenKeys = new Set(taken.map(row => comboKey(row)));
    return ALL_DIFFICULTY_COMBOS.filter(combo => !takenKeys.has(comboKey(combo)));
};

const INPUT_CLASS =
    'w-full bg-surface border border-base rounded-lg px-3 py-2 text-sm text-main placeholder:text-muted ' +
    'transition-colors focus:outline-none focus:ring-2 focus:ring-primary/20 focus:border-primary ' +
    'disabled:opacity-60 disabled:cursor-not-allowed';

const INPUT_INVALID_CLASS = 'border-red-400 focus:border-red-500 focus:ring-red-500/25';

const LABEL_CLASS = 'block text-xs font-medium text-muted';
const HELPER_CLASS = 'mt-1 text-xs leading-relaxed text-muted';

const BUTTON_BASE =
    'rounded-lg text-sm transition-colors disabled:opacity-50 disabled:cursor-not-allowed ' +
    'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-offset-0';
const BUTTON_SECONDARY_CLASS = `${BUTTON_BASE} px-4 py-2 border border-base text-main hover:bg-base focus-visible:ring-primary/40`;
const BUTTON_PRIMARY_CLASS = `${BUTTON_BASE} px-4 py-2 bg-primary text-white font-medium hover:bg-primary-hover focus-visible:ring-primary/40`;

const FOCUSABLE_SELECTOR =
    'button:not([disabled]), input:not([disabled]), textarea:not([disabled]), select:not([disabled]), [href], [tabindex]:not([tabindex="-1"])';

/** 把「顿号 / 逗号 / 换行」分隔的首领文本拆成数组 */
const splitBosses = (text: string): string[] =>
    text
        .split(/[、,，\n]/)
        .map(item => item.trim())
        .filter(Boolean);

interface RaidEditModalProps {
    /** 要修改的副本（卡片上的某一条难度行） */
    raid: Raid;
    /** 同一张卡片下的其它难度行：同一副本的多个难度共用副本名 / 首领 / 备注 */
    candidates?: Raid[];
    onClose: () => void;
    /** 保存成功：父组件据此重新拉取副本列表 */
    onSaved: () => void;
}

/**
 * 副本卡片 · 修改弹窗
 *
 * 只处理「公告来源副本」：左侧改的是该副本所有难度共用的内容（名称 / 首领 / 备注），
 * 右侧只用来增删难度。所有改动都先放在本地，点「保存修改」时才一次性写入数据库：
 * 新增 → 删除 → 修改通用内容（改名后旧 id 会换成新 id，所以新增要用改名前的 id）。
 * 取消 / 关闭会丢弃尚未保存的改动。
 */
export const RaidEditModal: React.FC<RaidEditModalProps> = ({ raid, candidates, onClose, onSaved }) => {
    const initialRows = useMemo(
        () => (candidates && candidates.length > 0 ? candidates : [raid]),
        [candidates, raid]
    );
    const initialKeys = useMemo(() => initialRows.map(getRaidKey).join('|'), [initialRows]);

    const [source, setSource] = useState<AnnouncementIngestedRaid | null>(null);
    const [ingested, setIngested] = useState<AnnouncementIngestedRaid[]>([]);
    const [loading, setLoading] = useState(true);
    const [loadError, setLoadError] = useState<string | null>(null);
    const [saving, setSaving] = useState(false);
    const [nameError, setNameError] = useState<string | null>(null);

    const [rows] = useState<Raid[]>(initialRows);
    const [removedKeys, setRemovedKeys] = useState<Set<string>>(new Set());
    const [addedCombos, setAddedCombos] = useState<DifficultyCombo[]>([]);
    const [addOpen, setAddOpen] = useState(false);

    const [name, setName] = useState(raid.name);
    const [bossesText, setBossesText] = useState((raid.bosses ?? []).map(boss => boss.name).join('、'));
    const [notes, setNotes] = useState(raid.notes ?? '');

    const dialogRef = useRef<HTMLDivElement>(null);
    const nameInputRef = useRef<HTMLInputElement>(null);
    const closeButtonRef = useRef<HTMLButtonElement>(null);
    const openerRef = useRef<HTMLElement | null>(null);
    const focusSettledRef = useRef(false);

    useEffect(() => {
        let cancelled = false;
        const load = async () => {
            setLoading(true);
            setLoadError(null);
            try {
                const list = await announcementRaidService.listIngested();
                if (cancelled) return;
                setIngested(list);
                const keys = initialKeys.split('|');
                const hit = list.find(item => keys.includes(item.raidId)) ?? null;
                setSource(hit);
                if (hit) {
                    // 公告记录里的首领名更权威：副本行可能还没写入 raid_bosses
                    if (hit.bossNames.length > 0) setBossesText(hit.bossNames.join('、'));
                    if (hit.notes) setNotes(hit.notes);
                }
            } catch (error) {
                console.error('Failed to load announcement raid source:', error);
                if (!cancelled) setLoadError('读取副本来源失败，请稍后重试');
            } finally {
                if (!cancelled) setLoading(false);
            }
        };
        load();
        return () => {
            cancelled = true;
        };
    }, [initialKeys]);

    // 打开时记住触发元素、把焦点移进弹窗；关闭时把焦点还给触发元素
    useEffect(() => {
        openerRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
        dialogRef.current?.focus();
        return () => {
            openerRef.current?.focus();
        };
    }, []);

    // 读到公告来源后再把焦点落到第一个可编辑字段，避免焦点停在不可交互的容器上
    useEffect(() => {
        if (loading || focusSettledRef.current) return;
        focusSettledRef.current = true;
        if (source) nameInputRef.current?.focus();
        else closeButtonRef.current?.focus();
    }, [loading, source]);

    const trapFocus = useCallback((event: KeyboardEvent) => {
        if (event.key !== 'Tab') return;
        const container = dialogRef.current;
        if (!container) return;
        const focusable = Array.from(container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR));
        if (focusable.length === 0) return;
        const currentIndex = focusable.indexOf(document.activeElement as HTMLElement);
        if (event.shiftKey && currentIndex <= 0) {
            event.preventDefault();
            focusable[focusable.length - 1].focus();
        } else if (!event.shiftKey && currentIndex === focusable.length - 1) {
            event.preventDefault();
            focusable[0].focus();
        }
    }, []);

    useEffect(() => {
        const onKeyDown = (event: KeyboardEvent) => {
            if (event.key === 'Escape') {
                if (saving) return;
                onClose();
                return;
            }
            trapFocus(event);
        };
        document.addEventListener('keydown', onKeyDown);
        return () => document.removeEventListener('keydown', onKeyDown);
    }, [onClose, saving, trapFocus]);

    const activeRows = useMemo(
        () => rows.filter(row => !removedKeys.has(getRaidKey(row))),
        [removedKeys, rows]
    );

    const availableCombos = useMemo(
        () => getAvailableDifficultyCombos([...activeRows, ...addedCombos]),
        [activeRows, addedCombos]
    );

    const toggleRemove = useCallback((row: Raid) => {
        const key = getRaidKey(row);
        setRemovedKeys(prev => {
            const next = new Set(prev);
            if (next.has(key)) next.delete(key);
            else next.add(key);
            return next;
        });
    }, []);

    const removeAddedCombo = useCallback((combo: DifficultyCombo) => {
        setAddedCombos(prev => prev.filter(item => comboKey(item) !== comboKey(combo)));
    }, []);

    const addCombo = useCallback((combo: DifficultyCombo) => {
        setAddedCombos(prev => [...prev, combo]);
        setAddOpen(false);
    }, []);

    const handleSave = useCallback(async () => {
        if (!source) {
            toast.error('这个副本不是从公告解析来的，暂不支持在此修改');
            return;
        }
        const trimmed = name.trim();
        if (!trimmed) {
            setNameError('请填写副本名称');
            nameInputRef.current?.focus();
            return;
        }
        const keptRows = rows.filter(row => !removedKeys.has(getRaidKey(row)));
        const removedRows = rows.filter(row => removedKeys.has(getRaidKey(row)));
        const baseRaidId = keptRows[0]
            ? getRaidKey(keptRows[0])
            : rows[0]
              ? getRaidKey(rows[0])
              : '';
        setSaving(true);
        try {
            // 1) 新增难度先挂在旧副本名上（之后 update 会统一改名）
            const addedIds: string[] = [];
            for (const combo of addedCombos) {
                if (!baseRaidId) throw new Error('找不到可新增难度的副本');
                const newId = await announcementRaidService.addDifficulty({
                    raidId: baseRaidId,
                    difficulty: combo.difficulty,
                    playerCount: combo.playerCount,
                });
                addedIds.push(newId);
            }
            // 2) 删除被标记的旧难度
            for (const row of removedRows) {
                const key = getRaidKey(row);
                const hit = ingested.find(item => item.raidId === key);
                if (!hit) throw new Error(`找不到 ${row.playerCount}人${row.difficulty} 的公告来源记录`);
                await announcementRaidService.remove(hit.articleId, key);
            }
            // 3) 统一保存副本名 / 首领 / 备注（对剩余全部难度生效）
            const remainingIds = [...keptRows.map(getRaidKey), ...addedIds];
            if (remainingIds.length > 0) {
                await announcementRaidService.update({
                    raidIds: remainingIds,
                    name: trimmed,
                    notes: notes.trim(),
                    bossNames: splitBosses(bossesText),
                });
            }
            toast.success('已保存修改');
            onSaved();
            onClose();
        } catch (error) {
            console.error('Failed to save raid edits:', error);
            const message = error instanceof Error ? error.message : String(error);
            toast.error(message || '保存失败，请稍后重试');
            onSaved();
        } finally {
            setSaving(false);
        }
    }, [addedCombos, bossesText, ingested, name, notes, onClose, onSaved, removedKeys, rows, source]);

    const comboTaken = availableCombos.length === 0;
    const totalCount = activeRows.length + addedCombos.length;
    const removingAll = totalCount === 0;

    return (
        <div
            className="fixed inset-0 z-[110] flex items-center justify-center bg-ds-scrim p-4"
            onMouseDown={event => {
                if (event.target === event.currentTarget && !saving) onClose();
            }}
        >
            <div
                ref={dialogRef}
                role="dialog"
                aria-modal="true"
                aria-labelledby="raid-edit-dialog-title"
                aria-busy={saving}
                tabIndex={-1}
                className="flex max-h-[90vh] w-full max-w-2xl flex-col overflow-hidden rounded-card border border-base bg-surface shadow-ds-modal focus:outline-none"
            >
                <div className="flex items-start justify-between gap-3 border-b border-base bg-base/50 px-6 py-4">
                    <div className="min-w-0">
                        <div className="flex items-center gap-2">
                            <h3 id="raid-edit-dialog-title" className="text-base font-bold text-main">
                                修改副本
                            </h3>
                            <span className="rounded-full bg-ds-success-soft px-2 py-0.5 text-[11px] font-medium text-ds-success-strong">
                                公告来源
                            </span>
                        </div>
                        {source?.articleTitle && (
                            <p className="mt-0.5 truncate text-xs text-muted" title={source.articleTitle}>
                                来源：{source.articleTitle}
                                {source.articleTime ? `（${source.articleTime}）` : ''}
                            </p>
                        )}
                    </div>
                    <button
                        ref={closeButtonRef}
                        type="button"
                        onClick={onClose}
                        disabled={saving}
                        aria-label="关闭"
                        className="rounded-md p-1 text-muted transition-colors hover:bg-base hover:text-main focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/40 disabled:opacity-50 disabled:cursor-not-allowed"
                    >
                        <X size={16} />
                    </button>
                </div>

                <div className="flex-1 overflow-y-auto">
                    {loading ? (
                        <p className="flex items-center gap-2 px-6 py-5 text-sm text-muted">
                            <Loader2 size={14} className="animate-spin" />
                            正在读取副本信息…
                        </p>
                    ) : loadError ? (
                        <div className="flex items-start gap-2 px-6 py-5" role="alert">
                            <AlertTriangle className="mt-0.5 h-4 w-4 flex-shrink-0 text-ds-warning-strong" />
                            <p className="text-sm text-ds-warning-strong">{loadError}</p>
                        </div>
                    ) : !source ? (
                        <div className="flex items-start gap-2 px-6 py-5">
                            <AlertTriangle className="mt-0.5 h-4 w-4 flex-shrink-0 text-ds-warning-strong" />
                            <p className="text-sm leading-relaxed text-ds-warning-strong">
                                这个副本不是从官网公告解析来的，暂不支持在这里修改。
                                公告来源副本才能改名称、首领与备注，以及新增或删除难度。
                            </p>
                        </div>
                    ) : (
                        <div className="grid md:grid-cols-[minmax(0,1fr)_15rem]">
                            <section className="space-y-4 px-6 py-5">
                                <div>
                                    <h4 className="text-sm font-semibold text-main">基本信息</h4>
                                    <p className="mt-0.5 text-xs text-muted">这些内容对该副本的全部难度生效。</p>
                                </div>

                                <div className="space-y-1">
                                    <label className={LABEL_CLASS} htmlFor="raid-edit-name">
                                        副本名称
                                        <span className="ml-1 text-red-600" aria-hidden="true">
                                            *
                                        </span>
                                    </label>
                                    <input
                                        id="raid-edit-name"
                                        ref={nameInputRef}
                                        type="text"
                                        value={name}
                                        onChange={event => {
                                            setName(event.target.value);
                                            if (nameError) setNameError(null);
                                        }}
                                        disabled={saving}
                                        required
                                        aria-required="true"
                                        aria-invalid={Boolean(nameError)}
                                        aria-describedby={nameError ? 'raid-edit-name-error' : undefined}
                                        className={`${INPUT_CLASS} ${nameError ? INPUT_INVALID_CLASS : ''}`}
                                    />
                                    {nameError && (
                                        <p
                                            id="raid-edit-name-error"
                                            role="alert"
                                            className="flex items-center gap-1 text-xs text-red-600 dark:text-red-400"
                                        >
                                            <AlertTriangle size={12} />
                                            {nameError}
                                        </p>
                                    )}
                                </div>

                                <div className="space-y-1">
                                    <label className={LABEL_CLASS} htmlFor="raid-edit-bosses">
                                        首领
                                    </label>
                                    <textarea
                                        id="raid-edit-bosses"
                                        value={bossesText}
                                        onChange={event => setBossesText(event.target.value)}
                                        disabled={saving}
                                        rows={2}
                                        className={`${INPUT_CLASS} resize-y`}
                                        placeholder="一号首领、二号首领"
                                        aria-describedby="raid-edit-bosses-hint"
                                    />
                                    <p id="raid-edit-bosses-hint" className={HELPER_CLASS}>
                                        用顿号、逗号或换行分隔；留空表示暂不记录首领。
                                    </p>
                                </div>

                                <div className="space-y-1">
                                    <label className={LABEL_CLASS} htmlFor="raid-edit-notes">
                                        备注
                                    </label>
                                    <input
                                        id="raid-edit-notes"
                                        type="text"
                                        value={notes}
                                        onChange={event => setNotes(event.target.value)}
                                        disabled={saving}
                                        className={INPUT_CLASS}
                                        placeholder="可留空"
                                    />
                                </div>
                            </section>

                            <aside className="border-t border-base px-6 py-5 md:border-l md:border-t-0">
                                <div className="flex items-center justify-between gap-2">
                                    <h4 className="text-sm font-semibold text-main">难度</h4>
                                    <span className="rounded-full bg-base px-2 py-0.5 text-xs tabular-nums text-muted">
                                        {totalCount} 个
                                    </span>
                                </div>
                                <p className="mt-1 text-xs leading-relaxed text-muted">增删后点「保存修改」才生效。</p>

                                <ul className="mt-3 space-y-1.5">
                                    {rows.map(row => {
                                        const key = getRaidKey(row);
                                        const removed = removedKeys.has(key);
                                        return (
                                            <li
                                                key={key}
                                                className={`flex items-center justify-between gap-2 rounded-lg border border-ds-border bg-ds-surface px-2.5 py-1.5 text-xs ${
                                                    removed ? 'opacity-60' : ''
                                                }`}
                                            >
                                                <span className={removed ? 'text-muted line-through' : 'text-main'}>
                                                    <span className="font-mono tabular-nums">{row.playerCount}</span> 人 ·{' '}
                                                    {row.difficulty}
                                                </span>
                                                <button
                                                    type="button"
                                                    onClick={() => toggleRemove(row)}
                                                    disabled={saving}
                                                    aria-label={
                                                        removed
                                                            ? `撤销删除 ${row.playerCount}人${row.difficulty}`
                                                            : `删除难度 ${row.playerCount}人${row.difficulty}`
                                                    }
                                                    className={`shrink-0 rounded px-1.5 py-0.5 text-[11px] transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-red-500/40 disabled:cursor-not-allowed disabled:opacity-50 ${
                                                        removed
                                                            ? 'text-primary hover:bg-base'
                                                            : 'text-muted hover:bg-red-50 hover:text-red-600 dark:hover:bg-red-950/40 dark:hover:text-red-400'
                                                    }`}
                                                >
                                                    {removed ? '撤销' : '移除'}
                                                </button>
                                            </li>
                                        );
                                    })}
                                    {addedCombos.map(combo => (
                                        <li
                                            key={comboKey(combo)}
                                            className="flex items-center justify-between gap-2 rounded-lg border border-ds-success-strong/30 bg-ds-success-soft px-2.5 py-1.5 text-xs text-ds-success-strong"
                                        >
                                            <span>
                                                <span className="font-mono tabular-nums">{combo.playerCount}</span> 人 ·{' '}
                                                {combo.difficulty}
                                                <span className="ml-1 text-[11px] opacity-80">待保存</span>
                                            </span>
                                            <button
                                                type="button"
                                                onClick={() => removeAddedCombo(combo)}
                                                disabled={saving}
                                                aria-label={`移除待添加难度 ${combo.playerCount}人${combo.difficulty}`}
                                                className="shrink-0 rounded px-1.5 py-0.5 text-[11px] text-ds-success-strong transition-colors hover:bg-base focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/40 disabled:cursor-not-allowed disabled:opacity-50"
                                            >
                                                移除
                                            </button>
                                        </li>
                                    ))}
                                </ul>

                                {removingAll && (
                                    <p className="mt-3 flex items-start gap-1 text-xs leading-relaxed text-ds-warning-strong" role="status">
                                        <AlertTriangle size={12} className="mt-0.5 flex-shrink-0" />
                                        保存后将删除该副本的全部难度，副本也会从列表移除。
                                    </p>
                                )}

                                <div className="mt-3">
                                    {!addOpen ? (
                                        comboTaken ? (
                                            <p className="text-xs text-muted">已包含全部难度组合。</p>
                                        ) : (
                                            <button
                                                type="button"
                                                onClick={() => setAddOpen(true)}
                                                disabled={saving}
                                                className="inline-flex items-center gap-1 rounded-lg border border-dashed border-base px-2.5 py-1.5 text-xs text-main transition-colors hover:bg-base focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/40 disabled:cursor-not-allowed disabled:opacity-50"
                                            >
                                                <Plus size={14} />
                                                添加难度
                                            </button>
                                        )
                                    ) : (
                                        <div className="rounded-lg border border-base bg-base/40 p-2.5">
                                            <p className="text-xs font-medium text-main">选择要新增的难度</p>
                                            {availableCombos.length === 0 ? (
                                                <p className="mt-1 text-xs text-muted">没有可新增的难度组合。</p>
                                            ) : (
                                                <div className="mt-2 grid grid-cols-2 gap-1.5" role="group" aria-label="选择要新增的难度">
                                                    {availableCombos.map(combo => (
                                                        <button
                                                            key={comboKey(combo)}
                                                            type="button"
                                                            onClick={() => addCombo(combo)}
                                                            disabled={saving}
                                                            className="rounded-md border border-base bg-surface px-2 py-1 text-left text-xs text-main transition-colors hover:border-primary hover:bg-primary/5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/40 disabled:cursor-not-allowed disabled:opacity-50"
                                                        >
                                                            <span className="font-mono tabular-nums">{combo.playerCount}</span> 人 ·{' '}
                                                            {combo.difficulty}
                                                        </button>
                                                    ))}
                                                </div>
                                            )}
                                            <button
                                                type="button"
                                                onClick={() => setAddOpen(false)}
                                                className="mt-2 text-xs text-muted underline-offset-2 hover:text-main hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/40"
                                            >
                                                收起
                                            </button>
                                        </div>
                                    )}
                                </div>
                            </aside>
                        </div>
                    )}
                </div>

                <div className="flex items-center justify-end gap-2 border-t border-base bg-surface px-6 py-3">
                    <button type="button" onClick={onClose} disabled={saving} className={BUTTON_SECONDARY_CLASS}>
                        {source ? '取消' : '关闭'}
                    </button>
                    {Boolean(source) && !loading && !loadError && (
                        <button type="button" onClick={handleSave} disabled={saving} className={BUTTON_PRIMARY_CLASS}>
                            {saving ? '保存中…' : '保存修改'}
                        </button>
                    )}
                </div>
            </div>
        </div>
    );
};
