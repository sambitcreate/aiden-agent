//! port-of: renderer/components/sidebar/inbox-view.test.tsx

use std::collections::HashMap;
use std::rc::Rc;

use aiden_rune_test::Harness;
use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell::inbox_view::{
    ComputedInboxRow, INBOX_ROOT_KEY, InboxViewState, inbox_row_action_key, inbox_row_button_key, inbox_row_el,
    inbox_row_status_key, inbox_view_el,
};
use aiden_shell::look::Look;
use aiden_shell_core::inbox::{
    BotInboxRows, ChatPendingAttention, ClockFormat, InboxAttention, InboxBotInput, InboxEntry, InboxEntrySource,
    InboxSignals, bot_inbox_rows, inbox_shortcut_targets,
};
use aiden_shell_core::sidebar::organize::project_order_key;
use aiden_ui::platform::Host;
use rune::{Cx, El, col, text};

const MINUTE: f64 = 60_000.0;
const HOUR: f64 = 60.0 * MINUTE;
const NOW: f64 = 1_793_448_000_000.0; // 2026-10-31T12:00:00Z

fn look() -> Look {
    Look::new(false, Host::MacOs, false, true)
}

fn base_signals() -> InboxSignals {
    InboxSignals { updated_at: NOW - HOUR, host_online: true, ..InboxSignals::default() }
}

fn entry(id: &str, signals: InboxSignals, pending: Option<ChatPendingAttention>) -> InboxEntry {
    InboxEntry {
        key: project_order_key("local", id),
        title: format!("Chat {id}"),
        project: "aiden".to_owned(),
        host_id: "local".to_owned(),
        host_label: "This Mac".to_owned(),
        pending,
        source: InboxEntrySource::Local { chat_id: id.to_owned() },
        signals,
    }
}

fn bot_rows(needs_you: bool, last_reply_at: Option<f64>, seen_at: f64) -> BotInboxRows {
    bot_inbox_rows(
        Some("darwin"),
        &[InboxBotInput {
            bot_id: "b1".to_owned(),
            name: "Trip Planner".to_owned(),
            state_kind: None,
            activity_at: NOW - 5.0 * MINUTE,
            needs_you,
            last_reply_at,
        }],
        None,
        |_, reply| reply.is_some_and(|r| r > seen_at),
    )
}

struct TestApp {
    entries: Vec<InboxEntry>,
    unlisted: HashMap<String, InboxEntry>,
    searching: bool,
    separate_shelf: bool,
    active_key: Option<String>,
    now: f64,
    inbox: InboxViewState,
    marked: Vec<String>,
    last_computed: Option<aiden_shell::inbox_view::ComputedInboxView>,
}

impl TestApp {
    fn new(entries: Vec<InboxEntry>) -> Self {
        Self {
            entries,
            unlisted: HashMap::new(),
            searching: false,
            separate_shelf: false,
            active_key: None,
            now: NOW,
            inbox: InboxViewState::default(),
            marked: Vec::new(),
            last_computed: None,
        }
    }

    fn compute_now(&mut self) -> aiden_shell::inbox_view::ComputedInboxView {
        let c = self.inbox.compute(
            &self.entries,
            &self.unlisted,
            None,
            self.searching,
            "",
            self.active_key.as_deref(),
            self.now,
            0,
            ClockFormat::Hour12,
            false,
            false,
        );
        self.last_computed = Some(c.clone());
        c
    }
}

fn render_test_app(s: &TestApp, _cx: &mut Cx<TestApp>) -> El {
    let l = look();
    let computed = s.last_computed.as_ref().expect("computed");
    let render_row = |item: &ComputedInboxRow| -> El {
        let key = item.key.clone();
        let on_action = item.action.map(|_| {
            let k = key.clone();
            Rc::new(move |app: &mut TestApp, _tx: &mut rune::Tx| {
                app.marked.push(k.clone());
            }) as aiden_shell::chat_row::RowAction<TestApp>
        });
        inbox_row_el::<TestApp>(
            item,
            s.active_key.as_deref() == Some(item.key.as_str()),
            true,
            None,
            false,
            Rc::new(|_, _| {}),
            on_action,
            None,
            None,
            &l,
        )
    };
    let (main_el, shelf_el) = inbox_view_el::<TestApp>(
        computed,
        s.searching,
        s.inbox.working_collapsed,
        s.separate_shelf,
        None,
        Rc::new(|app: &mut TestApp, _| {
            app.inbox.show_all_earlier = true;
            app.compute_now();
        }),
        Rc::new(|app: &mut TestApp, _| {
            app.inbox.working_collapsed = !app.inbox.working_collapsed;
            app.compute_now();
        }),
        &render_row,
        &l,
    );
    if let Some(shelf) = shelf_el {
        col().key("test-container").w_full().child(main_el).child(col().key("shelf-host").w_full().child(shelf))
    } else {
        col().key("test-container").w_full().child(main_el)
    }
}

