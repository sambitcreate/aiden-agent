//! The Subagents panel's pure state (`renderer/lib/subagent-panel-state.ts` from
//! `subagentLiveSummary` on, and `renderer/lib/subagent-usage-format.ts`): live summaries and the
//! one polite announcement coordinator, saved-detail announcements, focus frames, the compact
//! breakpoint focus target, and the detail's growth-follow decision.

use aiden_subagents::wire::{SubagentRunSnapshot, SubagentRunUsageSummaryV2};
use aiden_transcript_core::subagent_view::{
    SubagentRunView, SubagentViewState, snapshot_fields, subagent_run_progress_label, subagent_status_counts,
};
use aiden_transcript_core::subagent_view_state::{resolve_subagent_selection, split_subagent_run_views};

struct LiveSummaryRun<'a> {
    run_id: &'a str,
    label: &'a str,
    state: SubagentViewState,
    activity: Option<&'a str>,
    updated_at: Option<i64>,
}

fn counts_text(states: &[SubagentViewState], separator: &str) -> String {
    subagent_status_counts(states)
        .into_iter()
        .map(|(word, count)| format!("{count} {}", word.as_str().to_lowercase()))
        .collect::<Vec<_>>()
        .join(separator)
}

fn format_subagent_live_summary(active: &[LiveSummaryRun<'_>], terminal_states: &[SubagentViewState]) -> String {
    let active_states: Vec<SubagentViewState> = active.iter().map(|run| run.state).collect();
    let active_summary = counts_text(&active_states, ", ");
    let mut latest: Option<&LiveSummaryRun<'_>> = None;
    for run in active {
        let replace = match latest {
            None => true,
            Some(current) => {
                let (a, b) = (run.updated_at.unwrap_or(0), current.updated_at.unwrap_or(0));
                a > b
                    || (a == b
                        && (run.label > current.label || (run.label == current.label && run.run_id > current.run_id)))
            }
        };
        if replace {
            latest = Some(run);
        }
    }
    let outcome_summary = counts_text(terminal_states, "; ");
    let n = active.len();
    let mut active_lead = format!("{n} active subagent{}", if n == 1 { "" } else { "s" });
    if !active_summary.is_empty() {
        active_lead.push_str(&format!(": {active_summary}"));
    }
    let latest_summary = latest.map_or_else(String::new, |run| {
        format!(" Latest active update: {}, {}.", run.label, subagent_run_progress_label(run.state, run.activity))
    });
    let outcome = if outcome_summary.is_empty() { "0 done".to_owned() } else { outcome_summary };
    format!("{active_lead}; {outcome}.{latest_summary}")
}

/// `subagentLiveSummary`.
pub fn subagent_live_summary(runs: &[SubagentRunView]) -> String {
    let split = split_subagent_run_views(runs);
    let active: Vec<LiveSummaryRun<'_>> = split
        .active
        .iter()
        .map(|run| {
            let fields = run.snapshot.as_ref().map(snapshot_fields);
            LiveSummaryRun {
                run_id: &run.run_id,
                label: &run.label,
                state: run.state,
                activity: fields.and_then(|f| f.activity),
                updated_at: fields.map(|f| f.updated_at),
            }
        })
        .collect();
    let done: Vec<SubagentViewState> = split.done.iter().map(|run| run.state).collect();
    format_subagent_live_summary(&active, &done)
}

/// `subagentSnapshotLiveSummary`.
pub fn subagent_snapshot_live_summary(runs: &[SubagentRunSnapshot]) -> String {
    let fields: Vec<_> = runs.iter().map(snapshot_fields).collect();
    let active: Vec<LiveSummaryRun<'_>> = fields
        .iter()
        .filter(|f| f.state.is_active())
        .map(|f| LiveSummaryRun {
            run_id: f.run_id,
            label: f.label,
            state: f.state,
            activity: f.activity,
            updated_at: Some(f.updated_at),
        })
        .collect();
    let terminal: Vec<SubagentViewState> = fields.iter().filter(|f| !f.state.is_active()).map(|f| f.state).collect();
    format_subagent_live_summary(&active, &terminal)
}

/// `subagentSnapshotLiveSummaryIsTerminal`.
pub fn subagent_snapshot_live_summary_is_terminal(runs: &[SubagentRunSnapshot]) -> bool {
    !runs.is_empty() && runs.iter().all(|run| !snapshot_fields(run).state.is_active())
}

/// The coordinator's debounce (`schedule(…, 120)`).
pub const SUBAGENT_ANNOUNCEMENT_DEBOUNCE_MS: u64 = 120;

#[derive(Debug, Clone)]
struct PendingLive {
    owner_key: String,
    summary: String,
    terminal: bool,
}

#[derive(Debug, Clone)]
struct PendingDetail {
    owner_key: String,
    message: String,
}

/// `SubagentLiveAnnouncementCoordinator`: the one Subagents live-region debounce. Its single
/// timer is armed through `schedule` (returning an id) and cancelled through `cancel`; the owner
/// calls [`Self::fire`] when the scheduled timer elapses. Published sentences go to `publish`.
pub struct SubagentLiveAnnouncementCoordinator {
    owner_key: Option<String>,
    state_key: String,
    pending_live: Option<PendingLive>,
    pending_detail: Option<PendingDetail>,
    timer: Option<u64>,
    publish: Box<dyn FnMut(String)>,
    schedule: Box<dyn FnMut(u64) -> u64>,
    cancel: Box<dyn FnMut(u64)>,
}

impl SubagentLiveAnnouncementCoordinator {
    pub fn new(
        publish: impl FnMut(String) + 'static,
        schedule: impl FnMut(u64) -> u64 + 'static,
        cancel: impl FnMut(u64) + 'static,
    ) -> Self {
        Self {
            owner_key: None,
            state_key: String::new(),
            pending_live: None,
            pending_detail: None,
            timer: None,
            publish: Box::new(publish),
            schedule: Box::new(schedule),
            cancel: Box::new(cancel),
        }
    }

    /// The armed timer's id, if any.
    pub fn timer(&self) -> Option<u64> {
        self.timer
    }

    /// `update(ownerKey, summary, terminal)`.
    pub fn update(&mut self, owner_key: &str, summary: &str, terminal: bool) {
        let state_key = format!("{owner_key:?}\u{0}{summary:?}\u{0}{terminal}");
        if state_key == self.state_key {
            return;
        }
        self.state_key = state_key;
        let owner_changed = self.owner_key.as_deref().is_some_and(|owner| owner != owner_key);
        if owner_changed {
            self.clear_pending();
        }
        self.owner_key = Some(owner_key.to_owned());

        if summary.is_empty() {
            let pending_live = self.pending_live.take();
            match pending_live {
                Some(live) if live.owner_key == owner_key && live.terminal => {
                    if self.pending_detail.is_some() {
                        self.pending_live = Some(live);
                        self.ensure_timer(false);
                    } else {
                        self.cancel_timer();
                        (self.publish)(live.summary);
                    }
                }
                _ => {
                    if self.pending_detail.is_none() {
                        self.cancel_timer();
                        (self.publish)(String::new());
                    }
                }
            }
            return;
        }

        if owner_changed {
            (self.publish)(String::new());
        }
        self.pending_live =
            Some(PendingLive { owner_key: owner_key.to_owned(), summary: summary.to_owned(), terminal });
        let reset = self.pending_detail.is_none();
        self.ensure_timer(reset);
    }

    /// `announceDetail(ownerKey, message)`.
    pub fn announce_detail(&mut self, owner_key: &str, message: &str) {
        if self.owner_key.as_deref() != Some(owner_key) || message.is_empty() {
            return;
        }
        self.pending_detail = Some(PendingDetail { owner_key: owner_key.to_owned(), message: message.to_owned() });
        self.ensure_timer(true);
    }

    /// `dispose()`.
    pub fn dispose(&mut self) {
        self.clear_pending();
        self.owner_key = None;
        self.state_key.clear();
    }

    /// The scheduled callback: the timer elapsed.
    pub fn fire(&mut self) {
        if self.timer.take().is_none() {
            return;
        }
        if let Some(detail) = self.pending_detail.take() {
            if self.owner_key.as_deref() == Some(detail.owner_key.as_str()) {
                (self.publish)(detail.message);
            }
        } else if let Some(live) = self.pending_live.take()
            && self.owner_key.as_deref() == Some(live.owner_key.as_str())
        {
            (self.publish)(live.summary);
        }
        if self.pending_detail.is_some() || self.pending_live.is_some() {
            self.ensure_timer(false);
        }
    }

    fn ensure_timer(&mut self, reset: bool) {
        if reset {
            self.cancel_timer();
        }
        if self.timer.is_some() {
            return;
        }
        self.timer = Some((self.schedule)(SUBAGENT_ANNOUNCEMENT_DEBOUNCE_MS));
    }

    fn cancel_timer(&mut self) {
        if let Some(timer) = self.timer.take() {
            (self.cancel)(timer);
        }
    }

    fn clear_pending(&mut self) {
        self.cancel_timer();
        self.pending_live = None;
        self.pending_detail = None;
    }
}

/// `subagentPanelOwnerKey`: `JSON.stringify([chatId ?? null, workspaceId ?? null])`.
pub fn subagent_panel_owner_key(chat_id: Option<&str>, workspace_id: Option<&str>) -> String {
    let part = |value: Option<&str>| value.map_or_else(|| "null".to_owned(), serde_json_string);
    format!("[{},{}]", part(chat_id), part(workspace_id))
}

fn serde_json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `SubagentPanelSelectionState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentPanelSelectionState {
    pub run_id: Option<String>,
    pub loading: bool,
}

/// `subagentPanelSelectionState`.
pub fn subagent_panel_selection_state(
    runs: &[SubagentRunView],
    selected_run_id: Option<&str>,
    active: bool,
    detail_loading: bool,
    detail_error: Option<&str>,
) -> SubagentPanelSelectionState {
    let run_id =
        if active { resolve_subagent_selection(selected_run_id, runs) } else { selected_run_id.map(str::to_owned) };
    let selected_run = runs.iter().find(|run| Some(run.run_id.as_str()) == run_id.as_deref());
    let selection_commit_pending = active && run_id.as_deref() != selected_run_id;
    let loading = detail_loading
        || (selection_commit_pending
            && selected_run.is_some_and(|run| run.snapshot.is_none())
            && detail_error.is_none());
    SubagentPanelSelectionState { run_id, loading }
}

/// `subagentDetailRestoreRunId`.
pub fn subagent_detail_restore_run_id(selected_run: Option<&SubagentRunView>) -> Option<String> {
    selected_run.map(|run| run.run_id.clone())
}

/// `SubagentPanelFocusSurface`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentPanelFocusSurface {
    Back,
    Detail,
    Roster,
}

/// `SubagentPanelBreakpointFocusTarget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentPanelBreakpointFocusTarget {
    Detail,
    Roster,
}

/// `subagentPanelBreakpointFocusTarget`.
pub fn subagent_panel_breakpoint_focus_target(
    previous_compact: bool,
    next_compact: bool,
    focused_surface: Option<SubagentPanelFocusSurface>,
) -> Option<SubagentPanelBreakpointFocusTarget> {
    if previous_compact == next_compact {
        return None;
    }
    match focused_surface? {
        SubagentPanelFocusSurface::Detail => Some(SubagentPanelBreakpointFocusTarget::Detail),
        _ => Some(SubagentPanelBreakpointFocusTarget::Roster),
    }
}

/// `subagentDetailPendingLoading`.
pub fn subagent_detail_pending_loading(
    has_selected_run: bool,
    has_detail_snapshot: bool,
    detail_loading: bool,
    detail_error: Option<&str>,
) -> bool {
    if !has_selected_run || has_detail_snapshot || detail_error.is_some() {
        return false;
    }
    detail_loading
}

/// `SubagentDetailPresentation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentDetailPresentation {
    Loading,
    Unavailable,
    Loaded,
    Refreshing,
    RefreshFailed,
    Stopping,
    StopFailed,
    Saving,
    SaveDelayed,
}

