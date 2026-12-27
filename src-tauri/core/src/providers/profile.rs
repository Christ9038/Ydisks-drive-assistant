//! 账号概况：总容量、已用容量与会员类型。只读，不改动网盘；Lite 界面不展示，供下游版本使用。
//!
//! 接口：
//! - 夸克 `GET drive-pc.quark.cn/1/clouddrive/member`：`total_capacity`、`use_capacity`、`member_type`。
//! - 百度 `GET pan.baidu.com/api/quota`：`total`、`used`；`xpan/nas?method=uinfo` 的 `vip_type`。
//! - 迅雷 `GET {api_base}/about`：`quota.limit`、`quota.usage`（字符串）；`xluser-ssl.xunlei.com/v1/user/me` 的
//!   `vip_info[0]`：`is_vip`、`vas_type`（5 超级会员，3 白金会员）、`level`。超级会员用真实账号确认过，白金会员按同一账号的历史记录推断。
//!
//! 会员类型认不出来时为空串，由界面决定不显示，不做猜测。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::XUNLEI_API_BASE;
use crate::error::{backend_error, BackendClientError};
use crate::http::client::{as_string, json_scalar_to_string, run_http_json_request, url_with_params};
use crate::providers::baidu::{baidu_headers, baidu_response_error_message};
use crate::providers::quark::{quark_get, quark_params};
use crate::providers::xunlei::{normalize_xunlei_credential, xunlei_json_get};
use crate::types::Provider;

/// 账号概况。容量单位为字节。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountProfile {
    /// 总容量。
    pub total: u64,
    /// 已用容量。
    pub used: u64,
    /// 会员类型：`normal` / `vip` / `svip` / `svip_plus` / `88vip`；认不出来为空串。
    /// 平台有会员等级时跟在后面，例如 `svip:9`（目前只有迅雷）。
    pub member: String,
}

/// 读取账号的容量与会员类型。容量读不到算失败；会员类型读不到只是留空。
pub async fn provider_account_profile(
    provider: Provider,
    credential: &str,
) -> Result<AccountProfile, BackendClientError> {
    match provider {
        Provider::Quark => quark_profile(credential).await,
        Provider::Baidu => baidu_profile(credential).await,
        Provider::Xunlei => xunlei_profile(credential).await,
        Provider::Unknown => Err(backend_error("provider", -3, "不支持的网盘平台")),
    }
}

/// 数字或数字字符串都按字节数读取；缺失、负数或无法解析返回 `None`。
fn bytes_of(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    value.as_u64().or_else(|| value.as_str()?.trim().parse().ok())
}

/// 组装结果；总容量缺失或为 0 说明响应不对，不能当成“容量为 0”显示。
fn build(
    stage: &str,
    total: Option<u64>,
    used: Option<u64>,
    member: &str,
) -> Result<AccountProfile, BackendClientError> {
    match (total, used) {
        (Some(total), Some(used)) if total > 0 => Ok(AccountProfile { total, used, member: member.to_string() }),
        _ => Err(backend_error(stage, 1002, "网盘没有返回容量信息")),
    }
}

async fn quark_profile(cookie: &str) -> Result<AccountProfile, BackendClientError> {
    let mut params = quark_params();
    params.extend([
        ("fetch_subscribe", "true".to_string()),
        ("_ch", "home".to_string()),
        ("fetch_identity", "true".to_string()),
    ]);
    let url = url_with_params("https://drive-pc.quark.cn/1/clouddrive/member", &params);
    let data = quark_get(cookie, &url, "quark_member").await?;
    let member = match as_string(data.get("member_type")).as_str() {
        "NORMAL" => "normal",
        "EXP_SVIP" => "88vip",
        "SUPER_VIP" => "svip",
        "Z_VIP" => "svip_plus",
        _ => "",
    };
    build("quark_member", bytes_of(data.get("total_capacity")), bytes_of(data.get("use_capacity")), member)
}

