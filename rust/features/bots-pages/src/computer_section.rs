//! Bot Profile → Computer section (`renderer/main/bots/bot-computer-section.tsx`): put the Bot on
//! the shared Linux computer, another one, or a new one of its own; see what it is doing; and
//! stop, reset or remove it.
//!
//! [`BotComputerSectionState::apply`] turns an action into the work the host does, so every
//! question the person must answer first is asked here and not by each host.

use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_bot_computers::shared::{
    BOT_COMPUTER_SHARED_DEFAULT_NAME, BOT_COMPUTER_SHARED_ID, BotComputerAssignTarget, BotComputerRunState,
    BotComputerSetupState, BotComputerStatus, BotComputerVmStatus, BotComputersStatus, bot_computer_setup_summary,
    bot_computer_state_label,
};
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, DialogState, MenuEntry, MenuHandlers, MenuItem, alert_dialog,
    dialog_footer, menu,
};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set, field_with};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Tx, col, el, row};

use crate::ActionCallback;

pub const GIVE_KEY: &str = "bot-computer-give";
pub const PICKER_KEY: &str = "bot-computer-picker";
pub const STOP_KEY: &str = "bot-computer-stop";
pub const RESET_KEY: &str = "bot-computer-reset";
pub const REMOVE_KEY: &str = "bot-computer-remove";
pub const RETRY_KEY: &str = "bot-computer-retry";
pub const OPEN_SETTINGS_KEY: &str = "bot-computer-open-settings";
pub const CONFIRM_KEY: &str = "bot-computer-confirm";
pub const CONFIRM_OK_KEY: &str = "bot-computer-confirm-confirm";
pub const CONFIRM_CANCEL_KEY: &str = "bot-computer-confirm-cancel";

const CHOICE_OFF: &str = "__off__";
const CHOICE_NEW: &str = "__new__";

/// A move onto a computer other Bots already use, waiting for the person's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotComputerSwitch {
    /// Where the Bot goes.
    pub target: BotComputerAssignTarget,
    /// That computer's name.
    pub target_name: String,
    /// The Bots already on it.
    pub other_bot_names: Vec<String>,
    /// The Bot's own computer, which stays behind.
    pub leaving: Option<String>,
}

/// The question currently open in the section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotComputerConfirm {
    /// Stop a computer other Bots use too.
    Stop,
    /// Erase the computer and start it over.
    Reset,
    /// Delete the Bot's own computer, or leave a shared one.
    Remove,
    /// Join a computer other Bots use.
    Switch(BotComputerSwitch),
}

/// Actions emitted by the section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotComputerSectionAction {
    /// Give a computer.
    Give,
    /// Open or close the picker.
    TogglePicker,
    /// Highlight a row of the picker.
    HighlightPicker(Option<usize>),
    /// Choose a row of the picker.
    Pick(String),
    /// Stop.
    Stop,
    /// Reset.
    Reset,
    /// Remove.
    Remove,
    /// The open question's Cancel.
    CancelConfirm,
    /// The open question's answer.
    Confirm,
    /// Open Settings.
    OpenSettings,
    /// Try again.
    RetryStatus,
}

/// What the host does for the section. Every variant but the last two is one Bot-computer call,
/// after which the host reads the status again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotComputerWork {
    /// `botComputers:give`.
    Give,
    /// `botComputers:assignComputer`.
    Assign {
        /// Where the Bot goes.
        target: BotComputerAssignTarget,
        /// The Bot's own computer left behind, to say so when the move worked.
        leaving: Option<String>,
    },
    /// `botComputers:stop`.
    Stop,
    /// `botComputers:reset` with `force`: the dialog said who is using it.
    Reset,
    /// `botComputers:remove`.
    Remove,
    /// Open Settings → Bot computers.
    OpenSettings,
    /// Read the status again.
    Refresh,
}

/// What the host says after a Bot moved off its own computer.
pub fn left_behind_notice(computer_name: &str) -> String {
    format!("{computer_name} stays in Settings → Devices & Bots → Bot computers until you delete it there.")
}

/// State driving the section.
#[derive(Debug, Clone, Default)]
pub struct BotComputerSectionState {
    pub bot_id: String,
    pub bot_name: String,
    pub supported: bool,
    pub status: Option<BotComputersStatus>,
    pub status_error: bool,
    /// The host is still doing the last work.
    pub acting: bool,
    pub confirm: Option<BotComputerConfirm>,
    /// Every Bot's name by id, to say who else uses a computer.
    pub bot_names: BTreeMap<String, String>,
    pub picker_open: bool,
    pub picker_highlight: Option<usize>,
}

