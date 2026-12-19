import React, { useCallback, useEffect, useState } from 'react';
import { AlertTriangle, Newspaper, Pencil, RefreshCw, Trash2, X } from 'lucide-react';
import { toast } from '../../utils/toastManager';
import {
    announcementRaidService,
    AnnouncementIngestedRaid,
    AnnouncementStatus,
} from '../../services/announcementRaid';
import { ConfigSection } from './ConfigSection';
import {
    ROW_CLASS,
    ROW_HINT_CLASS,
    SECTION_CARD_CLASS,
    SEGMENTED_CLASS,
    SEGMENTED_ITEM_ACTIVE_CLASS,
    SEGMENTED_ITEM_BASE_CLASS,
    SEGMENTED_ITEM_INACTIVE_CLASS,
} from './configPanelStyles';

const DIFFICULTIES: Array<'普通' | '英雄' | '挑战'> = ['普通', '英雄', '挑战'];

/** 输入框统一样式：与仓库既有搜索框保持一致 */
const INPUT_CLASS =
    'w-full bg-surface border border-base rounded-lg px-2.5 py-1.5 text-sm text-main placeholder:text-muted ' +
    'focus:outline-none focus:ring-2 focus:ring-primary/20 focus:border-primary transition-all';

/** 行内小按钮：次要操作（修改） */
const SECONDARY_BTN_CLASS =
    'flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-base bg-surface text-xs font-medium ' +
    'text-main hover:border-primary hover:text-primary transition-colors disabled:opacity-50';

/** 行内小按钮：删除（红色系仅用于删除） */
const DANGER_BTN_CLASS =
    'flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-base bg-surface text-xs font-medium ' +
    'text-ds-danger hover:border-ds-danger hover:bg-ds-danger-soft transition-colors disabled:opacity-50';

/** 编辑草稿：把一条公告副本展开成可编辑字段 */
interface EditDraft {
    raidId: string;
    name: string;
    difficulty: '普通' | '英雄' | '挑战';
    playerCount: number;
    notes: string;
    isActive: boolean;
    /** 首领名用顿号/逗号/换行分隔，保存时再拆开 */
    bossesText: string;
}

const toDraft = (raid: AnnouncementIngestedRaid): EditDraft => ({
    raidId: raid.raidId,
    name: raid.raidName,
    difficulty: raid.difficulty,
    playerCount: raid.playerCount,
    notes: raid.notes,
    isActive: raid.isActive,
    bossesText: raid.bossNames.join('、'),
});

/** 把「顿号 / 逗号 / 换行」分隔的首领文本拆成数组 */
const splitBosses = (text: string): string[] =>
    text
        .split(/[、,，\n]/)
        .map(item => item.trim())
        .filter(Boolean);

/**
 * 系统配置 · 公告副本
 *
 * 官网每周公告里的「全新…团队秘境」由后端自动解析入库，这里负责人工兜底：
 * 查看解析结果、修正名称/难度/人数/首领、删除误解析的条目、手动立即扫描。
 */
