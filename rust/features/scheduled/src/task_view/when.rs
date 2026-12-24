//! When a task runs, in words and as the editor's controls, and the "Fix with Aiden" prompts
//! (`renderer/lib/scheduled-task-view.ts`).

use aiden_schedule::presentation::format_scheduled_task_cadence;
use aiden_schedule::trigger::{ScheduledTaskTrigger, format_scheduled_task_trigger_label};
use aiden_schedule::types::{ScheduledRunResult, ScheduledTask};
use aiden_schedule::tz::{format_short_datetime, system_timezone};
use aiden_shared::follow_through::fence_as_data;

/// `formatRelativeTime` (`Intl.RelativeTimeFormat("en", { numeric: "auto" })`).
pub fn format_relative_time(timestamp: i64, now_ms: i64) -> String {
    let delta = timestamp.saturating_sub(now_ms) as f64;
    let absolute = delta.abs();
    let (value, unit) = if absolute < 90_000.0 {
        ((delta / 1_000.0).round(), "second")
    } else if absolute < 90.0 * 60_000.0 {
        ((delta / 60_000.0).round(), "minute")
    } else if absolute < 36.0 * 3_600_000.0 {
        ((delta / 3_600_000.0).round(), "hour")
    } else {
        ((delta / 86_400_000.0).round(), "day")
    };
    #[allow(clippy::cast_possible_truncation, reason = "rounded relative counts are small")]
    let n = value as i64;
    match (unit, n) {
        ("second", 0) => return "now".to_owned(),
        ("minute", 0) => return "this minute".to_owned(),
        ("hour", 0) => return "this hour".to_owned(),
        ("day", 0) => return "today".to_owned(),
        ("day", 1) => return "tomorrow".to_owned(),
        ("day", -1) => return "yesterday".to_owned(),
        _ => {}
    }
    let count = n.unsigned_abs();
    let unit = if count == 1 { unit.to_owned() } else { format!("{unit}s") };
    if n > 0 { format!("in {count} {unit}") } else { format!("{count} {unit} ago") }
}

/// `formatNextRun`.
pub fn format_next_run(next_run_at: Option<i64>, now_ms: i64) -> String {
    match next_run_at {
        None => "No next run".to_owned(),
        Some(at) => format_relative_time(at, now_ms),
    }
}

/// `formatSchedule` (`formatScheduledTaskCadence`).
pub fn format_schedule(cron: &str, timezone: &str) -> String {
    format_scheduled_task_cadence(cron, timezone)
}

/// `formatDateTime`: "Jan 2, 2026, 3:04 PM" in `timezone`, or this computer's when it is unknown.
fn format_date_time(at_ms: i64, timezone: &str) -> String {
    let label = format_short_datetime(at_ms, timezone);
    if label.is_empty() { format_short_datetime(at_ms, &system_timezone()) } else { label }
}

/// `formatOneShotSchedule`.
pub fn format_one_shot_schedule(run_at_ms: i64, timezone: &str) -> String {
    format!("Once on {}", format_date_time(run_at_ms, timezone))
}

/// `formatExpiryLabel`.
pub fn format_expiry_label(expires_at_ms: i64, timezone: &str) -> String {
    format!("Stops {}", format_date_time(expires_at_ms, timezone))
}

/// "Completed Jan 2, 2026, 3:04 PM".
pub fn format_completed_label(completed_at_ms: i64, timezone: &str) -> String {
    format!("Completed {}", format_date_time(completed_at_ms, timezone))
}

/// `formatTaskWhen`: a task's trigger, one-shot date or schedule, then its pre-check and its end.
pub fn format_task_when(task: &ScheduledTask) -> String {
    let base = match (&task.trigger, task.run_at) {
        (Some(trigger), _) => format_scheduled_task_trigger_label(trigger),
        (None, Some(run_at)) => format_one_shot_schedule(run_at, &task.timezone),
        (None, None) => format_schedule(&task.cron, &task.timezone),
    };
    let mut parts = vec![base];
    if task.trigger.is_none() && task.precheck.is_some() {
        parts.push("JS pre-check".to_owned());
    }
    if let Some(at) = task.completed_at {
        parts.push(format_completed_label(at, &task.timezone));
    } else if let Some(at) = task.expires_at {
        parts.push(format_expiry_label(at, &task.timezone));
    }
    parts.join(" · ")
}

