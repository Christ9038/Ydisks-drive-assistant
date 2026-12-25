//! 引擎端口的生产实现：基于 [`CoreState`]（SQLite + 运行配置）与真实网盘 / 后台调用。

use crate::backend::client::OwnedAuth;
use crate::backend::links::{create_original_link, create_short_link};
use crate::db::models::{BatchRow, HistoryRow};
use crate::db::{
    account_repo, batch_repo, load_account_credential, load_account_network, settings_repo,
    with_connection,
};
use crate::error::{backend_error, BackendClientError};
use crate::http::network::with_network;
use crate::providers::{transfer_provider_share_with, PreShare};
use crate::rate_limit::TransferRateLimiter;
use crate::state::CoreState;
use crate::types::{BackendShortLinkTarget, ProviderTransferResult};

use super::model::*;
use super::{
    BeforeShare, EnginePorts, NoticeSink, PortFuture, ShareHook, TransferOutcome, TransferRequest,
};
use std::sync::Arc;

/// 按账号转存一条分享：读取凭证与网络方式、按平台间隔限速、在账号出口下执行并记录耗时。
/// 桌面端的 `transfer_share_command` 与引擎共用这一条路径，保证节奏与出口一致。
pub async fn transfer_account_share(
    state: &impl CoreState,
    limiter: &TransferRateLimiter,
    account_id: String,
    source_url: &str,
    target_folder_ref: &str,
    title: &str,
) -> Result<ProviderTransferResult, BackendClientError> {
    transfer_account_share_with(state, limiter, account_id, source_url, target_folder_ref, title, None)
        .await
}

/// 钩子连同它所属批次条目的上下文。
#[derive(Clone)]
pub struct ShareHookCall {
    pub hook: Arc<dyn ShareHook>,
    pub batch_id: String,
    pub item_id: String,
    pub extensions: Option<serde_json::Value>,
    pub notices: NoticeSink,
}

/// 同 [`transfer_account_share`]，存入后、建分享前执行 `hook`。
pub async fn transfer_account_share_with(
    state: &impl CoreState,
    limiter: &TransferRateLimiter,
    account_id: String,
    source_url: &str,
    target_folder_ref: &str,
    title: &str,
    hook: Option<ShareHookCall>,
) -> Result<ProviderTransferResult, BackendClientError> {
    let (provider, credential) = load_account_credential(state, account_id.clone()).await?;
    let network = load_account_network(state, account_id.clone()).await?;
    let provider_key = crate::providers::provider_key(provider);
    let interval = crate::runtime_config::state(state)?
        .current()
        .transfer_intervals
        .for_provider(provider_key);
    limiter
        .wait(&network.limiter_key(provider_key), interval)
        .await;
    let started = std::time::Instant::now();
    let provider_name = format!("{provider:?}");
    let pre_share = hook.clone().map(|call| {
        let account_id = account_id.clone();
        let target_folder_ref = target_folder_ref.to_string();
        let title = title.to_string();
        move |saved_fids: Vec<String>| -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Vec<String>, BackendClientError>> + Send>,
        > {
            let call = call.clone();
            let account_id = account_id.clone();
            let target_folder_ref = target_folder_ref.clone();
            let title = title.clone();
            Box::pin(async move {
                let outcome = call
                    .hook
                    .before_share(BeforeShare {
                        batch_id: call.batch_id.clone(),
                        item_id: call.item_id.clone(),
                        account_id,
                        provider,
                        target_folder_ref,
                        title,
                        saved_fids: saved_fids.clone(),
                        extensions: call.extensions.clone(),
                    })
                    .await;
                if !outcome.warnings.is_empty() || !outcome.notes.is_empty() {
                    let mut notices = call
                        .notices
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    notices.extend(outcome.notes.into_iter().map(|note| (Tone::Info, note)));
                    notices.extend(outcome.warnings.into_iter().map(|warning| (Tone::Warning, warning)));
                }
                // 钩子没给出可分享的 ID 时按原样分享，避免建出空分享。
                Ok(if outcome.share_fids.is_empty() {
                    saved_fids
                } else {
                    outcome.share_fids
                })
            })
        }
    });
    let pre_share_ref: Option<&PreShare> = pre_share.as_ref().map(|f| f as &PreShare);
    let result = with_network(
        network,
        transfer_provider_share_with(
            provider,
            &credential,
            source_url,
            target_folder_ref,
            title,
            pre_share_ref,
        ),
    )
    .await;
    match &result {
        Ok(_) => {
            tracing::info!(operation = "transfer_share", provider = %provider_name, duration_ms = started.elapsed().as_millis(), "网盘转存成功")
        }
        Err(error) => {
            tracing::error!(operation = "transfer_share", provider = %provider_name, stage = %error.stage, code = error.code, duration_ms = started.elapsed().as_millis(), "网盘转存失败")
        }
    }
    result
}

