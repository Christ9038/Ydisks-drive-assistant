//! 数据库前后兼容：用户可能装回旧版，旧版要能打开新版用过的数据库。
//!
//! 约定是“只加不改”：新版只增加表和字段。旧版打开更新的数据库时不看版本号高多少，
//! 只检查自己要用的表和字段在不在，多出来的一律不管。规则由 [`compare_with_release`] 在测试里把关。

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;

use crate::error::{backend_error, fail_with, BackendClientError};

/// 数据库缺少本版本需要的表或字段（由更新的版本创建）时的错误码。
pub const TOO_NEW_CODE: i32 = -8;

/// 迁移函数：把任意旧版本（含空库）升级到本版本的结构。
pub type Migrate = fn(&Connection) -> Result<(), BackendClientError>;

/// 迁移并确认结构可用：数据库版本高于 `current` 时，对照本版本的标准结构检查需要的表和字段都在。
/// 缺少时返回 [`TOO_NEW_CODE`] 错误，不改动数据库。
pub fn migrate_checked(
    conn: &Connection,
    stage: &str,
    current: u32,
    migrate: Migrate,
) -> Result<(), BackendClientError> {
    let version: u32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(fail_with(stage, -7, "读取数据库版本失败："))?;
    if version > current {
        let missing = missing_columns(conn, migrate)
            .map_err(fail_with(stage, -7, "检查数据库结构失败："))?;
        if !missing.is_empty() {
            tracing::error!(version, current, ?missing, "数据库由更新的版本创建，缺少本版本需要的字段");
            return Err(backend_error(
                stage,
                TOO_NEW_CODE,
                "本机数据由更新的版本创建，这个版本打不开。请安装新版，数据没有改动。",
            ));
        }
        tracing::info!(version, current, "数据库来自更新的版本，本版本需要的字段齐全，直接使用");
    }
    // 版本更高时各步迁移都会跳过，只剩逐连接的设置（如外键约束）。
    migrate(conn)
}

/// 本版本需要、但 `conn` 里没有的表和字段（`表.字段`）。
fn missing_columns(conn: &Connection, migrate: Migrate) -> Result<Vec<String>, BackendClientError> {
    let wanted = Connection::open_in_memory().map_err(fail_with("db", -7, ""))?;
    migrate(&wanted)?;
    let wanted = describe(&wanted).map_err(fail_with("db", -7, ""))?;
    let actual = describe(conn).map_err(fail_with("db", -7, ""))?;
    Ok(wanted
        .into_keys()
        .filter(|column| !actual.contains_key(column))
        .collect())
}

/// 全部字段：`表.字段` → 定义。
fn describe(conn: &Connection) -> rusqlite::Result<BTreeMap<String, String>> {
    conn.prepare(
        "SELECT m.name || '.' || c.name,
                c.type || CASE WHEN c.\"notnull\" THEN ' NOT NULL' ELSE '' END
                       || CASE WHEN c.dflt_value IS NULL THEN '' ELSE ' DEFAULT ' || c.dflt_value END
                       || CASE WHEN c.pk > 0 THEN ' PRIMARY KEY ' || c.pk ELSE '' END
         FROM sqlite_master m JOIN pragma_table_info(m.name) c
         WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%'",
    )?
    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
    .collect()
}

/// 唯一约束与触发器：都可能让旧版的写入失败，已发布的表上不能新增。
fn write_guards(conn: &Connection) -> rusqlite::Result<BTreeSet<String>> {
    conn.prepare(
        "SELECT m.name || ' UNIQUE(' || (SELECT group_concat(name) FROM pragma_index_info(i.name)) || ')'
         FROM sqlite_master m JOIN pragma_index_list(m.name) i
         WHERE m.type = 'table' AND i.\"unique\" = 1 AND i.origin <> 'pk'
         UNION SELECT tbl_name || ' TRIGGER ' || name FROM sqlite_master WHERE type = 'trigger'",
    )?
    .query_map([], |row| row.get(0))?
    .collect()
}

/// 结构快照：每行一个字段或约束，存进仓库作为“已发布的结构”。
pub fn snapshot(conn: &Connection) -> rusqlite::Result<String> {
    let columns = describe(conn)?.into_iter().map(|(name, definition)| format!("{name} {definition}"));
    let lines: Vec<String> = columns.chain(write_guards(conn)?).collect();
    Ok(lines.join("\n") + "\n")
}

