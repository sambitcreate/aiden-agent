//! The sidebar update banner (`UpdateReadyBanner`, `renderer/components/chat-sidebar.tsx:274-430`;
//! integrations.md §2.2). It shows above Profile while an update downloads, waits for a restart, or
//! failed; dismissal is keyed by `updateBannerKey`, so a new version or error shows it again.
//! The host owns the snapshot and the actions (`appUpdates:check` / `appUpdates:restart`); a source
//! build's updater stays idle, so the banner never shows and nothing is fetched.

use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::progress;
use aiden_updater::{
    AppUpdateCheckOutcome, AppUpdateErrorKind, AppUpdateSnapshot, update_banner_key, update_restart_error,
};
use rune::{Anim, Curve, El, Transition, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::SettingsHost;

/// The banner's copy, verbatim.
pub mod copy {
    pub const DOWNLOADING: &str = "Downloading update";
    pub const DOWNLOAD_FAILED: &str = "Update download failed";
    pub const CHECK_FAILED: &str = "Update check failed";
    pub const READY: &str = "Update ready";
    pub const PREPARING: &str = "Preparing the download…";
    pub const CHECK_CONNECTION: &str = "Check your connection and try again.";
    pub const RESTART_TO_FINISH: &str = "Restart to finish installing.";
    pub const LATER: &str = "Later";
    pub const HIDE: &str = "Hide";
    pub const TRY_AGAIN: &str = "Try again";
    pub const RETRYING: &str = "Retrying…";
    pub const UPDATE_AND_RESTART: &str = "Update and restart";
    pub const RESTARTING: &str = "Restarting…";
    pub const PROGRESS_LABEL: &str = "Update download progress";
    pub const UNAVAILABLE: &str = "Automatic updates are unavailable in this build.";
    pub const RETRY_FAILED: &str = "Aiden could not start another update check.";
    pub const RESTART_FAILED: &str = "Aiden could not restart.";

    /// `{floor(percent)}% downloaded`.
    pub fn downloaded(percent: f64) -> String {
        format!("{}% downloaded", percent.floor())
    }

    /// `Aiden Agent {version}`.
    pub fn version_line(version: &str) -> String {
        format!("Aiden Agent {version}")
    }
}

/// The banner's root key.
pub const BANNER_KEY: &str = "app-update-banner";
/// The dismiss button ("Later"/"Hide").
pub const DISMISS_KEY: &str = "app-update-banner-dismiss";
/// The primary button ("Try again" / "Update and restart").
pub const ACTION_KEY: &str = "app-update-banner-action";
/// How long "Restarting…" stays latched if the restart handoff does not exit the window
/// (`window.setTimeout(() => setRestarting(false), 10_000)` in `chat-sidebar.tsx`).
pub const RESTART_TIMEOUT_MS: i64 = 10_000;

/// The banner's local state (`dismissedKey`, `restarting`, `retrying`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateBannerUi {
    /// The key the person dismissed.
    pub dismissed_key: Option<String>,
    /// "Update and restart" is in flight.
    pub restarting: bool,
    /// When `restarting` became true, for [`RESTART_TIMEOUT_MS`].
    pub restarting_since_ms: Option<i64>,
    /// "Try again" is in flight.
    pub retrying: bool,
}

/// The React effect that resets the flags when the status moves on: `restarting` only while
/// ready (and for at most [`RESTART_TIMEOUT_MS`]), `retrying` only while failed, and a dismissal
/// forgotten once the banner has no key.
pub fn sync_update_banner(host: &mut dyn SettingsHost) {
    let snapshot = host.update_snapshot();
    let now_ms = host.now_ms();
    let ui = &mut host.settings_ui_mut().update_banner;
    if !matches!(snapshot, AppUpdateSnapshot::Ready { .. }) {
        ui.restarting = false;
        ui.restarting_since_ms = None;
    } else if ui.restarting
        && let Some(started) = ui.restarting_since_ms
        && now_ms.saturating_sub(started) >= RESTART_TIMEOUT_MS
    {
        ui.restarting = false;
        ui.restarting_since_ms = None;
    }
    if !matches!(snapshot, AppUpdateSnapshot::Error { .. }) {
        ui.retrying = false;
    }
    if update_banner_key(&snapshot).is_none() {
        ui.dismissed_key = None;
    }
    // Keep About's `update_busy` from remaining stuck if a restart handoff moved out of Ready.
    if !matches!(
        snapshot,
        AppUpdateSnapshot::Checking { .. } | AppUpdateSnapshot::Downloading { .. } | AppUpdateSnapshot::Ready { .. }
    ) {
        host.settings_ui_mut().about.update_busy = false;
    }
}

