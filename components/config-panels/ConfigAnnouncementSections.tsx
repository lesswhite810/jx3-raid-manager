import React, { useCallback, useEffect, useState } from 'react';
import { Newspaper, RefreshCw } from 'lucide-react';
import { toast } from '../../utils/toastManager';
import {
    announcementRaidService,
    AnnouncementIngestedRaid,
    AnnouncementStatus,
} from '../../services/announcementRaid';
import { ConfigSection } from './ConfigSection';
import { ROW_CLASS, ROW_HINT_CLASS } from './configPanelStyles';

/** 行内小按钮：次要操作 */
const SECONDARY_BTN_CLASS =
    'flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-base bg-surface text-xs font-medium ' +
    'text-main hover:border-primary hover:text-primary transition-colors disabled:opacity-50';

/**
 * 系统配置 · 官网公告解析（「游戏与应用」页签内）
 *
 * 官网每周公告里的「全新…团队秘境」由后端自动解析入库。这里只负责展示解析进度、
 * 手动立即扫描；解析出来的副本在「副本管理 → 副本卡片」里改或删，不在这里重复维护一份列表。
 */
export const ConfigAnnouncementSections: React.FC = () => {
    const [status, setStatus] = useState<AnnouncementStatus | null>(null);
    const [raids, setRaids] = useState<AnnouncementIngestedRaid[]>([]);
    const [loading, setLoading] = useState(true);
    const [loadError, setLoadError] = useState<string | null>(null);
    const [scanning, setScanning] = useState(false);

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
            setLoadError('读取公告解析状态失败，请稍后重试');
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

    return (
        <>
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
                            {loadError
                                ? loadError
                                : status?.lastMessage || '解析结果会记录在这里'}
                            {status && status.scannedArticleCount > 0
                                ? ` · 已检查 ${status.scannedArticleCount} 条公告`
                                : ''}
                        </p>
                        <p className={`${ROW_HINT_CLASS} mt-1`}>
                            {loading
                                ? '正在读取公告副本…'
                                : raids.length > 0
                                    ? `已从公告入库 ${raids.length} 个副本，可在「副本管理 → 副本卡片」里修改或删除`
                                    : '还没有从公告解析出副本'}
                        </p>
                    </div>
                    <div className="flex items-center gap-2 flex-shrink-0">
                        {loadError && (
                            <button type="button" onClick={load} className={SECONDARY_BTN_CLASS}>
                                重试
                            </button>
                        )}
                        <button
                            type="button"
                            onClick={handleScan}
                            disabled={scanning}
                            className={SECONDARY_BTN_CLASS}
                        >
                            <RefreshCw className={`w-3.5 h-3.5 ${scanning ? 'animate-spin' : ''}`} />
                            {scanning ? '解析中…' : '立即解析'}
                        </button>
                    </div>
                </div>
            </ConfigSection>

            <div className="flex items-start gap-2 text-xs text-muted leading-relaxed">
                <Newspaper className="w-3.5 h-3.5 mt-0.5 flex-shrink-0" />
                <p>
                    公告解析只认「N、全新 X 人[普通|英雄|挑战]模式团队秘境·副本名」这类小标题。
                    解析出的副本会出现在副本列表里，名称、难度、人数、首领都能在副本卡片上直接改；
                    删除后同一条公告不会再次自动入库。
                </p>
            </div>
        </>
    );
};
