//! Settings → Devices & Bots → Bot computers (`renderer/components/settings/bot-computers-settings.tsx`).
//!
//! Manual-only per AGENTS.md Network/Privacy & Plan §10: nothing is downloaded or started until
//! the person explicitly chooses Set up, Update base, or Set up element control.

use aiden_bot_computers::shared::{
    BOT_COMPUTER_IDLE_STOP_CHOICES, BOT_COMPUTER_MAX_RUNNING_CHOICES, BotComputerBuildStep,
    BotComputerGuestPermissions, BotComputerSetupState, BotComputerUnsupportedReason, BotComputersRequirements,
    BotComputersSettingsPatch, BotComputersStatus, approximate_bot_computer_bytes, bot_computer_setup_busy,
    bot_computer_setup_percent, bot_computer_setup_summary, format_bot_computer_bytes,
};
use aiden_icons::lucide;
use aiden_theme::generated::{RADII, SETTINGS};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::progress;
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer, info_hint_content,
    info_hint_trigger,
};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::text::callout;
use aiden_ui::pal::Tone;
use rune::{El, LiveRegion, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::SettingsHost;
use crate::widgets::{field, field_with_hint, option_key, settings_group};

/// Element keys for the Bot computers settings page.
pub const PAGE_KEY: &str = "bot-computers-settings-page";
/// The screen-reader announcement of what setup is doing.
pub const ANNOUNCEMENT_KEY: &str = "bot-computers-announcement";
pub const SET_UP_KEY: &str = "bot-computers-set-up";
pub const CANCEL_KEY: &str = "bot-computers-cancel";
pub const UPDATE_BASE_KEY: &str = "bot-computers-update-base";
pub const ELEMENT_CONTROL_KEY: &str = "bot-computers-set-up-element-control";
pub const CHECK_PERMISSIONS_KEY: &str = "bot-computers-check-permissions";
pub const SKIP_PERMISSIONS_KEY: &str = "bot-computers-skip-permissions";
pub const PROGRESS_KEY: &str = "bot-computers-progress";
pub const BASE_SCREEN_KEY: &str = "bot-computers-base-screen";
pub const BASE_SCREEN_RETRY_KEY: &str = "bot-computers-base-screen-retry";
pub const STATUS_RETRY_KEY: &str = "bot-computers-status-retry";

/// State of the lent base computer screen during the permissions step
/// (`botComputers:baseViewerGrant`).
pub enum BotComputersBaseScreen {
    /// The host does not yet provide a live base-screen stream.
    Unavailable,
    /// The host is still asking for the base viewer grant.
    Connecting,
    /// The host granted a live viewer for the base computer (`hostId`, `deviceId`, optional live surface).
    Live { host_id: String, device_id: String, surface: Option<Box<El>> },
    /// Fetching the base viewer grant or connecting to the base screen failed.
    Error(String),
}
pub const RUNNING_LIMIT_HINT_KEY: &str = "bot-computers-running-limit-hint";
pub const MAX_RUNNING_SELECT_KEY: &str = "bot-computers-max-running";
pub const IDLE_STOP_SELECT_KEY: &str = "bot-computers-idle-stop";
pub const REMOVE_EVERYTHING_KEY: &str = "bot-computers-remove-everything";
pub const REMOVE_DIALOG_KEY: &str = "bot-computers-remove-dialog";
pub const REMOVE_CONFIRM_KEY: &str = "bot-computers-remove-dialog-confirm";
pub const REMOVE_CANCEL_KEY: &str = "bot-computers-remove-dialog-cancel";

/// The guided step's title: what the person allows, and for what.
pub const BOT_COMPUTER_PERMISSIONS_TITLE: &str = "Allow Accessibility and Screen Recording for cua-driver";

/// Memory as macOS states it: binary gigabytes ("8 GB").
pub fn bot_computer_memory_label(bytes: u64) -> String {
    let gb = ((bytes as f64) / (1024.0_f64.powi(3))).round().max(1.0) as u64;
    format!("{gb} GB")
}

/// What Set up downloads, from where and how much space it needs, before the person chooses it.
pub fn bot_computers_setup_disclosure(requirements: &BotComputersRequirements) -> String {
    format!(
        "Set up downloads macOS {} from Apple ({}) and builds a base computer of {}. It needs {} free while it works, and the download is deleted once the base is ready. Nothing is downloaded until you choose Set up.",
        requirements.base_version,
        approximate_bot_computer_bytes(requirements.download_bytes),
        approximate_bot_computer_bytes(requirements.base_disk_bytes),
        approximate_bot_computer_bytes(requirements.setup_free_bytes),
    )
}

fn idle_label(minutes: u32) -> String {
    if minutes == 60 { "1 hour".to_owned() } else { format!("{minutes} minutes") }
}

/// Local transient UI state for Settings → Devices & Bots → Bot computers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotComputersSettingsUi {
    /// Confirmation dialog for Remove everything.
    pub confirm_remove: DialogState,
    /// Whether the running-limit `InfoHint` popover is open.
    pub running_limit_hint_open: bool,
    /// Whether the max-running select menu is open.
    pub max_running_menu_open: bool,
    /// Whether the idle-stop select menu is open.
    pub idle_stop_menu_open: bool,
    /// Whether a destructive or setup action is currently in flight.
    pub acting: bool,
    /// Optional error when the base computer's lent screen could not be reached.
    pub base_screen_error: Option<String>,
    /// Fresh status read populated by `bot_computers_retry_status` after an error.
    pub retried_status: Option<Result<BotComputersStatus, String>>,
}

