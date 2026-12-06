//! port-of: main/services/mcp-fetch-policy.test.ts

use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_mcp::fetch_policy::{
    DnsLookup, FetchBody, FetchHeaders, FetchRequest, FetchResponse, FetchSend, McpConnectGuard, McpFetch,
    McpFetchPolicy, McpFetchPolicyOptions, RedirectMode, SystemFetch,
};
use aiden_mcp::http_transport::McpHttpTransport;
use aiden_mcp::rpc::{AbortSignal, McpClient, McpError, McpFuture, Transport, TransportListener};
use futures_util::future::BoxFuture;

const SERVICE_URL: &str = "https://service.example/mcp";

#[derive(Clone)]
struct RecordedCall {
    url: String,
    headers: FetchHeaders,
    redirect: RedirectMode,
}

struct FakeFetch {
    handler: Arc<dyn Fn(FetchSend) -> BoxFuture<'static, Result<FetchResponse, McpError>> + Send + Sync>,
    calls: Arc<Mutex<Vec<RecordedCall>>>,
}

impl std::fmt::Debug for FakeFetch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FakeFetch").finish_non_exhaustive()
    }
}

impl McpFetch for FakeFetch {
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(RecordedCall {
            url: request.url.clone(),
            headers: request.headers.clone(),
            redirect: request.redirect,
        });
        (self.handler)(request)
    }
}

fn fake(
    handler: impl Fn(FetchSend) -> BoxFuture<'static, Result<FetchResponse, McpError>> + Send + Sync + 'static,
) -> (Arc<FakeFetch>, Arc<Mutex<Vec<RecordedCall>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    (Arc::new(FakeFetch { handler: Arc::new(handler), calls: calls.clone() }), calls)
}

fn policy_for(inner: Arc<dyn McpFetch>) -> Arc<McpFetchPolicy> {
    McpFetchPolicy::new(McpFetchPolicyOptions::new(SERVICE_URL, inner)).expect("policy")
}

fn json_response(value: Value) -> FetchResponse {
    let mut response = FetchResponse::bytes(200, aiden_json::to_string(&value).into_bytes());
    response.headers.set("content-type", "application/json");
    response
}

fn error_message(result: Result<FetchResponse, McpError>) -> String {
    result.expect_err("fetch rejects").to_string()
}

/// Records every delivered JSON-RPC message.
struct RecordingListener {
    messages: Arc<Mutex<Vec<Value>>>,
}

impl TransportListener for RecordingListener {
    fn message(&self, message: Value) {
        self.messages.lock().unwrap_or_else(PoisonError::into_inner).push(message);
    }

    fn error(&self, _error: McpError) {}

    fn closed(&self) {}
}

/// ts: real discovery and exchange isolate service headers and preserve OAuth
#[tokio::test]
async fn real_discovery_and_exchange_isolate_service_headers_and_preserve_oauth() {
    let calls: Arc<Mutex<Vec<RecordedCall>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = calls.clone();
    let (fetch, _) = fake(move |request| {
        recorded.lock().unwrap_or_else(PoisonError::into_inner).push(RecordedCall {
            url: request.url.clone(),
            headers: request.headers.clone(),
            redirect: request.redirect,
        });
        record_oauth_exchange(request)
    });
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.service_headers = FetchHeaders::from_pairs([("X-Service-Key", "synthetic-marker")]);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let transport = McpHttpTransport::new(SERVICE_URL, policy.clone());
    let messages = Arc::new(Mutex::new(Vec::new()));
    transport.set_listener(Arc::new(RecordingListener { messages: messages.clone() }));
    let client = Arc::new(McpClient::new("test", "1"));
    let error = client.connect(transport.clone()).await.expect_err("authorization required");
    assert_eq!(error.class_name(), "McpAuthRequiredError");
    assert!(transport.authorization_required());
    // Connect already closed the transport; the exchange is a fresh phase through the same
    // fetch policy.
    let protected = policy
        .call(FetchRequest::get("https://service.example/.well-known/oauth-protected-resource"))
        .await
        .expect("protected resource metadata");
    assert_eq!(
        aiden_json::parse(&protected.text().await.expect("body")).expect("json"),
        json!({ "resource": SERVICE_URL, "authorization_servers": ["https://auth.example"] })
    );
    let issuer = policy
        .call(FetchRequest::get("https://auth.example/.well-known/oauth-authorization-server"))
        .await
        .expect("issuer metadata");
    let issuer: Value = aiden_json::parse(&issuer.text().await.expect("body")).expect("json");
    assert_eq!(issuer.get("issuer").and_then(Value::as_str), Some("https://auth.example"));
    let mut request = FetchRequest::post(
        "https://auth.example/token",
        "grant_type=authorization_code&code=test-code".as_bytes().to_vec(),
    );
    request.headers.set("content-type", "application/x-www-form-urlencoded");
    let token = policy.call(request).await.expect("token exchange");
    let token: Value = aiden_json::parse(&token.text().await.expect("body")).expect("json");
    assert_eq!(token.get("access_token").and_then(Value::as_str), Some("test-oauth-token"));
    let calls = calls.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(calls.iter().any(|call| call.url == "https://auth.example/token"));
    assert!(calls.iter().any(|call| call.url.contains("auth.example/.well-known")));
    for call in calls.iter() {
        if call.url.starts_with("https://service.example/") {
            assert_eq!(call.headers.get("x-service-key"), Some("synthetic-marker"), "{}", call.url);
        } else {
            assert_eq!(call.headers.get("x-service-key"), None, "{}", call.url);
        }
    }
}

