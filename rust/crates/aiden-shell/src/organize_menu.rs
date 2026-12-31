//! The Organize sidebar menu (TS `sidebar-organize-menu.tsx`): each choice a labelled radio
//! group; sort groups appear only for the views they affect, and computer choices only with paired
//! hosts.

use aiden_icons::lucide;
use aiden_shell_core::sidebar::organize::{SidebarMachineFilter, SidebarProjectGrouping, parse_sidebar_machine_filter};
use aiden_shell_core::sidebar::{SidebarChatSort, SidebarProjectSort, SidebarView};
use aiden_ui::components::overlay::{MenuEntry, MenuItem};

use crate::host::SidebarMachines;

/// What a choice changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrganizeChoice {
    View(SidebarView),
    ChatSort(SidebarChatSort),
    ProjectSort(SidebarProjectSort),
    Machines(SidebarMachineFilter),
    Grouping(SidebarProjectGrouping),
}

impl OrganizeChoice {
    /// The menu item id.
    pub fn id(&self) -> String {
        match self {
            Self::View(v) => format!("view-{}", v.as_str()),
            Self::ChatSort(s) => format!("chat-sort-{}", s.as_str()),
            Self::ProjectSort(s) => format!("project-sort-{}", s.as_str()),
            Self::Machines(f) => format!("machines-{}", f.as_str()),
            Self::Grouping(g) => format!("grouping-{}", g.as_str()),
        }
    }

    /// The choice a menu item id names.
    pub fn parse(id: &str) -> Option<Self> {
        if let Some(v) = id.strip_prefix("view-") {
            return SidebarView::parse(v).map(Self::View);
        }
        if let Some(v) = id.strip_prefix("chat-sort-") {
            return SidebarChatSort::parse(v).map(Self::ChatSort);
        }
        if let Some(v) = id.strip_prefix("machines-") {
            return parse_sidebar_machine_filter(v).map(Self::Machines);
        }
        if let Some(v) = id.strip_prefix("grouping-") {
            return SidebarProjectGrouping::parse(v).map(Self::Grouping);
        }
        id.strip_prefix("project-sort-").and_then(SidebarProjectSort::parse).map(Self::ProjectSort)
    }
}

fn radio(choice: OrganizeChoice, label: &str, checked: bool, glyph: Option<&'static rune::Icon>) -> MenuEntry {
    let mut item = MenuItem::new(&choice.id(), label);
    if let Some(g) = glyph {
        item = item.icon(g);
    }
    MenuEntry::Radio { item, checked }
}

/// TS `SidebarOrganizeMenuItems`. `inbox` offers the Inbox view (M2).
pub fn organize_entries(
    view: SidebarView,
    chat_sort: SidebarChatSort,
    project_sort: SidebarProjectSort,
    inbox: bool,
) -> Vec<MenuEntry> {
    let mut e = vec![
        MenuEntry::Label("View".to_owned()),
        radio(
            OrganizeChoice::View(SidebarView::Projects),
            "Workspaces",
            view == SidebarView::Projects,
            Some(&lucide::LIST_TREE),
        ),
        radio(OrganizeChoice::View(SidebarView::Recent), "Recent", view == SidebarView::Recent, Some(&lucide::ROWS_3)),
    ];
    if inbox {
        let view_inbox = OrganizeChoice::View(SidebarView::Inbox);
        e.push(MenuEntry::Radio {
            item: MenuItem::new(&view_inbox.id(), "Inbox (Beta)").icon(&lucide::INBOX).chip("Inbox", "Beta"),
            checked: view == SidebarView::Inbox,
        });
    }
    // The Inbox orders itself by what needs the person, so chat sorts don't apply.
    if view != SidebarView::Inbox {
        e.push(MenuEntry::Separator);
        e.push(MenuEntry::Label("Sort chats".to_owned()));
        for (s, l) in [(SidebarChatSort::LastActivity, "Last activity"), (SidebarChatSort::Created, "Created")] {
            e.push(radio(OrganizeChoice::ChatSort(s), l, chat_sort == s, None));
        }
    }
    if view == SidebarView::Projects {
        e.push(MenuEntry::Separator);
        e.push(MenuEntry::Label("Sort workspaces".to_owned()));
        for (s, l) in [
            (SidebarProjectSort::LastActivity, "Last activity"),
            (SidebarProjectSort::Created, "Created"),
            (SidebarProjectSort::Manual, "Manual"),
        ] {
            e.push(radio(OrganizeChoice::ProjectSort(s), l, project_sort == s, None));
        }
    }
    e
}

/// The computer choices (TS `SidebarOrganizeMenuItems` `machines`): which computers show and, for
/// workspaces, how they group across them. Empty without paired hosts.
pub fn machine_entries(view: SidebarView, machines: &SidebarMachines, local_label: &str) -> Vec<MenuEntry> {
    if machines.hosts.is_empty() {
        return Vec::new();
    }
    let filter = |f: SidebarMachineFilter, label: &str| {
        let checked = machines.filter == f;
        radio(OrganizeChoice::Machines(f), label, checked, None)
    };
    let mut e = vec![
        MenuEntry::Separator,
        MenuEntry::Label("Computers".to_owned()),
        filter(SidebarMachineFilter::All, "All computers"),
        filter(SidebarMachineFilter::Local, local_label),
    ];
    e.extend(machines.hosts.iter().map(|(id, label)| filter(SidebarMachineFilter::Host(format!("host:{id}")), label)));
    // Grouping applies to workspaces only.
    if view == SidebarView::Projects {
        e.push(MenuEntry::Separator);
        e.push(MenuEntry::Label("Group across computers".to_owned()));
        for (g, l) in [
            (SidebarProjectGrouping::Separate, "Keep separate"),
            (SidebarProjectGrouping::Repository, "Same repository"),
            (SidebarProjectGrouping::RepositoryPath, "Same repository and path"),
        ] {
            e.push(radio(OrganizeChoice::Grouping(g), l, machines.grouping == g, None));
        }
    }
    e
}

/// One radio group as a test or the a11y tree reads it: its label, options and checked ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RadioGroupView {
    pub label: String,
    pub options: Vec<String>,
    pub checked: Vec<String>,
}

/// The menu's radio groups in order (a label opens a group; a separator closes it).
pub fn radio_groups(entries: &[MenuEntry]) -> Vec<RadioGroupView> {
    let mut groups: Vec<RadioGroupView> = Vec::new();
    for entry in entries {
        match entry {
            MenuEntry::Label(l) => {
                groups.push(RadioGroupView { label: l.clone(), options: Vec::new(), checked: Vec::new() })
            }
            MenuEntry::Radio { item, checked } => {
                if let Some(g) = groups.last_mut() {
                    g.options.push(item.label.clone());
                    if *checked {
                        g.checked.push(item.label.clone());
                    }
                }
            }
            _ => {}
        }
    }
    groups
}