fn on_set_up(host: &mut dyn SettingsHost, tx: &mut Tx) {
    if host.settings_ui().bot_computers.acting {
        return;
    }
    host.settings_ui_mut().bot_computers.acting = true;
    let res = host.bot_computers_set_up();
    host.settings_ui_mut().bot_computers.acting = false;
    match res {
        Ok(()) => {
            tx.focus(CANCEL_KEY, true);
        }
        Err(err) => {
            host.toast_error(&err, None);
        }
    }
}

fn on_cancel(host: &mut dyn SettingsHost, tx: &mut Tx) {
    if let Err(err) = host.bot_computers_cancel_set_up() {
        host.toast_error(&err, None);
    } else {
        tx.focus(SET_UP_KEY, true);
    }
}

fn on_update_base(host: &mut dyn SettingsHost, tx: &mut Tx) {
    if host.settings_ui().bot_computers.acting {
        return;
    }
    host.settings_ui_mut().bot_computers.acting = true;
    let res = host.bot_computers_update_base();
    host.settings_ui_mut().bot_computers.acting = false;
    match res {
        Ok(()) => tx.focus(CANCEL_KEY, true),
        Err(err) => host.toast_error(&err, None),
    }
}

fn on_set_up_element_control(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    if host.settings_ui().bot_computers.acting {
        return;
    }
    host.settings_ui_mut().bot_computers.acting = true;
    let res = host.bot_computers_set_up_element_control();
    host.settings_ui_mut().bot_computers.acting = false;
    if let Err(err) = res {
        host.toast_error(&err, None);
    }
}

fn on_check_permissions(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    if let Err(err) = host.bot_computers_check_permissions() {
        host.toast_error(&err, None);
    }
}

fn on_skip_permissions(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    if let Err(err) = host.bot_computers_skip_permissions() {
        host.toast_error(&err, None);
    }
}

fn on_retry_base_screen(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    host.settings_ui_mut().bot_computers.base_screen_error = None;
    if let Err(err) = host.bot_computers_retry_base_screen() {
        host.settings_ui_mut().bot_computers.base_screen_error = Some(err);
    }
}

fn on_update_settings(host: &mut dyn SettingsHost, patch: BotComputersSettingsPatch) {
    {
        let ui = &mut host.settings_ui_mut().bot_computers;
        ui.max_running_menu_open = false;
        ui.idle_stop_menu_open = false;
    }
    if let Err(err) = host.bot_computers_update_settings(patch) {
        host.toast_error(&err, None);
    }
}

fn open_remove_dialog(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.bot_computers.confirm_remove.open(&mut ui.layers, Some(REMOVE_EVERYTHING_KEY));
}

