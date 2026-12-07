//! port-of: renderer/lib/inbox-triage.test.ts

use std::collections::{HashMap, HashSet};

use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell_core::inbox::{
    ChatTriageEntry, ChatTriagePatch, ChatTriageResult, ClockFormat, INBOX_RECENT_WINDOW_MS, INBOX_TRIAGE_UNDO_MS,
    InboxAttention, InboxSignals, InboxTriageKind, InboxTriageTarget, InboxTriageUndoBatch, InboxTriageUndoItem,
    SnoozePreset, apply_triage_signals, format_snooze_menu_time, format_snooze_status, format_snooze_until,
    group_by_host, inbox_state, inbox_triage_offer, inbox_triage_patch, inbox_triage_toast_title,
    inbox_triage_undo_conflict_text, inbox_triage_undo_writes, local_epoch_ms, merge_inbox_triage_undo, newer_triage,
    predict_triage, settled_triage_overlay_keys, snooze_options, triage_revision,
};
use aiden_shell_core::sidebar::organize::project_order_key;

const HOUR: f64 = 3_600_000.0;
const DAY: f64 = 24.0 * HOUR;

fn now_ms() -> f64 {
    local_epoch_ms(2026, 10, 31, 12, 0, 0)
}

fn target(chat_id: &str, host_id: &str) -> InboxTriageTarget {
    InboxTriageTarget {
        key: project_order_key(host_id, chat_id),
        host_id: host_id.to_owned(),
        chat_id: chat_id.to_owned(),
    }
}

fn base_signals(now: f64) -> InboxSignals {
    InboxSignals { updated_at: now - HOUR, host_online: true, ..InboxSignals::default() }
}

/// Minimal in-memory store with the exact `ChatTriageStore.set` semantics (revision check + patch).
struct MemoryTriageStore {
    chats: HashMap<String, ChatTriageEntry>,
}

impl MemoryTriageStore {
    fn new() -> Self {
        Self { chats: HashMap::new() }
    }

    fn get(&self, id: &str) -> Option<ChatTriageEntry> {
        self.chats.get(id).cloned()
    }

    fn set(&mut self, id: &str, patch: &ChatTriagePatch, now: f64, if_revision: Option<f64>) -> ChatTriageResult {
        let before = self.chats.get(id).cloned();
        let current_rev = triage_revision(before.as_ref());
        if let Some(expected) = if_revision
            && expected != current_rev
        {
            return ChatTriageResult::RevisionConflict { entry: before, current_revision: Some(current_rev) };
        }
        let next = predict_triage(before.as_ref(), patch, now);
        self.chats.insert(id.to_owned(), next.clone());
        ChatTriageResult::Ok(next)
    }
}

/// ts: the optimistic entry is the one the host's store writes
#[test]
fn optimistic_entry_matches_hosts_store() {
    let mut now = now_ms();
    let mut store = MemoryTriageStore::new();
    let steps = vec![
        inbox_triage_patch(InboxTriageKind::Pin, None),
        inbox_triage_patch(InboxTriageKind::Done, None),
        inbox_triage_patch(InboxTriageKind::Snooze, Some(now + 5.0 * HOUR)),
        inbox_triage_patch(InboxTriageKind::Pin, None),
        ChatTriagePatch { snooze_until: Some(None), done: Some(false), ..Default::default() },
        inbox_triage_patch(InboxTriageKind::Unpin, None),
    ];
    for patch in steps {
        now += 60_000.0;
        let before = store.get("chat-1");
        let res = store.set("chat-1", &patch, now, None);
        let ChatTriageResult::Ok(entry) = res else {
            panic!("expected Ok");
        };
        assert_eq!(predict_triage(before.as_ref(), &patch, now), entry);
    }
}

/// ts: a write shows until its host reports that revision
#[test]
fn a_write_shows_until_host_reports_that_revision() {
    let now = now_ms();
    let reported = ChatTriageEntry { revision: 3.0, updated_at: now, ..Default::default() };
    let written = ChatTriageEntry { revision: 4.0, updated_at: now, done_at: Some(now), ..Default::default() };
    assert_eq!(newer_triage(Some(&reported), Some(&written)), Some(&written));
    let rev4_reported = ChatTriageEntry { revision: 4.0, updated_at: now + 1.0, ..Default::default() };
    assert_eq!(newer_triage(Some(&rev4_reported), Some(&written)).map(|e| e.updated_at), Some(now + 1.0));
    let rev6 = ChatTriageEntry { revision: 6.0, updated_at: now, ..Default::default() };
    assert_eq!(newer_triage(Some(&rev6), Some(&written)).map(|e| e.revision), Some(6.0));
    assert_eq!(newer_triage(None, Some(&written)), Some(&written));
    assert_eq!(newer_triage(Some(&reported), None), Some(&reported));
}

