//! port-of: main/services/managed-worktree-deletion-recovery.test.ts

use std::collections::BTreeSet;

use aiden_worktrees::{
    ManagedWorktreeDeletionRecovery, RecoveryWorkspace, reconcile_pending_managed_worktree_deletions,
};

const TOKEN: &str = "00000000-0000-4000-8000-000000000000";

fn workspace(id: &str) -> RecoveryWorkspace {
    RecoveryWorkspace { id: id.to_owned(), ownership_token: Some(TOKEN.to_owned()) }
}

type WorkspaceFn<'a, R = ()> = Box<dyn FnMut(&RecoveryWorkspace) -> R + 'a>;
type IdFn<'a, R = ()> = Box<dyn FnMut(&str) -> R + 'a>;
type OrphansFn<'a> = Box<dyn FnMut(&BTreeSet<String>) + 'a>;
type ErrorFn<'a> = Box<dyn FnMut(&str, &str) + 'a>;

/// The TS callbacks as closures over the test's state.
struct Deps<'a> {
    list_workspaces: Box<dyn FnMut() -> Vec<RecoveryWorkspace> + 'a>,
    deletion_pending: WorkspaceFn<'a, Result<bool, String>>,
    block_workspace: IdFn<'a>,
    delete_worktree: WorkspaceFn<'a, Result<(), String>>,
    remove_workspace_record: IdFn<'a, Result<(), String>>,
    finalize_deletion: WorkspaceFn<'a>,
    finalize_orphaned_deletions: OrphansFn<'a>,
    on_error: ErrorFn<'a>,
}

impl ManagedWorktreeDeletionRecovery for Deps<'_> {
    fn list_workspaces(&mut self) -> Result<Vec<RecoveryWorkspace>, String> {
        Ok((self.list_workspaces)())
    }
    fn deletion_pending(&mut self, workspace: &RecoveryWorkspace) -> Result<bool, String> {
        (self.deletion_pending)(workspace)
    }
    fn block_workspace(&mut self, workspace_id: &str) -> Result<(), String> {
        (self.block_workspace)(workspace_id);
        Ok(())
    }
    fn delete_worktree(&mut self, workspace: &RecoveryWorkspace) -> Result<(), String> {
        (self.delete_worktree)(workspace)
    }
    fn remove_workspace_record(&mut self, workspace_id: &str) -> Result<(), String> {
        (self.remove_workspace_record)(workspace_id)
    }
    fn finalize_deletion(&mut self, workspace: &RecoveryWorkspace) -> Result<(), String> {
        (self.finalize_deletion)(workspace);
        Ok(())
    }
    fn finalize_orphaned_deletions(&mut self, referenced_ownership_tokens: &BTreeSet<String>) -> Result<(), String> {
        (self.finalize_orphaned_deletions)(referenced_ownership_tokens);
        Ok(())
    }
    fn on_error(&mut self, workspace_id: &str, error: &str) {
        (self.on_error)(workspace_id, error);
    }
}

/// ts: startup recovery blocks, deletes, removes metadata, then finalizes the journal
#[test]
fn startup_recovery_blocks_deletes_removes_metadata_then_finalizes_the_journal() {
    let order = std::cell::RefCell::new(Vec::<String>::new());
    let push = |entry: String| order.borrow_mut().push(entry);
    let mut deps = Deps {
        list_workspaces: Box::new(|| vec![workspace("pending"), workspace("ordinary")]),
        deletion_pending: Box::new(|item| Ok(item.id == "pending")),
        block_workspace: Box::new(|id| push(format!("block:{id}"))),
        delete_worktree: Box::new(|item| {
            push(format!("delete:{}", item.id));
            Ok(())
        }),
        remove_workspace_record: Box::new(|id| {
            push(format!("metadata:{id}"));
            Ok(())
        }),
        finalize_deletion: Box::new(|item| push(format!("finalize:{}", item.id))),
        finalize_orphaned_deletions: Box::new(|_| push("orphans".to_owned())),
        on_error: Box::new(|_, _| push("error".to_owned())),
    };
    reconcile_pending_managed_worktree_deletions(&mut deps).expect("reconciles");
    drop(deps);
    assert_eq!(
        order.into_inner(),
        vec!["block:pending", "delete:pending", "metadata:pending", "finalize:pending", "orphans"]
    );
}