fn close_remove_dialog(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.bot_computers.confirm_remove.close(&mut ui.layers);
}

fn confirm_remove_everything(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    {
        let ui = host.settings_ui_mut();
        ui.bot_computers.confirm_remove.close(&mut ui.layers);
        ui.bot_computers.acting = true;
    }
    let res = host.bot_computers_remove_everything();
    host.settings_ui_mut().bot_computers.acting = false;
    match res {
        Ok(()) => {
            host.toast_success("Every Bot computer and the macOS download are removed.", None);
        }
        Err(err) => {
            host.toast_error(&err, None);
        }
    }
}

fn permission_row(name: &str, allowed: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let glyph = if allowed { &lucide::CIRCLE_CHECK } else { &lucide::CIRCLE };
    let glyph_color = if allowed { p.status(Tone::Green).ink } else { p.text3 };
    let state_label = if allowed { "Allowed" } else { "Not yet" };
    row()
        .gap(6.0)
        .items_center()
        .child(icon(glyph, 16.0).color(glyph_color))
        .child(text(name).font(t.small).color(p.text))
        .child(text(state_label).font(t.small).color(if allowed { p.text2 } else { p.text3 }))
}

fn on_retry_status(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    host.bot_computers_retry_status();
}

fn permissions_section<H: SettingsHost + 'static>(
    host: &H,
    permissions: Option<BotComputerGuestPermissions>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let acting = host.settings_ui().bot_computers.acting;
    let screen_error = host.settings_ui().bot_computers.base_screen_error.clone();
    let base_screen = match (screen_error, host.bot_computers_base_screen(look)) {
        // A screen that connected wins over an earlier failure.
        (Some(err), BotComputersBaseScreen::Unavailable) | (_, BotComputersBaseScreen::Error(err)) => col()
            .key(BASE_SCREEN_KEY)
            .role("alert")
            .w_full()
            .padding(12.0)
            .gap(8.0)
            .radius(RADII.card)
            .fill(p.control)
            .child(text(format!("Couldn't reach the base computer's screen: {err}")).font(t.small).color(p.text2))
            .child(
                Button::new(BASE_SCREEN_RETRY_KEY, "Try again")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .icon(&lucide::REFRESH_CW)
                    .on_press(|host: &mut H, tx: &mut Tx| on_retry_base_screen(host, tx))
                    .build(p, t),
            ),
        (_, BotComputersBaseScreen::Live { host_id: _, device_id, surface }) => {
            let mut region = col()
                .key(BASE_SCREEN_KEY)
                .role("region")
                .label("Base computer screen")
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .radius(RADII.card)
                .fill(p.control);
            if let Some(el) = surface {
                region = region.child(*el);
            } else {
                region = region.child(
                    text(format!("Connecting to base computer ({device_id})…")).font(t.small).color(p.text2),
                );
            }
            region
        }
        (_, BotComputersBaseScreen::Connecting) => {
            col().key(BASE_SCREEN_KEY).w_full().padding(12.0).radius(RADII.card).fill(p.control).child(
                text("Connecting to the base computer…")
                    .role("status")
                    .label("Connecting to the base computer…")
                    .font(t.small)
                    .color(p.text3),
            )
        }
        (None, BotComputersBaseScreen::Unavailable) => col()
            .key(BASE_SCREEN_KEY)
            .w_full()
            .padding(12.0)
            .radius(RADII.card)
            .fill(p.control)
            .child(
                text("The base computer's screen can't be shown here yet. Choose Skip to finish with Bots that act on the screen only.")
                    .font(t.small)
                    .color(p.text2),
            ),
    };

    let perms = permissions.unwrap_or(BotComputerGuestPermissions { accessibility: false, screen_recording: false });
    let body = col().w_full().gap(10.0).child(base_screen).child(
        row()
            .w_full()
            .justify_between()
            .items_center()
            .flex_wrap()
            .gap(12.0)
            .child(
                row()
                    .gap(16.0)
                    .flex_wrap()
                    .child(permission_row("Accessibility", perms.accessibility, look))
                    .child(permission_row("Screen Recording", perms.screen_recording, look)),
            )
            .child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new(SKIP_PERMISSIONS_KEY, "Skip")
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .icon(&lucide::SKIP_FORWARD)
                            .disabled(acting)
                            .on_press(|host: &mut H, tx: &mut Tx| on_skip_permissions(host, tx))
                            .build(p, t),
                    )
                    .child(
                        Button::new(CHECK_PERMISSIONS_KEY, "Check again")
                            .size(Size::Small)
                            .variant(Variant::Filled)
                            .icon(&lucide::REFRESH_CW)
                            .disabled(acting)
                            .on_press(|host: &mut H, tx: &mut Tx| on_check_permissions(host, tx))
                            .build(p, t),
                    ),
            ),
    );

    field(
        "bot-computers-permissions-field",
        BOT_COMPUTER_PERMISSIONS_TITLE,
        Some(
            "In the base computer below, choose Open System Settings on each prompt (or go to Privacy & Security) and turn on cua-driver for both. Every Bot computer made from this base gets the same permissions.",
        ),
        body,
        FieldLayout::Vertical,
        look,
    )
}