/// ts: each action moves its row the moment it is predicted
#[test]
fn each_action_moves_its_row_the_moment_it_is_predicted() {
    let now = now_ms();
    let placed = |patch: ChatTriagePatch, mut sig: InboxSignals| {
        let entry = predict_triage(None, &patch, now);
        apply_triage_signals(&mut sig, Some(&entry));
        inbox_state(&sig, now, DAY, false).shelf.as_str()
    };
    assert_eq!(placed(inbox_triage_patch(InboxTriageKind::Pin, None), base_signals(now)), "pinned");
    assert_eq!(
        placed(
            inbox_triage_patch(InboxTriageKind::Done, None),
            InboxSignals { unread: true, last_assistant_at: Some(now - HOUR), ..base_signals(now) }
        ),
        "hidden"
    );
    assert_eq!(
        placed(
            inbox_triage_patch(InboxTriageKind::Snooze, Some(now + HOUR)),
            InboxSignals { unread: true, ..base_signals(now) }
        ),
        "hidden"
    );

    let done = predict_triage(None, &ChatTriagePatch { done: Some(true), ..Default::default() }, now - HOUR);
    let mut sig = InboxSignals { unread: true, ..base_signals(now) };
    let undone = predict_triage(Some(&done), &inbox_triage_patch(InboxTriageKind::Undone, None), now);
    apply_triage_signals(&mut sig, Some(&undone));
    assert_eq!(inbox_state(&sig, now, DAY, false).shelf.as_str(), "updates");

    let snoozed = predict_triage(
        None,
        &ChatTriagePatch { snooze_until: Some(Some(now + HOUR)), ..Default::default() },
        now - HOUR,
    );
    let mut sig2 = InboxSignals { unread: true, ..base_signals(now) };
    let unsnoozed = predict_triage(Some(&snoozed), &inbox_triage_patch(InboxTriageKind::Unsnooze, None), now);
    apply_triage_signals(&mut sig2, Some(&unsnoozed));
    assert_eq!(inbox_state(&sig2, now, DAY, false).shelf.as_str(), "updates");
}

/// ts: a row offers Mark done and Snooze only where they move it
#[test]
fn a_row_offers_mark_done_and_snooze_only_where_they_move_it() {
    let now = now_ms();
    let rows: Vec<(&str, InboxSignals)> = vec![
        ("update", InboxSignals { unread: true, last_assistant_at: Some(now - HOUR), ..base_signals(now) }),
        ("earlier", base_signals(now)),
        ("pinned", InboxSignals { pinned_at: Some(now - 2.0 * HOUR), ..base_signals(now) }),
        (
            "unread failure",
            InboxSignals { failed: true, unread: true, last_assistant_at: Some(now - HOUR), ..base_signals(now) },
        ),
        (
            "open failure",
            InboxSignals {
                failed: true,
                unread: true,
                is_open: true,
                last_assistant_at: Some(now - HOUR),
                ..base_signals(now)
            },
        ),
        ("approval", InboxSignals { row_state: ChatRowState::NeedsApproval, unread: true, ..base_signals(now) }),
        ("question", InboxSignals { row_state: ChatRowState::NeedsInput, ..base_signals(now) }),
        ("running", InboxSignals { row_state: ChatRowState::Working, ..base_signals(now) }),
        ("detached", InboxSignals { attention: Some(InboxAttention::Detached), ..base_signals(now) }),
    ];
    for (name, base) in &rows {
        let offer = inbox_triage_offer(base, now);
        for patch in [
            inbox_triage_patch(InboxTriageKind::Done, None),
            inbox_triage_patch(InboxTriageKind::Snooze, Some(now + HOUR)),
        ] {
            let mut after = base.clone();
            if offer.also_mark_read {
                after.unread = false;
            }
            let entry = predict_triage(None, &patch, now);
            apply_triage_signals(&mut after, Some(&entry));
            let shelf = inbox_state(&after, now, DAY, false).shelf.as_str();
            if offer.done_and_snooze {
                assert_eq!(shelf, "hidden", "{name}");
            } else {
                assert_ne!(shelf, "hidden", "{name}");
            }
        }
    }
    let failure = &rows[3].1;
    assert!(inbox_triage_offer(failure, now).also_mark_read);
    let mut failure_done = failure.clone();
    apply_triage_signals(
        &mut failure_done,
        Some(&predict_triage(None, &ChatTriagePatch { done: Some(true), ..Default::default() }, now)),
    );
    assert_eq!(inbox_state(&failure_done, now, INBOX_RECENT_WINDOW_MS, false).shelf.as_str(), "needs_you");
    assert!(!inbox_triage_offer(&rows[0].1, now).also_mark_read);
    assert!(!inbox_triage_offer(&rows[4].1, now).also_mark_read);
}

