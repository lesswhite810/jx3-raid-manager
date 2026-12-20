import { renderToStaticMarkup } from 'react-dom/server';
import { beforeEach, describe, expect, it } from 'vitest';
import type { EquipmentItem } from '../../services/equipmentLibrary';
import {
  RoleEquipmentRow,
  resetEnchantPrimaryCacheForTest,
  seedEnchantIconCacheForTest,
  seedEnchantPrimaryCacheForTest,
} from './RoleEquipmentRow';

const makeItem = (overrides: Partial<EquipmentItem> = {}): EquipmentItem => ({
  slotIndex: 4,
  slotName: '帽子',
  itemId: 1001,
  name: '流云冠',
  jx3Id: 5001,
  itemType: 'armor',
  star: 4,
  qualityLevel: 1110,
  strength: 4,
  maxStrength: 6,
  baseScore: 2398,
  refineBonus: 180,
  gemBonus: 541,
  totalScore: 3119,
  attributes: [
    { name: '体质', base: 579, bonus: 43, color: 'white' },
    { name: '外功攻击', base: 1204, bonus: 0, color: 'green' },
  ],
  gems: [{ name: '力道', base: 26, bonus: 0, color: 'white' }],
  gemSockets: [
    { iconFrame: 7529, text: '外功会心等级提高26', isEmpty: false },
    { iconFrame: 7529, text: '力道提高？', isEmpty: true },
  ],
  stoneIconFrame: 2341,
  notStrengthened: true,
  durability: 2777,
  feaEnchant: 407,
  feaEnchantLines: [
    '外功会心等级提高52',
    '外功攻击提高104',
    '外功会心效果等级提高208',
  ],
  requireLevel: 50,
  temporaryEnchantText: '外功攻击提高39',
  temporaryEnchantItemId: 0,
  permanentEnchantText: null,
  permanentEnchantItemId: 0,
  diamondCount: 3,
  sourceEntries: ['秘境掉落', '装备物资(侠行·兑换牌)'],
  specialText: '使用：大幅提升自身全破防等级，持续15秒。名剑大会中无法生效。',
  bigEnchantText: '命中目标有20%几率使自身全破防等级提高90点，持续15秒。',
  hasUseEffect: true,
  useEffectText: '使用：大幅提升自身全破防等级，持续15秒。名剑大会中无法生效。',
  useIntervalText: '使用间隔3分钟',
  setName: '北天药宗·套装',
  setCount: '4/5',
  setActive: 4,
  setPieces: ['流云冠', '流云衣'],
  setEffects: [
    { tier: 2, text: '全会心等级提高381' },
    { tier: 4, text: '全破防等级提高500' },
    { tier: 5, text: '未激活档位' },
  ],
  recommendKungfu: '凌海诀',
  appearanceName: '外观·流云',
  ...overrides,
});

const renderRow = (
  overrides: Partial<EquipmentItem> = {},
  options: { expanded?: boolean; iconUrl?: string; wornNames?: Set<string> } = {},
): string =>
  renderToStaticMarkup(
    <RoleEquipmentRow
      item={makeItem(overrides)}
      expanded={options.expanded ?? false}
      onToggle={() => undefined}
      iconUrl={options.iconUrl}
      wornNames={options.wornNames}
    />,
  );

beforeEach(() => {
  resetEnchantPrimaryCacheForTest();
});

