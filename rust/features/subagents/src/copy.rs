//! `CopyButton` (`renderer/components/copy-button.tsx`): the small pill that copies exact text,
//! shows a check for 1.5 s (or an alert for 2.5 s when the clipboard refuses), announces the
//! outcome politely, and ignores stale completions.
//!
//! React keeps a per-button request version, the latest text and the mounted flag in refs. Rune
//! views are pure, so [`CopyButtons`] keeps the same state per button key on the host: a press
//! starts a new request (superseding any pending one), a completion lands only when it is still
//! the newest request for that key, and a status recorded for other text reads as idle (React
//! resets the status when `text` changes). [`CopyButtons::forget`] is React's unmount.

use std::collections::BTreeMap;

use aiden_theme::generated::RADII;
use aiden_ui::Pal;
use rune::{El, LiveRegion, Tx, el, icon, row};

/// How long "Copied" stays (`setTimeout(…, 1500)`).
pub const COPY_SUCCESS_MS: i64 = 1_500;
/// How long the failure state stays (`setTimeout(…, 2500)`).
pub const COPY_FAILURE_MS: i64 = 2_500;

/// `status` (`data-copy-status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyStatus {
    Idle,
    Copied,
    Error,
}

impl CopyStatus {
    /// `data-copy-status`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Copied => "copied",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Default)]
struct CopyButtonEntry {
    /// `requestVersionRef`.
    version: u64,
    /// The text of the newest request (`requestedText`).
    requested_text: String,
    /// The settled outcome of the newest request and when it settled.
    settled: Option<(bool, i64)>,
}

/// Every `CopyButton`'s request state, by button key.
#[derive(Debug, Clone, Default)]
pub struct CopyButtons {
    entries: BTreeMap<String, CopyButtonEntry>,
}

impl CopyButtons {
    pub fn new() -> Self {
        Self::default()
    }

    /// `onCopy`: a new request for `text`; returns its version. The status clears at once.
    pub fn begin(&mut self, key: &str, text: &str) -> u64 {
        let entry = self.entries.entry(key.to_owned()).or_default();
        entry.version += 1;
        entry.requested_text = text.to_owned();
        entry.settled = None;
        entry.version
    }

    /// The clipboard settled request `version`: ignored unless it is still the newest request
    /// for `key` (an out-of-order, superseded or unmounted completion never publishes).
    pub fn complete(&mut self, key: &str, version: u64, ok: bool, now_ms: i64) -> bool {
        let Some(entry) = self.entries.get_mut(key) else { return false };
        if entry.version != version {
            return false;
        }
        entry.settled = Some((ok, now_ms));
        true
    }

    /// The unmount cleanup: pending and shown results are dropped.
    pub fn forget(&mut self, key: &str) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.version += 1;
            entry.settled = None;
        }
    }

    /// The status a button showing `text` draws at `now_ms`: a result for other text, or one
    /// whose timer ran out, reads as idle.
    pub fn status(&self, key: &str, text: &str, now_ms: i64) -> CopyStatus {
        let Some(entry) = self.entries.get(key) else { return CopyStatus::Idle };
        if entry.requested_text != text {
            return CopyStatus::Idle;
        }
        match entry.settled {
            Some((true, at)) if now_ms - at < COPY_SUCCESS_MS => CopyStatus::Copied,
            Some((false, at)) if now_ms - at < COPY_FAILURE_MS => CopyStatus::Error,
            _ => CopyStatus::Idle,
        }
    }
}

/// What a host gives a `CopyButton`.
pub trait CopyButtonHost: 'static {
    fn copy_buttons(&self) -> &CopyButtons;
    fn copy_buttons_mut(&mut self) -> &mut CopyButtons;
    /// The clock the status timers read, in milliseconds.
    fn copy_now_ms(&self) -> i64;
}

/// `title`.
pub fn copy_button_title(status: CopyStatus, label: &str) -> String {
    match status {
        CopyStatus::Copied => "Copied".to_owned(),
        CopyStatus::Error => "Copy failed \u{2014} try again".to_owned(),
        CopyStatus::Idle => label.to_owned(),
    }
}

/// The polite status announcement (`data-copy-announcement`).
pub fn copy_button_announcement(status: CopyStatus) -> &'static str {
    match status {
        CopyStatus::Copied => "Copied to clipboard.",
        CopyStatus::Error => "Copy failed. Try again.",
        CopyStatus::Idle => "",
    }
}

/// The announcement node's key for the button `key`.
pub fn copy_announcement_key(key: &str) -> String {
    format!("{key}-announcement")
}

/// `<CopyButton text label />`: `inlineActionButtonClassName` (`px-1.5 py-1 rounded-pill`, a
/// `size-3.5` icon in `text-tertiary`), `aria-label={label}`, `title`, and the polite `sr-only`
/// status beside it.
pub fn copy_button<H: CopyButtonHost>(host: &H, key: &str, copy_text: &str, label: &str, p: &Pal) -> El {
    let status = host.copy_buttons().status(key, copy_text, host.copy_now_ms());
    let (glyph, ink) = match status {
        CopyStatus::Copied => (&aiden_icons::lucide::CHECK, p.status(aiden_ui::pal::Tone::Green).ink),
        CopyStatus::Error => (&aiden_icons::lucide::CIRCLE_ALERT, p.status(aiden_ui::pal::Tone::Red).ink),
        CopyStatus::Idle => (&aiden_icons::lucide::COPY, p.text3),
    };
    let id = key.to_owned();
    let value = copy_text.to_owned();
    let button = el()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(copy_button_title(status, label))
        .focusable(true)
        .items_center()
        .justify_center()
        .px(6.0)
        .py(4.0)
        .radius(RADII.pill)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .color(p.text3)
        .child(icon(glyph, 14.0).color(ink).a11y_hidden())
        .press_on_return()
        .on_press_tx(move |host: &mut H, tx: &mut Tx| {
            let version = host.copy_buttons_mut().begin(&id, &value);
            let id = id.clone();
            tx.copy_then(value.clone(), move |host: &mut H, result, tx: &mut Tx| {
                let ok = result.is_ok();
                let now = host.copy_now_ms();
                if host.copy_buttons_mut().complete(&id, version, ok, now) {
                    // A frame once the feedback lapses, so the icon turns back.
                    let ms = if ok { COPY_SUCCESS_MS } else { COPY_FAILURE_MS };
                    tx.wake_after(std::time::Duration::from_millis(ms.unsigned_abs()));
                }
            });
        });
    let announcement = el()
        .key(copy_announcement_key(key))
        .role("status")
        .live_region(LiveRegion::Polite)
        .label(copy_button_announcement(status))
        .w(0.0)
        .h(0.0);
    row().items_center().child(button).child(announcement)
}
