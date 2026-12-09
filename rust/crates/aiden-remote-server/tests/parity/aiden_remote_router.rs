//! port-of: main/services/aiden-remote-router.test.ts
//!
//! The wired v0.1 routes and the router's core rules. The TS fixture's fakes are replaced by
//! the real chat service, stream service and chat store; its device registry and turn runner
//! stay recording fakes (`support.rs`). Routes the v0.1 host does not wire are asserted to
//! answer `not_found` where a TS case touches them.

use std::sync::atomic::Ordering;
use std::time::Duration;

use aiden_generation_core::contracts::{
    ApprovalPrompt, GenerationEnd, GenerationEvent, GenerationEventBody, GenerationOwner, GenerationOwnerKind,
};
use aiden_json::{JsString, Value, json};
use aiden_remote_host::state::DeviceType;
use aiden_remote_host::streams::{StreamOptions, StreamService};
use aiden_remote_proto::{CONTRACT_REVISION, RouteLabel};
use aiden_remote_server::http::{Reply, ReplyBody};
use aiden_remote_server::router::{BodySource, Request, remote_route_template};
use aiden_remote_server::sse::SseBody;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use std::sync::Arc;

use crate::support::{App, Auth, DEVICE, Options, calls_with, error_code, owner_document, text};

/// `expiresAt` of an approval published at `now` 10 000 with a 50 s lifetime (TS `new Date(60_000)`).
const EXPECTED_EXPIRES_AT: &str = "1970-01-01T00:01:00.000Z";

/// Reads every frame of an event stream until it ends (or a quiet second passes).
pub async fn sse_text(reply: Reply) -> String {
    let ReplyBody::Sse(mut body) = reply.body else { return String::from_utf8(reply.body_bytes()).unwrap() };
    let mut out = String::new();
    while let Ok(Some(frame)) = tokio::time::timeout(Duration::from_secs(1), SseBody::next_frame(&mut body)).await {
        out.push_str(std::str::from_utf8(&frame).unwrap());
    }
    out
}

/// The JSON events of an SSE body.
pub fn sse_events(body: &str) -> Vec<Value> {
    body.split("\n\n")
        .filter(|chunk| chunk.starts_with("id: "))
        .filter_map(|chunk| chunk.lines().find_map(|l| l.strip_prefix("data: ")))
        .map(|data| aiden_json::parse(data).unwrap())
        .collect()
}

fn remote_owner(device: &str) -> GenerationOwner {
    GenerationOwner { kind: GenerationOwnerKind::Remote, id: device.to_owned() }
}

/// Publishes a pending tool approval (`approval-1`) on `stream_id`.
pub fn publish_approval(app: &App, stream_id: &str, scopes: Option<Vec<ToolApprovalScope>>) {
    publish_approval_id(app, stream_id, "approval-1", scopes);
}

/// Publishes a pending tool approval with `approval_id` on `stream_id`.
pub fn publish_approval_id(app: &App, stream_id: &str, approval_id: &str, scopes: Option<Vec<ToolApprovalScope>>) {
    app.turns
        .owner(stream_id)
        .publish(&GenerationEvent {
            owner: remote_owner("device-authorized-12345678"),
            stream_id: stream_id.to_owned(),
            body: GenerationEventBody::Approval(ApprovalPrompt {
                approval_id: approval_id.to_owned(),
                tool_call_id: "tool-1".to_owned(),
                tool_name: "bash".to_owned(),
                summary: JsString::from("Run a reviewed command"),
                details: None,
                preview: None,
                reading: None,
                scopes,
                auto_would_judge: false,
            }),
        })
        .unwrap();
}

/// `chat:done` on `stream_id`.
pub fn publish_done(app: &App, stream_id: &str) {
    app.turns
        .owner(stream_id)
        .publish(&GenerationEvent {
            owner: remote_owner("device-authorized-12345678"),
            stream_id: stream_id.to_owned(),
            body: GenerationEventBody::Done(GenerationEnd {
                content: Some(JsString::from("Done.")),
                ..GenerationEnd::default()
            }),
        })
        .unwrap();
}

/// ts: health is the only unauthenticated read and server projection requires both headers
#[tokio::test]
async fn health_is_the_only_unauthenticated_read_and_server_projection_requires_both_headers() {
    let app = App::new(Options::default()).await;
    let health = app.send(App::anon("GET", "/health")).await;
    assert_eq!(health.status, 200);
    assert_eq!(health.json().unwrap(), json!({"ok": true, "protocolVersion": 1}));

    let unauthenticated = app.send(App::anon("GET", "/server")).await;
    assert_eq!(unauthenticated.status, 400);
    assert_eq!(error_code(&unauthenticated), "invalid_request");

    let authenticated = app.get("/server").await;
    assert_eq!(authenticated.status, 200);
    let server = authenticated.json().unwrap();
    assert_eq!(text(&server, "instanceId"), "instance-1");
    assert_eq!(text(&server, "name"), "Studio Mac");
    assert_eq!(text(&server, "connectionMode"), "lan");
    assert_eq!(server.get("capabilities").unwrap(), &json!(["server:read"]));
    assert_eq!(text(&server, "deviceName"), "iPhone");
    assert!(server.get("serverCapabilities").is_none());
    assert!(!aiden_json::to_string(&server).contains("credential"));
}

/// ts: an authenticated client can refresh only its own display identity
#[tokio::test]
async fn an_authenticated_client_can_refresh_only_its_own_display_identity() {
    let app = App::new(Options::default()).await;
    let response =
        app.send(App::authed("PATCH", "/device/identity").json(&json!({"name": "  Sambit’s   iPhone  "}))).await;
    assert_eq!(response.status, 200);
    assert_eq!(response.json().unwrap(), json!({"name": "Sambit’s iPhone"}));
    assert_eq!(
        *app.calls.lock().unwrap(),
        vec!["device-identity:device-authorized-12345678:Sambit’s iPhone".to_owned()]
    );

    let unexpected = app
        .send(App::authed("PATCH", "/device/identity").json(&json!({"name": "Phone", "cloudId": "not-accepted"})))
        .await;
    assert_eq!(unexpected.status, 400);
    let control = app.send(App::authed("PATCH", "/device/identity").json(&json!({"name": "Bad\u{0}Name"}))).await;
    assert_eq!(control.status, 400);
}

/// ts: capability upgrade requires server:read and a live device
#[tokio::test]
async fn capability_upgrade_requires_server_read_and_a_live_device() {
    for auth in [Auth::Denied, Auth::Revoked] {
        let app = App::new(Options { auth, ..Options::default() }).await;
        let response = app
            .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["stream:snapshot-reasons"]})))
            .await;
        assert_eq!(response.status, 403, "{auth:?}");
    }
}

/// ts: Bot grants do not imply support-vocabulary negotiation for a legacy device
#[tokio::test]
async fn bot_grants_do_not_imply_support_vocabulary_negotiation_for_a_legacy_device() {
    let app = App::new(Options::with(&["server:read", "bot:read"])).await;
    let response = app.get("/server").await;
    assert_eq!(response.status, 200);
    let server = response.json().unwrap();
    assert_eq!(server.get("capabilities").unwrap(), &json!(["server:read"]));
    assert!(server.get("serverCapabilities").is_none());
}

/// ts: authenticated chat, model, turn, stream, cancel, and approval routes preserve the contract
#[tokio::test]
async fn authenticated_chat_model_turn_stream_cancel_and_approval_routes_preserve_the_contract() {
    let app = App::new(Options {
        approval_lifetime_ms: Some(50_000),
        approval_can_allow: Some(false),
        ..Options::with(&["chat:read", "chat:write", "approval:respond"])
    })
    .await;
    let models = app.get("/models").await;
    assert_eq!(models.status, 200);
    assert_eq!(text(models.json().unwrap().get("defaults").unwrap(), "modelId"), "model-1");

    let chats = app.get("/chats?workspaceId=workspace-1").await;
    assert_eq!(chats.status, 200);
    let listed = chats.json().unwrap();
    assert_eq!(text(&listed.get("chats").unwrap().as_array().unwrap()[0], "id"), app.chat_id);

    let created = app
        .send(
            App::authed("POST", "/chats")
                .header("idempotency-key", "chat-create-key-00001")
                .json(&json!({"workspaceId": "workspace-1"})),
        )
        .await;
    assert_eq!(created.status, 201);

    // TS renames the chat here (PATCH /chats/{id} → 200). Chat rename is a v0.2 route, so the
    // step is recorded as a gap in the ledger (server.json, partial) rather than inverted.

    let stream = app.start_turn("turn-start-key-000001").await;
    assert_eq!(calls_with(&app.calls, "turn:"), vec![format!("turn:{}:Hello", app.chat_id)]);

    let status = app.get(&format!("/streams/{stream}")).await;
    assert_eq!(status.status, 200);
    assert_eq!(text(&status.json().unwrap(), "state"), "running");

    app.now.store(10_000, Ordering::SeqCst);
    publish_approval(&app, &stream, None);
    let snapshot = app.get(&format!("/streams/{stream}/approval")).await;
    assert_eq!(snapshot.status, 200);
    assert_eq!(
        snapshot.json().unwrap(),
        json!({
            "approval": {
                "approvalId": "approval-1",
                "streamId": stream.as_str(),
                "chatId": app.chat_id.as_str(),
                "summary": "Run a reviewed command",
                "toolCallId": "tool-1",
                "toolName": "bash",
                "expiresAt": EXPECTED_EXPIRES_AT,
                "canAllow": false,
            }
        })
    );

    let events = app.get(&format!("/streams/{stream}/events?after=1")).await;
    assert_eq!(events.status, 200);
    let body = sse_text(events).await;
    assert!(body.contains("id: 2"), "{body}");

    // TS queues a follow-up through POST /streams/{id}/inputs (200, exact body). Stream inputs
    // are v0.2; the step is a recorded gap in server.json.

    let approved = app
        .send(
            App::authed("POST", "/approvals/approval-1/respond")
                .header("idempotency-key", "approval-key-0000001")
                .json(&json!({"decision": "deny"})),
        )
        .await;
    assert_eq!(approved.status, 200, "{:?}", approved.json());
    assert_eq!(text(&approved.json().unwrap(), "decision"), "deny");

    let cancelled = app
        .send(
            App::authed("POST", &format!("/streams/{stream}/cancel"))
                .header("idempotency-key", "cancel-stream-key-0001"),
        )
        .await;
    assert_eq!(cancelled.status, 202);
    assert_eq!(
        calls_with(&app.calls, "approval:"),
        vec![format!("approval:{}:approval-1:deny", owner_document(DEVICE, &stream))]
    );
    assert_eq!(calls_with(&app.calls, "cancel:"), vec![format!("cancel:{}:{stream}", owner_document(DEVICE, &stream))]);
}

/// ts: approval responses accept an allow scope and reject malformed scopes
#[tokio::test]
async fn approval_responses_accept_an_allow_scope_and_reject_malformed_scopes() {
    let app = App::new(Options::with(&["chat:read", "chat:write", "approval:respond"])).await;
    let stream = app.start_turn("turn-start-key-000001").await;
    let scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Always];
    publish_approval(&app, &stream, Some(scopes));
    let mut key = 0;
    let mut respond = |body: Value| {
        key += 1;
        App::authed("POST", "/approvals/approval-1/respond")
            .header("idempotency-key", &format!("approval-scope-key-{key:04}"))
            .json(&body)
    };
    for invalid in [
        json!({"decision": "deny", "scope": "always"}),
        json!({"decision": "allow", "scope": "forever"}),
        json!({"decision": "allow", "scope": null}),
        json!({"decision": "allow", "scope": "chat", "remember": true}),
    ] {
        let rejected = app.send(respond(invalid.clone())).await;
        assert_eq!(rejected.status, 400, "{invalid:?}");
        assert_eq!(error_code(&rejected), "invalid_request");
    }
    assert!(calls_with(&app.calls, "approval:").is_empty());

    let allowed = app.send(respond(json!({"decision": "allow", "scope": "always"}))).await;
    assert_eq!(allowed.status, 200, "{:?}", allowed.json());
    assert_eq!(
        allowed.json().unwrap(),
        json!({
            "approvalId": "approval-1",
            "decision": "allow",
            "scope": "always",
            "resolvedAt": "1970-01-01T00:00:05.000Z",
        })
    );
    // TS answers the same approval again with a plain allow (its fake keeps it pending); the
    // real service resolved approval-1, so the plain allow answers a fresh approval.
    publish_approval_id(&app, &stream, "approval-2", None);
    let plain = app
        .send(
            App::authed("POST", "/approvals/approval-2/respond")
                .header("idempotency-key", "approval-scope-key-plain")
                .json(&json!({"decision": "allow"})),
        )
        .await;
    assert_eq!(plain.status, 200, "{:?}", plain.json());
    assert!(plain.json().unwrap().get("scope").is_none());
    let owner = owner_document(DEVICE, &stream);
    assert_eq!(
        calls_with(&app.calls, "approval:"),
        vec![format!("approval:{owner}:approval-1:allow:always"), format!("approval:{owner}:approval-2:allow")]
    );
}

/// rust-only: a retried approval response replays the recorded answer after the approval was
/// resolved (TS runs chat access and the capability check inside the idempotent action).
#[tokio::test]
async fn a_retried_approval_response_replays_the_recorded_answer() {
    let app = App::new(Options::with(&["chat:read", "chat:write", "approval:respond"])).await;
    let stream = app.start_turn("turn-start-key-000001").await;
    publish_approval(&app, &stream, None);
    let respond = || {
        App::authed("POST", "/approvals/approval-1/respond")
            .header("idempotency-key", "approval-retry-key-0001")
            .json(&json!({"decision": "allow"}))
    };
    let first = app.send(respond()).await;
    assert_eq!(first.status, 200, "{:?}", first.json());
    app.now.store(6_000, Ordering::SeqCst);
    let retried = app.send(respond()).await;
    assert_eq!(retried.status, 200, "{:?}", retried.json());
    assert_eq!(retried.json().unwrap(), first.json().unwrap());
    assert_eq!(calls_with(&app.calls, "approval:").len(), 1);

    // A different key for the resolved approval is not a replay.
    let fresh = app
        .send(
            App::authed("POST", "/approvals/approval-1/respond")
                .header("idempotency-key", "approval-retry-key-0002")
                .json(&json!({"decision": "allow"})),
        )
        .await;
    assert_eq!(fresh.status, 409);
    assert_eq!(error_code(&fresh), "approval_expired");
}

/// ts: successful JSON reads negotiate gzip and revalidation only when the client opts in
#[tokio::test]
async fn successful_json_reads_negotiate_gzip_and_revalidation_only_when_the_client_opts_in() {
    let app = App::new(Options { extra_messages: 38, ..Options::with(&["chat:read", "chat:write"]) }).await;
    let path = format!("/chats/{}", app.chat_id);
    let get = |headers: &[(&str, &str)]| {
        let mut request = App::authed("GET", &path);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        app.send(request)
    };
    let plain = get(&[]).await;
    assert_eq!(plain.status, 200);
    assert!(matches!(plain.body, ReplyBody::Full(_)));
    assert_eq!(plain.header("content-encoding"), None);
    let transcript = plain.json().unwrap();
    assert_eq!(transcript.get("messages").and_then(Value::as_array).map(Vec::len), Some(40));
    let identity = plain.body_bytes();
    assert!(identity.len() > 1024);
    let etag = plain.header("etag").unwrap().to_owned();

    let compressed = get(&[("accept-encoding", "gzip, deflate, br")]).await;
    assert_eq!(compressed.status, 200);
    assert_eq!(compressed.header("content-encoding"), Some("gzip"));
    let ReplyBody::Gzip(encoded) = &compressed.body else { panic!("a gzip body") };
    assert!(encoded.len() < identity.len() / 2);
    assert_eq!(compressed.json().unwrap(), transcript);
    assert_eq!(compressed.header("etag"), Some(etag.as_str()));

    for accept in ["identity", "gzip;q=0, identity", "*;q=0"] {
        let identity = get(&[("accept-encoding", accept)]).await;
        assert_eq!(identity.header("content-encoding"), None, "{accept}");
        assert_eq!(identity.json().unwrap(), transcript);
    }

    let not_modified = get(&[("if-none-match", &format!("\"other\", {etag}"))]).await;
    assert_eq!(not_modified.status, 304);
    assert!(not_modified.body_bytes().is_empty());
    assert_eq!(not_modified.header("etag"), Some(etag.as_str()));
    let stale = get(&[("if-none-match", "W/\"stale\"")]).await;
    assert_eq!(stale.status, 200);
    assert_eq!(stale.json().unwrap(), transcript);

    let missing = app
        .send(
            App::authed("GET", &format!("/chats/{}/unknown-route", app.chat_id))
                .header("accept-encoding", "gzip")
                .header("if-none-match", "*"),
        )
        .await;
    assert_eq!(missing.status, 404);
    assert_eq!(missing.header("content-encoding"), None);
    assert_eq!(missing.header("etag"), None);
}

/// ts: authenticated usage returns privacy-safe Mac aggregates with a bounded range
#[tokio::test]
async fn authenticated_usage_returns_privacy_safe_mac_aggregates_with_a_bounded_range() {
    let app = App::new(Options::with(&["server:read"])).await;
    let response = app.get("/usage?range=30d").await;
    assert_eq!(response.status, 200);
    let summary = response.json().unwrap();
    assert_eq!(text(&summary, "range"), "30d");
    assert_eq!(summary.get("totals").and_then(|t| t.get("requests")).and_then(Value::as_f64), Some(12.0));
    assert!(!aiden_json::to_string(&summary).contains("chatId"));

    let month = app.get("/usage?range=month").await;
    assert_eq!(month.status, 200);
    assert_eq!(text(&month.json().unwrap(), "range"), "month");

    let invalid = app.get("/usage?range=forever").await;
    assert_eq!(invalid.status, 400);
}

/// ts: revoked and capability-limited credentials fail with stable classifications
#[tokio::test]
async fn revoked_and_capability_limited_credentials_fail_with_stable_classifications() {
    for (auth, code) in [
        (Auth::Revoked, "credential_revoked"),
        (Auth::Denied, "capability_denied"),
        (Auth::Invalid, "authentication_required"),
    ] {
        let app = App::new(Options { auth, ..Options::default() }).await;
        assert_eq!(error_code(&app.get("/server").await), code);
    }
}

