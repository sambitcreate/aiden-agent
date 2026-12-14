//! `SubagentDetail` and `SubagentDetailPending` (`renderer/components/subagent-detail.tsx`,
//! `subagents-panel.tsx`): one run's summary, its controls, what it was asked and did, external
//! effects, warnings, failures and its Markdown result, with exact copy controls.

use aiden_markdown::{ChatMarkdown, MarkdownTheme};
use aiden_subagents::wire::{
    SubagentAcceptanceStatus, SubagentEffectActivityV1, SubagentRunSnapshot, SubagentWatchdogStatus,
    SubagentWorkflowLaneStatus, SubagentWorktreeDisposition, subagent_pending_question,
};
use aiden_theme::generated::RADII;
use aiden_transcript_core::subagent_context_usage::{
    SubagentContextUsageV1, subagent_context_is_approaching_limit, subagent_context_usage_labels,
};
use aiden_transcript_core::subagent_helper_chat::{SubagentHelperTone, subagent_helper_tone};
use aiden_transcript_core::subagent_view::{
    SubagentRunView, SubagentViewState, format_subagent_elapsed, snapshot_fields, subagent_activity_mark,
    subagent_milestone_label, subagent_model_line, subagent_role_label,
};
use aiden_transcript_core::subagent_view_state::{SubagentRunPresentation, SubagentRunPresentationState};
use aiden_ui::activity_mark::{self, MarkProps};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge_colors};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, ScrollSpec, Tx, col, el, row, text};

use crate::copy::{CopyButtonHost, copy_button};
use crate::panel_state::{format_subagent_usage_detail_breakdown, subagent_run_usage_total_tokens};

/// `data-subagent-detail-heading`: the detail's focusable heading.
pub const SUBAGENT_DETAIL_HEADING_KEY: &str = "subagent-detail-heading";

/// `data-subagent-detail-region`: the panel's detail column. Focus whose detail element left
/// (an async replacement) returns here, to the new detail's heading.
pub const SUBAGENT_DETAIL_REGION_KEY: &str = "subagent-detail-region";

/// The panel's roster. Focus whose detail or Back button left returns here, to the selected row.
pub const SUBAGENT_ROSTER_KEY: &str = "subagent-roster-nav";

/// What the detail needs from its owner.
pub trait SubagentDetailHost: CopyButtonHost {
    /// `onStop(run)`: the owner retains and presents any failure (`stopError`).
    fn subagent_detail_stop(&mut self, run: SubagentRunSnapshot, tx: &mut Tx);
    /// `onRetryRefresh`: read the saved detail (or the helper's conversation) again.
    fn subagent_detail_retry_refresh(&mut self, _run_id: &str, _tx: &mut Tx) {}
    /// `SubagentDetailPending`'s Retry (`onRetryDetail(runId)`).
    fn subagent_detail_retry_pending(&mut self, _run_id: &str, _tx: &mut Tx) {}
    /// The detail's scroll bookkeeping (`awayFromLatest`, `userNavigatedRef`). A host that keeps
    /// none never shows "Jump to latest".
    fn subagent_detail_scroll(&self) -> Option<&SubagentDetailScroll> {
        None
    }
    fn subagent_detail_scroll_mut(&mut self) -> Option<&mut SubagentDetailScroll> {
        None
    }
}

/// Which details stand away from their latest activity, so "Jump to latest" shows.
///
/// React shows the button only once the reader has navigated (`userNavigatedRef`) and the
/// region is away from the bottom. Rune reports only whether a viewport is at its bottom, so a
/// detail's first report after it mounts is where it opened, never the reader moving away; every
/// later move off the bottom is.
#[derive(Debug, Clone, Default)]
pub struct SubagentDetailScroll {
    reported: std::collections::BTreeSet<String>,
    away: std::collections::BTreeSet<String>,
}

impl SubagentDetailScroll {
    /// `awayFromLatest` for `run_id`.
    pub fn away(&self, run_id: &str) -> bool {
        self.away.contains(run_id)
    }
    /// The run's detail mounted: it starts at its opening position.
    pub fn opened(&mut self, run_id: &str) -> bool {
        self.reported.remove(run_id);
        self.away.remove(run_id)
    }
    /// `updateScrollPosition`: one at-bottom report; returns whether the button changed.
    pub fn report(&mut self, run_id: &str, at_bottom: bool) -> bool {
        if self.reported.insert(run_id.to_owned()) || at_bottom {
            return self.away.remove(run_id);
        }
        self.away.insert(run_id.to_owned())
    }
    /// `jumpToLatest`.
    pub fn jumped(&mut self, run_id: &str) -> bool {
        self.away.remove(run_id)
    }
}

