//! port-of: main/services/managed-worktree-creation-core.test.ts

use std::cell::RefCell;
use std::rc::Rc;

use aiden_worktrees::{CreationDependencies, commit_managed_worktree_creation};

#[derive(Default)]
struct State {
    checkout_exists: bool,
    record_exists: bool,
    rollback_calls: u32,
    order: Vec<&'static str>,
}

type Step = Box<dyn FnMut(&mut State) -> Result<(), String>>;

/// The five TS dependency callbacks over shared state.
struct Deps {
    state: Rc<RefCell<State>>,
    validate_before_save: Step,
    save_workspace: Step,
    validate_after_save: Step,
    remove_workspace_record: Step,
    rollback_worktree: Step,
}

impl CreationDependencies for Deps {
    type Workspace = &'static str;

    fn validate_before_save(&mut self) -> Result<(), String> {
        (self.validate_before_save)(&mut self.state.borrow_mut())
    }
    fn save_workspace(&mut self) -> Result<&'static str, String> {
        (self.save_workspace)(&mut self.state.borrow_mut()).map(|()| "managed-1")
    }
    fn validate_after_save(&mut self, workspace: &&'static str) -> Result<(), String> {
        assert_eq!(*workspace, "managed-1");
        (self.validate_after_save)(&mut self.state.borrow_mut())
    }
    fn remove_workspace_record(&mut self, workspace: &&'static str) -> Result<(), String> {
        assert_eq!(*workspace, "managed-1");
        (self.remove_workspace_record)(&mut self.state.borrow_mut())
    }
    fn rollback_worktree(&mut self) -> Result<(), String> {
        (self.rollback_worktree)(&mut self.state.borrow_mut())
    }
}

fn ok() -> Step {
    Box::new(|_| Ok(()))
}

fn fail(message: &'static str) -> Step {
    Box::new(move |_| Err(message.to_owned()))
}

/// ts: a failed post-save metadata cleanup preserves the managed checkout
#[test]
fn a_failed_post_save_metadata_cleanup_preserves_the_managed_checkout() {
    let state = Rc::new(RefCell::new(State { checkout_exists: true, ..State::default() }));
    let mut deps = Deps {
        state: Rc::clone(&state),
        validate_before_save: ok(),
        save_workspace: Box::new(|state| {
            state.record_exists = true;
            Ok(())
        }),
        validate_after_save: fail("source invalidated"),
        remove_workspace_record: fail("metadata unavailable"),
        rollback_worktree: Box::new(|state| {
            state.rollback_calls += 1;
            state.checkout_exists = false;
            Ok(())
        }),
    };
    let error = commit_managed_worktree_creation(&mut deps).expect_err("preserved");
    assert!(error.message.contains("worktree was preserved"), "{}", error.message);
    assert!(error.errors.iter().any(|entry| entry.to_string() == "source invalidated"));
    assert!(error.errors.iter().any(|entry| entry.to_string() == "metadata unavailable"));

    let state = state.borrow();
    assert!(state.record_exists);
    assert!(state.checkout_exists);
    assert_eq!(state.rollback_calls, 0);
}

/// ts: a cleaned post-save record permits managed worktree rollback
#[test]
fn a_cleaned_post_save_record_permits_managed_worktree_rollback() {
    let state = Rc::new(RefCell::new(State::default()));
    let mut deps = Deps {
        state: Rc::clone(&state),
        validate_before_save: ok(),
        save_workspace: Box::new(|state| {
            state.order.push("save");
            Ok(())
        }),
        validate_after_save: fail("source invalidated"),
        remove_workspace_record: Box::new(|state| {
            state.order.push("remove-record");
            Ok(())
        }),
        rollback_worktree: Box::new(|state| {
            state.order.push("rollback-worktree");
            Ok(())
        }),
    };
    let error = commit_managed_worktree_creation(&mut deps).expect_err("rolls back");
    assert!(error.to_string().contains("source invalidated"), "{error}");
    assert_eq!(state.borrow().order, vec!["save", "remove-record", "rollback-worktree"]);
}

/// ts: pre-save and persistence failures roll back the already-created worktree
#[test]
fn pre_save_and_persistence_failures_roll_back_the_already_created_worktree() {
    for failed_stage in ["validation", "save"] {
        let state = Rc::new(RefCell::new(State::default()));
        let mut deps = Deps {
            state: Rc::clone(&state),
            validate_before_save: if failed_stage == "validation" { fail("validation failed") } else { ok() },
            save_workspace: fail("save failed"),
            validate_after_save: ok(),
            remove_workspace_record: ok(),
            rollback_worktree: Box::new(|state| {
                state.rollback_calls += 1;
                Ok(())
            }),
        };
        let error = commit_managed_worktree_creation(&mut deps).expect_err(failed_stage);
        assert!(error.to_string().contains(&format!("{failed_stage} failed")), "{error}");
        assert_eq!(state.borrow().rollback_calls, 1, "{failed_stage}");
    }
}

/// ts: successful managed workspace persistence does not roll Git back
#[test]
fn successful_managed_workspace_persistence_does_not_roll_git_back() {
    let state = Rc::new(RefCell::new(State::default()));
    let mut deps = Deps {
        state: Rc::clone(&state),
        validate_before_save: ok(),
        save_workspace: ok(),
        validate_after_save: ok(),
        remove_workspace_record: ok(),
        rollback_worktree: Box::new(|state| {
            state.rollback_calls += 1;
            Ok(())
        }),
    };
    let saved = commit_managed_worktree_creation(&mut deps).expect("saved");
    assert_eq!(saved, "managed-1");
    assert_eq!(state.borrow().rollback_calls, 0);
}
