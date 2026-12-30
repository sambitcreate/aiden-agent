//! port-of: main/services/aiden-remote-bot-session.test.ts
//!
//! `Last-Event-ID` reconnects of a Bot session stream (revision 74).

use std::collections::HashMap;
use std::sync::Arc;

use aiden_bot_runtime::bot_handoffs::BotHandoffAnswerOutcome;
use aiden_bots::issues::store::{BotIssue, BotIssueAction, BotIssueKind};
use aiden_json::{Value, json};
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionOptions, AidenRemoteBotSessionService, AudienceOptions, BOT_SESSION_REPLAY_MAX_BYTES,
    BOT_SESSION_REPLAY_MAX_FRAMES, BotSessionState,
};
use serde_json::{Value as SjValue, json as sjson};

use crate::aiden_remote_bot_session_f::{PromptOverrides, handoff_kit, spawn_handoff};
use crate::aiden_remote_bot_session_g::{IssueHost, issue_card};
use crate::aiden_remote_bot_session_support::*;

const HOLDER: &str = "device_holder";
const LEGACY: &str = "device_legacy";

fn running() -> BotSessionState {
    BotSessionState::Running { submission_id: "sub_1".to_owned() }
}

fn payload<'a>(frame: &'a Value, key: &str) -> &'a Value {
    frame.get("payload").and_then(|payload| payload.get(key)).unwrap_or(&Value::Null)
}

/// Open a device's first stream, take its snapshot and close it: `(epoch, seq)`.
async fn first_visit(service: &AidenRemoteBotSessionService, device: &str, options: AudienceOptions) -> (String, u64) {
    let mut stream = open_resumed_stream(service, device, options, BOT_ID, None).await;
    stream.until(|s| s.frames.len() == 1, "the first snapshot").await;
    stream.close().await;
    assert_eq!(frame_type(&stream.frames[0]), "snapshot");
    (frame_epoch(&stream.frames[0]).to_owned(), frame_seq(&stream.frames[0]))
}

/// ts: Last-Event-ID reconnect at head sends a single lightweight state frame (not snapshot) and continues gaplessly
#[tokio::test]
async fn a_reconnect_at_head_gets_one_light_state_frame_and_continues_gaplessly() {
    let history = vec![user(1, "Hello")];
    let driven = TestConversation::from_entries(history.clone());
    let fake = fake_runtime(BotSessionState::Paused { since: 5_000, by: "phone".to_owned(), interrupted: None });
    let kit = handoff_kit(&fake, Some(driven.clone()), true, "focused");
    let holds = AudienceOptions { handoffs: true, ..AudienceOptions::default() };
    let (epoch, seq) = first_visit(&kit.service, HOLDER, holds).await;
    first_visit(&kit.service, LEGACY, AudienceOptions::default()).await;

    let cursor = format!("{epoch}:{seq}");
    let mut holder = open_resumed_stream(&kit.service, HOLDER, holds, BOT_ID, Some(&cursor)).await;
    let mut legacy = open_resumed_stream(&kit.service, LEGACY, AudienceOptions::default(), BOT_ID, Some(&cursor)).await;
    holder.until(|s| s.frames.len() == 1, "the holder's head frame").await;
    legacy.until(|s| s.frames.len() == 1, "the legacy head frame").await;
    for (stream, state) in [(&holder, "paused"), (&legacy, "unavailable")] {
        assert_eq!(frame_type(&stream.frames[0]), "state");
        assert_eq!((frame_epoch(&stream.frames[0]), frame_seq(&stream.frames[0])), (epoch.as_str(), seq));
        assert_eq!(stream.frames[0].get("payload"), Some(&json!({ "state": state, "interrupted": false })));
        assert!(stream.blocks[0].starts_with(&format!("id: {cursor}\nevent: state\n")));
    }

    fake.set_state(BotSessionState::Running { submission_id: "sub_2".to_owned() });
    driven.emit([history, vec![assistant(2, "Back!")]].concat()).await;
    holder.until(|s| s.frames.len() == 3, "live frames after the head resume").await;
    assert_eq!(
        holder.frames.iter().map(|frame| (frame_type(frame), frame_seq(frame))).collect::<Vec<_>>(),
        [("state", seq), ("entry", seq + 1), ("state", seq + 2)]
    );
    holder.close().await;
    legacy.close().await;
    kit.service.close().await;
}