/// 取调用 Ydisks 后台的凭证：宿主提供了凭证来源（如 Pro 的账户会话）就用它，
/// 否则读取本地保存的 API Key；都没有时返回 `backend` 阶段 401 错误。
pub async fn backend_auth(state: &impl CoreState) -> Result<OwnedAuth, BackendClientError> {
    if let Some(source) = state.credential_source() {
        return source.auth().await;
    }
    let key = with_connection(state, "settings", |conn| settings_repo::load_api_key(conn)).await?;
    if key.trim().is_empty() {
        Err(backend_error("backend", 401, "尚未配置 API Key"))
    } else {
        Ok(OwnedAuth::ApiKey(key))
    }
}

/// 基于核心状态的生产端口。
pub struct StatePorts<S: CoreState + Send + Sync + 'static> {
    state: S,
    limiter: TransferRateLimiter,
    share_hook: Option<Arc<dyn ShareHook>>,
}

impl<S: CoreState + Send + Sync + 'static> StatePorts<S> {
    /// 创建端口；`limiter` 应与其他转存入口共享同一个实例。
    pub fn new(state: S, limiter: TransferRateLimiter) -> Self {
        Self {
            state,
            limiter,
            share_hook: None,
        }
    }

    /// 设置「存入后、建分享前」钩子。
    pub fn with_share_hook(mut self, hook: Arc<dyn ShareHook>) -> Self {
        self.share_hook = Some(hook);
        self
    }
}

/// 批次 → 数据库行（items / logs / 目标以 JSON 文本存储）。
pub fn batch_to_row(batch: &Batch) -> BatchRow {
    BatchRow {
        id: batch.id.clone(),
        status: enum_text(&batch.status),
        provider: enum_text(&batch.provider),
        provider_account_id: String::new(),
        provider_account_name: batch.provider_account_name.clone(),
        ydisks_account_id: batch.ydisks_account_id.clone(),
        ydisks_account_name: batch.ydisks_account_name.clone(),
        target_folder_ref: batch.target_folder_ref.clone(),
        short_link_target_count: batch.short_link_target_count,
        total: batch.total,
        completed: batch.completed,
        current_index: batch.current_index,
        queue_position: batch.queue_position,
        retrying: batch.retrying,
        waiting_quota: batch.waiting_quota,
        progress: batch.progress,
        current_step: batch.current_step.clone(),
        local_engine: batch.local_engine,
        items_json: serde_json::to_string(&batch.items).unwrap_or_default(),
        logs_json: serde_json::to_string(&batch.logs).unwrap_or_default(),
        short_link_targets_json: serde_json::to_string(&batch.short_link_targets)
            .unwrap_or_default(),
        extensions_json: batch
            .extensions
            .as_ref()
            .map(|value| value.to_string())
            .unwrap_or_default(),
        created_at: batch.created_at.clone(),
        updated_at: batch.updated_at.clone(),
    }
}

/// 解析必须完整的 JSON 列（明细、短链目标）。内容看不懂（例如装回旧版后遇到新版写入的取值）时返回 `None`：
/// 整条记录不加载，数据库里的原行保持不动；按空列表处理的话，下次保存就会把原内容覆盖掉。
fn parse_list<T: serde::de::DeserializeOwned>(id: &str, column: &str, text: &str) -> Option<Vec<T>> {
    if text.is_empty() {
        return Some(Vec::new());
    }
    serde_json::from_str(text)
        .map_err(|error| tracing::warn!(id, column, %error, "记录内容无法识别，已跳过，原数据保留"))
        .ok()
}