/// ts: a lead chat's internal chat audience is never reachable over HTTP
#[tokio::test]
async fn a_lead_chat_s_internal_chat_audience_is_never_reachable_over_http() {
    let app = App::new(Options {
        device_id: "chat:lead-1".to_owned(),
        ..Options::with(&["server:read", "chat:read", "chat:write"])
    })
    .await;
    let response = app.get("/server").await;
    assert_eq!(response.status, 401);
    assert_eq!(error_code(&response), "authentication_required");
}

/// A body whose read lands after the device was revoked.
struct RevokingBody {
    bytes: Vec<u8>,
    blocked: Arc<App>,
}

impl BodySource for RevokingBody {
    fn read(&mut self, _limit: usize) -> aiden_remote_host::util::BoxFut<'_, aiden_remote_host::HostResult<Vec<u8>>> {
        self.blocked.devices.blocked.store(true, Ordering::SeqCst);
        let bytes = std::mem::take(&mut self.bytes);
        Box::pin(async move { Ok(bytes) })
    }
}

/// ts: a body stalled across revocation cannot admit a turn after authorization is blocked
#[tokio::test]
async fn a_body_stalled_across_revocation_cannot_admit_a_turn_after_authorization_is_blocked() {
    let app = Arc::new(App::new(Options::with(&["chat:write"])).await);
    let mut request = App::authed("POST", &format!("/chats/{}/turns", app.chat_id))
        .header("content-type", "application/json")
        .header("idempotency-key", "turn-stalled-revocation-0001");
    request.body = Box::new(RevokingBody { bytes: b"{}".to_vec(), blocked: app.clone() });
    let result = app.send(request).await;
    assert_eq!(result.status, 403);
    assert_eq!(error_code(&result), "credential_revoked");
    assert!(calls_with(&app.calls, "turn:").is_empty());
}

/// ts: pairing rejects duplicate JSON fields, browser origins, and oversized bodies
#[tokio::test]
async fn pairing_rejects_duplicate_json_fields_browser_origins_and_oversized_bodies() {
    let app = App::new(Options::default()).await;
    let duplicate = app
        .send(
            App::anon("POST", "/pairing/exchange").header("content-type", "application/json").raw_body(
                format!("{{\"secret\":\"{}\",\"secret\":\"{}\"}}", "x".repeat(43), "y".repeat(43)).into_bytes(),
            ),
        )
        .await;
    assert_eq!(duplicate.status, 400);
    assert_eq!(error_code(&duplicate), "invalid_request");

    let browser = app.send(App::anon("GET", "/health").header("origin", "https://attacker.example")).await;
    assert_eq!(browser.status, 403);

    let oversized =
        app.send(App::anon("POST", "/pairing/exchange").json(&json!({"value": "x".repeat(1_048_576).as_str()}))).await;
    assert_eq!(oversized.status, 413);
    assert_eq!(error_code(&oversized), "payload_too_large");
    assert_eq!(app.logs.lock().unwrap().len(), 3);
}

/// ts: manual pairing bootstrap is bounded, origin-rejecting, and does not accept input
#[tokio::test]
async fn manual_pairing_bootstrap_is_bounded_origin_rejecting_and_does_not_accept_input() {
    let app = App::new(Options::default()).await;
    app.open_pairing();
    let response = app
        .send(
            App::anon("POST", "/pairing/manual-bootstrap")
                .header("content-type", "application/json")
                .raw_body(b"{}".to_vec()),
        )
        .await;
    assert_eq!(response.status, 200, "{:?}", response.json());
    let body = response.json().unwrap();
    assert_eq!(text(&body, "kind"), "aiden-manual-pairing-v1");
    assert!(body.get("secret").is_none());
    assert!(body.get("manualCode").is_none());

    let with_input = app
        .send(
            App::anon("POST", "/pairing/manual-bootstrap")
                .header("content-type", "application/json")
                .raw_body(br#"{"code":"do-not-send-codes"}"#.to_vec()),
        )
        .await;
    assert_eq!(with_input.status, 400);
    assert_eq!(error_code(&with_input), "invalid_request");

    let browser = app
        .send(
            App::anon("POST", "/pairing/manual-bootstrap")
                .header("content-type", "application/json")
                .header("origin", "https://attacker.example")
                .raw_body(b"{}".to_vec()),
        )
        .await;
    assert_eq!(browser.status, 403);
}

/// ts: an outside app's MCP credential is refused by the Remote API like an unknown one
#[tokio::test]
async fn an_outside_app_s_mcp_credential_is_refused_by_the_remote_api_like_an_unknown_one() {
    let capabilities = ["server:read", "chat:read", "chat:write"];
    let phone = App::new(Options { device_type: DeviceType::Iphone, ..Options::with(&capabilities) }).await;
    assert_eq!(phone.get("/chats").await.status, 200);
    let agent = App::new(Options { device_type: DeviceType::Agent, ..Options::with(&capabilities) }).await;
    let response = agent.get("/chats").await;
    assert_eq!(response.status, 401);
    assert_eq!(error_code(&response), "authentication_required");
}

/// ts: unknown routes and query aliases fail without reflecting untrusted input
#[tokio::test]
async fn unknown_routes_and_query_aliases_fail_without_reflecting_untrusted_input() {
    let app = App::new(Options::default()).await;
    let canary = "do-not-reflect-this-secret";
    let response = app.send(App::anon("GET", &format!("/health?value={canary}"))).await;
    assert_eq!(response.status, 400);
    assert!(!String::from_utf8(response.body_bytes()).unwrap().contains(canary));
    let missing = app.send(App::anon("GET", "/missing")).await;
    assert_eq!(error_code(&missing), "not_found");
}

/// ts: request logs carry the HTTP method and a query-free canonical route template
#[tokio::test]
async fn request_logs_carry_the_http_method_and_a_query_free_canonical_route_template() {
    let app = App::new(Options::with(&["chat:read"])).await;
    let denied =
        app.send(App::anon("GET", &format!("/chats/{}", app.chat_id)).header("aiden-protocol-version", "1")).await;
    assert_eq!(denied.status, 401);
    let entry = app.last_log();
    assert_eq!(entry.method, "GET");
    assert_eq!(entry.route, "chat");
    assert_eq!(entry.route_path.as_deref(), Some("/chats/:id"));
    assert!(!format!("{:?}", app.logs.lock().unwrap()).contains(&app.chat_id));

    let listed = app.get("/chats?workspaceId=workspace-1").await;
    assert_eq!(listed.status, 200);
    let entry = app.last_log();
    assert_eq!(entry.method, "GET");
    assert_eq!(entry.route_path.as_deref(), Some("/chats"));
    let logs = format!("{:?}", app.logs.lock().unwrap());
    assert!(!logs.contains("workspaceId"));
    assert!(!logs.contains('?'));

    let missing = app.send(App::anon("GET", "/missing")).await;
    assert_eq!(missing.status, 404);
    let entry = app.last_log();
    assert_eq!(entry.method, "GET");
    assert_eq!(entry.route, "unknown");
    assert_eq!(entry.route_path, None);
    assert!(!format!("{:?}", app.logs.lock().unwrap()).contains("/missing"));
}

/// `concreteRequestPath(template)`.
pub fn concrete_request_path(template: &str) -> String {
    let mut index = 0;
    template
        .split('/')
        .map(|segment| {
            if !segment.starts_with(':') {
                return segment.to_owned();
            }
            index += 1;
            if template.starts_with("/live/sessions/") {
                return if segment == ":id" { format!("live_{}", "l".repeat(20)) } else { "events".to_owned() };
            }
            match segment {
                ":fileId" => format!("file_{}", "f".repeat(43)),
                ":attachmentId" => format!("att_{}", "a".repeat(43)),
                ":avatarRevision" => format!("avatar_revision_{}", "a".repeat(32)),
                ":jobId" if template.contains("/jobs/") => "job_0000000a".to_owned(),
                ":segment" | ":offset" => "0".to_owned(),
                ":token" => "t".repeat(43),
                ":attachmentName" => format!("x{index}.png"),
                ":kind" if template.contains("/open-work/") || template.contains("/peer-exchanges/") => {
                    "source".to_owned()
                }
                ":action" if template.contains("/git/") => "review".to_owned(),
                ":action" if template.contains("/fork-summary/") => "retry".to_owned(),
                ":action" => "run".to_owned(),
                _ => format!("x{index}"),
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// ts: every declared remote route template resolves to its own label and exact routePath
#[tokio::test]
async fn every_declared_remote_route_template_resolves_to_its_own_label_and_exact_routepath() {
    let app = App::new(Options::with(&["chat:read", "chat:write", "schedule:read", "schedule:write"])).await;
    let mut failures = Vec::new();
    for (label, templates) in aiden_remote_proto::ROUTE_TEMPLATES {
        if *label == RouteLabel::Unknown {
            continue;
        }
        for template in *templates {
            let path = concrete_request_path(template);
            let mut resolved = false;
            for method in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
                app.send(App::anon(method, &path)).await;
                let entry = app.last_log();
                if entry.route == label.as_str() && entry.route_path.as_deref() == Some(*template) {
                    assert_eq!(
                        remote_route_template(*label, &path).as_deref(),
                        Some(*template),
                        "{label:?} {template}"
                    );
                    resolved = true;
                    break;
                }
            }
            if !resolved {
                failures.push(format!("{}: {template} (instantiated as {path})", label.as_str()));
            }
        }
    }
    assert_eq!(
        failures,
        Vec::<String>::new(),
        "a declared template with no matching router route is a mistranscription"
    );
}

/// ts: the opt-in health descriptor identifies the host; the default body is unchanged
#[tokio::test]
async fn the_opt_in_health_descriptor_identifies_the_host_the_default_body_is_unchanged() {
    let app = App::new(Options::default()).await;
    assert_eq!(app.send(App::anon("GET", "/health")).await.json().unwrap(), json!({"ok": true, "protocolVersion": 1}));
    let detail = app.send(App::anon("GET", "/health?detail=host")).await;
    assert_eq!(detail.status, 200);
    assert_eq!(
        detail.json().unwrap(),
        json!({
            "ok": true,
            "protocolVersion": 1,
            "instanceId": "instance-1",
            "displayName": "Studio Mac",
            "platform": "mac",
            "contractRevision": f64::from(CONTRACT_REVISION),
            "pairingRequests": false,
        })
    );
    for query in ["detail=full", "detail=host&x=1", "verbose"] {
        assert_eq!(app.send(App::anon("GET", &format!("/health?{query}"))).await.status, 400, "{query}");
    }
}

/// ts: the messages window is offered to every device and validates its query
#[tokio::test]
async fn the_messages_window_is_offered_to_every_device_and_validates_its_query() {
    let app = App::new(Options { extra_messages: 8, ..Options::with(&["server:read", "chat:read"]) }).await;
    let server = app.get("/server").await.json().unwrap();
    let features: Vec<&str> =
        server.get("features").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_str).collect();
    for feature in ["chat-messages-window-v1", "chat-messages-window-metadata-v1", "chat-visuals-v1"] {
        assert!(features.contains(&feature), "{feature}");
    }

    let page = app.get(&format!("/chats/{}/messages?before=message-fill-7&limit=20", app.chat_id)).await;
    assert_eq!(page.status, 200, "{:?}", page.json());
    let page = page.json().unwrap();
    assert_eq!(text(&page, "chatId"), app.chat_id);
    assert!(text(&page, "revision").starts_with("rev_"));
    assert_eq!(page.get("messages").and_then(Value::as_array).map(Vec::len), Some(9));
    assert_eq!(page.get("hasOlder"), Some(&Value::Bool(false)));
    assert_eq!(text(&page, "workspaceId"), "workspace-1");
    assert_eq!(text(&page, "providerId"), "provider-1");
    assert_eq!(text(&page, "modelId"), "model-1");
    let defaults = app.get(&format!("/chats/{}/messages", app.chat_id)).await;
    assert_eq!(defaults.status, 200);
    assert_eq!(defaults.json().unwrap().get("messages").and_then(Value::as_array).map(Vec::len), Some(10));

    for query in ["limit=201", "limit=0", "limit=abc", "before=", "before=a%20b", "cursor=1", "limit=5&limit=6"] {
        let invalid = app.get(&format!("/chats/{}/messages?{query}", app.chat_id)).await;
        assert_eq!(invalid.status, 400, "{query}");
    }
}

/// ts: revision 65 advertises stream:snapshot-reasons only when streams are wired and gates snapshot reason on the negotiated device capability
#[tokio::test]
async fn revision_65_advertises_stream_snapshot_reasons_only_when_streams_are_wired_and_gates_snapshot_reason_on_the_negotiated_device_capability()
 {
    let unwired =
        App::new(Options { accepts_progress: true, chats: false, ..Options::with(&["server:read", "chat:read"]) })
            .await;
    let server = unwired.get("/server").await.json().unwrap();
    let offered = aiden_json::to_string(server.get("serverCapabilities").unwrap_or(&Value::Null));
    assert!(!offered.contains("stream:snapshot-reasons"));
    let upgrade = unwired
        .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["stream:snapshot-reasons"]})))
        .await;
    assert_eq!(upgrade.status, 404);

    let streams =
        StreamService::new(StreamOptions::new(Arc::new(|| 1_000), Arc::new(|_, _| true), Arc::new(|_, _, _, _| true)))
            .unwrap();
    let fill = |chat_id: &str| {
        let owner = streams.create("device-authorized-12345678", "stream-gap", chat_id, "turn-gap").unwrap();
        for index in 0..2_052 {
            owner.send("chat:delta", &json!({"delta": format!("t{index}").as_str()})).unwrap();
            owner.send("chat:reasoning-delta", &json!({"delta": format!("r{index}").as_str()})).unwrap();
        }
        owner.send("chat:delta", &json!({"reset": true, "delta": "replacement"})).unwrap();
        owner.send("chat:done", &json!({"chat": {"messages": [{"id": "assistant-1", "role": "assistant"}]}})).unwrap();
    };

    let app = App::new(Options { accepts_progress: true, ..Options::with(&["server:read", "chat:read"]) }).await;
    let server = app.get("/server").await.json().unwrap();
    assert!(aiden_json::to_string(server.get("serverCapabilities").unwrap()).contains("stream:snapshot-reasons"));
    let upgrade = app
        .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["stream:snapshot-reasons"]})))
        .await;
    assert_eq!(upgrade.status, 200);
    assert!(aiden_json::to_string(&upgrade.json().unwrap()).contains("stream:snapshot-reasons"));

    for negotiated in [false, true] {
        let capabilities: &[&'static str] = if negotiated {
            &["server:read", "chat:read", "stream:snapshot-reasons"]
        } else {
            &["server:read", "chat:read"]
        };
        let app = App::new(Options {
            streams: Some(streams.clone()),
            accepts_progress: negotiated,
            ..Options::with(capabilities)
        })
        .await;
        if !negotiated {
            // Every fixture seeds the same chat id, so one journal serves both devices.
            fill(&app.chat_id);
        }
        let response = app.get("/streams/stream-gap/events?after=1").await;
        assert_eq!(response.status, 200);
        let events = sse_events(&sse_text(response).await);
        let snapshots: Vec<&Value> = events.iter().filter(|e| text(e, "type") == "snapshot").collect();
        assert_eq!(snapshots.len(), 2, "synthetic gap snapshot + retained provider reset snapshot");
        let reason = |event: &Value| event.get("payload").and_then(|p| p.get("reason")).cloned();
        if negotiated {
            assert_eq!(reason(snapshots[0]), Some(Value::from("gap")));
            assert_eq!(reason(snapshots[1]), Some(Value::from("reset")));
        } else {
            assert_eq!(reason(snapshots[0]), None);
            assert_eq!(reason(snapshots[1]), None);
        }
        assert_eq!(text(events.last().unwrap(), "type"), "done");
    }
}

/// ts: revision 71: /server names its host, a desktop unless the host says it is a server
#[tokio::test]
async fn revision_71_server_names_its_host_a_desktop_unless_the_host_says_it_is_a_server() {
    for (platform, kind) in [("darwin", "desktop"), ("linux", "server"), ("other", "desktop")] {
        let app = App::new(Options { host_platform: platform, host_kind: kind, ..Options::default() }).await;
        let server = app.get("/server").await.json().unwrap();
        assert_eq!(server.get("host").unwrap(), &json!({"platform": platform, "kind": kind}));
    }
}

/// rust-only: two turns started on one chat at once admit exactly one, and the refused turn
/// saves no user message (TS reserves the chat with `beginSurfaceGeneration` before appending).
#[tokio::test]
async fn concurrent_turns_on_one_chat_admit_one_and_save_one_user_message() {
    let app = App::new(Options::with(&["chat:read", "chat:write"])).await;
    app.turns.start_delay_ms.store(200, Ordering::SeqCst);
    let turn = |key: &str| {
        app.send(
            App::authed("POST", &format!("/chats/{}/turns", app.chat_id))
                .header("idempotency-key", key)
                .json(&json!({"text": "Hello"})),
        )
    };
    let (first, second) = tokio::join!(turn("turn-race-key-0000001"), turn("turn-race-key-0000002"));
    let mut statuses = vec![first.status, second.status];
    statuses.sort_unstable();
    assert_eq!(statuses, vec![202, 409]);
    let refused = if first.status == 409 { &first } else { &second };
    assert_eq!(error_code(refused), "turn_already_active");
    let chat = app.store.get(&app.chat_id).unwrap().unwrap();
    let users = chat
        .get("messages")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .count();
    // The seeded exchange's user message plus exactly one admitted turn.
    assert_eq!(users, 2);
    assert_eq!(calls_with(&app.calls, "turn:").len(), 1);
}

