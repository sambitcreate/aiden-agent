//! The agent's browser recordings in the chat (`BrowserRecordingCard` under its activity line in
//! `message-list.tsx`) and the "Recording saved" toast a person's own recording raises
//! (`browser-panel.tsx`). The bytes stay on this computer: Play reads the stored recording
//! (`browser:recording` → `readBrowserRecording`, container magic checked) and plays that file;
//! Show in Finder reveals it (`browser:reveal-recording`).

use std::collections::HashMap;

use aiden_feature_browser::{BrowserRecordingRecap, RecordingPlayback, browser_recording_card};
use aiden_protocol::Value;
use rune::{El, Tx};

use crate::app::App;

/// A toast action id that reveals the recording named after the prefix.
const REVEAL_ACTION_PREFIX: &str = "browser-recording-reveal:";

/// One card's React state: `playback` and `revealFailed`, plus the player while one is shown.
#[derive(Clone, Default)]
pub struct RecordingCard {
    /// `Playback` (`idle | loading | ready | missing`).
    pub playback: RecordingPlayback,
    /// `revealFailed`.
    pub reveal_failed: bool,
    /// The `<video>`'s source while `ready`.
    pub player: Option<rune::Player>,
}

impl std::fmt::Debug for RecordingCard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordingCard")
            .field("playback", &self.playback)
            .field("reveal_failed", &self.reveal_failed)
            .field("player", &self.player.is_some())
            .finish()
    }
}

/// Every recording card's state, by recording id.
#[derive(Debug, Clone, Default)]
pub struct RecordingCards {
    cards: HashMap<String, RecordingCard>,
}

impl RecordingCards {
    /// The card state for `id` (idle until Play).
    pub fn get(&self, id: &str) -> Option<&RecordingCard> {
        self.cards.get(id)
    }
}

/// `parseBrowserRecordingRecap` already shaped the step's value; read the card's fields.
fn recap_of(value: &Value) -> Option<BrowserRecordingRecap> {
    let id = value.get("id")?.as_str()?.to_owned();
    let duration_ms = value.get("durationMs")?.as_f64()?.max(0.0) as u64;
    let size_bytes = value.get("sizeBytes")?.as_f64()?.max(0.0) as u64;
    Some(BrowserRecordingRecap { id, duration_ms, size_bytes })
}

/// `BrowserRecordingCard` for one timeline step's `recording`.
pub fn card_view(app: &App, key: &str, value: &Value) -> Option<El> {
    let recap = recap_of(value)?;
    let state = app.browser.recordings.get(&recap.id).cloned().unwrap_or_default();
    let theme = aiden_feature_transcript::host::TranscriptHost::markdown_theme(app);
    let (p, t) = (theme.pal, theme.ty);
    let (play_id, reveal_id) = (recap.id.clone(), recap.id.clone());
    Some(browser_recording_card::<App>(
        key,
        &recap,
        &state.playback,
        state.reveal_failed,
        cfg!(target_os = "macos"),
        state.player.as_ref(),
        move |s: &mut App, _tx: &mut Tx| play(s, &play_id),
        move |s: &mut App, _tx: &mut Tx| reveal(s, &reveal_id),
        theme.reduced_motion,
        &p,
        &t,
    ))
}

/// Play: load that recording from this computer and show it in a player, or say it is gone.
pub fn play(app: &mut App, id: &str) {
    let user_data = app.paths.user_data.clone();
    let card = app.browser.recordings.cards.entry(id.to_owned()).or_default();
    card.playback = RecordingPlayback::Loading;
    let stored = aiden_browser::recordings::find_browser_recording(&user_data, id)
        .filter(|_| aiden_browser::recordings::read_browser_recording(&user_data, id).is_some());
    let card = app.browser.recordings.cards.entry(id.to_owned()).or_default();
    match stored {
        Some(stored) => {
            let player = rune::Player::file(stored.path.clone());
            player.play();
            card.player = Some(player);
            card.playback = RecordingPlayback::Ready { src: stored.path.to_string_lossy().into_owned() };
        }
        None => {
            card.player = None;
            card.playback = RecordingPlayback::Missing;
        }
    }
}

/// Show in Finder: reveal the stored file; a missing file says so.
pub fn reveal(app: &mut App, id: &str) {
    let found = aiden_browser::recordings::find_browser_recording(&app.paths.user_data, id);
    let revealed =
        found.is_some_and(|stored| app.env.opener.open(aiden_core::OpenRequest::Reveal(stored.path)).is_ok());
    app.browser.recordings.cards.entry(id.to_owned()).or_default().reveal_failed = !revealed;
}

/// A person's recording stopped: `toast.success("Recording saved", { description: path,
/// action: { label: "Show in Finder" } })`.
pub fn recording_saved_toast(app: &mut App, recording: &aiden_browser::types::BrowserRecording) {
    let spec = aiden_ui::toast::ToastSpec {
        kind: aiden_ui::toast::ToastKind::Success,
        title: "Recording saved".to_owned(),
        description: Some(recording.path.clone()),
        action: Some(aiden_ui::toast::ToastAction {
            label: "Show in Finder".to_owned(),
            id: format!("{REVEAL_ACTION_PREFIX}{}", recording.id),
        }),
        ..aiden_ui::toast::ToastSpec::default()
    };
    let now = app.now() as f64;
    app.toasts.push(spec, crate::app::toast_height(true), now);
}

/// The toast's "Show in Finder" (`run({ action: "reveal_recording", recordingId })`). Returns
/// whether `action` was a recording reveal.
pub fn toast_action(app: &mut App, action: &str) -> bool {
    let Some(id) = action.strip_prefix(REVEAL_ACTION_PREFIX) else { return false };
    if let Some(stored) = aiden_browser::recordings::find_browser_recording(&app.paths.user_data, id)
        && app.env.opener.open(aiden_core::OpenRequest::Reveal(stored.path)).is_ok()
    {
        return true;
    }
    app.browser.ui.error = Some("This recording is no longer available.".to_owned());
    true
}
