//! Settings → About (`about-settings.tsx`, `usage-data.tsx` `UsageDataSettings`), v0.1 part:
//! the Application card (name, version line, GitHub, Show onboarding, Software update) and the
//! Usage data switch. Reset, Diagnostics and the What's sent sheet are v0.2. External links go
//! through the host's Opener seam.

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::overlay::{AlertFrame, DialogActions, DialogLayer, alert_dialog, dialog_footer};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::usage_data_sheet::{UsageDataSheetProps, usage_data_sheet};
use aiden_updater::{
    AppUpdateCheckOutcome, AppUpdateSnapshot, RELEASES_URL, REPOSITORY_URL, software_update_description,
    update_restart_error,
};
use rune::{El, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::{AppInfoState, DiagnosticsAction, DiagnosticsStatusView, SettingsHost};
use crate::widgets::info_hint;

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
    pub const UNAVAILABLE_LINUX: &str = "In-app updates are supported on Aiden .deb or .rpm packages and writable AppImages. For pacman, AUR, or other package-manager installs, update through your package manager.";
    pub const UNAVAILABLE: &str = "Automatic updates are available in signed production builds.";
    pub const CHECK_FAILED: &str = "Aiden could not start an update check.";
    pub const RESTART_FAILED: &str = "Aiden could not restart into the update.";
    pub const USAGE_DATA: &str = "Usage data";
    pub const USAGE_DATA_LABEL: &str = "Share anonymous usage and crash data";
    pub const USAGE_DATA_DESCRIPTION: &str = "App launches, daily use, setup, updates, which big features you use and crash reports, with a random install ID. Never your chats, files, keys or paths.";
    pub const USAGE_DATA_ENV_DISABLED: &str = "Turned off by your environment (DO_NOT_TRACK or AIDEN_ANALYTICS)";
    pub const USAGE_DATA_NO_KEY: &str = "This build of Aiden doesn’t send usage data.";
    pub const USAGE_DATA_SAVE_FAILED: &str = "Aiden could not save the usage data setting.";
    pub const DIAGNOSTICS: &str = "Diagnostics";
    pub const LOCAL_EVIDENCE: &str = "Local evidence";
    pub const REVEAL: &str = "Reveal";
    pub const EXPORT: &str = "Export…";
    pub const DELETE_FIELD: &str = "Delete diagnostic data";
    pub const DELETE_DESCRIPTION: &str = "Removes journals, aggregates, and crash dumps only. Chats, settings, credentials, projects, and models stay untouched.";
    pub const DELETE: &str = "Delete…";
    pub const DELETING: &str = "Deleting…";
    pub const DELETE_DIALOG_TITLE: &str = "Delete local diagnostic data?";
    pub const DELETE_DIALOG_DESCRIPTION: &str = "This permanently removes Aiden’s bounded local journals, health aggregates, and crash dumps. It does not delete chats, settings, credentials, projects, or downloaded models.";
    pub const DELETE_CONFIRM: &str = "Delete diagnostic data";
    pub const DIAGNOSTICS_CHECKING: &str = "Checking the bounded, device-local diagnostic journal…";
    pub const INSPECT_FAILED: &str =
        "Aiden could not inspect local diagnostic storage. Existing app data is unaffected.";
    pub const SINK_FAILED: &str =
        "Some diagnostic evidence could not be retained. Product data and normal app behavior are unaffected.";
    pub const NOTHING_UPLOADED: &str = "Nothing is uploaded automatically.";
    pub const CRASH_CAPTURE: &str = "Crash capture";
    pub const CRASH_CAPTURE_HINT: &str =
        "Dumps stay on this device and are never uploaded automatically. Aiden keeps at most three, for seven days.";
    pub const CRASH_CAPTURE_DESCRIPTION: &str = "Off by default. When explicitly enabled, local memory dumps may contain sensitive app or workspace data and stop after restart.";
    pub const CRASH_CAPTURE_ENABLE: &str = "Enable…";
    pub const CRASH_CAPTURE_ACTIVE: &str = "Active until restart";
    pub const CRASH_DIALOG_TITLE: &str = "Enable local crash capture?";
    pub const CRASH_DIALOG_DESCRIPTION: &str = "Crash memory may contain sensitive content. Dumps stay on this device, are never uploaded automatically, retain at most three files for seven days, and capture turns off when Aiden restarts.";
    pub const CRASH_DIALOG_CONFIRM: &str = "Enable until restart";
    pub const CRASH_DIALOG_ENABLING: &str = "Enabling…";
    pub const TOAST_CRASH_ENABLED: &str = "Diagnostic mode is active until Aiden restarts.";
    pub const TOAST_CRASH_FAILED: &str = "Aiden could not enable local crash capture.";
    pub const RESET: &str = "Reset";
    pub const RESET_FIELD: &str = "Reset profile, providers and preferences";
    pub const RESET_DESCRIPTION: &str = "Remove this profile’s setup, saved API keys and sign-ins, then restart Aiden into onboarding. Chats and projects stay.";
    pub const RESET_BUTTON: &str = "Reset and restart…";
    pub const RESETTING: &str = "Resetting…";
    pub const RESET_DIALOG_TITLE: &str = "Reset profile, providers and preferences?";
    pub const RESET_DIALOG_REMOVES: &str = "This removes your profile, app preferences, custom provider and MCP setup, and saved API keys and OAuth sessions.";
    pub const RESET_DIALOG_KEEPS: &str = "Chats, projects, schedules, skills, and downloaded local models stay. Aiden will restart and reopen onboarding.";
    pub const RESET_CONFIRM: &str = "Reset & restart";
    pub const RESET_FAILED: &str = "Aiden couldn’t reset onboarding. Try again.";
    pub const RESET_HELD: &str = "Aiden couldn’t restart. Close any active editor or Git operation, then try again.";
    pub const TOAST_EXPORTED: &str = "Diagnostics exported. Aiden did not send the file anywhere.";
    pub const TOAST_EXPORT_FAILED: &str = "Aiden could not build a privacy-safe diagnostics export.";
    pub const TOAST_DELETED: &str = "Local diagnostic data deleted.";
    pub const TOAST_DELETE_FAILED: &str = "Aiden could not delete all local diagnostic data.";
    pub const TOAST_REVEAL_FAILED: &str = "Aiden could not reveal the diagnostics folder.";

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
pub const WHATS_SENT_VIEW_KEY: &str = "about-usage-whats-sent-view";
pub const WHATS_SENT_DIALOG_KEY: &str = "about-usage-whats-sent-dialog";
/// The sheet's Close button (`dialog_footer`'s `{key}-cancel`).
pub const WHATS_SENT_CLOSE_KEY: &str = "about-usage-whats-sent-dialog-cancel";
pub const DIAGNOSTICS_KEY: &str = "about-diagnostics";
pub const CRASH_CAPTURE_KEY: &str = "about-diagnostics-crash-capture";
pub const DIAGNOSTICS_EVIDENCE_KEY: &str = "about-diagnostics-evidence";
pub const REVEAL_KEY: &str = "about-diagnostics-reveal";
pub const EXPORT_KEY: &str = "about-diagnostics-export";
pub const DELETE_KEY: &str = "about-diagnostics-delete";
pub const DELETE_DIALOG_KEY: &str = "about-diagnostics-delete-dialog";
pub const CRASH_ENABLE_KEY: &str = "about-diagnostics-crash-enable";
pub const CRASH_DIALOG_KEY: &str = "about-diagnostics-crash-dialog";
pub const RESET_KEY: &str = "about-reset";
pub const RESET_DIALOG_KEY: &str = "about-reset-dialog";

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
pub fn show_onboarding(host: &mut dyn SettingsHost) {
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
pub fn check_for_updates(host: &mut dyn SettingsHost) {
    let snap = host.update_snapshot();
    let now = host.now_ms();
    let action = host.settings_ui_mut().update_watch.begin_manual_check(&snap, now);
    if matches!(action, aiden_updater::ManualCheckAction::FocusExisting { .. })
        || host.settings_ui().about.update_busy
        || matches!(snap, AppUpdateSnapshot::Checking { .. })
    {
        return;
    }
    host.settings_ui_mut().about.update_busy = true;
    if let Some(result) = host.start_update_check() {
        finish_update_check(host, result);
    }
}

/// Settle an asynchronous or synchronous manual update check in Settings → About.
pub fn finish_update_check(host: &mut dyn SettingsHost, result: Result<AppUpdateCheckOutcome, String>) {
    let version = match host.app_info() {
        AppInfoState::Ready(info) => Some(info.version),
        _ => None,
    };
    let snap = host.update_snapshot();
    match result {
        Ok(AppUpdateCheckOutcome::UpToDate) => {
            host.settings_ui_mut().update_watch.finish_check(
                AppUpdateCheckOutcome::UpToDate,
                &snap,
                version.as_deref(),
            );
            host.toast_success(&copy::up_to_date(version.as_deref()), None);
        }
        Ok(AppUpdateCheckOutcome::Unavailable) => {
            host.settings_ui_mut().update_watch.finish_check(
                AppUpdateCheckOutcome::Unavailable,
                &snap,
                version.as_deref(),
            );
            let message = if host.platform() == aiden_core::Platform::Linux {
                copy::UNAVAILABLE_LINUX
            } else {
                copy::UNAVAILABLE
            };
            host.toast(message, None);
        }
        Ok(outcome) => {
            host.settings_ui_mut().update_watch.finish_check(outcome, &snap, version.as_deref());
        }
        Err(_) => {
            host.settings_ui_mut().update_watch.finish_check(AppUpdateCheckOutcome::Failed, &snap, version.as_deref());
            host.toast_error(copy::CHECK_FAILED, None);
        }
    }
    host.settings_ui_mut().about.update_busy = false;
}

/// `restartToUpdate`.
pub fn restart_to_update(host: &mut dyn SettingsHost) {
    if host.settings_ui().about.update_busy || !matches!(host.update_snapshot(), AppUpdateSnapshot::Ready { .. }) {
        return;
    }
    host.settings_ui_mut().about.update_busy = true;
    if let Some(result) = host.start_restart_to_update() {
        finish_restart_to_update(host, result);
    }
}

/// Settle an asynchronous or synchronous `restartToUpdate` action in Settings → About.
pub fn finish_restart_to_update(
    host: &mut dyn SettingsHost,
    result: Result<aiden_updater::AppUpdateRestartResult, String>,
) {
    let message = match result {
        Ok(result) => update_restart_error(result),
        Err(_) => Some(copy::RESTART_FAILED),
    };
    if let Some(message) = message {
        host.settings_ui_mut().about.update_busy = false;
        host.toast_error(message, None);
    }
}

/// Opens a fixed URL through the Opener seam.
pub fn open(host: &mut dyn SettingsHost, url: &str) {
    if let Err(message) = host.open_external(url) {
        host.toast_error(&message, None);
    }
}

/// The usage-data switch: saves the choice; a failure leaves the saved one and says so once.
pub fn set_usage_data(host: &mut dyn SettingsHost, enabled: bool) {
    let Some(status) = host.usage_data_status() else { return };
    if status.env_disabled {
        return;
    }
    if host.set_usage_data_enabled(enabled).is_err() {
        host.toast_error(copy::USAGE_DATA_SAVE_FAILED, None);
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1_024 {
        format!("{bytes} B")
    } else if bytes < 1_024 * 1_024 {
        format!("{:.1} KB", bytes as f64 / 1_024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1_024.0 * 1_024.0))
    }
}

fn status_description(status: Option<&DiagnosticsStatusView>, failed: bool) -> String {
    if failed {
        return copy::INSPECT_FAILED.to_owned();
    }
    let Some(status) = status else {
        return copy::DIAGNOSTICS_CHECKING.to_owned();
    };
    let range = status
        .oldest_at
        .as_deref()
        .and_then(|at| at.get(..10))
        .map_or_else(String::new, |date| format!(" Oldest retained event: {date}."));
    let damaged =
        aiden_analytics::renderer_diagnostics::quarantined_chats_notice(Some(status.quarantined_chats as f64))
            .map_or_else(String::new, |notice| format!(" {notice}"));
    format!(
        "{} across {} local file{}.{range} {}{damaged}",
        format_bytes(status.retained_bytes),
        status.file_count,
        if status.file_count == 1 { "" } else { "s" },
        copy::NOTHING_UPLOADED
    )
}

fn crash_capture_description(status: Option<&DiagnosticsStatusView>) -> String {
    match status {
        Some(status) if status.crash_capture_active => format!(
            "Active until Aiden restarts. {} local crash dump{} retained.",
            status.crash_dump_count,
            if status.crash_dump_count == 1 { "" } else { "s" }
        ),
        _ => copy::CRASH_CAPTURE_DESCRIPTION.to_owned(),
    }
}

/// `reveal`.
pub fn reveal_diagnostics(host: &mut dyn SettingsHost) {
    if host.settings_ui().about.diagnostics_action.is_some() {
        return;
    }
    host.settings_ui_mut().about.diagnostics_action = Some(DiagnosticsAction::Reveal);
    if host.reveal_diagnostics().is_err() {
        host.toast_error(copy::TOAST_REVEAL_FAILED, None);
    }
    host.settings_ui_mut().about.diagnostics_action = None;
    host.refresh_diagnostics();
}

/// `exportDiagnostics(false)`: ask for a destination, then build the privacy-safe bundle.
pub fn export_diagnostics<H: SettingsHost + 'static>(host: &mut H, tx: &mut Tx) {
    if host.settings_ui().about.diagnostics_action.is_some() {
        return;
    }
    host.settings_ui_mut().about.diagnostics_action = Some(DiagnosticsAction::Export);
    let options = rune::FileDialogOptions {
        title: "Export Aiden diagnostics".to_owned(),
        file_name: Some(format!("Aiden-Diagnostics-{}.json.gz", host.now_ms())),
        filters: vec![("Compressed JSON".to_owned(), vec!["gz".to_owned()])],
        ..Default::default()
    };
    tx.save_file(options, |s: &mut H, result, _tx: &mut Tx| {
        s.settings_ui_mut().about.diagnostics_action = None;
        match result {
            Ok(Some(path)) => match s.export_diagnostics(&path) {
                Ok(()) => s.toast_success(copy::TOAST_EXPORTED, None),
                Err(_) => s.toast_error(copy::TOAST_EXPORT_FAILED, None),
            },
            Ok(None) => {}
            Err(_) => s.toast_error(copy::TOAST_EXPORT_FAILED, None),
        }
        s.refresh_diagnostics();
    });
}

fn open_delete(host: &mut dyn SettingsHost) {
    if host.settings_ui().about.diagnostics_action.is_some() {
        return;
    }
    let ui = host.settings_ui_mut();
    ui.about.diagnostics_delete.open(&mut ui.layers, Some(DELETE_KEY));
}

fn close_delete(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.about.diagnostics_delete.close(&mut ui.layers);
    tx.focus(DELETE_KEY, true);
}

fn confirm_delete(host: &mut dyn SettingsHost, tx: &mut Tx) {
    if host.settings_ui().about.diagnostics_action.is_some() {
        return;
    }
    host.settings_ui_mut().about.diagnostics_action = Some(DiagnosticsAction::Delete);
    match host.delete_diagnostics() {
        Ok(()) => {
            host.toast_success(copy::TOAST_DELETED, None);
            close_delete(host, tx);
        }
        Err(_) => host.toast_error(copy::TOAST_DELETE_FAILED, None),
    }
    host.settings_ui_mut().about.diagnostics_action = None;
    host.refresh_diagnostics();
}

fn diagnostics_group<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let action = host.settings_ui().about.diagnostics_action;
    let busy = action.is_some();
    let status = host.diagnostics_status();
    let description = status_description(status.as_ref(), host.diagnostics_load_failed());
    let mut reveal = Button::new(REVEAL_KEY, copy::REVEAL)
        .variant(Variant::Filled)
        .size(Size::Small)
        .icon(&aiden_icons::lucide::FOLDER_OPEN)
        .disabled(busy)
        .on_press(|s: &mut H, _tx: &mut Tx| reveal_diagnostics(s));
    if action == Some(DiagnosticsAction::Reveal) {
        reveal = Button::new(REVEAL_KEY, copy::REVEAL)
            .variant(Variant::Filled)
            .size(Size::Small)
            .icon(&aiden_icons::lucide::LOADER_CIRCLE)
            .disabled(true)
            .on_press(|s: &mut H, _tx: &mut Tx| reveal_diagnostics(s));
    }
    let mut export = Button::new(EXPORT_KEY, copy::EXPORT)
        .variant(Variant::Filled)
        .size(Size::Small)
        .icon(&aiden_icons::lucide::FILE_ARCHIVE)
        .disabled(busy)
        .on_press(|s: &mut H, tx: &mut Tx| export_diagnostics(s, tx));
    if action == Some(DiagnosticsAction::Export) {
        export = Button::new(EXPORT_KEY, copy::EXPORT)
            .variant(Variant::Filled)
            .size(Size::Small)
            .icon(&aiden_icons::lucide::LOADER_CIRCLE)
            .disabled(true)
            .on_press(|s: &mut H, tx: &mut Tx| export_diagnostics(s, tx));
    }
    let local = crate::widgets::field(
        DIAGNOSTICS_EVIDENCE_KEY,
        copy::LOCAL_EVIDENCE,
        Some(&description),
        row().items_center().justify_end().gap(8.0).child(reveal.build(p, t)).child(export.build(p, t)),
        FieldLayout::Split,
        look,
    );
    let deleting = action == Some(DiagnosticsAction::Delete);
    let delete = Button::new(DELETE_KEY, if deleting { copy::DELETING } else { copy::DELETE })
        .variant(Variant::Filled)
        .size(Size::Small)
        .icon(if deleting { &aiden_icons::lucide::LOADER_CIRCLE } else { &aiden_icons::lucide::TRASH_2 })
        .disabled(busy)
        .on_press(|s: &mut H, _tx: &mut Tx| open_delete(s))
        .build(p, t);
    let destroy = crate::widgets::field(
        "about-diagnostics-delete-field",
        copy::DELETE_FIELD,
        Some(copy::DELETE_DESCRIPTION),
        row().items_center().justify_end().child(delete),
        FieldLayout::Split,
        look,
    );
    let hint = info_hint(host, "about-diagnostics-crash-hint", "crash capture", copy::CRASH_CAPTURE_HINT, look);
    let capturing = status.as_ref().is_some_and(|status| status.crash_capture_active);
    let crash_capture = crate::widgets::field_with_hint(
        CRASH_CAPTURE_KEY,
        copy::CRASH_CAPTURE,
        Some(&crash_capture_description(status.as_ref())),
        Some(hint),
        row().items_center().justify_end().child(
            Button::new(
                CRASH_ENABLE_KEY,
                if capturing { copy::CRASH_CAPTURE_ACTIVE } else { copy::CRASH_CAPTURE_ENABLE },
            )
            .variant(Variant::Filled)
            .size(Size::Small)
            .icon(if action == Some(DiagnosticsAction::Mode) {
                &aiden_icons::lucide::LOADER_CIRCLE
            } else {
                &aiden_icons::lucide::SHIELD_ALERT
            })
            .disabled(busy || capturing)
            .on_press(|s: &mut H, _tx: &mut Tx| {
                if s.settings_ui().about.diagnostics_action.is_some() {
                    return;
                }
                let ui = s.settings_ui_mut();
                ui.about.diagnostics_crash.open(&mut ui.layers, Some(CRASH_ENABLE_KEY));
            })
            .build(p, t),
        ),
        FieldLayout::Split,
        look,
    );
    let mut rows = vec![local, crash_capture];
    if status.as_ref().is_some_and(|status| status.sink_failed || status.dropped_writes > 0) {
        rows.push(
            text(copy::SINK_FAILED)
                .key("about-diagnostics-sink-status")
                .role("status")
                .font(t.small)
                .color(p.text2)
                .px(16.0)
                .py(12.0)
                .wrap(),
        );
    }
    let failed = host.diagnostics_load_failed();
    let storage = if failed {
        "Storage unavailable".to_owned()
    } else {
        status.as_ref().map_or_else(
            || "Checking local storage…".to_owned(),
            |status| {
                let files = if status.file_count == 1 { "file" } else { "files" };
                format!("{} across {} {files}", format_bytes(status.retained_bytes), status.file_count)
            },
        )
    };
    let summary = format!("{storage} · {}", if capturing { "Crash capture active" } else { "Crash capture off" });
    let needs_attention =
        failed || status.as_ref().is_some_and(|s| s.crash_capture_active || s.sink_failed || s.dropped_writes > 0);
    col()
        .w_full()
        .child(crate::folds::PageFold::Diagnostics.view(host, &summary, needs_attention, rows, look))
        .child(crate::widgets::settings_group("about-diagnostics-delete-group", "", None, vec![destroy], look))
}

