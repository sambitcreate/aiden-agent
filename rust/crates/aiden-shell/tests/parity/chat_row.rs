//! port-of: renderer/components/sidebar/chat-row.test.tsx

use std::rc::Rc;

use aiden_rune_test::Harness;
use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell::chat_row::ChatRow;
use aiden_shell::host::started_by_chat_label;
use aiden_shell::look::Look;
use aiden_shell::parts::{row_group, section_header};
use aiden_ui::platform::Host;
use rune::{Cx, El, text};

use crate::support::{Piece, a11y_node, busy, mount_el};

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
        .filter(|e| e.role == "image" && e.key.as_deref().is_some_and(|k| k.starts_with("row-")))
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
