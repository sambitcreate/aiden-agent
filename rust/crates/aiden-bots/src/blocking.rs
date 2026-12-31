//! Waits that block a thread, started from inside a runtime.

/// Runs `work`, which blocks this thread until it is done, also on a worker of a runtime.
///
/// On a worker another thread takes over its tasks first. Without that, a task this worker just woke stays
/// with it, no other worker may take it, and `work` waits for ever if that task is who it waits for: the
/// next holder of a lock, for one.
pub fn blocking_here<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current().map(|handle| handle.runtime_flavor()) {
        Err(_) => work(),
        Ok(RuntimeFlavor::CurrentThread) => std::thread::scope(|scope| match scope.spawn(work).join() {
            Ok(done) => done,
            Err(panic) => std::panic::resume_unwind(panic),
        }),
        Ok(_) => tokio::task::block_in_place(work),
    }
}
