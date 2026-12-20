// jx3box 元数据持久化缓存。
//
// 角色详情装备行需要 jx3box 的三类元数据：附魔主表（ID → 名称 / 图标）、
// 附魔图标（名称 → 图标 ID）、装备图标（类别 + ID → 图标 ID）。这三类数据基本不变，
// 但此前只在内存里缓存，进程重启后全部丢失，于是每次打开角色详情都要重新联网反查，
// 界面表现为附魔名称与图标先空白、随后才补齐。
//
// 这里把它们落到 SQLite 的 cache 表（`db.getCache` / `db.saveCache`），
// 模块内保留一份内存镜像供渲染同步读取：
// - 首次使用前调用 `hydrateJx3boxCache()`，之后渲染即可同步命中；
// - 网络反查只针对未命中的条目，结果合并进内存后异步写库；
// - 读失败、写失败、数据损坏一律静默降级为「无缓存」，不影响装备列表展示。
//
// 只持久化**命中**结果：反查接口在失败时也返回空映射，无法区分「确实不存在」与
// 「网络临时不可用」，把未命中写进库会让一次断网永久污染缓存。未命中只记在内存里，
// 同一次运行不重复请求，下次启动再试。

import { db } from './db';
import { getEnchantPrimaryInfos, getEquipIconIds, getItemIconIdsByName } from './jx3BoxApi';
import type { EquipIconQuery, EquipType, JX3EnchantPrimary } from './jx3BoxApi';

/** 附魔主表缓存键 */
const ENCHANT_PRIMARY_KEY = 'jx3box-enchant-primary';
/** 附魔图标（按名称）缓存键 */
const ENCHANT_ICON_KEY = 'jx3box-enchant-icon';
/** 装备图标（按类别 + ID）缓存键 */
const EQUIP_ICON_KEY = 'jx3box-equip-icon';

/** 仅测试用：读取三张表的缓存键，供用例断言写库参数。 */
export const JX3BOX_CACHE_KEYS = {
  enchantPrimary: ENCHANT_PRIMARY_KEY,
  enchantIcon: ENCHANT_ICON_KEY,
  equipIcon: EQUIP_ICON_KEY,
} as const;

/**
 * 单个缓存表的条目上限。
 *
 * 三类数据的条目数都很小（附魔主表全量不过数百条，装备图标随赛季缓慢增长），
 * 设上限只是防止长期使用后无限膨胀；超出时按写入顺序丢弃最早的条目。
 */
const MAX_ENTRIES = 2000;

type EnchantPrimaryCache = Map<number, JX3EnchantPrimary | null>;
type IconCache = Map<string, number>;

const enchantPrimaryCache: EnchantPrimaryCache = new Map();
const enchantIconCache: IconCache = new Map();
const equipIconCache: IconCache = new Map();

/** 各缓存表是否已成功从库里读出（读出失败时不写库，避免用不完整数据覆盖旧缓存） */
const hydratedKeys = new Set<string>();
/** 各缓存表是否有待写入的变更 */
const dirtyKeys = new Set<string>();
/** 各缓存表的写入任务，保证同一张表不会并发写 */
const persistTasks = new Map<string, Promise<void>>();

let hydratePromise: Promise<void> | null = null;

/**
 * 一批待反查的条目。
 *
 * 角色详情一次会挂载十几行装备，每行各自触发一次反查；如果串行排队，
 * 附魔名称要等十几个网络往返才逐个补齐，界面就会长时间停在空白。
 * 这里用「队列 + 单个 worker」把同一时刻到达的请求合并成一次批量请求。
 */
interface BatchState<K> {
  queue: Set<K>;
  worker: Promise<void> | null;
}

const enchantPrimaryBatch: BatchState<number> = { queue: new Set(), worker: null };
const enchantIconBatch: BatchState<string> = { queue: new Set(), worker: null };
const equipIconBatch: BatchState<string> = { queue: new Set(), worker: null };
/** 装备图标队列里存的是 `类别:ID`，反查时需要还原成原始查询对象 */
const equipIconQueryByKey = new Map<string, EquipIconQuery>();

const warn = (message: string, error: unknown): void => {
  console.warn(message, error);
};

/** 装备图标的缓存键：同 ID 在不同类别下可能是不同物品，必须带上类别。 */
const equipIconKey = (type: EquipType, id: number): string => `${type}:${id}`;

