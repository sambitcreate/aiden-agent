//! Bot Profile → Computer section (`renderer/main/bots/bot-computer-section.tsx`),
//! wired directly to `aiden_bot_computers::shared` types and labels.

use aiden_bot_computers::shared::{
    BotComputerRunState, BotComputerSetupState, BotComputerStatus, BotComputerUnsupportedReason, BotComputersStatus,
    bot_computer_setup_summary, bot_computer_state_label,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::{Pal, Type};
use rune::{El, col, el, row, text};

/// Confirmation dialog currently open in `BotComputerSection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotComputerConfirm {
    Reset,
    Remove,
}

/// Actions emitted by `BotComputerSection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotComputerSectionAction {
    Give,
    Stop,
    OpenConfirm(BotComputerConfirm),
    CancelConfirm,
    ConfirmReset,
    ConfirmRemove,
    OpenSettings,
    RetryStatus,
}

/// State driving `BotComputerSection`.
#[derive(Debug, Clone)]
pub struct BotComputerSectionState {
    pub bot_id: String,
    pub bot_name: String,
    pub supported: bool,
    pub status: Option<BotComputersStatus>,
    pub status_error: bool,
    pub acting: bool,
    pub confirm: Option<BotComputerConfirm>,
}

/// Renders `BotComputerSection` (`bot-computer-section.tsx`).
/// Renders nothing when `!state.supported`, so unsupported platforms never issue Bot-computer IPC.
pub fn bot_computer_section<S: 'static>(
    state: &BotComputerSectionState,
    on_action: crate::ActionCallback<S, BotComputerSectionAction>,
    p: &Pal,
    t: &Type,
) -> El {
    if !state.supported {
        return el();
    }
    let owner = format!("{}'s computer", state.bot_name);
    let computer: Option<&BotComputerStatus> =
        state.status.as_ref().and_then(|s| s.computers.iter().find(|c| c.bot_id == state.bot_id));

    let row_el = match &state.status {
        None if state.status_error => {
            let cb = on_action.clone();
            field(
                "bot-computer-error",
                "Computer",
                Some(&format!("Aiden couldn't check {owner}.")),
                Button::new("bot-computer-retry", "Try again")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .on_press(move |s: &mut S, _tx| cb(s, BotComputerSectionAction::RetryStatus))
                    .build(p, t),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            )
        }
        None => el().key("bot-computer-loading").role("status").label(format!("Checking {owner}")),
        // With Set up off, a Bot keeps the computer it already has.
        Some(status)
            if matches!(status.setup, BotComputerSetupState::Unsupported { reason }
                if reason != BotComputerUnsupportedReason::SetUpOff || computer.is_none()) =>
        {
            field(
                "bot-computer-unsupported",
                "Computer",
                Some(&bot_computer_setup_summary(&status.setup)),
                el(),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            )
        }
        Some(status) if !matches!(status.setup, BotComputerSetupState::Ready { .. }) && computer.is_none() => {
            let desc = match &status.setup {
                BotComputerSetupState::NotSetUp | BotComputerSetupState::Failed { .. } => {
                    format!(
                        "Set up Bot computers in Settings to give {} its own macOS computer to work in.",
                        state.bot_name
                    )
                }
                other => format!("Bot computers are being set up. {}", bot_computer_setup_summary(other)),
            };
            let cb = on_action.clone();
            field(
                "bot-computer-not-ready",
                "Computer",
                Some(&desc),
                Button::new("bot-computer-open-settings", "Open Settings")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .on_press(move |s: &mut S, _tx| cb(s, BotComputerSectionAction::OpenSettings))
                    .build(p, t),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            )
        }
        Some(_) if computer.is_none() => {
            let desc = format!(
                "Give {} its own macOS computer, apart from yours. It starts when {} needs it and stops when idle.",
                state.bot_name, state.bot_name
            );
            let cb = on_action.clone();
            field(
                "bot-computer-give-row",
                "Computer",
                Some(&desc),
                Button::new("bot-computer-give", "Give a computer")
                    .size(Size::Small)
                    .variant(Variant::Accent)
                    .disabled(state.acting)
                    .on_press(move |s: &mut S, _tx| cb(s, BotComputerSectionAction::Give))
                    .build(p, t),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            )
        }
        Some(_) => {
            let Some(comp) = computer else {
                return col();
            };
            let running = matches!(
                comp.state,
                BotComputerRunState::Running | BotComputerRunState::Starting | BotComputerRunState::WaitingForSlot
            );
            let mut desc_lines = vec![bot_computer_state_label(comp.state, &state.bot_name)];
            if let Some(act) = &comp.activity
                && comp.state == BotComputerRunState::Running
                && !act.is_empty()
            {
                desc_lines.push(act.clone());
            }
            if comp.outdated {
                desc_lines.push(
                    "Made from an older base. Reset it to use the new one; resetting erases what's on it.".to_owned(),
                );
            }
            let desc = desc_lines.join("\n");
            let mut actions = row().items_center().gap(8.0);
            if running {
                let cb = on_action.clone();
                actions = actions.child(
                    Button::new("bot-computer-stop", "Stop")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .disabled(state.acting || comp.state == BotComputerRunState::Stopping)
                        .on_press(move |s: &mut S, _tx| cb(s, BotComputerSectionAction::Stop))
                        .build(p, t),
                );
            }
            let cb_reset = on_action.clone();
            actions = actions.child(
                Button::new("bot-computer-reset", "Reset")
                    .size(Size::Small)
                    .variant(if comp.state == BotComputerRunState::Stale || comp.outdated {
                        Variant::Filled
                    } else {
                        Variant::Transparent
                    })
                    .disabled(state.acting || comp.state == BotComputerRunState::Stopping)
                    .on_press(move |s: &mut S, _tx| {
                        cb_reset(s, BotComputerSectionAction::OpenConfirm(BotComputerConfirm::Reset))
                    })
                    .build(p, t),
            );
            let cb_remove = on_action.clone();
            actions = actions.child(
                Button::new("bot-computer-remove", "Remove")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .disabled(state.acting)
                    .on_press(move |s: &mut S, _tx| {
                        cb_remove(s, BotComputerSectionAction::OpenConfirm(BotComputerConfirm::Remove))
                    })
                    .build(p, t),
            );
            field(
                "bot-computer-active-row",
                "Computer",
                Some(&desc),
                actions,
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            )
        }
    };

    let mut root = col().key("bot-computer-section").gap(12.0).child(field_set(
        "bot-computer-fieldset",
        "Computer",
        None,
        vec![row_el],
        Chrome::Settings,
        p,
        t,
    ));

    if let Some(kind) = state.confirm {
        let (title, description, confirm_label, confirm_action) = match kind {
            BotComputerConfirm::Reset => (
                format!("Reset {owner}?"),
                format!(
                    "Aiden deletes everything on it and makes a fresh copy of the base. Files in {}'s Computer folder stay.",
                    state.bot_name
                ),
                "Reset computer",
                BotComputerSectionAction::ConfirmReset,
            ),
            BotComputerConfirm::Remove => (
                format!("Remove {owner}?"),
                format!(
                    "Aiden stops it and deletes it. Files in {}'s Computer folder stay, and you can give {} a new computer later.",
                    state.bot_name, state.bot_name
                ),
                "Remove computer",
                BotComputerSectionAction::ConfirmRemove,
            ),
        };
        let cb_cancel = on_action.clone();
        let cb_confirm = on_action;
        let dialog = col()
            .key("bot-computer-confirm-dialog")
            .role("alertdialog")
            .label(title.clone())
            .gap(8.0)
            .child(text(title).font(t.strong).color(p.text))
            .child(text(description).font(t.small).color(p.text2))
            .child(
                row()
                    .gap(8.0)
                    .justify_end()
                    .child(
                        Button::new("bot-computer-confirm-cancel", "Cancel")
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .on_press(move |s: &mut S, _tx| cb_cancel(s, BotComputerSectionAction::CancelConfirm))
                            .build(p, t),
                    )
                    .child(
                        Button::new("bot-computer-confirm-ok", confirm_label)
                            .size(Size::Small)
                            .variant(Variant::Destructive)
                            .disabled(state.acting)
                            .on_press(move |s: &mut S, _tx| cb_confirm(s, confirm_action.clone()))
                            .build(p, t),
                    ),
            );
        root = root.child(dialog);
    }

    root
}
