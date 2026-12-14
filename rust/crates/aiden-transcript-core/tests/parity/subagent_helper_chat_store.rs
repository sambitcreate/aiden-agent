//! port-of: renderer/lib/subagent-helper-chat-store.test.ts
use std::collections::BTreeSet;
use std::sync::Arc;

use aiden_transcript_core::subagent_helper_chat::{
    HelperApprovalDetails, HelperChatApproval, HelperChatEffect, HelperChatOpener, MainChatWaitingKind,
    SubagentHelperChatStore, combine_live_subagent_transcripts, main_chat_waiting_for, resolve_collapse_focus,
    subagent_helper_chat_transcript, subagent_helper_transcripts_recovered,
};
use aiden_transcript_core::subagent_transcript::{
    LiveSubagentTranscripts, SubagentTranscriptChange, SubagentTranscriptEntry, SubagentTranscriptUpdateV1,
    SubagentTranscriptV1,
};

fn message(text: &str, started_at: f64) -> SubagentTranscriptEntry {
    SubagentTranscriptEntry::Message { text: text.into(), steps: vec![], started_at, finished_at: None }
}

fn task(text: &str) -> SubagentTranscriptEntry {
    SubagentTranscriptEntry::Task { text: text.into(), previous_run_id: None }
}

fn saved(run_id: &str, revision: u64, texts: &[&str]) -> SubagentTranscriptV1 {
    let mut entries = vec![task("Find the parser.")];
    entries.extend(texts.iter().map(|t| message(t, 1_000.0)));
    SubagentTranscriptV1 { version: 1, run_id: run_id.into(), revision, trimmed: false, entries }
}

fn update(run_id: &str, base_revision: u64, revision: u64, index: usize, text: &str) -> SubagentTranscriptUpdateV1 {
    SubagentTranscriptUpdateV1 {
        version: 1,
        run_id: run_id.into(),
        base_revision,
        revision,
        trimmed: false,
        entry_count: index + 1,
        changes: vec![SubagentTranscriptChange { index, entry: message(text, 2_000.0) }],
    }
}

fn live(updates: Vec<SubagentTranscriptUpdateV1>) -> Arc<LiveSubagentTranscripts> {
    Arc::new(updates.into_iter().map(|u| (u.run_id.clone(), u)).collect())
}

fn message_texts(transcript: Option<&SubagentTranscriptV1>) -> Vec<String> {
    transcript
        .map(|t| t.entries.iter())
        .into_iter()
        .flatten()
        .filter_map(|e| match e {
            SubagentTranscriptEntry::Message { text, .. } => Some(text.clone()),
            SubagentTranscriptEntry::Task { .. } => None,
        })
        .collect()
}

fn prompt(id: &str) -> HelperChatApproval {
    HelperChatApproval { approval_id: id.into(), details: HelperApprovalDetails::Other }
}

/// ts: a window that joins late merges what streamed after the saved copy
#[test]
fn a_window_that_joins_late_merges_what_streamed_after_the_saved_copy() {
    let mut store = SubagentHelperChatStore::default();
    store.remember_saved("chat-1", saved("run-1", 3, &["First look."]));
    store.sync_live("chat-1", live(vec![update("run-1", 3, 4, 2, "Found it.")]));
    let merged = subagent_helper_chat_transcript(store.state(), "run-1");
    assert!(merged.complete);
    assert_eq!(merged.transcript.as_ref().map(|t| t.revision), Some(4));
    assert_eq!(message_texts(merged.transcript.as_ref()), vec!["First look.", "Found it."]);
}

/// ts: a gap between the saved copy and the live updates keeps the saved copy and asks for a refetch
#[test]
fn a_gap_between_the_saved_copy_and_the_live_updates_keeps_the_saved_copy_and_asks_for_a_refetch() {
    let mut store = SubagentHelperChatStore::default();
    store.remember_saved("chat-1", saved("run-1", 3, &["First look."]));
    store.sync_live("chat-1", live(vec![update("run-1", 6, 7, 2, "Much later.")]));
    let gap = subagent_helper_chat_transcript(store.state(), "run-1");
    assert!(!gap.complete);
    assert_eq!(message_texts(gap.transcript.as_ref()), vec!["First look."]);

    store.remember_saved("chat-1", saved("run-1", 6, &["First look.", "Midway."]));
    let closed = subagent_helper_chat_transcript(store.state(), "run-1");
    assert!(closed.complete);
    assert_eq!(message_texts(closed.transcript.as_ref()), vec!["First look.", "Much later."]);
}

