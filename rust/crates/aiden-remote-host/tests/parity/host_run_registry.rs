//! port-of: main/services/host-run-registry.test.ts

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_host::host_runs::{
    HostRunEvent, HostRunOptions, HostRunOrigin, HostRunRead, HostRunRegistry, HostRunState, HostRunSummary,
};

struct Harness {
    clock: Arc<Mutex<f64>>,
    registry: HostRunRegistry,
    changes: Arc<Mutex<Vec<(HostRunSummary, bool)>>>,
}

fn harness(configure: impl FnOnce(&mut HostRunOptions)) -> Harness {
    let clock = Arc::new(Mutex::new(1_000.0));
    let clock_fn = Arc::clone(&clock);
    let mut opts = HostRunOptions::new(Arc::new(move || *clock_fn.lock().unwrap()));
    opts.epoch = Some("epoch-test".to_owned());
    configure(&mut opts);
    let registry = HostRunRegistry::new(opts);
    let changes = Arc::new(Mutex::new(Vec::new()));
    let c = Arc::clone(&changes);
    let _ = registry.on_change(Arc::new(move |summary, removed| {
        c.lock().unwrap().push((summary.clone(), removed));
    }));
    Harness { clock, registry, changes }
}

fn events(read: HostRunRead) -> Vec<HostRunEvent> {
    match read {
        HostRunRead::Events { events, .. } => events,
        other => panic!("expected events, got {other:?}"),
    }
}

fn question() -> Value {
    json!({
        "question": "Which branch should I target?",
        "header": "Branch",
        "options": [
            {"label": "main", "description": "The default branch."},
            {"label": "release", "description": "The release branch."}
        ]
    })
}

fn questionnaire(prompt_id: &str, run_id: &str) -> Value {
    json!({
        "version": 1,
        "promptId": prompt_id,
        "streamId": run_id,
        "toolCallId": "call-q",
        "questions": [question()],
        "expiresAt": "2026-10-02T12:00:00.000Z"
    })
}

fn approval(approval_id: &str) -> Value {
    json!({"approvalId": approval_id, "summary": "Run npm test", "toolCallId": "call-a", "toolName": "run_command"})
}

fn schedule_details(prompt: &str) -> Value {
    json!({
        "kind": "scheduled-task",
        "action": "create",
        "taskId": null,
        "expectedUpdatedAt": null,
        "enabled": true,
        "name": "Inbox monitor",
        "prompt": prompt,
        "script": null,
        "cron": "0 9 * * *",
        "timezone": "UTC",
        "nextRunAt": 2_000_000_000_000_i64,
        "notify": true,
        "mode": "llm",
        "permission": "full",
        "workspaceId": null,
        "workspaceName": null,
        "mcpServerIds": ["gmail"],
        "mcpServerNames": ["Gmail"],
        "providerId": "local-provider",
        "providerName": "Local Provider",
        "model": "local-model",
        "modelName": "Local Model",
        "legacyGlobalMcp": false,
        "schedulerEnabled": true
    })
}

/// ts: begin journals run_started once and announces the run
#[test]
fn begin_journals_run_started_once_and_announces_the_run() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    h.registry.begin("run-1", "chat-other", HostRunOrigin::Remote);

    let read = h.registry.read("run-1", 0.0, None, false).unwrap();
    match read {
        HostRunRead::Events { epoch, events, summary } => {
            assert_eq!(epoch, "epoch-test");
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].run_id, "run-1");
            assert_eq!(events[0].sequence, 1.0);
            assert_eq!(events[0].timestamp, "1970-01-01T00:00:01.000Z");
            assert_eq!(events[0].r#type, "run_started");
            assert!(!events[0].terminal);
            assert_eq!(Value::Object(events[0].payload.clone()), json!({"chatId": "chat-1", "origin": "renderer"}));
            assert_eq!(summary.state, HostRunState::Working);
            assert_eq!(summary.chat_id, "chat-1");
            assert_eq!(summary.origin, HostRunOrigin::Renderer);
        }
        other => panic!("expected events, got {other:?}"),
    }
    let ch = h.changes.lock().unwrap();
    assert_eq!(ch.len(), 1);
    assert!(!ch[0].1);
    assert_eq!(ch[0].0.run_id, "run-1");
}

