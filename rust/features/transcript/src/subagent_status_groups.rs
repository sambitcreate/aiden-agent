//! `SubagentStatusGroups` (`renderer/components/subagent-status-groups.tsx`): Quick View's expanded
//! Subagents detail. Every run in the chat, grouped by outcome; completed runs stay folded behind
//! one disclosure row.

use std::collections::{BTreeMap, BTreeSet};

use aiden_composer_core::context_pressure::format_context_token_count;
use aiden_markdown::MarkdownTheme;
use aiden_subagents::wire::SubagentRunSnapshot;
use aiden_theme::generated::RADII;
use aiden_transcript_core::subagent_view::{
    SubagentRunStatusGroupId, SubagentRunView, SubagentViewState, group_subagent_runs_by_status, snapshot_fields,
    subagent_role_label, subagent_stoppable_snapshot,
};
use aiden_transcript_core::subagent_view_state::subagent_elapsed_label;
use aiden_ui::ShapeExt as _;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use rune::{El, Tx, col, el, icon, row, text};

use crate::subagent_chips::subagent_mark;

/// Element key of a run row (`[data-subagent-run-id]`).
pub fn status_group_run_key(run_id: &str) -> String {
    format!("subagent-status-run:{run_id}")
}

/// Element key of a run's Stop button.
pub fn status_group_stop_key(run_id: &str) -> String {
    format!("subagent-status-stop:{run_id}")
}

/// Element key of the folded Done disclosure.
pub const STATUS_GROUPS_DONE_TOGGLE_KEY: &str = "subagent-status-done-toggle";

/// What the groups need from their host (`SubagentStatusGroupsProps`).
pub trait SubagentStatusGroupsHost: 'static {
    /// Whether the Done group is unfolded (`completedOpen`).
    fn status_groups_completed_open(&self) -> bool;
    fn set_status_groups_completed_open(&mut self, open: bool);
    /// `onOpen(runId, trigger)`.
    fn status_groups_open(&mut self, run_id: &str, trigger_key: &str, tx: &mut Tx);
    /// `onStop(run)`: failures are the host's stop-pending state to present.
    fn status_groups_stop(&mut self, run: SubagentRunSnapshot, tx: &mut Tx);
}

/// Inputs to [`view`].
pub struct SubagentStatusGroupsProps<'a> {
    pub runs: &'a [SubagentRunView],
    /// Runs whose Stop request is in flight.
    pub stop_pending_run_ids: &'a BTreeSet<String>,
    /// The last Stop failure per run.
    pub stop_errors: &'a BTreeMap<String, String>,
    /// `useNowSecond`: the clock the elapsed labels read.
    pub now_ms: f64,
    pub completed_open: bool,
}

fn secondary_line(run: &SubagentRunView) -> (String, bool) {
    let f = run.snapshot.as_ref().map(snapshot_fields);
    if let Some(error) = f.and_then(|f| f.error).map(str::trim).filter(|e| !e.is_empty()) {
        return (error.to_owned(), true);
    }
    if let Some(activity) = f.and_then(|f| f.activity).map(str::trim).filter(|a| !a.is_empty()) {
        return (activity.to_owned(), false);
    }
    if run.state == SubagentViewState::Completed
        && let Some(f) = f
    {
        return (format!("Finished · {} tokens", format_context_token_count(f.tokens as f64)), false);
    }
    (run.state.label().to_owned(), false)
}