impl SubagentDetailPresentation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Unavailable => "unavailable",
            Self::Loaded => "loaded",
            Self::Refreshing => "refreshing",
            Self::RefreshFailed => "refresh_failed",
            Self::Stopping => "stopping",
            Self::StopFailed => "stop_failed",
            Self::Saving => "saving",
            Self::SaveDelayed => "save_delayed",
        }
    }
}

/// `subagentDetailPresentation`.
pub fn subagent_detail_presentation(
    has_selected_run: bool,
    has_detail_snapshot: bool,
    pending_detail_loading: bool,
) -> Option<SubagentDetailPresentation> {
    if !has_selected_run {
        return None;
    }
    Some(if has_detail_snapshot {
        SubagentDetailPresentation::Loaded
    } else if pending_detail_loading {
        SubagentDetailPresentation::Loading
    } else {
        SubagentDetailPresentation::Unavailable
    })
}

/// `SubagentDetailAnnouncementState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentDetailAnnouncementState {
    pub owner_key: String,
    pub run_id: String,
    pub label: String,
    pub saved: bool,
    pub presentation: SubagentDetailPresentation,
    pub activity: Option<String>,
    pub status_label: Option<String>,
}

/// `subagentDetailAnnouncement`: one complete sentence for the panel's single polite region.
pub fn subagent_detail_announcement(
    previous: Option<&SubagentDetailAnnouncementState>,
    next: Option<&SubagentDetailAnnouncementState>,
) -> Option<String> {
    use SubagentDetailPresentation as P;
    let next = next?;
    let same_run = previous.is_some_and(|prev| prev.owner_key == next.owner_key && prev.run_id == next.run_id);
    let prev_presentation = previous.map(|prev| prev.presentation);
    let label = &next.label;

    if next.presentation == P::Stopping {
        return (!same_run || prev_presentation != Some(P::Stopping)).then(|| format!("Stopping {label}."));
    }
    if next.presentation == P::StopFailed && (!same_run || prev_presentation == Some(P::Stopping)) {
        return Some(format!("Could not stop {label}. Try again if the run is still available."));
    }
    if matches!(next.presentation, P::Saving | P::SaveDelayed)
        && (!same_run || prev_presentation != Some(next.presentation))
    {
        let status = next.status_label.as_deref().unwrap_or("Subagent outcome is waiting for conversation history");
        return Some(format!("{label}: {status}."));
    }
    if next.saved && next.presentation == P::Refreshing {
        return Some(if same_run && prev_presentation == Some(P::RefreshFailed) {
            format!("Retrying saved activity for {label}.")
        } else {
            format!("Refreshing saved activity for {label}.")
        });
    }
    if next.saved && next.presentation == P::RefreshFailed && (!same_run || prev_presentation != Some(P::RefreshFailed))
    {
        return Some(format!(
            "Could not refresh saved activity for {label}. Showing the last available activity. Retry is available."
        ));
    }
    if next.saved && next.presentation == P::Loading {
        return Some(if same_run && prev_presentation == Some(P::Unavailable) {
            format!("Retrying saved activity for {label}.")
        } else {
            format!("Loading saved activity for {label}.")
        });
    }
    if next.saved
        && next.presentation == P::Loaded
        && same_run
        && matches!(prev_presentation, Some(P::Loading | P::Refreshing))
    {
        let action = if prev_presentation == Some(P::Refreshing) { "refreshed" } else { "loaded" };
        return Some(match &next.activity {
            Some(activity) => format!("Saved activity {action} for {label}. {activity}."),
            None => format!("Saved activity {action} for {label}."),
        });
    }
    if next.saved && next.presentation == P::Unavailable && (!same_run || prev_presentation == Some(P::Loading)) {
        return Some(format!("Could not load saved activity for {label}. Retry is available."));
    }
    None
}

