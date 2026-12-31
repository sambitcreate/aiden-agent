//! `SubagentsPanel` + `SubagentRoster` (`renderer/components/subagents-panel.tsx`,
//! `renderer/components/subagent-roster.tsx`).

use aiden_ui::ShapeExt as _;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use aiden_markdown::MarkdownTheme;
use aiden_subagents::wire::{SubagentEffectActivityV1, SubagentRunSnapshot};
use aiden_subagents::wire::{SubagentWorkflowLaneStatus, subagent_pending_question};
use aiden_theme::generated::RADII;
use aiden_transcript_core::activity::ActivityMark;
use aiden_transcript_core::subagent_context_usage::{
    SubagentContextUsageByRunId, subagent_context_is_approaching_limit, subagent_context_usage_labels,
};
use aiden_transcript_core::subagent_tree::{
    SubagentTreeGroups, SubagentTreeNode, SubagentWorkflowLaneNode, SubagentWorkflowTreeNode, build_subagent_tree,
    build_subagent_workflow_trees, subagent_tree_is_expanded, subagent_tree_key_result,
};
use aiden_transcript_core::subagent_view::{
    SubagentRunView, SubagentViewState, snapshot_fields, subagent_activity_mark, subagent_model_display,
};
use aiden_transcript_core::subagent_view_state::{
    SubagentRunPresentation, SubagentRunPresentationState, ValidatedSubagentSnapshot, derive_subagent_run_presentation,
};

use crate::detail::{
    SubagentDetailHost, SubagentDetailProps, SubagentRefreshErrorKind, subagent_detail, subagent_detail_pending,
};
use crate::helper_chat::{
    HelperChatApprovalProps, HelperChatHandlers, HelperSurface, SubagentHelperChatHost, SubagentHelperChatProps,
    subagent_helper_chat,
};
use crate::panel_state::{
    SubagentDetailAnnouncementState, SubagentDetailPresentation, SubagentPanelFocusSurface,
    format_subagent_usage_summary_line, subagent_detail_pending_loading, subagent_detail_presentation,
    subagent_run_usage_total_tokens,
};
use aiden_subagents::escalation_v2::SubagentPendingEscalationView;
use aiden_transcript_core::subagent_helper_chat::subagent_helper_transcript_refetch_reason;
use aiden_transcript_core::subagent_transcript::MergedSubagentTranscript;
use aiden_ui::activity_mark::{self, ActivityMark as UiMark, MarkProps};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::typo::TABULAR;
use aiden_ui::{Pal, Type};
use rune::{El, Key, ScrollSpec, Tx, col, el, icon, row, text};

/// `#environment-subagents-panel`.
pub const ENVIRONMENT_SUBAGENTS_PANEL_KEY: &str = "environment-subagents-panel";

/// How long a live run may go without an update before it reads as stale
/// (`SUBAGENT_STALE_AFTER_MS` in `subagents-panel.tsx`).
pub const SUBAGENT_STALE_AFTER_MS: f64 = 120_000.0;

/// What the panel needs from its owner (`SubagentsPanelProps` callbacks and the panel's own
/// selection, compact-navigation and expansion state).
pub trait SubagentsPanelHost: 'static {
    /// `onSelectRun(runId)`: the row was chosen; on a narrow panel the detail replaces the list.
    fn subagents_select_run(&mut self, run_id: &str);
    /// The compact detail's Back control (`setCompactDetailRunId(null)`).
    fn subagents_back_to_list(&mut self);
    /// The roster's per-run expansion (`expansionByRunId`).
    fn subagents_tree_expansion(&self) -> &BTreeMap<String, bool>;
    fn subagents_set_tree_expansion(&mut self, expansion: BTreeMap<String, bool>);
    /// `onToggleLane(laneKey, !expanded)`: a workflow lane's disclosure (keyed
    /// `workflowId:laneId`), which was `expanded` as drawn.
    fn subagents_toggle_lane(&mut self, lane_key: &str, expanded: bool);
    /// `onResumeWorkflow(workflowId)`: only offered when [`SubagentsPanelProps::can_resume`].
    fn subagents_resume_workflow(&mut self, _workflow_id: &str) {}
    /// Which part of the panel last held focus (`focusedSurfaceRef`), so focus can come back to
    /// the same kind of place when that element goes away (a breakpoint, a selection repair or an
    /// owner replacement). `None` is the empty state or nothing yet.
    fn subagents_focus_surface(&self) -> Option<SubagentPanelFocusSurface> {
        None
    }
    fn subagents_set_focus_surface(&mut self, _surface: Option<SubagentPanelFocusSurface>) {}
}

/// `data-subagent-empty-heading`: the empty panel's focusable heading.
pub const SUBAGENT_EMPTY_HEADING_KEY: &str = "subagent-empty-heading";

/// Where focus goes when the element that held it inside the panel went away
/// (`subagentPanelBreakpointFocusTarget` and `SubagentOwnerFocusBoundary`): the empty heading,
/// the selected roster row after Back or a roster row, else the detail heading while the detail
/// shows, else the selected row.
fn panel_focus_destination(
    surface: Option<SubagentPanelFocusSurface>,
    empty: bool,
    roster_visible: bool,
    detail_visible: bool,
    selected_row: Option<&str>,
) -> Option<String> {
    if empty {
        return Some(SUBAGENT_EMPTY_HEADING_KEY.to_owned());
    }
    let row = selected_row.filter(|_| roster_visible).map(str::to_owned);
    let detail = detail_visible.then(|| crate::detail::SUBAGENT_DETAIL_HEADING_KEY.to_owned());
    match surface {
        Some(SubagentPanelFocusSurface::Back | SubagentPanelFocusSurface::Roster) => row.or(detail),
        Some(SubagentPanelFocusSurface::Detail) | None => detail.or(row),
    }
}