/// ts: stream inputs advertise the run-input feature and gate on chat:write
#[tokio::test]
async fn stream_inputs_advertise_the_run_input_feature_and_gate_on_chat_write() {
    let app = App::new(Options {
        capabilities: vec!["server:read", "chat:read", "chat:write"],
        submit_input: true,
        ..Options::default()
    })
    .await;
    let server = app.get("/server").await.json().unwrap();
    let features: Vec<&str> =
        server.get("features").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_str).collect();
    assert!(features.contains(&"chat-run-input-v1"));
    let stream = app.start_turn("input-turn-key-0001").await;

    let missing_key = app
        .send(
            App::authed("POST", &format!("/streams/{stream}/inputs")).json(&json!({ "mode": "steer", "text": "Now." })),
        )
        .await;
    assert_eq!(missing_key.status, 400);
    assert!(calls_with(&app.calls, "input:").is_empty());

    let admitted = app
        .send(
            App::authed("POST", &format!("/streams/{stream}/inputs"))
                .header("idempotency-key", "input-steer-key-0001")
                .json(&json!({ "mode": "steer", "text": "Prefer the cached path." })),
        )
        .await;
    assert_eq!(admitted.status, 200, "{:?}", admitted.json());
    let receipt = admitted.json().unwrap();
    assert_eq!(text(&receipt, "status"), "admitted");
    assert_eq!(text(&receipt, "queue"), "steer");
    assert_eq!(receipt.get("committed"), Some(&Value::Bool(true)));
    assert_eq!(calls_with(&app.calls, "input:").len(), 1);

    let read_only =
        App::new(Options { capabilities: vec!["server:read", "chat:read"], submit_input: true, ..Options::default() })
            .await;
    let denied = read_only
        .send(
            App::authed("POST", "/streams/stream-1/inputs")
                .header("idempotency-key", "input-readonly-key-01")
                .json(&json!({ "mode": "steer", "text": "Denied." })),
        )
        .await;
    assert_eq!(denied.status, 403);
    assert!(calls_with(&read_only.calls, "input:").is_empty());

    let unavailable = App::new(Options::with(&["server:read", "chat:read", "chat:write"])).await;
    let server = unavailable.get("/server").await.json().unwrap();
    let features: Vec<&str> =
        server.get("features").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_str).collect();
    assert!(!features.contains(&"chat-run-input-v1"));
    let missing = unavailable
        .send(
            App::authed("POST", "/streams/stream-1/inputs")
                .header("idempotency-key", "input-absent-key-0001")
                .json(&json!({ "mode": "queue", "text": "Not wired." })),
        )
        .await;
    assert_eq!(missing.status, 404);
}

/// ts: oversized JSON projections fail safely before success headers are committed
#[tokio::test]
async fn oversized_json_projections_fail_safely_before_success_headers_are_committed() {
    let app = App::new(Options::with(&["chat:read"])).await;
    let meta = || aiden_chats::store::AppendMeta { auto_title: false, ..Default::default() };
    for index in 0..6 {
        app.store
            .append_message(
                &app.chat_id,
                &json!({
                    "id": format!("message-huge-{index}"),
                    "role": "user",
                    "content": "x".repeat(200_000),
                    "createdAt": 4_000.0 + index as f64,
                }),
                meta(),
            )
            .unwrap();
    }
    let response = app.get(&format!("/chats/{}", app.chat_id)).await;
    let body = response.body_bytes();
    assert_eq!(response.status, 413);
    let error = aiden_json::parse(std::str::from_utf8(&body).unwrap()).unwrap();
    assert_eq!(error.get("error").and_then(|e| e.get("code")).and_then(Value::as_str), Some("payload_too_large"));
    assert!(body.len() < aiden_remote_proto::MAX_JSON_RESPONSE_BYTES);
    assert_eq!(response.header("content-length"), Some(body.len().to_string().as_str()));
}

/// ts: chat classification failures normalize retained chat, stream, SSE, and approval identifiers
#[tokio::test]
async fn chat_classification_failures_normalize_retained_chat_stream_sse_and_approval_identifiers() {
    use crate::support::Classification;
    for chat_classification in [Classification::Missing, Classification::Error] {
        let app = App::new(Options {
            classification_gate: true,
            ..Options::with(&["chat:read", "chat:write", "approval:respond"])
        })
        .await;
        // The retained stream and its approval exist; then the chat stops classifying.
        let stream = app.start_turn("classification-turn-key-01").await;
        publish_approval(&app, &stream, None);
        *app.classification.as_ref().unwrap().mode.lock().unwrap() = chat_classification;
        let label = format!("{chat_classification:?}");

        let chat = app.send(App::authed("GET", &format!("/chats/{}", app.chat_id))).await;
        assert_eq!(chat.status, 404, "{label}");
        assert_eq!(error_code(&chat), "not_found", "{label}");

        let status = app.send(App::authed("GET", &format!("/streams/{stream}"))).await;
        assert_eq!(status.status, 404, "{label}");
        assert_eq!(error_code(&status), "not_found", "{label}");

        let events = app.send(App::authed("GET", &format!("/streams/{stream}/events"))).await;
        assert_eq!(events.status, 404, "{label}");
        assert_eq!(error_code(&events), "not_found", "{label}");

        let approval_snapshot = app.send(App::authed("GET", &format!("/streams/{stream}/approval"))).await;
        assert_eq!(approval_snapshot.status, 404, "{label}");
        assert_eq!(error_code(&approval_snapshot), "not_found", "{label}");

        let cancel = app
            .send(
                App::authed("POST", &format!("/streams/{stream}/cancel"))
                    .header("idempotency-key", &format!("classification-{label}-cancel")),
            )
            .await;
        assert_eq!(cancel.status, 404, "{label}");
        assert_eq!(error_code(&cancel), "not_found", "{label}");

        let approval = app
            .send(
                App::authed("POST", "/approvals/approval-1/respond")
                    .header("idempotency-key", &format!("classification-{label}-approval"))
                    .json(&json!({"decision": "deny"})),
            )
            .await;
        assert_eq!(approval.status, 409, "{label}");
        assert_eq!(error_code(&approval), "approval_expired", "{label}");

        let calls = app.calls.lock().unwrap().clone();
        for prefix in ["chat-get:", "events:", "cancel:", "approval:"] {
            assert!(!calls.iter().any(|call| call.starts_with(prefix)), "{label}: {prefix} in {calls:?}");
        }
    }
}

