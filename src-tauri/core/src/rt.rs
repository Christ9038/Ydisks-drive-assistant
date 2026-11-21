//! 运行时适配：桌面端用 Tauri 的异步运行时，服务端用 tokio。

use std::future::Future;

/// 在后台运行一个任务，不关心返回值。
#[cfg(feature = "tauri")]
pub fn spawn<F>(future: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    tauri::async_runtime::spawn(future);
}

/// 在后台运行一个任务，不关心返回值。
#[cfg(not(feature = "tauri"))]
pub fn spawn<F>(future: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(future);
}
