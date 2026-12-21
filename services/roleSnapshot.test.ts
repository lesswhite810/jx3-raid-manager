import { beforeEach, describe, expect, it, vi } from 'vitest';

const { invokeMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
}));

vi.mock('./invoke', () => ({
  invokeCommand: invokeMock,
}));

import {
  JUSTICE_WEEKLY_CAP,
  formatSnapshotTime,
  getRoleSnapshots,
  getWeeklyResetStart,
  matchRoleSnapshot,
  resolveWeeklyJustice,
  RoleSnapshot,
} from './roleSnapshot';

const makeSnapshot = (overrides: Partial<RoleSnapshot> = {}): RoleSnapshot => ({
  guid: '0x1234',
  name: '七星海棠@千古风流',
  server: '梦江南',
  region: '电信区',
  account: '大老婆',
  gold: 44313,
  silver: 1,
  copper: 58,
  justice: 6150,
  justiceRemain: 4900,
  equipScore: 20903,
  snapshotTime: 1732924800,
  ...overrides,
});

describe('roleSnapshot 服务层', () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it('读取快照时透传游戏目录', async () => {
    const snapshots = [makeSnapshot()];
    invokeMock.mockResolvedValue(snapshots);

    await expect(getRoleSnapshots('E:\\Game\\SeasunGame')).resolves.toEqual(snapshots);
    expect(invokeMock).toHaveBeenCalledWith('get_role_snapshots', {
      gameDirectory: 'E:\\Game\\SeasunGame',
    });
  });

  it('后端返回空或非数组时归一化为空数组', async () => {
    invokeMock.mockResolvedValue(null);
    await expect(getRoleSnapshots('E:\\Game\\SeasunGame')).resolves.toEqual([]);

    invokeMock.mockResolvedValue('not-array');
    await expect(getRoleSnapshots('E:\\Game\\SeasunGame')).resolves.toEqual([]);
  });

  it('读取失败时错误向上抛出，由调用方降级', async () => {
    invokeMock.mockRejectedValue(new Error('茗伊数据目录不存在'));
    await expect(getRoleSnapshots('E:\\Game\\SeasunGame')).rejects.toThrow('茗伊数据目录不存在');
  });
});

describe('matchRoleSnapshot 角色匹配', () => {
  const snapshots = [
    makeSnapshot(),
    makeSnapshot({ guid: '0x5678', name: '小如旧', server: '天鹅坪' }),
  ];

  it('按纯角色名匹配（剥离快照名的 @ 后缀）', () => {
    expect(matchRoleSnapshot('七星海棠', '电信区 梦江南', snapshots)).toEqual(snapshots[0]);
  });

  it('应用角色名本身带后缀时同样剥离后匹配', () => {
    expect(matchRoleSnapshot('小如旧·帮派名', '电信区 天鹅坪', snapshots)).toEqual(snapshots[1]);
  });

  it('区服按尾段比较：应用全名对快照短名', () => {
    // 同名角色在不同区服：区服不一致时不得错配
    const duplicate = makeSnapshot({ guid: '0x9999', name: '小如旧', server: '梦江南' });
    const all = [...snapshots, duplicate];
    expect(matchRoleSnapshot('小如旧', '电信区 天鹅坪', all)).toEqual(snapshots[1]);
  });

  it('快照缺省区服时只按名字匹配', () => {
    const noServer = makeSnapshot({ guid: '0xabcd', name: '小如旧', server: '' });
    expect(matchRoleSnapshot('小如旧', '电信区 梦江南', [noServer])).toEqual(noServer);
  });

  it('名字或区服都对不上时返回 null', () => {
    expect(matchRoleSnapshot('不存在', '电信区 梦江南', snapshots)).toBeNull();
    expect(matchRoleSnapshot('小如旧', '电信区 绝情谷', snapshots)).toBeNull();
  });

  it('空快照列表或空名字时返回 null', () => {
    expect(matchRoleSnapshot('七星海棠', '电信区 梦江南', [])).toBeNull();
    expect(matchRoleSnapshot('', '电信区 梦江南', snapshots)).toBeNull();
  });
});