/// Inputs to [`view`].
pub struct SubagentsPanelProps<'a> {
    /// The chat's runs (`runs`), newest work first as the host merged them.
    pub runs: &'a [SubagentRunView],
    /// The selected run (`selectedRunId`); the first run when none is chosen or it is gone.
    pub selected_run_id: Option<&'a str>,
    /// `compactDetailRunId !== null`: a narrow panel shows only the selected detail.
    pub compact_detail: bool,
    /// The roster's per-run expansion.
    pub tree_expansion: &'a BTreeMap<String, bool>,
    /// Lane disclosures (`workflowId:laneId` → open).
    pub lane_expansion: &'a BTreeMap<String, bool>,
    /// Runs whose Stop request is in flight (`stopPendingRunIds`): they read "Stopping…".
    pub stop_pending: &'a BTreeSet<String>,
    /// Live context readings by run (`contextUsageByRunId`), shown on active rows only.
    pub context_usage: SubagentContextUsageByRunId,
    /// The panel clock (`useNowSecond`), in milliseconds.
    pub now_ms: f64,
    pub reduced_motion: bool,
    /// The selected run's detail (`SubagentDetail`), drawn by the host.
    pub detail: Option<El>,
    /// `onResumeWorkflow !== undefined`: the host can resume a stopped workflow.
    pub can_resume: bool,
    /// Workflows whose resume is in flight (`resumingWorkflowIds`): "Resuming…", disabled.
    pub resuming_workflow_ids: &'a BTreeSet<String>,
    /// `compact` (`width < 620`): the roster and the detail take turns.
    pub compact: bool,
    /// `selectedRunSnapshot`: a loaded saved detail for the selected run.
    pub selected_run_snapshot: Option<&'a SubagentRunSnapshot>,
    /// `handoffSnapshots`: terminal snapshots still waiting for conversation history.
    pub handoff_snapshots: &'a [ValidatedSubagentSnapshot],
    pub detail_loading: bool,
    pub detail_error: Option<&'a str>,
    pub effect_activity: &'a [SubagentEffectActivityV1],
    /// `stopErrorsByRunId`.
    pub stop_errors: &'a BTreeMap<String, String>,
    /// `onStopRun !== undefined`.
    pub can_stop: bool,
    /// `onRetryDetail !== undefined`.
    pub can_retry_detail: bool,
    /// `helperChat.transcriptRefreshFailed(runId)` for the selected run.
    pub transcript_refresh_failed: bool,
    /// `helperChat.onRetryTranscript !== undefined`.
    pub can_retry_transcript: bool,
    /// The theme the detail's Markdown result draws with.
    pub markdown: Option<&'a MarkdownTheme>,
    /// `helperChat`: show a helper's own conversation when one is saved or streaming.
    pub helper_chat: Option<PanelHelperChat<'a>>,
}

/// `approvalFor(run)`.
pub type HelperApprovalFor<'a> = dyn Fn(&SubagentRunSnapshot) -> Option<HelperChatApprovalProps> + 'a;

/// `SubagentsPanelHelperChat`: what the panel needs to show a helper's own conversation.
pub struct PanelHelperChat<'a> {
    /// `transcriptFor(runId)`: the saved conversation merged with what has streamed since.
    pub transcript_for: &'a dyn Fn(&str) -> MergedSubagentTranscript,
    /// `approvalFor(run)`: the approval this helper waits on.
    pub approval_for: Option<&'a HelperApprovalFor<'a>>,
    /// `expandedRunId`: the helper whose chat fills the main pane; the panel shows a placeholder.
    pub expanded_run_id: Option<&'a str>,
    /// `streamingHere(runId)`: this window receives the helper's streamed updates (default yes).
    pub streaming_here: Option<&'a dyn Fn(&str) -> bool>,
    /// `hasActiveHelpers(runId)`: a helper this one started is still active.
    pub has_active_helpers: Option<&'a dyn Fn(&str) -> bool>,
    /// `pendingEscalations`.
    pub pending_escalations: &'a [SubagentPendingEscalationView],
    /// The panel's `on*` handlers and `helperChat`'s (`onAskRetry`, `onExpand`, `onClose`, ...).
    pub handlers: HelperChatHandlers,
}

/// The React effect that reads a helper's saved conversation once per `[active, runId, reason]`.
#[derive(Debug, Clone, Default)]
pub struct HelperRefetchLatch {
    last: Option<(bool, Option<String>, Option<String>)>,
}

impl HelperRefetchLatch {
    /// Returns the `(runId, reason)` to read when the effect's dependencies changed.
    pub fn fire(&mut self, active: bool, request: Option<(String, String)>) -> Option<(String, String)> {
        let deps = (active, request.as_ref().map(|r| r.0.clone()), request.as_ref().map(|r| r.1.clone()));
        if self.last.as_ref() == Some(&deps) {
            return None;
        }
        self.last = Some(deps);
        request.filter(|_| active)
    }
}

/// `SUBAGENT_TRANSCRIPT_REFRESH_ERROR`.
pub const SUBAGENT_TRANSCRIPT_REFRESH_ERROR: &str = "Couldn't load this helper's conversation.";

/// `matchingDetailSnapshot(selectedRun, selectedRunSnapshot)`: the newer of the loaded detail and
/// the live snapshot for the same run and generation.
pub fn matching_detail_snapshot<'a>(
    selected_run: Option<&'a SubagentRunView>,
    selected_run_snapshot: Option<&'a SubagentRunSnapshot>,
) -> Option<&'a SubagentRunSnapshot> {
    let run = selected_run?;
    let loaded = selected_run_snapshot.filter(|snapshot| {
        let f = snapshot_fields(snapshot);
        f.run_id == run.run_id && f.generation_id == run.generation_id
    });
    let live = run.snapshot.as_ref();
    match (loaded, live) {
        (None, live) => live,
        (Some(loaded), None) => Some(loaded),
        (Some(loaded), Some(live)) => {
            if snapshot_fields(loaded).revision > snapshot_fields(live).revision {
                Some(loaded)
            } else {
                Some(live)
            }
        }
    }
}

