//! port-of: main/services/devices/device-tools.test.ts

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use aiden_devices::device_runtime::{
    agent_device_config_path, agent_device_session, ensure_agent_device_shim, write_agent_device_config,
};
use aiden_devices::device_save_path::DeviceSaveRoots;
use aiden_devices::device_tools::{
    DEVICE_AGENT_GUIDANCE, DEVICE_TOOL_CANCELLED, DEVICE_TOOL_NAMES, DeviceToolOutput, DeviceToolPort,
    agent_device_quick_start, agent_device_target_args, can_use_device_tools, device_tool_approval_summary,
    device_tool_requires_approval, execute_device_tool, is_device_tool_name, pick_device, png_dimensions, shell_quote,
};
use aiden_devices::shared::{
    DeviceConsent, DeviceHostInfo, DeviceHostKind, DeviceHostState, DeviceHostStatus, DeviceKind, DevicePlatform,
    DevicePlatformAvailability, DeviceServiceState, DeviceSession, DeviceSessionOpenedBy, DeviceSummary,
    LocalTimestamp, ToolVersionSummary,
};
use base64::Engine as _;
use serde_json::{Value, json};
use tempfile::tempdir;

const NOW: LocalTimestamp = LocalTimestamp { year: 2026, month: 10, day: 8, hour: 12, minute: 0, second: 0 };

/// A 2×3 PNG header: signature plus IHDR.
const PNG: [u8; 24] =
    [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 2, 0, 0, 0, 3];

fn iphone() -> DeviceSummary {
    DeviceSummary {
        host_id: "local".to_string(),
        id: "UDID-1".to_string(),
        name: "iPhone 17 Pro".to_string(),
        platform: DevicePlatform::Ios,
        version: "iOS 27.0".to_string(),
        booted: false,
        kind: DeviceKind::Iphone,
    }
}

fn booted() -> DeviceSummary {
    DeviceSummary { id: "UDID-2".to_string(), name: "iPhone Air".to_string(), booted: true, ..iphone() }
}

fn emulator() -> DeviceSummary {
    DeviceSummary {
        host_id: "local".to_string(),
        id: "emulator-5554".to_string(),
        name: "Pixel_9_API_35".to_string(),
        platform: DevicePlatform::Android,
        version: "Android 15.0".to_string(),
        booted: true,
        kind: DeviceKind::Other,
    }
}

fn avd() -> DeviceSummary {
    DeviceSummary {
        id: "Pixel_Fold_API_35".to_string(),
        name: "Pixel_Fold_API_35".to_string(),
        booted: false,
        ..emulator()
    }
}

fn host(id: &str, kind: DeviceHostKind, name: &str, status: DeviceHostStatus) -> DeviceHostInfo {
    DeviceHostInfo {
        id: id.to_string(),
        kind,
        name: name.to_string(),
        status,
        detail: None,
        tools: None,
        tool_inspection_error: None,
        platforms: None,
    }
}

fn session(chat_id: &str, device_id: &str, opened_by: DeviceSessionOpenedBy) -> DeviceSession {
    DeviceSession {
        chat_id: chat_id.to_string(),
        host_id: "local".to_string(),
        device_id: device_id.to_string(),
        opened_by,
    }
}

struct FakePort {
    state: DeviceServiceState,
    calls: Vec<String>,
    /// The serial an AVD reports once it boots.
    booted_serial: Option<&'static str>,
    cancelled: bool,
    /// The generation is stopped while `open` boots the device.
    stop_while_booting: bool,
}

impl FakePort {
    fn new() -> Self {
        Self::with_devices(vec![iphone(), booted()])
    }

    fn with_devices(devices: Vec<DeviceSummary>) -> Self {
        Self {
            state: DeviceServiceState {
                host_status: DeviceHostStatus::Ready,
                host_statuses: BTreeMap::from([(
                    "local".to_string(),
                    DeviceHostState { status: DeviceHostStatus::Ready, detail: None },
                )]),
                hosts: vec![host("local", DeviceHostKind::Local, "This Mac", DeviceHostStatus::Ready)],
                consent: DeviceConsent {
                    streaming: true,
                    agent_access: true,
                    peer_sharing: false,
                    mobile_sharing: false,
                },
                devices,
                sessions: vec![],
                tool_versions: ToolVersionSummary { hub: "0.12.0".to_string(), agent: "0.21.12".to_string() },
                unavailable_reason: None,
                ssh_hosts: None,
            },
            calls: Vec::new(),
            booted_serial: None,
            cancelled: false,
            stop_while_booting: false,
        }
    }