/// ts: a failed read stops mattering once the helper's whole conversation arrives another way
#[test]
fn a_failed_read_stops_mattering_once_the_helper_s_whole_conversation_arrives_another_way() {
    let mut store = SubagentHelperChatStore::default();
    store.reset(Some("chat-1"));
    let failed = ["run-1", "run-2"];
    let mut before = store.state().clone();

    store.sync_live("chat-1", live(vec![update("run-1", 4, 5, 1, "Later.")]));
    assert!(subagent_helper_transcripts_recovered(&before, store.state(), &failed).is_empty());

    before = store.state().clone();
    let first_update = SubagentTranscriptUpdateV1 {
        version: 1,
        run_id: "run-2".into(),
        base_revision: 0,
        revision: 1,
        trimmed: false,
        entry_count: 1,
        changes: vec![SubagentTranscriptChange { index: 0, entry: task("Read the notes.") }],
    };
    store.sync_live("chat-1", live(vec![update("run-1", 4, 5, 1, "Later."), first_update]));
    assert_eq!(subagent_helper_transcripts_recovered(&before, store.state(), &failed), vec!["run-2"]);

    before = store.state().clone();
    store.remember_saved("chat-1", saved("run-1", 4, &["Earlier.", "Midway.", "More."]));
    assert_eq!(subagent_helper_transcripts_recovered(&before, store.state(), &failed), vec!["run-1"]);

    before = store.state().clone();
    store.sync_approvals("chat-1", Arc::new(vec![]), None, true);
    assert!(subagent_helper_transcripts_recovered(&before, store.state(), &failed).is_empty());
}

/// ts: the conversation stays after the turn ends and its live updates are dropped
#[test]
fn the_conversation_stays_after_the_turn_ends_and_its_live_updates_are_dropped() {
    let mut store = SubagentHelperChatStore::default();
    let mut first = update("run-1", 0, 1, 1, "Hello");
    first.changes = vec![
        SubagentTranscriptChange { index: 0, entry: task("Find the parser.") },
        SubagentTranscriptChange { index: 1, entry: message("Hello", 2_000.0) },
    ];
    store.sync_live("chat-1", live(vec![first]));
    store.sync_live("chat-1", Arc::new(LiveSubagentTranscripts::new()));
    let kept = subagent_helper_chat_transcript(store.state(), "run-1");
    assert_eq!(kept.transcript.as_ref().map(|t| t.revision), Some(1));
    assert_eq!(message_texts(kept.transcript.as_ref()), vec!["Hello"]);
}

/// ts: switching chats forgets the previous chat's helpers and closes the expanded chat
#[test]
fn switching_chats_forgets_the_previous_chat_s_helpers_and_closes_the_expanded_chat() {
    let mut store = SubagentHelperChatStore::default();
    store.remember_saved("chat-1", saved("run-1", 2, &["Hi"]));
    store.expand("run-1", None);
    assert_eq!(store.state().expanded_run_id.as_deref(), Some("run-1"));

    store.reset(Some("chat-2"));
    assert_eq!(store.state().chat_id.as_deref(), Some("chat-2"));
    assert_eq!(store.state().expanded_run_id, None);
    assert_eq!(subagent_helper_chat_transcript(store.state(), "run-1").transcript, None);

    let before = store.notifications();
    store.reset(Some("chat-2"));
    assert_eq!(store.notifications(), before, "resetting to the same chat is a no-op");
}

/// ts: an answer from inside a helper chat goes to the main chat's approval handler
#[test]
fn an_answer_from_inside_a_helper_chat_goes_to_the_main_chat_s_approval_handler() {
    let mut store = SubagentHelperChatStore::default();
    store.sync_approvals("chat-1", Arc::new(vec![prompt("approval-1")]), None, true);
    store.decide("approval-1", false);
    let decisions = store.take_effects();
    assert_eq!(decisions, vec![HelperChatEffect::Decide { approval_id: "approval-1".into(), allow: false }]);

    store.reset(Some("chat-2"));
    store.decide("approval-1", true);
    assert!(store.take_effects().is_empty());
}

/// ts: the chat stream and a detached run's projection combine by newest revision
#[test]
fn the_chat_stream_and_a_detached_run_s_projection_combine_by_newest_revision() {
    let from_stream = live(vec![update("run-1", 0, 2, 0, "stream"), update("run-2", 0, 5, 0, "stream")]);
    let from_projection = live(vec![update("run-1", 0, 3, 0, "projection"), update("run-2", 0, 4, 0, "projection")]);
    let combined = combine_live_subagent_transcripts(Some(&from_stream), Some(&from_projection));
    assert_eq!(combined.get("run-1").map(|u| u.revision), Some(3));
    assert_eq!(combined.get("run-2").map(|u| u.revision), Some(5));
    assert!(Arc::ptr_eq(&combine_live_subagent_transcripts(Some(&from_stream), None), &from_stream));
}

/// ts: a late saved copy for a chat that is no longer presented is dropped
#[test]
fn a_late_saved_copy_for_a_chat_that_is_no_longer_presented_is_dropped() {
    let mut store = SubagentHelperChatStore::default();
    store.reset(Some("chat-2"));
    store.remember_saved("chat-1", saved("run-1", 2, &["From the old chat."]));
    assert_eq!(store.state().chat_id.as_deref(), Some("chat-2"));
    assert_eq!(subagent_helper_chat_transcript(store.state(), "run-1").transcript, None);
}

