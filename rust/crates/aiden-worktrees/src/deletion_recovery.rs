//! Crash-left managed-worktree deletion recovery
//! (`main/services/managed-worktree-deletion-recovery.ts`).
//!
//! Finish journaled deletions before scheduled work starts. Every journaled workspace is blocked
//! first and remains blocked on any recovery error. Orphan finalization receives a fresh
//! post-recovery snapshot of persisted ownership tokens, so a failed metadata removal cannot lose
//! the journal required to block and retry that workspace on the next startup.

use std::collections::BTreeSet;

/// A workspace with an optional managed-worktree record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryWorkspace {
    /// The workspace id.
    pub id: String,
    /// `Some` for every managed worktree (TS `workspace.managedWorktree` is present), carrying its
    /// ownership token — empty for a legacy record without one; `None` for an ordinary workspace.
    pub ownership_token: Option<String>,
}

/// The steps recovery needs.
pub trait ManagedWorktreeDeletionRecovery {
    /// Every persisted workspace.
    fn list_workspaces(&mut self) -> Result<Vec<RecoveryWorkspace>, String>;
    /// Whether the workspace's deletion journal is pending.
    fn deletion_pending(&mut self, workspace: &RecoveryWorkspace) -> Result<bool, String>;
    /// Block the workspace's scheduled work.
    fn block_workspace(&mut self, workspace_id: &str) -> Result<(), String>;
    /// Finish the worktree deletion.
    fn delete_worktree(&mut self, workspace: &RecoveryWorkspace) -> Result<(), String>;
    /// Remove the persisted workspace record.
    fn remove_workspace_record(&mut self, workspace_id: &str) -> Result<(), String>;
    /// Finalize the deletion journal.
    fn finalize_deletion(&mut self, workspace: &RecoveryWorkspace) -> Result<(), String>;
    /// Finalize deletions whose workspace record no longer exists.
    fn finalize_orphaned_deletions(&mut self, referenced_ownership_tokens: &BTreeSet<String>) -> Result<(), String>;
    /// Report a recovery error for one workspace.
    fn on_error(&mut self, workspace_id: &str, error: &str);
}

