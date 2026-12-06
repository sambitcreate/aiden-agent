//! `WorkspacePicker` (D26): "Choose a workspace" with the recent workspaces, All workspaces,
//! Open folder…, Scratch chat and No workspace. Typed paths and Clone repository… are v0.2
//! (D10, hidden); Bot and peer options are not offered here.

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{PopupMotion, popup_motion};
use aiden_ui::{Motion, Pal, Type};
use rune::{
    Align, El, FileDialogOptions, FileDialogResult, HasPopup, Key, KeyEvent, LiveRegion, ScrollSpec, Side, Tx, col, el,
    icon, row, text, text_input,
};

use super::{shadows, sr_only};
use crate::format::{WorkspaceMenuList, format_relative_time, new_chat_workspace_choices, workspace_menu_list};
use crate::{COMPOSER_INPUT_KEY, ComposerHost, ComposerSnapshot};

/// The trigger's key.
pub const PICKER_TRIGGER_KEY: &str = "workspace-picker-trigger";
const MENU_KEY: &str = "workspace-menu";
const SEARCH_KEY: &str = "workspace-search";
const BLOCKED_KEY: &str = "workspace-picker-blocked";

/// One row the list offers, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Choice {
    Workspace(String),
    AllWorkspaces,
    OpenFolder,
    Scratch,
    NoWorkspace,
}

fn no_workspace_active(snap: &ComposerSnapshot) -> bool {
    snap.active_workspace_id.as_deref().is_some_and(|id| snap.workspaces.iter().any(|w| w.id == id && w.no_workspace))
}

fn menu_list<H: ComposerHost>(h: &H) -> WorkspaceMenuList {
    let snap = h.snapshot();
    let picker = &h.composer().picker;
    let choices = new_chat_workspace_choices(&snap.workspaces, &snap.activity, snap.active_workspace_id.as_deref());
    workspace_menu_list(&choices, &picker.query.text, picker.expanded)
}

fn choices_of(list: &WorkspaceMenuList) -> Vec<Choice> {
    let mut out: Vec<Choice> = list.rows.iter().map(|r| Choice::Workspace(r.workspace.id.clone())).collect();
    if list.all_count > 0 {
        out.push(Choice::AllWorkspaces);
    }
    out.extend([Choice::OpenFolder, Choice::Scratch, Choice::NoWorkspace]);
    out
}

/// Opens the picker (the trigger, the headline's workspace name, or the palette). A blocked or
/// busy draft stays closed.
pub fn open_picker<H: ComposerHost>(h: &mut H, _tx: &mut Tx) {
    let snap = h.snapshot();
    if snap.workspace_blocked_reason.is_some() || snap.workspace_busy_reason.is_some() {
        return;
    }
    let picker = &mut h.composer_mut().picker;
    picker.open = true;
    picker.expanded = false;
    picker.highlighted = 0;
    picker.query = rune::TextEdit::new("");
}

/// Closes the picker and returns focus to the message box.
pub fn close_picker<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    h.composer_mut().picker.open = false;
    tx.focus(COMPOSER_INPUT_KEY, false);
}

fn choose<H: ComposerHost + 'static>(h: &mut H, choice: Choice, tx: &mut Tx) {
    if h.snapshot().workspace_busy_reason.is_some() {
        return;
    }
    match choice {
        Choice::Workspace(id) => {
            let current = h.snapshot().active_workspace_id.as_deref() == Some(id.as_str());
            close_picker(h, tx);
            if !current {
                h.select_workspace(&id);
            }
        }
        Choice::AllWorkspaces => {
            let picker = &mut h.composer_mut().picker;
            picker.expanded = true;
            picker.highlighted = 0;
        }
        Choice::OpenFolder => {
            close_picker(h, tx);
            tx.open_folder::<H>(
                FileDialogOptions { title: "Open folder".to_owned(), ..FileDialogOptions::default() },
                |h: &mut H, result: FileDialogResult, _tx: &mut Tx| {
                    if let Ok(Some(path)) = result {
                        h.open_folder(path);
                    }
                },
            );
        }
        Choice::Scratch => {
            close_picker(h, tx);
            h.create_scratch_workspace();
        }
        Choice::NoWorkspace => {
            let current = no_workspace_active(h.snapshot());
            close_picker(h, tx);
            if !current {
                h.choose_no_workspace();
            }
        }
    }
}

fn search_key<H: ComposerHost + 'static>(h: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let choices = choices_of(&menu_list(h));
    let picker = &mut h.composer_mut().picker;
    let last = choices.len().saturating_sub(1);
    match ev.key {
        Key::Down => {
            picker.highlighted = if picker.highlighted >= last { 0 } else { picker.highlighted + 1 };
            true
        }
        Key::Up => {
            picker.highlighted = if picker.highlighted == 0 { last } else { picker.highlighted - 1 };
            true
        }
        Key::Enter => {
            if let Some(choice) = choices.get(picker.highlighted.min(last)).cloned() {
                choose(h, choice, tx);
            }
            true
        }
        _ => false,
    }
}

