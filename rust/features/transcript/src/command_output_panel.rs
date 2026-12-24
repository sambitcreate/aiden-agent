//! On-demand live command output disclosure toggle and bounded output panel inside `ActivityFeed`
//! (`CommandOutputPanel` and `TrailRow` in `renderer/components/activity-feed.tsx`, `#1157`).

use aiden_markdown::MarkdownTheme;
use aiden_shared::command_output::{
    CommandOutputStatus, CommandOutputViewState, empty_command_output_label, is_valid_command_tool_call_id,
};
use rune::{El, col, icon, row, scroll, text};

use crate::host::TranscriptHost;

/// Whether a trail step supports expanding live command output (`canInspectOutput`).
pub fn can_inspect_command_output(stream_id: &str, tool_name: Option<&str>, tool_call_id: Option<&str>) -> bool {
    !stream_id.is_empty()
        && tool_name == Some("run_command")
        && tool_call_id.is_some_and(is_valid_command_tool_call_id)
}

/// Stable Rune key for the `run_command` row's expand/collapse chevron button.
pub fn toggle_key(feed_key: &str, step_id: &str) -> String {
    format!("{feed_key}-trail-{step_id}-output-toggle")
}

/// Stable Rune key for the expanded command output panel container.
pub fn panel_key(feed_key: &str, step_id: &str) -> String {
    format!("{feed_key}-trail-{step_id}-output-panel")
}

/// Stable Rune key for the command output text node (`data-testid="command-output-text"`).
pub fn text_key(feed_key: &str, step_id: &str) -> String {
    format!("{feed_key}-trail-{step_id}-output-text")
}

/// Expand/collapse chevron button rendered beside a `run_command` trail row.
pub fn command_output_toggle<H: TranscriptHost + 'static>(
    feed_key: &str,
    step_id: &str,
    stream_id: String,
    tool_call_id: String,
    expanded: bool,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let label = if expanded { "Hide command output" } else { "Show command output" };
    row()
        .key(toggle_key(feed_key, step_id))
        .role("button")
        .focusable(true)
        .expanded(expanded)
        .label(label)
        .mt(2.0)
        .p(2.0)
        .radius(aiden_theme::generated::RADII.control)
        .hover_fill(p.list_hover)
        .items_center()
        .justify_center()
        .child(
            icon(&aiden_icons::lucide::CHEVRON_RIGHT, 12.0)
                .color(p.text3)
                .a11y_hidden()
                .rotate(if expanded { std::f32::consts::FRAC_PI_2 } else { 0.0 }),
        )
        .on_press(move |h: &mut H, _tx: &mut rune::Tx| {
            let pair = (stream_id.clone(), tool_call_id.clone());
            let ui = h.transcript_ui_mut();
            let now_expanded = if ui.expanded_command_outputs.remove(&pair) {
                false
            } else {
                ui.expanded_command_outputs.insert(pair);
                true
            };
            if now_expanded {
                h.subscribe_command_output(&stream_id, &tool_call_id);
            } else {
                h.unsubscribe_command_output(&stream_id, &tool_call_id);
            }
        })
}

/// Bounded scrollable monospace command output panel shown when a `run_command` row is expanded.
pub fn command_output_panel(
    feed_key: &str,
    step_id: &str,
    output: &CommandOutputViewState,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let mut box_el = col()
        .key(panel_key(feed_key, step_id))
        .mt(4.0)
        .mb(6.0)
        .min_w(0.0)
        .w_full()
        .radius(aiden_theme::generated::RADII.control)
        .fill(p.list_hover)
        .px(10.0)
        .py(6.0);

    if output.truncated {
        box_el = box_el.child(text("Showing latest output (truncated)").font(t.mini).color(p.text3).mb(4.0));
    }
    if output.status == CommandOutputStatus::Evicted {
        box_el = box_el.child(text("Live output buffer was evicted.").font(t.mini).color(p.text3).mb(4.0));
    }

    let body_text = if output.text.is_empty() {
        empty_command_output_label(output).to_owned()
    } else {
        output.text.clone()
    };
    let mono = rune::TextStyle { size: t.mini.size, line_height: t.mini.line_height, ..t.code };
    let pre = text(body_text).key(text_key(feed_key, step_id)).font(mono).color(p.text2).wrap();
    box_el = box_el.child(scroll().max_h(192.0).min_w(0.0).w_full().child(pre));
    box_el
}
