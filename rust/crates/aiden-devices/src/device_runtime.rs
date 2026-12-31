//! Real simulator/device service orchestration (`createDeviceService` in
//! `main/services/devices/device-service.ts`) with injectable host, hub, peer, SSH and proxy ports.
//!
//! Production ports invoke real `xcrun simctl`, `adb`, `emulator`, `node`, `npm` and `ssh` binaries
//! only on explicit user or agent action; tests inject fakes through [`DeviceServicePorts`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::android_device_actions::{is_emulator_serial, read_android_device_settings, run_android_device_action};
use crate::android_device_feature_actions::{
    ANDROID_TEXT_CHUNK_BYTES, AndroidEraseDeps, chunk_device_text, erase_android_emulator,
};
use crate::device_actions::{
    DeviceCommandOptions, DeviceCommandResult, DeviceHostContext, DeviceHostHelpers, read_device_settings,
    run_device_action,
};
use crate::device_hub_proxy::{DeviceHubProxyServer, ProxyHubTarget, renderer_proxy_origins};
use crate::device_recording::{
    ChildExit, DeviceRecorder, DeviceRecorderDeps, DeviceRecordingStart, RecorderChild, RecorderSignal,
};
use crate::device_tool_maintenance::{DeviceToolMaintenanceError, ToolMaintenancePolicy, ToolMaintenanceSpec};
use crate::device_toolchain::{
    AGENT_DEVICE, DEVICE_HUB, NODE_REQUIRED_REASON, ToolSpec, default_login_shell_lookup, device_tool_paths,
    ensure_tool, installed_tool_versions, is_executable_file, is_tool_installed, resolve_device_node, resolve_npm,
    run_npm_process,
};
use crate::peer_devices::{DevicePeerHost, PeerDeviceError, PeerSimulator, PeerSimulatorListing};
use crate::shared::{
    DEVICE_ID_PATTERN, DeviceActionInput, DeviceClipboardCheck, DeviceConsent, DeviceConsentKind, DeviceHostCheck,
    DeviceHostInfo, DeviceHostKind, DeviceHostState, DeviceHostStatus, DeviceKind, DevicePlatform,
    DevicePlatformAvailability, DeviceRecordingInfo, DeviceRecordingStopReason, DeviceServiceState, DeviceSession,
    DeviceSessionOpenedBy, DeviceSettings, DeviceStreamGrant, DeviceSummary, DeviceToolId, DeviceToolInfo,
    DeviceToolVersion, DeviceToolVersions, DeviceToolchainState, LOCAL_DEVICE_HOST_ID, SshDeviceHostConfig,
    check_device_clipboard_str, device_action_supported, device_tool_install_message, tool_needs_update,
    update_ssh_device_hosts,
};
use crate::ssh_device_host::{
    classify_ssh_script_failure, parse_ssh_probe_output, parse_ssh_start_output, ssh_script_args, ssh_tunnel_args,
};
use crate::ssh_device_script::{SshDeviceScriptMode, remote_device_script};
use crate::ssh_host_store::{SshHostToolConsent, StoredSshHosts, read_ssh_hosts, write_ssh_hosts};

pub const DEVICE_BOOT_TIMEOUT_MS: u64 = 3 * 60_000;
pub const HUB_REQUEST_TIMEOUT_MS: u64 = 30_000;
pub const SIMCTL_LIST_TIMEOUT_MS: u64 = 30_000;
pub const SIMCTL_SHUTDOWN_TIMEOUT_MS: u64 = 60_000;
pub const ANDROID_LIST_TIMEOUT_MS: u64 = 45_000;
pub const ANDROID_SHUTDOWN_TIMEOUT_MS: u64 = 90_000;
pub const SSH_STOP_BUDGET_MS: u64 = 5_000;
/// The exit code of a command that was stopped at its time limit.
pub const TIMED_OUT_EXIT: i32 = 124;
pub const STREAMING_OFF: &str = "Set up simulator streaming first.";
pub const AGENT_ACCESS_OFF: &str = "Agent access to simulators is off. Ask the user to allow it in the Simulator tab.";
pub const SSH_IDLE_DETAIL: &str = "Not connected. Aiden connects only when you ask.";
const DEFAULT_RUN_TIMEOUT_MS: u64 = 20_000;
const COMMAND_KILL_GRACE: Duration = Duration::from_secs(3);
const COMMAND_OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
const HUB_TEXT_TIMEOUT_MS: u64 = 10_000;
/// How long one read of a live event feed lasts; the drawer reads a snapshot, not the stream.
const EVENT_LOG_READ_MS: u64 = 1_500;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostReady {
    pub node_path: String,
    pub hub_origin: String,
    pub helpers: DeviceHostHelpers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDeviceReady {
    pub base_url: String,
    pub token: String,
    pub entry_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPortError {
    ToolsMissing(String),
    Unavailable(String),
    Failed(String),
}

impl HostPortError {
    pub fn message(&self) -> String {
        match self {
            Self::ToolsMissing(tool) => format!("{tool} is not installed."),
            Self::Unavailable(reason) => reason.clone(),
            Self::Failed(message) => message.clone(),
        }
    }
}

/// Runs one external command (`xcrun`, `adb`, `emulator`, `node`, `ps`, …).
pub trait DeviceProcessRunner: Send + Sync {
    fn run(
        &self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String>;
}

#[derive(Debug, Default)]
pub struct SystemProcessRunner;

/// Real elapsed time for child processes and sockets; the service's own clock is injected.
#[expect(clippy::disallowed_methods, reason = "timeouts of real processes and sockets, not app time")]
fn monotonic_now() -> Instant {
    Instant::now()
}

/// The bytes a pipe produced so far, and a signal sent once it reached its end.
type DrainedPipe = (Arc<Mutex<Vec<u8>>>, std::sync::mpsc::Receiver<()>);

/// Keeps reading a child's pipe into a bounded tail, so a chatty child never blocks on a full pipe.
fn drain_pipe(mut pipe: impl Read + Send + 'static) -> DrainedPipe {
    let output = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&output);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 16 * 1024];
        while let Ok(read) = pipe.read(&mut chunk) {
            if read == 0 {
                break;
            }
            if let Ok(mut bytes) = sink.lock() {
                bytes.extend_from_slice(&chunk[..read]);
                let excess = bytes.len().saturating_sub(COMMAND_OUTPUT_LIMIT);
                if excess > 0 {
                    bytes.drain(..excess);
                }
            }
        }
        let _ignored = done_tx.send(());
    });
    (output, done_rx)
}

/// Signals a process by pid; a pid that is already gone is not an error.
fn signal_pid(pid: u32, signal: rustix::process::Signal) {
    if let Some(pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) {
        let _ignored = rustix::process::kill_process(pid, signal);
    }
}

impl DeviceProcessRunner for SystemProcessRunner {
    /// `runChildCommand`: a command that cannot start ends with 127, one that outlives its timeout
    /// gets SIGTERM (then SIGKILL) and ends with 124.
    fn run(
        &self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        let mut cmd = Command::new(command);
        cmd.args(args);
        if let Some(env) = &options.env {
            cmd.env_clear().envs(env);
        }
        cmd.stdin(if options.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = match aiden_core::spawn_lock::spawn(&mut cmd) {
            Ok(child) => child,
            Err(error) => {
                return Ok(DeviceCommandResult { stdout: String::new(), stderr: error.to_string(), code: 127 });
            }
        };
        if let Some(input) = options.stdin.clone()
            && let Some(mut stdin) = child.stdin.take()
        {
            // A child that never reads its input must not hold the caller past the timeout.
            std::thread::spawn(move || drop(stdin.write_all(input.as_bytes())));
        }
        let stdout = child.stdout.take().map(drain_pipe);
        let stderr = child.stderr.take().map(drain_pipe);
        let timeout = Duration::from_millis(options.timeout_ms.unwrap_or(DEFAULT_RUN_TIMEOUT_MS));
        let started = monotonic_now();
        let mut terminated = false;
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                break status;
            }
            let elapsed = started.elapsed();
            if elapsed >= timeout && !terminated {
                terminated = true;
                signal_pid(child.id(), rustix::process::Signal::TERM);
            } else if elapsed >= timeout + COMMAND_KILL_GRACE {
                drop(child.kill());
            }
            wait_ms(if elapsed < Duration::from_millis(200) { 5 } else { 25 });
        };
        let collect = |pipe: Option<DrainedPipe>| {
            pipe.map(|(bytes, done)| {
                // A grandchild may keep the pipe open; what the command itself wrote is already here.
                let _ignored = done.recv_timeout(Duration::from_secs(1));
                bytes.lock().map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default()
            })
            .unwrap_or_default()
        };
        Ok(DeviceCommandResult {
            stdout: collect(stdout),
            stderr: collect(stderr),
            code: if terminated { TIMED_OUT_EXIT } else { status.code().unwrap_or(TIMED_OUT_EXIT) },
        })
    }
}

/// Hears a supervised hub's health: `restarting`, `ready` or `failed`, and why.
pub type HostHealthListener = Box<dyn FnMut(&str, Option<&str>) + Send>;