/// The line under a task's name in its details.
pub fn task_detail_subtitle(task: &ScheduledTask, now_ms: i64) -> String {
    if let Some(at) = task.completed_at {
        return format!("Completed {}", format_next_run(Some(at), now_ms));
    }
    if !task.enabled {
        return "Automatic runs are paused".to_owned();
    }
    match (&task.trigger, task.run_at) {
        (Some(ScheduledTaskTrigger::Webhook { .. }), _) => "Runs when its link is called".to_owned(),
        (Some(ScheduledTaskTrigger::Connector { .. }), _) => "Runs when a connected app has news".to_owned(),
        (Some(ScheduledTaskTrigger::McpEvent { .. }), _) => "Runs when an MCP event arrives".to_owned(),
        (Some(ScheduledTaskTrigger::Watch { .. }), _) => "Runs when something changes".to_owned(),
        (None, Some(at)) => format!("Runs once {}", format_next_run(Some(at), now_ms)),
        (None, None) => format!("Next run {}", format_next_run(task.next_run_at, now_ms)),
    }
}

/// `MAX_FIX_ERROR_CHARS`.
const MAX_FIX_ERROR_CHARS: usize = 2_000;

/// `trimErrorTail`: the last 2,000 characters of an error.
fn error_tail(error: Option<&str>) -> Option<&str> {
    let trimmed = error?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let skip = trimmed.chars().count().saturating_sub(MAX_FIX_ERROR_CHARS);
    Some(trimmed.char_indices().nth(skip).map_or("", |(at, _)| &trimmed[at..]))
}

/// `buildFixScheduledTaskPrompt`: what "Fix with Aiden" puts in the composer.
pub fn build_fix_scheduled_task_prompt(task: &ScheduledTask) -> String {
    let failure = match error_tail(task.last_error.as_deref()) {
        Some(error) => fence_as_data("Last error", error),
        None => format!("Last run result: {}.", task.last_result.map_or("error", ScheduledRunResult::as_str)),
    };
    [
        format!("Fix the failing scheduled task (ID: {}).", task.id),
        fence_as_data("Task name", &task.name),
        format!("Trigger / schedule: {}.", format_task_when(task)),
        failure,
        "Inspect this task and its failure, diagnose the cause, and repair it using schedule_task or edit_automation."
            .to_owned(),
    ]
    .join("\n\n")
}

/// `buildFixBotRoutinePrompt`: what "Fix with Aiden" sends to the routine's Bot.
pub fn build_fix_bot_routine_prompt(routine_id: &str, routine_name: &str, last_error: Option<&str>) -> String {
    [
        format!("Fix the failing routine (ID: {routine_id})."),
        fence_as_data("Routine name", routine_name),
        error_tail(last_error)
            .map_or_else(|| "The last run failed.".to_owned(), |error| fence_as_data("Last error", error)),
        "Inspect why this routine failed and repair or update it.".to_owned(),
    ]
    .join("\n\n")
}

/// `ScheduledTaskCadence`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleCadenceKind {
    Once,
    Minutes,
    Hourly,
    Daily,
    Weekdays,
    Weekly,
    Monthly,
    Custom,
}

impl ScheduleCadenceKind {
    /// The cadence's `Select` value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Minutes => "minutes",
            Self::Hourly => "hourly",
            Self::Daily => "daily",
            Self::Weekdays => "weekdays",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
            Self::Custom => "custom",
        }
    }

    /// The `Select` value back to a cadence.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "once" => Self::Once,
            "minutes" => Self::Minutes,
            "hourly" => Self::Hourly,
            "daily" => Self::Daily,
            "weekdays" => Self::Weekdays,
            "weekly" => Self::Weekly,
            "monthly" => Self::Monthly,
            "custom" => Self::Custom,
            _ => return None,
        })
    }
}

/// `ScheduledTaskScheduleDraft`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleDraft {
    pub cadence: ScheduleCadenceKind,
    /// `HH:MM`; hourly schedules keep their minute here as `00:MM`.
    pub time: String,
    pub weekday: i64,
    pub month_day: i64,
    pub minute_interval: i64,
    pub custom_cron: String,
}

