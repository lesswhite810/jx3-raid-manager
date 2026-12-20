import { db } from './db';
import { fetchWithSystemProxy } from './httpFetch';
import { Season } from '../types';
import {
    getTrialEquipmentSource,
    isTrialEquipmentInSlot,
    isTrialEquipmentFromSource,
    TrialEquipmentSource,
    TrialEquipmentType,
} from '../utils/trialEquipmentSource';

export interface JX3Equip {
    ID: number;
    Name: string;
    UiID: string;
    IconID: number | null;
    Level: number;
    Quality: string;
    SubType: number;
    TypeLabel?: string;
    BindType?: number;
    _IconID?: number;
    _Attrs?: string[];
    _AttrType?: string[];
    _Duty?: number;
    _PvType?: number;
    attributes?: Array<{
        type: string;
        label: string;
        value?: string;
        [key: string]: unknown;
    }>;
    AttributeTypes?: Record<string, string>;
    [key: string]: unknown;
}

// 装备 Magic 属性字段的运行时形态：
// - 字符串形态：直接是属性类型标识（如 'atSkillEventHandler'）
// - 对象形态：{ attr: string[] } 包含属性类型数组
export type JX3EquipMagicType = string | { attr?: string[] };

export interface JX3EquipResponse {
    total: number;
    per: number;
    pages: number;
    page: number;
    list: JX3Equip[];
}

export type EquipType = TrialEquipmentType;

export interface GetEquipOptions {
    /**
     * 当前赛季刚确认品级边界时，忽略尚未被后台同步刷新过的本地装备缓存。
     * 远端失败或空结果时由调用方提示重试，绝不混回旧赛季缓存。
     */
    preferRemote?: boolean;
    /** 仅在 preferRemote 时传入已确认的边界；未确认的一端不参与请求。 */
    minLevel?: number;
    maxLevel?: number;
    /** 限定远端类别和条目，防止同名的非试炼装备进入选择器。 */
    source?: TrialEquipmentSource;
}

const REMOTE_EQUIP_TYPES: EquipType[] = ['armor', 'trinket', 'weapon'];
const REMOTE_PAGE_SIZE = 100;
const MAX_REMOTE_PAGES = 10;

interface PaginationMetadata {
    total: number;
    pages: number;
    per: number;
}

const ATTR_NAME_MAP: Record<string, string> = {
    'atVitalityBase': '体质',
    'atSpiritBase': '根骨',
    'atStrengthBase': '力道',
    'atAgilityBase': '身法',
    'atSpunkBase': '元气',
    'atPhysicsAttackPowerBase': '外功',
    'atMagicAttackPowerBase': '内功',
    'atSolarAttackPowerBase': '内功',
    'atLunarAttackPowerBase': '内功',
    'atPoisonAttackPowerBase': '内功',
    'atNeutralAttackPowerBase': '内功',
    'atPhysicsCriticalStrike': '会心',
    'atMagicCriticalStrike': '会心',
    'atAllTypeCriticalStrike': '会心',
    'atPhysicsCriticalDamagePowerBase': '会效',
    'atMagicCriticalDamagePowerBase': '会效',
    'atAllTypeCriticalDamagePowerBase': '会效',
    'atPhysicsOvercome': '破防',
    'atPhysicsOvercomeBase': '破防',
    'atMagicOvercome': '破防',
    'atMagicOvercomeBase': '破防',
    'atSolarOvercomeBase': '破防',
    'atLunarOvercomeBase': '破防',
    'atPoisonOvercomeBase': '破防',
    'atNeutralOvercomeBase': '破防',
    'atSurplusValueBase': '破招',
    'atStrainBase': '无双',
    'atHaste': '加速',
    'atToughnessBase': '御劲',
    'atDecriticalDamagePowerBase': '化劲',
    'atPhysicsShieldBase': '外防',
    'atMagicShield': '内防',
    'atDodge': '闪避',
    'atParry': '招架',
    'atHit': '命中',
    'atTherapyPowerBase': '治疗',
};