export const ConfigAnnouncementPanel: React.FC = () => {
    const [status, setStatus] = useState<AnnouncementStatus | null>(null);
    const [raids, setRaids] = useState<AnnouncementIngestedRaid[]>([]);
    const [loading, setLoading] = useState(true);
    const [loadError, setLoadError] = useState<string | null>(null);
    const [scanning, setScanning] = useState(false);
    const [draft, setDraft] = useState<EditDraft | null>(null);
    const [saving, setSaving] = useState(false);
    const [deletingId, setDeletingId] = useState<string | null>(null);
    const [confirmDelete, setConfirmDelete] = useState<AnnouncementIngestedRaid | null>(null);

    const load = useCallback(async () => {
        setLoading(true);
        setLoadError(null);
        try {
            const [nextStatus, nextRaids] = await Promise.all([
                announcementRaidService.getStatus(),
                announcementRaidService.listIngested(),
            ]);
            setStatus(nextStatus);
            setRaids(nextRaids);
        } catch (error) {
            console.error('Failed to load announcement raids:', error);
            setLoadError('读取公告副本失败，请稍后重试');
        } finally {
            setLoading(false);
        }
    }, []);

    useEffect(() => {
        load();
    }, [load]);

    const handleScan = useCallback(async () => {
        setScanning(true);
        try {
            const result = await announcementRaidService.scanNow();
            if (result.newRaids > 0) {
                toast.success(result.message || `新增 ${result.newRaids} 个副本`);
            } else {
                toast.info(result.message || '本次没有解析到新副本');
            }
            await load();
        } catch (error) {
            console.error('Failed to scan announcements:', error);
            toast.error('解析官网公告失败，请检查网络后重试');
        } finally {
            setScanning(false);
        }
    }, [load]);

    const handleSave = useCallback(async () => {
        if (!draft) return;
        if (!draft.name.trim()) {
            toast.error('副本名称不能为空');
            return;
        }
        const bossNames = splitBosses(draft.bossesText);
        const source = raids.find(item => item.raidId === draft.raidId);
        if (!source) {
            toast.error('找不到要修改的副本，请刷新后重试');
            return;
        }
        setSaving(true);
        try {
            await announcementRaidService.update({
                articleId: source.articleId,
                raidId: draft.raidId,
                name: draft.name.trim(),
                difficulty: draft.difficulty,
                playerCount: draft.playerCount,
                notes: draft.notes.trim(),
                isActive: draft.isActive,
                bossNames,
            });
            toast.success('已保存修改');
            setDraft(null);
            await load();
        } catch (error) {
            console.error('Failed to update announcement raid:', error);
            const message = error instanceof Error ? error.message : String(error);
            toast.error(message || '保存失败，请稍后重试');
        } finally {
            setSaving(false);
        }
    }, [draft, load, raids]);

    const handleDelete = useCallback(async (raid: AnnouncementIngestedRaid) => {
        setDeletingId(raid.raidId);
        try {
            await announcementRaidService.remove(raid.articleId, raid.raidId);
            toast.success(`已删除副本「${raid.raidName}」`);
            setConfirmDelete(null);
            if (draft?.raidId === raid.raidId) setDraft(null);
            await load();
        } catch (error) {
            console.error('Failed to delete announcement raid:', error);
            toast.error('删除失败，请稍后重试');
        } finally {
            setDeletingId(null);
        }
    }, [draft?.raidId, load]);

    return (
        <div className="space-y-5">
            <ConfigSection
                title="官网公告解析"
                hint="每周自动读取官网公告，把「全新…团队秘境」解析成副本并加入副本列表；同一条公告只会解析一次。"
            >
                <div className={ROW_CLASS}>
                    <div className="flex-1 min-w-0">
                        <p className="text-sm text-main">
                            {status?.lastScanAt
                                ? `上次解析：${status.lastScanAt}`
                                : '尚未解析过官网公告'}
                        </p>
                        <p className={`${ROW_HINT_CLASS} mt-1`}>
                            {status?.lastMessage || '解析结果会记录在这里'}
                            {status && status.scannedArticleCount > 0
                                ? ` · 已检查 ${status.scannedArticleCount} 条公告`
                                : ''}
                        </p>
                    </div>
                    <button
                        type="button"
                        onClick={handleScan}
                        disabled={scanning}
                        className={`${SECONDARY_BTN_CLASS} flex-shrink-0`}
                    >
                        <RefreshCw className={`w-3.5 h-3.5 ${scanning ? 'animate-spin' : ''}`} />
                        {scanning ? '解析中…' : '立即解析'}
                    </button>
                </div>
            </ConfigSection>

            <ConfigSection
                title="公告来源副本"
                hint="这些副本来自官网公告，可以在这里修正参数或删除误解析的条目；删除后不会被重新加入。"
            >
                {loading ? (
                    <div className={`${ROW_CLASS} text-sm text-muted`}>正在读取…</div>
                ) : loadError ? (
                    <div className={`${ROW_CLASS} items-start`}>
                        <AlertTriangle className="w-4 h-4 text-ds-warning mt-0.5 flex-shrink-0" />
                        <p className="text-sm text-ds-warning flex-1">{loadError}</p>
                        <button type="button" onClick={load} className={SECONDARY_BTN_CLASS}>
                            重试
                        </button>
                    </div>
                ) : raids.length === 0 ? (
                    <div className={`${ROW_CLASS} items-start gap-3`}>
                        <Newspaper className="w-4 h-4 text-muted mt-0.5 flex-shrink-0" />
                        <p className="text-sm text-muted flex-1">
                            还没有从公告解析出副本。新版本开放团队秘境后，点击上方「立即解析」即可尝试读取。
                        </p>
                    </div>
                ) : (
                    raids.map(raid => {
                        const editing = draft?.raidId === raid.raidId;
                        return (
                            <div key={`${raid.articleId}-${raid.raidId}`} className="py-3.5 space-y-3">
                                {editing && draft ? (
                                    <div className="space-y-3">
                                        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                                            <label className="space-y-1">
                                                <span className={ROW_HINT_CLASS}>副本名称</span>
                                                <input
                                                    type="text"
                                                    value={draft.name}
                                                    onChange={e => setDraft({ ...draft, name: e.target.value })}
                                                    className={INPUT_CLASS}
                                                />
                                            </label>
                                            <div className="space-y-1">
                                                <span className={ROW_HINT_CLASS}>难度 / 人数</span>
                                                <div className="flex items-center gap-2">
                                                    <div className={SEGMENTED_CLASS}>
                                                        {DIFFICULTIES.map(item => (
                                                            <button
                                                                key={item}
                                                                type="button"
                                                                onClick={() => setDraft({ ...draft, difficulty: item })}
                                                                className={`${SEGMENTED_ITEM_BASE_CLASS} ${
                                                                    draft.difficulty === item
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
                                                                onClick={() => setDraft({ ...draft, playerCount: count })}
                                                                className={`${SEGMENTED_ITEM_BASE_CLASS} ${
                                                                    draft.playerCount === count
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
                                        </div>
                                        <label className="space-y-1 block">
                                            <span className={ROW_HINT_CLASS}>首领（用顿号分隔）</span>
                                            <input
                                                type="text"
                                                value={draft.bossesText}
                                                onChange={e => setDraft({ ...draft, bossesText: e.target.value })}
                                                className={INPUT_CLASS}
                                                placeholder="一号首领、二号首领"
                                            />
                                        </label>
                                        <label className="space-y-1 block">
                                            <span className={ROW_HINT_CLASS}>备注</span>
                                            <input
                                                type="text"
                                                value={draft.notes}
                                                onChange={e => setDraft({ ...draft, notes: e.target.value })}
                                                className={INPUT_CLASS}
                                            />
                                        </label>
                                        <div className="flex items-center justify-between gap-3">
                                            <label className="flex items-center gap-2 text-xs text-muted">
                                                <input
                                                    type="checkbox"
                                                    checked={draft.isActive}
                                                    onChange={e => setDraft({ ...draft, isActive: e.target.checked })}
                                                />
                                                在副本列表中启用
                                            </label>
                                            <div className="flex items-center gap-2">
                                                <button
                                                    type="button"
                                                    onClick={() => setDraft(null)}
                                                    disabled={saving}
                                                    className={SECONDARY_BTN_CLASS}
                                                >
                                                    <X className="w-3.5 h-3.5" />
                                                    取消
                                                </button>
                                                <button
                                                    type="button"
                                                    onClick={handleSave}
                                                    disabled={saving}
                                                    className={SECONDARY_BTN_CLASS}
                                                >
                                                    {saving ? '保存中…' : '保存'}
                                                </button>
                                            </div>
                                        </div>
                                    </div>
                                ) : (
                                    <div className="flex items-start gap-3">
                                        <div className="flex-1 min-w-0 space-y-1">
                                            <p className="text-sm font-medium text-main truncate">
                                                {raid.raidName}
                                                <span className="ml-2 text-xs font-normal text-muted">
                                                    {raid.playerCount} 人 · {raid.difficulty}
                                                    {raid.isActive ? '' : ' · 已停用'}
                                                </span>
                                            </p>
                                            <p className="text-xs text-muted">
                                                {raid.bossNames.length > 0
                                                    ? `首领：${raid.bossNames.join('、')}`
                                                    : '未解析到首领'}
                                            </p>
                                            <p className="text-xs text-muted">
                                                来源：{raid.articleTitle || '官网公告'}（{raid.articleTime || '时间未知'}）
                                                {raid.notes ? ` · ${raid.notes}` : ''}
                                            </p>
                                        </div>
                                        <div className="flex items-center gap-2 flex-shrink-0">
                                            <button
                                                type="button"
                                                onClick={() => setDraft(toDraft(raid))}
                                                className={SECONDARY_BTN_CLASS}
                                            >
                                                <Pencil className="w-3.5 h-3.5" />
                                                修改
                                            </button>
                                            <button
                                                type="button"
                                                onClick={() => setConfirmDelete(raid)}
                                                disabled={deletingId === raid.raidId}
                                                className={DANGER_BTN_CLASS}
                                            >
                                                <Trash2 className="w-3.5 h-3.5" />
                                                删除
                                            </button>
                                        </div>
                                    </div>
                                )}
                                {confirmDelete?.raidId === raid.raidId && (
                                    <div className={`${SECTION_CARD_CLASS} border-ds-danger/40 px-3 py-2.5 flex items-center gap-3`}>
                                        <AlertTriangle className="w-4 h-4 text-ds-danger flex-shrink-0" />
                                        <p className="text-xs text-main flex-1">
                                            删除后该副本及其首领配置会一并移除，且不会被公告重新加入。确认删除？
                                        </p>
                                        <button
                                            type="button"
                                            onClick={() => setConfirmDelete(null)}
                                            disabled={deletingId === raid.raidId}
                                            className={SECONDARY_BTN_CLASS}
                                        >
                                            取消
                                        </button>
                                        <button
                                            type="button"
                                            onClick={() => handleDelete(raid)}
                                            disabled={deletingId === raid.raidId}
                                            className={DANGER_BTN_CLASS}
                                        >
                                            {deletingId === raid.raidId ? '删除中…' : '确认删除'}
                                        </button>
                                    </div>
                                )}
                            </div>
                        );
                    })
                )}
            </ConfigSection>

            <div className="flex items-start gap-2 text-xs text-muted leading-relaxed">
                <Newspaper className="w-3.5 h-3.5 mt-0.5 flex-shrink-0" />
                <p>
                    公告解析只认「N、全新 X 人[普通|英雄|挑战]模式团队秘境·副本名」这类小标题。
                    若公告里出现但这里没有，可先在副本列表手动新增，再回到本面板核对。
                </p>
            </div>
        </div>
    );
};
