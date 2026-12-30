//! Floating subagent composer pill and popover tray (`renderer/components/subagent-composer-pill.tsx`).
//!
//! Keeps active or recently finished subagents visible above the composer when the Environment
//! panel is closed and the transcript card has scrolled out of view. Uses only `aiden-theme` and
//! `aiden-ui` tokens, shadows, radii, and controls.

use aiden_ui::ShapeExt as _;
use std::collections::{BTreeMap, BTreeSet};

use aiden_subagents::wire::{SubagentExecutionModeV2, SubagentRunSnapshot};
use aiden_theme::generated::RADII;
use aiden_transcript_core::activity::ActivityMark as CoreMark;
use aiden_transcript_core::subagent_view::{
    SubagentPillModel, SubagentRunView, SubagentViewState, format_subagent_elapsed, longest_subagent_elapsed_label,
    snapshot_fields, subagent_activity_mark, subagent_failure_reason, subagent_group_summary, subagent_milestone_label,
    subagent_model_name, subagent_role_label, subagent_snapshot_elapsed_ms, subagent_stoppable_snapshot,
};
use aiden_ui::activity_mark::{self, ActivityMark as UiMark, MarkProps};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Key, Tx, col, el, row, text};

use super::shadows;

pub const SUBAGENT_PILL_KEY: &str = "subagent-pill";
pub const SUBAGENT_PILL_TRIGGER_KEY: &str = "subagent-pill-trigger";
pub const SUBAGENT_TRAY_KEY: &str = "subagent-tray";

pub fn subagent_pill_run_key(run_id: &str) -> String {
    format!("subagent-pill-run-{run_id}")
}

pub fn subagent_pill_run_button_key(run_id: &str) -> String {
    format!("subagent-pill-run-btn-{run_id}")
}

/// Interactive UI state for `SubagentComposerPill` (tray open, expanded row, return focus).
#[derive(Debug, Clone, Default)]
pub struct SubagentPillUiState {
    pub open: bool,
    pub expanded_run_id: Option<String>,
    pub return_focus_key: Option<String>,
    /// The width of the row the pill floats in, as last laid out (the `@container` its
    /// `@max-[15rem]` / `@max-[30rem]` variants query); `None` before the first layout.
    pub container_width: Option<f32>,
}

/// `@max-[30rem]`: at or under this width the trigger shows the bare count, not the summary.
pub const PILL_BARE_COUNT_MAX_WIDTH: f32 = 480.0;
/// `@max-[15rem]`: at or under this width the marks give way so the count fits.
pub const PILL_MARKS_HIDDEN_MAX_WIDTH: f32 = 240.0;

/// A `hidden` span: kept in the tree as React keeps it in the DOM, but laid out at no size,
/// painted transparent and kept from assistive technology.
fn css_hidden(content: El) -> El {
    el().w(0.0).h(0.0).a11y_hidden().child(content.opacity(0.0).a11y_hidden())
}

impl SubagentPillUiState {
    /// Opens or toggles the tray; remembers `previous_focus` (e.g. composer input key) when
    /// opened via keyboard shortcut so closing restores focus there.
    pub fn set_open(&mut self, open: bool, default_expanded: Option<&str>, previous_focus: Option<String>) {
        if open && !self.open {
            self.expanded_run_id = default_expanded.map(str::to_owned);
            self.return_focus_key = previous_focus;
        }
        self.open = open;
    }

    pub fn toggle_run(&mut self, run_id: &str) {
        if self.expanded_run_id.as_deref() == Some(run_id) {
            self.expanded_run_id = None;
        } else {
            self.expanded_run_id = Some(run_id.to_owned());
        }
    }
}

