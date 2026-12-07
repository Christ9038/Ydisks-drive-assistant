//! 统一错误类型与构造工具。
//!
//! `BackendClientError` 直接序列化回传前端，前端按 `{ message, stage, code, details }`
//! 展示并据此触发相应流程（如迅雷 review、登录过期等）。

use std::collections::HashMap;
use std::fmt;

/// 后台 / 网盘 API 错误，直接回传给前端展示。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendClientError {
    pub code: i32,
    pub message: String,
    pub stage: String,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub details: HashMap<String, String>,
}

impl fmt::Display for BackendClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] (code={}) {}", self.stage, self.code, self.message)
    }
}

impl std::error::Error for BackendClientError {}

/// 构造无详情的错误。
pub fn backend_error(stage: &str, code: i32, message: impl Into<String>) -> BackendClientError {
    BackendClientError {
        code,
        message: message.into(),
        stage: stage.to_string(),
        details: HashMap::new(),
    }
}

/// 生成「把底层错误转成 [`BackendClientError`]」的映射函数，用于 `.map_err(fail_with(..))`：
/// 消息为 `prefix` 后面接底层错误的文字（如 `fail_with("db", -7, "读取设置失败：")`）。
/// 所有调用点共用这一个转换，错误路径的行为集中在这里测试。
pub fn fail_with<'a, E: fmt::Display>(stage: &'a str, code: i32, prefix: &'a str) -> impl FnOnce(E) -> BackendClientError + 'a {
    move |error| backend_error(stage, code, format!("{prefix}{error}"))
}

/// 同 [`fail_with`]，但忽略底层错误的文字，只用固定消息（如锁被污染、通道关闭这类不需要细节的错误）。
pub fn fail_plain<'a, E>(stage: &'a str, code: i32, message: &'a str) -> impl FnOnce(E) -> BackendClientError + 'a {
    move |_| backend_error(stage, code, message)
}

/// 构造带详情的错误（如迅雷 review 面板所需的 creditKey / reviewUrl 等）。
pub fn backend_error_with_details(
    stage: &str,
    code: i32,
    message: impl Into<String>,
    details: HashMap<String, String>,
) -> BackendClientError {
    BackendClientError {
        code,
        message: message.into(),
        stage: stage.to_string(),
        details,
    }
}
