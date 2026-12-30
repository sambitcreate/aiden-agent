//! Floating dictation pill view (`renderer/pill/pill-app.tsx`): a pill as wide as what it says, in
//! the middle of its transparent 280×56 window.

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::activity_mark::{ActivityMark, MarkProps, view as activity_mark};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::{FocusExt, Pal, ShapeExt, Type};
use aiden_voice::paste::DictationCopiedReason;
use rune::{El, col, el, icon, row, text};

/// Exact floating dictation pill dimensions (`renderer/pill`).
pub const PILL_WIDTH: f32 = 280.0;
/// Exact floating dictation pill height.
pub const PILL_HEIGHT: f32 = 56.0;
/// `max-w-[272px]`: the window's width but for the shadow's room.
const PILL_MAX_WIDTH: f32 = 272.0;
/// `WAVEFORM_BARS`: how loud each bar draws the one level the recorder measures. React's bars are
/// the voice's bands, low to high, which speech fills in about this proportion.
const WAVEFORM: [f32; 9] = [1.0, 0.94, 0.86, 0.76, 0.66, 0.56, 0.46, 0.38, 0.3];
/// `WAVEFORM_MIN_PX` and `WAVEFORM_MAX_PX`.
const WAVEFORM_PX: (f32, f32) = (4.0, 22.0);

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
    /// What the coordinator says while it records, in place of the waveform (`recordingHint`).
    pub hint: String,
    /// Seconds recorded so far.
    pub elapsed_seconds: u32,
    /// The paid retry of a saved recording (`fallback-consent`, `fallback`).
    pub saved_audio: SavedAudioRetry,
    /// The transcription waits for an on-device model that is slow to load.
    pub loading_model: bool,
    /// The pointer is over Retry, or it has keyboard focus: its "Retry" label shows beside the
    /// icon (`group-hover` / `group-focus-visible` on `PillErrorNotice`'s Retry).
    pub retry_revealed: bool,
}

/// Where the pill is with sending a saved recording again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SavedAudioRetry {
    /// Nothing to send again.
    #[default]
    No,
    /// Aiden asks first, since it may cost more. Retry agrees, the X declines.
    Asked,
    /// The recording is on its way.
    Running,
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
    if reason == Some(DictationCopiedReason::SecureInput) {
        return col()
            .key("pill-copied-notice")
            .role("group")
            .label(format!("{SECURE_INPUT_TITLE}. {detail} {SECURE_INPUT_EXPLANATION}"))
            .min_w(0.0)
            .max_w(224.0)
            .shrink()
            .child(text(SECURE_INPUT_TITLE).font(t.small_strong).color(p.text).nowrap().truncate())
            .child(text(detail).font(t.mini).color(p.text2).nowrap().truncate());
    }
    col()
        .key("pill-copied-notice")
        .role("group")
        .label(detail.clone())
        .min_w(0.0)
        .max_w(208.0)
        .shrink()
        .child(text(detail).font(t.small_strong).color(p.text).max_lines(2).wrap())
}

/// `formatElapsed`.
fn elapsed(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The recording's bars.
fn waveform(level_percent: u8, p: &Pal) -> El {
    let (low, high) = WAVEFORM_PX;
    let level = f32::from(level_percent.min(100)) / 100.0;
    let bars = WAVEFORM
        .iter()
        .map(|share| el().w(3.0).h(low + level * share * (high - low)).radius(RADII.pill).fill(p.accent));
    row().key("pill-waveform").h(high).items_center().gap(3.0).a11y_hidden().children(bars.collect::<Vec<_>>())
}

/// Text that wraps to two lines at most, for the hint and the retry question.
fn two_lines(words: &str, max_w: f32, p: &Pal, t: &Type) -> El {
    text(words.to_owned())
        .font(t.mini)
        .color(p.text2)
        .label(words.to_owned())
        .min_w(0.0)
        .max_w(max_w)
        .shrink()
        .max_lines(2)
        .wrap()
}

/// Render the floating dictation pill.
pub fn dictation_pill_view<S: 'static>(
    state: &DictationPillState,
    on_retry: impl Fn(&mut S) + 'static,
    on_dismiss: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    dictation_pill_view_with_reveal(state, on_retry, on_dismiss, |_: &mut S, _| {}, false, p, t)
}

