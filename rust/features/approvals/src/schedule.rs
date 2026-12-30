//! Scheduled-task and assistant-automation approval card review body
//! (`renderer/components/scheduled-task-approval.tsx`, `renderer/shared/approval-card-model.ts`).

use aiden_core::Platform;
use aiden_icons::lucide;
use aiden_json::Value;
use aiden_theme::generated::RADII;
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, ShapeExt, Type};
use rune::{El, col, el, icon, row, text};

use crate::PendingApproval;

const WELL_RADIUS: f32 = RADII.composer - 16.0;

/// Parsed `ScheduleApprovalDetails` (`scheduled-task` or `assistant-automation`).
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleApprovalDetails {
    pub kind: String,
    pub action: String,
    pub enabled: bool,
    pub name: String,
    pub prompt: Option<String>,
    pub script: Option<String>,
    pub mode: String,
    pub cron: String,
    pub when_label: Option<String>,
    pub timezone: String,
    pub next_run_at: f64,
    pub notify: bool,
    pub permission: String,
    pub workspace_id: Option<String>,
    pub workspace_name: Option<String>,
    pub mcp_server_ids: Vec<String>,
    pub mcp_server_names: Vec<String>,
    pub provider_name: Option<String>,
    pub model_name: Option<String>,
    pub scheduler_enabled: bool,
    pub posts_in: Option<String>,
}

// NOTE R-sched-A2: the fail-closed renderer boundary (`isScheduledTaskApprovalDetails` /
// `isAssistantAutomationApprovalDetails` in `renderer/shared/assistant.ts`).
const NAME_LIMIT: usize = 120;
const PROMPT_LIMIT: usize = 32 * 1024;
const CRON_LIMIT: usize = 256;
const TIMEZONE_LIMIT: usize = 128;
const TASK_ID_LIMIT: usize = 160;
const WORKSPACE_ID_LIMIT: usize = 160;
const WORKSPACE_NAME_LIMIT: usize = 120;
const MCP_SERVER_LIMIT: usize = 16;
const MCP_SERVER_ID_LIMIT: usize = 160;
const MCP_SERVER_NAME_LIMIT: usize = 120;
const PROVIDER_ID_LIMIT: usize = 160;
const PROVIDER_NAME_LIMIT: usize = 120;
const MODEL_ID_LIMIT: usize = 256;
const MODEL_NAME_LIMIT: usize = 256;

/// `unsafeApprovalCodePoint`.
fn unsafe_approval_code_point(cp: u32, multiline: bool) -> bool {
    let allowed_whitespace = multiline && matches!(cp, 0x09 | 0x0a | 0x0d);
    (!allowed_whitespace && cp <= 0x1f)
        || (0x7f..=0x9f).contains(&cp)
        || matches!(cp, 0x061c | 0x200e | 0x200f | 0x2028 | 0x2029)
        || (0x202a..=0x202e).contains(&cp)
        || (0x2066..=0x2069).contains(&cp)
}

/// `safeApprovalText`: a non-empty, untrimmed-free string within `limit` UTF-16 units.
pub(crate) fn safe_approval_text(value: Option<&Value>, limit: usize, multiline: bool) -> bool {
    let Some(s) = value.and_then(Value::as_str) else { return false };
    !s.is_empty()
        && s.encode_utf16().count() <= limit
        && s.trim() == s
        && !s.chars().any(|c| unsafe_approval_code_point(c as u32, multiline))
}

fn is_null(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Null))
}

fn is_bool(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(_)))
}

/// `scheduleWhenIsValid`.
fn schedule_when_is_valid(d: &aiden_json::Object) -> bool {
    match d.get("whenLabel") {
        None => safe_approval_text(d.get("cron"), CRON_LIMIT, false),
        label => {
            d.get("cron").and_then(Value::as_str) == Some("")
                && d.get("nextRunAt").and_then(Value::as_f64) == Some(0.0)
                && safe_approval_text(label, CRON_LIMIT, false)
        }
    }
}