/// ts: Last-Event-ID reconnect behind by N frames replays only those N frames with audience filtering and immutable state/issues
#[tokio::test]
async fn a_reconnect_behind_replays_only_the_missed_frames_as_they_were() {
    let history = vec![user(1, "Remember I like oat milk")];
    let driven = TestConversation::from_entries(history.clone());
    let fake = fake_runtime(running());
    let runtime = runtime_variant(&fake, Some(driven.clone()), |_| {});
    let at = |time: &str| aiden_remote_proto::time::parse_rfc3339(time, "ts").unwrap();
    let issue = |id: &str, time: &str| BotIssue { id: id.to_owned(), created_at: at(time), ..issue_card() };
    let first = issue("issue_replay_1", "2026-10-27T09:06:00.000Z");
    let second = issue("issue_replay_2", "2026-10-27T09:08:00.000Z");
    let access = BotIssue {
        kind: BotIssueKind::AccessNeeded,
        actions: vec![BotIssueAction::AllowFolder],
        ..issue("issue_access_1", "2026-10-27T09:07:00.000Z")
    };
    let issues = IssueHost::new(Vec::new(), &["done"]);
    let (requests, answer) = access_requests_harness(real_access_requests());
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(bots_harness(Some("Scout"), false).bots, runtime_fn(runtime))
            .with_access_requests(requests, answer)
            .with_issues(Arc::clone(&issues) as Arc<_>)
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_projector_idle_ms(60_000),
    );
    let holds = AudienceOptions {
        cards: true,
        memory_text: true,
        issues: true,
        access_requests: true,
        ..AudienceOptions::default()
    };
    let issues_only = AudienceOptions { issues: true, ..AudienceOptions::default() };
    let reads_issues = AudienceOptions { issues: true, access_requests: true, ..AudienceOptions::default() };
    let (epoch, base) = first_visit(&service, HOLDER, holds).await;
    first_visit(&service, LEGACY, issues_only).await;

    let with_memory = [
        history,
        vec![
            assistant_with(
                2,
                "",
                "toolUse",
                Some(sjson!([{
                    "type": "toolCall",
                    "id": "call_mem_replay",
                    "name": "bot_memory",
                    "arguments": { "operations": [{ "action": "add", "target": "user", "content": "Likes oat milk." }] },
                }])),
                None,
            ),
            sjson!({
                "id": 3,
                "kind": "pi.tool-result",
                "model": [{
                    "role": "toolResult",
                    "toolCallId": "call_mem_replay",
                    "toolName": "bot_memory",
                    "isError": false,
                    "content": [{ "type": "text", "text": "Saved." }],
                    "details": { "changed": 1, "targets": ["user"] },
                    "timestamp": 1_700_000_002_000u64,
                }],
            }),
        ],
    ]
    .concat();
    // 1: the memory card, 2: the partial, 3: issues, 4: the partial cleared, 5: idle, 6: issues again.
    driven.emit_partial(with_memory.clone(), Some("Noting that…")).await;
    issues.publish(vec![access.clone(), first.clone()]);
    service.session(BOT_ID, reads_issues).await.unwrap();
    fake.set_state(BotSessionState::Idle);
    driven.emit(with_memory).await;
    issues.publish(vec![second, access, first]);
    let current = service.session(BOT_ID, reads_issues).await.unwrap();
    assert_eq!(frame_seq(&current) - base, 6);

    let cursor = format!("{epoch}:{base}");
    let mut holder = open_resumed_stream(&service, HOLDER, holds, BOT_ID, Some(&cursor)).await;
    let mut legacy = open_resumed_stream(&service, LEGACY, issues_only, BOT_ID, Some(&cursor)).await;
    holder.until(|s| s.frames.len() == 6, "the holder's missed frames").await;
    legacy.until(|s| s.frames.len() == 6, "the legacy missed frames").await;
    for stream in [&holder, &legacy] {
        assert!(stream.frames.iter().all(|frame| frame_type(frame) != "snapshot"));
        assert_eq!(stream.frames.iter().map(frame_seq).collect::<Vec<_>>(), (base + 1..=base + 6).collect::<Vec<_>>());
    }
    let memory = payload(&holder.frames[0], "entry");
    assert_eq!(memory.get("type").and_then(Value::as_str), Some("memory_update"));
    assert_eq!(memory.get("text").and_then(Value::as_str), Some("Likes oat milk."));
    assert_eq!(frame_type(&legacy.frames[0]), "state");
    assert_eq!(
        legacy.frames[0].get("payload"),
        Some(&json!({ "state": "running", "interrupted": false })),
        "the state of that moment, not the idle one that followed"
    );
    let ids = |frame: &Value| -> Vec<String> {
        assert_eq!(frame_type(frame), "issues");
        let shown = payload(frame, "issues").as_array().unwrap();
        shown.iter().filter_map(|issue| issue.get("id").and_then(Value::as_str)).map(str::to_owned).collect()
    };
    assert_eq!(ids(&holder.frames[2]), ["issue_replay_1", "issue_access_1"]);
    assert_eq!(ids(&legacy.frames[2]), ["issue_replay_1"]);
    assert_eq!(ids(&holder.frames[5]), ["issue_replay_1", "issue_access_1", "issue_replay_2"]);
    assert_eq!(ids(&legacy.frames[5]), ["issue_replay_1", "issue_replay_2"]);
    holder.close().await;
    legacy.close().await;
    service.close().await;
}

