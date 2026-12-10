//! Tauri 命令层。
//!
//! 与界面窗口无关的业务命令全部在 [`crate::registry`]，桌面端经通用命令 [`core_invoke_command`]
//! 分发；这里只保留必须使用原生窗口 / 对话框的命令（登录窗口、另存为、打开目录）。

use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use crate::auth::{capture_provider_login, open_provider_login_window, open_xunlei_review_window};
use crate::engine::EngineHandle;
use crate::error::{backend_error, BackendClientError};
use crate::http::network::with_network;
use crate::rate_limit::TransferRateLimiter;
use crate::registry::{Ctx, Registry};
use crate::types::*;

/// 桌面端托管的注册表。
pub type DesktopRegistry = Registry<AppHandle>;

/// 通用命令入口：按名字 + JSON 参数调用注册表里的核心命令。
#[tauri::command]
pub async fn core_invoke_command(
    app: AppHandle,
    registry: State<'_, DesktopRegistry>,
    limiter: State<'_, TransferRateLimiter>,
    engine: State<'_, EngineHandle>,
    name: String,
    args: Option<serde_json::Value>,
) -> Result<serde_json::Value, BackendClientError> {
    let ctx = Ctx {
        state: app,
        limiter: limiter.inner().clone(),
        engine: engine.0.clone(),
    };
    registry
        .call(ctx, &name, args.unwrap_or(serde_json::Value::Null))
        .await
}

/// 打开指定网盘官方登录窗口，委托 `auth::open_provider_login_window`。
#[tauri::command]
pub async fn open_provider_login_window_command(
    app: AppHandle,
    provider: Provider,
    account_id: String,
) -> Result<(), BackendClientError> {
    let network = crate::db::load_account_network(&app, account_id.clone()).await?;
    with_network(
        network,
        open_provider_login_window(app, provider, account_id),
    )
    .await
}

/// 打开迅雷二次验证页，委托 `auth::open_xunlei_review_window`。
#[tauri::command]
pub async fn open_xunlei_review_window_command(
    app: AppHandle,
    url: String,
) -> Result<(), BackendClientError> {
    open_xunlei_review_window(app, url).await
}

/// 关闭指定 label 的迅雷二次验证窗口（验证成功后由前端调用）。
#[tauri::command]
pub async fn close_xunlei_review_window_command(
    app: AppHandle,
    label: String,
) -> Result<(), BackendClientError> {
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.close();
    }
    Ok(())
}

/// 采集指定网盘登录凭证，委托 `auth::capture_provider_login`。
#[tauri::command]
pub async fn capture_provider_login_command(
    app: AppHandle,
    provider: Provider,
    account_id: String,
) -> Result<ProviderLoginSummary, BackendClientError> {
    let network = crate::db::load_account_network(&app, account_id.clone()).await?;
    let result = with_network(
        network,
        capture_provider_login(app.clone(), provider, account_id.clone()),
    )
    .await?;
    let summary = ProviderLoginSummary::from(&result);
    crate::db::save_login_result(&app, account_id, result.cookie, result.login_name).await?;
    Ok(summary)
}

/// 按文件扩展名给出保存对话框的类型过滤器（名称、扩展名），未知扩展名按 CSV 处理。
fn save_filter_for(file_name: &str) -> (&'static str, &'static str) {
    match file_name.rsplit('.').next().map(str::to_ascii_lowercase).as_deref() {
        Some("txt") => ("文本", "txt"),
        Some("json") => ("JSON", "json"),
        Some("svg") => ("SVG 图片", "svg"),
        _ => ("CSV", "csv"),
    }
}

/// 弹出原生「另存为」对话框，让用户选择保存位置后写入文本内容。
///
/// 用于历史记录导出 CSV：避免浏览器 `<a download>` 静默落到下载目录、
/// 用户无法选择路径的问题。返回最终写入的绝对路径；用户取消对话框时返回 `None`。
#[tauri::command]
pub async fn save_text_file_command(
    app: AppHandle,
    file_name: String,
    content: String,
) -> Result<Option<String>, BackendClientError> {
    let file_name = file_name.trim().to_string();
    if file_name.is_empty() {
        return Err(backend_error("save_file", -1, "文件名不能为空"));
    }

    // 保存对话框的类型过滤器跟随文件扩展名，避免 TXT / JSON 文件被显示成 CSV。
    let (filter_name, filter_ext) = save_filter_for(&file_name);

    // blocking_save_file 会阻塞当前 runtime 线程直至用户操作完毕，
    // 放到 spawn_blocking 中以免冻结 Tauri 主线程。
    let app_handle = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app_handle
            .dialog()
            .file()
            .set_file_name(&file_name)
            .add_filter(filter_name, &[filter_ext])
            .blocking_save_file()
    })
    .await
    .map_err(|e| backend_error("save_file", -2, format!("保存对话框异常：{e}")))?;

    let Some(picked) = picked else {
        return Ok(None);
    };

    let path = picked
        .into_path()
        .map_err(|e| backend_error("save_file", -3, format!("无效的保存路径：{e}")))?;
    std::fs::write(&path, content.as_bytes())
        .map_err(|e| backend_error("save_file", -4, format!("写入文件失败：{e}")))?;

    Ok(Some(path.to_string_lossy().into_owned()))
}

/// 选择图片文件夹（系统对话框），取消时返回 `None`。用于导出到闲鱼助手时按标题匹配商品图片。
#[tauri::command]
pub async fn pick_image_folder_command(app: AppHandle) -> Result<Option<String>, BackendClientError> {
    let picked = tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
        .await
        .map_err(|e| backend_error("dialog", -2, format!("选择文件夹对话框异常：{e}")))?;
    Ok(picked.and_then(|path| path.into_path().ok()).map(|path| path.to_string_lossy().into_owned()))
}

