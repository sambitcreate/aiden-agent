//! Workspace settings view rules (`renderer/lib/workspace-settings-view.ts`) and shared
//! Workspace settings dialog fields (`renderer/components/workspace-settings-dialog.tsx`).

use std::collections::BTreeSet;
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, ListSearch, SelectSize, select_trigger};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::text::{BadgeColor, badge, callout_box, callout_note};
use aiden_ui::focus::FocusExt;
use aiden_ui::shape::ShapeExt;
use rune::{Align, El, Key, KeyEvent, Side, Span, TextEdit, Tx, col, el, icon, row, text, text_input};

use crate::Look;
use crate::widgets::{dialog_field, dialog_field_set, field_title, field_titled};

/// Element keys for the workspace settings dialog.
pub const WORKSPACE_MEMORY_SWITCH_KEY: &str = "workspace-settings-memory-switch";
pub const WORKSPACE_MEMORY_OPEN_SETTINGS_KEY: &str = "workspace-settings-open-memory";
pub const WORKSPACE_NAME_INPUT_KEY: &str = "workspace-settings-name";
pub const WORKSPACE_ACCESS_KEY: &str = "workspace-settings-access";
pub const WORKSPACE_SKILLS_SEARCH_KEY: &str = "workspace-settings-skills-search";
pub const WORKSPACE_SKILLS_MORE_KEY: &str = "workspace-settings-skills-more";
pub const WORKSPACE_CONNECTORS_SEARCH_KEY: &str = "workspace-settings-connectors-search";
pub const WORKSPACE_CONNECTORS_MORE_KEY: &str = "workspace-settings-connectors-more";

/// Search field threshold (`LIST_SEARCH_THRESHOLD` in `list-search-field.tsx`).
pub const LIST_SEARCH_THRESHOLD: usize = 8;

/// Element key for a Workspace settings tab button.
pub fn tab_key(tab: WorkspaceSettingsTab) -> &'static str {
    match tab {
        WorkspaceSettingsTab::General => "workspace-settings-tab-general",
        WorkspaceSettingsTab::Skills => "workspace-settings-tab-skills",
        WorkspaceSettingsTab::Connectors => "workspace-settings-tab-connectors",
    }
}

/// Tabs in the Workspace settings dialog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum WorkspaceSettingsTab {
    #[default]
    General,
    Skills,
    Connectors,
}

impl WorkspaceSettingsTab {
    pub const ALL: [Self; 3] = [Self::General, Self::Skills, Self::Connectors];

    pub const fn id(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Skills => "skills",
            Self::Connectors => "connectors",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Skills => "Skills",
            Self::Connectors => "Connectors",
        }
    }
}

/// Saved Workspace Settings return context so Settings' sidebar can show `Back to <workspace>`
/// and reopen the originating workspace and tab on Back (`#1134`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WorkspaceSettingsReturnContext {
    pub workspace_id: String,
    pub workspace_name: String,
    pub tab: WorkspaceSettingsTab,
}

impl WorkspaceSettingsReturnContext {
    /// Sidebar back-button label (`Back to <workspace>` or `Back to workspace`).
    #[must_use]
    pub fn back_label(&self) -> String {
        let trimmed = self.workspace_name.trim();
        if trimmed.is_empty() { "Back to workspace".to_owned() } else { format!("Back to {trimmed}") }
    }
}

/// Only a workspace bound to a folder has its own settings. Chats without one, including
/// No workspace chats in their hidden managed folders, use Settings.
pub fn workspace_has_own_settings(folder_path: Option<&str>, no_workspace: bool) -> bool {
    folder_path.is_some_and(|p| !p.is_empty()) && !no_workspace
}

/// Adds or removes one entry, keeping the stored list sorted and free of repeats.
pub fn with_off_list_entry(list: Option<&[String]>, key: &str, off: bool) -> Vec<String> {
    let mut set: BTreeSet<String> = list.unwrap_or(&[]).iter().cloned().collect();
    if off {
        set.insert(key.to_owned());
    } else {
        set.remove(key);
    }
    set.into_iter().collect()
}

/// Visual tone for a connector row's status note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectorRowTone {
    Neutral,
    Muted,
}

/// Derived state for one connector row in Workspace settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorRowView {
    /// Usable in this workspace's chats right now.
    pub on: bool,
    /// Settings decides, so the workspace switch can't change anything.
    pub locked_by_settings: bool,
    pub note: &'static str,
    pub tone: ConnectorRowTone,
}

/// `connectorRowView(server, offHere)`.
pub fn connector_row_view(enabled: bool, exposure: Option<&str>, off_here: bool) -> ConnectorRowView {
    if !enabled {
        return ConnectorRowView {
            on: false,
            locked_by_settings: true,
            note: "Off in Settings",
            tone: ConnectorRowTone::Muted,
        };
    }
    if exposure == Some("hidden") {
        return ConnectorRowView {
            on: false,
            locked_by_settings: true,
            note: "Off for the model in Settings → Skills & Connectors → Connectors",
            tone: ConnectorRowTone::Muted,
        };
    }
    if off_here {
        ConnectorRowView { on: false, locked_by_settings: false, note: "Off here", tone: ConnectorRowTone::Muted }
    } else {
        ConnectorRowView { on: true, locked_by_settings: false, note: "On", tone: ConnectorRowTone::Neutral }
    }
}

