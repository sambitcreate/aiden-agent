//! Loopback LM Studio/OpenAI-compatible fake provider with the scenario API (port of the
//! deterministic mock in `tests/e2e/fixtures.ts`). Dev-only.
//!
//! [`FakeProvider::start`] binds `127.0.0.1:0` and serves, one thread per connection:
//! `GET /api/v1/models`, `GET /api/v0/models`, `GET /v1/models` and `POST /v1/chat/completions`
//! (OpenAI chat-completions SSE). Every request is captured. The scenario API matches the TS
//! fixture's `LmStudioEndpoint`: [`FakeProvider::enqueue_tool_scenario`],
//! [`FakeProvider::enqueue_streamed_reply`], [`FakeProvider::rate_limit_completions`],
//! [`FakeProvider::fail_completions`], [`FakeProvider::cut_off_completions`],
//! [`FakeProvider::answer_tool_free_completions`] and
//! [`FakeProvider::hold_completions`]/[`FakeProvider::release_completions`]. Matching order and
//! wire bytes follow the TS server exactly. It never touches the network beyond loopback.

#![forbid(unsafe_code)]

mod http;
mod openrouter;

use std::io::{self, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use aiden_json::{Object, Value, json};

pub use openrouter::{FakeOpenRouter, ImageRequest};

/// `LM_STUDIO_PROVIDER_ID`.
pub const LM_STUDIO_PROVIDER_ID: &str = "custom:lmstudio";
/// `E2E_MODEL_ID`.
pub const E2E_MODEL_ID: &str = "aiden-e2e-vision";
/// `E2E_MODEL_DISPLAY_NAME`.
pub const E2E_MODEL_DISPLAY_NAME: &str = "Aiden E2E Vision";
/// `E2E_ASSISTANT_RESPONSE`.
pub const E2E_ASSISTANT_RESPONSE: &str = "Deterministic E2E response received.";
/// `MAX_REQUEST_BYTES`.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;

/// A scenario-API misuse, with the TS fixture's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeProviderError(pub String);

impl std::fmt::Display for FakeProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FakeProviderError {}

fn misuse<T>(message: &str) -> Result<T, FakeProviderError> {
    Err(FakeProviderError(message.to_owned()))
}

/// `CapturedLmStudioRequest`.
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedRequest {
    pub method: String,
    pub url: String,
    /// Lower-cased header names in arrival order.
    pub headers: Vec<(String, String)>,
    /// The parsed JSON body; `Null` for a GET or an empty body.
    pub body: Value,
}

impl CapturedRequest {
    /// The first header named `name` (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }
}

/// One scripted call of a [`ToolScenario`].
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptedCall {
    pub name: String,
    pub arguments: Object,
}

/// `DeterministicToolScenario`.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolScenario {
    pub prompt: String,
    pub calls: Vec<ScriptedCall>,
    pub final_text: String,
}

/// `DeterministicToolScenarioState`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolScenarioState {
    pub issued_tool_names: Vec<String>,
    /// `(tool name, tool-result content)` for each call answered so far.
    pub results: Vec<(String, Value)>,
    pub completed: bool,
    pub error: Option<String>,
}

/// How a [`CutOffPart`] ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutOffEnd {
    /// `finish_reason: "length"`.
    Length,
    /// The connection closes after the text, in a reply that says nothing about its length.
    Drop,
    /// The connection breaks after the text, in a chunked reply without its last chunk.
    Break,
    /// `finish_reason: "stop"`.
    Stop,
}

/// `CutOffCompletionPart`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CutOffPart {
    pub text: String,
    pub end: CutOffEnd,
}

/// What a completion costs when its latest prompt holds `prompt`.
#[derive(Debug)]
struct Bill {
    prompt: String,
    usd: f64,
}

#[derive(Debug)]
struct StreamedReply {
    prompt: String,
    pending: Vec<Value>,
    finish_reason: Option<&'static str>,
    attached: bool,
}

#[derive(Debug)]
struct ToolFreeAnswer {
    prompt: String,
    text: String,
    remaining: Option<u32>,
}

#[derive(Debug)]
struct Limited {
    prompt: String,
    remaining: u32,
    headers: Vec<(String, String)>,
    status: u16,
}

#[derive(Debug)]
struct ScenarioSlot {
    script: ToolScenario,
    state: ToolScenarioState,
    id: String,
}

