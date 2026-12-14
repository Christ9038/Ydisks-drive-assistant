//! 测试用的网盘 API 模拟服务（只在测试或 `http-mock` 特性下编译）。
//!
//! 用法：起一个 [`MockServer`]，按「方法 + 完整网址前缀」登记响应，然后在 [`MockServer::run`] 里执行业务代码。
//! 作用域内所有经 `http::client` 发出的请求，`https://主机/路径?查询` 都会被改写成
//! `http://127.0.0.1:端口/主机/路径?查询` 发到这里，业务代码里写死的网盘地址不用改。
//! 作用域基于 tokio task-local，不跨 `tokio::spawn`，互不干扰，可以并行跑。
//!
//! 只实现测试需要的 HTTP/1.1 子集：按 `Content-Length` 读请求体，每个连接回一个响应后关闭。

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

tokio::task_local! {
    static MOCK_ORIGIN: String;
}

/// 若当前任务处在某个 [`MockServer::run`] 作用域里，把网址改写到模拟服务。
///
/// 不在作用域里时：本机地址（测试自己起的桩服务）与保留域名原样放行；其它外网地址一律改成一个连不上的本机端口，
/// 让测试立即失败，绝不会去请求真实的网盘或后台。连真实服务的实测（`live-tests` 特性）不受此限制。
pub(crate) fn route(url: &str) -> String {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url);
    if let Ok(origin) = MOCK_ORIGIN.try_with(Clone::clone) {
        return format!("{origin}/{rest}");
    }
    let host = rest.split(['/', '?']).next().unwrap_or_default();
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    // 本机地址，以及永远不会被解析的保留域名（RFC 2606：.invalid / .test）。
    let local = matches!(name, "127.0.0.1" | "localhost" | "[::1]") || name.ends_with(".invalid") || name.ends_with(".test");
    if local || cfg!(feature = "live-tests") {
        url.to_string()
    } else {
        format!("http://127.0.0.1:9/blocked-outside-mock/{rest}")
    }
}

/// 让 `future` 继承当前的模拟作用域：派生新任务（`tokio::spawn` / `JoinSet`）时用它包一层，
/// 否则 task-local 不会跟过去，子任务里的请求就不会被改发到模拟服务。不在作用域里时原样运行。
pub fn carry<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let origin = MOCK_ORIGIN.try_with(Clone::clone).ok();
    async move {
        match origin {
            Some(origin) => MOCK_ORIGIN.scope(origin, future).await,
            None => future.await,
        }
    }
}

/// 当前所在的模拟作用域（模拟服务地址）；不在作用域里为空串。用于把进程内缓存按测试隔开。
pub(crate) fn scope() -> String {
    MOCK_ORIGIN.try_with(Clone::clone).unwrap_or_default()
}

/// 收到的一次请求。
#[derive(Debug, Clone)]
pub struct Recorded {
    /// 请求方法（大写）。
    pub method: String,
    /// 原始网址（不含协议，含主机）去掉查询串，如 `pan.baidu.com/share/list`。
    pub path: String,
    /// 查询串（不含 `?`），没有为空。
    pub query: String,
    /// 请求头（名称小写）。
    pub headers: Vec<(String, String)>,
    /// 请求体文本。
    pub body: String,
}

impl Recorded {
    /// 取查询参数（已解码）。
    pub fn param(&self, key: &str) -> Option<String> {
        url::form_urlencoded::parse(self.query.as_bytes()).find(|(k, _)| k == key).map(|(_, v)| v.into_owned())
    }

    /// 取表单请求体里的字段（已解码）。
    pub fn form(&self, key: &str) -> Option<String> {
        url::form_urlencoded::parse(self.body.as_bytes()).find(|(k, _)| k == key).map(|(_, v)| v.into_owned())
    }

    /// 把请求体按 JSON 解析。
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

    /// 取请求头（名称不区分大小写）。
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers.iter().find(|(k, _)| *k == name).map(|(_, v)| v.as_str())
    }
}

/// 一个登记的响应。
#[derive(Debug, Clone)]
pub struct MockResponse {
    /// HTTP 状态码。
    pub status: u16,
    /// 响应正文。
    pub body: String,
    /// 额外的响应头（如对象存储的 `ETag`）。
    pub headers: Vec<(String, String)>,
}

impl MockResponse {
    /// 200 + JSON 正文。
    pub fn json(body: Value) -> Self {
        Self { status: 200, body: body.to_string(), headers: Vec::new() }
    }

    /// 指定状态码 + JSON 正文。
    pub fn status(status: u16, body: Value) -> Self {
        Self { status, body: body.to_string(), headers: Vec::new() }
    }