/// Where a skill comes from (`SkillSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceSkillSource {
    Configured,
    Workspace,
    Global,
    Builtin,
}

/// One skill row in Workspace settings (`WorkspaceSkillChoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSkillChoice {
    pub key: String,
    pub name: String,
    pub description: String,
    pub source: WorkspaceSkillSource,
    pub available: bool,
    pub unavailable_reason: Option<String>,
    pub off_here: bool,
    pub user_only: bool,
}

/// Skill group id (`configured`, `workspace`, `global`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillGroupId {
    Configured,
    Workspace,
    Global,
}

impl SkillGroupId {
    pub const fn title(self) -> &'static str {
        match self {
            Self::Configured => "Your skills",
            Self::Workspace => "From this folder",
            Self::Global => "Built-in and global",
        }
    }

    const fn of(source: WorkspaceSkillSource) -> Self {
        match source {
            WorkspaceSkillSource::Configured => Self::Configured,
            WorkspaceSkillSource::Workspace => Self::Workspace,
            WorkspaceSkillSource::Global | WorkspaceSkillSource::Builtin => Self::Global,
        }
    }
}

/// One group of skills in Workspace settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillGroup {
    pub id: SkillGroupId,
    pub title: &'static str,
    pub skills: Vec<WorkspaceSkillChoice>,
}

/// Skills whose name or description contains the query; a blank query keeps them all.
pub fn filter_skills_by_query(skills: &[WorkspaceSkillChoice], query: &str) -> Vec<WorkspaceSkillChoice> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return skills.to_vec();
    }
    skills
        .iter()
        .filter(|s| s.name.to_lowercase().contains(&needle) || s.description.to_lowercase().contains(&needle))
        .cloned()
        .collect()
}

/// Your skills, then this folder's, then built-in and global ones; empty groups are left out.
pub fn group_workspace_skills(skills: &[WorkspaceSkillChoice], query: &str) -> Vec<SkillGroup> {
    let matches = filter_skills_by_query(skills, query);
    [SkillGroupId::Configured, SkillGroupId::Workspace, SkillGroupId::Global]
        .into_iter()
        .filter_map(|id| {
            let in_group: Vec<WorkspaceSkillChoice> =
                matches.iter().filter(|s| SkillGroupId::of(s.source) == id).cloned().collect();
            if in_group.is_empty() { None } else { Some(SkillGroup { id, title: id.title(), skills: in_group }) }
        })
        .collect()
}

/// `skillRowNote(skill)`.
pub fn skill_row_note(skill: &WorkspaceSkillChoice) -> String {
    if !skill.available {
        return skill.unavailable_reason.clone().unwrap_or_else(|| "Unavailable".to_owned());
    }
    if skill.user_only {
        return "Runs only when you ask for it by name".to_owned();
    }
    if skill.off_here {
        return format!("Still runs if you type ${}", skill.name);
    }
    if skill.description.is_empty() { "On".to_owned() } else { skill.description.clone() }
}

/// `"7 of 9 on"` for a section header.
pub fn on_count_label(on: usize, total: usize) -> String {
    format!("{on} of {total} on")
}

/// Host seam for the workspace Memory switch in Workspace settings (`workspace-settings-dialog.tsx`).
pub trait WorkspaceMemoryHost: 'static {
    /// Whether memory is enabled globally in Settings (`memoryEnabled !== false`).
    fn global_memory_enabled(&self) -> bool;
    /// This workspace's own stored preference (`workspace.memoryEnabled !== false`).
    fn workspace_memory_enabled(&self) -> bool;
    /// Updates this workspace's `memoryEnabled` flag.
    fn set_workspace_memory_enabled(&mut self, enabled: bool);
    /// This workspace's access or memory is being changed: what works there stops first.
    fn workspace_changing(&self) -> bool;
    /// Closes the Workspace settings dialog and navigates to Settings → Memory.
    fn open_memory_settings(&mut self, tx: &mut Tx);
}

/// The Memory row inside Workspace settings → General.
pub fn workspace_memory_field<H: WorkspaceMemoryHost>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let global_on = host.global_memory_enabled();
    let ws_on = host.workspace_memory_enabled();
    let mut sw = switch(
        WORKSPACE_MEMORY_SWITCH_KEY,
        "Use memory in this workspace",
        ws_on,
        move |s: &mut H| {
            if global_on && !s.workspace_changing() {
                s.set_workspace_memory_enabled(!ws_on);
            }
        },
        p,
    );
    if !global_on || host.workspace_changing() {
        sw = sw.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
    }
    let description = if global_on {
        "Remember useful facts from this workspace's chats."
    } else {
        "Memory is off in Settings. This choice applies when it's back on."
    };
    const LABEL: &str = "Use memory in this workspace";
    let glyph = aiden_ui::components::marks::memory_card_icon(16.0, p).color(p.text2).a11y_hidden();
    let mut container = col().key("workspace-settings-memory-block").w_full().child(field_titled(
        ("workspace-settings-memory-row", LABEL),
        field_title(Some(glyph), LABEL, None, look),
        Some(description),
        sw,
        (FieldLayout::Trailing, false),
        look,
    ));
    if !global_on {
        container = container.child(
            row().px(16.0).pb(12.0).child(
                Button::<H>::new(WORKSPACE_MEMORY_OPEN_SETTINGS_KEY, "Open Memory settings")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .on_press(|s: &mut H, tx: &mut Tx| s.open_memory_settings(tx))
                    .build(p, t),
            ),
        );
    }
    container
}

