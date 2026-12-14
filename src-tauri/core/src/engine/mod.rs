//! 批量转存引擎（Rust 侧的状态机）。
//!
//! 引擎拥有全部批次与历史，由后台任务按固定节拍驱动：推进队列项状态、发起转存、
//! 登记后台原始链接与短链、完成后归档到历史并落库。界面（Tauri 窗口或 Web）只负责
//! 展示快照和发出创建 / 暂停 / 继续 / 重试 / 取消指令，页面关闭不影响批次继续推进。
//!
//! 外部副作用（转存、后台调用、持久化、账号状态）都通过 [`EnginePorts`] 注入，
//! 所以整套状态机可以用假端口在单测里完整跑通。

pub mod model;
pub mod ports;
pub mod reducer;

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;

use crate::error::BackendClientError;
use crate::events::EventSink;
use model::*;
use reducer::*;

/// 事件名：批次快照变化（负载为 `Vec<Batch>`）。
pub const EVENT_STATE: &str = "engine-state";
/// 事件名：历史变化（负载为 `Vec<History>`）。
pub const EVENT_HISTORY: &str = "engine-history";
/// 事件名：创建了短链（负载 `{ "count": n }`），界面据此乐观扣减额度。
pub const EVENT_SHORT_LINK_CREATED: &str = "engine-short-link-created";
/// 事件名：批次已完成并归档（负载 `{ "id": ... }`），界面据此与线上同步额度。
pub const EVENT_BATCH_COMPLETED: &str = "engine-batch-completed";
/// 事件名：网盘账号状态被引擎改变（登录态失效），界面需重新读取账号。
pub const EVENT_ACCOUNTS_CHANGED: &str = "engine-accounts-changed";
/// 事件名：需要提示用户的错误（负载 `{ "message": ... }`）。
pub const EVENT_ERROR: &str = "engine-error";

/// 端口方法返回的异步结果（对象安全，不依赖 `async_trait`）。
pub type PortFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 一次转存的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferOutcome {
    /// 转存后我的网盘的分享链接。
    pub share_url: String,
    /// 被分享的文件在我的网盘里的 ID。
    pub saved_fids: Vec<String>,
}

/// 一条转存成功后通知宿主的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferSucceeded {
    pub batch_id: String,
    pub item_id: String,
    pub account_id: String,
    pub provider: ProviderTag,
    pub title: String,
    pub share_url: String,
    pub saved_fids: Vec<String>,
}

/// 钩子写入通知（语气, 内容）的共享收集器；引擎在转存结束后把它们写进批次日志。
pub type NoticeSink = Arc<Mutex<Vec<(Tone, String)>>>;

/// 一次转存请求（比 [`EnginePorts::transfer`] 多带了批次上下文）。
#[derive(Debug, Clone)]
pub struct TransferRequest {
    pub account_id: String,
    pub source_url: String,
    pub target_folder_ref: String,
    pub title: String,
    pub batch_id: String,
    pub item_id: String,
    /// 批次上宿主附加的不透明数据。
    pub extensions: Option<serde_json::Value>,
    /// 钩子产生的提示与警告写到这里，不影响转存成败。
    pub notices: NoticeSink,
}

/// 「存入之后、建分享之前」钩子的上下文。
#[derive(Debug, Clone)]
pub struct BeforeShare {
    pub batch_id: String,
    pub item_id: String,
    pub account_id: String,
    pub provider: crate::types::Provider,
    pub target_folder_ref: String,
    pub title: String,
    /// 刚存入网盘的文件 ID。
    pub saved_fids: Vec<String>,
    pub extensions: Option<serde_json::Value>,
}

/// 钩子的返回：最终要分享的文件 ID（为空时按原 ID 分享），以及要记到批次日志里的提示（信息）与警告。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BeforeShareOutcome {
    pub share_fids: Vec<String>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

/// 宿主在「存入」和「建分享」之间插入处理的钩子（Lite 不设置，行为不变）。
/// 它运行在账号出口内；实现应自行吞掉错误并以警告返回，不要让分享因此中断。
pub trait ShareHook: Send + Sync + 'static {
    fn before_share(&self, ctx: BeforeShare) -> PortFuture<'_, BeforeShareOutcome>;
}

/// 宿主对引擎事件的可选观察者（Lite 不设置；下游用它把转存结果写入自己的存储）。
/// 实现应自行吞掉错误：观察者失败不得影响转存本身。
pub trait EngineObserver: Send + Sync + 'static {
    /// 一条资源转存成功、分享链接已生成之后调用。
    fn transfer_succeeded(&self, event: TransferSucceeded) -> PortFuture<'_, ()>;
}

/// 引擎的外部副作用。
pub trait EnginePorts: Send + Sync + 'static {
    /// 把分享内容转存到目标目录并创建我的网盘分享链接（含按平台限速）。
    fn transfer(
        &self,
        account_id: String,
        source_url: String,
        target_folder_ref: String,
        title: String,
    ) -> PortFuture<'_, Result<TransferOutcome, BackendClientError>>;
    /// 带批次上下文的转存；默认忽略上下文，直接走 [`EnginePorts::transfer`]。
    fn transfer_with(
        &self,
        request: TransferRequest,
    ) -> PortFuture<'_, Result<TransferOutcome, BackendClientError>> {
        self.transfer(
            request.account_id,
            request.source_url,
            request.target_folder_ref,
            request.title,
        )
    }
    /// 是否已配置 API Key（决定是否登记后台）。
    fn api_key_configured(&self) -> PortFuture<'_, bool>;
    /// 登记后台原始链接，返回其 ID。
    fn create_original_link(
        &self,
        ydisks_account_id: String,
        title: String,
        share_url: String,
    ) -> PortFuture<'_, Result<String, BackendClientError>>;
    /// 创建一个渠道短链。
    fn create_short_link(
        &self,
        title: String,
        original_link_id: String,
        target: ShortLinkTarget,
    ) -> PortFuture<'_, Result<ShortLinkResult, BackendClientError>>;
    /// 把网盘账号标记为需要人工处理（登录态失效）。
    fn mark_account_attention(&self, account_id: String, reason: String) -> PortFuture<'_, ()>;
    /// 读取已持久化的批次与历史。
    fn load(&self) -> PortFuture<'_, Result<(Vec<Batch>, Vec<History>), BackendClientError>>;
    /// 保存（upsert）一个批次。
    fn save_batch(&self, batch: Batch) -> PortFuture<'_, Result<(), BackendClientError>>;
    /// 原子地写入历史并删除对应批次。
    fn archive(
        &self,
        batch_id: String,
        history: History,
    ) -> PortFuture<'_, Result<(), BackendClientError>>;
}

/// Tauri 托管的引擎句柄。
#[cfg(feature = "tauri")]
pub struct EngineHandle(pub Arc<BatchEngine>);

/// 把引擎事件转发给 Tauri 窗口。
#[cfg(feature = "tauri")]
struct TauriEvents(tauri::AppHandle);

#[cfg(feature = "tauri")]
impl EventSink for TauriEvents {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        use tauri::Emitter;
        if let Err(error) = self.0.emit(event, payload) {
            tracing::warn!(event, error = %error, "转发引擎事件失败");
        }
    }
}

/// 用生产端口构造引擎（桌面与服务端共用）；调用方随后 `load()` 并 `start()`。
pub fn build_engine<S>(
    state: S,
    limiter: crate::rate_limit::TransferRateLimiter,
    events: Arc<dyn EventSink>,
) -> Arc<BatchEngine>
where
    S: crate::state::CoreState + Send + Sync + 'static,
{
    build_engine_with_observer(state, limiter, events, None)
}

/// 同 [`build_engine`]，并设置宿主观察者（Pro 用它把转存结果写入分享台账）。
pub fn build_engine_with_observer<S>(
    state: S,
    limiter: crate::rate_limit::TransferRateLimiter,
    events: Arc<dyn EventSink>,
    observer: Option<Arc<dyn EngineObserver>>,
) -> Arc<BatchEngine>
where
    S: crate::state::CoreState + Send + Sync + 'static,
{
    build_engine_with_hooks(state, limiter, events, observer, None)
}

