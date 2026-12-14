//! port-of: main/services/subagents/agent-compatibility.test.ts
//!
//! The child-runtime cases that need the child's own Pi harness: compaction, the generation
//! context transform and the chat's spending cap on paid summaries. Each runs a real
//! [`SubagentChildHarness`] (TS `SubagentRuntimeRegistry.create` → `PiAgentRuntimeHarness`) on a
//! scripted provider, as TS runs a registry child on `createFauxCore`. As in TS, summaries and
//! replies share one provider: a request is a summary when its context names the context
//! summarization assistant.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AgentMessage, AgentToolResult, AssistantEventStream, StreamFn, StreamRequest};
use aiden_agent_runtime::{CompletionRequest, ModelRuntimePort, OutcomeKind};
use aiden_compaction::ProviderRetry;
use aiden_generation_core::compaction::{CompactionEngine, CompactionModelBudget, CompactionModelOverrides};
use aiden_json::Value;
use aiden_limits::spending_core::{ScopeKind, SpendingOwner};
use aiden_limits::spending_service::{SpendingPersistence, SpendingService, SpendingServiceDependencies};
use aiden_pi_ai::faux::{faux_assistant_message, faux_model, faux_text, faux_tool_call};
use aiden_pi_ai::{AssistantMessage, AssistantMessageEvent, Message, Model, StopReason};
use aiden_subagent_tools::child_harness::{SubagentChildHarness, SubagentChildHarnessSpec};
use aiden_subagents::child_runtime::AssembledChildTool;

type Respond = Arc<dyn Fn(&str) -> AssistantMessage + Send + Sync>;

/// `createFauxCore({ provider, models })` with `setResponses`: one queue for every request, the
/// child's replies and its compaction summaries alike (TS `core.streamSimple`).
#[derive(Clone)]
struct Core {
    model: Model,
    calls: Arc<AtomicUsize>,
    responses: Arc<Mutex<VecDeque<Respond>>>,
}

impl Core {
    fn new(provider: &str, id: &str, context_window: f64) -> Self {
        let model = Model { id: id.to_owned(), provider: provider.to_owned(), context_window, ..faux_model() };
        Self { model, calls: Arc::default(), responses: Arc::default() }
    }

    fn set_responses(&self, responses: Vec<Respond>) {
        *self.responses.lock().unwrap() = responses.into();
    }

    /// `core.state.callCount`.
    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn next(&self, serialized: &str) -> AssistantMessage {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let respond = self.responses.lock().unwrap().pop_front();
        let mut message = match respond {
            Some(respond) => respond(serialized),
            None => {
                let mut error = faux_assistant_message(Vec::new(), StopReason::Error, 0.0);
                error.error_message = Some("No more faux responses queued".to_owned());
                error
            }
        };
        message.api = self.model.api.clone();
        message.provider = self.model.provider.clone();
        message.model = self.model.id.clone();
        message
    }
}

fn serialize(system_prompt: Option<&str>, messages: &[Message]) -> String {
    let messages = aiden_json::to_string(&aiden_json::to_value(messages).unwrap());
    match system_prompt {
        Some(prompt) => {
            format!("{{\"systemPrompt\":{},\"messages\":{messages}}}", aiden_json::to_string(&Value::from(prompt)))
        }
        None => format!("{{\"messages\":{messages}}}"),
    }
}

fn reply_stream(message: AssistantMessage) -> AssistantEventStream {
    let event = if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
        AssistantMessageEvent::Error { reason: message.stop_reason, error: message }
    } else {
        AssistantMessageEvent::Done { reason: message.stop_reason, message }
    };
    Box::pin(futures_util::stream::iter(vec![AssistantMessageEvent::Start, event]))
}

#[async_trait::async_trait]
impl StreamFn for Core {
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        let message = self.next(&serialize(None, &request.messages));
        Ok(reply_stream(message))
    }
}

#[async_trait::async_trait]
impl ModelRuntimePort for Core {
    fn stream_fn(&self) -> Arc<dyn StreamFn> {
        Arc::new(self.clone())
    }

    async fn complete(&self, request: CompletionRequest) -> Result<AssistantMessage, AgentError> {
        Ok(self.next(&serialize(Some(&request.system_prompt), &request.messages)))
    }
}

fn text(content: &str) -> AssistantMessage {
    faux_assistant_message(vec![faux_text(content)], StopReason::Stop, 0.0)
}

fn respond(f: impl Fn(&str) -> AssistantMessage + Send + Sync + 'static) -> Respond {
    Arc::new(f)
}

