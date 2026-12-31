//! Settings → Devices & Bots → Bot computers (`renderer/components/settings/bot-computers-settings.tsx`):
//! the one place the Debian Linux base computer is set up, sized and removed, and where the
//! computers made from it are named, reset and deleted.
//!
//! Manual-only per AGENTS.md Network and privacy: nothing is downloaded or started until the
//! person chooses Set up or Update base, and the size and source are stated before that. Work that
//! takes a while (cloning, deleting) runs off the UI thread as a [`BotComputersChange`], which the
//! host answers through [`change_finished`].

use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_bot_computers::shared::{
    BOT_COMPUTER_IDLE_STOP_CHOICES, BotComputerDefaultMode, BotComputerKind, BotComputerRunState,
    BotComputerSetupState, BotComputerUnsupportedReason, BotComputerVmStatus, BotComputersRequirements,
    BotComputersSettingsPatch, BotComputersStatus, approximate_bot_computer_bytes, bot_computer_max_running_choices,
    bot_computer_setup_busy, bot_computer_setup_percent, bot_computer_setup_summary,
    bot_computers_migration_notice_text, format_bot_computer_bytes,
};
use aiden_icons::lucide;
use aiden_shared::js;
use aiden_theme::generated::SETTINGS;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::progress;
use aiden_ui::components::field::{Focus, SelectSize, input, select_trigger};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, INFO_HINTS, MenuEntry, MenuHandlers,
    MenuItem, SubmitOnEnter, alert_dialog, dialog_footer, dialog_footer_explained, dialog_submitting,
    info_hint_content, info_hint_trigger, menu,
};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::text::{BadgeColor, badge, callout};
use aiden_ui::layers::LayerStack;
use aiden_ui::pal::Tone;
use rune::{El, LiveRegion, TextEdit, Tx, col, el, row, text};

use crate::Look;
use crate::host::SettingsHost;
use crate::widgets::{field, field_with_hint, info_hint, settings_group};

/// Element keys for the Bot computers settings page.
pub const PAGE_KEY: &str = "bot-computers-settings-page";
/// The screen-reader announcement of what setup is doing.
pub const ANNOUNCEMENT_KEY: &str = "bot-computers-announcement";
pub const DISMISS_NOTICE_KEY: &str = "bot-computers-dismiss-notice";
pub const SET_UP_KEY: &str = "bot-computers-set-up";
pub const CANCEL_KEY: &str = "bot-computers-cancel";
pub const UPDATE_BASE_KEY: &str = "bot-computers-update-base";
pub const PROGRESS_KEY: &str = "bot-computers-progress";
/// The card that says how Bot computers run.
pub const RUNNING_KEY: &str = "bot-computers-running-group";
pub const STATUS_RETRY_KEY: &str = "bot-computers-status-retry";
pub const NEW_COMPUTER_KEY: &str = "bot-computers-new-computer";
pub const CREATE_DIALOG_KEY: &str = "bot-computers-create-dialog";
pub const CREATE_NAME_KEY: &str = "bot-computers-create-name";
pub const RENAME_DIALOG_KEY: &str = "bot-computers-rename-dialog";
pub const RENAME_NAME_KEY: &str = "bot-computers-rename-name";
pub const RESET_DIALOG_KEY: &str = "bot-computers-reset-dialog";
pub const DELETE_DIALOG_KEY: &str = "bot-computers-delete-dialog";
pub const RUNNING_LIMIT_HINT_KEY: &str = "bot-computers-running-limit-hint";
pub const DEFAULT_MODE_SELECT_KEY: &str = "bot-computers-default-mode";
pub const MAX_RUNNING_SELECT_KEY: &str = "bot-computers-max-running";
pub const IDLE_STOP_SELECT_KEY: &str = "bot-computers-idle-stop";
pub const REMOVE_EVERYTHING_KEY: &str = "bot-computers-remove-everything";
pub const REMOVE_DIALOG_KEY: &str = "bot-computers-remove-dialog";
pub const REMOVE_CONFIRM_KEY: &str = "bot-computers-remove-dialog-confirm";
pub const REMOVE_CANCEL_KEY: &str = "bot-computers-remove-dialog-cancel";

/// The longest computer name (`maxLength={64}`), in UTF-16 units.
const MAX_NAME_UNITS: usize = 64;
const DOWNLOAD_LABEL: &str = "Downloading Debian Linux";

/// The Rename button of a computer.
pub fn rename_key(computer_id: &str) -> String {
    format!("bot-computers-rename-{computer_id}")
}

/// The Reset button of a computer.
pub fn reset_key(computer_id: &str) -> String {
    format!("bot-computers-reset-{computer_id}")
}

/// The Delete button of a computer.
pub fn delete_key(computer_id: &str) -> String {
    format!("bot-computers-delete-{computer_id}")
}

/// Memory as macOS states it: binary gigabytes ("4 GB").
pub fn bot_computer_memory_label(bytes: u64) -> String {
    let gb = ((bytes as f64) / (1024.0_f64.powi(3))).round().max(1.0) as u64;
    format!("{gb} GB")
}

/// What Set up downloads, from where and how much space it needs, before the person chooses it.
pub fn bot_computers_setup_disclosure(requirements: &BotComputersRequirements) -> String {
    format!(
        "Set up downloads Debian {} ({}, plus desktop packages) and builds a base computer of {}. It needs {} free while it works, and the download is deleted once the base is ready. Nothing is downloaded until you choose Set up.",
        requirements.base_version,
        approximate_bot_computer_bytes(requirements.download_bytes),
        approximate_bot_computer_bytes(requirements.base_disk_bytes),
        approximate_bot_computer_bytes(requirements.setup_free_bytes),
    )
}

fn idle_label(minutes: u32) -> String {
    if minutes == 60 { "1 hour".to_owned() } else { format!("{minutes} minutes") }
}

fn running_label(count: u8) -> String {
    if count == 1 { "1 computer".to_owned() } else { format!("{count} computers") }
}

fn default_mode_label(mode: BotComputerDefaultMode) -> &'static str {
    match mode {
        BotComputerDefaultMode::Shared => "Shared computer",
        BotComputerDefaultMode::Dedicated => "New computer for each Bot",
    }
}

