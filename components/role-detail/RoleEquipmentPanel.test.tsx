import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type {
  EquipmentItem,
  EquipmentSuit,
  RoleEquipmentDetail,
} from '../../services/equipmentLibrary';
import type { UseRoleEquipmentResult } from '../../hooks/useRoleEquipment';

vi.mock('../../hooks/useRoleEquipment', () => ({
  useRoleEquipment: vi.fn(),
}));

import { useRoleEquipment } from '../../hooks/useRoleEquipment';
import { RoleEquipmentPanel } from './RoleEquipmentPanel';

const mockHook = vi.mocked(useRoleEquipment);
const refresh = vi.fn();

const makeItem = (name: string, slotIndex = 4, jx3Id = 5001): EquipmentItem => ({
  slotIndex,
  slotName: slotIndex === 3 ? '衣服' : '帽子',
  itemId: jx3Id,
  name,
  jx3Id,
  itemType: 'armor',
  star: 4,
  qualityLevel: 1110,
  strength: 4,
  maxStrength: 6,
  baseScore: 2398,
  refineBonus: 180,
  gemBonus: 541,
  totalScore: 3119,
  attributes: [{ name: '体质', base: 579, bonus: 43, color: 'white' }],
  gems: [],
  gemSockets: [],
  stoneIconFrame: 0,
  notStrengthened: false,
  durability: 2777,
  feaEnchant: 0,
  feaEnchantLines: [],
  requireLevel: 50,
  temporaryEnchantText: null,
  temporaryEnchantItemId: 0,
  permanentEnchantText: null,
  permanentEnchantItemId: 0,
  diamondCount: 0,
  sourceEntries: ['秘境掉落'],
  specialText: null,
  setName: null,
  setCount: null,
  setActive: null,
  setPieces: [],
  setEffects: [],
  recommendKungfu: null,
  appearanceName: null,
});

const makeSuit = (suitIndex: number, score: number, items: EquipmentItem[]): EquipmentSuit => ({
  suitIndex,
  authoritativeScore: score,
  computedScore: 0,
  items,
  attributes: [],
});

const makeDetail = (overrides: Partial<RoleEquipmentDetail> = {}): RoleEquipmentDetail => ({
  ownerKey: 'owner-1',
  roleName: '测试角色',
  serverName: '唯我独尊',
  forceId: 3,
  forceName: '天策',
  level: 130,
  scores: [],
  wornSuit: 3,
  suits: [
    makeSuit(1, 10001, [makeItem('套装一装备')]),
    makeSuit(3, 30003, [makeItem('套装三装备')]),
    makeSuit(4, 40004, [makeItem('套装四装备')]),
  ],
  ...overrides,
});

const makeHookResult = (
  overrides: Partial<UseRoleEquipmentResult> = {},
): UseRoleEquipmentResult => ({
  status: 'idle',
  detail: null,
  error: null,
  iconUrls: {},
  refresh,
  ...overrides,
});

const setHook = (overrides: Partial<UseRoleEquipmentResult> = {}): void => {
  mockHook.mockReturnValue(makeHookResult(overrides));
};

const renderPanel = (props: Partial<React.ComponentProps<typeof RoleEquipmentPanel>> = {}): string =>
  renderToStaticMarkup(
    <RoleEquipmentPanel
      gameDirectory="E:\\JX3"
      roleName="测试角色"
      serverName="唯我独尊"
      {...props}
    />,
  );

beforeEach(() => {
  refresh.mockReset();
  setHook();
});

