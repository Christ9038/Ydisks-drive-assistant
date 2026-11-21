//! 登录相关：纯逻辑的 URL / 登录态判断（`windows`）始终可用；
//! 基于 Tauri Webview 的登录窗口编排（`webview`）只在 `tauri` 特性下编译。

pub mod windows;

#[cfg(feature = "tauri")]
mod webview;
#[cfg(feature = "tauri")]
pub use webview::*;