fn state_badge(state: BotComputerRunState) -> (&'static str, BadgeColor) {
    match state {
        BotComputerRunState::Running => ("Running", BadgeColor::Green),
        BotComputerRunState::Starting => ("Starting…", BadgeColor::Blue),
        BotComputerRunState::Stopping => ("Stopping…", BadgeColor::Blue),
        BotComputerRunState::WaitingForSlot => ("Waiting", BadgeColor::Blue),
        BotComputerRunState::Stale => ("Needs reset", BadgeColor::Red),
        BotComputerRunState::Stopped => ("Stopped", BadgeColor::Gray),
    }
}

/// One change the page asks of the host that can take a while. The host does it off the UI
/// thread, reads the status again, and then calls [`change_finished`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotComputersChange {
    /// `botComputers:dismissMigrationNotice`.
    DismissMigrationNotice,
    /// `botComputers:removeEverything`.
    RemoveEverything,
    /// `botComputers:createComputer`.
    Create {
        /// The name the person typed, if any.
        name: Option<String>,
    },
    /// `botComputers:renameComputer`.
    Rename {
        /// Which computer.
        id: String,
        /// Its new name.
        name: String,
    },
    /// `botComputers:resetComputer` with `force`: the dialog said who is using it.
    Reset {
        /// Which computer.
        id: String,
    },
    /// `botComputers:deleteComputer` with `force`: the dialog said who is using it.
    Delete {
        /// Which computer.
        id: String,
    },
}

/// A change the host is working on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Running {
    change: BotComputersChange,
    /// What to say if it fails without a reason.
    failure: String,
    /// Where focus goes when it succeeds, and when it fails.
    focus: Option<(String, String)>,
    /// The person was using the keyboard, so the returned focus draws its ring.
    ring: bool,
}

/// The computer a dialog is about: its id and its name when the dialog opened.
type Target = Option<(String, String)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenMenu {
    DefaultMode,
    MaxRunning,
    IdleStop,
}

/// Local transient UI state for Settings → Devices & Bots → Bot computers.
#[derive(Debug, Clone, Default)]
pub struct BotComputersSettingsUi {
    running: Option<Running>,
    confirm_remove: DialogState,
    create: DialogState,
    create_name: TextEdit,
    create_focused: bool,
    rename: DialogState,
    rename_target: Target,
    rename_name: TextEdit,
    rename_focused: bool,
    reset: DialogState,
    reset_target: Target,
    delete: DialogState,
    delete_target: Target,
    running_limit_hint_open: bool,
    open_menu: Option<OpenMenu>,
    highlight: Option<usize>,
    /// Fresh status read by `bot_computers_retry_status` after an error.
    pub retried_status: Option<Result<BotComputersStatus, String>>,
}

impl BotComputersSettingsUi {
    /// Whether the host is still working on a change; the page's other actions wait for it.
    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// Whether one of the page's dialogs is open.
    pub(crate) fn dialog_open(&self) -> bool {
        [&self.confirm_remove, &self.create, &self.rename, &self.reset, &self.delete].iter().any(|dialog| dialog.open)
    }

    pub(crate) fn close_dialogs(&mut self, layers: &mut LayerStack) {
        for dialog in [&mut self.confirm_remove, &mut self.create, &mut self.rename, &mut self.reset, &mut self.delete]
        {
            dialog.close(layers);
        }
        self.rename_target = None;
        self.reset_target = None;
        self.delete_target = None;
    }

    pub(crate) fn close_menus(&mut self) {
        self.open_menu = None;
        self.highlight = None;
        self.running_limit_hint_open = false;
    }

    fn doing(&self, wanted: impl Fn(&BotComputersChange) -> bool) -> bool {
        self.running.as_ref().is_some_and(|running| wanted(&running.change))
    }
}

fn ui(host: &dyn SettingsHost) -> &BotComputersSettingsUi {
    &host.settings_ui().bot_computers
}

fn ui_mut(host: &mut dyn SettingsHost) -> &mut BotComputersSettingsUi {
    &mut host.settings_ui_mut().bot_computers
}

/// Hands `change` to the host, unless it is still working on another one.
fn start(
    host: &mut dyn SettingsHost,
    change: BotComputersChange,
    failure: String,
    focus: Option<(String, String)>,
    tx: &Tx,
) {
    if ui(host).busy() {
        return;
    }
    let ring = tx.focus_visible();
    ui_mut(host).running = Some(Running { change: change.clone(), failure, focus, ring });
    host.bot_computers_change(change);
}

/// The host finished the change it was working on; its status already shows the result.
pub fn change_finished(host: &mut dyn SettingsHost, result: Result<(), String>, tx: &mut Tx) {
    let Some(Running { change, failure, focus, ring }) = ui_mut(host).running.take() else { return };
    if let Some((done, failed)) = focus {
        tx.focus(if result.is_ok() { done } else { failed }, ring);
    }
    if let Err(message) = result {
        host.toast_error(if message.is_empty() { &failure } else { &message }, None);
        // The name field was off while the host worked: it takes the keyboard back for another try.
        match change {
            BotComputersChange::Create { .. } if ui(host).create.open => tx.focus(CREATE_NAME_KEY, ring),
            BotComputersChange::Rename { .. } if ui(host).rename.open => tx.focus(RENAME_NAME_KEY, ring),
            _ => {}
        }
        return;
    }
    let settings = host.settings_ui_mut();
    let page = &mut settings.bot_computers;
    match change {
        BotComputersChange::Create { .. } => {
            page.create.close(&mut settings.layers);
            page.create_name = TextEdit::default();
            tx.focus(NEW_COMPUTER_KEY, ring);
        }
        BotComputersChange::Rename { id, .. } => {
            page.rename.close(&mut settings.layers);
            page.rename_target = None;
            tx.focus(rename_key(&id), ring);
        }
        BotComputersChange::RemoveEverything => {
            host.toast_success("Every Bot computer and the Linux download are removed.", None);
        }
        BotComputersChange::DismissMigrationNotice
        | BotComputersChange::Reset { .. }
        | BotComputersChange::Delete { .. } => {}
    }
}

