//! port-of: main/services/computer-use/computer-use-foundation.test.ts

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value, json};
use async_trait::async_trait;
use base64::Engine as _;
use regex::Regex;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use aiden_computer_use::binary::{
    CuaDriverInvocation, CuaDriverPathOptions, RunCommandOptions, resolve_cua_driver_installation,
    resolve_vendored_cua_driver_executable, run_cua_driver_command, vendored_cua_driver_notice_path,
};
use aiden_computer_use::contract::{
    CUA_DRIVER_ALLOWED_TOOLS, CuaDriverError, CuaDriverToolInfo, build_cua_driver_environment,
    codesign_verify_arguments, cua_driver_tool_declares_session, parse_cua_driver_tools,
};
use aiden_computer_use::driver::{
    CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES, CUA_DRIVER_MAX_SERVER_MESSAGE_BYTES, CuaDriverCallOptions,
    CuaDriverSessionLike,
};
use aiden_computer_use::fake_driver::{
    ALL_FIXTURE_TOOLS, FakeCuaDriver, UNFORWARDED_TOOLS, pinned_tools_list_envelope, tool_list_entries,
    tool_list_result,
};
use aiden_computer_use::host::{
    BridgeLaunchRequest, BridgePairLauncher, BridgeProcessVerifier, CuaDriverHost, CuaDriverHostOptions,
    DirectoryRemover, SpawnedBridgePair,
};
use aiden_computer_use::session::{AuthenticatedBridgeTransport, CuaDriverSession};

/// Flags of the TS `fake-cua-driver.mjs` fixture this in-process broker/bridge pair honours.
#[derive(Clone, Default)]
struct FakeBridgeConfig {
    /// `--tool-delay-ms` (applies to `health_report`, like the fixture).
    tool_delay: Duration,
    /// `--ready-delay-ms`.
    ready_delay: Duration,
    /// `--start-session-delay-ms`.
    start_session_delay: Duration,
    /// `--reject-caller`.
    reject_caller: bool,
    /// `--fail-start-session`.
    fail_start_session: bool,
    /// `--omit-tool`.
    omit_tool: Option<String>,
    /// `--malformed-tool-catalog`.
    malformed_catalog: bool,
    /// `--stderr-warning`.
    stderr_warning: bool,
}

/// One line of the fixture's `events.jsonl` log.
#[derive(Debug, Clone, Default)]
struct BridgeEvent {
    kind: String,
    /// `command` for spawn events (`broker`/`bridge`), `name` for tool events.
    name: Option<String>,
    session_arg: Option<String>,
    wire_bytes: Option<usize>,
    /// `--launch-lease-socket` argument of a spawn.
    lease_socket: Option<PathBuf>,
    env: Option<BTreeMap<String, String>>,
    pid: Option<u32>,
    had_caller_auth: bool,
}

impl BridgeEvent {
    fn named(kind: &str, name: Option<&str>) -> Self {
        Self { kind: kind.to_owned(), name: name.map(ToOwned::to_owned), ..Self::default() }
    }
}

/// `pngHeaderBase64` from `cua-driver-catalog.mjs`: a 24-byte PNG header carrying width/height.
fn png_header_base64(width: u32, height: u32) -> String {
    let mut header = vec![0u8; 24];
    header[..8].copy_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    header[16..20].copy_from_slice(&width.to_be_bytes());
    header[20..24].copy_from_slice(&height.to_be_bytes());
    base64::engine::general_purpose::STANDARD.encode(header)
}

fn refusal_result(code: &str, message: &str) -> Value {
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": message }],
        "structuredContent": { "status": "refused", "refusal": { "code": code, "message": message } }
    })
}

fn coded_refusal(code: &str, message: &str) -> Value {
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": message }],
        "structuredContent": { "code": code, "effect": "refused" }
    })
}

/// `argumentRefusal` from `cua-driver-catalog.mjs`: the pinned driver's dispatch boundary.
fn argument_refusal(name: &str, args: &Object) -> Option<Value> {
    let Some(entry) = tool_list_entries(&[name]).into_iter().next() else {
        return Some(refusal_result("unknown_tool", &format!("Unknown tool: {name}")));
    };
    let schema = entry.as_object()?.get("inputSchema")?.as_object()?.clone();
    let properties = schema.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
    if schema.get("additionalProperties") == Some(&Value::Bool(false))
        && let Some(unknown) = args.keys().find(|key| !properties.contains_key(key.as_str()))
    {
        return Some(refusal_result("invalid_arguments", &format!("{name}: unknown argument {unknown}")));
    }
    let required = schema.get("required").and_then(Value::as_array).cloned().unwrap_or_default();
    if let Some(missing) = required.iter().filter_map(Value::as_str).find(|key| !args.contains_key(key)) {
        return Some(refusal_result("invalid_arguments", &format!("{name}: missing required {missing}")));
    }
    if let Some(target) = args.get("target") {
        if args.contains_key("pid") || args.contains_key("window_id") || args.contains_key("scope") {
            return Some(coded_refusal(
                "invalid_action_target",
                "target cannot be combined with legacy scope, pid, or window_id fields",
            ));
        }
        let t = target.as_object();
        let int = |key: &str| t.and_then(|o| o.get(key)).and_then(Value::as_f64).is_some_and(|n| n.fract() == 0.0);
        if t.and_then(|o| o.get("kind")).and_then(Value::as_str) != Some("window")
            || !int("pid")
            || !int("window_id")
            || t.map_or(0, Object::len) != 3
        {
            return Some(coded_refusal("invalid_action_target", "window target accepts only kind, pid, and window_id"));
        }
    }
    if let Some(token) = args.get("element_token") {
        let pattern = properties
            .get("element_token")
            .and_then(Value::as_object)
            .and_then(|p| p.get("pattern"))
            .and_then(Value::as_str)
            .unwrap_or("^$");
        let text = token.as_str().map_or_else(|| aiden_json::to_string(token), ToOwned::to_owned);
        if !Regex::new(pattern).unwrap().is_match(&text) {
            return Some(refusal_result(
                "invalid_arguments",
                &format!("{name}: element_token does not match the schema"),
            ));
        }
    }
    None
}

/// The fixture's lean 0.36 `get_window_state` for the Safari window (`DEFAULT_WINDOWS[0]`, bounds
/// 200x100 at screenshot scale 2) with `DEFAULT_ELEMENTS`.
fn fixture_window_state(args: &Object) -> Value {
    let with_screenshot = args.get("include_screenshot") == Some(&Value::Bool(true));
    let with_elements = matches!(args.get("tree_format").and_then(Value::as_str), Some("elements" | "both"))
        || args.get("full_output") == Some(&Value::Bool(true));
    let rows = [("First", 110.0, 60.0), ("Second", 250.0, 100.0)];
    let elements: Vec<Value> = rows
        .iter()
        .enumerate()
        .map(|(index, (label, x, y))| {
            let mut row = json!({
                "role": "AXButton",
                "label": *label,
                "frame": { "x": *x, "y": *y, "w": 20, "h": 20 },
                "depth": 1,
                "element_index": index as f64,
                "element_token": format!("s00000001:{index}")
            });
            if with_screenshot {
                row.as_object_mut().unwrap().insert(
                    "screenshot_frame",
                    json!({ "x": (x - 100.0) * 2.0, "y": (y - 50.0) * 2.0, "w": 40, "h": 40 }),
                );
            }
            row
        })
        .collect();
    let mut content = Vec::new();
    if with_screenshot {
        content.push(json!({ "type": "image", "data": png_header_base64(400, 200), "mimeType": "image/png" }));
    }
    content.push(json!({ "type": "text", "text": "window_id=7 pid=42 elements=2" }));
    let mut structured = json!({
        "window_id": 7,
        "pid": 42,
        "element_count": 2,
        "total_element_count": 2,
        "returned_element_count": 2,
        "elements_complete": false,
        "tree_markdown": "  - [0] AXButton First\n  - [1] AXButton Second",
        "snapshot_id": "s00000001",
        "app_name": "Safari",
        "window_title": "Example"
    });
    let obj = structured.as_object_mut().unwrap();
    if with_elements {
        obj.insert("elements", Value::Array(elements));
    }
    if with_screenshot {
        obj.insert("screenshot_width", Value::from(400.0));
        obj.insert("screenshot_height", Value::from(200.0));
        obj.insert("screenshot_mime_type", Value::from("image/png"));
        obj.insert("window_bounds", json!({ "x": 100, "y": 50, "width": 200, "height": 100 }));
        obj.insert("screenshot_scale", Value::from(2.0));
        obj.insert("screenshot_frame_valid", Value::Bool(true));
    }
    json!({ "content": content, "structuredContent": structured })
}

/// In-process stand-in for the fixture's broker + bridge pair.
struct InProcessBridgePair {
    bridge_pid: u32,
    broker_pid: u32,
    cfg: FakeBridgeConfig,
    lease_socket: PathBuf,
    /// Cancelled by the fake broker once it accepted its one lease connection and unlinked it.
    lease_consumed: CancellationToken,
    streams: Mutex<Option<(Box<dyn AsyncRead + Unpin + Send>, Box<dyn AsyncWrite + Unpin + Send>)>>,
    kill_tx: Mutex<Option<CancellationToken>>,
    broker_exit: CancellationToken,
    exited: Arc<AtomicBool>,
    events: Arc<Mutex<Vec<BridgeEvent>>>,
}

#[async_trait]
impl SpawnedBridgePair for InProcessBridgePair {
    fn bridge_pid(&self) -> u32 {
        self.bridge_pid
    }

    fn broker_pid(&self) -> u32 {
        self.broker_pid
    }