/// `reconcilePendingManagedWorktreeDeletions(dependencies)`.
pub fn reconcile_pending_managed_worktree_deletions<D: ManagedWorktreeDeletionRecovery>(
    dependencies: &mut D,
) -> Result<(), String> {
    let workspaces = dependencies.list_workspaces()?;
    for workspace in workspaces {
        if workspace.ownership_token.is_none() {
            continue;
        }
        let pending = match dependencies.deletion_pending(&workspace) {
            Ok(pending) => pending,
            Err(error) => {
                // Blocking is best effort here; the journal error is what gets reported.
                dependencies.block_workspace(&workspace.id).ok();
                dependencies.on_error(&workspace.id, &error);
                continue;
            }
        };
        if !pending {
            continue;
        }
        let outcome = (|| -> Result<(), String> {
            dependencies.block_workspace(&workspace.id)?;
            dependencies.delete_worktree(&workspace)?;
            dependencies.remove_workspace_record(&workspace.id)?;
            dependencies.finalize_deletion(&workspace)
        })();
        if let Err(error) = outcome {
            dependencies.on_error(&workspace.id, &error);
        }
    }

    let referenced: BTreeSet<String> = dependencies
        .list_workspaces()?
        .into_iter()
        .filter_map(|workspace| workspace.ownership_token)
        .filter(|token| !token.is_empty())
        .collect();
    dependencies.finalize_orphaned_deletions(&referenced)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[derive(Default)]
    struct Fake {
        workspaces: Vec<RecoveryWorkspace>,
        pending: BTreeSet<String>,
        pending_error: Option<String>,
        delete_error: Option<String>,
        record_error: Option<String>,
        blocked: RefCell<Vec<String>>,
        deleted: RefCell<Vec<String>>,
        removed: RefCell<Vec<String>>,
        finalized: RefCell<Vec<String>>,
        errors: RefCell<Vec<String>>,
        orphans: RefCell<Option<BTreeSet<String>>>,
        list_calls: u32,
    }

    impl ManagedWorktreeDeletionRecovery for Fake {
        fn list_workspaces(&mut self) -> Result<Vec<RecoveryWorkspace>, String> {
            self.list_calls += 1;
            Ok(self.workspaces.clone())
        }

        fn deletion_pending(&mut self, workspace: &RecoveryWorkspace) -> Result<bool, String> {
            if let Some(error) = &self.pending_error {
                return Err(error.clone());
            }
            Ok(self.pending.contains(&workspace.id))
        }

        fn block_workspace(&mut self, workspace_id: &str) -> Result<(), String> {
            self.blocked.borrow_mut().push(workspace_id.to_owned());
            Ok(())
        }

        fn delete_worktree(&mut self, workspace: &RecoveryWorkspace) -> Result<(), String> {
            if let Some(error) = &self.delete_error {
                return Err(error.clone());
            }
            self.deleted.borrow_mut().push(workspace.id.clone());
            Ok(())
        }

        fn remove_workspace_record(&mut self, workspace_id: &str) -> Result<(), String> {
            if let Some(error) = &self.record_error {
                return Err(error.clone());
            }
            self.removed.borrow_mut().push(workspace_id.to_owned());
            Ok(())
        }

        fn finalize_deletion(&mut self, workspace: &RecoveryWorkspace) -> Result<(), String> {
            self.finalized.borrow_mut().push(workspace.id.clone());
            Ok(())
        }

        fn finalize_orphaned_deletions(
            &mut self,
            referenced_ownership_tokens: &BTreeSet<String>,
        ) -> Result<(), String> {
            *self.orphans.borrow_mut() = Some(referenced_ownership_tokens.clone());
            Ok(())
        }

        fn on_error(&mut self, workspace_id: &str, error: &str) {
            self.errors.borrow_mut().push(format!("{workspace_id}:{error}"));
        }
    }

    fn workspace(id: &str, token: Option<&str>) -> RecoveryWorkspace {
        RecoveryWorkspace { id: id.to_owned(), ownership_token: token.map(str::to_owned) }
    }

    #[test]
    fn every_journaled_workspace_is_blocked_first_and_finalized() {
        let mut fake =
            Fake { workspaces: vec![workspace("managed", Some("token")), workspace("plain", None)], ..Fake::default() };
        fake.pending.insert("managed".to_owned());
        reconcile_pending_managed_worktree_deletions(&mut fake).expect("reconciles");
        assert_eq!(fake.blocked.into_inner(), vec!["managed"]);
        assert_eq!(fake.deleted.into_inner(), vec!["managed"]);
        assert_eq!(fake.removed.into_inner(), vec!["managed"]);
        assert_eq!(fake.finalized.into_inner(), vec!["managed"]);
        assert_eq!(fake.list_calls, 2, "orphans use a fresh post-recovery snapshot");
    }

    #[test]
    fn a_journal_read_failure_blocks_the_workspace_and_keeps_going() {
        let mut fake = Fake {
            workspaces: vec![workspace("managed", Some("token"))],
            pending_error: Some("journal read failed".to_owned()),
            ..Fake::default()
        };
        reconcile_pending_managed_worktree_deletions(&mut fake).expect("reconciles");
        assert_eq!(fake.blocked.into_inner(), vec!["managed"]);
        assert_eq!(*fake.errors.borrow(), vec!["managed:journal read failed".to_owned()]);
        assert!(fake.deleted.into_inner().is_empty());
    }

    #[test]
    fn a_metadata_removal_failure_keeps_the_journal_referenced_and_reports_the_error() {
        let mut fake = Fake {
            workspaces: vec![workspace("managed", Some("token"))],
            record_error: Some("metadata unavailable".to_owned()),
            ..Fake::default()
        };
        fake.pending.insert("managed".to_owned());
        reconcile_pending_managed_worktree_deletions(&mut fake).expect("reconciles");
        assert_eq!(*fake.errors.borrow(), vec!["managed:metadata unavailable".to_owned()]);
        assert!(fake.finalized.into_inner().is_empty());
        assert_eq!(
            fake.orphans.into_inner(),
            Some(BTreeSet::from(["token".to_owned()])),
            "the still-persisted record keeps its journal reference"
        );
    }
}
