//! Settings → About (`about-settings.tsx`, `usage-data.tsx` `UsageDataSettings`), v0.1 part:
//! the Application card (name, version line, GitHub, Show onboarding, Software update) and the
//! Usage data switch. Reset, Diagnostics and the What's sent sheet are v0.2. External links go
//! through the host's Opener seam.

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::settings::FieldLayout;
use aiden_updater::{
    AppUpdateCheckOutcome, AppUpdateSnapshot, RELEASES_URL, REPOSITORY_URL, software_update_description,
    update_restart_error,
};
use rune::{El, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::{AppInfoState, SettingsHost};

/// The page's copy, verbatim.
pub mod copy {
    pub const APPLICATION: &str = "Application";
    pub const DEFAULT_NAME: &str = "Aiden Agent";
    pub const BUILD_UNAVAILABLE: &str = "Build details unavailable";
    pub const BUILD_LOADING: &str = "Loading build details…";
    pub const GITHUB: &str = "GitHub";
    pub const GITHUB_LABEL: &str = "Open the Aiden Agent repository on GitHub";
    pub const ONBOARDING: &str = "Onboarding";
    pub const ONBOARDING_DESCRIPTION: &str =
        "Reopen setup without deleting providers, credentials, preferences, or other app data.";
    pub const SHOW_ONBOARDING: &str = "Show onboarding";
    pub const OPENING: &str = "Opening…";
    pub const ONBOARDING_FAILED: &str = "Aiden couldn't reopen onboarding.";
    pub const SOFTWARE_UPDATE: &str = "Software update";
    pub const OPEN_RELEASES: &str = "Open releases";
    pub const CHECK: &str = "Check for updates";
    pub const CHECKING: &str = "Checking…";
    pub const DOWNLOADING: &str = "Downloading…";
    pub const TRY_AGAIN: &str = "Try again";
    pub const UPDATE_AND_RESTART: &str = "Update and restart";
    pub const UP_TO_DATE: &str = "Aiden Agent is up to date.";
    pub const UNAVAILABLE_LINUX: &str =
        "Automatic updates need the Aiden .deb or .rpm package, or a writable Aiden AppImage.";
    pub const UNAVAILABLE: &str = "Automatic updates are available in signed production builds.";
    pub const CHECK_FAILED: &str = "Aiden could not start an update check.";
    pub const RESTART_FAILED: &str = "Aiden could not restart into the update.";
    pub const USAGE_DATA: &str = "Usage data";
    pub const USAGE_DATA_LABEL: &str = "Share anonymous usage and crash data";
    pub const USAGE_DATA_DESCRIPTION: &str = "App launches, daily use, setup, updates, which big features you use and crash reports, with a random install ID. Never your chats, files, keys or paths.";
    pub const USAGE_DATA_ENV_DISABLED: &str = "Turned off by your environment (DO_NOT_TRACK or AIDEN_ANALYTICS)";
    pub const USAGE_DATA_NO_KEY: &str = "This build of Aiden doesn’t send usage data.";
    pub const USAGE_DATA_SAVE_FAILED: &str = "Aiden could not save the usage data setting.";

    /// `toast.success` after an up-to-date check.
    pub fn up_to_date(version: Option<&str>) -> String {
        version.map_or_else(|| UP_TO_DATE.to_owned(), |v| format!("Aiden Agent {v} is up to date."))
    }

    /// `buildLabel(environment)`.
    pub fn build_label(environment: &str) -> &'static str {
        if environment.to_lowercase() == "development" { "Development build" } else { "Production build" }
    }
}

pub const PAGE_KEY: &str = "about-page";
pub const GITHUB_KEY: &str = "about-github";
pub const ONBOARDING_KEY: &str = "about-show-onboarding";
pub const UPDATE_KEY: &str = "about-update";
pub const RELEASES_KEY: &str = "about-open-releases";
pub const USAGE_SWITCH_KEY: &str = "about-usage-data-switch";

/// The version line under the app name.
pub fn version_line(info: &AppInfoState) -> String {
    match info {
        AppInfoState::Ready(info) => {
            format!("Version {} · Beta · {}", info.version, copy::build_label(&info.environment))
        }
        AppInfoState::Failed => copy::BUILD_UNAVAILABLE.to_owned(),
        AppInfoState::Loading => copy::BUILD_LOADING.to_owned(),
    }
}

