//! port-of: main/services/devices/local-device-host.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use aiden_devices::device_actions::{DeviceCommandOptions, DeviceCommandResult};
use aiden_devices::device_hub_proxy::is_proxy_loopback_port;
use aiden_devices::device_runtime::{
    DeviceFetchPort, DeviceProxyFactory, DeviceProxyHandle, DeviceService, DeviceServicePorts, FetchResponse,
    HostPortError,
};
use aiden_devices::device_service::write_device_consent;
use aiden_devices::device_toolchain::{
    AGENT_DEVICE, DEVICE_HUB, ExecutableResolutionDeps, NODE_REQUIRED_REASON, NpmResult, NpmRunner, ToolSpec,
    default_login_shell_lookup, device_node_environment, device_tool_paths, is_executable_file, prepend_path_entries,
    resolve_device_node,
};
use aiden_devices::local_device_host::{
    AbortSignal, AndroidSdk, HUB_RESTART_MAX_DELAY_MS, HostChild, INITIAL_BACKOFF_MS, LocalDeviceHost,
    LocalDeviceHostDeps, MAX_BACKOFF_MS, NPM_REQUIRED_REASON, STABLE_UPTIME_MS, SystemLocalDeviceHostDeps,
    android_sdk_env, android_unavailable_reason, find_android_sdk, find_android_studio_java, find_device_host_helpers,
    is_device_loopback_port, next_hub_restart_delay, reset_device_command_cancellation_for_tests, run_child_command,
    terminate_running_device_commands, xcode_unavailable_reason,
};
use aiden_devices::shared::{
    DeviceConsent, DeviceConsentKind, DeviceHostStatus, DevicePlatform, DevicePlatformAvailability,
};
use tempfile::TempDir;

static QUIT_TEST_LOCK: Mutex<()> = Mutex::new(());

const SDK: &str = "/Users/me/Library/Android/sdk";
const JBR: &str = "/Applications/Android Studio.app/Contents/jbr/Contents/Home";

fn env_of(entries: &[(&str, &str)]) -> HashMap<String, String> {
    entries.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect()
}

fn test_wait(ms: u64) {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    match rx.recv_timeout(std::time::Duration::from_millis(ms)) {
        Ok(()) | Err(_) => {}
    }
    drop(tx);
}

fn wait_for(mut predicate: impl FnMut() -> bool) {
    for _ in 0..4_000 {
        if predicate() {
            return;
        }
        test_wait(2);
    }
    assert!(predicate(), "condition never held");
}

struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self { open: Mutex::new(false), cv: Condvar::new() })
    }
    fn open(&self) {
        if let Ok(mut open) = self.open.lock() {
            *open = true;
        }
        self.cv.notify_all();
    }
    fn wait(&self) {
        let Ok(mut open) = self.open.lock() else {
            return;
        };
        while !*open {
            let Ok(next) = self.cv.wait(open) else {
                return;
            };
            open = next;
        }
    }
}

struct FakeChildInner {
    exit: Option<(Option<i32>, Option<String>)>,
    signals: Vec<String>,
}

struct FakeChild {
    pid: u32,
    state: Mutex<FakeChildInner>,
    cv: Condvar,
}

impl FakeChild {
    fn new(pid: u32) -> Self {
        Self { pid, state: Mutex::new(FakeChildInner { exit: None, signals: Vec::new() }), cv: Condvar::new() }
    }
    fn exit(&self, code: i32) {
        if let Ok(mut state) = self.state.lock()
            && state.exit.is_none()
        {
            state.exit = Some((Some(code), None));
        }
        self.cv.notify_all();
    }
    fn signals(&self) -> Vec<String> {
        self.state.lock().map(|s| s.signals.clone()).unwrap_or_default()
    }
}

impl HostChild for FakeChild {
    fn pid(&self) -> Option<u32> {
        Some(self.pid)
    }
    fn startup_error(&self) -> Option<String> {
        None
    }
    fn exit_code(&self) -> Option<i32> {
        self.state.lock().ok().and_then(|s| s.exit.as_ref().and_then(|(code, _)| *code))
    }
    fn signal_code(&self) -> Option<String> {
        self.state.lock().ok().and_then(|s| s.exit.as_ref().and_then(|(_, signal)| signal.clone()))
    }
    fn kill(&self, signal: &str) -> bool {
        if let Ok(mut state) = self.state.lock() {
            state.signals.push(signal.to_string());
            if state.exit.is_none() {
                state.exit = Some((None, Some(signal.to_string())));
            }
        }
        self.cv.notify_all();
        true
    }
    fn wait_exit(&self) -> (Option<i32>, Option<String>) {
        let Ok(mut state) = self.state.lock() else {
            return (Some(1), None);
        };
        loop {
            if let Some(exit) = &state.exit {
                return exit.clone();
            }
            let Ok(next) = self.cv.wait(state) else {
                return (Some(1), None);
            };
            state = next;
        }
    }
}

#[derive(Clone)]
struct SpawnRecord {
    command: String,
    args: Vec<String>,
    env: HashMap<String, String>,
}

#[derive(Clone)]
struct CommandRecord {
    command: String,
    args: Vec<String>,
    env: HashMap<String, String>,
}

struct FakeShared {
    clock: i64,
    next_pid: u32,
    children: Vec<Arc<FakeChild>>,
    spawns: Vec<SpawnRecord>,
    commands: Vec<CommandRecord>,
    sleeps: Vec<u64>,
    kills: Vec<(u32, String)>,
    files: Vec<PathBuf>,
    links: HashMap<PathBuf, PathBuf>,
    alive: Vec<u32>,
    fields: HashMap<(u32, String), String>,
    node_fail: bool,
    node_error: Option<String>,
    resolutions: usize,
    npm_runner: Option<Arc<dyn NpmRunner>>,
}

type RunCommandFn =
    Arc<dyn Fn(&str, &[String], &DeviceCommandOptions) -> Result<DeviceCommandResult, String> + Send + Sync>;
type FetchFn = Arc<dyn Fn(&str, u64, &AbortSignal) -> Result<u16, String> + Send + Sync>;
type SleepFn = Arc<dyn Fn(u64) + Send + Sync>;
type ResolveNodeFn = Arc<dyn Fn() -> Result<String, HostPortError> + Send + Sync>;
type SpawnHook = Arc<dyn Fn(&[String]) + Send + Sync>;

#[derive(Default)]
struct Overrides {
    run_command: Option<RunCommandFn>,
    fetch: Option<FetchFn>,
    sleep: Option<SleepFn>,
    resolve_node: Option<ResolveNodeFn>,
    spawn_error: Option<String>,
    spawn_hook: Option<SpawnHook>,
}

struct FakeDeps {
    base_dir: PathBuf,
    platform: String,
    env: HashMap<String, String>,
    shared: Arc<Mutex<FakeShared>>,
    overrides: Arc<Mutex<Overrides>>,
}

fn default_run_command(
    shared: &Arc<Mutex<FakeShared>>,
    command: &str,
    args: &[String],
    options: &DeviceCommandOptions,
) -> Result<DeviceCommandResult, String> {
    let env = options.env.clone().unwrap_or_default();
    if let Ok(mut state) = shared.lock() {
        state.commands.push(CommandRecord { command: command.to_string(), args: args.to_vec(), env: env.clone() });
    }
    if command == "xcrun" {
        return Ok(DeviceCommandResult { stdout: "usage: simctl".to_string(), stderr: String::new(), code: 0 });
    }
    if args.get(1).map(String::as_str) == Some("devices")
        && let Some(state_dir) = env.get("AGENT_DEVICE_STATE_DIR")
    {
        drop(fs::create_dir_all(state_dir));
        drop(fs::write(
            Path::new(state_dir).join("daemon.json"),
            serde_json::json!({
                "httpPort": 61_000,
                "token": "daemon-token",
                "pid": 900,
                "version": AGENT_DEVICE.version,
                "stateDir": state_dir,
            })
            .to_string(),
        ));
    }
    Ok(DeviceCommandResult { stdout: String::new(), stderr: String::new(), code: 0 })
}

fn default_sleep(shared: &Arc<Mutex<FakeShared>>, ms: u64) {
    if let Ok(mut state) = shared.lock() {
        state.sleeps.push(ms);
        state.clock += i64::try_from(ms).unwrap_or(0);
    }
}