/// `subagentDetailFocusFrame`.
pub fn subagent_detail_focus_frame(
    run_id: &str,
    generation_id: &str,
    has_detail_snapshot: bool,
    pending_detail_loading: bool,
    detail_request_version: u64,
) -> String {
    let presentation = if has_detail_snapshot {
        SubagentDetailPresentation::Loaded
    } else if pending_detail_loading {
        SubagentDetailPresentation::Loading
    } else {
        SubagentDetailPresentation::Unavailable
    };
    let request_version = if presentation == SubagentDetailPresentation::Loaded { 0 } else { detail_request_version };
    format!("{run_id}:{generation_id}:{}:{request_version}", presentation.as_str())
}

/// `shouldRestoreSubagentDetailFocus`.
pub fn should_restore_subagent_detail_focus(
    detail_owned_focus: bool,
    previous_frame: Option<&str>,
    next_frame: Option<&str>,
) -> bool {
    detail_owned_focus && matches!((previous_frame, next_frame), (Some(prev), Some(next)) if prev != next)
}

/// `SubagentDetailGrowthAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentDetailGrowthAction {
    Reset,
    Follow,
    Measure,
}

/// `subagentDetailGrowthAction`.
pub fn subagent_detail_growth_action(
    previous: Option<(&str, u64)>,
    next: (&str, u64),
    user_navigated: bool,
) -> SubagentDetailGrowthAction {
    match previous {
        None => SubagentDetailGrowthAction::Reset,
        Some((run_id, _)) if run_id != next.0 => SubagentDetailGrowthAction::Reset,
        Some((_, revision)) if revision != next.1 && !user_navigated => SubagentDetailGrowthAction::Follow,
        Some(_) => SubagentDetailGrowthAction::Measure,
    }
}