    async fn wait_ready(&self, cancel: CancellationToken) -> Result<(), CuaDriverError> {
        if self.cfg.reject_caller {
            self.events.lock().unwrap().push(BridgeEvent::named("bridge-rejected-caller", None));
            return Err(CuaDriverError::with_retryable(
                "bridge_closed",
                "Aiden Computer Use closed its readiness channel before startup.",
                true,
            ));
        }
        // The bridge connects once to the broker's one-shot launch lease.
        if UnixStream::connect(&self.lease_socket).await.is_err() {
            return Err(CuaDriverError::with_retryable("bridge_failed", "Aiden Computer Use could not start.", true));
        }
        tokio::select! {
            () = cancel.cancelled() => {
                return Err(CuaDriverError::new("cancelled", "Computer Use startup was cancelled."));
            }
            () = self.lease_consumed.cancelled() => {}
        }
        self.events
            .lock()
            .unwrap()
            .push(BridgeEvent { pid: Some(self.bridge_pid), ..BridgeEvent::named("bridge-authenticated", None) });
        self.events.lock().unwrap().push(BridgeEvent::named("broker-bridge-authenticated", None));
        if !self.cfg.ready_delay.is_zero() {
            tokio::select! {
                () = cancel.cancelled() => {
                    return Err(CuaDriverError::new("cancelled", "Computer Use startup was cancelled."));
                }
                () = tokio::time::sleep(self.cfg.ready_delay) => {}
            }
        }
        Ok(())
    }

    fn take_streams(
        &self,
    ) -> Result<(Box<dyn AsyncRead + Unpin + Send>, Box<dyn AsyncWrite + Unpin + Send>), CuaDriverError> {
        self.streams
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| CuaDriverError::new("bridge_closed", "Streams already taken."))
    }

    fn diagnostics(&self) -> String {
        if self.cfg.stderr_warning { "Fake Computer Use diagnostic warning.\n".to_owned() } else { String::new() }
    }

    async fn terminate(&self) {
        if let Some(tok) = self.kill_tx.lock().unwrap().take() {
            tok.cancel();
        }
        let was_running = !self.broker_exit.is_cancelled();
        self.broker_exit.cancel();
        self.exited.store(true, Ordering::SeqCst);
        if was_running {
            self.events.lock().unwrap().push(BridgeEvent::named("broker-stopped", None));
        }
    }

    fn exit_confirmed(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    async fn wait_broker_exit(&self) {
        self.broker_exit.cancelled().await;
    }
}

struct InProcessLauncher {
    cfg: FakeBridgeConfig,
    events: Arc<Mutex<Vec<BridgeEvent>>>,
    pairs: Arc<Mutex<Vec<Arc<InProcessBridgePair>>>>,
    spawns: Arc<AtomicUsize>,
    start_session_notify: Arc<Notify>,
    tool_call_notify: Arc<Notify>,
}

impl InProcessLauncher {
    fn new(cfg: FakeBridgeConfig) -> Arc<Self> {
        Arc::new(Self {
            cfg,
            events: Arc::new(Mutex::new(Vec::new())),
            pairs: Arc::new(Mutex::new(Vec::new())),
            spawns: Arc::new(AtomicUsize::new(0)),
            start_session_notify: Arc::new(Notify::new()),
            tool_call_notify: Arc::new(Notify::new()),
        })
    }

    fn events(&self) -> Vec<BridgeEvent> {
        self.events.lock().unwrap().clone()
    }

    fn latest_pair(&self) -> Arc<InProcessBridgePair> {
        self.pairs.lock().unwrap().last().cloned().expect("a launched pair")
    }

    /// `process.kill(bridge.pid, "SIGKILL")`: the bridge dies; the broker keeps running.
    fn kill_latest_bridge(&self) {
        let p = self.latest_pair();
        if let Some(tok) = p.kill_tx.lock().unwrap().take() {
            tok.cancel();
        }
    }

    /// `process.kill(broker.pid, "SIGKILL")`: the broker dies; the bridge keeps running.
    fn kill_latest_broker(&self) {
        self.latest_pair().broker_exit.cancel();
    }
}

#[async_trait]
impl BridgePairLauncher for InProcessLauncher {
    async fn launch(
        &self,
        request: BridgeLaunchRequest,
        cancel: CancellationToken,
    ) -> Result<Arc<dyn SpawnedBridgePair>, CuaDriverError> {
        if cancel.is_cancelled() {
            return Err(CuaDriverError::new("cancelled", "Computer Use startup was cancelled."));
        }
        let n = self.spawns.fetch_add(1, Ordering::SeqCst) as u32;
        let bridge_pid = 40000 + n * 2 + 1;
        let broker_pid = 40000 + n * 2;
        // The broker owns the one-shot launch lease (`leaseServer` in fake-cua-driver.mjs).
        let lease_listener = UnixListener::bind(&request.lease_socket_path)
            .map_err(|err| CuaDriverError::with_retryable("bridge_failed", err.to_string(), true))?;
        for (command, pid) in [("broker", broker_pid), ("bridge", bridge_pid)] {
            self.events.lock().unwrap().push(BridgeEvent {
                lease_socket: Some(request.lease_socket_path.clone()),
                env: Some(request.env.clone()),
                pid: Some(pid),
                ..BridgeEvent::named("spawn", Some(command))
            });
        }
        let lease_consumed = CancellationToken::new();
        let broker_exit = CancellationToken::new();
        {
            let lease_consumed = lease_consumed.clone();
            let broker_exit = broker_exit.clone();
            let lease_path = request.lease_socket_path.clone();
            let events = Arc::clone(&self.events);
            tokio::spawn(async move {
                tokio::select! {
                    accepted = lease_listener.accept() => {
                        if accepted.is_ok() {
                            events.lock().unwrap().push(BridgeEvent::named("broker-launch-lease-connected", None));
                        }
                    }
                    () = broker_exit.cancelled() => {}
                }
                drop(lease_listener);
                drop(fs::remove_file(&lease_path));
                lease_consumed.cancel();
            });
        }

        let (client_read, mut server_write) = tokio::io::duplex(2 * 1024 * 1024);
        let (server_read, client_write) = tokio::io::duplex(2 * 1024 * 1024);
        let kill_tok = CancellationToken::new();
        let kill_c = kill_tok.clone();
        let cfg = self.cfg.clone();
        let events = Arc::clone(&self.events);
        let start_notify = Arc::clone(&self.start_session_notify);
        let call_notify = Arc::clone(&self.tool_call_notify);

        tokio::spawn(async move {
            let driver = FakeCuaDriver::default_macos_desktop();
            let mut reader = BufReader::new(server_read);
            let mut line = String::new();
            loop {
                line.clear();
                let n_read = tokio::select! {
                    biased;
                    () = kill_c.cancelled() => break,
                    r = reader.read_line(&mut line) => match r {
                        Ok(n) => n,
                        Err(_) => break,
                    }
                };
                if n_read == 0 {
                    break;
                }
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    continue;
                }
                let wire_bytes = trimmed.len();
                let Ok(msg) = aiden_json::parse(trimmed) else { continue };
                let Some(obj) = msg.as_object() else { continue };
                let method = obj.get("method").and_then(Value::as_str).unwrap_or("");
                let id = obj.get("id").cloned().unwrap_or(Value::Null);

                let resp = match method {
                    "initialize" => Some(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2024-11-05",
                            "capabilities": { "tools": {} },
                            "serverInfo": { "name": "fake-cua-driver", "version": "0.36.0" }
                        }
                    })),
                    "tools/list" => {
                        let mut listing = tool_list_result(&CUA_DRIVER_ALLOWED_TOOLS);
                        if let Some(omit) = &cfg.omit_tool {
                            let names: Vec<&str> =
                                CUA_DRIVER_ALLOWED_TOOLS.iter().copied().filter(|n| n != omit).collect();
                            listing = tool_list_result(&names);
                        }
                        if cfg.malformed_catalog {
                            listing.as_object_mut().unwrap().insert("tools", Value::from("corrupt-tool-catalog"));
                        }
                        Some(json!({ "jsonrpc": "2.0", "id": id, "result": listing }))
                    }
                    "tools/call" => {
                        let params = obj.get("params").and_then(Value::as_object);
                        let name = params.and_then(|p| p.get("name")).and_then(Value::as_str).unwrap_or("").to_owned();
                        let args = params
                            .and_then(|p| p.get("arguments"))
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        if !CUA_DRIVER_ALLOWED_TOOLS.contains(&name.as_str())
                            || cfg.omit_tool.as_deref() == Some(name.as_str())
                            || args.contains_key("_aiden_auth")
                        {
                            events.lock().unwrap().push(BridgeEvent {
                                had_caller_auth: args.contains_key("_aiden_auth"),
                                ..BridgeEvent::named("bridge-rejected-tool", Some(&name))
                            });
                            Some(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": -32601, "message": "tool is not allowed" }
                            }))
                        } else {
                            let session_arg = args.get("session").and_then(Value::as_str).map(ToOwned::to_owned);
                            events.lock().unwrap().push(BridgeEvent {
                                session_arg,
                                wire_bytes: Some(wire_bytes),
                                ..BridgeEvent::named("tool-call", Some(&name))
                            });
                            let delay = if name == "start_session" {
                                start_notify.notify_waiters();
                                cfg.start_session_delay
                            } else {
                                call_notify.notify_waiters();
                                if name == "health_report" { cfg.tool_delay } else { Duration::ZERO }
                            };
                            if !delay.is_zero() {
                                tokio::select! {
                                    () = kill_c.cancelled() => break,
                                    () = tokio::time::sleep(delay) => {}
                                }
                            }
                            events
                                .lock()
                                .unwrap()
                                .push(BridgeEvent { ..BridgeEvent::named("tool-result", Some(&name)) });
                            let result = if name == "start_session" && cfg.fail_start_session {
                                json!({ "isError": true, "content": [{ "type": "text", "text": "fake start_session failure" }] })
                            } else if let Some(refusal) = argument_refusal(&name, &args) {
                                events.lock().unwrap().push(BridgeEvent {
                                    ..BridgeEvent::named("driver-refused-arguments", Some(&name))
                                });
                                refusal
                            } else if name == "get_window_state" {
                                fixture_window_state(&args)
                            } else {
                                driver.call(&name, &args)
                            };
                            Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                        }
                    }
                    _ => None,
                };
                if let Some(r) = resp {
                    let out = format!("{}\n", aiden_json::to_string(&r));
                    if server_write.write_all(out.as_bytes()).await.is_err() {
                        break;
                    }
                    drop(server_write.flush().await);
                }
            }
            drop(server_write);
        });

        let pair = Arc::new(InProcessBridgePair {
            bridge_pid,
            broker_pid,
            cfg: self.cfg.clone(),
            lease_socket: request.lease_socket_path,
            lease_consumed,
            streams: Mutex::new(Some((Box::new(client_read), Box::new(client_write)))),
            kill_tx: Mutex::new(Some(kill_tok)),
            broker_exit,
            exited: Arc::new(AtomicBool::new(false)),
            events: Arc::clone(&self.events),
        });
        self.pairs.lock().unwrap().push(Arc::clone(&pair));
        Ok(pair)
    }
}