fn record_oauth_exchange(request: FetchSend) -> BoxFuture<'static, Result<FetchResponse, McpError>> {
    Box::pin(async move {
        if request.url == SERVICE_URL {
            assert_eq!(request.headers.get("x-service-key"), Some("synthetic-marker"));
            return Ok(FetchResponse {
                status: 401,
                status_text: "Unauthorized".to_owned(),
                headers: FetchHeaders::from_pairs([(
                    "www-authenticate",
                    "Bearer resource_metadata=\"https://service.example/.well-known/oauth-protected-resource\"",
                )]),
                body: None,
            });
        }
        if request.url.contains("oauth-protected-resource") {
            return Ok(json_response(json!({
                "resource": SERVICE_URL,
                "authorization_servers": ["https://auth.example"],
            })));
        }
        assert_eq!(request.headers.get("x-service-key"), None, "{}", request.url);
        if request.url == "https://auth.example/token" {
            return Ok(json_response(json!({ "access_token": "test-oauth-token", "token_type": "Bearer" })));
        }
        Ok(json_response(json!({
            "issuer": "https://auth.example",
            "authorization_endpoint": "https://auth.example/authorize",
            "token_endpoint": "https://auth.example/token",
            "response_types_supported": ["code"],
            "code_challenge_methods_supported": ["S256"],
        })))
    })
}

/// ts: origin matching and case-insensitive client headers take precedence, also for Request inputs
#[tokio::test]
async fn origin_matching_and_case_insensitive_client_headers_take_precedence_also_for_request_inputs() {
    let (fetch, calls) = fake(|_| Box::pin(async { Ok(json_response(json!({}))) }));
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.service_headers = FetchHeaders::from_pairs([("Authorization", "configured"), ("X-Key", "marker")]);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let mut service_request = FetchRequest::get(SERVICE_URL);
    service_request.headers.set("authorization", "Bearer oauth");
    policy.call(service_request).await.expect("service call").text().await.expect("body");
    let mut token_request = FetchRequest::get("https://service.example:444/token");
    token_request.headers.set("Authorization", "Basic client");
    policy.call(token_request).await.expect("token call").text().await.expect("body");
    let calls = calls.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(calls[0].headers.get("authorization"), Some("Bearer oauth"));
    assert_eq!(calls[0].headers.get("x-key"), Some("marker"));
    assert_eq!(calls[1].headers.get("x-key"), None);
    assert_eq!(calls[1].headers.get("authorization"), Some("Basic client"));
}