/// UI state for the Workspace settings dialog (`renderer/components/workspace-settings-dialog.tsx`).
#[derive(Clone, Debug, Default)]
pub struct WorkspaceSettingsUi {
    pub tab: WorkspaceSettingsTab,
    pub name_edit: TextEdit,
    pub name_focused: bool,
    /// The skills or connectors search field has the caret.
    pub search_focused: bool,
    pub access_open: bool,
    /// The row the pointer or the keys are on in whichever menu is open.
    pub menu_highlight: Option<usize>,
    pub skills_query: TextEdit,
    pub skills_more_open: bool,
    pub connectors_query: TextEdit,
    pub connectors_more_open: bool,
}

impl WorkspaceSettingsUi {
    /// Resets transient dialog state when opening for a workspace.
    pub fn reset_for(&mut self, workspace_name: &str, tab: WorkspaceSettingsTab) {
        self.tab = tab;
        self.name_edit = TextEdit::new(workspace_name);
        self.name_focused = false;
        self.search_focused = false;
        self.access_open = false;
        self.menu_highlight = None;
        self.skills_query = TextEdit::default();
        self.skills_more_open = false;
        self.connectors_query = TextEdit::default();
        self.connectors_more_open = false;
    }
}

/// One connector row rendered in Workspace settings → Connectors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceConnectorItem {
    pub id: String,
    pub name: String,
    /// The catalog connector it was made from, whose icon its row shows.
    pub preset_id: Option<String>,
    pub enabled: bool,
    pub exposure: Option<String>,
    /// Live status label (e.g. `"Connected"`, `"Needs sign-in"`, `"Couldn't connect"`).
    pub live_label: Option<String>,
    /// Error detail when the live status is failing.
    pub live_error: Option<String>,
    pub failing: bool,
}

/// Host seam for the full Workspace settings dialog (`workspace-settings-dialog.tsx`).
pub trait WorkspaceSettingsHost: WorkspaceMemoryHost + 'static {
    fn ws_ui(&self) -> &WorkspaceSettingsUi;
    fn ws_ui_mut(&mut self) -> &mut WorkspaceSettingsUi;
    fn ws_name(&self) -> String;
    fn ws_folder_path(&self) -> Option<String>;
    fn ws_is_macos(&self) -> bool;
    /// `"none"` means Chat only; anything else (`"ask"`, `"full"`) reads as Work in this folder.
    fn ws_permission(&self) -> String;
    fn ws_set_name(&mut self, name: String);
    fn ws_open_folder(&mut self);
    fn ws_set_permission(&mut self, permission: &str);
    fn ws_skills_enabled_globally(&self) -> bool;
    fn ws_skill_choices(&self) -> Vec<WorkspaceSkillChoice>;
    fn ws_disabled_skills(&self) -> Vec<String>;
    fn ws_set_disabled_skills(&mut self, disabled: Vec<String>);
    fn ws_connectors(&self) -> Vec<WorkspaceConnectorItem>;
    fn ws_disabled_mcp_server_ids(&self) -> Vec<String>;
    fn ws_set_disabled_mcp_server_ids(&mut self, disabled: Vec<String>);
    fn ws_open_skills_settings(&mut self, tx: &mut Tx);
    fn ws_open_connectors_settings(&mut self, tx: &mut Tx);
}

fn name_edit_access<H: WorkspaceSettingsHost>(s: &mut H) -> &mut TextEdit {
    &mut s.ws_ui_mut().name_edit
}

fn skills_query_access<H: WorkspaceSettingsHost>(s: &mut H) -> &mut TextEdit {
    &mut s.ws_ui_mut().skills_query
}

fn connectors_query_access<H: WorkspaceSettingsHost>(s: &mut H) -> &mut TextEdit {
    &mut s.ws_ui_mut().connectors_query
}

fn commit_workspace_name(s: &mut dyn WorkspaceSettingsHost) {
    let current = s.ws_name();
    let trimmed = s.ws_ui().name_edit.text.trim().to_owned();
    if trimmed.is_empty() {
        s.ws_ui_mut().name_edit = TextEdit::new(&current);
        return;
    }
    if trimmed != current {
        s.ws_set_name(trimmed);
    }
}

