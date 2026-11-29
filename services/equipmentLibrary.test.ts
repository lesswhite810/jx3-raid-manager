import { beforeEach, describe, expect, it, vi } from 'vitest';

const { invokeMock, getEquipIconIdsMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  getEquipIconIdsMock: vi.fn()
}));

vi.mock('./invoke', () => ({
  invokeCommand: invokeMock
}));

vi.mock('./jx3BoxApi', () => ({
  getEquipIconIds: getEquipIconIdsMock
}));

import { getRoleEquipment, getRoleEquipmentIconUrls } from './equipmentLibrary';
import type { RoleEquipmentDetail } from './equipmentLibrary';

describe('equipmentLibrary 服务层', () => {
  beforeEach(() => {
    invokeMock.mockReset();
    getEquipIconIdsMock.mockReset();
  });

  it('读取角色装备时透传角色名与区服', async () => {
    const detail = {
      ownerKey: '432345564255721146',
      roleName: '小如旧',
      serverName: '梦江南',
      forceId: 7,
      forceName: '唐门',
      level: 50,
      scores: [0, 20914, 0, 0],
      wornSuit: 2,
      suits: []
    };
    invokeMock.mockResolvedValue(detail);

    await expect(getRoleEquipment('D:\\JX3\\bin\\zhcn_hd', '小如旧', '电信区 梦江南')).resolves.toEqual({
      success: true,
      data: detail
    });
    expect(invokeMock).toHaveBeenCalledWith('get_role_equipment', {
      gameDirectory: 'D:\\JX3\\bin\\zhcn_hd',
      roleName: '小如旧',
      serverName: '电信区 梦江南'
    });
  });

  it('读取角色装备失败时返回中文错误前缀（含非 Error 抛出）', async () => {
    invokeMock.mockRejectedValue('装备库文件不存在');

    const result = await getRoleEquipment('D:\\JX3\\bin\\zhcn_hd', '小如旧', '电信区 梦江南');

    expect(result.success).toBe(false);
    expect(result.error).toBe('读取角色装备失败: 装备库文件不存在');
  });

  it('后端返回空时 data 为空', async () => {
    invokeMock.mockResolvedValue(null);

    const result = await getRoleEquipment('D:\\JX3\\bin\\zhcn_hd', '小如旧', '电信区 梦江南');

    expect(result.success).toBe(true);
    expect(result.data).toBeNull();
  });
});

describe('getRoleEquipmentIconUrls 图标反查', () => {
  beforeEach(() => {
    getEquipIconIdsMock.mockReset();
  });

  const detailWith = (items: Array<{ jx3Id: number; itemType: string }>): RoleEquipmentDetail => ({
    ownerKey: '432345564255721146',
    roleName: '小如旧',
    serverName: '梦江南',
    forceId: 7,
    forceName: '唐门',
    level: 50,
    scores: [0, 20914, 0, 0],
    wornSuit: 2,
    suits: [
      {
        suitIndex: 2,
        authoritativeScore: 20914,
        computedScore: 20914,
        items: items.map((item, index) => ({
          slotIndex: index,
          slotName: '武器',
          itemId: 610494461,
          name: '冥关孤渡·匿机弩',
          jx3Id: item.jx3Id,
          itemType: item.itemType,
          star: 4,
          qualityLevel: 1110,
          strength: 6,
          baseScore: 2398,
          refineBonus: 180,
          gemBonus: 541,
          totalScore: 3119,
          attributes: [],
          gems: [],
          gemSockets: [],
          stoneIconFrame: 0,
          notStrengthened: false,
          durability: 2777,
          feaEnchant: 0,
          feaEnchantLines: [],
          temporaryEnchantText: null,
          temporaryEnchantItemId: 0,
          permanentEnchantText: null,
          permanentEnchantItemId: 16234,
          diamondCount: 3,
          sourceEntries: [],
          maxStrength: 6,
          requireLevel: 50,
          specialText: null,
          setName: null,
          setCount: null,
          setActive: null,
          setPieces: [],
          setEffects: [],
          recommendKungfu: null,
          appearanceName: null
        })),
        attributes: []
      }
    ]
  });

  it('按 jx3Id 与类别反查并拼出图标地址（附魔物品按 armor 一并反查）', async () => {
    getEquipIconIdsMock.mockResolvedValue(new Map([[47529, 10387]]));

    const urls = await getRoleEquipmentIconUrls(detailWith([{ jx3Id: 47529, itemType: 'weapon' }]));

    expect(getEquipIconIdsMock).toHaveBeenCalledWith([
      { id: 47529, type: 'weapon' },
      { id: 16234, type: 'armor' }
    ]);
    expect(urls).toEqual({ '47529': 'https://icon.jx3box.com/icon/10387.png' });
  });

  it('类别无法识别或 ID 无效时不发起查询', async () => {
    getEquipIconIdsMock.mockResolvedValue(new Map());
    const detail = detailWith([
      { jx3Id: 0, itemType: 'weapon' },
      { jx3Id: 47529, itemType: 'unknown' }
    ]);
    // 附魔物品 ID 一并置 0，模拟完全无有效查询
    detail.suits[0].items.forEach(item => {
      item.permanentEnchantItemId = 0;
      item.temporaryEnchantItemId = 0;
    });

    const urls = await getRoleEquipmentIconUrls(detail);

    expect(getEquipIconIdsMock).not.toHaveBeenCalled();
    expect(urls).toEqual({});
  });

  it('远端未覆盖的物品不出现在结果里，由调用方降级为无图标', async () => {
    getEquipIconIdsMock.mockResolvedValue(new Map());

    const urls = await getRoleEquipmentIconUrls(detailWith([{ jx3Id: 47529, itemType: 'weapon' }]));

    expect(urls).toEqual({});
  });
});