fn close_crash(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.about.diagnostics_crash.close(&mut ui.layers);
    tx.focus(CRASH_ENABLE_KEY, true);
}

/// `enableMode`: a failure says so and leaves the question open.
fn confirm_crash(host: &mut dyn SettingsHost, tx: &mut Tx) {
    if host.settings_ui().about.diagnostics_action.is_some() {
        return;
    }
    host.settings_ui_mut().about.diagnostics_action = Some(DiagnosticsAction::Mode);
    match host.enable_crash_capture() {
        Ok(()) => {
            host.toast_success(copy::TOAST_CRASH_ENABLED, None);
            close_crash(host, tx);
            host.refresh_diagnostics();
        }
        Err(_) => host.toast_error(copy::TOAST_CRASH_FAILED, None),
    }
    host.settings_ui_mut().about.diagnostics_action = None;
}

/// The crash capture confirmation (`AlertDialog`).
fn crash_overlay<H: SettingsHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> El {
    let about = &host.settings_ui().about;
    let busy = about.diagnostics_action == Some(DiagnosticsAction::Mode);
    let mut state = about.diagnostics_crash.clone();
    state.busy = busy;
    let footer = dialog_footer(
        DialogActions {
            key: CRASH_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(if busy { copy::CRASH_DIALOG_ENABLING } else { copy::CRASH_DIALOG_CONFIRM }),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|host: &mut H, tx: &mut Tx| close_crash(host, tx)),
            on_confirm: Box::new(|host: &mut H, tx: &mut Tx| confirm_crash(host, tx)),
        },
        &state,
        &look.p,
        &look.t,
    );
    alert_dialog(
        AlertFrame {
            key: CRASH_DIALOG_KEY,
            title: copy::CRASH_DIALOG_TITLE,
            description: Some(copy::CRASH_DIALOG_DESCRIPTION),
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        None,
        footer,
        |host: &mut H, tx: &mut Tx| close_crash(host, tx),
        &look.m,
        &look.p,
        &look.t,
    )
}

