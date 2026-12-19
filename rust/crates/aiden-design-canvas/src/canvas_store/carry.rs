//! Carrying a No-workspace chat's canvas pages into a project workspace on attach
//! (`main/services/design-canvas/carry.ts`).
//!
//! Implements [`aiden_chats::application::design::DesignCanvasCarry`] directly on
//! [`DesignCanvasCarryService`] over the real [`DesignCanvasStore`] and [`DesignCanvasViews`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aiden_chats::application::AppResult;
pub use aiden_chats::application::design::{DesignCanvasCarry, DesignCanvasCarryInput, DesignCanvasCarryOutcome};
use aiden_design_core::chat_pages::{ChatPagesFullError, claim_page};
use aiden_design_core::pages::append_canvas_pages;
use aiden_design_core::schema::DesignCanvasLimits;

use crate::canvas_store::liveness::DesignLiveChats;
use crate::canvas_store::store::{
    DesignCanvasStore, DesignCanvasStoreError, DesignCanvasUpdated, UpdateOptions, block_on_sync,
};
use crate::canvas_store::views::DesignCanvasViews;

/// Broadcast callback invoked when carried pages land on the target workspace canvas.
pub type BroadcastCanvasUpdateFn = Arc<dyn Fn(DesignCanvasUpdated) + Send + Sync>;

/// ID generator callback for newly allocated page/frame/comment ids during carry.
pub type NewIdFn = Arc<dyn Fn() -> String + Send + Sync>;

/// Dependencies for [`DesignCanvasCarryService`].
pub struct DesignCanvasCarryDeps {
    /// Real workspace canvas store.
    pub store: Arc<DesignCanvasStore>,
    /// Real workspace canvas views registry.
    pub views: DesignCanvasViews,
    /// Optional broadcast callback on canvas update.
    pub broadcast: Option<BroadcastCanvasUpdateFn>,
    /// ID generator for carried pages/frames/comments.
    pub new_id: NewIdFn,
    /// Optional chat liveness check asked only when target `chatPages` is full.
    pub is_live: Option<DesignLiveChats>,
}

enum CarryUpdateError {
    Stop,
    Store(DesignCanvasStoreError),
}

impl From<DesignCanvasStoreError> for CarryUpdateError {
    fn from(value: DesignCanvasStoreError) -> Self {
        Self::Store(value)
    }
}

/// Real implementation of `createDesignCanvasCarry`.
pub struct DesignCanvasCarryService {
    deps: DesignCanvasCarryDeps,
    runtime: Option<tokio::runtime::Handle>,
}

impl DesignCanvasCarryService {
    /// Creates a new carry service wired to the real store and views.
    pub fn new(deps: DesignCanvasCarryDeps) -> Self {
        let runtime = deps
            .views
            .runtime_handle()
            .or_else(|| deps.store.runtime_handle())
            .or_else(|| tokio::runtime::Handle::try_current().ok());
        Self { deps, runtime }
    }

    /// Attaches a long-lived Tokio runtime handle for the synchronous [`DesignCanvasCarry`] bridge.
    pub fn with_runtime(mut self, handle: tokio::runtime::Handle) -> Self {
        self.runtime = Some(handle);
        self
    }

    /// Async implementation of `carry(input)`.
    pub async fn carry_async(&self, input: &DesignCanvasCarryInput<'_>) -> AppResult<DesignCanvasCarryOutcome> {
        let source = self.deps.store.get(input.from_workspace_id).await.map_err(|e| e.to_string())?;
        if source.frames.is_empty() {
            return Ok(DesignCanvasCarryOutcome::Nothing);
        }
        let path_map: HashMap<String, String> = input.copied.iter().cloned().collect();

        let live_filter: Option<(HashSet<String>, HashSet<String>)> = if let Some(ref is_live_fn) = self.deps.is_live {
            let target = self.deps.store.get(input.to_workspace_id).await.map_err(|e| e.to_string())?;
            let claimed: Vec<String> =
                target.chat_pages.keys().filter(|cid| cid.as_str() != input.chat_id).cloned().collect();
            if claimed.len() >= DesignCanvasLimits::CHAT_PAGES {
                let checked: HashSet<String> = claimed.iter().cloned().collect();
                let live = is_live_fn(claimed, input.to_workspace_id.to_owned()).await?;
                Some((checked, live))
            } else {
                None
            }
        } else {
            None
        };

        let mut outcome = DesignCanvasCarryOutcome::Nothing;
        let mut first_page: Option<String> = None;
        let label = input.label;
        let chat_id = input.chat_id;
        let new_id = Arc::clone(&self.deps.new_id);

        let result = self
            .deps
            .store
            .update_try(
                input.to_workspace_id,
                |target| {
                    let Some(merged) = append_canvas_pages(&target, &source, label, &path_map, || new_id()) else {
                        outcome = DesignCanvasCarryOutcome::TooLarge;
                        return Err(CarryUpdateError::Stop);
                    };
                    let Some(first) = merged.page_ids.first().cloned() else {
                        return Err(CarryUpdateError::Stop);
                    };
                    outcome = DesignCanvasCarryOutcome::Carried;
                    first_page = Some(first.clone());
                    let closure;
                    let is_live_ref: Option<&dyn Fn(&str) -> bool> = match &live_filter {
                        Some((checked, live)) => {
                            closure = |cid: &str| !checked.contains(cid) || live.contains(cid);
                            Some(&closure)
                        }
                        None => None,
                    };
                    match claim_page(&merged.doc, chat_id, &first, is_live_ref) {
                        Ok(claimed) => Ok(claimed),
                        Err(ChatPagesFullError) => Ok(merged.doc),
                    }
                },
                UpdateOptions::default(),
            )
            .await;

        match result {
            Ok(doc) => {
                if let Some(ref broadcast) = self.deps.broadcast {
                    broadcast(DesignCanvasUpdated {
                        workspace_id: input.to_workspace_id.to_owned(),
                        chat_id: input.chat_id.to_owned(),
                        revision: doc.revision,
                        aiden_turn: None,
                        step: None,
                    });
                }
            }
            Err(CarryUpdateError::Stop) => {}
            Err(CarryUpdateError::Store(err)) => return Err(err.to_string()),
        }

        if let Some(page_id) = first_page {
            self.deps
                .views
                .show_page(input.chat_id, input.to_workspace_id, &page_id, None)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(outcome)
    }
}

impl DesignCanvasCarry for DesignCanvasCarryService {
    fn carry(&self, input: &DesignCanvasCarryInput<'_>) -> AppResult<DesignCanvasCarryOutcome> {
        block_on_sync(self.runtime.as_ref(), self.carry_async(input))?
    }
}

/// Factory mirroring `createDesignCanvasCarry(deps)`.
pub fn create_design_canvas_carry(deps: DesignCanvasCarryDeps) -> DesignCanvasCarryService {
    DesignCanvasCarryService::new(deps)
}
