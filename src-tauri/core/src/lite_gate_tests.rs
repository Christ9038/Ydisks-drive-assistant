//! 只靠 Lite 自身达到覆盖率门槛：补上那些平时由下游使用、Lite 界面走不到的公开接口。

use serde_json::json;

use crate::backend::client::OwnedAuth;
use crate::events::{EventSink, NullEvents};
use crate::export::xianyu::{product_warnings, EditedProduct, XianyuExportOptions};
use crate::http::mock::MockServer;
use crate::state::{Core, CoreState};
use crate::types::Provider;

fn core() -> Core {
    let root = std::env::temp_dir().join(format!("ydisks-core-gate-{}", uuid::Uuid::now_v7()));
    Core::open(&root.join("data"), &root.join("config")).unwrap()
}

#[tokio::test]
async fn backend_snapshot_and_visit_logs_are_fetched() {
    let server = MockServer::start().await;
    let ok = |data| json!({ "code": 0, "message": "ok", "data": data });
    server.on("GET", "https://console.mock/api/v1/assets/quotas", ok(json!({ "max_links": 10, "used_links": 1 })));
    server.on("GET", "https://console.mock/api/v1/assets/accounts", ok(json!({ "items": [] })));
    server.on("GET", "https://console.mock/api/v1/assets/channels", ok(json!({ "items": [] })));
    server.on("GET", "https://console.mock/api/v1/assets/domains/available", ok(json!({ "items": [] })));
    server.on("GET", "https://console.mock/api/v1/reports/visit-logs", ok(json!({ "items": [], "has_more": false })));
    let auth = OwnedAuth::ApiKey("sk".into());

    let assets = server.run(crate::backend::assets::fetch_backend_assets(&auth)).await.unwrap();
    assert!(assets.accounts.is_empty() && assets.channels.is_empty());
    let page = server
        .run(crate::backend::reports::fetch_visit_logs(&auth, "2026-12-01T00:00:00Z", "2026-12-02T00:00:00Z", None, 20))
        .await
        .unwrap();
    assert!(page.items.is_empty() && !page.has_more);
}

#[tokio::test]
async fn account_without_credential_asks_for_login() {
    let core = core();
    crate::db::with_connection(&core, "db", |conn| {
        conn.execute(
            "INSERT INTO provider_accounts (id, provider, display_name, status, login_name, created_at, updated_at) VALUES ('a1', 'quark', '号', 'connected', '', 'now', 'now')",
            [],
        )
        .map_err(crate::error::fail_with("db", -1, ""))
    })
    .await
    .unwrap();
    let error = crate::db::load_account_credential(&core, "a1".into()).await.unwrap_err();
    assert_eq!(("auth", 1002), (error.stage.as_str(), error.code));
}

struct NoopHook;

impl crate::engine::ShareHook for NoopHook {
    fn before_share(&self, _ctx: crate::engine::BeforeShare) -> crate::engine::PortFuture<'_, crate::engine::BeforeShareOutcome> {
        Box::pin(async { unreachable!("没有批次时不会调用") })
    }
}

#[tokio::test]
async fn downstream_assembly_points_are_available() {
    let core = core();
    let engine = crate::engine::build_engine_with_hooks(
        core.clone(),
        core.limiter.clone(),
        std::sync::Arc::new(NullEvents),
        None,
        Some(std::sync::Arc::new(NoopHook)),
    );
    drop(engine);
    NullEvents.emit("anything", json!({}));
    assert!(core.db.db_state().is_some());
    assert!(crate::registry::Registry::<Core>::default().contains("preview_quota"));
    assert!(!crate::registry::Registry::<Core>::default().contains("nope_command"));
    assert_eq!(1, crate::rt::carry(async { 1 }).await);
}

#[test]
fn known_links_are_deduplicated_and_complete_exports_have_no_warning() {
    let parsed = crate::import::parser::parse_import_text(Provider::Quark, "a", "https://pan.quark.cn/s/abc", &["https://pan.quark.cn/s/abc".to_string()], true);
    assert_eq!((0, 1), (parsed.accepted.len(), parsed.filtered));

    let product: EditedProduct = serde_json::from_value(json!({
        "link": { "title": "t", "provider": "baidu", "shareUrl": "https://pan.baidu.com/s/1?pwd=ab12" },
        "title": "t", "description": "", "price": "1", "images": []
    }))
    .unwrap();
    let options = XianyuExportOptions { delivery_template_id: Some("T1".into()), ..Default::default() };
    assert!(product_warnings([product].iter(), &options).is_empty());
}
