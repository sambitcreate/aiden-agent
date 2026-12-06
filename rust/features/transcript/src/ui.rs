//! The transcript's own view state: what React keeps in component state, keyed by stable row
//! keys so it survives the live-to-saved handoff (transcript.md 2.1, 2.2).

use std::collections::{BTreeMap, BTreeSet};

use aiden_markdown::ImageView;
use aiden_transcript_core::effects::TranscriptImageConsent;
use aiden_transcript_core::reasoning::{
    ReasoningDisclosureEvent, ReasoningDisclosurePhase, reduce_reasoning_disclosure,
};
use aiden_transcript_core::reveal::{RevealGate, RevealGateInput, advance_streaming_reveal_gate};

use aiden_transcript_core::follow::JUMP_BUTTON_SHOW_DELAY_MS;

use crate::follow::{FollowController, Scrollport};

/// A reasoning row's disclosure.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReasoningUi {
    pub phase: ReasoningDisclosurePhase,
    /// When the fold started (it lands after [`REASONING_FOLD_MS`]).
    pub closing_since: Option<f64>,
    /// The live line kept while it fades out.
    pub last_line: String,
}

/// The fold lands even when no transition reports its end.
pub const REASONING_FOLD_MS: f64 = 320.0;

/// One external image in one scope.
#[derive(Clone, Default)]
pub struct ImageEntry {
    pub consent: TranscriptImageConsent,
    pub image: Option<rune::Image>,
}

/// A streamed reply's release gate.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RevealUi {
    pub gate: RevealGate,
    pub wake: Option<f64>,
}

/// Full-size image preview state (`message-attachments.tsx` Dialog lightbox).
#[derive(Clone)]
pub struct ExpandedImage {
    pub chat_id: Option<String>,
    pub attachment_id: String,
    pub name: String,
    /// Bytes, for the dialog's description (`fileSize(preview.size)`).
    pub size: f64,
    pub image: rune::Image,
}

/// Right-click context menu state on a transcript image (`message-attachments.tsx` ContextMenu).
/// It opens at the pointer, like Radix's ContextMenu.
#[derive(Clone)]
pub struct ImageContextMenu {
    /// The image the menu acts on (its full view opens from "Open full view").
    pub image: ExpandedImage,
    /// The zero-size anchor drawn inside the pressed image at the pointer (`{preview}-menu-anchor`).
    pub anchor_key: String,
    /// Where the secondary press landed, in the image's own layout points.
    pub x: f32,
    pub y: f32,
    /// The keyboard/pointer highlight among the menu's rows.
    pub highlighted: Option<usize>,
}

/// Everything the transcript remembers between frames.
#[derive(Clone, Default)]
pub struct TranscriptUi {
    /// The chat these states belong to; a different chat starts over.
    pub chat_id: String,
    pub follow: FollowController,
    pub port: Option<Scrollport>,
    pub reasoning: BTreeMap<String, ReasoningUi>,
    /// User messages the reader unfolded.
    pub unfolded: BTreeSet<String>,
    /// The copy action that just succeeded (its key) and when.
    pub copied: Option<(String, f64)>,
    /// Activity disclosures the reader chose (`None`: the automatic choice).
    pub activity_choice: BTreeMap<String, bool>,
    /// Code blocks showing their drawing: (document key, block index).
    pub code_previews: BTreeSet<(String, usize)>,
    /// External images: (scope, exact source).
    pub images: BTreeMap<(String, String), ImageEntry>,
    pub reveal: BTreeMap<String, RevealUi>,
    /// The transcript stands far from its end: the jump button shows.
    pub far: bool,
    /// When `far` turned on (the button shows after [`JUMP_BUTTON_SHOW_DELAY_MS`]).
    pub far_since: Option<f64>,
    /// Row keys a settled message took over from the live row (`handedOffKeysRef`).
    pub handed_off: BTreeMap<String, String>,
    /// The live row's base and held key (`liveKeyRef`).
    pub live_key: Option<(String, String)>,
    /// The prompt the live run started from and the message it hands over to (`liveRunRef`).
    pub live_run: Option<(String, Option<String>)>,
    /// Reply keys settled rows held at the last sync (`settledReplyKeysRef`).
    pub settled_reply_keys: BTreeSet<String>,
    /// Full-size image preview lightbox currently open, if any.
    pub expanded_image: Option<ExpandedImage>,
    /// Right-click context menu on a transcript image, if open.
    pub image_context_menu: Option<ImageContextMenu>,
    /// The transcript's hover cards and tooltips, and the floating side panel's dismissal epoch.
    pub hover: crate::hover_surfaces::HoverSurfaces,
}

impl std::fmt::Debug for TranscriptUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranscriptUi").field("chat_id", &self.chat_id).finish_non_exhaustive()
    }
}

/// How long Copied shows.
pub const COPIED_MS: f64 = 1_500.0;

impl TranscriptUi {
    /// Starts over for another chat (consent never crosses chats).
    pub fn open_chat(&mut self, chat_id: &str) {
        if self.chat_id != chat_id {
            let port = self.port;
            *self = TranscriptUi { chat_id: chat_id.to_owned(), port, ..TranscriptUi::default() };
            if let Some(port) = &mut self.port {
                self.follow.reset(port);
            }
        }
    }