/// The local Mac device host (mirrors `DeviceHost` in `device-host.ts`).
pub trait LocalDeviceHostPort: Send + Sync {
    fn id(&self) -> &str {
        LOCAL_DEVICE_HOST_ID
    }
    fn platform_availability(&self, platform: DevicePlatform) -> DevicePlatformAvailability;
    fn hub_installed(&self) -> bool;
    fn agent_installed(&self) -> bool;
    fn current(&self) -> Option<HostReady>;
    fn ensure_ready(
        &self,
        allow_install: bool,
        on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError>;
    fn ensure_agent_ready(&self, allow_install: bool) -> Result<AgentDeviceReady, HostPortError>;
    /// `installTool(tool)`: installs one pinned helper. `None` leaves the install to the service.
    fn install_tool(&self, _tool: DeviceToolId) -> Option<Result<(), String>> {
        None
    }
    fn run(&self, command: &str, args: &[String], timeout_ms: Option<u64>) -> Result<DeviceCommandResult, String>;
    /// [`Self::run`] with the command's standard input and extra environment.
    fn run_with(
        &self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        self.run(command, args, options.timeout_ms)
    }
    /// The environment host commands run with (the Android SDK's tools on PATH), when it differs.
    fn command_env(&self) -> Option<HashMap<String, String>> {
        None
    }
    fn stop_agent(&self);
    fn stop(&self);
    /// The part of [`Self::stop`] that never waits: refuses the start that is running and signals the
    /// hub. [`DeviceServiceView::begin_revoke`] calls it on the user's thread, so the helpers that take
    /// seconds to end are left to the queued revoke's own `stop`.
    fn interrupt(&self) {}
    /// Reports the supervised hub's restarts (`onHealth`): `restarting`, `ready` or `failed`.
    fn on_health(&self, _listener: HostHealthListener) {}
    fn running_hub_version(&self) -> Option<String> {
        self.current().map(|_| DEVICE_HUB.version.to_string())
    }
    fn running_agent_version(&self) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchResponse {
    pub ok: bool,
    pub status: u16,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

impl FetchResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

pub trait DeviceFetchPort: Send + Sync {
    fn fetch(&self, method: &str, url: &str, body: Option<&[u8]>, timeout_ms: u64) -> Result<FetchResponse, String>;
    /// Reads what an endless feed (Server-Sent Events) sends within `window_ms`, then leaves it.
    fn fetch_feed(&self, url: &str, window_ms: u64) -> Result<FetchResponse, String> {
        self.fetch("GET", url, None, window_ms)
    }
}

pub trait DeviceProxyHandle: Send {
    fn mint_grant(&mut self, now_ms: i64) -> DeviceStreamGrant;
    fn close_host(&mut self, host_id: &str);
    fn close(&mut self);
}

/// Resolves a device host id to its hub origin while the hub is running.
pub type HubResolver = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub trait DeviceProxyFactory: Send + Sync {
    fn start(&self, resolve_hub: HubResolver) -> Result<Box<dyn DeviceProxyHandle>, String>;
}

pub trait DevicePeerService: Send + Sync {
    fn hosts(&self) -> Vec<DevicePeerHost>;
    fn list(&self, host_id: &str) -> Result<Option<PeerSimulatorListing>, PeerDeviceError>;
    fn open(&self, host_id: &str, device_id: &str) -> Result<PeerSimulator, PeerDeviceError>;
    fn shutdown(&self, host_id: &str, device_id: &str) -> Result<(), PeerDeviceError>;
    fn settings(&self, host_id: &str, device_id: &str) -> Result<DeviceSettings, PeerDeviceError>;
    fn action(&self, host_id: &str, input: &DeviceActionInput) -> Result<DeviceSettings, PeerDeviceError>;
    fn screenshot(&self, host_id: &str, device_id: &str, platform: DevicePlatform) -> Result<Vec<u8>, String>;
    fn upstream_origin(&self, host_id: &str) -> Option<String>;
}

pub struct SshHostRuntime {
    pub config: SshDeviceHostConfig,
    pub state: DeviceHostState,
    pub devices: Vec<DeviceSummary>,
    pub tool_inspection_error: Option<String>,
    pub host: Arc<dyn SshHostPort>,
}

pub trait SshHostPort: Send + Sync {
    fn ensure_ready(
        &self,
        allow_install: bool,
        on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError>;
    fn ensure_agent_ready(
        &self,
        allow_install: bool,
        on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<AgentDeviceReady, HostPortError>;
    fn inspect(&self) -> Result<DeviceHostCheck, String>;
    fn current(&self) -> Option<HostReady>;
    fn run(&self, command: &str, args: &[String], timeout_ms: Option<u64>) -> Result<DeviceCommandResult, String>;
    /// [`Self::run`] with the command's standard input.
    fn run_with(
        &self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        self.run(command, args, options.timeout_ms)
    }
    fn tools(&self) -> Option<DeviceToolVersions>;
    fn stop_agent(&self);
    fn stop(&self);
}

pub trait DeviceSshPort: Send + Sync {
    fn create(&self, config: &SshDeviceHostConfig) -> Arc<dyn SshHostPort>;
    fn is_local_target(&self, config: &SshDeviceHostConfig) -> bool;
}

pub trait DeviceInputPort: Send + Sync {
    fn send(&self, host_id: &str, device_id: &str, event: &str) -> Result<(), String>;
}

pub trait DeviceMaintenancePort: Send + Sync {
    fn run(
        &self,
        node_path: &str,
        tools_root: &Path,
        specs: &[ToolMaintenanceSpec],
        policy: ToolMaintenancePolicy,
    ) -> Result<Vec<String>, DeviceToolMaintenanceError>;
}

/// Injectable screen-recording port backed by [`DeviceRecorder`] in production and fakes in tests.
pub trait DeviceRecorderPort: Send + Sync {
    fn start(
        &self,
        chat_id: &str,
        host_id: &str,
        device_id: &str,
        platform: DevicePlatform,
    ) -> Result<DeviceRecordingInfo, String>;
    fn stop(&self, id: &str, reason: DeviceRecordingStopReason) -> Result<DeviceRecordingInfo, String>;
    fn list(&self) -> Vec<DeviceRecordingInfo>;
    fn discard_for_device(&self, host_id: &str, device_id: &str);
    /// Hands a finished recording's file to the caller, who then moves or deletes it.
    fn take(&self, _id: &str) -> Option<(DeviceRecordingInfo, PathBuf)> {
        None
    }
    /// Drops a recording and its file.
    fn discard(&self, _id: &str) {}
    fn terminate_all(&self);
}

/// Everything `DeviceService` reaches outside this process. Tests pass fakes; production passes
/// [`DeviceServicePorts::production`].
#[derive(Clone)]
pub struct DeviceServicePorts {
    pub host: Arc<dyn LocalDeviceHostPort>,
    pub fetch: Arc<dyn DeviceFetchPort>,
    pub peers: Option<Arc<dyn DevicePeerService>>,
    pub ssh: Option<Arc<dyn DeviceSshPort>>,
    pub start_proxy: Arc<dyn DeviceProxyFactory>,
    pub input: Option<Arc<dyn DeviceInputPort>>,
    pub run_maintenance: Option<Arc<dyn DeviceMaintenancePort>>,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRevealTarget {
    pub host_id: String,
    pub device_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedSimulatorListing {
    pub sharing: bool,
    pub status: DeviceHostStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub devices: Vec<DeviceSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_device_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedSimulator {
    pub host_id: String,
    pub id: String,
    pub name: String,
    pub platform: DevicePlatform,
    pub version: String,
    pub booted: bool,
    pub kind: DeviceKind,
}

impl From<DeviceSummary> for SharedSimulator {
    fn from(d: DeviceSummary) -> Self {
        Self {
            host_id: d.host_id,
            id: d.id,
            name: d.name,
            platform: d.platform,
            version: d.version,
            booted: d.booted,
            kind: d.kind,
        }
    }
}

#[derive(Clone)]
struct PeerEntry {
    name: String,
    state: DeviceHostState,
    devices: Vec<DeviceSummary>,
}

enum ProxyError {
    Denied(String),
}

impl std::fmt::Display for ProxyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied(message) => write!(f, "{message}"),
        }
    }
}

struct ProxyState {
    handle: Box<dyn DeviceProxyHandle>,
}

/// What other threads read while a device job (an install, a boot) holds the service lock: the
/// newest published state, the agent shim folder and what each audience may reach.
///
/// Reading never waits for the service. [`DeviceServiceView::begin_revoke`] takes effect at once,
/// so turning a consent off does not wait behind the job that is running.
///
/// Lock order: no code here calls the host or a listener while it holds the view's own lock.
#[derive(Default)]
pub struct DeviceServiceView {
    state: Mutex<ViewState>,
    /// `onState`. A hub restart and a close are announced from here, so a listener must not lock the
    /// service: the job that holds it may be waiting to announce as well.
    listeners: Mutex<Vec<StateListener>>,
}

type StateListener = Box<dyn FnMut(&DeviceServiceState) + Send>;

impl std::fmt::Debug for DeviceServiceView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceServiceView").field("state", &self.lock().state).finish_non_exhaustive()
    }
}

/// A close the service has not applied to its own sessions yet: a whole chat, or one device in it.
#[derive(Clone)]
struct PendingClose {
    chat_id: String,
    device: Option<(String, String)>,
}

impl PendingClose {
    fn covers(&self, session: &DeviceSession) -> bool {
        session.chat_id == self.chat_id
            && self
                .device
                .as_ref()
                .is_none_or(|(host_id, device_id)| *host_id == session.host_id && *device_id == session.device_id)
    }
}

#[derive(Default)]
struct ViewState {
    state: Option<Arc<DeviceServiceState>>,
    shim_dir: Option<PathBuf>,
    sharing: [bool; 2],
    local_host_id: String,
    /// Revokes the user asked for that the service has not applied yet, per consent.
    revoking: [u32; 4],
    /// The local host itself, so its hub is asked for and never remembered: a hub that crashed or
    /// restarted has another port, and its old one may already belong to another program.
    host: Option<Arc<dyn LocalDeviceHostPort>>,
    /// The newest hub health the service has not applied to its own status yet.
    health: Option<(DeviceHostStatus, Option<String>)>,
    /// Closes the service has not applied to its own sessions yet.
    pending_closes: Vec<PendingClose>,
    /// Close serials per session key and per chat, bumped by closes that arrive while a job holds
    /// the service so an in-flight open can see that the user closed it first.
    closes: HashMap<String, u64>,
}

fn consent_slot(kind: DeviceConsentKind) -> usize {
    match kind {
        DeviceConsentKind::Streaming => 0,
        DeviceConsentKind::AgentAccess => 1,
        DeviceConsentKind::PeerSharing => 2,
        DeviceConsentKind::MobileSharing => 3,
    }
}

impl DeviceServiceView {
    fn lock(&self) -> std::sync::MutexGuard<'_, ViewState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells every `onState` listener about `state`. Never called with the view's state locked.
    fn announce(&self, state: &DeviceServiceState) {
        for listener in self.listeners.lock().unwrap_or_else(PoisonError::into_inner).iter_mut() {
            listener(state);
        }
    }

    /// The newest published state. A consent being revoked already reads as off.
    pub fn state(&self) -> DeviceServiceState {
        let view = self.lock();
        let mut state = view.state.as_deref().cloned().unwrap_or_else(empty_snapshot);
        let off = |kind| view.revoking[0] > 0 || view.revoking[consent_slot(kind)] > 0;
        state.consent.streaming &= !off(DeviceConsentKind::Streaming);
        state.consent.agent_access &= !off(DeviceConsentKind::AgentAccess);
        state.consent.peer_sharing &= !off(DeviceConsentKind::PeerSharing);
        state.consent.mobile_sharing &= !off(DeviceConsentKind::MobileSharing);
        state
    }

    /// Whether paired desktops (or phones, when `mobile`) may reach this Mac's simulators now.
    pub fn sharing(&self, mobile: bool) -> bool {
        let view = self.lock();
        view.sharing[usize::from(mobile)] && view.revoking[0] == 0 && view.revoking[if mobile { 3 } else { 2 }] == 0
    }

    /// The local devices an audience may reach; empty while its sharing is off.
    pub fn shared_device_ids(&self, mobile: bool) -> HashSet<String> {
        if !self.sharing(mobile) {
            return HashSet::new();
        }
        let view = self.lock();
        view.state.as_ref().map_or_else(HashSet::new, |state| {
            state.devices.iter().filter(|d| d.host_id == view.local_host_id).map(|d| d.id.clone()).collect()
        })
    }

    /// The `agent-device` shim folder while agent access holds.
    pub fn agent_shim_dir(&self) -> Option<PathBuf> {
        let view = self.lock();
        if view.revoking[0] > 0 || view.revoking[1] > 0 { None } else { view.shim_dir.clone() }
    }

    /// Turns `kind` off for every reader now. Call once per [`DeviceService::revoke_consent`]
    /// that is about to be queued; the revoke itself ends it.
    pub fn begin_revoke(&self, kind: DeviceConsentKind) {
        let host = {
            let mut view = self.lock();
            view.revoking[consent_slot(kind)] += 1;
            if kind == DeviceConsentKind::Streaming { view.host.clone() } else { None }
        };
        if let Some(host) = host {
            host.interrupt();
        }
    }

    /// Whether a revoke that covers `kind` is waiting for the service.
    fn revoke_pending(&self, kind: DeviceConsentKind) -> bool {
        let view = self.lock();
        view.revoking[0] > 0 || view.revoking[consent_slot(kind)] > 0
    }

    fn end_revoke(&self, kind: DeviceConsentKind) {
        let mut view = self.lock();
        let slot = &mut view.revoking[consent_slot(kind)];
        *slot = slot.saturating_sub(1);
    }

    /// Closes one session now, while a long device job may hold the service lock. Bumps the close
    /// serial an in-flight [`DeviceService::open`] checks, and removes the session from the
    /// published view state at once.
    pub fn close_session(&self, chat_id: &str, host_id: &str, device_id: &str) {
        self.close_now(
            local_session_key(chat_id, host_id, device_id),
            PendingClose { chat_id: chat_id.to_string(), device: Some((host_id.to_string(), device_id.to_string())) },
        );
    }

    /// Closes every session of a chat now, while a long device job may hold the service lock.
    pub fn close_chat(&self, chat_id: &str) {
        self.close_now(chat_close_key(chat_id), PendingClose { chat_id: chat_id.to_string(), device: None });
    }

    fn close_now(&self, key: String, close: PendingClose) {
        let changed = {
            let mut view = self.lock();
            bump_close_in(&mut view.closes, key);
            let changed =
                view.state.as_mut().filter(|state| state.sessions.iter().any(|s| close.covers(s))).map(|state| {
                    let mut next = (**state).clone();
                    next.sessions.retain(|s| !close.covers(s));
                    *state = Arc::new(next);
                    Arc::clone(state)
                });
            // Applied to the service's own sessions before it publishes again, so progress from the
            // running job never brings a closed session back.
            view.pending_closes.push(close);
            changed
        };
        if let Some(state) = changed {
            self.announce(&state);
        }
    }

    /// A supervised hub restart (`host.onHealth`). It arrives on the host's own thread.
    fn hub_health(&self, health: &str, detail: Option<&str>) {
        let next = match health {
            "restarting" => (DeviceHostStatus::Starting, Some("Restarting the device hub…".to_string())),
            "ready" => (DeviceHostStatus::Ready, None),
            _ => (DeviceHostStatus::Error, detail.map(str::to_string)),
        };
        let state = {
            let mut view = self.lock();
            if view.revoking[0] > 0 {
                return;
            }
            let host_id = view.local_host_id.clone();
            let Some(state) = view.state.as_mut().filter(|state| state.consent.streaming) else {
                return;
            };
            let mut shown = (**state).clone();
            shown.host_status = next.0;
            shown.unavailable_reason = None;
            shown.host_statuses.insert(host_id.clone(), DeviceHostState { status: next.0, detail: next.1.clone() });
            for host in shown.hosts.iter_mut().filter(|host| host.id == host_id) {
                host.status = next.0;
                host.detail = next.1.clone();
            }
            *state = Arc::new(shown);
            let state = Arc::clone(state);
            view.health = Some(next);
            state
        };
        self.announce(&state);
    }

    /// The local hub origin reachable by `mobile` (or paired desktops) without waiting for the
    /// service lock, so a new remote stream never blocks behind an install or boot.
    pub fn hub_origin(&self, mobile: bool) -> Option<String> {
        if !self.sharing(mobile) {
            return None;
        }
        let host = self.lock().host.clone();
        let origin = host?.current()?.hub_origin;
        // A revoke may have landed while the host answered.
        self.sharing(mobile).then_some(origin)
    }

    fn close_count(&self, chat_id: &str, host_id: &str, device_id: &str) -> u64 {
        let view = self.lock();
        close_count_in(&view.closes, chat_id, host_id, device_id)
    }

    fn bump_close(&self, key: String) {
        bump_close_in(&mut self.lock().closes, key);
    }
}

fn close_count_in(closes: &HashMap<String, u64>, chat_id: &str, host_id: &str, device_id: &str) -> u64 {
    closes.get(&local_session_key(chat_id, host_id, device_id)).copied().unwrap_or(0)
        + closes.get(&chat_close_key(chat_id)).copied().unwrap_or(0)
}

fn bump_close_in(closes: &mut HashMap<String, u64>, key: String) {
    let count = closes.entry(key).or_insert(0);
    *count += 1;
}

/// The device service: consent, host lifecycle, local/peer/SSH listings, sessions, actions,
/// screenshot/stream grants and sharing hosts.
pub struct DeviceService {
    pub base_dir: PathBuf,
    pub enabled: bool,
    pub ports: DeviceServicePorts,
    pub consent: DeviceConsent,
    pub host_status: DeviceHostStatus,
    pub host_detail: Option<String>,
    pub unavailable_reason: Option<String>,
    pub platforms: Option<Vec<DevicePlatformAvailability>>,
    pub devices: Vec<DeviceSummary>,
    peers: Vec<(String, PeerEntry)>,
    pub sessions: Vec<DeviceSession>,
    ssh: Vec<SshHostRuntime>,
    /// The SSH hosts the stream proxy may reach, by id, kept in step with `ssh`.
    live_ssh: Arc<Mutex<HashMap<String, Arc<dyn SshHostPort>>>>,
    pub ssh_store: StoredSshHosts,
    ports_env: Mutex<HashMap<String, String>>,
    local_tools: Option<DeviceToolVersions>,
    local_tools_error: Option<String>,
    shim_dir: Option<PathBuf>,
    consent_epoch: u64,
    streaming_epoch: u64,
    peer_epoch: u64,
    ssh_epoch: u64,
    proxy: Option<ProxyState>,
    recorder: Option<Arc<dyn DeviceRecorderPort>>,
    loaded: bool,
    snapshot: DeviceServiceState,
    view: Arc<DeviceServiceView>,
    #[allow(clippy::type_complexity)]
    reveal_listeners: Vec<(u64, Box<dyn FnMut(&str, Option<&DeviceRevealTarget>) + Send>)>,
    reveal_next_id: u64,
    #[allow(clippy::type_complexity)]
    sharing_listeners: [Vec<Box<dyn FnMut(bool) + Send>>; 2],
    sharing_was: [bool; 2],
}

fn wait_ms(ms: u64) {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let _ignored = rx.recv_timeout(Duration::from_millis(ms));
    drop(tx);
}

/// Replaces `path` atomically with an owner-only file; it holds the agent daemon's token.
fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| fs::rename(&temp, path));
    written.map_err(|error| {
        drop(fs::remove_file(&temp));
        error.to_string()
    })
}

/// `agentDeviceLauncherSource`: refuses to drive a device without the flags `device_open` returned.
fn agent_device_launcher_source(node: &str, entry: &str) -> String {
    let node_dir = Path::new(node).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    format!(
        r#"import {{ spawn }} from "node:child_process";
const args = process.argv.slice(2);
// Only agent-device's own help fast paths pass without device_open's flags.
const helpFlag = arg => arg === "--help" || arg === "-h";
const informational =
  (args.length === 1 && (helpFlag(args[0]) || ["help", "--version", "-V", "version"].includes(args[0]))) ||
  (args.length === 2 && (args[0] === "help" || helpFlag(args[1])));
const hasValue = flag => {{ const index = args.indexOf(flag); return index >= 0 && !!args[index + 1] && !args[index + 1].startsWith("--"); }};
if (!informational && !(hasValue("--config") && hasValue("--session"))) {{
  console.error("Call device_open first and include its --config and --session flags.");
  process.exit(1);
}}
// No empty PATH entry: it means the working folder, which is the person's repo here.
const PATH = [{node_dir}, ...(process.env.PATH ?? "").split(":")].filter(entry => entry !== "").join(":");
const env = {{ ...process.env, PATH, AGENT_DEVICE_NO_UPDATE_NOTIFIER: "1" }};
delete env.ELECTRON_RUN_AS_NODE;
delete env.AGENT_DEVICE_DAEMON_BASE_URL;
delete env.AGENT_DEVICE_DAEMON_AUTH_TOKEN;
delete env.AGENT_DEVICE_CONFIG;
const child = spawn({node}, [{entry}, ...args], {{ stdio: "inherit", env }});
child.on("error", error => {{ console.error(error.message); process.exitCode = 1; }});
child.on("exit", code => {{ process.exitCode = code ?? 1; }});
"#,
        node_dir = json!(node_dir),
        node = json!(node),
        entry = json!(entry),
    )
}

/// Writes `<base_dir>/bin/agent-device` and its launcher (`ensureAgentDeviceShim`); returns the
/// folder and the executable. An unchanged file is left alone and a changed one is replaced whole,
/// so a command another chat is starting never reads half a script.
pub fn ensure_agent_device_shim(base_dir: &Path, node: &str, entry: &str) -> Result<(PathBuf, PathBuf), String> {
    let bin_dir = base_dir.join("bin");
    fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
    let shim = bin_dir.join("agent-device");
    let launcher = bin_dir.join("agent-device-launcher.mjs");
    write_if_changed(&launcher, agent_device_launcher_source(node, entry).as_bytes(), 0o644)?;
    let script = format!(
        "#!/bin/sh\nunset ELECTRON_RUN_AS_NODE\nexec {} {} \"$@\"\n",
        crate::ssh_device_script::quote_remote_arg(node),
        crate::ssh_device_script::quote_remote_arg(&launcher.to_string_lossy())
    );
    write_if_changed(&shim, script.as_bytes(), 0o755)?;
    Ok((bin_dir, shim))
}

/// A stable file per host lets the daemon endpoint change without retargeting other commands.
pub fn agent_device_config_path(base_dir: &Path, host_id: &str) -> PathBuf {
    base_dir.join("hosts").join(host_id).join("agent.json")
}

/// One agent-device session per chat and device, so chats never share a device session.
pub fn agent_device_session(chat_id: &str, host_id: &str, device_id: &str) -> String {
    format!("aiden-{}", chat_hash(&format!("{chat_id}\0{host_id}\0{device_id}")))
}

/// Holds the daemon token, so it is owner-only and replaced atomically.
pub fn write_agent_device_config(path: &Path, base_url: &str, token: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let payload = json!({ "daemonBaseUrl": base_url, "daemonAuthToken": token });
    write_private_file(path, payload.to_string().as_bytes())
}

fn write_if_changed(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    if !fs::read(path).is_ok_and(|current| current == bytes) {
        let mut temporary = path.as_os_str().to_owned();
        temporary.push(format!(".{}.tmp", std::process::id()));
        let temporary = PathBuf::from(temporary);
        fs::write(&temporary, bytes)
            .and_then(|()| fs::set_permissions(&temporary, fs::Permissions::from_mode(mode)))
            .and_then(|()| fs::rename(&temporary, path))
            .map_err(|e| {
                drop(fs::remove_file(&temporary));
                e.to_string()
            })?;
        return Ok(());
    }
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())
}

fn local_session_key(chat_id: &str, host_id: &str, device_id: &str) -> String {
    format!("{chat_id}\0{host_id}\0{device_id}")
}

fn chat_close_key(chat_id: &str) -> String {
    format!("{chat_id}\0")
}

fn chat_hash(chat_id: &str) -> String {
    // Stable 24-hex-digit digest (FNV-1a 96 bits over 3 seeds) for per-chat screenshot dirs.
    let mut out = String::with_capacity(24);
    for seed in [0xcbf2_9ce4_8422_2325u64, 0x8422_2325_cbf2_9ce4, 0x9ce2_5e8f_4a17_c3d1] {
        let mut hash = seed;
        for byte in chat_id.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        out.push_str(&format!("{hash:016x}"));
    }
    out.truncate(24);
    out
}

/// Parses `xcrun simctl list devices --json`: available iOS simulators only, booted first.
pub fn parse_simctl_devices(stdout: &str, host_id: &str) -> Vec<DeviceSummary> {
    let Ok(parsed) = serde_json::from_str::<Value>(stdout) else {
        return Vec::new();
    };
    let Some(runtimes) = parsed.get("devices").and_then(Value::as_object) else {
        return Vec::new();
    };
    let runtime_re = regex::Regex::new(r"SimRuntime\.iOS-(\d+)-(\d+)(?:-(\d+))?$").ok();
    let Some(runtime_re) = runtime_re else {
        return Vec::new();
    };
    let mut devices: Vec<(DeviceSummary, [u32; 3])> = Vec::new();
    for (runtime, entries) in runtimes {
        let Some(caps) = runtime_re.captures(runtime) else {
            continue;
        };
        let Some(entries) = entries.as_array() else {
            continue;
        };
        let major = caps.get(1).and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
        let minor = caps.get(2).and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
        let patch = caps.get(3).and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
        let version = match caps.get(3) {
            Some(p) => format!("iOS {major}.{minor}.{}", p.as_str()),
            None => format!("iOS {major}.{minor}"),
        };
        for entry in entries {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            if obj.get("isAvailable").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            let Some(udid) = obj.get("udid").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(name) = obj.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            let type_id = obj.get("deviceTypeIdentifier").and_then(Value::as_str).unwrap_or_default();
            let identity = format!("{type_id} {name}");
            let kind = if identity.contains("iPad") {
                DeviceKind::Ipad
            } else if identity.contains("iPhone") {
                DeviceKind::Iphone
            } else {
                DeviceKind::Other
            };
            let booted = obj.get("state").and_then(Value::as_str) == Some("Booted");
            devices.push((
                DeviceSummary {
                    host_id: host_id.to_string(),
                    id: udid.to_string(),
                    name: name.to_string(),
                    platform: DevicePlatform::Ios,
                    version: version.clone(),
                    booted,
                    kind,
                },
                [major, minor, patch],
            ));
        }
    }
    devices.sort_by(|(left, lv), (right, rv)| {
        if left.booted != right.booted {
            return if left.booted { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater };
        }
        for index in 0..3 {
            let delta = rv[index].cmp(&lv[index]);
            if delta != std::cmp::Ordering::Equal {
                return delta;
            }
        }
        left.name.cmp(&right.name)
    });
    devices.into_iter().map(|(d, _)| d).collect()
}

