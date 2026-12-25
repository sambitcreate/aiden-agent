//! pi-agent-core `agent-loop.js`: the turn loop with steering, follow-ups, tool batches,
//! hooks and nested tool calls.

use std::pin::Pin;
use std::sync::Arc;

use aiden_core::Clock;
use aiden_json::{Object, Value};
use aiden_pi_ai::event::content_slot;
use aiden_pi_ai::{
    AssistantMessage, AssistantMessageEvent, Content, Message, Model, StopReason, SystemMessage, Tool, ToolCall,
    ToolReference, Usage,
};
use async_trait::async_trait;
use futures_util::{Stream, StreamExt};

use crate::events::AgentEvent;
use crate::message::{AgentMessage, AgentToolResultMessage, default_convert_to_llm};
use crate::signal::CancelSignal;
use crate::tool::{AgentTool, AgentToolResult, ToolUpdates, tool_declaration};
use crate::validate::validate_tool_arguments;

/// A hook or listener failure (a JavaScript throw).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AgentError(pub String);

impl AgentError {
    /// An error with `message`.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// `AgentContext`.
#[derive(Clone, Default)]
pub struct AgentContext {
    /// Transcript.
    pub messages: Vec<AgentMessage>,
    /// Executable tools.
    pub tools: Vec<Arc<dyn AgentTool>>,
}

impl std::fmt::Debug for AgentContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentContext")
            .field("messages", &self.messages.len())
            .field("tools", &self.tools.iter().map(|t| t.name().to_owned()).collect::<Vec<_>>())
            .finish()
    }
}

impl AgentContext {
    /// The tool named `name`.
    pub fn tool(&self, name: &str) -> Option<Arc<dyn AgentTool>> {
        self.tools.iter().find(|t| t.name() == name).cloned()
    }
}

/// `toolExecution`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolExecution {
    /// Calls overlap; results keep the assistant's order.
    #[default]
    Parallel,
    /// One at a time.
    Sequential,
}

/// `BeforeToolCallContext`.
#[derive(Debug, Clone, Copy)]
pub struct BeforeToolCallContext<'a> {
    /// The assistant message that issued the call.
    pub assistant_message: &'a AssistantMessage,
    /// The call.
    pub tool_call: &'a ToolCall,
    /// Validated arguments.
    pub args: &'a Object,
    /// The loop context.
    pub context: &'a AgentContext,
}

/// `BeforeToolCallResult`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BeforeToolCallResult {
    /// Block the call.
    pub block: bool,
    /// Why (the error text the model sees).
    pub reason: Option<String>,
    /// Ask the batch to terminate.
    pub terminate: bool,
    /// Arguments that replace the validated ones when the call is not blocked. pi's hook
    /// receives `args` by reference and may rewrite it in place (Aiden's PreToolUse
    /// `updatedInput`); this is that rewrite.
    pub args: Option<Object>,
}

impl BeforeToolCallResult {
    /// A block with `reason`.
    pub fn block(reason: impl Into<String>) -> Self {
        Self { block: true, reason: Some(reason.into()), terminate: false, args: None }
    }

    /// Run the call with `args` in place of the validated arguments.
    pub fn rewrite(args: Object) -> Self {
        Self { args: Some(args), ..Self::default() }
    }
}

/// `AfterToolCallContext`.
#[derive(Debug, Clone, Copy)]
pub struct AfterToolCallContext<'a> {
    /// The assistant message that issued the call.
    pub assistant_message: &'a AssistantMessage,
    /// The call.
    pub tool_call: &'a ToolCall,
    /// Validated arguments.
    pub args: &'a Object,
    /// The executed result.
    pub result: &'a AgentToolResult,
    /// Its error flag.
    pub is_error: bool,
    /// The loop context.
    pub context: &'a AgentContext,
}

/// `AfterToolCallResult`: a patch over the executed result.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AfterToolCallResult {
    /// New content.
    pub content: Option<Vec<Content>>,
    /// New details.
    pub details: Option<Value>,
    /// New structured content.
    pub structured_content: Option<Value>,
    /// New usage.
    pub usage: Option<Usage>,
    /// New terminate flag.
    pub terminate: Option<bool>,
    /// New error flag.
    pub is_error: Option<bool>,
}

/// The turn `finishTurn` and `prepareNextTurn` see.
#[derive(Debug, Clone)]
pub struct CompletedTurn {
    /// The assistant message.
    pub message: AssistantMessage,
    /// Its tool results.
    pub tool_results: Vec<AgentToolResultMessage>,
    /// The context after the turn.
    pub context: AgentContext,
    /// The run's new messages so far.
    pub new_messages: Vec<AgentMessage>,
}

/// `finishTurn` decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnAction {
    /// End the run now.
    End,
    /// Run another turn even with no tool calls or queued input.
    Continue,
}

