//! Shared fake host/hub/SSH/proxy ports for the simulator e2e specs. Tests inject this through
//! `aiden_desktop::devices::set_test_ports_factory` so the real `DeviceService` runs without
//! spawning `xcrun`, `adb`, `node`, `npm` or `ssh`.

#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_devices::device_hub_proxy::{DeviceHubProxyServer, ProxyHubTarget};

use aiden_devices::device_actions::{DeviceCommandOptions, DeviceCommandResult};
use aiden_devices::device_runtime::{
    AgentDeviceReady, DeviceFetchPort, DeviceInputPort, DeviceMaintenancePort, DevicePeerService, DeviceProxyFactory,
    DeviceProxyHandle, DeviceServicePorts, DeviceSshPort, FetchResponse, HostPortError, HostReady, LocalDeviceHostPort,
    SshHostPort,
};
use aiden_devices::device_tool_maintenance::{DeviceToolMaintenanceError, ToolMaintenancePolicy, ToolMaintenanceSpec};
use aiden_devices::shared::device_ssh_hosts::{DeviceHostCheck, DeviceHostPlatformCheck, SshDeviceHostConfig};
use aiden_devices::shared::devices::{DeviceHostStatus, DevicePlatform, DevicePlatformAvailability, DeviceStreamGrant};

pub const IOS_UDID: &str = "5A1E2E00-0000-4000-8000-00000000E2E0";
pub const IOS_NAME: &str = "iPhone 17 Pro";
pub const ANDROID_SERIAL: &str = "emulator-5554";
pub const ANDROID_AVD: &str = "Pixel_9_API_35";

pub fn simctl_json(devices: &[(&str, &str, bool)]) -> String {
    let entries: Vec<_> = devices
        .iter()
        .map(|(udid, name, booted)| {
            serde_json::json!({
                "udid": udid,
                "name": name,
                "state": if *booted { "Booted" } else { "Shutdown" },
                "isAvailable": true,
                "deviceTypeIdentifier": if name.contains("iPad") {
                    "com.apple.CoreSimulator.SimDeviceType.iPad-Pro"
                } else {
                    "com.apple.CoreSimulator.SimDeviceType.iPhone-17-Pro"
                }
            })
        })
        .collect();
    serde_json::json!({
        "devices": {
            "com.apple.CoreSimulator.SimRuntime.iOS-27-0": entries
        }
    })
    .to_string()
}

#[derive(Debug, Default)]
pub struct FakeState {
    pub calls: Mutex<Vec<String>>,
    pub commands: Mutex<Vec<(String, Vec<String>)>>,
    pub hub_calls: Mutex<Vec<(String, String, String)>>,
    pub inputs: Mutex<Vec<String>>,
    pub ssh_inspect_calls: Mutex<Vec<String>>,
    pub proxy_starts: Mutex<usize>,
    pub maintenance_calls: Mutex<Vec<String>>,
    pub ios_reason: Mutex<Option<String>>,
    pub android_reason: Mutex<Option<String>>,
    pub hub_installed: Mutex<bool>,
    pub agent_installed: Mutex<bool>,
    pub current: Mutex<Option<HostReady>>,
    pub simctl: Mutex<String>,
    pub avds: Mutex<String>,
    pub android_emulators: Mutex<serde_json::Value>,
    pub boot_refusal: Mutex<Option<String>>,
    pub boot_serial: Mutex<String>,
    pub agent_fail: Mutex<Option<String>>,
    pub png: Mutex<Vec<u8>>,
    pub ssh_simctl: Mutex<String>,
    pub ssh_local_target: Mutex<bool>,
    pub ssh_fail: Mutex<Option<String>>,
    pub shutdown_refuses: Mutex<bool>,
    /// Text on the simulator's pasteboard.
    pub pasteboard: Mutex<String>,
    /// Set by `adb emu kill`: the wipe boot's `emulator` process ends with the emulator.
    pub emulator_killed: Mutex<bool>,
    /// The loopback stand-in for expo-device-hub's stream and input routes.
    pub hub: FakeHub,
    /// The fake `agent-device` entry script written into the profile's tools folder.
    pub agent_entry: Mutex<Option<std::path::PathBuf>>,
    /// The fake `agent-device` call log.
    pub agent_log: Mutex<Option<std::path::PathBuf>>,
    /// The real `node` executable used to run the fake agent script.
    pub node_path: Mutex<Option<String>>,
    /// The foldable emulator's current posture (`closed` or `opened`).
    pub fold_posture: Mutex<String>,
    /// While held, `simctl erase` waits: a real one takes seconds to minutes.
    pub erase_gate: Mutex<()>,
}

/// One HTTP request the fake hub saw, as forwarded through the real loopback proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeHubRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    pub origin: Option<String>,
    pub cookie: Option<String>,
}

/// One masked WebSocket input packet the fake hub decoded.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeHubInput {
    pub connection: usize,
    pub tag: u8,
    pub body: serde_json::Value,
}

#[derive(Debug, Default)]
pub struct FakeHubShared {
    pub requests: Mutex<Vec<FakeHubRequest>>,
    pub input_opens: AtomicUsize,
    pub inputs: Mutex<Vec<FakeHubInput>>,
    pub dropped_first: AtomicBool,
    /// The emulator's fold posture, which picks the display its H.264 stream shows.
    pub folded: AtomicBool,
    /// Streams a plain gray picture of this size in place of the tiny fixture.
    pub jpeg_size: Mutex<Option<(u16, u16)>>,
    /// How many of the next log connections get a 503.
    pub refuse_logs: AtomicUsize,
}

pub struct FakeHub {
    pub port: u16,
    stop: Arc<AtomicBool>,
    pub shared: Arc<FakeHubShared>,
}

impl std::fmt::Debug for FakeHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeHub").field("port", &self.port).finish()
    }
}

impl Default for FakeHub {
    fn default() -> Self {
        Self { port: 0, stop: Arc::new(AtomicBool::new(false)), shared: Arc::new(FakeHubShared::default()) }
    }
}

impl Drop for FakeHub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if self.port != 0 {
            let _ignored = TcpStream::connect(("127.0.0.1", self.port));
        }
    }
}

#[derive(Clone)]
pub struct FakeDeviceBackend {
    pub state: Arc<FakeState>,
}

