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

// 无 Tauri 特性时，登录/迅雷流程里一批函数暂时没有调用方（P4 的命令注册表接入后会用到），先放行以免噪声。
#![cfg_attr(not(feature = "tauri"), allow(dead_code))]

// 让 `cmd!` 宏在本 crate 内外都能用同一个 crate 路径引用自己。
extern crate self as ydisks_core;

pub mod auth;
pub mod backend;
#[cfg(feature = "tauri")]
pub mod commands;
pub mod config;
pub mod db;
pub mod engine;
pub mod error;
pub mod events;
pub mod export;
pub mod http;
pub mod import;
#[cfg(feature = "tauri")]
pub mod logging;
pub mod providers;
pub mod rate_limit;
pub mod registry;
pub mod rt;
pub mod runtime_config;
pub mod state;
pub mod types;

#[cfg(feature = "tauri")]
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

#[cfg(feature = "tauri")]
/// 核心初始化：运行配置 + SQLite。须在二进制自己的 `.setup()` 闭包中最先调用。
pub fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    runtime_config::init(app.handle())?;
    db::init_db(app.handle())?;
    engine::start_desktop(app)?;
    {
        use tauri::Manager;
        app.manage(commands::DesktopRegistry::new());
    }
    tracing::info!("Ydisks批量转存助手启动");
    Ok(())
}

/// 生成核心命令的 `invoke_handler`，可追加扩展命令路径。
///
/// `invoke_handler![]` 仅含核心命令；`invoke_handler![my::cmd_a, my::cmd_b]`
/// 在核心命令之后追加扩展命令。这是核心命令清单的唯一来源。
#[cfg(feature = "tauri")]
#[macro_export]
macro_rules! invoke_handler {
    ($($extra:path),* $(,)?) => {
        ::tauri::generate_handler![
            $crate::commands::core_invoke_command,
            $crate::commands::open_provider_login_window_command,
            $crate::commands::open_xunlei_review_window_command,
            $crate::commands::close_xunlei_review_window_command,
            $crate::commands::capture_provider_login_command,
            $crate::commands::save_text_file_command,
            $crate::commands::save_binary_file_command,
            $crate::commands::pick_image_folder_command,
            $crate::commands::build_xianyu_export_images_command,
            $crate::commands::read_export_archive_command,
            $crate::commands::save_export_files_command,
            $crate::commands::open_log_dir_command,
            $crate::commands::open_console_command,
            $($extra),*
        ]
    };
}

#[cfg(test)]
mod edge_tests;
