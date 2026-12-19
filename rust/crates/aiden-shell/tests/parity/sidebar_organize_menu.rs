//! port-of: renderer/components/sidebar-organize-menu.test.tsx

use aiden_shell::host::SidebarMachines;
use aiden_shell::organize_menu::{RadioGroupView, machine_entries, organize_entries, radio_groups};
use aiden_shell::sidebar::ORGANIZE_KEY;
use aiden_shell_core::sidebar::organize::{SidebarMachineFilter, SidebarProjectGrouping};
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

/// ts: with paired hosts the menu offers a computer filter and, for workspaces, cross-computer grouping
#[test]
fn paired_hosts_add_a_computer_filter_and_grouping() {
    let machines = SidebarMachines {
        hosts: vec![("studio".into(), "Studio".into()), ("laptop".into(), "Laptop".into())],
        filter: SidebarMachineFilter::Host("host:laptop".into()),
        grouping: SidebarProjectGrouping::Repository,
    };
    let computers = group("Computers", &["All computers", "This computer", "Studio", "Laptop"], &["Laptop"]);
    let across = group(
        "Group across computers",
        &["Keep separate", "Same repository", "Same repository and path"],
        &["Same repository"],
    );
    let shown = |view| radio_groups(&machine_entries(view, &machines, "This computer"));
    assert_eq!(shown(SidebarView::Projects), [computers.clone(), across]);
    // Grouping applies to workspaces only; the machine filter stays for every view.
    assert_eq!(shown(SidebarView::Inbox), [computers]);

    // The sidebar's own menu carries them, and a choice takes effect and is saved.
    let mut s = one_workspace(&["Alpha"]);
    s.remote = Some(aiden_shell::host::SidebarRemoteRows { show_local: true, machines, ..Default::default() });
    let mut h = mount(s);
    h.click(ORGANIZE_KEY);
    h.settle();
    let item = h.by_role("menuitemradio", "Studio").unwrap();
    h.click_node(&item);
    assert_eq!(h.state().remote.as_ref().unwrap().machines.filter, SidebarMachineFilter::Host("host:studio".into()));
    assert_eq!(
        h.state().calls,
        [aiden_shell::fake::Call::Persist("aiden-agent.sidebar.v1:machineFilter".into(), "host:studio".into())]
    );
}