impl Default for FakeDeviceBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeDeviceBackend {
    pub fn new() -> Self {
        let hub = start_fake_hub();
        let state = Arc::new(FakeState {
            hub,
            fold_posture: Mutex::new("opened".to_string()),
            simctl: Mutex::new(simctl_json(&[(IOS_UDID, IOS_NAME, true)])),
            avds: Mutex::new(String::new()),
            android_emulators: Mutex::new(serde_json::json!([])),
            hub_installed: Mutex::new(true),
            agent_installed: Mutex::new(true),
            boot_serial: Mutex::new("emulator-5556".to_string()),
            png: Mutex::new(fake_png_bytes()),
            ssh_simctl: Mutex::new(simctl_json(&[("SSH-UDID-1", "Mac mini iPhone", true)])),
            ..Default::default()
        });
        Self { state }
    }

    pub fn with_ios_unavailable(self, reason: &str) -> Self {
        *self.state.ios_reason.lock().unwrap() = Some(reason.to_string());
        self
    }
    pub fn with_android_available(self) -> Self {
        *self.state.android_reason.lock().unwrap() = None;
        self
    }
    pub fn with_hub_not_installed(self) -> Self {
        *self.state.hub_installed.lock().unwrap() = false;
        self
    }
    pub fn with_agent_not_installed(self) -> Self {
        *self.state.agent_installed.lock().unwrap() = false;
        self
    }
    pub fn with_simctl(self, json: &str) -> Self {
        *self.state.simctl.lock().unwrap() = json.to_string();
        self
    }
    pub fn with_avd(self, avd: &str) -> Self {
        *self.state.avds.lock().unwrap() = avd.to_string();
        self
    }
    pub fn with_android_device(self, id: &str, name: &str, booted: bool) -> Self {
        let this = self.with_avd(name);
        *this.state.android_emulators.lock().unwrap() = serde_json::json!([
            { "id": id, "name": name, "version": "Android 15.0", "platform": "android", "booted": booted, "physical": false }
        ]);
        this
    }
    pub fn with_boot_refusal(self, error: &str) -> Self {
        *self.state.boot_refusal.lock().unwrap() = Some(error.to_string());
        self
    }
    pub fn with_agent_fail(self, error: &str) -> Self {
        *self.state.agent_fail.lock().unwrap() = Some(error.to_string());
        self
    }
    pub fn with_png(self, png: &[u8]) -> Self {
        *self.state.png.lock().unwrap() = png.to_vec();
        self
    }
    pub fn with_ssh_simctl(self, json: &str) -> Self {
        *self.state.ssh_simctl.lock().unwrap() = json.to_string();
        self
    }
    pub fn with_ssh_local_target(self) -> Self {
        *self.state.ssh_local_target.lock().unwrap() = true;
        self
    }
    pub fn with_ssh_fail(self, error: &str) -> Self {
        *self.state.ssh_fail.lock().unwrap() = Some(error.to_string());
        self
    }
    pub fn with_shutdown_refusal(self) -> Self {
        *self.state.shutdown_refuses.lock().unwrap() = true;
        self
    }

    pub fn calls(&self) -> Vec<String> {
        self.state.calls.lock().unwrap().clone()
    }
    pub fn commands(&self) -> Vec<(String, Vec<String>)> {
        self.state.commands.lock().unwrap().clone()
    }
    pub fn hub_calls(&self) -> Vec<(String, String, String)> {
        self.state.hub_calls.lock().unwrap().clone()
    }
    pub fn inputs(&self) -> Vec<String> {
        self.state.inputs.lock().unwrap().clone()
    }
    pub fn ssh_inspect_calls(&self) -> Vec<String> {
        self.state.ssh_inspect_calls.lock().unwrap().clone()
    }
    pub fn maintenance_calls(&self) -> Vec<String> {
        self.state.maintenance_calls.lock().unwrap().clone()
    }
    pub fn proxy_starts(&self) -> usize {
        *self.state.proxy_starts.lock().unwrap()
    }
    pub fn hub_requests(&self) -> Vec<FakeHubRequest> {
        self.state.hub.shared.requests.lock().unwrap().clone()
    }
    /// Answers the next `count` log connections with a 503, as a hub that is still starting does.
    pub fn refuse_logs(&self, count: usize) {
        self.state.hub.shared.refuse_logs.store(count, Ordering::SeqCst);
    }
    pub fn hub_input_opens(&self) -> usize {
        self.state.hub.shared.input_opens.load(Ordering::SeqCst)
    }
    pub fn hub_inputs(&self) -> Vec<FakeHubInput> {
        self.state.hub.shared.inputs.lock().unwrap().clone()
    }
    pub fn agent_calls(&self) -> Vec<serde_json::Value> {
        let Some(log) = self.state.agent_log.lock().unwrap().clone() else { return Vec::new() };
        let Ok(text) = std::fs::read_to_string(log) else { return Vec::new() };
        text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
    }
    pub fn stop_hub(&self) {
        self.state.hub.stop.store(true, Ordering::SeqCst);
        if self.state.hub.port != 0 {
            drop(TcpStream::connect(("127.0.0.1", self.state.hub.port)));
        }
    }

    pub fn clear_calls(&self) {
        self.state.calls.lock().unwrap().clear();
        self.state.commands.lock().unwrap().clear();
        self.state.hub_calls.lock().unwrap().clear();
    }

    pub fn ports(&self, base_dir: &Path) -> DeviceServicePorts {
        let state = Arc::clone(&self.state);
        let entry_dir = base_dir
            .join("tools")
            .join("agent-device")
            .join("0.21.12")
            .join("node_modules")
            .join("agent-device")
            .join("bin");
        drop(std::fs::create_dir_all(&entry_dir));
        let entry = entry_dir.join("agent-device.mjs");
        let log = entry_dir.join("fake-agent.log");
        let script = r#"import { appendFileSync } from "node:fs";
const args = process.argv.slice(2);
try { appendFileSync(new URL("./fake-agent.log", import.meta.url), JSON.stringify({ args, daemonEnv: Boolean(process.env.AGENT_DEVICE_DAEMON_BASE_URL || process.env.AGENT_DEVICE_CONFIG) }) + "\n"); } catch {}
if (args.length === 1 && args[0] === "--version") console.log("agent-device 0.21.12 (aiden e2e fake)");
else console.log(JSON.stringify({ ok: true, args }));
"#;
        drop(std::fs::write(&entry, script));
        *state.agent_entry.lock().unwrap() = Some(entry);
        *state.agent_log.lock().unwrap() = Some(log);
        if state.node_path.lock().unwrap().is_none() {
            *state.node_path.lock().unwrap() = find_node_path();
        }
        DeviceServicePorts {
            host: Arc::new(FakeHost { state: Arc::clone(&state) }),
            fetch: Arc::new(FakeFetch { state: Arc::clone(&state) }),
            peers: None::<Arc<dyn DevicePeerService>>,
            ssh: Some(Arc::new(FakeSshPort { state: Arc::clone(&state) })),
            start_proxy: Arc::new(FakeProxyFactory { state: Arc::clone(&state) }),
            input: Some(Arc::new(FakeInput { state: Arc::clone(&state) })),
            run_maintenance: Some(Arc::new(FakeMaintenance { state: Arc::clone(&state) })),
            now_ms: Arc::new(|| 1_700_000_000_000),
        }
    }
}

