//! rust-only: the window never stays on the branch before a checkout. Its Git reads are queries in
//! the renderer, where react-query asks again after a failure and polls every minute; here each way
//! to lose the one event of a checkout is made to happen on purpose.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use aiden_desktop::app::{UiSender, WakeSlot};
use aiden_desktop::environment_ui::ReviewSubtab;
use aiden_desktop::git_queries::GitWatch;
use aiden_desktop::workspace_folder::git_service_from_env;
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options};
use aiden_git::{GitError, GitErrorCode};

use super::pull_requests::two_branches;
use super::{commit_file, git, open_review};

/// The window's Git, whose branch reads a test makes fail or wait.
#[derive(Default)]
struct Reads {
    failing: AtomicBool,
    failed: AtomicUsize,
    held: Mutex<bool>,
    waiting: AtomicBool,
    released: Condvar,
}

impl Reads {
    fn install(app: &mut AppHarness) -> Arc<Self> {
        let reads = Arc::new(Self::default());
        let seen = Arc::clone(&reads);
        app.with_app(move |s| {
            let git = git_service_from_env(&s.env).with_command_interceptor(Arc::new(move |_, args| {
                // The local branches: only a branch read asks for them.
                let branches = args.first().is_some_and(|arg| arg == "for-each-ref")
                    && args.last().is_some_and(|arg| arg == "refs/heads");
                branches.then(|| seen.answer()).flatten()
            }));
            s.services.git = Arc::new(git);
        });
        reads
    }

    fn answer(&self) -> Option<GitError> {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if *held {
            self.waiting.store(true, Ordering::SeqCst);
            drop(self.released.wait_timeout_while(held, Duration::from_secs(20), |held| *held));
        }
        self.failing.load(Ordering::SeqCst).then(|| {
            self.failed.fetch_add(1, Ordering::SeqCst);
            GitError::new(GitErrorCode::Timeout, "Git did not finish within 4 seconds.")
        })
    }

    fn fail(&self, failing: bool) {
        self.failing.store(failing, Ordering::SeqCst);
    }

    fn failed(&self) -> usize {
        self.failed.load(Ordering::SeqCst)
    }

    fn hold(&self, held: bool) {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) = held;
        self.released.notify_all();
    }
}

/// From here on only the test tells the window of changes: the watcher's own event, which comes when
/// its thread gets to it, would hide a lost one.
fn mute_watcher(app: &mut AppHarness) {
    let folder = app.workspace_dir().to_path_buf();
    app.with_app(move |s| {
        let (nobody, _) = UiSender::channel(WakeSlot::default());
        s.git_watch = GitWatch::new();
        s.git_watch.observe(E2E_WORKSPACE_ID, &folder, &nobody);
    });
    app.pump();
}

/// What the watcher sends after a change in the open repository.
fn git_changed(app: &mut AppHarness) {
    app.with_app(|s| s.git_changed(E2E_WORKSPACE_ID));
}

fn branch(app: &AppHarness) -> Option<&str> {
    app.state().environment_ui.git_probe.branch.as_deref()
}

/// The window read the branch less than a second ago when a terminal checks another one out.
#[test]
fn a_checkout_right_after_a_read_shows() {
    let (mut app, _github) = two_branches();
    mute_watcher(&mut app);
    open_review(&mut app, ReviewSubtab::Changes);
    app.wait_until("the first branch's", |a| a.has_text("PR #7 · Open"));
    git_changed(&mut app);
    app.wait_until("the fresh answer", |a| a.state().git_queries.reading().is_none());
    git(app.workspace_dir(), &["checkout", "-q", "other"]);
    git_changed(&mut app);
    app.wait_until("the other branch's", |a| a.has_text("PR #9 · Open"));
    assert_eq!(branch(&app), Some("other"));
    assert!(!app.has_text("PR #7 · Open"));
}

/// The one read after a checkout fails, and no other event comes.
#[test]
fn a_failed_read_after_a_checkout_is_tried_again() {
    let (mut app, _github) = two_branches();
    mute_watcher(&mut app);
    let reads = Reads::install(&mut app);
    open_review(&mut app, ReviewSubtab::Changes);
    app.wait_until("the first branch's", |a| a.has_text("PR #7 · Open"));
    reads.fail(true);
    git(app.workspace_dir(), &["checkout", "-q", "other"]);
    git_changed(&mut app);
    app.wait_until("the failed read", |a| reads.failed() > 0 && a.state().git_queries.reading().is_none());
    assert!(app.has_text("PR #7 · Open"), "what was known stays until Git answers");
    reads.fail(false);
    app.wait_until("the other branch's", |a| a.has_text("PR #9 · Open"));
    assert_eq!(branch(&app), Some("other"));
}

