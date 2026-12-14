//! port-of: renderer/lib/subagent-view-state.test.ts
use aiden_subagents::wire::{SubagentRole, SubagentRunSnapshot, parse_subagent_run_snapshot};
use aiden_transcript_core::subagent_view::{
    SubagentRunView, SubagentViewState, format_subagent_elapsed, snapshot_fields,
};
use aiden_transcript_core::subagent_view_state::{
    SubagentReferenceMessage, SubagentRunPresentation, SubagentRunPresentationState, SubagentRunViewCounts,
    SubagentRunViewSource, SubagentSnapshotArg, SubagentSnapshotOwner, ValidatedSubagentSnapshot,
    build_subagent_run_views_from_references, capture_subagent_detail_request, derive_subagent_run_presentation,
    format_subagent_elapsed_f64, is_subagent_run_view_handoff_pending, is_subagent_run_view_save_delayed,
    is_subagent_run_view_stale, is_subagent_selection_valid, merge_subagent_history_snapshot, merge_subagent_snapshot,
    merge_subagent_snapshots, reconcile_subagent_persistence_handoff, resolve_subagent_detail_result,
    resolve_subagent_selection, split_subagent_run_views, subagent_elapsed_label, subagent_status_label,
    subagent_view_snapshot_validations, summarize_subagent_run_views, v1_projection,
};
use serde_json::{Value, json};

fn with(mut base: Value, overrides: Value) -> Value {
    for (k, v) in overrides.as_object().expect("object") {
        if v.is_null() {
            base.as_object_mut().unwrap().remove(k);
        } else {
            base[k] = v.clone();
        }
    }
    base
}

fn snapshot(overrides: Value) -> Value {
    with(
        json!({
            "version": 1, "runId": "run-1", "groupId": "generation-1:group-1", "generationId": "generation-1",
            "childId": "child-1", "chatId": "chat-1", "workspaceId": "workspace-1", "revision": 1, "role": "reviewer",
            "label": "Review", "taskPreview": "Review the implementation.", "state": "completed", "startedAt": 1_000,
            "updatedAt": 3_000, "finishedAt": 3_000, "modelId": "model-1", "turns": 2, "tools": 1, "tokens": 100,
            "warnings": [],
        }),
        overrides,
    )
}

fn v2_terminal(state: &str) -> Value {
    let v1_state = match state {
        "stopped" => "interrupted",
        "unknown" => "failed",
        other => other,
    };
    let base = snapshot(json!({
        "runId": format!("run-v2-{state}"), "childId": format!("child-v2-{state}"), "state": v1_state,
        "updatedAt": 3_000, "finishedAt": 3_000,
    }));
    with(
        base,
        json!({ "version": 2, "state": state, "depth": 1, "execution": "foreground", "context": "fresh", "authorityRevision": 1 }),
    )
}

fn legacy_reference(run_ids: &[&str]) -> Value {
    json!({
        "version": 1, "generationId": "generation-1", "runIds": run_ids, "total": run_ids.len(),
        "completed": run_ids.len(), "failed": 0, "timedOut": 0, "interrupted": 0,
    })
}

fn enriched_reference() -> Value {
    json!({
        "version": 1, "generationId": "generation-1", "runIds": ["run-1"],
        "items": [{ "runId": "run-1", "label": "Persisted review", "role": "reviewer", "state": "completed" }],
        "total": 1, "completed": 1, "failed": 0, "timedOut": 0, "interrupted": 0,
    })
}

fn terminal_reference(value: &Value) -> Value {
    assert!(value.get("finishedAt").is_some());
    let state = value["state"].as_str().unwrap();
    assert!(matches!(state, "completed" | "failed" | "timed_out" | "interrupted"));
    json!({
        "version": 1, "generationId": value["generationId"], "runIds": [value["runId"]],
        "items": [{ "runId": value["runId"], "label": value["label"], "role": value["role"], "state": state }],
        "total": 1,
        "completed": u8::from(state == "completed"), "failed": u8::from(state == "failed"),
        "timedOut": u8::from(state == "timed_out"), "interrupted": u8::from(state == "interrupted"),
    })
}

fn message(id: &str, created_at: f64, subagents: Value) -> SubagentReferenceMessage {
    SubagentReferenceMessage { id: id.into(), created_at, subagents: Some(subagents) }
}

fn raw(v: &Value) -> SubagentSnapshotArg<'_> {
    SubagentSnapshotArg::Raw(v)
}

fn owner() -> SubagentSnapshotOwner {
    SubagentSnapshotOwner::new("chat-1", Some("workspace-1"))
}

fn valid(v: &Value) -> ValidatedSubagentSnapshot {
    ValidatedSubagentSnapshot::parse(v).expect("valid snapshot")
}

fn views(chat: &str, messages: &[SubagentReferenceMessage], snaps: &[Value], ws: Option<&str>) -> Vec<SubagentRunView> {
    build_subagent_run_views_from_references(chat, messages, snaps.iter().map(raw), ws)
}

