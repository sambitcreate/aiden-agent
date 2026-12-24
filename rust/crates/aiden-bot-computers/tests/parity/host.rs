//! port-of: main/services/bot-computers/host.test.ts
//! Parity tests for `main/services/bot-computers/host.test.ts`: the real host against a fake
//! Lume CLI, a fake SSH process runner, an in-memory fetch and in-memory secrets.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::too_many_arguments,
    clippy::too_many_lines
)]

use aiden_bot_computers::bounded_process::{BoundedProcessOptions, BoundedProcessResult, CancelToken};
use aiden_bot_computers::guest_driver::{GuestDriverBridgeCommand, GuestDriverBridgeProvider, GuestDriverHostFactory};
use aiden_bot_computers::host::{
    BotComputerDirProvider, BotComputerHostDependencies, BotComputerHostService, BotComputerSecrets,
    GuestDriverExecutableProvider, HostSupport, LumeResolver, LumeRunner, VncExposureProbe,
};
use aiden_bot_computers::lume_cli::{
    LumeCommand, LumeInvocation, LumeLinuxVm, LumeRun, LumeRunResult, RunLumeOptions, lume_args,
};
use aiden_bot_computers::resources::BotComputerResourceProbe;
use aiden_bot_computers::restore_image_download::{RestoreImageFetcher, RestoreImageSpec};
use aiden_bot_computers::shared::{
    BotComputerBuildStep, BotComputerController, BotComputerGuestPermissions, BotComputerRunState,
    BotComputerSetupState, BotComputerUnsupportedReason, BotComputersSettingsPatch,
};
use aiden_bot_computers::ssh::ProcessRunner;
use aiden_bot_computers::types::{
    BOT_COMPUTER_GUEST_PASSWORD_SECRET, BotComputerError, BotComputerErrorCode, BotComputerTakeOverSource,
};
use aiden_bot_computers::vm_names::{BOT_COMPUTER_BASE_VM, bot_computer_vm_name};
use aiden_computer_use::contract::{CUA_DRIVER_TOOL_SCHEMA, CUA_DRIVER_VERSION, CuaDriverError, CuaDriverToolInfo};
use aiden_computer_use::driver::{CuaDriverCallOptions, CuaDriverHostLike, CuaDriverSessionLike};
use async_trait::async_trait;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tempfile::TempDir;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKfakeHostKeyForAidenBotComputerTests0123456789";
const NEWER_HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOtherInstallMakesItsOwnHostKeyForAidenTests987654";
const TEST_PUBLIC_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAidenKeyForBotComputerProvisioningTests012345678 aiden\n";
const NOT_VENDORED: &str = "The pinned Lume helper has not been vendored. Run npm run bot-computers:vendor.";
const VM_LIMIT_TEXT: &str = "[2026-10-21T09:14:03Z] ERROR: Failed to start VM name=aiden-bot-7d793037a0760186 error=Error Domain=VZErrorDomain Code=6 \"The virtual machine failed to start.\" UserInfo={NSLocalizedFailure=The virtual machine failed to start., NSLocalizedFailureReason=The number of virtual machines exceeds the limit. The maximum supported number of active virtual machines has been reached.}\nError: The virtual machine failed to start.\n";

fn restore_image() -> Vec<u8> {
    b"fake macOS restore image for host tests\n".repeat(64)
}

fn newer_image() -> Vec<u8> {
    b"a newer fake macOS restore image for host tests\n".repeat(80)
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn restore_pin(bytes: &[u8]) -> RestoreImageSpec {
    RestoreImageSpec {
        version: "26.6.2".to_owned(),
        build: "25G83".to_owned(),
        url: "https://updates.cdn-apple.com/test/UniversalMac_26.6.2_25G83_Restore.ipsw".to_owned(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(bytes),
    }
}

fn newer_pin(bytes: &[u8]) -> RestoreImageSpec {
    RestoreImageSpec {
        version: "26.7".to_owned(),
        build: "25H5".to_owned(),
        url: "https://updates.cdn-apple.com/test/UniversalMac_26.7_25H5_Restore.ipsw".to_owned(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(bytes),
    }
}

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

fn last<T>(items: &[T]) -> Option<&T> {
    items.last()
}

async fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check() {
        if Instant::now() > deadline {
            panic!("timed out waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/* ───────────────────────────── fake Lume ───────────────────────────── */

#[derive(Clone, Default)]
#[allow(dead_code)]
struct FakeConfig {
    stale: HashSet<String>,
    limit: usize,
    vnc_host: Option<String>,
    stop_delay_ms: u64,
    stop_fails: HashSet<String>,
    stop_fails_booting: HashSet<String>,
    clone_delay_ms: u64,
    run_launch_delay_ms: u64,
    run_ignores_term: bool,
    run_return_delay_ms: u64,
    run_fails_late: HashSet<String>,
    boot_delay_ms: u64,
    host_key: Option<String>,
    vnc_upstream: Option<u16>,
}

#[derive(Clone, Debug)]
struct FakeVm {
    status: String,
    ip: String,
    mac: String,
    host_key: String,
    vnc_password: Option<String>,
    port: Option<u16>,
    pid: Option<u64>,
    shared_dir: Option<String>,
    stop_token: CancelToken,
    run_id: u64,
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
struct LoggedCall {
    at: u64,
    kind: String,
    op: Option<String>,
    name: Option<String>,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    command: Option<String>,
    timeout: Option<String>,
    pid: Option<u64>,
    port: Option<u16>,
}

#[derive(Clone)]
struct FakeLume {
    inner: Arc<FakeLumeInner>,
}

struct FakeLumeInner {
    config: Arc<Mutex<FakeConfig>>,
    state: Arc<Mutex<BTreeMap<String, FakeVm>>>,
    log: Arc<Mutex<Vec<LoggedCall>>>,
    vms_dir: PathBuf,
    missing: Arc<AtomicBool>,
    missing_path: String,
    next_pid: AtomicU64,
    next_port: AtomicU64,
    next_run_id: AtomicU64,
}

impl FakeLume {
    fn new(
        config: Arc<Mutex<FakeConfig>>,
        state: Arc<Mutex<BTreeMap<String, FakeVm>>>,
        log: Arc<Mutex<Vec<LoggedCall>>>,
        vms_dir: PathBuf,
        missing: Arc<AtomicBool>,
        dir: &Path,
    ) -> Self {
        Self {
            inner: Arc::new(FakeLumeInner {
                config,
                state,
                log,
                vms_dir,
                missing,
                missing_path: dir.join("missing-lume").to_string_lossy().into_owned(),
                next_pid: AtomicU64::new(1000),
                next_port: AtomicU64::new(59001),
                next_run_id: AtomicU64::new(1),
            }),
        }
    }

    fn record(&self, mut call: LoggedCall) {
        if call.at == 0 {
            call.at = wall_ms();
        }
        self.inner.log.lock().unwrap().push(call);
    }

    fn is_running(vm: &FakeVm) -> bool {
        vm.status == "running" && vm.pid.is_some()
    }

    fn details(&self, storage: &str, name: &str, vm: &FakeVm) -> Value {
        let config = self.inner.config.lock().unwrap();
        let stale = config.stale.contains(name);
        let running = Self::is_running(vm);
        let vnc_host = config.vnc_host.clone().unwrap_or_else(|| "127.0.0.1".to_owned());
        let status = if stale {
            "provisioning (stale)"
        } else if running {
            "running"
        } else {
            "stopped"
        };
        let vnc_url = if running && !stale {
            json!(format!("vnc://:{}@{}:{}", vm.vnc_password.as_deref().unwrap_or(""), vnc_host, vm.port.unwrap_or(0)))
        } else {
            Value::Null
        };
        json!({
            "name": name,
            "os": "macOS",
            "status": status,
            "provisioningOperation": if stale { json!("unattended_setup") } else { Value::Null },
            "vncUrl": vnc_url,
            "ipAddress": if running && !stale { json!(vm.ip) } else { Value::Null },
            "sshAvailable": if running && !stale { json!(true) } else { Value::Null },
            "locationName": storage,
            "macAddress": vm.mac,
        })
    }

    fn fail(message: &str, code: i32) -> LumeRunResult {
        LumeRunResult { exit_code: Some(code), stdout: String::new(), stderr: format!("Error: {message}\n") }
    }

    fn spawn_vm_boot(&self, name: String, run_id: u64, stop_token: CancelToken, pid: u64) {
        let lume = self.clone();
        let boot_delay = lume.inner.config.lock().unwrap().boot_delay_ms;
        let inner = Arc::clone(&lume.inner);
        tokio::spawn(async move {
            if boot_delay > 0 {
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_millis(boot_delay)) => {}
                    () = stop_token.cancelled() => return,
                }
            }
            if stop_token.is_cancelled() {
                return;
            }
            let port = {
                let mut state = inner.state.lock().unwrap();
                let Some(vm) = state.get_mut(&name) else {
                    return;
                };
                if vm.run_id != run_id || vm.status != "starting" {
                    return;
                }
                let port = inner.next_port.fetch_add(1, Ordering::SeqCst) as u16;
                vm.status = "running".to_owned();
                vm.pid = Some(pid);
                vm.port = Some(port);
                port
            };
            lume.record(LoggedCall {
                at: wall_ms(),
                kind: "vnc".to_owned(),
                name: Some(name.clone()),
                pid: Some(pid),
                port: Some(port),
                ..Default::default()
            });
            stop_token.cancelled().await;
        });
    }
}

#[async_trait]
impl LumeRunner for FakeLume {
    async fn run(
        &self,
        _invocation: &LumeInvocation,
        command: &LumeCommand,
        options: RunLumeOptions,
    ) -> Result<LumeRunResult, BotComputerError> {
        if self.inner.missing.load(Ordering::SeqCst) {
            return Err(BotComputerError::new(
                BotComputerErrorCode::LumeFailed,
                format!("{} is missing.", self.inner.missing_path),
            ));
        }
        let args = lume_args(command, &options.storage)?;
        let mut env = BTreeMap::new();
        for key in ["LUME_TELEMETRY_ENABLED", "LUME_UPDATE_CHECK", "HOME", "SSH_AUTH_SOCK"] {
            if let Some(value) = options.env.get(key) {
                env.insert(key.to_owned(), value.clone());
            }
        }
        let op = command.op_name().to_owned();
        let name_for_log = match command {
            LumeCommand::Create { name, .. }
            | LumeCommand::CreateLinux(LumeLinuxVm { name, .. })
            | LumeCommand::Clone { target: name, .. }
            | LumeCommand::Run(LumeRun { name, .. })
            | LumeCommand::Get { name }
            | LumeCommand::Stop { name, .. }
            | LumeCommand::Delete { name }
            | LumeCommand::Ssh { name, .. } => Some(name.clone()),
            LumeCommand::List => None,
        };
        let cli_pid = self.inner.next_pid.fetch_add(1, Ordering::SeqCst);
        self.record(LoggedCall {
            at: wall_ms(),
            kind: "cli".to_owned(),
            op: Some(op.clone()),
            name: name_for_log,
            args: args.clone(),
            env,
            pid: Some(cli_pid),
            ..Default::default()
        });
        if options.env.get("LUME_TELEMETRY_ENABLED").map(String::as_str) != Some("false")
            || options.env.get("LUME_UPDATE_CHECK").map(String::as_str) != Some("false")
        {
            return Ok(Self::fail("fake lume refuses to run with telemetry or update checks on", 70));
        }
        if let Some(cb) = &options.on_spawn {
            cb();
        }
        if op == "run" {
            let delay = self.inner.config.lock().unwrap().run_launch_delay_ms;
            if delay > 0 {
                match &options.cancel {
                    Some(tok) => {
                        tokio::select! {
                            () = tokio::time::sleep(Duration::from_millis(delay)) => {}
                            () = tok.cancelled() => {
                                return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "The request was cancelled."));
                            }
                        }
                    }
                    None => tokio::time::sleep(Duration::from_millis(delay)).await,
                }
            }
        }
        let delay_ms = |ms: u64| async move {
            if ms > 0 {
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
        };
        match command {
            LumeCommand::CreateLinux(_) => Ok(Self::fail("the macOS host never makes a Linux VM", 78)),
            LumeCommand::Create { name, ipsw, .. } => {
                if !Path::new(ipsw).exists() {
                    return Ok(Self::fail("restore image not found", 1));
                }
                let limit = self.inner.config.lock().unwrap().limit;
                let mut state = self.inner.state.lock().unwrap();
                if state.contains_key(name) {
                    return Ok(Self::fail(&format!("Virtual machine already exists with name: {name}"), 1));
                }
                let running = state.values().filter(|vm| Self::is_running(vm)).count();
                if limit > 0 && running >= limit {
                    return Ok(LumeRunResult {
                        exit_code: Some(1),
                        stdout: String::new(),
                        stderr: VM_LIMIT_TEXT.to_owned(),
                    });
                }
                let count = state.len();
                let host_key =
                    self.inner.config.lock().unwrap().host_key.clone().unwrap_or_else(|| HOST_KEY.to_owned());
                let vm_dir = self.inner.vms_dir.join(name);
                std::fs::create_dir_all(&vm_dir).unwrap();
                std::fs::write(vm_dir.join("disk.img"), b"base").unwrap();
                state.insert(
                    name.clone(),
                    FakeVm {
                        status: "stopped".to_owned(),
                        ip: format!("192.168.64.{}", 10 + count),
                        mac: format!("a6:4f:2c:9e:13:{:02}", 10 + count),
                        host_key,
                        vnc_password: None,
                        port: None,
                        pid: None,
                        shared_dir: None,
                        stop_token: CancelToken::new(),
                        run_id: 0,
                    },
                );
                Ok(LumeRunResult { exit_code: Some(0), stdout: String::new(), stderr: String::new() })
            }
            LumeCommand::Clone { source, target } => {
                {
                    let state = self.inner.state.lock().unwrap();
                    let Some(vm) = state.get(source) else {
                        return Ok(Self::fail(&format!("Virtual machine not found: {source}"), 1));
                    };
                    if Self::is_running(vm) {
                        return Ok(Self::fail(&format!("Virtual machine already running: {source}"), 1));
                    }
                    if state.contains_key(target) {
                        return Ok(Self::fail(&format!("Virtual machine already exists with name: {target}"), 1));
                    }
                }
                let clone_delay = self.inner.config.lock().unwrap().clone_delay_ms;
                if clone_delay > 0 {
                    delay_ms(clone_delay).await;
                    let state = self.inner.state.lock().unwrap();
                    if state.get(source).is_some_and(Self::is_running) {
                        return Ok(Self::fail(
                            &format!("fake lume: {source} started while its disk was being copied"),
                            1,
                        ));
                    }
                }
                let mut state = self.inner.state.lock().unwrap();
                let host_key = state.get(source).map(|vm| vm.host_key.clone()).unwrap_or_else(|| HOST_KEY.to_owned());
                let count = state.len();
                let vm_dir = self.inner.vms_dir.join(target);
                std::fs::create_dir_all(&vm_dir).unwrap();
                std::fs::write(vm_dir.join("disk.img"), b"clone").unwrap();
                state.insert(
                    target.clone(),
                    FakeVm {
                        status: "stopped".to_owned(),
                        ip: format!("192.168.64.{}", 10 + count),
                        mac: format!("a6:4f:2c:9e:14:{:02}", 10 + count),
                        host_key,
                        vnc_password: None,
                        port: None,
                        pid: None,
                        shared_dir: None,
                        stop_token: CancelToken::new(),
                        run_id: 0,
                    },
                );
                Ok(LumeRunResult { exit_code: Some(0), stdout: String::new(), stderr: String::new() })
            }
            LumeCommand::Run(LumeRun { name, vnc_password, shared_dir, log_file, .. }) => {
                let vnc_password = vnc_password.clone().unwrap_or_default();
                let config = self.inner.config.lock().unwrap().clone();
                let shared_ok = Path::new(shared_dir).is_absolute() && Path::new(shared_dir).exists();
                if !shared_ok {
                    return Ok(Self::fail("shared directory must be an existing absolute path tagged :rw", 76));
                }
                if vnc_password.is_empty() {
                    return Ok(Self::fail("Aiden always sets a VNC password", 77));
                }
                let (already_running, stale) = {
                    let state = self.inner.state.lock().unwrap();
                    let Some(vm) = state.get(name) else {
                        return Ok(Self::fail(&format!("Virtual machine not found: {name}"), 1));
                    };
                    (Self::is_running(vm), config.stale.contains(name))
                };
                if already_running {
                    return Ok(Self::fail(&format!("Virtual machine already running: {name}"), 1));
                }
                if stale {
                    return Ok(Self::fail(&format!("Virtual machine is still being provisioned: {name}"), 1));
                }
                let running = self.inner.state.lock().unwrap().values().filter(|vm| Self::is_running(vm)).count();
                if config.limit > 0 && running >= config.limit {
                    if let Some(log_path) = log_file {
                        if let Some(parent) = Path::new(log_path).parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        use std::io::Write as _;
                        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log_path) {
                            let _ = file.write_all(VM_LIMIT_TEXT.as_bytes());
                        }
                    }
                    if config.run_return_delay_ms > 0 {
                        match &options.cancel {
                            Some(tok) => {
                                tokio::select! {
                                    () = tokio::time::sleep(Duration::from_millis(config.run_return_delay_ms)) => {}
                                    () = tok.cancelled() => {
                                        return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "The request was cancelled."));
                                    }
                                }
                            }
                            None => tokio::time::sleep(Duration::from_millis(config.run_return_delay_ms)).await,
                        }
                    }
                    return Ok(LumeRunResult {
                        exit_code: Some(0),
                        stdout: format!(
                            "Started '{name}' in the background (PID 1).\nLog: {}\n",
                            log_file.as_deref().unwrap_or("")
                        ),
                        stderr: String::new(),
                    });
                }
                let run_id = self.inner.next_run_id.fetch_add(1, Ordering::SeqCst);
                let stop_token = CancelToken::new();
                let pid = self.inner.next_pid.fetch_add(1, Ordering::SeqCst);
                {
                    let mut state = self.inner.state.lock().unwrap();
                    let Some(vm) = state.get_mut(name) else {
                        return Ok(Self::fail(&format!("Virtual machine not found: {name}"), 1));
                    };
                    vm.vnc_password = Some(vnc_password.clone());
                    vm.shared_dir = Some(shared_dir.clone());
                    vm.status = "starting".to_owned();
                    vm.pid = None;
                    vm.port = None;
                    vm.stop_token.cancel();
                    vm.stop_token = stop_token.clone();
                    vm.run_id = run_id;
                }
                self.record(LoggedCall {
                    at: wall_ms(),
                    kind: "spawned".to_owned(),
                    name: Some(name.clone()),
                    pid: Some(pid),
                    ..Default::default()
                });
                self.spawn_vm_boot(name.clone(), run_id, stop_token, pid);
                if config.boot_delay_ms == 0 {
                    for _ in 0..100 {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        if self.inner.state.lock().unwrap().get(name).is_some_and(Self::is_running) {
                            break;
                        }
                    }
                }
                if config.run_return_delay_ms > 0 {
                    match &options.cancel {
                        Some(tok) => {
                            tokio::select! {
                                () = tokio::time::sleep(Duration::from_millis(config.run_return_delay_ms)) => {}
                                () = tok.cancelled() => {
                                    return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "The request was cancelled."));
                                }
                            }
                        }
                        None => tokio::time::sleep(Duration::from_millis(config.run_return_delay_ms)).await,
                    }
                }
                if config.run_fails_late.contains(name) {
                    return Ok(LumeRunResult {
                        exit_code: Some(1),
                        stdout: String::new(),
                        stderr: format!("Error: fake lume: '{name}' was launched, then run failed\n"),
                    });
                }
                Ok(LumeRunResult {
                    exit_code: Some(0),
                    stdout: format!(
                        "Started '{name}' in the background (PID {pid}).\nLog: {}\n",
                        log_file.as_deref().unwrap_or("")
                    ),
                    stderr: String::new(),
                })
            }
            LumeCommand::Get { name } => {
                let state = self.inner.state.lock().unwrap();
                let Some(vm) = state.get(name) else {
                    return Ok(Self::fail(&format!("Virtual machine not found: {name}"), 1));
                };
                let details = self.details(&options.storage, name, vm);
                Ok(LumeRunResult {
                    exit_code: Some(0),
                    stdout: format!("{}\n", serde_json::to_string(&json!([details])).unwrap()),
                    stderr: String::new(),
                })
            }
            LumeCommand::List => {
                let state = self.inner.state.lock().unwrap();
                let mut entries: Vec<Value> =
                    state.iter().map(|(name, vm)| self.details(&options.storage, name, vm)).collect();
                entries
                    .sort_by(|a, b| a.get("name").and_then(Value::as_str).cmp(&b.get("name").and_then(Value::as_str)));
                Ok(LumeRunResult {
                    exit_code: Some(0),
                    stdout: format!("{}\n", serde_json::to_string(&Value::Array(entries)).unwrap()),
                    stderr: String::new(),
                })
            }
            LumeCommand::Stop { name, .. } => {
                let config = self.inner.config.lock().unwrap().clone();
                let status = {
                    let state = self.inner.state.lock().unwrap();
                    let Some(vm) = state.get(name) else {
                        return Ok(Self::fail(&format!("Virtual machine not found: {name}"), 1));
                    };
                    if !Self::is_running(vm) {
                        if vm.status == "starting" && config.stop_fails_booting.contains(name) {
                            return Ok(Self::fail(&format!("Failed to stop virtual machine: {name}"), 1));
                        }
                        return Ok(Self::fail(&format!("Virtual machine not running: {name}"), 1));
                    }
                    vm.status.clone()
                };
                let _ = status;
                if config.stop_fails.contains(name) {
                    return Ok(Self::fail(&format!("Failed to stop virtual machine: {name}"), 1));
                }
                if config.stop_delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(config.stop_delay_ms)).await;
                }
                let token = {
                    let mut state = self.inner.state.lock().unwrap();
                    let Some(vm) = state.get_mut(name) else {
                        return Ok(Self::fail(&format!("Virtual machine not found: {name}"), 1));
                    };
                    vm.status = "stopped".to_owned();
                    vm.pid = None;
                    vm.port = None;
                    vm.stop_token.clone()
                };
                token.cancel();
                Ok(LumeRunResult { exit_code: Some(0), stdout: String::new(), stderr: String::new() })
            }
            LumeCommand::Delete { name } => {
                let mut state = self.inner.state.lock().unwrap();
                let Some(vm) = state.get(name) else {
                    return Ok(Self::fail(&format!("Virtual machine not found: {name}"), 1));
                };
                if Self::is_running(vm) {
                    return Ok(Self::fail(&format!("Virtual machine already running: {name}"), 1));
                }
                state.remove(name);
                let _ = std::fs::remove_dir_all(self.inner.vms_dir.join(name));
                Ok(LumeRunResult { exit_code: Some(0), stdout: String::new(), stderr: String::new() })
            }
            LumeCommand::Ssh { name, command: ssh_command, timeout_seconds } => {
                let timeout = timeout_seconds.unwrap_or(60).to_string();
                self.record(LoggedCall {
                    at: wall_ms(),
                    kind: "ssh".to_owned(),
                    op: Some("ssh".to_owned()),
                    name: Some(name.clone()),
                    command: Some(ssh_command.clone()),
                    timeout: Some(timeout.clone()),
                    ..Default::default()
                });
                let state = self.inner.state.lock().unwrap();
                let Some(vm) = state.get(name) else {
                    return Ok(Self::fail(&format!("VM '{name}' not found"), 1));
                };
                if !Self::is_running(vm) {
                    return Ok(Self::fail(&format!("VM '{name}' is not running"), 1));
                }
                let stdout = if ssh_command.trim() == "cat /etc/ssh/ssh_host_ed25519_key.pub" {
                    format!("{} root@guest\n", vm.host_key)
                } else {
                    String::new()
                };
                Ok(LumeRunResult { exit_code: Some(0), stdout, stderr: String::new() })
            }
        }
    }
}