/// `subagentDetailIsAwayFromLatest`.
pub fn subagent_detail_is_away_from_latest(scroll_height: f64, client_height: f64, scroll_top: f64) -> bool {
    scroll_height - client_height - scroll_top > 48.0
}

// ── subagent-usage-format.ts ──

/// `subagentRunUsageTotalTokens`.
pub fn subagent_run_usage_total_tokens(usage: &SubagentRunUsageSummaryV2) -> u64 {
    usage.input_tokens + usage.output_tokens + usage.cache_read_tokens + usage.cache_write_tokens
}

/// `formatSubagentTokensCompact`.
pub fn format_subagent_tokens_compact(tokens: f64) -> String {
    if !tokens.is_finite() || tokens <= 0.0 {
        return "0".to_owned();
    }
    if tokens >= 1_000_000.0 {
        return format!("{:.1}M", tokens / 1_000_000.0);
    }
    if tokens >= 10_000.0 {
        return format!("{}k", js_round(tokens / 1_000.0));
    }
    if tokens >= 1_000.0 {
        return format!("{:.1}k", tokens / 1_000.0);
    }
    js_round(tokens).to_string()
}

fn js_round(value: f64) -> i64 {
    // `Math.round`: halves round up.
    #[allow(clippy::cast_possible_truncation)]
    let rounded = (value + 0.5).floor() as i64;
    rounded
}

