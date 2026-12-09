//! port-of: main/services/managed-worktree-removal-core.test.ts

use aiden_worktrees::{
    ManagedWorktreeRemovalPhase, RemovalDependencies, RemoveError, managed_worktree_removal_phase_allowed,
    remove_managed_workspace,
};

/// The TS dependency object: each callback's answer plus a log of what ran.
struct Deps {
    order: Vec<&'static str>,
    /// Whether `deleteWorktree` pushes `"delete"` (TS cases that record it).
    log_delete: bool,
    delete: Result<&'static str, &'static str>,
    attempted: Option<bool>,
    pending: Option<Result<bool, &'static str>>,
    path_exists: Result<bool, &'static str>,
    registered: Result<bool, &'static str>,
    usable: Option<Result<bool, &'static str>>,
    remove_record: Result<(), &'static str>,
    reconciled: Option<&'static str>,
}

impl Deps {
    fn new(delete: Result<&'static str, &'static str>) -> Self {
        Self {
            order: Vec::new(),
            log_delete: false,
            delete,
            attempted: None,
            pending: None,
            path_exists: Ok(true),
            registered: Ok(true),
            usable: None,
            remove_record: Ok(()),
            reconciled: None,
        }
    }
    fn crossed(&self) -> bool {
        self.order.contains(&"boundary")
    }
    fn removed(&self) -> bool {
        self.order.contains(&"metadata")
    }
    fn probed(&self) -> bool {
        self.order.iter().any(|entry| entry.ends_with("-probe"))
    }
}

impl RemovalDependencies for Deps {
    type Result = &'static str;

    fn delete_worktree(&mut self) -> Result<&'static str, String> {
        if self.log_delete {
            self.order.push("delete");
        }
        self.delete.map_err(str::to_owned)
    }
    fn destructive_mutation_attempted(&self, _error: &str) -> Option<bool> {
        self.attempted
    }
    fn deletion_pending(&mut self) -> Option<Result<bool, String>> {
        self.order.push("pending-probe");
        self.pending.map(|pending| pending.map_err(str::to_owned))
    }
    fn workspace_path_exists(&mut self) -> Result<bool, String> {
        self.order.push("path-probe");
        self.path_exists.map_err(str::to_owned)
    }
    fn worktree_registered(&mut self) -> Result<bool, String> {
        self.order.push("git-probe");
        self.registered.map_err(str::to_owned)
    }
    fn worktree_usable(&mut self) -> Option<Result<bool, String>> {
        self.order.push("usable-probe");
        self.usable.map(|usable| usable.map_err(str::to_owned))
    }
    fn remove_workspace_record(&mut self) -> Result<(), String> {
        self.order.push("metadata");
        self.remove_record.map_err(str::to_owned)
    }
    fn on_destructive_boundary(&mut self) {
        self.order.push("boundary");
    }
    fn reconciled_result(&mut self, _error: &str) -> Option<&'static str> {
        self.reconciled
    }
}

fn rejects(deps: &mut Deps, pattern: &str) -> RemoveError<&'static str> {
    let error = remove_managed_workspace(deps).expect_err("removal rejects");
    assert!(error.to_string().contains(pattern), "{error} !~ {pattern}");
    error
}

/// ts: successful destructive removal crosses the boundary before metadata cleanup
#[test]
fn successful_destructive_removal_crosses_the_boundary_before_metadata_cleanup() {
    let mut deps = Deps::new(Ok("branchDeleted"));
    deps.log_delete = true;
    deps.remove_record = Err("metadata failed");
    let error = rejects(&mut deps, "Git removed the managed worktree");
    let RemoveError::Record { source } = error else { panic!("ManagedWorktreeRemovalError expected") };
    assert!(source.errors.iter().any(|entry| entry == "metadata failed"));
    assert_eq!(deps.order, vec!["delete", "boundary", "metadata"]);
}

/// ts: partial Git deletion preserves metadata without inferring completion from probes
#[test]
fn partial_git_deletion_preserves_metadata_without_inferring_completion_from_probes() {
    let mut deps = Deps::new(Err("branch cleanup failed"));
    deps.log_delete = true;
    deps.path_exists = Ok(false);
    deps.registered = Ok(false);
    rejects(&mut deps, "branch cleanup failed");
    assert_eq!(deps.order, vec!["delete", "boundary"]);
}

/// ts: Git deregistration alone cannot discard metadata while deletion rejected
#[test]
fn git_deregistration_alone_cannot_discard_metadata_while_deletion_rejected() {
    let mut deps = Deps::new(Err("directory cleanup failed"));
    deps.registered = Ok(false);
    rejects(&mut deps, "directory cleanup failed");
    assert_eq!(deps.order, vec!["boundary"]);
}

/// ts: partial deletion never attempts metadata cleanup
#[test]
fn partial_deletion_never_attempts_metadata_cleanup() {
    let mut deps = Deps::new(Err("branch cleanup failed"));
    deps.registered = Ok(false);
    rejects(&mut deps, "branch cleanup failed");
    assert!(deps.crossed());
    assert!(!deps.removed());
}

/// ts: a rejected deletion does not consult indeterminate probes or delete metadata
#[test]
fn a_rejected_deletion_does_not_consult_indeterminate_probes_or_delete_metadata() {
    let mut deps = Deps::new(Err("delete failed"));
    deps.registered = Err("Git inspection failed");
    rejects(&mut deps, "delete failed");
    assert!(deps.crossed());
    assert!(!deps.removed());
    assert!(!deps.probed());
}

