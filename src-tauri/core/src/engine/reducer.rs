//! 批次状态机的纯转移函数。逐条对应前端原先的 `batchReducer.ts` 与 `engine.ts`：
//! 只读入参、返回新值，不做 IO、不碰锁，便于单测，也保证引擎与旧行为一致。

use super::model::*;

/// 每个批次只保留最近 80 条日志。
pub const MAX_LOGS: usize = 80;

/// 新建一条日志（ID 与时间自动生成）。
pub fn make_log(tone: Tone, message: impl Into<String>, item_title: Option<&str>) -> LogEntry {
    LogEntry {
        id: uuid::Uuid::now_v7().to_string(),
        time: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        tone,
        message: message.into(),
        item_title: item_title.map(str::to_owned),
    }
}

/// 在现有日志前追加一条，并截断到上限。
pub fn prepend_log(logs: &[LogEntry], entry: LogEntry) -> Vec<LogEntry> {
    let mut out = Vec::with_capacity(logs.len() + 1);
    out.push(entry);
    out.extend(logs.iter().cloned());
    out.truncate(MAX_LOGS);
    out
}

fn serial_step(index: i64, total: i64) -> String {
    format!("串行处理第 {index}/{total} 条")
}

fn queued_step(provider: ProviderTag) -> String {
    format!("同平台排队：等待{}当前批次完成", provider.label())
}

/// 批次进度：已完成项各占 100，加上首个活跃项的进度，再按总数取平均。
fn overall_progress(items: &[QueueItem], completed: i64) -> f64 {
    let active = items
        .iter()
        .find(|item| item.status.is_active())
        .map(|item| item.progress)
        .unwrap_or(0.0);
    let value = ((completed as f64) * 100.0 + active) / (items.len().max(1) as f64);
    value.round().min(100.0)
}

/// 重新计算批次派生字段（对应 `reduceQueueItemUpdate`）。`updater` 只作用于 `item_id` 对应的项。
pub fn reduce_queue_item_update(
    batch: &Batch,
    item_id: &str,
    updater: impl FnOnce(QueueItem) -> QueueItem,
) -> Batch {
    let mut updater = Some(updater);
    let items: Vec<QueueItem> = batch
        .items
        .iter()
        .cloned()
        .map(|item| {
            if item.id == item_id {
                // 同一批次里 ID 唯一，只会更新一次。
                updater.take().map(|update| update(item.clone())).unwrap_or(item)
            } else {
                item
            }
        })
        .collect();
    let count =
        |status: TaskStatus| items.iter().filter(|item| item.status == status).count() as i64;
    let completed = count(TaskStatus::Done);
    let waiting_quota = count(TaskStatus::WaitingQuota);
    let retrying = count(TaskStatus::WaitingRetry);
    let manual_required = count(TaskStatus::ManualRequired);
    let total = items.len() as i64;
    let current_index = items
        .iter()
        .position(|item| item.status != TaskStatus::Done)
        .map(|index| index as i64 + 1)
        .unwrap_or(total);
    let has_active = items.iter().any(|item| item.status.is_active());
    let status = if batch.status == BatchStatus::Running && !has_active {
        if manual_required > 0 {
            BatchStatus::ManualRequired
        } else if retrying > 0 {
            BatchStatus::WaitingRetry
        } else {
            batch.status
        }
    } else {
        batch.status
    };
    let current_step = if completed == total {
        "全部资源处理完成".to_string()
    } else if !has_active && manual_required > 0 {
        "等待人工处理".to_string()
    } else if !has_active && retrying > 0 {
        "等待重试".to_string()
    } else if !has_active && waiting_quota > 0 {
        "等待短链额度".to_string()
    } else {
        serial_step(current_index, total)
    };
    Batch {
        completed,
        current_index,
        current_step,
        progress: overall_progress(&items, completed),
        retrying,
        status,
        updated_at: "刚刚".to_string(),
        waiting_quota,
        items,
        ..batch.clone()
    }
}

/// 暂停批次。
pub fn reduce_pause(batch: &Batch) -> Batch {
    Batch {
        status: BatchStatus::Paused,
        current_step: "用户暂停".to_string(),
        updated_at: "刚刚".to_string(),
        logs: prepend_log(&batch.logs, make_log(Tone::Warning, "用户暂停批次", None)),
        ..batch.clone()
    }
}

/// 继续批次：同平台已有阻塞批次则排队，否则直接运行。
pub fn reduce_continue(batch: &Batch, has_platform_blocker: bool) -> Batch {
    Batch {
        status: if has_platform_blocker {
            BatchStatus::Queued
        } else {
            BatchStatus::Running
        },
        current_step: if has_platform_blocker {
            queued_step(batch.provider)
        } else {
            serial_step(batch.current_index, batch.total)
        },
        updated_at: "刚刚".to_string(),
        logs: prepend_log(
            &batch.logs,
            make_log(
                Tone::Info,
                if has_platform_blocker {
                    "继续后进入同平台队列"
                } else {
                    "用户继续批次"
                },
                None,
            ),
        ),
        ..batch.clone()
    }
}

/// 重试时项应回到的状态：已有分享链接则从后台登记继续（避免重复转存），否则重新转存。
fn retry_target(item: QueueItem) -> QueueItem {
    if item.share_url.is_some() {
        QueueItem {
            status: TaskStatus::CreatingOriginal,
            step: "排队等待后台登记".to_string(),
            error: None,
            ..item
        }
    } else {
        QueueItem {
            status: TaskStatus::Pending,
            step: "排队等待".to_string(),
            error: None,
            ..item
        }
    }
}

