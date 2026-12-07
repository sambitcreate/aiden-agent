//! port-of: renderer/lib/sidebar-inbox-view.test.ts

use std::collections::{HashMap, HashSet};

use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell_core::inbox::{
    ASSISTANT_WORKSPACE_ID, ChatPendingAttention, ChatTriageEntry, ClockFormat, DEFAULT_CHAT_WORKSPACE_ID,
    HostAvailability, INBOX_RECENT_WINDOW_MS, InboxAttention, InboxBotInput, InboxDisplayOrder, InboxEntry,
    InboxEntrySource, InboxHost, InboxLocalChat, InboxMessageStub, InboxNeedsYouKind, InboxRemoteChat,
    InboxRemoteProject, InboxRemoteRows, InboxRowActionKind, InboxSection, InboxSignals, InboxWorkspace,
    MAX_PENDING_ATTENTION_IDS, NEEDS_YOU_LEAVE_DEBOUNCE_MS, NeedsYouLeaveInput, RemoteBotFeed, RemoteBotFeedRow,
    bot_inbox_entries, bot_inbox_key, bot_inbox_rows, debounce_needs_you_leave, filter_inbox_entries, inbox_row_action,
    inbox_row_description, inbox_row_status, inbox_shortcut_order, inbox_state, index_workspaces_by_id,
    local_inbox_entries, local_inbox_project, mark_read_through_message_id, pending_attention_request,
    released_inbox_order, remote_bot_inbox_key, remote_bot_inbox_rows, remote_inbox_entries,
};
use aiden_shell_core::sidebar::organize::project_order_key;

const MINUTE: f64 = 60_000.0;
const HOUR: f64 = 60.0 * MINUTE;
const NOW: f64 = 1_793_448_000_000.0; // 2026-10-31T12:00:00Z

fn chat(id: &str) -> InboxLocalChat {
    InboxLocalChat {
        id: id.to_owned(),
        title: format!("Chat {id}"),
        workspace_id: Some("ws-1".to_owned()),
        bot_id: None,
        has_feature_owner: false,
        created_at: NOW - 2.0 * HOUR,
        updated_at: NOW - HOUR,
        last_assistant_at: None,
        last_assistant_message_id: None,
        last_assistant_failed: false,
    }
}

fn default_workspaces() -> Vec<InboxWorkspace> {
    vec![InboxWorkspace { id: "ws-1".to_owned(), name: "aiden".to_owned(), no_workspace: false }]
}

fn entry(
    id: &str,
    signals: InboxSignals,
    remote: bool,
    project: &str,
    pending: Option<ChatPendingAttention>,
) -> InboxEntry {
    let host_id = if remote { "studio" } else { "local" };
    let host_label = if remote { "Studio" } else { "This Mac" };
    InboxEntry {
        key: project_order_key(host_id, id),
        title: format!("Chat {id}"),
        project: project.to_owned(),
        host_id: host_id.to_owned(),
        host_label: host_label.to_owned(),
        pending,
        source: if remote {
            InboxEntrySource::Remote { chat_id: id.to_owned(), attention_summary: None }
        } else {
            InboxEntrySource::Local { chat_id: id.to_owned() }
        },
        signals,
    }
}

fn base_sig() -> InboxSignals {
    InboxSignals { updated_at: NOW - HOUR, host_online: true, ..InboxSignals::default() }
}

/// ts: local entries list regular, Chats, Assistant and scheduled chats under their own labels, skip Bot and removed-workspace chats, and keep first-match workspace semantics
#[test]
fn local_entries_labels_and_first_match_workspace_semantics() {
    let registry = vec![
        InboxWorkspace { id: "ws-1".to_owned(), name: "aiden".to_owned(), no_workspace: false },
        InboxWorkspace { id: "ws-hidden".to_owned(), name: "No workspace".to_owned(), no_workspace: true },
        InboxWorkspace { id: "ws-dup".to_owned(), name: "first-project".to_owned(), no_workspace: false },
        InboxWorkspace { id: "ws-dup".to_owned(), name: "No workspace".to_owned(), no_workspace: true },
        InboxWorkspace { id: "ws-dup-hidden".to_owned(), name: "No workspace".to_owned(), no_workspace: true },
        InboxWorkspace { id: "ws-dup-hidden".to_owned(), name: "later-project".to_owned(), no_workspace: false },
    ];
    let mut no_ws = chat("no-ws");
    no_ws.workspace_id = Some("ws-hidden".to_owned());
    let mut assistant = chat("assistant");
    assistant.workspace_id = Some(ASSISTANT_WORKSPACE_ID.to_owned());
    let mut sched_undef = chat("scheduled-undef");
    sched_undef.workspace_id = None;
    let mut sched_default = chat("scheduled-default");
    sched_default.workspace_id = Some(DEFAULT_CHAT_WORKSPACE_ID.to_owned());
    let mut dup_reg = chat("dup-regular");
    dup_reg.workspace_id = Some("ws-dup".to_owned());
    let mut dup_hid = chat("dup-hidden");
    dup_hid.workspace_id = Some("ws-dup-hidden".to_owned());
    let mut bot = chat("bot");
    bot.bot_id = Some("bot-1".to_owned());
    let mut gone = chat("gone");
    gone.workspace_id = Some("ws-removed".to_owned());

    let sample = vec![chat("work"), no_ws, assistant, sched_undef, sched_default, dup_reg, dup_hid, bot, gone];
    let entries = local_inbox_entries(
        Some("darwin"),
        &sample,
        &registry,
        None,
        |_| ChatRowState::Idle,
        |_| false,
        &HashMap::new(),
        |_| None,
    );
    let pairs: Vec<(&str, &str)> = entries.iter().map(|e| (e.title.as_str(), e.project.as_str())).collect();
    assert_eq!(
        pairs,
        vec![
            ("Chat work", "aiden"),
            ("Chat no-ws", "Chats"),
            ("Chat assistant", "Assistant"),
            ("Chat scheduled-undef", "Scheduled"),
            ("Chat scheduled-default", "Scheduled"),
            ("Chat dup-regular", "first-project"),
            ("Chat dup-hidden", "Chats"),
        ]
    );

    let mut with_default = registry.clone();
    with_default.push(InboxWorkspace {
        id: DEFAULT_CHAT_WORKSPACE_ID.to_owned(),
        name: "No workspace".to_owned(),
        no_workspace: true,
    });
    let mut default_home = chat("default-home");
    default_home.workspace_id = Some(DEFAULT_CHAT_WORKSPACE_ID.to_owned());
    assert_eq!(local_inbox_project(&default_home, &index_workspaces_by_id(&with_default)).as_deref(), Some("Chats"));
}