/// `presentationByRunId`: Stopping… while a Stop is in flight, else the derived presentation.
pub fn subagent_run_presentation(props: &SubagentsPanelProps<'_>, run: &SubagentRunView) -> SubagentRunPresentation {
    if props.stop_pending.contains(&run.run_id) {
        return SubagentRunPresentation {
            state: SubagentRunPresentationState::Stopping,
            label: "Stopping…".to_owned(),
        };
    }
    derive_subagent_run_presentation(
        run.state,
        run.snapshot.as_ref(),
        props.handoff_snapshots,
        props.now_ms,
        SUBAGENT_STALE_AFTER_MS,
    )
}

impl SubagentsPanelProps<'_> {
    /// `subagentHelperTranscriptRefetchReason` for the selected helper: `(runId, reason)` when
    /// what this window holds of its conversation is incomplete.
    pub fn helper_refetch(&self) -> Option<(String, String)> {
        let helper = self.helper_chat.as_ref()?;
        let id = self.effective_selected_run_id()?;
        let run = self.runs.iter().find(|run| run.run_id == id)?;
        let snapshot = matching_detail_snapshot(Some(run), self.selected_run_snapshot)?;
        let f = snapshot_fields(snapshot);
        let merged = (helper.transcript_for)(f.run_id);
        let streaming = helper.streaming_here.is_none_or(|here| here(f.run_id));
        subagent_helper_transcript_refetch_reason(f.state, f.revision, &merged, streaming)
            .map(|reason| (f.run_id.to_owned(), reason))
    }

    /// The run the panel shows (`selectedRunId` when it is still in the list, else the first).
    pub fn effective_selected_run_id(&self) -> Option<&str> {
        self.selected_run_id
            .filter(|id| self.runs.iter().any(|run| run.run_id == *id))
            .or_else(|| self.runs.first().map(|run| run.run_id.as_str()))
    }

    /// `detailAnnouncementState`: what the selected run's detail says about itself, for
    /// [`crate::panel_state::subagent_detail_announcement`]. None while no detail is visible (no
    /// run, or the compact roster).
    pub fn detail_announcement_state(&self, owner_key: &str) -> Option<SubagentDetailAnnouncementState> {
        let id = self.effective_selected_run_id()?;
        let run = self.runs.iter().find(|run| run.run_id == id)?;
        if self.compact && !self.compact_detail {
            return None;
        }
        let detail_snapshot = matching_detail_snapshot(Some(run), self.selected_run_snapshot);
        let pending_loading =
            subagent_detail_pending_loading(true, detail_snapshot.is_some(), self.detail_loading, self.detail_error);
        let lifecycle = subagent_detail_presentation(true, detail_snapshot.is_some(), pending_loading)
            .unwrap_or(SubagentDetailPresentation::Unavailable);
        let saved = run.reference_message_id.is_some();
        let refreshing = saved && detail_snapshot.is_some() && self.detail_loading;
        let refresh_error = saved && detail_snapshot.is_some() && self.detail_error.is_some();
        let presentation = subagent_run_presentation(self, run);
        let detail_presentation = if self.stop_pending.contains(&run.run_id) {
            SubagentDetailPresentation::Stopping
        } else if self.stop_errors.contains_key(&run.run_id) {
            SubagentDetailPresentation::StopFailed
        } else if presentation.state == SubagentRunPresentationState::Saving {
            SubagentDetailPresentation::Saving
        } else if presentation.state == SubagentRunPresentationState::SaveDelayed {
            SubagentDetailPresentation::SaveDelayed
        } else if refreshing {
            SubagentDetailPresentation::Refreshing
        } else if refresh_error {
            SubagentDetailPresentation::RefreshFailed
        } else {
            lifecycle
        };
        Some(SubagentDetailAnnouncementState {
            owner_key: owner_key.to_owned(),
            run_id: run.run_id.clone(),
            label: run.label.clone(),
            saved,
            presentation: detail_presentation,
            status_label: (!presentation.label.is_empty()).then(|| presentation.label.clone()),
            activity: detail_snapshot.and_then(|snap| snapshot_fields(snap).activity).map(str::to_owned),
        })
    }
}

/// `workbench-panel.tsx`: the Subagents tabpanel stays mounted but `hidden` until it is opened.
pub fn standby() -> El {
    el().key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).role("tabpanel").label("Subagents").a11y_hidden().w(0.0).h(0.0)
}

/// The roster row's key for `run_id` (`data-subagent-run-id`).
pub fn roster_row_key(run_id: &str) -> String {
    format!("subagent-roster-row-{run_id}")
}

/// The roster row's Expand/Collapse chevron key.
pub fn roster_toggle_key(run_id: &str) -> String {
    format!("subagent-roster-toggle-{run_id}")
}

pub(crate) fn ui_mark(mark: ActivityMark) -> UiMark {
    match mark {
        ActivityMark::Bounce => UiMark::Bounce,
        ActivityMark::Glance => UiMark::Glance,
        ActivityMark::ScanGrid => UiMark::ScanGrid,
        ActivityMark::QuadShuffle => UiMark::QuadShuffle,
        ActivityMark::Compose => UiMark::Compose,
        ActivityMark::TriStep => UiMark::TriStep,
    }
}

/// `WORKFLOW_LANE_STATUS_PILL[status].label`.
fn workflow_status_label(status: SubagentWorkflowLaneStatus) -> &'static str {
    match status {
        SubagentWorkflowLaneStatus::Running => "Running",
        SubagentWorkflowLaneStatus::Completed => "Done",
        SubagentWorkflowLaneStatus::Blocked => "Blocked",
        SubagentWorkflowLaneStatus::Failed => "Failed",
        SubagentWorkflowLaneStatus::Skipped => "Skipped",
    }
}