/** 把 JSON 对象规整成 名称 → 图标 ID 映射，非法值丢弃。 */
const normalizeIconRecord = (value: unknown): Array<[string, number]> => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return [];
  const entries: Array<[string, number]> = [];
  Object.entries(value as Record<string, unknown>).forEach(([key, iconId]) => {
    if (key.length > 0 && typeof iconId === 'number' && Number.isInteger(iconId) && iconId > 0) {
      entries.push([key, iconId]);
    }
  });
  return entries;
};

/** 把 JSON 对象规整成 附魔 ID → 记录 映射，结构不对的条目丢弃。 */
const normalizeEnchantRecord = (value: unknown): Array<[number, JX3EnchantPrimary]> => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return [];
  const entries: Array<[number, JX3EnchantPrimary]> = [];
  Object.entries(value as Record<string, unknown>).forEach(([key, raw]) => {
    const id = Number(key);
    if (!Number.isInteger(id) || id <= 0) return;
    if (!raw || typeof raw !== 'object') return;
    const record = raw as Partial<JX3EnchantPrimary>;
    if (typeof record.Name !== 'string') return;
    entries.push([
      id,
      {
        ID: id,
        Name: record.Name,
        subtype: typeof record.subtype === 'number' ? record.subtype : 0,
        icon: typeof record.icon === 'number' && record.icon > 0 ? record.icon : null,
        UIID: typeof record.UIID === 'string' ? record.UIID : null,
        AttriName: typeof record.AttriName === 'string' ? record.AttriName : null,
      },
    ]);
  });
  return entries;
};

/** 超过上限时丢弃最早的条目（Map 迭代顺序即插入顺序）。 */
const trimCache = <K, T>(cache: Map<K, T>): void => {
  if (cache.size <= MAX_ENTRIES) return;
  const overflow = cache.size - MAX_ENTRIES;
  let removed = 0;
  for (const key of cache.keys()) {
    if (removed >= overflow) break;
    cache.delete(key);
    removed += 1;
  }
};

/** 生成某张缓存表的可序列化快照（只含命中结果）。 */
const snapshotOf = (key: string): Record<string, unknown> => {
  const result: Record<string, unknown> = {};
  if (key === ENCHANT_PRIMARY_KEY) {
    enchantPrimaryCache.forEach((info, id) => {
      if (info) result[String(id)] = info;
    });
    return result;
  }
  const cache = key === ENCHANT_ICON_KEY ? enchantIconCache : equipIconCache;
  cache.forEach((iconId, name) => {
    if (iconId > 0) result[name] = iconId;
  });
  return result;
};

/** 把一张缓存表的当前内容写库；同一张表串行写入，期间的新变更合并到下一轮。 */
const runPersist = (key: string): void => {
  if (!hydratedKeys.has(key)) return;
  if (persistTasks.has(key)) {
    dirtyKeys.add(key);
    return;
  }
  const task = (async () => {
    while (dirtyKeys.has(key)) {
      dirtyKeys.delete(key);
      trimCache(enchantPrimaryCache);
      trimCache(enchantIconCache);
      trimCache(equipIconCache);
      try {
        await db.saveCache(key, snapshotOf(key));
      } catch (error) {
        warn(`保存 jx3box 缓存失败（${key}）:`, error);
        dirtyKeys.delete(key);
      }
    }
  })().finally(() => {
    persistTasks.delete(key);
    // 收尾瞬间新到的变更不会被上面那轮 while 看到，这里补一次，
    // 避免脏标记一直挂着、等到下次写入才落库。
    if (dirtyKeys.has(key)) runPersist(key);
  });
  persistTasks.set(key, task);
};

const markDirty = (key: string): void => {
  dirtyKeys.add(key);
  runPersist(key);
};

const hydrateKey = async (key: string): Promise<void> => {
  try {
    const cached = await db.getCache(key);
    if (key === ENCHANT_PRIMARY_KEY) {
      normalizeEnchantRecord(cached?.value).forEach(([id, info]) => {
        if (!enchantPrimaryCache.has(id)) enchantPrimaryCache.set(id, info);
      });
    } else if (key === ENCHANT_ICON_KEY) {
      normalizeIconRecord(cached?.value).forEach(([name, iconId]) => {
        if (!enchantIconCache.has(name)) enchantIconCache.set(name, iconId);
      });
    } else {
      normalizeIconRecord(cached?.value).forEach(([cacheKey, iconId]) => {
        if (!equipIconCache.has(cacheKey)) equipIconCache.set(cacheKey, iconId);
      });
    }
    hydratedKeys.add(key);
  } catch (error) {
    warn(`读取 jx3box 缓存失败（${key}）:`, error);
  }
};