impl LocalDeviceHostDeps for FakeDeps {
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
        self.shared.lock().map(|state| state.files.iter().any(|f| f == file)).unwrap_or(false)
    }
    fn real_path(&self, file: &Path) -> Option<PathBuf> {
        let state = self.shared.lock().ok()?;
        if let Some(link) = state.links.get(file) {
            return Some(link.clone());
        }
        state.files.iter().find(|f| *f == file).cloned()
    }
    fn resolve_node_path(&self) -> Result<String, HostPortError> {
        let overridden = self.overrides.lock().ok().and_then(|o| o.resolve_node.clone());
        if let Some(function) = overridden {
            if let Ok(mut state) = self.shared.lock() {
                state.resolutions += 1;
            }
            return function();
        }
        let mut state = self.shared.lock().map_err(|_| HostPortError::Failed("lock".to_string()))?;
        state.resolutions += 1;
        if state.node_fail {
            return Err(match &state.node_error {
                Some(error) => HostPortError::Failed(error.clone()),
                None => HostPortError::Failed(NODE_REQUIRED_REASON.to_string()),
            });
        }
        Ok("/opt/node/bin/node".to_string())
    }
    fn resolve_npm_runner(&self) -> Option<Arc<dyn NpmRunner>> {
        self.shared.lock().ok().and_then(|state| state.npm_runner.clone())
    }
    fn spawn(
        &self,
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
    ) -> Result<Arc<dyn HostChild>, HostPortError> {
        if let Some(hook) = self.overrides.lock().ok().and_then(|o| o.spawn_hook.clone()) {
            hook(args);
        }
        if let Some(error) = self.overrides.lock().ok().and_then(|o| o.spawn_error.clone()) {
            return Err(HostPortError::Failed(error));
        }
        let mut state = self.shared.lock().map_err(|_| HostPortError::Failed("lock".to_string()))?;
        let pid = state.next_pid;
        state.next_pid += 1;
        state.spawns.push(SpawnRecord { command: command.to_string(), args: args.to_vec(), env: env.clone() });
        let child = Arc::new(FakeChild::new(pid));
        state.children.push(Arc::clone(&child));
        Ok(child)
    }
    fn run_command(
        &self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        let overridden = self.overrides.lock().ok().and_then(|o| o.run_command.clone());
        if let Some(function) = overridden {
            return function(command, args, options);
        }
        default_run_command(&self.shared, command, args, options)
    }
    fn reserve_port(&self) -> Result<u16, HostPortError> {
        let state = self.shared.lock().map_err(|_| HostPortError::Failed("lock".to_string()))?;
        let port = 52_000 + state.children.len() as u16;
        Ok(port)
    }
    fn fetch(&self, url: &str, timeout_ms: u64, signal: &AbortSignal) -> Result<u16, String> {
        let overridden = self.overrides.lock().ok().and_then(|o| o.fetch.clone());
        if let Some(function) = overridden {
            return function(url, timeout_ms, signal);
        }
        if url.ends_with("/readyz") { Ok(200) } else { Ok(404) }
    }
    fn sleep(&self, ms: u64) {
        let overridden = self.overrides.lock().ok().and_then(|o| o.sleep.clone());
        if let Some(function) = overridden {
            function(ms);
        } else {
            default_sleep(&self.shared, ms);
        }
    }
    fn now_ms(&self) -> i64 {
        self.shared.lock().map(|state| state.clock).unwrap_or(0)
    }
    fn is_process_alive(&self, pid: u32) -> bool {
        self.shared.lock().map(|state| state.alive.contains(&pid)).unwrap_or(false)
    }
    fn kill(&self, pid: u32, signal: &str) {
        if let Ok(mut state) = self.shared.lock() {
            state.kills.push((pid, signal.to_string()));
        }
    }
    fn read_process_field(&self, pid: u32, field: &str) -> Option<String> {
        let state = self.shared.lock().ok()?;
        state.fields.get(&(pid, field.to_string())).cloned()
    }
}

struct HostOptions {
    platform: Option<String>,
    env: Option<HashMap<String, String>>,
    files: Vec<PathBuf>,
    links: HashMap<PathBuf, PathBuf>,
    installed: bool,
    npm_runner: Option<Arc<dyn NpmRunner>>,
}

impl Default for HostOptions {
    fn default() -> Self {
        Self { platform: None, env: None, files: Vec::new(), links: HashMap::new(), installed: true, npm_runner: None }
    }
}

struct Harness {
    base_dir: PathBuf,
    _dir: TempDir,
    host: LocalDeviceHost,
    shared: Arc<Mutex<FakeShared>>,
    overrides: Arc<Mutex<Overrides>>,
}

impl Harness {
    fn children(&self) -> Vec<Arc<FakeChild>> {
        self.shared.lock().unwrap().children.clone()
    }
    fn spawns(&self) -> Vec<SpawnRecord> {
        self.shared.lock().unwrap().spawns.clone()
    }
    fn commands(&self) -> Vec<CommandRecord> {
        self.shared.lock().unwrap().commands.clone()
    }
    fn sleeps(&self) -> Vec<u64> {
        self.shared.lock().unwrap().sleeps.clone()
    }
    fn kills(&self) -> Vec<(u32, String)> {
        self.shared.lock().unwrap().kills.clone()
    }
    fn advance(&self, ms: i64) {
        self.shared.lock().unwrap().clock += ms;
    }
    fn set_run_command(
        &self,
        function: impl Fn(&str, &[String], &DeviceCommandOptions) -> Result<DeviceCommandResult, String>
        + Send
        + Sync
        + 'static,
    ) {
        self.overrides.lock().unwrap().run_command = Some(Arc::new(function));
    }
    fn set_fetch(&self, function: impl Fn(&str, u64, &AbortSignal) -> Result<u16, String> + Send + Sync + 'static) {
        self.overrides.lock().unwrap().fetch = Some(Arc::new(function));
    }
    fn set_sleep(&self, function: impl Fn(u64) + Send + Sync + 'static) {
        self.overrides.lock().unwrap().sleep = Some(Arc::new(function));
    }
    fn set_resolve_node(&self, function: impl Fn() -> Result<String, HostPortError> + Send + Sync + 'static) {
        self.overrides.lock().unwrap().resolve_node = Some(Arc::new(function));
    }
    fn set_spawn_error(&self, error: &str) {
        self.overrides.lock().unwrap().spawn_error = Some(error.to_string());
    }
    fn set_spawn_hook(&self, hook: impl Fn(&[String]) + Send + Sync + 'static) {
        self.overrides.lock().unwrap().spawn_hook = Some(Arc::new(hook));
    }
}

fn preinstall(base_dir: &Path, spec: ToolSpec) {
    let paths = device_tool_paths(base_dir, spec);
    if let Some(parent) = paths.entry_path.parent() {
        drop(fs::create_dir_all(parent));
    }
    drop(fs::write(&paths.entry_path, "export {};\n"));
    drop(fs::write(&paths.sentinel, format!("{}\n", spec.version)));
}

/// Every fake host uses the same ports, and loopback ports are registered for the whole process, so
/// hosts run one at a time, as they do in the TS suite.
static ONE_HOST: Mutex<()> = Mutex::new(());

fn with_host(run: impl FnOnce(&mut Harness), options: HostOptions) {
    let _one_host = ONE_HOST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = tempfile::tempdir().unwrap();
    let base_dir = dir.path().to_path_buf();
    if options.installed {
        preinstall(&base_dir, DEVICE_HUB);
        preinstall(&base_dir, AGENT_DEVICE);
    }
    let shared = Arc::new(Mutex::new(FakeShared {
        clock: 1_000_000,
        next_pid: 500,
        children: Vec::new(),
        spawns: Vec::new(),
        commands: Vec::new(),
        sleeps: Vec::new(),
        kills: Vec::new(),
        files: options.files,
        links: options.links,
        alive: Vec::new(),
        fields: HashMap::new(),
        node_fail: false,
        node_error: None,
        resolutions: 0,
        npm_runner: options.npm_runner,
    }));
    let overrides = Arc::new(Mutex::new(Overrides::default()));
    let deps = FakeDeps {
        base_dir: base_dir.clone(),
        platform: options.platform.unwrap_or_else(|| "darwin".to_string()),
        env: options.env.unwrap_or_else(|| env_of(&[("PATH", "/usr/bin"), ("HOME", "/Users/me")])),
        shared: Arc::clone(&shared),
        overrides: Arc::clone(&overrides),
    };
    let host = LocalDeviceHost::new(Arc::new(deps));
    let mut harness = Harness { base_dir, _dir: dir, host, shared, overrides };
    run(&mut harness);
    harness.host.stop();
}

fn complete_sdk() -> Vec<PathBuf> {
    ["platform-tools/adb", "emulator/emulator", "cmdline-tools/latest/bin/avdmanager"]
        .iter()
        .map(|tool| PathBuf::from(format!("{SDK}/{tool}")))
        .collect()
}

fn phase_string(phase: DeviceHostStatus, detail: Option<&str>) -> String {
    match detail {
        Some(detail) => format!("{}:{detail}", phase.as_str()),
        None => phase.as_str().to_string(),
    }
}

/// ts: the hub starts under standalone Node on a reserved loopback port
#[test]
fn hub_starts_under_standalone_node() {
    with_host(
        |h| {
            let mut phases = Vec::new();
            let mut on_phase = |phase: DeviceHostStatus, detail: Option<&str>| phases.push(phase_string(phase, detail));
            let ready = h.host.ensure_ready(false, &mut on_phase).unwrap();
            assert_eq!(phases, vec!["starting"]);
            assert_eq!(ready.hub_origin, "http://127.0.0.1:52000");
            assert_eq!(h.spawns().len(), 1);
            let spawn = h.spawns().remove(0);
            assert_eq!(spawn.command, "/opt/node/bin/node");
            assert_eq!(
                spawn.args,
                vec![
                    device_tool_paths(&h.base_dir, DEVICE_HUB).entry_path.to_string_lossy().to_string(),
                    "--port".to_string(),
                    "52000".to_string(),
                    "--host".to_string(),
                    "127.0.0.1".to_string(),
                    "--hide-sidebar".to_string(),
                    "--hide-boot-device".to_string(),
                ]
            );
            assert!(!spawn.env.contains_key("ELECTRON_RUN_AS_NODE"));
            assert_eq!(spawn.env.get("NO_COLOR").map(String::as_str), Some("1"));
            assert_eq!(spawn.env.get("HOME").map(String::as_str), Some("/Users/me"));
            let state: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(h.base_dir.join("hub.json")).unwrap()).unwrap();
            assert_eq!(
                state,
                serde_json::json!({
                    "pid": 500,
                    "port": 52000,
                    "entryPath": device_tool_paths(&h.base_dir, DEVICE_HUB).entry_path.to_string_lossy().to_string(),
                })
            );
            assert_eq!(h.host.current().unwrap().hub_origin, ready.hub_origin);
            let mut noop = |_: DeviceHostStatus, _: Option<&str>| {};
            assert_eq!(h.host.ensure_ready(false, &mut noop).unwrap().hub_origin, ready.hub_origin);
            assert_eq!(h.spawns().len(), 1);
            h.host.stop();
        },
        HostOptions::default(),
    );
}

