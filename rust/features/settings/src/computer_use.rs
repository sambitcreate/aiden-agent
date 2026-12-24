//! Settings → Devices & Bots → Computer Use (`renderer/components/settings/computer-use-settings.tsx`).

use aiden_computer_use::accessibility::{
    ComputerUseRefreshEvent, ComputerUseRefreshState, reduce_computer_use_refresh_state,
};
use aiden_computer_use::platform::{ComputerUseState, ComputerUseStatus};
use aiden_icons::lucide;
use aiden_json::json;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer, info_hint_content,
    info_hint_trigger,
};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::text::{BadgeColor, badge, callout};
use aiden_ui::pal::Tone;
use rune::{El, LiveRegion, Tx, col, icon, row, text};

use crate::Look;
use crate::host::SettingsHost;
use crate::save_banner::{SaveOptions, save_banner, save_patch};
use crate::widgets::{field, settings_group};

const SAVE_SCOPE: &str = "computer-use";

/// Element keys for the Computer Use settings page.
pub const PAGE_KEY: &str = "computer-use-settings-page";
pub const GROUP_KEY: &str = "computer-use-desktop-control";
pub const ENABLE_SWITCH_KEY: &str = "computer-use-enable-switch";
pub const STATUS_CALLOUT_KEY: &str = "computer-use-status-callout";
pub const REFRESH_KEY: &str = "computer-use-refresh";
pub const REQUEST_PERMISSIONS_KEY: &str = "computer-use-request-permissions";
pub const ALWAYS_ALLOW_SWITCH_KEY: &str = "computer-use-always-allow-switch";
pub const RESET_GRANTS_KEY: &str = "computer-use-reset-grants";
pub const FORM_FILL_REMOVE_KEY: &str = "computer-use-form-fill-remove";
pub const ENABLE_DIALOG_KEY: &str = "computer-use-enable-dialog";
pub const ENABLE_CONFIRM_KEY: &str = "computer-use-enable-dialog-confirm";
pub const ENABLE_CANCEL_KEY: &str = "computer-use-enable-dialog-cancel";
pub const PRIVACY_HINT_KEY: &str = "computer-use-privacy-hint";

/// Local UI state for the Computer Use settings page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComputerUseSettingsUi {
    /// Confirmation dialog state when enabling the beta switch.
    pub enable_dialog: DialogState,
    /// Error from the last enable/disable attempt, shown inside the confirmation dialog.
    pub enable_error: Option<String>,
    /// Whether an enable/disable call is in flight.
    pub saving: bool,
    /// Whether a permission request call is in flight.
    pub requesting: bool,
    /// Whether a reset-grants call is in flight.
    pub resetting: bool,
    /// Whether removing the Form Fill model is in flight.
    pub removing_form_fill: bool,
    /// Manual readiness refresh state (reusing `aiden-computer-use`'s reducer).
    pub refresh: ComputerUseRefreshState,
    /// Whether the privacy `InfoHint` popover is open.
    pub privacy_hint_open: bool,
}

fn open_enable_dialog(host: &mut dyn SettingsHost) {
    let ui = host.settings_ui_mut();
    ui.computer_use.enable_error = None;
    ui.computer_use.enable_dialog.open(&mut ui.layers, Some(ENABLE_SWITCH_KEY));
}

fn close_enable_dialog(host: &mut dyn SettingsHost, _tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.computer_use.enable_dialog.close(&mut ui.layers);
}

fn toggle_computer_use(host: &mut dyn SettingsHost, enabled: bool) {
    if host.settings_ui().computer_use.saving {
        return;
    }
    host.settings_ui_mut().computer_use.saving = true;
    host.settings_ui_mut().computer_use.enable_error = None;
    let result = host.computer_use_set_enabled(enabled);
    host.settings_ui_mut().computer_use.saving = false;
    match result {
        Ok(next) => {
            let ui = host.settings_ui_mut();
            ui.computer_use.refresh =
                reduce_computer_use_refresh_state(&ui.computer_use.refresh, ComputerUseRefreshEvent::Succeeded);
            ui.computer_use.enable_dialog.close(&mut ui.layers);
            if enabled && !matches!(next.state, ComputerUseState::Ready | ComputerUseState::PermissionRequired) {
                host.toast_error(&next.detail, None);
            }
        }
        Err(err) => {
            let message = if err.trim().is_empty() { "Couldn't update Computer Use.".to_owned() } else { err };
            host.settings_ui_mut().computer_use.enable_error = Some(message.clone());
            host.toast_error(&message, None);
        }
    }
}

