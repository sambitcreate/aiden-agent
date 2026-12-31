//! Settings → Skills (`skills-settings.tsx`): the global Skills switch ("Use skills globally"),
//! configured skills CRUD (create, edit, toggle, delete), and built-in/discovered skills listing.

use aiden_icons::lucide;
use aiden_json::json;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls;
use aiden_ui::components::field::{Density, Focus, ListSearch, input, textarea};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, SubmitOnEnter, alert_dialog,
    dialog_footer, dialog_footer_explained, dialog_submitting,
};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::text::{BadgeColor, badge};
use rune::{El, TextEdit, Tx, col, el, icon, row, text};

use crate::save_banner::{SaveOptions, save_banner, save_patch};
use crate::widgets::{dialog_field, dialog_fields, field_with_hint, info_hint, settings_group};
use crate::{Look, SettingsHost};

const SAVE_SCOPE: &str = "skills";

/// The page body's key.
pub const SKILLS_PAGE_KEY: &str = "settings-skills-page";
/// The global switch key.
pub const SKILLS_GLOBAL_SWITCH_KEY: &str = "settings-skills-global";
/// The New skill button key.
pub const SKILLS_NEW_BUTTON_KEY: &str = "settings-skills-new";
/// The Skill editor dialog key.
pub const SKILLS_EDITOR_DIALOG_KEY: &str = "settings-skills-editor";
/// The Delete skill confirmation dialog key.
pub const SKILLS_DELETE_DIALOG_KEY: &str = "settings-skills-delete";
/// The discovered skills InfoHint trigger key.
pub const SKILLS_DISCOVERED_HINT_KEY: &str = "settings-skills-discovered-hint";
/// The discovered skills search field key.
pub const SKILLS_DISCOVERED_SEARCH_KEY: &str = "settings-skills-discovered-search";
/// `LIST_SEARCH_THRESHOLD`: a list earns a search field once it holds more rows than this.
pub const LIST_SEARCH_THRESHOLD: usize = 8;
const INSTRUCTIONS_KEY: &str = "settings-skill-editor-instructions";
const DISCOVERED_HINT: &str = "Aiden includes the aiden-app skill. Others come from SKILL.md files in .agents, .claude/skills and .aiden/skill or .aiden/skills folders, plus enabled Claude Code plugins named plugin:name.";

/// One configured skill shown in Settings → Skills (`Skill`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredSkillView {
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub enabled: bool,
}

/// One built-in or discovered skill shown in Settings → Skills (`SkillCatalogEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSkillView {
    pub invocation_id: String,
    pub name: String,
    pub description: String,
    pub source: String,
    pub available: bool,
    pub unavailable_reason: Option<String>,
}

/// Active skill editor state (`SkillEditor`).
#[derive(Debug, Clone)]
pub struct SkillEditorUi {
    pub id: String,
    pub original_name: String,
    pub enabled: bool,
    pub name: TextEdit,
    pub name_focused: bool,
    pub description: TextEdit,
    pub description_focused: bool,
    pub instructions: TextEdit,
    pub instructions_focused: bool,
}

impl SkillEditorUi {
    fn for_new(now_ms: i64) -> Self {
        Self {
            id: format!("skill-{now_ms:x}"),
            original_name: String::new(),
            enabled: true,
            name: TextEdit::new(""),
            name_focused: false,
            description: TextEdit::new(""),
            description_focused: false,
            instructions: TextEdit::new(""),
            instructions_focused: false,
        }
    }

    fn for_existing(skill: &ConfiguredSkillView) -> Self {
        Self {
            id: skill.id.clone(),
            original_name: skill.name.clone(),
            enabled: skill.enabled,
            name: TextEdit::new(&skill.name),
            name_focused: false,
            description: TextEdit::new(&skill.description),
            description_focused: false,
            instructions: TextEdit::new(&skill.instructions),
            instructions_focused: false,
        }
    }
}

