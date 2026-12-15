//! port-of: main/services/devices/device-service.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_devices::device_actions::DeviceCommandResult;
use aiden_devices::device_runtime::{
    AgentDeviceReady, DeviceFetchPort, DeviceInputPort, DevicePeerService, DeviceProxyFactory, DeviceProxyHandle,
    DeviceService, DeviceServicePorts, DeviceSshPort, FetchResponse, HostHealthListener, HostPortError, HostReady,
    LocalDeviceHostPort, SharedSimulatorListing, parse_android_devices, parse_simctl_devices,
};
use aiden_devices::device_service::{classify_boot_failure, write_device_consent};
use aiden_devices::device_tool_maintenance::{DeviceToolMaintenanceError, ToolMaintenancePolicy, ToolMaintenanceSpec};
use aiden_devices::peer_devices::{DevicePeerHost, PeerDeviceError, PeerSimulator, PeerSimulatorListing};
use aiden_devices::shared::device_ssh_hosts::{
    DeviceHostCheck, DeviceHostPlatformCheck, DeviceToolVersions, SshDeviceHostConfig,
};
use aiden_devices::shared::devices::{
    DeviceActionInput, DeviceConsent, DeviceConsentKind, DeviceHostKind, DeviceHostStatus, DeviceKind, DevicePlatform,
    DeviceServiceState, DeviceSessionOpenedBy, DeviceSettings, DeviceStreamGrant, DeviceToolId, LOCAL_DEVICE_HOST_ID,
};
use aiden_devices::ssh_host_store::read_ssh_hosts;
use serde_json::{Value, json};
use tempfile::tempdir;

const IPHONE: &str = "5C1E4B7A-0000-4000-8000-000000000001";
const IPHONE_OLD: &str = "5C1E4B7A-0000-4000-8000-000000000002";
const IPAD: &str = "5C1E4B7A-0000-4000-8000-000000000003";
const PEER_PHONE: &str = "PEER-PHONE-1";

fn simctl_fixture() -> String {
    json!({
        "devices": {
            "com.apple.CoreSimulator.SimRuntime.iOS-27-0": [
                { "udid": IPHONE_OLD, "name": "iPhone 17", "state": "Shutdown", "isAvailable": true, "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-17" },
                { "udid": IPHONE, "name": "iPhone 17 Pro", "state": "Booted", "isAvailable": true, "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-17-Pro" }
            ],
            "com.apple.CoreSimulator.SimRuntime.iOS-27-1": [
                { "udid": IPAD, "name": "iPad Pro 13-inch (M5)", "state": "Shutdown", "isAvailable": true, "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPad-Pro-13-inch-M5" },
                { "udid": "UNAVAILABLE", "name": "iPhone 16", "state": "Shutdown", "isAvailable": false, "availabilityError": "runtime profile not found" }
            ],
            "com.apple.CoreSimulator.SimRuntime.watchOS-12-0": [
                { "udid": "WATCH", "name": "Apple Watch Ultra 3", "state": "Shutdown", "isAvailable": true }
            ]
        }
    })
    .to_string()
}

fn hub_android_list() -> Value {
    json!({
        "simulators": [],
        "emulators": [
            { "id": "emulator-5554", "name": "Pixel_9_API_35", "version": "Android 15.0", "platform": "android", "booted": true, "physical": false },
            { "id": "Pixel_Fold_API_35", "name": "Pixel_Fold_API_35", "version": "Android 15.0", "platform": "android", "booted": false, "physical": false },
            { "id": "R5CT1234", "name": "Galaxy S24", "version": "Android 14.0", "platform": "android", "booted": true, "physical": true }
        ],
        "errors": []
    })
}
const LIST_AVDS: &str = "Pixel_9_API_35\nPixel_Fold_API_35\nMedium_Tablet_API_36\n";

#[derive(Clone)]
struct Options {
    installed: bool,
    unavailable: Option<String>,
    android: bool,
    ios_reason: Option<String>,
    list_code: i32,
    agent_installed: bool,
    agent_fails: Option<String>,
    screenshot_type: Option<String>,
    refuse: Option<String>,
    refusal: Option<String>,
    boot_serial: Option<String>,
    consent: Option<DeviceConsent>,
    unreachable: Option<String>,
    shutdown_code: i32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            installed: true,
            unavailable: None,
            android: false,
            ios_reason: None,
            list_code: 0,
            agent_installed: true,
            agent_fails: None,
            screenshot_type: None,
            refuse: None,
            refusal: None,
            boot_serial: None,
            consent: None,
            unreachable: None,
            shutdown_code: 0,
        }
    }
}

/// What lands while a fake is inside a call: a revoke, or files an install leaves behind. The
/// TypeScript tests hold the call open with a gate; the Rust service is busy for the whole call, so
/// the only thing that can land is what reaches [`DeviceServiceView`].
type MidCall = Box<dyn FnOnce() + Send>;

/// Runs (once) what was queued for the first call that `matches`.
fn land(queued: &mut Vec<(&'static str, MidCall)>, matches: impl Fn(&str) -> bool) {
    if let Some(index) = queued.iter().position(|(call, _)| matches(call)) {
        (queued.remove(index).1)();
    }
}

#[derive(Default)]
struct HostState {
    mid_call: Vec<(&'static str, MidCall)>,
    health: Option<HostHealthListener>,
    calls: Vec<String>,
    installs: Vec<bool>,
    commands: Vec<Vec<String>>,
    current: Option<HostReady>,
    hub_installed: bool,
    agent_installed: bool,
}

struct FakeHost {
    state: Arc<Mutex<HostState>>,
    options: Options,
}

impl LocalDeviceHostPort for FakeHost {
    fn platform_availability(
        &self,
        platform: DevicePlatform,
    ) -> aiden_devices::shared::devices::DevicePlatformAvailability {
        let reason = if platform == DevicePlatform::Ios {
            self.options.ios_reason.clone()
        } else if self.options.android {
            None
        } else {
            Some("Android SDK not found.".to_string())
        };
        match reason {
            Some(reason) => aiden_devices::shared::devices::DevicePlatformAvailability {
                platform,
                available: false,
                reason: Some(reason),
            },
            None => {
                aiden_devices::shared::devices::DevicePlatformAvailability { platform, available: true, reason: None }
            }
        }
    }
    fn hub_installed(&self) -> bool {
        self.state.lock().unwrap().hub_installed
    }
    fn agent_installed(&self) -> bool {
        self.state.lock().unwrap().agent_installed
    }
    fn current(&self) -> Option<HostReady> {
        self.state.lock().unwrap().current.clone()
    }
    fn ensure_ready(
        &self,
        allow_install: bool,
        on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push("ensureReady".to_string());
        state.installs.push(allow_install);
        land(&mut state.mid_call, |call| call == "ensureReady");
        if let Some(reason) = &self.options.unavailable {
            return Err(HostPortError::Unavailable(reason.clone()));
        }
        if !state.hub_installed {
            if !allow_install {
                return Err(HostPortError::ToolsMissing("expo-device-hub".to_string()));
            }
            on_phase(DeviceHostStatus::Installing, Some("expo-device-hub@0.12.0"));
            state.hub_installed = true;
        }
        on_phase(DeviceHostStatus::Starting, None);
        let ready = HostReady {
            node_path: "/fake/node".to_string(),
            hub_origin: "http://127.0.0.1:52000".to_string(),
            helpers: aiden_devices::device_actions::DeviceHostHelpers::default(),
        };
        state.current = Some(ready.clone());
        Ok(ready)
    }
    fn ensure_agent_ready(&self, allow_install: bool) -> Result<AgentDeviceReady, HostPortError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push("ensureAgentReady".to_string());
        state.installs.push(allow_install);
        land(&mut state.mid_call, |call| call == "ensureAgentReady");
        if let Some(error) = &self.options.agent_fails {
            return Err(HostPortError::Failed(error.clone()));
        }
        if !state.agent_installed {
            if !allow_install {
                return Err(HostPortError::ToolsMissing("agent-device".to_string()));
            }
            state.agent_installed = true;
        }
        Ok(AgentDeviceReady {
            base_url: "http://127.0.0.1:54000".to_string(),
            token: "daemon-token".to_string(),
            entry_path: "/pinned/agent-device/bin.js".to_string(),
        })
    }
    fn run(&self, command: &str, args: &[String], _timeout_ms: Option<u64>) -> Result<DeviceCommandResult, String> {
        let mut state = self.state.lock().unwrap();
        let mut joined = vec![command.to_string()];
        joined.extend(args.iter().cloned());
        state.commands.push(joined);
        if command == "emulator" && args == ["-list-avds"] {
            let out = if self.options.android { LIST_AVDS.to_string() } else { String::new() };
            return Ok(DeviceCommandResult { stdout: out, stderr: String::new(), code: 0 });
        }
        if command == "xcrun" && args.first().map(String::as_str) == Some("simctl") {
            match args.get(1).map(String::as_str) {
                Some("list") => {
                    return Ok(DeviceCommandResult {
                        stdout: simctl_fixture(),
                        stderr: String::new(),
                        code: self.options.list_code,
                    });
                }
                Some("shutdown") => {
                    return Ok(DeviceCommandResult {
                        stdout: String::new(),
                        stderr: String::new(),
                        code: self.options.shutdown_code,
                    });
                }
                _ => {}
            }
        }
        Ok(DeviceCommandResult { stdout: String::new(), stderr: String::new(), code: 0 })
    }
    fn interrupt(&self) {
        // The job that is running holds the state, as a real start holds the host's start lock; the
        // interrupt does not wait for it.
        if let Ok(mut state) = self.state.try_lock() {
            state.calls.push("interrupt".to_string());
        }
    }
    fn on_health(&self, listener: HostHealthListener) {
        self.state.lock().unwrap().health = Some(listener);
    }
    fn stop_agent(&self) {
        self.state.lock().unwrap().calls.push("stopAgent".to_string());
    }
    fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        state.calls.push("stop".to_string());
        state.current = None;
    }
}

struct HubState {
    mid_call: Vec<(&'static str, MidCall)>,
    calls: Vec<(String, Option<Value>)>,
    android_booted: Option<String>,
}

struct FakeHub {
    state: Arc<Mutex<HubState>>,
    options: Options,
}

impl DeviceFetchPort for FakeHub {
    fn fetch(&self, method: &str, url: &str, body: Option<&[u8]>, _timeout_ms: u64) -> Result<FetchResponse, String> {
        let parsed = body.and_then(|b| serde_json::from_slice::<Value>(b).ok());
        {
            let mut state = self.state.lock().unwrap();
            state.calls.push((url.to_string(), parsed.clone()));
            land(&mut state.mid_call, |route| url.ends_with(route));
        }
        if let Some(unreachable) = &self.options.unreachable
            && url.ends_with(unreachable)
        {
            return Err("fetch failed".to_string());
        }
        let boot_body = if url.ends_with("/boot") { parsed.as_ref() } else { None };
        if let Some(body) = boot_body
            && body.get("platform").and_then(Value::as_str) == Some("android")
        {
            self.state.lock().unwrap().android_booted = body.get("name").and_then(Value::as_str).map(str::to_string);
        }
        let screenshot = url.contains("/screenshot");
        let mut android_list = hub_android_list();
        if let Some(booted) = &self.state.lock().unwrap().android_booted
            && let Some(emulators) = android_list.get_mut("emulators").and_then(Value::as_array_mut)
        {
            for device in emulators {
                if device.get("name").and_then(Value::as_str) == Some(booted.as_str()) {
                    device["id"] =
                        json!(self.options.boot_serial.clone().unwrap_or_else(|| "emulator-5556".to_string()));
                    device["booted"] = json!(true);
                }
            }
        }
        let refused = self.options.refuse.as_deref().is_some_and(|route| url.ends_with(route));
        let payload = if screenshot {
            vec![0x89, 0x50, 0x4e, 0x47]
        } else if url.ends_with("/api/devices") && method == "GET" {
            serde_json::to_vec(&android_list).unwrap()
        } else if refused {
            serde_json::to_vec(&json!({ "ok": false, "error": self.options.refusal.clone().unwrap_or_else(|| "boot failed".to_string()) })).unwrap()
        } else if boot_body.is_some() {
            serde_json::to_vec(&json!({ "ok": true, "serial": self.options.boot_serial.clone().unwrap_or_else(|| "emulator-5556".to_string()) })).unwrap()
        } else {
            serde_json::to_vec(&json!({ "ok": true })).unwrap()
        };
        let content_type = if screenshot {
            self.options.screenshot_type.clone().unwrap_or_else(|| "image/png".to_string())
        } else {
            "application/json".to_string()
        };
        Ok(FetchResponse { ok: !refused, status: 200, content_type: Some(content_type), body: payload })
    }
}

#[derive(Default)]
struct ProxyState {
    starts: usize,
    closed_hosts: Vec<String>,
    closed: bool,
}

struct FakeProxyFactory {
    state: Arc<Mutex<ProxyState>>,
}

impl DeviceProxyFactory for FakeProxyFactory {
    fn start(
        &self,
        _resolve_hub: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    ) -> Result<Box<dyn DeviceProxyHandle>, String> {
        self.state.lock().unwrap().starts += 1;
        Ok(Box::new(FakeProxy { state: Arc::clone(&self.state) }))
    }
}

struct FakeProxy {
    state: Arc<Mutex<ProxyState>>,
}

impl DeviceProxyHandle for FakeProxy {
    fn mint_grant(&mut self, now_ms: i64) -> DeviceStreamGrant {
        DeviceStreamGrant {
            origin: "http://127.0.0.1:53000".to_string(),
            token: "T".repeat(43),
            expires_at: now_ms + 60_000,
        }
    }
    fn close_host(&mut self, host_id: &str) {
        self.state.lock().unwrap().closed_hosts.push(host_id.to_string());
    }
    fn close(&mut self) {
        self.state.lock().unwrap().closed = true;
    }
}

struct FakeInput;
impl DeviceInputPort for FakeInput {
    fn send(&self, _host_id: &str, _device_id: &str, _event: &str) -> Result<(), String> {
        Ok(())
    }
}

struct FakeMaintenance {
    calls: Arc<Mutex<Vec<String>>>,
}

impl aiden_devices::device_runtime::DeviceMaintenancePort for FakeMaintenance {
    fn run(
        &self,
        _node_path: &str,
        tools_root: &Path,
        specs: &[ToolMaintenanceSpec],
        policy: ToolMaintenancePolicy,
    ) -> Result<Vec<String>, DeviceToolMaintenanceError> {
        self.calls.lock().unwrap().push(format!(
            "{}:{}:{}",
            if policy == ToolMaintenancePolicy::Prune { "prune" } else { "reclaim" },
            tools_root.display(),
            specs.len()
        ));
        // Simulate pruning by deleting non-pinned completed installs like the Node script.
        if policy == ToolMaintenancePolicy::Prune {
            for spec in specs {
                let dir = tools_root.join(&spec.name);
                if let Ok(entries) = fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        let name = entry.file_name();
                        let name = name.to_string_lossy();
                        if name.starts_with('.') || name == spec.version {
                            continue;
                        }
                        if entry.path().join(".install-complete").exists() {
                            drop(fs::remove_dir_all(entry.path()));
                        }
                    }
                }
            }
        }
        Ok(vec![])
    }
}

