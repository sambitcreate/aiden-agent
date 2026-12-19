//! Follow-up claim pass when a design turn's write encountered a full `chatPages` map
//! (`main/services/design-canvas/lazy-claim.ts`).

use std::collections::HashSet;
use std::sync::Arc;

use aiden_design_core::chat_pages::{lazy_claim_needs_room, with_lazy_claim};
use aiden_design_core::schema::DesignCanvas;

use crate::canvas_store::carry::BroadcastCanvasUpdateFn;
use crate::canvas_store::liveness::DesignLiveChats;
use crate::canvas_store::store::{
    BeforeWriteHook, BoxFuture, ChatUpdateOptions, DesignCanvasStoreError, DesignCanvasUpdated, DesignChatCanvases,
};

/// Input for [`claim_with_room`].
pub struct ClaimWithRoomInput<'a> {
    /// Chat claiming the page.
    pub chat_id: &'a str,
    /// Workspace whose canvas was written.
    pub workspace_id: &'a str,
    /// Page the write landed on (`None` if none).
    pub page_id: Option<&'a str>,
    /// Document saved by the preceding write.
    pub saved: &'a DesignCanvas,
    /// Chat-scoped canvas store.
    pub store: &'a DesignChatCanvases,
    /// Optional chat liveness check to evict gone chats from `chatPages`.
    pub is_live: Option<DesignLiveChats>,
    /// Broadcast callback on claim write.
    pub broadcast: BroadcastCanvasUpdateFn,
    /// Optional ownership fence checked on the workspace chain right before writing.
    pub still_owned: Option<Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync>>,
}

/// If `chatPages` was full and `chat_id` still has no claim, asks `is_live` which claimed chats are
/// live and claims `page_id` in a follow-up write if evicting gone chats frees a slot.
pub async fn claim_with_room(input: ClaimWithRoomInput<'_>) {
    let Some(is_live_fn) = input.is_live else {
        return;
    };
    let Some(page_id) = input.page_id else {
        return;
    };
    if !lazy_claim_needs_room(input.saved, input.chat_id) {
        return;
    }
    let checked: HashSet<String> = input.saved.chat_pages.keys().cloned().collect();
    let checked_vec: Vec<String> = checked.iter().cloned().collect();
    let Ok(live) = is_live_fn(checked_vec, input.workspace_id.to_owned()).await else {
        return;
    };

    let chat_id = input.chat_id.to_owned();
    let page_id_owned = page_id.to_owned();
    let before_write: Option<BeforeWriteHook<'_>> = input.still_owned.map(|check| {
        let hook: BeforeWriteHook<'_> = Box::new(move || {
            Box::pin(async move {
                if !check().await {
                    return Err(DesignCanvasStoreError::BeforeWrite("no room".to_owned()));
                }
                Ok(())
            })
        });
        hook
    });

    if let Ok(updated) = input
        .store
        .update_try(
            input.chat_id,
            move |current| {
                let is_live = |cid: &str| !checked.contains(cid) || live.contains(cid);
                let next = with_lazy_claim(&current, &chat_id, &page_id_owned, Some(&is_live));
                if next == current { Err(DesignCanvasStoreError::BeforeWrite("no room".to_owned())) } else { Ok(next) }
            },
            ChatUpdateOptions { workspace_id: Some(input.workspace_id.to_owned()), before_write, by_person: false },
        )
        .await
    {
        (input.broadcast)(DesignCanvasUpdated {
            workspace_id: input.workspace_id.to_owned(),
            chat_id: input.chat_id.to_owned(),
            revision: updated.doc.revision,
            aiden_turn: None,
            step: None,
        });
    }
}
