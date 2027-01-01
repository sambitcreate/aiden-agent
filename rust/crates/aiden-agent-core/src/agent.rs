//! pi-agent-core `agent.js`: the stateful wrapper around the loop with steering and
//! follow-up queues, listeners and run lifecycle.

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::Clock;
use aiden_pi_ai::{AssistantMessage, Content, Message, Model, StopReason, Usage};
use async_trait::async_trait;
use tokio::sync::watch;

use crate::agent_loop::{
    AfterToolCallContext, AfterToolCallResult, AgentContext, AgentError, AgentHooks, BeforeToolCallContext,
    BeforeToolCallResult, CompletedTurn, EventSink, LoopConfig, RequestSnapshot, StreamFn, ToolExecution, TurnAction,
    TurnUpdate, run_agent_loop, run_agent_loop_continue,
};
use crate::events::AgentEvent;
use crate::message::AgentMessage;
use crate::signal::CancelSignal;
use crate::tool::AgentTool;

/// How a queue drains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QueueMode {
    /// Everything at once.
    All,
    /// One message per poll (the default).
    #[default]
    OneAtATime,
}

#[derive(Debug, Default)]
struct PendingQueue {
    messages: VecDeque<AgentMessage>,
    mode: QueueMode,
}

impl PendingQueue {
    fn peek(&self) -> Vec<AgentMessage> {
        match self.mode {
            QueueMode::All => self.messages.iter().cloned().collect(),
            QueueMode::OneAtATime => self.messages.front().cloned().into_iter().collect(),
        }
    }
    fn drain(&mut self) -> Vec<AgentMessage> {
        let drained = self.peek();
        for _ in 0..drained.len() {
            self.messages.pop_front();
        }
        drained
    }
}

/// `AgentState`.
#[derive(Debug, Clone)]
pub struct AgentState {
    /// Model.
    pub model: Model,
    /// `off` or a level.
    pub thinking_level: String,
    /// Executable tools.
    pub tools: Vec<Arc<dyn AgentTool>>,
    /// Transcript.
    pub messages: Vec<AgentMessage>,
    /// A run is live.
    pub is_streaming: bool,
    /// The message being streamed.
    pub streaming_message: Option<AgentMessage>,
    /// Calls in flight.
    pub pending_tool_calls: BTreeSet<String>,
    /// The last turn's error.
    pub error_message: Option<String>,
}

impl std::fmt::Debug for dyn AgentTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// pi's `DEFAULT_MODEL`.
pub fn unknown_model() -> Model {
    Model {
        id: "unknown".to_owned(),
        name: "unknown".to_owned(),
        api: "unknown".to_owned(),
        provider: "unknown".to_owned(),
        base_url: String::new(),
        reasoning: false,
        thinking_level_map: None,
        input: Vec::new(),
        cost: aiden_pi_ai::ModelCost::default(),
        context_window: 0.0,
        max_tokens: 0.0,
        headers: None,
        compat: None,
        sampling_params: None,
        sampling_params_by_thinking_level: None,
        prompt_cache: None,
        input_limits: None,
    }
}

/// A subscriber; awaited in subscription order.
#[async_trait]
pub trait AgentListener: Send + Sync {
    /// One event with the run's signal.
    async fn on_event(&self, event: &AgentEvent, signal: &CancelSignal) -> Result<(), AgentError>;
}

/// `AgentOptions`.
pub struct AgentOptions {
    /// Initial model.
    pub model: Model,
    /// Initial thinking level.
    pub thinking_level: String,
    /// Initial tools.
    pub tools: Vec<Arc<dyn AgentTool>>,
    /// Initial transcript.
    pub messages: Vec<AgentMessage>,
    /// Loop hooks (steering and follow-up polls are the agent's own).
    pub hooks: Arc<dyn AgentHooks>,
    /// Model stream.
    pub stream: Arc<dyn StreamFn>,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// Batch scheduling.
    pub tool_execution: ToolExecution,
    /// Steering drain mode.
    pub steering_mode: QueueMode,
    /// Follow-up drain mode.
    pub follow_up_mode: QueueMode,
    /// Session id.
    pub session_id: Option<String>,
}