struct FakeResolver {
    shared: Shared,
    error: Option<BotComputerError>,
}

#[async_trait]
impl LumeResolver for FakeResolver {
    async fn resolve(&self) -> Result<LumeInvocation, BotComputerError> {
        if let Some(err) = &self.error {
            return Err(err.clone());
        }
        let _ = &self.shared;
        Ok(LumeInvocation { command: "fake-lume".to_owned(), prefix_args: Vec::new() })
    }
}

/* ───────────────────────────── fetch / secrets / probes ───────────────────────────── */

#[derive(Clone, Debug, PartialEq, Eq)]
struct FetchRecord {
    url: String,
    redirect: String,
}

struct DefaultFetcher {
    records: Arc<Mutex<Vec<FetchRecord>>>,
    served: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}

#[async_trait]
impl RestoreImageFetcher for DefaultFetcher {
    async fn download(
        &self,
        url: &str,
        have: u64,
        partial_path: &Path,
        _total_bytes: u64,
        cancel: CancelToken,
        on_received: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Result<(), BotComputerError> {
        self.records.lock().unwrap().push(FetchRecord { url: url.to_owned(), redirect: "error".to_owned() });
        let bytes = self.served.lock().unwrap().get(url).cloned().unwrap_or_else(restore_image);
        if cancel.is_cancelled() {
            return Err(BotComputerError::new(
                BotComputerErrorCode::Cancelled,
                "Setting up Bot computers was cancelled.",
            ));
        }
        if have > 0 {
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(partial_path).unwrap();
            file.write_all(&bytes[have as usize..]).unwrap();
            on_received(bytes.len() as u64);
        } else {
            std::fs::write(partial_path, &bytes).unwrap();
            on_received(bytes.len() as u64);
        }
        Ok(())
    }
}

struct MemorySecrets {
    map: Mutex<HashMap<String, String>>,
}

impl MemorySecrets {
    fn new() -> Self {
        Self { map: Mutex::new(HashMap::new()) }
    }

    fn get_sync(&self, name: &str) -> Option<String> {
        self.map.lock().unwrap().get(name).cloned()
    }

    fn set_sync(&self, name: &str, value: &str) {
        self.map.lock().unwrap().insert(name.to_owned(), value.to_owned());
    }

    fn has(&self, name: &str) -> bool {
        self.map.lock().unwrap().contains_key(name)
    }
}

#[async_trait]
impl BotComputerSecrets for MemorySecrets {
    async fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.get_sync(name))
    }

    async fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.set_sync(name, value);
        Ok(())
    }

    async fn delete_family(&self, prefix: &str) -> Result<(), String> {
        self.map.lock().unwrap().retain(|key, _| key != prefix && !key.starts_with(&format!("{prefix}:")));
        Ok(())
    }
}

struct DirProvider {
    root: PathBuf,
}

#[async_trait]
impl BotComputerDirProvider for DirProvider {
    async fn bot_computer_dir(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(self.root.join("bots").join(bot_id).join("Computer"))
    }
}

struct CapName;

#[async_trait]
impl aiden_bot_computers::host::BotNameProvider for CapName {
    async fn bot_name(&self, bot_id: &str) -> Result<String, String> {
        let mut chars = bot_id.chars();
        match chars.next() {
            Some(first) => Ok(first.to_uppercase().collect::<String>() + chars.as_str()),
            None => Ok(String::new()),
        }
    }
}

struct TestProbe {
    disk: AtomicU64,
    mem: Arc<AtomicU64>,
}

impl TestProbe {
    fn plenty() -> Arc<Self> {
        Arc::new(Self {
            disk: AtomicU64::new(10_000_000_000_000),
            mem: Arc::new(AtomicU64::new(64 * 1024 * 1024 * 1024)),
        })
    }

    fn with_disk(disk: u64) -> Arc<Self> {
        Arc::new(Self { disk: AtomicU64::new(disk), mem: Arc::new(AtomicU64::new(64 * 1024 * 1024 * 1024)) })
    }
}

#[async_trait]
impl BotComputerResourceProbe for TestProbe {
    async fn free_disk_bytes(&self, _dir: &Path) -> Result<u64, String> {
        Ok(self.disk.load(Ordering::SeqCst))
    }

    async fn available_memory_bytes(&self) -> Result<u64, String> {
        Ok(self.mem.load(Ordering::SeqCst))
    }
}

struct FnProbe {
    disk: Arc<dyn Fn() -> u64 + Send + Sync>,
    mem: Arc<dyn Fn() -> Result<u64, String> + Send + Sync>,
}

#[async_trait]
impl BotComputerResourceProbe for FnProbe {
    async fn free_disk_bytes(&self, _dir: &Path) -> Result<u64, String> {
        Ok((self.disk)())
    }

    async fn available_memory_bytes(&self) -> Result<u64, String> {
        (self.mem)()
    }
}

struct GateProbe {
    released: watch::Sender<bool>,
}

#[async_trait]
impl BotComputerResourceProbe for GateProbe {
    async fn free_disk_bytes(&self, _dir: &Path) -> Result<u64, String> {
        Ok(10_000_000_000_000)
    }

    async fn available_memory_bytes(&self) -> Result<u64, String> {
        let mut rx = self.released.subscribe();
        let _ = rx.wait_for(|released| *released).await;
        Ok(64 * 1024 * 1024 * 1024)
    }
}

struct AlwaysExternal;

#[async_trait]
impl VncExposureProbe for AlwaysExternal {
    async fn exposed(&self, _port: u16) -> bool {
        false
    }
}

struct FlagExposure(Arc<AtomicBool>);

#[async_trait]
impl VncExposureProbe for FlagExposure {
    async fn exposed(&self, _port: u16) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
struct StartGate {
    hold: Mutex<Option<(tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>)>>,
}

struct GateArmed {
    at_gate: tokio::sync::oneshot::Receiver<()>,
    release: tokio::sync::oneshot::Sender<()>,
}

impl StartGate {
    fn arm(&self) -> GateArmed {
        let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        *self.hold.lock().unwrap() = Some((reached_tx, release_rx));
        GateArmed { at_gate: reached_rx, release: release_tx }
    }

    fn probe(self: &Arc<Self>) -> Arc<dyn VncExposureProbe> {
        Arc::new(GateProbeImpl(Arc::clone(self)))
    }
}

struct GateProbeImpl(Arc<StartGate>);

#[async_trait]
impl VncExposureProbe for GateProbeImpl {
    async fn exposed(&self, _port: u16) -> bool {
        let held = self.0.hold.lock().unwrap().take();
        if let Some((reached, release)) = held {
            let _ = reached.send(());
            let _ = release.await;
        }
        false
    }
}

/* ───────────────────────────── SSH process runner fake ───────────────────────────── */

#[derive(Clone, Debug)]
struct SshCall {
    args: Vec<String>,
    stdin: Option<String>,
    stdin_file: Option<PathBuf>,
}

struct FakeProcessRunner {
    shared: Shared,
}

#[async_trait]
impl ProcessRunner for FakeProcessRunner {
    async fn run(
        &self,
        command: &str,
        args: &[String],
        options: BoundedProcessOptions,
    ) -> Result<BoundedProcessResult, BotComputerError> {
        let done = BoundedProcessResult {
            exit_code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            timed_out: false,
        };
        if command.ends_with("ssh-keygen") {
            let file =
                args.iter().position(|a| a == "-f").and_then(|index| args.get(index + 1)).cloned().unwrap_or_default();
            std::fs::write(&file, b"PRIVATE").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
            }
            std::fs::write(format!("{file}.pub"), TEST_PUBLIC_KEY).unwrap();
            return Ok(done);
        }
        self.shared.ssh_calls.lock().unwrap().push(SshCall {
            args: args.to_vec(),
            stdin: options.stdin.clone(),
            stdin_file: options.stdin_file.clone(),
        });
        let address = args.iter().position(|a| a == "--").and_then(|index| args.get(index + 1)).cloned();
        let guest = address.and_then(|ip| {
            let state = self.shared.fake.inner.state.lock().unwrap();
            state.values().find(|vm| vm.ip == ip).cloned()
        });
        if let Some(guest) = &guest {
            let known_hosts = self.shared.root.join("known_hosts");
            let pinned = std::fs::read_to_string(&known_hosts).unwrap_or_default();
            let wanted = format!("aiden-bot-computer {}", guest.host_key);
            if !pinned.lines().any(|line| line == wanted) {
                return Ok(BoundedProcessResult {
                    exit_code: Some(255),
                    stderr: "Host key verification failed.\n".to_owned(),
                    ..done
                });
            }
        }
        let fail = self.shared.ssh_fail.lock().unwrap().clone();
        if fail.is_some_and(|f| f(args)) {
            return Ok(BoundedProcessResult {
                exit_code: Some(1),
                stderr: "the guest step failed\n".to_owned(),
                ..done
            });
        }
        let stdout_fn = self.shared.ssh_stdout.lock().unwrap().clone();
        let stdout = stdout_fn.and_then(|f| f(args)).unwrap_or_else(|| "guest says hi\n".to_owned());
        Ok(BoundedProcessResult { stdout, ..done })
    }
}

/* ───────────────────────────── guest driver fake ───────────────────────────── */

#[derive(Default)]
struct GuestDriverShared {
    bridges: Mutex<Vec<GuestDriverBridgeCommand>>,
    permissions: Mutex<(bool, bool)>,
    calls: Mutex<Vec<(String, Value)>>,
    grant_on_prompt: bool,
    hang_on: Option<String>,
    /// Sessions and hosts closed so far: every one opened must end, or its SSH bridge stays up.
    sessions_closed: AtomicUsize,
    hosts_closed: AtomicUsize,
}

#[derive(Clone)]
struct FakeGuestDriverHostFactory {
    shared: Arc<GuestDriverShared>,
}

