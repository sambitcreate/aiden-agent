//! What quitting takes apart (`main/index.ts` `processTeardownRegistry`).
//!
//! [`App::start`](crate::app::App::start) ties services to each other: the model runtime reaches the
//! chat extensions, which reach the model runtime. Such a ring never frees itself, so without this
//! step a closed app kept its Tokio runtimes, SQLite files and worker threads for as long as the
//! process lived. A tokio [`Handle`](tokio::runtime::Handle) is enough to keep a dropped runtime's
//! kqueue and socket descriptors open.
//!
//! In the shipped app the process ends right after. It matters wherever one process opens the app
//! more than once: a simulated relaunch, and the end-to-end suite.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crate::app::{App, Services};

/// `flushSubagentRuntimeDiagnostics(1_000)`, `flushDiagnosticJournal(1_000)` and
/// `flushDiagnosticHealth(1_000)`.
const DIAGNOSTIC_FLUSH: Duration = Duration::from_secs(1);

/// How long the background runtime's last work may hold up the quit (`SHUTDOWN_CEILING_SLACK_MS`).
const RUNTIME_END: Duration = Duration::from_secs(5);

/// A part filled in after its owner is built, because the two refer to each other. Quitting empties
/// it, which a `OnceLock` cannot do.
pub struct LateSlot<T>(Mutex<Option<T>>);

impl<T> Default for LateSlot<T> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<T: Clone> LateSlot<T> {
    /// The part, once it is attached and until it is cleared.
    pub fn get(&self) -> Option<T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl<T> LateSlot<T> {
    /// Attaches the part, replacing an earlier one.
    pub fn set(&self, part: T) {
        let earlier = self.0.lock().unwrap_or_else(PoisonError::into_inner).replace(part);
        drop(earlier);
    }

    /// Lets go of the part. It is dropped after the slot is unlocked: its own teardown may read the
    /// slot again.
    pub fn clear(&self) {
        let part = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        drop(part);
    }
}

impl App {
    /// Unties the parts of the app that hold each other, so the drop that follows frees them.
    pub(crate) fn release_services(&mut self, graceful: bool) {
        self.keep_awake.stop();
        self.workspace_changes.runtime.chat_application.clear();
        self.quick_chat_bridge.detach_runtime();
        self.peers.discovery.stop();
        release(&mut self.services, graceful);
        self.goals.engine.detach();
        self.live.bus.close();
    }
}

/// Ends the background runtime, unties what `App::start` tied together, then closes the stores and
/// stops the workers. The last thing a closing app does; `graceful` is false for a simulated crash,
/// which skips what a killed process could not have written.
fn release(services: &mut Services, graceful: bool) {
    // Live replies settle here (`SHUTDOWN_GENERATION_GRACE_MS`), so nothing below is still in use.
    drop(services.background.take());
    drop(services.pi_runtime.take());
    // Both are done already, unless this is a crash: neither writes anything.
    services.github.shutdown();
    services.design.studio_assets.close();

    services.extensions.detach();
    services.btw.detach();
    services.subagents.detach();
    services.bots.detach();
    services.design.detach();
    services.child_chats.detach();
    services.remote.detach();
    services.fork_summaries.clear();
    services.titles.clear();

    services.provider_services.refresher.stop();
    services.chats.sweeper().stop();
    services.subagents_core.close(graceful);
    services.effects.close();
    services.memory.close();
    if graceful {
        services.subagents_core.runtime_diagnostics.flush(Some(DIAGNOSTIC_FLUSH));
        services.diagnostics.flush(Some(DIAGNOSTIC_FLUSH));
        services.diagnostic_health.flush(Some(DIAGNOSTIC_FLUSH));
    }
}

/// Ends the background runtime. Dropping a runtime waits for the work its threads are in, however
/// long that takes; a file write that hangs is left behind instead.
pub(crate) fn end_runtime(runtime: &mut tokio::runtime::Runtime) {
    // An empty runtime, which opens nothing, takes the place of the one that ends.
    if let Ok(empty) = tokio::runtime::Builder::new_current_thread().build() {
        std::mem::replace(runtime, empty).shutdown_timeout(RUNTIME_END);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// rust-only: a run folder on an unresponsive volume kept the app in its quit for good.
    #[test]
    fn work_that_hangs_does_not_keep_the_background_runtime_from_ending() {
        let mut runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).build().expect("runtime");
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (started, running) = std::sync::mpsc::channel();
        runtime.spawn(async move {
            started.send(()).expect("the test waits");
            let _: Result<(), _> = held.recv();
        });
        running.recv().expect("the task runs");
        let (ended, wait) = std::sync::mpsc::channel();
        let quitting = std::thread::spawn(move || {
            end_runtime(&mut runtime);
            ended.send(()).expect("the test waits");
        });
        let returned = wait.recv_timeout(RUNTIME_END * 4);
        drop(release);
        quitting.join().expect("the quit ends");
        assert!(returned.is_ok(), "the quit waited for the hanging task");
    }

    #[test]
    fn a_cleared_slot_lets_go_of_a_part_that_refers_back_to_it() {
        struct Owner {
            part: LateSlot<Arc<Part>>,
        }
        struct Part {
            _owner: Arc<Owner>,
        }
        let owner = Arc::new(Owner { part: LateSlot::default() });
        assert!(owner.part.get().is_none());
        let part = Arc::new(Part { _owner: Arc::clone(&owner) });
        let alive = Arc::downgrade(&part);
        owner.part.set(part);
        assert!(owner.part.get().is_some());

        owner.part.clear();
        assert!(alive.upgrade().is_none(), "the pair freed itself");
        assert_eq!(Arc::strong_count(&owner), 1);
    }
}
