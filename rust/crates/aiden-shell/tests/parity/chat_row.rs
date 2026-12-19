//! port-of: renderer/components/sidebar/chat-row.test.tsx

use std::rc::Rc;

use aiden_rune_test::Harness;
use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell::chat_row::ChatRow;
use aiden_shell::fake::{Call, FakeShell};
use aiden_shell::host::{
    ChatLead, SidebarRemoteChatRef, SidebarRemoteProject, SidebarRemoteRows, from_lead_label, started_by_chat_label,
    started_by_label,
};
use aiden_shell::inbox_view::{ComputedInboxRow, inbox_row_action_key, inbox_row_button_key, inbox_row_el};
use aiden_shell::look::Look;
use aiden_shell::parts::{row_group, section_header};
use aiden_shell::row_menus::{
    RemoteRowAction, RemoteRowActionId, TriageMenu, inbox_triage_entries, remote_chat_row_menu,
};
use aiden_ui::platform::Host;
use rune::{Cx, El, text};

use aiden_shell_core::inbox::{
    InboxEntry, InboxEntrySource, InboxHost, InboxNeedsYouKind, InboxRemoteChat, InboxRemoteProject, InboxRemoteRows,
    InboxRowActionKind, InboxRowStatus, InboxSection, InboxSignals, InboxStatusTone, InboxTriageKind, InboxTriageOffer,
};
use aiden_shell_core::sidebar::SidebarView;
use aiden_ui::components::overlay::MenuEntry;

use crate::support::{Piece, a11y_node, busy, chat, menu_items, mount, mount_el, one_workspace, states};

fn look() -> Look {
    Look::new(false, Host::MacOs, false, true)
}

fn row(f: impl FnOnce(&mut ChatRow<Piece>)) -> Harness<Piece> {
    let mut r = ChatRow::<Piece>::new("row", "Fix the build", Rc::new(|_, _| {}));
    f(&mut r);
    mount_el(r.build(&look()))
}

fn menu(r: &mut ChatRow<Piece>) {
    r.menu = Some(Rc::new(|_, _, _, _| {}));
}

/// The status pills' accessible names. The row button's name reads them after the title, as
/// the web's button reads its labelled images.
fn pills(h: &Harness<Piece>) -> Vec<String> {
    let pills: Vec<String> = h
        .elements()
        .into_iter()
        .filter(|e| matches!(e.role, "image" | "img") && e.key.as_deref().is_some_and(|k| k.starts_with("row-")))
        .filter_map(|e| e.label)
        .collect();
    let name = std::iter::once("Fix the build".to_owned()).chain(pills.iter().cloned()).collect::<Vec<_>>().join(" ");
    assert_eq!(a11y_node(h, "row").unwrap()["name"], name.as_str());
    pills
}

fn shows_title(h: &Harness<Piece>) -> bool {
    h.elements().iter().any(|e| e.text.as_deref() == Some("Fix the build"))
}

/// ts: each row state shows its one status pill next to the title
#[test]
fn each_row_state_shows_one_pill() {
    for (state, expected) in [
        (ChatRowState::NeedsApproval, vec!["Needs approval"]),
        (ChatRowState::NeedsInput, vec!["Needs input"]),
        (ChatRowState::Working, vec!["Working"]),
        (ChatRowState::Idle, vec![]),
    ] {
        let h = row(|r| r.state = state);
        assert_eq!(pills(&h), expected, "{state:?}");
        assert!(shows_title(&h), "{state:?}");
    }
    let h = row(|r| {
        r.unread = true;
        r.failed = true;
    });
    assert_eq!(pills(&h), ["Failed"]);
}

/// ts: the open chat never shows unread, other rows do
#[test]
fn the_open_chat_never_shows_unread() {
    assert_eq!(pills(&row(|r| r.unread = true)), ["Unread"]);
    let open = row(|r| {
        r.unread = true;
        r.selected = true;
    });
    assert!(pills(&open).is_empty());
    assert!(open.by_key("row-unread").is_none());
    assert_eq!(a11y_node(&open, "row").unwrap()["current"], "page");
}

/// ts: aria-busy is true only while Working or while the caller reports extra work
#[test]
fn busy_only_while_working_or_reported() {
    assert!(busy(&row(|r| r.state = ChatRowState::Working), "row"));
    for state in [ChatRowState::NeedsApproval, ChatRowState::NeedsInput, ChatRowState::Idle] {
        assert!(
            !busy(
                &row(|r| {
                    r.state = state;
                    r.unread = true;
                }),
                "row"
            ),
            "{state:?}"
        );
    }
    assert!(busy(&row(|r| r.busy = true), "row"));
}