/// [`dictation_pill_view`] that reports Retry's hover and focus, so the host can set
/// [`DictationPillState::retry_revealed`] and Retry's label slides out as in React.
pub fn dictation_pill_view_with_reveal<S: 'static>(
    state: &DictationPillState,
    on_retry: impl Fn(&mut S) + 'static,
    on_dismiss: impl Fn(&mut S) + 'static,
    on_retry_reveal: impl Fn(&mut S, RetryReveal) + 'static,
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let window = row()
        .key("dictation-pill")
        .role("status")
        .label("Dictation status")
        .size(PILL_WIDTH, PILL_HEIGHT)
        .items_center()
        .justify_center();
    let bar = row()
        .key("dictation-pill-bar")
        .min_h(40.0)
        .max_w(PILL_MAX_WIDTH)
        .items_center()
        .gap(10.0)
        .radius(RADII.pill)
        .fill(p.popover)
        .px(14.0)
        .py(8.0);
    let bar = p.apply_shadows(bar, p.elevation.popover);
    let [red, green, warning] = p.support.map(|support| support.fill);
    let working = |bar: El, label: &str, on_dismiss| {
        let mark = MarkProps { mark: ActivityMark::HelixCalm, size: 16.0, active: true, level: None };
        bar.child(activity_mark(mark, p.text2, reduced, 0.0))
            .child(text(label.to_owned()).font(t.small).color(p.text2).min_w(0.0).shrink().nowrap().truncate())
            .child(cancel_button("Cancel dictation", on_dismiss, p, t))
    };

    let bar = match &state.stage {
        DictationPillStage::Idle => return window,
        DictationPillStage::Listening { preview } => {
            let heard = if !state.hint.is_empty() {
                two_lines(&state.hint, 192.0, p, t)
            } else if preview.is_empty() {
                waveform(state.level_percent, p)
            } else {
                // `LiveTranscriptTail`: the newest words stay in view, older ones slide off the start.
                row()
                    .key("pill-live-words")
                    .role("group")
                    .label("Live transcription")
                    .min_w(0.0)
                    .max_w(192.0)
                    .shrink()
                    .justify_end()
                    .clip_rounded(0.0)
                    .child(text(preview.clone()).font(t.small).color(p.text).nowrap())
            };
            bar.child(pulsing(el().key("pill-dot").size(8.0, 8.0).circle().fill(red)))
                .child(heard)
                .child(text(elapsed(state.elapsed_seconds)).font(t.mini).color(p.text2).nowrap())
                .child(cancel_button("Cancel dictation", on_dismiss, p, t))
        }
        DictationPillStage::Starting => working(bar, "Starting…", on_dismiss),
        DictationPillStage::Transcribing if state.loading_model => working(bar, "Loading model…", on_dismiss),
        DictationPillStage::Transcribing if state.saved_audio == SavedAudioRetry::Running => {
            working(bar, "Retrying with recorded audio…", on_dismiss)
        }
        DictationPillStage::Transcribing => working(bar, "Finishing transcript…", on_dismiss),
        DictationPillStage::Cleaning => working(bar, "Pasting…", on_dismiss),
        DictationPillStage::Done { label } => bar
            .child(icon(&lucide::CHECK, 16.0).color(green))
            .child(text(label.clone()).font(t.small_strong).color(p.text).nowrap()),
        DictationPillStage::Copied { reason, message } => {
            // A warning, not an error: the transcript is safe on the clipboard.
            let mark = if *reason == Some(DictationCopiedReason::SecureInput) {
                icon(&lucide::SHIELD_ALERT, 16.0).color(warning)
            } else {
                icon(&lucide::CLIPBOARD_COPY, 16.0).color(p.text2)
            };
            bar.child(mark).child(copied_notice(*reason, copied_message(*reason, message.as_deref()), p, t))
        }
        DictationPillStage::Error { message, .. } if state.saved_audio == SavedAudioRetry::Asked => bar
            .child(two_lines(message, 144.0, p, t))
            .child(
                Button::new("pill-retry", "Retry")
                    .variant(Variant::Accent)
                    .size(Size::Small)
                    .on_press(move |s: &mut S, _| on_retry(s))
                    .build(p, t),
            )
            .child(cancel_button("Cancel paid Gemini retry", on_dismiss, p, t)),
        DictationPillStage::Error { message, retryable } => {
            // The pill window is 56 px tall, so a saved failure keeps one line of reason (History
            // has the rest) and any other failure two; the element's label (`title`) holds the
            // whole reason for hover and assistive technology.
            let mut notice = col()
                .key("pill-error-notice")
                .label(message.clone())
                .help(message.clone())
                .min_w(0.0)
                .shrink()
                .gap(2.0)
                .child(
                    text(message.clone())
                        .key("pill-error-reason")
                        .font(t.mini)
                        .color(red)
                        .max_lines(if state.saved_to_history { 1 } else { 2 })
                        .wrap(),
                );
            if state.saved_to_history {
                notice =
                    notice.child(text("Saved to History").key("pill-saved-to-history").font(t.mini).color(p.text3));
            }
            let bar = bar.child(notice);
            if *retryable {
                bar.child(retry_actions(state.retry_revealed, on_retry, on_dismiss, on_retry_reveal, p, t))
            } else {
                bar
            }
        }
    };
    window.child(bar)
}

/// `PillErrorNotice`'s Retry and Dismiss, offered only for a failure the pill can re-run: two
/// 24 px pill icons (RotateCcw on the accent fill, a quiet X).
fn retry_actions<S: 'static>(
    revealed: bool,
    on_retry: impl Fn(&mut S) + 'static,
    on_dismiss: impl Fn(&mut S) + 'static,
    on_retry_reveal: impl Fn(&mut S, RetryReveal) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    // "Retry" slides out beside the icon on hover or keyboard focus (`max-w-0` →
    // `max-w-12 pl-1 pr-0.5`, `text-mini font-medium`).
    let on_retry_reveal = std::rc::Rc::new(on_retry_reveal);
    let (on_hover, on_focus) = (on_retry_reveal.clone(), on_retry_reveal);
    let mut retry = row()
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
        .on_press(move |s: &mut S| on_retry(s))
        .on_hover_change(move |s: &mut S, inside, _tx| on_hover(s, RetryReveal::Hover(inside)))
        .on_focus_change(move |s: &mut S, focused, _tx| on_focus(s, RetryReveal::Focus(focused)));
    if revealed {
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
        .child(icon(&lucide::X, 14.0).color(p.text3))
        .on_press(move |s: &mut S| on_dismiss(s));
    row().key("pill-error-actions").items_center().gap(4.0).child(retry).child(dismiss)
}

/// `cancelDictationButton`.
fn cancel_button<S: 'static>(label: &'static str, on_press: impl Fn(&mut S) + 'static, p: &Pal, t: &Type) -> El {
    Button::new("pill-cancel", label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::X)
        .icon_only()
        .icon_size(14.0)
        .tint(p.text3)
        .hover_tint(p.text)
        .on_press(move |s: &mut S, _| on_press(s))
        .build(p, t)
}
