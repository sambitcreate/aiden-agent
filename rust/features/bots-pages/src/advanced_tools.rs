//! Settings → Tools of a Bot: what is off, with a way back on, and the picker that turns one off
//! (`AccessSection` and `DisableToolDialog` in `renderer/main/bots/bot-advanced.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::settings::{Chrome, FieldLayout, field};
use aiden_ui::pal::to_shadow;
use aiden_ui::{Pal, Type};
use rune::{El, col, el, row, text};

use crate::advanced::{BotAdvancedAction, bot_full_access_description};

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

/// The Bot's tools with the unsaved switches made.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotToolsState {
    /// Everything is on, and so is what the person connects later.
    pub full: bool,
    pub rows: Vec<BotToolRow>,
    /// "Disable a tool" is open.
    pub picking: bool,
    /// They could not be read, and why.
    pub error: Option<String>,
}

const AWAY: &str = "Not available right now";

fn button<S: 'static>(
    key: String,
    label: &str,
    name: String,
    action: BotAdvancedAction,
    on_action: &crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let press = on_action.clone();
    Button::new(key, label)
        .aria_label(name)
        .size(Size::Small)
        .variant(Variant::Transparent)
        .on_press(move |s: &mut S, _tx| press(s, action.clone()))
        .build(p, t)
}

/// The rows and the picker, for the end of the "Tools" section.
pub(crate) fn bot_tools_rows<S: 'static>(
    tools: &BotToolsState,
    platform: &str,
    saving: bool,
    on_action: &crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> Vec<El> {
    if let Some(error) = &tools.error {
        return vec![text(error.clone()).font(t.small).color(p.text2).wrap()];
    }
    let note = if tools.full {
        bot_full_access_description(platform)
    } else {
        "Everything except the tools below. Apps you connect later start off for this Bot.".to_owned()
    };
    let mut out = vec![text(note).font(t.small).color(p.text2).wrap()];
    let on = tools.rows.iter().any(|tool| tool.on && tool.available);
    let open = on_action.clone();
    out.push(
        Button::new("ba-disable-tool-btn", "Disable a tool")
            .size(Size::Small)
            .disabled(saving || !on)
            .on_press(move |s: &mut S, _| open(s, BotAdvancedAction::PickTool(true)))
            .build(p, t),
    );
    if tools.picking {
        out.push(picker(&tools.rows, on_action, p, t));
    }
    for tool in tools.rows.iter().filter(|tool| !tool.on || !tool.available) {
        let state = if tool.on { AWAY.to_owned() } else { "Off for this Bot".to_owned() };
        let away = if !tool.on && !tool.available { format!(" · {AWAY}") } else { String::new() };
        // A tool that is away can be taken from the Bot, but only one that is here can be given.
        let control = match (tool.on, tool.available) {
            (true, _) => Some(("Turn off", BotAdvancedAction::DisableTool(tool.id.clone()))),
            (false, true) => Some(("Turn on", BotAdvancedAction::EnableTool(tool.id.clone()))),
            (false, false) => None,
        };
        let control = control.map_or_else(el, |(label, action)| {
            button(format!("ba-tool-{}", tool.id), label, format!("{label} {}", tool.label), action, on_action, p, t)
        });
        out.push(field(
            &format!("ba-tool-row-{}", tool.id),
            &tool.label,
            Some(&format!("{} · {state}{away}", tool.group)),
            control,
            FieldLayout::Trailing,
            Chrome::Default,
            p,
            t,
        ));
    }
    if !tools.full {
        let everything = "Use everything".to_owned();
        let action = BotAdvancedAction::UseEveryTool;
        out.push(field(
            "ba-use-everything-row",
            "Use everything",
            Some("Turn every tool back on, including apps you connect later."),
            button("ba-use-everything".to_owned(), "Use everything", everything, action, on_action, p, t),
            FieldLayout::Trailing,
            Chrome::Default,
            p,
            t,
        ));
    }
    out
}

fn picker<S: 'static>(
    rows: &[BotToolRow],
    on_action: &crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut dialog = col()
        .key("ba-disable-tool-dialog")
        .role("dialog")
        .label("Disable a tool")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .padding(10.0)
        .radius(aiden_theme::generated::RADII.card)
        .fill(p.popover)
        .border(1.0, p.border_field);
    for shadow in p.elevation.popover {
        dialog = dialog.box_shadow(to_shadow(shadow));
    }
    dialog = dialog
        .child(text("This Bot won’t use it until you turn it back on.").font(t.small).color(p.text2).wrap().px(8.0));
    let mut group = "";
    for tool in rows.iter().filter(|tool| tool.on && tool.available) {
        if tool.group != group {
            group = &tool.group;
            dialog = dialog.child(text(group.to_owned()).font(t.small).color(p.text3).px(8.0).pt(4.0));
        }
        let pick = on_action.clone();
        let id = tool.id.clone();
        dialog = dialog.child(
            el().key(format!("ba-disable-opt-{}", tool.id))
                .role("option")
                .label(tool.label.clone())
                .focusable(true)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .hover_fill(p.list_hover)
                .on_press(move |s: &mut S| pick(s, BotAdvancedAction::DisableTool(id.clone())))
                .child(text(tool.label.clone()).font(t.small).color(p.text)),
        );
    }
    let cancel = "Cancel".to_owned();
    dialog.child(row().justify_end().child(button(
        "ba-disable-tool-cancel".to_owned(),
        "Cancel",
        cancel,
        BotAdvancedAction::PickTool(false),
        on_action,
        p,
        t,
    )))
}