/// A loopback HTTP server that answers every request through `respond`.
fn serve(respond: impl Fn(&str, &[u8]) -> Vec<u8> + Send + Sync + 'static) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            counter.fetch_add(1, Ordering::SeqCst);
            let request = read_request(&mut stream);
            let response = respond(&request.0, &request.1);
            stream.write_all(&response).ok();
            stream.flush().ok();
        }
    });
    (format!("http://127.0.0.1:{port}"), calls)
}

fn read_request(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(read) = stream.read(&mut chunk) {
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buffer[..end]).to_string();
            let length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            let body_start = end + 4;
            while buffer.len() < body_start + length {
                let Ok(read) = stream.read(&mut chunk) else { break };
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
            }
            return (head, buffer[body_start..].to_vec());
        }
    }
    (String::new(), Vec::new())
}

fn response(status: &str, headers: &[(&str, &str)], body: &str) -> Vec<u8> {
    let mut text = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n", body.len());
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str("\r\n");
    text.push_str(body);
    text.into_bytes()
}

/// ts: configured credentials never follow a real cross-origin HTTP redirect
#[tokio::test]
async fn configured_credentials_never_follow_a_real_cross_origin_http_redirect() {
    let (destination, destination_calls) = serve(|_, _| response("200 OK", &[], "unexpected"));
    let destination_port = destination.rsplit(':').next().expect("port").to_owned();
    let (source, _) = serve(move |_, _| {
        let location = format!("http://127.0.0.1:{destination_port}/token");
        response("302 Found", &[("location", &location)], "")
    });
    let url = format!("{source}/mcp");
    let mut options = McpFetchPolicyOptions::new(&url, SystemFetch::new());
    options.service_headers = FetchHeaders::from_pairs([("X-Key", "marker")]);
    let policy = McpFetchPolicy::new(options).expect("policy");
    // A GET (discovery) reads the redirect as "not here"; a POST refuses it.
    let response = policy.call(FetchRequest::get(&url)).await.expect("GET");
    assert_eq!(response.status, 404);
    let mut post = FetchRequest::post(&url, br#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#.to_vec());
    post.headers.set("content-type", "application/json");
    assert!(policy.call(post).await.is_err());
    assert_eq!(destination_calls.load(Ordering::SeqCst), 0);
}

fn hops_handler(
    count: usize,
    final_location: &'static str,
) -> impl Fn(FetchSend) -> BoxFuture<'static, Result<FetchResponse, McpError>> + Send + Sync + 'static {
    move |request| {
        Box::pin(async move {
            let url = url::Url::parse(&request.url).expect("url");
            let hop: usize = url
                .query_pairs()
                .find(|(name, _)| name == "hop")
                .and_then(|(_, value)| value.parse().ok())
                .unwrap_or(0);
            if hop < count {
                let mut response = FetchResponse::empty(307);
                let location = if hop + 1 == count {
                    final_location.to_owned()
                } else {
                    format!("/.well-known/oauth-protected-resource?hop={}", hop + 1)
                };
                response.headers.set("location", location);
                return Ok(response);
            }
            Ok(json_response(json!({ "resource": SERVICE_URL })))
        })
    }
}

/// ts: OAuth metadata follows a few same-origin redirects without credentials and treats other origins as a miss
#[tokio::test]
async fn oauth_metadata_follows_a_few_same_origin_redirects_without_credentials_and_treats_other_origins_as_a_miss() {
    let (fetch, calls) = fake(hops_handler(2, "/moved?hop=9"));
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.service_headers = FetchHeaders::from_pairs([("X-Service-Key", "marker")]);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let mut request = FetchRequest::get("https://service.example/.well-known/oauth-protected-resource");
    request.headers.set("Authorization", "Bearer service");
    request.headers.set("MCP-Protocol-Version", "2025-11-25");
    let response = policy.call(request).await.expect("followed");
    assert_eq!(
        aiden_json::parse(&response.text().await.expect("body")).expect("json"),
        json!({ "resource": SERVICE_URL })
    );
    {
        let calls = calls.lock().unwrap_or_else(PoisonError::into_inner);
        let paths: Vec<String> =
            calls.iter().map(|call| url::Url::parse(&call.url).expect("url").path().to_owned()).collect();
        assert_eq!(
            paths,
            vec![
                "/.well-known/oauth-protected-resource".to_owned(),
                "/.well-known/oauth-protected-resource".to_owned(),
                "/moved".to_owned(),
            ]
        );
        assert_eq!(calls[0].headers.get("x-service-key"), Some("marker"));
        for hop in calls.iter().skip(1) {
            assert_eq!(hop.headers.get("x-service-key"), None);
            assert_eq!(hop.headers.get("authorization"), None);
            assert_eq!(hop.headers.get("mcp-protocol-version"), Some("2025-11-25"));
        }
        assert!(calls.iter().all(|call| call.redirect == RedirectMode::Manual));
    }
    // Another origin is never asked: discovery sees a miss and tries its next candidate.
    calls.lock().unwrap_or_else(PoisonError::into_inner).clear();
    let (off_fetch, off_calls) = fake(hops_handler(1, "https://elsewhere.example/prm"));
    let off_policy = policy_for(off_fetch);
    let response = off_policy
        .call(FetchRequest::get("https://service.example/.well-known/oauth-protected-resource"))
        .await
        .expect("off-origin");
    assert_eq!(response.status, 404);
    assert!(
        off_calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .all(|call| call.url.starts_with("https://service.example"))
    );
    let (too_many, _) = fake(hops_handler(4, "/moved"));
    let too_many = policy_for(too_many);
    let error = error_message(
        too_many.call(FetchRequest::get("https://service.example/.well-known/oauth-protected-resource")).await,
    );
    assert!(error.contains("redirected more than 3 times"), "{error}");
    // Token and MCP requests never follow a redirect.
    let (fetch, token_calls) = fake(|_| Box::pin(async { Ok(json_response(json!({}))) }));
    let policy = policy_for(fetch);
    let mut token =
        FetchRequest::post("https://auth.example/token", "grant_type=authorization_code".as_bytes().to_vec());
    token.headers.set("content-type", "application/x-www-form-urlencoded");
    policy.call(token).await.expect("token").text().await.expect("body");
    assert_eq!(
        token_calls.lock().unwrap_or_else(PoisonError::into_inner).last().map(|call| call.redirect),
        Some(RedirectMode::Error)
    );
}

/// ts: network failures name the host and the real cause
#[tokio::test]
async fn network_failures_name_the_host_and_the_real_cause() {
    let unreachable = McpError::io("fetch failed")
        .with_class("TypeError")
        .with_cause(McpError::io("getaddrinfo ENOTFOUND auth.example").with_errno("ENOTFOUND"));
    let (fetch, _) = fake(move |_| {
        let unreachable = unreachable.clone();
        Box::pin(async move { Err(unreachable) })
    });
    let policy = policy_for(fetch);
    let error = error_message(
        policy.call(FetchRequest::get("https://auth.example/.well-known/oauth-authorization-server")).await,
    );
    assert!(error.starts_with("Could not reach auth.example: ENOTFOUND"), "{error}");
    let redirected =
        McpError::io("fetch failed").with_class("TypeError").with_cause(McpError::io("unexpected redirect"));
    let (fetch, _) = fake(move |_| {
        let redirected = redirected.clone();
        Box::pin(async move { Err(redirected) })
    });
    let policy = policy_for(fetch);
    let mut request = FetchRequest::post(
        "https://auth.example/token",
        "grant_type=refresh_token&refresh_token=r".as_bytes().to_vec(),
    );
    request.headers.set("content-type", "application/x-www-form-urlencoded");
    let error = error_message(policy.call(request).await);
    assert!(error.contains("Could not reach auth.example: it answered with a redirect"), "{error}");
}

/// ts: OAuth ${phase} request aborts at its own deadline
#[tokio::test]
async fn oauth_discovery_request_aborts_at_its_own_deadline() {
    for phase in ["discovery", "registration", "token", "refresh"] {
        let aborted = Arc::new(AtomicBool::new(false));
        let flag = aborted.clone();
        let (fetch, _) = fake(move |request| {
            let flag = flag.clone();
            Box::pin(async move {
                let signal = request.signal.clone();
                let observer = flag.clone();
                let watcher = signal.clone();
                tokio::spawn(async move {
                    let _ = watcher.cancelled().await;
                    observer.store(true, Ordering::SeqCst);
                });
                Err(signal.cancelled().await)
            })
        });
        let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
        options.oauth_timeout_ms = Some(10);
        let policy = McpFetchPolicy::new(options).expect("policy");
        let error = error_message(policy.call(FetchRequest::get(format!("https://auth.example/{phase}"))).await);
        assert!(error.contains("timed out"), "{phase}: {error}");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(aborted.load(Ordering::SeqCst), "{phase}");
    }
}

struct StalledBody {
    cancelled: Arc<AtomicBool>,
}

impl FetchBody for StalledBody {
    fn next_chunk<'a>(&'a self) -> McpFuture<'a, Result<Option<Vec<u8>>, McpError>> {
        Box::pin(std::future::pending())
    }

    fn cancel(&self, _reason: McpError) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