/// 重试整批：把等待重试的项重置，清零重试计数。
pub fn reduce_retry_batch(batch: &Batch) -> Batch {
    Batch {
        status: BatchStatus::Running,
        retrying: 0,
        current_step: serial_step(batch.current_index, batch.total),
        updated_at: "刚刚".to_string(),
        logs: prepend_log(&batch.logs, make_log(Tone::Info, "重试所有待处理项", None)),
        items: batch
            .items
            .iter()
            .cloned()
            .map(|item| {
                if item.status == TaskStatus::WaitingRetry {
                    retry_target(item)
                } else {
                    item
                }
            })
            .collect(),
        ..batch.clone()
    }
}

/// 重试单条：重置该项，重试计数减一（不低于 0）。
pub fn reduce_retry_item(batch: &Batch, item_id: &str) -> Batch {
    let title = batch
        .items
        .iter()
        .find(|item| item.id == item_id)
        .map(|item| item.title.clone());
    Batch {
        retrying: (batch.retrying - 1).max(0),
        updated_at: "刚刚".to_string(),
        logs: prepend_log(
            &batch.logs,
            make_log(Tone::Info, "重试单条资源", title.as_deref()),
        ),
        items: batch
            .items
            .iter()
            .cloned()
            .map(|item| {
                if item.id == item_id {
                    QueueItem {
                        progress: 0.0,
                        ..retry_target(item)
                    }
                } else {
                    item
                }
            })
            .collect(),
        ..batch.clone()
    }
}

/// 批次转历史。失败时失败数为未完成数（至少 1）；成功时完成数记为总数。
pub fn batch_to_history(batch: &Batch, status: HistoryStatus) -> History {
    let failed = match status {
        HistoryStatus::Failed => (batch.total - batch.completed).max(1),
        HistoryStatus::Success => 0,
    };
    let final_log = match status {
        HistoryStatus::Success => make_log(Tone::Success, "批次完成，已进入历史记录", None),
        HistoryStatus::Failed => make_log(Tone::Danger, "批次取消或失败，已进入历史记录", None),
    };
    let mut logs = vec![final_log];
    logs.extend(batch.logs.iter().cloned());
    History {
        id: batch.id.clone(),
        status,
        created_at: batch.created_at.clone(),
        total: batch.total,
        completed: match status {
            HistoryStatus::Success => batch.total,
            HistoryStatus::Failed => batch.completed,
        },
        failed,
        items: batch.items.clone(),
        logs: Some(logs),
    }
}

/// 同平台是否已有其他阻塞批次。
pub fn has_same_platform_blocker(batches: &[Batch], batch_id: &str, provider: ProviderTag) -> bool {
    batches
        .iter()
        .any(|b| b.id != batch_id && b.provider == provider && b.status.is_blocking())
}

/// 待转存项：状态为 `sharing` 且尚无分享链接。
pub fn find_item_to_transfer(batch: &Batch) -> Option<&QueueItem> {
    batch
        .items
        .iter()
        .find(|item| item.status == TaskStatus::Sharing && item.share_url.is_none())
}

/// 待建后台链接项：优先「已转存、待登记原始链接」，其次「已登记、待建短链」。
pub fn find_item_to_shortlink(batch: &Batch) -> Option<&QueueItem> {
    batch
        .items
        .iter()
        .find(|item| {
            item.status == TaskStatus::CreatingOriginal
                && item.share_url.is_some()
                && item.original_link_id.is_none()
        })
        .or_else(|| {
            batch.items.iter().find(|item| {
                item.status == TaskStatus::CreatingShortlink && item.original_link_id.is_some()
            })
        })
}

/// 批次是否已全部完成。
pub fn is_batch_complete(batch: &Batch) -> bool {
    batch.local_engine
        && !batch.items.is_empty()
        && batch
            .items
            .iter()
            .all(|item| item.status == TaskStatus::Done)
}

/// 是否需要后台登记：已配置 API Key 且批次绑定了后台账号；否则为「仅转存」。
pub fn needs_backend_registration(batch: &Batch, api_key_configured: bool) -> bool {
    api_key_configured && !batch.ydisks_account_id.trim().is_empty()
}

/// 转存成功后队列项应写入的字段。
pub struct TransferSuccess {
    /// 状态。
    pub status: TaskStatus,
    /// 步骤说明。
    pub step: String,
    /// 进度。
    pub progress: f64,
}

/// 转存成功后的目标状态：仅转存直接完成，否则交给后台登记。
pub fn derive_transfer_success(batch: &Batch, api_key_configured: bool) -> TransferSuccess {
    if needs_backend_registration(batch, api_key_configured) {
        TransferSuccess {
            status: TaskStatus::CreatingOriginal,
            step: "当前处理：登记后台原始链接".to_string(),
            progress: 65.0,
        }
    } else {
        TransferSuccess {
            status: TaskStatus::Done,
            step: "转存完成".to_string(),
            progress: 100.0,
        }
    }
}