/// 数据库行 → 批次；状态、明细或短链目标无法识别的批次返回 `None`（原行保留），日志损坏时按空列表处理。
pub fn batch_from_row(row: &BatchRow) -> Option<Batch> {
    let status = parse_enum(&row.status)?;
    let provider = parse_enum(&row.provider)?;
    Some(Batch {
        id: row.id.clone(),
        status,
        provider,
        provider_account_name: row.provider_account_name.clone(),
        ydisks_account_id: row.ydisks_account_id.clone(),
        ydisks_account_name: row.ydisks_account_name.clone(),
        target_folder_ref: row.target_folder_ref.clone(),
        short_link_target_count: row.short_link_target_count,
        total: row.total,
        completed: row.completed,
        current_index: row.current_index,
        queue_position: row.queue_position,
        retrying: row.retrying,
        waiting_quota: row.waiting_quota,
        progress: row.progress,
        current_step: row.current_step.clone(),
        created_at: row.created_at.clone(),
        updated_at: row.updated_at.clone(),
        local_engine: row.local_engine,
        items: parse_list(&row.id, "items", &row.items_json)?,
        logs: serde_json::from_str(&row.logs_json).unwrap_or_default(),
        short_link_targets: parse_list(&row.id, "short_link_targets", &row.short_link_targets_json)?,
        extensions: serde_json::from_str(&row.extensions_json).ok(),
    })
}

/// 历史 → 数据库行。
pub fn history_to_row(history: &History) -> HistoryRow {
    HistoryRow {
        id: history.id.clone(),
        batch_id: history.id.clone(),
        status: enum_text(&history.status),
        created_at: history.created_at.clone(),
        total: history.total,
        completed: history.completed,
        failed: history.failed,
        items_json: serde_json::to_string(&history.items).unwrap_or_default(),
        logs_json: serde_json::to_string(&history.logs.clone().unwrap_or_default())
            .unwrap_or_default(),
    }
}

/// 数据库行 → 历史；状态或明细无法识别时返回 `None`（原行保留）。
pub fn history_from_row(row: &HistoryRow) -> Option<History> {
    Some(History {
        id: row.id.clone(),
        status: parse_enum(&row.status)?,
        created_at: row.created_at.clone(),
        total: row.total,
        completed: row.completed,
        failed: row.failed,
        items: parse_list(&row.id, "items", &row.items_json)?,
        logs: Some(serde_json::from_str(&row.logs_json).unwrap_or_default()),
    })
}

fn enum_text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn parse_enum<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(text.to_string())).ok()
}

