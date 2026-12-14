//! 引擎数据模型。JSON 形状（camelCase）与前端既有的 `BatchRecord` / `QueueItem` /
//! `HistoryRecord` 完全一致，所以 SQLite 里已有的 `items_json` / `logs_json` 可以直接读写，
//! 前端也无需改动渲染。

use serde::{Deserialize, Serialize};

/// 网盘平台标识；导入项允许 `unknown`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderTag {
    /// 夸克网盘。
    Quark,
    /// 百度网盘。
    Baidu,
    /// 迅雷网盘。
    Xunlei,
    /// 无法识别的平台。
    Unknown,
}

impl ProviderTag {
    /// 参与平台串行调度的全部平台。
    pub const ALL: [ProviderTag; 3] = [ProviderTag::Quark, ProviderTag::Baidu, ProviderTag::Xunlei];

    /// 界面展示用的中文名。
    pub fn label(&self) -> &'static str {
        match self {
            ProviderTag::Quark => "夸克",
            ProviderTag::Baidu => "百度",
            ProviderTag::Xunlei => "迅雷",
            ProviderTag::Unknown => "未知",
        }
    }
}

/// 队列项状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// 排队等待。
    Pending,
    /// 等待短链额度。
    WaitingQuota,
    /// 等待登录。
    AwaitingLogin,
    /// 转存中。
    Transferring,
    /// 创建我的网盘分享链接（真正发起转存的阶段）。
    Sharing,
    /// 登记后台原始链接。
    CreatingOriginal,
    /// 创建渠道短链。
    CreatingShortlink,
    /// 需要人工处理。
    ManualRequired,
    /// 等待重试。
    WaitingRetry,
    /// 完成。
    Done,
}

impl TaskStatus {
    /// 是否处于仍在推进流程的活跃状态。
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            TaskStatus::Pending
                | TaskStatus::AwaitingLogin
                | TaskStatus::Transferring
                | TaskStatus::Sharing
                | TaskStatus::CreatingOriginal
                | TaskStatus::CreatingShortlink
        )
    }
}

/// 批次状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchStatus {
    /// 运行中。
    Running,
    /// 同平台排队。
    Queued,
    /// 已暂停。
    Paused,
    /// 等待短链额度。
    WaitingQuota,
    /// 需要人工处理。
    ManualRequired,
    /// 等待重试。
    WaitingRetry,
}

impl BatchStatus {
    /// 是否占用所属平台（除 `queued` 外都占用）。
    pub fn is_blocking(&self) -> bool {
        !matches!(self, BatchStatus::Queued)
    }
}

/// 日志级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    /// 普通信息。
    Info,
    /// 成功。
    Success,
    /// 失败。
    Danger,
    /// 警告。
    Warning,
}

/// 批次日志条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    /// 日志 ID。
    pub id: String,
    /// 展示时间，`YYYY-MM-DD HH:mm`。
    pub time: String,
    /// 级别。
    pub tone: Tone,
    /// 内容。
    pub message: String,
    /// 关联的资源标题。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_title: Option<String>,
}

/// 短链渠道目标。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortLinkTarget {
    /// 目标 ID。
    pub id: String,
    /// 渠道 ID。
    pub channel_id: String,
    /// 渠道名称。
    pub channel_name: String,
    /// 短链域名。
    pub domain: String,
    /// Ydisks 后台账号 ID。
    pub ydisks_account_id: String,
    /// Ydisks 后台账号名称。
    pub ydisks_account_name: String,
    /// 是否启用。
    pub enabled: bool,
}

/// 单个渠道的短链结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortLinkResult {
    /// 渠道 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    /// 渠道名称。
    pub channel_name: String,
    /// 域名。
    pub domain: String,
    /// 短链地址。
    pub short_url: String,
}

/// 导入项（批次草稿里的资源）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportItem {
    /// 项 ID。
    pub id: String,
    /// 网盘平台。
    pub provider: ProviderTag,
    /// 网盘账号 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    /// 来源分享链接。
    pub source_url: String,
    /// 标题。
    pub title: String,
    /// 是否有效。
    #[serde(default = "default_true")]
    pub valid: bool,
    /// 是否重复。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicated: Option<bool>,
}

fn default_true() -> bool {
    true
}