/// The `/server` feature tokens.
async fn features(app: &App) -> Vec<String> {
    let server = app.get("/server").await.json().unwrap();
    server
        .get("features")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// The chat's current revision (`If-Match`).
async fn revision_of(app: &App) -> String {
    let chat = app.get(&format!("/chats/{}", app.chat_id)).await.json().unwrap();
    chat.get("revision").and_then(Value::as_str).unwrap().to_owned()
}

/// ts: forking is advertised with the host wiring and needs a revision and an idempotency key
#[tokio::test]
async fn forking_is_advertised_with_the_host_wiring_and_needs_a_revision_and_an_idempotency_key() {
    use crate::support::ForkMode;
    let fork_body = json!({"messageId": "message-assistant-1", "position": "after"});
    let key = "fork-key-000000000001";
    let fork = |app: &App, revision: Option<&str>, key: Option<&str>| {
        let mut request = App::authed("POST", &format!("/chats/{}/fork", app.chat_id)).json(&fork_body);
        if let Some(revision) = revision {
            request = request.header("if-match", revision);
        }
        if let Some(key) = key {
            request = request.header("idempotency-key", key);
        }
        request
    };
    let writer = ["server:read", "chat:read", "chat:write"];

    let none = App::new(Options::with(&writer)).await;
    let tokens = features(&none).await;
    assert!(!tokens.iter().any(|t| t == "chat-fork-v1"));
    assert!(!tokens.iter().any(|t| t == "chat-fork-summary-v1"));
    let revision = revision_of(&none).await;
    let reply = none.send(fork(&none, Some(&revision), Some(key))).await;
    assert_eq!(reply.status, 404);

    let plain = App::new(Options { forks: Some(ForkMode::Plain), ..Options::with(&writer) }).await;
    let tokens = features(&plain).await;
    assert!(tokens.iter().any(|t| t == "chat-fork-v1"));
    assert!(!tokens.iter().any(|t| t == "chat-fork-summary-v1"));
    let revision = revision_of(&plain).await;
    for (missing_revision, missing_key) in [(Some(revision.as_str()), None), (None, Some(key))] {
        let reply = plain.send(fork(&plain, missing_revision, missing_key)).await;
        assert_eq!(reply.status, 400);
        assert_eq!(error_code(&reply), "invalid_request");
    }
    let created = plain.send(fork(&plain, Some(&revision), Some(key))).await;
    assert_eq!(created.status, 201, "{:?}", created.json());
    let body = created.json().unwrap();
    let forked = body.get("chat").unwrap();
    assert_ne!(text(forked, "id"), plain.chat_id);
    assert_eq!(
        forked.get("forkedFrom").and_then(|f| f.get("chatId")).and_then(Value::as_str),
        Some(plain.chat_id.as_str())
    );
    assert_eq!(
        calls_with(&plain.calls, "chat-fork:"),
        [format!("chat-fork:{}:message-assistant-1:after", plain.chat_id)]
    );
    // Summary actions exist only where summaries do.
    let retry = plain.send(App::authed("POST", &format!("/chats/{}/fork-summary/retry", plain.chat_id))).await;
    assert_eq!(retry.status, 404);

    let read_only =
        App::new(Options { forks: Some(ForkMode::Summary), ..Options::with(&["server:read", "chat:read"]) }).await;
    let revision = revision_of(&read_only).await;
    let reply = read_only.send(fork(&read_only, Some(&revision), Some(key))).await;
    assert_eq!(reply.status, 403);
    assert!(calls_with(&read_only.calls, "chat-fork:").is_empty());

    let summary = App::new(Options { forks: Some(ForkMode::Summary), ..Options::with(&writer) }).await;
    assert!(features(&summary).await.iter().any(|t| t == "chat-fork-summary-v1"));
    for action in ["retry", "skip", "cancel"] {
        let reply =
            summary.send(App::authed("POST", &format!("/chats/{}/fork-summary/{action}", summary.chat_id))).await;
        assert_eq!(reply.status, 200, "{action}: {:?}", reply.json());
    }
    let cancelled = summary.send(App::authed("POST", &format!("/chats/{}/fork-summary/cancel", summary.chat_id))).await;
    assert_eq!(cancelled.json().unwrap(), json!({"cancelled": true}));
    let restart = summary.send(App::authed("POST", &format!("/chats/{}/fork-summary/restart", summary.chat_id))).await;
    assert_eq!(restart.status, 404);
    let chat = &summary.chat_id;
    assert_eq!(
        calls_with(&summary.calls, "fork-summary-"),
        [
            format!("fork-summary-retry:{chat}"),
            format!("fork-summary-skip:{chat}"),
            format!("fork-summary-cancel:{chat}"),
            format!("fork-summary-cancel:{chat}"),
        ]
    );
}

/// Publishes the TS fixture's pending question (`q-prompt-1`, one two-option question) on `stream`.
fn publish_question(app: &App, stream: &str) {
    app.turns
        .owner(stream)
        .send(
            "chat:questionnaire",
            &json!({
                "version": 1,
                "promptId": "q-prompt-1",
                "streamId": stream,
                "toolCallId": "tool-2",
                "questions": [{
                    "question": "Which chamfer?",
                    "header": "Chamfer",
                    "multiSelect": false,
                    "options": [
                        { "label": "0.5 mm", "description": "Standard." },
                        { "label": "1.0 mm", "description": "Heavy." },
                    ],
                }],
            }),
        )
        .unwrap();
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// ts: question prompts negotiate, project, and respond under the device grant
#[tokio::test]
async fn question_prompts_negotiate_project_and_respond_under_the_device_grant() {
    let app = App::new(Options {
        accepts_progress: true,
        questions: true,
        ..Options::with(&["server:read", "chat:read", "chat:write", "questions:respond"])
    })
    .await;
    let server = app.get("/server").await.json().unwrap();
    assert!(strings(server.get("features")).contains(&"chat-question-prompts-v1".to_owned()));
    assert!(strings(server.get("capabilities")).contains(&"questions:respond".to_owned()));

    let stream = app.start_turn("turn-start-key-question").await;
    publish_question(&app, &stream);
    let snapshot = app.get(&format!("/streams/{stream}/question")).await;
    assert_eq!(snapshot.status, 200);
    let question = snapshot.json().unwrap().get("question").cloned().unwrap();
    assert_eq!(text(&question, "promptId"), "q-prompt-1");
    let first = question.get("questions").and_then(Value::as_array).unwrap()[0].clone();
    assert_eq!(first.get("options").and_then(Value::as_array).unwrap().len(), 2);

    app.now.store(6_000, Ordering::SeqCst);
    let resolved = app
        .send(
            App::authed("POST", "/questions/q-prompt-1/respond")
                .header("idempotency-key", "question-answer-key-01")
                .json(&json!({
                    "cancelled": false,
                    "answers": [{ "questionIndex": 0, "kind": "option", "answer": "0.5 mm" }],
                })),
        )
        .await;
    assert_eq!(resolved.status, 200, "{:?}", resolved.json());
    assert_eq!(resolved.json().unwrap(), json!({ "promptId": "q-prompt-1", "resolvedAt": "1970-01-01T00:00:06.000Z" }));
    // TS's fake records the device id; the real stream service hands the responder the owner
    // document that names this device and stream.
    assert_eq!(
        calls_with(&app.calls, "question:"),
        vec![format!("question:{}:q-prompt-1:false", owner_document(DEVICE, &stream))]
    );
}

/// ts: question routes fail closed without the grant or the host surface
#[tokio::test]
async fn question_routes_fail_closed_without_the_grant_or_the_host_surface() {
    let no_grant =
        App::new(Options { questions: true, ..Options::with(&["server:read", "chat:read", "chat:write"]) }).await;
    let server = no_grant.get("/server").await.json().unwrap();
    assert!(strings(server.get("features")).contains(&"chat-question-prompts-v1".to_owned()));
    let denied = no_grant
        .send(
            App::authed("POST", "/questions/q-prompt-1/respond")
                .header("idempotency-key", "question-answer-key-02")
                .json(&json!({ "cancelled": true, "answers": [] })),
        )
        .await;
    assert_eq!(denied.status, 403);

    let no_surface = App::new(Options {
        accepts_progress: true,
        questions: false,
        ..Options::with(&["server:read", "chat:read", "chat:write", "questions:respond"])
    })
    .await;
    let server = no_surface.get("/server").await.json().unwrap();
    assert!(!strings(server.get("features")).contains(&"chat-question-prompts-v1".to_owned()));
    let stream = no_surface.start_turn("turn-start-key-question").await;
    let missing = no_surface.get(&format!("/streams/{stream}/question")).await;
    assert_eq!(missing.status, 404);
    let respond_missing = no_surface
        .send(
            App::authed("POST", "/questions/q-prompt-1/respond")
                .header("idempotency-key", "question-answer-key-03")
                .json(&json!({ "cancelled": true, "answers": [] })),
        )
        .await;
    assert_eq!(respond_missing.status, 404);
}

/// ts: a fully wired host tells every device type at most the server feature budget, and desktops keep every token they gate on
#[tokio::test]
async fn a_fully_wired_host_tells_every_device_type_at_most_the_server_feature_budget() {
    use aiden_remote_host::client_capabilities::remote_host_capabilities;
    use aiden_remote_host::state::DeviceType;
    use aiden_remote_server::router::{ServerFeatureSupport, server_features};

    let everything = ServerFeatureSupport::everything();
    let desktop_grants = [
        "chat:read",
        "chat:write",
        "workspace:browse",
        "workspace:manage",
        "bot:read",
        "bot:write",
        "skills:invoke",
        "runs:observe",
        "runs:control",
    ];
    for device_type in [DeviceType::Mac, DeviceType::Linux, DeviceType::Iphone, DeviceType::Ipad, DeviceType::Android] {
        let features = server_features(&device_type, &everything);
        assert!(
            features.len() <= aiden_remote_proto::MAX_SERVER_FEATURES,
            "{device_type:?} hears {} feature tokens; shipped clients refuse more than {}",
            features.len(),
            aiden_remote_proto::MAX_SERVER_FEATURES
        );
        let unique: std::collections::HashSet<&str> = features.iter().copied().collect();
        assert_eq!(unique.len(), features.len(), "{device_type:?}");
        assert_eq!(
            features.contains(&"workspace-clone-v1"),
            matches!(device_type, DeviceType::Mac | DeviceType::Linux),
            "{device_type:?}"
        );
    }
    // Trimming the desktop list must not take away anything a paired Mac can do.
    let all_tokens: std::collections::HashSet<&str> = [DeviceType::Mac, DeviceType::Iphone]
        .into_iter()
        .flat_map(|device_type| server_features(&device_type, &everything))
        .collect();
    for device_type in [DeviceType::Mac, DeviceType::Linux] {
        let announced = remote_host_capabilities(&server_features(&device_type, &everything), &desktop_grants);
        let all: Vec<&str> = all_tokens.iter().copied().collect();
        let unrestricted = remote_host_capabilities(&all, &desktop_grants);
        assert_eq!(announced, unrestricted, "{device_type:?}");
    }
}

/// ts: authenticated workspace CRUD and browser routes preserve the frozen HTTP contract
#[tokio::test]
async fn authenticated_workspace_crud_and_browser_routes_preserve_the_frozen_http_contract() {
    let app =
        App::new(Options { v3: true, ..Options::with(&["workspace:read", "workspace:manage", "workspace:browse"]) })
            .await;
    let listed = app.get("/workspaces").await;
    assert_eq!(listed.status, 200);
    assert_eq!(text(&listed.json().unwrap().get("workspaces").unwrap().as_array().unwrap()[0], "id"), "workspace-1");

    let created = app
        .send(
            App::authed("POST", "/workspaces")
                .header("idempotency-key", "workspace-create-key-0001")
                .json(&json!({"mode": "folderless", "name": "Project"})),
        )
        .await;
    assert_eq!(created.status, 201);

    let revision = format!("rev_{}", "r".repeat(43));
    let updated = app
        .send(
            App::authed("PATCH", "/workspaces/workspace-1")
                .header("if-match", &revision)
                .json(&json!({"confirmedForeground": true, "name": "Renamed"})),
        )
        .await;
    assert_eq!(updated.status, 200);

    let location = format!("loc_{}", "l".repeat(43));
    let cursor = format!("cur_{}", "c".repeat(43));
    let children = app.get(&format!("/workspace-browser/children?location={location}&cursor={cursor}")).await;
    assert_eq!(children.status, 200);
    let selection =
        app.send(App::authed("POST", "/workspace-browser/selections").json(&json!({"location": location}))).await;
    assert_eq!(selection.status, 201);

    let removed = app.send(App::authed("DELETE", "/workspaces/workspace-1").header("if-match", &revision)).await;
    assert_eq!(removed.status, 204);
    assert_eq!(
        *app.calls.lock().unwrap(),
        vec![
            "create:device-authorized-12345678:workspace-create-key-0001".to_owned(),
            format!("update:workspace-1:{revision}"),
            format!("children:device-authorized-12345678:{location}:{cursor}"),
            format!("selection:device-authorized-12345678:{location}"),
            format!("remove:workspace-1:{revision}"),
        ]
    );
}

/// ts: workspace routes reject query aliases, duplicate query keys, and missing mutation preconditions
#[tokio::test]
async fn workspace_routes_reject_query_aliases_duplicate_query_keys_and_missing_mutation_preconditions() {
    let app =
        App::new(Options { v3: true, ..Options::with(&["workspace:read", "workspace:manage", "workspace:browse"]) })
            .await;
    let aliased = app.get("/workspaces?workspaceId=secret").await;
    assert_eq!(aliased.status, 400);
    assert_eq!(error_code(&aliased), "invalid_request");

    let location = format!("loc_{}", "l".repeat(43));
    let duplicate = app.get(&format!("/workspace-browser/children?location={location}&location={location}")).await;
    assert_eq!(duplicate.status, 400);

    let missing_revision = app.send(App::authed("DELETE", "/workspaces/workspace-1")).await;
    assert_eq!(missing_revision.status, 400);

    let encoded_alias = app.get(&format!("/workspace-browser/children?location=loc_%61{}", "a".repeat(42))).await;
    assert_eq!(encoded_alias.status, 400);
}

/// ts: authenticated file index, read, and versioned write routes preserve opaque identifiers
#[tokio::test]
async fn authenticated_file_index_read_and_versioned_write_routes_preserve_opaque_identifiers() {
    let app = App::new(Options { v3: true, ..Options::with(&["files:read", "files:write"]) }).await;
    let file_id = format!("file_{}", "f".repeat(43));
    let index = app.get("/workspaces/workspace-1/files").await;
    assert_eq!(index.status, 200);
    let entries = index.json().unwrap().get("entries").unwrap().clone();
    assert_eq!(text(&entries.as_array().unwrap()[0], "id"), file_id);

    let document = app.get(&format!("/workspaces/workspace-1/files/{file_id}")).await;
    assert_eq!(document.status, 200);
    assert_eq!(text(&document.json().unwrap(), "displayPath"), "Sources/App.swift");

    let saved = app
        .send(
            App::authed("PUT", &format!("/workspaces/workspace-1/files/{file_id}"))
                .json(&json!({"content": "let value = 2\n", "expectedVersion": "a".repeat(64)})),
        )
        .await;
    assert_eq!(saved.status, 200);
    assert_eq!(text(&saved.json().unwrap(), "version"), "b".repeat(64));
    assert_eq!(
        *app.calls.lock().unwrap(),
        vec![
            "files:device-authorized-12345678:workspace-1".to_owned(),
            format!("file-read:device-authorized-12345678:workspace-1:{file_id}"),
            format!("file-write:device-authorized-12345678:workspace-1:{file_id}"),
        ]
    );
}

/// ts: authenticated Git review and confirmed managed-worktree routes preserve mutation preconditions
#[tokio::test]
async fn authenticated_git_review_and_confirmed_managed_worktree_routes_preserve_mutation_preconditions() {
    let app = App::new(Options { v3: true, ..Options::with(&["git:read", "git:write"]) }).await;
    let create_key = "git-worktree-create-key-0001";
    let delete_key = "git-worktree-delete-key-0001";
    let revision = format!("rev_{}", "r".repeat(43));
    let review = app.get("/workspaces/workspace-1/git/review").await;
    assert_eq!(review.status, 200);
    assert_eq!(text(review.json().unwrap().get("result").unwrap(), "kind"), "review");

    let created = app
        .send(
            App::authed("POST", "/workspaces/workspace-1/git/worktrees")
                .header("idempotency-key", create_key)
                .json(&json!({"branch": "feature/mobile", "name": "Mobile", "confirmedForeground": true})),
        )
        .await;
    assert_eq!(created.status, 202);

    let missing_revision = app
        .send(
            App::authed("DELETE", "/workspaces/workspace-2/git/managed-worktree")
                .header("idempotency-key", delete_key)
                .json(&json!({"confirmedForeground": true})),
        )
        .await;
    assert_eq!(missing_revision.status, 400);

    let removed = app
        .send(
            App::authed("DELETE", "/workspaces/workspace-2/git/managed-worktree")
                .header("idempotency-key", delete_key)
                .header("if-match", &revision)
                .json(&json!({"confirmedForeground": true})),
        )
        .await;
    assert_eq!(removed.status, 202);
    assert_eq!(
        *app.calls.lock().unwrap(),
        vec![
            "git-review:device-authorized-12345678:workspace-1".to_owned(),
            format!("git-worktree-create:device-authorized-12345678:workspace-1:{create_key}"),
            format!("git-worktree-delete:device-authorized-12345678:workspace-2:{revision}:{delete_key}"),
        ]
    );
}

/// ts: authenticated scheduled-task routes enforce capability and mutation preconditions
#[tokio::test]
async fn authenticated_scheduled_task_routes_enforce_capability_and_mutation_preconditions() {
    let app = App::new(Options { v3: true, ..Options::with(&["schedule:read", "schedule:write"]) }).await;
    let key = "schedule-action-key-0001";
    let listed = app.get("/scheduled-tasks").await;
    assert_eq!(listed.status, 200);

    let scripts = app.get("/scheduled-tasks/scripts?workspaceId=workspace-1").await;
    assert_eq!(scripts.status, 200);
    let scripts_body = scripts.json().unwrap();
    let first_script = &scripts_body.get("scripts").unwrap().as_array().unwrap()[0];
    assert!(text(first_script, "id").starts_with("script_"));

    let mcp_servers = app.get("/scheduled-tasks/mcp-servers").await;
    assert_eq!(mcp_servers.status, 200);
    assert_eq!(mcp_servers.json().unwrap(), json!({"servers": [{"id": "mcp-1", "name": "GitHub"}]}));

    let created = app
        .send(App::authed("POST", "/scheduled-tasks").header("idempotency-key", key).json(&json!({
            "name": "Daily", "schedule": "0 8 * * *", "timezone": "UTC", "mode": "llm",
            "permission": "read-only", "prompt": "Summarize", "confirmedForeground": true,
        })))
        .await;
    assert_eq!(created.status, 201);

    let missing_revision =
        app.send(App::authed("POST", "/scheduled-tasks/task-1/pause").header("idempotency-key", key)).await;
    assert_eq!(missing_revision.status, 400);

    let paused = app
        .send(
            App::authed("POST", "/scheduled-tasks/task-1/pause")
                .header("idempotency-key", key)
                .header("if-match", "rev-task-1"),
        )
        .await;
    assert_eq!(paused.status, 202);

    let missing_run_revision =
        app.send(App::authed("POST", "/scheduled-tasks/task-1/run").header("idempotency-key", key)).await;
    assert_eq!(missing_run_revision.status, 400);

    let run = app
        .send(
            App::authed("POST", "/scheduled-tasks/task-1/run")
                .header("idempotency-key", key)
                .header("if-match", "rev-task-1"),
        )
        .await;
    assert_eq!(run.status, 202);
    assert_eq!(text(&run.json().unwrap(), "runId"), "run-1");

    let history = app.get("/scheduled-tasks/task-1/runs").await;
    assert_eq!(history.status, 200);
    assert_eq!(
        *app.calls.lock().unwrap(),
        vec![
            "schedule-list:device-authorized-12345678".to_owned(),
            "schedule-scripts:device-authorized-12345678:workspace-1".to_owned(),
            format!("schedule-create:device-authorized-12345678:{key}"),
            format!("schedule-pause:device-authorized-12345678:task-1:rev-task-1:{key}"),
            format!("schedule-run:device-authorized-12345678:task-1:rev-task-1:{key}"),
            "schedule-runs:task-1".to_owned(),
        ]
    );
}

/// ts: the scheduled-notifications feed enforces schedule:read and a strict since cursor
#[tokio::test]
async fn the_scheduled_notifications_feed_enforces_schedule_read_and_a_strict_since_cursor() {
    let app = App::new(Options { v3: true, ..Options::with(&["schedule:read"]) }).await;
    let feed = app.get("/scheduled-tasks/notifications").await;
    assert_eq!(feed.status, 200);
    assert_eq!(feed.json().unwrap(), json!({"notifications": [], "now": 2_000}));
    assert_eq!(*app.calls.lock().unwrap(), vec!["schedule-notifications:".to_owned()]);

    let cursor = app.get("/scheduled-tasks/notifications?since=1700000000000").await;
    assert_eq!(cursor.status, 200);
    assert_eq!(app.calls.lock().unwrap().last().unwrap(), "schedule-notifications:1700000000000");

    for query in [
        "since=-1",
        "since=1.5",
        "since=1e5",
        "since=01",
        "since=",
        "since=1&since=2",
        "since=9999999999999999",
        "since=99999999999999999",
        "other=1",
    ] {
        let rejected = app.get(&format!("/scheduled-tasks/notifications?{query}")).await;
        assert_eq!(rejected.status, 400, "{query}");
    }

    let unscoped = App::new(Options { v3: true, ..Options::with(&["schedule:write"]) }).await;
    assert_eq!(unscoped.get("/scheduled-tasks/notifications").await.status, 403);
}

/// ts: chat progress reads and its dedicated stream require negotiated grants
#[tokio::test]
async fn chat_progress_reads_and_its_dedicated_stream_require_negotiated_grants() {
    let legacy = App::new(Options { v3: true, ..Options::with(&["server:read", "chat:read", "tasks:read"]) }).await;
    let server = legacy.get("/server").await.json().unwrap();
    assert_eq!(strings(server.get("capabilities")), ["server:read", "chat:read"]);
    assert!(server.get("serverCapabilities").is_none());
    assert!(strings(server.get("features")).contains(&"chat-tasks-v1".to_owned()));
    assert!(strings(server.get("features")).contains(&"chat-agents-v1".to_owned()));

    assert_eq!(legacy.get("/chats/chat-1/tasks").await.status, 403);
    assert_eq!(legacy.get("/chats/chat-1/progress/events?after=0").await.status, 403);
    assert!(!legacy.calls.lock().unwrap().iter().any(|call| call.starts_with("task-snapshot:")));
    assert!(!legacy.calls.lock().unwrap().iter().any(|call| call.starts_with("progress-events:")));

    let negotiated = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "tasks:read", "agents:read"])
    })
    .await;
    let server = negotiated.get("/server").await.json().unwrap();
    let advertised = strings(server.get("serverCapabilities"));
    assert!(advertised.contains(&"tasks:read".to_owned()));
    assert!(advertised.contains(&"agents:read".to_owned()));

    let tasks = negotiated.get("/chats/chat-1/tasks").await;
    assert_eq!(tasks.status, 200);
    assert_eq!(
        tasks.json().unwrap(),
        json!({
            "version": 1,
            "chatId": "chat-1",
            "availability": "ready",
            "epoch": "epoch_fixture_01",
            "revision": 3,
            "updatedAt": "1970-01-01T00:00:04.000Z",
            "tasks": [],
        })
    );

    let agents = negotiated.get("/chats/chat-1/agents").await;
    assert_eq!(agents.status, 200);
    assert_eq!(
        agents.json().unwrap(),
        json!({
            "version": 1,
            "chatId": "chat-1",
            "availability": "ready",
            "epoch": "epoch_fixture_01",
            "revision": 2,
            "updatedAt": "1970-01-01T00:00:04.000Z",
            "agents": [],
        })
    );

    let historical = negotiated.get("/chats/chat-1/agents?turnId=turn-archive").await;
    assert_eq!(historical.status, 200);
    assert_eq!(text(&historical.json().unwrap(), "turnId"), "turn-archive");
    assert!(negotiated.calls.lock().unwrap().contains(&"agent-roster:chat-1:turn-archive".to_owned()));

    assert_eq!(negotiated.get("/chats/chat-1/agents?turnId=turn-1&turnId=turn-2").await.status, 400);

    let events = negotiated.get("/chats/chat-1/progress/events?after=7").await;
    assert_eq!(events.status, 200);
    assert!(negotiated.calls.lock().unwrap().contains(&"progress-events:chat-1:7:tasks:read,agents:read".to_owned()));
}

/// ts: progress stream forwards only the granted progress projections
#[tokio::test]
async fn progress_stream_forwards_only_the_granted_progress_projections() {
    let app = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "tasks:read"])
    })
    .await;
    let response = app.get("/chats/chat-1/progress/events").await;
    assert_eq!(response.status, 200);
    assert!(app.calls.lock().unwrap().contains(&"progress-events:chat-1:0:tasks:read".to_owned()));
}

/// ts: post-pairing capability upgrade accepts only the progress vocabulary
#[tokio::test]
async fn post_pairing_capability_upgrade_accepts_only_the_progress_vocabulary() {
    let app = App::new(Options { v3: true, ..Options::default() }).await;
    let response = app
        .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["tasks:read", "agents:read"]})))
        .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.json().unwrap(), json!({"capabilities": ["server:read", "tasks:read", "agents:read"]}));
    assert_eq!(
        *app.calls.lock().unwrap(),
        vec!["device-capabilities:device-authorized-12345678:tasks:read,agents:read".to_owned()]
    );

    for accepts in [
        json!(["bot:read"]),
        json!(["chat:write"]),
        json!(["server:read"]),
        json!(["tasks:read", "tasks:read"]),
        json!(["unknown:read"]),
        json!([]),
    ] {
        let rejected = app.send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": accepts}))).await;
        assert_eq!(rejected.status, 400, "{accepts:?}");
    }
    let unexpected = app
        .send(
            App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["tasks:read"], "deviceId": "other"})),
        )
        .await;
    assert_eq!(unexpected.status, 400);
    assert_eq!(
        *app.calls.lock().unwrap(),
        vec!["device-capabilities:device-authorized-12345678:tasks:read,agents:read".to_owned()]
    );
}

/// ts: chat skills route gates on negotiated skills:invoke and advertises its feature
#[tokio::test]
async fn chat_skills_route_gates_on_negotiated_skills_invoke_and_advertises_its_feature() {
    let legacy = App::new(Options { skills: true, ..Options::with(&["server:read", "chat:read"]) }).await;
    let server = legacy.get("/server").await.json().unwrap();
    assert!(
        strings(server.get("features")).contains(&"chat-skills-v1".to_owned()),
        "the feature advertises the host wiring even before a device negotiates the grant"
    );
    let denied = legacy.get("/chats/chat-1/skills").await;
    assert_eq!(denied.status, 403);
    assert_eq!(error_code(&denied), "capability_denied");

    let negotiated = App::new(Options {
        skills: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "chat:write", "skills:invoke"])
    })
    .await;
    let server = negotiated.get("/server").await.json().unwrap();
    assert!(strings(server.get("features")).contains(&"chat-skills-v1".to_owned()));
    let skills = negotiated.get("/chats/chat-1/skills").await;
    assert_eq!(skills.status, 200);
    assert_eq!(
        skills.json().unwrap(),
        json!({
            "skills": [{
                "invocationId": format!("sk1_{}", "a".repeat(43)),
                "name": "review-code",
                "description": "Review changes.",
                "source": "workspace",
                "available": true,
            }],
        })
    );

    let no_surface =
        App::new(Options { accepts_progress: true, ..Options::with(&["server:read", "chat:read", "skills:invoke"]) })
            .await;
    let server = no_surface.get("/server").await.json().unwrap();
    assert!(!strings(server.get("features")).contains(&"chat-skills-v1".to_owned()));
    assert_eq!(no_surface.get("/chats/chat-1/skills").await.status, 404);
}

/// ts: a host without the services offers no grant and answers not_found
#[tokio::test]
async fn a_host_without_the_services_offers_no_grant_and_answers_not_found() {
    let mac = App::new(Options {
        chats: false,
        accepts_progress: true,
        device_type: aiden_remote_host::state::DeviceType::Mac,
        ..Options::with(&["server:read", "chat:read", "chat:write", "host:events", "runs:observe", "runs:control"])
    })
    .await;
    let server = mac.get("/server").await.json().unwrap();
    assert!(!strings(server.get("serverCapabilities")).contains(&"host:events".to_owned()));
    let features = strings(server.get("features"));
    assert!(!features.contains(&"host-events-v1".to_owned()));
    assert!(!features.contains(&"chat-messages-window-v1".to_owned()));
    assert!(!features.contains(&"chat-messages-window-metadata-v1".to_owned()));
    assert_eq!(mac.get("/host/events").await.status, 404);
    let negotiate =
        mac.send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["host:events"]}))).await;
    assert_eq!(negotiate.status, 404);
}

