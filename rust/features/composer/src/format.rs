//! Display helpers with no shared Rust port yet (D21: recorded in the work package report).
//! Each mirrors its TS source named in the doc comment.

use aiden_composer_core::context_pressure::ChatContextPressure;
use aiden_composer_core::todo::{TodoSnapshotView, TodoTaskView, TodoUnavailableReason, TodoViewStatus};
use aiden_ui::components::command::{CommandItem, rank};

use crate::{SpendingState, SpendingStatus, WorkspaceEntry};

/// `Math.round` (halves toward +∞).
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// `formatUsd` (`renderer/shared/spending.ts`): `$0.00` at or under zero, "less
/// than $0.01" for a sliver, else en-US currency with two decimals.
pub fn format_usd(value: f64) -> String {
    if !value.is_finite() || value <= 0.0 {
        return "$0.00".to_owned();
    }
    if value < 0.005 {
        return "less than $0.01".to_owned();
    }
    let cents = js_round(value * 100.0);
    let whole = (cents / 100.0).floor();
    let frac = cents - whole * 100.0;
    format!("${}.{:02}", group_thousands(whole as u64), frac as u64)
}

/// " this month" for a monthly limit, else nothing.
fn period_suffix(period: &str) -> &'static str {
    if period == "month" { " this month" } else { "" }
}

/// The spending notice's copy (`spending-limit-notice.tsx`): `None` under the limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpendingCopy {
    /// One quiet line.
    Nearing(String),
    /// The alert: title, body and the Allow button's label.
    Reached {
        /// Title line.
        title: String,
        /// Body line.
        body: String,
        /// "Allow $L more".
        allow: String,
    },
}

/// `spendingNotice` (`renderer/shared/spending.ts`): what the notice says for `status`.
pub fn spending_copy(status: &SpendingStatus) -> Option<SpendingCopy> {
    let who = match status.bot_name.as_deref().map(str::trim) {
        _ if !status.bot => "This chat".to_owned(),
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => "This Bot".to_owned(),
    };
    let period = period_suffix(&status.period);
    let limit = format_usd(status.limit_usd + status.extra_usd);
    match status.state {
        SpendingState::Under => None,
        SpendingState::Nearing => Some(SpendingCopy::Nearing(format!(
            "{who} has used {} of its {limit} limit{period}.",
            format_usd(status.spent_usd)
        ))),
        SpendingState::Reached => {
            let allow = format_usd(status.limit_usd);
            Some(SpendingCopy::Reached {
                title: format!("{who} reached its {limit} spending limit{period}."),
                body: format!(
                    "It has spent {}. Allow {allow} more to keep going, or change the limit in Settings.",
                    format_usd(status.spent_usd)
                ),
                allow: format!("Allow {allow} more"),
            })
        }
    }
}

/// `formatRelativeTime` (`renderer/lib/relative-time.ts`) in en-US with `numeric: "auto"`.
pub fn format_relative_time(timestamp: i64, now: i64) -> String {
    let delta = (timestamp - now) as f64;
    let absolute = delta.abs();
    let (value, unit) = if absolute < 90_000.0 {
        (js_round(delta / 1_000.0), "second")
    } else if absolute < 90.0 * 60_000.0 {
        (js_round(delta / 60_000.0), "minute")
    } else if absolute < 36.0 * 3_600_000.0 {
        (js_round(delta / 3_600_000.0), "hour")
    } else {
        (js_round(delta / 86_400_000.0), "day")
    };
    let n = value as i64;
    match (unit, n) {
        ("second", 0) => return "now".to_owned(),
        ("minute", 0) => return "this minute".to_owned(),
        ("hour", 0) => return "this hour".to_owned(),
        ("day", 0) => return "today".to_owned(),
        ("day", -1) => return "yesterday".to_owned(),
        ("day", 1) => return "tomorrow".to_owned(),
        _ => {}
    }
    let count = group_thousands(n.unsigned_abs());
    let unit = if n.abs() == 1 { unit.to_owned() } else { format!("{unit}s") };
    if n < 0 { format!("{count} {unit} ago") } else { format!("in {count} {unit}") }
}

/// One row of the picker (`NewChatWorkspaceChoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceChoice {
    /// The workspace.
    pub workspace: WorkspaceEntry,
    /// The draft's workspace.
    pub current: bool,
    /// Latest chat activity, else its creation.
    pub last_activity_at: i64,
}

