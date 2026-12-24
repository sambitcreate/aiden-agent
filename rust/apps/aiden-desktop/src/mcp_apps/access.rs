//! Which servers an app may reach from a chat, and the approval policy its tool calls run under
//! (`mcp-apps-main.ts` `chatScope`, `admittedServers`, `appToolFacts`).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use aiden_approvals::approval_rules::{ApprovalRuleSubject, approval_rule_host_of};
use aiden_approvals::gate::GateAccess;
use aiden_approvals::run_approval::{
    GenerationApprovalInput, LegacyAccess, generation_approval_policy, legacy_access_of,
};
use aiden_approvals::workspace_tool_approval::RunModeGrants;
use aiden_bot_runtime::mcp::apps::McpAppBotPolicy;
use aiden_chat_orchestration::child_chats::links::ChatLinkStore;
use aiden_chat_orchestration::mcp::McpManager;
use aiden_chat_orchestration::mcp_apps::{
    McpAppHookVerdict, McpAppRequestHost, McpAppServerPort, McpAppToolCall, McpAppToolFacts, mcp_app_server_is_live,
};
use aiden_chat_orchestration::service::ServiceDispatcher;
use aiden_chats::store::ChatStore;
use aiden_config::PortableConfigStores;
use aiden_core::{IdSource, RandomIds};
use aiden_hooks::HookDispatcher;
use aiden_hooks::workspace_chat::{
    PreToolUseHookResult, WorkspaceChatHookOptions, WorkspaceChatHookTarget, WorkspaceChatHooks,
};
use aiden_json::{Object, Value};
use aiden_mcp::server::McpServer;
use aiden_shared::mcp_apps::mcp_app_bot_id_of;

const CHAT_GONE: &str = "This chat is no longer available.";
const BOT_CHAT: &str = "Apps can't reach their server from a Bot's chat.";
const TURNED_OFF: &str = "This connector is turned off in this workspace.";
const OTHER_WORKSPACE: &str = "This connector is restricted to another workspace.";

/// The app's chats, connectors and approval policy.
pub(super) struct ChatAccess {
    pub(super) stores: Arc<PortableConfigStores>,
    pub(super) chats: Arc<ChatStore>,
    pub(super) mcp: Arc<McpManager>,
    pub(super) links: Arc<ChatLinkStore>,
    pub(super) hooks: aiden_hooks::HookService,
    pub(super) home: PathBuf,
    pub(super) bots: McpAppBotPolicy,
}

fn text<'a>(record: &'a Object, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str).filter(|text| !text.is_empty())
}

fn id_of(workspace: &Value) -> Option<&str> {
    workspace.as_object().and_then(|workspace| text(workspace, "id"))
}

/// Whether the workspace switched the connector off.
fn turned_off(workspace: Option<&Value>, server_id: &str) -> bool {
    let off = workspace.and_then(|workspace| workspace.get("disabledMcpServerIds")).and_then(Value::as_array);
    off.is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(server_id)))
}

/// `WorkspaceGatePermission` for a chat without an approval policy.
fn gate_access(permission: Option<&str>) -> GateAccess {
    match permission {
        Some("full") => GateAccess::Full,
        Some("read-only") => GateAccess::ReadOnly,
        Some("none") => GateAccess::None,
        _ => GateAccess::Ask,
    }
}

impl ChatAccess {
    fn chat(&self, chat_id: &str) -> Result<Option<Object>, String> {
        self.chats.get_meta(chat_id).map_err(|error| error.to_string())
    }

    fn workspace_of(&self, chat: &Object) -> Result<Option<Value>, String> {
        let Some(id) = text(chat, "workspaceId") else { return Ok(None) };
        self.stores.get_workspace(id).map_err(|error| error.to_string())
    }

    /// `chatScope`: the chat's workspace, when an app in it may reach this server at all.
    fn scope(&self, chat_id: &str, server_id: &str) -> Result<Option<Value>, String> {
        let chat = self.chat(chat_id)?.ok_or(CHAT_GONE)?;
        if text(&chat, "botId").is_some() {
            return Err(BOT_CHAT.to_owned());
        }
        let workspace = self.workspace_of(&chat)?;
        if turned_off(workspace.as_ref(), server_id) {
            return Err(TURNED_OFF.to_owned());
        }
        let server = self.mcp.configured_servers().into_iter().find(|server| server.id == server_id);
        if server.is_some_and(|server| !server.allows_workspace(workspace.as_ref().and_then(id_of))) {
            return Err(OTHER_WORKSPACE.to_owned());
        }
        Ok(workspace)
    }

