//! Desktop wiring for the persistent manual update progress toast, compact titlebar pill,
//! and post-upgrade *What's New* modal (`W3-3`).
//!
//! Built strictly over the existing `AppUpdateService` / `AppUpdateSnapshot` and local bundled
//! `aiden_updater::whats_new` highlights — zero changes to update transport or network policy.

use aiden_feature_settings::host::SettingsHost;
use aiden_feature_settings::whats_new_dialog;
use aiden_icons::lucide;
use aiden_json::Value;
use aiden_kernel::{Feature, KernelBuilder, KernelError, OverlayRegistration};
use aiden_shell::host::TopBarUpdatePill;
use aiden_shell::recovery::RecoveryAction;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::to_shadow;
use aiden_updater::{
    AppUpdateCheckOutcome, AppUpdateErrorKind, AppUpdateRestartResult, LAST_SEEN_WHATS_NEW_VERSION_KEY,
    ManualCheckAction, UpdateToastStage, format_download_progress, is_dev_or_prerelease_version, should_show_whats_new,
    update_fault_detail, update_restart_error,
};
use rune::{Cx, El, Key, Tx, col, el, icon, row, text};

use crate::app::App;
use crate::hosts::kit;
use crate::kernel_features::DIALOG_LAYER;
use crate::view::PORTAL_PAINT_ORDER;

/// Floating container key for the persistent update progress toast.
pub const UPDATE_TOAST_HOST_KEY: &str = "update-progress-toast-host";
/// Card element key for the persistent update progress toast.
pub const UPDATE_TOAST_KEY: &str = "update-progress-toast";
/// 3 pt progress bar key shown while downloading / verifying.
pub const UPDATE_TOAST_PROGRESS_KEY: &str = "update-progress-bar";
/// Dismiss / minimize button key on the persistent update toast.
pub const UPDATE_TOAST_DISMISS_KEY: &str = "update-progress-dismiss";
/// "Restart now" button key on the Ready toast.
pub const UPDATE_TOAST_RESTART_KEY: &str = "update-progress-restart";
/// "Later" button key on the Ready toast.
pub const UPDATE_TOAST_LATER_KEY: &str = "update-progress-later";
/// "Retry" button key on the Error toast.
pub const UPDATE_TOAST_RETRY_KEY: &str = "update-progress-retry";

/// Duration of the duplicate-click pulse emphasis on the persistent update toast.
pub const PULSE_DURATION_MS: i64 = 600;
const TOAST_WIDTH: f32 = 344.0;
const PROGRESS_TRACK_WIDTH: f32 = 312.0;

/// The post-upgrade *What's New* modal's overlay id.
pub const WHATS_NEW_OVERLAY: &str = "whats-new";

/// The *What's New* overlay: `Esc` and `Enter` both dismiss it and persist the version.
pub struct UpdatesUi;

impl Feature<App> for UpdatesUi {
    fn id(&self) -> &'static str {
        "updates"
    }
    fn register(&self, builder: &mut KernelBuilder<App>) -> Result<(), KernelError> {
        builder.register_overlay(
            OverlayRegistration::new(WHATS_NEW_OVERLAY, DIALOG_LAYER)
                .above(crate::workspace_remove::REMOVE_WORKSPACE_DIALOG_KEY)
                .on_key(|s: &mut App, ev, _tx| {
                    let dismiss = ev.key == Key::Enter;
                    if dismiss {
                        dismiss_whats_new(s);
                    }
                    dismiss
                })
                .on_dismiss(|s: &mut App, _tx| dismiss_whats_new(s)),
        )?;
        Ok(())
    }
}

/// Starts a manual *Check for Updates* through [`aiden_updater::UpdateWatch`]:
/// - If an in-flight check/download/verify or ready toast/pill is already active, focuses/pulses
///   the existing toast without duplicating it or starting a second check.
/// - Otherwise opens one persistent toast and starts the existing updater check (source builds
///   settle synchronously as `Unavailable` with zero network traffic).
pub fn start_manual_check(s: &mut App) {
    let snap = s.services.updater.snapshot();
    let now = s.now();
    let action = s.settings_ui.update_watch.begin_manual_check(&snap, now);
    if matches!(action, ManualCheckAction::FocusExisting { .. }) {
        s.sync();
        return;
    }
    if let Some(result) = SettingsHost::start_update_check(s) {
        let outcome = result.unwrap_or(AppUpdateCheckOutcome::Failed);
        on_check_finished(s, outcome);
    }
    s.sync();
}

