//! Exiting design mode from Aiden's `design_mode { action: "exit" }` tool
//! (`main/services/design-canvas/design-mode-exit.ts`).

use std::future::Future;
use std::pin::Pin;

/// Event broadcast when design mode turns off for a chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignModeChangedEvent {
    /// Chat identifier.
    pub chat_id: String,
    /// Always `false` for exit.
    pub design_mode: bool,
}

/// Async chat store seam for clearing design mode.
pub trait DesignModeChatStore: Send + Sync {
    /// Persist `designMode = false` for `chat_id`.
    fn set_design_mode<'a>(
        &'a self,
        chat_id: &'a str,
        enabled: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;
}

/// Grant revocation seam.
pub trait DesignGrantRevoker: Send + Sync {
    /// Revoke all active workspace grants for `chat_id`.
    fn revoke_chat(&self, chat_id: &str);
}

/// Styles watch clearing seam.
pub trait DesignStylesWatchClearer: Send + Sync {
    /// Clear all `DESIGN.md` watches for `chat_id`.
    fn clear_chat(&self, chat_id: &str);
}

/// Dependencies for [`exit_design_mode`].
pub struct DesignModeExitDeps<'a> {
    /// Chat persistence seam (runs first; if it fails nothing else runs).
    pub chat_store: &'a dyn DesignModeChatStore,
    /// Design grant registry seam.
    pub design_grants: &'a dyn DesignGrantRevoker,
    /// Styles watch registry seam.
    pub styles_watch: &'a dyn DesignStylesWatchClearer,
    /// Broadcast callback (`chats:design-mode-changed`).
    pub broadcast: &'a (dyn Fn(DesignModeChangedEvent) + Send + Sync),
}

/// Turns design mode off in the store, then revokes grants, clears style watches, and broadcasts
/// the change for that chat only. A store error leaves grants, watches, and windows untouched.
pub async fn exit_design_mode(deps: &DesignModeExitDeps<'_>, chat_id: &str) -> Result<(), String> {
    deps.chat_store.set_design_mode(chat_id, false).await?;
    deps.design_grants.revoke_chat(chat_id);
    deps.styles_watch.clear_chat(chat_id);
    (deps.broadcast)(DesignModeChangedEvent { chat_id: chat_id.to_owned(), design_mode: false });
    Ok(())
}
