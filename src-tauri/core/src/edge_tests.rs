//! 出错路径与边界情况的集中测试：统一的错误转换、数据库读写失败、HTTP 头与响应解析、
//! 严格接口的空正文、旧版设置迁移等。正常流程在各模块自己的测试里。

use pretty_assertions::assert_eq;
use serde_json::json;

use crate::db::{proxy_repo, with_connection};
use crate::error::{backend_error, fail_plain, fail_with, BackendClientError};
use crate::http::client::{percent_decode, run_http_json_request_strict, run_http_request};
use crate::http::mock::{MockResponse, MockServer};
use crate::state::{Core, CoreState};

fn core() -> Core {
    let dir = std::env::temp_dir().join(format!("ydisks-edge-{}", uuid::Uuid::now_v7()));
    Core::open(&dir.join("data"), &dir.join("config")).unwrap()
}

#[test]
fn errors_display_and_convert_in_one_place() {
    let error = backend_error("db", -7, "坏了");
    assert_eq!("[db] (code=-7) 坏了", error.to_string());
    let converted: BackendClientError = fail_with("db", -7, "读取失败：")("磁盘满");
    assert_eq!(("db", -7, "读取失败：磁盘满"), (converted.stage.as_str(), converted.code, converted.message.as_str()));
    let plain: BackendClientError = fail_plain("lock", -9, "锁被占用")(());
    assert_eq!("锁被占用", plain.message);
    // 也是标准错误类型，可以放进 Box<dyn Error>。
    let boxed: Box<dyn std::error::Error> = Box::new(error);
    assert!(boxed.to_string().contains("坏了"));
}

#[tokio::test]
async fn database_failures_surface_as_errors() {
    let core = core();
    // 表被删掉（模拟数据库损坏）：读写都报错，不当成空数据。
    with_connection(&core, "db", |conn| {
        conn.execute_batch("DROP TABLE proxies; DROP TABLE provider_accounts;")
            .map_err(fail_with("db", -7, ""))
    })
    .await
    .unwrap();
    let error = with_connection(&core, "db", |conn| proxy_repo::list_proxies(conn)).await.unwrap_err();
    assert_eq!(("db", -7), (error.stage.as_str(), error.code));
    assert!(error.message.starts_with("读取代理失败："), "{}", error.message);
    // 标记账号失败只记日志，不影响引擎继续运行。
    let ports = crate::engine::ports::StatePorts::new(core.clone(), crate::rate_limit::TransferRateLimiter::default());
    crate::engine::EnginePorts::mark_account_attention(&ports, "q1".into(), "x".into()).await;
    assert!(crate::db::update_account_credential(&core, "q1".into(), "c".into()).await.is_err());
}

#[test]
fn percent_decoding_accepts_both_cases_and_keeps_bad_escapes() {
    assert_eq!("a+b/c", percent_decode("a%2bb%2Fc"));
    assert_eq!("100%zz", percent_decode("100%zz"));
}

#[tokio::test]
async fn malformed_headers_and_responses_are_reported() {
    let server = MockServer::start().await;
    let error = server.run(run_http_request("GET", "https://x.test/a", &["没有冒号".into()], None, "t", 5, "")).await.unwrap_err();
    assert!(error.message.contains("HTTP Header 格式无效"));
    let error = server.run(run_http_request("GET", "https://x.test/a", &["Bad Name: v".into()], None, "t", 5, "")).await.unwrap_err();
    assert!(error.message.contains("HTTP Header 名称无效"));
    let error = server.run(run_http_request("GET", "https://x.test/a", &["X: a\u{7f}b".into()], None, "t", 5, "")).await.unwrap_err();
    assert!(error.message.contains("HTTP Header 值无效"));
    let error = server.run(run_http_request("BAD METHOD", "https://x.test/a", &[], None, "t", 5, "")).await.unwrap_err();
    assert!(error.message.contains("HTTP 方法无效"));

    // 不是 JSON：空正文与有内容的提示不同（有内容时带上原文，便于排查）。
    server.on_responses("GET", "https://x.test/html", vec![MockResponse { status: 200, body: "<html>维护中</html>".into() }]);
    let error = server.run(run_http_request("GET", "https://x.test/html", &[], None, "t", 5, "夸克")).await.unwrap_err();
    assert!(error.message.starts_with("解析夸克响应失败：") && error.message.contains("<html>维护中</html>"), "{}", error.message);
    server.on_responses("GET", "https://x.test/empty", vec![MockResponse { status: 200, body: "  ".into() }]);
    let error = server.run(run_http_request("GET", "https://x.test/empty", &[], None, "t", 5, "")).await.unwrap_err();
    assert!(!error.message.contains("响应内容"), "{}", error.message);

    // 严格接口：成功的空正文按 null；失败的空正文报状态码。
    server.on_responses("POST", "https://x.test/strict", vec![MockResponse { status: 204, body: String::new() }]);
    assert_eq!(json!(null), server.run(run_http_json_request_strict::<serde_json::Value>("POST", "https://x.test/strict", &[], None, "t", 5)).await.unwrap());
    server.on_responses("POST", "https://x.test/strict", vec![MockResponse { status: 503, body: String::new() }]);
    assert_eq!(503, server.run(run_http_json_request_strict::<serde_json::Value>("POST", "https://x.test/strict", &[], None, "t", 5)).await.unwrap_err().code);
}