/// The facts both schedule kinds share (project, connectors, runtime, timing).
fn shared_schedule_facts_valid(d: &aiden_json::Object) -> bool {
    let project_valid = (is_null(d.get("workspaceId")) && is_null(d.get("workspaceName")))
        || (safe_approval_text(d.get("workspaceId"), WORKSPACE_ID_LIMIT, false)
            && safe_approval_text(d.get("workspaceName"), WORKSPACE_NAME_LIMIT, false));
    let (Some(ids), Some(names)) =
        (d.get("mcpServerIds").and_then(Value::as_array), d.get("mcpServerNames").and_then(Value::as_array))
    else {
        return false;
    };
    let unique: std::collections::HashSet<String> = ids.iter().map(aiden_json::to_string).collect();
    let servers_valid = ids.len() <= MCP_SERVER_LIMIT
        && ids.len() == names.len()
        && unique.len() == ids.len()
        && ids.iter().all(|id| safe_approval_text(Some(id), MCP_SERVER_ID_LIMIT, false))
        && names.iter().all(|name| safe_approval_text(Some(name), MCP_SERVER_NAME_LIMIT, false));
    let next_run_valid = d.get("nextRunAt").and_then(Value::as_f64).is_some_and(|n| n.is_finite() && n >= 0.0);
    let permission = d.get("permission").and_then(Value::as_str);
    safe_approval_text(d.get("name"), NAME_LIMIT, false)
        && schedule_when_is_valid(d)
        && safe_approval_text(d.get("timezone"), TIMEZONE_LIMIT, false)
        && next_run_valid
        && is_bool(d.get("notify"))
        && matches!(permission, Some("read-only" | "full"))
        && project_valid
        && servers_valid
        && (is_null(d.get("workspaceId")) || ids.is_empty())
        && safe_approval_text(d.get("providerId"), PROVIDER_ID_LIMIT, false)
        && safe_approval_text(d.get("providerName"), PROVIDER_NAME_LIMIT, false)
        && safe_approval_text(d.get("model"), MODEL_ID_LIMIT, false)
        && safe_approval_text(d.get("modelName"), MODEL_NAME_LIMIT, false)
        && (ids.is_empty() || permission == Some("full"))
        && is_bool(d.get("schedulerEnabled"))
}

/// `isScheduledTaskApprovalDetails`.
fn scheduled_task_details_valid(d: &aiden_json::Object) -> bool {
    let action = d.get("action").and_then(Value::as_str);
    let action_valid = matches!(action, Some("create" | "update" | "pause" | "resume" | "remove" | "run_now"));
    let identity_valid = if action == Some("create") {
        is_null(d.get("taskId")) && is_null(d.get("expectedUpdatedAt"))
    } else {
        safe_approval_text(d.get("taskId"), TASK_ID_LIMIT, false)
            && d.get("expectedUpdatedAt")
                .and_then(Value::as_f64)
                .is_some_and(|n| n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&n))
    };
    let content_valid = match d.get("mode").and_then(Value::as_str) {
        Some("llm") => safe_approval_text(d.get("prompt"), PROMPT_LIMIT, true) && is_null(d.get("script")),
        Some("script") => is_null(d.get("prompt")) && safe_approval_text(d.get("script"), PROMPT_LIMIT, false),
        _ => false,
    };
    let posts_in_valid = match d.get("postsIn") {
        None => true,
        Some(v) => matches!(v.as_str(), Some("this_chat" | "own_chat")),
    };
    action_valid
        && identity_valid
        && is_bool(d.get("enabled"))
        && content_valid
        && shared_schedule_facts_valid(d)
        && is_bool(d.get("legacyGlobalMcp"))
        && posts_in_valid
}

/// `isAssistantAutomationApprovalDetails`.
fn assistant_automation_details_valid(d: &aiden_json::Object) -> bool {
    let action_valid = match d.get("action").and_then(Value::as_str) {
        Some("create") => d.get("taskId").is_none() && d.get("enabled").is_none(),
        Some("edit") => safe_approval_text(d.get("taskId"), TASK_ID_LIMIT, false) && is_bool(d.get("enabled")),
        _ => false,
    };
    let ids_empty = d.get("mcpServerIds").and_then(Value::as_array).is_none_or(Vec::is_empty);
    action_valid
        && safe_approval_text(d.get("prompt"), PROMPT_LIMIT, true)
        && d.get("mode").and_then(Value::as_str) == Some("llm")
        && shared_schedule_facts_valid(d)
        && (d.get("permission").and_then(Value::as_str) != Some("full") || !is_null(d.get("workspaceId")) || !ids_empty)
}