async fn baidu_profile(cookie: &str) -> Result<AccountProfile, BackendClientError> {
    if cookie.trim().is_empty() {
        return Err(backend_error("baidu_auth", 1001, "百度账号缺少 Cookie，请先重新登录"));
    }
    let headers = baidu_headers(cookie, "https://pan.baidu.com/");
    let get = |url: &'static str, stage: &'static str| {
        let headers = headers.clone();
        async move { run_http_json_request::<Value>("GET", url, &headers, None, stage, 20).await }
    };
    let quota = get(
        "https://pan.baidu.com/api/quota?channel=chunlei&web=1&app_id=250528&bdstoken=&clienttype=0",
        "baidu_quota",
    )
    .await?;
    // 只有 -6 表示没登录；限流、服务器出错等要如实说明，不能让用户白白重新登录。
    match quota.get("errno").and_then(Value::as_i64) {
        Some(0) => {}
        Some(-6) => return Err(backend_error("baidu_auth", 1002, "百度登录态无效或已过期")),
        errno => return Err(backend_error("baidu_quota", errno.unwrap_or(-4) as i32, baidu_response_error_message(&quota, "读取百度网盘容量失败"))),
    }
    let info = get(
        "https://pan.baidu.com/rest/2.0/xpan/nas?method=uinfo&channel=chunlei&web=1&app_id=250528",
        "baidu_account",
    )
    .await
    .unwrap_or(Value::Null);
    let member = match info.get("vip_type").and_then(Value::as_i64) {
        Some(0) => "normal",
        Some(1) => "vip",
        Some(2) => "svip",
        _ => "",
    };
    build("baidu_quota", bytes_of(quota.get("total")), bytes_of(quota.get("used")), member)
}

/// 迅雷的会员类型与等级；认不出来为空串。
fn xunlei_member(me: &Value) -> String {
    let field = |name: &str| json_scalar_to_string(me.pointer("/vip_info/0").and_then(|info| info.get(name)));
    let kind = match (field("is_vip").as_str(), field("vas_type").as_str()) {
        ("0", _) => return "normal".to_string(),
        ("1", "5") => "svip",
        ("1", "3") => "vip",
        _ => return String::new(),
    };
    match field("level").parse::<u32>() {
        Ok(level) if level > 0 => format!("{kind}:{level}"),
        _ => kind.to_string(),
    }
}

async fn xunlei_profile(credential: &str) -> Result<AccountProfile, BackendClientError> {
    let mut credential = normalize_xunlei_credential(credential)?;
    let base = if credential.api_base.trim().is_empty() { XUNLEI_API_BASE.to_string() } else { credential.api_base.clone() };
    let about = xunlei_json_get(&mut credential, &format!("{base}/about"), "xunlei_quota", 20).await?;
    let me = xunlei_json_get(&mut credential, "https://xluser-ssl.xunlei.com/v1/user/me", "xunlei_account", 20).await.unwrap_or_default();
    let quota = about.get("quota");
    build(
        "xunlei_quota",
        bytes_of(quota.and_then(|q| q.get("limit"))),
        bytes_of(quota.and_then(|q| q.get("usage"))),
        &xunlei_member(&me),
    )
}

#[cfg(all(test, feature = "live-tests"))]
mod live {
    use super::*;

    /// 只读实测：打印响应的字段结构（字符串只给长度，避免泄露身份信息）。
    fn shape(value: &Value, path: &str) {
        match value {
            Value::Object(map) => map.iter().for_each(|(k, v)| shape(v, &format!("{path}.{k}"))),
            Value::Array(items) => {
                println!("{path}[{}]", items.len());
                items.iter().take(4).enumerate().for_each(|(i, v)| shape(v, &format!("{path}[{i}]")));
            }
            Value::String(s) if path.to_lowercase().contains("vip") || path.contains("quota") => println!("{path} = {s:?}"),
            Value::String(s) => println!("{path}: 字符串({})", s.chars().count()),
            Value::Number(n) if path.contains("vip") || path.contains("quota") => println!("{path} = {n}"),
            Value::Number(_) => println!("{path}: 数字"),
            other => println!("{path} = {other}"),
        }
    }