    fn with_sessions(sessions: Vec<DeviceSession>) -> Self {
        let mut port = Self::new();
        port.state.sessions = sessions;
        port
    }

    fn run(&mut self, name: &str, args: &Value) -> Result<DeviceToolOutput, String> {
        execute_device_tool(self, "chat-1", true, None, None, NOW, name, args)
    }

    fn run_json(&mut self, name: &str, args: &Value) -> Value {
        serde_json::from_str(&self.run(name, args).unwrap().text).unwrap()
    }

    fn refused(&mut self, name: &str, args: &Value) -> String {
        self.run(name, args).expect_err("the tool should refuse")
    }
}

impl DeviceToolPort for FakePort {
    fn refresh_local(&mut self) -> Result<DeviceServiceState, String> {
        self.calls.push("refresh".to_string());
        Ok(self.state.clone())
    }
    fn state(&self) -> DeviceServiceState {
        self.state.clone()
    }
    fn open(
        &mut self,
        chat_id: &str,
        host_id: &str,
        device_id: &str,
        opened_by: DeviceSessionOpenedBy,
    ) -> Result<DeviceSession, String> {
        let by = if opened_by == DeviceSessionOpenedBy::Agent { "agent" } else { "user" };
        self.calls.push(format!("open:{chat_id}:{device_id}:{by}"));
        let final_id = self.booted_serial.unwrap_or(device_id).to_string();
        for device in self.state.devices.iter_mut().filter(|d| d.id == device_id) {
            device.id.clone_from(&final_id);
            device.booted = true;
        }
        let opened = DeviceSession {
            chat_id: chat_id.to_string(),
            host_id: host_id.to_string(),
            device_id: final_id,
            opened_by,
        };
        self.state.sessions.push(opened.clone());
        self.cancelled |= self.stop_while_booting;
        Ok(opened)
    }
    fn close(&mut self, _chat_id: &str, _host_id: &str, device_id: &str, shutdown: bool) -> Result<(), String> {
        self.calls.push(format!("close:{device_id}:{shutdown}"));
        self.state.sessions.retain(|s| s.device_id != device_id);
        Ok(())
    }
    fn screenshot(&mut self, _host_id: &str, device_id: &str) -> Result<Vec<u8>, String> {
        self.calls.push(format!("screenshot:{device_id}"));
        Ok(PNG.to_vec())
    }
    fn agent_target(
        &mut self,
        chat_id: &str,
        _host_id: &str,
        device_id: &str,
    ) -> Result<(String, Vec<String>), String> {
        self.calls.push(format!("agentTarget:{chat_id}:{device_id}"));
        Ok((
            "/data/devices/bin/agent-device".to_string(),
            ["--config", "/data/devices/hosts/x.json", "--session", "aiden-abc"].map(str::to_string).to_vec(),
        ))
    }
    fn reveal(&mut self, chat_id: &str, host_id: &str, device_id: &str) {
        self.calls.push(format!("reveal:{chat_id}:{host_id}:{device_id}"));
    }
    fn cancelled(&self) -> bool {
        self.cancelled
    }
}

/// ts: the gate needs the flag, agent access, an interactive owner, and a tool permission
#[test]
fn gate_needs_flag_access_owner_and_permission() {
    assert!(can_use_device_tools(true, true, "ask", true, false, false));
    assert!(can_use_device_tools(true, true, "full", true, false, false));
    assert!(!can_use_device_tools(false, true, "ask", true, false, false), "flag");
    assert!(!can_use_device_tools(true, false, "ask", true, false, false), "agent access");
    assert!(!can_use_device_tools(true, true, "none", true, false, false));
    assert!(!can_use_device_tools(true, true, "read", true, false, false));
    assert!(!can_use_device_tools(true, true, "ask", false, false, false), "owner");
    assert!(!can_use_device_tools(true, true, "ask", true, true, false), "assistant mode");
    assert!(!can_use_device_tools(true, true, "ask", true, false, true), "bot");
}

