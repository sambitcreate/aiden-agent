//! Sequential per-card offscreen snapshot queue
//! (`main/services/design-canvas/components/component-snapshot-queue.ts`).
//!
//! Runs at global concurrency 1 with bounded queue depth (24) and zero retained
//! PNG buffers. Supersedence is keyed per `(workspace_id, sender_id, frame_id)`
//! so two windows on the same workspace never ping-pong-abort each other.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::component_frame::{ComponentSnapshotError, ComponentSnapshotResult};
use aiden_design_core::design_app::DesignAppPhase;
use tokio::sync::oneshot;

use super::common::{CancellationToken, DesignBoardSnapshot};

/// Maximum queued jobs waiting behind the 1 active capture; oldest drops as `Superseded`.
pub const COMPONENT_SNAPSHOT_MAX_QUEUED: usize = 24;

/// Boxed future helper.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Render request handed to the offscreen renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentSnapshotRenderRequest {
    /// Card mount URL (`http://127.0.0.1:<port>/__aiden/card?...`).
    pub url: String,
    /// Board loopback origin.
    pub origin: String,
    /// Viewport width in CSS px.
    pub width: i64,
    /// Viewport height in CSS px.
    pub height: i64,
    /// App colour scheme (`"light"` or `"dark"`).
    pub app_scheme: String,
    /// Optional per-card frame colour scheme override (`"light"` or `"dark"`).
    pub color_scheme: Option<String>,
}

/// Failure reason returned by the offscreen renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentSnapshotRenderFailure {
    /// Encoded PNG exceeded size limit.
    TooLarge,
    /// Render timed out.
    Timeout,
    /// Render produced empty image (e.g. aborted).
    Empty,
    /// Render failed or threw an error.
    Failed,
}

/// Output from the offscreen renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentSnapshotRenderResult {
    /// Successful capture.
    Ok {
        /// PNG data URL.
        data_url: String,
        /// Captured pixel width.
        width: i64,
        /// Captured pixel height.
        height: i64,
        /// Encoded byte count.
        bytes: usize,
    },
    /// Failed capture.
    Err {
        /// Failure reason.
        reason: ComponentSnapshotRenderFailure,
    },
}

/// Outcome of the pre-render `verify_running` check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentSnapshotVerifyStatus {
    /// Board is still running on the expected origin.
    Ok,
    /// Board stopped before render started.
    AppNotRunning,
    /// Board/workspace is unavailable.
    Unavailable,
}

/// Render callback invoked sequentially for each snapshot job.
pub type SnapshotRenderFn = Arc<
    dyn Fn(ComponentSnapshotRenderRequest, CancellationToken) -> BoxFuture<ComponentSnapshotRenderResult> + Send + Sync,
>;

/// Pre-render board liveness check callback.
pub type VerifyRunningFn = Arc<dyn Fn() -> BoxFuture<ComponentSnapshotVerifyStatus> + Send + Sync>;

/// Optional pre-render settle hook (e.g. awaiting SW clearSettled).
pub type BeforeRenderFn = Arc<dyn Fn() -> BoxFuture<()> + Send + Sync>;

/// Input describing one component snapshot capture job.
pub struct ComponentSnapshotJobInput {
    /// Workspace id.
    pub workspace_id: String,
    /// Owning app root.
    pub app_root: String,
    /// Component card frame id.
    pub frame_id: String,
    /// Originating desktop window sender id.
    pub sender_id: u64,
    /// Board loopback origin.
    pub origin: String,
    /// Full card URL.
    pub url: String,
    /// Viewport width.
    pub width: i64,
    /// Viewport height.
    pub height: i64,
    /// App scheme (`"light"` or `"dark"`).
    pub app_scheme: String,
    /// Optional per-frame scheme override (`"light"` or `"dark"`).
    pub color_scheme: Option<String>,
    /// Re-checked right before rendering.
    pub verify_running: VerifyRunningFn,
    /// Optional pre-load hook invoked strictly after `verify_running`.
    pub before_render: Option<BeforeRenderFn>,
}

/// Live queue occupancy snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentSnapshotQueueStats {
    /// 0 or 1 active capture.
    pub active: usize,
    /// Number of waiting queued jobs (at most 24).
    pub queued: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CancelReason {
    Superseded,
    Canceled,
}

impl CancelReason {
    fn into_error(self) -> ComponentSnapshotError {
        match self {
            Self::Superseded => ComponentSnapshotError::Superseded,
            Self::Canceled => ComponentSnapshotError::Canceled,
        }
    }
}