#[derive(Debug, Default)]
struct Inner {
    requests: Vec<CapturedRequest>,
    /// What each full completion says it cost, in USD.
    billed: Option<Bill>,
    holding: bool,
    /// Held completions wait before their first chunk instead of after it.
    silent: bool,
    release_generation: u64,
    streamed: Vec<StreamedReply>,
    tool_free: Vec<ToolFreeAnswer>,
    tool_free_failures: Vec<Limited>,
    rate_limits: Vec<Limited>,
    failures: Vec<Limited>,
    cut_offs: Vec<(String, Vec<CutOffPart>)>,
    scenarios: Vec<ScenarioSlot>,
    shutting_down: bool,
    /// Bumped by [`FakeProvider::close_open_streams`]: a streamed reply opened before the bump
    /// ends its response instead of waiting for its controller.
    closed_streams: u64,
}

struct Shared {
    inner: Mutex<Inner>,
    changed: Condvar,
    listed_models: Vec<Value>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, guard: MutexGuard<'a, Inner>) -> MutexGuard<'a, Inner> {
        self.changed.wait(guard).unwrap_or_else(PoisonError::into_inner)
    }
}

/// The running fake. Dropping it stops accepting connections and releases held responses.
pub struct FakeProvider {
    addr: SocketAddr,
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for FakeProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeProvider").field("addr", &self.addr).finish_non_exhaustive()
    }
}

/// `display_name.toLowerCase().replace(/[^a-z0-9.]+/gu, "-")`.
fn catalog_key(display_name: &str) -> String {
    let mut key = String::new();
    let mut in_run = false;
    for c in display_name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' {
            key.push(c);
            in_run = false;
        } else if !in_run {
            key.push('-');
            in_run = true;
        }
    }
    key
}

fn listed_models(catalog: Option<&[&str]>) -> Vec<Value> {
    let native = |key: &str, display_name: &str, loaded: bool| {
        json!({
            "key": key,
            "display_name": display_name,
            "type": "llm",
            "state": if loaded { "loaded" } else { "not-loaded" },
            "loaded_instances": if loaded { json!([{ "id": "aiden-e2e-loaded-instance" }]) } else { json!([]) },
            "capabilities": { "vision": true, "trained_for_tool_use": true, "reasoning": false },
            "max_context_length": 32_768,
            "params_string": "1B",
            "quantization": { "name": "Q4_K_M" },
        })
    };
    let first = catalog.and_then(|c| c.first().copied()).unwrap_or(E2E_MODEL_DISPLAY_NAME);
    let mut models = vec![native(E2E_MODEL_ID, first, true)];
    for display_name in catalog.unwrap_or_default().iter().skip(1) {
        models.push(native(&catalog_key(display_name), display_name, false));
    }
    models
}

impl FakeProvider {
    /// Start the deterministic fake on `127.0.0.1:0`.
    pub fn start() -> io::Result<Self> {
        Self::start_with_catalog(None)
    }

