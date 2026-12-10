use pretty_assertions::assert_eq;
use serde_json::{json, Value};

use super::*;
use crate::backend::client::OwnedAuth;
use crate::config::QUOTA_LIMITED_CODE;
use crate::http::mock::{MockResponse, MockServer};

const BASE: &str = "https://console.mock/api/v1/assets";

fn ok(data: Value) -> Value {
    json!({ "code": 0, "message": "ok", "data": data })
}

fn auth() -> OwnedAuth {
    OwnedAuth::Bearer("tok".into())
}

fn link_json(id: &str) -> Value {
    json!({
        "id": id, "name": "资料", "short_domain": "t.example", "short_code": "ab12", "short_url": "https://t.example/r/ab12",
        "channel_id": "c1", "channel_name": "抖音", "account_id": "a1", "account_name": null,
        "original_link_id": "o1", "original_link_name": "原链", "status": "ACTIVE", "banned": false,
        "pc_qr_mode": "INHERIT", "extraction_mode": "ON", "extraction_code": "1234", "extraction_hint": "群里问",
        "remark": null, "expire_at": null, "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-02T00:00:00Z"
    })
}

#[tokio::test]
async fn short_links_are_listed_one_channel_at_a_time_with_cursor_paging() {
    let server = MockServer::start().await;
    server.on(
        "GET",
        &format!("{BASE}/channels/c1/links"),
        ok(json!({ "items": [link_json("l1")], "next_cursor": "cur2", "has_more": true })),
    );
    let query = ShortLinkQuery { cursor: Some(" cur1 ".into()), limit: Some(5000), keyword: Some("资料 1".into()), account_id: Some(" ".into()) };
    let page = server.run(list_short_links(&auth(), "c1", &query)).await.unwrap();
    assert_eq!((page.items.len(), page.next_cursor.as_deref(), page.has_more), (1, Some("cur2"), true));
    let item = &page.items[0];
    assert_eq!(("l1", "抖音", "1234", None), (item.id.as_str(), item.channel_name.as_deref().unwrap(), item.extraction_code.as_deref().unwrap(), item.remark.as_deref()));
    let sent = server.only(&format!("{BASE}/channels/c1/links"));
    assert_eq!(Some("100".to_string()), sent.param("limit"), "超限的每页条数按 100 发送");
    assert_eq!(None, sent.param("account_id"), "空白的账号条件不发送");
    assert_eq!((Some("created_at".to_string()), Some("desc".to_string())), (sent.param("sort_by"), sent.param("sort_order")));
    assert_eq!(Some("cur1".to_string()), sent.param("cursor"));
    assert_eq!(Some("资料 1".to_string()), sent.param("keyword"));
    assert_eq!(Some("Bearer tok"), sent.header("authorization"));
    // 序列化给前端用 camelCase
    let value = serde_json::to_value(item).unwrap();
    assert_eq!((json!("t.example"), json!("INHERIT")), (value["shortDomain"].clone(), value["pcQrMode"].clone()));
    // 渠道 ID 必须是合法 ID，不会拼出别的接口
    assert_eq!("ID 无效", server.run(list_short_links(&auth(), "../x", &ShortLinkQuery::default())).await.unwrap_err().message);
    assert_eq!("ID 无效", server.run(list_short_links(&auth(), " ", &ShortLinkQuery::default())).await.unwrap_err().message);
}

#[tokio::test]
async fn detail_update_archive_and_delete_use_the_documented_endpoints() {
    let server = MockServer::start().await;
    server.on("GET", &format!("{BASE}/links/l1"), ok(json!({ "link": link_json("l1") })));
    assert_eq!("l1", server.run(get_short_link(&auth(), "l1")).await.unwrap().id);
    server.on("GET", &format!("{BASE}/links/bad"), ok(json!({})));
    let error = server.run(get_short_link(&auth(), "bad")).await.unwrap_err();
    assert_eq!(("short_link", -2), (error.stage.as_str(), error.code));

    server.on("PATCH", &format!("{BASE}/links/l1"), ok(json!({})));
    let patch: ShortLinkPatch = serde_json::from_value(json!({
        "originalLinkId": "o9", "extractionMode": "ON", "extractionCode": "5678", "remark": "", "expireAt": null
    }))
    .unwrap();
    server.run(update_short_link(&auth(), "l1", &patch)).await.unwrap();
    assert_eq!(
        json!({ "original_link_id": "o9", "extraction_mode": "ON", "extraction_code": "5678", "remark": "", "expire_at": null }),
        server.requests_to(&format!("{BASE}/links/l1")).into_iter().find(|r| r.method == "PATCH").unwrap().json()
    );
    // 没写 expireAt 就不发；写了日期就发日期
    let untouched: ShortLinkPatch = serde_json::from_value(json!({ "name": "新名字" })).unwrap();
    assert_eq!(None, untouched.expire_at);
    assert_eq!(json!({ "name": "新名字" }), serde_json::to_value(&untouched).unwrap());
    let dated: ShortLinkPatch = serde_json::from_value(json!({ "expireAt": "2027-01-01T00:00:00Z" })).unwrap();
    assert_eq!(Some(Some("2027-01-01T00:00:00Z".to_string())), dated.expire_at);

    server.on("POST", &format!("{BASE}/links/l1/archive"), ok(json!({})));
    server.on("POST", &format!("{BASE}/links/l1/restore"), ok(json!({})));
    server.on("DELETE", &format!("{BASE}/links/l1"), ok(json!({})));
    server.run(set_short_link_archived(&auth(), "l1", true)).await.unwrap();
    server.run(set_short_link_archived(&auth(), "l1", false)).await.unwrap();
    server.run(delete_short_link(&auth(), "l1")).await.unwrap();
    let paths = server.paths();
    assert!(paths.contains(&"POST console.mock/api/v1/assets/links/l1/archive".to_string()), "{paths:?}");
    assert!(paths.contains(&"POST console.mock/api/v1/assets/links/l1/restore".to_string()), "{paths:?}");
    assert!(paths.contains(&"DELETE console.mock/api/v1/assets/links/l1".to_string()), "{paths:?}");
    for bad in ["", "a/b", "x?y"] {
        assert!(server.run(update_short_link(&auth(), bad, &patch)).await.is_err());
        assert!(server.run(delete_short_link(&auth(), bad)).await.is_err());
        assert!(server.run(set_short_link_archived(&auth(), bad, true)).await.is_err());
    }
}

