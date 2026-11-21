//! 账号级网络方式：直连 / 代理。
//!
//! 每个网盘账号可以单独选择出口：直连本机网络，或经由某个代理（`http` / `https` / `socks5` / `socks5h`）。
//! 为避免给几十个 provider 函数逐个加参数，当前账号的网络方式放在 `tokio::task_local!` 里：
//! 命令入口用 [`with_network`] 包住整个异步流程，底层请求函数通过 [`active_client`] 取得对应的 `reqwest::Client`。
//! 没有设置作用域时一律直连，因此既有调用方（含下游 Pro）无需改动即保持原行为。
//!
//! 注意：task-local 不会自动传入 `tokio::spawn` 出去的子任务。网盘请求都在调用方任务内 `await`，
//! 目前没有 spawn 的 HTTP 路径；以后若新增，需要在 spawn 处显式用 [`with_network`] 传递。

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use reqwest::{Client, Proxy, Url};

use crate::error::{backend_error, BackendClientError};
use crate::http::client::http_client;

/// 代理连接超时。直连沿用 `reqwest` 默认行为，只有走代理时才限制，避免坏代理让请求长时间挂起。
const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// 允许的代理协议。
const ALLOWED_SCHEMES: [&str; 4] = ["http", "https", "socks5", "socks5h"];

/// 一个账号的网络方式。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NetworkConfig {
    /// 直连本机网络。
    #[default]
    Direct,
    /// 经由代理出口；`url` 已是 [`parse_proxy_url`] 规整后的完整地址（可含账号密码）。
    Proxy {
        /// 代理池记录 ID，用于限流分组与日志，不含敏感信息。
        id: String,
        /// 规整后的代理地址。
        url: String,
    },
}

impl NetworkConfig {
    /// 构造代理方式。调用方应先用 [`parse_proxy_url`] 规整地址。
    pub fn proxy(id: impl Into<String>, url: impl Into<String>) -> Self {
        Self::Proxy {
            id: id.into(),
            url: url.into(),
        }
    }

    /// 限流键：直连保持原键不变（与下游用平台键共享转存节奏的约定兼容），代理出口追加 `@代理id`。
    /// 不同出口 IP 的请求不应互相占用同一个间隔。
    pub fn limiter_key(&self, base: &str) -> String {
        match self {
            Self::Direct => base.to_string(),
            Self::Proxy { id, .. } => format!("{base}@{id}"),
        }
    }

    /// 限流分组后缀：直连为 `direct`，代理为代理池记录 ID。
    /// 不同出口 IP 的请求不应互相占用同一个间隔，限流键据此由「平台」细分为「平台:出口」。
    pub fn egress_key(&self) -> String {
        match self {
            Self::Direct => "direct".to_string(),
            Self::Proxy { id, .. } => id.clone(),
        }
    }
}

tokio::task_local! {
    static CURRENT_NETWORK: NetworkConfig;
}

/// 在指定网络方式下运行 `future`：其中所有经 [`active_client`] 发出的请求都走该出口。
pub async fn with_network<F: Future>(config: NetworkConfig, future: F) -> F::Output {
    CURRENT_NETWORK.scope(config, future).await
}

/// 当前任务的网络方式；不在 [`with_network`] 作用域内时为直连。
pub fn current_network() -> NetworkConfig {
    CURRENT_NETWORK
        .try_with(Clone::clone)
        .unwrap_or(NetworkConfig::Direct)
}

static PROXY_CLIENTS: OnceLock<Mutex<HashMap<String, Client>>> = OnceLock::new();

fn proxy_clients() -> &'static Mutex<HashMap<String, Client>> {
    PROXY_CLIENTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 取当前任务应使用的 HTTP 客户端：直连返回全局单例，代理返回按地址缓存的客户端。
pub fn active_client() -> Result<Client, BackendClientError> {
    match current_network() {
        NetworkConfig::Direct => Ok(http_client().clone()),
        NetworkConfig::Proxy { url, .. } => client_for_proxy(&url),
    }
}