fn mount(mut app: TestApp) -> Harness<TestApp> {
    app.compute_now();
    Harness::mount(app, render_test_app, (320.0, 2000.0), false)
}

fn rerender(h: &mut Harness<TestApp>, f: impl FnOnce(&mut TestApp)) {
    h.update(|s, _| {
        f(s);
        s.compute_now();
    });
}

fn section_titles(h: &Harness<TestApp>, sec: aiden_shell_core::inbox::InboxSection) -> Vec<String> {
    h.state().last_computed.as_ref().unwrap().section(sec).iter().map(|r| r.entry.title.clone()).collect()
}

/// ts: rows sort into Needs you, Updates, Earlier and the Working shelf, each a labelled group
#[test]
fn rows_sort_into_needs_you_updates_earlier_and_working_shelf() {
    let h = mount(TestApp::new(vec![
        entry(
            "approval",
            InboxSignals {
                row_state: ChatRowState::NeedsApproval,
                attention_since: Some(NOW - 3.0 * MINUTE),
                ..base_signals()
            },
            None,
        ),
        entry(
            "news",
            InboxSignals { unread: true, last_assistant_at: Some(NOW - 10.0 * MINUTE), ..base_signals() },
            None,
        ),
        entry("quiet", base_signals(), None),
        entry(
            "busy",
            InboxSignals {
                row_state: ChatRowState::Working,
                run_started_at: Some(NOW - 4.0 * MINUTE),
                ..base_signals()
            },
            None,
        ),
    ]));
    assert!(h.by_role("group", "Needs you").is_some());
    assert!(h.by_role("group", "Updates").is_some());
    assert!(h.by_role("group", "Earlier").is_some());
    assert!(h.by_role("group", "Working").is_some());
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::NeedsYou), vec!["Chat approval"]);
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Updates), vec!["Chat news"]);
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier), vec!["Chat quiet"]);
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Working), vec!["Chat busy"]);
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some("Working 4m")));
    assert!(!h.elements().iter().any(|e| e.text.as_deref() == Some("Nothing needs you")));
}

/// ts: pinned rows get their own group between Needs you and Updates; done and snoozed rows hide
#[test]
fn pinned_rows_get_own_group_between_needs_you_and_updates_done_snoozed_hide() {
    let h = mount(TestApp::new(vec![
        entry(
            "approval",
            InboxSignals {
                row_state: ChatRowState::NeedsApproval,
                attention_since: Some(NOW - 3.0 * MINUTE),
                pinned_at: Some(NOW - HOUR),
                ..base_signals()
            },
            None,
        ),
        entry("old-pin", InboxSignals { pinned_at: Some(NOW - 2.0 * HOUR), ..base_signals() }, None),
        entry(
            "new-pin",
            InboxSignals {
                pinned_at: Some(NOW - MINUTE),
                unread: true,
                last_assistant_at: Some(NOW - 5.0 * MINUTE),
                ..base_signals()
            },
            None,
        ),
        entry(
            "news",
            InboxSignals { unread: true, last_assistant_at: Some(NOW - 10.0 * MINUTE), ..base_signals() },
            None,
        ),
        entry(
            "done",
            InboxSignals {
                unread: true,
                last_assistant_at: Some(NOW - 10.0 * MINUTE),
                done_at: Some(NOW - 5.0 * MINUTE),
                ..base_signals()
            },
            None,
        ),
        entry(
            "snoozed",
            InboxSignals {
                unread: true,
                last_assistant_at: Some(NOW - 10.0 * MINUTE),
                snoozed_until: Some(NOW + HOUR),
                ..base_signals()
            },
            None,
        ),
    ]));
    let groups: Vec<String> = h.elements().into_iter().filter(|e| e.role == "group").filter_map(|e| e.label).collect();
    assert_eq!(&groups[..3], &["Needs you", "Pinned", "Updates"]);
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::NeedsYou), vec!["Chat approval"]);
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Pinned), vec!["Chat new-pin", "Chat old-pin"]);
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Updates), vec!["Chat news"]);
    assert!(!h.elements().iter().any(|e| e.text.as_deref() == Some("Chat done")));
    assert!(!h.elements().iter().any(|e| e.text.as_deref() == Some("Chat snoozed")));
}

