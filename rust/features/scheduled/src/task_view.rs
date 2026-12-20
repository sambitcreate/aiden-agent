//! Scheduled tasks view helpers and the Scheduled view.
//!
//! Ports `renderer/lib/scheduled-task-view.ts` and `renderer/components/scheduled-tasks-view.tsx`
//! (the editor dialog is [`crate::editor`]).

use std::collections::HashSet;
use std::rc::Rc;

use aiden_schedule::presentation::format_scheduled_task_cadence;
use aiden_schedule::trigger::{
    ConnectorWatchCondition, ScheduledTaskConnectorSourceLabels, ScheduledTaskLinkFilter, ScheduledTaskTrigger,
    format_scheduled_task_trigger_label,
};
use aiden_schedule::types::{ScheduledRunResult, ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{Choice, segmented, switch};
use aiden_ui::components::field::{Focus, ListSearch};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, MenuEntry, MenuHandlers, MenuItem, MenuTone, alert_dialog, dialog_footer,
    menu, menu_trigger,
};
use aiden_ui::components::text::{BadgeColor, badge, empty_state};
use aiden_ui::pal::Tone;
use aiden_ui::shape::ShapeExt;
use rune::{Anim, Curve, El, TextEdit, Transition, Tx, col, el, icon, row, text};

use crate::host::{ScheduledFilterTab, ScheduledLook, ScheduledViewHost, ScheduledViewState};

// ---------------------------------------------------------------------------------------------
// `renderer/lib/scheduled-task-view.ts`
// ---------------------------------------------------------------------------------------------

/// `scheduledTaskStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduledTaskStatus {
    Active,
    Paused,
    Error,
}

/// `scheduledTaskStatus`: a failed or blocked last run needs attention even while paused.
pub fn scheduled_task_status(task: &ScheduledTask) -> ScheduledTaskStatus {
    if matches!(task.last_result, Some(ScheduledRunResult::Error | ScheduledRunResult::Blocked)) {
        return ScheduledTaskStatus::Error;
    }
    if task.enabled { ScheduledTaskStatus::Active } else { ScheduledTaskStatus::Paused }
}

/// `filterScheduledTasks`: the tab, then the name, when (trigger label, else cron), prompt and
/// script, case-insensitively.
pub fn filter_scheduled_tasks<'a>(
    tasks: &'a [ScheduledTask],
    query: &str,
    tab: ScheduledFilterTab,
) -> Vec<&'a ScheduledTask> {
    let normalized = query.trim().to_lowercase();
    tasks
        .iter()
        .filter(|task| {
            if tab == ScheduledFilterTab::Active && !task.enabled {
                return false;
            }
            if tab == ScheduledFilterTab::Paused && task.enabled {
                return false;
            }
            if normalized.is_empty() {
                return true;
            }
            let when = if task.trigger.is_some() { format_task_when(task) } else { task.cron.clone() };
            format!(
                "{} {} {} {}",
                task.name,
                when,
                task.prompt.as_deref().unwrap_or(""),
                task.script.as_deref().unwrap_or("")
            )
            .to_lowercase()
            .contains(&normalized)
        })
        .collect()
}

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

/// `formatTaskWhen`: a task's trigger ("Every 15 min, when … changes") or its schedule.
pub fn format_task_when(task: &ScheduledTask) -> String {
    match &task.trigger {
        Some(trigger) => format_scheduled_task_trigger_label(trigger),
        None => format_schedule(&task.cron, &task.timezone),
    }
}

/// `ScheduledTaskCadence`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleCadenceKind {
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
        ScheduleCadenceKind::Minutes | ScheduleCadenceKind::Custom => draft.custom_cron.trim().to_owned(),
    }
}

/// The agent harness providers (`ACP_HARNESS_PROVIDER_IDS`): they need someone watching to answer
/// approvals, so schedules never run on them.
pub const ACP_HARNESS_PROVIDER_IDS: [&str; 1] = ["antigravity"];

/// `isAcpHarnessProvider`.
pub fn is_acp_harness_provider(provider_id: &str) -> bool {
    ACP_HARNESS_PROVIDER_IDS.contains(&provider_id)
}

/// A provider as the editor sees it (`Provider`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorProvider {
    pub id: String,
    pub label: String,
    pub models: Vec<String>,
    pub default_model: Option<String>,
    pub needs_key: bool,
    pub has_key: bool,
    /// Runs only in chats someone has open (an agent harness).
    pub attended_only: bool,
}

impl EditorProvider {
    /// `isUsable`: models listed and, when one is required, a key.
    pub fn is_usable(&self) -> bool {
        !self.models.is_empty() && (self.has_key || !self.needs_key)
    }

    /// An agent-backed provider a schedule can never run on.
    pub fn is_agent_backed(&self) -> bool {
        self.attended_only || is_acp_harness_provider(&self.id)
    }
}

/// `ScheduledTaskModelSelection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderModelSelection {
    pub provider_id: String,
    pub model: String,
}

fn model_hidden(hidden: Option<&aiden_json::Value>, provider_id: &str, model: &str) -> bool {
    aiden_shared::model_visibility::is_model_hidden(hidden, provider_id, model)
}

/// `scheduledTaskProviderPin`: a new task pins a provider only when the stored pair still names a
/// usable, visible model of a provider a schedule can run on.
pub fn scheduled_task_provider_pin(
    providers: Option<&[EditorProvider]>,
    selection: Option<&ProviderModelSelection>,
    hidden: Option<&aiden_json::Value>,
) -> Option<ProviderModelSelection> {
    let selection = selection?;
    if selection.provider_id.is_empty() || selection.model.is_empty() {
        return None;
    }
    let provider = providers?.iter().find(|p| p.id == selection.provider_id)?;
    if !provider.is_usable()
        || provider.is_agent_backed()
        || !provider.models.iter().any(|m| m == &selection.model)
        || model_hidden(hidden, &provider.id, &selection.model)
    {
        return None;
    }
    Some(ProviderModelSelection { provider_id: provider.id.clone(), model: selection.model.clone() })
}

/// `ScheduledTaskProviderModelOptions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderModelOptions {
    pub models: Vec<String>,
    pub model: Option<String>,
}

