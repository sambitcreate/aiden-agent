//! The routines' way onto the app's own runtime.

use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::app::App;

/// Runs `future` to completion on the app's own tokio runtime, off any runtime worker. An error when that
/// runtime ended first, as when Aiden quits: whoever asked still says how its run ended.
pub(super) fn run_on_handle<T>(
    handle: &tokio::runtime::Handle,
    future: impl std::future::Future<Output = T> + Send,
) -> Result<T, String>
where
    T: Send + 'static,
{
    let handle = handle.clone();
    aiden_bots::blocking::blocking_here(|| {
        std::thread::scope(|scope| {
            scope
                .spawn(move || handle.block_on(future))
                .join()
                .map_err(|_| "The Bot runtime ended before this was done.".to_owned())
        })
    })
}

pub(super) fn app_handle(app: &App) -> Option<tokio::runtime::Handle> {
    app.scheduled.runtime_handle.clone().or_else(|| tokio::runtime::Handle::try_current().ok())
}

/// The thread that starts due routines.
pub(super) struct RoutineDriver {
    thread: JoinHandle<()>,
    /// Closed once the thread is done.
    running: Receiver<()>,
}

impl RoutineDriver {
    pub(super) fn start(drive: impl Future<Output = ()> + Send + 'static) -> std::io::Result<Self> {
        let (runs, running) = channel::<()>();
        let thread = std::thread::Builder::new().name("aiden-bots-routines".to_owned()).spawn(move || {
            let _runs = runs;
            if let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                runtime.block_on(drive);
            }
        })?;
        Ok(Self { thread, running })
    }

    /// Waits for the thread, and has what it runs cancelled until it is done: a run may be about to start.
    pub(super) fn end(self, cancel: impl Fn()) {
        cancel();
        while self.running.recv_timeout(Duration::from_millis(10)) == Err(RecvTimeoutError::Timeout) {
            cancel();
        }
        drop(self.thread.join());
    }
}