function filterItem(item: JX3Equip, keyword: string): boolean {
    if (!keyword) return true;
    const tokens = keyword.split(/\s+/).filter(t => t.trim().length > 0);

    const getAttrNames = (item: JX3Equip): string[] => {
        const names: string[] = [];
        
        if (item._Attrs && Array.isArray(item._Attrs)) {
            const attrMap: Record<string, string> = {
                'Critical': '会心',
                'CriticalDamage': '会效',
                'Overcome': '破防',
                'Surplus': '破招',
                'Strain': '无双',
                'Haste': '加速',
                'Toughness': '御劲',
                'Decritical': '化劲',
                'PhysicsShield': '外防',
                'MagicShield': '内防',
                'Dodge': '闪避',
                'Parry': '招架',
                'Hit': '命中',
                'Therapy': '治疗',
            };
            item._Attrs.forEach((attr: string) => {
                if (attrMap[attr]) names.push(attrMap[attr]);
            });
        }

        if (item._AttrType && Array.isArray(item._AttrType)) {
            item._AttrType.forEach((attr: string) => {
                if (ATTR_NAME_MAP[attr]) names.push(ATTR_NAME_MAP[attr]);
            });
        }

        if (item.attributes && Array.isArray(item.attributes)) {
            item.attributes.forEach(attr => {
                let name = item.AttributeTypes?.[attr.type];
                if (!name && attr.label) {
                    const match = attr.label.match(/^([^\s0-9]+)/);
                    if (match) name = match[1];
                }
                if (name) {
                    name = name.replace(/等级$|值$/, '');
                    if (name === '外功攻击') name = '外功';
                    if (name === '内功攻击') name = '内功';
                    if (name === '会心效果') name = '会效';
                    if (name === '治疗成效') name = '治疗';
                    names.push(name);
                }
            });
        }

        return [...new Set(names)];
    };

    const attrNames = getAttrNames(item);

    return tokens.every(token => {
        if (item.Name && item.Name.includes(token)) return true;
        if (attrNames.some(attr => attr.includes(token))) return true;
        return false;
    });
}

const appendConfiguredLevelBounds = (url: URL, options: GetEquipOptions): void => {
    if (typeof options.minLevel === 'number' && Number.isInteger(options.minLevel) && options.minLevel > 0) {
        url.searchParams.append('min_level', String(options.minLevel));
    }
    if (typeof options.maxLevel === 'number' && Number.isInteger(options.maxLevel) && options.maxLevel > 0) {
        url.searchParams.append('max_level', String(options.maxLevel));
    }
};

const isWithinConfiguredLevelBounds = (item: JX3Equip, options: GetEquipOptions): boolean =>
    Number.isInteger(item.Level)
    && item.Level > 0
    && (options.minLevel === undefined || item.Level >= options.minLevel)
    && (options.maxLevel === undefined || item.Level <= options.maxLevel);

const getEquipmentTypeLabel = (item: JX3Equip): string => {
    const detailType = Number(item.DetailType ?? 0);
    if (detailType === 6) return '暗器';

    switch (Number(item.SubType ?? 0)) {
        case 1: return '武器';
        case 2: return '上衣';
        case 3: return '帽子';
        case 4: return '项链';
        case 5: return '戒指';
        case 6: return '腰带';
        case 7: return '腰坠';
        case 8: return '下装';
        case 9: return '鞋子';
        case 10: return '护腕';
        default: return '其他';
    }
};

const normalizeRemoteEquipment = (item: JX3Equip): JX3Equip => ({
    ...item,
    TypeLabel: item.TypeLabel || getEquipmentTypeLabel(item),
});

