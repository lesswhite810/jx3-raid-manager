import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { Raid } from '../types';

const { listIngestedMock } = vi.hoisted(() => ({
    listIngestedMock: vi.fn(),
}));

vi.mock('../services/announcementRaid', () => ({
    announcementRaidService: {
        getStatus: vi.fn(),
        listIngested: listIngestedMock,
        scanNow: vi.fn(),
        update: vi.fn(),
        remove: vi.fn(),
    },
}));

import { RaidEditModal } from './RaidEditModal';

const makeRaid = (overrides: Partial<Raid> = {}): Raid => ({
    name: '浮屠寂庐',
    difficulty: '挑战',
    playerCount: 25,
    version: '苍生铸世',
    isActive: true,
    ...overrides,
});

const renderModal = (raid: Raid, candidates?: Raid[]): string =>
    renderToStaticMarkup(
        <RaidEditModal raid={raid} candidates={candidates} onClose={() => {}} onSaved={() => {}} />,
    );

describe('RaidEditModal', () => {
    it('渲染修改副本的标题与关闭入口，未读到公告来源前不展示保存按钮', () => {
        const markup = renderModal(makeRaid());
        expect(markup).toContain('修改副本');
        expect(markup).toContain('关闭');
        expect(markup).not.toContain('保存中…');
    });

    it('同一副本有多个难度时提供难度切换', () => {
        const markup = renderModal(makeRaid(), [
            makeRaid({ difficulty: '普通', playerCount: 10 }),
            makeRaid({ difficulty: '挑战', playerCount: 25 }),
        ]);
        expect(markup).toContain('要修改的难度');
        expect(markup).toContain('普通');
        expect(markup).toContain('挑战');
    });
});