/// ts: OAuth deadline includes a stalled body, while an idle MCP SSE connection stays open
#[tokio::test]
async fn oauth_deadline_includes_a_stalled_body_while_an_idle_mcp_sse_connection_stays_open() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let body_cancelled = cancelled.clone();
    let (fetch, _) = fake(move |request| {
        let cancelled = body_cancelled.clone();
        Box::pin(async move {
            let content_type = if request.url == SERVICE_URL { "text/event-stream" } else { "application/json" };
            Ok(FetchResponse {
                status: 200,
                status_text: "OK".to_owned(),
                headers: FetchHeaders::from_pairs([("content-type", content_type)]),
                body: Some(Arc::new(StalledBody { cancelled })),
            })
        })
    });
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.oauth_timeout_ms = Some(10);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let response = policy.call(FetchRequest::get("https://auth.example/token")).await.expect("response");
    assert!(response.text().await.expect_err("timed out").to_string().contains("timed out"));
    let mut request = FetchRequest::get(SERVICE_URL);
    request.headers.set("accept", "text/event-stream");
    let response = policy.call(request).await.expect("sse");
    let body = response.body.expect("body");
    assert!(tokio::time::timeout(Duration::from_millis(25), body.next_chunk()).await.is_err());
    body.cancel(McpError::io("caller stopped"));
    assert!(cancelled.load(Ordering::SeqCst));
}

