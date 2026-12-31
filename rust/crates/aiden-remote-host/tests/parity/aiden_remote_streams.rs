//! port-of: main/services/aiden-remote-streams.test.ts

use std::collections::HashSet;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_host::HostError;
use aiden_remote_host::streams::journal::{
    empty_snapshot, merge_journal, parse_snapshot, remove_revoked_device_streams,
};
use aiden_remote_host::streams::{
    ApprovalProjection, EventCursor, Pull, StreamOptions, StreamOwner, StreamService, StreamState,
};
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_proto::{Capability, ErrorCode};

fn decision(value: ApprovalDecision) -> &'static str {
    if value == ApprovalDecision::Allow { "allow" } else { "deny" }
}

fn scope_name(value: Option<ApprovalScope>) -> &'static str {
    match value {
        Some(ApprovalScope::Chat) => "chat",
        Some(ApprovalScope::Always) => "always",
        _ => "once",
    }
}

type Log = Arc<Mutex<Vec<String>>>;

struct App {
    service: StreamService,
    cancelled: Log,
    approvals: Log,
    now: Arc<AtomicI64>,
}

impl App {
    fn set_now(&self, value: i64) {
        self.now.store(value, Ordering::SeqCst);
    }
}

fn clock(now: &Arc<AtomicI64>) -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let now = now.clone();
    Arc::new(move || now.load(Ordering::SeqCst))
}

fn fixed(value: i64) -> Arc<dyn Fn() -> i64 + Send + Sync> {
    Arc::new(move || value)
}

/// The TS `fixture()`.
fn fixture() -> App {
    let now = Arc::new(AtomicI64::new(1_000));
    let cancelled: Log = Arc::default();
    let approvals: Log = Arc::default();
    let options = StreamOptions::new(
        clock(&now),
        Arc::new({
            let cancelled = cancelled.clone();
            move |stream, owner| {
                cancelled.lock().unwrap().push(format!("{stream}:{owner}"));
                true
            }
        }),
        Arc::new({
            let approvals = approvals.clone();
            move |id, d, owner, _| {
                approvals.lock().unwrap().push(format!("{id}:{}:{owner}", decision(d)));
                true
            }
        }),
    );
    App { service: StreamService::new(options).unwrap(), cancelled, approvals, now }
}

fn plain(now: i64) -> StreamOptions {
    StreamOptions::new(fixed(now), Arc::new(|_, _| true), Arc::new(|_, _, _, _| true))
}

fn send(owner: &StreamOwner, channel: &str, payload: Value) {
    owner.send(channel, &payload).unwrap();
}

fn done(owner: &StreamOwner, id: &str) {
    send(owner, "chat:done", json!({ "chat": { "messages": [{ "id": id, "role": "assistant" }] } }));
}

fn events(service: &StreamService, index: usize) -> Vec<Value> {
    service.snapshot().get("streams").unwrap().as_array().unwrap()[index]
        .get("events")
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

/// The events of one stream inside a snapshot value.
fn snapshot_events(snapshot: &Value, index: usize) -> Vec<Value> {
    snapshot.get("streams").unwrap().as_array().unwrap()[index].get("events").unwrap().as_array().unwrap().clone()
}

fn streams(service: &StreamService) -> Vec<Value> {
    service.snapshot().get("streams").unwrap().as_array().unwrap().clone()
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

fn code<T: std::fmt::Debug>(result: Result<T, aiden_remote_host::HostError>) -> ErrorCode {
    result.unwrap_err().code().unwrap()
}

fn assert_exact_snapshot_bytes(service: &StreamService) {
    let expected = service.snapshot_bytes();
    let actual = aiden_json::to_string(&service.snapshot()).len();
    assert_eq!(expected, actual);
    assert!(actual <= 16 * 1_024 * 1_024);
}

/// Pulls every available frame. Returns the frames and whether the stream ended.
fn drain(cursor: &mut EventCursor) -> (Vec<String>, bool) {
    let mut frames = Vec::new();
    loop {
        match cursor.pull() {
            Pull::Frames(next) => frames.extend(next),
            Pull::Wait | Pull::Abort => return (frames, false),
            Pull::End => {
                cursor.close(true);
                return (frames, true);
            }
        }
    }
}

/// `parseSseEventFrames`: each frame's data, checked against its id and event lines.
fn parse_frames(frames: &[String]) -> Vec<Value> {
    frames
        .iter()
        .map(|frame| {
            let mut lines = frame.lines();
            let id: f64 = lines.next().unwrap().strip_prefix("id: ").unwrap().parse().unwrap();
            let event = lines.next().unwrap().strip_prefix("event: ").unwrap().to_owned();
            let data = aiden_json::parse(lines.next().unwrap().strip_prefix("data: ").unwrap()).unwrap();
            assert!(id >= 1.0);
            assert_eq!(field(&data, "sequence").as_f64(), Some(id));
            assert_eq!(field(&data, "type").as_str(), Some(event.as_str()));
            assert!(matches!(aiden_remote_proto::sse::parse_stream_event(&data), Ok(Some(_))));
            data
        })
        .collect()
}

fn seq(event: &Value) -> u64 {
    field(event, "sequence").as_f64().unwrap() as u64
}

/// ts: remote stream journals typed events and is isolated to its paired device
#[tokio::test]
async fn remote_stream_journals_typed_events_and_is_isolated_to_its_paired_device() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:delta", json!({ "streamId": "stream-1", "delta": "Hello" }));
    send(&owner, "chat:reasoning-delta", json!({ "streamId": "stream-1", "delta": "Think" }));
    send(&owner, "chat:tool", json!({ "streamId": "stream-1", "phase": "call", "toolName": "read_file" }));
    send(&owner, "chat:tool", json!({ "streamId": "stream-1", "phase": "result", "toolName": "read_file" }));
    send(
        &owner,
        "chat:done",
        json!({ "streamId": "stream-1", "chat": { "messages": [{ "id": "assistant-1", "role": "assistant" }] } }),
    );
    let status = app.service.status("device-1", "stream-1").unwrap();
    assert_eq!(status.state, StreamState::Done);
    assert_eq!(status.last_sequence, 6);
    assert_eq!(code(app.service.status("device-2", "stream-1")), ErrorCode::NotFound);
}

/// ts: Mac-side cancellation is projected as cancelled instead of a successful completion
#[tokio::test]
async fn mac_side_cancellation_is_projected_as_cancelled_instead_of_a_successful_completion() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:delta", json!({ "delta": "Partial" }));
    send(
        &owner,
        "chat:done",
        json!({
            "chat": { "messages": [{ "id": "assistant-1", "role": "assistant" }] },
            "timeline": { "version": 3, "generationId": "stream-1", "status": "cancelled", "startedAt": 1_000, "finishedAt": 2_000, "cancellationOrigin": "user_stop", "steps": [] },
        }),
    );
    assert_eq!(app.service.status("device-1", "stream-1").unwrap().state, StreamState::Cancelled);
    let terminal = events(&app.service, 0).pop().unwrap();
    assert_eq!(field(&terminal, "type"), &Value::from("cancelled"));
    assert_eq!(field(&terminal, "payload"), &json!({ "source": "server" }));
}

/// ts: Mac-side initialization cancellation without a timeline remains a terminal cancellation
#[tokio::test]
async fn mac_side_initialization_cancellation_without_a_timeline_remains_a_terminal_cancellation() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(
        &owner,
        "chat:done",
        json!({ "streamId": "stream-1", "content": "", "cancelled": true, "cancellationOrigin": "user_stop" }),
    );
    assert_eq!(app.service.status("device-1", "stream-1").unwrap().state, StreamState::Cancelled);
    let terminal = events(&app.service, 0).pop().unwrap();
    assert_eq!(field(&terminal, "type"), &Value::from("cancelled"));
    assert_eq!(field(&terminal, "payload"), &json!({ "source": "server" }));
}

/// ts: provider failure remains a replayable terminal error with its safe message
#[tokio::test]
async fn provider_failure_remains_a_replayable_terminal_error_with_its_safe_message() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:error", json!({ "message": "The model provider could not complete this response." }));
    assert_eq!(app.service.status("device-1", "stream-1").unwrap().state, StreamState::Error);
    let mut cursor = app.service.open_events("device-1", "stream-1", 0, false).unwrap();
    let (frames, ended) = drain(&mut cursor);
    assert!(ended);
    let output = frames.concat();
    assert!(output.contains("event: error"));
    assert!(output.contains("The model provider could not complete this response."));
}

/// ts: explicit cancellation dominates a racing provider error and private diagnostics stay local
#[tokio::test]
async fn explicit_cancellation_dominates_a_racing_provider_error_and_private_diagnostics_stay_local() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    app.service.cancel("device-1", "stream-1", "cancel-race-key-0001").await.unwrap();
    send(&owner, "chat:error", json!({ "message": "/Users/private/project: provider token sk-private failed" }));
    let terminal = events(&app.service, 0).pop().unwrap();
    assert_eq!(app.service.status("device-1", "stream-1").unwrap().state, StreamState::Cancelled);
    assert_eq!(field(&terminal, "type"), &Value::from("cancelled"));
    let text = aiden_json::to_string(&terminal);
    assert!(!text.contains("Users") && !text.contains("sk-private"));
}

/// ts: provider errors expose only fixed product-owned copy
#[tokio::test]
async fn provider_errors_expose_only_fixed_product_owned_copy() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:error", json!({ "message": "/Users/private/project: provider token sk-private failed" }));
    let terminal = events(&app.service, 0).pop().unwrap();
    assert_eq!(field(&terminal, "type"), &Value::from("error"));
    assert_eq!(
        field(&terminal, "payload"),
        &json!({ "code": "internal_error", "message": "The model provider could not complete this response." })
    );
}

/// ts: subscriber disconnect does not cancel work and reconnect replays completion
#[tokio::test]
async fn subscriber_disconnect_does_not_cancel_work_and_reconnect_replays_completion() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let mut first = app.service.open_events("device-1", "stream-1", 0, false).unwrap();
    drain(&mut first);
    first.close(false);
    send(&owner, "chat:delta", json!({ "delta": "Finished while offline" }));
    done(&owner, "assistant-1");
    assert_eq!(app.service.status("device-1", "stream-1").unwrap().state, StreamState::Done);
    assert!(app.cancelled.lock().unwrap().is_empty());
    let mut replay = app.service.open_events("device-1", "stream-1", 1, false).unwrap();
    let (frames, ended) = drain(&mut replay);
    assert!(ended);
    let output = frames.concat();
    assert!(output.contains("Finished while offline"));
    assert!(output.contains("event: done"));
}

/// ts: SSE replay emits frozen envelopes and closes after a terminal event
#[tokio::test]
async fn sse_replay_emits_frozen_envelopes_and_closes_after_a_terminal_event() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:delta", json!({ "delta": "Hello" }));
    done(&owner, "assistant-1");
    let mut cursor = app.service.open_events("device-1", "stream-1", 0, false).unwrap();
    let (frames, ended) = drain(&mut cursor);
    assert!(ended);
    let output = frames.concat();
    assert!(output.contains("event: text_delta"));
    assert!(output.contains("\"messageId\":\"assistant-1\""));
}

/// ts: approval scopes reach the host only when offered, allowed and chosen
#[tokio::test]
async fn approval_scopes_reach_the_host_only_when_offered_allowed_and_chosen() {
    let decisions: Log = Arc::default();
    let service = StreamService::new(StreamOptions::new(
        fixed(1_000),
        Arc::new(|_, _| true),
        Arc::new({
            let decisions = decisions.clone();
            move |id, d, _, scope| {
                decisions.lock().unwrap().push(format!("{id}:{}:{}", decision(d), scope_name(scope)));
                true
            }
        }),
    ))
    .unwrap();
    let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let ask = |id: &str, extra: Value| {
        let mut payload = json!({ "approvalId": id, "toolCallId": format!("{id}-call"), "toolName": "run_command", "summary": "npm test" });
        for (key, value) in extra.as_object().unwrap().iter() {
            payload.as_object_mut().unwrap().insert(key.as_str(), value.clone());
        }
        send(&owner, "chat:approval", payload);
    };

    ask("scoped", json!({ "scopes": ["always", "bogus", "chat"] }));
    assert_eq!(
        service.pending_approval("device-1", "stream-1").unwrap().unwrap().scopes,
        Some(vec![ApprovalScope::Once, ApprovalScope::Chat, ApprovalScope::Always])
    );
    let resolved = service
        .respond_approval(
            "device-1",
            "scoped",
            ApprovalDecision::Allow,
            "scope-allow-key-00001",
            Some(ApprovalScope::Always),
        )
        .await
        .unwrap();
    assert_eq!(field(&resolved, "scope"), &Value::from("always"));
    assert_eq!(
        code(
            service
                .respond_approval(
                    "device-1",
                    "scoped",
                    ApprovalDecision::Allow,
                    "scope-allow-key-00001",
                    Some(ApprovalScope::Chat)
                )
                .await
        ),
        ErrorCode::IdempotencyConflict
    );

    ask("once-only", json!({ "scopes": ["once"] }));
    assert_eq!(service.pending_approval("device-1", "stream-1").unwrap().unwrap().scopes, None);
    assert_eq!(
        code(
            service
                .respond_approval(
                    "device-1",
                    "once-only",
                    ApprovalDecision::Allow,
                    "scope-refused-key-001",
                    Some(ApprovalScope::Always)
                )
                .await
        ),
        ErrorCode::InvalidRequest
    );
    let once = service
        .respond_approval("device-1", "once-only", ApprovalDecision::Allow, "scope-once-key-000001", None)
        .await
        .unwrap();
    assert!(once.get("scope").is_none());

    ask("host-only", json!({ "scopes": ["once", "chat"], "details": { "kind": "not-a-real-kind" } }));
    let host_only = service.pending_approval("device-1", "stream-1").unwrap().unwrap();
    assert!(!host_only.can_allow);
    assert_eq!(host_only.scopes, None);

    ask("host-deny", json!({ "scopes": ["once", "chat", "always"] }));
    assert!(service.respond_approval_from_host(
        "chat-1",
        "host-deny",
        ApprovalDecision::Deny,
        Some(ApprovalScope::Always)
    ));
    ask("host-partial", json!({ "scopes": ["once", "chat"] }));
    assert!(service.respond_approval_from_host(
        "chat-1",
        "host-partial",
        ApprovalDecision::Allow,
        Some(ApprovalScope::Always)
    ));
    assert_eq!(
        *decisions.lock().unwrap(),
        vec!["scoped:allow:always", "once-only:allow:once", "host-deny:deny:once", "host-partial:allow:once"]
    );
}

/// ts: the desktop card's change preview never reaches a paired phone
#[tokio::test]
async fn the_desktop_card_s_change_preview_never_reaches_a_paired_phone() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(
        &owner,
        "chat:approval",
        json!({
            "approvalId": "approval-preview", "toolCallId": "call-1", "toolName": "edit_file", "summary": "Edit file: src/secret.ts",
            "preview": { "kind": "file", "operation": "edit", "path": "src/secret.ts", "lines": [{ "type": "added", "text": "const token = 'preview-only-contents';" }], "added": 1, "removed": 0, "omittedLines": 0 },
        }),
    );
    let pending = app.service.pending_approval("device-1", "stream-1").unwrap().unwrap();
    assert_eq!(pending.summary, "Edit file: src/secret.ts");
    assert!(pending.can_allow);
    let mut cursor = app.service.open_events("device-1", "stream-1", 0, false).unwrap();
    let output = drain(&mut cursor).0.concat();
    assert!(output.contains("event: approval_required"));
    let all = aiden_json::to_string(&pending.to_value()) + &output;
    assert!(!all.contains("preview-only-contents") && !all.contains("\"preview\""));
}