/// Renders the full body of the Workspace settings dialog (`WorkspaceSettingsBody`):
/// vertical tablist (General, Skills, Connectors) on the left and the selected tabpanel on the right.
/// `save_banner` says which change of any tab was not saved.
pub fn workspace_settings_dialog_body<H: WorkspaceSettingsHost>(
    host: &H,
    approval_fields: Option<El>,
    save_banner: Option<El>,
    viewport_h: f32,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let active_tab = host.ws_ui().tab;

    let mut tablist = col()
        .key("workspace-settings-tablist")
        .role("tablist")
        .label("Workspace settings sections")
        .w(176.0)
        .shrink()
        .gap(2.0);

    for (idx, tab) in WorkspaceSettingsTab::ALL.iter().copied().enumerate() {
        let selected = tab == active_tab;
        let glyph = match tab {
            WorkspaceSettingsTab::General => &lucide::SLIDERS_HORIZONTAL,
            WorkspaceSettingsTab::Skills => &lucide::WAND_SPARKLES,
            WorkspaceSettingsTab::Connectors => &lucide::PLUG,
        };
        let mut item = row()
            .key(tab_key(tab))
            .role("tab")
            .label(tab.label())
            .focus_selected(selected)
            .focusable(true)
            .focus_default(p)
            .items_center()
            .gap(10.0)
            .min_h(36.0)
            .px(12.0)
            .py(6.0)
            .button_shape()
            .hover_fill(if selected { p.list_selection } else { p.list_hover })
            .on_press(move |s: &mut H| {
                s.ws_ui_mut().tab = tab;
                s.ws_ui_mut().access_open = false;
                s.ws_ui_mut().skills_more_open = false;
                s.ws_ui_mut().connectors_more_open = false;
            })
            .on_key(move |s: &mut H, ev: &KeyEvent, tx: &mut Tx| {
                if ev.mods.cmd || ev.mods.alt || ev.mods.ctrl {
                    return false;
                }
                let n = WorkspaceSettingsTab::ALL.len();
                let next_idx = match ev.key {
                    Key::Down | Key::Right => (idx + 1) % n,
                    Key::Up | Key::Left => (idx + n - 1) % n,
                    Key::Home => 0,
                    Key::End => n - 1,
                    _ => return false,
                };
                let next = WorkspaceSettingsTab::ALL[next_idx];
                s.ws_ui_mut().tab = next;
                s.ws_ui_mut().access_open = false;
                s.ws_ui_mut().skills_more_open = false;
                s.ws_ui_mut().connectors_more_open = false;
                tx.focus(tab_key(next), true);
                true
            })
            .child(icon(glyph, 16.0).color(p.text2))
            .child(text(tab.label()).font(t.regular).color(p.text));
        if selected {
            item = item.fill(p.list_selection);
        }
        tablist = tablist.child(item);
    }

    let panel_content = match active_tab {
        WorkspaceSettingsTab::General => general_tab(host, approval_fields, look),
        WorkspaceSettingsTab::Skills => skills_tab(host, look),
        WorkspaceSettingsTab::Connectors => connectors_tab(host, look),
    };

    let tabpanel = col()
        .key(format!("workspace-settings-panel-{}", active_tab.id()))
        .role("tabpanel")
        .label(active_tab.label())
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .pr(4.0)
        .children(save_banner.map(|banner| banner.fill(look.p.popover)))
        .child(panel_content);

    row()
        .key("workspace-settings-body")
        .w_full()
        .h((viewport_h * 0.6).min(560.0))
        .min_h(0.0)
        .gap(20.0)
        .child(tablist)
        .child(tabpanel)
}