#[derive(Default)]
struct PeerState {
    mid_call: Vec<(&'static str, MidCall)>,
    hosts: Vec<DevicePeerHost>,
    listings: BTreeMap<String, Result<Option<PeerSimulatorListing>, String>>,
    calls: Vec<String>,
    open_override: Option<Result<PeerSimulator, String>>,
}

struct FakePeer {
    state: Arc<Mutex<PeerState>>,
}

impl DevicePeerService for FakePeer {
    fn hosts(&self) -> Vec<DevicePeerHost> {
        self.state.lock().unwrap().hosts.clone()
    }
    fn list(&self, host_id: &str) -> Result<Option<PeerSimulatorListing>, PeerDeviceError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("list:{host_id}"));
        land(&mut state.mid_call, |call| call == "list");
        match state.listings.get(host_id) {
            Some(Ok(listing)) => Ok(listing.clone()),
            Some(Err(_)) | None => Err(PeerDeviceError::Transport("ECONNREFUSED".to_string())),
        }
    }
    fn open(&self, host_id: &str, device_id: &str) -> Result<PeerSimulator, PeerDeviceError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("open:{host_id}:{device_id}"));
        land(&mut state.mid_call, |call| call == "open");
        if let Some(over) = &state.open_override {
            return over.clone().map_err(PeerDeviceError::Transport);
        }
        let listing = match state.listings.get(host_id) {
            Some(Ok(Some(listing))) => listing,
            _ => return Err(PeerDeviceError::Transport("missing".to_string())),
        };
        let mut dev = listing
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .cloned()
            .ok_or_else(|| PeerDeviceError::Transport("missing".to_string()))?;
        dev.booted = true;
        Ok(dev)
    }
    fn shutdown(&self, host_id: &str, device_id: &str) -> Result<(), PeerDeviceError> {
        self.state.lock().unwrap().calls.push(format!("shutdown:{host_id}:{device_id}"));
        Ok(())
    }
    fn settings(&self, host_id: &str, device_id: &str) -> Result<DeviceSettings, PeerDeviceError> {
        self.state.lock().unwrap().calls.push(format!("settings:{host_id}:{device_id}"));
        Ok(DeviceSettings::default())
    }
    fn action(&self, host_id: &str, input: &DeviceActionInput) -> Result<DeviceSettings, PeerDeviceError> {
        self.state.lock().unwrap().calls.push(format!("action:{host_id}:{}", input.device_id));
        Ok(DeviceSettings::default())
    }
    fn screenshot(&self, host_id: &str, device_id: &str, _platform: DevicePlatform) -> Result<Vec<u8>, String> {
        self.state.lock().unwrap().calls.push(format!("screenshot:{host_id}:{device_id}"));
        Ok(vec![0x89, 0x50, 0x4e, 0x47])
    }
    fn upstream_origin(&self, host_id: &str) -> Option<String> {
        (host_id == "studio").then(|| "https://studio.local:47831".to_string())
    }
}

struct FakeSsh {
    state: Arc<Mutex<SshState>>,
}
#[derive(Default)]
struct SshState {
    calls: Vec<String>,
    fail: Option<String>,
    missing_tool: Option<String>,
    inspect_fail: Option<String>,
    local_target: bool,
}

struct FakeSshHost {
    id: String,
    state: Arc<Mutex<SshState>>,
    current: Mutex<Option<HostReady>>,
}

impl DeviceSshPort for FakeSsh {
    fn create(&self, config: &SshDeviceHostConfig) -> Arc<dyn aiden_devices::device_runtime::SshHostPort> {
        Arc::new(FakeSshHost { id: config.id.clone(), state: Arc::clone(&self.state), current: Mutex::new(None) })
    }
    fn is_local_target(&self, _config: &SshDeviceHostConfig) -> bool {
        self.state.lock().unwrap().local_target
    }
}

impl aiden_devices::device_runtime::SshHostPort for FakeSshHost {
    fn ensure_ready(
        &self,
        allow_install: bool,
        on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("ssh:{}:ensureReady:{allow_install}", self.id));
        if let Some(error) = &state.fail {
            return Err(HostPortError::Failed(error.clone()));
        }
        if let Some(tool) = &state.missing_tool {
            return Err(HostPortError::ToolsMissing(tool.clone()));
        }
        on_phase(DeviceHostStatus::Starting, None);
        let ready = HostReady {
            node_path: "/ssh/node".to_string(),
            hub_origin: "http://127.0.0.1:54000".to_string(),
            helpers: aiden_devices::device_actions::DeviceHostHelpers::default(),
        };
        *self.current.lock().unwrap() = Some(ready.clone());
        Ok(ready)
    }
    fn ensure_agent_ready(
        &self,
        allow_install: bool,
        _on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<AgentDeviceReady, HostPortError> {
        self.state.lock().unwrap().calls.push(format!("ssh:{}:ensureAgentReady:{allow_install}", self.id));
        Ok(AgentDeviceReady {
            base_url: "http://127.0.0.1:54001".to_string(),
            token: "ssh-token".to_string(),
            entry_path: "/ssh/agent.js".to_string(),
        })
    }
    fn inspect(&self) -> Result<DeviceHostCheck, String> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("ssh:{}:inspect", self.id));
        if let Some(error) = &state.inspect_fail {
            return Err(error.clone());
        }
        Ok(DeviceHostCheck::Connected {
            node_version: "22.1.0".to_string(),
            platforms: vec![DeviceHostPlatformCheck { platform: "ios".to_string(), available: true, reason: None }],
            tools: None,
        })
    }
    fn current(&self) -> Option<HostReady> {
        self.current.lock().unwrap().clone()
    }
    fn run(&self, command: &str, args: &[String], _timeout_ms: Option<u64>) -> Result<DeviceCommandResult, String> {
        let mut state = self.state.lock().unwrap();
        let mut joined = vec![format!("ssh:{}:{command}", self.id)];
        joined.extend(args.iter().cloned());
        state.calls.push(joined.join(" "));
        if command == "xcrun" && args.get(1).map(String::as_str) == Some("list") {
            return Ok(DeviceCommandResult {
                stdout: simctl_fixture().replace(
                    &format!("{IPHONE_OLD}\", \"name\": \"iPhone 17\""),
                    "SSH-UDID-1\", \"name\": \"Mac mini iPhone\"",
                ),
                stderr: String::new(),
                code: 0,
            });
        }
        Ok(DeviceCommandResult { stdout: String::new(), stderr: String::new(), code: 0 })
    }
    fn tools(&self) -> Option<DeviceToolVersions> {
        None
    }
    fn stop_agent(&self) {
        self.state.lock().unwrap().calls.push(format!("ssh:{}:stopAgent", self.id));
    }
    fn stop(&self) {
        self.state.lock().unwrap().calls.push(format!("ssh:{}:stop", self.id));
        *self.current.lock().unwrap() = None;
    }
}

struct Harness {
    base_dir: PathBuf,
    _dir: tempfile::TempDir,
    service: DeviceService,
    host: Arc<Mutex<HostState>>,
    hub: Arc<Mutex<HubState>>,
    proxy: Arc<Mutex<ProxyState>>,
    peer_state: Option<Arc<Mutex<PeerState>>>,
    ssh_state: Option<Arc<Mutex<SshState>>>,
    states: Arc<Mutex<Vec<DeviceServiceState>>>,
    maintenance: Arc<Mutex<Vec<String>>>,
}

impl Harness {
    /// The user turns `kind` off while a call runs; the service applies it after the job.
    fn revoke(&self, kind: DeviceConsentKind) -> MidCall {
        let view = self.service.view();
        Box::new(move || view.begin_revoke(kind))
    }
    fn host_calls(&self, name: &str) -> usize {
        self.host.lock().unwrap().calls.iter().filter(|call| *call == name).count()
    }
    fn saved_consent(&self) -> Value {
        serde_json::from_slice(&fs::read(self.base_dir.join("consent.json")).unwrap()).unwrap()
    }
}

fn with_service(
    options: Options,
    with_peers_listings: Option<BTreeMap<String, Result<Option<PeerSimulatorListing>, String>>>,
    with_ssh: bool,
    run: impl FnOnce(&mut Harness),
) {
    let dir = tempdir().unwrap();
    let base_dir = dir.path().to_path_buf();
    if let Some(consent) = &options.consent {
        write_device_consent(&base_dir, consent).unwrap();
    }
    let host_state = Arc::new(Mutex::new(HostState {
        hub_installed: options.installed,
        agent_installed: options.agent_installed,
        ..Default::default()
    }));
    let host = Arc::new(FakeHost { state: Arc::clone(&host_state), options: options.clone() });
    let hub_state = Arc::new(Mutex::new(HubState { mid_call: Vec::new(), calls: Vec::new(), android_booted: None }));
    let hub = Arc::new(FakeHub { state: Arc::clone(&hub_state), options: options.clone() });
    let proxy_state = Arc::new(Mutex::new(ProxyState::default()));
    let peer_state = with_peers_listings.map(|listings| {
        Arc::new(Mutex::new(PeerState {
            hosts: listings
                .keys()
                .map(|id| DevicePeerHost { id: id.clone(), name: format!("Mac {id}"), enabled: true })
                .collect(),
            listings,
            ..Default::default()
        }))
    });
    let ssh_state = with_ssh.then(|| Arc::new(Mutex::new(SshState::default())));
    let maintenance = Arc::new(Mutex::new(Vec::new()));
    let ports = DeviceServicePorts {
        host,
        fetch: hub,
        peers: peer_state.as_ref().map(|s| Arc::new(FakePeer { state: Arc::clone(s) }) as Arc<dyn DevicePeerService>),
        ssh: ssh_state.as_ref().map(|s| Arc::new(FakeSsh { state: Arc::clone(s) }) as Arc<dyn DeviceSshPort>),
        start_proxy: Arc::new(FakeProxyFactory { state: Arc::clone(&proxy_state) }),
        input: Some(Arc::new(FakeInput)),
        run_maintenance: Some(Arc::new(FakeMaintenance { calls: Arc::clone(&maintenance) })),
        now_ms: Arc::new(|| 1_700_000_000_000),
    };
    let mut service = DeviceService::new(base_dir.clone(), true, ports);
    service.load();
    let states = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&states);
    service.on_state(move |state| sink.lock().unwrap().push(state.clone()));
    let mut harness = Harness {
        base_dir,
        _dir: dir,
        service,
        host: host_state,
        hub: hub_state,
        proxy: proxy_state,
        peer_state,
        ssh_state,
        states,
        maintenance,
    };
    run(&mut harness);
    harness.service.stop();
}

fn with_service_plain(options: Options, run: impl FnOnce(&mut Harness)) {
    with_service(options, None, false, run);
}

fn seed_install(base_dir: &Path, name: &str, version: &str, entry: &[&str]) {
    let dir = base_dir.join("tools").join(name).join(version);
    let mut file = dir.join("node_modules").join(name);
    for seg in entry {
        file = file.join(seg);
    }
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, "").unwrap();
    fs::write(dir.join(".install-complete"), format!("{version}\n")).unwrap();
}

