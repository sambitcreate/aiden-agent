//! `streamSimple(model, context, options)`: sends a protocol's request over `ureq` on a worker
//! thread and streams the parsed events through an [`EventStream`]. A second thread reads the
//! body so an abort answers within one poll interval even while a read blocks.

use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::Duration;

use aiden_core::Clock;

use crate::api::{
    self, Authorizer, HttpRequest, ProtocolStream, anthropic_messages, azure_openai_responses, bedrock_converse_stream,
    google_generative_ai, google_vertex, mistral_conversations, openai_codex_responses, openai_completions,
    openai_responses, pi_messages,
};
use crate::error::RequestFailure;
use crate::event::{AbortHandle, AssistantMessageEvent, EventStream};
use crate::faux::FauxProvider;
use crate::provider_requests;
use crate::types::{
    API_ANTHROPIC_MESSAGES, API_AZURE_OPENAI_RESPONSES, API_BEDROCK_CONVERSE_STREAM, API_FAUX,
    API_GOOGLE_GENERATIVE_AI, API_GOOGLE_VERTEX, API_MISTRAL_CONVERSATIONS, API_OPENAI_CODEX_RESPONSES,
    API_OPENAI_COMPLETIONS, API_OPENAI_RESPONSES, API_PI_MESSAGES, Context, Model, SimpleStreamOptions,
};

const POLL: Duration = Duration::from_millis(25);
const READ_CHUNK: usize = 16 * 1024;
/// Upper bound for an error response body read while polling for abort.
const MAX_ERROR_BODY_BYTES: usize = 256 * 1024;
/// TCP/TLS connect timeout so dead sockets cannot park a detached `send_abortable` worker
/// forever, without constraining slow reasoning-model response-header latencies.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Callback invoked with each HTTP response's status code and lowercased headers.
pub type ResponseObserver = dyn Fn(u16, Vec<(String, String)>) + Send + Sync;

/// Another address for a request: tests answer every provider on this computer.
pub type Route = dyn Fn(&str) -> String + Send + Sync;

/// What `streamSimple` needs from the host: a clock for timestamps and, for tests, the faux
/// provider.
#[derive(Clone)]
pub struct Client {
    clock: Arc<dyn Clock>,
    faux: Option<FauxProvider>,
    on_response: Option<Arc<ResponseObserver>>,
    route: Option<Arc<Route>>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").field("faux", &self.faux.is_some()).finish_non_exhaustive()
    }
}

impl Client {
    /// A client stamping messages with `clock`.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock, faux: None, on_response: None, route: None }
    }

    /// `Date.now()`.
    pub fn now_ms(&self) -> f64 {
        self.clock.now_ms() as f64
    }

    /// Route `api: "faux"` models to `faux`.
    pub fn with_faux(mut self, faux: FauxProvider) -> Self {
        self.faux = Some(faux);
        self
    }

    /// Observe every HTTP response status and headers (for usage-limit header classification).
    pub fn with_response_observer(mut self, observer: Arc<ResponseObserver>) -> Self {
        self.on_response = Some(observer);
        self
    }

    /// Sends each request to what `route` makes of its address, whichever way that address was found.
    pub fn with_route(mut self, route: Arc<Route>) -> Self {
        self.route = Some(route);
        self
    }

    /// Sends `request`; its answer arrives in the stream.
    fn start(&self, mut request: HttpRequest, mut parser: Box<dyn ProtocolStream>, abort: AbortHandle) -> EventStream {
        if let Some(route) = &self.route {
            request.url = route(&request.url);
        }
        let (sender, receiver) = mpsc::channel();
        let worker_abort = abort.clone();
        let on_response = self.on_response.clone();
        std::thread::spawn(move || {
            let mut sink = |event: AssistantMessageEvent| {
                // The consumer may have dropped the stream; nothing is left to tell.
                sender.send(event).ok();
            };
            run_observed(&request, parser.as_mut(), &worker_abort, on_response.as_deref(), &mut sink);
        });
        EventStream::new(receiver, abort)
    }

    /// [`Self::with_response_observer`] beside the observer there already is.
    pub fn and_response_observer(self, observer: Arc<ResponseObserver>) -> Self {
        let Some(first) = self.on_response.clone() else { return self.with_response_observer(observer) };
        self.with_response_observer(Arc::new(move |status, headers| {
            first(status, headers.clone());
            observer(status, headers);
        }))
    }
}

