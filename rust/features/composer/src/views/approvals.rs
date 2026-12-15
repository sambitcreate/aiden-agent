//! Footer workspace approvals chip and mode menu (`composer.tsx`).

use aiden_approvals::approval_mode::{APPROVAL_MODES, ApprovalMode, approval_mode_help, workspace_approval_policy};
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{PopupMotion, popup_motion};
use aiden_ui::{FocusExt, Motion, Pal, Type};
use rune::{Align, El, Key, KeyEvent, Side, Tx, col, el, icon, row, text};

use super::shadows;
use crate::{COMPOSER_INPUT_KEY, ComposerApprovalsPatch, ComposerHost, SlashUi};

/// Key for the approvals control container.
pub const APPROVALS_CONTROL_KEY: &str = "composer-permission-control";
/// Key for the footer approvals chip button.
pub const APPROVALS_TRIGGER_KEY: &str = "composer-permission-trigger";
/// Key for the approvals menu / radiogroup.
pub const APPROVALS_OPTIONS_KEY: &str = "composer-approvals-options";
/// Key for the Chat-only workspace settings button.
pub const APPROVALS_WORKSPACE_SETTINGS_KEY: &str = "composer-approvals-workspace-settings";

/// Width threshold at which the footer approvals chip collapses to icon-only (`@container composer (max-width: 560px)`).
const COLLAPSE_WIDTH: f32 = 560.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApprovalChoice {
    Settings,
    Mode(ApprovalMode),
    ChatOnly,
}

fn choice_slug(choice: ApprovalChoice) -> &'static str {
    match choice {
        ApprovalChoice::Settings => "settings",
        ApprovalChoice::Mode(ApprovalMode::Auto) => "auto",
        ApprovalChoice::Mode(ApprovalMode::Ask) => "ask",
        ApprovalChoice::Mode(ApprovalMode::Never) => "never",
        ApprovalChoice::ChatOnly => "chat-only",
    }
}

pub fn approval_choice_key(mode: Option<ApprovalMode>, chat_only: bool) -> String {
    let choice = if chat_only {
        ApprovalChoice::ChatOnly
    } else {
        match mode {
            Some(m) => ApprovalChoice::Mode(m),
            None => ApprovalChoice::Settings,
        }
    };
    format!("composer-approvals-opt-{}", choice_slug(choice))
}

fn option_key(choice: ApprovalChoice) -> String {
    format!("composer-approvals-opt-{}", choice_slug(choice))
}

fn choice_label(choice: ApprovalChoice, global_mode: ApprovalMode) -> String {
    match choice {
        ApprovalChoice::Settings => format!("Use Settings ({})", global_mode.label()),
        ApprovalChoice::Mode(m) => m.label().to_owned(),
        ApprovalChoice::ChatOnly => "Chat only".to_owned(),
    }
}

fn choice_icon(choice: ApprovalChoice, p: &Pal) -> (&'static rune::Icon, rune::Color) {
    match choice {
        ApprovalChoice::Settings => (&lucide::SLIDERS_HORIZONTAL, p.text2),
        ApprovalChoice::Mode(ApprovalMode::Auto) => (&lucide::SHIELD_CHECK, p.text2),
        ApprovalChoice::Mode(ApprovalMode::Ask) => (&lucide::SHIELD_QUESTION_MARK, p.text2),
        ApprovalChoice::Mode(ApprovalMode::Never) => (&lucide::OCTAGON_ALERT, p.support[2].fill),
        ApprovalChoice::ChatOnly => (&lucide::LOCK, p.text3),
    }
}

fn local_computer_noun(host: &impl ComposerHost) -> &'static str {
    if host.platform() == aiden_core::Platform::MacOs { "Mac" } else { "computer" }
}

fn choice_help(choice: ApprovalChoice, computer: &str) -> Option<String> {
    match choice {
        ApprovalChoice::Settings => None,
        ApprovalChoice::ChatOnly => Some("The agent can't read or change this folder.".to_owned()),
        ApprovalChoice::Mode(m) => Some(approval_mode_help(m, computer)),
    }
}

fn approval_choice_patch(choice: ApprovalChoice, chat_only: bool) -> ComposerApprovalsPatch {
    match choice {
        ApprovalChoice::ChatOnly => ComposerApprovalsPatch { approval_mode: None, permission: Some("none".to_owned()) },
        ApprovalChoice::Settings => {
            ComposerApprovalsPatch { approval_mode: Some(None), permission: chat_only.then(|| "ask".to_owned()) }
        }
        ApprovalChoice::Mode(m) => {
            ComposerApprovalsPatch { approval_mode: Some(Some(m)), permission: chat_only.then(|| "ask".to_owned()) }
        }
    }
}

