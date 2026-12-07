//! port-of: renderer/lib/use-inbox-triage.test.tsx

use std::collections::HashMap;

use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell_core::inbox::{
    ChatTriageEntry, ChatTriagePatch, ChatTriageResult, ClockFormat, INBOX_RECENT_WINDOW_MS, InboxReadBoundary,
    InboxSignals, InboxTriageController, InboxTriageKind, InboxTriageRow, InboxTriageTarget, TriageWriteOutcome,
    apply_triage_signals, inbox_state, settled_inbox_reads, with_inbox_reads_pending,
};
use aiden_shell_core::sidebar::organize::{LOCAL_SIDEBAR_HOST_ID, project_order_key};

const HOUR: f64 = 3_600_000.0;
const NOW: f64 = 1_793_448_000_000.0;

fn row_for(chat_id: &str) -> InboxTriageRow {
    InboxTriageRow {
        target: InboxTriageTarget {
            key: project_order_key(LOCAL_SIDEBAR_HOST_ID, chat_id),
            host_id: LOCAL_SIDEBAR_HOST_ID.to_owned(),
            chat_id: chat_id.to_owned(),
        },
        reported: None,
        read_through: None,
    }
}

fn failed_unread_signals() -> InboxSignals {
    InboxSignals {
        row_state: ChatRowState::Idle,
        unread: true,
        failed: true,
        is_open: false,
        host_online: true,
        updated_at: NOW - HOUR,
        last_assistant_at: Some(NOW - HOUR),
        last_assistant_message_id: Some("reply-1".to_owned()),
        ..InboxSignals::default()
    }
}

fn shelf_of(ctrl: &InboxTriageController, row: &InboxTriageRow, sig: InboxSignals) -> &'static str {
    let applied = with_inbox_reads_pending(&[(row.target.key.clone(), sig)], &ctrl.reads_pending);
    let mut s = applied[0].1.clone();
    apply_triage_signals(&mut s, ctrl.entry_for(row).as_ref());
    inbox_state(&s, NOW, INBOX_RECENT_WINDOW_MS, false).shelf.as_str()
}

/// ts: a row moves the moment it is marked done, and moves back when the write fails
#[test]
fn row_moves_on_mark_done_and_moves_back_when_write_fails() {
    let mut ctrl = InboxTriageController::default();
    let row = row_for("c1");
    assert_eq!(ctrl.entry_for(&row), None);

    let (token, _writes) = ctrl.begin_act(InboxTriageKind::Done, vec![row.clone()], None, true, NOW);
    assert!(ctrl.entry_for(&row).and_then(|e| e.done_at).is_some());

    let effects = ctrl.finish_act(
        token,
        vec![TriageWriteOutcome::Error(
            "Error invoking remote method 'chats:setTriage': Error: The disk is full.".to_owned(),
        )],
        NOW,
        0,
        ClockFormat::Hour12,
    );
    assert_eq!(ctrl.entry_for(&row), None);
    assert!(ctrl.error_toasts.iter().any(|t| t == "The disk is full."));
    assert_eq!(ctrl.triage_toast, None);
    assert!(effects.rows_to_mark_read.is_empty());
    assert!(ctrl.reads_pending.is_empty());
}

/// ts: the read sent with an action goes once the host takes the write, only for the rows it took
#[test]
fn read_sent_with_action_goes_only_for_succeeded_rows() {
    let mut ctrl = InboxTriageController::default();
    let r1 = row_for("c1");
    let r2 = row_for("c2");
    let (token, _writes) = ctrl.begin_act(InboxTriageKind::Snooze, vec![r1.clone(), r2], Some(NOW + HOUR), true, NOW);

    let effects = ctrl.finish_act(
        token,
        vec![
            TriageWriteOutcome::Result(ChatTriageResult::Ok(ChatTriageEntry {
                revision: 2.0,
                updated_at: 10.0,
                snoozed_until: Some(NOW + HOUR),
                ..Default::default()
            })),
            TriageWriteOutcome::Error("The disk is full.".to_owned()),
        ],
        NOW,
        0,
        ClockFormat::Hour12,
    );
    assert_eq!(effects.rows_to_mark_read.iter().map(|r| r.target.chat_id.as_str()).collect::<Vec<_>>(), vec!["c1"]);
    assert_eq!(ctrl.reads_pending.keys().cloned().collect::<Vec<_>>(), vec![r1.target.key]);
}