#[tokio::test]
async fn legacy_transfer_intervals_move_from_the_database_to_the_config_file() {
    let dir = std::env::temp_dir().join(format!("ydisks-legacy-{}", uuid::Uuid::now_v7()));
    {
        let core = Core::open(&dir.join("data"), &dir.join("config")).unwrap();
        // 旧版把间隔存在数据库的设置表里。
        with_connection(&core, "settings", |conn| {
            conn.execute(
                "INSERT INTO app_settings (key, value, updated_at) VALUES ('transfer_intervals', '{\"quark\":11,\"baidu\":12,\"xunlei\":13}', 'x')",
                [],
            )
            .map_err(fail_with("db", -7, ""))
        })
        .await
        .unwrap();
    }
    let reopened = Core::open(&dir.join("data"), &dir.join("config")).unwrap();
    let intervals = crate::runtime_config::state(&reopened).unwrap().get().unwrap().transfer_intervals;
    assert_eq!((11, 12, 13), (intervals.quark, intervals.baidu, intervals.xunlei));
    assert!(reopened.db_state().is_some() && reopened.runtime_config_state().is_some());
}

#[tokio::test]
async fn api_key_is_verified_against_the_backend_before_it_is_saved() {
    let core = core();
    let engine = crate::engine::build_engine(core.clone(), core.limiter.clone(), std::sync::Arc::new(crate::events::NullEvents));
    let ctx = crate::registry::Ctx { state: core.clone(), limiter: core.limiter.clone(), engine };
    let server = MockServer::start().await;
    server.on("GET", "https://console.mock/api/v1/assets/quotas", json!({ "code": 0, "message": "ok", "data": { "max_links": 10, "used_links": 1 } }));
    let quota = server
        .run(crate::registry::Registry::<Core>::default().call(ctx, "configure_backend_api_key_command", json!({ "apiKey": " sk-new " })))
        .await
        .unwrap();
    assert_eq!(json!(10), quota["maxLinks"], "{quota}");
    assert_eq!(Some("sk-new"), server.only("https://console.mock/api/v1/assets/quotas").header("x-api-key"));
    let saved = with_connection(&core, "settings", |conn| crate::db::settings_repo::load_api_key(conn)).await.unwrap();
    assert_eq!("sk-new", saved);
}

// ———— 后台接口返回缺字段、报表接口、代理设置、各种无法识别的输入 ————

use crate::backend::client::OwnedAuth;
use crate::types::{BackendShortLinkTarget, Provider};

fn target() -> BackendShortLinkTarget {
    BackendShortLinkTarget { account_id: "y1".into(), channel_id: "c1".into(), channel_name: "抖音".into(), domain: "t.example".into() }
}

