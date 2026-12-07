//! 运行时适配：桌面端用 Tauri 的异步运行时，服务端用 tokio。

use std::future::Future;

/// 让 `future` 在派生的子任务里仍处在当前的网盘模拟服务作用域（只在测试 / `http-mock` 下生效，正式构建原样返回）。
#[cfg(any(test, feature = "http-mock"))]
pub fn carry<F: Future>(future: F) -> impl Future<Output = F::Output> {
    crate::http::mock::carry(future)
}

/// 让 `future` 在派生的子任务里仍处在当前的网盘模拟服务作用域（只在测试 / `http-mock` 下生效，正式构建原样返回）。
#[cfg(not(any(test, feature = "http-mock")))]
pub fn carry<F: Future>(future: F) -> F {
    future
}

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
    // 测试里让子任务继承网盘模拟服务的作用域。
    #[cfg(any(test, feature = "http-mock"))]
    let future = crate::http::mock::carry(future);
    tokio::spawn(future);
}
