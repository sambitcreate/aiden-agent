//! Shared test harness for `serve_hosts` parity suites.
#![allow(dead_code)]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bots::application_service::BotApplicationService;
use aiden_bots::capability::shared::BOT_FULL_ACCESS_NOTICE_VERSION;
use aiden_bots::capability::store::BotCapabilityStore;
use aiden_chats::store::ChatStore;
use aiden_core::{EnvSnapshot, SystemClock};
use aiden_fake_provider::{E2E_MODEL_ID, FakeProvider, LM_STUDIO_PROVIDER_ID, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};
use aiden_remote_host::HostResult;
use aiden_remote_host::host_runs::HostRunRegistry as RemoteRunRegistry;
use aiden_remote_host::state::{DeviceType, IssueDeviceInput, StateDependencies, StateRegistry};
use aiden_remote_host::streams::StreamService;
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::access::{BonjourInput, BonjourPublisher, NoTailscale};
use aiden_remote_server::chats::TurnRunner;
use aiden_remote_server::push::PushSender;
use aiden_remote_server::server::BindMode;
use aiden_server::daemon_turns::DaemonChats;
use aiden_server::serve_hosts::{CliAppsCommandOutput, CliBackgroundSubagents, cli_workspace_upsert};
use aiden_server::serve_startup::{CliBots, CliScheduler, RunningServe, ServeOptions, start_serve};
use aiden_subagents::run_store_core::StorageFactory;
use aiden_subagents::run_store_io::{
    BoxStorageFuture, SubagentRunStoreReadResult, SubagentRunStoreStorage, SubagentRunStoreStorageError,
};
use sha2::Digest as _;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::client::Client;

pub const WORKSPACE_ID: &str = "ws-cli-test";

/// Serializes tests that construct a [`CliRemoteServeHost`] so concurrent hosts in the same test
/// binary do not overwrite or detach each other's process-global analytics reporter.
pub static HOST_ANALYTICS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub struct FastDigest(pub AtomicU64);

impl StateDependencies for FastDigest {
    fn now(&self) -> i64 {
        aiden_core::Clock::now_ms(&SystemClock::new())
    }
    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>> {
        let seed = self.0.fetch_add(1, Ordering::SeqCst);
        Ok((0..size).map(|i| (seed as u8).wrapping_mul(29).wrapping_add(i as u8)).collect())
    }
    fn derive_credential_digest(&self, credential: String, salt: Vec<u8>) -> BoxFut<'static, HostResult<Vec<u8>>> {
        Box::pin(async move {
            let mut hasher = sha2::Sha256::new();
            hasher.update(credential.as_bytes());
            hasher.update(&salt);
            Ok(hasher.finalize().to_vec())
        })
    }
}

pub fn write_json(path: &Path, value: &Value) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("{}\n", aiden_json::to_string(value))).unwrap();
}

pub struct ServeFixture {
    pub root: tempfile::TempDir,
    pub agent_dir: PathBuf,
    pub config_dir: PathBuf,
    pub home: PathBuf,
    pub workspace: PathBuf,
    pub logs: Arc<Mutex<Vec<String>>>,
}