/// The update button's label for a snapshot.
pub fn update_button_label(snapshot: &AppUpdateSnapshot) -> &'static str {
    match snapshot {
        AppUpdateSnapshot::Ready { .. } => copy::UPDATE_AND_RESTART,
        AppUpdateSnapshot::Checking { .. } => copy::CHECKING,
        AppUpdateSnapshot::Downloading { .. } => copy::DOWNLOADING,
        AppUpdateSnapshot::Error { .. } => copy::TRY_AGAIN,
        AppUpdateSnapshot::Idle { .. } => copy::CHECK,
    }
}

fn update_in_progress(snapshot: &AppUpdateSnapshot) -> bool {
    matches!(snapshot, AppUpdateSnapshot::Checking { .. } | AppUpdateSnapshot::Downloading { .. })
}

/// Show onboarding: reopen setup; a failure is a toast.
pub fn show_onboarding<H: SettingsHost>(host: &mut H) {
    if host.settings_ui().about.showing_onboarding {
        return;
    }
    host.settings_ui_mut().about.showing_onboarding = true;
    if let Err(message) = host.reopen_onboarding() {
        let message = if message.is_empty() { copy::ONBOARDING_FAILED.to_owned() } else { message };
        host.toast_error(&message, None);
    }
    host.settings_ui_mut().about.showing_onboarding = false;
}

/// `checkForUpdates`.
pub fn check_for_updates<H: SettingsHost>(host: &mut H) {
    if host.settings_ui().about.update_busy || matches!(host.update_snapshot(), AppUpdateSnapshot::Checking { .. }) {
        return;
    }
    host.settings_ui_mut().about.update_busy = true;
    match host.check_for_updates() {
        Ok(AppUpdateCheckOutcome::UpToDate) => {
            let version = match host.app_info() {
                AppInfoState::Ready(info) => Some(info.version),
                _ => None,
            };
            host.toast_success(&copy::up_to_date(version.as_deref()), None);
        }
        Ok(AppUpdateCheckOutcome::Unavailable) => {
            let message = if host.platform() == aiden_core::Platform::Linux {
                copy::UNAVAILABLE_LINUX
            } else {
                copy::UNAVAILABLE
            };
            host.toast(message, None);
        }
        Ok(_) => {}
        Err(_) => host.toast_error(copy::CHECK_FAILED, None),
    }
    host.settings_ui_mut().about.update_busy = false;
}

/// `restartToUpdate`.
pub fn restart_to_update<H: SettingsHost>(host: &mut H) {
    if host.settings_ui().about.update_busy || !matches!(host.update_snapshot(), AppUpdateSnapshot::Ready { .. }) {
        return;
    }
    host.settings_ui_mut().about.update_busy = true;
    let message = match host.restart_to_update() {
        Ok(result) => update_restart_error(result),
        Err(_) => Some(copy::RESTART_FAILED),
    };
    if let Some(message) = message {
        host.settings_ui_mut().about.update_busy = false;
        host.toast_error(message, None);
    }
}

/// Opens a fixed URL through the Opener seam.
pub fn open<H: SettingsHost>(host: &mut H, url: &str) {
    if let Err(message) = host.open_external(url) {
        host.toast_error(&message, None);
    }
}

/// The usage-data switch: saves the choice; a failure leaves the saved one and says so once.
pub fn set_usage_data<H: SettingsHost>(host: &mut H, enabled: bool) {
    let Some(status) = host.usage_data_status() else { return };
    if status.env_disabled {
        return;
    }
    if host.set_usage_data_enabled(enabled).is_err() {
        host.toast_error(copy::USAGE_DATA_SAVE_FAILED, None);
    }
}