struct FakeHost {
    state: Arc<FakeState>,
}

impl FakeHost {
    fn record(&self, call: &str) {
        self.state.calls.lock().unwrap().push(call.to_string());
    }
    fn run_result(&self, command: &str, args: &[String]) -> DeviceCommandResult {
        self.state.commands.lock().unwrap().push((command.to_string(), args.to_vec()));
        if command == "emulator" && args == ["-list-avds"] {
            return DeviceCommandResult {
                stdout: self.state.avds.lock().unwrap().clone(),
                stderr: String::new(),
                code: 0,
            };
        }
        // `emulator @avd -wipe-data` runs until its emulator is killed.
        if command == "emulator" && args.iter().any(|a| a == "-wipe-data") {
            for _ in 0..2_000 {
                if *self.state.emulator_killed.lock().unwrap() {
                    break;
                }
                std::thread::park_timeout(std::time::Duration::from_millis(5));
            }
            return DeviceCommandResult { stdout: String::new(), stderr: String::new(), code: 0 };
        }
        if command == "adb" && args.iter().any(|a| a == "sys.boot_completed") {
            return DeviceCommandResult { stdout: "1\n".to_string(), stderr: String::new(), code: 0 };
        }
        if command == "adb" {
            // The same answers as the TypeScript spec's adb script.
            let asked = args.join(" ");
            let answer = [
                ("cmd uimode night", "Night mode: no\n"),
                ("settings get system font_scale", "1.0\n"),
                ("settings get global animator_duration_scale", "1.0\n"),
                ("settings get global wifi_on", "1\n"),
                ("dumpsys window", "  mCurrentFocus=Window{1a2b u0 com.example.shop/com.example.shop.MainActivity}\n"),
            ]
            .into_iter()
            .find(|(question, _)| asked.ends_with(question));
            if let Some((_, stdout)) = answer {
                return DeviceCommandResult { stdout: stdout.to_string(), stderr: String::new(), code: 0 };
            }
        }
        if command == "adb" && args.ends_with(&["emu".to_string(), "kill".to_string()]) {
            *self.state.emulator_killed.lock().unwrap() = true;
        }
        if command == "xcrun" && args.first().map(String::as_str) == Some("simctl") {
            if args.get(1).map(String::as_str) == Some("pbpaste") {
                let stdout = self.state.pasteboard.lock().unwrap().clone();
                return DeviceCommandResult { stdout, stderr: String::new(), code: 0 };
            }
            if args.get(1).map(String::as_str) == Some("list") {
                return DeviceCommandResult {
                    stdout: self.state.simctl.lock().unwrap().clone(),
                    stderr: String::new(),
                    code: 0,
                };
            }
            if args.get(1).map(String::as_str) == Some("shutdown") {
                let refuses = *self.state.shutdown_refuses.lock().unwrap();
                return DeviceCommandResult {
                    stdout: String::new(),
                    stderr: if refuses { "device is busy".to_string() } else { String::new() },
                    code: i32::from(refuses),
                };
            }
            if args.get(2).map(String::as_str) == Some("appearance") && args.len() == 3 {
                return DeviceCommandResult { stdout: "dark".to_string(), stderr: String::new(), code: 0 };
            }
            if args.get(2).map(String::as_str) == Some("content_size") && args.len() == 3 {
                return DeviceCommandResult { stdout: "large".to_string(), stderr: String::new(), code: 0 };
            }
            if args.get(2).map(String::as_str) == Some("increase_contrast") && args.len() == 3 {
                return DeviceCommandResult { stdout: "disabled".to_string(), stderr: String::new(), code: 0 };
            }
        }
        DeviceCommandResult { stdout: String::new(), stderr: String::new(), code: 0 }
    }
}

impl LocalDeviceHostPort for FakeHost {
    fn platform_availability(&self, platform: DevicePlatform) -> DevicePlatformAvailability {
        let reason = match platform {
            DevicePlatform::Ios => self.state.ios_reason.lock().unwrap().clone(),
            DevicePlatform::Android => self.state.android_reason.lock().unwrap().clone(),
        };
        match reason {
            Some(reason) => DevicePlatformAvailability { platform, available: false, reason: Some(reason) },
            None => DevicePlatformAvailability { platform, available: true, reason: None },
        }
    }

    fn hub_installed(&self) -> bool {
        *self.state.hub_installed.lock().unwrap()
    }

    fn agent_installed(&self) -> bool {
        *self.state.agent_installed.lock().unwrap()
    }

    fn current(&self) -> Option<HostReady> {
        self.state.current.lock().unwrap().clone()
    }

    fn ensure_ready(
        &self,
        allow_install: bool,
        on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError> {
        self.record(&format!("ensureReady:{allow_install}"));
        let ios = self.state.ios_reason.lock().unwrap().clone();
        let android = self.state.android_reason.lock().unwrap().clone();
        if ios.is_some() && android.is_some() {
            return Err(HostPortError::Unavailable(format!(
                "{} {}",
                ios.unwrap_or_default(),
                android.unwrap_or_default()
            )));
        }
        if !self.hub_installed() {
            if !allow_install {
                return Err(HostPortError::ToolsMissing("expo-device-hub".to_string()));
            }
            on_phase(DeviceHostStatus::Installing, Some("expo-device-hub@0.12.0"));
            *self.state.hub_installed.lock().unwrap() = true;
        }
        on_phase(DeviceHostStatus::Starting, None);
        let node_path = self.state.node_path.lock().unwrap().clone().unwrap_or_else(|| "node".to_string());
        let ready = HostReady {
            node_path,
            hub_origin: format!("http://127.0.0.1:{}", self.state.hub.port),
            helpers: aiden_devices::device_actions::DeviceHostHelpers {
                ax_settings: Some("/fake/ax-settings".to_string()),
                serve_sim_cli: Some("/fake/serve-sim.js".to_string()),
            },
        };
        *self.state.current.lock().unwrap() = Some(ready.clone());
        Ok(ready)
    }

    fn ensure_agent_ready(&self, allow_install: bool) -> Result<AgentDeviceReady, HostPortError> {
        self.record(&format!("ensureAgentReady:{allow_install}"));
        if let Some(error) = self.state.agent_fail.lock().unwrap().clone() {
            return Err(HostPortError::Failed(error));
        }
        if !self.agent_installed() {
            if !allow_install {
                return Err(HostPortError::ToolsMissing("agent-device".to_string()));
            }
            *self.state.agent_installed.lock().unwrap() = true;
        }
        let entry_path = self
            .state
            .agent_entry
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| Path::new("/pinned/agent-device/bin.js").to_path_buf())
            .to_string_lossy()
            .to_string();
        Ok(AgentDeviceReady {
            base_url: "http://127.0.0.1:54000".to_string(),
            token: "daemon-token".to_string(),
            entry_path,
        })
    }

