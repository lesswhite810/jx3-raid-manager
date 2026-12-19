use crate::db::migration::error_to_string;
use rusqlite::Connection;

/// V28 迁移：新增茗伊进度账本表 `mingyi_progress_ledger`。
///
/// 用途：茗伊秘境统计补齐副本 CD（`tmp/mingyi-cd-pending-design.md`）。
/// 每个作用域 `(role_id, canonical_raid_key, window_start)` 一行：
/// - `claimed_boss_ids_json`：茗伊报告的正面进度（同周期内只增不减）
/// - `pending_boss_ids_json`：当前活动待确认集合 R = M − (L ∪ H)
/// - `confirmed_boss_ids_json`：用户确认的进度（并入 CD 覆盖，不进财务统计）
/// - `handled_boss_ids_json`：用户忽略/拒绝/确认时取消勾选的 BOSS（同周期不复活）
/// - `state`：active / confirmed / rejected / withdrawn / expired
/// - `revision`：乐观锁，确认/忽略时前端必须携带看到过的版本号
///
/// 设计约束：茗伊进度候选绝不写入 `records` 表，财务/掉率/场次统计天然隔离。
///
/// 说明：本表原计划占用 V27，但 V27 已被主线用于修正预置版本/赛季数据，
/// 因此账本表顺延到 V28。
pub fn migrate(conn: &Connection) -> Result<(), String> {
    log::info!("========== V28 迁移开始 ==========");
    log::info!("V28 迁移：新增茗伊进度账本表 mingyi_progress_ledger");

    conn.execute(
        "CREATE TABLE IF NOT EXISTS mingyi_progress_ledger (
            id TEXT PRIMARY KEY,
            guid TEXT NOT NULL,
            role_id TEXT NOT NULL,
            account_id TEXT NOT NULL,
            role_name TEXT NOT NULL,
            map_id INTEGER NOT NULL,
            canonical_raid_key TEXT NOT NULL,
            raid_full_name TEXT NOT NULL,
            player_count INTEGER NOT NULL,
            difficulty TEXT NOT NULL,
            window_start INTEGER NOT NULL,
            window_end INTEGER NOT NULL,
            observed_at_sec INTEGER NOT NULL,
            observed_fingerprint TEXT NOT NULL,
            catalog_version INTEGER NOT NULL,
            claimed_boss_ids_json TEXT NOT NULL DEFAULT '[]',
            pending_boss_ids_json TEXT NOT NULL DEFAULT '[]',
            confirmed_boss_ids_json TEXT NOT NULL DEFAULT '[]',
            handled_boss_ids_json TEXT NOT NULL DEFAULT '[]',
            state TEXT NOT NULL DEFAULT 'active',
            revision INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            UNIQUE(role_id, canonical_raid_key, window_start)
        )",
        [],
    )
    .map_err(error_to_string)?;

    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_mingyi_progress_ledger_state \
         ON mingyi_progress_ledger(state, window_end)",
        [],
    )
    .map_err(error_to_string)?;

    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_mingyi_progress_ledger_role \
         ON mingyi_progress_ledger(account_id, role_id, canonical_raid_key)",
        [],
    )
    .map_err(error_to_string)?;

    log::info!("========== V28 迁移完成 ==========");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    #[test]
    fn v28_creates_ledger_table_idempotently() {
        let conn = Connection::open_in_memory().expect("应创建内存数据库");
        migrate(&conn).expect("V28 迁移应成功");

        let has_table: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='mingyi_progress_ledger'",
                [],
                |row| row.get(0),
            )
            .expect("应查询到账本表");
        assert_eq!(has_table, 1, "V28 应创建 mingyi_progress_ledger 表");

        // 幂等：重复执行不报错
        migrate(&conn).expect("重复 V28 迁移应幂等成功");

        // 唯一约束生效：同作用域插入两行必须失败
        let now = "2026-12-19T00:00:00+08:00";
        let insert = |id: &str| {
            conn.execute(
                "INSERT INTO mingyi_progress_ledger
                 (id, guid, role_id, account_id, role_name, map_id, canonical_raid_key,
                  raid_full_name, player_count, difficulty, window_start, window_end,
                  observed_at_sec, observed_fingerprint, catalog_version,
                  claimed_boss_ids_json, pending_boss_ids_json, confirmed_boss_ids_json,
                  handled_boss_ids_json, state, revision, created_at, updated_at)
                 VALUES (?1, 'g1', 'r1', 'a1', '角色', 828, '洛阳之战', '10人普通洛阳之战',
                  10, '普通', 100, 200, 100, 'fp', 1, '[]', '[]', '[]', '[]', 'active', 1, ?2, ?2)",
                params![id, now],
            )
        };
        insert("row-1").expect("第一行应插入成功");
        let duplicate = insert("row-2");
        assert!(duplicate.is_err(), "同作用域第二行应触发唯一约束");

        for index in [
            "idx_mingyi_progress_ledger_state",
            "idx_mingyi_progress_ledger_role",
        ] {
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name=?1",
                    params![index],
                    |row| row.get(0),
                )
                .expect("应查询索引");
            assert_eq!(exists, 1, "V28 应创建索引 {}", index);
        }
    }
}