fn ready_listing() -> Result<Option<PeerSimulatorListing>, String> {
    Ok(Some(PeerSimulatorListing {
        sharing: true,
        status: DeviceHostStatus::Ready,
        detail: None,
        devices: vec![PeerSimulator {
            id: PEER_PHONE.to_string(),
            name: "Studio iPhone".to_string(),
            platform: DevicePlatform::Ios,
            version: "iOS 27.0".to_string(),
            booted: false,
            kind: DeviceKind::Iphone,
        }],
    }))
}

/// ts: simctl JSON yields available iOS simulators, booted first, with iPads classified
#[test]
fn simctl_json_yields_available_ios_simulators() {
    let devices = parse_simctl_devices(&simctl_fixture(), LOCAL_DEVICE_HOST_ID);
    assert_eq!(
        devices.iter().map(|d| (d.id.as_str(), d.version.as_str(), d.kind, d.booted)).collect::<Vec<_>>(),
        vec![
            (IPHONE, "iOS 27.0", DeviceKind::Iphone, true),
            (IPAD, "iOS 27.1", DeviceKind::Ipad, false),
            (IPHONE_OLD, "iOS 27.0", DeviceKind::Iphone, false),
        ]
    );
    assert!(devices.iter().all(|d| d.platform == DevicePlatform::Ios && d.host_id == LOCAL_DEVICE_HOST_ID));
    assert!(parse_simctl_devices("not json", LOCAL_DEVICE_HOST_ID).is_empty());
    assert!(parse_simctl_devices("{}", LOCAL_DEVICE_HOST_ID).is_empty());
}

/// ts: loading never starts or installs anything
#[test]
fn loading_never_starts_or_installs() {
    with_service_plain(Options::default(), |h| {
        let state = h.service.load().clone();
        assert_eq!(state.host_status, DeviceHostStatus::NeedsConsent);
        assert_eq!(state.consent, DeviceConsent::default());
        assert_eq!(state.tool_versions.hub, "0.12.0");
        assert_eq!(state.tool_versions.agent, "0.21.12");
        let refreshed = h.service.refresh();
        assert_eq!(refreshed.host_status, DeviceHostStatus::NeedsConsent);
        assert!(h.host.lock().unwrap().calls.is_empty());
    });
    with_service_plain(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        |h| {
            let state = h.service.load().clone();
            assert_eq!(state.host_status, DeviceHostStatus::Stopped);
            assert!(h.host.lock().unwrap().calls.is_empty());
        },
    );
}

/// ts: streaming consent persists, installs, starts, and lists simulators
#[test]
fn streaming_consent_persists() {
    with_service_plain(Options { installed: false, ..Default::default() }, |h| {
        let state = h.service.grant_consent(DeviceConsentKind::Streaming).unwrap();
        assert_eq!(state.host_status, DeviceHostStatus::Ready);
        assert_eq!(state.devices.len(), 3);
        let stored: Value =
            serde_json::from_str(&fs::read_to_string(h.base_dir.join("consent.json")).unwrap()).unwrap();
        assert_eq!(
            stored,
            json!({ "version": 1, "streaming": true, "agentAccess": false, "peerSharing": false, "mobileSharing": false })
        );
        let statuses: Vec<DeviceHostStatus> = h.states.lock().unwrap().iter().map(|s| s.host_status).collect();
        let mut unique: Vec<&'static str> = statuses.iter().map(|s| s.as_str()).collect();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique, vec!["installing", "needs-consent", "ready", "starting"]);
        let installing =
            h.states.lock().unwrap().iter().find(|s| s.host_status == DeviceHostStatus::Installing).cloned();
        assert_eq!(
            installing.unwrap().host_statuses.get("local").and_then(|s| s.detail.clone()).as_deref(),
            Some("expo-device-hub@0.12.0")
        );
    });
}

/// ts: a refresh starts an installed hub but never reinstalls a missing one
#[test]
fn refresh_never_reinstalls_missing() {
    with_service_plain(
        Options {
            installed: false,
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            ..Default::default()
        },
        |h| {
            let state = h.service.refresh();
            assert_eq!(state.host_status, DeviceHostStatus::NeedsConsent);
            assert!(
                state
                    .host_statuses
                    .get("local")
                    .and_then(|s| s.detail.clone())
                    .unwrap_or_default()
                    .contains("installed again")
            );
            assert!(h.host.lock().unwrap().calls.is_empty());
        },
    );
    with_service_plain(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        |h| {
            let state = h.service.refresh();
            assert_eq!(state.host_status, DeviceHostStatus::Ready);
            assert_eq!(h.host.lock().unwrap().calls, vec!["ensureReady"]);
            assert_eq!(
                h.host.lock().unwrap().commands,
                vec![vec![
                    "xcrun".to_string(),
                    "simctl".to_string(),
                    "list".to_string(),
                    "devices".to_string(),
                    "--json".to_string()
                ]]
            );
        },
    );
}

/// ts: an unavailable host reports the user-readable reason
#[test]
fn unavailable_host_reports_reason() {
    with_service_plain(
        Options {
            unavailable: Some("Open Xcode once and accept its license, then try again.".to_string()),
            ..Default::default()
        },
        |h| {
            let state = h.service.grant_consent(DeviceConsentKind::Streaming).unwrap();
            assert_eq!(state.host_status, DeviceHostStatus::Unavailable);
            assert_eq!(
                state.unavailable_reason.as_deref(),
                Some("Open Xcode once and accept its license, then try again.")
            );
        },
    );
}

/// ts: a streaming revoke while a local simulator boots never registers its session
#[test]
fn streaming_revoke_during_boot_never_registers_session() {
    let consent = DeviceConsent { streaming: true, ..Default::default() };
    with_service_plain(Options { consent: Some(consent), ..Default::default() }, |h| {
        h.service.refresh();
        let revoke = h.revoke(DeviceConsentKind::Streaming);
        h.hub.lock().unwrap().mid_call.push(("/boot", revoke));
        let refused =
            h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, DeviceSessionOpenedBy::User).unwrap_err();
        assert!(refused.contains("turned off while opening"), "{refused}");
        assert!(h.service.state().sessions.is_empty());
        assert!(h.service.sessions_for_chat("chat-1").is_empty());
    });
}

/// ts: turning off agent access or sharing while a local simulator boots still opens it
#[test]
fn revoking_agent_or_sharing_keeps_streaming() {
    let consent = DeviceConsent { streaming: true, agent_access: true, peer_sharing: true, mobile_sharing: false };
    with_service_plain(Options { consent: Some(consent), ..Default::default() }, |h| {
        h.service.refresh();
        let (agent, sharing) = (h.revoke(DeviceConsentKind::AgentAccess), h.revoke(DeviceConsentKind::PeerSharing));
        h.hub.lock().unwrap().mid_call.push((
            "/boot",
            Box::new(move || {
                agent();
                sharing();
            }),
        ));
        let session = h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, DeviceSessionOpenedBy::User).unwrap();
        assert_eq!(session.device_id, IPHONE_OLD);
        h.service.revoke_consent(DeviceConsentKind::AgentAccess).unwrap();
        h.service.revoke_consent(DeviceConsentKind::PeerSharing).unwrap();
        let open: Vec<_> = h.service.sessions_for_chat("chat-1").into_iter().map(|s| s.device_id).collect();
        assert_eq!(open, [IPHONE_OLD]);
    });
}

/// ts: closing a simulator while it is still opening wins over the open
#[test]
fn closing_during_open_wins() {
    for close_chat in [false, true] {
        with_service_plain(
            Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
            |h| {
                h.service.refresh();
                // The close lands while `/boot` holds the service job, as it does in the TS race.
                let view = h.service.view();
                h.hub.lock().unwrap().mid_call.push((
                    "/boot",
                    Box::new(move || {
                        if close_chat {
                            view.close_chat("chat-1");
                        } else {
                            view.close_session("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD);
                        }
                    }),
                ));
                let refused = h
                    .service
                    .open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, DeviceSessionOpenedBy::User)
                    .unwrap_err();
                assert!(refused.contains("closed while it was opening"), "{refused}");
                assert!(h.service.sessions_for_chat("chat-1").is_empty());
                // A fresh open after the close still works.
                let reopened =
                    h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, DeviceSessionOpenedBy::User).unwrap();
                assert_eq!(reopened.device_id, IPHONE_OLD);
                assert_eq!(h.service.sessions_for_chat("chat-1").len(), 1);
            },
        );
    }
}

/// ts: a hub that cannot recycle stream helpers still boots and attaches the simulator
#[test]
fn hub_without_recycle_still_attaches() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            unreachable: Some("/readyz".to_string()),
            ..Default::default()
        },
        |h| {
            h.service.refresh();
            let session =
                h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, DeviceSessionOpenedBy::User).unwrap();
            assert_eq!(session.device_id, IPHONE_OLD);
            let paths: Vec<String> = h
                .hub
                .lock()
                .unwrap()
                .calls
                .iter()
                .map(|(url, _)| {
                    let start = url.find("127.0.0.1:52000").map(|i| i + "127.0.0.1:52000".len()).unwrap_or(0);
                    url[start..].to_string()
                })
                .collect();
            assert_eq!(
                paths,
                vec!["/vendor/serve-sim/readyz", "/api/devices/boot", "/vendor/serve-sim/grid/api/start"]
            );
        },
    );
}

/// ts: concurrent opens of one simulator in a chat share a single session
#[test]
fn concurrent_opens_share_single_session() {
    with_service_plain(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        |h| {
            h.service.refresh();
            let first =
                h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, DeviceSessionOpenedBy::User).unwrap();
            let second =
                h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, DeviceSessionOpenedBy::Agent).unwrap();
            assert_eq!(first, second);
            assert_eq!(h.service.sessions_for_chat("chat-1").len(), 1);
        },
    );
}

/// ts: open boots when needed, attaches the stream helper, and is idempotent per chat
#[test]
fn open_is_idempotent_per_chat() {
    with_service_plain(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        |h| {
            assert!(h.service.open("c", LOCAL_DEVICE_HOST_ID, IPHONE, DeviceSessionOpenedBy::User).is_err());
            h.service.refresh();
            let before = h.hub.lock().unwrap().calls.len();
            let session =
                h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, DeviceSessionOpenedBy::User).unwrap();
            assert_eq!(session.device_id, IPHONE_OLD);
            let after = h.hub.lock().unwrap().calls.clone();
            assert!(after[before..].iter().any(|(url, _)| url.ends_with("/api/devices/boot")));
            assert!(after[before..].iter().any(|(url, _)| url.ends_with("/vendor/serve-sim/grid/api/start")));
            h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, DeviceSessionOpenedBy::Agent).unwrap();
            assert_eq!(
                h.hub.lock().unwrap().calls.iter().filter(|(url, _)| url.ends_with("/boot")).count(),
                1,
                "a simulator is never booted twice"
            );
            h.service.open("chat-2", LOCAL_DEVICE_HOST_ID, IPHONE, DeviceSessionOpenedBy::User).unwrap();
            assert_eq!(
                h.hub.lock().unwrap().calls.iter().filter(|(url, _)| url.ends_with("/readyz")).count(),
                1,
                "a running simulator's helper is never recycled"
            );
            assert_eq!(h.service.sessions_for_chat("chat-1").len(), 1);
            assert_eq!(h.service.sessions_for_chat("chat-2").len(), 1);
            assert!(
                h.service
                    .open("chat-1", LOCAL_DEVICE_HOST_ID, "MISSING", DeviceSessionOpenedBy::User)
                    .unwrap_err()
                    .contains("no longer available")
            );
            assert!(
                h.service
                    .open("chat-1", "ssh-1", IPHONE, DeviceSessionOpenedBy::User)
                    .unwrap_err()
                    .contains("Unknown device host")
            );
            assert_eq!(h.service.close("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, false).unwrap(), ());
        },
    );
}

/// ts: a refused boot surfaces the hub error and opens no session
#[test]
fn refused_boot_surfaces_error() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            refuse: Some("/boot".to_string()),
            refusal: Some("Not enough disk space to boot".to_string()),
            ..Default::default()
        },
        |h| {
            h.service.refresh();
            let err =
                h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, DeviceSessionOpenedBy::User).unwrap_err();
            assert!(err.contains("Not enough disk space to boot"), "{err}");
            assert!(err.contains("failed to boot"), "{err}");
            assert!(err.contains("not enough free disk space"), "{err}");
            assert!(h.service.sessions_for_chat("chat-1").is_empty());
        },
    );
}

/// ts: closing a session never shuts the simulator down unless asked
#[test]
fn closing_session_leaves_device_running() {
    with_service_plain(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        |h| {
            h.service.refresh();
            h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE, DeviceSessionOpenedBy::User).unwrap();
            h.service.close("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE, false).unwrap();
            assert!(h.service.state().devices.iter().find(|d| d.id == IPHONE).unwrap().booted);
            assert!(!h.host.lock().unwrap().commands.iter().any(|c| c.contains(&"shutdown".to_string())));
            assert!(h.service.sessions_for_chat("chat-1").is_empty());
            h.service.close("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE, true).unwrap();
            assert_eq!(h.host.lock().unwrap().commands.last().unwrap(), &["xcrun", "simctl", "shutdown", IPHONE]);
            assert!(!h.service.state().devices.iter().find(|d| d.id == IPHONE).unwrap().booted);
        },
    );
}

/// ts: a simulator that refuses to shut down is reported, not shown as off
#[test]
fn failed_shutdown_keeps_device_booted() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            shutdown_code: 1,
            ..Default::default()
        },
        |h| {
            h.service.refresh();
            h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE, DeviceSessionOpenedBy::User).unwrap();
            let err = h.service.close("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE, true).unwrap_err();
            assert_eq!(err, "The simulator did not shut down.");
            assert!(h.service.state().devices.iter().find(|d| d.id == IPHONE).unwrap().booted);
        },
    );
}