    /// Start with `lmStudioCatalog` display names: the first renames the deterministic model,
    /// the rest are listed but never answer.
    pub fn start_with_catalog(catalog: Option<&[&str]>) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner::default()),
            changed: Condvar::new(),
            listed_models: listed_models(catalog),
        });
        let accept_shared = Arc::clone(&shared);
        let accept = std::thread::Builder::new().name("aiden-fake-provider".into()).spawn(move || {
            for stream in listener.incoming() {
                if accept_shared.lock().shutting_down {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let conn_shared = Arc::clone(&accept_shared);
                // A connection thread that fails to spawn just drops the connection.
                drop(std::thread::Builder::new().spawn(move || serve(&conn_shared, stream)));
            }
        })?;
        Ok(Self { addr, shared, accept: Some(accept) })
    }

    /// `http://127.0.0.1:<port>/v1`.
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.addr.port())
    }

    /// The bound loopback address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Every request received so far.
    pub fn requests(&self) -> Vec<CapturedRequest> {
        self.shared.lock().requests.clone()
    }

    /// `holdCompletions`: plain completions send their first chunk and wait for a release.
    pub fn hold_completions(&self) {
        self.shared.lock().holding = true;
    }

    /// [`FakeProvider::hold_completions`] with nothing sent: the model accepted the request and has
    /// not answered yet, so the run has no output until the release.
    pub fn hold_completions_silently(&self) {
        let mut inner = self.shared.lock();
        inner.holding = true;
        inner.silent = true;
    }

    /// `releaseCompletions`: finish every held completion and stop holding.
    pub fn release_completions(&self) {
        let mut inner = self.shared.lock();
        inner.holding = false;
        inner.silent = false;
        inner.release_generation += 1;
        drop(inner);
        self.shared.changed.notify_all();
    }

    /// Ends every response still open now (a streamed reply its test never finished, a held
    /// completion), so the app that asked can quit: the connection closes, as when a real server
    /// goes away. Replies enqueued or requested afterwards are served normally.
    pub fn close_open_streams(&self) {
        let mut inner = self.shared.lock();
        inner.closed_streams += 1;
        inner.release_generation += 1;
        drop(inner);
        self.shared.changed.notify_all();
    }

    /// `enqueueToolScenario`.
    pub fn enqueue_tool_scenario(&self, scenario: ToolScenario) -> Result<ToolScenarioHandle, FakeProviderError> {
        let mut inner = self.shared.lock();
        if scenario.prompt.trim().is_empty() || scenario.calls.len() > 16 || inner.scenarios.len() >= 8 {
            return misuse(
                "A deterministic tool scenario needs a unique prompt and 0–16 calls; at most 8 scenarios may be queued.",
            );
        }
        if inner.scenarios.iter().any(|s| s.script.prompt == scenario.prompt) {
            return misuse("A deterministic tool scenario prompt must be unique.");
        }
        let index = inner.scenarios.len();
        let id = format!("aiden-e2e-script-{index}");
        inner.scenarios.push(ScenarioSlot { script: scenario, state: ToolScenarioState::default(), id });
        Ok(ToolScenarioHandle { shared: Arc::clone(&self.shared), index })
    }

    /// Every queued scenario's prompt and how far it has come.
    pub fn tool_scenario_states(&self) -> Vec<(String, ToolScenarioState)> {
        let inner = self.shared.lock();
        inner.scenarios.iter().map(|slot| (slot.script.prompt.clone(), slot.state.clone())).collect()
    }

    /// `enqueueStreamedReply`.
    pub fn enqueue_streamed_reply(&self, prompt: &str) -> Result<StreamedReplyController, FakeProviderError> {
        let mut inner = self.shared.lock();
        if prompt.trim().is_empty() || inner.streamed.iter().any(|r| r.prompt == prompt) {
            return misuse("A streamed reply needs a unique, non-empty prompt.");
        }
        inner.streamed.push(StreamedReply {
            prompt: prompt.to_owned(),
            pending: Vec::new(),
            finish_reason: None,
            attached: false,
        });
        Ok(StreamedReplyController { shared: Arc::clone(&self.shared), index: inner.streamed.len() - 1 })
    }

    /// `answerToolFreeCompletions`.
    pub fn answer_tool_free_completions(
        &self,
        prompt: &str,
        text: &str,
        times: Option<u32>,
    ) -> Result<(), FakeProviderError> {
        if prompt.trim().is_empty() {
            return misuse("A tool-free answer needs a prompt to match.");
        }
        if times == Some(0) {
            return misuse("times must be a positive count.");
        }
        self.shared.lock().tool_free.push(ToolFreeAnswer {
            prompt: prompt.to_owned(),
            text: text.to_owned(),
            remaining: times,
        });
        Ok(())
    }

    /// `rateLimitCompletions`.
    pub fn rate_limit_completions(
        &self,
        prompt: &str,
        count: u32,
        headers: &[(&str, &str)],
    ) -> Result<(), FakeProviderError> {
        if prompt.trim().is_empty() || count < 1 {
            return misuse("A rate limit needs a prompt and a positive count.");
        }
        let headers = headers.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect();
        self.shared.lock().rate_limits.push(Limited {
            prompt: prompt.to_owned(),
            remaining: count,
            headers,
            status: 429,
        });
        Ok(())
    }

    /// Each full completion from now on ends by reporting this cost, as OpenRouter bills one. Aiden
    /// reads it only from a host named `openrouter.ai`, so the `/openrouter.ai` path serves the same API.
    pub fn bill_completions(&self, usd: f64) {
        self.shared.lock().billed = Some(Bill { prompt: String::new(), usd });
    }

    /// The same, for the completions whose latest prompt holds `prompt`; the others cost nothing.
    pub fn bill_completions_with(&self, prompt: &str, usd: f64) {
        self.shared.lock().billed = Some(Bill { prompt: prompt.to_owned(), usd });
    }

    /// `failCompletions`.
    pub fn fail_completions(&self, prompt: &str, count: u32, status: u16) -> Result<(), FakeProviderError> {
        if prompt.trim().is_empty() || count < 1 || status < 400 || status == 429 || status > 599 {
            return misuse("A failure needs a prompt, a positive count and a 4xx (not 429) or 5xx status.");
        }
        self.shared.lock().failures.push(Limited {
            prompt: prompt.to_owned(),
            remaining: count,
            headers: Vec::new(),
            status,
        });
        Ok(())
    }

    /// Fails matching tool-free completions (for example, compaction summary requests) with
    /// `status`, honouring [`FakeProvider::hold_completions`] so callers can observe the held
    /// request before releasing it into failure.
    pub fn fail_tool_free_completions(&self, prompt: &str, count: u32, status: u16) -> Result<(), FakeProviderError> {
        if prompt.trim().is_empty() || count < 1 || status < 400 || status == 429 || status > 599 {
            return misuse("A failure needs a prompt, a positive count and a 4xx (not 429) or 5xx status.");
        }
        self.shared.lock().tool_free_failures.push(Limited {
            prompt: prompt.to_owned(),
            remaining: count,
            headers: Vec::new(),
            status,
        });
        Ok(())
    }

    /// [`FakeProvider::rate_limit_completions`] for requests without tools.
    pub fn rate_limit_tool_free_completions(
        &self,
        prompt: &str,
        count: u32,
        headers: &[(&str, &str)],
    ) -> Result<(), FakeProviderError> {
        if prompt.trim().is_empty() || count < 1 {
            return misuse("A rate limit needs a prompt and a positive count.");
        }
        let headers = headers.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect();
        self.shared.lock().tool_free_failures.push(Limited {
            prompt: prompt.to_owned(),
            remaining: count,
            headers,
            status: 429,
        });
        Ok(())
    }

    /// `cutOffCompletions`.
    pub fn cut_off_completions(&self, prompt: &str, parts: &[CutOffPart]) -> Result<(), FakeProviderError> {
        let mut inner = self.shared.lock();
        if prompt.trim().is_empty() || parts.is_empty() || inner.cut_offs.iter().any(|(p, _)| p == prompt) {
            return misuse("A cut-off script needs a unique prompt and at least one part.");
        }
        inner.cut_offs.push((prompt.to_owned(), parts.to_vec()));
        Ok(())
    }
}