/// The open diagnostics confirmation (`AlertDialog`), at the app root.
pub fn diagnostics_overlays<H: SettingsHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> Vec<El> {
    if !host.diagnostics_supported() {
        return Vec::new();
    }
    let ui = host.settings_ui();
    if ui.about.diagnostics_crash.open {
        return vec![crash_overlay(host, look, viewport)];
    }
    if !ui.about.diagnostics_delete.open {
        return Vec::new();
    }
    let busy = ui.about.diagnostics_action == Some(DiagnosticsAction::Delete);
    let mut state = ui.about.diagnostics_delete.clone();
    state.busy = busy;
    let footer = dialog_footer(
        DialogActions {
            key: DELETE_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(if busy { copy::DELETING } else { copy::DELETE_CONFIRM }),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(|host: &mut H, tx: &mut Tx| close_delete(host, tx)),
            on_confirm: Box::new(|host: &mut H, tx: &mut Tx| confirm_delete(host, tx)),
        },
        &state,
        &look.p,
        &look.t,
    );
    vec![alert_dialog(
        AlertFrame {
            key: DELETE_DIALOG_KEY,
            title: copy::DELETE_DIALOG_TITLE,
            description: Some(copy::DELETE_DIALOG_DESCRIPTION),
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        None,
        footer,
        |host: &mut H, tx: &mut Tx| close_delete(host, tx),
        &look.m,
        &look.p,
        &look.t,
    )]
}

fn close_reset(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.about.reset.close(&mut ui.layers);
    ui.about.reset_error = None;
    tx.focus(RESET_KEY, true);
}

/// `resetOnboarding`: the question stays open while it runs, and says why when it fails.
pub fn reset_onboarding(host: &mut dyn SettingsHost, tx: &mut Tx) {
    if host.settings_ui().about.resetting {
        return;
    }
    let about = &mut host.settings_ui_mut().about;
    about.resetting = true;
    about.reset_error = None;
    let message = match host.reset_onboarding(tx) {
        Ok(true) => return,
        Ok(false) => copy::RESET_HELD.to_owned(),
        Err(message) if message.is_empty() => copy::RESET_FAILED.to_owned(),
        Err(message) => message,
    };
    reset_failed(host, message);
}

/// A reset that did not restart the app: the button works again and the reason is shown.
pub fn reset_failed(host: &mut dyn SettingsHost, message: String) {
    host.toast_error(&message, None);
    let about = &mut host.settings_ui_mut().about;
    about.reset_error = Some(message);
    about.resetting = false;
}

/// `<FieldSet title="Reset">`.
fn reset_group<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let resetting = host.settings_ui().about.resetting;
    let button = Button::new(RESET_KEY, if resetting { copy::RESETTING } else { copy::RESET_BUTTON })
        .variant(Variant::Destructive)
        .size(Size::Small)
        .icon(if resetting { &aiden_icons::lucide::LOADER_CIRCLE } else { &aiden_icons::lucide::ROTATE_CCW })
        .disabled(resetting)
        .on_press(|s: &mut H, _tx: &mut Tx| {
            let ui = s.settings_ui_mut();
            ui.about.reset_error = None;
            ui.about.reset.open(&mut ui.layers, Some(RESET_KEY));
        })
        .build(&look.p, &look.t);
    let field = crate::widgets::field(
        "about-reset-field",
        copy::RESET_FIELD,
        Some(copy::RESET_DESCRIPTION),
        button,
        FieldLayout::Split,
        look,
    );
    crate::widgets::settings_group("about-reset-group", copy::RESET, None, vec![field], look)
}

