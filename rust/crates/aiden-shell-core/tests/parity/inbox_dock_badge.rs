//! port-of: main/services/inbox-dock-badge.test.ts

use std::collections::{HashMap, HashSet};

use aiden_json::json;
use aiden_shared::chat_row_state::{ChatReadMarkersSnapshot, ChatRowState};
use aiden_shell_core::dock_badge::{
    BadgeApp, BadgeDriverActions, InboxBadgeActivity, InboxBadgeDriver, InboxBadgeInput, InboxBadgeLocal,
    InboxBadgeLocalChat, InboxBadgePeer, InboxBadgePeerBot, InboxBadgePeerFeed, InboxBadgePeerRun,
    InboxBadgePeerStatus, InboxBadgePeerSummary, PeerConnectionKind, badge_surface_kind, handle_inbox_badge_request,
    inbox_badge_count, show_badge,
};
use aiden_shell_core::inbox::{ChatPendingAttention, ChatTriageEntry};

const HOUR: f64 = 60.0 * 60.0 * 1_000.0;
const NOW: f64 = 1_793_534_400_000.0; // 2026-11-01T12:00:00.000Z

fn local_default() -> InboxBadgeLocal {
    InboxBadgeLocal {
        chats: Vec::new(),
        workspace_ids: HashSet::from(["ws-1".to_owned()]),
        activity: InboxBadgeActivity::default(),
        markers: Some(ChatReadMarkersSnapshot {
            revision: 1.0,
            baseline_at: NOW - 10.0 * HOUR,
            read_through: Vec::new(),
            read_through_sequence: None,
        }),
        triage: HashMap::new(),
        pending: HashMap::new(),
        bots_needing_you: Vec::new(),
    }
}

fn chat(id: &str) -> InboxBadgeLocalChat {
    InboxBadgeLocalChat {
        id: id.to_owned(),
        workspace_id: Some("ws-1".to_owned()),
        bot_id: None,
        has_feature_owner: false,
        updated_at: NOW - HOUR,
        last_assistant_at: Some(NOW - HOUR),
        last_assistant_sequence: None,
        last_assistant_failed: false,
    }
}

fn status(host_id: &str, state: PeerConnectionKind, stale: bool) -> InboxBadgePeerStatus {
    InboxBadgePeerStatus { host_id: host_id.to_owned(), state, stale }
}

fn summary(id: &str) -> InboxBadgePeerSummary {
    InboxBadgePeerSummary {
        id: id.to_owned(),
        workspace_id: Some("remote-ws".to_owned()),
        row_state: ChatRowState::Idle,
        unread: false,
        last_run_failed: false,
        last_assistant_at: None,
        triage: None,
    }
}

fn approval_run(chat_id: &str) -> InboxBadgePeerRun {
    InboxBadgePeerRun { chat_id: chat_id.to_owned(), state: ChatRowState::NeedsApproval, unread: false }
}

fn count(local: &InboxBadgeLocal, peers: &[InboxBadgePeer]) -> usize {
    inbox_badge_count(&InboxBadgeInput { now: NOW, local, peers })
}

/// ts: counts this Mac's approvals, questions, detached waits, goals at Needs you, unseen failures and Bots that need you
#[test]
fn counts_this_macs_approvals_questions_detached_waits_goals_failures_and_bots() {
    let mut l = local_default();
    let mut failed = chat("failed");
    failed.last_assistant_failed = true;
    let mut read_failure = chat("read-failure");
    read_failure.last_assistant_failed = true;
    read_failure.last_assistant_at = Some(NOW - 11.0 * HOUR);
    l.chats = vec![
        chat("approval"),
        chat("question"),
        chat("detached"),
        chat("goal"),
        failed,
        chat("working"),
        chat("quiet"),
        read_failure,
    ];
    l.activity = InboxBadgeActivity {
        active_chat_ids: vec!["approval".to_owned(), "question".to_owned(), "working".to_owned()],
        approval_chat_ids: vec!["approval".to_owned()],
        input_chat_ids: vec!["question".to_owned()],
    };
    l.pending.insert(
        "detached".to_owned(),
        ChatPendingAttention {
            chat_id: "detached".to_owned(),
            kind: "detached".to_owned(),
            summary: "npm test".to_owned(),
            since: None,
            run_started_at: None,
            count: 1,
        },
    );
    l.pending.insert(
        "goal".to_owned(),
        ChatPendingAttention {
            chat_id: "goal".to_owned(),
            kind: "goal".to_owned(),
            summary: "Needs an API key".to_owned(),
            since: Some(NOW - HOUR),
            run_started_at: None,
            count: 1,
        },
    );
    l.bots_needing_you = vec!["bot-a".to_owned()];
    assert_eq!(count(&l, &[]), 6);
}

