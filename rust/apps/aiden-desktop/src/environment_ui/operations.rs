//! `workspaceEnvironmentApplicationService.run`: work the window starts in a workspace counts as an
//! operation of it. Turning the workspace's access off, moving it or removing it stops that work
//! first and waits until it has ended.

use std::sync::Arc;

use aiden_chats::application::{WorkspaceOperationAdmission, WorkspaceOperationRegistry};
use aiden_skills::workspace_gate::{WORKSPACE_CHANGING, WorkspaceMutationGate};

use crate::app::App;

pub(crate) const CHANGED_BEFORE_START: &str = "The workspace changed before the operation could start.";

/// The operations of one profile's workspaces, and which workspaces are changing now.
#[derive(Clone)]
pub(crate) struct WorkspaceOperations {
    operations: Arc<WorkspaceOperationRegistry>,
    mutations: Arc<WorkspaceMutationGate>,
}

impl WorkspaceOperations {
    pub fn of(app: &App) -> Self {
        let changes = &app.workspace_changes;
        Self { operations: Arc::clone(&changes.operations), mutations: Arc::clone(&changes.mutations) }
    }

    /// Admits an operation of `workspace_id`, then reads with `resolve` what it works on: whatever
    /// changed before the admission shows there. The work lasts until the admission is dropped.
    pub fn admit<T>(
        &self,
        workspace_id: &str,
        resolve: impl FnOnce() -> Result<T, String>,
    ) -> Result<(T, WorkspaceOperationAdmission), String> {
        let changing = || self.mutations.is_changing(Some(workspace_id));
        if changing() {
            return Err(WORKSPACE_CHANGING.to_owned());
        }
        let admission = self.operations.admit(workspace_id);
        let resolved = resolve()?;
        if admission.aborted() || changing() {
            return Err(CHANGED_BEFORE_START.to_owned());
        }
        Ok((resolved, admission))
    }
}