    /// 指定状态码 + 原样文本正文（XML、空正文等非 JSON 响应）。
    pub fn text(status: u16, body: &str) -> Self {
        Self { status, body: body.to_string(), headers: Vec::new() }
    }

    /// 追加一个响应头。
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

struct Route {
    method: String,
    path: String,
    /// 依次返回；只剩最后一个时一直返回它。
    responses: VecDeque<MockResponse>,
}

#[derive(Default)]
struct State {
    routes: Vec<Route>,
    requests: Vec<Recorded>,
}

/// 模拟网盘 API 服务。
#[derive(Clone)]
pub struct MockServer {
    origin: String,
    state: Arc<Mutex<State>>,
}

impl MockServer {
    /// 在本机随机端口启动。
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("模拟服务监听失败");
        let origin = format!("http://{}", listener.local_addr().expect("模拟服务地址"));
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let state = shared.clone();
                tokio::spawn(async move {
                    let _ = serve(socket, state).await;
                });
            }
        });
        Self { origin, state }
    }

    /// 登记：`method` + 网址前缀（如 `https://pan.baidu.com/share/list`，忽略查询串）一直返回 `body`。
    pub fn on(&self, method: &str, url: &str, body: Value) -> &Self {
        self.on_responses(method, url, vec![MockResponse::json(body)])
    }

    /// 登记依次返回的多个 JSON 响应（用完后一直返回最后一个）。
    pub fn on_seq(&self, method: &str, url: &str, bodies: Vec<Value>) -> &Self {
        self.on_responses(method, url, bodies.into_iter().map(MockResponse::json).collect())
    }

    /// 登记依次返回的多个响应（可带状态码）。
    pub fn on_responses(&self, method: &str, url: &str, responses: Vec<MockResponse>) -> &Self {
        assert!(!responses.is_empty(), "至少登记一个响应");
        let path = strip_scheme(url.split('?').next().unwrap_or(url)).to_string();
        let mut state = self.state.lock().unwrap();
        // 同一路由重复登记时以后登记的为准。
        state.routes.retain(|r| !(r.method == method && r.path == path));
        state.routes.push(Route { method: method.to_ascii_uppercase(), path, responses: responses.into() });
        self
    }

    /// 在模拟作用域里执行：其中发出的网盘请求都会发到本服务。
    pub async fn run<F: Future>(&self, future: F) -> F::Output {
        MOCK_ORIGIN.scope(self.origin.clone(), future).await
    }

    /// 收到的全部请求（按到达顺序）。
    pub fn requests(&self) -> Vec<Recorded> {
        self.state.lock().unwrap().requests.clone()
    }

    /// 发往某个网址（前缀，忽略查询串）的请求。
    pub fn requests_to(&self, url: &str) -> Vec<Recorded> {
        let path = strip_scheme(url.split('?').next().unwrap_or(url)).to_string();
        self.requests().into_iter().filter(|r| r.path == path).collect()
    }

    /// 发往某个网址的唯一一次请求；次数不是 1 时报错。
    pub fn only(&self, url: &str) -> Recorded {
        let found = self.requests_to(url);
        assert_eq!(1, found.len(), "{url} 应只请求一次，实际 {} 次：{:?}", found.len(), self.paths());
        found.into_iter().next().unwrap()
    }

    /// 收到的请求路径（便于断言调用顺序）。
    pub fn paths(&self) -> Vec<String> {
        self.requests().into_iter().map(|r| format!("{} {}", r.method, r.path)).collect()
    }
}

fn strip_scheme(url: &str) -> &str {
    url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url)
}

/// 处理一个连接上的一次请求。
async fn serve(mut socket: TcpStream, state: Arc<Mutex<State>>) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        let n = socket.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or_default().to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let length = headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse::<usize>().ok()).unwrap_or(0);
    while buf.len() < header_end + length {
        let n = socket.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..(header_end + length).min(buf.len())]).to_string();
    let (path, query) = match target.trim_start_matches('/').split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target.trim_start_matches('/').to_string(), String::new()),
    };

    let response = {
        let mut state = state.lock().unwrap();
        state.requests.push(Recorded { method: method.clone(), path: path.clone(), query, headers, body });
        state
            .routes
            .iter_mut()
            .find(|r| r.method == method && r.path == path)
            .map(|r| if r.responses.len() > 1 { r.responses.pop_front().unwrap() } else { r.responses[0].clone() })
            .unwrap_or_else(|| MockResponse::status(404, serde_json::json!({ "mock": "未登记的接口", "path": path })))
    };
    let extra: String = response.headers.iter().map(|(name, value)| format!("{name}: {value}\r\n")).collect();
    let reply = format!(
        "HTTP/1.1 {} MOCK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{}",
        response.status,
        response.body.len(),
        response.body
    );
    socket.write_all(reply.as_bytes()).await?;
    socket.shutdown().await
}