fn workflow_status_pill(status: SubagentWorkflowLaneStatus, p: &Pal, t: &Type) -> El {
    let (label, color) = match status {
        SubagentWorkflowLaneStatus::Running => ("Running", BadgeColor::Gray),
        SubagentWorkflowLaneStatus::Completed => ("Done", BadgeColor::Green),
        SubagentWorkflowLaneStatus::Blocked => ("Blocked", BadgeColor::Warning),
        SubagentWorkflowLaneStatus::Failed => ("Failed", BadgeColor::Red),
        SubagentWorkflowLaneStatus::Skipped => ("Skipped", BadgeColor::Gray),
    };
    badge(label, color, true, p, t)
}

/// The visible `#environment-subagents-panel` tabpanel inside the Environment surface.
pub fn view<H: SubagentsPanelHost + SubagentDetailHost + SubagentHelperChatHost>(
    host: &H,
    mut props: SubagentsPanelProps<'_>,
    p: &Pal,
    t: &Type,
) -> El {
    let selected_id = props.effective_selected_run_id().map(str::to_owned);
    let detail_region = detail_region::<H>(host, &mut props, selected_id.as_deref(), p, t);
    let mut panel = col()
        .key(ENVIRONMENT_SUBAGENTS_PANEL_KEY)
        .role("tabpanel")
        .label("Subagents")
        .w_full()
        .h_full()
        .min_h(0.0)
        .padding(12.0)
        .gap(12.0)
        .scroll(ScrollSpec::default());

    // `SubagentOwnerFocusBoundary` / the breakpoint effect: when the focused element inside the
    // panel goes away, focus moves to the same kind of place in what replaced it, never when it
    // was already outside the panel.
    let empty = props.runs.is_empty();
    let compact_detail_shown = props.compact && props.compact_detail && selected_id.is_some();
    let roster_visible = !compact_detail_shown;
    let detail_visible = detail_region.is_some() && (!props.compact || compact_detail_shown);
    let selected_row = selected_id.as_deref().map(roster_row_key);
    // Rune hands focus whose element left to the nearest surviving container: the panel root
    // takes it (keyboard-only, never a Tab stop, no ring) and passes it to the destination.
    let rescued_row = selected_row.clone();
    panel = panel
        .focusable(true)
        .keyboard_focus_only()
        .tab_index(-1)
        .no_focus_ring()
        .on_focus_change(move |h: &mut H, focused: bool, tx: &mut Tx| {
            if !focused {
                return;
            }
            let surface = h.subagents_focus_surface();
            if let Some(key) =
                panel_focus_destination(surface, empty, roster_visible, detail_visible, rescued_row.as_deref())
            {
                tx.focus(key, tx.focus_visible());
            }
        })
        .on_focus_within_change(move |h: &mut H, within: bool, tx: &mut Tx| {
            if within || tx.focused().is_some() {
                return;
            }
            let surface = h.subagents_focus_surface();
            if let Some(key) =
                panel_focus_destination(surface, empty, roster_visible, detail_visible, selected_row.as_deref())
            {
                tx.focus(key, tx.focus_visible());
            }
        });

    if empty {
        return panel.child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .justify_center()
                .px(24.0)
                .py(40.0)
                .child(
                    text("No subagents yet")
                        .key(SUBAGENT_EMPTY_HEADING_KEY)
                        .focus_return(crate::detail::SUBAGENT_DETAIL_REGION_KEY)
                        .role("heading")
                        .level(2)
                        .focusable(true)
                        .tab_index(-1)
                        .font(t.strong)
                        .color(p.text)
                        .on_focus_change(|h: &mut H, focused: bool, _tx: &mut Tx| {
                            if focused {
                                h.subagents_set_focus_surface(None);
                            }
                        }),
                )
                .child(
                    text("Subagents used by this conversation will appear here.")
                        .font(t.small)
                        .color(p.text2)
                        .mt(4.0)
                        .max_w(384.0)
                        .wrap()
                        .align(rune::Align::Center),
                ),
        );
    }

    let has_selection = selected_id.is_some();
    if props.compact && props.compact_detail && has_selection {
        let back_focus = selected_id.clone();
        panel = panel.child(
            row().w_full().items_center().justify_between().child(
                Button::<H>::new("subagent-back-to-list", "Back to subagents")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&aiden_icons::lucide::ARROW_LEFT)
                    .on_press(move |host: &mut H, tx| {
                        host.subagents_back_to_list();
                        // `showRoster`: focus returns to the selected roster row.
                        if let Some(run_id) = &back_focus {
                            tx.focus(roster_row_key(run_id), tx.focus_visible());
                        }
                    })
                    .build(p, t)
                    .focus_return(crate::detail::SUBAGENT_ROSTER_KEY)
                    .on_focus_change(|h: &mut H, focused: bool, _tx: &mut Tx| {
                        if focused {
                            h.subagents_set_focus_surface(Some(SubagentPanelFocusSurface::Back));
                        }
                    }),
            ),
        );
        if let Some(detail) = detail_region {
            panel = panel.child(detail);
        }
        return panel;
    }

    // Workflow pipelines first, then the standalone roster tree.
    let partition = build_subagent_workflow_trees(props.runs);
    for workflow in &partition.workflows {
        panel = panel.child(workflow_section::<H>(&props, workflow, selected_id.as_deref(), p, t));
    }

    let tree = build_subagent_tree(&partition.standalone_runs);
    let groups = Rc::new(tree.clone());
    if !tree.active.is_empty() || !tree.done.is_empty() {
        // `SubagentRoster`: a "Subagent run hierarchy" tree with Active and Done groups.
        let mut hierarchy = col().role("tree").label("Subagent run hierarchy").focus_group().w_full().gap(2.0).px(6.0);
        for (heading, nodes) in [("Active", &tree.active), ("Done", &tree.done)] {
            if nodes.is_empty() {
                continue;
            }
            let mut group = col().role("group").label(format!("{heading} subagents")).w_full().gap(2.0).child(
                text(format!("{heading} · {}", nodes.len()))
                    .font(t.small_strong)
                    .color(p.text3)
                    .px(12.0)
                    .pt(12.0)
                    .pb(4.0),
            );
            for node in nodes {
                group = group.child(roster_node::<H>(&props, &groups, node, selected_id.as_deref(), p, t));
            }
            hierarchy = hierarchy.child(group);
        }
        panel = panel.child(
            col()
                .key(crate::detail::SUBAGENT_ROSTER_KEY)
                .role("navigation")
                .label("Subagents")
                .w_full()
                .on_focus_within_change(|h: &mut H, within: bool, _tx: &mut Tx| {
                    if within {
                        h.subagents_set_focus_surface(Some(SubagentPanelFocusSurface::Roster));
                    }
                })
                .child(hierarchy),
        );
    }

    if !props.compact
        && let Some(detail) = detail_region
    {
        panel = panel.child(el().h(1.0).w_full().fill(p.separator));
        panel = panel.child(detail);
    }
    panel
}

