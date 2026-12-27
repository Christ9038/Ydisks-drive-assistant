//! SQLite 数据库：连接管理、迁移与仓储入口。
//!
//! 连接由 `Arc<Mutex<Connection>>` 包裹作为 Tauri 托管状态。命令内克隆 Arc 后
//! 通过 `tauri::async_runtime::spawn_blocking` 调用同步仓储函数，避免阻塞异步运行时。

pub mod account_repo;
pub mod batch_repo;
pub mod compat;
pub mod models;
pub mod proxy_repo;
pub mod schema;
pub mod settings_repo;

use std::sync::{Arc, Mutex};

use crate::error::{backend_error, BackendClientError};
use crate::state::CoreState;
use rusqlite::Connection;

/// 托管数据库状态：共享连接 + 互斥锁。
#[derive(Clone)]
pub struct DbState(pub Arc<Mutex<Connection>>);

impl DbState {
    /// 打开（或创建）指定路径的数据库并执行迁移。
    pub fn open(path: &std::path::Path) -> Result<Self, BackendClientError> {
        let conn = Connection::open(path)
            .map_err(crate::error::fail_with("db", -7, "打开数据库失败："))?;
        compat::migrate_checked(&conn, "db", schema::CURRENT_VERSION, migrate)?;
        let conn = Arc::new(Mutex::new(conn));
        // 迅雷刷新令牌后要写回这里。
        crate::providers::xunlei::register_database(&conn);
        Ok(DbState(conn))
    }
}

/// 执行迁移：基于 PRAGMA `user_version`。
pub fn migrate(conn: &Connection) -> Result<(), BackendClientError> {
    let current: u32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(crate::error::fail_with("db", -7, "读取数据库版本失败："))?;
    if current < 1 {
        conn.execute_batch(schema::SCHEMA_V1)
            .map_err(crate::error::fail_with("db", -7, "初始化数据库失败："))?;
        conn.execute_batch("PRAGMA user_version = 1")
            .map_err(crate::error::fail_with("db", -7, "写入数据库版本失败："))?;
        tracing::info!("数据库已迁移到版本 1");
    }
    if current < 2 {
        conn.execute_batch(schema::SCHEMA_V2)
            .map_err(crate::error::fail_with("db", -7, "迁移业务设置失败："))?;
        conn.execute_batch("PRAGMA user_version = 2")
            .map_err(crate::error::fail_with("db", -7, "写入数据库版本失败："))?;
        tracing::info!("数据库已迁移到版本 2");
    }
    if current < 3 {
        conn.execute_batch(schema::SCHEMA_V3)
            .map_err(crate::error::fail_with("db", -7, "迁移网络方式失败："))?;
        conn.execute_batch("PRAGMA user_version = 3")
            .map_err(crate::error::fail_with("db", -7, "写入数据库版本失败："))?;
        tracing::info!("数据库已迁移到版本 3");
    }
    if current < 4 {
        conn.execute_batch(schema::SCHEMA_V4)
            .map_err(crate::error::fail_with("db", -7, "迁移批次附加数据失败："))?;
        conn.execute_batch("PRAGMA user_version = 4")
            .map_err(crate::error::fail_with("db", -7, "写入数据库版本失败："))?;
        tracing::info!("数据库已迁移到版本 4");
    }
    Ok(())
}

/// 在阻塞任务中安全访问 SQLite，供命令层和登录事件处理共享。
pub async fn with_connection<F, T>(
    app: &impl CoreState,
    stage: &str,
    f: F,
) -> Result<T, BackendClientError>
where
    F: FnOnce(&mut Connection) -> Result<T, BackendClientError> + Send + 'static,
    T: Send + 'static,
{
    let stage = stage.to_string();
    let db = db(app)?;
    spawn_blocking(move || {
        let mut conn = db
            .lock()
            .map_err(crate::error::fail_plain(&stage, -7, "数据库锁定失败"))?;
        f(&mut conn)
    })
    .await
    .map_err(crate::error::fail_with("db", -7, "数据库任务失败："))?
}

/// 把数据库里的平台字符串转换为 [`Provider`]；未知值返回 `provider` 错误。
pub fn provider_from_db(value: &str) -> Result<crate::types::Provider, BackendClientError> {
    use crate::types::Provider;
    match value {
        "quark" => Ok(Provider::Quark),
        "baidu" => Ok(Provider::Baidu),
        "xunlei" => Ok(Provider::Xunlei),
        _ => Err(backend_error("provider", -3, "账号平台无效")),
    }
}

