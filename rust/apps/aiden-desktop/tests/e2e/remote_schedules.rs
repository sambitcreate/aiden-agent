//! rust-only: Remote schedules served by the real desktop host (the desktop wiring of
//! `main/services/aiden-remote-schedules.ts`, whose unit cases are ported in
//! `crates/aiden-schedule/tests/parity/aiden_remote_schedules.rs`): a paired phone creates, lists, reads, pauses
//! and deletes a scheduled task through `/scheduled-tasks*`, backed by the desktop's own scheduler
//! store (the TS desktop wires `AidenRemoteScheduleService` over the scheduled-task application
//! service the same way).
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain.

use std::process::Command;

use aiden_e2e::{AppHarness, Options};
use aiden_feature_scheduled::ScheduledViewHost as _;
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_json::{Object, Value, json};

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

/// An authenticated GET.
pub(crate) fn get(port: u32, path: &str, credential: &str) -> (u16, Value) {
    let (status, body) = request(
        &format!("https://127.0.0.1:{port}{API}{path}"),
        "GET",
        &[
            ("authorization".to_owned(), format!("Bearer {credential}")),
            ("aiden-protocol-version".to_owned(), "1".to_owned()),
        ],
        None,
    );
    (status, aiden_json::parse(body.trim()).unwrap_or(Value::Null))
}