struct FakeGuestDriverHost {
    shared: Arc<GuestDriverShared>,
    bridge: Arc<dyn GuestDriverBridgeProvider>,
}

struct FakeGuestDriverSession {
    shared: Arc<GuestDriverShared>,
    closed: AtomicBool,
}

#[async_trait]
impl GuestDriverHostFactory for FakeGuestDriverHostFactory {
    async fn create_host_with_bridge(
        &self,
        bridge: Arc<dyn GuestDriverBridgeProvider>,
        _cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn CuaDriverHostLike>, String> {
        Ok(Arc::new(FakeGuestDriverHost { shared: Arc::clone(&self.shared), bridge }))
    }
}

#[async_trait]
impl CuaDriverHostLike for FakeGuestDriverHost {
    async fn create_session(
        &self,
        _cancel: CancellationToken,
    ) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError> {
        let command = self.bridge.bridge().await.map_err(|e| CuaDriverError::new("connection_failed", e))?;
        self.shared.bridges.lock().unwrap().push(command);
        Ok(Arc::new(FakeGuestDriverSession { shared: Arc::clone(&self.shared), closed: AtomicBool::new(false) }))
    }

    async fn shutdown(&self) -> Result<(), CuaDriverError> {
        self.shared.hosts_closed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn into_aiden(value: &Value) -> aiden_json::Value {
    aiden_json::to_value(value).unwrap()
}

#[async_trait]
impl CuaDriverSessionLike for FakeGuestDriverSession {
    fn ready(&self) -> bool {
        true
    }

    fn tool_catalog(&self) -> BTreeMap<String, CuaDriverToolInfo> {
        BTreeMap::new()
    }

    async fn call_tool(
        &self,
        name: &str,
        args: aiden_json::Object,
        options: CuaDriverCallOptions,
    ) -> Result<aiden_json::Value, CuaDriverError> {
        let args_value: Value = serde_json::to_value(&args).unwrap_or(Value::Null);
        self.shared.calls.lock().unwrap().push((name.to_owned(), args_value.clone()));
        if self.shared.hang_on.as_deref() == Some(name) {
            match options.cancel {
                Some(token) => {
                    tokio::select! {
                        () = token.cancelled() => {}
                        () = std::future::pending::<()>() => {}
                    }
                }
                None => std::future::pending::<()>().await,
            }
            return Err(CuaDriverError::new("cancelled", "The guest driver call was cancelled."));
        }
        let value = match name {
            "check_permissions" => {
                let prompt = args_value.get("prompt").and_then(Value::as_bool).unwrap_or(false);
                let mut perms = self.shared.permissions.lock().unwrap();
                if prompt && self.shared.grant_on_prompt {
                    *perms = (true, true);
                }
                let (accessibility, screen_recording) = *perms;
                json!({
                    "structuredContent": {
                        "accessibility": accessibility,
                        "screen_recording": screen_recording,
                        "screen_recording_capturable": true
                    }
                })
            }
            "health_report" => json!({
                "structuredContent": {
                    "driver_version": CUA_DRIVER_VERSION,
                    "schema_version": CUA_DRIVER_TOOL_SCHEMA
                }
            }),
            "list_apps" => json!({ "structuredContent": { "apps": [{ "name": "Safari", "pid": 10 }] } }),
            "list_windows" => json!({ "structuredContent": { "windows": [{ "pid": 10, "window_id": 99 }] } }),
            "get_window_state" => json!({ "content": [{ "type": "image", "data": "base64img" }] }),
            _ => json!({ "structuredContent": { "called": name, "args": args_value } }),
        };
        Ok(into_aiden(&value))
    }

    async fn close(&self) -> Result<(), CuaDriverError> {
        if !self.closed.swap(true, Ordering::SeqCst) {
            self.shared.sessions_closed.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }
}

struct StaticExecutable {
    path: PathBuf,
    error: Option<String>,
}

#[async_trait]
impl GuestDriverExecutableProvider for StaticExecutable {
    async fn resolve(&self, _cancel: Option<CancelToken>) -> Result<String, String> {
        match &self.error {
            Some(error) => Err(error.clone()),
            None => Ok(self.path.to_string_lossy().into_owned()),
        }
    }
}

struct GuestDriverHarness {
    _tmp: TempDir,
    overrides: Overrides,
    driver_file: PathBuf,
    notice_file: PathBuf,
    shared: Arc<GuestDriverShared>,
}

impl GuestDriverHarness {
    fn new(options: GuestDriverOptions) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let permissions_file = tmp.path().join("permissions.json");
        let _ = permissions_file;
        let driver_file = tmp.path().join("cua-driver");
        std::fs::write(&driver_file, b"vendored driver bytes").unwrap();
        let notice_file = tmp.path().join("LICENSE.cua-driver.md");
        std::fs::write(&notice_file, b"MIT License").unwrap();
        let shared = Arc::new(GuestDriverShared {
            grant_on_prompt: options.grant_on_prompt,
            hang_on: options.hang_on.clone(),
            ..Default::default()
        });
        let executable: Arc<dyn GuestDriverExecutableProvider> = match &options.executable_error {
            Some(error) => Arc::new(StaticExecutable { path: driver_file.clone(), error: Some(error.clone()) }),
            None => Arc::new(StaticExecutable { path: driver_file.clone(), error: None }),
        };
        let notice_notice = notice_file.clone();
        let overrides = Overrides {
            guest_driver_executable: Some(executable),
            guest_driver_notice: Some(Arc::new(move || Some(notice_notice.to_string_lossy().into_owned()))),
            guest_driver_host: Some(Arc::new(FakeGuestDriverHostFactory { shared: Arc::clone(&shared) })),
            permission_poll_ms: Some(20),
            ..Default::default()
        };
        Self { _tmp: tmp, overrides, driver_file, notice_file, shared }
    }

    fn grant(&self) {
        *self.shared.permissions.lock().unwrap() = (true, true);
    }

    fn tool_calls(&self) -> Vec<String> {
        self.shared.calls.lock().unwrap().iter().map(|(name, _)| name.clone()).collect()
    }

    fn bridge_count(&self) -> usize {
        self.shared.bridges.lock().unwrap().len()
    }
}

#[derive(Default)]
struct GuestDriverOptions {
    grant_on_prompt: bool,
    executable_error: Option<String>,
    hang_on: Option<String>,
}

/* ───────────────────────────── harness ───────────────────────────── */

#[derive(Default)]
struct Events {
    ready: AtomicUsize,
    removed: AtomicUsize,
}

struct IdleEntry {
    callback: Arc<dyn Fn() + Send + Sync>,
    ms: u64,
    cancelled: AtomicBool,
}

impl IdleEntry {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn callback(&self) {
        (self.callback)();
    }
}

#[derive(Clone)]
struct Shared {
    _tmp: Arc<TempDir>,
    dir: PathBuf,
    root: PathBuf,
    config: Arc<Mutex<FakeConfig>>,
    fake: FakeLume,
    missing_lume: Arc<AtomicBool>,
    secrets: Arc<MemorySecrets>,
    ssh_calls: Arc<Mutex<Vec<SshCall>>>,
    ssh_fail: Arc<Mutex<Option<Arc<dyn Fn(&[String]) -> bool + Send + Sync>>>>,
    ssh_stdout: Arc<Mutex<Option<Arc<dyn Fn(&[String]) -> Option<String> + Send + Sync>>>>,
    fetch_records: Arc<Mutex<Vec<FetchRecord>>>,
    served: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    idle: Arc<Mutex<Vec<Arc<IdleEntry>>>>,
    events: Arc<Events>,
    clock: Arc<Mutex<u64>>,
}

impl Shared {
    fn new() -> Self {
        let tmp = Arc::new(tempfile::tempdir().unwrap());
        let dir = tmp.path().to_path_buf();
        let root = dir.join("bot-computers");
        let config = Arc::new(Mutex::new(FakeConfig::default()));
        let state = Arc::new(Mutex::new(BTreeMap::new()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let missing = Arc::new(AtomicBool::new(false));
        let fake = FakeLume::new(Arc::clone(&config), state, log, root.join("vms"), Arc::clone(&missing), &dir);
        Self {
            _tmp: tmp,
            dir,
            root,
            config,
            fake,
            missing_lume: missing,
            secrets: Arc::new(MemorySecrets::new()),
            ssh_calls: Arc::new(Mutex::new(Vec::new())),
            ssh_fail: Arc::new(Mutex::new(None)),
            ssh_stdout: Arc::new(Mutex::new(None)),
            fetch_records: Arc::new(Mutex::new(Vec::new())),
            served: Arc::new(Mutex::new(HashMap::new())),
            idle: Arc::new(Mutex::new(Vec::new())),
            events: Arc::new(Events::default()),
            clock: Arc::new(Mutex::new(1_000_000_000)),
        }
    }
}

#[derive(Clone)]
struct HostSpec {
    image: RestoreImageSpec,
    support: HostSupport,
    resources: Arc<dyn BotComputerResourceProbe>,
    bot_computer_dir: Arc<dyn BotComputerDirProvider>,
    vnc_exposed: Arc<dyn VncExposureProbe>,
    lume_error: Option<BotComputerError>,
    fetcher: Option<Arc<dyn RestoreImageFetcher>>,
    run_process: Option<Arc<dyn ProcessRunner>>,
    guest_driver_executable: Option<Arc<dyn GuestDriverExecutableProvider>>,
    guest_driver_notice: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    guest_driver_host: Option<Arc<dyn GuestDriverHostFactory>>,
    permission_poll_ms: u64,
    permission_wait_ms: u64,
    analytics: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    on_setup_ready: Option<Arc<dyn Fn() + Send + Sync>>,
    on_removed: Option<Arc<dyn Fn() + Send + Sync>>,
    launch_settle_ms: u64,
}

#[derive(Default)]
struct Overrides {
    resources: Option<Arc<dyn BotComputerResourceProbe>>,
    fetcher: Option<Arc<dyn RestoreImageFetcher>>,
    support: Option<HostSupport>,
    bot_computer_dir: Option<Arc<dyn BotComputerDirProvider>>,
    vnc_exposed: Option<Arc<dyn VncExposureProbe>>,
    lume_error: Option<BotComputerError>,
    image: Option<RestoreImageSpec>,
    run_process: Option<Arc<dyn ProcessRunner>>,
    guest_driver_executable: Option<Arc<dyn GuestDriverExecutableProvider>>,
    guest_driver_notice: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    guest_driver_host: Option<Arc<dyn GuestDriverHostFactory>>,
    permission_poll_ms: Option<u64>,
    permission_wait_ms: Option<u64>,
    analytics: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    on_setup_ready: Option<Arc<dyn Fn() + Send + Sync>>,
    on_removed: Option<Arc<dyn Fn() + Send + Sync>>,
    launch_settle_ms: Option<u64>,
}

fn default_probe() -> Arc<dyn BotComputerResourceProbe> {
    TestProbe::plenty()
}

fn build_host(shared: &Shared, spec: &HostSpec) -> Result<BotComputerHostService, String> {
    let image_bytes = restore_image();
    let _ = image_bytes;
    let idle = Arc::clone(&shared.idle);
    let schedule: aiden_bot_computers::host::Scheduler = Arc::new(move |cb, ms| {
        let entry = Arc::new(IdleEntry { callback: cb, ms, cancelled: AtomicBool::new(false) });
        idle.lock().unwrap().push(Arc::clone(&entry));
        let entry_cancel = Arc::clone(&entry);
        aiden_bot_computers::host::ScheduleCancel::new(Arc::new(move || {
            entry_cancel.cancelled.store(true, Ordering::SeqCst);
        }))
    });
    let clock = Arc::clone(&shared.clock);
    let now = Arc::new(move || *clock.lock().unwrap());
    let events_ready = Arc::clone(&shared.events);
    let on_setup_ready: Arc<dyn Fn() + Send + Sync> = match &spec.on_setup_ready {
        Some(cb) => Arc::clone(cb),
        None => Arc::new(move || {
            events_ready.ready.fetch_add(1, Ordering::SeqCst);
        }),
    };
    let events_removed = Arc::clone(&shared.events);
    let on_removed: Arc<dyn Fn() + Send + Sync> = match &spec.on_removed {
        Some(cb) => Arc::clone(cb),
        None => Arc::new(move || {
            events_removed.removed.fetch_add(1, Ordering::SeqCst);
        }),
    };
    let mut env = BTreeMap::new();
    env.insert("LANG".to_owned(), "en_US.UTF-8".to_owned());
    env.insert("AIDEN_E2E_FAKE_LUME_LOG".to_owned(), "/must/not/pass/through".to_owned());
    env.insert("LUME_TELEMETRY_ENABLED".to_owned(), "true".to_owned());
    let default_fetcher: Arc<dyn RestoreImageFetcher> =
        Arc::new(DefaultFetcher { records: Arc::clone(&shared.fetch_records), served: Arc::clone(&shared.served) });
    let default_runner: Arc<dyn ProcessRunner> = Arc::new(FakeProcessRunner { shared: shared.clone() });
    let support = spec.support;
    let deps = BotComputerHostDependencies {
        root: shared.root.clone(),
        lume_resolver: Arc::new(FakeResolver { shared: shared.clone(), error: spec.lume_error.clone() }),
        lume_runner: Arc::new(shared.fake.clone()),
        support: Arc::new(move || support),
        bot_computer_dir: Arc::clone(&spec.bot_computer_dir),
        bot_name: Some(Arc::new(CapName)),
        secrets: Arc::clone(&shared.secrets) as Arc<dyn BotComputerSecrets>,
        env,
        resources: Arc::clone(&spec.resources),
        image: spec.image.clone(),
        fetcher: Some(spec.fetcher.clone().unwrap_or(default_fetcher)),
        now_ms: now,
        schedule,
        poll_interval_ms: 20,
        start_timeout_ms: 20_000,
        launch_settle_ms: spec.launch_settle_ms,
        ssh_command: None,
        keygen_command: None,
        run_process: spec.run_process.clone().unwrap_or(default_runner),
        vnc_exposed: Arc::clone(&spec.vnc_exposed),
        control: None,
        activity: None,
        guest_driver_executable: spec.guest_driver_executable.clone(),
        guest_driver_notice: spec.guest_driver_notice.clone(),
        guest_driver_host: spec
            .guest_driver_host
            .clone()
            .unwrap_or_else(|| Arc::new(aiden_bot_computers::guest_driver::SshGuestDriverHostFactory)),
        permission_wait_ms: spec.permission_wait_ms,
        permission_poll_ms: spec.permission_poll_ms,
        on_setup_ready: Some(on_setup_ready),
        on_removed: Some(on_removed),
        analytics_set_up: spec.analytics.clone(),
        log: None,
    };
    BotComputerHostService::from_deps(deps).map_err(|e| format!("host setup failed: {e}"))
}

#[derive(Clone)]
pub(crate) struct Harness {
    shared: Shared,
    host: BotComputerHostService,
    spec: HostSpec,
    relaunched: Arc<Mutex<Vec<BotComputerHostService>>>,
}

impl Harness {
    fn new(overrides: Overrides) -> Self {
        let shared = Shared::new();
        let image = overrides.image.clone().unwrap_or_else(|| restore_pin(&restore_image()));
        let spec = HostSpec {
            image,
            support: overrides.support.unwrap_or_else(HostSupport::supported),
            resources: overrides.resources.unwrap_or_else(default_probe),
            bot_computer_dir: overrides
                .bot_computer_dir
                .unwrap_or_else(|| Arc::new(DirProvider { root: shared.dir.clone() })),
            vnc_exposed: overrides.vnc_exposed.unwrap_or_else(|| Arc::new(AlwaysExternal)),
            lume_error: overrides.lume_error,
            fetcher: overrides.fetcher,
            run_process: overrides.run_process,
            guest_driver_executable: overrides.guest_driver_executable,
            guest_driver_notice: overrides.guest_driver_notice,
            guest_driver_host: overrides.guest_driver_host,
            permission_poll_ms: overrides.permission_poll_ms.unwrap_or(3_000),
            permission_wait_ms: overrides.permission_wait_ms.unwrap_or(30 * 60_000),
            analytics: overrides.analytics,
            on_setup_ready: overrides.on_setup_ready,
            on_removed: overrides.on_removed,
            launch_settle_ms: overrides.launch_settle_ms.unwrap_or(10_000),
        };
        let host = build_host(&shared, &spec).unwrap();
        Self { shared, host, spec, relaunched: Arc::new(Mutex::new(Vec::new())) }
    }

    fn dir(&self) -> &Path {
        &self.shared.dir
    }

    fn root(&self) -> &Path {
        &self.shared.root
    }

    fn config(&self) -> std::sync::MutexGuard<'_, FakeConfig> {
        self.shared.config.lock().unwrap()
    }

    fn write_config(&self) {}

    fn advance(&self, ms: u64) {
        *self.shared.clock.lock().unwrap() += ms;
    }

    fn calls(&self) -> Vec<LoggedCall> {
        self.shared.fake.inner.log.lock().unwrap().clone()
    }

    fn cli_calls(&self) -> Vec<LoggedCall> {
        self.calls().into_iter().filter(|call| call.kind == "cli").collect()
    }

    fn ops(&self) -> Vec<String> {
        self.cli_calls().into_iter().filter_map(|call| call.op).collect()
    }

    fn serve(&self, url: &str, bytes: &[u8]) {
        self.shared.served.lock().unwrap().insert(url.to_owned(), bytes.to_vec());
    }

    fn vm_running(&self, vm_name: &str) -> bool {
        let state = self.shared.fake.inner.state.lock().unwrap();
        state.get(vm_name).is_some_and(FakeLume::is_running)
    }

    fn vm_pid(&self, vm_name: &str) -> Option<u64> {
        self.shared.fake.inner.state.lock().unwrap().get(vm_name).and_then(|vm| vm.pid)
    }

    fn vm_names(&self) -> Vec<String> {
        self.shared.fake.inner.state.lock().unwrap().keys().cloned().collect()
    }

    fn fake_insert_vm(&self, name: &str, status: &str, ip: &str, host_key: &str) {
        let mut state = self.shared.fake.inner.state.lock().unwrap();
        state.insert(
            name.to_owned(),
            FakeVm {
                status: status.to_owned(),
                ip: ip.to_owned(),
                mac: "a6:4f:2c:9e:13:10".to_owned(),
                host_key: host_key.to_owned(),
                vnc_password: None,
                port: None,
                pid: None,
                shared_dir: None,
                stop_token: CancelToken::new(),
                run_id: 0,
            },
        );
    }

    fn last_active_idle(&self) -> Option<Arc<IdleEntry>> {
        self.shared.idle.lock().unwrap().iter().rev().find(|e| !e.is_cancelled()).cloned()
    }

    fn relaunch_with(&self, update: impl FnOnce(&mut HostSpec)) -> BotComputerHostService {
        let mut spec = self.spec.clone();
        update(&mut spec);
        let host = build_host(&self.shared, &spec).unwrap();
        self.relaunched.lock().unwrap().push(host.clone());
        host
    }

    fn relaunch_default(&self) -> BotComputerHostService {
        self.relaunch_with(|_| {})
    }

    async fn cleanup(&self) {
        let _ = self.host.shutdown(5_000).await;
        let relaunched: Vec<BotComputerHostService> = self.relaunched.lock().unwrap().clone();
        for host in relaunched {
            let _ = host.shutdown(5_000).await;
        }
    }
}

impl Harness {
    /// A default harness for the integration test world (fake Lume, fake fetch, fake ssh).
    pub(crate) fn integration_default() -> Self {
        Self::new(Overrides::default())
    }

    pub(crate) fn service(&self) -> BotComputerHostService {
        self.host.clone()
    }

    pub(crate) fn base_dir(&self) -> PathBuf {
        self.shared.dir.clone()
    }

    pub(crate) fn vms_root(&self) -> PathBuf {
        self.shared.root.join("vms")
    }

    pub(crate) fn home_dir(&self) -> PathBuf {
        self.shared.root.join("home")
    }

    pub(crate) fn lume_cli_calls(&self) -> Vec<(String, Vec<String>, BTreeMap<String, String>)> {
        self.cli_calls().into_iter().map(|call| (call.op.unwrap_or_default(), call.args, call.env)).collect()
    }

    pub(crate) fn run_calls_for(&self, vm_name: &str) -> Vec<Vec<String>> {
        self.cli_calls()
            .into_iter()
            .filter(|call| call.op.as_deref() == Some("run"))
            .filter(|call| call.args.get(1).map(String::as_str) == Some(vm_name))
            .map(|call| call.args.clone())
            .collect()
    }

    pub(crate) async fn shutdown(&self) {
        self.cleanup().await;
    }
}

async fn with_host<F, Fut>(overrides: Overrides, run: F)
where
    F: FnOnce(Harness) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let context = Harness::new(overrides);
    let cleanup = context.clone();
    run(context).await;
    cleanup.cleanup().await;
}

fn guest_overrides(guest: &GuestDriverHarness) -> Overrides {
    Overrides {
        guest_driver_executable: guest.overrides.guest_driver_executable.clone(),
        guest_driver_notice: guest.overrides.guest_driver_notice.clone(),
        guest_driver_host: guest.overrides.guest_driver_host.clone(),
        permission_poll_ms: guest.overrides.permission_poll_ms,
        permission_wait_ms: guest.overrides.permission_wait_ms,
        ..Default::default()
    }
}

async fn with_guest_host<F, Fut>(guest: GuestDriverHarness, run: F)
where
    F: FnOnce(Harness, GuestDriverHarness) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let overrides = guest_overrides(&guest);
    with_host(overrides, |context| run(context, guest)).await;
}

fn answer_guest(context: &Harness) {
    *context.shared.ssh_stdout.lock().unwrap() = Some(Arc::new(|args: &[String]| {
        args.last()
            .filter(|last| last.contains("aiden-guest-driver"))
            .map(|_| "aiden-guest-driver 501 /Users/lume\n".to_owned())
    }));
}

async fn set_up(context: &Harness) {
    context.host.set_up().await.unwrap();
    assert_eq!(context.host.status().await.unwrap().setup, ready_setup("26.6.2", "25G83", false, false));
}

fn ready_setup(version: &str, build: &str, update_available: bool, element_control: bool) -> BotComputerSetupState {
    BotComputerSetupState::Ready {
        base_version: version.to_owned(),
        base_build: build.to_owned(),
        update_available,
        element_control: Some(element_control),
        element_control_note: None,
    }
}

fn failed_setup(message: &str, resumable: bool) -> BotComputerSetupState {
    BotComputerSetupState::Failed { message: message.to_owned(), resumable }
}

#[allow(dead_code)]
async fn assert_ready(context: &Harness) {
    assert_eq!(context.host.status().await.unwrap().setup, ready_setup("26.6.2", "25G83", false, false));
}

fn call_op(calls: &[LoggedCall], op: &str) -> Vec<LoggedCall> {
    calls.iter().filter(|call| call.kind == "cli" && call.op.as_deref() == Some(op)).cloned().collect()
}

fn arg_after<'a>(call: &'a LoggedCall, option: &str) -> Option<&'a str> {
    let index = call.args.iter().position(|arg| arg == option)?;
    call.args.get(index + 1).map(String::as_str)
}