/// ts: cancel and approval decisions are bound to the owning device and owner identity
#[tokio::test]
async fn cancel_and_approval_decisions_are_bound_to_the_owning_device_and_owner_identity() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:approval", json!({ "approvalId": "approval-1", "summary": "Write a file" }));
    assert_eq!(
        code(
            app.service
                .respond_approval("device-2", "approval-1", ApprovalDecision::Allow, "wrong-device-key-0001", None)
                .await
        ),
        ErrorCode::ApprovalExpired
    );
    let resolved = app
        .service
        .respond_approval("device-1", "approval-1", ApprovalDecision::Deny, "approval-deny-key-001", None)
        .await
        .unwrap();
    assert_eq!(
        app.service
            .respond_approval("device-1", "approval-1", ApprovalDecision::Deny, "approval-deny-key-001", None)
            .await
            .unwrap(),
        resolved
    );
    assert_eq!(
        code(
            app.service
                .respond_approval("device-1", "approval-1", ApprovalDecision::Allow, "approval-deny-key-001", None)
                .await
        ),
        ErrorCode::IdempotencyConflict
    );
    assert_eq!(field(&resolved, "decision"), &Value::from("deny"));
    assert_eq!(app.approvals.lock().unwrap().len(), 1);
    let status = app.service.cancel("device-1", "stream-1", "cancel-stream-key-001").await.unwrap();
    assert_eq!(app.service.cancel("device-1", "stream-1", "cancel-stream-key-001").await.unwrap(), status);
    assert_eq!(status.state, StreamState::Reconciling);
    assert_eq!(app.cancelled.lock().unwrap().len(), 1);
}

/// ts: a stop sent before the turn is admitted reaches the generation once it starts
#[tokio::test]
async fn a_stop_sent_before_the_turn_is_admitted_reaches_the_generation_once_it_starts() {
    let cancelled: Log = Arc::default();
    let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let service = StreamService::new(StreamOptions::new(
        fixed(1_000),
        Arc::new({
            let (cancelled, started) = (cancelled.clone(), started.clone());
            move |stream, owner| {
                if !started.load(Ordering::SeqCst) {
                    return false;
                }
                cancelled.lock().unwrap().push(format!("{stream}:{owner}"));
                true
            }
        }),
        Arc::new(|_, _, _, _| true),
    ))
    .unwrap();
    let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let stopped = service.cancel("device-1", "stream-1", "early-stop-key-00001").await.unwrap();
    assert_eq!(stopped.state, StreamState::Reconciling);
    assert!(cancelled.lock().unwrap().is_empty());

    started.store(true, Ordering::SeqCst);
    service.mark_running("device-1", "stream-1").unwrap();
    assert_eq!(*cancelled.lock().unwrap(), vec![format!("stream-1:{}", owner.document_id)]);
    assert_eq!(service.status("device-1", "stream-1").unwrap().state, StreamState::Reconciling);
    let states: Vec<Value> = events(&service, 0)
        .iter()
        .filter(|e| field(e, "type") == &Value::from("status"))
        .map(|e| field(field(e, "payload"), "state").clone())
        .collect();
    assert!(!states.contains(&Value::from("running")));
}

/// ts: schedule-tool approvals declare the schedule-write capability boundary
#[tokio::test]
async fn schedule_tool_approvals_declare_the_schedule_write_capability_boundary() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(
        &owner,
        "chat:approval",
        json!({ "approvalId": "approval-1", "summary": "Create a daily brief", "toolName": "schedule_task" }),
    );
    assert_eq!(
        app.service.approval_required_capability("device-1", "approval-1").unwrap(),
        Some(Capability::ScheduleWrite)
    );
    send(
        &owner,
        "chat:approval",
        json!({ "approvalId": "approval-edit", "summary": "Update a daily brief", "toolName": "edit_automation" }),
    );
    assert_eq!(
        app.service.approval_required_capability("device-1", "approval-edit").unwrap(),
        Some(Capability::ScheduleWrite)
    );
    assert_eq!(code(app.service.approval_required_capability("device-2", "approval-1")), ErrorCode::ApprovalExpired);
    send(
        &owner,
        "chat:approval",
        json!({ "approvalId": "approval-2", "summary": "Read a file", "toolName": "read_file" }),
    );
    assert_eq!(app.service.approval_required_capability("device-1", "approval-2").unwrap(), None);
}

/// ts: approval status is authoritative across reconnect and can be resolved from the host
#[tokio::test]
async fn approval_status_is_authoritative_across_reconnect_and_can_be_resolved_from_the_host() {
    let changed: Log = Arc::default();
    let decisions: Log = Arc::default();
    let mut options = StreamOptions::new(
        fixed(1_000),
        Arc::new(|_, _| true),
        Arc::new({
            let decisions = decisions.clone();
            move |id, d, owner, _| {
                decisions.lock().unwrap().push(format!("{id}:{}:{owner}", decision(d)));
                true
            }
        }),
    );
    options.notify_approval_changed = Some(Arc::new({
        let changed = changed.clone();
        move |chat: &str| changed.lock().unwrap().push(chat.to_owned())
    }));
    let service = StreamService::new(options).unwrap();
    let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(
        &owner,
        "chat:approval",
        json!({ "approvalId": "approval-1", "summary": "", "toolCallId": "tool-call-1", "toolName": "run_command" }),
    );
    let pending = service.pending_approval("device-1", "stream-1").unwrap().unwrap();
    assert_eq!(
        pending.to_value(),
        json!({
            "approvalId": "approval-1", "streamId": "stream-1", "chatId": "chat-1", "summary": "Aiden needs approval.",
            "toolCallId": "tool-call-1", "toolName": "run_command", "expiresAt": "1970-01-01T00:05:01.000Z", "canAllow": true,
        })
    );
    assert_eq!(service.pending_approval_for_chat("chat-1").unwrap().approval_id, "approval-1");
    assert!(!service.respond_approval_from_host("wrong-chat", "approval-1", ApprovalDecision::Allow, None));
    assert!(service.respond_approval_from_host("chat-1", "approval-1", ApprovalDecision::Allow, None));
    assert_eq!(service.pending_approval("device-1", "stream-1").unwrap(), None);
    assert_eq!(service.status("device-1", "stream-1").unwrap().state, StreamState::Running);
    assert_eq!(decisions.lock().unwrap().len(), 1);
    assert_eq!(*changed.lock().unwrap(), vec!["chat-1", "chat-1"]);
}

/// ts: multiple approvals remain queued and cancellation synchronously clears them
#[tokio::test]
async fn multiple_approvals_remain_queued_and_cancellation_synchronously_clears_them() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:approval", json!({ "approvalId": "approval-1", "summary": "First" }));
    send(&owner, "chat:approval", json!({ "approvalId": "approval-2", "summary": "Second" }));
    assert_eq!(app.service.pending_approval("device-1", "stream-1").unwrap().unwrap().approval_id, "approval-1");
    assert!(app.service.respond_approval_from_host("chat-1", "approval-1", ApprovalDecision::Allow, None));
    assert_eq!(app.service.status("device-1", "stream-1").unwrap().state, StreamState::WaitingForApproval);
    assert_eq!(app.service.pending_approval("device-1", "stream-1").unwrap().unwrap().approval_id, "approval-2");

    let cancelled = app.service.cancel("device-1", "stream-1", "cancel-waiting-key-01").await.unwrap();
    assert_eq!(cancelled.state, StreamState::Reconciling);
    assert_eq!(app.service.pending_approval("device-1", "stream-1").unwrap(), None);
    assert_eq!(app.service.pending_approval_for_chat("chat-1"), None);
    assert!(app.approvals.lock().unwrap().iter().any(|e| e.contains("approval-2:deny")));
    assert_eq!(
        code(
            app.service
                .respond_approval("device-1", "approval-2", ApprovalDecision::Allow, "approval-after-cancel-1", None)
                .await
        ),
        ErrorCode::ApprovalExpired
    );
}

/// ts: empty assistant IDs never poison the durable stream journal
#[tokio::test]
async fn empty_assistant_ids_never_poison_the_durable_stream_journal() {
    let persisted = Arc::new(AtomicI64::new(0));
    let mut options = plain(1_000);
    options.persist = Some(Arc::new({
        let persisted = persisted.clone();
        move |write| {
            let persisted = persisted.clone();
            Box::pin(async move {
                parse_snapshot(&write.live)?;
                if let Some(archive) = &write.archive {
                    parse_snapshot(archive)?;
                }
                persisted.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }
    }));
    let service = StreamService::new(options).unwrap();
    let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:delta", json!({ "delta": "" }));
    send(&owner, "chat:reasoning-delta", json!({ "delta": "" }));
    send(&owner, "chat:tool", json!({ "phase": "call", "toolName": "" }));
    done(&owner, "");
    service.settle_persistence().await.unwrap();
    let mut journal = events(&service, 0);
    let terminal = journal.pop().unwrap();
    assert_eq!(field(&terminal, "payload"), &json!({ "messageId": "assistant_turn-1" }));
    assert_eq!(field(&journal.pop().unwrap(), "payload"), &json!({ "toolId": "tool_1", "name": "Tool" }));
    assert!(parse_snapshot(&service.snapshot()).is_ok());
    assert!(persisted.load(Ordering::SeqCst) > 0);
}

/// ts: unpaired UTF-16 from provider notifications is sanitized before persistence
#[tokio::test]
async fn unpaired_utf_16_from_provider_notifications_is_sanitized_before_persistence() {
    let mut options = plain(1_000);
    options.persist = Some(Arc::new(|write| {
        Box::pin(async move {
            merge_journal(&write.archive.unwrap_or_else(empty_snapshot), &write.live)?;
            Ok(())
        })
    }));
    let service = StreamService::new(options).unwrap();
    let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let lone = |prefix: &str, unit: u16, suffix: &str| {
        let mut units: Vec<u16> = prefix.encode_utf16().collect();
        units.push(unit);
        units.extend(suffix.encode_utf16());
        Value::String(aiden_json::JsString::from_utf16(&units))
    };
    let payload = |pairs: Vec<(&str, Value)>| {
        let mut object = aiden_json::Object::new();
        for (key, value) in pairs {
            object.insert(key, value);
        }
        Value::Object(object)
    };
    send(&owner, "chat:delta", payload(vec![("delta", lone("bad", 0xd800, "delta"))]));
    send(&owner, "chat:reasoning-delta", payload(vec![("delta", lone("bad", 0xdc00, "reasoning"))]));
    send(&owner, "chat:tool", payload(vec![("phase", "call".into()), ("toolName", lone("bad", 0xd800, "tool"))]));
    send(
        &owner,
        "chat:timeline",
        payload(vec![(
            "timeline",
            payload(vec![(
                "steps",
                Value::Array(vec![payload(vec![("kind", "tool".into()), ("label", lone("bad", 0xdc00, "label"))])]),
            )]),
        )]),
    );
    send(
        &owner,
        "chat:approval",
        payload(vec![("approvalId", "approval-1".into()), ("summary", lone("bad", 0xd800, "summary"))]),
    );
    service.respond_approval_from_host("chat-1", "approval-1", ApprovalDecision::Deny, None);
    let message = payload(vec![("id", lone("bad", 0xdc00, "id")), ("role", "assistant".into())]);
    send(&owner, "chat:done", payload(vec![("chat", payload(vec![("messages", Value::Array(vec![message]))]))]));
    service.settle_persistence().await.unwrap();
    assert!(parse_snapshot(&service.snapshot()).is_ok());
    let text = aiden_json::to_string(&service.snapshot());
    assert!(!text.contains("\\ud800") && !text.contains("\\udc00"));
}

/// ts: aggregate stream journals stay within the durable snapshot budget
#[tokio::test]
async fn aggregate_stream_journals_stay_within_the_durable_snapshot_budget() {
    let mut options = plain(1_000);
    options.persist = Some(Arc::new(|write| {
        Box::pin(async move {
            merge_journal(&write.archive.unwrap_or_else(empty_snapshot), &write.live)?;
            Ok(())
        })
    }));
    let service = StreamService::new(options).unwrap();
    let old = service.create("device-1", "old", "old-chat", "old-turn").unwrap();
    done(&old, "assistant");
    for stream_index in 0..3 {
        let owner = service
            .create(
                "device-1",
                &format!("stream-{stream_index}"),
                &format!("chat-{stream_index}"),
                &format!("turn-{stream_index}"),
            )
            .unwrap();
        for index in 0..35 {
            send(&owner, "chat:delta", json!({ "delta": format!("{stream_index}:{index}:{}", "x".repeat(199_990)) }));
            assert_exact_snapshot_bytes(&service);
        }
    }
    service.settle_persistence().await.unwrap();
    let snapshot = service.snapshot();
    assert!(parse_snapshot(&snapshot).is_ok());
    assert!(aiden_json::to_string(&snapshot).len() <= 16 * 1_024 * 1_024);
    assert!(!streams(&service).iter().any(|s| field(s, "streamId") == &Value::from("old")));
    assert_eq!(service.turn_id_for("old-chat", "old").as_deref(), Some("old-turn"));
}

/// ts: restart restores terminal journals and marks active work interrupted
#[tokio::test]
async fn restart_restores_terminal_journals_and_marks_active_work_interrupted() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:delta", json!({ "delta": "Partial" }));
    let mut options = StreamOptions::new(fixed(20_000), Arc::new(|_, _| false), Arc::new(|_, _, _, _| false));
    options.snapshot = Some(app.service.snapshot());
    let restarted = StreamService::new(options).unwrap();
    let status = restarted.status("device-1", "stream-1").unwrap();
    assert_eq!(status.state, StreamState::Interrupted);
    assert_eq!(status.last_sequence, 3);
    assert_exact_snapshot_bytes(&restarted);
}

/// ts: revocation closes only the selected device streams and approval expiry denies safely
#[tokio::test]
async fn revocation_closes_only_the_selected_device_streams_and_approval_expiry_denies_safely() {
    let app = fixture();
    let first = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let second = app.service.create("device-2", "stream-2", "chat-2", "turn-2").unwrap();
    send(&first, "chat:approval", json!({ "approvalId": "approval-1", "summary": "Change a file" }));
    // An open reader knows it at once, also while its client reads too slowly to be asked for more.
    let read = |device: &str, stream: &str| app.service.open_events(device, stream, 0, false).unwrap();
    let (first_reader, second_reader) = (read("device-1", "stream-1"), read("device-2", "stream-2"));
    assert!(!first_reader.is_closed());
    app.service.revoke_device("device-1").await.unwrap();
    assert!(first_reader.is_closed() && !second_reader.is_closed());
    assert_eq!(code(app.service.status("device-1", "stream-1")), ErrorCode::NotFound);
    assert_eq!(app.service.status("device-2", "stream-2").unwrap().state, StreamState::Queued);
    assert_eq!(app.cancelled.lock().unwrap().len(), 1);
    assert!(app.approvals.lock().unwrap().iter().any(|e| e.contains("approval-1:deny")));

    send(&second, "chat:approval", json!({ "approvalId": "approval-2", "summary": "Run a command" }));
    app.set_now(1_000 + 5 * 60 * 1_000 + 1);
    let expired = app.service.status("device-2", "stream-2").unwrap();
    assert!(app.approvals.lock().unwrap().iter().any(|e| e.contains("approval-2:deny")));
    assert_eq!(expired.state, StreamState::Running);
    assert_eq!(app.service.pending_approval("device-2", "stream-2").unwrap(), None);
}

/// ts: revoking one device releases every retained journal without consuming another device's capacity
#[tokio::test]
async fn revoking_one_device_releases_every_retained_journal_without_consuming_another_device_s_capacity() {
    let app = fixture();
    for index in 0..256 {
        let owner = app
            .service
            .create("device-a", &format!("stream-a-{index}"), &format!("chat-{index}"), &format!("turn-{index}"))
            .unwrap();
        done(&owner, &format!("assistant-{index}"));
    }
    assert_eq!(
        code(app.service.create("device-b", "stream-b-blocked", "chat-b", "turn-b").map(|_| ())),
        ErrorCode::RateLimited
    );
    app.service.revoke_device("device-a").await.unwrap();
    let owner = app.service.create("device-b", "stream-b", "chat-b", "turn-b").unwrap();
    assert!(!owner.document_id.is_empty());
    assert_eq!(app.service.status("device-b", "stream-b").unwrap().state, StreamState::Queued);
    assert!(!streams(&app.service).iter().any(|s| field(s, "deviceId") == &Value::from("device-a")));
}

/// ts: restart filtering durably excludes journals owned by authoritative revoked devices
#[tokio::test]
async fn restart_filtering_durably_excludes_journals_owned_by_authoritative_revoked_devices() {
    let app = fixture();
    app.service.create("device-a", "stream-a", "chat-a", "turn-a").unwrap();
    app.service.create("device-b", "stream-b", "chat-b", "turn-b").unwrap();
    let filtered =
        remove_revoked_device_streams(&app.service.snapshot(), &HashSet::from(["device-a".to_owned()])).unwrap();
    let devices: Vec<&Value> =
        filtered.get("streams").unwrap().as_array().unwrap().iter().map(|s| field(s, "deviceId")).collect();
    assert_eq!(devices, vec![&Value::from("device-b")]);
}

/// ts: turnIdFor resolves issued turn identities and survives pruning and restart
#[tokio::test]
async fn turnidfor_resolves_issued_turn_identities_and_survives_pruning_and_restart() {
    let app = fixture();
    app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    assert_eq!(app.service.turn_id_for("chat-1", "stream-1").as_deref(), Some("turn-1"));
    assert_eq!(app.service.turn_id_for("chat-2", "stream-1"), None);
    assert_eq!(app.service.turn_id_for("chat-1", "stream-9"), None);
    let owner = app.service.create("device-1", "stream-2", "chat-1", "turn-2").unwrap();
    done(&owner, "assistant-2");
    app.set_now(1_000 + 30 * 24 * 60 * 60 * 1_000);
    app.service.create("device-1", "stream-3", "chat-1", "turn-3").unwrap();
    assert!(!streams(&app.service).iter().any(|s| field(s, "streamId") == &Value::from("stream-2")));
    assert_eq!(app.service.turn_id_for("chat-1", "stream-2").as_deref(), Some("turn-2"));

    let mut options = plain(2_000);
    options.snapshot = Some(app.service.snapshot());
    let restored = StreamService::new(options).unwrap();
    assert_eq!(restored.turn_id_for("chat-1", "stream-2").as_deref(), Some("turn-2"));
    assert_eq!(restored.turn_id_for("chat-1", "stream-1").as_deref(), Some("turn-1"));
    assert_eq!(restored.turn_id_for("chat-2", "stream-2"), None);
}

/// ts: a reconnecting client replays folded deltas in order with contiguous ids
#[tokio::test]
async fn a_reconnecting_client_replays_folded_deltas_in_order_with_contiguous_ids() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let mut live = app.service.open_events("device-1", "stream-1", 0, false).unwrap();
    let mut live_frames = drain(&mut live).0;
    for delta in ["Hel", "lo"] {
        send(&owner, "chat:delta", json!({ "delta": delta }));
        live_frames.extend(drain(&mut live).0);
    }
    live.close(false);
    for delta in [" wor", "ld"] {
        send(&owner, "chat:delta", json!({ "delta": delta }));
    }
    send(&owner, "chat:tool", json!({ "phase": "call", "toolName": "read_file" }));
    send(&owner, "chat:tool", json!({ "phase": "result", "toolName": "read_file" }));
    for delta in ["!", "!"] {
        send(&owner, "chat:delta", json!({ "delta": delta }));
    }
    done(&owner, "assistant-1");

    let shape = |frames: &[Value]| -> Vec<(String, Option<String>)> {
        frames
            .iter()
            .map(|f| {
                (
                    field(f, "type").as_str().unwrap().to_owned(),
                    field(field(f, "payload"), "text").as_str().map(str::to_owned),
                )
            })
            .collect()
    };
    let live_events = parse_frames(&live_frames);
    assert_eq!(
        shape(&live_events),
        vec![
            ("status".into(), None),
            ("text_delta".into(), Some("Hel".into())),
            ("text_delta".into(), Some("lo".into()))
        ]
    );
    let resume_after = seq(live_events.last().unwrap());
    let mut replay = app.service.open_events("device-1", "stream-1", resume_after, false).unwrap();
    let (frames, ended) = drain(&mut replay);
    let replayed = parse_frames(&frames);
    assert_eq!(
        shape(&replayed),
        vec![
            ("text_delta".into(), Some(" world".into())),
            ("tool_started".into(), None),
            ("tool_finished".into(), None),
            ("text_delta".into(), Some("!!".into())),
            ("done".into(), None),
        ]
    );
    for (index, event) in replayed.iter().enumerate() {
        assert_eq!(seq(event), resume_after + 1 + index as u64);
    }
    assert!(ended);
}