fn open_key(host: &dyn SettingsHost) -> Option<String> {
    let key = update_banner_key(&host.update_snapshot())?;
    (host.settings_ui().update_banner.dismissed_key.as_deref() != Some(key.as_str())).then_some(key)
}

/// "Later"/"Hide": dismiss the current key.
pub fn dismiss(host: &mut dyn SettingsHost) {
    if let Some(key) = open_key(host) {
        host.settings_ui_mut().update_banner.dismissed_key = Some(key);
    }
}

/// "Try again": a fresh update check.
pub fn retry(host: &mut dyn SettingsHost) {
    if open_key(host).is_none() || !matches!(host.update_snapshot(), AppUpdateSnapshot::Error { .. }) {
        return;
    }
    host.settings_ui_mut().update_banner.retrying = true;
    if let Some(result) = host.start_update_check() {
        finish_retry(host, result);
    }
    sync_update_banner(host);
}

/// Settle an asynchronous or synchronous sidebar banner "Try again" check.
pub fn finish_retry(host: &mut dyn SettingsHost, result: Result<AppUpdateCheckOutcome, String>) {
    match result {
        Ok(AppUpdateCheckOutcome::Unavailable) => {
            host.settings_ui_mut().update_banner.retrying = false;
            host.toast_error(copy::UNAVAILABLE, None);
        }
        Ok(_) => {}
        Err(_) => {
            host.settings_ui_mut().update_banner.retrying = false;
            host.toast_error(copy::RETRY_FAILED, None);
        }
    }
    sync_update_banner(host);
}

/// "Update and restart"; a blocked restart says why instead.
pub fn restart(host: &mut dyn SettingsHost, blocked_reason: Option<&str>) {
    if open_key(host).is_none() {
        return;
    }
    if let Some(reason) = blocked_reason {
        host.toast(reason, None);
        return;
    }
    let started_ms = host.now_ms();
    host.settings_ui_mut().update_banner.restarting = true;
    host.settings_ui_mut().update_banner.restarting_since_ms = Some(started_ms);
    if let Some(result) = host.start_restart_to_update() {
        finish_restart(host, result);
    }
}

/// Settle an asynchronous or synchronous sidebar banner "Update and restart" action.
pub fn finish_restart(host: &mut dyn SettingsHost, result: Result<aiden_updater::AppUpdateRestartResult, String>) {
    let message = match result {
        Ok(result) => update_restart_error(result).map(str::to_owned),
        Err(message) => Some(if message.is_empty() { copy::RESTART_FAILED.to_owned() } else { message }),
    };
    if let Some(message) = message {
        host.settings_ui_mut().update_banner.restarting = false;
        host.settings_ui_mut().update_banner.restarting_since_ms = None;
        host.toast_error(&message, None);
    }
}