/// ts: removing a chat drops only its sessions and leaves simulators running
#[test]
fn removing_chat_drops_only_its_sessions() {
    with_service_plain(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        |h| {
            h.service.refresh();
            h.service.open("c1", LOCAL_DEVICE_HOST_ID, IPHONE, DeviceSessionOpenedBy::User).unwrap();
            h.service.open("c2", LOCAL_DEVICE_HOST_ID, IPHONE, DeviceSessionOpenedBy::User).unwrap();
            let dir = h.service.screenshot_dir("c1").unwrap();
            fs::write(dir.join("shot.png"), "png").unwrap();
            h.service.close_chat("c1");
            assert_eq!(h.service.sessions_for_chat("c1").len(), 0);
            assert_eq!(h.service.sessions_for_chat("c2").len(), 1);
            assert!(h.service.state().devices.iter().find(|d| d.id == IPHONE).unwrap().booted);
            assert!(!dir.exists());
        },
    );
}

/// ts: actions run one simctl argv on a known booted simulator and return fresh settings
#[test]
fn actions_run_on_known_booted_simulator() {
    with_service_plain(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        |h| {
            let action = DeviceActionInput {
                host_id: LOCAL_DEVICE_HOST_ID.to_string(),
                device_id: IPHONE.to_string(),
                action: aiden_devices::shared::devices::DeviceActionKind::SetAppearance {
                    value: aiden_devices::shared::devices::DeviceAppearance::Dark,
                },
            };
            assert!(h.service.action(action.clone()).unwrap_err().contains("Set up simulator streaming first"));
            h.service.refresh();
            let settings = h.service.action(action).unwrap();
            assert_eq!(settings, DeviceSettings::default());
            assert!(
                h.host
                    .lock()
                    .unwrap()
                    .commands
                    .iter()
                    .any(|c| c.join(" ") == format!("xcrun simctl ui {IPHONE} appearance dark"))
            );
            let stopped = DeviceActionInput {
                host_id: LOCAL_DEVICE_HOST_ID.to_string(),
                device_id: IPHONE_OLD.to_string(),
                action: aiden_devices::shared::devices::DeviceActionKind::ClearLocation,
            };
            assert!(h.service.action(stopped).unwrap_err().contains("Open the simulator"));
            assert!(h.service.settings(LOCAL_DEVICE_HOST_ID, "UNKNOWN").unwrap_err().contains("no longer available"));
        },
    );
}

/// ts: revoking agent access stops only the agent; revoking streaming stops the host
#[test]
fn revoking_agent_keeps_streaming_revoking_streaming_clears_all() {
    with_service_plain(Options::default(), |h| {
        assert!(
            h.service
                .grant_consent(DeviceConsentKind::AgentAccess)
                .unwrap_err()
                .contains("before allowing agent access")
        );
        h.service.grant_consent(DeviceConsentKind::Streaming).unwrap();
        assert!(h.service.grant_consent(DeviceConsentKind::AgentAccess).unwrap().consent.agent_access);
        h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE, DeviceSessionOpenedBy::User).unwrap();
        let after_agent = h.service.revoke_consent(DeviceConsentKind::AgentAccess).unwrap();
        assert_eq!(h.host.lock().unwrap().calls, vec!["ensureReady", "ensureAgentReady", "stopAgent"]);
        assert!(h.service.agent_shim_dir().is_none());
        assert_eq!(after_agent.host_status, DeviceHostStatus::Ready);
        assert_eq!(after_agent.sessions.len(), 1);
        let after_streaming = h.service.revoke_consent(DeviceConsentKind::Streaming).unwrap();
        assert_eq!(h.host.lock().unwrap().calls, vec!["ensureReady", "ensureAgentReady", "stopAgent", "stop"]);
        assert_eq!(after_streaming.host_status, DeviceHostStatus::NeedsConsent);
        assert!(after_streaming.sessions.is_empty());
        assert!(after_streaming.devices.is_empty());
        let stored: Value =
            serde_json::from_str(&fs::read_to_string(h.base_dir.join("consent.json")).unwrap()).unwrap();
        assert_eq!(
            stored,
            json!({ "version": 1, "streaming": false, "agentAccess": false, "peerSharing": false, "mobileSharing": false })
        );
    });
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: false, agent_access: true, ..Default::default() }),
            ..Default::default()
        },
        |h| {
            assert_eq!(h.service.load().consent, DeviceConsent::default());
        },
    );
}

/// ts: granting agent access installs agent-device and writes the pinned shim
#[test]
fn granting_agent_access_requires_streaming() {
    with_service_plain(Options { agent_installed: false, ..Default::default() }, |h| {
        h.service.grant_consent(DeviceConsentKind::Streaming).unwrap();
        let state = h.service.grant_consent(DeviceConsentKind::AgentAccess).unwrap();
        assert!(state.consent.agent_access);
        assert_eq!(h.host.lock().unwrap().installs.last().copied(), Some(true));
        let shim = h.base_dir.join("bin").join("agent-device");
        assert!(shim.exists());
        assert_ne!(fs::metadata(&shim).unwrap().permissions().mode() & 0o111, 0);
        assert_eq!(h.service.agent_shim_dir(), Some(h.base_dir.join("bin")));
    });
}

/// ts: a failed agent install leaves access off, and tools never install
#[test]
fn failed_agent_install_leaves_access_off() {
    with_service_plain(
        Options {
            agent_fails: Some("npm exited 1".to_string()),
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            ..Default::default()
        },
        |h| {
            let err = h.service.grant_consent(DeviceConsentKind::AgentAccess).unwrap_err();
            assert_eq!(err, "npm exited 1");
            assert!(!h.service.state().consent.agent_access);
            assert!(h.service.agent_shim_dir().is_none());
        },
    );
    with_service_plain(
        Options {
            agent_installed: false,
            consent: Some(DeviceConsent { streaming: true, agent_access: true, ..Default::default() }),
            ..Default::default()
        },
        |h| {
            let err = h.service.agent_target("c", LOCAL_DEVICE_HOST_ID, IPHONE).unwrap_err();
            assert!(err.contains("agent-device is not installed. Ask the user to turn agent access off and on"));
            assert_eq!(h.host.lock().unwrap().installs, vec![false]);
        },
    );
}

/// ts: a revoke that lands mid-grant wins, and the agent it started is stopped
#[test]
fn revoke_mid_grant_wins() {
    with_service_plain(Options::default(), |h| {
        h.service.grant_consent(DeviceConsentKind::Streaming).unwrap();
        let revoke = h.revoke(DeviceConsentKind::AgentAccess);
        h.host.lock().unwrap().mid_call.push(("ensureAgentReady", revoke));
        let refused = h.service.grant_consent(DeviceConsentKind::AgentAccess).unwrap_err();
        assert!(refused.contains("turned off while it was being set up"), "{refused}");
        assert_eq!(h.host_calls("stopAgent"), 1, "the agent the grant started is stopped");
        assert!(!h.base_dir.join("bin").exists(), "no shim was written");
        h.service.revoke_consent(DeviceConsentKind::AgentAccess).unwrap();
        assert!(!h.service.state().consent.agent_access && h.service.state().consent.streaming);
        assert!(h.service.agent_shim_dir().is_none());
        assert_eq!(h.host_calls("stopAgent"), 2);
        assert_eq!(h.saved_consent()["agentAccess"], json!(false));
    });
}

/// ts: a revoke during an agent tool call wins, and revoking removes the token configs
#[test]
fn revoke_during_agent_tool_call_wins() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, agent_access: true, ..Default::default() }),
            ..Default::default()
        },
        |h| {
            let hosts_dir = h.base_dir.join("hosts").join("local");
            fs::create_dir_all(&hosts_dir).unwrap();
            fs::write(hosts_dir.join("agent.json"), "{}").unwrap();
            h.service.revoke_consent(DeviceConsentKind::AgentAccess).unwrap();
            assert!(h.service.agent_shim_dir().is_none());
            assert!(!h.base_dir.join("hosts").exists());
            assert_eq!(h.host.lock().unwrap().calls.iter().filter(|c| *c == "stopAgent").count(), 1);
            assert!(
                h.service
                    .agent_target("c", LOCAL_DEVICE_HOST_ID, IPHONE)
                    .unwrap_err()
                    .contains("Agent access to simulators is off")
            );
        },
    );
}

/// ts: a streaming revoke during the first install stops the hub it would have started
#[test]
fn streaming_revoke_during_first_install_wins() {
    with_service_plain(Options { installed: false, ..Default::default() }, |h| {
        let revoke = h.revoke(DeviceConsentKind::Streaming);
        h.host.lock().unwrap().mid_call.push(("ensureReady", revoke));
        h.service.grant_consent(DeviceConsentKind::Streaming).unwrap();
        assert!(h.host.lock().unwrap().current.is_none(), "the hub that just started is stopped");
        assert!(!h.service.view().state().consent.streaming, "it never reads as on again");
        assert!(h.host.lock().unwrap().commands.is_empty(), "simulators are never listed after the revoke");
        let state = h.service.revoke_consent(DeviceConsentKind::Streaming).unwrap();
        assert_eq!(state.host_status, DeviceHostStatus::NeedsConsent);
        assert!(!state.consent.streaming && state.devices.is_empty());
    });
}

/// ts: tool versions are read from disk, and pruning keeps only the pinned installs
#[test]
fn tool_versions_read_from_disk() {
    with_service_plain(Options::default(), |h| {
        let chain = h.service.toolchain();
        assert_eq!(chain.tools.len(), 2);
        assert_eq!(chain.tools[0].id, DeviceToolId::Hub);
        assert_eq!(chain.tools[0].name, "expo-device-hub");
        assert_eq!(chain.tools[0].pinned, "0.12.0");
        assert!(chain.tools[0].installed.is_empty());
        assert_eq!(chain.tools[1].id, DeviceToolId::Agent);
        assert_eq!(chain.tools[1].pinned, "0.21.12");
        assert!(chain.tools[1].installed.is_empty());
        seed_install(&h.base_dir, "expo-device-hub", "0.11.0", &["dist", "server", "cli.mjs"]);
        seed_install(&h.base_dir, "expo-device-hub", "0.12.0", &["dist", "server", "cli.mjs"]);
        seed_install(&h.base_dir, "agent-device", "0.20.0", &["bin", "agent-device.mjs"]);
        fs::create_dir_all(h.base_dir.join("tools/expo-device-hub/.staging-abc")).unwrap();
        let before = h.service.toolchain();
        assert_eq!(before.tools[0].installed, vec!["0.11.0", "0.12.0"]);
        assert_eq!(before.tools[1].installed, vec!["0.20.0"]);
        let after = h.service.prune_tools().unwrap();
        assert_eq!(after.tools[0].installed, vec!["0.12.0"]);
        assert!(after.tools[1].installed.is_empty());
        assert!(h.base_dir.join("tools/expo-device-hub/.staging-abc").exists());
        assert!(h.host.lock().unwrap().calls.is_empty());
        assert_eq!(h.maintenance.lock().unwrap().len(), 1);
    });
}

/// ts: removing installed tools turns everything off, stops both helpers, and deletes their files
#[test]
fn removing_tools_turns_everything_off() {
    with_service_plain(
        Options {
            agent_installed: false,
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            ..Default::default()
        },
        |h| {
            seed_install(&h.base_dir, "expo-device-hub", "0.12.0", &["dist", "server", "cli.mjs"]);
            fs::create_dir_all(h.base_dir.join("agent-state")).unwrap();
            fs::create_dir_all(h.base_dir.join("screenshots/x")).unwrap();
            fs::write(h.base_dir.join("hub.json"), "{}").unwrap();
            let state = h.service.remove_tools().unwrap();
            assert_eq!(state.consent, DeviceConsent::default());
            assert_eq!(state.host_status, DeviceHostStatus::NeedsConsent);
            assert!(h.service.agent_shim_dir().is_none());
            assert!(h.host.lock().unwrap().current.is_none());
            assert!(h.host.lock().unwrap().calls.contains(&"stop".to_string()));
            for entry in ["tools", "bin", "agent-state", "hosts", "screenshots", "hub.json"] {
                assert!(!h.base_dir.join(entry).exists(), "{entry}");
            }
            let stored: Value =
                serde_json::from_str(&fs::read_to_string(h.base_dir.join("consent.json")).unwrap()).unwrap();
            assert_eq!(
                stored,
                json!({ "version": 1, "streaming": false, "agentAccess": false, "peerSharing": false, "mobileSharing": false })
            );
        },
    );
}