impl Drop for FakeProvider {
    fn drop(&mut self) {
        self.shared.lock().shutting_down = true;
        self.shared.changed.notify_all();
        // Wake the accept loop so it sees the flag.
        drop(TcpStream::connect(self.addr));
        if let Some(accept) = self.accept.take() {
            drop(accept.join());
        }
    }
}

/// A queued [`ToolScenario`]'s live state.
#[derive(Clone)]
pub struct ToolScenarioHandle {
    shared: Arc<Shared>,
    index: usize,
}

impl std::fmt::Debug for ToolScenarioHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolScenarioHandle").field("index", &self.index).finish_non_exhaustive()
    }
}

impl std::fmt::Debug for StreamedReplyController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamedReplyController").field("index", &self.index).finish_non_exhaustive()
    }
}

impl ToolScenarioHandle {
    /// A snapshot of the scenario's state.
    pub fn state(&self) -> ToolScenarioState {
        self.shared.lock().scenarios.get(self.index).map(|s| s.state.clone()).unwrap_or_default()
    }
}

/// `StreamedReplyController`.
#[derive(Clone)]
pub struct StreamedReplyController {
    shared: Arc<Shared>,
    index: usize,
}

impl StreamedReplyController {
    /// Send one content delta, or buffer it until the completion request arrives.
    pub fn push(&self, text: &str) {
        self.push_delta(json!({ "content": text }));
    }

    /// Send one raw delta object.
    pub fn push_delta(&self, delta: Value) {
        if let Some(reply) = self.shared.lock().streamed.get_mut(self.index) {
            reply.pending.push(delta);
        }
        self.shared.changed.notify_all();
    }

    /// Complete the message with `stop` (`tool_calls: false`) or `tool_calls`.
    pub fn finish(&self, tool_calls: bool) {
        if let Some(reply) = self.shared.lock().streamed.get_mut(self.index) {
            reply.finish_reason = Some(if tool_calls { "tool_calls" } else { "stop" });
        }
        self.shared.changed.notify_all();
    }
}

fn json_headers() -> Vec<(String, String)> {
    vec![
        ("cache-control".to_owned(), "no-store".to_owned()),
        ("content-type".to_owned(), "application/json; charset=utf-8".to_owned()),
    ]
}

