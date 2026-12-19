//! port-of: renderer/components/chat-sidebar-scope.test.tsx
//!
//! The mounted shell with design mode's scope. The last TS case (a refused Design canvas on
//! delete) needs the app, so it runs in `apps/aiden-desktop/tests/parity/chat_sidebar_scope.rs`.

use aiden_rune_test::Harness;
use aiden_shell::fake::FakeShell;
use aiden_shell::sidebar::{SCOPE_BACK_KEY, SCOPE_HEADING_KEY, SCOPE_LIST_KEY, chat_key, group_key};

use crate::support::{chat, focused, host, list_tab_stops, mount, states};

const RESTORE: &str = "Show only site";

fn mount_scoped(scope: Option<&str>) -> Harness<FakeShell> {
    let mut s = FakeShell::new(host(), (1280.0, 800.0));
    s.data.workspaces = vec![FakeShell::workspace("site", "site", 1.0), FakeShell::workspace("docs", "docs", 1.0)];
    s.data.chats = vec![
        chat("hero", "site", "Chat hero", 30.0),
        chat("pricing", "site", "Chat pricing", 20.0),
        chat("guide", "docs", "Chat guide", 25.0),
    ];
    s.data.open_chat = Some("hero".into());
    s.ui.expanded = ["site".to_owned()].into();
    s.scope = scope.map(str::to_owned);
    mount(s)
}

/// The chat rows in order, by name.
fn chat_rows(h: &Harness<FakeShell>) -> Vec<String> {
    h.all_by_role("button")
        .iter()
        .filter_map(|n| n.name())
        .filter(|n| n.starts_with("Chat "))
        .map(str::to_owned)
        .collect()
}

fn back_row(h: &Harness<FakeShell>) -> bool {
    h.by_role("button", "All workspaces").is_some()
}

fn full_list(h: &Harness<FakeShell>) -> bool {
    h.by_key(&group_key("docs")).is_some()
}

/// ts: a scoped sidebar lists only the workspace's chats under its name and path, after ‹ All workspaces
#[test]
fn a_scoped_sidebar_lists_only_the_workspaces_chats_after_all_workspaces() {
    let h = mount_scoped(Some("site"));
    assert_eq!(chat_rows(&h), ["Chat hero", "Chat pricing"]);
    assert!(h.by_role("heading", "site").is_some());
    let path = h.by_key(&format!("{SCOPE_HEADING_KEY}-path")).expect("the path under the name");
    assert_eq!(path.info.text.as_deref(), Some("/Users/me/site"));
    assert!(!full_list(&h), "other workspaces are hidden");
    let list = format!("{}/", h.by_key(SCOPE_LIST_KEY).expect("the scoped list").info.path);
    let first = h.all_by_role("button").into_iter().find(|n| n.info.path.starts_with(&list)).expect("a row");
    assert_eq!(first.name(), Some("All workspaces"));
}

/// ts: ‹ All workspaces brings every workspace back, and Show only <workspace> scopes again
#[test]
fn all_workspaces_brings_every_workspace_back_and_show_only_scopes_again() {
    let mut h = mount_scoped(Some("site"));
    assert!(h.by_role("button", RESTORE).is_none(), "nothing to restore while scoped");
    assert!(h.click(SCOPE_BACK_KEY));
    h.settle();
    assert!(h.state().scope_cleared);
    assert!(full_list(&h));
    assert!(!back_row(&h));
    let restore = h.by_role("button", RESTORE).expect("the cleared workspace is offered back");
    h.click_node(&restore);
    h.settle();
    assert_eq!(chat_rows(&h), ["Chat hero", "Chat pricing"]);
    assert!(back_row(&h));
    assert!(h.by_role("button", RESTORE).is_none());
}

/// ts: arrow keys in a scoped sidebar start from ‹ All workspaces
#[test]
fn arrow_keys_in_a_scoped_sidebar_start_from_all_workspaces() {
    let mut h = mount_scoped(Some("site"));
    // The open chat holds the list's one Tab stop, as in the unscoped sidebar.
    assert_eq!(list_tab_stops(&mut h).first().map(String::as_str), Some("Chat hero"));
    let hero = chat_key("hero");
    h.focus(&hero);
    h.press("ArrowUp");
    assert_eq!(focused(&h).as_deref(), Some(SCOPE_BACK_KEY));
    h.press("ArrowDown");
    assert_eq!(focused(&h), Some(hero.clone()));
    h.press("Home");
    assert_eq!(focused(&h).as_deref(), Some(SCOPE_BACK_KEY));
}

/// ts: a scope with no chats right now shows every workspace and comes back with its chats
#[test]
fn a_scope_with_no_chats_shows_every_workspace_and_comes_back_with_its_chats() {
    let mut h = mount_scoped(Some("site"));
    let all = h.state().data.chats.clone();
    h.update(|s, _| s.data.chats.retain(|c| c.workspace_id != "site"));
    h.settle();
    assert!(full_list(&h));
    assert!(!back_row(&h), "no empty scoped list");
    assert!(!h.state().scope_cleared, "the scope is not cleared for good");
    h.update(|s, _| s.data.chats = all);
    h.settle();
    assert_eq!(chat_rows(&h), ["Chat hero", "Chat pricing"]);
    assert!(back_row(&h));
}

/// ts: a removed workspace shows every workspace without clearing the scope
#[test]
fn a_removed_workspace_shows_every_workspace_without_clearing_the_scope() {
    let mut h = mount_scoped(Some("site"));
    h.update(|s, _| s.data.workspaces.retain(|w| w.id != "site"));
    h.settle();
    assert!(full_list(&h));
    assert!(!back_row(&h));
    assert!(!h.state().scope_cleared);
}

/// ts: an unscoped sidebar shows no back row and nothing to restore
#[test]
fn an_unscoped_sidebar_shows_no_back_row_and_nothing_to_restore() {
    let h = mount_scoped(None);
    assert!(full_list(&h));
    assert!(!back_row(&h));
    assert!(h.by_role("button", RESTORE).is_none());
    assert!(!states(&h, &group_key("docs")).is_empty());
}