struct ApprovalsResolved {
    workspace_id: String,
    no_workspace: bool,
    global_mode: ApprovalMode,
    current_choice: ApprovalChoice,
    chip_choice: ApprovalChoice,
    choices: Vec<ApprovalChoice>,
    chat_only: bool,
}

fn resolve<H: ComposerHost>(host: &H) -> Option<ApprovalsResolved> {
    let wa = host.workspace_approvals()?;
    let snap = host.snapshot();
    let ws = snap.active_workspace_id.as_deref().and_then(|id| snap.workspaces.iter().find(|w| w.id == id))?;
    let global_mode = host.global_approval_mode();
    let usable_model = host.approvals_usable_model();
    let ws_json = aiden_json::json!({
        "permission": wa.permission,
        "approvalMode": wa.approval_mode.map(ApprovalMode::as_str),
    });
    let policy = workspace_approval_policy(Some(&ws_json), global_mode);
    let shown = ws.no_workspace || policy.customized || policy.chat_only;
    if !shown {
        return None;
    }
    let current_choice = if policy.chat_only {
        ApprovalChoice::ChatOnly
    } else if policy.customized {
        ApprovalChoice::Mode(policy.mode)
    } else {
        ApprovalChoice::Settings
    };
    let choices = if policy.chat_only && !ws.no_workspace {
        Vec::new()
    } else {
        let mut list = vec![ApprovalChoice::Settings];
        for mode in APPROVAL_MODES {
            if mode != ApprovalMode::Auto || usable_model || current_choice == ApprovalChoice::Mode(ApprovalMode::Auto)
            {
                list.push(ApprovalChoice::Mode(mode));
            }
        }
        if ws.no_workspace {
            list.push(ApprovalChoice::ChatOnly);
        }
        list
    };
    let chip_choice =
        if current_choice == ApprovalChoice::Settings { ApprovalChoice::Mode(global_mode) } else { current_choice };
    Some(ApprovalsResolved {
        workspace_id: ws.id.clone(),
        no_workspace: ws.no_workspace,
        global_mode,
        current_choice,
        chip_choice,
        choices,
        chat_only: policy.chat_only,
    })
}

fn close_approvals_menu<H: ComposerHost>(h: &mut H, suppress_hover: bool, tx: &mut Tx) {
    let state = h.composer_mut();
    state.approvals_hover_suppressed = suppress_hover;
    state.approvals_menu_open = false;
    state.approvals_highlighted = None;
    tx.focus(COMPOSER_INPUT_KEY, false);
}

fn apply_choice<H: ComposerHost>(h: &mut H, choice: ApprovalChoice, from_keyboard: bool, tx: &mut Tx) {
    let Some(resolved) = resolve(h) else { return };
    if let Some(reason) = h.snapshot().workspace_blocked_reason.clone() {
        h.toast(&reason, None);
        return;
    }
    let snap = h.snapshot();
    let saving = h.approvals_saving() || h.composer().approvals_saving;
    if saving || snap.is_generating || h.composer().sending {
        return;
    }
    if choice == resolved.current_choice {
        if !from_keyboard {
            close_approvals_menu(h, false, tx);
        }
        return;
    }
    let hides_chip = choice == ApprovalChoice::Settings && !resolved.no_workspace;
    if !from_keyboard || hides_chip {
        close_approvals_menu(h, false, tx);
    }
    h.composer_mut().approvals_saving = true;
    let patch = approval_choice_patch(choice, resolved.chat_only);
    let result = h.change_workspace_approvals(patch);
    h.composer_mut().approvals_saving = false;
    if let Err(err) = result {
        h.toast(&err, None);
    }
}