/// What `prepareRequest` sees.
#[derive(Debug, Clone)]
pub struct RequestSnapshot {
    /// Context.
    pub context: AgentContext,
    /// Model.
    pub model: Model,
    /// Thinking level (`off` when none).
    pub thinking_level: String,
}

/// `prepareRequest` / `prepareNextTurn` result.
#[derive(Debug, Clone, Default)]
pub struct TurnUpdate {
    /// Replacement context.
    pub context: Option<AgentContext>,
    /// Messages to add before the request (`prepareNextTurn` only).
    pub messages: Vec<AgentMessage>,
    /// Replacement model.
    pub model: Option<Model>,
    /// Replacement thinking level (`off` clears it).
    pub thinking_level: Option<String>,
}

/// The loop's hooks (`AgentLoopConfig` callbacks). Every hook is optional.
#[async_trait]
pub trait AgentHooks: Send + Sync {
    /// `convertToLlm`.
    async fn convert_to_llm(&self, messages: &[AgentMessage]) -> Result<Vec<Message>, AgentError> {
        Ok(default_convert_to_llm(messages))
    }
    /// `transformContext`.
    async fn transform_context(
        &self,
        messages: Vec<AgentMessage>,
        _signal: &CancelSignal,
    ) -> Result<Vec<AgentMessage>, AgentError> {
        Ok(messages)
    }
    /// `getApiKey`.
    async fn get_api_key(&self, _provider: &str) -> Option<String> {
        None
    }
    /// `beforeToolCall`.
    async fn before_tool_call(
        &self,
        _call: BeforeToolCallContext<'_>,
        _signal: &CancelSignal,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        Ok(None)
    }
    /// `afterToolCall`.
    async fn after_tool_call(
        &self,
        _call: AfterToolCallContext<'_>,
        _signal: &CancelSignal,
    ) -> Result<Option<AfterToolCallResult>, AgentError> {
        Ok(None)
    }
    /// `finishTurn`.
    async fn finish_turn(
        &self,
        _turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnAction>, AgentError> {
        Ok(None)
    }
    /// `prepareRequest`.
    async fn prepare_request(
        &self,
        _request: &RequestSnapshot,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        Ok(None)
    }
    /// `prepareNextTurn`.
    async fn prepare_next_turn(
        &self,
        _turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        Ok(None)
    }
    /// `getSteeringMessages`.
    async fn steering_messages(&self) -> Vec<AgentMessage> {
        Vec::new()
    }
    /// `getFollowUpMessages`.
    async fn follow_up_messages(&self) -> Vec<AgentMessage> {
        Vec::new()
    }
}

/// Hooks that do nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoHooks;

#[async_trait]
impl AgentHooks for NoHooks {}

/// The provider events of one response.
pub type AssistantEventStream = Pin<Box<dyn Stream<Item = AssistantMessageEvent> + Send>>;

/// One model request.
#[derive(Debug, Clone)]
pub struct StreamRequest {
    /// Model.
    pub model: Model,
    /// Normalized transcript.
    pub messages: Vec<Message>,
    /// Thinking level, `None` for off.
    pub reasoning: Option<String>,
    /// API key.
    pub api_key: Option<String>,
    /// Session id for cache-aware providers.
    pub session_id: Option<String>,
    /// `cacheRetention`: `None` sends the transport's own retention (the provider default,
    /// `"short"`). A side call continuing a recorded request asks for `"short"`
    /// ([`aiden_pi_ai::CacheRetention::Short`]); a one-off call for `"none"`.
    pub cache_retention: Option<aiden_pi_ai::CacheRetention>,
    /// `disableContinuation`: the request never continues (or replaces) the conversation's
    /// server-side continuation state (pi-ai's Anthropic message threads). The Rust transports
    /// keep no such state, so every request already sends its whole context; the flag is carried
    /// so a transport that adds one honours it.
    pub disable_continuation: bool,
    /// `toolChoice` (`auto` | `none`); `None` sends the provider default.
    pub tool_choice: Option<String>,
    /// The run's cancellation.
    pub signal: CancelSignal,
}

/// `streamFn`.
#[async_trait]
pub trait StreamFn: Send + Sync {
    /// Start one response.
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError>;
}

/// Where loop events go; each is awaited, as pi awaits its listeners.
#[async_trait]
pub trait EventSink: Send + Sync {
    /// Deliver one event.
    async fn emit(&self, event: AgentEvent) -> Result<(), AgentError>;
}

/// `AgentLoopConfig` minus the callbacks (which live on [`AgentHooks`]).
#[derive(Clone)]
pub struct LoopConfig {
    /// Model.
    pub model: Model,
    /// Thinking level, `None` for off.
    pub reasoning: Option<String>,
    /// Batch scheduling.
    pub tool_execution: ToolExecution,
    /// Session id.
    pub session_id: Option<String>,
    /// Hooks.
    pub hooks: Arc<dyn AgentHooks>,
    /// Model stream.
    pub stream: Arc<dyn StreamFn>,
    /// Clock for timestamps and durations.
    pub clock: Arc<dyn Clock>,
}

fn now(clock: &dyn Clock) -> f64 {
    clock.now_ms() as f64
}

/// `runAgentLoop`: add `prompts`, then run.
pub async fn run_agent_loop(
    prompts: Vec<AgentMessage>,
    mut context: AgentContext,
    config: LoopConfig,
    emit: &dyn EventSink,
    signal: &CancelSignal,
) -> Result<Vec<AgentMessage>, AgentError> {
    let initial = declare_tool_changes(&context, prompts, config.clock.as_ref());
    let mut new_messages = initial.clone();
    context.messages.extend(initial.iter().cloned());
    emit.emit(AgentEvent::AgentStart).await?;
    emit.emit(AgentEvent::TurnStart).await?;
    for message in initial {
        emit.emit(AgentEvent::MessageStart { message: message.clone() }).await?;
        emit.emit(AgentEvent::MessageEnd { message }).await?;
    }
    run_loop(context, &mut new_messages, config, signal, emit).await?;
    Ok(new_messages)
}

/// `runAgentLoopContinue`: run from the current transcript.
pub async fn run_agent_loop_continue(
    context: AgentContext,
    config: LoopConfig,
    emit: &dyn EventSink,
    signal: &CancelSignal,
) -> Result<Vec<AgentMessage>, AgentError> {
    match context.messages.last() {
        None => return Err(AgentError::new("Cannot continue: no messages in context")),
        Some(AgentMessage::Assistant(_)) => {
            return Err(AgentError::new("Cannot continue from message role: assistant"));
        }
        Some(_) => {}
    }
    let mut new_messages = Vec::new();
    emit.emit(AgentEvent::AgentStart).await?;
    emit.emit(AgentEvent::TurnStart).await?;
    run_loop(context, &mut new_messages, config, signal, emit).await?;
    Ok(new_messages)
}

fn apply_update(context: &mut AgentContext, config: &mut LoopConfig, update: TurnUpdate) -> Vec<AgentMessage> {
    if let Some(next) = update.context {
        *context = next;
    }
    if let Some(model) = update.model {
        config.model = model;
    }
    if let Some(level) = update.thinking_level {
        config.reasoning = if level == "off" { None } else { Some(level) };
    }
    update.messages
}

async fn run_loop(
    mut context: AgentContext,
    new_messages: &mut Vec<AgentMessage>,
    mut config: LoopConfig,
    signal: &CancelSignal,
    emit: &dyn EventSink,
) -> Result<(), AgentError> {
    let mut last_completed: Option<CompletedTurn> = None;
    let mut explicit_continuation = false;
    let mut pending = config.hooks.steering_messages().await;
    loop {
        let mut has_more_tool_calls = true;
        while has_more_tool_calls || !pending.is_empty() {
            let mut prepared = Vec::new();
            if let Some(turn) = &last_completed {
                if let Some(update) = config.hooks.clone().prepare_next_turn(turn, signal).await? {
                    prepared = apply_update(&mut context, &mut config, update);
                }
                if pending.is_empty() {
                    pending = config.hooks.steering_messages().await;
                }
                emit.emit(AgentEvent::TurnStart).await?;
            }
            prepared.append(&mut pending);
            for message in declare_tool_changes(&context, prepared, config.clock.as_ref()) {
                emit.emit(AgentEvent::MessageStart { message: message.clone() }).await?;
                emit.emit(AgentEvent::MessageEnd { message: message.clone() }).await?;
                context.messages.push(message.clone());
                new_messages.push(message);
            }
            let snapshot = RequestSnapshot {
                context: context.clone(),
                model: config.model.clone(),
                thinking_level: config.reasoning.clone().unwrap_or_else(|| "off".to_owned()),
            };
            if let Some(update) = config.hooks.clone().prepare_request(&snapshot, signal).await? {
                let _ = apply_update(&mut context, &mut config, update);
            }
            let message = stream_assistant_response(&mut context, &config, signal, emit).await?;
            new_messages.push(AgentMessage::Assistant(message.clone()));
            if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
                let turn = CompletedTurn {
                    message: message.clone(),
                    tool_results: Vec::new(),
                    context: context.clone(),
                    new_messages: new_messages.clone(),
                };
                config.hooks.finish_turn(&turn, signal).await?;
                emit.emit(AgentEvent::TurnEnd { message: AgentMessage::Assistant(message), tool_results: Vec::new() })
                    .await?;
                emit.emit(AgentEvent::AgentEnd { messages: new_messages.clone() }).await?;
                return Ok(());
            }
            let tool_calls: Vec<ToolCall> = message
                .content
                .iter()
                .filter_map(|c| match c {
                    Content::ToolCall(call) => Some(call.clone()),
                    _ => None,
                })
                .collect();
            let mut tool_results = Vec::new();
            has_more_tool_calls = false;
            if !tool_calls.is_empty() {
                let batch = if message.stop_reason == StopReason::Length {
                    fail_truncated_tool_calls(&tool_calls, emit, config.clock.as_ref()).await?
                } else {
                    execute_tool_calls(&context, &message, &tool_calls, &config, signal, emit).await?
                };
                has_more_tool_calls = !batch.terminate;
                for result in batch.messages {
                    context.messages.push(AgentMessage::ToolResult(result.clone()));
                    new_messages.push(AgentMessage::ToolResult(result.clone()));
                    tool_results.push(result);
                }
            }
            let turn = CompletedTurn {
                message: message.clone(),
                tool_results: tool_results.clone(),
                context: context.clone(),
                new_messages: new_messages.clone(),
            };
            let decision = config.hooks.finish_turn(&turn, signal).await?;
            last_completed = Some(turn);
            emit.emit(AgentEvent::TurnEnd { message: AgentMessage::Assistant(message), tool_results }).await?;
            if decision == Some(TurnAction::End) {
                emit.emit(AgentEvent::AgentEnd { messages: new_messages.clone() }).await?;
                return Ok(());
            }
            explicit_continuation = decision == Some(TurnAction::Continue);
            pending = config.hooks.steering_messages().await;
            if has_more_tool_calls || !pending.is_empty() {
                explicit_continuation = false;
            }
        }
        let follow_ups = config.hooks.follow_up_messages().await;
        if !follow_ups.is_empty() {
            explicit_continuation = false;
            pending = follow_ups;
            continue;
        }
        if explicit_continuation {
            explicit_continuation = false;
            continue;
        }
        break;
    }
    emit.emit(AgentEvent::AgentEnd { messages: new_messages.clone() }).await?;
    Ok(())
}

