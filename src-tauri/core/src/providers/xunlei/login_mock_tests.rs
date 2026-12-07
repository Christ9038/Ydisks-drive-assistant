//! 迅雷登录与鉴权的模拟测试：扫码登录、账号密码登录（含验证码与二次验证）、令牌 / 验证码刷新、凭证解析与目录权限校验。

use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::http::mock::{MockResponse, MockServer};

const DEVICE_CODE: &str = "https://xluser-ssl.xunlei.com/v1/auth/device/code";
const TOKEN: &str = "https://xluser-ssl.xunlei.com/v1/auth/token";
const CORE_LOGIN: &str = "https://xluser-ssl.xunlei.com/xluser.core.login/v3/login";
const CAPTCHA: &str = "https://xluser-ssl.xunlei.com/v1/shield/captcha/init";
const SIGNIN: &str = "https://xluser-ssl.xunlei.com/v1/auth/signin/token";
const USER_ME: &str = "https://xluser-ssl.xunlei.com/v1/user/me";
const FILES: &str = "https://api-pan.xunlei.com/drive/v1/files";
const ABOUT: &str = "https://api-pan.xunlei.com/drive/v1/about";
const SHARE: &str = "https://api-pan.xunlei.com/drive/v1/share";

/// 登录成功后取账号信息要用到的接口：目录权限校验、用户信息、容量。
fn account_info_routes(server: &MockServer, name: &str) {
    server.on("GET", FILES, json!({ "files": [] }));
    server.on("GET", USER_ME, json!({ "name": name }));
    server.on("GET", ABOUT, json!({ "quota": {} }));
}

fn logged_in(user_id: &str) -> XunleiCredential {
    let mut c = xunlei_empty_credential("t");
    c.access_token = "at-1".into();
    c.refresh_token = "rt-1".into();
    c.user_id = user_id.into();
    c
}

#[tokio::test]
async fn qr_login_waits_for_the_scan_then_connects() {
    let server = MockServer::start().await;
    server.on("POST", DEVICE_CODE, json!({ "device_code": "dc-1", "user_code": "ABCD", "verification_uri_complete": "https://i.xunlei.com/qr?c=1", "expires_in": 300 }));
    let qr = server.run(start_xunlei_login("qr-acc-1")).await.unwrap();
    assert_eq!(("ABCD", "https://i.xunlei.com/qr?c=1", 300), (qr.user_code.as_str(), qr.qrcode_url.as_str(), qr.expires_in));
    assert!(qr.qrcode_svg.contains("<svg"));
    assert_eq!(json!(XUNLEI_CLIENT_ID), server.only(DEVICE_CODE).json()["client_id"]);

    // 还没扫码：pending。
    server.on("POST", TOKEN, json!({ "error": "authorization_pending" }));
    let pending = server.run(check_xunlei_login_status("qr-acc-1")).await.unwrap();
    assert_eq!(("pending", true), (pending.status.as_str(), pending.result.is_none()));
    // 迅雷限流（429，空正文）也按 pending 处理，继续轮询。
    server.on_responses("POST", TOKEN, vec![MockResponse { status: 429, body: String::new() }]);
    assert_eq!("pending", server.run(check_xunlei_login_status("qr-acc-1")).await.unwrap().status);

    // 扫码完成：换到令牌，取账号信息，会话清掉。
    server.on("POST", TOKEN, json!({ "access_token": "at-9", "refresh_token": "rt-9", "sub": "u-9", "expires_in": 7200 }));
    account_info_routes(&server, "小明");
    let done = server.run(check_xunlei_login_status("qr-acc-1")).await.unwrap();
    let result = done.result.unwrap();
    assert_eq!(("connected", "小明", 1), (done.status.as_str(), result.login_name.as_str(), result.cookie_count));
    let stored = normalize_xunlei_credential(&result.cookie).unwrap();
    assert_eq!(("at-9", "rt-9", "u-9"), (stored.access_token.as_str(), stored.refresh_token.as_str(), stored.user_id.as_str()));
    assert_eq!(json!("dc-1"), server.requests_to(TOKEN).last().unwrap().json()["device_code"]);
    let error = server.run(check_xunlei_login_status("qr-acc-1")).await.unwrap_err();
    assert_eq!("请先生成迅雷授权二维码", error.message);
}