/// ts: snapshot accounting follows Unicode payloads, state changes, pruning, restore and revocation
#[tokio::test]
async fn snapshot_accounting_follows_unicode_payloads_state_changes_pruning_restore_and_revocation() {
    let app = fixture();
    assert_exact_snapshot_bytes(&app.service);
    let device = "device-雪😀\"\\\n";
    let owner = app.service.create(device, "stream-1", "chat-1", "turn-1").unwrap();
    let deltas: Vec<String> = (0..120).map(|index| format!("{index}:雪😀\n\t\"\\")).collect();
    for delta in &deltas {
        app.set_now(10_i64.pow(1 + (delta.encode_utf16().count() % 9) as u32));
        send(&owner, "chat:delta", json!({ "delta": delta }));
        assert_exact_snapshot_bytes(&app.service);
    }
    let retained = events(&app.service, 0);
    let joined: String = retained
        .iter()
        .filter(|e| field(e, "type") == &Value::from("text_delta"))
        .map(|e| field(field(e, "payload"), "text").as_str().unwrap().to_owned())
        .collect();
    assert_eq!(joined, deltas.concat());
    let first_text = field(field(&retained[1], "payload"), "text").as_str().unwrap().to_owned();
    assert!(first_text.starts_with(&deltas[0]));
    send(&owner, "chat:approval", json!({ "approvalId": "approval-1", "summary": "雪😀\nRun?" }));
    assert_eq!(app.service.status(device, "stream-1").unwrap().state, StreamState::WaitingForApproval);
    assert_exact_snapshot_bytes(&app.service);
    send(&owner, "chat:error", json!({ "cancelled": true }));
    assert_exact_snapshot_bytes(&app.service);
    let saved = app.service.snapshot();
    let mut options = plain(1_000);
    options.snapshot = Some(saved);
    let restored = StreamService::new(options).unwrap();
    assert_exact_snapshot_bytes(&restored);
    assert_eq!(field(field(&events(&restored, 0)[1], "payload"), "text").as_str(), Some(first_text.as_str()));
    restored.revoke_device(device).await.unwrap();
    assert_exact_snapshot_bytes(&restored);
    assert!(streams(&restored).is_empty());
    assert_eq!(restored.turn_id_for("chat-1", "stream-1").as_deref(), Some("turn-1"));
    app.set_now(10_i64.pow(12));
    app.service.create("other", "stream-2", "chat-2", "turn-2").unwrap();
    assert_exact_snapshot_bytes(&app.service);
    assert_eq!(streams(&app.service).len(), 1);
    assert_eq!(app.service.snapshot().get("turnIndex").unwrap().as_array().unwrap().len(), 2);
}

/// ts: snapshot accounting covers escaped identities and bounded turn index eviction
#[tokio::test]
async fn snapshot_accounting_covers_escaped_identities_and_bounded_turn_index_eviction() {
    let app = fixture();
    let unusual = "雪😀\"\\\n";
    app.service.create(unusual, unusual, unusual, unusual).unwrap();
    assert_exact_snapshot_bytes(&app.service);
    app.service.revoke_device(unusual).await.unwrap();
    for index in 0..1_030_i64 {
        let owner =
            app.service.create("device", &format!("s-{index}"), &format!("c-{index}"), &format!("t-{index}")).unwrap();
        send(&owner, "chat:error", json!({}));
        app.set_now(1_000 + (index + 1) * 24 * 60 * 60 * 1_000);
    }
    assert_exact_snapshot_bytes(&app.service);
    assert_eq!(app.service.snapshot().get("turnIndex").unwrap().as_array().unwrap().len(), 1_024);
    assert_eq!(app.service.turn_id_for("c-0", "s-0"), None);
    assert_eq!(app.service.turn_id_for("c-1029", "s-1029").as_deref(), Some("t-1029"));
}

/// ts: event count and byte trimming keep exact accounting and contiguous newest replay
#[tokio::test]
async fn event_count_and_byte_trimming_keep_exact_accounting_and_contiguous_newest_replay() {
    let app = fixture();
    let owner = app.service.create("device", "stream", "chat", "turn").unwrap();
    let mut now = 1_000;
    for index in 0..4_100 {
        now += 1_000;
        app.set_now(now);
        send(&owner, "chat:delta", json!({ "delta": format!("chunk-{index}") }));
    }
    assert_exact_snapshot_bytes(&app.service);
    let journal = events(&app.service, 0);
    assert_eq!(journal.len(), 4_096);
    assert_eq!(seq(&journal[0]), 6);
    assert_eq!(field(field(journal.last().unwrap(), "payload"), "text"), &Value::from("chunk-4099"));
    for _ in 0..50 {
        now += 1_000;
        app.set_now(now);
        send(&owner, "chat:delta", json!({ "delta": "雪".repeat(100_000) }));
    }
    done(&owner, "assistant");
    assert_exact_snapshot_bytes(&app.service);
    let journal = events(&app.service, 0);
    assert!(journal.len() < 50, "the per-stream byte limit prunes old events");
    assert_eq!(field(journal.last().unwrap(), "type"), &Value::from("done"));
    assert_eq!(field(journal.last().unwrap(), "terminal"), &Value::Bool(true));
    for pair in journal.windows(2) {
        assert_eq!(seq(&pair[1]), seq(&pair[0]) + 1);
    }
}

/// ts: classifier approvals remain deny-only remotely even when details are missing or forged
#[tokio::test]
async fn classifier_approvals_remain_deny_only_remotely_even_when_details_are_missing_or_forged() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(
        &owner,
        "chat:approval",
        json!({ "approvalId": "classifier-1", "toolName": "classify", "summary": "Classify" }),
    );
    assert!(!app.service.pending_approval("device-1", "stream-1").unwrap().unwrap().can_allow);
    assert_eq!(
        code(
            app.service
                .respond_approval("device-1", "classifier-1", ApprovalDecision::Allow, "classifier-allow-0001", None)
                .await
        ),
        ErrorCode::CapabilityDenied
    );
    app.service
        .respond_approval("device-1", "classifier-1", ApprovalDecision::Deny, "classifier-deny-00001", None)
        .await
        .unwrap();
    assert_eq!(app.approvals.lock().unwrap().len(), 1);
}

struct Persisted {
    service: StreamService,
    writes: Arc<Mutex<Vec<Value>>>,
    archive_writes: Arc<Mutex<Vec<Value>>>,
}

impl Persisted {
    fn writes(&self) -> usize {
        self.writes.lock().unwrap().len()
    }

    fn last_written_events(&self) -> Vec<Value> {
        let writes = self.writes.lock().unwrap();
        writes
            .last()
            .and_then(|w| w.get("streams"))
            .and_then(Value::as_array)
            .and_then(|s| s.first())
            .and_then(|s| s.get("events"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }
}

/// The TS `persistenceFixture(persistCoalesceMs)`.
fn persistence_fixture(coalesce_ms: i64) -> Persisted {
    let writes: Arc<Mutex<Vec<Value>>> = Arc::default();
    let archive_writes: Arc<Mutex<Vec<Value>>> = Arc::default();
    let archive = Arc::new(Mutex::new(empty_snapshot()));
    let mut options = plain(1_000);
    options.persist_coalesce_ms = Some(coalesce_ms);
    options.persist = Some(Arc::new({
        let (writes, archive_writes) = (writes.clone(), archive_writes.clone());
        move |write| {
            let (writes, archive_writes, archive) = (writes.clone(), archive_writes.clone(), archive.clone());
            Box::pin(async move {
                if let Some(next) = write.archive {
                    *archive.lock().unwrap() = next.clone();
                    archive_writes.lock().unwrap().push(next);
                }
                let merged = merge_journal(&archive.lock().unwrap(), &write.live)?;
                writes.lock().unwrap().push(merged);
                Ok(())
            })
        }
    }));
    Persisted { service: StreamService::new(options).unwrap(), writes, archive_writes }
}

/// `afterPendingWrites`: lets an already-started write settle without firing timers.
async fn after_pending_writes() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

fn texts(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .filter(|e| field(e, "type") == &Value::from("text_delta"))
        .map(|e| field(field(e, "payload"), "text").as_str().unwrap().to_owned())
        .collect()
}

/// ts: streaming deltas are coalesced into a bounded number of journal writes
#[tokio::test(start_paused = true)]
async fn streaming_deltas_are_coalesced_into_a_bounded_number_of_journal_writes() {
    let app = persistence_fixture(60 * 1_000);
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    app.service.mark_running("device-1", "stream-1").unwrap();
    for _ in 0..500 {
        send(&owner, "chat:delta", json!({ "delta": "x" }));
        after_pending_writes().await;
    }
    app.service.settle_persistence().await.unwrap();
    assert!(app.writes() <= 3, "expected at most 3 journal writes, saw {}", app.writes());
    assert_eq!(texts(&app.last_written_events()), vec!["x".repeat(500)]);
    assert_eq!(field(app.last_written_events().last().unwrap(), "type"), &Value::from("text_delta"));
}

/// ts: a terminal event is journaled without waiting for the coalescing window
#[tokio::test(start_paused = true)]
async fn a_terminal_event_is_journaled_without_waiting_for_the_coalescing_window() {
    let app = persistence_fixture(60 * 60 * 1_000);
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    app.service.mark_running("device-1", "stream-1").unwrap();
    for _ in 0..20 {
        send(&owner, "chat:delta", json!({ "delta": "x" }));
    }
    done(&owner, "assistant-1");
    after_pending_writes().await;
    let written = app.last_written_events();
    assert_eq!(field(written.last().unwrap(), "type"), &Value::from("done"));
    assert_eq!(field(written.last().unwrap(), "terminal"), &Value::Bool(true));
    assert_eq!(texts(&written), vec!["x".repeat(20)]);
    let before = app.writes();
    app.service.settle_persistence().await.unwrap();
    assert_eq!(app.writes(), before, "the boundary write already covered the pending deltas");
}

/// ts: an approval prompt is journaled without waiting for the coalescing window
#[tokio::test(start_paused = true)]
async fn an_approval_prompt_is_journaled_without_waiting_for_the_coalescing_window() {
    let app = persistence_fixture(60 * 60 * 1_000);
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    app.service.mark_running("device-1", "stream-1").unwrap();
    send(&owner, "chat:delta", json!({ "delta": "Checking" }));
    send(
        &owner,
        "chat:approval",
        json!({ "approvalId": "approval-1", "summary": "Run a command", "toolCallId": "tool-call-1", "toolName": "run_command" }),
    );
    after_pending_writes().await;
    let written = app.last_written_events();
    assert_eq!(field(&written[written.len() - 1], "type"), &Value::from("approval_required"));
    assert_eq!(field(&written[written.len() - 2], "type"), &Value::from("text_delta"));
    let last = app.writes.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        field(&last.get("streams").unwrap().as_array().unwrap()[0], "state"),
        &Value::from("waiting_for_approval")
    );
}

/// ts: tool progress is journaled without waiting for the coalescing window
#[tokio::test(start_paused = true)]
async fn tool_progress_is_journaled_without_waiting_for_the_coalescing_window() {
    let app = persistence_fixture(60 * 60 * 1_000);
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    app.service.mark_running("device-1", "stream-1").unwrap();
    send(&owner, "chat:delta", json!({ "delta": "Reading" }));
    send(&owner, "chat:tool", json!({ "phase": "call", "toolName": "read_file" }));
    after_pending_writes().await;
    let written = app.last_written_events();
    let tail: Vec<&Value> = written[written.len() - 2..].iter().map(|e| field(e, "type")).collect();
    assert_eq!(tail, vec![&Value::from("text_delta"), &Value::from("tool_started")]);
    send(&owner, "chat:tool", json!({ "phase": "result", "toolName": "read_file" }));
    after_pending_writes().await;
    assert_eq!(field(app.last_written_events().last().unwrap(), "type"), &Value::from("tool_finished"));
}

/// ts: a streaming turn does not rewrite finished streams
#[tokio::test(start_paused = true)]
async fn a_streaming_turn_does_not_rewrite_finished_streams() {
    let app = persistence_fixture(0);
    let earlier = app.service.create("device-1", "earlier", "chat-1", "turn-1").unwrap();
    send(&earlier, "chat:delta", json!({ "delta": "x".repeat(10_000) }));
    done(&earlier, "assistant-1");
    app.service.settle_persistence().await.unwrap();
    let archive_before = app.archive_writes.lock().unwrap().len();
    let writes_before = app.writes();

    let owner = app.service.create("device-1", "stream-2", "chat-2", "turn-2").unwrap();
    app.service.mark_running("device-1", "stream-2").unwrap();
    for _ in 0..20 {
        send(&owner, "chat:delta", json!({ "delta": "y" }));
        after_pending_writes().await;
    }
    app.service.settle_persistence().await.unwrap();
    assert!(app.writes() > writes_before);
    assert_eq!(app.archive_writes.lock().unwrap().len(), archive_before, "finished history was not rewritten");
    let latest = app.writes.lock().unwrap().last().unwrap().clone();
    let pairs: Vec<(Value, Value)> = latest
        .get("streams")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (field(s, "streamId").clone(), field(s, "state").clone()))
        .collect();
    assert_eq!(pairs, vec![("earlier".into(), "done".into()), ("stream-2".into(), "running".into())]);

