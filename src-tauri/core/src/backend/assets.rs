//! 后台资产拉取：配额、推广账号、渠道、域名。

use serde_json::{json, Value};

use crate::backend::client::{
    get_backend_json, get_backend_json_with_timeout, post_backend_json, BackendAuth,
};
use crate::backend::short_links::{list_channels, ChannelItem};
use crate::error::{backend_error, BackendClientError};
use crate::http::client::{as_string, as_u32};
use crate::types::{
    BackendAccountOption, BackendAccountType, BackendAssetsSnapshot, BackendChannelOption, BackendDomainOption,
    BackendQuotaSummary,
};

/// 从后台响应 JSON 解析短链配额摘要（剩余数 = 上限 - 已用，下溢截断为 0）。
///
/// 上限为基础 `max_links` 加购买名额 `purchased_links`；旧版后台没有后者，按 0 处理。
fn parse_quota(data: &Value) -> BackendQuotaSummary {
    let max_links =
        as_u32(data.get("max_links")).saturating_add(as_u32(data.get("purchased_links")));
    let used_links = as_u32(data.get("used_links"));
    BackendQuotaSummary {
        max_links,
        used_links,
        remaining_links: max_links.saturating_sub(used_links),
        shortlink_access_status: as_string(data.get("shortlink_access_status")),
    }
}

/// 解析推广账号列表：跳过 `id`/`name` 为空的项，空 `account_type_name` 归一为 `None`。
fn parse_accounts(data: &Value) -> Vec<BackendAccountOption> {
    data.get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let id = as_string(item.get("id"));
            let name = as_string(item.get("name"));
            let account_type_name = as_string(item.get("account_type_name"));
            let account_type_name = if account_type_name.is_empty() {
                None
            } else {
                Some(account_type_name)
            };
            (!id.is_empty() && !name.is_empty()).then_some(BackendAccountOption {
                id,
                name,
                account_type_name,
            })
        })
        .collect()
}

/// 渠道列表转成下拉选项：跳过 `id`/`name` 为空的项。
fn channel_options(items: Vec<ChannelItem>) -> Vec<BackendChannelOption> {
    items
        .into_iter()
        .filter(|item| !item.id.is_empty() && !item.name.is_empty())
        .map(|item| BackendChannelOption { id: item.id, name: item.name })
        .collect()
}

/// 解析可用域名列表：跳过 `domain_name` 为空的项。
fn parse_domains(data: &Value) -> Vec<BackendDomainOption> {
    data.get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let domain_name = as_string(item.get("domain_name"));
            let status = as_string(item.get("status"));
            (!domain_name.is_empty()).then_some(BackendDomainOption {
                domain_name,
                status,
            })
        })
        .collect()
}

/// 一次性拉取后台资产快照：配额、推广账号、渠道、可用域名，合并为 [`BackendAssetsSnapshot`] 返回。
pub async fn fetch_backend_assets(
    auth: impl Into<BackendAuth<'_>>,
) -> Result<BackendAssetsSnapshot, BackendClientError> {
    let auth = auth.into();
    let quota = parse_quota(&get_backend_json(auth, "/api/v1/assets/quotas", "quota").await?);
    let accounts = parse_accounts(
        &get_backend_json(
            auth,
            "/api/v1/assets/accounts?page=1&page_size=100",
            "accounts",
        )
        .await?,
    );
    // 后台每页最多给 100 个渠道，翻页取全。
    let channels = channel_options(list_channels(auth).await?);
    let domains = parse_domains(
        &get_backend_json(auth, "/api/v1/assets/domains/available", "domains").await?,
    );

    Ok(BackendAssetsSnapshot {
        quota,
        accounts,
        channels,
        domains,
    })
}

/// 单独拉取短链配额摘要（8s 超时），用于额度刷新等轻量轮询。
pub async fn fetch_backend_quota(
    auth: impl Into<BackendAuth<'_>>,
) -> Result<BackendQuotaSummary, BackendClientError> {
    let auth = auth.into();
    Ok(parse_quota(
        &get_backend_json_with_timeout(auth, "/api/v1/assets/quotas", "quota", 8).await?,
    ))
}

/// 读取后台配置的全部账号类型。
pub async fn list_account_types(
    auth: impl Into<BackendAuth<'_>>,
) -> Result<Vec<BackendAccountType>, BackendClientError> {
    let data = get_backend_json(auth, "/api/v1/assets/account-types", "account_types").await?;
    Ok(data
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|item| BackendAccountType {
            id: as_string(item.get("id")),
            name: as_string(item.get("name")),
        })
        .filter(|item| !item.id.is_empty() && !item.name.is_empty())
        .collect())
}