fn make_host(
    temp_root: &Path,
    cfg: FakeBridgeConfig,
    customize: impl FnOnce(&mut CuaDriverHostOptions),
) -> (Arc<CuaDriverHost>, Arc<InProcessLauncher>) {
    let launcher = InProcessLauncher::new(cfg);
    let mut opts = CuaDriverHostOptions::new(
        CuaDriverInvocation { command: "/test/aiden-cua-broker".to_owned(), prefix_args: Vec::new() },
        PathBuf::from("/test/CuaDriver.app"),
        temp_root.to_path_buf(),
    );
    opts.retry_interval = Duration::from_millis(10);
    customize(&mut opts);
    (Arc::new(CuaDriverHost::new(opts, launcher.clone())), launcher)
}

fn acu_dirs(root: &Path) -> Vec<String> {
    fs::read_dir(root)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("acu-"))
        .collect()
}

async fn wait_for_event(launcher: &InProcessLauncher, kind: &str) -> BridgeEvent {
    for _ in 0..400 {
        if let Some(event) = launcher.events().into_iter().find(|e| e.kind == kind) {
            return event;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("Timed out waiting for a fake Computer Use event: {kind}");
}

async fn wait_for_condition(mut predicate: impl FnMut() -> bool) {
    for _ in 0..400 {
        if predicate() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("Timed out waiting for a Computer Use lifecycle condition.");
}

/// `process.kill(pid, 0)` succeeds: the process still exists (and is not a reaped child).
fn process_running(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn kill_exact_process(pid: u32) {
    drop(
        std::process::Command::new("/bin/kill")
            .args(["-KILL", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status(),
    );
}

/// ts: Computer Use helper layout follows physical packaging, not the runtime profile
#[test]
fn computer_use_helper_layout_follows_physical_packaging_not_the_runtime_profile() {
    let packaged = vendored_cua_driver_notice_path(&CuaDriverPathOptions {
        app_path: PathBuf::from("/dev/repo"),
        is_packaged: true,
        platform: "darwin".to_owned(),
        resources_path: PathBuf::from("/Applications/Aiden Agent.app/Contents/Resources"),
    });
    assert_eq!(
        packaged,
        PathBuf::from(
            "/Applications/Aiden Agent.app/Contents/Helpers/CuaDriver.app/Contents/Resources/LICENSE.cua-driver.md"
        )
    );
    let unpackaged = vendored_cua_driver_notice_path(&CuaDriverPathOptions {
        app_path: PathBuf::from("/dev/repo"),
        is_packaged: false,
        platform: "darwin".to_owned(),
        resources_path: PathBuf::from("/Applications/Aiden Agent.app/Contents/Resources"),
    });
    assert_eq!(
        unpackaged,
        PathBuf::from("/dev/repo/build/computer-use/CuaDriver.app/Contents/Resources/LICENSE.cua-driver.md")
    );
}

/// ts: buildCuaDriverEnvironment strips secrets and disables telemetry and updates
#[test]
fn build_cua_driver_environment_strips_secrets_and_disables_telemetry_and_updates() {
    let mut src = HashMap::new();
    src.insert("HOME".to_owned(), "/Users/test".to_owned());
    src.insert("LANG".to_owned(), "en_US.UTF-8".to_owned());
    src.insert("OPENAI_API_KEY".to_owned(), "secret".to_owned());
    src.insert("ANTHROPIC_API_KEY".to_owned(), "secret".to_owned());
    src.insert("NODE_OPTIONS".to_owned(), "--require evil.js".to_owned());
    src.insert("DYLD_INSERT_LIBRARIES".to_owned(), "/tmp/evil.dylib".to_owned());
    src.insert("HTTPS_PROXY".to_owned(), "https://token@example.test".to_owned());
    let env = build_cua_driver_environment(&src, None);
    assert_eq!(env.get("HOME").map(String::as_str), Some("/Users/test"));
    assert_eq!(env.get("LANG").map(String::as_str), Some("en_US.UTF-8"));
    assert_eq!(env.get("CUA_DRIVER_RS_TELEMETRY_ENABLED").map(String::as_str), Some("0"));
    assert_eq!(env.get("CUA_TELEMETRY_ENABLED").map(String::as_str), Some("0"));
    assert_eq!(env.get("CUA_DRIVER_RS_UPDATE_CHECK").map(String::as_str), Some("false"));
    assert_eq!(env.get("CUA_DRIVER_DISABLE_RUN_SCRIPT").map(String::as_str), Some("1"));
    assert_eq!(env.get("DO_NOT_TRACK").map(String::as_str), Some("1"));
    for forbidden in ["OPENAI_API_KEY", "ANTHROPIC_API_KEY", "NODE_OPTIONS", "DYLD_INSERT_LIBRARIES", "HTTPS_PROXY"] {
        assert!(!env.contains_key(forbidden), "{forbidden} must be stripped");
    }
}

/// ts: tool catalog parsing retains pinned versions, exact schemas, and capabilities
#[test]
fn tool_catalog_parsing_retains_pinned_versions_exact_schemas_and_capabilities() {
    // The unfiltered 0.36.0 tools/list wire shape, including fields Aiden ignores
    // (`enforcement_adapters`, per-tool `risk` and `outputSchema`) and the batch/script
    // tools the broker would drop.
    let listing = tool_list_result(&ALL_FIXTURE_TOOLS);
    let tools = listing.as_object().unwrap().get("tools").unwrap().as_array().unwrap().clone();
    let tool_name = |tool: &Value| tool.as_object().unwrap().get("name").and_then(Value::as_str).unwrap().to_owned();
    assert!(tools.iter().any(|tool| tool_name(tool) == "run_steps"));
    assert!(tools.iter().any(|tool| tool_name(tool) == "run_script"));
    let with_tools = |tools: Vec<Value>| {
        let mut value = listing.clone();
        value.as_object_mut().unwrap().insert("tools", Value::Array(tools));
        value
    };
    let mut with_forbidden = tools.clone();
    for name in ["launch_app", "kill_app", "move_cursor", "get_desktop_state"] {
        with_forbidden.push(json!({
            "name": name,
            "inputSchema": { "type": "object", "additionalProperties": false, "properties": {} },
            "capabilities": ["forbidden.test"]
        }));
    }
    let catalog = parse_cua_driver_tools(&with_tools(with_forbidden)).unwrap();
    assert_eq!(catalog.schema_version, "1");
    assert_eq!(catalog.capability_version, "1");
    assert_eq!(
        catalog.tools.get("get_window_state").unwrap().input_schema.as_ref(),
        tools
            .iter()
            .find(|tool| tool_name(tool) == "get_window_state")
            .and_then(|tool| tool.as_object().unwrap().get("inputSchema"))
    );
    assert_eq!(catalog.tools.get("get_window_state").unwrap().read_only, Some(true));
    assert_eq!(catalog.tools.get("click").unwrap().destructive, Some(true));
    // 0.36 admits `session` on every closed schema, so every tool receives it.
    for name in CUA_DRIVER_ALLOWED_TOOLS {
        assert!(cua_driver_tool_declares_session(catalog.tools.get(name).unwrap()).unwrap(), "{name}");
    }
    let legacy = CuaDriverToolInfo {
        name: "legacy".to_owned(),
        description: None,
        input_schema: Some(json!({ "type": "object", "additionalProperties": false, "properties": {} })),
        capabilities: BTreeSet::new(),
        read_only: None,
        destructive: None,
        idempotent: None,
        open_world: None,
    };
    assert!(!cua_driver_tool_declares_session(&legacy).unwrap());
    assert_eq!(
        catalog.tools.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        CUA_DRIVER_ALLOWED_TOOLS.into_iter().collect::<BTreeSet<_>>()
    );
    for name in ["launch_app", "kill_app", "move_cursor", "get_desktop_state"].into_iter().chain(UNFORWARDED_TOOLS) {
        assert!(!catalog.tools.contains_key(name), "{name}");
    }
    for name in ["click", "press_key", "scroll", "type_text", "get_window_state", "set_value"] {
        assert!(catalog.tools.get(name).unwrap().capabilities.contains("accessibility.element_tokens"), "{name}");
    }
    assert!(!catalog.tools.get("drag").unwrap().capabilities.contains("accessibility.element_tokens"));
    for name in ["verify_state", "invoke_menu", "set_window_frame"] {
        assert!(catalog.tools.contains_key(name), "{name}");
        let omitted: Vec<Value> = tools.iter().filter(|tool| tool_name(tool) != name).cloned().collect();
        assert_eq!(parse_cua_driver_tools(&with_tools(omitted)).unwrap_err().code, "incompatible_driver");
    }

    let replace_first = |field: &str, value: Value| -> Vec<Value> {
        tools
            .iter()
            .enumerate()
            .map(|(index, tool)| {
                if index != 0 {
                    return tool.clone();
                }
                let mut tool = tool.clone();
                tool.as_object_mut().unwrap().insert(field, value.clone());
                tool
            })
            .collect()
    };
    let tools_value = Value::Array(tools.clone());
    for invalid in [
        json!({ "tools": tools_value.clone(), "capability_version": "1" }),
        json!({ "tools": tools_value.clone(), "schema_version": "1" }),
        json!({ "tools": tools_value.clone(), "schema_version": "1", "capability_version": 1 }),
        json!({ "tools": tools_value.clone(), "schema_version": "1", "capability_version": "2" }),
        json!({
            "tools": Value::Array(replace_first("capabilities", json!([1]))),
            "schema_version": "1",
            "capability_version": "1"
        }),
        json!({
            "tools": Value::Array(replace_first("inputSchema", json!({ "type": "object" }))),
            "schema_version": "1",
            "capability_version": "1"
        }),
        json!({
            "tools": Value::Array(replace_first(
                "inputSchema",
                json!({ "type": "object", "additionalProperties": false, "properties": { "session": { "type": "number" } } })
            )),
            "schema_version": "1",
            "capability_version": "1"
        }),
    ] {
        // Every invalid envelope still lists every required tool, so only the defect fails it.
        assert!(parse_cua_driver_tools(&invalid).is_err(), "{}", aiden_json::to_string(&invalid));
    }
}

/// ts: driver installation resolution rejects unsupported platforms and symlinked helper apps
#[tokio::test]
async fn driver_installation_resolution_rejects_unsupported_platforms_and_symlinked_helper_apps() {
    let dir = TempDir::new().unwrap();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let err = resolve_cua_driver_installation(
        &CuaDriverPathOptions {
            app_path: dir.path().to_path_buf(),
            is_packaged: false,
            platform: "darwin".to_owned(),
            resources_path: dir.path().to_path_buf(),
        },
        Some(cancelled),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "cancelled");

    let err_linux = resolve_cua_driver_installation(
        &CuaDriverPathOptions {
            app_path: dir.path().to_path_buf(),
            is_packaged: false,
            platform: "linux".to_owned(),
            resources_path: dir.path().to_path_buf(),
        },
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(err_linux.code, "unsupported_platform");

    let helper_parent = dir.path().join("build/computer-use");
    fs::create_dir_all(&helper_parent).unwrap();
    let actual = dir.path().join("actual.app");
    fs::create_dir_all(&actual).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&actual, helper_parent.join("CuaDriver.app")).unwrap();
    let err_sym = resolve_cua_driver_installation(
        &CuaDriverPathOptions {
            app_path: dir.path().to_path_buf(),
            is_packaged: false,
            platform: "darwin".to_owned(),
            resources_path: dir.path().to_path_buf(),
        },
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(err_sym.code, "driver_missing");
}

/// ts: the driver a Bot computer's guest gets is only the vendored, pinned executable inside a real helper bundle
#[tokio::test]
async fn the_driver_a_bot_computers_guest_gets_is_only_the_vendored_pinned_executable() {
    let dir = TempDir::new().unwrap();
    let opts = CuaDriverPathOptions {
        app_path: dir.path().to_path_buf(),
        is_packaged: false,
        platform: "darwin".to_owned(),
        resources_path: dir.path().to_path_buf(),
    };
    let err = resolve_vendored_cua_driver_executable(&opts, None).await.unwrap_err();
    assert_eq!(err.code, "driver_missing");
    assert!(err.message.contains("computer-use:vendor"));

    let mut linux_opts = opts.clone();
    linux_opts.platform = "linux".to_owned();
    assert_eq!(
        resolve_vendored_cua_driver_executable(&linux_opts, None).await.unwrap_err().code,
        "unsupported_platform"
    );

    let helper = dir.path().join("build/computer-use/CuaDriver.app");
    let driver = helper.join("Contents/MacOS/cua-driver");
    fs::create_dir_all(driver.parent().unwrap()).unwrap();
    fs::write(&driver, "#!/bin/sh\necho not pinned\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&driver, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let err_hash = resolve_vendored_cua_driver_executable(&opts, None).await.unwrap_err();
    assert_eq!(err_hash.code, "driver_integrity_failed");
    assert!(err_hash.message.contains("pinned 0.36.0 release"));

    let elsewhere = dir.path().join("elsewhere.app");
    fs::rename(&helper, &elsewhere).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, &helper).unwrap();
    assert_eq!(resolve_vendored_cua_driver_executable(&opts, None).await.unwrap_err().code, "driver_missing");

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(resolve_vendored_cua_driver_executable(&opts, Some(cancelled)).await.unwrap_err().code, "cancelled");
    // The licence notice travels with the copy, from inside the same helper bundle.
    assert_eq!(vendored_cua_driver_notice_path(&opts), helper.join("Contents/Resources/LICENSE.cua-driver.md"));
    let mut packaged = opts.clone();
    packaged.is_packaged = true;
    packaged.resources_path = PathBuf::from("/Applications/Aiden Agent.app/Contents/Resources");
    assert_eq!(
        vendored_cua_driver_notice_path(&packaged),
        PathBuf::from(
            "/Applications/Aiden Agent.app/Contents/Helpers/CuaDriver.app/Contents/Resources/LICENSE.cua-driver.md"
        )
    );
}

/// ts: live codesign verification avoids unsupported strict process requirements
#[test]
fn live_codesign_verification_avoids_unsupported_strict_process_requirements() {
    assert_eq!(codesign_verify_arguments("+4242", Some("identifier test")), vec!["--verify", "+4242"]);
    assert_eq!(
        codesign_verify_arguments("/tmp/Test.app", Some("identifier test")),
        vec!["--verify", "--strict", "--verbose=2", "-R=identifier test", "/tmp/Test.app"]
    );
}

/// ts: production host rejects a direct test broker launcher
#[test]
fn production_host_rejects_a_direct_test_broker_launcher() {
    let mut raw = Object::new();
    raw.insert("testOnly", Value::Bool(true));
    let mut broker = Object::new();
    broker.insert("testInvocation", json!({ "command": "node" }));
    raw.insert("broker", Value::Object(broker));
    let err = CuaDriverHost::validate_production_options(&raw).unwrap_err();
    assert_eq!(err.code, "broker_required");
}

/// ts: each session owns an authenticated broker bridge and preserves MCP multimodal results
#[tokio::test]
async fn each_session_owns_an_authenticated_broker_bridge_and_preserves_mcp_multimodal_results() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) = make_host(
        dir.path(),
        FakeBridgeConfig { tool_delay: Duration::from_millis(80), ..Default::default() },
        |opts| {
            opts.base_env.insert("HOME".to_owned(), "/Users/test".to_owned());
            opts.base_env.insert("OPENAI_API_KEY".to_owned(), "must-not-leak".to_owned());
            opts.base_env.insert("NODE_OPTIONS".to_owned(), "--inspect".to_owned());
            opts.base_env.insert("DYLD_INSERT_LIBRARIES".to_owned(), "/tmp/evil.dylib".to_owned());
        },
    );
    let first = host.create_typed_session(CancellationToken::new()).await.unwrap();
    let second = host.create_typed_session(CancellationToken::new()).await.unwrap();
    assert_ne!(first.id(), second.id());
    assert!(first.supports("get_window_state", "accessibility.element_tokens"));
    let catalog = first.tool_catalog();
    assert_eq!(catalog.get("get_window_state").unwrap().read_only, Some(true));
    assert_eq!(catalog.get("click").unwrap().destructive, Some(true));
    assert_eq!(catalog.len(), 20);
    assert_eq!(
        catalog.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        CUA_DRIVER_ALLOWED_TOOLS.into_iter().collect::<BTreeSet<_>>()
    );
    assert!(!catalog.contains_key("echo"));
    assert_eq!(first.schema_version(), "1");
    assert_eq!(first.capability_version(), "1");

    let mut health_args = Object::new();
    health_args.insert("include", json!(["binary_version"]));
    let (r1, r2) = tokio::join!(
        first.call_tool("health_report", health_args, CuaDriverCallOptions::default()),
        first.call_tool("list_apps", Object::new(), CuaDriverCallOptions::default())
    );
    r1.unwrap();
    r2.unwrap();

    let mut win_args = Object::new();
    win_args.insert("pid", Value::from(42.0));
    win_args.insert("window_id", Value::from(7.0));
    win_args.insert("include_screenshot", Value::Bool(true));
    win_args.insert("tree_format", Value::from("elements"));
    let img = second.call_tool("get_window_state", win_args, CuaDriverCallOptions::default()).await.unwrap();
    let img = img.as_object().unwrap();
    let content = img.get("content").unwrap().as_array().unwrap();
    let img_part = content
        .iter()
        .find(|p| p.as_object().and_then(|o| o.get("type")).and_then(Value::as_str) == Some("image"))
        .unwrap()
        .as_object()
        .unwrap();
    assert_eq!(img_part.get("data").and_then(Value::as_str), Some(png_header_base64(400, 200).as_str()));
    assert_eq!(img_part.get("mimeType").and_then(Value::as_str), Some("image/png"));
    let structured = img.get("structuredContent").and_then(Value::as_object).unwrap();
    assert_eq!(structured.get("screenshot_width").and_then(Value::as_f64), Some(400.0));
    assert_eq!(structured.get("elements").and_then(Value::as_array).map(Vec::len), Some(2));

    first.close().await.unwrap();
    second.close().await.unwrap();
    host.shutdown_host().await.unwrap();

    let evs = launcher.events();
    let spawns: Vec<&BridgeEvent> = evs.iter().filter(|e| e.kind == "spawn").collect();
    assert_eq!(spawns.iter().filter(|e| e.name.as_deref() == Some("broker")).count(), 2);
    assert_eq!(spawns.iter().filter(|e| e.name.as_deref() == Some("bridge")).count(), 2);
    let lease_pattern = Regex::new(r"/acu-[^/]+/lease\.sock$").unwrap();
    let mut commands_by_session_directory: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
    for spawn in &spawns {
        let env = spawn.env.as_ref().unwrap();
        assert_eq!(env.get("CUA_DRIVER_RS_TELEMETRY_ENABLED").map(String::as_str), Some("0"));
        assert_eq!(env.get("CUA_TELEMETRY_ENABLED").map(String::as_str), Some("0"));
        assert_eq!(env.get("CUA_DRIVER_RS_UPDATE_CHECK").map(String::as_str), Some("false"));
        assert!(!env.contains_key("OPENAI_API_KEY"));
        assert!(!env.contains_key("NODE_OPTIONS"));
        assert!(!env.contains_key("DYLD_INSERT_LIBRARIES"));
        let lease_path = spawn.lease_socket.as_ref().expect("--launch-lease-socket");
        assert!(lease_pattern.is_match(&lease_path.to_string_lossy()), "{}", lease_path.display());
        commands_by_session_directory
            .entry(lease_path.parent().unwrap().to_path_buf())
            .or_default()
            .insert(spawn.name.clone().unwrap());
    }
    assert_eq!(commands_by_session_directory.len(), 2);
    for commands in commands_by_session_directory.values() {
        assert_eq!(commands, &BTreeSet::from(["broker".to_owned(), "bridge".to_owned()]));
    }
    // Serialized ordering on `first`: health_report completes before list_apps starts.
    let ordered: Vec<String> = evs
        .iter()
        .filter(|e| {
            matches!(e.kind.as_str(), "tool-call" | "tool-result")
                && matches!(e.name.as_deref(), Some("health_report" | "list_apps"))
        })
        .map(|e| format!("{}:{}", e.kind, e.name.as_deref().unwrap_or("")))
        .collect();
    assert_eq!(
        ordered,
        vec!["tool-call:health_report", "tool-result:health_report", "tool-call:list_apps", "tool-result:list_apps"]
    );
    let calls: Vec<&BridgeEvent> = evs.iter().filter(|e| e.kind == "tool-call").collect();
    let starts: BTreeSet<Option<String>> =
        calls.iter().filter(|e| e.name.as_deref() == Some("start_session")).map(|e| e.session_arg.clone()).collect();
    let ends: BTreeSet<Option<String>> =
        calls.iter().filter(|e| e.name.as_deref() == Some("end_session")).map(|e| e.session_arg.clone()).collect();
    assert_eq!(calls.iter().filter(|e| e.name.as_deref() == Some("start_session")).count(), 2);
    assert_eq!(calls.iter().filter(|e| e.name.as_deref() == Some("end_session")).count(), 2);
    assert_eq!(starts, ends);
    assert_eq!(evs.iter().filter(|e| e.kind == "broker-bridge-authenticated").count(), 2);
    assert_eq!(evs.iter().filter(|e| e.kind == "broker-launch-lease-connected").count(), 2);
    assert!(evs.iter().all(|e| !e.had_caller_auth));
    assert!(!format!("{evs:?}").contains("authorizationToken"));
}

/// ts: fragmented multi-megabyte MCP image results are assembled once and preserved
#[tokio::test]
async fn fragmented_multi_megabyte_mcp_image_results_are_assembled_once_and_preserved() {
    let image_data = "a".repeat(3 * 1024 * 1024);
    let image_clone = image_data.clone();
    let writes = Arc::new(AtomicUsize::new(0));
    let writes_c = Arc::clone(&writes);
    let (client_read, mut server_write) = tokio::io::duplex(256 * 1024);
    let (server_read, client_write) = tokio::io::duplex(256 * 1024);

    tokio::spawn(async move {
        let mut reader = BufReader::new(server_read);
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            let trimmed = line.trim();
            if let Ok(msg) = aiden_json::parse(trimmed) {
                let obj = msg.as_object().unwrap();
                let id = obj.get("id").cloned().unwrap_or(Value::Null);
                let method = obj.get("method").and_then(Value::as_str).unwrap_or("");
                if method == "initialize" {
                    let s = format!(
                        "{}\n",
                        aiden_json::to_string(
                            &json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}}}})
                        )
                    );
                    drop(server_write.write_all(s.as_bytes()).await);
                } else if method == "tools/list" {
                    let s = format!(
                        "{}\n",
                        aiden_json::to_string(&json!({"jsonrpc":"2.0","id":id,"result":pinned_tools_list_envelope()}))
                    );
                    drop(server_write.write_all(s.as_bytes()).await);
                } else if method == "tools/call" {
                    let payload = format!(
                        "{}\n",
                        aiden_json::to_string(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "image", "data": image_clone, "mimeType": "image/png" }],
                                "structuredContent": { "fragmented": true }
                            }
                        }))
                    );
                    for chunk in payload.as_bytes().chunks(1021) {
                        writes_c.fetch_add(1, Ordering::SeqCst);
                        if server_write.write_all(chunk).await.is_err() {
                            return;
                        }
                    }
                }
            }
            line.clear();
        }
    });

    let session = CuaDriverSession::new(client_read, client_write, None, None);
    session.connect(false, None, None).await.unwrap();
    let args = json!({ "pid": 42, "window_id": 7, "include_screenshot": true }).as_object().unwrap().clone();
    let res = session.call_tool("get_window_state", args, CuaDriverCallOptions::default()).await.unwrap();
    let res = res.as_object().unwrap();
    let first = res.get("content").unwrap().as_array().unwrap()[0].as_object().unwrap();
    assert_eq!(first.get("type").and_then(Value::as_str), Some("image"));
    assert_eq!(first.get("data").and_then(Value::as_str), Some(image_data.as_str()));
    assert_eq!(first.get("mimeType").and_then(Value::as_str), Some("image/png"));
    assert_eq!(
        res.get("structuredContent").and_then(Value::as_object).and_then(|o| o.get("fragmented")),
        Some(&Value::Bool(true))
    );
    assert!(writes.load(Ordering::SeqCst) > 3_000);
    session.close().await.unwrap();
}