/// `formatSubagentCostUsd`.
pub fn format_subagent_cost_usd(usd: f64) -> String {
    if !usd.is_finite() || usd <= 0.0 {
        return "$0.00".to_owned();
    }
    if usd < 0.001 {
        return "<$0.001".to_owned();
    }
    if usd < 0.1 {
        return format!("${usd:.4}");
    }
    format!("${usd:.2}")
}

/// `subagentCacheReadPercent`.
pub fn subagent_cache_read_percent(usage: &SubagentRunUsageSummaryV2) -> Option<i64> {
    let denom = usage.input_tokens + usage.cache_read_tokens;
    if denom == 0 || usage.cache_read_tokens == 0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let pct = js_round(usage.cache_read_tokens as f64 / denom as f64 * 100.0);
    Some(pct.clamp(0, 100))
}

#[allow(clippy::cast_precision_loss)]
fn tokens(value: u64) -> String {
    format_subagent_tokens_compact(value as f64)
}

/// `formatSubagentUsageSummaryLine`.
pub fn format_subagent_usage_summary_line(usage: &SubagentRunUsageSummaryV2) -> String {
    let mut parts = vec![format!("{} tokens", tokens(subagent_run_usage_total_tokens(usage)))];
    if let Some(pct) = subagent_cache_read_percent(usage) {
        parts.push(format!("{pct}% cached"));
    }
    if let Some(cost) = usage.cost_usd.filter(|cost| *cost > 0.0) {
        parts.push(format_subagent_cost_usd(cost));
    }
    parts.join(" · ")
}

/// `formatSubagentUsageDetailBreakdown`.
pub fn format_subagent_usage_detail_breakdown(usage: &SubagentRunUsageSummaryV2) -> String {
    let mut parts = vec![format!("{} in", tokens(usage.input_tokens)), format!("{} out", tokens(usage.output_tokens))];
    let pct = subagent_cache_read_percent(usage);
    if usage.cache_read_tokens > 0 {
        parts.push(format!(
            "{} cache read{}",
            tokens(usage.cache_read_tokens),
            pct.map_or_else(String::new, |pct| format!(" ({pct}%)"))
        ));
    }
    if usage.cache_write_tokens > 0 {
        parts.push(format!("{} cache write", tokens(usage.cache_write_tokens)));
    }
    if let Some(cost) = usage.cost_usd.filter(|cost| *cost > 0.0) {
        parts.push(format_subagent_cost_usd(cost));
    }
    parts.join(" · ")
}