/// ts: names, approvals, and the always-on guidance stay small
#[test]
fn names_approvals_and_guidance_stay_small() {
    assert_eq!(DEVICE_TOOL_NAMES, ["device_list", "device_open", "device_screenshot", "device_close"]);
    let approved: Vec<&str> =
        DEVICE_TOOL_NAMES.iter().copied().filter(|n| device_tool_requires_approval(n, &json!({}))).collect();
    assert_eq!(approved, ["device_open", "device_close"]);
    assert!(is_device_tool_name("device_open"));
    assert!(!is_device_tool_name("browser_open"));
    assert!(DEVICE_AGENT_GUIDANCE.split('\n').count() <= 5);
    let summary = device_tool_approval_summary;
    assert!(summary("device_open", &json!({ "deviceId": "UDID-1" })).contains("Open simulator UDID-1"));
    assert!(summary("device_close", &json!({ "deviceId": "UDID-1", "shutdown": true })).contains("shut it down"));
    assert!(summary("device_close", &json!({})).contains("keeps running"));
}

/// ts: the system prompt prefers device tools but leaves shell simulator tooling open for builds and diagnostics
#[test]
fn guidance_prefers_device_tools_but_leaves_shell_tooling_open() {
    // `aiden-prompt` adds this text only when the turn has the device tools.
    let text = DEVICE_AGENT_GUIDANCE;
    assert!(
        text.contains("Prefer the device tools and agent-device for anything on the device the user is watching"),
        "{text}"
    );
    assert_never_forbids(text, &["simctl", "xcrun", "adb"]);
    for tool in ["xcrun simctl", "xcodebuild", "adb"] {
        assert!(text.contains(tool), "{tool}");
    }
    for purpose in ["builds", "installs", "logs", "port forwarding", "diagnostics"] {
        assert!(text.contains(purpose), "{purpose}");
    }
    assert!(text.contains(
        "Never shut down or erase a simulator or emulator the user is watching, or stop serve-sim or serve-emu, unless the user asks"
    ));
    assert!(text.contains("iOS Simulator and Android Emulator work use the device tools"));
}

fn assert_never_forbids(text: &str, tools: &[&str]) {
    let text = text.to_lowercase();
    for ban in ["do not", "don't", "never"] {
        for verb in ["call", "use", "run"] {
            for tool in tools {
                assert!(!text.contains(&format!("{ban} {verb} {tool}")), "{ban} {verb} {tool}");
            }
        }
    }
}

/// ts: device_open's quick start allows simctl for gaps without letting the agent tear down the watched device
#[test]
fn quick_start_allows_simctl_without_teardown() {
    let text = agent_device_quick_start(&iphone(), &agent_device_target_args(&iphone()), "agent-device");
    assert!(text.contains("Prefer agent-device for taps, typing, and screenshots on this device"), "{text}");
    assert!(text.contains("xcrun simctl is fine for builds, installs, logs, and diagnostics"));
    assert_never_forbids(&text, &["simctl", "xcrun"]);
    assert!(text.contains("do not shut down or erase this device or stop serve-sim"));
}

/// ts: quick start pins every command and quotes unsafe values
#[test]
fn quick_start_quotes_unsafe_values() {
    assert_eq!(shell_quote("/data/bin/agent-device"), "/data/bin/agent-device");
    assert_eq!(shell_quote("/Library/Application Support/it's"), "'/Library/Application Support/it'\"'\"'s'");
    let mut target = agent_device_target_args(&iphone());
    assert_eq!(target, ["--platform", "ios", "--udid", "UDID-1"]);
    // Reproduce the CI session whose hexadecimal identity contains "adb".
    target.extend(["--session".to_string(), "aiden-18ddf9eadb8b3922a2612d23".to_string()]);
    let text = agent_device_quick_start(&iphone(), &target, "/Users/me/Library/Application Support/Aiden/agent-device");
    assert!(text.contains("watching iPhone 17 Pro (iOS 27.0) in the Simulator tab"));
    assert!(text.contains(
        "'/Users/me/Library/Application Support/Aiden/agent-device' snapshot -i --platform ios --udid UDID-1 --session aiden-18ddf9eadb8b3922a2612d23"
    ));
    assert!(text.contains("XCTest runner"));
    let words = || text.split(|c: char| !c.is_alphanumeric() && c != '_');
    for other in ["adb", "android", "t3"] {
        assert!(!words().any(|w| w.eq_ignore_ascii_case(other)), "{other}");
    }
}

/// ts: pngDimensions reads IHDR and rejects anything else
#[test]
fn png_dimensions_reads_ihdr() {
    assert_eq!(png_dimensions(&PNG), (2, 3));
    assert_eq!(png_dimensions(b"not a png at all, clearly"), (0, 0));
    assert_eq!(png_dimensions(&[0; 4]), (0, 0));
}