fn views_v(
    chat: &str,
    messages: &[SubagentReferenceMessage],
    snaps: &[ValidatedSubagentSnapshot],
    ws: Option<&str>,
) -> Vec<SubagentRunView> {
    build_subagent_run_views_from_references(chat, messages, snaps.iter().map(SubagentSnapshotArg::Validated), ws)
}

fn revision(s: &SubagentRunSnapshot) -> u64 {
    snapshot_fields(s).revision
}

fn presentation(state: SubagentRunPresentationState, label: &str) -> SubagentRunPresentation {
    SubagentRunPresentation { state, label: label.into() }
}

fn present(
    view: &SubagentRunView,
    handoff: &[ValidatedSubagentSnapshot],
    now: f64,
    stale: f64,
) -> SubagentRunPresentation {
    derive_subagent_run_presentation(view.state, view.snapshot.as_ref(), handoff, now, stale)
}

/// ts: snapshot merging is revision-monotonic and bound to immutable ownership
#[test]
fn snapshot_merging_is_revision_monotonic_and_bound_to_immutable_ownership() {
    let current = snapshot(json!({ "state": "running", "finishedAt": null }));
    let canonical = merge_subagent_snapshot(None, raw(&current), None).unwrap();
    let merge = |incoming: Value| merge_subagent_snapshot(Some(raw(&current)), raw(&incoming), None);
    assert_eq!(merge(snapshot(json!({ "revision": 1, "label": "Replayed" }))), Some(canonical.clone()));
    assert_eq!(
        merge(snapshot(json!({ "revision": 2, "state": "running", "finishedAt": null }))).map(|s| revision(&s)),
        Some(2)
    );
    assert_eq!(
        merge(snapshot(json!({ "revision": 3, "groupId": "generation-1:replacement" }))),
        Some(canonical.clone())
    );
    assert_eq!(merge(snapshot(json!({ "revision": 3, "startedAt": 999 }))), Some(canonical));
    let o = owner();
    assert_eq!(merge_subagent_snapshot(None, raw(&snapshot(json!({ "chatId": "other-chat" }))), Some(&o)), None);
    assert_eq!(
        merge_subagent_snapshot(None, raw(&snapshot(json!({ "workspaceId": "other-workspace" }))), Some(&o)),
        None
    );
}

/// ts: snapshot merging rejects terminal revival, display drift, and backward progress
#[test]
fn snapshot_merging_rejects_terminal_revival_display_drift_and_backward_progress() {
    for terminal_state in ["stopped", "unknown"] {
        let terminal = v2_terminal(terminal_state);
        let running = with(
            terminal.clone(),
            json!({ "revision": 2, "state": "running", "updatedAt": 4_000, "finishedAt": null }),
        );
        let completed = with(
            terminal.clone(),
            json!({ "revision": 2, "state": "completed", "updatedAt": 4_000, "finishedAt": 4_000 }),
        );
        let canonical = valid(&terminal);
        assert_eq!(merge_subagent_snapshot(Some(raw(&terminal)), raw(&running), None), Some(canonical.clone()));
        assert_eq!(merge_subagent_snapshot(Some(raw(&terminal)), raw(&completed), None), Some(canonical));
    }

    let active = snapshot(json!({
        "revision": 2, "state": "running", "updatedAt": 2_000, "finishedAt": null, "turns": 2, "tools": 2, "tokens": 200,
        "milestones": ["reading", "searching"], "projectionNotices": ["task_truncated"],
    }));
    let canonical = merge_subagent_snapshot(None, raw(&active), None).unwrap();
    let next = with(
        active.clone(),
        json!({ "revision": 3, "updatedAt": 3_000, "turns": 3, "tools": 3, "tokens": 300, "milestones": ["reading", "searching", "composing"] }),
    );
    assert_eq!(merge_subagent_snapshot(Some(raw(&active)), raw(&next), None).map(|s| revision(&s)), Some(3));
    for drift in [
        json!({ "role": "planner" }),
        json!({ "label": "Rewritten label" }),
        json!({ "taskPreview": "Rewritten task" }),
        json!({ "modelId": "other-model" }),
    ] {
        let incoming = with(next.clone(), drift);
        assert_eq!(merge_subagent_snapshot(Some(raw(&active)), raw(&incoming), None), Some(canonical.clone()));
    }
    for regression in [
        json!({ "updatedAt": 1_999 }),
        json!({ "turns": 1 }),
        json!({ "tools": 1 }),
        json!({ "tokens": 199 }),
        json!({ "milestones": ["reading"] }),
        json!({ "milestones": ["searching", "reading", "composing"] }),
        json!({ "projectionNotices": null }),
        json!({ "state": "starting" }),
    ] {
        let incoming = with(next.clone(), regression.clone());
        assert_eq!(
            merge_subagent_snapshot(Some(raw(&active)), raw(&incoming), None),
            Some(canonical.clone()),
            "{regression}"
        );
    }
}