    done(&owner, "assistant-2");
    app.service.settle_persistence().await.unwrap();
    let archives = app.archive_writes.lock().unwrap().clone();
    assert_eq!(archives.len(), archive_before + 1, "a finished turn moves to the archive");
    let ids: Vec<&Value> = archives
        .last()
        .unwrap()
        .get("streams")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|s| field(s, "streamId"))
        .collect();
    assert_eq!(ids, vec![&Value::from("earlier"), &Value::from("stream-2")]);
}

/// ts: a crash between the two journal writes restores the finished copy
#[tokio::test]
async fn a_crash_between_the_two_journal_writes_restores_the_finished_copy() {
    let app = persistence_fixture(0);
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:delta", json!({ "delta": "Partial" }));
    let live = app.service.snapshot();
    done(&owner, "assistant-1");
    let archive = app.service.snapshot();
    let mut options = plain(2_000);
    options.snapshot = Some(merge_journal(&archive, &live).unwrap());
    let restored = StreamService::new(options).unwrap();
    let status = restored.status("device-1", "stream-1").unwrap();
    assert_eq!(status.state, StreamState::Done);
    let archived =
        archive.get("streams").unwrap().as_array().unwrap()[0].get("events").unwrap().as_array().unwrap().clone();
    assert_eq!(status.last_sequence, seq(archived.last().unwrap()));
}

/// ts: settling persistence flushes a pending coalesced write exactly once
#[tokio::test(start_paused = true)]
async fn settling_persistence_flushes_a_pending_coalesced_write_exactly_once() {
    let app = persistence_fixture(60 * 60 * 1_000);
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    app.service.mark_running("device-1", "stream-1").unwrap();
    app.service.settle_persistence().await.unwrap();
    let settled = app.writes();
    send(&owner, "chat:delta", json!({ "delta": "first" }));
    send(&owner, "chat:delta", json!({ "delta": "second" }));
    after_pending_writes().await;
    assert_eq!(app.writes(), settled, "deltas wait for the coalescing window");
    app.service.settle_persistence().await.unwrap();
    assert_eq!(app.writes(), settled + 1);
    assert_eq!(texts(&app.last_written_events()), vec!["firstsecond".to_owned()]);
    app.service.settle_persistence().await.unwrap();
    assert_eq!(app.writes(), settled + 1, "a settled journal is not rewritten");
}

fn alternate(owner: &StreamOwner, count: usize, text: impl Fn(usize) -> (String, String)) {
    for index in 0..count {
        let (delta, reasoning) = text(index);
        send(owner, "chat:delta", json!({ "delta": delta }));
        send(owner, "chat:reasoning-delta", json!({ "delta": reasoning }));
    }
}

/// ts: lagging-cursor replay on count- and byte-trimmed finished streams synthesizes snapshot(earliest - 1) before the retained tail
#[tokio::test]
async fn lagging_cursor_replay_on_count_and_byte_trimmed_finished_streams_synthesizes_snapshot_earliest_1_before_the_retained_tail()
 {
    for kind in ["done", "error", "cancelled"] {
        let app = fixture();
        let stream_id = format!("stream-{kind}");
        let run = app.service.create("device-1", &stream_id, "chat-1", &format!("turn-{kind}")).unwrap();
        alternate(&run, 2_055, |index| (format!("t{index}"), format!("r{index}")));
        match kind {
            "done" => done(&run, "assistant-final"),
            "error" => {
                send(&run, "chat:error", json!({ "message": "The model provider could not complete this response." }))
            }
            _ => {
                app.service.cancel("device-1", &stream_id, &format!("cancel-{kind}-key-01")).await.unwrap();
                send(&run, "chat:done", json!({ "streamId": stream_id, "chat": { "messages": [] } }));
            }
        }
        let journal = events(&app.service, 0);
        let earliest = seq(&journal[0]);
        let head = seq(journal.last().unwrap());
        assert!(earliest > 10, "expected trimmed earliest sequence > 10, got {earliest}");
        assert_eq!(journal.len(), 4_096);

        for (reasons, after) in [(true, 0), (false, 3)] {
            let mut cursor = app.service.open_events("device-1", &stream_id, after, reasons).unwrap();
            let (raw, ended) = drain(&mut cursor);
            assert!(ended);
            let frames = parse_frames(&raw);
            assert_eq!(frames.len(), journal.len() + 1);
            assert_eq!(field(&frames[0], "type"), &Value::from("snapshot"));
            assert_eq!(seq(&frames[0]), earliest - 1);
            assert_eq!(field(&frames[0], "terminal"), &Value::Bool(false));
            let turn = format!("turn-{kind}");
            let expected = if reasons {
                json!({ "chatId": "chat-1", "turnId": turn, "reason": "gap", "nextSequence": earliest as f64 })
            } else {
                json!({ "chatId": "chat-1", "turnId": turn, "nextSequence": earliest as f64 })
            };
            assert_eq!(field(&frames[0], "payload"), &expected);
            assert_eq!(seq(&frames[1]), earliest);
            assert_eq!(seq(frames.last().unwrap()), head);
            assert_eq!(field(frames.last().unwrap(), "type"), &Value::from(kind));
            assert_eq!(field(frames.last().unwrap(), "terminal"), &Value::Bool(true));
            let after_replay = events(&app.service, 0);
            assert_eq!(after_replay.len(), journal.len());
            assert_eq!(seq(&after_replay[0]), earliest);
            assert_eq!(seq(&after_replay[journal.len() - 1]), head);
        }

        let mut exact = app.service.open_events("device-1", &stream_id, earliest - 1, true).unwrap();
        let boundary = parse_frames(&drain(&mut exact).0);
        assert_eq!(boundary.len(), journal.len());
        assert_eq!(seq(&boundary[0]), earliest);
        assert_ne!(field(&boundary[0], "type"), &Value::from("snapshot"));
        for (index, frame) in boundary.iter().enumerate() {
            assert_eq!(seq(frame), earliest + index as u64);
        }
        assert_eq!(field(boundary.last().unwrap(), "terminal"), &Value::Bool(true));

        let mut caught_up = app.service.open_events("device-1", &stream_id, head, true).unwrap();
        let (raw, ended) = drain(&mut caught_up);
        assert!(ended);
        assert!(raw.is_empty());

        let ahead = app.service.open_events("device-1", &stream_id, head + 1, true).map(|_| ());
        let error = ahead.unwrap_err().as_service_error();
        assert_eq!((error.code, error.status), (ErrorCode::InvalidRequest, 400));
    }

    let app = fixture();
    let run = app.service.create("device-1", "stream-bytes", "chat-bytes", "turn-bytes").unwrap();
    alternate(&run, 75, |_| ("x".repeat(65_536), "r".repeat(65_536)));
    done(&run, "assistant-bytes");
    let journal = events(&app.service, 0);
    let earliest = seq(&journal[0]);
    assert!(earliest > 2, "expected byte-trimmed earliest > 2, got {earliest}");
    let mut cursor = app.service.open_events("device-1", "stream-bytes", 1, true).unwrap();
    let (raw, ended) = drain(&mut cursor);
    assert!(ended);
    let frames = parse_frames(&raw);
    assert_eq!(field(&frames[0], "type"), &Value::from("snapshot"));
    assert_eq!(seq(&frames[0]), earliest - 1);
    assert_eq!(field(frames.last().unwrap(), "type"), &Value::from("done"));
}

/// ts: a journal this build cannot read is kept aside so persistence and revocation keep working
#[tokio::test]
async fn a_journal_this_build_cannot_read_is_kept_aside_so_persistence_and_revocation_keep_working() {
    use aiden_remote_host::streams::journal::StreamJournal;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().to_path_buf();
    // Well-formed JSON from a build whose event vocabulary this one rejects.
    let unreadable = aiden_json::to_string(&json!({
        "version": 1,
        "streams": [{
            "streamId": "old",
            "chatId": "chat-old",
            "turnId": "turn-old",
            "deviceId": "device-1",
            "state": "done",
            "updatedAt": 1,
            "events": [{
                "protocolVersion": 1,
                "streamId": "old",
                "sequence": 1,
                "timestamp": "2026-01-01T00:00:00.000Z",
                "type": "finished_v2",
                "terminal": true,
                "payload": {},
            }],
        }],
    }));
    std::fs::write(root.join("streams.json"), &unreadable).unwrap();
    let journal = Arc::new(StreamJournal::new("streams.json", root.clone()));
    let mut options = plain(1_000);
    options.snapshot = Some(journal.load().unwrap());
    options.persist = Some(Arc::new({
        let journal = journal.clone();
        move |write| {
            let journal = journal.clone();
            Box::pin(async move { journal.save(write) })
        }
    }));
    let service = StreamService::new(options).unwrap();
    service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    service.create("device-2", "stream-2", "chat-2", "turn-2").unwrap();
    service.settle_persistence().await.unwrap();
    service.revoke_device("device-1").await.unwrap();

    let rescues: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("streams.json.invalid-"))
        .collect();
    assert_eq!(rescues.len(), 1);
    assert_eq!(std::fs::read_to_string(root.join(&rescues[0])).unwrap(), unreadable);

    let restarted = StreamJournal::new("streams.json", root.clone()).load().unwrap();
    let ids: Vec<&str> = restarted
        .get("streams")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|s| s.get("streamId").and_then(Value::as_str).unwrap())
        .collect();
    assert_eq!(ids, vec!["stream-2"]);
    let mut restored = plain(2_000);
    restored.snapshot = Some(restarted);
    let restored = StreamService::new(restored).unwrap();
    assert_eq!(restored.turn_id_for("chat-2", "stream-2").as_deref(), Some("turn-2"));
}

/// ts: remote stream forwards the renderer-safe chronological timeline without raw tool data
#[tokio::test]
async fn remote_stream_forwards_the_renderer_safe_chronological_timeline_without_raw_tool_data() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let timeline = json!({
        "version": 3,
        "generationId": "stream-1",
        "status": "running",
        "startedAt": 1_000,
        "steps": [{
            "id": "tool-1",
            "order": 0,
            "kind": "tool",
            "toolCallId": "call-1",
            "toolName": "run_command",
            "label": "Run command",
            "status": "running",
            "startedAt": 1_000,
            "updatedAt": 1_000,
            "contentOffset": 0,
            "detail": "Check project status",
        }],
    });
    send(&owner, "chat:timeline", json!({ "timeline": timeline.clone(), "rawCommand": "cat ~/.ssh/id_rsa" }));
    let event = events(&app.service, 0)[1].clone();
    assert_eq!(field(&event, "type"), &Value::from("timeline"));
    assert_eq!(field(&event, "payload"), &json!({ "timeline": timeline.clone() }));
    let mut mutated = timeline.clone();
    mutated.as_object_mut().unwrap().get_mut("steps").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("detail", Value::from("mutated caller value"));
    assert_eq!(field(&events(&app.service, 0)[1], "payload"), &json!({ "timeline": timeline }));
    assert_exact_snapshot_bytes(&app.service);
    let text = aiden_json::to_string(&event);
    assert!(!text.contains("cat ") && !text.contains(".ssh"), "{text}");
}

fn timeline_empty(stream_id: &str) -> Value {
    json!({
        "version": 3,
        "generationId": stream_id,
        "status": "running",
        "startedAt": 1_000,
        "steps": [],
    })
}