impl BotComputerSectionState {
    fn computer(&self) -> Option<&BotComputerStatus> {
        self.status.as_ref()?.computers.iter().find(|computer| computer.bot_id == self.bot_id)
    }

    fn vm(&self, id: &str) -> Option<&BotComputerVmStatus> {
        self.status.as_ref()?.vms.iter().find(|vm| vm.id == id)
    }

    fn shared_name(&self) -> &str {
        self.vm(BOT_COMPUTER_SHARED_ID).map_or(BOT_COMPUTER_SHARED_DEFAULT_NAME, |vm| vm.name.as_str())
    }

    /// The other Bots on computer `id`.
    fn others_on(&self, id: &str) -> Vec<String> {
        let assigned = self.vm(id).map_or(&[][..], |vm| &vm.assigned_bot_ids);
        let others = assigned.iter().filter(|bot| **bot != self.bot_id);
        others.map(|bot| self.bot_names.get(bot).cloned().unwrap_or_else(|| "another Bot".to_owned())).collect()
    }

    fn holder(&self, computer: &BotComputerStatus) -> Option<&str> {
        let holder = computer.active_bot_id.as_ref()?;
        self.bot_names.get(holder).map(String::as_str)
    }

    /// Another Bot has its turn on `computer` now.
    fn held_by_another(&self, computer: &BotComputerStatus) -> bool {
        computer.active_bot_id.as_ref().is_some_and(|holder| *holder != self.bot_id)
    }

    fn used_by_others(&self, computer: &BotComputerStatus) -> bool {
        computer.shared || !self.others_on(&computer.computer_id).is_empty()
    }

    /// How the section names the Bot's computer.
    fn owner(&self) -> String {
        match self.computer() {
            Some(computer) if computer.shared => computer.computer_name.clone(),
            _ => format!("{}'s computer", self.bot_name),
        }
    }

    fn work(&mut self, work: BotComputerWork) -> Option<BotComputerWork> {
        self.acting = true;
        Some(work)
    }

    /// Takes one action: opens or answers a question, or returns the work the host does next.
    pub fn apply(&mut self, action: BotComputerSectionAction) -> Option<BotComputerWork> {
        match action {
            BotComputerSectionAction::OpenSettings => return Some(BotComputerWork::OpenSettings),
            BotComputerSectionAction::RetryStatus => {
                self.status_error = false;
                return Some(BotComputerWork::Refresh);
            }
            BotComputerSectionAction::TogglePicker => {
                self.picker_open = !self.picker_open;
                self.picker_highlight = None;
                return None;
            }
            BotComputerSectionAction::HighlightPicker(highlight) => {
                self.picker_highlight = highlight;
                return None;
            }
            BotComputerSectionAction::CancelConfirm => {
                self.confirm = None;
                return None;
            }
            _ => {}
        }
        if self.acting {
            return None;
        }
        match action {
            BotComputerSectionAction::Give => self.work(BotComputerWork::Give),
            BotComputerSectionAction::Pick(value) => self.pick(&value),
            BotComputerSectionAction::Stop => {
                let asks = self.computer().is_some_and(|computer| {
                    self.held_by_another(computer) || !self.others_on(&computer.computer_id).is_empty()
                });
                if asks {
                    self.confirm = Some(BotComputerConfirm::Stop);
                    None
                } else {
                    self.work(BotComputerWork::Stop)
                }
            }
            BotComputerSectionAction::Reset => {
                self.confirm = Some(BotComputerConfirm::Reset);
                None
            }
            BotComputerSectionAction::Remove => {
                self.confirm = Some(BotComputerConfirm::Remove);
                None
            }
            BotComputerSectionAction::Confirm => match self.confirm.take()? {
                BotComputerConfirm::Stop => self.work(BotComputerWork::Stop),
                BotComputerConfirm::Reset => self.work(BotComputerWork::Reset),
                BotComputerConfirm::Remove => self.work(BotComputerWork::Remove),
                BotComputerConfirm::Switch(BotComputerSwitch { target, leaving, .. }) => {
                    self.work(BotComputerWork::Assign { target, leaving })
                }
            },
            _ => None,
        }
    }