/// `toToolDeclaration` JSON, for comparisons.
fn declaration_json(tool: &Tool) -> String {
    let declaration = Tool {
        name: tool.name.clone(),
        description: tool.description.clone(),
        parameters: tool.parameters.clone(),
        constrained_sampling: tool.constrained_sampling.clone(),
    };
    aiden_json::to_value(&declaration).map(|v| aiden_json::to_string(&v)).unwrap_or_default()
}

/// `getToolStateChanges(previous, current)`.
pub fn tool_state_changes(previous: &[Tool], current: &[Tool]) -> (Vec<Tool>, Vec<ToolReference>) {
    let added = current
        .iter()
        .filter(|tool| {
            previous.iter().find(|p| p.name == tool.name).is_none_or(|p| declaration_json(p) != declaration_json(tool))
        })
        .cloned()
        .collect();
    let removed = previous
        .iter()
        .filter(|tool| {
            current.iter().find(|c| c.name == tool.name).is_none_or(|c| declaration_json(tool) != declaration_json(c))
        })
        .map(|tool| ToolReference { name: tool.name.clone() })
        .collect();
    (added, removed)
}

fn llm_systems(messages: &[AgentMessage]) -> Vec<Message> {
    messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::System(s) => Some(Message::System(s.clone())),
            _ => None,
        })
        .collect()
}