/// ts: owner cancellation wins and transport close aborts in-flight OAuth requests
#[tokio::test]
async fn owner_cancellation_wins_and_transport_close_aborts_in_flight_oauth_requests() {
    let (fetch, _) = fake(|request| {
        Box::pin(async move {
            let signal = request.signal.clone();
            Err(signal.cancelled().await)
        })
    });
    let owner = AbortSignal::new();
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.signal = Some(owner.clone());
    options.oauth_timeout_ms = Some(1_000);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let pending = {
        let policy = policy.clone();
        tokio::spawn(async move { policy.call(FetchRequest::get("https://auth.example/token")).await })
    };
    tokio::task::yield_now().await;
    owner.abort(McpError::io("owner changed"));
    let error = error_message(pending.await.expect("task"));
    assert!(error.contains("owner changed"), "{error}");
    let error = error_message(policy.call(FetchRequest::get("https://auth.example/token")).await);
    assert!(error.contains("owner changed"), "{error}");
}

struct ChunkStream {
    chunks: Mutex<Vec<Vec<u8>>>,
    cancelled: Arc<AtomicBool>,
}

impl FetchBody for ChunkStream {
    fn next_chunk<'a>(&'a self) -> McpFuture<'a, Result<Option<Vec<u8>>, McpError>> {
        Box::pin(async move {
            let chunk = {
                let mut chunks = self.chunks.lock().unwrap_or_else(PoisonError::into_inner);
                if chunks.is_empty() { None } else { Some(chunks.remove(0)) }
            };
            Ok(chunk)
        })
    }

    fn cancel(&self, _reason: McpError) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

fn streamed(chunks: Vec<String>, content_type: &str, cancelled: Arc<AtomicBool>) -> FetchResponse {
    FetchResponse {
        status: 200,
        status_text: "OK".to_owned(),
        headers: FetchHeaders::from_pairs([("content-type", content_type)]),
        body: Some(Arc::new(ChunkStream {
            chunks: Mutex::new(chunks.into_iter().map(String::into_bytes).collect()),
            cancelled,
        })),
    }
}

