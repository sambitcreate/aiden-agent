//! Shared local HTTP SSE mock provider and daemon test harness for `serve_daemon_turns`.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::AgentMessage;
use aiden_core::EnvSnapshot;
use aiden_hooks::service::{HookService, HookServiceDeps};
use aiden_hooks::types::{HookScope, fence_as_data};
use aiden_hooks::workspace_chat::{hook_context_message, hook_turn_context_text};
use aiden_json::{Value, json};
use aiden_server::daemon_turns::{
    CLI_APP_TOPICS, CLI_COMMANDS, CliModelRuntime, CliWorkspace, DELETED_WORKING_DIRECTORY_MESSAGE,
    DaemonApprovalDecision, DaemonChats, DaemonChatsOptions, DaemonStoragePort, DaemonTurnLease, DaemonTurnOwnerClient,
    DaemonTurnStartParams, DiagnosticLogger, DiskDaemonStorage, SERVE_USAGE, VisualDrawing, WarmingTimer,
    WorkspaceAccess, acquire_lease, atomic_json, cli_app_topic_snapshot, create_daemon_chat, read_json_optional,
    resolve_cli_agent_dir, static_cli_answer, unknown_command_message, workspace_command, write_stdout_quiet_on_epipe,
};
use aiden_server::serve_lifetime::DaemonLaunchSpec;
use aiden_server::serve_parity::mcp_and_oauth::migrate_aiden_mcp_config_once;
use aiden_server::serve_startup::{ServeCommandContext, serve_command};
use tokio::sync::{Notify, Semaphore};

/// Scripted HTTP response action for the mock provider.
pub type StepFn = Box<dyn FnOnce(&mut TcpStream, &Value, &HashMap<String, String>) + Send + 'static>;

/// One captured provider HTTP request.
#[derive(Debug, Clone)]
pub struct CapturedRequest {
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Value,
}

/// Real local TCP HTTP/1.1 SSE mock server supporting OpenAI Completions, Anthropic Messages,
/// Google Generative AI, hanging streams, and HTTP 400 rejections.
pub struct MockProviderServer {
    pub base_url: String,
    steps: Arc<Mutex<VecDeque<StepFn>>>,
    requests: Arc<Mutex<Vec<CapturedRequest>>>,
    req_notify: Arc<Notify>,
    shutdown: Arc<AtomicBool>,
    anthropic_default: bool,
}

impl MockProviderServer {
    pub fn start(anthropic_default: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();

        let steps: Arc<Mutex<VecDeque<StepFn>>> = Arc::default();
        let requests: Arc<Mutex<Vec<CapturedRequest>>> = Arc::default();
        let req_notify = Arc::new(Notify::new());
        let shutdown = Arc::new(AtomicBool::new(false));

        let steps_bg = Arc::clone(&steps);
        let reqs_bg = Arc::clone(&requests);
        let notify_bg = Arc::clone(&req_notify);
        let shut_bg = Arc::clone(&shutdown);

        std::thread::spawn(move || {
            while !shut_bg.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let steps_c = Arc::clone(&steps_bg);
                        let reqs_c = Arc::clone(&reqs_bg);
                        let notify_c = Arc::clone(&notify_bg);
                        std::thread::spawn(move || {
                            handle_conn(stream, steps_c, reqs_c, notify_c, anthropic_default);
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::park_timeout(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            base_url: format!("http://127.0.0.1:{}", addr.port()),
            steps,
            requests,
            req_notify,
            shutdown,
            anthropic_default,
        }
    }

    pub fn push_step(&self, step: StepFn) {
        self.steps.lock().unwrap().push_back(step);
    }

    pub fn requests(&self) -> Vec<CapturedRequest> {
        self.requests.lock().unwrap().clone()
    }

    pub fn request_bodies(&self) -> Vec<Value> {
        self.requests.lock().unwrap().iter().map(|r| r.body.clone()).collect()
    }

    pub fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    pub async fn wait_for_requests(&self, count: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let notified = self.req_notify.notified();
            if self.request_count() >= count {
                return;
            }
            tokio::select! {
                () = notified => {}
                () = tokio::time::sleep_until(deadline) => {
                    panic!("Timed out waiting for {count} requests (got {})", self.request_count());
                }
            }
        }
    }
}

impl Drop for MockProviderServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }
}

fn handle_conn(
    mut stream: TcpStream,
    steps: Arc<Mutex<VecDeque<StepFn>>>,
    requests: Arc<Mutex<Vec<CapturedRequest>>>,
    req_notify: Arc<Notify>,
    anthropic_default: bool,
) {
    stream.set_nonblocking(false).ok();
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let Ok(read_clone) = stream.try_clone() else { return };
    let mut reader = BufReader::new(read_clone);

    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_owned();

    let mut headers = HashMap::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_owned();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }

    let mut body_bytes = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body_bytes).ok();
    }
    let body_text = String::from_utf8_lossy(&body_bytes);
    let body = aiden_json::parse(&body_text).unwrap_or(Value::Null);

    requests.lock().unwrap().push(CapturedRequest { path, headers: headers.clone(), body: body.clone() });
    req_notify.notify_waiters();

    let step = steps
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| if anthropic_default { anthropic_reply("Done") } else { reply("Done") });
    step(&mut stream, &body, &headers);
}

fn write_sse_headers(stream: &mut TcpStream) {
    stream
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        )
        .ok();
    stream.flush().ok();
}

fn openai_chunk(delta: Value, finish: Option<&str>) -> String {
    let finish_val = finish.map_or(Value::Null, Value::from);
    format!(
        "data: {}\n\n",
        aiden_json::to_string(&json!({
            "id": "test",
            "object": "chat.completion.chunk",
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish_val }]
        }))
    )
}

fn openai_usage(prompt_tokens: u64) -> String {
    format!(
        "data: {}\n\n",
        aiden_json::to_string(&json!({
            "id": "test",
            "object": "chat.completion.chunk",
            "choices": [],
            "usage": {
                "prompt_tokens": prompt_tokens,
                "completion_tokens": 4,
                "total_tokens": prompt_tokens + 4
            }
        }))
    )
}

pub fn reply(text: &str) -> StepFn {
    reply_at_context(text, 10)
}

pub fn reply_at_context(text: &str, prompt_tokens: u64) -> StepFn {
    let text = text.to_owned();
    Box::new(move |stream, _, _| {
        write_sse_headers(stream);
        stream.write_all(openai_chunk(json!({"role": "assistant", "content": text}), None).as_bytes()).ok();
        stream.write_all(openai_chunk(json!({}), Some("stop")).as_bytes()).ok();
        stream.write_all(openai_usage(prompt_tokens).as_bytes()).ok();
        stream.write_all(b"data: [DONE]\n\n").ok();
        stream.flush().ok();
    })
}

pub fn large_prompt_reply(text: &str) -> StepFn {
    reply_at_context(text, 200_000)
}

pub fn call_tool(name: &str, args: Value) -> StepFn {
    call_tools(vec![(name.to_owned(), args)])
}

pub fn call_tools(calls: Vec<(String, Value)>) -> StepFn {
    call_tools_at_context(calls, 10)
}

pub fn call_tools_at_context(calls: Vec<(String, Value)>, prompt_tokens: u64) -> StepFn {
    Box::new(move |stream, _, _| {
        write_sse_headers(stream);
        let arr: Vec<Value> = calls
            .iter()
            .enumerate()
            .map(|(i, (name, args))| {
                json!({
                    "index": i,
                    "id": format!("call_{}", i + 1),
                    "type": "function",
                    "function": { "name": name, "arguments": aiden_json::to_string(args) }
                })
            })
            .collect();
        stream
            .write_all(openai_chunk(json!({"role": "assistant", "tool_calls": Value::Array(arr)}), None).as_bytes())
            .ok();
        stream.write_all(openai_chunk(json!({}), Some("tool_calls")).as_bytes()).ok();
        stream.write_all(openai_usage(prompt_tokens).as_bytes()).ok();
        stream.write_all(b"data: [DONE]\n\n").ok();
        stream.flush().ok();
    })
}

pub fn hang_after(text: &str) -> StepFn {
    let text = text.to_owned();
    Box::new(move |stream, _, _| {
        write_sse_headers(stream);
        stream.write_all(openai_chunk(json!({"role": "assistant", "content": text}), None).as_bytes()).ok();
        stream.flush().ok();
        // Stay open until client disconnects or up to 10s so cancel / shutdown tests observe mid-stream state.
        let mut buf = [0u8; 16];
        stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
        stream.read_exact(&mut buf).ok();
    })
}