/// ts: unread deltas fold into one event without announcing a change
#[test]
fn unread_deltas_fold_into_one_event_without_announcing_a_change() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    for delta in ["Hel", "lo", " there"] {
        h.registry.publish("run-1", "chat:delta", &json!({"delta": delta}));
    }
    let read = h.registry.read("run-1", 1.0, None, false).unwrap();
    match read {
        HostRunRead::Events { events, summary, .. } => {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].sequence, 2.0);
            assert_eq!(events[0].r#type, "text_delta");
            assert_eq!(events[0].payload.get("text").and_then(Value::as_str), Some("Hello there"));
            assert_eq!(summary.last_sequence, 2.0);
        }
        other => panic!("expected events, got {other:?}"),
    }
    assert_eq!(h.changes.lock().unwrap().len(), 1);
}

/// ts: a delta read by an observer is final, so later text takes the next sequence
#[test]
fn a_delta_read_by_an_observer_is_final_so_later_text_takes_the_next_sequence() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    h.registry.publish("run-1", "chat:delta", &json!({"delta": "Hel"}));
    h.registry.publish("run-1", "chat:delta", &json!({"delta": "lo"}));
    let seen = events(h.registry.read("run-1", 1.0, None, false).unwrap());
    h.registry.publish("run-1", "chat:delta", &json!({"delta": " the"}));
    h.registry.publish("run-1", "chat:delta", &json!({"delta": "re"}));
    let next = events(h.registry.read("run-1", seen.last().unwrap().sequence, None, false).unwrap());

    assert_eq!(seen.len(), 1);
    assert_eq!((seen[0].sequence, seen[0].payload.get("text").and_then(Value::as_str)), (2.0, Some("Hello")));
    assert_eq!(next.len(), 1);
    assert_eq!((next[0].sequence, next[0].payload.get("text").and_then(Value::as_str)), (3.0, Some(" there")));
    let full: String = events(h.registry.read("run-1", 1.0, None, false).unwrap())
        .into_iter()
        .filter_map(|e| e.payload.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(full, "Hello there");
}

/// ts: folding keeps deltas ordered around other events and closes after its window
#[test]
fn folding_keeps_deltas_ordered_around_other_events_and_closes_after_its_window() {
    let h = harness(|o| o.delta_coalesce_ms = 250.0);
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    h.registry.publish("run-1", "chat:delta", &json!({"delta": "a"}));
    h.registry.publish("run-1", "chat:delta", &json!({"delta": "b"}));
    h.registry.publish("run-1", "chat:reasoning-delta", &json!({"delta": "think"}));
    h.registry.publish("run-1", "chat:reasoning-delta", &json!({"delta": "ing"}));
    h.registry.publish("run-1", "chat:delta", &json!({"delta": "c"}));
    h.registry.publish("run-1", "chat:tool", &json!({"phase": "call", "toolName": "read_file"}));
    h.registry.publish("run-1", "chat:delta", &json!({"delta": "d"}));
    h.registry.publish("run-1", "chat:approval", &approval("approval-1"));
    h.registry.publish("run-1", "chat:delta", &json!({"delta": "e"}));
    *h.clock.lock().unwrap() += 249.0;
    h.registry.publish("run-1", "chat:delta", &json!({"delta": "f"}));
    *h.clock.lock().unwrap() += 1.0;
    h.registry.publish("run-1", "chat:delta", &json!({"delta": "g"}));
    h.registry.publish("run-1", "chat:done", &json!({}));

    let labels: Vec<String> = events(h.registry.read("run-1", 1.0, None, false).unwrap())
        .into_iter()
        .map(|e| match e.payload.get("text").and_then(Value::as_str) {
            Some(t) => format!("{}:{t}", e.r#type),
            None => e.r#type,
        })
        .collect();
    assert_eq!(
        labels,
        vec![
            "text_delta:ab",
            "reasoning_delta:thinking",
            "text_delta:c",
            "tool_started",
            "text_delta:d",
            "approval_required",
            "text_delta:ef",
            "text_delta:g",
            "done",
        ]
    );
}

/// ts: a folded delta stays within the text bound and a frame mobile clients accept
#[test]
fn a_folded_delta_stays_within_the_text_bound_and_a_frame_mobile_clients_accept() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let chunk = "x".repeat(150_000);
    h.registry.publish("run-1", "chat:delta", &json!({"delta": chunk}));
    h.registry.publish("run-1", "chat:delta", &json!({"delta": chunk}));
    let escaped = "\u{0001}".repeat(20_000);
    for _ in 0..5 {
        h.registry.publish("run-1", "chat:delta", &json!({"delta": escaped}));
    }
    let texts = events(h.registry.read("run-1", 1.0, None, false).unwrap());
    assert_eq!(texts[0].payload.get("text").unwrap().as_str().unwrap().len(), 150_000);
    assert_eq!(texts[1].payload.get("text").unwrap().as_str().unwrap().len(), 150_000);
    let rest: String = texts[2..].iter().map(|e| e.payload.get("text").unwrap().as_str().unwrap()).collect();
    assert_eq!(rest, escaped.repeat(5));
    assert!(texts.len() > 3);
    for ev in &texts {
        assert!(aiden_json::to_string(&ev.to_value()).len() <= 1_048_576);
    }
}