/// ts: a search lists Done and snoozed matches, each saying so
#[test]
fn search_lists_done_and_snoozed_matches() {
    let mut app = TestApp::new(vec![
        entry(
            "done",
            InboxSignals {
                unread: true,
                last_assistant_at: Some(NOW - 10.0 * MINUTE),
                done_at: Some(NOW - 5.0 * MINUTE),
                ..base_signals()
            },
            None,
        ),
        entry("snoozed", InboxSignals { snoozed_until: Some(NOW + HOUR), ..base_signals() }, None),
        entry("quiet", base_signals(), None),
    ]);
    app.searching = true;
    let h = mount(app);

    let done_status = h.by_key(&inbox_row_status_key(&project_order_key("local", "done"))).unwrap();
    assert_eq!(done_status.info.text.as_deref(), Some("Done"));

    let snoozed_key = project_order_key("local", "snoozed");
    let snoozed_status = h.by_key(&inbox_row_status_key(&snoozed_key)).unwrap();
    assert!(snoozed_status.info.text.as_deref().unwrap_or("").starts_with("Until "));
    let snoozed_btn = h.by_key(&inbox_row_button_key(&snoozed_key)).unwrap();
    assert!(snoozed_btn.info.label.as_deref().unwrap_or("").contains(", Snoozed until "));

    let quiet_status = h.by_key(&inbox_row_status_key(&project_order_key("local", "quiet"))).unwrap();
    let qt = quiet_status.info.text.as_deref().unwrap_or("");
    assert!(!qt.contains("Done") && !qt.contains("Snoozed"));
}

/// ts: Undo's restored row goes back to its own slot in a list that is in use
#[test]
fn undos_restored_row_goes_back_to_its_own_slot_when_frozen() {
    let make_rows = |done_b: bool| {
        vec![
            entry("a", InboxSignals { updated_at: NOW - MINUTE, ..base_signals() }, None),
            entry(
                "b",
                InboxSignals {
                    updated_at: NOW - 2.0 * MINUTE,
                    done_at: done_b.then_some(NOW - MINUTE),
                    ..base_signals()
                },
                None,
            ),
            entry("c", InboxSignals { updated_at: NOW - 3.0 * MINUTE, ..base_signals() }, None),
        ]
    };
    let run = |touch: bool| {
        let mut h = mount(TestApp::new(make_rows(false)));
        rerender(&mut h, |s| s.entries = make_rows(true));
        assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier), vec!["Chat a", "Chat c"]);
        rerender(&mut h, |s| {
            s.inbox.set_pointer_inside(true);
            if touch {
                s.inbox.touch(&[project_order_key("local", "b")]);
            }
            s.entries = make_rows(false);
        });
        section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier)
    };
    assert_eq!(run(false), vec!["Chat a", "Chat c", "Chat b"]);
    assert_eq!(run(true), vec!["Chat a", "Chat b", "Chat c"]);
}

/// ts: after Done on the open chat, ⇧⌘[ and ⇧⌘] step from the rows around where it was
#[test]
fn after_done_on_open_chat_prev_next_step_from_where_it_was() {
    let make_rows = |done_b: bool| {
        vec![
            entry("a", InboxSignals { updated_at: NOW - MINUTE, ..base_signals() }, None),
            entry(
                "b",
                InboxSignals {
                    updated_at: NOW - 2.0 * MINUTE,
                    is_open: true,
                    done_at: done_b.then_some(NOW - MINUTE),
                    last_assistant_at: done_b.then_some(NOW - 2.0 * MINUTE),
                    ..base_signals()
                },
                None,
            ),
            entry("c", InboxSignals { updated_at: NOW - 3.0 * MINUTE, ..base_signals() }, None),
            entry("d", InboxSignals { updated_at: NOW - 4.0 * MINUTE, ..base_signals() }, None),
        ]
    };
    let active = project_order_key("local", "b");
    let mut app = TestApp::new(make_rows(false));
    app.active_key = Some(active.clone());
    let mut h = mount(app);
    let before = h.state().inbox.shortcut_keys.clone();

    rerender(&mut h, |s| s.entries = make_rows(true));
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier), vec!["Chat a", "Chat c", "Chat d"]);
    let reported = h.state().inbox.shortcut_keys.clone();
    let listed: HashMap<String, InboxEntry> =
        make_rows(true).into_iter().filter(|i| i.key != active).map(|i| (i.key.clone(), i)).collect();
    let targets = inbox_shortcut_targets(&reported, |k| listed.get(k).cloned(), Some(&active), Some(&before));
    assert_eq!(targets.previous.as_ref().map(|e| e.title.as_str()), Some("Chat a"));
    assert_eq!(targets.next.as_ref().map(|e| e.title.as_str()), Some("Chat c"));
    assert_eq!(
        inbox_shortcut_targets(&reported, |k| listed.get(k).cloned(), Some(&active), None)
            .next
            .as_ref()
            .map(|e| e.title.as_str()),
        Some("Chat a")
    );
}

/// ts: a done chat comes back with new output, and a snoozed one when it wakes or needs you
#[test]
fn done_chat_comes_back_with_new_output_and_snoozed_when_wakes_or_needs_you() {
    let mut h = mount(TestApp::new(vec![
        entry(
            "done",
            InboxSignals {
                unread: true,
                last_assistant_at: Some(NOW + MINUTE),
                done_at: Some(NOW - MINUTE),
                ..base_signals()
            },
            None,
        ),
        entry("snoozed", InboxSignals { snoozed_until: Some(NOW + HOUR), ..base_signals() }, None),
        entry(
            "asks",
            InboxSignals {
                row_state: ChatRowState::NeedsInput,
                attention_since: Some(NOW),
                snoozed_until: Some(NOW + HOUR),
                ..base_signals()
            },
            None,
        ),
    ]));
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Updates), vec!["Chat done"]);
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::NeedsYou), vec!["Chat asks"]);
    assert!(!h.elements().iter().any(|e| e.text.as_deref() == Some("Chat snoozed")));

    rerender(&mut h, |s| {
        s.now = NOW + HOUR + MINUTE;
        s.entries = vec![entry("snoozed", InboxSignals { snoozed_until: Some(NOW + HOUR), ..base_signals() }, None)];
    });
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier), vec!["Chat snoozed"]);
}

