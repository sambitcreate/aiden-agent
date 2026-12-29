//! The read of one file's diff (`useFileDiff`, `review-panel.tsx`), off the UI thread: Git inspects
//! the whole working tree or comparison again before it answers for one file.

use super::*;

/// A diff on its way. Dropping it stops the read, so a file that is no longer selected never
/// answers.
pub(super) struct DiffJob {
    answer: mpsc::Receiver<Result<FileDiff, GitError>>,
    cancel: CancelToken,
}

impl Drop for DiffJob {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Runs `read`; [`poll`] lands its diff.
pub(super) fn start(s: &mut App, read: impl FnOnce(&CancelToken) -> Result<FileDiff, GitError> + Send + 'static) {
    let (tx, answer) = mpsc::channel();
    let cancel = CancelToken::new();
    let token = cancel.clone();
    let spawned = std::thread::Builder::new().name("aiden-git-diff".into()).spawn(move || {
        // The receiver is gone once another file is selected; nobody waits for this one.
        drop(tx.send(read(&token)));
    });
    match spawned {
        Ok(_) => s.git.panel.diff_job = Some(DiffJob { answer, cancel }),
        Err(_) => s.git.diff_error = Some("Aiden could not load this diff.".to_owned()),
    }
}

/// Lands a finished read.
pub(super) fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let Some(job) = &s.git.panel.diff_job else { return false };
    let result = match job.answer.try_recv() {
        Ok(result) => result.map_err(|error| error.message),
        Err(mpsc::TryRecvError::Disconnected) => Err("Aiden could not load this diff.".to_owned()),
        Err(mpsc::TryRecvError::Empty) => {
            tx.wake_after(std::time::Duration::from_millis(16));
            return false;
        }
    };
    s.git.panel.diff_job = None;
    match result {
        Ok(diff) => s.git.set_diff(Some(diff)),
        Err(error) => (s.git.diff, s.git.diff_error) = (None, Some(error)),
    }
    true
}
