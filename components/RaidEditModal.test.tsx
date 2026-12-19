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
        addDifficulty: vi.fn(),
        remove: vi.fn(),
    },
}));

import { RaidEditModal, getAvailableDifficultyCombos } from './RaidEditModal';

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

    it('以无障碍对话框呈现：带 role、aria-modal 与可聚焦容器', () => {
        const markup = renderModal(makeRaid());
        expect(markup).toContain('role="dialog"');
        expect(markup).toContain('aria-modal="true"');
        expect(markup).toContain('aria-labelledby="raid-edit-dialog-title"');
        expect(markup).toContain('id="raid-edit-dialog-title"');
        expect(markup).toContain('tabindex="-1"');
    });

    it('同一副本有多个难度时不再提供「要修改的难度」切换入口', () => {
        const markup = renderModal(makeRaid(), [
            makeRaid({ difficulty: '普通', playerCount: 10 }),
            makeRaid({ difficulty: '挑战', playerCount: 25 }),
        ]);
        expect(markup).not.toContain('要修改的难度');
        expect(markup).toContain('正在读取副本信息…');
    });

    it('只把尚未占用的组合列为可添加难度，不替用户预选', () => {
        const list = [
            makeRaid({ difficulty: '普通', playerCount: 25 }),
            makeRaid({ difficulty: '英雄', playerCount: 25 }),
        ];
        expect(getAvailableDifficultyCombos(list).map(c => `${c.playerCount}人${c.difficulty}`)).toEqual([
            '10人普通',
            '10人英雄',
            '10人挑战',
            '25人挑战',
        ]);
        expect(
            getAvailableDifficultyCombos([...list, makeRaid({ difficulty: '普通', playerCount: 10 })]).map(
                c => `${c.playerCount}人${c.difficulty}`,
            ),
        ).toEqual(['10人英雄', '10人挑战', '25人挑战']);
        expect(getAvailableDifficultyCombos(list)).not.toContainEqual({ playerCount: 25, difficulty: '普通' });
    });
});