/// 同 [`build_engine_with_observer`]，并设置「存入后、建分享前」钩子。
pub fn build_engine_with_hooks<S>(
    state: S,
    limiter: crate::rate_limit::TransferRateLimiter,
    events: Arc<dyn EventSink>,
    observer: Option<Arc<dyn EngineObserver>>,
    share_hook: Option<Arc<dyn ShareHook>>,
) -> Arc<BatchEngine>
where
    S: crate::state::CoreState + Send + Sync + 'static,
{
    let mut ports = ports::StatePorts::new(state, limiter);
    if let Some(hook) = share_hook {
        ports = ports.with_share_hook(hook);
    }
    BatchEngine::with_observer(
        Arc::new(ports),
        events,
        EngineConfig::default(),
        observer,
    )
}

/// 恢复持久化批次并开始驱动（后台任务）。
pub fn load_and_start(engine: &Arc<BatchEngine>) {
    let engine = Arc::clone(engine);
    crate::rt::spawn(async move {
        if let Err(error) = engine.load().await {
            tracing::error!(error = %error, "恢复批次失败");
        }
        engine.start();
    });
}

/// 桌面端启动引擎：托管句柄、恢复持久化批次并开始驱动。须在数据库初始化之后调用。
#[cfg(feature = "tauri")]
pub fn start_desktop(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::Manager;
    let handle = app.handle().clone();
    let limiter = handle
        .state::<crate::rate_limit::TransferRateLimiter>()
        .inner()
        .clone();
    let engine = build_engine(handle.clone(), limiter, Arc::new(TauriEvents(handle)));
    app.manage(EngineHandle(Arc::clone(&engine)));
    load_and_start(&engine);
    Ok(())
}

/// 引擎配置。
#[derive(Debug, Clone, Copy)]
pub struct EngineConfig {
    /// 推进节拍。默认 1.6 秒，与原前端轮询一致。
    pub tick: Duration,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            tick: Duration::from_millis(1600),
        }
    }
}

/// 引擎当前状态快照。
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// 运行中的批次。
    pub batches: Vec<Batch>,
    /// 历史记录。
    pub histories: Vec<History>,
}

#[derive(Default)]
struct Inner {
    batches: Vec<Batch>,
    histories: Vec<History>,
    /// 正在进行外部调用的请求键，保证同一项不会被重复发起。
    in_flight: HashSet<String>,
    /// 正在归档的批次。
    archiving: HashSet<String>,
    /// 待落库的批次。
    dirty: HashSet<String>,
    /// 当前后台剩余短链额度，用于释放等待额度的项。
    available_short_links: i64,
    state_changed: bool,
    history_changed: bool,
    stopped: bool,
}

/// 批量转存引擎。
pub struct BatchEngine {
    ports: Arc<dyn EnginePorts>,
    events: Arc<dyn EventSink>,
    config: EngineConfig,
    observer: Option<Arc<dyn EngineObserver>>,
    inner: Mutex<Inner>,
}

/// 一次后台链接创建操作的结果。
enum LinkOutcome {
    Original(String),
    Short(ShortLinkResult),
    Complete,
}

impl BatchEngine {
    /// 创建引擎（尚未加载数据，也未启动驱动循环）。
    pub fn new(
        ports: Arc<dyn EnginePorts>,
        events: Arc<dyn EventSink>,
        config: EngineConfig,
    ) -> Arc<Self> {
        Self::with_observer(ports, events, config, None)
    }

