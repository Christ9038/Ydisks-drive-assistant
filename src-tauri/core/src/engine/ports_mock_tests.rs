//! 引擎端口生产实现（[`StatePorts`]）的模拟测试：真实的 SQLite 状态 + 网盘 / 后台模拟服务，
//! 覆盖转存（读凭证、限速、按账号出口执行）、后台登记、账号标记与批次持久化。

use pretty_assertions::assert_eq;
use serde_json::json;

use super::model::*;
use super::ports::*;
use super::{BeforeShare, BeforeShareOutcome, EnginePorts, PortFuture, ShareHook, TransferRequest, reducer};
use std::sync::{Arc, Mutex};
use crate::db::models::AccountRow;
use crate::db::{account_repo, settings_repo, with_connection};
use crate::http::mock::MockServer;
use crate::rate_limit::TransferRateLimiter;
use crate::state::Core;

const QUARK_TOKEN: &str = "https://drive-h.quark.cn/1/clouddrive/share/sharepage/token";
const ORIGINALS: &str = "https://console.mock/api/v1/assets/accounts/y1/original-links";
const LINKS: &str = "https://console.mock/api/v1/assets/links";

fn core() -> Core {
    let dir = std::env::temp_dir().join(format!("ydisks-ports-{}", uuid::Uuid::now_v7()));
    Core::open(&dir.join("data"), &dir.join("config")).unwrap()
}

/// 带一个已登录夸克账号（q1）的状态。
async fn core_with_account() -> Core {
    let core = core();
    with_connection(&core, "db", |conn| {
        account_repo::upsert_account(
            conn,
            &AccountRow {
                id: "q1".into(),
                provider: "quark".into(),
                display_name: "夸克一号".into(),
                status: "connected".into(),
                login_name: "u".into(),
                purpose: String::new(),
                last_checked: "-".into(),
                pending_reason: None,
                credential: None,
            },
        )?;
        account_repo::update_account_credential(conn, "q1", "__pus=q")
    })
    .await
    .unwrap();
    core
}

fn quark_ok(data: serde_json::Value) -> serde_json::Value {
    json!({ "status": 200, "code": 0, "data": data })
}

fn draft() -> BatchDraft {
    serde_json::from_value(json!({
        "provider": "quark", "providerAccountId": "q1", "providerAccountName": "夸克一号",
        "ydisksAccountId": "y1", "ydisksAccountName": "后台", "targetFolderRef": "0",
        "shortLinkTargets": [], "executable": 1, "waitingQuota": 0,
        "resources": [{ "id": "r1", "provider": "quark", "sourceUrl": "https://pan.quark.cn/s/abc", "title": "剧集" }]
    }))
    .unwrap()
}

#[tokio::test]
async fn transfer_reads_the_account_and_runs_the_platform_flow() {
    let core = core_with_account().await;
    let ports = StatePorts::new(core.clone(), TransferRateLimiter::default());
    let server = MockServer::start().await;
    server
        .on("POST", QUARK_TOKEN, quark_ok(json!({ "stoken": "st" })))
        .on("GET", "https://drive-h.quark.cn/1/clouddrive/share/sharepage/detail", json!({ "status": 200, "data": { "list": [{ "fid": "f", "share_fid_token": "t" }] }, "metadata": { "_total": 1 } }))
        .on("POST", "https://drive.quark.cn/1/clouddrive/share/sharepage/save", quark_ok(json!({ "task_id": "s" })))
        .on_seq("GET", "https://drive-pc.quark.cn/1/clouddrive/task", vec![quark_ok(json!({ "status": 2, "save_as": { "save_as_top_fids": ["n"] } })), quark_ok(json!({ "status": 2, "share_id": "sh" }))])
        .on("POST", "https://drive-pc.quark.cn/1/clouddrive/share", quark_ok(json!({ "task_id": "t2" })))
        .on("POST", "https://drive-pc.quark.cn/1/clouddrive/share/password", quark_ok(json!({ "share_url": "https://pan.quark.cn/s/new" })));
    let outcome = server.run(ports.transfer("q1".into(), "https://pan.quark.cn/s/abc".into(), "0".into(), "剧集".into())).await.unwrap();
    assert_eq!(("https://pan.quark.cn/s/new", vec!["n".to_string()]), (outcome.share_url.as_str(), outcome.saved_fids));
    // 账号的 Cookie 带到了网盘请求上。
    assert_eq!(Some("__pus=q"), server.only(QUARK_TOKEN).header("cookie"));

    // 平台报错：原样返回。
    server.on("POST", QUARK_TOKEN, json!({ "status": 404, "code": 41006, "message": "分享不存在" }));
    let error = server.run(ports.transfer("q1".into(), "https://pan.quark.cn/s/abc".into(), "0".into(), "t".into())).await.unwrap_err();
    assert_eq!("分享不存在", error.message);
    // 账号不存在：不发请求。
    let before = server.requests().len();
    assert!(server.run(ports.transfer("nope".into(), "https://pan.quark.cn/s/abc".into(), "0".into(), "t".into())).await.is_err());
    assert_eq!(before, server.requests().len());
}

