//! Settings → Tools and Files of a Bot: what is off, with a way back on, the picker that turns one
//! off, and the places whose files it may use (`AccessSection` and `DisableToolDialog` in
//! `renderer/main/bots/bot-advanced.tsx`).

use std::collections::HashMap;

use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::command::{CommandItem, CommandState, command_input};
use aiden_ui::components::controls::switch;
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::{Pal, Type};
use rune::{El, KeyEvent, ScrollSpec, Tx, col, row, text};

use crate::advanced::{BotAdvancedAction, BotAdvancedState, bot_full_access_description};
use crate::panel_fields::{PanelLook, beside, group, stacked, words};

/// One tool, app or skill as it will be once saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotToolRow {
    pub id: String,
    pub label: String,
    /// "Connected apps", "Skills" or "More".
    pub group: String,
    pub on: bool,
    /// False for an app that is signed out, switched off or gone.
    pub available: bool,
}

/// One place whose files a Bot without every tool may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotFilesRow {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub on: bool,
    pub available: bool,
}

/// The Bot's tools with the unsaved switches made.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotToolsState {
    /// Everything is on, and so is what the person connects later.
    pub full: bool,
    pub rows: Vec<BotToolRow>,
    /// What a tool does, by its row's id.
    pub about: HashMap<String, String>,
    pub files: Vec<BotFilesRow>,
    /// "Disable a tool" is open.
    pub picking: bool,
    /// They were not read yet.
    pub loading: bool,
    /// They could not be read, and why.
    pub error: Option<String>,
}

const AWAY: &str = "Not available right now";

#[allow(clippy::too_many_arguments, reason = "one button of the card")]
fn button<S: 'static>(
    key: String,
    label: &str,
    name: String,
    variant: Variant,
    disabled: bool,
    action: BotAdvancedAction,
    on_action: &crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let press = on_action.clone();
    Button::new(key, label)
        .aria_label(name)
        .size(Size::Small)
        .variant(variant)
        .disabled(disabled)
        .on_press(move |s: &mut S, _tx| press(s, action.clone()))
        .build(p, t)
}

/// The "Tools" card.
pub(crate) fn bot_tools_rows<S: 'static>(
    state: &BotAdvancedState,
    on_action: &crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let (tools, saving) = (&state.tools, state.saving);
    let note = if tools.full {
        bot_full_access_description(&state.platform)
    } else {
        "Everything except the tools below. Apps you connect later start off for this Bot.".to_owned()
    };
    let mut rows = vec![words("ba-tools-note", "", Some(&note), p, t)];
    for tool in tools.rows.iter().filter(|tool| !tool.on || !tool.available) {
        let now = if tool.on { AWAY.to_owned() } else { "Off for this Bot".to_owned() };
        let away = if !tool.on && !tool.available { format!(" · {AWAY}") } else { String::new() };
        // A tool that is away can be taken from the Bot, but only one that is here can be given.
        let control = match (tool.on, tool.available) {
            (true, _) => Some(("Turn off", BotAdvancedAction::DisableTool(tool.id.clone()))),
            (false, true) => Some(("Turn on", BotAdvancedAction::EnableTool(tool.id.clone()))),
            (false, false) => None,
        };
        let key = format!("ba-tool-row-{}", tool.id);
        let line = format!("{} · {now}{away}", tool.group);
        rows.push(match control {
            Some((label, action)) => {
                let (own, name) = (format!("ba-tool-{}", tool.id), format!("{label} {}", tool.label));
                let press = button(own, label, name, Variant::Transparent, saving, action, on_action, p, t);
                stacked(&key, &tool.label, Some(&line), press, p, t)
            }
            None => words(&key, &tool.label, Some(&line), p, t),
        });
    }
    if !state.global_schedules_enabled {
        let label = "Turn on Scheduled tasks";
        let action = BotAdvancedAction::EnableGlobalSchedules;
        rows.push(stacked(
            "ba-schedules-off",
            "Schedules",
            Some("Scheduled tasks are turned off in Aiden Settings. Turn them on so this Bot can run routines."),
            button(
                "ba-enable-schedules".to_owned(),
                label,
                label.to_owned(),
                Variant::Filled,
                saving,
                action,
                on_action,
                p,
                t,
            ),
            p,
            t,
        ));
    }
    if !tools.full {
        let label = "Use everything";
        let action = BotAdvancedAction::UseEveryTool;
        rows.push(stacked(
            "ba-use-everything-row",
            label,
            Some("Turn every tool back on, including apps you connect later."),
            button(
                "ba-use-everything".to_owned(),
                label,
                label.to_owned(),
                Variant::Filled,
                saving,
                action,
                on_action,
                p,
                t,
            ),
            p,
            t,
        ));
    }
    let any = tools.rows.iter().any(|tool| tool.on && tool.available);
    let label = "Disable a tool";
    let disable = button(
        DISABLE_TOOL_KEY.to_owned(),
        label,
        label.to_owned(),
        Variant::Transparent,
        saving || !any,
        BotAdvancedAction::PickTool(true),
        on_action,
        p,
        t,
    );
    group("ba-tools", "Tools", Some(disable), rows, p, t)
}

