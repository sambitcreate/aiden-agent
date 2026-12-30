//! Live app frame error card (`renderer/design/app-frame-error-card.tsx`, Phase 4b, S158/S160/S179).
//!
//! Renders plain text inside the soft danger surface (`Tone::Red`) with no decorative border.
//! Long messages (> 240 chars) start clamped to 6 lines with a "Show all" / "Show less" toggle
//! that resets automatically whenever a different message replaces the error.

use aiden_core::utf16_len;
use aiden_design_core::app_frame_errors::DesignAppFrameError;
use aiden_design_core::design_app::{DesignAppLogLines, last_log_lines};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{FocusExt, Pal, Type};
use rune::{El, ScrollSpec, col, row, text};

/// Messages longer than this many UTF-16 code units start clamped to six lines with "Show all".
pub const ERROR_CARD_CLAMP_CHARS: usize = 240;

/// Element key for the error message text node.
pub const ERROR_CARD_MESSAGE_KEY: &str = "app-frame-error-message";
/// Element key for the "Show all" / "Show less" clamp toggle button.
pub const ERROR_CARD_TOGGLE_KEY: &str = "app-frame-error-toggle";
/// Element key for the server output log region.
pub const ERROR_CARD_LOGS_KEY: &str = "app-frame-error-logs";

/// Byte-cursor log read payload (`DesignAppLogs`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesignAppLogs {
    /// Run identifier returned by `designApp:logs`.
    pub run: Option<String>,
    /// Log chunk text.
    pub text: String,
    /// Byte offset where `text` starts.
    pub from: usize,
    /// Byte offset after `text`.
    pub next: usize,
    /// Total byte length currently stored.
    pub end: usize,
    /// True if earlier output was dropped by the ring buffer.
    pub truncated: bool,
}

/// Query options sent to `designApp:logs` / `designApp:boardLogs`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesignAppLogsQuery {
    /// Run identifier pinned after the first read.
    pub run: Option<String>,
    /// Byte cursor to read after.
    pub after: usize,
}

/// Reads the last output lines of a crashed app server (`readLastLogLines` in `app-error-chips.ts`).
///
/// Reads once from `after: 0`; if `next < end`, reads a second time from the last 16 KiB with `run`.
pub fn read_last_log_lines<F>(mut fetch: F) -> Vec<String>
where
    F: FnMut(DesignAppLogsQuery) -> Option<DesignAppLogs>,
{
    let Some(first) = fetch(DesignAppLogsQuery { run: None, after: 0 }) else {
        return Vec::new();
    };
    if first.next >= first.end {
        return last_log_lines(&first.text, first.truncated || first.from > 0);
    }
    let after = first.end.saturating_sub(DesignAppLogLines::TOTAL_BYTES);
    let Some(second) = fetch(DesignAppLogsQuery { run: first.run, after }) else {
        return Vec::new();
    };
    last_log_lines(&second.text, second.truncated || second.from > 0)
}

/// Source-resolution state for a page error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorCardSource {
    /// Still resolving in main.
    Pending,
    /// Resolved relative source location (e.g. `src/Probe.tsx:12`).
    Found(String),
    /// Main found no matching file in the app.
    Missing,
}

/// Dev-server output state for a server error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorCardLogs {
    /// Output is loading.
    Loading,
    /// Last output lines captured from the dev server.
    Lines(Vec<String>),
    /// Attached server whose output Aiden cannot observe.
    Unseen,
}

/// Interactive state for [`app_frame_error_card`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppFrameErrorCardState {
    /// Message text currently expanded via "Show all"; another message starts clamped again.
    pub expanded_message: Option<String>,
}

impl AppFrameErrorCardState {
    /// Whether `message` is currently expanded.
    #[must_use]
    pub fn is_expanded(&self, message: &str) -> bool {
        self.expanded_message.as_deref() == Some(message)
    }

    /// Toggles expansion for `message`.
    pub fn toggle_expanded(&mut self, message: &str) {
        if self.is_expanded(message) {
            self.expanded_message = None;
        } else {
            self.expanded_message = Some(message.to_owned());
        }
    }
}

/// Host callbacks wired to [`app_frame_error_card`] buttons.
pub trait AppFrameErrorCardHost {
    /// Returns the card's mutable state.
    fn error_card_state_mut(&mut self) -> &mut AppFrameErrorCardState;
    /// "Fix with Aiden" pressed.
    fn on_fix(&mut self);
    /// "Copy" pressed.
    fn on_copy(&mut self);
    /// "Show page" pressed (page and load errors).
    fn on_show_page(&mut self) {}
    /// "Reload" pressed (load errors).
    fn on_reload(&mut self) {}
    /// "Retry" pressed (server errors).
    fn on_retry(&mut self) {}
}

/// Inputs for rendering [`app_frame_error_card`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppFrameErrorCardProps<'a> {
    /// Structured frame error.
    pub error: &'a DesignAppFrameError,
    /// Page error source resolution status.
    pub source: Option<&'a ErrorCardSource>,
    /// Server error output lines status.
    pub logs: Option<&'a ErrorCardLogs>,
    /// Whether "Show page" is offered (page and load errors).
    pub has_show_page: bool,
    /// Whether "Reload" is offered (load errors).
    pub has_reload: bool,
    /// Whether "Retry" is offered (server errors).
    pub has_retry: bool,
}

/// Heading text for each [`DesignAppFrameError`] origin.
#[must_use]
pub fn error_card_heading(error: &DesignAppFrameError) -> &'static str {
    match error {
        DesignAppFrameError::Page { .. } => "Error in this page",
        DesignAppFrameError::Load { .. } => "The page didn't load",
        DesignAppFrameError::Server { .. } => "The app's dev server stopped",
    }
}