/// ts: a local chat's pending wait carries its time and a detached prompt into the row
#[test]
fn local_chat_pending_wait_carries_time_and_detached_prompt() {
    let mut pending = HashMap::new();
    pending.insert(
        "a".to_owned(),
        ChatPendingAttention {
            chat_id: "a".to_owned(),
            kind: "detached".to_owned(),
            summary: "rm -rf build".to_owned(),
            since: Some(NOW - 5.0 * MINUTE),
            run_started_at: None,
            count: 1,
        },
    );
    let entries = local_inbox_entries(
        Some("darwin"),
        &[chat("a")],
        &default_workspaces(),
        None,
        |_| ChatRowState::Idle,
        |_| false,
        &pending,
        |_| None,
    );
    let status = inbox_row_status(&entries[0], InboxSection::NeedsYou, NOW, 0, ClockFormat::Hour12);
    assert_eq!(
        (status.label.as_str(), status.wait.as_deref(), status.tone.as_str()),
        ("Unavailable", Some("5m"), "warning")
    );
    assert_eq!(
        inbox_row_description(&entries[0], &status).as_deref(),
        Some("Approval unavailable — return to retry: rm -rf build")
    );
}

/// ts: remote entries leave out blocked hosts and name an unnamed host
#[test]
fn remote_entries_leave_out_blocked_hosts_and_name_unnamed_host() {
    let rows = vec![
        InboxRemoteRows {
            projects: vec![InboxRemoteProject { key: "p-studio".to_owned(), name: "site".to_owned() }],
            chats: vec![InboxRemoteChat {
                key: project_order_key("studio", "c1"),
                chat_id: "c1".to_owned(),
                host_id: "studio".to_owned(),
                host_label: " ".to_owned(),
                project_key: "p-studio".to_owned(),
                title: "Deploy".to_owned(),
                row_state: ChatRowState::NeedsApproval,
                unread: false,
                last_run_failed: false,
                stale: true,
                created_at: Some(NOW - HOUR),
                last_activity_at: None,
                attention_since: None,
                attention_summary: None,
                run_started_at: None,
                last_assistant_at: None,
                last_assistant_message_id: None,
                triage: None,
            }],
        },
        InboxRemoteRows {
            projects: Vec::new(),
            chats: vec![InboxRemoteChat {
                key: project_order_key("blocked", "c2"),
                chat_id: "c2".to_owned(),
                host_id: "blocked".to_owned(),
                host_label: "Old".to_owned(),
                project_key: "x".to_owned(),
                title: "Hidden".to_owned(),
                row_state: ChatRowState::Idle,
                unread: true,
                last_run_failed: false,
                stale: false,
                created_at: Some(NOW),
                last_activity_at: None,
                attention_since: None,
                attention_summary: None,
                run_started_at: None,
                last_assistant_at: None,
                last_assistant_message_id: None,
                triage: None,
            }],
        },
    ];
    let hosts = vec![
        InboxHost { id: "studio".to_owned(), label: String::new(), availability: HostAvailability::Offline },
        InboxHost { id: "blocked".to_owned(), label: "Old".to_owned(), availability: HostAvailability::Blocked },
    ];
    let entries = remote_inbox_entries(&rows, &hosts, |_, _| false, |_| None);
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (
            entries[0].title.as_str(),
            entries[0].project.as_str(),
            entries[0].host_label.as_str(),
            entries[0].signals.host_online
        ),
        ("Deploy", "site", "Paired computer", false)
    );
}

/// ts: a chat's triage places its local and remote rows
#[test]
fn a_chats_triage_places_local_and_remote_rows() {
    let triage =
        ChatTriageEntry { revision: 2.0, updated_at: NOW, pinned_at: Some(NOW - MINUTE), ..Default::default() };
    let local = local_inbox_entries(
        Some("darwin"),
        &[chat("a")],
        &default_workspaces(),
        None,
        |_| ChatRowState::Idle,
        |_| false,
        &HashMap::new(),
        |id| (id == "a").then(|| triage.clone()),
    );
    assert_eq!(inbox_state(&local[0].signals, NOW, 24.0 * HOUR, false).shelf.as_str(), "pinned");

    let rows = vec![InboxRemoteRows {
        projects: Vec::new(),
        chats: vec![InboxRemoteChat {
            key: project_order_key("studio", "c1"),
            chat_id: "c1".to_owned(),
            host_id: "studio".to_owned(),
            host_label: "Studio".to_owned(),
            project_key: "x".to_owned(),
            title: "Deploy".to_owned(),
            row_state: ChatRowState::Idle,
            unread: true,
            last_run_failed: false,
            stale: false,
            created_at: Some(NOW - HOUR),
            last_activity_at: Some(NOW - 10.0 * MINUTE),
            attention_since: None,
            attention_summary: None,
            run_started_at: None,
            last_assistant_at: None,
            last_assistant_message_id: None,
            triage: None,
        }],
    }];
    let hosts =
        vec![InboxHost { id: "studio".to_owned(), label: "Studio".to_owned(), availability: HostAvailability::Online }];
    let remote = remote_inbox_entries(
        &rows,
        &hosts,
        |_, _| false,
        |r| {
            (r.chat_id == "c1").then(|| ChatTriageEntry {
                revision: 1.0,
                updated_at: NOW,
                snoozed_until: Some(NOW + HOUR),
                ..Default::default()
            })
        },
    );
    assert_eq!(inbox_state(&remote[0].signals, NOW, 24.0 * HOUR, false).shelf.as_str(), "hidden");
    assert_eq!(inbox_state(&remote[0].signals, NOW + 2.0 * HOUR, 24.0 * HOUR, false).shelf.as_str(), "updates");
}