/// Parses the hub's `/api/devices` emulators plus `emulator -list-avds` names.
pub fn parse_android_devices(hub_list: Option<&Value>, list_avds: &str, host_id: &str) -> Vec<DeviceSummary> {
    let mut devices: Vec<DeviceSummary> = Vec::new();
    if let Some(emulators) = hub_list.and_then(|v| v.get("emulators")).and_then(Value::as_array) {
        for entry in emulators {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            if obj.get("platform").and_then(Value::as_str) != Some("android") {
                continue;
            }
            if obj.get("physical").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(id) = obj.get("id").and_then(Value::as_str).filter(|id| DEVICE_ID_PATTERN.is_match(id)) else {
                continue;
            };
            let Some(name) = obj.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) else {
                continue;
            };
            if devices.iter().any(|d| d.id == id) {
                continue;
            }
            let version =
                obj.get("version").and_then(Value::as_str).filter(|v| !v.is_empty()).unwrap_or("Android").to_string();
            devices.push(DeviceSummary {
                host_id: host_id.to_string(),
                id: id.to_string(),
                name: name.to_string(),
                platform: DevicePlatform::Android,
                version,
                booted: obj.get("booted").and_then(Value::as_bool) == Some(true),
                kind: DeviceKind::Other,
            });
        }
    }
    for line in list_avds.lines() {
        let name = line.trim();
        if !DEVICE_ID_PATTERN.is_match(name) {
            continue;
        }
        if devices.iter().any(|d| d.name == name) {
            continue;
        }
        devices.push(DeviceSummary {
            host_id: host_id.to_string(),
            id: name.to_string(),
            name: name.to_string(),
            platform: DevicePlatform::Android,
            version: "Android".to_string(),
            booted: false,
            kind: DeviceKind::Other,
        });
    }
    devices.sort_by(|left, right| {
        if left.booted != right.booted {
            return if left.booted { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater };
        }
        left.name.cmp(&right.name)
    });
    devices
}

/// Boot failure classification (`classifyBootFailure`).
pub fn classify_boot_failure(error: &str) -> &'static str {
    let lower = error.to_ascii_lowercase();
    if lower.contains("not enough") || lower.contains("insufficient") || lower.contains("no space left") {
        return "disk_space";
    }
    if lower.contains("timed out") || lower.contains("timeout") {
        return "timeout";
    }
    "launch_failed"
}

fn boot_failure_message(error: &str) -> &'static str {
    match classify_boot_failure(error) {
        "disk_space" => "There is not enough free disk space on this Mac.",
        "timeout" => "The device did not become ready in time.",
        _ => "The simulator or emulator could not start. Check its configuration in Xcode or Android Studio.",
    }
}

impl DeviceService {
    pub fn new(base_dir: PathBuf, enabled: bool, ports: DeviceServicePorts) -> Self {
        let mut service = Self {
            base_dir,
            enabled,
            ports,
            consent: DeviceConsent::default(),
            host_status: DeviceHostStatus::NeedsConsent,
            host_detail: None,
            unavailable_reason: None,
            platforms: None,
            devices: Vec::new(),
            peers: Vec::new(),
            sessions: Vec::new(),
            ssh: Vec::new(),
            live_ssh: Arc::default(),
            ssh_store: StoredSshHosts::default(),
            ports_env: Mutex::new(HashMap::new()),
            local_tools: None,
            local_tools_error: None,
            shim_dir: None,
            consent_epoch: 0,
            streaming_epoch: 0,
            peer_epoch: 0,
            ssh_epoch: 0,
            proxy: None,
            recorder: None,
            loaded: false,
            snapshot: empty_snapshot(),
            view: Arc::default(),
            reveal_listeners: Vec::new(),
            reveal_next_id: 1,
            sharing_listeners: [Vec::new(), Vec::new()],
            sharing_was: [false, false],
        };
        service.view.lock().host = Some(Arc::clone(&service.ports.host));
        let view = Arc::downgrade(&service.view);
        service.ports.host.on_health(Box::new(move |health, detail| {
            if let Some(view) = view.upgrade() {
                view.hub_health(health, detail);
            }
        }));
        service.load();
        service
    }

    pub fn load(&mut self) -> &DeviceServiceState {
        if self.loaded {
            let waiting = {
                let view = self.view.lock();
                view.health.is_some() || !view.pending_closes.is_empty()
            };
            if waiting {
                self.publish();
            }
            return &self.snapshot;
        }
        self.loaded = true;
        let consent = crate::device_service::read_device_consent(&self.base_dir);
        self.consent = if self.enabled { consent } else { DeviceConsent::default() };
        self.sharing_was = [self.sharing_for(false), self.sharing_for(true)];
        self.refresh_local_tools();
        if self.ports.ssh.is_some() {
            self.ssh_store = read_ssh_hosts(&self.base_dir);
            let configs = self.ssh_store.hosts.clone();
            for config in configs {
                self.add_ssh_entry(config);
            }
        }
        if self.consent.agent_access {
            let shim = self.base_dir.join("bin");
            if shim.join("agent-device").exists() {
                self.shim_dir = Some(shim);
            }
        }
        self.host_status = self.idle_status().0;
        self.host_detail = self.idle_status().1;
        if !self.enabled {
            self.host_status = DeviceHostStatus::Disabled;
            self.host_detail = Some("Turned off for this build.".to_string());
        }
        self.publish();
        &self.snapshot
    }

    pub fn state(&self) -> &DeviceServiceState {
        &self.snapshot
    }

    /// The lock-free reader of this service's published state.
    pub fn view(&self) -> Arc<DeviceServiceView> {
        Arc::clone(&self.view)
    }

    pub fn on_state(&mut self, listener: impl FnMut(&DeviceServiceState) + Send + 'static) {
        self.view.listeners.lock().unwrap_or_else(PoisonError::into_inner).push(Box::new(listener));
    }

    pub fn on_sharing_changed(&mut self, mobile: bool, listener: impl FnMut(bool) + Send + 'static) {
        let idx = usize::from(mobile);
        self.sharing_listeners[idx].push(Box::new(listener));
    }

    pub fn on_reveal(&mut self, listener: impl FnMut(&str, Option<&DeviceRevealTarget>) + Send + 'static) -> u64 {
        let id = self.reveal_next_id;
        self.reveal_next_id += 1;
        self.reveal_listeners.push((id, Box::new(listener)));
        id
    }

    pub fn remove_reveal_listener(&mut self, id: u64) {
        self.reveal_listeners.retain(|(listener_id, _)| *listener_id != id);
    }

    pub fn reveal(&mut self, chat_id: &str, target: Option<&DeviceRevealTarget>) {
        for (_, listener) in &mut self.reveal_listeners {
            listener(chat_id, target);
        }
    }

    /// Streaming is on and no revoke of it is waiting. The service runs one job at a time, so a
    /// revoke that lands during a job is only visible through the view: every check that follows
    /// slow work, or comes before an install, must ask here and not `self.consent`.
    fn streaming_on(&self) -> bool {
        self.consent.streaming && !self.view.revoke_pending(DeviceConsentKind::Streaming)
    }

    fn agent_access_on(&self) -> bool {
        self.streaming_on() && self.consent.agent_access && !self.view.revoke_pending(DeviceConsentKind::AgentAccess)
    }

    fn sharing_for(&self, mobile: bool) -> bool {
        self.enabled
            && self.consent.streaming
            && if mobile { self.consent.mobile_sharing } else { self.consent.peer_sharing }
    }

    fn sharing(&self, mobile: bool) -> bool {
        self.sharing_for(mobile)
    }

    fn host_list(&self) -> Vec<DeviceHostInfo> {
        let local_tools = self.local_tools.clone();
        let local_status = self.host_status;
        let mut hosts = vec![DeviceHostInfo {
            id: self.ports.host.id().to_string(),
            kind: DeviceHostKind::Local,
            name: "This Mac".to_string(),
            status: local_status,
            detail: self.host_detail.clone(),
            tools: local_tools,
            tool_inspection_error: self.local_tools_error.clone(),
            platforms: self.platforms.clone(),
        }];
        for (id, entry) in &self.peers {
            hosts.push(DeviceHostInfo {
                id: id.clone(),
                kind: DeviceHostKind::Peer,
                name: entry.name.clone(),
                status: entry.state.status,
                detail: entry.state.detail.clone(),
                tools: None,
                tool_inspection_error: None,
                platforms: None,
            });
        }
        for entry in &self.ssh {
            let tools = entry.host.tools();
            hosts.push(DeviceHostInfo {
                id: entry.config.id.clone(),
                kind: DeviceHostKind::Ssh,
                name: entry.config.label.clone(),
                status: entry.state.status,
                detail: entry.state.detail.clone(),
                tools,
                tool_inspection_error: entry.tool_inspection_error.clone(),
                platforms: None,
            });
        }
        hosts
    }

    fn all_devices(&self) -> Vec<DeviceSummary> {
        let mut all = self.devices.clone();
        for (_, entry) in &self.peers {
            all.extend(entry.devices.iter().cloned());
        }
        for entry in &self.ssh {
            all.extend(entry.devices.iter().cloned());
        }
        all
    }

    fn snapshot_value(&self) -> DeviceServiceState {
        let hosts = self.host_list();
        let mut host_statuses = BTreeMap::new();
        for h in &hosts {
            host_statuses.insert(h.id.clone(), DeviceHostState { status: h.status, detail: h.detail.clone() });
        }
        DeviceServiceState {
            host_status: self.host_status,
            host_statuses,
            hosts,
            consent: self.consent.clone(),
            devices: self.all_devices(),
            sessions: self.sessions.clone(),
            tool_versions: crate::shared::ToolVersionSummary {
                hub: DEVICE_HUB.version.to_string(),
                agent: AGENT_DEVICE.version.to_string(),
            },
            unavailable_reason: self.unavailable_reason.clone(),
            ssh_hosts: Some(self.ssh_store.hosts.clone()),
        }
    }

    fn publish(&mut self) {
        if let Ok(mut live) = self.live_ssh.lock() {
            *live = self.ssh.iter().map(|s| (s.config.id.clone(), Arc::clone(&s.host))).collect();
        }
        loop {
            let (closes, health) = {
                let mut view = self.view.lock();
                (std::mem::take(&mut view.pending_closes), view.health.take())
            };
            self.sessions.retain(|session| !closes.iter().any(|close| close.covers(session)));
            if let Some((status, detail)) = health.filter(|_| self.consent.streaming) {
                self.host_status = status;
                self.host_detail = detail;
                self.unavailable_reason = None;
            }
            self.snapshot = self.snapshot_value();
            let mut view = self.view.lock();
            if !view.pending_closes.is_empty() || view.health.is_some() {
                // One arrived while the snapshot was taken; publishing it now would undo it.
                continue;
            }
            view.state = Some(Arc::new(self.snapshot.clone()));
            view.shim_dir = self.agent_shim_dir();
            view.sharing = [self.sharing_for(false), self.sharing_for(true)];
            if view.local_host_id.is_empty() {
                view.local_host_id = self.ports.host.id().to_string();
            }
            break;
        }
        self.view.announce(&self.snapshot);
        for (idx, mobile) in [(0usize, false), (1usize, true)] {
            let now = self.sharing_for(mobile);
            if self.sharing_was[idx] == now {
                continue;
            }
            self.sharing_was[idx] = now;
            for listener in &mut self.sharing_listeners[idx] {
                listener(now);
            }
        }
    }

    fn set_host(&mut self, status: DeviceHostStatus, detail: Option<String>, reason: Option<String>) {
        // What the service just learned is newer than a health report still waiting.
        self.view.lock().health = None;
        self.host_status = status;
        self.host_detail = detail;
        self.unavailable_reason = reason;
        self.publish();
    }

    fn idle_status(&self) -> (DeviceHostStatus, Option<String>) {
        if !self.streaming_on() {
            return (DeviceHostStatus::NeedsConsent, None);
        }
        if self.ports.host.current().is_some() {
            return (DeviceHostStatus::Ready, None);
        }
        if self.ports.host.hub_installed() {
            return (DeviceHostStatus::Stopped, None);
        }
        let installed = installed_tool_versions(&self.base_dir, DEVICE_HUB);
        if let Some(previous) = installed.last() {
            return (
                DeviceHostStatus::Stopped,
                Some(format!("{} {} replaces {previous} when you choose Start.", DEVICE_HUB.name, DEVICE_HUB.version)),
            );
        }
        (DeviceHostStatus::NeedsConsent, Some("The simulator helpers need to be installed again.".to_string()))
    }

    fn read_local_tools(&self) -> DeviceToolVersions {
        let hub = installed_tool_versions(&self.base_dir, DEVICE_HUB);
        let agent = installed_tool_versions(&self.base_dir, AGENT_DEVICE);
        DeviceToolVersions {
            hub: DeviceToolVersion {
                required_version: DEVICE_HUB.version.to_string(),
                installed_versions: hub,
                running_version: self.ports.host.running_hub_version(),
            },
            agent: DeviceToolVersion {
                required_version: AGENT_DEVICE.version.to_string(),
                installed_versions: agent,
                running_version: self.ports.host.running_agent_version(),
            },
        }
    }

    fn refresh_local_tools(&mut self) {
        self.local_tools = Some(self.read_local_tools());
        self.local_tools_error = None;
    }

    fn require_sharing_host(&mut self, mobile: bool) -> Result<HostReady, ProxyError> {
        if !self.sharing(mobile) {
            return Err(ProxyError::Denied("Simulator sharing is off.".to_string()));
        }
        self.ports.host.current().ok_or_else(|| ProxyError::Denied("The simulator hub is not running.".to_string()))
    }

    fn local_settings(&self, ready: &HostReady, device: &DeviceSummary) -> Result<DeviceSettings, String> {
        let host = self.ports.host.clone();
        let mut runner = HostRunRunner { host: host.clone() };
        let mut ctx = DeviceHostContext {
            node_path: ready.node_path.clone(),
            hub_origin: ready.hub_origin.clone(),
            helpers: ready.helpers.clone(),
            env: None,
            runner: &mut runner,
        };
        if device.platform == DevicePlatform::Android {
            Ok(read_android_device_settings(&mut ctx, &device.id))
        } else {
            Ok(read_device_settings(&mut ctx, &device.id))
        }
    }

    fn local_action(
        &mut self,
        ready: &HostReady,
        device: &DeviceSummary,
        input: &DeviceActionInput,
    ) -> Result<DeviceSettings, String> {
        let action_type = action_type_name(&input.action);
        let setting = match &input.action {
            crate::shared::DeviceActionKind::SetToggle { setting, .. } => Some(*setting),
            _ => None,
        };
        let permission = match &input.action {
            crate::shared::DeviceActionKind::SetPermission { permission, .. } => Some(*permission),
            _ => None,
        };
        if !device_action_supported(device.platform, action_type, setting, permission) {
            return Err(match device.platform {
                DevicePlatform::Android => "Android Emulators do not support this setting.".to_string(),
                DevicePlatform::Ios => "iOS Simulators do not support this setting.".to_string(),
            });
        }
        if device.platform == DevicePlatform::Android {
            let host = self.ports.host.clone();
            let mut runner = HostRunRunner { host };
            let mut ctx = DeviceHostContext {
                node_path: ready.node_path.clone(),
                hub_origin: ready.hub_origin.clone(),
                helpers: ready.helpers.clone(),
                env: None,
                runner: &mut runner,
            };
            run_android_device_action(&mut ctx, input)?;
        } else {
            let host = self.ports.host.clone();
            let mut runner = HostRunRunner { host };
            let mut ctx = DeviceHostContext {
                node_path: ready.node_path.clone(),
                hub_origin: ready.hub_origin.clone(),
                helpers: ready.helpers.clone(),
                env: None,
                runner: &mut runner,
            };
            run_device_action(&mut ctx, input)?;
        }
        self.local_settings(ready, device)
    }

    fn start(&mut self, allow_install: bool, install_detail: Option<String>) -> Option<HostReady> {
        if let Some(ready) = self.ports.host.current() {
            return Some(ready);
        }
        // A streaming revoke that is already waiting wins before npm is contacted.
        if !self.streaming_on() {
            return None;
        }
        let host = self.ports.host.clone();
        if host.hub_installed() {
            self.set_host(DeviceHostStatus::Starting, None, None);
        } else if allow_install {
            let detail =
                install_detail.clone().unwrap_or_else(|| format!("{}@{}", DEVICE_HUB.name, DEVICE_HUB.version));
            self.set_host(DeviceHostStatus::Installing, Some(detail), None);
        } else {
            let (status, detail) = self.idle_status();
            self.set_host(status, detail, None);
            return None;
        }
        let result = host.ensure_ready(allow_install, &mut |phase, detail| {
            if self.streaming_on() {
                let shown = match &install_detail {
                    Some(install) if phase == DeviceHostStatus::Installing => Some(install.clone()),
                    _ => detail.map(str::to_string),
                };
                self.set_host(phase, shown, None);
            }
        });
        if !self.streaming_on() {
            // Streaming was turned off while the hub installed or started; the revoke wins.
            host.stop();
            let (status, detail) = self.idle_status();
            self.devices.clear();
            self.sessions.clear();
            self.set_host(if self.enabled { status } else { DeviceHostStatus::Disabled }, detail, None);
            return None;
        }
        match result {
            Ok(ready) => {
                self.set_host(DeviceHostStatus::Ready, None, None);
                Some(ready)
            }
            Err(HostPortError::ToolsMissing(_)) => {
                let (status, detail) = self.idle_status();
                self.set_host(status, detail, None);
                None
            }
            Err(HostPortError::Unavailable(reason)) => {
                self.set_host(DeviceHostStatus::Unavailable, None, Some(reason));
                None
            }
            Err(HostPortError::Failed(message)) => {
                self.set_host(DeviceHostStatus::Error, Some(message), None);
                None
            }
        }
    }