/// ts: pickDevice honours an explicit id, else prefers a booted simulator
#[test]
fn pick_device_honours_id_else_booted() {
    let both = [iphone(), booted()];
    assert_eq!(pick_device(&both, None, None, None).unwrap().id, "UDID-2");
    assert_eq!(pick_device(&both[..1], None, None, None).unwrap().id, "UDID-1");
    assert_eq!(pick_device(&both, Some("UDID-1"), None, None).unwrap().id, "UDID-1");
    assert!(pick_device(&both[..1], Some("nope"), None, None).unwrap_err().contains("No device nope on host local"));
    assert!(pick_device(&[], None, None, None).unwrap_err().contains("No simulators or emulators were found"));
}

/// ts: pickDevice needs a platform when both are listed and no id is given
#[test]
fn pick_device_needs_platform_when_both_present() {
    let android = Some(DevicePlatform::Android);
    assert!(
        pick_device(&[iphone(), emulator()], None, None, None)
            .unwrap_err()
            .contains("Both iOS and Android devices are available; pass platform or deviceId")
    );
    assert_eq!(pick_device(&[iphone(), avd(), emulator()], None, None, android).unwrap().id, "emulator-5554");
    assert_eq!(pick_device(&[iphone(), emulator()], None, None, Some(DevicePlatform::Ios)).unwrap().id, "UDID-1");
    assert_eq!(pick_device(&[iphone(), avd()], Some("Pixel_Fold_API_35"), None, None).unwrap().id, "Pixel_Fold_API_35");
    assert!(
        pick_device(&[iphone()], None, None, android)
            .unwrap_err()
            .contains("No Android devices were found on host local")
    );
}

/// ts: Android devices are pinned by serial and get adb guidance, not simctl
#[test]
fn android_devices_pinned_by_serial_with_adb_guidance() {
    let mut target = agent_device_target_args(&emulator());
    assert_eq!(target, ["--platform", "android", "--serial", "emulator-5554"]);
    target.extend(["--config", "/c.json", "--session", "aiden-1"].map(str::to_string));
    let text = agent_device_quick_start(&emulator(), &target, "agent-device");
    assert!(text.contains("watching Pixel_9_API_35 (Android 15.0) in the Simulator tab"));
    assert!(text.contains("agent-device snapshot -i --platform android --serial emulator-5554 --config /c.json"));
    assert!(text.contains("<path-to-.apk>"));
    assert!(text.contains("adb is fine for builds, installs, logs, port forwarding"));
    assert!(text.contains("do not shut down or wipe this emulator or stop serve-emu"));
    assert!(!text.contains("simctl"));
    assert!(!text.contains("XCTest"));
}

/// ts: device_open on an Android AVD returns the booted serial and Android target args
#[test]
fn device_open_android_avd_returns_booted_serial() {
    let mut port = FakePort::with_devices(vec![iphone(), avd()]);
    port.booted_serial = Some("emulator-5556");
    assert!(port.refused("device_open", &json!({})).contains("pass platform or deviceId"));
    let result = port.run_json("device_open", &json!({ "platform": "android" }));
    assert_eq!(
        result["device"],
        json!({
            "hostId": "local",
            "id": "emulator-5556",
            "name": "Pixel_Fold_API_35",
            "platform": "android",
            "version": "Android 15.0",
            "booted": true,
        })
    );
    let target = result["agentDevice"]["targetArgs"].as_array().unwrap();
    assert_eq!(target[..4], ["--platform", "android", "--serial", "emulator-5556"].map(Value::from));
    assert!(result["quickStart"].as_str().unwrap().contains("--serial emulator-5556"));
    assert!(port.calls.contains(&"open:chat-1:Pixel_Fold_API_35:agent".to_string()), "{:?}", port.calls);
}