    fn pick(&mut self, value: &str) -> Option<BotComputerWork> {
        self.picker_open = false;
        self.picker_highlight = None;
        let computer = self.computer();
        if value == CHOICE_OFF {
            if computer.is_some() {
                self.confirm = Some(BotComputerConfirm::Remove);
            }
            return None;
        }
        // Only a computer nobody else uses is left without a Bot.
        let leaving = computer
            .filter(|computer| !computer.shared && self.others_on(&computer.computer_id).is_empty())
            .map(|computer| computer.computer_name.clone());
        if value == CHOICE_NEW {
            return self.work(BotComputerWork::Assign { target: BotComputerAssignTarget::New { name: None }, leaving });
        }
        if computer.is_some_and(|computer| computer.computer_id == value) {
            return None;
        }
        let target = if value == BOT_COMPUTER_SHARED_ID {
            BotComputerAssignTarget::Shared
        } else {
            BotComputerAssignTarget::Existing { computer_id: value.to_owned() }
        };
        let other_bot_names = self.others_on(value);
        if other_bot_names.is_empty() {
            return self.work(BotComputerWork::Assign { target, leaving });
        }
        let target_name = self.vm(value).map_or_else(|| self.shared_name().to_owned(), |vm| vm.name.clone());
        self.confirm =
            Some(BotComputerConfirm::Switch(BotComputerSwitch { target, target_name, other_bot_names, leaving }));
        None
    }
}

/// Whose files a reset or a removal leaves alone: a computer made for one Bot mounts that Bot's
/// Computer folder; the others mount a folder of their own.
fn mounts_the_bots_folder(computer: &BotComputerStatus) -> bool {
    computer.computer_id.starts_with("aiden-bot-")
}

struct Question {
    title: String,
    description: String,
    confirm: &'static str,
    destructive: bool,
}

fn question(state: &BotComputerSectionState, confirm: &BotComputerConfirm) -> Question {
    let bot = &state.bot_name;
    let owner = state.owner();
    let computer = state.computer();
    let shared = computer.is_some_and(|computer| state.used_by_others(computer));
    let own_folder = computer.is_some_and(mounts_the_bots_folder);
    match confirm {
        BotComputerConfirm::Stop => {
            let name = computer.map_or(owner.as_str(), |computer| computer.computer_name.as_str());
            let others = computer.map(|computer| state.others_on(&computer.computer_id)).unwrap_or_default();
            let description = match computer.filter(|computer| state.held_by_another(computer)) {
                Some(computer) => format!(
                    "{} is currently using {name}. Stopping it interrupts active work for every Bot assigned to it.",
                    state.holder(computer).unwrap_or("Another Bot")
                ),
                None => format!(
                    "{} {} {name}. Stopping it turns off the computer for every Bot assigned to it.",
                    others.join(", "),
                    if others.len() == 1 { "also uses" } else { "also use" }
                ),
            };
            Question { title: format!("Stop {name}?"), description, confirm: "Stop computer", destructive: true }
        }
        BotComputerConfirm::Reset => {
            let in_use =
                computer.filter(|computer| computer.active_bot_id.is_some()).map_or_else(String::new, |computer| {
                    let holder = state.holder(computer).unwrap_or(bot);
                    format!("In use by {holder}. Resetting interrupts active work. ")
                });
            let what = if shared {
                format!(
                    "Aiden deletes everything on {owner} and clones a fresh copy of the base for every Bot using it. Files in the computer's shared and per-Bot folders stay."
                )
            } else if own_folder {
                format!(
                    "Aiden deletes everything on it and makes a fresh copy of the base. Files in {bot}'s Computer folder stay."
                )
            } else {
                "Aiden deletes everything on it and makes a fresh copy of the base. Files in this computer's mounted folder stay.".to_owned()
            };
            Question {
                title: format!("Reset {owner}?"),
                description: format!("{in_use}{what}"),
                confirm: "Reset computer",
                destructive: true,
            }
        }
        BotComputerConfirm::Remove => {
            let (title, description) = if shared {
                (
                    format!("Disconnect {bot} from {owner}?"),
                    format!(
                        "{bot} will stop using {owner}, while {owner} stays for other Bots. {bot}'s per-Bot folder on {owner} is removed (its own Computer folder stays)."
                    ),
                )
            } else if own_folder {
                (
                    format!("Remove {owner}?"),
                    format!(
                        "Aiden stops it and deletes it. Files in {bot}'s Computer folder stay, and you can give {bot} a new computer later."
                    ),
                )
            } else {
                (
                    format!("Remove {owner}?"),
                    format!(
                        "Aiden stops and deletes this virtual machine and its mounted workspace folder (~/Shared and ~/bots). Files in {bot}'s own Computer folder stay, and you can assign {bot} a new computer later."
                    ),
                )
            };
            Question { title, description, confirm: "Remove computer", destructive: true }
        }
        BotComputerConfirm::Switch(switch) => {
            let mut description = format!(
                "{} is already used by {}. Bots on the same computer share one Linux desktop, user (aiden-bot), and Chromium sign-ins, with separate working folders (~/bots/<dir>) beside ~/Shared.",
                switch.target_name,
                switch.other_bot_names.join(", ")
            );
            if let Some(leaving) = &switch.leaving {
                description.push_str(&format!(
                    " {leaving} will stay in Settings → Devices & Bots → Bot computers until you delete it there."
                ));
            }
            Question {
                title: format!("Use {} for {bot}?", switch.target_name),
                description,
                confirm: "Switch computer",
                destructive: false,
            }
        }
    }
}