struct QueuedEntry {
    id: u64,
    job: ComponentSnapshotJobInput,
    tx: Option<oneshot::Sender<ComponentSnapshotResult>>,
    cancel_reason: Option<CancelReason>,
    token: CancellationToken,
}

impl QueuedEntry {
    fn settle(&mut self, result: ComponentSnapshotResult) {
        if let Some(tx) = self.tx.take() {
            let _ignored = tx.send(result);
        }
    }

    fn is_settled(&self) -> bool {
        self.tx.is_none()
    }
}

struct ActiveMeta {
    id: u64,
    workspace_id: String,
    app_root: String,
    frame_id: String,
    sender_id: u64,
    cancel_reason: Option<CancelReason>,
    token: CancellationToken,
}

struct QueueState {
    next_id: u64,
    queue: VecDeque<QueuedEntry>,
    active: Option<ActiveMeta>,
    pumping: bool,
    disposed: bool,
    running_boards: HashMap<String, String>,
}

fn board_key(workspace_id: &str, app_root: &str) -> String {
    format!("{workspace_id}\0{app_root}")
}

/// Concurrency-1 offscreen component snapshot queue (`ComponentSnapshotQueue`).
#[derive(Clone)]
pub struct ComponentSnapshotQueue {
    render: SnapshotRenderFn,
    state: Arc<Mutex<QueueState>>,
}

/// Create a new [`ComponentSnapshotQueue`] backed by `render`.
pub fn create_component_snapshot_queue(render: SnapshotRenderFn) -> ComponentSnapshotQueue {
    ComponentSnapshotQueue {
        render,
        state: Arc::new(Mutex::new(QueueState {
            next_id: 1,
            queue: VecDeque::new(),
            active: None,
            pumping: false,
            disposed: false,
            running_boards: HashMap::new(),
        })),
    }
}

impl ComponentSnapshotQueue {
    fn cancel_matching(
        guard: &mut QueueState,
        predicate: impl Fn(&str, &str, &str, u64) -> bool,
        reason: CancelReason,
    ) {
        let mut kept = VecDeque::with_capacity(guard.queue.len());
        while let Some(mut entry) = guard.queue.pop_front() {
            if predicate(&entry.job.workspace_id, &entry.job.app_root, &entry.job.frame_id, entry.job.sender_id) {
                entry.cancel_reason = Some(reason);
                entry.token.cancel();
                entry.settle(ComponentSnapshotResult::Err { error: reason.into_error() });
            } else {
                kept.push_back(entry);
            }
        }
        guard.queue = kept;

        if let Some(ref mut active) = guard.active
            && predicate(&active.workspace_id, &active.app_root, &active.frame_id, active.sender_id)
        {
            if active.cancel_reason.is_none() {
                active.cancel_reason = Some(reason);
            }
            active.token.cancel();
        }
    }

    fn spawn_drain_if_needed(&self) {
        let should_spawn = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            if guard.pumping || guard.disposed || guard.queue.is_empty() {
                false
            } else {
                guard.pumping = true;
                true
            }
        };
        if !should_spawn {
            return;
        }