#[tokio::test]
async fn backend_refusals_keep_their_codes_and_quota_has_a_friendly_message() {
    let server = MockServer::start().await;
    server.on("POST", &format!("{BASE}/links/l1/restore"), json!({ "code": QUOTA_LIMITED_CODE, "message": "quota", "data": null }));
    let error = server.run(set_short_link_archived(&auth(), "l1", false)).await.unwrap_err();
    assert_eq!((QUOTA_LIMITED_CODE, "短链额度不足，请补充额度后重试"), (error.code, error.message.as_str()));
    server.on("DELETE", &format!("{BASE}/channels/c1"), json!({ "code": 40900, "message": "渠道下还有短链", "data": null }));
    let error = server.run(delete_channel(&auth(), "c1")).await.unwrap_err();
    assert_eq!(("channel", 40900, "渠道下还有短链"), (error.stage.as_str(), error.code, error.message.as_str()));
    server.on_responses("PATCH", &format!("{BASE}/links/l2"), vec![MockResponse::status(500, json!({ "code": 500, "message": "boom", "data": null }))]);
    assert!(server.run(update_short_link(&auth(), "l2", &ShortLinkPatch::default())).await.is_err());
}

#[tokio::test]
async fn creating_a_short_link_sends_every_field_and_reads_the_result() {
    let server = MockServer::start().await;
    server.on("POST", &format!("{BASE}/links"), ok(json!({ "id": "n1", "short_domain": "t.example", "short_code": "zz", "short_url": "https://t.example/r/zz" })));
    let payload = ShortLinkCreatePayload {
        account_id: "a1".into(),
        channel_id: "c1".into(),
        original_link_id: "o1".into(),
        name: "资料".into(),
        remark: Some("备注".into()),
        short_domain: "t.example".into(),
        expire_at: None,
        pc_qr_mode: "OFF".into(),
        extraction_mode: "ON".into(),
        extraction_code: Some("4321".into()),
        extraction_hint: Some("提示".into()),
    };
    let created = server.run(create_short_link_with(&auth(), &payload)).await.unwrap();
    assert_eq!(("n1", "https://t.example/r/zz"), (created.id.as_str(), created.short_url.as_str()));
    let body = server.only(&format!("{BASE}/links")).json();
    assert_eq!((json!("4321"), json!("OFF"), json!("t.example")), (body["extraction_code"].clone(), body["pc_qr_mode"].clone(), body["short_domain"].clone()));
}

#[tokio::test]
async fn metrics_are_requested_in_batches_of_one_hundred() {
    let server = MockServer::start().await;
    server.on("POST", &format!("{BASE}/links/metrics"), ok(json!({ "items": [{ "link_id": "x", "short_pv_today": 1, "short_pv": 2, "short_uv": 3, "target_pv": 4, "target_uv": 5 }] })));
    let ids: Vec<String> = (0..250).map(|n| format!("id{n}")).collect();
    let metrics = server.run(short_link_metrics(&auth(), &ids)).await.unwrap();
    assert_eq!(3, metrics.len());
    assert_eq!(5, metrics[0].target_uv);
    let sizes: Vec<usize> = server.requests_to(&format!("{BASE}/links/metrics")).iter().map(|r| r.json()["link_ids"].as_array().unwrap().len()).collect();
    assert_eq!(vec![100, 100, 50], sizes);
    assert!(server.run(short_link_metrics(&auth(), &[])).await.unwrap().is_empty());
    server.on("POST", &format!("{BASE}/links/metrics"), ok(json!({})));
    assert!(server.run(short_link_metrics(&auth(), &["a".into()])).await.unwrap().is_empty());
}

