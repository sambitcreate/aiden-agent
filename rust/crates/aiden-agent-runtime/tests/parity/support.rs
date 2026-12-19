//! Shared harness builders (`testHarness`, `managedTestHarness`).

use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentError;
use aiden_agent_core::{AgentHooks, AgentMessage, AgentTool, NoHooks, ToolExecution};
use aiden_agent_runtime::harness::HarnessExtras;
use aiden_agent_runtime::ports::CompactionPort;
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_runtime::{
    AppendEach, AppendMessages, ContinueEvent, Durability, EffectBinding, FaultReporter, HarnessOptions, RetryEvent,
    RunCallbacks, RuntimeExtension, RuntimeHarness, SessionPort, StopEvent,
};
use aiden_agent_testkit::{FauxModel, FauxStep, clock, ids, memory_session, user};
use aiden_compaction::{
    CompactionSettings, Coordinator, CoordinatorOptions, DEFAULT_COMPACTION_SETTINGS, ProviderRetry,
};
use aiden_core::{Clock, IdSource};
use aiden_pi_ai::Model;
use async_trait::async_trait;

/// `testHarness` options.
#[derive(Default)]
pub struct Plain {
    pub tools: Vec<Arc<dyn AgentTool>>,
    pub host: Option<Arc<dyn AgentHooks>>,
    pub extensions: Vec<Arc<dyn RuntimeExtension>>,
    pub on_fault: Option<FaultReporter>,
    pub messages: Vec<AgentMessage>,
    pub thinking_level: Option<String>,
    pub stream: Option<Arc<dyn aiden_agent_core::StreamFn>>,
    pub extras: HarnessExtras,
}

/// `testHarness(responses, options)`.
pub fn plain(model: &FauxModel, options: Plain) -> RuntimeHarness {
    RuntimeHarness::with_extras(
        HarnessOptions {
            model: model.model(),
            thinking_level: options.thinking_level.unwrap_or_else(|| "off".to_owned()),
            tools: options.tools,
            messages: options.messages,
            stream: options.stream.unwrap_or_else(|| Arc::new(model.clone())),
            host: options.host.unwrap_or_else(|| Arc::new(NoHooks)),
            extensions: options.extensions,
            spending_limit_reached: None,
            on_fault: options.on_fault,
            durability: None,
            accounting: None,
            tool_execution: ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        },
        options.extras,
    )
}

/// Wraps the managed journal.
pub type WrapSession = fn(Arc<MemorySession>) -> Arc<dyn SessionPort>;

/// `managedTestHarness` options.
pub struct Managed {
    pub tools: Vec<Arc<dyn AgentTool>>,
    pub host: Option<Arc<dyn AgentHooks>>,
    pub extensions: Vec<Arc<dyn RuntimeExtension>>,
    pub max_retries: u32,
    pub retry_delay_ms: f64,
    /// `appendInput` / `appendMessages` override.
    pub append: Option<Arc<dyn AppendMessages>>,
    /// Wraps the journal the harness sees (the compaction coordinator keeps the plain one).
    pub session: Option<WrapSession>,
    /// Wraps the journal shared with both the harness and the compaction coordinator.
    pub shared_session: Option<WrapSession>,
    /// Existing session to reuse instead of creating a fresh `MemorySession` (`options.session`).
    pub initial_session: Option<Arc<MemorySession>>,
    pub effects: Option<EffectBinding>,
    pub extras: HarnessExtras,
    pub model: Option<Model>,
    pub thinking_level: Option<String>,
    pub messages: Vec<AgentMessage>,
    pub on_fault: Option<FaultReporter>,
    pub spending_limit_reached: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub compaction: Option<Arc<dyn CompactionPort>>,
    pub compaction_settings: Option<CompactionSettings>,
    pub clock: Option<Arc<dyn Clock>>,
    pub ids: Option<Arc<dyn IdSource>>,
}

impl Default for Managed {
    fn default() -> Self {
        Self {
            tools: Vec::new(),
            host: None,
            extensions: Vec::new(),
            max_retries: 1,
            retry_delay_ms: 500.0,
            append: None,
            session: None,
            shared_session: None,
            initial_session: None,
            effects: None,
            extras: HarnessExtras::default(),
            model: None,
            thinking_level: None,
            messages: Vec::new(),
            on_fault: None,
            spending_limit_reached: None,
            compaction: None,
            compaction_settings: None,
            clock: None,
            ids: None,
        }
    }
}