/// The control that opened a question, for focus return.
fn opener(confirm: &BotComputerConfirm) -> &'static str {
    match confirm {
        BotComputerConfirm::Stop => STOP_KEY,
        BotComputerConfirm::Reset => RESET_KEY,
        BotComputerConfirm::Remove => REMOVE_KEY,
        BotComputerConfirm::Switch(_) => PICKER_KEY,
    }
}

/// The window the section draws in.
#[derive(Clone, Copy)]
pub struct BotComputerSectionView<'a> {
    pub viewport: (f32, f32),
    pub m: &'a Motion,
    pub p: &'a Pal,
    pub t: &'a Type,
}

fn button<S: 'static>(
    (key, label): (&str, &str),
    glyph: Option<&'static rune::Icon>,
    variant: Variant,
    disabled: bool,
    action: BotComputerSectionAction,
    on_action: &ActionCallback<S, BotComputerSectionAction>,
    view: BotComputerSectionView<'_>,
) -> El {
    let cb = Rc::clone(on_action);
    let mut button = Button::new(key, label).size(Size::Small).variant(variant).disabled(disabled);
    if let Some(glyph) = glyph {
        button = button.icon(glyph);
    }
    button.on_press(move |s: &mut S, _tx| cb(s, action.clone())).build(view.p, view.t)
}

fn picker<S: 'static>(
    state: &BotComputerSectionState,
    disabled: bool,
    on_action: &ActionCallback<S, BotComputerSectionAction>,
    view: BotComputerSectionView<'_>,
) -> El {
    let current = state.computer();
    let value = current.map_or(CHOICE_OFF, |computer| computer.computer_id.as_str());
    let mut choices = vec![(CHOICE_OFF, "Off".to_owned()), (BOT_COMPUTER_SHARED_ID, state.shared_name().to_owned())];
    let vms = state.status.iter().flat_map(|status| &status.vms);
    choices.extend(vms.filter(|vm| vm.id != BOT_COMPUTER_SHARED_ID).map(|vm| (vm.id.as_str(), vm.name.clone())));
    // The status can name the Bot's computer before it lists it.
    if let Some(computer) = current.filter(|_| !choices.iter().any(|(id, _)| *id == value)) {
        choices.push((value, computer.computer_name.clone()));
    }
    choices.push((CHOICE_NEW, "+ New computer".to_owned()));
    let shown = choices.iter().find(|(id, _)| *id == value).map(|(_, name)| name.clone()).unwrap_or_default();
    let open = state.picker_open && !disabled;
    let toggle = Rc::clone(on_action);
    let trigger = select_trigger(
        PICKER_KEY,
        "Linux computer",
        &shown,
        open,
        (SelectSize::Default, disabled),
        move |s: &mut S| toggle(s, BotComputerSectionAction::TogglePicker),
        view.p,
        view.t,
    );
    let mut control = row().min_w(0.0).child(trigger.max_w(192.0).min_w(0.0));
    if open {
        let entries: Vec<MenuEntry> = choices
            .iter()
            .map(|(id, name)| MenuEntry::Radio { item: MenuItem::new(id, name), checked: *id == value })
            .collect();
        let (pick, highlight, dismiss) = (Rc::clone(on_action), Rc::clone(on_action), Rc::clone(on_action));
        control = control.child(menu(
            "bot-computer-picker-menu",
            PICKER_KEY,
            &entries,
            state.picker_highlight,
            MenuHandlers {
                select: Rc::new(move |s: &mut S, id: &str, tx: &mut Tx| {
                    tx.return_focus(PICKER_KEY, tx.focus_visible());
                    pick(s, BotComputerSectionAction::Pick(id.to_owned()));
                }),
                highlight: Rc::new(move |s: &mut S, row| highlight(s, BotComputerSectionAction::HighlightPicker(row))),
                dismiss: Box::new(move |s: &mut S, _: &mut Tx| dismiss(s, BotComputerSectionAction::TogglePicker)),
            },
            view.m,
            view.p,
            view.t,
        ));
    }
    control
}