#[allow(dead_code)]
async fn assert_bot_error(
    result: Result<impl std::fmt::Debug, BotComputerError>,
    code: BotComputerErrorCode,
) -> BotComputerError {
    let err = match result {
        Ok(value) => panic!("expected error {code:?}, got {value:?}"),
        Err(err) => err,
    };
    assert_eq!(err.code, code, "error message: {}", err.message);
    err
}

async fn bot_call_after_give_back(
    host: BotComputerHostService,
) -> Result<aiden_bot_computers::types::BotComputerConnection, BotComputerError> {
    let _ = host.control().wait_for_bot("ada", None).await;
    host.ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None).await
}

/* ───────────────────────────── tests ───────────────────────────── */

/// ts: Set up downloads the pinned image, builds and provisions the base, then deletes the image
#[tokio::test]
async fn set_up_downloads_the_pinned_image_builds_and_provisions_the_base_then_deletes_the_image() {
    with_host(Overrides::default(), |context| async move {
        let before = context.host.status().await.unwrap();
        assert_eq!(before.setup, BotComputerSetupState::NotSetUp);
        assert!(!context.host.base_ready().await, "no Bot can use a computer before Set up");
        assert_eq!(context.calls().len(), 0, "status alone never runs Lume");
        assert_eq!(context.shared.fetch_records.lock().unwrap().len(), 0, "nothing downloads before Set up");

        set_up(&context).await;
        assert!(context.host.base_ready().await);
        let status = context.host.status().await.unwrap();
        assert_eq!(status.setup, ready_setup("26.6.2", "25G83", false, false));
        assert_eq!(
            *context.shared.fetch_records.lock().unwrap(),
            vec![FetchRecord {
                url: "https://updates.cdn-apple.com/test/UniversalMac_26.6.2_25G83_Restore.ipsw".to_owned(),
                redirect: "error".to_owned(),
            }]
        );
        let ops = context.ops();
        let create_at = ops.iter().position(|op| op == "create").unwrap();
        let run_at = ops.iter().position(|op| op == "run").unwrap();
        assert!(create_at < run_at);
        assert_eq!(last(&ops).map(String::as_str), Some("stop"), "the base is shut down at the end");
        let create = call_op(&context.calls(), "create").remove(0);
        assert_eq!(arg_after(&create, "--unattended"), Some("tahoe"));
        let lume_ssh: Vec<String> =
            context.calls().into_iter().filter(|call| call.kind == "ssh").filter_map(|call| call.command).collect();
        assert_eq!(lume_ssh.len(), 2);
        assert!(lume_ssh[0].contains("authorized_keys"));
        assert_eq!(context.shared.ssh_calls.lock().unwrap().len(), 5, "the rest runs over Aiden's own ssh");
        let stored = context.shared.secrets.get_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET).unwrap_or_default();
        assert_eq!(stored.len(), 32);
        assert!(stored.chars().all(|c| c.is_ascii_alphanumeric()));
        assert!(
            context
                .shared
                .ssh_calls
                .lock()
                .unwrap()
                .iter()
                .all(|call| !call.args.iter().any(|arg| arg.contains(&stored))),
            "the password never appears in ssh argv"
        );
        assert_eq!(
            std::fs::read_to_string(context.root().join("known_hosts")).unwrap(),
            format!("aiden-bot-computer {HOST_KEY}\n")
        );
        assert!(!context.root().join("restore-images").join("UniversalMac_25G83_Restore.ipsw").exists());
        assert!(!context.vm_running(BOT_COMPUTER_BASE_VM));
        assert_eq!(context.shared.events.ready.load(Ordering::SeqCst), 1);
    })
    .await;
}

/// ts: Set up with too little disk says so before downloading
#[tokio::test]
async fn set_up_with_too_little_disk_says_so_before_downloading() {
    let probe = TestProbe::with_disk(1_000);
    with_host(Overrides { resources: Some(probe), ..Default::default() }, |context| async move {
        let err = context.host.set_up().await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LowDisk);
        assert_eq!(context.shared.fetch_records.lock().unwrap().len(), 0);
        let status = context.host.status().await.unwrap();
        assert!(matches!(status.setup, BotComputerSetupState::Failed { .. }));
        assert_eq!(context.calls().len(), 0);
    })
    .await;
}

/// ts: Set up with too little free memory says so before downloading, and again before it boots the base
#[tokio::test]
async fn set_up_with_too_little_free_memory_says_so_before_downloading_and_again_before_it_boots_the_base() {
    let plenty = 64u64 * 1024 * 1024 * 1024;
    let short = 2u64 * 1024 * 1024 * 1024;
    let memory = Arc::new(AtomicU64::new(short));
    let memory_after_download = Arc::new(AtomicU64::new(plenty));
    let memory_for_probe = Arc::clone(&memory);
    let downloads = Arc::new(AtomicUsize::new(0));
    let downloads_for_fetch = Arc::clone(&downloads);
    struct Fetch {
        memory: Arc<AtomicU64>,
        memory_after: Arc<AtomicU64>,
        downloads: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl RestoreImageFetcher for Fetch {
        async fn download(
            &self,
            _url: &str,
            _have: u64,
            partial_path: &Path,
            _total: u64,
            _cancel: CancelToken,
            _on_received: Arc<dyn Fn(u64) + Send + Sync>,
        ) -> Result<(), BotComputerError> {
            self.downloads.fetch_add(1, Ordering::SeqCst);
            self.memory.store(self.memory_after.load(Ordering::SeqCst), Ordering::SeqCst);
            std::fs::write(partial_path, restore_image()).unwrap();
            Ok(())
        }
    }
    let probe: Arc<dyn BotComputerResourceProbe> = Arc::new(FnProbe {
        disk: Arc::new(|| 10_000_000_000_000),
        mem: Arc::new(move || Ok(memory_for_probe.load(Ordering::SeqCst))),
    });
    with_host(
        Overrides {
            resources: Some(probe),
            fetcher: Some(Arc::new(Fetch {
                memory: Arc::clone(&memory),
                memory_after: Arc::clone(&memory_after_download),
                downloads: Arc::clone(&downloads_for_fetch),
            })),
            ..Default::default()
        },
        |context| async move {
            let err = context.host.set_up().await.unwrap_err();
            assert_eq!(err.code, BotComputerErrorCode::LowMemory);
            assert!(err.message.contains("free memory"), "message: {}", err.message);
            assert_eq!(downloads.load(Ordering::SeqCst), 0, "nothing downloads");
            assert_eq!(context.calls().len(), 0, "no Lume runs");
            assert!(matches!(context.host.status().await.unwrap().setup, BotComputerSetupState::Failed { .. }));

            memory.store(plenty, Ordering::SeqCst);
            memory_after_download.store(short, Ordering::SeqCst);
            let err = context.host.set_up().await.unwrap_err();
            assert_eq!(err.code, BotComputerErrorCode::LowMemory);
            assert_eq!(downloads.load(Ordering::SeqCst), 1);
            assert!(
                !context.calls().iter().any(|call| call.op.as_deref() == Some("create")),
                "no VM is made without the memory to boot it"
            );

            memory.store(plenty, Ordering::SeqCst);
            memory_after_download.store(plenty, Ordering::SeqCst);
            context.host.set_up().await.unwrap();
            assert!(matches!(context.host.status().await.unwrap().setup, BotComputerSetupState::Ready { .. }));
            assert_eq!(downloads.load(Ordering::SeqCst), 1, "the verified download is reused");
        },
    )
    .await;
}

/// ts: cancelling Set up keeps the partial download, and the next Set up resumes it with Range
#[tokio::test]
async fn cancelling_set_up_keeps_the_partial_download_and_the_next_set_up_resumes_it_with_range() {
    let image = restore_image();
    let half = image.len() / 2;
    let ranges: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    struct Fetch {
        ranges: Arc<Mutex<Vec<Option<String>>>>,
        image: Vec<u8>,
        half: usize,
    }
    #[async_trait]
    impl RestoreImageFetcher for Fetch {
        async fn download(
            &self,
            _url: &str,
            have: u64,
            partial_path: &Path,
            _total: u64,
            cancel: CancelToken,
            _on_received: Arc<dyn Fn(u64) + Send + Sync>,
        ) -> Result<(), BotComputerError> {
            use std::io::Write as _;
            if have > 0 {
                let range = format!("bytes={have}-");
                self.ranges.lock().unwrap().push(Some(range));
                let mut file = std::fs::OpenOptions::new().create(true).append(true).open(partial_path).unwrap();
                file.write_all(&self.image[have as usize..]).unwrap();
                return Ok(());
            }
            self.ranges.lock().unwrap().push(None);
            std::fs::write(partial_path, &self.image[..self.half]).unwrap();
            cancel.cancelled().await;
            Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "Setting up Bot computers was cancelled."))
        }
    }
    let fetch = Fetch { ranges: Arc::clone(&ranges), image, half };
    with_host(Overrides { fetcher: Some(Arc::new(fetch)), ..Default::default() }, |context| async move {
        let partial = context.root().join("restore-images").join("UniversalMac_25G83_Restore.ipsw.part");
        let host_for_first = context.host.clone();
        let first = tokio::spawn(async move { host_for_first.set_up().await });
        wait_until("half the image", || std::fs::metadata(&partial).is_ok_and(|meta| meta.len() as usize == half))
            .await;
        assert_eq!(std::fs::metadata(&partial).unwrap().len() as usize, half, "half the image arrived before Cancel");
        context.host.cancel_set_up();
        first.await.unwrap().unwrap();
        assert_eq!(
            context.host.status().await.unwrap().setup,
            failed_setup("Set up was cancelled. Choose Set up to continue where it stopped.", true)
        );
        assert_eq!(context.calls().len(), 0, "no VM work starts after Cancel");
        set_up(&context).await;
        assert_eq!(*ranges.lock().unwrap(), vec![None, Some(format!("bytes={half}-"))]);
    })
    .await;
}

/// ts: the free space Settings states before Set up is the space Set up checks for
#[tokio::test]
async fn the_free_space_settings_states_before_set_up_is_the_space_set_up_checks_for() {
    let free = Arc::new(AtomicU64::new(0));
    let free_for_probe = Arc::clone(&free);
    let probe: Arc<dyn BotComputerResourceProbe> = Arc::new(FnProbe {
        disk: Arc::new(move || free_for_probe.load(Ordering::SeqCst)),
        mem: Arc::new(|| Ok(64 * 1024 * 1024 * 1024)),
    });
    let image_len = restore_image().len() as u64;
    with_host(Overrides { resources: Some(probe), ..Default::default() }, |context| async move {
        let requirements = context.host.status().await.unwrap().requirements;
        assert_eq!(requirements.download_bytes, image_len);
        free.store(requirements.setup_free_bytes - 1, Ordering::SeqCst);
        let err = context.host.set_up().await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LowDisk);
        assert_eq!(context.shared.fetch_records.lock().unwrap().len(), 0);
        free.store(requirements.setup_free_bytes, Ordering::SeqCst);
        set_up(&context).await;
    })
    .await;
}