    fn run(&self, command: &str, args: &[String], _timeout_ms: Option<u64>) -> Result<DeviceCommandResult, String> {
        Ok(self.run_result(command, args))
    }

    fn run_with(
        &self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        if args.iter().any(|a| a == "pbcopy") {
            *self.state.pasteboard.lock().unwrap() = options.stdin.clone().unwrap_or_default();
        }
        if args.iter().any(|a| a == "erase") {
            drop(self.state.erase_gate.lock().unwrap());
        }
        self.run(command, args, options.timeout_ms)
    }

    fn stop_agent(&self) {
        self.record("stopAgent");
    }

    fn stop(&self) {
        self.record("stop");
        *self.state.current.lock().unwrap() = None;
    }
}

struct FakeFetch {
    state: Arc<FakeState>,
}

impl FakeFetch {
    fn json(&self, status: u16, value: serde_json::Value) -> FetchResponse {
        FetchResponse {
            ok: (200..300).contains(&status),
            status,
            content_type: Some("application/json".to_string()),
            body: serde_json::to_vec(&value).unwrap_or_default(),
        }
    }
}

impl FakeFetch {
    /// One server-sent event, as both hubs' log feeds send them.
    fn events(&self, data: &str) -> FetchResponse {
        FetchResponse {
            ok: true,
            status: 200,
            content_type: Some("text/event-stream".to_string()),
            body: format!("data: {data}\n\n").into_bytes(),
        }
    }
}

impl DeviceFetchPort for FakeFetch {
    fn fetch(&self, method: &str, url: &str, body: Option<&[u8]>, _timeout_ms: u64) -> Result<FetchResponse, String> {
        let body_text = body.map(|b| String::from_utf8_lossy(b).to_string()).unwrap_or_default();
        self.state.hub_calls.lock().unwrap().push((method.to_string(), url.to_string(), body_text.clone()));
        if url.ends_with("/api/devices") && method == "GET" {
            return Ok(self.json(
                200,
                serde_json::json!({ "emulators": self.state.android_emulators.lock().unwrap().clone(), "errors": [] }),
            ));
        }
        if url.ends_with("/api/devices/boot") && method == "POST" {
            if let Some(error) = self.state.boot_refusal.lock().unwrap().clone() {
                return Ok(self.json(200, serde_json::json!({ "ok": false, "error": error })));
            }
            return Ok(self.json(
                200,
                serde_json::json!({ "ok": true, "serial": self.state.boot_serial.lock().unwrap().clone() }),
            ));
        }
        if url.ends_with("/api/devices/shutdown") {
            return Ok(self.json(200, serde_json::json!({ "ok": true })));
        }
        if url.ends_with("/readyz") {
            return Ok(FetchResponse {
                ok: true,
                status: 200,
                content_type: Some("text/plain".to_string()),
                body: b"ok".to_vec(),
            });
        }
        if url.contains("/api/screenshot") {
            return Ok(FetchResponse {
                ok: true,
                status: 200,
                content_type: Some("image/png".to_string()),
                body: self.state.png.lock().unwrap().clone(),
            });
        }
        if url.contains("/helper/") && url.ends_with("/ax") {
            return Ok(self.json(
                200,
                serde_json::json!([
                    {
                        "type": "Application",
                        "AXLabel": "Settings",
                        "frame": { "x": 0, "y": 0, "width": 400, "height": 800 },
                        "children": [
                            { "type": "Button", "AXLabel": "General", "AXUniqueId": "general", "frame": { "x": 40, "y": 200, "width": 320, "height": 40 } },
                            { "type": "StaticText", "AXLabel": "Wi-Fi", "AXUniqueId": "wifi", "frame": { "x": 40, "y": 320, "width": 120, "height": 30 } }
                        ]
                    }
                ]),
            ));
        }
        if url.contains("/event-log/events") {
            return Ok(self.events(
                r#"{"events":[{"id":1,"kind":"button","summary":"Button home"},{"id":2,"kind":"touch","summary":"Touch begin 0.50,0.50"}]}"#,
            ));
        }
        if url.contains("/api/accessibility") {
            return Ok(self.json(
                200,
                serde_json::json!({
                    "ok": true,
                    "screen": { "width": 1080, "height": 2160 },
                    "nodes": [
                        {
                            "id": "0", "text": "", "contentDescription": "", "resourceId": "",
                            "className": "android.widget.FrameLayout",
                            "bounds": { "left": 0, "top": 0, "right": 1080, "bottom": 2160 }
                        },
                        {
                            "id": "1", "text": "Add to cart", "contentDescription": "",
                            "resourceId": "com.example.shop:id/add",
                            "className": "android.widget.Button",
                            "bounds": { "left": 90, "top": 1500, "right": 990, "bottom": 1650 }
                        },
                        {
                            "id": "2", "text": "", "contentDescription": "Cart", "resourceId": "",
                            "className": "android.widget.ImageButton",
                            "bounds": { "left": 900, "top": 100, "right": 1020, "bottom": 220 }
                        }
                    ]
                }),
            ));
        }
        if url.contains("/api/fold") {
            if method == "POST"
                && let Some(posture) = serde_json::from_str::<serde_json::Value>(&body_text)
                    .ok()
                    .and_then(|v| v.get("posture").and_then(serde_json::Value::as_str).map(str::to_owned))
            {
                self.state.hub.shared.folded.store(posture == "closed", Ordering::SeqCst);
                *self.state.fold_posture.lock().unwrap() = posture;
            }
            let posture = self.state.fold_posture.lock().unwrap().clone();
            let angle = if posture == "closed" { 0 } else { 180 };
            return Ok(self.json(
                200,
                serde_json::json!({
                    "ok": true,
                    "fold": { "supported": true, "posture": posture, "hingeAngle": angle }
                }),
            ));
        }
        if url.contains("/api/logcat") {
            return Ok(
                self.events(r#"{"lines":[{"id":1,"line":"I/ActivityManager: Displayed com.example/.MainActivity"}]}"#)
            );
        }
        Ok(self.json(200, serde_json::json!({ "ok": true })))
    }
}

struct FakeInput {
    state: Arc<FakeState>,
}

impl DeviceInputPort for FakeInput {
    fn send(&self, _host_id: &str, _device_id: &str, event: &str) -> Result<(), String> {
        self.state.inputs.lock().unwrap().push(event.to_string());
        Ok(())
    }
}

struct FakeProxyFactory {
    state: Arc<FakeState>,
}

impl DeviceProxyFactory for FakeProxyFactory {
    fn start(
        &self,
        resolve_hub: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    ) -> Result<Box<dyn DeviceProxyHandle>, String> {
        *self.state.proxy_starts.lock().unwrap() += 1;
        let resolver = Arc::new(move |host_id: &str| resolve_hub(host_id).map(ProxyHubTarget::from_origin));
        let now_ms = Arc::new(|| 1_700_000_000_000i64);
        let server = DeviceHubProxyServer::start(resolver, Vec::new(), BTreeMap::new(), now_ms)?;
        Ok(Box::new(FakeProxy { server }))
    }
}

struct FakeProxy {
    server: DeviceHubProxyServer,
}

impl DeviceProxyHandle for FakeProxy {
    fn mint_grant(&mut self, now_ms: i64) -> DeviceStreamGrant {
        self.server.mint_grant(now_ms)
    }
    fn close_host(&mut self, host_id: &str) {
        self.server.close_host(host_id);
    }
    fn close(&mut self) {
        self.server.close();
    }
}

impl Drop for FakeProxy {
    fn drop(&mut self) {
        self.server.close();
    }
}

struct FakeMaintenance {
    state: Arc<FakeState>,
}

impl DeviceMaintenancePort for FakeMaintenance {
    fn run(
        &self,
        _node_path: &str,
        _tools_root: &Path,
        _specs: &[ToolMaintenanceSpec],
        policy: ToolMaintenancePolicy,
    ) -> Result<Vec<String>, DeviceToolMaintenanceError> {
        let label = match policy {
            ToolMaintenancePolicy::Prune => "prune",
            ToolMaintenancePolicy::Reclaim => "reclaim",
        };
        self.state.maintenance_calls.lock().unwrap().push(label.to_string());
        Ok(vec![])
    }
}

struct FakeSshPort {
    state: Arc<FakeState>,
}

impl DeviceSshPort for FakeSshPort {
    fn create(&self, config: &SshDeviceHostConfig) -> Arc<dyn SshHostPort> {
        Arc::new(FakeSshHost {
            config: config.clone(),
            state: Arc::clone(&self.state),
            current: Mutex::new(None),
            tasks: Mutex::new(()),
        })
    }