/// The banner, or `None` while there is nothing to say (idle, checking, or dismissed). Rune keeps
/// the last drawn banner through its exit animation, as React's `usePresence` does.
pub fn update_banner<H: SettingsHost + 'static>(
    host: &H,
    blocked_reason: Option<String>,
    mark: Option<&rune::Pixels>,
    look: &Look,
) -> Option<El> {
    let (p, t, m) = (&look.p, &look.t, &look.m);
    open_key(host)?;
    let snapshot = host.update_snapshot();
    let ui = &host.settings_ui().update_banner;
    let (title, version, description) = match &snapshot {
        AppUpdateSnapshot::Downloading { version, percent, .. } => {
            (copy::DOWNLOADING, version.clone(), percent.map_or_else(|| copy::PREPARING.to_owned(), copy::downloaded))
        }
        AppUpdateSnapshot::Error { version, error } => (
            if *error == AppUpdateErrorKind::DownloadFailed { copy::DOWNLOAD_FAILED } else { copy::CHECK_FAILED },
            version.clone().unwrap_or_default(),
            copy::CHECK_CONNECTION.to_owned(),
        ),
        AppUpdateSnapshot::Ready { version } => {
            (copy::READY, version.clone(), blocked_reason.clone().unwrap_or_else(|| copy::RESTART_TO_FINISH.to_owned()))
        }
        AppUpdateSnapshot::Idle { .. } | AppUpdateSnapshot::Checking { .. } => return None,
    };
    let ready = matches!(snapshot, AppUpdateSnapshot::Ready { .. });
    let failed = matches!(snapshot, AppUpdateSnapshot::Error { .. });

    // `<img src={AIDEN_MARK_URL} alt="" className="size-8 shrink-0" />`.
    let mark = match mark {
        Some(pixels) => el().key(format!("{BANNER_KEY}-mark")).size(32.0, 32.0).pixels(pixels),
        None => el()
            .key(format!("{BANNER_KEY}-mark"))
            .size(32.0, 32.0)
            .items_center()
            .justify_center()
            .child(icon(&aiden_icons::AIDEN, 24.0).color(p.text)),
    }
    .a11y_hidden();
    let mut heading = col().min_w(0.0).grow(1.0).child(
        text(title)
            .key(format!("{BANNER_KEY}-title"))
            .role("heading")
            .level(2)
            .font(t.small_strong_plain)
            .color(p.text),
    );
    if !version.is_empty() {
        heading = heading.child(
            text(copy::version_line(&version))
                .key(format!("{BANNER_KEY}-version"))
                .font(t.small)
                .color(p.text2)
                .mt(2.0)
                .truncate(),
        );
    }

    let mut card = col()
        .key(BANNER_KEY)
        .role("region")
        .label(title)
        .w_full()
        .mb(8.0)
        .px(12.0)
        .py(12.0)
        .fill(p.control.alpha(p.control.a * 0.7))
        .radius(RADII.card)
        .child(row().items_start().gap(10.0).child(mark).child(heading))
        .child(text(description).key(format!("{BANNER_KEY}-description")).font(t.small).color(p.text2).mt(8.0).wrap());
    if let AppUpdateSnapshot::Downloading { percent: Some(percent), .. } = &snapshot {
        card = card.child(el().mt(8.0).w_full().child(progress(
            &format!("{BANNER_KEY}-progress"),
            copy::PROGRESS_LABEL,
            Some(*percent),
            p,
        )));
    }

    let busy = ui.restarting || ui.retrying;
    let mut actions = row().mt(8.0).items_center().justify_end().gap(4.0).child(
        Button::new(DISMISS_KEY, if ready { copy::LATER } else { copy::HIDE })
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(busy)
            .on_press(|s: &mut H, _tx: &mut Tx| dismiss(s))
            .build(p, t),
    );
    if failed {
        let retrying = ui.retrying;
        let button = Button::new(ACTION_KEY, if retrying { copy::RETRYING } else { copy::TRY_AGAIN })
            .variant(Variant::Accent)
            .size(Size::Small)
            .disabled(retrying)
            .on_press(|s: &mut H, _tx: &mut Tx| retry(s));
        let button = if retrying { button.icon(&aiden_icons::lucide::LOADER_CIRCLE) } else { button };
        actions = actions.child(button.build(p, t).busy(retrying));
    } else if ready {
        let restarting = ui.restarting;
        let reason = blocked_reason.clone();
        let button = Button::new(ACTION_KEY, if restarting { copy::RESTARTING } else { copy::UPDATE_AND_RESTART })
            .variant(Variant::Accent)
            .size(Size::Small)
            .disabled(restarting || blocked_reason.is_some())
            .on_press(move |s: &mut H, _tx: &mut Tx| restart(s, reason.as_deref()));
        let button = if restarting { button.icon(&aiden_icons::lucide::LOADER_CIRCLE) } else { button };
        let mut built = button.build(p, t).busy(restarting);
        if let Some(reason) = &blocked_reason {
            built = built.help(reason.clone());
        }
        actions = actions.child(built);
    }
    card = card.child(actions);

    // `aiden-app-update-banner-in` (150 ms `--motion-easing`, from translateY(4px) and the popup
    // scale, faded) and `-out` (`--motion-exit-duration`, decelerate); none under Reduce Motion.
    let card = if m.reduced {
        card
    } else {
        card.transition(
            Transition::scale(m.popup_scale()).combined(Transition::offset(0.0, 4.0)).combined(Transition::opacity()),
        )
        .transition_motion(Anim::new(Curve::tween(0.15, aiden_ui::motion::STANDARD)), m.popup_exit())
    };
    Some(card)
}

#[cfg(test)]
mod tests {
    use aiden_settings_core::SettingsSection;
    use aiden_updater::AppUpdateRestartResult;

    use super::*;
    use crate::fake::FakeSettingsHost;

    #[test]
    fn restarting_flag_clears_after_ten_second_timeout() {
        let mut host = FakeSettingsHost::new(SettingsSection::About);
        host.update = AppUpdateSnapshot::Ready { version: "1.2.3".into() };
        host.restart_result = Some(AppUpdateRestartResult::Accepted);
        host.now = 1_000;

        restart(&mut host, None);
        assert!(host.settings_ui().update_banner.restarting);

        host.now = 10_999;
        sync_update_banner(&mut host);
        assert!(host.settings_ui().update_banner.restarting, "stays restarting before 10 s");

        host.now = 11_000;
        sync_update_banner(&mut host);
        assert!(!host.settings_ui().update_banner.restarting, "clears after 10 s");
    }
}
