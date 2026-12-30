//! The approval policy of a workspace chat's turns: what each tool call needs before it runs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_artifacts::tool::WorkspaceArtifactCallApproval;
use aiden_chat_orchestration::{ApprovalNeed, ApprovalPolicy};
use aiden_chats::store::ChatStore;
use aiden_config::PortableConfigStores;
use aiden_json::Object;

/// Evaluates every workspace and web tool call through the 9-step `workspace_tool_approval` gate.
pub struct AskPolicy {
    /// Persistent settings and workspace policies.
    pub stores: Arc<PortableConfigStores>,
    /// Chat store (for persisted per-chat Computer Use grants).
    pub chats: Option<Arc<ChatStore>>,
    /// Started-chat links (`startedChatApprovalCeiling`): a chat another chat started runs
    /// under its stored ceiling narrowed by its lead's policy now.
    pub child_links: Option<Arc<aiden_chat_orchestration::child_chats::links::ChatLinkStore>>,
    /// Live run taints (`leadRunTaint`): each chat's run registers here as it starts.
    pub run_taints: Option<Arc<crate::child_chats::LiveRunTaints>>,
    /// Computer Use readiness and per-stream access state (`access-gate.ts`).
    pub computer_use: Option<Arc<crate::computer_use::DesktopComputerUse>>,
    /// Chat id → (workspace id, folder).
    pub workspaces: Arc<Mutex<HashMap<String, (String, std::path::PathBuf)>>>,
    /// The home folder (`homedir()` in `commandReadingForCall`), read once at launch.
    pub home: std::path::PathBuf,
    /// Names the images a `generate_image` call sends on its card.
    pub extensions: Option<Arc<crate::turns::extensions::DesktopExtensions>>,
    /// The workspace's saved pages, whose cards name what a call would run or delete.
    pub artifacts: Option<Arc<crate::artifacts_ui::DesktopArtifacts>>,
}

impl AskPolicy {
    /// `startedChatApprovalCeiling(chatId, startedBy)`, read on every reviewed call.
    fn started_chat_ceiling(&self, chat_id: &str) -> Option<aiden_approvals::run_approval::ApprovalCeiling> {
        crate::child_chats::started_chat_approval_ceiling(
            self.child_links.as_deref()?,
            self.chats.as_deref()?,
            &self.stores,
            chat_id,
        )
    }

    /// A `computer_use` call after its access gate ([`ApprovalPolicy::tool_access_gate`]) let it
    /// through: `workspaceToolApproval` has nothing more to ask (a hook's ask still adds its own
    /// card in the service).
    fn computer_use_access(&self, _chat_id: &str, tool_name: &str) -> Option<ApprovalNeed> {
        self.computer_use.as_ref()?;
        (tool_name == aiden_computer_use::contract::COMPUTER_USE_TOOL_NAME).then_some(ApprovalNeed::Allow)
    }
}

impl AskPolicy {
    /// What a `workspace_artifact` call's card must show; an error blocks the call.
    fn artifact_card(
        &self,
        chat_id: &str,
        tool_name: &str,
        args: &Object,
        ceiling: Option<&aiden_approvals::run_approval::ApprovalCeiling>,
    ) -> Result<Option<WorkspaceArtifactCallApproval>, String> {
        let Some(artifacts) = &self.artifacts else { return Ok(None) };
        artifacts.review_call(chat_id, tool_name, args, ceiling)
    }
}

impl ApprovalPolicy for AskPolicy {
    fn dropped_calls(&self) -> Option<Arc<aiden_chat_orchestration::service::DroppedCalls>> {
        self.extensions.as_ref().map(|extensions| Arc::clone(&extensions.dropped_calls))
    }

    fn started_chat_run_trust(
        &self,
        chat_id: &str,
    ) -> aiden_chat_orchestration::child_chats::service::StartedChatRunTrust {
        match self.child_links.as_deref() {
            Some(links) => crate::child_chats::started_chat_run_trust(links, chat_id),
            None => aiden_chat_orchestration::child_chats::service::StartedChatRunTrust {
                tainted: false,
                judge_trusted: true,
            },
        }
    }

    fn register_live_run_taint(&self, chat_id: &str, tainted: Arc<dyn Fn() -> bool + Send + Sync>) {
        if let Some(taints) = &self.run_taints {
            taints.register(chat_id, tainted);
        }
    }