/**
 * 从库中装载三类缓存；进程内只执行一次。
 *
 * 调用方应在渲染依赖缓存的界面之前 await 它，这样首帧就能拿到名称与图标。
 * 读取失败不抛错，只是本次运行不写库。
 */
export const hydrateJx3boxCache = (): Promise<void> => {
  if (hydratePromise) return hydratePromise;
  hydratePromise = Promise.all([
    hydrateKey(ENCHANT_PRIMARY_KEY),
    hydrateKey(ENCHANT_ICON_KEY),
    hydrateKey(EQUIP_ICON_KEY),
  ]).then(() => undefined);
  return hydratePromise;
};

/** 缓存是否已从库中装载完成（测试与调试用）。 */
export const isJx3boxCacheHydrated = (): boolean =>
  hydratedKeys.has(ENCHANT_PRIMARY_KEY) &&
  hydratedKeys.has(ENCHANT_ICON_KEY) &&
  hydratedKeys.has(EQUIP_ICON_KEY);

/** 同步读取附魔主表；未命中返回 null。 */
export const readEnchantPrimary = (id: number): JX3EnchantPrimary | null =>
  enchantPrimaryCache.get(id) ?? null;

/** 同步读取附魔图标（按名称）；未命中返回 0。 */
export const readEnchantIcon = (name: string): number => enchantIconCache.get(name) ?? 0;

/** 该名称是否已查过（命中或确认查不到），用于避免重复请求。 */
export const hasEnchantIcon = (name: string): boolean => enchantIconCache.has(name);

/** 同步读取装备图标（按类别 + ID）；未命中返回 0。 */
export const readEquipIcon = (type: EquipType, id: number): number =>
  equipIconCache.get(equipIconKey(type, id)) ?? 0;

/**
 * 入队并等待处理完成。
 *
 * 队列非空说明已有 worker 在跑：本轮只入队，然后 await 该 worker，
 * 它的循环会顺带处理新入队的条目，从而把多行装备的请求合并成一次批量调用。
 */
const enqueue = async <K>(
  state: BatchState<K>,
  items: K[],
  request: (batch: K[]) => Promise<void>,
): Promise<void> => {
  items.forEach((item) => state.queue.add(item));
  while (state.queue.size > 0) {
    if (state.worker) {
      await state.worker;
      continue;
    }
    const worker = (async () => {
      while (state.queue.size > 0) {
        const batch = Array.from(state.queue);
        state.queue.clear();
        await request(batch);
      }
    })().finally(() => {
      state.worker = null;
    });
    state.worker = worker;
    await worker;
  }
};

/**
 * 补齐附魔主表：只请求内存中缺失的 ID，结果写回缓存。
 *
 * 请求失败时把缺失 ID 记为 null（本次运行不再重试），不抛错。
 */
export const ensureEnchantPrimary = async (ids: number[]): Promise<void> => {
  await hydrateJx3boxCache();
  const missing = Array.from(new Set(ids.filter((id) => id > 0 && !enchantPrimaryCache.has(id))));
  if (missing.length === 0) return;
  await enqueue(enchantPrimaryBatch, missing, async (batch) => {
    let resolved = 0;
    try {
      const infos = await getEnchantPrimaryInfos(batch);
      batch.forEach((id) => {
        const info = infos.get(id) ?? null;
        if (info) resolved += 1;
        enchantPrimaryCache.set(id, info);
      });
    } catch (error) {
      warn('附魔主表反查失败:', error);
      batch.forEach((id) => enchantPrimaryCache.set(id, null));
    }
    // 全都没查到时可能只是网络不可用，不写库（否则会用空快照覆盖已有缓存）
    if (resolved > 0) markDirty(ENCHANT_PRIMARY_KEY);
  });
};

/** 补齐附魔图标（按名称反查）；查不到的名称记为 0，本次运行不再重复请求。 */
export const ensureEnchantIcons = async (names: string[]): Promise<void> => {
  await hydrateJx3boxCache();
  const missing = Array.from(
    new Set(names.filter((name) => name.length > 0 && !enchantIconCache.has(name))),
  );
  if (missing.length === 0) return;
  await enqueue(enchantIconBatch, missing, async (batch) => {
    let resolved = 0;
    try {
      const iconIds = await getItemIconIdsByName(batch);
      batch.forEach((name) => {
        const iconId = iconIds.get(name) ?? 0;
        if (iconId > 0) resolved += 1;
        enchantIconCache.set(name, iconId);
      });
    } catch (error) {
      warn('附魔图标反查失败:', error);
      batch.forEach((name) => enchantIconCache.set(name, 0));
    }
    if (resolved > 0) markDirty(ENCHANT_ICON_KEY);
  });
};