/// The selected run's `data-subagent-detail-region`: the host's helper chat (or its expanded
/// placeholder) when it has one, else `SubagentDetail`, else `SubagentDetailPending`.
fn detail_region<H: SubagentsPanelHost + SubagentDetailHost + SubagentHelperChatHost>(
    host: &H,
    props: &mut SubagentsPanelProps<'_>,
    selected_id: Option<&str>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let selected_run = props.runs.iter().find(|run| Some(run.run_id.as_str()) == selected_id)?;
    let helper = props.detail.take();
    let detail_snapshot = matching_detail_snapshot(Some(selected_run), props.selected_run_snapshot);
    let pending_loading =
        subagent_detail_pending_loading(true, detail_snapshot.is_some(), props.detail_loading, props.detail_error);
    let saved_detail = selected_run.reference_message_id.is_some();
    let saved_refreshing = saved_detail && detail_snapshot.is_some() && props.detail_loading;
    let saved_refresh_error = (saved_detail && detail_snapshot.is_some()).then_some(props.detail_error).flatten();
    let refresh_error =
        saved_refresh_error.or(props.transcript_refresh_failed.then_some(SUBAGENT_TRANSCRIPT_REFRESH_ERROR));
    let can_retry_refresh =
        if saved_refresh_error.is_some() { props.can_retry_detail } else { props.can_retry_transcript };
    let helper_chat = props.helper_chat.take();
    let helper_transcript =
        helper_chat.as_ref().zip(detail_snapshot).map(|(h, snap)| (h.transcript_for)(snapshot_fields(snap).run_id));
    let expanded_here = helper_chat
        .as_ref()
        .and_then(|h| h.expanded_run_id)
        .is_some_and(|id| detail_snapshot.is_some_and(|snap| snapshot_fields(snap).run_id == id));
    let inner = if let Some(helper) = helper {
        helper
    } else if let (true, Some(snapshot)) = (expanded_here, detail_snapshot) {
        // `data-subagent-helper-expanded-placeholder`: the chat is shown once, in the main pane.
        col()
            .key(format!("subagent-helper-expanded-placeholder-{}", snapshot_fields(snapshot).run_id))
            .w_full()
            .h_full()
            .min_h(0.0)
            .items_center()
            .justify_center()
            .gap(12.0)
            .px(24.0)
            .py(40.0)
            .child(
                text("Showing in the main chat")
                    .key(crate::detail::SUBAGENT_DETAIL_HEADING_KEY)
                    .focus_return(crate::detail::SUBAGENT_DETAIL_REGION_KEY)
                    .role("heading")
                    .level(2)
                    .focusable(true)
                    .tab_index(-1)
                    .font(t.strong)
                    .color(p.text),
            )
            .child(
                text(format!("\u{201c}{}\u{201d} is open in the main chat.", snapshot_fields(snapshot).label))
                    .max_w(384.0)
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            )
    } else if let (Some(snapshot), Some(helper), Some(transcript)) = (
        detail_snapshot,
        helper_chat.as_ref(),
        helper_transcript.as_ref().and_then(|merged| merged.transcript.as_ref()),
    ) {
        let f = snapshot_fields(snapshot);
        let presentation = subagent_run_presentation(props, selected_run);
        let context_usage =
            props.context_usage.get(&selected_run.run_id).filter(|_| selected_run.state.is_active()).copied();
        let mut handlers = helper.handlers;
        handlers.stop &= props.can_stop;
        handlers.retry_refresh = can_retry_refresh;
        handlers.back = false;
        handlers.return_to_main = false;
        #[allow(clippy::cast_possible_truncation)]
        let now_ms = props.now_ms as i64;
        subagent_helper_chat::<H>(
            host,
            SubagentHelperChatProps {
                surface: HelperSurface::Panel,
                run: snapshot,
                transcript,
                presentation: Some(&presentation),
                approval: helper.approval_for.and_then(|approval_for| approval_for(snapshot)),
                stop_pending: props.stop_pending.contains(&selected_run.run_id),
                stop_error: props.stop_errors.get(&selected_run.run_id).map(String::as_str),
                pending_escalation: helper.pending_escalations.iter().find(|e| e.run_id == f.run_id),
                expanded: false,
                waiting_on_main: None,
                has_active_helpers: helper.has_active_helpers.is_some_and(|active| active(f.run_id)),
                refresh_error,
                context_usage,
                now_ms,
                reduced_motion: props.reduced_motion,
                handlers,
                markdown: props.markdown,
                column_max_width: None,
            },
            p,
            t,
        )
    } else if let Some(snapshot) = detail_snapshot {
        let presentation = subagent_run_presentation(props, selected_run);
        let fallback_theme;
        let markdown = match props.markdown {
            Some(theme) => theme,
            None => {
                fallback_theme = MarkdownTheme::fallback(if p.dark {
                    aiden_theme::Scheme::Dark
                } else {
                    aiden_theme::Scheme::Light
                });
                &fallback_theme
            }
        };
        let context_usage =
            props.context_usage.get(&selected_run.run_id).filter(|_| selected_run.state.is_active()).copied();
        #[allow(clippy::cast_possible_truncation)]
        let now_ms = props.now_ms as i64;
        subagent_detail::<H>(
            host,
            &SubagentDetailProps {
                run: snapshot,
                effect_activity: props.effect_activity,
                can_stop: props.can_stop,
                stop_pending: props.stop_pending.contains(&selected_run.run_id),
                stop_error: props.stop_errors.get(&selected_run.run_id).map(String::as_str),
                presentation: Some(&presentation),
                refreshing: saved_refreshing,
                refresh_error,
                refresh_error_kind: if saved_refresh_error.is_some() {
                    SubagentRefreshErrorKind::Detail
                } else {
                    SubagentRefreshErrorKind::Conversation
                },
                can_retry_refresh,
                now_ms,
                context_usage,
                markdown,
            },
            p,
            t,
        )
    } else {
        #[allow(clippy::cast_possible_truncation)]
        let now_ms = props.now_ms as i64;
        subagent_detail_pending::<H>(
            selected_run,
            pending_loading,
            !pending_loading,
            props.can_retry_detail,
            props.reduced_motion,
            now_ms,
            p,
            t,
        )
    };
    Some(
        col()
            .key(crate::detail::SUBAGENT_DETAIL_REGION_KEY)
            .focus_return(crate::detail::SUBAGENT_ROSTER_KEY)
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .min_w(0.0)
            .on_focus_within_change(|h: &mut H, within: bool, _tx: &mut Tx| {
                if within {
                    h.subagents_set_focus_surface(Some(SubagentPanelFocusSurface::Detail));
                }
            })
            .child(inner),
    )
}

