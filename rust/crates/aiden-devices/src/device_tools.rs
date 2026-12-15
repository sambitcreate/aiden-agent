//! Agent tools for simulators and emulators (`device_list`, `device_open`, `device_screenshot`, `device_close`).
//! Port of `main/services/devices/device-tools.ts`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use regex::Regex;
use serde_json::{Value, json};

use crate::device_save_path::{DeviceSaveRoots, resolve_device_save_path, write_device_save_file};
use crate::shared::{
    DEVICE_ID_PATTERN, DeviceHostInfo, DeviceHostKind, DeviceHostStatus, DevicePlatform, DeviceServiceState,
    DeviceSession, DeviceSessionOpenedBy, DeviceSummary, LOCAL_DEVICE_HOST_ID, LocalTimestamp,
    device_capture_file_name,
};

pub const DEVICE_TOOL_NAMES: &[&str] = &["device_list", "device_open", "device_screenshot", "device_close"];

pub const DEVICE_AGENT_GUIDANCE: &str = "For iOS Simulator and Android Emulator work use the device tools: device_list, then device_open, which shows the device in the Simulator tab and returns the agent-device command to drive it.\n\
Verify results with device_screenshot. Close devices you opened with device_close when the task is done. If device_list reports a platform as unavailable, tell the user why.\n\
Prefer the device tools and agent-device for anything on the device the user is watching. Shell tools such as xcrun simctl, xcodebuild, or adb are fine for builds, installs, logs, port forwarding, and diagnostics the device tools don't cover.\n\
Never shut down or erase a simulator or emulator the user is watching, or stop serve-sim or serve-emu, unless the user asks; the Simulator tab needs them.";

pub const DEVICE_ACCESS_OFF: &str = "Agent access to simulators is off. Ask the user to allow it in the Simulator tab.";
pub const DEVICE_SUPPORT_OFF: &str =
    "Device support is off. Ask the user to enable it in the Simulator tab before installing or starting device tools.";

static SHELL_SAFE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_./:=@-]+$").unwrap_or_else(|_| unreachable!("static regex")));

pub fn is_device_tool_name(name: &str) -> bool {
    DEVICE_TOOL_NAMES.contains(&name)
}

pub fn device_tool_requires_approval(name: &str, args: &Value) -> bool {
    if name == "device_open" || name == "device_close" {
        return true;
    }
    name == "device_screenshot" && args.get("saveTo").is_some_and(|v| !v.is_null())
}

pub fn can_use_device_tools(
    enabled: bool,
    agent_access: bool,
    permission: &str,
    renderer_owner: bool,
    assistant_mode: bool,
    bot: bool,
) -> bool {
    enabled
        && agent_access
        && renderer_owner
        && !assistant_mode
        && !bot
        && (permission == "full" || permission == "ask")
}

pub fn device_tool_approval_summary(name: &str, args: &Value) -> String {
    let target = args.get("deviceId").and_then(Value::as_str).map(|s| format!(" {s}")).unwrap_or_default();
    match name {
        "device_open" => {
            let kind =
                if args.get("platform").and_then(Value::as_str) == Some("android") { "emulator" } else { "simulator" };
            let suffix = if target.is_empty() { " (a booted one, or the first available)" } else { target.as_str() };
            format!("Open {kind}{suffix} in the Simulator tab and let the agent drive it. This may boot it.")
        }
        "device_close" => {
            if args.get("shutdown").and_then(Value::as_bool) == Some(true) {
                format!("Close simulator{target} and shut it down.")
            } else {
                format!("Close simulator{target} in the Simulator tab. It keeps running.")
            }
        }
        "device_screenshot" => {
            if let Some(save_to) = args.get("saveTo").and_then(Value::as_str) {
                let suffix = if target.is_empty() { " (the one open in this chat)" } else { target.as_str() };
                format!("Save a screenshot of simulator{suffix} to {save_to}.")
            } else {
                format!("Use simulator tool {name}.")
            }
        }
        _ => format!("Use simulator tool {name}."),
    }
}

pub fn shell_quote(value: &str) -> String {
    if SHELL_SAFE.is_match(value) { value.to_string() } else { format!("'{}'", value.replace('\'', "'\"'\"'")) }
}

pub fn agent_device_target_args(device: &DeviceSummary) -> Vec<String> {
    match device.platform {
        DevicePlatform::Android => {
            vec!["--platform".to_string(), "android".to_string(), "--serial".to_string(), device.id.clone()]
        }
        DevicePlatform::Ios => {
            vec!["--platform".to_string(), "ios".to_string(), "--udid".to_string(), device.id.clone()]
        }
    }
}

