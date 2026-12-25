//! Local device host lifecycle: Xcode/Android SDK checks, hub backoff, stale hub reaping, agent-device shim.
//! Port of `main/services/devices/local-device-host.ts`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::device_actions::DeviceCommandResult;
use crate::device_toolchain::prepend_path_entries;
use crate::shared::{DeviceHostStatus, DevicePlatform, DevicePlatformAvailability};
use aiden_core::spawn_lock::SpawnLocked as _;

pub const INITIAL_BACKOFF_MS: u64 = 1_000;
pub const MAX_BACKOFF_MS: u64 = 30_000;
pub const STABLE_UPTIME_MS: u64 = 60_000;

/// Maps `xcrun simctl help` output to a setup step the user can take (`xcodeUnavailableReason`).
pub fn xcode_unavailable_reason(result: &DeviceCommandResult) -> Option<String> {
    if result.code == 0 {
        return None;
    }
    let output = format!("{}\n{}", result.stderr, result.stdout).to_ascii_lowercase();
    let missing = result.code == 127
        || ["xcode-select: error", "unable to find utility", "invalid active developer path"]
            .iter()
            .any(|needle| output.contains(needle));
    Some(
        if missing {
            "Xcode was not found. Install Xcode from the App Store, open it once, then try again."
        } else if output.contains("license") {
            "Open Xcode once and accept its license, then try again."
        } else {
            "Xcode's simulator tools did not respond. Open Xcode once to finish its setup, then try again."
        }
        .to_string(),
    )
}

/// [`xcode_unavailable_reason`] for output whose exit code is only known to be a failure.
pub fn classify_xcode_failure(stderr: &str) -> String {
    let result = DeviceCommandResult { stdout: String::new(), stderr: stderr.to_string(), code: 1 };
    xcode_unavailable_reason(&result).unwrap_or_default()
}

/// The next supervised restart delay: immediate (0) after stable uptime, else 1s doubling to 30s.
pub fn next_hub_restart_delay(previous_delay_ms: u64, uptime_ms: u64) -> u64 {
    if uptime_ms >= STABLE_UPTIME_MS {
        0
    } else if previous_delay_ms == 0 {
        INITIAL_BACKOFF_MS
    } else {
        previous_delay_ms.saturating_mul(2).min(MAX_BACKOFF_MS)
    }
}

/// Alias kept for the state-machine helper.
pub fn next_restart_backoff_ms(previous_delay_ms: u64, uptime_ms: u64) -> u64 {
    next_hub_restart_delay(previous_delay_ms, uptime_ms)
}

pub const HUB_RESTART_MAX_DELAY_MS: u64 = MAX_BACKOFF_MS;
pub const NPM_REQUIRED_REASON: &str =
    "Node.js 22 or newer and npm are needed to install the simulator helpers. Install Node.js, then try again.";

/// Android SDK detection from `ANDROID_HOME` / `ANDROID_SDK_ROOT` / `~/Library/Android/sdk`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidSdkPaths {
    pub sdk_root: PathBuf,
    pub adb: PathBuf,
    pub emulator: PathBuf,
}

pub fn resolve_android_sdk(
    env: &HashMap<String, String>,
    home_dir: Option<&Path>,
    exists: impl Fn(&Path) -> bool,
) -> Result<AndroidSdkPaths, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(h) = env.get("ANDROID_HOME").filter(|s| !s.is_empty()) {
        candidates.push(PathBuf::from(h));
    }
    if let Some(r) = env.get("ANDROID_SDK_ROOT").filter(|s| !s.is_empty()) {
        candidates.push(PathBuf::from(r));
    }
    if let Some(home) = home_dir {
        candidates.push(home.join("Library/Android/sdk"));
        candidates.push(home.join("Android/Sdk"));
    }
    for root in candidates {
        let adb = root.join("platform-tools/adb");
        let emulator = root.join("emulator/emulator");
        if exists(&adb) && exists(&emulator) {
            return Ok(AndroidSdkPaths { sdk_root: root, adb, emulator });
        }
    }
    Err("Android SDK not found. Install Android Studio or set ANDROID_HOME.".to_string())
}

/// Where the Android SDK is and which of its tools are installed (`AndroidSdk`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AndroidSdk {
    pub root: Option<PathBuf>,
    pub adb: bool,
    pub emulator: bool,
    pub avdmanager: bool,
    pub legacy_avdmanager: bool,
}

fn env_text<'a>(env: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    env.get(key).map(|value| value.trim()).filter(|value| !value.is_empty())
}

/// Finds the Android SDK: `ANDROID_HOME` or `ANDROID_SDK_ROOT` when set, else the Android Studio
/// default, else the SDK that owns an `adb` on PATH. Only existence checks; nothing is run.
pub fn find_android_sdk(
    env: &HashMap<String, String>,
    path_exists: impl Fn(&Path) -> bool,
    real_path: impl Fn(&Path) -> Option<PathBuf>,
) -> AndroidSdk {
    let explicit = env_text(env, "ANDROID_HOME").or_else(|| env_text(env, "ANDROID_SDK_ROOT"));
    let candidates = if let Some(root) = explicit {
        vec![PathBuf::from(root)]
    } else {
        let home = PathBuf::from(env.get("HOME").map(String::as_str).unwrap_or_default());
        let mut found = vec![home.join("Library/Android/sdk"), home.join("Android/Sdk")];
        let path = env.get("PATH").map(String::as_str).unwrap_or_default();
        for directory in path.split(':').filter(|directory| !directory.is_empty()) {
            let adb = real_path(&Path::new(directory).join("adb"));
            found.extend(adb.as_deref().and_then(Path::parent).and_then(Path::parent).map(Path::to_path_buf));
        }
        found
    };
    for root in candidates {
        let adb = path_exists(&root.join("platform-tools/adb"));
        let emulator = path_exists(&root.join("emulator/emulator"));
        if explicit.is_some() || adb || emulator {
            let avdmanager = path_exists(&root.join("cmdline-tools/latest/bin/avdmanager"));
            let legacy_avdmanager = !avdmanager && path_exists(&root.join("tools/bin/avdmanager"));
            return AndroidSdk { root: Some(root), adb, emulator, avdmanager, legacy_avdmanager };
        }
    }
    AndroidSdk::default()
}

/// Why Android Emulators cannot run, or `None` when the SDK has everything the hub needs.
pub fn android_unavailable_reason(sdk: &AndroidSdk) -> Option<String> {
    let Some(root) = sdk.root.as_deref() else {
        return Some(
            "Android SDK not found. Install it with Android Studio, or set ANDROID_HOME to your SDK folder."
                .to_string(),
        );
    };
    let root = root.display();
    if !sdk.adb {
        return Some(format!(
            "Android SDK Platform-Tools are missing from {root}. Install them in Android Studio's SDK Manager."
        ));
    }
    if !sdk.emulator {
        return Some(format!("Android Emulator is missing from {root}. Install it in Android Studio's SDK Manager."));
    }
    if !sdk.avdmanager {
        return Some(if sdk.legacy_avdmanager {
            format!(
                "The Android SDK command-line tools in {root} are too old. Install Android SDK Command-line Tools (latest) in Android Studio's SDK Manager."
            )
        } else {
            format!(
                "Android SDK Command-line Tools (latest) are missing from {root}. Install them in Android Studio's SDK Manager."
            )
        });
    }
    None
}

/// Android Studio's bundled Java runtime, used when `JAVA_HOME` is unset: the hub runs
/// `avdmanager`, which needs Java, before it boots an emulator. Only existence checks.
pub fn find_android_studio_java(env: &HashMap<String, String>, path_exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if env_text(env, "JAVA_HOME").is_some() {
        return None;
    }
    let home = env.get("HOME").map(String::as_str).unwrap_or_default();
    [PathBuf::from("/Applications/Android Studio.app"), Path::new(home).join("Applications/Android Studio.app")]
        .into_iter()
        .map(|app| app.join("Contents/jbr/Contents/Home"))
        .find(|java_home| path_exists(&java_home.join("bin/java")))
}