/// Where Git always fails, the window tries a few times and then sleeps until something happens.
#[test]
fn a_folder_where_git_always_fails_is_left_alone() {
    let (mut app, _github) = two_branches();
    mute_watcher(&mut app);
    let reads = Reads::install(&mut app);
    reads.fail(true);
    git(app.workspace_dir(), &["checkout", "-q", "other"]);
    git_changed(&mut app);
    // Git's time limit runs on the clock this test moves: a read under way at a jump would time out
    // by itself, before the refusal that is counted here.
    let settled = |app: &mut AppHarness| {
        app.wait_until("the read to end", |a| a.state().git_queries.reading().is_none());
    };
    app.wait_until("the first failed read", |_| reads.failed() == 1);
    settled(&mut app);
    for _ in 0..12 {
        app.advance_clock(10_000);
        settled(&mut app);
    }
    assert_eq!(reads.failed(), 4, "the read and three later attempts");
    app.advance_clock(600_000);
    settled(&mut app);
    assert_eq!(reads.failed(), 4, "no attempt without an event");
    assert_eq!(branch(&app), Some("fix/login"));

    reads.fail(false);
    git_changed(&mut app);
    app.wait_until("the other branch", |a| branch(a) == Some("other"));
}

/// The app on a repository with the branches `fix/login` (checked out) and `other`, and a second workspace.
fn two_workspaces() -> (AppHarness, std::path::PathBuf) {
    let mut app = AppHarness::launch(Options::default().with_workspace("Project").with_workspace("Second"));
    let folder = app.workspace_dir().to_path_buf();
    git(&folder, &["init", "-q", "-b", "fix/login"]);
    commit_file(&folder, "base.txt", "base\n");
    git(&folder, &["branch", "other"]);
    app.finish_lm_studio_onboarding();
    app.with_app(|s| s.enter_workspace(E2E_WORKSPACE_ID));
    git_changed(&mut app);
    app.wait_until("the first branch", |a| branch(a) == Some("fix/login"));
    (app, folder)
}

/// The person looks at another workspace while the read after a checkout runs: its answer is
/// dropped, so coming back within seconds asks again.
#[test]
fn a_checkout_seen_while_leaving_the_workspace_shows_on_return() {
    let (mut app, folder) = two_workspaces();
    let reads = Reads::install(&mut app);
    mute_watcher(&mut app);

    git(&folder, &["checkout", "-q", "other"]);
    reads.hold(true);
    git_changed(&mut app);
    app.wait_until("the read under way", |_| reads.waiting.load(Ordering::SeqCst));
    app.with_app(|s| s.enter_workspace(&format!("{E2E_WORKSPACE_ID}-2")));
    app.pump();
    reads.hold(false);
    app.wait_until("the dropped answer", |a| a.state().git_queries.reading().is_none());
    assert_eq!(branch(&app), None, "the second folder is no repository");
    app.with_app(|s| s.enter_workspace(E2E_WORKSPACE_ID));
    app.wait_until("the other branch", |a| branch(a) == Some("other"));
}

/// Another branch is checked out in a terminal while the window shows another workspace for a moment:
/// nobody watched the first one then, so the answer of seconds ago is no longer good.
#[test]
fn a_checkout_made_while_another_workspace_was_open_shows_on_return() {
    let (mut app, folder) = two_workspaces();
    mute_watcher(&mut app);
    app.with_app(|s| s.enter_workspace(&format!("{E2E_WORKSPACE_ID}-2")));
    app.pump();
    git(&folder, &["checkout", "-q", "other"]);
    app.with_app(|s| s.enter_workspace(E2E_WORKSPACE_ID));
    app.wait_until("the other branch", |a| branch(a) == Some("other"));
}

/// The one event of a checkout never comes: the window looks again within a minute (`gitSafetyPoll`).
#[test]
fn a_checkout_nobody_reports_shows_within_a_minute() {
    let (mut app, folder) = two_workspaces();
    mute_watcher(&mut app);
    git(&folder, &["checkout", "-q", "other"]);
    app.advance_clock(30_000);
    app.wait_until("no read under way", |a| a.state().git_queries.reading().is_none());
    assert_eq!(branch(&app), Some("fix/login"));
    app.advance_clock(31_000);
    app.wait_until("the other branch", |a| branch(a) == Some("other"));
}

/// The read of each minute can't start without access: it waits for the next minute, and the window
/// sleeps meanwhile. Once access is back the next one shows what changed.
#[test]
fn a_workspace_without_access_does_not_keep_the_window_awake() {
    let (mut app, folder) = two_workspaces();
    mute_watcher(&mut app);
    let access = |app: &mut AppHarness, access: &'static str| {
        app.with_app(|s| s.set_workspace_permission(E2E_WORKSPACE_ID, access));
        app.wait_until("the new access", |a| a.state().workspace_permission_for(E2E_WORKSPACE_ID) == access);
    };
    access(&mut app, "none");
    app.wait_until("no read under way", |a| a.state().git_queries.reading().is_none());
    git(&folder, &["checkout", "-q", "other"]);
    app.advance_clock(120_000);
    app.h.settle();
    let mut wakes = Vec::new();
    for _ in 0..60 {
        app.pump();
        wakes.extend(app.h.rt.wake_deadline());
    }
    wakes.dedup();
    assert!(wakes.len() <= 8, "{} wakes in a second", wakes.len());

    access(&mut app, "full");
    app.advance_clock(61_000);
    app.wait_until("the other branch", |a| branch(a) == Some("other"));
}
