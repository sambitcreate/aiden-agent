//! Changing a workspace's record (`workspacesApi.update`). A change of its access or memory first
//! stops the replies, checks, background jobs, terminals and scheduled work there, which can take
//! ten seconds: that happens away from the window's thread, which draws it as under way.

use std::sync::Arc;

use aiden_chat_orchestration::service::WorkspaceRefusalProbe;
use aiden_json::{Object, Value};
use aiden_skills::workspace_gate::{WORKSPACE_CHANGING, WorkspaceMutationGate};

use crate::app::App;

/// A change of a workspace's access or memory that is under way.
#[derive(Clone, Debug)]
pub(crate) struct WorkspaceChange {
    chosen: Object,
    pub permission_before: String,
}

/// Why no reply may start in a workspace now (`llm-client.ts`, `startInitialization`): the change
/// under way has stopped the replies there, and one that came after them would keep the old access.
pub(crate) fn refuses_while_changing(gate: &Arc<WorkspaceMutationGate>) -> WorkspaceRefusalProbe {
    let gate = Arc::clone(gate);
    Arc::new(move |workspace_id| gate.is_changing(Some(workspace_id)).then(|| WORKSPACE_CHANGING.to_owned()))
}

impl App {
    /// `workspacesApi.update(id, patch)` on the calling thread, for a change that stops nothing.
    pub(crate) fn update_workspace(&mut self, workspace_id: &str, patch: &Value) -> Result<Object, String> {
        let saved = self.workspace_changes.service.update(workspace_id, patch, Default::default());
        self.reload_workspaces();
        self.sync();
        saved
    }

    /// `workspacesApi.update(id, patch)` for any change; `done` runs once it is saved or refused.
    /// Nothing happens while another change of that workspace's access or memory is under way.
    pub(crate) fn change_workspace(
        &mut self,
        workspace_id: &str,
        patch: Value,
        done: impl FnOnce(&mut App, Result<(), String>) + Send + 'static,
    ) {
        if self.workspace_is_changing(workspace_id) {
            return;
        }
        let service = Arc::clone(&self.workspace_changes.service);
        if !service.stops_work(workspace_id, &patch).unwrap_or(false) {
            let saved = self.update_workspace(workspace_id, &patch).map(drop);
            done(self, saved);
            return;
        }
        let id = workspace_id.to_owned();
        let landed = move |app: &mut App, saved: Result<(), String>| {
            app.environment_ui.workspaces_changing.remove(&id);
            app.reload_workspaces();
            if let Some(skills) = &app.services.skills {
                skills.invalidate(Some(&id));
            }
            done(app, saved);
            app.sync();
        };
        let change = WorkspaceChange {
            chosen: patch.as_object().cloned().unwrap_or_default(),
            permission_before: self.workspace_permission_for(workspace_id),
        };
        self.environment_ui.workspaces_changing.insert(workspace_id.to_owned(), change);
        let id = workspace_id.to_owned();
        if let Err(error) = self.run_apart(move || service.update(&id, &patch, Default::default()).map(drop), landed) {
            self.environment_ui.workspaces_changing.remove(workspace_id);
            self.toast_error_now(&error, None);
        }
        self.sync();
    }

    /// A change of this workspace's access or memory is under way.
    pub(crate) fn workspace_is_changing(&self, workspace_id: &str) -> bool {
        self.environment_ui.workspaces_changing.contains_key(workspace_id)
    }

    /// What was chosen for `key` in the change under way, shown before it is saved.
    pub(crate) fn chosen_for_workspace(&self, workspace_id: &str, key: &str) -> Option<&Value> {
        self.environment_ui.workspaces_changing.get(workspace_id)?.chosen.get(key)
    }

    /// Changes a workspace's folder access through `workspaceApplicationService.update`: replies,
    /// checks, background jobs, terminals and pages there stop first, and once the change is saved
    /// its chats' pull request follows end, their active goals pause, and its scheduled tasks come
    /// back unless it lost access.
    pub fn set_workspace_permission(&mut self, workspace_id: &str, permission: &str) {
        let changes = self.workspace_permission_for(workspace_id) != permission;
        if changes {
            self.close_workspace_panes(workspace_id);
        }
        let id = workspace_id.to_owned();
        let patch = aiden_json::json!({ "permission": permission });
        self.change_workspace(workspace_id, patch.clone(), move |s, saved| {
            if changes && saved.is_ok() {
                s.end_follows_of(&id);
            }
            s.workspace_save_landed(&id, patch, "Couldn't change access.", saved);
        });
    }

    fn end_follows_of(&mut self, workspace_id: &str) {
        let now = self.now();
        for follow in self.goals.pr_follows.iter_mut().filter(|follow| follow.state == "following") {
            let chat = self.services.chats.get_meta(&follow.chat_id).ok().flatten();
            if chat.as_ref().and_then(|chat| chat.get("workspaceId")).and_then(Value::as_str) == Some(workspace_id) {
                follow.state = "ended".to_owned();
                follow.ended_reason = Some("access-changed".to_owned());
                follow.ended_at = Some(now);
            }
        }
    }
}
