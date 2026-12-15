//! A Bot's own conversation as the lead of chats it starts
//! (`main/services/chat-orchestration/bot-lead.ts`).

use std::future::Future;
use std::pin::Pin;

use aiden_approvals::approval_mode::{ApprovalMode, MAC_GRANT_CLASSES, WorkspaceApprovalPolicy};
use aiden_approvals::run_approval::{ApprovalCeiling, approval_ceiling_of, narrow_approval_ceiling};

use crate::child_chats::service::{ChildChatError, ChildChatLead, ChildChatPlace};

/// Minimal workspace record `bot_start_place` inspects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotStartWorkspace {
    /// Workspace id.
    pub id: String,
    /// Human-readable workspace name.
    pub name: String,
    /// Folder path on disk, if any.
    pub folder_path: Option<String>,
    /// True for scratch workspaces.
    pub scratch: bool,
    /// True for no-workspace chats.
    pub no_workspace: bool,
}

/// Ports for [`bot_start_place`] (`BotStartPlacePorts`).
pub trait BotStartPlacePorts: Send + Sync {
    /// Look up the workspace by id.
    fn get_workspace<'a>(
        &'a self,
        workspace_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<BotStartWorkspace>> + Send + 'a>>;
    /// The workspace's approval policy now, or `None` when it is gone.
    fn workspace_policy<'a>(
        &'a self,
        workspace_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<WorkspaceApprovalPolicy>> + Send + 'a>>;
    /// Whether the person lets this Bot start chats in this workspace.
    fn allowed<'a>(
        &'a self,
        bot_id: &'a str,
        workspace: &'a BotStartWorkspace,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;
}

/// `botLeadCeiling`: the most a Bot lets a chat it starts do — its approval mode.
/// It adds no narrowing of Mac grants or folder reach: those come from the workspace
/// the chat runs in, which the person chose for this Bot.
pub fn bot_lead_ceiling(mode: ApprovalMode) -> ApprovalCeiling {
    ApprovalCeiling { mode, mac_grants: MAC_GRANT_CLASSES.to_vec(), chat_only: false }
}

/// `botStartPlace`: checks a workspace a Bot named for a start. Refuses (with a sentence
/// the Bot reads) one that isn't on this Mac, isn't a project folder (a scratch or
/// No workspace chat's folder), or that the person hasn't allowed this Bot.
pub async fn bot_start_place(
    ports: &dyn BotStartPlacePorts,
    lead: &ChildChatLead,
    workspace_id: &str,
) -> Result<ChildChatPlace, ChildChatError> {
    let Some(bot_id) = lead.bot_id.as_deref() else {
        return Err(ChildChatError::refusal("Only a Bot names a workspace to start a chat in."));
    };
    let Some(workspace) = ports.get_workspace(workspace_id).await else {
        return Err(ChildChatError::refusal(
            "That workspace isn't on this Mac. List the workspaces you may start chats in first.",
        ));
    };
    if workspace.scratch || workspace.no_workspace || workspace.folder_path.as_deref().is_none_or(str::is_empty) {
        return Err(ChildChatError::refusal("Chats can only be started in a project folder."));
    }
    if !ports.allowed(bot_id, &workspace).await {
        return Err(ChildChatError::refusal(format!(
            "You may not start chats in “{}”. Ask the person to add it in your profile under Start chats in workspaces.",
            workspace.name
        )));
    }
    let Some(policy) = ports.workspace_policy(&workspace.id).await else {
        return Err(ChildChatError::refusal("That workspace is gone."));
    };
    Ok(ChildChatPlace {
        workspace_id: workspace.id,
        ceiling: narrow_approval_ceiling(&approval_ceiling_of(&policy), Some(&lead.ceiling)),
    })
}
