//! The reads of the working tree, the push state and a pull request's base branches (`useGitReview`,
//! `useGitPushCapability`, `useGitBranches`), off the UI thread: on a large repository each takes Git longer than a frame.

use aiden_git::{GitBranches, GitService};

use super::*;

/// What the person pressed that waits for a read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Then {
    Nothing,
    /// Open the dialog, or say why it cannot open.
    OpenDialog,
}

/// One read. Dropping it stops Git, and its answer never lands.
struct Job<T> {
    folder: PathBuf,
    then: Then,
    answer: mpsc::Receiver<T>,
    cancel: CancelToken,
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

type PushState = Result<PushCapability, GitError>;

/// The review, and the push state read right after it.
type Changes = Result<(GitReview, PushState), GitError>;

/// The reads on their way.
#[derive(Default)]
pub(super) struct ChangesReads {
    review: Option<Job<Changes>>,
    push: Option<Job<PushState>>,
    base_branches: Option<Job<Result<GitBranches, GitError>>>,
}

fn stopped() -> GitError {
    GitError::new(aiden_git::GitErrorCode::CommandFailed, "Aiden could not read Git.")
}

fn start<T: Send + 'static>(
    s: &App,
    folder: PathBuf,
    then: Then,
    read: impl FnOnce(&GitService, &std::path::Path, &CancelToken) -> T + Send + 'static,
) -> Option<Job<T>> {
    let (service, wake) = (git_service(s), s.services.wake.clone());
    let (tx, answer) = mpsc::channel();
    let cancel = CancelToken::new();
    let (token, dir) = (cancel.clone(), folder.clone());
    let spawned = std::thread::Builder::new().name("aiden-git-review".into()).spawn(move || {
        // The receiver is gone once a newer read replaced this one.
        drop(tx.send(read(&service, &dir, &token)));
        wake.wake();
    });
    spawned.is_ok().then_some(Job { folder, then, answer, cancel })
}

/// Reads the review, then the push state. A read already running is dropped: it may not have seen
/// what this one is asked for.
pub(super) fn read_review(s: &mut App, folder: PathBuf, then: Then) {
    s.git.last_review_ms = s.now();
    let waiting = s.git.panel.changes.review.take().is_some_and(|job| job.then == Then::OpenDialog);
    let then = if waiting { Then::OpenDialog } else { then };
    let job = start(s, folder, then, |git, folder, cancel| {
        let review = git.review(folder, Some(cancel))?;
        Ok((review, git.push_capability(folder, Some(cancel))))
    });
    if job.is_none() {
        s.git.review_error = Some(stopped().message);
    }
    s.git.panel.changes.review = job;
}

pub(super) fn read_push_state(s: &mut App, folder: PathBuf, then: Then) {
    s.git.last_capability_ms = s.now();
    let waiting = s.git.panel.changes.push.take().is_some_and(|job| job.then == Then::OpenDialog);
    let then = if waiting { Then::OpenDialog } else { then };
    let job = start(s, folder, then, |git, folder, cancel| git.push_capability(folder, Some(cancel)));
    if job.is_none() {
        s.git_land_capability(Err(stopped()));
    }
    s.git.panel.changes.push = job;
}

/// Reads the branches "Create pull request" offers, for as long as the dialog is open.
pub(super) fn read_base_branches(s: &mut App, folder: PathBuf) {
    let read = |git: &GitService, folder: &std::path::Path, cancel: &CancelToken| git.branches(folder, Some(cancel));
    s.git.panel.changes.base_branches = start(s, folder, Then::Nothing, read);
}

impl ChangesReads {
    pub(super) fn reviewing(&self) -> bool {
        self.review.is_some()
    }

    pub(super) fn reading_push_state(&self) -> bool {
        self.push.is_some()
    }
}

/// Takes a finished read out of `slot`.
fn finished<T>(slot: &mut Option<Job<Result<T, GitError>>>) -> Option<(PathBuf, Then, Result<T, GitError>)> {
    let job = slot.as_ref()?;
    let answer = match job.answer.try_recv() {
        Ok(answer) => answer,
        Err(mpsc::TryRecvError::Disconnected) => Err(stopped()),
        Err(mpsc::TryRecvError::Empty) => return None,
    };
    let job = slot.take()?;
    Some((job.folder.clone(), job.then, answer))
}

/// Lands finished reads of the folder still in front.
pub(super) fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let review = finished(&mut s.git.panel.changes.review);
    let push = finished(&mut s.git.panel.changes.push);
    if !s.git.pr_create.dialog.open {
        s.git.panel.changes.base_branches = None;
    }
    let base_branches = finished(&mut s.git.panel.changes.base_branches);
    if review.is_none() && push.is_none() && base_branches.is_none() {
        return false;
    }
    let shown = match access(s) {
        Access::Folder(folder) => Some(folder),
        Access::NoFolder | Access::Off => None,
    };
    if let Some((_, then, answer)) = review.filter(|(folder, ..)| shown.as_ref() == Some(folder)) {
        // The next read is due this long after the last one ended, however long that took.
        s.git.last_review_ms = s.now();
        match answer {
            Ok((review, push_state)) => {
                s.git.review_error = None;
                s.git.review = Some(review);
                reconcile(s);
                s.git.last_capability_ms = s.now();
                s.git_land_capability(push_state);
            }
            Err(error) => s.git.review_error = Some(error.message),
        }
        if then == Then::OpenDialog {
            s.git_commit_reviewed(tx);
        }
    }
    if let Some((_, then, answer)) = push.filter(|(folder, ..)| shown.as_ref() == Some(folder)) {
        s.git.last_capability_ms = s.now();
        s.git_land_capability(answer);
        if then == Then::OpenDialog {
            s.git_push_reviewed(tx);
        }
    }
    // Without an answer the dialog offers no base, as when the query fails.
    if let Some((_, _, Ok(branches))) = base_branches.filter(|(folder, ..)| shown.as_ref() == Some(folder)) {
        s.land_base_branches(&branches);
    }
    s.sync();
    true
}