    fn is_local_target(&self, _config: &SshDeviceHostConfig) -> bool {
        *self.state.ssh_local_target.lock().unwrap()
    }
}

struct FakeSshHost {
    config: SshDeviceHostConfig,
    state: Arc<FakeState>,
    current: Mutex<Option<HostReady>>,
    tasks: Mutex<()>,
}

impl SshHostPort for FakeSshHost {
    fn ensure_ready(
        &self,
        allow_install: bool,
        on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError> {
        self.state.calls.lock().unwrap().push(format!("ssh:{}:ensureReady:{allow_install}", self.config.id));
        if let Some(error) = self.state.ssh_fail.lock().unwrap().clone() {
            return Err(HostPortError::Failed(error));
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
        _allow_install: bool,
        _on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<AgentDeviceReady, HostPortError> {
        Ok(AgentDeviceReady {
            base_url: "http://127.0.0.1:54001".to_string(),
            token: "ssh-daemon-token".to_string(),
            entry_path: "/ssh/agent-device.js".to_string(),
        })
    }

    fn inspect(&self) -> Result<DeviceHostCheck, String> {
        self.state.ssh_inspect_calls.lock().unwrap().push(self.config.id.clone());
        if let Some(error) = self.state.ssh_fail.lock().unwrap().clone() {
            return Err(error);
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
        self.state.commands.lock().unwrap().push((format!("ssh:{}:{command}", self.config.id), args.to_vec()));
        if command == "xcrun" && args.get(1).map(String::as_str) == Some("list") {
            return Ok(DeviceCommandResult {
                stdout: self.state.ssh_simctl.lock().unwrap().clone(),
                stderr: String::new(),
                code: 0,
            });
        }
        Ok(DeviceCommandResult { stdout: String::new(), stderr: String::new(), code: 0 })
    }

    fn tools(&self) -> Option<aiden_devices::shared::device_ssh_hosts::DeviceToolVersions> {
        None
    }

    fn stop_agent(&self) {
        self.state.calls.lock().unwrap().push(format!("ssh:{}:stopAgent", self.config.id));
    }

    fn stop(&self) {
        self.state.calls.lock().unwrap().push(format!("ssh:{}:stop", self.config.id));
        *self.current.lock().unwrap() = None;
    }
}

pub struct TestPortsGuard;

impl TestPortsGuard {
    pub fn install(backend: FakeDeviceBackend) -> Self {
        let shared = backend.clone();
        aiden_desktop::devices::set_test_ports_factory(move |base_dir, _env| shared.ports(base_dir));
        Self
    }
}

impl Drop for TestPortsGuard {
    fn drop(&mut self) {
        aiden_desktop::devices::clear_test_ports_factory();
    }
}

/// `toHaveAttribute("aria-pressed", "true")` on the button `name`.
pub fn is_pressed(app: &aiden_e2e::AppHarness, name: &str) -> bool {
    app.has_state("button", name, "checked")
}

/// `toHaveAccessibleDescription`: what the button `name` is described by.
pub fn button_description(app: &aiden_e2e::AppHarness, name: &str) -> Option<String> {
    fn find(node: &serde_json::Value, name: &str) -> Option<String> {
        if node["role"] == "button" && node["name"] == name {
            return node["description"].as_str().map(str::to_owned);
        }
        node["children"].as_array()?.iter().find_map(|child| find(child, name))
    }
    find(&app.h.a11y(), name)
}

/// Clicks the element keyed `key`, scrolling it into view first as Playwright's click does.
#[track_caller]
pub fn click_in_view(app: &mut aiden_e2e::AppHarness, key: &str) {
    app.wait_until(&format!("element {key}"), |a| a.h.by_key(key).is_some());
    if app.h.by_key(key).is_some_and(|node| !app.hittable(&node)) {
        let target = key.to_string();
        app.h.update(move |_, tx| tx.scroll_into_view(target));
        app.pump();
    }
    if app.h.by_key(key).is_some_and(|node| !app.hittable(&node)) && key != "device-tools-drawer" {
        let target = key.to_string();
        app.h.update(move |_, tx| tx.scroll_into_view_in("device-tools-drawer", target));
        app.pump();
    }
    app.click_key(key);
}

/// [`click_in_view`] for a field, then replaces its text.
#[track_caller]
pub fn fill_in_view(app: &mut aiden_e2e::AppHarness, key: &str, text: &str) {
    click_in_view(app, key);
    app.fill(key, text);
}

/// One small portrait JPEG served by the fake hub's MJPEG compatibility stream (the same
/// fixture bytes as `tests/e2e/device-hub-fake.mjs`).
const FAKE_JPEG_BASE64: &str = "/9j/4AAQSkZJRgABAQAASABIAAD/4QBMRXhpZgAATU0AKgAAAAgAAYdpAAQAAAABAAAAGgAAAAAAA6ABAAMAAAABAAEAAKACAAQAAAABAAAALqADAAQAAAABAAAAZAAAAAD/7QA4UGhvdG9zaG9wIDMuMAA4QklNBAQAAAAAAAA4QklNBCUAAAAAABDUHYzZjwCyBOmACZjs+EJ+/8AAEQgAZAAuAwEiAAIRAQMRAf/EAB8AAAEFAQEBAQEBAAAAAAAAAAABAgMEBQYHCAkKC//EALUQAAIBAwMCBAMFBQQEAAABfQECAwAEEQUSITFBBhNRYQcicRQygZGhCCNCscEVUtHwJDNicoIJChYXGBkaJSYnKCkqNDU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6g4SFhoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4ubrCw8TFxsfIycrS09TV1tfY2drh4uPk5ebn6Onq8fLz9PX29/j5+v/EAB8BAAMBAQEBAQEBAQEAAAAAAAABAgMEBQYHCAkKC//EALURAAIBAgQEAwQHBQQEAAECdwABAgMRBAUhMQYSQVEHYXETIjKBCBRCkaGxwQkjM1LwFWJy0QoWJDThJfEXGBkaJicoKSo1Njc4OTpDREVGR0hJSlNUVVZXWFlaY2RlZmdoaWpzdHV2d3h5eoKDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uLj5OXm5+jp6vLz9PX29/j5+v/bAEMACQkJCQkJEAkJEBYQEBAWHhYWFhYeJh4eHh4eJi4mJiYmJiYuLi4uLi4uLjc3Nzc3N0BAQEBASEhISEhISEhISP/bAEMBCwwMEhESHxERH0szKjNLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS0tLS//dAAQAA//aAAwDAQACEQMRAD8Ay6KKK+nPngooooAKKKKAP//Qy6KKK+nPngooooAKKKKAP//Ry6KKK+nPngooooAKKKKAP//Sy6KKK+nPngooooAKKKKAP//Ty6KKK+nPngooooAKKKKAP//Uy6KKK+nPngooooAKKKKAP//Vy6KKK+nPngooooAKKKKAP//Z";

fn start_fake_hub() -> FakeHub {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake hub");
    let port = listener.local_addr().expect("fake hub addr").port();
    listener.set_nonblocking(true).expect("nonblocking listener");
    let stop = Arc::new(AtomicBool::new(false));
    let shared = Arc::new(FakeHubShared::default());
    let stop_thread = Arc::clone(&stop);
    let shared_thread = Arc::clone(&shared);
    std::thread::Builder::new()
        .name("fake-device-hub".to_string())
        .spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let shared = Arc::clone(&shared_thread);
                        let stop = Arc::clone(&stop_thread);
                        std::thread::spawn(move || handle_fake_hub_connection(stream, &shared, &stop));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::park_timeout(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        })
        .expect("spawn fake hub");
    FakeHub { port, stop, shared }
}

fn fake_jpeg() -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(FAKE_JPEG_BASE64).unwrap_or_default()
}

/// A flat gray baseline JPEG: both Huffman tables hold one single-bit code ("no difference", "end
/// of block"), so every 8×8 block is two zero bits.
fn gray_jpeg(width: u16, height: u16) -> Vec<u8> {
    let mut jpeg = vec![0xff, 0xd8, 0xff, 0xdb, 0, 67, 0];
    jpeg.extend([1u8; 64]);
    jpeg.extend([0xff, 0xc0, 0, 11, 8]);
    jpeg.extend(height.to_be_bytes());
    jpeg.extend(width.to_be_bytes());
    jpeg.extend([1, 1, 0x11, 0]);
    for class in [0x00, 0x10] {
        jpeg.extend([0xff, 0xc4, 0, 20, class, 1]);
        jpeg.extend([0u8; 16]);
    }
    jpeg.extend([0xff, 0xda, 0, 8, 1, 1, 0, 0, 63, 0]);
    let blocks = usize::from(width.div_ceil(8)) * usize::from(height.div_ceil(8));
    jpeg.resize(jpeg.len() + (blocks * 2).div_ceil(8), 0);
    jpeg.extend([0xff, 0xd9]);
    jpeg
}

fn fake_png_bytes() -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAC4AAABkCAIAAAB2GJVqAAAAV0lEQVR4nO3OQREAAAQAMHFEFFEsKRyP3S3AIqufiPOBioqKiorKORUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFZUdA6N/RjiLn5tkAAAAAElFTkSuQmCC")
        .unwrap_or_default()
}

/// The open foldable's 128×256 keyframe and the folded one's 256×128, the same real H.264 access
/// units `tests/e2e/device-hub-fake.mjs` streams.
const UNFOLDED_FRAME_BASE64: &str = "AAAAAWdCwB7cICGwEQAAAwABAAADADIPFi+AAAAAAWjODyyAAAABZYiEBLxGKAAItscAATVo4AAkrycnJycnJyddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddeA";
const FOLDED_FRAME_BASE64: &str = "AAAAAWdCwB7cEBGwEQAAAwABAAADADIPFi+AAAAAAWjODyyAAAABZYiEBLxGKAAI08cAAQRI4AAorScnJycnJycnJycnJycnJ11111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111114A=";

fn fake_semu_frame(folded: bool, pts: u64) -> Vec<u8> {
    use base64::Engine as _;
    let encoded = if folded { FOLDED_FRAME_BASE64 } else { UNFOLDED_FRAME_BASE64 };
    let mut semu = b"SEMU\x01\x01\0\0".to_vec();
    semu.extend_from_slice(&pts.to_be_bytes());
    semu.extend(base64::engine::general_purpose::STANDARD.decode(encoded).expect("the fixture frame is base64"));
    semu
}

fn ws_server_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 10);
    out.push(0x80 | opcode);
    if payload.len() < 126 {
        out.push(payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        out.push(126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

fn read_head(stream: &mut TcpStream, leftover: &mut Vec<u8>) -> Option<String> {
    drop(stream.set_read_timeout(Some(Duration::from_secs(2))));
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            leftover.extend_from_slice(&raw[pos + 4..]);
            return Some(String::from_utf8_lossy(&raw[..pos]).to_string());
        }
        if raw.len() > 32 * 1024 {
            return None;
        }
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&buf[..n]);
    }
}

fn fake_hub_query_params(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            (k.replace('+', " "), v.replace('+', " "))
        })
        .collect()
}

