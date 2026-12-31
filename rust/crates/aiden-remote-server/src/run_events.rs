//! The live run-stream reply (`GET /runs/{runId}/events`, `HostRunService::openRunEvents`).
//!
//! [`aiden_remote_host::host_runs::HostRunCursor`] already projects, folds and ends a run's journal;
//! this adapter hands it to the shared SSE pump with the run-protocol's `aiden-run-epoch` header.

use std::future::Future;
use std::pin::Pin;

use aiden_remote_host::host_runs::{HostRunCursor, RunPull};
use aiden_remote_host::streams::service::Pull;
use tokio_util::sync::CancellationToken;

use crate::http::Reply;
use crate::sse::{SseCursor, SseTiming, open_cursor_sse_boxed};

struct RunSseCursor(HostRunCursor);

impl SseCursor for RunSseCursor {
    fn pull(&mut self) -> Pull {
        match self.0.pull() {
            RunPull::Frames(frames) => Pull::Frames(frames),
            RunPull::Wait => Pull::Wait,
            RunPull::End => Pull::End,
            RunPull::Abort => Pull::Abort,
        }
    }

    fn changed(&mut self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(HostRunCursor::changed(&mut self.0))
    }

    fn close(&mut self, _finished: bool) {
        self.0.close();
    }

    fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// Opens the run's stream: [`open_run_sse`] is the router's entry point.
pub fn open_run_sse(cursor: HostRunCursor, epoch: String, timing: SseTiming, shutdown: CancellationToken) -> Reply {
    open_cursor_sse_boxed(
        Box::new(RunSseCursor(cursor)),
        timing,
        shutdown,
        None,
        vec![(aiden_remote_host::host_runs::RUN_EPOCH_HEADER.to_owned(), epoch)],
    )
}