/// The hub and every host command see the SDK: `ANDROID_HOME` set and its tools first on PATH,
/// plus Java when found.
pub fn android_sdk_env(
    env: &HashMap<String, String>,
    root: Option<&Path>,
    java_home: Option<&Path>,
) -> HashMap<String, String> {
    let mut next = env.clone();
    let Some(root) = root else {
        return next;
    };
    let mut entries = vec![root.join("platform-tools"), root.join("emulator")];
    if let Some(java_home) = java_home {
        entries.push(java_home.join("bin"));
        next.insert("JAVA_HOME".to_string(), java_home.to_string_lossy().to_string());
    }
    let entries: Vec<String> = entries.iter().map(|entry| entry.to_string_lossy().to_string()).collect();
    let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
    next.insert("ANDROID_HOME".to_string(), root.to_string_lossy().to_string());
    next.insert("PATH".to_string(), prepend_path_entries(&entries, env.get("PATH").map(String::as_str)));
    next
}

/// Whether `command` runs agent-device's daemon entry (`dist/src/daemon.js` or
/// `dist/src/internal/daemon.js`) from one of `install_dirs`, rather than its CLI or any other script.
pub fn is_installed_daemon_command(command: &str, install_dirs: &[PathBuf]) -> bool {
    let command = command.replace('\\', "/");
    install_dirs.iter().any(|dir| {
        let prefix = format!("{}/", dir.to_string_lossy().replace('\\', "/"));
        command.match_indices(&prefix).any(|(at, _)| {
            let rest = &command[at + prefix.len()..];
            let script = rest.split(|c: char| c.is_whitespace() || c == '"' || c == '\'').next().unwrap_or_default();
            ["dist/src/daemon.js", "dist/src/internal/daemon.js"].iter().any(|entry| script.ends_with(entry))
        })
    })
}

/// The identity agent-device records for its daemon: the pid and its `ps -o lstart=` start time.
pub fn parse_daemon_process(text: &str) -> Option<(u32, Option<String>)> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let pid = value.get("pid")?.as_u64().and_then(|pid| u32::try_from(pid).ok()).filter(|pid| *pid > 0)?;
    let started = value.get("processStartTime").and_then(serde_json::Value::as_str).map(|s| s.trim().to_string());
    Some((pid, started))
}

/// Checks whether a stale hub pid record belongs to `expo-device-hub` on the recorded port.
pub fn is_stale_hub_process(ps_command: &str, entry_path: &str, port: u16) -> bool {
    !ps_command.is_empty() && ps_command.contains(entry_path) && ps_command.contains(&port.to_string())
}

/// Evaluates per-platform availability on the local host (macOS iOS + Android).
pub fn evaluate_local_platforms(
    is_macos: bool,
    xcode_ok: Result<(), String>,
    android_ok: Result<(), String>,
) -> Vec<DevicePlatformAvailability> {
    let ios = if !is_macos {
        DevicePlatformAvailability {
            platform: DevicePlatform::Ios,
            available: false,
            reason: Some("iOS Simulators require macOS with Xcode.".to_string()),
        }
    } else {
        match xcode_ok {
            Ok(()) => DevicePlatformAvailability { platform: DevicePlatform::Ios, available: true, reason: None },
            Err(r) => DevicePlatformAvailability { platform: DevicePlatform::Ios, available: false, reason: Some(r) },
        }
    };
    let android = match android_ok {
        Ok(()) => DevicePlatformAvailability { platform: DevicePlatform::Android, available: true, reason: None },
        Err(r) => DevicePlatformAvailability { platform: DevicePlatform::Android, available: false, reason: Some(r) },
    };
    vec![ios, android]
}

/// State machine for the local device host lifecycle (start/stop generation fencing, backoff, status).
#[derive(Debug, Clone)]
pub struct LocalDeviceHostState {
    pub status: DeviceHostStatus,
    pub detail: Option<String>,
    pub generation: u64,
    pub hub_port: Option<u16>,
    pub running_hub_version: Option<String>,
    pub backoff_ms: u64,
    pub started_at_ms: Option<u64>,
    pub platforms: Vec<DevicePlatformAvailability>,
}

impl Default for LocalDeviceHostState {
    fn default() -> Self {
        Self {
            status: DeviceHostStatus::Stopped,
            detail: None,
            generation: 0,
            hub_port: None,
            running_hub_version: None,
            backoff_ms: 0,
            started_at_ms: None,
            platforms: Vec::new(),
        }
    }
}

impl LocalDeviceHostState {
    pub fn begin_start(&mut self, needs_install: bool, allow_install: bool) -> Result<u64, String> {
        if needs_install && !allow_install {
            return Err("Simulator helpers are not installed yet.".to_string());
        }
        self.generation += 1;
        self.status = if needs_install { DeviceHostStatus::Installing } else { DeviceHostStatus::Starting };
        self.detail = None;
        Ok(self.generation)
    }

    pub fn publish_ready(&mut self, gen_id: u64, port: u16, version: &str, now_ms: u64) -> bool {
        if gen_id != self.generation {
            return false;
        }
        self.status = DeviceHostStatus::Ready;
        self.detail = None;
        self.hub_port = Some(port);
        self.running_hub_version = Some(version.to_string());
        self.started_at_ms = Some(now_ms);
        true
    }

    pub fn stop(&mut self) {
        self.generation += 1;
        self.status = DeviceHostStatus::Stopped;
        self.detail = None;
        self.hub_port = None;
        self.running_hub_version = None;
        self.backoff_ms = 0;
        self.started_at_ms = None;
    }

    pub fn record_crash(&mut self, gen_id: u64, now_ms: u64, detail: String) -> Option<u64> {
        if gen_id != self.generation {
            return None;
        }
        let uptime = self.started_at_ms.map(|s| now_ms.saturating_sub(s)).unwrap_or(0);
        self.backoff_ms = next_restart_backoff_ms(self.backoff_ms, uptime);
        self.status = DeviceHostStatus::Error;
        self.detail = Some(detail);
        self.hub_port = None;
        self.started_at_ms = None;
        Some(self.backoff_ms)
    }

    pub fn mark_unavailable(&mut self, reason: String) {
        self.generation += 1;
        self.status = DeviceHostStatus::Unavailable;
        self.detail = Some(reason);
        self.hub_port = None;
    }
}

// ---------------------------------------------------------------------------
// Real local device host (`createLocalDeviceHost` in `local-device-host.ts`)
// ---------------------------------------------------------------------------

use std::fs;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use crate::device_actions::{DeviceCommandOptions, DeviceHostHelpers};
use crate::device_hub_proxy::{register_loopback_port, unregister_loopback_port};
use crate::device_runtime::{AgentDeviceReady, HostPortError, HostReady};
use crate::device_toolchain::{
    AGENT_DEVICE, DEVICE_HUB, ExecutableResolutionDeps, NODE_REQUIRED_REASON, NpmResult, NpmRunner, ToolSpec,
    default_login_shell_lookup, device_node_environment, device_tool_paths, ensure_tool, is_executable_file,
    is_tool_installed, resolve_device_node, resolve_npm, run_npm_process,
};

pub const HUB_READY_TIMEOUT_MS: u64 = 30_000;
pub const DAEMON_READY_TIMEOUT_MS: u64 = 30_000;
const READY_POLL_MS: u64 = 100;
const DEFAULT_RUN_TIMEOUT_MS: u64 = 20_000;
const DAEMON_HEALTH_TIMEOUT_MS: u64 = 2_000;
const DAEMON_STOP_TIMEOUT_MS: u64 = 10_000;
const PROCESS_FIELD_TIMEOUT_MS: u64 = 2_000;
/// How often the hub's exit is looked for while it runs, which may be all day.
const CHILD_EXIT_POLL_MS: u64 = 100;
/// After a command ended, how long its output may still be held open by something it left running.
const OUTPUT_GRACE: std::time::Duration = std::time::Duration::from_secs(1);
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

fn wait_ms(ms: u64) {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let _ignored = rx.recv_timeout(std::time::Duration::from_millis(ms));
    drop(tx);
}

#[expect(clippy::disallowed_methods, reason = "real elapsed time bounding a child helper command")]
fn real_monotonic_now() -> std::time::Instant {
    std::time::Instant::now()
}

