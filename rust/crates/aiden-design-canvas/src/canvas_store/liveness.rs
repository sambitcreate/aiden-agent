//! Chat liveness check for a workspace's design canvas (`main/services/design-canvas/liveness.ts`).
//!
//! A chat counts as live on a workspace's canvas iff it exists and belongs to that workspace,
//! resolved from one read of the chat index per call.

use std::collections::HashSet;
use std::sync::Arc;

use crate::canvas_store::store::BoxFuture;

/// Minimal chat metadata returned by a chat index listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveChatMeta {
    /// Chat id.
    pub id: String,
}

/// Chat index listing source (`Pick<ChatStore, "list">`).
pub trait ChatIndexLister: Send + Sync {
    /// Lists the chats belonging to `workspace_id`.
    fn list(&self, workspace_id: Option<&str>) -> BoxFuture<'_, Result<Vec<LiveChatMeta>, String>>;
}

/// Async function resolving which of `chat_ids` are live in `workspace_id`.
pub type DesignLiveChats =
    Arc<dyn Fn(Vec<String>, String) -> BoxFuture<'static, Result<HashSet<String>, String>> + Send + Sync>;

/// Creates a [`DesignLiveChats`] checker backed by one index read per non-empty query.
pub fn create_design_live_chats(chats: Arc<dyn ChatIndexLister>) -> DesignLiveChats {
    Arc::new(move |chat_ids: Vec<String>, workspace_id: String| {
        let chats = Arc::clone(&chats);
        Box::pin(async move {
            if chat_ids.is_empty() {
                return Ok(HashSet::new());
            }
            let listed = chats.list(Some(&workspace_id)).await?;
            let here: HashSet<String> = listed.into_iter().map(|m| m.id).collect();
            Ok(chat_ids.into_iter().filter(|id| here.contains(id)).collect())
        })
    })
}
