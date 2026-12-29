//! port-of: main/services/peer-remote-chat-view.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::json;
use aiden_peer::PEER_WAKE_COALESCE_MS;
use aiden_peer::hosts::host_chat_adapter::{HostAvailability, HostChatAdapter as _};
use aiden_peer::hosts::remote_chat_session::FrameScheduler;
use aiden_peer::hosts::remote_stream_translator::RemoteRunStatus;
use aiden_remote_host::host_runs::HostRunOrigin;
use tokio::sync::Notify;

use super::remote_chat_support::{CREDENTIAL, FakeHost, HostMsg, numbered, settle, setup};

/// ts: a run started on the host streams into the open chat and hands off to the persisted reply
#[tokio::test]
async fn a_run_started_on_the_host_streams_into_the_open_chat_and_hands_off_to_the_persisted_reply() {
    let host = FakeHost::new("host_b", numbered(4), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;

    let (view, row) = harness.transcript();
    assert_eq!(view.status.availability, HostAvailability::Online);
    assert!(!view.stale);
    let ids: Vec<&str> = view.transcript.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["m0", "m1", "m2", "m3"]);
    assert!(row.streaming_text.is_none());
    settle().await;
    assert_eq!(host.state.lock().unwrap().reads, vec![json!({ "throughMessageId": "m3" })]);

    host.append(HostMsg {
        id: "u4".into(),
        role: "user".into(),
        content: "Summarize the release".into(),
        created_at: 2_000,
        attachments: None,
    });
    host.start("run-1").await;
    settle().await;
    host.runs.publish("run-1", "chat:reasoning-delta", &json!({ "delta": "Reading the changelog" }));
    host.runs.publish("run-1", "chat:tool", &json!({ "toolName": "read_file", "phase": "call" }));
    host.runs.publish(
        "run-1",
        "chat:approval",
        &json!({
            "approvalId": "ap-1",
            "summary": "Run the release script",
            "toolCallId": "call-1",
            "toolName": "shell",
        }),
    );
    settle().await;
    harness.session.idle().await;
    let (view, row) = harness.transcript();
    assert_eq!(view.transcript.messages.last().map(|m| m.id.as_str()), Some("u4"));
    assert_eq!(row.streaming_reasoning.as_deref(), Some("Reading the changelog"));
    assert_eq!(view.run.approvals.len(), 1);
    assert_eq!(view.run.approvals[0].approval_id, "ap-1");
    assert_eq!(view.run.approvals[0].summary, "Run the release script");
    assert!(view.run.approvals[0].can_allow);

    host.runs.publish("run-1", "chat:tool", &json!({ "toolName": "read_file", "phase": "result" }));
    host.runs.publish("run-1", "chat:delta", &json!({ "delta": "Three fixes " }));
    host.runs.publish("run-1", "chat:delta", &json!({ "delta": "shipped." }));
    settle().await;
    harness.session.idle().await;
    let (_, row) = harness.transcript();
    assert_eq!(row.streaming_text.as_deref(), Some("Three fixes shipped."));
    assert!(!row.stream_complete);

    host.append(HostMsg {
        id: "a5".into(),
        role: "assistant".into(),
        content: "Three fixes shipped.".into(),
        created_at: 3_000,
        attachments: None,
    });
    host.runs.publish("run-1", "chat:done", &json!({ "chat": { "messages": [{ "id": "a5", "role": "assistant" }] } }));
    settle().await;
    harness.session.idle().await;
    settle().await;
    let (view, row) = harness.transcript();
    assert_eq!(view.run.status, RemoteRunStatus::Done);
    assert_eq!(view.transcript.messages.last().map(|m| m.content.as_str()), Some("Three fixes shipped."));
    assert!(row.streaming_text.is_none());
    assert!(row.agent_activity.is_none());
    assert_eq!(host.state.lock().unwrap().reads.last(), Some(&json!({ "throughMessageId": "a5" })));

    let everything = aiden_json::to_string(&aiden_json::Value::Array(harness.delivered.lock().unwrap().clone()));
    assert!(!everything.contains(CREDENTIAL));
    assert!(!everything.contains("server.example"));
    harness.close();
}