/// ts: holding the shortcut modifier swaps the ••• button for the shortcut hint
#[test]
fn the_shortcut_modifier_swaps_more_for_the_hint() {
    let hidden = row(|r| {
        menu(r);
        r.shortcut_hint = Some("⌘1".into());
    });
    assert!(hidden.by_key("row-hint").is_none());
    assert_eq!(a11y_node(&hidden, "row-more").unwrap()["hasPopup"], "menu");

    let revealed = row(|r| {
        menu(r);
        r.shortcut_hint = Some("⌘1".into());
        r.shortcuts_revealed = true;
    });
    assert!(revealed.elements().iter().any(|e| e.text.as_deref() == Some("⌘1")));
    assert!(revealed.by_key("row-more").is_none());
}

struct Group {
    toggles: u32,
    expanded: bool,
}

fn group_view(s: &Group, _cx: &mut Cx<Group>) -> El {
    row_group::<Group>(
        "ws",
        s.expanded,
        &aiden_icons::lucide::FOLDER,
        "aiden-agent",
        "aiden-agent workspace",
        true,
        Rc::new(|s: &mut Group, _| s.toggles += 1),
        None,
        vec![text("child").key("child-row")],
        &look(),
    )
}

/// ts: clicking a row group's header asks to toggle it
#[test]
fn clicking_a_group_header_asks_to_toggle() {
    let mut h = Harness::mount(Group { toggles: 0, expanded: false }, group_view, (400.0, 200.0), false);
    let header = h.by_role("button", "Expand aiden-agent workspace").unwrap();
    h.click_node(&header);
    assert_eq!(h.state().toggles, 1);
}

/// ts: a row group shows its rows only while expanded and names the toggle for the next step
#[test]
fn a_group_shows_rows_only_while_expanded() {
    let open = Harness::mount(Group { toggles: 0, expanded: true }, group_view, (400.0, 200.0), false);
    let header = a11y_node(&open, "ws").unwrap();
    assert_eq!(header["name"], "Collapse aiden-agent workspace");
    assert!(header["states"].to_string().contains("expanded"));
    assert!(open.by_key("child-row").is_some());

    let closed = Harness::mount(Group { toggles: 0, expanded: false }, group_view, (400.0, 200.0), false);
    let header = a11y_node(&closed, "ws").unwrap();
    assert_eq!(header["name"], "Expand aiden-agent workspace");
    assert!(header["states"].to_string().contains("collapsed"));
    assert!(closed.by_key("child-row").is_none());
}

/// ts: a section header shows its count and only becomes a button when collapsible
#[test]
fn a_section_header_shows_its_count() {
    let texts = |h: &Harness<Piece>| h.elements().iter().filter_map(|e| e.text.clone()).collect::<Vec<_>>();
    let plain = mount_el(section_header::<Piece>("today", "Today", Some(3), None, None, &look()));
    assert_eq!(texts(&plain), ["Today", "3"]);
    assert!(plain.all_by_role("button").is_empty());
    let bare = mount_el(section_header::<Piece>("today", "Today", None, None, None, &look()));
    assert_eq!(texts(&bare), ["Today"]);

    let collapsible =
        mount_el(section_header::<Piece>("done", "Done", None, Some((false, Rc::new(|_, _| {}))), None, &look()));
    let toggle = a11y_node(&collapsible, "done-toggle").unwrap();
    assert_eq!(toggle["role"], "button");
    assert_eq!(toggle["name"], "Done");
    assert!(toggle["states"].to_string().contains("collapsed"));
}

/// ts: a chat another chat started names that chat on its row and in its description
#[test]
fn a_chat_another_chat_started_names_it() {
    let h = row(|r| r.started_by_chat = Some(started_by_chat_label("Release prep")));
    assert_eq!(a11y_node(&h, "row").unwrap()["description"], "Started by “Release prep”");
    assert!(shows_title(&h), "the title still shows");
    assert_eq!(started_by_chat_label(""), "Started by a deleted chat");
    let plain = row(|_| {});
    assert!(a11y_node(&plain, "row").unwrap().get("description").is_none());
}

