//! A blocking bridge for the OAuth code, which is synchronous (the provider, discovery and the
//! token client) while the MCP fetch policy is async. It runs the policy's future on this thread
//! when no runtime is present, and never blocks a runtime worker: inside a multi-thread runtime it
//! uses `block_in_place`, inside a current-thread one it runs the future on its own thread.

use std::future::Future;

fn new_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|error| panic!("could not start a Tokio runtime: {error}"))
}

/// Run `future` to completion from synchronous code.
pub(crate) fn block_on<F: Future + Send>(future: F) -> F::Output
where
    F::Output: Send,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| handle.block_on(future))
        }
        Ok(_) => std::thread::scope(|scope| {
            scope
                .spawn(|| new_runtime().block_on(future))
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        }),
        Err(_) => new_runtime().block_on(future),
    }
}

/// As [`block_on`], for work that must end although the runtime it was asked from ends: a connection's
/// runtime goes with its owner, and a timer or socket of it would fail then.
pub(crate) fn block_on_alone<F: Future + Send>(future: F) -> F::Output
where
    F::Output: Send,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| new_runtime().block_on(future))
        }
        _ => block_on(future),
    }
}