/// ts: a chat reported twice counts once, and a working run's pending entry adds nothing
#[test]
fn a_chat_reported_twice_counts_once_and_working_pending_adds_nothing() {
    let mut l = local_default();
    l.chats = vec![chat("approval"), chat("approval")];
    l.activity = InboxBadgeActivity {
        active_chat_ids: vec!["approval".to_owned()],
        approval_chat_ids: vec!["approval".to_owned()],
        input_chat_ids: Vec::new(),
    };
    l.pending.insert(
        "approval".to_owned(),
        ChatPendingAttention {
            chat_id: "approval".to_owned(),
            kind: "working".to_owned(),
            summary: String::new(),
            since: None,
            run_started_at: None,
            count: 0,
        },
    );
    l.bots_needing_you = vec!["bot-a".to_owned(), "bot-a".to_owned()];
    assert_eq!(count(&l, &[]), 2);
}

/// ts: chats of removed workspaces, Bot chats and feature-owned chats don't count
#[test]
fn chats_of_removed_workspaces_bot_chats_and_feature_owned_chats_dont_count() {
    let mut l = local_default();
    let mut gone = chat("gone");
    gone.workspace_id = Some("ws-removed".to_owned());
    gone.last_assistant_failed = true;
    let mut bot_chat = chat("bot-chat");
    bot_chat.bot_id = Some("bot-a".to_owned());
    bot_chat.last_assistant_failed = true;
    let mut feature = chat("feature");
    feature.has_feature_owner = true;
    feature.last_assistant_failed = true;
    let mut kept = chat("kept");
    kept.last_assistant_failed = true;
    l.chats = vec![gone, bot_chat, feature, kept];
    assert_eq!(count(&l, &[]), 1);
}

/// ts: Done follows the sidebar: a failure read on Done is gone, a newer one comes back, a live prompt shows through Snooze
#[test]
fn done_follows_the_sidebar_and_live_prompt_shows_through_snooze() {
    let mut l = local_default();
    let mut done_read = chat("done-read");
    done_read.last_assistant_failed = true;
    let mut done_new = chat("done-new-failure");
    done_new.last_assistant_failed = true;
    l.chats = vec![done_read, done_new, chat("snoozed-quiet"), chat("snoozed-approval")];
    l.activity = InboxBadgeActivity {
        active_chat_ids: vec!["snoozed-approval".to_owned()],
        approval_chat_ids: vec!["snoozed-approval".to_owned()],
        input_chat_ids: Vec::new(),
    };
    l.markers = Some(ChatReadMarkersSnapshot {
        revision: 2.0,
        baseline_at: NOW - 10.0 * HOUR,
        read_through: vec![("done-read".to_owned(), NOW - HOUR)],
        read_through_sequence: None,
    });
    l.triage.insert(
        "done-read".to_owned(),
        ChatTriageEntry { revision: 2.0, updated_at: NOW - HOUR, done_at: Some(NOW - HOUR), ..Default::default() },
    );
    l.triage.insert(
        "done-new-failure".to_owned(),
        ChatTriageEntry {
            revision: 2.0,
            updated_at: NOW - 2.0 * HOUR,
            done_at: Some(NOW - 2.0 * HOUR),
            ..Default::default()
        },
    );
    l.triage.insert(
        "snoozed-quiet".to_owned(),
        ChatTriageEntry {
            revision: 2.0,
            updated_at: NOW - HOUR,
            snoozed_until: Some(NOW + HOUR),
            ..Default::default()
        },
    );
    l.triage.insert(
        "snoozed-approval".to_owned(),
        ChatTriageEntry {
            revision: 2.0,
            updated_at: NOW - HOUR,
            snoozed_until: Some(NOW + HOUR),
            ..Default::default()
        },
    );
    assert_eq!(count(&l, &[]), 2);
}