#[tokio::test]
async fn backend_registration_uses_the_api_key_and_maps_results() {
    let core = core();
    let ports = StatePorts::new(core.clone(), TransferRateLimiter::default());
    let server = MockServer::start().await;
    // 没配置 API Key：不登记后台。
    assert!(!server.run(ports.api_key_configured()).await);
    assert_eq!(401, server.run(ports.create_original_link("y1".into(), "t".into(), "u".into())).await.unwrap_err().code);
    with_connection(&core, "settings", |conn| settings_repo::save_api_key(conn, "sk-1")).await.unwrap();
    assert!(server.run(ports.api_key_configured()).await);

    server.on("POST", ORIGINALS, json!({ "code": 0, "message": "ok", "data": { "id": "o-1" } }));
    server.on("POST", LINKS, json!({ "code": 0, "message": "ok", "data": { "short_url": "https://t.example/r/1" } }));
    let id = server.run(ports.create_original_link("y1".into(), "剧集".into(), "https://pan.quark.cn/s/new".into())).await.unwrap();
    assert_eq!("o-1", id);
    assert_eq!(Some("sk-1"), server.only(ORIGINALS).header("x-api-key"));
    let target: ShortLinkTarget = serde_json::from_value(json!({
        "id": "t1", "channelId": "c1", "channelName": "抖音", "domain": "t.example", "ydisksAccountId": "y1", "ydisksAccountName": "后台", "enabled": true
    }))
    .unwrap();
    let link = server.run(ports.create_short_link("剧集".into(), "o-1".into(), target)).await.unwrap();
    assert_eq!((Some("c1".to_string()), "抖音", "t.example", "https://t.example/r/1"), (link.channel_id, link.channel_name.as_str(), link.domain.as_str(), link.short_url.as_str()));
    let body = server.only(LINKS).json();
    assert_eq!((json!("o-1"), json!("y1"), json!("t.example")), (body["original_link_id"].clone(), body["account_id"].clone(), body["short_domain"].clone()));

    // 额度不足：后台错误码原样带回。
    server.on("POST", LINKS, json!({ "code": 1101, "message": "额度不足", "data": {} }));
    let target: ShortLinkTarget = serde_json::from_value(json!({ "id": "t", "channelId": "c", "channelName": "n", "domain": "d", "ydisksAccountId": "y1", "ydisksAccountName": "", "enabled": true })).unwrap();
    assert_eq!(1101, server.run(ports.create_short_link("t".into(), "o".into(), target)).await.unwrap_err().code);
}