/// ts: device_list reports each platform's availability and every device's platform
#[test]
fn device_list_reports_availability_and_platforms() {
    let mut port = FakePort::with_devices(vec![iphone(), emulator()]);
    let missing = Some("Android SDK not found.".to_string());
    port.state.hosts[0].platforms = Some(vec![
        DevicePlatformAvailability { platform: DevicePlatform::Ios, available: true, reason: None },
        DevicePlatformAvailability { platform: DevicePlatform::Android, available: false, reason: missing },
    ]);
    let listed = port.run_json("device_list", &json!({}));
    assert_eq!(
        listed["platforms"],
        json!([
            { "platform": "ios", "available": true },
            { "platform": "android", "available": false, "reason": "Android SDK not found." },
        ])
    );
    let devices: Vec<_> =
        listed["devices"].as_array().unwrap().iter().map(|d| (d["id"].clone(), d["platform"].clone())).collect();
    assert_eq!(devices, [("UDID-1".into(), "ios".into()), ("emulator-5554".into(), "android".into())]);
}

/// ts: device_open resolves agent access before booting, then reveals that device
#[test]
fn device_open_resolves_access_then_boots_and_reveals() {
    let mut port = FakePort::new();
    let result = port.run_json("device_open", &json!({ "deviceId": "UDID-1" }));
    assert_eq!(port.calls, ["agentTarget:chat-1:UDID-1", "open:chat-1:UDID-1:agent", "reveal:chat-1:local:UDID-1"]);
    assert_eq!(result["agentDevice"]["command"], "/data/devices/bin/agent-device");
    assert_eq!(
        result["agentDevice"]["targetArgs"],
        json!([
            "--platform",
            "ios",
            "--udid",
            "UDID-1",
            "--config",
            "/data/devices/hosts/x.json",
            "--session",
            "aiden-abc"
        ])
    );
    assert_eq!(result["device"]["booted"], true);
    assert!(result["quickStart"].as_str().unwrap().contains("Simulator tab"));

    let listed = port.run_json("device_list", &json!({}));
    assert_eq!(listed["open"], json!([{ "hostId": "local", "deviceId": "UDID-1" }]));
    assert_eq!(listed["devices"].as_array().unwrap().len(), 2);
}

/// ts: screenshot and close target this chat's latest session
#[test]
fn screenshot_and_close_target_latest_session() {
    let mut port = FakePort::with_sessions(vec![
        session("chat-other", "UDID-1", DeviceSessionOpenedBy::User),
        session("chat-1", "UDID-2", DeviceSessionOpenedBy::User),
    ]);
    let shot = port.run("device_screenshot", &json!({})).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&shot.text).unwrap(),
        json!({ "device": { "hostId": "local", "deviceId": "UDID-2", "name": "iPhone Air" }, "width": 2, "height": 3 })
    );
    let encoded = base64::engine::general_purpose::STANDARD.encode(PNG);
    assert_eq!(shot.image_base64, Some(encoded));
    assert!(port.refused("device_screenshot", &json!({ "deviceId": "UDID-1" })).contains("not open in this chat"));
    assert_eq!(
        port.run_json("device_close", &json!({ "shutdown": true })),
        json!({ "closed": { "hostId": "local", "deviceId": "UDID-2" }, "shutdown": true })
    );
    assert_eq!(port.calls, ["screenshot:UDID-2", "close:UDID-2:true"]);
    assert!(port.refused("device_screenshot", &json!({})).contains("No device is open in this chat"));
}

// Extra coverage: with two devices open the newest one is the target, not the first.
#[test]
fn screenshot_prefers_the_device_opened_last() {
    let mut port = FakePort::with_sessions(vec![
        session("chat-1", "UDID-1", DeviceSessionOpenedBy::Agent),
        session("chat-1", "UDID-2", DeviceSessionOpenedBy::Agent),
    ]);
    port.run("device_screenshot", &json!({})).unwrap();
    port.run("device_screenshot", &json!({ "deviceId": "UDID-1" })).unwrap();
    assert_eq!(port.calls, ["screenshot:UDID-2", "screenshot:UDID-1"]);
}

/// ts: models without vision get a saved screenshot path
#[test]
fn non_vision_models_get_saved_path() {
    let dir = tempdir().unwrap();
    let mut port = FakePort::with_sessions(vec![session("chat-1", "UDID-2", DeviceSessionOpenedBy::Agent)]);
    let shot =
        execute_device_tool(&mut port, "chat-1", false, None, Some(dir.path()), NOW, "device_screenshot", &json!({}))
            .unwrap();
    assert!(shot.image_base64.is_none());
    let summary: Value = serde_json::from_str(&shot.text).unwrap();
    let saved = PathBuf::from(summary["path"].as_str().unwrap());
    assert_eq!(saved.parent(), Some(dir.path()));
    assert_eq!(std::fs::read(&saved).unwrap(), PNG);
    assert_eq!(std::fs::metadata(&saved).unwrap().permissions().mode() & 0o777, 0o600);
}