/// ts: inbound MCP framing accepts the exact 64 MiB contract boundary and poisons on one byte more
#[tokio::test]
async fn inbound_mcp_framing_accepts_the_exact_64_mib_contract_boundary_and_poisons_on_one_byte_more() {
    assert_eq!(CUA_DRIVER_MAX_SERVER_MESSAGE_BYTES, 64 * 1024 * 1024);
    let (client_read, mut server_write) = tokio::io::duplex(4096);
    let (_server_read, client_write) = tokio::io::duplex(4096);
    let limit = 128usize;
    let transport = AuthenticatedBridgeTransport::new(client_read, client_write, limit);
    let msgs = Arc::new(Mutex::new(Vec::new()));
    let errs = Arc::new(Mutex::new(Vec::new()));
    let closes = Arc::new(AtomicUsize::new(0));
    let m_c = Arc::clone(&msgs);
    let e_c = Arc::clone(&errs);
    let cl_c = Arc::clone(&closes);
    let notify = Arc::new(Notify::new());
    let n1 = Arc::clone(&notify);
    let n2 = Arc::clone(&notify);
    transport.on_message(Arc::new(move |m| {
        m_c.lock().unwrap().push(m);
        n1.notify_waiters();
    }));
    transport.on_error(Arc::new(move |e| {
        e_c.lock().unwrap().push(e);
    }));
    transport.on_close(Arc::new(move || {
        cl_c.fetch_add(1, Ordering::SeqCst);
        n2.notify_waiters();
    }));
    transport.start().unwrap();

    let base = aiden_json::to_string(&json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
    let exact = format!("{}{}\n", base, " ".repeat(limit - base.len()));
    assert_eq!(exact.len() - 1, limit);
    server_write.write_all(exact.as_bytes()).await.unwrap();
    while msgs.lock().unwrap().is_empty() {
        notify.notified().await;
    }
    assert_eq!(msgs.lock().unwrap().len(), 1);
    assert!(errs.lock().unwrap().is_empty());
    assert_eq!(closes.load(Ordering::SeqCst), 0);

    let oversized = format!("{}{}\n", base, " ".repeat(limit + 1 - base.len()));
    server_write.write_all(oversized.as_bytes()).await.unwrap();
    while closes.load(Ordering::SeqCst) == 0 {
        notify.notified().await;
    }
    assert_eq!(errs.lock().unwrap().len(), 1);
    assert_eq!(errs.lock().unwrap()[0].code, "response_too_large");
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    transport.close().await;
}

/// ts: a message waiting on a full bridge pipe fails when teardown destroys the pipe
#[tokio::test]
async fn a_message_waiting_on_a_full_bridge_pipe_fails_when_teardown_destroys_the_pipe() {
    let (client_read, _server_write) = tokio::io::duplex(16);
    let (_never_read, client_write) = tokio::io::duplex(16);
    let transport = Arc::new(AuthenticatedBridgeTransport::new(client_read, client_write, 1024));
    transport.start().unwrap();
    let t1 = Arc::clone(&transport);
    let big_msg = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "pad": "x".repeat(2048) } });
    let send_task = tokio::spawn(async move { t1.send(&big_msg).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    transport.close().await;
    let res = tokio::time::timeout(Duration::from_millis(500), send_task)
        .await
        .expect("teardown must unblock full-pipe send")
        .unwrap();
    assert!(res.is_err());
}

/// ts: outbound MCP messages enforce the exact native byte limit without poisoning the session
#[tokio::test]
async fn outbound_mcp_messages_enforce_the_exact_native_byte_limit_without_poisoning_the_session() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) = make_host(dir.path(), FakeBridgeConfig::default(), |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();

    // Measure overhead with an empty text request at the next JSON-RPC id (4: init=1, list=2, start_session=3, next=4).
    let mut empty_args = Object::new();
    empty_args.insert("pid", Value::from(42.0));
    empty_args.insert("text", Value::from(""));
    empty_args.insert("session", Value::from(session.id()));
    let empty_req = json!({
        "method": "tools/call",
        "params": { "name": "type_text", "arguments": Value::Object(empty_args) },
        "jsonrpc": "2.0",
        "id": 4.0
    });
    let overhead = aiden_json::to_string(&empty_req).len();
    let exact_text = "a".repeat(CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES - overhead);

    let mut args = Object::new();
    args.insert("pid", Value::from(42.0));
    args.insert("text", Value::from(exact_text.as_str()));
    session.call_tool("type_text", args, CuaDriverCallOptions::default()).await.unwrap();
    assert_eq!(session.pending_response_handlers(), 0);

    for _ in 0..3 {
        let mut over_args = Object::new();
        over_args.insert("pid", Value::from(42.0));
        over_args.insert("text", Value::from(format!("{exact_text}a").as_str()));
        let err = session.call_tool("type_text", over_args, CuaDriverCallOptions::default()).await.unwrap_err();
        assert_eq!(err.code, "request_too_large");
        assert!(!err.retryable);
        assert_eq!(session.pending_response_handlers(), 0);
    }
    assert!(session.ready());
    session.call_tool("list_apps", Object::new(), CuaDriverCallOptions::default()).await.unwrap();
    let exact_call = launcher
        .events
        .lock()
        .unwrap()
        .iter()
        .find(|e| e.kind == "tool-call" && e.name.as_deref() == Some("type_text"))
        .cloned()
        .unwrap();
    assert_eq!(exact_call.wire_bytes, Some(CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES));
    host.shutdown_host().await.unwrap();
}