#[tokio::test]
async fn batches_and_history_round_trip_through_sqlite() {
    let core = core_with_account().await;
    let ports = StatePorts::new(core.clone(), TransferRateLimiter::default());
    let batch = reducer::create_batch(&draft(), &[]);
    ports.save_batch(batch.clone()).await.unwrap();
    let (batches, history) = ports.load().await.unwrap();
    assert_eq!((1, 0), (batches.len(), history.len()));
    // 保存时更新时间改成实际时间，其余字段原样读回。
    assert_eq!(Batch { updated_at: batches[0].updated_at.clone(), ..batch.clone() }, batches[0]);

    let done = reducer::batch_to_history(&batch, HistoryStatus::Success);
    ports.archive(batch.id.clone(), done.clone()).await.unwrap();
    let (batches, history) = ports.load().await.unwrap();
    assert_eq!((0, 1), (batches.len(), history.len()));
    assert_eq!((done.id.clone(), done.total), (history[0].id.clone(), history[0].total));

    // 宿主附加数据随批次存取。
    let with_extensions = Batch { extensions: Some(serde_json::json!({ "host": { "k": 1 } })), ..batch.clone() };
    let row = batch_to_row(&with_extensions);
    assert_eq!(r#"{"host":{"k":1}}"#, row.extensions_json);
    assert_eq!(with_extensions.extensions, batch_from_row(&row).unwrap().extensions);

    // 看不懂的状态、明细、短链目标（如装回旧版后遇到新版的取值）：整条跳过；空列与损坏的日志按空处理。
    let mut row = batch_to_row(&batch);
    row.status = "weird".into();
    assert!(batch_from_row(&row).is_none());
    let mut row = batch_to_row(&batch);
    (row.items_json, row.logs_json) = (String::new(), "{bad".into());
    let loaded = batch_from_row(&row).unwrap();
    assert!(loaded.items.is_empty() && loaded.logs.is_empty());
    let mut row = batch_to_row(&batch);
    row.short_link_targets_json = "{bad".into();
    assert!(batch_from_row(&row).is_none());
    let mut history_row = history_to_row(&done);
    history_row.status = "weird".into();
    assert!(history_from_row(&history_row).is_none());

    // 明细里有不认识的取值：不加载，也不会被之后的保存覆盖，换回新版后原样可用。
    let unknown = batch_to_row(&batch).items_json.replacen("\"status\":\"", "\"status\":\"future_", 1);
    assert!(unknown.contains("future_"));
    let mut row = batch_to_row(&batch);
    row.items_json = unknown.clone();
    let mut history_row = history_to_row(&done);
    history_row.items_json = unknown.clone();
    let stored = row.clone();
    with_connection(&core, "db", move |conn| {
        crate::db::batch_repo::save_batch(conn, &stored)?;
        crate::db::batch_repo::save_history(conn, &history_row)
    })
    .await
    .unwrap();
    let (batches, history) = ports.load().await.unwrap();
    assert_eq!((0, 0), (batches.len(), history.len()));
    let kept = with_connection(&core, "db", |conn| {
        use crate::db::batch_repo;
        Ok((batch_repo::list_batches(conn)?.remove(0).items_json, batch_repo::list_history(conn)?.remove(0).items_json))
    })
    .await
    .unwrap();
    assert_eq!((unknown.clone(), unknown), kept);

    // 登录态失效：账号标记为需要人工处理。
    ports.mark_account_attention("q1".into(), "Cookie 已失效".into()).await;
    let account = with_connection(&core, "db", |conn| account_repo::find_account(conn, "q1")).await.unwrap().unwrap();
    assert_eq!(Some("Cookie 已失效".to_string()), account.pending_reason);
    // 账号不存在时只记日志，不报错。
    ports.mark_account_attention("nope".into(), "x".into()).await;
}

/// 记录上下文、并把广告文件 ID 加进分享的钩子。
struct RecordingHook {
    seen: Mutex<Vec<BeforeShare>>,
}

impl ShareHook for RecordingHook {
    fn before_share(&self, ctx: BeforeShare) -> PortFuture<'_, BeforeShareOutcome> {
        Box::pin(async move {
            let mut fids = ctx.saved_fids.clone();
            fids.push("ad-1".to_string());
            self.seen.lock().unwrap().push(ctx);
            BeforeShareOutcome { share_fids: fids, warnings: vec!["图片上传失败".to_string()], notes: vec!["新建了广告文件夹".to_string()] }
        })
    }
}

