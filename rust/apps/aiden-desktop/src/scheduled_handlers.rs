//! TS `main/handlers/scheduled-tasks.ts`: the `schedule:*` handlers the Scheduled view and its
//! editor call, over the shared [`ScheduledTaskApplicationService`].
//!
//! Every save is parsed through [`aiden_schedule::parse::parse_scheduled_task_input`], exactly as
//! the renderer's `schedule:save` payload is; every lifecycle call checks the exact task revision
//! the caller saw (`updatedAt`) before it commits, as TS `revisionFor` does.

use aiden_schedule::application::ScheduledTaskApplicationService;
use aiden_schedule::remote_schedules::{PreparedScriptSelection, scheduled_task_revision};
use aiden_schedule::types::{ScheduledRun, ScheduledTask};
use serde_json::Value;

use crate::app::App;
use crate::schedule_runtime::SchedulerHandle;

const STARTING: &str = "Aiden is still starting. Try again in a moment.";

fn scheduler(app: &App) -> Result<std::sync::Arc<SchedulerHandle>, String> {
    app.scheduled.runtime.scheduler.clone().ok_or_else(|| STARTING.to_owned())
}

/// Runs an application-service call off the UI thread.
fn with_service<T, F, Fut>(app: &App, op: F) -> Result<T, String>
where
    T: Send,
    F: FnOnce(std::sync::Arc<SchedulerHandle>) -> Fut,
    Fut: std::future::Future<Output = Result<T, String>> + Send,
{
    let scheduler = scheduler(app)?;
    let handle = scheduler.handle.clone();
    let fut = op(std::sync::Arc::clone(&scheduler));
    crate::schedule_runtime::block_on(&handle, fut)
}

/// TS `requiredUpdatedAt`: an exact task revision is required for every lifecycle call.
fn required_updated_at(updated_at: Option<i64>) -> Result<i64, String> {
    match updated_at {
        Some(value) if value >= 0 => Ok(value),
        _ => Err("Expected an exact task revision for \"updatedAt\".".to_owned()),
    }
}

/// TS `revisionFor`: the caller's revision must still be the task's.
async fn revision_for(service: &ScheduledTaskApplicationService, id: &str, updated_at: i64) -> Result<String, String> {
    let task = service.get(id).await?;
    if task.updated_at != updated_at {
        return Err("This automation changed. Refresh it before trying again.".to_owned());
    }
    Ok(scheduled_task_revision(&task))
}

async fn id_with_revision(
    service: &ScheduledTaskApplicationService,
    id: &str,
    updated_at: Option<i64>,
) -> Result<String, String> {
    let updated_at = required_updated_at(updated_at)?;
    revision_for(service, id, updated_at).await
}

/// `schedule:save`: parse the renderer payload, then save on the caller's exact revision. A
/// connected-app task swaps its Find sources choice for the exact source and binds it after the
/// save (`main/handlers/scheduled-tasks.ts` → `saveConnectorTask`).
pub(crate) fn schedule_save(app: &App, payload: &Value, updated_at: Option<i64>) -> Result<ScheduledTask, String> {
    let mut input = aiden_schedule::parse::parse_scheduled_task_input(payload)?;
    let selection = input.script_selection.take();
    if matches!(input.trigger, Some(Some(aiden_schedule::trigger::ScheduledTaskTrigger::Connector { .. }))) {
        return with_service(app, move |scheduler| async move {
            let revision = match input.id.as_deref() {
                Some(id) => Some(id_with_revision(&scheduler.app, id, updated_at).await?),
                None => None,
            };
            let existing = match input.id.as_deref() {
                Some(id) => scheduler.app.get(id).await.ok().and_then(|task| task.trigger),
                None => None,
            };
            let Some(Some(trigger)) = input.trigger.clone() else {
                return Err("Choose this task's source with Find sources.".to_owned());
            };
            let host = DesktopConnectorSaveHost {
                scheduler: std::sync::Arc::clone(&scheduler),
                input: input.clone(),
                selection: selection.clone(),
                revision,
            };
            aiden_schedule::connector_trigger::save_connector_task(&trigger, existing.as_ref(), &host).await
        });
    }
    with_service(app, move |scheduler| async move {
        let revision = match input.id.as_deref() {
            Some(id) => Some(id_with_revision(&scheduler.app, id, updated_at).await?),
            None => None,
        };
        scheduler.app.save(input, selection.as_deref(), revision.as_deref()).await
    })
}

/// `saveConnectorTask`'s steps over the window's application service and triggers.
struct DesktopConnectorSaveHost {
    scheduler: std::sync::Arc<SchedulerHandle>,
    input: aiden_schedule::types::ScheduledTaskInput,
    selection: Option<String>,
    revision: Option<String>,
}

#[async_trait::async_trait]
impl aiden_schedule::connector_trigger::ConnectorSaveHost for DesktopConnectorSaveHost {
    fn take_choice(
        &self,
        trigger: &aiden_schedule::trigger::ScheduledTaskTrigger,
    ) -> Result<
        (aiden_schedule::trigger::ScheduledTaskTrigger, aiden_schedule::connector_trigger::TaskConnectorSource),
        aiden_schedule::connector_trigger::TaskConnectorChoiceError,
    > {
        self.scheduler.connectors.take_choice(trigger)
    }

    fn forget_choice(&self, choice_id: &str) {
        self.scheduler.connectors.forget_choice(choice_id);
    }

    async fn save(&self, trigger: aiden_schedule::trigger::ScheduledTaskTrigger) -> Result<ScheduledTask, String> {
        let mut input = self.input.clone();
        input.trigger = Some(Some(trigger));
        self.scheduler.app.save(input, self.selection.as_deref(), self.revision.as_deref()).await
    }