/// 读取账号的平台与登录凭证（Cookie / 迅雷凭证串）。凭证只在 Rust 侧流转，不返回给前端。
/// 账号不存在返回 `db` 错误；凭证为空返回 `auth`（1002）错误，提示重新登录。
pub async fn load_account_credential(
    app: &impl CoreState,
    account_id: String,
) -> Result<(crate::types::Provider, String), BackendClientError> {
    let account = with_connection(app, "db", move |conn| {
        account_repo::find_account(conn, &account_id)?
            .ok_or_else(|| backend_error("db", -3, "账号不存在"))
    })
    .await?;
    let provider = provider_from_db(&account.provider)?;
    let credential = account
        .credential
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| backend_error("auth", 1002, "账号缺少登录态，请重新登录"))?;
    Ok((provider, credential))
}

/// 读取账号的网络方式（直连 / 代理）。代理地址只在 Rust 侧流转。
/// 下游命令用 `http::network::with_network(load_account_network(..).await?, async { .. })` 包住网盘请求。
pub async fn load_account_network(
    app: &impl CoreState,
    account_id: String,
) -> Result<crate::http::network::NetworkConfig, BackendClientError> {
    with_connection(app, "db", move |conn| {
        proxy_repo::load_account_network(conn, &account_id)
    })
    .await
}

/// 将登录结果中的敏感凭证直接写入 SQLite，不经过前端状态。
pub async fn save_login_result(
    app: &impl CoreState,
    account_id: String,
    credential: String,
    login_name: String,
) -> Result<(), BackendClientError> {
    let scope = crate::http::client::request_scope();
    with_connection(app, "db", move |conn| {
        // 检测登录期间别的任务可能已经换过迅雷令牌：以最新的为准。
        let credential = crate::providers::xunlei::latest_for_storage(&scope, credential)?;
        account_repo::save_account_credential(conn, &account_id, &credential, &login_name)
    })
    .await
}

/// 只更新账号凭证（不改登录名与状态）；下游在官方窗口里刷新 Cookie 后用它写回。
pub async fn update_account_credential(
    app: &impl CoreState,
    account_id: String,
    credential: String,
) -> Result<(), BackendClientError> {
    with_connection(app, "db", move |conn| {
        account_repo::update_account_credential(conn, &account_id, &credential)
    })
    .await
}

/// 在数据目录打开数据库（`ydisks.db`），迁移旧版转存间隔到运行配置，并收紧文件权限。
pub fn open_data_dir(
    data_dir: &std::path::Path,
    config: &crate::runtime_config::RuntimeConfigState,
) -> Result<DbState, BackendClientError> {
    std::fs::create_dir_all(data_dir)
        .map_err(crate::error::fail_with("db", -7, "创建数据目录失败："))?;
    let db_path = data_dir.join("ydisks.db");
    tracing::info!(?db_path, "初始化数据库");
    let state = DbState::open(&db_path)?;
    {
        let conn = state
            .0
            .lock()
            .map_err(crate::error::fail_plain("db", -7, "数据库锁定失败"))?;
        if let Some(intervals) = settings_repo::take_legacy_transfer_intervals(&conn)? {
            config.save_and_reload(|config| config.transfer_intervals = intervals)?;
            tracing::info!("旧版数据库转存间隔已迁移到运行配置文件");
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o600))
            .map_err(crate::error::fail_with("db", -7, "限制数据库文件权限失败："))?;
    }
    Ok(state)
}

/// 在 Tauri `setup` 中初始化数据库并注入为托管状态。
#[cfg(feature = "tauri")]
pub fn init_db(app: &tauri::AppHandle) -> Result<(), BackendClientError> {
    use tauri::Manager;
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(crate::error::fail_with("db", -7, "获取数据目录失败："))?;
    let config = crate::runtime_config::state(app)?;
    let state = open_data_dir(&data_dir, &config)?;
    app.manage(state);
    Ok(())
}

/// 在阻塞线程池执行同步任务：桌面端走 Tauri 异步运行时，服务端走 tokio。
#[cfg(feature = "tauri")]
async fn spawn_blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())
}

/// 在阻塞线程池执行同步任务：桌面端走 Tauri 异步运行时，服务端走 tokio。
#[cfg(not(feature = "tauri"))]
async fn spawn_blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())
}