/// ts: a burst of streamed tokens re-renders the open chat once per frame
#[tokio::test]
async fn a_burst_of_streamed_tokens_re_renders_the_open_chat_once_per_frame() {
    let pending: Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>> = Arc::new(Mutex::new(Vec::new()));
    let pending_c = pending.clone();
    let frame: FrameScheduler = Arc::new(move |flush| {
        pending_c.lock().unwrap().push(flush);
        Box::new(|| {})
    });
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", Some(frame)).await;
    harness.open().await;
    host.start("run-1").await;
    settle().await;
    harness.session.idle().await;
    for flush in pending.lock().unwrap().drain(..) {
        flush();
    }

    let renders = Arc::new(AtomicUsize::new(0));
    let renders_c = renders.clone();
    let stop = harness.session.subscribe(Arc::new(move || {
        renders_c.fetch_add(1, Ordering::SeqCst);
    }));
    let words: Vec<String> = (0..60).map(|i| format!("w{i} ")).collect();
    for delta in &words {
        host.runs.publish("run-1", "chat:delta", &json!({ "delta": delta }));
    }
    settle().await;
    harness.session.idle().await;
    assert_eq!(harness.transcript().1.streaming_text.as_deref(), Some(words.join("").as_str()));
    assert_eq!(renders.load(Ordering::SeqCst), 0);
    assert_eq!(pending.lock().unwrap().len(), 1);

    for flush in pending.lock().unwrap().drain(..) {
        flush();
    }
    assert_eq!(renders.load(Ordering::SeqCst), 1);

    host.runs.publish("run-1", "chat:delta", &json!({ "delta": "end." }));
    host.append(HostMsg {
        id: "a2".into(),
        role: "assistant".into(),
        content: format!("{}end.", words.join("")),
        created_at: 3_000,
        attachments: None,
    });
    host.runs.publish("run-1", "chat:done", &json!({ "chat": { "messages": [{ "id": "a2", "role": "assistant" }] } }));
    settle().await;
    harness.session.idle().await;
    assert!(renders.load(Ordering::SeqCst) > 1);
    assert_eq!(harness.transcript().0.transcript.messages.last().map(|m| m.id.as_str()), Some("a2"));
    assert!(harness.transcript().1.streaming_text.is_none());
    stop();
    harness.close();
}

/// ts: opening a chat whose run outgrew the host's journal recovers through the gap snapshot
#[tokio::test]
async fn opening_a_chat_whose_run_outgrew_the_hosts_journal_recovers_through_the_gap_snapshot() {
    let host = FakeHost::new("host_b", numbered(2), Some(6));
    host.append(HostMsg {
        id: "u2".into(),
        role: "user".into(),
        content: "Write the migration".into(),
        created_at: 2_000,
        attachments: None,
    });
    host.runs.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    host.runs.publish(
        "run-1",
        "chat:approval",
        &json!({
            "approvalId": "ap-1",
            "summary": "Edit schema.sql",
            "toolCallId": "call-1",
            "toolName": "write_file",
        }),
    );
    host.runs.publish("run-1", "chat:reasoning-delta", &json!({ "delta": "Checking the schema" }));
    host.runs.publish("run-1", "chat:timeline", &json!({
        "timeline": {
            "version": 3, "generationId": "run-1", "status": "running", "startedAt": 1000,
            "steps": [{ "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "read_file",
                "label": "Inspect schema", "status": "completed", "startedAt": 1000, "updatedAt": 1100, "contentOffset": 0 }]
        }
    }));
    let mut reply = String::new();
    for i in 0..20 {
        let part = format!("part {i} ");
        reply.push_str(&part);
        host.runs.publish("run-1", "chat:delta", &json!({ "delta": part }));
    }
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;

    let (view, row) = harness.transcript();
    assert_eq!(view.transcript.messages.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["m0", "m1", "u2"]);
    assert_eq!(row.streaming_text.as_deref(), Some(reply.as_str()));
    assert_eq!(row.streaming_reasoning.as_deref(), Some("Checking the schema"));
    assert!(row.timeline.is_some());
    assert!(row.agent_activity.is_some());
    assert_eq!(view.run.approvals.iter().map(|p| p.approval_id.as_str()).collect::<Vec<_>>(), vec!["ap-1"]);

    host.runs.publish("run-1", "chat:delta", &json!({ "delta": "tail" }));
    settle().await;
    assert_eq!(harness.transcript().1.streaming_text.as_deref(), Some(format!("{reply}tail").as_str()));

    host.append(HostMsg {
        id: "a3".into(),
        role: "assistant".into(),
        content: "Migration written.".into(),
        created_at: 3_000,
        attachments: None,
    });
    host.runs.publish("run-1", "chat:done", &json!({ "chat": { "messages": [{ "id": "a3", "role": "assistant" }] } }));
    settle().await;
    harness.session.idle().await;
    let (view, row) = harness.transcript();
    assert_eq!(view.transcript.messages.last().map(|m| m.content.as_str()), Some("Migration written."));
    assert!(row.streaming_text.is_none());
    assert!(view.error.is_none());
    harness.close();
}