/// `scheduledTaskProviderModelOptions`: visible models; a pinned model stays selected (and is
/// prepended while hidden or gone); unpinned, the live selection then the provider default.
pub fn scheduled_task_provider_model_options(
    provider: &EditorProvider,
    hidden: Option<&aiden_json::Value>,
    pinned_model: Option<&str>,
    live_model: Option<&str>,
) -> ProviderModelOptions {
    let visible: Vec<String> =
        provider.models.iter().filter(|m| !model_hidden(hidden, &provider.id, m)).cloned().collect();
    if let Some(pinned) = pinned_model {
        let models = if visible.iter().any(|m| m == pinned) {
            visible
        } else {
            std::iter::once(pinned.to_owned()).chain(visible).collect()
        };
        return ProviderModelOptions { models, model: Some(pinned.to_owned()) };
    }
    let model = match live_model {
        Some(live) if visible.iter().any(|m| m == live) => Some(live.to_owned()),
        _ => aiden_shared::model_visibility::first_visible_model_for_provider(
            hidden,
            &provider.id,
            &provider.models,
            &[provider.default_model.as_deref()],
        )
        .map(str::to_owned),
    };
    ProviderModelOptions { models: visible, model }
}

/// `scheduledTaskProviderGuardrail`: the warning for an LLM task that pins no provider while no
/// usable app default exists.
pub fn scheduled_task_provider_guardrail(
    mode: ScheduledTaskMode,
    pinned_provider_id: Option<&str>,
    app_default_provider_id: Option<&str>,
    providers: Option<&[EditorProvider]>,
) -> Option<String> {
    if mode != ScheduledTaskMode::Llm || pinned_provider_id.is_some_and(|id| !id.is_empty()) {
        return None;
    }
    if let Some(default_id) = app_default_provider_id {
        let agent_backed = is_acp_harness_provider(default_id)
            || providers.into_iter().flatten().any(|p| p.id == default_id && p.attended_only);
        if agent_backed {
            let label = providers
                .and_then(|list| list.iter().find(|p| p.id == default_id))
                .map_or("an agent-backed model", |p| p.label.as_str());
            return Some(format!(
                "No provider pinned, and the app default ({label}) runs only in chats you have open. Pin a provider so this task can run."
            ));
        }
    }
    let usable_default =
        app_default_provider_id.is_some_and(|id| providers.into_iter().flatten().any(|p| p.id == id && p.is_usable()));
    if usable_default {
        None
    } else {
        Some("No provider pinned. If no app default is available, this task cannot run.".to_owned())
    }
}

/// A workspace the editor offers (`Workspace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorWorkspace {
    pub id: String,
    pub name: String,
    /// `isNoWorkspace`: the synthetic "no workspace" entry, offered only while selected.
    pub no_workspace: bool,
}

/// A connector as the editor sees it (`McpServer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorMcpServer {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// `exposure: "hidden"`: switched off for the model in Settings → Connectors.
    pub hidden: bool,
}

/// One connector the editor lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleMcpServerChoice {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub unavailable_reason: Option<String>,
}

/// `scheduledTaskMcpServerChoices`'s result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerChoicesResult {
    pub unavailable_mcp_ids: Vec<String>,
    pub visible_mcp_servers: Vec<VisibleMcpServerChoice>,
}

/// `scheduledTaskMcpServerChoices`: every usable server plus each selected one; a missing one by
/// its id, one switched off for the model as unavailable with that reason.
pub fn scheduled_task_mcp_server_choices(
    servers: &[EditorMcpServer],
    selected_ids: &[String],
) -> McpServerChoicesResult {
    let usable = |s: &EditorMcpServer| s.enabled && !s.hidden;
    let enabled_ids: HashSet<&str> = servers.iter().filter(|s| usable(s)).map(|s| s.id.as_str()).collect();
    let unavailable_mcp_ids: Vec<String> =
        selected_ids.iter().filter(|id| !enabled_ids.contains(id.as_str())).cloned().collect();
    let mut visible: Vec<VisibleMcpServerChoice> = servers
        .iter()
        .filter(|s| usable(s) || selected_ids.contains(&s.id))
        .map(|s| {
            if s.enabled && s.hidden {
                VisibleMcpServerChoice {
                    id: s.id.clone(),
                    name: s.name.clone(),
                    enabled: false,
                    unavailable_reason: Some("Off for the model in Settings → Connectors".to_owned()),
                }
            } else {
                VisibleMcpServerChoice {
                    id: s.id.clone(),
                    name: s.name.clone(),
                    enabled: s.enabled,
                    unavailable_reason: None,
                }
            }
        })
        .collect();
    for id in &unavailable_mcp_ids {
        if !servers.iter().any(|s| &s.id == id) {
            visible.push(VisibleMcpServerChoice {
                id: id.clone(),
                name: format!("Unavailable connector ({id})"),
                enabled: false,
                unavailable_reason: None,
            });
        }
    }
    McpServerChoicesResult { unavailable_mcp_ids, visible_mcp_servers: visible }
}

/// `parseLinkFilterLines`: `field = value` per line; lines without a field are ignored.
pub fn parse_link_filter_lines(raw: &str) -> Vec<ScheduledTaskLinkFilter> {
    raw.split('\n')
        .filter_map(|line| {
            let at = line.find('=')?;
            if at < 1 {
                return None;
            }
            Some(ScheduledTaskLinkFilter {
                path: line[..at].trim().to_owned(),
                equals: line[at + 1..].trim().to_owned(),
            })
        })
        .collect()
}

/// `BOT_CONNECTOR_WATCH_LIMITS.filterChars`.
pub const CONNECTOR_FILTER_CHARS: usize = 200;
/// `BOT_CONNECTOR_WATCH_LIMITS.timezoneChars`.
pub const CONNECTOR_TIMEZONE_CHARS: usize = 100;
/// `BOT_CONNECTOR_WATCH_LIMITS.lookAheadMinMinutes`.
pub const CONNECTOR_LOOK_AHEAD_MIN: u32 = 15;
/// `BOT_CONNECTOR_WATCH_LIMITS.lookAheadMaxMinutes`.
pub const CONNECTOR_LOOK_AHEAD_MAX: u32 = 1_440;

/// Names shown for a connected-app task until Find sources picks its source.
pub fn unchosen_source() -> ScheduledTaskConnectorSourceLabels {
    ScheduledTaskConnectorSourceLabels {
        provider_label: "Connected app".to_owned(),
        account_label: "Not chosen".to_owned(),
        resource_label: "Not chosen".to_owned(),
    }
}

/// `newConnectorTrigger(kind)`: `"email"` (the default) or `"calendar"` in the local time zone.
pub fn new_connector_trigger(kind: &str) -> ScheduledTaskTrigger {
    let condition = if kind == "calendar" {
        ConnectorWatchCondition::Calendar { look_ahead_minutes: 60, timezone: aiden_schedule::tz::system_timezone() }
    } else {
        ConnectorWatchCondition::Email { unread_only: false, sender: None, subject: None }
    };
    ScheduledTaskTrigger::Connector { every_minutes: 15, condition, source: unchosen_source(), source_choice_id: None }
}

