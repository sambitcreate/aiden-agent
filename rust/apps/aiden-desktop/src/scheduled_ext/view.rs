//! What the Scheduled view shows from the running scheduler and the Bots, and the work it starts
//! that must not hold up the window: dry runs, an MCP server's events, and Bot routines
//! (`renderer/main/scheduled-tasks-view.tsx`, `useAllBotRoutines`).

use std::future::Future;
use std::sync::Arc;

use aiden_feature_scheduled::editor::{CodemodeTarget, ConnectorSourceChoice, ConnectorSourceList, EditorAction};
use aiden_feature_scheduled::host::{ScheduledBotRoutineItem, ScheduledViewHost as _};
use aiden_schedule::application::AppTestCodemodeInput;
use aiden_schedule::types::{ScheduledRun, ScheduledRunResult, ScheduledTask};
use aiden_ui::toast::ToastKind;
use tokio::task::AbortHandle;

use crate::app::App;
use crate::schedule_runtime::{ScheduleUiEvent, SchedulerHandle, send};

const STARTING: &str = "Aiden is still starting. Try again in a moment.";

/// Re-reads the task list into the Scheduled view and Settings → Scheduled tasks. A Bot's routines
/// are listed apart: they are the Bot's, and the task actions refuse them.
pub(crate) fn refresh_tasks(app: &mut App) {
    let store = Arc::clone(&app.scheduled.schedule_store);
    let (routines, tasks): (Vec<_>, Vec<_>) =
        app.scheduled.run_async(store.list()).into_iter().partition(|task| task.bot_id.is_some());
    app.scheduled.view_state.bot_routines = bot_routine_items(app, &routines);
    app.scheduled.view_state.tasks.clone_from(&tasks);
    app.scheduled.settings_state.tasks = tasks;
}

/// `useAllBotRoutines`: every Bot's routines, Bot by Bot; none where Bots are off.
fn bot_routine_items(app: &App, routines: &[ScheduledTask]) -> Vec<ScheduledBotRoutineItem> {
    let Some(host) = app.scheduled.bot_routines.as_ref().filter(|_| !routines.is_empty()) else { return Vec::new() };
    let bots = app.services.bots.list_bots().unwrap_or_default();
    let with_routines =
        bots.into_iter().filter(|bot| routines.iter().any(|task| task.bot_id.as_ref() == Some(&bot.id)));
    let mut items = Vec::new();
    for bot in with_routines {
        items.extend(host.routines().list(&bot.id).into_iter().map(|routine| ScheduledBotRoutineItem {
            bot_id: bot.id.clone(),
            bot_name: bot.name.clone(),
            routine_id: routine.id,
            name: routine.name,
            label: routine.label,
            enabled: routine.enabled,
            updated_at: routine.updated_at,
        }));
    }
    items
}

/// A **Run now** the window started and has not heard the end of.
pub(crate) struct StartedRun {
    run_id: String,
    task_id: String,
    name: String,
}

/// `runNow`: one at a time, and the task stays busy until its run ends.
pub(crate) fn run_now(app: &mut App, task_id: String, updated_at: Option<i64>) {
    if app.scheduled.view_state.busy_task_id.is_some() {
        return;
    }
    match crate::scheduled_handlers::schedule_run_now(app, &task_id, updated_at) {
        Ok(run) => {
            let tasks = &app.scheduled.view_state.tasks;
            let name = tasks.iter().find(|task| task.id == task_id).map(|task| task.name.clone()).unwrap_or_default();
            app.scheduled.view_state.busy_task_id = Some(task_id.clone());
            app.scheduled.runtime.started_runs.push(StartedRun { run_id: run.id, task_id, name });
            refresh_tasks(app);
        }
        Err(error) => app.toast_error_now(&error, None),
    }
}

/// How a **Run now** ended (`scheduled-tasks-view.tsx` `runNow`). Another device's run only says so
/// here when it could not start.
pub(crate) fn run_now_ended(app: &mut App, run_id: &str, result: Result<ScheduledRun, String>) {
    let started = &mut app.scheduled.runtime.started_runs;
    let Some(StartedRun { task_id, name, .. }) =
        started.iter().position(|run| run.run_id == run_id).map(|index| started.remove(index))
    else {
        if let Err(message) = result {
            app.toast_error_now(&message, None);
        }
        return;
    };
    if app.scheduled.view_state.busy_task_id.as_ref() == Some(&task_id) {
        app.scheduled.view_state.busy_task_id = None;
    }
    refresh_tasks(app);
    match result {
        Ok(run) => match run.result {
            ScheduledRunResult::Success => app.toast_now(ToastKind::Success, &format!("{name} finished."), None),
            ScheduledRunResult::Silent => {
                app.toast_now(ToastKind::Info, &format!("{name} finished with no output."), None);
            }
            ScheduledRunResult::Skipped if !run.output.is_empty() => app.toast_now(ToastKind::Info, &run.output, None),
            ScheduledRunResult::Skipped => app.toast_now(ToastKind::Info, &format!("{name} was skipped."), None),
            ScheduledRunResult::Error | ScheduledRunResult::Blocked => {
                app.toast_error_now(&run.error.unwrap_or_else(|| format!("{name} did not complete.")), None);
            }
        },
        Err(message) => app.toast_error_now(&message, None),
    }
}