fn general_tab<H: WorkspaceSettingsHost>(host: &H, approval_fields: Option<El>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.ws_ui();
    let ws_name = host.ws_name();
    let name_bg = if ui.name_focused { p.control } else { p.input };
    let name_input = text_input(&ui.name_edit, t.regular)
        .key(WORKSPACE_NAME_INPUT_KEY)
        .role("textbox")
        .label("Workspace name")
        .single_line()
        .caret(p.text, p.list_selection)
        .color(p.text)
        .no_focus_ring()
        .grow(1.0)
        .on_edit(name_edit_access::<H>)
        .on_focus_change(|s: &mut H, focused: bool, _tx: &mut Tx| {
            s.ws_ui_mut().name_focused = focused;
            if !focused {
                commit_workspace_name(s);
            }
        })
        // A focused field's keys reach `on_input_key` (before the editor and the dialog's
        // Escape), never `on_key`.
        .on_input_key(|s: &mut H, ev: &KeyEvent, _tx: &mut Tx| match ev.key {
            Key::Enter => {
                commit_workspace_name(s);
                true
            }
            Key::Escape => {
                let saved = s.ws_name();
                if s.ws_ui().name_edit.text != saved {
                    s.ws_ui_mut().name_edit = TextEdit::new(&saved);
                    true
                } else {
                    false
                }
            }
            _ => false,
        });
    let name_shell = row()
        .key("workspace-settings-name-shell")
        .w_full()
        .min_h(36.0)
        .px(12.0)
        .items_center()
        .radius(RADII.control)
        .fill(name_bg)
        .border(1.0, p.border_field)
        .child(name_input);

    let mut workspace_rows: Vec<El> =
        vec![dialog_field("workspace-settings-name-row", ("Name", None), None, name_shell, FieldLayout::Split, look)];

    if let Some(folder) = host.ws_folder_path().filter(|f| !f.is_empty()) {
        let open_label = if host.ws_is_macos() { "Show in Finder" } else { "Open folder" };
        let open_btn = Button::<H>::new("workspace-settings-open-folder", open_label)
            .variant(Variant::Filled)
            .size(Size::Small)
            .icon(&lucide::FOLDER)
            .on_press(|s: &mut H, _| s.ws_open_folder())
            .build(p, t);
        // A long path is cut, and shown whole on hover (`truncate`, `title`).
        let path = text(folder.clone()).key("workspace-settings-folder-path").font(t.small).color(p.text2);
        let copy = col()
            .grow(1.0)
            .min_w(0.0)
            .child(text("Folder").font(t.strong_plain).color(p.text))
            .child(path.mt(2.0).truncate().help(folder.clone()));
        workspace_rows.push(
            row()
                .key("workspace-settings-folder-row")
                .role("group")
                .label("Folder")
                .description(folder)
                .w_full()
                .items_center()
                .padding(16.0)
                .gap(20.0)
                .min_h(48.0)
                .child(copy)
                .child(open_btn),
        );
    }

    let perm = host.ws_permission();
    let is_chat_only = perm == "none";
    let (access_label, access_desc) = if is_chat_only {
        ("Chat only", "Chats can't read or change this folder.")
    } else {
        ("Work in this folder", "Chats can read, change files and run commands here, as Approvals allow.")
    };

    let mut access = col().child(select_trigger(
        WORKSPACE_ACCESS_KEY,
        "Folder access",
        access_label,
        ui.access_open,
        (SelectSize::Default, host.workspace_changing()),
        |s: &mut H| {
            let ui = s.ws_ui_mut();
            ui.access_open = !ui.access_open;
            ui.menu_highlight = None;
        },
        p,
        t,
    ));
    if ui.access_open {
        let entries = [("ask", "Work in this folder"), ("none", "Chat only")].map(|(value, label)| MenuEntry::Option {
            item: MenuItem::new(value, label),
            checked: (value == "none") == is_chat_only,
        });
        let handlers = MenuHandlers {
            select: Rc::new(|s: &mut H, value: &str, _: &mut Tx| {
                s.ws_ui_mut().access_open = false;
                s.ws_set_permission(value);
            }),
            highlight: Rc::new(|s: &mut H, at| s.ws_ui_mut().menu_highlight = at),
            dismiss: Box::new(|s: &mut H, _: &mut Tx| s.ws_ui_mut().access_open = false),
        };
        access = access.child(
            // Lines up with the trigger's right edge: the dialog's scroll area clips what leaves it.
            menu("ws-access-opt", WORKSPACE_ACCESS_KEY, &entries, ui.menu_highlight, handlers, &look.m, p, t)
                .anchored(WORKSPACE_ACCESS_KEY, Side::Bottom, Align::End, 6.0)
                .label("Folder access"),
        );
    }
    let mut permission_rows = vec![dialog_field(
        "workspace-settings-access-row",
        ("Access", None),
        Some(access_desc),
        access,
        FieldLayout::Split,
        look,
    )];
    if !is_chat_only && let Some(approvals) = approval_fields {
        permission_rows.push(approvals);
    }

    // Keep ws_name used to satisfy borrow clarity
    let _ = ws_name;
    col()
        .key("workspace-settings-general-set")
        .w_full()
        .child(dialog_field_set("workspace-settings-workspace-group", "Workspace", 20.0, workspace_rows, look))
        .child(dialog_field_set("workspace-settings-permissions-group", "Permissions", 20.0, permission_rows, look))
        .child(dialog_field_set(
            "workspace-settings-memory-group",
            "Memory",
            0.0,
            vec![workspace_memory_field(host, look)],
            look,
        ))
}