/// 凭证类错误（需要用户重新登录）的判断，与前端 `isCredentialErrorMessage` 一致。
///
/// 入参形如 `stage: message（code）`。只看正文：阶段名（如 `quark_token`、`xunlei_auth`）不代表原因；
/// 请求没发出去或响应没读完属于网络问题，应当可以重试。
pub fn is_credential_error_message(message: &str) -> bool {
    let body = match message.split_once(": ") {
        Some((stage, rest)) if stage.chars().all(|c| c.is_ascii_lowercase() || c == '_') => rest,
        _ => message,
    };
    // `HTTP 请求失败：401` 这类带状态码的是服务端的答复，其余是网络层错误（文字里带请求地址）。
    let network = body.starts_with("读取 HTTP 响应失败")
        || body
            .strip_prefix("HTTP 请求失败：")
            .is_some_and(|detail| !detail.starts_with(|c: char| c.is_ascii_digit()));
    !network
        && [
            "auth", "401", "登录", "Cookie", "token", "凭证", "授权", "过期", "失效",
            "require login", "invalid_grant", "errno=-6",
        ]
        .iter()
        .any(|needle| body.contains(needle))
}

/// 把后端错误格式化为 `stage: message（code）`，与前端 `formatBackendError` 一致。
pub fn format_backend_error(error: &crate::error::BackendClientError) -> String {
    let stage = if error.stage.is_empty() {
        String::new()
    } else {
        format!("{}: ", error.stage)
    };
    let code = if error.code != 0 {
        format!("（{}）", error.code)
    } else {
        String::new()
    };
    format!("{stage}{}{code}", error.message)
}

/// 推进单个队列项的展示状态：pending → transferring → sharing，其余只更新步骤文案。
pub fn advance_queue_item(item: QueueItem, target_count: usize) -> QueueItem {
    match item.status {
        TaskStatus::Pending | TaskStatus::AwaitingLogin => QueueItem {
            status: TaskStatus::Transferring,
            step: "当前处理：转存到我的网盘".to_string(),
            progress: 20.0,
            ..item
        },
        TaskStatus::Transferring => QueueItem {
            status: TaskStatus::Sharing,
            step: "当前处理：创建我的网盘链接".to_string(),
            progress: 45.0,
            ..item
        },
        TaskStatus::Sharing => QueueItem {
            step: "当前处理：等待我的网盘链接".to_string(),
            ..item
        },
        TaskStatus::CreatingOriginal => QueueItem {
            step: "当前处理：等待后台原始链接结果".to_string(),
            ..item
        },
        TaskStatus::CreatingShortlink => QueueItem {
            step: if target_count > 0 {
                format!("当前处理：创建 {target_count} 个渠道短链")
            } else {
                "当前处理：登记后台原始链接".to_string()
            },
            ..item
        },
        _ => item,
    }
}

/// 推进一个运行中批次一步（对应 `advanceLocalBatch`）：推进首个活跃项；
/// 没有活跃项时按人工处理 / 等额度 / 等重试切换批次状态。
pub fn advance_local_batch(batch: &Batch) -> Batch {
    if !batch.local_engine || batch.status != BatchStatus::Running {
        return batch.clone();
    }
    let count = |status: TaskStatus| {
        batch
            .items
            .iter()
            .filter(|item| item.status == status)
            .count() as i64
    };
    let Some(active) = batch.items.iter().position(|item| item.status.is_active()) else {
        let waiting_quota = count(TaskStatus::WaitingQuota);
        let retrying = count(TaskStatus::WaitingRetry);
        let manual_required = count(TaskStatus::ManualRequired);
        let switch = |status, step: &str, waiting_quota| Batch {
            status,
            retrying,
            waiting_quota,
            current_step: step.to_string(),
            updated_at: "刚刚".to_string(),
            ..batch.clone()
        };
        return if manual_required > 0 {
            switch(
                BatchStatus::ManualRequired,
                "等待人工处理",
                batch.waiting_quota,
            )
        } else if waiting_quota > 0 {
            switch(BatchStatus::WaitingQuota, "等待短链额度", waiting_quota)
        } else if retrying > 0 {
            switch(BatchStatus::WaitingRetry, "等待重试", batch.waiting_quota)
        } else {
            batch.clone()
        };
    };

    let targets = batch.short_link_targets.len();
    let items: Vec<QueueItem> = batch
        .items
        .iter()
        .cloned()
        .enumerate()
        .map(|(index, item)| {
            if index == active {
                advance_queue_item(item, targets)
            } else {
                item
            }
        })
        .collect();
    let completed = items
        .iter()
        .filter(|i| i.status == TaskStatus::Done)
        .count() as i64;
    let waiting_quota = items
        .iter()
        .filter(|i| i.status == TaskStatus::WaitingQuota)
        .count() as i64;
    let retrying = items
        .iter()
        .filter(|i| i.status == TaskStatus::WaitingRetry)
        .count() as i64;
    let total = items.len() as i64;
    let current_index = items
        .iter()
        .position(|i| i.status != TaskStatus::Done)
        .map(|index| index as i64 + 1)
        .unwrap_or(total)
        .min(total);
    Batch {
        completed,
        current_index,
        progress: overall_progress(&items, completed),
        retrying,
        waiting_quota,
        current_step: serial_step(current_index, total),
        updated_at: "刚刚".to_string(),
        items,
        ..batch.clone()
    }
}