/// `connectorTriggerReady`: the filters fit and the trigger has a fresh source choice, or keeps the
/// saved task's source for the same kind of watch.
pub fn connector_trigger_ready(trigger: &ScheduledTaskTrigger, saved: Option<&ScheduledTaskTrigger>) -> bool {
    let ScheduledTaskTrigger::Connector { condition, source_choice_id, .. } = trigger else {
        return false;
    };
    let filters_fit = match condition {
        ConnectorWatchCondition::Email { sender, subject, .. } => {
            sender.as_deref().unwrap_or("").chars().count() <= CONNECTOR_FILTER_CHARS
                && subject.as_deref().unwrap_or("").chars().count() <= CONNECTOR_FILTER_CHARS
        }
        ConnectorWatchCondition::Calendar { look_ahead_minutes, timezone } => {
            (CONNECTOR_LOOK_AHEAD_MIN..=CONNECTOR_LOOK_AHEAD_MAX).contains(look_ahead_minutes)
                && !timezone.trim().is_empty()
        }
    };
    let keeps_saved = matches!(
        saved,
        Some(ScheduledTaskTrigger::Connector { condition: saved_condition, .. })
            if std::mem::discriminant(saved_condition) == std::mem::discriminant(condition)
    );
    filters_fit && (source_choice_id.as_deref().is_some_and(|id| !id.is_empty()) || keeps_saved)
}

/// `usesLegacyInheritedMcp`: an older Full Ask Aiden task with no explicit connector list.
pub fn uses_legacy_inherited_mcp(task: &ScheduledTask) -> bool {
    task.mode == ScheduledTaskMode::Llm
        && task.permission == ScheduledTaskPermission::Full
        && task.execution_profile.is_none()
        && task.mcp_server_ids.is_none()
        && task.workspace_id.is_none()
}

// ---------------------------------------------------------------------------------------------
// `renderer/components/scheduled-tasks-view.tsx`
// ---------------------------------------------------------------------------------------------

/// A suggestion (`TEMPLATES`).
pub struct ScheduledTemplate {
    pub name: &'static str,
    pub description: &'static str,
    pub cron: &'static str,
    pub prompt: &'static str,
    pub icon: &'static rune::Icon,
}

/// `TEMPLATES`.
pub const TEMPLATES: [ScheduledTemplate; 3] = [
    ScheduledTemplate {
        name: "Daily brief",
        description: "Summarize the workspace each weekday morning.",
        cron: "0 8 * * 1-5",
        prompt: "Summarize the important changes and open work in this workspace.",
        icon: &aiden_icons::lucide::CALENDAR_CLOCK,
    },
    ScheduledTemplate {
        name: "Weekly review",
        description: "Review progress and risks every Friday afternoon.",
        cron: "0 16 * * 5",
        prompt: "Review this week's work, unresolved risks, and the best next actions.",
        icon: &aiden_icons::lucide::CIRCLE_GAUGE,
    },
    ScheduledTemplate {
        name: "Follow-up monitor",
        description: "Check for noteworthy updates every weekday.",
        cron: "0 9 * * 1-5",
        prompt: "Check this workspace for noteworthy updates and alert me only when action is needed.",
        icon: &aiden_icons::lucide::FILE_CLOCK,
    },
];

/// The suggestion's assistant prompt.
pub fn template_request(template: &ScheduledTemplate, timezone: &str) -> String {
    format!(
        "Create an automation named \"{}\". {} Schedule: {}.",
        template.name,
        template.prompt,
        format_schedule(template.cron, timezone)
    )
}

/// The default time zone suggestions and new tasks use.
fn default_timezone(st: &ScheduledViewState) -> String {
    st.settings.as_ref().map_or_else(aiden_schedule::tz::system_timezone, |s| s.default_timezone.clone())
}

/// `statusPresentation`.
fn status_presentation(task: &ScheduledTask) -> (&'static str, BadgeColor) {
    match scheduled_task_status(task) {
        ScheduledTaskStatus::Error => ("Needs attention", BadgeColor::Red),
        ScheduledTaskStatus::Paused => ("Paused", BadgeColor::Gray),
        ScheduledTaskStatus::Active => ("Active", BadgeColor::Green),
    }
}

fn status_dot(task: &ScheduledTask, p: &aiden_ui::Pal) -> rune::Color {
    match scheduled_task_status(task) {
        ScheduledTaskStatus::Error => p.status(Tone::Red).ink,
        ScheduledTaskStatus::Paused => p.text3,
        ScheduledTaskStatus::Active => p.status(Tone::Green).ink,
    }
}

/// The list search field's key.
pub const SEARCH_KEY: &str = "scheduled-search";
/// The header's create menu trigger.
pub const CREATE_MENU_KEY: &str = "scheduled-create-menu";

fn search_access<H: ScheduledViewHost>(h: &mut H) -> &mut TextEdit {
    &mut h.scheduled_view_state_mut().search
}

fn search_focus<H: ScheduledViewHost>(h: &mut H, on: bool) {
    h.scheduled_view_state_mut().search_focused = on;
}

fn legacy_edit_blocked(st: &ScheduledViewState, task: &ScheduledTask) -> bool {
    uses_legacy_inherited_mcp(task) && (st.mcp_loading || st.mcp_unavailable)
}

/// The Scheduled view's toolbar: title and the create actions (`ScrollArea title actions`).
fn toolbar<H: ScheduledViewHost>(host: &H, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let manual_unavailable = st.settings.is_none()
        || st.settings_error.is_some()
        || st.mcp_loading
        || st.mcp_unavailable
        || st.tasks_error.is_some();
    let chevron = menu_trigger(
        Button::<H>::new(CREATE_MENU_KEY, "More ways to create a scheduled task")
            .variant(Variant::Filled)
            .icon(&aiden_icons::lucide::CHEVRON_DOWN)
            .icon_only()
            .on_press(|h, _| {
                let st = h.scheduled_view_state_mut();
                st.create_menu_open = !st.create_menu_open;
                st.menu_highlight = None;
            })
            .build(p, t),
        st.create_menu_open,
    );
    let mut actions = row()
        .key("scheduled-toolbar-actions")
        .items_center()
        .gap(6.0)
        .child(
            Button::<H>::new("scheduled-create-with-aiden", "Create with Aiden")
                .variant(Variant::Accent)
                .on_press(|h, _| h.scheduled_create_with_aiden(None))
                .build(p, t),
        )
        .child(chevron);
    if st.create_menu_open {
        let entries = vec![
            MenuEntry::Item(MenuItem::new("ask", "Ask Aiden in chat")),
            MenuEntry::Item(MenuItem::new("controls", "Set up with controls").disabled(manual_unavailable)),
        ];
        actions = actions.child(
            menu(
                &format!("{CREATE_MENU_KEY}-menu"),
                CREATE_MENU_KEY,
                &entries,
                st.menu_highlight,
                MenuHandlers {
                    select: Rc::new(|h: &mut H, id: &str, _tx: &mut Tx| {
                        h.scheduled_view_state_mut().create_menu_open = false;
                        if id == "ask" {
                            h.scheduled_create_with_aiden(None);
                        } else {
                            h.scheduled_open_new();
                        }
                    }),
                    highlight: Rc::new(|h: &mut H, i| h.scheduled_view_state_mut().menu_highlight = i),
                    dismiss: Box::new(|h: &mut H, _tx: &mut Tx| {
                        h.scheduled_view_state_mut().create_menu_open = false;
                    }),
                },
                &look.m,
                p,
                t,
            )
            .min_w(256.0),
        );
    }
    row()
        .key("scheduled-toolbar")
        .w_full()
        .min_h(52.0)
        .px(16.0)
        .gap(12.0)
        .items_center()
        .child(
            row().grow(1.0).min_w(0.0).items_center().gap(8.0).child(
                text("Scheduled tasks").role("heading").level(1).font(t.strong).color(p.text).truncate().min_w(0.0),
            ),
        )
        .child(actions)
}

