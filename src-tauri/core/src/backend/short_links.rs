//! 短链与渠道管理：对应控制台「推广资产管理」里的短链列表、渠道配置，以及短链的
//! 配置（提取码 / PC 二维码）、调整映射、归档、恢复、删除。
//!
//! 后台这几组接口 API Key 与账户令牌都能调。没有批量接口：列表只有游标分页（每页至多 100 条，
//! 没有总数），所以批量操作由调用方逐条进行。

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use url::form_urlencoded::Serializer as QuerySerializer;

use crate::backend::client::{get_backend_json, post_backend_json, run_backend_json_request, BackendAuth};
use crate::error::{backend_error, fail_with, BackendClientError};
use crate::types::ShortLinkCreatePayload;

/// 列表每页条数的上限（后台最多给 100）。
pub const PAGE_LIMIT: usize = 100;
/// 一次查询指标最多带的短链数（后台代码限 100，文档写的 200 以代码为准）。
pub const METRICS_BATCH: usize = 100;

/// 后台返回的一条短链。后台用 snake_case，给前端用 camelCase。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
pub struct ShortLinkItem {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub short_domain: String,
    #[serde(default)]
    pub short_code: String,
    #[serde(default)]
    pub short_url: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: Option<String>,
    #[serde(default)]
    pub account_id: String,
    #[serde(default)]
    pub account_name: Option<String>,
    #[serde(default)]
    pub original_link_id: String,
    #[serde(default)]
    pub original_link_name: Option<String>,
    /// `ACTIVE` / `ARCHIVED`。
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub banned: bool,
    /// `ON` / `OFF` / `INHERIT`。
    #[serde(default)]
    pub pc_qr_mode: String,
    #[serde(default)]
    pub extraction_mode: String,
    #[serde(default)]
    pub extraction_code: Option<String>,
    #[serde(default)]
    pub extraction_hint: Option<String>,
    #[serde(default)]
    pub remark: Option<String>,
    #[serde(default)]
    pub expire_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

/// 一页短链。`next_cursor` 为空表示没有更多。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
pub struct ShortLinkPage {
    #[serde(default)]
    pub items: Vec<ShortLinkItem>,
    #[serde(default)]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub has_more: bool,
}

/// 短链列表的查询条件。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortLinkQuery {
    #[serde(default)]
    pub cursor: Option<String>,
    /// 每页条数，缺省或超限按 [`PAGE_LIMIT`]。
    #[serde(default)]
    pub limit: Option<usize>,
    /// 按名称 / 短码搜索。
    #[serde(default)]
    pub keyword: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
}

/// `null` 与「没有这个字段」要分开：`Some(None)` 表示清除。
fn nullable<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

/// 修改短链：只发送填写了的字段；空字符串表示清空；`expire_at` 给 `null` 表示清除有效期。
/// `original_link_id` 就是「调整映射」（允许换到别的推广账号下的原始链接）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(serialize = "snake_case", deserialize = "camelCase"))]
pub struct ShortLinkPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remark: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_link_id: Option<String>,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "Option::is_none")]
    pub expire_at: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pc_qr_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extraction_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extraction_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extraction_hint: Option<String>,
}

/// 创建短链的返回。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
pub struct CreatedShortLink {
    pub id: String,
    #[serde(default)]
    pub short_domain: String,
    #[serde(default)]
    pub short_code: String,
    pub short_url: String,
}

/// 一条短链的访问指标。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
pub struct LinkMetrics {
    pub link_id: String,
    #[serde(default)]
    pub short_pv_today: i64,
    #[serde(default)]
    pub short_pv: i64,
    #[serde(default)]
    pub short_uv: i64,
    #[serde(default)]
    pub target_pv: i64,
    #[serde(default)]
    pub target_uv: i64,
}

/// 渠道。渠道上的提取码 / PC 二维码设置是它下面短链「继承」时的默认值。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
pub struct ChannelItem {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub remark: Option<String>,
    #[serde(default)]
    pub pc_qr_mode: String,
    #[serde(default)]
    pub extraction_mode: String,
    #[serde(default)]
    pub extraction_code: Option<String>,
    #[serde(default)]
    pub extraction_hint: Option<String>,
    #[serde(default)]
    pub total_link_count: i64,
    #[serde(default)]
    pub created_at: String,
}

