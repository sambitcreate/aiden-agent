//! The time limits of one accepted connection (`main/services/http-server-guards.ts`): a request
//! head must arrive within the request limit of its first byte while an idle connection may wait
//! longer, a body has the request limit as a whole, and an upload its route let through may take
//! as long as it needs while bytes keep coming.

use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use http_body_util::BodyExt as _;
use hyper::body::{Body, Bytes, Frame, Incoming, SizeHint};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{ListenerOptions, ResponseBody};
use crate::router::BodySource;

/// Where a connection is between two requests.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Head {
    /// Nothing of the next request has arrived.
    Idle,
    /// A request head began to arrive then. A new connection counts as one, so that a silent
    /// peer does not hold a place for the whole idle time.
    Arriving(Instant),
    /// This many requests are being answered, with limits of their own for their bodies. More than one
    /// when the rest of a refused upload is still taken as the next request begins.
    Answering(usize),
}

/// Watches one connection's request heads and its uploads.
pub(super) struct ConnectionWatch {
    head: Mutex<Head>,
    changed: Notify,
    /// Cancelled when an upload stopped sending: the connection is closed without an answer.
    stalled: CancellationToken,
}

impl ConnectionWatch {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            head: Mutex::new(Head::Arriving(Instant::now())),
            changed: Notify::new(),
            stalled: CancellationToken::new(),
        })
    }

    fn head(&self) -> Head {
        *self.head.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, head: Head) {
        *self.head.lock().unwrap_or_else(PoisonError::into_inner) = head;
        self.changed.notify_one();
    }

    /// Whether an upload stopped sending, so that this connection gets no further answer.
    pub(super) fn is_stalled(&self) -> bool {
        self.stalled.is_cancelled()
    }

    fn bytes_arrived(&self) {
        if self.head() == Head::Idle {
            self.set(Head::Arriving(Instant::now()));
        }
    }

    /// A request head is complete. The connection is idle again once the request's body and its
    /// answer are both dropped.
    pub(super) fn answering(self: &Arc<Self>) -> Arc<Answering> {
        let mut head = self.head.lock().unwrap_or_else(PoisonError::into_inner);
        *head = Head::Answering(if let Head::Answering(open) = *head { open + 1 } else { 1 });
        drop(head);
        self.changed.notify_one();
        Arc::new(Answering(Arc::clone(self)))
    }

    fn answered(&self) {
        let mut head = self.head.lock().unwrap_or_else(PoisonError::into_inner);
        *head = match *head {
            Head::Answering(open) if open > 1 => Head::Answering(open - 1),
            _ => Head::Idle,
        };
        drop(head);
        self.changed.notify_one();
    }

    /// Ends when the connection must be closed: a head took longer than `limit`, or an upload stalled.
    pub(super) async fn expired(&self, limit: Duration) {
        loop {
            let head = self.head();
            let overdue = async {
                match head {
                    Head::Arriving(since) => tokio::time::sleep_until(since + limit).await,
                    Head::Idle | Head::Answering(_) => std::future::pending().await,
                }
            };
            tokio::select! {
                () = self.stalled.cancelled() => return,
                () = overdue => {
                    if self.head() == head {
                        return;
                    }
                }
                () = self.changed.notified() => {}
            }
        }
    }
}

/// One request being answered.
pub(super) struct Answering(Arc<ConnectionWatch>);

impl Answering {
    pub(super) fn watch(&self) -> &Arc<ConnectionWatch> {
        &self.0
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        self.0.answered();
    }
}

/// An answer's body that ends its [`Answering`] once it was handed over.
pub(super) struct AnswerBody {
    pub(super) body: ResponseBody,
    pub(super) _answering: Arc<Answering>,
}

impl Body for AnswerBody {
    type Data = Bytes;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// The socket, telling the watch when bytes arrive.
pub(super) struct WatchedIo<I> {
    pub(super) io: I,
    pub(super) watch: Arc<ConnectionWatch>,
}

impl<I: AsyncRead + Unpin> AsyncRead for WatchedIo<I> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.io).poll_read(cx, buf))?;
        if buf.filled().len() > before {
            self.watch.bytes_arrived();
        }
        Poll::Ready(Ok(()))
    }
}