fn sse_headers() -> Vec<(String, String)> {
    vec![
        ("cache-control".to_owned(), "no-store".to_owned()),
        ("content-type".to_owned(), "text/event-stream; charset=utf-8".to_owned()),
    ]
}

fn error_body(message: &str, error_type: Option<&str>) -> Vec<u8> {
    let error = match error_type {
        Some(t) => json!({ "message": message, "type": t }),
        None => json!({ "message": message }),
    };
    aiden_json::to_string(&json!({ "error": error })).into_bytes()
}

/// One `data:` frame of a chat-completion chunk.
fn chunk(id: &str, delta: Value, finish_reason: Option<&str>) -> String {
    let finish = finish_reason.map_or(Value::Null, Value::from);
    let body = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": 0,
        "model": E2E_MODEL_ID,
        "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
    });
    format!("data: {}\n\n", aiden_json::to_string(&body))
}

const DONE: &str = "data: [DONE]\n\n";
const COMPLETION_ID: &str = "chatcmpl-aiden-e2e";
const STREAM_ID: &str = "chatcmpl-aiden-e2e-stream";

/// A `writeCompletion` reply.
enum Reply {
    Text(String),
    Tool { id: String, name: String, arguments: Object },
}

fn serve(shared: &Shared, mut stream: TcpStream) {
    drop(stream.set_nodelay(true));
    let request = match http::read_request(&stream, MAX_REQUEST_BYTES) {
        Ok(request) => request,
        Err(error) => {
            drop(http::write_response(&mut stream, 500, &json_headers()[1..], &error_body(&error.to_string(), None)));
            return;
        }
    };
    // A write failure means the client went away; nothing to report.
    drop(route(shared, &mut stream, request));
    drop(stream.shutdown(Shutdown::Both));
}

fn route(shared: &Shared, stream: &mut TcpStream, request: http::Request) -> io::Result<()> {
    let capture = |body: Value| CapturedRequest {
        method: request.method.clone(),
        url: request.url.clone(),
        headers: request.headers.clone(),
        body,
    };
    let (method, url) = (request.method.as_str(), request.url.as_str());
    let url = url.strip_prefix("/openrouter.ai/api").or_else(|| url.strip_prefix("/openrouter.ai")).unwrap_or(url);
    let listed = &shared.listed_models;
    let field = |model: &Value, key: &str| model.as_object().and_then(|o| o.get(key)).cloned().unwrap_or(Value::Null);
    let listing = match (method, url) {
        ("GET", "/api/v1/models") => Some(json!({ "models": Value::Array(listed.clone()) })),
        ("GET", "/api/v0/models") => Some(json!({
            "data": listed.iter().map(|m| json!({ "id": field(m, "key"), "state": field(m, "state") })).collect::<Vec<_>>(),
        })),
        ("GET", "/v1/models") => Some(json!({
            "data": listed.iter().map(|m| json!({ "id": field(m, "key"), "type": "llm" })).collect::<Vec<_>>(),
        })),
        _ => None,
    };
    if let Some(listing) = listing {
        shared.lock().requests.push(capture(Value::Null));
        return http::write_response(stream, 200, &json_headers(), aiden_json::to_string(&listing).as_bytes());
    }
    if method == "POST" && url == "/v1/chat/completions" {
        let body = if request.body.is_empty() {
            Value::Null
        } else {
            match aiden_json::parse_bytes(&request.body) {
                Ok(body) => body,
                Err(error) => {
                    return http::write_response(
                        stream,
                        500,
                        &json_headers()[1..],
                        &error_body(&error.to_string(), None),
                    );
                }
            }
        };
        shared.lock().requests.push(capture(body.clone()));
        return complete(shared, stream, &body);
    }
    // The three routes of a llama.cpp server that a classification reads; every letter is one token.
    if method == "POST" && matches!(url, "/tokenize" | "/apply-template" | "/completion") {
        let body = aiden_json::parse_bytes(&request.body).unwrap_or(Value::Null);
        let content = body.get("content").and_then(Value::as_str).unwrap_or_default();
        let answer = match url {
            "/tokenize" => json!({ "tokens": content.chars().map(u32::from).collect::<Vec<_>>() }),
            "/apply-template" => json!({ "prompt": "Classify" }),
            _ => json!({ "completion_probabilities": [{ "top_logprobs": [
                { "id": 65, "logprob": -0.1 }, { "id": 66, "logprob": -2.5 },
            ] }] }),
        };
        shared.lock().requests.push(capture(body));
        return http::write_response(stream, 200, &json_headers(), aiden_json::to_string(&answer).as_bytes());
    }
    let message = format!("Unhandled E2E route: {method} {url}");
    http::write_response(stream, 404, &json_headers()[1..], &error_body(&message, None))
}