/// 新建推广账号，返回新账号。
pub async fn create_account(
    auth: impl Into<BackendAuth<'_>>,
    account_type_id: &str,
    name: &str,
) -> Result<BackendAccountOption, BackendClientError> {
    let (type_id, name) = (account_type_id.trim(), name.trim());
    if type_id.is_empty() || name.is_empty() {
        return Err(backend_error("account", -3, "账号类型和名称不能为空"));
    }
    let body = json!({ "account_type_id": type_id, "name": name });
    let data = post_backend_json(auth, "/api/v1/assets/accounts", &body, "account").await?;
    parse_accounts(&json!({ "items": [data] }))
        .pop()
        .ok_or_else(|| backend_error("account", -4, "后台未返回新建的账号"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::{MockResponse, MockServer};

    const BASE: &str = "https://console.mock/api/v1/assets";

    #[tokio::test]
    async fn account_types_are_listed_and_accounts_created() {
        let server = MockServer::start().await;
        server.on("GET", &format!("{BASE}/account-types"), json!({ "code": 0, "message": "ok", "data": { "items": [
            { "id": "t1", "name": "夸克网盘" }, { "id": "", "name": "无效" }
        ] } }));
        let types = server.run(list_account_types("key")).await.unwrap();
        assert_eq!(vec![BackendAccountType { id: "t1".into(), name: "夸克网盘".into() }], types);

        server.on("POST", &format!("{BASE}/accounts"), json!({ "code": 0, "message": "ok", "data": { "id": "a1", "name": "主号", "account_type_name": "夸克网盘" } }));
        let account = server.run(create_account("key", " t1 ", " 主号 ")).await.unwrap();
        assert_eq!(("a1", "主号", Some("夸克网盘")), (account.id.as_str(), account.name.as_str(), account.account_type_name.as_deref()));
        assert_eq!(json!({ "account_type_id": "t1", "name": "主号" }), server.only(&format!("{BASE}/accounts")).json());

        // 空名称不发请求。
        assert_eq!(-3, server.run(create_account("key", "t1", " ")).await.unwrap_err().code);
        assert_eq!(1, server.requests_to(&format!("{BASE}/accounts")).len());
    }

    #[tokio::test]
    async fn create_account_reports_backend_failures() {
        let server = MockServer::start().await;
        server.on("POST", &format!("{BASE}/accounts"), json!({ "code": 0, "message": "ok", "data": {} }));
        assert_eq!(-4, server.run(create_account("key", "t1", "主号")).await.unwrap_err().code);
        let broken = MockServer::start().await;
        broken.on_responses("POST", &format!("{BASE}/accounts"), vec![MockResponse::text(500, "oops")]);
        assert!(broken.run(create_account("key", "t1", "主号")).await.is_err());
    }

    #[test]
    fn parse_quota_should_count_purchased_links() {
        let quota = parse_quota(&serde_json::json!({
            "max_links": 100,
            "purchased_links": 50,
            "used_links": 120,
            "shortlink_access_status": "NORMAL"
        }));

        assert_eq!(150, quota.max_links);
        assert_eq!(30, quota.remaining_links);
    }

    #[test]
    fn parse_backend_assets_should_match_swagger_response_shape() {
        let quota = parse_quota(&serde_json::json!({
            "max_links": 120,
            "used_links": 92,
            "shortlink_access_status": "NORMAL"
        }));
        let accounts = parse_accounts(&serde_json::json!({
            "items": [
                { "id": "account-1", "name": "夸克推广账号", "account_type_name": "夸克网盘" },
                { "id": "", "name": "无效账号" }
            ]
        }));
        let channels = channel_options(
            serde_json::from_value(serde_json::json!([
                { "id": "channel-1", "name": "小红书" },
                { "id": "", "name": "无效渠道" }
            ]))
            .unwrap(),
        );
        let domains = parse_domains(&serde_json::json!({
            "items": [
                { "domain_name": "t.ydisks.cn", "status": "ACTIVE" }
            ]
        }));

        assert_eq!(28, quota.remaining_links);
        assert_eq!("NORMAL", quota.shortlink_access_status);
        assert_eq!(1, accounts.len());
        assert_eq!("夸克推广账号", accounts[0].name);
        assert_eq!(Some("夸克网盘".to_string()), accounts[0].account_type_name);
        assert_eq!(1, channels.len());
        assert_eq!("小红书", channels[0].name);
        assert_eq!(1, domains.len());
        assert_eq!("t.ydisks.cn", domains[0].domain_name);
    }
}