/// 取（必要时创建）某个代理地址对应的客户端。`reqwest::Client` 内部是 `Arc`，克隆很便宜。
pub fn client_for_proxy(url: &str) -> Result<Client, BackendClientError> {
    let mut clients = proxy_clients()
        .lock()
        .map_err(|_| backend_error("network", -9, "代理客户端缓存已损坏"))?;
    client_from_cache(&mut clients, url)
}

/// 在给定缓存里取（必要时创建）代理客户端；抽成独立函数是为了让测试能用本地缓存，不受全局状态干扰。
fn client_from_cache(
    clients: &mut HashMap<String, Client>,
    url: &str,
) -> Result<Client, BackendClientError> {
    if let Some(client) = clients.get(url) {
        return Ok(client.clone());
    }
    let proxy = Proxy::all(url)
        .map_err(|error| backend_error("network", -3, format!("代理地址无效：{error}")))?;
    let client = Client::builder()
        .proxy(proxy)
        .connect_timeout(PROXY_CONNECT_TIMEOUT)
        .build()
        .map_err(|error| backend_error("network", -3, format!("创建代理客户端失败：{error}")))?;
    clients.insert(url.to_string(), client.clone());
    Ok(client)
}

/// 校验并规整代理地址：只接受 `http` / `https` / `socks5` / `socks5h`，必须有主机，
/// `socks5*` 必须显式写端口（没有默认端口）。返回 `协议://[用户:密码@]主机:端口`，丢弃路径、查询与锚点。
pub fn parse_proxy_url(raw: &str) -> Result<String, BackendClientError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(backend_error("network", -3, "代理地址不能为空"));
    }
    let url = Url::parse(trimmed).map_err(|_| {
        backend_error(
            "network",
            -3,
            "代理地址格式无效，应形如 http://127.0.0.1:7890 或 socks5://127.0.0.1:1080",
        )
    })?;
    if !ALLOWED_SCHEMES.contains(&url.scheme()) {
        return Err(backend_error(
            "network",
            -3,
            format!(
                "不支持的代理协议 {}，仅支持 http / https / socks5 / socks5h",
                url.scheme()
            ),
        ));
    }
    let host = url
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(|| backend_error("network", -3, "代理地址缺少主机"))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| backend_error("network", -3, "代理地址缺少端口"))?;
    let auth = if url.username().is_empty() {
        String::new()
    } else {
        match url.password() {
            Some(password) => format!("{}:{}@", url.username(), password),
            None => format!("{}@", url.username()),
        }
    };
    // IPv6 主机在 `host_str` 里已带方括号，直接拼接即可。
    Ok(format!("{}://{}{}:{}", url.scheme(), auth, host, port))
}

/// 脱敏代理地址用于展示与日志：隐藏账号密码，保留协议、主机与端口。
/// 无法解析时返回占位文本，避免把原始内容原样泄露。
pub fn mask_proxy_url(raw: &str) -> String {
    match Url::parse(raw.trim()) {
        // 只处理合法的代理地址：`alice:secret` 这类内容会被解析成「协议 alice」，必须按无效处理，否则会泄露原文。
        Ok(url) if ALLOWED_SCHEMES.contains(&url.scheme()) && url.host_str().is_some() => {
            let host = url.host_str().unwrap_or_default();
            let port = url
                .port_or_known_default()
                .map(|port| format!(":{port}"))
                .unwrap_or_default();
            let auth = if url.username().is_empty() {
                ""
            } else {
                "***@"
            };
            format!("{}://{}{}{}", url.scheme(), auth, host, port)
        }
        _ => "（无效代理地址）".to_string(),
    }
}

