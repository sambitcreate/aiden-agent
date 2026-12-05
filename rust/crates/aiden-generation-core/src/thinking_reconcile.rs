//! `main/services/chat-thinking-level-reconcile.ts`: a chat's own thinking level can name a
//! level its model no longer supports. Generation clamps the request; this writes the level
//! that really ran back to the chat, so the slider, `ChatMeta` and the next read agree.

use std::future::Future;

use aiden_json::JsString;

/// `DEFAULT_CHAT_WORKSPACE_ID` (`renderer/shared/chat-workspace.ts`).
pub const DEFAULT_CHAT_WORKSPACE_ID: &str = "default";

/// `persistedChatWorkspaceId`.
pub fn persisted_chat_workspace_id(workspace_id: Option<&str>) -> &str {
    workspace_id.unwrap_or(DEFAULT_CHAT_WORKSPACE_ID)
}

/// The chat fields the reconcile reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileChat {
    /// Chat id.
    pub id: String,
    /// Bot identity; a Bot chat is never reconciled.
    pub bot_id: Option<String>,
    /// The chat's provider.
    pub provider_id: Option<String>,
    /// The chat's model.
    pub model: Option<String>,
    /// The chat's own thinking level.
    pub thinking_level: Option<String>,
}

/// What the store expects the chat to still hold (compare-and-set).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedThinkingSelection {
    /// Provider.
    pub provider_id: String,
    /// Model.
    pub model: String,
    /// Level.
    pub thinking_level: String,
}

/// The chat after a successful write.
#[derive(Debug, Clone, PartialEq)]
pub struct ReconciledChat {
    /// Chat id.
    pub id: String,
    /// Title.
    pub title: JsString,
    /// Workspace.
    pub workspace_id: Option<String>,
    /// Epoch milliseconds.
    pub updated_at: f64,
    /// The level now stored.
    pub thinking_level: Option<String>,
}

/// `ChatMetadataUpdatedPatch` for `chats:metadata-updated`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatThinkingLevelPatch {
    /// Chat id.
    pub chat_id: String,
    /// Title.
    pub title: JsString,
    /// Persisted workspace id.
    pub workspace_id: String,
    /// Unchanged `updatedAt`, so the sidebar order does not move.
    pub updated_at: f64,
    /// `null` when the chat has no level of its own.
    pub thinking_level: Option<String>,
}

/// `ChatThinkingLevelReconcileDeps`.
pub trait ChatThinkingLevelReconcilePorts {
    /// The store's compare-and-set: writes `resolved` only while the chat still holds
    /// `expected`; returns the updated chat, or `None` when a newer selection won.
    fn reconcile_chat_thinking_level(
        &self,
        id: &str,
        expected: &ExpectedThinkingSelection,
        resolved: &str,
    ) -> impl Future<Output = Option<ReconciledChat>> + Send;
    /// `chats:metadata-updated`, so open windows show the level that ran.
    fn broadcast(&self, update: ChatThinkingLevelPatch);
}

/// One turn's thinking-level facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThinkingTurn {
    /// The chat as it was when the turn was sent.
    pub chat: ReconcileChat,
    /// The provider the turn ran on.
    pub provider_id: String,
    /// The model the turn ran on.
    pub model: String,
    /// The level the turn asked for.
    pub requested: Option<String>,
    /// The level the turn really ran with.
    pub resolved: String,
}

/// `reconcileTurnThinkingLevel`: only an ordinary chat's own level is reconciled, and only when
/// the turn asked for exactly that level on the chat's own model. Returns whether it wrote.
pub async fn reconcile_turn_thinking_level<P: ChatThinkingLevelReconcilePorts + Sync>(
    ports: &P,
    turn: &ThinkingTurn,
) -> bool {
    let chat = &turn.chat;
    let Some(level) = chat.thinking_level.as_deref().filter(|level| !level.is_empty()) else { return false };
    if chat.bot_id.as_deref().is_some_and(|bot| !bot.is_empty())
        || turn.requested.as_deref() != Some(level)
        || turn.resolved == level
        || chat.provider_id.as_deref() != Some(turn.provider_id.as_str())
        || chat.model.as_deref() != Some(turn.model.as_str())
    {
        return false;
    }
    let expected = ExpectedThinkingSelection {
        provider_id: turn.provider_id.clone(),
        model: turn.model.clone(),
        thinking_level: level.to_owned(),
    };
    let Some(updated) = ports.reconcile_chat_thinking_level(&chat.id, &expected, &turn.resolved).await else {
        return false;
    };
    ports.broadcast(ChatThinkingLevelPatch {
        chat_id: updated.id,
        title: updated.title,
        workspace_id: persisted_chat_workspace_id(updated.workspace_id.as_deref()).to_owned(),
        updated_at: updated.updated_at,
        thinking_level: updated.thinking_level,
    });
    true
}
