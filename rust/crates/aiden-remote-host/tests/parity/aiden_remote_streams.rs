//! port-of: main/services/aiden-remote-streams.test.ts

use std::collections::HashSet;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_host::streams::journal::{
    empty_snapshot, merge_journal, parse_snapshot, remove_revoked_device_streams,
};
use aiden_remote_host::streams::{EventCursor, Pull, StreamOptions, StreamOwner, StreamService, StreamState};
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
    app.service.revoke_device("device-1").await.unwrap();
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
    options.persist_coalesce_ms = coalesce_ms;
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