/// ts: a window joining a run whose shared buffer overflowed still shows the pending approval until it resolves
#[tokio::test]
async fn a_window_joining_a_run_whose_shared_buffer_overflowed_still_shows_the_pending_approval_until_it_resolves() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;
    host.start("run-1").await;
    settle().await;
    host.runs.publish(
        "run-1",
        "chat:approval",
        &json!({
            "approvalId": "ap-1",
            "summary": "Run the release script",
            "toolCallId": "call-1",
            "toolName": "shell",
        }),
    );
    for _ in 0..600 {
        host.runs.publish("run-1", "chat:delta", &json!({ "delta": "x" }));
    }
    settle().await;
    harness.session.idle().await;
    assert_eq!(
        harness.transcript().0.run.approvals.iter().map(|p| p.approval_id.as_str()).collect::<Vec<_>>(),
        vec!["ap-1"]
    );

    let (other_adapter, other_session) = harness.open_another().await;
    let joined = other_session.get_snapshot();
    assert!(!joined.run.incomplete);
    assert_eq!(joined.run.text, "x".repeat(600));
    assert_eq!(joined.run.approvals.len(), 1);
    assert_eq!(joined.run.approvals[0].approval_id, "ap-1");
    assert!(joined.run.approvals[0].can_allow);

    host.runs.resolve_attention("ap-1", None);
    settle().await;
    other_session.idle().await;
    harness.session.idle().await;
    assert!(other_session.get_snapshot().run.approvals.is_empty());
    assert!(harness.transcript().0.run.approvals.is_empty());
    other_session.dispose();
    other_adapter.dispose();
    harness.close();
}

/// ts: a reply the host announces without its message id hands off once the newest window is read
#[tokio::test]
async fn a_reply_the_host_announces_without_its_message_id_hands_off_once_the_newest_window_is_read() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;
    host.append(HostMsg {
        id: "u2".into(),
        role: "user".into(),
        content: "Name the release".into(),
        created_at: 2_000,
        attachments: None,
    });
    host.start("run-1").await;
    settle().await;
    host.runs.publish("run-1", "chat:delta", &json!({ "delta": "Call it Juniper." }));
    settle().await;
    harness.session.idle().await;
    assert_eq!(harness.transcript().1.streaming_text.as_deref(), Some("Call it Juniper."));

    host.append(HostMsg {
        id: "a3".into(),
        role: "assistant".into(),
        content: "Call it Juniper.".into(),
        created_at: 3_000,
        attachments: None,
    });
    host.runs.publish("run-1", "chat:done", &json!({}));
    settle().await;
    harness.session.idle().await;
    let (view, row) = harness.transcript();
    assert_eq!(view.run.status, RemoteRunStatus::Done);
    assert_eq!(view.transcript.messages.last().map(|m| m.id.as_str()), Some("a3"));
    assert!(row.streaming_text.is_none());
    assert!(!row.stream_complete);
    harness.close();
}