/// ts: a Done or snoozed row's menu reads Mark not done or Unsnooze
#[test]
fn done_or_snoozed_rows_menu_reads_mark_not_done_or_unsnooze() {
    let now = now_ms();
    let offer = |entry: &ChatTriageEntry, mut sig: InboxSignals, at: f64| {
        apply_triage_signals(&mut sig, Some(entry));
        inbox_triage_offer(&sig, at)
    };
    let done = predict_triage(None, &ChatTriagePatch { done: Some(true), ..Default::default() }, now - HOUR);
    let o = offer(&done, base_signals(now), now);
    assert_eq!((o.done, o.snoozed), (true, false));
    assert!(!offer(&done, InboxSignals { last_assistant_at: Some(now), ..base_signals(now) }, now).done);

    let snoozed = predict_triage(
        None,
        &ChatTriagePatch { snooze_until: Some(Some(now + HOUR)), ..Default::default() },
        now - HOUR,
    );
    let os = offer(&snoozed, base_signals(now), now);
    assert_eq!((os.done, os.snoozed), (false, true));

    let woke = predict_triage(
        None,
        &ChatTriagePatch { snooze_until: Some(Some(now - 1.0 + HOUR)), ..Default::default() },
        now - 2.0 * HOUR,
    );
    assert!(!offer(&woke, base_signals(now), now + HOUR).snoozed);
}

/// ts: a row held by a wait or a run still offers Unsnooze, so it stays once the wait ends
#[test]
fn row_held_by_wait_or_run_still_offers_unsnooze() {
    let now = now_ms();
    let snoozed = predict_triage(
        None,
        &ChatTriagePatch { snooze_until: Some(Some(now + 3.0 * HOUR)), ..Default::default() },
        now - HOUR,
    );
    for held in [
        InboxSignals { row_state: ChatRowState::NeedsApproval, unread: true, ..base_signals(now) },
        InboxSignals { row_state: ChatRowState::Working, unread: true, ..base_signals(now) },
        InboxSignals { attention: Some(InboxAttention::Detached), unread: true, ..base_signals(now) },
    ] {
        let mut s = held;
        apply_triage_signals(&mut s, Some(&snoozed));
        let o = inbox_triage_offer(&s, now);
        assert_eq!((o.done_and_snooze, o.snoozed), (false, true));
    }
    let later = |entry: &ChatTriageEntry| {
        let mut s = InboxSignals { unread: true, last_assistant_at: Some(now), ..base_signals(now) };
        apply_triage_signals(&mut s, Some(entry));
        inbox_state(&s, now + HOUR, DAY, false).shelf.as_str()
    };
    assert_eq!(later(&snoozed), "hidden");
    let unsnoozed = predict_triage(Some(&snoozed), &inbox_triage_patch(InboxTriageKind::Unsnooze, None), now);
    assert_eq!(later(&unsnoozed), "updates");
}

