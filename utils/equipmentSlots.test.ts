import { describe, expect, it } from 'vitest';
import {
  CHANGJIAN_FORCE_ID,
  SLOT_ORDER,
  formatEquipmentNumber,
  frameIconUrl,
  getBigEnchantRawText,
  getSlotCountForForce,
  getSlotLabel,
  getSpecialNoteRawText,
  getUseEffectRawText,
  getUseIntervalRawText,
  hasActiveUseEffect,
  isActiveUseEffectText,
  isEquipmentSlot,
  isMountUseHintText,
  isHiddenInSummaryWord,
  simplifyAttributeName,
  simplifyBigEnchantText,
  simplifyEnchantLine,
  simplifyFeaEnchantLines,
  simplifySmallEnchantText,
  splitEffectSentences,
} from './equipmentSlots';
import {
  qualityBorderColor,
  qualityColor,
  qualityHexColor,
  resolveQualityTier,
} from './equipmentQuality';

describe('equipmentSlots 基础常量', () => {
  it('SLOT_ORDER 为游戏内装备栏顺序，仅这些部位算已装备部位', () => {
    expect(SLOT_ORDER.map((slot) => slot.index)).toEqual([
      4, 3, 8, 12, 10, 11, 5, 9, 6, 7, 2, 0, 1,
    ]);
    expect(getSlotLabel(4)).toBe('帽子');
    expect(getSlotLabel(1)).toBe('轻剑');
    expect(getSlotLabel(99)).toBe('物品');
    expect(isEquipmentSlot(0)).toBe(true);
    expect(isEquipmentSlot(1)).toBe(true);
    expect(isEquipmentSlot(99)).toBe(false);
  });

  it('藏剑 13 个部位，其余心法 12 个', () => {
    expect(getSlotCountForForce(CHANGJIAN_FORCE_ID)).toBe(13);
    expect(getSlotCountForForce(8)).toBe(13);
    expect(getSlotCountForForce(2)).toBe(12);
    expect(getSlotCountForForce(undefined)).toBe(12);
    expect(getSlotCountForForce(null)).toBe(12);
  });

  it('frameIconUrl 与数字格式化', () => {
    expect(frameIconUrl(7529)).toBe('https://icon.jx3box.com/icon/7529.png');
    expect(formatEquipmentNumber(3119)).toBe('3,119');
    expect(formatEquipmentNumber(Number.NaN)).toBe('0');
  });
});

describe('equipmentQuality 品质色', () => {
  it('优先 star，缺失或越界时按 qualityLevel 回退', () => {
    expect(resolveQualityTier(4, 1500)).toBe(4);
    expect(resolveQualityTier(1, 9999)).toBe(1);
    expect(resolveQualityTier(0, 1500)).toBe(5);
    expect(resolveQualityTier(undefined, 1500)).toBe(5);
    expect(resolveQualityTier(null, 1200)).toBe(4);
    expect(resolveQualityTier(undefined, 1110)).toBe(3);
    expect(resolveQualityTier(undefined, 600)).toBe(3);
    expect(resolveQualityTier(undefined, 500)).toBe(2);
    expect(resolveQualityTier(undefined, null)).toBe(1);
    expect(resolveQualityTier(undefined, 0)).toBe(1);
  });

  it('返回完整可被 Tailwind 扫描的 ds-quality 类名', () => {
    expect(qualityColor(1, null)).toBe('text-ds-quality-1');
    expect(qualityColor(2, null)).toBe('text-ds-quality-2');
    expect(qualityColor(3, null)).toBe('text-ds-quality-3');
    expect(qualityColor(4, null)).toBe('text-ds-quality-4');
    expect(qualityColor(5, null)).toBe('text-ds-quality-5');
    expect(qualityBorderColor(undefined, 1500)).toBe('border-ds-quality-5');
    expect(qualityBorderColor(undefined, 1110)).toBe('border-ds-quality-3');
    // 旧装备弹窗仍使用十六进制值，保持既有测试断言兼容
    expect(qualityHexColor(4, null)).toBe('#ae3ec9');
  });
});

