//! 事件广播：核心把状态变化通过 [`EventSink`] 推给界面。
//! 桌面端的实现把事件发给 Tauri 窗口，服务端的实现推到 SSE。

/// 事件接收端。
pub trait EventSink: Send + Sync + 'static {
    /// 广播一个事件；`payload` 为 JSON。实现不得阻塞。
    fn emit(&self, event: &str, payload: serde_json::Value);
}

/// 丢弃所有事件（测试或无界面场景）。
pub struct NullEvents;

impl EventSink for NullEvents {
    fn emit(&self, _event: &str, _payload: serde_json::Value) {}
}

#[cfg(test)]
pub(crate) mod testing {
    use super::EventSink;
    use std::sync::Mutex;

    /// 记录收到的事件，供测试断言。
    #[derive(Default)]
    pub struct RecordingEvents(pub Mutex<Vec<(String, serde_json::Value)>>);

    impl EventSink for RecordingEvents {
        fn emit(&self, event: &str, payload: serde_json::Value) {
            self.0.lock().unwrap().push((event.to_string(), payload));
        }
    }

    impl RecordingEvents {
        /// 某事件出现的次数。
        pub fn count(&self, event: &str) -> usize {
            self.0
                .lock()
                .unwrap()
                .iter()
                .filter(|(name, _)| name == event)
                .count()
        }
    }
}