fn callout_with_action<H: ScheduledViewHost>(
    key: &str,
    title: &str,
    body: &str,
    action: El,
    tone: Option<Tone>,
    p: &aiden_ui::Pal,
    t: &aiden_ui::Type,
) -> El {
    let (fill, title_ink, body_ink) = match tone {
        Some(tone) => (p.status(tone).surface, p.status(tone).ink, p.status(tone).ink),
        None => (p.well, p.text, p.text2),
    };
    let mut c = row()
        .key(key.to_owned())
        .mb(16.0)
        .items_center()
        .justify_between()
        .gap(16.0)
        .radius(RADII.card)
        .fill(fill)
        .padding(12.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(title.to_owned()).font(t.strong).color(title_ink))
                .child(text(body.to_owned()).font(t.small).color(body_ink).mt(2.0).wrap()),
        )
        .child(action);
    if tone == Some(Tone::Red) {
        c = c.role("alert");
    }
    let _ = std::marker::PhantomData::<H>;
    c
}

fn task_row<H: ScheduledViewHost>(
    host: &H,
    task: &ScheduledTask,
    index: usize,
    count: usize,
    look: &ScheduledLook,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let now = host.scheduled_now_ms();
    let (status_label, badge_color) = status_presentation(task);
    let busy = st.busy_task_id.as_deref() == Some(task.id.as_str());
    let selected = st.selected_task_id.as_deref() == Some(task.id.as_str());
    let shows_mcp = task.mcp_server_ids.as_ref().is_some_and(|ids| !ids.is_empty())
        || (task.mcp_server_ids.is_none()
            && task.permission == ScheduledTaskPermission::Full
            && task.execution_profile.is_none()
            && st.mcp_servers.iter().any(|s| s.enabled));
    let mut title_row = row()
        .items_center()
        .gap(8.0)
        .min_w(0.0)
        .child(text(task.name.clone()).font(t.strong).color(p.text).truncate().min_w(0.0))
        .child(badge(status_label, badge_color, false, p, t));
    if shows_mcp {
        title_row = title_row.child(badge("MCP", BadgeColor::Gray, false, p, t));
    }
    let mut sub = format_task_when(task);
    if task.mode == ScheduledTaskMode::Script
        && let Some(script) = task.script.as_deref().filter(|s| !s.is_empty())
    {
        sub.push_str(&format!(" · {script}"));
    }
    if task.enabled {
        sub.push_str(&format!(" · Next run {}", format_next_run(task.next_run_at, now)));
    } else {
        sub.push_str(" · Automatic runs paused");
    }
    let mut copy = col().min_w(0.0).child(title_row).child(text(sub).font(t.small).color(p.text2).truncate().mt(4.0));
    if let Some(err) = &task.last_error {
        copy = copy.child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink).truncate().mt(4.0));
    }
    let select_id = task.id.clone();
    let open = rune::el()
        .key(format!("sched-select-{}", task.id))
        .role("button")
        .label(task.name.clone())
        .checked(selected)
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .radius(RADII.control)
        .focus_fill(p.list_selection)
        .child(copy)
        .on_press(move |h: &mut H| h.scheduled_select_task(Some(select_id.clone())));
    let toggle_id = task.id.clone();
    let enabled = task.enabled;
    let any_busy = st.busy_task_id.is_some();
    let mut toggle = switch::<H>(
        &format!("sched-toggle-{}", task.id),
        &format!("{} {}", if enabled { "Pause" } else { "Resume" }, task.name),
        enabled,
        move |h| {
            if enabled {
                h.scheduled_pause_task(toggle_id.clone());
            } else {
                h.scheduled_resume_task(toggle_id.clone());
            }
        },
        p,
    );
    if busy || any_busy {
        toggle = toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    let menu_key = format!("sched-actions-{}", task.id);
    let menu_open = st.row_menu_task_id.as_deref() == Some(task.id.as_str());
    let menu_id = task.id.clone();
    let mut actions = row().child(menu_trigger(
        Button::<H>::new(menu_key.clone(), format!("Actions for {}", task.name))
            .variant(Variant::Transparent)
            .icon(&aiden_icons::lucide::ELLIPSIS)
            .icon_only()
            .disabled(busy)
            .on_press(move |h, _| {
                let st = h.scheduled_view_state_mut();
                st.row_menu_task_id =
                    if st.row_menu_task_id.as_deref() == Some(menu_id.as_str()) { None } else { Some(menu_id.clone()) };
                st.menu_highlight = None;
            })
            .build(p, t),
        menu_open,
    ));
    if menu_open {
        let entries = vec![
            MenuEntry::Item(MenuItem::new("edit", "Edit").disabled(legacy_edit_blocked(st, task))),
            MenuEntry::Item(MenuItem::new("run", "Run now").icon(&aiden_icons::lucide::PLAY)),
            MenuEntry::Item(MenuItem::new("chat", "Open chat").icon(&aiden_icons::lucide::MESSAGE_SQUARE)),
            MenuEntry::Item(MenuItem::new("toggle", if task.enabled { "Pause" } else { "Resume" })),
            MenuEntry::Separator,
            MenuEntry::Item(MenuItem::new("delete", "Delete").icon(&aiden_icons::lucide::TRASH_2).tone(MenuTone::Red)),
        ];
        let id = task.id.clone();
        actions = actions.child(
            menu(
                &format!("{menu_key}-menu"),
                &menu_key,
                &entries,
                st.menu_highlight,
                MenuHandlers {
                    select: Rc::new(move |h: &mut H, action: &str, _tx: &mut Tx| {
                        h.scheduled_view_state_mut().row_menu_task_id = None;
                        run_task_action(h, &id, action, enabled);
                    }),
                    highlight: Rc::new(|h: &mut H, i| h.scheduled_view_state_mut().menu_highlight = i),
                    dismiss: Box::new(|h: &mut H, _tx: &mut Tx| h.scheduled_view_state_mut().row_menu_task_id = None),
                },
                &look.m,
                p,
                t,
            )
            .anchored(menu_key.clone(), rune::Side::Bottom, rune::Align::End, 6.0),
        );
    }
    let top_r = if index == 0 { RADII.card } else { 0.0 };
    let bot_r = if index + 1 == count { RADII.card } else { 0.0 };
    let mut r = row()
        .key(format!("sched-row-{}", task.id))
        .w_full()
        .min_h(80.0)
        .items_center()
        .gap(12.0)
        .px(16.0)
        .py(12.0)
        .corners([top_r, top_r, bot_r, bot_r])
        .child(el().size(8.0, 8.0).circle().fill(status_dot(task, p)).a11y_hidden())
        .child(open)
        .child(toggle)
        .child(actions);
    r = if selected { r.fill(p.list_selection) } else { r.hover_fill(p.list_hover) };
    if index > 0 {
        return col().w_full().child(el().role("separator").h(1.0).w_full().fill(p.separator)).child(r);
    }
    r
}