describe('RoleEquipmentPanel 卡片骨架与状态', () => {
  it('始终渲染「配装方案」卡片标题、数据来源副标题、重新读取图标按钮与 data-status', () => {
    const markup = renderPanel();
    expect(markup).toContain('aria-label="配装方案"');
    expect(markup).toContain('data-status="idle"');
    expect(markup).toContain('>配装方案</h3>');
    expect(markup).toContain('数据来自茗伊装备库，为游戏内上次登录时的快照');
    expect(markup).toContain('aria-label="重新读取装备"');
  });

  it('未配置目录（有回调）：显示前往设置按钮；无回调时不显示', () => {
    const withButton = renderPanel({ gameDirectory: '', onOpenConfig: () => undefined });
    expect(withButton).toContain('data-status="idle"');
    expect(withButton).toContain('尚未配置游戏目录，无法读取配装方案。');
    expect(withButton).toContain('前往设置');
    expect(withButton).not.toContain('role="status"');
    // 顶栏只保留图标按钮，中性空态里没有文字版「重新读取」
    expect(withButton).not.toContain('>重新读取<');

    const withoutButton = renderPanel({ gameDirectory: '', roleName: '', serverName: '' });
    expect(withoutButton).toContain('尚未配置游戏目录，无法读取配装方案。');
    expect(withoutButton).not.toContain('前往设置');
  });

  it('未配置目录但缺少角色信息时提示缺少角色或区服', () => {
    const markup = renderPanel({ roleName: '' });
    expect(markup).toContain('缺少角色或区服信息，暂时无法读取配装方案。');
    expect(markup).not.toContain('尚未配置游戏目录');
  });

  it('读取中：role=status、加载提示与禁用的重新读取按钮', () => {
    setHook({ status: 'loading' });
    const markup = renderPanel();
    expect(markup).toContain('data-status="loading"');
    expect(markup).toContain('role="status"');
    expect(markup).toContain('正在读取配装方案');
    expect(markup).toMatch(/<button[^>]*aria-label="重新读取装备"[^>]*disabled=""/);
    expect(markup).not.toContain('role="alert"');
  });

  it('无记录：中性空态，原样展示「装备库中没有…」并可重新读取', () => {
    setHook({
      status: 'empty',
      error: '装备库中没有找到角色「缺测」的装备记录',
    });
    const markup = renderPanel();
    expect(markup).toContain('data-status="empty"');
    expect(markup).toContain('装备库中没有找到角色「缺测」的装备记录');
    expect(markup).toContain('登录游戏并打开茗伊装备库后，点击「重新读取」再试一次。');
    expect(markup).toContain('重新读取');
    expect(markup).not.toContain('role="alert"');
    expect(markup).not.toContain('读取角色装备失败');

    setHook({ status: 'empty', error: null });
    const fallback = renderPanel();
    expect(fallback).toContain('装备库中暂无该角色的装备记录。');
  });

  it('读取失败：role=alert 原样错误 + 提示 + 唯一的重新读取按钮', () => {
    setHook({ status: 'error', error: '读取角色装备失败: 权限不足' });
    const markup = renderPanel();
    expect(markup).toContain('data-status="error"');
    expect(markup).toContain('role="alert"');
    expect(markup).toContain('读取角色装备失败: 权限不足');
    expect(markup).toContain('请确认游戏目录、角色名与区服正确，并在游戏内登录过该角色后重试。');
    expect(markup.match(/>重新读取</g)?.length ?? 0).toBe(1);
    expect(markup).not.toContain('前往设置');
  });

  it('读取失败且无错误原文时使用兜底文案', () => {
    setHook({ status: 'error', error: null });
    const markup = renderPanel();
    expect(markup).toContain('读取角色装备失败');
    expect(markup).toContain('role="alert"');
  });

  it('套装为空 / 当前套装无装备时显示中性提示', () => {
    setHook({ status: 'success', detail: makeDetail({ suits: [] }) });
    expect(renderPanel()).toContain('该角色的装备库快照中暂无可展示的套装装备。');

    setHook({
      status: 'success',
      detail: makeDetail({
        wornSuit: 1,
        suits: [makeSuit(1, 10001, [])],
      }),
    });
    const noItems = renderPanel();
    expect(noItems).toContain('该套装暂无可展示的装备。');
    expect(noItems).not.toContain('装备分数');
  });
});

