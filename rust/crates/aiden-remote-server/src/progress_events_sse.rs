//! The live chat-progress reply (`GET /chats/{id}/progress/events`,
//! `AidenRemoteChatProgressService::openEvents`).
//!
//! The progress service owns the snapshot revisions, the per-device stream caps and the resumable
//! cursors; this adapter hands its cursor to the shared SSE pump and sets the protocol's
//! `aiden-progress-resumed` header.

use std::future::Future;
use std::pin::Pin;

use aiden_json::Value;
use aiden_remote_host::HostResult;
use aiden_remote_host::chat_progress::{ChatProgressService, ProgressCursor, ProgressPull};
use aiden_remote_host::ports::ChatProgressPort;
use aiden_remote_host::streams::service::Pull;
use aiden_remote_host::util::BoxFut;
use tokio_util::sync::CancellationToken;

use crate::http::Reply;
use crate::sse::{SseCursor, SseTiming, open_cursor_sse_demand};

/// The router's [`ChatProgressPort`] over a host's [`ChatProgressService`]: the desktop and
/// `aiden serve` wire the same adapter, so `/chats/{id}/tasks` and the progress SSE route read
/// the projection the running turns publish into.
pub struct ServiceProgressPort {
    /// The projection and its live streams.
    pub service: std::sync::Arc<ChatProgressService>,
}

impl ChatProgressPort for ServiceProgressPort {
    fn task_snapshot<'a>(&'a self, device_id: &'a str, chat_id: &'a str) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async move { self.service.task_snapshot(device_id, chat_id).await.map(Some) })
    }

    fn open_stream<'a>(
        &'a self,
        device_id: &'a str,
        chat_id: &'a str,
        grants: &'a [aiden_remote_proto::Capability],
        after: u64,
        epoch: Option<&'a str>,
    ) -> BoxFut<'a, HostResult<Option<Box<dyn ProgressCursor>>>> {
        Box::pin(async move {
            let stream = self.service.open_events(device_id, chat_id, grants, after, epoch).await?;
            Ok(Some(Box::new(stream) as Box<dyn ProgressCursor>))
        })
    }
}

struct ProgressSseCursor(Box<dyn ProgressCursor>);

impl SseCursor for ProgressSseCursor {
    fn pull(&mut self) -> Pull {
        match self.0.pull() {
            ProgressPull::Frames(frames) => Pull::Frames(frames),
            ProgressPull::Wait => Pull::Wait,
            ProgressPull::Abort => Pull::Abort,
        }
    }

    fn changed(&mut self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        self.0.changed()
    }

    fn close(&mut self, _finished: bool) {
        self.0.close();
    }

    fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// The reply for one progress subscription.
pub fn open_progress_sse(cursor: Box<dyn ProgressCursor>, timing: SseTiming, shutdown: CancellationToken) -> Reply {
    let resumed = cursor.resumed();
    open_cursor_sse_demand(
        Box::new(ProgressSseCursor(cursor)),
        timing,
        shutdown,
        None,
        vec![("aiden-progress-resumed".to_owned(), if resumed { "true" } else { "false" }.to_owned())],
    )
}