/// An authenticated JSON POST with an idempotency key.
fn post(port: u32, path: &str, credential: &str, key: &str, body: &Value) -> (u16, Value) {
    let (status, text) = request(
        &format!("https://127.0.0.1:{port}{API}{path}"),
        "POST",
        &[
            ("authorization".to_owned(), format!("Bearer {credential}")),
            ("aiden-protocol-version".to_owned(), "1".to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
            ("idempotency-key".to_owned(), key.to_owned()),
        ],
        Some(&aiden_json::to_string(body)),
    );
    (status, aiden_json::parse(text.trim()).unwrap_or(Value::Null))
}

/// An authenticated mutation with an optional idempotency key and `If-Match` revision.
pub(crate) fn mutate(
    port: u32,
    method: &str,
    path: &str,
    credential: &str,
    key: Option<&str>,
    revision: Option<&str>,
) -> (u16, Value) {
    let mut headers = vec![
        ("authorization".to_owned(), format!("Bearer {credential}")),
        ("aiden-protocol-version".to_owned(), "1".to_owned()),
    ];
    if let Some(key) = key {
        headers.push(("idempotency-key".to_owned(), key.to_owned()));
    }
    if let Some(revision) = revision {
        headers.push(("if-match".to_owned(), revision.to_owned()));
    }
    let (status, text) = request(&format!("https://127.0.0.1:{port}{API}{path}"), method, &headers, None);
    (status, aiden_json::parse(text.trim()).unwrap_or(Value::Null))
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The desktop with one workspace, onboarded, Remote Access on (loopback only) and a phone paired
/// through a real pairing window. Returns `(port, credential, device id)`.
pub(crate) fn launch_and_pair() -> (AppHarness, u32, String, String) {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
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
    let credential = text(&paired, "credential").to_owned();
    let device_id = text(&paired, "deviceId").to_owned();
    assert!(!credential.is_empty() && !device_id.is_empty(), "pairing issues a device and credential");
    (app, port, credential, device_id)
}

fn task_ids(listed: &Value) -> Vec<String> {
    listed
        .get("tasks")
        .and_then(Value::as_array)
        .map(|tasks| tasks.iter().map(|task| text(task, "id").to_owned()).collect())
        .unwrap_or_default()
}

/// rust-only: a phone creates, lists, reads, pauses and deletes a schedule through the desktop host
#[test]
fn a_paired_phone_creates_lists_gets_pauses_and_deletes_a_schedule_through_the_desktop_host() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair();

    let (status, workspaces) = get(port, "/workspaces", &credential);
    assert_eq!(status, 200, "workspaces: {workspaces:?}");
    let workspace_id = workspaces
        .get("workspaces")
        .and_then(Value::as_array)
        .and_then(|list| list.first())
        .map(|workspace| text(workspace, "id").to_owned())
        .expect("the seeded workspace is listed");

    let (status, listed) = get(port, "/scheduled-tasks", &credential);
    assert_eq!(status, 200, "list: {listed:?}");
    assert!(task_ids(&listed).is_empty(), "a fresh desktop has no schedules: {listed:?}");

    let (status, created) = post(
        port,
        "/scheduled-tasks",
        &credential,
        "schedule-create-key-0001",
        &json!({
            "name": "Morning summary", "schedule": "0 8 * * *", "timezone": "UTC", "mode": "llm",
            "permission": "read-only", "prompt": "Summarize yesterday", "workspaceId": workspace_id.as_str(),
            "confirmedForeground": true,
        }),
    );
    assert_eq!(status, 201, "create: {created:?}");
    let task_id = text(&created, "id").to_owned();
    assert!(!task_id.is_empty(), "the created task has an id: {created:?}");
    assert_eq!(text(&created, "name"), "Morning summary");
    assert_eq!(created.get("enabled").and_then(Value::as_bool), Some(true));

    // The desktop's own scheduler store holds it: the window's Automations read the same task.
    app.wait_until("the window's Scheduled view shows the phone's task", |app| {
        let tasks = &app.h.state().scheduled_view_state().tasks;
        tasks.len() == 1 && tasks[0].name == "Morning summary" && tasks[0].id == task_id
    });

    let (status, listed) = get(port, "/scheduled-tasks", &credential);
    assert_eq!(status, 200);
    assert_eq!(task_ids(&listed), vec![task_id.clone()]);

    let (status, fetched) = get(port, &format!("/scheduled-tasks/{task_id}"), &credential);
    assert_eq!(status, 200, "get: {fetched:?}");
    assert_eq!(text(&fetched, "prompt"), "Summarize yesterday");
    let revision = text(&fetched, "revision").to_owned();

    let (status, paused) = mutate(
        port,
        "POST",
        &format!("/scheduled-tasks/{task_id}/pause"),
        &credential,
        Some("schedule-pause-key-00001"),
        Some(&revision),
    );
    assert_eq!(status, 202, "pause: {paused:?}");
    let (status, fetched) = get(port, &format!("/scheduled-tasks/{task_id}"), &credential);
    assert_eq!(status, 200);
    assert_eq!(fetched.get("enabled").and_then(Value::as_bool), Some(false), "the task is paused: {fetched:?}");

    // A stale revision can't delete it.
    let (status, _) =
        mutate(port, "DELETE", &format!("/scheduled-tasks/{task_id}"), &credential, None, Some(&revision));
    assert_eq!(status, 409, "the pre-pause revision is stale");
    let current = text(&fetched, "revision").to_owned();
    let (status, removed) =
        mutate(port, "DELETE", &format!("/scheduled-tasks/{task_id}"), &credential, None, Some(&current));
    assert_eq!(status, 204, "delete: {removed:?}");

    let (status, _) = get(port, &format!("/scheduled-tasks/{task_id}"), &credential);
    assert_eq!(status, 404);
    let (status, listed) = get(port, "/scheduled-tasks", &credential);
    assert_eq!(status, 200);
    assert!(task_ids(&listed).is_empty(), "deleted: {listed:?}");
    app.wait_until("the window's Scheduled view drops the task", |app| {
        app.h.state().scheduled_view_state().tasks.is_empty()
    });
}

/// rust-only (TS `workspaceApplicationService.remove` wraps the removal in
/// `withWorkspaceScheduleRestoration`; `workspace-schedule-restoration.test.ts` covers the helper):
/// a phone removing a workspace stops that workspace's scheduled tasks, so a run of one of them is
/// refused instead of starting without its workspace.
#[test]
fn a_phone_removing_a_workspace_stops_its_scheduled_tasks() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair();

    let (status, workspace) = post(
        port,
        "/workspaces",
        &credential,
        "workspace-create-key-0002",
        &json!({"mode": "folderless", "name": "Phone Project"}),
    );
    assert_eq!(status, 201, "create workspace: {workspace:?}");
    let workspace_id = text(&workspace, "id").to_owned();
    let workspace_revision = text(&workspace, "revision").to_owned();

    let (status, created) = post(
        port,
        "/scheduled-tasks",
        &credential,
        "schedule-create-key-0002",
        &json!({
            "name": "Nightly tidy", "schedule": "0 3 * * *", "timezone": "UTC", "mode": "llm",
            "permission": "read-only", "prompt": "Tidy up", "workspaceId": workspace_id.as_str(),
            "confirmedForeground": true,
        }),
    );
    assert_eq!(status, 201, "create schedule: {created:?}");
    let task_id = text(&created, "id").to_owned();

    let (status, removed) =
        mutate(port, "DELETE", &format!("/workspaces/{workspace_id}"), &credential, None, Some(&workspace_revision));
    assert_eq!(status, 204, "remove workspace: {removed:?}");
    app.wait_until("the workspace leaves the window", |app| {
        !app.state().workspaces.iter().any(|workspace| workspace.id == workspace_id)
    });

    let (status, fetched) = get(port, &format!("/scheduled-tasks/{task_id}"), &credential);
    assert_eq!(status, 200, "the task itself stays: {fetched:?}");
    let revision = text(&fetched, "revision").to_owned();
    let (status, ran) = mutate(
        port,
        "POST",
        &format!("/scheduled-tasks/{task_id}/run"),
        &credential,
        Some("schedule-run-key-000002"),
        Some(&revision),
    );
    assert_eq!(status, 202, "run: {ran:?}");
    app.wait_until("the run is refused because its workspace was removed", |app| {
        app.state()
            .live_toasts()
            .iter()
            .any(|toast| toast.contains("This scheduled task's workspace is changing or unavailable."))
    });
}
