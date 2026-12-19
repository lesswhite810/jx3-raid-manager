import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { AlertTriangle, X } from 'lucide-react';
import { Raid } from '../types';
import { getRaidKey } from '../utils/raidUtils';
import { toast } from '../utils/toastManager';
import { announcementRaidService, AnnouncementIngestedRaid } from '../services/announcementRaid';

const DIFFICULTIES: Array<'普通' | '英雄' | '挑战'> = ['普通', '英雄', '挑战'];

const INPUT_CLASS =
    'w-full bg-surface border border-base rounded-lg px-2.5 py-1.5 text-sm text-main placeholder:text-muted ' +
    'focus:outline-none focus:ring-2 focus:ring-primary/20 focus:border-primary transition-all';

const LABEL_CLASS = 'text-xs font-medium text-muted';

const SEGMENTED_CLASS = 'inline-flex rounded-card border border-ds-border overflow-hidden flex-shrink-0';
const SEGMENTED_ITEM_BASE_CLASS = 'px-3 py-1.5 text-xs transition-colors disabled:opacity-50';
const SEGMENTED_ITEM_ACTIVE_CLASS = 'bg-ds-success-soft text-ds-success-strong';
const SEGMENTED_ITEM_INACTIVE_CLASS = 'bg-ds-surface text-muted hover:bg-ds-surface-2 hover:text-main';

/** 把「顿号 / 逗号 / 换行」分隔的首领文本拆成数组 */
const splitBosses = (text: string): string[] =>
    text
        .split(/[、,，\n]/)
        .map(item => item.trim())
        .filter(Boolean);

interface RaidEditModalProps {
    /** 要修改的副本（卡片上的某一条难度行） */
    raid: Raid;
    /** 同一张卡片下的其它难度行，用于切换要修改哪一条 */
    candidates?: Raid[];
    onClose: () => void;
    /** 保存成功：父组件据此重新拉取副本列表 */
    onSaved: () => void;
}

/**
 * 副本卡片 · 修改弹窗
 *
 * 只处理「公告来源副本」：这类副本的名称/难度/人数/首领都能改，改动通过
 * `announcement_update_ingested` 落库（名称+难度+人数构成主键，后端会换 id 并同步公告记录）。
 * 预制副本与手动新增的副本不走这里——前者只读，后者不在公告表里。
 */