/// The trigger, the blocked reason and (while open) the menu.
pub fn workspace_picker<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let snap = host.snapshot();
    let picker = &host.composer().picker;
    let blocked = snap.workspace_blocked_reason.clone();
    let open = picker.open && blocked.is_none();
    let current = snap.active_workspace_id.as_deref().and_then(|id| snap.workspaces.iter().find(|w| w.id == id));
    let shown = match current {
        Some(w) if w.no_workspace => "No workspace".to_owned(),
        // `folderName`: the folder's last path segment, else the workspace name.
        Some(w) => w
            .folder_path
            .as_deref()
            .and_then(|f| f.split('/').rfind(|part| !part.is_empty()))
            .map_or_else(|| w.name.clone(), str::to_owned),
        None => "Workspace".to_owned(),
    };
    let aria_label = match &blocked {
        Some(reason) => format!("{shown}. Workspace unavailable: {reason}"),
        None => format!("{shown}. Choose a workspace."),
    };
    let mut trigger = Button::<H>::new(PICKER_TRIGGER_KEY, &shown)
        .variant(Variant::Transparent)
        .size(Size::Small)
        // `text-secondary` on the whole chip: the folder and the name share the secondary ink.
        .content(
            row().items_center().gap(6.0).child(icon(&lucide::FOLDER, 16.0).color(p.text2)).child(
                text(shown.clone())
                    .key("workspace-chip-label")
                    // The chip's `text-strong` line box inherits the case's 21 pt line height.
                    .font(rune::TextStyle { line_height: 21.0, ..t.button })
                    .color(p.text2)
                    .nowrap(),
            ),
        )
        .expanded(open)
        .on_press(|h: &mut H, tx| {
            if h.composer().picker.open {
                close_picker(h, tx);
            } else {
                open_picker(h, tx);
            }
        })
        .build(p, t)
        .label(aria_label)
        .has_popup(HasPopup::Dialog)
        // `flex-1 min-w-0 max-w-[16rem]`: the chip fills its row (capped), so its icon and name
        // sit centered in the context bar.
        .grow(1.0)
        .min_w(0.0)
        .max_w(256.0);
    let mut out = row().w_full().items_center();
    if let Some(reason) = &blocked {
        trigger = trigger.described_by(BLOCKED_KEY).help(reason.clone()).description(reason.clone());
        out = out.child(sr_only(text(reason.clone()).key(BLOCKED_KEY).role("status").live_region(LiveRegion::Polite)));
    }
    out = out.child(trigger);
    if open {
        out = out.child(menu(host, m, p, t));
    }
    out
}

fn option_row<H: ComposerHost + 'static>(
    key: String,
    label: String,
    highlighted: bool,
    disabled: bool,
    choice: Choice,
    content: El,
    p: &Pal,
) -> El {
    let mut r = row()
        .key(key)
        .role("option")
        .label(label)
        .focus_selected(highlighted)
        .items_center()
        .gap(10.0)
        .min_h(44.0)
        .px(10.0)
        .py(6.0)
        .radius(aiden_theme::generated::RADII.menu)
        .fill(if highlighted { p.list_selection } else { aiden_ui::pal::CLEAR })
        .hover_fill(p.control)
        .child(content);
    if disabled {
        r = r.aria_disabled(true);
    } else {
        r = r.on_press_tx(move |h: &mut H, tx: &mut Tx| choose(h, choice.clone(), tx));
    }
    r
}

