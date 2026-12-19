//! `canvas_read { snapshot: true }`: requesting a downscaled PNG snapshot of the canvas from the
//! window owning the reply (`main/services/design-canvas/canvas-snapshots.ts`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, oneshot};
use uuid::Uuid;

/// IPC channel name sent to the turn's window.
pub const DESIGN_CANVAS_SNAPSHOT_CHANNEL: &str = "designCanvas:snapshot";

/// Payload sent on `designCanvas:snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignCanvasSnapshotRequest {
    /// Correlation id echoed by [`DesignCanvasSnapshots::answer`].
    pub request_id: String,
    /// Chat whose canvas is being captured.
    pub chat_id: String,
}

const PNG_PREFIX: &str = "data:image/png;base64,";
const MAX_PENDING_SNAPSHOTS: usize = 8;

/// A 1024 px PNG is well under this; anything larger is refused.
pub const DESIGN_SNAPSHOT_MAX_CHARS: usize = 4 * 1024 * 1024;

/// Default snapshot request timeout in milliseconds.
pub const DESIGN_SNAPSHOT_TIMEOUT_MS: u64 = 5_000;

/// Validated PNG snapshot returned by the owning window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignSnapshot {
    /// Raw base64 payload (without the `data:image/png;base64,` prefix).
    pub data: String,
    /// Always `"image/png"`.
    pub mime_type: String,
}

/// Kind of generation owner (local desktop window vs remote client).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotOwnerKind {
    /// Local desktop window.
    Window,
    /// Remote client (never captures desktop canvas snapshots).
    Remote,
}

/// Identity of an answering window checked against the pending snapshot request.
#[derive(Debug, Clone)]
pub struct SnapshotOwnerIdentity {
    /// Window / WebContents id.
    pub id: u64,
    /// Document epoch / id.
    pub document_id: String,
    /// Whether the window is destroyed.
    pub is_destroyed: bool,
}

/// Owning window interface for requesting a canvas snapshot (`ChatGenerationOwner`).
pub trait SnapshotOwner: Send + Sync {
    /// Window id (`0` means no local window).
    fn id(&self) -> u64;
    /// Current document id.
    fn document_id(&self) -> &str;
    /// Window vs remote owner kind.
    fn kind(&self) -> SnapshotOwnerKind {
        SnapshotOwnerKind::Window
    }
    /// True once the window is destroyed.
    fn is_destroyed(&self) -> bool;
    /// Delivers the IPC snapshot request to the window.
    fn send(&self, channel: &str, payload: DesignCanvasSnapshotRequest) -> Result<(), String>;
    /// Registers an invalidation callback; returns an unsubscribe function.
    fn on_invalidated(&self, callback: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send>;
}

/// Cooperative cancellation signal for [`DesignCanvasSnapshots::request`].
#[derive(Clone, Default)]
pub struct SnapshotAbortSignal {
    aborted: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl SnapshotAbortSignal {
    /// Creates a new un-aborted signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// Triggers cancellation and wakes waiters.
    pub fn abort(&self) {
        self.aborted.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    /// True if already aborted.
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::Acquire)
    }

    /// Waits until aborted.
    pub async fn cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            if self.is_aborted() {
                return;
            }
            notified.await;
        }
    }
}

struct PendingRequest {
    owner: Arc<dyn SnapshotOwner>,
    tx: Option<oneshot::Sender<Option<DesignSnapshot>>>,
    unsubscribe: Option<Box<dyn FnOnce() + Send>>,
}

impl PendingRequest {
    fn finish(&mut self, snapshot: Option<DesignSnapshot>) {
        if let Some(unsub) = self.unsubscribe.take() {
            unsub();
        }
        if let Some(tx) = self.tx.take() {
            drop(tx.send(snapshot));
        }
    }
}

struct PendingCleanupGuard {
    pending: Arc<Mutex<HashMap<String, PendingRequest>>>,
    request_id: String,
}

impl Drop for PendingCleanupGuard {
    fn drop(&mut self) {
        finish_pending(&self.pending, &self.request_id, None);
    }
}

/// Manages in-flight design canvas snapshot requests from main to renderer windows.
#[derive(Clone)]
pub struct DesignCanvasSnapshots {
    timeout_ms: u64,
    pending: Arc<Mutex<HashMap<String, PendingRequest>>>,
}

impl Default for DesignCanvasSnapshots {
    fn default() -> Self {
        Self::new(DESIGN_SNAPSHOT_TIMEOUT_MS)
    }
}