/// ts: a chat a Bot started names the Bot, not a chat, and still reads when the Bot is gone
#[test]
fn a_chat_a_bot_started_names_the_bot() {
    let h = row(|r| r.started_by_chat = Some(started_by_label(ChatLead::Bot(Some("COS")))));
    assert_eq!(a11y_node(&h, "row").unwrap()["description"], "Started by COS");
    assert_eq!(from_lead_label(ChatLead::Bot(Some("COS"))), "From COS");
    assert_eq!(started_by_label(ChatLead::Bot(None)), "Started by a deleted Bot");
    assert_eq!(from_lead_label(ChatLead::Bot(None)), "From the Bot that started this one");
    assert_eq!(started_by_label(ChatLead::Chat(Some("Release prep"))), "Started by “Release prep”");
}

const REMOTE_KEY: &str = "remote:host-1:chat-1";

fn actions(disabled: bool) -> Vec<RemoteRowAction> {
    vec![
        RemoteRowAction { id: RemoteRowActionId::Open, disabled: false },
        RemoteRowAction { id: RemoteRowActionId::MarkRead, disabled },
        RemoteRowAction { id: RemoteRowActionId::Rename, disabled },
    ]
}

/// A shell whose only chat lives on the paired computer Studio Mac.
fn remote_shell(stale: bool, inbox: bool) -> FakeShell {
    let mut s = one_workspace(&[]);
    s.data.caps.inbox = true;
    s.ui.view = if inbox { SidebarView::Inbox } else { SidebarView::Recent };
    let at = s.data.now - 60_000.0;
    let mut remote = chat(REMOTE_KEY, "remote:host-1:ws-1", "Fix the build", at);
    remote.unread = true;
    remote.remote = Some(SidebarRemoteChatRef {
        host_id: "host-1".into(),
        host_label: "Studio Mac".into(),
        chat_id: "chat-1".into(),
        stale,
        actions: actions(stale),
        can_triage: true,
        can_mark_read: true,
    });
    s.remote = Some(SidebarRemoteRows {
        show_local: true,
        projects: vec![SidebarRemoteProject {
            key: "remote:host-1:ws-1".into(),
            name: "aiden".into(),
            search_text: None,
            created_at: Some(at),
            last_activity_at: Some(at),
            host_id: "host-1".into(),
            host_label: "Studio Mac".into(),
            workspace_id: "ws-1".into(),
            branch_name: None,
            stale,
        }],
        chats: vec![remote],
        inbox: vec![InboxRemoteRows {
            projects: vec![InboxRemoteProject { key: "remote:host-1:ws-1".into(), name: "aiden".into() }],
            chats: vec![InboxRemoteChat {
                key: REMOTE_KEY.into(),
                chat_id: "chat-1".into(),
                host_id: "host-1".into(),
                host_label: "Studio Mac".into(),
                project_key: "remote:host-1:ws-1".into(),
                title: "Fix the build".into(),
                row_state: ChatRowState::Idle,
                unread: true,
                last_run_failed: false,
                stale,
                created_at: Some(at),
                last_activity_at: Some(at),
                attention_since: None,
                attention_summary: None,
                run_started_at: None,
                last_assistant_at: Some(at),
                last_assistant_message_id: Some("m1".into()),
                triage: None,
            }],
        }],
        inbox_hosts: vec![InboxHost {
            id: "host-1".into(),
            label: "Studio Mac".into(),
            availability: aiden_shell_core::inbox::HostAvailability::Online,
        }],
        ..SidebarRemoteRows::default()
    });
    s
}

/// Opens the remote row's menu and returns the mounted shell.
fn open_remote_menu(s: FakeShell) -> Harness<FakeShell> {
    let more = if s.ui.view == SidebarView::Inbox {
        format!("inbox-more-{REMOTE_KEY}")
    } else {
        format!("chat-{REMOTE_KEY}-more")
    };
    let mut h = mount(s);
    h.click(&more);
    h.settle();
    h
}

fn choose(h: &mut Harness<FakeShell>, label: &str) {
    let item = h.by_role("menuitem", label).unwrap_or_else(|| panic!("no {label} item"));
    h.click_node(&item);
    h.settle();
}