/// A row or detail action by id: `edit`, `run`, `chat`, `toggle`, `delete`.
fn run_task_action<H: ScheduledViewHost>(h: &mut H, id: &str, action: &str, enabled: bool) {
    match action {
        "edit" => h.scheduled_open_edit(id.to_owned()),
        "run" => h.scheduled_run_now(id.to_owned()),
        "chat" => h.scheduled_open_chat(id.to_owned()),
        "toggle" => {
            if enabled {
                h.scheduled_pause_task(id.to_owned());
            } else {
                h.scheduled_resume_task(id.to_owned());
            }
        }
        "delete" => {
            let st = h.scheduled_view_state_mut();
            st.removing_task_id = Some(id.to_owned());
            st.remove_dialog.open = true;
        }
        _ => {}
    }
}

fn detail_row(key: &str, glyph: &'static rune::Icon, term: &str, value: String, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    row()
        .key(key.to_owned())
        .items_start()
        .gap(12.0)
        .py(12.0)
        .child(icon(glyph, 16.0).color(p.text2).mt(2.0).a11y_hidden())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(term.to_owned()).role("term").font(t.small).color(p.text3))
                .child(text(value).role("definition").font(t.small).color(p.text).mt(2.0).wrap()),
        )
}

/// `OUTCOME_LABELS` from `scheduled-task-link-panel.tsx`.
fn link_outcome_label(outcome: &str) -> &str {
    match outcome {
        "ran" => "Ran the task",
        "batched" => "Waiting to run",
        "duplicate" => "Repeat, ignored",
        "daily_limit" => "Over today's 48 runs",
        "dropped" => "Chat stayed busy, dropped",
        "filtered" => "Didn't match, ignored",
        "bad_signature" => "Bad signature, refused",
        "invalid" => "Not valid JSON, refused",
        "off" => "Task was off",
        other => other,
    }
}

/// `new Date(at).toLocaleString()` in the computer's timezone (en-US shape).
fn format_link_call_time(at_ms: i64) -> String {
    let zone = aiden_schedule::tz::system_timezone();
    let Some(at) = aiden_schedule::tz::to_local_datetime(&zone, at_ms.div_euclid(1_000)) else {
        return String::new();
    };
    let hour = at.hour();
    format!(
        "{}/{}/{}, {}:{:02}:{:02} {}",
        u8::from(at.month()),
        at.day(),
        at.year(),
        if hour % 12 == 0 { 12 } else { hour % 12 },
        at.minute(),
        at.second(),
        if hour < 12 { "AM" } else { "PM" }
    )
}

/// `ScheduledTaskLinkPanel`: a link task's link and recent calls. The link (and a signed link's
/// secret) appears only right after Create or Rotate, once; main never hands it out again.
fn task_link_panel<H: ScheduledViewHost>(host: &H, task: &ScheduledTask, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let busy = st.busy || st.link_working;
    let has_link = st.link_state.as_ref().is_some_and(|state| state.has_link);
    let task_id = task.id.clone();
    let rotate_label = if has_link { "Rotate link" } else { "Create link" };
    let mut section = col()
        .key("sched-link-panel")
        .role("region")
        .label("Task link")
        .mt(16.0)
        .radius(RADII.control)
        .fill(p.background)
        .px(12.0)
        .py(10.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(icon(&aiden_icons::lucide::LINK_2, 16.0).color(p.text2).a11y_hidden())
                .child(text("Link").font(t.small_strong).color(p.text).grow(1.0).min_w(0.0))
                .child(
                    Button::<H>::new("sched-link-rotate", rotate_label)
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .disabled(busy)
                        .on_press(move |h, _| h.scheduled_press_rotate_link(&task_id))
                        .build(p, t),
                ),
        );
    if let Some(reveal) = &st.link_revealed {
        let mut status = col().key("sched-link-revealed").role("status").mt(8.0).gap(8.0).w_full().child(
            text("Copy it now: Aiden won't show it again. Rotate to get a new one.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );
        let url = reveal.url.clone();
        let link_font = t.small.family(t.code.family);
        status = status.child(
            row()
                .gap(8.0)
                .w_full()
                .min_w(0.0)
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .radius(RADII.control)
                        .fill(p.well)
                        .px(8.0)
                        .py(4.0)
                        .child(text(reveal.url.clone()).font(link_font).color(p.text).truncate().min_w(0.0)),
                )
                .child(
                    Button::<H>::new("sched-link-copy", "Copy link")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::COPY)
                        .icon_only()
                        .on_press(move |_h, tx| tx.copy(url.clone()))
                        .build(p, t),
                ),
        );
        if let Some(secret) = reveal.secret.clone() {
            let copy_secret = secret.clone();
            status = status.child(
                row()
                    .gap(8.0)
                    .w_full()
                    .min_w(0.0)
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .radius(RADII.control)
                            .fill(p.well)
                            .px(8.0)
                            .py(4.0)
                            .child(text(secret).font(link_font).color(p.text).truncate().min_w(0.0)),
                    )
                    .child(
                        Button::<H>::new("sched-link-copy-secret", "Copy signing secret")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .icon(&aiden_icons::lucide::COPY)
                            .icon_only()
                            .on_press(move |_h, tx| tx.copy(copy_secret.clone()))
                            .build(p, t),
                    ),
            );
        }
        section = section.child(status);
    } else {
        let description = match &st.link_state {
            Some(state) if state.has_link => {
                if state.needs_new_link {
                    "The signature header changed. Rotate the link to get its new signing secret; until then signed calls are refused."
                } else if state.listener_on {
                    "Calls run this task. The link stays private to you."
                } else {
                    "Turn on Aiden On The Go so calls can reach this computer."
                }
            }
            _ => "Make a private link that runs this task when something calls it.",
        };
        section = section.child(text(description).font(t.small).color(p.text2).mt(4.0).wrap());
    }
    if let Some(error) = &st.link_error {
        section = section.child(
            col()
                .mt(8.0)
                .radius(RADII.card)
                .fill(p.status(Tone::Red).surface)
                .padding(8.0)
                .child(text(error.clone()).font(t.small).color(p.status(Tone::Red).ink).wrap()),
        );
    }
    let log: Vec<crate::host::TaskLinkLogView> =
        st.link_state.as_ref().map(|state| state.log.iter().take(10).cloned().collect()).unwrap_or_default();
    if !log.is_empty() {
        let mut list = col()
            .key("sched-link-log")
            .role("list")
            .mt(12.0)
            .gap(4.0)
            .w_full()
            .child(text("Recent calls").font(t.small).color(p.text3));
        for (index, entry) in log.iter().enumerate() {
            let mut row_text = row()
                .key(format!("sched-link-call-{index}"))
                .role("listitem")
                .gap(0.0)
                .child(text(link_outcome_label(&entry.outcome)).font(t.small).color(p.text));
            if let Some(repeats) = entry.repeats.filter(|repeats| *repeats > 0) {
                row_text = row_text.child(text(format!(" · {} calls", repeats + 1)).font(t.small).color(p.text3));
            }
            row_text =
                row_text.child(text(format!(" · {}", format_link_call_time(entry.at))).font(t.small).color(p.text3));
            let mut item = col().w_full().min_w(0.0).child(row_text);
            if !entry.preview.is_empty() {
                // One line, its whitespace collapsed (`truncate`).
                let preview = entry.preview.split_whitespace().collect::<Vec<_>>().join(" ");
                item = item.child(text(preview).font(t.small).color(p.text3).truncate().min_w(0.0));
            }
            list = list.child(item);
        }
        section = section.child(list);
    }
    section
}

