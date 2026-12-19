//! 280×56 floating dictation pill view (`renderer/pill/pill.tsx`).

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{FocusExt, Pal, ShapeExt, Type};
use aiden_voice::paste::DictationCopiedReason;
use rune::{El, col, el, icon, row, text};

/// Exact floating dictation pill dimensions (`renderer/pill`).
pub const PILL_WIDTH: f32 = 280.0;
/// Exact floating dictation pill height.
pub const PILL_HEIGHT: f32 = 56.0;

/// Visual stage displayed by the floating dictation pill.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DictationPillStage {
    /// Pill is hidden.
    #[default]
    Idle,
    /// Opening microphone / warming model.
    Starting,
    /// Actively recording audio.
    Listening {
        /// Optional live preview text.
        preview: String,
    },
    /// Transcribing recorded audio.
    Transcribing,
    /// Cleaning up transcript.
    Cleaning,
    /// Delivered transcript (pasted or copied).
    Done {
        /// Status label (e.g. `"Pasted"` or `"Copied"`).
        label: String,
    },
    /// The transcript was left on the clipboard instead of being pasted.
    Copied {
        /// Why it was not pasted.
        reason: Option<DictationCopiedReason>,
        /// The delivery's own message, in place of the reason's default copy.
        message: Option<String>,
    },
    /// Error state (optionally retryable).
    Error {
        /// Error message.
        message: String,
        /// Whether Retry button should be offered.
        retryable: bool,
    },
}

/// State for the floating dictation pill.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DictationPillState {
    /// Current stage.
    pub stage: DictationPillStage,
    /// Whether mic audio is currently audible (0..=100 level).
    pub level_percent: u8,
    /// A failure History kept (`savedToHistory`): one line of reason plus "Saved to History".
    pub saved_to_history: bool,
    /// The transcription waits for an on-device model that is slow to load.
    pub loading_model: bool,
    /// The pointer is over Retry, or it has keyboard focus: its "Retry" label shows beside the
    /// icon (`group-hover` / `group-focus-visible` on `PillErrorNotice`'s Retry).
    pub retry_revealed: bool,
}

/// What reveals Retry's label: the pointer over it, or keyboard focus on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryReveal {
    /// The pointer entered (`true`) or left (`false`).
    Hover(bool),
    /// Retry gained (`true`) or lost (`false`) keyboard focus.
    Focus(bool),
}

const SECURE_INPUT_TITLE: &str = "Secure Input blocked paste";
const SECURE_INPUT_EXPLANATION: &str = "macOS Secure Input is on — usually a password field or a terminal's Secure Keyboard Entry — so automatic paste would be blocked.";

/// `copiedMessage`: what the pill says about a transcript left on the clipboard.
fn copied_message(reason: Option<DictationCopiedReason>, message: Option<&str>) -> String {
    if let Some(message) = message.filter(|message| !message.is_empty()) {
        return message.to_owned();
    }
    match reason {
        Some(DictationCopiedReason::AccessibilityRequired) => "Copied — allow Accessibility to paste",
        Some(DictationCopiedReason::SecureInput) => "Transcript copied — press ⌘V to paste.",
        Some(DictationCopiedReason::PasteUnavailable) | None => "Copied to clipboard",
    }
    .to_owned()
}

/// `PillCopiedNotice`: the transcript is safe on the clipboard. Secure Input, which the user can't
/// see, is named and explained; any other copy keeps its plain message.
fn copied_notice(reason: Option<DictationCopiedReason>, detail: String, p: &Pal, t: &Type) -> El {
    let strong = rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..t.small };
    if reason == Some(DictationCopiedReason::SecureInput) {
        return col()
            .key("pill-copied-notice")
            .role("group")
            .label(format!("{SECURE_INPUT_TITLE}. {detail} {SECURE_INPUT_EXPLANATION}"))
            .child(text(SECURE_INPUT_TITLE).font(strong).color(p.text).truncate())
            .child(text(detail).font(t.mini).color(p.text2).truncate());
    }
    col()
        .key("pill-copied-notice")
        .role("group")
        .label(detail.clone())
        .child(text(detail).font(strong).color(p.text).max_lines(2).wrap())
}

/// Render the 280×56 floating dictation pill.
pub fn dictation_pill_view<S: 'static>(
    state: &DictationPillState,
    on_stop: impl Fn(&mut S) + 'static,
    on_retry: impl Fn(&mut S) + 'static,
    on_dismiss: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    dictation_pill_view_with_reveal(state, on_stop, on_retry, on_dismiss, |_: &mut S, _| {}, p, t)
}

