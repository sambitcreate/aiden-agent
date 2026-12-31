//! The Remote Access page's live poll and what it does when a phone finishes pairing.

use aiden_ui::Pal;
use aiden_ui::components::settings::Chrome;
use aiden_ui::components::skeleton::page_skeleton;
use rune::{El, Tx, col};

use super::view::{REMOTE_PAGE_KEY, sync_remote_snapshot};
use crate::SettingsHost;

/// The page before its first `remote:get` answers.
pub(super) fn loading_view(p: &Pal) -> El {
    col().key(REMOTE_PAGE_KEY).w_full().child(page_skeleton(
        "remote-access-loading",
        "Checking Remote Access",
        &[2, 2],
        Chrome::Settings,
        p,
    ))
}

/// Drives the page's live `remote:get` poll (`aidenRemoteSettingsQueryOptions(true)`, mounted
/// while Settings → Remote Access is on screen): mounting fetches at once, then every
/// `AIDEN_REMOTE_LIVE_POLL_MS`; each fetch re-reads the host and re-runs
/// [`sync_remote_snapshot`] so a finished, replaced or closed pairing window settles. Returns
/// whether the page changed and when the next tick is due (epoch ms).
pub fn tick_live_poll(host: &mut dyn SettingsHost, on_page: bool, now_ms: u64, tx: &mut Tx) -> (bool, Option<u64>) {
    let activity = crate::remote_access::WindowActivity::active();
    let ui = &mut host.settings_ui_mut().remote;
    let before = ui.poller.fetches();
    if on_page && !ui.live_poll_mounted {
        ui.live_poll_mounted = true;
        ui.poller.mount(true, now_ms, activity);
    } else if !on_page && ui.live_poll_mounted {
        ui.live_poll_mounted = false;
        ui.poller.unmount(true, now_ms, activity);
    }
    if ui.live_poll_mounted {
        ui.poller.tick(now_ms, activity);
    }
    let fetched = ui.poller.fetches() != before;
    let due = if ui.live_poll_mounted { ui.poller.next_due_ms() } else { None };
    if fetched {
        // What the host knows already is shown at once; what it reads now lands later.
        sync_remote_snapshot(host);
        host.remote_refresh();
    }
    let (faded, fades) = tick_highlight(host, now_ms, tx);
    (fetched || faded, due.into_iter().chain(fades).min())
}

/// Shows the device that just connected: its row scrolls into view, takes focus and stays
/// highlighted for three seconds. Returns whether the highlight ended and when it will.
fn tick_highlight(host: &mut dyn SettingsHost, now_ms: u64, tx: &mut Tx) -> (bool, Option<u64>) {
    let ui = &mut host.settings_ui_mut().remote;
    let Some(id) = &ui.highlighted_device_id else { return (false, None) };
    match ui.highlight_until_ms {
        None => {
            let row = device_row_key(id);
            tx.scroll_into_view(row.clone());
            tx.focus(row, false);
            ui.highlight_until_ms = Some(now_ms + HIGHLIGHT_MS);
            (false, ui.highlight_until_ms)
        }
        Some(until) if now_ms >= until => {
            (ui.highlighted_device_id, ui.highlight_until_ms) = (None, None);
            (true, None)
        }
        until => (false, until),
    }
}

/// How long a device's row stays highlighted after it connects.
const HIGHLIGHT_MS: u64 = 3_000;

/// The key of a device's row.
pub(super) fn device_row_key(id: &str) -> String {
    format!("remote-device-{id}")
}