    fn post_hub_json(&self, ready: &HostReady, route: &str, body: &Value, timeout_ms: u64) -> Result<Value, String> {
        let url = format!("{}{route}", ready.hub_origin);
        let bytes = serde_json::to_vec(body).unwrap_or_default();
        let response = self.ports.fetch.fetch("POST", &url, Some(&bytes), timeout_ms).map_err(|e| e.to_string())?;
        let payload = response.json().unwrap_or(Value::Null);
        let ok = response.ok && payload.get("ok").and_then(Value::as_bool) == Some(true);
        if !ok {
            let detail = payload.get("error").and_then(Value::as_str).unwrap_or_default();
            return Err(if detail.is_empty() {
                format!("The device hub refused {route}.")
            } else {
                format!("The device hub refused {route}: {detail}.")
            });
        }
        Ok(payload)
    }

    fn list_android(&mut self, ready: &HostReady) -> Result<Vec<DeviceSummary>, String> {
        let url = format!("{}/api/devices", ready.hub_origin);
        let response = self
            .ports
            .fetch
            .fetch("GET", &url, None, ANDROID_LIST_TIMEOUT_MS)
            .map_err(|e| format!("fetch failed: {e}"))?;
        let list = response.json();
        if !response.ok || list.is_none() {
            return Err("The device hub did not list emulators.".to_string());
        }
        let avds = self.ports.host.run("emulator", &["-list-avds".to_string()], Some(SIMCTL_LIST_TIMEOUT_MS))?;
        if avds.code != 0 {
            return Err("The Android emulator did not list its virtual devices.".to_string());
        }
        Ok(parse_android_devices(list.as_ref(), &avds.stdout, self.ports.host.id()))
    }

    fn list_devices(&mut self, ready: &HostReady) -> Result<(), String> {
        let ios = self.ports.host.platform_availability(DevicePlatform::Ios);
        let android = self.ports.host.platform_availability(DevicePlatform::Android);
        let mut next: Vec<DeviceSummary> = Vec::new();
        let mut android_state = android.clone();
        if ios.available {
            let result = self.ports.host.run(
                "xcrun",
                &["simctl".to_string(), "list".to_string(), "devices".to_string(), "--json".to_string()],
                Some(SIMCTL_LIST_TIMEOUT_MS),
            )?;
            if result.code != 0 {
                return Err(
                    "Could not list simulators. Open Xcode once to finish its setup, then try again.".to_string()
                );
            }
            next.extend(parse_simctl_devices(&result.stdout, self.ports.host.id()));
        }
        if android.available {
            match self.list_android(ready) {
                Ok(mut android_devices) => next.append(&mut android_devices),
                Err(error) => {
                    android_state = DevicePlatformAvailability {
                        platform: DevicePlatform::Android,
                        available: false,
                        reason: Some(format!("Could not list Android emulators. {error}")),
                    };
                }
            }
        }
        self.platforms = Some(vec![ios, android_state]);
        self.devices = next;
        let host_id = self.ports.host.id().to_string();
        let known: HashSet<String> = self.devices.iter().map(|d| d.id.clone()).collect();
        self.sessions.retain(|s| s.host_id != host_id || known.contains(&s.device_id));
        self.publish();
        Ok(())
    }

    fn refresh_local_host(&mut self) {
        if !self.consent.streaming {
            return;
        }
        let ready = match self.ports.host.current() {
            Some(r) => Some(r),
            None => self.start(false, None),
        };
        if let Some(ready) = ready
            && let Err(error) = self.list_devices(&ready)
        {
            self.set_host(DeviceHostStatus::Error, Some(error), None);
        }
    }

    fn forget_peers(&mut self) {
        self.peer_epoch += 1;
        let ids: Vec<String> = self.peers.iter().map(|(id, _)| id.clone()).collect();
        for id in ids {
            self.close_proxy_host(&id);
        }
        self.peers.clear();
        let local = self.ports.host.id().to_string();
        self.sessions.retain(|s| s.host_id == local);
    }

    fn close_proxy_host(&mut self, host_id: &str) {
        if let Some(proxy) = &mut self.proxy {
            proxy.handle.close_host(host_id);
        }
    }

    fn refresh_peer_hosts(&mut self) {
        let Some(peer_port) = self.ports.peers.clone() else {
            return;
        };
        if !self.consent.streaming {
            self.forget_peers();
            return;
        }
        let epoch = self.peer_epoch;
        let current = |service: &Self| epoch == service.peer_epoch && service.streaming_on();
        let hosts = peer_port.hosts();
        let present: HashSet<String> = hosts.iter().map(|p| p.id.clone()).collect();
        let was_ready: HashSet<String> = self
            .peers
            .iter()
            .filter(|(_, e)| e.state.status == DeviceHostStatus::Ready)
            .map(|(id, _)| id.clone())
            .collect();
        let removed: Vec<String> =
            self.peers.iter().filter(|(id, _)| !present.contains(id)).map(|(id, _)| id.clone()).collect();
        for id in removed {
            self.peers.retain(|(pid, _)| pid != &id);
            self.sessions.retain(|s| s.host_id != id);
            self.close_proxy_host(&id);
        }
        for peer in &hosts {
            let listing = peer_port.list(&peer.id);
            if !current(self) {
                self.publish();
                return;
            }
            let existing_idx = self.peers.iter().position(|(id, _)| id == &peer.id);
            match listing {
                Ok(None) => {
                    self.peers.retain(|(id, _)| id != &peer.id);
                    self.sessions.retain(|s| s.host_id != peer.id);
                }
                Ok(Some(listing)) => {
                    let mut entry = match existing_idx {
                        Some(idx) => self.peers[idx].1.clone(),
                        None => PeerEntry {
                            name: peer.name.clone(),
                            state: DeviceHostState { status: DeviceHostStatus::Starting, detail: None },
                            devices: Vec::new(),
                        },
                    };
                    entry.name = peer.name.clone();
                    if !listing.sharing {
                        entry.state = DeviceHostState {
                            status: DeviceHostStatus::NeedsConsent,
                            detail: Some(format!("Simulator sharing is off on {}.", peer.name)),
                        };
                        entry.devices.clear();
                    } else {
                        entry.state = DeviceHostState { status: listing.status, detail: listing.detail.clone() };
                        entry.devices = listing
                            .devices
                            .iter()
                            .map(|d| DeviceSummary {
                                host_id: peer.id.clone(),
                                id: d.id.clone(),
                                name: d.name.clone(),
                                platform: d.platform,
                                version: d.version.clone(),
                                booted: d.booted,
                                kind: d.kind,
                            })
                            .collect();
                    }
                    if let Some(idx) = existing_idx {
                        self.peers[idx].1 = entry;
                    } else {
                        self.peers.push((peer.id.clone(), entry));
                    }
                }
                Err(_) => {
                    if !current(self) {
                        self.publish();
                        return;
                    }
                    let entry = PeerEntry {
                        name: peer.name.clone(),
                        state: DeviceHostState {
                            status: DeviceHostStatus::Unavailable,
                            detail: Some(format!("Could not reach {}.", peer.name)),
                        },
                        devices: Vec::new(),
                    };
                    if let Some(idx) = existing_idx {
                        self.peers[idx].1 = entry;
                    } else {
                        self.peers.push((peer.id.clone(), entry));
                    }
                }
            }
        }
        for id in was_ready {
            let still_ready = self
                .peers
                .iter()
                .find(|(pid, _)| pid == &id)
                .is_some_and(|(_, e)| e.state.status == DeviceHostStatus::Ready);
            if !still_ready {
                self.close_proxy_host(&id);
            }
        }
        self.publish();
    }

    fn attach(&mut self, ready: &HostReady, device: &DeviceSummary) -> Result<DeviceSummary, String> {
        let mut attached = device.clone();
        if !device.booted {
            if device.platform == DevicePlatform::Ios {
                // Best-effort stale helper recycle.
                let url = format!("{}/vendor/serve-sim/readyz", ready.hub_origin);
                drop(self.ports.fetch.fetch("GET", &url, None, HUB_REQUEST_TIMEOUT_MS));
            }
            let url = format!("{}/api/devices/boot", ready.hub_origin);
            let body = json!({
                "platform": device.platform.as_str(),
                "id": device.id,
                "name": device.name,
            });
            let bytes = serde_json::to_vec(&body).unwrap_or_default();
            let response = self.ports.fetch.fetch("POST", &url, Some(&bytes), DEVICE_BOOT_TIMEOUT_MS).map_err(|e| {
                format!("{} failed to boot. {} ({e})", device.name, boot_failure_message("launch_failed"))
            })?;
            let payload = response.json().unwrap_or(Value::Null);
            let ok = response.ok && payload.get("ok").and_then(Value::as_bool) == Some(true);
            if !ok {
                let detail = payload.get("error").and_then(Value::as_str).unwrap_or_default();
                return Err(format!(
                    "{} failed to boot. {}{}",
                    device.name,
                    boot_failure_message(detail),
                    if detail.is_empty() { String::new() } else { format!(" ({detail})") }
                ));
            }
            let booted_id = payload
                .get("serial")
                .and_then(Value::as_str)
                .or_else(|| payload.get("id").and_then(Value::as_str))
                .filter(|id| DEVICE_ID_PATTERN.is_match(id))
                .map(str::to_string);
            attached.booted = true;
            if device.platform == DevicePlatform::Android {
                if let Some(id) = &booted_id {
                    attached.id = id.clone();
                }
                drop(self.list_devices(ready));
                if let Some(found) = self.devices.iter().find(|d| d.id == attached.id) {
                    attached = found.clone();
                }
            }
            if self.devices.iter().any(|d| d.id == attached.id) {
                for d in &mut self.devices {
                    if d.id == attached.id {
                        *d = attached.clone();
                    }
                }
            } else {
                for d in &mut self.devices {
                    if d.id == device.id {
                        *d = attached.clone();
                    }
                }
            }
        }
        if attached.platform == DevicePlatform::Ios {
            let _ignored = self.post_hub_json(
                ready,
                "/vendor/serve-sim/grid/api/start",
                &json!({ "udid": attached.id }),
                HUB_REQUEST_TIMEOUT_MS,
            )?;
        }
        Ok(attached)
    }

    fn shutdown_local_ready(&mut self, ready: &HostReady, device_id: &str) -> Result<(), String> {
        let device = self.devices.iter().find(|d| d.id == device_id).cloned();
        if let Some(device) = device.as_ref().filter(|d| d.platform == DevicePlatform::Android) {
            let _ignored = self.post_hub_json(
                ready,
                "/api/devices/shutdown",
                &json!({ "platform": "android", "id": device.id, "name": device.name }),
                ANDROID_SHUTDOWN_TIMEOUT_MS,
            )?;
            for d in &mut self.devices {
                if d.id == device_id {
                    d.booted = false;
                }
            }
            drop(self.list_devices(ready));
            return Ok(());
        }
        let result = self.ports.host.run(
            "xcrun",
            &["simctl".to_string(), "shutdown".to_string(), device_id.to_string()],
            Some(SIMCTL_SHUTDOWN_TIMEOUT_MS),
        )?;
        if result.code != 0 {
            return Err("The simulator did not shut down.".to_string());
        }
        for d in &mut self.devices {
            if d.id == device_id {
                d.booted = false;
            }
        }
        Ok(())
    }

    fn require_ready(&self, host_id: &str) -> Result<HostReady, String> {
        if self.ssh.iter().any(|s| s.config.id == host_id) {
            return self.require_ssh(host_id);
        }
        if host_id != self.ports.host.id() {
            return Err(format!("Unknown device host {host_id}."));
        }
        let ready = self.ports.host.current();
        if !self.consent.streaming || ready.is_none() {
            return Err(STREAMING_OFF.to_string());
        }
        Ok(ready.unwrap_or_default())
    }

    fn require_known_device(&self, host_id: &str, device_id: &str) -> Result<DeviceSummary, String> {
        let device = self
            .all_devices()
            .into_iter()
            .find(|d| d.host_id == host_id && d.id == device_id)
            .ok_or_else(|| "That simulator is no longer available.".to_string())?;
        if !device.booted {
            return Err("Open the simulator before changing its settings.".to_string());
        }
        Ok(device)
    }

    fn require_ssh(&self, host_id: &str) -> Result<HostReady, String> {
        if !self.consent.streaming {
            return Err(STREAMING_OFF.to_string());
        }
        let entry = self
            .ssh
            .iter()
            .find(|s| s.config.id == host_id)
            .ok_or_else(|| format!("Unknown device host {host_id}."))?;
        let ready = entry.host.current();
        if entry.state.status != DeviceHostStatus::Ready || ready.is_none() {
            if let Some(detail) = &entry.state.detail
                && entry.state.status != DeviceHostStatus::Stopped
            {
                return Err(detail.clone());
            }
            return Err(format!("Connect {} first.", entry.config.label));
        }
        Ok(ready.unwrap_or_default())
    }

    fn require_peer(&self, host_id: &str) -> Result<&PeerEntry, String> {
        if !self.consent.streaming {
            return Err(STREAMING_OFF.to_string());
        }
        let entry = self
            .peers
            .iter()
            .find(|(id, _)| id == host_id)
            .map(|(_, e)| e)
            .ok_or_else(|| format!("Unknown device host {host_id}."))?;
        if entry.state.status != DeviceHostStatus::Ready {
            return Err(entry
                .state
                .detail
                .clone()
                .unwrap_or_else(|| format!("{} is not sharing simulators right now.", entry.name)));
        }
        Ok(entry)
    }

    fn add_ssh_entry(&mut self, config: SshDeviceHostConfig) {
        let Some(port) = self.ports.ssh.clone() else {
            return;
        };
        let host = port.create(&config);
        self.ssh.push(SshHostRuntime {
            config,
            state: DeviceHostState { status: DeviceHostStatus::Stopped, detail: Some(SSH_IDLE_DETAIL.to_string()) },
            devices: Vec::new(),
            tool_inspection_error: None,
            host,
        });
    }

