//! port-of: main/services/bot-computers/guest-driver-install.test.ts
//! The Linux arm64 `cua-driver` in a Bot computer: installing it, its service, its bridge, and what
//! counts as working. The guest's scripts run here in a real `/bin/sh` with their own home. Takes the
//! place of `guest_driver_install.rs`.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::guest_driver::guest_driver_ssh_bridge;
use aiden_bot_computers::guest_driver_install::{
    GUEST_DRIVER_BINARY, GUEST_DRIVER_ENABLED_FILE, GUEST_DRIVER_NOTICE, GUEST_DRIVER_SERVICE, GUEST_DRIVER_SOCKET,
    GUEST_DRIVER_STAGING, GUEST_DRIVER_UNIT, GuestDriverInstallContext, GuestDriverInstallStep, GuestDriverLocation,
    GuestDriverPermissions, GuestDriverPin, GuestDriverProbe, GuestDriverProbeFailure, GuestDriverToolCaller,
    LINUX_GUEST_DRIVER_PIN, guest_driver_bridge_script, guest_driver_restart_script, guest_driver_suspend_script,
    guest_driver_systemd_unit, guest_driver_verify_script, guest_driver_wait_script, install_guest_driver,
    parse_guest_driver_location, probe_guest_driver,
};
use aiden_bot_computers::ssh::{GuestSshTarget, guest_ssh_paths};
use aiden_bot_computers::types::{BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult};
use aiden_computer_use::contract::{CUA_DRIVER_TOOL_SCHEMA, CUA_DRIVER_VERSION};
use async_trait::async_trait;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

const DRIVER: &str = "/Applications/Aiden Agent.app/Contents/Resources/bot-computers/cua-driver-linux-arm64/cua-driver";
const NOTICE: &str =
    "/Applications/Aiden Agent.app/Contents/Helpers/CuaDriver.app/Contents/Resources/LICENSE.cua-driver.md";

fn location() -> GuestDriverLocation {
    GuestDriverLocation { home: "/home/aiden".to_owned(), uid: 1000 }
}

fn exit(code: i32, stdout: &str) -> BotComputerGuestCommandResult {
    BotComputerGuestCommandResult {
        exit_code: Some(code),
        stdout: stdout.to_owned(),
        stderr: String::new(),
        truncated: false,
        timed_out: false,
    }
}

/// A guest home with the driver's folders. Short, like a real one: a Unix socket's path holds about
/// a hundred bytes.
fn guest_home() -> TempDir {
    let home = tempfile::Builder::new().prefix("agd-").tempdir_in("/tmp").unwrap();
    for file in [GUEST_DRIVER_BINARY, GUEST_DRIVER_UNIT] {
        std::fs::create_dir_all(home.path().join(file).parent().unwrap()).unwrap();
    }
    home
}