/// 平台串行队列规整：每个平台没有阻塞批次时，把队首排队批次提升为运行中，其余按顺序重排序号。
pub fn normalize_platform_queues(batches: Vec<Batch>) -> Vec<Batch> {
    let mut next = batches;
    for provider in ProviderTag::ALL {
        let has_blocking = next
            .iter()
            .any(|b| b.provider == provider && b.status.is_blocking());
        let mut queued: Vec<(usize, i64)> = next
            .iter()
            .enumerate()
            .filter(|(_, b)| b.provider == provider && b.status == BatchStatus::Queued)
            .map(|(i, b)| (i, b.queue_position.unwrap_or(0)))
            .collect();
        queued.sort_by_key(|(_, position)| *position); // 稳定排序，序号相同保持原顺序
        if !has_blocking {
            if let Some((index, _)) = queued.first().copied() {
                let promoted = &mut next[index];
                promoted.status = BatchStatus::Running;
                promoted.queue_position = None;
                promoted.current_step = serial_step(promoted.current_index, promoted.total);
            }
        }
        let mut position = 0;
        for batch in next.iter_mut() {
            if batch.provider == provider && batch.status == BatchStatus::Queued {
                position += 1;
                batch.queue_position = Some(position);
            }
        }
    }
    next
}

/// 由草稿生成初始队列项：超出额度的标记等额度，运行中批次的首项直接进入转存。
pub fn create_queue_items(draft: &BatchDraft, batch_status: BatchStatus) -> Vec<QueueItem> {
    draft
        .resources
        .iter()
        .enumerate()
        .map(|(index, resource)| {
            let in_quota = index < draft.executable;
            let is_current = batch_status == BatchStatus::Running && index == 0 && in_quota;
            QueueItem {
                id: resource.id.clone(),
                provider: resource.provider,
                account_id: Some(draft.provider_account_id.clone()),
                source_url: resource.source_url.clone(),
                title: resource.title.clone(),
                valid: resource.valid,
                duplicated: resource.duplicated,
                status: if !in_quota {
                    TaskStatus::WaitingQuota
                } else if is_current {
                    TaskStatus::Transferring
                } else {
                    TaskStatus::Pending
                },
                step: if !in_quota {
                    "等待短链额度".to_string()
                } else if is_current {
                    "当前处理：检查登录态".to_string()
                } else {
                    "排队等待".to_string()
                },
                progress: if is_current { 12.0 } else { 0.0 },
                account_name: Some(draft.provider_account_name.clone()),
                share_url: None,
                saved_fids: None,
                original_link_id: None,
                short_url: None,
                short_links: None,
                error: None,
            }
        })
        .collect()
}

/// 由草稿创建批次，并决定初始状态：额度为 0 等额度；同平台已有阻塞批次则排队；否则运行。
pub fn create_batch(draft: &BatchDraft, existing: &[Batch]) -> Batch {
    let same_platform_blocking = existing
        .iter()
        .any(|b| b.provider == draft.provider && b.status.is_blocking());
    let queue_position = existing
        .iter()
        .filter(|b| b.provider == draft.provider && b.status == BatchStatus::Queued)
        .count() as i64
        + 1;
    let status = if draft.executable == 0 {
        BatchStatus::WaitingQuota
    } else if same_platform_blocking {
        BatchStatus::Queued
    } else {
        BatchStatus::Running
    };
    let (tone, log_message, step) = match status {
        BatchStatus::Queued => (
            Tone::Warning,
            format!("同平台已有批次运行，{}任务进入队列", draft.provider.label()),
            queued_step(draft.provider),
        ),
        BatchStatus::WaitingQuota => (
            Tone::Warning,
            "短链额度不足，批次等待额度".to_string(),
            "等待短链额度".to_string(),
        ),
        _ => (
            Tone::Info,
            "批次已创建，开始串行处理".to_string(),
            "串行处理第 1 条".to_string(),
        ),
    };
    Batch {
        id: uuid::Uuid::now_v7().to_string(),
        status,
        provider: draft.provider,
        provider_account_name: draft.provider_account_name.clone(),
        ydisks_account_id: draft.ydisks_account_id.clone(),
        ydisks_account_name: draft.ydisks_account_name.clone(),
        target_folder_ref: draft.target_folder_ref.clone(),
        short_link_target_count: draft.short_link_targets.len() as i64,
        total: draft.resources.len() as i64,
        completed: 0,
        current_index: if draft.executable > 0 { 1 } else { 0 },
        queue_position: (status == BatchStatus::Queued).then_some(queue_position),
        retrying: 0,
        waiting_quota: draft.waiting_quota,
        progress: 0.0,
        current_step: step,
        created_at: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        updated_at: "刚刚".to_string(),
        local_engine: true,
        logs: vec![make_log(tone, log_message, None)],
        short_link_targets: draft.short_link_targets.clone(),
        extensions: draft.extensions.clone(),
        items: create_queue_items(draft, status),
    }
}