/// The footer workspace approvals chip and its hover/keyboard menu.
pub fn approvals_chip<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let Some(resolved) = resolve(host) else { return el() };
    let state = host.composer();
    let snap = host.snapshot();
    let saving = host.approvals_saving() || state.approvals_saving;
    let open = state.approvals_menu_open;
    let approvals_label = choice_label(resolved.chip_choice, resolved.global_mode);
    let (chip_glyph, chip_color) = choice_icon(resolved.chip_choice, p);
    let computer = local_computer_noun(host);
    let chip_help = choice_help(resolved.chip_choice, computer).unwrap_or_default();
    let collapsed = state.shell_width > 0.0 && state.shell_width <= COLLAPSE_WIDTH;

    let selected_focus_key = if resolved.choices.is_empty() {
        APPROVALS_WORKSPACE_SETTINGS_KEY.to_owned()
    } else {
        option_key(resolved.current_choice)
    };

    let mut trigger = row()
        .key(APPROVALS_TRIGGER_KEY)
        .role("button")
        .label(format!("Approvals: {approvals_label}. Show options."))
        .expanded(open)
        .controls(APPROVALS_OPTIONS_KEY)
        .help(chip_help)
        .focusable(true)
        .focus_default(p)
        .items_center()
        .min_h(32.0)
        .radius(aiden_theme::generated::RADII.control)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection);

    if collapsed {
        trigger = trigger.w(32.0).justify_center().px(0.0).py(4.0);
    } else {
        trigger = trigger.gap(8.0).px(12.0).py(4.0);
    }

    trigger = trigger.child(icon(chip_glyph, 16.0).color(chip_color).a11y_hidden());
    if !collapsed {
        let shown = if saving { "Updating…" } else { approvals_label.as_str() };
        trigger = trigger.child(text(shown.to_owned()).font(t.regular).color(p.text).truncate().min_w(0.0));
    }

    let focus_key_on_key = selected_focus_key.clone();
    trigger = trigger
        .on_pointer_move_local(|h: &mut H, ev, _tx| {
            let state = h.composer_mut();
            if state.approvals_hover_suppressed || state.approvals_menu_open {
                return;
            }
            let pos = [ev.window_x, ev.window_y];
            let moved = match state.approvals_last_pointer {
                None => false,
                Some(prev) => (prev[0] - pos[0]).abs() > 0.5 || (prev[1] - pos[1]).abs() > 0.5,
            };
            state.approvals_last_pointer = Some(pos);
            if !moved {
                return;
            }
            state.slash = SlashUi::default();
            state.approvals_menu_open = true;
        })
        .on_focus_change(|h: &mut H, focused, _tx| {
            if focused {
                h.composer_mut().approvals_menu_open = true;
            }
        })
        .on_press_tx(|h: &mut H, _tx| {
            let state = h.composer_mut();
            state.approvals_hover_suppressed = false;
            state.approvals_menu_open = true;
        })
        .on_key(move |h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
            let open_key =
                matches!(ev.key, Key::Up | Key::Down | Key::Enter) || matches!(&ev.key, Key::Text(s) if s == " ");
            if open_key {
                h.composer_mut().approvals_menu_open = true;
                tx.focus(focus_key_on_key.clone(), true);
                return true;
            }
            false
        });

    let mut control = row()
        .key(APPROVALS_CONTROL_KEY)
        // Approvals are the user's to change: Aiden Live never opens or picks them.
        .data(crate::ComposerLiveGuard("you"))
        .items_center()
        .min_h(32.0)
        .on_hover_change(|h: &mut H, inside, _tx| {
            let state = h.composer_mut();
            state.approvals_pointer_inside = inside;
            state.approvals_hover_suppressed = false;
            if !inside {
                // Sentinel position outside the control so re-entry opens immediately.
                state.approvals_last_pointer = Some([-1.0, -1.0]);
                if !state.approvals_focus_within && !state.approvals_menu_hovered {
                    state.approvals_menu_open = false;
                    state.approvals_highlighted = None;
                }
            }
        })
        .on_focus_within_change(|h: &mut H, inside, _tx| {
            let state = h.composer_mut();
            state.approvals_focus_within = inside;
            if !inside {
                state.approvals_menu_open = false;
                state.approvals_highlighted = None;
            }
        })
        .on_key(|h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape && h.composer().approvals_menu_open {
                let inside = h.composer().approvals_pointer_inside || h.composer().approvals_menu_hovered;
                close_approvals_menu(h, inside, tx);
                return true;
            }
            false
        })
        .child(trigger);

    if open {
        control = control.child(approvals_menu(host, &resolved, saving, snap, computer, m, p, t));
    }

    control
}

