//! Ydisks 统计报表 API 薄客户端（`/api/v1/reports/*`）。
//!
//! 只做取数与字段容错，不做统计计算——聚合与分析属于下游（Pro）。所有字段都带默认值，
//! 后端新增 / 缺省字段不会让解析失败。多日 UV 是「日 UV 之和」，不是严格去重值（见 PRD 3.6.8）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::backend::client::{run_backend_json_request, BackendAuth};
use crate::error::{backend_error, BackendClientError};
use crate::http::client::percent_encode;

/// 趋势维度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrendDimension {
    Global,
    Account,
    Channel,
    Link,
    OriginalLink,
    ShortDomain,
    DeviceType,
}

impl TrendDimension {
    fn as_str(self) -> &'static str {
        match self {
            Self::Global => "GLOBAL",
            Self::Account => "ACCOUNT",
            Self::Channel => "CHANNEL",
            Self::Link => "LINK",
            Self::OriginalLink => "ORIGINAL_LINK",
            Self::ShortDomain => "SHORT_DOMAIN",
            Self::DeviceType => "DEVICE_TYPE",
        }
    }
}

/// 趋势中的一天（字段与 swagger `ReportTrendPoint` 一致）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReportTrendPoint {
    pub date: String,
    pub short_pv: i64,
    pub short_uv: i64,
    pub short_uv_dedup: i64,
    pub mobile_short_pv: i64,
    pub mobile_short_uv: i64,
    pub target_pv: i64,
    pub target_uv: i64,
    pub target_uv_dedup: i64,
    pub mobile_target_pv: i64,
    pub mobile_target_uv: i64,
    pub pc_transfer_count: i64,
    pub pc_loss_count: i64,
}

/// 趋势响应。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReportTrend {
    pub dimension: String,
    pub id: Option<String>,
    pub points: Vec<ReportTrendPoint>,
}

/// 一条访问记录（字段与 swagger `VisitLogItem` 一致）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisitLogItem {
    pub id: String,
    pub visit_time: String,
    pub device_type: String,
    pub visitor_id: String,
    pub related_visitor_id: Option<String>,
    pub redirect_result: String,
    pub link_id: Option<String>,
    pub original_link_id: Option<String>,
    pub account_id: Option<String>,
    pub channel_id: Option<String>,
    pub has_pc_session: bool,
    pub pc_transfer: bool,
    pub extraction_enabled: bool,
    pub extraction_valid: Option<bool>,
    pub user_agent: Option<String>,
    pub referer: Option<String>,
}

/// 一页访问记录。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisitLogPage {
    pub items: Vec<VisitLogItem>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
}

fn validate_date(value: &str, field: &str) -> Result<(), BackendClientError> {
    let ok = value.len() == 10
        && value.char_indices().all(|(i, c)| match i {
            4 | 7 => c == '-',
            _ => c.is_ascii_digit(),
        });
    if ok {
        Ok(())
    } else {
        Err(backend_error(
            "reports",
            -3,
            format!("{field} 应为 YYYY-MM-DD：{value}"),
        ))
    }
}

async fn get_json(
    auth: impl Into<BackendAuth<'_>>,
    path: &str,
    stage: &str,
) -> Result<Value, BackendClientError> {
    let auth = auth.into();
    run_backend_json_request::<()>(auth, "GET", path, None, stage).await
}

/// 仪表盘路径；`date` 为空表示今日。
pub fn dashboard_path(date: Option<&str>) -> Result<String, BackendClientError> {
    match date {
        None => Ok("/api/v1/reports/dashboard".to_string()),
        Some(date) => {
            validate_date(date, "date")?;
            Ok(format!("/api/v1/reports/dashboard?date={date}"))
        }
    }
}

/// 趋势路径。`dimension` 非 Global 时必须给 `id`；跨度上限 366 天由后端校验。
pub fn trend_path(
    from_date: &str,
    to_date: &str,
    dimension: TrendDimension,
    id: Option<&str>,
) -> Result<String, BackendClientError> {
    validate_date(from_date, "from_date")?;
    validate_date(to_date, "to_date")?;
    let mut path = format!(
        "/api/v1/reports/trend?from_date={from_date}&to_date={to_date}&dimension={}",
        dimension.as_str()
    );
    match (dimension, id.filter(|v| !v.is_empty())) {
        (TrendDimension::Global, _) => {}
        (_, Some(id)) => {
            path.push_str("&id=");
            path.push_str(&percent_encode(id));
        }
        (_, None) => return Err(backend_error("reports", -3, "该维度必须提供 id")),
    }
    Ok(path)
}

/// 按链接统计路径（后端目前仅支持单日：`date` 同时作为起止）。
pub fn links_path(
    date: &str,
    account_id: Option<&str>,
    channel_id: Option<&str>,
    page: u32,
    page_size: u32,
) -> Result<String, BackendClientError> {
    validate_date(date, "date")?;
    let mut path = format!(
        "/api/v1/reports/links?from_date={date}&to_date={date}&page={}&page_size={}",
        page.max(1),
        page_size.clamp(1, 200)
    );
    if let Some(id) = account_id.filter(|v| !v.is_empty()) {
        path.push_str(&format!("&account_id={}", percent_encode(id)));
    }
    if let Some(id) = channel_id.filter(|v| !v.is_empty()) {
        path.push_str(&format!("&channel_id={}", percent_encode(id)));
    }
    Ok(path)
}

/// 仪表盘（字段多且随版本增减，原样返回 JSON 由调用方取用）。
pub async fn fetch_report_dashboard(
    auth: impl Into<BackendAuth<'_>>,
    date: Option<&str>,
) -> Result<Value, BackendClientError> {
    let auth = auth.into();
    get_json(auth, &dashboard_path(date)?, "reports").await
}