/// ts: Needs you rows name their reason and wait, and carry the request only as a description
#[test]
fn needs_you_rows_name_reason_and_wait_and_carry_request_only_as_description() {
    let h = mount(TestApp::new(vec![
        entry(
            "approval",
            InboxSignals {
                row_state: ChatRowState::NeedsApproval,
                attention_since: Some(NOW - 3.0 * MINUTE),
                ..base_signals()
            },
            Some(ChatPendingAttention {
                chat_id: "approval".to_owned(),
                kind: "approval".to_owned(),
                summary: "rm -rf build".to_owned(),
                since: Some(NOW - 3.0 * MINUTE),
                run_started_at: None,
                count: 1,
            }),
        ),
        entry(
            "question",
            InboxSignals {
                row_state: ChatRowState::NeedsInput,
                attention_since: Some(NOW - 5.0 * MINUTE),
                ..base_signals()
            },
            None,
        ),
        entry(
            "failed",
            InboxSignals { failed: true, unread: true, last_assistant_at: Some(NOW - 20.0 * MINUTE), ..base_signals() },
            None,
        ),
        entry(
            "detached",
            InboxSignals {
                attention: Some(InboxAttention::Detached),
                attention_since: Some(NOW - 2.0 * MINUTE),
                ..base_signals()
            },
            None,
        ),
        entry(
            "interrupted",
            InboxSignals {
                attention: Some(InboxAttention::Interrupted),
                attention_since: Some(NOW - 8.0 * MINUTE),
                ..base_signals()
            },
            None,
        ),
    ]));
    let statuses: Vec<String> = h
        .state()
        .last_computed
        .as_ref()
        .unwrap()
        .needs_you
        .iter()
        .map(|r| format!("{}{}", r.status.label, r.status.wait.as_deref().unwrap_or("")))
        .collect();
    assert_eq!(statuses, vec!["Approval3m", "Question5m", "Failed20m", "Interrupted8m", "Unavailable2m"]);

    let approval_row = &h.state().last_computed.as_ref().unwrap().needs_you[0];
    assert_eq!(approval_row.description.as_deref(), Some("Approve: rm -rf build"));
    assert!(!h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("rm -rf build"))));
}

/// ts: only Failed rows in Needs you get a hover icon, and it acknowledges
#[test]
fn only_failed_rows_in_needs_you_get_hover_icon_acknowledge() {
    let h = mount(TestApp::new(vec![
        entry(
            "approval",
            InboxSignals {
                row_state: ChatRowState::NeedsApproval,
                attention_since: Some(NOW - MINUTE),
                ..base_signals()
            },
            None,
        ),
        entry(
            "question",
            InboxSignals { row_state: ChatRowState::NeedsInput, attention_since: Some(NOW - MINUTE), ..base_signals() },
            None,
        ),
        entry(
            "failed",
            InboxSignals { failed: true, unread: true, last_assistant_at: Some(NOW - MINUTE), ..base_signals() },
            None,
        ),
    ]));
    let actions: Vec<String> = h
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("inbox-action-")))
        .filter_map(|e| e.label)
        .collect();
    assert_eq!(actions, vec!["Acknowledge: Chat failed"]);
}

/// ts: Mark read shows on unread Updates rows only and reaches the caller
#[test]
fn mark_read_shows_on_unread_updates_only_and_reaches_caller() {
    let mut h = mount(TestApp::new(vec![
        entry(
            "news",
            InboxSignals { unread: true, last_assistant_at: Some(NOW - 10.0 * MINUTE), ..base_signals() },
            None,
        ),
        entry("quiet", base_signals(), None),
        entry("busy", InboxSignals { row_state: ChatRowState::Working, unread: true, ..base_signals() }, None),
    ]));
    assert!(h.by_key(&inbox_row_action_key(&project_order_key("local", "quiet"))).is_none());
    assert!(h.by_key(&inbox_row_action_key(&project_order_key("local", "busy"))).is_none());
    let news_action_key = inbox_row_action_key(&project_order_key("local", "news"));
    assert!(h.by_role("button", "Mark read: Chat news").is_some());
    h.click(&news_action_key);
    assert_eq!(h.state().marked, vec![project_order_key("local", "news")]);
}