/// ts: legacy label-only timeline journals load into the current safe timeline shape
#[tokio::test]
async fn legacy_label_only_timeline_journals_load_into_the_current_safe_timeline_shape() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:timeline", json!({ "timeline": timeline_empty("stream-1") }));
    let mut legacy = app.service.snapshot();
    let streams = legacy.as_object_mut().unwrap().get_mut("streams").unwrap().as_array_mut().unwrap();
    streams[0].as_object_mut().unwrap().get_mut("events").unwrap().as_array_mut().unwrap()[1]
        .as_object_mut()
        .unwrap()
        .insert("payload", json!({ "label": "Run command" }));

    let mut options = plain(2_000);
    options.snapshot = Some(legacy.clone());
    let restored = StreamService::new(options).unwrap();
    assert_exact_snapshot_bytes(&restored);
    let normalized = parse_snapshot(&legacy).unwrap();
    let payload = field(&snapshot_events(&normalized, 0)[1], "payload").clone();
    assert!(!payload.as_object().unwrap().contains_key("label"));
    let step = field(&payload, "timeline").get("steps").unwrap().as_array().unwrap()[0].clone();
    assert_eq!(field(&payload, "timeline").get("version"), Some(&Value::from(2)));
    assert_eq!(field(&payload, "timeline").get("generationId"), Some(&Value::from("stream-1")));
    assert_eq!(field(&payload, "timeline").get("status"), Some(&Value::from("running")));
    assert_eq!(field(&payload, "timeline").get("startedAt"), Some(&Value::from(1_000)));
    assert_eq!(field(&step, "id"), &Value::from("tool-2"));
    assert_eq!(field(&step, "order"), &Value::from(0));
    assert_eq!(field(&step, "kind"), &Value::from("tool"));
    assert_eq!(field(&step, "toolCallId"), &Value::from("call-2"));
    assert_eq!(field(&step, "toolName"), &Value::from("legacy_activity"));
    assert_eq!(field(&step, "label"), &Value::from("Run command"));
    assert_eq!(field(&step, "status"), &Value::from("running"));
    assert_eq!(field(&step, "startedAt"), &Value::from(1_000));
    assert_eq!(field(&step, "updatedAt"), &Value::from(1_000));
}

/// ts: legacy timeline migration strips only label and still rejects unknown payload fields
#[tokio::test]
async fn legacy_timeline_migration_strips_only_label_and_still_rejects_unknown_payload_fields() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:timeline", json!({ "timeline": timeline_empty("stream-1") }));
    let mut snapshot = app.service.snapshot();
    let current = field(&snapshot_events(&snapshot, 0)[1], "payload").get("timeline").unwrap().clone();
    let payloads = snapshot.as_object_mut().unwrap().get_mut("streams").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .get_mut("events")
        .unwrap()
        .as_array_mut()
        .unwrap()[1]
        .as_object_mut()
        .unwrap();
    payloads.insert("payload", json!({ "label": "Thinking", "timeline": current.clone() }));
    assert_eq!(
        field(&snapshot_events(&parse_snapshot(&snapshot).unwrap(), 0)[1], "payload"),
        &json!({ "timeline": current.clone() })
    );

    let payloads = snapshot.as_object_mut().unwrap().get_mut("streams").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .get_mut("events")
        .unwrap()
        .as_array_mut()
        .unwrap()[1]
        .as_object_mut()
        .unwrap();
    payloads
        .insert("payload", json!({ "label": "Thinking", "timeline": current, "hiddenPrompt": "must remain rejected" }));
    let error = parse_snapshot(&snapshot).unwrap_err();
    assert!(error.to_string().contains("unsupported field"), "{error}");
}

/// ts: a single-file journal from an earlier build restores and is split on the next write
#[tokio::test]
async fn a_single_file_journal_from_an_earlier_build_restores_and_is_split_on_the_next_write() {
    use aiden_remote_host::streams::journal::{JournalWrite, StreamJournal};
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().to_path_buf();
    let earlier = fixture();
    let finished = earlier.service.create("device-1", "finished", "chat-1", "turn-1").unwrap();
    done(&finished, "assistant-1");
    let running = earlier.service.create("device-1", "running", "chat-2", "turn-2").unwrap();
    send(&running, "chat:delta", json!({ "delta": "Partial" }));
    std::fs::write(root.join("streams.json"), aiden_json::to_string(&earlier.service.snapshot())).unwrap();

    let journal = StreamJournal::new("streams.json", root.clone());
    let mut options = plain(2_000);
    options.snapshot = Some(journal.load().unwrap());
    options.persist = Some(Arc::new({
        let root = root.clone();
        move |write: JournalWrite| {
            let journal = StreamJournal::new("streams.json", root.clone());
            Box::pin(async move { journal.save(write).map_err(|e| HostError::msg(e.to_string())) })
        }
    }));
    let service = StreamService::new(options).unwrap();
    assert_eq!(service.status("device-1", "finished").unwrap().state, StreamState::Done);
    assert_eq!(service.status("device-1", "running").unwrap().state, StreamState::Interrupted);
    service.create("device-1", "next", "chat-3", "turn-3").unwrap();
    service.settle_persistence().await.unwrap();

    let mut restored_options = plain(3_000);
    restored_options.snapshot = Some(StreamJournal::new("streams.json", root.clone()).load().unwrap());
    let restored = StreamService::new(restored_options).unwrap();
    assert_eq!(restored.status("device-1", "finished").unwrap().state, StreamState::Done);
    assert_eq!(restored.status("device-1", "running").unwrap().state, StreamState::Interrupted);
    assert_eq!(restored.status("device-1", "next").unwrap().state, StreamState::Interrupted);
    assert_eq!(restored.turn_id_for("chat-2", "running").as_deref(), Some("turn-2"));
    assert!(root.join("streams.json").exists() && root.join("streams-live.json").exists(), "the journal is split");
}

/// ts: stream capacity does not reclaim genuinely active generations
#[tokio::test]
async fn stream_capacity_does_not_reclaim_genuinely_active_generations() {
    let app = fixture();
    for index in 0..256 {
        app.service
            .create("device-1", &format!("active-{index}"), &format!("chat-{index}"), &format!("turn-{index}"))
            .unwrap();
    }
    assert_eq!(
        code(app.service.create("device-1", "extra", "extra-chat", "extra-turn").map(|_| ())),
        ErrorCode::RateLimited
    );
    assert_eq!(streams(&app.service).len(), 256);
    assert!(app.cancelled.lock().unwrap().is_empty());
}

type Submissions = Arc<Mutex<Vec<aiden_remote_host::streams::StreamInput>>>;

fn input_fixture(submit: Option<aiden_remote_host::streams::SubmitInput>) -> (StreamService, Submissions) {
    let calls: Submissions = Arc::default();
    let mut options = plain(1_000);
    if let Some(submit) = submit {
        options.submit_input = Some(Arc::new({
            let calls = calls.clone();
            move |input: aiden_remote_host::streams::StreamInput| {
                calls.lock().unwrap().push(input.clone());
                submit(input)
            }
        }));
    }
    (StreamService::new(options).unwrap(), calls)
}

fn admission(
    admitted: bool,
    queue: Option<aiden_remote_proto::dto::StreamInputQueue>,
    reason: Option<aiden_remote_proto::dto::StreamInputRejection>,
    committed: bool,
    message_id: Option<&str>,
) -> aiden_remote_host::streams::InputAdmission {
    aiden_remote_host::streams::InputAdmission {
        admitted,
        queue,
        reason,
        committed,
        message_id: message_id.map(str::to_owned),
    }
}

/// ts: run input admission binds to the stream owner and returns an accepted receipt
#[tokio::test]
async fn run_input_admission_binds_to_the_stream_owner_and_returns_an_accepted_receipt() {
    use aiden_remote_proto::dto::{StreamInputQueue, StreamInputRejection};
    let (service, calls) = input_fixture(Some(Arc::new(|input| {
        let queue = if input.mode == aiden_remote_proto::dto::RunInputMode::Steer {
            StreamInputQueue::Steer
        } else {
            StreamInputQueue::FollowUp
        };
        Box::pin(async move { Ok(admission(true, Some(queue), None, true, Some("message_remote_1"))) })
    })));
    let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:status", json!({ "streamId": "stream-1" }));
    let result = service
        .submit_input(
            "device-1",
            "stream-1",
            &json!({ "mode": "queue", "text": "Follow up after this." }),
            "input-key-0000000001",
        )
        .await
        .unwrap();
    assert_eq!(field(&result, "status"), &Value::from("admitted"));
    assert_eq!(field(&result, "queue"), &Value::from("follow-up"));
    assert_eq!(field(&result, "committed"), &Value::Bool(true));
    assert_eq!(field(&result, "messageId"), &Value::from("message_remote_1"));
    assert_eq!(field(&result, "streamId"), &Value::from("stream-1"));
    assert_eq!(field(&result, "chatId"), &Value::from("chat-1"));
    assert_eq!(field(&result, "turnId"), &Value::from("turn-1"));
    assert_eq!(field(&result, "mode"), &Value::from("queue"));
    assert!(StreamInputRejection::Capacity != StreamInputRejection::Invalid);
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].stream_id, "stream-1");
    assert_eq!(calls[0].chat_id, "chat-1");
    assert_eq!(calls[0].mode, aiden_remote_proto::dto::RunInputMode::Queue);
    assert_eq!(calls[0].text, "Follow up after this.");
    assert_eq!(calls[0].owner_document_id, owner.document_id);
}

/// ts: run input admission rejects terminal and cancelled streams without calling the host
#[tokio::test]
async fn run_input_admission_rejects_terminal_and_cancelled_streams_without_calling_the_host() {
    let (service, calls) = input_fixture(Some(Arc::new(|_| {
        Box::pin(async {
            Ok(admission(true, Some(aiden_remote_proto::dto::StreamInputQueue::Steer), None, true, Some("m")))
        })
    })));
    let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    done(&owner, "assistant-1");
    let terminal = service
        .submit_input("device-1", "stream-1", &json!({ "mode": "steer", "text": "too late" }), "input-key-0000000002")
        .await
        .unwrap();
    assert_eq!(
        terminal,
        json!({
            "streamId": "stream-1", "chatId": "chat-1", "turnId": "turn-1", "mode": "steer",
            "status": "rejected", "reason": "run_not_active", "committed": false,
        })
    );
    assert!(calls.lock().unwrap().is_empty());

    let (cancelling, cancelled_calls) = input_fixture(Some(Arc::new(|_| {
        Box::pin(async {
            Ok(admission(true, Some(aiden_remote_proto::dto::StreamInputQueue::Steer), None, true, Some("m")))
        })
    })));
    cancelling.create("device-1", "stream-2", "chat-1", "turn-2").unwrap();
    cancelling.cancel("device-1", "stream-2", "cancel-key-0000000001").await.unwrap();
    let cancelled = cancelling
        .submit_input(
            "device-1",
            "stream-2",
            &json!({ "mode": "steer", "text": "stop racing" }),
            "input-key-0000000003",
        )
        .await
        .unwrap();
    assert_eq!(field(&cancelled, "status"), &Value::from("rejected"));
    assert_eq!(field(&cancelled, "reason"), &Value::from("cancelled"));
    assert_eq!(field(&cancelled, "committed"), &Value::Bool(false));
    assert!(cancelled_calls.lock().unwrap().is_empty());
}

/// ts: run input admission replays the original outcome and rejects conflicting reuse
#[tokio::test]
async fn run_input_admission_replays_the_original_outcome_and_rejects_conflicting_reuse() {
    use aiden_remote_proto::dto::{StreamInputQueue, StreamInputRejection};
    let outcome =
        Arc::new(Mutex::new(admission(true, Some(StreamInputQueue::FollowUp), None, true, Some("message_remote_2"))));
    let (service, calls) = input_fixture(Some(Arc::new({
        let outcome = outcome.clone();
        move |_| {
            let outcome = outcome.clone();
            Box::pin(async move { Ok(outcome.lock().unwrap().clone()) })
        }
    })));
    service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let input = json!({ "mode": "queue", "text": "Queue this." });
    let first = service.submit_input("device-1", "stream-1", &input, "input-key-0000000004").await.unwrap();
    let replay = service.submit_input("device-1", "stream-1", &input, "input-key-0000000004").await.unwrap();
    assert_eq!(replay, first);
    assert_eq!(calls.lock().unwrap().len(), 1);
    let conflict = service
        .submit_input(
            "device-1",
            "stream-1",
            &json!({ "mode": "queue", "text": "Different text." }),
            "input-key-0000000004",
        )
        .await
        .unwrap_err();
    assert_eq!(conflict.code(), Some(ErrorCode::IdempotencyConflict));

    *outcome.lock().unwrap() = admission(false, None, Some(StreamInputRejection::Capacity), false, None);
    let rejected = service
        .submit_input(
            "device-1",
            "stream-1",
            &json!({ "mode": "steer", "text": "Full queue." }),
            "input-key-0000000005",
        )
        .await
        .unwrap();
    assert_eq!(field(&rejected, "status"), &Value::from("rejected"));
    assert_eq!(field(&rejected, "reason"), &Value::from("capacity"));
    let rejected_replay = service
        .submit_input(
            "device-1",
            "stream-1",
            &json!({ "mode": "steer", "text": "Full queue." }),
            "input-key-0000000005",
        )
        .await
        .unwrap();
    assert_eq!(rejected_replay, rejected);
    assert_eq!(calls.lock().unwrap().len(), 2);
}

/// ts: run input admission reports committed rejections and stays hidden when unwired
#[tokio::test]
async fn run_input_admission_reports_committed_rejections_and_stays_hidden_when_unwired() {
    use aiden_remote_proto::dto::StreamInputRejection;
    let (service, _) = input_fixture(Some(Arc::new(|_| {
        Box::pin(async {
            Ok(admission(false, None, Some(StreamInputRejection::RunNotActive), true, Some("message_orphaned_1")))
        })
    })));
    service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let result = service
        .submit_input(
            "device-1",
            "stream-1",
            &json!({ "mode": "steer", "text": "ended mid-flight" }),
            "input-key-0000000006",
        )
        .await
        .unwrap();
    assert_eq!(field(&result, "status"), &Value::from("rejected"));
    assert_eq!(field(&result, "reason"), &Value::from("run_not_active"));
    assert_eq!(field(&result, "committed"), &Value::Bool(true));
    assert_eq!(field(&result, "messageId"), &Value::from("message_orphaned_1"));

    let (unwired, _) = input_fixture(None);
    unwired.create("device-1", "stream-9", "chat-9", "turn-9").unwrap();
    assert!(!unwired.supports_run_input());
    let error = unwired
        .submit_input("device-1", "stream-9", &json!({ "mode": "queue", "text": "x" }), "input-key-0000000007")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::NotFound));
    assert!(service.supports_run_input());
}

/// ts: run input admission validates the body and binds to the owning device
#[tokio::test]
async fn run_input_admission_validates_the_body_and_binds_to_the_owning_device() {
    use aiden_remote_proto::dto::StreamInputQueue;
    let (service, _) = input_fixture(Some(Arc::new(|_| {
        Box::pin(async { Ok(admission(true, Some(StreamInputQueue::Steer), None, true, Some("m"))) })
    })));
    service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    for (device, body, key, expected) in [
        ("device-1", json!({ "mode": "read", "text": "x" }), "input-key-0000000008", ErrorCode::InvalidRequest),
        ("device-1", json!({ "mode": "steer", "text": "" }), "input-key-0000000008", ErrorCode::InvalidRequest),
        ("device-2", json!({ "mode": "steer", "text": "x" }), "input-key-0000000008", ErrorCode::NotFound),
        ("device-1", json!({ "mode": "steer", "text": "x" }), "short", ErrorCode::InvalidRequest),
    ] {
        let error = service.submit_input(device, "stream-1", &body, key).await.unwrap_err();
        assert_eq!(error.code(), Some(expected), "{device} {}", aiden_json::to_string(&body));
    }
}