#[allow(clippy::too_many_arguments)]
fn list_header<H: WorkspaceSettingsHost>(
    title: &str,
    count: &str,
    query_edit: &TextEdit,
    query_key: &'static str,
    query_access: fn(&mut H) -> &mut TextEdit,
    (show_search, search_focused): (bool, bool),
    more_key: &'static str,
    (more_open, highlight): (bool, Option<usize>),
    all_disabled: bool,
    noun: &'static str,
    toggle_more: fn(&mut H),
    on_all: fn(&mut H, bool),
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let heading = row()
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .child(text(title.to_owned()).font(t.large_plain).color(p.text))
        .child(text(format!("· {count}")).font(t.regular).color(p.text2));

    let mut top = row().w_full().items_center().gap(8.0).px(4.0).mb(12.0).child(heading);
    if show_search {
        top = top.child(
            ListSearch {
                key: query_key,
                noun,
                placeholder: None,
                aria_label: None,
                edit: query_edit,
                access: query_access,
                full_width: false,
                clearable: false,
                clear_label: None,
                focus: Focus { focused: search_focused, set: |s: &mut H, on: bool| s.ws_ui_mut().search_focused = on },
            }
            .build(p, t),
        );
    }
    let more_btn = Button::<H>::new(more_key, "")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::ELLIPSIS)
        .aria_label(format!("More {noun} actions"))
        .disabled(all_disabled)
        .on_press(move |s: &mut H, _| toggle_more(s))
        .build(p, t);
    let mut more = col().child(more_btn);
    if more_open && !all_disabled {
        let entries = [("all-off", "Turn all off here"), ("all-on", "Turn all on here")]
            .map(|(value, label)| MenuEntry::Item(MenuItem::new(value, label)));
        let handlers = MenuHandlers {
            select: Rc::new(move |s: &mut H, value: &str, _: &mut Tx| {
                toggle_more(s);
                on_all(s, value == "all-off");
            }),
            highlight: Rc::new(|s: &mut H, at| s.ws_ui_mut().menu_highlight = at),
            dismiss: Box::new(move |s: &mut H, _: &mut Tx| toggle_more(s)),
        };
        more = more.child(
            menu(&format!("{more_key}-menu"), more_key, &entries, highlight, handlers, &look.m, p, t)
                .anchored(more_key, Side::Bottom, Align::End, 6.0)
                .w(224.0)
                .label(format!("More {noun} actions")),
        );
    }
    col().w_full().child(top.child(more))
}

fn next_message_note(look: &Look) -> El {
    text("Changes apply from the next message. A reply that's already running keeps going.")
        .font(look.t.small)
        .color(look.p.text3)
        .mt(12.0)
        .px(4.0)
        .wrap()
}

fn toggle_skills_more(s: &mut dyn WorkspaceSettingsHost) {
    let ui = s.ws_ui_mut();
    ui.skills_more_open = !ui.skills_more_open;
    ui.menu_highlight = None;
}

fn set_all_skills(s: &mut dyn WorkspaceSettingsHost, turn_off: bool) {
    let keys: Vec<String> =
        s.ws_skill_choices().into_iter().filter(|sk| sk.available && !sk.user_only).map(|sk| sk.key).collect();
    let mut next = s.ws_disabled_skills();
    for key in keys {
        next = with_off_list_entry(Some(&next), &key, turn_off);
    }
    s.ws_set_disabled_skills(next);
}

const SKILLS_NOTE: &str =
    "Chats here can use only the skills that are on. You can still run any skill by typing $ and its name.";

fn skills_tab<H: WorkspaceSettingsHost>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    if !host.ws_skills_enabled_globally() {
        // `<Text variant="strong">` over `<Text variant="small" color="secondary">` in one callout.
        return callout_box(None, p)
            .key("workspace-settings-skills-off")
            .w_full()
            .child(text("Skills are off in Settings.").font(t.strong_plain).color(p.text))
            .child(text("Choices here are kept for when they're back on.").font(t.small).color(p.text2).wrap())
            .child(
                row().mt(8.0).child(
                    Button::<H>::new("workspace-settings-open-skills", "Open Skills settings")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .on_press(|s: &mut H, tx: &mut Tx| s.ws_open_skills_settings(tx))
                        .build(p, t),
                ),
            );
    }

    let all = host.ws_skill_choices();
    let off_list = host.ws_disabled_skills();
    let off_set: BTreeSet<&str> = off_list.iter().map(String::as_str).collect();
    let switchable: Vec<&WorkspaceSkillChoice> = all.iter().filter(|sk| sk.available && !sk.user_only).collect();
    let on_count = switchable.iter().filter(|sk| !off_set.contains(sk.key.as_str())).count();
    let query = host.ws_ui().skills_query.text.to_owned();
    let groups = group_workspace_skills(&all, &query);
    let dollar = SKILLS_NOTE.find('$').unwrap_or(0);

    let mut content = col()
        .key("workspace-settings-skills-content")
        .w_full()
        .child(list_header::<H>(
            "Skills",
            &on_count_label(on_count, switchable.len()),
            &host.ws_ui().skills_query,
            WORKSPACE_SKILLS_SEARCH_KEY,
            skills_query_access::<H>,
            (all.len() > LIST_SEARCH_THRESHOLD, host.ws_ui().search_focused),
            WORKSPACE_SKILLS_MORE_KEY,
            (host.ws_ui().skills_more_open, host.ws_ui().menu_highlight),
            switchable.is_empty(),
            "skills",
            |host: &mut H| toggle_skills_more(host),
            |host: &mut H, value: bool| set_all_skills(host, value),
            look,
        ))
        .child(
            text(SKILLS_NOTE)
                .spans(vec![Span::new(dollar, dollar + 1).mono()])
                .font(t.small)
                .color(p.text2)
                .mb(16.0)
                .px(4.0)
                .wrap(),
        );

    if all.is_empty() {
        content = content.child(
            callout_note("No skills yet.", None, p, t).child(
                row().child(
                    Button::<H>::new("workspace-settings-open-skills-empty", "Open Skills settings")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .on_press(|s: &mut H, tx: &mut Tx| s.ws_open_skills_settings(tx))
                        .build(p, t),
                ),
            ),
        );
    } else if groups.is_empty() {
        content = content.child(
            text(format!("No skills match \u{201c}{}\u{201d}.", query.trim())).font(t.small).color(p.text3).px(4.0),
        );
    } else {
        for group in groups {
            let mut rows = Vec::new();
            for skill in group.skills {
                let off_here = skill.available && !skill.user_only && off_set.contains(skill.key.as_str());
                let locked = !skill.available || skill.user_only;
                let mut note_skill = skill.clone();
                note_skill.off_here = off_here;
                let note = skill_row_note(&note_skill);
                let checked = skill.available && !skill.user_only && !off_here;
                let key_for_toggle = skill.key.clone();
                let sw_key = format!("workspace-skill-switch-{}", skill.key);
                let sw_label = format!("Use {} in this workspace", skill.name);
                let mut sw = switch(
                    &sw_key,
                    &sw_label,
                    checked,
                    move |s: &mut H| {
                        if !locked {
                            let next = with_off_list_entry(Some(&s.ws_disabled_skills()), &key_for_toggle, checked);
                            s.ws_set_disabled_skills(next);
                        }
                    },
                    p,
                );
                if locked {
                    sw = sw.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
                }
                let mut title_row =
                    row().items_center().gap(8.0).child(text(skill.name.clone()).font(t.strong_plain).color(p.text));
                if off_here {
                    title_row = title_row.child(badge("Off here", BadgeColor::Gray, false, p, t));
                }
                rows.push(
                    row()
                        .key(format!("workspace-skill-{}", skill.key))
                        .w_full()
                        .items_center()
                        .gap(12.0)
                        .px(16.0)
                        .py(12.0)
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(title_row)
                                .child(text(note).font(t.small).color(p.text3).wrap()),
                        )
                        .child(sw),
                );
            }
            let group_key = format!("workspace-skill-group-{:?}", group.id);
            content = content.child(dialog_field_set(&group_key, group.title, 20.0, rows, look));
        }
    }

    content
        .child(
            row().px(4.0).child(
                Button::<H>::new("workspace-settings-new-skill", "New skill\u{2026}")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(|s: &mut H, tx: &mut Tx| s.ws_open_skills_settings(tx))
                    .build(p, t),
            ),
        )
        .child(next_message_note(look))
}