/// The protocols that this app speaks. A model of any other one can never answer.
#[derive(Clone, Copy)]
enum Protocol {
    OpenAiCompletions,
    AnthropicMessages,
    OpenAiResponses,
    OpenAiCodexResponses,
    GoogleGenerativeAi,
    PiMessages,
    MistralConversations,
    BedrockConverseStream,
    AzureOpenAiResponses,
    GoogleVertex,
}

impl Protocol {
    fn of(api: &str) -> Option<Self> {
        Some(match api {
            API_OPENAI_COMPLETIONS => Self::OpenAiCompletions,
            API_ANTHROPIC_MESSAGES => Self::AnthropicMessages,
            API_OPENAI_RESPONSES => Self::OpenAiResponses,
            API_OPENAI_CODEX_RESPONSES => Self::OpenAiCodexResponses,
            API_GOOGLE_GENERATIVE_AI => Self::GoogleGenerativeAi,
            API_PI_MESSAGES => Self::PiMessages,
            API_MISTRAL_CONVERSATIONS => Self::MistralConversations,
            API_BEDROCK_CONVERSE_STREAM => Self::BedrockConverseStream,
            API_AZURE_OPENAI_RESPONSES => Self::AzureOpenAiResponses,
            API_GOOGLE_VERTEX => Self::GoogleVertex,
            _ => return None,
        })
    }

    /// Whether requests have an address when the model names none.
    fn has_default_address(self) -> bool {
        matches!(self, Self::OpenAiCodexResponses | Self::GoogleGenerativeAi)
    }
}

/// Whether `api` is one of this app's protocols.
pub fn speaks(api: &str) -> bool {
    Protocol::of(api).is_some()
}

/// Whether [`prepare`] can build a request that reaches somebody: the protocol is one of this app's
/// and the address is complete, or becomes it with what the person's sign-in says.
pub fn can_reach(provider: &str, api: &str, base_url: &str) -> bool {
    Protocol::of(api).is_some_and(|protocol| match base_url.trim() {
        "" if protocol.has_default_address() => true,
        address if !address.is_empty() && !address.contains(['{', '}']) => true,
        address => provider_requests::completes(provider, api, address),
    })
}

/// The request and parser for `model.api`.
pub fn prepare(
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    now: f64,
) -> Result<(HttpRequest, Box<dyn ProtocolStream>), String> {
    let protocol =
        Protocol::of(&model.api).ok_or_else(|| format!("No API provider registered for api: {}", model.api))?;
    let options = &*provider_requests::options_of(model, options);
    let model = &*provider_requests::model_of(model, &options.env)?;
    Ok(match protocol {
        Protocol::OpenAiCompletions => {
            let mut request = openai_completions::build_request(model, context, options)?;
            request.body = provider_requests::body_of(model, &options.env, request.body);
            (request, Box::new(openai_completions::Parser::new(model, now)))
        }
        Protocol::AnthropicMessages => (
            anthropic_messages::build_request(model, context, options)?,
            Box::new(anthropic_messages::Parser::new(model, context, options, now)),
        ),
        Protocol::OpenAiResponses => (
            openai_responses::build_request(model, context, options)?,
            Box::new(openai_responses::Parser::new(model, options, now)),
        ),
        Protocol::OpenAiCodexResponses => (
            openai_codex_responses::build_request(model, context, options)?,
            Box::new(openai_codex_responses::Parser::new(model, options, now)),
        ),
        Protocol::GoogleGenerativeAi => (
            google_generative_ai::build_request(model, context, options)?,
            Box::new(google_generative_ai::Parser::new(model, now)),
        ),
        Protocol::PiMessages => {
            (pi_messages::build_request(model, context, options)?, Box::new(pi_messages::Parser::new(model, now)))
        }
        Protocol::MistralConversations => (
            mistral_conversations::build_request(model, context, options)?,
            Box::new(mistral_conversations::Parser::new(model, now)),
        ),
        Protocol::BedrockConverseStream => {
            let (request, parser) = bedrock_converse_stream::prepare(model, context, options, now)?;
            (request, Box::new(parser))
        }
        Protocol::AzureOpenAiResponses => (
            azure_openai_responses::build_request(model, context, options)?,
            Box::new(openai_responses::Parser::azure(model, now)),
        ),
        Protocol::GoogleVertex => {
            let (request, parser) = google_vertex::prepare(model, context, options, now)?;
            (request, Box::new(parser))
        }
    })
}