const fetchRemoteEquipmentPage = async (
    equipType: EquipType,
    keyword: string | number,
    page: number,
    per: number,
    options: GetEquipOptions
): Promise<JX3EquipResponse | null> => {
    try {
        const url = new URL(`https://node.jx3box.com/equip/${equipType}`);
        url.searchParams.append('name', keyword.toString());
        url.searchParams.append('client', 'std');
        url.searchParams.append('page', String(page));
        url.searchParams.append('per', String(per));
        appendConfiguredLevelBounds(url, options);

        const response = await fetchWithSystemProxy(url.toString(), { method: 'GET' });
        if (!response.ok) {
            console.warn(`Failed to fetch ${equipType} page ${page}: ${response.status}`);
            return null;
        }
        return await response.json() as JX3EquipResponse;
    } catch (error) {
        console.error(`Error fetching ${equipType} page ${page}:`, error);
        return null;
    }
};

const getValidPaginationMetadata = (
    response: JX3EquipResponse,
    requestedPage: number,
    expected?: PaginationMetadata
): PaginationMetadata | null => {
    const { total, pages, per, page, list } = response;
    if (!Number.isInteger(total) || total < 0
        || !Number.isInteger(pages) || pages < 0
        || !Number.isInteger(per) || per !== REMOTE_PAGE_SIZE
        || page !== requestedPage
        || !Array.isArray(list)) {
        return null;
    }

    if (expected && (total !== expected.total || pages !== expected.pages || per !== expected.per)) {
        return null;
    }

    if (total === 0) {
        return list.length === 0 && (pages === 0 || pages === 1) ? { total, pages, per } : null;
    }

    if (pages < 1 || pages !== Math.ceil(total / per) || requestedPage > pages) {
        return null;
    }

    const expectedListLength = requestedPage < pages
        ? per
        : total - per * (pages - 1);
    return list.length === expectedListLength ? { total, pages, per } : null;
};

const fetchAllRemoteEquipments = async (
    keyword: string | number,
    options: GetEquipOptions
): Promise<JX3Equip[]> => {
    const fetchOneType = async (equipType: EquipType): Promise<JX3Equip[] | null> => {
        const firstPage = await fetchRemoteEquipmentPage(
            equipType, keyword, 1, REMOTE_PAGE_SIZE, options
        );
        if (!firstPage) return null;
        const metadata = getValidPaginationMetadata(firstPage, 1);
        if (!metadata) {
            console.warn(`试炼装备接口 ${equipType} 第 1 页分页数据无效`);
            return null;
        }
        const pageCount = metadata.pages;
        if (pageCount > MAX_REMOTE_PAGES) {
            console.warn(`试炼装备接口 ${equipType} 共 ${pageCount} 页，超过安全上限 ${MAX_REMOTE_PAGES} 页`);
            return null;
        }
        const remainingPages = await Promise.all(
            Array.from({ length: pageCount - 1 }, (_, index) =>
                fetchRemoteEquipmentPage(equipType, keyword, index + 2, REMOTE_PAGE_SIZE, options)
            )
        );
        if (remainingPages.some(page => page === null)) return null;

        if (remainingPages.some((page, index) =>
            !page || !getValidPaginationMetadata(page, index + 2, metadata)
        )) {
            console.warn(`试炼装备接口 ${equipType} 返回的分页数据不完整`);
            return null;
        }

        const rawItems = [
            ...(firstPage.list || []),
            ...remainingPages.flatMap(page => page?.list || []),
        ];
        if (rawItems.length !== metadata.total
            || rawItems.some(item => !Number.isInteger(item.ID))
            || new Set(rawItems.map(item => item.ID)).size !== rawItems.length) {
            console.warn(`试炼装备接口 ${equipType} 返回的数据不完整或装备重复`);
            return null;
        }

        const items = rawItems.map(normalizeRemoteEquipment);

        const source = options.source;
        return items.filter(item =>
            isWithinConfiguredLevelBounds(item, options)
            && (!source || isTrialEquipmentFromSource(item, equipType, source))
        );
    };

    const equipmentTypes = options.source
        ? [...new Set(options.source.slots.map(slot => slot.type))]
        : REMOTE_EQUIP_TYPES;
    const results = await Promise.all(equipmentTypes.map(fetchOneType));
    // 任一类别或分页失败时不能把部分结果当作完整装备清单交给选择器。
    if (results.some(result => result === null)) return [];
    const allResults = results.flatMap(result => result ?? []);
    if (new Set(allResults.map(item => item.ID)).size !== allResults.length) {
        console.warn('试炼装备接口返回了重复的装备 ID');
        return [];
    }
    if (options.source && options.source.slots
        .filter(slot => slot.subType !== undefined || slot.detailType !== undefined)
        .some(slot => {
            const items = results[equipmentTypes.indexOf(slot.type)] ?? [];
            return !items.some(item => isTrialEquipmentInSlot(item, slot.type, slot));
        })) {
        console.warn('试炼装备接口未返回全部必需部位的数据');
        return [];
    }
    return allResults;
};

