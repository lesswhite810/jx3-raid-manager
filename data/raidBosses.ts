import { Boss, Raid } from '../types';

// 默认 BOSS 配置（按副本名称索引，所有难度共享）
const DEFAULT_BOSSES: Record<string, Boss[]> = {
  '洛阳之战': [
    { id: 'luoyangzhizhan_1', name: '突利和顺', order: 1 },
    { id: 'luoyangzhizhan_2', name: '田承嗣', order: 2 },
    // 伊曼·逐焰是伊曼·寂夜的分身，同场双首领、共用本体 CD，合并在第三条展示，不单独配置。
    { id: 'luoyangzhizhan_3', name: '伊曼·寂夜、伊曼·逐焰', order: 3 },
    { id: 'luoyangzhizhan_4', name: '阿史那承庆', order: 4 },
    { id: 'luoyangzhizhan_5', name: '史朝义', order: 5 },
  ],
  '会战弓月城': [
    { id: 'gongyuecheng_1', name: '巴图仁钦', order: 1 },
    { id: 'gongyuecheng_2', name: '竭勒', order: 2 },
    { id: 'gongyuecheng_3', name: '图南子', order: 3 },
    { id: 'gongyuecheng_4', name: '叶葵', order: 4 },
    { id: 'gongyuecheng_5', name: '尹雪尘', order: 5 },
  ],
  '缚罪之渊': [
    { id: 'fuzuizhiyuan_1', name: '阿里曼幻身', order: 1 },
    { id: 'fuzuizhiyuan_2', name: '阿萨辛', order: 2 },
  ],
  '阆风悬城': [
    { id: 'langfengxuancheng_1', name: '笑妆娘', order: 1 },
    { id: 'langfengxuancheng_2', name: '唐醉', order: 2 },
    { id: 'langfengxuancheng_3', name: '柳公子', order: 3 },
    { id: 'langfengxuancheng_4', name: '阿史那承庆', order: 4 },
    { id: 'langfengxuancheng_5', name: '唐怀仁', order: 5 },
  ],
  '阆风悬城·元心殿': [
    { id: 'langfengxuancheng_yuanxindian_1', name: '鲁念雪', order: 1 },
    { id: 'langfengxuancheng_yuanxindian_2', name: '千机源枢', order: 2 },
  ],
};

// 获取副本的默认 BOSS 列表
export const getDefaultBosses = (raidName: string): Boss[] | undefined => {
  return DEFAULT_BOSSES[raidName];
};

// 为副本自动注入默认 BOSS（如果副本没有 bosses 字段）
export const injectDefaultBosses = (raid: Raid): Raid => {
  if (raid.bosses && raid.bosses.length > 0) return raid;
  const defaults = DEFAULT_BOSSES[raid.name];
  if (defaults) {
    return { ...raid, bosses: defaults };
  }
  return raid;
};

// 批量注入
export const injectDefaultBossesForRaids = (raids: Raid[]): Raid[] => {
  return raids.map(injectDefaultBosses);
};

// 判断副本是否启用 BOSS CD 追踪
export const hasBossTracking = (raid: Raid): boolean => {
  return (raid.bosses && raid.bosses.length > 0) || !!DEFAULT_BOSSES[raid.name];
};