impl Default for SkillEditorUi {
    fn default() -> Self {
        Self::for_new(0)
    }
}

/// Local UI state for Settings → Skills.
#[derive(Debug, Clone, Default)]
pub struct SkillsUi {
    pub editing: Option<SkillEditorUi>,
    pub removing: Option<ConfiguredSkillView>,
    /// `discoveredQuery`.
    pub discovered_query: TextEdit,
    pub discovered_query_focused: bool,
    /// The control that opened the editor or the Delete confirmation, for focus return.
    pub opener: Option<String>,
    /// Why the open dialog's Save or Delete failed; it stays open and says so.
    pub error: Option<String>,
}

/// Closes the editor and the Delete confirmation, returning focus to the control that opened
/// them (Radix `onCloseAutoFocus`); a removed row's opener is gone, so focus falls back.
fn close_dialogs(h: &mut dyn SettingsHost, tx: &mut Tx) {
    let ui = &mut h.settings_ui_mut().skills;
    ui.editing = None;
    ui.removing = None;
    ui.error = None;
    if let Some(opener) = ui.opener.take() {
        tx.focus(opener, true);
    }
}

/// `filterSkillsByQuery`: skills whose name or description contains the query; a blank query
/// keeps them all.
pub fn filter_skills_by_query(skills: Vec<DiscoveredSkillView>, query: &str) -> Vec<DiscoveredSkillView> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return skills;
    }
    skills
        .into_iter()
        .filter(|skill| {
            skill.name.to_lowercase().contains(&needle) || skill.description.to_lowercase().contains(&needle)
        })
        .collect()
}

fn discovered_query_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().skills.discovered_query
}

fn set_discovered_query_focus(host: &mut dyn SettingsHost, on: bool) {
    host.settings_ui_mut().skills.discovered_query_focused = on;
}

/// Whether Skills are globally enabled (`settings.skillsEnabled !== false`).
pub fn skills_globally_enabled(host: &dyn SettingsHost) -> bool {
    host.app_settings().and_then(|s| s.extra.get("skillsEnabled")).and_then(aiden_json::Value::as_bool) != Some(false)
}

fn set_global_enabled(host: &mut dyn SettingsHost, enabled: bool) {
    let _ = save_patch(
        host,
        SAVE_SCOPE,
        json!({ "skillsEnabled": enabled }),
        "Couldn’t update skills settings.",
        SaveOptions::default(),
    );
}

fn toggle_skill(host: &mut dyn SettingsHost, skill: ConfiguredSkillView, enabled: bool) {
    let mut updated = skill.clone();
    updated.enabled = enabled;
    if let Err(err) = host.save_skill(&updated) {
        let fallback = format!(
            "Couldn’t {} {}.",
            if enabled { "turn on" } else { "turn off" },
            if skill.name.is_empty() { "this skill" } else { &skill.name }
        );
        host.toast_error(if err.is_empty() { &fallback } else { &err }, None);
    }
}

fn name_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().skills.editing.get_or_insert_with(SkillEditorUi::default).name
}

fn set_name_focus(host: &mut dyn SettingsHost, on: bool) {
    if let Some(ed) = host.settings_ui_mut().skills.editing.as_mut() {
        ed.name_focused = on;
    }
}

fn desc_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().skills.editing.get_or_insert_with(SkillEditorUi::default).description
}

fn set_desc_focus(host: &mut dyn SettingsHost, on: bool) {
    if let Some(ed) = host.settings_ui_mut().skills.editing.as_mut() {
        ed.description_focused = on;
    }
}

fn instr_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().skills.editing.get_or_insert_with(SkillEditorUi::default).instructions
}

fn set_instr_focus(host: &mut dyn SettingsHost, on: bool) {
    if let Some(ed) = host.settings_ui_mut().skills.editing.as_mut() {
        ed.instructions_focused = on;
    }
}