/// ts: Mark done on unseen failed output takes the row out of Needs you before the host answers
#[test]
fn mark_done_on_unseen_failed_output_leaves_needs_you_optimistically() {
    let mut ctrl = InboxTriageController::default();
    let mut row = row_for("c1");
    let sig = failed_unread_signals();
    row.read_through = Some(InboxReadBoundary {
        last_assistant_at: sig.last_assistant_at,
        last_assistant_message_id: sig.last_assistant_message_id.clone(),
    });
    assert_eq!(shelf_of(&ctrl, &row, sig.clone()), "needs_you");

    let (token, _writes) = ctrl.begin_act(InboxTriageKind::Done, vec![row.clone()], None, true, NOW);
    assert_eq!(shelf_of(&ctrl, &row, sig.clone()), "hidden");

    let _effects = ctrl.finish_act(
        token,
        vec![TriageWriteOutcome::Result(ChatTriageResult::Ok(ChatTriageEntry {
            revision: 2.0,
            updated_at: 10.0,
            done_at: Some(NOW),
            ..Default::default()
        }))],
        NOW,
        0,
        ClockFormat::Hour12,
    );
    assert_eq!(shelf_of(&ctrl, &row, sig.clone()), "hidden");

    let mut same_time = sig.clone();
    same_time.last_assistant_message_id = Some("reply-2".to_owned());
    assert_eq!(
        settled_inbox_reads(&ctrl.reads_pending, &[(row.target.key.clone(), same_time)]),
        vec![row.target.key.clone()]
    );

    let mut newer = sig.clone();
    newer.last_assistant_at = Some(NOW + 1_000.0);
    assert_eq!(shelf_of(&ctrl, &row, newer.clone()), "needs_you");
    assert_eq!(
        settled_inbox_reads(&ctrl.reads_pending, &[(row.target.key.clone(), newer)]),
        vec![row.target.key.clone()]
    );

    let mut caught_up = sig.clone();
    caught_up.unread = false;
    assert!(settled_inbox_reads(&ctrl.reads_pending, &[(row.target.key.clone(), sig)]).is_empty());
    assert_eq!(settled_inbox_reads(&ctrl.reads_pending, &[(row.target.key.clone(), caught_up)]), vec![row.target.key]);
}

/// ts: a read the host refuses puts the row back in Needs you, and says so
#[test]
fn refused_read_puts_row_back_in_needs_you_and_says_so() {
    let mut ctrl = InboxTriageController::default();
    let mut row = row_for("c1");
    let sig = failed_unread_signals();
    row.read_through = Some(InboxReadBoundary {
        last_assistant_at: sig.last_assistant_at,
        last_assistant_message_id: sig.last_assistant_message_id.clone(),
    });

    let (token, _writes) = ctrl.begin_act(InboxTriageKind::Snooze, vec![row.clone()], Some(NOW + HOUR), true, NOW);
    assert_eq!(shelf_of(&ctrl, &row, sig.clone()), "hidden");

    let _ = ctrl.finish_act(
        token,
        vec![TriageWriteOutcome::Result(ChatTriageResult::Ok(ChatTriageEntry {
            revision: 2.0,
            updated_at: 10.0,
            snoozed_until: Some(NOW + HOUR),
            ..Default::default()
        }))],
        NOW,
        0,
        ClockFormat::Hour12,
    );
    ctrl.mark_read_failed(&row.target.key, "Error invoking remote method 'chats:markRead': Error: That chat is gone.");
    assert_eq!(shelf_of(&ctrl, &row, sig), "needs_you");
    assert!(ctrl.error_toasts.iter().any(|t| t == "That chat is gone."));
}

