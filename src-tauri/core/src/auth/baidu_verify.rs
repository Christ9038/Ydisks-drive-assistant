//! 百度网盘「安全验证」：删除等敏感操作返回 `errno=132` 时，需要用户在官方页面完成一次短信 / 设备验证。
//!
//! 流程：API 返回的 `authwidget` 拼成官方验证页地址 → 应用弹出窗口让用户验证（窗口 UA 与 API 请求完全一致，
//! 并带上该账号的 Cookie）→ 完成后广播 [`PROVIDER_VERIFY_EVENT`] → 前端重试原操作。
//! 窗口只负责让用户完成验证，业务数据一律走 API（不解析页面）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::Serialize;
use tauri::webview::cookie::Cookie;
use tauri::{Emitter, Manager};

use crate::config::{
    BAIDU_VERIFY_DONE_PATH, BAIDU_VERIFY_INIT_SCRIPT, LOGIN_DESKTOP_USER_AGENT,
    PROVIDER_VERIFY_EVENT,
};
use crate::error::{backend_error, backend_error_with_details, BackendClientError};
use crate::http::network::{current_network, NetworkConfig};

/// 验证完成事件载荷。`verified` 为 false 表示用户直接关闭了窗口（前端仍可重试，失败会再次提示验证）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderVerifyPayload {
    pub account_id: String,
    pub verified: bool,
}

/// `errno=132` 的错误码。
pub const BAIDU_VERIFY_ERRNO: i32 = 132;
/// 错误的 `stage`，前端据此识别「需要验证」。
pub const BAIDU_VERIFY_STAGE: &str = "baidu_verify";

/// 由接口返回的 `authwidget`（`saferand` / `safesign` / `safetpl`）拼出官方验证页地址；字段缺失返回 `None`。
pub fn baidu_verify_url(authwidget: &serde_json::Value) -> Option<String> {
    let field = |name: &str| {
        authwidget
            .get(name)
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric()))
    };
    Some(format!(
        "https://pan.baidu.com/disk/appeal?saferand={}&safesign={}&safetpl={}&feature=postMsg&from=web",
        field("saferand")?,
        field("safesign")?,
        field("safetpl")?
    ))
}

/// 「需要验证」错误：`details.verifyUrl` 带验证页地址。
pub fn baidu_verify_error(verify_url: String) -> BackendClientError {
    backend_error_with_details(
        BAIDU_VERIFY_STAGE,
        BAIDU_VERIFY_ERRNO,
        "百度要求安全验证：请在弹出的窗口里完成一次短信验证，之后操作会自动继续",
        HashMap::from([("verifyUrl".to_string(), verify_url)]),
    )
}

/// 只允许打开百度官方验证页，且必须是带完整参数的 `https://pan.baidu.com/disk/appeal`。
pub fn validate_verify_url(url: &str) -> Result<tauri::Url, BackendClientError> {
    let parsed = tauri::Url::parse(url.trim())
        .map_err(|error| backend_error(BAIDU_VERIFY_STAGE, -3, format!("验证页地址无效：{error}")))?;
    let ok = parsed.scheme() == "https"
        && parsed.host_str() == Some("pan.baidu.com")
        && parsed.port().is_none()
        && parsed.path() == "/disk/appeal"
        && parsed.username().is_empty()
        && ["saferand", "safesign", "safetpl"]
            .iter()
            .all(|name| parsed.query_pairs().any(|(key, value)| key == *name && !value.is_empty()));
    if ok {
        Ok(parsed)
    } else {
        Err(backend_error(BAIDU_VERIFY_STAGE, -3, "只允许打开百度官方安全验证页"))
    }
}

/// 把 `a=1; b=2` 形式的 Cookie 头拆成键值对（忽略没有 `=` 的片段）。
pub fn parse_cookie_header(header: &str) -> Vec<(String, String)> {
    header
        .split(';')
        .filter_map(|part| {
            let (name, value) = part.split_once('=')?;
            let name = name.trim();
            (!name.is_empty()).then(|| (name.to_string(), value.trim().to_string()))
        })
        .collect()
}