pub fn agent_device_quick_start(device: &DeviceSummary, target_args: &[String], command: &str) -> String {
    let executable = shell_quote(command);
    let target = target_args.iter().map(|a| shell_quote(a)).collect::<Vec<_>>().join(" ");
    match device.platform {
        DevicePlatform::Android => [
            format!(
                "The user is watching {} ({}) in the Simulator tab.",
                device.name, device.version
            ),
            format!(
                "Drive it with {executable}. Use this exact executable path; login shells may reset PATH. Always pass {target}."
            ),
            "Typical loop:".to_string(),
            format!("  {executable} open <package-id> {target}     # or: open <app> <deep-link-url>"),
            format!("  {executable} snapshot -i {target}           # accessibility tree with @eN refs"),
            format!("  {executable} click @e3 {target}"),
            format!("  {executable} fill @e5 \"text\" {target}"),
            format!("  {executable} screenshot /tmp/shot.png {target}   # or call device_screenshot"),
            format!("  {executable} install <app> <path-to-.apk> {target}"),
            format!("Prefer snapshot refs over coordinates. Run {executable} help for workflow guides and {executable} <command> --help for flags."),
            format!("Prefer {executable} for taps, typing, and screenshots on this device. adb is fine for builds, installs, logs, port forwarding (adb reverse for Metro), and diagnostics it does not cover; target the same serial with adb -s, and do not shut down or wipe this emulator or stop serve-emu, which the Simulator tab needs."),
            "Keep the returned --config and --session flags on every command.".to_string(),
            "The Android snapshot helper installs itself on first use.".to_string(),
        ]
        .join("\n"),
        DevicePlatform::Ios => [
            format!(
                "The user is watching {} ({}) in the Simulator tab.",
                device.name, device.version
            ),
            format!(
                "Drive it with {executable}. Use this exact executable path; login shells may reset PATH. Always pass {target}."
            ),
            "Typical loop:".to_string(),
            format!("  {executable} open <bundle-id> {target}     # or: open <app> <deep-link-url>"),
            format!("  {executable} snapshot -i {target}          # accessibility tree with @eN refs"),
            format!("  {executable} click @e3 {target}"),
            format!("  {executable} fill @e5 \"text\" {target}"),
            format!("  {executable} screenshot /tmp/shot.png {target}   # or call device_screenshot"),
            format!("  {executable} install <app> <path-to-.app> {target}"),
            format!("Prefer snapshot refs over coordinates. Run {executable} help for workflow guides and {executable} <command> --help for flags."),
            format!("Prefer {executable} for taps, typing, and screenshots on this device. xcrun simctl is fine for builds, installs, logs, and diagnostics it does not cover; target the same UDID, and do not shut down or erase this device or stop serve-sim, which the Simulator tab needs."),
            "Keep the returned --config and --session flags on every command.".to_string(),
            "First use builds an XCTest runner and can take a couple of minutes; later commands are fast.".to_string(),
        ]
        .join("\n"),
    }
}

pub fn png_dimensions(png: &[u8]) -> (u32, u32) {
    if png.len() < 24 {
        return (0, 0);
    }
    let is_png = &png[0..8] == b"\x89PNG\r\n\x1a\n" && &png[12..16] == b"IHDR";
    if !is_png {
        return (0, 0);
    }
    let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    (w, h)
}

pub fn pick_device<'a>(
    devices: &'a [DeviceSummary],
    device_id: Option<&str>,
    host_id: Option<&str>,
    platform: Option<DevicePlatform>,
) -> Result<&'a DeviceSummary, String> {
    let host_id = host_id.unwrap_or(LOCAL_DEVICE_HOST_ID);
    if let Some(id) = device_id {
        return devices
            .iter()
            .find(|d| d.host_id == host_id && d.id == id)
            .ok_or_else(|| format!("No device {id} on host {host_id}. Call device_list for current ids."));
    }
    let candidates: Vec<&DeviceSummary> =
        devices.iter().filter(|d| d.host_id == host_id && platform.is_none_or(|p| d.platform == p)).collect();
    if candidates.is_empty() {
        return Err(match platform {
            None => "No simulators or emulators were found. Call device_list to see why.".to_string(),
            Some(p) => format!("No {} devices were found on host {host_id}. Call device_list to see why.", p.label()),
        });
    }
    if platform.is_none() {
        let plats: HashSet<DevicePlatform> = candidates.iter().map(|d| d.platform).collect();
        if plats.len() > 1 {
            return Err("Both iOS and Android devices are available; pass platform or deviceId.".to_string());
        }
    }
    Ok(candidates.iter().copied().find(|d| d.booted).unwrap_or(candidates[0]))
}