/// `scheduleApi.scripts(workspaceId)`: the scripts the open editor's task may run; none for a
/// workspace that gives Aiden no access to its files.
pub(crate) fn load_editor_scripts(app: &mut App) {
    let Some(workspace_id) = app.scheduled.view_state.editor.as_ref().map(|ed| ed.draft.workspace_id.clone()) else {
        return;
    };
    let asked = workspace_id.clone();
    in_background(
        app,
        |scheduler| async move { scheduler.app.scripts(asked.as_deref()).await },
        move |app, scripts| {
            // The editor may have closed or moved to another workspace since.
            if let Some(ed) =
                app.scheduled.view_state.editor.as_mut().filter(|ed| ed.draft.workspace_id == workspace_id)
            {
                ed.scripts = scripts.unwrap_or_default();
            }
        },
    );
}

/// Runs `work` off the UI thread and hands its answer to `land` on it.
fn in_background<T: Send + 'static, F: Future<Output = Result<T, String>> + Send + 'static>(
    app: &mut App,
    work: impl FnOnce(Arc<SchedulerHandle>) -> F,
    land: impl FnOnce(&mut App, Result<T, String>) + Send + 'static,
) -> Option<AbortHandle> {
    let Some(scheduler) = app.scheduled.runtime.scheduler.clone() else {
        land(app, Err(STARTING.to_owned()));
        return None;
    };
    let (ui, handle) = (scheduler.ui.clone(), scheduler.handle.clone());
    let work = work(scheduler);
    let work = handle.spawn(async move {
        let answer = work.await;
        send(&ui, ScheduleUiEvent::View(Box::new(move |app| land(app, answer))));
    });
    Some(work.abort_handle())
}

/// **Test check** (`schedule:testCodemode`): a dry run with the draft's own folder or connectors.
pub(crate) fn start_codemode_test(app: &mut App, target: CodemodeTarget, run: u64, input: AppTestCodemodeInput) {
    in_background(
        app,
        |scheduler| async move { scheduler.app.test_codemode(input).await },
        move |app, result| {
            app.scheduled_editor_action(EditorAction::CodemodeTested { target, run, result: Box::new(result) })
        },
    );
}

/// **Find sources** (`schedule:trigger-connector:find-sources`) over the connections that are open
/// already (`findTaskConnectorSources`). Each Mail connector answers in its own time.
pub(crate) fn start_find_sources(app: &mut App, run: u64) {
    app.scheduled.finding_sources = in_background(
        app,
        |scheduler| async move { Ok(scheduler.connectors.find_sources().await) },
        move |app, found| {
            let result = found.map(|list| ConnectorSourceList {
                choices: list
                    .choices
                    .into_iter()
                    .map(|choice| ConnectorSourceChoice {
                        id: choice.id,
                        template_id: choice.template_id,
                        provider_label: choice.provider_label,
                        account_label: choice.account_label,
                        resource_label: choice.resource_label,
                        available: choice.available,
                    })
                    .collect(),
                unavailable_reasons: list.unavailable_reasons,
            });
            app.scheduled_editor_action(EditorAction::SourcesFound { run, result });
        },
    );
}

pub(crate) fn stop_find_sources(app: &mut App) {
    if let Some(finding) = app.scheduled.finding_sources.take() {
        finding.abort();
    }
}

/// **Load events** (`schedule:mcpEvents`): what an already-connected server can push.
pub(crate) fn start_mcp_events(app: &mut App, run: u64, server_id: String) {
    in_background(
        app,
        |scheduler| async move { scheduler.app.list_mcp_events(&server_id).await },
        move |app, result| app.scheduled_editor_action(EditorAction::McpEventsLoaded { run, result }),
    );
}

/// **Run now** on a Bot routine, on the revision the view shows.
pub(crate) fn run_bot_routine(app: &mut App, routine: &ScheduledBotRoutineItem) {
    let bots = Arc::clone(&app.services.bots);
    let (bot_id, id, updated_at) = (routine.bot_id.clone(), routine.routine_id.clone(), routine.updated_at);
    let started = format!("Started {}", routine.name);
    app.scheduled.view_state.busy_routine_id = Some(routine.routine_id.clone());
    in_background(
        app,
        |_| async move { bots.run_routine(&bot_id, &id, Some(updated_at)).await },
        move |app, result| {
            app.scheduled.view_state.busy_routine_id = None;
            match result {
                Ok(_) => app.toast_now(ToastKind::Success, &started, None),
                Err(error) => app.toast_error_now(&error, None),
            }
            refresh_tasks(app);
        },
    );
}

/// The Pause/Resume switch on a Bot routine.
pub(crate) fn toggle_bot_routine(app: &mut App, routine: &ScheduledBotRoutineItem, enabled: bool) {
    let bots = Arc::clone(&app.services.bots);
    let (bot_id, id, updated_at) = (routine.bot_id.clone(), routine.routine_id.clone(), routine.updated_at);
    app.scheduled.view_state.busy_routine_id = Some(routine.routine_id.clone());
    in_background(
        app,
        |_| async move { bots.set_routine_enabled(&bot_id, id, updated_at, enabled).await },
        |app, result| {
            app.scheduled.view_state.busy_routine_id = None;
            if let Err(error) = result {
                app.toast_error_now(&error, None);
            }
            refresh_tasks(app);
        },
    );
}