/// 把验证窗口里新增 / 变化的 Cookie 合并回账号凭证：同名覆盖、保持原有顺序、新增追加；值为空的更新忽略。
pub fn merge_cookie_header(existing: &str, updates: &[(String, String)]) -> String {
    let mut pairs = parse_cookie_header(existing);
    for (name, value) in updates {
        if value.is_empty() {
            continue;
        }
        match pairs.iter_mut().find(|(existing_name, _)| existing_name == name) {
            Some(pair) => pair.1 = value.clone(),
            None => pairs.push((name.clone(), value.clone())),
        }
    }
    pairs
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn verify_window_label(account_id: &str) -> String {
    let safe: String = account_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    format!("baidu-verify-{safe}")
}

/// 打开百度安全验证窗口。窗口带该账号的 Cookie 与同一出口（代理）、同一 UA，完成后广播事件并把窗口里更新的 Cookie 合并回账号。
pub(crate) async fn open_baidu_verify_window(
    app: tauri::AppHandle,
    account_id: String,
    url: String,
) -> Result<(), BackendClientError> {
    let parsed = validate_verify_url(&url)?;
    let (_, credential) = crate::db::load_account_credential(&app, account_id.clone()).await?;
    let label = verify_window_label(&account_id);
    if let Some(existing) = app.get_webview_window(&label) {
        existing
            .navigate(parsed)
            .map_err(|e| backend_error(BAIDU_VERIFY_STAGE, -7, format!("打开验证页失败：{e}")))?;
        let _ = existing.show();
        let _ = existing.set_focus();
        return Ok(());
    }

    let notified = Arc::new(AtomicBool::new(false));
    let app_for_nav = app.clone();
    let id_for_nav = account_id.clone();
    let label_for_nav = label.clone();
    let notified_for_nav = notified.clone();
    // 先开空白页写入 Cookie，再跳到验证页，保证第一个请求就带登录态。
    let mut builder = tauri::WebviewWindowBuilder::new(
        &app,
        label.clone(),
        tauri::WebviewUrl::External(tauri::Url::parse("about:blank").expect("about:blank")),
    )
    .user_agent(LOGIN_DESKTOP_USER_AGENT)
    .initialization_script(BAIDU_VERIFY_INIT_SCRIPT)
    .title("百度网盘 · 安全验证")
    .inner_size(520.0, 720.0)
    .center()
    .incognito(true)
    .on_navigation(move |url| {
        if url.path() == BAIDU_VERIFY_DONE_PATH {
            if !notified_for_nav.swap(true, Ordering::SeqCst) {
                finish(&app_for_nav, &label_for_nav, &id_for_nav, true);
            }
            return false;
        }
        true
    });
    if let NetworkConfig::Proxy { url, .. } = current_network() {
        let proxy = tauri::Url::parse(&url)
            .map_err(|e| backend_error(BAIDU_VERIFY_STAGE, -3, format!("代理地址无效：{e}")))?;
        builder = builder.proxy_url(proxy);
    }
    let window = builder
        .build()
        .map_err(|e| backend_error(BAIDU_VERIFY_STAGE, -7, format!("创建验证窗口失败：{e}")))?;
    for (name, value) in parse_cookie_header(&credential) {
        let cookie = Cookie::build((name, value)).domain(".baidu.com").path("/").secure(true).build();
        let _ = window.set_cookie(cookie);
    }
    window
        .navigate(parsed)
        .map_err(|e| backend_error(BAIDU_VERIFY_STAGE, -7, format!("打开验证页失败：{e}")))?;

    // 用户直接关窗：同样通知前端（verified=false），前端可重试。
    let app_for_close = app.clone();
    let id_for_close = account_id.clone();
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed)
            && !notified.swap(true, Ordering::SeqCst)
        {
            let _ = app_for_close.emit(
                PROVIDER_VERIFY_EVENT,
                ProviderVerifyPayload { account_id: id_for_close.clone(), verified: false },
            );
        }
    });
    Ok(())
}