/// ts: give, run, stop and delete a Bot's computer; delete is idempotent
#[tokio::test]
async fn give_run_stop_and_delete_a_bots_computer_delete_is_idempotent() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let given = context.host.give("ada").await.unwrap();
        assert_eq!(given.vm_name, bot_computer_vm_name("ada").unwrap());
        assert_eq!(given.state, BotComputerRunState::Stopped);
        assert!(context.dir().join("bots").join("ada").join("Computer").exists());
        assert_eq!(
            context.host.give("ada").await.unwrap().vm_name,
            given.vm_name,
            "giving twice keeps the same computer"
        );

        let progress: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let progress_cb = Arc::new({
            let progress = Arc::clone(&progress);
            move |text: &str| progress.lock().unwrap().push(text.to_owned())
        });
        let connection = context
            .host
            .ensure_running_with_progress(
                "ada",
                aiden_bot_computers::types::BotComputerStartReason::Tool,
                None,
                Some(progress_cb),
            )
            .await
            .unwrap();
        assert_eq!(*progress.lock().unwrap(), vec!["Starting Ada's computer…".to_owned()]);
        assert_eq!(connection.vnc.host, "127.0.0.1");
        assert_eq!(connection.vnc.password.len(), 32);
        assert!(connection.vnc.password.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_eq!(connection.ssh.user, "lume");
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Running);
        assert!(context.vm_running(&given.vm_name));
        let run = context
            .calls()
            .into_iter()
            .find(|call| call.op.as_deref() == Some("run") && call.args.iter().any(|arg| arg == &given.vm_name))
            .unwrap();
        assert_eq!(
            arg_after(&run, "--shared-dir").map(str::to_owned),
            Some(format!("{}:rw", context.dir().join("bots").join("ada").join("Computer").display()))
        );
        let second = context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        assert_eq!(second.vnc.port, connection.vnc.port, "a running computer is reused");

        let result = context.host.run_guest_command("ada", "sw_vers", 5_000, 1024, None).await.unwrap();
        assert_eq!(result.stdout, "guest says hi\n");
        let last_ssh = context.shared.ssh_calls.lock().unwrap().last().cloned().unwrap();
        assert!(last_ssh.args.last().unwrap().contains("sw_vers"));

        context.host.activity().set("ada", Some("Ada is using the computer: Open Safari"));
        assert_eq!(
            context.host.computer("ada").await.unwrap().activity.as_deref(),
            Some("Ada is using the computer: Open Safari")
        );
        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Person).await.unwrap();
        let stopped = context.host.computer("ada").await.unwrap();
        assert_eq!(stopped.state, BotComputerRunState::Stopped);
        assert_eq!(stopped.activity, None, "what the Bot was doing ends with the run");
        assert!(!context.vm_running(&given.vm_name));

        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Viewer, None)
            .await
            .unwrap();
        context.host.delete_for_bot("ada").await.unwrap();
        assert!(context.host.computer("ada").await.is_none());
        assert!(!context.vm_running(&given.vm_name));
        context.host.delete_for_bot("ada").await.unwrap();
        context.host.delete_for_bot("never-had-one").await.unwrap();
        let err = context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::NoComputer);
    })
    .await;
}

/// ts: a Bot whose Computer folder path holds a colon is refused a computer before anything is made
#[tokio::test]
async fn a_bot_whose_computer_folder_path_holds_a_colon_is_refused_a_computer_before_anything_is_made() {
    let colon_dir = tempfile::tempdir().unwrap();
    let colon_path = colon_dir.path().to_path_buf();
    struct ColonDir(PathBuf);
    #[async_trait]
    impl BotComputerDirProvider for ColonDir {
        async fn bot_computer_dir(&self, bot_id: &str) -> Result<PathBuf, String> {
            Ok(self.0.join(format!("bot:{bot_id}")).join("Computer"))
        }
    }
    with_host(
        Overrides { bot_computer_dir: Some(Arc::new(ColonDir(colon_path))), ..Default::default() },
        |context| async move {
            set_up(&context).await;
            let err = context.host.give("ada").await.unwrap_err();
            assert_eq!(err.code, BotComputerErrorCode::Invalid);
            assert!(err.message.contains("colon"), "message: {}", err.message);
            assert!(!context.calls().iter().any(|call| call.op.as_deref() == Some("clone")));
            assert!(context.host.computer("ada").await.is_none());
        },
    )
    .await;
}

/// ts: at the cap the least recently used idle computer stops; with none idle, the start waits
#[tokio::test]
async fn at_the_cap_the_least_recently_used_idle_computer_stops_with_none_idle_the_start_waits() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        for bot_id in ["ada", "ben", "cyd"] {
            context.host.give(bot_id).await.unwrap();
        }
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        context.advance(30_000);
        context
            .host
            .ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        context.advance(5 * 60_000);
        context.host.touch("ben");
        context.advance(2 * 60_000);

        context
            .host
            .ensure_running("cyd", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Stopped);
        assert_eq!(context.host.computer("ben").await.unwrap().state, BotComputerRunState::Running);

        context.host.touch("ben");
        context.host.touch("cyd");
        let progress: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let progress_cb = Arc::new({
            let progress = Arc::clone(&progress);
            move |text: &str| progress.lock().unwrap().push(text.to_owned())
        });
        let host_for_waiting = context.host.clone();
        let waiting = tokio::spawn(async move {
            host_for_waiting
                .ensure_running_with_progress(
                    "ada",
                    aiden_bot_computers::types::BotComputerStartReason::Routine,
                    None,
                    Some(progress_cb),
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::WaitingForSlot);
        assert_eq!(*progress.lock().unwrap(), vec!["Waiting for another Bot's computer".to_owned()]);
        context.host.stop("cyd", aiden_bot_computers::types::BotComputerStopReason::Person).await.unwrap();
        let _ = waiting.await.unwrap().unwrap();
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Running);
        assert_eq!(
            *progress.lock().unwrap(),
            vec!["Waiting for another Bot's computer".to_owned(), "Starting Ada's computer…".to_owned()]
        );

        context
            .host
            .update_settings(BotComputersSettingsPatch { max_running: Some(1), idle_stop_minutes: None })
            .await
            .unwrap();
        let err = context
            .host
            .update_settings(BotComputersSettingsPatch { max_running: Some(3), idle_stop_minutes: None })
            .await
            .unwrap_err();
        assert!(err.message.contains("two"), "message: {}", err.message);
    })
    .await;
}

/// ts: idle stop fires after the idle time, but not while the person has control
#[tokio::test]
async fn idle_stop_fires_after_the_idle_time_but_not_while_the_person_has_control() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        let timer = context.last_active_idle().expect("idle timer armed");
        assert_eq!(timer.ms, 10 * 60_000);

        context.host.control().take_over("ada", BotComputerTakeOverSource::Viewer);
        timer.callback();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Running);
        assert_eq!(context.host.computer("ada").await.unwrap().controller, BotComputerController::Person);

        context.host.control().give_back("ada");
        let rearmed = context.last_active_idle().expect("idle timer rearmed");
        assert!(!Arc::ptr_eq(&rearmed, &timer));
        rearmed.callback();
        for _ in 0..100 {
            if context.host.computer("ada").await.unwrap().state == BotComputerRunState::Stopped {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Stopped);
    })
    .await;
}

/// ts: a computer that stops while the person holds it goes back to the Bot, unless a sign-in card holds it
#[tokio::test]
async fn a_computer_that_stops_while_the_person_holds_it_goes_back_to_the_bot_unless_a_sign_in_card_holds_it() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Viewer, None)
            .await
            .unwrap();
        context.host.control().take_over("ada", BotComputerTakeOverSource::Viewer);
        let resumed = Arc::new(AtomicBool::new(false));
        let resumed_flag = Arc::clone(&resumed);
        let control = context.host.control();
        let waiter = tokio::spawn(async move {
            let _ = control.wait_for_bot("ada", None).await;
            resumed_flag.store(true, Ordering::SeqCst);
        });

        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Pause).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            context.host.computer("ada").await.unwrap().controller,
            BotComputerController::Bot,
            "nobody can use a computer that is off"
        );
        waiter.await.unwrap();
        assert!(
            resumed.load(Ordering::SeqCst),
            "the waiting call goes on instead of waiting for a Give back the tab can't offer"
        );

        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Viewer, None)
            .await
            .unwrap();
        context.advance(2 * 60_000);
        context.last_active_idle().unwrap().callback();
        for _ in 0..100 {
            if context.host.computer("ada").await.unwrap().state == BotComputerRunState::Stopped {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Stopped, "the idle stop");

        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Viewer, None)
            .await
            .unwrap();
        context.host.control().take_over("ada", BotComputerTakeOverSource::SignIn);
        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Person).await.unwrap();
        assert_eq!(context.host.computer("ada").await.unwrap().controller, BotComputerController::Person);
        assert_eq!(context.host.control().taken_over_by("ada"), Some(BotComputerTakeOverSource::SignIn));
    })
    .await;
}

/// ts: a stop Lume fails to carry out leaves the computer running, as Lume reports it
#[tokio::test]
async fn a_stop_lume_fails_to_carry_out_leaves_the_computer_running_as_lume_reports_it() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        let connection = context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        context.config().stop_fails.insert(vm_name.clone());
        context.write_config();
        let err =
            context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Person).await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LumeFailed);
        assert!(context.vm_running(&vm_name));
        assert_eq!(
            context.host.computer("ada").await.unwrap().state,
            BotComputerRunState::Running,
            "still running, still taking its place"
        );
        assert_eq!(context.host.running_connection("ada").unwrap().vnc.port, connection.vnc.port);
        let again = context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        assert_eq!(again.vnc.password, connection.vnc.password, "no second start");

        context.config().stop_fails.remove(&vm_name);
        context.write_config();
        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Person).await.unwrap();
        assert!(!context.vm_running(&vm_name));
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Stopped);
        assert!(context.host.running_connection("ada").is_none());
    })
    .await;
}

/// ts: a start cancelled or failing after Lume launched the VM turns it off; one Lume can't turn off keeps its place, and one Lume never ran for holds none
#[tokio::test]
async fn a_start_cancelled_or_failing_after_lume_launched_the_vm_turns_it_off() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        let launches = || {
            context
                .calls()
                .into_iter()
                .filter(|call| call.kind == "vnc" && call.name.as_deref() == Some(vm_name.as_str()))
                .count()
        };

        context.config().run_return_delay_ms = 1_000;
        context.write_config();
        let caller = CancelToken::new();
        let caller_for_task = caller.clone();
        let host_start = context.host.clone();
        let cancelled = tokio::spawn(async move {
            host_start
                .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, Some(caller_for_task))
                .await
        });
        wait_until("the detached VM", || launches() == 1).await;
        caller.cancel();
        let err = cancelled.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Cancelled);
        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Pause).await.unwrap();
        assert!(!context.vm_running(&vm_name), "the VM the cancelled start launched is off once Pause returns");
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Stopped);

        // `run` exits non-zero after it launched the VM.
        context.config().run_return_delay_ms = 0;
        context.config().run_fails_late.insert(vm_name.clone());
        context.write_config();
        let err = context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::StartFailed);
        assert_eq!(launches(), 2);
        assert!(!context.vm_running(&vm_name));
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Stopped);

        // When even the forced stop fails, the computer reads running, with no connection to use, and keeps its place.
        context.config().stop_fails.insert(vm_name.clone());
        context.write_config();
        let err = context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::StartFailed);
        assert!(context.vm_running(&vm_name));
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Running);
        assert!(context.host.running_connection("ada").is_none());
        let err = context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Pause).await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LumeFailed);
        assert!(err.message.contains("couldn't stop Ada's computer"), "message: {}", err.message);
        assert_eq!(
            context.host.computer("ada").await.unwrap().state,
            BotComputerRunState::Running,
            "a Pause that couldn't turn it off doesn't call it stopped"
        );
        let err = context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LumeFailed);
        assert!(err.message.contains("couldn't stop Ada's computer"), "Ada's next start turns it off first");
        context
            .host
            .update_settings(BotComputersSettingsPatch { max_running: Some(1), idle_stop_minutes: None })
            .await
            .unwrap();
        context.host.give("ben").await.unwrap();
        let err = context
            .host
            .ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LumeFailed);
        assert!(
            err.message.contains("couldn't stop Ada's computer"),
            "Ben's start needs the place Ada's VM still holds: {}",
            err.message
        );
        assert!(!context.vm_running(&bot_computer_vm_name("ben").unwrap()));

        // Once Lume can stop it, Ada's next start turns it off first and starts afresh.
        context.config().stop_fails.remove(&vm_name);
        context.config().run_fails_late.remove(&vm_name);
        context.write_config();
        let connection = context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        assert_eq!(launches(), 4);
        assert!(context.vm_running(&vm_name));
        assert_eq!(context.host.running_connection("ada").unwrap().vnc.password, connection.vnc.password);

        // A Lume that can't be started at all launched nothing: Ben's start fails and holds no place.
        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Pause).await.unwrap();
        context.shared.missing_lume.store(true, Ordering::SeqCst);
        let err = context
            .host
            .ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LumeFailed);
        assert_eq!(
            context.host.computer("ben").await.unwrap().state,
            BotComputerRunState::Stopped,
            "Ben's computer gives up the place it never used"
        );
        context.shared.missing_lume.store(false, Ordering::SeqCst);
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        assert!(context.vm_running(&vm_name), "the one place is free for Ada");
    })
    .await;
}

/// ts: a start cancelled while the VM Lume launched is still coming up turns it off once it is up, before Pause returns
#[tokio::test]
async fn a_start_cancelled_while_the_vm_lume_launched_is_still_coming_up_turns_it_off_once_it_is_up_before_pause_returns()
 {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        let logged = |kind: &str| -> Vec<LoggedCall> {
            context
                .calls()
                .into_iter()
                .filter(|call| call.kind == kind && call.name.as_deref() == Some(vm_name.as_str()))
                .collect()
        };
        context.config().boot_delay_ms = 1_000;

        // Cancelled once the VM's process exists, while `run` is still returning.
        context.config().run_return_delay_ms = 300;
        context.write_config();
        let caller = CancelToken::new();
        let token = caller.clone();
        let host = context.host.clone();
        let cancelled = tokio::spawn(async move {
            host.ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, Some(token)).await
        });
        wait_until("the VM's process", || logged("spawned").len() == 1).await;
        caller.cancel();
        let err = cancelled.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Cancelled);
        assert_eq!(
            context.host.computer("ada").await.unwrap().state,
            BotComputerRunState::Starting,
            "it keeps its place while its VM may come up"
        );
        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Pause).await.unwrap();
        wait_until("the VM to come up", || logged("vnc").len() == 1).await;
        assert!(!context.vm_running(&vm_name), "the VM that came up after the cancel is off once Pause returns");
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Stopped);

        // Cancelled after `run` returned, while Aiden asks Lume whether the VM is up yet.
        context.config().run_return_delay_ms = 0;
        context.write_config();
        let caller = CancelToken::new();
        let token = caller.clone();
        let host = context.host.clone();
        let cancelled = tokio::spawn(async move {
            host.ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, Some(token)).await
        });
        wait_until("the VM's process", || logged("spawned").len() == 2).await;
        let spawned_at = last(&logged("spawned")).unwrap().at;
        wait_until("the first check", || {
            context.calls().iter().any(|call| call.op.as_deref() == Some("get") && call.at >= spawned_at)
        })
        .await;
        caller.cancel();
        let err = cancelled.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Cancelled);
        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Pause).await.unwrap();
        wait_until("the VM to come up", || logged("vnc").len() == 2).await;
        assert!(!context.vm_running(&vm_name));
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Stopped);

        // Cancelled while `run` is still returning, and Lume's forced stop of the VM that is still
        // coming up fails without saying why, while Lume says it isn't running.
        context.config().stop_fails_booting.insert(vm_name.clone());
        context.config().run_return_delay_ms = 300;
        context.write_config();
        let caller = CancelToken::new();
        let token = caller.clone();
        let host = context.host.clone();
        let cancelled = tokio::spawn(async move {
            host.ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, Some(token)).await
        });
        wait_until("the VM's process", || logged("spawned").len() == 3).await;
        caller.cancel();
        let err = cancelled.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Cancelled);
        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Pause).await.unwrap();
        wait_until("the VM to come up", || logged("vnc").len() == 3).await;
        assert!(!context.vm_running(&vm_name), "a stop that failed while the VM was coming up doesn't end the watch");
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Stopped);
        context.config().stop_fails_booting.remove(&vm_name);
        context.config().run_return_delay_ms = 0;
        context.write_config();

        // Started again, it comes up as usual.
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        assert!(context.vm_running(&vm_name));
    })
    .await;
}