/// ts: finite bodies are bounded without Content-Length and oversized declarations are cancelled
#[tokio::test]
async fn finite_bodies_are_bounded_without_content_length_and_oversized_declarations_are_cancelled() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let body_cancelled = cancelled.clone();
    let (fetch, _) = fake(move |_| {
        let cancelled = body_cancelled.clone();
        Box::pin(async move { Ok(streamed(vec!["x".repeat(12), "y".repeat(12)], "application/json", cancelled)) })
    });
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.maximum_bytes = Some(16);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let response = policy.call(FetchRequest::get(SERVICE_URL)).await.expect("response");
    assert!(response.text().await.expect_err("oversized").to_string().contains("transport limit"));
    assert!(cancelled.load(Ordering::SeqCst));
    let (fetch, _) =
        fake(|_| Box::pin(async move { Ok(FetchResponse::bytes(200, b"x".to_vec()).header("content-length", "17")) }));
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.maximum_bytes = Some(16);
    let policy = McpFetchPolicy::new(options).expect("policy");
    assert!(error_message(policy.call(FetchRequest::get(SERVICE_URL)).await).contains("transport limit"));
}

/// ts: SSE bounds span chunks and lines but reset between events, including split CRLF
#[tokio::test]
async fn sse_bounds_span_chunks_and_lines_but_reset_between_events_including_split_crlf() {
    for separator in ["\n\n", "\r\n\r\n", "\r\r"] {
        let events: String = (0..30).map(|_| format!("data: a{separator}")).collect();
        let (fetch, _) = fake({
            let events = events.clone();
            move |_| {
                let events = events.clone();
                Box::pin(async move {
                    Ok(streamed(vec![events.clone()], "text/event-stream", Arc::new(AtomicBool::new(false))))
                })
            }
        });
        let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
        options.maximum_bytes = Some(16);
        let policy = McpFetchPolicy::new(options).expect("policy");
        let mut request = FetchRequest::get(SERVICE_URL);
        request.headers.set("accept", "text/event-stream");
        let response = policy.call(request).await.expect("sse");
        assert_eq!(response.text().await.expect("events"), events);
    }
    let (fetch, _) = fake(|_| {
        Box::pin(async move {
            Ok(streamed(
                vec!["data: ab\n".to_owned(), "data: cd\n".to_owned(), "data: ef\n\n".to_owned()],
                "text/event-stream",
                Arc::new(AtomicBool::new(false)),
            ))
        })
    });
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.maximum_bytes = Some(16);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let mut request = FetchRequest::get(SERVICE_URL);
    request.headers.set("accept", "text/event-stream");
    let response = policy.call(request).await.expect("sse");
    assert!(response.text().await.expect_err("oversized").to_string().contains("transport limit"));
}

/// ts: stale connections fail before dispatch
#[tokio::test]
async fn stale_connections_fail_before_dispatch() {
    let (fetch, calls) = fake(|_| Box::pin(async { Ok(json_response(json!({}))) }));
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.is_current = Some(Arc::new(|| false));
    let policy = McpFetchPolicy::new(options).expect("policy");
    assert!(error_message(policy.call(FetchRequest::get(SERVICE_URL)).await).contains("no longer current"));
    assert!(calls.lock().unwrap_or_else(PoisonError::into_inner).is_empty());
}

/// ts: OAuth JSON cannot evade aggregate bounds by advertising SSE and inserting blank lines
#[tokio::test]
async fn oauth_json_cannot_evade_aggregate_bounds_by_advertising_sse_and_inserting_blank_lines() {
    let padding = format!("{}{}", "\n\n".repeat(1000), "{}");
    let (fetch, _) = fake(move |_| {
        let padding = padding.clone();
        Box::pin(
            async move { Ok(streamed(vec![padding.clone()], "text/event-stream", Arc::new(AtomicBool::new(false)))) },
        )
    });
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.maximum_bytes = Some(16);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let response = policy.call(FetchRequest::get("https://auth.example/token")).await.expect("response");
    assert!(response.text().await.expect_err("oversized").to_string().contains("transport limit"));
}