/// ts: unreadable read markers make no chat an unseen failure
#[test]
fn unreadable_read_markers_make_no_chat_an_unseen_failure() {
    let mut l = local_default();
    let mut failed = chat("failed");
    failed.last_assistant_failed = true;
    l.chats = vec![failed];
    l.markers = None;
    assert_eq!(count(&l, &[]), 0);
}

/// ts: paired hosts count only while online, and their rows are keyed by host
#[test]
fn paired_hosts_count_only_while_online_and_rows_keyed_by_host() {
    let mut failed = summary("failed");
    failed.last_run_failed = true;
    failed.unread = true;
    let mut failed_read = summary("failed-read");
    failed_read.last_run_failed = true;
    failed_read.unread = false;
    let mut done = summary("done");
    done.unread = true;
    done.triage = Some(ChatTriageEntry {
        revision: 2.0,
        updated_at: NOW - HOUR,
        done_at: Some(NOW - HOUR),
        ..Default::default()
    });
    let mut no_ws = summary("no-workspace");
    no_ws.workspace_id = None;
    no_ws.row_state = ChatRowState::NeedsInput;

    let rows = InboxBadgePeerFeed {
        host_id: "mac-b".to_owned(),
        stale: false,
        summaries: vec![summary("approval"), failed, failed_read, done, no_ws],
        runs: vec![approval_run("approval")],
        bots: vec![
            InboxBadgePeerBot { id: "bot-1".to_owned(), needs_you: true, failed: false },
            InboxBadgePeerBot { id: "bot-2".to_owned(), needs_you: false, failed: true },
            InboxBadgePeerBot { id: "bot-3".to_owned(), needs_you: false, failed: false },
        ],
    };

    let online_peer =
        InboxBadgePeer { status: status("mac-b", PeerConnectionKind::Connected, false), feed: Some(rows.clone()) };
    assert_eq!(count(&local_default(), std::slice::from_ref(&online_peer)), 4);

    let mut same_ids = local_default();
    same_ids.chats = vec![chat("approval")];
    same_ids.activity = InboxBadgeActivity {
        active_chat_ids: vec!["approval".to_owned()],
        approval_chat_ids: vec!["approval".to_owned()],
        input_chat_ids: Vec::new(),
    };
    same_ids.bots_needing_you = vec!["bot-1".to_owned()];
    assert_eq!(count(&same_ids, &[online_peer]), 6);

    let mut stale_feed = rows.clone();
    stale_feed.stale = true;
    let offline = vec![
        InboxBadgePeer { status: status("mac-b", PeerConnectionKind::Backoff, false), feed: Some(rows.clone()) },
        InboxBadgePeer { status: status("mac-b", PeerConnectionKind::Blocked, false), feed: Some(rows.clone()) },
        InboxBadgePeer { status: status("mac-b", PeerConnectionKind::Connecting, false), feed: Some(rows.clone()) },
        InboxBadgePeer { status: status("mac-b", PeerConnectionKind::Connected, true), feed: Some(rows.clone()) },
        InboxBadgePeer { status: status("mac-b", PeerConnectionKind::Connected, false), feed: Some(stale_feed) },
        InboxBadgePeer { status: status("mac-b", PeerConnectionKind::Connected, false), feed: None },
        InboxBadgePeer { status: status("mac-c", PeerConnectionKind::Connected, false), feed: Some(rows) },
    ];
    for peer in offline {
        assert_eq!(count(&local_default(), &[peer]), 0);
    }
}

/// ts: a host's chat reported by both its summary and its run counts once
#[test]
fn a_hosts_chat_reported_by_summary_and_run_counts_once() {
    let mut s = summary("approval");
    s.row_state = ChatRowState::NeedsApproval;
    let rows = InboxBadgePeerFeed {
        host_id: "mac-b".to_owned(),
        stale: false,
        summaries: vec![s],
        runs: vec![approval_run("approval"), approval_run("approval")],
        bots: Vec::new(),
    };
    let peer = InboxBadgePeer { status: status("mac-b", PeerConnectionKind::Connected, false), feed: Some(rows) };
    assert_eq!(count(&local_default(), &[peer]), 1);
}

struct FakeMacApp {
    writes: Vec<String>,
}

