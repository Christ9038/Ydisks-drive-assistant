//! 后台 API HTTP 调用与 `{ code, message, data }` 信封解析。

use serde::Serialize;
use serde_json::Value;

use crate::config::QUOTA_LIMITED_CODE;
use crate::error::{backend_error, BackendClientError};
use crate::http::client::run_http_request;

/// 调用后台使用的凭证：Lite 用 API Key（`X-API-Key`），Pro 服务用 Ydisks 账户会话令牌（`Authorization: Bearer`）。
///
/// 后台对绝大多数接口两种凭证等价（权益按用户计算）。`From<&str>` 默认按 API Key 处理，
/// 所以既有调用点传 `&str` 无需修改。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendAuth<'a> {
    /// 控制台 API Key。
    ApiKey(&'a str),
    /// 账户会话 Access Token。
    Bearer(&'a str),
}

impl<'a> From<&'a str> for BackendAuth<'a> {
    fn from(value: &'a str) -> Self {
        BackendAuth::ApiKey(value)
    }
}

impl<'a> From<&'a String> for BackendAuth<'a> {
    fn from(value: &'a String) -> Self {
        BackendAuth::ApiKey(value.as_str())
    }
}

/// 持有所有权的后台凭证，由 [`crate::state::CredentialSource`] 或本地 API Key 设置产生。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedAuth {
    /// 控制台 API Key。
    ApiKey(String),
    /// 账户会话 Access Token。
    Bearer(String),
}

impl<'a> From<&'a OwnedAuth> for BackendAuth<'a> {
    fn from(value: &'a OwnedAuth) -> Self {
        match value {
            OwnedAuth::ApiKey(key) => BackendAuth::ApiKey(key),
            OwnedAuth::Bearer(token) => BackendAuth::Bearer(token),
        }
    }
}

impl BackendAuth<'_> {
    /// 凭证是否为空白（未配置）。
    pub fn is_blank(&self) -> bool {
        match self {
            BackendAuth::ApiKey(value) | BackendAuth::Bearer(value) => value.trim().is_empty(),
        }
    }

    /// 校验凭证非空白；空白时返回 `auth` 阶段错误（API Key 与账户登录各有对应提示）。
    pub fn require(&self) -> Result<(), BackendClientError> {
        self.header().map(|_| ())
    }

    /// 对应的 HTTP 请求头；空白凭证返回 `auth` 阶段错误。
    fn header(&self) -> Result<String, BackendClientError> {
        match self {
            BackendAuth::ApiKey(value) if !value.trim().is_empty() => {
                Ok(format!("X-API-Key: {}", value.trim()))
            }
            BackendAuth::Bearer(value) if !value.trim().is_empty() => {
                Ok(format!("Authorization: Bearer {}", value.trim()))
            }
            BackendAuth::ApiKey(_) => Err(backend_error("auth", 1001, "请先填写 API Key")),
            BackendAuth::Bearer(_) => Err(backend_error("auth", 1001, "请先登录 Ydisks 账户")),
        }
    }
}

/// 后台响应信封。
#[derive(Debug, serde::Deserialize)]
pub struct ApiEnvelope {
    code: i32,
    message: String,
    data: Value,
}

/// 控制台地址：运行时的 `YDISKS_CONSOLE_API_BASE` 优先，其次编译时的同名变量；都没有时为空字符串。
/// 代码里没有默认地址。
pub fn console_api_base() -> String {
    let base = first_address([
        std::env::var("YDISKS_CONSOLE_API_BASE").ok().as_deref(),
        option_env!("YDISKS_CONSOLE_API_BASE"),
    ]);
    // 测试里处在网盘模拟服务的作用域、又没配置地址时，用一个固定的假地址（同样会被改发到模拟服务）。
    // 正式构建里作用域恒为空，不受影响。
    if base.is_empty() && !crate::http::client::request_scope().is_empty() {
        return MOCK_CONSOLE_BASE.to_string();
    }
    base
}

/// 测试用的控制台地址（只在网盘模拟服务的作用域里、且没有配置地址时使用）。
pub const MOCK_CONSOLE_BASE: &str = "https://console.mock";