fn semantic_checkpoint_summary(label: &str) -> String {
    format!(
        "## Goal\n{label}\n\n## Constraints & Preferences\n- none\n\n## Progress\n### Done\n- [x] preserved state\n\n### In Progress\n- [ ] continue\n\n### Blocked\n- none\n\n## Key Decisions\n- preserve continuity\n\n## Next Steps\n1. Continue\n\n## Critical Context\n- {label}"
    )
}

struct Child {
    tools: Vec<AssembledChildTool>,
    initial_messages: Vec<AgentMessage>,
    overrides: Option<CompactionModelOverrides>,
    stream: Option<Arc<dyn StreamFn>>,
    summary_accounting: Option<aiden_compaction::SummaryAccounting>,
    summary_refusal: Option<aiden_compaction::SummaryRefusal>,
    system_prompt: &'static str,
}

impl Default for Child {
    fn default() -> Self {
        Self {
            tools: Vec::new(),
            initial_messages: Vec::new(),
            overrides: None,
            stream: None,
            summary_accounting: None,
            summary_refusal: None,
            system_prompt: "Complete one bounded child task.",
        }
    }
}

/// `registry.create({ authority, groupId, runtime, thinkingLevel: "high", systemPrompt, tools, initialMessages })`.
fn create_child(core: &Core, child: Child) -> Arc<SubagentChildHarness> {
    SubagentChildHarness::create(SubagentChildHarnessSpec {
        session_id: "subagent:compatibility:child".to_owned(),
        run_id: "child-compatibility".to_owned(),
        parent_run_id: "compatibility-generation".to_owned(),
        model: core.model.clone(),
        thinking_level: "high".to_owned(),
        system_prompt: child.system_prompt.to_owned(),
        tools: child.tools,
        initial_messages: child.initial_messages,
        before_tool_call: None,
        prepare_next_turn: None,
        stream: child.stream.unwrap_or_else(|| Arc::new(core.clone())),
        runtime: Arc::new(core.clone()),
        compaction_overrides: child.overrides,
        compaction_engine: CompactionEngine::Llm,
        summary_accounting: child.summary_accounting,
        summary_refusal: child.summary_refusal,
        append_messages: None,
        on_journal_error: None,
        provider_retry: ProviderRetry { enabled: false, max_retries: 0, base_delay_ms: 0.0 },
        clock: aiden_agent_testkit::clock(),
        ids: aiden_agent_testkit::ids(),
        keeps_prefix: true,
        cached_fork_prefix: None,
    })
    .expect("child harness")
}

/// ts: child bounds an irreducible active tool output before the next provider call
#[tokio::test]
async fn child_bounds_an_irreducible_active_tool_output_before_the_next_provider_call() {
    let core = Core::new("aiden-compat-context", "compat-context", 8_192.0);
    let second_context = Arc::new(Mutex::new(String::new()));
    let respond_after_tool = {
        let second_context = Arc::clone(&second_context);
        respond(move |serialized| {
            if serialized.contains("context summarization assistant") {
                if serialized.contains("PREFIX of a turn") {
                    return text(
                        "## Original Request\nRead the oversized payload.\n\n## Early Progress\n- Read completed into a semantic history checkpoint.\n\n## Context for Suffix\n- Continue from bounded evidence.",
                    );
                }
                return text(&semantic_checkpoint_summary("semantic history checkpoint"));
            }
            if serialized.contains("Continue from the compacted checkpoint") {
                return text("continued from checkpoint");
            }
            *second_context.lock().unwrap() = serialized.to_owned();
            text("bounded")
        })
    };
    let mut responses = vec![respond(|_| {
        faux_assistant_message(
            vec![faux_tool_call("call-1", "oversized_read", aiden_json::Object::new())],
            StopReason::ToolUse,
            0.0,
        )
    })];
    responses.extend((0..64).map(|_| Arc::clone(&respond_after_tool)));
    core.set_responses(responses);
    let oversized_read = AssembledChildTool {
        name: "oversized_read".to_owned(),
        label: "Oversized read".to_owned(),
        description: "Returns a deliberately oversized compatibility payload.".to_owned(),
        parameters: serde_json::json!({ "type": "object", "properties": {} }),
        execute: Arc::new(|_call_id, _args| {
            Box::pin(async { Ok(AgentToolResult::text(format!("START-{}-END", "x".repeat(200_000)))) })
        }),
    };
    let child = create_child(&core, Child { tools: vec![oversized_read], ..Child::default() });

    let outcome = child.run("Read the oversized payload, then conclude.".to_owned()).await.unwrap();

    assert_eq!(outcome.kind, OutcomeKind::Completed, "{outcome:?}");
    assert!(core.call_count() >= 2);
    let second_context = second_context.lock().unwrap().clone();
    assert!(second_context.contains("payload omitted to stay within the model context window"), "{second_context}");
    assert!(!second_context.contains(&format!("START-{}", "x".repeat(1_000))));
    assert!(second_context.len() < 100_000);
    assert_eq!(core.call_count(), 2, "bounded active output does not need a summary request");
    let messages = child.messages();
    assert_eq!(messages[0].role(), "system");
    assert_eq!(messages[1].role(), "user");
    assert!(!messages.iter().any(|message| message.role() == "compactionSummary"));
}