/**
 * 获取指定装备数据
 */
export async function getEquip(
    keyword: string | number,
    options: GetEquipOptions = {}
): Promise<JX3Equip[]> {
    const isId = !isNaN(Number(keyword));

    if (options.preferRemote) {
        return fetchAllRemoteEquipments(keyword, options);
    }

    if (!isId) {
        try {
            const storedEquips = await db.getEquipments();

            if (storedEquips && storedEquips.length > 0) {
                const term = keyword.toString();
                const cachedResults = (storedEquips as JX3Equip[]).filter(item =>
                    filterItem(item, term)
                );

                if (cachedResults.length > 0) {
                    return cachedResults;
                }
            }
        } catch (e) {
            console.error('Error reading database:', e);
        }
    }

    // 默认回退保留既有行为：仅请求防具首屏 50 条。
    try {
        const data = await fetchRemoteEquipmentPage('armor', keyword, 1, 50, {});
        return data?.list || [];
    } catch {
        return [];
    }
}

/** 单次图标查询批量上限，避免 URL 过长 */
const ICON_QUERY_BATCH = 30;

/** 装备图标的查询入参 */
export interface EquipIconQuery {
    /** jx3box 装备 ID（茗伊 equip_stat.v4.db 的 tabindex） */
    id: number;
    /** 装备类别 */
    type: EquipType;
}

/**
 * 按装备 ID 批量查询图标 ID。
 *
 * 茗伊装备库只记录物品 ID 而没有图标 ID，物品图标需向 jx3box 反查；
 * 反查失败时返回空映射，调用方按无图标降级展示，不阻断装备列表。
 */
export async function getEquipIconIds(queries: EquipIconQuery[]): Promise<Map<number, number>> {
    const iconIds = new Map<number, number>();
    const unique = new Map<number, EquipIconQuery>();
    queries.forEach((query) => {
        if (Number.isInteger(query.id) && query.id > 0 && query.type) {
            unique.set(query.id, query);
        }
    });
    if (unique.size === 0) return iconIds;

    const byType = new Map<EquipType, number[]>();
    unique.forEach((query) => {
        const ids = byType.get(query.type) ?? [];
        ids.push(query.id);
        byType.set(query.type, ids);
    });

    const batches: Array<Promise<void>> = [];
    byType.forEach((ids, equipType) => {
        for (let start = 0; start < ids.length; start += ICON_QUERY_BATCH) {
            const chunk = ids.slice(start, start + ICON_QUERY_BATCH);
            batches.push((async () => {
                try {
                    const url = new URL(`https://node.jx3box.com/equip/${equipType}`);
                    chunk.forEach(id => url.searchParams.append('id', String(id)));
                    url.searchParams.append('client', 'std');
                    url.searchParams.append('page', '1');
                    url.searchParams.append('per', String(ICON_QUERY_BATCH));

                    const response = await fetchWithSystemProxy(url.toString(), { method: 'GET' });
                    if (!response.ok) {
                        console.warn(`Failed to fetch ${equipType} icons: ${response.status}`);
                        return;
                    }
                    const data = await response.json() as JX3EquipResponse;
                    (data.list ?? []).forEach((item) => {
                        const iconId = item._IconID ?? item.IconID;
                        if (Number.isInteger(item.ID) && typeof iconId === 'number' && iconId > 0) {
                            iconIds.set(item.ID, iconId);
                        }
                    });
                } catch (error) {
                    console.warn(`Error fetching ${equipType} icons:`, error);
                }
            })());
        }
    });

    await Promise.all(batches);
    return iconIds;
}

