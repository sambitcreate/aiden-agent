//! Live output of a `run_command` step, on demand: the trail row's disclosure and its panel
//! (`CommandOutputPanel` and `TrailRow`, `renderer/components/activity-feed.tsx`).
//!
//! An open panel holds its subscription ([`CommandOutputSubscription`]); dropping the panel, for
//! whatever reason, ends it. The host queues the frames and hands them to
//! [`crate::TranscriptUi::apply_command_output_frame`].

use std::any::Any;
use std::rc::Rc;

use aiden_markdown::MarkdownTheme;
use aiden_shared::command_output::{
    CommandOutputFrame, CommandOutputSnapshot, CommandOutputStatus, CommandOutputViewState, MAX_COMMAND_TAIL_BYTES,
    apply_command_output_frame, apply_command_output_snapshot, empty_command_output_label,
    initial_command_output_view_state,
};
use rune::{El, ScrollSpec, col, icon, row, text};

use crate::activity_feed::CommandRef;
use crate::host::TranscriptHost;

pub const SHOW_COMMAND_OUTPUT: &str = "Show command output";
pub const HIDE_COMMAND_OUTPUT: &str = "Hide command output";
pub const OUTPUT_TRUNCATED: &str = "Showing latest output (truncated)";
pub const OUTPUT_EVICTED: &str = "Live output buffer was evicted.";
/// `max-h-48`.
pub const OUTPUT_MAX_H: f32 = 192.0;

/// What the host answers when a panel opens.
#[derive(Clone)]
pub struct CommandOutputSubscription {
    /// Names the panel in the frames that follow; unique in the process.
    pub id: u64,
    pub snapshot: CommandOutputSnapshot,
    /// Ends the subscription when it is dropped.
    pub guard: Option<Rc<dyn Any>>,
}

impl CommandOutputSubscription {
    /// The host has no live output.
    pub fn unavailable() -> Self {
        let snapshot = CommandOutputSnapshot {
            status: CommandOutputStatus::Unavailable,
            text: String::new(),
            truncated: false,
            finished: true,
        };
        Self { id: 0, snapshot, guard: None }
    }
}

/// One open panel.
#[derive(Clone)]
pub struct CommandOutputPanelUi {
    pub output: CommandOutputViewState,
    /// Raises with every frame, so that only this panel's row draws again.
    pub revision: u64,
    subscription: CommandOutputSubscription,
}

impl CommandOutputPanelUi {
    fn new(subscription: CommandOutputSubscription) -> Self {
        let initial = initial_command_output_view_state();
        let output = apply_command_output_snapshot(&initial, &subscription.snapshot, MAX_COMMAND_TAIL_BYTES);
        Self { output, revision: 0, subscription }
    }

    /// Tells this opening of the panel from an earlier one.
    pub fn id(&self) -> u64 {
        self.subscription.id
    }

    /// Takes the next frame of the subscription `id`; `false` when it is not this panel's.
    pub(crate) fn apply(&mut self, id: u64, frame: &CommandOutputFrame) -> bool {
        if self.subscription.guard.is_none() || self.subscription.id != id {
            return false;
        }
        self.output = apply_command_output_frame(&self.output, frame, MAX_COMMAND_TAIL_BYTES);
        self.revision += 1;
        true
    }
}

/// The row's disclosure button.
pub fn toggle_key(feed_key: &str, step_id: &str) -> String {
    format!("{feed_key}-trail-{step_id}-output-toggle")
}

/// The panel, and its state in [`crate::TranscriptUi::command_outputs`].
pub fn panel_key(feed_key: &str, step_id: &str) -> String {
    format!("{feed_key}-trail-{step_id}-output")
}

/// The panel's scrolling box. It has a key of its own, because a notice may appear above it while a
/// person reads: a box known by its place would start at the top again.
pub fn scroll_key(feed_key: &str, step_id: &str) -> String {
    format!("{}-scroll", panel_key(feed_key, step_id))
}

/// The panel's text (`data-testid="command-output-text"`).
pub fn text_key(feed_key: &str, step_id: &str) -> String {
    format!("{}-text", panel_key(feed_key, step_id))
}

/// The chevron in front of a `run_command` row.
pub(crate) fn toggle<H: TranscriptHost + 'static>(
    feed_key: &str,
    step_id: &str,
    command: &CommandRef,
    open: bool,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let panel = panel_key(feed_key, step_id);
    let command = command.clone();
    row()
        .key(toggle_key(feed_key, step_id))
        .role("button")
        .focusable(true)
        .expanded(open)
        .label(if open { HIDE_COMMAND_OUTPUT } else { SHOW_COMMAND_OUTPUT })
        .mt(2.0)
        .padding(2.0)
        .radius(aiden_theme::generated::RADII.control)
        .hover_fill(p.list_hover)
        .hover_group_pointer()
        .items_center()
        .justify_center()
        .child(
            icon(&aiden_icons::lucide::CHEVRON_RIGHT, 12.0)
                .color(p.text3)
                .group_color(p.text2)
                .a11y_hidden()
                .rotate(if open { std::f32::consts::FRAC_PI_2 } else { 0.0 }),
        )
        .on_press(move |h: &mut H, _: &mut rune::Tx| {
            if h.transcript_ui_mut().command_outputs.remove(&panel).is_none() {
                let subscription = h.subscribe_command_output(&command.stream_id, &command.tool_call_id);
                h.transcript_ui_mut().command_outputs.insert(panel.clone(), CommandOutputPanelUi::new(subscription));
            }
        })
        .press_on_return()
}

/// The open panel.
pub(crate) fn panel(feed_key: &str, step_id: &str, output: &CommandOutputViewState, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let mut panel = col()
        .key(panel_key(feed_key, step_id))
        .mt(4.0)
        .mb(6.0)
        .min_w(0.0)
        .w_full()
        .radius(aiden_theme::generated::RADII.control)
        .fill(p.list_hover)
        .px(10.0)
        .py(6.0);
    let notice = |words: &'static str| text(words).font(t.mini).color(p.text3).mb(4.0);
    if output.truncated {
        panel = panel.child(notice(OUTPUT_TRUNCATED));
    }
    if output.status == CommandOutputStatus::Evicted {
        panel = panel.child(notice(OUTPUT_EVICTED));
    }
    let shown = if output.text.is_empty() {
        empty_command_output_label(output).to_owned()
    } else {
        // As in a browser's `<pre>`, the line break that ends the output starts no line of its own.
        let text = output.text.as_str();
        text.strip_suffix("\r\n").or_else(|| text.strip_suffix('\n')).unwrap_or(text).to_owned()
    };
    let mono = rune::TextStyle { size: t.mini.size, line_height: t.mini.line_height, ..t.code };
    let body = text(shown).key(text_key(feed_key, step_id)).font(mono).color(p.text2).wrap().selectable(true);
    let key = scroll_key(feed_key, step_id);
    panel.child(col().key(key).scroll(ScrollSpec::default()).max_h(OUTPUT_MAX_H).min_w(0.0).w_full().child(body))
}
