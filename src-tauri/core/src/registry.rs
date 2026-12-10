//! 命令注册表：按名字 + JSON 参数调用核心功能，与具体界面无关。
//!
//! 桌面端经一个通用 Tauri 命令（`core_invoke`）分发到这里，服务端经 HTTP 分发到这里，
//! 因此业务只写一份。名字沿用既有 Tauri 命令名，参数用 camelCase JSON（与前端既有调用一致）。
//! 需要原生窗口 / 对话框的命令（登录窗口、另存为、打开目录）不在此列，仍由桌面壳自己提供。

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::backend::assets::{fetch_backend_assets, fetch_backend_quota};
use crate::backend::client::console_api_base;
use crate::backend::links::{
    build_original_link_payload, build_short_link_payloads, create_backend_links,
    create_original_link, create_short_link,
};
use crate::db::models::{AccountMetadata, AccountRow, AccountView, BatchRow, HistoryRow};
use crate::db::settings_repo::{self, BusinessSettings, TransferIntervals};
use crate::db::{
    account_repo, batch_repo, load_account_credential, load_account_network, proxy_repo,
    with_connection,
};
use crate::engine::model::BatchDraft;
use crate::engine::ports::{backend_auth, transfer_account_share};
use crate::engine::BatchEngine;
use crate::export::xianyu::{build_xianyu_export, ExportLink, XianyuExportOptions};
use crate::error::{backend_error, BackendClientError};
use crate::http::network::with_network;
use crate::import::parser::{calculate_quota_plan, parse_import_csv, parse_import_text};
use crate::providers::list_provider_folders;
use crate::providers::xunlei::{
    check_xunlei_login_status, start_xunlei_login, xunlei_password_login,
};
use crate::rate_limit::TransferRateLimiter;
use crate::state::CoreState;
use crate::types::*;

/// 命令执行上下文：核心状态、限速器与批量转存引擎。
pub struct Ctx<S> {
    /// 核心状态（桌面端为 `AppHandle`，服务端为 `Core`）。
    pub state: S,
    /// 转存限速器（与引擎共用同一个）。
    pub limiter: TransferRateLimiter,
    /// 批量转存引擎。
    pub engine: Arc<BatchEngine>,
}

impl<S: Clone> Clone for Ctx<S> {
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
            limiter: self.limiter.clone(),
            engine: Arc::clone(&self.engine),
        }
    }
}

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type Handler<S> =
    Box<dyn Fn(Ctx<S>, Value) -> BoxFuture<Result<Value, BackendClientError>> + Send + Sync>;

/// 无参数命令使用的占位参数（接受 `null` 与 `{}`）。
#[derive(Deserialize)]
pub struct NoArgs {}

#[doc(hidden)]
pub use serde as __serde;

/// 命令注册表。
pub struct Registry<S> {
    handlers: HashMap<&'static str, Handler<S>>,
}

impl<S: CoreState + Clone + Send + Sync + 'static> Registry<S> {
    /// 注册一个命令。扩展方（如 Pro）用它追加自己的命令，通常经 [`cmd!`](crate::cmd) 调用。
    pub fn add<A, R, F, Fut>(&mut self, name: &'static str, f: F)
    where
        A: DeserializeOwned + Send + 'static,
        R: Serialize,
        F: Fn(Ctx<S>, A) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R, BackendClientError>> + Send + 'static,
    {
        let handler: Handler<S> = Box::new(move |ctx, args| {
            // `null` 视为空对象，便于无参数调用。
            let args = if args.is_null() {
                Value::Object(Default::default())
            } else {
                args
            };
            match serde_json::from_value::<A>(args) {
                Err(error) => Box::pin(std::future::ready(Err(backend_error(
                    "invoke",
                    -400,
                    format!("命令参数无效：{error}"),
                )))),
                Ok(parsed) => {
                    let future = f(ctx, parsed);
                    Box::pin(async move {
                        let value = future.await?;
                        serde_json::to_value(value).map_err(crate::error::fail_with("invoke", -500, "序列化结果失败："))
                    })
                }
            }
        });
        self.handlers.insert(name, handler);
    }

    /// 是否存在该命令。
    pub fn contains(&self, name: &str) -> bool {
        self.handlers.contains_key(name)
    }

    /// 全部命令名（已排序）。
    pub fn names(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self.handlers.keys().copied().collect();
        names.sort_unstable();
        names
    }

    /// 调用命令。未知命令返回 `invoke` 阶段 -404。
    pub async fn call(
        &self,
        ctx: Ctx<S>,
        name: &str,
        args: Value,
    ) -> Result<Value, BackendClientError> {
        match self.handlers.get(name) {
            Some(handler) => handler(ctx, args).await,
            None => Err(backend_error("invoke", -404, format!("未知命令：{name}"))),
        }
    }

    /// 构造包含全部可移植命令的注册表。
    pub fn new() -> Self {
        let mut r = Self {
            handlers: HashMap::new(),
        };
        register_import(&mut r);
        register_backend(&mut r);
        register_drive(&mut r);
        register_engine(&mut r);
        register_network(&mut r);
        register_accounts(&mut r);
        register_settings(&mut r);
        register_persistence(&mut r);
        register_export(&mut r);
        r
    }
}