/// ts: a late observer replays a long answer instead of needing a snapshot
#[test]
fn a_late_observer_replays_a_long_answer_instead_of_needing_a_snapshot() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    for _ in 0..10_000 {
        *h.clock.lock().unwrap() += 5.0;
        h.registry.publish("run-1", "chat:delta", &json!({"delta": "t "}));
    }
    h.registry.publish("run-1", "chat:done", &json!({}));
    let replayed = events(h.registry.read("run-1", 0.0, None, false).unwrap());
    assert!(replayed.len() < 400);
    let text: String = replayed
        .iter()
        .filter(|e| e.r#type == "text_delta")
        .map(|e| e.payload.get("text").unwrap().as_str().unwrap())
        .collect();
    assert_eq!(text, "t ".repeat(10_000));
    assert_eq!(replayed.last().unwrap().r#type, "done");
}

/// ts: a run needs approval until its last pending approval resolves
#[test]
fn a_run_needs_approval_until_its_last_pending_approval_resolves() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Remote);
    h.registry.publish("run-1", "chat:approval", &approval("approval-1"));
    h.registry.publish("run-1", "chat:approval", &approval("approval-2"));
    h.registry.publish("run-1", "chat:delta", &json!({"delta": "still streaming"}));

    let s = h.registry.summary("run-1").unwrap();
    assert_eq!(s.state, HostRunState::NeedsApproval);
    assert_eq!(s.pending_approval_ids, vec!["approval-1", "approval-2"]);

    h.registry.resolve_attention("approval-1", None);
    let s = h.registry.summary("run-1").unwrap();
    assert_eq!(s.state, HostRunState::NeedsApproval);
    assert_eq!(s.pending_approval_ids, vec!["approval-2"]);

    h.registry.resolve_attention("approval-2", None);
    let s = h.registry.summary("run-1").unwrap();
    assert_eq!(s.state, HostRunState::Working);
    assert!(s.pending_approval_ids.is_empty());

    let journal = events(h.registry.read("run-1", 1.0, None, false).unwrap());
    let types: Vec<&str> = journal.iter().map(|e| e.r#type.as_str()).collect();
    assert_eq!(
        types,
        vec!["approval_required", "approval_required", "text_delta", "approval_resolved", "approval_resolved"]
    );
    assert_eq!(
        Value::Object(journal[0].payload.clone()),
        json!({"approvalId": "approval-1", "summary": "Run npm test", "toolCallId": "call-a", "toolName": "run_command"})
    );
    assert_eq!(Value::Object(journal[4].payload.clone()), json!({"approvalId": "approval-2"}));
    assert_eq!(h.changes.lock().unwrap().len(), 5);
}

/// ts: a pending approval outranks a pending question, which then needs input
#[test]
fn a_pending_approval_outranks_a_pending_question_which_then_needs_input() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    h.registry.publish("run-1", "chat:questionnaire", &questionnaire("prompt-1", "run-1"));
    h.registry.publish("run-1", "chat:approval", &approval("approval-1"));

    let s = h.registry.summary("run-1").unwrap();
    assert_eq!(s.state, HostRunState::NeedsApproval);
    assert_eq!(s.pending_question_ids, vec!["prompt-1"]);

    h.registry.resolve_attention("approval-1", None);
    let s = h.registry.summary("run-1").unwrap();
    assert_eq!(s.state, HostRunState::NeedsInput);
    assert!(s.pending_approval_ids.is_empty());
    assert_eq!(s.pending_question_ids, vec!["prompt-1"]);

    h.registry.resolve_attention("prompt-1", None);
    assert_eq!(h.registry.summary("run-1").unwrap().state, HostRunState::Working);
    let journal = events(h.registry.read("run-1", 1.0, None, false).unwrap());
    assert_eq!(journal[0].payload.get("promptId").and_then(Value::as_str), Some("prompt-1"));
    assert_eq!(journal[0].payload.get("toolCallId").and_then(Value::as_str), Some("call-q"));
    assert_eq!(journal[0].payload.get("expiresAt").and_then(Value::as_str), Some("2026-10-02T12:00:00.000Z"));
    assert_eq!(Value::Object(journal.last().unwrap().payload.clone()), json!({"promptId": "prompt-1"}));
}