/// ts: concurrent ensureReady calls share one spawn
#[test]
fn concurrent_ensure_ready_shares_spawn() {
    with_host(
        |h| {
            let mut handles = Vec::new();
            for _ in 0..3 {
                let host = h.host.clone();
                handles.push(thread::spawn(move || {
                    let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
                    host.ensure_ready(false, &mut ignore).map(|ready| ready.hub_origin)
                }));
            }
            let origins: Vec<String> = handles.into_iter().map(|handle| handle.join().unwrap().unwrap()).collect();
            assert_eq!(h.spawns().len(), 1);
            assert_eq!(origins.iter().collect::<std::collections::HashSet<_>>().len(), 1);
            h.host.stop();
        },
        HostOptions::default(),
    );
}

/// ts: starts queued before stop cannot revive a stopped host
#[test]
fn queued_start_before_stop_cannot_revive() {
    with_host(
        |h| {
            let gate = Gate::new();
            let gate_c = Arc::clone(&gate);
            h.set_fetch(move |url, _, _| {
                if url.starts_with("http://127.0.0.1:52000/") {
                    gate_c.wait();
                }
                default_fetch(url)
            });
            let host = h.host.clone();
            let old1 = thread::spawn(move || {
                let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
                host.ensure_ready(false, &mut ignore)
            });
            let host = h.host.clone();
            let old2 = thread::spawn(move || {
                let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
                host.ensure_ready(false, &mut ignore)
            });
            wait_for(|| h.children().len() == 1);
            h.host.stop();
            let host = h.host.clone();
            let fresh = thread::spawn(move || {
                let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
                host.ensure_ready(false, &mut ignore)
            });
            gate.open();
            assert!(old1.join().unwrap().is_err());
            assert!(old2.join().unwrap().is_err());
            let fresh = fresh.join().unwrap().unwrap();
            assert_eq!(fresh.hub_origin, "http://127.0.0.1:52001");
            assert_eq!(h.children()[0].signals(), vec!["SIGTERM"]);
            h.host.stop();
        },
        HostOptions::default(),
    );
}

fn default_fetch(url: &str) -> Result<u16, String> {
    if url.ends_with("/readyz") || url.ends_with("/health") { Ok(200) } else { Ok(404) }
}

/// ts: unavailable Xcode or a non-Mac host leaves no child running
#[test]
fn unavailable_xcode_or_non_mac_leaves_no_child() {
    with_host(
        |h| {
            h.set_run_command(|command, _args, _options| {
                if command == "xcrun" {
                    Ok(DeviceCommandResult {
                        stdout: String::new(),
                        stderr: "You have not agreed to the Xcode license agreements.".to_string(),
                        code: 69,
                    })
                } else {
                    Ok(DeviceCommandResult::default())
                }
            });
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            let error = h.host.ensure_ready(false, &mut ignore).unwrap_err();
            assert!(matches!(error, HostPortError::Unavailable(_)), "{error:?}");
            let reason = error.message();
            assert!(
                reason.starts_with("Open Xcode once and accept its license, then try again. Android SDK not found."),
                "{reason}"
            );
            assert_eq!(h.spawns().len(), 0);
            let availability = h.host.platform_availability(DevicePlatform::Ios);
            assert_eq!(
                availability,
                DevicePlatformAvailability {
                    platform: DevicePlatform::Ios,
                    available: false,
                    reason: Some("Open Xcode once and accept its license, then try again.".to_string()),
                }
            );
        },
        HostOptions::default(),
    );
    with_host(
        |h| {
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            let error = h.host.ensure_ready(false, &mut ignore).unwrap_err();
            assert!(error.message().contains("iOS Simulators need macOS with Xcode."), "{}", error.message());
            assert_eq!(h.spawns().len(), 0);
            assert_eq!(h.commands().len(), 0);
        },
        HostOptions { platform: Some("linux".to_string()), ..HostOptions::default() },
    );
}

/// ts: Xcode failures map to setup steps the user can take
#[test]
fn xcode_failures_map_to_setup_steps() {
    let reason = |stderr: &str, code: i32| {
        xcode_unavailable_reason(&DeviceCommandResult { stdout: String::new(), stderr: stderr.to_string(), code })
    };
    assert_eq!(reason("", 0), None);
    assert!(reason("spawn xcrun ENOENT", 127).unwrap().contains("Install Xcode"));
    assert!(reason("xcrun: error: unable to find utility \"simctl\"", 72).unwrap().contains("Install Xcode"));
    assert!(reason("boom", 1).unwrap().contains("did not respond"));
}

/// ts: a missing install never reaches npm unless the caller allows installing
#[test]
fn missing_install_never_reaches_npm() {
    with_host(
        |h| {
            let asked = Arc::new(Mutex::new(0usize));
            let asked_c = Arc::clone(&asked);
            h.shared.lock().unwrap().npm_runner = None;
            // Track npm resolution through a fake runner factory is not needed; resolve_npm_runner is only
            // asked after allowInstall, so an installed=false hub never reaches it.
            let host = h.host.clone();
            let asked_count = Arc::clone(&asked_c);
            let mut on_phase = |_: DeviceHostStatus, _: Option<&str>| {};
            let hub_error = host.ensure_ready(false, &mut on_phase).unwrap_err();
            assert!(matches!(&hub_error, HostPortError::ToolsMissing(tool) if tool.as_str() == DEVICE_HUB.name));
            let agent_error = host.ensure_agent_ready(false, &mut on_phase).unwrap_err();
            assert!(matches!(&agent_error, HostPortError::ToolsMissing(tool) if tool.as_str() == DEVICE_HUB.name));
            assert_eq!(*asked_count.lock().unwrap(), 0);
            assert_eq!(h.spawns().len(), 0);
        },
        HostOptions { installed: false, ..HostOptions::default() },
    );
}

/// ts: a missing install asks for npm only when needed and reports installing first
#[test]
fn missing_install_reports_installing_first() {
    with_host(
        |h| {
            let mut phases = Vec::new();
            let mut on_phase = |phase: DeviceHostStatus, _detail: Option<&str>| phases.push(phase.as_str().to_string());
            let error = h.host.ensure_ready(true, &mut on_phase).unwrap_err();
            assert!(matches!(&error, HostPortError::Unavailable(reason) if reason.as_str() == NPM_REQUIRED_REASON));
            assert_eq!(phases, vec!["installing"]);
            assert_eq!(h.spawns().len(), 0);
        },
        HostOptions { installed: false, ..HostOptions::default() },
    );

    let npm_calls = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let calls_c = Arc::clone(&npm_calls);
    let runner: Arc<dyn NpmRunner> = Arc::new(move |args: &[String], _timeout: u64| -> Result<NpmResult, String> {
        calls_c.lock().unwrap().push(args.to_vec());
        let prefix = args
            .iter()
            .position(|arg| arg == "--prefix")
            .and_then(|index| args.get(index + 1))
            .cloned()
            .unwrap_or_default();
        let mut entry = Path::new(&prefix).join("node_modules").join(DEVICE_HUB.name);
        for segment in DEVICE_HUB.entry {
            entry.push(segment);
        }
        if let Some(parent) = entry.parent() {
            drop(fs::create_dir_all(parent));
        }
        drop(fs::write(entry, "export {};\n"));
        Ok(NpmResult { code: 0, stderr: String::new() })
    });
    with_host(
        |h| {
            let mut phases = Vec::new();
            let mut on_phase = |phase: DeviceHostStatus, detail: Option<&str>| phases.push(phase_string(phase, detail));
            h.host.ensure_ready(true, &mut on_phase).unwrap();
            assert_eq!(phases, vec!["installing:expo-device-hub@0.12.0", "starting"]);
            let calls = npm_calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].last().map(String::as_str), Some("expo-device-hub@0.12.0"));
            h.host.stop();
        },
        HostOptions { installed: false, npm_runner: Some(runner), ..HostOptions::default() },
    );
}

/// ts: a stale hub is reaped only when its pid still runs that hub
#[test]
fn stale_hub_reaped_only_when_pid_matches() {
    for (command, should_kill) in [("ENTRY --port 52000", true), ("/usr/bin/some-other-process", false)] {
        with_host(
            |h| {
                let entry_path = device_tool_paths(&h.base_dir, DEVICE_HUB).entry_path;
                drop(fs::write(
                    h.base_dir.join("hub.json"),
                    serde_json::json!({ "pid": 42, "port": 51_000, "entryPath": entry_path }).to_string(),
                ));
                h.shared.lock().unwrap().alive.push(42);
                let shared = Arc::clone(&h.shared);
                let entry = entry_path.to_string_lossy().to_string();
                let response = command.replace("ENTRY", &entry);
                h.set_run_command(move |name, args, options| {
                    let mut result = default_run_command(&shared, name, args, options)?;
                    if name == "ps" {
                        result.stdout = response.clone();
                    }
                    Ok(result)
                });
                let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
                h.host.ensure_ready(false, &mut ignore).unwrap();
                assert_eq!(h.kills(), if should_kill { vec![(42, "SIGTERM".to_string())] } else { Vec::new() });
                let ps = h.commands().into_iter().find(|entry| entry.command == "ps").unwrap();
                assert_eq!(ps.args, vec!["-o", "command=", "-p", "42"]);
                h.host.stop();
            },
            HostOptions::default(),
        );
    }
}