#[tokio::test]
async fn backend_link_creation_reports_missing_fields() {
    let auth = OwnedAuth::ApiKey("sk".into());
    let server = MockServer::start().await;
    let originals = "https://console.mock/api/v1/assets/accounts/y1/original-links";
    let links = "https://console.mock/api/v1/assets/links";
    server.on("POST", originals, json!({ "code": 0, "message": "ok", "data": {} }));
    let error = server.run(crate::backend::links::create_original_link(&auth, "y1", "t", "u")).await.unwrap_err();
    assert_eq!("后台未返回原始链接结果", error.message);
    server.on("POST", originals, json!({ "code": 0, "message": "ok", "data": { "id": "o1" } }));
    server.on("POST", links, json!({ "code": 0, "message": "ok", "data": {} }));
    assert_eq!("后台未返回短链 URL", server.run(crate::backend::links::create_short_link(&auth, "t", "o1", &target())).await.unwrap_err().message);
    assert_eq!("后台未返回短链 URL", server.run(crate::backend::links::create_backend_links(&auth, "y1", "t", "u", &[target()])).await.unwrap_err().message);
    // 成功：原始链接 + 每个渠道一条短链；没选渠道时只登记原始链接。
    server.on("POST", links, json!({ "code": 0, "message": "ok", "data": { "short_url": "https://t.example/r/1" } }));
    let created = server.run(crate::backend::links::create_backend_links(&auth, "y1", "t", "u", &[target()])).await.unwrap();
    assert_eq!(("o1", 1), (created.original_link_id.as_str(), created.short_links.len()));
    assert!(server.run(crate::backend::links::create_backend_links(&auth, "y1", "t", "u", &[])).await.unwrap().short_links.is_empty());
    assert_eq!("缺少 Ydisks 后台账号", crate::backend::links::create_backend_links(&auth, " ", "t", "u", &[]).await.unwrap_err().message);
}

#[tokio::test]
async fn report_endpoints_are_read_through_the_backend() {
    use crate::backend::reports::{fetch_report_dashboard, fetch_report_links, fetch_report_trend, TrendDimension};
    let auth = OwnedAuth::ApiKey("sk".into());
    let server = MockServer::start().await;
    server.on("GET", "https://console.mock/api/v1/reports/dashboard", json!({ "code": 0, "message": "ok", "data": { "today": { "short_pv": 3 } } }));
    let dashboard = server.run(fetch_report_dashboard(&auth, Some("2026-11-21"))).await.unwrap();
    assert_eq!(json!(3), dashboard["today"]["short_pv"]);
    assert_eq!(Some("2026-11-21".to_string()), server.only("https://console.mock/api/v1/reports/dashboard").param("date"));
    server.on("GET", "https://console.mock/api/v1/reports/trend", json!({ "code": 0, "message": "ok", "data": { "points": [{ "date": "2026-11-01", "short_pv": 5 }] } }));
    let trend = server.run(fetch_report_trend(&auth, "2026-11-01", "2026-11-02", TrendDimension::Global, None)).await.unwrap();
    assert_eq!(5, trend.points[0].short_pv);
    server.on("GET", "https://console.mock/api/v1/reports/trend", json!({ "code": 0, "message": "ok", "data": { "points": "不是数组" } }));
    assert!(server.run(fetch_report_trend(&auth, "2026-11-01", "2026-11-02", TrendDimension::Global, None)).await.unwrap_err().message.starts_with("解析趋势数据失败"));
    server.on("GET", "https://console.mock/api/v1/reports/links", json!({ "code": 0, "message": "ok", "data": { "items": [], "has_more": false } }));
    let links = server.run(fetch_report_links(&auth, "2026-11-01", Some("y1"), None, 1, 50)).await.unwrap();
    assert_eq!(json!(false), links["has_more"]);
}

#[tokio::test]
async fn proxies_with_missing_parts_are_rejected() {
    // 代理地址没有主机。
    assert_eq!("代理地址缺少主机", crate::http::network::parse_proxy_url("socks5:no-host").unwrap_err().message);
    // 账号选了代理却没指定是哪个（旧数据）：报错，不偷偷直连。
    let core = core();
    with_connection(&core, "db", |conn| {
        conn.execute_batch(
            "INSERT INTO provider_accounts (id, provider, display_name, status, login_name, purpose, last_checked, created_at, updated_at, network_mode)
             VALUES ('a1', 'quark', 'a', 'connected', '', '', '-', 'x', 'x', 'proxy')",
        )
        .map_err(fail_with("db", -7, ""))
    })
    .await
    .unwrap();
    let error = crate::db::load_account_network(&core, "a1".into()).await.unwrap_err();
    assert_eq!("账号已选择代理但未指定代理", error.message);
}