/// Synchronizes [`aiden_updater::UpdateWatch`] with the latest updater snapshot and seeds
/// `lastSeenWhatsNewVersion` once after first-run onboarding finishes.
pub fn sync_watch(s: &mut App) {
    let snap = s.services.updater.snapshot();
    s.settings_ui.update_watch.sync_snapshot(&snap);
    if !s.onboarding_ui.open && !s.settings_ui.whats_new.baseline_checked {
        let version = s.env.version.clone();
        seed_whats_new_baseline_if_missing(s, &version);
    }
}

/// Schedules a single wake to clear the duplicate-click pulse highlight back to `p.popover`
/// after [`PULSE_DURATION_MS`] when the window is otherwise idle.
pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let Some(pulsed_at) = s.settings_ui.update_watch.last_pulsed_ms else {
        return false;
    };
    if !s.settings_ui.update_watch.showing_toast() || s.applied.reduce_motion {
        s.settings_ui.update_watch.last_pulsed_ms = None;
        return false;
    }
    let due = pulsed_at.saturating_add(PULSE_DURATION_MS);
    let now_ms = s.now();
    if now_ms >= due {
        s.settings_ui.update_watch.last_pulsed_ms = None;
        true
    } else {
        tx.wake_after(std::time::Duration::from_millis((due - now_ms).clamp(1, PULSE_DURATION_MS) as u64));
        false
    }
}

/// Settles an async or sync manual check outcome into [`aiden_updater::UpdateWatch`].
pub fn on_check_finished(s: &mut App, outcome: AppUpdateCheckOutcome) {
    let snap = s.services.updater.snapshot();
    let version = s.env.version.clone();
    s.settings_ui.update_watch.finish_check(outcome, &snap, Some(&version));
}

/// Handles completion of a restart-to-update request triggered from the update progress toast.
pub fn on_restart_finished(s: &mut App, result: &Result<AppUpdateRestartResult, String>) {
    if !s.settings_ui.update_watch.restarting {
        return;
    }
    let message = match result {
        Ok(outcome) => update_restart_error(*outcome),
        Err(_) => Some("Aiden could not restart to install the update."),
    };
    if let Some(msg) = message {
        s.settings_ui.update_watch.restarting = false;
        s.toast_error_now(msg, None);
    }
}

/// Dismisses the persistent update toast (collapses to the titlebar pill during active
/// check/download/verify, closes completely on terminal states).
pub fn dismiss_toast(s: &mut App) {
    s.settings_ui.update_watch.dismiss();
    s.sync();
}

/// Re-expands the persistent update toast from the compact titlebar pill.
pub fn expand_pill(s: &mut App) {
    if s.settings_ui.update_watch.expand_from_pill() {
        s.sync();
    }
}

/// Retries a failed update check/download from the persistent toast.
pub fn retry_from_toast(s: &mut App) {
    start_manual_check(s);
}

/// Restarts to install a downloaded update from the persistent toast, reusing the protected
/// post-exit update handoff.
pub fn restart_from_toast(s: &mut App) {
    if s.settings_ui.update_watch.restarting || s.environment_ui.git_busy {
        return;
    }
    if !matches!(s.settings_ui.update_watch.stage, UpdateToastStage::Ready { .. }) {
        return;
    }
    s.settings_ui.update_watch.restarting = true;
    if let Some(result) = SettingsHost::start_restart_to_update(s) {
        on_restart_finished(s, &result);
    }
    s.sync();
}