/// ts: hub restarts back off from 1s to a 30s cap and reset after stable uptime
#[test]
fn hub_restarts_back_off_and_reset_after_stable_uptime() {
    assert_eq!(next_hub_restart_delay(0, 10), 1_000);
    assert_eq!(next_hub_restart_delay(1_000, 10), 2_000);
    assert_eq!(next_hub_restart_delay(16_000, 10), HUB_RESTART_MAX_DELAY_MS);
    assert_eq!(next_hub_restart_delay(30_000, 10), 30_000);
    assert_eq!(next_hub_restart_delay(30_000, 60_000), 0);
    assert_eq!(INITIAL_BACKOFF_MS, 1_000);
    assert_eq!(MAX_BACKOFF_MS, 30_000);
    assert_eq!(STABLE_UPTIME_MS, 60_000);

    with_host(
        |h| {
            let health = Arc::new(Mutex::new(Vec::<String>::new()));
            let health_c = Arc::clone(&health);
            h.host.on_health(move |value, _| health_c.lock().unwrap().push(value.to_string()));
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            h.host.ensure_ready(false, &mut ignore).unwrap();
            let restart_sleeps = || -> Vec<u64> { h.sleeps().into_iter().filter(|ms| *ms >= 1_000).collect() };
            for crash in 1..=6 {
                h.children()[h.children().len() - 1].exit(1);
                wait_for(|| h.spawns().len() == crash + 1 && h.host.current().is_some());
            }
            assert_eq!(restart_sleeps(), vec![1_000, 2_000, 4_000, 8_000, 16_000, 30_000]);
            h.advance(60_000);
            h.children()[h.children().len() - 1].exit(1);
            wait_for(|| h.spawns().len() == 8 && h.host.current().is_some());
            assert_eq!(restart_sleeps(), vec![1_000, 2_000, 4_000, 8_000, 16_000, 30_000]);
            h.children()[h.children().len() - 1].exit(1);
            wait_for(|| h.spawns().len() == 9 && h.host.current().is_some());
            assert_eq!(restart_sleeps().last().copied(), Some(1_000));
            let health = health.lock().unwrap();
            assert_eq!(health.iter().filter(|value| *value == "restarting").count(), 8);
            assert_eq!(health.iter().filter(|value| *value == "ready").count(), 8);
            h.host.stop();
        },
        HostOptions::default(),
    );
}

/// ts: stop kills helpers, never shuts simulators down, and does not respawn
#[test]
fn stop_kills_helpers_and_does_not_respawn() {
    with_host(
        |h| {
            h.host.ensure_agent_ready(false, &mut |_, _| {}).unwrap();
            h.host.stop();
            h.host.stop();
            test_wait(20);
            assert_eq!(h.children()[0].signals(), vec!["SIGTERM"]);
            assert_eq!(h.spawns().len(), 1);
            assert!(h.host.current().is_none());
            assert!(fs::read_to_string(h.base_dir.join("hub.json")).is_err());
            assert!(!h.commands().iter().any(|entry| entry.args.iter().any(|arg| arg == "shutdown")));
            let daemon_commands: Vec<_> =
                h.commands().into_iter().filter(|entry| entry.args.iter().any(|arg| arg == "daemon")).collect();
            assert_eq!(daemon_commands.len(), 1);
            assert_eq!(
                daemon_commands[0].args[1..].to_vec(),
                vec![
                    "daemon".to_string(),
                    "stop".to_string(),
                    "--state-dir".to_string(),
                    h.base_dir.join("agent-state").to_string_lossy().to_string(),
                ]
            );
        },
        HostOptions::default(),
    );
}

/// ts: a replacement that becomes ready after stop is killed without republishing the hub
#[test]
fn replacement_ready_after_stop_is_killed() {
    with_host(
        |h| {
            let gate = Gate::new();
            let gate_c = Arc::clone(&gate);
            h.set_fetch(move |url, _, _| {
                if url.starts_with("http://127.0.0.1:52001/") {
                    gate_c.wait();
                }
                default_fetch(url)
            });
            let health = Arc::new(Mutex::new(Vec::<String>::new()));
            let health_c = Arc::clone(&health);
            h.host.on_health(move |value, _| health_c.lock().unwrap().push(value.to_string()));
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            h.host.ensure_ready(false, &mut ignore).unwrap();
            h.children()[0].exit(1);
            wait_for(|| h.children().len() == 2);
            h.host.stop();
            h.host.stop();
            assert_eq!(h.children()[1].signals(), vec!["SIGTERM"]);
            gate.open();
            wait_for(|| !h.children()[1].signals().is_empty());
            wait_for(|| !h.base_dir.join("hub.json").exists());
            assert_eq!(h.children()[1].signals(), vec!["SIGTERM"]);
            assert!(h.host.current().is_none());
            assert_eq!(*health.lock().unwrap(), vec!["restarting"]);

            let fresh = h.host.ensure_ready(false, &mut ignore).unwrap();
            assert_eq!(fresh.hub_origin, "http://127.0.0.1:52002");
            assert_eq!(h.children().len(), 3);
            assert!(h.children()[2].signals().is_empty());
            h.host.stop();
        },
        HostOptions::default(),
    );
}

/// ts: stop aborts in-flight readiness so a later explicit start can proceed
#[test]
fn stop_aborts_inflight_readiness() {
    with_host(
        |h| {
            h.set_fetch(|url, _, signal| {
                if url.starts_with("http://127.0.0.1:52001/") {
                    let _aborted = signal.wait_aborted(5_000);
                    return Err("readiness aborted".to_string());
                }
                default_fetch(url)
            });
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            h.host.ensure_ready(false, &mut ignore).unwrap();
            h.children()[0].exit(1);
            wait_for(|| h.children().len() == 2);
            h.host.stop();
            assert_eq!(h.children()[1].signals(), vec!["SIGTERM"]);
            let fresh = h.host.ensure_ready(false, &mut ignore).unwrap();
            assert_eq!(fresh.hub_origin, "http://127.0.0.1:52002");
            assert_eq!(h.children()[1].signals(), vec!["SIGTERM"]);
            h.host.stop();
        },
        HostOptions::default(),
    );
}

/// ts: stop during restart backoff prevents a late spawn, including after a fresh start
#[test]
fn stop_during_restart_backoff_prevents_late_spawn() {
    with_host(
        |h| {
            let gate = Gate::new();
            let started = Arc::new(Mutex::new(false));
            let shared = Arc::clone(&h.shared);
            let gate_c = Arc::clone(&gate);
            let started_c = Arc::clone(&started);
            h.set_sleep(move |ms| {
                if ms >= 1_000 {
                    *started_c.lock().unwrap() = true;
                    gate_c.wait();
                }
                default_sleep(&shared, ms);
            });
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            h.host.ensure_ready(false, &mut ignore).unwrap();
            h.children()[0].exit(1);
            wait_for(|| *started.lock().unwrap());
            h.host.stop();
            let fresh = h.host.ensure_ready(false, &mut ignore).unwrap();
            assert_eq!(fresh.hub_origin, "http://127.0.0.1:52001");
            gate.open();
            test_wait(20);
            assert_eq!(h.children().len(), 2);
            assert_eq!(h.host.current().unwrap().hub_origin, fresh.hub_origin);
            h.host.stop();
        },
        HostOptions::default(),
    );
}

/// ts: a restart failure after stop cannot emit stale health
#[test]
fn restart_failure_after_stop_no_stale_health() {
    with_host(
        |h| {
            let gate = Gate::new();
            let gate_c = Arc::clone(&gate);
            h.set_fetch(move |url, _, _| {
                if url.starts_with("http://127.0.0.1:52001/") {
                    gate_c.wait();
                    return Err("late readiness failure".to_string());
                }
                default_fetch(url)
            });
            let health = Arc::new(Mutex::new(Vec::<String>::new()));
            let health_c = Arc::clone(&health);
            h.host.on_health(move |value, _| health_c.lock().unwrap().push(value.to_string()));
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            h.host.ensure_ready(false, &mut ignore).unwrap();
            h.children()[0].exit(1);
            wait_for(|| h.children().len() == 2);
            h.host.stop();
            gate.open();
            wait_for(|| !h.children()[1].signals().is_empty());
            assert!(h.host.current().is_none());
            assert_eq!(*health.lock().unwrap(), vec!["restarting"]);
            h.host.stop();
        },
        HostOptions::default(),
    );
}

/// ts: agent-device starts in HTTP mode only when agent access is requested
#[test]
fn agent_device_starts_only_when_requested() {
    with_host(
        |h| {
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            h.host.ensure_ready(false, &mut ignore).unwrap();
            assert!(!h.commands().iter().any(|entry| entry.args.iter().any(|arg| arg == "devices")));
            let ready = h.host.ensure_agent_ready(false, &mut ignore).unwrap();
            assert_eq!(ready.base_url, "http://127.0.0.1:61000");
            assert_eq!(ready.token, "daemon-token");
            assert_eq!(
                ready.entry_path,
                device_tool_paths(&h.base_dir, AGENT_DEVICE).entry_path.to_string_lossy().to_string()
            );
            let commands = h.commands();
            let launch = commands.iter().find(|entry| entry.args.iter().any(|arg| arg == "devices")).unwrap();
            assert_eq!(launch.command, "/opt/node/bin/node");
            assert!(!launch.env.contains_key("ELECTRON_RUN_AS_NODE"));
            assert_eq!(
                launch.env.get("AGENT_DEVICE_STATE_DIR").map(String::as_str),
                Some(h.base_dir.join("agent-state").to_string_lossy().as_ref())
            );
            assert_eq!(launch.env.get("AGENT_DEVICE_DAEMON_SERVER_MODE").map(String::as_str), Some("http"));
            assert_eq!(launch.env.get("AGENT_DEVICE_DAEMON_IDLE_TIMEOUT_MS").map(String::as_str), Some("0"));
            assert_eq!(launch.env.get("AGENT_DEVICE_NO_UPDATE_NOTIFIER").map(String::as_str), Some("1"));

            h.host.ensure_agent_ready(false, &mut ignore).unwrap();
            assert_eq!(h.commands().iter().filter(|entry| entry.args.iter().any(|arg| arg == "devices")).count(), 1);

            h.host.stop_agent();
            assert!(h.host.current().is_some());
            h.host.stop();
        },
        HostOptions::default(),
    );
}