/// ts: tools refuse when streaming or agent access is off, and reject unknown arguments
#[test]
fn tools_refuse_when_consent_off_and_reject_unknown_arguments() {
    let mut off = FakePort::new();
    off.state.host_status = DeviceHostStatus::NeedsConsent;
    off.state.consent = DeviceConsent::default();
    assert!(off.refused("device_list", &json!({})).contains("Device support is off"));
    let mut no_agent = FakePort::new();
    no_agent.state.consent.agent_access = false;
    assert!(no_agent.refused("device_open", &json!({})).contains("Agent access to simulators is off"));
    let mut port = FakePort::new();
    port.refused("device_open", &json!({ "chatId": "other" }));
    port.refused("device_open", &json!({ "deviceId": "../../etc" }));
    assert!(port.calls.is_empty(), "{:?}", port.calls);
}

/// ts: a cancelled generation stops before touching the device
#[test]
fn cancelled_generation_stops_before_device() {
    let mut port = FakePort::new();
    port.cancelled = true;
    assert_eq!(port.refused("device_open", &json!({})), DEVICE_TOOL_CANCELLED);
    assert!(port.calls.is_empty(), "{:?}", port.calls);
}

/// ts: a generation stopped while the simulator boots closes the new session and never reveals it
#[test]
fn generation_stopped_while_booting_closes_only_its_own_session() {
    for already_open in [false, true] {
        let mut port = FakePort::new();
        if already_open {
            port.state.sessions.push(session("chat-1", "UDID-2", DeviceSessionOpenedBy::User));
        }
        port.stop_while_booting = true;
        assert_eq!(port.refused("device_open", &json!({})), DEVICE_TOOL_CANCELLED);
        assert!(!port.calls.iter().any(|call| call.starts_with("reveal:")), "{:?}", port.calls);
        // A session the user already had stays open; one this call created is closed without shutdown.
        assert_eq!(port.calls.contains(&"close:UDID-2:false".to_string()), !already_open);
    }
}

/// The Node on this machine's PATH: the shim's launcher is a Node script.
fn node() -> String {
    let found = Command::new("/usr/bin/which").arg("node").output().unwrap();
    assert!(found.status.success(), "these tests run the real shim and need node on PATH");
    String::from_utf8(found.stdout).unwrap().trim().to_string()
}

fn run_shim(command: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(command).args(args).envs(env.iter().copied()).output().unwrap()
}