/// One roster row and its nested child runs (`RosterNode`): the Expand/Collapse chevron (or an
/// equal spacer), the treeitem, then a "Children of …" group while it is expanded.
fn roster_node<H: SubagentsPanelHost>(
    props: &SubagentsPanelProps<'_>,
    groups: &Rc<SubagentTreeGroups>,
    node: &SubagentTreeNode,
    selected_id: Option<&str>,
    p: &Pal,
    t: &Type,
) -> El {
    let run = &node.run;
    let run_id = run.run_id.clone();
    let selected = selected_id == Some(run_id.as_str());
    let activity = run.snapshot.as_ref().and_then(|snapshot| snapshot_fields(snapshot).activity);
    let mark = subagent_activity_mark(run.state, run.role, activity);
    let role = run.role.map(|r| r.as_str()).unwrap_or("unknown");
    let expanded = subagent_tree_is_expanded(node, props.tree_expansion);
    // `presentationByRunId`: Stopping…, or the stale-active / saving copy (`displayState`).
    let presentation = subagent_run_presentation(props, run);
    let display_state = presentation.label;
    // `stateTone`, and `presentation.state === "stale_active"`.
    let state_ink = match run.state {
        SubagentViewState::Failed => p.support[0].fill,
        SubagentViewState::TimedOut | SubagentViewState::NeedsAttention => p.support[2].fill,
        _ if presentation.state == SubagentRunPresentationState::StaleActive => p.support[2].fill,
        _ => p.text3,
    };
    // `contextUsageByRunId`: supplied for active runs only.
    let context_usage = props.context_usage.get(&run_id).filter(|_| run.state.is_active()).copied();
    let context_labels = context_usage.map(subagent_context_usage_labels);
    let pending_question = subagent_pending_question(run.state.wire_name(), activity);
    let recorded_model = run
        .snapshot
        .as_ref()
        .filter(|snapshot| snapshot_fields(snapshot).model_selection.is_some())
        .map(subagent_model_display);
    let hidden = if expanded { 0 } else { node.descendant_count };
    let active_descendants = (node.active_descendant_count > 0).then(|| {
        let n = node.active_descendant_count;
        format!("{n} active descendant{}", if n == 1 { "" } else { "s" })
    });
    let mut label = format!("{}, {role}, {display_state}", run.label);
    if let Some(question) = &pending_question {
        label.push_str(&format!(": {question}"));
    }
    if let Some(descendants) = &active_descendants {
        label.push_str(&format!(", {descendants}"));
    }
    if let Some(model) = &recorded_model {
        label.push_str(&format!(", {}", model.spoken));
    }
    if let Some(labels) = &context_labels {
        label.push_str(&format!(", {}", labels.spoken));
    }
    if hidden > 0 {
        label.push_str(&format!(", {hidden} hidden descendant{}", if hidden == 1 { "" } else { "s" }));
    }

    let mut lines = col().grow(1.0).min_w(0.0).child(text(&run.label).font(t.small_strong).color(p.text).truncate());
    lines = lines.child(
        text(pending_question.clone().unwrap_or_else(|| {
            run.snapshot.as_ref().map_or_else(
                || if run.role.is_none() { "Saved subagent result".to_owned() } else { role.to_owned() },
                |snapshot| snapshot_fields(snapshot).task_preview.to_owned(),
            )
        }))
        .key(format!("subagent-task-{run_id}"))
        .font(t.small)
        .color(p.text2)
        .mt(2.0)
        .truncate(),
    );
    if let Some(model) = recorded_model.as_ref().filter(|model| model.child_specific) {
        let line = [Some(model.model.as_str()), model.effort].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        lines = lines
            .child(text(line).key(format!("subagent-model-{run_id}")).font(t.small).color(p.text3).mt(2.0).truncate());
    }
    let usage = match &run.snapshot {
        Some(SubagentRunSnapshot::V2(snapshot)) => snapshot.usage.as_ref(),
        _ => None,
    };
    if let Some(usage) = usage.filter(|usage| subagent_run_usage_total_tokens(usage) > 0) {
        let line = format_subagent_usage_summary_line(usage);
        lines = lines.child(
            text(line)
                .key(format!("subagent-usage-{run_id}"))
                .font(t.small.features(TABULAR))
                .color(p.text3)
                .mt(2.0)
                .truncate(),
        );
    }
    let mut item = row()
        .key(roster_row_key(&run_id))
        .role("treeitem")
        .label(label)
        .level(node.level)
        .position_in_set(node.position, node.set_size)
        .focusable(true)
        .focus_selected(selected)
        .w_full()
        .items_center()
        .gap(8.0)
        .px(8.0)
        .py(8.0)
        .button_shape()
        .fill(if selected { p.list_selection } else { rune::Color::TRANSPARENT })
        .hover_fill(p.list_hover)
        .focus_fill(p.list_selection)
        .child(activity_mark::view(
            MarkProps { mark: ui_mark(mark), size: 16.0, active: run.state.is_active(), level: None },
            p.text2,
            props.reduced_motion,
            props.now_ms / 1000.0,
        ))
        .child(lines);
    if let (Some(labels), Some(usage)) = (&context_labels, context_usage) {
        // `title="Context window: {amount} ({percent})"`; `text-support-warning` near the limit.
        let ink = if subagent_context_is_approaching_limit(usage) { p.support[2].fill } else { p.text3 };
        item = item.child(
            row()
                .key(format!("subagent-context-usage-{run_id}"))
                .description(format!("Context window: {} ({})", labels.amount, labels.percent))
                .items_center()
                .gap(4.0)
                .child(icon(&aiden_icons::lucide::CIRCLE_GAUGE, 14.0).color(ink).a11y_hidden())
                .child(text(&labels.percent).font(t.small).color(ink).nowrap()),
        );
    }
    if hidden > 0 {
        item = item.child(text(format!("+{hidden}")).font(t.small).color(p.text3).nowrap());
    }
    item = item.child(
        text(match &active_descendants {
            Some(_) => format!("{} active · {display_state}", node.active_descendant_count),
            None => display_state.clone(),
        })
        .key(format!("subagent-state-{run_id}"))
        .font(t.small)
        .color(state_ink)
        .max_w(144.0)
        .truncate(),
    );
    if !node.children.is_empty() {
        item = item.expanded(expanded);
    }
    let key_groups = Rc::clone(groups);
    let key_run = run_id.clone();
    let press_run = run_id.clone();
    let item = item
        .on_key(move |host: &mut H, event, tx| roster_key(host, &key_groups, &key_run, &event.key, tx))
        .on_press(move |host: &mut H| host.subagents_select_run(&press_run));
    // React's row: an Expand/Collapse chevron (`tabIndex={-1}`, `size-6`, `ml-1`) or an equal
    // spacer, then the treeitem; a nested row is inset (`pl-5`).
    let toggle = if node.children.is_empty() {
        el().size(24.0, 24.0).a11y_hidden()
    } else {
        let toggle_run = run_id.clone();
        Button::<H>::new(
            roster_toggle_key(&run_id),
            format!("{} {}", if expanded { "Collapse" } else { "Expand" }, run.label),
        )
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(if expanded { &aiden_icons::lucide::CHEVRON_DOWN } else { &aiden_icons::lucide::CHEVRON_RIGHT })
        .icon_only()
        .icon_size(14.0)
        .tint(p.text3)
        .on_press(move |host: &mut H, _| {
            let mut expansion = host.subagents_tree_expansion().clone();
            expansion.insert(toggle_run.clone(), !expanded);
            host.subagents_set_tree_expansion(expansion);
        })
        .build(p, t)
        .size(24.0, 24.0)
        .tab_index(-1)
    };
    let mut wrapper = col().w_full().child(
        row()
            .w_full()
            .items_center()
            .pl(if node.level == 2 { 20.0 } else { 0.0 })
            .child(el().w(4.0))
            .child(toggle)
            .child(item.grow(1.0).min_w(0.0)),
    );
    if !node.children.is_empty() && expanded {
        let mut children = col().role("group").label(format!("Children of {}", run.label)).w_full().gap(2.0);
        for child in &node.children {
            children = children.child(roster_node::<H>(props, groups, child, selected_id, p, t));
        }
        wrapper = wrapper.child(children);
    }
    wrapper
}