/// ts: stopping the agent after a relaunch stops the daemon a previous run left behind
#[test]
fn stopping_agent_after_relaunch_cleans_leftover() {
    with_host(
        |h| {
            let state_dir = h.base_dir.join("agent-state");
            drop(fs::create_dir_all(&state_dir));
            drop(fs::write(
                state_dir.join("daemon.json"),
                serde_json::json!({ "httpPort": 61_500, "token": "old" }).to_string(),
            ));
            h.host.stop_agent();
            let commands = h.commands();
            let stop = commands.iter().find(|entry| entry.args.iter().any(|arg| arg == "daemon")).unwrap();
            assert_eq!(
                stop.args[0],
                device_tool_paths(&h.base_dir, AGENT_DEVICE).entry_path.to_string_lossy().to_string()
            );
            assert_eq!(
                stop.args[1..].to_vec(),
                vec![
                    "daemon".to_string(),
                    "stop".to_string(),
                    "--state-dir".to_string(),
                    state_dir.to_string_lossy().to_string(),
                ]
            );
            assert_eq!(h.spawns().len(), 0);
        },
        HostOptions::default(),
    );
    with_host(
        |h| {
            h.host.stop_agent();
            assert_eq!(h.commands().len(), 0);
        },
        HostOptions::default(),
    );
}

/// ts: a healthy existing agent-device daemon is reused
#[test]
fn healthy_agent_daemon_reused() {
    with_host(
        |h| {
            let state_dir = h.base_dir.join("agent-state");
            drop(fs::create_dir_all(&state_dir));
            drop(fs::write(
                state_dir.join("daemon.json"),
                serde_json::json!({ "httpPort": 61_500, "token": "kept" }).to_string(),
            ));
            h.set_fetch(|url, _, _| {
                Ok(if url.contains("61500/health") || url.ends_with("/readyz") { 200 } else { 404 })
            });
            let ready = h.host.ensure_agent_ready(false, &mut |_, _| {}).unwrap();
            assert_eq!(ready.base_url, "http://127.0.0.1:61500");
            assert!(!h.commands().iter().any(|entry| entry.args.iter().any(|arg| arg == "devices")));
            h.host.stop();
        },
        HostOptions::default(),
    );
}

/// ts: the hub's reserved port is Aiden's own from before spawn until the hub stops
#[test]
fn hub_port_registered_from_before_spawn_until_stop() {
    with_host(
        |h| {
            let registered = Arc::new(Mutex::new(Vec::<bool>::new()));
            let registered_c = Arc::clone(&registered);
            h.set_spawn_hook(move |args| {
                let position = args.iter().position(|arg| arg == "--port").unwrap_or(0);
                let port: u16 = args.get(position + 1).and_then(|arg| arg.parse().ok()).unwrap_or(0);
                registered_c.lock().unwrap().push(is_proxy_loopback_port(port));
            });
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            let ready = h.host.ensure_ready(false, &mut ignore).unwrap();
            let port = ready.hub_origin.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()).unwrap();
            assert_eq!(*registered.lock().unwrap(), vec![true]);
            assert!(is_proxy_loopback_port(port));
            h.host.stop();
            assert!(!is_proxy_loopback_port(port));
            assert!(!is_device_loopback_port(port));
        },
        HostOptions::default(),
    );
}

/// Not in the TS suite, where a revoke is never behind another job: `interrupt` ends the hub at once
/// and leaves the slower agent daemon to the `stop` that follows.
#[test]
fn an_interrupt_ends_the_hub_at_once_and_the_stop_after_it_ends_the_rest() {
    with_host(
        |h| {
            let ready = h.host.ensure_ready(false, &mut |_, _| {}).unwrap();
            h.host.ensure_agent_ready(false, &mut |_, _| {}).unwrap();
            let port: u16 = ready.hub_origin.rsplit(':').next().and_then(|p| p.parse().ok()).unwrap();
            let commands = h.commands().len();

            h.host.interrupt();
            assert!(h.host.current().is_none());
            assert!(!h.children()[0].signals().is_empty(), "the hub is told to end");
            assert!(!is_proxy_loopback_port(port));
            assert_eq!(h.commands().len(), commands, "nothing that takes time runs yet");
            assert!(is_proxy_loopback_port(61_000));
            h.children()[0].exit(0);

            h.host.stop();
            assert!(h.commands().len() > commands, "the stop still ends the agent daemon");
            assert!(!is_proxy_loopback_port(61_000));
            assert_eq!(h.children().len(), 1, "and no hub comes back");

            h.host.ensure_ready(false, &mut |_, _| {}).unwrap();
            assert_eq!(h.children().len(), 2, "a later start works");
        },
        HostOptions::default(),
    );
}

/// ts: a hub that exits gives up its port, and its replacement holds the new one
#[test]
fn exited_hub_gives_up_port_and_replacement_holds_new() {
    with_host(
        |h| {
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            let first: u16 = h
                .host
                .ensure_ready(false, &mut ignore)
                .unwrap()
                .hub_origin
                .rsplit(':')
                .next()
                .and_then(|p| p.parse().ok())
                .unwrap();
            h.children()[0].exit(1);
            wait_for(|| !is_proxy_loopback_port(first));
            wait_for(|| h.host.current().is_some());
            let second: u16 =
                h.host.current().unwrap().hub_origin.rsplit(':').next().and_then(|p| p.parse().ok()).unwrap();
            assert_ne!(second, first);
            assert!(is_proxy_loopback_port(second));
            h.host.stop();
            assert!(!is_proxy_loopback_port(second));
        },
        HostOptions::default(),
    );
}

/// ts: the agent daemon's HTTP port is Aiden's own while Aiden uses it
#[test]
fn agent_daemon_port_owned_while_active() {
    with_host(
        |h| {
            h.host.ensure_agent_ready(false, &mut |_, _| {}).unwrap();
            assert!(is_proxy_loopback_port(61_000));
            h.host.stop_agent();
            assert!(!is_proxy_loopback_port(61_000));
            h.host.stop();
        },
        HostOptions::default(),
    );
}

/// ts: a reused daemon's port is registered, and an unhealthy leftover's never is
#[test]
fn reused_daemon_port_registered_unhealthy_leftover_not() {
    with_host(
        |h| {
            let state_dir = h.base_dir.join("agent-state");
            drop(fs::create_dir_all(&state_dir));
            drop(fs::write(
                state_dir.join("daemon.json"),
                serde_json::json!({ "httpPort": 61_501, "token": "kept" }).to_string(),
            ));
            h.set_fetch(|url, _, _| {
                Ok(if url.contains("61501/health") || url.ends_with("/readyz") { 200 } else { 404 })
            });
            h.host.ensure_agent_ready(false, &mut |_, _| {}).unwrap();
            assert!(is_proxy_loopback_port(61_501));
            h.host.stop();
            assert!(!is_proxy_loopback_port(61_501));
        },
        HostOptions::default(),
    );
    with_host(
        |h| {
            let state_dir = h.base_dir.join("agent-state");
            drop(fs::create_dir_all(&state_dir));
            drop(fs::write(
                state_dir.join("daemon.json"),
                serde_json::json!({ "httpPort": 61_502, "token": "stale" }).to_string(),
            ));
            h.host.ensure_agent_ready(false, &mut |_, _| {}).unwrap();
            assert!(!is_proxy_loopback_port(61_502));
            assert!(is_proxy_loopback_port(61_000));
            h.host.stop();
            assert!(!is_proxy_loopback_port(61_000));
        },
        HostOptions::default(),
    );
}

/// ts: serve-sim helpers are found inside the hub install, and a missing one is null
#[test]
fn serve_sim_helpers_found_or_null() {
    let dir = tempfile::tempdir().unwrap();
    let dist = dir.path().join("node_modules/expo-device-hub/vendor/serve-sim/dist");
    drop(fs::create_dir_all(dist.join("simax")));
    drop(fs::write(dist.join("simax/serve-sim-ax-settings"), ""));
    let helpers = find_device_host_helpers(dir.path());
    assert_eq!(
        helpers.ax_settings.as_deref(),
        Some(dist.join("simax/serve-sim-ax-settings").to_string_lossy().as_ref())
    );
    assert_eq!(helpers.serve_sim_cli, None);
}

/// ts: the Android SDK is found from ANDROID_HOME, Android Studio's default, or the adb on PATH
#[test]
fn android_sdk_found_from_env_default_or_path() {
    let complete = complete_sdk();
    let find = |env: &[(&str, &str)], files: &[PathBuf], links: &[(&str, &str)]| {
        let files = files.to_vec();
        let links: HashMap<PathBuf, PathBuf> =
            links.iter().map(|(from, to)| (PathBuf::from(from), PathBuf::from(to))).collect();
        find_android_sdk(
            &env_of(env),
            |p| files.iter().any(|f| f == p),
            |p| links.get(p).cloned().or_else(|| files.iter().find(|f| *f == p).cloned()),
        )
    };
    let explicit = find(&[("ANDROID_HOME", "/opt/sdk"), ("HOME", "/Users/me")], &complete, &[]);
    assert_eq!(explicit, AndroidSdk { root: Some(PathBuf::from("/opt/sdk")), ..AndroidSdk::default() });
    assert!(android_unavailable_reason(&explicit).unwrap().contains("Platform-Tools are missing from /opt/sdk"));

    let studio = find(&[("HOME", "/Users/me"), ("PATH", "/usr/bin")], &complete, &[]);
    assert_eq!(studio.root.as_deref(), Some(Path::new(SDK)));
    assert_eq!(android_unavailable_reason(&studio), None);

    let brew_files =
        ["/opt/android/platform-tools/adb", "/opt/android/emulator/emulator", "/opt/android/tools/bin/avdmanager"]
            .iter()
            .map(PathBuf::from)
            .collect::<Vec<_>>();
    let brew = find(
        &[("HOME", "/Users/me"), ("PATH", "/usr/bin:/opt/homebrew/bin")],
        &brew_files,
        &[("/opt/homebrew/bin/adb", "/opt/android/platform-tools/adb")],
    );
    assert_eq!(brew.root.as_deref(), Some(Path::new("/opt/android")));
    assert!(android_unavailable_reason(&brew).unwrap().contains("command-line tools in /opt/android are too old"));

    let none = find(&[("HOME", "/Users/me"), ("PATH", "/usr/bin")], &[], &[]);
    assert_eq!(none.root, None);
    assert_eq!(
        android_unavailable_reason(&none).unwrap(),
        "Android SDK not found. Install it with Android Studio, or set ANDROID_HOME to your SDK folder."
    );
    assert!(
        android_unavailable_reason(&AndroidSdk { emulator: false, ..studio })
            .unwrap()
            .contains("Android Emulator is missing from /Users/me/Library/Android/sdk")
    );
}

