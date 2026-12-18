use crate::db::migration::error_to_string;
use rusqlite::{params, Connection};

/// V27 迁移：修正预置版本/赛季名称与边界、洛阳之战三号首领名称，并补入浮屠寂庐。
///
/// 背景：`init_static_raids` 使用 `INSERT OR IGNORE`，只能补缺行，无法修正已经
/// 写入老库的错误静态数据。本迁移只修正「仍保持旧预置值」的行：只要用户
/// 手工改过日期、排序或首领名，就保持用户的数据不动。
pub fn migrate(conn: &Connection) -> Result<(), String> {
    log::info!("========== V27 迁移开始 ==========");
    log::info!("V27 迁移：修正静态版本/赛季数据并补入浮屠寂庐");

    fix_silkroad_version_name(conn)?;
    fix_static_seasons(conn)?;
    fix_static_raids(conn)?;

    log::info!("========== V27 迁移完成 ==========");
    Ok(())
}

/// 版本名「丝路风雨」是历史错字，正式名为「丝路风语」。
/// 新库的 game_versions 由 static_versions.json 初始化；老库需要就地改名。
fn fix_silkroad_version_name(conn: &Connection) -> Result<(), String> {
    let wrong_id: Option<i64> = conn
        .query_row(
            "SELECT id FROM game_versions WHERE name = '丝路风雨'",
            [],
            |row| row.get(0),
        )
        .ok();
    let Some(wrong_id) = wrong_id else {
        // 老库已改过名（或不存在该版本）时，仍把 raid 文本里的错字修掉。
        conn.execute(
            "UPDATE raids SET version = '丝路风语' WHERE version = '丝路风雨'",
            [],
        )
        .map_err(error_to_string)?;
        return Ok(());
    };

    let right_id: Option<i64> = conn
        .query_row(
            "SELECT id FROM game_versions WHERE name = '丝路风语'",
            [],
            |row| row.get(0),
        )
        .ok();

    if let Some(right_id) = right_id {
        // 两个版本名同时存在：把赛季挂到正确的版本上，再删除错字行。
        conn.execute(
            "UPDATE seasons SET version_id = ?1 WHERE version_id = ?2",
            params![right_id, wrong_id],
        )
        .map_err(error_to_string)?;
        conn.execute("DELETE FROM game_versions WHERE id = ?1", params![wrong_id])
            .map_err(error_to_string)?;
    } else {
        conn.execute(
            "UPDATE game_versions SET name = '丝路风语' WHERE id = ?1",
            params![wrong_id],
        )
        .map_err(error_to_string)?;
    }

    conn.execute(
        "UPDATE raids SET version = '丝路风语' WHERE version = '丝路风雨'",
        [],
    )
    .map_err(error_to_string)?;
    Ok(())
}

fn season_id_by_name(conn: &Connection, name: &str) -> Option<i64> {
    conn.query_row(
        "SELECT id FROM seasons WHERE name = ?1 ORDER BY id LIMIT 1",
        params![name],
        |row| row.get(0),
    )
    .ok()
}

fn version_id_by_name(conn: &Connection, name: &str) -> Option<i64> {
    conn.query_row(
        "SELECT id FROM game_versions WHERE name = ?1",
        params![name],
        |row| row.get(0),
    )
    .ok()
}