    fn drop_ssh_devices(&mut self, host_id: &str) {
        if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == host_id) {
            entry.devices.clear();
        }
        self.sessions.retain(|s| s.host_id != host_id);
        self.close_proxy_host(host_id);
    }

    fn list_ssh(&mut self, host_id: &str, ready: &HostReady) -> Result<(), String> {
        let label =
            self.ssh.iter().find(|s| s.config.id == host_id).map(|s| s.config.label.clone()).unwrap_or_default();
        let result = self.ssh_host_for(host_id)?.run(
            "xcrun",
            &["simctl".to_string(), "list".to_string(), "devices".to_string(), "--json".to_string()],
            Some(SIMCTL_LIST_TIMEOUT_MS),
        )?;
        if result.code != 0 {
            return Err(format!("Could not list simulators on {label}. Open Xcode there once, then try again."));
        }
        let parsed = parse_simctl_devices(&result.stdout, host_id);
        let known: HashSet<String> = parsed.iter().map(|d| d.id.clone()).collect();
        if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == host_id) {
            entry.devices = parsed;
        }
        self.sessions.retain(|s| s.host_id != host_id || known.contains(&s.device_id));
        let _ignored = ready;
        Ok(())
    }

    fn ssh_host_for(&self, host_id: &str) -> Result<Arc<dyn SshHostPort>, String> {
        self.ssh
            .iter()
            .find(|s| s.config.id == host_id)
            .map(|s| Arc::clone(&s.host))
            .ok_or_else(|| format!("Unknown device host {host_id}."))
    }

    fn connect_ssh(&mut self, host_id: &str, allow_install: bool) -> Result<(), String> {
        let Some(entry_idx) = self.ssh.iter().position(|s| s.config.id == host_id) else {
            return Err(format!("Unknown device host {host_id}."));
        };
        if !self.consent.streaming {
            return Err(STREAMING_OFF.to_string());
        }
        let epoch = self.ssh_epoch;
        let live = |service: &Self| {
            epoch == service.ssh_epoch && service.streaming_on() && service.ssh.iter().any(|s| s.config.id == host_id)
        };
        let label = self.ssh[entry_idx].config.label.clone();
        let config = self.ssh[entry_idx].config.clone();
        self.ssh[entry_idx].state =
            DeviceHostState { status: DeviceHostStatus::Starting, detail: Some(format!("Connecting to {label}…")) };
        self.publish();
        if let Some(port) = &self.ports.ssh
            && port.is_local_target(&config)
        {
            self.drop_ssh_devices(host_id);
            if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == host_id) {
                entry.state = DeviceHostState {
                    status: DeviceHostStatus::Unavailable,
                    detail: Some(format!("{label} is this Mac. Its simulators already appear under This Mac.")),
                };
            }
            self.publish();
            return Ok(());
        }
        if !live(self) {
            return Ok(());
        }
        let approved = self.ssh_store.tool_consent.get(host_id).copied().unwrap_or_default();
        let host = self.ssh[entry_idx].host.clone();
        let mut phases: Vec<(DeviceHostStatus, Option<String>)> = Vec::new();
        let ready_result = host.ensure_ready(allow_install || approved.hub, &mut |phase, detail| {
            phases.push((phase, detail.map(str::to_string)));
        });
        if !live(self) {
            return Ok(());
        }
        match ready_result {
            Ok(ready) => {
                if self.agent_access_on()
                    && approved.agent
                    && tool_needs_update(host.tools().as_ref().map(|t| &t.agent))
                {
                    let mut phases: Vec<(DeviceHostStatus, Option<String>)> = Vec::new();
                    let _ignored = host.ensure_agent_ready(true, &mut |phase, detail| {
                        phases.push((phase, detail.map(str::to_string)));
                    });
                    if !live(self) {
                        return Ok(());
                    }
                }
                match self.list_ssh(host_id, &ready) {
                    Ok(()) => {
                        if !live(self) {
                            return Ok(());
                        }
                        if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == host_id) {
                            entry.tool_inspection_error = None;
                            entry.state = DeviceHostState { status: DeviceHostStatus::Ready, detail: None };
                        }
                    }
                    Err(error) => {
                        self.drop_ssh_devices(host_id);
                        if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == host_id) {
                            entry.state = DeviceHostState { status: DeviceHostStatus::Error, detail: Some(error) };
                        }
                    }
                }
            }
            Err(HostPortError::ToolsMissing(_)) => {
                self.drop_ssh_devices(host_id);
                if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == host_id) {
                    entry.state = DeviceHostState {
                        status: DeviceHostStatus::NeedsConsent,
                        detail: Some(format!(
                            "Install the simulator helpers on {label} in Settings → Devices & Bots → Simulator to use its simulators."
                        )),
                    };
                }
            }
            Err(error) => {
                self.drop_ssh_devices(host_id);
                if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == host_id) {
                    entry.state = DeviceHostState { status: DeviceHostStatus::Error, detail: Some(error.message()) };
                }
            }
        }
        self.publish();
        Ok(())
    }

    fn connect_all_ssh(&mut self) {
        if !self.consent.streaming || self.ports.ssh.is_none() {
            return;
        }
        let ids: Vec<String> = self.ssh.iter().map(|s| s.config.id.clone()).collect();
        for id in ids {
            drop(self.connect_ssh(&id, false));
        }
    }

    fn disconnect_ssh(&mut self, forget_tool_consent: bool) {
        self.ssh_epoch += 1;
        for entry in &self.ssh {
            entry.host.stop();
        }
        for entry in &mut self.ssh {
            entry.devices.clear();
            entry.state =
                DeviceHostState { status: DeviceHostStatus::Stopped, detail: Some(SSH_IDLE_DETAIL.to_string()) };
            entry.tool_inspection_error = None;
        }
        let ids: Vec<String> = self.ssh.iter().map(|s| s.config.id.clone()).collect();
        for id in ids {
            self.sessions.retain(|s| s.host_id != id);
            self.close_proxy_host(&id);
        }
        if forget_tool_consent && !self.ssh_store.tool_consent.is_empty() {
            self.ssh_store.tool_consent.clear();
            let _ignored = write_ssh_hosts(&self.base_dir, &self.ssh_store);
        }
    }

    fn save_ssh_store(&mut self, next: StoredSshHosts) -> Result<(), String> {
        write_ssh_hosts(&self.base_dir, &next).map_err(|e| e.to_string())?;
        self.ssh_store = next;
        Ok(())
    }

    fn revoke(&mut self, kind: DeviceConsentKind) -> Result<DeviceServiceState, String> {
        self.load();
        self.consent_epoch += 1;
        if kind == DeviceConsentKind::Streaming {
            self.streaming_epoch += 1;
        }
        match kind {
            DeviceConsentKind::PeerSharing => {
                self.consent.peer_sharing = false;
            }
            DeviceConsentKind::MobileSharing => {
                self.consent.mobile_sharing = false;
            }
            DeviceConsentKind::Streaming => {
                self.consent = DeviceConsent::default();
                self.forget_peers();
                self.disconnect_ssh(true);
                self.shim_dir = None;
                let _ignored = crate::device_service::write_device_consent(&self.base_dir, &self.consent);
                self.publish();
                self.stop_host();
                drop(fs::remove_dir_all(self.base_dir.join("hosts")));
                let (status, detail) = self.idle_status();
                let status = if !self.enabled { DeviceHostStatus::Disabled } else { status };
                self.set_host(status, detail, None);
                return Ok(self.snapshot.clone());
            }
            DeviceConsentKind::AgentAccess => {
                self.consent.agent_access = false;
                self.shim_dir = None;
                for entry in &self.ssh {
                    entry.host.stop_agent();
                }
                self.ports.host.stop_agent();
                let _ignored = crate::device_service::write_device_consent(&self.base_dir, &self.consent);
                self.publish();
                drop(fs::remove_dir_all(self.base_dir.join("hosts")));
                let (status, detail) = self.idle_status();
                self.set_host(status, detail, None);
                return Ok(self.snapshot.clone());
            }
        }
        let _ignored = crate::device_service::write_device_consent(&self.base_dir, &self.consent);
        self.publish();
        Ok(self.snapshot.clone())
    }

    fn stop_host(&mut self) {
        self.ports.host.stop();
        self.devices.clear();
        self.sessions.clear();
        if let Some(mut proxy) = self.proxy.take() {
            proxy.handle.close();
        }
    }

    /// `grantConsent(kind)`: streaming starts the hub, agent access installs and pins agent-device.
    pub fn grant_consent(&mut self, kind: DeviceConsentKind) -> Result<DeviceServiceState, String> {
        self.load();
        match kind {
            DeviceConsentKind::AgentAccess => {
                if !self.consent.streaming {
                    return Err("Set up simulator streaming before allowing agent access.".to_string());
                }
                // A grant that a revoke is already waiting on never contacts npm.
                if self.view.revoke_pending(kind) {
                    return Err("Agent access was turned off while it was being set up.".to_string());
                }
                let ready = self.ports.host.ensure_agent_ready(true).map_err(|e| match e {
                    HostPortError::Unavailable(reason) => reason,
                    other => other.message(),
                })?;
                if self.view.revoke_pending(kind) {
                    self.ports.host.stop_agent();
                    return Err("Agent access was turned off while it was being set up.".to_string());
                }
                self.write_agent_shim(&ready)?;
                self.consent.agent_access = true;
                let _ignored = crate::device_service::write_device_consent(&self.base_dir, &self.consent);
                self.refresh_local_tools();
                self.set_host(DeviceHostStatus::Ready, None, None);
                Ok(self.snapshot.clone())
            }
            DeviceConsentKind::PeerSharing => {
                if !self.consent.streaming {
                    return Err("Set up simulator streaming before sharing with paired Macs.".to_string());
                }
                self.consent.peer_sharing = true;
                let _ignored = crate::device_service::write_device_consent(&self.base_dir, &self.consent);
                self.publish();
                Ok(self.snapshot.clone())
            }
            DeviceConsentKind::MobileSharing => {
                if !self.consent.streaming {
                    return Err("Set up simulator streaming before sharing with Aiden On The Go.".to_string());
                }
                self.consent.mobile_sharing = true;
                let _ignored = crate::device_service::write_device_consent(&self.base_dir, &self.consent);
                self.publish();
                Ok(self.snapshot.clone())
            }
            DeviceConsentKind::Streaming => {
                self.consent.streaming = true;
                let _ignored = crate::device_service::write_device_consent(&self.base_dir, &self.consent);
                self.publish();
                if let Some(ready) = self.start(true, None)
                    && let Err(error) = self.list_devices(&ready)
                {
                    self.set_host(DeviceHostStatus::Error, Some(error), None);
                }
                Ok(self.snapshot.clone())
            }
        }
    }

    pub fn revoke_consent(&mut self, kind: DeviceConsentKind) -> Result<DeviceServiceState, String> {
        let revoked = self.revoke(kind);
        self.view.end_revoke(kind);
        revoked
    }

    fn write_agent_shim(&mut self, ready: &AgentDeviceReady) -> Result<PathBuf, String> {
        let node = if ready.entry_path.is_empty() {
            "node".to_string()
        } else {
            self.ports.host.current().map(|r| r.node_path).unwrap_or_else(|| "node".to_string())
        };
        let entry = if ready.entry_path.is_empty() {
            device_tool_paths(&self.base_dir, AGENT_DEVICE).entry_path.to_string_lossy().to_string()
        } else {
            ready.entry_path.clone()
        };
        self.write_agent_shim_with(&node, &entry)
    }

    fn write_agent_shim_with(&mut self, node: &str, entry: &str) -> Result<PathBuf, String> {
        let (bin_dir, shim) = ensure_agent_device_shim(&self.base_dir, node, entry)?;
        self.shim_dir = Some(bin_dir);
        self.view.lock().shim_dir = self.agent_shim_dir();
        Ok(shim)
    }

    pub fn toolchain(&mut self) -> DeviceToolchainState {
        self.load();
        DeviceToolchainState {
            tools: vec![
                DeviceToolInfo {
                    id: DeviceToolId::Hub,
                    name: DEVICE_HUB.name.to_string(),
                    pinned: DEVICE_HUB.version.to_string(),
                    installed: installed_tool_versions(&self.base_dir, DEVICE_HUB),
                },
                DeviceToolInfo {
                    id: DeviceToolId::Agent,
                    name: AGENT_DEVICE.name.to_string(),
                    pinned: AGENT_DEVICE.version.to_string(),
                    installed: installed_tool_versions(&self.base_dir, AGENT_DEVICE),
                },
            ],
        }
    }

    /// `localNodePath()`: the running hub's Node, else the one found on this Mac.
    fn local_node_path(&self) -> Result<String, String> {
        if let Some(ready) = self.ports.host.current() {
            return Ok(ready.node_path);
        }
        let env = self.production_env();
        resolve_device_node(&mut ResolveDeps { env: &env, login_lookup: true })
            .ok_or_else(|| NODE_REQUIRED_REASON.to_string())
    }

    fn maintain(&self, specs: &[ToolSpec], policy: ToolMaintenancePolicy) -> Result<(), String> {
        let specs: Vec<ToolMaintenanceSpec> = specs
            .iter()
            .map(|spec| ToolMaintenanceSpec { name: spec.name.to_string(), version: spec.version.to_string() })
            .collect();
        let tools_root = self.base_dir.join("tools");
        let node_path = self.local_node_path()?;
        match &self.ports.run_maintenance {
            Some(port) => port.run(&node_path, &tools_root, &specs, policy),
            None => run_tool_maintenance(ToolMaintenanceInput {
                node_path: &node_path,
                tools_root: &tools_root,
                specs: &specs,
                policy,
            }),
        }
        .map(drop)
        .map_err(|e| e.to_string())
    }

    /// Reclaims versions older than the fallback after an update. Best effort, as in Electron: it
    /// never touches a version a running helper uses.
    fn reclaim_local(&self, spec: ToolSpec) {
        let _ignored = self.maintain(&[spec], ToolMaintenancePolicy::Reclaim);
    }

    pub fn prune_tools(&mut self) -> Result<DeviceToolchainState, String> {
        self.load();
        self.maintain(&[DEVICE_HUB, AGENT_DEVICE], ToolMaintenancePolicy::Prune)?;
        self.refresh_local_tools();
        self.publish();
        Ok(self.toolchain())
    }

    /// `removeTools()`. Like [`Self::revoke_consent`] it ends one [`DeviceServiceView::begin_revoke`]
    /// of streaming, so a caller that queues it can stop the running job from installing more.
    pub fn remove_tools(&mut self) -> Result<DeviceServiceState, String> {
        self.load();
        let _ignored = self.revoke_consent(DeviceConsentKind::Streaming);
        self.stop_host();
        for entry in ["tools", "bin", "agent-state", "hosts", "screenshots", "hub.json"] {
            let target = self.base_dir.join(entry);
            if target.is_dir() {
                drop(fs::remove_dir_all(&target));
            } else if target.exists() {
                drop(fs::remove_file(&target));
            }
        }
        self.shim_dir = None;
        self.refresh_local_tools();
        let (status, detail) = self.idle_status();
        let status = if !self.enabled { DeviceHostStatus::Disabled } else { status };
        self.set_host(status, detail, None);
        Ok(self.snapshot.clone())
    }

    pub fn refresh(&mut self) -> DeviceServiceState {
        self.load();
        self.refresh_peer_hosts();
        self.connect_all_ssh();
        self.refresh_local_host();
        self.publish();
        self.snapshot.clone()
    }

    pub fn refresh_local(&mut self) -> DeviceServiceState {
        self.load();
        self.refresh_local_host();
        self.publish();
        self.snapshot.clone()
    }

    pub fn refresh_peers(&mut self) -> DeviceServiceState {
        self.load();
        self.refresh_peer_hosts();
        self.publish();
        self.snapshot.clone()
    }

    pub fn open(
        &mut self,
        chat_id: &str,
        host_id: &str,
        device_id: &str,
        opened_by: DeviceSessionOpenedBy,
    ) -> Result<DeviceSession, String> {
        self.load();
        let host_id_owned = host_id.to_string();
        let device_id_owned = device_id.to_string();
        if self.ssh.iter().any(|s| s.config.id == host_id_owned) {
            let ready = self.require_ssh(&host_id_owned)?;
            let epoch = self.ssh_epoch;
            let closed = self.view.close_count(chat_id, &host_id_owned, &device_id_owned);
            let mut device = self
                .ssh
                .iter()
                .find(|s| s.config.id == host_id_owned)
                .and_then(|s| s.devices.iter().find(|d| d.id == device_id_owned).cloned());
            if device.is_none() {
                self.list_ssh(&host_id_owned, &ready)?;
                device = self
                    .ssh
                    .iter()
                    .find(|s| s.config.id == host_id_owned)
                    .and_then(|s| s.devices.iter().find(|d| d.id == device_id_owned).cloned());
            }
            let device = device.ok_or_else(|| "That simulator is no longer available.".to_string())?;
            let attached = self.attach_ssh(&host_id_owned, &ready, &device)?;
            if epoch != self.ssh_epoch || !self.streaming_on() || !self.ssh.iter().any(|s| s.config.id == host_id_owned)
            {
                return Err("Simulator streaming was turned off while opening.".to_string());
            }
            if self.view.close_count(chat_id, &host_id_owned, &device_id_owned) != closed {
                return Err("The simulator was closed while it was opening.".to_string());
            }
            if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == host_id_owned) {
                for candidate in &mut entry.devices {
                    if candidate.id == attached.id {
                        *candidate = attached.clone();
                    }
                }
            }
            if let Some(existing) = self
                .sessions
                .iter()
                .find(|s| s.chat_id == chat_id && s.host_id == host_id_owned && s.device_id == device.id)
            {
                let session = existing.clone();
                self.publish();
                return Ok(session);
            }
            let session = DeviceSession {
                chat_id: chat_id.to_string(),
                host_id: host_id_owned.clone(),
                device_id: device.id.clone(),
                opened_by,
            };
            self.sessions.push(session.clone());
            self.publish();
            return Ok(session);
        }
        if host_id != self.ports.host.id() {
            let entry_devices = self.require_peer(host_id)?.devices.clone();
            let requested = entry_devices
                .iter()
                .find(|d| d.id == device_id)
                .cloned()
                .ok_or_else(|| "That simulator is no longer available.".to_string())?;
            let epoch = self.peer_epoch;
            let closed = self.view.close_count(chat_id, host_id, device_id);
            let peer_port = self.ports.peers.clone().ok_or_else(|| "Paired Macs are unavailable.".to_string())?;
            let opened = peer_port.open(host_id, device_id).map_err(|e| e.to_string())?;
            if epoch != self.peer_epoch || !self.streaming_on() || !self.peers.iter().any(|(id, _)| id == host_id) {
                return Err("Simulator streaming was turned off while opening.".to_string());
            }
            if self.view.close_count(chat_id, host_id, device_id) != closed {
                return Err("The simulator was closed while it was opening.".to_string());
            }
            let renamed_avd = requested.platform == DevicePlatform::Android
                && !requested.booted
                && opened.platform == DevicePlatform::Android
                && is_emulator_serial(&opened.id)
                && !entry_devices.iter().any(|d| d.id == opened.id);
            if opened.id != device_id && !renamed_avd {
                return Err("The paired Mac answered with a different device. Refresh and try again.".to_string());
            }
            if let Some((_, entry)) = self.peers.iter_mut().find(|(id, _)| id == host_id) {
                for d in &mut entry.devices {
                    if d.id == device_id {
                        *d = DeviceSummary {
                            host_id: host_id.to_string(),
                            id: opened.id.clone(),
                            name: opened.name.clone(),
                            platform: opened.platform,
                            version: opened.version.clone(),
                            booted: opened.booted,
                            kind: opened.kind,
                        };
                    }
                }
            }
            if let Some(existing) =
                self.sessions.iter().find(|s| s.chat_id == chat_id && s.host_id == host_id && s.device_id == opened.id)
            {
                let session = existing.clone();
                self.publish();
                return Ok(session);
            }
            let session = DeviceSession {
                chat_id: chat_id.to_string(),
                host_id: host_id.to_string(),
                device_id: opened.id.clone(),
                opened_by,
            };
            self.sessions.push(session.clone());
            self.publish();
            return Ok(session);
        }
        let ready = self.require_ready(host_id)?;
        let epoch = self.streaming_epoch;
        let closed = self.view.close_count(chat_id, host_id, device_id);
        let mut device = self.devices.iter().find(|d| d.host_id == host_id && d.id == device_id).cloned();
        if device.is_none() {
            self.list_devices(&ready)?;
            device = self.devices.iter().find(|d| d.host_id == host_id && d.id == device_id).cloned();
        }
        let device = device.ok_or_else(|| "That simulator is no longer available.".to_string())?;
        let attached = self.attach(&ready, &device)?;
        if epoch != self.streaming_epoch || !self.streaming_on() {
            return Err("Simulator streaming was turned off while opening.".to_string());
        }
        if self.view.close_count(chat_id, host_id, device_id) != closed {
            return Err("The simulator was closed while it was opening.".to_string());
        }
        if let Some(existing) =
            self.sessions.iter().find(|s| s.chat_id == chat_id && s.host_id == host_id && s.device_id == attached.id)
        {
            let session = existing.clone();
            self.publish();
            return Ok(session);
        }
        let session = DeviceSession {
            chat_id: chat_id.to_string(),
            host_id: host_id.to_string(),
            device_id: attached.id.clone(),
            opened_by,
        };
        self.sessions.push(session.clone());
        self.publish();
        Ok(session)
    }

    fn attach_ssh(
        &mut self,
        host_id: &str,
        ready: &HostReady,
        device: &DeviceSummary,
    ) -> Result<DeviceSummary, String> {
        let host = self.ssh_host_for(host_id)?;
        let mut attached = device.clone();
        if !device.booted {
            let url = format!("{}/api/devices/boot", ready.hub_origin);
            let body = json!({ "platform": device.platform.as_str(), "id": device.id, "name": device.name });
            let bytes = serde_json::to_vec(&body).unwrap_or_default();
            let response = self.ports.fetch.fetch("POST", &url, Some(&bytes), DEVICE_BOOT_TIMEOUT_MS);
            let Ok(response) = response else {
                return Err(format!("{} failed to boot. {}", device.name, boot_failure_message("launch_failed")));
            };
            let payload = response.json().unwrap_or(Value::Null);
            if !(response.ok && payload.get("ok").and_then(Value::as_bool) == Some(true)) {
                let detail = payload.get("error").and_then(Value::as_str).unwrap_or_default();
                return Err(format!(
                    "{} failed to boot. {}{}",
                    device.name,
                    boot_failure_message(detail),
                    if detail.is_empty() { String::new() } else { format!(" ({detail})") }
                ));
            }
            attached.booted = true;
            if device.platform == DevicePlatform::Android
                && let Some(id) = payload
                    .get("serial")
                    .and_then(Value::as_str)
                    .or_else(|| payload.get("id").and_then(Value::as_str))
                    .filter(|id| DEVICE_ID_PATTERN.is_match(id))
            {
                attached.id = id.to_string();
            }
        }
        if attached.platform == DevicePlatform::Ios {
            let _ignored = self.post_hub_json(
                ready,
                "/vendor/serve-sim/grid/api/start",
                &json!({ "udid": attached.id }),
                HUB_REQUEST_TIMEOUT_MS,
            )?;
        }
        let _ignored = host;
        Ok(attached)
    }

    pub fn close(&mut self, chat_id: &str, host_id: &str, device_id: &str, shutdown: bool) -> Result<(), String> {
        self.load();
        self.view.bump_close(local_session_key(chat_id, host_id, device_id));
        self.sessions.retain(|s| !(s.chat_id == chat_id && s.host_id == host_id && s.device_id == device_id));
        if shutdown {
            if self.ssh.iter().any(|s| s.config.id == host_id) {
                let ready = self.require_ssh(host_id)?;
                let host = self.ssh_host_for(host_id)?;
                let result = host.run(
                    "xcrun",
                    &["simctl".to_string(), "shutdown".to_string(), device_id.to_string()],
                    Some(SIMCTL_SHUTDOWN_TIMEOUT_MS),
                )?;
                if result.code != 0 {
                    return Err("The simulator did not shut down.".to_string());
                }
                let _ignored = ready;
                if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == host_id) {
                    for d in &mut entry.devices {
                        if d.id == device_id {
                            d.booted = false;
                        }
                    }
                }
            } else if host_id != self.ports.host.id() {
                let _ignored = self.require_peer(host_id)?;
                if let Some(peer_port) = self.ports.peers.clone() {
                    peer_port.shutdown(host_id, device_id).map_err(|e| e.to_string())?;
                }
                if let Some((_, entry)) = self.peers.iter_mut().find(|(id, _)| id == host_id) {
                    for d in &mut entry.devices {
                        if d.id == device_id {
                            d.booted = false;
                        }
                    }
                }
            } else {
                let ready = self.require_ready(host_id)?;
                let device = self.devices.iter().find(|d| d.host_id == host_id && d.id == device_id).cloned();
                if device.as_ref().is_some_and(|d| d.platform == DevicePlatform::Android) {
                    self.shutdown_local_ready(&ready, device_id)?;
                } else {
                    let result = self.ports.host.run(
                        "xcrun",
                        &["simctl".to_string(), "shutdown".to_string(), device_id.to_string()],
                        Some(SIMCTL_SHUTDOWN_TIMEOUT_MS),
                    )?;
                    if result.code != 0 {
                        return Err("The simulator did not shut down.".to_string());
                    }
                    for d in &mut self.devices {
                        if d.host_id == host_id && d.id == device_id {
                            d.booted = false;
                        }
                    }
                }
            }
        }
        self.publish();
        Ok(())
    }

    pub fn close_chat(&mut self, chat_id: &str) {
        drop(fs::remove_dir_all(self.base_dir.join("screenshots").join(chat_hash(chat_id))));
        self.view.bump_close(chat_close_key(chat_id));
        let before = self.sessions.len();
        self.sessions.retain(|s| s.chat_id != chat_id);
        if self.sessions.len() != before {
            self.publish();
        }
    }

    pub fn sessions_for_chat(&self, chat_id: &str) -> Vec<DeviceSession> {
        self.sessions.iter().filter(|s| s.chat_id == chat_id).cloned().collect()
    }

    pub fn action(&mut self, input: DeviceActionInput) -> Result<DeviceSettings, String> {
        self.load();
        let host_id = input.host_id.clone();
        if host_id != self.ports.host.id() && !self.ssh.iter().any(|s| s.config.id == host_id) {
            self.require_peer(&host_id)?;
            let device = self.require_peer_device(&host_id, &input.device_id)?;
            drop(device);
            let port = self.ports.peers.clone().ok_or_else(|| "Paired Macs are unavailable.".to_string())?;
            return port.action(&host_id, &input).map_err(|e| e.to_string());
        }
        let ready = self.require_ready(&host_id)?;
        let device = self.require_known_device(&host_id, &input.device_id)?;
        let action_type = action_type_name(&input.action);
        let setting = match &input.action {
            crate::shared::DeviceActionKind::SetToggle { setting, .. } => Some(*setting),
            _ => None,
        };
        let permission = match &input.action {
            crate::shared::DeviceActionKind::SetPermission { permission, .. } => Some(*permission),
            _ => None,
        };
        if !device_action_supported(device.platform, action_type, setting, permission) {
            return Err(match device.platform {
                DevicePlatform::Android => "Android Emulators do not support this setting.".to_string(),
                DevicePlatform::Ios => "iOS Simulators do not support this setting.".to_string(),
            });
        }
        if self.ssh.iter().any(|s| s.config.id == host_id) {
            // SSH host actions run through the remote host's `run`, using the local argv builders.
            let host = self.ssh_host_for(&host_id)?;
            let mut runner = SshRunRunner { host, remote_host_id: host_id.clone() };
            let mut ctx = DeviceHostContext {
                node_path: ready.node_path.clone(),
                hub_origin: ready.hub_origin.clone(),
                helpers: ready.helpers.clone(),
                env: None,
                runner: &mut runner,
            };
            if device.platform == DevicePlatform::Android {
                run_android_device_action(&mut ctx, &input)?;
            } else {
                run_device_action(&mut ctx, &input)?;
            }
            return self.local_settings(&ready, &device);
        }
        self.local_action(&ready, &device, &input)
    }

    fn require_peer_device(&self, host_id: &str, device_id: &str) -> Result<DeviceSummary, String> {
        let entry = self.require_peer(host_id)?;
        let device = entry
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .cloned()
            .ok_or_else(|| "That simulator is no longer available.".to_string())?;
        if !device.booted {
            return Err("Open the simulator before changing its settings.".to_string());
        }
        Ok(device)
    }

    pub fn settings(&mut self, host_id: &str, device_id: &str) -> Result<DeviceSettings, String> {
        self.load();
        if host_id != self.ports.host.id() && !self.ssh.iter().any(|s| s.config.id == host_id) {
            self.require_peer_device(host_id, device_id)?;
            let port = self.ports.peers.clone().ok_or_else(|| "Paired Macs are unavailable.".to_string())?;
            return port.settings(host_id, device_id).map_err(|e| e.to_string());
        }
        let ready = self.require_ready(host_id)?;
        let device = self.require_known_device(host_id, device_id)?;
        self.local_settings(&ready, &device)
    }

    pub fn screenshot(&mut self, host_id: &str, device_id: &str) -> Result<Vec<u8>, String> {
        self.load();
        if host_id != self.ports.host.id() && !self.ssh.iter().any(|s| s.config.id == host_id) {
            let platform = self
                .require_peer(host_id)?
                .devices
                .iter()
                .find(|d| d.id == device_id)
                .map(|d| d.platform)
                .unwrap_or(DevicePlatform::Ios);
            let port = self.ports.peers.clone().ok_or_else(|| "Paired Macs are unavailable.".to_string())?;
            return port.screenshot(host_id, device_id, platform);
        }
        let ready = self.require_ready(host_id)?;
        let android = self
            .all_devices()
            .iter()
            .find(|d| d.host_id == host_id && d.id == device_id)
            .is_some_and(|d| d.platform == DevicePlatform::Android);
        let response = if android {
            let url = format!("{}/vendor/serve-emu/api/screenshot?device={device_id}", ready.hub_origin);
            self.ports.fetch.fetch("GET", &url, None, HUB_REQUEST_TIMEOUT_MS)
        } else {
            let url = format!("{}/vendor/serve-sim/api/screenshot", ready.hub_origin);
            let body = serde_json::to_vec(&json!({ "udid": device_id })).unwrap_or_default();
            self.ports.fetch.fetch("POST", &url, Some(&body), HUB_REQUEST_TIMEOUT_MS)
        }
        .map_err(|e| e.to_string())?;
        let is_png = response.content_type.as_deref().is_some_and(|t| t.starts_with("image/png"));
        if !response.ok || !is_png {
            return Err(if android {
                "The emulator screenshot failed.".to_string()
            } else {
                "The simulator screenshot failed.".to_string()
            });
        }
        Ok(response.body)
    }

    pub fn local_target(
        &mut self,
        host_id: &str,
        device_id: &str,
        booted: bool,
    ) -> Result<(HostReady, DeviceSummary), String> {
        self.load();
        if host_id != self.ports.host.id() {
            return Err("This works only with simulators on this Mac.".to_string());
        }
        let ready = self.require_ready(host_id)?;
        let device = self
            .devices
            .iter()
            .find(|d| d.host_id == host_id && d.id == device_id)
            .cloned()
            .ok_or_else(|| "That simulator is no longer available.".to_string())?;
        if booted && !device.booted {
            return Err("Open the simulator first.".to_string());
        }
        Ok((ready, device))
    }

    pub fn shutdown_local(&mut self, host_id: &str, device_id: &str) -> Result<(), String> {
        self.load();
        if host_id != self.ports.host.id() {
            return Err("This works only with simulators on this Mac.".to_string());
        }
        let ready = self.require_ready(host_id)?;
        if !self.devices.iter().any(|d| d.id == device_id) {
            return Err("That simulator is no longer available.".to_string());
        }
        let result = self.shutdown_local_ready(&ready, device_id);
        self.publish();
        result
    }

    pub fn stream_grant(&mut self) -> Result<DeviceStreamGrant, String> {
        self.load();
        let local_ready = self.consent.streaming && self.ports.host.current().is_some();
        let peer_ready =
            self.consent.streaming && self.peers.iter().any(|(_, e)| e.state.status == DeviceHostStatus::Ready);
        let ssh_ready = self.consent.streaming && self.ssh.iter().any(|s| s.state.status == DeviceHostStatus::Ready);
        if !local_ready && !peer_ready && !ssh_ready {
            self.require_ready(self.ports.host.id())?;
        }
        if self.proxy.is_none() {
            let host = self.ports.host.clone();
            let live_ssh = Arc::clone(&self.live_ssh);
            // Asked on every request: an SSH host connected after the proxy started streams, and one
            // that disconnected stops. A paired Mac is never resolved here: its relay needs pinned TLS
            // and a credential, which this plain loopback proxy cannot carry.
            let resolve = Arc::new(move |host_id: &str| -> Option<String> {
                if host_id == host.id() {
                    return host.current().map(|r| r.hub_origin);
                }
                let ssh = live_ssh.lock().ok()?.get(host_id).cloned()?;
                ssh.current().map(|r| r.hub_origin)
            });
            let handle = self.ports.start_proxy.start(resolve)?;
            self.proxy = Some(ProxyState { handle });
        }
        let now = (self.ports.now_ms)();
        let proxy = self.proxy.as_mut().ok_or_else(|| "The device proxy could not start.".to_string())?;
        Ok(proxy.handle.mint_grant(now))
    }

    pub fn agent_target(
        &mut self,
        chat_id: &str,
        host_id: &str,
        device_id: &str,
    ) -> Result<(String, Vec<String>), String> {
        self.load();
        if !self.agent_access_on() {
            return Err(AGENT_ACCESS_OFF.to_string());
        }
        let is_ssh = self.ssh.iter().any(|s| s.config.id == host_id);
        if host_id != self.ports.host.id() && !is_ssh {
            return Err(format!("Unknown device host {host_id}."));
        }
        let epoch = self.consent_epoch;
        let ready = if is_ssh {
            let entry = self.require_ssh(host_id)?;
            let _ = entry;
            if !is_tool_installed(&self.base_dir, AGENT_DEVICE) {
                return Err(format!(
                    "{} is not installed on this Mac. Ask the user to turn agent access off and on in the Simulator tab.",
                    AGENT_DEVICE.name
                ));
            }
            let host = self.ssh_host_for(host_id)?;
            let mut phases: Vec<(DeviceHostStatus, Option<String>)> = Vec::new();
            host.ensure_agent_ready(false, &mut |phase, detail| {
                phases.push((phase, detail.map(str::to_string)));
            })
            .map_err(|e| match e {
                HostPortError::ToolsMissing(_) => format!(
                    "Agent tools are not installed on {}. Ask the user to install them in Settings → Devices & Bots → Simulator.",
                    self.ssh
                        .iter()
                        .find(|s| s.config.id == host_id)
                        .map(|s| s.config.label.clone())
                        .unwrap_or_else(|| host_id.to_string())
                ),
                other => other.message(),
            })?
        } else {
            self.ports.host.ensure_agent_ready(false).map_err(|e| match e {
                HostPortError::ToolsMissing(tool) => {
                    format!(
                        "{tool} is not installed. Ask the user to turn agent access off and on in the Simulator tab."
                    )
                }
                other => other.message(),
            })?
        };
        if epoch != self.consent_epoch
            || !self.agent_access_on()
            || (is_ssh && !self.ssh.iter().any(|s| s.config.id == host_id))
        {
            if !self.streaming_on() {
                self.stop_host();
            } else if is_ssh {
                if let Ok(host) = self.ssh_host_for(host_id) {
                    host.stop_agent();
                }
            } else {
                self.ports.host.stop_agent();
            }
            return Err(AGENT_ACCESS_OFF.to_string());
        }
        // The shim runs Aiden's pinned local CLI; it drives either the local daemon or the
        // forwarded SSH daemon through the per-host config.
        let entry_path = device_tool_paths(&self.base_dir, AGENT_DEVICE).entry_path.to_string_lossy().to_string();
        let local_node = self.ports.host.current().map(|r| r.node_path).unwrap_or_else(|| "node".to_string());
        let shim_path = self.write_agent_shim_with(&local_node, &entry_path)?;
        let config = agent_device_config_path(&self.base_dir, host_id);
        write_agent_device_config(&config, &ready.base_url, &ready.token)?;
        let session = agent_device_session(chat_id, host_id, device_id);
        Ok((
            shim_path.to_string_lossy().to_string(),
            vec!["--config".to_string(), config.to_string_lossy().to_string(), "--session".to_string(), session],
        ))
    }

    pub fn agent_shim_dir(&self) -> Option<PathBuf> {
        if self.consent.streaming && self.consent.agent_access { self.shim_dir.clone() } else { None }
    }

    pub fn screenshot_dir(&mut self, chat_id: &str) -> Result<PathBuf, String> {
        let dir = self.base_dir.join("screenshots").join(chat_hash(chat_id));
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        Ok(dir)
    }

    pub fn start_host(&mut self, host_id: &str) -> Result<DeviceServiceState, String> {
        self.load();
        if host_id == self.ports.host.id() {
            if !self.consent.streaming {
                return Err(STREAMING_OFF.to_string());
            }
            self.refresh_local_tools();
            let hub_update = tool_needs_update(self.local_tools.as_ref().map(|t| &t.hub));
            let detail = hub_update
                .then(|| device_tool_install_message("the device hub", self.local_tools.as_ref().map(|t| &t.hub)));
            if let Some(ready) = self.start(hub_update, detail) {
                if hub_update {
                    self.reclaim_local(DEVICE_HUB);
                }
                if self.agent_access_on() && tool_needs_update(self.local_tools.as_ref().map(|t| &t.agent)) {
                    // Its failure shows as the host's status; the simulators still list.
                    let _ignored = self.update_local_tool(DeviceToolId::Agent);
                }
                if let Err(error) = self.list_devices(&ready) {
                    self.set_host(DeviceHostStatus::Error, Some(error), None);
                }
            }
            self.refresh_local_tools();
            self.publish();
            return Ok(self.snapshot.clone());
        }
        if !self.ssh.iter().any(|s| s.config.id == host_id) {
            return Err(format!("Unknown device host {host_id}."));
        }
        self.connect_ssh(host_id, false)?;
        Ok(self.snapshot.clone())
    }

    pub fn update_tool(&mut self, host_id: &str, tool: DeviceToolId) -> Result<DeviceServiceState, String> {
        self.load();
        if !self.consent.streaming {
            return Err(STREAMING_OFF.to_string());
        }
        if tool == DeviceToolId::Agent && !self.consent.agent_access {
            return Err("Turn on agent access before installing agent tools.".to_string());
        }
        if host_id == self.ports.host.id() {
            self.update_local_tool(tool)?;
            return Ok(self.snapshot.clone());
        }
        let Some(idx) = self.ssh.iter().position(|s| s.config.id == host_id) else {
            return Err(format!("Unknown device host {host_id}."));
        };
        self.require_install_consent(tool)?;
        let approved = self.ssh_store.tool_consent.get(host_id).copied().unwrap_or_default();
        let next = match tool {
            DeviceToolId::Hub => SshHostToolConsent { hub: true, agent: approved.agent },
            DeviceToolId::Agent => SshHostToolConsent { hub: true, agent: true },
        };
        let mut store = self.ssh_store.clone();
        store.tool_consent.insert(host_id.to_string(), next);
        self.save_ssh_store(store)?;
        if self.ssh[idx].state.status != DeviceHostStatus::Ready || tool == DeviceToolId::Hub {
            drop(self.connect_ssh(host_id, true));
        }
        if tool == DeviceToolId::Agent
            && let Some(entry) = self.ssh.iter().find(|s| s.config.id == host_id)
            && entry.state.status == DeviceHostStatus::Ready
        {
            let host = entry.host.clone();
            // Connecting takes a while; a revoke that landed meanwhile installs nothing.
            self.require_install_consent(tool)?;
            let mut phases: Vec<(DeviceHostStatus, Option<String>)> = Vec::new();
            match host.ensure_agent_ready(true, &mut |phase, detail| phases.push((phase, detail.map(str::to_string)))) {
                Ok(_) => {}
                Err(error) => {
                    if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == host_id) {
                        entry.state =
                            DeviceHostState { status: DeviceHostStatus::Error, detail: Some(error.message()) };
                    }
                }
            }
        }
        let error_detail = self
            .ssh
            .iter()
            .find(|s| s.config.id == host_id)
            .filter(|entry| entry.state.status == DeviceHostStatus::Error)
            .and_then(|entry| entry.state.detail.clone());
        if let Some(detail) = error_detail {
            self.publish();
            return Err(detail);
        }
        self.publish();
        Ok(self.snapshot.clone())
    }

    /// Checked immediately before an install: one whose consent was revoked meanwhile refuses here.
    fn require_install_consent(&self, tool: DeviceToolId) -> Result<(), String> {
        if !self.streaming_on() {
            return Err("Simulator streaming was turned off, so nothing was installed.".to_string());
        }
        if tool == DeviceToolId::Agent && !self.agent_access_on() {
            return Err("Agent access was turned off, so agent tools were not installed.".to_string());
        }
        Ok(())
    }

    /// `installLocalTool(tool)`: installs one pinned helper on this Mac, then reclaims old versions.
    fn update_local_tool(&mut self, tool: DeviceToolId) -> Result<(), String> {
        let before = self.read_local_tools();
        let (spec, name, version) = match tool {
            DeviceToolId::Hub => (DEVICE_HUB, "the device hub", &before.hub),
            DeviceToolId::Agent => (AGENT_DEVICE, "agent tools", &before.agent),
        };
        self.require_install_consent(tool)?;
        self.set_host(DeviceHostStatus::Installing, Some(device_tool_install_message(name, Some(version))), None);
        let installed = self.ports.host.install_tool(tool).unwrap_or_else(|| self.install_local_tool(spec));
        if let Err(error) = installed {
            self.refresh_local_tools();
            self.set_host(DeviceHostStatus::Error, Some(format!("Updating {} failed: {error}", spec.name)), None);
            return Err(error);
        }
        if tool == DeviceToolId::Agent {
            // A daemon an older agent-device started must not keep serving.
            self.ports.host.stop_agent();
        }
        self.reclaim_local(spec);
        self.refresh_local_tools();
        let (status, detail) =
            if self.ports.host.current().is_some() { (DeviceHostStatus::Ready, None) } else { self.idle_status() };
        self.set_host(status, detail, None);
        Ok(())
    }

    fn install_local_tool(&self, spec: ToolSpec) -> Result<(), String> {
        let env = self.production_env();
        let deps = ResolveDeps { env: &env, login_lookup: true };
        let mut deps = deps;
        let npm = resolve_npm(&mut deps).ok_or_else(|| NODE_REQUIRED_REASON.to_string())?;
        let npm_path = PathBuf::from(npm);
        let runner = NpmProcessRunner { path: npm_path, env: env.clone() };
        ensure_tool(&self.base_dir, spec, &runner).map(|_| ()).map_err(|e| e.to_string())
    }

    fn production_env(&self) -> HashMap<String, String> {
        self.ports_env.lock().map(|e| e.clone()).unwrap_or_default()
    }

    pub fn inspect_tools(&mut self) -> DeviceServiceState {
        self.load();
        self.refresh_local_tools();
        self.publish();
        let ids: Vec<String> = self.ssh.iter().map(|s| s.config.id.clone()).collect();
        for id in ids {
            let host = match self.ssh_host_for(&id) {
                Ok(h) => h,
                Err(error) => {
                    if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == id) {
                        entry.tool_inspection_error =
                            Some(format!("Could not check versions: {error} Installed tools were not changed."));
                    }
                    continue;
                }
            };
            match host.inspect() {
                Ok(_) => {
                    if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == id) {
                        entry.tool_inspection_error = None;
                    }
                }
                Err(error) => {
                    if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == id) {
                        entry.tool_inspection_error =
                            Some(format!("Could not check versions: {error} Installed tools were not changed."));
                    }
                }
            }
        }
        self.publish();
        self.snapshot.clone()
    }

    pub fn save_ssh_host(&mut self, config: SshDeviceHostConfig) -> Result<DeviceServiceState, String> {
        self.load();
        if self.ports.ssh.is_none() {
            return Err("SSH device hosts are unavailable.".to_string());
        }
        let hosts = update_ssh_device_hosts(&self.ssh_store.hosts, config.clone(), false)?;
        let existing_idx = self.ssh.iter().position(|s| s.config.id == config.id);
        let mut store = self.ssh_store.clone();
        store.hosts = hosts;
        self.save_ssh_store(store)?;
        if let Some(idx) = existing_idx {
            let old = self.ssh[idx].config.clone();
            let moved =
                old.target != config.target || old.port != config.port || old.identity_file != config.identity_file;
            if moved || self.ssh[idx].state.status != DeviceHostStatus::Ready {
                if let Some(entry) = self.ssh.iter().find(|s| s.config.id == config.id) {
                    entry.host.stop();
                }
                self.drop_ssh_devices(&config.id);
                self.ssh.retain(|s| s.config.id != config.id);
                if moved {
                    let mut store = self.ssh_store.clone();
                    store.tool_consent.remove(&config.id);
                    self.save_ssh_store(store)?;
                }
                self.add_ssh_entry(config);
            } else {
                self.ssh[idx].config = config;
            }
        } else {
            self.add_ssh_entry(config);
        }
        let order: Vec<String> = self.ssh_store.hosts.iter().map(|h| h.id.clone()).collect();
        let mut ordered: Vec<SshHostRuntime> = Vec::new();
        let mut remaining = std::mem::take(&mut self.ssh);
        for id in order {
            if let Some(pos) = remaining.iter().position(|s| s.config.id == id) {
                ordered.push(remaining.remove(pos));
            }
        }
        ordered.append(&mut remaining);
        self.ssh = ordered;
        self.publish();
        Ok(self.snapshot.clone())
    }

    pub fn remove_ssh_host(&mut self, host_id: &str) -> Result<DeviceServiceState, String> {
        self.load();
        if !self.ssh.iter().any(|s| s.config.id == host_id) {
            return Err(format!("Unknown device host {host_id}."));
        }
        let mut store = self.ssh_store.clone();
        store.hosts.retain(|saved| saved.id != host_id);
        store.tool_consent.remove(host_id);
        self.save_ssh_store(store)?;
        if let Some(entry) = self.ssh.iter().find(|s| s.config.id == host_id) {
            entry.host.stop();
        }
        self.drop_ssh_devices(host_id);
        self.ssh.retain(|s| s.config.id != host_id);
        drop(fs::remove_file(agent_device_config_path(&self.base_dir, host_id)));
        self.publish();
        Ok(self.snapshot.clone())
    }

    /// Persists whether helpers may be installed on `host_id` (Settings → Simulator approval).
    pub fn approve_ssh_tools(&mut self, host_id: &str, hub: bool, agent: bool) -> Result<(), String> {
        self.load();
        let mut store = self.ssh_store.clone();
        store.tool_consent.insert(host_id.to_string(), SshHostToolConsent { hub, agent: hub && agent });
        self.save_ssh_store(store)
    }

    pub fn test_ssh_host(&mut self, config: &SshDeviceHostConfig) -> DeviceHostCheck {
        self.load();
        let Some(port) = self.ports.ssh.clone() else {
            return DeviceHostCheck::Failed { error: "SSH device hosts are unavailable.".to_string() };
        };
        if port.is_local_target(config) {
            return DeviceHostCheck::Local;
        }
        let same_destination = self.ssh.iter().find(|s| s.config.id == config.id).is_some_and(|entry| {
            entry.config.target == config.target
                && entry.config.port == config.port
                && entry.config.identity_file == config.identity_file
        });
        let host = if same_destination {
            self.ssh
                .iter()
                .find(|s| s.config.id == config.id)
                .map(|s| Arc::clone(&s.host))
                .unwrap_or_else(|| port.create(config))
        } else {
            port.create(config)
        };
        match host.inspect() {
            Ok(check) => {
                if same_destination && let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == config.id) {
                    entry.tool_inspection_error = None;
                }
                self.publish();
                check
            }
            Err(error) => DeviceHostCheck::Failed { error },
        }
    }

    pub fn set_peers(&mut self, peers: Option<Arc<dyn DevicePeerService>>) {
        self.ports.peers = peers;
    }

    pub fn set_recorder(&mut self, recorder: Option<Arc<dyn DeviceRecorderPort>>) {
        self.recorder = recorder;
    }

    pub fn start_recording(
        &mut self,
        chat_id: &str,
        host_id: &str,
        device_id: &str,
    ) -> Result<DeviceRecordingInfo, String> {
        self.load();
        if !self.consent.streaming {
            return Err(STREAMING_OFF.to_string());
        }
        // Only a listed, booted simulator on this Mac can be recorded.
        let platform = self.local_target(host_id, device_id, true)?.1.platform;
        let Some(recorder) = &self.recorder else {
            return Err("Screen recording is unavailable.".to_string());
        };
        let info = recorder.start(chat_id, host_id, device_id, platform)?;
        self.publish();
        Ok(info)
    }

    pub fn stop_recording(
        &mut self,
        recording_id: &str,
        reason: DeviceRecordingStopReason,
    ) -> Result<DeviceRecordingInfo, String> {
        self.load();
        let Some(recorder) = &self.recorder else {
            return Err("Screen recording is unavailable.".to_string());
        };
        let info = recorder.stop(recording_id, reason)?;
        self.publish();
        Ok(info)
    }

    pub fn recordings(&self) -> Vec<DeviceRecordingInfo> {
        self.recorder.as_ref().map(|r| r.list()).unwrap_or_default()
    }

    /// The recorder itself, so a caller can follow recordings without holding the service.
    pub fn recorder(&self) -> Option<Arc<dyn DeviceRecorderPort>> {
        self.recorder.clone()
    }

    /// `saveRecording`: moves a finished recording to `destination`, or deletes it when the person
    /// cancelled the save dialog (`None`). Returns whether a file was saved.
    pub fn save_recording(&mut self, id: &str, destination: Option<&Path>) -> Result<bool, String> {
        const GONE: &str = "That recording is no longer available.";
        let recorder = self.recorder.clone().ok_or_else(|| "Screen recording is unavailable.".to_string())?;
        let info = recorder.list().into_iter().find(|info| info.id == id).ok_or(GONE)?;
        match info.status {
            crate::shared::DeviceRecordingStatus::Failed => {
                recorder.discard(id);
                return Err(info.error.unwrap_or_else(|| "The recording failed.".to_string()));
            }
            crate::shared::DeviceRecordingStatus::Ready => {}
            _ => return Err("Stop the recording before saving it.".to_string()),
        }
        let (_, file) = recorder.take(id).ok_or(GONE)?;
        let moved = match destination {
            // A rename fails across volumes; the copy does not.
            Some(to) => std::fs::rename(&file, to).or_else(|_| std::fs::copy(&file, to).map(|_| ())),
            None => Ok(()),
        };
        if file.exists() {
            let _ignored = std::fs::remove_file(&file);
        }
        moved.map_err(|e| e.to_string())?;
        Ok(destination.is_some())
    }

    /// Deletes a recording that will not be saved.
    pub fn discard_recording(&mut self, id: &str) {
        if let Some(recorder) = &self.recorder {
            recorder.discard(id);
        }
    }

    pub fn stop(&mut self) {
        self.load();
        if let Some(recorder) = &self.recorder {
            recorder.terminate_all();
        }
        for entry in &self.ssh {
            entry.host.stop();
        }
        self.ssh.clear();
        self.stop_host();
        self.shim_dir = None;
        self.peer_epoch += 1;
        self.peers.clear();
        for listeners in &mut self.sharing_listeners {
            for listener in listeners.iter_mut() {
                listener(false);
            }
            listeners.clear();
        }
        self.view.listeners.lock().unwrap_or_else(PoisonError::into_inner).clear();
        self.reveal_listeners.clear();
        self.publish();
    }

    // ---- Sharing host (`shareHost(audience)`) ------------------------------------------------

    pub fn share_listing(&mut self, mobile: bool, chat_id: Option<&str>) -> SharedSimulatorListing {
        self.load();
        if !self.sharing(mobile) {
            return SharedSimulatorListing {
                sharing: false,
                status: self.host_status,
                detail: None,
                devices: Vec::new(),
                chat_device_ids: None,
            };
        }
        if chat_id.is_none() {
            let ready = match self.ports.host.current() {
                Some(r) => Some(r),
                None => self.start(false, None),
            };
            if let Some(ready) = ready
                && let Err(error) = self.list_devices(&ready)
            {
                self.set_host(DeviceHostStatus::Error, Some(error), None);
            }
        }
        let listed: Vec<DeviceSummary> = if self.sharing(mobile) { self.devices.clone() } else { Vec::new() };
        let chat_device_ids = chat_id.map(|chat_id| {
            let attached: HashSet<&str> = self
                .sessions
                .iter()
                .filter(|s| s.chat_id == chat_id && s.host_id == self.ports.host.id())
                .map(|s| s.device_id.as_str())
                .collect();
            listed.iter().filter(|d| attached.contains(d.id.as_str())).map(|d| d.id.clone()).collect()
        });
        SharedSimulatorListing {
            sharing: self.sharing(mobile),
            status: self.host_status,
            detail: None,
            devices: listed,
            chat_device_ids,
        }
    }

    pub fn share_open(&mut self, mobile: bool, device_id: &str) -> Result<SharedSimulator, String> {
        self.load();
        let ready = self.require_sharing_host(mobile).map_err(|e| e.to_string())?;
        let device = self
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .cloned()
            .ok_or_else(|| "That simulator is no longer available.".to_string())?;
        if mobile && device.platform != DevicePlatform::Ios {
            return Err("Open this device on your Mac to view it.".to_string());
        }
        let attached = self.attach(&ready, &device)?;
        self.publish();
        Ok(SharedSimulator::from(attached))
    }

    pub fn share_shutdown(&mut self, mobile: bool, device_id: &str) -> Result<(), String> {
        self.load();
        let ready = self.require_sharing_host(mobile).map_err(|e| e.to_string())?;
        let device = self
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .cloned()
            .ok_or_else(|| "That simulator is no longer available.".to_string())?;
        if mobile && device.platform != DevicePlatform::Ios {
            return Err("Shut this device down on your Mac.".to_string());
        }
        self.shutdown_local_ready(&ready, device_id)?;
        self.publish();
        Ok(())
    }

    pub fn share_settings(&mut self, mobile: bool, device_id: &str) -> Result<DeviceSettings, String> {
        self.load();
        let ready = self.require_sharing_host(mobile).map_err(|e| e.to_string())?;
        let device = self.require_known_device(self.ports.host.id(), device_id)?;
        self.local_settings(&ready, &device)
    }

    pub fn share_action(&mut self, mobile: bool, input: DeviceActionInput) -> Result<DeviceSettings, String> {
        self.load();
        let ready = self.require_sharing_host(mobile).map_err(|e| e.to_string())?;
        if mobile {
            return Err(
                "Phones can watch, tap, and shut down shared simulators, but not change their settings.".to_string()
            );
        }
        let device = self.require_known_device(self.ports.host.id(), &input.device_id)?;
        self.local_action(&ready, &device, &input)
    }

    pub fn share_listed_device_ids(&self, mobile: bool) -> HashSet<String> {
        if self.sharing(mobile) { self.devices.iter().map(|d| d.id.clone()).collect() } else { HashSet::new() }
    }

    pub fn share_sharing(&self, mobile: bool) -> bool {
        self.sharing(mobile)
    }

    pub fn share_hub_origin(&self, mobile: bool) -> Option<String> {
        if self.sharing(mobile) { self.ports.host.current().map(|r| r.hub_origin) } else { None }
    }

    /// Sends one viewer input event (touch, key, swipe, type) through the injected input port.
    pub fn send_input_event(&mut self, host_id: &str, device_id: &str, event: &str) -> Result<(), String> {
        self.load();
        let _ignored = self.local_target(host_id, device_id, false)?;
        if let Some(input) = self.ports.input.clone() {
            return input.send(host_id, device_id, event);
        }
        let device = self
            .devices
            .iter()
            .find(|d| d.host_id == host_id && d.id == device_id)
            .cloned()
            .ok_or_else(|| "That simulator is no longer available.".to_string())?;
        if device.platform != DevicePlatform::Android {
            return Err("Touch and key input for iOS Simulators is not available in this build.".to_string());
        }
        {
            let key = match event {
                "back" => Some("4"),
                "home" => Some("3"),
                "recents" => Some("187"),
                "power" => Some("26"),
                _ if event.starts_with("key:") => event.strip_prefix("key:"),
                _ if event.starts_with("tap:") => {
                    let coords = event.trim_start_matches("tap:");
                    let parts: Vec<&str> = coords.split(',').collect();
                    if parts.len() != 2 || !parts.iter().all(|p| p.parse::<u32>().is_ok()) {
                        return Err("A touch needs two screen coordinates.".to_string());
                    }
                    {
                        let _ignored = self.ports.host.run(
                            "adb",
                            &[
                                "-s".to_string(),
                                device_id.to_string(),
                                "shell".to_string(),
                                "input".to_string(),
                                "tap".to_string(),
                                parts[0].to_string(),
                                parts[1].to_string(),
                            ],
                            Some(20_000),
                        )?;
                    }
                    None
                }
                _ if event.starts_with("type:") => {
                    let text = event.trim_start_matches("type:");
                    let _ignored = self.ports.host.run(
                        "adb",
                        &[
                            "-s".to_string(),
                            device_id.to_string(),
                            "shell".to_string(),
                            "input".to_string(),
                            "text".to_string(),
                            crate::android_device_actions::device_shell_quote(text),
                        ],
                        Some(20_000),
                    )?;
                    None
                }
                _ => return Err(format!("The emulator input {event:?} is not supported in this build.")),
            };
            if let Some(key) = key {
                let _ignored = self.ports.host.run(
                    "adb",
                    &[
                        "-s".to_string(),
                        device_id.to_string(),
                        "shell".to_string(),
                        "input".to_string(),
                        "keyevent".to_string(),
                        key.to_string(),
                    ],
                    Some(20_000),
                )?;
            }
        }
        Ok(())
    }

    /// Writes text to a local device's clipboard (iOS) or types it into an Android emulator.
    pub fn paste_text(&mut self, host_id: &str, device_id: &str, text: &str) -> Result<usize, String> {
        self.load();
        let (ready, device) = self.local_target(host_id, device_id, true)?;
        if device.platform == DevicePlatform::Android {
            // serve-emu types one gesture per 300-byte piece into the focused field.
            let (text, bytes) = match check_device_clipboard_str(text) {
                DeviceClipboardCheck::Ok { text, bytes } => (text, bytes),
                DeviceClipboardCheck::Err { reason } => return Err(reason),
            };
            let url = format!("{}/vendor/serve-emu/api/text?device={device_id}", ready.hub_origin);
            for piece in chunk_device_text(&text, ANDROID_TEXT_CHUNK_BYTES) {
                let body = serde_json::to_vec(&json!({ "text": piece })).unwrap_or_default();
                let response = self.ports.fetch.fetch("POST", &url, Some(&body), HUB_TEXT_TIMEOUT_MS)?;
                if !response.ok {
                    let payload = response.json().unwrap_or(Value::Null);
                    return Err(match payload.get("error").and_then(Value::as_str).filter(|e| !e.is_empty()) {
                        Some(detail) => format!("The emulator did not accept the text: {detail}"),
                        None => format!("The emulator did not accept the text (HTTP {}).", response.status),
                    });
                }
            }
            return Ok(bytes);
        }
        let host = self.ports.host.clone();
        let mut runner = HostRunRunner { host };
        let value = json!(text);
        crate::device_actions::write_device_clipboard(&mut runner, device.platform, device_id, &value)
    }

    /// Reads a local iOS Simulator's clipboard.
    pub fn copy_text(&mut self, host_id: &str, device_id: &str) -> Result<String, String> {
        self.load();
        let (_ready, device) = self.local_target(host_id, device_id, true)?;
        let host = self.ports.host.clone();
        let mut runner = HostRunRunner { host };
        crate::device_actions::read_device_clipboard(&mut runner, device.platform, device_id).map(|(text, _)| text)
    }

    /// Erases a listed local simulator after the user confirms it.
    pub fn erase_device(&mut self, host_id: &str, device_id: &str) -> Result<bool, String> {
        self.load();
        let (ready, device) = self.local_target(host_id, device_id, false)?;
        let had_booted = device.booted;
        if let Some(recorder) = &self.recorder {
            recorder.discard_for_device(host_id, device_id);
        }
        let outcome = if device.platform == DevicePlatform::Android {
            // A stopped AVD is listed under its name; a running one under its serial, with the AVD as its name.
            let avd_name = if device.booted { device.name.clone() } else { device.id.clone() };
            let mut deps = ServiceEraseDeps {
                service: self,
                ready,
                device_id: device_id.to_string(),
                wipe: None,
                ended: None,
                started: monotonic_now(),
            };
            erase_android_emulator(&mut deps, &avd_name, had_booted, |_| {})
        } else {
            let mut runner = HostRunRunner { host: self.ports.host.clone() };
            crate::device_actions::erase_device(&mut runner, device.platform, device_id, device.booted, |_| {})
                .map(|_| ())
        };
        // The listing learns the device is off whether or not the erase finished.
        self.refresh_local_host();
        self.publish();
        outcome.map(|()| had_booted)
    }

    /// Sets an Android emulator's fold posture through the hub.
    pub fn set_android_fold(
        &mut self,
        host_id: &str,
        device_id: &str,
        posture: &str,
    ) -> Result<crate::client::FoldState, String> {
        self.load();
        let (ready, device) = self.local_target(host_id, device_id, true)?;
        use crate::client::FoldPosture;
        if device.platform != DevicePlatform::Android {
            return Err("Fold posture is only for Android foldable emulators.".to_string());
        }
        let url = format!("{}/vendor/serve-emu/api/fold?device={device_id}", ready.hub_origin);
        // serve-emu calls an open emulator "opened"; the desktop's drawer still says "flat".
        let posture = if posture == "flat" { "opened" } else { posture };
        let body = serde_json::to_vec(&json!({ "posture": posture })).unwrap_or_default();
        let response = self
            .ports
            .fetch
            .fetch("POST", &url, Some(&body), crate::client::ANDROID_FOLD_TIMEOUT_MS as u64)
            .map_err(|e| e.to_string())?;
        let payload = response.json().unwrap_or(Value::Null);
        if !response.ok || payload.get("ok").and_then(Value::as_bool) == Some(false) {
            let refusal = payload.get("error").and_then(Value::as_str).filter(|error| !error.is_empty());
            return Err(refusal.unwrap_or("The emulator did not change its fold posture.").to_string());
        }
        // A hub that answers without a `fold` confirmed the posture it was asked for.
        let asked = FoldPosture::parse(&posture.replace('-', "_")).unwrap_or(FoldPosture::Opened);
        let (posture, angle_deg) = if payload.get("fold").is_some() {
            let fold = crate::client::parse_fold_response(&payload)?;
            let angle = crate::client::android_fold_angle(Some(&fold));
            (fold.posture.unwrap_or(asked), angle.unwrap_or_else(|| asked.default_angle_deg()))
        } else {
            (asked, asked.default_angle_deg())
        };
        Ok(crate::client::FoldState { posture, angle_deg })
    }

    /// Tool versions currently installed on disk for this Mac.
    pub fn local_tool_versions(&self) -> Option<&DeviceToolVersions> {
        self.local_tools.as_ref()
    }

    /// Disconnects one SSH host without forgetting it.
    pub fn close_host_ssh(&mut self, host_id: &str) -> Result<(), String> {
        self.load();
        let Some(idx) = self.ssh.iter().position(|s| s.config.id == host_id) else {
            return Err(format!("Unknown device host {host_id}."));
        };
        let host = Arc::clone(&self.ssh[idx].host);
        host.stop();
        self.drop_ssh_devices(host_id);
        if let Some(entry) = self.ssh.iter_mut().find(|s| s.config.id == host_id) {
            entry.state =
                DeviceHostState { status: DeviceHostStatus::Stopped, detail: Some(SSH_IDLE_DETAIL.to_string()) };
        }
        self.publish();
        Ok(())
    }

    /// Reads the accessibility tree for a listed, booted local device. What the helper reports
    /// when it has none (an animation, a secure window) is in the tree's errors.
    pub fn ax_tree(&mut self, host_id: &str, device_id: &str) -> Result<crate::client::DeviceAxTree, String> {
        self.load();
        let (ready, device) = self.local_target(host_id, device_id, true)?;
        let url = format!("{}{}", ready.hub_origin, crate::client::device_ax_path(device.platform, device_id));
        let response = self.ports.fetch.fetch("GET", &url, None, HUB_REQUEST_TIMEOUT_MS)?;
        crate::client::read_device_ax_response(device.platform, response.status, &response.text())
            .map_err(|error| error.to_string())
    }

    /// [`Self::ax_tree`]'s elements, or the helper's own explanation.
    pub fn ax_nodes(&mut self, host_id: &str, device_id: &str) -> Result<Vec<crate::client::AxNode>, String> {
        let tree = self.ax_tree(host_id, device_id)?;
        tree.errors.into_iter().next().map_or(Ok(tree.elements), Err)
    }

    /// Reads the recent event log / logcat lines for a listed, booted local device.
    pub fn event_log(&mut self, host_id: &str, device_id: &str) -> Result<Vec<String>, String> {
        self.load();
        let (ready, device) = self.local_target(host_id, device_id, true)?;
        let url = if device.platform == DevicePlatform::Android {
            format!("{}/vendor/serve-emu/api/logcat?device={device_id}", ready.hub_origin)
        } else {
            format!("{}/vendor/serve-sim/api/event-log/events?device={device_id}&limit=100", ready.hub_origin)
        };
        let response = self.ports.fetch.fetch_feed(&url, EVENT_LOG_READ_MS)?;
        if !response.ok {
            return Err(match (device.platform, response.status) {
                (DevicePlatform::Android, 429) => "Too many logcat readers are open for this emulator.",
                (DevicePlatform::Android, _) => "Logcat is unavailable for this emulator.",
                (DevicePlatform::Ios, _) => "The event log is unavailable for this simulator.",
            }
            .to_string());
        }
        parse_event_feed(&response.text())
    }
}