/// A managed harness, its model and its journal.
pub struct ManagedHarness {
    pub model: FauxModel,
    pub harness: RuntimeHarness,
    pub session: Arc<MemorySession>,
}

/// `managedTestHarness(responses, options)`.
pub fn managed(steps: Vec<FauxStep>, options: Managed) -> ManagedHarness {
    let clk: Arc<dyn Clock> = options.clock.unwrap_or_else(|| clock());
    let id_src: Arc<dyn IdSource> = options.ids.unwrap_or_else(|| ids());
    let model = match options.model {
        Some(m) => FauxModel::with_model(m, steps),
        None => FauxModel::new(steps),
    }
    .with_clock(clk.clone());
    let session = options.initial_session.unwrap_or_else(|| memory_session("managed"));
    let shared: Arc<dyn SessionPort> = match options.shared_session {
        Some(wrap) => wrap(session.clone()),
        None => session.clone(),
    };
    let thinking = options.thinking_level.unwrap_or_else(|| "off".to_owned());
    let compaction: Arc<dyn CompactionPort> = match options.compaction {
        Some(port) => port,
        None => Arc::new(
            Coordinator::new(CoordinatorOptions {
                session: shared.clone(),
                runtime: Arc::new(model.clone()),
                model: model.model(),
                thinking_level: Some(thinking.clone()),
                settings: options.compaction_settings.unwrap_or(DEFAULT_COMPACTION_SETTINGS),
                provider_retry: ProviderRetry {
                    enabled: true,
                    max_retries: options.max_retries,
                    base_delay_ms: options.retry_delay_ms,
                },
                clock: clk.clone(),
                ids: id_src.clone(),
                on_event: None,
            })
            .expect("feasible settings"),
        ),
    };
    let harness = RuntimeHarness::with_extras(
        HarnessOptions {
            model: model.model(),
            thinking_level: thinking,
            tools: options.tools,
            messages: options.messages,
            stream: Arc::new(model.clone()),
            host: options.host.unwrap_or_else(|| Arc::new(NoHooks)),
            extensions: options.extensions,
            spending_limit_reached: options.spending_limit_reached,
            on_fault: options.on_fault,
            durability: Some(Durability {
                session: match options.session {
                    Some(wrap) => wrap(session.clone()),
                    None => shared,
                },
                compaction,
                append_messages: options.append.unwrap_or_else(|| Arc::new(AppendEach)),
                effects: options.effects,
            }),
            accounting: None,
            tool_execution: ToolExecution::Parallel,
            clock: clk,
            ids: id_src,
        },
        options.extras,
    );
    ManagedHarness { model, harness, session }
}

/// `cutOffPrompt(text)`.
pub fn prompt(text: &str) -> AgentMessage {
    user(text)
}

/// An `onStop` hook.
pub type StopHook = Box<dyn Fn(&StopEvent) -> Result<Option<String>, AgentError> + Send + Sync>;

/// Callbacks that record what a managed run reports.
#[derive(Default)]
pub struct Recorded {
    pub retries: Mutex<Vec<RetryEvent>>,
    pub continues: Mutex<Vec<ContinueEvent>>,
    pub stops: Mutex<Vec<(u32, u32, String)>>,
    pub on_stop: Option<StopHook>,
    pub on_retry: Option<Box<dyn Fn() + Send + Sync>>,
}

#[async_trait]
impl RunCallbacks for Recorded {
    async fn on_retry(&self, event: RetryEvent) -> Result<(), AgentError> {
        self.retries.lock().unwrap().push(event);
        if let Some(hook) = &self.on_retry {
            hook();
        }
        Ok(())
    }
    async fn on_continue(&self, event: ContinueEvent) -> Result<(), AgentError> {
        self.continues.lock().unwrap().push(event);
        Ok(())
    }
    async fn on_stop(&self, event: StopEvent) -> Result<Option<String>, AgentError> {
        self.stops.lock().unwrap().push((
            event.continuations,
            event.max_continuations,
            aiden_agent_core::message::assistant_text(&event.final_message, ""),
        ));
        match &self.on_stop {
            Some(hook) => hook(&event),
            None => Ok(None),
        }
    }
}