/// 验证成功：合并窗口里的新 Cookie → 关窗口 → 广播事件。
fn finish(app: &tauri::AppHandle, label: &str, account_id: &str, verified: bool) {
    let app = app.clone();
    let label = label.to_string();
    let account_id = account_id.to_string();
    tauri::async_runtime::spawn(async move {
        if let Some(window) = app.get_webview_window(&label) {
            let mut updates = Vec::new();
            if let Ok(url) = tauri::Url::parse("https://pan.baidu.com/") {
                if let Ok(cookies) = window.cookies_for_url(url) {
                    updates.extend(cookies.into_iter().map(|c| (c.name().to_string(), c.value().to_string())));
                }
            }
            if let Ok((_, credential)) = crate::db::load_account_credential(&app, account_id.clone()).await {
                let merged = merge_cookie_header(&credential, &updates);
                if merged != credential {
                    let _ = crate::db::update_account_credential(&app, account_id.clone(), merged).await;
                }
            }
            let _ = window.close();
        }
        let _ = app.emit(PROVIDER_VERIFY_EVENT, ProviderVerifyPayload { account_id, verified });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[test]
    fn verify_url_is_built_from_authwidget_and_rejects_bad_fields() {
        let url = baidu_verify_url(&json!({"saferand":"abc123","safesign":"d41d8cd9","safetpl":"filemanager"})).unwrap();
        assert_eq!(
            "https://pan.baidu.com/disk/appeal?saferand=abc123&safesign=d41d8cd9&safetpl=filemanager&feature=postMsg&from=web",
            url
        );
        assert!(validate_verify_url(&url).is_ok());
        assert_eq!(None, baidu_verify_url(&json!({"saferand":"a","safesign":"b"})));
        assert_eq!(None, baidu_verify_url(&json!({"saferand":"a&x=1","safesign":"b","safetpl":"c"})));
        assert_eq!(None, baidu_verify_url(&json!({"saferand":"","safesign":"b","safetpl":"c"})));
    }

    #[test]
    fn only_the_official_appeal_page_may_be_opened() {
        let ok = "https://pan.baidu.com/disk/appeal?saferand=a&safesign=b&safetpl=c";
        assert!(validate_verify_url(ok).is_ok());
        for bad in [
            "http://pan.baidu.com/disk/appeal?saferand=a&safesign=b&safetpl=c",
            "https://evil.com/disk/appeal?saferand=a&safesign=b&safetpl=c",
            "https://pan.baidu.com.evil.com/disk/appeal?saferand=a&safesign=b&safetpl=c",
            "https://pan.baidu.com/other?saferand=a&safesign=b&safetpl=c",
            "https://pan.baidu.com/disk/appeal?saferand=a&safesign=b",
            "https://user@pan.baidu.com/disk/appeal?saferand=a&safesign=b&safetpl=c",
            "https://pan.baidu.com:8443/disk/appeal?saferand=a&safesign=b&safetpl=c",
            "javascript:alert(1)",
            "not a url",
        ] {
            assert!(validate_verify_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn verify_error_is_recognizable_and_carries_the_url() {
        let error = baidu_verify_error("https://pan.baidu.com/disk/appeal?x=1".into());
        assert_eq!((BAIDU_VERIFY_STAGE, 132), (error.stage.as_str(), error.code));
        assert_eq!("https://pan.baidu.com/disk/appeal?x=1", error.details["verifyUrl"]);
    }

    #[test]
    fn cookie_merge_overrides_appends_and_ignores_empty_values() {
        assert_eq!(
            vec![("a".to_string(), "1".to_string()), ("b".to_string(), "x=y".to_string())],
            parse_cookie_header(" a=1 ; b=x=y ; junk ; =novalue")
        );
        let merged = merge_cookie_header(
            "BDUSS=old; STOKEN=s; keep=1",
            &[("BDUSS".into(), "new".into()), ("fresh".into(), "f".into()), ("STOKEN".into(), String::new())],
        );
        assert_eq!("BDUSS=new; STOKEN=s; keep=1; fresh=f", merged);
        assert_eq!("a=1", merge_cookie_header("a=1", &[]));
    }

    #[test]
    fn window_label_is_sanitized() {
        assert_eq!("baidu-verify-acc_1-2", verify_window_label("acc/1-2"));
    }
}