/// ts: search matches title, project and host, and the machine filter narrows to one machine
#[test]
fn search_matches_title_project_host_and_machine_filter_narrows() {
    let entries = vec![entry("a", base_sig(), false, "aiden", None), entry("b", base_sig(), true, "site", None)];
    let titles = |items: Vec<InboxEntry>| items.into_iter().map(|i| i.title).collect::<Vec<_>>();
    assert_eq!(titles(filter_inbox_entries(&entries, "studio", "all")), vec!["Chat b"]);
    assert_eq!(titles(filter_inbox_entries(&entries, "chat AIDEN", "all")), vec!["Chat a"]);
    assert_eq!(titles(filter_inbox_entries(&entries, "", "local")), vec!["Chat a"]);
    assert_eq!(titles(filter_inbox_entries(&entries, "chat", "host:studio")), vec!["Chat b"]);
}

/// ts: a local chat whose keep-going goal needs the person is a Needs you row with the goal's reason
#[test]
fn local_chat_keep_going_goal_needs_you_with_reason() {
    let mut pending = HashMap::new();
    pending.insert(
        "a".to_owned(),
        ChatPendingAttention {
            chat_id: "a".to_owned(),
            kind: "goal".to_owned(),
            summary: "Needs an API key to deploy".to_owned(),
            since: Some(NOW - 7.0 * MINUTE),
            run_started_at: None,
            count: 1,
        },
    );
    let entries = local_inbox_entries(
        Some("darwin"),
        &[chat("a")],
        &default_workspaces(),
        None,
        |_| ChatRowState::Idle,
        |_| false,
        &pending,
        |_| None,
    );
    let row = &entries[0];
    assert_eq!(inbox_state(&row.signals, NOW, INBOX_RECENT_WINDOW_MS, false).shelf.as_str(), "needs_you");
    let status = inbox_row_status(row, InboxSection::NeedsYou, NOW, 0, ClockFormat::Hour12);
    assert_eq!(
        (status.label.as_str(), status.wait.as_deref(), status.tone.as_str(), status.needs_you),
        ("Needs you", Some("7m"), "warning", Some(InboxNeedsYouKind::NeedsYou))
    );
    assert_eq!(inbox_row_description(row, &status).as_deref(), Some("Keep-going goal: Needs an API key to deploy"));
    assert_eq!(inbox_row_action(row, InboxSection::NeedsYou, &status, true), None);
}

/// ts: Needs you statuses name the wait, and only Failed uses the danger tone
#[test]
fn needs_you_statuses_name_wait_and_only_failed_uses_danger_tone() {
    let cases = vec![
        (
            InboxSignals {
                row_state: ChatRowState::NeedsApproval,
                attention_since: Some(NOW - 3.0 * MINUTE),
                ..base_sig()
            },
            "Approval",
            "warning",
        ),
        (
            InboxSignals {
                row_state: ChatRowState::NeedsInput,
                attention_since: Some(NOW - 3.0 * MINUTE),
                ..base_sig()
            },
            "Question",
            "warning",
        ),
        (
            InboxSignals { failed: true, unread: true, last_assistant_at: Some(NOW - 3.0 * MINUTE), ..base_sig() },
            "Failed",
            "danger",
        ),
        (
            InboxSignals {
                attention: Some(InboxAttention::Interrupted),
                attention_since: Some(NOW - 3.0 * MINUTE),
                ..base_sig()
            },
            "Interrupted",
            "warning",
        ),
    ];
    for (sig, label, tone) in cases {
        let e = entry("a", sig, false, "aiden", None);
        let status = inbox_row_status(&e, InboxSection::NeedsYou, NOW, 0, ClockFormat::Hour12);
        assert_eq!((status.label.as_str(), status.tone.as_str(), status.wait.as_deref()), (label, tone, Some("3m")));
    }
}

/// ts: a working row reads its run length, and an offline host's clock stops where it dropped
#[test]
fn working_row_reads_run_length_and_offline_host_clock_stops() {
    let running = entry(
        "a",
        InboxSignals { row_state: ChatRowState::Working, run_started_at: Some(NOW - 90.0 * MINUTE), ..base_sig() },
        false,
        "aiden",
        None,
    );
    assert_eq!(inbox_row_status(&running, InboxSection::Working, NOW, 0, ClockFormat::Hour12).label, "Working 1h");
    let waiting = entry(
        "b",
        InboxSignals {
            row_state: ChatRowState::NeedsApproval,
            attention_since: Some(NOW - 10.0 * MINUTE),
            ..base_sig()
        },
        true,
        "aiden",
        None,
    );
    assert_eq!(
        inbox_row_status(&waiting, InboxSection::NeedsYou, NOW - 8.0 * MINUTE, 0, ClockFormat::Hour12).wait.as_deref(),
        Some("2m")
    );
}

