//! What the person reads before a `schedule_task` call runs: the pending call's one line, and the
//! exact task its card shows, with the JavaScript that would run without asking again
//! (`main/services/schedule-tool.ts`).

use serde_json::Value;

use crate::codemode::{CodemodeAstScanResult, scan_scheduled_codemode_ast};
use crate::tool::{
    CRON_LIMIT, MCP_SERVER_ID_LIMIT, MCP_SERVER_NAME_LIMIT, MODEL_NAME_LIMIT, NAME_LIMIT, PROMPT_LIMIT,
    PROVIDER_NAME_LIMIT, ScheduledTaskApprovalDetails, TASK_ID_LIMIT, TIMEZONE_LIMIT, WORKSPACE_ID_LIMIT,
    WORKSPACE_NAME_LIMIT, approval_display_value, approval_schedule_label, bool_param, js_len, mcp_ids_param, param,
    script_location_label, slice_utf16, str_param,
};
use crate::tool_options::normalize_trigger_input;
use crate::trigger::{
    ScheduledTaskCodemodePrecheck, ScheduledTaskTrigger, ScheduledTaskWatchSource, format_scheduled_task_trigger_label,
    parse_scheduled_task_trigger,
};
use crate::types::{
    ScheduledCodemodeBinding, ScheduledScriptBinding, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode,
    ScheduledTaskPermission,
};
use crate::tz::format_short_datetime;

