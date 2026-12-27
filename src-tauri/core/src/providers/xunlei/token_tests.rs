//! 令牌接力：刷新后写回数据库、并发只刷一次、旧凭证串继续可用。

use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::db::{account_repo, models::AccountRow, DbState};
use crate::http::mock::{MockResponse, MockServer};

const FILES: &str = "https://api-pan.xunlei.com/drive/v1/files";
const TOKEN: &str = "https://xluser-ssl.xunlei.com/v1/auth/token";

fn stored(access: &str, refresh: &str) -> String {
    let mut c = xunlei_empty_credential("tokens");
    c.access_token = access.into();
    c.refresh_token = refresh.into();
    xunlei_credential_to_storage(&c).unwrap()
}

fn row(id: &str, provider: &str, credential: Option<String>) -> AccountRow {
    AccountRow {
        id: id.into(),
        provider: provider.into(),
        display_name: id.into(),
        status: "connected".into(),
        login_name: "n".into(),
        purpose: String::new(),
        last_checked: "刚刚".into(),
        pending_reason: None,
        credential,
    }
}

fn refresh_of(db: &DbState, id: &str) -> String {
    let raw = account_repo::find_account(&db.0.lock().unwrap(), id).unwrap().unwrap().credential.unwrap();
    serde_json::from_str::<Value>(raw.trim_start_matches("xunlei:token_json:")).unwrap()["refreshToken"].as_str().unwrap().to_string()
}

fn expired() -> MockResponse {
    MockResponse::status(401, json!({ "error_code": 16, "error": "unauthenticated" }))
}

fn tokens(n: u32) -> Value {
    json!({ "access_token": format!("at-{n}"), "refresh_token": format!("rt-{n}"), "expires_in": 7200, "sub": "u1" })
}

async fn get(raw: &str) -> Result<Value, BackendClientError> {
    let mut credential = normalize_xunlei_credential(raw)?;
    xunlei_json_get(&mut credential, FILES, "t", 5).await
}

#[tokio::test]
async fn refreshed_tokens_are_saved_and_old_copies_keep_working() {
    let server = MockServer::start().await;
    server
        .on_responses("GET", FILES, vec![expired(), MockResponse::json(json!({ "files": [] })), MockResponse::json(json!({ "files": [] })), expired(), MockResponse::json(json!({ "files": [] }))])
        .on_seq("POST", TOKEN, vec![tokens(2), tokens(3)]);
    server
        .run(async {
            let db = DbState::open(std::path::Path::new(":memory:")).unwrap();
            let old = stored("at-1", "rt-1");
            {
                let conn = db.0.lock().unwrap();
                account_repo::upsert_account(&conn, &row("mine", "xunlei", Some(old.clone()))).unwrap();
                account_repo::upsert_account(&conn, &row("other", "xunlei", Some(stored("x", "rt-other")))).unwrap();
                account_repo::upsert_account(&conn, &row("legacy", "xunlei", Some("bare".into()))).unwrap();
                account_repo::upsert_account(&conn, &row("baidu", "baidu", Some(old.clone()))).unwrap();
            }
            get(&old).await.unwrap();
            assert_eq!(("rt-2", "rt-other", "rt-1"), (refresh_of(&db, "mine").as_str(), refresh_of(&db, "other").as_str(), refresh_of(&db, "baidu").as_str()));
            // 任务手里还是最早的凭证：直接用新令牌，不再刷新；再次过期时用 rt-2 去换，而不是已作废的 rt-1。
            get(&old).await.unwrap();
            get(&old).await.unwrap();
            assert_eq!("rt-3", refresh_of(&db, "mine"));
            // 隔了两次刷新的旧凭证仍能认出是同一个账号。
            let latest = account_repo::find_account(&db.0.lock().unwrap(), "mine").unwrap().unwrap().credential.unwrap();
            assert!(xunlei_same_credential(&old, &latest) && xunlei_same_credential(&old, &old));
            assert!(!xunlei_same_credential(&old, &stored("x", "rt-other")));
            assert!(!xunlei_same_credential("BDUSS=1", &old));
            assert!(!xunlei_same_credential("xunlei:token_json:{", &old));
        })
        .await;
    let used: Vec<String> = server.requests_to(TOKEN).iter().map(|r| r.json()["refresh_token"].as_str().unwrap().to_string()).collect();
    assert_eq!(vec!["rt-1", "rt-2"], used);
}

#[tokio::test]
async fn concurrent_requests_refresh_only_once() {
    let server = MockServer::start().await;
    server
        .on_responses("GET", FILES, vec![expired(), expired(), MockResponse::json(json!({ "files": [] })), MockResponse::json(json!({ "files": [] }))])
        .on("POST", TOKEN, tokens(2));
    let old = stored("at-1", "rt-1");
    let (a, b) = server.run(async { tokio::join!(get(&old), get(&old)) }).await;
    assert!(a.is_ok() && b.is_ok());
    assert_eq!(1, server.requests_to(TOKEN).len());
}

#[tokio::test]
async fn a_failed_save_does_not_fail_the_request() {
    let server = MockServer::start().await;
    server.on_responses("GET", FILES, vec![expired(), MockResponse::json(json!({ "files": [] }))]).on("POST", TOKEN, tokens(2));
    server
        .run(async {
            let db = DbState::open(std::path::Path::new(":memory:")).unwrap();
            account_repo::upsert_account(&db.0.lock().unwrap(), &row("mine", "xunlei", Some(stored("at-1", "rt-1")))).unwrap();
            db.0.lock().unwrap().execute_batch("CREATE TRIGGER t BEFORE UPDATE ON provider_accounts BEGIN SELECT RAISE(ABORT, 'x'); END").unwrap();
            get(&stored("at-1", "rt-1")).await.unwrap();
        })
        .await;
}