/// ts: chat:done ends the run, clears pending prompts and freezes the journal
#[test]
fn chat_done_ends_the_run_clears_pending_prompts_and_freezes_the_journal() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    h.registry.publish("run-1", "chat:approval", &approval("approval-1"));
    h.registry.publish(
        "run-1",
        "chat:done",
        &json!({"chat": {"messages": [{"id": "user-1", "role": "user"}, {"id": "assistant-1", "role": "assistant"}]}}),
    );
    let summary = h.registry.summary("run-1").unwrap();
    assert_eq!(summary.state, HostRunState::Done);
    assert!(summary.pending_approval_ids.is_empty());
    let outcome = events(h.registry.read("run-1", 0.0, None, false).unwrap()).pop().unwrap();
    assert_eq!(outcome.r#type, "done");
    assert!(outcome.terminal);
    assert_eq!(Value::Object(outcome.payload), json!({"messageId": "assistant-1"}));

    h.registry.publish("run-1", "chat:delta", &json!({"delta": "late"}));
    h.registry.publish("run-1", "chat:approval", &approval("approval-2"));
    h.registry.resolve_attention("approval-1", None);
    assert_eq!(h.registry.summary("run-1").unwrap().last_sequence, summary.last_sequence);
    assert_eq!(h.registry.summary("run-1").unwrap().state, HostRunState::Done);
}

/// ts: a cancelled chat:done ends the run as cancelled
#[test]
fn a_cancelled_chat_done_ends_the_run_as_cancelled() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    h.registry.publish("run-1", "chat:done", &json!({"cancelled": true}));
    assert_eq!(h.registry.summary("run-1").unwrap().state, HostRunState::Cancelled);
    let ev = events(h.registry.read("run-1", 1.0, None, false).unwrap()).remove(0);
    assert_eq!(ev.r#type, "cancelled");
    assert!(ev.terminal);
}

/// ts: settling a run without an outcome fails it exactly once
#[test]
fn settling_a_run_without_an_outcome_fails_it_exactly_once() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Headless);
    h.registry.publish("run-1", "chat:questionnaire", &questionnaire("prompt-1", "run-1"));
    h.registry.settle("run-1");
    h.registry.settle("run-1");

    let summary = h.registry.summary("run-1").unwrap();
    assert_eq!(summary.state, HostRunState::Failed);
    assert!(summary.pending_question_ids.is_empty());
    let journal = events(h.registry.read("run-1", 2.0, None, false).unwrap());
    assert_eq!(journal.len(), 1);
    assert_eq!(journal[0].r#type, "error");
    assert!(journal[0].terminal);
    assert_eq!(journal[0].payload.get("code").and_then(Value::as_str), Some("run_ended_without_outcome"));
    assert_eq!(h.changes.lock().unwrap().last().unwrap().0.state, HostRunState::Failed);

    h.registry.begin("run-2", "chat-1", HostRunOrigin::Headless);
    h.registry.publish("run-2", "chat:done", &json!({}));
    h.registry.settle("run-2");
    assert_eq!(h.registry.summary("run-2").unwrap().state, HostRunState::Done);
    assert_eq!(h.registry.summary("run-2").unwrap().last_sequence, 2.0);
}