/// ts: a remote row carries its host marker and a ••• menu named for the chat
#[test]
fn a_remote_row_carries_its_host_marker_and_menu() {
    let live = row(|r| {
        r.remote = Some(("Studio Mac".into(), false));
        menu(r);
    });
    assert_eq!(pills(&live), ["On Studio Mac"]);
    let more = a11y_node(&live, "row-more").unwrap();
    assert_eq!(more["name"], "More for Fix the build");
    assert_eq!(more["hasPopup"], "menu");

    let stale = row(|r| r.remote = Some(("Studio Mac".into(), true)));
    assert_eq!(pills(&stale), ["On Studio Mac, offline"]);
    assert!(stale.by_key("row-more").is_none(), "a row without actions has no ••• button");
}

/// ts: a remote row's menu lists the granted actions, keeps disabled ones unselectable, and runs the chosen one
#[test]
fn a_remote_rows_menu_lists_the_granted_actions() {
    let mut h = open_remote_menu(remote_shell(true, false));
    assert_eq!(menu_items(&h), ["Open", "Mark read", "Rename"]);
    let disabled =
        |h: &Harness<FakeShell>, id: &str| states(h, &format!("chat-menu-{id}")).iter().any(|s| s == "disabled");
    assert!(!disabled(&h, "remote-open"));
    assert!(disabled(&h, "remote-mark-read"));
    assert!(disabled(&h, "rename"));
    choose(&mut h, "Rename");
    assert!(h.state().ui.dialog.is_none());
    if h.by_role("menuitem", "Open").is_none() {
        h.click(&format!("chat-{REMOTE_KEY}-more"));
        h.settle();
    }
    choose(&mut h, "Open");
    assert_eq!(h.state().calls, [Call::OpenRemote("host-1/chat-1".into())], "a disabled item never runs its action");
}

/// ts: a remote row's live menu runs Mark read and Rename
#[test]
fn a_remote_rows_live_menu_runs_mark_read_and_rename() {
    let mut h = open_remote_menu(remote_shell(false, false));
    choose(&mut h, "Mark read");
    assert_eq!(h.state().calls, [Call::MarkRemoteRead("host-1/chat-1".into())]);

    let mut h = open_remote_menu(remote_shell(false, false));
    choose(&mut h, "Rename");
    assert!(
        h.elements()
            .iter()
            .any(|e| { e.text.as_deref() == Some("Choose the name shown for this conversation on Studio Mac.") })
    );
    h.update(|s, tx| {
        s.ui.rename_edit = rune::TextEdit::new("Ship it");
        aiden_shell::dialogs::commit_rename(s, tx);
    });
    assert_eq!(h.state().calls, [Call::RenameRemote("host-1/chat-1".into(), "Ship it".into())]);
}

fn inbox_item(f: impl FnOnce(&mut ComputedInboxRow)) -> ComputedInboxRow {
    let mut item = ComputedInboxRow {
        key: "local:c1".into(),
        entry: InboxEntry {
            key: "local:c1".into(),
            title: "Fix the build".into(),
            project: "aiden".into(),
            host_id: "local".into(),
            host_label: "This Mac".into(),
            pending: None,
            source: InboxEntrySource::Local { chat_id: "c1".into() },
            signals: InboxSignals { host_online: true, ..InboxSignals::default() },
        },
        section: InboxSection::Updates,
        status: InboxRowStatus {
            label: "2h".into(),
            tone: InboxStatusTone::Quiet,
            needs_you: None,
            wait: None,
            spoken: None,
        },
        description: None,
        dimmed: false,
        action: None,
    };
    f(&mut item);
    item
}

struct Row {
    item: ComputedInboxRow,
    opened: u32,
    acted: u32,
}

fn row_view(s: &Row, _cx: &mut Cx<Row>) -> El {
    let on_action = s
        .item
        .action
        .map(|_| Rc::new(|s: &mut Row, _: &mut rune::Tx| s.acted += 1) as aiden_shell::chat_row::RowAction<Row>);
    let open: aiden_shell::chat_row::RowAction<Row> = Rc::new(|s, _| s.opened += 1);
    inbox_row_el::<Row>(&s.item, false, true, None, false, open, on_action, None, None, &look())
}

fn inbox_row(f: impl FnOnce(&mut ComputedInboxRow)) -> Harness<Row> {
    Harness::mount(Row { item: inbox_item(f), opened: 0, acted: 0 }, row_view, (400.0, 200.0), false)
}

fn inbox_name(h: &Harness<Row>) -> String {
    a11y_node(h, &inbox_row_button_key("local:c1")).unwrap()["name"].as_str().unwrap().to_owned()
}