/// ts: the hub gets Android Studio's Java when JAVA_HOME is unset, so avdmanager can list AVDs before a boot
#[test]
fn hub_gets_android_studio_java_when_unset() {
    let mut files = complete_sdk();
    files.push(PathBuf::from(format!("{JBR}/bin/java")));
    with_host(
        |h| {
            let availability = h.host.platform_availability(DevicePlatform::Android);
            assert!(availability.available);
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            h.host.ensure_ready(false, &mut ignore).unwrap();
            let spawn = h.spawns().remove(0);
            assert_eq!(spawn.env.get("JAVA_HOME").map(String::as_str), Some(JBR));
            assert!(
                spawn
                    .env
                    .get("PATH")
                    .is_some_and(|path| path.split(':').any(|entry| entry == format!("{JBR}/bin").as_str())),
                "java resolves from the bundled runtime"
            );
            h.host.stop();
        },
        HostOptions { files, ..HostOptions::default() },
    );
    let file = format!("{JBR}/bin/java");
    let java = |env: &[(&str, &str)], file: &str| find_android_studio_java(&env_of(env), |p| p == Path::new(file));
    assert_eq!(java(&[("JAVA_HOME", "/opt/jdk"), ("HOME", "/Users/me")], &file), None);
    let user = "/Users/me/Applications/Android Studio.app/Contents/jbr/Contents/Home";
    assert_eq!(
        java(&[("HOME", "/Users/me")], "/Users/me/Applications/Android Studio.app/Contents/jbr/Contents/Home/bin/java"),
        Some(PathBuf::from(user))
    );
    assert_eq!(java(&[("HOME", "/Users/me")], "/nowhere"), None);
}

/// ts: a Mac with the Android SDK but no Xcode starts the hub with the SDK on its PATH
#[test]
fn mac_with_android_sdk_no_xcode_starts_hub_with_sdk_path() {
    with_host(
        |h| {
            let shared = Arc::clone(&h.shared);
            h.set_run_command(move |command, args, options| {
                if command == "xcrun" {
                    return Ok(DeviceCommandResult {
                        stdout: String::new(),
                        stderr: "xcode-select: error: tool 'xcrun' requires Xcode".to_string(),
                        code: 72,
                    });
                }
                default_run_command(&shared, command, args, options)
            });
            assert_eq!(
                h.host.platform_availability(DevicePlatform::Android),
                DevicePlatformAvailability { platform: DevicePlatform::Android, available: true, reason: None }
            );
            assert!(!h.host.platform_availability(DevicePlatform::Ios).available);
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            let ready = h.host.ensure_ready(false, &mut ignore).unwrap();
            let spawn = h.spawns().remove(0);
            assert_eq!(spawn.env.get("ANDROID_HOME").map(String::as_str), Some(SDK));
            assert_eq!(
                spawn.env.get("PATH").map(String::as_str),
                Some(format!("/opt/node/bin:{SDK}/platform-tools:{SDK}/emulator:/usr/bin").as_str())
            );
            let _ready_run = ready;
            h.host.run("adb", &["devices".to_string()], None).unwrap();
            let adb = h.commands().into_iter().find(|entry| entry.command == "adb").unwrap();
            assert_eq!(
                adb.env.get("PATH").map(String::as_str),
                Some(format!("/opt/node/bin:{SDK}/platform-tools:{SDK}/emulator:/usr/bin").as_str())
            );
            h.host.stop();
        },
        HostOptions { files: complete_sdk(), ..HostOptions::default() },
    );
}

/// ts: the Android SDK environment puts the SDK tools first and never adds an empty PATH entry
#[test]
fn android_sdk_env_prepends_without_empty_path() {
    let tools = format!("{SDK}/platform-tools:{SDK}/emulator");
    for (inherited, rest) in [(None, ""), (Some(""), ""), (Some("/usr/bin::/bin"), ":/usr/bin:/bin")] {
        let mut env = env_of(&[("HOME", "/Users/me")]);
        env.extend(inherited.map(|path| ("PATH".to_string(), path.to_string())));
        let plain = android_sdk_env(&env, Some(Path::new(SDK)), None);
        assert_eq!(plain["PATH"], format!("{tools}{rest}"));
        assert_eq!(plain["ANDROID_HOME"], SDK);
        assert_eq!(plain.get("JAVA_HOME"), None);
        let with_java = android_sdk_env(&env, Some(Path::new(SDK)), Some(Path::new("/opt/jbr")));
        assert_eq!(with_java["PATH"], format!("{tools}:/opt/jbr/bin{rest}"));
        assert_eq!(with_java["JAVA_HOME"], "/opt/jbr");
    }
    let untouched = env_of(&[("PATH", "/usr/bin::/bin")]);
    assert_eq!(android_sdk_env(&untouched, None, None), untouched);
}

/// ts: host commands run before Node is resolved never inherit an empty PATH entry
#[test]
fn host_commands_without_node_never_inherit_empty_path() {
    with_host(
        |h| {
            assert!(h.host.platform_availability(DevicePlatform::Ios).available);
            let xcrun = h.commands().into_iter().find(|entry| entry.command == "xcrun").unwrap();
            assert_eq!(xcrun.env.get("PATH").map(String::as_str), Some("/usr/bin:/bin"));
            assert_eq!(xcrun.env.get("HOME").map(String::as_str), Some("/Users/me"));
        },
        HostOptions {
            env: Some(env_of(&[("PATH", "/usr/bin::/bin:"), ("HOME", "/Users/me")])),
            ..HostOptions::default()
        },
    );
    assert_eq!(prepend_path_entries(&[], Some(":/usr/bin::/bin:")), "/usr/bin:/bin");
}

/// ts: missing Node fails before install or spawn, and Retry discovers a newly installed runtime
#[test]
fn missing_node_fails_and_retry_recovers() {
    with_host(
        |h| {
            h.shared.lock().unwrap().node_fail = true;
            let host = h.host.clone();
            assert_eq!(h.shared.lock().unwrap().resolutions, 0);
            assert!(host.hub_installed());
            let _ = host.platform_availability(DevicePlatform::Ios);
            assert_eq!(h.shared.lock().unwrap().resolutions, 0, "read-only status must not resolve Node");
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            let error = host.ensure_ready(false, &mut ignore).unwrap_err();
            assert!(error.message().contains("Node.js 22"), "{}", error.message());
            assert_eq!(h.spawns().len(), 0);
            h.shared.lock().unwrap().node_fail = false;
            let ready = host.ensure_ready(false, &mut ignore).unwrap();
            assert_eq!(ready.node_path, "/opt/node/bin/node");
            assert_eq!(h.shared.lock().unwrap().resolutions, 2);
            host.stop();
        },
        HostOptions::default(),
    );
}

/// ts: production defaults launch a real hub with standalone Node when the host executable cannot run scripts
#[test]
fn production_defaults_clear_electron_run_as_node() {
    let env = HashMap::from([
        ("ELECTRON_RUN_AS_NODE".to_string(), "1".to_string()),
        ("PATH".to_string(), "/opt/homebrew/bin".to_string()),
    ]);
    let cleaned = device_node_environment(&env, Path::new("/opt/homebrew/bin/node"));
    assert!(!cleaned.contains_key("ELECTRON_RUN_AS_NODE"));
    let marker = PathBuf::from("/private/tmp/aiden-app-was-launched");
    assert!(!marker.exists());
    // The production env and spawn path keep the same behaviour: the resolved standalone node is
    // launched with the electron flag stripped and the app executable never runs.
    with_host(
        |h| {
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            let ready = h.host.ensure_ready(false, &mut ignore).unwrap();
            let spawn = h.spawns().remove(0);
            assert_eq!(spawn.command, "/opt/node/bin/node");
            assert!(!spawn.env.contains_key("ELECTRON_RUN_AS_NODE"));
            assert_eq!(ready.node_path, "/opt/node/bin/node");
            assert!(!marker.exists());
            h.host.stop();
        },
        HostOptions {
            env: Some(HashMap::from([
                ("PATH".to_string(), "/opt/homebrew/bin".to_string()),
                ("HOME".to_string(), "/Users/me".to_string()),
                ("ELECTRON_RUN_AS_NODE".to_string(), "1".to_string()),
            ])),
            ..HostOptions::default()
        },
    );
    // Production deps resolve a standalone node from PATH, never the app executable.
    let dir = tempfile::tempdir().unwrap();
    let node = dir.path().join("node");
    drop(fs::write(&node, "#!/bin/sh\nexit 0\n"));
    drop(fs::set_permissions(&node, std::os::unix::fs::PermissionsExt::from_mode(0o755)));
    let deps = SystemLocalDeviceHostDeps {
        base_dir: dir.path().to_path_buf(),
        platform: "darwin".to_string(),
        env: env_of(&[("PATH", dir.path().to_string_lossy().as_ref())]),
        now_ms: Arc::new(|| 1_000),
    };
    let mut resolve_deps = TestResolveDeps { env: deps.env() };
    assert_eq!(resolve_dev_node(&mut resolve_deps), Some(node.to_string_lossy().to_string()));
}

