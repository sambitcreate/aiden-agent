//! Renaming canvas pages marked `namedFor` when their chat's title changes
//! (`main/services/design-canvas/title-follow.ts`).
//!
//! Coalesces concurrent follow requests per chat into at most one running pass plus one queued
//! follow-up pass, each re-reading the newest title when it starts. Uses `named_chats` to skip
//! disk reads for chats that have no page made for them, and `update_if_v3` so pre-v3 stores are
//! never migrated on chat renames.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_design_core::chat_pages::follow_chat_title;
use tokio::sync::watch;

use crate::canvas_store::carry::BroadcastCanvasUpdateFn;
use crate::canvas_store::store::{
    BoxFuture, ChatUpdateOptions, DesignCanvasStoreError, DesignCanvasUpdated, DesignChatCanvases,
};

/// Async title reader returning the chat's current title (or `None` when gone).
pub type TitleOfFn = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

/// Error sink for unexpected title-follow failures.
pub type TitleFollowErrorFn = Arc<dyn Fn(String) + Send + Sync>;

/// Dependencies for [`DesignTitleFollowService`].
pub struct DesignTitleFollowDeps {
    /// Chat-scoped canvas store.
    pub canvases: Arc<DesignChatCanvases>,
    /// Reads the chat's current title.
    pub title_of: TitleOfFn,
    /// Broadcasts updates when a page is renamed.
    pub broadcast: BroadcastCanvasUpdateFn,
    /// Optional error callback (unavailable chats/workspaces and no-ops are never reported).
    pub on_error: Option<TitleFollowErrorFn>,
}

struct ChatRunState {
    /// Completion watch for the currently running pass (`false` -> `true` on finish).
    running_tx: watch::Sender<bool>,
    /// Completion watch for the single queued follow-up pass, if any.
    next_tx: Option<watch::Sender<bool>>,
}

struct DriverDropGuard {
    runs: Arc<Mutex<HashMap<String, ChatRunState>>>,
    chat_id: String,
    active: bool,
}

impl Drop for DriverDropGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut map = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.remove(&self.chat_id) {
            entry.running_tx.send_replace(true);
            if let Some(next_tx) = entry.next_tx {
                next_tx.send_replace(true);
            }
        }
    }
}

/// Coalesced chat-title follower (`createDesignTitleFollow`).
#[derive(Clone)]
pub struct DesignTitleFollowService {
    deps: Arc<DesignTitleFollowDeps>,
    runs: Arc<Mutex<HashMap<String, ChatRunState>>>,
}

impl DesignTitleFollowService {
    /// Creates a new title follower.
    pub fn new(deps: DesignTitleFollowDeps) -> Self {
        Self { deps: Arc::new(deps), runs: Arc::new(Mutex::new(HashMap::new())) }
    }

    /// Renames pages made for `chat_id` to its current title. Never returns an error.
    pub async fn follow(&self, chat_id: &str) {
        let (should_drive, mut rx) = {
            let mut map = self.runs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = map.get_mut(chat_id) {
                // Calls behind a running one share the single queued pass.
                if let Some(ref next_tx) = entry.next_tx {
                    (false, next_tx.subscribe())
                } else {
                    let (next_tx, rx) = watch::channel(false);
                    entry.next_tx = Some(next_tx);
                    (false, rx)
                }
            } else {
                let (running_tx, rx) = watch::channel(false);
                map.insert(chat_id.to_owned(), ChatRunState { running_tx, next_tx: None });
                (true, rx)
            }
        };

        if should_drive {
            let svc = self.clone();
            let cid = chat_id.to_owned();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(svc.drive_chat(cid));
            } else {
                svc.drive_chat(cid).await;
                return;
            }
        }

        drop(rx.wait_for(|done| *done).await);
    }

    async fn drive_chat(self, chat_id: String) {
        let mut guard = DriverDropGuard { runs: Arc::clone(&self.runs), chat_id: chat_id.clone(), active: true };
        loop {
            self.run_once(&chat_id).await;
            let keep_going = {
                let mut map = self.runs.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = map.get_mut(&chat_id) {
                    entry.running_tx.send_replace(true);
                    if let Some(next_tx) = entry.next_tx.take() {
                        entry.running_tx = next_tx;
                        true
                    } else {
                        map.remove(&chat_id);
                        false
                    }
                } else {
                    false
                }
            };
            if !keep_going {
                guard.active = false;
                break;
            }
        }
    }

    async fn run_once(&self, chat_id: &str) {
        let Some(title) = (self.deps.title_of)(chat_id.to_owned()).await else {
            return;
        };
        let workspace_id = match self.deps.canvases.workspace_id_of(chat_id).await {
            Ok(Some(ws)) => ws,
            Ok(None) => return,
            Err(err) => {
                if !err.is_unavailable()
                    && let Some(ref on_error) = self.deps.on_error
                {
                    on_error(err.to_string());
                }
                return;
            }
        };
        if let Some(named) = self.deps.canvases.named_chats(&workspace_id)
            && !named.contains(chat_id)
        {
            return;
        }
        let cid = chat_id.to_owned();
        let nothing_marker = "__aiden_nothing_to_rename__";
        let result = self
            .deps
            .canvases
            .update_if_v3_try(
                chat_id,
                move |current| {
                    let next = follow_chat_title(&current, &cid, &title);
                    if next == current {
                        Err(DesignCanvasStoreError::BeforeWrite(nothing_marker.to_owned()))
                    } else {
                        Ok(next)
                    }
                },
                ChatUpdateOptions { workspace_id: Some(workspace_id), ..Default::default() },
            )
            .await;

        match result {
            Ok(Some(updated)) => {
                (self.deps.broadcast)(DesignCanvasUpdated {
                    workspace_id: updated.workspace_id,
                    chat_id: chat_id.to_owned(),
                    revision: updated.doc.revision,
                    aiden_turn: None,
                    step: None,
                });
            }
            Ok(None) => {}
            Err(DesignCanvasStoreError::BeforeWrite(msg)) if msg == nothing_marker => {}
            Err(err) if err.is_unavailable() => {}
            Err(err) => {
                if let Some(ref on_error) = self.deps.on_error {
                    on_error(err.to_string());
                }
            }
        }
    }
}

/// Factory mirroring `createDesignTitleFollow(deps)`.
pub fn create_design_title_follow(deps: DesignTitleFollowDeps) -> DesignTitleFollowService {
    DesignTitleFollowService::new(deps)
}