fn number_field(value: &str, minimum: i64, maximum: i64) -> Option<i64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: i64 = value.parse().ok()?;
    (minimum..=maximum).contains(&n).then_some(n)
}

fn time_value(hour: i64, minute: i64) -> String {
    format!("{hour:02}:{minute:02}")
}

/// `timeFields`: `HH:MM` with an hour 0–23 and a minute 0–59.
pub fn time_fields(value: &str) -> Option<(i64, i64)> {
    let (h, m) = value.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    Some((number_field(h, 0, 23)?, number_field(m, 0, 59)?))
}

/// `scheduleDraftFromCron`: the lossless subset of common schedules projected into the human
/// controls; anything else stays custom, byte for byte.
pub fn schedule_draft_from_cron(cron: &str) -> ScheduleDraft {
    let fallback = ScheduleDraft {
        cadence: ScheduleCadenceKind::Custom,
        time: "09:00".to_owned(),
        weekday: 1,
        month_day: 1,
        minute_interval: 15,
        custom_cron: cron.to_owned(),
    };
    let fields: Vec<&str> = cron.split_whitespace().collect();
    let [minute_field, hour_field, day_of_month, month, day_of_week] = fields[..] else {
        return fallback;
    };
    if month != "*" {
        return fallback;
    }
    if let Some(step) = minute_field.strip_prefix("*/")
        && hour_field == "*"
        && day_of_month == "*"
        && day_of_week == "*"
        && let Some(minute_interval) = number_field(step, 2, 59)
    {
        return ScheduleDraft { cadence: ScheduleCadenceKind::Minutes, minute_interval, ..fallback };
    }
    let Some(minute) = number_field(minute_field, 0, 59) else {
        return fallback;
    };
    if hour_field == "*" && day_of_month == "*" && day_of_week == "*" {
        return ScheduleDraft { cadence: ScheduleCadenceKind::Hourly, time: time_value(0, minute), ..fallback };
    }
    let Some(hour) = number_field(hour_field, 0, 23) else {
        return fallback;
    };
    let time = time_value(hour, minute);
    if day_of_month == "*" && day_of_week == "*" {
        return ScheduleDraft { cadence: ScheduleCadenceKind::Daily, time, ..fallback };
    }
    if day_of_month == "*" && day_of_week == "1-5" {
        return ScheduleDraft { cadence: ScheduleCadenceKind::Weekdays, time, ..fallback };
    }
    if day_of_month == "*"
        && let Some(weekday) = number_field(day_of_week, 0, 7)
    {
        let weekday = if weekday == 7 { 0 } else { weekday };
        return ScheduleDraft { cadence: ScheduleCadenceKind::Weekly, time, weekday, ..fallback };
    }
    if day_of_week == "*"
        && let Some(month_day) = number_field(day_of_month, 1, 31)
    {
        return ScheduleDraft { cadence: ScheduleCadenceKind::Monthly, time, month_day, ..fallback };
    }
    fallback
}

/// `cronFromScheduleDraft`: the human controls back to the persisted cron, bounded.
pub fn cron_from_schedule_draft(draft: &ScheduleDraft) -> String {
    if draft.cadence == ScheduleCadenceKind::Once {
        return String::new();
    }
    if draft.cadence == ScheduleCadenceKind::Custom {
        return draft.custom_cron.trim().to_owned();
    }
    if draft.cadence == ScheduleCadenceKind::Minutes {
        return format!("*/{} * * * *", draft.minute_interval.clamp(2, 59));
    }
    let (hour, minute) = time_fields(&draft.time).unwrap_or((9, 0));
    let prefix = format!("{minute} {hour}");
    match draft.cadence {
        ScheduleCadenceKind::Hourly => format!("{minute} * * * *"),
        ScheduleCadenceKind::Daily => format!("{prefix} * * *"),
        ScheduleCadenceKind::Weekdays => format!("{prefix} * * 1-5"),
        ScheduleCadenceKind::Weekly => format!("{prefix} * * {}", draft.weekday.clamp(0, 6)),
        ScheduleCadenceKind::Monthly => format!("{prefix} {} * *", draft.month_day.clamp(1, 31)),
        ScheduleCadenceKind::Once | ScheduleCadenceKind::Minutes | ScheduleCadenceKind::Custom => {
            draft.custom_cron.trim().to_owned()
        }
    }
}
