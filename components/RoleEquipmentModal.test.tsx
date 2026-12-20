import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import type { EquipmentSuit } from '../services/equipmentLibrary';
import { ItemDetailCard, RoleEquipmentModal, SlotCell, SuitPanel } from './RoleEquipmentModal';

vi.mock('../services/equipmentLibrary', () => ({
  getRoleEquipment: vi.fn(),
  getRoleEquipmentIconUrls: vi.fn().mockResolvedValue({})
}));

const SUIT: EquipmentSuit = {
  suitIndex: 2,
  authoritativeScore: 20914,
  computedScore: 20914,
  items: [
    {
      slotIndex: 0,
      slotName: '武器',
      itemId: 610494461,
      name: '冥关孤渡·匿机弩',
      jx3Id: 47529,
      itemType: 'weapon',
      star: 4,
      qualityLevel: 1110,
      strength: 6,
      baseScore: 2398,
      refineBonus: 180,
      gemBonus: 541,
      totalScore: 3119,
      attributes: [{ name: '体质', base: 694, bonus: 52, color: 'white' }],
      gems: [{ name: '毒性内功攻击', base: 26, bonus: 0, color: 'green' }],
      gemSockets: [
        { iconFrame: 7529, text: '毒性内功攻击提高26', isEmpty: false },
        { iconFrame: 7529, text: '力道提高？', isEmpty: true }
      ],
      stoneIconFrame: 2341,
      notStrengthened: false,
      durability: 2777,
      feaEnchant: 14739,
      feaEnchantLines: ['外功会心等级提高52', '外功攻击提高104', '外功会心效果等级提高208'],
      temporaryEnchantText: null,
      temporaryEnchantItemId: 0,
      permanentEnchantText: null,
      permanentEnchantItemId: 0,
      diamondCount: 3,
      sourceEntries: [],
      maxStrength: 8,
      requireLevel: 50,
      specialText: null,
      setName: null,
      setCount: null,
      setActive: null,
      setPieces: [],
      setEffects: [],
      recommendKungfu: '唐门(天罗诡道)',
      appearanceName: '炼狱夺魂'
    }
  ],
  attributes: [{ name: '体质', base: 694, bonus: 52, color: 'white' }]
};

const renderSuit = (suit: EquipmentSuit): string =>
  renderToStaticMarkup(<SuitPanel suit={suit} />);

describe('SuitPanel 套装展示', () => {
  it('不再展示套装装分与逐件合计统计行', () => {
    const markup = renderSuit(SUIT);

    expect(markup).not.toContain('套装装分');
    expect(markup).not.toContain('逐件合计');
  });

  it('件数与穿戴状态行已按需求移除', () => {
    const markup = renderSuit(SUIT);

    expect(markup).not.toContain('件');
    expect(markup).not.toContain('当前穿戴');
    expect(markup).not.toContain('未穿戴');
  });

  it('左侧装备栏按配装器顺序展示装备名、部位与精炼/上限', () => {
    const markup = renderSuit(SUIT);

    expect(markup).toContain('冥关孤渡·匿机弩');
    expect(markup).toContain('武器');
    expect(markup).toContain('6/8'); // 武器精炼上限 8，来自 desc「装备栏精炼 5 / 8」
    expect(markup).toContain('#ae3ec9'); // 品质色（紫，来自本地 star=4）
    expect(markup).toContain('属性合计');
    // 槽位顺序：帽子在武器之前（配装器顺序，非 boxindex 顺序）
    expect(markup.indexOf('帽子')).toBeLessThan(markup.indexOf('武器'));
    // 上衣也在武器之前（boxindex 顺序里上衣在武器之后）
    expect(markup.indexOf('上衣')).toBeLessThan(markup.indexOf('武器'));
  });

  it('默认选中第一个装备并直接展示详情', () => {
    const markup = renderSuit(SUIT);

    // 第一个有装备的槽位（武器）默认选中，详情区不再显示占位提示
    expect(markup).toContain('冥关孤渡·匿机弩');
    expect(markup).toContain('装备栏精炼');
    expect(markup).not.toContain('点击左侧装备查看属性明细');
    expect(markup).not.toContain('熔嵌孔');
  });

  it('非藏剑不展示空的轻剑槽，其余空槽位占位', () => {
    const markup = renderSuit(SUIT);

    // 轻剑槽不占位，12 个槽位中其余 11 个为空槽
    expect(markup).not.toContain('轻剑');
    expect(markup.match(/空<\/p>/g)?.length).toBe(11);
  });

  it('藏剑角色展示轻剑槽位', () => {
    const markup = renderToStaticMarkup(
      <SuitPanel suit={SUIT} forceId={8} />
    );

    expect(markup).toContain('轻剑');
  });

  it('两值不一致时不再展示差额提示（已按需求移除）', () => {
    const markup = renderSuit({ ...SUIT, authoritativeScore: 733990, computedScore: 731195 });

    expect(markup).not.toContain('相差');
    expect(markup).not.toContain('以套装装分为准');
  });

  it('套装没有装备记录时给出空状态说明', () => {
    const markup = renderSuit({ ...SUIT, computedScore: 0, items: [], attributes: [] });

    expect(markup).toContain('该套装在装备库中没有装备记录');
  });
});