/// 导出到闲鱼助手并按标题匹配本机图片文件夹里的同名图片（读本机文件，所以不放进可移植注册表）。
#[tauri::command]
pub async fn build_xianyu_export_images_command(
    links: Vec<crate::export::xianyu::ExportLink>,
    options: crate::export::xianyu::XianyuExportOptions,
    image_dir: String,
) -> Result<crate::export::xianyu::XianyuExportResult, BackendClientError> {
    tauri::async_runtime::spawn_blocking(move || crate::export::images::build_export_from_dir(&links, &options, &image_dir))
        .await
        .map_err(|e| backend_error("export", -2, format!("导出任务异常：{e}")))?
        .map_err(|message| backend_error("export", -400, message))
}

/// 把导出结果里的一个图片压缩包读出来（base64），文件名由核心在图片文件夹里重新解析。
#[tauri::command]
pub async fn read_export_archive_command(
    image_dir: String,
    entries: Vec<crate::export::images::ArchiveEntry>,
) -> Result<String, BackendClientError> {
    tauri::async_runtime::spawn_blocking(move || crate::export::images::build_archive_base64(&image_dir, &entries))
        .await
        .map_err(|e| backend_error("export", -2, format!("打包任务异常：{e}")))?
        .map_err(|message| backend_error("export", -400, message))
}

/// 把一批导出文件（CSV 与图片压缩包）一次写进所选文件夹：文件多时只需选一次位置。
#[tauri::command]
pub async fn save_export_files_command(
    dir: String,
    files: Vec<crate::export::xianyu::ExportFile>,
    image_dir: String,
) -> Result<usize, BackendClientError> {
    tauri::async_runtime::spawn_blocking(move || crate::export::images::write_export_files(&dir, &files, &image_dir))
        .await
        .map_err(|e| backend_error("export", -2, format!("保存任务异常：{e}")))?
        .map_err(|message| backend_error("export", -400, message))
}

/// 弹出原生「另存为」对话框保存二进制文件（内容为 base64）；返回保存路径，用户取消返回 `None`。
#[tauri::command]
pub async fn save_binary_file_command(
    app: AppHandle,
    file_name: String,
    data_base64: String,
) -> Result<Option<String>, BackendClientError> {
    use base64::Engine;
    let file_name = file_name.trim().to_string();
    if file_name.is_empty() {
        return Err(backend_error("save_file", -1, "文件名不能为空"));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_base64.as_bytes())
        .map_err(|e| backend_error("save_file", -5, format!("文件内容无效：{e}")))?;
    let ext = file_name.rsplit('.').next().unwrap_or("zip").to_ascii_lowercase();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog().file().set_file_name(&file_name).add_filter("文件", &[ext.as_str()]).blocking_save_file()
    })
    .await
    .map_err(|e| backend_error("save_file", -2, format!("保存对话框异常：{e}")))?;
    let Some(picked) = picked else {
        return Ok(None);
    };
    let path = picked.into_path().map_err(|e| backend_error("save_file", -3, format!("无效的保存路径：{e}")))?;
    std::fs::write(&path, bytes).map_err(|e| backend_error("save_file", -4, format!("写入文件失败：{e}")))?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// 打开应用日志目录（即 tauri-plugin-log 的 `LogDir` 目标所在目录）。
///
/// 通过 `app_log_dir()` 解析路径并确保其存在，再调用系统文件管理器打开。
#[tauri::command]
pub async fn open_log_dir_command(app: AppHandle) -> Result<String, BackendClientError> {
    let log_dir = app
        .path()
        .app_log_dir()
        .map_err(|e| backend_error("log_dir", -1, format!("解析日志目录失败：{e}")))?;

    // 首次运行时日志目录可能尚未被创建，先确保存在再打开。
    if !log_dir.exists() {
        std::fs::create_dir_all(&log_dir)
            .map_err(|e| backend_error("log_dir", -2, format!("创建日志目录失败：{e}")))?;
    }

    let path_string = log_dir.to_string_lossy().into_owned();
    open::that(&log_dir)
        .map_err(|e| backend_error("log_dir", -3, format!("打开日志目录失败：{e}")))?;
    Ok(path_string)
}

/// 在系统默认浏览器中打开 Ydisks 统计后台。
#[tauri::command]
pub async fn open_console_command() -> Result<(), BackendClientError> {
    let url = crate::backend::client::console_endpoint("", "console")?;
    open::that(url).map_err(|e| backend_error("console", -1, format!("打开统计后台失败：{e}")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn save_filter_follows_file_extension() {
        assert_eq!(super::save_filter_for("a.TXT"), ("文本", "txt"));
        assert_eq!(super::save_filter_for("backup.json"), ("JSON", "json"));
        assert_eq!(super::save_filter_for("二维码.SVG"), ("SVG 图片", "svg"));
        assert_eq!(super::save_filter_for("x.csv"), ("CSV", "csv"));
        assert_eq!(super::save_filter_for("noext"), ("CSV", "csv"));
    }

    #[test]
    fn gui_commands_are_not_in_the_portable_registry() {
        let registry = super::DesktopRegistry::new();
        for name in [
            "open_provider_login_window_command",
            "capture_provider_login_command",
            "save_text_file_command",
            "save_binary_file_command",
            "pick_image_folder_command",
            "build_xianyu_export_images_command",
            "read_export_archive_command",
            "save_export_files_command",
            "open_log_dir_command",
        ] {
            assert!(
                !registry.contains(name),
                "{name} 需要原生窗口，不应在注册表"
            );
        }
    }
}