/// `rounded-menu text-secondary`: the button at the end of a connector's note.
fn settings_link<H: WorkspaceSettingsHost>(key: &str, label: &'static str, look: &Look) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(label)
        .focusable(true)
        .focus_default(&look.p)
        .radius(RADII.menu)
        .hover_fill(look.p.control_hover)
        .child(text(label).font(look.t.small).color(look.p.text2).nowrap())
        .on_press(|s: &mut H, tx: &mut Tx| s.ws_open_connectors_settings(tx))
}

fn toggle_connectors_more(s: &mut dyn WorkspaceSettingsHost) {
    let ui = s.ws_ui_mut();
    ui.connectors_more_open = !ui.connectors_more_open;
    ui.menu_highlight = None;
}

fn set_all_connectors(s: &mut dyn WorkspaceSettingsHost, turn_off: bool) {
    let ids: Vec<String> = s
        .ws_connectors()
        .into_iter()
        .filter(|c| !connector_row_view(c.enabled, c.exposure.as_deref(), false).locked_by_settings)
        .map(|c| c.id)
        .collect();
    let mut next = s.ws_disabled_mcp_server_ids();
    for id in ids {
        next = with_off_list_entry(Some(&next), &id, turn_off);
    }
    s.ws_set_disabled_mcp_server_ids(next);
}