fn live_vm(host: &dyn SettingsHost, id: &str) -> Option<(usize, Vec<BotComputerVmStatus>)> {
    let vms = host.bot_computers_status()?.ok()?.vms;
    let index = vms.iter().position(|vm| vm.id == id)?;
    Some((index, vms))
}

fn on_set_up(host: &mut dyn SettingsHost, tx: &mut Tx) {
    match host.bot_computers_set_up() {
        Ok(()) => tx.focus(CANCEL_KEY, true),
        Err(message) => host.toast_error(&message, None),
    }
}

fn on_cancel(host: &mut dyn SettingsHost, tx: &mut Tx) {
    match host.bot_computers_cancel_set_up() {
        Ok(()) => tx.focus(SET_UP_KEY, true),
        Err(message) => host.toast_error(&message, None),
    }
}

fn on_update_base(host: &mut dyn SettingsHost, tx: &mut Tx) {
    match host.bot_computers_update_base() {
        Ok(()) => tx.focus(CANCEL_KEY, true),
        Err(message) => host.toast_error(&message, None),
    }
}

fn on_dismiss_notice(host: &mut dyn SettingsHost, tx: &mut Tx) {
    start(host, BotComputersChange::DismissMigrationNotice, "Aiden couldn't dismiss this notice.".to_owned(), None, tx);
}

fn on_update_settings(host: &mut dyn SettingsHost, patch: BotComputersSettingsPatch) {
    if let Err(message) = host.bot_computers_update_settings(patch) {
        host.toast_error(&message, None);
    }
}

fn open_remove(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    settings.bot_computers.confirm_remove.open(&mut settings.layers, Some(REMOVE_EVERYTHING_KEY));
}

fn close_remove(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    settings.bot_computers.confirm_remove.close(&mut settings.layers);
}

fn confirm_remove(host: &mut dyn SettingsHost, tx: &mut Tx) {
    close_remove(host, tx);
    // The page empties back to Set up, so the button that opened the dialog may be off.
    let focus = Some((SET_UP_KEY.to_owned(), REMOVE_EVERYTHING_KEY.to_owned()));
    start(host, BotComputersChange::RemoveEverything, "Aiden couldn't remove the Bot computers.".to_owned(), focus, tx);
}

fn open_create(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    settings.bot_computers.create_name = TextEdit::default();
    settings.bot_computers.create.open(&mut settings.layers, Some(NEW_COMPUTER_KEY));
    tx.focus(CREATE_NAME_KEY, false);
}

fn close_create(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    settings.bot_computers.create.close(&mut settings.layers);
}

/// Whether a typed name fits, counted as the web field counts.
fn name_fits(name: &str) -> bool {
    name.encode_utf16().count() <= MAX_NAME_UNITS
}

fn confirm_create(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let name = js::trim(&ui(host).create_name.text).to_owned();
    if !name_fits(&name) {
        return;
    }
    let change = BotComputersChange::Create { name: (!name.is_empty()).then_some(name) };
    start(host, change, "Aiden couldn't create a new Linux computer.".to_owned(), None, tx);
}

fn open_rename(host: &mut dyn SettingsHost, id: &str, name: &str, tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    let page = &mut settings.bot_computers;
    page.rename_target = Some((id.to_owned(), name.to_owned()));
    page.rename_name = TextEdit::new(name);
    page.rename.open(&mut settings.layers, Some(&rename_key(id)));
    tx.focus(RENAME_NAME_KEY, false);
}

fn close_rename(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    settings.bot_computers.rename.close(&mut settings.layers);
    settings.bot_computers.rename_target = None;
}

fn confirm_rename(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let page = ui(host);
    let Some((id, _)) = page.rename_target.clone() else { return };
    let name = js::trim(&page.rename_name.text).to_owned();
    if name.is_empty() || !name_fits(&name) {
        return;
    }
    let Some((index, vms)) = live_vm(host, &id) else {
        close_rename(host, tx);
        return;
    };
    let failure = format!("Aiden couldn't rename {}.", vms[index].name);
    start(host, BotComputersChange::Rename { id, name }, failure, None, tx);
}

fn open_reset(host: &mut dyn SettingsHost, id: &str, name: &str) {
    let settings = host.settings_ui_mut();
    settings.bot_computers.reset_target = Some((id.to_owned(), name.to_owned()));
    settings.bot_computers.reset.open(&mut settings.layers, Some(&reset_key(id)));
}

fn close_reset(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    settings.bot_computers.reset.close(&mut settings.layers);
    settings.bot_computers.reset_target = None;
}

fn confirm_reset(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let target = ui(host).reset_target.clone();
    close_reset(host, tx);
    let Some((id, _)) = target else { return };
    let Some((index, vms)) = live_vm(host, &id) else { return };
    let failure = format!("Aiden couldn't reset {}.", vms[index].name);
    let row = rename_key(&id);
    start(host, BotComputersChange::Reset { id }, failure, Some((row.clone(), row)), tx);
}

fn open_delete(host: &mut dyn SettingsHost, id: &str, name: &str) {
    let settings = host.settings_ui_mut();
    settings.bot_computers.delete_target = Some((id.to_owned(), name.to_owned()));
    settings.bot_computers.delete.open(&mut settings.layers, Some(&delete_key(id)));
}

fn close_delete(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let settings = host.settings_ui_mut();
    settings.bot_computers.delete.close(&mut settings.layers);
    settings.bot_computers.delete_target = None;
}

fn confirm_delete(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let target = ui(host).delete_target.clone();
    close_delete(host, tx);
    let Some((id, _)) = target else { return };
    let Some((index, vms)) = live_vm(host, &id) else { return };
    // The row that takes the deleted one's place, or New computer when none is left.
    let next = vms.get(index + 1).or_else(|| index.checked_sub(1).and_then(|before| vms.get(before)));
    let done = next.map_or_else(|| NEW_COMPUTER_KEY.to_owned(), |vm| rename_key(&vm.id));
    let failure = format!("Aiden couldn't delete {}.", vms[index].name);
    let failed = rename_key(&id);
    start(host, BotComputersChange::Delete { id }, failure, Some((done, failed)), tx);
}

fn small<H: 'static>(key: impl Into<String>, label: &str, variant: Variant) -> Button<H> {
    Button::new(key, label).size(Size::Small).variant(variant)
}