/// The body of Settings → Skills (`SkillsSettings`).
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let globally_enabled = skills_globally_enabled(host);
    let has_settings = host.app_settings().is_some();

    let heading_action = Button::<H>::new(SKILLS_NEW_BUTTON_KEY, "New skill")
        .variant(Variant::Filled)
        .size(Size::Small)
        .icon(&lucide::PLUS)
        .reduced(look.m.reduced)
        .on_press(|h: &mut H, _tx| {
            let now = h.now_ms();
            let ui = &mut h.settings_ui_mut().skills;
            ui.editing = Some(SkillEditorUi::for_new(now));
            ui.opener = Some(SKILLS_NEW_BUTTON_KEY.to_owned());
        })
        .build(p, t);

    let heading = row()
        .key("settings-skills-heading")
        .w_full()
        .items_center()
        .justify_between()
        .gap(16.0)
        .px(4.0)
        .mb(20.0)
        .child(text("Skills").role("heading").level(2).label("Skills").font(t.heading2).color(p.text))
        .child(heading_action);

    let mut global_switch = controls::switch(
        SKILLS_GLOBAL_SWITCH_KEY,
        "Use skills globally",
        globally_enabled,
        move |h: &mut H| {
            let next = !skills_globally_enabled(h);
            set_global_enabled(h, next);
        },
        p,
    );
    if !has_settings {
        global_switch = global_switch.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }

    let global_group = settings_group(
        "settings-skills-global-group",
        "",
        None,
        vec![field_with_hint(
            "settings-skills-global-row",
            "Use skills globally",
            Some("Allow skills in chats, Bots, and scheduled tasks. Turning this off stops active replies."),
            Some(info_hint(
                host,
                "settings-skills-global-hint",
                "using skills globally",
                "Saved skills and individual choices are kept when turned off.",
                look,
            )),
            global_switch,
            FieldLayout::Trailing,
            look,
        )],
        look,
    );

    let mut body = col()
        .key(SKILLS_PAGE_KEY)
        .w_full()
        .min_w(0.0)
        .child(heading)
        .children(save_banner::<H>(host, SAVE_SCOPE, 16.0, look))
        .child(global_group);

    if !globally_enabled {
        body = body.child(
            text("Skills are off. Aiden won’t discover, attach, or load skills until you turn them on.")
                .font(t.small)
                .color(p.text2)
                .px(4.0)
                .mb(28.0)
                .wrap(),
        );
    }

    let configured = host.configured_skills();
    if configured.is_empty() {
        body = body.child(
            text("No skills yet. Create one — e.g. “Code Reviewer” with your review checklist as its instructions.")
                .font(t.small)
                .color(p.text3)
                .px(4.0)
                .mb(28.0)
                .wrap(),
        );
    } else {
        let mut rows = Vec::with_capacity(configured.len());
        for skill in configured {
            let display_name = if skill.name.is_empty() { "Untitled skill".to_owned() } else { skill.name.clone() };
            let display_desc =
                if skill.description.is_empty() { "No description".to_owned() } else { skill.description.clone() };
            let edit_skill = skill.clone();
            let toggle_target = skill.clone();
            let delete_target = skill.clone();
            let enable_label = format!("Enable {}", if skill.name.is_empty() { "skill" } else { &skill.name });
            let delete_label = format!("Delete {}", if skill.name.is_empty() { "untitled skill" } else { &skill.name });

            let mut skill_switch = controls::switch(
                &format!("settings-skill-toggle-{}", skill.id),
                &enable_label,
                skill.enabled,
                move |h: &mut H| {
                    if !skills_globally_enabled(h) {
                        return;
                    }
                    let next = !toggle_target.enabled;
                    toggle_skill(h, toggle_target.clone(), next);
                },
                p,
            );
            if !globally_enabled {
                skill_switch = skill_switch.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
            }

            rows.push(
                row()
                    .key(format!("settings-skill-row-{}", skill.id))
                    .w_full()
                    .items_center()
                    .gap(12.0)
                    .px(16.0)
                    .py(12.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(text(display_name).font(t.strong).color(p.text).truncate().min_w(0.0))
                            .child(text(display_desc).font(t.small).color(p.text3).truncate().min_w(0.0).mt(2.0)),
                    )
                    .child(
                        Button::<H>::new(format!("settings-skill-edit-{}", skill.id), "Edit")
                            .aria_label(format!(
                                "Edit {}",
                                if skill.name.is_empty() { "untitled skill" } else { &skill.name }
                            ))
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .reduced(look.m.reduced)
                            .on_press(move |h: &mut H, _tx| {
                                let ui = &mut h.settings_ui_mut().skills;
                                ui.editing = Some(SkillEditorUi::for_existing(&edit_skill));
                                ui.opener = Some(format!("settings-skill-edit-{}", edit_skill.id));
                            })
                            .build(p, t),
                    )
                    .child(skill_switch)
                    .child(
                        Button::<H>::new(format!("settings-skill-delete-{}", skill.id), delete_label)
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .icon(&lucide::TRASH_2)
                            .icon_only()
                            .reduced(look.m.reduced)
                            .on_press(move |h: &mut H, _tx| {
                                let ui = &mut h.settings_ui_mut().skills;
                                ui.removing = Some(delete_target.clone());
                                ui.opener = Some(format!("settings-skill-delete-{}", delete_target.id));
                            })
                            .build(p, t),
                    ),
            );
        }
        body = body.child(settings_group("settings-skills-configured", "", None, rows, look));
    }

    if globally_enabled {
        let discovered: Vec<DiscoveredSkillView> =
            host.discovered_skills().into_iter().filter(|s| s.source != "configured").collect();
        if !discovered.is_empty() {
            let ui = &host.settings_ui().skills;
            let show_search = discovered.len() > LIST_SEARCH_THRESHOLD;
            // A query left over from a longer list must not hide rows once the field is gone.
            let query = ui.discovered_query.text.clone();
            let visible = if show_search { filter_skills_by_query(discovered, &query) } else { discovered };
            let mut rows = Vec::with_capacity(visible.len().max(1));
            if visible.is_empty() {
                rows.push(
                    text(format!("No skills match “{}”.", query.trim()))
                        .key("settings-skills-discovered-empty")
                        .role("status")
                        .font(t.small)
                        .color(p.text3)
                        .padding(16.0)
                        .wrap(),
                );
            }
            for skill in visible {
                let source_text = if skill.source == "builtin" { "Built-in" } else { skill.source.as_str() };
                let source_color = if skill.source == "workspace" { BadgeColor::Blue } else { BadgeColor::Gray };
                let detail = if !skill.available {
                    skill.unavailable_reason.unwrap_or_else(|| "Unavailable".to_owned())
                } else if skill.description.is_empty() {
                    "No description".to_owned()
                } else {
                    skill.description
                };
                let mut title_row = row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(8.0)
                    .child(text(skill.name).font(t.strong).color(p.text).truncate().min_w(0.0))
                    .child(badge(source_text, source_color, false, p, t));
                if !skill.available {
                    title_row = title_row.child(badge("Unavailable", BadgeColor::Red, false, p, t));
                }
                rows.push(
                    row()
                        .key(format!("settings-skill-discovered-{}", skill.invocation_id))
                        .w_full()
                        .items_center()
                        .gap(12.0)
                        .px(16.0)
                        .py(12.0)
                        .child(icon(&lucide::FOLDER_GIT_2, 16.0).color(p.text3).a11y_hidden())
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .child(title_row)
                                .child(text(detail).font(t.small).color(p.text3).truncate().min_w(0.0).mt(2.0)),
                        ),
                );
            }
            let mut hint = row().items_center().gap(6.0).child(info_hint(
                host,
                SKILLS_DISCOVERED_HINT_KEY,
                "discovered skills",
                DISCOVERED_HINT,
                look,
            ));
            if show_search {
                hint = hint.child(el().grow(1.0)).child(
                    ListSearch {
                        key: SKILLS_DISCOVERED_SEARCH_KEY,
                        noun: "discovered skills",
                        placeholder: None,
                        aria_label: None,
                        edit: &ui.discovered_query,
                        access: discovered_query_access::<H>,
                        full_width: false,
                        clearable: false,
                        clear_label: None,
                        focus: Focus {
                            focused: ui.discovered_query_focused,
                            set: |host: &mut H, value: bool| set_discovered_query_focus(host, value),
                        },
                    }
                    .build(p, t),
                );
            }
            body = body.child(settings_group(
                "settings-skills-discovered",
                "Built-in and discovered skills",
                Some(hint.grow(1.0)),
                rows,
                look,
            ));
        }
    }

    body
}

