//! 280×56 floating dictation pill view (`renderer/pill/pill.tsx`).

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{FocusExt, Pal, ShapeExt, Type};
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
        DictationPillStage::Transcribing => (p.fill_accent.rest, "Transcribing…".to_string()),
        DictationPillStage::Cleaning => (p.fill_accent.rest, "Cleaning up…".to_string()),
        DictationPillStage::Done { label } => (p.status(Tone::Green).ink, label.clone()),
        DictationPillStage::Error { message, .. } => (p.status(Tone::Red).ink, message.clone()),
    };

    let dot = el().key("pill-dot").size(8.0, 8.0).circle().fill(dot_color);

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
            let dismiss = row()
                .key("pill-dismiss")
                .role("button")
                .label("Dismiss")
                .focusable(true)
                .size(24.0, 24.0)
                .items_center()
                .justify_center()
                .circle()
                .hover_fill(p.control)
                .focus_default(p)
                .color(p.text3)
                .child(icon(&lucide::X, 14.0).color(p.text3))
                .on_press(move |s: &mut S| on_dismiss(s));
            bar = bar.child(row().key("pill-error-actions").items_center().gap(4.0).child(retry).child(dismiss));
        }
        _ => {}
    }

    bar
}