/// One whole reply: its message, why it ended and what the provider counted.
pub fn answer(message: Value, finish: &'static str, usage: Value) -> StepFn {
    Box::new(move |stream, _, _| {
        write_sse_headers(stream);
        let counted = json!({ "id": "test", "object": "chat.completion.chunk", "choices": [], "usage": usage });
        let body = [
            openai_chunk(message, None),
            openai_chunk(json!({}), Some(finish)),
            format!("data: {}\n\ndata: [DONE]\n\n", aiden_json::to_string(&counted)),
        ];
        stream.write_all(body.concat().as_bytes()).ok();
        stream.flush().ok();
    })
}

/// The provider refuses the request with an HTTP `status`, such as `"529 Overloaded"`.
pub fn fail(status: &'static str, message: &'static str) -> StepFn {
    Box::new(move |stream, _, _| {
        let body = aiden_json::to_string(&json!({ "error": { "message": message } }));
        let head = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}", body.len());
        stream.write_all(format!("{head}\r\nConnection: close\r\n\r\n{body}").as_bytes()).ok();
        stream.flush().ok();
    })
}

pub fn reject() -> StepFn {
    refuse("400 Bad Request", "Rejected".to_owned())
}

/// A gateway that repeats the key it refused.
pub fn refuse_key(key: &str) -> StepFn {
    refuse("401 Unauthorized", format!("401 Invalid key: {key}"))
}

fn refuse(status: &'static str, message: String) -> StepFn {
    Box::new(move |stream, _, _| {
        let body = aiden_json::to_string(&json!({ "error": { "message": message } }));
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(resp.as_bytes()).ok();
        stream.flush().ok();
    })
}

fn anthropic_event(ev_type: &str, data: Value) -> String {
    let mut obj = data.as_object().cloned().unwrap_or_default();
    obj.insert("type", Value::from(ev_type));
    format!("event: {ev_type}\ndata: {}\n\n", aiden_json::to_string(&Value::Object(obj)))
}

pub fn anthropic_reply(text: &str) -> StepFn {
    anthropic_reply_at_context(text, 10)
}