describe('RoleEquipmentRow 折叠态四列紧凑行', () => {
  it('第 1–2 列：图标、品质色名称、精炼括号、标记、品质等级与绿色属性短词', () => {
    const markup = renderRow();
    expect(markup).toContain('role="region"');
    expect(markup).toContain('aria-labelledby=');
    expect(markup).toContain('aria-label="流云冠"');
    expect(markup).not.toContain('<img src="https://icon.jx3box.com/icon/5001.png"');
    expect(markup).toContain('text-ds-quality-4');
    expect(markup).toContain('border-ds-quality-4');
    expect(markup).toContain('(4)');
    expect(markup).not.toContain('精炼 4/6');
    expect(markup).toContain('未强化(限时)');
    expect(markup).toContain('特效');
    expect(markup).toContain('>帽子<');

    // 第二行：品质等级数字 + 仅绿色属性的短词（去「等级」、去「外功/内功」前缀、去重）
    expect(markup).toContain('1,110');
    // 该装备只有「外功攻击」一个绿色属性：剔除攻击类后没有短词可留，回退保留，避免空行
    expect(markup).toContain('攻击');
    expect(markup).not.toContain('体质');
    expect(markup).not.toContain('579');
    expect(markup).not.toContain('装备分数');
    expect(markup).not.toContain('line-clamp');
    expect(markup).not.toContain('truncate');

    // 图标地址存在时优先用图片，仍保留可访问名称
    const withIcon = renderRow({}, { iconUrl: 'https://icon.jx3box.com/icon/5001.png' });
    expect(withIcon).toContain('<img src="https://icon.jx3box.com/icon/5001.png"');
    expect(withIcon).toContain('alt="流云冠"');
  });

  it('第二行摘要剔除攻击类短词，只留能区分的战斗属性名', () => {
    const markup = renderRow({
      attributes: [
        { name: '体质', base: 579, bonus: 43, color: 'white' },
        { name: '外功攻击', base: 1204, bonus: 0, color: 'green' },
        { name: '无双等级', base: 322, bonus: 0, color: 'green' },
        { name: '破防等级', base: 188, bonus: 0, color: 'green' },
      ],
    });
    // 摘要行短词：攻击类被剔除，只留无双、破防
    expect(markup).toContain('>无双、破防<');
    expect(markup).not.toContain('>攻击、');
    expect(markup).not.toContain('、攻击<');
    // 白色基础属性仍不进摘要行
    expect(markup).not.toContain('体质');
  });

  it('第 3 列：只显示已镶嵌五行石图标（无文字、无空孔）', () => {
    const markup = renderRow();
    expect(markup).toContain('https://icon.jx3box.com/icon/7529.png');
    expect((markup.match(/icon\/7529\.png/g) ?? []).length).toBe(1);
    expect(markup).not.toContain('外功会心等级提高26');
    expect(markup).not.toContain('力道提高？');
    expect(markup).not.toContain('茗伊记录的五行石颗数');

    const noSockets = renderRow({ gemSockets: [] });
    expect(noSockets).not.toContain('7529.png');
  });

  it('第 4 列：五彩石 → 大附魔 → 小附魔 纵向堆叠，优先用附魔主表名称与图标', () => {
    seedEnchantPrimaryCacheForTest([
      [407, { ID: 407, Name: '彩·见切·锐刃·痛击(陆)', subtype: 3, icon: 2341, UIID: null, AttriName: null }],
      [901, { ID: 901, Name: '定尘血玉·伤·衣', subtype: 2, icon: null, UIID: null, AttriName: null }],
      [902, { ID: 902, Name: '远风·帽·无双', subtype: 1, icon: 28030, UIID: null, AttriName: null }],
    ]);
    const markup = renderRow({ temporaryEnchantItemId: 901, permanentEnchantItemId: 902 });
    const stoneIndex = markup.indexOf('彩·见切·锐刃·痛击(陆)');
    const bigIndex = markup.indexOf('定尘血玉·伤·衣');
    const smallIndex = markup.indexOf('远风·帽·无双');
    expect(stoneIndex).toBeGreaterThan(-1);
    expect(bigIndex).toBeGreaterThan(stoneIndex);
    expect(smallIndex).toBeGreaterThan(bigIndex);
    expect(markup).toContain('https://icon.jx3box.com/icon/2341.png');
    // 主表 icon 为 null 且名称图标未命中时该行只显示名称，不落 44 / 41 贴图
    expect(markup).not.toContain('https://icon.jx3box.com/icon/44.png');
    expect(markup).toContain('https://icon.jx3box.com/icon/28030.png');
  });

  it('第 4 列：附魔主表未命中时回退为属性短词，且不再显示 44 / 41 界面贴图', () => {
    const markup = renderRow({ temporaryEnchantItemId: 901, permanentEnchantItemId: 902 });
    expect(markup).toContain('会心 · 攻击 · 会心效果');
    expect(markup).toContain('全破防');
    expect(markup).toContain('攻击');
    expect(markup).not.toContain('https://icon.jx3box.com/icon/44.png');
    expect(markup).not.toContain('https://icon.jx3box.com/icon/41.png');
  });

  it('第 4 列：大小附魔图标按名称反查命中后使用物品图标，五彩石仍用本地图标', () => {
    seedEnchantPrimaryCacheForTest([
      [407, { ID: 407, Name: '彩·见切·锐刃·痛击(陆)', subtype: 3, icon: null, UIID: null, AttriName: null }],
      [901, { ID: 901, Name: '定尘血玉·伤·衣', subtype: 2, icon: null, UIID: null, AttriName: null }],
      [902, { ID: 902, Name: '远风·帽·无双', subtype: 1, icon: null, UIID: null, AttriName: null }],
    ]);
    seedEnchantIconCacheForTest([
      ['彩·见切·锐刃·痛击(陆)', 28132],
      ['定尘血玉·伤·衣', 23952],
      ['远风·帽·无双', 28125],
    ]);
    const markup = renderRow({ temporaryEnchantItemId: 901, permanentEnchantItemId: 902 });
    expect(markup).toContain('https://icon.jx3box.com/icon/23952.png');
    expect(markup).toContain('https://icon.jx3box.com/icon/28125.png');
    expect(markup).not.toContain('https://icon.jx3box.com/icon/44.png');
    expect(markup).not.toContain('https://icon.jx3box.com/icon/41.png');
    // 五彩石图标优先用本地 stoneIconFrame（2341），不用名称反查结果
    expect(markup).toContain('https://icon.jx3box.com/icon/2341.png');
    expect(markup).not.toContain('https://icon.jx3box.com/icon/28132.png');
  });

  it('整行可点击展开：role=button、aria 状态、展开态高亮与详情区', () => {
    const collapsed = renderRow();
    expect(collapsed).toContain('role="button"');
    expect(collapsed).toContain('aria-expanded="false"');
    expect(collapsed).toContain('aria-controls=');
    expect(collapsed).toContain('title="展开详情"');
    expect(collapsed).not.toContain('推荐心法：');
    expect(collapsed).not.toContain('装备分数 3,119');

    const expanded = renderRow({}, { expanded: true });
    expect(expanded).toContain('aria-expanded="true"');
    expect(expanded).toContain('title="收起详情"');
    expect(expanded).toContain('border-ds-success-soft bg-ds-success-soft/40');
    expect(expanded).toContain('id=');
    expect(expanded).toContain('装备分数 3,119（基础 2,398，精炼 +180，镶嵌 +541）');
    expect(expanded).toContain('体质 579');
    expect(expanded).toContain('(+43)');
    // 展开区保留游戏内原始属性名
    expect(expanded).toContain('外功攻击 1,204');
    expect(expanded).toContain('会心等级提高26');
    expect(expanded).toContain('力道提高？（空孔）');
    expect(expanded).not.toContain('茗伊记录的五行石颗数');
    expect(expanded).toContain('会心 · 攻击 · 会心效果');
    expect(expanded).toContain('小附魔：');
    expect(expanded).toContain('大附魔：');
  });

  it('展开区的属性并排在同一行内流式排列，宽度不足时整项换行', () => {
    const expanded = renderRow({}, { expanded: true });
    // 容器横向流式排列（不是每属性一行）
    expect(expanded).toContain('flex flex-wrap items-baseline gap-x-3');
    // 每个属性项内部不拆分
    expect(expanded).toContain('whitespace-nowrap');
    // 两个属性都渲染出来，且不再用 flex-col 竖排
    expect(expanded).toContain('体质 579');
    expect(expanded).toContain('外功攻击 1,204');
    expect(expanded).not.toContain('flex flex-col gap-y-0.5"><span class="shrink-0 font-medium text-muted">属性');
  });
});