/// A setting's select: its trigger and, while open, its menu.
struct Choice {
    which: OpenMenu,
    key: &'static str,
    label: &'static str,
    size: SelectSize,
    max_w: f32,
    /// Each option's label, whether it is the current one, and what choosing it saves.
    options: Vec<(String, bool, BotComputersSettingsPatch)>,
    /// The current value's label.
    shown: String,
}

fn select<H: SettingsHost + 'static>(host: &H, choice: Choice, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let page = ui(host);
    let Choice { which, key, label, size, max_w, options, shown } = choice;
    let open = page.open_menu == Some(which);
    let trigger = select_trigger(
        key,
        label,
        &shown,
        open,
        (size, false),
        move |h: &mut H| {
            let page = ui_mut(h);
            page.open_menu = (page.open_menu != Some(which)).then_some(which);
            page.highlight = None;
        },
        p,
        t,
    );
    let mut control = row().w_full().min_w(0.0).justify_end().child(trigger.w_full().min_w(0.0).max_w(max_w));
    if open {
        let entries: Vec<MenuEntry> = options
            .iter()
            .enumerate()
            .map(|(index, (label, checked, _))| MenuEntry::Radio {
                item: MenuItem::new(&index.to_string(), label),
                checked: *checked,
            })
            .collect();
        control = control.child(menu(
            &format!("{key}-menu"),
            key,
            &entries,
            page.highlight,
            MenuHandlers {
                select: Rc::new(move |h: &mut H, id: &str, tx: &mut Tx| {
                    let page = ui_mut(h);
                    page.open_menu = None;
                    page.highlight = None;
                    tx.return_focus(key, tx.focus_visible());
                    let picked = id.parse::<usize>().ok().and_then(|index| options.get(index));
                    if let Some((_, false, patch)) = picked {
                        on_update_settings(h, *patch);
                    }
                }),
                highlight: Rc::new(|h: &mut H, row| ui_mut(h).highlight = row),
                dismiss: Box::new(|h: &mut H, _: &mut Tx| ui_mut(h).open_menu = None),
            },
            &look.m,
            p,
            t,
        ));
    }
    control
}

fn migration_notice<H: SettingsHost + 'static>(freed_bytes: u64, busy: bool, look: &Look) -> El {
    let notice = field(
        "bot-computers-migration-field",
        "Switched to Linux",
        Some(&bot_computers_migration_notice_text(freed_bytes)),
        small(DISMISS_NOTICE_KEY, "Dismiss", Variant::Transparent)
            .icon(&lucide::X)
            .disabled(busy)
            .on_press(|h: &mut H, tx: &mut Tx| on_dismiss_notice(h, tx))
            .build(&look.p, &look.t),
        FieldLayout::Trailing,
        look,
    );
    let notice = notice.live_region(LiveRegion::Polite);
    settings_group("bot-computers-migration-group", "", None, vec![notice], look)
}

fn setup_group<H: SettingsHost + 'static>(host: &H, status: &BotComputersStatus, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let acting = ui(host).busy();
    let setup = &status.setup;
    let summary = bot_computer_setup_summary(setup);
    let failed = matches!(setup, BotComputerSetupState::Failed { .. });
    let offer_set_up = failed || matches!(setup, BotComputerSetupState::NotSetUp);
    let busy = bot_computer_setup_busy(setup);

    let mut description = summary.clone();
    if offer_set_up {
        description.push('\n');
        description.push_str(&bot_computers_setup_disclosure(&status.requirements));
    }
    if matches!(setup, BotComputerSetupState::Ready { .. }) {
        description.push_str(
            "\nAssign Bots to the shared computer or a dedicated Linux computer from their profile. Each computer starts as a copy of this base.",
        );
    }

    let mut actions = row().gap(8.0).flex_wrap().justify_end();
    if offer_set_up {
        actions = actions.child(
            small(SET_UP_KEY, if failed { "Try again" } else { "Set up" }, Variant::Accent)
                .icon(if failed { &lucide::ROTATE_CCW } else { &lucide::DOWNLOAD })
                .disabled(acting)
                .on_press(|h: &mut H, tx: &mut Tx| on_set_up(h, tx))
                .build(p, t),
        );
    }
    if busy {
        actions = actions.child(
            small(CANCEL_KEY, "Cancel", Variant::Transparent)
                .icon(&lucide::X)
                .on_press(|h: &mut H, tx: &mut Tx| on_cancel(h, tx))
                .build(p, t),
        );
    }
    if matches!(setup, BotComputerSetupState::Ready { update_available: true, .. }) {
        actions = actions.child(
            small(UPDATE_BASE_KEY, "Update base", Variant::Accent)
                .icon(&lucide::DOWNLOAD)
                .disabled(acting)
                .on_press(|h: &mut H, tx: &mut Tx| on_update_base(h, tx))
                .build(p, t),
        );
    }
    let mut rows = vec![field(
        "bot-computers-base-field",
        "Base computer",
        Some(&description),
        actions,
        FieldLayout::Trailing,
        look,
    )];
    if busy {
        // Only the download has a percentage; the other steps are named above.
        let bar = match bot_computer_setup_percent(setup) {
            Some(percent) => progress(PROGRESS_KEY, DOWNLOAD_LABEL, Some(f64::from(percent)), p),
            None => progress(PROGRESS_KEY, &summary, None, p),
        };
        rows.push(el().key("bot-computers-progress-field").w_full().px(SETTINGS.row_inset).py(12.0).child(bar));
    }
    // Announce what setup is doing; the bar carries the percentage.
    let announcement =
        if matches!(setup, BotComputerSetupState::Downloading { .. }) { DOWNLOAD_LABEL.to_owned() } else { summary };
    col()
        .w_full()
        .child(settings_group("bot-computers-setup-group", "Setup", None, rows, look))
        // `sr-only`: one clipped point, so it is read out and never seen.
        .child(
            el().absolute(0.0, 0.0)
                .w(1.0)
                .h(1.0)
                .clip_rounded(0.0)
                .child(text(announcement).key(ANNOUNCEMENT_KEY).font(t.small).live_region(LiveRegion::Polite)),
        )
}