impl<S: CoreState + Clone + Send + Sync + 'static> Default for Registry<S> {
    fn default() -> Self {
        Self::new()
    }
}

/// 声明一个命令：`cmd!(r, "name", |ctx| body)` 或 `cmd!(r, "name", |ctx, {a: T, b: U}| body)`。
/// 参数结构自动按 camelCase 反序列化；`body` 返回 `Result<可序列化值, BackendClientError>`。
/// 核心与扩展方（Pro）都用它注册命令。
#[macro_export]
macro_rules! cmd {
    ($r:expr, $name:literal, |$c:ident| $body:expr) => {
        $r.add($name, |$c, _args: $crate::registry::NoArgs| async move { $body })
    };
    ($r:expr, $name:literal, |$c:ident, {$($f:ident : $t:ty),+ $(,)?}| $body:expr) => {{
        #[derive($crate::registry::__serde::Deserialize)]
        #[serde(rename_all = "camelCase", crate = "::ydisks_core::registry::__serde")]
        struct Args {
            $($f: $t),+
        }
        $r.add($name, |$c, args: Args| async move {
            let Args { $($f),+ } = args;
            $body
        })
    }};
}

type S0<S> = Registry<S>;

fn register_import<S: CoreState + Clone + Send + Sync + 'static>(r: &mut S0<S>) {
    cmd!(r, "parse_import_text_command", |_c, {provider: Provider, account_id: String, text: String, existing_urls: Vec<String>, dedupe_enabled: bool}| {
        Ok::<_, BackendClientError>(parse_import_text(provider, &account_id, &text, &existing_urls, dedupe_enabled))
    });
    cmd!(r, "parse_import_csv_command", |_c, {provider: Provider, account_id: String, text: String, existing_urls: Vec<String>, dedupe_enabled: bool}| {
        Ok::<_, BackendClientError>(parse_import_csv(provider, &account_id, &text, &existing_urls, dedupe_enabled))
    });
    cmd!(r, "build_original_link_payload_command", |_c, {title: String, share_url: String}| {
        Ok::<_, BackendClientError>(build_original_link_payload(&title, &share_url))
    });
    cmd!(r, "build_short_link_payloads_command", |_c, {title: String, original_link_id: String, targets: Vec<BackendShortLinkTarget>}| {
        Ok::<_, BackendClientError>(build_short_link_payloads(&title, &original_link_id, &targets))
    });
    cmd!(r, "preview_quota", |_c, {valid_items: u32, selected_channels: u32, max_links: u32, used_links: u32}| {
        Ok::<_, BackendClientError>(calculate_quota_plan(valid_items, selected_channels, max_links, used_links))
    });
}

fn register_export<S: CoreState + Clone + Send + Sync + 'static>(r: &mut S0<S>) {
    cmd!(r, "build_xianyu_export_command", |_c, {links: Vec<ExportLink>, options: XianyuExportOptions}| {
        build_xianyu_export(&links, &options).map_err(|message| backend_error("export", -400, message))
    });
}