impl<S: CoreState + Send + Sync + 'static> EnginePorts for StatePorts<S> {
    fn transfer(
        &self,
        account_id: String,
        source_url: String,
        target_folder_ref: String,
        title: String,
    ) -> PortFuture<'_, Result<TransferOutcome, BackendClientError>> {
        Box::pin(async move {
            transfer_account_share(
                &self.state,
                &self.limiter,
                account_id,
                &source_url,
                &target_folder_ref,
                &title,
            )
            .await
            .map(|result| TransferOutcome {
                share_url: result.share_url,
                saved_fids: result.saved_fids,
            })
        })
    }

    fn transfer_with(
        &self,
        request: TransferRequest,
    ) -> PortFuture<'_, Result<TransferOutcome, BackendClientError>> {
        Box::pin(async move {
            let hook = self.share_hook.as_ref().map(|hook| ShareHookCall {
                hook: Arc::clone(hook),
                batch_id: request.batch_id.clone(),
                item_id: request.item_id.clone(),
                extensions: request.extensions.clone(),
                notices: Arc::clone(&request.notices),
            });
            transfer_account_share_with(
                &self.state,
                &self.limiter,
                request.account_id,
                &request.source_url,
                &request.target_folder_ref,
                &request.title,
                hook,
            )
            .await
            .map(|result| TransferOutcome {
                share_url: result.share_url,
                saved_fids: result.saved_fids,
            })
        })
    }

    fn api_key_configured(&self) -> PortFuture<'_, bool> {
        Box::pin(async move { backend_auth(&self.state).await.is_ok() })
    }

    fn create_original_link(
        &self,
        ydisks_account_id: String,
        title: String,
        share_url: String,
    ) -> PortFuture<'_, Result<String, BackendClientError>> {
        Box::pin(async move {
            let key = backend_auth(&self.state).await?;
            create_original_link(&key, &ydisks_account_id, &title, &share_url).await
        })
    }

    fn create_short_link(
        &self,
        title: String,
        original_link_id: String,
        target: ShortLinkTarget,
    ) -> PortFuture<'_, Result<ShortLinkResult, BackendClientError>> {
        Box::pin(async move {
            let key = backend_auth(&self.state).await?;
            let result = create_short_link(
                &key,
                &title,
                &original_link_id,
                &BackendShortLinkTarget {
                    account_id: target.ydisks_account_id,
                    channel_id: target.channel_id,
                    channel_name: target.channel_name,
                    domain: target.domain,
                },
            )
            .await?;
            Ok(ShortLinkResult {
                channel_id: Some(result.channel_id),
                channel_name: result.channel_name,
                domain: result.domain,
                short_url: result.short_url,
            })
        })
    }

    fn mark_account_attention(&self, account_id: String, reason: String) -> PortFuture<'_, ()> {
        Box::pin(async move {
            if let Err(error) = with_connection(&self.state, "db", move |conn| {
                account_repo::mark_account_attention(conn, &account_id, &reason)
            })
            .await
            {
                tracing::warn!(error = %error, "标记账号需要人工处理失败");
            }
        })
    }

    fn load(&self) -> PortFuture<'_, Result<(Vec<Batch>, Vec<History>), BackendClientError>> {
        Box::pin(async move {
            with_connection(&self.state, "db", |conn| {
                let batches = batch_repo::list_batches(conn)?;
                let history = batch_repo::list_history(conn)?;
                Ok((
                    batches.iter().filter_map(batch_from_row).collect(),
                    history.iter().filter_map(history_from_row).collect(),
                ))
            })
            .await
        })
    }

    fn save_batch(&self, batch: Batch) -> PortFuture<'_, Result<(), BackendClientError>> {
        Box::pin(async move {
            let row = batch_to_row(&batch);
            with_connection(&self.state, "db", move |conn| {
                batch_repo::save_batch(conn, &row)
            })
            .await
        })
    }

    fn archive(
        &self,
        batch_id: String,
        history: History,
    ) -> PortFuture<'_, Result<(), BackendClientError>> {
        Box::pin(async move {
            let row = history_to_row(&history);
            with_connection(&self.state, "db", move |conn| {
                batch_repo::archive_batch(conn, &batch_id, &row)
            })
            .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Core, CredentialSource};
    use std::sync::Arc;

    #[derive(Clone)]
    struct WithSession {
        core: Core,
        source: Arc<dyn CredentialSource>,
    }

    impl CoreState for WithSession {
        fn db_state(&self) -> Option<crate::db::DbState> {
            self.core.db_state()
        }
        fn runtime_config_state(&self) -> Option<crate::runtime_config::RuntimeConfigState> {
            self.core.runtime_config_state()
        }
        fn credential_source(&self) -> Option<Arc<dyn CredentialSource>> {
            Some(self.source.clone())
        }
    }

    struct Fixed(Result<OwnedAuth, BackendClientError>);

    impl CredentialSource for Fixed {
        fn auth(
            &self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<OwnedAuth, BackendClientError>> + Send + '_,
            >,
        > {
            Box::pin(async move { self.0.clone() })
        }
    }

    fn core() -> Core {
        let dir = std::env::temp_dir().join(format!("ydisks-auth-{}", uuid::Uuid::now_v7()));
        Core::open(&dir.join("data"), &dir.join("config")).unwrap()
    }

    #[tokio::test]
    async fn local_api_key_is_used_without_a_source() {
        let core = core();
        assert_eq!(backend_auth(&core).await.unwrap_err().code, 401);
        with_connection(&core, "settings", |conn| {
            settings_repo::save_api_key(conn, "sk-1")
        })
        .await
        .unwrap();
        assert_eq!(
            backend_auth(&core).await.unwrap(),
            OwnedAuth::ApiKey("sk-1".into())
        );
    }

    #[tokio::test]
    async fn credential_source_overrides_the_local_key() {
        let core = core();
        with_connection(&core, "settings", |conn| {
            settings_repo::save_api_key(conn, "sk-1")
        })
        .await
        .unwrap();
        let ok = WithSession {
            core: core.clone(),
            source: Arc::new(Fixed(Ok(OwnedAuth::Bearer("tok".into())))),
        };
        assert_eq!(
            backend_auth(&ok).await.unwrap(),
            OwnedAuth::Bearer("tok".into())
        );
        // 其余状态照常委托给内部的 Core。
        assert!(ok.db_state().is_some() && ok.runtime_config_state().is_some());
        let failing = WithSession {
            core,
            source: Arc::new(Fixed(Err(backend_error(
                "auth",
                401,
                "请先登录 Ydisks 账号",
            )))),
        };
        assert_eq!(
            backend_auth(&failing).await.unwrap_err().message,
            "请先登录 Ydisks 账号"
        );
    }
}