#[tokio::test]
async fn qr_login_reports_expired_invalid_and_other_errors() {
    let server = MockServer::start().await;
    // 没给二维码地址。
    server.on("POST", DEVICE_CODE, json!({ "device_code": "" }));
    assert_eq!("xunlei_qrcode", server.run(start_xunlei_login("qr-acc-2")).await.unwrap_err().stage);
    // 只给短链时用短链。
    server.on("POST", DEVICE_CODE, json!({ "device_code": "dc", "short_uri_complete": "https://xl.cn/s" }));
    let qr = server.run(start_xunlei_login("qr-acc-2")).await.unwrap();
    assert_eq!(("https://xl.cn/s", 120), (qr.qrcode_url.as_str(), qr.expires_in));

    for (body, code, text) in [
        (json!({ "error": "expired_token" }), 4052, "迅雷二维码已过期，请重新生成二维码后扫码"),
        (json!({ "error": "invalid_grant", "error_code": 4011 }), 4011, "迅雷扫码验证码无效，请重新生成二维码后扫码"),
        (json!({ "error": "access_denied", "error_code": 4030, "error_description": "用户拒绝授权" }), 4030, "用户拒绝授权"),
    ] {
        server.on("POST", TOKEN, body);
        let error = server.run(check_xunlei_login_status("qr-acc-2")).await.unwrap_err();
        assert_eq!((code, text), (error.code, error.message.as_str()));
    }
    // 接口本身出错（空正文 500）原样返回。
    server.on_responses("POST", TOKEN, vec![MockResponse { status: 500, body: String::new() }]);
    assert_eq!(500, server.run(check_xunlei_login_status("qr-acc-2")).await.unwrap_err().code);
    // 轮询接口：还没扫码时报“请扫码”。
    server.on("POST", TOKEN, json!({ "error": "authorization_pending" }));
    let session = XunleiLoginSession { device_code: "dc".into(), device_id: "dev".into() };
    assert!(server.run(xunlei_poll_device_token(&session)).await.unwrap_err().message.contains("扫码"));
}

#[tokio::test]
async fn password_login_runs_core_login_captcha_and_signin() {
    let server = MockServer::start().await;
    server.on("POST", CORE_LOGIN, json!({ "sessionID": "sess-1" }));
    server.on("POST", CAPTCHA, json!({ "captcha_token": "cap-1" }));
    server.on("POST", SIGNIN, json!({ "access_token": "at-p", "refresh_token": "rt-p", "user_id": "u-p", "token_type": "" }));
    account_info_routes(&server, "");
    let result = server.run(xunlei_password_login("pw-acc", " 13800000000 ", "secret", " ck ")).await.unwrap();
    // 用户信息没有名字时用默认名。
    assert_eq!("迅雷用户", result.login_name);
    let core = server.only(CORE_LOGIN).json();
    assert_eq!((json!("13800000000"), json!("secret"), json!("ck")), (core["userName"].clone(), core["passWord"].clone(), core["creditkey"].clone()));
    // 手机号登录：验证码 meta 用 phone_number。
    let captcha = server.only(CAPTCHA).json();
    assert_eq!((json!("13800000000"), json!("POST:/v1/auth/signin/token")), (captcha["meta"]["phone_number"].clone(), captcha["action"].clone()));
    // 先取验证码，再用 sessionID 换令牌。
    let order = server.paths();
    let captcha_at = order.iter().position(|p| p.ends_with("/v1/shield/captcha/init")).unwrap();
    assert!(captcha_at < order.iter().position(|p| p.ends_with("/v1/auth/signin/token")).unwrap());
    assert_eq!(json!("sess-1"), server.only(SIGNIN).json()["signin_token"]);
    let stored = normalize_xunlei_credential(&result.cookie).unwrap();
    assert_eq!(("Bearer", "at-p", "u-p"), (stored.token_type.as_str(), stored.access_token.as_str(), stored.user_id.as_str()));
    // 邮箱 / 普通用户名的 meta 字段。
    assert_eq!("email", xunlei_login_meta_key("a@b.com"));
    assert_eq!("username", xunlei_login_meta_key("abc"));
}