/// The "Files" card (`ToggleFields`), while the Bot does not use everything.
pub(crate) fn bot_file_scopes<S: 'static>(
    state: &BotAdvancedState,
    on_action: &crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if state.tools.full {
        return None;
    }
    // A place that can't be used and isn't is no row: its switch could never go on.
    let shown = state.tools.files.iter().filter(|place| place.available || place.on);
    let mut rows: Vec<El> = shown
        .map(|place| {
            let (press, id, on) = (on_action.clone(), place.id.clone(), place.on);
            let control = switch(
                &format!("ba-files-{}", place.id),
                &format!("Allow {}", place.label),
                on,
                move |s: &mut S| press(s, BotAdvancedAction::SwitchFiles { id: id.clone(), on: !on }),
                p,
            );
            let control = if state.saving { control.disabled(true) } else { control };
            beside(&format!("ba-files-row-{}", place.id), &place.label, place.description.as_deref(), control, p, t)
        })
        .collect();
    if rows.is_empty() {
        rows.push(words("ba-files-none", "", Some("None available yet."), p, t));
    }
    Some(group("ba-files", "Files", None, rows, p, t))
}

/// The button that opens the picker, which gets the keyboard back.
const DISABLE_TOOL_KEY: &str = "ba-disable-tool-btn";
const DISABLE_TOOL_DIALOG: &str = "ba-disable-tool-dialog";

/// Where a page keeps the picker's search.
pub type ToolSearch<'a, S> = (&'a CommandState, fn(&mut S) -> &mut CommandState);

/// "Disable a tool" (`DisableToolDialog`): one tool this Bot will no longer use.
pub fn bot_disable_tool_dialog<S: 'static>(
    tools: &BotToolsState,
    search: Option<ToolSearch<'_, S>>,
    on_action: crate::ActionCallback<S, BotAdvancedAction>,
    viewport: (f32, f32),
    look: PanelLook<'_>,
) -> El {
    let PanelLook { m, p, t } = look;
    let items: Vec<CommandItem> = tools
        .rows
        .iter()
        .filter(|tool| tool.on && tool.available)
        .map(|tool| CommandItem {
            group: Some(tool.group.clone()),
            keywords: [tool.group.clone(), tool.id.clone()]
                .into_iter()
                .chain(tools.about.get(&tool.id).cloned())
                .collect(),
            ..CommandItem::new(&tool.id, &tool.label)
        })
        .collect();
    let all = CommandState::new();
    let state = search.map_or(&all, |(state, _)| state);
    let visible = state.visible(&items);
    let lit = search.and_then(|_| state.effective_selected(&visible));
    let mut list = col()
        .key("ba-disable-list")
        .role("listbox")
        .label("Tools")
        .w_full()
        .h(260.0_f32.min((viewport.1 - 256.0).max(96.0)))
        .padding(4.0)
        .scroll(ScrollSpec::default());
    if visible.is_empty() {
        let none = text("No tool matches.").font(t.small).color(p.text3);
        list = list.child(row().w_full().justify_center().px(12.0).py(24.0).child(none));
    }
    let mut under = None;
    for (index, item) in visible.iter().enumerate() {
        if item.group != under {
            under.clone_from(&item.group);
            let heading = item.group.clone().unwrap_or_default();
            list = list.child(text(heading).font(t.small).color(p.text3).px(8.0).pt(8.0).pb(4.0));
        }
        let (pick, id) = (on_action.clone(), item.id.clone());
        let mut words =
            col().min_w(0.0).grow(1.0).child(text(item.label.clone()).font(t.regular).color(p.text).truncate());
        if let Some(about) = tools.about.get(&item.id) {
            words = words.child(text(about.clone()).font(t.small).color(p.text2).truncate());
        }
        let mut option = row()
            .key(format!("ba-disable-opt-{}", item.id))
            .role("option")
            .label(item.label.clone())
            .focusable(true)
            .no_focus_ring()
            .focus_fill(p.list_selection)
            .focus_selected(lit == Some(index))
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(6.0)
            .radius(RADII.menu)
            .hover_fill(p.list_hover)
            .on_press(move |s: &mut S| pick(s, BotAdvancedAction::DisableTool(id.clone())))
            .press_on_return()
            .child(words);
        if lit == Some(index) {
            option = option.fill(p.list_selection);
        }
        list = list.child(option);
    }
    let mut command = col().w_full().min_w(0.0).radius(RADII.card).clip_rounded(RADII.card).fill(p.well);
    if let Some((state, access)) = search {
        let pick = on_action.clone();
        let input = command_input("ba-disable-search", "Search tools", state, access, p, t);
        command = command.child(input.on_key_preview(move |s: &mut S, event: &KeyEvent, tx: &mut Tx| {
            if !matches!(event.key, rune::Key::Up | rune::Key::Down | rune::Key::Enter) {
                return false;
            }
            let chosen = access(s).key(&event.key, &items);
            if let Some(id) = chosen {
                pick(s, BotAdvancedAction::DisableTool(id));
            } else if let Some(row) = access(s).selected_row_key("ba-disable-opt", &items) {
                tx.scroll_into_view(row);
            }
            true
        }));
    }
    let mut state = DialogState::new();
    state.open = true;
    state.opener = Some(DISABLE_TOOL_KEY.to_owned());
    let (cancel, dismiss) = (on_action.clone(), on_action);
    let footer = dialog_footer(
        DialogActions {
            key: "ba-disable-tool",
            cancel_label: Some("Cancel"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(move |s: &mut S, tx: &mut Tx| {
                cancel(s, BotAdvancedAction::PickTool(false));
                tx.return_focus(DISABLE_TOOL_KEY, tx.focus_visible());
            }),
            on_confirm: Box::new(|_: &mut S, _: &mut Tx| {}),
        },
        &state,
        p,
        t,
    );
    dialog(
        DialogFrame {
            key: DISABLE_TOOL_DIALOG,
            title: "Disable a tool",
            description: Some("This Bot won’t use it until you turn it back on."),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        command.child(list),
        Some(footer),
        move |s: &mut S, _: &mut Tx| dismiss(s, BotAdvancedAction::PickTool(false)),
        m,
        p,
        t,
    )
}
