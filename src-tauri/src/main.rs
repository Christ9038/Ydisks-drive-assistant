// Release builds are GUI applications on Windows; do not attach a console
// window to the Tauri process. Debug builds keep the console for diagnostics.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// 二进制入口：用核心库的装配 API 组装并启动 Tauri 应用（Lite 版）。
fn main() {
    ydisks_core::builder()
        .setup(|app| ydisks_core::setup(app))
        .invoke_handler(ydisks_core::invoke_handler![])
        .run(tauri::generate_context!())
        .expect("启动 Ydisks批量转存助手失败");
}