/// Whether `details` claim a schedule kind (`claimsKind`) but fail its boundary: the card then
/// blocks Allow as an invalid privileged approval.
#[must_use]
pub fn schedule_approval_malformed(pending: &PendingApproval) -> bool {
    let Some(d) = pending.details.as_ref().and_then(Value::as_object) else { return false };
    match d.get("kind").and_then(Value::as_str) {
        Some("scheduled-task") => !scheduled_task_details_valid(d),
        Some("assistant-automation") => !assistant_automation_details_valid(d),
        _ => false,
    }
}

/// Parse `details` for a `scheduled-task` or `assistant-automation` approval; `None` when they
/// fail the renderer boundary.
#[must_use]
pub fn parse_schedule_approval(pending: &PendingApproval) -> Option<ScheduleApprovalDetails> {
    let d = pending.details.as_ref()?.as_object()?;
    let kind = d.get("kind").and_then(Value::as_str)?;
    if kind != "scheduled-task" && kind != "assistant-automation" {
        return None;
    }
    if schedule_approval_malformed(pending) {
        return None;
    }
    let action = d.get("action").and_then(Value::as_str).unwrap_or("create").to_owned();
    let enabled = d.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let name = d.get("name").and_then(Value::as_str)?.to_owned();
    let prompt = d.get("prompt").and_then(Value::as_str).map(ToOwned::to_owned);
    let script = d.get("script").and_then(Value::as_str).map(ToOwned::to_owned);
    let mode = d.get("mode").and_then(Value::as_str).unwrap_or("llm").to_owned();
    let cron = d.get("cron").and_then(Value::as_str).unwrap_or("").to_owned();
    let when_label = d.get("whenLabel").and_then(Value::as_str).map(ToOwned::to_owned);
    let timezone = d.get("timezone").and_then(Value::as_str).unwrap_or("").to_owned();
    let next_run_at = d.get("nextRunAt").and_then(Value::as_f64).unwrap_or(0.0);
    let notify = d.get("notify").and_then(Value::as_bool).unwrap_or(true);
    let permission = d.get("permission").and_then(Value::as_str).unwrap_or("read-only").to_owned();
    let workspace_id = d.get("workspaceId").and_then(Value::as_str).map(ToOwned::to_owned);
    let workspace_name = d.get("workspaceName").and_then(Value::as_str).map(ToOwned::to_owned);
    let mcp_server_ids = d
        .get("mcpServerIds")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
        .unwrap_or_default();
    let mcp_server_names = d
        .get("mcpServerNames")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
        .unwrap_or_default();
    let provider_name = d.get("providerName").and_then(Value::as_str).map(ToOwned::to_owned);
    let model_name = d.get("modelName").and_then(Value::as_str).map(ToOwned::to_owned);
    let scheduler_enabled = d.get("schedulerEnabled").and_then(Value::as_bool).unwrap_or(true);
    let posts_in = d.get("postsIn").and_then(Value::as_str).map(ToOwned::to_owned);

    Some(ScheduleApprovalDetails {
        kind: kind.to_owned(),
        action,
        enabled,
        name,
        prompt,
        script,
        mode,
        cron,
        when_label,
        timezone,
        next_run_at,
        notify,
        permission,
        workspace_id,
        workspace_name,
        mcp_server_ids,
        mcp_server_names,
        provider_name,
        model_name,
        scheduler_enabled,
        posts_in,
    })
}

/// `scheduleApprovalHeadline`.
#[must_use]
pub fn schedule_approval_headline(details: &ScheduleApprovalDetails) -> &'static str {
    if details.kind == "scheduled-task" {
        match details.action.as_str() {
            "update" => "Update this scheduled task?",
            "pause" => "Pause this scheduled task?",
            "resume" => "Resume this scheduled task?",
            "remove" => "Delete this scheduled task?",
            "run_now" => "Run this scheduled task now?",
            _ => "Save this scheduled task?",
        }
    } else if details.action == "create" {
        "Save this scheduled task?"
    } else {
        "Change this automation?"
    }
}

/// `scheduledTaskEnabledAfterApproval`.
#[must_use]
pub fn scheduled_task_enabled_after_approval(details: &ScheduleApprovalDetails) -> bool {
    if details.kind == "scheduled-task" {
        if details.action == "resume" {
            return true;
        }
        if details.action == "pause" {
            return false;
        }
    }
    details.enabled
}