/// `data-subagent-jump-latest` on the detail.
pub fn subagent_detail_jump_latest_key(run_id: &str) -> String {
    format!("subagent-detail-jump-latest-{run_id}")
}

/// `refreshErrorKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SubagentRefreshErrorKind {
    #[default]
    Detail,
    Conversation,
}

/// `SubagentDetailProps`.
pub struct SubagentDetailProps<'a> {
    pub run: &'a SubagentRunSnapshot,
    pub effect_activity: &'a [SubagentEffectActivityV1],
    /// `onStop !== undefined`.
    pub can_stop: bool,
    pub stop_pending: bool,
    pub stop_error: Option<&'a str>,
    pub presentation: Option<&'a SubagentRunPresentation>,
    pub refreshing: bool,
    pub refresh_error: Option<&'a str>,
    pub refresh_error_kind: SubagentRefreshErrorKind,
    /// `onRetryRefresh !== undefined`.
    pub can_retry_refresh: bool,
    pub now_ms: i64,
    /// Live context reading; supplied only while the run is active.
    pub context_usage: Option<SubagentContextUsageV1>,
    pub markdown: &'a MarkdownTheme,
}

/// `SUBAGENT_WORKFLOW_BADGE`.
pub fn subagent_workflow_badge(status: SubagentWorkflowLaneStatus) -> (&'static str, BadgeColor) {
    match status {
        SubagentWorkflowLaneStatus::Running => ("Running", BadgeColor::Gray),
        SubagentWorkflowLaneStatus::Completed => ("Done", BadgeColor::Green),
        SubagentWorkflowLaneStatus::Blocked => ("Blocked", BadgeColor::Warning),
        SubagentWorkflowLaneStatus::Failed => ("Failed", BadgeColor::Red),
        SubagentWorkflowLaneStatus::Skipped => ("Skipped", BadgeColor::Gray),
    }
}

/// `SUBAGENT_ACCEPTANCE_BADGE`.
pub fn subagent_acceptance_badge(status: SubagentAcceptanceStatus) -> (&'static str, BadgeColor) {
    match status {
        SubagentAcceptanceStatus::Pending => ("Verifying", BadgeColor::Gray),
        SubagentAcceptanceStatus::PendingReview => ("Pending review", BadgeColor::Warning),
        SubagentAcceptanceStatus::Accepted => ("Accepted", BadgeColor::Green),
        SubagentAcceptanceStatus::Rejected => ("Rejected", BadgeColor::Red),
    }
}

/// `SUBAGENT_WATCHDOG_BADGE`.
pub fn subagent_watchdog_badge(status: SubagentWatchdogStatus) -> (&'static str, BadgeColor) {
    match status {
        SubagentWatchdogStatus::Passed => ("Watchdog passed", BadgeColor::Green),
        SubagentWatchdogStatus::Concern => ("Watchdog concern", BadgeColor::Warning),
        SubagentWatchdogStatus::Blocked => ("Watchdog blocked", BadgeColor::Red),
        SubagentWatchdogStatus::Unavailable => ("Watchdog unavailable", BadgeColor::Gray),
    }
}

/// `formatSubagentElapsed(startedAt, endedAt)`.
pub fn format_subagent_detail_elapsed(started_at: i64, ended_at: i64) -> String {
    format_subagent_elapsed(u64::try_from((ended_at - started_at).max(0)).unwrap_or(0))
}

/// `subagentStateLabel` (`"finished"` reads Done).
pub fn subagent_state_label(state: SubagentViewState) -> &'static str {
    if state == SubagentViewState::Finished { "Done" } else { state.label() }
}

