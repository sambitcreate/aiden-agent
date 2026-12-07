//! port-of: renderer/lib/sidebar-inbox.test.ts

use std::collections::HashSet;

use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell_core::inbox::{
    FreezeInboxInput, HeldInboxOrder, INBOX_RECENT_WINDOW_MS, InboxAttention, InboxDisplayOrder, InboxOptions,
    InboxRow, InboxSection, InboxSignals, freeze_inbox_order, held_earlier_more_count, inbox_display_order,
    inbox_state, organize_inbox, released_inbox_order,
};
use aiden_shell_core::sidebar::organize::project_order_key;

const MINUTE: f64 = 60_000.0;
const HOUR: f64 = 60.0 * MINUTE;
const DAY: f64 = 24.0 * HOUR;
const NOW: f64 = 1_793_448_000_000.0; // 2026-10-31T12:00:00Z

fn base_signals() -> InboxSignals {
    InboxSignals { updated_at: NOW - HOUR, host_online: true, ..InboxSignals::default() }
}

fn row(id: &str, signals: InboxSignals, host_id: &str) -> InboxRow {
    InboxRow { key: project_order_key(host_id, id), signals, data: () }
}

fn ids(rows: &[InboxRow]) -> Vec<String> {
    rows.iter().map(|entry| entry.key.split_once(':').map(|(_, id)| id).unwrap_or("").to_owned()).collect()
}

fn shown(held: &HeldInboxOrder, section: InboxSection) -> Vec<String> {
    held.section(section)
        .iter()
        .map(|entry| {
            if entry.leaving {
                format!("{}(leaving)", entry.key)
            } else if let Some(live) = entry.live_section {
                format!("{}(→{})", entry.key, live.as_str())
            } else {
                entry.key.clone()
            }
        })
        .collect()
}