/// `ScheduledTaskDetail`.
fn task_detail<H: ScheduledViewHost>(host: &H, task: &ScheduledTask, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let now = host.scheduled_now_ms();
    let (status_label, badge_color) = status_presentation(task);
    let busy = st.busy_task_id.is_some();
    let edit_disabled = legacy_edit_blocked(st, task);
    let edit_disabled_reason = edit_disabled.then_some(
        "Connector access could not be loaded. You can inspect and run this task, but editing is unavailable until access details load.",
    );
    let workspace_name = match &task.workspace_id {
        Some(id) => st.workspaces.iter().find(|w| &w.id == id).map_or("Unavailable workspace", |w| w.name.as_str()),
        None => "No workspace",
    };
    let subtitle = if !task.enabled {
        "Automatic runs are paused".to_owned()
    } else {
        match &task.trigger {
            Some(ScheduledTaskTrigger::Webhook { .. }) => "Runs when its link is called".to_owned(),
            Some(ScheduledTaskTrigger::Connector { .. }) => "Runs when a connected app has news".to_owned(),
            Some(ScheduledTaskTrigger::Watch { .. }) => "Runs when something changes".to_owned(),
            None => format!("Next run {}", format_next_run(task.next_run_at, now)),
        }
    };
    let mcp_count = task.mcp_server_ids.as_ref().map_or(0, Vec::len);
    let mut access =
        if task.permission == ScheduledTaskPermission::Full { "Full access" } else { "Read-only" }.to_owned();
    if mcp_count > 0 {
        access.push_str(&format!(" · {mcp_count} MCP {}", if mcp_count == 1 { "server" } else { "servers" }));
    }
    if uses_legacy_inherited_mcp(task) {
        access.push_str(" · All enabled connectors (legacy)");
    }
    if task.web_search_enabled {
        access.push_str(" · Web Search");
    }
    let what = if task.mode == ScheduledTaskMode::Llm { task.prompt.clone() } else { task.script.clone() };
    let id = task.id.clone();
    let action =
        |key: &str, label: &str, glyph: Option<&'static rune::Icon>, action: &'static str, variant: Variant| {
            let id = id.clone();
            let enabled = task.enabled;
            let mut b = Button::<H>::new(format!("sched-detail-{key}"), label)
                .variant(variant)
                .disabled(busy || (action == "edit" && edit_disabled))
                .on_press(move |h, _| run_task_action(h, &id, action, enabled));
            if let Some(g) = glyph {
                b = b.icon(g);
            }
            b.build(p, t).grow(1.0).w(0.0)
        };
    let link_panel =
        matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. })).then(|| task_link_panel(host, task, look));
    let mut body = col()
        .px(16.0)
        .pb(16.0)
        .child(text(task.name.clone()).role("heading").level(2).font(t.heading1).color(p.text).wrap())
        .child(text(subtitle).font(t.small).color(p.text2).mt(4.0))
        .child(
            col()
                .mt(16.0)
                .radius(RADII.control)
                .fill(p.background)
                .px(12.0)
                .py(10.0)
                .child(
                    text(if task.mode == ScheduledTaskMode::Llm { "What Aiden will do" } else { "Script" })
                        .font(t.small)
                        .color(p.text3),
                )
                .child(text(what.unwrap_or_default()).font(t.small).color(p.text).mt(4.0).wrap()),
        )
        .child(
            col()
                .key("sched-detail-facts")
                .role("list")
                .mt(16.0)
                .child(detail_row(
                    "sched-detail-when",
                    &aiden_icons::lucide::CLOCK_3,
                    if task.trigger.is_some() { "When" } else { "Schedule" },
                    format_task_when(task),
                    look,
                ))
                .child(el().role("separator").h(1.0).w_full().fill(p.separator))
                .child(detail_row(
                    "sched-detail-workspace",
                    &aiden_icons::lucide::FOLDER,
                    "Workspace",
                    workspace_name.to_owned(),
                    look,
                ))
                .child(el().role("separator").h(1.0).w_full().fill(p.separator))
                .child(detail_row("sched-detail-access", &aiden_icons::lucide::SHIELD_CHECK, "Access", access, look))
                .child(el().role("separator").h(1.0).w_full().fill(p.separator))
                .child(detail_row(
                    "sched-detail-notify",
                    &aiden_icons::lucide::BELL,
                    "Notifications",
                    if task.notify { "After each completed run" } else { "Off" }.to_owned(),
                    look,
                )),
        );
    if let Some(panel) = link_panel {
        body = body.child(panel);
    }
    if let Some(err) = &task.last_error {
        body = body.child(
            col()
                .mb(12.0)
                .role("alert")
                .radius(RADII.card)
                .fill(p.status(Tone::Red).surface)
                .padding(12.0)
                .child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink).wrap()),
        );
    }
    body = body.child(
        col()
            .gap(8.0)
            .child(row().gap(8.0).child(action("edit", "Edit", None, "edit", Variant::Accent)).child(action(
                "run",
                "Run now",
                Some(&aiden_icons::lucide::PLAY),
                "run",
                Variant::Filled,
            )))
            .child(
                row()
                    .gap(8.0)
                    .child(action(
                        "chat",
                        "Open chat",
                        Some(&aiden_icons::lucide::MESSAGE_SQUARE),
                        "chat",
                        Variant::Filled,
                    ))
                    .child(action(
                        "toggle",
                        if task.enabled { "Pause" } else { "Resume" },
                        None,
                        "toggle",
                        Variant::Filled,
                    )),
            ),
    );
    if let Some(reason) = edit_disabled_reason {
        body = body.child(text(reason).key("sched-detail-edit-reason").font(t.small).color(p.text2).mt(8.0).wrap());
    }
    let delete_id = task.id.clone();
    body = body.child(
        Button::<H>::new("sched-detail-delete", "Delete task")
            .variant(Variant::Destructive)
            .icon(&aiden_icons::lucide::TRASH_2)
            .disabled(busy)
            .on_press(move |h, _| run_task_action(h, &delete_id, "delete", true))
            .build(p, t)
            .mt(12.0)
            .w_full(),
    );
    let detail = col()
        .key("scheduled-task-detail")
        .role("complementary")
        .label(format!("Details for {}", task.name))
        .min_w(280.0)
        .max_w(340.0)
        .w(340.0)
        .radius(RADII.card)
        .fill(p.well)
        .clip_rounded(RADII.card)
        .child(
            row()
                .items_center()
                .gap(12.0)
                .px(16.0)
                .py(12.0)
                .child(badge(status_label, badge_color, false, p, t))
                .child(el().grow(1.0).min_w(0.0))
                .child(
                    Button::<H>::new("sched-detail-close", "Close task details")
                        .variant(Variant::Transparent)
                        .icon(&aiden_icons::lucide::X)
                        .icon_only()
                        .on_press(|h, _| h.scheduled_select_task(None))
                        .build(p, t),
                ),
        )
        .child(body);
    if look.m.reduced {
        // Without a transition of its own the panel would still get Rune's default fade.
        return detail.transition(Transition::none());
    }
    // `.scheduled-task-detail[data-state="open"]`: the update banner's 150 ms entrance; closing it
    // is instant.
    detail
        .transition(
            Transition::scale(look.m.popup_scale())
                .combined(Transition::offset(0.0, 4.0))
                .combined(Transition::opacity()),
        )
        .transition_motion(Anim::new(Curve::tween(0.15, aiden_ui::motion::STANDARD)), Anim::INSTANT)
}