#[tokio::test]
async fn password_login_failures_are_specific() {
    assert_eq!(1001, xunlei_password_login("a", " ", "p", "").await.unwrap_err().code);
    assert_eq!(1001, xunlei_password_login("a", "u", "", "").await.unwrap_err().code);

    // 没有 sessionID。
    let server = MockServer::start().await;
    server.on("POST", CORE_LOGIN, json!({}));
    assert_eq!("xunlei_core_login", server.run(xunlei_password_login("a", "user", "p", "")).await.unwrap_err().stage);
    // 账号密码错误：业务错误原样带回。
    server.on("POST", CORE_LOGIN, json!({ "error": "invalid_account_or_password", "error_code": 4001, "error_description": "账号或密码错误" }));
    let error = server.run(xunlei_password_login("a", "user", "p", "")).await.unwrap_err();
    assert_eq!((4001, "invalid_account_or_password：账号或密码错误"), (error.code, error.message.as_str()));
    // 要求二次验证：带上验证页（拼好设备标识）与 creditKey。
    server.on("POST", CORE_LOGIN, json!({ "error": "review_panel", "reviewurl": "https://i.xunlei.com/review?x=1", "creditkey": "ck-9", "errorDesc": "需要验证" }));
    let error = server.run(xunlei_password_login("a", "user", "p", "")).await.unwrap_err();
    assert_eq!(("xunlei_review", 1007), (error.stage.as_str(), error.code));
    assert_eq!("ck-9", error.details["creditKey"]);
    assert!(error.details["reviewUrl"].starts_with("https://i.xunlei.com/review?x=1&deviceid="), "{}", error.details["reviewUrl"]);
    assert_eq!("需要验证", error.details["rawMessage"]);
    // 验证页地址本身没有参数 / 已带 deviceid / 没给地址。
    let c = xunlei_empty_credential("t");
    let url = |raw: &str| xunlei_review_panel_error(&json!({ "error_code": 1007, "review_url": raw }), &c).unwrap().details["reviewUrl"].clone();
    assert!(url("https://i.xunlei.com/review").contains("/review?deviceid="));
    assert_eq!("https://i.xunlei.com/review?deviceid=abc", url("https://i.xunlei.com/review?deviceid=abc"));
    assert_eq!("", url(""));

    // 验证码：要求人工验证 / 没给 token。
    server.on("POST", CORE_LOGIN, json!({ "sessionID": "sess-1" }));
    server.on("POST", CAPTCHA, json!({ "url": "https://verify.xunlei.com/x" }));
    let error = server.run(xunlei_password_login("a", "user", "p", "")).await.unwrap_err();
    assert_eq!((1003, true), (error.code, error.message.contains("https://verify.xunlei.com/x")));
    server.on("POST", CAPTCHA, json!({}));
    assert_eq!(("xunlei_captcha".to_string(), 1002), {
        let e = server.run(xunlei_password_login("a", "user", "p", "")).await.unwrap_err();
        (e.stage, e.code)
    });
    // 登录接口没给令牌。
    server.on("POST", CAPTCHA, json!({ "captcha_token": "cap" }));
    server.on("POST", SIGNIN, json!({}));
    assert_eq!("xunlei_token", server.run(xunlei_password_login("a", "user", "p", "")).await.unwrap_err().stage);
}