/// 克隆一份共享连接句柄，供 `spawn_blocking` 任务持锁使用。
pub fn db(app: &impl CoreState) -> Result<Arc<Mutex<Connection>>, BackendClientError> {
    app.db_state()
        .map(|state| state.0)
        .ok_or(backend_error("db", -7, "数据库未初始化"))
}

#[cfg(test)]
mod migration_tests {
    use super::*;

    #[test]
    fn v1_database_migrates_to_latest_without_losing_accounts() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(schema::SCHEMA_V1).unwrap();
        conn.execute_batch("PRAGMA user_version = 1").unwrap();
        conn.execute(
            "INSERT INTO provider_accounts (id,provider,display_name,status,login_name,purpose,last_checked,credential,created_at,updated_at)
             VALUES ('q1','quark','主号','connected','u','','-','secret','now','now')",
            [],
        ).unwrap();
        migrate(&conn).unwrap();
        let version: u32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 4);
        assert_eq!(
            account_repo::find_account(&conn, "q1")
                .unwrap()
                .unwrap()
                .credential
                .as_deref(),
            Some("secret")
        );
        assert!(!settings_repo::has_api_key(&conn).unwrap());
    }

    /// 旧版要能打开新版用过的数据库：已发布的结构只加不改。
    /// 当前结构每次都写到 `src-tauri/target/schema-lite.txt`；发版后用它覆盖 `released_schema.txt`。
    #[test]
    fn schema_only_grows_since_the_last_release() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("schema-lite.txt"), compat::snapshot(&conn).unwrap()).unwrap();
        let problems = compat::compare_with_release(include_str!("released_schema.txt"), &conn).unwrap();
        assert!(problems.is_empty(), "{problems:#?}");
    }

    #[test]
    fn current_version_matches_the_last_migration() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        let version: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(schema::CURRENT_VERSION, version);
    }

    #[test]
    fn provider_from_db_should_map_known_platforms_only() {
        use crate::types::Provider;
        assert_eq!(Provider::Quark, provider_from_db("quark").unwrap());
        assert_eq!(Provider::Baidu, provider_from_db("baidu").unwrap());
        assert_eq!(Provider::Xunlei, provider_from_db("xunlei").unwrap());
        assert_eq!("provider", provider_from_db("aliyun").unwrap_err().stage);
    }
}

/// live 测试支持：从桌面应用已持久化的 SQLite 中读取已登录账号的 credential，
/// 让 `cargo test -- --ignored` 无需手动复制 cookie 即可直接复用本机已登录态。
#[cfg(all(test, feature = "live-tests"))]
pub(crate) mod testdb {
    use rusqlite::Connection;
    use std::path::PathBuf;

    /// 应用 bundle identifier，与 `tauri.conf.json` 保持一致。
    const APP_IDENTIFIER: &str = "com.ydisks.transfer-assistant";

    /// 解析应用数据库路径：优先读 `YDISKS_DB_PATH` 环境变量，否则按平台数据目录拼接。
    ///
    /// macOS = `~/Library/Application Support/com.ydisks.transfer-assistant/ydisks.db`，
    /// Windows = `%APPDATA%\com.ydisks.transfer-assistant\ydisks.db`，
    /// Linux = `~/.local/share/com.ydisks.transfer-assistant/ydisks.db`，与 Tauri `app_data_dir` 一致。
    pub fn app_db_path() -> Option<PathBuf> {
        if let Ok(custom) = std::env::var("YDISKS_DB_PATH") {
            let path = PathBuf::from(custom);
            return if path.exists() { Some(path) } else { None };
        }
        dirs::data_dir().map(|base| base.join(APP_IDENTIFIER).join("ydisks.db"))
    }

    /// 读取指定平台首个 `connected` 且非空 credential 的账号凭证（cookie/token）。
    /// DB 不存在或无符合条件的账号时返回 `None`。
    pub fn read_connected_credential(provider: &str) -> Option<String> {
        let path = app_db_path()?;
        let conn = Connection::open(path).ok()?;
        let mut stmt = conn
            .prepare(
                "SELECT credential FROM provider_accounts
                 WHERE provider = ?1 AND status = 'connected'
                   AND credential IS NOT NULL AND credential <> ''
                 ORDER BY updated_at DESC LIMIT 1",
            )
            .ok()?;
        let cred: Option<Option<String>> = stmt
            .query_row([provider], |row| row.get::<_, Option<String>>(0))
            .ok();
        cred.flatten().filter(|c| !c.is_empty())
    }
}