/// ts: a missing worktree path never authorizes metadata deletion after failure
#[test]
fn a_missing_worktree_path_never_authorizes_metadata_deletion_after_failure() {
    let mut deps = Deps::new(Err("managed worktree is unavailable"));
    deps.path_exists = Ok(false);
    deps.registered = Err("repository is unavailable");
    rejects(&mut deps, "managed worktree is unavailable");
    assert!(deps.crossed());
    assert!(!deps.removed());
}

/// ts: pre-delete failure keeps the workspace reversible only when both probes are intact
#[test]
fn pre_delete_failure_keeps_the_workspace_reversible_only_when_both_probes_are_intact() {
    let mut deps = Deps::new(Err("dirty worktree"));
    deps.attempted = Some(false);
    rejects(&mut deps, "dirty worktree");
    assert!(!deps.crossed());
    assert!(!deps.removed());
}

/// ts: an explicitly pre-mutation ownership failure never discards metadata
#[test]
fn an_explicitly_pre_mutation_ownership_failure_never_discards_metadata() {
    let mut deps = Deps::new(Err("ownership marker is unavailable"));
    deps.attempted = Some(false);
    deps.registered = Ok(false);
    rejects(&mut deps, "ownership marker is unavailable");
    assert!(!deps.probed());
    assert!(!deps.crossed());
    assert!(!deps.removed());
}

/// ts: a pending deletion journal preserves workspace metadata at every quarantine midpoint
#[test]
fn a_pending_deletion_journal_preserves_workspace_metadata_at_every_quarantine_midpoint() {
    let mut deps = Deps::new(Err("quarantine cleanup failed"));
    deps.attempted = Some(true);
    deps.pending = Some(Ok(true));
    deps.path_exists = Ok(false);
    deps.registered = Ok(false);
    rejects(&mut deps, "quarantine cleanup failed");
    assert!(!deps.order.contains(&"path-probe"));
    assert!(!deps.order.contains(&"git-probe"));
    assert!(deps.crossed());
    assert!(!deps.removed());
}

/// ts: an unreadable deletion journal preserves workspace metadata and schedule blocking
#[test]
fn an_unreadable_deletion_journal_preserves_workspace_metadata_and_schedule_blocking() {
    let mut deps = Deps::new(Err("quarantine cleanup failed"));
    deps.attempted = Some(true);
    deps.pending = Some(Err("journal read failed"));
    deps.path_exists = Ok(false);
    deps.registered = Ok(false);
    rejects(&mut deps, "quarantine cleanup failed");
    assert!(deps.crossed());
    assert!(!deps.removed());
}

/// ts: a moved but registered managed identity preserves ownership despite a missing old path
#[test]
fn a_moved_but_registered_managed_identity_preserves_ownership_despite_a_missing_old_path() {
    let mut deps = Deps::new(Err("managed worktree moved"));
    deps.path_exists = Ok(false);
    deps.registered = Ok(true);
    rejects(&mut deps, "managed worktree moved");
    assert!(deps.crossed());
    assert!(!deps.removed());
}

/// ts: a registered replacement after the destructive boundary keeps schedules paused
#[test]
fn a_registered_replacement_after_the_destructive_boundary_keeps_schedules_paused() {
    let mut deps = Deps::new(Err("captured checkout changed identity"));
    deps.attempted = Some(true);
    deps.usable = Some(Ok(false));
    rejects(&mut deps, "captured checkout changed identity");
    assert!(deps.crossed());
    assert!(!deps.removed());
}

/// ts: a destructive failure stays paused even when later probes look restored
#[test]
fn a_destructive_failure_stays_paused_even_when_later_probes_look_restored() {
    let mut deps = Deps::new(Err("late file preserved"));
    deps.attempted = Some(true);
    deps.usable = Some(Ok(true));
    rejects(&mut deps, "late file preserved");
    assert!(deps.crossed());
}

/// ts: stale-looking metadata remains owned when the deletion transaction rejects
#[test]
fn stale_looking_metadata_remains_owned_when_the_deletion_transaction_rejects() {
    let mut deps = Deps::new(Err("worktree already deregistered"));
    deps.path_exists = Ok(false);
    deps.registered = Ok(false);
    deps.reconciled = Some("branchDeleted:false");
    rejects(&mut deps, "worktree already deregistered");
    assert!(!deps.removed());
}

/// ts: deletion phases advance one step at a time and never leave review
#[test]
fn deletion_phases_advance_one_step_at_a_time_and_never_leave_review() {
    use ManagedWorktreeRemovalPhase::{
        AdminCleanupStarted, CheckoutCleanupStarted, CheckoutComplete, FilesystemComplete, NeedsReview, Prepared,
        Quarantined,
    };
    let forward =
        [Prepared, Quarantined, CheckoutCleanupStarted, CheckoutComplete, AdminCleanupStarted, FilesystemComplete];
    for (index, from) in forward.iter().enumerate() {
        assert!(managed_worktree_removal_phase_allowed(*from, NeedsReview), "{from:?}");
        assert!(!managed_worktree_removal_phase_allowed(NeedsReview, *from), "{from:?}");
        for (target, to) in forward.iter().enumerate() {
            let legal = target == index || target == index + 1;
            assert_eq!(
                managed_worktree_removal_phase_allowed(*from, *to),
                legal,
                "{} to {}",
                from.as_str(),
                to.as_str()
            );
        }
    }
}