/// ts: descriptions carry the request text for local rows and status, host and wait for remote rows
#[test]
fn descriptions_carry_request_text_for_local_and_status_host_wait_for_remote() {
    let approval = entry(
        "a",
        InboxSignals { row_state: ChatRowState::NeedsApproval, attention_since: Some(NOW - MINUTE), ..base_sig() },
        false,
        "aiden",
        Some(ChatPendingAttention {
            chat_id: "a".to_owned(),
            kind: "approval".to_owned(),
            summary: "npm publish".to_owned(),
            since: Some(NOW - MINUTE),
            run_started_at: None,
            count: 3,
        }),
    );
    let st = inbox_row_status(&approval, InboxSection::NeedsYou, NOW, 0, ClockFormat::Hour12);
    assert_eq!(inbox_row_description(&approval, &st).as_deref(), Some("Approve: npm publish (+2 more)"));

    let remote = entry(
        "b",
        InboxSignals {
            row_state: ChatRowState::NeedsInput,
            updated_at: NOW - 4.0 * MINUTE,
            host_online: false,
            ..base_sig()
        },
        true,
        "aiden",
        None,
    );
    let rst = inbox_row_status(&remote, InboxSection::NeedsYou, NOW, 0, ClockFormat::Hour12);
    assert_eq!(
        inbox_row_description(&remote, &rst).as_deref(),
        Some("Question on Studio, waiting 4m. Studio is offline")
    );

    let quiet = entry("c", InboxSignals { unread: true, ..base_sig() }, false, "aiden", None);
    let qst = inbox_row_status(&quiet, InboxSection::Updates, NOW, 0, ClockFormat::Hour12);
    assert_eq!(inbox_row_description(&quiet, &qst), None);
}

/// ts: only unread Updates and Earlier rows offer Mark read, and only a Failed Needs you row offers Acknowledge
#[test]
fn only_unread_updates_earlier_offer_mark_read_and_failed_needs_you_acknowledge() {
    let act = |item: InboxEntry, sec: InboxSection, can_read: bool| {
        let st = inbox_row_status(&item, sec, NOW, 0, ClockFormat::Hour12);
        inbox_row_action(&item, sec, &st, can_read)
    };
    assert_eq!(
        act(entry("a", InboxSignals { unread: true, ..base_sig() }, false, "aiden", None), InboxSection::Updates, true),
        Some(InboxRowActionKind::MarkRead)
    );
    assert_eq!(act(entry("a", base_sig(), false, "aiden", None), InboxSection::Earlier, true), None);
    assert_eq!(
        act(
            entry("a", InboxSignals { row_state: ChatRowState::NeedsApproval, ..base_sig() }, false, "aiden", None),
            InboxSection::NeedsYou,
            true
        ),
        None
    );
    assert_eq!(
        act(
            entry("a", InboxSignals { row_state: ChatRowState::NeedsInput, ..base_sig() }, false, "aiden", None),
            InboxSection::NeedsYou,
            true
        ),
        None
    );
    assert_eq!(
        act(
            entry("a", InboxSignals { failed: true, unread: true, ..base_sig() }, false, "aiden", None),
            InboxSection::NeedsYou,
            true
        ),
        Some(InboxRowActionKind::Acknowledge)
    );
    assert_eq!(
        act(
            entry(
                "a",
                InboxSignals { row_state: ChatRowState::Working, unread: true, ..base_sig() },
                false,
                "aiden",
                None
            ),
            InboxSection::Working,
            true
        ),
        None
    );
    assert_eq!(
        act(entry("b", InboxSignals { unread: true, ..base_sig() }, true, "aiden", None), InboxSection::Updates, false),
        None
    );
    assert_eq!(
        act(
            entry("b", InboxSignals { unread: true, host_online: false, ..base_sig() }, true, "aiden", None),
            InboxSection::Updates,
            true
        ),
        None
    );
    assert_eq!(
        act(entry("b", InboxSignals { unread: true, ..base_sig() }, true, "aiden", None), InboxSection::Updates, true),
        Some(InboxRowActionKind::MarkRead)
    );
}

/// ts: Mark read names the newest rendered message, so a reply landing mid-click stays unread
#[test]
fn mark_read_names_newest_rendered_message() {
    let mut messages = vec![
        InboxMessageStub { id: "u1".to_owned(), role: "user".to_owned(), created_at: NOW - 3.0 * MINUTE },
        InboxMessageStub { id: "a1".to_owned(), role: "assistant".to_owned(), created_at: NOW - 2.0 * MINUTE },
        InboxMessageStub { id: "t1".to_owned(), role: "tool".to_owned(), created_at: NOW - MINUTE },
        InboxMessageStub { id: "a2".to_owned(), role: "assistant".to_owned(), created_at: NOW },
    ];
    assert_eq!(mark_read_through_message_id(&messages, Some(NOW - 2.0 * MINUTE), None).as_deref(), Some("a1"));
    assert_eq!(mark_read_through_message_id(&messages, None, None), None);
    messages.push(InboxMessageStub { id: "a3".to_owned(), role: "assistant".to_owned(), created_at: NOW });
    assert_eq!(mark_read_through_message_id(&messages, Some(NOW), Some(3)).as_deref(), Some("a2"));
    assert_eq!(mark_read_through_message_id(&[], Some(NOW), None), None);
}