/// ts: actions of one kind inside the Undo window merge into one batch
#[test]
fn actions_of_one_kind_inside_undo_window_merge() {
    let now = now_ms();
    let first = InboxTriageUndoBatch {
        kind: InboxTriageKind::Done,
        items: vec![InboxTriageUndoItem {
            target: target("a", "local"),
            before: None,
            last_assistant_at: None,
            patch: ChatTriagePatch { done: Some(true), ..Default::default() },
            revision: 1.0,
        }],
        at: now,
        until: None,
    };
    let second = InboxTriageUndoBatch {
        kind: InboxTriageKind::Done,
        items: vec![InboxTriageUndoItem {
            target: target("b", "studio"),
            before: Some(ChatTriageEntry { revision: 4.0, updated_at: 0.0, ..Default::default() }),
            last_assistant_at: None,
            patch: ChatTriagePatch { done: Some(true), ..Default::default() },
            revision: 5.0,
        }],
        at: now + 2_000.0,
        until: None,
    };
    let third = InboxTriageUndoBatch {
        kind: InboxTriageKind::Done,
        items: vec![InboxTriageUndoItem {
            target: target("c", "local"),
            before: None,
            last_assistant_at: None,
            patch: ChatTriagePatch { done: Some(true), ..Default::default() },
            revision: 1.0,
        }],
        at: now + 4_000.0,
        until: None,
    };
    let merged = merge_inbox_triage_undo(Some(&merge_inbox_triage_undo(Some(&first), second.clone())), third);
    assert_eq!(merged.items.iter().map(|i| i.target.chat_id.as_str()).collect::<Vec<_>>(), vec!["a", "b", "c"]);
    assert_eq!(
        inbox_triage_toast_title(merged.kind, merged.items.len(), merged.until, |v| v.to_string()),
        "3 chats marked done"
    );

    let mut diff_kind = second.clone();
    diff_kind.kind = InboxTriageKind::Pin;
    assert_eq!(merge_inbox_triage_undo(Some(&first), diff_kind).items.len(), 1);
    let mut late = second;
    late.at = now + INBOX_TRIAGE_UNDO_MS;
    assert_eq!(merge_inbox_triage_undo(Some(&first), late).items.len(), 1);
}

/// ts: Undo restores a chat acted on twice to how it was before both
#[test]
fn undo_restores_chat_acted_on_twice_to_initial_state() {
    let now = now_ms();
    let before =
        ChatTriageEntry { revision: 2.0, updated_at: 0.0, snoozed_until: Some(now + 2.0 * HOUR), ..Default::default() };
    let first = InboxTriageUndoBatch {
        kind: InboxTriageKind::Snooze,
        items: vec![InboxTriageUndoItem {
            target: target("a", "local"),
            before: Some(before),
            last_assistant_at: None,
            patch: ChatTriagePatch { snooze_until: Some(Some(now + HOUR)), ..Default::default() },
            revision: 3.0,
        }],
        at: now,
        until: Some(now + HOUR),
    };
    let second = InboxTriageUndoBatch {
        kind: InboxTriageKind::Snooze,
        items: vec![InboxTriageUndoItem {
            target: target("a", "local"),
            before: Some(ChatTriageEntry { revision: 3.0, updated_at: now, ..Default::default() }),
            last_assistant_at: None,
            patch: ChatTriagePatch { snooze_until: Some(Some(now + 3.0 * HOUR)), ..Default::default() },
            revision: 4.0,
        }],
        at: now + 1_000.0,
        until: Some(now + 3.0 * HOUR),
    };
    let merged = merge_inbox_triage_undo(Some(&first), second);
    assert_eq!(merged.items.len(), 1);
    assert_eq!(
        inbox_triage_toast_title(merged.kind, merged.items.len(), merged.until, |at| {
            if at == now + 3.0 * HOUR { "3 PM".to_owned() } else { "?".to_owned() }
        }),
        "Snoozed until 3 PM"
    );
    let writes = inbox_triage_undo_writes(&merged);
    assert_eq!(writes[0].patch, ChatTriagePatch { snooze_until: Some(Some(now + 2.0 * HOUR)), ..Default::default() });
    assert_eq!(writes[0].if_revision, 4.0);
}