/// Runs a guest script here. Two of a Linux guest's commands are swapped: a Mac may have no
/// `sha256sum` there, and `pkill` would end a driver that really runs on this machine.
fn sh(script: &str, home: &Path, stdin: &str) -> Output {
    let script = script
        .replace("/usr/bin/sha256sum", "/usr/bin/shasum -a 256")
        .replace("/usr/bin/pkill", "/usr/bin/true")
        .replace("/usr/bin/systemctl", "/usr/bin/true");
    let mut child = Command::new("/bin/sh")
        .args(["-c", &script])
        .env_clear()
        .envs([("PATH", "/usr/bin:/bin"), ("AIDEN_SECRET", "provider-key")])
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

#[derive(Debug, Clone)]
struct Call {
    command: String,
    stdin: Option<String>,
    stdin_file: Option<String>,
}

/// Says where its home is, then answers call `n` with `answer(n)`.
struct Guest<F> {
    calls: Mutex<Vec<Call>>,
    answer: F,
    cancel: CancelToken,
}

impl<F: Fn(usize) -> i32 + Send + Sync> Guest<F> {
    fn new(answer: F) -> Self {
        Self { calls: Mutex::default(), answer, cancel: CancelToken::new() }
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl<F: Fn(usize) -> i32 + Send + Sync> GuestDriverInstallContext for Guest<F> {
    async fn guest_ssh(
        &self,
        command: &str,
        stdin: Option<&str>,
        stdin_file: Option<&str>,
        _timeout_ms: u64,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        let index = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(Call {
                command: command.to_owned(),
                stdin: stdin.map(str::to_owned),
                stdin_file: stdin_file.map(str::to_owned),
            });
            calls.len() - 1
        };
        if index == 0 {
            return Ok(exit(0, "noise\naiden-guest-driver 1000 /home/aiden\n"));
        }
        Ok(exit((self.answer)(index), ""))
    }

    fn driver_path(&self) -> &str {
        DRIVER
    }

    fn notice_path(&self) -> Option<&str> {
        Some(NOTICE)
    }

    fn pin(&self) -> GuestDriverPin<'_> {
        LINUX_GUEST_DRIVER_PIN
    }

    fn cancel(&self) -> Option<&CancelToken> {
        Some(&self.cancel)
    }
}

/// ts: install locates /home, streams the vendored Linux arm64 binary, verifies via sha256sum, and installs a systemd user unit
#[tokio::test]
async fn install_copies_the_vendored_driver_checks_it_and_starts_its_service() {
    let guest = Guest::new(|_| 0);
    let mut steps = Vec::new();
    let mut on_step = |step: GuestDriverInstallStep| steps.push(step.as_str());
    assert_eq!(install_guest_driver(&guest, Some(&mut on_step)).await.unwrap(), location());
    assert_eq!(steps, ["locate", "copy", "verify", "notice", "agent", "wait_for_socket"]);

    let calls = guest.calls();
    assert_eq!(calls[1].stdin_file.as_deref(), Some(DRIVER));
    assert!(calls[2].command.contains("/usr/bin/sha256sum"), "{}", calls[2].command);
    assert!(!calls[2].command.contains("codesign"));

    assert_eq!(calls[3].stdin_file.as_deref(), Some(NOTICE));
    let home = guest_home();
    let noted = sh(&calls[3].command, home.path(), "MIT License\n");
    assert!(noted.status.success(), "{noted:?}");
    assert_eq!(std::fs::read_to_string(home.path().join(GUEST_DRIVER_NOTICE)).unwrap(), "MIT License\n");

    let service = &calls[4];
    assert_eq!(service.stdin.as_deref(), Some(guest_driver_systemd_unit(&location()).as_str()));
    for command in [
        "daemon-reload".to_owned(),
        format!("enable {GUEST_DRIVER_SERVICE}"),
        format!("restart {GUEST_DRIVER_SERVICE}"),
    ] {
        assert!(service.command.contains(&format!("systemctl --user {command}")), "{command}");
    }
}

/// ts: a failed guest check stops the install before notice or systemd unit, and cancellation stops before the next step
#[tokio::test]
async fn a_driver_that_isnt_the_pinned_one_stops_the_install() {
    let refused = Guest::new(|index| if index == 2 { 70 } else { 0 });
    let error = install_guest_driver(&refused, None).await.unwrap_err();
    assert_eq!(error.code, BotComputerErrorCode::StartFailed);
    assert!(error.message.contains("didn't match Aiden's pinned release"), "{}", error.message);
    assert_eq!(refused.calls().len(), 3, "neither the notice nor the service follows");
}

/// rust-only: a case main had until v0.75.0, "a cancelled install stops before its next step"
#[tokio::test]
async fn a_cancelled_install_stops_before_its_next_step() {
    let cancel = CancelToken::new();
    let mut cancelled = Guest::new({
        let cancel = cancel.clone();
        move |_| {
            cancel.cancel();
            0
        }
    });
    cancelled.cancel = cancel;
    let error = install_guest_driver(&cancelled, None).await.unwrap_err();
    assert_eq!(error.code, BotComputerErrorCode::Cancelled);
    assert_eq!(cancelled.calls().len(), 2, "the step that ran is the last");
}

/// ts: guest location accepts plain homes under /home and rejects /Users, /root, or traversal
#[test]
fn only_a_plain_home_under_home_is_a_guest_location() {
    assert_eq!(parse_guest_driver_location("aiden-guest-driver 1000 /home/aiden\n").unwrap(), location());
    assert_eq!(
        parse_guest_driver_location("aiden-guest-driver 1001 /home/ada.lovelace\n").unwrap(),
        GuestDriverLocation { uid: 1001, home: "/home/ada.lovelace".to_owned() }
    );
    for output in [
        "aiden-guest-driver 501 /Users/aiden",
        "aiden-guest-driver 0 /root",
        "aiden-guest-driver 1000 /home/..",
        "aiden-guest-driver 1000 /home/.",
        "aiden-guest-driver 1000 /home/a b",
        "",
    ] {
        assert!(parse_guest_driver_location(output).is_err(), "{output}");
    }
}

/// ts: systemd user unit uses absolute paths, DISPLAY=:0, bus env, and keeps telemetry off
#[test]
fn the_service_runs_on_the_desktop_session_from_absolute_paths_without_telemetry() {
    let unit = guest_driver_systemd_unit(&location());
    let support = "/home/aiden/.local/share/aiden";
    let start = format!(
        "ExecStart={support}/cua-driver/cua-driver serve --socket {support}/cua-driver.sock --pid-file {support}/cua-driver.pid --no-overlay --no-permissions-gate"
    );
    let enabled = format!("ConditionPathExists={support}/cua-driver.enabled");
    for line in [
        enabled.as_str(),
        "After=graphical-session.target",
        "WorkingDirectory=/home/aiden",
        r#"Environment="HOME=/home/aiden""#,
        r#"Environment="DISPLAY=:0""#,
        r#"Environment="XAUTHORITY=/home/aiden/.Xauthority""#,
        r#"Environment="XDG_RUNTIME_DIR=/run/user/1000""#,
        r#"Environment="DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus""#,
        r#"Environment="CUA_DRIVER_RS_TELEMETRY_ENABLED=0""#,
        r#"Environment="CUA_DRIVER_DISABLE_RUN_SCRIPT=1""#,
        r#"Environment="DO_NOT_TRACK=1""#,
        start.as_str(),
    ] {
        assert!(unit.lines().any(|found| found == line), "{line} missing:\n{unit}");
    }
    assert!(!unit.contains('~'));
    let restart = format!("systemctl --user restart {GUEST_DRIVER_SERVICE}");
    assert!(guest_driver_restart_script(&location()).contains(&restart));
}

/// ts: verify script rejects mismatched SHA-256 and places matching binary without codesign
#[test]
fn a_copy_is_placed_only_when_its_hash_is_the_pinned_one() {
    let home = guest_home();
    let (staging, binary) = (home.path().join(GUEST_DRIVER_STAGING), home.path().join(GUEST_DRIVER_BINARY));
    std::fs::write(&staging, "wrong bytes").unwrap();
    let rejected = sh(&guest_driver_verify_script(&LINUX_GUEST_DRIVER_PIN).unwrap(), home.path(), "");
    assert_eq!(rejected.status.code(), Some(70), "{rejected:?}");
    assert!(!staging.exists() && !binary.exists());

    let bytes = "#!/bin/sh\necho ok\n";
    std::fs::write(&staging, bytes).unwrap();
    let sha256: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    let pin = GuestDriverPin { binary_sha256: &sha256, ..LINUX_GUEST_DRIVER_PIN };
    let accepted = sh(&guest_driver_verify_script(&pin).unwrap(), home.path(), "");
    assert!(accepted.status.success(), "{accepted:?}");
    assert!(!staging.exists());
    assert_eq!(std::fs::read_to_string(&binary).unwrap(), bytes);
    assert_eq!(std::fs::metadata(&binary).unwrap().permissions().mode() & 0o777, 0o755);

    let malformed = GuestDriverPin { binary_sha256: "abc'; id", ..LINUX_GUEST_DRIVER_PIN };
    assert!(guest_driver_verify_script(&malformed).is_err());
}

/// ts: bridge, wait, and suspend manage the enabled file, clean environment, and dead socket
#[test]
fn the_bridge_runs_the_driver_with_a_clean_environment_until_a_sign_in_stops_it() {
    let home = guest_home();
    let location = GuestDriverLocation { home: home.path().to_str().unwrap().to_owned(), uid: 1000 };
    let binary = home.path().join(GUEST_DRIVER_BINARY);
    std::fs::write(&binary, "#!/bin/sh\nprintf \"ARGS %s\\n\" \"$*\"\n/usr/bin/env\n").unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (socket, enabled) = (home.path().join(GUEST_DRIVER_SOCKET), home.path().join(GUEST_DRIVER_ENABLED_FILE));
    let server = UnixListener::bind(&socket).unwrap();

    let waited = sh(&guest_driver_wait_script(&location, 1), home.path(), "");
    assert!(waited.status.success(), "{waited:?}");
    let bridged = sh(&guest_driver_bridge_script(&location, 1), home.path(), "");
    assert!(bridged.status.success(), "{bridged:?}");
    let printed = String::from_utf8(bridged.stdout).unwrap();
    for line in [
        format!("ARGS mcp --embedded --socket {}", socket.display()),
        "DISPLAY=:0".to_owned(),
        format!("XAUTHORITY={}/.Xauthority", location.home),
        "CUA_DRIVER_RS_TELEMETRY_ENABLED=0".to_owned(),
    ] {
        assert!(printed.lines().any(|found| found == line), "{line} missing:\n{printed}");
    }
    assert!(!printed.contains("AIDEN_SECRET") && !printed.contains("provider-key"));
    assert!(enabled.exists());

    drop(server);
    let suspended = sh(&guest_driver_suspend_script(), home.path(), "");
    assert!(suspended.status.success(), "{suspended:?}");
    assert!(!enabled.exists() && !socket.exists());
    let after = sh(&guest_driver_bridge_script(&location, 1), home.path(), "");
    assert_eq!(after.status.code(), Some(69), "the bridge gives up without a driver: {after:?}");
}

/// A driver whose display and accessibility bus answer as told, and that otherwise works.
struct Driver {
    x11: bool,
    atspi: bool,
}

#[async_trait]
impl GuestDriverToolCaller for Driver {
    async fn call_tool(&self, name: &str, _args: Value) -> Result<Value, String> {
        Ok(match name {
            // Everything 0.84.1's Linux `check_permissions` reports. A Wayland session does not replace
            // X11, which is how the driver reaches the screen.
            "check_permissions" => json!({"structuredContent": {
                "x11": self.x11,
                "wayland": !self.x11,
                "wayland_enabled": false,
                "atspi": self.atspi,
                "dbus_session_bus_address": self.atspi.then_some("unix:path=/run/user/1000/bus"),
                "xsend_event": self.x11,
            }}),
            "health_report" => json!({"structuredContent": {
                "driver_version": CUA_DRIVER_VERSION, "schema_version": CUA_DRIVER_TOOL_SCHEMA
            }}),
            "list_apps" => json!({"structuredContent": {"apps": [{"name": "Chromium", "pid": 10}]}}),
            "list_windows" => json!({"structuredContent": {"windows": [{"pid": 10, "window_id": 99}]}}),
            "get_window_state" => json!({"content": [{"type": "image", "data": "aW1n"}]}),
            _ => json!({}),
        })
    }
}

/// main: Linux check_permissions x11 and atspi booleans map to readiness and veto when either is false
#[tokio::test]
async fn the_driver_needs_both_the_display_and_the_accessibility_bus() {
    let probe = |x11, atspi| async move { probe_guest_driver(&Driver { x11, atspi }).await.unwrap() };
    let reaches = |accessibility, screen_recording| GuestDriverPermissions { accessibility, screen_recording };
    let missing = Some(GuestDriverProbeFailure::Permissions);
    assert_eq!(
        probe(true, true).await,
        GuestDriverProbe { ready: true, permissions: reaches(true, true), reason: None }
    );
    assert_eq!(
        probe(true, false).await,
        GuestDriverProbe { ready: false, permissions: reaches(false, true), reason: missing }
    );
    assert_eq!(
        probe(false, true).await,
        GuestDriverProbe { ready: false, permissions: reaches(false, false), reason: missing },
        "without a display nothing works"
    );
}

/// main: the production bridge is Aiden's own ssh to the guest, starting systemd cua-driver and ending in the MCP proxy
#[test]
fn the_real_bridge_is_aidens_own_ssh_to_the_guest() {
    let target = GuestSshTarget { host: "192.168.64.8".to_owned(), user: "lume".to_owned() };
    let location = GuestDriverLocation { home: "/home/lume".to_owned(), uid: 1000 };
    let paths = guest_ssh_paths(Path::new("/tmp/bot-computers"));
    let bridge = guest_driver_ssh_bridge(&target, &location, &paths, BTreeMap::new(), None).unwrap();
    assert_eq!(bridge.command, "/usr/bin/ssh");
    let [.., separator, host, remote] = bridge.args.as_slice() else { panic!("{:?}", bridge.args) };
    assert_eq!((separator.as_str(), host.as_str()), ("--", "192.168.64.8"));
    for part in [
        format!("systemctl --user start {GUEST_DRIVER_SERVICE}"),
        format!("/home/lume/{GUEST_DRIVER_BINARY}"),
        "mcp --embedded --socket".to_owned(),
    ] {
        assert!(remote.contains(&part), "{part} missing: {remote}");
    }
}
