import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';

const { getStatusMock, listIngestedMock } = vi.hoisted(() => ({
    getStatusMock: vi.fn(),
    listIngestedMock: vi.fn(),
}));

vi.mock('../../services/announcementRaid', () => ({
    announcementRaidService: {
        getStatus: getStatusMock,
        listIngested: listIngestedMock,
        scanNow: vi.fn(),
        update: vi.fn(),
        remove: vi.fn(),
    },
}));

import { ConfigAnnouncementSections } from './ConfigAnnouncementSections';

const renderSections = (): string => renderToStaticMarkup(<ConfigAnnouncementSections />);

describe('ConfigAnnouncementSections', () => {
    it('只保留公告解析状态，并指向副本卡片去改删公告副本', () => {
        const markup = renderSections();
        expect(markup).toContain('官网公告解析');
        expect(markup).toContain('副本卡片');
        // 设置页不再重复维护一份公告副本列表
        expect(markup).not.toContain('公告来源副本');
    });

    it('提供手动立即解析入口，并说明解析频率', () => {
        const markup = renderSections();
        expect(markup).toContain('立即解析');
        expect(markup).toContain('每周自动读取官网公告');
    });

    it('首次渲染为读取中，不会因为后端未返回而渲染出空列表结论', () => {
        const markup = renderSections();
        expect(markup).toContain('正在读取');
        expect(markup).not.toContain('还没有从公告解析出副本');
    });
});