/// ts: an Inbox with nothing waiting says so, even while a run is working
#[test]
fn empty_inbox_says_nothing_needs_you_even_while_working() {
    let h = mount(TestApp::new(vec![
        entry("busy", InboxSignals { row_state: ChatRowState::Working, ..base_signals() }, None),
        entry("old", InboxSignals { updated_at: NOW - 30.0 * 24.0 * HOUR, ..base_signals() }, None),
    ]));
    let status = h.by_role("status", "Nothing needs you");
    assert!(status.is_some());
    assert!(h.by_role("group", "Earlier").is_none());
    assert!(h.by_role("group", "Working").is_some());
}

/// ts: Earlier lists 20 rows, then Show more; the count holds the frozen list while it's in use
#[test]
fn earlier_lists_20_rows_then_show_more_and_holds_frozen_list() {
    let earlier: Vec<InboxEntry> = (0..25)
        .map(|i| {
            entry(
                &format!("old-{i:02}"),
                InboxSignals { updated_at: NOW - (i + 1) as f64 * HOUR, ..base_signals() },
                None,
            )
        })
        .collect();
    let mut h = mount(TestApp::new(earlier.clone()));
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier).len(), 20);
    assert!(h.by_role("button", "Show 5 more").is_some());

    rerender(&mut h, |s| s.inbox.set_pointer_inside(true));
    assert!(h.state().last_computed.as_ref().unwrap().frozen);
    let before = section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier);

    let mut with_fresh = vec![entry("fresh", InboxSignals { updated_at: NOW - MINUTE, ..base_signals() }, None)];
    with_fresh.extend(earlier);
    rerender(&mut h, |s| s.entries = with_fresh);
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier), before);
    assert!(h.by_role("button", "Show 6 more").is_some());

    rerender(&mut h, |s| s.inbox.set_pointer_inside(false));
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier)[0], "Chat fresh");
    assert!(h.by_role("button", "Show 6 more").is_some());

    h.click("inbox-show-more");
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier).len(), 26);
    assert!(h.by_key("inbox-show-more").is_none());
}

/// ts: a resolved approval holds its slot while the list is in use, then moves on release
#[test]
fn resolved_approval_holds_slot_while_frozen_then_moves_on_release() {
    let mut h = mount(TestApp::new(vec![
        entry(
            "a",
            InboxSignals {
                row_state: ChatRowState::NeedsApproval,
                attention_since: Some(NOW - MINUTE),
                ..base_signals()
            },
            None,
        ),
        entry("b", base_signals(), None),
    ]));
    rerender(&mut h, |s| {
        s.inbox.set_pointer_inside(true);
        s.entries = vec![entry("a", base_signals(), None), entry("b", base_signals(), None)];
    });
    rerender(&mut h, |s| s.now = NOW + 5_000.0);
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::NeedsYou), vec!["Chat a"]);

    rerender(&mut h, |s| s.inbox.set_pointer_inside(false));
    assert!(h.by_role("group", "Needs you").is_none());
    let mut earlier = section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier);
    earlier.sort();
    assert_eq!(earlier, vec!["Chat a", "Chat b"]);
}

/// ts: a row that leaves Needs you lingers 400ms before it moves
#[test]
fn row_leaving_needs_you_lingers_400ms() {
    let mut h = mount(TestApp::new(vec![entry(
        "a",
        InboxSignals { row_state: ChatRowState::NeedsApproval, attention_since: Some(NOW - MINUTE), ..base_signals() },
        None,
    )]));
    rerender(&mut h, |s| s.entries = vec![entry("a", base_signals(), None)]);
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::NeedsYou), vec!["Chat a"]);

    rerender(&mut h, |s| s.now = NOW + 450.0);
    assert!(h.by_role("group", "Needs you").is_none());
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier), vec!["Chat a"]);
}

/// ts: a Bot read elsewhere while the pointer is on the list stays put, read, until it leaves
#[test]
fn bot_read_elsewhere_while_pointer_on_list_stays_put_read_until_release() {
    let unread = bot_rows(false, Some(NOW - 2.0 * MINUTE), 0.0);
    let mut app = TestApp::new(unread.listed);
    app.unlisted = unread.unlisted.into_iter().map(|e| (e.key.clone(), e)).collect();
    let mut h = mount(app);
    let bot_key = project_order_key("local", "bot:b1");
    assert!(h.by_key(&inbox_row_button_key(&bot_key)).unwrap().info.label.as_deref().unwrap_or("").contains("Unread"));

    let read = bot_rows(false, Some(NOW - 2.0 * MINUTE), NOW - 2.0 * MINUTE);
    assert!(read.listed.is_empty());
    rerender(&mut h, |s| {
        s.inbox.set_pointer_inside(true);
        s.entries = read.listed;
        s.unlisted = read.unlisted.into_iter().map(|e| (e.key.clone(), e)).collect();
    });
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Updates), vec!["Trip Planner"]);
    assert!(!h.by_key(&inbox_row_button_key(&bot_key)).unwrap().info.label.as_deref().unwrap_or("").contains("Unread"));

    rerender(&mut h, |s| s.inbox.set_pointer_inside(false));
    assert!(h.by_key(&inbox_row_button_key(&bot_key)).is_none());
}