pub fn anthropic_reply_at_context(text: &str, input_tokens: u64) -> StepFn {
    let text = text.to_owned();
    Box::new(move |stream, _, _| {
        write_sse_headers(stream);
        stream
            .write_all(
                anthropic_event(
                    "message_start",
                    json!({
                        "message": {
                            "id": format!("msg_{text}"),
                            "type": "message",
                            "role": "assistant",
                            "model": "test",
                            "content": [],
                            "stop_reason": null,
                            "usage": { "input_tokens": input_tokens, "output_tokens": 0 }
                        }
                    }),
                )
                .as_bytes(),
            )
            .ok();
        stream
            .write_all(
                anthropic_event(
                    "content_block_start",
                    json!({ "index": 0, "content_block": { "type": "text", "text": "" } }),
                )
                .as_bytes(),
            )
            .ok();
        stream
            .write_all(
                anthropic_event(
                    "content_block_delta",
                    json!({ "index": 0, "delta": { "type": "text_delta", "text": text } }),
                )
                .as_bytes(),
            )
            .ok();
        stream.write_all(anthropic_event("content_block_stop", json!({ "index": 0 })).as_bytes()).ok();
        stream
            .write_all(
                anthropic_event(
                    "message_delta",
                    json!({ "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 4 } }),
                )
                .as_bytes(),
            )
            .ok();
        stream.write_all(anthropic_event("message_stop", json!({})).as_bytes()).ok();
        stream.flush().ok();
    })
}

pub fn anthropic_call_tool(name: &str, args: Value) -> StepFn {
    let name = name.to_owned();
    Box::new(move |stream, _, _| {
        write_sse_headers(stream);
        stream
            .write_all(
                anthropic_event(
                    "message_start",
                    json!({
                        "message": {
                            "id": format!("msg_{name}"),
                            "type": "message",
                            "role": "assistant",
                            "model": "test",
                            "content": [],
                            "stop_reason": null,
                            "usage": { "input_tokens": 10, "output_tokens": 0 }
                        }
                    }),
                )
                .as_bytes(),
            )
            .ok();
        stream
            .write_all(
                anthropic_event(
                    "content_block_start",
                    json!({ "index": 0, "content_block": { "type": "tool_use", "id": "toolu_1", "name": name, "input": {} } }),
                )
                .as_bytes(),
            )
            .ok();
        stream
            .write_all(
                anthropic_event(
                    "content_block_delta",
                    json!({ "index": 0, "delta": { "type": "input_json_delta", "partial_json": aiden_json::to_string(&args) } }),
                )
                .as_bytes(),
            )
            .ok();
        stream.write_all(anthropic_event("content_block_stop", json!({ "index": 0 })).as_bytes()).ok();
        stream
            .write_all(
                anthropic_event(
                    "message_delta",
                    json!({ "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 4 } }),
                )
                .as_bytes(),
            )
            .ok();
        stream.write_all(anthropic_event("message_stop", json!({})).as_bytes()).ok();
        stream.flush().ok();
    })
}

/// Complete daemon fixture (`fixture(t, options)` in `daemon-turns.test.mjs`).
pub struct DaemonFixture {
    pub _tmp: tempfile::TempDir,
    pub dir: PathBuf,
    pub daemon: Arc<DaemonChats>,
    pub workspace: CliWorkspace,
    pub server: MockProviderServer,
    pub provider_id: String,
}

/// The time between two cache refreshes, which passes only when the test says so.
#[derive(Clone)]
pub struct WarmingClock(Arc<Semaphore>);

impl WarmingClock {
    pub fn stopped() -> Self {
        Self(Arc::new(Semaphore::new(0)))
    }

    /// Lets the time of `refreshes` refreshes pass.
    pub fn pass(&self, refreshes: usize) {
        self.0.add_permits(refreshes);
    }

    fn timer(&self) -> WarmingTimer {
        let passed = Arc::clone(&self.0);
        Arc::new(move |_| {
            let passed = Arc::clone(&passed);
            Box::pin(async move { passed.acquire().await.unwrap().forget() })
        })
    }
}

#[derive(Default)]
pub struct FixtureOptions {
    pub access: Option<WorkspaceAccess>,
    pub anthropic: bool,
    pub model_patch: Option<Value>,
    pub hooks: Option<Value>,
    pub storage: Option<Arc<dyn DaemonStoragePort>>,
    pub watchdog_inactivity: Option<Duration>,
    pub watchdog_max_duration: Option<Duration>,
    pub approval_expiry: Option<Duration>,
    pub warming_clock: Option<WarmingClock>,
    pub env: Option<EnvSnapshot>,
    pub max_retained_run_journals: Option<usize>,
    pub on_diagnostic: Option<DiagnosticLogger>,
    pub visual_drawing: VisualDrawing,
}

impl DaemonFixture {
    pub async fn new(opts: FixtureOptions) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path()).unwrap();
        let server = MockProviderServer::start(opts.anthropic);
        let provider_id = if opts.anthropic { "anthropic" } else { "cli-test" }.to_owned();
        let mut model = json!({
            "id": "test",
            "name": "Test",
            "reasoning": false,
            "input": ["text"],
            "contextWindow": 32000,
            "maxTokens": 4096,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 }
        });
        if let Some(Value::Object(patch)) = opts.model_patch
            && let Value::Object(ref mut m) = model
        {
            for (k, v) in patch {
                m.insert(k, v);
            }
        }
        let provider_cfg = if opts.anthropic {
            json!({
                "api": "anthropic-messages",
                "baseUrl": format!("{}/api.anthropic.com", server.base_url),
                "apiKey": "test-only",
                "models": [model]
            })
        } else {
            json!({
                "api": "openai-completions",
                "baseUrl": format!("{}/v1", server.base_url),
                "apiKey": "test-only",
                "models": [model]
            })
        };
        let mut providers_obj = aiden_json::Object::new();
        providers_obj.insert(provider_id.as_str(), provider_cfg);
        atomic_json(&dir.join("models.json"), &json!({ "providers": Value::Object(providers_obj) })).unwrap();

        let dir_str = dir.to_string_lossy().into_owned();
        let ws = workspace_command(&dir, &["add", &dir_str]).unwrap();
        let access = opts.access.unwrap_or(WorkspaceAccess::Full);
        let workspace = workspace_command(&dir, &["access", &ws.id, access.as_str()]).unwrap();

        let mut daemon_opts = DaemonChatsOptions::default();
        if let Some(storage) = opts.storage {
            daemon_opts.storage = storage;
        }
        if let Some(inactivity) = opts.watchdog_inactivity {
            daemon_opts.watchdog_inactivity = inactivity;
        }
        if let Some(max_dur) = opts.watchdog_max_duration {
            daemon_opts.watchdog_max_duration = max_dur;
        }
        if let Some(expiry) = opts.approval_expiry {
            daemon_opts.approval_expiry = expiry;
        }
        if let Some(clock) = opts.warming_clock {
            daemon_opts.warming_timer = clock.timer();
        }
        if let Some(env) = opts.env {
            daemon_opts.env = env;
        }
        if let Some(cap) = opts.max_retained_run_journals {
            daemon_opts.max_retained_run_journals = cap;
        }
        daemon_opts.visual_drawing = opts.visual_drawing;
        if let Some(diag) = opts.on_diagnostic {
            daemon_opts.on_diagnostic = Some(diag);
        }
        let daemon = DaemonChats::with_options(&dir, daemon_opts);
        if let Some(hooks) = opts.hooks {
            let svc = start_cli_hooks(&dir, &hooks).await.unwrap();
            daemon.set_hook_service(svc);
        }

        Self { _tmp: tmp, dir, daemon, workspace, server, provider_id }
    }
}

/// Test-only helper: writes `<workspace>/.aiden/hooks.json`, explicitly approves every workspace
/// hook in `HookService` for the test fixture, and returns the live service.
pub async fn start_cli_hooks(workspace_dir: &Path, hooks_json: &Value) -> Result<Arc<HookService>, String> {
    let aiden_dir = workspace_dir.join(".aiden");
    std::fs::create_dir_all(&aiden_dir).map_err(|e| e.to_string())?;
    let hooks_file = aiden_dir.join("hooks.json");
    let body = json!({ "hooks": hooks_json });
    std::fs::write(&hooks_file, format!("{}\n", aiden_json::to_string(&body))).map_err(|e| e.to_string())?;
    let mut deps = HookServiceDeps::new(workspace_dir.join("hooks-state"), workspace_dir.to_path_buf());
    deps.env = BTreeMap::from([
        ("PATH".to_owned(), "/usr/bin:/bin:/usr/sbin:/sbin".to_owned()),
        ("HOME".to_owned(), workspace_dir.to_string_lossy().into_owned()),
    ]);
    let service = Arc::new(HookService::new(deps));
    service.load().await?;
    let ws_scope = HookScope::Workspace { workspace_root: workspace_dir.to_string_lossy().into_owned() };
    let list = service.list_hooks(Some(&[ws_scope])).await?;
    for hook in &list.hooks {
        drop(service.approve_digest(&hook.id, &hook.digest).await);
    }
    Ok(service)
}

/// Test-only helper reproducing desktop/daemon hook prompt framing via `aiden-hooks`.
pub fn expected_hook_context_text(hook_name: &str, additional_context: &str) -> Option<String> {
    let fenced = fence_as_data(&format!("Context from hook \"{hook_name}\""), additional_context);
    let combined = hook_turn_context_text(&[Some(fenced.as_str())])?;
    let msg = hook_context_message(&combined, 0.0);
    match msg {
        AgentMessage::Custom(c) => Some(c.content.text("")),
        _ => Some(combined),
    }
}

/// Writes an executable POSIX shell wrapper that `exec`s this test binary in CLI subprocess mode
/// without leaking CLI arguments to libtest.
pub fn write_cli_wrapper(path: &Path) -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    let exe_str = exe.to_string_lossy().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\nexport AIDEN_DAEMON_TURNS_CLI_MODE=cli\nARGS=\"\"\nSEP=$(printf '\\037')\nfor a in \"$@\"; do\n  if [ -z \"$ARGS\" ]; then ARGS=\"$a\"; else ARGS=\"$ARGS$SEP$a\"; fi\ndone\nexport AIDEN_DAEMON_TURNS_CLI_ARGS=\"$ARGS\"\nexec '{exe_str}' --exact serve_daemon_turns_cli_harness_entry --nocapture\n"
    );
    std::fs::write(path, script).expect("write CLI wrapper");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod CLI wrapper");
    path.to_path_buf()
}