/// ts: removal waits out an agent install in flight, and a grant waits for the removal
#[test]
fn removal_and_grant_serialize_via_generation() {
    with_service_plain(Options { agent_installed: false, ..Default::default() }, |h| {
        h.service.grant_consent(DeviceConsentKind::Streaming).unwrap();
        let (removal, base) = (h.revoke(DeviceConsentKind::Streaming), h.base_dir.clone());
        h.host.lock().unwrap().mid_call.push((
            "ensureAgentReady",
            Box::new(move || {
                removal();
                seed_install(&base, "agent-device", "0.21.12", &["bin", "agent-device.mjs"]);
            }),
        ));
        let refused = h.service.grant_consent(DeviceConsentKind::AgentAccess).unwrap_err();
        assert!(refused.contains("turned off while it was being set up"), "{refused}");
        assert!(h.base_dir.join("tools/agent-device/0.21.12").exists(), "the late install finished");
        let removed = h.service.remove_tools().unwrap();
        assert!(!removed.consent.agent_access);
        assert!(h.service.agent_shim_dir().is_none());
        // The late install's files are gone too: removal deleted after it settled.
        assert!(h.service.toolchain().tools.iter().all(|t| t.installed.is_empty()));
        let regranted = h.service.grant_consent(DeviceConsentKind::Streaming).unwrap();
        assert!(regranted.consent.streaming && !regranted.consent.agent_access);
    });
}

/// ts: a streaming revoke while the grant is saving wins before npm is contacted
#[test]
fn streaming_revoke_while_saving_wins() {
    with_service_plain(Options { installed: false, ..Default::default() }, |h| {
        let mut revoke = Some(h.revoke(DeviceConsentKind::Streaming));
        h.service.on_state(move |state| {
            if state.consent.streaming
                && let Some(revoke) = revoke.take()
            {
                revoke();
            }
        });
        h.service.grant_consent(DeviceConsentKind::Streaming).unwrap();
        assert!(!h.service.view().state().consent.streaming);
        assert_eq!(h.host_calls("ensureReady"), 0, "no install or start after the revoke");
        assert!(h.host.lock().unwrap().current.is_none());
        assert!(!h.service.revoke_consent(DeviceConsentKind::Streaming).unwrap().consent.streaming);
    });
}

/// ts: an agent grant queued behind another loses to a streaming revoke without installing
#[test]
fn queued_agent_grant_loses_to_streaming_revoke() {
    with_service_plain(Options::default(), |h| {
        h.service.grant_consent(DeviceConsentKind::Streaming).unwrap();
        let revoke = h.revoke(DeviceConsentKind::Streaming);
        h.host.lock().unwrap().mid_call.push(("ensureAgentReady", revoke));
        // The second grant was queued before the revoke, so it runs before it too.
        for _ in 0..2 {
            let refused = h.service.grant_consent(DeviceConsentKind::AgentAccess).unwrap_err();
            assert!(refused.contains("turned off while it was being set up"), "{refused}");
        }
        assert_eq!(h.host_calls("ensureAgentReady"), 1);
        h.service.revoke_consent(DeviceConsentKind::Streaming).unwrap();
        assert!(!h.service.state().consent.agent_access);
    });
}

/// ts: removal waits out an agent tool call in flight, stops what it started, and no shim survives
#[test]
fn removal_waits_out_tool_call() {
    let consent = DeviceConsent { streaming: true, agent_access: true, ..Default::default() };
    with_service_plain(Options { consent: Some(consent), ..Default::default() }, |h| {
        h.service.refresh();
        // Removing turns streaming off for the running call, and then runs after it.
        let removal = h.revoke(DeviceConsentKind::Streaming);
        h.host.lock().unwrap().mid_call.push(("ensureAgentReady", removal));
        let refused = h.service.agent_target("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE).unwrap_err();
        assert!(refused.contains("Agent access to simulators is off"), "{refused}");
        let refused = h.service.agent_target("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE).unwrap_err();
        assert!(refused.contains("Agent access to simulators is off"), "{refused}");
        assert_eq!(h.host_calls("ensureAgentReady"), 1, "a call after the removal was asked for starts nothing");
        let state = h.service.remove_tools().unwrap();
        assert!(!state.consent.agent_access);
        assert!(h.service.agent_shim_dir().is_none());
        assert!(h.host.lock().unwrap().current.is_none(), "the hub the tool call used is stopped");
        assert!(!h.base_dir.join("bin").exists());
        let view = h.service.view();
        h.service.grant_consent(DeviceConsentKind::Streaming).unwrap();
        assert!(view.state().consent.streaming, "the removal ended the revoke it announced");
    });
}

/// ts: the pinned shim is back on PATH after a relaunch only while agent access holds
#[test]
fn pinned_shim_persists_only_with_agent_access() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, agent_access: true, ..Default::default() }),
            ..Default::default()
        },
        |h| {
            let bin = h.base_dir.join("bin");
            fs::create_dir_all(&bin).unwrap();
            fs::write(bin.join("agent-device"), "#!/bin/sh\n").unwrap();
            let mut service2 = DeviceService::new(
                h.base_dir.clone(),
                true,
                // construct a fresh service over the same files
                h.service_ports_for_test(),
            );
            service2.load();
            assert_eq!(service2.agent_shim_dir(), Some(bin.clone()));
            service2.revoke_consent(DeviceConsentKind::AgentAccess).unwrap();
            assert!(service2.agent_shim_dir().is_none());
        },
    );
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, agent_access: true, ..Default::default() }),
            ..Default::default()
        },
        |h| {
            assert!(h.service.agent_shim_dir().is_none(), "no shim file means nothing to put on PATH");
        },
    );
}

impl Harness {
    fn service_ports_for_test(&mut self) -> DeviceServicePorts {
        // Rebuild ports sharing the same fakes (the service was stopped by the harness closure only at the end).
        DeviceServicePorts {
            host: Arc::new(RelayHost { state: Arc::clone(&self.host) }),
            fetch: Arc::new(RelayHub { state: Arc::clone(&self.hub) }),
            peers: None,
            ssh: None,
            start_proxy: Arc::new(FakeProxyFactory { state: Arc::clone(&self.proxy) }),
            input: Some(Arc::new(FakeInput)),
            run_maintenance: Some(Arc::new(FakeMaintenance { calls: Arc::clone(&self.maintenance) })),
            now_ms: Arc::new(|| 1_700_000_000_000),
        }
    }
}

struct RelayHost {
    state: Arc<Mutex<HostState>>,
}
impl LocalDeviceHostPort for RelayHost {
    fn platform_availability(
        &self,
        platform: DevicePlatform,
    ) -> aiden_devices::shared::devices::DevicePlatformAvailability {
        aiden_devices::shared::devices::DevicePlatformAvailability { platform, available: true, reason: None }
    }
    fn hub_installed(&self) -> bool {
        true
    }
    fn agent_installed(&self) -> bool {
        true
    }
    fn current(&self) -> Option<HostReady> {
        self.state.lock().unwrap().current.clone()
    }
    fn ensure_ready(
        &self,
        _allow: bool,
        _on: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError> {
        Err(HostPortError::Failed("unused".to_string()))
    }
    fn ensure_agent_ready(&self, _allow: bool) -> Result<AgentDeviceReady, HostPortError> {
        Err(HostPortError::Failed("unused".to_string()))
    }
    fn run(&self, _command: &str, _args: &[String], _timeout: Option<u64>) -> Result<DeviceCommandResult, String> {
        Ok(DeviceCommandResult { stdout: String::new(), stderr: String::new(), code: 0 })
    }
    fn stop_agent(&self) {}
    fn stop(&self) {}
}
struct RelayHub {
    state: Arc<Mutex<HubState>>,
}
impl DeviceFetchPort for RelayHub {
    fn fetch(&self, _m: &str, _url: &str, _body: Option<&[u8]>, _t: u64) -> Result<FetchResponse, String> {
        let _ = self.state.lock().unwrap().calls.len();
        Ok(FetchResponse {
            ok: true,
            status: 200,
            content_type: Some("application/json".to_string()),
            body: b"{}".to_vec(),
        })
    }
}

/// ts: screenshot directories are private per chat and removed with the chat
#[test]
fn screenshot_dirs_private_per_chat_and_removed() {
    with_service_plain(Options::default(), |h| {
        let first = h.service.screenshot_dir("chat/../1").unwrap();
        let second = h.service.screenshot_dir("chat-2").unwrap();
        assert_ne!(first, second);
        assert_eq!(first.parent(), Some(h.base_dir.join("screenshots").as_path()));
        let name = first.file_name().unwrap().to_string_lossy();
        assert_eq!(name.len(), 24);
        assert!(name.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(fs::metadata(&first).unwrap().permissions().mode() & 0o777, 0o700);
        fs::write(first.join("shot.png"), "png").unwrap();
        h.service.close_chat("chat/../1");
        assert!(!first.exists());
        assert!(second.exists());
    });
}

/// ts: concurrent consent saves never collide on a temp file
#[test]
fn concurrent_consent_saves_never_collide() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, agent_access: true, ..Default::default() }),
            ..Default::default()
        },
        |h| {
            let base = h.base_dir.clone();
            let threads: Vec<_> = (0..8)
                .map(|i| {
                    let base = base.clone();
                    std::thread::spawn(move || {
                        let consent = DeviceConsent {
                            streaming: i % 2 == 0,
                            agent_access: false,
                            peer_sharing: false,
                            mobile_sharing: false,
                        };
                        write_device_consent(&base, &consent).unwrap();
                    })
                })
                .collect();
            for t in threads {
                t.join().unwrap();
            }
            let stored: Value = serde_json::from_str(&fs::read_to_string(base.join("consent.json")).unwrap()).unwrap();
            assert_eq!(stored["version"], 1);
            assert!(stored["streaming"].is_boolean());
            let leftovers: Vec<String> = fs::read_dir(&base)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| n.ends_with(".tmp"))
                .collect();
            assert!(leftovers.is_empty(), "{leftovers:?}");
        },
    );
}

/// ts: reveal reaches every listener until it unsubscribes
#[test]
fn reveal_reaches_listeners() {
    with_service_plain(Options::default(), |h| {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen1 = Arc::clone(&seen);
        let seen2 = Arc::clone(&seen);
        let id1 = h.service.on_reveal(move |chat_id, _| seen1.lock().unwrap().push(format!("a:{chat_id}")));
        let _id2 = h.service.on_reveal(move |chat_id, _| seen2.lock().unwrap().push(format!("b:{chat_id}")));
        let target = aiden_devices::device_runtime::DeviceRevealTarget {
            host_id: LOCAL_DEVICE_HOST_ID.to_string(),
            device_id: IPHONE.to_string(),
        };
        h.service.reveal("chat-1", Some(&target));
        h.service.remove_reveal_listener(id1);
        h.service.reveal("chat-2", None);
        assert_eq!(*seen.lock().unwrap(), vec!["a:chat-1", "b:chat-1", "b:chat-2"]);
    });
}

/// ts: screenshots require PNG, and stream grants start one proxy lazily
#[test]
fn screenshots_require_png_and_proxy_lazy() {
    with_service_plain(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        |h| {
            assert!(h.service.stream_grant().unwrap_err().contains("Set up simulator streaming first"));
            assert_eq!(h.proxy.lock().unwrap().starts, 0);
            h.service.refresh();
            let png = h.service.screenshot(LOCAL_DEVICE_HOST_ID, IPHONE).unwrap();
            assert_eq!(png, vec![0x89, 0x50, 0x4e, 0x47]);
            let grant = h.service.stream_grant().unwrap();
            assert_eq!(grant.origin, "http://127.0.0.1:53000");
            h.service.stream_grant().unwrap();
            assert_eq!(h.proxy.lock().unwrap().starts, 1);
        },
    );
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            screenshot_type: Some("text/html".to_string()),
            ..Default::default()
        },
        |h| {
            h.service.refresh();
            assert!(h.service.screenshot(LOCAL_DEVICE_HOST_ID, IPHONE).unwrap_err().contains("screenshot failed"));
        },
    );
}

/// ts: a failing simulator listing reports an error instead of throwing
#[test]
fn failing_listing_reports_error() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            list_code: 1,
            ..Default::default()
        },
        |h| {
            let state = h.service.refresh();
            assert_eq!(state.host_status, DeviceHostStatus::Error);
            assert!(
                state
                    .host_statuses
                    .get("local")
                    .and_then(|s| s.detail.clone())
                    .unwrap_or_default()
                    .contains("Could not list simulators")
            );
        },
    );
}

/// ts: the hub's emulators and every AVD become Android devices, without physical phones
#[test]
fn hub_emulators_and_avds_exclude_physical_phones() {
    let devices = parse_android_devices(Some(&hub_android_list()), LIST_AVDS, LOCAL_DEVICE_HOST_ID);
    assert_eq!(
        devices.iter().map(|d| (d.id.as_str(), d.name.as_str(), d.version.as_str(), d.booted)).collect::<Vec<_>>(),
        vec![
            ("emulator-5554", "Pixel_9_API_35", "Android 15.0", true),
            ("Medium_Tablet_API_36", "Medium_Tablet_API_36", "Android", false),
            ("Pixel_Fold_API_35", "Pixel_Fold_API_35", "Android 15.0", false),
        ]
    );
    assert!(devices.iter().all(|d| d.platform == DevicePlatform::Android && d.kind == DeviceKind::Other));
    let bad = parse_android_devices(
        Some(&json!({ "emulators": [{ "id": "-s", "name": "x", "platform": "android" }, null, "x"] })),
        "-avd\n\n",
        LOCAL_DEVICE_HOST_ID,
    );
    assert!(bad.is_empty());
    assert!(parse_android_devices(None, "", LOCAL_DEVICE_HOST_ID).is_empty());
}