impl ServeFixture {
    pub fn new(provider_base_url: Option<&str>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let config_dir = root.path().join("home/.aiden");
        let home = root.path().join("home");
        let workspace = root.path().join("project");
        for dir in [&agent_dir, &config_dir, &workspace] {
            std::fs::create_dir_all(dir).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&agent_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        if let Some(base_url) = provider_base_url {
            write_json(
                &agent_dir.join("models.json"),
                &json!({
                    "providers": {
                        LM_STUDIO_PROVIDER_ID: {
                            "api": "openai-completions",
                            "baseUrl": base_url,
                            "apiKey": "local-test-key",
                            "models": [{
                                "id": E2E_MODEL_ID,
                                "name": "CLI Test",
                                "api": "openai-completions",
                                "contextWindow": 32000,
                                "maxTokens": 4096
                            }]
                        }
                    }
                }),
            );
            write_json(
                &config_dir.join("config.json"),
                &json!({
                    "providers": [{
                        "id": LM_STUDIO_PROVIDER_ID,
                        "kind": "openai",
                        "label": "CLI Test",
                        "baseUrl": base_url,
                        "needsKey": false,
                        "deployment": "local",
                        "defaultModel": E2E_MODEL_ID,
                        "isPreset": false,
                        "isBuiltin": false,
                    }],
                    "providerIdAliases": {},
                    "mcpServers": [],
                    "skills": [],
                }),
            );
            write_json(
                &agent_dir.join("provider-model-cache.json"),
                &json!({ "byProvider": { LM_STUDIO_PROVIDER_ID: { "models": [E2E_MODEL_ID] } } }),
            );
        }
        cli_workspace_upsert(&agent_dir, WORKSPACE_ID, "project", &workspace, "ask").unwrap();
        Self { root, agent_dir, config_dir, home, workspace, logs: Arc::new(Mutex::new(Vec::new())) }
    }

    pub fn add_workspace(&self, id: &str, name: &str, folder: &Path, permission: &str) {
        cli_workspace_upsert(&self.agent_dir, id, name, folder, permission).unwrap();
    }

    pub fn log_text(&self) -> String {
        self.logs.lock().unwrap().join("\n")
    }
}

struct SilentBonjour;

impl BonjourPublisher for SilentBonjour {
    fn start(
        &self,
        _input: BonjourInput,
        _on_failure: Arc<dyn Fn(String) + Send + Sync>,
    ) -> BoxFut<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn stop(&self) {}
}

fn pick_ephemeral_even_ports() -> Vec<u32> {
    let mut ports = Vec::with_capacity(4);
    let mut held = Vec::with_capacity(4);
    for _ in 0..32 {
        if ports.len() >= 4 {
            break;
        }
        if let Some((listener, port)) = aiden_remote_host::lan_ports::hold_even_loopback_port() {
            ports.push(port);
            held.push(listener);
        }
    }
    drop(held);
    ports
}

/// Thin test handle over the unified `serve_startup::RunningServe` daemon.
pub struct TestServeHost {
    running: RunningServe,
    pub chats: Arc<DaemonChats>,
    pub chat_store: Arc<ChatStore>,
    pub scheduler: Arc<CliScheduler>,
    pub bots: Arc<CliBots>,
    pub bot_application: BotApplicationService,
    pub bot_capability_store: Arc<BotCapabilityStore>,
    pub background_subagents: Arc<CliBackgroundSubagents>,
    pub registry: Option<Arc<StateRegistry>>,
    pub runs: Option<Arc<RemoteRunRegistry>>,
    pub streams: Option<StreamService>,
    pub turn_runner: Option<Arc<dyn TurnRunner>>,
}

impl TestServeHost {
    pub fn registry(&self) -> &Arc<StateRegistry> {
        self.registry.as_ref().expect("Remote is off on this serve instance")
    }

    pub fn runs(&self) -> &Arc<RemoteRunRegistry> {
        self.runs.as_ref().expect("Remote is off on this serve instance")
    }

    pub fn streams(&self) -> &StreamService {
        self.streams.as_ref().expect("Remote is off on this serve instance")
    }

    pub fn turn_runner(&self) -> &Arc<dyn TurnRunner> {
        self.turn_runner.as_ref().expect("Remote is off on this serve instance")
    }

    pub async fn apps(&self, args: &[&str]) -> Result<CliAppsCommandOutput, String> {
        self.apps_with_tty(args, false).await
    }

    pub async fn apps_with_tty(&self, args: &[&str], stdout_is_tty: bool) -> Result<CliAppsCommandOutput, String> {
        let Some(remote) = self.running.remote.as_ref() else {
            return Err(
                "Outside apps reach this server through Remote, which is off. Restart it with `aiden serve` (without --no-remote) to connect apps."
                    .to_owned(),
            );
        };
        remote.apps_with_tty(args, stdout_is_tty).await
    }

    pub async fn revoke_device(&self, device_id: &str) -> Result<bool, String> {
        let Some(remote) = self.running.remote.as_ref() else {
            return Err("Remote is off.".to_owned());
        };
        remote.revoke_device(device_id).await
    }

    pub fn revoke_bot_notice_audience(
        &self,
        device_id: &str,
    ) -> Result<bool, aiden_bots::capability::shared::CapabilityError> {
        self.bots.revoke_bot_notice_audience(device_id)
    }