/// ts: a newer terminal snapshot atomically rejects stale history and its effects
#[test]
fn a_newer_terminal_snapshot_atomically_rejects_stale_history_and_its_effects() {
    let newer_terminal = valid(&snapshot(
        json!({ "revision": 3, "state": "failed", "updatedAt": 5_000, "finishedAt": 5_000, "error": "Current failure" }),
    ));
    let stale_history = snapshot(
        json!({ "revision": 2, "state": "completed", "updatedAt": 4_000, "finishedAt": 4_000, "terminalMarkdown": "Stale success" }),
    );
    let cached = valid(&snapshot(json!({ "runId": "cached-run", "childId": "cached-child", "revision": 1 })));
    let mut effects = vec!["accepted-current-effect"];
    let merged = merge_subagent_history_snapshot(
        std::slice::from_ref(&cached),
        &[],
        &[newer_terminal],
        raw(&stale_history),
        &owner(),
    );
    if merged.accepted {
        effects = vec!["stale-history-effect"];
    }
    assert!(!merged.accepted);
    assert_eq!(merged.loaded_snapshots, vec![cached]);
    assert_eq!(effects, vec!["accepted-current-effect"]);
}

/// ts: terminal detail remains continuous while live state hands off to persistence
#[test]
fn terminal_detail_remains_continuous_while_live_state_hands_off_to_persistence() {
    let o = owner();
    let terminal = snapshot(json!({ "revision": 7, "label": "Final review", "activity": "Writing a bounded report" }));
    let awaiting = reconcile_subagent_persistence_handoff(&[], &[], &[valid(&terminal)], std::iter::empty(), &[], &o);
    assert!(awaiting.live_snapshots.is_empty());
    assert!(awaiting.loaded_snapshots.is_empty());
    assert_eq!(awaiting.handoff_snapshots.first().map(|s| revision(s)), Some(7));
    let gap_view = views_v("chat-1", &[], &awaiting.handoff_snapshots, Some("workspace-1")).remove(0);
    assert_eq!(gap_view.run_id, "run-1");
    assert_eq!(gap_view.snapshot.as_ref().map(revision), Some(7));
    assert!(is_subagent_run_view_handoff_pending(gap_view.snapshot.as_ref(), &awaiting.handoff_snapshots));
    assert_eq!(
        present(&gap_view, &awaiting.handoff_snapshots, 4_000.0, 30_000.0),
        presentation(SubagentRunPresentationState::Saving, "Saving subagent result · child outcome: Done")
    );

    let messages = vec![message("message-1", 10.0, terminal_reference(&terminal))];
    let persisted = reconcile_subagent_persistence_handoff(
        &awaiting.loaded_snapshots,
        &awaiting.handoff_snapshots,
        &awaiting.live_snapshots,
        std::iter::empty(),
        &messages,
        &o,
    );
    assert!(persisted.handoff_snapshots.is_empty());
    assert_eq!(persisted.loaded_snapshots.first().map(|s| revision(s)), Some(7));
    let saved_view = views_v("chat-1", &messages, &persisted.loaded_snapshots, Some("workspace-1")).remove(0);
    assert_eq!(saved_view.reference_message_id.as_deref(), Some("message-1"));
    assert_eq!(saved_view.snapshot.as_ref().map(revision), Some(7));
    assert!(!is_subagent_run_view_handoff_pending(saved_view.snapshot.as_ref(), &persisted.handoff_snapshots));
    assert_eq!(
        present(&saved_view, &persisted.handoff_snapshots, 4_000.0, 30_000.0),
        presentation(SubagentRunPresentationState::Terminal, "Done")
    );
}