/// The quit an update asked for did not go through (`updateInstall.withdraw()` and
/// `announceSnapshot()` in main/index.ts): nothing installs when Aiden quits later, and every
/// Restart button works again.
pub(crate) fn restart_called_off(s: &mut App) {
    if !std::mem::take(&mut s.update_quit_requested) {
        return;
    }
    s.post_exit_update.withdraw();
    s.settings_ui.update_watch.restarting = false;
    s.settings_ui.about.update_busy = false;
    s.settings_ui.update_banner.restarting = false;
    s.settings_ui.update_banner.restarting_since_ms = None;
    s.sync();
}

/// Compact live update pill data for `aiden-shell`'s top bar (`None` unless collapsed to pill).
pub fn top_bar_pill(s: &App) -> Option<TopBarUpdatePill> {
    let watch = &s.settings_ui.update_watch;
    let label = watch.pill_label()?;
    let ready = matches!(watch.stage, UpdateToastStage::Ready { .. });
    let tooltip =
        if ready { "Update ready — click to view".to_owned() } else { "Click to show update progress".to_owned() };
    Some(TopBarUpdatePill { label, tooltip, ready })
}

/// Renders the single persistent update progress toast while `UpdateWatch` is in `ShowingToast`.
pub fn toast_overlay(s: &App) -> Option<El> {
    let watch = &s.settings_ui.update_watch;
    if !watch.showing_toast() {
        return None;
    }
    let (p, t, m) = kit(s);
    let accent = p.status(aiden_ui::pal::Tone::Accent);
    let danger = p.status(aiden_ui::pal::Tone::Red);
    let success = p.status(aiden_ui::pal::Tone::Green);

    // A failure also says what was kept, and its button what it starts.
    let fault = match &watch.stage {
        UpdateToastStage::Error { error, version } => {
            Some(update_fault_detail(*error, version.as_deref(), &s.env.version))
        }
        _ => None,
    };
    let (glyph, glyph_color, heading, detail) = match &watch.stage {
        UpdateToastStage::Checking => (
            &lucide::LOADER_CIRCLE,
            accent.ink,
            "Checking for updates…".to_owned(),
            Some("Looking for a newer version of Aiden.".to_owned()),
        ),
        UpdateToastStage::Downloading { version, percent, transferred, total } => (
            &lucide::DOWNLOAD,
            accent.ink,
            format!("Updating to Aiden {version}"),
            Some(format_download_progress(*transferred, *total, *percent)),
        ),
        UpdateToastStage::Verifying { version } => {
            (&lucide::LOADER_CIRCLE, accent.ink, format!("Updating to Aiden {version}"), Some("Verifying…".to_owned()))
        }
        UpdateToastStage::Ready { version } => (
            &lucide::SPARKLES,
            success.ink,
            "Update ready".to_owned(),
            Some(format!("Aiden {version} is ready to install.")),
        ),
        UpdateToastStage::UpToDate { version } => (
            &lucide::CIRCLE_CHECK,
            success.ink,
            "Up to date".to_owned(),
            Some(match version.as_deref() {
                Some(v) if !v.is_empty() => format!("Aiden {v} is the latest version."),
                _ => "You’re on the latest version of Aiden.".to_owned(),
            }),
        ),
        UpdateToastStage::Unavailable => (
            &lucide::INFO,
            p.text2,
            "Updates unavailable".to_owned(),
            Some("Updates are unavailable in this build.".to_owned()),
        ),
        UpdateToastStage::Error { error, .. } => {
            let title = match error {
                AppUpdateErrorKind::CheckFailed => "Update check failed",
                AppUpdateErrorKind::DownloadFailed => "Update download failed",
            };
            (&lucide::CIRCLE_ALERT, danger.ink, title.to_owned(), fault.as_ref().map(|fault| fault.cause.clone()))
        }
    };

    let dismiss_label =
        if watch.stage.is_in_flight() { "Minimize update progress to titlebar" } else { "Dismiss update notification" };
    let close_btn = Button::<App>::new(UPDATE_TOAST_DISMISS_KEY, "")
        .aria_label(dismiss_label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::X)
        .icon_only()
        .reduced(m.reduced)
        .on_press(|s: &mut App, _tx| dismiss_toast(s))
        .build(&p, &t);

    let title_row = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(icon(glyph, 16.0).color(glyph_color).a11y_hidden())
        .child(text(heading.clone()).font(t.strong).color(p.text).grow(1.0).min_w(0.0).truncate())
        .child(close_btn);

    let pulsed =
        watch.pulse_count > 0 && watch.last_pulsed_ms.is_some_and(|t| s.now().saturating_sub(t) < PULSE_DURATION_MS);
    let card_fill = if pulsed && !m.reduced { accent.surface } else { p.popover };

    let mut card = col()
        .key(UPDATE_TOAST_KEY)
        .role("status")
        .label(heading)
        .w(TOAST_WIDTH)
        .radius(RADII.card)
        .fill(card_fill)
        .padding(16.0)
        .gap(8.0)
        .child(title_row);

    for shadow in p.elevation.toast {
        card = card.box_shadow(to_shadow(shadow));
    }

    if let Some(sub) = detail {
        card = card.child(text(sub).font(t.small).color(p.text2).wrap());
    }
    if let Some(fault) = &fault {
        card = card.child(text(fault.preserved.clone()).font(t.small).color(p.text2).wrap());
    }

    if let Some(fraction) = watch.progress_fraction() {
        let clamped = fraction.clamp(0.0, 1.0);
        let pct = (clamped * 100.0).round() as u32;
        let fill_w = (PROGRESS_TRACK_WIDTH * clamped).max(if clamped > 0.0 { 4.0 } else { 0.0 });
        let bar = el()
            .key(UPDATE_TOAST_PROGRESS_KEY)
            .role("progressbar")
            .label(aiden_feature_settings::update_banner::copy::PROGRESS_LABEL)
            .description(format!("{pct}%"))
            .w(PROGRESS_TRACK_WIDTH)
            .h(3.0)
            .radius(RADII.pill)
            .fill(p.control)
            .child(el().h(3.0).w(fill_w).radius(RADII.pill).fill(p.accent));
        card = card.child(bar);
    }

    match &watch.stage {
        UpdateToastStage::Ready { .. } => {
            let restart_disabled = watch.restarting || s.environment_ui.git_busy;
            let restart_label = if watch.restarting { "Restarting…" } else { "Restart now" };
            let restart_btn = Button::<App>::new(UPDATE_TOAST_RESTART_KEY, restart_label)
                .variant(Variant::Accent)
                .size(Size::Small)
                .disabled(restart_disabled)
                .reduced(m.reduced)
                .on_press(|s: &mut App, _tx| restart_from_toast(s))
                .build(&p, &t);
            let later_btn = Button::<App>::new(UPDATE_TOAST_LATER_KEY, "Later")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .reduced(m.reduced)
                .on_press(|s: &mut App, _tx| dismiss_toast(s))
                .build(&p, &t);
            card = card.child(row().w_full().justify_end().gap(8.0).mt(2.0).child(later_btn).child(restart_btn));
        }
        UpdateToastStage::Error { error, .. } => {
            let action = match error {
                AppUpdateErrorKind::CheckFailed => RecoveryAction::Retry,
                AppUpdateErrorKind::DownloadFailed => {
                    RecoveryAction::RetryDownload { resumed_bytes: fault.as_ref().map_or(0, |f| f.resumed_bytes) }
                }
            };
            let retry_btn = Button::<App>::new(UPDATE_TOAST_RETRY_KEY, action.label())
                .variant(Variant::Filled)
                .size(Size::Small)
                .reduced(m.reduced)
                .on_press(|s: &mut App, _tx| retry_from_toast(s))
                .build(&p, &t);
            card = card.child(row().w_full().justify_end().gap(8.0).mt(2.0).child(retry_btn));
        }
        _ => {}
    }

    Some(
        el().key(UPDATE_TOAST_HOST_KEY)
            .pin(None, Some(56.0), Some(16.0), None)
            .paint_order(PORTAL_PAINT_ORDER)
            .child(card),
    )
}