/// 取第一个非空白的地址，去掉首尾空白与结尾斜杠。
fn first_address(candidates: [Option<&str>; 2]) -> String {
    candidates
        .into_iter()
        .flatten()
        .map(|value| value.trim().trim_end_matches('/'))
        .find(|value| !value.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// 拼出接口完整地址；没有配置服务器地址时报错，不会向任何默认地址发请求。
pub fn console_endpoint(path: &str, stage: &str) -> Result<String, BackendClientError> {
    let base = console_api_base();
    if base.is_empty() {
        return Err(backend_error(
            stage,
            -3,
            "本版本未配置服务器地址（编译时设置 YDISKS_CONSOLE_API_BASE）",
        ));
    }
    Ok(format!("{base}{path}"))
}

/// 校验后台信封：`code == 0` 返回 `data`，否则按 `stage` 构造错误；
/// 配额不足码会替换为更友好的中文提示。
fn parse_api_success(envelope: ApiEnvelope, stage: &str) -> Result<Value, BackendClientError> {
    if envelope.code == 0 {
        return Ok(envelope.data);
    }

    let message = if envelope.code == QUOTA_LIMITED_CODE {
        "短链额度不足，请补充额度后重试".to_string()
    } else {
        envelope.message
    };
    Err(backend_error(stage, envelope.code, message))
}

/// 发起后台 JSON 请求（默认 45s 超时）。
///
/// 序列化请求体、附带凭证头（`X-API-Key` 或 `Authorization: Bearer`）并解析 `{ code, message, data }` 信封。
/// 凭证为空时立即返回 `auth` 阶段错误；`stage` 用于错误归类。
pub async fn run_backend_json_request<T: Serialize>(
    auth: impl Into<BackendAuth<'_>>,
    method: &str,
    path: &str,
    body: Option<&T>,
    stage: &str,
) -> Result<Value, BackendClientError> {
    run_backend_json_request_with_timeout(auth, method, path, body, stage, 45).await
}

/// 发起后台 JSON 请求，可指定 `max_time`（秒）超时；其余行为同 [`run_backend_json_request`]。
pub async fn run_backend_json_request_with_timeout<T: Serialize>(
    auth: impl Into<BackendAuth<'_>>,
    method: &str,
    path: &str,
    body: Option<&T>,
    stage: &str,
    max_time: u32,
) -> Result<Value, BackendClientError> {
    let auth_header = auth.into().header()?;

    let url = console_endpoint(path, stage)?;
    let body = body
        .map(|payload| {
            serde_json::to_vec(payload)
                .map_err(crate::error::fail_with(stage, -5, "序列化后台请求失败："))
        })
        .transpose()?;
    let response = run_http_request(
        method,
        &url,
        &[
            "Accept: application/json".to_string(),
            "Content-Type: application/json".to_string(),
            auth_header,
        ],
        body,
        stage,
        max_time,
        "后台",
    )
    .await?;
    let envelope = serde_json::from_value::<ApiEnvelope>(response)
        .map_err(crate::error::fail_with(stage, -2, "解析后台响应失败："))?;

    parse_api_success(envelope, stage)
}

/// 后台 GET 请求的便捷封装，使用默认 45s 超时。
pub async fn get_backend_json(
    auth: impl Into<BackendAuth<'_>>,
    path: &str,
    stage: &str,
) -> Result<Value, BackendClientError> {
    run_backend_json_request(auth, "GET", path, None::<&serde_json::Value>, stage).await
}

/// 后台 GET 请求的便捷封装，可指定 `max_time`（秒）超时。
pub async fn get_backend_json_with_timeout(
    auth: impl Into<BackendAuth<'_>>,
    path: &str,
    stage: &str,
    max_time: u32,
) -> Result<Value, BackendClientError> {
    run_backend_json_request_with_timeout(
        auth,
        "GET",
        path,
        None::<&serde_json::Value>,
        stage,
        max_time,
    )
    .await
}

/// 后台 POST 请求的便捷封装，使用默认 45s 超时；`body` 会被 JSON 序列化后发送。
pub async fn post_backend_json(
    auth: impl Into<BackendAuth<'_>>,
    path: &str,
    body: &impl Serialize,
    stage: &str,
) -> Result<Value, BackendClientError> {
    run_backend_json_request(auth, "POST", path, Some(body), stage).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn backend_auth_should_build_matching_header_per_credential_kind() {
        assert_eq!(
            "X-API-Key: sk-1",
            BackendAuth::ApiKey(" sk-1 ").header().unwrap()
        );
        assert_eq!(
            "Authorization: Bearer tok",
            BackendAuth::Bearer(" tok ").header().unwrap()
        );
        // 既有调用点传 &str / &String 仍按 API Key 处理。
        assert_eq!(BackendAuth::ApiKey("k"), BackendAuth::from("k"));
        assert_eq!(
            BackendAuth::ApiKey("k"),
            BackendAuth::from(&"k".to_string())
        );
    }

    #[test]
    fn backend_auth_should_reject_blank_credentials_with_kind_specific_message() {
        let key = BackendAuth::ApiKey("  ").require().unwrap_err();
        assert_eq!(("auth", 1001), (key.stage.as_str(), key.code));
        assert!(key.message.contains("API Key"));
        let bearer = BackendAuth::Bearer("").require().unwrap_err();
        assert!(bearer.message.contains("Ydisks 账户"));
        assert!(BackendAuth::Bearer("").is_blank());
        assert!(!BackendAuth::Bearer("t").is_blank());
    }

    #[tokio::test]
    async fn blank_bearer_should_fail_before_any_network_call() {
        let error = run_backend_json_request::<()>(BackendAuth::Bearer(""), "GET", "/x", None, "s")
            .await
            .unwrap_err();
        assert_eq!("auth", error.stage);
    }

    #[test]
    fn parse_api_success_should_return_data_on_zero_code() {
        let envelope = ApiEnvelope {
            code: 0,
            message: "ok".to_string(),
            data: json!({"id": "x"}),
        };
        assert_eq!(
            json!({"id": "x"}),
            parse_api_success(envelope, "assets").unwrap()
        );
    }

    #[test]
    fn parse_api_success_should_return_null_data_when_code_zero() {
        // code 0 with null data still succeeds (Ok(Null)); this covers the
        // "missing/null data" path the envelope contract allows at parse time.
        let envelope = ApiEnvelope {
            code: 0,
            message: "ok".to_string(),
            data: Value::Null,
        };
        assert_eq!(Value::Null, parse_api_success(envelope, "assets").unwrap());
    }

    #[test]
    fn parse_api_success_should_surface_message_on_nonzero_code() {
        let envelope = ApiEnvelope {
            code: 1,
            message: "fail".to_string(),
            data: Value::Null,
        };
        assert_eq!(
            backend_error("assets", 1, "fail"),
            parse_api_success(envelope, "assets").unwrap_err(),
        );
    }

    #[test]
    fn parse_api_success_should_use_quota_friendly_message_for_quota_code() {
        let envelope = ApiEnvelope {
            code: QUOTA_LIMITED_CODE,
            message: "原始后台消息".to_string(),
            data: Value::Null,
        };
        let error = parse_api_success(envelope, "short_link").unwrap_err();
        assert_eq!(QUOTA_LIMITED_CODE, error.code);
        assert_eq!("short_link", error.stage);
        assert_eq!(
            "短链额度不足，请补充额度后重试", error.message,
            "quota code is replaced with a friendlier message",
        );
    }

    #[test]
    fn api_envelope_should_require_data_field_when_deserializing() {
        // The envelope struct declares `data: Value` (required, not Option), so a
        // payload missing `data` fails to deserialize — matching the impl contract.
        let result = serde_json::from_value::<ApiEnvelope>(json!({"code": 0, "message": "ok"}));
        assert!(
            result.is_err(),
            "missing `data` field must fail deserialization"
        );
    }
}

#[cfg(test)]
mod address_tests {
    use super::first_address;

    #[test]
    fn runtime_address_wins_and_blank_values_are_ignored() {
        let built = Some("https://built.example.com/");
        assert_eq!(first_address([Some(" https://run.example.com// "), built]), "https://run.example.com");
        assert_eq!(first_address([Some("  "), built]), "https://built.example.com");
        assert_eq!(first_address([None, Some("")]), "");
    }
}