/// ts: a row leaving Needs you holds its slot for 400 ms, then goes; a deleted or touched row goes at once
#[test]
fn row_leaving_needs_you_holds_slot_400ms_deleted_or_touched_goes_at_once() {
    let a = project_order_key("local", "a");
    let b = project_order_key("local", "b");
    let present = HashSet::from([a.clone(), b.clone()]);
    let next = InboxDisplayOrder { needs_you: vec![b.clone()], working: vec![a.clone()], ..Default::default() };

    let first = debounce_needs_you_leave(&NeedsYouLeaveInput {
        previous: &[a.clone(), b.clone()],
        next: &next,
        left_at: &HashMap::new(),
        present: &present,
        touched: &HashSet::new(),
        now: NOW,
        delay_ms: NEEDS_YOU_LEAVE_DEBOUNCE_MS,
    });
    assert_eq!(first.order.needs_you, vec![a.clone(), b.clone()]);
    assert!(first.order.working.is_empty());
    assert_eq!(first.next_check_at, Some(NOW + 400.0));

    let later = debounce_needs_you_leave(&NeedsYouLeaveInput {
        previous: &first.order.needs_you,
        next: &next,
        left_at: &first.left_at,
        present: &present,
        touched: &HashSet::new(),
        now: NOW + 399.0,
        delay_ms: NEEDS_YOU_LEAVE_DEBOUNCE_MS,
    });
    assert_eq!(later.order.needs_you, vec![a.clone(), b.clone()]);

    let due = debounce_needs_you_leave(&NeedsYouLeaveInput {
        previous: &later.order.needs_you,
        next: &next,
        left_at: &later.left_at,
        present: &present,
        touched: &HashSet::new(),
        now: NOW + 400.0,
        delay_ms: NEEDS_YOU_LEAVE_DEBOUNCE_MS,
    });
    assert_eq!(due.order.needs_you, vec![b.clone()]);
    assert_eq!(due.order.working, vec![a.clone()]);
    assert_eq!(due.next_check_at, None);

    let deleted = debounce_needs_you_leave(&NeedsYouLeaveInput {
        previous: &[a.clone(), b.clone()],
        next: &InboxDisplayOrder { needs_you: vec![b.clone()], ..Default::default() },
        left_at: &HashMap::new(),
        present: &HashSet::from([b.clone()]),
        touched: &HashSet::new(),
        now: NOW,
        delay_ms: NEEDS_YOU_LEAVE_DEBOUNCE_MS,
    });
    assert_eq!(deleted.order.needs_you, vec![b.clone()]);

    let touched = debounce_needs_you_leave(&NeedsYouLeaveInput {
        previous: &[a.clone(), b.clone()],
        next: &next,
        left_at: &HashMap::new(),
        present: &present,
        touched: &HashSet::from([a]),
        now: NOW,
        delay_ms: NEEDS_YOU_LEAVE_DEBOUNCE_MS,
    });
    assert_eq!(touched.order.needs_you, vec![b]);
}

/// ts: shortcut order follows the visible sections, skips held-over rows, and leaves out a collapsed Working shelf
#[test]
fn shortcut_order_follows_visible_sections_skips_leaving_and_collapsed_working() {
    let k = |id: &str| project_order_key("local", id);
    let mut held = released_inbox_order(&InboxDisplayOrder {
        needs_you: vec![k("n")],
        pinned: vec![k("p")],
        updates: vec![k("u")],
        earlier: vec![k("e1"), k("e2")],
        working: vec![k("w")],
    });
    held.earlier[1].leaving = true;
    assert_eq!(inbox_shortcut_order(&held, true), vec![k("n"), k("p"), k("u"), k("e1"), k("w")]);
    assert_eq!(inbox_shortcut_order(&held, false), vec![k("n"), k("p"), k("u"), k("e1")]);
}

/// ts: the pending attention request asks about live chats first, then the newest, and never Bot chats
#[test]
fn pending_attention_request_asks_live_first_then_newest_never_bots() {
    let mut old = chat("old");
    old.updated_at = NOW - 9.0 * HOUR;
    let mut new = chat("new");
    new.updated_at = NOW - MINUTE;
    let mut mid = chat("mid");
    mid.updated_at = NOW - 3.0 * HOUR;
    let mut bot = chat("bot");
    bot.updated_at = NOW;
    bot.bot_id = Some("bot-1".to_owned());
    let chats = vec![old, new, mid, bot];

    let req =
        pending_attention_request(&chats, &[HashSet::from(["old".to_owned(), "bot".to_owned(), "gone".to_owned()])], 2);
    assert_eq!(req.ids, vec!["old", "new"]);
    assert_eq!(pending_attention_request(&chats, &[], 10).ids, vec!["new", "mid", "old"]);
}

/// ts: the pending attention key is short, follows the ids, and ignores the order they arrive in
#[test]
fn pending_attention_key_is_short_stable_and_order_independent() {
    let many: Vec<InboxLocalChat> = (0..500)
        .map(|i| {
            let mut c = chat(&format!("chat-{i}"));
            c.updated_at = NOW - i as f64 * MINUTE;
            c
        })
        .collect();
    let req = pending_attention_request(&many, &[], MAX_PENDING_ATTENTION_IDS);
    assert_eq!(req.ids.len(), 500);
    assert!(req.key.len() < 20, "{}", req.key);
    let rev: Vec<_> = many.iter().cloned().rev().collect();
    assert_eq!(pending_attention_request(&rev, &[], MAX_PENDING_ATTENTION_IDS).key, req.key);
    assert_ne!(pending_attention_request(&many[1..], &[], MAX_PENDING_ATTENTION_IDS).key, req.key);
    assert_ne!(
        pending_attention_request(&many, &[HashSet::from(["chat-499".to_owned()])], MAX_PENDING_ATTENTION_IDS).key,
        req.key
    );
}