/// ts: run input admission replays settled outcomes across a durable ledger restore
#[tokio::test]
async fn run_input_admission_replays_settled_outcomes_across_a_durable_ledger_restore() {
    use aiden_remote_host::operations::{DurableOwner, IdempotencyLedger, LedgerOptions};
    use aiden_remote_proto::dto::StreamInputRejection;
    let snapshots: Arc<Mutex<Vec<Value>>> = Arc::default();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let ids = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ledger_options = || {
        let ids = ids.clone();
        LedgerOptions::new(
            Arc::new(|| 1_000),
            Arc::new(move || format!("operation-{}", ids.fetch_add(1, Ordering::SeqCst))),
        )
    };
    let persist = |snapshots: &Arc<Mutex<Vec<Value>>>| {
        let snapshots = snapshots.clone();
        Arc::new(move |snapshot: Value| {
            let snapshots = snapshots.clone();
            Box::pin(async move {
                snapshots.lock().unwrap().push(snapshot);
                Ok(())
            }) as aiden_remote_host::util::BoxFut<'static, aiden_remote_host::HostResult<()>>
        })
    };
    let mut options = plain(1_000);
    options.idempotency = Some(DurableOwner::new(
        IdempotencyLedger::new(None, ledger_options()).unwrap(),
        Some(persist(&snapshots)),
        "not prepared",
        "outcome unrecorded",
    ));
    options.submit_input = Some(Arc::new({
        let calls = calls.clone();
        move |input| {
            calls.lock().unwrap().push(input);
            Box::pin(async { Ok(admission(false, None, Some(StreamInputRejection::Capacity), false, None)) })
        }
    }));
    let first = StreamService::new(options).unwrap();
    first.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let original = first
        .submit_input(
            "device-1",
            "stream-1",
            &json!({ "mode": "queue", "text": "Remember this." }),
            "input-key-durable-00001",
        )
        .await
        .unwrap();
    assert_eq!(field(&original, "status"), &Value::from("rejected"));
    assert_eq!(field(&original, "reason"), &Value::from("capacity"));
    assert_eq!(calls.lock().unwrap().len(), 1);

    let snapshot = snapshots.lock().unwrap().last().unwrap().clone();
    let mut restored_options = plain(2_000);
    restored_options.idempotency = Some(DurableOwner::new(
        IdempotencyLedger::new(Some(&snapshot), ledger_options()).unwrap(),
        Some(persist(&snapshots)),
        "not prepared",
        "outcome unrecorded",
    ));
    restored_options.submit_input = Some(Arc::new({
        let calls = calls.clone();
        move |input| {
            calls.lock().unwrap().push(input);
            Box::pin(async {
                Ok(admission(true, Some(aiden_remote_proto::dto::StreamInputQueue::FollowUp), None, true, Some("m")))
            })
        }
    }));
    let restored = StreamService::new(restored_options).unwrap();
    let replayed = restored
        .submit_input(
            "device-1",
            "stream-1",
            &json!({ "mode": "queue", "text": "Remember this." }),
            "input-key-durable-00001",
        )
        .await
        .unwrap();
    assert_eq!(replayed, original);
    assert_eq!(calls.lock().unwrap().len(), 1);
}

/// ts: run input admission reports an unknown outcome when outcome persistence fails
#[tokio::test]
async fn run_input_admission_reports_an_unknown_outcome_when_outcome_persistence_fails() {
    use aiden_remote_host::operations::{DurableOwner, IdempotencyLedger, LedgerOptions};
    use aiden_remote_proto::dto::StreamInputQueue;
    let persists = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ids = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut options = plain(1_000);
    options.idempotency = Some(DurableOwner::new(
        IdempotencyLedger::new(
            None,
            LedgerOptions::new(
                Arc::new(|| 1_000),
                Arc::new(move || format!("operation-{}", ids.fetch_add(1, Ordering::SeqCst))),
            ),
        )
        .unwrap(),
        Some(Arc::new({
            let persists = persists.clone();
            move |_snapshot: Value| {
                let persists = persists.clone();
                Box::pin(async move {
                    if persists.fetch_add(1, Ordering::SeqCst) > 0 {
                        return Err(HostError::msg("disk lost"));
                    }
                    Ok(())
                })
            }
        })),
        "not prepared",
        "outcome unrecorded",
    ));
    options.submit_input = Some(Arc::new(|_| {
        Box::pin(async { Ok(admission(true, Some(StreamInputQueue::Steer), None, true, Some("m"))) })
    }));
    let service = StreamService::new(options).unwrap();
    service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let error = service
        .submit_input("device-1", "stream-1", &json!({ "mode": "steer", "text": "x" }), "input-key-durable-00002")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::IdempotencyInFlight));
}

mod questions {
    use super::*;
    use aiden_remote_host::streams::{InputAdmission, RespondQuestion, StreamInput};
    use aiden_remote_proto::dto::StreamInputQueue;

    fn question_prompt() -> Value {
        json!({
            "version": 1,
            "promptId": "q-prompt-1",
            "streamId": "stream-1",
            "toolCallId": "tool-call-1",
            "questions": [
                {
                    "question": "Which chamfer?",
                    "header": "Chamfer",
                    "multiSelect": false,
                    "options": [
                        { "label": "0.5 mm", "description": "Standard." },
                        { "label": "1.0 mm", "description": "Heavy." },
                    ],
                },
                {
                    "question": "Which faces?",
                    "header": "Faces",
                    "multiSelect": true,
                    "options": [
                        { "label": "Front", "description": "Front face." },
                        { "label": "Back", "description": "Back face." },
                    ],
                },
            ],
        })
    }

    fn prompt_with(overrides: &[(&str, Value)]) -> Value {
        let mut prompt = question_prompt();
        let object = prompt.as_object_mut().unwrap();
        for (key, value) in overrides {
            object.insert(*key, value.clone());
        }
        prompt
    }

    fn settling(log: &Log, with_owner: bool) -> RespondQuestion {
        let log = log.clone();
        Arc::new(move |prompt_id, response, owner| {
            let entry = if with_owner {
                format!("{prompt_id}:{}:{owner}", response.cancelled)
            } else {
                format!("{prompt_id}:{}", response.cancelled)
            };
            log.lock().unwrap().push(entry);
            true
        })
    }

    fn with_responder(now: Arc<dyn Fn() -> i64 + Send + Sync>, respond: RespondQuestion) -> StreamService {
        let mut options = StreamOptions::new(now, Arc::new(|_, _| true), Arc::new(|_, _, _, _| true));
        options.respond_question = Some(respond);
        StreamService::new(options).unwrap()
    }

    fn ms(iso: &str) -> i64 {
        aiden_remote_proto::time::parse_rfc3339(iso, "test instant").unwrap()
    }

    fn pending_id(service: &StreamService, device: &str, stream: &str) -> Option<String> {
        service.pending_question(device, stream).unwrap().map(|q| q.prompt_id)
    }

    fn two_answers() -> Value {
        json!({
            "cancelled": false,
            "answers": [
                { "questionIndex": 0, "kind": "option", "answer": "0.5 mm" },
                { "questionIndex": 1, "kind": "multi", "selected": ["Front", "Back"] },
            ],
        })
    }

    /// ts: queued run input while a question is pending keeps the waiting state
    #[tokio::test]
    async fn queued_run_input_while_a_question_is_pending_keeps_the_waiting_state() {
        let mut options = plain(1_000);
        options.respond_question = Some(Arc::new(|_, _, _| true));
        options.submit_input = Some(Arc::new(|_input: StreamInput| {
            Box::pin(async {
                Ok(InputAdmission {
                    admitted: true,
                    queue: Some(StreamInputQueue::FollowUp),
                    reason: None,
                    committed: true,
                    message_id: Some("message_remote_queued".to_owned()),
                })
            })
        }));
        let service = StreamService::new(options).unwrap();
        let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        send(&owner, "chat:questionnaire", question_prompt());
        assert_eq!(service.status("device-1", "stream-1").unwrap().state, StreamState::WaitingForApproval);

        let result = service
            .submit_input(
                "device-1",
                "stream-1",
                &json!({ "mode": "queue", "text": "Queue behind the prompt." }),
                "input-key-question-queued",
            )
            .await
            .unwrap();
        assert_eq!(field(&result, "status"), &Value::from("admitted"));
        // The queued admission commits, but the run is still parked on the pending question.
        assert_eq!(service.status("device-1", "stream-1").unwrap().state, StreamState::WaitingForApproval);
        assert_eq!(pending_id(&service, "device-1", "stream-1").as_deref(), Some("q-prompt-1"));
    }

    /// ts: remote question prompts bind to their stream and resolve once
    #[tokio::test]
    async fn remote_question_prompts_bind_to_their_stream_and_resolve_once() {
        let settled: Log = Arc::default();
        let changed: Log = Arc::default();
        let mut options = plain(1_000);
        options.respond_question = Some(settling(&settled, true));
        options.notify_approval_changed = Some(Arc::new({
            let changed = changed.clone();
            move |chat: &str| changed.lock().unwrap().push(chat.to_owned())
        }));
        let service = StreamService::new(options).unwrap();
        assert!(service.supports_question_prompts());
        let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        send(&owner, "chat:questionnaire", question_prompt());

        let pending = service.pending_question("device-1", "stream-1").unwrap().unwrap();
        assert_eq!(pending.prompt_id, "q-prompt-1");
        assert_eq!(pending.questions.len(), 2);
        assert_eq!(pending.expires_at, "1970-01-01T00:05:01.000Z");
        assert_eq!(service.status("device-1", "stream-1").unwrap().state, StreamState::WaitingForApproval);
        assert_eq!(service.question_chat_id("device-1", "q-prompt-1").unwrap(), "chat-1");
        assert_eq!(code(service.question_chat_id("device-2", "q-prompt-1")), ErrorCode::QuestionExpired);

        let resolved =
            service.respond_question("device-1", "q-prompt-1", &two_answers(), "question-answer-key-01").await.unwrap();
        assert_eq!(field(&resolved, "promptId"), &Value::from("q-prompt-1"));
        assert_eq!(settled.lock().unwrap().len(), 1);
        assert_eq!(service.pending_question("device-1", "stream-1").unwrap(), None);
        assert_eq!(service.status("device-1", "stream-1").unwrap().state, StreamState::Running);
        assert_eq!(*changed.lock().unwrap(), vec!["chat-1".to_owned(), "chat-1".to_owned()]);
        assert_eq!(
            service.respond_question("device-1", "q-prompt-1", &two_answers(), "question-answer-key-01").await.unwrap(),
            resolved
        );
        assert_eq!(
            code(
                service
                    .respond_question(
                        "device-1",
                        "q-prompt-1",
                        &json!({ "cancelled": true, "answers": [] }),
                        "question-answer-key-01",
                    )
                    .await
            ),
            ErrorCode::IdempotencyConflict
        );
        assert_eq!(
            code(
                service
                    .respond_question(
                        "device-1",
                        "q-prompt-1",
                        &json!({
                            "cancelled": false,
                            "answers": [{ "questionIndex": 0, "kind": "option", "answer": "0.5 mm" }],
                        }),
                        "question-answer-key-02",
                    )
                    .await
            ),
            ErrorCode::QuestionExpired
        );
    }

    /// ts: desktop can recover and answer a phone question without crossing chats or settling twice
    #[tokio::test]
    async fn desktop_can_recover_and_answer_a_phone_question_without_crossing_chats_or_settling_twice() {
        let answers = Arc::new(AtomicI64::new(0));
        let now = Arc::new(AtomicI64::new(1_000));
        let service = with_responder(
            clock(&now),
            Arc::new({
                let answers = answers.clone();
                move |_, _, _| {
                    answers.fetch_add(1, Ordering::SeqCst);
                    true
                }
            }),
        );
        let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        send(&owner, "chat:questionnaire", question_prompt());
        assert_eq!(service.pending_question_for_chat("unrelated"), None);
        assert_eq!(service.pending_question_for_chat("chat-1").unwrap().questions[0].question, "Which chamfer?");
        let answer = json!({
            "version": 1,
            "promptId": "q-prompt-1",
            "cancelled": false,
            "answers": [{ "questionIndex": 0, "kind": "custom", "answer": "Use 1 mm" }],
        });
        assert!(!service.respond_question_from_host("unrelated", "q-prompt-1", &answer));
        let mut invented = answer.clone();
        invented
            .as_object_mut()
            .unwrap()
            .insert("answers", json!([{ "questionIndex": 0, "kind": "option", "answer": "Invented option" }]));
        assert!(!service.respond_question_from_host("chat-1", "q-prompt-1", &invented));
        assert_eq!(answers.load(Ordering::SeqCst), 0);
        assert!(service.pending_question_for_chat("chat-1").is_some());
        assert!(service.respond_question_from_host("chat-1", "q-prompt-1", &answer));
        assert_eq!(service.pending_question_for_chat("chat-1"), None);
        assert_eq!(service.pending_question("device-1", "stream-1").unwrap(), None);
        assert_eq!(service.status("device-1", "stream-1").unwrap().state, StreamState::Running);
        assert!(!service.respond_question_from_host("chat-1", "q-prompt-1", &answer));
        assert_eq!(answers.load(Ordering::SeqCst), 1);

        send(&owner, "chat:questionnaire", prompt_with(&[("promptId", Value::from("q-expired"))]));
        now.fetch_add(300_001, Ordering::SeqCst);
        assert_eq!(service.pending_question_for_chat("chat-1"), None);
        let mut expired = answer.clone();
        expired.as_object_mut().unwrap().insert("promptId", Value::from("q-expired"));
        assert!(!service.respond_question_from_host("chat-1", "q-expired", &expired));
    }

    /// ts: remote question responses are semantically validated against the stored prompt
    #[tokio::test]
    async fn remote_question_responses_are_semantically_validated_against_the_stored_prompt() {
        let service = with_responder(fixed(1_000), Arc::new(|_, _, _| true));
        let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        send(&owner, "chat:questionnaire", question_prompt());

        for (answers, key) in [
            (json!([{ "questionIndex": 0, "kind": "option", "answer": "2.0 mm" }]), "question-answer-key-03"),
            (json!([{ "questionIndex": 0, "kind": "multi", "selected": ["Front"] }]), "question-answer-key-04"),
            (json!([{ "questionIndex": 9, "kind": "option", "answer": "0.5 mm" }]), "question-answer-key-05"),
        ] {
            assert_eq!(
                code(
                    service
                        .respond_question(
                            "device-1",
                            "q-prompt-1",
                            &json!({ "cancelled": false, "answers": answers }),
                            key
                        )
                        .await
                ),
                ErrorCode::InvalidRequest
            );
        }
        let resolved = service
            .respond_question(
                "device-1",
                "q-prompt-1",
                &json!({ "cancelled": true, "answers": [] }),
                "question-answer-key-06",
            )
            .await
            .unwrap();
        assert_eq!(field(&resolved, "promptId"), &Value::from("q-prompt-1"));
    }

    /// ts: remote questions expire and are dropped on terminal state
    #[tokio::test]
    async fn remote_questions_expire_and_are_dropped_on_terminal_state() {
        let now = Arc::new(AtomicI64::new(1_000));
        let settled: Log = Arc::default();
        let service = with_responder(clock(&now), settling(&settled, false));
        let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        send(&owner, "chat:questionnaire", question_prompt());
        now.store(1_000 + 5 * 60 * 1_000, Ordering::SeqCst);
        assert_eq!(code(service.question_chat_id("device-1", "q-prompt-1")), ErrorCode::QuestionExpired);
        assert_eq!(*settled.lock().unwrap(), vec!["q-prompt-1:true".to_owned()]);

        let owner2 = service.create("device-1", "stream-2", "chat-1", "turn-2").unwrap();
        send(
            &owner2,
            "chat:questionnaire",
            prompt_with(&[("promptId", Value::from("q-prompt-2")), ("streamId", Value::from("stream-2"))]),
        );
        assert_eq!(pending_id(&service, "device-1", "stream-2").as_deref(), Some("q-prompt-2"));
        done(&owner2, "a-1");
        assert_eq!(service.pending_question("device-1", "stream-2").unwrap(), None);
        assert_eq!(code(service.question_chat_id("device-1", "q-prompt-2")), ErrorCode::QuestionExpired);
    }