/// [`dictation_pill_view`] that reports Retry's hover and focus, so the host can set
/// [`DictationPillState::retry_revealed`] and Retry's label slides out as in React.
pub fn dictation_pill_view_with_reveal<S: 'static>(
    state: &DictationPillState,
    on_stop: impl Fn(&mut S) + 'static,
    on_retry: impl Fn(&mut S) + 'static,
    on_dismiss: impl Fn(&mut S) + 'static,
    on_retry_reveal: impl Fn(&mut S, RetryReveal) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let (dot_color, label) = match &state.stage {
        DictationPillStage::Idle => (p.text3, "Ready".to_string()),
        DictationPillStage::Starting => (p.fill_accent.rest, "Starting…".to_string()),
        DictationPillStage::Listening { preview } => {
            (p.status(Tone::Red).ink, if preview.is_empty() { "Listening…".to_string() } else { preview.clone() })
        }
        DictationPillStage::Transcribing if state.loading_model => (p.fill_accent.rest, "Loading model…".to_string()),
        DictationPillStage::Transcribing => (p.fill_accent.rest, "Transcribing…".to_string()),
        DictationPillStage::Cleaning => (p.fill_accent.rest, "Cleaning up…".to_string()),
        DictationPillStage::Done { label } => (p.status(Tone::Green).ink, label.clone()),
        DictationPillStage::Copied { reason, message } => (p.text2, copied_message(*reason, message.as_deref())),
        DictationPillStage::Error { message, .. } => (p.status(Tone::Red).ink, message.clone()),
    };

    let dot = match &state.stage {
        // A warning, not an error: the transcript is safe on the clipboard.
        DictationPillStage::Copied { reason: Some(DictationCopiedReason::SecureInput), .. } => {
            icon(&lucide::SHIELD_ALERT, 16.0).color(p.status(Tone::Warning).ink)
        }
        DictationPillStage::Copied { .. } => icon(&lucide::CLIPBOARD_COPY, 16.0).color(dot_color),
        _ => el().key("pill-dot").size(8.0, 8.0).circle().fill(dot_color),
    };

    let mut bar = row()
        .key("dictation-pill")
        .role("status")
        .label("Dictation status")
        .size(PILL_WIDTH, PILL_HEIGHT)
        .px(16.0)
        .gap(10.0)
        .items_center()
        .circle()
        .fill(p.popover)
        .child(dot);
    // React `PillErrorNotice`: the reason wraps to two red lines instead of
    // truncating to one, so a transcription error stays readable.
    let label_el = match &state.stage {
        // React `PillErrorNotice`: the pill window is 56 px tall, so a saved failure keeps one
        // line of reason (History has the rest) and any other failure two; the element's label
        // (`title`) holds the whole reason for hover and assistive technology.
        DictationPillStage::Error { message, .. } => {
            let mut notice = col().key("pill-error-notice").label(message.clone()).gap(2.0).child(
                text(label)
                    .key("pill-error-reason")
                    .font(t.mini)
                    .color(p.status(Tone::Red).ink)
                    .max_lines(if state.saved_to_history { 1 } else { 2 })
                    .wrap(),
            );
            if state.saved_to_history {
                notice =
                    notice.child(text("Saved to History").key("pill-saved-to-history").font(t.mini).color(p.text3));
            }
            notice
        }
        DictationPillStage::Copied { reason, .. } => copied_notice(*reason, label, p, t),
        // `LiveTranscriptTail`: the newest words stay in view, older ones slide off the start.
        DictationPillStage::Listening { preview } if !preview.is_empty() => row()
            .key("pill-live-words")
            .role("group")
            .label("Live transcription")
            .justify_end()
            .clip_rounded(0.0)
            .child(text(label).font(t.small).color(p.text).nowrap()),
        _ => text(label).font(t.small).color(p.text).truncate(),
    };
    bar = bar.child(label_el.grow(1.0).min_w(0.0));

    match &state.stage {
        DictationPillStage::Listening { .. } => {
            bar = bar.child(
                Button::new("pill-stop", "Stop")
                    .aria_label("Stop recording")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(move |s: &mut S, _tx| on_stop(s))
                    .build(p, t),
            );
            bar = bar.child(close_button("pill-cancel", "Cancel dictation", on_dismiss, p));
        }
        DictationPillStage::Starting | DictationPillStage::Transcribing | DictationPillStage::Cleaning => {
            bar = bar.child(close_button("pill-cancel", "Cancel dictation", on_dismiss, p));
        }
        // React `PillErrorNotice`: Retry and Dismiss are offered only for a failure the pill can
        // re-run, as two 24 px pill icons (RotateCcw on the accent fill, a quiet X).
        DictationPillStage::Error { retryable: true, .. } => {
            let retry = row()
                .key("pill-retry")
                .role("button")
                .label("Retry")
                .focusable(true)
                .h(24.0)
                .px(5.0)
                .items_center()
                .circle()
                .fill(p.fill_accent.rest)
                .hover_fill(p.fill_accent.hover)
                .focus_fill(p.fill_accent.hover)
                .press_fill(p.fill_accent.active)
                .focus_default(p)
                .child(icon(&lucide::ROTATE_CCW, 14.0).color(p.fill_accent.foreground))
                .on_press(move |s: &mut S| on_retry(s));
            // "Retry" slides out beside the icon on hover or keyboard focus (`max-w-0` →
            // `max-w-12 pl-1 pr-0.5`, `text-mini font-medium`).
            let on_retry_reveal = std::rc::Rc::new(on_retry_reveal);
            let (on_hover, on_focus) = (on_retry_reveal.clone(), on_retry_reveal);
            let mut retry = retry
                .on_hover_change(move |s: &mut S, inside, _tx| on_hover(s, RetryReveal::Hover(inside)))
                .on_focus_change(move |s: &mut S, focused, _tx| on_focus(s, RetryReveal::Focus(focused)));
            if state.retry_revealed {
                retry = retry.child(
                    text("Retry")
                        .key("pill-retry-label")
                        .font(rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..t.mini })
                        .color(p.fill_accent.foreground)
                        .nowrap()
                        .max_w(48.0)
                        .pl(4.0)
                        .pr(2.0)
                        .a11y_hidden(),
                );
            }
            let dismiss = close_button("pill-dismiss", "Dismiss", on_dismiss, p);
            bar = bar.child(row().key("pill-error-actions").items_center().gap(4.0).child(retry).child(dismiss));
        }
        _ => {}
    }
    bar
}

/// The pill's quiet X.
fn close_button<S: 'static>(
    key: &'static str,
    label: &'static str,
    on_press: impl Fn(&mut S) + 'static,
    p: &Pal,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .size(24.0, 24.0)
        .items_center()
        .justify_center()
        .circle()
        .hover_fill(p.control)
        .focus_default(p)
        .color(p.text3)
        .child(icon(&lucide::X, 14.0).color(p.text3))
        .on_press(move |s: &mut S| on_press(s))
}