/// An abort flag that a blocked fetch or readiness poll can wait on.
#[derive(Clone, Default)]
pub struct AbortSignal {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl AbortSignal {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn abort(&self) {
        if let Ok(mut aborted) = self.inner.0.lock() {
            *aborted = true;
        }
        self.inner.1.notify_all();
    }
    pub fn is_aborted(&self) -> bool {
        self.inner.0.lock().map(|a| *a).unwrap_or(true)
    }
    /// Waits up to `timeout_ms` for an abort; returns whether it was aborted.
    pub fn wait_aborted(&self, timeout_ms: u64) -> bool {
        let deadline = real_monotonic_now() + std::time::Duration::from_millis(timeout_ms);
        let Ok(mut aborted) = self.inner.0.lock() else {
            return true;
        };
        loop {
            if *aborted {
                return true;
            }
            let now = real_monotonic_now();
            if now >= deadline {
                return false;
            }
            let Ok((guard, _)) = self.inner.1.wait_timeout(aborted, deadline.saturating_duration_since(now)) else {
                return true;
            };
            aborted = guard;
        }
    }
}

/// One spawned hub child process (a real Node process, or a fake in tests).
pub trait HostChild: Send + Sync {
    fn pid(&self) -> Option<u32>;
    fn startup_error(&self) -> Option<String>;
    fn exit_code(&self) -> Option<i32>;
    fn signal_code(&self) -> Option<String>;
    fn kill(&self, signal: &str) -> bool;
    /// Blocks until the child exits and returns `(code, signal)`.
    fn wait_exit(&self) -> (Option<i32>, Option<String>);
}

/// Everything the local host can be told to do; production uses the OS and network, tests use fakes.
pub trait LocalDeviceHostDeps: Send + Sync {
    fn base_dir(&self) -> &Path;
    fn platform(&self) -> &str;
    fn env(&self) -> &HashMap<String, String>;
    fn path_exists(&self, file: &Path) -> bool;
    fn real_path(&self, file: &Path) -> Option<PathBuf>;
    fn resolve_node_path(&self) -> Result<String, HostPortError>;
    fn resolve_npm_runner(&self) -> Option<Arc<dyn NpmRunner>>;
    fn spawn(
        &self,
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
    ) -> Result<Arc<dyn HostChild>, HostPortError>;
    fn run_command(
        &self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String>;
    fn reserve_port(&self) -> Result<u16, HostPortError>;
    /// Returns the HTTP status of a loopback GET (or an error when unreachable).
    fn fetch(&self, url: &str, timeout_ms: u64, signal: &AbortSignal) -> Result<u16, String>;
    fn sleep(&self, ms: u64);
    fn now_ms(&self) -> i64;
    fn is_process_alive(&self, pid: u32) -> bool;
    fn kill(&self, pid: u32, signal: &str);
    fn read_process_field(&self, pid: u32, field: &str) -> Option<String>;
}

struct TrackedChild {
    child: Arc<dyn HostChild>,
    port: Option<u16>,
    port_released: AtomicBool,
    killed: AtomicBool,
}

impl TrackedChild {
    fn new(child: Arc<dyn HostChild>, port: Option<u16>) -> Self {
        Self { child, port, port_released: AtomicBool::new(false), killed: AtomicBool::new(false) }
    }
    fn release_port(&self) {
        if let Some(port) = self.port
            && !self.port_released.swap(true, Ordering::SeqCst)
        {
            unregister_loopback_port(port);
        }
    }
    fn terminate(&self) {
        self.release_port();
        if !self.killed.swap(true, Ordering::SeqCst) {
            let _ignored = self.child.kill("SIGTERM");
        }
    }
}

struct HubProc {
    tracked: Arc<TrackedChild>,
    origin: String,
    entry_path: PathBuf,
    started_at: i64,
    helpers: DeviceHostHelpers,
}

impl HubProc {
    fn exited(&self) -> bool {
        self.tracked.child.exit_code().is_some() || self.tracked.child.signal_code().is_some()
    }
}

struct PendingHub {
    tracked: Arc<TrackedChild>,
    signal: AbortSignal,
}

use crate::device_runtime::HostHealthListener as HealthListener;

struct HostState {
    generation: u64,
    stopped: bool,
    /// An `interrupt` fenced and killed the hub, and the full `stop` that ends the rest has not run.
    interrupted: bool,
    /// Stops still ending the agent daemon. A new start waits them out, so it can never reuse a
    /// daemon that is about to end or publish a `hub.json` that the stop then deletes.
    stopping: usize,
    sdk_env: HashMap<String, String>,
    ios_available: bool,
    node_path: Option<String>,
    hub: Option<Arc<HubProc>>,
    pending: Option<PendingHub>,
    agent: Option<AgentDeviceReady>,
    agent_port: Option<u16>,
    restart_delay_ms: u64,
}

struct Inner {
    deps: Arc<dyn LocalDeviceHostDeps>,
    state: Mutex<HostState>,
    /// Signalled when `stopping` reaches zero.
    stopped: Condvar,
    start_lock: Mutex<()>,
    /// Apart from `state`, so a listener may ask the host anything.
    health_listeners: Mutex<Vec<HealthListener>>,
}

/// The real local device host: supervises `expo-device-hub`, starts the agent-device daemon in
/// HTTP mode, fences starts against stop, and backs off hub restarts.
#[derive(Clone)]
pub struct LocalDeviceHost {
    inner: Arc<Inner>,
}

impl LocalDeviceHost {
    pub fn new(deps: Arc<dyn LocalDeviceHostDeps>) -> Self {
        let env = deps.env().clone();
        Self {
            inner: Arc::new(Inner {
                deps,
                state: Mutex::new(HostState {
                    generation: 0,
                    stopped: false,
                    interrupted: false,
                    stopping: 0,
                    sdk_env: env,
                    ios_available: false,
                    node_path: None,
                    hub: None,
                    pending: None,
                    agent: None,
                    agent_port: None,
                    restart_delay_ms: 0,
                }),
                stopped: Condvar::new(),
                start_lock: Mutex::new(()),
                health_listeners: Mutex::new(Vec::new()),
            }),
        }
    }

    pub fn id(&self) -> &'static str {
        crate::shared::LOCAL_DEVICE_HOST_ID
    }

    pub fn hub_installed(&self) -> bool {
        is_tool_installed(self.inner.deps.base_dir(), DEVICE_HUB)
    }

    pub fn agent_installed(&self) -> bool {
        is_tool_installed(self.inner.deps.base_dir(), AGENT_DEVICE)
    }

    pub fn on_health(&self, listener: impl FnMut(&str, Option<&str>) + Send + 'static) {
        if let Ok(mut listeners) = self.inner.health_listeners.lock() {
            listeners.push(Box::new(listener));
        }
    }

    fn is_current(&self, started_in: u64) -> bool {
        self.inner.state.lock().map(|st| !st.stopped && st.generation == started_in).unwrap_or(false)
    }

    fn assert_current(&self, started_in: u64) -> Result<(), HostPortError> {
        if self.is_current(started_in) {
            Ok(())
        } else {
            Err(HostPortError::Failed("starting the device hub after it stopped".to_string()))
        }
    }

    fn without_empty_path_entries(env: &HashMap<String, String>) -> HashMap<String, String> {
        let mut out = env.clone();
        if let Some(path) = env.get("PATH") {
            out.insert("PATH".to_string(), prepend_path_entries(&[], Some(path.as_str())));
        }
        out
    }

    /// What host commands run with: the SDK and Node on PATH, then the command's own variables.
    fn command_env_with(&self, extra: &HashMap<String, String>) -> HashMap<String, String> {
        let Ok(st) = self.inner.state.lock() else {
            return HashMap::new();
        };
        let mut merged = st.sdk_env.clone();
        merged.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
        match &st.node_path {
            Some(node) => device_node_environment(&merged, Path::new(node)),
            None => Self::without_empty_path_entries(&merged),
        }
    }

    /// What Aiden's own Node helpers run with: plain output, and `extra` last.
    fn node_env_with(&self, extra: &HashMap<String, String>) -> HashMap<String, String> {
        let mut env = self.command_env_with(&HashMap::new());
        env.insert("FORCE_COLOR".to_string(), "0".to_string());
        env.insert("NO_COLOR".to_string(), "1".to_string());
        env.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
        env
    }

    fn node_env(&self) -> HashMap<String, String> {
        self.node_env_with(&HashMap::new())
    }

    fn agent_env(&self) -> HashMap<String, String> {
        let extra = HashMap::from([
            (
                "AGENT_DEVICE_STATE_DIR".to_string(),
                self.inner.deps.base_dir().join("agent-state").to_string_lossy().to_string(),
            ),
            ("AGENT_DEVICE_DAEMON_SERVER_MODE".to_string(), "http".to_string()),
            ("AGENT_DEVICE_DAEMON_IDLE_TIMEOUT_MS".to_string(), "0".to_string()),
            ("AGENT_DEVICE_NO_UPDATE_NOTIFIER".to_string(), "1".to_string()),
        ]);
        self.node_env_with(&extra)
    }

    /// The environment host commands run with (`ready.env` in TypeScript).
    pub fn command_env(&self) -> HashMap<String, String> {
        self.command_env_with(&HashMap::new())
    }