/// ts: Undo reverses the action and names the revision the action left
#[test]
fn undo_reverses_action_and_names_revision() {
    let mut ctrl = InboxTriageController::default();
    let row = row_for("c1");

    let (token, _) = ctrl.begin_act(InboxTriageKind::Done, vec![row.clone()], None, false, NOW);
    let _ = ctrl.finish_act(
        token,
        vec![TriageWriteOutcome::Result(ChatTriageResult::Ok(ChatTriageEntry {
            revision: 3.0,
            updated_at: 10.0,
            done_at: Some(10.0),
            ..Default::default()
        }))],
        NOW,
        0,
        ClockFormat::Hour12,
    );

    let toast = ctrl.triage_toast.as_ref().expect("triage toast");
    assert_eq!(toast.title, "Marked done");
    assert!(toast.has_undo);

    let (undo_token, undo_writes) = ctrl.begin_undo(NOW).expect("undo batch");
    assert_eq!(ctrl.restored_batches, vec![vec![row.target.key.clone()]]);
    assert_eq!(ctrl.entry_for(&row).and_then(|e| e.done_at), None);
    assert_eq!(undo_writes[0].row.target.chat_id, "c1");
    assert_eq!(undo_writes[0].patch, ChatTriagePatch { done: Some(false), ..Default::default() });
    assert_eq!(undo_writes[0].if_revision, 3.0);

    ctrl.finish_undo(
        undo_token,
        vec![TriageWriteOutcome::Result(ChatTriageResult::Ok(ChatTriageEntry {
            revision: 4.0,
            updated_at: 11.0,
            ..Default::default()
        }))],
    );
    assert_eq!(ctrl.entry_for(&row).and_then(|e| e.done_at), None);
    assert_eq!(ctrl.entry_for(&row).map(|e| e.revision), Some(4.0));
}

/// ts: Undo leaves a chat another device changed since, and says so
#[test]
fn undo_leaves_chat_changed_by_another_device_and_says_so() {
    let mut ctrl = InboxTriageController::default();
    let row = row_for("c1");

    let (token, _) = ctrl.begin_act(InboxTriageKind::Done, vec![row.clone()], None, false, NOW);
    let _ = ctrl.finish_act(
        token,
        vec![TriageWriteOutcome::Result(ChatTriageResult::Ok(ChatTriageEntry {
            revision: 3.0,
            updated_at: 10.0,
            done_at: Some(10.0),
            ..Default::default()
        }))],
        NOW,
        0,
        ClockFormat::Hour12,
    );

    let (undo_token, _) = ctrl.begin_undo(NOW).expect("undo");
    let other = ChatTriageEntry {
        revision: 4.0,
        updated_at: 12.0,
        done_at: Some(10.0),
        snoozed_until: Some(NOW + HOUR),
        ..Default::default()
    };
    ctrl.set_local_snapshot(HashMap::from([("c1".to_owned(), other.clone())]), None);
    ctrl.finish_undo(
        undo_token,
        vec![TriageWriteOutcome::Result(ChatTriageResult::RevisionConflict {
            entry: Some(other.clone()),
            current_revision: Some(4.0),
        })],
    );
    assert_eq!(ctrl.entry_for(&row), Some(other));
    let toast = ctrl.triage_toast.as_ref().expect("conflict toast");
    assert_eq!(toast.title, "That chat changed since, so Undo left it as it is.");
    assert!(!toast.has_undo);
}

/// ts: a stale initial unpin is refused and offers no Undo
#[test]
fn stale_initial_unpin_is_refused_and_offers_no_undo() {
    let initial = ChatTriageEntry { revision: 2.0, updated_at: 12.0, pinned_at: Some(10.0), ..Default::default() };
    let mut ctrl = InboxTriageController::new(HashMap::from([("c1".to_owned(), initial)]));
    let row = row_for("c1");

    let (token, writes) = ctrl.begin_act(InboxTriageKind::Unpin, vec![row.clone()], None, false, NOW);
    assert_eq!(writes[0].patch, ChatTriagePatch { pinned: Some(false), ..Default::default() });
    assert_eq!(writes[0].if_revision, 2.0);

    let _ = ctrl.finish_act(
        token,
        vec![TriageWriteOutcome::Result(ChatTriageResult::RevisionConflict {
            entry: None,
            current_revision: Some(3.0),
        })],
        NOW,
        0,
        ClockFormat::Hour12,
    );
    assert_eq!(ctrl.entry_for(&row).and_then(|e| e.pinned_at), Some(10.0));
    assert_eq!(ctrl.triage_toast, None);
    assert!(ctrl.error_toasts.iter().any(|t| t == "That chat changed on another device. Try again."));
}