#[tokio::test]
async fn captcha_and_token_are_refreshed_while_calling_apis() {
    // 读接口返回验证码失效：刷新验证码（带签名）后重试，新验证码写进请求头。
    let server = MockServer::start().await;
    server.on_responses(
        "GET",
        SHARE,
        vec![
            MockResponse::status(400, json!({ "error": "captcha_invalid", "error_code": 9, "error_description": "验证码无效" })),
            MockResponse::json(json!({ "files": [] })),
        ],
    );
    server.on("POST", CAPTCHA, json!({ "captcha_token": "cap-new" }));
    let mut c = logged_in("u-1");
    server.run(xunlei_browse_share(&mut c, "s", "")).await.unwrap();
    let captcha = server.only(CAPTCHA).json();
    assert_eq!((json!("u-1"), true), (captcha["meta"]["user_id"].clone(), captcha["meta"]["captcha_sign"].as_str().unwrap().starts_with("1.")));
    assert_eq!(Some("cap-new"), server.requests_to(SHARE).last().unwrap().header("x-captcha-token"));

    // 业务错误在 200 正文里：令牌过期 → 刷新令牌重试；验证码失效 → 刷新验证码重试。
    // 刷新令牌的结果里没有用户 ID 时保留原来的，后面才能刷新验证码。
    let server = MockServer::start().await;
    server.on_seq("GET", SHARE, vec![json!({ "error": "unauthenticated", "error_code": 16 }), json!({ "error_code": 9, "error": "captcha_invalid" }), json!({ "files": [] })]);
    server.on("POST", TOKEN, json!({ "access_token": "at-2" }));
    server.on("POST", CAPTCHA, json!({ "captcha_token": "cap-2" }));
    let mut c = logged_in("u-1");
    server.run(xunlei_browse_share(&mut c, "s", "")).await.unwrap();
    assert_eq!(("at-2", "cap-2"), (c.access_token.as_str(), c.captcha_token.as_str()));

    // GET 严格接口（列目录）的同样两种情况。
    let server = MockServer::start().await;
    server.on_responses(
        "GET",
        FILES,
        vec![
            MockResponse::status(401, json!({ "error": "unauthenticated", "error_code": 16 })),
            MockResponse::json(json!({ "error": "captcha_invalid", "error_code": 9 })),
            MockResponse::json(json!({ "error": "unauthenticated", "error_code": 16 })),
            MockResponse::json(json!({ "files": [] })),
        ],
    );
    server.on("POST", TOKEN, json!({ "access_token": "at-3" }));
    server.on("POST", CAPTCHA, json!({ "captcha_token": "cap-3" }));
    let mut c = logged_in("u-1");
    // 三次重试用完仍失败：报最后一次的错误。
    let error = server.run(xunlei_json_get(&mut c, FILES, "xunlei_files", 10)).await.unwrap_err();
    assert_eq!(16, error.code);
    assert_eq!(json!({ "files": [] }), server.run(xunlei_json_get(&mut c, FILES, "xunlei_files", 10)).await.unwrap());

    // 带请求体的接口重试三次仍是验证码失效：报验证码错误。
    let server = MockServer::start().await;
    server.on_responses("POST", SHARE, vec![MockResponse::status(400, json!({ "error": "captcha_invalid", "error_code": 9 }))]);
    server.on("POST", CAPTCHA, json!({ "captcha_token": "c" }));
    let error = server.run(xunlei_json_post(&mut logged_in("u-1"), SHARE, &json!({}), "xunlei_share_create", 10)).await.unwrap_err();
    // 严格接口的错误码是 HTTP 状态码。
    assert_eq!(400, error.code);
    assert_eq!(3, server.requests_to(CAPTCHA).len());
}

#[tokio::test]
async fn refresh_failures_stop_with_a_relogin_message() {
    // 没有用户 ID 不能刷新验证码。
    let server = MockServer::start().await;
    server.on_responses("GET", SHARE, vec![MockResponse::status(400, json!({ "error": "captcha_invalid", "error_code": 9 }))]);
    let error = server.run(xunlei_browse_share(&mut logged_in(""), "s", "")).await.unwrap_err();
    assert!(error.message.contains("无法刷新验证码"));
    // 刷新验证码要人工验证 / 没给 token。
    server.on("POST", CAPTCHA, json!({ "url": "https://verify" }));
    assert_eq!(1003, server.run(xunlei_browse_share(&mut logged_in("u"), "s", "")).await.unwrap_err().code);
    server.on("POST", CAPTCHA, json!({}));
    assert_eq!(1002, server.run(xunlei_browse_share(&mut logged_in("u"), "s", "")).await.unwrap_err().code);

    // 令牌过期但没有 refresh token / 刷新接口没给新令牌。
    let server = MockServer::start().await;
    server.on_responses("GET", SHARE, vec![MockResponse::status(401, json!({ "error": "unauthenticated", "error_code": 16 }))]);
    let mut no_refresh = logged_in("u");
    no_refresh.refresh_token.clear();
    assert!(server.run(xunlei_browse_share(&mut no_refresh, "s", "")).await.unwrap_err().message.contains("refresh token 为空"));
    server.on("POST", TOKEN, json!({ "error": "invalid_grant" }));
    assert_eq!("xunlei_token", server.run(xunlei_browse_share(&mut logged_in("u"), "s", "")).await.unwrap_err().stage);
}