    pub fn run(&self, command: &str, args: &[String], timeout_ms: Option<u64>) -> Result<DeviceCommandResult, String> {
        self.run_with(command, args, &DeviceCommandOptions { timeout_ms, stdin: None, env: None })
    }

    pub fn run_with(
        &self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        let extra = options.env.clone().unwrap_or_default();
        let env = self.command_env_with(&extra);
        let timeout = options.timeout_ms.unwrap_or(DEFAULT_RUN_TIMEOUT_MS);
        self.inner.deps.run_command(
            command,
            args,
            &DeviceCommandOptions { timeout_ms: Some(timeout), stdin: options.stdin.clone(), env: Some(env) },
        )
    }

    pub fn current(&self) -> Option<HostReady> {
        let st = self.inner.state.lock().ok()?;
        let hub = st.hub.as_ref()?;
        if hub.exited() {
            return None;
        }
        Some(HostReady {
            node_path: st.node_path.clone().unwrap_or_default(),
            hub_origin: hub.origin.clone(),
            helpers: hub.helpers.clone(),
        })
    }

    pub fn platform_availability(&self, platform: DevicePlatform) -> DevicePlatformAvailability {
        let deps = Arc::clone(&self.inner.deps);
        if deps.platform() != "darwin" {
            return DevicePlatformAvailability {
                platform,
                available: false,
                reason: Some(match platform {
                    DevicePlatform::Ios => "iOS Simulators need macOS with Xcode.".to_string(),
                    DevicePlatform::Android => "Android Emulators in Aiden need macOS.".to_string(),
                }),
            };
        }
        match platform {
            DevicePlatform::Android => {
                let sdk = find_android_sdk(deps.env(), |path| deps.path_exists(path), |path| deps.real_path(path));
                let java =
                    sdk.root.as_ref().and_then(|_| find_android_studio_java(deps.env(), |path| deps.path_exists(path)));
                {
                    let env = android_sdk_env(deps.env(), sdk.root.as_deref(), java.as_deref());
                    if let Ok(mut st) = self.inner.state.lock() {
                        st.sdk_env = env;
                    }
                }
                let reason = android_unavailable_reason(&sdk);
                DevicePlatformAvailability { platform, available: reason.is_none(), reason }
            }
            DevicePlatform::Ios => {
                if self.inner.state.lock().map(|st| st.ios_available).unwrap_or(false) {
                    return DevicePlatformAvailability { platform, available: true, reason: None };
                }
                let result = self.run("xcrun", &["simctl".to_string(), "help".to_string()], Some(15_000));
                let command_result = match result {
                    Ok(result) => result,
                    Err(stderr) => DeviceCommandResult { stdout: String::new(), stderr, code: 127 },
                };
                let reason = xcode_unavailable_reason(&command_result);
                if let Ok(mut st) = self.inner.state.lock() {
                    st.ios_available = reason.is_none();
                }
                DevicePlatformAvailability { platform, available: reason.is_none(), reason }
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn install(
        &self,
        spec: ToolSpec,
        on_phase: Option<&mut dyn FnMut(DeviceHostStatus, Option<&str>)>,
        allow_install: bool,
    ) -> Result<PathBuf, HostPortError> {
        if is_tool_installed(self.inner.deps.base_dir(), spec) {
            return Ok(device_tool_paths(self.inner.deps.base_dir(), spec).entry_path);
        }
        if !allow_install {
            return Err(HostPortError::ToolsMissing(spec.name.to_string()));
        }
        if let Some(on_phase) = on_phase {
            on_phase(DeviceHostStatus::Installing, Some(&format!("{}@{}", spec.name, spec.version)));
        }
        let npm = self
            .inner
            .deps
            .resolve_npm_runner()
            .ok_or_else(|| HostPortError::Unavailable(NPM_REQUIRED_REASON.to_string()))?;
        ensure_tool(self.inner.deps.base_dir(), spec, npm.as_ref()).map_err(|e| HostPortError::Failed(e.to_string()))
    }

    fn reap_stale_hub(&self) {
        let hub_state_path = self.inner.deps.base_dir().join("hub.json");
        let text = fs::read_to_string(&hub_state_path).unwrap_or_default();
        let state: Option<serde_json::Value> = serde_json::from_str(&text).ok();
        if let Some(state) = state {
            let pid = state.get("pid").and_then(serde_json::Value::as_u64).and_then(|p| u32::try_from(p).ok());
            let entry_path = state.get("entryPath").and_then(serde_json::Value::as_str).map(str::to_string);
            let port = state.get("port").is_some_and(serde_json::Value::is_i64);
            // An empty entry path would match every process.
            if let (Some(pid), Some(entry_path), true) = (pid, entry_path.filter(|path| !path.is_empty()), port)
                && self.inner.deps.is_process_alive(pid)
            {
                let options = DeviceCommandOptions {
                    timeout_ms: Some(5_000),
                    stdin: None,
                    env: Some(self.inner.deps.env().clone()),
                };
                let args = vec!["-o".to_string(), "command=".to_string(), "-p".to_string(), pid.to_string()];
                if let Ok(result) = self.inner.deps.run_command("ps", &args, &options)
                    && result.code == 0
                    && result.stdout.contains(&entry_path)
                {
                    self.inner.deps.kill(pid, "SIGTERM");
                }
            }
        }
        drop(fs::remove_file(hub_state_path));
    }

    fn wait_for_hub(
        &self,
        tracked: &TrackedChild,
        origin: &str,
        signal: &AbortSignal,
        started_in: u64,
    ) -> Result<(), HostPortError> {
        let deadline = self.inner.deps.now_ms() + i64::try_from(HUB_READY_TIMEOUT_MS).unwrap_or(i64::MAX);
        while self.inner.deps.now_ms() < deadline {
            if signal.is_aborted() {
                return Err(HostPortError::Failed("starting the device hub after it stopped".to_string()));
            }
            if tracked.child.startup_error().is_some() {
                return Err(HostPortError::Failed("starting the device hub".to_string()));
            }
            if tracked.child.exit_code().is_some() || tracked.child.signal_code().is_some() {
                return Err(HostPortError::Failed("starting the device hub".to_string()));
            }
            let status = self.inner.deps.fetch(&format!("{origin}/readyz"), 2_000, signal).ok();
            if signal.is_aborted() {
                return Err(HostPortError::Failed("starting the device hub after it stopped".to_string()));
            }
            if status.is_some_and(|s| (200..300).contains(&s)) {
                return Ok(());
            }
            self.inner.deps.sleep(READY_POLL_MS);
            self.assert_current(started_in)?;
        }
        Err(HostPortError::Failed("waiting for the device hub to become ready".to_string()))
    }

    fn spawn_hub(&self, entry_path: &Path, node: &str, started_in: u64) -> Result<Arc<HubProc>, HostPortError> {
        self.assert_current(started_in)?;
        self.reap_stale_hub();
        self.assert_current(started_in)?;
        let port = self.inner.deps.reserve_port()?;
        self.assert_current(started_in)?;
        let origin = format!("http://127.0.0.1:{port}");
        register_loopback_port(port);
        let env = self.node_env();
        let args = vec![
            entry_path.to_string_lossy().to_string(),
            "--port".to_string(),
            port.to_string(),
            "--host".to_string(),
            "127.0.0.1".to_string(),
            "--hide-sidebar".to_string(),
            "--hide-boot-device".to_string(),
        ];
        let child = match self.inner.deps.spawn(node, &args, &env) {
            Ok(child) => child,
            Err(error) => {
                unregister_loopback_port(port);
                return Err(HostPortError::Failed(format!("starting the device hub: {}", error.message())));
            }
        };
        let tracked = Arc::new(TrackedChild::new(child, Some(port)));
        let signal = AbortSignal::new();
        match self.inner.state.lock() {
            // A stop that landed while the child was spawning had nothing to signal yet.
            Ok(mut st) if !st.stopped && st.generation == started_in => {
                st.pending = Some(PendingHub { tracked: Arc::clone(&tracked), signal: signal.clone() });
            }
            _ => {
                tracked.terminate();
                return Err(HostPortError::Failed("starting the device hub after it stopped".to_string()));
            }
        }
        let result = (|| -> Result<Arc<HubProc>, HostPortError> {
            self.wait_for_hub(&tracked, &origin, &signal, started_in)?;
            self.assert_current(started_in)?;
            if let Some(pid) = tracked.child.pid() {
                fs::create_dir_all(self.inner.deps.base_dir()).map_err(|e| HostPortError::Failed(e.to_string()))?;
                self.assert_current(started_in)?;
                let hub_state = serde_json::json!({
                    "pid": pid,
                    "port": port,
                    "entryPath": entry_path.to_string_lossy(),
                });
                fs::write(self.inner.deps.base_dir().join("hub.json"), hub_state.to_string())
                    .map_err(|e| HostPortError::Failed(e.to_string()))?;
            }
            self.assert_current(started_in)?;
            let helpers =
                find_device_host_helpers(&device_tool_paths(self.inner.deps.base_dir(), DEVICE_HUB).install_dir);
            self.assert_current(started_in)?;
            Ok(Arc::new(HubProc {
                tracked: Arc::clone(&tracked),
                origin: origin.clone(),
                entry_path: entry_path.to_path_buf(),
                started_at: self.inner.deps.now_ms(),
                helpers,
            }))
        })();
        match result {
            Ok(proc) => {
                if let Ok(mut st) = self.inner.state.lock()
                    && st.pending.as_ref().is_some_and(|p| Arc::ptr_eq(&p.tracked, &tracked))
                {
                    st.pending = None;
                }
                Ok(proc)
            }
            Err(error) => {
                if let Ok(mut st) = self.inner.state.lock()
                    && st.pending.as_ref().is_some_and(|p| Arc::ptr_eq(&p.tracked, &tracked))
                {
                    st.pending = None;
                }
                tracked.terminate();
                drop(fs::remove_file(self.inner.deps.base_dir().join("hub.json")));
                Err(error)
            }
        }
    }

    fn start_hub_monitor(&self, proc: &Arc<HubProc>) {
        let inner = Arc::clone(&self.inner);
        let proc_c = Arc::clone(proc);
        let _ignored = thread::Builder::new().name("local-device-hub-exit".to_string()).spawn(move || {
            let _ignored = proc_c.tracked.child.wait_exit();
            proc_c.tracked.release_port();
            inner.supervise(proc_c);
        });
    }

    fn prepare_hub(&self, proc: Arc<HubProc>, started_in: u64) -> Result<(), HostPortError> {
        let mut st =
            self.inner.state.lock().map_err(|_| HostPortError::Failed("host state lock poisoned".to_string()))?;
        // A hub that exited a moment ago is replaced: its monitor has not cleared it yet.
        let running = st.hub.as_ref().is_some_and(|hub| !hub.exited());
        if st.stopped || st.generation != started_in || running {
            drop(st);
            proc.tracked.terminate();
            drop(fs::remove_file(self.inner.deps.base_dir().join("hub.json")));
            return Err(HostPortError::Failed("starting the device hub after it stopped".to_string()));
        }
        if let Some(pending) = &st.pending
            && Arc::ptr_eq(&pending.tracked, &proc.tracked)
        {
            st.pending = None;
        }
        st.hub = Some(Arc::clone(&proc));
        drop(st);
        self.start_hub_monitor(&proc);
        Ok(())
    }

    pub fn ensure_ready(
        &self,
        allow_install: bool,
        on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError> {
        if let Some(ready) = self.current() {
            return Ok(ready);
        }
        let poisoned = || HostPortError::Failed("host state lock poisoned".to_string());
        // An explicit call after a stop opens a new lifecycle. One lock for both, so a stop that lands
        // between them is never mistaken for the old one.
        let started_in = {
            let mut st = self.inner.state.lock().map_err(|_| poisoned())?;
            st.stopped = false;
            st.generation
        };
        let _guard =
            self.inner.start_lock.lock().map_err(|_| HostPortError::Failed("host start lock poisoned".to_string()))?;
        drop(
            self.inner
                .stopped
                .wait_while(self.inner.state.lock().map_err(|_| poisoned())?, |st| st.stopping > 0)
                .map_err(|_| poisoned())?,
        );
        self.assert_current(started_in)?;
        if let Some(ready) = self.current() {
            return Ok(ready);
        }
        let ios = self.platform_availability(DevicePlatform::Ios);
        let android = self.platform_availability(DevicePlatform::Android);
        self.assert_current(started_in)?;
        if !ios.available && !android.available {
            let reason = if self.inner.deps.platform() == "darwin" {
                let mut reasons: Vec<String> = Vec::new();
                if let Some(r) = &ios.reason {
                    reasons.push(r.clone());
                }
                if let Some(r) = &android.reason {
                    reasons.push(r.clone());
                }
                reasons.join(" ")
            } else {
                ios.reason.clone().unwrap_or_default()
            };
            return Err(HostPortError::Unavailable(reason));
        }
        let node = self.inner.deps.resolve_node_path()?;
        self.assert_current(started_in)?;
        if let Ok(mut st) = self.inner.state.lock() {
            st.node_path = Some(node.clone());
        }
        let entry = self.install(DEVICE_HUB, Some(on_phase), allow_install)?;
        self.assert_current(started_in)?;
        on_phase(DeviceHostStatus::Starting, None);
        if let Ok(mut st) = self.inner.state.lock() {
            st.restart_delay_ms = 0;
        }
        let proc = self.spawn_hub(&entry, &node, started_in)?;
        self.prepare_hub(proc, started_in)?;
        self.current().ok_or_else(|| HostPortError::Failed("starting the device hub".to_string()))
    }

    fn daemon_healthy(&self, http_port: u16) -> bool {
        let signal = AbortSignal::new();
        self.inner
            .deps
            .fetch(&format!("http://127.0.0.1:{http_port}/health"), DAEMON_HEALTH_TIMEOUT_MS, &signal)
            .is_ok_and(|status| status == 200)
    }

    fn hold_agent_port(&self, port: u16) {
        let previous = self.inner.state.lock().ok().and_then(|mut st| st.agent_port.replace(port));
        if let Some(previous) = previous {
            unregister_loopback_port(previous);
        }
        register_loopback_port(port);
    }

    fn release_agent_port(&self) {
        let port = self.inner.state.lock().ok().and_then(|mut st| st.agent_port.take());
        if let Some(port) = port {
            unregister_loopback_port(port);
        }
    }

    fn start_agent_daemon(&self, node: &str, entry_path: &Path) -> Result<AgentDeviceReady, HostPortError> {
        let agent_state_dir = self.inner.deps.base_dir().join("agent-state");
        let daemon_path = agent_state_dir.join("daemon.json");
        if let Some(existing) = read_daemon_endpoint(&daemon_path)
            && self.daemon_healthy(existing.http_port)
        {
            self.hold_agent_port(existing.http_port);
            return Ok(AgentDeviceReady {
                base_url: format!("http://127.0.0.1:{}", existing.http_port),
                token: existing.token,
                entry_path: entry_path.to_string_lossy().to_string(),
            });
        }
        drop(fs::remove_file(&daemon_path));
        fs::create_dir_all(&agent_state_dir).map_err(|e| HostPortError::Failed(e.to_string()))?;
        let launch_deps = Arc::clone(&self.inner.deps);
        let launch_node = node.to_string();
        let launch_entry = entry_path.to_string_lossy().to_string();
        let options = DeviceCommandOptions {
            timeout_ms: Some(DAEMON_READY_TIMEOUT_MS),
            stdin: None,
            env: Some(self.agent_env()),
        };
        let launch_args = vec![launch_entry, "devices".to_string(), "--json".to_string()];
        let launch = thread::Builder::new().name("local-agent-launch".to_string()).spawn(move || {
            drop(launch_deps.run_command(&launch_node, &launch_args, &options));
        });
        let started = || {
            let endpoint = read_daemon_endpoint(&daemon_path)?;
            self.hold_agent_port(endpoint.http_port);
            Some(AgentDeviceReady {
                base_url: format!("http://127.0.0.1:{}", endpoint.http_port),
                token: endpoint.token,
                entry_path: entry_path.to_string_lossy().to_string(),
            })
        };
        let deadline = self.inner.deps.now_ms() + i64::try_from(DAEMON_READY_TIMEOUT_MS).unwrap_or(i64::MAX);
        while self.inner.deps.now_ms() < deadline {
            if let Some(ready) = started() {
                return Ok(ready);
            }
            self.inner.deps.sleep(READY_POLL_MS);
        }
        if let Ok(handle) = launch {
            drop(handle.join());
        }
        // The launch may have started the daemon as the time ran out; failing now would leave it running.
        started().ok_or_else(|| HostPortError::Failed("starting agent-device".to_string()))
    }

    pub fn ensure_agent_ready(
        &self,
        allow_install: bool,
        on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<AgentDeviceReady, HostPortError> {
        let started_in = self
            .inner
            .state
            .lock()
            .map_err(|_| HostPortError::Failed("host state lock poisoned".to_string()))?
            .generation;
        self.ensure_ready(allow_install, on_phase)?;
        self.assert_current(started_in)?;
        if let Some(agent) = self.inner.state.lock().ok().and_then(|st| st.agent.clone()) {
            return Ok(agent);
        }
        let _guard =
            self.inner.start_lock.lock().map_err(|_| HostPortError::Failed("host start lock poisoned".to_string()))?;
        self.assert_current(started_in)?;
        if let Some(agent) = self.inner.state.lock().ok().and_then(|st| st.agent.clone()) {
            return Ok(agent);
        }
        let entry_path = self.install(AGENT_DEVICE, Some(on_phase), allow_install)?;
        self.assert_current(started_in)?;
        on_phase(DeviceHostStatus::Starting, None);
        let node = self
            .inner
            .state
            .lock()
            .ok()
            .and_then(|st| st.node_path.clone())
            .ok_or_else(|| HostPortError::Failed("starting agent-device".to_string()))?;
        let agent = self.start_agent_daemon(&node, &entry_path)?;
        // Recorded before the check, so whichever stop comes first or last ends this daemon.
        let ready_now = self.inner.state.lock().is_ok_and(|mut st| {
            st.agent = Some(agent.clone());
            !st.stopped && st.generation == started_in && st.hub.as_ref().is_some_and(|hub| !hub.exited())
        });
        if !ready_now {
            // The hub stopped while the daemon started; never leave the daemon and its token behind.
            self.stop_agent();
            return Err(HostPortError::Failed("starting agent-device".to_string()));
        }
        Ok(agent)
    }

    pub(crate) fn terminate_recorded_daemon(&self) {
        let daemon_path = self.inner.deps.base_dir().join("agent-state").join("daemon.json");
        let text = fs::read_to_string(&daemon_path).unwrap_or_default();
        let Some((pid, Some(started))) = parse_daemon_process(&text) else {
            return;
        };
        if started.is_empty() || !self.inner.deps.is_process_alive(pid) {
            return;
        }
        if self.inner.deps.read_process_field(pid, "lstart").as_deref() != Some(started.as_str()) {
            return;
        }
        let tools_dir = self.inner.deps.base_dir().join("tools").join(AGENT_DEVICE.name);
        let real_tools = self.inner.deps.real_path(&tools_dir);
        let dirs: Vec<PathBuf> = [Some(tools_dir), real_tools].into_iter().flatten().collect();
        let Some(command) = self.inner.deps.read_process_field(pid, "command") else {
            return;
        };
        if !is_installed_daemon_command(&command, &dirs) {
            return;
        }
        self.inner.deps.kill(pid, "SIGTERM");
    }

    pub fn stop_agent(&self) {
        let endpoint = self.inner.state.lock().ok().and_then(|mut st| st.agent.take());
        self.release_agent_port();
        let daemon_path = self.inner.deps.base_dir().join("agent-state").join("daemon.json");
        let entry_path = match endpoint.as_ref().map(|e| e.entry_path.clone()).filter(|p| !p.is_empty()) {
            Some(entry) => entry,
            None => {
                if !daemon_path.exists() || !self.agent_installed() {
                    return;
                }
                device_tool_paths(self.inner.deps.base_dir(), AGENT_DEVICE).entry_path.to_string_lossy().to_string()
            }
        };
        let node = self
            .inner
            .state
            .lock()
            .ok()
            .and_then(|st| st.node_path.clone())
            .or_else(|| self.inner.deps.resolve_node_path().ok());
        let mut stopped_by_helper = false;
        if let Some(node) = node {
            if let Ok(mut st) = self.inner.state.lock() {
                st.node_path = Some(node.clone());
            }
            let args = vec![
                entry_path,
                "daemon".to_string(),
                "stop".to_string(),
                "--state-dir".to_string(),
                self.inner.deps.base_dir().join("agent-state").to_string_lossy().to_string(),
            ];
            let options = DeviceCommandOptions {
                timeout_ms: Some(DAEMON_STOP_TIMEOUT_MS),
                stdin: None,
                env: Some(self.agent_env()),
            };
            stopped_by_helper =
                self.inner.deps.run_command(&node, &args, &options).is_ok_and(|result| result.code == 0);
        }
        if !stopped_by_helper {
            self.terminate_recorded_daemon();
        }
    }

    /// Refuses the start that is running and signals the hub, without waiting for anything. The agent
    /// daemon and the files are left to [`Self::stop`].
    pub fn interrupt(&self) {
        let (running, starting) = {
            let Ok(mut st) = self.inner.state.lock() else {
                return;
            };
            if st.stopped {
                return;
            }
            st.interrupted = true;
            Self::fence(&mut st)
        };
        Self::end_hubs(running, starting);
    }

    fn fence(st: &mut HostState) -> (Option<Arc<HubProc>>, Option<PendingHub>) {
        st.generation += 1;
        st.stopped = true;
        (st.hub.take(), st.pending.take())
    }

    fn end_hubs(running: Option<Arc<HubProc>>, starting: Option<PendingHub>) {
        if let Some(starting) = starting {
            starting.signal.abort();
            starting.tracked.terminate();
        }
        if let Some(running) = running {
            running.tracked.terminate();
        }
    }

    /// Ends the hub, the agent daemon and their records. A second call waits for the first.
    pub fn stop(&self) {
        let (running, starting) = {
            let Ok(mut st) = self.inner.state.lock() else {
                return;
            };
            if st.stopped && !st.interrupted {
                drop(self.inner.stopped.wait_while(st, |st| st.stopping > 0));
                return;
            }
            st.interrupted = false;
            st.stopping += 1;
            Self::fence(&mut st)
        };
        Self::end_hubs(running, starting);
        self.stop_agent();
        drop(fs::remove_file(self.inner.deps.base_dir().join("hub.json")));
        if let Ok(mut st) = self.inner.state.lock() {
            st.stopping -= 1;
        }
        self.inner.stopped.notify_all();
    }

    pub fn install_tool(&self, tool: &str) -> Result<(), HostPortError> {
        let spec = if tool == "hub" { DEVICE_HUB } else { AGENT_DEVICE };
        let _guard =
            self.inner.start_lock.lock().map_err(|_| HostPortError::Failed("host start lock poisoned".to_string()))?;
        self.install(spec, None, true).map(|_| ())
    }
}

impl Inner {
    /// Never called with a host lock held: a listener may ask the host anything.
    fn emit_health(&self, health: &str, detail: Option<&str>) {
        if let Ok(mut listeners) = self.health_listeners.lock() {
            for listener in listeners.iter_mut() {
                listener(health, detail);
            }
        }
    }

    fn supervise(self: &Arc<Self>, exited: Arc<HubProc>) {
        let (started_in, delay) = {
            let Ok(mut st) = self.state.lock() else {
                return;
            };
            if st.stopped || st.hub.as_ref().is_none_or(|hub| !Arc::ptr_eq(hub, &exited)) {
                return;
            }
            // agent-device drives simulators directly, so it survives a hub restart.
            st.hub = None;
            let uptime = u64::try_from(self.deps.now_ms() - exited.started_at).unwrap_or(0);
            st.restart_delay_ms = next_hub_restart_delay(st.restart_delay_ms, uptime);
            (st.generation, st.restart_delay_ms)
        };
        self.emit_health("restarting", None);
        if delay > 0 {
            self.deps.sleep(delay);
        }
        let host = LocalDeviceHost { inner: Arc::clone(self) };
        let wanted =
            || self.state.lock().is_ok_and(|st| !st.stopped && st.generation == started_in && st.hub.is_none());
        if !wanted() {
            return;
        }
        let restarted = {
            let Ok(_guard) = self.start_lock.lock() else {
                return;
            };
            if !wanted() {
                return;
            }
            let node = self.state.lock().ok().and_then(|st| st.node_path.clone()).unwrap_or_default();
            host.spawn_hub(&exited.entry_path, &node, started_in)
                .and_then(|replacement| host.prepare_hub(replacement, started_in))
        };
        // After the start lock: a listener that waits for a job which is starting the hub must not
        // hold the lock that job needs.
        match restarted {
            Ok(()) => self.emit_health("ready", None),
            Err(error) if host.is_current(started_in) => self.emit_health("failed", Some(&error.message())),
            Err(_) => {}
        }
    }
}

/// Whether Aiden owns `port` right now (hub, agent daemon or stream proxy).
pub fn is_device_loopback_port(port: u16) -> bool {
    crate::device_hub_proxy::is_proxy_loopback_port(port)
}

/// `findDeviceHostHelpers(hubInstallDir)`: the serve-sim helpers inside the hub install.
pub fn find_device_host_helpers(hub_install_dir: &Path) -> DeviceHostHelpers {
    let dist = hub_install_dir.join("node_modules").join(DEVICE_HUB.name).join("vendor").join("serve-sim").join("dist");
    let ax = dist.join("simax").join("serve-sim-ax-settings");
    let cli = dist.join("serve-sim.js");
    DeviceHostHelpers {
        ax_settings: ax.exists().then(|| ax.to_string_lossy().to_string()),
        serve_sim_cli: cli.exists().then(|| cli.to_string_lossy().to_string()),
    }
}

struct DaemonEndpoint {
    http_port: u16,
    token: String,
}

fn read_daemon_endpoint(path: &Path) -> Option<DaemonEndpoint> {
    let text = fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let http_port = value.get("httpPort")?.as_u64().and_then(|p| u16::try_from(p).ok())?;
    let token = value.get("token")?.as_str().filter(|t| !t.is_empty())?.to_string();
    Some(DaemonEndpoint { http_port, token })
}

// ---------------------------------------------------------------------------
// Production local host dependencies
// ---------------------------------------------------------------------------

struct SystemHostChild {
    child: Mutex<Child>,
}

impl HostChild for SystemHostChild {
    fn pid(&self) -> Option<u32> {
        self.child.lock().ok().map(|child| child.id())
    }
    fn startup_error(&self) -> Option<String> {
        None
    }
    fn exit_code(&self) -> Option<i32> {
        let mut child = self.child.lock().ok()?;
        let status = child.try_wait().ok()??;
        Some(status.code().unwrap_or(1))
    }
    fn signal_code(&self) -> Option<String> {
        let mut child = self.child.lock().ok()?;
        let status = child.try_wait().ok()??;
        status.code().is_none().then(|| "SIGTERM".to_string())
    }
    fn kill(&self, signal: &str) -> bool {
        let Ok(mut child) = self.child.lock() else {
            return false;
        };
        // A reaped pid may belong to another process by now.
        if !matches!(child.try_wait(), Ok(None)) {
            return false;
        }
        signal_pid_number(child.id(), signal)
    }
    fn wait_exit(&self) -> (Option<i32>, Option<String>) {
        loop {
            if let Ok(mut child) = self.child.lock() {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        return (status.code(), status.code().is_none().then(|| "SIGTERM".to_string()));
                    }
                    Ok(None) => {}
                    Err(_) => return (Some(1), None),
                }
            }
            wait_ms(CHILD_EXIT_POLL_MS);
        }
    }
}

struct ToolchainResolveDeps<'a> {
    env: &'a HashMap<String, String>,
}

impl ExecutableResolutionDeps for ToolchainResolveDeps<'_> {
    fn env(&self) -> &HashMap<String, String> {
        self.env
    }
    fn is_executable(&mut self, path: &str) -> bool {
        is_executable_file(Path::new(path))
    }
    fn login_shell_lookup(&mut self, shell: &str, name: &str) -> Result<Option<String>, String> {
        Ok(default_login_shell_lookup(shell, name, self.env))
    }
}

struct SystemNpmRunner {
    path: PathBuf,
    env: HashMap<String, String>,
}

impl NpmRunner for SystemNpmRunner {
    fn run(&self, args: &[String], timeout_ms: u64) -> Result<NpmResult, String> {
        run_npm_process(&self.path, args, &self.env, timeout_ms)
    }
}

fn signal_string(signal: &str) -> rustix::process::Signal {
    match signal {
        "SIGKILL" => rustix::process::Signal::KILL,
        "SIGINT" => rustix::process::Signal::INT,
        _ => rustix::process::Signal::TERM,
    }
}

fn signal_pid_number(pid: u32, signal: &str) -> bool {
    i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .is_some_and(|pid| rustix::process::kill_process(pid, signal_string(signal)).is_ok())
}

/// Production dependencies: real processes, the loopback network, and the wall clock.
pub struct SystemLocalDeviceHostDeps {
    pub base_dir: PathBuf,
    pub platform: String,
    pub env: HashMap<String, String>,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl LocalDeviceHostDeps for SystemLocalDeviceHostDeps {
    fn base_dir(&self) -> &Path {
        &self.base_dir
    }
    fn platform(&self) -> &str {
        &self.platform
    }
    fn env(&self) -> &HashMap<String, String> {
        &self.env
    }
    fn path_exists(&self, file: &Path) -> bool {
        file.exists()
    }
    fn real_path(&self, file: &Path) -> Option<PathBuf> {
        fs::canonicalize(file).ok()
    }
    fn resolve_node_path(&self) -> Result<String, HostPortError> {
        let mut deps = ToolchainResolveDeps { env: &self.env };
        resolve_device_node(&mut deps).ok_or_else(|| HostPortError::Failed(NODE_REQUIRED_REASON.to_string()))
    }
    fn resolve_npm_runner(&self) -> Option<Arc<dyn NpmRunner>> {
        let mut deps = ToolchainResolveDeps { env: &self.env };
        let npm = resolve_npm(&mut deps)?;
        Some(Arc::new(SystemNpmRunner { path: PathBuf::from(npm), env: self.env.clone() }))
    }
    fn spawn(
        &self,
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
    ) -> Result<Arc<dyn HostChild>, HostPortError> {
        let mut cmd = Command::new(command);
        cmd.args(args);
        cmd.env_clear();
        cmd.envs(env);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let child = cmd.spawn_locked().map_err(|e| HostPortError::Failed(e.to_string()))?;
        Ok(Arc::new(SystemHostChild { child: Mutex::new(child) }))
    }
    fn run_command(
        &self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        run_child_command(command, args, options)
    }
    fn reserve_port(&self) -> Result<u16, HostPortError> {
        let listener = aiden_core::spawn_lock::with_spawn_lock(|| std::net::TcpListener::bind("127.0.0.1:0"))
            .map_err(|e| HostPortError::Failed(e.to_string()))?;
        let port = listener.local_addr().map_err(|e| HostPortError::Failed(e.to_string()))?.port();
        drop(listener);
        Ok(port)
    }
    fn fetch(&self, url: &str, timeout_ms: u64, signal: &AbortSignal) -> Result<u16, String> {
        let parsed = url::Url::parse(url).map_err(|e| e.to_string())?;
        let host = parsed.host_str().ok_or_else(|| "missing host".to_string())?;
        if parsed.scheme() != "http" || !matches!(host, "127.0.0.1" | "localhost") {
            return Err("only loopback HTTP is supported".to_string());
        }
        let port = parsed.port().unwrap_or(80);
        let path = &parsed[url::Position::BeforePath..url::Position::AfterQuery];
        if signal.is_aborted() {
            return Err("aborted".to_string());
        }
        let address = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, port));
        let timeout = std::time::Duration::from_millis(timeout_ms.max(1));
        let mut stream = std::net::TcpStream::connect_timeout(&address, timeout).map_err(|e| e.to_string())?;
        let _ignored = stream.set_read_timeout(Some(timeout));
        let _ignored = stream.set_write_timeout(Some(timeout));
        let request = format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            if signal.is_aborted() {
                return Err("aborted".to_string());
            }
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    raw.extend_from_slice(&chunk[..n]);
                    if raw.windows(4).any(|w| w == b"\r\n\r\n") || raw.len() > 64 * 1024 {
                        break;
                    }
                }
                Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    if signal.is_aborted() {
                        return Err("aborted".to_string());
                    }
                    break;
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        let head = String::from_utf8_lossy(&raw);
        head.lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|status| status.parse::<u16>().ok())
            .ok_or_else(|| "invalid HTTP response".to_string())
    }
    fn sleep(&self, ms: u64) {
        wait_ms(ms);
    }
    fn now_ms(&self) -> i64 {
        (self.now_ms)()
    }
    fn is_process_alive(&self, pid: u32) -> bool {
        let Some(pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) else {
            return false;
        };
        // A process that may not be signalled is not Aiden's helper.
        rustix::process::test_kill_process(pid).is_ok()
    }
    fn kill(&self, pid: u32, signal: &str) {
        signal_pid_number(pid, signal);
    }
    fn read_process_field(&self, pid: u32, field: &str) -> Option<String> {
        let args = vec!["-p".to_string(), pid.to_string(), "-o".to_string(), format!("{field}=")];
        let options = DeviceCommandOptions {
            timeout_ms: Some(PROCESS_FIELD_TIMEOUT_MS),
            stdin: None,
            env: Some(self.env.clone()),
        };
        let result = run_ps(&args, &options)?;
        let value = result.trim().to_string();
        (!value.is_empty()).then_some(value)
    }
}