    /// ts: remote questions expire at the agent deadline, never later than the Remote lifetime
    #[tokio::test]
    async fn remote_questions_expire_at_the_agent_deadline_never_later_than_the_remote_lifetime() {
        let now = Arc::new(AtomicI64::new(ms("2026-09-27T10:00:00.000Z")));
        let settled: Log = Arc::default();
        let service = with_responder(
            clock(&now),
            Arc::new({
                let settled = settled.clone();
                move |prompt_id, _, _| {
                    settled.lock().unwrap().push(prompt_id.to_owned());
                    true
                }
            }),
        );
        let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        send(&owner, "chat:questionnaire", prompt_with(&[("expiresAt", Value::from("2026-09-27T10:01:00.000Z"))]));
        assert_eq!(
            service.pending_question("device-1", "stream-1").unwrap().unwrap().expires_at,
            "2026-09-27T10:01:00.000Z"
        );
        now.store(ms("2026-09-27T10:01:00.000Z"), Ordering::SeqCst);
        assert_eq!(code(service.question_chat_id("device-1", "q-prompt-1")), ErrorCode::QuestionExpired);
        // The host is asked to settle it, which the coordinator records as a timeout.
        assert_eq!(*settled.lock().unwrap(), vec!["q-prompt-1".to_owned()]);

        let owner2 = service.create("device-1", "stream-2", "chat-1", "turn-2").unwrap();
        send(
            &owner2,
            "chat:questionnaire",
            prompt_with(&[
                ("promptId", Value::from("q-prompt-2")),
                ("streamId", Value::from("stream-2")),
                ("expiresAt", Value::from("2026-09-27T12:00:00.000Z")),
            ]),
        );
        let expected = aiden_remote_proto::time::iso_millis(now.load(Ordering::SeqCst) + 5 * 60 * 1_000).unwrap();
        assert_eq!(service.pending_question("device-1", "stream-2").unwrap().unwrap().expires_at, expected);
        done(&owner2, "a-1");
    }

    /// ts: questionnaire publishes reject unbound prompts and duplicate stream prompts
    #[tokio::test]
    async fn questionnaire_publishes_reject_unbound_prompts_and_duplicate_stream_prompts() {
        let service = with_responder(fixed(1_000), Arc::new(|_, _, _| true));
        let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        assert!(owner.send("chat:questionnaire", &prompt_with(&[("streamId", Value::from("stream-9"))])).is_err());
        assert_eq!(service.pending_question("device-1", "stream-1").unwrap(), None);
        send(&owner, "chat:questionnaire", question_prompt());
        assert!(owner.send("chat:questionnaire", &prompt_with(&[("promptId", Value::from("q-prompt-3"))])).is_err());
        assert_eq!(pending_id(&service, "device-1", "stream-1").as_deref(), Some("q-prompt-1"));
    }

    /// ts: question prompts stay unadvertised without a host responder
    #[tokio::test]
    async fn question_prompts_stay_unadvertised_without_a_host_responder() {
        let app = fixture();
        assert!(!app.service.supports_question_prompts());
    }

    /// ts: resolving one pending surface keeps the other's waiting prompt
    #[tokio::test]
    async fn resolving_one_pending_surface_keeps_the_other_s_waiting_prompt() {
        let questions: Log = Arc::default();
        let service = with_responder(fixed(1_000), settling(&questions, false));
        let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        send(&owner, "chat:approval", json!({ "approvalId": "approval-1", "summary": "Change a file" }));
        send(&owner, "chat:questionnaire", question_prompt());
        assert_eq!(service.status("device-1", "stream-1").unwrap().state, StreamState::WaitingForApproval);

        // Resolving the approval must not drop the surviving question prompt.
        service
            .respond_approval("device-1", "approval-1", ApprovalDecision::Deny, "approval-coexist-key-01", None)
            .await
            .unwrap();
        assert_eq!(service.status("device-1", "stream-1").unwrap().state, StreamState::WaitingForApproval);
        assert_eq!(pending_id(&service, "device-1", "stream-1").as_deref(), Some("q-prompt-1"));

        // Resolving the question then leaves no waiting surface.
        service
            .respond_question(
                "device-1",
                "q-prompt-1",
                &json!({ "cancelled": true, "answers": [] }),
                "question-coexist-key-01",
            )
            .await
            .unwrap();
        assert_eq!(service.status("device-1", "stream-1").unwrap().state, StreamState::Running);

        // The symmetric case: question first, approval second.
        let owner2 = service.create("device-1", "stream-2", "chat-1", "turn-2").unwrap();
        send(
            &owner2,
            "chat:questionnaire",
            prompt_with(&[("promptId", Value::from("q-prompt-2")), ("streamId", Value::from("stream-2"))]),
        );
        send(&owner2, "chat:approval", json!({ "approvalId": "approval-2", "summary": "Run a command" }));
        service
            .respond_question(
                "device-1",
                "q-prompt-2",
                &json!({ "cancelled": true, "answers": [] }),
                "question-coexist-key-02",
            )
            .await
            .unwrap();
        assert_eq!(service.status("device-1", "stream-2").unwrap().state, StreamState::WaitingForApproval);
        assert_eq!(
            service.pending_approval("device-1", "stream-2").unwrap().map(|a| a.approval_id).as_deref(),
            Some("approval-2")
        );
    }

    /// ts: revocation settles a revoked device's pending question without waiting for expiry
    #[tokio::test]
    async fn revocation_settles_a_revoked_device_s_pending_question_without_waiting_for_expiry() {
        let settled: Log = Arc::default();
        let service = with_responder(fixed(1_000), settling(&settled, false));
        let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        send(&owner, "chat:questionnaire", question_prompt());
        let other = service.create("device-2", "stream-2", "chat-2", "turn-2").unwrap();
        send(
            &other,
            "chat:questionnaire",
            prompt_with(&[("promptId", Value::from("q-prompt-2")), ("streamId", Value::from("stream-2"))]),
        );

        service.revoke_device("device-1").await.unwrap();
        assert_eq!(*settled.lock().unwrap(), vec!["q-prompt-1:true".to_owned()]);
        assert_eq!(code(service.question_chat_id("device-1", "q-prompt-1")), ErrorCode::QuestionExpired);
        assert_eq!(pending_id(&service, "device-2", "stream-2").as_deref(), Some("q-prompt-2"));
    }

    /// ts: cancellation settles a pending question with a cancelled response
    #[tokio::test]
    async fn cancellation_settles_a_pending_question_with_a_cancelled_response() {
        let settled: Log = Arc::default();
        let service = with_responder(fixed(1_000), settling(&settled, false));
        let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        send(&owner, "chat:questionnaire", question_prompt());
        assert_eq!(pending_id(&service, "device-1", "stream-1").as_deref(), Some("q-prompt-1"));

        let cancelled = service.cancel("device-1", "stream-1", "cancel-question-key-01").await.unwrap();
        assert_eq!(cancelled.state, StreamState::Reconciling);
        assert_eq!(*settled.lock().unwrap(), vec!["q-prompt-1:true".to_owned()]);
        assert_eq!(service.pending_question("device-1", "stream-1").unwrap(), None);
        assert_eq!(
            code(
                service
                    .respond_question(
                        "device-1",
                        "q-prompt-1",
                        &json!({ "cancelled": true, "answers": [] }),
                        "question-after-cancel-01",
                    )
                    .await
            ),
            ErrorCode::QuestionExpired
        );
    }
}

/// The shell approval the TS test sends: every declared field of `SubagentShellApprovalDetails`.
fn subagent_shell_details() -> Value {
    json!({
        "kind": "subagent-shell",
        "childLabel": "Run checks",
        "command": "npm test",
        "initialCwd": "/Users/example/project",
        "shell": "/bin/zsh -f -c",
        "argumentDigestPrefix": "aaaaaaaaaaaa",
        "rootDigestPrefix": "bbbbbbbbbbbb",
        "effectDigestPrefix": "cccccccccccc",
        "timeoutMs": 120_000,
        "stdoutLimitBytes": 524_288,
        "stderrLimitBytes": 524_288,
        "workspaceLabel": "Project",
        "isManagedWorktree": false,
        "worktreeLabel": Value::Null,
        "environmentProfile": "minimal-private-0700-v1",
        "osSandboxed": false,
        "rollbackAvailable": false,
        "outputSentToModel": true,
        "arbitraryNetworkAvailable": true,
        "detachedProcessesMaySurvive": true,
    })
}

/// The run grant the TS test sends: every declared field of `SubagentRunGrantApprovalDetails`.
fn subagent_run_grant_details() -> Value {
    json!({
        "kind": "subagent-run-grant",
        "lane": "shell",
        "runId": "run-implementer",
        "childLabel": "Implement checks",
        "workspaceLabel": "Project",
        "worktreeLabel": Value::Null,
        "isManagedWorktree": false,
        "workspaceRevisionPrefix": "aaaaaaaaaaaa",
        "fullHostAccess": true,
        "noRollback": true,
    })
}

/// The scheduled-task approval details the TS tests send.
fn scheduled_task_details() -> Value {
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

fn host_details(service: &StreamService, chat: &str) -> Option<Value> {
    service.pending_approval_for_chat(chat).and_then(|approval| approval.details)
}

fn without_key(value: &Value, key: &str) -> bool {
    value.get(key).is_none()
}

/// ts: privileged approval details remain host-only and mobile can deny but cannot allow
#[tokio::test]
async fn privileged_approval_details_remain_host_only_and_mobile_can_deny_but_cannot_allow() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let details = subagent_shell_details();
    send(
        &owner,
        "chat:approval",
        json!({
            "approvalId": "approval-1",
            "summary": "Run a full-host command for Run checks",
            "details": details.clone(),
        }),
    );

    assert_eq!(host_details(&app.service, "chat-1"), Some(details));
    let mobile = app.service.pending_approval("device-1", "stream-1").unwrap().unwrap();
    assert_eq!(mobile.details, None);
    assert!(!mobile.can_allow);
    assert!(without_key(&mobile.to_value(), "details"));

    assert_eq!(
        code(
            app.service
                .respond_approval(
                    "device-1",
                    "approval-1",
                    ApprovalDecision::Allow,
                    "approval-host-only-allow-key",
                    None,
                )
                .await
        ),
        ErrorCode::CapabilityDenied
    );
    assert_eq!(app.service.pending_approval("device-1", "stream-1").unwrap().unwrap().approval_id, "approval-1");
    assert!(app.approvals.lock().unwrap().is_empty());

    let denied = app
        .service
        .respond_approval("device-1", "approval-1", ApprovalDecision::Deny, "approval-host-only-deny-key", None)
        .await
        .unwrap();
    assert_eq!(field(&denied, "decision"), &Value::from("deny"));
    assert!(app.service.pending_approval("device-1", "stream-1").unwrap().is_none());
    assert!(app.approvals.lock().unwrap()[0].contains(":deny:"));
}

/// ts: implementer run grants remain Mac-only approvals
#[tokio::test]
async fn implementer_run_grants_remain_mac_only_approvals() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let details = subagent_run_grant_details();
    send(
        &owner,
        "chat:approval",
        json!({
            "approvalId": "approval-run",
            "summary": "Allow shell for this subagent run",
            "details": details.clone(),
        }),
    );
    assert_eq!(host_details(&app.service, "chat-1"), Some(details));
    assert!(!app.service.pending_approval("device-1", "stream-1").unwrap().unwrap().can_allow);
    assert_eq!(
        code(
            app.service
                .respond_approval(
                    "device-1",
                    "approval-run",
                    ApprovalDecision::Allow,
                    "approval-run-grant-allow-key",
                    None
                )
                .await
        ),
        ErrorCode::CapabilityDenied
    );
    assert!(app.approvals.lock().unwrap().is_empty());
}

/// ts: agent hook proposals remain Mac-only approvals
#[tokio::test]
async fn agent_hook_proposals_remain_mac_only_approvals() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(
        &owner,
        "chat:approval",
        json!({
            "approvalId": "approval-hook",
            "summary": "Aiden wants to add a hook. Review and approve it on the computer running this chat.",
            "details": {
                "kind": "hook-proposal",
                "action": "create",
                "name": "Block force pushes",
                "scopeLabel": "This workspace (repo)",
                "warnings": [],
                "previous": Value::Null,
                "digestPrefix": "0123456789ab",
                "event": "PreToolUse",
                "matcher": "run_command",
                "command": "jq -r '.tool_input.command' | grep -q 'push -f' && exit 2 || exit 0",
                "timeoutSeconds": 30,
                "async": false,
                "failClosed": false,
                "envAllow": [],
            },
        }),
    );
    // A hook proposal is never journaled as structured details: the phone may only deny it.
    assert_eq!(host_details(&app.service, "chat-1"), None);
    let pending = app.service.pending_approval("device-1", "stream-1").unwrap().unwrap();
    assert!(!pending.can_allow);
    assert!(pending.summary.contains("on the computer running this chat"));
    assert_eq!(
        code(
            app.service
                .respond_approval("device-1", "approval-hook", ApprovalDecision::Allow, "approval-hook-allow-key", None)
                .await
        ),
        ErrorCode::CapabilityDenied
    );
    assert!(app.approvals.lock().unwrap().is_empty());
    let denied = app
        .service
        .respond_approval("device-1", "approval-hook", ApprovalDecision::Deny, "approval-hook-deny-key", None)
        .await
        .unwrap();
    assert_eq!(field(&denied, "decision"), &Value::from("deny"));
}

/// ts: bounded standard schedule approvals remain mobile-allowable without exposing details
#[tokio::test]
async fn bounded_standard_schedule_approvals_remain_mobile_allowable_without_exposing_details() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(
        &owner,
        "chat:approval",
        json!({
            "approvalId": "approval-schedule",
            "summary": "Create scheduled task \"Inbox monitor\" · Every day at 9:00 AM · Full access · MCP Gmail (gmail) · Local Provider / Local Model",
            "details": scheduled_task_details(),
        }),
    );

    let mobile = app.service.pending_approval("device-1", "stream-1").unwrap().unwrap();
    assert_eq!(mobile.details, None);
    assert!(mobile.can_allow);
    assert!(mobile.summary.contains("Full access · MCP Gmail (gmail)"));
    let allowed = app
        .service
        .respond_approval("device-1", "approval-schedule", ApprovalDecision::Allow, "approval-schedule-allow-key", None)
        .await
        .unwrap();
    assert_eq!(field(&allowed, "decision"), &Value::from("allow"));
    assert!(app.approvals.lock().unwrap()[0].contains(":allow:"));
}