/// JS `String(value)` for the text and number spellings of a time.
fn js_string(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

fn trigger_label_for_summary(value: Option<&Value>) -> Option<String> {
    let value = value?;
    Some(match parse_scheduled_task_trigger(&normalize_trigger_input(value)) {
        Ok(trigger) => format_scheduled_task_trigger_label(&trigger),
        Err(_) => "an invalid trigger".to_owned(),
    })
}

fn approval_task_label(args: &Value) -> String {
    let name = approval_display_value(str_param(args, "taskName"), NAME_LIMIT, "");
    if !name.is_empty() {
        return format!("\"{name}\"");
    }
    approval_display_value(str_param(args, "id"), TASK_ID_LIMIT, "?")
}

/// `summarizeScheduleToolCall`: the pending call's one-line summary, never its prompt or cron.
pub fn summarize_schedule_tool_call(args: &Value) -> String {
    let mcp_count = mcp_ids_param(args).map_or(0, |ids| ids.len());
    let mode = str_param(args, "mode");
    match args.get("action").and_then(Value::as_str) {
        Some("create") => {
            let when = trigger_label_for_summary(param(args, "trigger"))
                .or_else(|| {
                    let run_at = param(args, "run_at").filter(|value| !value.is_null())?;
                    Some(format!("once ({})", approval_display_value(Some(&js_string(run_at)), 64, "scheduled")))
                })
                .unwrap_or_else(|| {
                    approval_schedule_label(str_param(args, "cron"), str_param(args, "timezone"), false)
                });
            let access = if mode == Some("script") || str_param(args, "permission") == Some("full") || mcp_count > 0 {
                "Full"
            } else {
                "read-only"
            };
            format!(
                "Create scheduled task \"{}\" ({when}) with {access} access{}{}",
                approval_display_value(str_param(args, "name"), NAME_LIMIT, "Untitled"),
                if mcp_count > 0 { " and MCP tools" } else { "" },
                if param(args, "precheck").is_some() { " with JS pre-check" } else { "" }
            )
        }
        Some("update") => {
            let mut changes: Vec<String> = Vec::new();
            if param(args, "name").is_some() {
                changes.push("name".into());
            }
            if param(args, "cron").is_some() {
                changes.push(format!(
                    "schedule to {}",
                    approval_schedule_label(str_param(args, "cron"), str_param(args, "timezone"), true)
                ));
            }
            for (key, clear, change) in
                [("run_at", "clear one-shot time", "one-shot time to"), ("expires_at", "clear expiry", "expiry to")]
            {
                match args.get(key) {
                    None => {}
                    Some(Value::Null) => changes.push(clear.into()),
                    Some(value) => changes
                        .push(format!("{change} {}", approval_display_value(Some(&js_string(value)), 64, "scheduled"))),
                }
            }
            match args.get("precheck") {
                None => {}
                Some(Value::Null) => changes.push("clear pre-check".into()),
                Some(_) => changes.push("pre-check".into()),
            }
            if param(args, "timezone").is_some() {
                changes.push(format!(
                    "timezone to {}",
                    approval_display_value(str_param(args, "timezone"), TIMEZONE_LIMIT, "device default")
                ));
            }
            if param(args, "prompt").is_some() {
                changes.push("instructions".into());
            }
            if param(args, "script").is_some() {
                changes.push("script".into());
            }
            if let Some(mode) = mode {
                changes.push(format!("mode to {mode}"));
            }
            if param(args, "workspaceId").is_some() {
                changes.push(format!(
                    "project to {}",
                    approval_display_value(str_param(args, "workspaceId"), WORKSPACE_ID_LIMIT, "none")
                ));
            } else if bool_param(args, "clearWorkspace") == Some(true) {
                changes.push("project to none".into());
            }
            if let Some(permission) = str_param(args, "permission") {
                changes.push(format!("access to {permission}"));
            } else if mode == Some("script") || mcp_count > 0 {
                changes.push("access to full".into());
            }
            if let Some(ids) = mcp_ids_param(args) {
                changes.push(format!("{} MCP server{}", ids.len(), if ids.len() == 1 { "" } else { "s" }));
            }
            if let Some(notify) = bool_param(args, "notify") {
                changes.push(format!("notifications {}", if notify { "on" } else { "off" }));
            }
            let label = approval_task_label(args);
            if changes.is_empty() {
                format!("Update scheduled task {label}")
            } else {
                format!("Update scheduled task {label}: {}", changes.join(", "))
            }
        }
        Some("pause") => format!("Pause scheduled task {}", approval_task_label(args)),
        Some("resume") => format!("Resume scheduled task {}", approval_task_label(args)),
        Some("remove") => format!("Delete scheduled task {}", approval_task_label(args)),
        Some("run_now") => format!("Run scheduled task {} now", approval_task_label(args)),
        _ => "Manage scheduled tasks".to_owned(),
    }
}

pub(crate) fn standard_approval_summary(details: &ScheduledTaskApprovalDetails, notes: &[String]) -> String {
    let verb = match details.action.as_str() {
        "create" => "Create",
        "update" => "Update",
        "pause" => "Pause",
        "resume" => "Resume",
        "remove" => "Delete",
        _ => "Run now",
    };
    let cadence = details
        .when_label
        .clone()
        .unwrap_or_else(|| approval_schedule_label(Some(&details.cron), Some(&details.timezone), false));
    let scope = if let Some(workspace_name) = &details.workspace_name {
        format!(
            "project {} ({})",
            approval_display_value(Some(workspace_name), WORKSPACE_NAME_LIMIT, "unknown"),
            approval_display_value(details.workspace_id.as_deref(), WORKSPACE_ID_LIMIT, "unknown")
        )
    } else if !details.mcp_server_names.is_empty() {
        let servers: Vec<String> = details
            .mcp_server_names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                format!(
                    "{} ({})",
                    approval_display_value(Some(name), MCP_SERVER_NAME_LIMIT, "unknown"),
                    approval_display_value(
                        details.mcp_server_ids.get(index).map(String::as_str),
                        MCP_SERVER_ID_LIMIT,
                        "unknown"
                    )
                )
            })
            .collect();
        format!("MCP {}", servers.join(", "))
    } else if details.permission == ScheduledTaskPermission::Full {
        "global host".to_owned()
    } else {
        "no write or connector scope".to_owned()
    };
    let runtime = if details.mode == ScheduledTaskMode::Script {
        format!("script {}", approval_display_value(details.script.as_deref(), PROMPT_LIMIT, "unknown"))
    } else {
        format!(
            "{} / {}",
            approval_display_value(Some(&details.provider_name), PROVIDER_NAME_LIMIT, "unknown"),
            approval_display_value(Some(&details.model_name), MODEL_NAME_LIMIT, "unknown")
        )
    };
    let legacy = if details.legacy_global_mcp { " · freezes legacy inherited MCP access" } else { "" };
    let posts_in = match details.posts_in.as_deref() {
        Some("this_chat") => " · posts in this chat",
        Some("own_chat") => " · runs in its own chat",
        _ => "",
    };
    let notes: String = notes.iter().map(|note| format!(" · {note}")).collect();
    format!(
        "{verb} scheduled task \"{}\" · {cadence} · {} access · {scope} · {runtime}{legacy}{posts_in}{notes}",
        approval_display_value(Some(&details.name), NAME_LIMIT, "Untitled"),
        if details.permission == ScheduledTaskPermission::Full { "Full" } else { "Read-only" }
    )
}