/// pi's `onPayload`: sees the built request body for `model` and may return a replacement.
pub type PayloadFn = dyn Fn(&aiden_json::Value, &Model) -> Option<aiden_json::Value> + Send + Sync;

/// [`prepare`] with pi's `onPayload`: the hook sees the request body and its replacement is
/// what goes on the wire.
pub fn prepare_with_payload(
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    now: f64,
    on_payload: Option<&PayloadFn>,
) -> Result<(HttpRequest, Box<dyn ProtocolStream>), String> {
    let (mut request, parser) = prepare(model, context, options, now)?;
    if let Some(hook) = on_payload {
        let payload = aiden_json::parse(&request.body).map_err(|e| format!("Request body is not JSON: {e}"))?;
        if let Some(replacement) = hook(&payload, model) {
            request.body = aiden_json::to_string(&replacement);
        }
    }
    Ok((request, parser))
}

/// [`stream_simple`] with pi's `onPayload` (see [`prepare_with_payload`]).
pub fn stream_simple_with_payload(
    client: &Client,
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    abort: AbortHandle,
    on_payload: Option<&PayloadFn>,
) -> Result<EventStream, String> {
    if on_payload.is_none() || model.api == API_FAUX {
        return stream_simple(client, model, context, options, abort);
    }
    let (request, parser) = prepare_with_payload(model, context, options, client.now_ms(), on_payload)?;
    Ok(client.start(request, parser, abort))
}

/// `streamSimple`. `Err` is what pi throws synchronously (a missing API key, an unknown API).
pub fn stream_simple(
    client: &Client,
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    abort: AbortHandle,
) -> Result<EventStream, String> {
    let now = client.now_ms();
    if model.api == API_FAUX {
        let (sender, receiver) = mpsc::channel();
        let Some(faux) = client.faux.clone() else {
            return Err(format!("No API provider registered for api: {API_FAUX}"));
        };
        let model = model.clone();
        let worker_abort = abort.clone();
        std::thread::spawn(move || {
            for event in faux.stream(&model, &worker_abort, now) {
                if sender.send(event).is_err() {
                    break;
                }
            }
        });
        return Ok(EventStream::new(receiver, abort));
    }
    let (request, parser) = prepare(model, context, options, now)?;
    Ok(client.start(request, parser, abort))
}

fn send(request: &HttpRequest) -> Result<ureq::http::Response<ureq::Body>, RequestFailure> {
    let agent: ureq::Agent = aiden_net_trust::agent_config_for(&request.url)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .http_status_as_error(false)
        .build()
        .into();
    let mut builder = agent.post(&request.url);
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder.send(request.body.as_bytes()).map_err(|e| RequestFailure::Connection(e.to_string()))
}