/// ts: a cursor behind per-run retention must snapshot while a recent cursor replays
#[test]
fn a_cursor_behind_per_run_retention_must_snapshot_while_a_recent_cursor_replays() {
    let h = harness(|o| {
        o.max_events_per_run = 5;
        o.delta_coalesce_ms = 0.0;
    });
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    for i in 0..10 {
        h.registry.publish("run-1", "chat:delta", &json!({"delta": format!("d{i}")}));
    }
    let last_seq = h.registry.summary("run-1").unwrap().last_sequence;
    assert_eq!(last_seq, 11.0);

    match h.registry.read("run-1", 0.0, None, false).unwrap() {
        HostRunRead::SnapshotRequired { epoch, summary, .. } => {
            assert_eq!(epoch, "epoch-test");
            assert_eq!(summary.last_sequence, 11.0);
        }
        other => panic!("expected SnapshotRequired, got {other:?}"),
    }
    let recent: Vec<f64> = events(h.registry.read("run-1", last_seq - 2.0, None, false).unwrap())
        .into_iter()
        .map(|e| e.sequence)
        .collect();
    assert_eq!(recent, vec![10.0, 11.0]);
    let all_retained: Vec<f64> =
        events(h.registry.read("run-1", 6.0, None, false).unwrap()).into_iter().map(|e| e.sequence).collect();
    assert_eq!(all_retained, vec![7.0, 8.0, 9.0, 10.0, 11.0]);
}

/// ts: read rejects an unknown run or a cursor ahead of the journal
#[test]
fn read_rejects_an_unknown_run_or_a_cursor_ahead_of_the_journal() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    assert!(h.registry.read("run-1", 2.0, None, false).is_err());
    assert!(h.registry.read("missing", 0.0, None, false).is_err());
    assert!(events(h.registry.read("run-1", 1.0, None, false).unwrap()).is_empty());
}

/// ts: terminal runs past retention are pruned lazily and their observers woken
#[test]
fn terminal_runs_past_retention_are_pruned_lazily_and_their_observers_woken() {
    let h = harness(|o| o.terminal_retention_ms = 60_000.0);
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let wakes = Arc::new(AtomicU64::new(0));
    let w = Arc::clone(&wakes);
    let _unsub = h.registry.subscribe(
        "run-1",
        Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        }),
    );
    h.registry.publish("run-1", "chat:done", &json!({}));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    *h.clock.lock().unwrap() += 60_000.0;
    assert_eq!(h.registry.list().iter().map(|r| r.run_id.as_str()).collect::<Vec<_>>(), vec!["run-1"]);

    *h.clock.lock().unwrap() += 1.0;
    assert!(h.registry.list().is_empty());
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    assert!(h.registry.summary("run-1").is_none());
    assert!(h.registry.read("run-1", 0.0, None, false).is_err());
    let ch = h.changes.lock().unwrap();
    let (summary, removed) = ch.last().unwrap();
    assert!(*removed);
    assert_eq!(summary.run_id, "run-1");
    assert_eq!(summary.state, HostRunState::Done);
}

/// ts: the total byte budget evicts terminal runs before trimming live ones
#[test]
fn the_total_byte_budget_evicts_terminal_runs_before_trimming_live_ones() {
    let h = harness(|o| {
        o.max_total_event_bytes = 4_000;
        o.delta_coalesce_ms = 0.0;
    });
    let kb = "x".repeat(1_000);
    h.registry.begin("finished", "chat-1", HostRunOrigin::Renderer);
    h.registry.publish("finished", "chat:delta", &json!({"delta": kb}));
    h.registry.publish("finished", "chat:done", &json!({}));
    h.registry.begin("live", "chat-2", HostRunOrigin::Remote);
    h.registry.publish("live", "chat:delta", &json!({"delta": kb}));
    h.registry.publish("live", "chat:delta", &json!({"delta": kb}));
    assert_eq!(h.registry.list().iter().map(|r| r.run_id.as_str()).collect::<Vec<_>>(), vec!["finished", "live"]);

    h.registry.publish("live", "chat:delta", &json!({"delta": kb}));
    assert_eq!(h.registry.list().iter().map(|r| r.run_id.as_str()).collect::<Vec<_>>(), vec!["live"]);
    let removed_ids: Vec<String> =
        h.changes.lock().unwrap().iter().filter(|(_, rem)| *rem).map(|(s, _)| s.run_id.clone()).collect();
    assert_eq!(removed_ids, vec!["finished"]);
    assert_eq!(events(h.registry.read("live", 0.0, None, false).unwrap()).len(), 4);

    h.registry.publish("live", "chat:delta", &json!({"delta": kb}));
    assert!(matches!(h.registry.read("live", 0.0, None, false).unwrap(), HostRunRead::SnapshotRequired { .. }));
    assert_eq!(
        events(h.registry.read("live", 4.0, None, false).unwrap()).into_iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![5.0]
    );
}