describe('formatSnapshotTime', () => {
  it('秒级时间戳转本地时间文案', () => {
    const text = formatSnapshotTime(1732924800);
    expect(text).not.toBe('未知时间');
    expect(text).toContain('2024');
  });

  it('无效时间戳显示未知时间', () => {
    expect(formatSnapshotTime(0)).toBe('未知时间');
    expect(formatSnapshotTime(Number.NaN)).toBe('未知时间');
  });
});

describe('getWeeklyResetStart 游戏周起点', () => {
  it('周一 07:00 之后：起点为当天 07:00', () => {
    // 2024-06-10 是周一
    const now = new Date(2024, 5, 10, 9, 0, 0);
    const start = new Date(getWeeklyResetStart(now));
    expect(start.getDay()).toBe(1);
    expect(start.getHours()).toBe(7);
    expect(start.getDate()).toBe(10);
  });

  it('周一 07:00 之前：起点为上周一 07:00', () => {
    const now = new Date(2024, 5, 10, 6, 0, 0);
    const start = new Date(getWeeklyResetStart(now));
    expect(start.getDay()).toBe(1);
    expect(start.getHours()).toBe(7);
    expect(start.getDate()).toBe(3);
  });

  it('周日仍属于上周一开始的游戏周', () => {
    // 2024-06-16 是周日
    const now = new Date(2024, 5, 16, 12, 0, 0);
    const start = new Date(getWeeklyResetStart(now));
    expect(start.getDate()).toBe(10);
    expect(start.getHours()).toBe(7);
  });
});

describe('resolveWeeklyJustice 本周侠行解析', () => {
  const weekStartMs = getWeeklyResetStart();
  const freshSnapshot = (justiceRemain: number, overrides: Partial<RoleSnapshot> = {}): RoleSnapshot =>
    makeSnapshot({ snapshotTime: Math.floor(weekStartMs / 1000) + 3600, justiceRemain, ...overrides });

  it('本周快照：正常剩余额度原样返回', () => {
    const result = resolveWeeklyJustice(freshSnapshot(4900));
    expect(result.remain).toBe(4900);
    expect(result.expired).toBe(false);
    expect(result.full).toBe(false);
  });

  it('本周快照剩余为 0 且余额为 0：判定为已拿满', () => {
    const result = resolveWeeklyJustice(freshSnapshot(0, { justice: 0 }));
    expect(result.remain).toBe(0);
    expect(result.full).toBe(true);
  });

  it('余额不为 0 却记录周剩余为 0：字段不可信，按满额计而不是已拿满', () => {
    // 实测：50 级小号「少年白了发」「我的大老婆」justice 分别为 20,330 / 27,930，
    // 茗伊落盘的 justice_remain 恒为 0，直接当「已拿满」会让概览显示 0。
    const result = resolveWeeklyJustice(freshSnapshot(0, { justice: 20330 }));
    expect(result.remain).toBe(JUSTICE_WEEKLY_CAP);
    expect(result.full).toBe(false);
    expect(result.remainTrusted).toBe(false);
  });

  it('余额为 0 且周剩余为 0：仍判定为已拿满', () => {
    const result = resolveWeeklyJustice(freshSnapshot(0, { justice: 0 }));
    expect(result.remain).toBe(0);
    expect(result.full).toBe(true);
    expect(result.remainTrusted).toBe(true);
  });

  it('周剩余超出周上限：视为异常值，按满额计', () => {
    const result = resolveWeeklyJustice(freshSnapshot(JUSTICE_WEEKLY_CAP + 100));
    expect(result.remain).toBe(JUSTICE_WEEKLY_CAP);
    expect(result.full).toBe(false);
    expect(result.remainTrusted).toBe(false);
  });

  it('过期快照（上周落盘）：按满额 9,000 计而非沿用旧值', () => {
    // 快照落盘时间早于本周起点
    const stale = makeSnapshot({ snapshotTime: Math.floor(weekStartMs / 1000) - 3600, justiceRemain: 1560 });
    const result = resolveWeeklyJustice(stale);
    expect(result.expired).toBe(true);
    expect(result.remain).toBe(JUSTICE_WEEKLY_CAP);
    expect(result.remain).toBe(9000);
    expect(result.full).toBe(false);
  });
});