pub trait DeviceToolPort {
    fn refresh_local(&mut self) -> Result<DeviceServiceState, String>;
    fn state(&self) -> DeviceServiceState;
    fn open(
        &mut self,
        chat_id: &str,
        host_id: &str,
        device_id: &str,
        opened_by: DeviceSessionOpenedBy,
    ) -> Result<DeviceSession, String>;
    fn close(&mut self, chat_id: &str, host_id: &str, device_id: &str, shutdown: bool) -> Result<(), String>;
    fn screenshot(&mut self, host_id: &str, device_id: &str) -> Result<Vec<u8>, String>;
    fn agent_target(&mut self, chat_id: &str, host_id: &str, device_id: &str) -> Result<(String, Vec<String>), String>;
    fn reveal(&mut self, chat_id: &str, host_id: &str, device_id: &str);
    /// Whether the generation that asked was stopped. Checked between the steps of one call, so a
    /// stop during a boot leaves no session behind and never brings the device forward.
    fn cancelled(&self) -> bool {
        false
    }
}

/// The message of a call whose generation was stopped.
pub const DEVICE_TOOL_CANCELLED: &str = "Device tool cancelled.";

fn live<P: DeviceToolPort>(port: &P) -> Result<(), String> {
    if port.cancelled() { Err(DEVICE_TOOL_CANCELLED.to_string()) } else { Ok(()) }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceToolOutput {
    pub text: String,
    pub image_base64: Option<String>,
    pub saved_path: Option<PathBuf>,
}

/// Agents see and drive this Mac's simulators, plus those on SSH hosts the user already connected.
fn is_agent_host(host: &DeviceHostInfo) -> bool {
    host.id == LOCAL_DEVICE_HOST_ID || (host.kind == DeviceHostKind::Ssh && host.status == DeviceHostStatus::Ready)
}

fn require_agent_state(mut state: DeviceServiceState) -> Result<DeviceServiceState, String> {
    if !state.consent.streaming {
        return Err(DEVICE_SUPPORT_OFF.to_string());
    }
    let ssh_ready = state.hosts.iter().any(|h| h.kind == DeviceHostKind::Ssh && h.status == DeviceHostStatus::Ready);
    if state.host_status == DeviceHostStatus::NeedsConsent && !ssh_ready {
        return Err(DEVICE_SUPPORT_OFF.to_string());
    }
    if !state.consent.agent_access {
        return Err(DEVICE_ACCESS_OFF.to_string());
    }
    let mut allowed: HashSet<String> = HashSet::from([LOCAL_DEVICE_HOST_ID.to_string()]);
    allowed.extend(state.hosts.iter().filter(|h| is_agent_host(h)).map(|h| h.id.clone()));
    state.devices.retain(|d| allowed.contains(&d.host_id));
    state.sessions.retain(|s| allowed.contains(&s.host_id));
    Ok(state)
}

/// The arguments of one call, refused when the tool's schema would refuse them.
struct DeviceToolArgs<'a> {
    host_id: Option<&'a str>,
    device_id: Option<&'a str>,
    platform: Option<DevicePlatform>,
    save_to: Option<&'a str>,
    shutdown: bool,
}

impl<'a> DeviceToolArgs<'a> {
    fn parse(name: &str, args: &'a Value) -> Result<Self, String> {
        let allowed: &[&str] = match name {
            "device_list" => &["hostId"],
            "device_open" => &["hostId", "deviceId", "platform"],
            "device_screenshot" => &["hostId", "deviceId", "saveTo"],
            "device_close" => &["hostId", "deviceId", "shutdown"],
            _ => return Err(format!("Unknown device tool: {name}")),
        };
        let invalid = |key: &str| format!("Validation failed for tool \"{name}\": {key} is not valid.");
        let mut parsed = Self { host_id: None, device_id: None, platform: None, save_to: None, shutdown: false };
        let fields = match args {
            Value::Null => return Ok(parsed),
            Value::Object(fields) => fields,
            _ => return Err(invalid("the arguments object")),
        };
        for (key, value) in fields {
            if !allowed.contains(&key.as_str()) {
                return Err(invalid(key));
            }
            match key.as_str() {
                "hostId" | "deviceId" => {
                    let id = value.as_str().filter(|id| DEVICE_ID_PATTERN.is_match(id)).ok_or_else(|| invalid(key))?;
                    if key == "hostId" { parsed.host_id = Some(id) } else { parsed.device_id = Some(id) }
                }
                "platform" => {
                    parsed.platform = Some(value.as_str().and_then(DevicePlatform::parse).ok_or_else(|| invalid(key))?);
                }
                "saveTo" => {
                    parsed.save_to = Some(value.as_str().filter(|path| !path.is_empty()).ok_or_else(|| invalid(key))?);
                }
                _ => parsed.shutdown = value.as_bool().ok_or_else(|| invalid(key))?,
            }
        }
        Ok(parsed)
    }
}