/// ts: the run cap evicts the oldest terminal run, then the oldest-updated live run
#[test]
fn the_run_cap_evicts_the_oldest_terminal_run_then_the_oldest_updated_live_run() {
    let h = harness(|o| o.max_runs = 2);
    h.registry.begin("a", "chat-1", HostRunOrigin::Renderer);
    *h.clock.lock().unwrap() += 1.0;
    h.registry.begin("b", "chat-1", HostRunOrigin::Renderer);
    *h.clock.lock().unwrap() += 1.0;
    h.registry.publish("b", "chat:done", &json!({}));
    *h.clock.lock().unwrap() += 1.0;
    h.registry.begin("c", "chat-1", HostRunOrigin::Renderer);
    assert_eq!(h.registry.list().iter().map(|r| r.run_id.as_str()).collect::<Vec<_>>(), vec!["a", "c"]);

    *h.clock.lock().unwrap() += 1.0;
    h.registry.publish("a", "chat:delta", &json!({"delta": "keep a fresh"}));
    *h.clock.lock().unwrap() += 1.0;
    h.registry.begin("d", "chat-1", HostRunOrigin::Renderer);
    assert_eq!(h.registry.list().iter().map(|r| r.run_id.as_str()).collect::<Vec<_>>(), vec!["a", "d"]);
    let removed_ids: Vec<String> =
        h.changes.lock().unwrap().iter().filter(|(_, rem)| *rem).map(|(s, _)| s.run_id.clone()).collect();
    assert_eq!(removed_ids, vec!["b", "c"]);
}

/// ts: currentRunForChat returns the chat's newest retained run
#[test]
fn current_run_for_chat_returns_the_chats_newest_retained_run() {
    let h = harness(|_| {});
    h.registry.begin("run-b", "chat-1", HostRunOrigin::Renderer);
    h.registry.begin("run-a", "chat-1", HostRunOrigin::Renderer);
    assert_eq!(h.registry.current_run_for_chat("chat-1").unwrap().run_id, "run-b");

    *h.clock.lock().unwrap() += 1.0;
    h.registry.begin("run-0", "chat-1", HostRunOrigin::Remote);
    h.registry.begin("run-z", "chat-2", HostRunOrigin::Remote);
    assert_eq!(h.registry.current_run_for_chat("chat-1").unwrap().run_id, "run-0");
    assert!(h.registry.current_run_for_chat("chat-3").is_none());
}

/// ts: malformed or oversized payloads never throw
#[test]
fn malformed_or_oversized_payloads_never_throw() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let channels = [
        "chat:delta",
        "chat:reasoning-delta",
        "chat:status",
        "chat:tool",
        "chat:timeline",
        "chat:approval",
        "chat:questionnaire",
        "remote:changed",
    ];
    let malformed = [Value::Null, json!([]), json!(["a"]), json!(42), json!("text"), json!({"details": 1})];
    for ch in channels {
        for p in &malformed {
            h.registry.publish("run-1", ch, p);
        }
    }
    h.registry.publish("missing", "chat:delta", &json!({"delta": "x"}));
    assert!(h.registry.summary("run-1").unwrap().pending_approval_ids.is_empty());
    assert!(h.registry.summary("run-1").unwrap().pending_question_ids.is_empty());

    h.registry.publish("run-1", "chat:approval", &json!({"approvalId": "a".repeat(129), "summary": "too long id"}));
    h.registry.publish(
        "run-1",
        "chat:approval",
        &json!({
            "approvalId": "approval-1",
            "summary": "s".repeat(10_000),
            "toolName": "t".repeat(500),
            "toolCallId": "c".repeat(500),
            "details": {"kind": "scheduled-task"}
        }),
    );
    let summary = h.registry.summary("run-1").unwrap();
    assert_eq!(summary.pending_approval_ids, vec!["approval-1"]);
    let required = events(h.registry.read("run-1", summary.last_sequence - 1.0, None, false).unwrap()).remove(0);
    assert_eq!(required.payload.get("summary").unwrap().as_str().unwrap().len(), 2_000);
    assert_eq!(required.payload.get("toolName").unwrap().as_str().unwrap().len(), 120);
    assert_eq!(required.payload.get("toolCallId").unwrap().as_str().unwrap().len(), 128);
    assert!(!required.payload.contains_key("details"));

    let mut empty_q = questionnaire("prompt-1", "run-1");
    empty_q.as_object_mut().unwrap().insert("questions", json!([]));
    h.registry.publish("run-1", "chat:questionnaire", &empty_q);
    assert!(h.registry.summary("run-1").unwrap().pending_question_ids.is_empty());
}

