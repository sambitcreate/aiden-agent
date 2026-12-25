//! Aiden's pinned Linux arm64 `cua-driver` in a Bot computer: copying it into the base, checking it
//! there, running it as a `systemd --user` service in the desktop session, and the probe that says
//! it works (`guest-driver-install.ts` and `guest-driver-readiness.ts` in `main/services/bot-computers`).
//!
//! Nothing is downloaded in the guest. The service runs only while its "enabled" file exists, so
//! signing in by hand can stop it without a password.

use aiden_computer_use::binary::CUA_DRIVER_LINUX_ARM64_PIN;
use aiden_computer_use::contract::{CUA_DRIVER_TOOL_SCHEMA, CUA_DRIVER_VERSION, build_cua_driver_environment};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::LazyLock;

use crate::bounded_process::CancelToken;
use crate::ssh::quote_remote_arg;
use crate::types::{BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult};

pub const GUEST_DRIVER_SERVICE: &str = "cua-driver.service";
pub const GUEST_DRIVER_SUPPORT_DIR: &str = ".local/share/aiden";
pub const GUEST_DRIVER_BINARY: &str = ".local/share/aiden/cua-driver/cua-driver";
pub const GUEST_DRIVER_NOTICE: &str = ".local/share/aiden/cua-driver/LICENSE.cua-driver.md";
pub const GUEST_DRIVER_SOCKET: &str = ".local/share/aiden/cua-driver.sock";
pub const GUEST_DRIVER_PID_FILE: &str = ".local/share/aiden/cua-driver.pid";
pub const GUEST_DRIVER_ENABLED_FILE: &str = ".local/share/aiden/cua-driver.enabled";
pub const GUEST_DRIVER_UNIT: &str = ".config/systemd/user/cua-driver.service";
pub const GUEST_DRIVER_STAGING: &str = ".aiden-cua-driver.partial";

const LOCATE_MARKER: &str = "aiden-guest-driver";

/// Guest user home and uid (`GuestDriverLocation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestDriverLocation {
    pub home: String,
    pub uid: u32,
}

/// Pinned driver metadata (`GuestDriverPin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestDriverPin<'a> {
    pub version: &'a str,
    pub binary_sha256: &'a str,
}

pub const LINUX_GUEST_DRIVER_PIN: GuestDriverPin<'static> = GuestDriverPin {
    version: CUA_DRIVER_LINUX_ARM64_PIN.version,
    binary_sha256: CUA_DRIVER_LINUX_ARM64_PIN.binary_sha256,
};

/// Install step identifier (`GuestDriverInstallStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestDriverInstallStep {
    Locate,
    Copy,
    Verify,
    Notice,
    Agent,
    WaitForSocket,
}

impl GuestDriverInstallStep {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Locate => "locate",
            Self::Copy => "copy",
            Self::Verify => "verify",
            Self::Notice => "notice",
            Self::Agent => "agent",
            Self::WaitForSocket => "wait_for_socket",
        }
    }
}

/// Guest permissions reported by `check_permissions` (`GuestDriverPermissions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestDriverPermissions {
    pub accessibility: bool,
    pub screen_recording: bool,
}

/// Reason a readiness probe failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestDriverProbeFailure {
    Permissions,
    WrongVersion,
    NoApps,
    NoCapture,
}

/// Result of [`probe_guest_driver`] (`GuestDriverProbe`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestDriverProbe {
    pub ready: bool,
    pub permissions: GuestDriverPermissions,
    pub reason: Option<GuestDriverProbeFailure>,
}

fn absolute(loc: &GuestDriverLocation, rel: &str) -> String {
    format!("{}/{rel}", loc.home)
}