/// Runs one real subprocess CLI invocation for `tests/serve_daemon_turns/runtime.rs`.
pub fn run_cli_harness_process(args: &[String]) -> i32 {
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    if let Some(answer) = static_cli_answer(&argv, None) {
        let mut out = std::io::stdout();
        if let Err(err) = write_stdout_quiet_on_epipe(&mut out, &answer) {
            eprintln!("{err}");
            return 1;
        }
        return 0;
    }
    if std::env::current_dir().is_err() {
        eprintln!("{DELETED_WORKING_DIRECTORY_MESSAGE}");
        return 1;
    }
    let first = argv.first().copied();
    if !first.is_some_and(|cmd| CLI_COMMANDS.contains(&cmd)) {
        eprintln!("{}", unknown_command_message(first));
        return 1;
    }
    let env = EnvSnapshot::capture_all();
    let agent_dir = resolve_cli_agent_dir(&env);
    std::fs::create_dir_all(&agent_dir).ok();
    match migrate_aiden_mcp_config_once(&agent_dir) {
        Ok(warnings) => warnings.iter().for_each(|warning| eprintln!("{warning}")),
        Err(error) => eprintln!("aiden: MCP migration deferred ({error})"),
    }
    let rest = &argv[1..];
    match argv[0] {
        "serve" => {
            if matches!(rest, ["--help"] | ["-h"]) {
                let mut out = std::io::stdout();
                drop(write_stdout_quiet_on_epipe(&mut out, SERVE_USAGE));
                return 0;
            }
            let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
            let rest_owned: Vec<String> = rest.iter().map(|s| (*s).to_owned()).collect();
            let wrapper_path = env.get("AIDEN_DAEMON_TURNS_WRAPPER").map(PathBuf::from);
            let daemon_launch = wrapper_path.filter(|p| p.exists()).map(|program| DaemonLaunchSpec {
                program,
                prefix_args: Vec::new(),
                extra_env: Vec::new(),
            });
            let ctx = ServeCommandContext { install_signals: true, daemon_launch, ..ServeCommandContext::default() };
            rt.block_on(async move {
                match serve_command(&agent_dir, &rest_owned, ctx, &env).await {
                    Ok(()) => 0,
                    Err(msg) => {
                        eprintln!("{msg}");
                        1
                    }
                }
            })
        }
        "mcp" => match rest {
            ["list"] => {
                let servers = read_json_optional(&agent_dir.join("aiden-mcp.json"))
                    .ok()
                    .flatten()
                    .filter(Value::is_array)
                    .unwrap_or_else(|| Value::Array(Vec::new()));
                let mut out = std::io::stdout();
                drop(write_stdout_quiet_on_epipe(&mut out, &format!("{}\n", aiden_json::to_string(&servers))));
                0
            }
            _ => {
                eprintln!("Usage: aiden mcp list|presets|add|preset|login|logout|remove");
                1
            }
        },
        "app" => match rest {
            ["status"] => {
                let mut topics = Vec::new();
                for topic in CLI_APP_TOPICS {
                    match cli_app_topic_snapshot(&agent_dir, topic) {
                        Ok(snap) => topics.push(snap),
                        Err(e) => {
                            eprintln!("{e}");
                            return 1;
                        }
                    }
                }
                let mut out = std::io::stdout();
                drop(write_stdout_quiet_on_epipe(
                    &mut out,
                    &format!("{}\n", aiden_json::to_string(&Value::Array(topics))),
                ));
                0
            }
            ["get", topic] => match cli_app_topic_snapshot(&agent_dir, topic) {
                Ok(snap) => {
                    let mut out = std::io::stdout();
                    drop(write_stdout_quiet_on_epipe(&mut out, &format!("{}\n", aiden_json::to_string(&snap))));
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            },
            _ => {
                eprintln!(
                    "Usage: aiden app help [query] | status | get <topic> | set <control> <value> <revision> [operation-id]"
                );
                1
            }
        },
        "provider" => {
            let auth_path = agent_dir.join("auth.json");
            if !auth_path.exists() {
                atomic_json(&auth_path, &json!({})).ok();
            }
            let models_store_path = agent_dir.join("models-store.json");
            if !models_store_path.exists() {
                atomic_json(&models_store_path, &json!({})).ok();
            }
            let runtime = CliModelRuntime::open(&agent_dir).unwrap_or_else(|_| CliModelRuntime::empty());
            let list: Vec<Value> =
                runtime.get_providers().into_iter().map(|p| json!({ "id": p.id, "name": p.name })).collect();
            let mut out = std::io::stdout();
            drop(write_stdout_quiet_on_epipe(&mut out, &format!("{}\n", aiden_json::to_string(&Value::Array(list)))));
            0
        }
        _ => {
            eprintln!("{}", unknown_command_message(first));
            1
        }
    }
}

type FaultAppendFn = Arc<
    dyn Fn(
            &aiden_chats::store::ChatStore,
            &str,
            &Value,
            aiden_chats::store::AppendMeta<'_>,
        ) -> Result<aiden_json::Object, String>
        + Send
        + Sync,
>;
type FaultRemoveFn = Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

/// Convenience storage wrapper for fault-injection tests using the real [`DaemonStoragePort`] trait.
pub struct FaultStorage {
    pub append: Option<FaultAppendFn>,
    pub remove: Option<FaultRemoveFn>,
}

impl DaemonStoragePort for FaultStorage {
    fn append_chat_message(
        &self,
        store: &aiden_chats::store::ChatStore,
        chat_id: &str,
        message: &Value,
        meta: aiden_chats::store::AppendMeta<'_>,
    ) -> Result<aiden_json::Object, String> {
        if let Some(f) = &self.append {
            f(store, chat_id, message, meta)
        } else {
            DiskDaemonStorage.append_chat_message(store, chat_id, message, meta)
        }
    }

    fn remove_session_file(&self, path: &Path) -> Result<(), String> {
        if let Some(f) = &self.remove { f(path) } else { DiskDaemonStorage.remove_session_file(path) }
    }
}

/// Separated agentDir / workspaceDir / relocatedDir fixture (`separatedWorkspaceFixture`).
pub struct SeparatedFixture {
    pub _tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub agent_dir: PathBuf,
    pub ws_dir: PathBuf,
    pub relocated_dir: PathBuf,
    pub daemon: Arc<DaemonChats>,
    pub server: MockProviderServer,
    pub provider_id: String,
}

impl SeparatedFixture {
    pub fn new(anthropic: bool, model_patch: Option<Value>) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let agent_dir = root.join("agent");
        let ws_dir = root.join("workspace");
        let relocated_dir = root.join("relocated");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&ws_dir).unwrap();

        let server = MockProviderServer::start(anthropic);
        let provider_id = if anthropic { "anthropic" } else { "cli-test" }.to_owned();
        let mut model = json!({
            "id": "test",
            "name": "Test",
            "reasoning": false,
            "input": ["text"],
            "contextWindow": 32000,
            "maxTokens": 4096,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 }
        });
        if let Some(Value::Object(patch)) = model_patch
            && let Value::Object(ref mut m) = model
        {
            for (k, v) in patch {
                m.insert(k, v);
            }
        }
        let provider_cfg = if anthropic {
            json!({
                "api": "anthropic-messages",
                "baseUrl": format!("{}/api.anthropic.com", server.base_url),
                "apiKey": "test-only",
                "models": [model]
            })
        } else {
            json!({
                "api": "openai-completions",
                "baseUrl": format!("{}/v1", server.base_url),
                "apiKey": "test-only",
                "models": [model]
            })
        };
        let mut providers_obj = aiden_json::Object::new();
        providers_obj.insert(provider_id.as_str(), provider_cfg);
        atomic_json(&agent_dir.join("models.json"), &json!({ "providers": Value::Object(providers_obj) })).unwrap();

        let daemon = DaemonChats::new(&agent_dir);
        Self { _tmp: tmp, root, agent_dir, ws_dir, relocated_dir, daemon, server, provider_id }
    }
}