/** jx3box 五彩石（附魔石）数据 */
export interface JX3EnchantStone {
    ID: number;
    Name: string;
    /** 属性描述文本，如「加速等级提高52，无双等级提高104」 */
    AttriName: string | null;
    /** 图标 ID（用于 icon.jx3box.com/icon/<UIID>.png） */
    UIID: string | null;
}

/**
 * 按五彩石 ID 查询名称与属性。
 *
 * 茗伊装备库的 `fea_enchant` 字段存的就是该表的 ID，反查失败时返回 null，
 * 调用方按无五彩石降级展示。
 */
export async function getEnchantStoneInfo(id: number): Promise<JX3EnchantStone | null> {
    if (!Number.isInteger(id) || id <= 0) return null;
    try {
        const url = new URL('https://node.jx3box.com/enchant/stone');
        url.searchParams.append('id', String(id));
        url.searchParams.append('client', 'std');
        url.searchParams.append('page', '1');
        url.searchParams.append('per', '1');
        const response = await fetchWithSystemProxy(url.toString(), { method: 'GET' });
        if (!response.ok) {
            console.warn(`Failed to fetch enchant stone ${id}: ${response.status}`);
            return null;
        }
        const data = await response.json() as { list?: JX3EnchantStone[] };
        return data.list?.[0] ?? null;
    } catch (error) {
        console.warn(`Error fetching enchant stone ${id}:`, error);
        return null;
    }
}

/** jx3box 附魔主表（/enchant/primary）：小附魔 / 大附魔 / 五彩石共用 */
export interface JX3EnchantPrimary {
    ID: number;
    Name: string;
    /** 附魔分类：1=小附魔，2=大附魔，3=五彩石 */
    subtype: number;
    /** 图标 frame ID（无图标时为 null） */
    icon: number | null;
    UIID: string | null;
    AttriName: string | null;
}

/**
 * 按 ID 批量查询附魔主表（小附魔 / 大附魔 / 五彩石），返回 ID → 记录 的 Map。
 *
 * 该接口返回裸数组，查不到的 ID 不在结果里；请求失败返回空 Map，调用方自行降级。
 */
export async function getEnchantPrimaryInfos(ids: number[]): Promise<Map<number, JX3EnchantPrimary>> {
    const result = new Map<number, JX3EnchantPrimary>();
    const uniqueIds = Array.from(new Set(ids.filter((id) => Number.isInteger(id) && id > 0)));
    if (uniqueIds.length === 0) return result;
    try {
        const url = new URL('https://node.jx3box.com/enchant/primary');
        uniqueIds.forEach((id) => url.searchParams.append('id', String(id)));
        url.searchParams.append('client', 'std');
        url.searchParams.append('page', '1');
        url.searchParams.append('per', String(uniqueIds.length));
        const response = await fetchWithSystemProxy(url.toString(), { method: 'GET' });
        if (!response.ok) {
            console.warn(`Failed to fetch enchant primary ${uniqueIds.join(',')}: ${response.status}`);
            return result;
        }
        const data = await response.json() as JX3EnchantPrimary[] | { list?: JX3EnchantPrimary[] };
        const list = Array.isArray(data) ? data : (data.list ?? []);
        list.forEach((item) => {
            if (Number.isInteger(item.ID)) result.set(item.ID, item);
        });
    } catch (error) {
        console.warn('Error fetching enchant primary:', error);
    }
    return result;
}

/** jx3box 物品搜索（/item/search）返回体：图标在 `data.data[].IconID` */
interface JX3ItemSearchResponse {
    code?: number;
    data?: {
        total?: number;
        data?: Array<{
            Name?: string | null;
            IconID?: number | null;
        }>;
    };
}