/// ts: an Inbox row's name leads with its title and says Unread once, at the end
#[test]
fn an_inbox_rows_name_leads_with_its_title() {
    let unread = inbox_row(|r| r.entry.signals.unread = true);
    assert_eq!(inbox_name(&unread), "Fix the build, aiden, 2h, Unread");
    assert_eq!(inbox_name(&inbox_row(|_| {})), "Fix the build, aiden, 2h");
    let waiting = inbox_row(|r| {
        r.entry.project = "aiden · Studio".into();
        r.status = InboxRowStatus {
            label: "Approval".into(),
            tone: InboxStatusTone::Warning,
            needs_you: Some(InboxNeedsYouKind::Approval),
            wait: Some("4m".into()),
            spoken: None,
        };
    });
    assert_eq!(inbox_name(&waiting), "Fix the build, aiden · Studio, Approval, 4m");
}

/// ts: an Inbox row's action runs without opening the chat, and a dimmed row offers none
#[test]
fn an_inbox_rows_action_runs_without_opening() {
    let key = inbox_row_action_key("local:c1");
    let marked = |dimmed| {
        inbox_row(move |r| {
            r.entry.signals.unread = true;
            r.action = Some(InboxRowActionKind::MarkRead);
            r.dimmed = dimmed;
        })
    };
    let mut h = marked(false);
    let action = h.by_role("button", "Mark read: Fix the build").unwrap();
    h.click_node(&action);
    assert_eq!((h.state().acted, h.state().opened), (1, 0));
    assert!(marked(true).by_key(&key).is_none());
}

/// ts: an Inbox row describes its request and keeps its leading icon
#[test]
fn an_inbox_row_describes_its_request() {
    let h = inbox_row(|r| {
        r.description = Some("Approve: rm -rf build".into());
        r.status = InboxRowStatus {
            label: "Approval".into(),
            tone: InboxStatusTone::Warning,
            needs_you: Some(InboxNeedsYouKind::Approval),
            wait: None,
            spoken: None,
        };
    });
    let button = a11y_node(&h, &inbox_row_button_key("local:c1")).unwrap();
    assert_eq!(button["description"], "Approve: rm -rf build");
    assert!(h.by_key("inbox-status-icon-local:c1").is_some());
}

fn labels(entries: &[MenuEntry]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|e| match e {
            MenuEntry::Item(i) | MenuEntry::Sub { item: i, .. } => Some(i.label.clone()),
            _ => None,
        })
        .collect()
}

/// ts: an Inbox remote row's menu offers the same one action as its hover icon
#[test]
fn an_inbox_remote_rows_menu_offers_its_one_action() {
    for (kind, label) in [(InboxRowActionKind::Acknowledge, "Acknowledge"), (InboxRowActionKind::MarkRead, "Mark read")]
    {
        // Open first, then the row's one action, named as the hover icon names it; no separate Mark read.
        assert_eq!(labels(&remote_chat_row_menu(&actions(false), Some(Some(kind)), None)), ["Open", label, "Rename"]);
        assert_eq!(kind.accessible_label("Fix the build"), format!("{label}: Fix the build"));
    }
    assert_eq!(labels(&remote_chat_row_menu(&actions(false), Some(None), None)), ["Open", "Rename"]);

    // On the live row, both the hover icon and the menu item mark the paired computer's chat read.
    let mut h = open_remote_menu(remote_shell(false, true));
    choose(&mut h, "Mark read");
    h.click(&inbox_row_action_key(REMOTE_KEY));
    let read = Call::MarkRemoteRead("host-1/chat-1".into());
    assert_eq!(h.state().calls, [read.clone(), read]);
}

const OFFER: InboxTriageOffer =
    InboxTriageOffer { done_and_snooze: true, also_mark_read: false, done: false, snoozed: false };

fn triage(pinned: bool, offer: InboxTriageOffer, disabled: bool) -> Vec<MenuEntry> {
    inbox_triage_entries(&TriageMenu { pinned, offer, disabled, snooze_open: false })
}

fn local_inbox() -> FakeShell {
    let mut s = one_workspace(&["Fix the build"]);
    s.data.caps.inbox = true;
    s.data.open_chat = None;
    s.data.chats[0].unread = true;
    s.data.chats[0].last_assistant_at = Some(s.data.chats[0].last_activity_at);
    s.ui.view = SidebarView::Inbox;
    s
}