/// `SubagentRoster`'s `handleKeyDown`: the arrows, Home and End move focus (and open or close a
/// branch) through `subagentTreeKeyResult`.
fn roster_key<H: SubagentsPanelHost>(
    host: &mut H,
    groups: &SubagentTreeGroups,
    run_id: &str,
    key: &Key,
    tx: &mut Tx,
) -> bool {
    let name = match key {
        Key::Up => "ArrowUp",
        Key::Down => "ArrowDown",
        Key::Left => "ArrowLeft",
        Key::Right => "ArrowRight",
        Key::Home => "Home",
        Key::End => "End",
        _ => return false,
    };
    let result = subagent_tree_key_result(groups, host.subagents_tree_expansion(), run_id, name);
    host.subagents_set_tree_expansion(result.expansion);
    if let Some(focus) = result.focus_run_id {
        tx.focus(roster_row_key(&focus), true);
    }
    true
}

fn workflow_section<H: SubagentsPanelHost>(
    props: &SubagentsPanelProps<'_>,
    workflow: &SubagentWorkflowTreeNode,
    selected_id: Option<&str>,
    p: &Pal,
    t: &Type,
) -> El {
    let lanes = workflow.lanes.len();
    let mut section = col()
        .key(format!("subagent-workflow-{}", workflow.workflow_id))
        .role("group")
        .label(format!("Pipeline {}", workflow.label))
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    text(format!("{} · {lanes} lane{}", workflow.label, if lanes == 1 { "" } else { "s" }))
                        .font(t.small_strong)
                        .color(p.text2),
                )
                .child({
                    let mut trailing = row().items_center().gap(6.0).child(
                        text(format!("{}/{}", workflow.completed_stages, workflow.total_stages))
                            .font(t.mini)
                            .color(p.text3),
                    );
                    if workflow.can_resume_workflow && props.can_resume {
                        trailing = trailing.child(resume_button::<H>(props, workflow, p, t));
                    }
                    trailing
                }),
        );
    for lane in &workflow.lanes {
        section = section.child(workflow_lane::<H>(props, lane, selected_id, p, t));
    }
    section
}