        let this = self.clone();
        tokio::spawn(async move {
            this.drain_loop().await;
        });
    }

    async fn drain_loop(self) {
        loop {
            let next_entry = {
                let Ok(mut guard) = self.state.lock() else {
                    return;
                };
                match guard.queue.pop_front() {
                    Some(mut entry) => {
                        if entry.is_settled() {
                            continue;
                        }
                        if guard.disposed || entry.cancel_reason.is_some() {
                            let err = entry
                                .cancel_reason
                                .map(CancelReason::into_error)
                                .unwrap_or(ComponentSnapshotError::Canceled);
                            entry.settle(ComponentSnapshotResult::Err { error: err });
                            continue;
                        }
                        guard.active = Some(ActiveMeta {
                            id: entry.id,
                            workspace_id: entry.job.workspace_id.clone(),
                            app_root: entry.job.app_root.clone(),
                            frame_id: entry.job.frame_id.clone(),
                            sender_id: entry.job.sender_id,
                            cancel_reason: None,
                            token: entry.token.clone(),
                        });
                        Some(entry)
                    }
                    None => {
                        guard.pumping = false;
                        None
                    }
                }
            };

            let Some(mut entry) = next_entry else {
                // Re-check once in case an enqueue arrived right before pumping was cleared.
                self.spawn_drain_if_needed();
                return;
            };

            let entry_id = entry.id;
            let token = entry.token.clone();

            let check_aborted = || -> Option<ComponentSnapshotError> {
                let guard = self.state.lock().ok()?;
                let active_reason = guard.active.as_ref().filter(|a| a.id == entry_id).and_then(|a| a.cancel_reason);
                if let Some(reason) = active_reason {
                    return Some(reason.into_error());
                }
                if token.is_cancelled() || guard.disposed {
                    return Some(ComponentSnapshotError::Canceled);
                }
                None
            };

            let result = 'run: {
                let verify = (entry.job.verify_running)().await;
                if let Some(err) = check_aborted() {
                    break 'run ComponentSnapshotResult::Err { error: err };
                }
                match verify {
                    ComponentSnapshotVerifyStatus::Ok => {}
                    ComponentSnapshotVerifyStatus::AppNotRunning => {
                        break 'run ComponentSnapshotResult::Err { error: ComponentSnapshotError::AppNotRunning };
                    }
                    ComponentSnapshotVerifyStatus::Unavailable => {
                        break 'run ComponentSnapshotResult::Err { error: ComponentSnapshotError::Unavailable };
                    }
                }

                if let Some(ref before) = entry.job.before_render {
                    before().await;
                    if let Some(err) = check_aborted() {
                        break 'run ComponentSnapshotResult::Err { error: err };
                    }
                }

                let req = ComponentSnapshotRenderRequest {
                    url: entry.job.url.clone(),
                    origin: entry.job.origin.clone(),
                    width: entry.job.width,
                    height: entry.job.height,
                    app_scheme: entry.job.app_scheme.clone(),
                    color_scheme: entry.job.color_scheme.clone(),
                };
                let rendered = (self.render)(req, token.clone()).await;
                if let Some(err) = check_aborted() {
                    break 'run ComponentSnapshotResult::Err { error: err };
                }

                match rendered {
                    ComponentSnapshotRenderResult::Ok { data_url, width, height, bytes } => {
                        ComponentSnapshotResult::Ok {
                            data_url,
                            origin: entry.job.origin.clone(),
                            viewport: AppViewport { width: entry.job.width, height: entry.job.height },
                            app_scheme: entry.job.app_scheme.clone(),
                            frame_dark: entry.job.color_scheme.as_deref() == Some("dark"),
                            width,
                            height,
                            bytes,
                        }
                    }
                    ComponentSnapshotRenderResult::Err { reason } => {
                        let error = match reason {
                            ComponentSnapshotRenderFailure::TooLarge => ComponentSnapshotError::TooLarge,
                            ComponentSnapshotRenderFailure::Timeout => ComponentSnapshotError::Timeout,
                            ComponentSnapshotRenderFailure::Empty | ComponentSnapshotRenderFailure::Failed => {
                                ComponentSnapshotError::Failed
                            }
                        };
                        ComponentSnapshotResult::Err { error }
                    }
                }
            };

            if let Ok(mut guard) = self.state.lock()
                && guard.active.as_ref().is_some_and(|a| a.id == entry_id)
            {
                guard.active = None;
            }
            entry.settle(result);
        }
    }

    /// Enqueue a snapshot capture job and await its result.
    ///
    /// Note: synchronous queueing, supersedence, and cap eviction happen immediately before
    /// returning the receiver future so callers spawning/polling multiple jobs observe exact
    /// FIFO ordering and immediate `stats()` updates.
    pub fn enqueue(&self, job: ComponentSnapshotJobInput) -> BoxFuture<ComponentSnapshotResult> {
        let rx_opt = {
            let Ok(mut guard) = self.state.lock() else {
                return Box::pin(async { ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled } });
            };
            if guard.disposed {
                return Box::pin(async { ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled } });
            }

            // R2-M1: supersede per (workspaceId, senderId, frameId)
            let ws = job.workspace_id.clone();
            let sid = job.sender_id;
            let fid = job.frame_id.clone();
            Self::cancel_matching(&mut guard, |w, _a, f, s| w == ws && s == sid && f == fid, CancelReason::Superseded);

            // Enforce bounded queue depth (24): prefer evicting same sender's oldest job first.
            while guard.queue.len() >= COMPONENT_SNAPSHOT_MAX_QUEUED {
                let drop_idx = guard.queue.iter().position(|e| e.job.sender_id == job.sender_id).unwrap_or(0);
                if let Some(mut dropped) = guard.queue.remove(drop_idx) {
                    dropped.cancel_reason = Some(CancelReason::Superseded);
                    dropped.token.cancel();
                    dropped.settle(ComponentSnapshotResult::Err { error: ComponentSnapshotError::Superseded });
                } else {
                    break;
                }
            }

            let id = guard.next_id;
            guard.next_id += 1;
            let (tx, rx) = oneshot::channel();
            guard.queue.push_back(QueuedEntry {
                id,
                job,
                tx: Some(tx),
                cancel_reason: None,
                token: CancellationToken::new(),
            });
            Some(rx)
        };

        self.spawn_drain_if_needed();

        Box::pin(async move {
            match rx_opt {
                Some(rx) => {
                    rx.await.unwrap_or(ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled })
                }
                None => ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled },
            }
        })
    }

    /// Cancel all queued and active jobs for `workspace_id`.
    pub fn cancel_workspace(&self, workspace_id: &str) {
        if let Ok(mut guard) = self.state.lock() {
            Self::cancel_matching(&mut guard, |w, _, _, _| w == workspace_id, CancelReason::Canceled);
            let prefix = format!("{workspace_id}\0");
            guard.running_boards.retain(|k, _| !k.starts_with(&prefix));
        }
    }

    /// Cancel all queued and active jobs for `(workspace_id, app_root)`.
    pub fn cancel_board(&self, workspace_id: &str, app_root: &str) {
        if let Ok(mut guard) = self.state.lock() {
            Self::cancel_matching(&mut guard, |w, a, _, _| w == workspace_id && a == app_root, CancelReason::Canceled);
            guard.running_boards.remove(&board_key(workspace_id, app_root));
        }
    }

    /// Cancel all queued and active jobs originating from `sender_id`.
    pub fn cancel_sender(&self, sender_id: u64) {
        if let Ok(mut guard) = self.state.lock() {
            Self::cancel_matching(&mut guard, |_, _, _, s| s == sender_id, CancelReason::Canceled);
        }
    }

    /// Sender-scoped frame cancellation (`M4`).
    pub fn cancel_frames(&self, workspace_id: &str, sender_id: u64, frame_ids: Option<&HashSet<String>>) {
        if let Ok(mut guard) = self.state.lock() {
            Self::cancel_matching(
                &mut guard,
                |w, _, f, s| w == workspace_id && s == sender_id && frame_ids.is_none_or(|ids| ids.contains(f)),
                CancelReason::Canceled,
            );
        }
    }

    /// Synchronize tracked running boards against `snapshot`, canceling jobs on stopped/restarted/disappeared boards.
    pub fn sync_board_status(&self, snapshot: &DesignBoardSnapshot) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        let mut seen_roots = HashSet::new();
        for board in &snapshot.boards {
            seen_roots.insert(board.app_root.clone());
            let key = board_key(&snapshot.workspace_id, &board.app_root);
            let next_run = match (board.phase, board.origin.as_deref()) {
                (DesignAppPhase::Running, Some(origin)) if !origin.is_empty() => {
                    Some(format!("{origin}#{}", board.since))
                }
                _ => None,
            };
            let prev_run = guard.running_boards.get(&key).cloned();
            match next_run {
                None => {
                    guard.running_boards.remove(&key);
                    Self::cancel_matching(
                        &mut guard,
                        |w, a, _, _| w == snapshot.workspace_id && a == board.app_root,
                        CancelReason::Canceled,
                    );
                }
                Some(run) => {
                    if let Some(prev) = prev_run
                        && prev != run
                    {
                        Self::cancel_matching(
                            &mut guard,
                            |w, a, _, _| w == snapshot.workspace_id && a == board.app_root,
                            CancelReason::Canceled,
                        );
                    }
                    guard.running_boards.insert(key, run);
                }
            }
        }

        let prefix = format!("{}\0", snapshot.workspace_id);
        let disappeared: Vec<String> = guard
            .running_boards
            .keys()
            .filter_map(|k| {
                let app_root = k.strip_prefix(&prefix)?;
                (!seen_roots.contains(app_root)).then(|| app_root.to_owned())
            })
            .collect();
        for app_root in disappeared {
            guard.running_boards.remove(&board_key(&snapshot.workspace_id, &app_root));
            Self::cancel_matching(
                &mut guard,
                |w, a, _, _| w == snapshot.workspace_id && a == app_root,
                CancelReason::Canceled,
            );
        }
    }

    /// Dispose the queue and cancel all active/queued jobs.
    pub fn dispose(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.disposed = true;
            guard.running_boards.clear();
            Self::cancel_matching(&mut guard, |_, _, _, _| true, CancelReason::Canceled);
        }
    }

    /// Return current active and queued counts.
    pub fn stats(&self) -> ComponentSnapshotQueueStats {
        self.state
            .lock()
            .map(|g| ComponentSnapshotQueueStats { active: usize::from(g.active.is_some()), queued: g.queue.len() })
            .unwrap_or(ComponentSnapshotQueueStats { active: 0, queued: 0 })
    }
}
