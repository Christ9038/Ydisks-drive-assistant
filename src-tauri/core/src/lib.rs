//! Ydisks批量转存助手核心库。
//!
//! 业务逻辑分布在 `config` / `error` / `types` / `http` / `db` / `backend` /
//! `import` / `providers` / `auth` / `commands` / `logging` 等模块中。
//!
//! 本 crate **不**直接启动应用（`tauri::generate_context!()` 与 `tauri-build`
//! 只能属于最终二进制 crate）。二进制通过下面的三件套组装应用，并可在其间
//! 追加自己的插件、状态与命令：
//!
//! ```ignore
//! ydisks_core::builder()
//!     .setup(|app| ydisks_core::setup(app))
//!     .invoke_handler(ydisks_core::invoke_handler![])
//!     .run(tauri::generate_context!())
//!     .expect("启动失败");
//! ```

pub mod auth;
pub mod backend;
pub mod commands;
pub mod config;
pub mod db;
pub mod error;
pub mod http;
pub mod import;
pub mod logging;
pub mod providers;
pub mod rate_limit;
pub mod runtime_config;
pub mod types;

/// 构造带有核心状态与插件的 `tauri::Builder`（限流器、日志、对话框）。
///
/// 调用方可在返回值上继续 `.plugin(..)` / `.manage(..)`，再自行设置
/// `.setup(..)` 与 `.invoke_handler(..)`（两者 Tauri 都只允许设置一次）。
pub fn builder() -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default()
        .manage(rate_limit::TransferRateLimiter::default())
        .plugin(logging::build_log_plugin())
        .plugin(tauri_plugin_dialog::init())
}

/// 核心初始化：运行配置 + SQLite。须在二进制自己的 `.setup()` 闭包中最先调用。
pub fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    runtime_config::init(app.handle())?;
    db::init_db(app.handle())?;
    tracing::info!("Ydisks批量转存助手启动");
    Ok(())
}

/// 生成核心命令的 `invoke_handler`，可追加扩展命令路径。
///
/// `invoke_handler![]` 仅含核心命令；`invoke_handler![my::cmd_a, my::cmd_b]`
/// 在核心命令之后追加扩展命令。这是核心命令清单的唯一来源。
#[macro_export]
macro_rules! invoke_handler {
    ($($extra:path),* $(,)?) => {
        ::tauri::generate_handler![
            $crate::commands::preview_quota,
            $crate::commands::parse_import_text_command,
            $crate::commands::parse_import_csv_command,
            $crate::commands::build_original_link_payload_command,
            $crate::commands::build_short_link_payloads_command,
            $crate::commands::fetch_backend_assets_command,
            $crate::commands::fetch_backend_quota_command,
            $crate::commands::open_provider_login_window_command,
            $crate::commands::open_xunlei_review_window_command,
            $crate::commands::open_provider_verify_window_command,
            $crate::commands::close_xunlei_review_window_command,
            $crate::commands::start_xunlei_login_command,
            $crate::commands::check_xunlei_login_command,
            $crate::commands::login_xunlei_password_command,
            $crate::commands::capture_provider_login_command,
            $crate::commands::check_provider_login_command,
            $crate::commands::save_provider_credential_command,
            $crate::commands::list_provider_folders_command,
            $crate::commands::transfer_share_command,
            $crate::commands::create_backend_links_command,
            $crate::commands::create_original_link_command,
            $crate::commands::create_short_link_command,
            $crate::commands::list_provider_accounts_command,
            $crate::commands::list_proxies_command,
            $crate::commands::upsert_proxy_command,
            $crate::commands::delete_proxy_command,
            $crate::commands::set_account_network_command,
            $crate::commands::list_account_networks_command,
            $crate::commands::upsert_provider_account_command,
            $crate::commands::delete_provider_account_command,
            $crate::commands::clear_provider_credential_command,
            $crate::commands::import_legacy_accounts_command,
            $crate::commands::get_business_settings_command,
            $crate::commands::set_transfer_intervals_command,
            $crate::commands::configure_backend_api_key_command,
            $crate::commands::clear_backend_api_key_command,
            $crate::commands::import_legacy_business_settings_command,
            $crate::commands::save_batch_command,
            $crate::commands::load_batches_command,
            $crate::commands::delete_batch_command,
            $crate::commands::save_history_command,
            $crate::commands::archive_batch_command,
            $crate::commands::load_history_command,
            $crate::commands::save_text_file_command,
            $crate::commands::open_log_dir_command,
            $crate::commands::open_console_command,
            $($extra),*
        ]
    };
}
