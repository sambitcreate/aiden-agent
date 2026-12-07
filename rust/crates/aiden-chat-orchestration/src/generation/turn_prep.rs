//! Turn context preparation (`main/services/pi-turn-context.ts`) over the attended tool-loop
//! guard. Owns publication of the final context's system prompt and tools for one generation,
//! and turns repeated attended tool failures into one text-only recovery turn.

use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentContext, AgentError, AgentTool, CancelSignal, CompletedTurn};
use aiden_agent_runtime::tool_loop_guard::{
    AttendedToolCall, AttendedToolErrorState, advance_attended_tool_error_state, recover_attended_tool_error_context,
};
use aiden_pi_ai::Content;

use super::context::{ContextTool, GenerationContextOptions, update_generation_context_options};

/// Maps a declared tool to what the context meter and emergency fit count (MCP tools keep their
/// namespace and identity there, like TS tools that carry their own discovery metadata).
pub type ContextToolMapper = Arc<dyn Fn(&dyn AgentTool) -> ContextTool + Send + Sync>;

/// `createPiTurnContextPreparation` options.
pub struct TurnPreparationOptions {
    /// Whether the run is an attended desktop turn.
    pub attended: bool,
    /// The generation's context options (published after every change).
    pub generation: Arc<Mutex<GenerationContextOptions>>,
    /// Called once when the guard forces a recovery turn.
    pub on_recovery: Option<Arc<dyn Fn() + Send + Sync>>,
    /// How published tools are counted; `None` counts each as a built-in tool.
    pub context_tool: Option<ContextToolMapper>,
}

/// The host's context refresh handed to [`PiTurnContextPreparation::prepare`].
pub type PrepareContext<'a> = dyn FnMut(&AgentContext, Option<&CancelSignal>) -> Result<AgentContext, AgentError> + 'a;

/// `createPiTurnContextPreparation`: prepare, apply the attended guard, publish changes.
pub struct PiTurnContextPreparation {
    attended: bool,
    generation: Arc<Mutex<GenerationContextOptions>>,
    on_recovery: Option<Arc<dyn Fn() + Send + Sync>>,
    context_tool: Option<ContextToolMapper>,
    state: Mutex<Option<AttendedToolErrorState>>,
}

impl PiTurnContextPreparation {
    /// A preparation for one generation.
    pub fn new(options: TurnPreparationOptions) -> Self {
        Self {
            attended: options.attended,
            generation: options.generation,
            on_recovery: options.on_recovery,
            context_tool: options.context_tool,
            state: Mutex::new(None),
        }
    }

    /// Prepare the next turn's context. `prepare_context` is the host refresh; `None` means the
    /// context was unchanged (identity-preserving), exactly like the TS hook.
    pub fn prepare(
        &self,
        turn: &CompletedTurn,
        signal: Option<&CancelSignal>,
        prepare_context: &mut PrepareContext<'_>,
    ) -> Result<Option<AgentContext>, AgentError> {
        let context = &turn.context;
        let mut next_context = prepare_context(context, signal)?;
        let mut changed = !same_context(context, &next_context);
        if self.attended {
            let calls: Vec<AttendedToolCall> = turn
                .message
                .content
                .iter()
                .filter_map(|part| match part {
                    Content::ToolCall(call) => {
                        // Pi's validated-argument boundary applies `prepareArguments` before execution;
                        // the guard must fingerprint what ran, not the raw provider arguments.
                        let prepared = turn
                            .context
                            .tools
                            .iter()
                            .find(|tool| tool.name() == call.name)
                            .and_then(|tool| tool.prepare_arguments(&call.arguments));
                        let arguments = prepared
                            .map(aiden_json::Value::Object)
                            .unwrap_or_else(|| aiden_json::Value::Object(call.arguments.clone()));
                        Some(AttendedToolCall::new(call.id.clone(), call.name.clone(), arguments))
                    }
                    _ => None,
                })
                .collect();
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let next = advance_attended_tool_error_state(state.as_ref(), &turn.tool_results, &calls);
            let should_stop = next.should_stop;
            *state = Some(next);
            if should_stop {
                if let Some(on_recovery) = &self.on_recovery {
                    on_recovery();
                }
                next_context = recover_attended_tool_error_context(&next_context, turn.message.timestamp);
                changed = true;
            }
        }
        // Publish only after every mutation, including text-only tool recovery.
        if changed {
            let mut generation = self.generation.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let tools = self.context_tools(&next_context);
            update_generation_context_options(&mut generation, &next_context.messages, Some(tools))
                .map_err(AgentError::new)?;
        }
        Ok(changed.then_some(next_context))
    }

    /// Whether the attended tool-loop guard runs for this generation.
    pub fn attended(&self) -> bool {
        self.attended
    }

    fn context_tools(&self, context: &AgentContext) -> Vec<ContextTool> {
        context
            .tools
            .iter()
            .map(|tool| match &self.context_tool {
                Some(map) => map(tool.as_ref()),
                None => ContextTool::from_agent_tool(tool.as_ref()),
            })
            .collect()
    }
}

fn same_context(left: &AgentContext, right: &AgentContext) -> bool {
    left.messages == right.messages
        && left.tools.len() == right.tools.len()
        && left.tools.iter().zip(&right.tools).all(|(a, b)| a.name() == b.name())
}