/// Modal dialogs opened by the Skills settings page, mounted at the Settings shell root so they
/// center against the full viewport rather than the scrolled content column.
pub fn overlays<H: SettingsHost + 'static>(host: &H, look: &Look) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(editor) = &host.settings_ui().skills.editing {
        out.push(skill_editor_dialog(host, editor, look));
    }
    if let Some(removing) = &host.settings_ui().skills.removing {
        out.push(delete_skill_dialog(host, removing, look));
    }
    out
}

/// Save: a failure stays in the editor.
fn save_editor<H: SettingsHost + 'static>(h: &mut H, tx: &mut Tx) {
    let Some(ed) = h.settings_ui().skills.editing.clone() else { return };
    let skill = ConfiguredSkillView {
        id: ed.id,
        name: ed.name.text.trim().to_owned(),
        description: ed.description.text.trim().to_owned(),
        instructions: ed.instructions.text.clone(),
        enabled: ed.enabled,
    };
    h.settings_ui_mut().skills.error = None;
    match h.save_skill(&skill) {
        Ok(()) => close_dialogs(h, tx),
        Err(err) => {
            let why = if err.is_empty() { "Couldn’t save this skill." } else { &err };
            h.settings_ui_mut().skills.error = Some(why.to_owned());
        }
    }
}