describe('RoleEquipmentPanel 成功态套装切换与列表', () => {
  it('只渲染 detail.suits 中实际存在的套装按钮，标注穿戴中与装分 title，默认选中 wornSuit 对应套装', () => {
    setHook({ status: 'success', detail: makeDetail() });
    const markup = renderPanel();
    expect(markup).toContain('data-status="success"');
    expect(markup).toContain('role="group"');
    expect(markup).toContain('aria-label="切换套装"');

    expect(markup).toContain('title="套装 1，装分 10,001"');
    expect(markup).toContain('title="套装 3（穿戴中），装分 30,003"');
    expect(markup).toContain('title="套装 4，装分 40,004"');
    expect(markup).not.toContain('title="套装 2');
    expect(markup.match(/aria-pressed="true"/g)?.length ?? 0).toBe(1);
    expect(markup).toMatch(/aria-pressed="true"[^>]*title="套装 3（穿戴中），装分 30,003"/);
    expect(markup).toContain('>穿戴中</span>');
    expect(markup.match(/>穿戴中</g)?.length ?? 0).toBe(1);

    // 默认选中穿戴中的 3 号套装 → Summary 与 List 使用该套装数据
    expect(markup).toContain('装备分数');
    expect(markup).toContain('30,003');
    expect(markup).toContain('套装三装备');
    expect(markup).not.toContain('套装一装备');
    expect(markup).not.toContain('套装四装备');
    // 未选中的套装按钮仍通过 title 展示各自装分，因此这里只核对装备内容区没有串用其它套装条目
    const summaryIndex = markup.indexOf('装备分数');
    const listIndex = markup.indexOf('套装三装备');
    expect(summaryIndex).toBeGreaterThan(-1);
    expect(listIndex).toBeGreaterThan(summaryIndex);
  });

  it('wornSuit 找不到对应套装时回退第一个套装', () => {
    setHook({
      status: 'success',
      detail: makeDetail({
        wornSuit: 2,
        suits: [
          makeSuit(1, 10001, [makeItem('套装一装备')]),
          makeSuit(4, 40004, [makeItem('套装四装备')]),
        ],
      }),
    });
    const markup = renderPanel();
    expect(markup).toMatch(/aria-pressed="true"[^>]*title="套装 1，装分 10,001"/);
    expect(markup).toContain('10,001');
    expect(markup).toContain('套装一装备');
    expect(markup).not.toContain('套装四装备');
    expect(markup).not.toContain('穿戴中');
  });

  it('列表只显示有效装备部位、按 SLOT_ORDER 排序并提示未装备部位数量', () => {
    setHook({
      status: 'success',
      detail: makeDetail({
        wornSuit: 1,
        suits: [
          makeSuit(1, 10001, [
            makeItem('流云冠', 4, 5001),
            makeItem('不属于装备栏', 99, 5002),
            makeItem('流云衣', 3, 5003),
          ]),
        ],
      }),
    });
    const markup = renderPanel();
    expect(markup).toContain('流云冠');
    expect(markup).toContain('流云衣');
    expect(markup).not.toContain('不属于装备栏');
    expect(markup.indexOf('流云冠')).toBeLessThan(markup.indexOf('流云衣'));
    expect(markup).toContain('另有 10 个部位未装备');
    // 已装备计数使用套装原始 items（与列表过滤相互独立）
    expect(markup).toContain('已装备 3/12');
  });

  it('图标反查结果从 hook 的 iconUrls 传入行内 EquipmentIcon', () => {
    setHook({
      status: 'success',
      detail: makeDetail({
        wornSuit: 1,
        suits: [makeSuit(1, 10001, [makeItem('流云冠', 4, 5001)])],
      }),
      iconUrls: { '5001': 'https://icon.jx3box.com/icon/5001.png' },
    });
    const markup = renderPanel();
    expect(markup).toContain('src="https://icon.jx3box.com/icon/5001.png"');
    expect(markup).toContain('alt="流云冠"');
  });

  it('将 forceId 传给 Summary 作为图标兜底', () => {
    setHook({
      status: 'success',
      detail: makeDetail({ forceId: 0, forceName: '' }),
    });
    const markup = renderPanel({ forceId: 3 });
    expect(markup).not.toContain('text-sm font-medium text-ds-fg">天策<');
    expect(markup).toMatch(/title="天策"|alt="天策"|>天策</);
  });

  it('成功态按规格渲染「左摘要 + 右列表」两栏，并优先用心法名替换门派名', () => {
    setHook({ status: 'success', detail: makeDetail() });
    const markup = renderPanel({ martial: '铁牢律' });

    expect(markup).toContain('lg:grid-cols-[minmax(0,1fr)_minmax(0,2fr)]');
    // 两栏必须 items-start：左摘要卡不被拉到与右侧列表等高（避免底部大片空白）
    expect(markup).toContain('lg:grid-cols-[minmax(0,1fr)_minmax(0,2fr)] items-start');
    // 心法名优先，detail.forceName（门派名「天策」）不再作为名称显示
    expect(markup).toContain('>铁牢律</span>');
    expect(markup).not.toContain('text-sm font-bold text-main">天策<');
    // 摘要卡在左栏、装备行列表在右栏
    const summaryIndex = markup.indexOf('装备分数');
    const listIndex = markup.indexOf('套装三装备');
    expect(summaryIndex).toBeGreaterThan(-1);
    expect(listIndex).toBeGreaterThan(summaryIndex);
  });
});
