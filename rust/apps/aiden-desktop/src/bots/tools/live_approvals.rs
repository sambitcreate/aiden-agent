//! What each call of a Bot's browser, of its computer and of Computer Use does, for the rules and the
//! card that decide it (`approvalFor` in `main/services/bot-runtime/bot-tool-sources-main.ts`).

use aiden_bot_computers::types::BOT_COMPUTER_TOOL_NAME;
use aiden_bot_runtime::bot_approvals::BotApprovalRequirement;
use aiden_bot_runtime::bot_computer_approval::bot_computer_action;
use aiden_bot_runtime::tools::BotToolCallCheck;
use aiden_bots::rules::classify::{BotClassifiableAction, BotUiElement};
use aiden_computer_use::contract::COMPUTER_USE_TOOL_NAME;
use aiden_computer_use::controller::ComputerUseApprovalElement;
use aiden_computer_use::tool::{
    BOT_COMPUTER_USE_REVOKED_REASON, BotClassifiableComputerUseAction, BotComputerUseAccess, bot_computer_use_approval,
};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::computer_use::DesktopComputerUse;
use crate::computer_use::bots::BotComputerUseTool;

const COMPUTER_USE_NOT_ENABLED: &str = "Computer Use is not enabled for this response.";

/// Whether a Bot may still use the person's Mac, read again for every call and when the person allows it.
struct ComputerUseAccess {
    computer_use: Arc<DesktopComputerUse>,
    app_service: BotApplicationService,
    bot_id: String,
}

impl BotComputerUseAccess for ComputerUseAccess {
    fn granted(&self) -> Result<bool, String> {
        self.computer_use.granted_for_bot(&canonical_chat_id(&self.app_service, &self.bot_id)?)
    }

    fn revoke(&self) {
        self.computer_use.close_bot(&self.bot_id);
    }
}

impl DesktopBotToolSources {
    /// The Bot's `computer_use` tool, where its access names it, the person allowed it and it is ready.
    /// Otherwise what is left of an earlier turn's is closed.
    pub(super) async fn computer_use_candidate(
        &self,
        bot_id: &str,
        authority: &BotRuntimeEffectiveAuthority,
        supports_images: bool,
    ) -> Result<Option<BotToolCandidate>, String> {
        let Some(computer_use) = self.services.computer_use.get() else { return Ok(None) };
        if !Self::has_other_capability(authority, "computer_use") {
            computer_use.close_bot(bot_id);
            return Ok(None);
        }
        let chat_id = canonical_chat_id(&self.ctx.app_service, bot_id)?;
        let controller = computer_use.controller_for_bot(bot_id, &chat_id, supports_images).await?;
        Ok(controller.map(|controller| BotToolCandidate::new(Arc::new(BotComputerUseTool::new(controller)), None)))
    }

    /// The live approval of a call, or `None` for a tool that has none. An error refuses the call.
    pub(super) async fn live_approval_for(
        &self,
        bot_id: &str,
        tool_name: &str,
        call: &BotAssemblyCall,
    ) -> Result<Option<BotLiveApproval>, String> {
        let check = BotToolCallCheck::new(call.call_id.clone(), call.args.clone(), call.signal.clone());
        if tool_name == COMPUTER_USE_TOOL_NAME {
            return self.computer_use_approval(bot_id, check).await.map(Some);
        }
        if tool_name == BOT_COMPUTER_TOOL_NAME {
            let facts = self.ctx.bot_computers.tool_state().driver_facts(bot_id);
            return Ok(Some(bot_computer_action(&check, facts.as_ref())));
        }
        self.services
            .browser_tools
            .approval_for(bot_id, tool_name, &check)
            .await
            .map_err(|error| error.message().to_owned())
    }

    async fn computer_use_approval(&self, bot_id: &str, call: BotToolCallCheck) -> Result<BotLiveApproval, String> {
        let computer_use = self.services.computer_use.get().ok_or(COMPUTER_USE_NOT_ENABLED)?;
        let access = Arc::new(ComputerUseAccess {
            computer_use: Arc::clone(computer_use),
            app_service: self.ctx.app_service.clone(),
            bot_id: bot_id.to_owned(),
        });
        // Read once here so that a revoked Bot hears that, also when its controller is already closed.
        let Some(controller) = computer_use.bot_controller(bot_id) else {
            let reason = if access.granted()? { COMPUTER_USE_NOT_ENABLED } else { BOT_COMPUTER_USE_REVOKED_REASON };
            return Err(reason.to_owned());
        };
        let token = CancellationToken::new();
        let _stop_waiting = token.clone().drop_guard();
        if let Some(signal) = &call.signal {
            let token = token.clone();
            signal.add_listener(move || token.cancel());
        }
        let args = aiden_bot_runtime::tools::to_aiden(&call.args);
        let checked = bot_computer_use_approval(controller, call.call_id, args, Some(token), access).await?;
        Ok(BotLiveApproval {
            approval: checked.approval.map(|prompt| {
                let on_allow = prompt.on_allow;
                BotApprovalRequirement {
                    summary: prompt.summary,
                    on_allow: Some(Arc::new(move || on_allow().map_err(BotError::new))),
                    ..Default::default()
                }
            }),
            action: checked.action.map(classifiable),
            ..Default::default()
        })
    }
}

fn classifiable(action: BotClassifiableComputerUseAction) -> BotClassifiableAction {
    let element =
        |element: ComputerUseApprovalElement| BotUiElement { role: element.role, label: element.label };
    BotClassifiableAction::ComputerUse {
        action: action.action,
        app: action.app,
        window_title: action.window_title,
        element: action.element.map(element),
        focused_element: action.focused_element.map(element),
        secure_field_in_capture: action.secure_field_in_capture,
        menu_path: action.menu_path,
        keys: action.keys,
    }
}