#[tokio::test]
async fn unrecognized_links_and_platforms_are_rejected_before_any_request() {
    let server = MockServer::start().await;
    for (provider, url, stage) in [
        (Provider::Quark, "https://example.com/x", "quark_parse"),
        (Provider::Xunlei, "https://example.com/x", "xunlei_parse"),
        (Provider::Baidu, "https://example.com/x", "baidu_parse"),
    ] {
        let credential = if provider == Provider::Xunlei {
            format!("xunlei:token_json:{}", json!({"tokenType": "Bearer", "accessToken": "a", "refreshToken": "r", "expiresIn": 1, "userId": "u", "clientId": crate::config::XUNLEI_CLIENT_ID, "clientVersion": "", "deviceId": "d", "apiBase": ""}))
        } else {
            "c=1".to_string()
        };
        assert_eq!(stage, server.run(crate::providers::share::inspect_share(provider, &credential, url)).await.unwrap_err().stage, "{provider:?}");
    }
    assert_eq!("quark_parse", crate::providers::quark::transfer_quark_share("c=1", "https://example.com/x", "0", "t").await.unwrap_err().stage);
    assert!(server.requests().is_empty());
    // 官方登录页地址；不支持的平台报错。
    assert!(crate::auth::windows::provider_login_url(Provider::Quark).await.unwrap().contains("quark"));
    assert!(crate::auth::windows::provider_login_url(Provider::Baidu).await.unwrap().contains("baidu"));
    assert_eq!("about:blank", crate::auth::windows::provider_login_url(Provider::Xunlei).await.unwrap());
    assert!(crate::auth::windows::provider_login_url(Provider::Unknown).await.is_err());
}

#[test]
fn csv_lines_fall_back_to_a_link_anywhere_and_a_default_title() {
    // 第二列不是链接时，从整行里找链接；没有标题时用默认名。
    let parsed = crate::import::parser::parse_import_csv(Provider::Baidu, "", "资源A,,备注见 https://pan.baidu.com/s/1abc\n,https://pan.baidu.com/s/1def\n", &[], true);
    let titles: Vec<&str> = parsed.accepted.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(vec!["资源A", "未命名资源"], titles);
    assert!(parsed.accepted[0].source_url.starts_with("https://pan.baidu.com/s/1abc"));
}

#[tokio::test]
async fn a_panicking_database_task_is_reported_as_an_error() {
    let core = core();
    let error = with_connection(&core, "db", |_conn| -> Result<(), BackendClientError> { panic!("模拟崩溃") }).await.unwrap_err();
    assert_eq!("db", error.stage);
}

#[test]
fn credential_sources_report_configured_by_default() {
    struct Always;
    impl crate::state::CredentialSource for Always {
        fn auth(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<OwnedAuth, BackendClientError>> + Send + '_>> {
            Box::pin(async { Ok(OwnedAuth::ApiKey("k".into())) })
        }
    }
    assert!(crate::state::CredentialSource::is_configured(&Always));
    let auth = tokio::runtime::Runtime::new().unwrap().block_on(crate::state::CredentialSource::auth(&Always)).unwrap();
    assert_eq!(OwnedAuth::ApiKey("k".into()), auth);
}

// ———— 引擎纯逻辑、模拟服务自身、无服务器地址 ————

#[test]
fn engine_error_text_and_quota_release_edge_cases() {
    use crate::engine::model::*;
    use crate::engine::reducer::{format_backend_error, release_waiting_quota};
    assert_eq!("坏了", format_backend_error(&backend_error("", 0, "坏了")));
    assert_eq!("db: 坏了（-7）", format_backend_error(&backend_error("db", -7, "坏了")));
    // 没有短链目标的批次不占额度；额度不够一项的不放行。
    let draft: BatchDraft = serde_json::from_value(json!({
        "provider": "quark", "providerAccountId": "q", "providerAccountName": "q", "ydisksAccountId": "y", "ydisksAccountName": "y",
        "targetFolderRef": "0", "executable": 0, "waitingQuota": 1,
        "shortLinkTargets": [
            {"id": "a", "channelId": "a", "channelName": "a", "domain": "d", "ydisksAccountId": "y", "ydisksAccountName": "y", "enabled": true},
            {"id": "b", "channelId": "b", "channelName": "b", "domain": "d", "ydisksAccountId": "y", "ydisksAccountName": "y", "enabled": true}
        ],
        "resources": [{"id": "r", "provider": "quark", "sourceUrl": "https://pan.quark.cn/s/a", "title": "a"}]
    }))
    .unwrap();
    let waiting = crate::engine::reducer::create_batch(&draft, &[]);
    let plain = crate::engine::reducer::create_batch(&BatchDraft { short_link_targets: vec![], ..draft.clone() }, &[]);
    let mut batches = vec![plain, waiting];
    assert!(!release_waiting_quota(&mut batches, 1));
    assert!(release_waiting_quota(&mut batches, 2));
}