/// ts: phones hear chat-triage-v1 and may set Done under chat:write, but not without it
#[tokio::test]
async fn phones_hear_chat_triage_v1_and_may_set_done_under_chat_write_but_not_without_it() {
    for device_type in [
        aiden_remote_host::state::DeviceType::Iphone,
        aiden_remote_host::state::DeviceType::Ipad,
        aiden_remote_host::state::DeviceType::Android,
    ] {
        let triage_dir = tempfile::tempdir().unwrap();
        let triage = Arc::new(aiden_chats::ChatTriageStore::new(triage_dir.path(), None, None));
        let phone = App::new(Options {
            device_type,
            triage: Some(triage.clone()),
            ..Options::with(&["server:read", "chat:read", "chat:write"])
        })
        .await;
        let server = phone.get("/server").await.json().unwrap();
        assert!(strings(server.get("features")).contains(&"chat-triage-v1".to_owned()), "{device_type:?}");
        let done = phone
            .send(
                App::authed("POST", "/chats/chat-1/triage")
                    .header("idempotency-key", "phone-triage-key-0001")
                    .json(&json!({"done": true, "ifRevision": 0})),
            )
            .await;
        assert_eq!(done.status, 200, "{device_type:?}");
        let body = done.json().unwrap();
        assert_eq!(text(&body, "chatId"), "chat-1");
        assert_eq!(body.get("revision").and_then(Value::as_f64), Some(1.0));
        let snapshot = triage.snapshot().unwrap();
        assert_eq!(snapshot.revision, 1, "{device_type:?}");
        assert_eq!(snapshot.chats.len(), 1, "{device_type:?}");

        let read_only_dir = tempfile::tempdir().unwrap();
        let read_only_triage = Arc::new(aiden_chats::ChatTriageStore::new(read_only_dir.path(), None, None));
        let read_only = App::new(Options {
            device_type,
            triage: Some(read_only_triage.clone()),
            ..Options::with(&["server:read", "chat:read"])
        })
        .await;
        let refused = read_only
            .send(
                App::authed("POST", "/chats/chat-1/triage")
                    .header("idempotency-key", "phone-triage-key-0001")
                    .json(&json!({"done": true, "ifRevision": 0})),
            )
            .await;
        assert_eq!(refused.status, 403, "{device_type:?}");
        assert_eq!(error_code(&refused), "capability_denied");
        assert_eq!(read_only_triage.snapshot().unwrap().revision, 0, "{device_type:?}");
    }
    let bare = App::new(Options::with(&["server:read", "chat:read", "chat:write"])).await;
    let server = bare.get("/server").await.json().unwrap();
    assert!(!strings(server.get("features")).contains(&"chat-triage-v1".to_owned()));
    assert_eq!(
        bare.send(
            App::authed("POST", "/chats/chat-1/triage")
                .header("idempotency-key", "phone-triage-key-0001")
                .json(&json!({"done": true, "ifRevision": 0})),
        )
        .await
        .status,
        404
    );
}

/// ts: phones never see, negotiate or use the host feed, even holding the grant
#[tokio::test]
async fn phones_never_see_negotiate_or_use_the_host_feed_even_holding_the_grant() {
    let phone = App::new(Options {
        v3: true,
        host_feed: true,
        accepts_progress: true,
        capabilities: vec!["server:read", "chat:read", "chat:write", "host:events", "runs:observe", "runs:control"],
        ..Options::default()
    })
    .await;
    let server = phone.get("/server").await.json().unwrap();
    let capabilities = strings(server.get("capabilities"));
    let server_capabilities = strings(server.get("serverCapabilities"));
    assert!(!capabilities.contains(&"host:events".to_owned()));
    assert!(!server_capabilities.contains(&"host:events".to_owned()));
    for feature in ["host-events-v1", "run-streams-v1", "run-control-v1"] {
        assert!(!strings(server.get("features")).contains(&feature.to_owned()), "{feature}");
    }
    for capability in &capabilities {
        assert!(server_capabilities.contains(capability), "{capability}");
    }

    let feed = phone.get("/host/events").await;
    assert_eq!(feed.status, 403);
    assert_eq!(error_code(&feed), "capability_denied");

    let negotiate =
        phone.send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["host:events"]}))).await;
    assert_eq!(negotiate.status, 403);
    assert_eq!(error_code(&negotiate), "capability_denied");
    assert!(
        !phone
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|call| call.starts_with("host-feed") || call.starts_with("device-capabilities"))
    );
}

/// ts: provider creation is feature-gated, authorized, foreground-only, and exposes only its receipt
#[tokio::test]
async fn provider_creation_is_feature_gated_authorized_foreground_only_and_exposes_only_its_receipt() {
    let headers = |request: Request| request.header("idempotency-key", "fixture-provider-creation");
    let input = json!({
        "label": "Private", "baseUrl": "https://private.example.test/v1", "kind": "openai",
        "deployment": "hosted", "needsKey": false,
        "models": [{"id": "vision", "vision": true, "reasoning": false, "toolCall": true}],
        "confirmedForeground": true,
    });
    for (grants, expected) in [(vec!["server:read"], 403), (vec!["server:read", "workspace:manage"], 201)] {
        let app = App::new(Options { v3: true, providers: true, ..Options::with(&grants) }).await;
        let response = app.send(headers(App::authed("POST", "/providers").json(&input))).await;
        assert_eq!(response.status, expected, "{grants:?}");
        if expected == 201 {
            assert_eq!(
                response.json().unwrap(),
                json!({"id": "custom:remote-test", "label": "Private", "models": ["vision"]})
            );
            let info = app.get("/server").await.json().unwrap();
            assert!(strings(info.get("features")).contains(&"providers-create-v1".to_owned()));
        }
    }
    let legacy = App::new(Options::with(&["workspace:manage", "server:read"])).await;
    let missing = legacy.send(headers(App::authed("POST", "/providers").json(&input))).await;
    assert_eq!(missing.status, 404);
}

/// ts: revision 70 offers chat:agent-slider only where the host saves a phone's slider selection
#[tokio::test]
async fn revision_70_offers_chat_agent_slider_only_where_the_host_saves_a_phone_slider_selection() {
    for offered in [false, true] {
        let app = App::new(Options {
            v3: true,
            agent_slider: offered,
            accepts_progress: true,
            ..Options::with(&["server:read", "chat:read", "chat:write"])
        })
        .await;
        let server = app.get("/server").await.json().unwrap();
        assert_eq!(strings(server.get("serverCapabilities")).contains(&"chat:agent-slider".to_owned()), offered);
        let upgrade = app
            .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["chat:agent-slider"]})))
            .await;
        assert_eq!(upgrade.status, if offered { 200 } else { 404 });
        if offered {
            assert!(strings(upgrade.json().unwrap().get("capabilities")).contains(&"chat:agent-slider".to_owned()));
        }
    }
}

/// ts: revision 61 approval settings are offered where wired and need approval:respond with the opt-in
#[tokio::test]
async fn revision_61_approval_settings_are_offered_where_wired_and_need_approval_respond_with_the_opt_in() {
    for (caps, wired, status) in [
        (vec!["server:read", "approval:respond", "approvals:settings"], true, 200),
        (vec!["server:read", "approval:respond"], true, 403),
        (vec!["server:read", "approvals:settings"], true, 403),
        (vec!["server:read", "approval:respond", "approvals:settings"], false, 404),
    ] {
        let app =
            App::new(Options { v3: true, approval_settings: wired, accepts_progress: true, ..Options::with(&caps) })
                .await;
        let server = app.get("/server").await.json().unwrap();
        assert_eq!(strings(server.get("serverCapabilities")).contains(&"approvals:settings".to_owned()), wired);
        assert_eq!(app.get("/approvals/mode").await.status, status);
        assert_eq!(
            app.send(App::authed("PUT", "/approvals/mode").json(&json!({"mode": "never"}))).await.status,
            status
        );
        assert_eq!(app.get("/approvals/rules/picker").await.status, status);
        assert_eq!(
            app.send(
                App::authed("POST", "/approvals/rules/change")
                    .json(&json!({"ref": {"source": "rule", "id": "rule_1"}, "decision": "block"})),
            )
            .await
            .status,
            status
        );
        assert_eq!(app.get("/approvals/rules/change").await.status, 404, "the change route is POST only");
        let upgrade = app
            .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["approvals:settings"]})))
            .await;
        assert_eq!(upgrade.status, if wired { 200 } else { 404 });
    }
}

/// ts: agent interrupt requires chat write, the negotiated agents grant, and a wired stop path
#[tokio::test]
async fn agent_interrupt_requires_chat_write_the_negotiated_agents_grant_and_a_wired_stop_path() {
    let interrupt_path = "/chats/chat-1/agents/agent_public_01/interrupt";
    let negotiated = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "chat:write", "agents:read"])
    })
    .await;
    let server = negotiated.get("/server").await.json().unwrap();
    assert!(strings(server.get("features")).contains(&"chat-agent-interrupt-v1".to_owned()));
    let stopped = negotiated.send(App::authed("POST", interrupt_path)).await;
    assert_eq!(stopped.status, 200);
    let roster = stopped.json().unwrap();
    assert_eq!(text(&roster, "chatId"), "chat-1");
    assert_eq!(roster.get("revision").and_then(Value::as_f64), Some(5.0));
    assert_eq!(
        calls_with(&negotiated.calls, "agent-interrupt:"),
        vec!["agent-interrupt:device-authorized-12345678:chat-1:agent_public_01".to_owned()]
    );
    assert_eq!(negotiated.get(interrupt_path).await.status, 404);
    let with_query = negotiated.send(App::authed("POST", &format!("{interrupt_path}?force=1"))).await;
    assert_eq!(with_query.status, 400);
    assert_eq!(calls_with(&negotiated.calls, "agent-interrupt:").len(), 1);

    let read_only = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "agents:read"])
    })
    .await;
    let denied = read_only.send(App::authed("POST", interrupt_path)).await;
    assert_eq!(denied.status, 403);
    assert_eq!(error_code(&denied), "capability_denied");
    assert!(calls_with(&read_only.calls, "agent-interrupt:").is_empty());

    let writer_without_roster = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "chat:write", "tasks:read"])
    })
    .await;
    let denied = writer_without_roster.send(App::authed("POST", interrupt_path)).await;
    assert_eq!(denied.status, 403);
    assert_eq!(error_code(&denied), "capability_denied");
    assert!(calls_with(&writer_without_roster.calls, "agent-interrupt:").is_empty());

    let unwired = App::new(Options {
        v3: true,
        agent_interrupt: false,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "chat:write", "agents:read"])
    })
    .await;
    let server = unwired.get("/server").await.json().unwrap();
    let features = strings(server.get("features"));
    assert!(features.contains(&"chat-agents-v1".to_owned()));
    assert!(!features.contains(&"chat-agent-interrupt-v1".to_owned()));
    let missing = unwired.send(App::authed("POST", interrupt_path)).await;
    assert_eq!(missing.status, 404);
    assert_eq!(error_code(&missing), "not_found");
}

/// ts: revision 71: agents:worktrees is offered only with agents:read and gates worktree metadata on roster and progress streams
#[tokio::test]
async fn revision_71_agents_worktrees_is_offered_only_with_agents_read() {
    let unsupported = App::new(Options {
        v3: true,
        progress: false,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "agents:read"])
    })
    .await;
    let server = unsupported.get("/server").await.json().unwrap();
    assert!(!strings(server.get("serverCapabilities")).contains(&"agents:worktrees".to_owned()));
    assert_eq!(
        unsupported
            .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["agents:worktrees"]})))
            .await
            .status,
        404
    );

    let with_agents = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "agents:read", "agents:worktrees"])
    })
    .await;
    let server = with_agents.get("/server").await.json().unwrap();
    assert!(strings(server.get("serverCapabilities")).contains(&"agents:worktrees".to_owned()));
    assert_eq!(
        with_agents
            .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["agents:worktrees"]})))
            .await
            .status,
        200
    );
    let events = with_agents.get("/chats/chat-1/progress/events").await;
    assert_eq!(events.status, 200);
    assert!(
        with_agents.calls.lock().unwrap().contains(&"progress-events:chat-1:0:agents:read,agents:worktrees".to_owned())
    );
}

/// ts: revision 72: agents:background-v1 is offered only with agents:read and gates background metadata on roster and progress streams
#[tokio::test]
async fn revision_72_agents_background_v1_is_offered_only_with_agents_read() {
    let unsupported = App::new(Options {
        v3: true,
        progress: false,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "agents:read"])
    })
    .await;
    let server = unsupported.get("/server").await.json().unwrap();
    assert!(!strings(server.get("serverCapabilities")).contains(&"agents:background-v1".to_owned()));
    assert_eq!(
        unsupported
            .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["agents:background-v1"]})))
            .await
            .status,
        404
    );

    let with_agents = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "agents:read", "agents:background-v1"])
    })
    .await;
    let server = with_agents.get("/server").await.json().unwrap();
    assert!(strings(server.get("serverCapabilities")).contains(&"agents:background-v1".to_owned()));
    assert_eq!(
        with_agents
            .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["agents:background-v1"]})))
            .await
            .status,
        200
    );
    let events = with_agents.get("/chats/chat-1/progress/events").await;
    assert_eq!(events.status, 200);
    assert!(
        with_agents
            .calls
            .lock()
            .unwrap()
            .contains(&"progress-events:chat-1:0:agents:read,agents:background-v1".to_owned())
    );
}

/// ts: revision 73: agents:control-v1 gates steer, retry, detach, and confirmed discard-worktree routes
#[tokio::test]
async fn revision_73_agents_control_v1_gates_steer_retry_detach_and_confirmed_discard_worktree_routes() {
    let without_grant = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "chat:write", "agents:read"])
    })
    .await;
    let denied = without_grant
        .send(App::authed("POST", "/chats/chat-1/agents/agent-1/steer").json(&json!({"instruction": "Focus on tests"})))
        .await;
    assert_eq!(denied.status, 403);

    let without_display = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "chat:write", "agents:read", "agents:control-v1"])
    })
    .await;
    assert_eq!(
        without_display.send(App::authed("POST", "/chats/chat-1/agents/agent-1/detach").json(&json!({}))).await.status,
        403
    );
    assert_eq!(
        without_display
            .send(
                App::authed("POST", "/chats/chat-1/agents/agent-1/discard-worktree").json(&json!({"confirmed": true})),
            )
            .await
            .status,
        403
    );

    let with_control = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&[
            "server:read",
            "chat:read",
            "chat:write",
            "agents:read",
            "agents:worktrees",
            "agents:background-v1",
            "agents:control-v1",
        ])
    })
    .await;
    let server = with_control.get("/server").await.json().unwrap();
    assert!(strings(server.get("serverCapabilities")).contains(&"agents:control-v1".to_owned()));

    let bad_steer = with_control
        .send(
            App::authed("POST", "/chats/chat-1/agents/agent-1/steer")
                .json(&json!({"instruction": "hi", "runId": "forbidden"})),
        )
        .await;
    assert_eq!(bad_steer.status, 400);
    let bidi_only = with_control
        .send(
            App::authed("POST", "/chats/chat-1/agents/agent-1/steer").json(&json!({"instruction": "\u{202e}\u{200b}"})),
        )
        .await;
    assert_eq!(bidi_only.status, 400);
    let ok_steer = with_control
        .send(App::authed("POST", "/chats/chat-1/agents/agent-1/steer").json(&json!({"instruction": "Focus on tests"})))
        .await;
    assert_eq!(ok_steer.status, 200);
    let ok_retry = with_control.send(App::authed("POST", "/chats/chat-1/agents/agent-1/retry")).await;
    assert_eq!(ok_retry.status, 200);
    let ok_detach =
        with_control.send(App::authed("POST", "/chats/chat-1/agents/agent-1/detach").json(&json!({}))).await;
    assert_eq!(ok_detach.status, 200);
    let unconfirmed = with_control
        .send(App::authed("POST", "/chats/chat-1/agents/agent-1/discard-worktree").json(&json!({"confirmed": false})))
        .await;
    assert_eq!(unconfirmed.status, 400);
    let ok_discard = with_control
        .send(App::authed("POST", "/chats/chat-1/agents/agent-1/discard-worktree").json(&json!({"confirmed": true})))
        .await;
    assert_eq!(ok_discard.status, 200);
    let calls = with_control.calls.lock().unwrap().clone();
    for expected in [
        "agent-steer:device-authorized-12345678:chat-1:agent-1:Focus on tests",
        "agent-retry:device-authorized-12345678:chat-1:agent-1",
        "agent-detach:device-authorized-12345678:chat-1:agent-1",
        "agent-discard:device-authorized-12345678:chat-1:agent-1:true",
    ] {
        assert!(calls.contains(&expected.to_owned()), "{expected}");
    }
}

/// ts: revision 74: agents:questions-v1 advertises, negotiates, and gates question answer route
#[tokio::test]
async fn revision_74_agents_questions_v1_advertises_negotiates_and_gates_question_answer_route() {
    let without_grant = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "chat:write", "agents:read"])
    })
    .await;
    let denied = without_grant
        .send(
            App::authed("POST", "/chats/chat-1/agents/agent-1/questions/question-1/answer")
                .json(&json!({"reply": "Use staging"})),
        )
        .await;
    assert_eq!(denied.status, 403);

    let with_questions = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "chat:write", "agents:read", "agents:questions-v1"])
    })
    .await;
    let server = with_questions.get("/server").await.json().unwrap();
    assert!(strings(server.get("serverCapabilities")).contains(&"agents:questions-v1".to_owned()));
    assert_eq!(
        with_questions
            .send(
                App::authed("POST", "/chats/chat-1/agents/agent-1/questions/question-1/answer")
                    .json(&json!({"reply": "ok", "runId": "forbidden"})),
            )
            .await
            .status,
        400
    );
    assert_eq!(
        with_questions
            .send(
                App::authed("POST", "/chats/chat-1/agents/agent-1/questions/question-1/answer")
                    .json(&json!({"reply": "\u{202e}\u{200b}"})),
            )
            .await
            .status,
        400
    );
    let ok = with_questions
        .send(
            App::authed("POST", "/chats/chat-1/agents/agent-1/questions/question-1/answer")
                .json(&json!({"reply": "Use staging"})),
        )
        .await;
    assert_eq!(ok.status, 200);
    assert!(with_questions.calls.lock().unwrap().contains(
        &"agent-question-answer:device-authorized-12345678:chat-1:agent-1:question-1:Use staging".to_owned()
    ));
}