/// ts: the Undo toast names a snooze time only when every merged chat wakes then
#[test]
fn undo_toast_names_snooze_time_only_when_all_agree() {
    let now = now_ms();
    let snooze = |id: &str, until: f64, at: f64| InboxTriageUndoBatch {
        kind: InboxTriageKind::Snooze,
        items: vec![InboxTriageUndoItem {
            target: target(id, "local"),
            before: None,
            last_assistant_at: None,
            patch: ChatTriagePatch { snooze_until: Some(Some(until)), ..Default::default() },
            revision: 1.0,
        }],
        at,
        until: Some(until),
    };
    let same = merge_inbox_triage_undo(Some(&snooze("a", now + HOUR, now)), snooze("b", now + HOUR, now + 1_000.0));
    assert_eq!(
        inbox_triage_toast_title(same.kind, same.items.len(), same.until, |_| "1 PM".to_owned()),
        "2 chats snoozed"
    );
    assert_eq!(same.until, Some(now + HOUR));

    let mixed =
        merge_inbox_triage_undo(Some(&snooze("a", now + HOUR, now)), snooze("b", now + 4.0 * HOUR, now + 1_000.0));
    assert_eq!(mixed.until, None);
    let aligned = merge_inbox_triage_undo(Some(&mixed), snooze("a", now + 4.0 * HOUR, now + 2_000.0));
    assert_eq!(aligned.until, Some(now + 4.0 * HOUR));
}

/// ts: Undo lands only where nothing changed since, by the store's ifRevision
#[test]
fn undo_lands_only_where_nothing_changed_since() {
    let now = now_ms();
    let mut store = MemoryTriageStore::new();
    let ChatTriageResult::Ok(done) =
        store.set("a", &ChatTriagePatch { done: Some(true), ..Default::default() }, now, None)
    else {
        panic!()
    };
    let ChatTriageResult::Ok(pinned) =
        store.set("b", &ChatTriagePatch { pinned: Some(true), ..Default::default() }, now, None)
    else {
        panic!()
    };
    let _ = store.set("a", &ChatTriagePatch { pinned: Some(true), ..Default::default() }, now, None);

    let batch = InboxTriageUndoBatch {
        kind: InboxTriageKind::Done,
        items: vec![
            InboxTriageUndoItem {
                target: target("a", "local"),
                before: None,
                last_assistant_at: None,
                patch: ChatTriagePatch { done: Some(true), ..Default::default() },
                revision: done.revision,
            },
            InboxTriageUndoItem {
                target: target("b", "local"),
                before: None,
                last_assistant_at: None,
                patch: ChatTriagePatch { pinned: Some(true), ..Default::default() },
                revision: pinned.revision,
            },
        ],
        at: now,
        until: None,
    };
    let codes: Vec<&str> = inbox_triage_undo_writes(&batch)
        .into_iter()
        .map(|w| match store.set(&w.target.chat_id, &w.patch, now, Some(w.if_revision)) {
            ChatTriageResult::Ok(_) => "ok",
            ChatTriageResult::RevisionConflict { .. } => "revision_conflict",
            ChatTriageResult::Invalid => "invalid",
        })
        .collect();
    assert_eq!(codes, vec!["revision_conflict", "ok"]);
    assert!(store.get("a").and_then(|e| e.done_at).is_some());
    assert!(store.get("b").and_then(|e| e.pinned_at).is_none());
    assert_eq!(inbox_triage_undo_conflict_text(1, 2), "1 chat changed since, so Undo left it as it is.");
}