/// `longForkHistory()`.
fn long_fork_history() -> Vec<AgentMessage> {
    (0..10)
        .flat_map(|index| {
            let mut answer = text(&format!("FORK-ANSWER-{index}-{}", "y".repeat(5_500)));
            answer.timestamp = (index * 2 + 2) as f64;
            [
                AgentMessage::user_text(
                    format!("FORK-START-{index}-{}-FORK-END", "x".repeat(5_500)),
                    (index * 2 + 1) as f64,
                ),
                AgentMessage::Assistant(answer),
            ]
        })
        .collect()
}

#[derive(Default)]
struct MemoryPersistence;

impl SpendingPersistence for MemoryPersistence {
    fn load(&self) -> Result<Option<Value>, String> {
        Ok(None)
    }

    fn save(&self, _document: &aiden_limits::spending_core::SpendingDocument) -> Result<(), String> {
        Ok(())
    }
}

/// The chat's spending meter around the child's provider transport (`spendingMeter.wrap` +
/// `beforeSendRefusal`): a refused send never reaches the provider, a reply's cost counts to
/// the chat.
struct MeteredStream {
    inner: Core,
    spending: Arc<SpendingService>,
    owner: SpendingOwner,
}

#[async_trait::async_trait]
impl StreamFn for MeteredStream {
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        if let Some(refusal) =
            self.spending.refusal(&self.owner, None).map_err(|error| AgentError::new(error.message))?
        {
            let mut refused = faux_assistant_message(Vec::new(), StopReason::Error, 0.0);
            refused.error_message = Some(refusal);
            return Ok(reply_stream(refused));
        }
        let message = self.inner.next(&serialize(None, &request.messages));
        self.spending.record(&self.owner, message.usage.cost.total).map_err(|error| AgentError::new(error.message))?;
        Ok(reply_stream(message))
    }
}

/// ts: paid helper summaries respect the parent chat cap starting at $${initialSpend}
#[tokio::test]
async fn paid_helper_summaries_respect_the_parent_chat_cap_starting_at_initial_spend() {
    for initial_spend in [0.8_f64, 0.1] {
        let owner = SpendingOwner::chat("parent");
        let spending = Arc::new(SpendingService::new(SpendingServiceDependencies {
            persistence: Arc::new(MemoryPersistence),
            settings: Arc::new(|| Ok(Some(aiden_json::json!({ "chatUsd": 1 })))),
            broadcast: Arc::new(|_| Ok(())),
            clock: aiden_agent_testkit::clock(),
            zone: Arc::new(aiden_limits::zone::UTC),
            on_error: None,
        }));
        spending.record(&owner, initial_spend).unwrap();
        let core = Core::new("priced-fork", "small", 32_768.0);
        let calls: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let priced = {
            let calls = Arc::clone(&calls);
            respond(move |prompt| {
                let summary = prompt.contains("context summarization assistant");
                calls.lock().unwrap().push(if summary { "summary" } else { "reply" });
                let content = if prompt.contains("PREFIX of a turn") {
                    "## Original Request\nConclude.\n\n## Early Progress\n- Reviewed history.\n\n## Context for Suffix\n- Continue.".to_owned()
                } else if summary {
                    semantic_checkpoint_summary("Fork history")
                } else {
                    "Done.".to_owned()
                };
                let mut message = text(&content);
                let usd = if summary { 0.30 } else { 0.01 };
                message.usage.cost.input = usd;
                message.usage.cost.total = usd;
                message
            })
        };
        core.set_responses((0..16).map(|_| Arc::clone(&priced)).collect());
        let usage: Arc<Mutex<Vec<f64>>> = Arc::default();
        let accounting: aiden_compaction::SummaryAccounting = {
            let spending = Arc::clone(&spending);
            let owner = owner.clone();
            let usage = Arc::clone(&usage);
            Arc::new(move |message: AssistantMessage| {
                // `spendingMeter.count(message)` then `recordCompactionUsage(message)`.
                spending.record(&owner, message.usage.cost.total).unwrap();
                usage.lock().unwrap().push(message.usage.cost.total);
                Box::pin(async {})
            })
        };
        let refusal: aiden_compaction::SummaryRefusal = {
            let spending = Arc::clone(&spending);
            let owner = owner.clone();
            Arc::new(move || {
                let refusal = spending.refusal(&owner, None).ok().flatten();
                Box::pin(async move { refusal })
            })
        };
        let child = create_child(
            &core,
            Child {
                initial_messages: long_fork_history(),
                stream: Some(Arc::new(MeteredStream {
                    inner: core.clone(),
                    spending: Arc::clone(&spending),
                    owner: owner.clone(),
                })),
                summary_accounting: Some(accounting),
                summary_refusal: Some(refusal),
                system_prompt: "Finish the task.",
                ..Child::default()
            },
        );

        let outcome = child.run("Conclude from the forked conversation.".to_owned()).await.unwrap();
        let spent = spending.status(ScopeKind::Chat, "parent").unwrap().unwrap().spent_usd;
        let calls = calls.lock().unwrap().clone();
        let usage = usage.lock().unwrap().clone();
        if initial_spend == 0.8 {
            assert_eq!(calls, vec!["summary"], "{initial_spend}");
            assert_eq!(usage, vec![0.30]);
            assert!((spent - 1.10).abs() < 1e-9, "{spent}");
            assert_ne!(outcome.kind, OutcomeKind::Completed);
        } else {
            assert_eq!(calls, vec!["summary", "summary", "reply"], "{initial_spend}");
            assert_eq!(usage, vec![0.30, 0.30]);
            assert!((spent - 0.71).abs() < 1e-8, "{spent}");
            assert_eq!(outcome.kind, OutcomeKind::Completed, "{outcome:?}");
        }
    }
}