fn bot_input(
    id: &str,
    needs_you: bool,
    last_reply_at: Option<f64>,
    state_kind: Option<&str>,
    activity_at: f64,
) -> InboxBotInput {
    InboxBotInput {
        bot_id: id.to_owned(),
        name: format!("Bot {id}"),
        state_kind: state_kind.map(str::to_owned),
        activity_at,
        needs_you,
        last_reply_at,
    }
}

/// ts: a Bot that needs the person is in Needs you, and its status says Needs you, never Approval or Question
#[test]
fn bot_needing_person_is_in_needs_you_with_needs_you_status() {
    let entries =
        bot_inbox_entries(Some("darwin"), &[bot_input("b1", true, None, None, NOW - 6.0 * MINUTE)], None, |_, _| false);
    let waiting = &entries[0];
    assert_eq!(inbox_state(&waiting.signals, NOW, INBOX_RECENT_WINDOW_MS, false).shelf.as_str(), "needs_you");
    let st = inbox_row_status(waiting, InboxSection::NeedsYou, NOW, 0, ClockFormat::Hour12);
    assert_eq!(
        (st.label.as_str(), st.tone.as_str(), st.wait.as_deref(), st.needs_you),
        ("Needs you", "warning", Some("6m"), Some(InboxNeedsYouKind::NeedsYou))
    );
    assert_eq!(inbox_row_description(waiting, &st).as_deref(), Some("Waiting for you"));
    assert_eq!(inbox_row_action(waiting, InboxSection::NeedsYou, &st, false), None);
    assert_eq!(waiting.project, "Bot");
    assert_eq!(waiting.title, "Bot b1");
}

/// ts: a Bot with an unread reply is in Updates and offers Mark read; a read or merely running Bot isn't listed
#[test]
fn bot_with_unread_reply_in_updates_read_or_running_not_listed() {
    let entries = bot_inbox_entries(
        Some("darwin"),
        &[
            bot_input("fresh", false, Some(NOW - 2.0 * MINUTE), None, NOW - 5.0 * MINUTE),
            bot_input("seen", false, Some(NOW - 2.0 * HOUR), None, NOW - 5.0 * MINUTE),
            bot_input("busy", false, None, Some("running"), NOW - 5.0 * MINUTE),
        ],
        None,
        |id, last_reply| last_reply.is_some_and(|r| r > if id == "seen" { NOW - 2.0 * HOUR } else { 0.0 }),
    );
    assert_eq!(entries.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(), vec![bot_inbox_key("fresh").as_str()]);
    let fresh = &entries[0];
    assert_eq!(inbox_state(&fresh.signals, NOW, INBOX_RECENT_WINDOW_MS, false).shelf.as_str(), "updates");
    let st = inbox_row_status(fresh, InboxSection::Updates, NOW, 0, ClockFormat::Hour12);
    assert_eq!(inbox_row_action(fresh, InboxSection::Updates, &st, false), Some(InboxRowActionKind::MarkRead));
}

/// ts: Bots the Inbox doesn't list still have rows, with their live state, for the list to hold in place
#[test]
fn unlisted_bots_still_have_rows_for_freeze() {
    let rows = bot_inbox_rows(
        Some("darwin"),
        &[
            bot_input("fresh", false, Some(NOW - MINUTE), None, NOW),
            bot_input("seen", false, Some(NOW - HOUR), None, NOW),
        ],
        None,
        |id, _| id == "fresh",
    );
    assert_eq!(rows.listed.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(), vec![bot_inbox_key("fresh").as_str()]);
    assert_eq!(rows.unlisted.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(), vec![bot_inbox_key("seen").as_str()]);
    assert!(!rows.unlisted[0].signals.unread);
    assert_eq!(inbox_state(&rows.unlisted[0].signals, NOW, INBOX_RECENT_WINDOW_MS, false).shelf.as_str(), "earlier");
}

/// ts: a local Bot whose last turn failed is Failed in Needs you with no prompt, issue or unread reply, until it runs again
#[test]
fn local_bot_failed_last_turn_is_failed_in_needs_you() {
    let rows_for = |kind: &str, open: Option<&str>| {
        bot_inbox_rows(
            Some("darwin"),
            &[bot_input("b1", false, Some(NOW - HOUR), Some(kind), NOW - 4.0 * MINUTE)],
            open,
            |_, _| false,
        )
    };
    for kind in ["interrupted", "model_error"] {
        let failed = &rows_for(kind, None).listed[0];
        assert_eq!(inbox_state(&failed.signals, NOW, INBOX_RECENT_WINDOW_MS, false).shelf.as_str(), "needs_you");
        let st = inbox_row_status(failed, InboxSection::NeedsYou, NOW, 0, ClockFormat::Hour12);
        assert_eq!((st.label.as_str(), st.tone.as_str()), ("Failed", "danger"));
        assert_eq!(inbox_row_description(failed, &st).as_deref(), Some("The last run failed"));
        assert_eq!(inbox_row_action(failed, InboxSection::NeedsYou, &st, false), None);

        let open = &rows_for(kind, Some("b1")).listed[0];
        assert_ne!(inbox_state(&open.signals, NOW, INBOX_RECENT_WINDOW_MS, false).shelf.as_str(), "needs_you");
    }
    assert!(rows_for("running", None).listed.is_empty());
    assert!(rows_for("idle", None).listed.is_empty());
}

/// ts: the open Bot stays listed while it is open, never as unread, and its key can't collide with a chat's
#[test]
fn open_bot_stays_listed_not_unread_and_key_never_collides() {
    let entries = bot_inbox_entries(
        Some("darwin"),
        &[bot_input("b1", false, Some(NOW - MINUTE), None, NOW - 5.0 * MINUTE)],
        Some("b1"),
        |_, r| r.is_some(),
    );
    let open = &entries[0];
    assert!(open.signals.is_open);
    assert!(!open.signals.unread);
    assert_eq!(inbox_state(&open.signals, NOW, INBOX_RECENT_WINDOW_MS, false).shelf.as_str(), "earlier");
    assert_ne!(bot_inbox_key("b1"), project_order_key("local", "b1"));
}