fn quark_transfer_mocks(server: &MockServer) {
    server
        .on("POST", QUARK_TOKEN, quark_ok(json!({ "stoken": "st" })))
        .on("GET", "https://drive-h.quark.cn/1/clouddrive/share/sharepage/detail", json!({ "status": 200, "data": { "list": [{ "fid": "f", "share_fid_token": "t" }] }, "metadata": { "_total": 1 } }))
        .on("POST", "https://drive.quark.cn/1/clouddrive/share/sharepage/save", quark_ok(json!({ "task_id": "s" })))
        .on_seq("GET", "https://drive-pc.quark.cn/1/clouddrive/task", vec![quark_ok(json!({ "status": 2, "save_as": { "save_as_top_fids": ["n"] } })), quark_ok(json!({ "status": 2, "share_id": "sh" }))])
        .on("POST", "https://drive-pc.quark.cn/1/clouddrive/share", quark_ok(json!({ "task_id": "t2" })))
        .on("POST", "https://drive-pc.quark.cn/1/clouddrive/share/password", quark_ok(json!({ "share_url": "https://pan.quark.cn/s/new" })));
}

#[tokio::test]
async fn share_hook_runs_between_save_and_share_and_its_fids_are_shared() {
    let core = core_with_account().await;
    let hook = Arc::new(RecordingHook { seen: Mutex::new(vec![]) });
    let ports = StatePorts::new(core.clone(), TransferRateLimiter::default()).with_share_hook(hook.clone());
    let server = MockServer::start().await;
    quark_transfer_mocks(&server);
    let notices: super::NoticeSink = Arc::new(Mutex::new(vec![]));
    let outcome = server
        .run(ports.transfer_with(TransferRequest {
            account_id: "q1".into(),
            source_url: "https://pan.quark.cn/s/abc".into(),
            target_folder_ref: "0".into(),
            title: "剧集".into(),
            batch_id: "b1".into(),
            item_id: "i1".into(),
            extensions: Some(json!({ "k": 1 })),
            notices: notices.clone(),
        }))
        .await
        .unwrap();
    // 钩子看到刚存入的文件和批次上下文。
    let seen = hook.seen.lock().unwrap();
    assert_eq!(1, seen.len());
    assert_eq!(
        (vec!["n".to_string()], "b1", "i1", "q1", "0", Some(json!({ "k": 1 }))),
        (seen[0].saved_fids.clone(), seen[0].batch_id.as_str(), seen[0].item_id.as_str(), seen[0].account_id.as_str(), seen[0].target_folder_ref.as_str(), seen[0].extensions.clone())
    );
    // 建分享用的是钩子返回的文件，结果里的分享文件也是它们。
    assert_eq!(vec!["n".to_string(), "ad-1".to_string()], outcome.saved_fids);
    let share_body = server.only("https://drive-pc.quark.cn/1/clouddrive/share").json();
    assert_eq!(json!(["n", "ad-1"]), share_body["fid_list"]);
    assert_eq!(
        vec![(Tone::Info, "新建了广告文件夹".to_string()), (Tone::Warning, "图片上传失败".to_string())],
        *notices.lock().unwrap()
    );
}

/// 钩子没有给出文件 ID 时按存入的文件分享，不会建出空分享。
struct EmptyHook;

impl ShareHook for EmptyHook {
    fn before_share(&self, _ctx: BeforeShare) -> PortFuture<'_, BeforeShareOutcome> {
        Box::pin(async { BeforeShareOutcome::default() })
    }
}

#[tokio::test]
async fn empty_hook_result_falls_back_to_saved_files_and_no_hook_keeps_default_flow() {
    let core = core_with_account().await;
    let ports = StatePorts::new(core.clone(), TransferRateLimiter::default()).with_share_hook(Arc::new(EmptyHook));
    let server = MockServer::start().await;
    quark_transfer_mocks(&server);
    let request = || TransferRequest {
        account_id: "q1".into(),
        source_url: "https://pan.quark.cn/s/abc".into(),
        target_folder_ref: "0".into(),
        title: "剧集".into(),
        batch_id: "b".into(),
        item_id: "i".into(),
        extensions: None,
        notices: Arc::new(Mutex::new(vec![])),
    };
    let outcome = server.run(ports.transfer_with(request())).await.unwrap();
    assert_eq!(vec!["n".to_string()], outcome.saved_fids);

    // 没挂钩子的端口：transfer_with 与 transfer 结果一致。
    let plain = StatePorts::new(core, TransferRateLimiter::default());
    quark_transfer_mocks(&server);
    let outcome = server.run(plain.transfer_with(request())).await.unwrap();
    assert_eq!(("https://pan.quark.cn/s/new", vec!["n".to_string()]), (outcome.share_url.as_str(), outcome.saved_fids));
}