fn computer_row<S: 'static>(
    state: &BotComputerSectionState,
    computer: &BotComputerStatus,
    can_select: bool,
    on_action: &ActionCallback<S, BotComputerSectionAction>,
    view: BotComputerSectionView<'_>,
) -> El {
    let name = &computer.computer_name;
    let mut lines = vec![bot_computer_state_label(computer.state, &state.bot_name)];
    if let Some(position) = computer.queue_position {
        let holder = state.holder(computer).unwrap_or("another Bot");
        lines.push(format!("Waiting for {holder} on {name} (queue #{position})."));
    } else if state.held_by_another(computer) {
        lines.push(format!("{} is currently using {name}.", state.holder(computer).unwrap_or("Another Bot")));
    }
    let activity = computer.activity.as_ref().filter(|activity| !activity.is_empty());
    if let Some(activity) = activity.filter(|_| computer.state == BotComputerRunState::Running) {
        lines.push(activity.clone());
    }
    if state.used_by_others(computer) {
        lines.push(format!(
            "Bots on {name} share one Linux desktop, user (aiden-bot), and Chromium sign-ins, with separate working folders beside ~/Shared."
        ));
    } else if can_select {
        lines.push(
            "Switching to another computer keeps this VM in Settings → Devices & Bots → Bot computers until you delete it there.".to_owned(),
        );
    }
    if computer.outdated {
        lines.push("Made from an older base. Reset it to use the new one; resetting erases what's on it.".to_owned());
    }

    let acting = state.acting;
    let stopping = computer.state == BotComputerRunState::Stopping;
    let starting = computer.state == BotComputerRunState::Starting;
    let running =
        starting || matches!(computer.state, BotComputerRunState::Running | BotComputerRunState::WaitingForSlot);
    let wants_reset = computer.outdated || computer.state == BotComputerRunState::Stale;
    let mut actions = row().items_center().justify_end().flex_wrap().gap(8.0);
    if can_select {
        actions = actions.child(picker(state, acting || stopping, on_action, view));
    }
    if running {
        actions = actions.child(button(
            (STOP_KEY, "Stop"),
            Some(&lucide::SQUARE),
            Variant::Transparent,
            acting,
            BotComputerSectionAction::Stop,
            on_action,
            view,
        ));
    }
    let actions = actions
        .child(button(
            (RESET_KEY, "Reset"),
            Some(&lucide::ROTATE_CCW),
            if wants_reset { Variant::Filled } else { Variant::Transparent },
            acting || starting || stopping,
            BotComputerSectionAction::Reset,
            on_action,
            view,
        ))
        .child(button(
            (REMOVE_KEY, "Remove"),
            Some(&lucide::TRASH_2),
            Variant::Transparent,
            acting,
            BotComputerSectionAction::Remove,
            on_action,
            view,
        ));
    let color = if computer.shared { BadgeColor::Blue } else { BadgeColor::Gray };
    field_with(
        "bot-computer-active-row",
        "Computer",
        Some(badge(name.clone(), color, false, view.p, view.t)),
        Some(&lines.join("\n")),
        actions,
        FieldLayout::Vertical,
        Chrome::Settings,
        view.p,
        view.t,
    )
}