fn runs_on_its_own(details: &ScheduleApprovalDetails) -> bool {
    if !scheduled_task_enabled_after_approval(details) || !details.scheduler_enabled || details.next_run_at <= 0.0 {
        return false;
    }
    details.kind != "scheduled-task" || details.action != "remove"
}

fn local_computer_noun(platform: Platform) -> &'static str {
    match platform {
        Platform::MacOs => "Mac",
        _ => "computer",
    }
}

/// `scheduleApprovalFooter`: the card's footer for a schedule approval, naming this computer.
#[must_use]
pub fn schedule_approval_footer(platform: Platform) -> String {
    format!("Scheduled work runs on this {} while Aiden is open and it's awake.", local_computer_noun(platform))
}

/// `formatScheduleNextRun`: "today at 9:00 AM", "tomorrow at 9:00 AM", or "Thu, Oct 23 at 9:00 AM",
/// in this computer's time.
#[must_use]
pub fn format_schedule_next_run(timestamp_ms: f64, now_ms: i64) -> String {
    let zone = aiden_schedule::system_timezone();
    let local = |ms: f64| aiden_schedule::tz::to_local_datetime(&zone, (ms / 1000.0).floor() as i64);
    let (Some(at), Some(now)) = (local(timestamp_ms), local(now_ms as f64)) else {
        return String::new();
    };
    let hour = at.hour();
    let time = format!(
        "{}:{:02} {}",
        if hour % 12 == 0 { 12 } else { hour % 12 },
        at.minute(),
        if hour < 12 { "AM" } else { "PM" }
    );
    let days = at.date().to_julian_day() - now.date().to_julian_day();
    if days == 0 {
        return format!("today at {time}");
    }
    if days == 1 {
        return format!("tomorrow at {time}");
    }
    let weekday = at.weekday().to_string();
    let month = at.month().to_string();
    format!("{}, {} {} at {time}", &weekday[..3], &month[..3], at.day())
}

fn fact(key: &str, label: &str, value: El, p: &Pal, t: &Type) -> El {
    col().key(key).min_w(0.0).gap(2.0).child(text(label).font(t.small).color(p.text3)).child(value)
}

