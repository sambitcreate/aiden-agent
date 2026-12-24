//! Editor trigger & form validity checks split out of `editor.rs`.

use aiden_schedule::trigger::{ScheduledTaskTrigger, ScheduledTaskWatchSource, parse_watch_url};
use aiden_schedule::types::{ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission};

use crate::editor::ScheduledEditorState;
use crate::host::ScheduledViewState;
use crate::task_view::{connector_trigger_ready, format_next_run, scheduled_task_mcp_server_choices};

const MAX_MCP_SERVERS: usize = 8;

/// Subtitle shown beneath the task title in `task_detail`.
pub fn task_detail_subtitle(task: &ScheduledTask, now: i64) -> String {
    if !task.enabled {
        return "Automatic runs are paused".to_owned();
    }
    match &task.trigger {
        Some(ScheduledTaskTrigger::Webhook { .. }) => "Runs when its link is called".to_owned(),
        Some(ScheduledTaskTrigger::Connector { .. }) => "Runs when a connected app has news".to_owned(),
        Some(ScheduledTaskTrigger::Watch { .. }) => "Runs when something changes".to_owned(),
        Some(ScheduledTaskTrigger::McpEvent { .. }) => "Runs on an MCP event".to_owned(),
        None => format!("Next run {}", format_next_run(task.next_run_at, now)),
    }
}

/// Whether `trigger` is valid for an Ask Aiden task.
pub fn trigger_is_valid(
    trigger: &ScheduledTaskTrigger,
    saved_trigger: Option<&ScheduledTaskTrigger>,
    llm: bool,
    permission: Option<ScheduledTaskPermission>,
) -> bool {
    llm && match trigger {
        ScheduledTaskTrigger::Webhook { .. } => true,
        ScheduledTaskTrigger::Connector { .. } => connector_trigger_ready(trigger, saved_trigger),
        ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Url { url }, .. } => {
            parse_watch_url(url).is_some()
        }
        ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { script }, .. } => {
            !script.is_empty() && permission == Some(ScheduledTaskPermission::Full)
        }
        ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, .. }, .. } => {
            !code.trim().is_empty()
        }
        ScheduledTaskTrigger::McpEvent { server_id, event, .. } => {
            !server_id.trim().is_empty() && !event.trim().is_empty()
        }
    }
}

/// The editor's validity (`valid`).
pub fn editor_valid(ed: &ScheduledEditorState, st: &ScheduledViewState, preview_error: Option<&str>) -> bool {
    let d = ed.effective();
    let selected = d.mcp_server_ids.clone().unwrap_or_default();
    let choices = scheduled_task_mcp_server_choices(&st.mcp_servers, &selected);
    let llm = d.mode != Some(ScheduledTaskMode::Script);
    let trigger = d.trigger.clone().flatten();
    let saved_trigger = ed.initial.trigger.clone().flatten();
    let when_ok = if let Some(t) = &trigger {
        trigger_is_valid(t, saved_trigger.as_ref(), llm, d.permission)
    } else if d.run_at.flatten().is_some() {
        true
    } else {
        !d.cron.trim().is_empty()
            && d.timezone.as_deref().is_some_and(|tz| !tz.trim().is_empty())
            && preview_error.is_none()
    };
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
        && when_ok
        && what_ok
        && selected.len() <= MAX_MCP_SERVERS
        && !(d.workspace_id.is_some() && !selected.is_empty())
        && (selected.is_empty() || (!st.mcp_unavailable && choices.unavailable_mcp_ids.is_empty()))
        && assistant_ok
}