/// ts: Undo of Done on a chat newer output had reopened puts it back where it was, not hidden again
#[test]
fn undo_of_done_on_reopened_chat_puts_it_back_not_hidden() {
    let mut now = 1_000.0;
    let mut store = MemoryTriageStore::new();
    let shelf = |entry: Option<&ChatTriageEntry>, last_assistant_at: f64, at: f64| {
        let mut s = InboxSignals { unread: true, last_assistant_at: Some(last_assistant_at), ..base_signals(at) };
        apply_triage_signals(&mut s, entry);
        inbox_state(&s, at, DAY, false).shelf.as_str()
    };
    assert!(matches!(
        store.set("a", &ChatTriagePatch { done: Some(true), ..Default::default() }, now, None),
        ChatTriageResult::Ok(_)
    ));
    let reply = 2_000.0;
    now = 2_500.0;
    let before = store.get("a");
    assert_eq!(shelf(before.as_ref(), reply, now), "updates");
    now = 3_000.0;
    let ChatTriageResult::Ok(done) =
        store.set("a", &ChatTriagePatch { done: Some(true), ..Default::default() }, now, None)
    else {
        panic!()
    };
    assert_ne!(shelf(Some(&done), reply, now), "updates");
    now = 4_000.0;
    let writes = inbox_triage_undo_writes(&InboxTriageUndoBatch {
        kind: InboxTriageKind::Done,
        items: vec![InboxTriageUndoItem {
            target: target("a", "local"),
            before,
            last_assistant_at: Some(reply),
            patch: ChatTriagePatch { done: Some(true), ..Default::default() },
            revision: done.revision,
        }],
        at: 3_000.0,
        until: None,
    });
    let ChatTriageResult::Ok(undone) = store.set("a", &writes[0].patch, now, Some(writes[0].if_revision)) else {
        panic!()
    };
    assert_eq!(shelf(Some(&undone), reply, now), "updates");

    now = 5_000.0;
    let ChatTriageResult::Ok(original) =
        store.set("b", &ChatTriagePatch { done: Some(true), ..Default::default() }, now, None)
    else {
        panic!()
    };
    now = 6_000.0;
    let ChatTriageResult::Ok(reopened) =
        store.set("b", &ChatTriagePatch { done: Some(false), ..Default::default() }, now, Some(original.revision))
    else {
        panic!()
    };
    let held = inbox_triage_undo_writes(&InboxTriageUndoBatch {
        kind: InboxTriageKind::Undone,
        items: vec![InboxTriageUndoItem {
            target: target("b", "local"),
            before: Some(original),
            last_assistant_at: Some(4_500.0),
            patch: ChatTriagePatch { done: Some(false), ..Default::default() },
            revision: reopened.revision,
        }],
        at: now,
        until: None,
    });
    now = 8_000.0;
    let ChatTriageResult::Ok(restored) = store.set("b", &held[0].patch, now, Some(held[0].if_revision)) else {
        panic!()
    };
    assert_eq!(restored.done_at, Some(5_000.0));
    assert_eq!(shelf(Some(&restored), 7_000.0, now), "updates");
}

/// ts: writes group by host in first-seen order
#[test]
fn writes_group_by_host_in_first_seen_order() {
    let writes = vec![target("a", "local"), target("b", "studio"), target("c", "local"), target("d", "studio")];
    let groups = group_by_host(writes, |t| t.host_id.as_str());
    assert_eq!(groups.keys().map(String::as_str).collect::<Vec<_>>(), vec!["local", "studio"]);
    assert_eq!(groups.get("studio").unwrap().iter().map(|t| t.chat_id.as_str()).collect::<Vec<_>>(), vec!["b", "d"]);
}

/// ts: the toast names a snooze's end by day
#[test]
fn toast_names_snooze_end_by_day() {
    let now = now_ms();
    let at = |days: i64, hour: u32| local_epoch_ms(2026, 10, 31, hour, 0, 0) + days as f64 * DAY;
    let today = format_snooze_until(at(0, 18), now, 0, ClockFormat::Hour12);
    assert!(!today.contains("tomorrow") && !today.contains("day"));
    assert_eq!(format_snooze_until(at(1, 9), now, 0, ClockFormat::Hour12), "tomorrow, 9:00 AM");
    assert_eq!(format_snooze_until(at(2, 9), now, 0, ClockFormat::Hour12), "Monday, 9:00 AM");
    assert_eq!(format_snooze_until(at(9, 9), now, 0, ClockFormat::Hour12), "Mon, Nov 9, 9:00 AM");
}

/// ts: the Snooze menu's trailing time never repeats the preset's day
#[test]
fn snooze_menus_trailing_time_never_repeats_presets_day() {
    let now = now_ms();
    let at = |days: i64, hour: u32| local_epoch_ms(2026, 10, 31, hour, 0, 0) + days as f64 * DAY;
    assert_eq!(format_snooze_menu_time(at(0, 18), now, 0, ClockFormat::Hour12), "6:00 PM");
    assert_eq!(format_snooze_menu_time(at(1, 9), now, 0, ClockFormat::Hour12), "Sun 9:00 AM");
    assert_eq!(format_snooze_menu_time(at(2, 9), now, 0, ClockFormat::Hour12), "Mon 9:00 AM");
    assert_eq!(format_snooze_menu_time(at(9, 9), now, 0, ClockFormat::Hour12), "Nov 9, 9:00 AM");
}