/// ts: boot failures are classified the way T3 does
#[test]
fn boot_failures_classified() {
    assert_eq!(classify_boot_failure("Not enough disk space to boot"), "disk_space");
    assert_eq!(classify_boot_failure("Timed out waiting for boot"), "timeout");
    assert_eq!(classify_boot_failure("Failed to allocate an emulator port"), "launch_failed");
}

/// ts: Android emulators list beside iOS simulators, and a missing SDK says why
#[test]
fn android_lists_beside_ios_and_missing_sdk_says_why() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            android: true,
            ..Default::default()
        },
        |h| {
            let state = h.service.refresh();
            assert_eq!(state.host_status, DeviceHostStatus::Ready);
            assert_eq!(state.devices.len(), 6);
            assert!(state.devices.iter().any(|d| d.platform == DevicePlatform::Ios));
            assert!(state.devices.iter().any(|d| d.id == "emulator-5554" && d.platform == DevicePlatform::Android));
            let local = state.hosts.iter().find(|h| h.id == "local").unwrap();
            let platforms = local.platforms.as_ref().unwrap();
            assert!(platforms.iter().all(|p| p.available));
        },
    );
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            ios_reason: Some("Xcode was not found.".to_string()),
            ..Default::default()
        },
        |h| {
            let state = h.service.refresh();
            let local = state.hosts.iter().find(|h| h.id == "local").unwrap();
            let platforms = local.platforms.as_ref().unwrap();
            assert_eq!(
                platforms.iter().find(|p| p.platform == DevicePlatform::Ios).unwrap().reason.as_deref(),
                Some("Xcode was not found.")
            );
            assert_eq!(
                platforms.iter().find(|p| p.platform == DevicePlatform::Android).unwrap().reason.as_deref(),
                Some("Android SDK not found.")
            );
            assert!(state.devices.is_empty());
        },
    );
}

/// ts: a Mac without Xcode still lists Android emulators, and a broken Android listing keeps iOS
#[test]
fn mac_without_xcode_keeps_android_and_vice_versa() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            ios_reason: Some("Xcode was not found.".to_string()),
            android: true,
            ..Default::default()
        },
        |h| {
            let state = h.service.refresh();
            assert!(state.devices.iter().any(|d| d.id == "emulator-5554"));
            assert!(state.devices.iter().all(|d| d.platform == DevicePlatform::Android));
        },
    );
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            android: true,
            unreachable: Some("/api/devices".to_string()),
            ..Default::default()
        },
        |h| {
            let state = h.service.refresh();
            assert!(state.devices.iter().any(|d| d.platform == DevicePlatform::Ios));
            let local = state.hosts.iter().find(|h| h.id == "local").unwrap();
            let android =
                local.platforms.as_ref().unwrap().iter().find(|p| p.platform == DevicePlatform::Android).unwrap();
            assert!(!android.available);
            assert!(android.reason.as_deref().unwrap_or_default().contains("Could not list Android emulators"));
        },
    );
}

/// ts: booting an AVD goes through the hub, and the session follows the emulator serial
#[test]
fn booting_avd_session_follows_serial() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            android: true,
            ..Default::default()
        },
        |h| {
            h.service.refresh();
            let session = h
                .service
                .open("chat-1", LOCAL_DEVICE_HOST_ID, "Pixel_Fold_API_35", DeviceSessionOpenedBy::User)
                .unwrap();
            assert_eq!(session.device_id, "emulator-5556");
            assert!(h.hub.lock().unwrap().calls.iter().any(|(url, body)| {
                url.ends_with("/api/devices/boot")
                    && body.as_ref().and_then(|b| b.get("name")).and_then(Value::as_str) == Some("Pixel_Fold_API_35")
            }));
            let dev = h.service.state().devices.iter().find(|d| d.id == "emulator-5556").unwrap();
            assert!(dev.booted);
            assert_eq!(dev.name, "Pixel_Fold_API_35");
            assert!(!h.service.state().devices.iter().any(|d| d.id == "Pixel_Fold_API_35"));
            // Opening it again in the same chat reuses the session.
            h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, "emulator-5556", DeviceSessionOpenedBy::User).unwrap();
            assert_eq!(h.service.sessions_for_chat("chat-1").len(), 1);
            let boots: Vec<_> = h.hub.lock().unwrap().calls.iter().filter_map(|(_, body)| body.clone()).collect();
            assert_eq!(
                boots,
                [json!({ "platform": "android", "id": "Pixel_Fold_API_35", "name": "Pixel_Fold_API_35" })]
            );
        },
    );
}

/// ts: an emulator that fails to boot says why and opens no session
#[test]
fn failed_emulator_boot_opens_no_session() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            android: true,
            refuse: Some("/boot".to_string()),
            refusal: Some("Not enough disk space to boot".to_string()),
            ..Default::default()
        },
        |h| {
            h.service.refresh();
            let err = h
                .service
                .open("chat-1", LOCAL_DEVICE_HOST_ID, "Pixel_Fold_API_35", DeviceSessionOpenedBy::User)
                .unwrap_err();
            assert!(err.contains("failed to boot"));
            assert!(err.contains("not enough free disk space"));
            assert!(h.service.state().sessions.is_empty());
        },
    );
}

/// ts: a running emulator opens without any hub call, and Android actions run adb
#[test]
fn running_emulator_opens_directly() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            android: true,
            ..Default::default()
        },
        |h| {
            h.service.refresh();
            let before = h.hub.lock().unwrap().calls.len();
            h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, "emulator-5554", DeviceSessionOpenedBy::User).unwrap();
            assert!(h.hub.lock().unwrap().calls[before..].iter().all(|(_, body)| body.is_none()));
            h.service
                .action(DeviceActionInput {
                    host_id: LOCAL_DEVICE_HOST_ID.to_string(),
                    device_id: "emulator-5554".to_string(),
                    action: aiden_devices::shared::devices::DeviceActionKind::SetToggle {
                        setting: aiden_devices::shared::devices::DeviceToggle::NetworkEnabled,
                        value: false,
                    },
                })
                .unwrap();
            assert!(
                h.host
                    .lock()
                    .unwrap()
                    .commands
                    .iter()
                    .any(|c| c.join(" ") == "adb -s emulator-5554 shell svc wifi disable")
            );
            assert!(!h.host.lock().unwrap().commands.iter().any(|c| c.first().map(String::as_str) == Some("xcrun") && c.contains(&"emulator-5554".to_string())));
            let push = DeviceActionInput {
                host_id: LOCAL_DEVICE_HOST_ID.to_string(),
                device_id: "emulator-5554".to_string(),
                action: aiden_devices::shared::devices::DeviceActionKind::SendPush {
                    app_id: "com.a.b".to_string(),
                    payload: aiden_devices::shared::devices::DevicePushPayload::Text("Hi".to_string()),
                },
            };
            assert!(h.service.action(push).unwrap_err().contains("Android Emulators do not support this setting"));
            let ios_rotate = DeviceActionInput {
                host_id: LOCAL_DEVICE_HOST_ID.to_string(),
                device_id: IPHONE.to_string(),
                action: aiden_devices::shared::devices::DeviceActionKind::SetOrientation {
                    value: aiden_devices::shared::devices::DeviceOrientationValue::Portrait,
                },
            };
            assert!(h.service.action(ios_rotate).unwrap_err().contains("iOS Simulators do not support this setting"));
            let png = h.service.screenshot(LOCAL_DEVICE_HOST_ID, "emulator-5554").unwrap();
            assert_eq!(png, vec![0x89, 0x50, 0x4e, 0x47]);
            assert!(h.hub.lock().unwrap().calls.iter().any(|(url, body)| url
                == "http://127.0.0.1:52000/vendor/serve-emu/api/screenshot?device=emulator-5554"
                && body.is_none()));
        },
    );
}

/// ts: shutting an emulator down goes through the hub, never simctl
#[test]
fn shutting_emulator_down_uses_hub() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            android: true,
            ..Default::default()
        },
        |h| {
            h.service.refresh();
            h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, "emulator-5554", DeviceSessionOpenedBy::User).unwrap();
            h.service.close("chat-1", LOCAL_DEVICE_HOST_ID, "emulator-5554", true).unwrap();
            let shutdowns: Vec<_> = h
                .hub
                .lock()
                .unwrap()
                .calls
                .iter()
                .filter(|(url, _)| url.ends_with("/api/devices/shutdown"))
                .map(|(_, body)| body.clone())
                .collect();
            assert_eq!(
                shutdowns,
                vec![Some(json!({ "platform": "android", "id": "emulator-5554", "name": "Pixel_9_API_35" }))]
            );
            assert!(!h.host.lock().unwrap().commands.iter().any(|c| c.contains(&"shutdown".to_string())));
            assert!(h.service.sessions_for_chat("chat-1").is_empty());
        },
    );
}

/// ts: erase's shutdown of an emulator uses the hub too, and only for devices this Mac listed
#[test]
fn erase_shutdown_only_for_listed_local_devices() {
    with_service_plain(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            android: true,
            ..Default::default()
        },
        |h| {
            h.service.refresh();
            assert!(
                h.service
                    .shutdown_local(LOCAL_DEVICE_HOST_ID, "emulator-5560")
                    .unwrap_err()
                    .contains("no longer available")
            );
            assert!(h.service.shutdown_local("peer-mac", "emulator-5554").unwrap_err().contains("on this Mac"));
            assert_eq!(
                h.hub.lock().unwrap().calls.iter().filter(|(url, _)| url.ends_with("/api/devices/shutdown")).count(),
                0
            );
            h.service.shutdown_local(LOCAL_DEVICE_HOST_ID, "emulator-5554").unwrap();
            let shutdowns: Vec<_> = h
                .hub
                .lock()
                .unwrap()
                .calls
                .iter()
                .filter(|(url, _)| url.ends_with("/api/devices/shutdown"))
                .map(|(_, body)| body.clone())
                .collect();
            assert_eq!(
                shutdowns,
                vec![Some(json!({ "platform": "android", "id": "emulator-5554", "name": "Pixel_9_API_35" }))]
            );
            assert!(
                !h.host
                    .lock()
                    .unwrap()
                    .commands
                    .iter()
                    .any(|c| c.first().map(String::as_str) == Some("xcrun") && c.contains(&"shutdown".to_string()))
            );
        },
    );
}

/// ts: a refresh lists paired Macs after this Mac, and reports why a Mac has no devices
#[test]
fn refresh_lists_paired_macs_after_local() {
    let mut listings = BTreeMap::new();
    listings.insert("studio".to_string(), ready_listing());
    listings.insert(
        "laptop".to_string(),
        Ok(Some(PeerSimulatorListing {
            sharing: false,
            status: DeviceHostStatus::Ready,
            detail: None,
            devices: vec![],
        })),
    );
    listings.insert("office".to_string(), Err("ECONNREFUSED".to_string()));
    listings.insert("old".to_string(), Ok(None));
    with_service(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        Some(listings),
        false,
        |h| {
            {
                let mut peer = h.peer_state.as_ref().unwrap().lock().unwrap();
                peer.hosts = ["studio", "laptop", "office", "old"]
                    .iter()
                    .map(|id| DevicePeerHost { id: (*id).to_string(), name: format!("Mac {id}"), enabled: true })
                    .collect();
            }
            let state = h.service.refresh();
            assert_eq!(
                state
                    .hosts
                    .iter()
                    .map(|host| (host.id.as_str(), kind_name(host.kind), host.status))
                    .collect::<Vec<_>>(),
                vec![
                    ("local", "local", DeviceHostStatus::Ready),
                    ("studio", "peer", DeviceHostStatus::Ready),
                    ("laptop", "peer", DeviceHostStatus::NeedsConsent),
                    ("office", "peer", DeviceHostStatus::Unavailable),
                ]
            );
            let office = state.hosts.iter().find(|h| h.id == "office").unwrap();
            assert_eq!(office.detail.as_deref(), Some("Could not reach Mac office."));
            let laptop = state.hosts.iter().find(|h| h.id == "laptop").unwrap();
            assert!(laptop.detail.as_deref().unwrap_or_default().contains("sharing is off on Mac laptop"));
            let studio_devices: Vec<_> =
                state.devices.iter().filter(|d| d.host_id == "studio").map(|d| d.id.clone()).collect();
            assert_eq!(studio_devices, vec![PEER_PHONE]);
            assert!(h.peer_state.as_ref().unwrap().lock().unwrap().calls.contains(&"list:old".to_string()));
        },
    );
}

fn kind_name(kind: DeviceHostKind) -> &'static str {
    match kind {
        DeviceHostKind::Local => "local",
        DeviceHostKind::Peer => "peer",
        DeviceHostKind::Ssh => "ssh",
    }
}

