//! Shared harness builders (`testHarness`, `managedTestHarness`).

use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentError;
use aiden_agent_core::{AgentHooks, AgentMessage, AgentTool, NoHooks, ToolExecution};
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_runtime::{
    AppendEach, AppendMessages, ContinueEvent, Durability, FaultReporter, HarnessOptions, RetryEvent, RunCallbacks,
    RuntimeExtension, RuntimeHarness, SessionPort, StopEvent,
};
use aiden_agent_testkit::{FauxModel, FauxStep, clock, ids, memory_session, user};
use aiden_compaction::{Coordinator, CoordinatorOptions, DEFAULT_COMPACTION_SETTINGS, ProviderRetry};
use async_trait::async_trait;

/// `testHarness` options.
#[derive(Default)]
pub struct Plain {
    pub tools: Vec<Arc<dyn AgentTool>>,
    pub host: Option<Arc<dyn AgentHooks>>,
    pub extensions: Vec<Arc<dyn RuntimeExtension>>,
    pub on_fault: Option<FaultReporter>,
}

/// `testHarness(responses, options)`.
pub fn plain(model: &FauxModel, options: Plain) -> RuntimeHarness {
    RuntimeHarness::new(HarnessOptions {
        model: model.model(),
        thinking_level: "off".to_owned(),
        tools: options.tools,
        messages: Vec::new(),
        stream: Arc::new(model.clone()),
        host: options.host.unwrap_or_else(|| Arc::new(NoHooks)),
        extensions: options.extensions,
        spending_limit_reached: None,
        on_fault: options.on_fault,
        durability: None,
        accounting: None,
        tool_execution: ToolExecution::Parallel,
        clock: clock(),
        ids: ids(),
    })
}

/// Wraps the managed journal.
pub type WrapSession = fn(Arc<MemorySession>) -> Arc<dyn SessionPort>;

/// `managedTestHarness` options.
pub struct Managed {
    pub tools: Vec<Arc<dyn AgentTool>>,
    pub host: Option<Arc<dyn AgentHooks>>,
    pub max_retries: u32,
    pub retry_delay_ms: f64,
    /// `appendInput` / `appendMessages` override.
    pub append: Option<Arc<dyn AppendMessages>>,
    /// Wraps the journal the harness sees (the compaction coordinator keeps the plain one).
    pub session: Option<WrapSession>,
}

impl Default for Managed {
    fn default() -> Self {
        Self { tools: Vec::new(), host: None, max_retries: 1, retry_delay_ms: 500.0, append: None, session: None }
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
    let model = FauxModel::new(steps);
    let session = memory_session("managed");
    let coordinator = Coordinator::new(CoordinatorOptions {
        session: session.clone(),
        runtime: Arc::new(model.clone()),
        model: model.model(),
        thinking_level: Some("off".to_owned()),
        settings: DEFAULT_COMPACTION_SETTINGS,
        provider_retry: ProviderRetry {
            enabled: true,
            max_retries: options.max_retries,
            base_delay_ms: options.retry_delay_ms,
        },
        clock: clock(),
        ids: ids(),
        on_event: None,
    })
    .expect("feasible settings");
    let harness = RuntimeHarness::new(HarnessOptions {
        model: model.model(),
        thinking_level: "off".to_owned(),
        tools: options.tools,
        messages: Vec::new(),
        stream: Arc::new(model.clone()),
        host: options.host.unwrap_or_else(|| Arc::new(NoHooks)),
        extensions: Vec::new(),
        spending_limit_reached: None,
        on_fault: None,
        durability: Some(Durability {
            session: match options.session {
                Some(wrap) => wrap(session.clone()),
                None => session.clone(),
            },
            compaction: Arc::new(coordinator),
            append_messages: options.append.unwrap_or_else(|| Arc::new(AppendEach)),
            effects: None,
        }),
        accounting: None,
        tool_execution: ToolExecution::Parallel,
        clock: clock(),
        ids: ids(),
    });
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