fn handle_fake_hub_connection(mut stream: TcpStream, shared: &Arc<FakeHubShared>, stop: &Arc<AtomicBool>) {
    let mut leftover = Vec::new();
    let Some(head) = read_head(&mut stream, &mut leftover) else { return };
    let mut lines = head.split("\r\n");
    let Some(request_line) = lines.next() else { return };
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else { return };
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let (raw_path, query) = target.split_once('?').unwrap_or((target, ""));
    let params = fake_hub_query_params(query);
    shared.requests.lock().unwrap().push(FakeHubRequest {
        method: method.to_string(),
        path: raw_path.to_string(),
        query: query.to_string(),
        origin: headers.get("origin").cloned(),
        cookie: headers.get("cookie").cloned(),
    });
    let is_upgrade = headers.get("upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    if is_upgrade && raw_path == "/vendor/serve-emu/ws" {
        let device = params.iter().find(|(k, _)| k == "device").map(|(_, v)| v.as_str()).unwrap_or("");
        let key = headers.get("sec-websocket-key").cloned().unwrap_or_default();
        if device.is_empty() || key.is_empty() {
            return;
        }
        let connection = shared.input_opens.fetch_add(1, Ordering::SeqCst) + 1;
        let response = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: aiden-e2e-fake\r\n\r\n";
        if stream.write_all(response.as_bytes()).is_err() || stream.flush().is_err() {
            return;
        }
        // Like the TypeScript fake: a keyframe now and every 200 ms, at the open or folded size,
        // and a `video-session` restart whenever the fold changes it.
        // An accepted socket inherits the listener's non-blocking mode on macOS.
        drop(stream.set_nonblocking(false));
        drop(stream.set_read_timeout(Some(Duration::from_millis(50))));
        let mut pts = 0u64;
        let mut folded = shared.folded.load(Ordering::SeqCst);
        // Read timeouts (50 ms each) left until the next keyframe.
        let mut waits = 0u8;
        loop {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            if folded != shared.folded.load(Ordering::SeqCst) {
                folded = !folded;
                drop(stream.write_all(&ws_server_frame(0x1, br#"{"type":"video-session"}"#)));
            }
            if waits == 0 {
                pts += 33_333;
                waits = 4;
                if stream.write_all(&ws_server_frame(0x2, &fake_semu_frame(folded, pts))).is_err() {
                    return;
                }
                drop(stream.flush());
            }
            let mut buf = [0u8; 4096];
            match stream.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => leftover.extend_from_slice(&buf[..n]),
                Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    waits -= 1;
                }
                Err(_) => return,
            }
            loop {
                if leftover.len() < 2 {
                    break;
                }
                let first = leftover[0];
                let second = leftover[1];
                let opcode = first & 0x0f;
                let masked = second & 0x80 != 0;
                let mut length = (second & 0x7f) as usize;
                let mut offset = 2usize;
                if length == 126 {
                    if leftover.len() < 4 {
                        break;
                    }
                    length = u16::from_be_bytes([leftover[2], leftover[3]]) as usize;
                    offset = 4;
                } else if length == 127 {
                    if leftover.len() < 10 {
                        break;
                    }
                    let mut bytes = [0u8; 8];
                    bytes.copy_from_slice(&leftover[2..10]);
                    length = u64::from_be_bytes(bytes) as usize;
                    offset = 10;
                }
                let mask_offset = offset;
                if masked {
                    offset += 4;
                }
                if leftover.len() < offset + length {
                    break;
                }
                let mut payload = leftover[offset..offset + length].to_vec();
                if masked {
                    let mask = [
                        leftover[mask_offset],
                        leftover[mask_offset + 1],
                        leftover[mask_offset + 2],
                        leftover[mask_offset + 3],
                    ];
                    for (index, byte) in payload.iter_mut().enumerate() {
                        *byte ^= mask[index % 4];
                    }
                }
                leftover.drain(..offset + length);
                if opcode == 0x8 {
                    drop(stream.write_all(&ws_server_frame(0x8, &[])));
                    return;
                }
                if opcode == 0x1 {
                    let body: serde_json::Value = serde_json::from_slice(&payload).unwrap_or(serde_json::Value::Null);
                    if body["type"] == "reset-video" {
                        waits = 0;
                    }
                    shared.inputs.lock().unwrap().push(FakeHubInput { connection, tag: 0x01, body });
                }
            }
        }
    }
    if is_upgrade && raw_path == "/vendor/serve-sim/helper/ws" {
        let device = params.iter().find(|(k, _)| k == "device").map(|(_, v)| v.as_str()).unwrap_or("");
        let key = headers.get("sec-websocket-key").cloned().unwrap_or_default();
        if device.is_empty() || key.is_empty() {
            return;
        }
        let connection = shared.input_opens.fetch_add(1, Ordering::SeqCst) + 1;
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
            "aiden-e2e-fake"
        );
        if stream.write_all(response.as_bytes()).is_err() || stream.flush().is_err() {
            return;
        }
        let mut config = vec![0x82u8];
        config.extend_from_slice(br#"{"width":460,"height":1000,"orientation":"portrait"}"#);
        drop(stream.write_all(&ws_server_frame(0x2, &config)));
        drop(stream.flush());
        drop(stream.set_read_timeout(Some(Duration::from_millis(200))));
        loop {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let mut buf = [0u8; 4096];
            match stream.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => leftover.extend_from_slice(&buf[..n]),
                Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                }
                Err(_) => return,
            }
            loop {
                if leftover.len() < 2 {
                    break;
                }
                let first = leftover[0];
                let second = leftover[1];
                let opcode = first & 0x0f;
                let masked = second & 0x80 != 0;
                let mut length = (second & 0x7f) as usize;
                let mut offset = 2usize;
                if length == 126 {
                    if leftover.len() < 4 {
                        break;
                    }
                    length = u16::from_be_bytes([leftover[2], leftover[3]]) as usize;
                    offset = 4;
                } else if length == 127 {
                    if leftover.len() < 10 {
                        break;
                    }
                    let mut bytes = [0u8; 8];
                    bytes.copy_from_slice(&leftover[2..10]);
                    length = u64::from_be_bytes(bytes) as usize;
                    offset = 10;
                }
                let mask_offset = offset;
                if masked {
                    offset += 4;
                }
                if leftover.len() < offset + length {
                    break;
                }
                let mut payload = leftover[offset..offset + length].to_vec();
                if masked {
                    let mask = [
                        leftover[mask_offset],
                        leftover[mask_offset + 1],
                        leftover[mask_offset + 2],
                        leftover[mask_offset + 3],
                    ];
                    for (index, byte) in payload.iter_mut().enumerate() {
                        *byte ^= mask[index % 4];
                    }
                }
                leftover.drain(..offset + length);
                if opcode == 0x8 {
                    drop(stream.write_all(&ws_server_frame(0x8, &[])));
                    return;
                }
                if opcode != 0x2 || payload.is_empty() {
                    continue;
                }
                let tag = payload[0];
                let body: serde_json::Value = serde_json::from_slice(&payload[1..]).unwrap_or(serde_json::Value::Null);
                shared.inputs.lock().unwrap().push(FakeHubInput { connection, tag, body: body.clone() });
                if connection == 1
                    && tag == 0x03
                    && body.get("type").and_then(serde_json::Value::as_str) == Some("end")
                    && !shared.dropped_first.swap(true, Ordering::SeqCst)
                {
                    let mut close_payload = vec![0x03, 0xf3];
                    close_payload.extend_from_slice(b"e2e drop");
                    drop(stream.write_all(&ws_server_frame(0x8, &close_payload)));
                    drop(stream.flush());
                    return;
                }
            }
        }
    }
    if method == "GET" && raw_path.starts_with("/vendor/serve-sim/helper/") && raw_path.ends_with("/stream.mjpeg") {
        let head = "HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=frame\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
        if stream.write_all(head.as_bytes()).is_err() {
            return;
        }
        let size = *shared.jpeg_size.lock().unwrap();
        let jpeg = size.map_or_else(fake_jpeg, |(width, height)| gray_jpeg(width, height));
        let mut part = Vec::new();
        part.extend_from_slice(
            format!("--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", jpeg.len()).as_bytes(),
        );
        part.extend_from_slice(&jpeg);
        part.extend_from_slice(b"\r\n");
        loop {
            if stop.load(Ordering::SeqCst) || stream.write_all(&part).is_err() || stream.flush().is_err() {
                return;
            }
            std::thread::park_timeout(Duration::from_millis(100));
        }
    }
    if method == "GET" && raw_path.ends_with("/stream.avcc") {
        let head = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n";
        drop(stream.write_all(head.as_bytes()));
        drop(stream.write_all(&[0, 0, 0, 5, 1, 1, 0xff, 0xff, 0xff]));
        drop(stream.flush());
        return;
    }
    if method == "GET"
        && (raw_path == "/vendor/serve-sim/api/event-log/events"
            || raw_path == "/vendor/serve-sim/appstate"
            || raw_path == "/vendor/serve-emu/api/logcat")
    {
        let refuse = &shared.refuse_logs;
        if refuse.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1)).is_ok() {
            drop(
                stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            );
            return;
        }
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
        if stream.write_all(head.as_bytes()).is_err() {
            return;
        }
        let seed = match raw_path {
            "/vendor/serve-sim/api/event-log/events" => concat!(
                ": connected\n\n",
                "data: {\"events\":[",
                "{\"id\":1,\"timestamp\":\"2026-10-08T09:41:00.000Z\",\"kind\":\"button\",\"summary\":\"Button home\"},",
                "{\"id\":2,\"timestamp\":\"2026-10-08T09:41:02.000Z\",\"kind\":\"touch\",\"summary\":\"Touch begin 0.50,0.50\"}",
                "]}\n\n"
            ),
            "/vendor/serve-sim/appstate" => "data: {\"bundleId\":\"com.example.shop\",\"pid\":4321}\n\n",
            _ => concat!(
                "event: ready\ndata: {\"serial\":\"emulator-5554\"}\n\n",
                "event: logs\ndata: {\"lines\":[",
                "{\"line\":\"10-08 09:41:02.100   612   640 I ActivityTaskManager: START u0 {cmp=com.example.shop/.MainActivity}\",",
                "\"at\":\"2026-10-08T09:41:02.100Z\"},",
                "{\"line\":\"10-08 09:41:02.300  4321  4321 E Shop    : Cart failed to load\",",
                "\"at\":\"2026-10-08T09:41:02.300Z\"}",
                "],\"dropped\":0,\"totalDropped\":0,\"sourceDropped\":0}\n\n"
            ),
        };
        if stream.write_all(seed.as_bytes()).is_err() || stream.flush().is_err() {
            return;
        }
        loop {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            if stream.write_all(b": keep-alive\n\n").is_err() || stream.flush().is_err() {
                return;
            }
            std::thread::park_timeout(Duration::from_millis(500));
        }
    }
    drop(stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"));
}