/// 对照已发布的结构检查“只加不改”，返回违反规则的地方（空表示通过）：
/// 已发布的字段与约束必须原样保留；已发布的表上，新字段须允许为空或有默认值，且不能新增唯一约束或触发器。
pub fn compare_with_release(released: &str, conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let current = snapshot(conn)?;
    let old: BTreeSet<&str> = released.lines().collect();
    let new: BTreeSet<&str> = current.lines().collect();
    let table = |line: &str| line.split(['.', ' ']).next().unwrap_or_default().to_string();
    let old_tables: BTreeSet<String> = old.iter().map(|line| table(line)).collect();
    let mut problems: Vec<String> = old
        .difference(&new)
        .map(|line| format!("已发布的结构被删除或修改：{line}"))
        .collect();
    for line in new.difference(&old).filter(|line| old_tables.contains(&table(line))) {
        let guard = line.contains(" UNIQUE(") || line.contains(" TRIGGER ");
        let required = line.contains(" NOT NULL") && !line.contains(" DEFAULT ");
        if guard || required || line.contains(" PRIMARY KEY ") {
            problems.push(format!("旧版写入会失败：{line}"));
        }
    }
    Ok(problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(conn: &Connection) -> Result<(), BackendClientError> {
        let version: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
        if version < 1 {
            conn.execute_batch("CREATE TABLE a (id INTEGER PRIMARY KEY, name TEXT NOT NULL); PRAGMA user_version = 1;")
                .map_err(fail_with("db", -7, ""))?;
        }
        Ok(())
    }

    fn with(sql: &str) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(sql).unwrap();
        conn
    }

    #[test]
    fn newer_database_opens_when_needed_columns_exist() {
        let conn = with(
            "CREATE TABLE a (id INTEGER PRIMARY KEY, name TEXT NOT NULL, extra TEXT); CREATE TABLE b (x);
             INSERT INTO a (name, extra) VALUES ('甲', '新数据'); PRAGMA user_version = 9;",
        );
        migrate_checked(&conn, "db", 1, sample).unwrap();
        // 版本号与新字段的数据原样保留。
        let kept: (u32, String) = conn
            .query_row("SELECT (SELECT user_version FROM pragma_user_version), extra FROM a", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((9, "新数据".to_string()), kept);
    }

    #[test]
    fn newer_database_missing_a_column_or_table_is_refused_untouched() {
        for sql in ["CREATE TABLE a (id INTEGER PRIMARY KEY);", "CREATE TABLE b (x);"] {
            let conn = with(&format!("{sql} PRAGMA user_version = 9;"));
            let before = snapshot(&conn).unwrap();
            let error = migrate_checked(&conn, "pro_db", 1, sample).unwrap_err();
            assert_eq!(("pro_db", TOO_NEW_CODE), (error.stage.as_str(), error.code));
            assert!(error.message.contains("请安装新版"));
            assert_eq!(before, snapshot(&conn).unwrap());
        }
    }

    #[test]
    fn older_and_empty_databases_migrate_as_usual() {
        let conn = with("");
        migrate_checked(&conn, "db", 1, sample).unwrap();
        migrate_checked(&conn, "db", 1, sample).unwrap();
        assert_eq!("a.id INTEGER PRIMARY KEY 1\na.name TEXT NOT NULL\n", snapshot(&conn).unwrap());
    }

    #[test]
    fn release_comparison_allows_only_additions_old_versions_can_live_with() {
        let released = "a.id INTEGER PRIMARY KEY 1\na.name TEXT NOT NULL\n";
        let check = |sql: &str| compare_with_release(released, &with(sql)).unwrap();
        let ok = "CREATE TABLE a (id INTEGER PRIMARY KEY, name TEXT NOT NULL, x TEXT, y TEXT NOT NULL DEFAULT '');
                  CREATE TABLE b (k TEXT NOT NULL UNIQUE);";
        assert_eq!(Vec::<String>::new(), check(ok));
        for (sql, hint) in [
            ("CREATE TABLE a (id INTEGER PRIMARY KEY);", "a.name TEXT NOT NULL"),
            ("CREATE TABLE a (id INTEGER PRIMARY KEY, name INTEGER NOT NULL);", "被删除或修改"),
            ("CREATE TABLE a (id INTEGER PRIMARY KEY, name TEXT NOT NULL, x TEXT NOT NULL);", "a.x TEXT NOT NULL"),
            ("CREATE TABLE a (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);", "a UNIQUE(name)"),
            ("CREATE TABLE a (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
              CREATE TRIGGER t AFTER INSERT ON a BEGIN SELECT 1; END;", "a TRIGGER t"),
        ] {
            let problems = check(sql);
            assert!(problems.iter().any(|p| p.contains(hint)), "{sql} → {problems:?}");
        }
    }
}