impl BadgeApp for FakeMacApp {
    fn has_dock(&self) -> bool {
        true
    }
    fn set_dock_badge(&mut self, text: &str) {
        self.writes.push(text.to_owned());
    }
}

/// ts: the macOS surface writes the Dock text and clears it at zero
#[test]
fn the_macos_surface_writes_dock_text_and_clears_at_zero() {
    let mut app = FakeMacApp { writes: Vec::new() };
    let kind = badge_surface_kind("darwin", &app).expect("macOS surface");
    show_badge(kind, &mut app, 3);
    show_badge(kind, &mut app, 0);
    assert_eq!(app.writes, vec!["3", ""]);
}

struct FakeLinuxApp {
    counts: Vec<usize>,
}

impl BadgeApp for FakeLinuxApp {
    fn has_dock(&self) -> bool {
        true
    }
    fn set_dock_badge(&mut self, _text: &str) {
        panic!("Linux has no Dock");
    }
    fn has_badge_count(&self) -> bool {
        true
    }
    fn set_badge_count(&mut self, count: usize) -> bool {
        self.counts.push(count);
        false
    }
}

struct EmptyApp;
impl BadgeApp for EmptyApp {}

/// ts: the Linux surface sets the launcher count; other platforms have no badge
#[test]
fn the_linux_surface_sets_launcher_count_other_platforms_have_no_badge() {
    let mut app = FakeLinuxApp { counts: Vec::new() };
    let kind = badge_surface_kind("linux", &app).expect("Linux surface");
    show_badge(kind, &mut app, 2);
    show_badge(kind, &mut app, 0);
    assert_eq!(app.counts, vec![2, 0]);
    assert_eq!(badge_surface_kind("win32", &app), None);
    assert_eq!(badge_surface_kind("darwin", &EmptyApp), None);
}

/// ts: the driver stays off until enabled, coalesces changes and skips repeated writes
#[test]
fn driver_stays_off_until_enabled_coalesces_and_skips_repeated_writes() {
    let mut driver = InboxBadgeDriver::default();
    let mut shown = Vec::new();
    let mut timers = 0usize;
    let mut calls = 0usize;
    let counts = [2usize, 2, 4];

    let apply = |a: BadgeDriverActions, shown: &mut Vec<usize>, timers: &mut usize| {
        if let Some(n) = a.show {
            shown.push(n);
        }
        if a.schedule_timer {
            *timers += 1;
        }
    };

    apply(driver.invalidate(), &mut shown, &mut timers);
    assert_eq!(timers, 0, "off: nothing counted");

    apply(driver.set_enabled(true), &mut shown, &mut timers);
    apply(driver.invalidate(), &mut shown, &mut timers);
    apply(driver.invalidate(), &mut shown, &mut timers);
    assert_eq!(timers, 1, "changes coalesce into one recount");

    assert!(driver.timer_fired());
    let val = counts[calls];
    calls += 1;
    apply(driver.count_finished(Ok(val)), &mut shown, &mut timers);
    assert_eq!(shown, vec![2]);

    apply(driver.invalidate(), &mut shown, &mut timers);
    assert!(driver.timer_fired());
    let val = counts[calls];
    calls += 1;
    apply(driver.count_finished(Ok(val)), &mut shown, &mut timers);
    assert_eq!(shown, vec![2], "an unchanged count writes nothing");

    apply(driver.invalidate(), &mut shown, &mut timers);
    assert!(driver.timer_fired());
    let val = counts[calls];
    calls += 1;
    apply(driver.count_finished(Ok(val)), &mut shown, &mut timers);
    assert_eq!(shown, vec![2, 4]);
    assert_eq!(calls, 3);
}

/// ts: switching off clears the badge, even when a count was in flight
#[test]
fn switching_off_clears_badge_even_when_count_in_flight() {
    let mut driver = InboxBadgeDriver::default();
    let mut shown = Vec::new();
    let a = driver.set_enabled(true);
    assert!(a.schedule_timer);
    assert!(driver.timer_fired());

    let off = driver.set_enabled(false);
    if let Some(n) = off.show {
        shown.push(n);
    }
    let finished = driver.count_finished(Ok(5));
    if let Some(n) = finished.show {
        shown.push(n);
    }
    assert_eq!(shown, vec![0]);

    let inv = driver.invalidate();
    assert!(!inv.schedule_timer);
}

