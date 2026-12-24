//! The port's own tests (remote.md 4.6, no TS twin): the router dispatches exactly the
//! generated route table, and v0.1 responses match `contract.json` on the wire over real TLS,
//! headers, weak ETag and gzip included.

use std::time::Duration;

use aiden_json::{Value, json};
use aiden_remote_proto::{ROUTES, RouteLabel};
use aiden_remote_server::http::weak_etag;

use crate::client::serve_router;
use crate::support::{App, Options, text, token};

/// The routes v0.1 serves. Every other operation authenticates and answers `not_found`.
const WIRED: &[RouteLabel] = &[
    RouteLabel::Health,
    RouteLabel::PairingManualBootstrap,
    RouteLabel::PairingExchange,
    RouteLabel::Server,
    RouteLabel::DeviceIdentity,
    RouteLabel::DeviceCapabilities,
    RouteLabel::ChatSummaries,
    RouteLabel::Chats,
    RouteLabel::Chat,
    RouteLabel::ChatMessages,
    RouteLabel::Turns,
    RouteLabel::Stream,
    RouteLabel::StreamEvents,
    RouteLabel::StreamCancel,
    RouteLabel::StreamApproval,
    RouteLabel::ApprovalRespond,
    RouteLabel::Workspaces,
    RouteLabel::Workspace,
    RouteLabel::Models,
    RouteLabel::Usage,
];