/// 新建 / 修改渠道：只发送填写了的字段（修改时至少一项）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(serialize = "snake_case", deserialize = "camelCase"))]
pub struct ChannelDraft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remark: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pc_qr_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extraction_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extraction_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extraction_hint: Option<String>,
}

/// 用户级默认值：渠道也是「继承」时用它，提取码继承链是 短链 → 渠道 → 用户默认。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
pub struct AssetSettings {
    #[serde(default)]
    pub default_extraction_code: Option<String>,
    #[serde(default)]
    pub default_extraction_hint: Option<String>,
    #[serde(default)]
    pub default_pc_qr_mode: Option<bool>,
}

/// 把后台返回的 JSON 解析成需要的结构。
fn parse<T: for<'de> Deserialize<'de>>(value: Value, stage: &str) -> Result<T, BackendClientError> {
    serde_json::from_value(value).map_err(fail_with(stage, -2, "解析后台响应失败："))
}

/// 路径里的 ID 只能是一段普通字符，防止拼出别的接口地址。
fn path_id<'a>(id: &'a str, stage: &str) -> Result<&'a str, BackendClientError> {
    let id = id.trim();
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(backend_error(stage, -3, "ID 无效"));
    }
    Ok(id)
}

/// 取某个渠道下的一页短链（`GET /assets/channels/{id}/links`）。控制台也是一次只看一个渠道。
pub async fn list_short_links(
    auth: impl Into<BackendAuth<'_>>,
    channel_id: &str,
    query: &ShortLinkQuery,
) -> Result<ShortLinkPage, BackendClientError> {
    let channel_id = path_id(channel_id, "short_links")?;
    // 查询串在这个块里拼完：序列化器不是 Send，不能跨 await 持有。
    let path = {
        let mut params = QuerySerializer::new(String::new());
        params.append_pair("limit", &query.limit.unwrap_or(PAGE_LIMIT).clamp(1, PAGE_LIMIT).to_string());
        params.append_pair("sort_by", "created_at").append_pair("sort_order", "desc");
        for (key, value) in [("cursor", &query.cursor), ("keyword", &query.keyword), ("account_id", &query.account_id)] {
            if let Some(value) = value.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
                params.append_pair(key, value);
            }
        }
        format!("/api/v1/assets/channels/{channel_id}/links?{}", params.finish())
    };
    parse(get_backend_json(auth, &path, "short_links").await?, "short_links")
}

/// 短链详情（`GET /assets/links/{id}`），返回里没有渠道名 / 账号名 / 原始链接名。
pub async fn get_short_link(auth: impl Into<BackendAuth<'_>>, link_id: &str) -> Result<ShortLinkItem, BackendClientError> {
    let link_id = path_id(link_id, "short_link")?;
    let data = get_backend_json(auth, &format!("/api/v1/assets/links/{link_id}"), "short_link").await?;
    parse(data.get("link").cloned().unwrap_or(Value::Null), "short_link")
}

/// 创建一条短链，字段齐全（提取码、PC 二维码、有效期等）。
pub async fn create_short_link_with(
    auth: impl Into<BackendAuth<'_>>,
    payload: &ShortLinkCreatePayload,
) -> Result<CreatedShortLink, BackendClientError> {
    parse(post_backend_json(auth, "/api/v1/assets/links", payload, "short_link").await?, "short_link")
}

/// 修改短链（`PATCH /assets/links/{id}`）。
pub async fn update_short_link(
    auth: impl Into<BackendAuth<'_>>,
    link_id: &str,
    patch: &ShortLinkPatch,
) -> Result<(), BackendClientError> {
    let link_id = path_id(link_id, "short_link")?;
    run_backend_json_request(auth, "PATCH", &format!("/api/v1/assets/links/{link_id}"), Some(patch), "short_link")
        .await
        .map(|_| ())
}

/// 删除短链：立即失效，不可恢复。
pub async fn delete_short_link(auth: impl Into<BackendAuth<'_>>, link_id: &str) -> Result<(), BackendClientError> {
    let link_id = path_id(link_id, "short_link")?;
    run_backend_json_request(auth, "DELETE", &format!("/api/v1/assets/links/{link_id}"), None::<&Value>, "short_link")
        .await
        .map(|_| ())
}