fn with_tool_changes(message: &SystemMessage, added: &[Tool], removed: &[ToolReference]) -> SystemMessage {
    SystemMessage {
        tools_added: (!added.is_empty()).then(|| added.to_vec()),
        tools_removed: (!removed.is_empty()).then(|| removed.to_vec()),
        ..message.clone()
    }
}

/// `declareToolChanges(context, pendingMessages)`.
pub fn declare_tool_changes(
    context: &AgentContext,
    pending: Vec<AgentMessage>,
    clock: &dyn Clock,
) -> Vec<AgentMessage> {
    let system_index = pending.iter().rposition(|m| matches!(m, AgentMessage::System(_)));
    let baseline: Vec<AgentMessage> = match system_index {
        Some(index) => pending
            .iter()
            .enumerate()
            .map(|(i, m)| match m {
                AgentMessage::System(s) if i == index => AgentMessage::System(with_tool_changes(s, &[], &[])),
                other => other.clone(),
            })
            .collect(),
        None => pending.clone(),
    };
    let mut all = context.messages.clone();
    all.extend(baseline.iter().cloned());
    let current = aiden_pi_ai::transcript::current_tools(&llm_systems(&all));
    let executable: Vec<Tool> = context.tools.iter().map(|t| tool_declaration(t.as_ref())).collect();
    let (added, removed) = tool_state_changes(&current, &executable);
    let unchanged = added.is_empty() && removed.is_empty();
    if let Some(index) = system_index {
        let Some(AgentMessage::System(original)) = pending.get(index) else {
            return pending;
        };
        let had_changes = original.tools_added.as_ref().is_some_and(|t| !t.is_empty())
            || original.tools_removed.as_ref().is_some_and(|t| !t.is_empty());
        if unchanged && !had_changes {
            return pending;
        }
        return baseline
            .into_iter()
            .enumerate()
            .map(|(i, m)| match m {
                AgentMessage::System(s) if i == index => AgentMessage::System(with_tool_changes(&s, &added, &removed)),
                other => other,
            })
            .collect();
    }
    if unchanged {
        return pending;
    }
    let update = SystemMessage {
        content: aiden_pi_ai::MessageContent::Text(String::new()),
        sections: None,
        tools_added: (!added.is_empty()).then_some(added),
        tools_removed: (!removed.is_empty()).then_some(removed),
        timestamp: now(clock),
    };
    let index = pending.iter().position(|m| !matches!(m, AgentMessage::System(_))).unwrap_or(pending.len());
    let mut out = pending;
    out.insert(index, AgentMessage::System(update));
    out
}