/// Clicks the element keyed `key` at its centre through the Rune pointer pipeline, so drag and
/// press handlers (the live screen's touch forwarding) see a real press and release.
#[track_caller]
pub fn pointer_click(app: &mut aiden_e2e::AppHarness, key: &str) -> (f32, f32) {
    app.wait_until(&format!("element {key}"), |a| a.h.by_key(key).is_some());
    let node = app.h.by_key(key).expect("element is mounted");
    let (x, y) = node.center();
    app.h.rt.pointer_move(x, y);
    app.h.rt.pointer_down(x, y);
    app.pump();
    app.h.rt.pointer_up(x, y);
    app.pump();
    (x, y)
}

/// Drags from `(x1, y1)` to `(x2, y2)` in steps through the Rune pointer pipeline.
#[track_caller]
pub fn pointer_drag(app: &mut aiden_e2e::AppHarness, from: (f32, f32), to: (f32, f32), steps: u32) {
    app.h.rt.pointer_move(from.0, from.1);
    app.h.rt.pointer_down(from.0, from.1);
    app.pump();
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        app.h.rt.pointer_move(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        app.pump();
    }
    app.h.rt.pointer_up(to.0, to.1);
    app.pump();
}

/// The installed Node executable, for running the fake `agent-device` entry script.
fn find_node_path() -> Option<String> {
    if let Some(path) = crate::snap_env("PATH") {
        for dir in path.split(':') {
            let candidate = Path::new(dir).join("node");
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    None
}