/// How a guest script reaches the desktop user's own service manager over ssh.
fn user_bus(uid: &str) -> String {
    format!(r#"XDG_RUNTIME_DIR="/run/user/{uid}" DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/{uid}/bus""#)
}

/// The driver's environment (`guestDriverEnvironment`): no telemetry or update checks, and the
/// desktop session's display, cookie and bus.
pub fn guest_driver_environment(loc: &GuestDriverLocation) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> =
        build_cua_driver_environment(&std::collections::HashMap::new(), None).into_iter().collect();
    env.remove("CUA_DRIVER_HOST_BUNDLE_ID");
    env.extend(
        [
            ("CUA_DRIVER_RS_PERMISSIONS_GATE", "0".to_owned()),
            ("DISPLAY", ":0".to_owned()),
            ("XAUTHORITY", format!("{}/.Xauthority", loc.home)),
            ("XDG_RUNTIME_DIR", format!("/run/user/{}", loc.uid)),
            ("DBUS_SESSION_BUS_ADDRESS", format!("unix:path=/run/user/{}/bus", loc.uid)),
        ]
        .map(|(key, value)| (key.to_owned(), value)),
    );
    env
}

/// `cua-driver serve` arguments (`guestDriverDaemonArguments`).
pub fn guest_driver_daemon_arguments(loc: &GuestDriverLocation) -> Vec<String> {
    vec![
        absolute(loc, GUEST_DRIVER_BINARY),
        "serve".to_owned(),
        "--socket".to_owned(),
        absolute(loc, GUEST_DRIVER_SOCKET),
        "--pid-file".to_owned(),
        absolute(loc, GUEST_DRIVER_PID_FILE),
        "--no-overlay".to_owned(),
        "--no-permissions-gate".to_owned(),
    ]
}

/// The service that runs the driver with the desktop session (`guestDriverSystemdUnit`).
pub fn guest_driver_systemd_unit(loc: &GuestDriverLocation) -> String {
    let environment = [("HOME".to_owned(), loc.home.clone())]
        .into_iter()
        .chain(guest_driver_environment(loc))
        .map(|(key, value)| {
            format!("Environment=\"{}\"\n", format!("{key}={value}").replace('\\', r"\\").replace('"', "\\\""))
        })
        .collect::<String>();
    format!(
        "[Unit]
Description=Aiden Bot Computer Cua Driver
After=graphical-session.target
ConditionPathExists={enabled}

[Service]
Type=simple
WorkingDirectory={home}
{environment}ExecStart={command}
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
",
        enabled = absolute(loc, GUEST_DRIVER_ENABLED_FILE),
        home = loc.home,
        command = guest_driver_daemon_arguments(loc).join(" "),
    )
}

/// Guest script to locate home and uid (`guestDriverLocateScript`).
pub fn guest_driver_locate_script() -> String {
    [
        r#"h="$HOME""#.to_owned(),
        r#"case "$h" in /home/*) ;; *) exit 65 ;; esac"#.to_owned(),
        format!(
            r#"umask 022 && /bin/mkdir -p "$h/{GUEST_DRIVER_SUPPORT_DIR}/cua-driver" "$h/.config/systemd/user" || exit 66"#
        ),
        format!(r#"printf '{LOCATE_MARKER} %s %s\n' "$(/usr/bin/id -u)" "$h""#),
    ]
    .join("\n")
}

static LOCATE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^{LOCATE_MARKER} ([0-9]{{1,7}}) (/home/[A-Za-z0-9._-]{{1,64}})$")).expect("locate regex")
});
static SHA256_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").expect("sha256 regex"));

/// Parse output of [`guest_driver_locate_script`] (`parseGuestDriverLocation`).
pub fn parse_guest_driver_location(stdout: &str) -> Result<GuestDriverLocation, BotComputerError> {
    let unexpected = || {
        BotComputerError::new(BotComputerErrorCode::StartFailed, "The base computer reported an unexpected user home.")
    };
    let line = stdout.lines().find(|l| l.starts_with(&format!("{LOCATE_MARKER} ")));
    let caps = line.and_then(|l| LOCATE_RE.captures(l)).ok_or_else(unexpected)?;
    let uid: u32 = caps[1].parse().map_err(|_| unexpected())?;
    if matches!(&caps[2], "/home/." | "/home/..") {
        return Err(unexpected());
    }
    Ok(GuestDriverLocation { uid, home: caps[2].to_owned() })
}