fn channel_page(from: usize, count: usize, total: usize) -> Value {
    let items: Vec<Value> = (from..from + count).map(|n| json!({ "id": format!("c{n}"), "name": format!("渠道{n}"), "total_link_count": 2 })).collect();
    ok(json!({ "total": total, "page": 1, "page_size": 100, "items": items }))
}

#[tokio::test]
async fn channels_are_fetched_page_by_page_until_the_end() {
    let server = MockServer::start().await;
    server.on_seq("GET", &format!("{BASE}/channels"), vec![channel_page(0, 100, 230), channel_page(100, 100, 230), channel_page(200, 30, 230)]);
    let channels = server.run(list_channels(&auth())).await.unwrap();
    assert_eq!(230, channels.len());
    assert_eq!("c229", channels[229].id);
    let pages: Vec<Option<String>> = server.requests_to(&format!("{BASE}/channels")).iter().map(|r| r.param("page")).collect();
    assert_eq!(vec![Some("1".to_string()), Some("2".to_string()), Some("3".to_string())], pages);
    assert_eq!(Some("100".to_string()), server.requests_to(&format!("{BASE}/channels"))[0].param("page_size"));

    // 刚好一整页但总数说明没有更多：不再多翻一页
    let exact = MockServer::start().await;
    exact.on_seq("GET", &format!("{BASE}/channels"), vec![channel_page(0, 100, 100)]);
    assert_eq!(100, exact.run(list_channels(&auth())).await.unwrap().len());
    assert_eq!(1, exact.requests_to(&format!("{BASE}/channels")).len());
    // 没有 items 字段按空处理
    let empty = MockServer::start().await;
    empty.on("GET", &format!("{BASE}/channels"), ok(json!({})));
    assert!(empty.run(list_channels(&auth())).await.unwrap().is_empty());
}

#[tokio::test]
async fn channels_can_be_created_updated_and_deleted() {
    let server = MockServer::start().await;
    server.on("POST", &format!("{BASE}/channels"), ok(json!({ "id": "c9", "name": "小红书", "extraction_mode": "ON", "extraction_code": "1111", "total_link_count": 0 })));
    let draft = ChannelDraft { name: Some(" 小红书 ".into()), extraction_mode: Some("ON".into()), extraction_code: Some("1111".into()), ..Default::default() };
    let created = server.run(create_channel(&auth(), &draft)).await.unwrap();
    assert_eq!(("c9", "1111"), (created.id.as_str(), created.extraction_code.as_deref().unwrap()));
    assert_eq!(json!({ "name": " 小红书 ", "extraction_mode": "ON", "extraction_code": "1111" }), server.only(&format!("{BASE}/channels")).json());
    for blank in [ChannelDraft::default(), ChannelDraft { name: Some("  ".into()), ..Default::default() }] {
        assert_eq!("渠道名称不能为空", server.run(create_channel(&auth(), &blank)).await.unwrap_err().message);
    }

    server.on("PATCH", &format!("{BASE}/channels/c9"), ok(json!({ "id": "c9", "name": "新名字" })));
    let patch: ChannelDraft = serde_json::from_value(json!({ "name": "新名字", "pcQrMode": "OFF" })).unwrap();
    assert_eq!("新名字", server.run(update_channel(&auth(), "c9", &patch)).await.unwrap().name);
    assert_eq!(json!({ "name": "新名字", "pc_qr_mode": "OFF" }), server.only(&format!("{BASE}/channels/c9")).json());
    assert!(server.run(update_channel(&auth(), "c/9", &patch)).await.is_err());

    server.on("DELETE", &format!("{BASE}/channels/c9"), ok(json!({})));
    server.run(delete_channel(&auth(), "c9")).await.unwrap();
    assert!(server.run(delete_channel(&auth(), "")).await.is_err());
}

#[tokio::test]
async fn settings_and_qr_codes() {
    let server = MockServer::start().await;
    server.on("GET", &format!("{BASE}/settings"), ok(json!({ "default_extraction_code": "9999", "default_extraction_hint": null, "default_pc_qr_mode": true })));
    let settings = server.run(get_asset_settings(&auth())).await.unwrap();
    assert_eq!((Some("9999"), None, Some(true)), (settings.default_extraction_code.as_deref(), settings.default_extraction_hint.as_deref(), settings.default_pc_qr_mode));
    let svg = qr_svg("https://t.example/r/ab12").unwrap();
    assert!(svg.starts_with("<?xml") && svg.contains("<svg") && svg.contains("#111827"), "{svg}");
    // 超出二维码容量时报错而不是 panic
    assert_eq!("qrcode", qr_svg(&"x".repeat(8000)).unwrap_err().stage);
}