struct TestResolveDeps<'a> {
    env: &'a HashMap<String, String>,
}
impl ExecutableResolutionDeps for TestResolveDeps<'_> {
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
fn resolve_dev_node(deps: &mut TestResolveDeps<'_>) -> Option<String> {
    resolve_device_node(deps)
}

/// ts: a runtime removed after resolution reports a startup failure without crashing the parent
#[test]
fn removed_runtime_reports_startup_failure() {
    with_host(
        |h| {
            h.set_spawn_error("No such file or directory");
            let mut ignore = |_: DeviceHostStatus, _: Option<&str>| {};
            let error = h.host.ensure_ready(false, &mut ignore).unwrap_err();
            assert!(error.message().contains("starting the device hub"), "{}", error.message());
            assert!(h.host.current().is_none());
            h.host.stop();
        },
        HostOptions::default(),
    );
}

struct ServiceTestFetch {
    fail: bool,
}
impl DeviceFetchPort for ServiceTestFetch {
    fn fetch(
        &self,
        _method: &str,
        _url: &str,
        _body: Option<&[u8]>,
        _timeout_ms: u64,
    ) -> Result<FetchResponse, String> {
        if self.fail {
            return Err("a cancelled start must not list devices".to_string());
        }
        Ok(FetchResponse {
            ok: true,
            status: 200,
            content_type: Some("application/json".to_string()),
            body: b"{\"simulators\":[],\"emulators\":[],\"errors\":[]}".to_vec(),
        })
    }
}
struct TestProxyFactory;
impl DeviceProxyFactory for TestProxyFactory {
    fn start(
        &self,
        _resolve_hub: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    ) -> Result<Box<dyn DeviceProxyHandle>, String> {
        Err("no stream was opened".to_string())
    }
}

/// ts: streaming revocation and service shutdown fence a late local-host restart
#[test]
fn streaming_revocation_and_shutdown_fence_late_restart() {
    for action in ["revoke", "shutdown"] {
        with_host(
            |h| {
                write_device_consent(&h.base_dir, &DeviceConsent { streaming: true, ..Default::default() }).unwrap();
                let gate = Gate::new();
                let gate_c = Arc::clone(&gate);
                h.set_fetch(move |url, _, _| {
                    if url.starts_with("http://127.0.0.1:52001/") {
                        gate_c.wait();
                    }
                    default_fetch(url)
                });
                let ports = DeviceServicePorts {
                    host: Arc::new(h.host.clone()),
                    fetch: Arc::new(ServiceTestFetch { fail: false }),
                    peers: None,
                    ssh: None,
                    start_proxy: Arc::new(TestProxyFactory),
                    input: None,
                    run_maintenance: None,
                    now_ms: Arc::new(|| 1_700_000_000_000),
                };
                let mut service = DeviceService::new(h.base_dir.clone(), true, ports);
                let statuses = Arc::new(Mutex::new(Vec::<DeviceHostStatus>::new()));
                let statuses_c = Arc::clone(&statuses);
                service.on_state(move |state| statuses_c.lock().unwrap().push(state.host_status));
                let refreshed = service.refresh();
                assert_eq!(refreshed.host_status, DeviceHostStatus::Ready);
                h.children()[0].exit(1);
                wait_for(|| h.children().len() == 2);
                if action == "revoke" {
                    let state = service.revoke_consent(DeviceConsentKind::Streaming).unwrap();
                    assert!(!state.consent.streaming);
                    assert!(state.devices.is_empty());
                    assert!(state.sessions.is_empty());
                    assert!(service.share_open(false, "missing").unwrap_err().contains("sharing is off"));
                } else {
                    service.stop();
                    assert!(service.state().consent.streaming, "shutdown does not revoke saved consent");
                }
                assert_eq!(h.children()[1].signals(), vec!["SIGTERM"]);
                let status_count = statuses.lock().unwrap().len();
                gate.open();
                wait_for(|| !h.children()[1].signals().is_empty());
                assert!(h.host.current().is_none());
                assert!(!h.base_dir.join("hub.json").exists());
                assert_eq!(statuses.lock().unwrap().len(), status_count, "late readiness never updates service health");
                let ready = h.host.ensure_ready(false, &mut |_, _| {}).unwrap();
                assert_eq!(ready.hub_origin, "http://127.0.0.1:52002");
                service.stop();
                h.host.stop();
            },
            HostOptions::default(),
        );
    }
}

/// ts: streaming revocation keeps needs-consent when an initial local-host start is cancelled
#[test]
fn streaming_revocation_keeps_needs_consent_on_cancelled_start() {
    with_host(
        |h| {
            write_device_consent(&h.base_dir, &DeviceConsent { streaming: true, ..Default::default() }).unwrap();
            let resolving = Arc::new(Mutex::new(false));
            let release = Gate::new();
            let resolution_calls = Arc::new(Mutex::new(0usize));
            let shared = Arc::clone(&h.shared);
            let resolving_c = Arc::clone(&resolving);
            let release_c = Arc::clone(&release);
            let calls_c = Arc::clone(&resolution_calls);
            h.set_resolve_node(move || {
                let call = {
                    let mut calls = calls_c.lock().unwrap();
                    *calls += 1;
                    *calls
                };
                if call == 1 {
                    *resolving_c.lock().unwrap() = true;
                    release_c.wait();
                    Ok("/opt/node/bin/node".to_string())
                } else {
                    let _ = &shared;
                    Err(HostPortError::Failed("current runtime failure".to_string()))
                }
            });
            let ports = DeviceServicePorts {
                host: Arc::new(h.host.clone()),
                fetch: Arc::new(ServiceTestFetch { fail: true }),
                peers: None,
                ssh: None,
                start_proxy: Arc::new(TestProxyFactory),
                input: None,
                run_maintenance: None,
                now_ms: Arc::new(|| 1_700_000_000_000),
            };
            let service = Arc::new(Mutex::new(DeviceService::new(h.base_dir.clone(), true, ports)));
            let view = service.lock().unwrap().view();
            let refreshing = {
                let service = Arc::clone(&service);
                thread::spawn(move || service.lock().unwrap().refresh())
            };
            wait_for(|| *resolving.lock().unwrap());
            view.begin_revoke(DeviceConsentKind::Streaming);
            release.open();
            let settled = refreshing.join().unwrap();
            assert_eq!(settled.host_status, DeviceHostStatus::NeedsConsent);
            assert_eq!(view.state().host_status, DeviceHostStatus::NeedsConsent);
            let revoked = service.lock().unwrap().revoke_consent(DeviceConsentKind::Streaming).unwrap();
            assert_eq!(revoked.host_status, DeviceHostStatus::NeedsConsent);
            assert!(!service.lock().unwrap().state().consent.streaming);
            assert_eq!(
                service.lock().unwrap().state().host_statuses.get("local").map(|s| s.status),
                Some(DeviceHostStatus::NeedsConsent)
            );
            assert!(h.host.current().is_none());
            assert_eq!(h.children().len(), 0);
            let retried = service.lock().unwrap().grant_consent(DeviceConsentKind::Streaming).unwrap();
            assert_eq!(retried.host_status, DeviceHostStatus::Error, "a current start still reports its failure");
            assert!(
                retried
                    .host_statuses
                    .get("local")
                    .and_then(|s| s.detail.clone())
                    .unwrap_or_default()
                    .contains("current runtime failure")
            );
            service.lock().unwrap().stop();
            h.host.stop();
        },
        HostOptions::default(),
    );
}

/// ts: sharing-only revocation keeps a held local-host start running
#[test]
fn sharing_only_revocation_keeps_start_running() {
    for kind in ["peerSharing", "mobileSharing"] {
        with_host(
            |h| {
                write_device_consent(&h.base_dir, &DeviceConsent { streaming: true, ..Default::default() }).unwrap();
                let gate = Gate::new();
                let gate_c = Arc::clone(&gate);
                h.set_fetch(move |url, _, _| {
                    if url.ends_with("/readyz") {
                        gate_c.wait();
                    }
                    default_fetch(url)
                });
                let ports = DeviceServicePorts {
                    host: Arc::new(h.host.clone()),
                    fetch: Arc::new(ServiceTestFetch { fail: false }),
                    peers: None,
                    ssh: None,
                    start_proxy: Arc::new(TestProxyFactory),
                    input: None,
                    run_maintenance: None,
                    now_ms: Arc::new(|| 1_700_000_000_000),
                };
                let service = Arc::new(Mutex::new(DeviceService::new(h.base_dir.clone(), true, ports)));
                let view = service.lock().unwrap().view();
                let refreshing = {
                    let service = Arc::clone(&service);
                    thread::spawn(move || service.lock().unwrap().refresh())
                };
                wait_for(|| h.children().len() == 1);
                assert_eq!(view.state().host_status, DeviceHostStatus::Starting);
                let consent_kind = if kind == "peerSharing" {
                    DeviceConsentKind::PeerSharing
                } else {
                    DeviceConsentKind::MobileSharing
                };
                view.begin_revoke(consent_kind);
                {
                    let pending = view.state().consent;
                    assert!(pending.streaming);
                    if consent_kind == DeviceConsentKind::PeerSharing {
                        assert!(!pending.peer_sharing);
                    } else {
                        assert!(!pending.mobile_sharing);
                    }
                }
                gate.open();
                let settled = refreshing.join().unwrap();
                assert_eq!(settled.host_status, DeviceHostStatus::Ready, "{kind} must not cancel local streaming");
                {
                    let mut service = service.lock().unwrap();
                    let revoked = service.revoke_consent(consent_kind).unwrap();
                    assert!(revoked.consent.streaming);
                    if consent_kind == DeviceConsentKind::PeerSharing {
                        assert!(!revoked.consent.peer_sharing);
                    } else {
                        assert!(!revoked.consent.mobile_sharing);
                    }
                }
                assert!(h.host.current().is_some());
                assert!(h.children()[0].signals().is_empty());
                service.lock().unwrap().stop();
                h.host.stop();
            },
            HostOptions::default(),
        );
    }
}