fn spawn_reader(mut reader: impl std::io::Read + Send + 'static, chunks: SyncSender<Result<Vec<u8>, RequestFailure>>) {
    std::thread::spawn(move || {
        let mut buf = vec![0u8; READ_CHUNK];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if chunks.send(Ok(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    // The words every retry rule knows. Main's runtime says "terminated", which they know
                    // too, but which tells a person nothing.
                    chunks.send(Err(RequestFailure::Body(format!("Connection lost: {e}")))).ok();
                    break;
                }
            }
        }
    });
}

/// Send `request` and drive `parser` to its terminal event.
pub fn run(
    request: &HttpRequest,
    parser: &mut dyn ProtocolStream,
    abort: &AbortHandle,
    sink: &mut dyn FnMut(AssistantMessageEvent),
) {
    run_observed(request, parser, abort, None, sink);
}

/// Sends `request` on a detached worker thread and waits for response headers while polling
/// `abort` every [`POLL`], so stalling before HTTP headers cancels promptly instead of hanging.
///
/// Note on pinned `ureq 3.5.2`: `ureq` exposes no per-request socket cancellation handle, so
/// interactive mid-session pre-header Stop returns within [`POLL`] while the detached OS thread
/// unwinds when TCP connect times out ([`CONNECT_TIMEOUT`]) or the server answers/closes. On app
/// quit the OS reclaims the detached thread and socket cleanly without blocking shutdown.
fn send_abortable(
    request: &HttpRequest,
    abort: &AbortHandle,
    limit: Option<(Duration, String)>,
    authorizer: Option<Authorizer>,
) -> Result<Option<ureq::http::Response<ureq::Body>>, RequestFailure> {
    if abort.is_aborted() {
        return Ok(None);
    }
    let mut waited = Duration::ZERO;
    let (tx, rx) = mpsc::sync_channel(1);
    let mut owned = request.clone();
    std::thread::spawn(move || {
        let added = authorizer.map(|authorize| authorize(&owned)).transpose();
        let sent = added.map_err(RequestFailure::Local).and_then(|added| {
            owned.headers.extend(added.unwrap_or_default());
            send(&owned)
        });
        // The caller may have aborted and dropped `rx` while the socket waited for headers.
        tx.send(sent).ok();
    });
    loop {
        if abort.is_aborted() {
            return Ok(None);
        }
        match rx.recv_timeout(POLL) {
            Ok(Ok(response)) => return Ok(Some(response)),
            Ok(Err(failure)) => return Err(failure),
            Err(RecvTimeoutError::Timeout) => {
                waited += POLL;
                if let Some((_, message)) = limit.as_ref().filter(|(limit, _)| waited >= *limit) {
                    return Err(RequestFailure::Local(message.clone()));
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(RequestFailure::Connection("HTTP request worker exited unexpectedly".to_owned()));
            }
        }
    }
}

/// Reads a non-2xx error body on a detached worker thread while polling `abort` every [`POLL`].
/// Returns `None` if `abort` fired before the body finished.
fn read_error_body_abortable(body: ureq::Body, abort: &AbortHandle) -> Option<String> {
    let (chunk_sender, chunk_receiver) = mpsc::sync_channel(16);
    #[allow(clippy::disallowed_methods, reason = "streams chunks to the abortable consumer")]
    let reader = body.into_reader();
    spawn_reader(reader, chunk_sender);
    let mut bytes = Vec::new();
    loop {
        if abort.is_aborted() {
            return None;
        }
        match chunk_receiver.recv_timeout(POLL) {
            Ok(Ok(chunk)) => {
                let remaining = MAX_ERROR_BODY_BYTES.saturating_sub(bytes.len());
                if remaining > 0 {
                    bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                }
                if bytes.len() >= MAX_ERROR_BODY_BYTES {
                    break;
                }
            }
            // An unreadable error body reports as what was read so far (empty on immediate error),
            // matching the SDKs' `(no body)` behavior.
            Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    // A server that repeats the key it refused must not get it into the error text, also not when
    // the text is cut later.
    Some(aiden_shared::redaction::redact_registered_secrets(&String::from_utf8_lossy(&bytes), "[redacted]"))
}

fn run_observed(
    request: &HttpRequest,
    parser: &mut dyn ProtocolStream,
    abort: &AbortHandle,
    on_response: Option<&ResponseObserver>,
    sink: &mut dyn FnMut(AssistantMessageEvent),
) {
    if abort.is_aborted() {
        sink(api::run_failure(parser, &RequestFailure::Local(String::new()), true));
        return;
    }
    let response = match send_abortable(request, abort, parser.header_timeout(), parser.authorizer()) {
        Ok(Some(response)) => response,
        Ok(None) => {
            sink(api::run_failure(parser, &RequestFailure::Local(String::new()), true));
            return;
        }
        Err(failure) => {
            sink(api::run_failure(parser, &failure, abort.is_aborted()));
            return;
        }
    };
    let status = response.status().as_u16();
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter_map(|(name, val)| {
            let v = val.to_str().ok()?;
            if v.len() <= 512 { Some((name.as_str().to_ascii_lowercase(), v.to_owned())) } else { None }
        })
        .collect();
    parser.response_head(status, &headers);
    if let Some(observer) = on_response {
        observer(status, headers);
    }
    let body = response.into_body();
    if !(200..300).contains(&status) {
        let Some(text) = read_error_body_abortable(body, abort) else {
            sink(api::run_failure(parser, &RequestFailure::Local(String::new()), true));
            return;
        };
        sink(api::run_failure(parser, &RequestFailure::Http { status, body: text }, abort.is_aborted()));
        return;
    }
    let (chunk_sender, chunk_receiver) = mpsc::sync_channel(64);
    #[allow(clippy::disallowed_methods, reason = "streams chunks to the abortable consumer")]
    let reader = body.into_reader();
    spawn_reader(reader, chunk_sender);
    let poll_abort = abort.clone();
    let chunks = std::iter::from_fn(move || {
        loop {
            if poll_abort.is_aborted() {
                return None;
            }
            match chunk_receiver.recv_timeout(POLL) {
                Ok(item) => return Some(item),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    });
    let check = || abort.is_aborted();
    api::drive_body(parser, chunks, &check, sink);
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    use aiden_core::FakeClock;

    use super::*;
    use crate::types::{Message, MessageContent, StopReason, UserMessage};

    fn test_model(base_url: String) -> Model {
        Model {
            id: "test-model".to_owned(),
            name: "Test".to_owned(),
            api: API_OPENAI_COMPLETIONS.to_owned(),
            provider: "lmstudio".to_owned(),
            base_url,
            reasoning: false,
            input: vec!["text".to_owned()],
            cost: Default::default(),
            context_window: 8_192.0,
            max_tokens: 1_024.0,
            headers: None,
            compat: None,
            ..Model::default()
        }
    }

    fn test_context() -> Context {
        Context {
            system_prompt: None,
            messages: vec![Message::User(UserMessage {
                content: MessageContent::Text("hello".to_owned()),
                timestamp: 1.0,
            })],
            tools: None,
        }
    }

    /// Reads until the HTTP request headers arrive so the server is confirmed to have accepted the
    /// request before the test triggers `abort.abort()`.
    fn accept_and_drain_request_headers(listener: &TcpListener) -> std::net::TcpStream {
        let (mut sock, _) = listener.accept().expect("accept client");
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = sock.read(&mut chunk).expect("read request");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        sock
    }

    #[test]
    fn abort_unblocks_request_stalled_before_response_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let (accepted_tx, accepted_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let _sock = accept_and_drain_request_headers(&listener);
            accepted_tx.send(()).ok();
            // Keep the TCP socket open without writing any HTTP response headers.
            release_rx.recv_timeout(Duration::from_secs(5)).ok();
        });

        let client = Client::new(Arc::new(FakeClock::new(1_000)));
        let abort = AbortHandle::new();
        let mut stream = stream_simple(
            &client,
            &test_model(format!("http://{addr}/v1")),
            &test_context(),
            &SimpleStreamOptions { api_key: Some("test-key".to_owned()), ..SimpleStreamOptions::default() },
            abort.clone(),
        )
        .expect("stream starts");

        accepted_rx.recv_timeout(Duration::from_secs(2)).expect("server received request");
        abort.abort();

        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            drop(done_tx.send(stream.next_event_timeout(Duration::from_secs(2))));
        });
        let event = done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("aborted header wait must finish promptly without closing socket")
            .expect("no recv timeout")
            .expect("terminal error event");
        match event {
            AssistantMessageEvent::Error { reason, .. } => assert_eq!(reason, StopReason::Aborted),
            other => panic!("expected Aborted error event, got {other:?}"),
        }

        release_tx.send(()).ok();
        drop(server.join());
    }

    #[test]
    fn abort_unblocks_stalled_error_response_body() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let (headers_sent_tx, headers_sent_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let mut sock = accept_and_drain_request_headers(&listener);
            sock.write_all(
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/plain\r\nContent-Length: 100\r\n\r\npartial",
            )
            .expect("write partial error");
            sock.flush().ok();
            headers_sent_tx.send(()).ok();
            release_rx.recv_timeout(Duration::from_secs(5)).ok();
        });

        let client = Client::new(Arc::new(FakeClock::new(1_000)));
        let abort = AbortHandle::new();
        let stream = stream_simple(
            &client,
            &test_model(format!("http://{addr}/v1")),
            &test_context(),
            &SimpleStreamOptions { api_key: Some("test-key".to_owned()), ..SimpleStreamOptions::default() },
            abort.clone(),
        )
        .expect("stream starts");

        headers_sent_rx.recv_timeout(Duration::from_secs(2)).expect("server sent 500 headers");
        abort.abort();

        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            drop(done_tx.send(stream.result()));
        });
        let msg = done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("aborted error body wait must finish promptly without closing socket")
            .expect("terminal message");
        assert_eq!(msg.stop_reason, StopReason::Aborted);

        release_tx.send(()).ok();
        drop(server.join());
    }

    #[test]
    fn abort_unblocks_stalled_sse_body_after_first_chunk() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let mut sock = accept_and_drain_request_headers(&listener);
            let sse = "data: {\"id\":\"1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n";
            let frame = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{sse}\r\n",
                sse.len()
            );
            sock.write_all(frame.as_bytes()).expect("write sse chunk");
            sock.flush().ok();
            // Keep SSE stream open without sending another chunk or [DONE].
            release_rx.recv_timeout(Duration::from_secs(5)).ok();
        });

        let client = Client::new(Arc::new(FakeClock::new(1_000)));
        let abort = AbortHandle::new();
        let mut stream = stream_simple(
            &client,
            &test_model(format!("http://{addr}/v1")),
            &test_context(),
            &SimpleStreamOptions { api_key: Some("test-key".to_owned()), ..SimpleStreamOptions::default() },
            abort.clone(),
        )
        .expect("stream starts");

        // Wait until the first delta arrives so we know the reader is stalled mid-SSE.
        let mut saw_delta = false;
        while let Ok(Some(ev)) = stream.next_event_timeout(Duration::from_secs(2)) {
            if matches!(ev, AssistantMessageEvent::TextDelta { ref delta, .. } if delta == "hi") {
                saw_delta = true;
                break;
            }
        }
        assert!(saw_delta, "must observe first SSE delta before stalling");
        abort.abort();

        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            drop(done_tx.send(stream.result()));
        });
        let msg = done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("aborted SSE body must finish promptly without closing socket")
            .expect("terminal message");
        assert_eq!(msg.stop_reason, StopReason::Aborted);

        release_tx.send(()).ok();
        drop(server.join());
    }
}