fn suggestions<H: ScheduledViewHost>(host: &H, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let tz = default_timezone(host.scheduled_view_state());
    let mut card =
        col().key("scheduled-suggestions-card").mt(12.0).radius(RADII.card).fill(p.well).clip_rounded(RADII.card);
    for (index, template) in TEMPLATES.iter().enumerate() {
        if index > 0 {
            card = card.child(el().role("separator").h(1.0).w_full().fill(p.separator));
        }
        let request = template_request(template, &tz);
        let cadence = format_schedule(template.cron, &tz);
        card = card.child(
            row()
                .key(format!("sched-suggestion-{index}"))
                .role("button")
                .label(template.name)
                .focusable(true)
                .w_full()
                .items_center()
                .gap(12.0)
                .px(16.0)
                .py(12.0)
                .hover_fill(p.list_hover)
                .focus_fill(p.list_selection)
                .child(
                    el().size(36.0, 36.0)
                        .radius(RADII.control)
                        .fill(p.control)
                        .items_center()
                        .justify_center()
                        .child(icon(template.icon, 16.0).color(p.text2).a11y_hidden()),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            row()
                                .items_center()
                                .gap(8.0)
                                .child(text(template.name).font(t.strong).color(p.text))
                                .child(badge(cadence, BadgeColor::Gray, false, p, t)),
                        )
                        .child(text(template.description).font(t.small).color(p.text2).mt(2.0)),
                )
                .on_press(move |h: &mut H| h.scheduled_create_with_aiden(Some(request.clone()))),
        );
    }
    col()
        .key("scheduled-suggestions")
        .role("region")
        .label("Suggestions")
        .mt(32.0)
        .child(text("Suggestions").role("heading").level(2).font(t.strong).color(p.text))
        .child(card)
}