/// When a task runs once its call is approved: what the call sets, and what the task keeps.
pub(crate) struct SavedTiming {
    trigger: Option<ScheduledTaskTrigger>,
    run_at: Option<i64>,
    expires_at: Option<i64>,
    precheck: Option<ScheduledTaskCodemodePrecheck>,
}

impl SavedTiming {
    pub(crate) fn of(input: &ScheduledTaskInput, existing: Option<&ScheduledTask>) -> Self {
        fn kept<T: Clone>(input: &Option<Option<T>>, existing: Option<&T>) -> Option<T> {
            input.clone().unwrap_or_else(|| existing.cloned())
        }
        Self {
            trigger: kept(&input.trigger, existing.and_then(|task| task.trigger.as_ref())),
            run_at: kept(&input.run_at, existing.and_then(|task| task.run_at.as_ref())),
            expires_at: kept(&input.expires_at, existing.and_then(|task| task.expires_at.as_ref())),
            precheck: kept(&input.precheck, existing.and_then(|task| task.precheck.as_ref())),
        }
    }

    pub(crate) fn has_non_cron(&self) -> bool {
        self.trigger.is_some() || self.run_at.is_some()
    }

    /// The card's words for a task that doesn't run on a cron.
    pub(crate) fn when_label(&self, script: Option<&ScheduledScriptBinding>, timezone: &str) -> Option<String> {
        let when = match (&self.trigger, self.run_at) {
            (Some(trigger), _) => {
                let label = format_scheduled_task_trigger_label(trigger);
                if matches!(
                    trigger,
                    ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { .. }, .. }
                ) {
                    let place = script.map_or_else(|| "Review required".to_owned(), script_location_label);
                    format!("{label} · {place}")
                } else {
                    label
                }
            }
            (None, Some(at)) => format!("Once on {}", format_short_datetime(at, timezone)),
            (None, None) => return None,
        };
        let stops = self.expires_at.map(|at| format!(" · stops {}", format_short_datetime(at, timezone)));
        let when = format!("{when}{}", stops.unwrap_or_default());
        Some(approval_display_value(Some(&when), CRON_LIMIT, "Custom trigger"))
    }

    /// The code the task runs without a model.
    pub(crate) fn codemode_review(
        &self,
        input: &ScheduledTaskInput,
        existing: Option<&ScheduledTask>,
    ) -> Option<CodemodeReview> {
        let (label, code, binding) = match (&self.trigger, &self.precheck) {
            (Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, .. }, .. }), _) => (
                "Codemode check",
                code,
                input.codemode_binding.as_ref().or_else(|| existing?.codemode_binding.as_ref()),
            ),
            (Some(ScheduledTaskTrigger::McpEvent { code: Some(code), .. }), _) => (
                "MCP event filter",
                code,
                input.codemode_binding.as_ref().or_else(|| existing?.codemode_binding.as_ref()),
            ),
            (_, Some(precheck)) => (
                "Pre-check",
                &precheck.code,
                input.precheck_binding.as_ref().or_else(|| existing?.precheck_binding.as_ref()),
            ),
            _ => return None,
        };
        Some(CodemodeReview::new(label, code, binding))
    }

    /// What the summary line adds after where the task posts.
    pub(crate) fn summary_notes(&self, review: Option<&CodemodeReview>, timezone: &str) -> Vec<String> {
        let mut notes = Vec::new();
        if let Some(review) = review {
            notes.push(format!("{} tools: {}", review.label.to_lowercase(), review.tools(80)));
        }
        if let Some(at) = self.expires_at.filter(|_| !self.has_non_cron()) {
            notes.push(format!("stops {}", format_short_datetime(at, timezone)));
        }
        notes
    }
}