fn register_backend<S: CoreState + Clone + Send + Sync + 'static>(r: &mut S0<S>) {
    cmd!(r, "fetch_backend_assets_command", |c| {
        let key = backend_auth(&c.state).await?;
        fetch_backend_assets(&key).await
    });
    cmd!(r, "fetch_backend_quota_command", |c| {
        let key = backend_auth(&c.state).await?;
        fetch_backend_quota(&key).await
    });
    cmd!(r, "create_backend_links_command", |c, {account_id: String, title: String, share_url: String, targets: Vec<BackendShortLinkTarget>}| {
        let key = backend_auth(&c.state).await?;
        create_backend_links(&key, &account_id, &title, &share_url, &targets).await
    });
    cmd!(r, "create_original_link_command", |c, {account_id: String, title: String, share_url: String}| {
        let key = backend_auth(&c.state).await?;
        let started = std::time::Instant::now();
        let result = create_original_link(&key, &account_id, &title, &share_url).await;
        match &result {
            Ok(id) => tracing::info!(operation = "create_original_link", original_link_id = %id, duration_ms = started.elapsed().as_millis(), "后台原始链接创建成功"),
            Err(e) => tracing::error!(operation = "create_original_link", stage = %e.stage, code = e.code, duration_ms = started.elapsed().as_millis(), "后台原始链接创建失败"),
        }
        result
    });
    cmd!(r, "create_short_link_command", |c, {title: String, original_link_id: String, target: BackendShortLinkTarget}| {
        let key = backend_auth(&c.state).await?;
        let started = std::time::Instant::now();
        let channel_id = target.channel_id.clone();
        let result = create_short_link(&key, &title, &original_link_id, &target).await;
        match &result {
            Ok(_) => tracing::info!(operation = "create_short_link", channel_id = %channel_id, duration_ms = started.elapsed().as_millis(), "渠道短链创建成功"),
            Err(e) => tracing::error!(operation = "create_short_link", channel_id = %channel_id, stage = %e.stage, code = e.code, duration_ms = started.elapsed().as_millis(), "渠道短链创建失败"),
        }
        result
    });
}

fn register_drive<S: CoreState + Clone + Send + Sync + 'static>(r: &mut S0<S>) {
    cmd!(r, "list_provider_folders_command", |c, {account_id: String, folder_ref: String}| {
        let (provider, credential) = load_account_credential(&c.state, account_id.clone()).await?;
        let network = load_account_network(&c.state, account_id).await?;
        with_network(network, list_provider_folders(provider, &credential, &folder_ref)).await
    });
    cmd!(r, "transfer_share_command", |c, {account_id: String, source_url: String, target_folder_ref: String, title: String}| {
        transfer_account_share(&c.state, &c.limiter, account_id, &source_url, &target_folder_ref, &title).await
    });
    cmd!(r, "start_xunlei_login_command", |c, {account_id: String}| {
        let network = load_account_network(&c.state, account_id.clone()).await?;
        with_network(network, start_xunlei_login(&account_id)).await
    });
    cmd!(r, "check_xunlei_login_command", |c, {account_id: String}| {
        let network = load_account_network(&c.state, account_id.clone()).await?;
        let result = with_network(network, check_xunlei_login_status(&account_id)).await?;
        match result.result {
            Some(login) => {
                let summary = ProviderLoginSummary::from(&login);
                crate::db::save_login_result(&c.state, account_id, login.cookie, login.login_name).await?;
                Ok(XunleiLoginCheckSummary { status: result.status, result: Some(summary) })
            }
            None => Ok(XunleiLoginCheckSummary { status: result.status, result: None }),
        }
    });
    cmd!(r, "login_xunlei_password_command", |c, {account_id: String, username: String, password: String, credit_key: String}| {
        let network = load_account_network(&c.state, account_id.clone()).await?;
        let login = with_network(network, xunlei_password_login(&account_id, &username, &password, &credit_key)).await?;
        let summary = ProviderLoginSummary::from(&login);
        crate::db::save_login_result(&c.state, account_id, login.cookie, login.login_name).await?;
        Ok::<_, BackendClientError>(summary)
    });
    cmd!(r, "check_provider_login_command", |c, {account_id: String}| {
        let (provider, credential) = load_account_credential(&c.state, account_id.clone()).await?;
        let network = load_account_network(&c.state, account_id.clone()).await?;
        let login = with_network(network, crate::providers::provider_account_info(provider, &credential)).await?;
        let summary = ProviderLoginSummary::from(&login);
        crate::db::save_login_result(&c.state, account_id, login.cookie, login.login_name).await?;
        Ok::<_, BackendClientError>(summary)
    });
    cmd!(r, "save_provider_credential_command", |c, {account_id: String, credential: String}| {
        let lookup = account_id.clone();
        let account = with_connection(&c.state, "db", move |conn| {
            account_repo::find_account(conn, &lookup)?.ok_or_else(|| backend_error("db", -3, "账号不存在"))
        }).await?;
        let provider = crate::db::provider_from_db(&account.provider)?;
        let network = load_account_network(&c.state, account_id.clone()).await?;
        let login = with_network(network, crate::providers::provider_account_info(provider, credential.trim())).await?;
        let summary = ProviderLoginSummary::from(&login);
        crate::db::save_login_result(&c.state, account_id, login.cookie, login.login_name).await?;
        Ok::<_, BackendClientError>(summary)
    });
}