fn select_button<H: SettingsHost + 'static>(
    key: &str,
    label: &str,
    value_label: &str,
    disabled: bool,
    on_toggle: impl Fn(&mut H, &mut Tx) + 'static,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    Button::new(key, value_label)
        .size(Size::Small)
        .variant(Variant::Filled)
        .trailing_icon(&lucide::CHEVRON_DOWN)
        .disabled(disabled)
        .on_press(on_toggle)
        .build(p, t)
        .label(format!("{label}: {value_label}"))
}

type SelectMenuItem<H> = (String, String, bool, Box<dyn Fn(&mut H)>);

fn select_menu_list<H: SettingsHost + 'static>(key: &str, items: Vec<SelectMenuItem<H>>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut list = col().key(key).role("listbox").mt(4.0).padding(4.0).gap(2.0).radius(RADII.menu).fill(p.control);
    for (id, label, selected, action) in items {
        let row_key = option_key(key, &id);
        let btn = el()
            .key(row_key)
            .role("option")
            .label(label.clone())
            .focusable(true)
            .px(10.0)
            .py(6.0)
            .radius(RADII.menu)
            .fill(if selected { p.control } else { aiden_ui::pal::CLEAR })
            .hover_fill(p.control)
            .child(text(label).font(t.small).color(p.text))
            .on_press(move |h: &mut H| action(h));
        list = list.child(btn);
    }
    list
}