describe('SlotCell 装备槽位', () => {
  it('有装备时展示名称、部位与精炼，选中名用红色高亮', () => {
    const markup = renderToStaticMarkup(
      <SlotCell
        slotLabel="武器"
        item={SUIT.items[0]}
        selected
        onSelect={() => undefined}
      />
    );

    expect(markup).toContain('冥关孤渡·匿机弩');
    expect(markup).toContain('武器');
    expect(markup).toContain('6/8'); // 武器精炼上限 8，来自 desc「装备栏精炼 5 / 8」
    expect(markup).toContain(`color:${'#c92a2a'}`); // 选中名红色
    expect(markup).toContain('aria-pressed="true"');
  });

  it('未选中时装备名按品质色显示', () => {
    const markup = renderToStaticMarkup(
      <SlotCell slotLabel="武器" item={SUIT.items[0]} selected={false} onSelect={() => undefined} />
    );

    expect(markup).toContain('color:#ae3ec9'); // star=4 紫色
  });

  it('空槽位不可点击，只展示部位占位', () => {
    const markup = renderToStaticMarkup(
      <SlotCell slotLabel="帽子" selected={false} onSelect={() => undefined} />
    );

    expect(markup).toContain('帽子');
    expect(markup).toContain('空');
    expect(markup).not.toContain('aria-pressed');
  });
});