/// The lines in one read of serve-sim's event log or serve-emu's logcat feed, oldest first.
fn parse_event_feed(feed: &str) -> Result<Vec<String>, String> {
    let summary = |entry: &Value| {
        let text = ["summary", "msg"]
            .iter()
            .find_map(|key| entry.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()))?;
        Some(match entry.get("kind").and_then(Value::as_str).filter(|kind| !kind.is_empty()) {
            Some(kind) => format!("{kind}  {text}"),
            None => text.to_string(),
        })
    };
    let mut lines = Vec::new();
    for data in crate::client::SseParser::default().push(feed) {
        let Ok(payload) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        if let Some(events) = payload.get("events").and_then(Value::as_array) {
            lines = events.iter().filter_map(summary).collect();
        } else if let Some(line) = payload.get("event").and_then(summary) {
            lines.push(line);
        } else if let Some(batch) = payload.get("lines").and_then(Value::as_array) {
            lines.extend(batch.iter().filter_map(|raw| raw.get("line").and_then(Value::as_str)).map(str::to_string));
        } else if let Some(error) = payload.get("error").and_then(Value::as_str) {
            return Err(format!("Logcat stopped: {error}"));
        }
    }
    Ok(lines)
}

fn action_type_name(action: &crate::shared::DeviceActionKind) -> &'static str {
    use crate::shared::DeviceActionKind as A;
    match action {
        A::SetAppearance { .. } => "setAppearance",
        A::SetTextSize { .. } => "setTextSize",
        A::SetToggle { .. } => "setToggle",
        A::SetLiquidGlass { .. } => "setLiquidGlass",
        A::SetColorFilter { .. } => "setColorFilter",
        A::OpenUrl { .. } => "openUrl",
        A::LaunchApp { .. } => "launchApp",
        A::TerminateApp { .. } => "terminateApp",
        A::SendPush { .. } => "sendPush",
        A::SetPermission { .. } => "setPermission",
        A::SetLocation { .. } => "setLocation",
        A::ClearLocation => "clearLocation",
        A::SetOrientation { .. } => "setOrientation",
    }
}