/// ts: the shim runs the pinned install and refuses commands without device_open's flags
#[test]
fn shim_runs_pinned_install_and_refuses_without_flags() {
    let dir = tempdir().unwrap();
    let entry = dir.path().join("fake-agent-device.mjs");
    std::fs::write(
        &entry,
        "const { AGENT_DEVICE_CONFIG: config = null, AGENT_DEVICE_DAEMON_AUTH_TOKEN: token = null } = process.env;\n\
         console.log(JSON.stringify({ args: process.argv.slice(2), config, token }));\n",
    )
    .unwrap();
    let (shim_dir, command) = ensure_agent_device_shim(dir.path(), &node(), entry.to_str().unwrap()).unwrap();
    assert_eq!(shim_dir, dir.path().join("bin"));
    assert_eq!(std::fs::metadata(&command).unwrap().permissions().mode() & 0o777, 0o755);

    let refused = run_shim(&command, &["snapshot", "-i"], &[]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("Call device_open first"));
    let leaky = [("AGENT_DEVICE_CONFIG", "user.json"), ("AGENT_DEVICE_DAEMON_AUTH_TOKEN", "leak")];
    let informational: [&[&str]; 7] = [
        &["--help"],
        &["-h"],
        &["help"],
        &["help", "workflows"],
        &["click", "--help"],
        &["snapshot", "-h"],
        &["--version"],
    ];
    for args in informational {
        let help = run_shim(&command, args, &leaky);
        assert_eq!(help.status.code(), Some(0), "{args:?} is informational");
        let seen: Value = serde_json::from_slice(&help.stdout).unwrap();
        assert_eq!(seen, json!({ "args": args, "config": null, "token": null }));
    }
    // Only agent-device's help fast paths pass: a help flag after `--`, to cdp, or among other args can drive a device.
    let driving: [&[&str]; 5] = [
        &["version", "snapshot"],
        &["type", "--", "-h"],
        &["fill", "@e1", "--", "--help"],
        &["click", "@e3", "-h"],
        &["cdp", "heap", "-h"],
    ];
    for args in driving {
        let refused = run_shim(&command, args, &[]);
        assert_eq!(refused.status.code(), Some(1), "{args:?} needs device_open's flags");
        assert!(String::from_utf8_lossy(&refused.stderr).contains("Call device_open first"));
    }
    let args = ["click", "@e3", "--config", "c.json", "--session", "aiden-1"];
    let pinned = run_shim(&command, &args, &leaky);
    assert_eq!(pinned.status.code(), Some(0), "{}", String::from_utf8_lossy(&pinned.stderr));
    let seen: Value = serde_json::from_slice(&pinned.stdout).unwrap();
    assert_eq!(seen, json!({ "args": args, "config": null, "token": null }));

    let config = agent_device_config_path(dir.path(), "local");
    write_agent_device_config(&config, "http://127.0.0.1:1", "t").unwrap();
    assert_eq!(std::fs::metadata(&config).unwrap().permissions().mode() & 0o777, 0o600);
    let session = agent_device_session("chat-1", "local", "UDID-1");
    let key = session.strip_prefix("aiden-").unwrap();
    assert!(key.len() == 24 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{session}");
    assert_ne!(session, agent_device_session("chat-2", "local", "UDID-1"));
}

/// ts: the agent-device launcher puts Node's folder first and never adds an empty PATH entry
#[test]
fn agent_device_launcher_prepends_node_dir_without_empty_path_entries() {
    let dir = tempdir().unwrap();
    let entry = dir.path().join("fake-agent-device.mjs");
    std::fs::write(&entry, "process.stdout.write(process.env.PATH ?? '<unset>');\n").unwrap();
    let node = node();
    let (_, command) = ensure_agent_device_shim(dir.path(), &node, entry.to_str().unwrap()).unwrap();
    let node_dir = Path::new(&node).parent().unwrap().display().to_string();
    // The launcher runs from the person's repo, where an empty entry would make a file named node there run.
    for (inherited, expected) in [
        (None, node_dir.clone()),
        (Some(""), node_dir.clone()),
        (Some("/usr/bin::/bin:"), format!("{node_dir}:/usr/bin:/bin")),
    ] {
        let mut launch = Command::new(&command);
        launch.arg("--version").env_clear();
        if let Some(path) = inherited {
            launch.env("PATH", path);
        }
        let result = launch.output().unwrap();
        assert_eq!(result.status.code(), Some(0), "{}", String::from_utf8_lossy(&result.stderr));
        assert_eq!(String::from_utf8(result.stdout).unwrap(), expected, "PATH {inherited:?}");
    }
}

/// ts: device_screenshot saveTo writes only inside the workspace or Downloads, and asks first under ask
#[test]
fn screenshot_save_to_writes_only_inside_the_allowed_folders() {
    let dir = tempdir().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    let (workspace, downloads) = (base.join("workspace"), base.join("Downloads"));
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();
    let roots = DeviceSaveRoots { workspace: Some(workspace.clone()), downloads: Some(downloads.clone()) };
    let mut port = FakePort::with_sessions(vec![session("chat-1", "UDID-2", DeviceSessionOpenedBy::Agent)]);
    let shoot = |port: &mut FakePort, args: Value| {
        execute_device_tool(port, "chat-1", true, Some(&roots), None, NOW, "device_screenshot", &args)
            .map(|out| serde_json::from_str::<Value>(&out.text).unwrap())
    };

    let saved = shoot(&mut port, json!({ "saveTo": "shots/home.png" })).unwrap();
    let home = workspace.join("shots").join("home.png");
    assert_eq!(saved["savedTo"], json!(home));
    assert_eq!(std::fs::read(&home).unwrap(), PNG);

    // A folder in Downloads gets a dated default name.
    let dated = shoot(&mut port, json!({ "saveTo": format!("{}/", downloads.display()) })).unwrap();
    assert_eq!(dated["savedTo"], json!(downloads.join("iPhone-Air-2026-10-08-120000.png")));

    let before = port.calls.len();
    for outside in ["../escape.png", "/etc/x.png"] {
        let refused = shoot(&mut port, json!({ "saveTo": outside })).unwrap_err();
        assert!(refused.contains("outside the allowed folders"), "{refused}");
    }
    assert_eq!(port.calls.len(), before, "a refused path never takes a screenshot");

    // Without saveTo nothing is written and no approval is needed.
    assert!(shoot(&mut port, json!({})).unwrap().get("savedTo").is_none());
    assert!(!device_tool_requires_approval("device_screenshot", &json!({})));
    assert!(device_tool_requires_approval("device_screenshot", &json!({ "saveTo": "a.png" })));
    assert!(device_tool_requires_approval("device_open", &json!({})));
    assert!(!device_tool_requires_approval("device_list", &json!({ "saveTo": "a.png" })));
    let summary = device_tool_approval_summary("device_screenshot", &json!({ "saveTo": "shots/a.png" }));
    assert!(summary.contains("Save a screenshot ") && summary.contains(" to shots/a.png"), "{summary}");
}

/// ts: device_screenshot saveTo is refused when the chat has no save folders
#[test]
fn screenshot_save_to_refused_without_save_folders() {
    let mut port = FakePort::with_sessions(vec![session("chat-1", "UDID-2", DeviceSessionOpenedBy::Agent)]);
    let refused = port.refused("device_screenshot", &json!({ "saveTo": "/tmp/x.png" }));
    assert!(refused.contains("cannot be saved to a file"), "{refused}");
    assert!(port.calls.is_empty());
}

/// ts: agents see connected SSH hosts' simulators but never paired Macs or disconnected SSH hosts
#[test]
fn agents_see_connected_ssh_hosts_only() {
    let on = |host_id: &str, id: &str| DeviceSummary { host_id: host_id.to_string(), id: id.to_string(), ..iphone() };
    let mut port = FakePort::with_devices(vec![
        iphone(),
        on("ssh-mini01", "REMOTE-1"),
        on("ssh-studio", "REMOTE-2"),
        on("peer-1", "PEER-1"),
    ]);
    port.state.hosts = vec![
        host("local", DeviceHostKind::Local, "This Mac", DeviceHostStatus::Ready),
        host("peer-1", DeviceHostKind::Peer, "Studio Mac", DeviceHostStatus::Ready),
        host("ssh-mini01", DeviceHostKind::Ssh, "Mac mini", DeviceHostStatus::Ready),
        host("ssh-studio", DeviceHostKind::Ssh, "Studio", DeviceHostStatus::Stopped),
    ];
    let listed = port.run_json("device_list", &json!({}));
    let ids: Vec<String> = listed["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| format!("{}/{}", d["hostId"].as_str().unwrap(), d["id"].as_str().unwrap()))
        .collect();
    assert_eq!(ids, ["local/UDID-1", "ssh-mini01/REMOTE-1"]);
    let hosts: Vec<&str> = listed["hosts"].as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap()).collect();
    assert_eq!(hosts, ["local", "ssh-mini01"]);
    let opened = port.run_json("device_open", &json!({ "hostId": "ssh-mini01", "deviceId": "REMOTE-1" }));
    assert_eq!(opened["device"]["hostId"], "ssh-mini01");
    assert!(port.calls.contains(&"agentTarget:chat-1:REMOTE-1".to_string()));
    let peer = port.refused("device_open", &json!({ "hostId": "peer-1", "deviceId": "PEER-1" }));
    assert!(peer.contains("No device PEER-1 on host peer-1"), "{peer}");
    let offline = port.refused("device_open", &json!({ "hostId": "ssh-studio", "deviceId": "REMOTE-2" }));
    assert!(offline.contains("No device REMOTE-2"), "{offline}");
    // Listing refreshes this Mac only; SSH hosts are connected by the user, never by the tools.
    assert_eq!(port.calls.iter().filter(|call| *call == "refresh").count(), 1);
}

// Extra coverage: an SSH host works even when this Mac's own simulators are not set up.
#[test]
fn device_open_on_ssh_host_works_without_local_simulators() {
    let remote = DeviceSummary { host_id: "ssh-mini01".to_string(), id: "SSH-UDID".to_string(), ..iphone() };
    let mut port = FakePort::with_devices(vec![remote]);
    port.state.host_status = DeviceHostStatus::NeedsConsent;
    port.state.hosts.push(host("ssh-mini01", DeviceHostKind::Ssh, "Mini", DeviceHostStatus::Ready));
    let opened = port.run_json("device_open", &json!({ "hostId": "ssh-mini01", "deviceId": "SSH-UDID" }));
    assert_eq!(opened["device"]["id"], "SSH-UDID");
}
