import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import type {
  EquipmentAttribute,
  EquipmentItem,
  EquipmentSuit,
  RoleEquipmentDetail,
} from '../../services/equipmentLibrary';
import { RoleEquipmentSummary } from './RoleEquipmentSummary';

const makeItem = (name: string): EquipmentItem => ({
  slotIndex: 4,
  slotName: '帽子',
  itemId: 1,
  name,
  jx3Id: 1,
  itemType: 'armor',
  star: 3,
  qualityLevel: 1110,
  strength: 1,
  maxStrength: 6,
  baseScore: 1000,
  refineBonus: 0,
  gemBonus: 0,
  totalScore: 1000,
  attributes: [],
  gems: [],
  gemSockets: [],
  stoneIconFrame: 0,
  notStrengthened: false,
  durability: 0,
  feaEnchant: 0,
  feaEnchantLines: [],
  requireLevel: 50,
  temporaryEnchantText: null,
  temporaryEnchantItemId: 0,
  permanentEnchantText: null,
  permanentEnchantItemId: 0,
  diamondCount: 0,
  sourceEntries: [],
  specialText: null,
  setName: null,
  setCount: null,
  setActive: null,
  setPieces: [],
  setEffects: [],
  recommendKungfu: null,
  appearanceName: null,
});

const baseAttributes = (count: number): EquipmentAttribute[] =>
  Array.from({ length: count }, (_, index) => {
    const i = index + 1;
    return {
      name: `基础${i}`,
      base: 1000 + i,
      bonus: i > 1 ? i * 10 + 1 : 0,
      color: 'white',
    };
  });

const battleAttributes = (count: number): EquipmentAttribute[] =>
  Array.from({ length: count }, (_, index) => {
    const i = index + 1;
    return {
      name: `战斗${i}`,
      base: 2000 + i,
      bonus: i * 10 + 2,
      color: 'green',
    };
  });

const makeSuit = (overrides: Partial<EquipmentSuit> = {}): EquipmentSuit => ({
  suitIndex: 1,
  authoritativeScore: 123456,
  computedScore: 111111,
  items: [makeItem('流云冠'), makeItem('流云衣')],
  attributes: [],
  ...overrides,
});

const makeDetail = (overrides: Partial<RoleEquipmentDetail> = {}): RoleEquipmentDetail => ({
  ownerKey: 'owner-1',
  roleName: '测试角色',
  serverName: '唯我独尊',
  forceId: 3,
  forceName: '天策',
  level: 130,
  scores: [123456],
  wornSuit: 1,
  suits: [makeSuit()],
  ...overrides,
});

const renderSummary = (
  detail: RoleEquipmentDetail,
  suit: EquipmentSuit = detail.suits[0],
  forceId?: number,
): string =>
  renderToStaticMarkup(<RoleEquipmentSummary detail={detail} suit={suit} forceId={forceId} />);

describe('RoleEquipmentSummary', () => {
  it('显示心法名称、等级与已装备数量（普通心法上限 12），装分优先权威值并千分位格式化', () => {
    const markup = renderSummary(makeDetail());
    expect(markup).toContain('天策');
    expect(markup).toContain('等级 130 · 已装备 2/12');
    expect(markup).toContain('装备分数');
    expect(markup).toContain('123,456');
    expect(markup).not.toContain('111,111');
    expect(markup).toContain('属性加成：无');
  });

  it('权威装分为 0 时回退复算装分，并随传入套装变化', () => {
    const suit = makeSuit({
      suitIndex: 2,
      authoritativeScore: 0,
      computedScore: 98765,
    });
    const markup = renderSummary(makeDetail({ wornSuit: 2 }), suit);
    expect(markup).toContain('98,765');
    expect(markup).not.toContain('123,456');
  });

  it('藏剑（forceId 8）装备上限为 13', () => {
    const detail = makeDetail({ forceId: 8, forceName: '藏剑' });
    const markup = renderSummary(detail);
    expect(markup).toContain('等级 130 · 已装备 2/13');
    expect(markup).toContain('藏剑');
  });

  it('forceName 为空时不显示名称标签，但支持按 forceId 兜底图标', () => {
    const detail = makeDetail({ forceId: 0, forceName: '' });
    const withFallback = renderSummary(detail, detail.suits[0], 3);
    expect(withFallback).not.toContain('text-sm font-medium text-ds-fg">天策<');
    expect(withFallback).toContain('等级 130 · 已装备 2/12');
    expect(withFallback).not.toContain('已装备 2/13');
    expect(withFallback).toMatch(/title="天策"|alt="天策"|>天策</);
  });

  it('基础属性（white）与战斗属性（green）分组，各默认 8 条并可分别展开全部', () => {
    const attributes = [...baseAttributes(10), ...battleAttributes(9)];
    const suit = makeSuit({ attributes });
    const markup = renderSummary(makeDetail(), suit);
    expect(markup).toContain('基础属性加成');
    expect(markup).toContain('战斗属性加成');

    for (let i = 1; i <= 8; i += 1) {
      expect(markup).toContain(`>基础${i}<`);
      expect(markup).toContain(`>战斗${i}<`);
    }
    expect(markup).not.toContain('>基础9<');
    expect(markup).not.toContain('>基础10<');
    expect(markup).not.toContain('>战斗9<');
    expect(markup.match(/>展开全部</g)?.length ?? 0).toBe(2);
    expect(markup).toContain('战斗属性加成');
  });

  it('数值展示 base (+bonus)，不加百分号、不换算、不截断', () => {
    const suit = makeSuit({
      attributes: [
        { name: '外功攻击', base: 1234, bonus: 56, color: 'white' },
        { name: '外功会心', base: 789, bonus: 0, color: 'green' },
      ],
    });
    const markup = renderSummary(makeDetail(), suit);
    // 属性合计保留游戏内原始属性名
    expect(markup).toContain('>外功攻击<');
    expect(markup).toContain('>1,234<');
    expect(markup).toContain('(+56)');
    expect(markup).toContain('>外功会心<');
    expect(markup).toContain('>789<');
    expect(markup).not.toContain('(+0)');
    expect(markup).not.toContain('%');
    expect(markup).not.toContain('truncate');
    expect(markup).not.toContain('line-clamp');
  });

  it('只要基础属性时不渲染战斗属性分组，反之亦然', () => {
    const basicOnly = renderSummary(makeDetail(), makeSuit({ attributes: baseAttributes(2) }));
    expect(basicOnly).toContain('基础属性加成');
    expect(basicOnly).not.toContain('战斗属性加成');
    expect(basicOnly).not.toContain('展开全部');

    const battleOnly = renderSummary(makeDetail(), makeSuit({ attributes: battleAttributes(2) }));
    expect(battleOnly).toContain('战斗属性加成');
    expect(battleOnly).not.toContain('基础属性加成');
  });
});