#[allow(clippy::too_many_arguments, reason = "the menu reads the chip's resolved state")]
fn approvals_menu<H: ComposerHost + 'static>(
    host: &H,
    resolved: &ApprovalsResolved,
    saving: bool,
    snap: &crate::ComposerSnapshot,
    computer: &str,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let mut panel = col()
        .key(APPROVALS_OPTIONS_KEY)
        .radius(aiden_theme::generated::RADII.popover)
        .fill(p.popover)
        .padding(4.0)
        .min_w(136.0)
        // `absolute bottom-full left-0`: flush on the control, so the pointer moves straight from
        // the chip into the menu.
        .anchored(APPROVALS_CONTROL_KEY.to_owned(), Side::Top, Align::Start, 0.0)
        .on_hover_change(|h: &mut H, inside, _tx| {
            let state = h.composer_mut();
            state.approvals_menu_hovered = inside;
            if inside {
                // The React menu is inside the control, so entering it never "left" the control.
                state.approvals_menu_open = true;
            }
            if !inside && !state.approvals_focus_within && !state.approvals_pointer_inside {
                state.approvals_menu_open = false;
                state.approvals_highlighted = None;
            }
        });

    if resolved.choices.is_empty() {
        let ws_id = resolved.workspace_id.clone();
        panel = panel.child(
            Button::<H>::new(APPROVALS_WORKSPACE_SETTINGS_KEY, "Workspace settings…")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::SLIDERS_HORIZONTAL)
                .on_press(move |h: &mut H, tx| {
                    close_approvals_menu(h, false, tx);
                    h.open_workspace_settings(&ws_id);
                })
                .build(p, t)
                .w_full()
                .justify_start(),
        );
    } else {
        let sending = host.composer().sending;
        let disabled = saving || snap.is_generating || sending || snap.workspace_blocked_reason.is_some();
        let choice_keys: Vec<String> = resolved.choices.iter().map(|c| option_key(*c)).collect();
        panel = panel.role("radiogroup").label("Approvals").aria_disabled(disabled);

        for (index, &choice) in resolved.choices.iter().enumerate() {
            let label = choice_label(choice, resolved.global_mode);
            let aria_label = if let Some(reason) = &snap.workspace_blocked_reason {
                format!("Approvals: {label}. {reason}.")
            } else if snap.is_generating || sending {
                format!("Approvals: {label}. Finish or stop the current response to change approvals.")
            } else {
                format!("Approvals: {label}")
            };
            let selected = choice == resolved.current_choice;
            let (glyph, glyph_color) = choice_icon(choice, p);
            let show_never_desc = choice == ApprovalChoice::Mode(ApprovalMode::Never) && !resolved.no_workspace;
            let never_desc =
                "Runs commands, changes files and uses Computer Use without asking. Your block rules and hooks apply.";

            let mut body = col().min_w(0.0).child(text(label).font(t.regular).color(p.text).truncate());
            if show_never_desc {
                body = body.child(text(never_desc).font(t.small).color(p.text2).w(176.0).wrap());
            }

            let mut item = row()
                .key(choice_keys[index].clone())
                .role("radio")
                .label(aria_label)
                .checked(selected)
                .focusable(true)
                .focus_default(p)
                .items_start()
                .gap(8.0)
                .min_h(32.0)
                .w_full()
                .px(12.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .fill(if selected { p.popover } else { aiden_ui::pal::CLEAR })
                .hover_fill(if selected { p.popover } else { p.list_hover })
                .focus_fill(if selected { p.popover } else { p.list_selection })
                .child(icon(glyph, 16.0).color(glyph_color).mt(2.0).a11y_hidden())
                .child(body);

            if show_never_desc {
                item = item.description(never_desc);
            }
            // `title`: each mode explains itself; Use Settings and Chat only have no tooltip.
            if let ApprovalChoice::Mode(mode) = choice {
                item = item.help(approval_mode_help(mode, computer));
            }
            if selected {
                item = shadows(item, p.elevation.control);
            }
            if disabled {
                item = item.aria_disabled(true);
            }

            let keys_for_nav = choice_keys.clone();
            let count = keys_for_nav.len();
            item = item
                .on_press_tx(move |h: &mut H, tx: &mut Tx| {
                    if disabled {
                        return;
                    }
                    let from_keyboard = tx.press_point().is_none();
                    apply_choice(h, choice, from_keyboard, tx);
                })
                .on_key(move |h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
                    if ev.key == Key::Escape {
                        let inside = h.composer().approvals_pointer_inside || h.composer().approvals_menu_hovered;
                        close_approvals_menu(h, inside, tx);
                        return true;
                    }
                    if disabled {
                        return false;
                    }
                    match &ev.key {
                        Key::Enter => {
                            apply_choice(h, choice, true, tx);
                            true
                        }
                        Key::Text(s) if s == " " => {
                            apply_choice(h, choice, true, tx);
                            true
                        }
                        Key::Down | Key::Right => {
                            let next = (index + 1) % count;
                            tx.focus(keys_for_nav[next].clone(), true);
                            true
                        }
                        Key::Up | Key::Left => {
                            let prev = (index + count - 1) % count;
                            tx.focus(keys_for_nav[prev].clone(), true);
                            true
                        }
                        Key::Home => {
                            tx.focus(keys_for_nav[0].clone(), true);
                            true
                        }
                        Key::End => {
                            tx.focus(keys_for_nav[count - 1].clone(), true);
                            true
                        }
                        _ => false,
                    }
                });
            panel = panel.child(item);
        }
    }

    popup_motion(shadows(panel, p.elevation.popover), PopupMotion::Popover(Side::Top), m)
}