pub struct StartedTurn {
    pub lease: DaemonTurnLease,
    pub owner: DaemonTurnOwnerClient,
    pub stream_id: String,
    pub started: bool,
}

pub struct BeginTurnOpts {
    pub stream_id: Option<String>,
    pub owner: Option<DaemonTurnOwnerClient>,
    pub usage_source: String,
    pub text: String,
    pub create: bool,
    pub bot_audience_id: Option<String>,
    pub model: Option<String>,
    pub turn_id: Option<String>,
    pub approvals_unavailable: bool,
    /// The owner allows every memory card as it arrives (`approvingOwnerFor`).
    pub approve_memory: bool,
    /// What the chat stores with the message beside its text.
    pub stored: Value,
    pub thinking_level: Option<String>,
}

impl Default for BeginTurnOpts {
    fn default() -> Self {
        Self {
            stream_id: None,
            owner: None,
            usage_source: "chat".to_owned(),
            text: "Hello".to_owned(),
            create: true,
            bot_audience_id: None,
            model: None,
            turn_id: None,
            approvals_unavailable: false,
            approve_memory: false,
            stored: json!({}),
            thinking_level: None,
        }
    }
}

pub async fn begin_turn(
    daemon: &Arc<DaemonChats>,
    workspace: &CliWorkspace,
    provider_id: &str,
    chat_id: &str,
    opts: BeginTurnOpts,
) -> Result<StartedTurn, String> {
    let stream_id = opts.stream_id.unwrap_or_else(|| format!("stream-{chat_id}"));
    let owner = opts.owner.unwrap_or_else(|| DaemonTurnOwnerClient::new("owner"));
    if opts.approve_memory {
        let (daemon, document_id) = (Arc::downgrade(daemon), owner.document_id.clone());
        owner.on_event(Arc::new(move |channel: &str, payload: &Value| {
            let field = |key: &str| payload.get(key).and_then(Value::as_str).unwrap_or_default();
            if channel == "chat:approval"
                && matches!(field("toolName"), "remember_fact" | "forget_fact")
                && let Some(daemon) = daemon.upgrade()
            {
                daemon.approve(field("approvalId"), DaemonApprovalDecision::Allow, &document_id);
            }
        }));
    }
    if opts.create {
        create_daemon_chat(daemon, chat_id, chat_id, &workspace.id, opts.bot_audience_id.as_deref().map(|_| "bot"))?;
    }
    let lease = daemon
        .begin_chat_turn(chat_id, &stream_id, &owner.document_id)
        .ok_or_else(|| "the turn was not admitted".to_owned())?;
    let mut user_msg = opts.stored.as_object().cloned().unwrap_or_default();
    user_msg.insert("role", Value::from("user"));
    user_msg.insert("content", Value::from(opts.text.as_str()));
    daemon
        .chat_store
        .append_message(chat_id, &Value::Object(user_msg), aiden_chats::store::AppendMeta::default())
        .map_err(|e| e.to_string())?;
    lease.settle_async_work();
    let started = daemon
        .start(
            &stream_id,
            DaemonTurnStartParams {
                chat_id: chat_id.to_owned(),
                workspace_id: workspace.id.clone(),
                provider_id: provider_id.to_owned(),
                model: opts.model.unwrap_or_else(|| "test".to_owned()),
                text: opts.text,
                usage_source: opts.usage_source,
                bot_audience_id: opts.bot_audience_id,
                turn_id: opts.turn_id,
                message_id: None,
                approvals_unavailable: opts.approvals_unavailable,
                thinking_level: opts.thinking_level,
                one_shot: None,
            },
            owner.clone(),
        )
        .await?;
    Ok(StartedTurn { lease, owner, stream_id, started })
}