fn section_row<S: 'static>(
    state: &BotComputerSectionState,
    on_action: &ActionCallback<S, BotComputerSectionAction>,
    view: BotComputerSectionView<'_>,
) -> El {
    let bot = &state.bot_name;
    let plain = |key: &str, description: &str, control: El| {
        field(key, "Computer", Some(description), control, FieldLayout::Trailing, Chrome::Settings, view.p, view.t)
    };
    let Some(status) = &state.status else {
        if !state.status_error {
            return el().key("bot-computer-loading").role("status").label(format!("Checking {bot}'s computer"));
        }
        let retry = button(
            (RETRY_KEY, "Try again"),
            Some(&lucide::REFRESH_CW),
            Variant::Filled,
            false,
            BotComputerSectionAction::RetryStatus,
            on_action,
            view,
        );
        return plain("bot-computer-error", &format!("Aiden couldn't check {bot}'s computer."), retry);
    };
    let ready = matches!(status.setup, BotComputerSetupState::Ready { .. });
    if matches!(status.setup, BotComputerSetupState::Unsupported { .. }) {
        return plain("bot-computer-unsupported", &bot_computer_setup_summary(&status.setup), el());
    }
    if let Some(computer) = state.computer() {
        return computer_row(state, computer, ready, on_action, view);
    }
    if !ready {
        let description = match &status.setup {
            BotComputerSetupState::NotSetUp | BotComputerSetupState::Failed { .. } => {
                format!("Set up Bot computers in Settings to give {bot} a Linux computer to work in.")
            }
            setup => format!("Bot computers are being set up. {}", bot_computer_setup_summary(setup)),
        };
        let open = button(
            (OPEN_SETTINGS_KEY, "Open Settings"),
            None,
            Variant::Filled,
            false,
            BotComputerSectionAction::OpenSettings,
            on_action,
            view,
        );
        return plain("bot-computer-not-ready", &description, open);
    }
    let give = button(
        (GIVE_KEY, "Give a computer"),
        Some(&lucide::MONITOR),
        Variant::Accent,
        state.acting,
        BotComputerSectionAction::Give,
        on_action,
        view,
    );
    let actions = row()
        .items_center()
        .justify_end()
        .flex_wrap()
        .gap(8.0)
        .child(picker(state, state.acting, on_action, view))
        .child(give);
    field(
        "bot-computer-give-row",
        "Computer",
        Some(&format!(
            "Give {bot} a Linux computer, apart from yours. It starts when {bot} needs it and stops when idle."
        )),
        actions,
        FieldLayout::Vertical,
        Chrome::Settings,
        view.p,
        view.t,
    )
}

fn confirm_dialog<S: 'static>(
    state: &BotComputerSectionState,
    confirm: &BotComputerConfirm,
    on_action: &ActionCallback<S, BotComputerSectionAction>,
    view: BotComputerSectionView<'_>,
) -> El {
    let Question { title, description, confirm: confirm_label, destructive } = question(state, confirm);
    let opener = opener(confirm);
    let mut dialog = DialogState::new();
    dialog.open = true;
    dialog.opener = Some(opener.to_owned());
    let (cancel, accept, dismiss) = (Rc::clone(on_action), Rc::clone(on_action), Rc::clone(on_action));
    let footer = dialog_footer(
        DialogActions {
            key: CONFIRM_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some(confirm_label),
            confirm_hidden: false,
            confirm_disabled: state.acting,
            confirm_destructive: destructive,
            on_cancel: Box::new(move |s: &mut S, tx: &mut Tx| {
                cancel(s, BotComputerSectionAction::CancelConfirm);
                tx.return_focus(opener, tx.focus_visible());
            }),
            on_confirm: Box::new(move |s: &mut S, _: &mut Tx| accept(s, BotComputerSectionAction::Confirm)),
        },
        &dialog,
        view.p,
        view.t,
    );
    alert_dialog(
        AlertFrame {
            key: CONFIRM_KEY,
            title: &title,
            description: Some(&description),
            layer: DialogLayer::Modal,
            viewport: view.viewport,
        },
        &dialog,
        None,
        footer,
        move |s: &mut S, _: &mut Tx| dismiss(s, BotComputerSectionAction::CancelConfirm),
        view.m,
        view.p,
        view.t,
    )
}

/// Renders the section, or nothing when `!state.supported`, so an unsupported platform never
/// issues Bot-computer calls.
pub fn bot_computer_section<S: 'static>(
    state: &BotComputerSectionState,
    on_action: &ActionCallback<S, BotComputerSectionAction>,
    view: BotComputerSectionView<'_>,
) -> El {
    if !state.supported {
        return el();
    }
    let section = col().key("bot-computer-section").child(field_set(
        "bot-computer-fieldset",
        "Computer",
        None,
        vec![section_row(state, on_action, view)],
        Chrome::Settings,
        view.p,
        view.t,
    ));
    match &state.confirm {
        Some(confirm) => section.child(confirm_dialog(state, confirm, on_action, view)),
        None => section,
    }
}
