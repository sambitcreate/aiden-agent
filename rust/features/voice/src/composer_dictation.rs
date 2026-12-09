//! Composer dictation control and caret-anchored live preview state machine
//! (`renderer/components/composer-dictation.test.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use aiden_voice::insertion::{TextSelection, dictation_insertion};
use rune::{El, row};

/// Lifecycle phase of composer dictation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ComposerDictationPhase {
    /// Idle: textbox editable, send enabled, ArrowUp history enabled.
    #[default]
    Idle,
    /// Recording audio with optional live preview text.
    Recording,
    /// Stopped recording, awaiting final transcription decode.
    Transcribing,
}

/// Caret-anchored live dictation state for the chat composer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComposerDictationState {
    /// Current phase.
    pub phase: ComposerDictationPhase,
    /// Active live stream session id.
    pub session_id: Option<String>,
    /// Draft text before dictation started.
    pub base_draft: String,
    /// Caret selection start (UTF-8 byte offset or char offset) where dictation lands.
    pub caret_start: usize,
    /// Caret selection end.
    pub caret_end: usize,
    /// Latest live committed + tentative preview text.
    pub live_preview: String,
    /// Latest committed live text (survives an empty or failed final handshake).
    pub committed_live: String,
    /// Whether message history popover is open (ArrowUp when idle & empty).
    pub history_open: bool,
}

impl ComposerDictationState {
    /// Whether the composer textbox must be read-only (live words may still change).
    #[must_use]
    pub const fn is_textbox_readonly(&self) -> bool {
        !matches!(self.phase, ComposerDictationPhase::Idle)
    }

    /// Whether Send / Enter must be disabled (dictation not yet finalized).
    #[must_use]
    pub const fn blocks_send(&self) -> bool {
        !matches!(self.phase, ComposerDictationPhase::Idle)
    }

    /// Whether ArrowUp message-history / fork navigation must be blocked.
    #[must_use]
    pub fn blocks_arrow_up(&self, current_draft: &str) -> bool {
        !matches!(self.phase, ComposerDictationPhase::Idle) || !current_draft.trim().is_empty()
    }

    /// Start voice input anchored at `(caret_start, caret_end)` in `draft`.
    pub fn start_recording(&mut self, draft: &str, caret_start: usize, caret_end: usize, session_id: Option<String>) {
        self.phase = ComposerDictationPhase::Recording;
        self.session_id = session_id;
        self.base_draft = draft.to_string();
        self.caret_start = caret_start.min(draft.len());
        self.caret_end = caret_end.min(draft.len()).max(self.caret_start);
        self.live_preview.clear();
        self.committed_live.clear();
        self.history_open = false;
    }

    /// Apply a `voice:stream-text` update for `session_id` and return the
    /// rendered draft string with live words inserted at the caret.
    pub fn apply_stream_text(&mut self, session_id: &str, committed: &str, tentative: &str) -> Option<String> {
        if self.phase != ComposerDictationPhase::Recording {
            return None;
        }
        if self.session_id.as_deref() != Some(session_id) {
            return None;
        }
        let combined = match (committed.trim(), tentative.trim()) {
            ("", "") => String::new(),
            (c, "") => c.to_string(),
            ("", t) => t.to_string(),
            (c, t) => format!("{c} {t}"),
        };
        self.live_preview = combined;
        self.committed_live = committed.trim().to_string();
        Some(self.preview_draft())
    }

    /// Current draft text with `live_preview` spliced at the caret.
    #[must_use]
    pub fn preview_draft(&self) -> String {
        if self.live_preview.is_empty() {
            return self.base_draft.clone();
        }
        dictation_insertion(
            &self.base_draft,
            Some(TextSelection { start: self.caret_start, end: self.caret_end }),
            &self.live_preview,
        )
        .text
    }

    /// Stop recording and enter `Transcribing` while keeping the last live preview.
    pub fn stop_recording(&mut self) -> String {
        if self.phase == ComposerDictationPhase::Recording {
            self.phase = ComposerDictationPhase::Transcribing;
        }
        self.preview_draft()
    }

    /// Settle the final transcription, replacing any live preview once and
    /// returning `(final_draft, new_caret)`.
    pub fn finish_transcription(&mut self, final_text: &str) -> (String, usize) {
        self.phase = ComposerDictationPhase::Idle;
        self.session_id = None;
        self.live_preview.clear();
        self.committed_live.clear();
        let trimmed = final_text.trim();
        if trimmed.is_empty() {
            return (self.base_draft.clone(), self.caret_start);
        }
        let inserted = dictation_insertion(
            &self.base_draft,
            Some(TextSelection { start: self.caret_start, end: self.caret_end }),
            trimmed,
        );
        (inserted.text, inserted.caret)
    }

    /// Cancel dictation and restore the original draft.
    pub fn cancel(&mut self) -> String {
        self.phase = ComposerDictationPhase::Idle;
        self.session_id = None;
        self.live_preview.clear();
        self.committed_live.clear();
        self.base_draft.clone()
    }
}

/// Render the composer microphone / stop recording button.
pub fn composer_mic_button<S: 'static>(
    state: &ComposerDictationState,
    on_start: impl Fn(&mut S) + 'static,
    on_stop: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let btn = match state.phase {
        ComposerDictationPhase::Idle => Button::new("composer-mic", "Voice")
            .aria_label("Start voice input")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .on_press(move |s: &mut S, _tx| on_start(s))
            .build(p, t),
        ComposerDictationPhase::Recording => Button::new("composer-mic-stop", "Stop")
            .aria_label("Stop recording")
            .variant(Variant::Destructive)
            .size(Size::Small)
            .on_press(move |s: &mut S, _tx| on_stop(s))
            .build(p, t),
        ComposerDictationPhase::Transcribing => Button::<S>::new("composer-mic-busy", "Transcribing")
            .aria_label("Start voice input")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(true)
            .build(p, t),
    };
    row().key("composer-dictation-control").child(btn)
}