fn register_engine<S: CoreState + Clone + Send + Sync + 'static>(r: &mut S0<S>) {
    cmd!(
        r,
        "engine_snapshot_command",
        |c| Ok::<_, BackendClientError>(c.engine.snapshot())
    );
    cmd!(r, "engine_create_batch_command", |c, {draft: BatchDraft}| Ok::<_, BackendClientError>(c.engine.create_batch(draft)));
    cmd!(r, "engine_pause_batch_command", |c, {batch_id: String}| { c.engine.pause_batch(&batch_id); Ok::<_, BackendClientError>(()) });
    cmd!(r, "engine_continue_batch_command", |c, {batch_id: String}| { c.engine.continue_batch(&batch_id); Ok::<_, BackendClientError>(()) });
    cmd!(r, "engine_retry_batch_command", |c, {batch_id: String}| { c.engine.retry_batch(&batch_id); Ok::<_, BackendClientError>(()) });
    cmd!(r, "engine_retry_item_command", |c, {batch_id: String, item_id: String}| { c.engine.retry_item(&batch_id, &item_id); Ok::<_, BackendClientError>(()) });
    cmd!(r, "engine_cancel_batch_command", |c, {batch_id: String}| c.engine.cancel_batch(&batch_id).await);
    cmd!(r, "engine_set_available_short_links_command", |c, {available: i64}| { c.engine.set_available_short_links(available); Ok::<_, BackendClientError>(()) });
}

fn register_network<S: CoreState + Clone + Send + Sync + 'static>(r: &mut S0<S>) {
    cmd!(r, "list_proxies_command", |c| with_connection(
        &c.state,
        "db",
        |conn| proxy_repo::list_proxies(conn)
    )
    .await);
    cmd!(r, "upsert_proxy_command", |c, {id: String, name: String, url: String}| {
        with_connection(&c.state, "db", move |conn| proxy_repo::upsert_proxy(conn, &id, &name, &url)).await
    });
    cmd!(r, "delete_proxy_command", |c, {id: String}| {
        with_connection(&c.state, "db", move |conn| proxy_repo::delete_proxy(conn, &id)).await
    });
    cmd!(r, "set_account_network_command", |c, {account_id: String, network_mode: String, proxy_id: Option<String>}| {
        with_connection(&c.state, "db", move |conn| {
            proxy_repo::set_account_network(conn, &account_id, &network_mode, proxy_id.as_deref())
        }).await
    });
    cmd!(r, "list_account_networks_command", |c| with_connection(
        &c.state,
        "db",
        |conn| proxy_repo::list_account_networks(conn)
    )
    .await);
}

fn register_accounts<S: CoreState + Clone + Send + Sync + 'static>(r: &mut S0<S>) {
    cmd!(r, "list_provider_accounts_command", |c| {
        let rows =
            with_connection(&c.state, "db", |conn| account_repo::list_accounts(conn)).await?;
        Ok::<_, BackendClientError>(rows.into_iter().map(AccountView::from).collect::<Vec<_>>())
    });
    cmd!(r, "upsert_provider_account_command", |c, {account: AccountMetadata}| {
        with_connection(&c.state, "db", move |conn| account_repo::upsert_account_metadata(conn, &account)).await
    });
    cmd!(r, "clear_provider_credential_command", |c, {id: String}| {
        with_connection(&c.state, "db", move |conn| account_repo::clear_account_credential(conn, &id)).await
    });
    cmd!(r, "delete_provider_account_command", |c, {id: String}| {
        with_connection(&c.state, "db", move |conn| account_repo::delete_account(conn, &id)).await
    });
    cmd!(r, "import_legacy_accounts_command", |c, {json: String}| {
        let accounts: Vec<AccountRow> = serde_json::from_str(&json)
            .map_err(crate::error::fail_with("db", -2, "解析迁移账号失败："))?;
        with_connection(&c.state, "db", move |conn| {
            let mut count = 0u32;
            for account in &accounts {
                account_repo::upsert_account(conn, account)?;
                count += 1;
            }
            Ok(count)
        }).await
    });
}