/// 队列项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueItem {
    /// 项 ID。
    pub id: String,
    /// 网盘平台。
    pub provider: ProviderTag,
    /// 网盘账号 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    /// 来源分享链接。
    pub source_url: String,
    /// 标题。
    pub title: String,
    /// 是否有效。
    #[serde(default = "default_true")]
    pub valid: bool,
    /// 是否重复。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicated: Option<bool>,
    /// 状态。
    pub status: TaskStatus,
    /// 当前步骤说明。
    pub step: String,
    /// 进度百分比。
    pub progress: f64,
    /// 网盘账号名称。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    /// 转存后我的网盘分享链接。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_url: Option<String>,
    /// 转存后被分享的文件在我的网盘里的 ID（宿主可据此重建分享）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_fids: Option<Vec<String>>,
    /// 后台原始链接 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_link_id: Option<String>,
    /// 首个短链。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_url: Option<String>,
    /// 全部渠道短链。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_links: Option<Vec<ShortLinkResult>>,
    /// 失败原因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 运行中的批次。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Batch {
    /// 批次 ID。
    pub id: String,
    /// 状态。
    pub status: BatchStatus,
    /// 网盘平台。
    pub provider: ProviderTag,
    /// 网盘账号名称。
    pub provider_account_name: String,
    /// Ydisks 后台账号 ID，空表示仅转存。
    pub ydisks_account_id: String,
    /// Ydisks 后台账号名称。
    pub ydisks_account_name: String,
    /// 目标目录引用。
    pub target_folder_ref: String,
    /// 短链渠道数量。
    pub short_link_target_count: i64,
    /// 资源总数。
    pub total: i64,
    /// 已完成数。
    pub completed: i64,
    /// 当前处理序号（1 起）。
    pub current_index: i64,
    /// 同平台排队序号。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_position: Option<i64>,
    /// 等待重试数。
    pub retrying: i64,
    /// 等待额度数。
    pub waiting_quota: i64,
    /// 整体进度。
    pub progress: f64,
    /// 当前步骤说明。
    pub current_step: String,
    /// 创建时间。
    pub created_at: String,
    /// 更新时间标签。
    pub updated_at: String,
    /// 是否由本引擎驱动（旧数据可能缺失，缺失按 true）。
    #[serde(default = "default_true")]
    pub local_engine: bool,
    /// 队列项。
    pub items: Vec<QueueItem>,
    /// 日志，新的在前。
    #[serde(default)]
    pub logs: Vec<LogEntry>,
    /// 短链渠道目标。
    #[serde(default)]
    pub short_link_targets: Vec<ShortLinkTarget>,
    /// 宿主附加的不透明数据（引擎不解释，只原样保存并交给 [`super::ShareHook`]）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<serde_json::Value>,
}

/// 历史结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryStatus {
    /// 全部完成。
    Success,
    /// 取消或失败。
    Failed,
}

/// 历史记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    /// 与原批次相同的 ID。
    pub id: String,
    /// 结果。
    pub status: HistoryStatus,
    /// 创建时间。
    pub created_at: String,
    /// 资源总数。
    pub total: i64,
    /// 完成数。
    pub completed: i64,
    /// 失败数。
    pub failed: i64,
    /// 队列项。
    pub items: Vec<QueueItem>,
    /// 日志。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logs: Option<Vec<LogEntry>>,
}

/// 创建批次的草稿（提交批量转存前的中间态）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchDraft {
    /// 网盘平台。
    pub provider: ProviderTag,
    /// 网盘账号 ID。
    pub provider_account_id: String,
    /// 网盘账号名称。
    pub provider_account_name: String,
    /// Ydisks 后台账号 ID。
    pub ydisks_account_id: String,
    /// Ydisks 后台账号名称。
    pub ydisks_account_name: String,
    /// 目标目录引用。
    pub target_folder_ref: String,
    /// 短链渠道目标。
    pub short_link_targets: Vec<ShortLinkTarget>,
    /// 资源。
    pub resources: Vec<ImportItem>,
    /// 额度内可立即执行的数量。
    pub executable: usize,
    /// 超出额度需等待的数量。
    pub waiting_quota: i64,
    /// 宿主附加的不透明数据，创建批次时原样复制到批次上。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<serde_json::Value>,
}
