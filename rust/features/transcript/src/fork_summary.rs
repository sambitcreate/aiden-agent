//! The fork's "What happened after this point" card (`renderer/components/fork-summary-card.tsx`).
//!
//! Sits after the last copied message in a forked chat and follows the summary from
//! `pending` to `ready` or `failed`. Uses only `aiden-theme` / `aiden-ui` tokens and components.

use aiden_markdown::{ChatMarkdown, MarkdownTheme};
use aiden_ui::ShapeExt as _;
use aiden_ui::activity_mark::{self, ActivityMark, MarkProps};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::focus::RING_WIDTH;
use rune::{El, LiveRegion, col, icon, row, text};

/// Title of the fork summary card.
pub const FORK_SUMMARY_TITLE: &str = "What happened after this point";
/// Status line while the summary is being generated.
pub const FORK_SUMMARY_PENDING_STATUS: &str = "Summarizing the original chat\u{2026}";
/// Default error line when no specific error message was recorded.
pub const FORK_SUMMARY_DEFAULT_ERROR: &str = "The summary could not be generated.";
/// Subtitle on a settled ready summary.
pub const FORK_SUMMARY_READY_SUBTITLE: &str = "The model sees this summary. None of it happened in this chat.";

/// Lifecycle state of a fork summary (`ChatForkSummaryState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkSummaryState {
    Pending,
    Ready,
    Failed,
}

/// File lists attached to a ready fork summary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForkSummaryFiles {
    pub read: Vec<String>,
    pub modified: Vec<String>,
}

/// Fork summary data rendered by [`view`] (`ChatForkSummaryV1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkSummary {
    pub state: ForkSummaryState,
    pub after_message_id: String,
    pub instructions: Option<String>,
    pub text: Option<String>,
    pub files: Option<ForkSummaryFiles>,
    pub error: Option<String>,
}

/// Action triggered by one of the card's controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkSummaryAction {
    Cancel,
    Retry,
    Skip,
    ToggleOpen,
}

/// Rendering options for [`view`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ForkSummaryCardOptions {
    /// A summary action is in flight; action buttons wait for it.
    pub busy: bool,
    /// Whether a ready summary is expanded.
    pub open: bool,
    /// Clock time in seconds for the pending activity mark.
    pub now_s: f64,
}

fn callout(key: &str, theme: &MarkdownTheme) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .padding(12.0)
        .radius(aiden_theme::generated::RADII.card)
        .fill(theme.pal.well)
}

fn focus_line(instructions: Option<&str>, theme: &MarkdownTheme) -> Option<El> {
    let text_val = instructions.filter(|s| !s.is_empty())?;
    Some(text(format!("Focus: {text_val}")).font(theme.ty.small).color(theme.pal.text3).wrap())
}

fn file_list(label: &str, paths: &[String], theme: &MarkdownTheme) -> Option<El> {
    if paths.is_empty() {
        return None;
    }
    let mut list = col().role("list").label(format!("{label} files")).mt(2.0).min_w(0.0).gap(2.0);
    for item in paths {
        list = list.child(
            text(item.clone())
                .role("listitem")
                .font(theme.ty.mini.mono())
                .color(theme.pal.text2)
                .truncate()
                .selectable(true),
        );
    }
    Some(col().min_w(0.0).child(text(label.to_owned()).font(theme.ty.small_strong).color(theme.pal.text2)).child(list))
}