#[cfg(test)]
fn global_cache_has(url: &str) -> bool {
    proxy_clients()
        .lock()
        .map(|map| map.contains_key(url))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn parse_accepts_supported_schemes_and_normalizes() {
        assert_eq!(
            "http://127.0.0.1:7890",
            parse_proxy_url("  http://127.0.0.1:7890/ ").unwrap()
        );
        assert_eq!(
            "socks5://10.0.0.2:1080",
            parse_proxy_url("socks5://10.0.0.2:1080").unwrap()
        );
        assert_eq!(
            "socks5h://proxy.example.com:1080",
            parse_proxy_url("socks5h://proxy.example.com:1080/path?x=1#frag").unwrap()
        );
        assert_eq!(
            "https://u:p@proxy.example.com:443",
            parse_proxy_url("https://u:p@proxy.example.com").unwrap()
        );
        assert_eq!(
            "http://user@proxy.example.com:3128",
            parse_proxy_url("http://user@proxy.example.com:3128").unwrap()
        );
    }

    #[test]
    fn parse_http_without_port_uses_scheme_default() {
        assert_eq!(
            "http://proxy.example.com:80",
            parse_proxy_url("http://proxy.example.com").unwrap()
        );
    }

    #[test]
    fn parse_rejects_bad_input() {
        for bad in [
            "",
            "   ",
            "not a url",
            "127.0.0.1:7890",
            "ftp://127.0.0.1:21",
            "socks4://127.0.0.1:1080",
            "http://",
        ] {
            let error = parse_proxy_url(bad).expect_err(bad);
            assert_eq!("network", error.stage, "{bad}");
        }
    }

    #[test]
    fn parse_requires_explicit_port_for_socks() {
        let error = parse_proxy_url("socks5://127.0.0.1").unwrap_err();
        assert_eq!("代理地址缺少端口", error.message);
    }

    #[test]
    fn mask_hides_credentials_but_keeps_endpoint() {
        assert_eq!(
            "http://***@proxy.example.com:8080",
            mask_proxy_url("http://alice:secret@proxy.example.com:8080")
        );
        assert_eq!(
            "socks5://10.0.0.2:1080",
            mask_proxy_url("socks5://10.0.0.2:1080")
        );
        assert_eq!("（无效代理地址）", mask_proxy_url("alice:secret"));
        assert_eq!("（无效代理地址）", mask_proxy_url("ftp://bob:pw@host:21"));
        assert!(!mask_proxy_url("http://alice:secret@h:1").contains("secret"));
    }

    #[test]
    fn egress_key_separates_direct_and_proxies() {
        assert_eq!("direct", NetworkConfig::Direct.egress_key());
        assert_eq!(
            "p1",
            NetworkConfig::proxy("p1", "http://127.0.0.1:1").egress_key()
        );
    }

    #[test]
    fn limiter_key_is_unchanged_for_direct_and_split_per_proxy() {
        assert_eq!("quark", NetworkConfig::Direct.limiter_key("quark"));
        let a = NetworkConfig::proxy("a", "http://h:1");
        let b = NetworkConfig::proxy("b", "http://h:2");
        assert_eq!("quark@a", a.limiter_key("quark"));
        assert_ne!(a.limiter_key("quark"), b.limiter_key("quark"));
        assert_eq!("quark:rename@a", a.limiter_key("quark:rename"));
    }

    #[tokio::test]
    async fn defaults_to_direct_outside_scope() {
        assert_eq!(NetworkConfig::Direct, current_network());
    }

    #[tokio::test]
    async fn scope_sets_and_restores_network() {
        let proxy = NetworkConfig::proxy("p1", "http://127.0.0.1:9");
        let inside = with_network(proxy.clone(), async { current_network() }).await;
        assert_eq!(proxy, inside);
        assert_eq!(NetworkConfig::Direct, current_network());
    }

    #[tokio::test]
    async fn nested_scope_uses_innermost_network() {
        let outer = NetworkConfig::proxy("outer", "http://127.0.0.1:1");
        let inner = NetworkConfig::proxy("inner", "http://127.0.0.1:2");
        let seen = with_network(outer.clone(), async {
            let in_inner = with_network(inner.clone(), async { current_network() }).await;
            (in_inner, current_network())
        })
        .await;
        assert_eq!((inner, outer), seen);
    }

    #[tokio::test]
    async fn proxy_clients_are_cached_per_address() {
        let mut cache = HashMap::new();
        client_from_cache(&mut cache, "http://127.0.0.1:59998").unwrap();
        client_from_cache(&mut cache, "http://127.0.0.1:59998").unwrap();
        assert_eq!(1, cache.len());
        client_from_cache(&mut cache, "http://127.0.0.1:59997").unwrap();
        assert_eq!(2, cache.len());
    }

    #[tokio::test]
    async fn invalid_proxy_url_is_rejected_when_building_client() {
        let mut cache = HashMap::new();
        let error = client_from_cache(&mut cache, "definitely not a proxy").unwrap_err();
        assert_eq!("network", error.stage);
        assert!(cache.is_empty());
    }

    /// 起一个只服务一次连接的假服务：读到请求后通过 channel 交出收到的内容，并回一个固定的 JSON 响应。
    fn serve_once<F>(handler: F) -> (u16, std::sync::mpsc::Receiver<String>)
    where
        F: FnOnce(&mut std::net::TcpStream) -> String + Send + 'static,
    {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let seen = handler(&mut stream);
            let body = r#"{"ok":true}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = tx.send(seen);
        });
        (port, rx)
    }

    #[tokio::test]
    async fn http_proxy_receives_the_request_and_direct_does_not() {
        use std::io::Read;
        let (port, seen) = serve_once(|stream| {
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap();
            String::from_utf8_lossy(&buf[..n]).to_string()
        });
        let target = "http://panflow-proxy-test.invalid/api/ping";

        // 不在作用域内：直连，目标域名不可解析，请求必须失败（证明没有被代理）。
        let direct =
            crate::http::client::run_http_request("GET", target, &[], None, "t", 3, "x").await;
        assert!(direct.is_err(), "直连不应成功");

        let url = parse_proxy_url(&format!("http://127.0.0.1:{port}")).unwrap();
        let value = with_network(NetworkConfig::proxy("p-http", url), async {
            crate::http::client::run_http_request("GET", target, &[], None, "t", 5, "x").await
        })
        .await
        .expect("经代理的请求应成功");
        assert_eq!(serde_json::json!({"ok": true}), value);

        let request = seen.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            request.starts_with("GET http://panflow-proxy-test.invalid/api/ping HTTP/1.1"),
            "代理应收到绝对地址的请求行，实际：{request}"
        );
    }

    #[tokio::test]
    async fn socks5h_proxy_receives_the_target_host() {
        use std::io::Read;
        use std::io::Write;
        let (port, seen) = serve_once(|stream| {
            // SOCKS5 握手：问候 → 选择「无认证」。
            let mut greeting = [0u8; 3];
            stream.read_exact(&mut greeting).unwrap();
            stream.write_all(&[0x05, 0x00]).unwrap();
            // 连接请求：VER CMD RSV ATYP(域名=3) LEN HOST PORT。
            let mut head = [0u8; 5];
            stream.read_exact(&mut head).unwrap();
            let mut host = vec![0u8; head[4] as usize];
            stream.read_exact(&mut host).unwrap();
            let mut port_bytes = [0u8; 2];
            stream.read_exact(&mut port_bytes).unwrap();
            let target = format!(
                "{}:{}",
                String::from_utf8_lossy(&host),
                u16::from_be_bytes(port_bytes)
            );
            // 回复成功，随后读掉客户端发来的 HTTP 请求再由 serve_once 回响应。
            stream
                .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .unwrap();
            let mut request = [0u8; 2048];
            let _ = stream.read(&mut request).unwrap();
            target
        });
        let url = parse_proxy_url(&format!("socks5h://127.0.0.1:{port}")).unwrap();
        let value = with_network(NetworkConfig::proxy("p-socks", url), async {
            crate::http::client::run_http_request(
                "GET",
                "http://panflow-socks-test.invalid:8123/x",
                &[],
                None,
                "t",
                5,
                "x",
            )
            .await
        })
        .await
        .expect("经 SOCKS5 代理的请求应成功");
        assert_eq!(serde_json::json!({"ok": true}), value);
        assert_eq!(
            "panflow-socks-test.invalid:8123",
            seen.recv_timeout(Duration::from_secs(5)).unwrap()
        );
    }

    #[tokio::test]
    async fn active_client_uses_global_cache_only_for_proxies() {
        // 用独占的地址，避免与其他测试共享全局缓存时互相干扰。
        let url = "http://127.0.0.1:59996";
        assert!(!global_cache_has(url));
        active_client().unwrap();
        assert!(!global_cache_has(url));
        with_network(NetworkConfig::proxy("p", url), async {
            active_client().unwrap();
        })
        .await;
        assert!(global_cache_has(url));
    }
}
