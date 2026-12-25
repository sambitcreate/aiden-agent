//! [`SubagentLspPrepass`] over the workspace's language server, for one helper's run.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_subagents::child_runtime::{SubagentLspBlockers, SubagentLspPrepass};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use super::lsp_prepass_core::{LSP_PREPASS_TIMEOUT_MS, MAX_LSP_FILES, canonical_lsp_relative_path};
use super::lsp_prepass_io::{
    LspBaselineSnapshot, RunWorkspaceLspPrepassInput, run_workspace_lsp_prepass, snapshot_workspace_lsp_baseline_file,
};

/// The files one helper edits, as they were before its first edit of each.
pub struct WorkspaceLspPrepass {
    root: PathBuf,
    baselines: Mutex<HashMap<String, LspBaselineSnapshot>>,
}

impl WorkspaceLspPrepass {
    /// `root` is the folder the helper works in: its own worktree when it has one.
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root, baselines: Mutex::default() }
    }

    fn baselines(&self) -> MutexGuard<'_, HashMap<String, LspBaselineSnapshot>> {
        self.baselines.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl SubagentLspPrepass for WorkspaceLspPrepass {
    fn snapshot_before_edit<'a>(&'a self, path: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let Some(file) = canonical_lsp_relative_path(path) else { return false };
            {
                let baselines = self.baselines();
                if baselines.contains_key(&file) || baselines.len() >= MAX_LSP_FILES * 2 {
                    return false;
                }
            }
            let (root, read) = (self.root.clone(), file.clone());
            let snapshot =
                tokio::task::spawn_blocking(move || snapshot_workspace_lsp_baseline_file(&root, &read)).await;
            self.baselines().insert(file, snapshot.unwrap_or(LspBaselineSnapshot::Unavailable));
            true
        })
    }

    fn forget_snapshot(&self, path: &str) {
        if let Some(file) = canonical_lsp_relative_path(path) {
            self.baselines().remove(&file);
        }
    }

    fn check<'a>(
        &'a self,
        changed_files: Vec<String>,
        signal: CancellationToken,
        budget: Duration,
    ) -> BoxFuture<'a, Option<SubagentLspBlockers>> {
        Box::pin(async move {
            let mut files: Vec<String> = Vec::new();
            for file in changed_files.iter().filter_map(|path| canonical_lsp_relative_path(path)) {
                if files.len() < MAX_LSP_FILES && !files.contains(&file) {
                    files.push(file);
                }
            }
            if files.is_empty() {
                return None;
            }
            let baseline_snapshots = self.baselines().clone();
            let budget = u64::try_from(budget.as_millis()).unwrap_or(u64::MAX);
            let found = run_workspace_lsp_prepass(RunWorkspaceLspPrepassInput {
                workspace_root: self.root.clone(),
                changed_files: files,
                baseline_snapshots,
                signal: Some(signal),
                timeout_ms: Some(budget.min(LSP_PREPASS_TIMEOUT_MS)),
                settle_ms: None,
                enabled: true,
                standard_path_dirs: None,
            })
            .await;
            (found.available && !found.blockers.is_empty()).then(|| SubagentLspBlockers {
                count: u32::try_from(found.blockers.len()).unwrap_or(u32::MAX),
                lines: found.blocker_lines,
            })
        })
    }
}