/// The worktree callout's sentence (`run.worktreeSummary.disposition`).
pub fn subagent_worktree_sentence(summary: &aiden_subagents::wire::SubagentWorktreeSummary) -> String {
    let plural = |n: u32, one: &str, many: &str| if n == 1 { one.to_owned() } else { many.to_owned() };
    match summary.disposition {
        SubagentWorktreeDisposition::Cleaned => "No changes remained; the isolated worktree was cleaned up.".to_owned(),
        SubagentWorktreeDisposition::Discarded => "This isolated worktree was discarded.".to_owned(),
        SubagentWorktreeDisposition::RetainedDirty => {
            let files = summary.changed_file_count;
            let commits = summary.ahead_commit_count;
            let tail =
                if commits > 0 { format!(" and {commits} commit{}", plural(commits, "", "s")) } else { String::new() };
            format!("Retained with {files} changed {}{tail}.", plural(files, "file", "files"))
        }
        SubagentWorktreeDisposition::RetainedCommits => {
            let commits = summary.ahead_commit_count;
            format!("Retained with {commits} commit{}.", plural(commits, "", "s"))
        }
        SubagentWorktreeDisposition::Active => "Working in an isolated Git worktree.".to_owned(),
    }
}

/// The inline status badge in the summary line (`ml-2 rounded-md px-1.5 py-0.5 text-xs font-medium`).
fn inline_badge(key: String, label: String, color: BadgeColor, p: &Pal, t: &Type) -> El {
    let (surface, ink) = badge_colors(color, p);
    el().key(key)
        .ml(8.0)
        .px(6.0)
        .py(2.0)
        .radius(RADII.control)
        .fill(surface)
        .child(text(label).font(t.mini).color(ink).nowrap())
}

/// `SUBAGENT_HELPER_TONE_DOT[tone]`: the 8 pt status dot before the heading.
fn tone_dot(tone: SubagentHelperTone, p: &Pal) -> El {
    let dot = el().size(8.0, 8.0).mt(8.0).radius(RADII.pill).a11y_hidden();
    match tone {
        // `bg-transparent ring-[1.5px] ring-inset ring-secondary`
        SubagentHelperTone::Queued => dot.border(1.5, p.text2),
        SubagentHelperTone::Running => dot.fill(p.status(Tone::Accent).ink),
        SubagentHelperTone::Waiting => dot.fill(p.status(Tone::Warning).ink),
        SubagentHelperTone::Done => dot.fill(p.status(Tone::Green).ink),
        SubagentHelperTone::Failed => dot.fill(p.status(Tone::Red).ink),
        SubagentHelperTone::Stopped => dot.fill(p.text3),
    }
}

/// A `Callout` (`rounded-card bg-well p-3`, or a status surface for `color`) with `role="note"`.
fn note(key: String, tone: Option<Tone>, p: &Pal) -> El {
    let fill = tone.map_or(p.well, |tone| p.status(tone).surface);
    col().key(key).role("note").w_full().padding(12.0).gap(4.0).radius(RADII.card).fill(fill)
}

fn section_heading(id: String, label: &str, p: &Pal, t: &Type) -> El {
    text(label).key(id).role("heading").level(3).font(t.small_strong).color(p.text3)
}

/// The Stop control (`Stop subtree` for a depth-1 V2 run, else `Stop subagent`).
fn stop_button<H: SubagentDetailHost>(run: &SubagentRunSnapshot, stop_pending: bool, p: &Pal, t: &Type) -> El {
    let fields = snapshot_fields(run);
    let stop_label = if fields.version == 2 && fields.depth == 1 { "Stop subtree" } else { "Stop subagent" };
    let aria =
        if stop_pending { format!("Stopping {}", fields.label) } else { format!("{stop_label} {}", fields.label) };
    let target = run.clone();
    Button::<H>::new(
        format!("subagent-detail-stop-{}", fields.run_id),
        if stop_pending { "Stopping…" } else { stop_label },
    )
    .aria_label(aria)
    .variant(Variant::Muted)
    .size(Size::Small)
    .icon(&aiden_icons::lucide::SQUARE)
    .icon_size(12.0)
    .disabled(stop_pending)
    .on_press(move |host: &mut H, tx| {
        if !stop_pending {
            host.subagent_detail_stop(target.clone(), tx);
        }
    })
    .build(p, t)
}