    pub async fn stop(self) {
        self.running.stop().await;
    }
}

pub async fn start_host(
    fixture: &ServeFixture,
    no_remote: bool,
    analytics_env: EnvSnapshot,
) -> (TestServeHost, Option<Client>) {
    start_host_alerting(fixture, no_remote, analytics_env, None).await
}

/// The person accepts full access and makes a Bot, as with `aiden bots create`, and durable Bots are on.
pub async fn create_durable_bot(
    host: &TestServeHost,
    fixture: &ServeFixture,
    name: &str,
    instructions: &str,
) -> String {
    let accepted = serde_json::json!({
        "version": BOT_FULL_ACCESS_NOTICE_VERSION, "decision": "continue_full", "confirmedForeground": true,
    });
    let _ = host.bots.acknowledge_notice(&accepted).unwrap();
    let file = fixture.agent_dir.join("new-bot.json");
    let avatar = serde_json::json!({ "version": 1, "shape": "wisp", "color": "lilac" });
    let bot = serde_json::json!({ "name": name, "instructions": instructions, "avatar": avatar });
    std::fs::write(&file, serde_json::json!({ "bot": bot }).to_string()).unwrap();
    let bot = host.bots.command(&["create".to_owned(), file.to_string_lossy().into_owned()]).await.unwrap();
    let _ = host.bots.command(&["enable-durable".to_owned()]).await.unwrap();
    bot["id"].as_str().unwrap().to_owned()
}

/// [`start_host`], sending phone alerts through `push_sender`.
pub async fn start_host_alerting(
    fixture: &ServeFixture,
    no_remote: bool,
    analytics_env: EnvSnapshot,
    push_sender: Option<Arc<dyn PushSender>>,
) -> (TestServeHost, Option<Client>) {
    let options = ServeOptions { push_sender, ..ServeOptions::default() };
    start_host_with(fixture, no_remote, analytics_env, options).await
}

/// [`start_host`] with `options` of its own; what a test must never share with this computer
/// (ports, Bonjour, Tailscale) stays the fixture's.
pub async fn start_host_with(
    fixture: &ServeFixture,
    no_remote: bool,
    analytics_env: EnvSnapshot,
    options: ServeOptions,
) -> (TestServeHost, Option<Client>) {
    let logs = Arc::clone(&fixture.logs);
    let env = analytics_env
        .with("HOME", fixture.home.to_string_lossy().as_ref())
        .with("AIDEN_CONFIG_DIR", fixture.config_dir.to_string_lossy().as_ref())
        .with("PATH", "/usr/bin:/bin");
    let options = ServeOptions {
        remote: !no_remote,
        stderr: Arc::new(move |line: &str| {
            logs.lock().unwrap().push(line.trim_end_matches('\n').to_owned());
        }),
        tailscale: Some(Arc::new(NoTailscale)),
        bonjour: Some(Arc::new(SilentBonjour)),
        port_candidates: Some(pick_ephemeral_even_ports()),
        bind_mode: Some(BindMode::Loopback),
        mcp_port: Some(0),
        state_deps: Some(Arc::new(FastDigest(AtomicU64::new(1)))),
        start_analytics: true,
        ..options
    };
    let running = start_serve(&fixture.agent_dir, options, &env).await.unwrap();
    let client = if let Some(ref remote) = running.remote {
        let port = remote.port().await;
        let ca_pem = remote.ca_cert_pem().unwrap();
        Some(Client::new(&ca_pem, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)))
    } else {
        None
    };
    let chats = Arc::clone(&running.chats);
    let chat_store = Arc::clone(&running.chats.chat_store);
    let scheduler = Arc::clone(&running.scheduler);
    let bots = Arc::clone(&running.bots);
    let bot_application = running.bots.application.clone();
    let bot_capability_store = Arc::clone(&running.bots.capability_store);
    let background_subagents = Arc::clone(&running.background_subagents);
    let registry = running.remote.as_ref().map(|r| Arc::clone(&r.state));
    let runs = running.remote.as_ref().map(|r| Arc::clone(&r.runs));
    let streams = running.remote.as_ref().map(|r| r.streams.clone());
    let turn_runner = running.remote.as_ref().map(|r| Arc::clone(&r.turn_runner));
    let host = TestServeHost {
        running,
        chats,
        chat_store,
        scheduler,
        bots,
        bot_application,
        bot_capability_store,
        background_subagents,
        registry,
        runs,
        streams,
        turn_runner,
    };
    (host, client)
}

pub fn fake_provider() -> FakeProvider {
    FakeProvider::start().unwrap()
}