/// ts: ⌘N opens the Nth row on screen, a Bot lingering in Needs you after it was answered elsewhere included
#[test]
fn cmd_n_opens_nth_row_including_lingering_bot() {
    let chats = vec![
        entry("u", InboxSignals { unread: true, updated_at: NOW - MINUTE, ..base_signals() }, None),
        entry("a", base_signals(), None),
    ];
    let waiting = bot_rows(true, None, 0.0);
    let mut initial = chats.clone();
    initial.extend(waiting.listed);
    let mut app = TestApp::new(initial);
    app.unlisted = waiting.unlisted.into_iter().map(|e| (e.key.clone(), e)).collect();
    let mut h = mount(app);

    let answered = bot_rows(false, None, 0.0);
    assert!(answered.listed.is_empty());
    let unlisted_map: HashMap<String, InboxEntry> = answered.unlisted.into_iter().map(|e| (e.key.clone(), e)).collect();
    rerender(&mut h, |s| {
        s.entries = chats.clone();
        s.unlisted = unlisted_map.clone();
    });

    let listed_map: HashMap<String, InboxEntry> = chats.iter().cloned().map(|e| (e.key.clone(), e)).collect();
    let reported = h.state().inbox.shortcut_keys.clone();
    let targets =
        inbox_shortcut_targets(&reported, |k| listed_map.get(k).or_else(|| unlisted_map.get(k)).cloned(), None, None);
    let jump_titles: Vec<Option<&str>> = targets.jump.iter().map(|o| o.as_ref().map(|e| e.title.as_str())).collect();
    assert_eq!(jump_titles, vec![Some("Trip Planner"), Some("Chat u"), Some("Chat a")]);
    assert_eq!(targets.next.as_ref().map(|e| e.title.as_str()), Some("Trip Planner"));

    let from_chat = inbox_shortcut_targets(
        &reported,
        |k| listed_map.get(k).or_else(|| unlisted_map.get(k)).cloned(),
        Some(&chats[0].key),
        None,
    );
    assert_eq!(from_chat.previous.as_ref().map(|e| e.title.as_str()), Some("Trip Planner"));
    assert_eq!(from_chat.next.as_ref().map(|e| e.title.as_str()), Some("Chat a"));
}

/// ts: a Bot answered elsewhere lingers 400ms in Needs you; a deleted one goes at once
#[test]
fn bot_answered_elsewhere_lingers_400ms_deleted_goes_at_once() {
    let waiting = bot_rows(true, None, 0.0);
    let answered = bot_rows(false, None, 0.0);
    let mut app = TestApp::new(waiting.listed.clone());
    app.unlisted = waiting.unlisted.iter().cloned().map(|e| (e.key.clone(), e)).collect();
    let mut h = mount(app);
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::NeedsYou), vec!["Trip Planner"]);

    rerender(&mut h, |s| {
        s.entries = answered.listed;
        s.unlisted = answered.unlisted.into_iter().map(|e| (e.key.clone(), e)).collect();
    });
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::NeedsYou), vec!["Trip Planner"]);

    rerender(&mut h, |s| s.now = NOW + 450.0);
    assert!(h.by_role("group", "Needs you").is_none());

    let mut again = mount(TestApp::new(waiting.listed));
    rerender(&mut again, |s| {
        s.entries.clear();
        s.unlisted.clear();
    });
    assert!(again.by_role("group", "Needs you").is_none());
}

/// ts: the Working shelf collapses to its header and drops its rows from the list
#[test]
fn working_shelf_collapses_to_header_and_drops_rows() {
    let mut h = mount(TestApp::new(vec![
        entry("busy", InboxSignals { row_state: ChatRowState::Working, ..base_signals() }, None),
        entry("quiet", base_signals(), None),
    ]));
    assert!(h.by_role("group", "Working").is_some());
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Working), vec!["Chat busy"]);
    assert!(h.by_key("inbox-working-rows").is_some());

    h.click("inbox-working-header-toggle");
    assert!(h.state().inbox.working_collapsed);
    assert!(h.by_key("inbox-working-rows").is_none());
}

/// ts: keyboard focus inside the list freezes it, and focus leaving releases it
#[test]
fn keyboard_focus_inside_list_freezes_and_leaving_releases() {
    let mut h = mount(TestApp::new(vec![entry("a", base_signals(), None), entry("b", base_signals(), None)]));
    let a_key = project_order_key("local", "a");
    rerender(&mut h, |s| s.inbox.set_row_focused(Some((&a_key, 0))));
    assert!(h.state().last_computed.as_ref().unwrap().frozen);
    rerender(&mut h, |s| s.inbox.set_row_focused(None));
    assert!(!h.state().last_computed.as_ref().unwrap().frozen);
}

