//! Which browser workspaces belong to a Bot (`main/services/browser/bot-workspaces.ts`).
//!
//! A Bot's managed workspace is not one of the person's configured workspaces, so the browser
//! service admits it only once main has registered it here (from the Bot's own runtime or the Bot
//! panel's request for its browser), and it always uses the Bot's own profile. Renderer input never
//! registers a workspace.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock, PoisonError};

fn bots_by_workspace() -> std::sync::MutexGuard<'static, BTreeMap<String, String>> {
    static BOTS: OnceLock<Mutex<BTreeMap<String, String>>> = OnceLock::new();
    BOTS.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner)
}

/// `registerBotBrowserWorkspace(workspaceId, botId)`.
pub fn register_bot_browser_workspace(workspace_id: &str, bot_id: &str) -> Result<(), String> {
    if workspace_id.is_empty() || bot_id.is_empty() {
        return Err("A Bot browser needs its Bot and workspace.".to_owned());
    }
    let mut bots = bots_by_workspace();
    if let Some(current) = bots.get(workspace_id)
        && current != bot_id
    {
        return Err("This browser workspace belongs to another Bot.".to_owned());
    }
    bots.insert(workspace_id.to_owned(), bot_id.to_owned());
    Ok(())
}

/// `botIdForBrowserWorkspace(workspaceId)`: the Bot whose managed workspace this is.
pub fn bot_id_for_browser_workspace(workspace_id: &str) -> Option<String> {
    bots_by_workspace().get(workspace_id).cloned()
}

/// `browserWorkspacesOfBot(botId)`: the browser workspaces registered for one Bot.
pub fn browser_workspaces_of_bot(bot_id: &str) -> Vec<String> {
    bots_by_workspace().iter().filter(|(_, owner)| *owner == bot_id).map(|(ws, _)| ws.clone()).collect()
}

/// `forgetBotBrowserWorkspace(botId)`.
pub fn forget_bot_browser_workspace(bot_id: &str) {
    bots_by_workspace().retain(|_, owner| owner != bot_id);
}