/// ts: approval scopes and details are copied into the journal
#[test]
fn approval_scopes_and_details_are_copied_into_the_journal() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let mut details = schedule_details("Summarize inbox changes.");
    let mut ap = approval("approval-1");
    ap.as_object_mut().unwrap().insert("scopes", json!(["chat", "bogus", "once"]));
    ap.as_object_mut().unwrap().insert("details", details.clone());
    h.registry.publish("run-1", "chat:approval", &ap);
    details.as_object_mut().unwrap().insert("mcpServerNames", json!(["Mutated after publish"]));

    let payload = events(h.registry.read("run-1", 1.0, None, false).unwrap()).remove(0).payload;
    assert_eq!(payload.get("scopes"), Some(&json!(["chat", "once"])));
    assert_eq!(payload.get("details"), Some(&schedule_details("Summarize inbox changes.")));
}

/// ts: observers never see approval detail fields outside the declared shape
#[test]
fn observers_never_see_approval_detail_fields_outside_the_declared_shape() {
    let h = harness(|_| {});
    let registry = Arc::new(h.registry);
    registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let woken: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let observer = Arc::downgrade(&registry);
    let sink = Arc::clone(&woken);
    let _unsub = registry.subscribe(
        "run-1",
        Arc::new(move || {
            if let Some(registry) = observer.upgrade() {
                let view = registry.read("run-1", 0.0, None, false).unwrap();
                // Debug renders every field of the read (events, payloads, summary): the JSON.stringify analogue.
                sink.lock().unwrap().push(format!("{view:?}"));
            }
        }),
    );
    let secret = "classifier-secret-7f3a";
    let mut known_details = schedule_details("Summarize inbox changes.");
    known_details.as_object_mut().unwrap().insert("state", json!({"classifier": secret}));
    let mut ap_known = approval("approval-known");
    ap_known.as_object_mut().unwrap().insert("details", known_details);
    registry.publish("run-1", "chat:approval", &ap_known);

    let mut ap_unknown = approval("approval-unknown");
    ap_unknown
        .as_object_mut()
        .unwrap()
        .insert("details", json!({"kind": "permission-classifier", "state": {"classifier": secret}}));
    registry.publish("run-1", "chat:approval", &ap_unknown);

    let evs = events(registry.read("run-1", 1.0, None, false).unwrap());
    assert_eq!(evs[0].payload.get("details"), Some(&schedule_details("Summarize inbox changes.")));
    assert!(!evs[1].payload.contains_key("details"));
    assert_eq!(evs[1].payload.get("detailsOmitted"), Some(&Value::Bool(true)));
    let woken = woken.lock().unwrap().clone();
    assert_eq!(woken.len(), 2);
    let latest = format!("{:?}", registry.read("run-1", 0.0, None, false).unwrap());
    for view in woken.iter().chain(std::iter::once(&latest)) {
        assert!(!view.contains(secret));
    }
}

