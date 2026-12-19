//! `main/services/workspace-files-touched.ts`: tells every window that an agent tool may have
//! changed files in a workspace folder, whichever window, phone or routine started the turn. Without
//! it the Files panel, the Changes card and the skills menu wait for the turn to end.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Tools that can write to the chat's workspace folder.
pub const FILE_TOUCHING_TOOL_NAMES: [&str; 5] = ["write_file", "edit_file", "run_command", "codemode", "subagent"];

/// Agent tools can run back to back; one notice per workspace per window of this length.
pub const WORKSPACE_FILES_TOUCHED_DELAY: Duration = Duration::from_millis(750);

type WorkspaceListener = Box<dyn Fn(&str) + Send + Sync>;
type Schedule = Box<dyn Fn(Duration, Box<dyn FnOnce() + Send>) + Send + Sync>;

/// `createWorkspaceFilesTouchedNotifier(options)`.
#[derive(Clone)]
pub struct WorkspaceFilesTouched {
    inner: Arc<Inner>,
}

struct Inner {
    invalidate: WorkspaceListener,
    broadcast: WorkspaceListener,
    schedule: Schedule,
    pending: Mutex<HashSet<String>>,
}

impl std::fmt::Debug for WorkspaceFilesTouched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceFilesTouched").finish_non_exhaustive()
    }
}

impl WorkspaceFilesTouched {
    /// `invalidate` drops caches of the folder (the skill registry) before `broadcast` makes the
    /// windows read it again; `schedule` runs a callback after a delay.
    pub fn new(
        invalidate: impl Fn(&str) + Send + Sync + 'static,
        broadcast: impl Fn(&str) + Send + Sync + 'static,
        schedule: impl Fn(Duration, Box<dyn FnOnce() + Send>) + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                invalidate: Box::new(invalidate),
                broadcast: Box::new(broadcast),
                schedule: Box::new(schedule),
                pending: Mutex::default(),
            }),
        }
    }

    /// A tool finished in a chat of `workspace_id`.
    pub fn notify(&self, workspace_id: Option<&str>, tool_name: &str) {
        let Some(workspace_id) = workspace_id.filter(|_| FILE_TOUCHING_TOOL_NAMES.contains(&tool_name)) else {
            return;
        };
        let pending = || self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if !pending().insert(workspace_id.to_owned()) {
            return;
        }
        let (inner, workspace_id) = (Arc::clone(&self.inner), workspace_id.to_owned());
        (self.inner.schedule)(
            WORKSPACE_FILES_TOUCHED_DELAY,
            Box::new(move || {
                inner.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(&workspace_id);
                (inner.invalidate)(&workspace_id);
                (inner.broadcast)(&workspace_id);
            }),
        );
    }
}