#[test]
fn a_credential_without_a_refresh_token_is_left_alone() {
    let mut credential = xunlei_empty_credential("tokens");
    assert!(!tokens::adopt_latest(&mut credential));
}

#[tokio::test]
async fn patch_requests_send_the_body_and_refresh_an_expired_token() {
    let server = MockServer::start().await;
    let url = "https://api-pan.xunlei.com/drive/v1/files/f1";
    server
        .on_responses("PATCH", url, vec![expired(), MockResponse::json(json!({ "id": "f1", "name": "新名" }))])
        .on("POST", TOKEN, tokens(2));
    server
        .run(async {
            let mut credential = normalize_xunlei_credential(&stored("at-1", "rt-1")).unwrap();
            let renamed = xunlei_json_patch(&mut credential, url, &json!({ "name": "新名" }), "t", 5).await.unwrap();
            assert_eq!(json!("新名"), renamed["name"]);
            assert_eq!("rt-2", credential.refresh_token);
        })
        .await;
    let sent = server.requests_to(url);
    assert_eq!(2, sent.len());
    assert!(sent.iter().all(|request| request.json() == json!({ "name": "新名" })));
}

#[tokio::test]
async fn a_row_left_behind_by_a_failed_save_catches_up_on_the_next_refresh() {
    let server = MockServer::start().await;
    let ok = || MockResponse::json(json!({ "files": [] }));
    server.on_responses("GET", FILES, vec![expired(), ok(), expired(), ok()]).on_seq("POST", TOKEN, vec![tokens(2), tokens(3)]);
    server
        .run(async {
            let db = DbState::open(std::path::Path::new(":memory:")).unwrap();
            let old = stored("at-1", "rt-1");
            account_repo::upsert_account(&db.0.lock().unwrap(), &row("mine", "xunlei", Some(old.clone()))).unwrap();
            db.0.lock().unwrap().execute_batch("CREATE TRIGGER t BEFORE UPDATE ON provider_accounts BEGIN SELECT RAISE(ABORT, 'x'); END").unwrap();
            get(&old).await.unwrap();
            assert_eq!("rt-1", refresh_of(&db, "mine"));
            db.0.lock().unwrap().execute_batch("DROP TRIGGER t").unwrap();
            get(&old).await.unwrap();
            assert_eq!("rt-3", refresh_of(&db, "mine"));
        })
        .await;
}

#[tokio::test]
async fn one_account_waiting_to_refresh_does_not_block_another() {
    let server = MockServer::start().await;
    server.on_responses("GET", FILES, vec![expired(), MockResponse::json(json!({ "files": [] }))]).on("POST", TOKEN, tokens(2));
    server
        .run(async {
            let _slow = tokens::refresh_turn("rt-slow").lock_owned().await;
            let other = stored("at-1", "rt-1");
            tokio::time::timeout(std::time::Duration::from_secs(5), get(&other)).await.expect("不应等别的账号").unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_cancelled_caller_does_not_lose_the_new_token() {
    let server = MockServer::start().await;
    server.on_responses("GET", FILES, vec![expired()]).on("POST", TOKEN, tokens(2));
    server
        .run(async {
            let db = DbState::open(std::path::Path::new(":memory:")).unwrap();
            let old = stored("at-1", "rt-1");
            account_repo::upsert_account(&db.0.lock().unwrap(), &row("mine", "xunlei", Some(old.clone()))).unwrap();
            // 令牌请求一到服务器就丢弃调用方，此时它还没有看到响应。
            let sent = async {
                while server.requests_to(TOKEN).is_empty() {
                    tokio::task::yield_now().await;
                }
            };
            tokio::select! {
                biased;
                _ = sent => {}
                _ = get(&old) => panic!("应在返回前取消"),
            }
            let saved = async {
                while refresh_of(&db, "mine") != "rt-2" {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(std::time::Duration::from_secs(5), saved).await.expect("新令牌应写回数据库");
        })
        .await;
}

#[tokio::test]
async fn saving_a_login_check_never_puts_an_older_token_back() {
    let server = MockServer::start().await;
    server.on_responses("GET", FILES, vec![expired(), MockResponse::json(json!({ "files": [] }))]).on("POST", TOKEN, tokens(2));
    server
        .run(async {
            let db = DbState::open(std::path::Path::new(":memory:")).unwrap();
            let old = stored("at-1", "rt-1");
            account_repo::upsert_account(&db.0.lock().unwrap(), &row("mine", "xunlei", Some(old.clone()))).unwrap();
            get(&old).await.unwrap();
            // 检测登录时读到的还是旧凭证，结束后才保存。
            let scope = crate::http::client::request_scope();
            crate::db::save_login_result(&db, "mine".into(), old.clone(), "n".into()).await.unwrap();
            assert_eq!("rt-2", refresh_of(&db, "mine"));
            assert_eq!("BDUSS=1", latest_for_storage(&scope, "BDUSS=1".into()).unwrap());
            let fresh = stored("at-9", "rt-9");
            assert_eq!(fresh, latest_for_storage(&scope, fresh.clone()).unwrap());
        })
        .await;
}
