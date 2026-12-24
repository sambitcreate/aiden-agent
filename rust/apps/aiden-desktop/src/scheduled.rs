//! Scheduled-task link triggers in the desktop (`main/services/scheduled-task-triggers-main.ts`):
//! the link's signing secret in the encrypted key store, making/rotating links, reading a link's
//! state and recent calls, and starting the loopback `POST /hooks/tasks/<token>` listener
//! (`aiden_schedule::link_listener`).

use std::sync::Arc;

use aiden_core::{IdSource, RandomIds};
use aiden_feature_scheduled::host::{TaskLinkLogView, TaskLinkRevealView, TaskLinkStateView};
use aiden_schedule::link_listener::LinkListener;
use aiden_schedule::store::ScheduleStore;
use aiden_schedule::trigger::ScheduledTaskTrigger;
use aiden_schedule::trigger_book::hash_task_link_token;
use aiden_schedule::triggers_runtime::ScheduledTaskTriggers;
use aiden_secrets::provider_keys::ProviderKeyStore;

use crate::app::App;

/// Where a link task's signing secret lives; the agent and phones never see it.
pub(crate) fn link_secret_key(task_id: &str) -> String {
    format!("aiden-internal:task-hook:{task_id}")
}

/// The desktop half of `createScheduledTaskTriggers`'s link wiring.
pub(crate) struct TaskHookService {
    pub(crate) triggers: Arc<ScheduledTaskTriggers>,
    pub(crate) key_store: Arc<ProviderKeyStore>,
    pub(crate) store: Arc<ScheduleStore>,
    pub(crate) listener: LinkListener,
}

fn random_token() -> String {
    let ids = RandomIds;
    format!("{}{}", ids.uuid().replace('-', ""), ids.uuid().replace('-', ""))
}

impl TaskHookService {
    /// `rotateTaskTriggerLink`: a new link replaces the old one at once; a signed link also gets
    /// a new signing secret.
    pub(crate) async fn rotate(&self, task_id: &str) -> Result<TaskLinkRevealView, String> {
        let task = self.store.get(task_id).await;
        let Some(task) = task else { return Err("This task doesn't run from a link.".to_owned()) };
        if !matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. })) || task.bot_id.is_some() {
            return Err("This task doesn't run from a link.".to_owned());
        }
        let token = random_token();
        let mut secret = None;
        if let Some(ScheduledTaskTrigger::Webhook { signature_header: Some(_), .. }) = &task.trigger {
            let generated = random_token();
            self.key_store
                .set_internal_key(&link_secret_key(task_id), &generated, 128)
                .map_err(|error| error.to_string())?;
            secret = Some(generated);
        } else {
            self.key_store.delete_key(&link_secret_key(task_id)).map_err(|error| error.to_string())?;
        }
        if !self.triggers.store().set_token_hash(task_id, Some(hash_task_link_token(&token))).await {
            return Err("This task doesn't run from a link.".to_owned());
        }
        Ok(TaskLinkRevealView { url: format!("{}/hooks/tasks/{token}", self.listener.base()), secret })
    }

    /// `taskTriggerLinkState`: whether a link task has a link, whether it needs a new one, and
    /// its recent calls (never the link).
    pub(crate) async fn link_state(&self, task_id: &str) -> TaskLinkStateView {
        let Some(state) = self.triggers.store().link_state(task_id).await else {
            return TaskLinkStateView::default();
        };
        TaskLinkStateView {
            has_link: state.has_link,
            needs_new_link: state.needs_new_link,
            listener_on: true,
            log: state
                .log
                .into_iter()
                .map(|entry| TaskLinkLogView {
                    at: i64::try_from(entry.at).unwrap_or(0),
                    outcome: entry.outcome,
                    preview: entry.preview,
                    repeats: entry.repeats,
                })
                .collect(),
        }
    }
}

/// Starts the profile's loopback webhook listener (`POST /hooks/tasks/<token>`) on the port its
/// links already name.
pub(crate) fn start_hook_service(
    handle: &tokio::runtime::Handle,
    state_dir: &std::path::Path,
    triggers: Arc<ScheduledTaskTriggers>,
    key_store: Arc<ProviderKeyStore>,
    store: Arc<ScheduleStore>,
) -> Option<Arc<TaskHookService>> {
    let opened = crate::schedule_runtime::block_on(handle, LinkListener::open(state_dir, Arc::clone(&triggers)));
    match opened {
        Ok(listener) => Some(Arc::new(TaskHookService { triggers, key_store, store, listener })),
        Err(error) => {
            eprintln!("schedule: task links can't be called: {error}");
            None
        }
    }
}

/// `rotateTaskTriggerLink`: returns the new link (and signing secret) once.
pub(crate) fn rotate_task_trigger_link(app: &mut App, task_id: &str) -> Result<TaskLinkRevealView, String> {
    let Some(hooks) = app.scheduled.runtime.hooks.clone() else {
        return Err("Turn on Aiden On The Go in Settings to give this task a link.".to_owned());
    };
    let Some(handle) = app.scheduled.runtime.scheduler.as_ref().map(|scheduler| scheduler.handle.clone()) else {
        return Err("Aiden is still starting. Try again in a moment.".to_owned());
    };
    let store = Arc::clone(&app.scheduled.schedule_store);
    let Some(task) = crate::schedule_runtime::block_on(&handle, store.get(task_id)) else {
        return Err("This task doesn't run from a link.".to_owned());
    };
    if !matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. })) || task.bot_id.is_some() {
        return Err("This task doesn't run from a link.".to_owned());
    }
    let reveal = crate::schedule_runtime::block_on(&handle, hooks.rotate(task_id))?;
    crate::scheduled_ext::view::refresh_tasks(app);
    Ok(reveal)
}

/// `taskTriggerLinkState`: whether a link task has a link, whether it needs one, and its calls.
pub(crate) fn task_trigger_link_state(app: &mut App, task_id: &str) -> Result<TaskLinkStateView, String> {
    let Some(hooks) = app.scheduled.runtime.hooks.clone() else {
        return Ok(TaskLinkStateView::default());
    };
    let Some(handle) = app.scheduled.runtime.scheduler.as_ref().map(|scheduler| scheduler.handle.clone()) else {
        return Err("Aiden is still starting. Try again in a moment.".to_owned());
    };
    Ok(crate::schedule_runtime::block_on(&handle, hooks.link_state(task_id)))
}

/// Deletes a removed task's link secret (`rearmScheduledTaskTriggers({removed:true})`).
pub(crate) fn forget_task_link_secret(app: &App, task_id: &str) {
    drop(app.services.provider_services.key_store.delete_key(&link_secret_key(task_id)));
}