/// ts: successful MCP calls do not retain listeners on a caller-owned abort signal
#[tokio::test]
async fn successful_mcp_calls_do_not_retain_listeners_on_a_caller_owned_abort_signal() {
    let dir = TempDir::new().unwrap();
    let (host, _) = make_host(dir.path(), FakeBridgeConfig::default(), |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    let cancel = CancellationToken::new();
    for _ in 0..24 {
        session
            .call_tool("list_apps", Object::new(), CuaDriverCallOptions { cancel: Some(cancel.clone()), timeout: None })
            .await
            .unwrap();
        assert_eq!(session.pending_response_handlers(), 0);
    }
    host.shutdown_host().await.unwrap();
}

/// ts: the broker lease is one-shot and Aiden exposes no reusable pathname authentication oracle
#[tokio::test]
async fn the_broker_lease_is_one_shot_and_aiden_exposes_no_reusable_pathname_authentication_oracle() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) = make_host(dir.path(), FakeBridgeConfig::default(), |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    let broker = launcher
        .events()
        .into_iter()
        .find(|e| e.kind == "spawn" && e.name.as_deref() == Some("broker"))
        .expect("broker spawn");
    let lease_path = broker.lease_socket.expect("--launch-lease-socket");
    let err = UnixStream::connect(&lease_path).await.unwrap_err();
    assert!(
        matches!(err.kind(), std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound),
        "unexpected lease reconnect error: {err:?}"
    );
    session.close().await.unwrap();
    host.shutdown_host().await.unwrap();
}