fn text_output(payload: &Value) -> DeviceToolOutput {
    DeviceToolOutput { text: payload.to_string(), image_base64: None, saved_path: None }
}

#[allow(clippy::too_many_arguments)]
pub fn execute_device_tool<P: DeviceToolPort>(
    port: &mut P,
    chat_id: &str,
    supports_images: bool,
    save_roots: Option<&DeviceSaveRoots>,
    fallback_dir: Option<&Path>,
    now: LocalTimestamp,
    name: &str,
    args: &Value,
) -> Result<DeviceToolOutput, String> {
    if chat_id.is_empty() {
        return Err("Device tools require a chat.".to_string());
    }
    let args = DeviceToolArgs::parse(name, args)?;
    live(port)?;
    match name {
        "device_list" => list_devices(port, chat_id, &args),
        "device_open" => open_device(port, chat_id, &args),
        _ => {
            let state = require_agent_state(port.state())?;
            let session = chat_session(&state, chat_id, &args)?;
            if name == "device_screenshot" {
                return capture_device(port, &state, &session, supports_images, save_roots, fallback_dir, now, &args);
            }
            port.close(chat_id, &session.host_id, &session.device_id, args.shutdown)?;
            Ok(text_output(&json!({
                "closed": { "hostId": session.host_id, "deviceId": session.device_id },
                "shutdown": args.shutdown,
            })))
        }
    }
}

fn list_devices<P: DeviceToolPort>(
    port: &mut P,
    chat_id: &str,
    args: &DeviceToolArgs<'_>,
) -> Result<DeviceToolOutput, String> {
    let state = require_agent_state(port.refresh_local()?)?;
    let hosts: Vec<Value> = state
        .hosts
        .iter()
        .filter(|h| is_agent_host(h))
        .map(|h| json!({ "id": h.id, "name": h.name, "status": h.status }))
        .collect();
    let devices: Vec<&DeviceSummary> =
        state.devices.iter().filter(|d| args.host_id.is_none_or(|h| d.host_id == h)).collect();
    let open: Vec<Value> = state
        .sessions
        .iter()
        .filter(|s| s.chat_id == chat_id)
        .map(|s| json!({ "hostId": s.host_id, "deviceId": s.device_id }))
        .collect();
    let mut payload = serde_json::Map::new();
    payload.insert("hostStatus".to_string(), json!(state.host_status));
    if let Some(reason) = state.unavailable_reason.as_ref().filter(|reason| !reason.is_empty()) {
        payload.insert("unavailableReason".to_string(), json!(reason));
    }
    payload.insert("hosts".to_string(), json!(hosts));
    let local = state.hosts.iter().find(|h| h.id == LOCAL_DEVICE_HOST_ID);
    if let Some(platforms) = local.and_then(|h| h.platforms.as_ref()) {
        payload.insert("platforms".to_string(), json!(platforms));
    }
    payload.insert("devices".to_string(), json!(devices));
    payload.insert("open".to_string(), json!(open));
    Ok(text_output(&Value::Object(payload)))
}

fn open_device<P: DeviceToolPort>(
    port: &mut P,
    chat_id: &str,
    args: &DeviceToolArgs<'_>,
) -> Result<DeviceToolOutput, String> {
    let mut state = require_agent_state(port.state())?;
    if state.devices.is_empty() {
        state = require_agent_state(port.refresh_local()?)?;
    }
    live(port)?;
    let target = pick_device(&state.devices, args.device_id, args.host_id, args.platform)?.clone();
    // Consent and agent readiness resolve before anything boots or a session registers.
    let (command, agent_args) = port.agent_target(chat_id, &target.host_id, &target.id)?;
    live(port)?;
    let already_open = require_agent_state(port.state())?
        .sessions
        .iter()
        .any(|s| s.chat_id == chat_id && s.host_id == target.host_id && s.device_id == target.id);
    let session = port.open(chat_id, &target.host_id, &target.id, DeviceSessionOpenedBy::Agent)?;
    if port.cancelled() {
        // A stopped generation leaves nothing behind: no new session and no tab jumping forward.
        if !already_open {
            let _closed = port.close(chat_id, &session.host_id, &session.device_id, false);
        }
        return Err(DEVICE_TOOL_CANCELLED.to_string());
    }
    port.reveal(chat_id, &session.host_id, &session.device_id);
    let device = port
        .state()
        .devices
        .into_iter()
        .find(|d| d.host_id == session.host_id && d.id == session.device_id)
        .unwrap_or(target);
    let mut target_args = agent_device_target_args(&device);
    target_args.extend(agent_args);
    Ok(text_output(&json!({
        "device": {
            "hostId": device.host_id,
            "id": device.id,
            "name": device.name,
            "platform": device.platform,
            "version": device.version,
            "booted": device.booted,
        },
        "agentDevice": { "command": command, "targetArgs": target_args },
        "quickStart": agent_device_quick_start(&device, &target_args, &command),
    })))
}