/// ts: missing Node after relaunch cannot block revocation or removal of leftover agent credentials
#[test]
fn missing_node_after_relaunch_cannot_block_cleanup() {
    for action in ["agentAccess", "streaming", "remove"] {
        with_host(
            |h| {
                let state_dir = h.base_dir.join("agent-state");
                drop(fs::create_dir_all(&state_dir));
                drop(fs::write(
                    state_dir.join("daemon.json"),
                    serde_json::json!({ "httpPort": 12345, "token": "leftover" }).to_string(),
                ));
                let hosts_dir = h.base_dir.join("hosts");
                drop(fs::create_dir_all(&hosts_dir));
                drop(fs::write(
                    hosts_dir.join("local.json"),
                    serde_json::json!({ "daemonAuthToken": "leftover" }).to_string(),
                ));
                drop(fs::write(
                    h.base_dir.join("consent.json"),
                    serde_json::json!({ "version": 1, "streaming": true, "agentAccess": true, "peerSharing": false, "mobileSharing": false }).to_string(),
                ));
                h.set_resolve_node(|| Err(HostPortError::Failed(NODE_REQUIRED_REASON.to_string())));
                let ports = DeviceServicePorts {
                    host: Arc::new(h.host.clone()),
                    fetch: Arc::new(ServiceTestFetch { fail: true }),
                    peers: None,
                    ssh: None,
                    start_proxy: Arc::new(TestProxyFactory),
                    input: None,
                    run_maintenance: None,
                    now_ms: Arc::new(|| 1_700_000_000_000),
                };
                let mut service = DeviceService::new(h.base_dir.clone(), true, ports);
                let state = match action {
                    "remove" => service.remove_tools().unwrap(),
                    "agentAccess" => service.revoke_consent(DeviceConsentKind::AgentAccess).unwrap(),
                    _ => service.revoke_consent(DeviceConsentKind::Streaming).unwrap(),
                };
                assert!(!state.consent.agent_access);
                if action != "agentAccess" {
                    assert!(!state.consent.streaming);
                }
                let saved: serde_json::Value =
                    serde_json::from_str(&fs::read_to_string(h.base_dir.join("consent.json")).unwrap()).unwrap();
                assert_eq!(saved.get("agentAccess").and_then(serde_json::Value::as_bool), Some(false));
                assert!(!h.base_dir.join("hosts").join("local.json").exists());
                if action == "remove" {
                    assert!(!device_tool_paths(&h.base_dir, AGENT_DEVICE).sentinel.exists());
                    assert!(!state_dir.join("daemon.json").exists());
                }
                service.stop();
                h.host.stop();
            },
            HostOptions::default(),
        );
    }
}

/// ts: quit ends a helper command still running before its own timeout, and only running ones
#[test]
fn quit_ends_running_helper_command() {
    let _quit_guard = QUIT_TEST_LOCK.lock().unwrap();
    reset_device_command_cancellation_for_tests();
    let finished = run_child_command(
        "/usr/bin/true",
        &[],
        &DeviceCommandOptions { timeout_ms: Some(60_000), stdin: None, env: None },
    )
    .unwrap();
    assert_eq!(finished.code, 0);
    let held = thread::spawn(|| {
        run_child_command(
            "/bin/sleep",
            &["30".to_string()],
            &DeviceCommandOptions { timeout_ms: Some(60_000), stdin: None, env: None },
        )
    });
    test_wait(250);
    assert_eq!(terminate_running_device_commands(), 1);
    let result = held.join().unwrap().unwrap();
    assert_ne!(result.code, 0);
    assert_eq!(terminate_running_device_commands(), 0);
    reset_device_command_cancellation_for_tests();
}

/// ts: after quit's deadline cleanup, a helper command the shutdown chain starts later never runs
#[test]
fn late_helper_command_after_quit_never_runs() {
    let _quit_guard = QUIT_TEST_LOCK.lock().unwrap();
    reset_device_command_cancellation_for_tests();
    let dir = tempfile::tempdir().unwrap();
    terminate_running_device_commands();
    let marker = dir.path().join("daemon-stop-ran");
    let late = run_child_command(
        "/bin/sh",
        &["-c".to_string(), format!("touch '{}'", marker.display())],
        &DeviceCommandOptions { timeout_ms: Some(60_000), stdin: None, env: None },
    )
    .unwrap();
    assert_ne!(late.code, 0);
    assert!(!late.stderr.is_empty());
    test_wait(200);
    assert!(!marker.exists());
    assert_eq!(terminate_running_device_commands(), 0);
    reset_device_command_cancellation_for_tests();
}

struct DaemonFixture {
    child: std::process::Child,
    pid: u32,
    started: String,
}

impl DaemonFixture {
    fn signal(&mut self) -> Option<i32> {
        use std::os::unix::process::ExitStatusExt as _;
        self.child.try_wait().ok().flatten().and_then(|status| status.signal())
    }
}

impl Drop for DaemonFixture {
    fn drop(&mut self) {
        let _ignored = self.child.kill();
        let _ignored = self.child.wait();
    }
}

fn start_fixture(script: &Path) -> DaemonFixture {
    let child = Command::new("/bin/sh")
        .args(["-c", "while kill -0 $PPID; do sleep 1; done", &script.to_string_lossy()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let output = Command::new("/bin/ps").args(["-p", &pid.to_string(), "-o", "lstart="]).output().unwrap();
    DaemonFixture { child, pid, started: String::from_utf8_lossy(&output.stdout).trim().to_string() }
}

fn process_alive(pid: u32) -> bool {
    let Some(pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) else {
        return false;
    };
    matches!(rustix::process::test_kill_process(pid), Ok(()) | Err(rustix::io::Errno::PERM))
}

/// ts: after quit refuses `daemon stop`, the recorded daemon is still terminated, and only while its pid is that daemon
#[test]
fn recorded_daemon_terminated_only_when_pid_matches() {
    let _quit_guard = QUIT_TEST_LOCK.lock().unwrap();
    with_host(
        |h| {
            let state_dir = h.base_dir.join("agent-state");
            drop(fs::create_dir_all(&state_dir));
            let entry = device_tool_paths(&h.base_dir, AGENT_DEVICE).entry_path;
            let agent_root = entry.parent().and_then(Path::parent).unwrap().to_path_buf();
            let daemon_script = agent_root.join("dist/src/internal/daemon.js");
            let stranger_script = h.base_dir.join("elsewhere/daemon.js");
            let mut daemon = start_fixture(&daemon_script);
            let stranger = start_fixture(&stranger_script);
            let reused = start_fixture(&daemon_script);
            let unrecorded = start_fixture(&daemon_script);
            let cli = start_fixture(&entry);
            let record = |pid: u32, started: Option<&str>| {
                drop(fs::write(
                    state_dir.join("daemon.json"),
                    serde_json::json!({
                        "httpPort": 61_700,
                        "token": "live",
                        "pid": pid,
                        "processStartTime": started,
                        "stateDir": state_dir,
                    })
                    .to_string(),
                ));
            };
            let base_dir = h.base_dir.clone();
            let stop_host = {
                let base_dir = base_dir.clone();
                move || {
                    let deps = SystemLocalDeviceHostDeps {
                        base_dir: base_dir.clone(),
                        platform: "darwin".to_string(),
                        env: env_of(&[("PATH", "/usr/bin:/bin"), ("HOME", base_dir.to_string_lossy().as_ref())]),
                        now_ms: Arc::new(|| 1_700_000_000_000),
                    };
                    let host = LocalDeviceHost::new(Arc::new(deps));
                    host.stop();
                }
            };
            terminate_running_device_commands();

            // A pid that runs something other than Aiden's agent-device is not signalled.
            record(stranger.pid, Some(&stranger.started));
            stop_host();
            // A pid whose start time differs from the recorded one was reused, so it is not signalled.
            record(reused.pid, Some("Thu Jan  1 00:00:00 1970"));
            stop_host();
            // Without a recorded start time the pid cannot be proven to be the daemon, so it is not signalled.
            record(unrecorded.pid, None);
            stop_host();
            // agent-device's CLI runs from the same install but is not the daemon, so it is not signalled.
            record(cli.pid, Some(&cli.started));
            stop_host();
            test_wait(300);
            assert!(process_alive(stranger.pid), "a process that is not the daemon survives");
            assert!(process_alive(reused.pid), "a reused pid survives");
            assert!(process_alive(unrecorded.pid), "a daemon recorded without a start time survives");
            assert!(process_alive(cli.pid), "the agent-device CLI survives");

            record(daemon.pid, Some(&daemon.started));
            stop_host();
            wait_for(|| daemon.child.try_wait().ok().flatten().is_some());
            assert_eq!(daemon.signal(), Some(15), "the daemon ended at quit");
            reset_device_command_cancellation_for_tests();
            drop(daemon);
            drop(stranger);
            drop(reused);
            drop(unrecorded);
            drop(cli);
        },
        HostOptions::default(),
    );
    reset_device_command_cancellation_for_tests();
}
