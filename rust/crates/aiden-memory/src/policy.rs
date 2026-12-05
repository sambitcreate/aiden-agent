//! Memory policy (`main/services/memory-policy.ts`).

use aiden_json::Value;

/// The settings and workspaces memory policy reads.
pub trait MemoryPolicyReader {
    /// `getSettings()`: the settings document.
    fn settings(&self) -> Value;
    /// `getWorkspace(id)`.
    fn workspace(&self, id: &str) -> Option<Value>;
}

/// `memoryGloballyEnabled(settings)`: on unless explicitly `false`.
pub fn memory_globally_enabled(settings: &Value) -> bool {
    settings.get("memoryEnabled") != Some(&Value::Bool(false))
}

/// `memoryWorkspaceEnabled(workspace)`: on unless the workspace says `false`.
pub fn memory_workspace_enabled(workspace: Option<&Value>) -> bool {
    workspace.and_then(|w| w.get("memoryEnabled")) != Some(&Value::Bool(false))
}

/// `memoryEnabledForChat(reader, chat)`. Bots have their own scope, so only the global gate
/// applies to Bot memory.
pub fn memory_enabled_for_chat(
    reader: &dyn MemoryPolicyReader,
    bot_id: Option<&str>,
    workspace_id: Option<&str>,
) -> bool {
    if !memory_globally_enabled(&reader.settings()) {
        return false;
    }
    if bot_id.is_some_and(|b| !b.is_empty()) {
        return true;
    }
    // `persistedChatWorkspaceId`: a chat without a workspace is in the default one.
    memory_workspace_enabled(reader.workspace(workspace_id.unwrap_or("default")).as_ref())
}