/// Fold one provider event into the partial message (the Rust events carry no `partial`).
pub fn fold_event(partial: &mut AssistantMessage, event: &AssistantMessageEvent) {
    use aiden_pi_ai::{TextContent, ThinkingContent};
    let empty = || Content::text("");
    let put = |partial: &mut AssistantMessage, index: usize, block: Content| {
        if let Some(slot) = content_slot(&mut partial.content, index, empty) {
            *slot = block;
        }
    };
    match event {
        AssistantMessageEvent::TextStart { content_index } => {
            put(partial, *content_index, Content::text(""));
        }
        AssistantMessageEvent::TextDelta { content_index, delta } => {
            if let Some(Content::Text(t)) = content_slot(&mut partial.content, *content_index, empty) {
                t.text.push_str(delta);
            }
        }
        AssistantMessageEvent::TextEnd { content_index, content } => {
            put(partial, *content_index, Content::Text(TextContent { text: content.clone(), text_signature: None }));
        }
        AssistantMessageEvent::ThinkingStart { content_index } => {
            put(
                partial,
                *content_index,
                Content::Thinking(ThinkingContent {
                    thinking: String::new(),
                    thinking_signature: None,
                    redacted: None,
                }),
            );
        }
        AssistantMessageEvent::ThinkingDelta { content_index, delta } => {
            if let Some(Content::Thinking(t)) = content_slot(&mut partial.content, *content_index, empty) {
                t.thinking.push_str(delta);
            }
        }
        AssistantMessageEvent::ThinkingEnd { content_index, content } => {
            if let Some(Content::Thinking(t)) = content_slot(&mut partial.content, *content_index, empty) {
                t.thinking = content.clone();
            }
        }
        // pi's `partial` carries the call's id, name and arguments as known so far.
        AssistantMessageEvent::ToolcallStart { content_index, partial: block }
        | AssistantMessageEvent::ToolcallDelta { content_index, partial: block, .. } => {
            put(partial, *content_index, Content::ToolCall(block.clone()));
        }
        AssistantMessageEvent::ToolcallEnd { content_index, tool_call } => {
            put(partial, *content_index, Content::ToolCall(tool_call.clone()));
        }
        AssistantMessageEvent::Start | AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. } => {}
    }
}

async fn stream_assistant_response(
    context: &mut AgentContext,
    config: &LoopConfig,
    signal: &CancelSignal,
    emit: &dyn EventSink,
) -> Result<AssistantMessage, AgentError> {
    let messages = config.hooks.transform_context(context.messages.clone(), signal).await?;
    let llm = config.hooks.convert_to_llm(&messages).await?;
    let api_key = config.hooks.get_api_key(&config.model.provider).await;
    let mut stream = config
        .stream
        .stream(StreamRequest {
            model: config.model.clone(),
            messages: llm,
            reasoning: config.reasoning.clone(),
            api_key,
            session_id: config.session_id.clone(),
            cache_retention: None,
            disable_continuation: false,
            tool_choice: None,
            signal: signal.clone(),
        })
        .await?;
    let thinking_level = config.reasoning.clone().unwrap_or_else(|| "off".to_owned());
    let mut partial: Option<AssistantMessage> = None;
    let mut final_message: Option<AssistantMessage> = None;
    while let Some(event) = stream.next().await {
        match &event {
            AssistantMessageEvent::Start => {
                let message = AssistantMessage::pending(&config.model, now(config.clock.as_ref()));
                context.messages.push(AgentMessage::Assistant(message.clone()));
                emit.emit(AgentEvent::MessageStart { message: AgentMessage::Assistant(message.clone()) }).await?;
                partial = Some(message);
            }
            AssistantMessageEvent::Done { message, .. } | AssistantMessageEvent::Error { error: message, .. } => {
                final_message = Some(message.clone());
                break;
            }
            _ => {
                if let Some(p) = partial.as_mut() {
                    fold_event(p, &event);
                    let snapshot = AgentMessage::Assistant(p.clone());
                    if let Some(last) = context.messages.last_mut() {
                        *last = snapshot.clone();
                    }
                    emit.emit(AgentEvent::MessageUpdate { assistant_message_event: event.clone(), message: snapshot })
                        .await?;
                }
            }
        }
    }
    let mut message = match final_message {
        Some(message) => message,
        None => {
            let mut message =
                partial.clone().unwrap_or_else(|| AssistantMessage::pending(&config.model, now(config.clock.as_ref())));
            message.stop_reason = StopReason::Error;
            message.error_message = Some("The model stream ended without a result.".to_owned());
            message
        }
    };
    message.thinking_level = Some(thinking_level);
    if partial.is_some() {
        if let Some(last) = context.messages.last_mut() {
            *last = AgentMessage::Assistant(message.clone());
        }
    } else {
        context.messages.push(AgentMessage::Assistant(message.clone()));
        emit.emit(AgentEvent::MessageStart { message: AgentMessage::Assistant(message.clone()) }).await?;
    }
    emit.emit(AgentEvent::MessageEnd { message: AgentMessage::Assistant(message.clone()) }).await?;
    Ok(message)
}