fn skill_editor_dialog<H: SettingsHost + 'static>(host: &H, editor: &SkillEditorUi, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let title =
        if editor.original_name.is_empty() { "New skill".to_owned() } else { format!("Edit {}", editor.original_name) };
    let blocked = if editor.name.text.trim().is_empty() {
        Some("Enter a skill name to save.")
    } else if editor.instructions.text.trim().is_empty() {
        Some("Enter instructions to save.")
    } else {
        None
    };
    let form = dialog_fields(
        "settings-skill-editor-fields",
        vec![
            dialog_field(
                "settings-skill-editor-name-row",
                ("Name", None),
                Some("Required."),
                input(
                    "settings-skill-editor-name",
                    "Name",
                    &editor.name,
                    name_access::<H>,
                    "Code Reviewer",
                    (false, false),
                    Focus {
                        focused: editor.name_focused,
                        set: |host: &mut H, value: bool| set_name_focus(host, value),
                    },
                    p,
                    t,
                )
                .w_full()
                .autofocus(),
                FieldLayout::Split,
                look,
            ),
            dialog_field(
                "settings-skill-editor-desc-row",
                ("Description", None),
                Some("Shown to the model so it knows when to use this skill."),
                input(
                    "settings-skill-editor-description",
                    "Description",
                    &editor.description,
                    desc_access::<H>,
                    "Reviews code for bugs, style, and security issues",
                    (false, false),
                    Focus {
                        focused: editor.description_focused,
                        set: |host: &mut H, value: bool| set_desc_focus(host, value),
                    },
                    p,
                    t,
                )
                .w_full(),
                FieldLayout::Split,
                look,
            ),
            dialog_field(
                "settings-skill-editor-instr-row",
                ("Instructions", None),
                Some("Required. Loaded when the model invokes the skill."),
                textarea(
                    INSTRUCTIONS_KEY,
                    "Instructions",
                    &editor.instructions,
                    instr_access::<H>,
                    "When reviewing code: 1) check for…",
                    (false, false),
                    Density::Default,
                    Focus {
                        focused: editor.instructions_focused,
                        set: |host: &mut H, value: bool| set_instr_focus(host, value),
                    },
                    p,
                    t,
                )
                .min_h(160.0)
                .max_h(320.0),
                FieldLayout::Vertical,
                look,
            ),
        ],
        look,
    );
    let mut state = DialogState::new();
    state.open = true;
    state.opener = host.settings_ui().skills.opener.clone();
    state.error = host.settings_ui().skills.error.clone();
    let footer = dialog_footer_explained(
        DialogActions::<H> {
            key: SKILLS_EDITOR_DIALOG_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some("Save"),
            confirm_hidden: false,
            confirm_disabled: blocked.is_some(),
            confirm_destructive: false,
            on_cancel: Box::new(|host: &mut H, tx: &mut Tx| close_dialogs(host, tx)),
            on_confirm: Box::new(save_editor::<H>),
        },
        blocked,
        &state,
        p,
        t,
    );
    dialog_submitting(
        blocked.is_none().then(|| SubmitOnEnter::except(save_editor::<H>, |key| key == INSTRUCTIONS_KEY)),
        None,
        DialogFrame {
            key: SKILLS_EDITOR_DIALOG_KEY,
            title: &title,
            description: Some("Define when the model should use this skill and the instructions it should follow."),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width(), host.settings_viewport_height()),
        },
        &state,
        form,
        Some(footer),
        |h: &mut H, _tx: &mut Tx| {
            // The modal's own dismissal returns focus to `state.opener`.
            let ui = &mut h.settings_ui_mut().skills;
            (ui.editing, ui.opener, ui.error) = (None, None, None);
        },
        &look.m,
        p,
        t,
    )
}