/// ts: session rejects non-allowlisted tools and private broker arguments
#[tokio::test]
async fn session_rejects_non_allowlisted_tools_and_private_broker_arguments() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) = make_host(dir.path(), FakeBridgeConfig::default(), |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    for bad in ["launch_app", "kill_app", "move_cursor", "echo"] {
        let err = session.call_tool(bad, Object::new(), CuaDriverCallOptions::default()).await.unwrap_err();
        assert_eq!(err.code, "unsupported_tool");
    }
    let mut auth_args = Object::new();
    auth_args.insert("_aiden_auth", Value::from("attacker"));
    let err = session.call_tool("click", auth_args, CuaDriverCallOptions::default()).await.unwrap_err();
    assert_eq!(err.code, "reserved_argument");
    assert!(!launcher.events.lock().unwrap().iter().any(|e| {
        e.kind == "tool-call" && matches!(e.name.as_deref(), Some("launch_app" | "kill_app" | "move_cursor" | "echo"))
    }));
    host.shutdown_host().await.unwrap();
}

/// ts: schema-driven session injection binds every 0.36.0 tool call to Aiden's session
#[tokio::test]
async fn schema_driven_session_injection_binds_every_0_36_0_tool_call_to_aidens_session() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) = make_host(dir.path(), FakeBridgeConfig::default(), |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    let sid = session.id().to_owned();
    let mut spoof = Object::new();
    spoof.insert("session", Value::from("caller-controlled"));
    for (name, args) in [
        ("health_report", json!({"include": ["binary_version"]}).as_object().unwrap().clone()),
        ("check_permissions", json!({"prompt": false}).as_object().unwrap().clone()),
        ("list_apps", Object::new()),
        ("list_windows", json!({"on_screen_only": true}).as_object().unwrap().clone()),
        ("bring_to_front", json!({"pid": 42, "window_id": 7}).as_object().unwrap().clone()),
        (
            "get_window_state",
            json!({"pid": 42, "window_id": 7, "include_screenshot": false}).as_object().unwrap().clone(),
        ),
        // The 0.35 view options are part of the closed schema.
        (
            "get_window_state",
            json!({"pid": 42, "window_id": 7, "include_screenshot": false, "tree_format": "elements", "verbose": false})
                .as_object()
                .unwrap()
                .clone(),
        ),
        // A caller-supplied label never replaces Aiden's own session.
        ("list_apps", spoof),
    ] {
        let result = session.call_tool(name, args, CuaDriverCallOptions::default()).await.unwrap();
        assert_eq!(result.as_object().and_then(|o| o.get("isError")), None, "{name}");
    }
    host.shutdown_host().await.unwrap();
    let calls: Vec<_> = launcher
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.kind == "tool-call" && !matches!(e.name.as_deref(), Some("start_session" | "end_session")))
        .cloned()
        .collect();
    assert_eq!(calls.len(), 8);
    for c in calls {
        assert_eq!(c.session_arg.as_deref(), Some(sid.as_str()), "{:?}", c.name);
    }
    assert!(
        !launcher.events().iter().any(|e| e.kind == "driver-refused-arguments"),
        "all calls must satisfy the strict 0.36.0 schemas"
    );
}

/// ts: the 0.36.0 fake refuses the removed element_index and unknown arguments as invalid_arguments
#[tokio::test]
async fn the_0_36_0_fake_refuses_the_removed_element_index_and_unknown_arguments_as_invalid_arguments() {
    let dir = TempDir::new().unwrap();
    let (host, _) = make_host(dir.path(), FakeBridgeConfig::default(), |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    for bad in [
        json!({"pid": 42, "window_id": 7, "element_index": 0}),
        json!({"pid": 42, "window_id": 7, "snapshot_id": "s00000001", "element_token": "s00000001:0"}),
    ] {
        let res = session
            .call_tool("click", bad.as_object().unwrap().clone(), CuaDriverCallOptions::default())
            .await
            .unwrap();
        assert_eq!(res.as_object().unwrap().get("isError"), Some(&Value::Bool(true)));
        assert_eq!(
            res.as_object()
                .unwrap()
                .get("structuredContent")
                .and_then(Value::as_object)
                .and_then(|s| s.get("refusal"))
                .and_then(Value::as_object)
                .and_then(|r| r.get("code"))
                .and_then(Value::as_str),
            Some("invalid_arguments")
        );
    }
    host.shutdown_host().await.unwrap();
}

/// ts: direct bridge and broker teardown returns promptly after child reap
#[tokio::test]
async fn direct_bridge_and_broker_teardown_returns_promptly_after_child_reap() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) = make_host(dir.path(), FakeBridgeConfig::default(), |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    let pairs = launcher.pairs.lock().unwrap().clone();
    assert_eq!(pairs.len(), 1);
    let start = tokio::time::Instant::now();
    session.close().await.unwrap();
    host.shutdown_host().await.unwrap();
    assert!(
        start.elapsed() < Duration::from_millis(750),
        "direct-child teardown should not wait to escalate a reaped child"
    );
    for pair in pairs {
        assert!(pair.exit_confirmed(), "bridge {} and broker {} must be reaped", pair.bridge_pid, pair.broker_pid);
    }
}

/// ts: bounded commands settle after supervising only the exact direct child
#[tokio::test]
async fn bounded_commands_settle_after_supervising_only_the_exact_direct_child() {
    let dir = TempDir::new().unwrap();
    let pid_file = dir.path().join("child.pid");
    let descendant_pid_file = dir.path().join("descendant.pid");
    // The direct child starts a descendant that inherits its stdio, reports both pids, then waits.
    let script =
        format!("sleep 30 & echo $! > '{}'; echo $$ > '{}'; wait", descendant_pid_file.display(), pid_file.display());
    let cancel = CancellationToken::new();
    let pending = tokio::spawn({
        let cancel = cancel.clone();
        async move {
            run_cua_driver_command(
                &CuaDriverInvocation { command: "/bin/sh".to_owned(), prefix_args: vec!["-c".to_owned()] },
                &[script],
                RunCommandOptions {
                    env: build_cua_driver_environment(
                        &HashMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
                        None,
                    ),
                    cancel: Some(cancel),
                    timeout: Duration::from_secs(5),
                    ..RunCommandOptions::default()
                },
            )
            .await
        }
    });
    let read_pid = |path: &Path| fs::read_to_string(path).ok().and_then(|s| s.trim().parse::<u32>().ok());
    wait_for_condition(|| read_pid(&pid_file).is_some() && read_pid(&descendant_pid_file).is_some()).await;
    let child_pid = read_pid(&pid_file).unwrap();
    let descendant_pid = read_pid(&descendant_pid_file).unwrap();
    let start = tokio::time::Instant::now();
    cancel.cancel();
    let result = pending.await.unwrap();
    let elapsed = start.elapsed();
    let child_exited = !process_running(child_pid);
    let descendant_running = process_running(descendant_pid);
    kill_exact_process(descendant_pid);
    assert_eq!(result.unwrap_err().code, "cancelled");
    assert!(elapsed < Duration::from_millis(750), "inherited stdio must not delay settlement");
    assert!(child_exited, "the exact direct child must be reaped");
    assert!(descendant_running, "only the exact direct child is supervised");
}

/// ts: bounded command timeout escalates and reaps the exact stubborn child
#[tokio::test]
async fn bounded_command_timeout_escalates_and_reaps_the_exact_stubborn_child() {
    let dir = TempDir::new().unwrap();
    let pid_file = dir.path().join("child.pid");
    // A direct child that ignores SIGTERM, so only escalation can stop it.
    let script = format!("trap '' TERM; echo $$ > '{}'; while :; do sleep 0.02; done", pid_file.display());
    let pending = tokio::spawn(async move {
        run_cua_driver_command(
            &CuaDriverInvocation { command: "/bin/sh".to_owned(), prefix_args: vec!["-c".to_owned()] },
            &[script],
            RunCommandOptions {
                env: build_cua_driver_environment(
                    &HashMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
                    None,
                ),
                timeout: Duration::from_millis(200),
                ..RunCommandOptions::default()
            },
        )
        .await
    });
    let read_pid = || fs::read_to_string(&pid_file).ok().and_then(|s| s.trim().parse::<u32>().ok());
    wait_for_condition(|| read_pid().is_some()).await;
    let child_pid = read_pid().unwrap();
    let start = tokio::time::Instant::now();
    let result = pending.await.unwrap();
    let elapsed = start.elapsed();
    let child_exited = !process_running(child_pid);
    if !child_exited {
        kill_exact_process(child_pid);
    }
    assert_eq!(result.unwrap_err().code, "timeout");
    assert!(elapsed < Duration::from_millis(1_500), "direct-child escalation must be bounded");
    assert!(child_exited, "the stubborn direct child must be reaped");
}

/// ts: a pre-aborted startup never launches a broker or bridge
#[tokio::test]
async fn a_pre_aborted_startup_never_launches_a_broker_or_bridge() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) = make_host(dir.path(), FakeBridgeConfig::default(), |_| {});
    let cancel = CancellationToken::new();
    cancel.cancel();
    let err = host.create_typed_session(cancel).await.unwrap_err();
    assert_eq!(err.code, "cancelled");
    assert_eq!(launcher.spawns.load(Ordering::SeqCst), 0);
    host.shutdown_host().await.unwrap();
}