describe('ItemDetailCard 物品浮层', () => {
  it('展示属性、熔嵌孔与装分构成', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard item={SUIT.items[0]} slotLabel="武器" />
    );

    expect(markup).toContain('冥关孤渡·匿机弩');
    expect(markup).toContain('体质');
    expect(markup).toContain('694');
    expect(markup).toContain('(+52)'); // 加成贴近游戏内 (+52) 写法
    expect(markup).not.toContain('基础属性'); // 游戏内浮层无分区标题
    expect(markup).not.toContain('>镶嵌孔<');
    expect(markup).toContain('毒性内功攻击');
    expect(markup).toContain('装备分数');
    expect(markup).toContain('2,398');
    expect(markup).toContain('+180');
    expect(markup).toContain('+541');
    expect(markup).toContain('品质等级');
    expect(markup).toContain('装备栏精炼 6/8');
    expect(markup).toContain('需要等级 50');
    expect(markup).toContain('耐久度 2,777/2,777');
    expect(markup).toContain('推荐心法：唐门(天罗诡道)');
    expect(markup).toContain('外观名称：炼狱夺魂');
  });

  it('属性并排一行流式排列，加成用成功绿区分', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard item={SUIT.items[0]} slotLabel="武器" />
    );

    // 属性白色单列、镶嵌孔/五彩石为绿色、加成用成功绿，贴近游戏内浮层配色
    expect(markup).toContain('text-ds-fg');
    expect(markup).toContain('text-ds-success-strong');
    expect(markup).not.toContain('基础属性');
    // 属性区并排：容器 flex-wrap，单项 whitespace-nowrap，宽度不足时整项换行
    expect(markup).toContain('flex flex-wrap items-baseline');
    expect(markup).toContain('whitespace-nowrap text-ds-xs');
    expect(markup).not.toContain('grid-cols-1');
  });

  it('展示红字说明与套装效果档位', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard
        item={{
          ...SUIT.items[0],
          specialText: '名剑大会中无法生效。',
          setName: '元元·掠隐',
          setCount: '4/5',
          setPieces: ['苍黎·敛星护腕 / 元元·掠隐护腕'],
          setEffects: [
            { tier: 2, text: '全会心等级提高381，全会心效果等级提高140' },
            { tier: 4, text: '“暗藏杀机”伤害提高10%' },
          ],
        }}
        slotLabel="武器"
      />
    );

    expect(markup).toContain('名剑大会中无法生效。');
    expect(markup).toContain('元元·掠隐');
    expect(markup).toContain('4/5');
    expect(markup).toContain('苍黎·敛星护腕 / 元元·掠隐护腕');
    expect(markup).toContain('[2]');
    expect(markup).toContain('全会心等级提高381');
    expect(markup).toContain('[4]');
    expect(markup).toContain('“暗藏杀机”伤害提高10%');
  });

  it('五彩石效果直接用本地 desc 行展示（无标题、无等级文字）', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard item={SUIT.items[0]} slotLabel="武器" />
    );

    // 游戏内五彩石只有图标 + 绿色效果行，无分区标题与「N 级」文字
    expect(markup).not.toContain('>五彩石<');
    expect(markup).not.toContain('6 级');
    expect(markup).toContain('https://icon.jx3box.com/icon/2341.png');
    // feaEnchantLines（desc 实测行）
    expect(markup).toContain('外功会心等级提高52');
    expect(markup).toContain('外功攻击提高104');
  });

  it('无五彩石（feaEnchantLines 为空且无图标）时不渲染五彩石效果行', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard
        item={{ ...SUIT.items[0], feaEnchant: 0, feaEnchantLines: [], stoneIconFrame: 0 }}
        slotLabel="武器"
      />
    );

    expect(markup).not.toContain('五彩石');
  });

  it('无装备图标时装备名降级为占位方块，但镶嵌孔图标仍按 frame 渲染', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard item={{ ...SUIT.items[0], gemSockets: [], stoneIconFrame: 0 }} slotLabel="武器" />
    );

    expect(markup).not.toContain('<img');
  });

  it('有图标时渲染图片地址', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard
        item={SUIT.items[0]}
        slotLabel="武器"
        iconUrl="https://icon.jx3box.com/icon/10387.png"
      />
    );

    expect(markup).toContain('https://icon.jx3box.com/icon/10387.png');
  });

  it('展示大附魔与临时附魔效果（绿色，贴近游戏内附魔行）', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard
        item={{
          ...SUIT.items[0],
          permanentEnchantText: '内功攻击提高849',
          temporaryEnchantText: '外功攻击提高39',
        }}
        slotLabel="武器"
      />
    );

    expect(markup).toContain('内功攻击提高849');
    expect(markup).toContain('外功攻击提高39');
    expect(markup).toContain('text-ds-success-strong');
  });

  it('展示获取途径列表', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard
        item={{
          ...SUIT.items[0],
          sourceEntries: ['商店', '装备物资(侠行·兑换牌)', '秘境掉落'],
        }}
        slotLabel="武器"
      />
    );

    expect(markup).toContain('获取途径');
    expect(markup).toContain('装备物资(侠行·兑换牌)');
    expect(markup).toContain('秘境掉落');
  });

  it('五彩石效果优先用本地 desc 行展示', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard item={SUIT.items[0]} slotLabel="武器" />
    );

    // feaEnchantLines（desc 实测行）优先展示，图标用 desc 解析的 frame
    expect(markup).toContain('外功会心等级提高52');
    expect(markup).toContain('外功攻击提高104');
    expect(markup).toContain('https://icon.jx3box.com/icon/2341.png');
  });

  it('基础属性按游戏内颜色分色（战斗属性绿、基础属性白）', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard
        item={{
          ...SUIT.items[0],
          attributes: [
            { name: '体质', base: 694, bonus: 52, color: 'white' },
            { name: '外功攻击', base: 990, bonus: 54, color: 'green' },
          ],
        }}
        slotLabel="武器"
      />
    );

    expect(markup).toContain('体质');
    // 装备详情保留游戏内原始属性名，不去「外功」前缀
    expect(markup).toContain('外功攻击+<span class="font-mono tabular-nums font-medium">990</span>');
  });

  it('不显示五行石颗数文字，套装激活状态用 (N/M) 呈现', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard
        item={{
          ...SUIT.items[0],
          diamondCount: 3,
          setName: '元元·穿暮',
          setCount: '2/5',
          setActive: 2,
        }}
        slotLabel="武器"
      />
    );

    // 镶嵌孔图标已足够传达信息，不再显示「五行石 N 颗」文字
    expect(markup).not.toContain('五行石');
    expect(markup).not.toContain('颗');
    expect(markup).not.toContain('已激活 2 件'); // 徽标已删，游戏样式是标题里的 (2/5)
    expect(markup).toContain('能激活套装属性的内功：元元·穿暮');
    expect(markup).toContain('(2/5)');
  });

  it('套装部件已穿戴的显示绿色，未穿戴保持灰色', () => {
    const pieceItem = {
      ...SUIT.items[0],
      setName: '元元·穿暮',
      setCount: '2/5',
      setActive: 2,
      setPieces: ['元元·穿暮衣', '苍黎·化影衣/元元·穿暮帽'],
    };
    const worn = new Set(['元元·穿暮衣']);

    // 已穿戴部件（含「甲名/乙名」双候选命中）绿色加粗
    const markupWorn = renderToStaticMarkup(
      <ItemDetailCard item={pieceItem} slotLabel="帽子" wornNames={worn} />
    );
    expect(markupWorn).toContain('font-medium text-ds-success-strong');

    // 不传已穿戴集合时全部保持灰色
    const markupNone = renderToStaticMarkup(
      <ItemDetailCard item={pieceItem} slotLabel="帽子" />
    );
    expect(markupNone).toContain('text-muted');
    expect(markupNone).not.toContain('font-medium text-ds-success-strong');
  });

  it('镶嵌孔按孔位展示图标与文本，空孔灰色、已镶嵌绿色', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard item={SUIT.items[0]} slotLabel="武器" />
    );

    // 每颗孔一个图标（frame 7529 = 游戏内五行石孔）
    expect(markup).toContain('https://icon.jx3box.com/icon/7529.png');
    expect(markup).toContain('毒性内功攻击提高26'); // 已镶嵌孔文本
    expect(markup).toContain('力道提高？'); // 空孔文本
    // 空孔用灰色、已镶嵌用成功绿
    expect(markup).toContain('text-ds-fg-mute');
    expect(markup).toContain('text-ds-success-strong');
  });

  it('五彩石图标用 desc 解析的 frame（2341）', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard item={SUIT.items[0]} slotLabel="武器" />
    );

    expect(markup).toContain('https://icon.jx3box.com/icon/2341.png');
  });

  it('大附魔带游戏内图标，未强化时显示灰色未强化标记', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard
        item={{
          ...SUIT.items[0],
          permanentEnchantText: '内功攻击提高849',
          notStrengthened: true,
        }}
        slotLabel="武器"
      />
    );

    // 大附魔图标 frame=44、未强化图标 frame=42（游戏内 FEPanel.UITex）
    expect(markup).toContain('https://icon.jx3box.com/icon/44.png');
    expect(markup).toContain('https://icon.jx3box.com/icon/42.png');
    expect(markup).toContain('未强化');
  });

  it('小附魔带游戏内图标（frame=41）', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard
        item={{ ...SUIT.items[0], temporaryEnchantText: '外功攻击提高39' }}
        slotLabel="武器"
      />
    );

    expect(markup).toContain('https://icon.jx3box.com/icon/41.png');
    expect(markup).toContain('外功攻击提高39');
  });

  it('套装档位效果按激活件数分色：达到档位绿色、未达到灰色', () => {
    const markup = renderToStaticMarkup(
      <ItemDetailCard
        item={{
          ...SUIT.items[0],
          setName: '元元·掠隐',
          setCount: '2/5',
          setActive: 2,
          setEffects: [
            { tier: 2, text: '全会心等级提高381' },
            { tier: 4, text: '“暗藏杀机”伤害提高10%' },
          ],
        }}
        slotLabel="武器"
      />
    );

    // [2] 已激活（整行绿色），[4] 未激活（整行灰色）
    expect(markup).toContain('text-ds-success-strong"><span class="font-mono font-semibold text-main">[2]</span> 全会心等级提高381');
    expect(markup).toContain('text-ds-fg-mute"><span class="font-mono font-semibold text-main">[4]</span> “暗藏杀机”伤害提高10%');
  });

  it('不再展示逐件合计与套装装分的差额提示', () => {
    const markup = renderSuit({ ...SUIT, computedScore: 20614 });

    expect(markup).not.toContain('20,614');
    expect(markup).not.toContain('相差');
  });
});

describe('RoleEquipmentModal 未打开', () => {
  it('isOpen 为 false 时不渲染任何内容', () => {
    const markup = renderToStaticMarkup(
      <RoleEquipmentModal
        isOpen={false}
        onClose={() => undefined}
        gameDirectory="D:\\JX3\\bin\\zhcn_hd"
        roleName="小如旧"
        serverName="电信区 梦江南"
      />
    );

    expect(markup).toBe('');
  });
});