fn menu<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let snap = host.snapshot();
    let picker = &host.composer().picker;
    let disabled = snap.workspace_busy_reason.is_some();
    let list = menu_list(host);
    let choices = choices_of(&list);
    let highlighted = picker.highlighted.min(choices.len().saturating_sub(1));
    let now = host.now_ms();
    let mut options = col().key("workspace-options").role("listbox").label("Search workspaces").gap(1.0).padding(4.0);
    let mut index = 0usize;
    if !list.rows.is_empty() {
        options = options.child(text(list.heading).font(t.mini).color(p.text3).px(10.0).py(4.0).a11y_hidden());
    } else if !picker.query.text.trim().is_empty() {
        options = options.child(
            text(format!("No workspace matches “{}”.", picker.query.text.trim()))
                .font(t.small)
                .color(p.text3)
                .padding(12.0)
                .wrap(),
        );
    }
    for row_ in &list.rows {
        let w = &row_.workspace;
        let trailing: El = if row_.current {
            icon(&lucide::CHECK, 16.0).color(p.text2).label("Current workspace").role("img")
        } else {
            text(format_relative_time(row_.last_activity_at, now)).font(t.small).color(p.text3).nowrap()
        };
        let label = if row_.current {
            w.name.clone()
        } else {
            format!("{} {}", w.name, format_relative_time(row_.last_activity_at, now))
        };
        options = options.child(option_row::<H>(
            format!("workspace-option-{}", w.id),
            label,
            index == highlighted,
            disabled,
            Choice::Workspace(w.id.clone()),
            row()
                .items_center()
                .gap(10.0)
                .w_full()
                .child(icon(&lucide::FOLDER, 18.0).color(p.text2))
                .child(text(w.name.clone()).font(t.regular).color(p.text).truncate().min_w(0.0).grow(1.0))
                .child(trailing),
            p,
        ));
        index += 1;
    }
    if list.all_count > 0 {
        let label = format!("All workspaces ({})", list.all_count);
        options = options.child(option_row::<H>(
            "workspace-option-all".to_owned(),
            label.clone(),
            index == highlighted,
            disabled,
            Choice::AllWorkspaces,
            row()
                .items_center()
                .gap(10.0)
                .child(icon(&lucide::CHEVRON_RIGHT, 18.0).color(p.text2))
                .child(text(label).font(t.regular).color(p.text2)),
            p,
        ));
        index += 1;
    }
    options = options.child(el().h(1.0).w_full().fill(p.separator).my(4.0).a11y_hidden());
    let action = |key: &str, glyph: &'static rune::Icon, title: &str, detail: Option<&str>, trailing: El| {
        let mut body = col().min_w(0.0).grow(1.0).child(text(title.to_owned()).font(t.regular).color(p.text));
        if let Some(d) = detail {
            body = body.child(text(d.to_owned()).font(t.small).color(p.text3).truncate());
        }
        (
            key.to_owned(),
            row().items_center().gap(10.0).w_full().child(icon(glyph, 18.0).color(p.text2)).child(body).child(trailing),
        )
    };
    let no_ws_current = no_workspace_active(snap);
    let actions = [
        (
            Choice::OpenFolder,
            "Open folder…".to_owned(),
            action(
                "open-folder",
                &lucide::FOLDER_PLUS,
                "Open folder…",
                None,
                host.open_folder_shortcut().map_or_else(el, |k| {
                    text(k).key("open-folder-shortcut").font(t.small).color(p.text3).nowrap().a11y_hidden()
                }),
            ),
        ),
        (
            Choice::Scratch,
            "Scratch chat Uses a new folder in ~/aiden".to_owned(),
            action("scratch", &lucide::MESSAGE_SQUARE, "Scratch chat", Some("Uses a new folder in ~/aiden"), el()),
        ),
        (
            Choice::NoWorkspace,
            "No workspace Just chat, with your global settings".to_owned(),
            action(
                "no-workspace",
                &lucide::MESSAGE_CIRCLE,
                "No workspace",
                Some("Just chat, with your global settings"),
                if no_ws_current {
                    icon(&lucide::CHECK, 16.0).color(p.text2).label("Current workspace").role("img")
                } else {
                    el()
                },
            ),
        ),
    ];
    for (choice, label, (key, content)) in actions {
        options = options.child(option_row::<H>(
            format!("workspace-option-{key}"),
            label,
            index == highlighted,
            disabled,
            choice,
            content,
            p,
        ));
        index += 1;
    }

    let search = text_input(&picker.query, t.regular)
        .key(SEARCH_KEY)
        .role("combobox")
        .label("Search workspaces")
        .placeholder("Search workspaces", p.text3)
        .single_line()
        .color(p.text)
        .px(14.0)
        .py(12.0)
        .on_edit(|h: &mut H| {
            let picker = &mut h.composer_mut().picker;
            picker.highlighted = 0;
            &mut picker.query
        })
        .on_key(search_key::<H>)
        .autofocus();

    let content = shadows(
        col()
            .key(MENU_KEY)
            .role("dialog")
            .label("Choose a workspace")
            .w(384.0)
            .radius(aiden_theme::generated::RADII.popover)
            .fill(p.popover)
            .anchored(PICKER_TRIGGER_KEY.to_owned(), Side::Top, Align::Start, 8.0)
            .modal_tx(true, |h: &mut H, tx: &mut Tx| close_picker(h, tx))
            .child(search)
            .child(el().h(1.0).w_full().fill(p.separator).a11y_hidden())
            .child(options.max_h(320.0).min_h(0.0).scroll(ScrollSpec::default())),
        p.elevation.popover,
    );
    popup_motion(content, PopupMotion::Popover(Side::Top), m)
}