/// Render the main Scheduled tasks view (sidebar destination "Scheduled", route `/scheduled`).
pub fn render_scheduled_tasks_view<H: ScheduledViewHost>(host: &H, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let query = st.search.text.clone();
    let visible = filter_scheduled_tasks(&st.tasks, &query, st.filter_tab);
    let selected = st.selected_task_id.as_ref().and_then(|id| st.tasks.iter().find(|task| &task.id == id));

    let mut main = col().key("scheduled-main").role("main").w_full().max_w(1152.0).px(20.0).pt(16.0).pb(40.0);
    main = main.child(
        row()
            .key("scheduled-describe")
            .mb(20.0)
            .items_start()
            .gap(12.0)
            .radius(RADII.card)
            .fill(p.well)
            .px(16.0)
            .py(14.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text("Describe it in your own words").font(t.strong).color(p.text))
                    .child(
                        text(
                            "Ask Aiden in any chat to create, change, pause, or remove scheduled work. Aiden proposes the timing and access for you to review before anything is saved.",
                        )
                        .font(t.small)
                        .color(p.text2)
                        .mt(2.0)
                        .max_w(672.0)
                        .wrap(),
                    ),
            )
            .child(
                Button::<H>::new("scheduled-ask-aiden", "Ask Aiden")
                    .size(Size::Small)
                    .on_press(|h, _| h.scheduled_create_with_aiden(None))
                    .build(p, t),
            ),
    );
    if st.tasks_error.is_some() || st.settings_error.is_some() {
        main = main.child(callout_with_action::<H>(
            "scheduled-unavailable",
            "Scheduled tasks are unavailable",
            "Aiden could not load the authoritative task state. Retry before making changes.",
            Button::<H>::new("scheduled-retry", "Retry")
                .size(Size::Small)
                .on_press(|h, _| h.scheduled_retry())
                .build(p, t),
            Some(Tone::Red),
            p,
            t,
        ));
    } else if st.settings.as_ref().is_some_and(|s| !s.enabled) {
        main = main.child(callout_with_action::<H>(
            "scheduled-paused",
            "Automatic runs are paused",
            "Your tasks are preserved. Turn them back on from Scheduled tasks settings.",
            Button::<H>::new("scheduled-turn-on", "Turn on")
                .size(Size::Small)
                .disabled(st.enabling_all)
                .on_press(|h, _| h.scheduled_enable_all())
                .build(p, t),
            None,
            p,
            t,
        ));
    }

    let mut list_col = col().key("scheduled-list-column").grow(1.0).min_w(0.0);
    let focus = Focus { focused: st.search_focused, set: search_focus::<H> };
    let tab = st.filter_tab;
    list_col = list_col.child(
        row()
            .key("scheduled-filters")
            .mb(16.0)
            .items_center()
            .gap(12.0)
            .child(
                row().grow(1.0).min_w(220.0).child(
                    ListSearch {
                        key: SEARCH_KEY,
                        noun: "scheduled tasks",
                        placeholder: Some("Search scheduled tasks"),
                        aria_label: None,
                        edit: &st.search,
                        access: search_access::<H>,
                        full_width: true,
                        clearable: true,
                        clear_label: Some("Clear scheduled task search"),
                        focus,
                    }
                    .build(p, t),
                ),
            )
            .child(segmented::<H>(
                "scheduled-status",
                "Scheduled task status",
                &[Choice::new("all", "All"), Choice::new("active", "Active"), Choice::new("paused", "Paused")],
                tab.as_str(),
                |h, value| {
                    let tab = match value {
                        "active" => ScheduledFilterTab::Active,
                        "paused" => ScheduledFilterTab::Paused,
                        _ => ScheduledFilterTab::All,
                    };
                    h.scheduled_set_tab(tab);
                },
                p,
                t,
            )),
    );
    if st.loading {
        let mut skeleton =
            col().key("scheduled-loading").gap(1.0).radius(RADII.card).fill(p.separator).clip_rounded(RADII.card);
        for i in 0..3 {
            skeleton = skeleton.child(
                row()
                    .key(format!("scheduled-loading-{i}"))
                    .min_h(80.0)
                    .items_center()
                    .gap(12.0)
                    .fill(p.well)
                    .px(16.0)
                    .py(12.0)
                    .child(el().size(8.0, 8.0).circle().fill(p.control))
                    .child(
                        col()
                            .gap(8.0)
                            .child(el().h(12.0).w(160.0).circle().fill(p.control))
                            .child(el().h(10.0).w(224.0).circle().fill(p.control)),
                    ),
            );
        }
        list_col = list_col.child(skeleton);
    } else if st.tasks_error.is_some() {
    } else if visible.is_empty() {
        let filtered = !query.trim().is_empty() || tab != ScheduledFilterTab::All;
        list_col = list_col.child(
            col().key("scheduled-empty").radius(RADII.card).fill(p.well).child(empty_state(
                if filtered { "No matching tasks" } else { "No scheduled tasks" },
                Some(
                    if filtered {
                        "Try another search or status."
                    } else {
                        "Ask Aiden in a chat, or start from a suggestion below."
                    }
                    .to_owned(),
                ),
                None,
                false,
                p,
                t,
            )),
        );
    } else {
        let mut list = col().key("scheduled-task-list").radius(RADII.card).fill(p.well);
        let count = visible.len();
        for (index, task) in visible.iter().enumerate() {
            list = list.child(task_row(host, task, index, count, look));
        }
        list_col = list_col.child(list);
    }
    if tab == ScheduledFilterTab::All && query.trim().is_empty() {
        list_col = list_col.child(suggestions(host, look));
    }
    let mut grid = row().key("scheduled-grid").w_full().items_start().gap(20.0).child(list_col);
    if let Some(task) = selected {
        grid = grid.child(task_detail(host, task, look));
    }
    main = main.child(grid);

    col().key("scheduled-tasks-view").w_full().h_full().min_h(0.0).fill(p.background).child(toolbar(host, look)).child(
        col()
            .key("scheduled-scroll")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .items_center()
            .scroll(rune::ScrollSpec::default())
            .child(main),
    )
}

/// The Scheduled view's overlays: the editor dialog and the delete confirmation. The desktop
/// mounts them above the window like every other dialog.
pub fn scheduled_view_overlays<H: ScheduledViewHost>(host: &H, look: &ScheduledLook) -> Vec<El> {
    let mut out = Vec::new();
    let st = host.scheduled_view_state();
    if st.editor.is_some() {
        out.push(crate::editor::render_scheduled_task_editor(host, look));
    }
    if let Some(task) = st.removing_task_id.as_ref().and_then(|id| st.tasks.iter().find(|task| &task.id == id)) {
        let (p, t) = (&look.p, &look.t);
        let description = format!("“{}” and its run history will be removed.", task.name);
        let id = task.id.clone();
        let footer = dialog_footer(
            DialogActions {
                key: "scheduled-delete",
                cancel_label: None,
                confirm_label: Some("Delete"),
                confirm_hidden: false,
                confirm_disabled: false,
                confirm_destructive: true,
                on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| h.scheduled_view_state_mut().removing_task_id = None),
                on_confirm: Box::new(move |h: &mut H, _tx: &mut Tx| {
                    h.scheduled_delete_task(id.clone());
                    let st = h.scheduled_view_state_mut();
                    if st.selected_task_id.as_deref() == Some(id.as_str()) {
                        st.selected_task_id = None;
                    }
                    st.removing_task_id = None;
                }),
            },
            &st.remove_dialog,
            p,
            t,
        );
        out.push(alert_dialog(
            AlertFrame {
                key: "scheduled-delete-dialog",
                title: "Delete this scheduled task?",
                description: Some(&description),
                layer: DialogLayer::Modal,
                viewport: look.viewport,
            },
            &st.remove_dialog,
            None,
            footer,
            |h: &mut H, _tx: &mut Tx| h.scheduled_view_state_mut().removing_task_id = None,
            &look.m,
            p,
            t,
        ));
    }
    out
}

/// Kept for callers that render the editor inline (tests): the view plus its overlays.
pub fn render_scheduled_tasks_view_with_overlays<H: ScheduledViewHost>(host: &H, look: &ScheduledLook) -> El {
    let mut root = el().key("scheduled-root").w_full().h_full().child(render_scheduled_tasks_view(host, look));
    for overlay in scheduled_view_overlays(host, look) {
        root = root.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(overlay));
    }
    root
}

pub use crate::editor::render_scheduled_task_editor;