/// ts: a snoozed row's status is short beside its workspace
#[test]
fn snoozed_rows_status_is_short_beside_workspace() {
    let now = now_ms();
    let at = |days: i64, hour: u32, minute: u32| local_epoch_ms(2026, 10, 31, hour, minute, 0) + days as f64 * DAY;
    assert_eq!(format_snooze_status(at(0, 13, 42), now, 0, ClockFormat::Hour12), "1:42 PM");
    assert_eq!(format_snooze_status(at(0, 18, 0), now, 0, ClockFormat::Hour12), "6 PM");
    assert_eq!(format_snooze_status(at(2, 9, 0), now, 0, ClockFormat::Hour12), "Mon 9 AM");
    assert_eq!(format_snooze_status(at(16, 9, 0), now, 0, ClockFormat::Hour12), "Nov 16");
    assert_eq!(format_snooze_status(at(0, 18, 0), now, 0, ClockFormat::Hour24), "18:00");
    assert_eq!(format_snooze_status(at(2, 9, 0), now, 0, ClockFormat::Hour24), "Mon 09:00");
    assert_eq!(format_snooze_status(at(0, 13, 42), now, 0, ClockFormat::Hour24), "13:42");
}

/// ts: no two Snooze presets read the same time, whatever the day
#[test]
fn no_two_snooze_presets_read_the_same_time() {
    for day in 0..7u32 {
        let cases = [(8, 0, true), (16, 0, true), (16, 59, true), (17, 0, false), (17, 30, false)];
        for (hour, minute, evening_shown) in cases {
            let now = local_epoch_ms(2026, 11, 1 + day, hour, minute, 0);
            let options = snooze_options(now, 0);
            let times: Vec<String> =
                options.iter().map(|o| format_snooze_menu_time(o.until, now, 0, ClockFormat::Hour12)).collect();
            let unique: HashSet<&String> = times.iter().collect();
            assert_eq!(unique.len(), times.len(), "day={day} {hour}:{minute:02} -> {times:?}");
            assert_eq!(options.iter().any(|o| o.preset == SnoozePreset::Evening), evening_shown);
        }
    }
}

/// ts: the toast's titles and conflict notes read naturally
#[test]
fn toasts_titles_and_conflict_notes_read_naturally() {
    assert_eq!(inbox_triage_toast_title(InboxTriageKind::Pin, 1, None, |v| v.to_string()), "Pinned");
    assert_eq!(inbox_triage_toast_title(InboxTriageKind::Unpin, 2, None, |v| v.to_string()), "2 chats unpinned");
    assert_eq!(inbox_triage_toast_title(InboxTriageKind::Snooze, 4, None, |v| v.to_string()), "4 chats snoozed");
    assert_eq!(inbox_triage_undo_conflict_text(1, 1), "That chat changed since, so Undo left it as it is.");
    assert_eq!(inbox_triage_undo_conflict_text(3, 3), "Those chats changed since, so Undo left them as they are.");
    assert_eq!(inbox_triage_undo_conflict_text(2, 3), "2 chats changed since, so Undo left them as they are.");
}

/// ts: an overlay entry goes once its host reports that revision or a newer one, and stays while a host reports nothing
#[test]
fn overlay_entry_goes_once_host_reports_same_or_newer_revision() {
    let entry = |rev: f64| ChatTriageEntry {
        revision: rev,
        updated_at: 1_000.0,
        pinned_at: Some(1_000.0),
        ..Default::default()
    };
    let overlay = HashMap::from([
        (project_order_key("local", "a"), entry(3.0)),
        (project_order_key("local", "b"), entry(3.0)),
        (project_order_key("studio", "c"), entry(5.0)),
        (project_order_key("studio", "d"), entry(5.0)),
        (project_order_key("older", "e"), entry(2.0)),
    ]);
    let local = HashMap::from([("a".to_owned(), entry(3.0)), ("b".to_owned(), entry(2.0))]);
    let reported = HashMap::from([
        (project_order_key("studio", "c"), entry(6.0)),
        (project_order_key("studio", "d"), entry(4.0)),
        (project_order_key("studio", "b"), entry(9.0)),
    ]);
    let mut settled = settled_triage_overlay_keys(&overlay, Some(&local), Some(&reported));
    settled.sort();
    let mut expected = vec![project_order_key("local", "a"), project_order_key("studio", "c")];
    expected.sort();
    assert_eq!(settled, expected);
    assert!(settled_triage_overlay_keys(&overlay, None, None).is_empty());
}