pub fn issue_input(name: &str, device_type: DeviceType, client_version: &str) -> IssueDeviceInput {
    IssueDeviceInput {
        name: name.to_owned(),
        device_type: Some(device_type),
        client_version: client_version.to_owned(),
        ..IssueDeviceInput::default()
    }
}

pub fn enqueue_text(provider: &FakeProvider, prompt: &str, text: &str) {
    provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: Vec::new(),
            final_text: text.to_owned(),
        })
        .unwrap();
}

/// The model lists `path` with `tool`, then says `final_text`.
pub fn enqueue_listing_then_text(provider: &FakeProvider, prompt: &str, tool: &str, path: &str, final_text: &str) {
    let mut args = Object::new();
    args.insert("path", Value::from(path));
    provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: tool.to_owned(), arguments: args }],
            final_text: final_text.to_owned(),
        })
        .unwrap();
}

/// Sends one HTTP/1.1 JSON-RPC POST to the loopback `/mcp` endpoint.
pub async fn mcp_post(
    url: &str,
    token: Option<&str>,
    method: &str,
    params: serde_json::Value,
) -> Result<(u16, serde_json::Value), std::io::Error> {
    static RPC_ID: AtomicU64 = AtomicU64::new(1);
    let parsed = url::Url::parse(url).unwrap();
    let host = parsed.host_str().unwrap_or("127.0.0.1");
    let port = parsed.port().unwrap();
    let path = parsed.path();
    let body = serde_json::to_string(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": RPC_ID.fetch_add(1, Ordering::SeqCst),
        "method": method,
        "params": params,
    }))
    .unwrap();
    let mut stream = TcpStream::connect((host, port)).await?;
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(tok) = token {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(&body);
    stream.write_all(req.as_bytes()).await?;
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line).await?;
    let status: u16 = status_line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut chunked = false;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if trimmed.to_ascii_lowercase().starts_with("transfer-encoding:")
            && trimmed.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }
    let mut raw = Vec::new();
    if chunked {
        loop {
            let mut size_line = String::new();
            reader.read_line(&mut size_line).await?;
            let size = usize::from_str_radix(size_line.trim(), 16).unwrap_or(0);
            if size == 0 {
                break;
            }
            let mut buf = vec![0u8; size];
            reader.read_exact(&mut buf).await?;
            raw.extend_from_slice(&buf);
            let mut crlf = [0u8; 2];
            drop(reader.read_exact(&mut crlf).await);
        }
    } else {
        reader.read_to_end(&mut raw).await?;
    }
    let text = String::from_utf8_lossy(&raw);
    let parsed_body = serde_json::from_str::<serde_json::Value>(&text)
        .unwrap_or_else(|_| serde_json::Value::String(text.into_owned()));
    Ok((status, parsed_body))
}