/// Runs [`erase_android_emulator`] through this Mac's host. The wipe boot blocks until the emulator
/// is told to quit, so it runs on its own thread.
struct ServiceEraseDeps<'a> {
    service: &'a mut DeviceService,
    ready: HostReady,
    device_id: String,
    wipe: Option<std::sync::mpsc::Receiver<DeviceCommandResult>>,
    ended: Option<DeviceCommandResult>,
    started: Instant,
}

fn wipe_boot_lost() -> DeviceCommandResult {
    DeviceCommandResult { stdout: String::new(), stderr: "the emulator did not start".to_string(), code: 1 }
}

impl AndroidEraseDeps for ServiceEraseDeps<'_> {
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        self.service.ports.host.run_with(command, args, options)
    }

    fn start_wipe_boot(&mut self, command: &str, args: &[String], timeout_ms: u64) -> Result<(), String> {
        let host = Arc::clone(&self.service.ports.host);
        let (command, args) = (command.to_string(), args.to_vec());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("device-wipe-boot".to_string())
            .spawn(move || {
                let result = host.run(&command, &args, Some(timeout_ms)).unwrap_or_else(|stderr| DeviceCommandResult {
                    stdout: String::new(),
                    stderr,
                    code: 127,
                });
                drop(tx.send(result));
            })
            .map_err(|e| e.to_string())?;
        self.ended = None;
        self.wipe = Some(rx);
        Ok(())
    }

    fn poll_wipe_boot(&mut self) -> Option<DeviceCommandResult> {
        if self.ended.is_none() {
            self.ended = match self.wipe.as_ref()?.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(wipe_boot_lost()),
            };
        }
        self.ended.clone()
    }

    fn finish_wipe_boot(&mut self) -> DeviceCommandResult {
        if let Some(ended) = self.ended.take() {
            return ended;
        }
        self.wipe.take().and_then(|wipe| wipe.recv().ok()).unwrap_or_else(wipe_boot_lost)
    }

    fn shutdown(&mut self) -> Result<(), String> {
        let device_id = self.device_id.clone();
        self.service.shutdown_local_ready(&self.ready.clone(), &device_id)
    }

    fn sleep(&mut self, ms: u64) {
        wait_ms(ms);
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

struct HostRunRunner {
    host: Arc<dyn LocalDeviceHostPort>,
}

impl crate::device_actions::DeviceCommandRunner for HostRunRunner {
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        self.host.run_with(command, args, options)
    }
}

