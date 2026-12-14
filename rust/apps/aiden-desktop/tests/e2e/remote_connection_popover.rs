//! port-of: renderer/components/remote-connection-popover.test.tsx
//!
//! The sidebar's `RemoteConnectionPopover` trigger in the real app: Remote Access is on (loopback
//! only), an Android phone pairs through a real pairing window and makes one authenticated
//! request, and the trigger's accessible name counts it as recently active. The devices reach the
//! popover through the app's own `groupRemoteDevices` (`sidebar_connection_popover`), never a
//! prebuilt group. Loopback only; never the real Keychain.

use std::process::Command;

use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_json::{Object, Value};

const API: &str = "/api/aiden/v1";

/// One loopback request; returns the HTTP status and the body.
fn request(url: &str, method: &str, headers: &[(String, String)], body: Option<&str>) -> (u16, String) {
    let mut command = Command::new("curl");
    command.args(["-s", "-k", "--max-time", "30", "-X", method, "-w", "\n%{http_code}"]);
    for (name, value) in headers {
        command.arg("-H").arg(format!("{name}: {value}"));
    }
    if let Some(body) = body {
        command.args(["--data-binary", body]);
    }
    command.arg(url);
    let output = command.output().expect("curl runs");
    assert!(output.status.success(), "curl {method} {url} failed: {}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (body, status) = text.rsplit_once('\n').expect("curl writes the status last");
    (status.trim().parse().expect("numeric status"), body.to_owned())
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Remote Access on and a phone of `device_type` paired through a real pairing window.
fn pair_phone(app: &mut AppHarness, device_type: &str) -> (u32, String) {
    let mut port = 0u32;
    let mut secret = String::new();
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        let enabled = state.services.remote.set_enabled(runtime, true).expect("Remote Access enables");
        port = enabled.status.lan_port;
        let pairing =
            state.services.remote.begin_pairing(runtime, RemotePairingTransport::Lan).expect("a pairing window opens");
        let RemoteBeginPairingResult::Bootstrap(bootstrap) = pairing else {
            panic!("a loopback host always builds a bootstrap");
        };
        let payload = aiden_json::parse(&bootstrap.qr_payload).expect("the QR payload is JSON");
        secret = payload.get("bootstrap").map(|bootstrap| text(bootstrap, "secret").to_owned()).unwrap_or_default();
    });
    let mut exchange = Object::new();
    exchange.insert("secret", secret.as_str().into());
    exchange.insert("deviceName", "Travel device".into());
    exchange.insert("deviceType", device_type.into());
    exchange.insert("clientVersion", "1.0".into());
    let (status, paired) = request(
        &format!("https://127.0.0.1:{port}{API}/pairing/exchange"),
        "POST",
        &[("content-type".to_owned(), "application/json".to_owned())],
        Some(&aiden_json::to_string(&Value::Object(exchange))),
    );
    let paired: Value = aiden_json::parse(paired.trim()).expect("pairing exchange JSON");
    assert_eq!(status, 200, "pairing exchange: {paired:?}");
    (port, text(&paired, "credential").to_owned())
}

/// ts: the sidebar connection action names all devices and reports recent activity accurately
#[test]
fn the_sidebar_connection_action_names_all_devices_and_reports_recent_activity_accurately() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();

    // `devices: [{ ...device("android"), lastSeenAt: Date.now() }]`, `status: { enabled, running }`:
    // the phone's authenticated request is its first contact, so it was seen just now.
    let (port, credential) = pair_phone(&mut app, "android");
    let (status, server) = request(
        &format!("https://127.0.0.1:{port}{API}/server"),
        "GET",
        &[
            ("authorization".to_owned(), format!("Bearer {credential}")),
            ("aiden-protocol-version".to_owned(), "1".to_owned()),
        ],
        None,
    );
    assert_eq!(status, 200, "GET /server: {server}");
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        state.services.remote.refresh(runtime);
        state.sync();
    });

    app.wait_until("the sidebar connection action", |a| {
        a.role("button", "Device connections · 1 recently active").is_some()
    });
    // `doesNotMatch(html, /Mobile connections/)`: no text or accessible name anywhere says it.
    let mentions: Vec<String> = app
        .h
        .elements()
        .into_iter()
        .flat_map(|e| [e.text, e.label])
        .flatten()
        .filter(|t| t.contains("Mobile connections"))
        .collect();
    assert_eq!(mentions, Vec::<String>::new());
}
