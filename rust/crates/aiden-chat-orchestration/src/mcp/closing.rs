//! Connections on their way out (`disconnecting` in `main/services/mcp.ts`). A disconnect takes the
//! connection out of use at once and finishes closing it in the background, since a local server
//! may take seconds to stop. The next connection to the same server waits for that, so a restarted
//! server never overlaps the process it replaces.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};

use aiden_mcp::transport::StdioTransport;
use tokio::sync::watch;

use super::lock;

/// Every close still under way, by server.
#[derive(Default)]
pub(super) struct McpClosings(Mutex<HashMap<String, Vec<watch::Receiver<()>>>>);

impl McpClosings {
    /// Runs `closing` for `server_id` in the background. Its first step runs before this returns:
    /// by then the old connection is superseded and nothing new can use it.
    pub(super) async fn start(&self, server_id: &str, closing: impl Future<Output = ()> + Send + 'static) {
        let mut closing = Box::pin(closing);
        if futures_util::poll!(&mut closing).is_ready() {
            return;
        }
        let (closed, waiting) = watch::channel(());
        {
            let mut all = lock(&self.0);
            all.retain(|_, closings| {
                closings.retain(still_closing);
                !closings.is_empty()
            });
            all.entry(server_id.to_owned()).or_default().push(waiting);
        }
        tokio::spawn(async move {
            closing.await;
            drop(closed);
        });
    }

    /// Waits until everything that was closing for `server_id` when this was called has closed.
    pub(super) async fn wait(&self, server_id: &str) {
        let closings = lock(&self.0).get(server_id).cloned().unwrap_or_default();
        settled(closings).await;
    }

    /// [`Self::wait`] for every server.
    pub(super) async fn wait_all(&self) {
        let closings = lock(&self.0).values().flatten().cloned().collect();
        settled(closings).await;
    }
}

/// The closing task owns the sender, so a receiver without one belongs to a finished close.
fn still_closing(closing: &watch::Receiver<()>) -> bool {
    closing.has_changed().is_ok()
}

async fn settled(closings: Vec<watch::Receiver<()>>) {
    for mut closing in closings {
        while closing.changed().await.is_ok() {}
    }
}

/// The local servers one manager started, for a quit that cannot wait for them any longer.
#[derive(Default)]
pub(super) struct StdioServers(Mutex<Vec<Weak<StdioTransport>>>);

impl StdioServers {
    pub(super) fn add(&self, transport: &Arc<StdioTransport>) {
        let mut all = lock(&self.0);
        all.retain(|transport| transport.strong_count() > 0);
        all.push(Arc::downgrade(transport));
    }

    /// Kills every one that is still running. Those already closed are left alone.
    pub(super) fn kill_remaining(&self) {
        let running: Vec<_> = lock(&self.0).iter().filter_map(Weak::upgrade).collect();
        for transport in running {
            transport.kill_now();
        }
    }
}