/// ts: a Bot call that waited for Give back starts nothing while Reset, Delete or Remove everything replaces the computer
#[tokio::test]
async fn a_bot_call_that_waited_for_give_back_starts_nothing_while_reset_delete_or_remove_everything_replaces_the_computer()
 {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        let cli_len = || context.cli_calls().len();

        // Reset stops the computer, which gives it back to the Bot, then copies the base afresh.
        context.host.control().take_over("ada", BotComputerTakeOverSource::Viewer);
        let host_wait = context.host.clone();
        let after_reset = tokio::spawn(async move { bot_call_after_give_back(host_wait).await });
        let reset = context.host.reset("ada").await.unwrap();
        assert!(!reset.outdated);
        let connection = after_reset.await.unwrap().unwrap();
        let ops: Vec<String> = context.cli_calls().into_iter().filter_map(|call| call.op).collect();
        let last_clone = ops.iter().rposition(|op| op == "clone").unwrap();
        let last_run = ops.iter().rposition(|op| op == "run").unwrap();
        assert!(last_clone < last_run, "the Bot's call starts the fresh copy, after it was made");
        assert!(context.vm_running(&vm_name));
        assert_eq!(context.host.running_connection("ada").unwrap().vnc.password, connection.vnc.password);

        // Deleting the Bot's computer, then Remove everything: the waiting call finds no computer,
        // and nothing starts while the VM or its files go.
        for what in ["delete", "remove everything"] {
            if context.host.computer("ada").await.is_none() {
                context.host.give("ada").await.unwrap();
                context
                    .host
                    .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
                    .await
                    .unwrap();
            }
            context.host.control().take_over("ada", BotComputerTakeOverSource::Viewer);
            let host_wait = context.host.clone();
            let waiting = tokio::spawn(async move { bot_call_after_give_back(host_wait).await });
            let before = cli_len();
            if what == "delete" {
                context.host.delete_for_bot("ada").await.unwrap();
            } else {
                context.host.remove_everything().await.unwrap();
            }
            let outcome = waiting.await.unwrap();
            assert_eq!(outcome.unwrap_err().code, BotComputerErrorCode::NoComputer, "{what}");
            let runs_after =
                context.cli_calls().into_iter().skip(before).filter(|call| call.op.as_deref() == Some("run")).count();
            assert_eq!(runs_after, 0, "no computer starts during {what}");
            assert!(!context.vm_running(&vm_name), "{what}");
        }
    })
    .await;
}

/// ts: Give, Reset, Delete and Remove everything of a computer take turns in the order they were asked for
#[tokio::test]
async fn give_reset_delete_and_remove_everything_of_a_computer_take_turns_in_the_order_they_were_asked_for() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = bot_computer_vm_name("ada").unwrap();
        let clones = || context.cli_calls().into_iter().filter(|call| call.op.as_deref() == Some("clone")).count();
        context.host.give("ada").await.unwrap();

        // Delete while Reset copies the base: Reset finishes, then Delete removes the fresh copy.
        context.config().clone_delay_ms = 300;
        context.write_config();
        let mut copies = clones();
        let host = context.host.clone();
        let resetting = tokio::spawn(async move { host.reset("ada").await });
        wait_until("Reset's copy", || clones() > copies).await;
        context.host.delete_for_bot("ada").await.unwrap();
        assert_eq!(resetting.await.unwrap().unwrap().vm_name, vm_name);
        assert!(context.host.computer("ada").await.is_none(), "the deleted computer stays deleted");
        assert_eq!(context.vm_names(), vec![BOT_COMPUTER_BASE_VM.to_owned()]);

        // Delete while Give copies the base: the computer Give made is the one deleted.
        copies = clones();
        let host = context.host.clone();
        let giving = tokio::spawn(async move { host.give("ada").await });
        wait_until("Give's copy", || clones() > copies).await;
        context.host.delete_for_bot("ada").await.unwrap();
        assert_eq!(giving.await.unwrap().unwrap().vm_name, vm_name);
        assert!(context.host.computer("ada").await.is_none());
        assert_eq!(context.vm_names(), vec![BOT_COMPUTER_BASE_VM.to_owned()]);

        // Remove everything while Reset copies: Reset finishes first, and a Give asked for afterwards finds nothing set up.
        context.config().clone_delay_ms = 0;
        context.write_config();
        context.host.give("ada").await.unwrap();
        context.config().clone_delay_ms = 300;
        context.write_config();
        copies = clones();
        let host = context.host.clone();
        let late_reset = tokio::spawn(async move { host.reset("ada").await });
        wait_until("Reset's copy", || clones() > copies).await;
        let host_remove = context.host.clone();
        let removing = tokio::spawn(async move { host_remove.remove_everything().await });
        let host_give = context.host.clone();
        let given_after = tokio::spawn(async move { host_give.give("ben").await });
        removing.await.unwrap().unwrap();
        assert_eq!(late_reset.await.unwrap().unwrap().vm_name, vm_name);
        let err = given_after.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::NotSetUp);
        assert!(context.host.status().await.unwrap().computers.is_empty());
        assert!(!context.root().join("vms").exists(), "no VM is left or made again");
    })
    .await;
}

/// ts: pausing a Bot stops its computer, including one still waiting for a slot
#[tokio::test]
async fn pausing_a_bot_stops_its_computer_including_one_still_waiting_for_a_slot() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context
            .host
            .update_settings(BotComputersSettingsPatch { max_running: Some(1), idle_stop_minutes: None })
            .await
            .unwrap();
        context.host.give("ada").await.unwrap();
        context.host.give("ben").await.unwrap();
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        let host = context.host.clone();
        let waiting = tokio::spawn(async move {
            host.ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Tool, None).await
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        context.host.stop("ben", aiden_bot_computers::types::BotComputerStopReason::Pause).await.unwrap();
        let err = waiting.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Cancelled);
        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Pause).await.unwrap();
        assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        assert_eq!(context.host.computer("ben").await.unwrap().state, BotComputerRunState::Stopped);
    })
    .await;
}

/// ts: quitting stops every running computer inside its budget, and nothing starts afterwards
#[tokio::test]
async fn quitting_stops_every_running_computer_inside_its_budget_and_nothing_starts_afterwards() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context
            .host
            .update_settings(BotComputersSettingsPatch { max_running: Some(1), idle_stop_minutes: None })
            .await
            .unwrap();
        context.host.give("ada").await.unwrap();
        context.host.give("ben").await.unwrap();
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        let host = context.host.clone();
        let waiting = tokio::spawn(async move {
            host.ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Routine, None)
                .await
                .map(|_| ())
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(context.host.computer("ben").await.unwrap().state, BotComputerRunState::WaitingForSlot);

        context.config().stop_delay_ms = 1_500;
        context.write_config();
        let started = Instant::now();
        context.host.shutdown(300).await;
        assert!(
            started.elapsed() < Duration::from_millis(1_200),
            "shutdown returned at its deadline ({} ms)",
            started.elapsed().as_millis()
        );
        assert!(waiting.await.unwrap().is_err(), "the waiting start gives up");
        let err = context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Busy);

        wait_until("the forced stop to land", || !context.vm_running(&bot_computer_vm_name("ada").unwrap())).await;
        let stop = context
            .cli_calls()
            .into_iter()
            .find(|call| {
                call.op.as_deref() == Some("stop")
                    && call.args.iter().any(|arg| arg == &bot_computer_vm_name("ada").unwrap())
            })
            .unwrap();
        assert!(
            stop.args.iter().any(|arg| arg == "--force"),
            "quit powers the computer off rather than waiting on the guest"
        );
        assert!(!context.vm_running(&bot_computer_vm_name("ben").unwrap()), "the waiting computer never started");
        context.config().stop_delay_ms = 0;
        context.write_config();
    })
    .await;
}

/// ts: quitting while Lume's run is still starting up leaves no computer running after Aiden has gone
#[tokio::test]
async fn quitting_while_lumes_run_is_still_starting_up_leaves_no_computer_running_after_aiden_has_gone() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        let vm_name = bot_computer_vm_name("ada").unwrap();
        context.host.shutdown(5_000).await;
        context.config().run_launch_delay_ms = 1_500;
        context.config().run_ignores_term = true;
        context.write_config();
        let runs = || context.cli_calls().into_iter().filter(|call| call.op.as_deref() == Some("run")).count();
        let before = runs();
        let aiden = context.relaunch_with(|spec| spec.launch_settle_ms = 100);
        let host_start = aiden.clone();
        let start_task = tokio::spawn(async move {
            host_start.ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None).await
        });
        wait_until("Lume's run to begin", || runs() > before).await;
        let run = last(&context.cli_calls().into_iter().filter(|c| c.op.as_deref() == Some("run")).collect::<Vec<_>>())
            .cloned()
            .unwrap();
        assert!(run.pid.is_some(), "Lume's run had begun when Aiden quit");
        let run_at = run.at;
        aiden.shutdown(300).await;
        let outcome = start_task.await.unwrap();
        assert!(outcome.is_err(), "the start gives up when Aiden quits");

        // Aiden has gone. Wait until Lume's run would have launched the computer and it would be up.
        let wait_ms = (run_at + 1_500 + 1_000).saturating_sub(wall_ms());
        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        assert!(!context.vm_running(&vm_name), "no computer comes up after Aiden has quit");
        let launched: Vec<LoggedCall> = context
            .calls()
            .into_iter()
            .filter(|call| {
                call.kind == "spawned" && call.name.as_deref() == Some(vm_name.as_str()) && call.at >= run_at
            })
            .collect();
        assert!(launched.is_empty(), "nothing the quitting launch started is still running");
        context.config().run_launch_delay_ms = 0;
        context.config().run_ignores_term = false;
        context.write_config();
    })
    .await;
}

/// ts: quitting while Lume's run is launching a computer that is still coming up turns it off before Aiden has gone
#[tokio::test]
async fn quitting_while_lumes_run_is_launching_a_computer_that_is_still_coming_up_turns_it_off_before_aiden_has_gone() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        let logged = |kind: &str| -> Vec<LoggedCall> {
            context
                .calls()
                .into_iter()
                .filter(|call| call.kind == kind && call.name.as_deref() == Some(vm_name.as_str()))
                .collect()
        };
        let boot_delay_ms = 400;
        let budget_ms = 4_000;
        context.config().boot_delay_ms = boot_delay_ms;
        context.config().run_return_delay_ms = 6_000;
        context.write_config();
        let host_start = context.host.clone();
        let starting = tokio::spawn(async move {
            host_start
                .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
                .await
                .map(|_| ())
        });
        wait_until("the VM's process", || logged("spawned").len() == 1).await;
        let spawned = logged("spawned").remove(0);
        let run = context.cli_calls().into_iter().rev().find(|call| call.op.as_deref() == Some("run")).unwrap();
        assert!(run.pid.is_some());

        let quit_at = Instant::now();
        context.host.shutdown(budget_ms).await;
        assert!(
            quit_at.elapsed() < Duration::from_millis(budget_ms - 500),
            "quit returned once the computer was off ({} ms)",
            quit_at.elapsed().as_millis()
        );
        assert!(starting.await.unwrap().is_err(), "the start gives up");
        assert!(!context.vm_running(&vm_name), "the computer is off when quit returns");

        let wait_ms = (spawned.at + boot_delay_ms + 1_000).saturating_sub(wall_ms());
        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        assert!(!context.vm_running(&vm_name));
        assert!(!context.vm_running(&vm_name), "the VM's process has ended");
        context.config().boot_delay_ms = 0;
        context.config().run_return_delay_ms = 0;
        context.write_config();
    })
    .await;
}

/// ts: reconcile stops VMs an earlier launch left running and reports stale ones for Reset
#[tokio::test]
async fn reconcile_stops_vms_an_earlier_launch_left_running_and_reports_stale_ones_for_reset() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.give("ben").await.unwrap();
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();

        // A relaunch: a new host over the same storage finds Ada's VM running.
        let relaunched = context.relaunch_default();
        context.config().stale.insert(bot_computer_vm_name("ben").unwrap());
        context.write_config();
        relaunched.reconcile().await.unwrap();
        assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        assert_eq!(relaunched.computer("ben").await.unwrap().state, BotComputerRunState::Stale);
        let err = relaunched
            .ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Stale);

        context.config().stale.remove(&bot_computer_vm_name("ben").unwrap());
        context.write_config();
        assert_eq!(relaunched.reset("ben").await.unwrap().state, BotComputerRunState::Stopped);
        relaunched.shutdown(5_000).await;
    })
    .await;
}

/// ts: a base left half-installed by a crash is deleted at the next launch, and Settings says Set up was interrupted
#[tokio::test]
async fn a_base_left_half_installed_by_a_crash_is_deleted_at_the_next_launch_and_settings_says_set_up_was_interrupted()
{
    with_host(Overrides::default(), |context| async move {
        // An earlier launch quit while Lume was installing macOS into the base.
        context.fake_insert_vm(BOT_COMPUTER_BASE_VM, "stopped", "192.168.64.10", HOST_KEY);
        std::fs::create_dir_all(context.root().join("vms").join(BOT_COMPUTER_BASE_VM)).unwrap();
        context.config().stale.insert(BOT_COMPUTER_BASE_VM.to_owned());
        context.write_config();
        context.host.reconcile().await.unwrap();
        assert_eq!(context.vm_names(), Vec::<String>::new());
        assert_eq!(
            context.host.status().await.unwrap().setup,
            failed_setup("Set up was interrupted. Choose Set up to try again.", true)
        );
        context.config().stale.remove(BOT_COMPUTER_BASE_VM);
        context.write_config();
        set_up(&context).await;
    })
    .await;
}

/// ts: Lume's VM-limit failure becomes a clear message, and the slot is released
#[tokio::test]
async fn lumes_vm_limit_failure_becomes_a_clear_message_and_the_slot_is_released() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.give("ben").await.unwrap();
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        // Another app holds the second macOS VM slot.
        context.config().limit = 1;
        context.write_config();
        let err = context
            .host
            .ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::VmLimit);
        assert!(err.message.contains("two virtual machines"), "message: {}", err.message);
        assert_eq!(context.host.computer("ben").await.unwrap().state, BotComputerRunState::Stopped);
    })
    .await;
}

/// ts: a start Lume refused, or whose launch Lume's log says failed, is turned off once without waiting for a VM that can't come up
#[tokio::test]
async fn a_start_lume_refused_or_whose_launch_lume_log_says_failed_is_turned_off_once() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        let stops_since = |from: usize| -> usize {
            context.calls().into_iter().skip(from).filter(|call| call.op.as_deref() == Some("stop")).count()
        };

        // Lume refuses to run a computer it says is still being made, so it launched nothing.
        context.config().stale.insert(vm_name.clone());
        context.write_config();
        let from = context.calls().len();
        let err = context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Stale);
        assert_eq!(stops_since(from), 1, "one forced stop, in case anything was left on, and no watching");
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Stopped);
        context.config().stale.remove(&vm_name);

        // Another app holds the second place, so Lume's background launch fails and its log says so
        // while `run` is still returning. The start's only caller has cancelled by then, and Pause follows.
        context.host.give("ben").await.unwrap();
        context
            .host
            .ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        context.config().limit = 1;
        context.config().run_return_delay_ms = 500;
        context.write_config();
        let from = context.calls().len();
        let caller = CancelToken::new();
        let token = caller.clone();
        let host = context.host.clone();
        let cancelled = tokio::spawn(async move {
            host.ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, Some(token)).await
        });
        wait_until("Lume's run", || {
            context.calls().into_iter().skip(from).any(|call| call.op.as_deref() == Some("run"))
        })
        .await;
        caller.cancel();
        let err = cancelled.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Cancelled);
        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Pause).await.unwrap();
        assert_eq!(stops_since(from), 1, "the log's error ends the watch at once");
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Stopped);
        assert_eq!(context.host.computer("ben").await.unwrap().state, BotComputerRunState::Running);
    })
    .await;
}