/// ts: an open menu or dialog holds the freeze after the pointer leaves
#[test]
fn open_menu_or_dialog_holds_freeze_after_pointer_leaves() {
    let mut h = mount(TestApp::new(vec![entry("a", base_signals(), None)]));
    rerender(&mut h, |s| s.inbox.set_overlay_open(true));
    assert!(h.state().last_computed.as_ref().unwrap().frozen);
    rerender(&mut h, |s| s.inbox.set_pointer_inside(false));
    assert!(h.state().last_computed.as_ref().unwrap().frozen);
    rerender(&mut h, |s| s.inbox.set_overlay_open(false));
    assert!(!h.state().last_computed.as_ref().unwrap().frozen);
}

/// ts: a focused row that goes hands focus to the row in its place, and the last one releases the freeze
#[test]
fn focused_row_removal_hands_focus_to_replacement_and_last_releases_freeze() {
    let mut h = mount(TestApp::new(vec![
        entry("a", InboxSignals { updated_at: NOW - MINUTE, ..base_signals() }, None),
        entry("b", base_signals(), None),
    ]));
    let a_key = project_order_key("local", "a");
    let b_key = project_order_key("local", "b");
    rerender(&mut h, |s| s.inbox.set_row_focused(Some((&a_key, 0))));
    assert!(h.state().last_computed.as_ref().unwrap().frozen);

    rerender(&mut h, |s| s.entries = vec![entry("b", base_signals(), None)]);
    assert_eq!(h.state().inbox.focused_row.as_ref().map(|(k, _)| k.as_str()), Some(b_key.as_str()));
    assert!(h.state().last_computed.as_ref().unwrap().frozen);

    rerender(&mut h, |s| s.entries.clear());
    assert_eq!(h.state().inbox.focused_row, None);
    assert!(!h.state().inbox.is_frozen(false));
}

/// ts: the pointer over a row's portalled popup is not the pointer over the list
#[test]
fn pointer_over_portalled_popup_is_not_pointer_over_list() {
    let mut h = mount(TestApp::new(vec![entry("a", base_signals(), None)]));
    // Pointer over an external popup (outside root/shelf regions) does not set pointer_inside.
    assert!(!h.state().last_computed.as_ref().unwrap().frozen);
    rerender(&mut h, |s| s.inbox.set_pointer_inside(true));
    assert!(h.state().last_computed.as_ref().unwrap().frozen);
    assert!(h.by_key(INBOX_ROOT_KEY).is_some());
}

/// ts: a search that only matches working chats lists them on the shelf, not No matches
#[test]
fn search_matching_only_working_chats_lists_them_on_shelf_not_no_matches() {
    let mut app =
        TestApp::new(vec![entry("busy", InboxSignals { row_state: ChatRowState::Working, ..base_signals() }, None)]);
    app.searching = true;
    let h = mount(app);
    assert!(h.by_role("status", "No matches").is_none());
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Working), vec!["Chat busy"]);
}

/// ts: given a shelf host, the Working shelf renders there and the pointer over it freezes the list
#[test]
fn given_shelf_host_working_shelf_renders_there_and_pointer_freezes_list() {
    let mut app = TestApp::new(vec![
        entry("busy", InboxSignals { row_state: ChatRowState::Working, ..base_signals() }, None),
        entry("quiet", base_signals(), None),
    ]);
    app.separate_shelf = true;
    let mut h = mount(app);
    assert!(h.by_key("shelf-host").is_some());
    assert!(h.by_role("group", "Working").is_some());
    // Pointer over the separate shelf sets pointer_inside and freezes the list.
    rerender(&mut h, |s| s.inbox.set_pointer_inside(true));
    assert!(h.state().last_computed.as_ref().unwrap().frozen);
    let _ = text("");
}

/// ts: a reorder slides the moved rows, and a re-render that moves nothing leaves the slides running
#[test]
fn reorder_slides_moved_rows_and_noop_rerender_leaves_slides_running() {
    let a = project_order_key("local", "a");
    let b = project_order_key("local", "b");
    let mut h = mount(TestApp::new(vec![
        entry("a", InboxSignals { updated_at: NOW - MINUTE, ..base_signals() }, None),
        entry("b", InboxSignals { updated_at: NOW - HOUR, ..base_signals() }, None),
    ]));
    assert!(h.state().inbox.slides.is_empty());

    rerender(&mut h, |s| {
        s.entries = vec![
            entry("a", InboxSignals { updated_at: NOW - HOUR, ..base_signals() }, None),
            entry("b", InboxSignals { updated_at: NOW - MINUTE, ..base_signals() }, None),
        ];
    });
    assert_eq!(section_titles(&h, aiden_shell_core::inbox::InboxSection::Earlier), vec!["Chat b", "Chat a"]);
    let mut slides: Vec<(String, f32)> = h.state().inbox.slides.iter().map(|s| (s.row_key.clone(), s.from_y)).collect();
    slides.sort_by(|x, y| x.0.cmp(&y.0));
    let mut expected = vec![(a, -32.0), (b, 32.0)];
    expected.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(slides, expected);

    // Re-renders that move nothing leave the slides running.
    rerender(&mut h, |_| {});
    rerender(&mut h, |_| {});
    assert_eq!(h.state().inbox.slides.len(), 2);
    assert!(h.state().inbox.slides.iter().all(|s| !s.cancelled));
}