    fn run_holds_outside(&self, chat_id: &str) {
        if let Some(taints) = &self.run_taints {
            taints.run_holds_outside(chat_id);
        }
    }

    fn interrupted_child_chat_starts(&self, lead_chat_id: &str, call_keys: &[String]) -> Option<String> {
        aiden_chat_orchestration::child_chats::service::interrupted_starts_note(
            self.child_links.as_deref()?,
            lead_chat_id,
            call_keys,
        )
    }

    fn review(&self, chat_id: &str, tool_name: &str, args: &Object) -> ApprovalNeed {
        let run = aiden_chat_orchestration::run_approval::NoRunApproval;
        self.review_in_run(chat_id, tool_name, "", args, &run)
    }

    fn review_in_run(
        &self,
        chat_id: &str,
        tool_name: &str,
        tool_call_id: &str,
        args: &Object,
        run: &dyn aiden_chat_orchestration::run_approval::RunApprovalPort,
    ) -> ApprovalNeed {
        if let Some(need) = self.computer_use_access(chat_id, tool_name) {
            return need;
        }
        let ceiling = self.started_chat_ceiling(chat_id);
        let artifact = match self.artifact_card(chat_id, tool_name, args, ceiling.as_ref()) {
            Ok(artifact) => artifact,
            Err(reason) => return ApprovalNeed::Refuse(reason),
        };
        let need = crate::turns::tools::review_workspace_tool_call_in_run_with_ceiling(
            &self.stores,
            self.chats.as_deref(),
            &self.workspaces,
            chat_id,
            tool_name,
            tool_call_id,
            args,
            run,
            ceiling.as_ref(),
            artifact.as_ref(),
        );
        if let (Some(artifacts), Some(artifact)) = (&self.artifacts, &artifact) {
            let shown = matches!(need, ApprovalNeed::Ask(_)) && artifact.required;
            artifacts.pin_call(chat_id, tool_call_id, artifact.digest.as_deref().filter(|_| shown));
        }
        match &self.extensions {
            Some(extensions) if tool_name == "generate_image" => {
                extensions.disclose_image_references(chat_id, args, need)
            }
            Some(extensions) if tool_name == "classify" => extensions.review_classification(args, need),
            _ => need,
        }
    }

    /// `parseApprovalModel((await configStore.getSettings()).approvalModel)`.
    fn approval_model(&self) -> Option<(String, String)> {
        let settings = self.stores.settings.load().ok()?;
        aiden_approvals::approval_mode::parse_approval_model(settings.get("settings")?.get("approvalModel")?)
    }

    /// `commandReadingForCall(...)` with the chat's workspace and the home directory.
    fn command_reading(
        &self,
        chat_id: &str,
        tool_name: &str,
        args: &Object,
    ) -> Option<aiden_shared::command_reading::CommandReading> {
        crate::turns::tools::command_reading_for_call(&self.workspaces, Some(&self.home), chat_id, tool_name, args)
    }

    /// `workspaceAutoWouldJudge(workspaceGateInput)` at the card that was shown.
    fn auto_would_judge(
        &self,
        chat_id: &str,
        tool_name: &str,
        args: &Object,
        run: &dyn aiden_chat_orchestration::run_approval::RunApprovalPort,
    ) -> bool {
        let ceiling = self.started_chat_ceiling(chat_id);
        let Ok(artifact) = self.artifact_card(chat_id, tool_name, args, ceiling.as_ref()) else { return false };
        crate::turns::tools::auto_would_judge_in_run_with_ceiling(
            &self.stores,
            &self.workspaces,
            chat_id,
            tool_name,
            args,
            run,
            ceiling.as_ref(),
            artifact.as_ref(),
        )
    }

    /// `authorizeComputerUseAccess(context.toolCall.id, signal, runApproval?.mode)`: the stream's
    /// once-per-chat Computer Use access gate, with the run's approval mode read now.
    fn tool_access_gate(
        &self,
        chat_id: &str,
        tool_name: &str,
    ) -> Option<Arc<dyn aiden_chat_orchestration::service::ToolAccessGate>> {
        let computer_use = self.computer_use.as_ref()?;
        (tool_name == aiden_computer_use::contract::COMPUTER_USE_TOOL_NAME).then(|| {
            computer_use.access_gate(Some(crate::turns::tools::computer_use_run_mode(
                &self.stores,
                &self.workspaces,
                chat_id,
            )))
        })
    }
}