/// ts: V2 terminal handoff preserves outcome and bounds delayed saving
#[test]
fn v2_terminal_handoff_preserves_outcome_and_bounds_delayed_saving() {
    let o = owner();
    let delay = 30_000.0;
    let claims_saved = regex::Regex::new(r"(?iu)attached|saved successfully").unwrap();
    for (state, outcome) in [
        ("completed", "Done"),
        ("failed", "Failed"),
        ("timed_out", "Failed"),
        ("interrupted", "Stopped"),
        ("stopped", "Stopped"),
        ("unknown", "Stopped"),
    ] {
        let terminal = v2_terminal(state);
        let original = terminal.clone();
        let handoff =
            reconcile_subagent_persistence_handoff(&[], &[], &[valid(&terminal)], std::iter::empty(), &[], &o);
        let view = views_v("chat-1", &[], &handoff.handoff_snapshots, Some("workspace-1")).remove(0);
        assert_eq!(view.snapshot.as_ref().map(|s| snapshot_fields(s).version), Some(2));
        assert!(is_subagent_run_view_handoff_pending(view.snapshot.as_ref(), &handoff.handoff_snapshots));
        assert!(!is_subagent_run_view_save_delayed(view.snapshot.as_ref(), 32_999.0, delay));
        assert_eq!(
            present(&view, &handoff.handoff_snapshots, 32_999.0, delay),
            presentation(
                SubagentRunPresentationState::Saving,
                &format!("Saving subagent result · child outcome: {outcome}")
            )
        );
        assert!(is_subagent_run_view_save_delayed(view.snapshot.as_ref(), 33_000.0, delay));
        let delayed = present(&view, &handoff.handoff_snapshots, 33_000.0, delay);
        assert_eq!(
            delayed,
            presentation(
                SubagentRunPresentationState::SaveDelayed,
                &format!("Save delayed · child outcome: {outcome}")
            )
        );
        assert_eq!(
            present(&view, &handoff.handoff_snapshots, f64::MAX, delay).state,
            SubagentRunPresentationState::SaveDelayed
        );
        assert!(delayed.label.encode_utf16().count() < 96);
        assert!(!claims_saved.is_match(&delayed.label));
        assert_eq!(serde_json::to_value(view.snapshot.as_ref().unwrap()).unwrap(), original);
        assert_eq!(terminal, original);
    }

    for state in ["stopped", "unknown"] {
        let terminal = v2_terminal(state);
        let projected = v1_projection(&parse_subagent_run_snapshot(&terminal).unwrap()).unwrap();
        let projected_json = serde_json::to_value(&projected).unwrap();
        assert_eq!(projected_json["state"], if state == "stopped" { "interrupted" } else { "failed" });
        let awaiting =
            reconcile_subagent_persistence_handoff(&[], &[], &[valid(&terminal)], std::iter::empty(), &[], &o);
        let promoted = reconcile_subagent_persistence_handoff(
            &[],
            &awaiting.handoff_snapshots,
            &[],
            std::iter::empty(),
            &[message(&format!("message-{state}"), 10.0, terminal_reference(&projected_json))],
            &o,
        );
        assert!(promoted.handoff_snapshots.is_empty());
        let first = &promoted.loaded_snapshots[0];
        assert_eq!(snapshot_fields(first).version, 2);
        assert_eq!(serde_json::to_value(first.snapshot()).unwrap()["state"], state);
    }

    let completed = v2_terminal("completed");
    let awaiting = reconcile_subagent_persistence_handoff(&[], &[], &[valid(&completed)], std::iter::empty(), &[], &o);
    let matching = legacy_reference(&["run-v2-completed"]);
    let messages = vec![message("message-v2", 10.0, matching.clone())];
    let promoted = reconcile_subagent_persistence_handoff(
        &awaiting.loaded_snapshots,
        &awaiting.handoff_snapshots,
        &awaiting.live_snapshots,
        std::iter::empty(),
        &messages,
        &o,
    );
    assert!(promoted.handoff_snapshots.is_empty());
    let promoted_view = views_v("chat-1", &messages, &promoted.loaded_snapshots, Some("workspace-1")).remove(0);
    assert!(!is_subagent_run_view_handoff_pending(promoted_view.snapshot.as_ref(), &promoted.handoff_snapshots));
    assert_eq!(
        present(&promoted_view, &promoted.handoff_snapshots, 33_000.0, delay),
        presentation(SubagentRunPresentationState::Terminal, "Done")
    );

    let conflicting = with(matching, json!({ "generationId": "generation-other" }));
    let conflict = reconcile_subagent_persistence_handoff(
        &[],
        &[valid(&completed)],
        &[],
        std::iter::empty(),
        &[message("message-v2-conflict", 11.0, conflicting)],
        &o,
    );
    assert!(conflict.handoff_snapshots.is_empty());
    assert!(conflict.loaded_snapshots.is_empty());
}

/// ts: persistence handoff rejects stale owners and conflicting saved identities
#[test]
fn persistence_handoff_rejects_stale_owners_and_conflicting_saved_identities() {
    let o = owner();
    let terminal = snapshot(json!({ "revision": 7, "label": "Final review" }));
    let wrong_owner = reconcile_subagent_persistence_handoff(
        &[],
        &[],
        &[valid(&terminal)],
        std::iter::empty(),
        &[],
        &SubagentSnapshotOwner::new("chat-2", Some("workspace-1")),
    );
    assert!(wrong_owner.handoff_snapshots.is_empty());

    let mut conflicting = terminal_reference(&terminal);
    conflicting["items"][0]["label"] = json!("Different persisted run");
    let conflict = reconcile_subagent_persistence_handoff(
        &[],
        &[valid(&terminal)],
        &[],
        std::iter::empty(),
        &[message("message-1", 10.0, conflicting)],
        &o,
    );
    assert!(conflict.handoff_snapshots.is_empty());
    assert!(conflict.loaded_snapshots.is_empty());

    let mut generation_conflict = terminal_reference(&terminal);
    generation_conflict["generationId"] = json!("generation-other");
    let gc = reconcile_subagent_persistence_handoff(
        &[],
        &[valid(&terminal)],
        &[],
        std::iter::empty(),
        &[message("message-generation-conflict", 11.0, generation_conflict)],
        &o,
    );
    assert!(gc.handoff_snapshots.is_empty());
    assert!(gc.loaded_snapshots.is_empty());

    let later_generation = snapshot(json!({
        "runId": "run-later", "groupId": "generation-2:group-1", "generationId": "generation-2", "childId": "child-later",
        "state": "running", "updatedAt": 8_000, "finishedAt": null,
    }));
    let unmatched =
        reconcile_subagent_persistence_handoff(&[], &[valid(&terminal)], &[], [raw(&later_generation)], &[], &o);
    assert!(unmatched.handoff_snapshots.is_empty());

    let newest = with(terminal.clone(), json!({ "revision": 8, "updatedAt": 4_000, "finishedAt": 4_000 }));
    let monotonic = reconcile_subagent_persistence_handoff(
        &[valid(&newest)],
        &[valid(&terminal)],
        &[],
        std::iter::empty(),
        &[message("message-1", 10.0, terminal_reference(&terminal))],
        &o,
    );
    assert_eq!(monotonic.loaded_snapshots.first().map(|s| revision(s)), Some(8));
}