/// `/bin/ps`, bounded, and outside the quit cancellation: quit itself asks it who the daemon is.
fn run_ps(args: &[String], options: &DeviceCommandOptions) -> Option<String> {
    run_command_unless("/bin/ps", args, options, &AtomicBool::new(false), &Mutex::new(Vec::new()))
        .ok()
        .filter(|result| result.code == 0)
        .map(|result| result.stdout)
}

static COMMANDS_CANCELLED_FOR_QUIT: AtomicBool = AtomicBool::new(false);
/// Commands still running. A pid is here only until its command is reaped, so a signal sent under
/// this lock never reaches another process.
static RUNNING_COMMAND_PIDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Sends SIGTERM to every helper command still running, and refuses every helper command
/// started afterwards. Returns how many running commands were signalled.
pub fn terminate_running_device_commands() -> usize {
    COMMANDS_CANCELLED_FOR_QUIT.store(true, Ordering::SeqCst);
    let pids = RUNNING_COMMAND_PIDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for pid in pids.iter() {
        signal_pid_number(*pid, "SIGTERM");
    }
    pids.len()
}

/// Clears the quit cancellation so one test's cleanup cannot refuse another test's commands.
pub fn reset_device_command_cancellation_for_tests() {
    COMMANDS_CANCELLED_FOR_QUIT.store(false, Ordering::SeqCst);
}