/// Render the `ScheduledTaskApproval` review body.
pub fn schedule_approval_view(
    details: &ScheduleApprovalDetails,
    platform: Platform,
    now_ms: i64,
    p: &Pal,
    t: &Type,
) -> El {
    let cadence = details
        .when_label
        .clone()
        .unwrap_or_else(|| aiden_schedule::format_scheduled_task_cadence(&details.cron, &details.timezone));
    let script =
        if details.kind == "scheduled-task" && details.mode == "script" { details.script.as_deref() } else { None };
    let body = script.or(details.prompt.as_deref());
    let full = details.permission == "full";
    let removing = details.kind == "scheduled-task" && details.action == "remove";
    let stays_paused = !scheduled_task_enabled_after_approval(details)
        && !removing
        && !(details.kind == "scheduled-task" && details.action == "pause");

    let mut header = col()
        .px(16.0)
        .pt(14.0)
        .pb(12.0)
        .gap(2.0)
        .child(text(details.name.clone()).font(t.strong).color(p.text).wrap())
        .child(text(cadence).font(t.regular).color(p.text).wrap());
    if runs_on_its_own(details) {
        header = header.child(
            row().mt(4.0).items_center().gap(6.0).child(icon(&lucide::CLOCK, 14.0).color(p.text2)).child(
                text(format!("Next run {}", format_schedule_next_run(details.next_run_at, now_ms)))
                    .font(t.small)
                    .color(p.text2),
            ),
        );
    }

    let runs_in_value = if let Some(ws_name) = &details.workspace_name {
        let mut c = col().child(text(ws_name.clone()).font(t.small_strong_plain).color(p.text));
        if let Some(ws_id) = &details.workspace_id {
            c = c.child(text(ws_id.clone()).font(t.mini.family(t.code.family)).color(p.text3));
        }
        c
    } else if !details.mcp_server_ids.is_empty() {
        let mut list = col().role("list").gap(2.0);
        for (idx, id) in details.mcp_server_ids.iter().enumerate() {
            let name = details.mcp_server_names.get(idx).map(String::as_str).unwrap_or(id.as_str());
            list = list.child(
                row()
                    .key(format!("schedule-connector-{id}"))
                    .role("listitem")
                    .label(format!("{name} {id}"))
                    .gap(4.0)
                    .child(text(format!("{name} ")).font(t.small_strong_plain).color(p.text))
                    .child(text(id.clone()).font(t.mini.family(t.code.family)).color(p.text3)),
            );
        }
        list
    } else if full {
        text(format!("Anywhere on your {}", local_computer_noun(platform))).font(t.small_strong_plain).color(p.text)
    } else {
        text("No project").font(t.small_strong_plain).color(p.text)
    };

    let access_value = badge(
        if full { "Full access" } else { "Read-only" },
        if full { BadgeColor::Warning } else { BadgeColor::Gray },
        false,
        p,
        t,
    );

    let mut facts = col()
        .mx(16.0)
        .py(12.0)
        .gap(10.0)
        .child(el().w_full().h(1.0).fill(p.separator))
        .child(fact("schedule-fact-runs-in", "Runs in", runs_in_value, p, t))
        .child(fact("schedule-fact-access", "Access", access_value, p, t));

    if script.is_some() {
        facts = facts.child(fact(
            "schedule-fact-runs",
            "Runs",
            text("Script").font(t.small_strong_plain).color(p.text),
            p,
            t,
        ));
    } else {
        let model_parts: Vec<&str> = [details.provider_name.as_deref(), details.model_name.as_deref()]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
        facts = facts.child(fact(
            "schedule-fact-model",
            "Model",
            text(model_parts.join(" · ")).font(t.small_strong_plain).color(p.text),
            p,
            t,
        ));
    }

    facts = facts
        .child(fact(
            "schedule-fact-notifications",
            "Notifications",
            text(if details.notify { "On" } else { "Off" }).font(t.small_strong_plain).color(p.text),
            p,
            t,
        ))
        .child(fact(
            "schedule-fact-timezone",
            "Time zone",
            text(details.timezone.clone()).font(t.small_strong_plain).color(p.text),
            p,
            t,
        ));

    if let Some(posts_in) = &details.posts_in {
        facts = facts.child(fact(
            "schedule-fact-posts-in",
            "Posts in",
            text(if posts_in == "this_chat" { "This chat" } else { "Its own chat" })
                .font(t.small_strong_plain)
                .color(p.text),
            p,
            t,
        ));
    }

    let summary_well = col().squircle(WELL_RADIUS).fill(p.well).child(header).child(facts);
    let mut review = col()
        .key("schedule-task-details")
        .role("group")
        .label("Task details")
        .focusable(true)
        .tab_index(0)
        .shrink()
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default())
        .gap(8.0)
        .child(summary_well);

    if let Some(body_text) = body {
        let heading = if script.is_some() { "Script" } else { "Instructions" };
        let body_font = if script.is_some() { t.small.family(t.code.family) } else { t.small };
        review = review.child(
            col()
                .squircle(WELL_RADIUS)
                .fill(p.well)
                .child(text(heading).font(t.small_strong).color(p.text3).px(16.0).pt(10.0))
                .child(
                    text(body_text.to_owned())
                        .key("schedule-task-body")
                        .label(heading)
                        .font(body_font)
                        .color(p.text)
                        .px(16.0)
                        .pt(4.0)
                        .pb(12.0)
                        .wrap(),
                ),
        );
    }

    let mut container = col().key("scheduled-task-approval").mt(12.0).gap(8.0).child(review);
    if !details.scheduler_enabled {
        let tone = p.status(Tone::Warning);
        container = container.child(
            row()
                .key("schedule-note-disabled")
                .role("note")
                .squircle(WELL_RADIUS)
                .fill(tone.surface)
                .px(14.0)
                .py(10.0)
                .gap(8.0)
                .child(icon(&lucide::TRIANGLE_ALERT, 16.0).color(tone.ink))
                .child(
                    text("Scheduling is off. This task will be saved but will not run automatically until you enable scheduling.")
                        .font(t.small)
                        .color(tone.ink)
                        .wrap(),
                ),
        );
    } else if stays_paused {
        container = container.child(
            row()
                .key("schedule-note-paused")
                .role("note")
                .squircle(WELL_RADIUS)
                .fill(p.well)
                .px(14.0)
                .py(10.0)
                .gap(8.0)
                .child(icon(&lucide::CIRCLE_PAUSE, 16.0).color(p.text2))
                .child(text("This task stays paused.").font(t.small).color(p.text2).wrap()),
        );
    }

    container
}