/// Renders the `ForkSummaryCard` (`pending`, `failed`, or `ready`).
pub fn view<S: 'static>(
    summary: &ForkSummary,
    options: ForkSummaryCardOptions,
    theme: &MarkdownTheme,
    on_action: impl Fn(&mut S, ForkSummaryAction, &mut rune::Tx) + Clone + 'static,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let key = format!("fork-summary-{}", summary.after_message_id);

    match summary.state {
        ForkSummaryState::Pending => {
            let on_cancel = on_action;
            let mark = activity_mark::view(
                MarkProps { mark: ActivityMark::HelixTwist, size: 14.0, active: true, level: None },
                p.text3,
                theme.reduced_motion,
                options.now_s,
            );
            let header = row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    row().min_w(0.0).items_center().gap(8.0).child(mark).child(
                        col().min_w(0.0).child(text(FORK_SUMMARY_TITLE).font(t.small_strong).color(p.text)).child(
                            text(FORK_SUMMARY_PENDING_STATUS)
                                .role("status")
                                .live_region(LiveRegion::Polite)
                                .font(t.small)
                                .color(p.text2),
                        ),
                    ),
                )
                .child(
                    Button::<S>::new(format!("{key}-cancel"), "Cancel")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .disabled(options.busy)
                        .reduced(theme.reduced_motion)
                        .on_press(move |s, tx| on_cancel(s, ForkSummaryAction::Cancel, tx))
                        .build(p, t),
                );
            let mut card = callout(&key, theme).role("region").label(FORK_SUMMARY_TITLE).busy(true).child(header);
            if let Some(focus) = focus_line(summary.instructions.as_deref(), theme) {
                card = card.child(focus);
            }
            card
        }
        ForkSummaryState::Failed => {
            let on_retry = on_action.clone();
            let on_skip = on_action;
            let err_msg = summary.error.as_deref().unwrap_or(FORK_SUMMARY_DEFAULT_ERROR);
            let alert = format!("{err_msg} Messages you send wait until you retry or continue without it.");
            let mut card =
                callout(&key, theme).child(text(FORK_SUMMARY_TITLE).font(t.small_strong).color(p.text)).child(
                    text(alert).role("alert").live_region(LiveRegion::Assertive).font(t.small).color(p.text2).wrap(),
                );
            if let Some(focus) = focus_line(summary.instructions.as_deref(), theme) {
                card = card.child(focus);
            }
            card.child(
                row()
                    .mt(4.0)
                    .flex_wrap()
                    .items_center()
                    .gap(8.0)
                    .child(
                        Button::<S>::new(format!("{key}-retry"), "Retry")
                            .size(Size::Small)
                            .disabled(options.busy)
                            .reduced(theme.reduced_motion)
                            .on_press(move |s, tx| on_retry(s, ForkSummaryAction::Retry, tx))
                            .build(p, t),
                    )
                    .child(
                        Button::<S>::new(format!("{key}-skip"), "Continue without summary")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .disabled(options.busy)
                            .reduced(theme.reduced_motion)
                            .on_press(move |s, tx| on_skip(s, ForkSummaryAction::Skip, tx))
                            .build(p, t),
                    ),
            )
        }
        ForkSummaryState::Ready => {
            let body_key = format!("{key}-body");
            let on_toggle = on_action;
            let chevron = icon(&aiden_icons::lucide::CHEVRON_RIGHT, 14.0)
                .color(p.text3)
                .a11y_hidden()
                .rotate(if options.open { std::f32::consts::FRAC_PI_2 } else { 0.0 });
            let mut toggle = row()
                .key(format!("{key}-toggle"))
                .role("button")
                .label(FORK_SUMMARY_TITLE)
                .focusable(true)
                .expanded(options.open)
                .items_center()
                .gap(6.0)
                .px(4.0)
                .py(2.0)
                .button_shape()
                .hover_fill(p.list_hover)
                .focus_ring(RING_WIDTH, 2.0, p.focus_ring)
                .on_press(move |s: &mut S, tx: &mut rune::Tx| on_toggle(s, ForkSummaryAction::ToggleOpen, tx))
                .child(chevron)
                .child(text(FORK_SUMMARY_TITLE).font(t.small_strong_plain).color(p.text));
            if options.open {
                toggle = toggle.controls(body_key.clone());
            }

            let mut card = callout(&key, theme)
                .child(toggle)
                .child(text(FORK_SUMMARY_READY_SUBTITLE).font(t.small).color(p.text2).wrap());

            if options.open {
                let mut body = col().key(body_key).mt(4.0).min_w(0.0).gap(8.0);
                if let Some(focus) = focus_line(summary.instructions.as_deref(), theme) {
                    body = body.child(focus);
                }
                let md =
                    ChatMarkdown::<S>::new(format!("{key}-md"), summary.text.clone().unwrap_or_default()).build(theme);
                body = body.child(md);
                if let Some(files) = summary.files.as_ref() {
                    if let Some(read_list) = file_list("Read", &files.read, theme) {
                        body = body.child(read_list);
                    }
                    if let Some(mod_list) = file_list("Modified", &files.modified, theme) {
                        body = body.child(mod_list);
                    }
                }
                card = card.child(body);
            }
            card
        }
    }
}