    /// A reasoning row's disclosure state.
    pub fn reasoning(&self, key: &str) -> ReasoningUi {
        self.reasoning.get(key).cloned().unwrap_or_default()
    }

    /// The reader pressed a reasoning header.
    pub fn toggle_reasoning(&mut self, key: &str, animate: bool, now: f64) {
        let entry = self.reasoning.entry(key.to_owned()).or_default();
        entry.phase = reduce_reasoning_disclosure(entry.phase, ReasoningDisclosureEvent::Toggle { animate });
        entry.closing_since = (entry.phase == ReasoningDisclosurePhase::Closing).then_some(now);
    }

    /// Forgets the disclosure state of rows that left (a new answer starts closed).
    pub fn retain_rows(&mut self, live: &BTreeSet<String>) {
        self.reasoning.retain(|k, _| live.contains(k));
        self.activity_choice.retain(|k, _| live.contains(k));
        self.reveal.retain(|k, _| live.contains(k));
    }

    /// The reader asked to load an image; `true` when the host should fetch it.
    pub fn press_image(&mut self, scope: &str, src: &str) -> bool {
        self.images.entry((scope.to_owned(), src.to_owned())).or_default().consent.press_load()
    }

    /// The host's fetch finished.
    pub fn image_fetched(&mut self, scope: &str, src: &str, result: Result<rune::Image, Option<String>>) {
        let entry = self.images.entry((scope.to_owned(), src.to_owned())).or_default();
        match result {
            Ok(image) => {
                entry.consent.fetched(Ok(()));
                entry.image = Some(image);
            }
            Err(message) => entry.consent.fetched(Err(message)),
        }
    }

    /// The host's fetch of `src` finished: every scope waiting on it updates.
    pub fn image_fetched_src(&mut self, src: &str, result: Result<rune::Image, Option<String>>) {
        let scopes: Vec<String> = self
            .images
            .iter()
            .filter(|((_, s), e)| s == src && e.consent.loading)
            .map(|((scope, _), _)| scope.clone())
            .collect();
        for scope in scopes {
            self.image_fetched(&scope, src, result.clone());
        }
    }

    /// The transcript stood far from its end, or came back.
    pub fn set_far(&mut self, far: bool, now: f64) {
        if far != self.far {
            self.far = far;
            self.far_since = far.then_some(now);
        }
    }

    /// The jump button shows: far for at least [`JUMP_BUTTON_SHOW_DELAY_MS`].
    pub fn jump_visible(&self, now: f64) -> bool {
        self.far && self.far_since.is_some_and(|since| now >= since + JUMP_BUTTON_SHOW_DELAY_MS)
    }

    /// What a document in `scope` shows for `src`.
    pub fn image_view(&self, scope: &str, src: &str) -> ImageView {
        match self.images.get(&(scope.to_owned(), src.to_owned())) {
            Some(ImageEntry { image: Some(image), consent }) if consent.loaded => ImageView::Loaded(image.clone()),
            Some(ImageEntry { consent, .. }) => {
                ImageView::Placeholder { loading: consent.loading, error: consent.error.clone() }
            }
            None => ImageView::default(),
        }
    }

    /// Advances a streamed reply's release gate; returns the visible prefix.
    pub fn advance_reveal(&mut self, key: &str, input: RevealGateInput<'_>, now: f64) -> String {
        let entry = self.reveal.entry(key.to_owned()).or_default();
        let (gate, wake) = advance_streaming_reveal_gate(&entry.gate, input, now);
        entry.gate = gate;
        entry.wake = wake;
        entry.gate.text.clone()
    }

    /// The visible prefix a reveal last released.
    pub fn revealed(&self, key: &str) -> Option<&str> {
        self.reveal.get(key).map(|r| r.gate.text.as_str())
    }

    /// Time-driven housekeeping: folds that landed and Copied that expired. Returns the next
    /// time anything here needs a frame.
    pub fn tick(&mut self, now: f64) -> Option<f64> {
        let mut next: Option<f64> = None;
        let mut soon = |t: f64| next = Some(next.map_or(t, |n: f64| n.min(t)));
        for r in self.reasoning.values_mut() {
            if let Some(since) = r.closing_since {
                if now >= since + REASONING_FOLD_MS {
                    r.phase = reduce_reasoning_disclosure(r.phase, ReasoningDisclosureEvent::Closed);
                    r.closing_since = None;
                } else {
                    soon(since + REASONING_FOLD_MS);
                }
            }
        }
        if let Some((_, at)) = &self.copied {
            if now >= at + COPIED_MS {
                self.copied = None;
            } else {
                soon(at + COPIED_MS);
            }
        }
        for r in self.reveal.values() {
            if let Some(w) = r.wake {
                soon(w);
            }
        }
        if let Some(since) = self.far_since
            && self.far
            && now < since + JUMP_BUTTON_SHOW_DELAY_MS
        {
            soon(since + JUMP_BUTTON_SHOW_DELAY_MS);
        }
        next
    }
}