/// ts: Last-Event-ID replay crosses a handoff settle cleanly for holders but falls back to snapshot for legacy devices
#[tokio::test]
async fn a_replay_crosses_a_settled_handoff_for_holders_and_restarts_legacy_devices() {
    let driven = TestConversation::from_entries(vec![user(1, "Sign in")]);
    let kit = handoff_kit(&fake_runtime(running()), Some(driven), true, "focused");
    let holds = AudienceOptions { handoffs: true, ..AudienceOptions::default() };
    let (epoch, base) = first_visit(&kit.service, HOLDER, holds).await;
    first_visit(&kit.service, LEGACY, AudienceOptions::default()).await;

    let asked = spawn_handoff(&kit.handoffs, PromptOverrides::default(), None);
    kit.service.session(BOT_ID, holds).await.unwrap();
    let answered = kit.handoffs.answer(BOT_ID, HANDOFF_WAIT_ID, &sjson!({ "outcome": "skipped" }));
    assert_eq!(answered, BotHandoffAnswerOutcome::Answered);
    asked.await.unwrap().unwrap();
    kit.service.session(BOT_ID, holds).await.unwrap();

    let cursor = format!("{epoch}:{base}");
    let mut holder = open_resumed_stream(&kit.service, HOLDER, holds, BOT_ID, Some(&cursor)).await;
    let mut legacy = open_resumed_stream(&kit.service, LEGACY, AudienceOptions::default(), BOT_ID, Some(&cursor)).await;
    holder.until(|s| s.frames.len() == 2, "the open and the settled card").await;
    legacy.until(|s| s.frames.len() == 1, "the legacy snapshot").await;
    assert_eq!(holder.frames.iter().map(frame_type).collect::<Vec<_>>(), ["handoff", "handoff"]);
    assert_eq!(payload(&holder.frames[0], "handoff").get("waitId").and_then(Value::as_str), Some(HANDOFF_WAIT_ID));
    assert_eq!(payload(&holder.frames[1], "handoff"), &Value::Null);
    assert_eq!((frame_type(&legacy.frames[0]), frame_seq(&legacy.frames[0])), ("snapshot", base + 2));
    holder.close().await;
    legacy.close().await;
    kit.service.close().await;
}