/// `<SubagentDetail />`.
pub fn subagent_detail<H: SubagentDetailHost>(host: &H, props: &SubagentDetailProps<'_>, p: &Pal, t: &Type) -> El {
    let run = props.run;
    let f = snapshot_fields(run);
    let ended_at = f.finished_at.unwrap_or(props.now_ms);
    let state = subagent_state_label(f.state);
    let model_line = subagent_model_line(run);
    let role = subagent_role_label(Some(f.role));
    let tone = subagent_helper_tone(f.state);
    let pending_question = subagent_pending_question(f.state.wire_name(), f.activity);
    let result_text = f.terminal_markdown.or(f.latest_text);
    let milestones = f.milestones.unwrap_or(&[]);
    let active = matches!(
        f.state,
        SubagentViewState::Queued
            | SubagentViewState::Starting
            | SubagentViewState::Running
            | SubagentViewState::NeedsAttention
    );
    let v2 = match run {
        SubagentRunSnapshot::V2(v2) => Some(v2.as_ref()),
        SubagentRunSnapshot::V1(_) => None,
    };
    let can_stop = v2.is_some_and(|v2| v2.execution == aiden_subagents::wire::SubagentExecutionModeV2::Foreground)
        && active
        && props.can_stop;
    let stale_active = props.presentation.is_some_and(|pr| pr.state == SubagentRunPresentationState::StaleActive);

    // ── header ──
    let mut summary = row().w_full().items_center().flex_wrap().child(
        text(format!(
            "{}{} · {}",
            role.map_or_else(String::new, |role| format!("{role} · ")),
            props.presentation.map_or(state, |pr| pr.label.as_str()),
            format_subagent_detail_elapsed(f.started_at, ended_at)
        ))
        .font(t.small)
        .color(p.text2),
    );
    if let Some(v2) = v2 {
        if let Some(status) = v2.acceptance_status {
            let (label, color) = subagent_acceptance_badge(status);
            summary =
                summary.child(inline_badge(format!("subagent-acceptance-{}", f.run_id), label.to_owned(), color, p, t));
        }
        if let Some(status) = v2.watchdog_status {
            let (label, color) = subagent_watchdog_badge(status);
            summary =
                summary.child(inline_badge(format!("subagent-watchdog-{}", f.run_id), label.to_owned(), color, p, t));
        }
        if let Some(workflow) = &v2.workflow {
            let (label, color) = subagent_workflow_badge(workflow.lane_status);
            summary = summary.child(inline_badge(
                format!("subagent-workflow-status-{}", f.run_id),
                format!(
                    "{} · {}/{} · {label}",
                    workflow.lane_label.as_deref().unwrap_or(&workflow.lane_id),
                    workflow.stage_index + 1,
                    workflow.stage_count
                ),
                color,
                p,
                t,
            ));
        }
    }
    let mut heading_block = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(f.label)
                .key(SUBAGENT_DETAIL_HEADING_KEY)
                .focus_return(SUBAGENT_DETAIL_REGION_KEY)
                .role("heading")
                .level(2)
                .focusable(true)
                .tab_index(-1)
                .font(t.strong)
                .color(p.text)
                .wrap(),
        )
        .child(summary)
        .child(text(model_line).key(format!("subagent-detail-model-{}", f.run_id)).font(t.small).color(p.text3).wrap());
    if let Some(usage) = props.context_usage {
        let labels = subagent_context_usage_labels(usage);
        let ink = if subagent_context_is_approaching_limit(usage) { p.status(Tone::Warning).ink } else { p.text3 };
        heading_block = heading_block.child(
            text(format!("Context window: {} ({})", labels.amount, labels.percent))
                .key(format!("subagent-detail-context-usage-{}", f.run_id))
                .font(t.small)
                .color(ink),
        );
    }
    if let Some(usage) = v2.and_then(|v2| v2.usage.as_ref()).filter(|usage| subagent_run_usage_total_tokens(usage) > 0)
    {
        heading_block = heading_block.child(
            text(format_subagent_usage_detail_breakdown(usage))
                .key(format!("subagent-detail-usage-{}", f.run_id))
                .font(t.small)
                .color(p.text3),
        );
    }
    let header = row().w_full().items_start().gap(10.0).child(tone_dot(tone, p)).child(heading_block);

    let mut body = col().w_full().max_w(672.0).gap(16.0).child(header);

    // ── presentation notices ──
    if let Some(presentation) = props.presentation {
        match presentation.state {
            SubagentRunPresentationState::Saving | SubagentRunPresentationState::SaveDelayed => {
                let saving = presentation.state == SubagentRunPresentationState::Saving;
                body = body.child(
                    note(format!("subagent-presentation-{}", f.run_id), None, p)
                        .label(if saving { "Recording subagent outcome" } else { "Outcome not yet saved" })
                        .child(
                            text(if saving { "Recording subagent outcome" } else { "Outcome not yet saved" })
                                .font(t.small_strong)
                                .color(p.text),
                        )
                        .child(
                            text(format!(
                                "{state}. {}",
                                if saving {
                                    "Aiden is waiting for this outcome to appear in conversation history."
                                } else {
                                    "This outcome has not appeared in conversation history yet."
                                }
                            ))
                            .font(t.small)
                            .color(p.text2)
                            .wrap(),
                        ),
                );
            }
            SubagentRunPresentationState::StaleActive => {
                let mut callout = note(format!("subagent-presentation-{}", f.run_id), None, p)
                    .label("No recent update")
                    .child(text("No recent update").font(t.small_strong).color(p.text))
                    .child(
                        text(format!(
                            "{}. The child is still active; no newer activity has arrived.",
                            presentation.label
                        ))
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                    );
                if can_stop {
                    callout = callout.child(
                        row().key(format!("subagent-controls-{}", f.run_id)).mt(12.0).child(stop_button::<H>(
                            run,
                            props.stop_pending,
                            p,
                            t,
                        )),
                    );
                }
                body = body.child(callout);
            }
            _ => {}
        }
    }

    // ── refresh state ──
    if props.refreshing {
        body = body.child(
            text("Refreshing saved activity…")
                .key(format!("subagent-detail-refreshing-{}", f.run_id))
                .font(t.small)
                .color(p.text2),
        );
    } else if props.refresh_error.is_some() {
        let run_id = f.run_id.to_owned();
        let conversation = props.refresh_error_kind == SubagentRefreshErrorKind::Conversation;
        let mut callout = if conversation {
            note(format!("subagent-helper-refresh-error-{}", f.run_id), None, p).child(
                text("Couldn't load this helper's conversation. What's shown may be out of date.")
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            )
        } else {
            note(format!("subagent-detail-refresh-error-{}", f.run_id), None, p)
                .child(text("Showing the last available activity").font(t.small_strong).color(p.text))
                .child(
                    text("Aiden could not refresh this saved detail. The activity below may be out of date.")
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                )
        };
        if props.can_retry_refresh {
            callout = callout.child(
                row().mt(if conversation { 8.0 } else { 12.0 }).child(
                    Button::<H>::new(
                        format!("subagent-detail-retry-refresh-{}", f.run_id),
                        if conversation { "Try again" } else { "Retry refresh" },
                    )
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(move |host: &mut H, tx| host.subagent_detail_retry_refresh(&run_id, tx))
                    .build(p, t),
                ),
            );
        }
        body = body.child(callout);
    }

    if can_stop && !stale_active {
        body = body.child(
            row()
                .key(format!("subagent-controls-{}", f.run_id))
                .w_full()
                .items_center()
                .gap(8.0)
                .child(stop_button::<H>(run, props.stop_pending, p, t)),
        );
    }

    if let Some(error) = props.stop_error {
        body = body.child(
            note(format!("subagent-control-error-{}", f.run_id), Some(Tone::Red), p)
                .child(text("Subagent action failed").font(t.small_strong).color(p.status(Tone::Red).ink))
                .child(
                    text(format!("{error} Try again if the run is still available."))
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                ),
        );
    }

    // ── What it was asked ──
    let task_heading = format!("subagent-task-{}", f.run_id);
    body = body.child(
        col()
            .role("region")
            .label("What it was asked")
            .w_full()
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(section_heading(task_heading, "What it was asked", p, t).grow(1.0).min_w(0.0))
                    .child(copy_button::<H>(
                        host,
                        &format!("subagent-copy-task-{}", f.run_id),
                        f.task_preview,
                        &format!("Copy what {} was asked", f.label),
                        p,
                    )),
            )
            .child(text(f.task_preview).mt(4.0).font(t.regular).color(p.text).wrap()),
    );

    if let Some(summary) = v2.and_then(|v2| v2.worktree_summary.as_ref()) {
        let mut callout = note(format!("subagent-worktree-summary-{}", f.run_id), None, p)
            .child(text(format!("Isolated worktree · {}", summary.branch)).font(t.small_strong).color(p.text))
            .child(text(subagent_worktree_sentence(summary)).mt(4.0).font(t.small).color(p.text2).wrap());
        if let Some(stat) = &summary.stat_line {
            callout = callout.child(text(stat).mt(4.0).font(t.small).color(p.text3));
        }
        body = body.child(callout);
    }

    if active || pending_question.is_some() {
        let heading = if pending_question.is_some() { "Waiting on" } else { "Latest activity" };
        body = body.child(
            col()
                .role("region")
                .label(heading)
                .w_full()
                .child(section_heading(format!("subagent-activity-{}", f.run_id), heading, p, t))
                .child(text(f.activity.unwrap_or(state)).mt(4.0).font(t.regular).color(p.text2).wrap()),
        );
    }

    if !props.effect_activity.is_empty() {
        let mut list = col().role("list").w_full().mt(4.0).gap(8.0);
        for (index, effect) in props.effect_activity.iter().enumerate() {
            list = list.child(
                col()
                    .key(format!("subagent-effect-{}-{index}", f.run_id))
                    .role("listitem")
                    .w_full()
                    .px(12.0)
                    .py(8.0)
                    .radius(RADII.card)
                    .fill(p.well)
                    .child(text(&effect.label).font(t.small_strong).color(p.text).wrap())
                    .child(
                        text(format!(
                            "{} · State: {}",
                            if effect.kind == "shell" { "Command" } else { "Remote change" },
                            effect.state.replace('_', " ")
                        ))
                        .font(t.small)
                        .color(p.text2),
                    ),
            );
        }
        body = body.child(
            col()
                .key(format!("subagent-effects-{}", f.run_id))
                .role("region")
                .label("External effects")
                .w_full()
                .child(section_heading(format!("subagent-effects-heading-{}", f.run_id), "External effects", p, t))
                .child(list),
        );
    }

    if !milestones.is_empty() {
        let mut list = col().role("list").w_full().mt(4.0).gap(4.0).pl(20.0);
        let last = milestones.len() - 1;
        for (index, milestone) in milestones.iter().enumerate() {
            list = list.child(
                row()
                    .role("listitem")
                    .gap(6.0)
                    .child(text(format!("{}.", index + 1)).font(t.small).color(p.text2).a11y_hidden())
                    .child(
                        text(subagent_milestone_label(*milestone, active && index == last))
                            .font(t.small)
                            .color(p.text2),
                    ),
            );
        }
        body = body.child(
            col()
                .key(format!("subagent-did-{}", f.run_id))
                .role("region")
                .label("What it did")
                .w_full()
                .child(section_heading(format!("subagent-did-heading-{}", f.run_id), "What it did", p, t))
                .child(list),
        );
    }

    if let Some(error) = f.error {
        body = body.child(
            note(format!("subagent-error-{}", f.run_id), Some(Tone::Red), p)
                .child(text("Subagent failed").font(t.small_strong).color(p.status(Tone::Red).ink))
                .child(text(error).font(t.small).color(p.text2).wrap()),
        );
    }

    if !f.warnings.is_empty() {
        let mut callout = note(format!("subagent-warnings-{}", f.run_id), Some(Tone::Warning), p).child(
            text(if f.warnings.len() == 1 { "Warning" } else { "Warnings" })
                .font(t.small_strong)
                .color(p.status(Tone::Warning).ink),
        );
        let mut list = col().role("list").w_full().gap(4.0).pl(16.0);
        for warning in f.warnings {
            list = list.child(
                row()
                    .role("listitem")
                    .gap(6.0)
                    .child(text("•").font(t.small).color(p.text2).a11y_hidden())
                    .child(text(warning).font(t.small).color(p.text2).wrap()),
            );
        }
        callout = callout.child(list);
        body = body.child(callout);
    }

    if let Some(result) = result_text {
        body = body.child(
            col()
                .role("region")
                .label("Result")
                .w_full()
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .mb(8.0)
                        .child(
                            section_heading(format!("subagent-result-{}", f.run_id), "Result", p, t)
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(copy_button::<H>(
                            host,
                            &format!("subagent-copy-result-{}", f.run_id),
                            result,
                            &format!("Copy result from {}", f.label),
                            p,
                        )),
                )
                .child(
                    ChatMarkdown::<H>::new(format!("subagent-result-md-{}-{}", f.run_id, f.revision), result)
                        .build(props.markdown),
                ),
        );
    }

    // `article` around the `data-subagent-scroll-region` (`px-4 pb-20 pt-4`, centred `max-w-2xl`).
    let scroll_key = format!("subagent-scroll-region-{}", f.run_id);
    let away_run = f.run_id.to_owned();
    let opened_run = f.run_id.to_owned();
    let mut article = col()
        .key(format!("subagent-detail-{}", f.run_id))
        .role("article")
        .label(f.label)
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(
            col()
                .key(scroll_key.clone())
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(16.0)
                .pt(16.0)
                .pb(80.0)
                .items_center()
                .scroll(ScrollSpec::default())
                .on_mount(move |h: &mut H, _tx: &mut Tx| {
                    if let Some(scroll) = h.subagent_detail_scroll_mut() {
                        scroll.opened(&opened_run);
                    }
                })
                .on_at_bottom_if(move |h: &mut H, at_bottom: bool| {
                    h.subagent_detail_scroll_mut().is_some_and(|scroll| scroll.report(&away_run, at_bottom))
                })
                .child(body),
        );
    // `{awayFromLatest ? <Button data-subagent-jump-latest>Jump to latest</Button> : null}`.
    if host.subagent_detail_scroll().is_some_and(|scroll| scroll.away(f.run_id)) {
        let jump_run = f.run_id.to_owned();
        article = article.child(
            Button::<H>::new(subagent_detail_jump_latest_key(f.run_id), "Jump to latest")
                .variant(Variant::Glass)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::ARROW_DOWN_TO_LINE)
                .icon_size(14.0)
                .reduced(props.markdown.reduced_motion)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    if let Some(scroll) = h.subagent_detail_scroll_mut() {
                        scroll.jumped(&jump_run);
                    }
                    tx.scroll_to_bottom(scroll_key.clone());
                })
                .build(p, t)
                .pin(None, Some(12.0), Some(12.0), None),
        );
    }
    article
}