fn register_settings<S: CoreState + Clone + Send + Sync + 'static>(r: &mut S0<S>) {
    cmd!(r, "get_business_settings_command", |c| {
        let transfer_intervals = crate::runtime_config::state(&c.state)?
            .get()?
            .transfer_intervals;
        // 宿主提供了自己的凭证来源（如 Pro 的账户会话）时，以它是否已登录为准；否则看本地保存的 API Key。
        let has_api_key = match c.state.credential_source() {
            Some(source) => source.is_configured(),
            None => {
                with_connection(&c.state, "settings", |conn| {
                    settings_repo::has_api_key(conn)
                })
                .await?
            }
        };
        Ok::<_, BackendClientError>(BusinessSettings {
            transfer_intervals,
            has_api_key,
        })
    });
    cmd!(r, "get_console_url_command", |_c| {
        Ok::<_, BackendClientError>(console_api_base())
    });
    cmd!(r, "set_transfer_intervals_command", |c, {intervals: TransferIntervals}| {
        Ok::<_, BackendClientError>(
            crate::runtime_config::state(&c.state)?
                .save_and_reload(|config| config.transfer_intervals = intervals)?
                .transfer_intervals,
        )
    });
    cmd!(r, "configure_backend_api_key_command", |c, {api_key: String}| {
        let normalized = api_key.trim().to_string();
        if normalized.is_empty() {
            return Err(backend_error("backend", 401, "API Key 不能为空"));
        }
        // 先验证再保存，原值不会返回前端。
        let quota = fetch_backend_quota(&normalized).await?;
        with_connection(&c.state, "settings", move |conn| settings_repo::save_api_key(conn, &normalized)).await?;
        Ok(quota)
    });
    cmd!(r, "clear_backend_api_key_command", |c| {
        with_connection(&c.state, "settings", |conn| {
            settings_repo::clear_api_key(conn)
        })
        .await
    });
    cmd!(r, "import_legacy_business_settings_command", |c, {api_key: Option<String>, intervals: Option<TransferIntervals>}| {
        let has_api_key = with_connection(&c.state, "settings", move |conn| settings_repo::import_legacy_api_key(conn, api_key)).await?;
        let config = crate::runtime_config::state(&c.state)?;
        if let Some(value) = intervals {
            config.save_and_reload(|current| current.transfer_intervals = value)?;
        }
        Ok(BusinessSettings { transfer_intervals: config.get()?.transfer_intervals, has_api_key })
    });
}