/// ts: paired Macs are never contacted without streaming consent or from a local refresh
#[test]
fn paired_macs_not_contacted_without_streaming() {
    let mut listings = BTreeMap::new();
    listings.insert("studio".to_string(), ready_listing());
    with_service(Options::default(), Some(listings.clone()), false, |h| {
        h.service.refresh();
        h.service.refresh_peers();
        assert!(h.peer_state.as_ref().unwrap().lock().unwrap().calls.is_empty());
        assert!(h.service.open("c", "studio", PEER_PHONE, DeviceSessionOpenedBy::User).is_err());
    });
    with_service(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        Some(listings),
        false,
        |h| {
            h.service.refresh_local();
            assert!(h.peer_state.as_ref().unwrap().lock().unwrap().calls.is_empty());
            let state = h.service.state().clone();
            assert_eq!(state.hosts.iter().map(|h| h.id.clone()).collect::<Vec<_>>(), vec!["local"]);
        },
    );
}

/// ts: opening a paired Mac's simulator goes through the peer, and revoking streaming forgets it
#[test]
fn revoking_streaming_forgets_peer_hosts() {
    let mut listings = BTreeMap::new();
    listings.insert("studio".to_string(), ready_listing());
    with_service(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        Some(listings),
        false,
        |h| {
            h.service.refresh_peers();
            assert!(
                h.service
                    .open("c", "studio", IPHONE, DeviceSessionOpenedBy::User)
                    .unwrap_err()
                    .contains("no longer available")
            );
            let session = h.service.open("c", "studio", PEER_PHONE, DeviceSessionOpenedBy::User).unwrap();
            assert_eq!(
                session,
                aiden_devices::shared::devices::DeviceSession {
                    chat_id: "c".to_string(),
                    host_id: "studio".to_string(),
                    device_id: PEER_PHONE.to_string(),
                    opened_by: DeviceSessionOpenedBy::User
                }
            );
            assert!(
                h.peer_state.as_ref().unwrap().lock().unwrap().calls.contains(&format!("open:studio:{PEER_PHONE}"))
            );
            assert!(h.service.state().devices.iter().find(|d| d.id == PEER_PHONE).unwrap().booted);
            h.service.stream_grant().unwrap();
            h.service.close("c", "studio", PEER_PHONE, true).unwrap();
            assert!(
                h.peer_state.as_ref().unwrap().lock().unwrap().calls.contains(&format!("shutdown:studio:{PEER_PHONE}"))
            );
            let state = h.service.revoke_consent(DeviceConsentKind::Streaming).unwrap();
            assert_eq!(state.hosts.iter().map(|h| h.id.clone()).collect::<Vec<_>>(), vec!["local"]);
            assert!(state.sessions.is_empty());
        },
    );
}

/// ts: a streaming revoke during a peer refresh or open is never undone
#[test]
fn streaming_revoke_during_peer_refresh_never_undone() {
    let consent = DeviceConsent { streaming: true, ..Default::default() };
    let options = Options { consent: Some(consent), ..Default::default() };
    let listings = BTreeMap::from([("studio".to_string(), ready_listing())]);
    let host_ids = |h: &Harness| h.service.state().hosts.iter().map(|host| host.id.clone()).collect::<Vec<_>>();
    with_service(options.clone(), Some(listings.clone()), false, |h| {
        let revoke = h.revoke(DeviceConsentKind::Streaming);
        h.peer_state.as_ref().unwrap().lock().unwrap().mid_call.push(("list", revoke));
        h.service.refresh_peers();
        assert_eq!(host_ids(h), ["local"], "the late answer is dropped");
        h.service.revoke_consent(DeviceConsentKind::Streaming).unwrap();
        assert_eq!(host_ids(h), ["local"]);
    });
    with_service(options, Some(listings), false, |h| {
        h.service.refresh_peers();
        let revoke = h.revoke(DeviceConsentKind::Streaming);
        h.peer_state.as_ref().unwrap().lock().unwrap().mid_call.push(("open", revoke));
        let refused = h.service.open("c", "studio", PEER_PHONE, DeviceSessionOpenedBy::User).unwrap_err();
        assert!(refused.contains("turned off while opening"), "{refused}");
        assert!(h.service.state().sessions.is_empty());
        h.service.revoke_consent(DeviceConsentKind::Streaming).unwrap();
        assert_eq!(host_ids(h), ["local"]);
    });
}

/// ts: a paired Mac may rename only a stopped AVD, and only to an emulator serial nobody else has
#[test]
fn paired_mac_avd_rename_validation() {
    let android = |id: &str, booted: bool, name: &str| PeerSimulator {
        id: id.to_string(),
        name: name.to_string(),
        platform: DevicePlatform::Android,
        version: "Android 15.0".to_string(),
        booted,
        kind: DeviceKind::Other,
    };
    let ios = ready_listing().unwrap().unwrap().devices[0].clone();
    let listing = PeerSimulatorListing {
        sharing: true,
        status: DeviceHostStatus::Ready,
        detail: None,
        devices: vec![ios, android("Pixel_9_API_35", false, "Pixel 9"), android("emulator-5554", true, "Pixel Fold")],
    };
    let cases = [
        ("Pixel_9_API_35", Some(android("emulator-5556", true, "Pixel 9")), true),
        ("Pixel_9_API_35", Some(android("emulator-5554", true, "Pixel 9")), false),
        ("Pixel_9_API_35", Some(android("Pixel_Tablet_API_36", true, "Pixel 9")), false),
        ("emulator-5554", Some(android("emulator-5560", true, "Pixel Fold")), false),
        (PEER_PHONE, Some(android("emulator-5556", true, "iPhone")), false),
    ];
    for (device_id, answer, accepted) in cases {
        let mut listings = BTreeMap::new();
        listings.insert("studio".to_string(), Ok(Some(listing.clone())));
        with_service(
            Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
            Some(listings),
            false,
            |h| {
                h.service.refresh_peers();
                h.peer_state.as_ref().unwrap().lock().unwrap().open_override = answer.clone().map(Ok);
                let before =
                    h.service.state().devices.iter().filter(|d| d.host_id == "studio").cloned().collect::<Vec<_>>();
                let opening = h.service.open("c", "studio", device_id, DeviceSessionOpenedBy::User);
                if !accepted {
                    assert!(opening.unwrap_err().contains("answered with a different device"));
                    assert!(h.service.state().sessions.is_empty());
                    assert_eq!(
                        h.service.state().devices.iter().filter(|d| d.host_id == "studio").cloned().collect::<Vec<_>>(),
                        before
                    );
                } else {
                    let session = opening.unwrap();
                    assert_eq!(session.device_id, "emulator-5556");
                    let ids = h
                        .service
                        .state()
                        .devices
                        .iter()
                        .filter(|d| d.host_id == "studio")
                        .map(|d| d.id.clone())
                        .collect::<Vec<_>>();
                    assert_eq!(ids, vec![PEER_PHONE, "emulator-5556", "emulator-5554"]);
                }
            },
        );
    }
}

/// ts: closing a paired Mac's simulator while it is still opening wins over the open
#[test]
fn closing_peer_simulator_during_open_wins() {
    for close_chat in [false, true] {
        let mut listings = BTreeMap::new();
        listings.insert("studio".to_string(), ready_listing());
        with_service(
            Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
            Some(listings),
            false,
            |h| {
                h.service.refresh_peers();
                let view = h.service.view();
                h.peer_state.as_ref().unwrap().lock().unwrap().mid_call.push((
                    "open",
                    Box::new(move || {
                        if close_chat {
                            view.close_chat("c");
                        } else {
                            view.close_session("c", "studio", PEER_PHONE);
                        }
                    }),
                ));
                let refused = h.service.open("c", "studio", PEER_PHONE, DeviceSessionOpenedBy::User).unwrap_err();
                assert!(refused.contains("closed while it was opening"), "{refused}");
                assert!(h.service.sessions_for_chat("c").is_empty());
                h.service.open("c", "studio", PEER_PHONE, DeviceSessionOpenedBy::User).unwrap();
                assert_eq!(h.service.sessions_for_chat("c").len(), 1);
            },
        );
    }
}

/// ts: proxied streams to a paired Mac close when it stops being ready or streaming is revoked
#[test]
fn proxied_streams_close_on_revoke() {
    let mut listings = BTreeMap::new();
    listings.insert("studio".to_string(), ready_listing());
    with_service(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        Some(listings),
        false,
        |h| {
            h.service.refresh_peers();
            h.service.stream_grant().unwrap();
            h.peer_state.as_ref().unwrap().lock().unwrap().listings.insert(
                "studio".to_string(),
                Ok(Some(PeerSimulatorListing {
                    sharing: false,
                    status: DeviceHostStatus::Ready,
                    detail: None,
                    devices: vec![],
                })),
            );
            h.service.refresh_peers();
            assert_eq!(h.proxy.lock().unwrap().closed_hosts, vec!["studio"]);
            h.service.revoke_consent(DeviceConsentKind::Streaming).unwrap();
            assert_eq!(h.proxy.lock().unwrap().closed_hosts, vec!["studio", "studio"]);
            assert!(h.proxy.lock().unwrap().closed);
        },
    );
}

/// ts: paired Macs reach this Mac's simulators only while streaming and sharing are both on
#[test]
fn paired_macs_need_streaming_and_peer_sharing() {
    with_service(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        None,
        false,
        |h| {
            let changes = Arc::new(Mutex::new(Vec::new()));
            let changes_sink = Arc::clone(&changes);
            h.service.on_sharing_changed(false, move |sharing| changes_sink.lock().unwrap().push(sharing));
            h.service.refresh();
            assert!(!h.service.share_sharing(false));
            let listing = h.service.share_listing(false, None);
            assert_eq!(
                listing,
                SharedSimulatorListing {
                    sharing: false,
                    status: DeviceHostStatus::Ready,
                    detail: None,
                    devices: vec![],
                    chat_device_ids: None
                }
            );
            assert!(h.service.share_hub_origin(false).is_none());
            assert!(!h.service.share_listed_device_ids(false).contains(IPHONE));
            assert!(h.service.share_open(false, IPHONE).unwrap_err().contains("sharing is off"));
            h.service.grant_consent(DeviceConsentKind::PeerSharing).unwrap();
            assert!(h.service.share_sharing(false));
            let listing = h.service.share_listing(false, None);
            assert!(listing.sharing);
            assert!(listing.devices.iter().any(|d| d.id == IPHONE));
            assert!(listing.devices.iter().all(|d| d.host_id == LOCAL_DEVICE_HOST_ID));
            assert_eq!(h.service.share_hub_origin(false).as_deref(), Some("http://127.0.0.1:52000"));
            assert!(h.service.share_listed_device_ids(false).contains(IPHONE));
            assert!(!h.service.share_listed_device_ids(false).contains("NOT-LISTED"));
            h.service.revoke_consent(DeviceConsentKind::PeerSharing).unwrap();
            assert!(!h.service.share_sharing(false));
            h.service.grant_consent(DeviceConsentKind::PeerSharing).unwrap();
            h.service.revoke_consent(DeviceConsentKind::Streaming).unwrap();
            assert_eq!(*changes.lock().unwrap(), vec![true, false, true, false]);
            assert!(!h.service.state().consent.peer_sharing);
            assert!(
                h.service
                    .grant_consent(DeviceConsentKind::PeerSharing)
                    .unwrap_err()
                    .contains("Set up simulator streaming")
            );
        },
    );
}

