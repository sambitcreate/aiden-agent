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
use aiden_remote_server::router::{BodySource, remote_route_template};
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