#[tokio::test]
async fn stored_credentials_are_parsed_and_validated() {
    assert_eq!(1001, normalize_xunlei_credential("  ").unwrap_err().code);
    let mut c = logged_in("u");
    c.access_token.clear();
    assert_eq!(1001, normalize_xunlei_credential(&xunlei_credential_to_storage(&c).unwrap()).unwrap_err().code);
    let mut old = logged_in("u");
    old.client_id = "old-client".into();
    assert!(normalize_xunlei_credential(&xunlei_credential_to_storage(&old).unwrap()).unwrap_err().message.contains("旧登录方式"));
    assert_eq!(-2, normalize_xunlei_credential("xunlei:token_json:{bad").unwrap_err().code);
    // 缺省字段补齐。
    let mut sparse = logged_in("u");
    (sparse.client_secret, sparse.client_version, sparse.package_name, sparse.api_base) = (String::new(), String::new(), String::new(), String::new());
    let filled = normalize_xunlei_credential(&xunlei_credential_to_storage(&sparse).unwrap()).unwrap();
    assert_eq!((XUNLEI_CLIENT_SECRET, XUNLEI_CLIENT_VERSION, XUNLEI_PACKAGE_NAME, XUNLEI_API_BASE), (filled.client_secret.as_str(), filled.client_version.as_str(), filled.package_name.as_str(), filled.api_base.as_str()));
    // 旧版只存了 access token 的格式。
    for raw in ["xunlei:access_token:tok-1", "tok-1"] {
        let legacy = normalize_xunlei_credential(raw).unwrap();
        assert_eq!(("tok-1", "Bearer tok-1"), (legacy.access_token.as_str(), xunlei_authorization(&legacy).as_str()));
        assert_eq!(legacy_xunlei_credential("tok-1").device_id, legacy.device_id);
        assert!(!legacy.device_id.is_empty());
    }
    let mut no_type = logged_in("u");
    no_type.token_type = " ".into();
    assert_eq!("Bearer at-1", xunlei_authorization(&no_type));
}

#[tokio::test]
async fn drive_access_check_tries_both_bases_and_explains_failures() {
    let server = MockServer::start().await;
    server.on_responses("GET", "https://custom.example/drive/v1/files", vec![MockResponse::status(403, json!({ "error": "forbidden", "error_code": 3, "error_description": "无权访问" }))]);
    server.on_responses("GET", FILES, vec![MockResponse::status(403, json!({ "error": "forbidden", "error_code": 3, "error_description": "无权访问" }))]);
    let mut c = logged_in("u");
    c.api_base = "https://custom.example/drive/v1".into();
    let error = server.run(xunlei_validate_drive_access(&mut c)).await.unwrap_err();
    assert_eq!(403, error.code);
    assert!(error.message.contains("请重新登录"), "{}", error.message);
    assert_eq!(1, server.requests_to("https://custom.example/drive/v1/files").len());

    // 返回了数据但没有文件列表。
    server.on("GET", FILES, json!({ "message": "维护中" }));
    let mut c = logged_in("u");
    let error = server.run(xunlei_validate_drive_access(&mut c)).await.unwrap_err();
    assert_eq!(("xunlei_auth", "维护中"), (error.stage.as_str(), error.message.as_str()));
    // 其它错误原样返回。
    server.on_responses("GET", FILES, vec![MockResponse::status(500, json!({ "error": "internal", "error_code": 5, "error_description": "内部错误" }))]);
    assert_eq!(500, server.run(xunlei_validate_drive_access(&mut logged_in("u"))).await.unwrap_err().code);
}

#[tokio::test]
async fn share_and_restore_edge_cases() {
    let server = MockServer::start().await;
    server.on("POST", SHARE, json!({}));
    assert_eq!("迅雷未返回新分享链接", server.run(xunlei_create_share(&mut logged_in("u"), &["a".into()])).await.unwrap_err().message);
    server.on("POST", SHARE, json!({ "share_url": "https://pan.xunlei.com/s/N?from=app", "pass_code": "p" }));
    assert_eq!("https://pan.xunlei.com/s/N?from=app&pwd=p", server.run(xunlei_create_share(&mut logged_in("u"), &["a".into()])).await.unwrap());

    // 转存接口没给任务 ID。
    let server = MockServer::start().await;
    server.on("GET", SHARE, json!({ "files": [{ "id": "a", "name": "a" }] }));
    server.on("POST", "https://api-pan.xunlei.com/drive/v1/share/restore", json!({}));
    let storage = xunlei_credential_to_storage(&logged_in("u")).unwrap();
    let error = server.run(transfer_xunlei_share(&storage, "https://pan.xunlei.com/s/VOx", "", "t")).await.unwrap_err();
    assert_eq!("xunlei_restore", error.stage);
    assert_eq!("xunlei_parse", transfer_xunlei_share(&storage, "https://example.com/x", "", "t").await.unwrap_err().stage);
}