/// ts: a large chat opens on its newest page and pages back to the start
#[tokio::test]
async fn a_large_chat_opens_on_its_newest_page_and_pages_back_to_the_start() {
    let host = FakeHost::new("host_b", numbered(500), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;

    let (view, _) = harness.transcript();
    assert_eq!(view.transcript.messages.len(), 50);
    assert_eq!(view.transcript.messages[0].id, "m450");
    assert!(view.transcript.has_older);
    assert_eq!(host.window_reads().len(), 1);

    for _ in 0..9 {
        harness.session.load_older().await;
    }
    let (view, _) = harness.transcript();
    assert_eq!(view.transcript.messages.len(), 500);
    let got: Vec<&str> = view.transcript.messages.iter().map(|m| m.id.as_str()).collect();
    let expected: Vec<String> = (0..500).map(|i| format!("m{i}")).collect();
    assert_eq!(got, expected.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(!view.transcript.has_older);

    harness.session.load_older().await;
    assert_eq!(host.window_reads().len(), 10);
    harness.close();
}

/// ts: a page read across a reconnect is dropped and the newest page is read again
#[tokio::test]
async fn a_page_read_across_a_reconnect_is_dropped_and_the_newest_page_is_read_again() {
    let host = FakeHost::new("host_b", numbered(120), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;
    let (before, _) = harness.transcript();
    let generation = before.status.generation;
    assert_eq!(before.transcript.messages[0].id, "m70");

    let gate = Arc::new(Notify::new());
    host.state.lock().unwrap().window_gate = Some(gate.clone());
    let sess_c = harness.session.clone();
    let older = tokio::spawn(async move { sess_c.load_older().await });
    settle().await;
    assert!(harness.transcript().0.loading_older);

    host.down.store(true, Ordering::SeqCst);
    harness.manager.wake();
    harness.timers.advance(PEER_WAKE_COALESCE_MS as i64);
    settle().await;
    host.down.store(false, Ordering::SeqCst);
    let _ignored = harness.manager.reconnect(&host.id, false).await;
    settle().await;
    host.state.lock().unwrap().window_gate = None;
    gate.notify_waiters();
    older.await.unwrap();
    settle().await;
    harness.session.idle().await;

    let (after, _) = harness.transcript();
    assert!(after.status.generation > generation);
    assert_eq!(after.status.availability, HostAvailability::Online);
    assert_eq!(after.transcript.messages[0].id, "m70");
    assert_eq!(after.transcript.messages.len(), 50);
    assert!(!after.loading_older);
    assert!(after.error.is_none());
    assert!(host.window_reads().len() >= 3);
    harness.close();
}

/// ts: live output arrives while a saved page is in flight and settlement waits for a fresh page
#[tokio::test]
async fn live_output_arrives_while_a_saved_page_is_in_flight_and_settlement_waits_for_a_fresh_page() {
    let host = FakeHost::new("host_b", numbered(2), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;

    let gate = Arc::new(Notify::new());
    host.state.lock().unwrap().window_gate = Some(gate.clone());
    host.start("run-1").await;
    settle().await;
    host.runs.publish("run-1", "chat:delta", &json!({ "delta": "Result" }));
    settle().await;
    assert!(harness.transcript().0.loading);
    assert_eq!(harness.transcript().1.streaming_text.as_deref(), Some("Result"));

    host.append(HostMsg {
        id: "saved".into(),
        role: "assistant".into(),
        content: "Result".into(),
        created_at: 3_000,
        attachments: None,
    });
    host.runs.publish("run-1", "chat:done", &json!({}));
    settle().await;
    assert_eq!(harness.transcript().1.streaming_text.as_deref(), Some("Result"));

    host.state.lock().unwrap().window_gate = None;
    gate.notify_waiters();
    settle().await;
    harness.session.idle().await;
    assert_eq!(harness.transcript().0.transcript.messages.last().map(|m| m.id.as_str()), Some("saved"));
    assert!(harness.transcript().1.streaming_text.is_none());
    harness.close();
}

/// rust-only: a page asked for behind another read ends with the session, so nobody waits for ever
/// for a chat that was closed or a computer that was removed.
#[tokio::test]
async fn an_older_page_waiting_its_turn_ends_when_the_session_is_closed() {
    let host = FakeHost::new("host_b", numbered(120), None);
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;

    let gate = Arc::new(Notify::new());
    host.state.lock().unwrap().window_gate = Some(gate.clone());
    let (first, second) = (harness.session.clone(), harness.session.clone());
    let reading = tokio::spawn(async move { first.load_older().await });
    settle().await;
    let waiting = tokio::spawn(async move { second.load_older().await });
    settle().await;
    assert!(!waiting.is_finished(), "it waits for the first page");

    harness.close();
    settle().await;
    assert!(waiting.is_finished(), "nothing will read that page any more");
    host.state.lock().unwrap().window_gate = None;
    gate.notify_waiters();
    settle().await;
    reading.abort();
}