/// 指标趋势。
pub async fn fetch_report_trend(
    auth: impl Into<BackendAuth<'_>>,
    from_date: &str,
    to_date: &str,
    dimension: TrendDimension,
    id: Option<&str>,
) -> Result<ReportTrend, BackendClientError> {
    let auth = auth.into();
    let data = get_json(
        auth,
        &trend_path(from_date, to_date, dimension, id)?,
        "reports",
    )
    .await?;
    serde_json::from_value(data)
        .map_err(|e| backend_error("reports", -6, format!("解析趋势数据失败：{e}")))
}

/// 单日按链接统计一页（原样返回 `{ items, page, has_more, next_page }`）。
pub async fn fetch_report_links(
    auth: impl Into<BackendAuth<'_>>,
    date: &str,
    account_id: Option<&str>,
    channel_id: Option<&str>,
    page: u32,
    page_size: u32,
) -> Result<Value, BackendClientError> {
    let auth = auth.into();
    get_json(
        auth,
        &links_path(date, account_id, channel_id, page, page_size)?,
        "reports",
    )
    .await
}

/// 访问明细路径；时间为 RFC 3339，区间左闭右开，跨度不超过 24 小时。
pub fn visit_logs_path(
    start_time: &str,
    end_time: &str,
    cursor: Option<&str>,
    limit: u32,
) -> String {
    let mut path = format!(
        "/api/v1/reports/visit-logs?start_time={}&end_time={}&limit={}",
        percent_encode(start_time),
        percent_encode(end_time),
        limit.clamp(1, 2000)
    );
    if let Some(cursor) = cursor.filter(|v| !v.is_empty()) {
        path.push_str("&cursor=");
        path.push_str(&percent_encode(cursor));
    }
    path
}

/// 访问明细一页。账号没有有效的桌面端 Pro 订阅时后端返回权限错误，原样透传。
pub async fn fetch_visit_logs(
    auth: impl Into<BackendAuth<'_>>,
    start_time: &str,
    end_time: &str,
    cursor: Option<&str>,
    limit: u32,
) -> Result<VisitLogPage, BackendClientError> {
    let auth = auth.into();
    let path = visit_logs_path(start_time, end_time, cursor, limit);
    let data = get_json(auth, &path, "reports").await?;
    serde_json::from_value(data)
        .map_err(|e| backend_error("reports", -6, format!("解析访问明细失败：{e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn dashboard_path_validates_date() {
        assert_eq!("/api/v1/reports/dashboard", dashboard_path(None).unwrap());
        assert_eq!(
            "/api/v1/reports/dashboard?date=2026-11-21",
            dashboard_path(Some("2026-11-21")).unwrap()
        );
        assert!(dashboard_path(Some("2026/11/21")).is_err());
        assert!(dashboard_path(Some("2026-11-21&x=1")).is_err());
    }

    #[test]
    fn trend_path_requires_id_for_non_global_and_encodes_it() {
        assert_eq!(
            "/api/v1/reports/trend?from_date=2026-11-01&to_date=2026-11-07&dimension=GLOBAL",
            trend_path(
                "2026-11-01",
                "2026-11-07",
                TrendDimension::Global,
                Some("ignored")
            )
            .unwrap()
        );
        assert_eq!(
            "/api/v1/reports/trend?from_date=2026-11-01&to_date=2026-11-07&dimension=SHORT_DOMAIN&id=a%26b.com",
            trend_path("2026-11-01", "2026-11-07", TrendDimension::ShortDomain, Some("a&b.com")).unwrap()
        );
        assert!(trend_path("2026-11-01", "2026-11-07", TrendDimension::Link, None).is_err());
        assert!(trend_path("2026-11-01", "2026-11-07", TrendDimension::Link, Some("")).is_err());
        assert!(trend_path("bad", "2026-11-07", TrendDimension::Global, None).is_err());
    }

    #[test]
    fn links_path_clamps_paging_and_adds_filters() {
        assert_eq!(
            "/api/v1/reports/links?from_date=2026-11-21&to_date=2026-11-21&page=1&page_size=200&account_id=u-1",
            links_path("2026-11-21", Some("u-1"), None, 0, 999).unwrap()
        );
        assert!(links_path("2026-11-21", None, Some("c 1"), 2, 20)
            .unwrap()
            .ends_with("&channel_id=c%201"));
    }

    #[test]
    fn trend_response_tolerates_missing_and_extra_fields() {
        let trend: ReportTrend = serde_json::from_value(serde_json::json!({
            "dimension": "GLOBAL",
            "id": null,
            "points": [
                { "date": "2026-11-20", "short_pv": 10, "short_uv": 4, "pc_loss_count": 1, "future_field": 9 },
                { "date": "2026-11-21" }
            ]
        })).unwrap();
        assert_eq!(2, trend.points.len());
        assert_eq!(10, trend.points[0].short_pv);
        assert_eq!(1, trend.points[0].pc_loss_count);
        assert_eq!(0, trend.points[1].target_pv);
    }

    #[test]
    fn visit_logs_path_encodes_values_and_clamps_limit() {
        assert_eq!(
            "/api/v1/reports/visit-logs?start_time=2026-11-01T00%3A00%3A00Z&end_time=2026-11-02T00%3A00%3A00Z&limit=2000",
            visit_logs_path("2026-11-01T00:00:00Z", "2026-11-02T00:00:00Z", Some(""), 9999)
        );
        assert!(visit_logs_path("a", "b", Some("c+d"), 0).ends_with("&limit=1&cursor=c%2Bd"));
    }
}