/// Message text carried by a [`DesignAppFrameError`].
#[must_use]
pub fn error_card_message(error: &DesignAppFrameError) -> &str {
    match error {
        DesignAppFrameError::Page { message, .. }
        | DesignAppFrameError::Load { message }
        | DesignAppFrameError::Server { message, .. } => message.as_str(),
    }
}

/// Whether `error`'s message is currently visually clamped (long and not expanded).
#[must_use]
pub fn is_error_card_clamped(error: &DesignAppFrameError, state: &AppFrameErrorCardState) -> bool {
    let message = error_card_message(error);
    utf16_len(message) > ERROR_CARD_CLAMP_CHARS && !state.is_expanded(message)
}

/// Renders the live app frame error card using `aiden-ui` tokens and shared `Button` primitives.
#[must_use]
pub fn app_frame_error_card<H: AppFrameErrorCardHost + 'static>(
    props: &AppFrameErrorCardProps<'_>,
    state: &AppFrameErrorCardState,
    p: &Pal,
    t: &Type,
) -> El {
    let heading = error_card_heading(props.error);
    let message = error_card_message(props.error);
    let is_long = utf16_len(message) > ERROR_CARD_CLAMP_CHARS;
    let expanded = state.is_expanded(message);
    let clamped = is_long && !expanded;
    let more = match props.error {
        DesignAppFrameError::Page { more, .. } => *more,
        DesignAppFrameError::Load { .. } | DesignAppFrameError::Server { .. } => 0,
    };

    let mut message_el = text(message.to_owned()).key(ERROR_CARD_MESSAGE_KEY).font(t.small).color(p.text).wrap();
    if clamped {
        message_el = message_el.max_lines(6);
    }

    let mut card = col()
        .key("app-frame-error-card")
        .role("group")
        .label(heading)
        .w_full()
        .max_w(448.0)
        .gap(8.0)
        .padding(12.0)
        .radius(RADII.button)
        .fill(p.status(Tone::Red).surface)
        .child(text(heading).key("app-frame-error-heading").font(t.strong_plain).color(p.text).wrap())
        .child(message_el);

    if is_long {
        let msg_for_toggle = message.to_owned();
        let toggle_label = if expanded { "Show less" } else { "Show all" };
        card = card.child(
            Button::<H>::new(ERROR_CARD_TOGGLE_KEY, toggle_label)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .expanded(expanded)
                .on_press(move |h: &mut H, _| {
                    h.error_card_state_mut().toggle_expanded(&msg_for_toggle);
                })
                .build(p, t),
        );
    }

    if more > 0 {
        card = card.child(text(format!("+{more} more")).font(t.small).color(p.text2));
    }

    if matches!(props.error, DesignAppFrameError::Page { .. }) {
        match props.source {
            Some(ErrorCardSource::Found(source_text)) => {
                card = card.child(text(source_text.clone()).font(t.code).color(p.text2).wrap());
            }
            Some(ErrorCardSource::Missing) => {
                card = card.child(text("Source not found in the app's files.").font(t.small).color(p.text2).wrap());
            }
            Some(ErrorCardSource::Pending) | None => {}
        }
    }

    if matches!(props.error, DesignAppFrameError::Server { .. }) {
        match props.logs {
            Some(ErrorCardLogs::Lines(lines)) if !lines.is_empty() => {
                let log_fill = p.popover.alpha(p.popover.a * 0.6);
                let mut region = col()
                    .key(ERROR_CARD_LOGS_KEY)
                    .role("region")
                    .label("Last output")
                    .focusable(true)
                    .focus_default(p)
                    .max_h(160.0)
                    .padding(8.0)
                    .radius(RADII.button)
                    .fill(log_fill)
                    .scroll(ScrollSpec::default());
                for (index, line) in lines.iter().enumerate() {
                    region = region.child(
                        text(line.clone()).key(format!("app-frame-error-log-{index}")).font(t.code).color(p.text2),
                    );
                }
                card = card.child(region);
            }
            Some(ErrorCardLogs::Unseen) => {
                card = card.child(text("Aiden can't see this server's output.").font(t.small).color(p.text2).wrap());
            }
            Some(ErrorCardLogs::Lines(_) | ErrorCardLogs::Loading) | None => {}
        }
    }

    if matches!(props.error, DesignAppFrameError::Page { .. }) {
        card = card.child(text("Reported by the page.").font(t.small).color(p.text2));
    }

    let mut actions = row()
        .key("app-frame-error-actions")
        .flex_wrap()
        .gap(8.0)
        .pt(4.0)
        .child(
            Button::<H>::new("app-frame-error-fix", "Fix with Aiden")
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(|h: &mut H, _| h.on_fix())
                .build(p, t),
        )
        .child(
            Button::<H>::new("app-frame-error-copy", "Copy")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(|h: &mut H, _| h.on_copy())
                .build(p, t),
        );

    if props.has_reload && matches!(props.error, DesignAppFrameError::Load { .. }) {
        actions = actions.child(
            Button::<H>::new("app-frame-error-reload", "Reload")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(|h: &mut H, _| h.on_reload())
                .build(p, t),
        );
    }

    if props.has_show_page && !matches!(props.error, DesignAppFrameError::Server { .. }) {
        actions = actions.child(
            Button::<H>::new("app-frame-error-show-page", "Show page")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(|h: &mut H, _| h.on_show_page())
                .build(p, t),
        );
    }

    if props.has_retry && matches!(props.error, DesignAppFrameError::Server { .. }) {
        actions = actions.child(
            Button::<H>::new("app-frame-error-retry", "Retry")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(|h: &mut H, _| h.on_retry())
                .build(p, t),
        );
    }

    card.child(actions)
}