#[tokio::test]
async fn the_mock_server_blocks_real_hosts_and_handles_odd_clients() {
    // 不在模拟作用域里访问外网地址：被改到一个连不上的端口，立即失败。
    let error = run_http_request("GET", "https://pan.quark.cn/x", &[], None, "t", 5, "").await.unwrap_err();
    assert!(error.message.contains("blocked-outside-mock"), "{}", error.message);
    // 客户端连上就断开 / 请求体分多次到达：模拟服务都能正常处理。
    let server = MockServer::start().await;
    server.on("POST", "https://x.test/big", json!({ "ok": true }));
    let addr = server.run(async { crate::http::mock::route("https://x.test/") }).await;
    let host = addr.trim_start_matches("http://").split('/').next().unwrap().to_string();
    drop(tokio::net::TcpStream::connect(&host).await.unwrap());
    let big = "x".repeat(50_000);
    let value = server.run(run_http_request("POST", "https://x.test/big", &[], Some(big.clone().into_bytes()), "t", 5, "")).await.unwrap();
    assert_eq!(json!({ "ok": true }), value);
    assert_eq!(big.len(), server.only("https://x.test/big").body.len());
}

#[tokio::test]
async fn backend_calls_fail_clearly_without_a_configured_server() {
    // 没配置服务器地址、也不在模拟作用域里：不会向任何默认地址发请求。
    if crate::backend::client::console_api_base().is_empty() {
        let error = crate::backend::client::console_endpoint("/x", "s").unwrap_err();
        assert!(error.message.contains("未配置服务器地址"));
    }
    assert_eq!(("夸克", "百度", "迅雷"), (crate::providers::provider_name(Provider::Quark), crate::providers::provider_name(Provider::Baidu), crate::providers::provider_name(Provider::Xunlei)));
}

#[tokio::test]
async fn small_lite_branches() {
    use crate::backend::reports::TrendDimension;
    use crate::db::{account_repo, settings_repo::TransferIntervals};
    use crate::engine::model::ProviderTag;
    // 报表维度的接口取值。
    for (dimension, text) in [(TrendDimension::Account, "ACCOUNT"), (TrendDimension::Channel, "CHANNEL"), (TrendDimension::OriginalLink, "ORIGINAL_LINK"), (TrendDimension::DeviceType, "DEVICE_TYPE")] {
        let path = crate::backend::reports::trend_path("2026-11-01", "2026-11-02", dimension, Some("x")).unwrap();
        assert!(path.contains(&format!("dimension={text}")), "{path}");
    }
    // 各平台的转存间隔；未知平台用默认值。
    let intervals = TransferIntervals { quark: 5, baidu: 6, xunlei: 7 };
    assert_eq!((6, 7, crate::db::settings_repo::DEFAULT_TRANSFER_INTERVAL_SECONDS), (intervals.for_provider("baidu"), intervals.for_provider("xunlei"), intervals.for_provider("pikpak")));
    assert_eq!(("百度", "迅雷", "未知"), (ProviderTag::Baidu.label(), ProviderTag::Xunlei.label(), ProviderTag::Unknown.label()));
    // 不存在的账号：写凭证 / 保存登录结果 / 清理凭证都报“账号不存在”。
    let core = core();
    with_connection(&core, "db", |conn| {
        for result in [
            account_repo::update_account_credential(conn, "nope", "c"),
            account_repo::save_account_credential(conn, "nope", "c", "n"),
            account_repo::clear_account_credential(conn, "nope"),
        ] {
            assert_eq!("账号不存在", result.unwrap_err().message);
        }
        Ok(())
    })
    .await
    .unwrap();
    // 登记原始链接缺后台账号。
    assert_eq!("缺少 Ydisks 后台账号", crate::backend::links::create_original_link(&OwnedAuth::ApiKey("k".into()), " ", "t", "u").await.unwrap_err().message);
    // 转存限流：第二次要等。
    let limiter = crate::rate_limit::TransferRateLimiter::default();
    let interval = std::time::Duration::from_millis(20);
    limiter.wait_interval("edge:test", interval).await;
    let started = std::time::Instant::now();
    limiter.wait_interval("edge:test", interval).await;
    assert!(started.elapsed() >= std::time::Duration::from_millis(10));
}