fn refresh_computer_use(host: &mut dyn SettingsHost) {
    if host.settings_ui().computer_use.refresh.refreshing {
        return;
    }
    {
        let cu = &mut host.settings_ui_mut().computer_use;
        cu.refresh = reduce_computer_use_refresh_state(&cu.refresh, ComputerUseRefreshEvent::Start);
    }
    match host.computer_use_refresh_status() {
        Ok(_) => {
            let cu = &mut host.settings_ui_mut().computer_use;
            cu.refresh = reduce_computer_use_refresh_state(&cu.refresh, ComputerUseRefreshEvent::Succeeded);
        }
        Err(err) => {
            let message = if err.trim().is_empty() { "Couldn't check Computer Use.".to_owned() } else { err };
            let cu = &mut host.settings_ui_mut().computer_use;
            cu.refresh = reduce_computer_use_refresh_state(
                &cu.refresh,
                ComputerUseRefreshEvent::Failed { error: message.clone() },
            );
            host.toast_error(&message, None);
        }
    }
}

fn request_mac_permissions(host: &mut dyn SettingsHost) {
    if host.settings_ui().computer_use.requesting {
        return;
    }
    host.settings_ui_mut().computer_use.requesting = true;
    let result = host.computer_use_request_permissions();
    host.settings_ui_mut().computer_use.requesting = false;
    match result {
        Ok(next) => {
            let cu = &mut host.settings_ui_mut().computer_use;
            cu.refresh = reduce_computer_use_refresh_state(&cu.refresh, ComputerUseRefreshEvent::Succeeded);
            if !next.ready {
                host.toast(&next.detail, None);
            }
        }
        Err(err) => {
            let message = if err.trim().is_empty() { "Couldn't request access.".to_owned() } else { err };
            host.toast_error(&message, None);
        }
    }
}

fn set_always_allow(host: &mut dyn SettingsHost, next: bool) {
    let patch = json!({ "computerUseAlwaysAllow": next });
    let _ = save_patch(
        host,
        SAVE_SCOPE,
        patch,
        "Couldn’t change Always allow Computer Use.",
        SaveOptions::non_optimistic(),
    );
}

fn reset_chat_grants(host: &mut dyn SettingsHost) {
    if host.settings_ui().computer_use.resetting {
        return;
    }
    host.settings_ui_mut().computer_use.resetting = true;
    let result = host.computer_use_reset_chat_grants();
    host.settings_ui_mut().computer_use.resetting = false;
    match result {
        Ok(cleared) => {
            host.toast_success(
                &format!(
                    "Reset Computer Use permissions for {cleared} {}.",
                    if cleared == 1 { "chat" } else { "chats" }
                ),
                None,
            );
        }
        Err(err) => {
            let message = if err.trim().is_empty() { "Couldn’t reset chat permissions.".to_owned() } else { err };
            host.toast_error(&message, None);
        }
    }
}

fn remove_form_fill_model(host: &mut dyn SettingsHost) {
    if host.settings_ui().computer_use.removing_form_fill {
        return;
    }
    host.settings_ui_mut().computer_use.removing_form_fill = true;
    let result = host.form_fill_remove_model();
    host.settings_ui_mut().computer_use.removing_form_fill = false;
    if let Err(err) = result {
        let message = if err.trim().is_empty() { "Couldn't remove the model.".to_owned() } else { err };
        host.toast_error(&message, None);
    }
}

struct StatusPresentation {
    label: &'static str,
    glyph: &'static rune::Icon,
    ink_kind: StatusInk,
}