fn render_status<H: SettingsHost + 'static>(host: &H, status: &BotComputersStatus, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().bot_computers;
    let setup = &status.setup;
    let unsupported = matches!(setup, BotComputerSetupState::Unsupported { .. });
    // With Set up off, what an earlier version left behind can still be used and removed.
    let set_up_off =
        matches!(setup, BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::SetUpOff });
    let show_running = !unsupported || (set_up_off && !status.computers.is_empty());
    let show_storage = !unsupported || (set_up_off && (status.disk_used_bytes > 0 || !status.computers.is_empty()));
    let busy = bot_computer_setup_busy(setup);
    let percent = bot_computer_setup_percent(setup);
    let summary = bot_computer_setup_summary(setup);
    let offer_set_up = matches!(setup, BotComputerSetupState::NotSetUp | BotComputerSetupState::Failed { .. });
    let has_anything =
        !matches!(setup, BotComputerSetupState::NotSetUp) || status.disk_used_bytes > 0 || !status.computers.is_empty();
    let memory = bot_computer_memory_label(status.requirements.memory_per_computer_bytes);
    let waiting_for_permissions =
        matches!(setup, BotComputerSetupState::BuildingBase { step: BotComputerBuildStep::Permissions, .. });
    let computer_count = status.computers.len();

    let mut description_lines = vec![summary.clone()];
    if offer_set_up {
        description_lines.push(bot_computers_setup_disclosure(&status.requirements));
    }
    if matches!(setup, BotComputerSetupState::Ready { .. }) {
        description_lines
            .push("Give a Bot its own computer from its profile. Each one starts as a copy of this base.".to_owned());
    }
    let base_description = description_lines.join(" ");

    let mut action_row = row().gap(8.0).flex_wrap();
    if offer_set_up {
        let is_failed = matches!(setup, BotComputerSetupState::Failed { .. });
        action_row = action_row.child(
            Button::new(SET_UP_KEY, if is_failed { "Try again" } else { "Set up" })
                .size(Size::Small)
                .variant(Variant::Accent)
                .icon(if is_failed { &lucide::ROTATE_CCW } else { &lucide::DOWNLOAD })
                .disabled(ui.acting)
                .on_press(|host: &mut H, tx: &mut Tx| on_set_up(host, tx))
                .build(p, t),
        );
    }
    if busy {
        action_row = action_row.child(
            Button::new(CANCEL_KEY, "Cancel")
                .size(Size::Small)
                .variant(Variant::Transparent)
                .icon(&lucide::X)
                .on_press(|host: &mut H, tx: &mut Tx| on_cancel(host, tx))
                .build(p, t),
        );
    }
    if let BotComputerSetupState::Ready { update_available: true, .. } = setup {
        action_row = action_row.child(
            Button::new(UPDATE_BASE_KEY, "Update base")
                .size(Size::Small)
                .variant(Variant::Accent)
                .icon(&lucide::DOWNLOAD)
                .disabled(ui.acting)
                .on_press(|host: &mut H, tx: &mut Tx| on_update_base(host, tx))
                .build(p, t),
        );
    }

    let mut setup_fields = vec![field(
        "bot-computers-base-field",
        "Base computer",
        Some(&base_description),
        action_row,
        FieldLayout::Trailing,
        look,
    )];

    if let BotComputerSetupState::BuildingBase { step: BotComputerBuildStep::Permissions, permissions } = setup {
        setup_fields.push(permissions_section(host, *permissions, look));
    }

    if busy && !waiting_for_permissions {
        // Only the download has a percentage; the other steps are named above.
        let bar = match percent {
            Some(pct) => progress(PROGRESS_KEY, "Downloading macOS", Some(f64::from(pct)), p),
            None => progress(PROGRESS_KEY, &summary, None, p),
        };
        setup_fields.push(el().key("bot-computers-progress-field").w_full().px(SETTINGS.row_inset).py(12.0).child(bar));
    }

    if let BotComputerSetupState::Ready { element_control: Some(enabled), element_control_note, .. } = setup {
        let desc = if *enabled {
            "On. Bots click apps' buttons and fields by name, as well as acting on the screen.".to_owned()
        } else {
            format!(
                "{} Set it up to let Bots click controls by name. Computers given before then get it after a Reset.",
                element_control_note.as_deref().unwrap_or("Off: Bots act on the screen only.")
            )
        };
        let control = if *enabled {
            text("On").font(t.small).color(p.text2)
        } else {
            Button::new(ELEMENT_CONTROL_KEY, "Set up element control")
                .size(Size::Small)
                .variant(Variant::Filled)
                .icon(&lucide::MOUSE_POINTER_CLICK)
                .disabled(ui.acting)
                .on_press(|host: &mut H, tx: &mut Tx| on_set_up_element_control(host, tx))
                .build(p, t)
        };
        setup_fields.push(field(
            "bot-computers-element-control-field",
            "Element control",
            Some(&desc),
            control,
            FieldLayout::Trailing,
            look,
        ));
    }

    // Announce what setup is doing; the bar carries the percentage.
    let announcement =
        if matches!(setup, BotComputerSetupState::Downloading { .. }) { "Downloading macOS" } else { summary.as_str() };
    let mut page_col = col().key(PAGE_KEY).w_full().gap(20.0).child(
        col()
            .w_full()
            .child(settings_group("bot-computers-setup-group", "Setup", None, setup_fields, look))
            // `sr-only`: one clipped point, so it is read out and never seen.
            .child(el().absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0).child(
                text(announcement.to_owned()).key(ANNOUNCEMENT_KEY).font(t.small).live_region(LiveRegion::Polite),
            )),
    );

    if show_running {
        let max_label = if status.settings.max_running == 1 {
            "1 computer".to_owned()
        } else {
            format!("{} computers", status.settings.max_running)
        };
        let mut max_control = col().items_end().child(select_button(
            MAX_RUNNING_SELECT_KEY,
            "Computers running at once",
            &max_label,
            ui.acting,
            |h: &mut H, _| {
                let ui = &mut h.settings_ui_mut().bot_computers;
                ui.max_running_menu_open = !ui.max_running_menu_open;
                ui.idle_stop_menu_open = false;
            },
            look,
        ));
        if ui.max_running_menu_open {
            let items = BOT_COMPUTER_MAX_RUNNING_CHOICES
                .iter()
                .map(|&choice| {
                    let lbl = if choice == 1 { "1 computer".to_owned() } else { format!("{choice} computers") };
                    let sel = status.settings.max_running == choice;
                    (
                        choice.to_string(),
                        lbl,
                        sel,
                        Box::new(move |h: &mut H| {
                            on_update_settings(
                                h,
                                BotComputersSettingsPatch { max_running: Some(choice), idle_stop_minutes: None },
                            );
                        }) as Box<dyn Fn(&mut H)>,
                    )
                })
                .collect();
            max_control = max_control.child(select_menu_list("bot-computers-max-running-menu", items, look));
        }

        let hint_trigger = info_hint_trigger(RUNNING_LIMIT_HINT_KEY, "running limit", ui.running_limit_hint_open, p)
            .on_press(|h: &mut H| {
                let open = &mut h.settings_ui_mut().bot_computers.running_limit_hint_open;
                *open = !*open;
            });

        let mut idle_control = col().items_end().child(select_button(
            IDLE_STOP_SELECT_KEY,
            "Stop when idle",
            &idle_label(status.settings.idle_stop_minutes),
            ui.acting,
            |h: &mut H, _| {
                let ui = &mut h.settings_ui_mut().bot_computers;
                ui.idle_stop_menu_open = !ui.idle_stop_menu_open;
                ui.max_running_menu_open = false;
            },
            look,
        ));
        if ui.idle_stop_menu_open {
            let items = BOT_COMPUTER_IDLE_STOP_CHOICES
                .iter()
                .map(|&mins| {
                    let sel = status.settings.idle_stop_minutes == mins;
                    (
                        mins.to_string(),
                        idle_label(mins),
                        sel,
                        Box::new(move |h: &mut H| {
                            on_update_settings(
                                h,
                                BotComputersSettingsPatch { max_running: None, idle_stop_minutes: Some(mins) },
                            );
                        }) as Box<dyn Fn(&mut H)>,
                    )
                })
                .collect();
            idle_control = idle_control.child(select_menu_list("bot-computers-idle-stop-menu", items, look));
        }

        let running_desc = format!("Each running computer uses about {memory} of memory.");
        let running_fields = vec![
            field_with_hint(
                "bot-computers-max-running-field",
                "Computers running at once",
                Some(&running_desc),
                Some(hint_trigger),
                max_control,
                FieldLayout::Trailing,
                look,
            ),
            field(
                "bot-computers-idle-stop-field",
                "Stop when idle",
                Some("An unused computer stops after this long, and starts again when its Bot needs it."),
                idle_control,
                FieldLayout::Trailing,
                look,
            ),
        ];
        page_col = page_col.child(settings_group("bot-computers-running-group", "Running", None, running_fields, look));
        if ui.running_limit_hint_open {
            page_col = page_col.child(info_hint_content(
                "bot-computers-running-limit-hint-tip",
                RUNNING_LIMIT_HINT_KEY,
                "At the limit, the computer used longest ago stops, or the next Bot waits its turn.",
                &look.m,
                p,
                t,
            ));
        }
    }

    if show_storage {
        let disk_desc = if computer_count == 0 {
            "The base computer and any download in progress.".to_owned()
        } else if computer_count == 1 {
            "The base computer and 1 Bot computer.".to_owned()
        } else {
            format!("The base computer and {computer_count} Bot computers.")
        };
        let disk_value = match status.free_disk_bytes {
            Some(free) => format!(
                "{} · {} free",
                format_bot_computer_bytes(status.disk_used_bytes),
                format_bot_computer_bytes(free)
            ),
            None => format_bot_computer_bytes(status.disk_used_bytes),
        };
        let storage_fields = vec![
            field(
                "bot-computers-disk-field",
                "Disk used",
                Some(&disk_desc),
                text(disk_value).font(t.small).color(p.text2),
                FieldLayout::Trailing,
                look,
            ),
            field(
                "bot-computers-remove-field",
                "Remove everything",
                Some(
                    "Stops and deletes every Bot computer, the base and the macOS download. Files in each Bot's Computer folder stay.",
                ),
                Button::new(REMOVE_EVERYTHING_KEY, "Remove everything")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .icon(&lucide::TRASH_2)
                    .disabled(!has_anything || busy || ui.acting)
                    .on_press(|host: &mut H, tx: &mut Tx| open_remove_dialog(host, tx))
                    .build(p, t),
                FieldLayout::Trailing,
                look,
            ),
        ];
        page_col = page_col.child(settings_group("bot-computers-storage-group", "Storage", None, storage_fields, look));
    }

    if ui.confirm_remove.open {
        let mut state = ui.confirm_remove.clone();
        state.busy = ui.acting;
        let footer = dialog_footer(
            DialogActions {
                key: REMOVE_DIALOG_KEY,
                cancel_label: Some("Cancel"),
                confirm_label: Some("Remove everything"),
                confirm_hidden: false,
                confirm_disabled: ui.acting,
                confirm_destructive: true,
                on_cancel: Box::new(|host: &mut H, tx: &mut Tx| close_remove_dialog(host, tx)),
                on_confirm: Box::new(|host: &mut H, tx: &mut Tx| confirm_remove_everything(host, tx)),
            },
            &state,
            p,
            t,
        );
        let dlg = dialog(
            DialogFrame {
                key: REMOVE_DIALOG_KEY,
                title: "Remove every Bot computer?",
                description: Some(if status.set_up_off {
                    "Aiden stops and deletes every Bot's computer, the base computer, the macOS download and the keys it uses to reach them. Files in each Bot's Computer folder stay. This version of Aiden can't set Bot computers up again."
                } else {
                    "Aiden stops and deletes every Bot's computer, the base computer, the macOS download and the keys it uses to reach them. Files in each Bot's Computer folder stay. To use Bot computers again, choose Set up and download macOS again."
                }),
                size: DialogSize::Default,
                layer: DialogLayer::Modal,
                viewport: (host.viewport_width(), 900.0),
            },
            &state,
            el(),
            Some(footer),
            |host: &mut H, tx: &mut Tx| close_remove_dialog(host, tx),
            &look.m,
            p,
            t,
        );
        page_col = page_col.child(dlg);
    }

    page_col
}