/// ts: phones reach this Mac's simulators only through their own consent
#[test]
fn phones_need_mobile_sharing_consent() {
    with_service(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        None,
        false,
        |h| {
            let mobile_changes = Arc::new(Mutex::new(Vec::new()));
            let desktop_changes = Arc::new(Mutex::new(Vec::new()));
            {
                let sink = Arc::clone(&mobile_changes);
                h.service.on_sharing_changed(true, move |s| sink.lock().unwrap().push(s));
                let sink = Arc::clone(&desktop_changes);
                h.service.on_sharing_changed(false, move |s| sink.lock().unwrap().push(s));
            }
            assert!(!h.service.share_sharing(true));
            let listing = h.service.share_listing(true, None);
            assert!(!listing.sharing);
            assert_eq!(listing.status, DeviceHostStatus::Stopped);
            assert!(h.service.share_open(true, IPHONE).unwrap_err().contains("sharing is off"));
            h.service.grant_consent(DeviceConsentKind::MobileSharing).unwrap();
            assert!(h.service.state().consent.mobile_sharing);
            assert!(h.service.share_sharing(true));
            assert!(!h.service.share_sharing(false));
            // Chat-scoped listing answers from what is known and never starts the hub.
            let chat_listing = h.service.share_listing(true, Some("chat-1"));
            assert!(chat_listing.sharing);
            assert_eq!(chat_listing.status, DeviceHostStatus::Stopped);
            assert!(chat_listing.devices.is_empty());
            assert_eq!(chat_listing.chat_device_ids, Some(vec![]));
            assert!(h.host.lock().unwrap().calls.is_empty());
            let listing = h.service.share_listing(true, None);
            assert_eq!(listing.devices.len(), 3);
            h.service.open("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, DeviceSessionOpenedBy::User).unwrap();
            h.service.open("chat-2", LOCAL_DEVICE_HOST_ID, IPAD, DeviceSessionOpenedBy::User).unwrap();
            assert_eq!(
                h.service.share_listing(true, Some("chat-1")).chat_device_ids,
                Some(vec![IPHONE_OLD.to_string()])
            );
            assert_eq!(h.service.share_listing(true, Some("chat-3")).chat_device_ids, Some(vec![]));
            assert!(h.service.share_listed_device_ids(true).contains(IPHONE_OLD));
            assert_eq!(h.service.share_hub_origin(true).as_deref(), Some("http://127.0.0.1:52000"));
            assert!(h.service.share_hub_origin(false).is_none());
            h.service.revoke_consent(DeviceConsentKind::MobileSharing).unwrap();
            assert!(!h.service.share_listed_device_ids(true).contains(IPHONE_OLD));
            assert!(h.service.share_hub_origin(true).is_none());
            h.service.grant_consent(DeviceConsentKind::PeerSharing).unwrap();
            h.service.grant_consent(DeviceConsentKind::MobileSharing).unwrap();
            h.service.revoke_consent(DeviceConsentKind::Streaming).unwrap();
            assert_eq!(*mobile_changes.lock().unwrap(), vec![true, false, true, false]);
            assert_eq!(*desktop_changes.lock().unwrap(), vec![true, false]);
            assert!(!h.service.state().consent.mobile_sharing);
            assert!(
                h.service
                    .grant_consent(DeviceConsentKind::MobileSharing)
                    .unwrap_err()
                    .contains("Set up simulator streaming")
            );
        },
    );
}

/// ts: phones see shared Android emulators but open only iOS Simulators
#[test]
fn phones_see_android_but_open_only_ios() {
    with_service(
        Options {
            consent: Some(DeviceConsent { streaming: true, ..Default::default() }),
            android: true,
            ..Default::default()
        },
        None,
        false,
        |h| {
            h.service.load();
            h.service.grant_consent(DeviceConsentKind::MobileSharing).unwrap();
            let listing = h.service.share_listing(true, None);
            let emulator = listing.devices.iter().find(|d| d.id == "emulator-5554").unwrap();
            assert_eq!(emulator.platform, DevicePlatform::Android);
            let before = h.hub.lock().unwrap().calls.len();
            let err = h.service.share_open(true, "emulator-5554").unwrap_err();
            assert!(err.contains("Open this device on your Mac"), "{err}");
            assert_eq!(h.hub.lock().unwrap().calls.len(), before);
            let iphone = listing.devices.iter().find(|d| d.platform == DevicePlatform::Ios).unwrap();
            assert_eq!(h.service.share_open(true, &iphone.id).unwrap().id, iphone.id);
            let denied_before = h.hub.lock().unwrap().calls.len();
            let commands_before = h.host.lock().unwrap().commands.len();
            assert!(
                h.service
                    .share_shutdown(true, "emulator-5554")
                    .unwrap_err()
                    .contains("Shut this device down on your Mac")
            );
            let input = DeviceActionInput {
                host_id: LOCAL_DEVICE_HOST_ID.to_string(),
                device_id: iphone.id.clone(),
                action: aiden_devices::shared::devices::DeviceActionKind::SetAppearance {
                    value: aiden_devices::shared::devices::DeviceAppearance::Dark,
                },
            };
            assert!(h.service.share_action(true, input).unwrap_err().contains("Phones can watch"));
            assert_eq!(h.hub.lock().unwrap().calls.len(), denied_before);
            assert_eq!(h.host.lock().unwrap().commands.len(), commands_before);
            assert!(
                h.service.share_listing(true, None).devices.iter().find(|d| d.id == "emulator-5554").unwrap().booted
            );
            h.service.grant_consent(DeviceConsentKind::PeerSharing).unwrap();
            h.service.share_shutdown(false, "emulator-5554").unwrap();
            assert!(h.hub.lock().unwrap().calls.iter().any(|(url, _)| url.ends_with("/api/devices/shutdown")));
        },
    );
}

// SSH-specific tests use the SSH port.
fn with_ssh_service(options: Options, run: impl FnOnce(&mut Harness)) {
    with_service(options, None, true, run);
}

#[test]
fn ssh_hosts_persist_and_connect_only_on_explicit_action() {
    with_ssh_service(
        Options { consent: Some(DeviceConsent { streaming: true, ..Default::default() }), ..Default::default() },
        |h| {
            let config = SshDeviceHostConfig {
                id: "ssh-mini01".to_string(),
                label: "Mac Mini".to_string(),
                target: "me@mini.local".to_string(),
                identity_file: None,
                port: Some(2222),
            };
            let state = h.service.save_ssh_host(config.clone()).unwrap();
            assert!(state.hosts.iter().any(|host| host.id == "ssh-mini01" && host.kind == DeviceHostKind::Ssh));
            assert!(h.ssh_state.as_ref().unwrap().lock().unwrap().calls.is_empty(), "saving does not connect");
            assert_eq!(read_ssh_hosts(&h.base_dir).hosts.len(), 1);
            let check = h.service.test_ssh_host(&config);
            assert!(matches!(check, DeviceHostCheck::Connected { .. }));
            assert_eq!(h.ssh_state.as_ref().unwrap().lock().unwrap().calls, vec!["ssh:ssh-mini01:inspect"]);
            let connected = h.service.start_host("ssh-mini01").unwrap();
            let ssh = connected.hosts.iter().find(|host| host.id == "ssh-mini01").unwrap();
            assert_eq!(ssh.status, DeviceHostStatus::Ready);
            assert!(h.service.state().devices.iter().any(|d| d.host_id == "ssh-mini01"));
            let removed = h.service.remove_ssh_host("ssh-mini01").unwrap();
            assert!(!removed.hosts.iter().any(|host| host.id == "ssh-mini01"));
            assert!(read_ssh_hosts(&h.base_dir).hosts.is_empty());
        },
    );
}

#[test]
fn ssh_host_missing_helpers_need_consent_and_errors_are_reported() {
    with_ssh_service(Options::default(), |h| {
        let config = SshDeviceHostConfig {
            id: "ssh-mini01".to_string(),
            label: "Mac Mini".to_string(),
            target: "me@mini.local".to_string(),
            identity_file: None,
            port: None,
        };
        h.service.save_ssh_host(config).unwrap();
        h.service.grant_consent(DeviceConsentKind::Streaming).unwrap();
        h.ssh_state.as_ref().unwrap().lock().unwrap().missing_tool = Some("expo-device-hub".to_string());
        let state = h.service.start_host("ssh-mini01").unwrap();
        let ssh = state.hosts.iter().find(|host| host.id == "ssh-mini01").unwrap();
        assert_eq!(ssh.status, DeviceHostStatus::NeedsConsent);
        assert!(ssh.detail.as_deref().unwrap_or_default().contains("Install the simulator helpers"));
        h.ssh_state.as_ref().unwrap().lock().unwrap().missing_tool = None;
        h.ssh_state.as_ref().unwrap().lock().unwrap().fail = Some("ECONNREFUSED".to_string());
        let state = h.service.start_host("ssh-mini01").unwrap();
        assert_eq!(state.hosts.iter().find(|host| host.id == "ssh-mini01").unwrap().status, DeviceHostStatus::Error);
    });
}

// Extra coverage (Rust only): the lock-free view answers while a service job runs, and a consent
// the user turns off reads as off before that job ends.
#[test]
fn the_view_turns_a_consent_off_before_the_service_gets_to_it() {
    let consent = DeviceConsent { streaming: true, agent_access: true, peer_sharing: true, mobile_sharing: true };
    with_service_plain(Options { consent: Some(consent), ..Default::default() }, |h| {
        h.service.refresh();
        let view = h.service.view();
        // The service is exclusively borrowed here, as it is for the whole of a job.
        let service = &mut h.service;
        assert!(view.sharing(false) && view.sharing(true));
        assert_eq!(view.shared_device_ids(true).len(), 3);

        view.begin_revoke(DeviceConsentKind::MobileSharing);
        assert!(!view.sharing(true) && view.shared_device_ids(true).is_empty());
        assert!(view.sharing(false), "paired desktops keep their own switch");
        assert!(!view.state().consent.mobile_sharing && view.state().consent.agent_access);

        // Off, on, off again in quick succession: the second off still holds after the first job.
        view.begin_revoke(DeviceConsentKind::MobileSharing);
        service.revoke_consent(DeviceConsentKind::MobileSharing).unwrap();
        service.grant_consent(DeviceConsentKind::MobileSharing).unwrap();
        assert!(!view.sharing(true));
        service.revoke_consent(DeviceConsentKind::MobileSharing).unwrap();
        service.grant_consent(DeviceConsentKind::MobileSharing).unwrap();
        assert!(view.sharing(true), "a later grant turns it back on");

        // The origin of the running hub is readable without the service lock.
        assert_eq!(view.hub_origin(false), Some("http://127.0.0.1:52000".to_string()));
        assert!(view.hub_origin(true).is_some());

        view.begin_revoke(DeviceConsentKind::Streaming);
        let off = view.state().consent;
        assert_eq!(off, DeviceConsent::default(), "streaming off turns everything off");
        assert!(!view.sharing(false) && view.agent_shim_dir().is_none());
        assert!(view.hub_origin(false).is_none() && view.hub_origin(true).is_none());
    });
}

// Extra coverage (Rust only): the registered service's view is found while a job holds the service,
// which is what lets a paired device's live stream end at once when sharing turns off.
#[test]
fn a_registered_services_view_is_found_while_a_job_holds_it() {
    use aiden_devices::device_runtime::{
        device_service_view, register_shared_device_service, unregister_shared_device_service,
    };
    let dir = tempdir().unwrap();
    let env = std::collections::HashMap::new();
    let service =
        DeviceService::production(dir.path().to_path_buf(), false, "darwin", env, None, Arc::new(|| 1_700_000_000_000));
    let service = Arc::new(Mutex::new(service));
    register_shared_device_service(Arc::clone(&service));
    unregister_shared_device_service(&service);
    let held = service.lock().unwrap();
    let (found, wait) = std::sync::mpsc::channel();
    let reader = Arc::clone(&service);
    std::thread::spawn(move || found.send(device_service_view(&reader).sharing(true)));
    assert_eq!(wait.recv_timeout(std::time::Duration::from_secs(2)), Ok(false));
    drop(held);
}

/// Not in the TS suite, where a close is never behind another job: a session the view closed while the
/// service works is gone from every state that work publishes.
#[test]
fn a_session_closed_while_the_service_works_is_not_published_again() {
    let consent = DeviceConsent { streaming: true, ..Default::default() };
    with_service_plain(Options { consent: Some(consent), ..Default::default() }, |h| {
        h.service.refresh();
        for chat in ["chat-1", "chat-2"] {
            h.service.open(chat, LOCAL_DEVICE_HOST_ID, IPHONE, DeviceSessionOpenedBy::User).unwrap();
        }
        h.states.lock().unwrap().clear();
        let view = h.service.view();
        let close = Arc::clone(&view);
        h.hub
            .lock()
            .unwrap()
            .mid_call
            .push(("/boot", Box::new(move || close.close_session("chat-1", LOCAL_DEVICE_HOST_ID, IPHONE))));
        h.service.open("chat-2", LOCAL_DEVICE_HOST_ID, IPHONE_OLD, DeviceSessionOpenedBy::User).unwrap();
        let chats = |state: &DeviceServiceState| state.sessions.iter().map(|s| s.chat_id.clone()).collect::<Vec<_>>();
        let states = h.states.lock().unwrap().clone();
        let closed = states.iter().position(|state| !chats(state).contains(&"chat-1".to_string()));
        let closed = closed.expect("the close was announced");
        assert!(states[closed..].iter().all(|state| !chats(state).contains(&"chat-1".to_string())));
        assert_eq!(chats(&view.state()), ["chat-2", "chat-2"]);
        assert!(h.service.sessions_for_chat("chat-1").is_empty());
    });
}

/// Not in the TS suite: a hub restart shows without waiting for the service, and a switch turned off
/// meanwhile wins over it.
#[test]
fn a_hub_restart_reaches_the_view_and_the_service() {
    let consent = DeviceConsent { streaming: true, ..Default::default() };
    with_service_plain(Options { consent: Some(consent), ..Default::default() }, |h| {
        h.service.refresh();
        let mut health = h.host.lock().unwrap().health.take().expect("the service listens");
        let view = h.service.view();

        health("restarting", None);
        assert_eq!(view.state().host_status, DeviceHostStatus::Starting);
        health("failed", Some("The hub would not start."));
        let failed = view.state();
        assert_eq!(failed.host_status, DeviceHostStatus::Error);
        assert_eq!(failed.host_statuses[LOCAL_DEVICE_HOST_ID].detail.as_deref(), Some("The hub would not start."));
        assert_eq!(h.service.load().host_status, DeviceHostStatus::Error);
        health("ready", None);
        assert_eq!(h.service.load().host_status, DeviceHostStatus::Ready);

        let interrupts = h.host_calls("interrupt");
        view.begin_revoke(DeviceConsentKind::Streaming);
        assert_eq!(h.host_calls("interrupt"), interrupts + 1, "the hub is ended before the service is free");
        assert_eq!(h.host_calls("stop"), 0);
        health("restarting", None);
        assert_ne!(view.state().host_status, DeviceHostStatus::Starting);
        h.service.revoke_consent(DeviceConsentKind::Streaming).unwrap();
        assert_eq!(h.host_calls("stop"), 1);
        assert!(view.state().sessions.is_empty());
    });
}
