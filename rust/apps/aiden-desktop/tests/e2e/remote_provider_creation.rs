//! rust-only: a paired phone creates a custom provider (`POST /providers`, TS
//! `AidenRemoteProviderService`) and the desktop window sees it in Settings → Providers without a
//! restart.
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain, and no
//! network beyond the loopback listener (the provider is never called).

use std::process::Command;

use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_json::{Object, Value};

const API: &str = "/api/aiden/v1";

/// One request; returns the HTTP status and the body.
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

fn authenticated(credential: &str) -> Vec<(String, String)> {
    vec![
        ("authorization".to_owned(), format!("Bearer {credential}")),
        ("aiden-protocol-version".to_owned(), "1".to_owned()),
    ]
}

fn get(port: u32, path: &str, credential: &str) -> (u16, Value) {
    let (status, body) =
        request(&format!("https://127.0.0.1:{port}{API}{path}"), "GET", &authenticated(credential), None);
    (status, aiden_json::parse(body.trim()).unwrap_or(Value::Null))
}

fn post(port: u32, path: &str, credential: &str, key: &str, body: &Value) -> (u16, Value) {
    let mut headers = authenticated(credential);
    headers.push(("content-type".to_owned(), "application/json".to_owned()));
    headers.push(("idempotency-key".to_owned(), key.to_owned()));
    let (status, text) =
        request(&format!("https://127.0.0.1:{port}{API}{path}"), "POST", &headers, Some(&aiden_json::to_string(body)));
    (status, aiden_json::parse(text.trim()).unwrap_or(Value::Null))
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The desktop with Remote Access on (loopback only) and a phone paired through a real pairing
/// window. Returns `(port, credential)`.
fn launch_and_pair() -> (AppHarness, u32, String) {
    let mut app = AppHarness::launch(
        Options::default().with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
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
    exchange.insert("deviceName", "Test phone".into());
    exchange.insert("deviceType", "iphone".into());
    exchange.insert("clientVersion", "1.0".into());
    let (status, paired) = request(
        &format!("https://127.0.0.1:{port}{API}/pairing/exchange"),
        "POST",
        &[("content-type".to_owned(), "application/json".to_owned())],
        Some(&aiden_json::to_string(&Value::Object(exchange))),
    );
    let paired: Value = aiden_json::parse(paired.trim()).expect("pairing exchange JSON");
    assert_eq!(status, 200, "pairing exchange: {paired:?}");
    (app, port, text(&paired, "credential").to_owned())
}

/// A custom provider with one model, as the phones create one.
fn provider_creation(label: &str) -> Value {
    aiden_json::json!({
        "label": label,
        "baseUrl": "http://127.0.0.1:9/v1",
        "kind": "openai",
        "deployment": "hosted",
        "needsKey": false,
        "models": [{ "id": "lab-model", "vision": false, "reasoning": false, "toolCall": true }],
        "confirmedForeground": true,
    })
}

// a phone-created provider reaches the desktop's provider list (`POST /providers`)
#[test]
fn a_phone_created_provider_reaches_the_desktop_provider_list() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    assert!(
        !app.state().providers.list.iter().any(|provider| provider.label == "Phone Lab"),
        "the provider does not exist before the phone creates it"
    );

    let created = provider_creation("Phone Lab");
    let (status, receipt) = post(port, "/providers", &credential, "provider-create-key-0001", &created);
    assert_eq!(status, 201, "create: {receipt:?}");
    let provider_id = text(&receipt, "id").to_owned();
    assert!(!provider_id.is_empty(), "the receipt names the provider: {receipt:?}");
    assert!(provider_id.starts_with("custom:remote-"), "{provider_id}");
    assert_eq!(text(&receipt, "label"), "Phone Lab");
    assert!(
        receipt
            .get("models")
            .and_then(Value::as_array)
            .is_some_and(|models| models.iter().any(|model| model.as_str() == Some("lab-model"))),
        "{receipt:?}"
    );

    // The desktop's Providers page rereads `config.json` (`changed()`), so the window lists it.
    app.wait_until("the phone's provider in the desktop's list", |app| {
        app.state().providers.list.iter().any(|provider| provider.id == provider_id && provider.label == "Phone Lab")
    });
    assert!(
        app.state()
            .providers
            .list
            .iter()
            .any(|provider| provider.id == provider_id && provider.models.iter().any(|model| model == "lab-model")),
        "the declared model is listed"
    );

    // The phone's model picker sees it too.
    let (status, models) = get(port, "/models", &credential);
    assert_eq!(status, 200, "models: {models:?}");
    let models = aiden_json::to_string(&models);
    assert!(models.contains(&provider_id), "the provider is listed for the phone: {models}");
    assert!(models.contains("lab-model"), "its model is listed: {models}");

    // A retried create replays the recorded receipt, and the same key can never become a
    // different provider.
    let (status, replay) = post(port, "/providers", &credential, "provider-create-key-0001", &created);
    assert_eq!(status, 201, "replay: {replay:?}");
    assert_eq!(text(&replay, "id"), provider_id);
    let (status, conflict) =
        post(port, "/providers", &credential, "provider-create-key-0001", &provider_creation("Other Lab"));
    assert_eq!(status, 409, "the key belongs to a different provider: {conflict:?}");
    assert_eq!(
        app.state().providers.list.iter().filter(|provider| provider.id == provider_id).count(),
        1,
        "the provider is listed once"
    );
}
