//! The stderr of a stdio MCP server: read as a stream, framed and redacted, never inherited.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_shared::stderr_diagnostics::{DEFAULT_STDERR_MAX_BUFFER_BYTES, StderrDiagnosticFramer, StderrTail};
use tokio::io::AsyncReadExt as _;
use tokio::sync::watch;

use crate::rpc::{McpError, Transport};

/// The stderr attached to a failed connection (`attachMcpTransportStderr`).
const ERROR_TAIL_BYTES: usize = 2_048;
/// How long a failed connection waits for the last stderr bytes. A helper outside the process
/// group can hold the pipe open for longer.
const DRAIN: Duration = Duration::from_millis(250);

/// Sees each redacted stderr record of a server.
pub type StderrRecordObserver = Arc<dyn Fn(&str) + Send + Sync>;

/// One server's stderr. Only redacted records are kept.
pub(crate) struct ServerStderr {
    framer: Mutex<StderrDiagnosticFramer>,
    tail: Arc<Mutex<StderrTail>>,
    ended: watch::Sender<bool>,
}

impl ServerStderr {
    pub(crate) fn new(on_record: Option<StderrRecordObserver>) -> Arc<Self> {
        let tail = Arc::new(Mutex::new(StderrTail::new(DEFAULT_STDERR_MAX_BUFFER_BYTES)));
        let records = Arc::clone(&tail);
        let framer = Mutex::new(StderrDiagnosticFramer::new(move |record| {
            records.lock().unwrap_or_else(PoisonError::into_inner).push(&record);
            if let Some(observer) = &on_record {
                observer(&record);
            }
        }));
        Arc::new(Self { framer, tail, ended: watch::channel(true).0 })
    }

    /// Read until the pipe ends. Reading never stops early: a closed pipe would kill the server.
    pub(crate) fn read(self: &Arc<Self>, mut pipe: tokio::process::ChildStderr) {
        self.ended.send_replace(false);
        let stderr = Arc::clone(self);
        tokio::spawn(async move {
            let mut buffer = vec![0u8; 8 * 1024];
            while let Ok(read) = pipe.read(&mut buffer).await {
                if read == 0 {
                    break;
                }
                stderr.framer.lock().unwrap_or_else(PoisonError::into_inner).push_bytes(&buffer[..read]);
            }
            stderr.framer.lock().unwrap_or_else(PoisonError::into_inner).flush();
            stderr.ended.send_replace(true);
        });
    }

    /// Returns once the last record was flushed, or after [`DRAIN`].
    pub(crate) async fn drained(&self) {
        let mut ended = self.ended.subscribe();
        // Either way the records are whatever arrived in time.
        drop(tokio::time::timeout(DRAIN, ended.wait_for(|ended| *ended)).await);
    }

    /// The redacted tail, once the stream ended or [`DRAIN`] passed.
    pub(crate) async fn tail(&self) -> Option<String> {
        self.drained().await;
        let tail = self.tail.lock().unwrap_or_else(PoisonError::into_inner);
        let text = tail.last(DEFAULT_STDERR_MAX_BUFFER_BYTES).trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

/// `attachMcpTransportStderr`: a failed connection says what the server printed.
pub(crate) async fn attach_stderr(error: McpError, transport: &dyn Transport) -> McpError {
    let Some(tail) = transport.stderr_tail().await else { return error };
    let tail = &tail[tail.ceil_char_boundary(tail.len().saturating_sub(ERROR_TAIL_BYTES))..];
    if error.message().contains(tail) {
        return error;
    }
    let message = format!("{}\nMCP server stderr:\n{tail}", error.message());
    error.with_message(message)
}