fn connectors_tab<H: WorkspaceSettingsHost>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let all = host.ws_connectors();
    let off_list = host.ws_disabled_mcp_server_ids();
    let off_set: BTreeSet<&str> = off_list.iter().map(String::as_str).collect();
    let rows_all: Vec<(WorkspaceConnectorItem, ConnectorRowView)> = all
        .into_iter()
        .map(|server| {
            let view =
                connector_row_view(server.enabled, server.exposure.as_deref(), off_set.contains(server.id.as_str()));
            (server, view)
        })
        .collect();
    let switchable_count = rows_all.iter().filter(|(_, v)| !v.locked_by_settings).count();
    let on_count = rows_all.iter().filter(|(_, v)| !v.locked_by_settings && v.on).count();
    let query = host.ws_ui().connectors_query.text.to_owned();
    let needle = query.trim().to_lowercase();
    let shown: Vec<(WorkspaceConnectorItem, ConnectorRowView)> = if needle.is_empty() {
        rows_all.clone()
    } else {
        rows_all.iter().filter(|(server, _)| server.name.to_lowercase().contains(&needle)).cloned().collect()
    };

    let mut content = col()
        .key("workspace-settings-connectors-content")
        .w_full()
        .child(list_header::<H>(
            "Connectors",
            &on_count_label(on_count, switchable_count),
            &host.ws_ui().connectors_query,
            WORKSPACE_CONNECTORS_SEARCH_KEY,
            connectors_query_access::<H>,
            (rows_all.len() > LIST_SEARCH_THRESHOLD, host.ws_ui().search_focused),
            WORKSPACE_CONNECTORS_MORE_KEY,
            (host.ws_ui().connectors_more_open, host.ws_ui().menu_highlight),
            switchable_count == 0,
            "connectors",
            |host: &mut H| toggle_connectors_more(host),
            |host: &mut H, value: bool| set_all_connectors(host, value),
            look,
        ))
        .child(
            text(
                "Chats here can use only the connectors that are on. Bots and scheduled tasks keep their own choices.",
            )
            .font(t.small)
            .color(p.text2)
            .mb(16.0)
            .px(4.0)
            .wrap(),
        );

    if rows_all.is_empty() {
        content = content.child(
            callout_note("No connectors yet. Add one in Settings → Skills & Connectors → Connectors.", None, p, t)
                .child(
                    row().child(
                        Button::<H>::new("workspace-settings-open-connectors-empty", "Open Connectors")
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .on_press(|s: &mut H, tx: &mut Tx| s.ws_open_connectors_settings(tx))
                            .build(p, t),
                    ),
                ),
        );
    } else if shown.is_empty() {
        content = content.child(
            text(format!("No connectors match \u{201c}{}\u{201d}.", query.trim())).font(t.small).color(p.text3).px(4.0),
        );
    } else {
        let mut items = Vec::new();
        for (server, view) in shown {
            let name = if server.name.is_empty() { "Untitled connector".to_owned() } else { server.name.clone() };
            let failing = server.enabled && view.on && server.failing;
            let mut title_row =
                row().items_center().gap(8.0).child(text(name.clone()).font(t.strong_plain).color(p.text));
            if !view.locked_by_settings && !view.on {
                title_row = title_row.child(badge("Off here", BadgeColor::Gray, false, p, t));
            } else if failing {
                let label = server.live_label.clone().unwrap_or_else(|| "Error".to_owned());
                title_row = title_row.child(badge(label, BadgeColor::Red, false, p, t));
            }

            let note_row = if view.locked_by_settings {
                row()
                    .items_center()
                    .gap(4.0)
                    .child(text(format!("{} ·", view.note)).font(t.small).color(p.text3))
                    .child(
                        settings_link::<H>(
                            &format!("workspace-connector-change-{}", server.id),
                            "Change in Settings",
                            look,
                        )
                        .label(format!("Change {name} in Settings")),
                    )
            } else if failing {
                let err = server.live_error.clone().unwrap_or_else(|| "Couldn't connect".to_owned());
                row().items_center().gap(4.0).child(text(format!("{err} ·")).font(t.small).color(p.text3)).child(
                    settings_link::<H>(&format!("workspace-connector-fix-{}", server.id), "Fix in Settings", look)
                        .label(format!("Fix {name} in Settings")),
                )
            } else if view.on {
                let label = server.live_label.clone().unwrap_or_else(|| "On".to_owned());
                row().child(text(label).font(t.small).color(p.text3))
            } else {
                row().child(text("Chats here can't use it").font(t.small).color(p.text3))
            };

            let id_for_toggle = server.id.clone();
            let on = view.on;
            let locked = view.locked_by_settings;
            let sw_key = format!("workspace-connector-switch-{}", server.id);
            let sw_label = format!("Use {name} in this workspace");
            let mut sw = switch(
                &sw_key,
                &sw_label,
                on,
                move |s: &mut H| {
                    if !locked {
                        let next = with_off_list_entry(Some(&s.ws_disabled_mcp_server_ids()), &id_for_toggle, on);
                        s.ws_set_disabled_mcp_server_ids(next);
                    }
                },
                p,
            );
            if locked {
                sw = sw.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
            }

            items.push(
                row()
                    .key(format!("workspace-connector-{}", server.id))
                    .w_full()
                    .items_center()
                    .gap(12.0)
                    .px(16.0)
                    .py(12.0)
                    .child(
                        el().w(32.0)
                            .h(32.0)
                            .shrink()
                            .radius(RADII.control)
                            .fill(p.control)
                            .items_center()
                            .justify_center()
                            .child(server.preset_id.as_deref().map_or_else(
                                || icon(&lucide::PLUG, 16.0).color(p.text),
                                |preset| crate::mcp::mcp_preset_icon(preset, &name, 16.0, look),
                            )),
                    )
                    .child(col().grow(1.0).min_w(0.0).gap(2.0).child(title_row).child(note_row))
                    .child(sw),
            );
        }
        content = content.child(dialog_field_set("workspace-connectors-set", "", 20.0, items, look));
    }

    content
        .child(
            row().px(4.0).child(
                Button::<H>::new("workspace-settings-add-connector", "Add a connector\u{2026}")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(|s: &mut H, tx: &mut Tx| s.ws_open_connectors_settings(tx))
                    .build(p, t),
            ),
        )
        .child(next_message_note(look))
}
