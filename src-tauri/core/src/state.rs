//! 核心状态句柄：把"数据库 + 运行配置"从 Tauri 的 `AppHandle` 里解耦出来。
//!
//! 业务函数接收 `&impl CoreState`：桌面端传 `&AppHandle`（状态由 Tauri 托管），
//! 无界面的服务端传 [`Core`]。两者行为一致，调用方无需关心状态放在哪里。

use std::path::Path;

use crate::db::DbState;
use crate::error::BackendClientError;
use crate::rate_limit::TransferRateLimiter;
use crate::runtime_config::{RuntimeConfigState, CONFIG_FILE_NAME};

/// 后台凭证来源：把「当前用哪种凭证调用 Ydisks 后台」交给宿主决定。
/// Lite 默认读取本地保存的 API Key；Pro 服务提供账户会话（自动刷新的 Bearer）。
pub trait CredentialSource: Send + Sync {
    /// 取当前可用的凭证；未登录 / 未配置时返回错误。
    fn auth(
        &self,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<crate::backend::client::OwnedAuth, BackendClientError>,
                > + Send
                + '_,
        >,
    >;

    /// 当前是否已有凭证（不访问网络）；界面据此显示「已连接」。默认认为已配置。
    fn is_configured(&self) -> bool {
        true
    }
}

/// 能提供核心状态的句柄。
pub trait CoreState {
    /// 自定义后台凭证来源；`None` 表示使用本地保存的 API Key。
    fn credential_source(&self) -> Option<std::sync::Arc<dyn CredentialSource>> {
        None
    }

    /// SQLite 连接状态；未初始化时返回 `None`。
    fn db_state(&self) -> Option<DbState>;
    /// 运行配置状态；未初始化时返回 `None`。
    fn runtime_config_state(&self) -> Option<RuntimeConfigState>;
}

/// 不依赖 Tauri 的核心状态：数据库、运行配置与转存限速器。
#[derive(Clone)]
pub struct Core {
    /// SQLite 连接状态。
    pub db: DbState,
    /// 运行配置状态。
    pub config: RuntimeConfigState,
    /// 转存限速器。
    pub limiter: TransferRateLimiter,
}

impl Core {
    /// 在指定目录打开（或创建）核心状态：`<config_dir>/config.json` 与 `<data_dir>/ydisks.db`。
    pub fn open(data_dir: &Path, config_dir: &Path) -> Result<Self, BackendClientError> {
        let config = RuntimeConfigState::load_or_create(config_dir.join(CONFIG_FILE_NAME))?;
        let db = crate::db::open_data_dir(data_dir, &config)?;
        Ok(Self {
            db,
            config,
            limiter: TransferRateLimiter::default(),
        })
    }
}

impl CoreState for Core {
    fn db_state(&self) -> Option<DbState> {
        Some(self.db.clone())
    }

    fn runtime_config_state(&self) -> Option<RuntimeConfigState> {
        Some(self.config.clone())
    }
}

impl CoreState for DbState {
    fn db_state(&self) -> Option<DbState> {
        Some(self.clone())
    }

    fn runtime_config_state(&self) -> Option<RuntimeConfigState> {
        None
    }
}

#[cfg(feature = "tauri")]
impl<R: tauri::Runtime> CoreState for tauri::AppHandle<R> {
    fn db_state(&self) -> Option<DbState> {
        use tauri::Manager;
        self.try_state::<DbState>()
            .map(|state| state.inner().clone())
    }

    fn runtime_config_state(&self) -> Option<RuntimeConfigState> {
        use tauri::Manager;
        self.try_state::<RuntimeConfigState>()
            .map(|state| state.inner().clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("ydisks-core-{name}-{}", uuid::Uuid::now_v7()))
    }

    #[test]
    fn core_opens_without_tauri_and_serves_db_and_config() {
        let root = temp_dir("open");
        let core = Core::open(&root.join("data"), &root.join("config")).unwrap();
        assert!(root.join("data/ydisks.db").exists());
        assert!(root.join("config/config.json").exists());
        assert!(core.db_state().is_some());
        assert!(crate::runtime_config::state(&core).is_ok());
        // 只有 DbState 的句柄没有运行配置。
        assert!(core.db.runtime_config_state().is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn with_connection_runs_on_plain_core() {
        let root = temp_dir("conn");
        let core = Core::open(&root.join("data"), &root.join("config")).unwrap();
        let version: u32 = crate::db::with_connection(&core, "db", |conn| {
            conn.query_row("PRAGMA user_version", [], |row| row.get(0))
                .map_err(|e| crate::error::backend_error("db", -7, e.to_string()))
        })
        .await
        .unwrap();
        assert_eq!(version, 3);
        let _ = std::fs::remove_dir_all(root);
    }
}