    async fn bind(
        &self,
        task_id: &str,
        source: aiden_schedule::connector_trigger::TaskConnectorSource,
    ) -> Result<(), String> {
        if !self.scheduler.triggers.bind_connector_source(task_id, source).await {
            return Err("This task doesn't run from a connected app.".to_owned());
        }
        // TS `rearm`: the bound source's first check is due right away.
        self.scheduler.trigger_rearm.notify_waiters();
        if let Ok(task) = self.scheduler.app.get(task_id).await
            && task.last_error.as_deref() == Some(aiden_schedule::trigger::TASK_CONNECTOR_NEEDS_SOURCE)
        {
            let patch = aiden_schedule::store::RuntimePatch { last_error: Some(None), ..Default::default() };
            drop(self.scheduler.store.update_runtime(task_id, patch).await);
        }
        Ok(())
    }

    async fn needs_source(&self, task_id: &str) -> Result<(), String> {
        let patch = aiden_schedule::store::RuntimePatch {
            last_error: Some(Some(aiden_schedule::trigger::TASK_CONNECTOR_NEEDS_SOURCE.to_owned())),
            ..Default::default()
        };
        self.scheduler.store.update_runtime(task_id, patch).await?;
        Ok(())
    }
}

/// `schedule:trigger-connector:find-sources`: the foreground Find sources step, through
/// connections that are already open.
pub(crate) fn schedule_find_connector_sources(
    app: &App,
) -> Result<aiden_schedule::connector_trigger::ConnectorSourceList, String> {
    let scheduler = scheduler(app)?;
    Ok(crate::schedule_runtime::block_on(&scheduler.handle, scheduler.connectors.find_sources()))
}

/// `schedule:remove`.
pub(crate) fn schedule_remove(app: &App, id: &str, updated_at: Option<i64>) -> Result<(), String> {
    let id = id.to_owned();
    let remove_id = id.clone();
    let result = with_service(app, move |scheduler| async move {
        let revision = id_with_revision(&scheduler.app, &remove_id, updated_at).await?;
        scheduler.app.remove(&remove_id, Some(&revision)).await
    });
    if result.is_ok() {
        crate::scheduled::forget_task_link_secret(app, id.as_str());
    }
    result
}

/// `schedule:pause`.
pub(crate) fn schedule_pause(app: &App, id: &str, updated_at: Option<i64>) -> Result<ScheduledTask, String> {
    let id = id.to_owned();
    with_service(app, move |scheduler| async move {
        let revision = id_with_revision(&scheduler.app, &id, updated_at).await?;
        scheduler.app.pause(&id, Some(&revision)).await
    })
}

/// `schedule:resume`: a task turned back on starts a new failure streak.
pub(crate) fn schedule_resume(app: &App, id: &str, updated_at: Option<i64>) -> Result<ScheduledTask, String> {
    let id = id.to_owned();
    with_service(app, move |scheduler| async move {
        let revision = id_with_revision(&scheduler.app, &id, updated_at).await?;
        let resumed = scheduler.app.resume(&id, Some(&revision)).await?;
        scheduler.core.mark_streak_start(&id).await;
        Ok(resumed)
    })
}

/// `schedule:runNow`: the run is admitted now and answers at once; the run lands in its chat.
pub(crate) fn schedule_run_now(app: &App, id: &str, updated_at: Option<i64>) -> Result<(), String> {
    let id = id.to_owned();
    with_service(app, move |scheduler| async move {
        let revision = id_with_revision(&scheduler.app, &id, updated_at).await?;
        scheduler.app.run_now(&id, None, Some(&revision)).await.map(|_: ScheduledRun| ())
    })
}

/// `schedule:use-own-chat`: later runs post into the task's own chat.
pub(crate) fn schedule_use_own_chat(app: &App, id: &str, updated_at: Option<i64>) -> Result<ScheduledTask, String> {
    let id = id.to_owned();
    with_service(app, move |scheduler| async move {
        let revision = id_with_revision(&scheduler.app, &id, updated_at).await?;
        scheduler.app.use_own_chat(&id, Some(&revision)).await
    })
}

/// `schedule:prepareScript`: bind the reviewed file; the receipt rides on the next save.
pub(crate) fn schedule_prepare_script(
    app: &App,
    script: &str,
    workspace_id: Option<&str>,
) -> Result<PreparedScriptSelection, String> {
    let script = script.to_owned();
    let workspace_id = workspace_id.map(str::to_owned);
    with_service(
        app,
        move |scheduler| async move { scheduler.app.prepare_script(&script, workspace_id.as_deref()).await },
    )
}

/// `schedule:scripts`: the inventory a task in `workspace_id` may run.
pub(crate) fn schedule_scripts(app: &App, workspace_id: Option<&str>) -> Result<Vec<String>, String> {
    let workspace_id = workspace_id.map(str::to_owned);
    with_service(app, move |scheduler| async move { scheduler.app.scripts(workspace_id.as_deref()).await })
}

/// `schedule:testCodemode`: a dry run with the draft's own folder or connectors.
pub(crate) fn schedule_test_codemode(
    app: &App,
    input: aiden_schedule::application::AppTestCodemodeInput,
) -> Result<aiden_schedule::trigger::ScheduledTaskCodemodeTestResult, String> {
    with_service(app, move |scheduler| async move { scheduler.app.test_codemode(input).await })
}

/// `schedule:mcpEvents`: what an already-connected server can push.
pub(crate) fn schedule_mcp_events(
    app: &App,
    server_id: &str,
) -> Result<Vec<aiden_schedule::mcp_push::McpPushEventDescriptor>, String> {
    let server_id = server_id.to_owned();
    with_service(app, move |scheduler| async move { scheduler.app.list_mcp_events(&server_id).await })
}