export const RaidEditModal: React.FC<RaidEditModalProps> = ({ raid, candidates, onClose, onSaved }) => {
    const rows = useMemo(() => (candidates && candidates.length > 0 ? candidates : [raid]), [candidates, raid]);

    const [raidId, setRaidId] = useState<string>(getRaidKey(raid));
    const [source, setSource] = useState<AnnouncementIngestedRaid | null>(null);
    const [loading, setLoading] = useState(true);
    const [loadError, setLoadError] = useState<string | null>(null);
    const [saving, setSaving] = useState(false);

    const [name, setName] = useState(raid.name);
    const [difficulty, setDifficulty] = useState<'普通' | '英雄' | '挑战'>(raid.difficulty);
    const [playerCount, setPlayerCount] = useState<number>(raid.playerCount);
    const [bossesText, setBossesText] = useState((raid.bosses ?? []).map(boss => boss.name).join('、'));
    const [notes, setNotes] = useState(raid.notes ?? '');
    const [isActive, setIsActive] = useState(raid.isActive);

    /** 把某条难度行填进表单（切换难度行时复用） */
    const fillFrom = useCallback((row: Raid) => {
        setRaidId(getRaidKey(row));
        setName(row.name);
        setDifficulty(row.difficulty);
        setPlayerCount(row.playerCount);
        setBossesText((row.bosses ?? []).map(boss => boss.name).join('、'));
        setNotes(row.notes ?? '');
        setIsActive(row.isActive);
    }, []);

    useEffect(() => {
        let cancelled = false;
        const load = async () => {
            setLoading(true);
            setLoadError(null);
            try {
                const list = await announcementRaidService.listIngested();
                if (cancelled) return;
                const hit = list.find(item => item.raidId === raidId) ?? null;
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
    }, [raidId]);

    useEffect(() => {
        const onKeyDown = (event: KeyboardEvent) => {
            if (event.key === 'Escape' && !saving) onClose();
        };
        document.addEventListener('keydown', onKeyDown);
        return () => document.removeEventListener('keydown', onKeyDown);
    }, [onClose, saving]);

    const handleSave = useCallback(async () => {
        if (!source) {
            toast.error('这个副本不是从公告解析来的，暂不支持在此修改');
            return;
        }
        const trimmed = name.trim();
        if (!trimmed) {
            toast.error('副本名称不能为空');
            return;
        }
        setSaving(true);
        try {
            await announcementRaidService.update({
                articleId: source.articleId,
                raidId: source.raidId,
                name: trimmed,
                difficulty,
                playerCount,
                notes: notes.trim(),
                isActive,
                bossNames: splitBosses(bossesText),
            });
            toast.success('已保存修改');
            onSaved();
            onClose();
        } catch (error) {
            console.error('Failed to update raid:', error);
            const message = error instanceof Error ? error.message : String(error);
            toast.error(message || '保存失败，请稍后重试');
        } finally {
            setSaving(false);
        }
    }, [bossesText, difficulty, isActive, name, notes, onClose, onSaved, playerCount, source]);

    return (
        <div
            className="fixed inset-0 bg-ds-scrim flex items-center justify-center z-[110] p-4"
            onMouseDown={event => {
                if (event.target === event.currentTarget && !saving) onClose();
            }}
        >
            <div
                role="dialog"
                aria-modal="true"
                aria-labelledby="raid-edit-dialog-title"
                className="bg-surface border border-base rounded-card shadow-ds-modal w-full max-w-lg max-h-[90vh] flex flex-col"
            >
                <div className="px-6 py-4 border-b border-base bg-base/50 flex items-center justify-between">
                    <h3 id="raid-edit-dialog-title" className="text-base font-bold text-main">
                        修改副本
                    </h3>
                    <button
                        type="button"
                        onClick={onClose}
                        disabled={saving}
                        className="p-1 rounded-md text-muted hover:text-main hover:bg-base transition-colors disabled:opacity-50"
                        aria-label="关闭"
                    >
                        <X size={16} />
                    </button>
                </div>

                <div className="px-6 py-4 space-y-3 overflow-y-auto">
                    {rows.length > 1 && (
                        <div className="space-y-1">
                            <span className={LABEL_CLASS}>要修改的难度</span>
                            <div className={SEGMENTED_CLASS}>
                                {rows.map(row => (
                                    <button
                                        key={getRaidKey(row)}
                                        type="button"
                                        onClick={() => fillFrom(row)}
                                        disabled={saving}
                                        className={`${SEGMENTED_ITEM_BASE_CLASS} ${
                                            raidId === getRaidKey(row)
                                                ? SEGMENTED_ITEM_ACTIVE_CLASS
                                                : SEGMENTED_ITEM_INACTIVE_CLASS
                                        }`}
                                    >
                                        {row.difficulty}
                                    </button>
                                ))}
                            </div>
                        </div>
                    )}

                    {loading ? (
                        <p className="text-sm text-muted">正在读取副本信息…</p>
                    ) : loadError ? (
                        <div className="flex items-start gap-2">
                            <AlertTriangle className="w-4 h-4 text-ds-warning mt-0.5 flex-shrink-0" />
                            <p className="text-sm text-ds-warning">{loadError}</p>
                        </div>
                    ) : !source ? (
                        <div className="flex items-start gap-2">
                            <AlertTriangle className="w-4 h-4 text-ds-warning mt-0.5 flex-shrink-0" />
                            <p className="text-sm text-ds-warning leading-relaxed">
                                这个副本不是从官网公告解析来的，暂不支持在这里修改。
                                公告来源副本才能改名称、难度、人数与首领。
                            </p>
                        </div>
                    ) : (
                        <>
                            <label className="space-y-1 block">
                                <span className={LABEL_CLASS}>副本名称</span>
                                <input
                                    type="text"
                                    value={name}
                                    onChange={event => setName(event.target.value)}
                                    disabled={saving}
                                    className={INPUT_CLASS}
                                    autoFocus
                                />
                            </label>

                            <div className="space-y-1">
                                <span className={LABEL_CLASS}>难度 / 人数</span>
                                <div className="flex items-center gap-2 flex-wrap">
                                    <div className={SEGMENTED_CLASS}>
                                        {DIFFICULTIES.map(item => (
                                            <button
                                                key={item}
                                                type="button"
                                                onClick={() => setDifficulty(item)}
                                                disabled={saving}
                                                className={`${SEGMENTED_ITEM_BASE_CLASS} ${
                                                    difficulty === item
                                                        ? SEGMENTED_ITEM_ACTIVE_CLASS
                                                        : SEGMENTED_ITEM_INACTIVE_CLASS
                                                }`}
                                            >
                                                {item}
                                            </button>
                                        ))}
                                    </div>
                                    <div className={SEGMENTED_CLASS}>
                                        {[10, 25].map(count => (
                                            <button
                                                key={count}
                                                type="button"
                                                onClick={() => setPlayerCount(count)}
                                                disabled={saving}
                                                className={`${SEGMENTED_ITEM_BASE_CLASS} ${
                                                    playerCount === count
                                                        ? SEGMENTED_ITEM_ACTIVE_CLASS
                                                        : SEGMENTED_ITEM_INACTIVE_CLASS
                                                }`}
                                            >
                                                {count} 人
                                            </button>
                                        ))}
                                    </div>
                                </div>
                            </div>

                            <label className="space-y-1 block">
                                <span className={LABEL_CLASS}>首领（用顿号分隔）</span>
                                <input
                                    type="text"
                                    value={bossesText}
                                    onChange={event => setBossesText(event.target.value)}
                                    disabled={saving}
                                    className={INPUT_CLASS}
                                    placeholder="一号首领、二号首领"
                                />
                            </label>

                            <label className="space-y-1 block">
                                <span className={LABEL_CLASS}>备注</span>
                                <input
                                    type="text"
                                    value={notes}
                                    onChange={event => setNotes(event.target.value)}
                                    disabled={saving}
                                    className={INPUT_CLASS}
                                    placeholder="可留空"
                                />
                            </label>

                            <label className="flex items-center gap-2 text-xs text-muted">
                                <input
                                    type="checkbox"
                                    checked={isActive}
                                    onChange={event => setIsActive(event.target.checked)}
                                    disabled={saving}
                                />
                                在副本列表中启用
                            </label>

                            {source.articleTitle && (
                                <p className="text-xs text-muted leading-relaxed">
                                    来源：{source.articleTitle}
                                    {source.articleTime ? `（${source.articleTime}）` : ''}
                                </p>
                            )}
                        </>
                    )}
                </div>

                <div className="px-6 py-3 border-t border-base flex justify-end gap-2">
                    <button
                        type="button"
                        onClick={onClose}
                        disabled={saving}
                        className="px-4 py-2 rounded-lg border border-base text-sm text-main hover:bg-base transition-colors disabled:opacity-50"
                    >
                        {source ? '取消' : '关闭'}
                    </button>
                    {source && (
                        <button
                            type="button"
                            onClick={handleSave}
                            disabled={saving || loading}
                            className="px-4 py-2 rounded-lg bg-primary text-white text-sm font-medium hover:bg-primary-hover transition-colors disabled:opacity-50"
                        >
                            {saving ? '保存中…' : '保存'}
                        </button>
                    )}
                </div>
            </div>
        </div>
    );
};