/// ts: snapshot batches deduplicate by run ID, retain newest revisions, and sort stably
#[test]
fn snapshot_batches_deduplicate_by_run_id_retain_newest_revisions_and_sort_stably() {
    let early = snapshot(
        json!({ "runId": "run-early", "childId": "child-early", "state": "running", "startedAt": 100, "updatedAt": 200, "finishedAt": null }),
    );
    let late = snapshot(
        json!({ "runId": "run-late", "childId": "child-late", "startedAt": 500, "updatedAt": 600, "finishedAt": 600 }),
    );
    let incoming = [
        with(early.clone(), json!({ "revision": 2, "updatedAt": 300 })),
        with(late.clone(), json!({ "revision": 1, "label": "Same revision replay" })),
        snapshot(json!({ "runId": "wrong-chat", "childId": "wrong-chat", "chatId": "chat-2" })),
    ];
    let merged = merge_subagent_snapshots([raw(&late), raw(&early)], incoming.iter().map(raw), &owner());
    assert_eq!(
        merged.iter().map(|s| snapshot_fields(s).run_id.to_owned()).collect::<Vec<_>>(),
        vec!["run-early", "run-late"]
    );
    assert_eq!(revision(&merged[0]), 2);
    assert_eq!(snapshot_fields(&merged[0]).label, "Review");
    assert_eq!(snapshot_fields(&merged[1]).label, "Review");
}

/// ts: current-chat views combine durable metadata and live snapshots without duplicate rows
#[test]
fn current_chat_views_combine_durable_metadata_and_live_snapshots_without_duplicate_rows() {
    let messages = vec![
        message("message-1", 10.0, enriched_reference()),
        message("message-2", 20.0, legacy_reference(&["run-1", "run-legacy"])),
    ];
    let live = vec![
        snapshot(json!({ "revision": 2, "label": "Live review" })),
        snapshot(json!({
            "runId": "run-live", "groupId": "generation-live:group-1", "generationId": "generation-live", "childId": "child-live",
            "revision": 4, "role": "scout", "label": "Explore", "state": "running", "startedAt": 4_000, "updatedAt": 5_000, "finishedAt": null,
        })),
        snapshot(json!({ "runId": "wrong-chat", "childId": "wrong-chat", "chatId": "chat-2" })),
        snapshot(json!({ "runId": "wrong-workspace", "childId": "wrong-workspace", "workspaceId": "workspace-2" })),
    ];
    let v = views("chat-1", &messages, &live, Some("workspace-1"));
    assert_eq!(v.iter().map(|r| r.run_id.as_str()).collect::<Vec<_>>(), vec!["run-1", "run-legacy", "run-live"]);
    assert_eq!(
        v.iter().map(SubagentRunView::source).collect::<Vec<_>>(),
        vec![SubagentRunViewSource::Live, SubagentRunViewSource::Message, SubagentRunViewSource::Live]
    );
    assert_eq!(v.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), vec!["Live review", "Subagent 2", "Explore"]);
    assert_eq!(v[0].reference_message_id.as_deref(), Some("message-1"));
    assert_eq!(v[1].role, None, "unknown role");
    assert_eq!(v[1].state, SubagentViewState::Unknown);
    assert!(v[1].terminal);
    assert!(!v[2].terminal);
    assert!(views("/Users/alice/private-chat", &messages, &live, Some("workspace-1")).is_empty());
}

/// ts: view ordering keys do not change when a live revision advances
#[test]
fn view_ordering_keys_do_not_change_when_a_live_revision_advances() {
    let messages = vec![message("message-1", 10.0, enriched_reference())];
    let before = views("chat-1", &messages, &[snapshot(json!({}))], None);
    let after = views(
        "chat-1",
        &messages,
        &[snapshot(json!({ "revision": 9, "updatedAt": 4_000, "finishedAt": 4_000 }))],
        None,
    );
    assert_eq!(before[0].sort_key, after[0].sort_key);
    assert_eq!(after[0].snapshot.as_ref().map(revision), Some(9));
}