/// Render Settings → Computers & VMs → Bot computers.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    // Without the Bot computers capability, ask the host for NOTHING.
    if !host.bot_computers_supported() {
        return col().key(PAGE_KEY).w_full().child(settings_group(
            "bot-computers-unsupported-group",
            "",
            None,
            vec![field(
                "bot-computers-unsupported-field",
                "Not available on this computer",
                Some("Bot computers need a Mac with Apple silicon."),
                el(),
                FieldLayout::Trailing,
                look,
            )],
            look,
        ));
    }

    match host.bot_computers_status() {
        Some(Ok(status)) => render_status(host, &status, look),
        Some(Err(err)) => col()
            .key(PAGE_KEY)
            .w_full()
            .gap(12.0)
            .child(callout("Couldn't check Bot computers", Some(err), Some(Tone::Red), p, t))
            .child(
                row().child(
                    Button::new(STATUS_RETRY_KEY, "Try again")
                        .size(Size::Small)
                        .variant(Variant::Filled)
                        .icon(&lucide::REFRESH_CW)
                        .on_press(|host: &mut H, tx: &mut Tx| on_retry_status(host, tx))
                        .build(p, t),
                ),
            ),
        None => col()
            .key(PAGE_KEY)
            .w_full()
            .child(text("Checking Bot computers…").font(t.small).color(p.text3).live_region(LiveRegion::Polite)),
    }
}