/// Keeps reading a child's pipe into a bounded tail; the receiver hears when it reached its end.
fn drain_output(mut pipe: impl Read + Send + 'static) -> (Arc<Mutex<Vec<u8>>>, std::sync::mpsc::Receiver<()>) {
    let output = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&output);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut chunk = [0u8; 16 * 1024];
        while let Ok(n) = pipe.read(&mut chunk) {
            if n == 0 {
                break;
            }
            if let Ok(mut bytes) = sink.lock() {
                bytes.extend_from_slice(&chunk[..n]);
                let excess = bytes.len().saturating_sub(OUTPUT_LIMIT);
                bytes.drain(..excess);
            }
        }
        let _ignored = done_tx.send(());
    });
    (output, done_rx)
}

/// What a command wrote to one pipe, and the signal that the pipe closed.
type PipedOutput = (Arc<Mutex<Vec<u8>>>, std::sync::mpsc::Receiver<()>);

/// Runs a child command with a timeout, bounded output tails, and quit-time cancellation.
pub fn run_child_command(
    command: &str,
    args: &[String],
    options: &DeviceCommandOptions,
) -> Result<DeviceCommandResult, String> {
    run_command_unless(command, args, options, &COMMANDS_CANCELLED_FOR_QUIT, &RUNNING_COMMAND_PIDS)
}

