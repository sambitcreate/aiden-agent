//! port-of: main/services/bot-computers/guest-driver-install.test.ts
//! Parity tests for `main/services/bot-computers/guest-driver-install.test.ts`.

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::guest_driver_install::{
    GUEST_DRIVER_BINARY, GUEST_DRIVER_ENABLED_FILE, GUEST_DRIVER_LABEL, GUEST_DRIVER_NOTICE, GUEST_DRIVER_SOCKET,
    GuestDriverInstallContext, GuestDriverInstallStep, GuestDriverLocation, GuestDriverPin, guest_driver_bridge_script,
    guest_driver_launch_agent_plist, guest_driver_suspend_script, guest_driver_verify_script, install_guest_driver,
    parse_guest_driver_location,
};
use aiden_bot_computers::types::{BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult};
use async_trait::async_trait;
use std::sync::{Arc, Mutex};

struct FakeInstallCtx {
    calls: Arc<Mutex<Vec<(String, Option<String>, Option<String>)>>>,
    results: Arc<Mutex<Vec<BotComputerGuestCommandResult>>>,
    driver_path: String,
    notice_path: Option<String>,
    pin: GuestDriverPin,
    password: String,
    cancel: Option<CancelToken>,
}

impl FakeInstallCtx {
    fn ok(stdout: &str) -> BotComputerGuestCommandResult {
        BotComputerGuestCommandResult {
            exit_code: Some(0),
            stdout: stdout.to_owned(),
            stderr: String::new(),
            timed_out: false,
            truncated: false,
        }
    }

    fn exit(code: i32) -> BotComputerGuestCommandResult {
        BotComputerGuestCommandResult {
            exit_code: Some(code),
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
            truncated: false,
        }
    }

    fn new(results: Vec<BotComputerGuestCommandResult>) -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            results: Arc::new(Mutex::new(results)),
            driver_path: "/vendor/cua-driver".to_owned(),
            notice_path: None,
            pin: GuestDriverPin {
                version: "1.0.0".to_owned(),
                binary_sha256: "a".repeat(64),
                signing_requirement: "identifier \"cua-driver\"".to_owned(),
            },
            password: "secret-password".to_owned(),
            cancel: None,
        }
    }
}

#[async_trait]
impl GuestDriverInstallContext for FakeInstallCtx {
    async fn guest_ssh(
        &self,
        command: &str,
        stdin: Option<&str>,
        stdin_file: Option<&str>,
        _timeout_ms: u64,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        self.calls.lock().unwrap().push((command.to_owned(), stdin.map(str::to_owned), stdin_file.map(str::to_owned)));
        let mut results = self.results.lock().unwrap();
        if results.is_empty() { Ok(Self::ok("")) } else { Ok(results.remove(0)) }
    }
    fn driver_path(&self) -> &str {
        &self.driver_path
    }
    fn notice_path(&self) -> Option<&str> {
        self.notice_path.as_deref()
    }
    fn pin(&self) -> &GuestDriverPin {
        &self.pin
    }
    fn password(&self) -> &str {
        &self.password
    }
    fn cancel(&self) -> Option<&CancelToken> {
        self.cancel.as_ref()
    }
}

/// ts: install locates the guest home, streams the vendored file, verifies it there, then loads the agent
#[tokio::test]
async fn install_locates_streams_verifies_and_loads_agent() {
    let ctx = FakeInstallCtx::new(vec![
        FakeInstallCtx::ok("aiden-guest-driver 501 /Users/bot\n"),
        FakeInstallCtx::ok(""),
        FakeInstallCtx::ok(""),
        FakeInstallCtx::ok(""),
        FakeInstallCtx::ok(""),
    ]);
    let mut steps = Vec::new();
    let loc = install_guest_driver(&ctx, Some(&mut |s| steps.push(s))).await.unwrap();
    assert_eq!(loc, GuestDriverLocation { uid: 501, home: "/Users/bot".to_owned() });
    assert_eq!(
        steps,
        vec![
            GuestDriverInstallStep::Locate,
            GuestDriverInstallStep::Copy,
            GuestDriverInstallStep::Verify,
            GuestDriverInstallStep::Agent,
            GuestDriverInstallStep::WaitForSocket,
        ]
    );
    let calls = ctx.calls.lock().unwrap();
    assert_eq!(calls[1].2.as_deref(), Some("/vendor/cua-driver"));
    assert!(calls[3].1.as_deref().unwrap().contains(GUEST_DRIVER_LABEL));
}

/// ts: the driver's licence notice is copied beside it once the copy passed its checks
#[tokio::test]
async fn notice_copied_after_verify() {
    let mut ctx = FakeInstallCtx::new(vec![
        FakeInstallCtx::ok("aiden-guest-driver 501 /Users/bot\n"),
        FakeInstallCtx::ok(""),
        FakeInstallCtx::ok(""),
        FakeInstallCtx::ok(""),
        FakeInstallCtx::ok(""),
        FakeInstallCtx::ok(""),
    ]);
    ctx.notice_path = Some("/vendor/NOTICE.txt".to_owned());
    let mut steps = Vec::new();
    install_guest_driver(&ctx, Some(&mut |s| steps.push(s))).await.unwrap();
    assert_eq!(
        steps,
        vec![
            GuestDriverInstallStep::Locate,
            GuestDriverInstallStep::Copy,
            GuestDriverInstallStep::Verify,
            GuestDriverInstallStep::Notice,
            GuestDriverInstallStep::Agent,
            GuestDriverInstallStep::WaitForSocket,
        ]
    );
    let calls = ctx.calls.lock().unwrap();
    assert_eq!(calls[3].2.as_deref(), Some("/vendor/NOTICE.txt"));
    assert!(calls[3].0.contains(GUEST_DRIVER_NOTICE));
}