/// ts: same-path OAuth form POST has a deadline even when token and MCP endpoints coincide
#[tokio::test]
async fn same_path_oauth_form_post_has_a_deadline_even_when_token_and_mcp_endpoints_coincide() {
    let (fetch, _) = fake(|request| {
        Box::pin(async move {
            let signal = request.signal.clone();
            Err(signal.cancelled().await)
        })
    });
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.oauth_timeout_ms = Some(10);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let mut request = FetchRequest::post(
        format!("{SERVICE_URL}?operation=token"),
        "grant_type=authorization_code&code=synthetic".as_bytes().to_vec(),
    );
    request.headers.set("content-type", "application/x-www-form-urlencoded");
    let error = error_message(policy.call(request).await);
    assert!(error.contains("authorization request timed out"), "{error}");
}

/// ts: MCP JSON errors advertised as SSE still have a cumulative body bound
#[tokio::test]
async fn mcp_json_errors_advertised_as_sse_still_have_a_cumulative_body_bound() {
    let body = format!("{}{}", "\n\n".repeat(1000), "{}");
    let (fetch, _) = fake(move |_| {
        let body = body.clone();
        Box::pin(async move {
            let mut response = streamed(vec![body.clone()], "text/event-stream", Arc::new(AtomicBool::new(false)));
            response.status = 400;
            Ok(response)
        })
    });
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.maximum_bytes = Some(16);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let mut request = FetchRequest::get(SERVICE_URL);
    request.headers.set("accept", "text/event-stream");
    let response = policy.call(request).await.expect("response");
    assert!(response.text().await.expect_err("oversized").to_string().contains("transport limit"));
}

/// ts: real metadata discovery keeps its deadline despite MCP-Protocol-Version headers
#[tokio::test]
async fn real_metadata_discovery_keeps_its_deadline_despite_mcp_protocol_version_headers() {
    for target in ["https://auth.example", "https://service.example/.well-known/oauth-protected-resource"] {
        let saw_header = Arc::new(AtomicBool::new(false));
        let flag = saw_header.clone();
        let (fetch, _) = fake(move |request| {
            let flag = flag.clone();
            Box::pin(async move {
                flag.store(request.headers.has("mcp-protocol-version"), Ordering::SeqCst);
                let signal = request.signal.clone();
                Err(signal.cancelled().await)
            })
        });
        let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
        options.oauth_timeout_ms = Some(10);
        let policy = McpFetchPolicy::new(options).expect("policy");
        let mut request = FetchRequest::get(target);
        request.headers.set("mcp-protocol-version", "2025-11-25");
        let error = error_message(policy.call(request).await);
        assert!(error.contains("authorization request timed out"), "{target}: {error}");
        assert!(saw_header.load(Ordering::SeqCst), "{target}");
    }
}

/// ts: MCP RPC retains its request deadline instead of the shorter OAuth timeout
#[tokio::test]
async fn mcp_rpc_retains_its_request_deadline_instead_of_the_shorter_oauth_timeout() {
    let (fetch, _) = fake(|_| {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            Ok(json_response(json!({ "ok": true })))
        })
    });
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.oauth_timeout_ms = Some(10);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let mut request = FetchRequest::post(SERVICE_URL, br#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#.to_vec());
    request.headers.set("mcp-protocol-version", "2025-11-25");
    request.headers.set("content-type", "application/json; charset=utf-8");
    let response = policy.call(request).await.expect("mcp request");
    assert_eq!(aiden_json::parse(&response.text().await.expect("body")).expect("json"), json!({ "ok": true }));
}

/// ts: initialize JSON-RPC without a protocol header retains the request deadline
#[tokio::test]
async fn initialize_json_rpc_without_a_protocol_header_retains_the_request_deadline() {
    let (fetch, _) = fake(|_| {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            Ok(json_response(json!({ "jsonrpc": "2.0", "id": 1, "result": {} })))
        })
    });
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.oauth_timeout_ms = Some(10);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let mut request =
        FetchRequest::post(SERVICE_URL, br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#.to_vec());
    request.headers.set("content-type", "application/json");
    let response = policy.call(request).await.expect("initialize");
    assert_eq!(response.status, 200);
}