/// ts: revision 80: agents:workflow-resume-v1 advertises on /server and gates POST /chats/{chatId}/workflows/{workflowId}/resume
#[tokio::test]
async fn revision_80_agents_workflow_resume_v1_advertises_and_gates_the_resume_route() {
    let offered = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "chat:write", "agents:read", "agents:workflow-resume-v1"])
    })
    .await;
    let server = offered.get("/server").await.json().unwrap();
    assert!(strings(server.get("serverCapabilities")).contains(&"agents:workflow-resume-v1".to_owned()));
    let resumed = offered.send(App::authed("POST", "/chats/chat-1/workflows/workflow-1/resume")).await;
    assert_eq!(resumed.status, 200, "{:?}", resumed.json());
    assert!(
        offered
            .calls
            .lock()
            .unwrap()
            .contains(&"workflow-resume:device-authorized-12345678:chat-1:workflow-1".to_owned())
    );

    let without_grant = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "chat:write", "agents:read"])
    })
    .await;
    let denied = without_grant.send(App::authed("POST", "/chats/chat-1/workflows/workflow-1/resume")).await;
    assert_eq!(denied.status, 403);
}

/// ts: revision 75: agents:acceptance-v1 advertises on /server and negotiates via /device/capabilities
#[tokio::test]
async fn revision_75_agents_acceptance_v1_advertises_on_server() {
    let app = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "agents:read", "agents:acceptance-v1"])
    })
    .await;
    let server = app.get("/server").await.json().unwrap();
    assert!(strings(server.get("serverCapabilities")).contains(&"agents:acceptance-v1".to_owned()));
    let health = app.get("/health?detail=host").await.json().unwrap();
    assert_eq!(health.get("contractRevision").and_then(Value::as_f64), Some(73.0));
}

/// ts: revision 76: agents:custom-v1 advertises on /server and negotiates via /device/capabilities
#[tokio::test]
async fn revision_76_agents_custom_v1_advertises_on_server() {
    let app = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "agents:read", "agents:custom-v1"])
    })
    .await;
    let server = app.get("/server").await.json().unwrap();
    assert!(strings(server.get("serverCapabilities")).contains(&"agents:custom-v1".to_owned()));
    let health = app.get("/health?detail=host").await.json().unwrap();
    assert_eq!(health.get("contractRevision").and_then(Value::as_f64), Some(73.0));
}

/// ts: revision 77: agents:usage-v1 advertises on /server and negotiates via /device/capabilities
#[tokio::test]
async fn revision_77_agents_usage_v1_advertises_on_server() {
    let app = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "agents:read", "agents:usage-v1"])
    })
    .await;
    let server = app.get("/server").await.json().unwrap();
    assert!(strings(server.get("serverCapabilities")).contains(&"agents:usage-v1".to_owned()));
    let health = app.get("/health?detail=host").await.json().unwrap();
    assert_eq!(health.get("contractRevision").and_then(Value::as_f64), Some(73.0));
}

/// ts: revision 78: agents:watchdog-v1 advertises on /server and negotiates via /device/capabilities
#[tokio::test]
async fn revision_78_agents_watchdog_v1_advertises_on_server() {
    let app = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "agents:read", "agents:watchdog-v1"])
    })
    .await;
    let server = app.get("/server").await.json().unwrap();
    assert!(strings(server.get("serverCapabilities")).contains(&"agents:watchdog-v1".to_owned()));
    let health = app.get("/health?detail=host").await.json().unwrap();
    assert_eq!(health.get("contractRevision").and_then(Value::as_f64), Some(73.0));
}

/// ts: revision 79: agents:workflows-v1 advertises on /server and negotiates via /device/capabilities
#[tokio::test]
async fn revision_79_agents_workflows_v1_advertises_on_server() {
    let app = App::new(Options {
        v3: true,
        accepts_progress: true,
        ..Options::with(&["server:read", "chat:read", "agents:read", "agents:workflows-v1"])
    })
    .await;
    let server = app.get("/server").await.json().unwrap();
    assert!(strings(server.get("serverCapabilities")).contains(&"agents:workflows-v1".to_owned()));
    let health = app.get("/health?detail=host").await.json().unwrap();
    assert_eq!(health.get("contractRevision").and_then(Value::as_f64), Some(73.0));
}

/// ts: chat:continue-in-new-chat is offered only while the host can continue a chat elsewhere, and its body reaches the fork route
#[tokio::test]
async fn chat_continue_in_new_chat_is_offered_only_while_the_host_can_continue_a_chat_elsewhere() {
    for (forks, continue_in_new_chat, offered) in [
        (None, true, false),
        (Some(super::support::ForkMode::Plain), false, false),
        (Some(super::support::ForkMode::Plain), true, true),
    ] {
        let grants: Vec<&'static str> = if continue_in_new_chat {
            vec!["server:read", "chat:read", "chat:write", "chat:continue-in-new-chat"]
        } else {
            vec!["server:read", "chat:read", "chat:write"]
        };
        let app = App::new(Options {
            v3: true,
            accepts_progress: true,
            forks,
            continue_in_new_chat,
            ..Options::with(&grants)
        })
        .await;
        let server = app.get("/server").await.json().unwrap();
        assert_eq!(
            strings(server.get("serverCapabilities")).contains(&"chat:continue-in-new-chat".to_owned()),
            offered
        );
        let upgrade = app
            .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["chat:continue-in-new-chat"]})))
            .await;
        assert_eq!(upgrade.status, if offered { 200 } else { 404 });
        if offered {
            let revision = text(&app.get("/chats/chat-1").await.json().unwrap(), "revision");
            let body = json!({"continueIn": {"workspaceId": "workspace-2"}});
            let response = app
                .send(
                    App::authed("POST", "/chats/chat-1/fork")
                        .header("if-match", &revision)
                        .header("idempotency-key", "continue-key-00000001")
                        .json(&body),
                )
                .await;
            assert_eq!(response.status, 201, "{:?}", response.json());
            assert!(app.calls.lock().unwrap().iter().any(|call| call.starts_with("chat-fork:chat-1:")));
        }
    }
}

/// ts: chat:new-worktree is offered while the host makes worktrees, and a holder with Git write moves an empty chat into one
#[tokio::test]
async fn chat_new_worktree_is_offered_while_the_host_makes_worktrees() {
    for wired in [true, false] {
        let app = App::new(Options {
            v3: true,
            accepts_progress: true,
            new_worktrees: wired,
            empty_chat: true,
            ..Options::with(&["server:read", "chat:read", "chat:write", "git:write"])
        })
        .await;
        let server = app.get("/server").await.json().unwrap();
        assert_eq!(strings(server.get("serverCapabilities")).contains(&"chat:new-worktree".to_owned()), wired);
        assert!(
            !strings(server.get("features")).iter().any(|feature| feature.contains("worktree")),
            "no feature token is spent on it"
        );
        let send = app
            .send(
                App::authed("POST", "/chats/chat-1/worktree")
                    .header("if-match", "rev-1")
                    .header("idempotency-key", "new-worktree-key-0001")
                    .json(&json!({"text": "Fix the login bug"})),
            )
            .await;
        assert_eq!(send.status, if wired { 403 } else { 404 });
        let negotiate = app
            .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["chat:new-worktree"]})))
            .await;
        assert_eq!(negotiate.status, if wired { 200 } else { 404 });
        assert!(!app.calls.lock().unwrap().iter().any(|call| call.starts_with("chat-new-worktree")));
    }

    let empty = |capabilities| Options {
        v3: true,
        accepts_progress: true,
        new_worktrees: true,
        empty_chat: true,
        ..Options::with(capabilities)
    };
    let no_git = App::new(empty(&["server:read", "chat:read", "chat:write", "chat:new-worktree"])).await;
    let holder = App::new(empty(&["server:read", "chat:read", "chat:write", "git:write", "chat:new-worktree"])).await;
    let revision = text(&holder.get("/chats/chat-1").await.json().unwrap(), "revision");
    async fn send(app: &App, revision: &str) -> Reply {
        let request = App::authed("POST", "/chats/chat-1/worktree")
            .header("idempotency-key", "new-worktree-key-0001")
            .json(&json!({"text": "Fix the login bug"}));
        let request = if revision.is_empty() { request } else { request.header("if-match", revision) };
        app.send(request).await
    }
    assert_eq!(send(&no_git, &revision).await.status, 403, "making a worktree is a Git write");
    assert_eq!(send(&holder, "").await.status, 400, "the chat's revision is required");
    let moved = send(&holder, &revision).await;
    assert_eq!(moved.status, 200, "{:?}", moved.json());
    let body = moved.json().unwrap();
    assert_eq!(text(body.get("chat").unwrap(), "workspaceId"), "workspace-worktree");
    assert_eq!(text(&body, "branch"), "aiden/fix-the-login-bug");
    assert!(holder.calls.lock().unwrap().iter().any(|call| {
        call.starts_with("chat-new-worktree:device-authorized-12345678:workspace-1:Fix the login bug:chat-1")
    }));
}

/// ts: context pressure is a desktop chat read gated by its feature, chat:read and the Bot-chat rule
#[tokio::test]
async fn context_pressure_is_a_desktop_chat_read_gated_by_its_feature_and_chat_read() {
    let answer = json!({
        "chatId": "chat-1",
        "pressure": {
            "contextTokens": 9_000,
            "contextWindow": 128_000,
            "inputBudgetTokens": 100_000,
            "reservedTokens": 28_000,
            "percentOfWindow": 7,
            "percentOfUsableInput": 9,
            "shouldCompact": false,
            "messageTokens": 3_000,
            "staticTokens": 6_000,
            "source": "estimated",
            "computedAt": 1_787_166_120_000.0,
        },
    });
    let unwired = App::new(Options {
        device_type: aiden_remote_host::state::DeviceType::Mac,
        ..Options::with(&["server:read", "chat:read"])
    })
    .await;
    let server = unwired.get("/server").await.json().unwrap();
    assert!(!strings(server.get("features")).contains(&"chat-context-pressure-v1".to_owned()));
    let response = unwired.get("/chats/chat-1/context").await;
    assert_eq!(response.status, 404);
    assert_eq!(error_code(&response), "not_found");

    let phone = App::new(Options {
        device_type: aiden_remote_host::state::DeviceType::Iphone,
        context_pressure: true,
        ..Options::with(&["server:read", "chat:read"])
    })
    .await;
    let server = phone.get("/server").await.json().unwrap();
    assert!(!strings(server.get("features")).contains(&"chat-context-pressure-v1".to_owned()));

    let desktop = App::new(Options {
        device_type: aiden_remote_host::state::DeviceType::Mac,
        context_pressure: true,
        ..Options::with(&["server:read", "chat:read"])
    })
    .await;
    let server = desktop.get("/server").await.json().unwrap();
    assert!(strings(server.get("features")).contains(&"chat-context-pressure-v1".to_owned()));
    let own = desktop.get("/chats/chat-1/context").await;
    assert_eq!(own.status, 200);
    assert_eq!(own.json().unwrap(), answer);
    assert_eq!(
        desktop.get("/chats/chat-1/context?providerId=custom:local&modelId=org/model-large:free").await.status,
        200
    );
    assert_eq!(
        desktop.get("/chats/chat-1/context?providerId=custom%3Alocal&modelId=org%2Fmodel-large%3Afree").await.status,
        200
    );
    for query in [
        "?providerId=custom:local",
        "?modelId=model-1",
        "?providerId=p&modelId=m&draft=hello",
        "?providerId=p&providerId=q&modelId=m",
        "?providerId=&modelId=m",
        &format!("?providerId=p&modelId={}", "m".repeat(257)),
        "?providerId=p+q&modelId=m",
        "?providerId=p%00&modelId=m",
        "?providerId=p%zz&modelId=m",
    ] {
        let refused = desktop.get(&format!("/chats/chat-1/context{query}")).await;
        assert_eq!(refused.status, 400, "{query}");
        assert_eq!(error_code(&refused), "invalid_request", "{query}");
    }
    assert_eq!(
        calls_with(&desktop.calls, "context-pressure:"),
        vec![
            "context-pressure:chat-1:chat-model".to_owned(),
            "context-pressure:chat-1:custom:local/org/model-large:free".to_owned(),
            "context-pressure:chat-1:custom:local/org/model-large:free".to_owned(),
        ]
    );
    assert_eq!(desktop.send(App::authed("POST", "/chats/chat-1/context")).await.status, 404);

    let no_read = App::new(Options {
        device_type: aiden_remote_host::state::DeviceType::Mac,
        context_pressure: true,
        ..Options::with(&["server:read"])
    })
    .await;
    let response = no_read.get("/chats/chat-1/context").await;
    assert_eq!(response.status, 403);
    assert_eq!(error_code(&response), "capability_denied");
    assert!(calls_with(&no_read.calls, "context-pressure:").is_empty());
}

/// ts: chat:jobs is offered while the host runs background jobs, and a holder lists a chat's jobs and stops one
#[tokio::test]
async fn chat_jobs_is_offered_while_the_host_runs_background_jobs() {
    for wired in [true, false] {
        let app = App::new(Options {
            v3: true,
            accepts_progress: true,
            background_jobs: wired,
            ..Options::with(&["server:read", "chat:read", "chat:write"])
        })
        .await;
        let server = app.get("/server").await.json().unwrap();
        assert_eq!(strings(server.get("serverCapabilities")).contains(&"chat:jobs".to_owned()), wired);
        assert!(
            !strings(server.get("features")).iter().any(|feature| feature.contains("job")),
            "no feature token is spent on it"
        );
        let listed = app.get("/chats/chat-1/jobs").await;
        assert_eq!(listed.status, if wired { 403 } else { 404 });
        let negotiate =
            app.send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["chat:jobs"]}))).await;
        assert_eq!(negotiate.status, if wired { 200 } else { 404 });
    }

    let reader = App::new(Options {
        v3: true,
        background_jobs: true,
        device_type: aiden_remote_host::state::DeviceType::Android,
        ..Options::with(&["server:read", "chat:read", "chat:jobs"])
    })
    .await;
    let holder = App::new(Options {
        v3: true,
        background_jobs: true,
        ..Options::with(&["server:read", "chat:read", "chat:write", "chat:jobs"])
    })
    .await;
    let list = reader.get("/chats/chat-1/jobs").await;
    assert_eq!(list.status, 200);
    let jobs = list.json().unwrap().get("jobs").unwrap().as_array().unwrap().clone();
    let ids: Vec<String> = jobs.iter().map(|job| text(job, "id")).collect();
    assert_eq!(ids, ["job_5e6f7a8b", "job_1a2b3c4d", "job_00000001"], "running first, newest first");
    let ports: Vec<Value> = jobs.iter().map(|job| job.get("ports").cloned().unwrap_or(Value::Null)).collect();
    assert_eq!(ports, [json!([3000]), json!([5173]), json!([])]);
    assert_eq!(jobs[0].get("fromCommand").and_then(Value::as_bool), Some(true));
    assert_eq!(text(&jobs[1], "label"), "Run the dev server");
    assert_eq!(jobs[2].get("exitCode").and_then(Value::as_f64), Some(1.0));

    async fn stop(app: &App, job: &str, body: Value) -> Reply {
        app.send(App::authed("POST", &format!("/chats/chat-1/jobs/{job}/stop")).json(&body)).await
    }
    assert_eq!(stop(&reader, "job_1a2b3c4d", json!({})).await.status, 403, "stopping needs chat:write");
    assert_eq!(stop(&holder, "job_1a2b3c4d", json!({"force": true})).await.status, 400);
    let unknown = stop(&holder, "job_99999999", json!({})).await;
    assert_eq!(unknown.status, 404);
    assert_eq!(error_code(&unknown), "not_found");
    assert!(calls_with(&holder.calls, "job-stop:").is_empty());

    let after = stop(&holder, "job_1a2b3c4d", json!({})).await;
    assert_eq!(after.status, 200);
    assert_eq!(calls_with(&holder.calls, "job-stop:"), ["job-stop:chat-1:job_1a2b3c4d"]);
    let jobs = after.json().unwrap().get("jobs").unwrap().as_array().unwrap().clone();
    let job = jobs.iter().find(|job| text(job, "id") == "job_1a2b3c4d").unwrap();
    assert_eq!(text(job, "state"), "stopped");
    assert_eq!(text(job, "endReason"), "person");
    assert_eq!(job.get("ports"), Some(&json!([])));
}

/// ts: workspace file pages keep authentication and reject path-shaped or ambiguous queries
#[tokio::test]
async fn workspace_file_pages_keep_authentication_and_reject_path_shaped_or_ambiguous_queries() {
    let app = App::new(Options { v3: true, ..Options::with(&["files:read"]) }).await;
    assert_eq!(app.get("/workspaces/workspace-1/files?tree=1").await.status, 200);
    for query in [
        "tree=2",
        "tree=1&tree=1",
        "tree=1&directory=../secret",
        "tree=1&cursor=bad",
        "tree=1&path=src",
        "directory=file_x",
    ] {
        let refused = app.get(&format!("/workspaces/workspace-1/files?{query}")).await;
        assert_eq!(refused.status, 400, "{query}");
    }
    assert_eq!(calls_with(&app.calls, "file-page:").len(), 1);
}

/// ts: chat controls require both scoped grants and advertise owner-enabled negotiation separately
#[tokio::test]
async fn chat_controls_require_both_scoped_grants_and_advertise_owner_enabled_negotiation_separately() {
    let controls = Arc::new(super::support::FakeAppControls::default());
    let app = App::new(Options {
        v3: true,
        accepts_progress: true,
        app_controls: Some(controls.clone()),
        ..Options::with(&["server:read", "chat:read", "app-controls:read"])
    })
    .await;
    let server = app.get("/server").await.json().unwrap();
    let features = strings(server.get("features"));
    assert!(!features.contains(&"chat-ui-panels-v1".to_owned()));
    assert!(!features.contains(&"chat-ui-panels-enabled-v1".to_owned()));
    let denied = app
        .send(App::authed("POST", "/chats/chat-1/controls/panel-1").json(&json!({
            "control": "memory.enabled",
            "value": false,
            "expectedRevision": "rev",
            "operationId": "op",
        })))
        .await;
    assert_eq!(denied.status, 403);
    assert_eq!(controls.writes.load(Ordering::SeqCst), 0);
    let upgrade =
        app.send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["app-controls:respond"]}))).await;
    assert_eq!(upgrade.status, 403);
    assert_eq!(controls.reads.load(Ordering::SeqCst), 0);
}

