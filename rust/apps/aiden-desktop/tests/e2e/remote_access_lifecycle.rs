//! port-of: tests/e2e/remote-access-lifecycle.spec.ts
//!
//! All 4 cases run end-to-end over the real desktop app (`AppHarness`) and its loopback
//! `RemoteAccessService` + `DesktopPeersHost` listeners.

use std::process::Command;

use aiden_core::Platform;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::remote_access::{
    PEER_SETUP_ADDRESS_KEY, PEER_SETUP_CODE_KEY, RemotePairingTransport, view,
};
use aiden_json::Value;
use aiden_peer::types::{PeerConnectionState, PeerHostView};
use aiden_remote_crypto::{OsRandom, RandomSource as _};
use base64::Engine as _;

fn remote_health(port: u32) -> (u16, Value) {
    let url = format!("https://127.0.0.1:{port}/api/aiden/v1/health");
    let out = Command::new("curl")
        .args(["-s", "-k", "--max-time", "3", "-w", "\n%{http_code}", &url])
        .output()
        .expect("curl loopback health check");
    assert!(out.status.success(), "curl failed: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    let (body_str, code_str) = text.rsplit_once('\n').expect("status line from curl");
    let status: u16 = code_str.trim().parse().expect("numeric HTTP status");
    let body = aiden_json::parse(body_str.trim()).expect("JSON health body");
    (status, body)
}

fn assert_health(port: u32) {
    let (status, body) = remote_health(port);
    assert_eq!(status, 200);
    assert_eq!(body.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(body.get("protocolVersion").and_then(Value::as_i64), Some(1));
}

/// ts: guided phone setup asks once, enables access, and survives closing the main window
#[test]
fn guided_phone_setup_asks_once_enables_access_and_survives_closing_the_main_window() {
    // Held past the closed-port check below: no other app in this process may take the port.
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut app = AppHarness::launch(
        Options::default().with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();

    // Remote Access never touches disk or binds a port at launch when disabled.
    assert!(
        !app.paths().user_data.join("aiden-remote-v1.json").exists(),
        "aiden-remote-v1.json must not be created at launch when disabled"
    );

    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    // tests/e2e/remote-access-lifecycle.spec.ts:54-56: the Settings navigation's "Connections"
    // entry, which opens on its default "Control this device" tab.
    app.click_button("Connections");
    app.wait_until("Where will you use Aiden?", |a| a.role("radiogroup", "Where will you use Aiden?").is_some());
    assert!(app.button("Connect a device").is_some(), "Connect a device button");

    // Guard the actual geometry so the CTA cannot touch the last choice card again.
    let choices_rect = app.h.by_key(view::TRANSPORT_RADIO_KEY).expect("radiogroup").info.rect;
    let connect_rect = app.h.by_key(view::CONNECT_BUTTON_KEY).expect("Connect a device").info.rect;
    assert!(
        connect_rect[1] - (choices_rect[1] + choices_rect[3]) >= 12.0,
        "CTA must sit at least 12px below choice cards: choices={choices_rect:?} connect={connect_rect:?}"
    );
    assert!(
        (connect_rect[0] - choices_rect[0]).abs() <= 1.0,
        "CTA x must align with choices x: choices={choices_rect:?} connect={connect_rect:?}"
    );
    assert!(
        connect_rect[2] < choices_rect[2],
        "CTA width must be less than choices width: choices={choices_rect:?} connect={connect_rect:?}"
    );

    let initial =
        app.h.state().services.remote.snapshot(app.h.state().services.background.as_ref().map(|b| &b.runtime));
    assert!(!initial.status.enabled);
    assert!(!initial.status.running);

    app.click_button("Connect a device");
    let expected_title = if app.h.state().env.platform == Platform::MacOs {
        "Connect your phone to this Mac?"
    } else {
        "Connect your phone to this computer?"
    };
    app.wait_until("guided setup review dialog", |a| a.role("dialog", expected_title).is_some());
    let before_confirm =
        app.h.state().services.remote.snapshot(app.h.state().services.background.as_ref().map(|b| &b.runtime));
    assert!(!before_confirm.status.enabled);
    assert!(!before_confirm.status.running);

    app.click_button("Cancel");
    app.wait_until("review dialog closed", |a| a.role("dialog", expected_title).is_none());
    let after_cancel =
        app.h.state().services.remote.snapshot(app.h.state().services.background.as_ref().map(|b| &b.runtime));
    assert!(!after_cancel.status.enabled);
    assert!(!after_cancel.status.running);

    app.click_button("Connect a device");
    app.wait_until("guided setup review dialog reopened", |a| a.role("dialog", expected_title).is_some());
    app.click_button("Enable and show code");
    app.wait_until("One-time Aiden pairing QR code", |a| a.role("img", "One-time Aiden pairing QR code").is_some());

    let running =
        app.h.state().services.remote.snapshot(app.h.state().services.background.as_ref().map(|b| &b.runtime));
    assert!(running.status.enabled);
    assert!(running.status.running);
    let lan_port = running.status.lan_port;
    assert_health(lan_port);

    // Closing the main window keeps Remote Access alive (does not quit the app).
    assert!(app.h.state().keeps_running_on_close());
    app.h.update(|s, tx| {
        let _ = s.handle_close_request(tx);
    });
    assert_health(lan_port);

    // rust-only (do no harm, master plan 4.7): hosting Remote writes only files the desktop
    // allowlist grants, and the state file and TLS identity stay owner-only.
    let paths = app.paths().clone();
    // `README.md`: the known first-run portable-root gap (`e2e_first_run_writes_stay_inside_the_desktop_allowlist`).
    crate::desktop_flows::assert_profile_within_allowlist(&paths, &["README.md"]);
    assert_owner_only(&paths.user_data.join("aiden-remote-v1.json"), 0o600);
    let identity = paths.user_data.join("aiden-remote-identity");
    assert_owner_only(&identity, 0o700);
    for entry in std::fs::read_dir(&identity).expect("the TLS identity folder").flatten() {
        assert_owner_only(&entry.path(), 0o600);
    }

    // Quitting (dropping App / Background) stops the listener cleanly.
    drop(app);
    let after_quit = std::net::TcpStream::connect(("127.0.0.1", lan_port as u16));
    assert!(after_quit.is_err(), "listener on port {lan_port} must close on quit");
}

#[track_caller]
fn assert_owner_only(path: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    let actual = std::fs::metadata(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).permissions().mode();
    assert_eq!(actual & 0o777, mode, "{} is {:o}", path.display(), actual & 0o777);
}

fn host_request(port: u32, method: &str, path: &str, secret: Option<&str>, body: Option<&str>) -> (u16, Value) {
    let url = format!("https://127.0.0.1:{port}/api/aiden/v1{path}");
    let mut cmd = Command::new("curl");
    cmd.args(["-s", "-k", "--max-time", "5", "-X", method, "-H", "Aiden-Protocol-Version: 1"]);
    if let Some(secret) = secret {
        cmd.args(["-H", &format!("aiden-pairing-secret: {secret}")]);
    }
    if let Some(body) = body {
        cmd.args(["-H", "Content-Type: application/json", "-d", body]);
    }
    cmd.args(["-w", "\n%{http_code}", &url]);
    let out = cmd.output().expect("curl pairing request");
    assert!(out.status.success(), "curl failed: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    let (resp_body, code_str) = text.rsplit_once('\n').expect("status line");
    let status: u16 = code_str.trim().parse().expect("status code");
    let parsed = aiden_json::parse(resp_body.trim()).unwrap_or_else(|e| panic!("JSON body ({resp_body}): {e}"));
    (status, parsed)
}

pub(crate) fn open_connection_request(port: u32, device_name: &str) -> (String, String) {
    let kp = aiden_remote_crypto::generate_pairing_request_key_pair(&OsRandom).expect("pairing kp");
    let create_body = serde_json::json!({
        "deviceName": device_name,
        "deviceType": "mac",
        "publicKey": kp.public_key,
    })
    .to_string();
    let (created_status, created) = host_request(port, "POST", "/pairing/requests", None, Some(&create_body));
    assert_eq!(created_status, 201, "create pairing request failed: {created:?}");
    let request_id = created.get("requestId").and_then(Value::as_str).expect("requestId").to_owned();
    let poll_secret = created.get("pollSecret").and_then(Value::as_str).expect("pollSecret").to_owned();
    let nonce = OsRandom.bytes(32).expect("requester nonce");
    let reveal_body = serde_json::json!({
        "requesterNonce": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&nonce),
    })
    .to_string();
    let (reveal_status, revealed) = host_request(
        port,
        "POST",
        &format!("/pairing/requests/{request_id}/reveal"),
        Some(&poll_secret),
        Some(&reveal_body),
    );
    assert_eq!(reveal_status, 200, "reveal pairing request failed: {revealed:?}");
    (request_id, poll_secret)
}

fn open_control_other_devices(app: &mut AppHarness) {
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Connections");
    app.wait_until("Control other devices tab", |a| a.role("tab", "Control other devices").is_some());
    app.click_role("tab", "Control other devices");
    app.wait_until("Paired computers section", |a| a.has_text("Paired computers"));
}

/// ts: a connection request that replaces the one on screen starts back on Deny
#[test]
fn a_connection_request_that_replaces_the_one_on_screen_starts_back_on_deny() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut app = AppHarness::launch(
        Options::default().with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();

    // Enable Remote Access on this desktop host.
    let lan_port = {
        let rt = &app.h.state().services.background.as_ref().expect("bg").runtime;
        let _ = app.h.state().services.remote.set_enabled(rt, true).expect("enable remote");
        app.h.state().services.remote.snapshot(Some(rt)).status.lan_port
    };
    assert_health(lan_port);

    // Enabling Remote alone never invites unknown computers: host must accept requests
    // and open its own Add device pairing window first.
    let uninvited_kp = aiden_remote_crypto::generate_pairing_request_key_pair(&OsRandom).expect("uninvited kp");
    let uninvited_body = serde_json::json!({
        "deviceName": "Uninvited Mac",
        "deviceType": "mac",
        "publicKey": uninvited_kp.public_key,
    })
    .to_string();
    let (refused_status, refused_body) =
        host_request(lan_port, "POST", "/pairing/requests", None, Some(&uninvited_body));
    assert_eq!(refused_status, 403);
    assert_eq!(refused_body.get("error").and_then(|e| e.get("code")).and_then(Value::as_str), Some("pairing_closed"),);

    {
        let rt = &app.h.state().services.background.as_ref().expect("bg").runtime;
        app.h.state().services.remote.set_accept_pairing_requests(true).expect("accept requests");
        let _ = app.h.state().services.remote.begin_pairing(rt, RemotePairingTransport::Lan).expect("begin pairing");
    }

    // Send and reveal two real loopback HTTPS connection requests (advancing FakeClock so
    // First Mac has an earlier created_at than Second Mac).
    let (first_id, first_secret) = open_connection_request(lan_port, "First Mac");
    app.advance_clock(100);
    let (second_id, second_secret) = open_connection_request(lan_port, "Second Mac");

    let host_noun = if app.h.state().env.platform == Platform::MacOs { "Mac" } else { "computer" };
    let first_title = format!("First Mac wants to control this {host_noun}");
    let second_title = format!("Second Mac wants to control this {host_noun}");

    app.wait_until("first pairing request dialog", |a| a.role("dialog", &first_title).is_some());
    assert!(app.is_disabled("button", "Allow"));
    app.wait_until("first request focuses Deny", |a| {
        a.h.elements().into_iter().any(|e| e.focused && e.role == "button" && e.label.as_deref() == Some("Deny"))
    });

    // The person compares the first code and moves focus to Allow, then that requester cancels.
    app.advance_clock(1_200);
    app.wait_until("Allow armed", |a| !a.is_disabled("button", "Allow"));
    // `remote-pairing-request-sheet.tsx:234`: what allowing means, before the choice.
    assert!(app.has_text_containing("Allow only if you started this connection"));
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        // Beside `pairing-request` of `tools/reference-shots/stories/look/tour.json`.
        drop(std::fs::create_dir_all(&dir));
        drop(app.h.snap_to(std::path::Path::new(&dir).join("pairing-request-light.png")));
    }
    let first_allow_key = format!("remote-pairing-request-sheet-{first_id}-confirm");
    app.h.update(|_, tx| tx.focus(first_allow_key.clone(), false));
    app.pump();
    assert!(
        app.h.elements().into_iter().any(|e| e.focused && e.role == "button" && e.label.as_deref() == Some("Allow")),
        "Allow button should be focused before first request cancels"
    );

    let (cancel_status, cancel_body) =
        host_request(lan_port, "DELETE", &format!("/pairing/requests/{first_id}"), Some(&first_secret), None);
    assert_eq!(cancel_status, 200);
    assert_eq!(cancel_body.get("state").and_then(Value::as_str), Some("cancelled"));

    // The next device replaces it on screen and must not inherit the focused Allow:
    // Allow starts disabled again, Deny is focused, and Enter denies it.
    app.wait_until("second pairing request dialog", |a| a.role("dialog", &second_title).is_some());
    assert!(app.is_disabled("button", "Allow"), "replacement request must re-arm Allow");
    app.wait_until("replacement request resets focus back to Deny", |a| {
        a.h.elements().into_iter().any(|e| e.focused && e.role == "button" && e.label.as_deref() == Some("Deny"))
    });

    app.press("Enter");
    app.wait_until("second dialog closed by Enter", |a| a.role("dialog", &second_title).is_none());

    let (outcome_status, outcome_body) =
        host_request(lan_port, "GET", &format!("/pairing/requests/{second_id}"), Some(&second_secret), None);
    assert_eq!(outcome_status, 200);
    assert_eq!(outcome_body.get("state").and_then(Value::as_str), Some("denied"));
    assert!(outcome_body.get("envelope").is_none(), "denied request must not return an envelope");
}

/// The focused element's accessible name.
fn focused_name(app: &AppHarness) -> Option<String> {
    app.h.focused_node().and_then(|n| n.info.label.clone().or(n.info.text.clone()))
}

/// ts: adding another computer by setup code reports an unreachable address and returns to the form
#[test]
fn adding_another_computer_by_setup_code_reports_an_unreachable_address_and_returns_to_the_form() {
    let mut app = AppHarness::launch(
        Options::default().with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Connections");
    app.wait_until("Connections tablist", |a| a.role("tablist", "Connections").is_some());

    // Walk every Connections tab forward and back with the arrow keys, matching TS lines 214-235.
    assert!(app.has_state("tab", "Control this device", "selected"));
    let this_device = app.role("tab", "Control this device").expect("Control this device tab").key().to_owned();
    app.h.focus(&this_device);
    app.press("ArrowRight");
    assert_eq!(focused_name(&app).as_deref(), Some("Control other devices"));
    assert!(app.has_state("tab", "Control other devices", "selected"));
    app.wait_until("No computers yet", |a| a.has_text("No computers yet"));
    app.press("ArrowRight");
    assert_eq!(focused_name(&app).as_deref(), Some("Apps using Aiden"));
    assert!(app.has_state("tab", "Apps using Aiden", "selected"));
    app.press("ArrowLeft");
    assert_eq!(focused_name(&app).as_deref(), Some("Control other devices"));
    app.wait_until("No computers yet again", |a| a.has_text("No computers yet"));

    app.click_button("Add device");
    app.wait_until("Add device dialog", |a| a.role("dialog", "Add device").is_some());
    app.click_button("Enter setup code");
    app.wait_until("Enter setup code dialog", |a| a.role("dialog", "Enter setup code").is_some());
    assert!(app.role("textbox", "Computer address").is_some(), "Computer address textbox");
    assert_eq!(focused_name(&app).as_deref(), Some("Computer address"), "the address field takes focus");
    assert!(app.is_disabled("button", "Pair"), "Pair waits for an address and a code");

    // Nothing listens on port 1, so the attempt fails without leaving this machine.
    app.fill(PEER_SETUP_ADDRESS_KEY, "127.0.0.1:1");
    app.fill(PEER_SETUP_CODE_KEY, "ABCD-EFGH-JKLM");
    app.click_button("Pair");
    app.wait_until("the failure alert inside the dialog", |a| {
        let tree = a.h.tree();
        let nodes = tree.as_array().into_iter().flatten();
        let has_dialog = nodes.clone().any(|n| n.get("role").and_then(|r| r.as_str()) == Some("dialog"));
        let has_alert = nodes.clone().any(|n| n.get("role").and_then(|r| r.as_str()) == Some("alert"));
        has_dialog && has_alert
    });
    app.click_button("Back");
    app.wait_until("back on the setup code form", |a| a.role("dialog", "Enter setup code").is_some());

    app.press("Escape");
    app.wait_until("the dialog closed", |a| {
        !a.h.tree().as_array().into_iter().flatten().any(|n| n.get("role").and_then(|r| r.as_str()) == Some("dialog"))
    });
    assert!(app.has_text("No computers yet"));
}

/// ts: paired-computer load and removal failures preserve context and offer recovery
#[test]
fn paired_computer_load_and_removal_failures_preserve_context_and_offer_recovery() {
    let mut app = AppHarness::launch(
        Options::default().with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();

    // Inject a load failure before opening Settings -> Connections -> Control other devices.
    {
        let mut faults = app.h.state().peers.faults.lock().unwrap();
        faults.list_error = Some("Saved connections are temporarily unavailable.".to_owned());
    }
    app.h.update(|s, _| s.peers.refresh_sync());
    open_control_other_devices(&mut app);

    app.wait_until("load failure alert with both sentences", |a| {
        a.has_text("Couldn't load paired computers. Your saved connections have not been removed.")
    });
    assert!(!app.has_text("No computers yet"), "load failure must not masquerade as empty state");
    assert!(app.button("Try again").is_some(), "Try again button visible");
    assert!(!app.is_disabled("button", "Try again"), "Try again button must be enabled");

    // Clear the load fault and seed the recovery host with a one-shot removal failure.
    {
        let mut faults = app.h.state().peers.faults.lock().unwrap();
        faults.list_error = None;
        faults.override_hosts = Some(vec![PeerHostView {
            id: "recovery_host".into(),
            name: "Recovery computer".into(),
            enabled: false,
            state: PeerConnectionState::Disabled,
            features: vec![],
            capabilities: vec![],
            active_route_kind: None,
            routes: None,
            has_suppressed_routes: None,
        }]);
        faults.remove_failures = (1, "The saved connection could not be removed.".to_owned());
    }
    app.click_button("Try again");
    app.wait_until("Recovery computer listed", |a| a.has_text("Recovery computer"));

    // Open More menu -> Forget… -> confirm Forget; first attempt fails with the exact error and
    // leaves the alertdialog open with Forget re-enabled for retry.
    app.click_button("More for Recovery computer");
    app.wait_until("Forget menu item", |a| a.role("menuitem", "Forget…").is_some());
    app.click_role("menuitem", "Forget…");
    app.wait_until("Forget alertdialog", |a| a.role("alertdialog", "Forget Recovery computer?").is_some());
    app.click_button("Forget");
    // main toasts it (`peer-hosts-settings.tsx:287`), over the open dialog.
    app.wait_until("exact removal failure visible", |a| {
        let toasts = &a.state().toasts;
        let titles = toasts.placements().into_iter().filter_map(|placement| toasts.spec(placement.id));
        titles.into_iter().any(|toast| toast.title.contains("The saved connection could not be removed"))
    });
    assert!(
        app.role("alertdialog", "Forget Recovery computer?").is_some(),
        "Forget alertdialog must remain open after a failed removal"
    );
    assert!(!app.is_disabled("button", "Forget"), "Forget button must stay enabled to retry");

    // Second attempt succeeds, closes the alertdialog, and restores the empty state.
    app.click_button("Forget");
    app.wait_until("Forget alertdialog hidden", |a| a.role("alertdialog", "Forget Recovery computer?").is_none());
    app.wait_until("No computers yet restored", |a| a.has_text("No computers yet"));
}