/// ts: a revision-50 host's own triage and run times place its rows when nothing here overrides them
#[test]
fn revision_50_hosts_own_triage_and_run_times_place_rows() {
    let rows = vec![InboxRemoteRows {
        projects: Vec::new(),
        chats: vec![
            InboxRemoteChat {
                key: project_order_key("studio", "pinned"),
                chat_id: "pinned".to_owned(),
                host_id: "studio".to_owned(),
                host_label: "Studio".to_owned(),
                project_key: "x".to_owned(),
                title: "Pinned".to_owned(),
                row_state: ChatRowState::Idle,
                unread: false,
                last_run_failed: false,
                stale: false,
                created_at: Some(NOW - HOUR),
                last_activity_at: None,
                attention_since: None,
                attention_summary: None,
                run_started_at: None,
                last_assistant_at: None,
                last_assistant_message_id: None,
                triage: Some(ChatTriageEntry {
                    revision: 3.0,
                    updated_at: NOW,
                    pinned_at: Some(NOW - MINUTE),
                    ..Default::default()
                }),
            },
            InboxRemoteChat {
                key: project_order_key("studio", "asks"),
                chat_id: "asks".to_owned(),
                host_id: "studio".to_owned(),
                host_label: "Studio".to_owned(),
                project_key: "x".to_owned(),
                title: "Asks".to_owned(),
                row_state: ChatRowState::NeedsApproval,
                unread: false,
                last_run_failed: false,
                stale: false,
                created_at: Some(NOW - HOUR),
                last_activity_at: Some(NOW - MINUTE),
                attention_since: Some(NOW - 7.0 * MINUTE),
                attention_summary: Some("npm publish".to_owned()),
                run_started_at: None,
                last_assistant_at: None,
                last_assistant_message_id: None,
                triage: None,
            },
            InboxRemoteChat {
                key: project_order_key("studio", "busy"),
                chat_id: "busy".to_owned(),
                host_id: "studio".to_owned(),
                host_label: "Studio".to_owned(),
                project_key: "x".to_owned(),
                title: "Busy".to_owned(),
                row_state: ChatRowState::Working,
                unread: false,
                last_run_failed: false,
                stale: false,
                created_at: Some(NOW - HOUR),
                last_activity_at: None,
                attention_since: None,
                attention_summary: None,
                run_started_at: Some(NOW - 2.0 * HOUR),
                last_assistant_at: None,
                last_assistant_message_id: None,
                triage: None,
            },
        ],
    }];
    let hosts =
        vec![InboxHost { id: "studio".to_owned(), label: "Studio".to_owned(), availability: HostAvailability::Online }];
    let entries = remote_inbox_entries(&rows, &hosts, |_, _| false, |_| None);
    let by_title: HashMap<&str, &InboxEntry> = entries.iter().map(|e| (e.title.as_str(), e)).collect();

    assert_eq!(inbox_state(&by_title["Pinned"].signals, NOW, INBOX_RECENT_WINDOW_MS, false).shelf.as_str(), "pinned");
    let asks = by_title["Asks"];
    let st = inbox_row_status(asks, InboxSection::NeedsYou, NOW, 0, ClockFormat::Hour12);
    assert_eq!(st.wait.as_deref(), Some("7m"));
    assert_eq!(inbox_row_description(asks, &st).as_deref(), Some("Approve: npm publish. On Studio, waiting 7m"));
    assert_eq!(
        inbox_row_status(by_title["Busy"], InboxSection::Working, NOW, 0, ClockFormat::Hour12).label,
        "Working 2h"
    );
}