/// The session a screenshot or close targets: the named device, else the one opened last.
fn chat_session(state: &DeviceServiceState, chat_id: &str, args: &DeviceToolArgs<'_>) -> Result<DeviceSession, String> {
    let mut sessions =
        state.sessions.iter().filter(|s| s.chat_id == chat_id && args.host_id.is_none_or(|h| s.host_id == h));
    match args.device_id {
        Some(id) => sessions
            .find(|s| s.device_id == id)
            .cloned()
            .ok_or_else(|| format!("Device {id} is not open in this chat. Call device_open first.")),
        None => sessions
            .next_back()
            .cloned()
            .ok_or_else(|| "No device is open in this chat. Call device_open first.".to_string()),
    }
}

#[allow(clippy::too_many_arguments)]
fn capture_device<P: DeviceToolPort>(
    port: &mut P,
    state: &DeviceServiceState,
    session: &DeviceSession,
    supports_images: bool,
    save_roots: Option<&DeviceSaveRoots>,
    fallback_dir: Option<&Path>,
    now: LocalTimestamp,
    args: &DeviceToolArgs<'_>,
) -> Result<DeviceToolOutput, String> {
    let device = state.devices.iter().find(|d| d.host_id == session.host_id && d.id == session.device_id);
    // The path is checked before the capture, so a refused path never costs a screenshot.
    let no_roots = DeviceSaveRoots::default();
    let roots = save_roots.unwrap_or(&no_roots);
    let save = args
        .save_to
        .map(|requested| {
            let default_name = device_capture_file_name(device.map_or("Simulator", |d| d.name.as_str()), now, "png");
            resolve_device_save_path(Some(requested), roots, &default_name)
        })
        .transpose()?;
    let png = port.screenshot(&session.host_id, &session.device_id)?;
    live(port)?;
    let (width, height) = png_dimensions(&png);
    let saved = save.map(|file| write_device_save_file(&file, roots, &png)).transpose()?;
    let mut summary = serde_json::Map::new();
    summary.insert(
        "device".to_string(),
        json!({
            "hostId": session.host_id,
            "deviceId": session.device_id,
            "name": device.map_or(session.device_id.as_str(), |d| d.name.as_str()),
        }),
    );
    summary.insert("width".to_string(), json!(width));
    summary.insert("height".to_string(), json!(height));
    if let Some(saved) = &saved {
        summary.insert("savedTo".to_string(), json!(saved.to_string_lossy()));
    }
    if supports_images {
        return Ok(DeviceToolOutput {
            text: Value::Object(summary).to_string(),
            image_base64: Some(STANDARD.encode(&png)),
            saved_path: saved,
        });
    }
    let directory = fallback_dir.ok_or_else(|| "No screenshot directory configured.".to_string())?;
    let kind = if device.is_some_and(|d| d.platform == DevicePlatform::Android) { "emulator" } else { "simulator" };
    let file = write_private_capture(directory, kind, now, &png)?;
    summary.insert("path".to_string(), json!(file.to_string_lossy()));
    summary.insert("note".to_string(), json!("This model cannot view images; the screenshot was saved to path."));
    Ok(DeviceToolOutput { text: Value::Object(summary).to_string(), image_base64: None, saved_path: Some(file) })
}

/// Writes a new owner-only `<kind>-<date><time>.png` in `directory`, never over an earlier capture.
fn write_private_capture(directory: &Path, kind: &str, now: LocalTimestamp, png: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let mut stamp = [now.month, now.day, now.hour, now.minute, now.second]
        .iter()
        .fold(u64::try_from(now.year).unwrap_or_default(), |stamp, field| stamp * 100 + u64::from(*field))
        * 1000;
    loop {
        let file = directory.join(format!("{kind}-{stamp}.png"));
        match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file) {
            Ok(mut handle) => {
                handle.write_all(png).map_err(|e| e.to_string())?;
                return Ok(file);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => stamp += 1,
            Err(error) => return Err(error.to_string()),
        }
    }
}