/// ts: bridge readiness fails closed when caller authentication is rejected
#[tokio::test]
async fn bridge_readiness_fails_closed_when_caller_authentication_is_rejected() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) =
        make_host(dir.path(), FakeBridgeConfig { reject_caller: true, ..Default::default() }, |_| {});
    let err = host.create_typed_session(CancellationToken::new()).await.unwrap_err();
    assert!(matches!(err.code.as_str(), "bridge_closed" | "bridge_failed"));
    assert!(launcher.events.lock().unwrap().iter().any(|e| e.kind == "bridge-rejected-caller"));
    host.shutdown_host().await.unwrap();
}

/// ts: aborting readiness kills the bridge and broker without an orphan
#[tokio::test]
async fn aborting_readiness_kills_the_bridge_and_broker_without_an_orphan() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) =
        make_host(dir.path(), FakeBridgeConfig { ready_delay: Duration::from_secs(1), ..Default::default() }, |_| {});
    let cancel = CancellationToken::new();
    let creating = tokio::spawn({
        let host = Arc::clone(&host);
        let cancel = cancel.clone();
        async move { host.create_typed_session(cancel).await }
    });
    let bridge = wait_for_event(&launcher, "bridge-authenticated").await;
    let pair = launcher.latest_pair();
    assert_eq!(bridge.pid, Some(pair.bridge_pid));
    assert!(launcher.events().iter().any(|e| e.kind == "spawn" && e.name.as_deref() == Some("broker")));
    cancel.cancel();
    let err = creating.await.unwrap().unwrap_err();
    assert_eq!(err.code, "cancelled");
    assert!(pair.exit_confirmed(), "the bridge and broker must both be reaped");
    assert!(pair.broker_exit.is_cancelled(), "the broker must not be orphaned");
    host.shutdown_host().await.unwrap();
}

struct BlockingVerifier {
    verified_pid: Arc<Mutex<Option<u32>>>,
    started: Arc<Notify>,
    observed_abort: Arc<AtomicBool>,
}

#[async_trait]
impl BridgeProcessVerifier for BlockingVerifier {
    async fn verify(&self, pid: u32, _expected: &Path, cancel: CancellationToken) -> Result<(), CuaDriverError> {
        *self.verified_pid.lock().unwrap() = Some(pid);
        self.started.notify_one();
        cancel.cancelled().await;
        self.observed_abort.store(true, Ordering::SeqCst);
        Err(CuaDriverError::new("cancelled", "verifier aborted"))
    }
}

/// ts: one startup deadline cleans up ${phase}
#[tokio::test]
async fn one_startup_deadline_cleans_up_phase() {
    // The in-process pair has no child-owned log to gate, so both phases exercise the same
    // host deadline: it must cover verification and reap both launched children.
    for phase in ["before fixture initialization", "during bridge verification"] {
        let dir = TempDir::new().unwrap();
        let observed = Arc::new(AtomicBool::new(false));
        let verified_pid = Arc::new(Mutex::new(None));
        let started = Arc::new(Notify::new());
        let verifier = Arc::new(BlockingVerifier {
            verified_pid: Arc::clone(&verified_pid),
            started: Arc::clone(&started),
            observed_abort: Arc::clone(&observed),
        });
        let (host, launcher) = make_host(dir.path(), FakeBridgeConfig::default(), move |opts| {
            opts.startup_timeout = Duration::from_millis(120);
            opts.verifier = Some(verifier);
        });
        let started_at = tokio::time::Instant::now();
        let creating = tokio::spawn({
            let host = Arc::clone(&host);
            async move { host.create_typed_session(CancellationToken::new()).await }
        });
        started.notified().await;
        let spawned: Vec<String> =
            launcher.events().iter().filter(|e| e.kind == "spawn").filter_map(|e| e.name.clone()).collect();
        assert_eq!(spawned, vec!["broker", "bridge"], "{phase}");
        let pair = launcher.latest_pair();
        assert_eq!(*verified_pid.lock().unwrap(), Some(pair.bridge_pid), "{phase}");
        assert!(!pair.exit_confirmed(), "{phase}: both children are running during verification");
        assert_eq!(acu_dirs(dir.path()).len(), 1, "{phase}");
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!observed.load(Ordering::SeqCst), "{phase}: startup must retain the whole deadline budget");
        assert!(!creating.is_finished(), "{phase}");
        let err = creating.await.unwrap().unwrap_err();
        assert!(started_at.elapsed() >= Duration::from_millis(120), "{phase}");
        assert_eq!(err.code, "startup_timeout", "{phase}");
        assert!(observed.load(Ordering::SeqCst), "{phase}: the host deadline must abort the active verifier");
        assert!(pair.exit_confirmed(), "{phase}: the parent must reap each child");
        assert!(acu_dirs(dir.path()).is_empty(), "{phase}: deadline cleanup should remove the launch lease directory");
        host.shutdown_host().await.unwrap();
    }
}

/// ts: a bridge whose exit was not seen fails shutdown and keeps its lease directory
#[tokio::test]
async fn a_bridge_whose_exit_was_not_seen_fails_shutdown_and_keeps_its_lease_directory() {
    let dir = TempDir::new().unwrap();
    let (host, _) = make_host(dir.path(), FakeBridgeConfig::default(), |opts| {
        opts.exit_confirmed_override = Some(Arc::new(|| false));
    });
    let _s = host.create_typed_session(CancellationToken::new()).await.unwrap();
    let err = host.shutdown_host().await.unwrap_err();
    assert_eq!(err.code, "cleanup_unconfirmed");
    assert_eq!(acu_dirs(dir.path()).len(), 1);
}

/// ts: a bridge seen exiting late no longer fails shutdown, and its lease directory is reclaimed
#[tokio::test]
async fn a_bridge_seen_exiting_late_no_longer_fails_shutdown_and_its_lease_directory_is_reclaimed() {
    let dir = TempDir::new().unwrap();
    let exit_seen = Arc::new(AtomicBool::new(false));
    let es = Arc::clone(&exit_seen);
    let (host, _) = make_host(dir.path(), FakeBridgeConfig::default(), move |opts| {
        opts.exit_confirmed_override = Some(Arc::new(move || es.load(Ordering::SeqCst)));
    });
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    session.close().await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(acu_dirs(dir.path()).len(), 1);
    exit_seen.store(true, Ordering::SeqCst);
    host.shutdown_host().await.unwrap();
    assert!(acu_dirs(dir.path()).is_empty());
}

/// ts: a bridge that exits after shutdown already failed is still reclaimed
#[tokio::test]
async fn a_bridge_that_exits_after_shutdown_already_failed_is_still_reclaimed() {
    let dir = TempDir::new().unwrap();
    let exit_seen = Arc::new(AtomicBool::new(false));
    let es = Arc::clone(&exit_seen);
    let (host, _) = make_host(dir.path(), FakeBridgeConfig::default(), move |opts| {
        opts.exit_confirmed_override = Some(Arc::new(move || es.load(Ordering::SeqCst)));
    });
    let _s = host.create_typed_session(CancellationToken::new()).await.unwrap();
    assert_eq!(host.shutdown_host().await.unwrap_err().code, "cleanup_unconfirmed");
    assert_eq!(acu_dirs(dir.path()).len(), 1);
    exit_seen.store(true, Ordering::SeqCst);
    for _ in 0..50 {
        if acu_dirs(dir.path()).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(acu_dirs(dir.path()).is_empty());
}

struct FlakyRemover {
    exit_seen: Arc<AtomicBool>,
    failures: usize,
    attempts: Arc<AtomicUsize>,
}

#[async_trait]
impl DirectoryRemover for FlakyRemover {
    async fn remove_dir(&self, dir: &Path) -> Result<(), String> {
        if !self.exit_seen.load(Ordering::SeqCst) {
            drop(fs::remove_dir_all(dir));
            return Ok(());
        }
        let n = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        if n <= self.failures {
            return Err("simulated cleanup failure".to_owned());
        }
        drop(fs::remove_dir_all(dir));
        Ok(())
    }
}

/// ts: a late exit's lease directory gets its bounded retries after shutdown failed
#[tokio::test]
async fn a_late_exits_lease_directory_gets_its_bounded_retries_after_shutdown_failed() {
    for (failures, expected_attempts, expected_leases) in [(1usize, 2usize, 0usize), (usize::MAX, 3, 1)] {
        let dir = TempDir::new().unwrap();
        let exit_seen = Arc::new(AtomicBool::new(false));
        let attempts = Arc::new(AtomicUsize::new(0));
        let es1 = Arc::clone(&exit_seen);
        let es2 = Arc::clone(&exit_seen);
        let att = Arc::clone(&attempts);
        let (host, _) = make_host(dir.path(), FakeBridgeConfig::default(), move |opts| {
            opts.exit_confirmed_override = Some(Arc::new(move || es1.load(Ordering::SeqCst)));
            opts.directory_remover = Some(Arc::new(FlakyRemover { exit_seen: es2, failures, attempts: att }));
        });
        let _s = host.create_typed_session(CancellationToken::new()).await.unwrap();
        assert_eq!(host.shutdown_host().await.unwrap_err().code, "cleanup_unconfirmed");
        exit_seen.store(true, Ordering::SeqCst);
        for _ in 0..80 {
            if attempts.load(Ordering::SeqCst) >= expected_attempts {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(attempts.load(Ordering::SeqCst), expected_attempts);
        assert_eq!(acu_dirs(dir.path()).len(), expected_leases);
    }
}

/// ts: a session whose bridge exited normally still shuts down cleanly
#[tokio::test]
async fn a_session_whose_bridge_exited_normally_still_shuts_down_cleanly() {
    let dir = TempDir::new().unwrap();
    let (host, _) = make_host(dir.path(), FakeBridgeConfig::default(), |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    session.close().await.unwrap();
    host.shutdown_host().await.unwrap();
    assert!(acu_dirs(dir.path()).is_empty());
}

/// ts: shutdown racing session startup cannot return an orphan session
#[tokio::test]
async fn shutdown_racing_session_startup_cannot_return_an_orphan_session() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) = make_host(
        dir.path(),
        FakeBridgeConfig { start_session_delay: Duration::from_millis(300), ..Default::default() },
        |_| {},
    );
    let h1 = Arc::clone(&host);
    let creating = tokio::spawn(async move { h1.create_typed_session(CancellationToken::new()).await });
    launcher.start_session_notify.notified().await;
    let shutting_down = host.shutdown_host();
    let (create_res, shut_res) = tokio::join!(creating, shutting_down);
    assert_eq!(create_res.unwrap().unwrap_err().code, "host_closed");
    shut_res.unwrap();
    assert!(!host.running());
}

/// ts: an MCP request timeout poisons one process session and the next session is fresh
#[tokio::test]
async fn an_mcp_request_timeout_poisons_one_process_session_and_the_next_session_is_fresh() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) =
        make_host(dir.path(), FakeBridgeConfig { tool_delay: Duration::from_secs(2), ..Default::default() }, |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    let s1 = Arc::clone(&session);
    let s2 = Arc::clone(&session);
    let slow = tokio::spawn(async move {
        s1.call_tool(
            "health_report",
            json!({ "include": ["binary_version"] }).as_object().unwrap().clone(),
            CuaDriverCallOptions { cancel: None, timeout: Some(Duration::from_millis(40)) },
        )
        .await
    });
    launcher.tool_call_notify.notified().await;
    let queued =
        tokio::spawn(async move { s2.call_tool("list_apps", Object::new(), CuaDriverCallOptions::default()).await });
    assert_eq!(slow.await.unwrap().unwrap_err().code, "timeout");
    assert_eq!(queued.await.unwrap().unwrap_err().code, "session_unavailable");
    wait_for_event(&launcher, "broker-stopped").await;

    let restarted = host.create_typed_session(CancellationToken::new()).await.unwrap();
    assert_ne!(restarted.id(), session.id());
    assert!(restarted.ready());
    restarted.close().await.unwrap();
    host.shutdown_host().await.unwrap();
    let events = launcher.events();
    assert!(!events.iter().any(|e| e.kind == "tool-call" && e.name.as_deref() == Some("list_apps")));
    assert_eq!(events.iter().filter(|e| e.kind == "spawn" && e.name.as_deref() == Some("broker")).count(), 2);
}

/// ts: session startup fails closed when start_session returns an MCP tool error
#[tokio::test]
async fn session_startup_fails_closed_when_start_session_returns_an_mcp_tool_error() {
    let dir = TempDir::new().unwrap();
    let (host, _) = make_host(dir.path(), FakeBridgeConfig { fail_start_session: true, ..Default::default() }, |_| {});
    let err = host.create_typed_session(CancellationToken::new()).await.unwrap_err();
    assert_eq!(err.code, "session_start_failed");
    host.shutdown_host().await.unwrap();
}

/// ts: an aborted MCP request poisons and closes its process session
#[tokio::test]
async fn an_aborted_mcp_request_poisons_and_closes_its_process_session() {
    let dir = TempDir::new().unwrap();
    let (host, _) =
        make_host(dir.path(), FakeBridgeConfig { tool_delay: Duration::from_secs(2), ..Default::default() }, |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        c2.cancel();
    });
    let err = session
        .call_tool(
            "health_report",
            json!({ "include": ["binary_version"] }).as_object().unwrap().clone(),
            CuaDriverCallOptions { cancel: Some(cancel), timeout: None },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "cancelled");
    assert!(!session.ready());
    assert_eq!(
        session.call_tool("list_apps", Object::new(), CuaDriverCallOptions::default()).await.unwrap_err().code,
        "session_unavailable"
    );
    host.shutdown_host().await.unwrap();
}