describe('属性名简化（去掉外功 / 内功前缀）', () => {
  it('去掉「外功」「内功」前缀，只留通用属性名', () => {
    expect(simplifyAttributeName('外功攻击')).toBe('攻击');
    expect(simplifyAttributeName('内功攻击')).toBe('攻击');
    expect(simplifyAttributeName('外功破防等级')).toBe('破防等级');
    expect(simplifyAttributeName('内功会心')).toBe('会心');
    expect(simplifyAttributeName('外功会心效果')).toBe('会心效果');
  });

  it('防御系保留前缀，避免出现两个同名「防御等级」', () => {
    expect(simplifyAttributeName('外功防御等级')).toBe('外功防御等级');
    expect(simplifyAttributeName('内功防御等级')).toBe('内功防御等级');
    // 只有「防御」开头才保留；其它以「防御」结尾的属性照常去前缀
    expect(simplifyAttributeName('外功破防')).toBe('破防');
  });

  it('本身没有前缀的属性原样返回，空值返回空串', () => {
    expect(simplifyAttributeName('无双等级')).toBe('无双等级');
    expect(simplifyAttributeName('体质')).toBe('体质');
    expect(simplifyAttributeName('')).toBe('');
    expect(simplifyAttributeName('   ')).toBe('');
  });

  it('攻击类短词在装备行摘要里隐藏（详情区不受影响）', () => {
    expect(isHiddenInSummaryWord('攻击')).toBe(true);
    expect(isHiddenInSummaryWord('阴性内功攻击')).toBe(true);
    expect(isHiddenInSummaryWord('破防')).toBe(false);
    expect(isHiddenInSummaryWord('会心效果')).toBe(false);
    expect(isHiddenInSummaryWord('外功防御')).toBe(false);
  });
});

describe('附魔 / 五彩石文本简化', () => {
  it('简化小附魔：去掉「提高 N」「(+N)」「等级」与外功 / 内功前缀', () => {
    expect(simplifyEnchantLine('外功攻击提高39')).toBe('攻击');
    expect(simplifyEnchantLine('外功攻击提高39（+6）')).toBe('攻击');
    expect(simplifyEnchantLine('无双等级提高12')).toBe('无双');
    expect(simplifyEnchantLine('全破防等级提高72点')).toBe('全破防');
    expect(simplifyEnchantLine('外功攻击+39')).toBe('攻击');
    expect(simplifyEnchantLine('全会心等级提高8%')).toBe('全会心');
  });

  it('简化后为空时保留原文', () => {
    expect(simplifyEnchantLine('提高39')).toBe('提高39');
    expect(simplifyEnchantLine('   ')).toBe('');
  });

  it('小附魔多行用中点连接，空文本为 null', () => {
    expect(simplifySmallEnchantText('外功攻击提高39\n无双等级提高12')).toBe('攻击 · 无双');
    expect(simplifySmallEnchantText('')).toBeNull();
    expect(simplifySmallEnchantText(null)).toBeNull();
  });

  it('大附魔提取「等级提高」前的属性名，不换算、不百分比', () => {
    const raw =
      '释放伤害招式命中目标有20%几率使自身全破防等级提高90点，持续15秒。名剑大会中无法生效。';
    expect(simplifyBigEnchantText(raw)).toBe('全破防');
    expect(
      simplifyBigEnchantText('使自身的全破防等级提高90点，外功会心等级提高80点。'),
    ).toBe('全破防 · 会心');
    expect(simplifyBigEnchantText('外功攻击提高104\n外功会心效果等级提高208')).toBe(
      '攻击 · 会心效果',
    );
  });

  it('条件从句只保留结论，不会出现「则破防」这种半句', () => {
    expect(simplifyBigEnchantText('命中后若目标处于破防状态则破防等级提高90点')).toBe('破防');
    expect(simplifyBigEnchantText('外功破防等级提高90点')).toBe('破防');
  });

  it('大附魔提取不到属性名时保留完整原文', () => {
    const raw = '命中后使目标昏迷3秒，该效果无法叠加。';
    expect(simplifyBigEnchantText(raw)).toBe(raw);
    expect(simplifyBigEnchantText('使自身内力恢复10%\n外功攻击提高39')).toBe(
      '使自身内力恢复10% · 攻击',
    );
    expect(simplifyBigEnchantText('')).toBeNull();
  });

  it('五彩石短词按行简化并保留属性名（不做可选映射）', () => {
    expect(
      simplifyFeaEnchantLines(['外功会心等级提高52', '外功攻击提高104', '外功会心效果等级提高208']),
    ).toEqual(['会心', '攻击', '会心效果']);
    expect(simplifyFeaEnchantLines([])).toEqual([]);
    expect(simplifyFeaEnchantLines(null)).toEqual([]);
  });
});