/// Host trait implemented by `App` and test harnesses to render and drive `SubagentComposerPill`.
pub trait SubagentComposerPillHost: 'static {
    fn pill_model(&self) -> Option<SubagentPillModel>;
    fn pill_ui(&self) -> &SubagentPillUiState;
    fn pill_ui_mut(&mut self) -> &mut SubagentPillUiState;
    fn pill_now_ms(&self) -> i64;
    fn pill_stop_pending_run_ids(&self) -> BTreeSet<String> {
        BTreeSet::new()
    }
    fn pill_stop_errors(&self) -> BTreeMap<String, String> {
        BTreeMap::new()
    }
    fn pill_shortcut(&self) -> Option<String> {
        Some("Command+Shift+S".to_owned())
    }
    fn pill_parent_idle(&self) -> bool {
        false
    }
    fn pill_is_macos(&self) -> bool {
        cfg!(target_os = "macos")
    }
    fn pill_return_focus_key(&self) -> Option<String> {
        None
    }

    fn pill_open_run(&mut self, run_id: &str, return_to_key: &str, tx: &mut Tx);
    fn pill_open_panel(&mut self, return_to_key: &str, tx: &mut Tx);
    fn pill_stop_run(&mut self, run: SubagentRunSnapshot, tx: &mut Tx);
    /// Reveals the batch in the transcript; returns `false` if none are in the transcript (falls back to panel).
    fn pill_show_in_chat(&mut self, run_ids: Vec<String>, tx: &mut Tx) -> bool;
    fn pill_dismiss(&mut self, run_ids: Vec<String>, tx: &mut Tx);
}

fn core_to_ui_mark(mark: CoreMark) -> UiMark {
    match mark {
        CoreMark::Bounce => UiMark::Bounce,
        CoreMark::Glance => UiMark::Glance,
        CoreMark::ScanGrid => UiMark::ScanGrid,
        CoreMark::QuadShuffle => UiMark::QuadShuffle,
        CoreMark::Compose => UiMark::Compose,
        CoreMark::TriStep => UiMark::TriStep,
    }
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 { format!("1 {noun}") } else { format!("{count} {noun}s") }
}

fn all_completed_summary(model: &SubagentPillModel) -> Option<String> {
    if model.active_count > 0 || !model.runs.iter().all(|r| r.state == SubagentViewState::Completed) {
        return None;
    }
    Some(format!("{} done", model.runs.len()))
}

fn subagent_status_label(state: SubagentViewState, activity: Option<&str>) -> String {
    let trimmed = activity.map(str::trim).filter(|s| !s.is_empty());
    if state == SubagentViewState::NeedsAttention {
        if let Some(q) = trimmed
            && q != "Needs attention."
            && q != "Needs attention"
        {
            let clean = q
                .strip_prefix("Waiting for answer:")
                .or_else(|| q.strip_prefix("Waiting on you:"))
                .map_or(q, str::trim);
            if !clean.is_empty() {
                return format!("Waiting on you: {clean}");
            }
        }
        return "Waiting on you".to_owned();
    }
    if state.is_active()
        && let Some(act) = trimmed
    {
        return act.to_owned();
    }
    state.label().to_owned()
}

/// Formats an Electron/Aiden accelerator into display symbols (`prettyAccelerator`).
pub fn pretty_accelerator(accel: &str, is_macos: bool) -> String {
    let parts: Vec<&str> = accel.split('+').map(str::trim).filter(|s| !s.is_empty()).collect();
    if is_macos {
        parts
            .into_iter()
            .map(|p| match p {
                "Command" | "CommandOrControl" | "Meta" => "⌘",
                "Control" | "Ctrl" => "⌃",
                "Shift" => "⇧",
                "Alt" | "Option" => "⌥",
                other => other,
            })
            .collect::<String>()
    } else {
        parts
            .into_iter()
            .map(|p| match p {
                "Command" | "CommandOrControl" | "Control" => "Ctrl",
                other => other,
            })
            .collect::<Vec<_>>()
            .join("+")
    }
}