/// ts: aborting a queued MCP request rejects promptly, poisons the session, and never dispatches
#[tokio::test]
async fn aborting_a_queued_mcp_request_rejects_promptly_poisons_the_session_and_never_dispatches() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) =
        make_host(dir.path(), FakeBridgeConfig { tool_delay: Duration::from_secs(2), ..Default::default() }, |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    let s1 = Arc::clone(&session);
    let active =
        tokio::spawn(
            async move { s1.call_tool("health_report", Object::new(), CuaDriverCallOptions::default()).await },
        );
    launcher.tool_call_notify.notified().await;

    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    let s2 = Arc::clone(&session);
    let start = tokio::time::Instant::now();
    let queued = tokio::spawn(async move {
        s2.call_tool("list_apps", Object::new(), CuaDriverCallOptions { cancel: Some(c2), timeout: None }).await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    cancel.cancel();
    assert_eq!(queued.await.unwrap().unwrap_err().code, "cancelled");
    assert!(start.elapsed() < Duration::from_millis(500));
    assert!(!session.ready());
    assert_eq!(active.await.unwrap().unwrap_err().code, "transport_closed");
    wait_for_event(&launcher, "broker-stopped").await;
    host.shutdown_host().await.unwrap();
    assert!(
        !launcher
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.kind == "tool-call" && e.name.as_deref() == Some("list_apps"))
    );
}

/// ts: readiness fails closed when the pinned driver omits a required tool
#[tokio::test]
async fn readiness_fails_closed_when_the_pinned_driver_omits_a_required_tool() {
    let dir = TempDir::new().unwrap();
    let (host, _) = make_host(
        dir.path(),
        FakeBridgeConfig { omit_tool: Some("health_report".to_owned()), stderr_warning: true, ..Default::default() },
        |_| {},
    );
    let err = host.create_typed_session(CancellationToken::new()).await.unwrap_err();
    assert_eq!(err.code, "incompatible_driver");
    assert!(!err.retryable);
    assert!(err.message.contains("Fake Computer Use diagnostic warning."));
    host.shutdown_host().await.unwrap();
}

/// ts: malformed tools/list data is a permanent incompatibility with bounded diagnostics
#[tokio::test]
async fn malformed_tools_list_data_is_a_permanent_incompatibility_with_bounded_diagnostics() {
    let dir = TempDir::new().unwrap();
    let (host, _) = make_host(
        dir.path(),
        FakeBridgeConfig { malformed_catalog: true, stderr_warning: true, ..Default::default() },
        |_| {},
    );
    let err = host.create_typed_session(CancellationToken::new()).await.unwrap_err();
    assert_eq!(err.code, "incompatible_driver");
    assert!(!err.retryable);
    assert!(err.message.contains("Fake Computer Use diagnostic warning."));
    host.shutdown_host().await.unwrap();
}

/// ts: an idle bridge death immediately invalidates its session
#[tokio::test]
async fn an_idle_bridge_death_immediately_invalidates_its_session() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) = make_host(dir.path(), FakeBridgeConfig::default(), |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    launcher.kill_latest_bridge();
    wait_for_condition(|| !session.ready()).await;
    assert_eq!(
        session.call_tool("list_apps", Object::new(), CuaDriverCallOptions::default()).await.unwrap_err().code,
        "session_unavailable"
    );
    session.close().await.unwrap();
    session.close().await.unwrap();
    host.shutdown_host().await.unwrap();
}

/// ts: broker death invalidates its session and a later session launches a fresh pair
#[tokio::test]
async fn broker_death_invalidates_its_session_and_a_later_session_launches_a_fresh_pair() {
    let dir = TempDir::new().unwrap();
    let (host, launcher) = make_host(dir.path(), FakeBridgeConfig::default(), |_| {});
    let session = host.create_typed_session(CancellationToken::new()).await.unwrap();
    launcher.kill_latest_broker();
    wait_for_condition(|| !session.ready()).await;
    let restarted = host.create_typed_session(CancellationToken::new()).await.unwrap();
    assert_ne!(restarted.id(), session.id());
    assert!(restarted.ready());
    restarted.close().await.unwrap();
    host.shutdown_host().await.unwrap();
    assert_eq!(
        launcher
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.kind == "spawn" && e.name.as_deref() == Some("bridge"))
            .count(),
        2
    );
}

struct StuckFirstRemover {
    stuck_dir: Mutex<Option<PathBuf>>,
    stuck_attempts: Arc<AtomicUsize>,
}

#[async_trait]
impl DirectoryRemover for StuckFirstRemover {
    async fn remove_dir(&self, dir: &Path) -> Result<(), String> {
        let mut guard = self.stuck_dir.lock().unwrap();
        let target = guard.get_or_insert_with(|| dir.to_path_buf()).clone();
        drop(guard);
        if dir == target {
            self.stuck_attempts.fetch_add(1, Ordering::SeqCst);
            return Err("EPERM".to_owned());
        }
        drop(fs::remove_dir_all(dir));
        Ok(())
    }
}

/// ts: a runtime directory that can never be removed does not block later sessions
#[tokio::test]
async fn a_runtime_directory_that_can_never_be_removed_does_not_block_later_sessions() {
    let dir = TempDir::new().unwrap();
    let stuck_attempts = Arc::new(AtomicUsize::new(0));
    let sa = Arc::clone(&stuck_attempts);
    let (host, launcher) = make_host(dir.path(), FakeBridgeConfig::default(), move |opts| {
        opts.directory_remover = Some(Arc::new(StuckFirstRemover { stuck_dir: Mutex::new(None), stuck_attempts: sa }));
    });
    let _s0 = host.create_typed_session(CancellationToken::new()).await.unwrap();
    launcher.kill_latest_bridge();
    wait_for_condition(|| !host.running()).await;
    for _ in 0..4 {
        let next = host.create_typed_session(CancellationToken::new()).await.unwrap();
        assert!(next.ready());
        next.close().await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    host.shutdown_host().await.unwrap();
    let attempts = stuck_attempts.load(Ordering::SeqCst);
    assert!((2..=4).contains(&attempts), "expected 2..=4 attempts, got {attempts}");
}

struct FailOnceRemover {
    attempts: Arc<AtomicUsize>,
}

#[async_trait]
impl DirectoryRemover for FailOnceRemover {
    async fn remove_dir(&self, dir: &Path) -> Result<(), String> {
        let n = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 1 {
            return Err("simulated cleanup failure".to_owned());
        }
        drop(fs::remove_dir_all(dir));
        Ok(())
    }
}

/// ts: shutdown retries cleanup that failed after an unexpected bridge exit
#[tokio::test]
async fn shutdown_retries_cleanup_that_failed_after_an_unexpected_bridge_exit() {
    let dir = TempDir::new().unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let att = Arc::clone(&attempts);
    let (host, launcher) = make_host(dir.path(), FakeBridgeConfig::default(), move |opts| {
        opts.directory_remover = Some(Arc::new(FailOnceRemover { attempts: att }));
    });
    let _s0 = host.create_typed_session(CancellationToken::new()).await.unwrap();
    launcher.kill_latest_bridge();
    wait_for_condition(|| !host.running()).await;
    host.shutdown_host().await.unwrap();
    assert!(attempts.load(Ordering::SeqCst) >= 2);
}