/// ts: a failed guest check stops the install and says which one
#[tokio::test]
async fn failed_guest_check_stops_and_reports_step() {
    let ctx = FakeInstallCtx::new(vec![
        FakeInstallCtx::ok("aiden-guest-driver 501 /Users/bot\n"),
        FakeInstallCtx::ok(""),
        FakeInstallCtx::exit(70),
    ]);
    let err = install_guest_driver(&ctx, None).await.unwrap_err();
    assert!(err.message.contains("verify"));
    assert!(err.message.contains("pinned release"));
    assert_eq!(ctx.calls.lock().unwrap().len(), 3);
}

/// ts: a cancelled install stops before its next step
#[tokio::test]
async fn cancelled_install_stops_before_next_step() {
    let cancel = CancelToken::new();
    cancel.cancel();
    let mut ctx = FakeInstallCtx::new(vec![]);
    ctx.cancel = Some(cancel);
    let err = install_guest_driver(&ctx, None).await.unwrap_err();
    assert_eq!(err.code, BotComputerErrorCode::Cancelled);
    assert!(ctx.calls.lock().unwrap().is_empty());
}

/// ts: the guest location must be a plain home under /Users
#[test]
fn guest_location_must_be_plain_home_under_users() {
    assert!(parse_guest_driver_location("aiden-guest-driver 501 /Users/bot\n").is_ok());
    assert!(parse_guest_driver_location("aiden-guest-driver 501 /tmp/bot\n").is_err());
    assert!(parse_guest_driver_location("aiden-guest-driver 501 /Users/bot/../root\n").is_err());
    assert!(parse_guest_driver_location("aiden-guest-driver 501 /Users/bot;id\n").is_err());
}

/// ts: the agent runs the daemon from absolute paths in the GUI session, kept alive only while enabled
#[test]
fn launch_agent_uses_absolute_paths_and_enabled_file() {
    let loc = GuestDriverLocation { uid: 501, home: "/Users/bot".to_owned() };
    let plist = guest_driver_launch_agent_plist(&loc);
    assert!(plist.contains(&format!("/Users/bot/{GUEST_DRIVER_BINARY}")));
    assert!(plist.contains(&format!("/Users/bot/{GUEST_DRIVER_SOCKET}")));
    assert!(plist.contains("<key>LimitLoadToSessionType</key>"));
    assert!(plist.contains("<string>Aqua</string>"));
    assert!(plist.contains("<key>PathState</key>"));
    assert!(plist.contains(&format!("/Users/bot/{GUEST_DRIVER_ENABLED_FILE}")));
}

/// ts: the guest deletes a copy whose hash doesn't match the pin
#[test]
fn verify_script_deletes_mismatched_hash() {
    let pin = GuestDriverPin {
        version: "1.0.0".to_owned(),
        binary_sha256: "b".repeat(64),
        signing_requirement: "identifier \"cua-driver\"".to_owned(),
    };
    let script = guest_driver_verify_script(&pin).unwrap();
    assert!(script.contains("/usr/bin/shasum -a 256"));
    assert!(script.contains(&"b".repeat(64)));
    assert!(script.contains("/bin/rm -f \"$f\"; exit 70"));
}

/// ts: a copy with the right hash still isn't placed unless its signature checks out
#[test]
fn verify_script_checks_codesign_before_moving() {
    let pin = GuestDriverPin {
        version: "1.0.0".to_owned(),
        binary_sha256: "c".repeat(64),
        signing_requirement: "identifier \"cua-driver\"".to_owned(),
    };
    let script = guest_driver_verify_script(&pin).unwrap();
    let hash_pos = script.find("exit 70").unwrap();
    let sign_pos = script.find("codesign --verify --strict").unwrap();
    let mv_pos = script.find("/bin/mv -f").unwrap();
    assert!(hash_pos < sign_pos && sign_pos < mv_pos);
    assert!(script.contains("/bin/rm -f \"$f\"; exit 71"));
}

/// ts: the bridge starts a stopped daemon, waits for its socket, then runs the pinned driver with a clean environment
#[test]
fn bridge_script_touches_enabled_waits_and_execs_clean_env() {
    let loc = GuestDriverLocation { uid: 501, home: "/Users/bot".to_owned() };
    let script = guest_driver_bridge_script(&loc, 10);
    assert!(script.contains(&format!("/Users/bot/{GUEST_DRIVER_ENABLED_FILE}")));
    assert!(script.contains("/usr/bin/touch"));
    assert!(script.contains("[ ! -S \"$s\" ]"));
    assert!(script.contains("exec /usr/bin/env -i"));
    assert!(script.contains("mcp --embedded --socket"));
    assert!(script.contains("CUA_DRIVER_RS_PERMISSIONS_GATE='0'"));
}

/// ts: without the daemon's socket the bridge gives up, bounded, with exit 69
#[test]
fn bridge_script_exits_69_when_socket_missing() {
    let loc = GuestDriverLocation { uid: 501, home: "/Users/bot".to_owned() };
    let script = guest_driver_bridge_script(&loc, 2);
    assert!(script.contains("[ -S \"$s\" ] || exit 69"));
    assert!(script.contains("-lt 8"));
}

/// ts: suspending removes the enabled file so the agent isn't kept alive, and leaves no dead daemon's socket behind
#[test]
fn suspend_script_removes_enabled_file_and_socket() {
    let script = guest_driver_suspend_script();
    assert!(script.contains(&format!("/bin/rm -f \"$HOME/{GUEST_DRIVER_ENABLED_FILE}\"")));
    assert!(script.contains("Identifier=cua-driver"));
    assert!(script.contains(&format!("/bin/rm -f \"$HOME/{GUEST_DRIVER_SOCKET}\"")));
}