/// ts: a same run ID from another generation cannot enrich a persisted reference
#[test]
fn a_same_run_id_from_another_generation_cannot_enrich_a_persisted_reference() {
    let v = views(
        "chat-1",
        &[message("message-1", 10.0, enriched_reference())],
        &[snapshot(
            json!({ "generationId": "generation-other", "groupId": "generation-other:group-1", "label": "Wrong generation" }),
        )],
        None,
    );
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].source(), SubagentRunViewSource::Message);
    assert_eq!(v[0].label, "Persisted review");
    assert_eq!(v[0].snapshot, None);
}

/// ts: split and summary helpers deduplicate before counting active and done runs
#[test]
fn split_and_summary_helpers_deduplicate_before_counting_active_and_done_runs() {
    let active = views("chat-1", &[], &[snapshot(json!({ "state": "running", "finishedAt": null }))], None).remove(0);
    let done = SubagentRunView {
        run_id: "run-done".into(),
        generation_id: "generation-1".into(),
        label: "Done".into(),
        role: Some(SubagentRole::Planner),
        state: SubagentViewState::Failed,
        terminal: true,
        sort_key: "0:done".into(),
        reference_message_id: None,
        snapshot: None,
    };
    let duplicate_without_snapshot = SubagentRunView { snapshot: None, ..active.clone() };
    let list = [duplicate_without_snapshot, done, active];
    let split = split_subagent_run_views(&list);
    assert_eq!(split.active.iter().map(|v| v.run_id.as_str()).collect::<Vec<_>>(), vec!["run-1"]);
    assert_eq!(split.done.iter().map(|v| v.run_id.as_str()).collect::<Vec<_>>(), vec!["run-done"]);
    assert_eq!(
        summarize_subagent_run_views(&list),
        SubagentRunViewCounts {
            total: 2,
            active: 1,
            done: 1,
            completed: 0,
            failed: 1,
            timed_out: 0,
            interrupted: 0,
            stopped: 0,
            unknown: 0
        }
    );
}

/// ts: selection helpers retain valid selection and repair stale selection
#[test]
fn selection_helpers_retain_valid_selection_and_repair_stale_selection() {
    let v = views("chat-1", &[message("message-1", 10.0, legacy_reference(&["run-1", "run-2"]))], &[], None);
    assert!(is_subagent_selection_valid(Some("run-2"), &v));
    assert!(!is_subagent_selection_valid(Some("missing"), &v));
    assert!(!is_subagent_selection_valid(None, &v));
    assert_eq!(resolve_subagent_selection(Some("run-2"), &v).as_deref(), Some("run-2"));
    assert_eq!(resolve_subagent_selection(Some("missing"), &v).as_deref(), Some("run-1"));
    assert_eq!(resolve_subagent_selection(None, &[]), None);
}

/// ts: status and elapsed labels are deterministic for active and terminal runs
#[test]
fn status_and_elapsed_labels_are_deterministic_for_active_and_terminal_runs() {
    let active =
        views("chat-1", &[], &[snapshot(json!({ "state": "running", "updatedAt": 2_000, "finishedAt": null }))], None)
            .remove(0);
    let done = views("chat-1", &[], &[snapshot(json!({}))], None).remove(0);
    assert_eq!(subagent_status_label(SubagentViewState::Running), "Running");
    assert_eq!(subagent_status_label(SubagentViewState::Completed), "Done");
    assert_eq!(subagent_status_label(SubagentViewState::Unknown), "Stopped");
    assert_eq!(subagent_elapsed_label(&active, 3_725_000.0).as_deref(), Some("1h 2m 4s"));
    assert_eq!(subagent_elapsed_label(&done, 9_999_999.0).as_deref(), Some("2s"));
    assert_eq!(format_subagent_elapsed(90_061_000), "1d 1h 1m");
    assert_eq!(format_subagent_elapsed_f64(f64::NAN), "0s");
    let legacy = SubagentRunView {
        run_id: "legacy".into(),
        generation_id: "generation-1".into(),
        label: "Legacy".into(),
        role: None,
        state: SubagentViewState::Unknown,
        terminal: true,
        sort_key: "legacy".into(),
        reference_message_id: None,
        snapshot: None,
    };
    assert_eq!(subagent_elapsed_label(&legacy, 0.0), None);
}