/** 名称反查图标的并发上限：附魔名一次可能有二三十个，串行太慢、全并发又过于集中 */
const ITEM_ICON_NAME_CONCURRENCY = 6;

/**
 * 按物品名称批量查询图标 ID，返回 名称 → 图标 ID 的 Map。
 *
 * 附魔主表（`/enchant/primary`）的 `icon` 字段实测恒为 null，附魔图标只能按名称反查：
 * `/item/search?keyword=<名称>` 的 `data.data[].IconID` 才是图标库 ID。
 * 只在结果里挑 `Name` 与入参**完全一致**的条目，避免关键词命中同名系列里的其它词条；
 * 查不到的名称不出现在 Map 里，请求失败也只跳过该名称，不抛错。
 */
export async function getItemIconIdsByName(names: string[]): Promise<Map<string, number>> {
    const iconIds = new Map<string, number>();
    const uniqueNames = Array.from(new Set(
        (Array.isArray(names) ? names : [])
            .map((name) => (typeof name === 'string' ? name.trim() : ''))
            .filter((name) => name.length > 0)
    ));
    if (uniqueNames.length === 0) return iconIds;

    const queue = [...uniqueNames];
    const workerCount = Math.min(ITEM_ICON_NAME_CONCURRENCY, queue.length);
    const workers = Array.from({ length: workerCount }, async () => {
        while (queue.length > 0) {
            const name = queue.shift();
            if (name === undefined) return;
            const iconId = await fetchItemIconIdByName(name);
            if (iconId > 0) iconIds.set(name, iconId);
        }
    });
    await Promise.all(workers);
    return iconIds;
}

/** 单个名称反查图标；失败返回 0，由调用方按无图标降级 */
async function fetchItemIconIdByName(name: string): Promise<number> {
    try {
        const url = new URL('https://node.jx3box.com/item/search');
        url.searchParams.append('keyword', name);
        url.searchParams.append('client', 'std');
        url.searchParams.append('page', '1');
        url.searchParams.append('per', '50');
        const response = await fetchWithSystemProxy(url.toString(), { method: 'GET' });
        if (!response.ok) {
            console.warn(`Failed to search item icon ${name}: ${response.status}`);
            return 0;
        }
        const data = await response.json() as JX3ItemSearchResponse;
        const list = Array.isArray(data?.data?.data) ? data.data.data : [];
        const hit = list.find((item) => typeof item?.Name === 'string' && item.Name.trim() === name);
        const iconId = hit?.IconID;
        return typeof iconId === 'number' && iconId > 0 ? iconId : 0;
    } catch (error) {
        console.warn(`Error searching item icon ${name}:`, error);
        return 0;
    }
}

/**
 * 读取当前赛季的试炼装备。
 *
 * 赛季来源配置会同时决定关键字、请求类别和远端响应白名单。新来源或已配置
 * 品级边界时直连，历史来源且未配置边界时沿用本地缓存。
 */
export async function getTrialEquipments(
    season: Pick<Season, 'name'> | null | undefined,
    options: Pick<GetEquipOptions, 'minLevel' | 'maxLevel'> = {}
): Promise<JX3Equip[]> {
    const source = getTrialEquipmentSource(season);
    const preferRemote = source.keyword !== '无修'
        || options.minLevel !== undefined
        || options.maxLevel !== undefined;
    const items = await getEquip(source.keyword, {
        ...options,
        preferRemote,
        source,
    });
    return items.filter(item =>
        isTrialEquipmentFromSource(
            item,
            Number(item.DetailType) === 6 || Number(item.SubType) === 1
                ? 'weapon'
                : [4, 5, 7].includes(Number(item.SubType))
                    ? 'trinket'
                    : 'armor',
            source
        )
        && (options.minLevel === undefined || item.Level >= options.minLevel)
        && (options.maxLevel === undefined || item.Level <= options.maxLevel)
    );
}