fn run_command_unless(
    command: &str,
    args: &[String],
    options: &DeviceCommandOptions,
    cancelled: &AtomicBool,
    running: &Mutex<Vec<u32>>,
) -> Result<DeviceCommandResult, String> {
    let refused = || DeviceCommandResult {
        stdout: String::new(),
        stderr: "Aiden is quitting, so the device helper command did not start.".to_string(),
        code: 124,
    };
    let mut cmd = Command::new(command);
    cmd.args(args);
    if let Some(env) = &options.env {
        cmd.env_clear();
        cmd.envs(env);
    }
    cmd.stdin(if options.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let running = || running.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut child = {
        // Held across the spawn: quit either sees this command in the list or stops it from starting.
        let mut pids = running();
        if cancelled.load(Ordering::SeqCst) {
            return Ok(refused());
        }
        match cmd.spawn_locked() {
            Ok(child) => {
                pids.push(child.id());
                child
            }
            Err(error) => {
                return Ok(DeviceCommandResult { stdout: String::new(), stderr: error.to_string(), code: 127 });
            }
        }
    };
    if let Some(input) = options.stdin.clone()
        && let Some(mut stdin) = child.stdin.take()
    {
        // A child that never reads its input must not hold the caller past the timeout.
        thread::spawn(move || drop(stdin.write_all(input.as_bytes())));
    }
    let pid = child.id();
    let stdout = child.stdout.take().map(drain_output);
    let stderr = child.stderr.take().map(drain_output);
    let timeout = std::time::Duration::from_millis(options.timeout_ms.unwrap_or(DEFAULT_RUN_TIMEOUT_MS));
    let started = real_monotonic_now();
    let mut terminated = false;
    let mut killed = false;
    let status = loop {
        {
            // Reaped under the lock, so quit never signals a pid that is already someone else's.
            let mut pids = running();
            match child.try_wait() {
                Ok(None) => {}
                ended => {
                    pids.retain(|p| *p != pid);
                    break ended.map_err(|error| error.to_string())?;
                }
            }
        }
        let elapsed = started.elapsed();
        if elapsed >= timeout && !terminated {
            terminated = true;
            signal_pid_number(pid, "SIGTERM");
        } else if elapsed >= timeout + std::time::Duration::from_secs(3) && !killed {
            killed = true;
            signal_pid_number(pid, "SIGKILL");
        }
        wait_ms(if elapsed < std::time::Duration::from_millis(200) { 5 } else { 25 });
    };
    let collect = |pipe: Option<PipedOutput>| {
        pipe.map(|(bytes, done)| {
            // A daemon the command started may keep the pipe open; what it wrote itself is already here.
            let _ignored = done.recv_timeout(OUTPUT_GRACE);
            bytes.lock().map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default()
        })
        .unwrap_or_default()
    };
    Ok(DeviceCommandResult {
        stdout: collect(stdout),
        stderr: collect(stderr),
        // No code means a signal ended it: its timeout, or quit.
        code: status.and_then(|status| status.code()).unwrap_or(124),
    })
}

impl crate::device_runtime::LocalDeviceHostPort for LocalDeviceHost {
    fn platform_availability(&self, platform: DevicePlatform) -> DevicePlatformAvailability {
        LocalDeviceHost::platform_availability(self, platform)
    }
    fn hub_installed(&self) -> bool {
        LocalDeviceHost::hub_installed(self)
    }
    fn agent_installed(&self) -> bool {
        LocalDeviceHost::agent_installed(self)
    }
    fn current(&self) -> Option<HostReady> {
        LocalDeviceHost::current(self)
    }
    fn ensure_ready(
        &self,
        allow_install: bool,
        on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError> {
        LocalDeviceHost::ensure_ready(self, allow_install, on_phase)
    }
    fn ensure_agent_ready(&self, allow_install: bool) -> Result<AgentDeviceReady, HostPortError> {
        let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
        LocalDeviceHost::ensure_agent_ready(self, allow_install, &mut ignore)
    }
    fn install_tool(&self, tool: crate::shared::DeviceToolId) -> Option<Result<(), String>> {
        let name = match tool {
            crate::shared::DeviceToolId::Hub => "hub",
            crate::shared::DeviceToolId::Agent => "agent",
        };
        Some(LocalDeviceHost::install_tool(self, name).map_err(|e| e.message()))
    }
    fn run(&self, command: &str, args: &[String], timeout_ms: Option<u64>) -> Result<DeviceCommandResult, String> {
        LocalDeviceHost::run(self, command, args, timeout_ms)
    }
    fn run_with(
        &self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        LocalDeviceHost::run_with(self, command, args, options)
    }
    fn command_env(&self) -> Option<HashMap<String, String>> {
        Some(LocalDeviceHost::command_env(self))
    }
    fn stop_agent(&self) {
        LocalDeviceHost::stop_agent(self);
    }
    fn stop(&self) {
        LocalDeviceHost::stop(self);
    }
    fn interrupt(&self) {
        LocalDeviceHost::interrupt(self);
    }
    fn on_health(&self, listener: HealthListener) {
        LocalDeviceHost::on_health(self, listener);
    }
    fn running_agent_version(&self) -> Option<String> {
        self.inner
            .state
            .lock()
            .ok()
            .and_then(|st| st.agent.as_ref().map(|_| crate::device_toolchain::AGENT_DEVICE.version.to_string()))
    }
}