fn register_persistence<S: CoreState + Clone + Send + Sync + 'static>(r: &mut S0<S>) {
    cmd!(r, "save_batch_command", |c, {batch: BatchRow}| {
        with_connection(&c.state, "db", move |conn| batch_repo::save_batch(conn, &batch)).await
    });
    cmd!(r, "load_batches_command", |c| with_connection(
        &c.state,
        "db",
        |conn| batch_repo::list_batches(conn)
    )
    .await);
    cmd!(r, "delete_batch_command", |c, {id: String}| {
        with_connection(&c.state, "db", move |conn| batch_repo::delete_batch(conn, &id)).await
    });
    cmd!(r, "save_history_command", |c, {history: HistoryRow}| {
        with_connection(&c.state, "db", move |conn| batch_repo::save_history(conn, &history)).await
    });
    cmd!(r, "archive_batch_command", |c, {batch_id: String, history: HistoryRow}| {
        let log_id = batch_id.clone();
        let result = with_connection(&c.state, "db", move |conn| batch_repo::archive_batch(conn, &batch_id, &history)).await;
        if let Err(e) = &result {
            tracing::error!(batch_id = %log_id, stage = %e.stage, code = e.code, "批次归档失败");
        }
        result
    });
    cmd!(r, "load_history_command", |c| with_connection(
        &c.state,
        "db",
        |conn| batch_repo::list_history(conn)
    )
    .await);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::NullEvents;
    use crate::state::Core;
    use serde_json::json;

    fn ctx() -> (Ctx<Core>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("ydisks-registry-{}", uuid::Uuid::now_v7()));
        let core = Core::open(&dir.join("data"), &dir.join("config")).unwrap();
        let engine =
            crate::engine::build_engine(core.clone(), core.limiter.clone(), Arc::new(NullEvents));
        (
            Ctx {
                state: core.clone(),
                limiter: core.limiter.clone(),
                engine,
            },
            dir,
        )
    }

    async fn call(name: &str, args: Value) -> Result<Value, BackendClientError> {
        let (ctx, _dir) = ctx();
        Registry::<Core>::new().call(ctx, name, args).await
    }

    #[tokio::test]
    async fn unknown_command_and_bad_args_are_reported() {
        let error = call("nope", Value::Null).await.unwrap_err();
        assert_eq!((error.stage.as_str(), error.code), ("invoke", -404));
        let error = call("preview_quota", json!({"validItems": "x"}))
            .await
            .unwrap_err();
        assert_eq!((error.stage.as_str(), error.code), ("invoke", -400));
    }

    #[tokio::test]
    async fn preview_quota_mirrors_calculate_quota_plan() {
        let plan = call(
            "preview_quota",
            json!({"validItems": 37, "selectedChannels": 1, "maxLinks": 120, "usedLinks": 92}),
        )
        .await
        .unwrap();
        assert_eq!(plan["required_links"], 37);
        assert_eq!(plan["remaining_links"], 28);
        assert_eq!(plan["executable_items"], 28);
        assert_eq!(plan["waiting_quota_items"], 9);
        let none = call(
            "preview_quota",
            json!({"validItems": 10, "selectedChannels": 0, "maxLinks": 30, "usedLinks": 6}),
        )
        .await
        .unwrap();
        assert_eq!(
            (
                none["required_links"].as_i64(),
                none["executable_items"].as_i64(),
                none["waiting_quota_items"].as_i64()
            ),
            (Some(0), Some(10), Some(0))
        );
    }

    #[tokio::test]
    async fn xianyu_export_command_builds_files_and_reports_bad_options() {
        let links = json!([{
            "title": "资源A", "provider": "baidu",
            "shareUrl": "https://pan.baidu.com/s/1?pwd=ab12",
            "shortLinks": [{"channelName": "闲鱼", "shortUrl": "https://t.y/1"}]
        }]);
        let result = call(
            "build_xianyu_export_command",
            json!({"links": links, "options": {"target": "card_batch", "linkSource": "short:闲鱼"}}),
        )
        .await
        .unwrap();
        assert_eq!(result["exported"], 1);
        assert_eq!(result["files"][0]["fileName"], "Ydisks-虚拟商品-卡密组.csv");
        assert!(result["files"][0]["content"].as_str().unwrap().contains("https://t.y/1"));
        // 不指定渠道时用原始分享链接，不会在渠道之间随便取一条短链
        let plain = call("build_xianyu_export_command", json!({"links": links, "options": {"target": "card_batch"}})).await.unwrap();
        assert!(plain["files"][0]["content"].as_str().unwrap().contains("https://pan.baidu.com/s/1"));
        assert!(!plain["files"][0]["content"].as_str().unwrap().contains("https://t.y/1"));
        let error = call("build_xianyu_export_command", json!({"links": [], "options": {}}))
            .await
            .unwrap_err();
        assert_eq!((error.stage.as_str(), error.code), ("export", -400));
    }

    #[tokio::test]
    async fn payload_builders_trim_and_preserve_order() {
        let payload = call(
            "build_original_link_payload_command",
            json!({"title": "  短剧素材包 05  ", "shareUrl": " https://pan.quark.cn/s/new-share "}),
        )
        .await
        .unwrap();
        assert_eq!(payload["name"], "短剧素材包 05");
        assert_eq!(payload["original_url"], "https://pan.quark.cn/s/new-share");
        let target = |id: &str, domain: &str| json!({"accountId": "account-1", "channelId": id, "channelName": id, "domain": domain});
        let payloads = call("build_short_link_payloads_command", json!({"title": "课程资料", "originalLinkId": "original-1", "targets": [target("channel-1", "t.ydisks.cn"), target("channel-2", "go.ydisks.cn")]})).await.unwrap();
        assert_eq!(payloads[0]["channel_id"], "channel-1");
        assert_eq!(payloads[1]["channel_id"], "channel-2");
        assert_eq!(payloads[0]["original_link_id"], "original-1");
        assert_eq!(payloads[0]["short_domain"], "t.ydisks.cn");
        assert_eq!(payloads[0]["pc_qr_mode"], "INHERIT");
    }

    #[tokio::test]
    async fn parse_import_dedupes_text_and_csv() {
        let text = call("parse_import_text_command", json!({"provider": "quark", "accountId": "acc", "text": "https://pan.quark.cn/s/aaa 标题A\nhttps://pan.quark.cn/s/aaa 标题A重复", "existingUrls": [], "dedupeEnabled": true})).await.unwrap();
        assert_eq!(text["accepted"].as_array().unwrap().len(), 1);
        assert_eq!(text["filtered"], 1);
        let csv = "标题,网盘链接,提取码\n标题A,https://pan.quark.cn/s/aaa,\n标题A,https://pan.quark.cn/s/aaa,";
        let parsed = call("parse_import_csv_command", json!({"provider": "quark", "accountId": "acc", "text": csv, "existingUrls": [], "dedupeEnabled": true})).await.unwrap();
        assert_eq!(parsed["accepted"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["filtered"], 2);
    }

    #[tokio::test]
    async fn accounts_settings_and_engine_round_trip_through_json() {
        let (ctx, _dir) = ctx();
        let registry = Registry::<Core>::new();
        // 无账号、无 API Key 的初始状态
        let accounts = registry
            .call(ctx.clone(), "list_provider_accounts_command", Value::Null)
            .await
            .unwrap();
        assert_eq!(accounts, json!([]));
        let settings = registry
            .call(ctx.clone(), "get_business_settings_command", json!({}))
            .await
            .unwrap();
        assert_eq!(settings["hasApiKey"], false);
        // 未配置 API Key 时后台命令返回 401
        let error = registry
            .call(ctx.clone(), "fetch_backend_quota_command", Value::Null)
            .await
            .unwrap_err();
        assert_eq!(error.code, 401);
        // 引擎：空快照；取消不存在的批次返回 false
        let snapshot = registry
            .call(ctx.clone(), "engine_snapshot_command", Value::Null)
            .await
            .unwrap();
        assert_eq!(snapshot, json!({"batches": [], "histories": []}));
        let cancelled = registry
            .call(
                ctx.clone(),
                "engine_cancel_batch_command",
                json!({"batchId": "x"}),
            )
            .await
            .unwrap();
        assert_eq!(cancelled, json!(false));
        // 代理池空
        assert_eq!(
            registry
                .call(ctx, "list_proxies_command", Value::Null)
                .await
                .unwrap(),
            json!([])
        );
    }

    #[test]
    fn every_portable_command_is_registered() {
        let names = Registry::<Core>::new().names();
        for expected in [
            "transfer_share_command",
            "engine_create_batch_command",
            "load_history_command",
            "check_xunlei_login_command",
            "save_provider_credential_command",
        ] {
            assert!(names.contains(&expected), "{expected}");
        }
        assert!(names.len() >= 45, "{}", names.len());
    }

    /// 同一个状态上依次调用多条命令。
    struct App {
        ctx: Ctx<Core>,
        _dir: std::path::PathBuf,
    }

    impl App {
        fn new() -> Self {
            let (ctx, dir) = ctx();
            Self { ctx, _dir: dir }
        }
        async fn call(&self, name: &str, args: Value) -> Result<Value, BackendClientError> {
            let ctx = Ctx { state: self.ctx.state.clone(), limiter: self.ctx.limiter.clone(), engine: self.ctx.engine.clone() };
            Registry::<Core>::default().call(ctx, name, args).await
        }
        async fn ok(&self, name: &str, args: Value) -> Value {
            let result = self.call(name, args).await;
            assert!(result.is_ok(), "{name}: {:?}", result.as_ref().err());
            result.unwrap()
        }
    }

    #[tokio::test]
    async fn accounts_proxies_and_networks_round_trip() {
        let app = App::new();
        let account = |id: &str| json!({"account": {"id": id, "provider": "quark", "displayName": "夸克", "status": "connected", "loginName": "u", "purpose": "", "lastChecked": "-"}});
        app.ok("upsert_provider_account_command", account("q1")).await;
        // 保存凭证前先用它读一次夸克根目录与账号信息，确认可用。
        let server = crate::http::mock::MockServer::start().await;
        server.on("GET", "https://drive-pc.quark.cn/1/clouddrive/file/sort", json!({"status": 200, "data": {"list": []}}));
        server.on("GET", "https://drive-pc.quark.cn/1/clouddrive/member", json!({"status": 200, "data": {"member_info": {"nickname": "小夸"}}}));
        let saved = server.run(app.ok("save_provider_credential_command", json!({"accountId": "q1", "credential": " __pus=q "}))).await;
        assert_eq!(json!("小夸"), saved["loginName"]);
        let checked = server.run(app.ok("check_provider_login_command", json!({"accountId": "q1"}))).await;
        assert_eq!(json!("小夸"), checked["loginName"]);
        let listed = app.ok("list_provider_accounts_command", Value::Null).await;
        // 凭证不出现在列表里，只给出“有没有”。
        assert_eq!((json!("q1"), json!(true)), (listed[0]["id"].clone(), listed[0]["hasCredential"].clone()));
        assert!(!listed.to_string().contains("__pus"));

        app.ok("upsert_proxy_command", json!({"id": "p1", "name": "家里", "url": "http://user:pass@127.0.0.1:7890"})).await;
        let proxies = app.ok("list_proxies_command", Value::Null).await;
        assert!(!proxies.to_string().contains("pass@"), "代理密码不返回界面：{proxies}");
        app.ok("set_account_network_command", json!({"accountId": "q1", "networkMode": "proxy", "proxyId": "p1"})).await;
        assert_eq!(json!("p1"), app.ok("list_account_networks_command", Value::Null).await[0]["proxyId"]);
        app.ok("delete_proxy_command", json!({"id": "p1"})).await;

        app.ok("clear_provider_credential_command", json!({"id": "q1"})).await;
        assert_eq!(json!(false), app.ok("list_provider_accounts_command", Value::Null).await[0]["hasCredential"]);
        // 旧版账号导入。
        let legacy = json!([{"id": "b1", "provider": "baidu", "displayName": "百度", "status": "connected", "loginName": "", "purpose": "", "lastChecked": "-"}]);
        assert_eq!(json!(1), app.ok("import_legacy_accounts_command", json!({"json": legacy.to_string()})).await);
        app.ok("delete_provider_account_command", json!({"id": "q1"})).await;
        assert_eq!(1, app.ok("list_provider_accounts_command", Value::Null).await.as_array().unwrap().len());
        // 不存在的账号不能检查登录态。
        assert!(app.call("check_provider_login_command", json!({"accountId": "nope"})).await.unwrap_err().message.contains("账号不存在"));
        assert_eq!("账号不存在", app.call("save_provider_credential_command", json!({"accountId": "nope", "credential": "c"})).await.unwrap_err().message);
    }

    #[tokio::test]
    async fn settings_and_legacy_persistence_round_trip() {
        let app = App::new();
        let settings = app.ok("get_business_settings_command", Value::Null).await;
        assert_eq!(json!(false), settings["hasApiKey"]);
        let saved = app.ok("set_transfer_intervals_command", json!({"intervals": {"quark": 9, "baidu": 1, "xunlei": 5}})).await;
        // 低于下限的按下限保存。
        assert_eq!(json!(9), saved["quark"]);
        assert!(saved["baidu"].as_u64().unwrap() >= 3);
        let imported = app.ok("import_legacy_business_settings_command", json!({"apiKey": "sk-old", "intervals": {"quark": 6, "baidu": 6, "xunlei": 6}})).await;
        assert_eq!((json!(true), json!(6)), (imported["hasApiKey"].clone(), imported["transferIntervals"]["quark"].clone()));
        app.ok("clear_backend_api_key_command", Value::Null).await;
        assert_eq!(json!(false), app.ok("get_business_settings_command", Value::Null).await["hasApiKey"]);
        assert_eq!(401, app.call("configure_backend_api_key_command", json!({"apiKey": " "})).await.unwrap_err().code);

        // 旧版前端直接保存批次 / 历史的命令。
        let draft: crate::engine::model::BatchDraft = serde_json::from_value(json!({
            "provider": "quark", "providerAccountId": "q1", "providerAccountName": "夸克", "ydisksAccountId": "", "ydisksAccountName": "",
            "targetFolderRef": "0", "shortLinkTargets": [], "executable": 1, "waitingQuota": 0,
            "resources": [{"id": "r1", "provider": "quark", "sourceUrl": "https://pan.quark.cn/s/a", "title": "a"}]
        }))
        .unwrap();
        let batch = crate::engine::reducer::create_batch(&draft, &[]);
        let row = serde_json::to_value(crate::engine::ports::batch_to_row(&batch)).unwrap();
        app.ok("save_batch_command", json!({"batch": row})).await;
        assert_eq!(1, app.ok("load_batches_command", Value::Null).await.as_array().unwrap().len());
        let history = serde_json::to_value(crate::engine::ports::history_to_row(&crate::engine::reducer::batch_to_history(&batch, crate::engine::model::HistoryStatus::Success))).unwrap();
        app.ok("save_history_command", json!({"history": history})).await;
        app.ok("archive_batch_command", json!({"batchId": batch.id, "history": history})).await;
        assert_eq!(json!([]), app.ok("load_batches_command", Value::Null).await);
        assert_eq!(1, app.ok("load_history_command", Value::Null).await.as_array().unwrap().len());
        app.ok("delete_batch_command", json!({"id": "missing"})).await;
    }
}
