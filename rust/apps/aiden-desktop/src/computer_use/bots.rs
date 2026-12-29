//! A Bot's own Computer Use on the person's Mac (`computerUseGranted`, `computerUseFor` and
//! `closeController` in `main/services/bot-runtime/bot-tool-sources-main.ts`).
//!
//! A Bot keeps one controller across its turns. Nobody can be asked for the once-per-chat access
//! here, so a Bot gets the tool only where the person allowed it already. Its tool never allows an
//! action itself: each one needs the one-use grant its approval left (`bots/tools/live_approvals.rs`).

use aiden_approvals::approval_mode::{MacGrantClass, effective_approval_mode};
use aiden_approvals::gate::{GateAccess, GateAction, GateContext, GateDecision, GateSurface, plan_action_gate};
use aiden_computer_use::controller::{ComputerUseToolResult, ControllerLifecycleState};

use super::*;

/// Where a Bot's controller stands among the chats' ones, so turning Computer Use off, Reset chat
/// permissions and quit close it with theirs.
fn controller_key(bot_id: &str) -> String {
    format!("bot:{bot_id}")
}

impl DesktopComputerUse {
    /// Whether this Bot may use the person's Mac now. `chat_id` is the Bot's own chat.
    ///
    /// # Errors
    /// The settings or the chat could not be read.
    pub(crate) fn granted_for_bot(&self, chat_id: &str) -> Result<bool, String> {
        if !self.supported() || self.grant_state.resetting() {
            return Ok(false);
        }
        let document = self.stores.settings.load().map_err(|error| error.to_string())?;
        let settings = document.get("settings");
        let on = |key: &str| settings.and_then(|s| s.get(key)).and_then(Value::as_bool) == Some(true);
        if !on("computerUseEnabled") {
            return Ok(false);
        }
        let chat = self.chats.get(chat_id).map_err(|error| error.to_string())?;
        let chat_allowed = chat.and_then(|chat| chat.get("computerUseAllowed").and_then(Value::as_bool)) == Some(true);
        let context = GateContext {
            mode: Some(effective_approval_mode(settings, true)),
            ..GateContext::new(GateSurface::Bot, GateAccess::Ask)
        };
        let action = GateAction {
            tool_name: COMPUTER_USE_TOOL_NAME.to_owned(),
            mac: Some(true),
            mac_class: Some(MacGrantClass::ComputerUse),
            consequential: Some(true),
            granted: Some(on("computerUseAlwaysAllow") || chat_allowed),
            ..GateAction::default()
        };
        Ok(matches!(plan_action_gate(&context, &action), GateDecision::Allow { .. }))
    }

    /// The Bot's controller for this turn, kept from its last one while it still works. `None`
    /// closes the one it had: it is not allowed, or Computer Use is not ready.
    ///
    /// # Errors
    /// The grant could not be read.
    pub(crate) async fn controller_for_bot(
        &self,
        bot_id: &str,
        chat_id: &str,
        supports_images: bool,
    ) -> Result<Option<Arc<ComputerUseController>>, String> {
        let snapshot = self.generation_gate.snapshot();
        if !self.can_ever_run() || !self.granted_for_bot(chat_id)? {
            self.close_bot(bot_id);
            return Ok(None);
        }
        let not_ready = match self.gate_status(false, None).await {
            Ok(status) if status.ready => None,
            Ok(status) => Some(status.detail),
            Err(error) => Some(error),
        };
        if let Some(detail) = not_ready {
            let detail = aiden_shared::redaction::redact_diagnostic_text(&detail);
            eprintln!("aiden: Computer Use is allowed for Bot {bot_id} but is not ready. {detail}");
            self.close_bot(bot_id);
            return Ok(None);
        }
        let key = controller_key(bot_id);
        let (controller, ended) = {
            let mut controllers = self.controllers.lock().unwrap_or_else(PoisonError::into_inner);
            // Turning Computer Use off or a reset closed every controller while the status was read.
            if !self.generation_gate.is_current(snapshot) {
                return Ok(None);
            }
            match controllers.get(&key) {
                Some(current) if !ended(current) => return Ok(Some(Arc::clone(current))),
                _ => {}
            }
            let controller = Arc::new(ComputerUseController::new(
                key.clone(),
                supports_images,
                Arc::clone(&self.factory) as Arc<dyn CuaDriverHostFactory>,
            ));
            let ended = controllers.insert(key, Arc::clone(&controller));
            (controller, ended)
        };
        if let Some(ended) = ended {
            close_in_background(ended);
        }
        Ok(Some(controller))
    }

    /// The controller the Bot's tools run on now.
    pub(crate) fn bot_controller(&self, bot_id: &str) -> Option<Arc<ComputerUseController>> {
        let controllers = self.controllers.lock().unwrap_or_else(PoisonError::into_inner);
        controllers.get(&controller_key(bot_id)).cloned()
    }

    /// Closes the Bot's controller: its access ended, or the Bot was deleted.
    pub(crate) fn close_bot(&self, bot_id: &str) {
        let removed = self.controllers.lock().unwrap_or_else(PoisonError::into_inner).remove(&controller_key(bot_id));
        if let Some(controller) = removed {
            close_in_background(controller);
        }
    }
}

fn ended(controller: &ComputerUseController) -> bool {
    matches!(controller.lifecycle_state(), ControllerLifecycleState::Closed | ControllerLifecycleState::Poisoned)
}

/// The Bot's `computer_use` tool (`createComputerUseAgentTool`). An action whose approval left no
/// grant is refused by the controller.
pub(crate) struct BotComputerUseTool {
    controller: Arc<ComputerUseController>,
    parameters: Value,
}

impl BotComputerUseTool {
    pub(crate) fn new(controller: Arc<ComputerUseController>) -> Self {
        Self { controller, parameters: computer_use_tool_parameters_schema() }
    }
}

#[async_trait]
impl AgentTool for BotComputerUseTool {
    fn name(&self) -> &str {
        COMPUTER_USE_TOOL_NAME
    }

    fn label(&self) -> &str {
        "Computer Use"
    }

    fn description(&self) -> &str {
        COMPUTER_USE_TOOL_DESCRIPTION
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn execution_mode(&self) -> Option<ExecutionMode> {
        Some(ExecutionMode::Sequential)
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        cancel: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let (token, _unlink) = linked_token(&cancel);
        let result = self.controller.execute(tool_call_id, &Value::Object(arguments), Some(token)).await;
        result.map(tool_result).map_err(|error| ToolFailure(error.to_string()))
    }
}

/// A token the run's abort cancels, while the guard lives (`controller.execute(..., signal)`).
pub(super) fn linked_token(cancel: &CancelSignal) -> (CancellationToken, AbortOnDrop) {
    let token = CancellationToken::new();
    let (linked, cancel) = (token.clone(), cancel.clone());
    let link = tokio::spawn(async move {
        cancel.cancelled().await;
        linked.cancel();
    });
    (token, AbortOnDrop(link))
}

/// A controller's answer as the model gets it.
pub(super) fn tool_result(result: ComputerUseToolResult) -> AgentToolResult {
    let content = result.content.into_iter().map(|block| match block {
        ToolContentBlock::Text { text } => Content::text(text),
        ToolContentBlock::Image { data, mime_type } => Content::Image(ImageContent { data, mime_type }),
    });
    AgentToolResult { content: content.collect(), ..AgentToolResult::default() }
}