/// ts: startup recovery keeps a failed deletion blocked with metadata and journal intact
#[test]
fn startup_recovery_keeps_a_failed_deletion_blocked_with_metadata_and_journal_intact() {
    let order = std::cell::RefCell::new(Vec::<String>::new());
    let push = |entry: &str| order.borrow_mut().push(entry.to_owned());
    let mut deps = Deps {
        list_workspaces: Box::new(|| vec![workspace("pending")]),
        deletion_pending: Box::new(|_| Ok(true)),
        block_workspace: Box::new(|id| push(&format!("block:{id}"))),
        delete_worktree: Box::new(|_| {
            push("delete");
            Err("recovery failed".to_owned())
        }),
        remove_workspace_record: Box::new(|_| {
            push("metadata");
            Ok(())
        }),
        finalize_deletion: Box::new(|_| push("finalize")),
        finalize_orphaned_deletions: Box::new(|_| push("orphans")),
        on_error: Box::new(|_, error| {
            assert!(error.contains("recovery failed"), "{error}");
            push("error");
        }),
    };
    reconcile_pending_managed_worktree_deletions(&mut deps).expect("reconciles");
    drop(deps);
    assert_eq!(order.into_inner(), vec!["block:pending", "delete", "error", "orphans"]);
}

/// ts: an unreadable journal blocks the workspace without attempting deletion
#[test]
fn an_unreadable_journal_blocks_the_workspace_without_attempting_deletion() {
    let order = std::cell::RefCell::new(Vec::<String>::new());
    let push = |entry: &str| order.borrow_mut().push(entry.to_owned());
    let mut deps = Deps {
        list_workspaces: Box::new(|| vec![workspace("pending")]),
        deletion_pending: Box::new(|_| Err("journal invalid".to_owned())),
        block_workspace: Box::new(|id| push(&format!("block:{id}"))),
        delete_worktree: Box::new(|_| {
            push("delete");
            Ok(())
        }),
        remove_workspace_record: Box::new(|_| {
            push("metadata");
            Ok(())
        }),
        finalize_deletion: Box::new(|_| push("finalize")),
        finalize_orphaned_deletions: Box::new(|_| push("orphans")),
        on_error: Box::new(|_, error| {
            assert!(error.contains("journal invalid"), "{error}");
            push("error");
        }),
    };
    reconcile_pending_managed_worktree_deletions(&mut deps).expect("reconciles");
    drop(deps);
    assert_eq!(order.into_inner(), vec!["block:pending", "error", "orphans"]);
}

/// ts: same-startup orphan sweep preserves a failed metadata removal for the next retry
#[test]
fn same_startup_orphan_sweep_preserves_a_failed_metadata_removal_for_the_next_retry() {
    use std::cell::{Cell, RefCell};
    let pending = workspace("pending");
    let token = pending.ownership_token.clone().unwrap();
    let records = RefCell::new(vec![pending.clone()]);
    let journal_present = Cell::new(true);
    let metadata_removal_should_fail = Cell::new(true);
    let blocked = RefCell::new(Vec::<String>::new());
    let errors = RefCell::new(Vec::<String>::new());
    let deletion_phases = RefCell::new(Vec::<&str>::new());

    let run_startup_recovery = || {
        let mut deps = Deps {
            list_workspaces: Box::new(|| records.borrow().clone()),
            deletion_pending: Box::new(|_| Ok(journal_present.get())),
            block_workspace: Box::new(|id| blocked.borrow_mut().push(id.to_owned())),
            delete_worktree: Box::new(|_| {
                assert!(journal_present.get());
                deletion_phases.borrow_mut().push("filesystem_complete");
                Ok(())
            }),
            remove_workspace_record: Box::new(|_| {
                if metadata_removal_should_fail.get() {
                    return Err("metadata persistence failed".to_owned());
                }
                records.borrow_mut().clear();
                Ok(())
            }),
            finalize_deletion: Box::new(|_| journal_present.set(false)),
            finalize_orphaned_deletions: Box::new(|referenced| {
                if journal_present.get() && !referenced.contains(&token) {
                    journal_present.set(false);
                }
            }),
            on_error: Box::new(|_, error| errors.borrow_mut().push(error.to_owned())),
        };
        reconcile_pending_managed_worktree_deletions(&mut deps).expect("reconciles");
    };

    run_startup_recovery();
    assert!(journal_present.get(), "the same-startup sweep retains the retry journal");
    assert_eq!(*records.borrow(), vec![pending.clone()], "failed metadata persistence keeps workspace authority");
    assert_eq!(*blocked.borrow(), vec!["pending"], "the failed workspace remains schedule-blocked");
    assert!(errors.borrow()[0].contains("metadata persistence failed"));

    metadata_removal_should_fail.set(false);
    run_startup_recovery();
    assert!(!journal_present.get(), "the retry finalizes only after metadata is absent");
    assert!(records.borrow().is_empty());
    assert_eq!(*blocked.borrow(), vec!["pending", "pending"], "the next startup blocks before retrying");
    assert_eq!(*deletion_phases.borrow(), vec!["filesystem_complete", "filesystem_complete"]);
}