/// ts: Update base builds the newer pinned base beside the old one; Bot computers keep theirs until Reset
#[tokio::test]
async fn update_base_builds_the_newer_pinned_base_beside_the_old_one() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.shutdown(5_000).await;

        // The next Aiden release pins a newer macOS.
        let newer = newer_image();
        let pin = newer_pin(&newer);
        context.serve(&pin.url, &newer);
        let host = context.relaunch_with(|spec| spec.image = pin.clone());
        assert_eq!(host.status().await.unwrap().setup, ready_setup("26.6.2", "25G83", true, false));
        assert!(!host.computer("ada").await.unwrap().outdated);

        host.update_base().await.unwrap();
        assert_eq!(host.status().await.unwrap().setup, ready_setup("26.7", "25H5", false, false));
        assert_eq!(context.shared.fetch_records.lock().unwrap().last().unwrap().url, pin.url);
        let installs = call_op(&context.calls(), "create");
        assert_eq!(installs.len(), 2);
        assert!(
            arg_after(&installs[1], "--ipsw").unwrap_or("").contains("25H5"),
            "the new base installs the newer image"
        );
        let mut expected = vec![BOT_COMPUTER_BASE_VM.to_owned(), bot_computer_vm_name("ada").unwrap()];
        expected.sort();
        assert_eq!(context.vm_names(), expected, "the new base is swapped in, nothing left beside it");
        assert!(!context.root().join("restore-images").join("UniversalMac_25H5_Restore.ipsw").exists());
        assert_eq!(context.shared.events.ready.load(Ordering::SeqCst), 2);

        let ada = host.computer("ada").await.unwrap();
        assert!(ada.outdated);
        assert_eq!(ada.base_build, "25G83");
        // Ada's computer still starts on its old base; Reset moves it to the new one.
        host.ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None).await.unwrap();
        let reset = host.reset("ada").await.unwrap();
        assert!(!reset.outdated);
        assert_eq!(reset.base_build, "25H5");

        let fetched = context.shared.fetch_records.lock().unwrap().len();
        host.update_base().await.unwrap();
        assert_eq!(context.shared.fetch_records.lock().unwrap().len(), fetched, "an up-to-date base downloads nothing");
    })
    .await;
}

/// ts: building a base needs a running place: an idle computer gives up its own, a busy Mac is refused, and Try again keeps the working base
#[tokio::test]
async fn building_a_base_needs_a_running_place() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        for bot_id in ["ada", "ben", "cyd"] {
            context.host.give(bot_id).await.unwrap();
        }
        context.host.shutdown(5_000).await;
        let newer = newer_image();
        let pin = newer_pin(&newer);
        context.serve(&pin.url, &newer);
        let host = context.relaunch_with(|spec| spec.image = pin.clone());
        // macOS runs at most two macOS VMs; the fake refuses a third start or unattended install.
        context.config().limit = 2;
        context.write_config();
        host.ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None).await.unwrap();
        context.advance(10_000);
        host.ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Tool, None).await.unwrap();

        // Both were used within the last minute, so neither gives up its place.
        let err = host.update_base().await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Busy);
        assert!(err.message.contains("Stop a Bot's computer"), "message: {}", err.message);
        assert!(matches!(host.status().await.unwrap().setup, BotComputerSetupState::Failed { .. }));
        assert!(host.base_ready().await, "a failed update leaves the working base usable");
        assert!(context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        assert!(context.vm_running(&bot_computer_vm_name("ben").unwrap()));
        assert_eq!(call_op(&context.calls(), "create").len(), 1, "no install is tried past the limit");

        // Another app holds the second macOS place, so the install itself fails.
        host.stop("ben", aiden_bot_computers::types::BotComputerStopReason::Person).await.unwrap();
        context.config().limit = 1;
        context.write_config();
        // "Try again" in Settings is Set up. With a working base it retries the update;
        // it never rebuilds, in place, the base the Bots' computers came from.
        let err = host.set_up().await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::VmLimit);
        assert!(err.message.contains("two virtual machines"), "message: {}", err.message);
        let base_names: Vec<String> =
            context.vm_names().into_iter().filter(|name| name.starts_with("aiden-base")).collect();
        assert_eq!(
            base_names,
            vec![BOT_COMPUTER_BASE_VM.to_owned()],
            "the working base is kept and the half-made one removed"
        );
        assert_eq!(
            host.give("dot").await.unwrap().base_build,
            "25G83",
            "Bots can still get a computer from the working base"
        );

        // Once the computers have sat idle, the one used longest ago stops for the base.
        context.config().limit = 2;
        context.write_config();
        context.advance(20_000);
        host.ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Tool, None).await.unwrap();
        context.advance(2 * 60_000);
        host.update_base().await.unwrap();
        assert!(matches!(host.status().await.unwrap().setup, BotComputerSetupState::Ready { .. }));
        assert_eq!(
            host.computer("ada").await.unwrap().state,
            BotComputerRunState::Stopped,
            "Ada's was used longest ago"
        );
        assert_eq!(host.computer("ben").await.unwrap().state, BotComputerRunState::Running);
    })
    .await;
}

/// ts: a VNC endpoint off loopback, or one reachable from the network, is refused and the VM stopped
#[tokio::test]
async fn a_vnc_endpoint_off_loopback_or_one_reachable_from_the_network_is_refused_and_the_vm_stopped() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context.config().vnc_host = Some("192.168.1.20".to_owned());
        context.write_config();
        let err = context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::VncNotLoopback);
        assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Stopped);
    })
    .await;
    let exposed = Arc::new(AtomicBool::new(false));
    let exposed_for_probe = Arc::clone(&exposed);
    with_host(
        Overrides { vnc_exposed: Some(Arc::new(FlagExposure(exposed_for_probe))), ..Default::default() },
        |context| async move {
            set_up(&context).await;
            context.host.give("ada").await.unwrap();
            // Reported as 127.0.0.1, but the port answers on another interface.
            exposed.store(true, Ordering::SeqCst);
            let err = context
                .host
                .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
                .await
                .unwrap_err();
            assert_eq!(err.code, BotComputerErrorCode::VncNotLoopback);
            assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        },
    )
    .await;
}

/// ts: Remove everything deletes every VM, the keys, the guest password and the state
#[tokio::test]
async fn remove_everything_deletes_every_vm_the_keys_the_guest_password_and_the_state() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        context.shared.secrets.set_sync("aiden-internal:other", "kept");
        context.host.remove_everything().await.unwrap();
        assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        assert!(!context.root().join("vms").exists());
        assert!(!context.root().join("id_ed25519").exists());
        assert!(!context.root().join("known_hosts").exists());
        assert!(!context.shared.secrets.has(BOT_COMPUTER_GUEST_PASSWORD_SECRET));
        assert_eq!(context.shared.secrets.get_sync("aiden-internal:other").as_deref(), Some("kept"));
        let status = context.host.status().await.unwrap();
        assert_eq!(status.setup, BotComputerSetupState::NotSetUp);
        assert!(!context.host.base_ready().await);
        assert!(status.computers.is_empty());
        assert_eq!(context.shared.events.removed.load(Ordering::SeqCst), 1);
        // Reconcile on a removed setup touches nothing.
        let before = context.calls().len();
        context.host.reconcile().await.unwrap();
        assert_eq!(context.calls().len(), before);
    })
    .await;
}

/// ts: an unsupported Mac reports why and never runs Lume
#[tokio::test]
async fn an_unsupported_mac_reports_why_and_never_runs_lume() {
    with_host(
        Overrides {
            support: Some(HostSupport::unsupported(BotComputerUnsupportedReason::HostOs)),
            ..Default::default()
        },
        |context| async move {
            assert_eq!(
                context.host.status().await.unwrap().setup,
                BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::HostOs }
            );
            assert!(!context.host.base_ready().await);
            let err = context.host.set_up().await.unwrap_err();
            assert_eq!(err.code, BotComputerErrorCode::Unsupported);
            context.host.reconcile().await.unwrap();
            assert_eq!(context.calls().len(), 0);
        },
    )
    .await;
}

/// ts: deleting a Bot on a Mac that never set up computers leaves no trace and runs no Lume
#[tokio::test]
async fn deleting_a_bot_on_a_mac_that_never_set_up_computers_leaves_no_trace_and_runs_no_lume() {
    with_host(Overrides::default(), |context| async move {
        context.host.delete_for_bot("ada").await.unwrap();
        assert!(!context.root().exists(), "no Bot-computer folder appears in userData");
        assert_eq!(context.calls().len(), 0);
    })
    .await;
}

/// ts: Update base keeps reaching the Bots' older computers and keeps their password, even when the update fails
#[tokio::test]
async fn update_base_keeps_reaching_the_bots_older_computers_and_keeps_their_password_even_when_the_update_fails() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        let password = context.shared.secrets.get_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET).unwrap();
        assert_eq!(password.len(), 32);
        assert!(password.chars().all(|c| c.is_ascii_alphanumeric()));
        context.host.shutdown(5_000).await;

        // A newer pinned image; a fresh macOS install makes its own SSH host key.
        context.config().host_key = Some(NEWER_HOST_KEY.to_owned());
        context.write_config();
        let newer = newer_image();
        let pin = newer_pin(&newer);
        context.serve(&pin.url, &newer);
        let host = context.relaunch_with(|spec| spec.image = pin.clone());

        // The update fails after it pinned the new base's host key and changed its password.
        *context.shared.ssh_fail.lock().unwrap() =
            Some(Arc::new(|args: &[String]| args.iter().any(|arg| arg.contains("sshd -T"))));
        assert!(host.update_base().await.is_err());
        *context.shared.ssh_fail.lock().unwrap() = None;
        assert_eq!(
            context.shared.secrets.get_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET),
            Some(password.clone()),
            "Ada's computer's password is still known"
        );
        assert_eq!(
            host.run_guest_command("ada", "true", 5_000, 4_096, None).await.unwrap().exit_code,
            Some(0),
            "Ada's computer still accepts Aiden's ssh"
        );
        host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Person).await.unwrap();

        host.update_base().await.unwrap();
        assert!(matches!(host.status().await.unwrap().setup, BotComputerSetupState::Ready { .. }));
        assert_eq!(
            context.shared.secrets.get_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET),
            Some(password.clone()),
            "one password opens every Bot computer"
        );
        let ada = host.computer("ada").await.unwrap();
        assert!(ada.outdated);
        assert_eq!(
            host.run_guest_command("ada", "true", 5_000, 4_096, None).await.unwrap().exit_code,
            Some(0),
            "the outdated computer is still reachable"
        );
        host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Person).await.unwrap();
        // Reset moves Ada to the new base, which is reachable too.
        host.reset("ada").await.unwrap();
        assert_eq!(host.run_guest_command("ada", "true", 5_000, 4_096, None).await.unwrap().exit_code, Some(0));
    })
    .await;
}

/// ts: Set up checks the bundled Lume before it downloads anything
#[tokio::test]
async fn set_up_checks_the_bundled_lume_before_it_downloads_anything() {
    with_host(
        Overrides {
            lume_error: Some(BotComputerError::new(BotComputerErrorCode::LumeFailed, NOT_VENDORED)),
            ..Default::default()
        },
        |context| async move {
            let err = context.host.set_up().await.unwrap_err();
            assert_eq!(err.message, NOT_VENDORED);
            assert_eq!(
                context.shared.fetch_records.lock().unwrap().len(),
                0,
                "nothing of the 20 GB download is fetched for a Mac that can't build a base"
            );
            assert_eq!(context.host.status().await.unwrap().setup, failed_setup(NOT_VENDORED, false));
            // Nothing that would make later Bot deletes or startups run Lume is left behind.
            assert!(!context.root().join("vms").exists());
        },
    )
    .await;
}

/// ts: deleting a Bot that never had a computer finishes even when Lume can't run; one with a computer keeps it to retry
#[tokio::test]
async fn deleting_a_bot_that_never_had_a_computer_finishes_even_when_lume_cant_run() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.shutdown(5_000).await;
        // A later launch where the bundled Lume fails its checks.
        let broken = context.relaunch_with(|spec| {
            spec.lume_error = Some(BotComputerError::new(
                BotComputerErrorCode::LumeFailed,
                "The packaged computer helper is missing or invalid.",
            ));
        });
        broken.delete_for_bot("ben").await.unwrap();
        assert!(broken.delete_for_bot("ada").await.is_err());
        assert_eq!(
            broken.computer("ada").await.unwrap().vm_name,
            bot_computer_vm_name("ada").unwrap(),
            "Ada's record stays, so Delete Bot retries"
        );

        // Once Lume works again, the retry finishes.
        let fixed = context.relaunch_default();
        fixed.delete_for_bot("ada").await.unwrap();
        assert!(fixed.computer("ada").await.is_none());
        assert_eq!(context.vm_names(), vec![BOT_COMPUTER_BASE_VM.to_owned()]);
    })
    .await;
}

/// ts: the startup check never stops a computer that is starting, or the base being built
#[tokio::test]
async fn the_startup_check_never_stops_a_computer_that_is_starting_or_the_base_being_built() {
    let gate = Arc::new(StartGate::default());
    let gate_for_test = Arc::clone(&gate);
    with_host(Overrides { vnc_exposed: Some(gate.probe()), ..Default::default() }, |context| async move {
        let gate = gate_for_test;
        // Reconcile runs while Set up boots the base to prepare it.
        let building = gate.arm();
        let host = context.host.clone();
        let setup = tokio::spawn(async move { host.set_up().await });
        let _ = building.at_gate.await;
        context.host.reconcile().await.unwrap();
        let _ = building.release.send(());
        setup.await.unwrap().unwrap();
        assert!(matches!(context.host.status().await.unwrap().setup, BotComputerSetupState::Ready { .. }));

        // And while a Bot's computer is starting, for example one a routine needs at launch.
        context.host.give("ada").await.unwrap();
        let starting = gate.arm();
        let host = context.host.clone();
        let start = tokio::spawn(async move {
            host.ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Routine, None).await
        });
        let _ = starting.at_gate.await;
        context.host.reconcile().await.unwrap();
        let _ = starting.release.send(());
        start.await.unwrap().unwrap();
        assert!(
            context.vm_running(&bot_computer_vm_name("ada").unwrap()),
            "the computer the Bot was given is the one running"
        );
        assert_eq!(context.host.computer("ada").await.unwrap().state, BotComputerRunState::Running);
    })
    .await;
}

/// ts: a start two callers share keeps going while either still wants it
#[tokio::test]
async fn a_start_two_callers_share_keeps_going_while_either_still_wants_it() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context
            .host
            .update_settings(BotComputersSettingsPatch { max_running: Some(1), idle_stop_minutes: None })
            .await
            .unwrap();
        for bot_id in ["ada", "ben"] {
            context.host.give(bot_id).await.unwrap();
        }
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();

        // The person opens Ben's Computer tab, then Ben's own tool call needs the computer too.
        let viewer = CancelToken::new();
        let viewer_token = viewer.clone();
        let host = context.host.clone();
        let from_viewer = tokio::spawn(async move {
            host.ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Viewer, Some(viewer_token))
                .await
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        let progress: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let progress_cb = Arc::new({
            let progress = Arc::clone(&progress);
            move |text: &str| progress.lock().unwrap().push(text.to_owned())
        });
        let host = context.host.clone();
        let from_tool = tokio::spawn(async move {
            host.ensure_running_with_progress(
                "ben",
                aiden_bot_computers::types::BotComputerStartReason::Tool,
                None,
                Some(progress_cb),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        // Closing the tab gives up the viewer's wait, not Ben's.
        viewer.cancel();
        let viewer_outcome = from_viewer.await.unwrap();
        assert_eq!(viewer_outcome.unwrap_err().code, BotComputerErrorCode::Cancelled);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(context.host.computer("ben").await.unwrap().state, BotComputerRunState::WaitingForSlot);

        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Person).await.unwrap();
        let connection = from_tool.await.unwrap().unwrap();
        assert_eq!(connection.vm_name, bot_computer_vm_name("ben").unwrap());
        assert!(
            progress.lock().unwrap().iter().any(|line| line == "Starting Ben's computer…"),
            "the tool call hears the start it joined"
        );

        // When every caller gives up, so does the start.
        context.host.stop("ben", aiden_bot_computers::types::BotComputerStopReason::Person).await.unwrap();
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        let first = CancelToken::new();
        let second = CancelToken::new();
        let host = context.host.clone();
        let first_token = first.clone();
        let wait_one = tokio::spawn(async move {
            host.ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Tool, Some(first_token))
                .await
        });
        let host = context.host.clone();
        let second_token = second.clone();
        let wait_two = tokio::spawn(async move {
            host.ensure_running("ben", aiden_bot_computers::types::BotComputerStartReason::Tool, Some(second_token))
                .await
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        first.cancel();
        second.cancel();
        for outcome in [wait_one.await.unwrap(), wait_two.await.unwrap()] {
            assert_eq!(outcome.unwrap_err().code, BotComputerErrorCode::Cancelled);
        }
        for _ in 0..100 {
            if context.host.computer("ben").await.unwrap().state == BotComputerRunState::Stopped {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(context.host.computer("ben").await.unwrap().state, BotComputerRunState::Stopped);
        context.host.stop("ada", aiden_bot_computers::types::BotComputerStopReason::Person).await.unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!context.vm_running(&bot_computer_vm_name("ben").unwrap()), "nobody wanted it, so it never started");
    })
    .await;
}

/// ts: a caller that arrives while an abandoned start is still winding down gets a start of its own
#[tokio::test]
async fn a_caller_that_arrives_while_an_abandoned_start_is_still_winding_down_gets_a_start_of_its_own() {
    let (released, _released_rx) = watch::channel(true);
    let probe = Arc::new(GateProbe { released: released.clone() });
    with_host(Overrides { resources: Some(probe), ..Default::default() }, |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        // The person's Computer tab starts Ada's computer; the memory check is slow.
        let _ = released.send_replace(false);
        let viewer = CancelToken::new();
        let viewer_token = viewer.clone();
        let host = context.host.clone();
        let from_viewer = tokio::spawn(async move {
            host.ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Viewer, Some(viewer_token))
                .await
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        // The tab closes, and Ada's tool call asks for the computer while that start is still ending.
        viewer.cancel();
        let host = context.host.clone();
        let from_tool = tokio::spawn(async move {
            host.ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None).await
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        let _ = released.send_replace(true);
        assert!(from_viewer.await.unwrap().is_err());
        let connection = from_tool.await.unwrap().unwrap();
        assert_eq!(connection.vm_name, bot_computer_vm_name("ada").unwrap());
        assert!(context.vm_running(&bot_computer_vm_name("ada").unwrap()));
    })
    .await;
}

/// ts: Remove everything turns off a computer an earlier launch left running before it deletes its files
#[tokio::test]
async fn remove_everything_turns_off_a_computer_an_earlier_launch_left_running_before_it_deletes_its_files() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        context
            .host
            .ensure_running("ada", aiden_bot_computers::types::BotComputerStartReason::Tool, None)
            .await
            .unwrap();
        let pid = context.vm_pid(&vm_name);
        assert!(pid.is_some());
        // A later launch removes everything before its startup check got to Ada's computer.
        let relaunched = context.relaunch_default();
        relaunched.remove_everything().await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!context.vm_running(&vm_name), "no VM keeps running unseen once Aiden's storage is gone");
        assert!(context.vm_pid(&vm_name).is_none());
    })
    .await;
}