/// ts: forked initial context respects ${recentBudget === undefined ? "default" : "zero recent"} model budget before the first provider request
#[tokio::test]
async fn forked_initial_context_respects_the_model_budget_before_the_first_provider_request() {
    for recent_budget in [None, Some(0.0_f64)] {
        let core = Core::new("aiden-compat-initial-fork", "compat-initial-fork", 32_768.0);
        let first_context = Arc::new(Mutex::new(String::new()));
        let request_kinds: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let respond_fn = {
            let first_context = Arc::clone(&first_context);
            let request_kinds = Arc::clone(&request_kinds);
            respond(move |serialized| {
                if serialized.contains("context summarization assistant") {
                    request_kinds.lock().unwrap().push("summary");
                    if serialized.contains("PREFIX of a turn") {
                        return text(
                            "## Original Request\nConclude from the forked conversation.\n\n## Early Progress\n- Preserved the forked context.\n\n## Context for Suffix\n- Continue from the bounded checkpoint.",
                        );
                    }
                    return text(&semantic_checkpoint_summary("semantic checkpoint"));
                }
                request_kinds.lock().unwrap().push("provider");
                *first_context.lock().unwrap() = serialized.to_owned();
                text("bounded")
            })
        };
        core.set_responses((0..64).map(|_| Arc::clone(&respond_fn)).collect());
        let mut overrides = CompactionModelOverrides::new();
        overrides.insert(
            "aiden-compat-initial-fork/compat-initial-fork".to_owned(),
            CompactionModelBudget {
                reserve_tokens: Some(8_192.0),
                keep_recent_tokens: Some(recent_budget.unwrap_or(12_288.0)),
            },
        );
        let child = create_child(
            &core,
            Child {
                initial_messages: long_fork_history(),
                overrides: recent_budget.map(|_| overrides.clone()),
                system_prompt: "Complete one bounded child task.",
                ..Child::default()
            },
        );

        // Already admitted children retain their captured budget even if settings change.
        if let Some(budget) = overrides.get_mut("aiden-compat-initial-fork/compat-initial-fork") {
            budget.keep_recent_tokens = Some(20_000.0);
        }
        let outcome = child.run("Conclude from the forked conversation.".to_owned()).await.unwrap();

        assert_eq!(outcome.kind, OutcomeKind::Completed, "{outcome:?}");
        assert!(core.call_count() >= 2);
        let kinds = request_kinds.lock().unwrap().clone();
        assert_eq!(kinds[0], "summary", "{kinds:?}");
        assert!(kinds.iter().position(|kind| *kind == "provider").is_some_and(|index| index > 0));
        let first_context = first_context.lock().unwrap().clone();
        assert!(!first_context.contains("FORK-START-0"));
        if recent_budget.is_none() {
            assert!(first_context.contains("FORK-START-9"));
        } else {
            assert!(!first_context.contains("FORK-START-9"));
        }
        assert!(first_context.contains("Conclude from the forked conversation"));
        assert!(first_context.len() < 100_000);
    }
}