export interface EnsureEquipIconOptions {
  /**
   * 把「查过但没拿到图标」的条目也重新查询。
   *
   * 默认只在本次运行内跳过这些条目，避免列表反复挂载时反复请求；
   * 用户显式点「重新读取装备」时应传 true，这样上次断网导致的空图标能补回来。
   */
  retryMisses?: boolean;
}

/** 补齐装备图标：只请求未命中缓存的条目，结果写回缓存。 */
export const ensureEquipIcons = async (
  queries: EquipIconQuery[],
  options: EnsureEquipIconOptions = {},
): Promise<void> => {
  await hydrateJx3boxCache();
  const retryMisses = options.retryMisses === true;
  const missingKeys: string[] = [];
  queries.forEach((query) => {
    if (!(query.id > 0) || !query.type) return;
    const key = equipIconKey(query.type, query.id);
    // 命中且图标有效时无需再查；值为 0 表示上次没查到，按需重试。
    if (equipIconCache.has(key) && (!retryMisses || readEquipIcon(query.type, query.id) > 0)) return;
    if (missingKeys.includes(key)) return;
    missingKeys.push(key);
    equipIconQueryByKey.set(key, { id: query.id, type: query.type });
  });
  if (missingKeys.length === 0) return;
  await enqueue(equipIconBatch, missingKeys, async (batch) => {
    const requests = batch
      .map((key) => equipIconQueryByKey.get(key))
      .filter((query): query is EquipIconQuery => query !== undefined);
    let resolved = 0;
    try {
      const iconIds = await getEquipIconIds(requests);
      batch.forEach((key) => {
        const query = equipIconQueryByKey.get(key);
        const iconId = query ? iconIds.get(query.id) ?? 0 : 0;
        if (iconId > 0) resolved += 1;
        equipIconCache.set(key, iconId);
      });
    } catch (error) {
      warn('装备图标反查失败:', error);
      batch.forEach((key) => equipIconCache.set(key, 0));
    }
    trimCache(enchantIconCache);
    trimCache(equipIconCache);
    if (resolved > 0) markDirty(EQUIP_ICON_KEY);
  });
};

/* -------------------------------------------------------------------------- */
/* 测试辅助                                                                     */
/* -------------------------------------------------------------------------- */

/** 仅测试用：预置附魔主表缓存。 */
export const seedEnchantPrimaryForTest = (
  entries: Array<[number, JX3EnchantPrimary | null]>,
): void => {
  entries.forEach(([id, info]) => enchantPrimaryCache.set(id, info));
};

/** 仅测试用：预置附魔图标缓存。 */
export const seedEnchantIconForTest = (entries: Array<[string, number]>): void => {
  entries.forEach(([name, iconId]) => enchantIconCache.set(name, iconId));
};

/** 仅测试用：预置装备图标缓存。 */
export const seedEquipIconForTest = (
  entries: Array<[EquipType, number, number]>,
): void => {
  entries.forEach(([type, id, iconId]) => equipIconCache.set(equipIconKey(type, id), iconId));
};

/** 仅测试用：清空全部缓存与装载状态，避免用例之间互相影响。 */
export const resetJx3boxCacheForTest = (): void => {
  enchantPrimaryCache.clear();
  enchantIconCache.clear();
  equipIconCache.clear();
  hydratedKeys.clear();
  dirtyKeys.clear();
  persistTasks.clear();
  hydratePromise = null;
  enchantPrimaryBatch.queue.clear();
  enchantPrimaryBatch.worker = null;
  enchantIconBatch.queue.clear();
  enchantIconBatch.worker = null;
  equipIconBatch.queue.clear();
  equipIconBatch.worker = null;
  equipIconQueryByKey.clear();
};

/** 仅测试用：等待所有挂起的写库任务结束。 */
export const flushJx3boxCacheForTest = async (): Promise<void> => {
  while (persistTasks.size > 0) {
    await Promise.all(Array.from(persistTasks.values()));
  }
};