/// ts: a paired host's Bot is listed while it needs you, has failed or is open, and offers no row action
#[test]
fn paired_hosts_bot_listed_while_needs_you_failed_or_open() {
    let hosts = vec![
        InboxHost { id: "studio".to_owned(), label: "Studio".to_owned(), availability: HostAvailability::Online },
        InboxHost { id: "old".to_owned(), label: "Old".to_owned(), availability: HostAvailability::Blocked },
    ];
    let mut feeds = HashMap::new();
    feeds.insert(
        "studio".to_owned(),
        RemoteBotFeed {
            host_id: "studio".to_owned(),
            stale: false,
            bots: vec![
                RemoteBotFeedRow {
                    id: "asks".to_owned(),
                    name: Some("Planner".to_owned()),
                    needs_you: true,
                    failed: false,
                    session_state: Some("running".to_owned()),
                    last_reply_at: Some(NOW - 5.0 * MINUTE),
                    updated_at: None,
                    valid_avatar: false,
                },
                RemoteBotFeedRow {
                    id: "broke".to_owned(),
                    name: Some(" ".to_owned()),
                    needs_you: false,
                    failed: true,
                    session_state: None,
                    last_reply_at: None,
                    updated_at: Some(NOW - 3.0 * HOUR),
                    valid_avatar: false,
                },
                RemoteBotFeedRow {
                    id: "quiet".to_owned(),
                    name: Some("Quiet".to_owned()),
                    needs_you: false,
                    failed: false,
                    session_state: None,
                    last_reply_at: Some(NOW - MINUTE),
                    updated_at: None,
                    valid_avatar: false,
                },
                RemoteBotFeedRow {
                    id: "open".to_owned(),
                    name: Some("Open".to_owned()),
                    needs_you: false,
                    failed: false,
                    session_state: None,
                    last_reply_at: None,
                    updated_at: None,
                    valid_avatar: false,
                },
            ],
        },
    );
    feeds.insert(
        "old".to_owned(),
        RemoteBotFeed {
            host_id: "old".to_owned(),
            stale: false,
            bots: vec![RemoteBotFeedRow {
                id: "hidden".to_owned(),
                name: Some("Hidden".to_owned()),
                needs_you: true,
                failed: false,
                session_state: None,
                last_reply_at: None,
                updated_at: None,
                valid_avatar: false,
            }],
        },
    );

    let rows = remote_bot_inbox_rows(&hosts, &feeds, Some("studio/open"));
    assert_eq!(
        rows.listed.iter().map(|e| e.key.clone()).collect::<Vec<_>>(),
        vec![
            remote_bot_inbox_key("studio", "asks"),
            remote_bot_inbox_key("studio", "broke"),
            remote_bot_inbox_key("studio", "open")
        ]
    );
    assert_eq!(rows.unlisted.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), vec!["Quiet"]);

    let (asks, broke, open) = (&rows.listed[0], &rows.listed[1], &rows.listed[2]);
    let asks_st = inbox_row_status(asks, InboxSection::NeedsYou, NOW, 0, ClockFormat::Hour12);
    assert_eq!(
        (asks_st.label.as_str(), asks_st.needs_you, asks_st.wait.as_deref()),
        ("Needs you", Some(InboxNeedsYouKind::NeedsYou), Some("5m"))
    );
    assert_eq!(inbox_row_description(asks, &asks_st).as_deref(), Some("Waiting for you on Studio"));
    assert!(matches!(asks.source, InboxEntrySource::RemoteBot { working: true, has_avatar: false, .. }));

    assert_eq!(broke.title, "Untitled Bot");
    assert_eq!(inbox_state(&broke.signals, NOW, INBOX_RECENT_WINDOW_MS, false).shelf.as_str(), "needs_you");
    let broke_st = inbox_row_status(broke, InboxSection::NeedsYou, NOW, 0, ClockFormat::Hour12);
    assert_eq!((broke_st.label.as_str(), broke_st.tone.as_str()), ("Failed", "danger"));
    assert_eq!(inbox_row_description(broke, &broke_st).as_deref(), Some("The last run failed on Studio"));

    assert!(open.signals.is_open);
    for item in &rows.listed {
        for sec in [InboxSection::NeedsYou, InboxSection::Updates, InboxSection::Earlier] {
            let st = inbox_row_status(item, sec, NOW, 0, ClockFormat::Hour12);
            assert_eq!(inbox_row_action(item, sec, &st, true), None);
        }
    }
    assert_ne!(remote_bot_inbox_key("studio", "asks"), project_order_key("studio", "asks"));
}

/// ts: an offline or stale host's Bot stays listed but never reads as working, and an older host's Bots stay out
#[test]
fn offline_or_stale_hosts_bot_stays_listed_never_working() {
    let waiting = RemoteBotFeedRow {
        id: "asks".to_owned(),
        name: Some("Planner".to_owned()),
        needs_you: true,
        failed: false,
        session_state: Some("running".to_owned()),
        last_reply_at: None,
        updated_at: None,
        valid_avatar: false,
    };
    let offline_feeds = HashMap::from([(
        "studio".to_owned(),
        RemoteBotFeed { host_id: "studio".to_owned(), stale: false, bots: vec![waiting.clone()] },
    )]);
    let offline = &remote_bot_inbox_rows(
        &[InboxHost { id: "studio".to_owned(), label: "Studio".to_owned(), availability: HostAvailability::Offline }],
        &offline_feeds,
        None,
    )
    .listed[0];
    assert!(!offline.signals.host_online);
    assert!(matches!(offline.source, InboxEntrySource::RemoteBot { working: false, .. }));
    let st = inbox_row_status(offline, InboxSection::NeedsYou, NOW, 0, ClockFormat::Hour12);
    assert_eq!(inbox_row_description(offline, &st).as_deref(), Some("Waiting for you on Studio. Studio is offline"));

    let stale_feeds = HashMap::from([(
        "studio".to_owned(),
        RemoteBotFeed { host_id: "studio".to_owned(), stale: true, bots: vec![waiting.clone()] },
    )]);
    let stale = &remote_bot_inbox_rows(
        &[InboxHost { id: "studio".to_owned(), label: "Studio".to_owned(), availability: HostAvailability::Online }],
        &stale_feeds,
        None,
    )
    .listed[0];
    assert!(!stale.signals.host_online);

    let older_feeds = HashMap::from([(
        "studio".to_owned(),
        RemoteBotFeed {
            host_id: "studio".to_owned(),
            stale: false,
            bots: vec![RemoteBotFeedRow {
                id: "b".to_owned(),
                name: Some("B".to_owned()),
                needs_you: false,
                failed: false,
                session_state: Some("running".to_owned()),
                last_reply_at: None,
                updated_at: None,
                valid_avatar: false,
            }],
        },
    )]);
    let older = remote_bot_inbox_rows(
        &[InboxHost { id: "studio".to_owned(), label: "Studio".to_owned(), availability: HostAvailability::Online }],
        &older_feeds,
        None,
    );
    assert_eq!((older.listed.len(), older.unlisted.len()), (0, 1));

    let crossed_feeds = HashMap::from([(
        "studio".to_owned(),
        RemoteBotFeed { host_id: "laptop".to_owned(), stale: false, bots: vec![waiting] },
    )]);
    let crossed = remote_bot_inbox_rows(
        &[InboxHost { id: "studio".to_owned(), label: "Studio".to_owned(), availability: HostAvailability::Online }],
        &crossed_feeds,
        None,
    );
    assert_eq!((crossed.listed.len(), crossed.unlisted.len()), (0, 0));
}