/// ts: stale-active presentation is clock-injected, bounded, and terminal-safe
#[test]
fn stale_active_presentation_is_clock_injected_bounded_and_terminal_safe() {
    let active = views(
        "chat-1",
        &[],
        &[snapshot(json!({ "state": "running", "updatedAt": 1_000, "finishedAt": null, "activity": "Reading workspace context" }))],
        None,
    )
    .remove(0);
    let before = active.snapshot.clone();
    assert!(!is_subagent_run_view_stale(active.state, active.snapshot.as_ref(), 5_999.0, 5_000.0));
    assert_eq!(present(&active, &[], 5_999.0, 5_000.0), presentation(SubagentRunPresentationState::Active, "Running"));
    assert!(is_subagent_run_view_stale(active.state, active.snapshot.as_ref(), 6_000.0, 5_000.0));
    let stale = present(&active, &[], 6_000.0, 5_000.0);
    assert_eq!(stale, presentation(SubagentRunPresentationState::StaleActive, "Still running; last update 5s ago"));
    assert!(stale.label.encode_utf16().count() < 96);
    assert_eq!(active.snapshot, before);

    let terminal =
        views("chat-1", &[], &[snapshot(json!({ "updatedAt": 1_000, "finishedAt": 1_000 }))], None).remove(0);
    assert!(!is_subagent_run_view_stale(terminal.state, terminal.snapshot.as_ref(), f64::MAX, 0.0));
    assert_eq!(present(&terminal, &[], f64::MAX, 0.0), presentation(SubagentRunPresentationState::Terminal, "Done"));

    let bounded = present(&active, &[], f64::MAX, 0.0);
    assert_eq!(bounded.state, SubagentRunPresentationState::StaleActive);
    assert!(bounded.label.encode_utf16().count() < 96);
    assert!(
        regex::Regex::new(r"^Still running; last update \d+d \d+h \d+m ago$").unwrap().is_match(&bounded.label),
        "{}",
        bounded.label
    );
}

/// ts: detail results are rejected after request, chat, or selection ownership changes
#[test]
fn detail_results_are_rejected_after_request_chat_or_selection_ownership_changes() {
    let view = views("chat-1", &[], &[snapshot(json!({ "revision": 2 }))], None).remove(0);
    let request = capture_subagent_detail_request(
        "chat-1",
        &view.run_id,
        &view.generation_id,
        view.snapshot.as_ref().map(revision),
        Some("workspace-1"),
    );
    let current = snapshot(json!({ "revision": 3 }));
    let resolve = |current_request, chat: &str, run: &str, value: Option<&Value>, cur: Option<&Value>| {
        resolve_subagent_detail_result(&request, current_request, chat, Some(run), value.map(raw), cur.map(raw))
    };
    assert_eq!(resolve(Some(&request), "chat-1", "run-1", Some(&current), None).map(|s| revision(&s)), Some(3));
    assert_eq!(
        resolve(Some(&request), "chat-1", "run-1", Some(&current), Some(&current)).map(|s| revision(&s)),
        Some(3),
        "an exact persisted replay is an idempotent refresh"
    );
    let drifted = with(
        current.clone(),
        json!({ "revision": 4, "label": "Rewritten by history", "updatedAt": 4_000, "finishedAt": 4_000 }),
    );
    assert_eq!(resolve(Some(&request), "chat-1", "run-1", Some(&drifted), Some(&current)), None);
    assert_eq!(
        merge_subagent_snapshot(Some(raw(&current)), raw(&drifted), None),
        Some(valid(&current)),
        "a rejected history refresh preserves the last-good cached snapshot"
    );
    let copy = request.copied();
    assert_eq!(resolve(Some(&copy), "chat-1", "run-1", Some(&current), None), None);
    assert_eq!(resolve(Some(&request), "chat-2", "run-1", Some(&current), None), None);
    assert_eq!(resolve(Some(&request), "chat-1", "run-2", Some(&current), None), None);
    assert_eq!(
        resolve(
            Some(&request),
            "chat-1",
            "run-1",
            Some(&snapshot(json!({ "runId": "run-2", "childId": "child-2" }))),
            None
        ),
        None
    );
    assert_eq!(
        resolve(Some(&request), "chat-1", "run-1", Some(&snapshot(json!({ "workspaceId": "workspace-2" }))), None),
        None
    );
    assert_eq!(
        resolve(
            Some(&request),
            "chat-1",
            "run-1",
            Some(&with(current.clone(), json!({ "terminalMarkdown": "/Users/alice/private.txt" }))),
            None
        ),
        None
    );
    assert_eq!(resolve(Some(&request), "chat-1", "run-1", Some(&snapshot(json!({ "revision": 1 }))), None), None);
    assert_eq!(
        resolve(Some(&request), "chat-1", "run-1", None, None),
        None,
        "a current persisted-detail lookup that returns null is not a successful refresh"
    );
}