/// ts: a change during a count triggers one more count
#[test]
fn a_change_during_a_count_triggers_one_more_count() {
    let mut driver = InboxBadgeDriver::default();
    let mut shown = Vec::new();
    assert!(driver.set_enabled(true).schedule_timer);
    assert!(driver.timer_fired());

    assert!(driver.invalidate().schedule_timer);
    assert!(!driver.timer_fired(), "the second count waits for the first");

    let first_done = driver.count_finished(Ok(1));
    if let Some(n) = first_done.show {
        shown.push(n);
    }
    assert!(first_done.schedule_timer, "rescheduled after the first count");

    assert!(driver.timer_fired());
    let second_done = driver.count_finished(Ok(3));
    if let Some(n) = second_done.show {
        shown.push(n);
    }
    assert_eq!(shown, vec![1, 3]);
}

/// ts: a failed count keeps the last badge and reports each distinct failure once; dispose clears
#[test]
fn failed_count_keeps_last_badge_reports_distinct_failure_once_dispose_clears() {
    let mut driver = InboxBadgeDriver::default();
    let mut shown = Vec::new();
    let mut errors = Vec::new();

    driver.set_enabled(true);
    assert!(driver.timer_fired());
    let a = driver.count_finished(Ok(2));
    if let Some(n) = a.show {
        shown.push(n);
    }

    for _ in 0..3 {
        driver.invalidate();
        assert!(driver.timer_fired());
        let a = driver.count_finished(Err("Error: The chat summary index is too large."));
        if let Some(e) = a.report_error {
            errors.push(e);
        }
        assert_eq!(a.show, None);
    }
    assert_eq!(shown, vec![2]);
    assert_eq!(errors.len(), 1);

    driver.invalidate();
    assert!(driver.timer_fired());
    let a = driver.count_finished(Err("Error: store unavailable"));
    if let Some(e) = a.report_error {
        errors.push(e);
    }
    assert_eq!(errors.len(), 2);

    driver.invalidate();
    assert!(driver.timer_fired());
    let a = driver.count_finished(Ok(3));
    if let Some(n) = a.show {
        shown.push(n);
    }
    assert_eq!(shown, vec![2, 3]);

    driver.invalidate();
    assert!(driver.timer_fired());
    let a = driver.count_finished(Err("Error: store unavailable"));
    if let Some(e) = a.report_error {
        errors.push(e);
    }
    assert_eq!(errors.len(), 3);

    let disp = driver.dispose();
    if let Some(n) = disp.show {
        shown.push(n);
    }
    assert_eq!(shown, vec![2, 3, 0]);
    assert!(!driver.set_enabled(true).schedule_timer);
}

/// ts: only the main window's request turns the badge on or off; other senders leave it as it was
#[test]
fn only_the_main_windows_request_turns_badge_on_or_off() {
    let mut driver = InboxBadgeDriver::default();
    let mut shown = Vec::new();

    let invoke = |driver: &mut InboxBadgeDriver,
                  is_main: bool,
                  val: aiden_json::Value|
     -> Result<BadgeDriverActions, &'static str> {
        let mut actions = BadgeDriverActions::default();
        handle_inbox_badge_request(is_main, &val, |enabled| {
            actions = driver.set_enabled(enabled);
        })?;
        Ok(actions)
    };

    let a = invoke(&mut driver, false, json!(true)).unwrap();
    assert!(!driver.enabled());
    assert!(!a.schedule_timer);

    let a = invoke(&mut driver, true, json!(true)).unwrap();
    assert!(a.schedule_timer);
    assert!(driver.timer_fired());
    if let Some(n) = driver.count_finished(Ok(3)).show {
        shown.push(n);
    }
    assert_eq!(shown, vec![3]);

    let a = invoke(&mut driver, false, json!(false)).unwrap();
    assert!(driver.enabled());
    assert_eq!(a.show, None);

    let err = invoke(&mut driver, true, json!("yes")).unwrap_err();
    assert!(err.contains("Expected a boolean"));
    assert!(driver.enabled());

    let a = invoke(&mut driver, true, json!(false)).unwrap();
    if let Some(n) = a.show {
        shown.push(n);
    }
    assert_eq!(shown, vec![3, 0]);
}