/// ts: foreground invalidation stream admits control readers without task or agent authority
#[tokio::test]
async fn foreground_invalidation_stream_admits_control_readers_without_task_or_agent_authority() {
    let controls = Arc::new(super::support::FakeAppControls::default());
    controls.enabled.store(true, Ordering::SeqCst);
    let app = App::new(Options {
        v3: true,
        accepts_progress: true,
        app_controls: Some(controls.clone()),
        ..Options::with(&["server:read", "chat:read", "app-controls:read"])
    })
    .await;
    let stream = app.get("/chats/chat-1/progress/events?after=0").await;
    assert_eq!(stream.status, 200);
    assert!(
        app.calls.lock().unwrap().contains(&"progress-events:chat-1:0:app-controls:read".to_owned()),
        "{:?}",
        app.calls.lock().unwrap()
    );
    assert_eq!(app.get("/chats/chat-1/tasks").await.status, 403);
    controls.enabled.store(false, Ordering::SeqCst);
    assert_eq!(app.get("/chats/chat-1/progress/events?after=0").await.status, 404);
}

/// ts: chat-created schedule approvals require both approval and schedule-write grants
#[tokio::test]
async fn chat_created_schedule_approvals_require_both_approval_and_schedule_write_grants() {
    let publish_schedule = |app: &App, stream_id: &str| {
        app.turns
            .owner(stream_id)
            .publish(&GenerationEvent {
                owner: remote_owner("device-authorized-12345678"),
                stream_id: stream_id.to_owned(),
                body: GenerationEventBody::Approval(ApprovalPrompt {
                    approval_id: "approval-1".to_owned(),
                    tool_call_id: "tool-1".to_owned(),
                    tool_name: "schedule_task".to_owned(),
                    summary: JsString::from("Run a scheduled task"),
                    details: None,
                    preview: None,
                    reading: None,
                    scopes: None,
                    auto_would_judge: false,
                }),
            })
            .unwrap();
    };
    let without = App::new(Options {
        approval_can_allow: Some(true),
        ..Options::with(&["chat:read", "chat:write", "approval:respond"])
    })
    .await;
    let stream = without.start_turn("turn-start-key-schedule").await;
    app_now(&without);
    publish_schedule(&without, &stream);
    let snapshot = without.get(&format!("/streams/{stream}/approval")).await;
    assert_eq!(snapshot.status, 200);
    assert_eq!(snapshot.json().unwrap().get("approval").unwrap().get("canAllow").and_then(Value::as_bool), Some(false));
    let blocked = without
        .send(
            App::authed("POST", "/approvals/approval-1/respond")
                .header("idempotency-key", "schedule-allow-blocked-01")
                .json(&json!({"decision": "allow"})),
        )
        .await;
    assert_eq!(blocked.status, 403);
    assert_eq!(error_code(&blocked), "capability_denied");
    assert!(!without.calls.lock().unwrap().iter().any(|call| call.starts_with("approval:")));
    let denied = without
        .send(
            App::authed("POST", "/approvals/approval-1/respond")
                .header("idempotency-key", "schedule-deny-allowed-01")
                .json(&json!({"decision": "deny"})),
        )
        .await;
    assert_eq!(denied.status, 200);
    assert_eq!(text(&denied.json().unwrap(), "decision"), "deny");

    let with = App::new(Options {
        approval_can_allow: Some(true),
        ..Options::with(&["chat:read", "chat:write", "approval:respond", "schedule:write"])
    })
    .await;
    let stream = with.start_turn("turn-start-key-schedule").await;
    app_now(&with);
    publish_schedule(&with, &stream);
    let snapshot = with.get(&format!("/streams/{stream}/approval")).await;
    assert_eq!(snapshot.status, 200);
    assert_eq!(snapshot.json().unwrap().get("approval").unwrap().get("canAllow").and_then(Value::as_bool), Some(true));
    let allowed = with
        .send(
            App::authed("POST", "/approvals/approval-1/respond")
                .header("idempotency-key", "schedule-allow-granted-01")
                .json(&json!({"decision": "allow"})),
        )
        .await;
    assert_eq!(allowed.status, 200);
    assert_eq!(text(&allowed.json().unwrap(), "decision"), "allow");
}

/// The fixture's `now` at the approval publish (10 000, as the TS fake).
fn app_now(app: &App) {
    app.now.store(10_000, Ordering::SeqCst);
}

/// ts: progress support is advertised and upgraded only when the Mac can serve it
#[tokio::test]
async fn progress_support_is_advertised_and_upgraded_only_when_the_mac_can_serve_it() {
    let unsupported = App::new(Options {
        v3: true,
        progress: false,
        skills: true,
        accepts_progress: true,
        opt_ins: vec!["schedule:cards", "approval:cards", "approval:plain-words", "attachments:raw"],
        ..Options::with(&["server:read", "chat:read", "tasks:read", "agents:read"])
    })
    .await;
    let server = unsupported.get("/server").await.json().unwrap();
    assert_eq!(
        strings(server.get("serverCapabilities")),
        vec![
            "server:read",
            "chat:read",
            "chat:write",
            "approval:respond",
            "workspace:read",
            "workspace:browse",
            "workspace:manage",
            "files:read",
            "files:write",
            "git:read",
            "git:write",
            "schedule:read",
            "schedule:write",
            "schedule:cards",
            "approval:cards",
            "approval:plain-words",
            "attachments:raw",
            "stream:snapshot-reasons",
            "skills:invoke",
        ]
    );
    let features = strings(server.get("features"));
    assert!(!features.contains(&"chat-tasks-v1".to_owned()));
    assert!(!features.contains(&"chat-agents-v1".to_owned()));
    assert!(features.contains(&"chat-skills-v1".to_owned()));
    assert_eq!(unsupported.get("/chats/chat-1/tasks").await.status, 404);
    let upgrade =
        unsupported.send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["tasks:read"]}))).await;
    assert_eq!(upgrade.status, 404);
    assert!(!unsupported.calls.lock().unwrap().iter().any(|call| call.starts_with("device-capabilities:")));
}

/// A scheduled-task approval's details, as the schedule tool publishes them
/// (`aiden-remote-streams.test.ts`'s `scheduledTaskDetails`).
fn scheduled_task_approval_details() -> Value {
    json!({
        "kind": "scheduled-task",
        "action": "create",
        "taskId": Value::Null,
        "expectedUpdatedAt": Value::Null,
        "enabled": true,
        "name": "Inbox monitor",
        "prompt": "Summarize inbox changes.",
        "script": Value::Null,
        "cron": "0 9 * * *",
        "timezone": "UTC",
        "nextRunAt": 2_000_000_000_000_f64,
        "notify": true,
        "mode": "llm",
        "permission": "full",
        "workspaceId": Value::Null,
        "workspaceName": Value::Null,
        "mcpServerIds": ["gmail"],
        "mcpServerNames": ["Gmail"],
        "providerId": "local-provider",
        "providerName": "Local Provider",
        "model": "local-model",
        "modelName": "Local Model",
        "legacyGlobalMcp": false,
        "schedulerEnabled": true,
    })
}

/// The router-level card path: `GET /streams/{id}/approval` attaches the revision-39 schedule
/// card and the revision-61 typed approval card only for a device that negotiated the opt-ins,
/// and never the host-only details behind them.
#[tokio::test]
async fn a_schedule_card_reaches_only_the_router_device_that_negotiated_it() {
    let publish = |app: &App, stream_id: &str| {
        app.turns
            .owner(stream_id)
            .publish(&GenerationEvent {
                owner: remote_owner(DEVICE),
                stream_id: stream_id.to_owned(),
                body: GenerationEventBody::Approval(ApprovalPrompt {
                    approval_id: "approval-schedule".to_owned(),
                    tool_call_id: "tool-schedule".to_owned(),
                    tool_name: "schedule_task".to_owned(),
                    summary: JsString::from("Create scheduled task \"Inbox monitor\""),
                    details: Some(scheduled_task_approval_details()),
                    preview: None,
                    reading: None,
                    scopes: Some(vec![
                        aiden_shared::tool_approval_scope::ToolApprovalScope::Once,
                        aiden_shared::tool_approval_scope::ToolApprovalScope::Chat,
                    ]),
                    auto_would_judge: false,
                }),
            })
            .unwrap();
    };

    let carded = App::new(Options {
        approval_can_allow: Some(true),
        opt_ins: vec!["schedule:cards", "approval:cards"],
        ..Options::with(&[
            "chat:read",
            "chat:write",
            "approval:respond",
            "schedule:read",
            "schedule:write",
            "schedule:cards",
            "approval:cards",
        ])
    })
    .await;
    let stream = carded.start_turn("turn-start-key-schedule-card").await;
    app_now(&carded);
    publish(&carded, &stream);
    let snapshot = carded.get(&format!("/streams/{stream}/approval")).await;
    assert_eq!(snapshot.status, 200);
    let body = snapshot.json().unwrap();
    let approval = body.get("approval").unwrap();
    assert_eq!(text(approval, "approvalId"), "approval-schedule");
    let schedule = approval.get("schedule").expect("a schedule:cards device receives the schedule card");
    assert_eq!(schedule.get("name").and_then(Value::as_str), Some("Inbox monitor"));
    assert_eq!(schedule.get("permission").and_then(Value::as_str), Some("full"));
    assert_eq!(schedule.get("nextRunAt").and_then(Value::as_str), Some("2033-05-18T03:33:20.000Z"));
    let card = approval.get("card").expect("an approval:cards device receives the typed card");
    assert!(card.get("kind").is_some());
    assert!(approval.get("details").is_none(), "host-only details never reach a device");
    assert!(approval.get("reading").is_none());

    let plain = App::new(Options {
        approval_can_allow: Some(true),
        ..Options::with(&["chat:read", "chat:write", "approval:respond", "schedule:write"])
    })
    .await;
    let plain_stream = plain.start_turn("turn-start-key-schedule-card-plain").await;
    app_now(&plain);
    publish(&plain, &plain_stream);
    let plain_snapshot = plain.get(&format!("/streams/{plain_stream}/approval")).await;
    assert_eq!(plain_snapshot.status, 200);
    let plain_approval = plain_snapshot.json().unwrap();
    let plain_approval = plain_approval.get("approval").unwrap();
    assert!(plain_approval.get("schedule").is_none(), "a device that did not ask gets no schedule card");
    assert!(plain_approval.get("card").is_none(), "a device that did not ask gets no typed card");
    assert_eq!(plain_approval.get("canAllow").and_then(Value::as_bool), Some(true));
}

/// TS `HOST_GRANTS`.
const HOST_GRANTS: [&str; 6] =
    ["server:read", "chat:read", "chat:write", "host:events", "runs:observe", "runs:control"];

/// TS `PHONE_RUN_GRANTS`.
const PHONE_RUN_GRANTS: [&str; 6] =
    ["server:read", "chat:read", "chat:write", "approval:respond", "runs:observe", "runs:control"];

/// A run-control request with an Idempotency-Key.
fn run_control(path: &str, key: &str, body: &Value) -> Request {
    App::authed("POST", path).header("idempotency-key", key).json(body)
}

/// ts: a phone negotiates the phone run subset only where the host advertises phone-run-control-v1
#[tokio::test]
async fn a_phone_negotiates_the_phone_run_subset_only_where_the_host_advertises_phone_run_control_v1() {
    let older = App::new(Options { v3: true, accepts_progress: true, ..Options::default() }).await;
    let server = older.get("/server").await.json().unwrap();
    assert!(!strings(server.get("features")).contains(&"phone-run-control-v1".to_owned()));
    assert!(!strings(server.get("serverCapabilities")).contains(&"runs:observe".to_owned()));
    let refused = older
        .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["runs:observe", "runs:control"]})))
        .await;
    assert_eq!(refused.status, 404);

    let calls = crate::support::Calls::default();
    let phone = App::new(Options {
        v3: true,
        accepts_progress: true,
        host_runs: Some(crate::support::RecordingHostRuns::fixture(calls)),
        ..Options::default()
    })
    .await;
    let server = phone.get("/server").await.json().unwrap();
    assert!(strings(server.get("features")).contains(&"phone-run-control-v1".to_owned()));
    assert!(strings(server.get("serverCapabilities")).contains(&"runs:observe".to_owned()));
    assert!(strings(server.get("serverCapabilities")).contains(&"runs:control".to_owned()));
    let negotiated = phone
        .send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["runs:observe", "runs:control"]})))
        .await;
    assert_eq!(negotiated.status, 200);
    assert_eq!(
        strings(negotiated.json().unwrap().get("capabilities"))
            .into_iter()
            .filter(|capability| capability.starts_with("runs:"))
            .collect::<Vec<_>>(),
        ["runs:observe", "runs:control"]
    );

    let calls = crate::support::Calls::default();
    let mac = App::new(Options {
        v3: true,
        accepts_progress: true,
        device_type: DeviceType::Mac,
        host_runs: Some(crate::support::RecordingHostRuns::fixture(calls)),
        ..Options::default()
    })
    .await;
    let server = mac.get("/server").await.json().unwrap();
    assert!(!strings(server.get("features")).contains(&"phone-run-control-v1".to_owned()));
}

/// ts: a phone's run grants reach a foreign run only through its own per-chat grants
#[tokio::test]
async fn a_phones_run_grants_reach_a_foreign_run_only_through_its_own_per_chat_grants() {
    // The `hostRuns: true` fake records its `run-*` calls here (TS `phone.calls`).
    let run_calls = crate::support::Calls::default();
    let phone = App::new(Options {
        v3: true,
        host_runs: Some(crate::support::RecordingHostRuns::fixture(run_calls.clone())),
        ..Options::with(&PHONE_RUN_GRANTS)
    })
    .await;
    let current =
        phone.send(App::authed("GET", "/chats/chat-1/runs/current/events").header("aiden-run-checkpoint", "1")).await;
    assert_eq!(current.status, 200);
    let resumed = phone
        .send(App::authed("GET", "/runs/run-1/events").header("last-event-id", "4").header("aiden-run-checkpoint", "1"))
        .await;
    assert_eq!(resumed.status, 200, "{:?}", resumed.json());
    let cancelled = phone.send(run_control("/runs/run-1/cancel", "key-phone-cancel-01", &json!({}))).await;
    assert_eq!(cancelled.status, 202);
    let answered = phone
        .send(run_control(
            "/runs/run-1/approvals/approval-1/respond",
            "key-phone-approve-1",
            &json!({"decision": "deny"}),
        ))
        .await;
    assert_eq!(answered.status, 200);
    assert_eq!(
        calls_with(&run_calls, "run-"),
        [
            format!("run-events:{DEVICE}:run-1:0:checkpoint"),
            format!("run-events:{DEVICE}:run-1:4:checkpoint"),
            format!("run-cancel:{DEVICE}:run-1:key-phone-cancel-01"),
            format!("run-approval:{DEVICE}:run-1:approval-1:key-phone-approve-1"),
        ]
    );

    // The run grants alone do not open a chat the phone could not read or write.
    let calls = crate::support::Calls::default();
    let run_only = App::new(Options {
        v3: true,
        host_runs: Some(crate::support::RecordingHostRuns::fixture(calls.clone())),
        ..Options::with(&["server:read", "runs:observe", "runs:control"])
    })
    .await;
    for path in ["/runs/run-1/events", "/chats/chat-1/runs/current/events"] {
        let response = run_only.get(path).await;
        assert_eq!(response.status, 403, "{path}");
        assert_eq!(error_code(&response), "capability_denied", "{path}");
    }
    for (path, body) in [
        ("/runs/run-1/cancel", json!({})),
        ("/runs/run-1/approvals/approval-1/respond", json!({"decision": "deny"})),
        ("/runs/run-1/questions/prompt-1/respond", json!({"outcome": "dismissed"})),
    ] {
        let response = run_only.send(run_control(path, "key-phone-denied-1", &body)).await;
        assert_eq!(response.status, 403, "{path}");
        assert_eq!(error_code(&response), "capability_denied", "{path}");
    }
    assert!(!calls.lock().unwrap().iter().any(|call| call.starts_with("run-")));
}

/// ts: a phone allowing an automation approval on a foreign run needs schedule:write, as on its own approvals
#[tokio::test]
async fn a_phone_allowing_an_automation_approval_on_a_foreign_run_needs_schedule_write_as_on_its_own_approvals() {
    use aiden_remote_host::host_runs::{
        AskOutcome, HostRunControls, HostRunOptions, HostRunOrigin, HostRunPromptResolution, HostRunRegistry,
        HostRunService, HostRunServiceOptions, InputAdmission,
    };
    use std::sync::Mutex;
    let scenario = |capabilities: Vec<&'static str>| async move {
        let mut options = HostRunOptions::new(Arc::new(|| 1_000.0));
        options.epoch = Some("epoch-router".to_owned());
        let registry = Arc::new(HostRunRegistry::new(options));
        let approvals: Arc<Mutex<Vec<String>>> = Arc::default();
        let service = HostRunService::new(HostRunServiceOptions {
            registry: Arc::clone(&registry),
            controls: HostRunControls {
                cancel: Arc::new(|_| false),
                approve: {
                    let registry = Arc::clone(&registry);
                    let approvals = Arc::clone(&approvals);
                    Arc::new(move |_run_id: &str, _chat_id: &str, approval_id: &str, allow: bool, _scope| {
                        if registry.pending_prompt(approval_id).is_none() {
                            return false;
                        }
                        let decision = if allow { "allow" } else { "deny" };
                        approvals.lock().unwrap().push(format!("{approval_id}:{decision}"));
                        registry.resolve_attention(approval_id, Some(HostRunPromptResolution::Approval { decision }));
                        true
                    })
                },
                answer: Arc::new(|_, _, _, _| AskOutcome::Rejected),
                admit_input: Arc::new(|_, _, _, _| {
                    Box::pin(async { Err(aiden_remote_host::ports::unavailable()) })
                        as aiden_remote_host::util::BoxFut<'static, aiden_remote_host::HostResult<InputAdmission>>
                }),
            },
            now: Arc::new(|| 1_000.0),
            idempotency_ttl_ms: 600_000.0,
        });
        registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
        for (approval_id, tool_name) in [("approval-create", "schedule_task"), ("approval-edit", "edit_automation")] {
            registry.publish(
                "run-1",
                "chat:approval",
                &json!({
                    "approvalId": approval_id,
                    "summary": "Create a nightly automation",
                    "toolCallId": format!("call-{approval_id}"),
                    "toolName": tool_name,
                    "scopes": ["once"],
                }),
            );
        }
        let phone = App::new(Options {
            v3: true,
            host_runs: Some(Arc::new(service) as Arc<dyn aiden_remote_host::ports::HostRunsPort>),
            ..Options::with(&capabilities)
        })
        .await;
        (phone, approvals)
    };
    let respond = |phone: &App, approval_id: &str, decision: &str, key: &str| {
        let request =
            run_control(&format!("/runs/run-1/approvals/{approval_id}/respond"), key, &json!({"decision": decision}));
        let router = Arc::clone(&phone.router);
        async move { router.handle(request).await }
    };

    let (without, approvals) = scenario(PHONE_RUN_GRANTS.to_vec()).await;
    for approval_id in ["approval-create", "approval-edit"] {
        let refused = respond(&without, approval_id, "allow", &format!("key-allow-{approval_id}")).await;
        assert_eq!(refused.status, 403, "{approval_id}");
        assert_eq!(error_code(&refused), "capability_denied", "{approval_id}");
    }
    assert!(approvals.lock().unwrap().is_empty());
    // Deny stays available without the automation grant.
    let denied = respond(&without, "approval-create", "deny", "key-deny-approval-create").await;
    assert_eq!(denied.status, 200);
    assert_eq!(*approvals.lock().unwrap(), ["approval-create:deny"]);

    let mut granted_capabilities = PHONE_RUN_GRANTS.to_vec();
    granted_capabilities.push("schedule:write");
    let (granted, approvals) = scenario(granted_capabilities).await;
    let allowed = respond(&granted, "approval-edit", "allow", "key-allow-approval-edit").await;
    assert_eq!(allowed.status, 200);
    assert_eq!(*approvals.lock().unwrap(), ["approval-edit:allow"]);
}