describe('大 / 小附魔与特效归属', () => {
  it('主动特效判定：新字段优先，旧数据回退 specialText', () => {
    expect(isActiveUseEffectText('使用：大幅提升自身全破防等级，持续15秒。')).toBe(true);
    expect(isMountUseHintText('使用：右键点击装备该马具')).toBe(true);
    expect(isActiveUseEffectText('使用：右键点击装备该马具')).toBe(false);

    expect(hasActiveUseEffect({ hasUseEffect: true })).toBe(true);
    expect(hasActiveUseEffect({ hasUseEffect: false, specialText: '使用：foo' })).toBe(false);
    expect(hasActiveUseEffect({ specialText: '使用：foo' })).toBe(true);
    expect(hasActiveUseEffect({ specialText: '命中后全破防等级提高90点' })).toBe(false);
    expect(hasActiveUseEffect({ specialText: null })).toBe(false);
  });

  it('bigEnchantText 优先，旧数据回退非「使用：」的 specialText', () => {
    expect(
      getBigEnchantRawText({
        bigEnchantText: '新字段原文',
        specialText: '旧字段说明',
      }),
    ).toBe('新字段原文');
    expect(
      getBigEnchantRawText({ bigEnchantText: null, specialText: '命中后全破防等级提高90点' }),
    ).toBe('命中后全破防等级提高90点');
    expect(getBigEnchantRawText({ specialText: '使用：大幅提升自身全破防等级。' })).toBeNull();
    expect(getBigEnchantRawText({ specialText: '使用：右键点击装备该马具' })).toBeNull();
    expect(getBigEnchantRawText({ specialText: '使用间隔3分钟' })).toBeNull();
    expect(getBigEnchantRawText({ specialText: null, bigEnchantText: '   ' })).toBeNull();
  });

  it('特效原文与使用间隔：新字段优先，旧数据回退', () => {
    expect(
      getUseEffectRawText({
        useEffectText: '使用：新特效',
        hasUseEffect: true,
        specialText: '使用：旧特效',
      }),
    ).toBe('使用：新特效');
    expect(getUseEffectRawText({ hasUseEffect: undefined, specialText: '使用：旧特效' })).toBe(
      '使用：旧特效',
    );
    expect(getUseEffectRawText({ hasUseEffect: false, specialText: '使用：旧特效' })).toBeNull();
    expect(
      getUseIntervalRawText({ useIntervalText: '使用间隔3分钟', specialText: null }),
    ).toBe('使用间隔3分钟');
    expect(
      getUseIntervalRawText({ specialText: '使用：foo\n使用间隔5分钟' }),
    ).toBe('使用间隔5分钟');
    expect(getUseIntervalRawText({})).toBeNull();
  });

  it('非特效 / 非大附魔的其它说明作为特殊说明', () => {
    expect(
      getSpecialNoteRawText({
        bigEnchantText: '命中后全破防等级提高90点',
        specialText: '命中后全破防等级提高90点',
      }),
    ).toBeNull();
    expect(getSpecialNoteRawText({ specialText: '使用：foo' })).toBeNull();
    // 旧数据没有 bigEnchantText 时，不以「使用：」开头的 specialText 整体回退为大附魔原文
    expect(getSpecialNoteRawText({ specialText: '仅可在名剑大会中使用。' })).toBeNull();
    // 有独立大附魔字段时，specialText 中不属于大附魔原文的内容作为特殊说明
    expect(
      getSpecialNoteRawText({
        bigEnchantText: '命中后全破防等级提高90点',
        specialText: '仅可在名剑大会中使用。',
      }),
    ).toBe('仅可在名剑大会中使用。');
  });

  it('特效原文按句拆分，仅含「无法生效」的句子标为警示', () => {
    const sentences = splitEffectSentences(
      '使用：大幅提升自身全破防等级，持续15秒。名剑大会中无法生效。',
    );
    expect(sentences).toEqual([
      { text: '使用：大幅提升自身全破防等级，持续15秒。', warning: false },
      { text: '名剑大会中无法生效。', warning: true },
    ]);
    expect(splitEffectSentences('')).toEqual([]);
  });
});