struct SshRunRunner {
    host: Arc<dyn SshHostPort>,
    remote_host_id: String,
}

impl crate::device_actions::DeviceCommandRunner for SshRunRunner {
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        let _ignored = &self.remote_host_id;
        self.host.run_with(command, args, options)
    }
}

struct NpmProcessRunner {
    path: PathBuf,
    env: HashMap<String, String>,
}

impl crate::device_toolchain::NpmRunner for NpmProcessRunner {
    fn run(&self, args: &[String], timeout_ms: u64) -> Result<crate::device_toolchain::NpmResult, String> {
        run_npm_process(&self.path, args, &self.env, timeout_ms)
    }
}

struct ResolveDeps<'a> {
    env: &'a HashMap<String, String>,
    login_lookup: bool,
}

impl crate::device_toolchain::ExecutableResolutionDeps for ResolveDeps<'_> {
    fn env(&self) -> &HashMap<String, String> {
        self.env
    }
    fn is_executable(&mut self, path: &str) -> bool {
        is_executable_file(Path::new(path))
    }
    fn login_shell_lookup(&mut self, shell: &str, name: &str) -> Result<Option<String>, String> {
        if !self.login_lookup {
            return Ok(None);
        }
        Ok(default_login_shell_lookup(shell, name, self.env))
    }
}

/// Maintenance runner over the Node maintenance script (`run_maintenance` in `device-tool-maintenance.ts`).
pub struct ToolMaintenanceInput<'a> {
    pub node_path: &'a str,
    pub tools_root: &'a Path,
    pub specs: &'a [ToolMaintenanceSpec],
    pub policy: ToolMaintenancePolicy,
}

pub fn run_tool_maintenance(input: ToolMaintenanceInput<'_>) -> Result<Vec<String>, DeviceToolMaintenanceError> {
    let specs: Vec<ToolMaintenanceSpec> =
        input.specs.iter().map(|s| ToolMaintenanceSpec { name: s.name.clone(), version: s.version.clone() }).collect();
    crate::device_tool_maintenance::run_tool_maintenance(
        Path::new(input.node_path),
        input.tools_root,
        &specs,
        input.policy,
    )
}

fn empty_snapshot() -> DeviceServiceState {
    DeviceServiceState {
        host_status: DeviceHostStatus::NeedsConsent,
        host_statuses: BTreeMap::new(),
        hosts: Vec::new(),
        consent: DeviceConsent::default(),
        devices: Vec::new(),
        sessions: Vec::new(),
        tool_versions: crate::shared::ToolVersionSummary {
            hub: DEVICE_HUB.version.to_string(),
            agent: AGENT_DEVICE.version.to_string(),
        },
        unavailable_reason: None,
        ssh_hosts: None,
    }
}

// Keep a field on the service for the production env used by the local tool install helper.
impl DeviceService {}

// Placeholder module hook to be replaced below with `production` constructors.
include!("device_runtime_production.rs");

#[cfg(test)]
#[path = "device_runtime_tests.rs"]
mod tests;