pub fn assistant_messages(daemon: &DaemonChats, chat_id: &str) -> Vec<Value> {
    let chat = daemon.chat_store.get(chat_id).unwrap().unwrap();
    chat.get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
        .collect()
}

pub fn assert_session_released(daemon: &DaemonChats, chat_id: &str) {
    let lease = acquire_lease(&daemon.session_path(chat_id)).expect("session lease must be released");
    lease.release().unwrap();
}

pub fn tool_result_seen(request: &Value) -> String {
    let msgs = request.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
    let tool_msgs: Vec<Value> =
        msgs.into_iter().filter(|m| m.get("role").and_then(Value::as_str) == Some("tool")).collect();
    aiden_json::to_string(&Value::Array(tool_msgs))
}

pub fn count_cache_markers(value: &Value) -> usize {
    match value {
        Value::Array(arr) => arr.iter().map(count_cache_markers).sum(),
        Value::Object(obj) => {
            obj.iter().map(|(k, v)| if k == "cache_control" { 1 } else { count_cache_markers(v) }).sum()
        }
        _ => 0,
    }
}

pub fn cache_ttls(value: &Value) -> Vec<String> {
    match value {
        Value::Array(arr) => arr.iter().flat_map(cache_ttls).collect(),
        Value::Object(obj) => obj
            .iter()
            .flat_map(|(k, v)| {
                if k == "cache_control" {
                    vec![v.get("ttl").and_then(Value::as_str).unwrap_or("default").to_owned()]
                } else {
                    cache_ttls(v)
                }
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub fn without_cache_markers(value: &Value) -> Value {
    match value {
        Value::Array(arr) => Value::Array(arr.iter().map(without_cache_markers).collect()),
        Value::Object(obj) => {
            let mut out = aiden_json::Object::new();
            for (k, v) in obj {
                if k != "cache_control" {
                    out.insert(k.clone(), without_cache_markers(v));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

pub async fn wait_until(mut cond: impl FnMut() -> bool, label: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !cond() {
        if tokio::time::Instant::now() >= deadline {
            panic!("Timed out waiting for {label}");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

pub fn is_safe_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

pub fn read_json_file(path: &Path) -> Value {
    let text = std::fs::read_to_string(path).unwrap();
    aiden_json::parse(&text).unwrap()
}