/// ts: Last-Event-ID falls back cleanly to snapshot on wrong epoch, malformed cursor, future seq, unknown device, audience change, ring eviction, and history rewrite
#[tokio::test]
async fn every_cursor_that_cannot_be_resumed_starts_with_a_snapshot() {
    let history = vec![user(1, "Start")];
    let driven = TestConversation::from_entries(history.clone());
    let runtime = fake_runtime_with_conversation(running(), driven.clone());
    // Each text a frame of its own, as main's test asks (aiden-remote-bot-session.test.ts:9052).
    let service = service_with_options(runtime, bots_harness(None, false).bots, |mut options| {
        options.coalesce_window_ms = Some(0);
        options.projector_idle_ms = Some(60_000);
        options
    });
    let plain = AudienceOptions::default();
    let cards = AudienceOptions { cards: true, ..plain };
    let expect_snapshot = async |label: &str, device: &str, options: AudienceOptions, cursor: &str| {
        let mut stream = open_resumed_stream(&service, device, options, BOT_ID, Some(cursor)).await;
        stream.until(|s| !s.frames.is_empty(), label).await;
        assert_eq!(frame_type(&stream.frames[0]), "snapshot", "{label}");
        stream.close().await;
    };
    let replay = async |cursor: String, frames: usize| {
        let mut stream = open_resumed_stream(&service, DEVICE_ID, cards, BOT_ID, Some(&cursor)).await;
        stream.until(|s| s.frames.len() >= frames, "the replayed frames").await;
        stream.close().await;
        assert_eq!(stream.frames.len(), frames);
        assert!(stream.frames.iter().all(|frame| frame_type(frame) != "snapshot"));
        stream.frames
    };
    let (epoch, _) = first_visit(&service, DEVICE_ID, plain).await;
    let at = |seq: u64| format!("{epoch}:{seq}");
    driven.emit_partial(history.clone(), Some("Token 1")).await;

    expect_snapshot("wrong epoch", DEVICE_ID, plain, "epoch_wrong:1").await;
    for tail in ["", "-1", "1.5", "1e2", "abc", "1:2", " 1", "9007199254740992"] {
        expect_snapshot("malformed cursor", DEVICE_ID, plain, &format!("{epoch}:{tail}")).await;
    }
    for malformed in ["", "no-colon", ":0"] {
        expect_snapshot("malformed cursor", DEVICE_ID, plain, malformed).await;
    }
    expect_snapshot("future seq", DEVICE_ID, plain, &at(99)).await;
    expect_snapshot("unseen device", "device_never_seen", plain, &at(1)).await;
    expect_snapshot("audience changed", DEVICE_ID, cards, &at(1)).await;
    let head = replay(at(1), 1).await;
    assert_eq!((frame_type(&head[0]), frame_seq(&head[0])), ("state", 1));

    // The ring holds 128 frames: seq 2 is evicted once seq 130 arrives.
    let kept = BOT_SESSION_REPLAY_MAX_FRAMES as u64;
    for step in 2..=kept + 2 {
        driven.emit_partial(history.clone(), Some(&format!("Token {step}"))).await;
    }
    expect_snapshot("evicted by count", DEVICE_ID, cards, &at(1)).await;
    let ring = replay(at(2), BOT_SESSION_REPLAY_MAX_FRAMES).await;
    assert_eq!((frame_seq(&ring[0]), frame_seq(&ring[ring.len() - 1])), (3, kept + 2));

    let before_large = kept + 2;
    let chunk = "x".repeat(95_000);
    assert!(7 * chunk.len() > BOT_SESSION_REPLAY_MAX_BYTES);
    for step in 1..=7 {
        driven.emit_partial(history.clone(), Some(&format!("{step}:{chunk}"))).await;
    }
    expect_snapshot("evicted by bytes", DEVICE_ID, cards, &at(before_large)).await;
    let latest = before_large + 7;
    let tail = replay(at(latest - 1), 1).await;
    assert_eq!((frame_type(&tail[0]), frame_seq(&tail[0])), ("partial", latest));

    let rewritten: Vec<SjValue> = vec![sjson!({ "id": 10, "kind": "pi.reset", "head": 11 }), user(11, "After reset")];
    driven.emit_view(rewritten.clone(), HashMap::new()).await;
    driven.emit_partial(rewritten, Some("Post-rewrite partial")).await;
    expect_snapshot("before the rewrite", DEVICE_ID, cards, &at(latest)).await;
    let after = replay(at(latest + 1), 1).await;
    assert_eq!((frame_type(&after[0]), frame_seq(&after[0])), ("partial", latest + 2));
    assert_eq!(payload(&after[0], "text").as_str(), Some("Post-rewrite partial"));
    service.close().await;
}