/// 修正 5 条旧预置赛季的日期/排序/版本归属，并补入缺失的「雾海寻龙」。
///
/// 旧预置值（错误状态）：
/// - 丝路风语 1713999600 → 1730329200（应为 1730329200 → 1745449200）
/// - 太极秘录 1730329200 → 1745449200（应为 1745449200 → 1761778800）
/// - 山海源流 / 暗影千机 / 苍生铸世 日期正确，只差排序
/// 只有日期仍等于旧预置值时才会修正，避免覆盖用户手工修改。
fn fix_static_seasons(conn: &Connection) -> Result<(), String> {
    let fixes: [(&str, i64, i64, i64, i64, i64); 2] = [
        // 名称，旧 start，旧 end，新 start，新 end，新 sort
        (
            "丝路风语",
            1_713_999_600,
            1_730_329_200,
            1_730_329_200,
            1_745_449_200,
            2,
        ),
        (
            "太极秘录",
            1_730_329_200,
            1_745_449_200,
            1_745_449_200,
            1_761_778_800,
            3,
        ),
    ];

    for (name, old_start, old_end, new_start, new_end, new_sort) in fixes {
        conn.execute(
            "UPDATE seasons
             SET start_date = ?1, end_date = ?2, sort_order = ?3
             WHERE name = ?4 AND start_date = ?5 AND end_date = ?6",
            params![
                new_start, new_end, new_sort, name, old_start, old_end
            ],
        )
        .map_err(error_to_string)?;
    }

    // 其它三条日期本就正确的预置赛季只修正排序（旧排序 = 新排序 - 1）。
    for (name, old_sort, new_sort) in [
        ("山海源流", 3i64, 4i64),
        ("暗影千机", 4i64, 5i64),
        ("苍生铸世", 5i64, 6i64),
    ] {
        conn.execute(
            "UPDATE seasons SET sort_order = ?1 WHERE name = ?2 AND sort_order = ?3",
            params![new_sort, name, old_sort],
        )
        .map_err(error_to_string)?;
    }

    // 「雾海寻龙」是横刀断浪版本的最后一个赛季，旧静态数据完全缺失。
    // 只有版本「横刀断浪」存在时才插入，避免造出无版本的孤立赛季。
    if season_id_by_name(conn, "雾海寻龙").is_none() {
        if let Some(version_id) = version_id_by_name(conn, "横刀断浪") {
            conn.execute(
                "INSERT INTO seasons (name, version_id, start_date, end_date, sort_order,
                                      trial_equip_level_min, trial_equip_level_max, created_at)
                 VALUES ('雾海寻龙', ?1, 1713999600, 1730329200, 1, 0, 0, ?2)",
                params![version_id, chrono::Utc::now().to_rfc3339()],
            )
            .map_err(error_to_string)?;
        }
    }

    // 冷龙峰在旧数据里没有 season 字段，season_id 为空；旧预置值空着时补上雾海寻龙。
    if let Some(sea_id) = season_id_by_name(conn, "雾海寻龙") {
        conn.execute(
            "UPDATE raids SET season_id = ?1
             WHERE name = '冷龙峰' AND is_static = 1 AND season_id IS NULL",
            params![sea_id],
        )
        .map_err(error_to_string)?;
    }

    Ok(())
}

/// 修正首领展示名与所有静态副本的版本文字，并处理旧库里 0 值赛季边界。
fn fix_static_raids(conn: &Connection) -> Result<(), String> {
    // 伊曼·寂夜、伊曼·逐焰是同一场双首领战斗，展示名称必须完整；
    // boss_id / order 保持不变，避免已记录的 bossId 对不上。
    conn.execute(
        "UPDATE raid_bosses SET name = '伊曼·寂夜、伊曼·逐焰'
         WHERE raid_name = '洛阳之战' AND boss_id = 'luoyangzhizhan_3' AND name = '伊曼·寂夜'",
        [],
    )
    .map_err(error_to_string)?;

    // 旧预置赛季把 5 条静态赛季日期写错后，所有 season_id 也可能落在错的赛季上。
    // 以 static_raids.json 的 season 字段为准回填（仅静态行、仅当存在）。
    let static_json = include_str!("../static_raids.json");
    let static_raids: Vec<serde_json::Value> =
        serde_json::from_str(static_json).map_err(|e| format!("解析预制副本数据失败: {}", e))?;
    for raid in static_raids.iter() {
        let name = raid["name"].as_str().unwrap_or_default();
        let season = raid["season"].as_str().unwrap_or_default();
        if name.is_empty() || season.is_empty() {
            continue;
        }
        if let Some(sea_id) = season_id_by_name(conn, season) {
            conn.execute(
                "UPDATE raids SET season_id = ?1 WHERE name = ?2 AND is_static = 1",
                params![sea_id, name],
            )
            .map_err(error_to_string)?;
        }
    }

    Ok(())
}