    /// 同 [`BatchEngine::new`]，并设置宿主观察者。
    pub fn with_observer(
        ports: Arc<dyn EnginePorts>,
        events: Arc<dyn EventSink>,
        config: EngineConfig,
        observer: Option<Arc<dyn EngineObserver>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            ports,
            events,
            config,
            observer,
            inner: Mutex::new(Inner::default()),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // 锁内只做内存计算，不会 panic；即便毒化也继续使用其中数据。
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 从持久化存储恢复批次与历史（启动时调用一次）。
    pub async fn load(&self) -> Result<(), BackendClientError> {
        let (batches, histories) = self.ports.load().await?;
        {
            let mut inner = self.lock();
            if inner.batches.is_empty() {
                inner.batches = normalize_platform_queues(batches);
                inner.state_changed = true;
            }
            if inner.histories.is_empty() {
                inner.histories = histories;
                inner.history_changed = true;
            }
        }
        self.emit_changes();
        Ok(())
    }

    /// 当前状态快照。
    pub fn snapshot(&self) -> Snapshot {
        let inner = self.lock();
        Snapshot {
            batches: inner.batches.clone(),
            histories: inner.histories.clone(),
        }
    }

    /// 启动后台驱动循环。
    pub fn start(self: &Arc<Self>) {
        let engine = Arc::clone(self);
        crate::rt::spawn(async move {
            loop {
                tokio::time::sleep(engine.config.tick).await;
                if engine.lock().stopped {
                    break;
                }
                engine.tick().await;
            }
        });
    }

    /// 停止驱动循环（进行中的外部调用会自然结束）。
    pub fn stop(&self) {
        self.lock().stopped = true;
    }

    // === 对外指令 ===

    /// 创建批次并立即开始驱动。
    pub fn create_batch(self: &Arc<Self>, draft: BatchDraft) -> Batch {
        let batch = {
            let mut inner = self.lock();
            let batch = create_batch(&draft, &inner.batches);
            let mut next = vec![batch.clone()];
            next.extend(inner.batches.drain(..));
            inner.batches = normalize_platform_queues(next);
            inner.dirty.insert(batch.id.clone());
            inner.state_changed = true;
            // 返回规整后的版本（排队批次的序号可能已更新）。
            inner
                .batches
                .iter()
                .find(|b| b.id == batch.id)
                .cloned()
                .unwrap_or(batch)
        };
        self.after_mutation();
        batch
    }

    /// 暂停批次。
    pub fn pause_batch(self: &Arc<Self>, batch_id: &str) {
        self.update_batch(batch_id, |batch| reduce_pause(batch));
    }

    /// 继续批次：同平台已有阻塞批次则排队。
    pub fn continue_batch(self: &Arc<Self>, batch_id: &str) {
        {
            let mut inner = self.lock();
            let Some(provider) = inner
                .batches
                .iter()
                .find(|b| b.id == batch_id)
                .map(|b| b.provider)
            else {
                return;
            };
            let blocker = has_same_platform_blocker(&inner.batches, batch_id, provider);
            let next: Vec<Batch> = inner
                .batches
                .iter()
                .map(|b| {
                    if b.id == batch_id {
                        reduce_continue(b, blocker)
                    } else {
                        b.clone()
                    }
                })
                .collect();
            inner.batches = normalize_platform_queues(next);
            inner.dirty.insert(batch_id.to_string());
            inner.state_changed = true;
        }
        self.after_mutation();
    }

    /// 重试整批。
    pub fn retry_batch(self: &Arc<Self>, batch_id: &str) {
        self.update_batch(batch_id, |batch| reduce_retry_batch(batch));
    }

    /// 重试单条。
    pub fn retry_item(self: &Arc<Self>, batch_id: &str, item_id: &str) {
        let item_id = item_id.to_string();
        self.update_batch(batch_id, move |batch| reduce_retry_item(batch, &item_id));
    }

    /// 取消批次：未完成项记为失败并转入历史。批次不存在返回 `Ok(false)`。
    pub async fn cancel_batch(
        self: &Arc<Self>,
        batch_id: &str,
    ) -> Result<bool, BackendClientError> {
        let Some(batch) = self
            .lock()
            .batches
            .iter()
            .find(|b| b.id == batch_id)
            .cloned()
        else {
            return Ok(false);
        };
        let history = batch_to_history(&batch, HistoryStatus::Failed);
        self.ports
            .archive(batch_id.to_string(), history.clone())
            .await?;
        {
            let mut inner = self.lock();
            inner.histories.insert(0, history);
            inner.batches.retain(|b| b.id != batch_id);
            let batches = std::mem::take(&mut inner.batches);
            inner.batches = normalize_platform_queues(batches);
            inner.dirty.remove(batch_id);
            inner.state_changed = true;
            inner.history_changed = true;
        }
        self.after_mutation();
        Ok(true)
    }

    /// 更新后台剩余短链额度，并释放等待额度的项。
    pub fn set_available_short_links(self: &Arc<Self>, available: i64) {
        {
            let mut inner = self.lock();
            inner.available_short_links = available;
            let mut batches = std::mem::take(&mut inner.batches);
            let before: Vec<Batch> = batches.clone();
            release_waiting_quota(&mut batches, available);
            for (old, new) in before.iter().zip(batches.iter()) {
                if old != new {
                    inner.dirty.insert(new.id.clone());
                    inner.state_changed = true;
                }
            }
            inner.batches = batches;
        }
        self.after_mutation();
    }

    fn update_batch(self: &Arc<Self>, batch_id: &str, updater: impl FnOnce(&Batch) -> Batch) {
        {
            let mut inner = self.lock();
            let Some(index) = inner.batches.iter().position(|b| b.id == batch_id) else {
                return;
            };
            let updated = updater(&inner.batches[index]);
            inner.batches[index] = updated;
            let batches = std::mem::take(&mut inner.batches);
            inner.batches = normalize_platform_queues(batches);
            inner.dirty.insert(batch_id.to_string());
            inner.state_changed = true;
        }
        self.after_mutation();
    }

    /// 指令执行后：广播变化并立即评估一次副作用，不必等下一个节拍。
    fn after_mutation(self: &Arc<Self>) {
        self.emit_changes();
        // 立刻落库，不等下一个节拍：否则刚创建批次就关闭应用会丢失它。
        let engine = Arc::clone(self);
        crate::rt::spawn(async move { engine.save_dirty().await });
        self.drive();
    }

    // === 驱动 ===

    /// 一个节拍：推进各批次状态，落库，广播，发起副作用。
    pub async fn tick(self: &Arc<Self>) {
        {
            let mut inner = self.lock();
            let advanced: Vec<Batch> = inner.batches.iter().map(advance_local_batch).collect();
            let next = normalize_platform_queues(advanced);
            for (old, new) in inner.batches.clone().iter().zip(next.iter()) {
                if old != new {
                    inner.dirty.insert(new.id.clone());
                    inner.state_changed = true;
                }
            }
            inner.batches = next;
        }
        self.save_dirty().await;
        self.emit_changes();
        self.drive();
    }

    /// 评估并发起副作用：转存、后台链接、完成归档。只在锁内做决策，外部调用都在新任务里。
    pub fn drive(self: &Arc<Self>) {
        let mut transfers = Vec::new();
        let mut links = Vec::new();
        let mut completions = Vec::new();
        {
            let mut inner = self.lock();
            let snapshot = inner.batches.clone();
            for batch in snapshot {
                if batch.local_engine && batch.status == BatchStatus::Running {
                    if let Some(item) = find_item_to_transfer(&batch).cloned() {
                        let key = format!("transfer:{}:{}", batch.id, item.id);
                        if inner.in_flight.insert(key.clone()) {
                            push_log(
                                &mut inner,
                                &batch.id,
                                Tone::Info,
                                "开始转存到我的网盘",
                                Some(&item.title),
                            );
                            transfers.push((
                                key,
                                batch.id.clone(),
                                item,
                                batch.target_folder_ref.clone(),
                            ));
                        }
                    }
                    if let Some(item) = find_item_to_shortlink(&batch).cloned() {
                        let key = format!("{}:{}", batch.id, item.id);
                        if inner.in_flight.insert(key.clone()) {
                            let completed: HashSet<String> = item
                                .short_links
                                .iter()
                                .flatten()
                                .map(|l| {
                                    format!(
                                        "{}:{}",
                                        l.channel_id.clone().unwrap_or_default(),
                                        l.domain
                                    )
                                })
                                .collect();
                            let next_target = batch
                                .short_link_targets
                                .iter()
                                .find(|t| {
                                    !completed.contains(&format!("{}:{}", t.channel_id, t.domain))
                                })
                                .cloned();
                            let creating_original = item.original_link_id.is_none();
                            let message = if creating_original {
                                "开始登记后台原始链接".to_string()
                            } else if let Some(target) = &next_target {
                                format!("开始创建渠道短链：{}", target.channel_name)
                            } else {
                                "后台链接创建完成".to_string()
                            };
                            push_log(
                                &mut inner,
                                &batch.id,
                                Tone::Info,
                                message,
                                Some(&item.title),
                            );
                            let step = if creating_original {
                                "当前处理：登记后台原始链接".to_string()
                            } else if let Some(target) = &next_target {
                                format!("当前处理：创建 {} 短链", target.channel_name)
                            } else {
                                "后台链接创建完成".to_string()
                            };
                            let status = if creating_original {
                                TaskStatus::CreatingOriginal
                            } else {
                                TaskStatus::CreatingShortlink
                            };
                            apply_item(&mut inner, &batch.id, &item.id, move |current| QueueItem {
                                status,
                                step,
                                progress: 85.0,
                                ..current
                            });
                            links.push((
                                key,
                                batch.id.clone(),
                                item,
                                next_target,
                                batch.ydisks_account_id.clone(),
                            ));
                        }
                    }
                }
            }
            let complete: Vec<Batch> = inner
                .batches
                .iter()
                .filter(|b| is_batch_complete(b))
                .cloned()
                .collect();
            for batch in complete {
                if inner.archiving.insert(batch.id.clone()) {
                    completions.push(batch);
                }
            }
        }
        for (key, batch_id, item, folder) in transfers {
            let engine = Arc::clone(self);
            crate::rt::spawn(async move { engine.run_transfer(key, batch_id, item, folder).await });
        }
        for (key, batch_id, item, target, ydisks_account_id) in links {
            let engine = Arc::clone(self);
            crate::rt::spawn(async move {
                engine
                    .run_link(key, batch_id, item, target, ydisks_account_id)
                    .await
            });
        }
        for batch in completions {
            let engine = Arc::clone(self);
            crate::rt::spawn(async move { engine.run_archive(batch).await });
        }
        self.emit_changes();
    }

    async fn run_transfer(
        self: Arc<Self>,
        key: String,
        batch_id: String,
        item: QueueItem,
        target_folder_ref: String,
    ) {
        let account_id = item.account_id.clone().unwrap_or_default();
        let notices: NoticeSink = Arc::new(Mutex::new(Vec::new()));
        let extensions = self
            .lock()
            .batches
            .iter()
            .find(|b| b.id == batch_id)
            .and_then(|b| b.extensions.clone());
        let result = if item.provider == ProviderTag::Unknown {
            Err(crate::error::backend_error(
                "transfer",
                -3,
                "无法识别网盘平台",
            ))
        } else {
            self.ports
                .transfer_with(TransferRequest {
                    account_id: account_id.clone(),
                    source_url: item.source_url.clone(),
                    target_folder_ref,
                    title: item.title.clone(),
                    batch_id: batch_id.clone(),
                    item_id: item.id.clone(),
                    extensions,
                    notices: Arc::clone(&notices),
                })
                .await
        };
        let hook_notices: Vec<(Tone, String)> =
            std::mem::take(&mut *notices.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if !hook_notices.is_empty() {
            let mut inner = self.lock();
            for (tone, message) in hook_notices {
                push_log(&mut inner, &batch_id, tone, message, Some(&item.title));
            }
        }
        match result {
            Ok(outcome) => {
                if let Some(observer) = &self.observer {
                    observer
                        .transfer_succeeded(TransferSucceeded {
                            batch_id: batch_id.clone(),
                            item_id: item.id.clone(),
                            account_id: account_id.clone(),
                            provider: item.provider,
                            title: item.title.clone(),
                            share_url: outcome.share_url.clone(),
                            saved_fids: outcome.saved_fids.clone(),
                        })
                        .await;
                }
                let configured = self.ports.api_key_configured().await;
                let mut inner = self.lock();
                // 批次已被取消或归档时丢弃结果。
                if let Some(batch) = inner.batches.iter().find(|b| b.id == batch_id).cloned() {
                    push_log(
                        &mut inner,
                        &batch_id,
                        Tone::Success,
                        format!("转存完成：{}", outcome.share_url),
                        Some(&item.title),
                    );
                    {
                        if configured && batch.ydisks_account_id.trim().is_empty() {
                            push_log(
                                &mut inner,
                                &batch_id,
                                Tone::Warning,
                                "已连接 Ydisks，但本批次未绑定后台账号，跳过原始链接登记",
                                Some(&item.title),
                            );
                        }
                        // 仅转存模式（无 API Key 或未绑定后台账号）直接完成；否则交给后台登记。
                        let next = derive_transfer_success(&batch, configured);
                        let share_url = outcome.share_url.clone();
                        let saved_fids = outcome.saved_fids.clone();
                        apply_item(&mut inner, &batch_id, &item.id, move |current| QueueItem {
                            error: None,
                            progress: next.progress,
                            share_url: Some(share_url),
                            saved_fids: Some(saved_fids),
                            status: next.status,
                            step: next.step,
                            ..current
                        });
                    }
                }
            }
            Err(error) => {
                let message = format_backend_error(&error);
                tracing::error!(batch_id = %batch_id, item_id = %item.id, title = %item.title, message = %message, "[Ydisks Transfer] 转存失败");
                let auth_error = is_credential_error_message(&message);
                let exists = self.lock().batches.iter().any(|b| b.id == batch_id);
                if exists {
                    if auth_error && !account_id.is_empty() {
                        self.ports
                            .mark_account_attention(account_id.clone(), message.clone())
                            .await;
                        self.events
                            .emit(EVENT_ACCOUNTS_CHANGED, serde_json::json!({}));
                    }
                    let mut inner = self.lock();
                    push_log(
                        &mut inner,
                        &batch_id,
                        Tone::Danger,
                        format!("转存失败：{message}"),
                        Some(&item.title),
                    );
                    let failure = message.clone();
                    apply_item(&mut inner, &batch_id, &item.id, move |current| QueueItem {
                        error: Some(failure),
                        progress: 45.0,
                        status: if auth_error {
                            TaskStatus::ManualRequired
                        } else {
                            TaskStatus::WaitingRetry
                        },
                        step: if auth_error {
                            "等待人工处理"
                        } else {
                            "等待重试"
                        }
                        .to_string(),
                        ..current
                    });
                }
            }
        }
        self.finish_effect(&key).await;
    }

    async fn run_link(
        self: Arc<Self>,
        key: String,
        batch_id: String,
        item: QueueItem,
        next_target: Option<ShortLinkTarget>,
        ydisks_account_id: String,
    ) {
        let operation: Result<LinkOutcome, BackendClientError> = if item.original_link_id.is_none()
        {
            self.ports
                .create_original_link(
                    ydisks_account_id,
                    item.title.clone(),
                    item.share_url.clone().unwrap_or(item.source_url.clone()),
                )
                .await
                .map(LinkOutcome::Original)
        } else if let Some(target) = next_target.clone() {
            self.ports
                .create_short_link(
                    item.title.clone(),
                    item.original_link_id.clone().unwrap_or_default(),
                    target,
                )
                .await
                .map(LinkOutcome::Short)
        } else {
            Ok(LinkOutcome::Complete)
        };
        match operation {
            Ok(outcome) => {
                let mut short_created = false;
                let existing = self
                    .lock()
                    .batches
                    .iter()
                    .find(|b| b.id == batch_id)
                    .cloned();
                let Some(batch) = existing else {
                    // 批次已被取消或归档，丢弃结果。
                    self.finish_effect(&key).await;
                    return;
                };
                {
                    let mut inner = self.lock();
                    match outcome {
                        LinkOutcome::Original(original_link_id) => {
                            apply_item(&mut inner, &batch_id, &item.id, move |current| QueueItem {
                                original_link_id: Some(original_link_id),
                                status: TaskStatus::CreatingShortlink,
                                progress: 75.0,
                                step: "原始链接已登记".to_string(),
                                ..current
                            });
                        }
                        other => {
                            let current_links = batch
                                .items
                                .iter()
                                .find(|i| i.id == item.id)
                                .and_then(|i| i.short_links.clone())
                                .unwrap_or_default();
                            let mut short_links = current_links;
                            if let LinkOutcome::Short(link) = other {
                                short_created = true;
                                short_links.push(link);
                            }
                            let complete = next_target.is_none()
                                || short_links.len() >= batch.short_link_targets.len();
                            let target_name = next_target
                                .as_ref()
                                .map(|t| t.channel_name.clone())
                                .unwrap_or_default();
                            push_log(
                                &mut inner,
                                &batch_id,
                                Tone::Success,
                                if complete {
                                    format!("后台创建完成：{} 个短链", short_links.len())
                                } else {
                                    format!("渠道短链创建完成：{target_name}")
                                },
                                Some(&item.title),
                            );
                            apply_item(&mut inner, &batch_id, &item.id, move |current| QueueItem {
                                error: None,
                                progress: if complete { 100.0 } else { 85.0 },
                                short_url: short_links.first().map(|l| l.short_url.clone()),
                                step: if complete {
                                    if short_links.is_empty() {
                                        "原始链接登记完成"
                                    } else {
                                        "短链创建完成"
                                    }
                                } else {
                                    "继续创建渠道短链"
                                }
                                .to_string(),
                                status: if complete {
                                    TaskStatus::Done
                                } else {
                                    TaskStatus::CreatingShortlink
                                },
                                short_links: Some(short_links),
                                ..current
                            });
                        }
                    }
                }
                if short_created {
                    self.events
                        .emit(EVENT_SHORT_LINK_CREATED, serde_json::json!({ "count": 1 }));
                }
                // 先把检查点落库，再释放请求键，保证下一阶段不会跑在未持久化的状态上。
                self.save_dirty().await;
            }
            Err(error) => {
                let message = format_backend_error(&error);
                tracing::error!(batch_id = %batch_id, item_id = %item.id, title = %item.title, message = %message, "[Ydisks Transfer] 后台链接创建失败");
                let mut inner = self.lock();
                if inner.batches.iter().any(|b| b.id == batch_id) {
                    push_log(
                        &mut inner,
                        &batch_id,
                        Tone::Danger,
                        format!("后台创建失败：{message}"),
                        Some(&item.title),
                    );
                    apply_item(&mut inner, &batch_id, &item.id, move |current| QueueItem {
                        error: Some(message),
                        progress: 70.0,
                        status: TaskStatus::WaitingRetry,
                        step: "等待重试".to_string(),
                        ..current
                    });
                }
            }
        }
        self.finish_effect(&key).await;
    }

    async fn run_archive(self: Arc<Self>, batch: Batch) {
        let history = batch_to_history(&batch, HistoryStatus::Success);
        match self.ports.archive(batch.id.clone(), history.clone()).await {
            Ok(()) => {
                {
                    let mut inner = self.lock();
                    if !inner.histories.iter().any(|h| h.id == history.id) {
                        inner.histories.insert(0, history);
                    }
                    inner.batches.retain(|b| b.id != batch.id);
                    let batches = std::mem::take(&mut inner.batches);
                    inner.batches = normalize_platform_queues(batches);
                    inner.dirty.remove(&batch.id);
                    inner.archiving.remove(&batch.id);
                    inner.state_changed = true;
                    inner.history_changed = true;
                }
                self.events
                    .emit(EVENT_BATCH_COMPLETED, serde_json::json!({ "id": batch.id }));
            }
            Err(error) => {
                tracing::warn!(batch_id = %batch.id, error = %error, "归档批次失败");
                self.lock().archiving.remove(&batch.id);
                self.events.emit(
                    EVENT_ERROR,
                    serde_json::json!({ "message": "批次已完成，但归档失败，将自动重试" }),
                );
            }
        }
        self.finish_effect("").await;
    }

    /// 一个副作用结束后：释放请求键，落库，广播，并立刻评估下一步。
    async fn finish_effect(self: &Arc<Self>, key: &str) {
        self.save_dirty().await;
        self.lock().in_flight.remove(key);
        self.emit_changes();
        self.drive();
    }

    /// 把待落库的批次写入存储；失败的保留到下次重试。
    async fn save_dirty(&self) {
        let pending: Vec<Batch> = {
            let mut inner = self.lock();
            let ids: Vec<String> = inner.dirty.drain().collect();
            ids.iter()
                .filter_map(|id| inner.batches.iter().find(|b| &b.id == id).cloned())
                .collect()
        };
        for batch in pending {
            let id = batch.id.clone();
            if let Err(error) = self.ports.save_batch(batch).await {
                tracing::warn!(batch_id = %id, error = %error, "保存批次失败");
                self.lock().dirty.insert(id);
            }
        }
    }

    /// 有变化时广播批次与历史快照。
    fn emit_changes(&self) {
        let (batches, histories) = {
            let mut inner = self.lock();
            let batches = std::mem::take(&mut inner.state_changed).then(|| inner.batches.clone());
            let histories =
                std::mem::take(&mut inner.history_changed).then(|| inner.histories.clone());
            (batches, histories)
        };
        if let Some(batches) = batches {
            self.events.emit(
                EVENT_STATE,
                serde_json::to_value(batches).unwrap_or_default(),
            );
        }
        if let Some(histories) = histories {
            self.events.emit(
                EVENT_HISTORY,
                serde_json::to_value(histories).unwrap_or_default(),
            );
        }
    }
}

/// 在锁内给批次追加日志（最多保留 80 条）。
fn push_log(
    inner: &mut Inner,
    batch_id: &str,
    tone: Tone,
    message: impl Into<String>,
    item_title: Option<&str>,
) {
    if let Some(batch) = inner.batches.iter_mut().find(|b| b.id == batch_id) {
        batch.logs = prepend_log(&batch.logs, make_log(tone, message, item_title));
        batch.updated_at = "刚刚".to_string();
        inner.dirty.insert(batch_id.to_string());
        inner.state_changed = true;
    }
}

/// 在锁内更新一个队列项并重算批次派生字段。
fn apply_item(
    inner: &mut Inner,
    batch_id: &str,
    item_id: &str,
    updater: impl FnOnce(QueueItem) -> QueueItem,
) {
    // 调用方都已确认批次还在。
    let index = inner.batches.iter().position(|b| b.id == batch_id).expect("调用方已确认批次存在");
    let updated = reduce_queue_item_update(&inner.batches[index], item_id, updater);
    inner.batches[index] = updated;
    let batches = std::mem::take(&mut inner.batches);
    inner.batches = normalize_platform_queues(batches);
    inner.dirty.insert(batch_id.to_string());
    inner.state_changed = true;
}

#[cfg(test)]
mod ports_mock_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::testing::RecordingEvents;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct FakePorts {
        api_key: bool,
        transfer_error: Option<&'static str>,
        transfers: AtomicUsize,
        originals: AtomicUsize,
        shorts: AtomicUsize,
        saved: Mutex<Vec<String>>,
        archived: Mutex<Vec<String>>,
        attention: Mutex<Vec<String>>,
        /// 登记原始链接时报这个错。
        original_error: Option<&'static str>,
        /// 接下来这么多次归档失败。
        archive_failures: AtomicUsize,
        /// 接下来这么多次保存失败。
        save_failures: AtomicUsize,
        /// 启动时读到的已保存数据。
        loaded: Mutex<Option<(Vec<Batch>, Vec<History>)>>,
        /// 读取已保存数据时报错。
        load_error: bool,
        /// 转存、登记、建短链都要先拿到这把锁：测试持锁即可让网盘 / 后台请求停在半路。
        gate: tokio::sync::Mutex<()>,
        /// 只拦登记原始链接的锁。
        original_gate: tokio::sync::Mutex<()>,
        /// 只拦归档的锁。
        archive_gate: tokio::sync::Mutex<()>,
        /// 带上下文转存时钩子要报的警告。
        hook_warning: Option<&'static str>,
        /// 带上下文转存时看到的批次附加数据。
        seen_extensions: Mutex<Vec<Option<serde_json::Value>>>,
    }

    impl EnginePorts for FakePorts {
        fn transfer_with(
            &self,
            request: TransferRequest,
        ) -> PortFuture<'_, Result<TransferOutcome, BackendClientError>> {
            self.seen_extensions.lock().unwrap().push(request.extensions.clone());
            if let Some(message) = self.hook_warning {
                request.notices.lock().unwrap().push((Tone::Warning, message.to_string()));
                request.notices.lock().unwrap().push((Tone::Info, "广告处理：已完成".to_string()));
            }
            self.transfer(
                request.account_id,
                request.source_url,
                request.target_folder_ref,
                request.title,
            )
        }

        fn transfer(
            &self,
            _a: String,
            _s: String,
            _f: String,
            _t: String,
        ) -> PortFuture<'_, Result<TransferOutcome, BackendClientError>> {
            Box::pin(async move {
                let _gate = self.gate.lock().await;
                self.transfers.fetch_add(1, Ordering::SeqCst);
                match self.transfer_error {
                    Some(message) => Err(crate::error::backend_error("transfer", 500, message)),
                    None => Ok(TransferOutcome {
                        share_url: "https://pan.quark.cn/s/mine".into(),
                        saved_fids: vec!["fid-1".into()],
                    }),
                }
            })
        }
        fn api_key_configured(&self) -> PortFuture<'_, bool> {
            Box::pin(async move { self.api_key })
        }
        fn create_original_link(
            &self,
            _a: String,
            _t: String,
            _s: String,
        ) -> PortFuture<'_, Result<String, BackendClientError>> {
            Box::pin(async move {
                let _gate = self.original_gate.lock().await;
                self.originals.fetch_add(1, Ordering::SeqCst);
                match self.original_error {
                    Some(message) => Err(crate::error::backend_error("backend", 500, message)),
                    None => Ok("L1".into()),
                }
            })
        }
        fn create_short_link(
            &self,
            _t: String,
            _o: String,
            target: ShortLinkTarget,
        ) -> PortFuture<'_, Result<ShortLinkResult, BackendClientError>> {
            Box::pin(async move {
                self.shorts.fetch_add(1, Ordering::SeqCst);
                Ok(ShortLinkResult {
                    channel_id: Some(target.channel_id.clone()),
                    channel_name: target.channel_name,
                    domain: target.domain,
                    short_url: format!("https://s/{}", target.channel_id),
                })
            })
        }
        fn mark_account_attention(&self, id: String, _r: String) -> PortFuture<'_, ()> {
            Box::pin(async move { self.attention.lock().unwrap().push(id) })
        }
        fn load(&self) -> PortFuture<'_, Result<(Vec<Batch>, Vec<History>), BackendClientError>> {
            Box::pin(async move {
                if self.load_error {
                    return Err(crate::error::backend_error("db", -7, "读取失败"));
                }
                Ok(self.loaded.lock().unwrap().take().unwrap_or_default())
            })
        }
        fn save_batch(&self, batch: Batch) -> PortFuture<'_, Result<(), BackendClientError>> {
            Box::pin(async move {
                if take_failure(&self.save_failures) {
                    return Err(crate::error::backend_error("db", -7, "磁盘满"));
                }
                self.saved.lock().unwrap().push(batch.id);
                Ok(())
            })
        }
        fn archive(
            &self,
            id: String,
            _h: History,
        ) -> PortFuture<'_, Result<(), BackendClientError>> {
            Box::pin(async move {
                let _gate = self.archive_gate.lock().await;
                if take_failure(&self.archive_failures) {
                    return Err(crate::error::backend_error("db", -7, "磁盘满"));
                }
                self.archived.lock().unwrap().push(id);
                Ok(())
            })
        }
    }

    /// 还有剩余的失败次数时消耗一次并返回 true。
    fn take_failure(counter: &AtomicUsize) -> bool {
        if counter.load(Ordering::SeqCst) == 0 {
            return false;
        }
        counter.fetch_sub(1, Ordering::SeqCst);
        true
    }

    fn target(id: &str) -> ShortLinkTarget {
        ShortLinkTarget {
            id: id.into(),
            channel_id: id.into(),
            channel_name: id.into(),
            domain: "d".into(),
            ydisks_account_id: "y".into(),
            ydisks_account_name: "Y".into(),
            enabled: true,
        }
    }

    fn draft(ydisks: &str, targets: Vec<ShortLinkTarget>, count: usize) -> BatchDraft {
        BatchDraft {
            provider: ProviderTag::Quark,
            provider_account_id: "acc".into(),
            provider_account_name: "a".into(),
            ydisks_account_id: ydisks.into(),
            ydisks_account_name: "Y".into(),
            target_folder_ref: "r".into(),
            short_link_targets: targets,
            extensions: None,
            resources: (0..count)
                .map(|i| ImportItem {
                    id: format!("I-{i}"),
                    provider: ProviderTag::Quark,
                    account_id: None,
                    source_url: format!("https://pan.quark.cn/s/{i}"),
                    title: format!("t{i}"),
                    valid: true,
                    duplicated: None,
                })
                .collect(),
            executable: count,
            waiting_quota: 0,
        }
    }

    fn engine<P: EnginePorts>(ports: Arc<P>) -> (Arc<BatchEngine>, Arc<RecordingEvents>) {
        let events = Arc::new(RecordingEvents::default());
        (
            BatchEngine::new(ports, events.clone(), EngineConfig::default()),
            events,
        )
    }

    /// 反复驱动节拍，直到条件成立（最多约 2 秒）。
    async fn until(engine: &Arc<BatchEngine>, done: impl Fn(&Snapshot) -> bool) {
        for _ in 0..200 {
            engine.tick().await;
            if done(&engine.snapshot()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(done(&engine.snapshot()), "引擎未在预期时间内到达目标状态：{:?}", engine.snapshot());
    }

    #[tokio::test]
    async fn hook_warnings_reach_the_batch_log_and_extensions_reach_the_ports() {
        let ports = Arc::new(FakePorts { hook_warning: Some("广告处理：删除失败"), ..FakePorts::default() });
        let (engine, _events) = engine(ports.clone());
        let extensions = serde_json::json!({ "adProfile": { "name": "方案甲" } });
        let batch = engine.create_batch(BatchDraft { extensions: Some(extensions.clone()), ..draft("", vec![], 1) });
        assert_eq!(Some(extensions.clone()), batch.extensions);
        until(&engine, |s| s.batches.is_empty() && s.histories.len() == 1).await;
        assert_eq!(vec![Some(extensions)], *ports.seen_extensions.lock().unwrap());
        let snap = engine.snapshot();
        let logs: Vec<&LogEntry> = snap.histories.iter().flat_map(|h| h.logs.iter().flatten()).collect();
        let warning = logs.iter().find(|l| l.message == "广告处理：删除失败").expect("警告应写入日志");
        assert_eq!((Tone::Warning, Some("t0".to_string())), (warning.tone, warning.item_title.clone()));
        let note = logs.iter().find(|l| l.message == "广告处理：已完成").expect("提示应写入日志");
        assert_eq!(Tone::Info, note.tone);
    }

    /// 没有重写 `transfer_with` 的端口（Lite 自己的写法）：带附加数据的批次也照常按 `transfer` 转存。
    struct Plain(Arc<FakePorts>);

    impl EnginePorts for Plain {
        fn transfer(&self, a: String, s: String, f: String, t: String) -> PortFuture<'_, Result<TransferOutcome, BackendClientError>> {
            self.0.transfer(a, s, f, t)
        }
        fn api_key_configured(&self) -> PortFuture<'_, bool> {
            self.0.api_key_configured()
        }
        fn create_original_link(&self, a: String, t: String, s: String) -> PortFuture<'_, Result<String, BackendClientError>> {
            self.0.create_original_link(a, t, s)
        }
        fn create_short_link(&self, t: String, o: String, target: ShortLinkTarget) -> PortFuture<'_, Result<ShortLinkResult, BackendClientError>> {
            self.0.create_short_link(t, o, target)
        }
        fn mark_account_attention(&self, id: String, r: String) -> PortFuture<'_, ()> {
            self.0.mark_account_attention(id, r)
        }
        fn load(&self) -> PortFuture<'_, Result<(Vec<Batch>, Vec<History>), BackendClientError>> {
            self.0.load()
        }
        fn save_batch(&self, batch: Batch) -> PortFuture<'_, Result<(), BackendClientError>> {
            self.0.save_batch(batch)
        }
        fn archive(&self, id: String, h: History) -> PortFuture<'_, Result<(), BackendClientError>> {
            self.0.archive(id, h)
        }
    }

    #[tokio::test]
    async fn ports_without_transfer_with_ignore_the_batch_extensions() {
        let inner = Arc::new(FakePorts::default());
        let (engine, _events) = engine(Arc::new(Plain(inner.clone())));
        let mut with_extensions = draft("", vec![], 1);
        with_extensions.extensions = Some(serde_json::json!({ "host": 1 }));
        engine.create_batch(with_extensions);
        until(&engine, |s| s.batches.is_empty() && s.histories.len() == 1).await;
        assert_eq!(1, inner.transfers.load(Ordering::SeqCst));
        assert!(inner.seen_extensions.lock().unwrap().is_empty(), "默认实现不经过带上下文的路径");

        // 其余端口只是原样转给内部实现。
        let plain = Plain(inner.clone());
        assert!(!plain.api_key_configured().await);
        assert_eq!("L1", plain.create_original_link("a".into(), "t".into(), "s".into()).await.unwrap());
        assert_eq!("https://s/c1", plain.create_short_link("t".into(), "o".into(), target("c1")).await.unwrap().short_url);
        plain.mark_account_attention("acc".into(), "r".into()).await;
        assert_eq!(vec!["acc".to_string()], *inner.attention.lock().unwrap());
        assert!(plain.load().await.unwrap().0.is_empty());
    }

    #[tokio::test]
    async fn batches_without_extensions_pass_none_and_log_no_warning() {
        let ports = Arc::new(FakePorts::default());
        let (engine, _events) = engine(ports.clone());
        engine.create_batch(draft("", vec![], 1));
        until(&engine, |s| s.batches.is_empty() && s.histories.len() == 1).await;
        assert_eq!(vec![None], *ports.seen_extensions.lock().unwrap());
        assert!(engine.snapshot().histories[0].logs.iter().flatten().all(|l| l.tone != Tone::Warning));
    }

    #[tokio::test]
    async fn transfer_only_batch_completes_into_history() {
        let ports = Arc::new(FakePorts::default());
        let (engine, events) = engine(ports.clone());
        engine.create_batch(draft("", vec![], 2));
        until(&engine, |s| s.batches.is_empty() && s.histories.len() == 1).await;
        let snap = engine.snapshot();
        assert_eq!(snap.histories[0].status, HistoryStatus::Success);
        assert_eq!(snap.histories[0].completed, 2);
        assert_eq!(ports.transfers.load(Ordering::SeqCst), 2);
        assert_eq!(ports.originals.load(Ordering::SeqCst), 0);
        assert_eq!(ports.archived.lock().unwrap().len(), 1);
        assert_eq!(events.count(EVENT_BATCH_COMPLETED), 1);
    }

    #[derive(Default)]
    struct RecordingObserver {
        events: Mutex<Vec<TransferSucceeded>>,
    }

    impl EngineObserver for RecordingObserver {
        fn transfer_succeeded(&self, event: TransferSucceeded) -> PortFuture<'_, ()> {
            Box::pin(async move {
                self.events.lock().unwrap().push(event);
            })
        }
    }

    #[tokio::test]
    async fn observer_receives_every_successful_transfer_with_saved_ids() {
        let ports = Arc::new(FakePorts::default());
        let observer = Arc::new(RecordingObserver::default());
        let events = Arc::new(RecordingEvents::default());
        let engine = BatchEngine::with_observer(
            ports.clone(),
            events,
            EngineConfig::default(),
            Some(observer.clone()),
        );
        engine.create_batch(draft("", vec![], 2));
        until(&engine, |s| s.batches.is_empty() && s.histories.len() == 1).await;
        let seen = observer.events.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].share_url, "https://pan.quark.cn/s/mine");
        assert_eq!(seen[0].saved_fids, vec!["fid-1".to_string()]);
        assert_eq!(seen[0].provider, ProviderTag::Quark);
        let history = &engine.snapshot().histories[0];
        assert_eq!(
            history.items[0].saved_fids.as_deref(),
            Some(&["fid-1".to_string()][..])
        );
    }

    #[tokio::test]
    async fn failed_transfer_does_not_notify_the_observer() {
        let ports = Arc::new(FakePorts {
            transfer_error: Some("网络错误"),
            ..Default::default()
        });
        let observer = Arc::new(RecordingObserver::default());
        let engine = BatchEngine::with_observer(
            ports,
            Arc::new(RecordingEvents::default()),
            EngineConfig::default(),
            Some(observer.clone()),
        );
        engine.create_batch(draft("", vec![], 1));
        until(&engine, |s| {
            s.batches[0].items[0].status == TaskStatus::WaitingRetry
        })
        .await;
        assert!(observer.events.lock().unwrap().is_empty());
    }

    #[test]
    fn items_saved_before_saved_fids_existed_still_load() {
        let json = r#"{"id":"i","provider":"quark","sourceUrl":"u","title":"t","status":"done","step":"s","progress":100.0}"#;
        let item: QueueItem = serde_json::from_str(json).unwrap();
        assert!(item.saved_fids.is_none());
    }

    #[tokio::test]
    async fn created_batch_is_persisted_immediately_without_waiting_for_a_tick() {
        let ports = Arc::new(FakePorts::default());
        let (engine, _) = engine(ports.clone());
        let batch = engine.create_batch(draft("", vec![], 1));
        // 不调用 tick：只让后台落库任务有机会运行。
        for _ in 0..50 {
            if ports.saved.lock().unwrap().contains(&batch.id) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("创建批次后没有立刻落库，关闭应用会丢失它");
    }

    #[tokio::test]
    async fn registered_batch_creates_original_and_every_short_link() {
        let ports = Arc::new(FakePorts {
            api_key: true,
            ..Default::default()
        });
        let (engine, events) = engine(ports.clone());
        engine.create_batch(draft("y", vec![target("a"), target("b")], 1));
        until(&engine, |s| s.batches.is_empty() && s.histories.len() == 1).await;
        let history = &engine.snapshot().histories[0];
        let links = history.items[0].short_links.as_ref().unwrap();
        assert_eq!(links.len(), 2);
        assert_eq!(history.items[0].short_url.as_deref(), Some("https://s/a"));
        assert_eq!(ports.originals.load(Ordering::SeqCst), 1);
        assert_eq!(ports.shorts.load(Ordering::SeqCst), 2);
        assert_eq!(events.count(EVENT_SHORT_LINK_CREATED), 2);
    }

    #[tokio::test]
    async fn transfer_failure_waits_for_retry_then_resumes() {
        let ports = Arc::new(FakePorts {
            transfer_error: Some("网络错误"),
            ..Default::default()
        });
        let (engine, _) = engine(ports.clone());
        let batch = engine.create_batch(draft("", vec![], 1));
        until(&engine, |s| {
            s.batches[0].items[0].status == TaskStatus::WaitingRetry
        })
        .await;
        assert_eq!(
            engine.snapshot().batches[0].items[0].error.as_deref(),
            Some("transfer: 网络错误（500）")
        );
        assert!(ports.attention.lock().unwrap().is_empty());
        engine.retry_batch(&batch.id);
        assert_eq!(
            engine.snapshot().batches[0].items[0].status,
            TaskStatus::Pending
        );
    }

    #[tokio::test]
    async fn credential_failure_requires_manual_and_flags_account() {
        let ports = Arc::new(FakePorts {
            transfer_error: Some("Cookie 已失效"),
            ..Default::default()
        });
        let (engine, events) = engine(ports.clone());
        engine.create_batch(draft("", vec![], 1));
        until(&engine, |s| {
            s.batches[0].items[0].status == TaskStatus::ManualRequired
        })
        .await;
        assert_eq!(ports.attention.lock().unwrap().as_slice(), ["acc"]);
        assert_eq!(events.count(EVENT_ACCOUNTS_CHANGED), 1);
    }

    #[tokio::test]
    async fn cancel_archives_as_failed_and_promotes_queue() {
        let ports = Arc::new(FakePorts {
            transfer_error: Some("网络错误"),
            ..Default::default()
        });
        let (engine, _) = engine(ports);
        let first = engine.create_batch(draft("", vec![], 1));
        let second = engine.create_batch(draft("", vec![], 1));
        assert_eq!(
            engine
                .snapshot()
                .batches
                .iter()
                .find(|b| b.id == second.id)
                .unwrap()
                .status,
            BatchStatus::Queued
        );
        assert!(engine.cancel_batch(&first.id).await.unwrap());
        let snap = engine.snapshot();
        assert_eq!(snap.histories[0].status, HistoryStatus::Failed);
        assert_eq!(snap.batches.len(), 1);
        assert_eq!(snap.batches[0].status, BatchStatus::Running);
        assert!(!engine.cancel_batch("missing").await.unwrap());
    }

    #[tokio::test]
    async fn pause_stops_progress() {
        let ports = Arc::new(FakePorts::default());
        let (engine, _) = engine(ports.clone());
        let batch = engine.create_batch(draft("", vec![], 1));
        engine.pause_batch(&batch.id);
        for _ in 0..5 {
            engine.tick().await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(ports.transfers.load(Ordering::SeqCst), 0);
        engine.continue_batch(&batch.id);
        until(&engine, |s| s.histories.len() == 1).await;
    }

    #[tokio::test]
    async fn saved_batches_are_restored_and_the_tick_loop_runs_until_stopped() {
        // 上次关闭时还有一个没跑完的批次与一条历史：启动后恢复并继续执行到归档。
        let ports = Arc::new(FakePorts::default());
        let pending = create_batch(&draft("", vec![], 1), &[]);
        let old = batch_to_history(&pending, HistoryStatus::Failed);
        *ports.loaded.lock().unwrap() = Some((vec![pending.clone()], vec![History { id: "old".into(), ..old }]));
        let events = Arc::new(RecordingEvents::default());
        let engine = BatchEngine::new(ports.clone(), events.clone(), EngineConfig { tick: Duration::from_millis(5) });
        load_and_start(&engine);
        for _ in 0..400 {
            if engine.snapshot().batches.is_empty() && engine.snapshot().histories.len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let snapshot = engine.snapshot();
        assert_eq!((0, 2), (snapshot.batches.len(), snapshot.histories.len()), "{snapshot:?}");
        assert_eq!(1, ports.transfers.load(Ordering::SeqCst));
        engine.stop();
        // 停止后节拍循环退出，不再推进新批次。
        tokio::time::sleep(Duration::from_millis(30)).await;
        engine.create_batch(draft("", vec![], 1));
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(1, ports.transfers.load(Ordering::SeqCst));
        // 已经有数据时再次读取不会覆盖内存里的状态。
        *ports.loaded.lock().unwrap() = Some((vec![], vec![]));
        engine.load().await.unwrap();
        assert_eq!(1, engine.snapshot().batches.len());
    }

    #[tokio::test]
    async fn failed_items_can_be_retried_one_by_one() {
        let ports = Arc::new(FakePorts { transfer_error: Some("网盘空间不足"), ..FakePorts::default() });
        let (engine, _) = engine(ports.clone());
        let batch = engine.create_batch(draft("", vec![], 1));
        until(&engine, |s| s.batches.first().is_some_and(|b| b.items[0].status == TaskStatus::WaitingRetry)).await;
        let item_id = engine.snapshot().batches[0].items[0].id.clone();
        engine.retry_item(&batch.id, &item_id);
        assert_eq!(TaskStatus::Pending, engine.snapshot().batches[0].items[0].status);
        // 批次不存在时什么也不做。
        engine.retry_item("nope", &item_id);
        engine.continue_batch("nope");
    }

    #[tokio::test]
    async fn waiting_items_start_once_short_link_quota_is_available() {
        let ports = Arc::new(FakePorts { api_key: true, ..FakePorts::default() });
        let (engine, _) = engine(ports.clone());
        // 另有一个不等额度的批次：额度恢复时它保持原样。
        let gate = ports.gate.lock().await;
        let other = engine.create_batch(draft("", vec![], 1));
        let mut waiting = draft("Y", vec![target("c1")], 2);
        waiting.executable = 0;
        waiting.waiting_quota = 2;
        let waiting = engine.create_batch(waiting);
        let find = |id: &str| engine.snapshot().batches.into_iter().find(|b| b.id == id).unwrap();
        assert!(find(&waiting.id).items.iter().all(|i| i.status == TaskStatus::WaitingQuota));
        let before = find(&other.id);
        engine.set_available_short_links(10);
        assert!(find(&waiting.id).items.iter().all(|i| i.status != TaskStatus::WaitingQuota));
        assert_eq!(before, find(&other.id));
        drop(gate);
        until(&engine, |s| s.batches.is_empty()).await;
        assert_eq!(2, ports.shorts.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn backend_registration_failures_wait_for_a_retry() {
        let ports = Arc::new(FakePorts { api_key: true, original_error: Some("后台维护中"), ..FakePorts::default() });
        let (engine, _) = engine(ports.clone());
        engine.create_batch(draft("Y", vec![target("c1")], 1));
        until(&engine, |s| s.batches.first().is_some_and(|b| b.items[0].status == TaskStatus::WaitingRetry)).await;
        let batch = &engine.snapshot().batches[0];
        assert!(batch.items[0].error.clone().unwrap_or_default().contains("后台维护中"), "{:?}", batch.items[0].error);
        assert!(batch.logs.iter().any(|l| l.message.starts_with("后台创建失败：")));
    }

    #[tokio::test]
    async fn without_a_bound_backend_account_registration_is_skipped() {
        // 已连接 Ydisks，但批次没选后台账号：只转存，记一条提示。
        let ports = Arc::new(FakePorts { api_key: true, ..FakePorts::default() });
        let (engine, _) = engine(ports.clone());
        engine.create_batch(draft("", vec![], 1));
        until(&engine, |s| s.batches.is_empty()).await;
        assert_eq!(0, ports.originals.load(Ordering::SeqCst));
        assert!(engine.snapshot().histories[0].logs.clone().unwrap_or_default().iter().any(|l| l.message.contains("未绑定后台账号")));
    }

    #[tokio::test]
    async fn unknown_platforms_fail_without_calling_the_drive() {
        let ports = Arc::new(FakePorts::default());
        let (engine, _) = engine(ports.clone());
        let mut unknown = draft("", vec![], 1);
        unknown.provider = ProviderTag::Unknown;
        unknown.resources[0].provider = ProviderTag::Unknown;
        engine.create_batch(unknown);
        until(&engine, |s| s.batches.first().is_some_and(|b| b.items[0].status == TaskStatus::WaitingRetry)).await;
        assert_eq!(0, ports.transfers.load(Ordering::SeqCst));
        assert!(engine.snapshot().batches[0].items[0].error.clone().unwrap_or_default().contains("无法识别网盘平台"));
    }

    #[tokio::test]
    async fn archive_and_save_failures_are_retried() {
        let ports = Arc::new(FakePorts::default());
        ports.archive_failures.store(1, Ordering::SeqCst);
        ports.save_failures.store(1, Ordering::SeqCst);
        let (engine, events) = engine(ports.clone());
        engine.create_batch(draft("", vec![], 1));
        until(&engine, |s| s.batches.is_empty() && s.histories.len() == 1).await;
        // 第一次归档失败：提示用户并自动重试，最终归档成功。
        assert_eq!(1, ports.archived.lock().unwrap().len());
        assert!(events.count(EVENT_ERROR) >= 1);
        assert_eq!(0, ports.save_failures.load(Ordering::SeqCst));
    }

    /// 等后台任务跑一会儿（让被派生的转存 / 建链任务走到锁那里）。
    async fn settle() {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    #[tokio::test]
    async fn results_for_cancelled_batches_are_dropped() {
        // 转存成功 / 失败时批次已被取消：结果丢弃，不报错。
        for error in [None, Some("网盘出错")] {
            let ports = Arc::new(FakePorts { transfer_error: error, ..FakePorts::default() });
            let (engine, _) = engine(ports.clone());
            let gate = ports.gate.lock().await;
            let batch = engine.create_batch(draft("", vec![], 1));
            engine.tick().await;
            engine.tick().await; // 已在进行中的不会重复派发
            settle().await;
            engine.cancel_batch(&batch.id).await.unwrap();
            drop(gate);
            settle().await;
            assert_eq!((0, 1), (engine.snapshot().batches.len(), ports.transfers.load(Ordering::SeqCst)));
        }
        // 登记后台成功 / 失败时批次已被取消。
        for error in [None, Some("后台出错")] {
            let ports = Arc::new(FakePorts { api_key: true, original_error: error, ..FakePorts::default() });
            let (engine, _) = engine(ports.clone());
            let gate = ports.original_gate.lock().await;
            let batch = engine.create_batch(draft("Y", vec![target("c1")], 1));
            until(&engine, |s| s.batches.first().is_some_and(|b| b.items[0].status == TaskStatus::CreatingOriginal)).await;
            engine.tick().await;
            engine.tick().await;
            settle().await;
            engine.cancel_batch(&batch.id).await.unwrap();
            drop(gate);
            settle().await;
            assert_eq!(1, ports.originals.load(Ordering::SeqCst));
        }
    }

    #[tokio::test]
    async fn restored_items_whose_links_are_all_done_finish_cleanly() {
        // 上次退出时短链都建好了、状态还没来得及更新：恢复后直接完成，不重复建链。
        for targets in [vec![], vec![target("c1")]] {
            let ports = Arc::new(FakePorts { api_key: true, ..FakePorts::default() });
            let mut batch = create_batch(&draft("Y", targets.clone(), 1), &[]);
            batch.status = BatchStatus::Running;
            let item = &mut batch.items[0];
            item.status = TaskStatus::CreatingShortlink;
            item.share_url = Some("https://pan.quark.cn/s/mine".into());
            item.original_link_id = Some("L1".into());
            item.short_links = Some(targets.iter().map(|t| ShortLinkResult { channel_id: Some(t.channel_id.clone()), channel_name: t.channel_name.clone(), domain: t.domain.clone(), short_url: "u".into() }).collect());
            *ports.loaded.lock().unwrap() = Some((vec![batch], vec![]));
            let (engine, _) = engine(ports.clone());
            engine.load().await.unwrap();
            until(&engine, |s| s.batches.is_empty()).await;
            assert_eq!((0, 0), (ports.originals.load(Ordering::SeqCst), ports.shorts.load(Ordering::SeqCst)));
        }
        // 读取已保存数据失败：只记日志，引擎照常启动。
        let ports = Arc::new(FakePorts { load_error: true, ..FakePorts::default() });
        let (engine, _) = engine(ports);
        load_and_start(&engine);
        settle().await;
        engine.stop();
    }

    #[tokio::test]
    async fn a_batch_being_archived_is_archived_once_and_its_history_is_not_duplicated() {
        let ports = Arc::new(FakePorts::default());
        // 重启前已完成、且历史里已有同一批次（上次归档写了历史，但没来得及删掉批次）。
        let mut batch = create_batch(&draft("", vec![], 1), &[]);
        batch.items[0].status = TaskStatus::Done;
        let history = batch_to_history(&batch, HistoryStatus::Success);
        *ports.loaded.lock().unwrap() = Some((vec![batch.clone()], vec![history]));
        let (engine, _) = engine(ports.clone());
        let gate = ports.archive_gate.lock().await;
        engine.load().await.unwrap();
        engine.drive();
        settle().await;
        // 归档还卡在半路时再评估一次：不会再起第二个归档。
        engine.drive();
        settle().await;
        drop(gate);
        until(&engine, |s| s.batches.is_empty()).await;
        assert_eq!(vec![batch.id.clone()], *ports.archived.lock().unwrap());
        assert_eq!(1, engine.snapshot().histories.len());
    }

    #[test]
    fn logs_for_a_batch_that_is_gone_are_dropped() {
        let mut inner = Inner::default();
        push_log(&mut inner, "nope", Tone::Info, "迟到的结果", None);
        assert!(inner.batches.is_empty() && inner.dirty.is_empty() && !inner.state_changed);
    }

    #[tokio::test]
    async fn continuing_one_batch_leaves_the_others_alone() {
        let ports = Arc::new(FakePorts::default());
        let (engine, _) = engine(ports.clone());
        let gate = ports.gate.lock().await;
        let first = engine.create_batch(draft("", vec![], 1));
        let second = engine.create_batch(draft("", vec![], 1));
        engine.pause_batch(&second.id);
        engine.continue_batch(&second.id);
        let snapshot = engine.snapshot();
        let other = snapshot.batches.iter().find(|b| b.id == first.id).unwrap();
        assert_eq!(BatchStatus::Running, other.status);
        drop(gate);
    }
}