/// `newChatWorkspaceChoices`: every workspace but worktrees and hidden chat folders, newest
/// activity first, then by name.
pub fn new_chat_workspace_choices(
    workspaces: &[WorkspaceEntry],
    activity: &[(String, i64)],
    current: Option<&str>,
) -> Vec<WorkspaceChoice> {
    let mut choices: Vec<WorkspaceChoice> = workspaces
        .iter()
        .filter(|w| !w.managed_worktree && !w.no_workspace)
        .map(|w| WorkspaceChoice {
            workspace: w.clone(),
            current: current == Some(w.id.as_str()),
            last_activity_at: activity
                .iter()
                .filter(|(id, _)| *id == w.id)
                .map(|(_, at)| *at)
                .max()
                .unwrap_or(w.created_at),
        })
        .collect();
    choices.sort_by(|a, b| {
        b.last_activity_at.cmp(&a.last_activity_at).then_with(|| a.workspace.name.cmp(&b.workspace.name))
    });
    choices
}

/// How many recent workspaces show before "All workspaces (N)".
pub const RECENT_WORKSPACE_LIMIT: usize = 5;

/// `WorkspaceMenuList`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceMenuList {
    /// "Recent", "All workspaces" or "Matches".
    pub heading: &'static str,
    /// The rows.
    pub rows: Vec<WorkspaceChoice>,
    /// The "All workspaces (N)" count, 0 when not offered.
    pub all_count: usize,
}

/// `workspaceMenuList`: the recent few (all once expanded), a search over every workspace, or no
/// row for a typed path, which its own row answers.
pub fn workspace_menu_list(choices: &[WorkspaceChoice], query: &str, expanded: bool) -> WorkspaceMenuList {
    let search = query.trim();
    if crate::workspace_menu::is_workspace_path_query(search) {
        return WorkspaceMenuList { heading: "Matches", rows: Vec::new(), all_count: 0 };
    }
    if !search.is_empty() {
        let mut scored: Vec<(usize, &WorkspaceChoice)> = choices
            .iter()
            .filter_map(|c| {
                let label = format!("{} {}", c.workspace.name, c.workspace.folder_path.as_deref().unwrap_or(""));
                rank(&CommandItem::new(&c.workspace.id, &label), search).map(|r| (r, c))
            })
            .collect();
        scored.sort_by_key(|(r, _)| *r);
        return WorkspaceMenuList {
            heading: "Matches",
            rows: scored.into_iter().map(|(_, c)| c.clone()).collect(),
            all_count: 0,
        };
    }
    if expanded || choices.len() <= RECENT_WORKSPACE_LIMIT {
        return WorkspaceMenuList {
            heading: if expanded { "All workspaces" } else { "Recent" },
            rows: choices.to_vec(),
            all_count: 0,
        };
    }
    WorkspaceMenuList { heading: "Recent", rows: choices[..RECENT_WORKSPACE_LIMIT].to_vec(), all_count: choices.len() }
}

/// `todoPanelHasVisibleChrome`.
pub fn todo_panel_has_visible_chrome(snapshot: Option<&TodoSnapshotView>) -> bool {
    let Some(snapshot) = snapshot else { return false };
    if !snapshot.ready {
        return snapshot.unavailable_reason != Some(TodoUnavailableReason::StorageNotEnabled);
    }
    snapshot.tasks.iter().any(|t| !matches!(t.status, TodoViewStatus::Deleted | TodoViewStatus::Completed))
}

/// The floating row's line height (`FLOATING_ROW_LINE_HEIGHT`).
pub const FLOATING_ROW_LINE_HEIGHT: f32 = 36.0;

/// `composerFloatingRowOffsets`: `(scrollToBottomButtonOffset, scrollContentBottomOffset)`.
pub fn composer_floating_row_offsets(visible: bool, height: Option<f32>) -> (f32, f32) {
    if !visible {
        return (0.0, 0.0);
    }
    let row = FLOATING_ROW_LINE_HEIGHT.max(height.unwrap_or(0.0).ceil());
    (row + 8.0, row + 20.0)
}

/// `boundedProgressAnnouncement`.
pub fn progress_announcement(completed: usize, total: usize, current: Option<&TodoTaskView>) -> String {
    let progress = format!("Task progress: {completed} of {total} completed.");
    let detail =
        current.and_then(|t| t.active_form.clone().filter(|s| !s.is_empty()).or_else(|| Some(t.subject.clone())));
    let announcement = match detail.filter(|d| !d.is_empty()) {
        Some(d) => format!("{progress} In progress: {d}."),
        None if completed == total => format!("{progress} All tasks complete."),
        None => progress,
    };
    let points: Vec<char> = announcement.chars().collect();
    if points.len() <= 360 { announcement } else { format!("{}…", points[..359].iter().collect::<String>()) }
}