/// A batch's tool results.
#[derive(Debug, Clone)]
pub struct ToolBatch {
    /// Result messages in call order.
    pub messages: Vec<AgentToolResultMessage>,
    /// Every result asked to terminate.
    pub terminate: bool,
}

/// One finished call.
#[derive(Debug, Clone, PartialEq)]
pub struct FinalizedToolCall {
    /// The call.
    pub tool_call: ToolCall,
    /// Its result.
    pub result: AgentToolResult,
    /// Error flag.
    pub is_error: bool,
    /// Execution wall time.
    pub duration_ms: Option<f64>,
}

/// The truncated-batch error text.
pub fn truncated_tool_call_text(name: &str) -> String {
    format!(
        "Tool call \"{name}\" was not executed: the response hit the output token limit, so its arguments may be truncated. Re-issue the tool call with complete arguments."
    )
}

async fn fail_truncated_tool_calls(
    calls: &[ToolCall],
    emit: &dyn EventSink,
    clock: &dyn Clock,
) -> Result<ToolBatch, AgentError> {
    let mut messages = Vec::new();
    for call in calls {
        emit_start(call, emit).await?;
        let finalized = FinalizedToolCall {
            tool_call: call.clone(),
            result: AgentToolResult::error(truncated_tool_call_text(&call.name)),
            is_error: true,
            duration_ms: None,
        };
        emit_end(&finalized, emit).await?;
        let message = tool_result_message(&finalized, clock);
        emit_result_message(&message, emit).await?;
        messages.push(message);
    }
    Ok(ToolBatch { messages, terminate: false })
}

async fn emit_start(call: &ToolCall, emit: &dyn EventSink) -> Result<(), AgentError> {
    emit.emit(AgentEvent::ToolExecutionStart {
        tool_call_id: call.id.clone(),
        tool_name: call.name.clone(),
        args: Value::Object(call.arguments.clone()),
    })
    .await
}

async fn emit_end(finalized: &FinalizedToolCall, emit: &dyn EventSink) -> Result<(), AgentError> {
    emit.emit(AgentEvent::ToolExecutionEnd {
        tool_call_id: finalized.tool_call.id.clone(),
        tool_name: finalized.tool_call.name.clone(),
        result: finalized.result.clone(),
        is_error: finalized.is_error,
        duration_ms: finalized.duration_ms,
    })
    .await
}

async fn emit_result_message(message: &AgentToolResultMessage, emit: &dyn EventSink) -> Result<(), AgentError> {
    emit.emit(AgentEvent::MessageStart { message: AgentMessage::ToolResult(message.clone()) }).await?;
    emit.emit(AgentEvent::MessageEnd { message: AgentMessage::ToolResult(message.clone()) }).await
}

fn tool_result_message(finalized: &FinalizedToolCall, clock: &dyn Clock) -> AgentToolResultMessage {
    AgentToolResultMessage {
        tool_call_id: finalized.tool_call.id.clone(),
        tool_name: finalized.tool_call.name.clone(),
        content: finalized.result.content.clone(),
        details: finalized.result.details.clone(),
        usage: finalized.result.usage.clone(),
        is_error: finalized.is_error,
        duration_ms: finalized.duration_ms,
        timestamp: now(clock),
    }
}

fn shares_sequential(context: &AgentContext, calls: &[ToolCall]) -> bool {
    calls.iter().any(|call| {
        context.tool(&call.name).and_then(|t| t.execution_mode()) == Some(aiden_tools::seam::ExecutionMode::Sequential)
    })
}

