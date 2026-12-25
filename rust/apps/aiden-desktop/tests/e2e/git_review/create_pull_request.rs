//! rust-only: "Create pull request" opens with the pushed branch as its title before Git has said
//! which branches it can merge into (`useGitBranches(workspaceId, open)`, chat-pull-requests.tsx).

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use aiden_desktop::git_review_ui::{PR_CREATE_DIALOG_KEY, PR_CREATE_TITLE_KEY};
use aiden_desktop::workspace_folder::git_service_from_env;
use aiden_e2e::AppHarness;

use super::{git, pushed_from_a_chat};

/// Holds the answer of every branch list until it is opened, at most 20 seconds.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    fn open(&self) {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_all();
    }

    fn wait(&self) {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.changed.wait_timeout_while(open, Duration::from_secs(20), |open| !*open));
    }
}

/// Gives the window a Git whose branch lists wait at the returned gate.
fn hold_branch_lists(app: &mut AppHarness) -> Arc<Gate> {
    let gate = Arc::new(Gate::default());
    let held = Arc::clone(&gate);
    app.h.update(move |s, _| {
        let git = git_service_from_env(&s.env).with_command_interceptor(Arc::new(move |_, args| {
            if args.first().is_some_and(|command| command == "for-each-ref") {
                held.wait();
            }
            None
        }));
        s.services.git = Arc::new(git);
    });
    gate
}

#[test]
fn the_dialog_opens_before_git_has_listed_the_branches() {
    let (mut app, _remote) = pushed_from_a_chat();
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["branch", "release"]);
    let gate = hold_branch_lists(&mut app);
    app.h.update(|s, tx| s.open_pr_create(tx));
    app.pump();
    assert!(!*gate.open.lock().unwrap(), "Git is still held");
    assert!(app.h.by_key(PR_CREATE_DIALOG_KEY).is_some(), "the dialog shows");
    assert_eq!(app.state().git.pr_create.title.text, "main");
    assert!(app.state().git.pr_create.base.is_empty());
    app.fill(PR_CREATE_TITLE_KEY, "Typed while Git answers");

    gate.open();
    app.wait_until("the branches", |a| !a.state().git.pr_create.base.is_empty());
    let form = &app.state().git.pr_create;
    assert_eq!(form.base, "main");
    assert_eq!(form.base_options, ["main", "release"]);
    assert_eq!(form.title.text, "Typed while Git answers");

    // An answer for a dialog that was closed meanwhile goes nowhere.
    let gate = hold_branch_lists(&mut app);
    app.h.update(|s, tx| s.open_pr_create(tx));
    app.pump();
    app.press("Escape");
    app.wait_until("the dialog to close", |a| !a.state().git.pr_create.dialog.open);
    gate.open();
    assert!(!app.try_wait_until(500, &|a| !a.state().git.pr_create.base.is_empty()));
}