fn run_row<H: SubagentStatusGroupsHost>(
    run: &SubagentRunView,
    props: &SubagentStatusGroupsProps<'_>,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let stoppable = subagent_stoppable_snapshot(run).cloned();
    let stop_pending = props.stop_pending_run_ids.contains(&run.run_id);
    let stop_error = props.stop_errors.get(&run.run_id).filter(|_| !stop_pending);
    let role = subagent_role_label(run.role);
    let (line, line_error) = secondary_line(run);
    let elapsed = subagent_elapsed_label(run, props.now_ms);
    let activity = run.snapshot.as_ref().and_then(|s| snapshot_fields(s).activity);

    let mut title = row()
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .child(text(&run.label).font(t.regular).color(p.text).nowrap().min_w(0.0));
    if let Some(role) = role {
        title = title.child(badge(role, BadgeColor::Gray, true, p, t));
    }
    let name = format!("{}, {}, {}", run.label, line, run.state.label());
    let row_key = status_group_run_key(&run.run_id);
    let open_key = row_key.clone();
    let open_id = run.run_id.clone();
    let mut button = row()
        .key(row_key)
        .role("button")
        .label(name)
        .focusable(true)
        .press_on_return()
        .w_full()
        .min_h(44.0)
        .items_center()
        .gap(10.0)
        .px(10.0)
        .py(4.0)
        .button_shape()
        .hover_fill(p.list_hover)
        .focus_fill(p.list_selection)
        .on_press(move |h: &mut H, tx: &mut Tx| h.status_groups_open(&open_id, &open_key, tx))
        .child(el().size(18.0, 18.0).items_center().justify_center().child(subagent_mark(
            run.role,
            run.state,
            activity,
            18.0,
            theme,
            props.now_ms / 1_000.0,
        )))
        .child(col().grow(1.0).min_w(0.0).child(title).child(
            text(line).font(t.small).color(if line_error { p.status(Tone::Red).ink } else { p.text3 }).nowrap(),
        ));
    if let Some(elapsed) = elapsed {
        let mut label = text(elapsed).font(t.small).color(p.text3).nowrap();
        if stoppable.is_some() {
            label = label.group_opacity(1.0, 0.0);
        }
        button = button.child(label);
    }

    let mut wrap = col().w_full().hover_group().child(el().w_full().child(button));
    if let Some(snapshot) = stoppable {
        let aria = if stop_pending { format!("Stopping {}", run.label) } else { format!("Stop {}", run.label) };
        let mut stop =
            Button::<H>::new(status_group_stop_key(&run.run_id), if stop_pending { "Stopping…" } else { "Stop" })
                .variant(Variant::Muted)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::SQUARE)
                .icon_size(12.0)
                .disabled(stop_pending)
                .aria_label(aria)
                .on_press(move |h: &mut H, tx: &mut Tx| h.status_groups_stop(snapshot.clone(), tx))
                .build(p, t)
                .pin(Some(8.0), Some(10.0), None, None);
        if stop_pending {
            stop = stop.busy(true).opacity(1.0);
        } else {
            stop = stop.group_opacity(0.0, 1.0);
        }
        wrap = wrap.child(stop);
    }
    if let Some(error) = stop_error {
        wrap = wrap
            .child(text(error).role("alert").font(t.small).color(p.status(Tone::Red).ink).pl(38.0).pr(10.0).pb(4.0));
    }
    wrap
}

/// `SubagentStatusGroups`.
pub fn view<H: SubagentStatusGroupsHost>(props: &SubagentStatusGroupsProps<'_>, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let mut out = col().w_full();
    for group in group_subagent_runs_by_status(props.runs) {
        let label = format!("{}, {}", group.title, group.runs.len());
        let mut section = col().role("group").label(label).w_full().pb(4.0);
        if group.id == SubagentRunStatusGroupId::Completed {
            let open = props.completed_open;
            section = section.child(
                row()
                    .key(STATUS_GROUPS_DONE_TOGGLE_KEY)
                    .role("button")
                    .label(format!("{} {}", group.title, group.runs.len()))
                    .expanded(open)
                    .focusable(true)
                    .press_on_return()
                    .w_full()
                    .min_h(32.0)
                    .items_center()
                    .gap(8.0)
                    .px(10.0)
                    .button_shape()
                    .hover_fill(p.list_hover)
                    .focus_fill(p.list_selection)
                    .on_press(move |h: &mut H| h.set_status_groups_completed_open(!open))
                    .child(
                        icon(&aiden_icons::lucide::CHEVRON_RIGHT, 14.0).color(p.text3).a11y_hidden().rotate(if open {
                            std::f32::consts::FRAC_PI_2
                        } else {
                            0.0
                        }),
                    )
                    .child(text(group.title).font(t.small_strong).color(p.text3))
                    .child(el().grow(1.0))
                    .child(text(group.runs.len().to_string()).font(t.small_strong).color(p.text3)),
            );
            if open {
                for run in &group.runs {
                    section = section.child(run_row::<H>(run, props, theme));
                }
            }
        } else {
            section = section.child(
                row()
                    .a11y_hidden()
                    .items_center()
                    .gap(6.0)
                    .px(10.0)
                    .pt(8.0)
                    .pb(2.0)
                    .child(text(group.title).font(t.small_strong).color(p.text3))
                    .child(text(group.runs.len().to_string()).font(t.small_strong).color(p.text3)),
            );
            for run in &group.runs {
                section = section.child(run_row::<H>(run, props, theme));
            }
        }
        out = out.child(section);
    }
    out
}