#[derive(Clone, Copy)]
enum StatusInk {
    Green,
    Warning,
    Red,
    Tertiary,
}

fn status_presentation(status: Option<&ComputerUseStatus>, failed: bool, refreshing: bool) -> StatusPresentation {
    if refreshing {
        return StatusPresentation {
            label: "Checking…", glyph: &lucide::LOADER_CIRCLE, ink_kind: StatusInk::Tertiary
        };
    }
    if failed {
        return StatusPresentation { label: "Check failed", glyph: &lucide::TRIANGLE_ALERT, ink_kind: StatusInk::Red };
    }
    let Some(s) = status else {
        return StatusPresentation {
            label: "Checking…", glyph: &lucide::LOADER_CIRCLE, ink_kind: StatusInk::Tertiary
        };
    };
    match s.state {
        ComputerUseState::Ready => {
            StatusPresentation { label: "Ready", glyph: &lucide::CIRCLE_CHECK, ink_kind: StatusInk::Green }
        }
        ComputerUseState::PermissionRequired => StatusPresentation {
            label: "Permission needed",
            glyph: &lucide::SHIELD_ALERT,
            ink_kind: StatusInk::Warning,
        },
        ComputerUseState::Disabled => {
            StatusPresentation { label: "Off", glyph: &lucide::SHIELD_ALERT, ink_kind: StatusInk::Tertiary }
        }
        ComputerUseState::Unsupported
        | ComputerUseState::ProductionBuildRequired
        | ComputerUseState::Incompatible
        | ComputerUseState::Unavailable
        | ComputerUseState::Error => {
            StatusPresentation { label: "Unavailable", glyph: &lucide::TRIANGLE_ALERT, ink_kind: StatusInk::Red }
        }
    }
}