async fn execute_tool_calls(
    context: &AgentContext,
    assistant: &AssistantMessage,
    calls: &[ToolCall],
    config: &LoopConfig,
    signal: &CancelSignal,
    emit: &dyn EventSink,
) -> Result<ToolBatch, AgentError> {
    let finalized =
        if config.tool_execution == ToolExecution::Sequential || shares_sequential(context, calls) {
            let mut done = Vec::new();
            for call in calls {
                emit_start(call, emit).await?;
                let finalized =
                    match prepare_tool_call(context, assistant, call, config.hooks.as_ref(), signal, &context.tools)
                        .await
                    {
                        Preparation::Immediate { result, is_error } => {
                            FinalizedToolCall { tool_call: call.clone(), result, is_error, duration_ms: None }
                        }
                        Preparation::Prepared(prepared) => {
                            let executed =
                                execute_prepared(&prepared, signal, config.clock.as_ref(), Some(emit)).await?;
                            finalize(context, assistant, &prepared, executed, config.hooks.as_ref(), signal).await
                        }
                    };
                emit_end(&finalized, emit).await?;
                let message = tool_result_message(&finalized, config.clock.as_ref());
                emit_result_message(&message, emit).await?;
                done.push((finalized, Some(message)));
            }
            done
        } else {
            #[allow(clippy::large_enum_variant, reason = "a short-lived local per call")]
            enum Slot {
                Done(FinalizedToolCall),
                Run(Prepared),
            }
            let mut slots = Vec::new();
            for call in calls {
                emit_start(call, emit).await?;
                match prepare_tool_call(context, assistant, call, config.hooks.as_ref(), signal, &context.tools).await {
                    Preparation::Immediate { result, is_error } => {
                        let finalized =
                            FinalizedToolCall { tool_call: call.clone(), result, is_error, duration_ms: None };
                        emit_end(&finalized, emit).await?;
                        slots.push(Slot::Done(finalized));
                    }
                    Preparation::Prepared(prepared) => slots.push(Slot::Run(prepared)),
                }
            }
            let runs = slots.into_iter().map(|slot| async move {
                match slot {
                    Slot::Done(finalized) => Ok(finalized),
                    Slot::Run(prepared) => {
                        if signal.is_cancelled() {
                            let finalized = FinalizedToolCall {
                                tool_call: prepared.tool_call.clone(),
                                result: AgentToolResult::error("Operation aborted"),
                                is_error: true,
                                duration_ms: None,
                            };
                            emit_end(&finalized, emit).await?;
                            return Ok(finalized);
                        }
                        let executed = execute_prepared(&prepared, signal, config.clock.as_ref(), Some(emit)).await?;
                        let finalized =
                            finalize(context, assistant, &prepared, executed, config.hooks.as_ref(), signal).await;
                        emit_end(&finalized, emit).await?;
                        Ok::<_, AgentError>(finalized)
                    }
                }
            });
            let ordered = futures_util::future::join_all(runs).await;
            let mut done = Vec::new();
            for finalized in ordered {
                done.push((finalized?, None));
            }
            done
        };
    let terminate = !finalized.is_empty() && finalized.iter().all(|(f, _)| f.result.terminate == Some(true));
    let mut messages = Vec::new();
    for (f, message) in finalized {
        let message = match message {
            Some(message) => message,
            None => {
                let message = tool_result_message(&f, config.clock.as_ref());
                emit_result_message(&message, emit).await?;
                message
            }
        };
        messages.push(message);
    }
    Ok(ToolBatch { messages, terminate })
}

/// A call ready to execute.
#[derive(Clone)]
pub struct Prepared {
    tool_call: ToolCall,
    tool: Arc<dyn AgentTool>,
    args: Object,
}

enum Preparation {
    Immediate { result: AgentToolResult, is_error: bool },
    Prepared(Prepared),
}

async fn prepare_tool_call(
    context: &AgentContext,
    assistant: &AssistantMessage,
    call: &ToolCall,
    hooks: &dyn AgentHooks,
    signal: &CancelSignal,
    tools: &[Arc<dyn AgentTool>],
) -> Preparation {
    let immediate = |text: String| Preparation::Immediate { result: AgentToolResult::error(text), is_error: true };
    if signal.is_cancelled() {
        return immediate("Operation aborted".to_owned());
    }
    let Some(tool) = tools.iter().find(|t| t.name() == call.name).cloned() else {
        return immediate(format!("Tool {} not found", call.name));
    };
    let prepared_args = tool.prepare_arguments(&call.arguments);
    let args_for_validation = prepared_args.as_ref().unwrap_or(&call.arguments);
    let args = match validate_tool_arguments(
        &call.name,
        tool.parameters(),
        args_for_validation,
        call.arguments_error.as_deref(),
    ) {
        Ok(args) => args,
        Err(message) => return immediate(message),
    };
    let before = hooks
        .before_tool_call(
            BeforeToolCallContext { assistant_message: assistant, tool_call: call, args: &args, context },
            signal,
        )
        .await;
    let mut args = args;
    match before {
        Err(error) => return immediate(error.0),
        Ok(result) => {
            if signal.is_cancelled() {
                return immediate("Operation aborted".to_owned());
            }
            if let Some(result) = result.as_ref()
                && result.block
            {
                let result = result.clone();
                let mut error = AgentToolResult::error(
                    result.reason.filter(|r| !r.is_empty()).unwrap_or_else(|| "Tool execution was blocked".to_owned()),
                );
                if result.terminate {
                    error.terminate = Some(true);
                }
                return Preparation::Immediate { result: error, is_error: true };
            }
            if let Some(rewritten) = result.and_then(|r| r.args) {
                args = rewritten;
            }
        }
    }
    Preparation::Prepared(Prepared { tool_call: call.clone(), tool, args })
}