/// Checks whether the post-upgrade *What's New* modal should open for the app's current version.
pub fn maybe_open_whats_new(s: &mut App) {
    let version = s.env.version.clone();
    maybe_open_whats_new_for_version(s, &version);
}

/// Seeds `lastSeenWhatsNewVersion` on a fresh non-onboarding stable profile without opening the
/// modal, so a subsequent upgrade to a newer stable version triggers *What's New* once.
fn seed_whats_new_baseline_if_missing(s: &mut App, current_version: &str) {
    if s.onboarding_ui.open || is_dev_or_prerelease_version(current_version) {
        return;
    }
    s.settings_ui.whats_new.baseline_checked = true;
    let state = crate::ui_state::load(s);
    if state.get(LAST_SEEN_WHATS_NEW_VERSION_KEY).and_then(Value::as_str).is_none() {
        crate::ui_state::persist(s, LAST_SEEN_WHATS_NEW_VERSION_KEY, current_version);
    }
}

/// Evaluates *What's New* eligibility for `current_version` against `lastSeenWhatsNewVersion` in
/// local UI state (`<userData>/rust-ui-state.json`). Zero HTTP requests.
///
/// On a fresh non-onboarding stable launch (`lastSeenWhatsNewVersion` absent), seeds
/// `current_version` as the baseline without opening the modal so the user's next upgrade shows
/// *What's New*.
pub fn maybe_open_whats_new_for_version(s: &mut App, current_version: &str) {
    if s.onboarding_ui.open || is_dev_or_prerelease_version(current_version) {
        return;
    }
    s.settings_ui.whats_new.baseline_checked = true;
    let state = crate::ui_state::load(s);
    let last_seen = state.get(LAST_SEEN_WHATS_NEW_VERSION_KEY).and_then(Value::as_str);
    if last_seen.is_none() {
        crate::ui_state::persist(s, LAST_SEEN_WHATS_NEW_VERSION_KEY, current_version);
        return;
    }
    if let Some(notes) = should_show_whats_new(current_version, last_seen, s.onboarding_ui.open) {
        s.settings_ui.whats_new.open(notes, &mut s.shell.layers);
        if let Err(error) = s.kernel.overlays.open(WHATS_NEW_OVERLAY, None) {
            eprintln!("aiden: overlay `{WHATS_NEW_OVERLAY}` did not open: {error}");
        }
    }
}