/// Settings → Devices & Bots → Computer Use page.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let cu_ui = &host.settings_ui().computer_use;
    let settings = host.app_settings();
    let status_res = host.computer_use_status();
    let (status, status_query_error) = match &status_res {
        Some(Ok(s)) => (Some(s), false),
        Some(Err(_)) => (None, true),
        None => (None, false),
    };
    let persisted_enabled = status.map_or_else(
        || {
            settings
                .is_some_and(|s| s.extra.get("computerUseEnabled").and_then(aiden_json::Value::as_bool) == Some(true))
        },
        |s| s.enabled,
    );
    let enabled = persisted_enabled;
    let always_allow = settings
        .is_some_and(|s| s.extra.get("computerUseAlwaysAllow").and_then(aiden_json::Value::as_bool) == Some(true));
    let settings_loading = settings.is_none();
    let refreshing = cu_ui.refresh.refreshing;
    let refresh_error = cu_ui.refresh.error.as_deref();
    let status_failed = status_query_error || refresh_error.is_some();

    let pres = status_presentation(status, status_failed, refreshing);
    let icon_color = match pres.ink_kind {
        StatusInk::Green => p.status(Tone::Green).ink,
        StatusInk::Warning => p.status(Tone::Warning).ink,
        StatusInk::Red => p.status(Tone::Red).ink,
        StatusInk::Tertiary => p.text3,
    };

    // Row 1: Enable Computer Use beta switch
    let mut enable_switch = switch(
        ENABLE_SWITCH_KEY,
        "Enable Computer Use beta",
        enabled,
        move |s: &mut H| {
            if enabled {
                toggle_computer_use(s, false);
            } else {
                open_enable_dialog(s);
            }
        },
        p,
    );
    if cu_ui.saving || settings_loading {
        enable_switch = enable_switch.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    let mut enable_control = row().items_center().justify_end().child(enable_switch);
    if cu_ui.saving {
        enable_control = enable_control.child(text("Saving…").role("status").font(t.small).color(p.text2).ml(8.0));
    }
    let enable_row = field(
        "computer-use-enable-field",
        "Enable Computer Use",
        Some("Let Aiden see your screen and help with apps. Aiden asks once in each chat before it starts."),
        enable_control,
        FieldLayout::Trailing,
        look,
    );

    // Row 2: Allow access on your Mac status Callout
    let detail_text = if let Some(err) = refresh_error {
        err.to_owned()
    } else if status_query_error {
        "Aiden couldn’t check the signed Computer Use helper. Try again.".to_owned()
    } else if let Some(s) = status {
        s.detail.clone()
    } else {
        "Checking the signed Computer Use helper…".to_owned()
    };

    let mut top_row = row().w_full().items_start().justify_between().gap(12.0).child(
        row()
            .grow(1.0)
            .min_w(0.0)
            .items_start()
            .gap(10.0)
            .child(icon(pres.glyph, 16.0).color(icon_color).mt(2.0).a11y_hidden())
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .child(text(pres.label).key("computer-use-status-label").font(t.small_strong).color(p.text))
                    .child(text(detail_text).key("computer-use-status-detail").font(t.small).color(p.text2).wrap()),
            ),
    );
    if enabled || status_query_error {
        top_row = top_row.child(
            Button::<H>::new(REFRESH_KEY, "Check Computer Use again")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::REFRESH_CW)
                .icon_only()
                .disabled(refreshing || cu_ui.requesting || cu_ui.saving)
                .on_press(|s: &mut H, _| refresh_computer_use(s))
                .build(p, t)
                .help("Check again"),
        );
    }

    let mut status_box = col()
        .key(STATUS_CALLOUT_KEY)
        .w_full()
        .radius(RADII.card)
        .fill(p.well)
        .padding(12.0)
        .gap(12.0)
        .live_region(LiveRegion::Polite)
        .child(top_row);
    if status_failed {
        status_box = status_box.role("alert");
    }
    if status.is_some_and(|s| s.can_request_permissions) {
        let req_label = if cu_ui.requesting { "Requesting…" } else { "Open Mac permissions" };
        let req_icon = if cu_ui.requesting { &lucide::LOADER_CIRCLE } else { &lucide::SHIELD_ALERT };
        status_box = status_box.child(
            row().w_full().justify_end().child(
                Button::<H>::new(REQUEST_PERMISSIONS_KEY, req_label)
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .icon(req_icon)
                    .disabled(cu_ui.requesting)
                    .on_press(|s: &mut H, _| request_mac_permissions(s))
                    .build(p, t),
            ),
        );
    }

    let access_row = field(
        "computer-use-access-field",
        "Allow access on your Mac",
        Some("macOS will ask you to allow Aiden Computer Use to see the screen and interact with apps."),
        status_box,
        FieldLayout::Vertical,
        look,
    );

    let mut rows = vec![enable_row, access_row];

    // Rows 3 & 4: Always allow + Reset chat permissions (only when enabled)
    if enabled {
        let mut aa_switch = switch(
            ALWAYS_ALLOW_SWITCH_KEY,
            "Always allow Computer Use in every chat",
            always_allow,
            move |s: &mut H| set_always_allow(s, !always_allow),
            p,
        );
        if settings_loading {
            aa_switch = aa_switch.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
        }
        rows.push(field(
            "computer-use-always-allow-field",
            "Always allow in every chat",
            Some("Skip the once-per-chat permission prompt. Aiden can then use your computer in any chat without asking."),
            aa_switch,
            FieldLayout::Trailing,
            look,
        ));

        let reset_label = if cu_ui.resetting { "Resetting…" } else { "Reset" };
        rows.push(field(
            "computer-use-reset-grants-field",
            "Reset chat permissions",
            Some("In Ask and Auto, every chat asks again before Aiden uses your computer, and Always allow turns off. Never ask still goes ahead."),
            Button::<H>::new(RESET_GRANTS_KEY, reset_label)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(cu_ui.resetting)
                .on_press(|s: &mut H, _| reset_chat_grants(s))
                .build(p, t),
            FieldLayout::Trailing,
            look,
        ));
    }

    // Row 5: Form Fill Specialist (only when a model is downloaded on disk)
    if let Some(ff_state) = host.form_fill_model_state()
        && ff_state != "not-downloaded"
    {
        let remove_label = if cu_ui.removing_form_fill { "Removing…" } else { "Remove model" };
        rows.push(field(
            "computer-use-form-fill-field",
            "Form fill specialist",
            Some("Unavailable until Computer Use can keep each fill bound to the document you approved. Existing downloaded model files can be removed."),
            Button::<H>::new(FORM_FILL_REMOVE_KEY, remove_label)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(cu_ui.removing_form_fill)
                .on_press(|s: &mut H, _| remove_form_fill_model(s))
                .build(p, t),
            FieldLayout::Trailing,
            look,
        ));
    }

    let group =
        settings_group(GROUP_KEY, "Desktop control", Some(badge("Beta", BadgeColor::Blue, false, p, t)), rows, look);

    let hint_trigger = info_hint_trigger(PRIVACY_HINT_KEY, "how Computer Use behaves", cu_ui.privacy_hint_open, p)
        .on_press(|s: &mut H| {
            let ui = &mut s.settings_ui_mut().computer_use;
            ui.privacy_hint_open = !ui.privacy_hint_open;
        });

    let footer = row()
        .w_full()
        .px(16.0)
        .mt(4.0)
        .gap(6.0)
        .items_start()
        .child(
            text("In an allowed chat, your selected model may receive screenshots, window details and accessibility text, and Aiden can click and type without asking again. Aiden doesn’t save that content; your provider’s data policy applies.")
                .font(t.small)
                .color(p.text2)
                .max_w(736.0)
                .wrap()
                .min_w(0.0)
                .shrink(),
        )
        .child(hint_trigger);

    let mut page = col()
        .key(PAGE_KEY)
        .w_full()
        .gap(16.0)
        .children(save_banner::<H>(host, SAVE_SCOPE, 0.0, look))
        .child(group)
        .child(footer);
    if cu_ui.privacy_hint_open {
        page = page.child(info_hint_content(
            "computer-use-privacy-hint-tip",
            PRIVACY_HINT_KEY,
            "Aiden asks once in each chat unless you turn on Always allow.",
            &look.m,
            p,
            t,
        ));
    }
    page
}