/// The page.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let info = host.app_info();
    let name = match &info {
        AppInfoState::Ready(info) => info.name.clone(),
        _ => copy::DEFAULT_NAME.to_owned(),
    };
    let github = Button::new(GITHUB_KEY, copy::GITHUB)
        .variant(Variant::Filled)
        .size(Size::Small)
        .icon(&aiden_icons::lucide::GITHUB)
        .as_link()
        .on_press(|s: &mut H, _tx: &mut Tx| open(s, REPOSITORY_URL))
        .build(p, t)
        .label(copy::GITHUB_LABEL);
    let header = row()
        .key("about-header")
        .items_center()
        .gap(16.0)
        .padding(16.0)
        .child(match host.app_icon() {
            // `<img src={APP_ICON_URL} className="size-16 shrink-0">`.
            Some(pixels) => el().size(64.0, 64.0).pixels(&pixels).a11y_hidden(),
            None => el()
                .size(64.0, 64.0)
                .a11y_hidden()
                .items_center()
                .justify_center()
                .child(icon(&aiden_icons::AIDEN, 48.0).color(p.text)),
        })
        .child(
            col()
                .min_w(0.0)
                .grow(1.0)
                // `<h3 className="text-large-strong text-primary">`: the utility sets the size only,
                // and preflight resets the heading's weight to 400.
                .child(text(name.clone()).role("heading").level(3).label(name).font(t.large_plain).color(p.text))
                .child(text(version_line(&info)).font(t.small).color(p.text2).mt(2.0))
                .child(row().mt(12.0).child(github)),
        );

    let showing = host.settings_ui().about.showing_onboarding;
    let onboarding = Button::new(ONBOARDING_KEY, if showing { copy::OPENING } else { copy::SHOW_ONBOARDING })
        .variant(Variant::Filled)
        .size(Size::Small)
        .disabled(showing)
        .on_press(|s: &mut H, _tx: &mut Tx| show_onboarding(s));
    let onboarding = if showing { onboarding.icon(&aiden_icons::lucide::LOADER_CIRCLE) } else { onboarding };

    let snapshot = host.update_snapshot();
    let caps = host.update_capabilities();
    let update_control = if caps.shows_update_controls() {
        let ready = matches!(snapshot, AppUpdateSnapshot::Ready { .. });
        let busy = host.settings_ui().about.update_busy || update_in_progress(&snapshot);
        let glyph = if busy {
            &aiden_icons::lucide::LOADER_CIRCLE
        } else if ready {
            &aiden_icons::lucide::DOWNLOAD
        } else {
            &aiden_icons::lucide::REFRESH_CW
        };
        Button::new(UPDATE_KEY, update_button_label(&snapshot))
            .variant(if ready { Variant::Accent } else { Variant::Filled })
            .size(Size::Small)
            .icon(glyph)
            .disabled(busy)
            .on_press(move |s: &mut H, _tx: &mut Tx| if ready { restart_to_update(s) } else { check_for_updates(s) })
            .build(p, t)
    } else {
        Button::new(RELEASES_KEY, copy::OPEN_RELEASES)
            .variant(Variant::Filled)
            .size(Size::Small)
            .icon(&aiden_icons::lucide::DOWNLOAD)
            .as_link()
            .on_press(|s: &mut H, _tx: &mut Tx| open(s, RELEASES_URL))
            .build(p, t)
    };
    let description = software_update_description(&snapshot, &caps);
    let application = crate::widgets::settings_group(
        "about-application",
        copy::APPLICATION,
        None,
        vec![
            header,
            crate::widgets::field(
                "about-onboarding",
                copy::ONBOARDING,
                Some(copy::ONBOARDING_DESCRIPTION),
                onboarding.build(p, t),
                FieldLayout::Split,
                look,
            ),
            crate::widgets::field(
                "about-software-update",
                copy::SOFTWARE_UPDATE,
                Some(&description),
                update_control,
                FieldLayout::Split,
                look,
            ),
        ],
        look,
    );
    col().key(PAGE_KEY).w_full().child(application).child(usage_data(host, look))
}

/// `UsageDataSettings`: the switch, its description and any caption.
pub fn usage_data<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let p = &look.p;
    let status = host.usage_data_status();
    let caption = match status {
        Some(s) if s.env_disabled => Some(copy::USAGE_DATA_ENV_DISABLED),
        Some(s) if !s.has_key => Some(copy::USAGE_DATA_NO_KEY),
        _ => None,
    };
    let on = status.is_some_and(|s| s.shown_enabled());
    let locked = status.is_none_or(|s| s.env_disabled);
    let mut control = switch(USAGE_SWITCH_KEY, copy::USAGE_DATA_LABEL, on, move |s: &mut H| set_usage_data(s, !on), p);
    if locked {
        control = control.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    let row_el = match caption {
        Some(caption) => crate::widgets::field_with_caption(
            "about-usage-data-field",
            copy::USAGE_DATA_LABEL,
            copy::USAGE_DATA_DESCRIPTION,
            caption,
            control,
            look,
        ),
        None => crate::widgets::field(
            "about-usage-data-field",
            copy::USAGE_DATA_LABEL,
            Some(copy::USAGE_DATA_DESCRIPTION),
            control,
            FieldLayout::Trailing,
            look,
        ),
    };
    crate::widgets::settings_group("about-usage-data", copy::USAGE_DATA, None, vec![row_el], look)
}