impl<I: AsyncWrite + Unpin> AsyncWrite for WatchedIo<I> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.io).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }
}

/// A request body read from the socket.
pub(super) struct IncomingBody {
    body: Option<Incoming>,
    /// The limit on the whole body.
    total: Duration,
    /// The limit without a new byte, once the route let a long upload through.
    stall: Duration,
    long_upload: bool,
    answering: Arc<Answering>,
}

impl IncomingBody {
    pub(super) fn new(body: Incoming, options: &ListenerOptions, answering: Arc<Answering>) -> Self {
        Self {
            body: Some(body),
            total: options.request_timeout,
            stall: options.upload_stall_timeout,
            long_upload: false,
            answering,
        }
    }

    /// The next piece, or `None` at the end. A long upload that stops sending closes the connection.
    async fn next(&self, body: &mut Incoming) -> HostResult<Option<Bytes>> {
        loop {
            let frame = if self.long_upload {
                let Ok(frame) = tokio::time::timeout(self.stall, body.frame()).await else {
                    self.answering.0.stalled.cancel();
                    return Err(timed_out());
                };
                frame
            } else {
                body.frame().await
            };
            let Some(frame) = frame else { return Ok(None) };
            let frame = frame.map_err(|_| crate::http::invalid("The request body could not be read."))?;
            if let Ok(data) = frame.into_data() {
                return Ok(Some(data));
            }
        }
    }

    async fn collect(&self, body: &mut Incoming, limit: usize) -> HostResult<Vec<u8>> {
        let mut out = Vec::new();
        while let Some(data) = self.next(body).await? {
            if out.len() + data.len() > limit {
                return Err(HostError::service(
                    aiden_remote_proto::ErrorCode::PayloadTooLarge,
                    "The request body is too large.",
                    413,
                ));
            }
            out.extend_from_slice(&data);
        }
        Ok(out)
    }
}

fn timed_out() -> HostError {
    crate::http::invalid("The request body timed out.")
}

impl BodySource for IncomingBody {
    fn read(&mut self, limit: usize) -> BoxFut<'_, HostResult<Vec<u8>>> {
        Box::pin(async move {
            let Some(mut body) = self.body.take() else { return Ok(Vec::new()) };
            if self.long_upload {
                return self.collect(&mut body, limit).await;
            }
            tokio::time::timeout(self.total, self.collect(&mut body, limit)).await.map_err(|_| timed_out())?
        })
    }

    fn allow_long_upload(&mut self) {
        self.long_upload = true;
    }
}

impl Drop for IncomingBody {
    /// A request refused before its body was read: what the client still sends is taken and thrown
    /// away for as long as a request may last (Node's `req._dump()`). Closing at once would reset
    /// the connection, and a client still sending would never see why it was refused.
    fn drop(&mut self) {
        let Some(mut body) = self.body.take().filter(|body| !body.is_end_stream()) else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let (limit, answering) = (self.total, Arc::clone(&self.answering));
        runtime.spawn(async move {
            let _drained = tokio::time::timeout(limit, async { while let Some(Ok(_)) = body.frame().await {} }).await;
            drop(answering);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rest of a refused upload can end just after the next request began: that one is then still
    /// being answered, and its long upload must not be cut as a slow head.
    #[tokio::test(start_paused = true)]
    async fn a_request_is_not_cut_because_the_one_before_it_ended_late() {
        let watch = ConnectionWatch::new();
        let refused = watch.answering();
        let upload = watch.answering();
        drop(refused);
        watch.bytes_arrived();
        let limit = Duration::from_secs(30);
        assert!(tokio::time::timeout(limit * 2, watch.expired(limit)).await.is_err(), "the upload goes on");
        drop(upload);
        watch.bytes_arrived();
        assert!(tokio::time::timeout(limit * 2, watch.expired(limit)).await.is_ok(), "a slow head is cut");
    }
}
