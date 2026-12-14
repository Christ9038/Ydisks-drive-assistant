//! 迅雷网盘接口的模拟测试：用 [`MockServer`] 扮演迅雷服务端，验证转存、建分享、令牌刷新的完整请求与处理。

use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::http::mock::{MockResponse, MockServer};

const SHARE: &str = "https://api-pan.xunlei.com/drive/v1/share";
const RESTORE: &str = "https://api-pan.xunlei.com/drive/v1/share/restore";
const TASK: &str = "https://api-pan.xunlei.com/drive/v1/tasks/rt-1";
const TOKEN: &str = "https://xluser-ssl.xunlei.com/v1/auth/token";

/// 已登录的凭证（存储串）。
fn credential() -> String {
    let mut c = xunlei_empty_credential("mock");
    c.access_token = "at-1".into();
    c.refresh_token = "rt-old".into();
    xunlei_credential_to_storage(&c).unwrap()
}

fn credential_struct() -> XunleiCredential {
    normalize_xunlei_credential(&credential()).unwrap()
}

/// 转存成功路径：浏览分享 → 提交转存 → 查任务（带 trace_file_ids）→ 建分享。
async fn happy_server() -> MockServer {
    let server = MockServer::start().await;
    server
        .on("GET", SHARE, json!({ "pass_code_token": "pct-1", "files": [{ "id": "src-a" }, { "id": "src-b" }] }))
        .on("POST", RESTORE, json!({ "restore_task_id": "rt-1" }))
        .on(
            "GET",
            TASK,
            json!({ "phase": "PHASE_TYPE_COMPLETE", "message": "完成", "params": { "trace_file_ids": r#"{"src-a":"new-a","src-b":"new-b"}"# } }),
        )
        .on("POST", SHARE, json!({ "share_url": "https://pan.xunlei.com/s/NEW1", "pass_code": "srv9" }));
    server
}

#[tokio::test]
async fn transfer_runs_the_full_flow_with_the_right_parameters() {
    let server = happy_server().await;
    let result = server
        .run(transfer_xunlei_share(&credential(), "https://pan.xunlei.com/s/VOshare?pwd=ab12", "xunlei:parent_id:dir-7", " 合集 "))
        .await
        .unwrap();
    // 提取码以迅雷返回的 pass_code 为准，拼进链接。
    assert_eq!("https://pan.xunlei.com/s/NEW1?pwd=srv9", result.share_url);
    assert_eq!((vec!["new-a".to_string(), "new-b".to_string()], "合集"), (result.saved_fids, result.title.as_str()));
    assert_eq!(
        vec![
            "GET api-pan.xunlei.com/drive/v1/share",
            "POST api-pan.xunlei.com/drive/v1/share/restore",
            "GET api-pan.xunlei.com/drive/v1/tasks/rt-1",
            "POST api-pan.xunlei.com/drive/v1/share",
        ],
        server.paths()
    );

    let browse = server.requests_to(SHARE).into_iter().find(|r| r.method == "GET").unwrap();
    assert_eq!((Some("VOshare".to_string()), Some("ab12".to_string())), (browse.param("share_id"), browse.param("pass_code")));
    assert_eq!(Some("Bearer at-1"), browse.header("authorization"));

    let restore = server.only(RESTORE).json();
    assert_eq!(
        (json!("dir-7"), json!("VOshare"), json!("pct-1"), json!(["src-a", "src-b"]), json!(true)),
        (restore["parent_id"].clone(), restore["share_id"].clone(), restore["pass_code_token"].clone(), restore["file_ids"].clone(), restore["specify_parent_id"].clone())
    );

    let create = server.requests_to(SHARE).into_iter().find(|r| r.method == "POST").unwrap().json();
    // 新分享：只分享转存出来的新文件；永久有效、不限提取次数（不传时迅雷按 0 天处理，一创建就过期）。
    assert_eq!(json!(["new-a", "new-b"]), create["file_ids"]);
    assert_eq!((json!("-1"), json!("-1")), (create["expiration_days"].clone(), create["restore_limit"].clone()));
    assert_eq!(json!("true"), create["params"]["WithPassCodeInLink"]);
}

#[tokio::test]
async fn create_share_keeps_a_link_that_already_carries_its_passcode() {
    let server = MockServer::start().await;
    server.on("POST", SHARE, json!({ "share_url": "https://pan.xunlei.com/s/NEW1?pwd=link", "pass_code": "srv9" }));
    let url = server.run(xunlei_create_share(&mut credential_struct(), &["n1".to_string()])).await.unwrap();
    assert_eq!("https://pan.xunlei.com/s/NEW1?pwd=link", url);
}

#[tokio::test]
async fn create_share_falls_back_to_the_requested_passcode() {
    let server = MockServer::start().await;
    server.on("POST", SHARE, json!({ "share_url": "https://pan.xunlei.com/s/NEW1" }));
    let url = server.run(xunlei_create_share(&mut credential_struct(), &["n1".to_string()])).await.unwrap();
    // 迅雷没回 pass_code 时，用请求里传的提取码。
    let sent = server.only(SHARE).json()["params"]["passcode"].as_str().unwrap().to_string();
    assert_eq!(format!("https://pan.xunlei.com/s/NEW1?pwd={sent}"), url);
}

#[tokio::test]
async fn expired_access_token_is_refreshed_and_the_request_retried() {
    let server = happy_server().await;
    server.on_responses(
        "GET",
        SHARE,
        vec![
            MockResponse::status(401, json!({ "error": "unauthenticated", "error_code": 16, "error_description": "token expired" })),
            MockResponse::json(json!({ "pass_code_token": "pct-1", "files": [{ "id": "src-a" }] })),
        ],
    );
    server.on("POST", TOKEN, json!({ "access_token": "at-2", "refresh_token": "rt-new", "token_type": "Bearer", "expires_in": 7200 }));
    server.run(transfer_xunlei_share(&credential(), "https://pan.xunlei.com/s/VOshare", "", "t")).await.unwrap();

    let refresh = server.only(TOKEN).json();
    assert_eq!((json!("refresh_token"), json!("rt-old")), (refresh["grant_type"].clone(), refresh["refresh_token"].clone()));
    let browses: Vec<Option<String>> =
        server.requests_to(SHARE).into_iter().filter(|r| r.method == "GET").map(|r| r.header("authorization").map(str::to_string)).collect();
    assert_eq!(vec![Some("Bearer at-1".to_string()), Some("Bearer at-2".to_string())], browses);
    // 之后的请求都用新令牌。
    assert_eq!(Some("Bearer at-2"), server.only(RESTORE).header("authorization"));
}

#[tokio::test]
async fn failures_are_reported_and_stop_the_flow() {
    // 分享已失效：带迅雷的说明。
    let server = happy_server().await;
    server.on_responses("GET", SHARE, vec![MockResponse::status(400, json!({ "error": "share_not_found", "error_code": 1, "error_description": "分享已失效" }))]);
    let error = server.run(transfer_xunlei_share(&credential(), "https://pan.xunlei.com/s/VOshare", "", "t")).await.unwrap_err();
    assert!(error.message.contains("分享已失效"), "{}", error.message);
    assert!(server.requests_to(RESTORE).is_empty());

    // 分享里没有文件。
    let server = happy_server().await;
    server.on("GET", SHARE, json!({ "pass_code_token": "pct-1", "files": [] }));
    let error = server.run(transfer_xunlei_share(&credential(), "https://pan.xunlei.com/s/VOshare", "", "t")).await.unwrap_err();
    assert_eq!("xunlei_share", error.stage);

    // 转存任务失败（如空间不足）：不再建分享。
    let server = happy_server().await;
    server.on("GET", TASK, json!({ "phase": "PHASE_TYPE_ERROR", "message": "转存失败：空间不足" }));
    let error = server.run(transfer_xunlei_share(&credential(), "https://pan.xunlei.com/s/VOshare", "", "t")).await.unwrap_err();
    assert_eq!(("xunlei_task", "转存失败：空间不足"), (error.stage.as_str(), error.message.as_str()));
    assert!(server.requests_to(SHARE).iter().all(|r| r.method == "GET"));

    // 没有登录凭证：不发请求。
    let server = MockServer::start().await;
    let error = server.run(transfer_xunlei_share("", "https://pan.xunlei.com/s/VOshare", "", "t")).await.unwrap_err();
    assert_eq!(("xunlei_auth", 1001), (error.stage.as_str(), error.code));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn without_a_trace_only_files_named_like_the_source_are_shared() {
    // 任务没给新旧 ID 对照时按原文件名在目标目录里找，目录里原有的其它文件不能被分享出去。
    let server = happy_server().await;
    server.on("GET", SHARE, json!({ "pass_code_token": "pct-1", "files": [{ "id": "src-a", "name": "第1集.mp4" }] }));
    server.on("GET", TASK, json!({ "phase": "PHASE_TYPE_COMPLETE", "message": "完成", "params": {} }));
    server.on(
        "GET",
        "https://api-pan.xunlei.com/drive/v1/files",
        json!({ "files": [{ "id": "old-1", "name": "私人照片" }, { "id": "new-a", "name": "第1集.mp4" }, { "id": "old-2", "name": "工作文档" }] }),
    );
    let result = server.run(transfer_xunlei_share(&credential(), "https://pan.xunlei.com/s/VOshare", "xunlei:parent_id:dir-7", "t")).await.unwrap();
    assert_eq!(vec!["new-a".to_string()], result.saved_fids);
    let create = server.requests_to(SHARE).into_iter().find(|r| r.method == "POST").unwrap().json();
    assert_eq!(json!(["new-a"]), create["file_ids"]);

    // 对照表不是 JSON 对象（格式变了）：同样按文件名找。
    server.on("GET", TASK, json!({ "phase": "PHASE_TYPE_COMPLETE", "message": "完成", "params": { "trace_file_ids": "[\"new-a\"]" } }));
    let result = server.run(transfer_xunlei_share(&credential(), "https://pan.xunlei.com/s/VOshare", "xunlei:parent_id:dir-7", "t")).await.unwrap();
    assert_eq!(vec!["new-a".to_string()], result.saved_fids);

    // 目录里一个同名文件都没有：报错，不建分享。
    let server = happy_server().await;
    server.on("GET", SHARE, json!({ "pass_code_token": "pct-1", "files": [{ "id": "src-a", "name": "第1集.mp4" }] }));
    server.on("GET", TASK, json!({ "phase": "PHASE_TYPE_COMPLETE", "message": "完成", "params": {} }));
    server.on("GET", "https://api-pan.xunlei.com/drive/v1/files", json!({ "files": [{ "id": "old-1", "name": "私人照片" }] }));
    let error = server.run(transfer_xunlei_share(&credential(), "https://pan.xunlei.com/s/VOshare", "", "t")).await.unwrap_err();
    assert_eq!("xunlei_share_create", error.stage);
    assert!(server.requests_to(SHARE).iter().all(|r| r.method == "GET"));
}

fn add_ad_file(fids: Vec<String>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<String>, BackendClientError>> + Send>> {
    Box::pin(async move {
        let mut fids = fids;
        fids.push("ad-9".to_string());
        Ok(fids)
    })
}

fn failing_pre_share(_fids: Vec<String>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<String>, BackendClientError>> + Send>> {
    Box::pin(async { Err(backend_error("pre_share", -9, "钩子失败")) })
}

#[tokio::test]
async fn pre_share_decides_which_files_are_shared() {
    let server = happy_server().await;
    let pre: &crate::providers::PreShare = &add_ad_file;
    let result = server
        .run(transfer_xunlei_share_with(&credential(), "https://pan.xunlei.com/s/VOshare?pwd=ab12", "xunlei:parent_id:dir-7", "合集", Some(pre)))
        .await
        .unwrap();
    assert_eq!(vec!["new-a".to_string(), "new-b".to_string(), "ad-9".to_string()], result.saved_fids);
    let create = server.requests_to(SHARE).into_iter().find(|r| r.method == "POST").unwrap().json();
    assert_eq!(json!(["new-a", "new-b", "ad-9"]), create["file_ids"]);

    // 钩子报错：转存失败，不建分享。
    let server = happy_server().await;
    let pre: &crate::providers::PreShare = &failing_pre_share;
    let error = server
        .run(transfer_xunlei_share_with(&credential(), "https://pan.xunlei.com/s/VOshare?pwd=ab12", "", "合集", Some(pre)))
        .await
        .unwrap_err();
    assert_eq!("钩子失败", error.message);
    assert!(server.requests_to(SHARE).iter().all(|r| r.method == "GET"));
}