struct Executed {
    result: AgentToolResult,
    is_error: bool,
    duration_ms: f64,
}

async fn execute_prepared(
    prepared: &Prepared,
    signal: &CancelSignal,
    clock: &dyn Clock,
    emit: Option<&dyn EventSink>,
) -> Result<Executed, AgentError> {
    let updates = ToolUpdates::new();
    let started = clock.monotonic();
    let outcome =
        prepared.tool.execute(&prepared.tool_call.id, prepared.args.clone(), signal.clone(), updates.clone()).await;
    let duration_ms = clock.monotonic().saturating_sub(started).as_millis() as f64;
    let partials = updates.close();
    if let Some(emit) = emit {
        for partial_result in partials {
            emit.emit(AgentEvent::ToolExecutionUpdate {
                tool_call_id: prepared.tool_call.id.clone(),
                tool_name: prepared.tool_call.name.clone(),
                args: Value::Object(prepared.tool_call.arguments.clone()),
                partial_result,
            })
            .await?;
        }
    }
    Ok(match outcome {
        Ok(result) => {
            let is_error = result.is_error == Some(true);
            Executed { result, is_error, duration_ms }
        }
        Err(failure) => Executed { result: AgentToolResult::error(failure.0), is_error: true, duration_ms },
    })
}

async fn finalize(
    context: &AgentContext,
    assistant: &AssistantMessage,
    prepared: &Prepared,
    executed: Executed,
    hooks: &dyn AgentHooks,
    signal: &CancelSignal,
) -> FinalizedToolCall {
    let mut result = executed.result;
    let mut is_error = executed.is_error;
    match hooks
        .after_tool_call(
            AfterToolCallContext {
                assistant_message: assistant,
                tool_call: &prepared.tool_call,
                args: &prepared.args,
                result: &result,
                is_error,
                context,
            },
            signal,
        )
        .await
    {
        Ok(Some(patch)) => {
            let structured = patch
                .structured_content
                .clone()
                .or_else(|| if patch.content.is_some() { None } else { result.structured_content.clone() });
            result = AgentToolResult {
                content: patch.content.unwrap_or(result.content),
                details: patch.details.or(result.details),
                usage: patch.usage.or(result.usage),
                terminate: patch.terminate.or(result.terminate),
                structured_content: structured,
                is_error: result.is_error,
            };
            is_error = patch.is_error.unwrap_or(is_error);
        }
        Ok(None) => {}
        Err(error) => {
            result = AgentToolResult::error(error.0);
            is_error = true;
        }
    }
    FinalizedToolCall {
        tool_call: prepared.tool_call.clone(),
        result,
        is_error,
        duration_ms: Some(executed.duration_ms),
    }
}

/// `runToolCall` options.
pub struct RunToolCallOptions<'a> {
    /// The issuing assistant message.
    pub assistant_message: &'a AssistantMessage,
    /// Context.
    pub context: &'a AgentContext,
    /// Tools to resolve against (defaults to the context's).
    pub tools: Option<&'a [Arc<dyn AgentTool>]>,
    /// Hooks.
    pub hooks: &'a dyn AgentHooks,
    /// Cancellation.
    pub signal: &'a CancelSignal,
    /// Clock.
    pub clock: &'a dyn Clock,
}

/// `runToolCall`: one nested call through preparation, validation, hooks and execution; emits
/// nothing and never fails.
pub async fn run_tool_call(tool_call: &ToolCall, options: RunToolCallOptions<'_>) -> FinalizedToolCall {
    let tools = options.tools.unwrap_or(&options.context.tools);
    match prepare_tool_call(options.context, options.assistant_message, tool_call, options.hooks, options.signal, tools)
        .await
    {
        Preparation::Immediate { result, is_error } => {
            FinalizedToolCall { tool_call: tool_call.clone(), result, is_error, duration_ms: None }
        }
        Preparation::Prepared(prepared) => {
            let executed = match execute_prepared(&prepared, options.signal, options.clock, None).await {
                Ok(executed) => executed,
                Err(error) => Executed { result: AgentToolResult::error(error.0), is_error: true, duration_ms: 0.0 },
            };
            finalize(options.context, options.assistant_message, &prepared, executed, options.hooks, options.signal)
                .await
        }
    }
}
