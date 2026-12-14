//! port-of: main/services/host-runs.test.ts

use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_host::host_runs::{
    HostRunEvent, HostRunJournalSink, HostRunOptions, HostRunOrigin, HostRunOwner, HostRunPromptResolution,
    HostRunRead, HostRunRecorders, HostRunRegistry, HostRunState, host_run_origin_for,
};

fn load_host_runs() -> (HostRunRecorders, Arc<Mutex<Vec<(&'static str, String, String)>>>) {
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let w = Arc::clone(&warnings);
    let recorders = HostRunRecorders::new(Arc::new(move |scope, msg, err| {
        w.lock().unwrap().push((scope, msg, err));
    }));
    (recorders, warnings)
}

fn event_types(registry: &HostRunRegistry, run_id: &str) -> Vec<String> {
    match registry.read(run_id, 0.0, None, false).unwrap() {
        HostRunRead::Events { events, .. } => events.into_iter().map(|e: HostRunEvent| e.r#type).collect(),
        other => panic!("expected events, got {other:?}"),
    }
}

/// ts: hostRunOriginFor separates paired devices, renderer windows and headless owners
#[test]
fn host_run_origin_for_separates_paired_devices_renderer_windows_and_headless_owners() {
    assert_eq!(host_run_origin_for(HostRunOwner { kind: Some("remote"), id: 0 }), HostRunOrigin::Remote);
    assert_eq!(host_run_origin_for(HostRunOwner { kind: None, id: 7 }), HostRunOrigin::Renderer);
    assert_eq!(host_run_origin_for(HostRunOwner { kind: None, id: 0 }), HostRunOrigin::Headless);
}

/// ts: the recorders journal a renderer run from begin through settle
#[test]
fn the_recorders_journal_a_renderer_run_from_begin_through_settle() {
    let (host_runs, warnings) = load_host_runs();
    let now = Arc::new(Mutex::new(1_000.0));
    let clock = Arc::clone(&now);
    let registry = HostRunRegistry::new(HostRunOptions::new(Arc::new(move || *clock.lock().unwrap())));
    let owner = HostRunOwner { kind: None, id: 3 };

    host_runs.record_run_begin(&registry, "stream-1", "chat-1", owner);
    let s = registry.summary("stream-1").unwrap();
    assert_eq!(s.origin, HostRunOrigin::Renderer);
    assert_eq!(s.state, HostRunState::Working);
    assert_eq!(registry.current_run_for_chat("chat-1").unwrap().run_id, "stream-1");

    *now.lock().unwrap() += 10.0;
    host_runs.record_run_notification(
        &registry,
        "stream-1",
        "chat:delta",
        &json!({"streamId": "stream-1", "delta": "Hi"}),
    );
    host_runs.record_run_notification(
        &registry,
        "stream-1",
        "chat:approval",
        &json!({
            "approvalId": "approval-1",
            "streamId": "stream-1",
            "summary": "Run the tests",
            "toolCallId": "call-1",
            "toolName": "run_command"
        }),
    );
    assert_eq!(registry.summary("stream-1").unwrap().state, HostRunState::NeedsApproval);
    assert_eq!(registry.summary("stream-1").unwrap().pending_approval_ids, vec!["approval-1"]);

    host_runs.record_run_attention_resolved(&registry, "approval-1", None);
    assert_eq!(registry.summary("stream-1").unwrap().state, HostRunState::Working);
    assert!(registry.summary("stream-1").unwrap().pending_approval_ids.is_empty());

    host_runs.record_run_notification(
        &registry,
        "stream-1",
        "chat:done",
        &json!({"streamId": "stream-1", "content": "Hi"}),
    );
    let before_settle = registry.summary("stream-1").unwrap().last_sequence;
    host_runs.record_run_settled(&registry, "stream-1");

    let summary = registry.summary("stream-1").unwrap();
    assert_eq!(summary.state, HostRunState::Done);
    assert_eq!(summary.last_sequence, before_settle);
    assert_eq!(
        event_types(&registry, "stream-1"),
        vec!["run_started", "text_delta", "approval_required", "approval_resolved", "done"]
    );
    assert!(warnings.lock().unwrap().is_empty());
}

/// ts: settling a run that never reported an outcome ends it failed
#[test]
fn settling_a_run_that_never_reported_an_outcome_ends_it_failed() {
    let (host_runs, _) = load_host_runs();
    let registry = HostRunRegistry::new(HostRunOptions::new(Arc::new(|| 1_000.0)));

    host_runs.record_run_begin(&registry, "stream-2", "chat-2", HostRunOwner { kind: Some("remote"), id: 0 });
    host_runs.record_run_settled(&registry, "stream-2");

    let summary = registry.summary("stream-2").unwrap();
    assert_eq!(summary.origin, HostRunOrigin::Remote);
    assert_eq!(summary.state, HostRunState::Failed);
    let read = registry.read("stream-2", 1.0, None, false).unwrap();
    match read {
        HostRunRead::Events { events, .. } => {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].r#type, "error");
            assert!(events[0].terminal);
            assert_eq!(events[0].payload.get("code").and_then(Value::as_str), Some("run_ended_without_outcome"));
        }
        other => panic!("expected events, got {other:?}"),
    }
}

struct BrokenJournal;

impl HostRunJournalSink for BrokenJournal {
    fn begin(&self, _: &str, _: &str, _: HostRunOrigin) {
        panic!("journal fault");
    }
    fn publish(&self, _: &str, _: &str, _: &Value) {
        panic!("journal fault");
    }
    fn resolve_attention(&self, _: &str, _: Option<HostRunPromptResolution>) {
        panic!("journal fault");
    }
    fn settle(&self, _: &str) {
        panic!("journal fault");
    }
}

/// ts: a faulty journal is logged and never thrown into the generation
#[test]
fn a_faulty_journal_is_logged_and_never_thrown_into_the_generation() {
    let (host_runs, warnings) = load_host_runs();
    let broken = BrokenJournal;

    host_runs.record_run_begin(&broken, "stream-3", "chat-3", HostRunOwner { kind: None, id: 0 });
    host_runs.record_run_notification(&broken, "stream-3", "chat:delta", &json!({"delta": "x"}));
    host_runs.record_run_attention_resolved(&broken, "approval-3", None);
    host_runs.record_run_settled(&broken, "stream-3");

    let list = warnings.lock().unwrap();
    assert_eq!(list.len(), 4);
    for (scope, _, _) in list.iter() {
        assert_eq!(*scope, "remote");
    }
}