pub async fn mcp_tool_names(url: &str, token: &str) -> Vec<String> {
    let (status, body) = mcp_post(url, Some(token), "tools/list", serde_json::json!({})).await.unwrap();
    assert_eq!(status, 200, "{body}");
    body["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect()
}

pub async fn mcp_call_tool(url: &str, token: &str, name: &str, args: serde_json::Value) -> serde_json::Value {
    let (status, body) =
        mcp_post(url, Some(token), "tools/call", serde_json::json!({ "name": name, "arguments": args })).await.unwrap();
    assert_eq!(status, 200, "{body}");
    assert!(body["result"].get("isError").is_none(), "{body}");
    body["result"]["structuredContent"].clone()
}

/// Polls until `pred` matches or panics after timeout.
pub async fn wait_until<T, F, Fut>(label: &str, mut read: F, accept: impl Fn(&T) -> bool) -> T
where
    T: std::fmt::Debug,
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    let mut last = None;
    for _ in 0..150 {
        let value = read().await;
        if accept(&value) {
            return value;
        }
        last = Some(value);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("Timed out waiting for {label}: {last:?}");
}

/// Parses SSE `data: ...` JSON frames from accumulated stream text.
pub fn parse_sse_frames(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for block in text.split("\n\n") {
        let data: String = block.lines().filter_map(|line| line.strip_prefix("data: ")).collect::<Vec<_>>().join("\n");
        if data.is_empty() {
            continue;
        }
        if let Ok(parsed) = aiden_json::parse(&data) {
            out.push(parsed);
        }
    }
    out
}

type MemoryFileMap = Arc<Mutex<HashMap<PathBuf, (Vec<u8>, String)>>>;

/// Test-only in-memory [`SubagentRunStoreStorage`] factory (moved out of production `serve_hosts.rs`
/// per Review Finding #28).
#[derive(Clone, Default)]
pub struct MemorySubagentStorageFactory {
    files: MemoryFileMap,
    next_gen: Arc<AtomicU64>,
}

struct MemorySubagentStorage {
    path: PathBuf,
    files: MemoryFileMap,
    next_gen: Arc<AtomicU64>,
}

impl SubagentRunStoreStorage for MemorySubagentStorage {
    fn cleanup(&self) -> BoxStorageFuture<'_, bool> {
        Box::pin(async { Ok(false) })
    }

    fn read(&self) -> BoxStorageFuture<'_, SubagentRunStoreReadResult> {
        Box::pin(async {
            let files = self.files.lock().unwrap();
            match files.get(&self.path) {
                None => Ok(SubagentRunStoreReadResult::Missing),
                Some((contents, generation)) => {
                    Ok(SubagentRunStoreReadResult::Data { contents: contents.clone(), generation: generation.clone() })
                }
            }
        })
    }

    fn write<'a>(&'a self, expected: &'a str, contents: &'a str) -> BoxStorageFuture<'a, String> {
        Box::pin(async move {
            let mut files = self.files.lock().unwrap();
            let current = files.get(&self.path).map_or("missing", |(_, g)| g.as_str());
            if current != expected {
                return Err(SubagentRunStoreStorageError::io("destination changed"));
            }
            let seq = self.next_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let generation = format!("{seq:x}-1-1-1-1-1-1-1-1");
            files.insert(self.path.clone(), (contents.as_bytes().to_vec(), generation.clone()));
            Ok(generation)
        })
    }

    fn sync_directory(&self) -> BoxStorageFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn close(&self) -> BoxStorageFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl MemorySubagentStorageFactory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn as_factory(&self) -> StorageFactory {
        let files = Arc::clone(&self.files);
        let next_gen = Arc::clone(&self.next_gen);
        Arc::new(move |path| {
            Arc::new(MemorySubagentStorage { path, files: Arc::clone(&files), next_gen: Arc::clone(&next_gen) })
                as Arc<dyn SubagentRunStoreStorage>
        })
    }
}

/// Saves a WorktreeSetup hook that is not waited for: it writes its process id to `pid_file` and works
/// on for much longer than a test takes.
pub async fn save_background_setup_hook(hooks: &aiden_hooks::HookService, pid_file: &Path) {
    let command = format!("echo $$ > '{}'; exec sleep 300", pid_file.display());
    hooks
        .save_hook(aiden_hooks::HookProposalInput {
            scope: aiden_hooks::HookScope::Global,
            event: "WorktreeSetup".to_owned(),
            matcher: None,
            handler: Some(serde_json::json!({ "type": "command", "command": command, "async": true })),
            name: Some("Set up".to_owned()),
            existing_id: None,
            delete: false,
            origin: aiden_hooks::HookOrigin::Owner,
        })
        .await
        .unwrap();
    hooks.flush().await;
}

/// The process id a hook wrote to `pid_file`, once it is there.
pub async fn pid_written_to(pid_file: &Path) -> i32 {
    let written = async {
        loop {
            let text = std::fs::read_to_string(pid_file).unwrap_or_default();
            if let Ok(pid) = text.trim().parse() {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), written).await.expect("the hook starts")
}

/// Whether the process still runs. A zombie nobody has reaped yet does not.
pub fn alive(pid: i32) -> bool {
    let output = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    let state = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}

/// The declaration of `name` a request carries.
#[track_caller]
pub fn offered_tool(request: &aiden_agent_core::StreamRequest, name: &str) -> aiden_pi_ai::Tool {
    let tools = aiden_pi_ai::transcript::current_tools(&request.messages);
    tools.into_iter().find(|tool| tool.name == name).unwrap_or_else(|| panic!("no {name}"))
}

pub fn run_git(cwd: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Aiden CLI Test")
        .env("GIT_AUTHOR_EMAIL", "cli@aiden.local")
        .env("GIT_COMMITTER_NAME", "Aiden CLI Test")
        .env("GIT_COMMITTER_EMAIL", "cli@aiden.local")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

pub fn which_node() -> String {
    let out = Command::new("which").arg("node").output().unwrap();
    assert!(out.status.success(), "node binary required for fake LSP script");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
