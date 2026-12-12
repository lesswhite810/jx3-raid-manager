use crate::db::migration::error_to_string;
use rusqlite::types::Value;
use rusqlite::{params, Connection};

/// V26 迁移：roles 增加茗伊 uid 列、合并重复角色并加唯一约束。
///
/// - `mingyi_uid` 保存角色快照 guid（茗伊 uid）：绑定角色实体，改名不变，
///   用于同名/跨账号时精确识别角色，取代每轮运行时按名字推断。
/// - 同一账号同一区服不应存在同名角色，历史重复导入产生的多余行会在这里
///   按「最近更新优先」合并：保留一行，子表引用（战绩、可见性、试炼、百战）
///   全部迁移到幸存行后删除重复行。
/// - 合并完成后建立 `(account_id, name, server)` 唯一索引，从结构上阻止再次出现。
/// - 不回填 `mingyi_uid` 数据：回填需要游戏目录与茗伊快照，而迁移必须能在未配置
///   游戏目录时成功；回填由角色分析/导入入口幂等执行。
pub fn migrate(conn: &Connection) -> Result<(), String> {
    log::info!("========== V26 迁移开始 ==========");
    log::info!("V26 迁移：roles 增加 mingyi_uid 列，合并重复角色并加唯一约束");

    add_column_if_missing(conn, "roles", "mingyi_uid", "TEXT")?;

    if table_exists(conn, "roles")? {
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_roles_mingyi_uid ON roles(mingyi_uid)",
            [],
        )
        .map_err(error_to_string)?;

        let merged = merge_duplicate_roles(conn)?;
        if merged > 0 {
            log::info!("V26 迁移：已合并 {} 组重复角色", merged);
        }

        conn.execute(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_roles_account_name_server \
             ON roles(account_id, name, server)",
            [],
        )
        .map_err(error_to_string)?;
    }

    log::info!("========== V26 迁移完成 ==========");
    Ok(())
}

/// 合并同一账号、同一区服下的同名角色行，返回合并的组数。
///
/// 幸存行取最近更新的一条；缺失的字段（uid/门派/心法/装分/等级）从同组其他行补全，
/// 子表引用统一迁到幸存行后再删除重复行。
fn merge_duplicate_roles(conn: &Connection) -> Result<usize, String> {
    let groups: Vec<(String, String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT account_id, name, server FROM roles \
                 GROUP BY account_id, name, server HAVING COUNT(*) > 1",
            )
            .map_err(error_to_string)?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .map_err(error_to_string)?;
        rows.filter_map(|row| row.ok()).collect()
    };
    if groups.is_empty() {
        return Ok(0);
    }

    let order_by = if column_exists(conn, "roles", "updated_at")? {
        "IFNULL(updated_at, '') DESC, id DESC"
    } else {
        "id DESC"
    };

    let columns: Vec<String> = role_columns(conn)?;
    let merge_fields: Vec<&str> = ["mingyi_uid", "sect", "martial", "equipment_score", "level"]
        .into_iter()
        .filter(|column| columns.iter().any(|existing| existing == column))
        .collect();

    let mut merged = 0;
    for (account_id, name, server) in groups {
        let survivor: String = conn
            .query_row(
                &format!(
                    "SELECT id FROM roles WHERE account_id = ?1 AND name = ?2 AND server = ?3 \
                     ORDER BY {} LIMIT 1",
                    order_by
                ),
                params![account_id, name, server],
                |row| row.get(0),
            )
            .map_err(error_to_string)?;

        // 用同组中最近的非空值补全幸存行的空字段，避免最新行恰好是空值
        for field in &merge_fields {
            let value: Option<Value> = conn
                .query_row(
                    &format!(
                        "SELECT {field} FROM roles WHERE account_id = ?1 AND name = ?2 AND server = ?3 \
                         AND {field} IS NOT NULL ORDER BY {} LIMIT 1",
                        order_by
                    ),
                    params![account_id, name, server],
                    |row| row.get(0),
                )
                .ok();
            if let Some(value) = value {
                conn.execute(
                    &format!("UPDATE roles SET {field} = ?1 WHERE id = ?2"),
                    params![value, survivor],
                )
                .map_err(error_to_string)?;
            }
        }

        let duplicate_ids: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id FROM roles WHERE account_id = ?1 AND name = ?2 AND server = ?3 \
                     AND id <> ?4",
                )
                .map_err(error_to_string)?;
            let rows = stmt
                .query_map(params![account_id, name, server, survivor], |row| {
                    row.get(0)
                })
                .map_err(error_to_string)?;
            rows.filter_map(|row| row.ok()).collect()
        };

        for duplicate_id in duplicate_ids {
            reassign_role_references(conn, &survivor, &duplicate_id)?;
            conn.execute("DELETE FROM roles WHERE id = ?1", params![duplicate_id])
                .map_err(error_to_string)?;
        }
        merged += 1;
    }

    Ok(merged)
}