fn open_inbox_menu(s: FakeShell) -> Harness<FakeShell> {
    let mut h = mount(s);
    h.click("inbox-more-local:c1");
    h.settle();
    h
}

/// ts: an Inbox row's triage lives in its menus only, and Snooze sends an absolute time
#[test]
fn an_inbox_rows_triage_lives_in_its_menus() {
    let mut s = local_inbox();
    // Saturday 31 October 2026, 15:00 UTC.
    s.data.now = 1_793_458_800_000.0;
    s.data.chats[0].last_activity_at = s.data.now - 60_000.0;
    s.data.chats[0].last_assistant_at = Some(s.data.now - 60_000.0);
    let mut h = mount(s);
    for name in ["Pin", "Mark done", "Snooze"] {
        assert!(h.by_role("button", name).is_none(), "no inline {name}");
    }
    h.click("inbox-more-local:c1");
    h.settle();
    let items = menu_items(&h);
    assert!(items.windows(3).any(|w| w == ["Pin", "Mark done", "Snooze"]), "{items:?}");
    choose(&mut h, "Snooze");
    let presets: Vec<String> = ["hour", "evening", "tomorrow", "next_week"]
        .into_iter()
        .filter(|p| h.by_key(&format!("sidebar-snooze-submenu-snooze-{p}")).is_some())
        .map(str::to_owned)
        .collect();
    assert_eq!(presets, ["hour", "evening", "tomorrow", "next_week"]);
    h.click("sidebar-snooze-submenu-snooze-tomorrow");
    // Sunday 09:00 UTC.
    let until = 1_793_523_600_000.0;
    assert_eq!(h.state().calls, [Call::Triage("c1".into(), InboxTriageKind::Snooze, Some(until))]);

    // A pinned row offers Unpin; a host that can't take writes disables every item.
    let entries = triage(true, OFFER, true);
    assert_eq!(labels(&entries), ["Unpin", "Mark done", "Snooze"]);
    assert!(entries.iter().all(|e| matches!(
        e,
        MenuEntry::Item(i) | MenuEntry::Sub { item: i, .. } if i.disabled
    )));
    // An offline computer's row shows them disabled, and none of them acts.
    let mut h = open_remote_menu(remote_shell(true, true));
    choose(&mut h, "Pin");
    assert!(h.state().calls.is_empty());
}

/// ts: a Done or snoozed row's menu takes it back, and a row that waits on the person offers Pin alone
#[test]
fn a_done_or_snoozed_rows_menu_takes_it_back() {
    let offer = |done_and_snooze, done, snoozed| {
        labels(&triage(false, InboxTriageOffer { done_and_snooze, also_mark_read: false, done, snoozed }, false))
    };
    assert_eq!(offer(true, true, false), ["Pin", "Mark not done", "Snooze"]);
    assert_eq!(offer(true, false, true), ["Pin", "Mark done", "Unsnooze"]);
    assert_eq!(offer(false, false, false), ["Pin"]);
    assert_eq!(offer(false, false, true), ["Pin", "Unsnooze"]);

    // Searching shows triaged rows; their menus send the reverse write.
    for (label, kind) in [("Mark not done", InboxTriageKind::Undone), ("Unsnooze", InboxTriageKind::Unsnooze)] {
        let mut s = local_inbox();
        let now = s.data.now;
        s.data.chats[0].triage = Some(aiden_shell_core::inbox::ChatTriageEntry {
            revision: 1.0,
            updated_at: now,
            pinned_at: None,
            done_at: (kind == InboxTriageKind::Undone).then_some(now),
            snoozed_until: (kind == InboxTriageKind::Unsnooze).then_some(now + 3_600_000.0),
        });
        s.ui.search = rune::TextEdit::new("Fix");
        let mut h = open_inbox_menu(s);
        choose(&mut h, label);
        assert_eq!(h.state().calls, [Call::Triage("c1".into(), kind, None)]);
    }
}

/// ts: an Inbox remote row's triage follows its one action, as on a local row
#[test]
fn an_inbox_remote_rows_triage_follows_its_action() {
    let mut h = open_remote_menu(remote_shell(false, true));
    assert_eq!(menu_items(&h), ["Open", "Mark read", "Pin", "Mark done", "Snooze", "Rename"]);
    choose(&mut h, "Mark done");
    assert_eq!(h.state().calls, [Call::TriageRemote("host-1/chat-1".into(), InboxTriageKind::Done, None)]);
}
