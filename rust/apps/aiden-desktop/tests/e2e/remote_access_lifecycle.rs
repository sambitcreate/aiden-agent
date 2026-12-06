//! port-of: tests/e2e/remote-access-lifecycle.spec.ts
//!
//! Case 1 (`guided phone setup asks once, enables access, and survives closing the main window`)
//! runs end-to-end over the real desktop app and its loopback `RemoteAccessService` listener.
//! Cases 2–4 (desktop-to-desktop pairing requests `/pairing/requests` and Paired computers
//! "Control other devices" / `remote:peers*`) belong to v0.4 Paired computers (plan §10) and are
//! excluded to `v0.4` in `rust/parity/entries/later-remote.json`.

use std::process::Command;

use aiden_core::Platform;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::remote_access::view;
use aiden_json::Value;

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
    // v0.2 ships only the Control this device tab of Connections, so `availableSettingsPages`
    // names the page after that tab (TS clicks "Connections" with all four tabs present).
    app.click_button("Control this device");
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
