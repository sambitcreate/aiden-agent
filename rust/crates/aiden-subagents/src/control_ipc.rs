//! Document-ownership and chat-workspace validation for v2 subagent control IPC
//! (1:1 port of `main/services/subagents/subagent-control-ipc-core.ts`).

use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::management_v2::{SubagentManagementRequestV2, parse_subagent_management_request_v2};
use crate::safe_text::is_safe_subagent_identifier;

/// Renderer document owner boundary (`RendererDocumentOwner`).
pub trait RendererDocumentOwner: Send + Sync {
    fn document_id(&self) -> &str;
    fn is_destroyed(&self) -> bool;
    /// Registers an invalidation listener and returns a removal callback.
    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send>;
}

/// Minimal chat record returned by `getChat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlChatRecord {
    pub id: String,
    pub workspace_id: Option<String>,
}

/// Resolved document scope passed into `execute`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentControlDocumentScopeV2 {
    pub chat_id: String,
    pub workspace_id: String,
    pub owner_document_id: String,
}

/// Management result payload returned across control IPC (`SubagentManagementResultV2`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentManagementResultV2 {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<Vec<Value>>,
}

/// Dependencies for [`manage_subagent_for_document_v2`].
pub trait SubagentControlIpcDependenciesV2: Send + Sync {
    fn get_chat(
        &self,
        chat_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<Option<ControlChatRecord>, String>> + Send>>;

    fn execute(
        &self,
        scope: SubagentControlDocumentScopeV2,
        request: SubagentManagementRequestV2,
    ) -> Pin<Box<dyn Future<Output = Result<SubagentManagementResultV2, String>> + Send>>;
}

/// Matches `persistedChatWorkspaceId`: uses the persisted chat workspace ID or `"default"`.
pub fn persisted_chat_workspace_id(workspace_id: Option<&str>) -> String {
    match workspace_id {
        Some(id) if !id.trim().is_empty() => id.trim().to_owned(),
        _ => "default".to_owned(),
    }
}

fn require_active_owner(owner: &dyn RendererDocumentOwner) -> Result<(), String> {
    if owner.is_destroyed() { Err("The renderer document is no longer active.".to_owned()) } else { Ok(()) }
}

struct RemoveGuard(Option<Box<dyn FnOnce() + Send>>);

impl Drop for RemoveGuard {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// Resolves chat/workspace/document ownership before executing a management request
/// (`manageSubagentForDocumentV2`).
pub async fn manage_subagent_for_document_v2(
    owner: &dyn RendererDocumentOwner,
    chat_id_value: &Value,
    request_value: &Value,
    deps: &dyn SubagentControlIpcDependenciesV2,
) -> Result<SubagentManagementResultV2, String> {
    let chat_id = chat_id_value
        .as_str()
        .filter(|id| is_safe_subagent_identifier(id))
        .ok_or_else(|| "Invalid subagent control chat.".to_owned())?
        .to_owned();
    let request = parse_subagent_management_request_v2(request_value)?;
    let _guard = RemoveGuard(Some(owner.on_invalidated(Box::new(|| {}))));
    let chat = deps.get_chat(chat_id.clone()).await?;
    require_active_owner(owner)?;
    let chat = chat.filter(|c| c.id == chat_id).ok_or_else(|| "Subagent control chat is unavailable.".to_owned())?;
    let result = deps
        .execute(
            SubagentControlDocumentScopeV2 {
                chat_id: chat.id,
                workspace_id: persisted_chat_workspace_id(chat.workspace_id.as_deref()),
                owner_document_id: owner.document_id().to_owned(),
            },
            request,
        )
        .await?;
    require_active_owner(owner)?;
    Ok(result)
}