/// Who a computer is for: names when all are known, or how many.
fn assigned_label(vm: &BotComputerVmStatus, names: &BTreeMap<String, String>) -> String {
    let assigned = vm.assigned_bot_ids.len();
    if assigned == 0 {
        return "Not assigned".to_owned();
    }
    let known: Vec<&str> = vm.assigned_bot_ids.iter().filter_map(|id| names.get(id)).map(String::as_str).collect();
    if known.len() == assigned {
        return if assigned <= 3 { known.join(", ") } else { format!("{} +{}", known[..2].join(", "), assigned - 2) };
    }
    if assigned == 1 { "1 Bot".to_owned() } else { format!("{assigned} Bots") }
}

fn holder_name<'a>(vm: &BotComputerVmStatus, names: &'a BTreeMap<String, String>) -> Option<&'a str> {
    vm.active_bot_id.as_ref().map(|id| names.get(id).map_or("a Bot", String::as_str))
}

fn computer_row<H: SettingsHost + 'static>(
    vm: &BotComputerVmStatus,
    names: &BTreeMap<String, String>,
    acting: bool,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut details = vec![assigned_label(vm, names)];
    if let Some(bytes) = vm.disk_used_bytes {
        details.push(format_bot_computer_bytes(bytes));
    }
    if let Some(holder) = holder_name(vm, names) {
        details.push(format!("In use by {holder}"));
        if !vm.queued_bot_ids.is_empty() {
            details.push(format!("{} waiting", vm.queued_bot_ids.len()));
        }
    }
    let (kind, kind_color) = match vm.kind {
        BotComputerKind::Shared => ("Shared", BadgeColor::Blue),
        BotComputerKind::Dedicated => ("Dedicated", BadgeColor::Gray),
    };
    let (state, state_color) = state_badge(vm.state);
    let mut badges = row()
        .items_center()
        .flex_wrap()
        .gap(6.0)
        .child(badge(kind, kind_color, false, p, t))
        .child(badge(state, state_color, false, p, t));
    if vm.outdated {
        badges = badges.child(badge("Outdated", BadgeColor::Warning, false, p, t));
    }

    let moving = matches!(vm.state, BotComputerRunState::Starting | BotComputerRunState::Stopping);
    let wants_reset = vm.outdated || vm.state == BotComputerRunState::Stale;
    let target = || (vm.id.clone(), vm.name.clone());
    let (rename, reset, delete) = (target(), target(), target());
    let actions = row()
        .gap(8.0)
        .flex_wrap()
        .justify_end()
        .child(
            small(rename_key(&vm.id), "Rename", Variant::Transparent)
                .aria_label(format!("Rename {}", vm.name))
                .icon(&lucide::PENCIL)
                .disabled(acting)
                .on_press(move |h: &mut H, tx: &mut Tx| open_rename(h, &rename.0, &rename.1, tx))
                .build(p, t),
        )
        .child(
            small(reset_key(&vm.id), "Reset", if wants_reset { Variant::Filled } else { Variant::Transparent })
                .aria_label(format!("Reset {}", vm.name))
                .icon(&lucide::ROTATE_CCW)
                .disabled(acting || moving)
                .on_press(move |h: &mut H, _: &mut Tx| open_reset(h, &reset.0, &reset.1))
                .build(p, t),
        )
        .child(
            small(delete_key(&vm.id), "Delete", Variant::Transparent)
                .aria_label(format!("Delete {}", vm.name))
                .icon(&lucide::TRASH_2)
                .disabled(acting || moving)
                .on_press(move |h: &mut H, _: &mut Tx| open_delete(h, &delete.0, &delete.1))
                .build(p, t),
        );
    field_with_hint(
        &format!("bot-computers-computer-{}", vm.id),
        &vm.name,
        Some(&details.join(" · ")),
        Some(badges),
        actions,
        FieldLayout::Trailing,
        look,
    )
}

fn computers_group<H: SettingsHost + 'static>(
    host: &H,
    status: &BotComputersStatus,
    names: &BTreeMap<String, String>,
    look: &Look,
) -> El {
    let acting = ui(host).busy();
    let ready = matches!(status.setup, BotComputerSetupState::Ready { .. });
    let new_computer = small(NEW_COMPUTER_KEY, "New computer", Variant::Transparent)
        .icon(&lucide::PLUS)
        .disabled(!ready || acting)
        .on_press(|h: &mut H, tx: &mut Tx| open_create(h, tx))
        .build(&look.p, &look.t);
    let rows = if status.vms.is_empty() {
        vec![field(
            "bot-computers-no-computers-field",
            "No computers yet",
            Some("Giving a Bot a computer clones the shared Linux computer automatically, or you can create one here."),
            el(),
            FieldLayout::Trailing,
            look,
        )]
    } else {
        status.vms.iter().map(|vm| computer_row::<H>(vm, names, acting, look)).collect()
    };
    // The action sits at the end of the title row.
    let action = row().grow(1.0).justify_end().child(new_computer);
    settings_group("bot-computers-computers-group", "Computers", Some(action), rows, look)
}

