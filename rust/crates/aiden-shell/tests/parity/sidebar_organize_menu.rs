//! port-of: renderer/components/sidebar-organize-menu.test.tsx

use aiden_shell::organize_menu::{RadioGroupView, organize_entries, radio_groups};
use aiden_shell::sidebar::ORGANIZE_KEY;
use aiden_shell_core::sidebar::{SidebarChatSort, SidebarProjectSort, SidebarView};

use crate::support::{a11y_node, mount, one_workspace};

fn group(label: &str, options: &[&str], checked: &[&str]) -> RadioGroupView {
    RadioGroupView {
        label: label.to_owned(),
        options: options.iter().map(|s| (*s).to_owned()).collect(),
        checked: checked.iter().map(|s| (*s).to_owned()).collect(),
    }
}

fn menu(view: SidebarView, chat_sort: SidebarChatSort, project_sort: SidebarProjectSort) -> Vec<RadioGroupView> {
    radio_groups(&organize_entries(view, chat_sort, project_sort, true))
}

/// ts: workspace view offers every view and both sort choices with the current values checked
#[test]
fn workspace_view_offers_every_choice() {
    assert_eq!(
        menu(SidebarView::Projects, SidebarChatSort::Created, SidebarProjectSort::Manual),
        [
            group("View", &["Workspaces", "Recent", "Inbox (Beta)"], &["Workspaces"]),
            group("Sort chats", &["Last activity", "Created"], &["Created"]),
            group("Sort workspaces", &["Last activity", "Created", "Manual"], &["Manual"]),
        ]
    );
    // The open menu exposes them as checked radio items.
    let mut s = one_workspace(&["Alpha"]);
    s.ui.chat_sort = SidebarChatSort::Created;
    let mut h = mount(s);
    h.click(ORGANIZE_KEY);
    h.settle();
    let radios: Vec<(String, bool)> = h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && e.role == "menuitemradio")
        .map(|e| {
            let key = e.key.clone().unwrap_or_default();
            let checked = a11y_node(&h, &key).is_some_and(|n| n["states"].to_string().contains("\"checked\""));
            (e.label.or(e.text).unwrap_or_default(), checked)
        })
        .collect();
    let names: Vec<&str> = radios.iter().map(|(n, _)| n.as_str()).collect();
    // v0.1 has no Inbox view.
    assert_eq!(names, ["Workspaces", "Recent", "Last activity", "Created", "Last activity", "Created", "Manual"]);
    let checked: Vec<&str> = radios.iter().filter(|(_, c)| *c).map(|(n, _)| n.as_str()).collect();
    assert_eq!(checked, ["Workspaces", "Created", "Last activity"]);
}

/// ts: sort groups appear only for the views they affect
#[test]
fn sort_groups_appear_only_for_their_views() {
    let summary = |view| {
        menu(view, SidebarChatSort::LastActivity, SidebarProjectSort::LastActivity)
            .into_iter()
            .map(|g| (g.label, g.checked))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        summary(SidebarView::Recent),
        [("View".to_owned(), vec!["Recent".to_owned()]), ("Sort chats".to_owned(), vec!["Last activity".to_owned()])]
    );
    // The Inbox orders itself, so it offers no chat sort.
    assert_eq!(summary(SidebarView::Inbox), [("View".to_owned(), vec!["Inbox (Beta)".to_owned()])]);
}

/// ts: without paired hosts the menu has no machine choices
#[test]
fn without_paired_hosts_there_are_no_machine_choices() {
    let labels: Vec<String> =
        menu(SidebarView::Projects, SidebarChatSort::LastActivity, SidebarProjectSort::LastActivity)
            .into_iter()
            .map(|g| g.label)
            .collect();
    assert_eq!(labels, ["View", "Sort chats", "Sort workspaces"]);
}
