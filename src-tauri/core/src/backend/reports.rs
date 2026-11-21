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

/// 高级报表导出文件信息；尚未生成时两个字段都为空。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AdvancedVisitLogs {
    pub export_date: Option<String>,
    pub download_url: Option<String>,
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

/// 高级报表导出文件信息。未开通 `ADVANCED_REPORTING` 时后端返回权限错误，原样透传。
pub async fn fetch_advanced_visit_logs(
    auth: impl Into<BackendAuth<'_>>,
) -> Result<AdvancedVisitLogs, BackendClientError> {
    let auth = auth.into();
    let data = get_json(auth, "/api/v1/reports/advanced/visit-logs", "reports").await?;
    serde_json::from_value(data)
        .map_err(|e| backend_error("reports", -6, format!("解析高级报表信息失败：{e}")))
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
    fn advanced_logs_allows_not_generated_yet() {
        let none: AdvancedVisitLogs = serde_json::from_value(
            serde_json::json!({ "export_date": null, "download_url": null }),
        )
        .unwrap();
        assert_eq!(AdvancedVisitLogs::default(), none);
        let some: AdvancedVisitLogs = serde_json::from_value(
            serde_json::json!({ "export_date": "2026-11-20", "download_url": "https://x/y.csv" }),
        )
        .unwrap();
        assert_eq!(Some("2026-11-20".to_string()), some.export_date);
    }
}