fn running_group<H: SettingsHost + 'static>(host: &H, status: &BotComputersStatus, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let settings = &status.settings;
    let limit = status.requirements.max_running_limit;
    let max_running = settings.max_running.min(limit);
    let mode_select = select(
        host,
        Choice {
            which: OpenMenu::DefaultMode,
            key: DEFAULT_MODE_SELECT_KEY,
            label: "Default for new Bots",
            size: SelectSize::Default,
            max_w: 224.0,
            options: [BotComputerDefaultMode::Shared, BotComputerDefaultMode::Dedicated]
                .into_iter()
                .map(|mode| {
                    let patch = BotComputersSettingsPatch { default_computer_mode: Some(mode), ..Default::default() };
                    (default_mode_label(mode).to_owned(), mode == settings.default_computer_mode, patch)
                })
                .collect(),
            shown: default_mode_label(settings.default_computer_mode).to_owned(),
        },
        look,
    );
    let max_select = select(
        host,
        Choice {
            which: OpenMenu::MaxRunning,
            key: MAX_RUNNING_SELECT_KEY,
            label: "Computers running at once",
            size: SelectSize::Small,
            max_w: 160.0,
            options: bot_computer_max_running_choices(limit)
                .iter()
                .map(|&count| {
                    let patch = BotComputersSettingsPatch { max_running: Some(count), ..Default::default() };
                    (running_label(count), count == max_running, patch)
                })
                .collect(),
            shown: running_label(max_running),
        },
        look,
    );
    let idle_select = select(
        host,
        Choice {
            which: OpenMenu::IdleStop,
            key: IDLE_STOP_SELECT_KEY,
            label: "Stop when idle",
            size: SelectSize::Small,
            max_w: 160.0,
            options: BOT_COMPUTER_IDLE_STOP_CHOICES
                .iter()
                .map(|&minutes| {
                    let patch = BotComputersSettingsPatch { idle_stop_minutes: Some(minutes), ..Default::default() };
                    (idle_label(minutes), minutes == settings.idle_stop_minutes, patch)
                })
                .collect(),
            shown: idle_label(settings.idle_stop_minutes),
        },
        look,
    );
    let hint_open = ui(host).running_limit_hint_open;
    let hint = info_hint_trigger(RUNNING_LIMIT_HINT_KEY, "running limit", hint_open, p).on_press(|h: &mut H| {
        let open = &mut ui_mut(h).running_limit_hint_open;
        *open = !*open;
    });
    let memory = bot_computer_memory_label(status.requirements.memory_per_computer_bytes);
    let rows = vec![
        field_with_hint(
            "bot-computers-default-mode-field",
            "Default for new Bots",
            Some("Shared Bots take turns on one Linux desktop with separate working folders."),
            Some(info_hint(
                host,
                "bot-computers-shared-hint",
                "shared Bot computers",
                "Shared computers use one Linux desktop, user (aiden-bot), and Chromium sign-ins, with separate ~/bots/<dir> folders beside ~/Shared.",
                look,
            )),
            mode_select,
            FieldLayout::Split,
            look,
        ),
        field_with_hint(
            "bot-computers-max-running-field",
            "Computers running at once",
            Some(&format!("Each running computer uses about {memory} of memory.")),
            Some(hint),
            max_select,
            FieldLayout::Split,
            look,
        ),
        field(
            "bot-computers-idle-stop-field",
            "Stop when idle",
            Some("An unused computer stops after this long, and starts again when its Bot needs it."),
            idle_select,
            FieldLayout::Split,
            look,
        ),
    ];
    let summary = format!(
        "{} · {} · Stop after {}",
        default_mode_label(settings.default_computer_mode),
        running_label(max_running),
        idle_label(settings.idle_stop_minutes),
    );
    let mut group =
        col().w_full().child(crate::folds::PageFold::BotComputersRunning.view(host, &summary, false, rows, look));
    if hint_open {
        group = group.portal(
            INFO_HINTS,
            info_hint_content(
                "bot-computers-running-limit-hint-tip",
                RUNNING_LIMIT_HINT_KEY,
                "At the limit, the computer used longest ago stops, or the next Bot waits its turn.",
                &look.m,
                p,
                t,
            ),
        );
    }
    group
}

fn set_up_off(status: &BotComputersStatus) -> bool {
    status.setup == BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::SetUpOff }
}

fn something_stored(status: &BotComputersStatus) -> bool {
    status.disk_used_bytes > 0 || !status.vms.is_empty() || !status.computers.is_empty()
}

fn storage_group<H: SettingsHost + 'static>(host: &H, status: &BotComputersStatus, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let has_anything =
        !matches!(status.setup, BotComputerSetupState::NotSetUp | BotComputerSetupState::Unsupported { .. })
            || something_stored(status);
    let count = if status.vms.is_empty() { status.computers.len() } else { status.vms.len() };
    let description = match count {
        0 => "The base computer and any download in progress.".to_owned(),
        1 => "The base computer and 1 Bot computer.".to_owned(),
        _ => format!("The base computer and {count} Bot computers."),
    };
    let mut used = format_bot_computer_bytes(status.disk_used_bytes);
    if let Some(free) = status.free_disk_bytes {
        used.push_str(&format!(" · {} free", format_bot_computer_bytes(free)));
    }
    let rows = vec![
        field(
            "bot-computers-disk-field",
            "Disk used",
            Some(&description),
            text(used).font(t.small).color(p.text2),
            FieldLayout::Trailing,
            look,
        ),
        field(
            "bot-computers-remove-field",
            "Remove everything",
            Some(
                "Stops and deletes every Bot computer, the base and the Linux download. Files in each Bot's Computer folder stay.",
            ),
            small(REMOVE_EVERYTHING_KEY, "Remove everything", Variant::Transparent)
                .icon(&lucide::TRASH_2)
                .disabled(!has_anything || bot_computer_setup_busy(&status.setup) || ui(host).busy())
                .on_press(|h: &mut H, tx: &mut Tx| open_remove(h, tx))
                .build(p, t),
            FieldLayout::Trailing,
            look,
        ),
    ];
    settings_group("bot-computers-storage-group", "Storage", None, rows, look)
}

type Press = fn(&mut dyn SettingsHost, &mut Tx);

/// Cancel leaves focus where it was before the dialog.
fn return_to(opener: Option<&str>, tx: &mut Tx) {
    if let Some(opener) = opener {
        tx.return_focus(opener, tx.focus_visible());
    }
}

/// A confirmation that names what it destroys.
struct Confirm<'a> {
    key: &'a str,
    title: &'a str,
    description: &'a str,
    confirm: &'a str,
    cancel: Press,
    accept: Press,
}

fn confirm_dialog<H: SettingsHost + 'static>(host: &H, state: &DialogState, ask: Confirm<'_>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let Confirm { key, title, description, confirm, cancel, accept } = ask;
    let opener = state.opener.clone();
    let footer = dialog_footer(
        DialogActions {
            key,
            cancel_label: Some("Cancel"),
            confirm_label: Some(confirm),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(move |h: &mut H, tx: &mut Tx| {
                cancel(h, tx);
                return_to(opener.as_deref(), tx);
            }),
            on_confirm: Box::new(move |h: &mut H, tx: &mut Tx| accept(h, tx)),
        },
        state,
        p,
        t,
    );
    alert_dialog(
        AlertFrame {
            key,
            title,
            description: Some(description),
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width(), host.settings_viewport_height()),
        },
        state,
        None,
        footer,
        move |h: &mut H, tx: &mut Tx| cancel(h, tx),
        &look.m,
        p,
        t,
    )
}

