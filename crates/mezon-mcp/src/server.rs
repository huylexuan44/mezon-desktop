use crate::http_server::HttpMcpService;
use crate::protocol::{McpStartResult, McpStatus, mcp_url};
use crate::state;
use crate::tools::McpBackend;
use anyhow::Context as _;
use axum::extract::State;
use axum::http::header::{AUTHORIZATION, ORIGIN};
use axum::http::{HeaderMap, Request, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::Response;
use futures::channel::mpsc::UnboundedSender;
use mezon_client::AppApi;
use rmcp::transport::{
    StreamableHttpServerConfig,
    streamable_http_server::{session::local::LocalSessionManager, tower::StreamableHttpService},
};
use serde_json::Value;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

struct ControllerInner {
    api: Option<Arc<AppApi>>,
    ui_tx: Option<UnboundedSender<crate::command::McpCommand>>,
    status: McpStatus,
    cancel: Option<CancellationToken>,
    server_task: Option<tokio::task::JoinHandle<()>>,
}

pub struct McpController {
    inner: Arc<Mutex<ControllerInner>>,
    preferred_port: AtomicU16,
}

impl McpController {
    pub fn new() -> Self {
        Self {
            preferred_port: AtomicU16::new(0),
            inner: Arc::new(Mutex::new(ControllerInner {
                api: None,
                ui_tx: None,
                status: McpStatus::stopped(),
                cancel: None,
                server_task: None,
            })),
        }
    }

    pub async fn status(&self) -> McpStatus {
        self.inner.lock().await.status.clone()
    }

    pub fn set_preferred_port(&self, port: u16) {
        self.preferred_port.store(port, Ordering::Relaxed);
    }

    pub async fn set_backend(
        &self,
        api: Arc<AppApi>,
        ui_tx: UnboundedSender<crate::command::McpCommand>,
    ) {
        let mut inner = self.inner.lock().await;
        inner.api = Some(api);
        inner.ui_tx = Some(ui_tx);
    }

    pub async fn start(
        &self,
        read_only: bool,
        port: Option<u16>,
    ) -> anyhow::Result<McpStartResult> {
        let mut inner = self.inner.lock().await;
        if inner.status.running {
            anyhow::bail!("MCP server is already running");
        }
        let api = inner
            .api
            .clone()
            .ok_or_else(|| anyhow::anyhow!("MCP backend is not initialized"))?;
        let ui_tx = inner.ui_tx.clone();
        let backend = McpBackend::new(api, ui_tx, read_only);

        let token = state::load_or_create_token().context("Loading MCP auth token")?;
        let cancel = CancellationToken::new();
        let requested = port.unwrap_or_else(|| self.preferred_port.load(Ordering::Relaxed));
        let requested = (requested != 0).then_some(requested);
        let listener = bind_listener(requested).await?;
        let bound_port = listener
            .local_addr()
            .context("Reading MCP listener address")?
            .port();
        let url = mcp_url(bound_port, &token);

        let cancel_for_task = cancel.clone();
        let service = StreamableHttpService::new(
            move || Ok(HttpMcpService::new(backend.clone())),
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default()
                .with_sse_keep_alive(None)
                .with_cancellation_token(cancel.child_token()),
        );
        let router = apply_mcp_middleware(
            axum::Router::new().nest_service("/mcp", service),
            Arc::<str>::from(token),
        );
        let server_task = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    cancel_for_task.cancelled_owned().await;
                })
                .await
            {
                tracing::error!("MCP HTTP server exited with error: {e}");
            }
        });

        let status = McpStatus {
            running: true,
            port: Some(bound_port),
            read_only,
            url: Some(url.clone()),
        };
        if let Err(e) = state::write_state(&status) {
            tracing::warn!("Failed to persist MCP state: {e}");
        }

        inner.status = status;
        inner.cancel = Some(cancel);
        inner.server_task = Some(server_task);

        Ok(McpStartResult {
            port: bound_port,
            url,
            read_only,
        })
    }

    pub async fn stop(&self) -> anyhow::Result<()> {
        let mut inner = self.inner.lock().await;
        if !inner.status.running {
            return Ok(());
        }
        if let Some(cancel) = inner.cancel.take() {
            cancel.cancel();
        }
        if let Some(task) = inner.server_task.take() {
            task.abort();
            let _ = task.await;
        }
        inner.status = McpStatus::stopped();
        state::clear_state();
        Ok(())
    }

    pub async fn call_tool(&self, name: &str, arguments: Value) -> anyhow::Result<Value> {
        let inner = self.inner.lock().await;
        let api = inner
            .api
            .clone()
            .ok_or_else(|| anyhow::anyhow!("MCP backend is not initialized"))?;
        let backend = McpBackend::new(api, inner.ui_tx.clone(), inner.status.read_only);
        backend.call_tool(name, arguments).await
    }
}

async fn bind_listener(port: Option<u16>) -> anyhow::Result<tokio::net::TcpListener> {
    if let Some(port) = port {
        match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => return Ok(listener),
            Err(e) => tracing::warn!("MCP port {port} is unavailable ({e}); using a free port"),
        }
    }
    tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .context("Binding MCP HTTP listener")
}

fn apply_mcp_middleware(router: axum::Router, token: Arc<str>) -> axum::Router {
    router
        .layer(axum::middleware::from_fn_with_state(
            token,
            enforce_auth_token,
        ))
        .layer(axum::middleware::from_fn(enforce_local_origin))
}