/// ts: Set up installs the guest driver, waits in the base's live view for the grants, and records element control
#[tokio::test]
async fn set_up_installs_the_guest_driver_waits_in_the_bases_live_view_for_the_grants_and_records_element_control() {
    let guest = GuestDriverHarness::new(GuestDriverOptions::default());
    with_guest_host(guest, |context, guest| async move {
        answer_guest(&context);
        let host = context.host.clone();
        let setup = tokio::spawn(async move { host.set_up().await });
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let status = context.host.status().await.unwrap();
            if matches!(
                &status.setup,
                BotComputerSetupState::BuildingBase { step: BotComputerBuildStep::Permissions, permissions: Some(_) }
            ) {
                break;
            }
            if Instant::now() > deadline {
                panic!("timed out waiting for the permission step: {:?}", status.setup);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // While it waits, Settings can show the running base's screen.
        let view = context.host.base_view().expect("base view while waiting");
        assert_eq!(view.vm_name, BOT_COMPUTER_BASE_VM);
        assert_eq!(view.vnc.host, "127.0.0.1");
        assert_eq!(
            context.host.status().await.unwrap().setup,
            BotComputerSetupState::BuildingBase {
                step: BotComputerBuildStep::Permissions,
                permissions: Some(BotComputerGuestPermissions { accessibility: false, screen_recording: false }),
            }
        );

        guest.grant();
        context.host.check_permissions();
        setup.await.unwrap().unwrap();
        assert!(context.host.base_view().is_none(), "the view ends with the step");
        let status = context.host.status().await.unwrap();
        assert!(matches!(&status.setup, BotComputerSetupState::Ready { element_control: Some(true), .. }));

        // The vendored file, and its licence notice, went over stdin; the password only ever on stdin.
        let password = context.shared.secrets.get_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET).unwrap_or_default();
        let ssh_calls = context.shared.ssh_calls.lock().unwrap().clone();
        assert!(ssh_calls.iter().any(|call| call.stdin_file.as_deref() == Some(guest.driver_file.as_path())));
        assert!(ssh_calls.iter().any(|call| {
            call.stdin_file.as_deref() == Some(guest.notice_file.as_path())
                && call.args.last().is_some_and(|arg| arg.contains("LICENSE.cua-driver.md"))
        }));
        let restart = ssh_calls
            .iter()
            .find(|call| {
                call.args
                    .last()
                    .is_some_and(|arg| arg.contains("kickstart -k gui/501/com.aiden.bot-computer.cua-driver"))
            })
            .expect("restart call");
        assert_eq!(restart.stdin.as_deref(), Some(format!("{password}\n").as_str()));
        for call in &ssh_calls {
            assert!(!call.args.join(" ").contains(&password));
        }
        // Every guest session went over Aiden's own ssh to the base, ending in the driver's MCP proxy.
        assert!(guest.bridge_count() >= 2, "one session to wait for the grants, one to probe after the restart");
        for bridge in guest.shared.bridges.lock().unwrap().iter() {
            assert_eq!(bridge.command, "/usr/bin/ssh");
            assert!(bridge.args.last().unwrap().contains("mcp --embedded --socket"));
        }

        // Clones inherit the base's disk, grants and flag; the Bot's computer offers the driver lane.
        context.host.give("ada").await.unwrap();
        assert!(context.host.guest_driver("ada").await.is_some());
    })
    .await;
}

/// ts: skipping the grants keeps the screen-only lane, and element control can be set up later on the ready base
#[tokio::test]
async fn skipping_the_grants_keeps_the_screen_only_lane_and_element_control_can_be_set_up_later_on_the_ready_base() {
    let guest = GuestDriverHarness::new(GuestDriverOptions::default());
    let sent = Arc::new(Mutex::new(Vec::<bool>::new()));
    let sent_cb = Arc::clone(&sent);
    let mut overrides = guest_overrides(&guest);
    overrides.analytics = Some(Arc::new(move |flag| sent_cb.lock().unwrap().push(flag)));
    with_host(overrides, |context| async move {
        answer_guest(&context);
        let host = context.host.clone();
        let setup = tokio::spawn(async move { host.set_up().await });
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let status = context.host.status().await.unwrap();
            if matches!(
                &status.setup,
                BotComputerSetupState::BuildingBase { step: BotComputerBuildStep::Permissions, .. }
            ) {
                break;
            }
            if Instant::now() > deadline {
                panic!("timed out waiting for the permission step");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        context.host.skip_permissions();
        setup.await.unwrap().unwrap();
        let skipped = context.host.status().await.unwrap().setup;
        match &skipped {
            BotComputerSetupState::Ready { element_control, element_control_note, .. } => {
                assert_eq!(*element_control, Some(false));
                assert!(element_control_note.as_deref().unwrap_or("").contains("skipped"));
            }
            other => panic!("expected ready, got {other:?}"),
        }
        context.host.give("ada").await.unwrap();
        assert!(context.host.guest_driver("ada").await.is_none(), "a computer from that base stays on the VNC lane");

        // Later, from Settings: the base boots once, the person allows them, and it shuts down again.
        let runs_before = context.cli_calls().into_iter().filter(|call| call.op.as_deref() == Some("run")).count();
        let host = context.host.clone();
        let later = tokio::spawn(async move { host.set_up_element_control().await });
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let status = context.host.status().await.unwrap();
            if matches!(
                &status.setup,
                BotComputerSetupState::BuildingBase { step: BotComputerBuildStep::Permissions, .. }
            ) {
                break;
            }
            if Instant::now() > deadline {
                panic!("timed out waiting for the permission step again");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let err = context.host.give("bea").await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Busy);
        guest.grant();
        context.host.check_permissions();
        later.await.unwrap().unwrap();
        let ready = context.host.status().await.unwrap().setup;
        assert!(matches!(ready, BotComputerSetupState::Ready { element_control: Some(true), .. }));
        assert_eq!(*sent.lock().unwrap(), vec![false, true], "Set up, then element control");
        let cli = context.cli_calls();
        assert_eq!(cli.iter().filter(|call| call.op.as_deref() == Some("run")).count(), runs_before + 1);
        assert_eq!(last(&cli).and_then(|call| call.op.as_deref()), Some("stop"), "the base is shut down again");
        assert!(!context.vm_running(BOT_COMPUTER_BASE_VM));
        // Ada's computer predates the grant; a new one gets it.
        assert!(context.host.guest_driver("ada").await.is_none());
        context.host.give("bea").await.unwrap();
        assert!(context.host.guest_driver("bea").await.is_some());
    })
    .await;
}

/// ts: Skip ends the permission step at once, even while the guest is still answering the first check
#[tokio::test]
async fn skip_ends_the_permission_step_at_once_even_while_the_guest_is_still_answering_the_first_check() {
    let guest = GuestDriverHarness::new(GuestDriverOptions {
        hang_on: Some("check_permissions".to_owned()),
        ..Default::default()
    });
    with_guest_host(guest, |context, guest| async move {
        answer_guest(&context);
        let host = context.host.clone();
        let setup = tokio::spawn(async move { host.set_up().await });
        wait_until("the first permission check", || guest.tool_calls().iter().any(|name| name == "check_permissions"))
            .await;
        let skipped_at = Instant::now();
        context.host.skip_permissions();
        setup.await.unwrap().unwrap();
        assert!(skipped_at.elapsed() < Duration::from_secs(5), "Skip doesn't wait for the guest's answer");
        let status = context.host.status().await.unwrap().setup;
        match status {
            BotComputerSetupState::Ready { element_control, element_control_note, .. } => {
                assert_eq!(element_control, Some(false));
                assert!(element_control_note.as_deref().unwrap_or("").contains("skipped"));
            }
            other => panic!("expected ready, got {other:?}"),
        }
        assert!(!context.vm_running(BOT_COMPUTER_BASE_VM), "the base is shut down");
        let opened = guest.bridge_count();
        assert!(opened >= 1);
        assert_eq!(guest.shared.sessions_closed.load(Ordering::SeqCst), opened, "no session outlives Skip");
        assert_eq!(guest.shared.hosts_closed.load(Ordering::SeqCst), opened, "no SSH bridge outlives Skip");
    })
    .await;
}

/// ts: Skip during the probe after the grants also finishes without element control
#[tokio::test]
async fn skip_during_the_probe_after_the_grants_also_finishes_without_element_control() {
    let guest = GuestDriverHarness::new(GuestDriverOptions {
        grant_on_prompt: true,
        hang_on: Some("health_report".to_owned()),
        ..Default::default()
    });
    with_guest_host(guest, |context, guest| async move {
        answer_guest(&context);
        let host = context.host.clone();
        let setup = tokio::spawn(async move { host.set_up().await });
        wait_until("the probe", || guest.tool_calls().iter().any(|name| name == "health_report")).await;
        let skipped_at = Instant::now();
        context.host.skip_permissions();
        setup.await.unwrap().unwrap();
        assert!(skipped_at.elapsed() < Duration::from_secs(5), "Skip doesn't wait for the probe's own time limit");
        let status = context.host.status().await.unwrap().setup;
        match status {
            BotComputerSetupState::Ready { element_control, element_control_note, .. } => {
                assert_eq!(element_control, Some(false));
                assert!(element_control_note.as_deref().unwrap_or("").contains("skipped"));
            }
            other => panic!("expected ready, got {other:?}"),
        }
    })
    .await;
}

/// ts: element control setup waits for a computer still being copied from the base before it boots the base
#[tokio::test]
async fn element_control_setup_waits_for_a_computer_still_being_copied_from_the_base_before_it_boots_the_base() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.config().clone_delay_ms = 400;
        context.write_config();
        let host = context.host.clone();
        let giving = tokio::spawn(async move { host.give("ada").await });
        wait_until("the copy to begin", || context.calls().iter().any(|call| call.op.as_deref() == Some("clone")))
            .await;
        let host = context.host.clone();
        let element_control = tokio::spawn(async move { host.set_up_element_control().await });
        let given = giving.await.unwrap().unwrap();
        element_control.await.unwrap().unwrap();
        assert_eq!(given.vm_name, bot_computer_vm_name("ada").unwrap(), "the copy finished whole");
        let cli = context.cli_calls();
        let copy = cli.iter().find(|call| call.op.as_deref() == Some("clone")).unwrap();
        let boot = cli
            .iter()
            .find(|call| {
                call.op.as_deref() == Some("run")
                    && call.args.iter().any(|arg| arg == BOT_COMPUTER_BASE_VM)
                    && call.at > copy.at
            })
            .expect("the copy and then the base's boot both ran");
        assert!(boot.at >= copy.at + 400, "the base boots only once the copy is done");
    })
    .await;
}

/// ts: a guest driver that can't be installed leaves a working base that acts on the screen only
#[tokio::test]
async fn a_guest_driver_that_cant_be_installed_leaves_a_working_base_that_acts_on_the_screen_only() {
    let guest = GuestDriverHarness::new(GuestDriverOptions {
        executable_error: Some("The pinned cua-driver has not been vendored.".to_owned()),
        ..Default::default()
    });
    with_guest_host(guest, |context, guest| async move {
        answer_guest(&context);
        context.host.set_up().await.unwrap();
        let status = context.host.status().await.unwrap().setup;
        match status {
            BotComputerSetupState::Ready { element_control, element_control_note, .. } => {
                assert_eq!(element_control, Some(false));
                assert!(
                    element_control_note.as_deref().unwrap_or("").contains("couldn't install its helper"),
                    "note: {element_control_note:?}"
                );
            }
            other => panic!("expected ready, got {other:?}"),
        }
        assert_eq!(guest.bridge_count(), 0, "no guest session without a driver");
    })
    .await;
}

/// ts: a finished Set up counts once, and one that failed counts nothing
#[tokio::test]
async fn a_finished_set_up_counts_once_and_one_that_failed_counts_nothing() {
    let sent = Arc::new(Mutex::new(Vec::<bool>::new()));
    let sent_for_first = Arc::clone(&sent);
    let low_probe = TestProbe::with_disk(1_000);
    with_host(
        Overrides {
            resources: Some(low_probe),
            analytics: Some(Arc::new(move |flag| sent_for_first.lock().unwrap().push(flag))),
            ..Default::default()
        },
        |context| async move {
            assert!(context.host.set_up().await.is_err());
        },
    )
    .await;
    assert!(sent.lock().unwrap().is_empty());

    let sent_for_second = Arc::clone(&sent);
    with_host(
        Overrides {
            analytics: Some(Arc::new(move |flag| sent_for_second.lock().unwrap().push(flag))),
            ..Default::default()
        },
        |context| async move {
            set_up(&context).await;
        },
    )
    .await;
    assert_eq!(*sent.lock().unwrap(), vec![false]);
}

/// Rust regression: a call that arrives while its computer is stopping boots it again once it has
/// stopped. It used to be handed the connection of the VM that was going away.
#[tokio::test]
async fn a_call_during_a_stop_waits_for_it_and_then_starts_the_computer_again() {
    with_host(Overrides::default(), |context| async move {
        use aiden_bot_computers::types::{BotComputerStartReason, BotComputerStopReason};
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.ensure_running("ada", BotComputerStartReason::Tool, None).await.unwrap();
        context.config().stop_delay_ms = 300;
        let stopping = context.host.clone();
        let stop = tokio::spawn(async move { stopping.stop("ada", BotComputerStopReason::Pause).await });
        let stops_before = call_op(&context.cli_calls(), "stop").len();
        wait_until("the stop to reach Lume", || call_op(&context.cli_calls(), "stop").len() > stops_before).await;
        let runs_before = call_op(&context.cli_calls(), "run").len();
        let connection = context.host.ensure_running("ada", BotComputerStartReason::Tool, None).await.unwrap();
        stop.await.unwrap().unwrap();
        assert_eq!(call_op(&context.cli_calls(), "run").len(), runs_before + 1, "it booted again");
        assert!(context.vm_running(&connection.vm_name), "the connection is to a computer that runs");
        context.config().stop_delay_ms = 0;
    })
    .await;
}

/// Rust regression: starts that race for the last place take it one at a time, so Aiden never asks
/// macOS for more VMs than it allows. Lume refuses a VM over the limit, which fails its call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn starts_racing_for_the_last_place_never_exceed_the_running_limit() {
    with_host(Overrides::default(), |context| async move {
        use aiden_bot_computers::types::{BotComputerStartReason, BotComputerStopReason};
        set_up(&context).await;
        for bot in ["ada", "ben", "cyd"] {
            context.host.give(bot).await.unwrap();
        }
        context.config().limit = 2;
        context.host.ensure_running("ada", BotComputerStartReason::Tool, None).await.unwrap();
        let start = |bot: &'static str| {
            let host = context.host.clone();
            tokio::spawn(async move { host.ensure_running(bot, BotComputerStartReason::Tool, None).await })
        };
        let (mut ben, mut cyd) = (start("ben"), start("cyd"));
        let (winner, waiting) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::select! {
                started = &mut ben => { started.unwrap().unwrap(); ("ben", cyd) }
                started = &mut cyd => { started.unwrap().unwrap(); ("cyd", ben) }
            }
        })
        .await
        .expect("one of them gets the last place");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished(), "the other waits its turn");
        context.host.stop(winner, BotComputerStopReason::Pause).await.unwrap();
        tokio::time::timeout(Duration::from_secs(20), waiting).await.expect("the place is handed on").unwrap().unwrap();
        assert!(!context.vm_running(&format!("aiden-bot-{winner}")));
    })
    .await;
}