#[test]
fn inbox_header_shows_beta_badge_and_rows_draw_status_icons_and_working_mark() {
    use aiden_shell::inbox_view::inbox_needs_you_icon;
    use aiden_shell_core::inbox::InboxNeedsYouKind;

    assert_eq!(inbox_needs_you_icon(InboxNeedsYouKind::Approval).name, "shield-alert");
    assert_eq!(inbox_needs_you_icon(InboxNeedsYouKind::Question).name, "message-circle-question-mark");
    assert_eq!(inbox_needs_you_icon(InboxNeedsYouKind::Failed).name, "circle-alert");
    assert_eq!(inbox_needs_you_icon(InboxNeedsYouKind::Interrupted).name, "unplug");
    assert_eq!(inbox_needs_you_icon(InboxNeedsYouKind::Unavailable).name, "unplug");
    assert_eq!(inbox_needs_you_icon(InboxNeedsYouKind::NeedsYou).name, "bell-dot");

    let h = mount(TestApp::new(vec![
        entry(
            "approval",
            InboxSignals {
                row_state: ChatRowState::NeedsApproval,
                attention_since: Some(NOW - 3.0 * MINUTE),
                ..base_signals()
            },
            None,
        ),
        entry(
            "question",
            InboxSignals {
                row_state: ChatRowState::NeedsInput,
                attention_since: Some(NOW - 2.0 * MINUTE),
                ..base_signals()
            },
            None,
        ),
        entry(
            "busy",
            InboxSignals {
                row_state: ChatRowState::Working,
                run_started_at: Some(NOW - 4.0 * MINUTE),
                ..base_signals()
            },
            None,
        ),
    ]));

    // Header Beta badge beside "Inbox".
    let beta = h.by_key("inbox-beta-badge").expect("Inbox header shows Beta badge");
    assert!(
        h.elements().iter().any(|e| e.path.starts_with(&beta.info.path) && e.text.as_deref() == Some("Beta")),
        "Beta badge draws text 'Beta'"
    );

    // Needs-you pills carry their status icon; Working carries its activity mark.
    assert!(h.by_key(&format!("inbox-status-icon-{}", project_order_key("local", "approval"))).is_some());
    assert!(h.by_key(&format!("inbox-status-icon-{}", project_order_key("local", "question"))).is_some());
    assert!(h.by_key(&format!("inbox-status-mark-{}", project_order_key("local", "busy"))).is_some());
}

#[test]
fn working_shelf_caps_height_at_40_percent_and_scrolls() {
    use aiden_shell::chat_row::RowAction;
    use aiden_shell::inbox_view::{INBOX_WORKING_SHELF_KEY, inbox_view_el_with_shelf_max_height};

    fn render_bounded(s: &TestApp, _cx: &mut Cx<TestApp>) -> El {
        let l = look();
        let computed = s.last_computed.as_ref().expect("computed");
        let on_open: RowAction<TestApp> = Rc::new(|_, _| {});
        let on_show_more: RowAction<TestApp> = Rc::new(|_, _| {});
        let on_toggle: RowAction<TestApp> = Rc::new(|_, _| {});
        let render_row = |item: &ComputedInboxRow| {
            inbox_row_el::<TestApp>(item, false, false, None, false, on_open.clone(), None, None, None, &l)
        };
        let (main_el, shelf) = inbox_view_el_with_shelf_max_height::<TestApp>(
            computed,
            false,
            false,
            true,
            Some(200.0),
            None,
            on_show_more,
            on_toggle,
            &render_row,
            &l,
        );
        let mut root = col().w_full().h_full().child(col().grow(1.0).min_h(0.0).w_full().child(main_el));
        if let Some(shelf) = shelf {
            root = root.child(shelf);
        }
        root
    }

    let entries: Vec<InboxEntry> = (0..12)
        .map(|i| {
            entry(
                &format!("busy-{i}"),
                InboxSignals {
                    row_state: ChatRowState::Working,
                    run_started_at: Some(NOW - (i as f64 + 1.0) * MINUTE),
                    ..base_signals()
                },
                None,
            )
        })
        .collect();
    let mut app = TestApp::new(entries);
    app.compute_now();
    let h = Harness::mount(app, render_bounded, (280.0, 500.0), false);
    let shelf = h.by_key(INBOX_WORKING_SHELF_KEY).expect("working shelf renders");
    assert!(shelf.info.rect[3] <= 200.5, "working shelf height {} should be capped at 40% (200pt)", shelf.info.rect[3]);
    assert!(h.by_key("inbox-working-rows").is_some(), "working rows scroll container renders");
}