#[tokio::test]
async fn remaining_lite_branches() {
    use crate::providers::quark::{build_quark_cookie_header, quark_success};
    // 空名 Cookie 跳过。
    let header = build_quark_cookie_header(vec![cookie::Cookie::new("", "x"), cookie::Cookie::new("a", "1")]);
    assert_eq!("a=1", header);
    // 禁止分享但没有恢复时间：只给原文。
    assert_eq!("分享受限", quark_success(json!({ "status": 41029, "message": "分享受限" }), "s").unwrap_err().message);
    // 旧版设置里没有密钥：只返回当前是否已有密钥。
    let core = core();
    assert!(!with_connection(&core, "settings", |conn| crate::db::settings_repo::import_legacy_api_key(conn, None)).await.unwrap());

    let server = MockServer::start().await;
    let credential = format!("xunlei:token_json:{}", json!({"tokenType": "Bearer", "accessToken": "a", "refreshToken": "r", "expiresIn": 1, "userId": "u", "clientId": crate::config::XUNLEI_CLIENT_ID, "clientVersion": "", "deviceId": "d", "apiBase": ""}));
    let files = "https://api-pan.xunlei.com/drive/v1/files";
    // 迅雷列文件翻页；目录浏览首选过滤结果为空时，退回只排除回收站的过滤。
    server.on_seq("GET", files, vec![
        json!({ "files": [] }),
        json!({ "files": [{ "id": "a", "name": "a", "kind": "drive#file" }], "next_page_token": "p2" }),
        json!({ "files": [{ "id": "b", "name": "b", "kind": "drive#file" }], "next_page_token": "" }),
    ]);
    assert_eq!(2, server.run(crate::providers::files::list_entries(Provider::Xunlei, &credential, "")).await.unwrap().len());
    let server = MockServer::start().await;
    server.on_seq("GET", files, vec![
        json!({ "files": [] }),
        json!({ "files": [] }),
        json!({ "files": [{ "id": "d", "name": "进行中的目录", "kind": "drive#folder" }] }),
    ]);
    let folders = server.run(crate::providers::folders::list_xunlei_folders(&credential, "")).await.unwrap();
    assert_eq!(1, folders.len());
    assert!(!server.requests_to(files).last().unwrap().param("filters").unwrap().contains("phase"));

    // bdstoken 缓存到期后重新取。
    let server = MockServer::start().await;
    server.on("GET", "https://pan.baidu.com/api/gettemplatevariable", json!({ "errno": 0, "result": { "bdstoken": "bd" } }));
    server.run(crate::providers::baidu::baidu_get_bdstoken("BDUSS=ttl")).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    server.run(crate::providers::baidu::baidu_get_bdstoken("BDUSS=ttl")).await.unwrap();
    assert_eq!(2, server.requests_to("https://pan.baidu.com/api/gettemplatevariable").len());
}

/// 不能转成 JSON 的请求体（键不是字符串的 map）：在发请求前就报错。
fn unserializable() -> std::collections::HashMap<(u8, u8), u8> {
    std::collections::HashMap::from([((1, 2), 3)])
}

#[tokio::test]
async fn request_bodies_that_cannot_become_json_fail_before_sending() {
    let server = MockServer::start().await;
    let body = unserializable();
    let error = server
        .run(crate::http::client::run_http_json_request("POST", "https://pan.quark.cn/x", &[], Some(&body), "s", 5))
        .await
        .unwrap_err();
    assert_eq!((-5, true), (error.code, error.message.starts_with("序列化请求失败：")));
    let error = server
        .run(crate::backend::client::run_backend_json_request_with_timeout("key", "POST", "/api/v1/x", Some(&body), "b", 5))
        .await
        .unwrap_err();
    assert_eq!((-5, true), (error.code, error.message.starts_with("序列化后台请求失败：")));
    assert!(server.paths().is_empty());
}