fn delete_skill_dialog<H: SettingsHost + 'static>(host: &H, skill: &ConfiguredSkillView, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let name = if skill.name.is_empty() { "Untitled skill" } else { &skill.name };
    let description = format!("“{name}” will be removed.");
    let id = skill.id.clone();
    let mut state = DialogState::new();
    state.open = true;
    state.opener = host.settings_ui().skills.opener.clone();
    state.error = host.settings_ui().skills.error.clone();
    let confirm_label = if state.error.is_some() { "Try again" } else { "Delete" };
    let footer = dialog_footer(
        DialogActions::<H> {
            key: SKILLS_DELETE_DIALOG_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some(confirm_label),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(|host: &mut H, tx: &mut Tx| close_dialogs(host, tx)),
            on_confirm: Box::new(move |h: &mut H, tx: &mut Tx| {
                h.settings_ui_mut().skills.error = None;
                match h.remove_skill(&id) {
                    Ok(()) => close_dialogs(h, tx),
                    Err(err) => {
                        let why = if err.is_empty() { "Please try again." } else { &err };
                        h.settings_ui_mut().skills.error = Some(format!("Couldn’t delete this skill: {why}"));
                    }
                }
            }),
        },
        &state,
        p,
        t,
    );
    alert_dialog(
        AlertFrame {
            key: SKILLS_DELETE_DIALOG_KEY,
            title: "Delete this skill?",
            description: Some(&description),
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width(), host.settings_viewport_height()),
        },
        &state,
        None,
        footer,
        |h: &mut H, _tx: &mut Tx| {
            let ui = &mut h.settings_ui_mut().skills;
            (ui.removing, ui.opener, ui.error) = (None, None, None);
        },
        &look.m,
        p,
        t,
    )
}
