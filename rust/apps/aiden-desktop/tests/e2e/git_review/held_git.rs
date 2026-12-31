//! rust-only: a Git that does not answer until a test lets it, and what the window does meanwhile
//! (`useGitReview` and `useFileDiff` are asynchronous: the renderer never waits for Git).

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use aiden_desktop::git_review_ui::{COMMIT_DIALOG_KEY, REVIEW_FILE_ROW_PREFIX};
use aiden_desktop::workspace_folder::git_service_from_env;
use aiden_e2e::AppHarness;

use super::{launched, open_review_panel};

/// Holds Git’s answers until it is opened, at most a minute: a slow Mac must not open it, only the test.
#[derive(Default)]
pub(super) struct Gate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    pub(super) fn open(&self) {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_all();
    }

    pub(super) fn is_open(&self) -> bool {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait(&self) {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.changed.wait_timeout_while(open, Duration::from_secs(60), |open| !*open));
    }
}

/// Gives the window a Git whose `command`, or every command, waits at the returned gate.
pub(super) fn hold(app: &mut AppHarness, command: Option<&'static str>) -> Arc<Gate> {
    let gate = Arc::new(Gate::default());
    let held = Arc::clone(&gate);
    app.h.update(move |s, _| {
        let git = git_service_from_env(&s.env).with_command_interceptor(Arc::new(move |_, args| {
            if command.is_none_or(|command| args.first().is_some_and(|first| first == command)) {
                held.wait();
            }
            None
        }));
        s.services.git = Arc::new(git);
    });
    gate
}

/// Review, a file's diff, Commit and Push each wait for Git, and the window goes on without it.
#[test]
fn the_window_goes_on_while_git_reads_the_working_tree() {
    let mut app = launched();
    let row = format!("{REVIEW_FILE_ROW_PREFIX}reviewed.txt");
    let gate = hold(&mut app, None);
    open_review_panel(&mut app);
    assert!(app.state().git_reviewing() && app.h.by_key(&row).is_none(), "Review is read before Git answered");
    gate.open();
    app.wait_until("the changed file", |a| a.h.by_key(&row).is_some());

    let gate = hold(&mut app, None);
    app.h.click(&row);
    app.pump();
    assert!(app.state().git.diff.is_none(), "the diff shows before Git answered");
    gate.open();
    app.wait_until("the diff", |a| a.state().git.diff.is_some());

    let gate = hold(&mut app, None);
    app.h.update(|s, tx| {
        // As from Quick View, which has read nothing yet.
        s.git.review = None;
        s.git_open_commit(tx);
    });
    app.pump();
    assert!(app.state().git_reviewing() && app.h.by_key(COMMIT_DIALOG_KEY).is_none(), "Commit did not wait for Git");
    gate.open();
    app.wait_until("the Commit dialog", |a| a.h.by_key(COMMIT_DIALOG_KEY).is_some());
    app.press("Escape");
    app.wait_until("the dialog to close", |a| !a.state().git.commit_dialog.open);

    let gate = hold(&mut app, None);
    app.h.update(|s, tx| s.git_open_push(tx));
    app.pump();
    assert!(app.state().git_reading_push_state(), "Push did not wait for Git");
    gate.open();
    app.wait_until("the push state", |a| !a.state().git_reading_push_state());
}