/// 把引用了待删除角色行的子表数据迁移到幸存行
///
/// 可见性表带 `UNIQUE(role_id, ...)`：迁移冲突时保留幸存行已有设置，
/// 丢弃重复行上的冲突项（`UPDATE OR IGNORE` 后残留行再删除）。
fn reassign_role_references(
    conn: &Connection,
    survivor: &str,
    duplicate: &str,
) -> Result<(), String> {
    for table in ["records", "trial_records", "baizhan_records"] {
        if !table_exists(conn, table)? {
            continue;
        }
        conn.execute(
            &format!("UPDATE {table} SET role_id = ?1 WHERE role_id = ?2"),
            params![survivor, duplicate],
        )
        .map_err(error_to_string)?;
    }

    for table in ["role_instance_visibility", "raid_role_visibility"] {
        if !table_exists(conn, table)? {
            continue;
        }
        conn.execute(
            &format!("UPDATE OR IGNORE {table} SET role_id = ?1 WHERE role_id = ?2"),
            params![survivor, duplicate],
        )
        .map_err(error_to_string)?;
        conn.execute(
            &format!("DELETE FROM {table} WHERE role_id = ?1"),
            params![duplicate],
        )
        .map_err(error_to_string)?;
    }

    Ok(())
}

fn role_columns(conn: &Connection) -> Result<Vec<String>, String> {
    table_columns(conn, "roles")
}

fn table_columns(conn: &Connection, table: &str) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(error_to_string)?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(error_to_string)?
        .filter_map(|row| row.ok())
        .collect();
    Ok(columns)
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool, String> {
    if !table_exists(conn, table)? {
        return Ok(false);
    }
    Ok(table_columns(conn, table)?
        .iter()
        .any(|name| name == column))
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool, String> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table],
            |row| row.get(0),
        )
        .map_err(error_to_string)?;
    Ok(count > 0)
}

fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    column_type: &str,
) -> Result<(), String> {
    if !table_exists(conn, table)? {
        log::info!("V26 迁移：表 {table} 不存在，跳过（建表时按最新结构创建）");
        return Ok(());
    }

    if column_exists(conn, table, column)? {
        log::info!("V26 迁移：{table}.{column} 列已存在，跳过");
        return Ok(());
    }

    log::info!("V26 迁移：为 {table} 添加 {column} 列");
    conn.execute(
        &format!("ALTER TABLE {table} ADD COLUMN {column} {column_type}"),
        [],
    )
    .map_err(error_to_string)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_v26_migrate_adds_column_and_index_idempotently() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE roles (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                name TEXT NOT NULL,
                server TEXT,
                region TEXT,
                sect TEXT,
                martial TEXT,
                equipment_score INTEGER,
                disabled INTEGER DEFAULT 0,
                level INTEGER,
                created_at TEXT,
                updated_at TEXT
            );",
        )
        .unwrap();

        migrate(&conn).expect("V26 迁移应成功");

        let has_column: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('roles') WHERE name = 'mingyi_uid'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_column, 1, "roles 应有 mingyi_uid 列");

        for index in ["idx_roles_mingyi_uid", "idx_roles_account_name_server"] {
            let has_index: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    [index],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(has_index, 1, "应创建 {index} 索引");
        }

        // 历史行不要求回填，列值保持 NULL
        conn.execute(
            "INSERT INTO roles (id, account_id, name) VALUES ('r1', 'a1', '戏鲤')",
            [],
        )
        .unwrap();
        let uid_is_null: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM roles WHERE id = 'r1' AND mingyi_uid IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(uid_is_null, 1, "历史行的 mingyi_uid 应为 NULL");

        // 幂等：重复执行不应报错
        migrate(&conn).expect("V26 迁移应幂等");
    }

    #[test]
    fn test_v26_migrate_merges_duplicate_roles() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE roles (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                name TEXT NOT NULL,
                server TEXT NOT NULL,
                region TEXT,
                sect TEXT,
                martial TEXT,
                equipment_score INTEGER,
                disabled INTEGER DEFAULT 0,
                level INTEGER,
                created_at TEXT,
                updated_at TEXT
            );
            CREATE TABLE records (id TEXT PRIMARY KEY, role_id TEXT, role_name TEXT);
            CREATE TABLE trial_records (id TEXT PRIMARY KEY, role_id TEXT);
            CREATE TABLE baizhan_records (id TEXT PRIMARY KEY, role_id TEXT);
            CREATE TABLE role_instance_visibility (
                id TEXT PRIMARY KEY,
                role_id TEXT NOT NULL,
                instance_type_id INTEGER NOT NULL,
                visible INTEGER DEFAULT 1,
                UNIQUE(role_id, instance_type_id)
            );
            INSERT INTO roles (id, account_id, name, server, sect, updated_at) VALUES
                ('old', 'a1', '十三姨太', '梦江南', '五毒', '2026-01-01 00:00:00'),
                ('new', 'a1', '十三姨太', '梦江南', NULL, '2026-01-02 00:00:00'),
                ('other', 'a1', '阿胎', '梦江南', '万花', '2026-01-02 00:00:00');
            INSERT INTO records (id, role_id, role_name) VALUES ('rec1', 'old', '十三姨太');
            INSERT INTO records (id, role_id, role_name) VALUES ('rec2', 'new', '十三姨太');
            INSERT INTO trial_records (id, role_id) VALUES ('t1', 'old');
            INSERT INTO baizhan_records (id, role_id) VALUES ('b1', 'new');
            INSERT INTO role_instance_visibility (id, role_id, instance_type_id, visible) VALUES
                ('v1', 'old', 1, 1),
                ('v2', 'old', 2, 1),
                ('v3', 'new', 1, 0);",
        )
        .unwrap();

        migrate(&conn).expect("V26 迁移应成功合并重复角色");

        let remaining: Vec<String> = {
            let mut stmt = conn.prepare("SELECT id FROM roles ORDER BY id").unwrap();
            let rows = stmt.query_map([], |row| row.get(0)).unwrap();
            rows.filter_map(|row| row.ok()).collect()
        };
        assert_eq!(
            remaining,
            vec!["new", "other"],
            "应只保留最近更新的重复角色"
        );

        // 空字段从旧行补全
        let sect: Option<String> = conn
            .query_row("SELECT sect FROM roles WHERE id = 'new'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(sect.as_deref(), Some("五毒"));

        // 子表引用全部迁到幸存行
        for id in ["rec1", "rec2"] {
            let role_id: String = conn
                .query_row("SELECT role_id FROM records WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(role_id, "new", "{id} 应迁到幸存行");
        }
        let trial_role: String = conn
            .query_row(
                "SELECT role_id FROM trial_records WHERE id = 't1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(trial_role, "new");

        let visibility: Vec<(String, i64)> = {
            let mut stmt = conn
                .prepare("SELECT id, visible FROM role_instance_visibility WHERE role_id = 'new' ORDER BY id")
                .unwrap();
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap();
            rows.filter_map(|row| row.ok()).collect()
        };
        assert_eq!(
            visibility,
            vec![("v2".to_string(), 1), ("v3".to_string(), 0)],
            "冲突项保留幸存行设置并丢弃重复项，非冲突项迁入"
        );

        // 唯一索引生效：同账号同区服同名不能再写入重复行
        let duplicate = conn.execute(
            "INSERT INTO roles (id, account_id, name, server) VALUES ('dup', 'a1', '十三姨太', '梦江南')",
            [],
        );
        assert!(duplicate.is_err(), "唯一索引应阻止重复角色");

        // 幂等
        migrate(&conn).expect("V26 迁移应幂等");
    }

    #[test]
    fn test_v26_migrate_skips_missing_roles_table() {
        let conn = Connection::open_in_memory().unwrap();
        // roles 表不存在：迁移不应失败（建表路径会按最新结构创建）。
        migrate(&conn).expect("V26 迁移在无 roles 表的库上应成功");
    }
}