/// ts: an oversized approval detail cannot push retained events past the byte budgets
#[test]
fn an_oversized_approval_detail_cannot_push_retained_events_past_the_byte_budgets() {
    let h = harness(|o| {
        o.max_event_bytes_per_run = 32 * 1_024;
        o.max_total_event_bytes = 64 * 1_024;
    });
    let details = schedule_details(&"p".repeat(30 * 1_024));
    for run_id in ["run-1", "run-2", "run-3", "run-4"] {
        h.registry.begin(run_id, &format!("chat-{run_id}"), HostRunOrigin::Renderer);
        let mut ap = approval(&format!("approval-{run_id}"));
        ap.as_object_mut().unwrap().insert("details", details.clone());
        h.registry.publish(run_id, "chat:approval", &ap);
    }
    let mut retained_bytes = 0usize;
    for run_id in ["run-1", "run-2", "run-3", "run-4"] {
        let s = h.registry.summary(run_id).unwrap();
        assert_eq!(s.state, HostRunState::NeedsApproval);
        assert_eq!(s.pending_approval_ids, vec![format!("approval-{run_id}")]);
        let retained = events(h.registry.read(run_id, 0.0, None, false).unwrap());
        let req = retained.last().unwrap();
        assert_eq!(req.r#type, "approval_required");
        assert_eq!(req.payload.get("approvalId").and_then(Value::as_str), Some(format!("approval-{run_id}").as_str()));
        assert!(!req.payload.contains_key("details"));
        assert_eq!(req.payload.get("detailsOmitted"), Some(&Value::Bool(true)));
        for ev in &retained {
            retained_bytes += aiden_json::to_string(&ev.to_value()).len();
        }
    }
    assert!(retained_bytes <= 64 * 1_024, "retained {retained_bytes} bytes");
}

/// ts: approval details are counted with the rest of the prompt against the allowance
#[test]
fn approval_details_are_counted_with_the_rest_of_the_prompt_against_the_allowance() {
    let details = schedule_details(&"p".repeat(2_500));
    let published = |summary: &str| {
        let h = harness(|o| {
            o.max_event_bytes_per_run = 8 * 1_024;
            o.max_runs = 1;
        });
        h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
        let mut ap = approval("approval-1");
        ap.as_object_mut().unwrap().insert("summary", summary.into());
        ap.as_object_mut().unwrap().insert("details", details.clone());
        h.registry.publish("run-1", "chat:approval", &ap);
        events(h.registry.read("run-1", 0.0, None, false).unwrap()).pop().unwrap().payload
    };
    assert_eq!(published("Run npm test").get("details"), Some(&details));
    let crowded = published(&"s".repeat(2_000));
    assert!(!crowded.contains_key("details"));
    assert_eq!(crowded.get("detailsOmitted"), Some(&Value::Bool(true)));
    assert_eq!(crowded.get("summary").and_then(Value::as_str), Some("s".repeat(2_000).as_str()));
}

/// ts: returned events and summaries are copies
#[test]
fn returned_events_and_summaries_are_copies() {
    let h = harness(|_| {});
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    h.registry.publish("run-1", "chat:approval", &approval("approval-1"));

    let mut first = events(h.registry.read("run-1", 0.0, None, false).unwrap());
    first[0].payload.insert("chatId", "tampered".into());
    first[1].r#type = "tampered".to_owned();
    let mut s = h.registry.summary("run-1").unwrap();
    s.pending_approval_ids.push("tampered".to_owned());

    let again = events(h.registry.read("run-1", 0.0, None, false).unwrap());
    assert_eq!(again[0].payload.get("chatId").and_then(Value::as_str), Some("chat-1"));
    assert_eq!(again[1].r#type, "approval_required");
    assert_eq!(h.registry.summary("run-1").unwrap().pending_approval_ids, vec!["approval-1"]);
}

/// ts: each registry has its own epoch unless one is supplied
#[test]
fn each_registry_has_its_own_epoch_unless_one_is_supplied() {
    let first = HostRunRegistry::new(HostRunOptions::new(Arc::new(|| 0.0)));
    let second = HostRunRegistry::new(HostRunOptions::new(Arc::new(|| 0.0)));
    assert_ne!(first.epoch(), second.epoch());
    assert!(!first.epoch().is_empty());
    let mut opts = HostRunOptions::new(Arc::new(|| 0.0));
    opts.epoch = Some("fixed".to_owned());
    assert_eq!(HostRunRegistry::new(opts).epoch(), "fixed");
}

/// ts: subscribers are woken per append until they unsubscribe, and faulty observers are contained
#[test]
fn subscribers_are_woken_per_append_until_they_unsubscribe_and_faulty_observers_are_contained() {
    let h = harness(|_| {});
    let _ = h.registry.on_change(Arc::new(|_, _| panic!("listener fault")));
    h.registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    let registry = Arc::new(h.registry);
    let seen = Arc::new(Mutex::new(Vec::<f64>::new()));
    let _faulty = registry.subscribe("run-1", Arc::new(|| panic!("wake fault")));
    let reg_cb = Arc::clone(&registry);
    let seen_cb = Arc::clone(&seen);
    let unsub = registry.subscribe(
        "run-1",
        Arc::new(move || {
            seen_cb.lock().unwrap().push(reg_cb.summary("run-1").unwrap().last_sequence);
        }),
    );
    registry.publish("run-1", "chat:delta", &json!({"delta": "a"}));
    registry.publish("run-1", "chat:approval", &approval("approval-1"));
    unsub();
    registry.publish("run-1", "chat:delta", &json!({"delta": "b"}));

    assert_eq!(*seen.lock().unwrap(), vec![2.0, 3.0]);
    assert_eq!(registry.summary("run-1").unwrap().last_sequence, 4.0);
    assert_eq!(registry.summary("run-1").unwrap().state, HostRunState::NeedsApproval);
}