#[tokio::test]
async fn api_errors_without_text_and_sign_in_with_sub_only() {
    // 只有错误码、没有文字说明：用通用提示。
    let error = xunlei_api_body_error(&json!({ "error_code": 7 }), "s", "迅雷接口请求失败").unwrap();
    assert_eq!((7, "迅雷接口请求失败"), (error.code, error.message.as_str()));
    // 登录接口只给 sub（没有 user_id）时用 sub 作为用户 ID。
    let server = MockServer::start().await;
    server.on("POST", CORE_LOGIN, json!({ "sessionID": "s" }));
    server.on("POST", CAPTCHA, json!({ "captcha_token": "c" }));
    server.on("POST", SIGNIN, json!({ "access_token": "a", "refresh_token": "r", "sub": "u-sub" }));
    account_info_routes(&server, "名");
    let result = server.run(xunlei_password_login("acc-sub", "user", "p", "")).await.unwrap();
    assert_eq!("u-sub", normalize_xunlei_credential(&result.cookie).unwrap().user_id);
}

#[tokio::test]
async fn remaining_refresh_and_error_paths() {
    // 正文里的普通业务错误：不刷新，直接报出（带请求体的接口与只读接口都一样）。
    let server = MockServer::start().await;
    server.on("POST", SHARE, json!({ "error": "file_not_found", "error_code": 3, "error_description": "文件不存在" }));
    assert_eq!(3, server.run(xunlei_json_post(&mut logged_in("u"), SHARE, &json!({}), "s", 5)).await.unwrap_err().code);
    server.on("GET", FILES, json!({ "error": "file_not_found", "error_code": 3 }));
    assert_eq!(3, server.run(xunlei_json_get(&mut logged_in("u"), FILES, "s", 5)).await.unwrap_err().code);
    // 只读接口返回 HTTP 400 验证码失效：刷新验证码后重试成功。
    server.on_responses("GET", FILES, vec![MockResponse::status(400, json!({ "error": "captcha_invalid", "error_code": 9 })), MockResponse::json(json!({ "files": [] }))]);
    server.on("POST", CAPTCHA, json!({ "captcha_token": "c2" }));
    let mut c = logged_in("u");
    server.run(xunlei_json_get(&mut c, FILES, "s", 5)).await.unwrap();
    assert_eq!("c2", c.captcha_token);

    // 刷新令牌：接口没给新令牌报错；给了新的用户 ID 就更新。
    let server = MockServer::start().await;
    server.on_responses("GET", SHARE, vec![MockResponse::status(401, json!({ "error": "unauthenticated", "error_code": 16 })), MockResponse::json(json!({ "files": [] }))]);
    server.on("POST", TOKEN, json!({}));
    assert!(server.run(xunlei_browse_share(&mut logged_in("u"), "s", "")).await.unwrap_err().message.contains("刷新 token 失败"));
    server.on_responses("GET", SHARE, vec![MockResponse::status(401, json!({ "error": "unauthenticated", "error_code": 16 })), MockResponse::json(json!({ "files": [] }))]);
    server.on("POST", TOKEN, json!({ "access_token": "a2", "user_id": "u-new" }));
    let mut c = logged_in("u-old");
    server.run(xunlei_browse_share(&mut c, "s", "")).await.unwrap();
    assert_eq!("u-new", c.user_id);

    // 凭证里的接口地址为空：只用默认地址校验。
    let server = MockServer::start().await;
    server.on("GET", FILES, json!({ "files": [] }));
    let mut c = logged_in("u");
    c.api_base.clear();
    assert_eq!(XUNLEI_API_BASE, server.run(xunlei_validate_drive_access(&mut c)).await.unwrap());

    // 转存任务一直没完成：超时报错，不建分享（测试里轮询间隔 1 毫秒）。
    let server = MockServer::start().await;
    server.on("GET", SHARE, json!({ "files": [{ "id": "a", "name": "a" }] }));
    server.on("POST", "https://api-pan.xunlei.com/drive/v1/share/restore", json!({ "restore_task_id": "rt-1" }));
    server.on("GET", "https://api-pan.xunlei.com/drive/v1/tasks/rt-1", json!({ "phase": "PHASE_TYPE_RUNNING", "message": "进行中" }));
    let storage = xunlei_credential_to_storage(&logged_in("u")).unwrap();
    let error = server.run(transfer_xunlei_share(&storage, "https://pan.xunlei.com/s/VOx", "", "t")).await.unwrap_err();
    assert!(error.message.contains("超时"), "{}", error.message);
    // 包名为空时验证码签名用默认包名。
    let mut c = logged_in("u");
    c.package_name.clear();
    assert!(xunlei_captcha_sign(&c).1.starts_with("1."));
    assert!(xunlei_api_body_error(&json!({ "error": "success" }), "s", "f").is_none());
}