/// 归档（`archive`）或恢复（`restore`）短链；恢复会重新检查额度。
pub async fn set_short_link_archived(
    auth: impl Into<BackendAuth<'_>>,
    link_id: &str,
    archived: bool,
) -> Result<(), BackendClientError> {
    let link_id = path_id(link_id, "short_link")?;
    let action = if archived { "archive" } else { "restore" };
    run_backend_json_request(auth, "POST", &format!("/api/v1/assets/links/{link_id}/{action}"), None::<&Value>, "short_link")
        .await
        .map(|_| ())
}

/// 批量查询短链指标，按 [`METRICS_BATCH`] 分批。不属于自己的 ID 会被后台忽略。
pub async fn short_link_metrics(
    auth: impl Into<BackendAuth<'_>>,
    link_ids: &[String],
) -> Result<Vec<LinkMetrics>, BackendClientError> {
    let auth = auth.into();
    let mut all = Vec::with_capacity(link_ids.len());
    for chunk in link_ids.chunks(METRICS_BATCH) {
        let data = post_backend_json(auth, "/api/v1/assets/links/metrics", &serde_json::json!({ "link_ids": chunk }), "metrics").await?;
        all.extend(parse::<Vec<LinkMetrics>>(data.get("items").cloned().unwrap_or(Value::Array(Vec::new())), "metrics")?);
    }
    Ok(all)
}

/// 取全部渠道：后台每页至多 100 条（文档写 200，实际会被截成 100），一页页翻到底。
pub async fn list_channels(auth: impl Into<BackendAuth<'_>>) -> Result<Vec<ChannelItem>, BackendClientError> {
    let auth = auth.into();
    let mut channels: Vec<ChannelItem> = Vec::new();
    let mut page = 1usize;
    loop {
        let data = get_backend_json(auth, &format!("/api/v1/assets/channels?page={page}&page_size={PAGE_LIMIT}"), "channels").await?;
        let items: Vec<ChannelItem> = parse(data.get("items").cloned().unwrap_or(Value::Array(Vec::new())), "channels")?;
        let total = data.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
        let got = items.len();
        channels.extend(items);
        if got < PAGE_LIMIT || (total > 0 && channels.len() >= total) {
            return Ok(channels);
        }
        page += 1;
    }
}

/// 新建渠道。
pub async fn create_channel(auth: impl Into<BackendAuth<'_>>, draft: &ChannelDraft) -> Result<ChannelItem, BackendClientError> {
    if draft.name.as_deref().map(str::trim).unwrap_or_default().is_empty() {
        return Err(backend_error("channel", -3, "渠道名称不能为空"));
    }
    parse(post_backend_json(auth, "/api/v1/assets/channels", draft, "channel").await?, "channel")
}

/// 修改渠道。
pub async fn update_channel(
    auth: impl Into<BackendAuth<'_>>,
    channel_id: &str,
    draft: &ChannelDraft,
) -> Result<ChannelItem, BackendClientError> {
    let channel_id = path_id(channel_id, "channel")?;
    parse(
        run_backend_json_request(auth, "PATCH", &format!("/api/v1/assets/channels/{channel_id}"), Some(draft), "channel").await?,
        "channel",
    )
}

/// 删除渠道；渠道下还有短链时后台拒绝（409），错误原样返回。
pub async fn delete_channel(auth: impl Into<BackendAuth<'_>>, channel_id: &str) -> Result<(), BackendClientError> {
    let channel_id = path_id(channel_id, "channel")?;
    run_backend_json_request(auth, "DELETE", &format!("/api/v1/assets/channels/{channel_id}"), None::<&Value>, "channel")
        .await
        .map(|_| ())
}

/// 用户级默认设置（提取码继承链的最后一环）。
pub async fn get_asset_settings(auth: impl Into<BackendAuth<'_>>) -> Result<AssetSettings, BackendClientError> {
    parse(get_backend_json(auth, "/api/v1/assets/settings", "settings").await?, "settings")
}

/// 把文字渲染成 SVG 二维码（短链地址的 PC 二维码在本机生成，后台没有二维码图片接口）。
pub fn qr_svg(text: &str) -> Result<String, BackendClientError> {
    use qrcode::render::svg;
    let code = qrcode::QrCode::new(text.as_bytes()).map_err(fail_with("qrcode", -5, "生成二维码失败："))?;
    Ok(code
        .render::<svg::Color<'_>>()
        .min_dimensions(260, 260)
        .dark_color(svg::Color("#111827"))
        .light_color(svg::Color("#ffffff"))
        .build())
}

#[cfg(test)]
mod tests;