/// Formats an accelerator for `aria-keyshortcuts` (`ariaKeyShortcut`).
pub fn aria_key_shortcut(accel: &str, is_macos: bool) -> String {
    accel
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| match p {
            "Command" | "CommandOrControl" => {
                if is_macos {
                    "Meta"
                } else {
                    "Control"
                }
            }
            other => other,
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn close_tray_and_restore_focus(host: &mut dyn SubagentComposerPillHost, tx: &mut Tx) {
    let return_key = host.pill_ui_mut().return_focus_key.take();
    host.pill_ui_mut().open = false;
    if let Some(target) = return_key {
        tx.focus(target, true);
    } else {
        tx.focus(SUBAGENT_PILL_TRIGGER_KEY, true);
    }
}

/// The tray shortcut (`calls.setOpen((open) => !open)`): opening it remembers where focus was
/// (`previous_focus`) and focuses the run it opens on (the one needing attention, else the
/// latest, else the first), as Radix's `onOpenAutoFocus` does; closing it returns focus there.
pub fn toggle_tray_from_shortcut(
    host: &mut dyn SubagentComposerPillHost,
    model: &SubagentPillModel,
    previous_focus: Option<String>,
    tx: &mut Tx,
) {
    if host.pill_ui().open {
        close_tray_and_restore_focus(host, tx);
        return;
    }
    let default_expanded =
        model.attention.as_ref().or(model.latest.as_ref()).or_else(|| model.runs.first()).map(|r| r.run_id.clone());
    host.pill_ui_mut().set_open(true, default_expanded.as_deref(), previous_focus);
    if let Some(run_id) = default_expanded {
        tx.focus(subagent_pill_run_button_key(&run_id), true);
    }
}

/// Renders the floating `SubagentComposerPill` and (when open) its popover tray.
pub fn subagent_composer_pill<H: SubagentComposerPillHost>(host: &H, p: &Pal, t: &Type) -> Option<El> {
    let model = host.pill_model()?;
    if model.runs.is_empty() {
        return None;
    }
    let ui = host.pill_ui();
    let open = ui.open;
    let now_ms = host.pill_now_ms();
    let active = model.active_count > 0;
    let states: Vec<SubagentViewState> = model.runs.iter().map(|r| r.state).collect();
    let summary = all_completed_summary(&model).unwrap_or_else(|| subagent_group_summary(&states));
    let snapshots: Vec<Option<&SubagentRunSnapshot>> = model.runs.iter().map(|r| r.snapshot.as_ref()).collect();
    let elapsed = longest_subagent_elapsed_label(snapshots, now_ms);
    let all_completed = !active && model.runs.iter().all(|r| r.state == SubagentViewState::Completed);

    let stop_pending = host.pill_stop_pending_run_ids();
    let stop_errors = host.pill_stop_errors();
    let stoppable: Vec<SubagentRunSnapshot> = model
        .runs
        .iter()
        .filter_map(subagent_stoppable_snapshot)
        .filter(|snap| !stop_pending.contains(snapshot_fields(snap).run_id))
        .cloned()
        .collect();
    let stoppable_background_count = stoppable
        .iter()
        .filter(
            |snap| matches!(snap, SubagentRunSnapshot::V2(v2) if v2.execution == SubagentExecutionModeV2::Background),
        )
        .count();
    let show_stop_all = stoppable.len() > 1 || (host.pill_parent_idle() && stoppable_background_count > 0);

    let dismissible = model.attention.is_none()
        && model.runs.iter().all(|run| {
            !run.state.is_active()
                || matches!(
                    run.snapshot.as_ref(),
                    Some(SubagentRunSnapshot::V2(v2)) if v2.execution == SubagentExecutionModeV2::Background
                )
        });

    let default_expanded =
        model.attention.as_ref().or(model.latest.as_ref()).or_else(|| model.runs.first()).map(|r| r.run_id.clone());
    let expanded_run_id = ui.expanded_run_id.clone().or_else(|| default_expanded.clone());

    let count_text = if active { plural(model.active_count, "subagent") } else { plural(model.runs.len(), "subagent") };
    let attention_part =
        model.attention.as_ref().map(|a| format!(" {} needs your attention.", a.label)).unwrap_or_default();
    let trigger_label = format!(
        "{}.{attention_part} {} subagent details.",
        if active { format!("{count_text} running") } else { format!("{count_text} done") },
        if open { "Hide" } else { "Show" }
    );

    let shortcut = host.pill_shortcut();
    let is_macos = host.pill_is_macos();
    let aria_shortcut = shortcut.as_deref().map(|s| aria_key_shortcut(s, is_macos));

    // Activity marks stack (up to 3)
    let mark_runs: Vec<&SubagentRunView> = if active {
        model.runs.iter().filter(|r| r.state.is_active()).take(3).collect()
    } else {
        model.runs.iter().take(3).collect()
    };
    let mut mark_stack = row().key("subagent-pill-marks").items_center().gap(2.0);
    for (idx, run) in mark_runs.iter().enumerate() {
        let activity = run.snapshot.as_ref().and_then(|s| snapshot_fields(s).activity);
        let mark_kind = subagent_activity_mark(run.state, run.role, activity);
        mark_stack = mark_stack.child(el().key(format!("pill-mark-{idx}")).child(activity_mark::view(
            MarkProps { mark: core_to_ui_mark(mark_kind), size: 16.0, active: run.state.is_active(), level: None },
            p.text2,
            false,
            now_ms as f64 / 1000.0,
        )));
    }

    let summary_color = if model.attention.is_some() {
        p.status(Tone::Warning).ink
    } else if all_completed {
        p.status(Tone::Green).ink
    } else {
        p.text
    };
    let pill_fill = if model.attention.is_some() { p.status(Tone::Warning).surface } else { p.popover };

    let width = ui.container_width;
    let bare = width.is_some_and(|w| w <= PILL_BARE_COUNT_MAX_WIDTH);
    let marks_hidden = width.is_some_and(|w| w <= PILL_MARKS_HIDDEN_MAX_WIDTH);
    let default_exp_for_click = default_expanded.clone();
    let mut trigger_btn = row()
        .key(SUBAGENT_PILL_TRIGGER_KEY)
        .role("button")
        .label(trigger_label)
        .expanded(open)
        .focusable(true)
        .items_center()
        .gap(8.0)
        .py(5.0)
        .pl(8.0)
        .pr(if dismissible { 6.0 } else { 12.0 })
        .radius(RADII.pill)
        .on_press(move |h: &mut H, tx: &mut Tx| {
            let next_open = !h.pill_ui().open;
            if next_open {
                h.pill_ui_mut().set_open(true, default_exp_for_click.as_deref(), None);
                if let Some(ref exp) = default_exp_for_click {
                    tx.focus(subagent_pill_run_button_key(exp), tx.focus_visible());
                }
            } else {
                close_tray_and_restore_focus(h, tx);
            }
        })
        .child(if marks_hidden { css_hidden(mark_stack) } else { mark_stack });
    // The same words as the transcript card; narrow windows fall back to the bare count.
    let summary_el = text(&summary).font(t.small_strong).color(summary_color);
    let bare_count =
        text(if active { format!("{} running", model.active_count) } else { format!("{} done", model.runs.len()) })
            .font(t.small_strong)
            .color(summary_color)
            .nowrap();
    trigger_btn = if bare {
        trigger_btn.child(css_hidden(summary_el)).child(bare_count)
    } else {
        trigger_btn.child(summary_el).child(css_hidden(bare_count))
    };
    // `aria-keyshortcuts` names the tray's configured shortcut.
    if let Some(keys) = aria_shortcut {
        trigger_btn = trigger_btn.shortcut_hint(keys);
    }

    if let Some(ref elap) = elapsed {
        let elapsed_el = text(elap).font(t.mini).color(p.text3);
        trigger_btn = trigger_btn.child(if bare { css_hidden(elapsed_el) } else { elapsed_el });
    }
    trigger_btn = trigger_btn.child(text(if open { "⌄" } else { "⌃" }).font(t.mini).color(p.text3));

    let mut pill_row = shadows(
        row().key(SUBAGENT_PILL_KEY).items_center().radius(RADII.pill).fill(pill_fill).child(trigger_btn),
        p.elevation.popover,
    );

    if dismissible {
        let dismiss_ids: Vec<String> = model.runs.iter().map(|r| r.run_id.clone()).collect();
        let dismiss_label = if active { "Hide background subagents" } else { "Dismiss done subagents" };
        pill_row = pill_row.child(
            Button::new("subagent-pill-dismiss", "×")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .aria_label(dismiss_label)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    h.pill_ui_mut().open = false;
                    let target = h.pill_return_focus_key();
                    h.pill_dismiss(dismiss_ids.clone(), tx);
                    if let Some(k) = target {
                        tx.focus(k, true);
                    }
                })
                .build(p, t),
        );
    }

    let mut wrapper =
        col().key("subagent-pill-wrap").w_full().items_center().gap(8.0).on_layout(|h: &mut H, rect: [f32; 4]| {
            if h.pill_ui().container_width != Some(rect[2]) {
                h.pill_ui_mut().container_width = Some(rect[2]);
            }
        });

    if open {
        let run_ids_for_show: Vec<String> = model.runs.iter().map(|r| r.run_id.clone()).collect();
        let header = row()
            .w_full()
            .items_center()
            .gap(8.0)
            .px(10.0)
            .py(6.0)
            .child(text("Subagents").font(t.small_strong_plain).color(p.text))
            .child(el().grow(1.0).min_w(0.0).child(text(subagent_group_summary(&states)).font(t.small).color(p.text3)))
            .child(
                Button::new("subagent-tray-show-in-chat", "Show in chat")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, tx: &mut Tx| {
                        let shown = h.pill_show_in_chat(run_ids_for_show.clone(), tx);
                        h.pill_ui_mut().open = false;
                        h.pill_ui_mut().return_focus_key = None;
                        if !shown {
                            h.pill_open_panel(SUBAGENT_PILL_TRIGGER_KEY, tx);
                        }
                    })
                    .build(p, t),
            );

        let mut list = col()
            .key("subagent-tray-list")
            .role("list")
            .label("Subagent runs")
            .w_full()
            .max_h(320.0)
            .scroll(rune::ScrollSpec::default())
            .gap(2.0);
        for run in &model.runs {
            let is_expanded = expanded_run_id.as_deref() == Some(run.run_id.as_str());
            let run_stop_pending = stop_pending.contains(&run.run_id);
            let run_stop_error = if run_stop_pending { None } else { stop_errors.get(&run.run_id).cloned() };
            let elapsed_str =
                run.snapshot.as_ref().map(|s| format_subagent_elapsed(subagent_snapshot_elapsed_ms(s, now_ms)));
            let role_label = subagent_role_label(run.role);
            let status_str =
                subagent_status_label(run.state, run.snapshot.as_ref().and_then(|s| snapshot_fields(s).activity));
            let row_error = run_stop_error.clone().or_else(|| {
                run.snapshot
                    .as_ref()
                    .and_then(|s| snapshot_fields(s).error)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });

            let row_label_parts: Vec<&str> =
                [Some(run.label.as_str()), role_label, Some(row_error.as_deref().unwrap_or(status_str.as_str()))]
                    .into_iter()
                    .flatten()
                    .collect();
            let row_aria_label = row_label_parts.join(", ");

            let status_color = if row_error.is_some() || run.state == SubagentViewState::Failed {
                p.status(Tone::Red).ink
            } else if run.state == SubagentViewState::NeedsAttention {
                p.status(Tone::Warning).ink
            } else {
                p.text3
            };

            let mark_kind = subagent_activity_mark(
                run.state,
                run.role,
                run.snapshot.as_ref().and_then(|s| snapshot_fields(s).activity),
            );

            let mut title_row = row().items_center().gap(6.0).child(text(&run.label).font(t.regular).color(p.text));
            if let Some(rl) = role_label {
                title_row = title_row.child(badge(rl, BadgeColor::Gray, true, p, t));
            }

            let toggle_id = run.run_id.clone();
            let mut row_btn = row()
                .key(subagent_pill_run_button_key(&run.run_id))
                .role("button")
                .label(row_aria_label)
                .expanded(is_expanded)
                .focusable(true)
                .w_full()
                .items_center()
                .gap(10.0)
                .px(10.0)
                .py(6.0)
                .button_shape()
                .hover_fill(p.list_hover)
                .on_press(move |h: &mut H| {
                    h.pill_ui_mut().toggle_run(&toggle_id);
                })
                .child(activity_mark::view(
                    MarkProps {
                        mark: core_to_ui_mark(mark_kind),
                        size: 18.0,
                        active: run.state.is_active(),
                        level: None,
                    },
                    p.text2,
                    false,
                    now_ms as f64 / 1000.0,
                ))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(title_row)
                        .child(text(row_error.as_deref().unwrap_or(&status_str)).font(t.small).color(status_color)),
                );
            if let Some(ref elap) = elapsed_str {
                row_btn = row_btn.child(text(elap).font(t.small).color(p.text3));
            }
            row_btn = row_btn.child(text(if is_expanded { "⌄" } else { "›" }).font(t.small).color(p.text3));

            let mut item_col = col().key(subagent_pill_run_key(&run.run_id)).role("listitem").w_full().child(row_btn);

            if is_expanded {
                let is_active = run.state.is_active();
                let stoppable_snap = subagent_stoppable_snapshot(run).cloned();
                let f_opt = run.snapshot.as_ref().map(snapshot_fields);
                let live_status = if is_active {
                    Some(subagent_status_label(run.state, f_opt.as_ref().and_then(|f| f.activity)))
                } else {
                    None
                };

                let mut milestone_labels: Vec<&'static str> = f_opt
                    .as_ref()
                    .and_then(|f| f.milestones)
                    .map(|ms| {
                        let len = ms.len();
                        ms.iter()
                            .enumerate()
                            .map(|(idx, m)| subagent_milestone_label(*m, is_active && idx + 1 == len))
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(ref ls) = live_status
                    && milestone_labels.last().copied() == Some(ls.as_str())
                {
                    milestone_labels.pop();
                }
                if milestone_labels.len() > 4 {
                    let drop_n = milestone_labels.len() - 4;
                    milestone_labels.drain(0..drop_n);
                }

                let raw_err = f_opt.as_ref().and_then(|f| f.error).map(str::trim).filter(|s| !s.is_empty());
                let clean_err = raw_err.map(|e| {
                    subagent_failure_reason(Some(e)).unwrap_or_else(|| "This helper couldn't finish.".to_owned())
                });
                let latest_text = f_opt.as_ref().and_then(|f| f.latest_text).map(str::trim).filter(|s| !s.is_empty());

                let mut meta_parts: Vec<String> = Vec::new();
                if let Some(ref elap) = elapsed_str {
                    meta_parts.push(format!("{} {elap}", if is_active { "Working for" } else { "Ran for" }));
                }
                if let Some(ref f) = f_opt {
                    if f.tools > 0 {
                        meta_parts.push(plural(f.tools as usize, "tool call"));
                    }
                    let model_name = subagent_model_name(f.model_id);
                    if !model_name.is_empty() {
                        meta_parts.push(model_name);
                    }
                }

                let mut feed = col()
                    .key(format!("subagent-pill-feed-{}", run.run_id))
                    .w_full()
                    .px(12.0)
                    .py(10.0)
                    .gap(6.0)
                    .radius(RADII.card)
                    .fill(p.well);
                if !meta_parts.is_empty() {
                    feed = feed.child(text(meta_parts.join(" · ")).font(t.mini).color(p.text3));
                }

                let status_shown_above = row_error.is_none();
                let mut activity_list = col()
                    .key(format!("subagent-pill-activity-{}", run.run_id))
                    .role("list")
                    .label(format!("{} activity", run.label))
                    .w_full()
                    .gap(4.0);
                for (i, label) in milestone_labels.iter().enumerate() {
                    activity_list = activity_list.child(
                        row()
                            .key(format!("ms-{i}"))
                            .role("listitem")
                            .items_center()
                            .gap(8.0)
                            .child(text(*label).font(t.small).color(p.text2)),
                    );
                }
                if let Some(ref ls) = live_status
                    && !status_shown_above
                {
                    activity_list = activity_list.child(
                        row()
                            .key("ms-live")
                            .role("listitem")
                            .items_center()
                            .gap(8.0)
                            .child(text(ls).font(t.small_strong).color(p.text)),
                    );
                }
                if let Some(ref err) = clean_err {
                    activity_list = activity_list.child(
                        row()
                            .key("ms-err")
                            .role("listitem")
                            .items_center()
                            .gap(8.0)
                            .child(text(err).font(t.small).color(p.status(Tone::Red).ink).wrap()),
                    );
                }
                if milestone_labels.is_empty() && !is_active && clean_err.is_none() {
                    activity_list = activity_list.child(
                        row()
                            .key("ms-state")
                            .role("listitem")
                            .child(text(run.state.label()).font(t.small).color(p.text3)),
                    );
                }
                feed = feed.child(activity_list);

                if let Some(lt) = latest_text {
                    feed = feed.child(text(lt).font(t.small).color(p.text3).wrap());
                }

                let open_label = if run.state == SubagentViewState::NeedsAttention {
                    "Review"
                } else if is_active {
                    "Open helper chat"
                } else {
                    "View result"
                };
                let open_aria = if run.state == SubagentViewState::NeedsAttention {
                    format!("Review {} in the side panel", run.label)
                } else if is_active {
                    format!("Open helper chat for {}", run.label)
                } else {
                    format!("View result of {} in the side panel", run.label)
                };
                let open_id = run.run_id.clone();
                let mut actions = row().items_center().gap(6.0).child(
                    Button::new(format!("subagent-pill-open-{}", run.run_id), open_label)
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .aria_label(open_aria)
                        .on_press(move |h: &mut H, tx: &mut Tx| {
                            h.pill_ui_mut().open = false;
                            h.pill_ui_mut().return_focus_key = None;
                            h.pill_open_run(&open_id, SUBAGENT_PILL_TRIGGER_KEY, tx);
                        })
                        .build(p, t),
                );

                if let Some(snap) = stoppable_snap {
                    let stop_text = if run_stop_pending { "Stopping…" } else { "Stop" };
                    let stop_aria = if run_stop_pending {
                        format!("Stopping {}", run.label)
                    } else {
                        format!("Stop {}", run.label)
                    };
                    actions = actions.child(
                        Button::new(format!("subagent-pill-stop-{}", run.run_id), stop_text)
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .aria_label(stop_aria)
                            .disabled(run_stop_pending)
                            .on_press(move |h: &mut H, tx: &mut Tx| {
                                if !run_stop_pending {
                                    h.pill_stop_run(snap.clone(), tx);
                                }
                            })
                            .build(p, t),
                    );
                }
                feed = feed.child(actions);

                if let Some(ref se) = run_stop_error {
                    feed = feed
                        .child(el().role("alert").child(text(se).font(t.small).color(p.status(Tone::Red).ink).wrap()));
                }

                item_col = item_col.child(col().w_full().pl(38.0).pr(8.0).pb(6.0).child(feed));
            }

            list = list.child(item_col);
        }

        let mut footer = row().w_full().items_center().gap(6.0).pt(6.0).px(4.0).child(
            Button::new("subagent-tray-open-panel", "Open Subagents panel")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(|h: &mut H, tx: &mut Tx| {
                    h.pill_ui_mut().open = false;
                    h.pill_ui_mut().return_focus_key = None;
                    h.pill_open_panel(SUBAGENT_PILL_TRIGGER_KEY, tx);
                })
                .build(p, t),
        );
        if show_stop_all {
            let to_stop = stoppable.clone();
            footer = footer.child(
                Button::new("subagent-tray-stop-all", "Stop all")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, tx: &mut Tx| {
                        for snap in &to_stop {
                            h.pill_stop_run(snap.clone(), tx);
                        }
                    })
                    .build(p, t),
            );
        }
        if let Some(ref sc) = shortcut {
            let pretty = pretty_accelerator(sc, is_macos);
            footer = footer.child(el().grow(1.0)).child(
                row().items_center().gap(4.0).child(text("Toggle").font(t.mini).color(p.text3)).child(
                    el().key("subagent-tray-kbd")
                        .px(5.0)
                        .py(2.0)
                        .radius(RADII.control)
                        .fill(p.control)
                        .child(text(pretty).font(t.mini).color(p.text2)),
                ),
            );
        }

        let tray = shadows(
            col()
                .key(SUBAGENT_TRAY_KEY)
                .role("dialog")
                .label("Subagents")
                .w(544.0)
                .padding(8.0)
                .gap(4.0)
                .radius(RADII.popover)
                .fill(p.popover)
                .on_key(|h: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
                    if ev.key == Key::Escape {
                        close_tray_and_restore_focus(h, tx);
                        true
                    } else {
                        false
                    }
                })
                .child(header)
                .child(list.px(4.0))
                .child(footer),
            p.elevation.popover,
        );
        wrapper = wrapper.child(tray);
    }

    wrapper = wrapper.child(pill_row);
    Some(wrapper)
}