/// Modal overlays owned by the Computer Use settings page (the beta enable confirmation dialog).
pub fn overlays<H: SettingsHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> Vec<El> {
    let cu_ui = &host.settings_ui().computer_use;
    if !cu_ui.enable_dialog.open {
        return Vec::new();
    }
    let (p, t) = (&look.p, &look.t);
    let mut state = cu_ui.enable_dialog.clone();
    state.busy = cu_ui.saving;

    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(
            text("In a chat where you allow it, the selected AI provider may receive screenshots and text visible in your apps, and Aiden can click and type for you. You can stop it or turn it off at any time.")
                .font(t.regular)
                .color(p.text2)
                .wrap(),
        )
        .child(
            text("Next, allow Screen Recording and Accessibility in macOS. Enabling this feature alone does not share your screen.")
                .font(t.regular)
                .color(p.text2)
                .wrap(),
        );
    if let Some(err) = &cu_ui.enable_error {
        body = body.child(callout(err.clone(), None, Some(Tone::Red), p, t));
    }

    let footer = dialog_footer(
        DialogActions {
            key: ENABLE_DIALOG_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some("Enable Computer Use"),
            confirm_hidden: false,
            confirm_disabled: cu_ui.saving,
            confirm_destructive: false,
            on_cancel: Box::new(|host: &mut H, tx: &mut Tx| close_enable_dialog(host, tx)),
            on_confirm: Box::new(|s: &mut H, _| toggle_computer_use(s, true)),
        },
        &state,
        p,
        t,
    );

    vec![dialog(
        DialogFrame {
            key: ENABLE_DIALOG_KEY,
            title: "Let Aiden help with apps?",
            description: Some("Aiden asks in each chat before it uses your computer."),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        body,
        Some(footer),
        |host: &mut H, tx: &mut Tx| close_enable_dialog(host, tx),
        &look.m,
        p,
        t,
    )]
}