async fn enforce_auth_token(
    State(expected): State<Arc<str>>,
    headers: HeaderMap,
    request: Request<axum::body::Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    if token_authorized(&headers, request.uri(), &expected) {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

fn token_authorized(headers: &HeaderMap, uri: &Uri, expected: &str) -> bool {
    if let Some(auth) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        let mut parts = auth.splitn(2, char::is_whitespace);
        if let (Some(scheme), Some(value)) = (parts.next(), parts.next())
            && scheme.eq_ignore_ascii_case("bearer")
        {
            let value = value.trim_start();
            if !value.is_empty() && constant_time_eq(value.as_bytes(), expected.as_bytes()) {
                return true;
            }
        }
    }

    if let Some(query) = uri.query() {
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            if key == "token" && constant_time_eq(value.as_bytes(), expected.as_bytes()) {
                return true;
            }
        }
    }

    false
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

async fn enforce_local_origin(
    headers: HeaderMap,
    request: Request<axum::body::Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    if !origin_allowed(&headers) {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(next.run(request).await)
}

fn origin_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let Ok(parsed) = url::Url::parse(origin) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|addr| addr.is_loopback())
}

impl Default for McpController {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{apply_mcp_middleware, bind_listener, origin_allowed};
    use axum::http::header::ORIGIN;
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    async fn send_mcp_request(addr: std::net::SocketAddr, request: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr)
            .await
            .expect("connect test server");
        stream
            .write_all(request.as_bytes())
            .await
            .expect("write request");
        let mut resp = String::new();
        stream
            .read_to_string(&mut resp)
            .await
            .expect("read response");
        resp
    }

    async fn spawn_test_router(token: &str) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let router = apply_mcp_middleware(
            axum::Router::new().route("/mcp", axum::routing::any(|| async { StatusCode::OK })),
            Arc::<str>::from(token),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind test listener");
        let addr = listener.local_addr().expect("local addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        (addr, server)
    }

    #[tokio::test]
    async fn a_named_port_is_honoured_so_the_url_does_not_move() {
        for attempt in 1..=5 {
            let listener = bind_listener(Some(0)).await.expect("bind any port");
            let port = listener.local_addr().expect("addr").port();
            drop(listener);

            let listener = bind_listener(Some(port)).await.expect("bind named port");
            let bound = listener.local_addr().expect("addr").port();
            if bound == port {
                return;
            }
            assert!(attempt < 5, "port {port} was taken on every attempt");
        }
    }

    #[tokio::test]
    async fn a_taken_port_falls_back_instead_of_leaving_the_app_without_a_server() {
        let held = bind_listener(Some(0)).await.expect("bind any port");
        let taken = held.local_addr().expect("addr").port();

        let listener = bind_listener(Some(taken)).await.expect("fall back");
        assert_ne!(listener.local_addr().expect("addr").port(), taken);
    }

    #[tokio::test]
    async fn mcp_router_rejects_unauthenticated_requests() {
        let (addr, server) = spawn_test_router("test-secret-token-0123456789abcdef").await;
        let resp = send_mcp_request(
            addr,
            "GET /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await;
        server.abort();
        assert!(resp.lines().next().unwrap_or("").contains("401"));
    }

    #[tokio::test]
    async fn mcp_router_rejects_wrong_token_in_header_and_query() {
        let (addr, server) = spawn_test_router("test-secret-token-0123456789abcdef").await;
        let bad_header = send_mcp_request(
            addr,
            "GET /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer wrong\r\nConnection: close\r\n\r\n",
        )
        .await;
        let bad_query = send_mcp_request(
            addr,
            "GET /mcp?token=wrong HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await;
        server.abort();
        assert!(bad_header.lines().next().unwrap_or("").contains("401"));
        assert!(bad_query.lines().next().unwrap_or("").contains("401"));
    }

    #[tokio::test]
    async fn mcp_router_accepts_bearer_header_and_query_token() {
        let token = "test-secret-token-0123456789abcdef";
        let (addr, server) = spawn_test_router(token).await;

        let req_header = format!(
            "GET /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        );
        let resp_header = send_mcp_request(addr, &req_header).await;
        assert!(resp_header.lines().next().unwrap_or("").contains("200"));

        let req_query = format!(
            "GET /mcp?token={token} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        );
        let resp_query = send_mcp_request(addr, &req_query).await;
        assert!(resp_query.lines().next().unwrap_or("").contains("200"));

        let resp_bad_origin = send_mcp_request(
            addr,
            &format!(
                "GET /mcp?token={token} HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(resp_bad_origin.lines().next().unwrap_or("").contains("403"));
        server.abort();
    }

    #[test]
    fn origin_allowed_preserves_local_origin_rules() {
        let mut headers = HeaderMap::new();
        assert!(origin_allowed(&headers));

        headers.insert(ORIGIN, HeaderValue::from_static("http://localhost:3000"));
        assert!(origin_allowed(&headers));

        headers.insert(ORIGIN, HeaderValue::from_static("http://127.0.0.1:8080"));
        assert!(origin_allowed(&headers));

        headers.insert(ORIGIN, HeaderValue::from_static("https://evil.example"));
        assert!(!origin_allowed(&headers));
    }
}