fn keys_set(items: &[&str]) -> HashSet<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn vec_s(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

/// ts: each placement rule lands on its shelf
#[test]
fn each_placement_rule_lands_on_its_shelf() {
    let cases: Vec<(&str, InboxSignals, &str, u8)> = vec![
        ("approval", InboxSignals { row_state: ChatRowState::NeedsApproval, ..base_signals() }, "needs_you", 0),
        ("question", InboxSignals { row_state: ChatRowState::NeedsInput, ..base_signals() }, "needs_you", 1),
        ("unread failure", InboxSignals { failed: true, unread: true, ..base_signals() }, "needs_you", 2),
        ("detached", InboxSignals { attention: Some(InboxAttention::Detached), ..base_signals() }, "needs_you", 3),
        (
            "interrupted",
            InboxSignals { attention: Some(InboxAttention::Interrupted), ..base_signals() },
            "needs_you",
            3,
        ),
        ("working", InboxSignals { row_state: ChatRowState::Working, ..base_signals() }, "working", 0),
        ("pinned", InboxSignals { pinned_at: Some(NOW - DAY), ..base_signals() }, "pinned", 0),
        ("unread", InboxSignals { unread: true, ..base_signals() }, "updates", 0),
        ("read and recent", base_signals(), "earlier", 0),
        ("read and old", InboxSignals { updated_at: NOW - 8.0 * DAY, ..base_signals() }, "hidden", 0),
    ];
    for (label, sig, shelf, tier) in cases {
        let p = inbox_state(&sig, NOW, INBOX_RECENT_WINDOW_MS, false);
        assert_eq!((p.shelf.as_str(), p.tier), (shelf, tier), "{label}");
    }
}

/// ts: a read failure is not urgent, and a failed run that is working again is working
#[test]
fn a_read_failure_is_not_urgent_and_working_failed_is_working() {
    let read_fail = InboxSignals { failed: true, ..base_signals() };
    assert_eq!(inbox_state(&read_fail, NOW, INBOX_RECENT_WINDOW_MS, false).shelf.as_str(), "earlier");
    let working_fail = InboxSignals { failed: true, unread: true, row_state: ChatRowState::Working, ..base_signals() };
    assert_eq!(inbox_state(&working_fail, NOW, INBOX_RECENT_WINDOW_MS, false).shelf.as_str(), "working");
}

/// ts: the open chat is never unread and stays listed however old
#[test]
fn the_open_chat_is_never_unread_and_stays_listed_however_old() {
    assert_eq!(
        inbox_state(
            &InboxSignals { unread: true, is_open: true, ..base_signals() },
            NOW,
            INBOX_RECENT_WINDOW_MS,
            false
        )
        .shelf
        .as_str(),
        "earlier"
    );
    assert_eq!(
        inbox_state(
            &InboxSignals { failed: true, unread: true, is_open: true, ..base_signals() },
            NOW,
            INBOX_RECENT_WINDOW_MS,
            false
        )
        .shelf
        .as_str(),
        "earlier"
    );
    assert_eq!(
        inbox_state(
            &InboxSignals { is_open: true, updated_at: NOW - 30.0 * DAY, ..base_signals() },
            NOW,
            INBOX_RECENT_WINDOW_MS,
            false
        )
        .shelf
        .as_str(),
        "earlier"
    );
}

/// ts: the recent window is a parameter
#[test]
fn the_recent_window_is_a_parameter() {
    let two_days_old = InboxSignals { updated_at: NOW - 2.0 * DAY, ..base_signals() };
    assert_eq!(inbox_state(&two_days_old, NOW, DAY, false).shelf.as_str(), "hidden");
    assert_eq!(inbox_state(&two_days_old, NOW, 3.0 * DAY, false).shelf.as_str(), "earlier");
    assert_eq!(
        inbox_state(
            &InboxSignals { updated_at: NOW - 7.0 * DAY, ..base_signals() },
            NOW,
            INBOX_RECENT_WINDOW_MS,
            false
        )
        .shelf
        .as_str(),
        "earlier"
    );
}

/// ts: Done hides a chat until newer output arrives
#[test]
fn done_hides_a_chat_until_newer_output_arrives() {
    let done_at = NOW - 2.0 * HOUR;
    assert_eq!(
        inbox_state(
            &InboxSignals { done_at: Some(done_at), last_assistant_at: Some(done_at - MINUTE), ..base_signals() },
            NOW,
            INBOX_RECENT_WINDOW_MS,
            false
        )
        .shelf
        .as_str(),
        "hidden"
    );
    assert_eq!(
        inbox_state(
            &InboxSignals { done_at: Some(done_at), last_assistant_at: Some(done_at), ..base_signals() },
            NOW,
            INBOX_RECENT_WINDOW_MS,
            false
        )
        .shelf
        .as_str(),
        "hidden"
    );
    assert_eq!(
        inbox_state(&InboxSignals { done_at: Some(done_at), ..base_signals() }, NOW, INBOX_RECENT_WINDOW_MS, false)
            .shelf
            .as_str(),
        "hidden"
    );
    assert_eq!(
        inbox_state(
            &InboxSignals {
                done_at: Some(done_at),
                last_assistant_at: Some(done_at + MINUTE),
                unread: true,
                ..base_signals()
            },
            NOW,
            INBOX_RECENT_WINDOW_MS,
            false
        )
        .shelf
        .as_str(),
        "updates"
    );
}

/// ts: a snooze hides until it expires, and prompts or failures wake it early
#[test]
fn snooze_hides_until_expiry_and_prompts_or_failures_wake_it_early() {
    let snoozed_until = NOW + HOUR;
    assert_eq!(
        inbox_state(
            &InboxSignals { snoozed_until: Some(snoozed_until), unread: true, ..base_signals() },
            NOW,
            INBOX_RECENT_WINDOW_MS,
            false
        )
        .shelf
        .as_str(),
        "hidden"
    );
    assert_eq!(
        inbox_state(
            &InboxSignals { snoozed_until: Some(snoozed_until), unread: true, ..base_signals() },
            snoozed_until,
            INBOX_RECENT_WINDOW_MS,
            false
        )
        .shelf
        .as_str(),
        "updates"
    );
    assert_eq!(
        inbox_state(
            &InboxSignals {
                snoozed_until: Some(snoozed_until),
                row_state: ChatRowState::NeedsApproval,
                ..base_signals()
            },
            NOW,
            INBOX_RECENT_WINDOW_MS,
            false
        )
        .shelf
        .as_str(),
        "needs_you"
    );
    assert_eq!(
        inbox_state(
            &InboxSignals { snoozed_until: Some(snoozed_until), failed: true, unread: true, ..base_signals() },
            NOW,
            INBOX_RECENT_WINDOW_MS,
            false
        )
        .shelf
        .as_str(),
        "needs_you"
    );
    assert_eq!(
        inbox_state(
            &InboxSignals { done_at: Some(NOW), row_state: ChatRowState::NeedsInput, ..base_signals() },
            NOW,
            INBOX_RECENT_WINDOW_MS,
            false
        )
        .shelf
        .as_str(),
        "needs_you"
    );
}

/// ts: Needs you orders by tier, then the longest wait, falling back to updatedAt
#[test]
fn needs_you_orders_by_tier_then_longest_wait_falling_back_to_updated_at() {
    let organized = organize_inbox(
        &[
            row(
                "failed-new",
                InboxSignals { failed: true, unread: true, updated_at: NOW - MINUTE, ..base_signals() },
                "local",
            ),
            row(
                "question",
                InboxSignals {
                    row_state: ChatRowState::NeedsInput,
                    attention_since: Some(NOW - 5.0 * MINUTE),
                    ..base_signals()
                },
                "local",
            ),
            row(
                "approval-recent",
                InboxSignals {
                    row_state: ChatRowState::NeedsApproval,
                    attention_since: Some(NOW - MINUTE),
                    ..base_signals()
                },
                "local",
            ),
            row(
                "interrupted",
                InboxSignals {
                    attention: Some(InboxAttention::Interrupted),
                    attention_since: Some(NOW - 3.0 * DAY),
                    ..base_signals()
                },
                "local",
            ),
            row(
                "approval-remote",
                InboxSignals {
                    row_state: ChatRowState::NeedsApproval,
                    updated_at: NOW - 20.0 * MINUTE,
                    ..base_signals()
                },
                "mac-2",
            ),
            row(
                "approval-old",
                InboxSignals {
                    row_state: ChatRowState::NeedsApproval,
                    attention_since: Some(NOW - 30.0 * MINUTE),
                    ..base_signals()
                },
                "local",
            ),
            row(
                "failed-old",
                InboxSignals { failed: true, unread: true, updated_at: NOW - 2.0 * HOUR, ..base_signals() },
                "local",
            ),
        ],
        NOW,
        InboxOptions::default(),
    );
    assert_eq!(
        ids(&organized.needs_you),
        vec![
            "approval-old",
            "approval-remote",
            "approval-recent",
            "question",
            "failed-old",
            "failed-new",
            "interrupted"
        ]
    );
}

/// ts: every other shelf follows its own order
#[test]
fn every_other_shelf_follows_its_own_order() {
    let organized = organize_inbox(
        &[
            row("pin-old", InboxSignals { pinned_at: Some(NOW - 3.0 * DAY), ..base_signals() }, "local"),
            row("pin-new", InboxSignals { pinned_at: Some(NOW - DAY), ..base_signals() }, "local"),
            row(
                "update-old",
                InboxSignals { unread: true, last_assistant_at: Some(NOW - 3.0 * HOUR), ..base_signals() },
                "local",
            ),
            row(
                "update-new",
                InboxSignals { unread: true, last_assistant_at: Some(NOW - MINUTE), ..base_signals() },
                "local",
            ),
            row("earlier-old", InboxSignals { updated_at: NOW - 2.0 * DAY, ..base_signals() }, "local"),
            row("earlier-new", InboxSignals { updated_at: NOW - MINUTE, ..base_signals() }, "local"),
            row(
                "work-late",
                InboxSignals { row_state: ChatRowState::Working, run_started_at: Some(NOW - MINUTE), ..base_signals() },
                "local",
            ),
            row(
                "work-early",
                InboxSignals { row_state: ChatRowState::Working, run_started_at: Some(NOW - HOUR), ..base_signals() },
                "local",
            ),
        ],
        NOW,
        InboxOptions::default(),
    );
    assert_eq!(ids(&organized.pinned), vec!["pin-new", "pin-old"]);
    assert_eq!(ids(&organized.updates), vec!["update-new", "update-old"]);
    assert_eq!(ids(&organized.earlier), vec!["earlier-new", "earlier-old"]);
    assert_eq!(ids(&organized.working), vec!["work-early", "work-late"]);
}

/// ts: ties break on the host-qualified key, whatever the input order
#[test]
fn ties_break_on_host_qualified_key_whatever_input_order() {
    let tied = vec![
        row("b", InboxSignals { updated_at: NOW - HOUR, ..base_signals() }, "local"),
        row("a", InboxSignals { updated_at: NOW - HOUR, ..base_signals() }, "mac-2"),
        row("a", InboxSignals { updated_at: NOW - HOUR, ..base_signals() }, "local"),
    ];
    let expected = vec!["local:a", "local:b", "mac-2:a"];
    assert_eq!(
        organize_inbox(&tied, NOW, InboxOptions::default()).earlier.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
        expected
    );
    let rev: Vec<_> = tied.into_iter().rev().collect();
    assert_eq!(
        organize_inbox(&rev, NOW, InboxOptions::default()).earlier.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
        expected
    );
}

/// ts: Earlier is capped with a Show more count, and hidden rows are counted
#[test]
fn earlier_is_capped_with_show_more_count_and_hidden_rows_counted() {
    let mut rows: Vec<InboxRow> = (0..23)
        .map(|i| {
            row(
                &format!("chat-{i:02}"),
                InboxSignals { updated_at: NOW - (i + 1) as f64 * MINUTE, ..base_signals() },
                "local",
            )
        })
        .collect();
    rows.push(row("stale", InboxSignals { updated_at: NOW - 9.0 * DAY, ..base_signals() }, "local"));
    rows.push(row("done", InboxSignals { done_at: Some(NOW), ..base_signals() }, "local"));

    let capped = organize_inbox(&rows, NOW, InboxOptions::default());
    assert_eq!(capped.earlier.len(), 20);
    assert_eq!(&ids(&capped.earlier)[18..], &["chat-18", "chat-19"]);
    assert_eq!(capped.earlier_more_count, 3);
    assert_eq!(capped.hidden_count, 2);

    let all = organize_inbox(&rows, NOW, InboxOptions { show_all_earlier: true, ..InboxOptions::default() });
    assert_eq!(all.earlier.len(), 23);
    assert_eq!(all.earlier_more_count, 0);
    assert_eq!(
        organize_inbox(&rows, NOW, InboxOptions { earlier_limit: 5, ..InboxOptions::default() }).earlier_more_count,
        18
    );
}

/// ts: the open chat keeps a slot in a full Earlier without growing it
#[test]
fn the_open_chat_keeps_a_slot_in_a_full_earlier_without_growing_it() {
    let mut rows: Vec<InboxRow> = (0..25)
        .map(|i| {
            row(
                &format!("chat-{i:02}"),
                InboxSignals { updated_at: NOW - (i + 1) as f64 * MINUTE, ..base_signals() },
                "local",
            )
        })
        .collect();
    rows.push(row("open", InboxSignals { is_open: true, updated_at: NOW - 30.0 * DAY, ..base_signals() }, "local"));

    let organized = organize_inbox(&rows, NOW, InboxOptions::default());
    assert_eq!(organized.earlier.len(), 20);
    assert_eq!(&ids(&organized.earlier)[18..], &["chat-18", "open"]);
    assert_eq!(organized.earlier_more_count, 6);
    assert_eq!(
        ids(&organized.earlier_overflow),
        vec!["chat-19", "chat-20", "chat-21", "chat-22", "chat-23", "chat-24"]
    );
    let unique: HashSet<&str> =
        organized.earlier.iter().chain(organized.earlier_overflow.iter()).map(|r| r.key.as_str()).collect();
    assert_eq!(unique.len(), 26);

    let recent_rows: Vec<InboxRow> = rows
        .into_iter()
        .map(|r| {
            if r.key == "local:open" {
                row("open", InboxSignals { is_open: true, updated_at: NOW, ..base_signals() }, "local")
            } else {
                r
            }
        })
        .collect();
    let recent_open = organize_inbox(&recent_rows, NOW, InboxOptions::default());
    assert_eq!(ids(&recent_open.earlier)[0], "open");
    assert_eq!(recent_open.earlier_more_count, 6);
}

/// ts: rows from an offline host keep their place but leave the Needs you count
#[test]
fn rows_from_offline_host_keep_place_but_leave_needs_you_count() {
    let organized = organize_inbox(
        &[
            row("local-approval", InboxSignals { row_state: ChatRowState::NeedsApproval, ..base_signals() }, "local"),
            row(
                "offline-approval",
                InboxSignals { row_state: ChatRowState::NeedsApproval, host_online: false, ..base_signals() },
                "mac-2",
            ),
        ],
        NOW,
        InboxOptions::default(),
    );
    assert_eq!(organized.needs_you.len(), 2);
    assert_eq!(organized.needs_you_count, 1);
}

/// ts: a freeze appends new rows to the end of their section
#[test]
fn a_freeze_appends_new_rows_to_end_of_section() {
    let previous = released_inbox_order(&InboxDisplayOrder { updates: vec_s(&["a", "b"]), ..Default::default() });
    let next = InboxDisplayOrder { updates: vec_s(&["new", "b", "a"]), ..Default::default() };
    let held = freeze_inbox_order(&FreezeInboxInput {
        previous: &previous,
        next: &next,
        touched: &HashSet::new(),
        present: &keys_set(&["a", "b", "new"]),
        earlier_overflow: &[],
        earlier_limit: None,
    });
    assert_eq!(shown(&held, InboxSection::Updates), vec!["a", "b", "new"]);
}

/// ts: a freeze keeps a row whose state changed in its slot
#[test]
fn a_freeze_keeps_a_row_whose_state_changed_in_its_slot() {
    let previous = released_inbox_order(&InboxDisplayOrder {
        needs_you: vec_s(&["x"]),
        updates: vec_s(&["a", "b", "c"]),
        ..Default::default()
    });
    let next = InboxDisplayOrder { needs_you: vec_s(&["b", "x"]), updates: vec_s(&["a", "c"]), ..Default::default() };
    let held = freeze_inbox_order(&FreezeInboxInput {
        previous: &previous,
        next: &next,
        touched: &HashSet::new(),
        present: &keys_set(&["a", "b", "c", "x"]),
        earlier_overflow: &[],
        earlier_limit: None,
    });
    assert_eq!(shown(&held, InboxSection::Updates), vec!["a", "b(→needs_you)", "c"]);
    assert_eq!(shown(&held, InboxSection::NeedsYou), vec!["x"]);
}

/// ts: a freeze holds a row that left the list, dimmed, until it comes back
#[test]
fn a_freeze_holds_a_row_that_left_dimmed_until_it_comes_back() {
    let previous = released_inbox_order(&InboxDisplayOrder { updates: vec_s(&["a", "b", "c"]), ..Default::default() });
    let present = keys_set(&["a", "b", "c"]);
    let left = freeze_inbox_order(&FreezeInboxInput {
        previous: &previous,
        next: &InboxDisplayOrder { updates: vec_s(&["a", "c"]), ..Default::default() },
        touched: &HashSet::new(),
        present: &present,
        earlier_overflow: &[],
        earlier_limit: None,
    });
    assert_eq!(shown(&left, InboxSection::Updates), vec!["a", "b(leaving)", "c"]);
    let back = freeze_inbox_order(&FreezeInboxInput {
        previous: &left,
        next: &InboxDisplayOrder { updates: vec_s(&["b", "a", "c"]), ..Default::default() },
        touched: &HashSet::new(),
        present: &present,
        earlier_overflow: &[],
        earlier_limit: None,
    });
    assert_eq!(shown(&back, InboxSection::Updates), vec!["a", "b", "c"]);
}

/// ts: a freeze drops deleted rows at once
#[test]
fn a_freeze_drops_deleted_rows_at_once() {
    let previous = released_inbox_order(&InboxDisplayOrder { earlier: vec_s(&["a", "b", "c"]), ..Default::default() });
    let held = freeze_inbox_order(&FreezeInboxInput {
        previous: &previous,
        next: &InboxDisplayOrder { earlier: vec_s(&["a", "c"]), ..Default::default() },
        touched: &HashSet::new(),
        present: &keys_set(&["a", "c"]),
        earlier_overflow: &[],
        earlier_limit: None,
    });
    assert_eq!(shown(&held, InboxSection::Earlier), vec!["a", "c"]);
}

/// ts: a freeze places a touched row at its live position
#[test]
fn a_freeze_places_a_touched_row_at_its_live_position() {
    let previous = released_inbox_order(&InboxDisplayOrder {
        updates: vec_s(&["a", "b", "c"]),
        earlier: vec_s(&["e1", "e2"]),
        ..Default::default()
    });
    let present = keys_set(&["a", "b", "c", "e1", "e2"]);
    let held = freeze_inbox_order(&FreezeInboxInput {
        previous: &previous,
        next: &InboxDisplayOrder {
            updates: vec_s(&["a", "c"]),
            earlier: vec_s(&["e1", "b", "e2"]),
            ..Default::default()
        },
        touched: &keys_set(&["b"]),
        present: &present,
        earlier_overflow: &[],
        earlier_limit: None,
    });
    assert_eq!(shown(&held, InboxSection::Updates), vec!["a", "c"]);
    assert_eq!(shown(&held, InboxSection::Earlier), vec!["e1", "b", "e2"]);

    let top = freeze_inbox_order(&FreezeInboxInput {
        previous: &previous,
        next: &InboxDisplayOrder { updates: vec_s(&["c"]), earlier: vec_s(&["b", "e1", "e2"]), ..Default::default() },
        touched: &keys_set(&["b", "a"]),
        present: &present,
        earlier_overflow: &[],
        earlier_limit: None,
    });
    assert_eq!(shown(&top, InboxSection::Updates), vec!["c"]);
    assert_eq!(shown(&top, InboxSection::Earlier), vec!["b", "e1", "e2"]);
}

/// ts: a freeze keeps a full Earlier within its cap and counts the rest into Show more
#[test]
fn a_freeze_keeps_full_earlier_within_cap_and_counts_rest_into_show_more() {
    const LIMIT: usize = 3;
    let initial: Vec<InboxRow> = ["a", "b", "c", "d"]
        .iter()
        .enumerate()
        .map(|(i, id)| row(id, InboxSignals { updated_at: NOW - (i + 2) as f64 * MINUTE, ..base_signals() }, "local"))
        .collect();
    let before = organize_inbox(&initial, NOW, InboxOptions { earlier_limit: LIMIT, ..InboxOptions::default() });
    let previous = released_inbox_order(&inbox_display_order(&before));

    let mut live_rows = vec![row("new", InboxSignals { updated_at: NOW - MINUTE, ..base_signals() }, "local")];
    live_rows.extend(initial);
    let live = organize_inbox(&live_rows, NOW, InboxOptions { earlier_limit: LIMIT, ..InboxOptions::default() });
    let live_order = inbox_display_order(&live);
    let live_overflow: Vec<String> = live.earlier_overflow.iter().map(|r| r.key.clone()).collect();
    let present: HashSet<String> = live_rows.iter().map(|r| r.key.clone()).collect();

    let held = freeze_inbox_order(&FreezeInboxInput {
        previous: &previous,
        next: &live_order,
        touched: &HashSet::new(),
        present: &present,
        earlier_overflow: &live_overflow,
        earlier_limit: Some(LIMIT),
    });
    assert_eq!(shown(&held, InboxSection::Earlier), vec!["local:a", "local:b", "local:c"]);
    assert_eq!(held_earlier_more_count(&held, &live_order.earlier, &live_overflow), 2);

    let released = released_inbox_order(&live_order);
    assert_eq!(held_earlier_more_count(&released, &live_order.earlier, &live_overflow), live.earlier_more_count);
}

/// ts: a frozen row moving into Earlier past the cap is not shown as leaving
#[test]
fn a_frozen_row_moving_into_earlier_past_cap_is_not_shown_as_leaving() {
    let previous = released_inbox_order(&InboxDisplayOrder {
        updates: vec_s(&["u"]),
        earlier: vec_s(&["a", "b"]),
        ..Default::default()
    });
    let held = freeze_inbox_order(&FreezeInboxInput {
        previous: &previous,
        next: &InboxDisplayOrder { earlier: vec_s(&["a", "b"]), ..Default::default() },
        touched: &HashSet::new(),
        present: &keys_set(&["u", "a", "b"]),
        earlier_overflow: &vec_s(&["u"]),
        earlier_limit: Some(2),
    });
    assert_eq!(shown(&held, InboxSection::Updates), vec!["u(→earlier)"]);
    assert_eq!(shown(&held, InboxSection::Earlier), vec!["a", "b"]);
}

/// ts: the display order follows the organized sections
#[test]
fn the_display_order_follows_the_organized_sections() {
    let organized = organize_inbox(
        &[
            row(
                "w",
                InboxSignals { row_state: ChatRowState::Working, run_started_at: Some(NOW - MINUTE), ..base_signals() },
                "local",
            ),
            row("u", InboxSignals { unread: true, ..base_signals() }, "local"),
        ],
        NOW,
        InboxOptions::default(),
    );
    assert_eq!(
        inbox_display_order(&organized),
        InboxDisplayOrder { working: vec_s(&["local:w"]), updates: vec_s(&["local:u"]), ..Default::default() }
    );
}