fn contract() -> Value {
    aiden_json::parse(&aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/contract.json")).unwrap()
}

/// An OpenAPI template (`{param}`) with sample values.
fn sample_path(template: &str) -> String {
    template
        .split('/')
        .map(|segment| if segment.starts_with('{') { "x1".to_owned() } else { segment.to_owned() })
        .collect::<Vec<_>>()
        .join("/")
}

/// Every OpenAPI operation reaches the router under its own label, and every operation v0.1
/// does not wire answers `not_found` after authentication, never "does not exist".
#[tokio::test]
async fn every_openapi_operation_dispatches_under_its_generated_label() {
    let app = App::new(Options::with(&["server:read", "chat:read", "chat:write", "approval:respond"])).await;
    let mut misrouted = Vec::new();
    for spec in ROUTES {
        let path = sample_path(spec.template);
        app.send(App::anon(spec.method.as_str(), &path)).await;
        let entry = app.last_log();
        if entry.route != spec.label.as_str() {
            misrouted.push(format!("{} {} -> {}", spec.method.as_str(), spec.template, entry.route));
        }
        if WIRED.contains(&spec.label) {
            continue;
        }
        let reply = app.send(App::authed(spec.method.as_str(), &path)).await;
        let body = reply.json().unwrap_or(Value::Null);
        let message = body.get("error").map(|e| text(e, "message")).unwrap_or_default();
        assert!(reply.status >= 400, "{} {} must not succeed in v0.1", spec.method.as_str(), spec.template);
        assert_ne!(message, "This Aiden Remote endpoint does not exist.", "{}", spec.template);
    }
    assert_eq!(misrouted, Vec::<String>::new());
    for label in WIRED {
        assert!(ROUTES.iter().any(|spec| spec.label == *label), "{label:?} is an OpenAPI operation");
    }
}

fn wire_headers(response: &crate::client::Response) -> Vec<(String, String)> {
    response
        .headers
        .iter()
        .filter(|(name, _)| !matches!(name.as_str(), "date" | "connection" | "transfer-encoding"))
        .cloned()
        .collect()
}

fn standard(extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = [
        ("aiden-protocol-version", "1"),
        ("cache-control", "no-store"),
        ("content-type", "application/json; charset=utf-8"),
        ("cross-origin-resource-policy", "same-site"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
    .collect();
    out.extend(extra.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    out
}

/// Keys of `actual` all appear in `expected`, in `expected`'s order.
fn assert_keys_in_contract_order(actual: &Value, expected: &Value, label: &str) {
    let expected: Vec<&str> = expected.as_object().unwrap().keys().map(String::as_str).collect();
    let actual: Vec<&str> = actual.as_object().unwrap().keys().map(String::as_str).collect();
    let positions: Vec<usize> = actual
        .iter()
        .map(|key| expected.iter().position(|e| e == key).unwrap_or_else(|| panic!("{label}: unknown key {key}")))
        .collect();
    assert!(positions.windows(2).all(|w| w[0] < w[1]), "{label}: {actual:?} not in contract order {expected:?}");
}

/// The v0.1 wire over real TLS: exact bytes for `health`, the exact header list, weak ETags
/// (over the identity bytes, or over the chat's revision before it is serialized), gzip that decodes to them, 304 revalidation, and contract key
/// order for the turn, stream and approval projections.
#[tokio::test]
async fn v0_1_responses_match_the_contract_on_the_wire() {
    let contract = contract();
    let app =
        App::new(Options { extra_messages: 38, ..Options::with(&["chat:read", "chat:write", "approval:respond"]) })
            .await;
    let (running, client, _dir) = serve_router(app.router.clone()).await;
    let credential = token();

    let health = client.send("GET", "/api/aiden/v1/health", &[], None).await;
    assert_eq!(health.status, 200);
    assert_eq!(health.body, aiden_json::to_string(contract.get("health").unwrap()).into_bytes());
    let length = health.body.len().to_string();
    let etag = weak_etag(&health.body);
    assert_eq!(
        wire_headers(&health),
        standard(&[("etag", &etag), ("vary", "accept-encoding"), ("content-length", &length)])
    );

    let path = format!("/api/aiden/v1/chats/{}", app.chat_id);
    let plain = client.get(&path, &credential, &[]).await;
    assert_eq!(plain.status, 200);
    // Revision 74: a chat's tag names the stored chat, not these bytes, so a revalidation never
    // serializes it.
    let etag = plain.header("etag").expect("a chat read is tagged").to_owned();
    assert!(etag.starts_with("W/\"") && etag.ends_with('"'), "{etag}");
    let length = plain.body.len().to_string();
    assert_eq!(
        wire_headers(&plain),
        standard(&[("etag", &etag), ("vary", "accept-encoding"), ("content-length", &length)])
    );
    assert_keys_in_contract_order(&plain.json(), contract.get("chat").unwrap(), "chat");

    let gzipped = client.get(&path, &credential, &[("accept-encoding", "gzip")]).await;
    assert_eq!(gzipped.status, 200);
    assert_eq!(gzipped.header("content-length"), None, "gzip is sent chunked");
    assert_eq!(
        wire_headers(&gzipped),
        standard(&[("etag", &etag), ("vary", "accept-encoding"), ("content-encoding", "gzip")])
    );
    assert_eq!(gzipped.decoded(), plain.body);

    let revalidated = client.get(&path, &credential, &[("if-none-match", &etag)]).await;
    assert_eq!(revalidated.status, 304);
    assert!(revalidated.body.is_empty());
    assert_eq!(revalidated.header("etag"), Some(etag.as_str()));

    let missing = client.get("/api/aiden/v1/chats/missing-chat", &credential, &[]).await;
    assert_eq!(missing.status, 404);
    let error = missing.json();
    assert_keys_in_contract_order(
        error.get("error").unwrap(),
        contract.get("error").unwrap().get("error").unwrap(),
        "error",
    );
    assert_eq!(missing.header("etag"), None);
    assert_eq!(missing.header("retry-after"), None);

    let turn =
        client.post(&format!("{path}/turns"), &credential, "turn-start-key-000001", &json!({"text": "Hello"})).await;
    assert_eq!(turn.status, 202);
    let turn = turn.json();
    assert_keys_in_contract_order(&turn, contract.get("turnStart").unwrap(), "turnStart");
    assert_keys_in_contract_order(
        turn.get("message").unwrap(),
        contract.get("turnStart").unwrap().get("message").unwrap(),
        "turnStart.message",
    );
    let stream = text(&turn, "streamId");
    let status = client.get(&format!("/api/aiden/v1/streams/{stream}"), &credential, &[]).await;
    assert_eq!(status.status, 200);
    assert_keys_in_contract_order(&status.json(), contract.get("streamStatus").unwrap(), "streamStatus");

    crate::aiden_remote_router::publish_approval(&app, &stream, None);
    let approval = client.get(&format!("/api/aiden/v1/streams/{stream}/approval"), &credential, &[]).await;
    assert_eq!(approval.status, 200);
    assert_keys_in_contract_order(
        approval.json().get("approval").unwrap(),
        contract.get("streamApproval").unwrap().get("approval").unwrap(),
        "streamApproval",
    );

    crate::aiden_remote_router::publish_done(&app, &stream);
    let (status, events) = client
        .sse_until(&format!("/api/aiden/v1/streams/{stream}/events"), &credential, |t| t.contains("\"done\""))
        .await;
    assert_eq!(status, 200);
    let events = crate::aiden_remote_router::sse_events(&events);
    assert_eq!(text(events.last().unwrap(), "type"), "done");
    running.stop(Duration::from_secs(1)).await;
}

/// `projectMessageOutcome`: a stored provider failure reaches the phone as the failure card
/// (`status`, `category`, `attempts`, `retryExhausted`, the shape the iOS and Android `outcome`
/// decoders read), ahead of the timeline status, and it changes the chat revision.
#[test]
fn a_stored_provider_failure_projects_as_the_failed_outcome() {
    let failed = json!({
        "id": "a1", "role": "assistant", "content": "", "createdAt": 1_700_000_000_000.0,
        "providerFailure": {"version": 1, "category": "authentication", "attempts": 1, "retryExhausted": false},
    });
    let chat = json!({"id": "chat-a", "title": "Chat", "messages": [failed.clone()]});
    let chat = chat.as_object().expect("object");
    let projected = aiden_remote_server::chats::project_message(chat, failed.as_object().expect("object"));
    assert_eq!(
        projected.get("outcome"),
        Some(&json!({"status": "failed", "category": "authentication", "attempts": 1, "retryExhausted": false}))
    );
    let mut plain = chat.clone();
    plain.insert(
        "messages",
        json!([{"id": "a1", "role": "assistant", "content": "", "createdAt": 1_700_000_000_000.0}]),
    );
    assert_ne!(aiden_remote_server::chats::chat_revision(chat), aiden_remote_server::chats::chat_revision(&plain));
}

/// The OpenAPI document grants `git:read` to the diff/compare/comparison-diff POSTs and answers
/// `202` to the branch, checkout, commit and push mutations (`aiden-remote-router.ts`
/// `readRoute`/`writeRoute`): a read-only paired computer can review a diff, and a commit is
/// accepted, not done.
#[tokio::test]
async fn git_read_posts_need_only_git_read_and_git_mutations_answer_202() {
    let reader = App::new(Options { v3: true, ..Options::with(&["git:read"]) }).await;
    let diff = reader
        .send(App::authed("POST", "/workspaces/workspace-1/git/diff").json(&json!({"path": "Sources/App.swift"})))
        .await;
    assert_eq!(diff.status, 200);
    let commit = reader
        .send(
            App::authed("POST", "/workspaces/workspace-1/git/commit")
                .header("idempotency-key", "git-commit-key-00000001")
                .json(&json!({"message": "Ship"})),
        )
        .await;
    assert_eq!(commit.status, 403);
    assert_eq!(crate::support::error_code(&commit), "capability_denied");

    let writer = App::new(Options { v3: true, ..Options::with(&["git:read", "git:write"]) }).await;
    let committed = writer
        .send(
            App::authed("POST", "/workspaces/workspace-1/git/commit")
                .header("idempotency-key", "git-commit-key-00000001")
                .json(&json!({"message": "Ship"})),
        )
        .await;
    assert_eq!(committed.status, 202);
    assert_eq!(*reader.calls.lock().unwrap(), vec!["git-diff:device-authorized-12345678:workspace-1".to_owned()]);
    assert_eq!(
        *writer.calls.lock().unwrap(),
        vec!["git-commit:device-authorized-12345678:workspace-1:git-commit-key-00000001".to_owned()]
    );
}

/// `MAX_FILE_REQUEST_BODY_BYTES` (6 MiB): a workspace file save larger than the 1 MiB JSON
/// limit reaches the file service; only a body past 6 MiB is refused.
#[tokio::test]
async fn workspace_file_writes_accept_bodies_up_to_six_mebibytes() {
    let app = App::new(Options { v3: true, ..Options::with(&["files:read", "files:write"]) }).await;
    let file_id = format!("file_{}", "f".repeat(43));
    let saved = app
        .send(
            App::authed("PUT", &format!("/workspaces/workspace-1/files/{file_id}")).json(
                &json!({"content": "a".repeat(2 * 1_048_576).as_str(), "expectedVersion": "a".repeat(64).as_str()}),
            ),
        )
        .await;
    assert_eq!(saved.status, 200);
    let oversized = app
        .send(
            App::authed("PUT", &format!("/workspaces/workspace-1/files/{file_id}")).json(
                &json!({"content": "a".repeat(6 * 1_048_576).as_str(), "expectedVersion": "a".repeat(64).as_str()}),
            ),
        )
        .await;
    assert_eq!(oversized.status, 413);
}

/// `hostFeedCursor`: `?after=` resumes the host feed like `Last-Event-ID`; the two must agree,
/// and a malformed cursor is refused before the feed opens.
#[tokio::test]
async fn the_host_feed_resumes_from_after_or_last_event_id_and_refuses_disagreement() {
    let mac = App::new(Options {
        v3: true,
        host_feed: true,
        accepts_progress: true,
        device_type: aiden_remote_host::state::DeviceType::Linux,
        capabilities: vec!["server:read", "host:events"],
        ..Options::default()
    })
    .await;
    let after = mac.get("/host/events?after=epoch_a%3A11").await;
    assert_eq!(after.status, 200);
    let header = mac.send(App::authed("GET", "/host/events").header("last-event-id", "epoch_a:12")).await;
    assert_eq!(header.status, 200);
    let disagreeing =
        mac.send(App::authed("GET", "/host/events?after=epoch_a:11").header("last-event-id", "epoch_a:12")).await;
    assert_eq!(disagreeing.status, 400);
    let malformed = mac.get("/host/events?cursor=1").await;
    assert_eq!(malformed.status, 400);
    let spaced = mac.send(App::authed("GET", "/host/events").header("last-event-id", "epoch a")).await;
    assert_eq!(spaced.status, 400);
    assert_eq!(
        *mac.calls.lock().unwrap(),
        vec![
            "host-feed:device-authorized-12345678:epoch_a:11".to_owned(),
            "host-feed:device-authorized-12345678:epoch_a:12".to_owned(),
        ]
    );
}