/// `read` waits until the test releases it (the TS source's blocked opening read).
struct GatedFeedSource {
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl aiden_remote_host::host_feed::HostFeedSource for GatedFeedSource {
    fn read(
        &self,
    ) -> aiden_remote_host::util::BoxFut<'_, aiden_remote_host::HostResult<aiden_remote_host::host_feed::HostFeedState>>
    {
        Box::pin(async move {
            self.started.notify_one();
            self.release.notified().await;
            Ok(aiden_remote_host::host_feed::HostFeedState::default())
        })
    }
}

/// ts: a revocation that wins while the host feed is opening refuses the subscription
#[tokio::test]
async fn a_revocation_that_wins_while_the_host_feed_is_opening_refuses_the_subscription() {
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let host_feed =
        Arc::new(aiden_remote_host::host_feed::HostFeedService::new(aiden_remote_host::host_feed::HostFeedOptions {
            source: Arc::new(GatedFeedSource { started: Arc::clone(&started), release: Arc::clone(&release) }),
            now: Arc::new(|| 1_000),
            heartbeat_ms: None,
            drain_timeout_ms: None,
            debounce_ms: None,
            max_events: None,
            max_bytes: None,
            snapshot_chunk_bytes: None,
            epoch: Some("epoch_router".to_owned()),
            attention_summary: None,
            live_runs: None,
        }));
    let mac = App::new(Options {
        v3: true,
        device_type: DeviceType::Mac,
        accepts_progress: true,
        host_feed_live: Some(Arc::clone(&host_feed)),
        ..Options::with(&HOST_GRANTS)
    })
    .await;
    let router = Arc::clone(&mac.router);
    let pending = tokio::spawn(async move { router.handle(App::authed("GET", "/host/events")).await });
    started.notified().await;
    // Revocation blocks the device and runs its subscription cleanup while the feed is still reading.
    mac.devices.blocked.store(true, Ordering::SeqCst);
    host_feed.revoke_device(DEVICE);
    release.notify_one();
    let response = pending.await.unwrap();
    assert_eq!(response.status, 403);
    assert_eq!(error_code(&response), "credential_revoked");
    host_feed.close();
}

/// A scheduled-task approval on `stream_id` (`toolName` decides whether Allow needs
/// `schedule:write`, as TS `approvalRequiredCapability`).
fn publish_schedule_approval(app: &App, stream_id: &str, tool_name: &str) {
    app.turns
        .owner(stream_id)
        .publish(&GenerationEvent {
            owner: remote_owner(DEVICE),
            stream_id: stream_id.to_owned(),
            body: GenerationEventBody::Approval(ApprovalPrompt {
                approval_id: "approval-1".to_owned(),
                tool_call_id: "tool-1".to_owned(),
                tool_name: tool_name.to_owned(),
                summary: JsString::from("Run a reviewed command"),
                details: Some(scheduled_task_approval_details()),
                preview: None,
                reading: None,
                scopes: None,
                auto_would_judge: false,
            }),
        })
        .unwrap();
}

/// ts: schedule:cards is offered and negotiable while approvals are wired, and the card never decides whether a phone may allow
#[tokio::test]
async fn schedule_cards_is_offered_and_negotiable_while_approvals_are_wired_and_the_card_never_decides_whether_a_phone_may_allow()
 {
    for wired in [true, false] {
        // `streamsAvailable: false`: the Rust fixture's chat surface carries the stream service.
        let app = App::new(Options {
            accepts_progress: true,
            chats: wired,
            ..Options::with(&["server:read", "chat:read", "schedule:read"])
        })
        .await;
        let server = app.get("/server").await.json().unwrap();
        assert_eq!(strings(server.get("serverCapabilities")).contains(&"schedule:cards".to_owned()), wired);
        assert!(
            !strings(server.get("capabilities")).contains(&"schedule:cards".to_owned()),
            "offered, not yet granted"
        );
        let response =
            app.send(App::authed("POST", "/device/capabilities").json(&json!({"accepts": ["schedule:cards"]}))).await;
        assert_eq!(response.status, if wired { 200 } else { 404 });
        if wired {
            assert!(strings(response.json().unwrap().get("capabilities")).contains(&"schedule:cards".to_owned()));
        } else {
            assert_eq!(error_code(&response), "not_found");
        }
    }

    // The card goes only to a device that asked for it and may read schedules. The Rust fixture
    // runs the real stream service, so a turn needs chat:write, and an automation's Allow needs
    // schedule:write (the TS fake's `approvalRequiredCapability`, set only for `blocked`).
    async fn approval_for(capabilities: &[&'static str], tool_name: &str) -> Value {
        let app = App::new(Options { approval_can_allow: Some(true), ..Options::with(capabilities) }).await;
        let stream = app.start_turn("turn-start-key-schedule-cards").await;
        app_now(&app);
        publish_schedule_approval(&app, &stream, tool_name);
        let response = app.get(&format!("/streams/{stream}/approval")).await;
        assert_eq!(response.status, 200);
        response.json().unwrap().get("approval").cloned().unwrap()
    }
    let base = ["chat:read", "chat:write", "approval:respond"];
    let with = |extra: &[&'static str]| base.iter().chain(extra).copied().collect::<Vec<_>>();
    let plain = approval_for(&with(&["schedule:read"]), "bash").await;
    assert!(plain.get("schedule").is_none());
    assert!(
        approval_for(&with(&["schedule:cards"]), "bash").await.get("schedule").is_none(),
        "a card needs schedule:read too"
    );
    let carded = approval_for(&with(&["schedule:read", "schedule:cards"]), "bash").await;
    let schedule = carded.get("schedule").cloned().expect("a schedule card");
    let mut rest = carded.as_object().unwrap().clone();
    rest.remove("schedule");
    assert_eq!(Value::Object(rest), plain, "the card is the only difference");
    assert_eq!(carded.get("canAllow").and_then(Value::as_bool), Some(true));
    assert!(carded.get("details").is_none());

    // A missing schedule-write grant still blocks Allow, with the card shown.
    let blocked = approval_for(&with(&["schedule:read", "schedule:cards"]), "schedule_task").await;
    assert_eq!(blocked.get("schedule"), Some(&schedule));
    assert_eq!(blocked.get("canAllow").and_then(Value::as_bool), Some(false));
}

/// The keep-awake test's schedule application: only settings are real. `update_settings` checks the
/// revision the way the TS fake does and records each patch.
struct KeepAwakeSettingsApp {
    settings: std::sync::Mutex<aiden_schedule::ScheduledTaskSettings>,
    writes: std::sync::Mutex<Vec<serde_json::Map<String, serde_json::Value>>>,
}

impl KeepAwakeSettingsApp {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            settings: std::sync::Mutex::new(aiden_schedule::ScheduledTaskSettings {
                enabled: true,
                default_mode: aiden_schedule::ScheduledTaskMode::Llm,
                default_permission: aiden_schedule::ScheduledTaskPermission::ReadOnly,
                default_mcp_enabled: false,
                default_notify: true,
                default_timezone: "UTC".to_owned(),
                chat_check_backs: true,
                keep_awake_while_working: false,
            }),
            writes: std::sync::Mutex::new(Vec::new()),
        })
    }

    fn revisioned(&self) -> aiden_schedule::RevisionedSettings {
        let value = self.settings.lock().unwrap().clone();
        aiden_schedule::RevisionedSettings {
            revision: aiden_schedule::remote_scheduled_settings_revision(&value),
            value,
        }
    }
}

#[async_trait::async_trait]
impl aiden_schedule::RemoteScheduleAppPort for KeepAwakeSettingsApp {
    async fn list(&self) -> Result<Vec<aiden_schedule::ScheduledTask>, String> {
        Err("unused".to_owned())
    }
    async fn get(&self, _id: &str) -> Result<aiden_schedule::ScheduledTask, String> {
        Err("unused".to_owned())
    }
    async fn save(
        &self,
        _input: aiden_schedule::ScheduledTaskInput,
        _expected_revision: Option<&str>,
    ) -> Result<aiden_schedule::ScheduledTask, String> {
        Err("unused".to_owned())
    }
    async fn remove(&self, _id: &str, _expected_revision: Option<&str>) -> Result<(), String> {
        Err("unused".to_owned())
    }
    async fn pause(
        &self,
        _id: &str,
        _expected_revision: Option<&str>,
    ) -> Result<aiden_schedule::ScheduledTask, String> {
        Err("unused".to_owned())
    }
    async fn resume(
        &self,
        _id: &str,
        _expected_revision: Option<&str>,
    ) -> Result<aiden_schedule::ScheduledTask, String> {
        Err("unused".to_owned())
    }
    async fn run_now(&self, _id: &str, _run_id: &str, _expected_revision: Option<&str>) -> Result<(), String> {
        Err("unused".to_owned())
    }
    async fn runs(&self, _id: &str) -> Result<Vec<aiden_schedule::ScheduledRun>, String> {
        Err("unused".to_owned())
    }
    fn preview(&self, _cron: &str, _timezone: &str, _count: usize) -> Result<Vec<i64>, String> {
        Err("unused".to_owned())
    }
    async fn scripts(&self, _workspace_id: Option<&str>) -> Result<Vec<String>, String> {
        Err("unused".to_owned())
    }
    async fn prepare_script(
        &self,
        _script: &str,
        _workspace_id: Option<&str>,
    ) -> Result<aiden_schedule::PreparedScriptSelection, String> {
        Err("unused".to_owned())
    }
    fn existing_script_selection(
        &self,
        _task: &aiden_schedule::ScheduledTask,
    ) -> aiden_schedule::PreparedScriptSelection {
        unreachable!("keep-awake never reads a task's script")
    }
    async fn mcp_servers(&self) -> Result<Vec<aiden_schedule::RemoteMcpServerItem>, String> {
        Err("unused".to_owned())
    }
    async fn settings(&self) -> Result<aiden_schedule::RevisionedSettings, String> {
        Ok(self.revisioned())
    }
    async fn update_settings(
        &self,
        expected_revision: &str,
        patch: serde_json::Map<String, serde_json::Value>,
        keep_awake_revision: bool,
    ) -> Result<aiden_schedule::RevisionedSettings, String> {
        let mut settings = self.settings.lock().unwrap();
        let current = if keep_awake_revision {
            aiden_schedule::remote_keep_awake_revision(&settings)
        } else {
            aiden_schedule::remote_scheduled_settings_revision(&settings)
        };
        if expected_revision != current {
            return Err("The settings changed.".to_owned());
        }
        if let Some(enabled) = patch.get("keepAwakeWhileWorking").and_then(serde_json::Value::as_bool) {
            settings.keep_awake_while_working = enabled;
        }
        self.writes.lock().unwrap().push(patch);
        drop(settings);
        Ok(self.revisioned())
    }
    fn is_running(&self, _id: &str) -> bool {
        false
    }
    async fn resolve_model(
        &self,
        _provider_id: Option<&str>,
        _model_id: Option<&str>,
    ) -> Result<aiden_schedule::ResolvedRemoteModel, String> {
        Err("unused".to_owned())
    }
}

/// ts: revision 71: keep-awake reads with schedule:read and changes only with schedule:write, If-Match and foreground confirmation
#[tokio::test]
async fn revision_71_keep_awake_reads_with_schedule_read_and_changes_only_with_schedule_write_if_match_and_foreground_confirmation()
 {
    use std::sync::atomic::AtomicBool;

    let application = KeepAwakeSettingsApp::new();
    // The controller with one run in progress: it holds exactly while the switch is on.
    let holding = Arc::new(AtomicBool::new(false));
    let make_service = |supported: bool| -> Arc<dyn aiden_remote_host::ports::SchedulesPort> {
        let held = Arc::clone(&holding);
        let applied = Arc::clone(&holding);
        let service = aiden_schedule::AidenRemoteScheduleService::new(
            application.clone(),
            None,
            Some(aiden_schedule::RemoteKeepAwakeHost {
                supported,
                holding: Some(Arc::new(move || held.load(Ordering::SeqCst))),
                apply: Some(Arc::new(move |enabled| applied.store(enabled, Ordering::SeqCst))),
            }),
        );
        Arc::new(aiden_remote_server::schedules::ScheduleServicePort::new(service))
    };
    let fixture = |capabilities: &'static [&'static str],
                   schedules: Option<Arc<dyn aiden_remote_host::ports::SchedulesPort>>| {
        App::new(Options { v3: true, schedules, ..Options::with(capabilities) })
    };
    let patch = |revision: Option<&str>, body: Value| {
        let mut request = App::authed("PATCH", "/server/keep-awake").json(&body);
        if let Some(revision) = revision {
            request = request.header("if-match", revision);
        }
        request
    };
    let flag = |body: &Value, key: &str| body.get(key).and_then(Value::as_bool);

    let app = fixture(&["server:read", "schedule:read", "schedule:write"], Some(make_service(true))).await;
    let read = app.get("/server/keep-awake").await;
    assert_eq!(read.status, 200);
    let read = read.json().unwrap();
    assert_eq!(
        [flag(&read, "supported"), flag(&read, "enabled"), flag(&read, "active")],
        [Some(true), Some(false), Some(false)]
    );
    let revision = text(&read, "revision");

    let no_confirmation = app.send(patch(Some(&revision), json!({"enabled": true}))).await;
    assert_eq!(no_confirmation.status, 409, "no foreground confirmation");
    let not_a_switch = app.send(patch(Some(&revision), json!({"enabled": "yes", "confirmedForeground": true}))).await;
    assert_eq!(not_a_switch.status, 400);
    let other_setting = app
        .send(patch(Some(&revision), json!({"enabled": true, "confirmedForeground": true, "defaultNotify": false})))
        .await;
    assert_eq!(other_setting.status, 409, "only this one setting");
    let no_if_match = app.send(patch(None, json!({"enabled": true, "confirmedForeground": true}))).await;
    assert_eq!(no_if_match.status, 400, "If-Match is required");
    assert!(application.writes.lock().unwrap().is_empty());

    let turned_on = app.send(patch(Some(&revision), json!({"enabled": true, "confirmedForeground": true}))).await;
    assert_eq!(turned_on.status, 200);
    let on = turned_on.json().unwrap();
    assert_eq!(flag(&on, "enabled"), Some(true));
    assert_eq!(flag(&on, "active"), Some(true), "the answer shows the hold the switch starts, not the state before it");
    assert_ne!(text(&on, "revision"), revision);
    assert_eq!(
        *application.writes.lock().unwrap(),
        vec![serde_json::json!({"keepAwakeWhileWorking": true}).as_object().unwrap().clone()],
        "nothing else in the settings changes"
    );
    // The old revision is stale now.
    let stale = app.send(patch(Some(&revision), json!({"enabled": false, "confirmedForeground": true}))).await;
    assert_eq!(stale.status, 409);
    let off =
        app.send(patch(Some(&text(&on, "revision")), json!({"enabled": false, "confirmedForeground": true}))).await;
    let off = off.json().unwrap();
    assert_eq!(
        [flag(&off, "enabled"), flag(&off, "active")],
        [Some(false), Some(false)],
        "turning it off during a run lets go at once"
    );

    let read_only = fixture(&["server:read", "schedule:read"], Some(make_service(true))).await;
    assert_eq!(read_only.get("/server/keep-awake").await.status, 200);
    let refused = read_only.send(patch(Some("ka_any"), json!({"enabled": false, "confirmedForeground": true}))).await;
    assert_eq!(refused.status, 403);

    // A host that can't stay awake says so, and refuses to turn it on.
    let unsupported = fixture(&["server:read", "schedule:read", "schedule:write"], Some(make_service(false))).await;
    let read = unsupported.get("/server/keep-awake").await.json().unwrap();
    assert_eq!(
        [flag(&read, "supported"), flag(&read, "enabled"), flag(&read, "active")],
        [Some(false), Some(false), None]
    );
    let refused = unsupported
        .send(patch(Some(&text(&read, "revision")), json!({"enabled": true, "confirmedForeground": true})))
        .await;
    assert_eq!(refused.status, 400);

    // The headless server wires no keep-awake: both methods are missing.
    let headless = fixture(&["server:read", "schedule:read", "schedule:write"], None).await;
    assert_eq!(headless.get("/server/keep-awake").await.status, 404);
    let missing = headless.send(patch(Some("ka_any"), json!({"enabled": true, "confirmedForeground": true}))).await;
    assert_eq!(missing.status, 404);
}
