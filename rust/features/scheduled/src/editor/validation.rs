//! Whether the editor's choices make a task that can be saved.

use aiden_schedule::trigger::{
    CODEMODE_MAX_CODE_CHARS, SCHEDULED_TASK_MAX_HORIZON_MS, ScheduledTaskTrigger, ScheduledTaskWatchSource,
    parse_watch_url,
};
use aiden_schedule::types::{ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission};

use super::schedule::parse_datetime_input;
use super::{MAX_MCP_SERVERS, ScheduledEditorState, parse_optional_json_args};
use crate::host::ScheduledViewState;
use crate::task_view::{ScheduleCadenceKind, connector_trigger_ready, scheduled_task_mcp_server_choices};

/// "Stop automatically" as typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Expiry {
    Unset,
    Valid,
    /// Not a date and time, already past, or more than a year ahead.
    Invalid,
}

/// Whether a one-shot can run at `at_ms`, or a task stop then: in the future, up to a year ahead.
pub(super) fn run_time_fits(at_ms: i64, now_ms: i64) -> bool {
    at_ms > now_ms && at_ms <= now_ms.saturating_add(SCHEDULED_TASK_MAX_HORIZON_MS)
}

impl ScheduledEditorState {
    pub(super) fn expiry(&self, now_ms: i64) -> Expiry {
        if self.expires_at.text.trim().is_empty() {
            return Expiry::Unset;
        }
        match parse_datetime_input(&self.expires_at.text).and_then(|_| self.effective().expires_at.flatten()) {
            Some(at) if run_time_fits(at, now_ms) => Expiry::Valid,
            _ => Expiry::Invalid,
        }
    }
}

fn code_fits(code: &str) -> bool {
    !code.trim().is_empty() && code.encode_utf16().count() <= CODEMODE_MAX_CODE_CHARS
}

/// Whether `trigger` is valid for an Ask Aiden task that may (or may not) have an end.
pub fn trigger_is_valid(
    trigger: &ScheduledTaskTrigger,
    saved_trigger: Option<&ScheduledTaskTrigger>,
    llm: bool,
    permission: Option<ScheduledTaskPermission>,
    has_valid_expiry: bool,
) -> bool {
    llm && match trigger {
        ScheduledTaskTrigger::Webhook { .. } => true,
        ScheduledTaskTrigger::Connector { .. } => connector_trigger_ready(trigger, saved_trigger),
        ScheduledTaskTrigger::Watch { source, every_seconds, .. } => match source {
            ScheduledTaskWatchSource::Url { url } => parse_watch_url(url).is_some(),
            ScheduledTaskWatchSource::Script { script } => {
                !script.is_empty() && permission == Some(ScheduledTaskPermission::Full)
            }
            ScheduledTaskWatchSource::Codemode { code, .. } => {
                code_fits(code) && (every_seconds.is_none_or(|seconds| seconds >= 60) || has_valid_expiry)
            }
        },
        ScheduledTaskTrigger::McpEvent { server_id, event, code, .. } => {
            !server_id.trim().is_empty() && !event.trim().is_empty() && code.as_deref().is_none_or(code_fits)
        }
    }
}

/// Whether the task's timing is complete: a trigger, one time, or a schedule and its pre-check.
fn when_is_valid(
    ed: &ScheduledEditorState,
    d: &ScheduledTaskInput,
    llm: bool,
    preview_error: Option<&str>,
    now_ms: i64,
) -> bool {
    if let Some(trigger) = d.trigger.as_ref().and_then(Option::as_ref) {
        let codemode =
            matches!(trigger, ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { .. }, .. });
        return trigger_is_valid(
            trigger,
            ed.initial.trigger.as_ref().and_then(Option::as_ref),
            llm,
            d.permission,
            ed.expiry(now_ms) == Expiry::Valid,
        ) && (!codemode || parse_optional_json_args(&ed.check_args.text).is_ok());
    }
    if d.timezone.as_deref().is_none_or(|tz| tz.trim().is_empty()) {
        return false;
    }
    if ed.effective_schedule().0.cadence == ScheduleCadenceKind::Once {
        return d.run_at.flatten().is_some_and(|at| run_time_fits(at, now_ms));
    }
    let precheck_ok =
        d.precheck.as_ref().and_then(Option::as_ref).filter(|_| llm).is_none_or(|precheck| {
            code_fits(&precheck.code) && parse_optional_json_args(&ed.precheck_args.text).is_ok()
        });
    !d.cron.trim().is_empty() && preview_error.is_none() && precheck_ok
}

/// The editor's validity (`valid`).
pub fn editor_valid(
    ed: &ScheduledEditorState,
    st: &ScheduledViewState,
    preview_error: Option<&str>,
    now_ms: i64,
) -> bool {
    let d = ed.effective();
    let selected = d.mcp_server_ids.clone().unwrap_or_default();
    let choices = scheduled_task_mcp_server_choices(&st.mcp_servers, &selected);
    let llm = d.mode != Some(ScheduledTaskMode::Script);
    let what_ok = if llm {
        d.prompt.as_deref().is_some_and(|p| !p.trim().is_empty())
    } else {
        d.script.as_deref().is_some_and(|s| !s.trim().is_empty())
    };
    let assistant_ok = !ed.assistant_owned
        || (llm
            && d.workspace_id == ed.initial.workspace_id
            && d.permission == ed.initial.permission
            && d.web_search_enabled == ed.initial.web_search_enabled
            && selected == ed.initial.mcp_server_ids.clone().unwrap_or_default());
    !d.name.trim().is_empty()
        && when_is_valid(ed, &d, llm, preview_error, now_ms)
        && ed.expiry(now_ms) != Expiry::Invalid
        && what_ok
        && selected.len() <= MAX_MCP_SERVERS
        && !(d.workspace_id.is_some() && !selected.is_empty())
        && (selected.is_empty() || (!st.mcp_unavailable && choices.unavailable_mcp_ids.is_empty()))
        && assistant_ok
}