    #[tokio::test]
    #[ignore = "需要真实账号；只读"]
    async fn live_profile() {
        let credential = std::env::var("YDISKS_LIVE_CREDENTIAL").expect("缺少 YDISKS_LIVE_CREDENTIAL");
        let provider = match std::env::var("YDISKS_LIVE_PROVIDER").unwrap_or_default().as_str() {
            "quark" => Provider::Quark,
            "baidu" => Provider::Baidu,
            _ => Provider::Xunlei,
        };
        println!("LIVE {provider:?} {:?}", provider_account_profile(provider, &credential).await);
        if provider == Provider::Xunlei {
            let mut c = normalize_xunlei_credential(&credential).unwrap();
            let about = xunlei_json_get(&mut c, &format!("{XUNLEI_API_BASE}/about"), "x", 20).await;
            if let Ok(v) = about { shape(&v, "about") }
            let me = xunlei_json_get(&mut c, "https://xluser-ssl.xunlei.com/v1/user/me", "x", 20).await;
            match me { Ok(v) => shape(&v, "me"), Err(e) => println!("me {} {}", e.code, e.message) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::{MockResponse, MockServer};
    use pretty_assertions::assert_eq;
    use serde_json::json;

    const MEMBER: &str = "https://drive-pc.quark.cn/1/clouddrive/member";
    const QUOTA: &str = "https://pan.baidu.com/api/quota";
    const UINFO: &str = "https://pan.baidu.com/rest/2.0/xpan/nas";
    const ABOUT: &str = "https://api-pan.xunlei.com/drive/v1/about";
    const ME: &str = "https://xluser-ssl.xunlei.com/v1/user/me";

    fn profile(total: u64, used: u64, member: &str) -> AccountProfile {
        AccountProfile { total, used, member: member.into() }
    }

    #[tokio::test]
    async fn quark_reports_capacity_and_each_member_type() {
        for (raw, member) in [("NORMAL", "normal"), ("EXP_SVIP", "88vip"), ("SUPER_VIP", "svip"), ("Z_VIP", "svip_plus"), ("NEW_KIND", "")] {
            let server = MockServer::start().await;
            server.on("GET", MEMBER, json!({ "status": 200, "code": 0, "data": { "member_type": raw, "total_capacity": 100, "use_capacity": 40 } }));
            assert_eq!(profile(100, 40, member), server.run(provider_account_profile(Provider::Quark, "__pus=1")).await.unwrap());
        }
        let server = MockServer::start().await;
        server.on("GET", MEMBER, json!({ "status": 200, "code": 0, "data": { "member_type": "NORMAL" } }));
        assert_eq!("网盘没有返回容量信息", server.run(provider_account_profile(Provider::Quark, "__pus=1")).await.unwrap_err().message);
    }

    #[tokio::test]
    async fn baidu_member_is_optional_but_quota_is_not() {
        for (info, member) in [(json!({ "vip_type": 0 }), "normal"), (json!({ "vip_type": 1 }), "vip"), (json!({ "vip_type": 2 }), "svip"), (json!({}), "")] {
            let server = MockServer::start().await;
            server.on("GET", QUOTA, json!({ "errno": 0, "total": 10, "used": 3 })).on("GET", UINFO, info);
            assert_eq!(profile(10, 3, member), server.run(provider_account_profile(Provider::Baidu, "BDUSS=1")).await.unwrap());
        }
        let server = MockServer::start().await;
        server.on("GET", QUOTA, json!({ "errno": 0, "total": 10, "used": 3 })).on_responses("GET", UINFO, vec![MockResponse::text(500, "x")]);
        assert_eq!("", server.run(provider_account_profile(Provider::Baidu, "BDUSS=1")).await.unwrap().member);
        let server = MockServer::start().await;
        server.on("GET", QUOTA, json!({ "errno": -6 }));
        assert_eq!("baidu_auth", server.run(provider_account_profile(Provider::Baidu, "BDUSS=1")).await.unwrap_err().stage);
        for (body, code) in [(json!({ "errno": 31034 }), 31034), (json!({ "message": "busy" }), -4)] {
            let server = MockServer::start().await;
            server.on("GET", QUOTA, body);
            let error = server.run(provider_account_profile(Provider::Baidu, "BDUSS=1")).await.unwrap_err();
            assert_eq!(("baidu_quota", code), (error.stage.as_str(), error.code));
        }
        assert_eq!(1001, provider_account_profile(Provider::Baidu, " ").await.unwrap_err().code);
    }

    #[tokio::test]
    async fn xunlei_member_and_level_come_from_the_user_info() {
        let info = |vip: Value, kind: Value, level: Value| json!({ "vip_info": [{ "is_vip": vip, "vas_type": kind, "level": level }] });
        for (me, member) in [
            (info(json!("1"), json!("5"), json!("9")), "svip:9"),
            (info(json!(1), json!(3), json!(2)), "vip:2"),
            (info(json!("1"), json!("5"), json!("0")), "svip"),
            (info(json!("0"), json!("0"), json!("3")), "normal"),
            (info(json!("1"), json!("8"), json!("3")), ""),
            (json!({}), ""),
        ] {
            let server = MockServer::start().await;
            server.on("GET", ABOUT, json!({ "quota": { "limit": "10", "usage": "3" } })).on("GET", ME, me);
            assert_eq!(profile(10, 3, member), server.run(provider_account_profile(Provider::Xunlei, "bare-token")).await.unwrap());
        }
    }

    #[tokio::test]
    async fn xunlei_reads_string_numbers() {
        let server = MockServer::start().await;
        server.on("GET", ABOUT, json!({ "quota": { "limit": "2199023255552", "usage": "1024" } }));
        assert_eq!(profile(2_199_023_255_552, 1024, ""), server.run(provider_account_profile(Provider::Xunlei, "bare-token")).await.unwrap());
        let server = MockServer::start().await;
        server.on("GET", ABOUT, json!({ "quota": { "limit": "abc" } }));
        assert_eq!("xunlei_quota", server.run(provider_account_profile(Provider::Xunlei, "bare-token")).await.unwrap_err().stage);
        assert!(provider_account_profile(Provider::Unknown, "x").await.is_err());
    }
}