/// The reset confirmation (`AlertDialog`), at the app root while open.
pub fn reset_overlay<H: SettingsHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> Option<El> {
    let about = &host.settings_ui().about;
    if !about.reset.open {
        return None;
    }
    let (p, t) = (&look.p, &look.t);
    let mut state = about.reset.clone();
    state.busy = about.resetting;
    let footer = dialog_footer(
        DialogActions {
            key: RESET_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(if about.resetting { copy::RESETTING } else { copy::RESET_CONFIRM }),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(|host: &mut H, tx: &mut Tx| close_reset(host, tx)),
            on_confirm: Box::new(|host: &mut H, tx: &mut Tx| reset_onboarding(host, tx)),
        },
        &state,
        p,
        t,
    );
    let line = |copy: &'static str| text(copy).font(t.regular).color(p.text2).wrap();
    let mut body =
        col().w_full().gap(8.0).child(line(copy::RESET_DIALOG_REMOVES)).child(line(copy::RESET_DIALOG_KEEPS));
    if let Some(error) = &about.reset_error {
        let red = p.status(aiden_ui::pal::Tone::Red);
        body = body.child(text(error.clone()).role("alert").font(t.regular).color(red.ink).wrap());
    }
    Some(alert_dialog(
        AlertFrame {
            key: RESET_DIALOG_KEY,
            title: copy::RESET_DIALOG_TITLE,
            description: None,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        Some(body),
        footer,
        |host: &mut H, tx: &mut Tx| close_reset(host, tx),
        &look.m,
        p,
        t,
    ))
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
    let mut page = col().key(PAGE_KEY).w_full().child(application).child(usage_data(host, look));
    if host.diagnostics_supported() {
        page = page.child(diagnostics_group(host, look));
    }
    page.child(reset_group(host, look))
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
    let whats_sent_row = crate::widgets::field(
        "about-usage-whats-sent",
        "What’s sent",
        Some("Every event and field Aiden can send, straight from the app’s own list."),
        Button::new(WHATS_SENT_VIEW_KEY, "View")
            .variant(Variant::Filled)
            .size(Size::Small)
            .on_press(|s: &mut H, _tx: &mut Tx| {
                s.settings_ui_mut().about.usage_sheet_open = true;
            })
            .build(p, &look.t),
        FieldLayout::Trailing,
        look,
    );
    crate::widgets::settings_group("about-usage-data", copy::USAGE_DATA, None, vec![row_el, whats_sent_row], look)
}

fn close_whats_sent(host: &mut dyn SettingsHost, tx: &mut Tx) {
    host.settings_ui_mut().about.usage_sheet_open = false;
    let ring = tx.by_keys();
    tx.focus(WHATS_SENT_VIEW_KEY, ring);
}

/// The "What's sent" (`UsageDataSheet`) modal overlay at the settings shell root while open.
pub fn usage_sheet_overlay<H: SettingsHost + 'static>(host: &H, look: &Look, viewport: (f32, f32)) -> Option<El> {
    if !host.settings_ui().about.usage_sheet_open {
        return None;
    }
    let registry = aiden_analytics::commands::analytics_registry_view();
    Some(usage_data_sheet(
        UsageDataSheetProps {
            dialog_key: WHATS_SENT_DIALOG_KEY,
            opener_key: WHATS_SENT_VIEW_KEY,
            layer: DialogLayer::Modal,
            viewport,
        },
        &registry,
        |host: &mut H, tx: &mut Tx| close_whats_sent(host, tx),
        None,
        &look.m,
        &look.p,
        &look.t,
    ))
}