/// ts: a schedule card reaches only a device that asks for one and never changes whether it may allow
#[tokio::test]
async fn a_schedule_card_reaches_only_a_device_that_asks_for_one_and_never_changes_whether_it_may_allow() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(
        &owner,
        "chat:approval",
        json!({
            "approvalId": "approval-schedule",
            "summary": "Create scheduled task \"Inbox monitor\" · Every day at 9:00 AM · Full access · MCP Gmail (gmail)",
            "scopes": ["once", "chat"],
            "details": scheduled_task_details(),
        }),
    );

    let plain = app.service.pending_approval("device-1", "stream-1").unwrap().unwrap();
    let carded = app
        .service
        .pending_approval_with("device-1", "stream-1", ApprovalProjection::schedule_cards())
        .unwrap()
        .unwrap();
    assert!(plain.schedule.is_none());
    let schedule = carded.schedule.clone().expect("the card");
    let mut rest = carded.clone();
    rest.schedule = None;
    assert_eq!(rest, plain, "the card is the only difference");
    assert_eq!(carded.details, None);
    assert!(carded.can_allow);
    assert_eq!(schedule.name, "Inbox monitor");
    assert_eq!(schedule.permission, "full");
    assert_eq!(schedule.connectors, vec!["Gmail".to_owned()]);
    assert_eq!(schedule.next_run_at.as_deref(), Some("2033-05-18T03:33:20.000Z"));
    assert_eq!(schedule.prompt.as_deref(), Some("Summarize inbox changes."));

    // Any other approval stays exactly as before, card or no card.
    let other = app.service.create("device-1", "stream-2", "chat-2", "turn-2").unwrap();
    send(
        &other,
        "chat:approval",
        json!({
            "approvalId": "approval-run",
            "summary": "Allow shell for this subagent run",
            "details": subagent_run_grant_details(),
        }),
    );
    let host_only = app
        .service
        .pending_approval_with("device-1", "stream-2", ApprovalProjection::schedule_cards())
        .unwrap()
        .unwrap();
    assert_eq!(host_only.approval_id, "approval-run");
    assert!(host_only.schedule.is_none());
    assert!(!host_only.can_allow);
}

/// ts: approval detail fields outside the declared shape never reach the host, a device or the journal
#[tokio::test]
async fn approval_detail_fields_outside_the_declared_shape_never_reach_the_host_a_device_or_the_journal() {
    let app = persistence_fixture(0);
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let secret = "classifier-secret-7f3a";
    let schedule = scheduled_task_details();
    let with_state = {
        let mut details = schedule.clone();
        details.as_object_mut().unwrap().insert("state", json!({ "classifier": secret }));
        details
    };
    send(
        &owner,
        "chat:approval",
        json!({ "approvalId": "approval-known", "summary": "Create scheduled task", "details": with_state }),
    );
    assert_eq!(host_details(&app.service, "chat-1"), Some(schedule));
    assert!(app.service.respond_approval_from_host("chat-1", "approval-known", ApprovalDecision::Deny, None));

    send(
        &owner,
        "chat:approval",
        json!({
            "approvalId": "approval-unknown",
            "summary": "Classify this action",
            "details": { "kind": "permission-classifier", "state": { "classifier": secret } },
        }),
    );
    assert_eq!(host_details(&app.service, "chat-1"), None);
    app.service.settle_persistence().await.unwrap();

    let host_view = app.service.pending_approval_for_chat("chat-1").map_or(Value::Null, |a| a.to_host_value());
    let phone = app.service.pending_approval("device-1", "stream-1").unwrap().map_or(Value::Null, |a| a.to_value());
    let mut views = vec![
        aiden_json::to_string(&host_view),
        aiden_json::to_string(&phone),
        aiden_json::to_string(&app.service.snapshot()),
    ];
    let writes = app.writes.lock().unwrap().clone();
    assert!(!writes.is_empty());
    views.extend(writes.iter().map(aiden_json::to_string));
    for view in views {
        assert!(!view.contains(secret), "the secret reached {view}");
    }
}

/// ts: input a lead chat sends to a chat it started reaches the host as the lead's, and a phone's as the person's
#[tokio::test]
async fn input_a_lead_chat_sends_to_a_chat_it_started_reaches_the_host_as_the_leads_and_a_phones_as_the_persons() {
    let (service, calls) = input_fixture(Some(Arc::new(|input: aiden_remote_host::streams::StreamInput| {
        Box::pin(async move {
            let queue = if input.mode == aiden_remote_proto::dto::RunInputMode::Steer {
                aiden_remote_proto::dto::StreamInputQueue::Steer
            } else {
                aiden_remote_proto::dto::StreamInputQueue::FollowUp
            };
            Ok(admission(true, Some(queue), None, true, Some("m")))
        })
    })));
    let calls: Submissions = calls;
    service.create("chat:lead-1", "stream-lead", "chat-2", "turn-2").unwrap();
    service.create("device-1", "stream-phone", "chat-3", "turn-3").unwrap();
    service
        .submit_input(
            "chat:lead-1",
            "stream-lead",
            &json!({ "mode": "steer", "text": "From the lead" }),
            "input-key-lead-00001",
        )
        .await
        .unwrap();
    service
        .submit_input(
            "device-1",
            "stream-phone",
            &json!({ "mode": "steer", "text": "From the phone" }),
            "input-key-phone-0001",
        )
        .await
        .unwrap();
    let calls = calls.lock().unwrap();
    assert!(calls[0].from_lead_chat);
    assert!(!calls[1].from_lead_chat);
}

/// ts: a lead chat's started chat keeps approvals and questions open 30 minutes; a phone keeps 5
#[tokio::test]
async fn a_lead_chats_started_chat_keeps_approvals_and_questions_open_30_minutes_a_phone_keeps_5() {
    // 2026-11-22T10:00:00.000Z
    let now = 1_795_341_600_000;
    let denied: Log = Arc::default();
    let mut options = plain(now);
    options.approve = Arc::new({
        let denied = denied.clone();
        move |approval_id, decided, _, _| {
            denied.lock().unwrap().push(format!("{approval_id}:{}", decision(decided)));
            true
        }
    });
    options.respond_question = Some(Arc::new(|_, _, _| true));
    let service = StreamService::new(options).unwrap();
    let child = service.create("chat:lead-1", "stream-child", "child-1", "turn-1").unwrap();
    send(
        &child,
        "chat:approval",
        json!({ "approvalId": "approval-child", "summary": "Run tests", "toolCallId": "call-1", "toolName": "run_command" }),
    );
    assert_eq!(
        service.pending_approval("chat:lead-1", "stream-child").unwrap().unwrap().expires_at,
        "2026-11-22T10:30:00.000Z"
    );
    let phone = service.create("device-1", "stream-phone", "chat-2", "turn-2").unwrap();
    send(
        &phone,
        "chat:approval",
        json!({ "approvalId": "approval-phone", "summary": "Run tests", "toolCallId": "call-2", "toolName": "run_command" }),
    );
    assert_eq!(
        service.pending_approval("device-1", "stream-phone").unwrap().unwrap().expires_at,
        "2026-11-22T10:05:00.000Z"
    );

    let child_question = service.create("chat:lead-1", "stream-child-2", "child-2", "turn-3").unwrap();
    send(
        &child_question,
        "chat:questionnaire",
        json!({
            "version": 1,
            "promptId": "q-child",
            "streamId": "stream-child-2",
            "toolCallId": "tool-call-1",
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
    );
    assert_eq!(
        service.pending_question("chat:lead-1", "stream-child-2").unwrap().unwrap().expires_at,
        "2026-11-22T10:30:00.000Z"
    );
    assert!(denied.lock().unwrap().is_empty());
    for owner in [&child, &phone, &child_question] {
        done(owner, "a-1");
    }
}

/// ts: revision 69: a phone's stream approval carries the command's plain words only when it holds the opt-in
#[tokio::test]
async fn revision_69_a_phones_stream_approval_carries_the_commands_plain_words_only_when_it_holds_the_opt_in() {
    let service = plain(1_000);
    let service = StreamService::new(service).unwrap();
    let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let reading = json!({
        "explanation": "Deletes the old build folder",
        "tags": [{ "label": "Deletes files", "tone": "risk" }],
    });
    send(
        &owner,
        "chat:approval",
        json!({
            "approvalId": "approval-1",
            "summary": "Run command: rm -rf build",
            "toolCallId": "tool-call-1",
            "toolName": "run_command",
            "reading": reading.clone(),
        }),
    );
    // The host keeps the reading for its own card.
    assert_eq!(service.pending_approval_for_chat("chat-1").unwrap().reading, Some(reading.clone()));

    let words = service
        .pending_approval_with("device-1", "stream-1", ApprovalProjection::cards_with_plain_words())
        .unwrap()
        .unwrap();
    let card = words.card.as_ref().expect("the typed card");
    assert_eq!(card.explanation.as_deref(), Some("Deletes the old build folder"));
    assert_eq!(
        card.tags.as_ref().unwrap().iter().map(|t| (t.label.as_str(), t.tone)).collect::<Vec<_>>(),
        vec![("Deletes files", "risk")]
    );
    let cards = service.pending_approval_with("device-1", "stream-1", ApprovalProjection::cards()).unwrap().unwrap();
    assert_eq!(cards.card.as_ref().unwrap().explanation, None);
    assert_eq!(cards.card.as_ref().unwrap().tags, None);
    let plain = service
        .pending_approval_with("device-1", "stream-1", ApprovalProjection { plain_words: true, ..Default::default() })
        .unwrap()
        .unwrap();
    assert!(plain.card.is_none(), "plain words never come without the typed card");
    for approval in [&words, &cards, &plain] {
        assert_eq!(approval.reading, None);
        assert!(without_key(&approval.to_value(), "reading"));
    }

    // A malformed reading from the renderer side is dropped, not repaired.
    let other = service.create("device-1", "stream-2", "chat-2", "turn-2").unwrap();
    send(
        &other,
        "chat:approval",
        json!({
            "approvalId": "approval-2",
            "summary": "Run command: ls",
            "toolCallId": "tool-call-2",
            "toolName": "run_command",
            "reading": { "explanation": "Two\nlines", "tags": [] },
        }),
    );
    assert_eq!(service.pending_approval_for_chat("chat-2").unwrap().reading, None);
}

/// ts: Bot inbox activity is batched and approval response authority stays device-owned
#[test]
fn bot_inbox_activity_is_batched_and_approval_response_authority_stays_device_owned() {
    let app = fixture();
    let first = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let second = app.service.create("device-2", "stream-2", "chat-2", "turn-2").unwrap();
    send(&first, "chat:approval", json!({ "approvalId": "approval-1", "summary": "Review this action" }));
    send(&second, "chat:delta", json!({ "delta": "Working" }));

    let rows = app.service.project_chat_activities("device-1", &["chat-1", "chat-2", "chat-idle"]).unwrap();
    assert_eq!(
        rows,
        vec![
            json!({ "chatId": "chat-1", "activityState": "waiting_for_approval", "canRespondToApproval": true }),
            json!({ "chatId": "chat-2", "activityState": "running", "canRespondToApproval": false }),
            json!({ "chatId": "chat-idle", "activityState": "idle", "canRespondToApproval": false }),
        ]
    );
    let other = app.service.project_chat_activities("device-2", &["chat-1"]).unwrap();
    assert_eq!(other[0].get("canRespondToApproval").and_then(Value::as_bool), Some(false));

    let too_many: Vec<String> = (0..201).map(|i| format!("chat-{i}")).collect();
    let refs: Vec<&str> = too_many.iter().map(String::as_str).collect();
    assert_eq!(code(app.service.project_chat_activities("device-1", &refs)), ErrorCode::InvalidRequest);
}

#[test]
fn bot_inbox_activity_refuses_ids_it_could_not_have_issued() {
    let app = fixture();
    for (device, chats) in [
        ("", vec!["chat-1"]),
        ("device-1", vec!["chat-1", "chat-1"]),
        ("device-1", vec!["chat/1"]),
        ("device-1", vec![""]),
    ] {
        assert_eq!(code(app.service.project_chat_activities(device, &chats)), ErrorCode::InvalidRequest);
    }
}

#[test]
fn bot_inbox_activity_names_a_stream_that_has_not_started_yet() {
    let app = fixture();
    let _owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let rows = app.service.project_chat_activities("device-1", &["chat-1"]).unwrap();
    assert_eq!(rows[0].get("activityState").and_then(Value::as_str), Some("queued"));
}

/// ts: image prompts cannot be authorized through a truncated Remote summary
#[tokio::test]
async fn image_prompts_cannot_be_authorized_through_a_truncated_remote_summary() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let long_summary = format!("Generate image: {}PRIVATE-LATE-PROMPT", "x".repeat(2400));
    send(
        &owner,
        "chat:approval",
        json!({
            "approvalId": "image-approval",
            "toolName": "generate_image",
            "summary": long_summary,
        }),
    );
    let pending = app.service.pending_approval("device-1", "stream-1").unwrap().unwrap();
    assert!(!pending.can_allow);
    assert!(!pending.summary.contains("PRIVATE-LATE-PROMPT"));

    let err = app
        .service
        .respond_approval("device-1", "image-approval", ApprovalDecision::Allow, "image-forged-allow", None)
        .await;
    assert_eq!(code(err), ErrorCode::CapabilityDenied);
    assert!(app.approvals.lock().unwrap().is_empty());

    app.service
        .respond_approval("device-1", "image-approval", ApprovalDecision::Deny, "image-valid-deny", None)
        .await
        .unwrap();
    let approvals = app.approvals.lock().unwrap();
    assert_eq!(approvals.len(), 1);
    assert!(approvals[0].contains(":deny:"));
}

/// ts: an older client's stream cancel stops a running Bot chat turn without the Bot stop route
#[tokio::test]
async fn an_older_clients_stream_cancel_stops_a_running_bot_chat_turn_without_the_bot_stop_route() {
    let run_stops: Arc<Mutex<Vec<String>>> = Arc::default();
    let owner_slot: Arc<Mutex<Option<aiden_remote_host::streams::StreamOwner>>> = Arc::default();
    let stops_clone = Arc::clone(&run_stops);
    let owner_clone = Arc::clone(&owner_slot);
    let options = StreamOptions::new(
        Arc::new(|| 1_000),
        Arc::new(move |stream_id: &str, _owner: &str| {
            stops_clone.lock().unwrap().push(stream_id.to_owned());
            if let Some(o) = owner_clone.lock().unwrap().as_ref() {
                let _ = o.send("chat:done", &json!({ "streamId": stream_id, "chat": { "messages": [] } }));
            }
            true
        }),
        Arc::new(|_, _, _, _| false),
    );
    let service = StreamService::new(options).unwrap();
    let run = service.create("device-1", "stream-bot-1", "bot-chat-1", "turn-1").unwrap();
    *owner_slot.lock().unwrap() = Some(run.clone());
    send(&run, "chat:delta", json!({ "streamId": "stream-bot-1", "delta": "Working" }));

    let cancelled = service.cancel("device-1", "stream-bot-1", "older-client-stop-0001").await.unwrap();
    assert_eq!(*run_stops.lock().unwrap(), vec!["stream-bot-1".to_owned()]);
    assert_eq!(cancelled.state, StreamState::Cancelled);
    assert_eq!(service.status("device-1", "stream-bot-1").unwrap().state, StreamState::Cancelled);

    let snap = service.snapshot();
    let events =
        snap.get("streams").and_then(Value::as_array).unwrap()[0].get("events").and_then(Value::as_array).unwrap();
    let terminal = events.last().unwrap();
    assert_eq!(terminal.get("type").and_then(Value::as_str), Some("cancelled"));
    assert_eq!(terminal.get("payload"), Some(&json!({ "source": "device" })));
    assert!(run.send("chat:delta", &json!({ "streamId": "stream-bot-1", "delta": " late" })).is_err());
    assert_eq!(service.status("device-1", "stream-bot-1").unwrap().state, StreamState::Cancelled);
    let after = service.snapshot().get("streams").and_then(Value::as_array).unwrap()[0]
        .get("events")
        .and_then(Value::as_array)
        .unwrap()
        .len();
    assert_eq!(after, events.len());
}