struct ActiveRun {
    signal: CancelSignal,
    done: watch::Receiver<bool>,
}

struct Inner {
    state: Mutex<AgentState>,
    steering: Mutex<PendingQueue>,
    follow_up: Mutex<PendingQueue>,
    listeners: Mutex<Vec<(u64, Arc<dyn AgentListener>)>>,
    next_listener: Mutex<u64>,
    active: Mutex<Option<ActiveRun>>,
    hooks: Arc<dyn AgentHooks>,
    stream: Arc<dyn StreamFn>,
    clock: Arc<dyn Clock>,
    tool_execution: ToolExecution,
    session_id: Option<String>,
}

/// `Agent`. Cheap to clone; clones share state.
#[derive(Clone)]
pub struct Agent(Arc<Inner>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Agent {
    /// `new Agent(options)`.
    pub fn new(options: AgentOptions) -> Self {
        let mut messages = options.messages;
        let declarations: Vec<_> = options.tools.iter().map(|t| crate::tool::tool_declaration(t.as_ref())).collect();
        if !matches!(messages.first(), Some(AgentMessage::System(_))) && !declarations.is_empty() {
            messages.insert(
                0,
                AgentMessage::System(aiden_pi_ai::SystemMessage {
                    content: aiden_pi_ai::MessageContent::Text(String::new()),
                    sections: None,
                    tools_added: Some(declarations),
                    tools_removed: None,
                    timestamp: 0.0,
                }),
            );
        }
        Self(Arc::new(Inner {
            state: Mutex::new(AgentState {
                model: options.model,
                thinking_level: options.thinking_level,
                tools: options.tools,
                messages,
                is_streaming: false,
                streaming_message: None,
                pending_tool_calls: BTreeSet::new(),
                error_message: None,
            }),
            steering: Mutex::new(PendingQueue { messages: VecDeque::new(), mode: options.steering_mode }),
            follow_up: Mutex::new(PendingQueue { messages: VecDeque::new(), mode: options.follow_up_mode }),
            listeners: Mutex::new(Vec::new()),
            next_listener: Mutex::new(0),
            active: Mutex::new(None),
            hooks: options.hooks,
            stream: options.stream,
            clock: options.clock,
            tool_execution: options.tool_execution,
            session_id: options.session_id,
        }))
    }

    /// A snapshot of the state.
    pub fn state(&self) -> AgentState {
        lock(&self.0.state).clone()
    }

    /// Replace the transcript.
    pub fn set_messages(&self, messages: Vec<AgentMessage>) {
        lock(&self.0.state).messages = messages;
    }

    /// Replace the tools.
    pub fn set_tools(&self, tools: Vec<Arc<dyn AgentTool>>) {
        lock(&self.0.state).tools = tools;
    }

    /// Replace the model.
    pub fn set_model(&self, model: Model) {
        lock(&self.0.state).model = model;
    }

    /// Set the thinking level.
    pub fn set_thinking_level(&self, level: impl Into<String>) {
        lock(&self.0.state).thinking_level = level.into();
    }

    /// `subscribe(listener)`; the returned id unsubscribes.
    pub fn subscribe(&self, listener: Arc<dyn AgentListener>) -> u64 {
        let mut next = lock(&self.0.next_listener);
        *next += 1;
        lock(&self.0.listeners).push((*next, listener));
        *next
    }

    /// Remove a listener.
    pub fn unsubscribe(&self, id: u64) {
        lock(&self.0.listeners).retain(|(i, _)| *i != id);
    }

    /// `steer(message)`.
    pub fn steer(&self, message: AgentMessage) {
        lock(&self.0.steering).messages.push_back(message);
    }

    /// `followUp(message)`.
    pub fn follow_up(&self, message: AgentMessage) {
        lock(&self.0.follow_up).messages.push_back(message);
    }

    /// `clearSteeringQueue()`.
    pub fn clear_steering_queue(&self) {
        lock(&self.0.steering).messages.clear();
    }

    /// `clearFollowUpQueue()`.
    pub fn clear_follow_up_queue(&self) {
        lock(&self.0.follow_up).messages.clear();
    }

    /// `clearAllQueues()`.
    pub fn clear_all_queues(&self) {
        self.clear_steering_queue();
        self.clear_follow_up_queue();
    }

    /// `hasQueuedMessages()`.
    pub fn has_queued_messages(&self) -> bool {
        !lock(&self.0.steering).messages.is_empty() || !lock(&self.0.follow_up).messages.is_empty()
    }

    /// Queued steering messages, oldest first.
    pub fn queued_steering(&self) -> Vec<AgentMessage> {
        lock(&self.0.steering).messages.iter().cloned().collect()
    }

    /// Queued follow-ups, oldest first.
    pub fn queued_follow_ups(&self) -> Vec<AgentMessage> {
        lock(&self.0.follow_up).messages.iter().cloned().collect()
    }

    /// `peekQueuedMessages()`.
    pub fn peek_queued_messages(&self) -> Vec<AgentMessage> {
        let steering = lock(&self.0.steering).peek();
        if steering.is_empty() { lock(&self.0.follow_up).peek() } else { steering }
    }

    /// The live run's signal.
    pub fn signal(&self) -> Option<CancelSignal> {
        lock(&self.0.active).as_ref().map(|a| a.signal.clone())
    }

    /// Whether a run is live.
    pub fn is_running(&self) -> bool {
        lock(&self.0.active).is_some()
    }

    /// `abort()`.
    pub fn abort(&self) {
        if let Some(active) = lock(&self.0.active).as_ref() {
            active.signal.cancel();
        }
    }

    /// `waitForIdle()`.
    pub async fn wait_for_idle(&self) {
        let receiver = lock(&self.0.active).as_ref().map(|a| a.done.clone());
        if let Some(mut receiver) = receiver {
            // A dropped sender means the run already finished.
            receiver.wait_for(|done| *done).await.ok();
        }
    }

    /// `reset()`.
    pub fn reset(&self) -> Result<(), AgentError> {
        if self.is_running() {
            return Err(AgentError::new("Agent is already processing. Wait for completion before resetting."));
        }
        let mut state = lock(&self.0.state);
        let llm: Vec<Message> = state.messages.iter().filter_map(AgentMessage::to_llm).collect();
        let baseline = aiden_pi_ai::transcript::current_system_message(&llm);
        state.messages = baseline.map(AgentMessage::System).into_iter().collect();
        state.is_streaming = false;
        state.streaming_message = None;
        state.pending_tool_calls.clear();
        state.error_message = None;
        drop(state);
        self.clear_all_queues();
        Ok(())
    }

    /// `prompt(messages)`.
    pub async fn prompt(&self, messages: Vec<AgentMessage>) -> Result<(), AgentError> {
        if self.is_running() {
            return Err(AgentError::new(
                "Agent is already processing a prompt. Use steer() or followUp() to queue messages, or wait for completion.",
            ));
        }
        self.run_prompt_messages(messages, false).await
    }

    /// `prompt(text)`.
    pub async fn prompt_text(&self, text: &str) -> Result<(), AgentError> {
        let now = self.0.clock.now_ms() as f64;
        self.prompt(vec![AgentMessage::user_text(text, now)]).await
    }

    /// `continue()`.
    pub async fn continue_run(&self) -> Result<(), AgentError> {
        if self.is_running() {
            return Err(AgentError::new("Agent is already processing. Wait for completion before continuing."));
        }
        let last_is_assistant = {
            let state = lock(&self.0.state);
            let Some(last) = state.messages.last() else {
                return Err(AgentError::new("No messages to continue from"));
            };
            if state.messages.iter().all(|m| matches!(m, AgentMessage::System(_))) {
                return Err(AgentError::new("No messages to continue from"));
            }
            matches!(last, AgentMessage::Assistant(_))
        };
        if last_is_assistant {
            let steering = lock(&self.0.steering).drain();
            if !steering.is_empty() {
                return self.run_prompt_messages(steering, true).await;
            }
            let follow_ups = lock(&self.0.follow_up).drain();
            if !follow_ups.is_empty() {
                return self.run_prompt_messages(follow_ups, false).await;
            }
            return Err(AgentError::new("Cannot continue from message role: assistant"));
        }
        self.run_with_lifecycle(None, false).await
    }

    async fn run_prompt_messages(
        &self,
        messages: Vec<AgentMessage>,
        skip_initial_steering: bool,
    ) -> Result<(), AgentError> {
        self.run_with_lifecycle(Some(messages), skip_initial_steering).await
    }

    fn loop_config(&self, skip_initial_steering: bool) -> LoopConfig {
        let state = lock(&self.0.state);
        LoopConfig {
            model: state.model.clone(),
            reasoning: (state.thinking_level != "off").then(|| state.thinking_level.clone()),
            tool_execution: self.0.tool_execution,
            session_id: self.0.session_id.clone(),
            hooks: Arc::new(AgentLoopHooks {
                agent: self.clone(),
                skip_initial_steering: AtomicBool::new(skip_initial_steering),
            }),
            stream: self.0.stream.clone(),
            clock: self.0.clock.clone(),
        }
    }

    async fn run_with_lifecycle(
        &self,
        prompts: Option<Vec<AgentMessage>>,
        skip_initial_steering: bool,
    ) -> Result<(), AgentError> {
        let signal = CancelSignal::new();
        let (done_tx, done_rx) = watch::channel(false);
        {
            let mut active = lock(&self.0.active);
            if active.is_some() {
                return Err(AgentError::new("Agent is already processing."));
            }
            *active = Some(ActiveRun { signal: signal.clone(), done: done_rx });
        }
        {
            let mut state = lock(&self.0.state);
            state.is_streaming = true;
            state.streaming_message = None;
            state.error_message = None;
        }
        let context = {
            let state = lock(&self.0.state);
            AgentContext { messages: state.messages.clone(), tools: state.tools.clone() }
        };
        let config = self.loop_config(skip_initial_steering);
        let sink = AgentSink(self.clone());
        let outcome = match prompts {
            Some(prompts) => run_agent_loop(prompts, context, config, &sink, &signal).await.map(drop),
            None => run_agent_loop_continue(context, config, &sink, &signal).await.map(drop),
        };
        if let Err(error) = outcome {
            self.handle_run_failure(&error, signal.is_cancelled()).await;
        }
        {
            let mut state = lock(&self.0.state);
            state.is_streaming = false;
            state.streaming_message = None;
            state.pending_tool_calls.clear();
        }
        *lock(&self.0.active) = None;
        done_tx.send(true).ok();
        Ok(())
    }

    async fn handle_run_failure(&self, error: &AgentError, aborted: bool) {
        let model = lock(&self.0.state).model.clone();
        let mut failure = AssistantMessage::pending(&model, self.0.clock.now_ms() as f64);
        failure.content = vec![Content::text("")];
        failure.usage = Usage::default();
        failure.stop_reason = if aborted { StopReason::Aborted } else { StopReason::Error };
        failure.error_message = Some(error.0.clone());
        let message = AgentMessage::Assistant(failure);
        for event in [
            AgentEvent::MessageStart { message: message.clone() },
            AgentEvent::MessageEnd { message: message.clone() },
            AgentEvent::TurnEnd { message: message.clone(), tool_results: Vec::new() },
            AgentEvent::AgentEnd { messages: vec![message.clone()] },
        ] {
            // A listener that throws while reporting a failure has nowhere further to go.
            self.process_event(event).await.ok();
        }
    }

    async fn process_event(&self, event: AgentEvent) -> Result<(), AgentError> {
        {
            let mut state = lock(&self.0.state);
            match &event {
                AgentEvent::MessageStart { message } | AgentEvent::MessageUpdate { message, .. } => {
                    state.streaming_message = Some(message.clone());
                }
                AgentEvent::MessageEnd { message } => {
                    state.streaming_message = None;
                    state.messages.push(message.clone());
                }
                AgentEvent::ToolExecutionStart { tool_call_id, .. } => {
                    state.pending_tool_calls.insert(tool_call_id.clone());
                }
                AgentEvent::ToolExecutionEnd { tool_call_id, .. } => {
                    state.pending_tool_calls.remove(tool_call_id);
                }
                AgentEvent::TurnEnd { message: AgentMessage::Assistant(m), .. } => {
                    if let Some(error) = &m.error_message {
                        state.error_message = Some(error.clone());
                    }
                }
                AgentEvent::AgentEnd { .. } => state.streaming_message = None,
                _ => {}
            }
        }
        let Some(signal) = self.signal() else {
            return Err(AgentError::new("Agent listener invoked outside active run"));
        };
        let listeners: Vec<_> = lock(&self.0.listeners).iter().map(|(_, l)| l.clone()).collect();
        for listener in listeners {
            listener.on_event(&event, &signal).await?;
        }
        Ok(())
    }
}

struct AgentSink(Agent);

#[async_trait]
impl EventSink for AgentSink {
    async fn emit(&self, event: AgentEvent) -> Result<(), AgentError> {
        self.0.process_event(event).await
    }
}

struct AgentLoopHooks {
    agent: Agent,
    skip_initial_steering: AtomicBool,
}

#[async_trait]
impl AgentHooks for AgentLoopHooks {
    async fn convert_to_llm(&self, messages: &[AgentMessage]) -> Result<Vec<Message>, AgentError> {
        self.agent.0.hooks.convert_to_llm(messages).await
    }
    async fn transform_context(
        &self,
        messages: Vec<AgentMessage>,
        signal: &CancelSignal,
    ) -> Result<Vec<AgentMessage>, AgentError> {
        self.agent.0.hooks.transform_context(messages, signal).await
    }
    async fn get_api_key(&self, provider: &str) -> Option<String> {
        self.agent.0.hooks.get_api_key(provider).await
    }
    async fn before_tool_call(
        &self,
        call: BeforeToolCallContext<'_>,
        signal: &CancelSignal,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        self.agent.0.hooks.before_tool_call(call, signal).await
    }
    async fn after_tool_call(
        &self,
        call: AfterToolCallContext<'_>,
        signal: &CancelSignal,
    ) -> Result<Option<AfterToolCallResult>, AgentError> {
        self.agent.0.hooks.after_tool_call(call, signal).await
    }
    async fn finish_turn(&self, turn: &CompletedTurn, signal: &CancelSignal) -> Result<Option<TurnAction>, AgentError> {
        self.agent.0.hooks.finish_turn(turn, signal).await
    }
    async fn prepare_request(
        &self,
        request: &RequestSnapshot,
        signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        self.agent.0.hooks.prepare_request(request, signal).await
    }
    async fn prepare_next_turn(
        &self,
        turn: &CompletedTurn,
        signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        self.agent.0.hooks.prepare_next_turn(turn, signal).await
    }
    async fn steering_messages(&self) -> Vec<AgentMessage> {
        if self.skip_initial_steering.swap(false, Ordering::SeqCst) {
            return Vec::new();
        }
        lock(&self.agent.0.steering).drain()
    }
    async fn follow_up_messages(&self) -> Vec<AgentMessage> {
        lock(&self.agent.0.follow_up).drain()
    }
}