/// `taskStatusText`.
pub fn task_status_text(task: &TodoTaskView, dependency_ids: &[u64]) -> String {
    match task.status {
        TodoViewStatus::Completed => "Completed.".to_owned(),
        TodoViewStatus::InProgress => "In progress.".to_owned(),
        _ if !dependency_ids.is_empty() => format!(
            "Pending, blocked by {}.",
            dependency_ids.iter().map(|id| format!("task {id}")).collect::<Vec<_>>().join(", ")
        ),
        _ => "Pending.".to_owned(),
    }
}

/// `ContextMeterPhase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMeterPhase {
    /// Under the presentation threshold.
    Normal,
    /// At or past 80% of usable input.
    Approaching,
    /// The runtime will compact before the next request.
    CompactionPending,
    /// Compacting now.
    Compacting,
    /// Just compacted, or going on from a summary.
    Compacted,
}

/// `contextMeterPhase`: the runtime rule (`shouldCompact`) outranks the 80% cue.
pub fn context_meter_phase(
    pressure: &ChatContextPressure,
    compacting: bool,
    recently_compacted: bool,
) -> ContextMeterPhase {
    if compacting {
        ContextMeterPhase::Compacting
    } else if pressure.should_compact {
        ContextMeterPhase::CompactionPending
    } else if recently_compacted {
        ContextMeterPhase::Compacted
    } else if pressure.percent_of_usable_input >= 80.0 {
        ContextMeterPhase::Approaching
    } else if pressure.compacted == Some(true) {
        ContextMeterPhase::Compacted
    } else {
        ContextMeterPhase::Normal
    }
}

/// `CONTEXT_WINDOW_TOO_SMALL_NOTE`.
pub const CONTEXT_WINDOW_TOO_SMALL_NOTE: &str = "This model's context window is too small for Aiden's prompt and tools. Choose a larger-context model or turn off integrations that add tools.";

/// `NEW_CHAT_HINT`.
pub const NEW_CHAT_HINT: &str = "For a new task, start a new chat so Aiden starts clean instead of from a summary.";

/// `COMPACTED_NEW_CHAT_HINT`.
pub const COMPACTED_NEW_CHAT_HINT: &str =
    "Context compacted. For a new task, start a new chat so Aiden starts clean instead of from a summary.";

/// The meter's state line.
pub fn context_state_text(pressure: &ChatContextPressure, phase: ContextMeterPhase) -> &'static str {
    if phase != ContextMeterPhase::Compacting && pressure.static_tokens > pressure.input_budget_tokens {
        return CONTEXT_WINDOW_TOO_SMALL_NOTE;
    }
    match phase {
        ContextMeterPhase::CompactionPending => "Aiden will compact context before the next request.",
        ContextMeterPhase::Compacting => "Compacting context…",
        ContextMeterPhase::Compacted => COMPACTED_NEW_CHAT_HINT,
        _ if pressure.should_compact => "Aiden will compact context before the next request.",
        ContextMeterPhase::Approaching if pressure.compacted == Some(true) => {
            "Approaching the limit. Aiden compacts before a request would cross it. For a new task, start a new chat so Aiden starts clean instead of from a summary."
        }
        ContextMeterPhase::Approaching => "Approaching the limit. Aiden compacts before a request would cross it.",
        _ => "Context healthy. No compaction needed before the next request.",
    }
}

/// `contextPercentLabel`.
pub fn context_percent_label(percent: f64, used_tokens: f64) -> String {
    if percent == 0.0 && used_tokens > 0.0 {
        return "<1%".to_owned();
    }
    if percent > 999.0 { ">999%".to_owned() } else { format!("{percent}%") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usd_and_relative_time_read_as_en_us() {
        assert_eq!(format_usd(17.0), "$17.00");
        assert_eq!(format_usd(1234.5), "$1,234.50");
        assert_eq!(format_usd(0.004), "less than $0.01");
        assert_eq!(format_usd(-1.0), "$0.00");
        assert_eq!(format_relative_time(0, 2 * 86_400_000), "2 days ago");
        assert_eq!(format_relative_time(0, 86_400_000), "24 hours ago");
        assert_eq!(format_relative_time(0, 36 * 3_600_000), "yesterday");
        assert_eq!(format_relative_time(0, 1_000), "1 second ago");
        assert_eq!(format_relative_time(0, 0), "now");
        assert_eq!(format_relative_time(0, 2_000 * 86_400_000), "2,000 days ago");
    }
}