pub fn guest_driver_copy_script() -> String {
    format!(r#"umask 077 && /bin/cat > "$HOME/{GUEST_DRIVER_STAGING}""#)
}

pub fn guest_driver_notice_script() -> String {
    format!(r#"umask 022 && /bin/cat > "$HOME/{GUEST_DRIVER_NOTICE}""#)
}

pub fn guest_driver_verify_script(pin: &GuestDriverPin<'_>) -> Result<String, BotComputerError> {
    if !SHA256_RE.is_match(pin.binary_sha256) {
        return Err(BotComputerError::new(BotComputerErrorCode::Invalid, "The driver pin is malformed."));
    }
    Ok([
        format!(r#"f="$HOME/{GUEST_DRIVER_STAGING}""#),
        format!(r#"d="$HOME/{GUEST_DRIVER_BINARY}""#),
        r#"sum=$(/usr/bin/sha256sum "$f" | /usr/bin/awk '{print $1}')"#.to_owned(),
        format!(r#"[ "$sum" = {} ] || {{ /bin/rm -f "$f"; exit 70; }}"#, quote_remote_arg(pin.binary_sha256)),
        r#"/bin/chmod 755 "$f" && /bin/mv -f "$f" "$d" || exit 72"#.to_owned(),
    ]
    .join("\n"))
}

/// Takes the unit on stdin, then enables and (re)starts it.
pub fn guest_driver_agent_script(loc: &GuestDriverLocation) -> String {
    let bus = user_bus(&loc.uid.to_string());
    [
        format!("u={}", quote_remote_arg(&absolute(loc, GUEST_DRIVER_UNIT))),
        r#"umask 022 && /bin/cat > "$u.partial" || exit 73"#.to_owned(),
        r#"/bin/mv -f "$u.partial" "$u" || exit 74"#.to_owned(),
        format!("/usr/bin/touch {} || exit 74", quote_remote_arg(&absolute(loc, GUEST_DRIVER_ENABLED_FILE))),
        format!("{bus} /usr/bin/systemctl --user daemon-reload || exit 75"),
        format!("{bus} /usr/bin/systemctl --user enable {GUEST_DRIVER_SERVICE} || exit 75"),
        format!("{bus} /usr/bin/systemctl --user restart {GUEST_DRIVER_SERVICE} || exit 75"),
    ]
    .join("\n")
}

pub fn guest_driver_wait_script(loc: &GuestDriverLocation, seconds: u32) -> String {
    let tries = (seconds.saturating_mul(4)).max(1);
    [
        format!("s={}", quote_remote_arg(&absolute(loc, GUEST_DRIVER_SOCKET))),
        format!(r#"i=0; while [ ! -S "$s" ] && [ "$i" -lt {tries} ]; do /bin/sleep 0.25; i=$((i+1)); done"#),
        r#"[ -S "$s" ] || exit 69"#.to_owned(),
    ]
    .join("\n")
}

pub fn guest_driver_restart_script(loc: &GuestDriverLocation) -> String {
    let bus = user_bus(&loc.uid.to_string());
    format!("{bus} /usr/bin/systemctl --user restart {GUEST_DRIVER_SERVICE} || exit 75")
}

/// Stops the driver while the person signs in, without a password (`guestDriverSuspendScript`).
pub fn guest_driver_suspend_script() -> String {
    [
        format!(r#"/bin/rm -f "$HOME/{GUEST_DRIVER_ENABLED_FILE}""#),
        "u=$(/usr/bin/id -u)".to_owned(),
        format!("{} /usr/bin/systemctl --user stop {GUEST_DRIVER_SERVICE} >/dev/null 2>&1 || true", user_bus("$u")),
        r#"/usr/bin/pkill -KILL -u "$u" -x cua-driver >/dev/null 2>&1 || true"#.to_owned(),
        format!(r#"/bin/rm -f "$HOME/{GUEST_DRIVER_SOCKET}""#),
        "exit 0".to_owned(),
    ]
    .join("\n")
}

/// The bridge's side in the guest: starts the driver again if a sign-in stopped it, waits for its
/// socket, then speaks MCP on stdio (`guestDriverBridgeScript`).
pub fn guest_driver_bridge_script(loc: &GuestDriverLocation, wait_seconds: u32) -> String {
    let env: Vec<String> =
        guest_driver_environment(loc).into_iter().map(|(k, v)| format!("{k}={}", quote_remote_arg(&v))).collect();
    let exec_line = [
        "exec /usr/bin/env -i".to_owned(),
        format!("HOME={}", quote_remote_arg(&loc.home)),
        env.join(" "),
        quote_remote_arg(&absolute(loc, GUEST_DRIVER_BINARY)),
        "mcp --embedded --socket".to_owned(),
        quote_remote_arg(&absolute(loc, GUEST_DRIVER_SOCKET)),
    ]
    .join(" ");
    [
        format!("e={}", quote_remote_arg(&absolute(loc, GUEST_DRIVER_ENABLED_FILE))),
        r#"[ -e "$e" ] || /usr/bin/touch "$e" || exit 68"#.to_owned(),
        format!(
            "if [ ! -S {} ]; then {} /usr/bin/systemctl --user start {GUEST_DRIVER_SERVICE} >/dev/null 2>&1 || true; fi",
            quote_remote_arg(&absolute(loc, GUEST_DRIVER_SOCKET)),
            user_bus(&loc.uid.to_string())
        ),
        guest_driver_wait_script(loc, wait_seconds),
        exec_line,
    ]
    .join("\n")
}

/// Guest SSH call for [`install_guest_driver`].
#[async_trait]
pub trait GuestDriverInstallContext: Send + Sync {
    async fn guest_ssh(
        &self,
        command: &str,
        stdin: Option<&str>,
        stdin_file: Option<&str>,
        timeout_ms: u64,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError>;
    fn driver_path(&self) -> &str;
    fn notice_path(&self) -> Option<&str> {
        None
    }
    fn pin(&self) -> GuestDriverPin<'_>;
    fn cancel(&self) -> Option<&CancelToken> {
        None
    }
}

fn check_install_step(
    step: GuestDriverInstallStep,
    res: &BotComputerGuestCommandResult,
) -> Result<(), BotComputerError> {
    if res.exit_code == Some(0) && !res.timed_out {
        return Ok(());
    }
    let reason = match res.exit_code {
        Some(70) => "the copied helper didn't match Aiden's pinned release".to_owned(),
        Some(69) => "the helper didn't start".to_owned(),
        _ if res.timed_out => "it timed out".to_owned(),
        other => format!("exit {}", other.map_or_else(|| "null".to_owned(), |c| c.to_string())),
    };
    Err(BotComputerError::new(
        BotComputerErrorCode::StartFailed,
        format!("Installing Aiden's helper in the base computer failed at \"{}\" ({reason}).", step.as_str()),
    ))
}

/// Copy, verify, and load the guest driver (`installGuestDriver`).
pub async fn install_guest_driver(
    ctx: &dyn GuestDriverInstallContext,
    mut on_step: Option<&mut (dyn FnMut(GuestDriverInstallStep) + Send)>,
) -> Result<GuestDriverLocation, BotComputerError> {
    let mut step = |id: GuestDriverInstallStep| -> Result<(), BotComputerError> {
        if ctx.cancel().is_some_and(CancelToken::is_cancelled) {
            return Err(BotComputerError::new(
                BotComputerErrorCode::Cancelled,
                "Setting up Bot computers was cancelled.",
            ));
        }
        if let Some(cb) = on_step.as_deref_mut() {
            cb(id);
        }
        Ok(())
    };

    step(GuestDriverInstallStep::Locate)?;
    let located = ctx.guest_ssh(&guest_driver_locate_script(), None, None, 30_000).await?;
    check_install_step(GuestDriverInstallStep::Locate, &located)?;
    let loc = parse_guest_driver_location(&located.stdout)?;

    step(GuestDriverInstallStep::Copy)?;
    let copied = ctx.guest_ssh(&guest_driver_copy_script(), None, Some(ctx.driver_path()), 300_000).await?;
    check_install_step(GuestDriverInstallStep::Copy, &copied)?;

    step(GuestDriverInstallStep::Verify)?;
    let verified = ctx.guest_ssh(&guest_driver_verify_script(&ctx.pin())?, None, None, 120_000).await?;
    check_install_step(GuestDriverInstallStep::Verify, &verified)?;

    if let Some(notice) = ctx.notice_path() {
        step(GuestDriverInstallStep::Notice)?;
        let res = ctx.guest_ssh(&guest_driver_notice_script(), None, Some(notice), 30_000).await?;
        check_install_step(GuestDriverInstallStep::Notice, &res)?;
    }

    step(GuestDriverInstallStep::Agent)?;
    let agent_stdin = guest_driver_systemd_unit(&loc);
    let agent = ctx.guest_ssh(&guest_driver_agent_script(&loc), Some(&agent_stdin), None, 60_000).await?;
    check_install_step(GuestDriverInstallStep::Agent, &agent)?;

    step(GuestDriverInstallStep::WaitForSocket)?;
    let waited = ctx.guest_ssh(&guest_driver_wait_script(&loc, 30), None, None, 45_000).await?;
    check_install_step(GuestDriverInstallStep::WaitForSocket, &waited)?;

    Ok(loc)
}

/// Whether a recorded guest driver version matches the pinned driver (`guestDriverReady`).
pub fn guest_driver_ready(version: Option<&str>) -> bool {
    version == Some(CUA_DRIVER_VERSION)
}

/// Minimal tool-call session trait for [`guest_driver_permissions`] & [`probe_guest_driver`].
#[async_trait]
pub trait GuestDriverToolCaller: Send + Sync {
    async fn call_tool(&self, name: &str, args: Value) -> Result<Value, String>;

    /// Cancel-aware tool call (the `signal` of TS `guestDriverPermissions` / `probeGuestDriver`).
    /// A session that can abort an in-flight call when `cancel` fires overrides this.
    async fn call_tool_cancel(&self, name: &str, args: Value, cancel: Option<&CancelToken>) -> Result<Value, String> {
        let _ = cancel;
        self.call_tool(name, args).await
    }
}

fn structured(val: &Value) -> Option<&serde_json::Map<String, Value>> {
    if val.get("isError").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    val.get("structuredContent")?.as_object()
}

fn has_image(val: &Value) -> bool {
    if val.get("isError").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    val.get("content").and_then(Value::as_array).is_some_and(|arr| {
        arr.iter().any(|b| {
            b.get("type").and_then(Value::as_str) == Some("image")
                && b.get("data").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
        })
    })
}

/// Query guest driver permissions without cancellation (`guestDriverPermissions`).
pub async fn guest_driver_permissions(
    session: &dyn GuestDriverToolCaller,
    prompt: bool,
) -> Result<GuestDriverPermissions, String> {
    guest_driver_permissions_cancel(session, prompt, None).await
}

/// Query guest driver permissions, abandoning the call when `cancel` fires.
pub async fn guest_driver_permissions_cancel(
    session: &dyn GuestDriverToolCaller,
    prompt: bool,
    cancel: Option<&CancelToken>,
) -> Result<GuestDriverPermissions, String> {
    let raw = session.call_tool_cancel("check_permissions", serde_json::json!({ "prompt": prompt }), cancel).await?;
    let report = structured(&raw);
    // On Linux the driver reports whether it can reach the display and the accessibility bus.
    let reaches = |key: &str| report.and_then(|m| m.get(key)).and_then(Value::as_bool);
    if reaches("x11").is_some() || reaches("atspi").is_some() {
        let x11 = reaches("x11") == Some(true);
        return Ok(GuestDriverPermissions {
            accessibility: x11 && reaches("atspi") == Some(true),
            screen_recording: x11,
        });
    }
    let accessibility = report.and_then(|m| m.get("accessibility")).and_then(Value::as_bool) == Some(true);
    let sr = report.and_then(|m| m.get("screen_recording")).and_then(Value::as_bool) == Some(true)
        && report.and_then(|m| m.get("screen_recording_capturable")).and_then(Value::as_bool) != Some(false);
    Ok(GuestDriverPermissions { accessibility, screen_recording: sr })
}

/// Run the full readiness probe without cancellation (`probeGuestDriver`).
pub async fn probe_guest_driver(session: &dyn GuestDriverToolCaller) -> Result<GuestDriverProbe, String> {
    probe_guest_driver_cancel(session, None).await
}

/// Run the full readiness probe, abandoning every call when `cancel` fires.
pub async fn probe_guest_driver_cancel(
    session: &dyn GuestDriverToolCaller,
    cancel: Option<&CancelToken>,
) -> Result<GuestDriverProbe, String> {
    let permissions = guest_driver_permissions_cancel(session, false, cancel).await?;
    let health_raw = session.call_tool_cancel("health_report", serde_json::json!({}), cancel).await?;
    let health = structured(&health_raw);
    let version_ok = health.and_then(|m| m.get("driver_version")).and_then(Value::as_str) == Some(CUA_DRIVER_VERSION);
    let schema_ok =
        health.and_then(|m| m.get("schema_version")).and_then(Value::as_str) == Some(CUA_DRIVER_TOOL_SCHEMA);
    if !version_ok || !schema_ok {
        return Ok(GuestDriverProbe { ready: false, permissions, reason: Some(GuestDriverProbeFailure::WrongVersion) });
    }
    if !permissions.accessibility || !permissions.screen_recording {
        return Ok(GuestDriverProbe { ready: false, permissions, reason: Some(GuestDriverProbeFailure::Permissions) });
    }
    let apps_raw = session.call_tool_cancel("list_apps", serde_json::json!({}), cancel).await?;
    let has_apps =
        structured(&apps_raw).and_then(|m| m.get("apps")).and_then(Value::as_array).is_some_and(|a| !a.is_empty());
    if !has_apps {
        return Ok(GuestDriverProbe { ready: false, permissions, reason: Some(GuestDriverProbeFailure::NoApps) });
    }
    let windows_raw =
        session.call_tool_cancel("list_windows", serde_json::json!({ "on_screen_only": true }), cancel).await?;
    let windows =
        structured(&windows_raw).and_then(|m| m.get("windows")).and_then(Value::as_array).cloned().unwrap_or_default();
    for win in windows.into_iter().take(5) {
        let Some(pid) = win.get("pid").and_then(Value::as_i64) else {
            continue;
        };
        let Some(window_id) = win.get("window_id").and_then(Value::as_i64) else {
            continue;
        };
        if let Ok(state) = session
            .call_tool_cancel(
                "get_window_state",
                serde_json::json!({
                    "pid": pid,
                    "window_id": window_id,
                    "include_accessibility_tree": false,
                    "include_screenshot": true,
                    "tree_format": "markdown"
                }),
                cancel,
            )
            .await
            && has_image(&state)
        {
            return Ok(GuestDriverProbe { ready: true, permissions, reason: None });
        }
    }
    Ok(GuestDriverProbe { ready: false, permissions, reason: Some(GuestDriverProbeFailure::NoCapture) })
}