/// ts: on a chat switch the old chat's live updates and approvals are not taken as the new chat's
#[test]
fn on_a_chat_switch_the_old_chat_s_live_updates_and_approvals_are_not_taken_as_the_new_chat_s() {
    let mut store = SubagentHelperChatStore::default();
    let old_live = live(vec![update("run-1", 0, 1, 1, "Old chat's helper.")]);
    let old_approvals = Arc::new(vec![prompt("approval-old")]);
    store.sync_live("chat-1", Arc::clone(&old_live));
    store.sync_approvals("chat-1", Arc::clone(&old_approvals), None, false);

    store.sync_live("chat-2", old_live);
    store.sync_approvals("chat-2", old_approvals, None, false);
    assert_eq!(store.state().chat_id.as_deref(), Some("chat-2"));
    assert_eq!(store.state().live.len(), 0);
    assert_eq!(store.state().approvals.len(), 0);
    assert_eq!(subagent_helper_chat_transcript(store.state(), "run-1").transcript, None);
}

/// ts: the main chat waits beyond a helper for a question or another approval, not the helper's own
#[test]
fn the_main_chat_waits_beyond_a_helper_for_a_question_or_another_approval_not_the_helper_s_own() {
    let mine: BTreeSet<String> = ["own", "own-2"].into_iter().map(str::to_owned).collect();
    let none = BTreeSet::new();
    use MainChatWaitingKind::{Approval, Question};
    assert_eq!(main_chat_waiting_for(&["own"], false, &mine), None);
    assert_eq!(main_chat_waiting_for(&["own", "own-2"], false, &mine), None);
    assert_eq!(main_chat_waiting_for(&["own", "other"], false, &mine), Some(Approval));
    assert_eq!(main_chat_waiting_for(&["other"], false, &none), Some(Approval));
    assert_eq!(main_chat_waiting_for(&[], true, &none), Some(Question));
    assert_eq!(main_chat_waiting_for(&[], false, &none), None);
    assert_eq!(main_chat_waiting_for(&["own"], true, &mine), Some(Question));
    assert_eq!(main_chat_waiting_for(&["other", "own"], true, &mine), Some(Approval));
}

/// ts: returning to what waits in the main chat closes the expanded chat, then focuses the waiting item
#[test]
fn returning_to_what_waits_in_the_main_chat_closes_the_expanded_chat_then_focuses_the_waiting_item() {
    let mut store = SubagentHelperChatStore::default();
    store.remember_saved("chat-1", saved("run-1", 2, &["Hi"]));
    store.sync_main_waiting("chat-1", true, true);
    store.expand("run-1", None);
    assert!(store.state().question_pending);

    store.return_to_main_waiting(MainChatWaitingKind::Question);
    assert_eq!(store.state().expanded_run_id, None);
    // Focus waits for the main chat to render: it is a next-frame effect, run with the chat closed.
    assert_eq!(store.take_effects(), vec![HelperChatEffect::FocusMainWaitingNextFrame(MainChatWaitingKind::Question)]);

    store.expand("run-1", None);
    store.focus_main_waiting(MainChatWaitingKind::Approval);
    assert_eq!(store.state().expanded_run_id.as_deref(), Some("run-1"));
    assert_eq!(store.take_effects(), vec![HelperChatEffect::FocusMainWaitingNow(MainChatWaitingKind::Approval)]);
}

/// ts: closing the expanded chat focuses the side panel's new Expand button for the same helper, or else the message box
#[test]
fn closing_the_expanded_chat_focuses_the_side_panel_s_new_expand_button_for_the_same_helper_or_else_the_message_box() {
    let opener =
        |connected| HelperChatOpener { key: "old Expand".into(), expand_run_id: Some("run-1".into()), connected };
    let mut focused: Vec<String> = Vec::new();
    let run = |store: &mut SubagentHelperChatStore, panel: &[(String, String)], focused: &mut Vec<String>| {
        for effect in store.take_effects() {
            match effect {
                HelperChatEffect::FocusNow(key) => focused.push(key),
                HelperChatEffect::FocusExpandOrComposerNextFrame { run_id } => {
                    if let Some(key) = resolve_collapse_focus(run_id.as_deref(), panel, Some("composer")) {
                        focused.push(key.to_owned());
                    }
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    };
    let mut store = SubagentHelperChatStore::default();
    store.remember_saved("chat-1", saved("run-1", 2, &["Hi"]));

    store.expand("run-1", Some(opener(true)));
    store.collapse(true);
    run(&mut store, &[], &mut focused);
    assert_eq!(focused, vec!["old Expand"]);

    let panel =
        vec![("other helper's Expand".to_owned(), "run-2".to_owned()), ("new Expand".to_owned(), "run-1".to_owned())];
    store.expand("run-1", Some(opener(false)));
    store.collapse(true);
    assert_eq!(store.state().expanded_run_id, None);
    assert_eq!(focused, vec!["old Expand"]);
    run(&mut store, &panel, &mut focused);
    assert_eq!(focused, vec!["old Expand", "new Expand"]);

    let panel = vec![("other helper's Expand".to_owned(), "run-2".to_owned())];
    store.expand("run-1", Some(opener(false)));
    store.collapse(true);
    run(&mut store, &panel, &mut focused);
    assert_eq!(focused, vec!["old Expand", "new Expand", "composer"]);
}