/// `subagent-roster.tsx` WorkflowSection: the explicit Resume control of a stopped workflow.
fn resume_button<H: SubagentsPanelHost>(
    props: &SubagentsPanelProps<'_>,
    workflow: &SubagentWorkflowTreeNode,
    p: &Pal,
    t: &Type,
) -> El {
    let resuming = props.resuming_workflow_ids.contains(&workflow.workflow_id);
    let workflow_id = workflow.workflow_id.clone();
    Button::<H>::new(
        format!("subagent-resume-workflow-{}", workflow.workflow_id),
        if resuming { "Resuming…" } else { "Resume" },
    )
    .aria_label(format!("Resume workflow {}", workflow.label))
    .variant(Variant::Muted)
    .size(Size::Small)
    .disabled(resuming)
    .on_press(move |host: &mut H, _| host.subagents_resume_workflow(&workflow_id))
    .build(p, t)
}

fn workflow_lane<H: SubagentsPanelHost>(
    props: &SubagentsPanelProps<'_>,
    lane: &SubagentWorkflowLaneNode,
    selected_id: Option<&str>,
    p: &Pal,
    t: &Type,
) -> El {
    let lane_key = format!("{}:{}", lane.workflow_id, lane.lane_id);
    // `laneExpansion[laneKey] ?? (running || blocked || failed || holds the selected stage)`.
    let expanded = props.lane_expansion.get(&lane_key).copied().unwrap_or_else(|| {
        matches!(
            lane.status,
            SubagentWorkflowLaneStatus::Running
                | SubagentWorkflowLaneStatus::Blocked
                | SubagentWorkflowLaneStatus::Failed
        ) || lane.stages.iter().any(|stage| selected_id == Some(stage.run.run_id.as_str()))
    });
    let stepper = format!("{}/{}", lane.current_stage_number, lane.stage_count);
    let pill_label = workflow_status_label(lane.status);
    // The disclosure button's name is its content (`label`, `Blocked at …`, stepper, pill).
    let mut name = lane.label.clone();
    if let Some(blocked) = &lane.blocked_by_stage_key {
        name.push_str(&format!(" Blocked at {blocked}"));
    }
    name.push_str(&format!(" {stepper} {pill_label}"));
    let mut title = col().grow(1.0).min_w(0.0).child(text(&lane.label).font(t.small_strong).color(p.text).truncate());
    if let Some(blocked) = &lane.blocked_by_stage_key {
        title = title.child(text(format!("Blocked at {blocked}")).font(t.small).color(p.text3).truncate());
    }
    // `data-subagent-workflow-lane` (its status reads from the pill).
    let mut lane_col =
        col().key(format!("subagent-workflow-lane-{}", lane.lane_id)).w_full().radius(RADII.control).child(
            row()
                .key(format!("subagent-workflow-lane-btn-{}", lane.lane_id))
                .role("button")
                .label(name)
                .expanded(expanded)
                .focusable(true)
                .w_full()
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .button_shape()
                .hover_fill(p.list_hover)
                .focus_fill(p.list_selection)
                .on_press(move |host: &mut H| host.subagents_toggle_lane(&lane_key, expanded))
                .child(
                    icon(
                        if expanded { &aiden_icons::lucide::CHEVRON_DOWN } else { &aiden_icons::lucide::CHEVRON_RIGHT },
                        14.0,
                    )
                    .color(p.text3)
                    .a11y_hidden(),
                )
                .child(title)
                .child(
                    text(&stepper)
                        .key(format!("subagent-workflow-stepper-{}-{stepper}", lane.lane_id))
                        .font(t.small)
                        .color(p.text3),
                )
                .child(el().key(format!("subagent-workflow-pill-{}", lane.lane_id)).child(workflow_status_pill(
                    lane.status,
                    p,
                    t,
                ))),
        );
    if expanded {
        let mut stages = col().role("group").label(format!("Stages in {}", lane.label)).w_full().pl(20.0).gap(2.0);
        for stage in &lane.stages {
            let run_id = stage.run.run_id.clone();
            let is_selected = selected_id == Some(run_id.as_str());
            let role = stage.run.role.map(|r| r.as_str()).unwrap_or("unknown");
            let mut sub = format!("{}/{} · {role}", stage.stage_index + 1, stage.stage_count);
            if stage.status == SubagentWorkflowLaneStatus::Skipped
                && let Some(blocked) = &stage.blocked_by_stage_key
            {
                sub.push_str(&format!(" · Skipped ({blocked})"));
            }
            let activity = stage.run.snapshot.as_ref().and_then(|snapshot| snapshot_fields(snapshot).activity);
            let mark = subagent_activity_mark(stage.run.state, stage.run.role, activity);
            let mut stage_row = row()
                .key(format!("subagent-workflow-stage-{}", stage.stage_key))
                .role("button")
                .label(format!("{} {sub} {}", stage.run.label, workflow_status_label(stage.status)))
                .focusable(true)
                .w_full()
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .button_shape()
                .fill(if is_selected { p.list_selection } else { rune::Color::TRANSPARENT })
                .hover_fill(p.list_hover)
                .focus_fill(p.list_selection)
                .on_press(move |host: &mut H| host.subagents_select_run(&run_id))
                .child(activity_mark::view(
                    MarkProps { mark: ui_mark(mark), size: 16.0, active: stage.run.state.is_active(), level: None },
                    p.text2,
                    props.reduced_motion,
                    props.now_ms / 1000.0,
                ))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(&stage.run.label).font(t.small).color(p.text).truncate())
                        .child(text(sub).font(t.small).color(p.text3).truncate()),
                )
                .child(workflow_status_pill(stage.status, p, t));
            if is_selected {
                // `aria-current="true"`.
                stage_row = stage_row.current(rune::Current::True);
            }
            stages = stages.child(stage_row);
        }
        lane_col = lane_col.child(stages);
    }
    lane_col
}