impl DesignCanvasSnapshots {
    /// Creates a snapshot coordinator with the given timeout in milliseconds.
    pub fn new(timeout_ms: u64) -> Self {
        Self { timeout_ms, pending: Arc::new(Mutex::new(HashMap::new())) }
    }

    /// Requests a canvas snapshot from `owner`; returns `None` if unavailable, remote, aborted,
    /// invalid, or timed out.
    pub async fn request(
        &self,
        chat_id: &str,
        owner: Option<Arc<dyn SnapshotOwner>>,
        signal: Option<SnapshotAbortSignal>,
    ) -> Option<DesignSnapshot> {
        let owner = owner?;
        if owner.kind() == SnapshotOwnerKind::Remote
            || owner.id() == 0
            || owner.is_destroyed()
            || signal.as_ref().is_some_and(SnapshotAbortSignal::is_aborted)
        {
            return None;
        }
        let request_id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if map.len() >= MAX_PENDING_SNAPSHOTS {
                return None;
            }
            map.insert(
                request_id.clone(),
                PendingRequest { owner: Arc::clone(&owner), tx: Some(tx), unsubscribe: None },
            );
        }
        let _cleanup = PendingCleanupGuard { pending: Arc::clone(&self.pending), request_id: request_id.clone() };

        let pending_for_invalid = Arc::clone(&self.pending);
        let id_for_invalid = request_id.clone();
        let unsub = owner.on_invalidated(Box::new(move || {
            finish_pending(&pending_for_invalid, &id_for_invalid, None);
        }));
        let early_unsub = {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = map.get_mut(&request_id) {
                entry.unsubscribe = Some(unsub);
                None
            } else {
                Some(unsub)
            }
        };
        if let Some(unsub) = early_unsub {
            // Already finished during on_invalidated registration.
            unsub();
            return rx.await.ok().flatten();
        }

        let payload = DesignCanvasSnapshotRequest { request_id: request_id.clone(), chat_id: chat_id.to_owned() };
        if owner.send(DESIGN_CANVAS_SNAPSHOT_CHANNEL, payload).is_err() {
            finish_pending(&self.pending, &request_id, None);
            return None;
        }

        let timeout = tokio::time::sleep(Duration::from_millis(self.timeout_ms));
        tokio::pin!(timeout);

        match signal {
            Some(sig) => {
                tokio::select! {
                    res = rx => res.ok().flatten(),
                    () = &mut timeout => {
                        finish_pending(&self.pending, &request_id, None);
                        None
                    }
                    () = sig.cancelled() => {
                        finish_pending(&self.pending, &request_id, None);
                        None
                    }
                }
            }
            None => {
                tokio::select! {
                    res = rx => res.ok().flatten(),
                    () = &mut timeout => {
                        finish_pending(&self.pending, &request_id, None);
                        None
                    }
                }
            }
        }
    }

    /// Delivers the window's snapshot answer (or `None` if off-screen). Returns `false` if the
    /// request does not exist or does not belong to `owner`.
    pub fn answer(&self, request_id: &str, data_url: Option<&str>, owner: &SnapshotOwnerIdentity) -> bool {
        let mut entry = {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let Some(req) = map.get(request_id) else {
                return false;
            };
            if req.owner.id() != owner.id
                || req.owner.document_id() != owner.document_id
                || req.owner.is_destroyed()
                || owner.is_destroyed
            {
                return false;
            }
            match map.remove(request_id) {
                Some(removed) => removed,
                None => return false,
            }
        };
        let snapshot = data_url.and_then(parse_png_data_url);
        entry.finish(snapshot);
        true
    }
}

fn finish_pending(
    pending: &Mutex<HashMap<String, PendingRequest>>,
    request_id: &str,
    snapshot: Option<DesignSnapshot>,
) {
    let removed = {
        let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(request_id)
    };
    if let Some(mut req) = removed {
        req.finish(snapshot);
    }
}

fn parse_png_data_url(data_url: &str) -> Option<DesignSnapshot> {
    if data_url.len() > DESIGN_SNAPSHOT_MAX_CHARS {
        return None;
    }
    let b64 = data_url.strip_prefix(PNG_PREFIX)?;
    if b64.is_empty() || !is_valid_base64_chars(b64) {
        return None;
    }
    Some(DesignSnapshot { data: b64.to_owned(), mime_type: "image/png".to_owned() })
}

/// Matches `^[A-Za-z0-9+/]+=*$`.
fn is_valid_base64_chars(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/') {
        i += 1;
    }
    if i == 0 {
        return false;
    }
    while i < bytes.len() && bytes[i] == b'=' {
        i += 1;
    }
    i == bytes.len()
}