/// 额度增加后释放等待额度的项：先扣掉未完成项已预留的额度，再按队列顺序放行。
/// 需要人工处理的失败项不预留，否则会一直挡住别的任务。返回是否有变化。
pub fn release_waiting_quota(batches: &mut Vec<Batch>, available_short_links: i64) -> bool {
    let reserved: i64 = batches
        .iter()
        .map(|b| {
            let per_item = b.short_link_targets.len() as i64;
            b.items
                .iter()
                .filter(|i| {
                    !matches!(i.status, TaskStatus::Done | TaskStatus::WaitingQuota | TaskStatus::ManualRequired)
                })
                .count() as i64
                * per_item
        })
        .sum();
    let mut free = available_short_links - reserved;
    if free <= 0 {
        return false;
    }
    let mut changed = false;
    for batch in batches.iter_mut() {
        let cost = batch.short_link_targets.len() as i64;
        if cost == 0 {
            continue;
        }
        let mut released = false;
        for item in batch.items.iter_mut() {
            if item.status != TaskStatus::WaitingQuota || free < cost {
                continue;
            }
            free -= cost;
            item.status = TaskStatus::Pending;
            item.step = "额度已恢复，排队等待".to_string();
            released = true;
        }
        if released {
            batch.waiting_quota = batch
                .items
                .iter()
                .filter(|i| i.status == TaskStatus::WaitingQuota)
                .count() as i64;
            if batch.status == BatchStatus::WaitingQuota {
                batch.status = BatchStatus::Queued;
            }
            changed = true;
        }
    }
    if changed {
        *batches = normalize_platform_queues(std::mem::take(batches));
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(status: TaskStatus) -> QueueItem {
        QueueItem {
            id: "I-1".into(),
            provider: ProviderTag::Quark,
            account_id: None,
            source_url: "u".into(),
            title: "t".into(),
            valid: true,
            duplicated: None,
            status,
            step: String::new(),
            progress: 0.0,
            account_name: None,
            share_url: None,
            saved_fids: None,
            original_link_id: None,
            short_url: None,
            short_links: None,
            error: None,
        }
    }
    fn with_id(mut i: QueueItem, id: &str) -> QueueItem {
        i.id = id.into();
        i
    }
    fn batch(items: Vec<QueueItem>) -> Batch {
        Batch {
            id: "B-1".into(),
            status: BatchStatus::Running,
            provider: ProviderTag::Quark,
            provider_account_name: "a".into(),
            ydisks_account_id: "y".into(),
            ydisks_account_name: "Y".into(),
            target_folder_ref: "r".into(),
            short_link_target_count: 0,
            total: items.len() as i64,
            completed: 0,
            current_index: 0,
            queue_position: None,
            retrying: 0,
            waiting_quota: 0,
            progress: 0.0,
            current_step: String::new(),
            created_at: "2026-06-22 10:00".into(),
            updated_at: String::new(),
            local_engine: true,
            items,
            logs: vec![],
            short_link_targets: vec![],
            extensions: None,
        }
    }
    fn target(id: &str) -> ShortLinkTarget {
        ShortLinkTarget {
            id: id.into(),
            channel_id: id.into(),
            channel_name: id.to_uppercase(),
            domain: "d".into(),
            ydisks_account_id: "y".into(),
            ydisks_account_name: "Y".into(),
            enabled: true,
        }
    }

    #[test]
    fn item_done_recomputes_progress() {
        let mut b = batch(vec![
            item(TaskStatus::Transferring),
            with_id(item(TaskStatus::Pending), "I-2"),
        ]);
        b.current_index = 1;
        let next = reduce_queue_item_update(&b, "I-1", |mut i| {
            i.status = TaskStatus::Done;
            i.progress = 100.0;
            i
        });
        assert_eq!(next.completed, 1);
        assert_eq!(next.progress, 50.0);
        assert_eq!(next.current_index, 2);
        assert_eq!(next.current_step, "串行处理第 2/2 条");
    }

    #[test]
    fn all_done_shows_finished() {
        let b = batch(vec![item(TaskStatus::Transferring)]);
        let next = reduce_queue_item_update(&b, "I-1", |mut i| {
            i.status = TaskStatus::Done;
            i
        });
        assert_eq!(next.current_step, "全部资源处理完成");
    }

    #[test]
    fn no_active_switches_batch_status() {
        let next =
            reduce_queue_item_update(&batch(vec![item(TaskStatus::ManualRequired)]), "I-1", |i| i);
        assert_eq!(next.status, BatchStatus::ManualRequired);
        assert_eq!(next.current_step, "等待人工处理");
        let next =
            reduce_queue_item_update(&batch(vec![item(TaskStatus::WaitingRetry)]), "I-1", |i| i);
        assert_eq!(next.status, BatchStatus::WaitingRetry);
        assert_eq!(next.current_step, "等待重试");
        let next =
            reduce_queue_item_update(&batch(vec![item(TaskStatus::WaitingQuota)]), "I-1", |i| i);
        assert_eq!(next.current_step, "等待短链额度");
    }

    #[test]
    fn paused_batch_keeps_status_and_active_progress_counts() {
        let mut b = batch(vec![item(TaskStatus::ManualRequired)]);
        b.status = BatchStatus::Paused;
        assert_eq!(
            reduce_queue_item_update(&b, "I-1", |i| i).status,
            BatchStatus::Paused
        );
        let mut active = item(TaskStatus::Transferring);
        active.progress = 40.0;
        assert_eq!(
            reduce_queue_item_update(&batch(vec![active]), "I-1", |i| i).progress,
            40.0
        );
    }

    #[test]
    fn update_leaves_other_items() {
        let b = batch(vec![
            item(TaskStatus::Pending),
            with_id(item(TaskStatus::Pending), "I-2"),
        ]);
        let next = reduce_queue_item_update(&b, "I-1", |mut i| {
            i.status = TaskStatus::Transferring;
            i
        });
        assert_eq!(next.items[1].status, TaskStatus::Pending);
    }

    #[test]
    fn pause_and_continue() {
        let paused = reduce_pause(&batch(vec![item(TaskStatus::Transferring)]));
        assert_eq!(paused.status, BatchStatus::Paused);
        assert_eq!(paused.current_step, "用户暂停");
        assert_eq!(paused.logs[0].message, "用户暂停批次");
        let cont = reduce_continue(&batch(vec![item(TaskStatus::Pending)]), false);
        assert_eq!(cont.status, BatchStatus::Running);
        assert_eq!(cont.current_step, "串行处理第 0/1 条");
        assert_eq!(cont.logs[0].message, "用户继续批次");
        let queued = reduce_continue(&batch(vec![item(TaskStatus::Pending)]), true);
        assert_eq!(queued.status, BatchStatus::Queued);
        assert_eq!(queued.logs[0].message, "继续后进入同平台队列");
    }

    #[test]
    fn retry_batch_routes_by_share_url() {
        let mut shared = with_id(item(TaskStatus::WaitingRetry), "I-1");
        shared.share_url = Some("https://pan.quark.cn/s/mine".into());
        let mut b = batch(vec![
            shared,
            with_id(item(TaskStatus::WaitingRetry), "I-2"),
            with_id(item(TaskStatus::Done), "I-3"),
        ]);
        b.retrying = 2;
        b.status = BatchStatus::WaitingRetry;
        let next = reduce_retry_batch(&b);
        assert_eq!(next.status, BatchStatus::Running);
        assert_eq!(next.retrying, 0);
        assert_eq!(next.items[0].status, TaskStatus::CreatingOriginal);
        assert_eq!(
            next.items[0].share_url.as_deref(),
            Some("https://pan.quark.cn/s/mine")
        );
        assert_eq!(next.items[1].status, TaskStatus::Pending);
        assert_eq!(next.items[2].status, TaskStatus::Done);
    }

    #[test]
    fn retry_item_resets_only_target() {
        let mut b = batch(vec![
            item(TaskStatus::WaitingRetry),
            with_id(item(TaskStatus::Done), "I-2"),
        ]);
        b.retrying = 2;
        let next = reduce_retry_item(&b, "I-1");
        assert_eq!(next.retrying, 1);
        assert_eq!(next.items[0].status, TaskStatus::Pending);
        assert_eq!(next.items[0].progress, 0.0);
        assert_eq!(next.items[1].status, TaskStatus::Done);
        let mut zero = batch(vec![item(TaskStatus::WaitingRetry)]);
        zero.retrying = 0;
        assert_eq!(reduce_retry_item(&zero, "I-1").retrying, 0);
        let mut shared = item(TaskStatus::WaitingRetry);
        shared.share_url = Some("https://x".into());
        let next = reduce_retry_item(&batch(vec![shared]), "I-1");
        assert_eq!(next.items[0].status, TaskStatus::CreatingOriginal);
    }

    #[test]
    fn backend_registration_rules() {
        let b = batch(vec![item(TaskStatus::Done)]);
        assert!(needs_backend_registration(&b, true));
        assert!(!needs_backend_registration(&b, false));
        let mut unbound = b.clone();
        unbound.ydisks_account_id = String::new();
        assert!(!needs_backend_registration(&unbound, true));
        let ok = derive_transfer_success(&b, true);
        assert_eq!(
            (ok.status, ok.progress),
            (TaskStatus::CreatingOriginal, 65.0)
        );
        assert_eq!(ok.step, "当前处理：登记后台原始链接");
        let only = derive_transfer_success(&b, false);
        assert_eq!((only.status, only.progress), (TaskStatus::Done, 100.0));
        assert_eq!(only.step, "转存完成");
    }

    #[test]
    fn history_conversion() {
        let mut b = batch(vec![item(TaskStatus::Transferring)]);
        b.total = 3;
        b.completed = 1;
        let h = batch_to_history(&b, HistoryStatus::Failed);
        assert_eq!((h.completed, h.failed), (1, 2));
        assert_eq!(h.logs.as_ref().unwrap()[0].tone, Tone::Danger);
        b.total = 5;
        b.completed = 5;
        assert_eq!(batch_to_history(&b, HistoryStatus::Failed).failed, 1);
        b.total = 2;
        b.completed = 1;
        let ok = batch_to_history(&b, HistoryStatus::Success);
        assert_eq!((ok.completed, ok.failed), (2, 0));
        assert_eq!(ok.logs.as_ref().unwrap()[0].tone, Tone::Success);
    }

    #[test]
    fn platform_blocker() {
        let mut b2 = batch(vec![item(TaskStatus::Pending)]);
        b2.id = "B-2".into();
        let all = vec![batch(vec![item(TaskStatus::Transferring)]), b2];
        assert!(has_same_platform_blocker(&all, "B-2", ProviderTag::Quark));
        assert!(!has_same_platform_blocker(
            &all[..1],
            "B-1",
            ProviderTag::Quark
        ));
        let mut baidu = all[1].clone();
        baidu.provider = ProviderTag::Baidu;
        assert!(!has_same_platform_blocker(
            &[all[0].clone(), baidu],
            "B-1",
            ProviderTag::Quark
        ));
    }

    #[test]
    fn decision_predicates() {
        let mut shared = with_id(item(TaskStatus::Sharing), "I-2");
        shared.share_url = Some("https://x".into());
        let b = batch(vec![
            item(TaskStatus::Sharing),
            shared.clone(),
            with_id(item(TaskStatus::Transferring), "I-3"),
        ]);
        assert_eq!(find_item_to_transfer(&b).unwrap().id, "I-1");
        assert!(find_item_to_transfer(&batch(vec![shared, item(TaskStatus::Pending)])).is_none());

        let mut c1 = with_id(item(TaskStatus::CreatingOriginal), "I-1");
        c1.share_url = Some("https://x".into());
        let mut c2 = c1.clone();
        c2.id = "I-2".into();
        c2.original_link_id = Some("L1".into());
        let c3 = with_id(item(TaskStatus::CreatingOriginal), "I-3");
        assert_eq!(
            find_item_to_shortlink(&batch(vec![c1.clone(), c2.clone(), c3]))
                .unwrap()
                .id,
            "I-1"
        );
        assert!(find_item_to_shortlink(&batch(vec![c2])).is_none());
        let mut s = item(TaskStatus::CreatingShortlink);
        s.original_link_id = Some("L".into());
        assert_eq!(find_item_to_shortlink(&batch(vec![s])).unwrap().id, "I-1");

        assert!(is_batch_complete(&batch(vec![
            item(TaskStatus::Done),
            with_id(item(TaskStatus::Done), "I-2")
        ])));
        assert!(!is_batch_complete(&batch(vec![
            item(TaskStatus::Done),
            with_id(item(TaskStatus::Transferring), "I-2")
        ])));
        assert!(!is_batch_complete(&batch(vec![])));
        let mut remote = batch(vec![item(TaskStatus::Done)]);
        remote.local_engine = false;
        assert!(!is_batch_complete(&remote));
    }

    #[test]
    fn advance_item_steps() {
        assert_eq!(
            advance_queue_item(item(TaskStatus::Pending), 0).status,
            TaskStatus::Transferring
        );
        assert_eq!(
            advance_queue_item(item(TaskStatus::Pending), 0).progress,
            20.0
        );
        let n = advance_queue_item(item(TaskStatus::Transferring), 0);
        assert_eq!((n.status, n.progress), (TaskStatus::Sharing, 45.0));
        let n = advance_queue_item(item(TaskStatus::Sharing), 0);
        assert_eq!(n.status, TaskStatus::Sharing);
        assert!(n.step.contains("等待我的网盘链接"));
        assert!(advance_queue_item(item(TaskStatus::CreatingShortlink), 2)
            .step
            .contains("2 个渠道短链"));
        assert_eq!(
            advance_queue_item(item(TaskStatus::CreatingShortlink), 0).step,
            "当前处理：登记后台原始链接"
        );
        let n = advance_queue_item(item(TaskStatus::CreatingOriginal), 0);
        assert_eq!(
            (n.status, n.step.as_str()),
            (
                TaskStatus::CreatingOriginal,
                "当前处理：等待后台原始链接结果"
            )
        );
        let done = item(TaskStatus::Done);
        assert_eq!(advance_queue_item(done.clone(), 0), done);
    }

    #[test]
    fn advance_local_batch_rules() {
        assert_eq!(
            advance_local_batch(&batch(vec![item(TaskStatus::Transferring)])).items[0].status,
            TaskStatus::Sharing
        );
        let n = advance_local_batch(&batch(vec![
            item(TaskStatus::Done),
            with_id(item(TaskStatus::WaitingQuota), "I-2"),
        ]));
        assert_eq!((n.status, n.waiting_quota), (BatchStatus::WaitingQuota, 1));
        assert_eq!(
            advance_local_batch(&batch(vec![item(TaskStatus::ManualRequired)])).status,
            BatchStatus::ManualRequired
        );
        let n = advance_local_batch(&batch(vec![item(TaskStatus::WaitingRetry)]));
        assert_eq!(
            (n.status, n.current_step.as_str()),
            (BatchStatus::WaitingRetry, "等待重试")
        );
        let mut paused = batch(vec![item(TaskStatus::Pending)]);
        paused.status = BatchStatus::Paused;
        assert_eq!(advance_local_batch(&paused), paused);
        let finished = batch(vec![
            item(TaskStatus::Done),
            with_id(item(TaskStatus::Done), "I-2"),
        ]);
        assert_eq!(advance_local_batch(&finished), finished);
        let n = advance_local_batch(&batch(vec![
            item(TaskStatus::Done),
            with_id(item(TaskStatus::Transferring), "I-2"),
        ]));
        assert_eq!(n.items[1].status, TaskStatus::Sharing);
        assert_eq!(n.completed, 1);
        assert!(n.current_step.contains("串行处理"));
    }

    fn queued(id: &str, pos: Option<i64>) -> Batch {
        let mut b = batch(vec![]);
        b.id = id.into();
        b.status = BatchStatus::Queued;
        b.queue_position = pos;
        b
    }

    #[test]
    fn queue_promotion() {
        let r = normalize_platform_queues(vec![queued("A", Some(1)), queued("B", Some(2))]);
        assert_eq!(r[0].status, BatchStatus::Running);
        assert_eq!(r[0].queue_position, None);
        assert_eq!(
            (r[1].status, r[1].queue_position),
            (BatchStatus::Queued, Some(1))
        );
        let mut running = queued("A", None);
        running.status = BatchStatus::Running;
        let r = normalize_platform_queues(vec![running, queued("B", Some(1))]);
        assert_eq!(r[1].status, BatchStatus::Queued);
        let r = normalize_platform_queues(vec![queued("A", None), queued("B", None)]);
        assert_eq!(r[0].status, BatchStatus::Running);
    }

    fn draft(executable: usize) -> BatchDraft {
        BatchDraft {
            provider: ProviderTag::Quark,
            provider_account_id: "acc-1".into(),
            provider_account_name: "a".into(),
            ydisks_account_id: "y".into(),
            ydisks_account_name: "Y".into(),
            target_folder_ref: "r".into(),
            short_link_targets: vec![],
            extensions: None,
            resources: (0..3)
                .map(|i| ImportItem {
                    id: format!("I-{i}"),
                    provider: ProviderTag::Quark,
                    account_id: None,
                    source_url: format!("u{i}"),
                    title: format!("t{i}"),
                    valid: true,
                    duplicated: None,
                })
                .collect(),
            executable,
            waiting_quota: 3 - executable as i64,
        }
    }

    #[test]
    fn queue_items_from_draft() {
        let items = create_queue_items(&draft(2), BatchStatus::Queued);
        assert_eq!(items[2].status, TaskStatus::WaitingQuota);
        assert_eq!(items[0].status, TaskStatus::Pending);
        let items = create_queue_items(&draft(2), BatchStatus::Running);
        assert_eq!(
            (items[0].status, items[0].progress),
            (TaskStatus::Transferring, 12.0)
        );
        assert_eq!(items[1].status, TaskStatus::Pending);
    }

    #[test]
    fn create_batch_status() {
        let first = create_batch(&draft(2), &[]);
        assert_eq!(first.status, BatchStatus::Running);
        let second = create_batch(&draft(2), &[first.clone()]);
        assert_eq!(
            (second.status, second.queue_position),
            (BatchStatus::Queued, Some(1))
        );
        assert_eq!(
            create_batch(&draft(0), &[]).status,
            BatchStatus::WaitingQuota
        );
    }

    #[test]
    fn batches_of_different_platforms_run_side_by_side() {
        let mut all: Vec<Batch> = vec![];
        for provider in ProviderTag::ALL {
            let created = create_batch(&BatchDraft { provider, ..draft(3) }, &all);
            all = normalize_platform_queues([vec![created], all].concat());
        }
        assert!(all.iter().all(|b| b.status == BatchStatus::Running));
        assert_eq!(create_batch(&draft(3), &all).status, BatchStatus::Queued);
    }

    #[test]
    fn quota_release() {
        let mut targeted = batch(vec![item(TaskStatus::WaitingQuota)]);
        targeted.status = BatchStatus::WaitingQuota;
        targeted.short_link_targets = vec![target("a")];
        let mut all = vec![targeted];
        assert!(!release_waiting_quota(&mut all, 0));
        assert!(release_waiting_quota(&mut all, 1));
        assert_eq!(all[0].items[0].status, TaskStatus::Pending);
        assert_eq!(all[0].waiting_quota, 0);
        assert_ne!(all[0].status, BatchStatus::WaitingQuota);

        // 需要人工处理的失败项不占额度；还要自动重试的占。
        for (blocker, freed) in [(TaskStatus::ManualRequired, true), (TaskStatus::WaitingRetry, false)] {
            let mut failed = batch(vec![item(blocker)]);
            let mut waiting = batch(vec![item(TaskStatus::WaitingQuota)]);
            failed.short_link_targets = vec![target("a")];
            waiting.short_link_targets = vec![target("a")];
            assert_eq!(freed, release_waiting_quota(&mut vec![failed, waiting], 1));
        }

        // 正在运行的批次里有一部分条目在等额度：放行这些条目，批次状态不变。
        let mut running = batch(vec![item(TaskStatus::Transferring), item(TaskStatus::WaitingQuota)]);
        running.status = BatchStatus::Running;
        running.short_link_targets = vec![target("a")];
        let mut all = vec![running];
        assert!(release_waiting_quota(&mut all, 5));
        assert_eq!((BatchStatus::Running, TaskStatus::Pending, 0), (all[0].status, all[0].items[1].status, all[0].waiting_quota));
    }

    #[test]
    fn log_cap_and_errors() {
        let mut logs = vec![];
        for i in 0..90 {
            logs = prepend_log(&logs, make_log(Tone::Info, format!("m{i}"), None));
        }
        assert_eq!(logs.len(), MAX_LOGS);
        assert_eq!(logs[0].message, "m89");
        assert!(is_credential_error_message("Cookie 已过期"));
        assert!(!is_credential_error_message("网络超时"));
        // 网络层错误不算，哪怕阶段名或请求地址里带 token / auth。
        for message in [
            "quark_token: HTTP 请求失败：error sending request for url (https://x/share/sharepage/token)（-7）",
            "xunlei_auth: HTTP 请求失败：error sending request for url (https://x/v1/auth/token)（-7）",
            "quark_auth: 读取 HTTP 响应失败：connection closed（-7）",
            "quark_token: 分享不存在（41006）",
        ] {
            assert!(!is_credential_error_message(message), "{message}");
        }
        for message in [
            "quark_auth: 夸克登录态已过期，请重新登录（401）",
            "quark_list: require login [guest]（31001）",
            "xunlei_token: invalid_grant（4126）",
            "baidu_list: 百度目录读取失败，errno=-6（-6）",
            "quark_save: HTTP 请求失败：401（401）",
            "baidu_bdstoken: 百度未返回 bdstoken（-4）",
        ] {
            assert!(is_credential_error_message(message), "{message}");
        }
    }
}