/// The JavaScript an approval covers.
pub(crate) struct CodemodeReview {
    label: &'static str,
    code: String,
    approved_tools: Vec<String>,
    digest: Option<String>,
}

impl CodemodeReview {
    fn new(label: &'static str, code: &str, binding: Option<&ScheduledCodemodeBinding>) -> Self {
        let (approved_tools, digest) = match binding {
            Some(binding) => (binding.approved_tools.clone(), Some(binding.digest.clone())),
            None => match scan_scheduled_codemode_ast(code) {
                CodemodeAstScanResult::Ok { tools, digest } => (tools, Some(digest)),
                CodemodeAstScanResult::Err { .. } => (Vec::new(), None),
            },
        };
        Self { label, code: code.to_owned(), approved_tools, digest }
    }

    fn tools(&self, limit: usize) -> String {
        if self.approved_tools.is_empty() {
            return "none".to_owned();
        }
        let names: Vec<String> =
            self.approved_tools.iter().map(|tool| approval_display_value(Some(tool), limit, "tool")).collect();
        names.join(", ")
    }

    /// `buildCodemodeApprovalPrompt`: the check, then the task's own prompt.
    ///
    /// Main puts the prompt first, so a long prompt pushed the code off the card, and off a phone's
    /// first 2,000 characters. The code comes first here, whole as long as it fits; what is left
    /// out of either says so.
    pub(crate) fn approval_prompt(&self, own: &str) -> String {
        let digest = self.digest.as_deref().map(|digest| format!("\nSHA-256: {}", slice_utf16(digest, 16)));
        let header = format!(
            "[{}]\nApproved tools: {}{}\nScript preview:\n",
            self.label,
            self.tools(120),
            digest.unwrap_or_default()
        );
        let own = own.trim();
        let room = PROMPT_LIMIT.saturating_sub(js_len(&header) + js_len(OWN_PROMPT_HEADER));
        let check = shown_within(&visible_code(&self.code), room.saturating_sub(js_len(own).min(OWN_PROMPT_ROOM)));
        let own = shown_within(own, room.saturating_sub(js_len(&check)));
        if own.is_empty() { format!("{header}{check}") } else { format!("{header}{check}{OWN_PROMPT_HEADER}{own}") }
    }
}

const OWN_PROMPT_HEADER: &str = "\n\n[Prompt]\n";
/// Kept for the task's own prompt however long its check is.
const OWN_PROMPT_ROOM: usize = 2_000;

/// The start of `text`, and how much there is when that isn't all of it.
fn shown_within(text: &str, limit: usize) -> String {
    let length = js_len(text);
    if length <= limit {
        return text.to_owned();
    }
    let note = format!("\n... [truncated — {length} chars total]");
    format!("{}{note}", slice_utf16(text, limit.saturating_sub(js_len(&note))).trim_end())
}

/// Code as JavaScript reads it: every line end is one here too, so nothing after it looks like part
/// of a comment, and a character that shows nothing or reorders the text around it is spelled out.
fn visible_code(code: &str) -> String {
    let mut shown = String::with_capacity(code.len());
    let mut previous = '\0';
    for ch in code.chars() {
        match ch {
            '\n' if previous == '\r' => {}
            '\n' | '\r' | '\u{2028}' | '\u{2029}' => shown.push('\n'),
            '\t' => shown.push(ch),
            '\u{0}'..='\u{1f}'
            | '\u{7f}'..='\u{9f}'
            | '\u{ad}'
            | '\u{61c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}' => shown.push_str(&format!("\\u{{{:x}}}", u32::from(ch))),
            _ => shown.push(ch),
        }
        previous = ch;
    }
    let shown = shown.trim();
    if shown.is_empty() { "(empty)".to_owned() } else { shown.to_owned() }
}