/// Dismisses the post-upgrade *What's New* modal and persists `lastSeenWhatsNewVersion` so it
/// will not reappear on subsequent launches of the same version.
pub fn dismiss_whats_new(s: &mut App) {
    let version = s.settings_ui.whats_new.active_version().map(str::to_owned).unwrap_or_else(|| s.env.version.clone());
    s.settings_ui.whats_new.close(&mut s.shell.layers);
    s.kernel.overlays.close(WHATS_NEW_OVERLAY);
    if !is_dev_or_prerelease_version(&version) {
        crate::ui_state::persist(s, LAST_SEEN_WHATS_NEW_VERSION_KEY, &version);
    }
}

/// Renders the post-upgrade *What's New* modal when open.
pub fn whats_new_overlay(s: &App, cx: &Cx<App>) -> Option<El> {
    if !s.settings_ui.whats_new.open {
        return None;
    }
    let viewport = cx.layout_size("app").map_or_else(|| s.viewport(), |[w, h]| (w, h));
    let look = aiden_feature_settings::Look::applied(&s.applied, s.applied.reduce_motion);
    whats_new_dialog::view::<App>(&s.settings_ui.whats_new, viewport, |app, _tx| dismiss_whats_new(app), &look)
}

/// Builds a packaged-mode desktop updater backed by a loopback feed for deterministic tests.
pub fn build_loopback_updater_from_probe(
    paths: &crate::app::AppPaths,
    env: &crate::app::LaunchEnv,
    ui: crate::app::UiSender,
    probe: &aiden_updater::DesktopRuntimeProbe,
) -> aiden_updater::UpdaterService {
    crate::hosts::settings::desktop_updater::build_desktop_updater_from_probe(paths, env, ui, probe, true)
}

/// Returns whether a protected restart-to-update quit has been requested on `s`.
pub fn update_quit_requested(s: &App) -> bool {
    s.update_quit_requested
}

/// Returns whether a post-exit update handoff is currently armed on `s`.
pub fn post_exit_update_armed(s: &App) -> bool {
    s.post_exit_update.is_armed()
}