/// ts: validated view snapshots are frozen, parsed once across live merges, and re-validated when cloned
#[test]
fn validated_view_snapshots_are_frozen_parsed_once_across_live_merges_and_re_validated_when_cloned() {
    let o = owner();
    let make = |run_index: u32, revision: u32, terminal: bool| -> Value {
        let mut raw = with(
            v2_terminal("completed"),
            json!({
                "runId": format!("run-live-{run_index}"), "groupId": format!("generation-1:group-{run_index}"),
                "childId": format!("child-live-{run_index}"), "revision": revision,
                "state": if terminal { "stopped" } else { "running" },
                "startedAt": 1_000 + run_index, "updatedAt": 1_000 + revision * 100,
                "turns": revision, "tools": revision * 2, "tokens": revision * 50,
                "milestones": ["reading"], "projectionNotices": ["task_truncated"],
                "warnings": if terminal { json!(["Stopped by user"]) } else { json!([]) },
                "taskPreview": format!("Inspect subsystem {run_index}"),
            }),
        );
        let obj = raw.as_object_mut().unwrap();
        if terminal {
            obj.remove("activity");
            obj.insert("finishedAt".into(), json!(1_000 + revision * 100));
        } else {
            obj.insert("activity".into(), json!(format!("Inspecting module {run_index} step {revision}")));
            obj.remove("finishedAt");
        }
        raw
    };

    let first_raw = make(0, 1, false);
    let before = subagent_view_snapshot_validations();
    let first = merge_subagent_snapshot(None, raw(&first_raw), Some(&o)).unwrap();
    // Frozen: a validated snapshot is shared and immutable; the raw value is untouched.
    assert_eq!(serde_json::to_value(first.snapshot()).unwrap(), first_raw);
    assert_eq!(subagent_view_snapshot_validations() - before, 1);

    let before = subagent_view_snapshot_validations();
    let mut roster: Vec<ValidatedSubagentSnapshot> = Vec::new();
    for update in 0..40u32 {
        let run_index = update % 8;
        let revision = update / 8 + 1;
        let incoming = make(run_index, revision, revision == 5);
        roster = merge_subagent_snapshots(roster.iter().map(SubagentSnapshotArg::Validated), [raw(&incoming)], &o);
    }
    assert_eq!(roster.len(), 8);
    assert!(roster.iter().all(|e| revision(e) == 5 && snapshot_fields(e).state == SubagentViewState::Stopped));
    assert_eq!(
        subagent_view_snapshot_validations() - before,
        40,
        "each raw snapshot update should be parsed once without re-parsing retained roster entries"
    );

    let before = subagent_view_snapshot_validations();
    let target = roster[0].clone();
    let history = merge_subagent_history_snapshot(&[], &[], &roster, SubagentSnapshotArg::Validated(&target), &o);
    assert!(history.accepted);
    assert!(history.loaded_snapshots[0].same(&target));

    let handoff = reconcile_subagent_persistence_handoff(&[], &[], &roster, std::iter::empty(), &[], &o);
    assert_eq!(handoff.handoff_snapshots.len(), 8);
    assert_eq!(snapshot_fields(&target).version, 2);
    let projected = serde_json::to_value(v1_projection(&target).unwrap()).unwrap();
    let promoted = reconcile_subagent_persistence_handoff(
        &handoff.loaded_snapshots,
        &handoff.handoff_snapshots,
        &[],
        std::iter::empty(),
        &[message("msg-live-0", 10.0, terminal_reference(&projected))],
        &o,
    );
    assert!(promoted.loaded_snapshots[0].same(&target));

    let view = views_v("chat-1", &[], std::slice::from_ref(&target), Some("workspace-1")).remove(0);
    let request = capture_subagent_detail_request(
        "chat-1",
        &view.run_id,
        &view.generation_id,
        view.snapshot.as_ref().map(revision),
        Some("workspace-1"),
    );
    let resolved = resolve_subagent_detail_result(
        &request,
        Some(&request),
        "chat-1",
        Some(snapshot_fields(&target).run_id),
        Some(SubagentSnapshotArg::Validated(&target)),
        Some(SubagentSnapshotArg::Validated(&target)),
    )
    .unwrap();
    assert!(resolved.same(&target));
    assert_eq!(subagent_view_snapshot_validations() - before, 0, "validated snapshots are not parsed again");

    // A clone that is not the validated object is validated again.
    let active = merge_subagent_snapshot(None, raw(&make(9, 1, false)), Some(&o)).unwrap();
    let mut unsafe_clone: SubagentRunSnapshot = active.snapshot().clone();
    if let SubagentRunSnapshot::V2(s) = &mut unsafe_clone {
        s.revision = 2;
        s.updated_at += 100;
        s.activity = Some("/Users/alice/private.txt".into());
    }
    let merged = merge_subagent_snapshot(
        Some(SubagentSnapshotArg::Validated(&active)),
        SubagentSnapshotArg::Unchecked(&unsafe_clone),
        Some(&o),
    )
    .unwrap();
    assert!(merged.same(&active));
    let roster = merge_subagent_snapshots(
        [SubagentSnapshotArg::Validated(&active)],
        [SubagentSnapshotArg::Unchecked(&unsafe_clone)],
        &o,
    );
    assert_eq!(roster.len(), 1);
    assert!(roster[0].same(&active));
    let active_request = capture_subagent_detail_request(
        "chat-1",
        snapshot_fields(&active).run_id,
        snapshot_fields(&active).generation_id,
        Some(revision(&active)),
        Some("workspace-1"),
    );
    assert_eq!(
        resolve_subagent_detail_result(
            &active_request,
            Some(&active_request),
            "chat-1",
            Some(snapshot_fields(&active).run_id),
            Some(SubagentSnapshotArg::Unchecked(&unsafe_clone)),
            Some(SubagentSnapshotArg::Validated(&active)),
        ),
        None
    );
}