    /// `admittedServers`: the servers whose apps may still speak in this chat. A Bot's conversation
    /// also needs the Bot to be allowed the server; a chat bound to a Bot admits none.
    pub(super) async fn admitted_servers(&self, chat_id: &str) -> Result<HashSet<String>, String> {
        let live = self.mcp.configured_servers().into_iter().filter(mcp_app_server_is_live);
        if let Some(bot_id) = mcp_app_bot_id_of(chat_id) {
            return self.bots.allowed_servers(bot_id, live.map(|server| server.id).collect()).await;
        }
        let Some(chat) = self.chat(chat_id)?.filter(|chat| text(chat, "botId").is_none()) else {
            return Ok(HashSet::new());
        };
        let workspace = self.workspace_of(&chat)?;
        let workspace = workspace.as_ref();
        let admitted = live
            .filter(|server| !turned_off(workspace, &server.id) && server.allows_workspace(workspace.and_then(id_of)));
        Ok(admitted.map(|server| server.id).collect())
    }

    /// The person's PreToolUse hooks' answer, as for a turn in this chat.
    async fn hook_verdict(&self, call: &McpAppToolCall, workspace: Option<&Value>) -> McpAppHookVerdict {
        let folder = workspace.and_then(Value::as_object).and_then(|workspace| text(workspace, "folderPath"));
        let target =
            WorkspaceChatHookTarget { chat_id: call.chat_id.clone(), workspace_root: folder.map(str::to_owned) };
        let service = self.hooks.clone();
        let hooks = WorkspaceChatHooks::new(
            target,
            &self.home.to_string_lossy(),
            Arc::new(move || Arc::new(ServiceDispatcher(service.clone())) as Arc<dyn HookDispatcher>),
            WorkspaceChatHookOptions::default(),
        );
        let id = format!("mcp-app-{}", IdSource::uuid(&RandomIds));
        let mut args = serde_json::Value::from(&call.args);
        match hooks.pre_tool_use(&id, &call.agent_tool_name, &mut args, &[], None).await {
            PreToolUseHookResult::Block { reason } => McpAppHookVerdict::Block { reason },
            PreToolUseHookResult::Ask { .. } => McpAppHookVerdict::Ask,
            PreToolUseHookResult::Allow => McpAppHookVerdict::Allow,
            PreToolUseHookResult::None => McpAppHookVerdict::None,
        }
    }

    /// The policy a desktop turn in this chat would run the same tool under.
    async fn chat_facts(&self, call: &McpAppToolCall) -> Result<McpAppToolFacts, String> {
        let workspace = self.scope(&call.chat_id, &call.server_id)?;
        let ceiling = workspace.as_ref().and_then(|_| {
            crate::child_chats::started_chat_approval_ceiling(&self.links, &self.chats, &self.stores, &call.chat_id)
        });
        let settings = self.stores.settings.load().map_err(|error| error.to_string())?;
        let input = GenerationApprovalInput {
            workspace: workspace.clone(),
            bot_bound: false,
            mode: None,
            permission: None,
            ceiling,
        };
        let policy = generation_approval_policy(&input, || settings.get("settings").cloned().unwrap_or(Value::Null));
        let permission = match &policy {
            Some(policy) => match legacy_access_of(policy) {
                LegacyAccess::Full => GateAccess::Full,
                LegacyAccess::Ask => GateAccess::Ask,
                LegacyAccess::None => GateAccess::None,
            },
            None => gate_access(workspace.as_ref().and_then(|row| row.get("permission")).and_then(Value::as_str)),
        };
        let hook = self.hook_verdict(call, workspace.as_ref()).await;
        let workspace_id = workspace.as_ref().and_then(id_of).map(str::to_owned);
        let subject = ApprovalRuleSubject {
            connector: Some((call.server_id.clone(), call.remote_name.clone())),
            host: approval_rule_host_of(&call.args),
            workspace_id: workspace_id.clone(),
            ..ApprovalRuleSubject::default()
        };
        Ok(McpAppToolFacts {
            permission,
            approval: policy.map(|policy| RunModeGrants { mode: policy.mode, mac_grants: policy.mac_grants }),
            workspace_id,
            hook,
            page_rule: crate::turns::page_rule::page_rule_of(&self.stores, subject),
            bot: None,
        })
    }
}

#[async_trait::async_trait]
impl McpAppRequestHost for ChatAccess {
    fn servers(&self) -> Vec<McpServer> {
        self.mcp.configured_servers()
    }

    async fn admit_chat(&self, chat_id: &str, server_id: &str) -> Result<(), String> {
        match mcp_app_bot_id_of(chat_id) {
            Some(bot_id) => self.bots.admit(bot_id, server_id).await,
            None => self.scope(chat_id, server_id).map(drop),
        }
    }

    async fn tool_facts(&self, call: &McpAppToolCall) -> Result<McpAppToolFacts, String> {
        match mcp_app_bot_id_of(&call.chat_id) {
            Some(bot_id) => self.bots.tool_facts(bot_id, call).await,
            None => self.chat_facts(call).await,
        }
    }

    async fn connect(&self, server: &McpServer) -> Result<Box<dyn McpAppServerPort>, String> {
        Ok(Box::new(self.mcp.app_server(server).await?))
    }
}