describe('RoleEquipmentRow 展开态详情', () => {
  it('展示套装名 / 件数 / 已穿戴部件 / 档位效果 / 推荐心法 / 外观 / 耐久 / 等级 / 获取途径', () => {
    const markup = renderRow({}, { expanded: true, wornNames: new Set(['流云冠']) });
    expect(markup).toContain('套装：北天药宗·套装');
    expect(markup).toContain('（4/5）');
    expect(markup).toContain('套装件');
    expect(markup).toContain('流云冠');
    expect(markup).toContain('流云衣');
    expect(markup).toContain('text-ds-success-strong'); // 已穿戴部件 & 已达档位效果
    expect(markup).toContain('档位效果');
    expect(markup).toContain('<span class="font-mono font-semibold">[2]</span> 全会心等级提高381');
    expect(markup).toContain('<span class="font-mono font-semibold">[4]</span> 全破防等级提高500');
    expect(markup).toContain(
      '<p class="text-ds-fg-mute"><span class="font-mono font-semibold">[5]</span> 未激活档位</p>',
    );
    expect(markup).toContain('<span class="font-mono font-semibold">[4]</span> 全破防等级提高500');
    expect(markup).toMatch(/text-ds-success-strong"><span class="font-mono font-semibold">\[4\]<\/span> 全破防等级提高500/);
    expect(markup).toContain('推荐心法：');
    expect(markup).toContain('凌海诀');
    expect(markup).toContain('外观名称：');
    expect(markup).toContain('外观·流云');
    expect(markup).toContain('耐久度：');
    expect(markup).toContain('2,777/2,777');
    expect(markup).toContain('需要等级：');
    expect(markup).toContain('>50<');
    expect(markup).toContain('获取途径：');
    expect(markup).toContain('秘境掉落');
    expect(markup).toContain('装备物资(侠行·兑换牌)');
  });

  it('展示特效效果、使用间隔、含「无法生效」句子的警示色以及完整大 / 小附魔效果', () => {
    const markup = renderRow({}, { expanded: true });
    expect(markup).toContain('特效效果：');
    expect(markup).toContain('使用：大幅提升自身全破防等级，持续15秒。');
    expect(markup).toMatch(/text-ds-warning-strong">名剑大会中无法生效。</);
    expect(markup).toContain('使用间隔：');
    expect(markup).toContain('使用间隔3分钟');
    expect(markup).toContain('小附魔效果：');
    expect(markup).toContain('外功攻击提高39');
    expect(markup).toContain('大附魔效果：');
    expect(markup).toContain('命中目标有20%几率使自身全破防等级提高90点，持续15秒。');
    expect(markup).not.toContain('…');
  });

  it('无套装时空字段只在基础信息上占位，没有内容的特效与附魔行不渲染', () => {
    const markup = renderRow(
      {
        setName: null,
        setCount: null,
        setActive: null,
        setPieces: [],
        setEffects: [],
        recommendKungfu: null,
        appearanceName: null,
        durability: 0,
        requireLevel: null,
        sourceEntries: [],
        specialText: null,
        bigEnchantText: null,
        temporaryEnchantText: null,
        permanentEnchantText: null,
        hasUseEffect: false,
        useEffectText: null,
        useIntervalText: null,
      },
      { expanded: true },
    );
    expect(markup).toContain('套装：');
    expect(markup).toContain('推荐心法：');
    expect(markup).toContain('外观名称：');
    expect(markup).toContain('耐久度：');
    expect(markup).toContain('需要等级：');
    expect(markup).toContain('获取途径：');
    expect(markup).not.toContain('特效效果：');
    expect(markup).not.toContain('使用间隔：');
    expect(markup).not.toContain('小附魔效果：');
    expect(markup).not.toContain('大附魔效果：');
    expect(markup).not.toContain('特殊说明：');
    // 只保留基础字段的 6 处「无」占位（套装 / 推荐心法 / 外观 / 耐久 / 需要等级 / 获取途径）
    expect(markup.match(/text-ds-fg-mute">无</g)?.length ?? 0).toBe(6);
  });

  it('旧数据回退：非「使用：」的 specialText 作为大附魔效果；推荐心法 / 说明完整展示', () => {
    const markup = renderRow(
      {
        bigEnchantText: undefined,
        hasUseEffect: undefined,
        useEffectText: undefined,
        useIntervalText: undefined,
        specialText: '命中后自身全破防等级提高90点。该效果在名剑大会中无法生效。',
        setName: null,
        recommendKungfu: '太虚剑意',
        appearanceName: '青莲',
      },
      { expanded: true },
    );
    expect(markup).not.toContain('>特效</span>');
    expect(markup).toContain('大附魔：');
    expect(markup).toContain('>全破防<');
    expect(markup).toContain('大附魔效果：');
    expect(markup).toContain('命中后自身全破防等级提高90点。');
    expect(markup).toContain('该效果在名剑大会中无法生效。');
    expect(markup).toContain('text-ds-warning-strong');
    expect(markup).toContain('太虚剑意');
    expect(markup).toContain('青莲');
    expect(markup).not.toContain('特效效果：');
    expect(markup).toContain('text-ds-fg-mute">无<');
  });

  it('低品质 / 无品质装备走 ds-quality-1 与对应边框', () => {
    const markup = renderRow({ star: 0, qualityLevel: null });
    expect(markup).toContain('text-ds-quality-1');
    expect(markup).toContain('border-ds-quality-1');
  });
});