/// ts: same-origin OAuth registration JSON still receives the authorization deadline
#[tokio::test]
async fn same_origin_oauth_registration_json_still_receives_the_authorization_deadline() {
    let (fetch, _) = fake(|request| {
        Box::pin(async move {
            let signal = request.signal.clone();
            Err(signal.cancelled().await)
        })
    });
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.oauth_timeout_ms = Some(10);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let mut request = FetchRequest::post(SERVICE_URL, br#"{"redirect_uris":["http://127.0.0.1/callback"]}"#.to_vec());
    request.headers.set("content-type", "application/json");
    let error = error_message(policy.call(request).await);
    assert!(error.contains("authorization request timed out"), "{error}");
}

/// ts: real authorization metadata body cannot stall after headers arrive
#[tokio::test]
async fn real_authorization_metadata_body_cannot_stall_after_headers_arrive() {
    let (fetch, _) = fake(|_| {
        Box::pin(async move {
            Ok(FetchResponse {
                status: 200,
                status_text: "OK".to_owned(),
                headers: FetchHeaders::from_pairs([("content-type", "application/json")]),
                body: Some(Arc::new(StalledBody { cancelled: Arc::new(AtomicBool::new(false)) })),
            })
        })
    });
    let mut options = McpFetchPolicyOptions::new(SERVICE_URL, fetch);
    options.oauth_timeout_ms = Some(10);
    let policy = McpFetchPolicy::new(options).expect("policy");
    let response = policy
        .call(FetchRequest::get("https://auth.example/.well-known/oauth-authorization-server"))
        .await
        .expect("response");
    assert!(response.text().await.expect_err("timed out").to_string().contains("timed out"));
}

/// A lookup with fixed answers (`dns.lookup` stub).
struct FixedLookup(Vec<IpAddr>);

impl DnsLookup for FixedLookup {
    fn lookup(&self, _host: &str) -> std::io::Result<Vec<IpAddr>> {
        Ok(self.0.clone())
    }
}

struct RefusedConnect;

impl McpConnectGuard for RefusedConnect {
    fn check(&self, _url: &str) -> Result<(), McpError> {
        Err(McpError::io("fetch failed")
            .with_class("TypeError")
            .with_cause(McpError::io("connect ENETUNREACH").with_errno("ENETUNREACH")))
    }
}

/// ts: synchronous ENETUNREACH in pinned socket connect rejects cleanly without uncaughtException
#[tokio::test]
async fn synchronous_enetunreach_in_pinned_socket_connect_rejects_cleanly_without_uncaught_exception() {
    let single: Vec<IpAddr> = vec!["75.2.60.5".parse().expect("ipv4")];
    let dual: Vec<IpAddr> = vec!["2606:4700:4700::1111".parse().expect("ipv6"), "75.2.60.5".parse().expect("ipv4")];
    let cases = [
        ("http://remote-mcp.example/mcp", single.clone(), true),
        ("http://remote-mcp.example/mcp", dual.clone(), true),
        ("https://remote-mcp.example/mcp", single, false),
        ("https://remote-mcp.example/mcp", dual, false),
    ];
    for (target, addresses, sse) in cases {
        let mut options = McpFetchPolicyOptions::new(target, SystemFetch::guarded(Arc::new(RefusedConnect)));
        options.lookup = Some(Arc::new(FixedLookup(addresses)));
        let policy = McpFetchPolicy::new(options).expect("policy");
        let mut request = FetchRequest::get(target);
        if sse {
            request.headers.set("accept", "text/event-stream");
        }
        let error = policy.call(request).await.expect_err("connect fails");
        assert!(error.to_string().starts_with("Could not reach remote-mcp.example: ENETUNREACH"), "{}", error);
        let inner = error.cause().expect("cause");
        assert_eq!(inner.class_name(), "TypeError");
        assert_eq!(inner.message(), "fetch failed");
        let root = inner.cause().expect("root cause");
        assert_eq!(root.errno(), Some("ENETUNREACH"));
    }
}