/// Create's and Rename's name field.
struct NameField<H> {
    key: &'static str,
    placeholder: &'static str,
    edit: fn(&mut H) -> &mut TextEdit,
    focus: Focus<H>,
}

/// A dialog that asks for a computer's name.
struct NameDialog<'a> {
    key: &'a str,
    title: &'a str,
    description: Option<&'a str>,
    confirm: &'a str,
    /// Why the name can't be saved yet; `None` while it can.
    blocked: Option<&'a str>,
    cancel: Press,
    accept: Press,
}

fn name_dialog<H: SettingsHost + 'static>(
    host: &H,
    state: &DialogState,
    ask: NameDialog<'_>,
    name: &TextEdit,
    entry: NameField<H>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let NameDialog { key, title, description, confirm, blocked, cancel, accept } = ask;
    let too_long = !name_fits(js::trim(&name.text));
    let too_long_reason = format!("Use {MAX_NAME_UNITS} characters or fewer.");
    let blocked = blocked.or(too_long.then_some(too_long_reason.as_str()));
    let body = col().w_full().child(input(
        entry.key,
        "Computer name",
        name,
        entry.edit,
        entry.placeholder,
        (too_long, state.busy),
        entry.focus,
        p,
        t,
    ));
    let opener = state.opener.clone();
    let footer = dialog_footer_explained(
        DialogActions {
            key,
            cancel_label: Some("Cancel"),
            confirm_label: Some(confirm),
            confirm_hidden: false,
            confirm_disabled: blocked.is_some(),
            confirm_destructive: false,
            on_cancel: Box::new(move |h: &mut H, tx: &mut Tx| {
                cancel(h, tx);
                return_to(opener.as_deref(), tx);
            }),
            on_confirm: Box::new(move |h: &mut H, tx: &mut Tx| accept(h, tx)),
        },
        blocked,
        state,
        p,
        t,
    );
    let submit = SubmitOnEnter::new(move |h: &mut H, tx: &mut Tx| accept(h, tx));
    dialog_submitting(
        (blocked.is_none() && !state.busy).then_some(submit),
        None,
        DialogFrame {
            key,
            title,
            description,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width(), host.settings_viewport_height()),
        },
        state,
        body,
        Some(footer),
        move |h: &mut H, tx: &mut Tx| cancel(h, tx),
        &look.m,
        p,
        t,
    )
}

fn busy_when(state: &DialogState, busy: bool) -> DialogState {
    let mut state = state.clone();
    state.busy = busy;
    state
}

/// The dialog's computer as it is now, or `None` when it is gone.
fn target_vm<'a>(status: &'a BotComputersStatus, target: &Target) -> Option<&'a BotComputerVmStatus> {
    let (id, _) = target.as_ref()?;
    status.vms.iter().find(|vm| vm.id == *id)
}

fn target_name<'a>(vm: Option<&'a BotComputerVmStatus>, target: &'a Target) -> &'a str {
    vm.map(|vm| vm.name.as_str()).or_else(|| target.as_ref().map(|(_, name)| name.as_str())).unwrap_or("computer")
}

fn reset_description(vm: Option<&BotComputerVmStatus>, name: &str, names: &BTreeMap<String, String>) -> String {
    let in_use = vm
        .and_then(|vm| holder_name(vm, names))
        .map_or_else(String::new, |holder| format!("In use by {holder}. Resetting interrupts active work. "));
    let assigned = vm.map_or(0, |vm| vm.assigned_bot_ids.len());
    let what = if assigned > 1 {
        format!(
            "Aiden deletes everything on {name} and clones a fresh copy of the base for all {assigned} assigned Bots."
        )
    } else {
        "Aiden deletes everything on this computer and makes a fresh copy of the base.".to_owned()
    };
    format!("{in_use}{what} Files in the computer's shared and per-Bot folders stay.")
}

fn delete_description(vm: Option<&BotComputerVmStatus>, name: &str, names: &BTreeMap<String, String>) -> String {
    let in_use = vm
        .and_then(|vm| holder_name(vm, names))
        .map_or_else(String::new, |holder| format!("In use by {holder}. Deleting interrupts active work. "));
    let bots = match vm.map_or(0, |vm| vm.assigned_bot_ids.len()) {
        0 => {
            return format!(
                "{in_use}Aiden stops and deletes this virtual machine and its shared workspace folder (each Bot's own Computer folder stays)."
            );
        }
        1 => "1 Bot is".to_owned(),
        count => format!("{count} Bots are"),
    };
    format!(
        "{in_use}{bots} currently assigned to {name}. Deleting stops and removes the virtual machine and its shared workspace folder, and unassigns those Bots (each Bot's own Computer folder stays)."
    )
}