/// `SubagentDetailPending`: the run's mark, heading and state while its saved detail loads, or
/// the Details unavailable notice with Retry.
#[allow(clippy::too_many_arguments)]
pub fn subagent_detail_pending<H: SubagentDetailHost>(
    run: &SubagentRunView,
    loading: bool,
    unavailable: bool,
    can_retry: bool,
    reduced_motion: bool,
    now_ms: i64,
    p: &Pal,
    t: &Type,
) -> El {
    let state = subagent_state_label(run.state);
    let role = run.role.map_or("Subagent", |role| role.as_str());
    let mark = subagent_activity_mark(run.state, run.role, None);
    #[allow(clippy::cast_precision_loss)]
    let seconds = now_ms as f64 / 1000.0;
    let header = row()
        .w_full()
        .items_start()
        .gap(10.0)
        .child(el().mt(2.0).child(activity_mark::view(
            MarkProps { mark: crate::panel::ui_mark(mark), size: 16.0, active: run.state.is_active(), level: None },
            p.text2,
            reduced_motion,
            seconds,
        )))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(&run.label)
                        .key(SUBAGENT_DETAIL_HEADING_KEY)
                        .focus_return(SUBAGENT_DETAIL_REGION_KEY)
                        .role("heading")
                        .level(2)
                        .focusable(true)
                        .tab_index(-1)
                        .font(t.strong)
                        .color(p.text)
                        .wrap(),
                )
                .child(text(format!("{role} · {state}")).font(t.small).color(p.text2)),
        );
    let mut body = col().w_full().max_w(672.0).gap(16.0).child(header);
    if loading {
        body = body.child(text("Loading subagent activity…").font(t.regular).color(p.text2));
    } else if unavailable {
        let mut callout = note(format!("subagent-detail-unavailable-{}", run.run_id), None, p)
            .child(text("Details unavailable").font(t.small_strong).color(p.text))
            .child(
                text("Aiden could not load the saved activity for this subagent.").font(t.small).color(p.text2).wrap(),
            );
        if can_retry {
            let run_id = run.run_id.clone();
            callout = callout.child(
                row().mt(12.0).child(
                    Button::<H>::new(format!("subagent-detail-retry-{}", run.run_id), "Retry")
                        .aria_label(format!("Retry loading details for {}", run.label))
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .on_press(move |host: &mut H, tx| host.subagent_detail_retry_pending(&run_id, tx))
                        .build(p, t),
                ),
            );
        }
        body = body.child(callout);
    }
    let mut article = col()
        .key(format!("subagent-detail-pending-{}", run.run_id))
        .role("article")
        .label(run.label.clone())
        .w_full()
        .h_full()
        .min_h(0.0)
        .px(16.0)
        .py(16.0)
        .items_center()
        .scroll(ScrollSpec::default())
        .child(body);
    if loading {
        article = article.busy(true);
    }
    article
}