/// `JSON.stringify(value ?? "")` with `undefined` as `None`.
fn stringify_or_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "\"\"".to_owned(),
        Some(v) => aiden_json::to_string(v),
    }
}

fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.to_string(),
        other => stringify_or_empty(other),
    }
}

/// pi-ai forwards tool-result images as a follow-up user message, and Aiden follows a prompt
/// with hidden host messages (a chat state update, a turn note); none of those is the prompt.
fn host_carrier(content: Option<&Value>) -> bool {
    let text = content_text(content);
    if text.contains("Attached image(s) from tool result:") {
        return true;
    }
    let rest = text.strip_prefix(r#"[{"type":"text","text":""#).unwrap_or(&text);
    rest.starts_with("<state_update>") || rest.starts_with("<turn_note>")
}

fn complete(shared: &Shared, stream: &mut TcpStream, body: &Value) -> io::Result<()> {
    let completion = body.as_object();
    let messages: Vec<&Object> = completion
        .and_then(|c| c.get("messages"))
        .and_then(Value::as_array)
        .map(|m| m.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default();
    let tools: Vec<&Value> = completion
        .and_then(|c| c.get("tools"))
        .and_then(Value::as_array)
        .map(|t| t.iter().collect())
        .unwrap_or_default();
    let has_tools = !tools.is_empty();
    let role = |m: &Object| m.get("role").and_then(Value::as_str).map(str::to_owned);
    let latest_user =
        messages.iter().rev().find(|m| role(m).as_deref() == Some("user") && !host_carrier(m.get("content")));
    let user_text = content_text(latest_user.and_then(|m| m.get("content")));

    let mut inner = shared.lock();

    if !has_tools
        && let Some(limit) =
            inner.tool_free_failures.iter_mut().find(|l| l.remaining > 0 && user_text.contains(&l.prompt))
    {
        limit.remaining -= 1;
        let (status, mut headers) = (limit.status, limit.headers.clone());
        let holding = inner.holding.then_some(inner.release_generation);
        drop(inner);
        if let Some(generation) = holding {
            let mut inner = shared.lock();
            while inner.release_generation == generation && !inner.shutting_down {
                inner = shared.wait(inner);
            }
        }
        headers.push(("content-type".to_owned(), "application/json; charset=utf-8".to_owned()));
        return http::write_response(
            stream,
            status,
            &headers,
            &error_body("The fixture turned this request away", Some("fixture_error")),
        );
    }

    if !has_tools && let Some(index) = inner.tool_free.iter().position(|a| user_text.contains(&a.prompt)) {
        let answer = &mut inner.tool_free[index];
        let text = answer.text.clone();
        let used_up = answer.remaining.as_mut().is_some_and(|remaining| {
            *remaining -= 1;
            *remaining == 0
        });
        if used_up {
            inner.tool_free.remove(index);
        }
        return send_completion(shared, inner, stream, Reply::Text(text), &user_text);
    }

    for (is_rate_limit, error_type, message) in [
        (true, "rate_limit_exceeded", "Rate limit reached for requests"),
        (false, "fixture_error", "The fixture turned this request away"),
    ] {
        if !has_tools {
            break;
        }
        let list = if is_rate_limit { &mut inner.rate_limits } else { &mut inner.failures };
        if let Some(limit) = list.iter_mut().find(|l| l.remaining > 0 && user_text.contains(&l.prompt)) {
            limit.remaining -= 1;
            let mut headers: Vec<(String, String)> =
                limit.headers.iter().filter(|(n, _)| !n.eq_ignore_ascii_case("content-type")).cloned().collect();
            headers.push(("content-type".to_owned(), "application/json; charset=utf-8".to_owned()));
            let status = limit.status;
            drop(inner);
            // 413 is how a provider says that the conversation is too long for its model.
            let (message, error_type) = match status {
                413 => ("This model's maximum context length is 32768 tokens.", "context_length_exceeded"),
                _ => (message, error_type),
            };
            return http::write_response(stream, status, &headers, &error_body(message, Some(error_type)));
        }
    }

    // A continuation's latest user message is Aiden's request to continue, so a cut-off script
    // follows the whole conversation, not that message.
    let conversation = aiden_json::to_string(&Value::Array(
        messages
            .iter()
            .filter(|m| role(m).as_deref() == Some("user"))
            .map(|m| m.get("content").cloned().unwrap_or(Value::Null))
            .collect(),
    ));
    if has_tools
        && let Some((_, parts)) =
            inner.cut_offs.iter_mut().find(|(p, parts)| !parts.is_empty() && conversation.contains(p.as_str()))
    {
        let part = parts.remove(0);
        drop(inner);
        let text = chunk(STREAM_ID, json!({ "role": "assistant", "content": part.text }), None);
        if part.end == CutOffEnd::Break {
            let mut headers = sse_headers();
            headers.push(("transfer-encoding".to_owned(), "chunked".to_owned()));
            http::write_head(stream, 200, &headers)?;
            write!(stream, "{:x}\r\n{text}\r\n", text.len())?;
            return stream.flush();
        }
        http::write_head(stream, 200, &sse_headers())?;
        stream.write_all(text.as_bytes())?;
        stream.flush()?;
        let reason = match part.end {
            CutOffEnd::Drop | CutOffEnd::Break => return Ok(()),
            CutOffEnd::Length => "length",
            CutOffEnd::Stop => "stop",
        };
        stream.write_all(chunk(STREAM_ID, json!({}), Some(reason)).as_bytes())?;
        stream.write_all(DONE.as_bytes())?;
        return stream.flush();
    }

    if has_tools && let Some(index) = inner.streamed.iter().position(|r| !r.attached && user_text.contains(&r.prompt)) {
        inner.streamed[index].attached = true;
        drop(inner);
        http::write_head(stream, 200, &sse_headers())?;
        stream.write_all(chunk(STREAM_ID, json!({ "role": "assistant", "content": "" }), None).as_bytes())?;
        stream.flush()?;
        return stream_reply(shared, stream, index);
    }

    // A title request can quote the prompt but has no tool definitions. Only the agent
    // completion with its actual available schema consumes a script.
    if has_tools && let Some(slot) = inner.scenarios.iter_mut().find(|s| user_text.contains(&s.script.prompt)) {
        let reply = advance_scenario(slot, &messages, &tools);
        return send_completion(shared, inner, stream, reply, &user_text);
    }

    send_completion(shared, inner, stream, Reply::Text(E2E_ASSISTANT_RESPONSE.to_owned()), &user_text)
}

fn advance_scenario(slot: &mut ScenarioSlot, messages: &[&Object], tools: &[&Value]) -> Reply {
    let id = slot.id.clone();
    let prefix = format!("{id}-");
    let mut results: Vec<(String, Value)> = Vec::new();
    for message in messages {
        let is_tool = message.get("role").and_then(Value::as_str) == Some("tool");
        let call_id = message.get("tool_call_id").and_then(Value::as_str);
        if is_tool && let Some(call_id) = call_id.filter(|c| c.starts_with(&prefix)) {
            let content = message.get("content").cloned().unwrap_or(Value::Null);
            // A Map keeps the last value for a repeated key, at the first key's position.
            match results.iter_mut().find(|(k, _)| k == call_id) {
                Some(entry) => entry.1 = content,
                None => results.push((call_id.to_owned(), content)),
            }
        }
    }
    let result = |key: &str| results.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let calls = &slot.script.calls;
    let mut next = 0;
    while next < calls.len() && result(&format!("{id}-{next}")).is_some() {
        next += 1;
    }
    slot.state.results = calls[..next]
        .iter()
        .enumerate()
        .map(|(i, call)| (call.name.clone(), result(&format!("{id}-{i}")).unwrap_or(Value::Null)))
        .collect();
    if next == calls.len() {
        slot.state.completed = true;
        return Reply::Text(slot.script.final_text.clone());
    }
    let call = calls[next].clone();
    let tool_name = |tool: &Value| {
        tool.as_object()
            .and_then(|t| t.get("function"))
            .and_then(Value::as_object)
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    if !tools.iter().any(|t| tool_name(t).as_deref() == Some(call.name.as_str())) {
        // A tool held back until loaded: load it first, as a real model does from the
        // `load_tools` catalog, then make the scripted call.
        let load_id = format!("{id}-load-{next}");
        let catalog = tools
            .iter()
            .find(|t| tool_name(t).as_deref() == Some("load_tools"))
            .and_then(|t| t.as_object())
            .and_then(|t| t.get("function"))
            .and_then(Value::as_object)
            .and_then(|f| f.get("description"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let loaded = messages.iter().any(|m| {
            m.get("role").and_then(Value::as_str) == Some("tool")
                && m.get("tool_call_id").and_then(Value::as_str) == Some(load_id.as_str())
        });
        if !loaded && catalog.contains(&format!("- {}:", call.name)) {
            let arguments: Object = [("names", json!([call.name]))].into_iter().collect();
            return Reply::Tool { id: load_id, name: "load_tools".to_owned(), arguments };
        }
        let error = format!("The real generation did not advertise required tool {}.", call.name);
        slot.state.error = Some(error.clone());
        return Reply::Text(error);
    }
    // Correlate progress with returned call IDs so a retried request cannot skip an action or
    // consume a second queued scenario.
    if slot.state.issued_tool_names.len() == next {
        slot.state.issued_tool_names.push(call.name.clone());
    }
    Reply::Tool { id: format!("{id}-{next}"), name: call.name, arguments: call.arguments }
}

/// `writeCompletion`, holding the finish while completions are held.
fn send_completion(
    shared: &Shared,
    inner: MutexGuard<'_, Inner>,
    stream: &mut TcpStream,
    reply: Reply,
    prompt: &str,
) -> io::Result<()> {
    let holding = inner.holding.then_some(inner.release_generation);
    let silent = inner.silent;
    drop(inner);
    let wait_for_release = || {
        let Some(generation) = holding else { return };
        let mut inner = shared.lock();
        while inner.release_generation == generation && !inner.shutting_down {
            inner = shared.wait(inner);
        }
    };
    let (delta, reason) = match &reply {
        Reply::Text(text) => (json!({ "role": "assistant", "content": text }), "stop"),
        Reply::Tool { id, name, arguments } => (
            json!({
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": aiden_json::to_string(&Value::Object(arguments.clone())) },
                }],
            }),
            "tool_calls",
        ),
    };
    http::write_head(stream, 200, &sse_headers())?;
    stream.flush()?;
    if silent {
        wait_for_release();
    }
    stream.write_all(chunk(COMPLETION_ID, delta, None).as_bytes())?;
    stream.flush()?;
    if !silent {
        wait_for_release();
    }
    stream.write_all(chunk(COMPLETION_ID, json!({}), Some(reason)).as_bytes())?;
    let billed = shared.lock().billed.as_ref().filter(|bill| prompt.contains(&bill.prompt)).map(|bill| bill.usd);
    if let Some(usd) = billed {
        let usage = json!({ "prompt_tokens": 8, "completion_tokens": 2, "cost": usd, "is_byok": false });
        let bill = json!({ "id": COMPLETION_ID, "model": E2E_MODEL_ID, "choices": [], "usage": usage });
        stream.write_all(format!("data: {}\n\n", aiden_json::to_string(&bill)).as_bytes())?;
    }
    stream.write_all(DONE.as_bytes())?;
    stream.flush()
}

/// `flushStreamedReply`, looped until the controller finishes the reply.
fn stream_reply(shared: &Shared, stream: &mut TcpStream, index: usize) -> io::Result<()> {
    let opened = shared.lock().closed_streams;
    loop {
        let mut inner = shared.lock();
        loop {
            let reply = &inner.streamed[index];
            if !reply.pending.is_empty()
                || reply.finish_reason.is_some()
                || inner.shutting_down
                || inner.closed_streams != opened
            {
                break;
            }
            inner = shared.wait(inner);
        }
        let shutting_down = inner.shutting_down || inner.closed_streams != opened;
        let reply = &mut inner.streamed[index];
        let pending = std::mem::take(&mut reply.pending);
        let finish = reply.finish_reason;
        drop(inner);
        for delta in pending {
            stream.write_all(chunk(STREAM_ID, delta, None).as_bytes())?;
        }
        if let Some(reason) = finish {
            stream.write_all(chunk(STREAM_ID, json!({}), Some(reason)).as_bytes())?;
            stream.write_all(DONE.as_bytes())?;
            return stream.flush();
        }
        stream.flush()?;
        if shutting_down {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::catalog_key;

    #[test]
    fn catalog_keys_collapse_runs_like_the_ts_regex() {
        assert_eq!(catalog_key("Qwen3 Coder 30B (MLX)"), "qwen3-coder-30b-mlx-");
        assert_eq!(catalog_key("GPT-OSS 20b.v2"), "gpt-oss-20b.v2");
    }
}