fn dialogs<H: SettingsHost + 'static>(
    host: &H,
    status: &BotComputersStatus,
    names: &BTreeMap<String, String>,
    look: &Look,
) -> Vec<El> {
    let page = ui(host);
    let mut open = Vec::new();
    if page.confirm_remove.open {
        // There is no way back while Set up is off, so say so.
        let description = if set_up_off(status) {
            "Deletes all Bot computers, the base computer, Linux download, and keys. Bot Computer folders stay. This version of Aiden can't set up new ones yet."
        } else {
            "Deletes all Bot computers, the base computer, Linux download, and keys. Bot Computer folders stay; Set up redownloads."
        };
        let ask = Confirm {
            key: REMOVE_DIALOG_KEY,
            title: "Remove every Bot computer?",
            description,
            confirm: "Remove everything",
            cancel: close_remove,
            accept: confirm_remove,
        };
        open.push(confirm_dialog(host, &page.confirm_remove, ask, look));
    }
    if page.create.open {
        let state = busy_when(&page.create, page.doing(|change| matches!(change, BotComputersChange::Create { .. })));
        let ask = NameDialog {
            key: CREATE_DIALOG_KEY,
            title: "New computer",
            description: Some("Creates a fresh Debian Linux computer cloned from the base."),
            confirm: "Create computer",
            blocked: None,
            cancel: close_create,
            accept: confirm_create,
        };
        let input = NameField {
            key: CREATE_NAME_KEY,
            placeholder: "Optional name (e.g. Research Linux)",
            edit: |h: &mut H| &mut ui_mut(h).create_name,
            focus: Focus { focused: page.create_focused, set: |h: &mut H, focused| ui_mut(h).create_focused = focused },
        };
        open.push(name_dialog(host, &state, ask, &page.create_name, input, look));
    }
    if page.rename.open {
        let state = busy_when(&page.rename, page.doing(|change| matches!(change, BotComputersChange::Rename { .. })));
        let vm = target_vm(status, &page.rename_target);
        let title = format!("Rename {}", target_name(vm, &page.rename_target));
        let ask = NameDialog {
            key: RENAME_DIALOG_KEY,
            title: &title,
            description: None,
            confirm: "Save name",
            blocked: js::trim(&page.rename_name.text).is_empty().then_some("Enter a name to save."),
            cancel: close_rename,
            accept: confirm_rename,
        };
        let input = NameField {
            key: RENAME_NAME_KEY,
            placeholder: "",
            edit: |h: &mut H| &mut ui_mut(h).rename_name,
            focus: Focus { focused: page.rename_focused, set: |h: &mut H, focused| ui_mut(h).rename_focused = focused },
        };
        open.push(name_dialog(host, &state, ask, &page.rename_name, input, look));
    }
    // Reset and Delete read the live status, so a Bot that joined after the dialog opened shows.
    if page.reset.open {
        let vm = target_vm(status, &page.reset_target);
        let name = target_name(vm, &page.reset_target);
        let ask = Confirm {
            key: RESET_DIALOG_KEY,
            title: &format!("Reset {name}?"),
            description: &reset_description(vm, name, names),
            confirm: "Reset computer",
            cancel: close_reset,
            accept: confirm_reset,
        };
        open.push(confirm_dialog(host, &page.reset, ask, look));
    }
    if page.delete.open {
        let vm = target_vm(status, &page.delete_target);
        let name = target_name(vm, &page.delete_target);
        let ask = Confirm {
            key: DELETE_DIALOG_KEY,
            title: &format!("Delete {name}?"),
            description: &delete_description(vm, name, names),
            confirm: "Delete computer",
            cancel: close_delete,
            accept: confirm_delete,
        };
        open.push(confirm_dialog(host, &page.delete, ask, look));
    }
    open
}

/// The Bots' names, asked for only when a computer has Bots.
fn bots_names<H: SettingsHost>(host: &H, status: &BotComputersStatus) -> BTreeMap<String, String> {
    let supported = !matches!(status.setup, BotComputerSetupState::Unsupported { .. });
    let names_wanted = supported
        && status
            .vms
            .iter()
            .any(|vm| !vm.assigned_bot_ids.is_empty() || vm.active_bot_id.is_some() || !vm.queued_bot_ids.is_empty());
    if names_wanted { host.bot_computers_bot_names() } else { BTreeMap::new() }
}

fn render_status<H: SettingsHost + 'static>(host: &H, status: &BotComputersStatus, look: &Look) -> El {
    let supported = !matches!(status.setup, BotComputerSetupState::Unsupported { .. });
    let ready = matches!(status.setup, BotComputerSetupState::Ready { .. });
    let names = bots_names(host, status);
    let mut page = col().key(PAGE_KEY).w_full();
    if let Some(notice) = &status.migration_notice {
        page = page.child(migration_notice::<H>(notice.freed_bytes, ui(host).busy(), look));
    }
    page = page.child(setup_group(host, status, look));
    if supported && (ready || !status.vms.is_empty()) {
        page = page.child(computers_group(host, status, &names, look));
    }
    if supported {
        page = page.child(running_group(host, status, look));
    }
    // What an earlier Aiden set up can still be removed while Set up is off.
    if supported || (set_up_off(status) && something_stored(status)) {
        page = page.child(storage_group(host, status, look));
    }
    page
}

/// The page with its dialogs in it, for a window that has no Settings shell.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    body(host, look).children(overlays(host, look))
}

/// The page's dialogs. The Settings shell mounts them at its root, so they centre in the window
/// and not in the scrolled content column.
pub fn overlays<H: SettingsHost + 'static>(host: &H, look: &Look) -> Vec<El> {
    let page = ui(host);
    let any = [&page.confirm_remove, &page.create, &page.rename, &page.reset, &page.delete].iter().any(|d| d.open);
    if !any || !host.bot_computers_supported() {
        return Vec::new();
    }
    let Some(Ok(status)) = host.bot_computers_status() else { return Vec::new() };
    let names = bots_names(host, &status);
    dialogs(host, &status, &names, look)
}

/// Render Settings → Devices & Bots → Bot computers.
pub fn body<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    // Without the Bot computers capability, ask the host for nothing.
    if !host.bot_computers_supported() {
        let row = field(
            "bot-computers-unsupported-field",
            "Not available on this computer",
            Some("Bot computers need a Mac with Apple silicon."),
            el(),
            FieldLayout::Trailing,
            look,
        );
        return col().key(PAGE_KEY).w_full().child(settings_group(
            "bot-computers-unsupported-group",
            "",
            None,
            vec![row],
            look,
        ));
    }
    match host.bot_computers_status() {
        Some(Ok(status)) => render_status(host, &status, look),
        Some(Err(message)) => col()
            .key(PAGE_KEY)
            .w_full()
            .gap(12.0)
            .child(callout("Couldn't check Bot computers", Some(message), Some(Tone::Red), p, t))
            .child(
                row().child(
                    small(STATUS_RETRY_KEY, "Try again", Variant::Filled)
                        .icon(&lucide::REFRESH_CW)
                        .on_press(|h: &mut H, _: &mut Tx| h.bot_computers_retry_status())
                        .build(p, t),
                ),
            ),
        None => col()
            .key(PAGE_KEY)
            .w_full()
            .child(text("Checking Bot computers…").font(t.small).color(p.text3).live_region(LiveRegion::Polite)),
    }
}
