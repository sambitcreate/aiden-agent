//! port-of: main/services/compaction-cached-prefix.test.ts
//!
//! Real chat turns run through the prompt prefix harness with the side-call ledger on their
//! stream, and the real coordinator writes the summary through a scripted summarizer.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use aiden_agent_core::{
    AgentError, AgentMessage, AgentTool, AgentToolResult, CancelSignal, StreamFn, ToolFailure, ToolUpdates,
};
use aiden_agent_runtime::session::EntryKind;
use aiden_agent_runtime::side_call_prefix::{
    ApprovedMemoryFacts, SideCallPrefix, SideCallPrefixLedger, SideCallPrefixLedgerSettings, SideCallPrefixStream,
};
use aiden_agent_runtime::{CompletionRequest, ContinuationRequest, MemorySession, ModelRuntimePort, SessionPort};
use aiden_agent_testkit::{FauxModel, FauxStep, TEST_EPOCH_MS, ids, text_reply, tool_reply};
use aiden_chat_orchestration::prompt::{AdmittedTool, ChatSystemPromptPermission, approved_memory_fact_lines};
use aiden_chat_orchestration::service::pre_compact_instructions;
use aiden_compaction::coordinator::{CachedPrefixHook, CompactionEvent};
use aiden_compaction::engine::CompactionResult;
use aiden_compaction::precompute::{
    CompactionPrecomputes, PrecomputeAllowed, PrecomputeOptions, PrecomputeSnapshot, chat_compaction_precomputes,
    chat_prompt_generation_stopped, forget_chat_prompt_cache_state, precompute_within_spending_limit,
};
use aiden_compaction::{CompactionSettings, Coordinator};
use aiden_core::Clock;
use aiden_generation_core::contracts::{
    MemoryFact, PortError, ResponseSpend, SpendingPort, SpendingStatusView, UsageOwner,
};
use aiden_hooks::types::{HookDispatchContext, HookDispatcher, HookEvent, HookOutcome, HookPayload, HookScope};
use aiden_hooks::{WorkspaceChatHookOptions, WorkspaceChatHookTarget, WorkspaceChatHooks};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::faux::faux_model;
use aiden_pi_ai::{API_ANTHROPIC_MESSAGES, AssistantMessage, CacheRetention, Content, Message, Model, Usage};
use async_trait::async_trait;
use futures_util::future::BoxFuture;
use tokio::sync::oneshot;

use super::prompt_prefix_stability::{
    PromptPrefixHarness, RecordedRequest, first_wire_mismatch, mem_fact, memory_extension_from,
};

const CHAT_ID: &str = "chat-compaction";
/// Compaction settings whose trigger every turn crosses on the faux model's window.
const TRIGGER_NOW: CompactionSettings =
    CompactionSettings { enabled: true, reserve_tokens: 127_990.0, keep_recent_tokens: 5.0 };
const OFF: CompactionSettings = CompactionSettings { enabled: false, ..TRIGGER_NOW };
const SUMMARY: &str = "## Goal\nList the workspace files.\n\n## Progress\n### Done\n- [x] Listed a.ts and b.ts.";
const SYSTEM: &str = "You are Aiden.";

/// A clock that moves one millisecond per read, so a reply and a later compaction differ in time.
struct TickClock(AtomicI64);

impl Clock for TickClock {
    fn now_ms(&self) -> i64 {
        self.0.fetch_add(1, Ordering::SeqCst)
    }
    fn monotonic(&self) -> Duration {
        Duration::from_millis((self.0.load(Ordering::SeqCst) - TEST_EPOCH_MS).unsigned_abs())
    }
}

struct ListFiles(Value);

#[async_trait]
impl AgentTool for ListFiles {
    fn name(&self) -> &str {
        "list_files"
    }
    fn label(&self) -> &str {
        "List files"
    }
    fn description(&self) -> &str {
        "List the files in the workspace."
    }
    fn parameters(&self) -> &Value {
        &self.0
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Ok(AgentToolResult::text("a.ts\nb.ts"))
    }
}

fn tools() -> Vec<AdmittedTool> {
    vec![AdmittedTool::new(Arc::new(ListFiles(json!({ "type": "object", "properties": {} }))))]
}

// ---------------------------------------------------------------------------------------------
// The faux provider's usage estimate (`withUsageEstimate`): a quarter of the prompt's characters.
// ---------------------------------------------------------------------------------------------

fn assistant_text(content: &[Content]) -> String {
    content
        .iter()
        .map(|block| match block {
            Content::Text(text) => text.text.clone(),
            Content::Thinking(thinking) => thinking.thinking.clone(),
            Content::ToolCall(call) => {
                format!("{}:{}", call.name, aiden_json::to_string(&Value::Object(call.arguments.clone())))
            }
            Content::Image(_) => String::new(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn prompt_text(message: &Message) -> String {
    match message {
        Message::System(system) => {
            let mut parts = vec![aiden_pi_ai::transcript::system_message_text(system)];
            for tool in system.tools_added.iter().flatten() {
                parts.push(format!("tool+:{}", aiden_json::to_string(&aiden_json::to_value(tool).unwrap())));
            }
            parts.retain(|part| !part.is_empty());
            format!("system:{}", parts.join("\n"))
        }
        Message::User(user) => format!("user:{}", user.content.text("\n")),
        Message::Assistant(assistant) => format!("assistant:{}", assistant_text(&assistant.content)),
        Message::ToolResult(result) => {
            format!("toolResult:{}\n{}", result.tool_name, assistant_text(&result.content))
        }
    }
}

fn with_usage(mut reply: AssistantMessage, request: &[Message]) -> AssistantMessage {
    let prompt = request.iter().map(prompt_text).collect::<Vec<_>>().join("\n\n");
    let input = (prompt.chars().count() as f64 / 4.0).ceil();
    let output = (assistant_text(&reply.content).chars().count() as f64 / 4.0).ceil();
    reply.usage = Usage { input, output, total_tokens: input + output, ..Usage::default() };
    reply
}

fn says(text: &str) -> FauxStep {
    let reply = text_reply(text);
    FauxStep::Build(Box::new(move |request| with_usage(reply.clone(), request)))
}

fn lists_files() -> FauxStep {
    let reply = tool_reply(&[("call-1", "list_files", json!({}))]);
    FauxStep::Build(Box::new(move |request| with_usage(reply.clone(), request)))
}

// ---------------------------------------------------------------------------------------------
// The scripted summarizer
// ---------------------------------------------------------------------------------------------

#[derive(Clone)]
struct SummaryCall {
    /// The request as JSON: the isolated request's prompt, or the continuation's messages.
    text: String,
    messages: Vec<Message>,
    cache_retention: Option<CacheRetention>,
    signal: CancelSignal,
}

type Replies = Box<dyn Fn(usize, &SummaryCall) -> BoxFuture<'static, String> + Send + Sync>;

/// A summarizer whose `index`th reply is `replies(index)`; every request is kept.
#[derive(Clone)]
struct Summarizer {
    replies: Arc<Replies>,
    calls: Arc<Mutex<Vec<SummaryCall>>>,
}

impl Summarizer {
    fn new(replies: impl Fn(usize, &SummaryCall) -> String + Send + Sync + 'static) -> Self {
        Self::pending(Box::new(move |index, call| {
            let reply = replies(index, call);
            Box::pin(async move { reply })
        }))
    }

    fn pending(replies: Replies) -> Self {
        Self { replies: Arc::new(replies), calls: Arc::default() }
    }

    fn calls(&self) -> Vec<SummaryCall> {
        self.calls.lock().unwrap().clone()
    }

    async fn answer(&self, model: &Model, call: SummaryCall) -> AssistantMessage {
        let reply = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(call.clone());
            (self.replies)(calls.len() - 1, &call)
        };
        let mut message = text_reply(&reply.await);
        message.api.clone_from(&model.api);
        message.provider.clone_from(&model.provider);
        message.model.clone_from(&model.id);
        message.usage = Usage { input: 1.0, output: 1.0, total_tokens: 2.0, ..Usage::default() };
        message
    }
}

fn request_json(messages: &[Message]) -> String {
    aiden_json::to_string(&aiden_json::to_value(&messages.to_vec()).unwrap())
}

#[async_trait]
impl ModelRuntimePort for Summarizer {
    fn stream_fn(&self) -> Arc<dyn StreamFn> {
        Arc::new(FauxModel::new(Vec::new()))
    }

    async fn complete(&self, request: CompletionRequest) -> Result<AssistantMessage, AgentError> {
        self.complete_with_identity(request, None, None).await
    }

    async fn complete_with_identity(
        &self,
        request: CompletionRequest,
        _session_id: Option<String>,
        cache_retention: Option<CacheRetention>,
    ) -> Result<AssistantMessage, AgentError> {
        let text = format!(
            "{}{}",
            aiden_json::to_string(&Value::from(request.system_prompt.as_str())),
            request_json(&request.messages)
        );
        let call = SummaryCall { text, messages: request.messages, cache_retention, signal: request.signal };
        Ok(self.answer(&request.model, call).await)
    }

    async fn complete_continuation(&self, request: ContinuationRequest) -> Result<AssistantMessage, AgentError> {
        let call = SummaryCall {
            text: request_json(&request.messages),
            messages: request.messages,
            cache_retention: request.options.stream.cache_retention,
            signal: request.signal,
        };
        Ok(self.answer(&request.model, call).await)
    }
}

// ---------------------------------------------------------------------------------------------
// The chat
// ---------------------------------------------------------------------------------------------

/// What the memory store approves now.
type Approved = Arc<Mutex<Vec<String>>>;

fn approved(lines: &[&str]) -> Approved {
    Arc::new(Mutex::new(lines.iter().map(|line| (*line).to_owned()).collect()))
}

fn reads(approved: &Approved) -> ApprovedMemoryFacts {
    let approved = Arc::clone(approved);
    Arc::new(move || {
        let lines = approved.lock().unwrap().clone();
        Box::pin(async move { Ok(lines) })
    })
}

/// The compaction options a test changes between turns.
#[derive(Clone)]
struct Compaction {
    settings: CompactionSettings,
    models: Option<Summarizer>,
    model_id: Option<&'static str>,
    long_retention: bool,
    precompute: Option<PrecomputeOptions>,
    events: Option<Events>,
    hooks: Option<WorkspaceChatHooks>,
}

type Events = Arc<Mutex<Vec<CompactionEvent>>>;

impl Compaction {
    fn now(models: &Summarizer) -> Self {
        Self {
            settings: TRIGGER_NOW,
            models: Some(models.clone()),
            model_id: None,
            long_retention: false,
            precompute: None,
            events: None,
            hooks: None,
        }
    }
}

/// A chat whose stream feeds the side-call ledger.
struct Chat {
    harness: PromptPrefixHarness,
    ledger: SideCallPrefixLedger,
    compaction: Arc<Mutex<Option<Compaction>>>,
}

fn compacting_chat(approved: &Approved) -> Chat {
    let ledger = SideCallPrefixLedger::new(SideCallPrefixLedgerSettings {
        ttl_ms: Some(Arc::new(|_, _| 300_000.0)),
        ..SideCallPrefixLedgerSettings::default()
    });
    let compaction: Arc<Mutex<Option<Compaction>>> = Arc::default();
    let mut harness = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let clock: Arc<dyn Clock> = Arc::new(TickClock(AtomicI64::new(TEST_EPOCH_MS)));
    harness.session = Arc::new(MemorySession::new(CHAT_ID, Arc::clone(&clock), ids()));
    harness.clock = Some(clock);
    let (stream_ledger, stream_facts) = (ledger.clone(), reads(approved));
    harness.wrap_stream = Some(Arc::new(move |stream| {
        Arc::new(
            SideCallPrefixStream::new(stream, stream_ledger.clone(), CHAT_ID)
                .with_approved_memory_facts(Arc::clone(&stream_facts)),
        )
    }));
    let (current, prefixes, facts) = (Arc::clone(&compaction), ledger.clone(), reads(approved));
    harness.compaction = Some(Arc::new(move |mut options| {
        let Some(compaction) = current.lock().unwrap().clone() else {
            options.settings = OFF;
            return Coordinator::new(options).unwrap();
        };
        options.settings = compaction.settings;
        if let Some(models) = compaction.models {
            options.runtime = Arc::new(models);
        }
        if let Some(id) = compaction.model_id {
            id.clone_into(&mut options.model.id);
        }
        if let Some(events) = compaction.events {
            options.on_event = Some(Arc::new(move |event| events.lock().unwrap().push(event.clone())));
        }
        let (prefixes, long) = (prefixes.clone(), compaction.long_retention);
        let cached: CachedPrefixHook = Arc::new(move || {
            let prefixes = prefixes.clone();
            Box::pin(async move {
                let mut prefix: SideCallPrefix = prefixes.latest(CHAT_ID).await?;
                if long {
                    prefix.options.cache_retention = Some(CacheRetention::Long);
                }
                Some(prefix)
            })
        });
        let mut coordinator = Coordinator::new(options)
            .unwrap()
            .with_cached_prefix(cached)
            .with_approved_memory_facts(Arc::clone(&facts));
        if let Some(precompute) = compaction.precompute {
            coordinator = coordinator.with_precompute(precompute);
        }
        if let Some(hooks) = compaction.hooks {
            let present = hooks.clone();
            coordinator = coordinator
                .with_summary_instructions(pre_compact_instructions(hooks, "auto"))
                .with_summary_instructions_present(Arc::new(move || present.has(HookEvent::PreCompact, None)));
        }
        coordinator
    }));
    Chat { harness, ledger, compaction }
}

impl Chat {
    fn compact(&self, compaction: Compaction) {
        *self.compaction.lock().unwrap() = Some(compaction);
    }

    fn change(&self, change: impl FnOnce(&mut Compaction)) {
        change(self.compaction.lock().unwrap().as_mut().unwrap());
    }

    async fn turn(&mut self, prompt: &str, system: &str, responses: Vec<FauxStep>) -> Vec<RecordedRequest> {
        self.harness.turn_with_system(prompt, system, tools(), responses).await
    }

    /// Two turns that list files, with compaction off; returns the last request of the second.
    async fn two_turns(&mut self, system: &str) -> RecordedRequest {
        self.turn("Which files are there?", system, vec![lists_files(), says("Two: a.ts and b.ts.")]).await;
        self.turn("And which is bigger?", system, vec![says("b.ts is bigger.")]).await.pop().unwrap()
    }

    /// Every stored compaction: its summary and kept tail.
    async fn compactions(&self) -> Vec<(String, Vec<AgentMessage>)> {
        let entries = self.harness.session.entries().await.unwrap();
        entries
            .into_iter()
            .filter_map(|entry| match entry.kind {
                EntryKind::Compaction { summary, retained_tail, .. } => Some((summary, retained_tail)),
                _ => None,
            })
            .collect()
    }
}

fn model() -> Model {
    Model { api: API_ANTHROPIC_MESSAGES.to_owned(), ..faux_model() }
}

const CONTINUATION: &str = "write a checkpoint summary";

/// ts: is one request that extends the parent's last request byte for byte, at short retention
#[tokio::test]
async fn a_cached_summary_extends_the_parents_last_request_at_short_retention() {
    let mut chat = compacting_chat(&approved(&[]));
    let parent = chat.two_turns(SYSTEM).await;
    let summary = Summarizer::new(|_, _| SUMMARY.to_owned());
    chat.compact(Compaction::now(&summary));
    let after = chat.turn("Thanks.", SYSTEM, vec![says("You're welcome.")]).await;

    let calls = summary.calls();
    assert_eq!(calls.len(), 1, "the summary is a single request");
    assert_eq!(calls[0].cache_retention, Some(CacheRetention::Short));
    let rendered = chat.harness.record(&model(), &calls[0].messages);
    assert_eq!(rendered.wire.first().map(|segment| segment.kind), Some("tools"), "the tools stay declared");
    assert_eq!(first_wire_mismatch(&parent, &rendered), None, "the summary request extends the parent's request");
    assert!(rendered.wire.len() > parent.wire.len(), "it appends after the parent's request");
    assert!(rendered.carries(CONTINUATION), "the instruction is the request's last message");
    let stored = chat.compactions().await;
    assert!(stored[0].0.contains("List the workspace files."));
    assert!(after[0].carries("List the workspace files."), "the next request reads the summary");
}

/// ts: asks the summary to cover the latest messages only when their tail was cut short
/// rust-only: main's "asks the summary to cover the latest messages only when their tail was cut
/// short". The last turn is about ten tokens: over the first tail limit, within the second.
#[tokio::test]
async fn a_cached_summary_covers_the_latest_messages_only_when_their_tail_was_cut() {
    for (reserve_tokens, shortened) in [(127_990.0, true), (127_950.0, false)] {
        let mut chat = compacting_chat(&approved(&[]));
        chat.two_turns(SYSTEM).await;
        let summary = Summarizer::new(|_, _| SUMMARY.to_owned());
        let settings = CompactionSettings { reserve_tokens, ..TRIGGER_NOW };
        chat.compact(Compaction { settings, ..Compaction::now(&summary) });
        chat.turn("Thanks.", SYSTEM, vec![says("Sure.")]).await;

        let request = &summary.calls()[0].text;
        assert!(request.contains(CONTINUATION), "the cached request was sent");
        assert_eq!(request.contains("stay in the conversation word for word"), !shortened);
        assert_eq!(request.contains("Most of the latest messages are removed too"), shortened);
    }
}

/// ts: writes the short cache even when the parent paid for a longer one
#[tokio::test]
async fn a_cached_summary_writes_the_short_cache_when_the_parent_paid_for_a_longer_one() {
    let mut chat = compacting_chat(&approved(&[]));
    chat.two_turns(SYSTEM).await;
    let summary = Summarizer::new(|_, _| SUMMARY.to_owned());
    chat.compact(Compaction { long_retention: true, ..Compaction::now(&summary) });
    chat.turn("Thanks.", SYSTEM, vec![says("Sure.")]).await;

    let calls = summary.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].text.contains(CONTINUATION), "the cached request was sent");
    assert_eq!(calls[0].cache_retention, Some(CacheRetention::Short));
}

/// ts: falls back to the isolated request when the chat no longer ends at the cached reply
#[tokio::test]
async fn a_chat_that_no_longer_ends_at_the_cached_reply_sends_the_isolated_request() {
    let mut chat = compacting_chat(&approved(&[]));
    chat.two_turns(SYSTEM).await;
    // A message the ledger never saw: the prefix no longer covers the journal.
    let edit = AgentMessage::user_text("An edit from elsewhere.", TEST_EPOCH_MS as f64 + 5_000.0);
    chat.harness.session.append_message(&edit).await.unwrap();
    let summary = Summarizer::new(|_, _| SUMMARY.to_owned());
    chat.compact(Compaction::now(&summary));
    chat.turn("Thanks.", SYSTEM, vec![says("Sure.")]).await;

    let calls = summary.calls();
    assert!(!calls.is_empty());
    for call in calls {
        assert_ne!(call.cache_retention, Some(CacheRetention::Short), "the isolated request writes no cache");
        assert!(!call.text.contains(CONTINUATION));
    }
    assert_eq!(chat.compactions().await.len(), 1);
}

// ---------------------------------------------------------------------------------------------
// No memory fact reaches a stored summary
// ---------------------------------------------------------------------------------------------

const FACT: &str = "- [memory:fact-1] Prefers tabs over spaces.";
const FACT_TEXT: &str = "tabs over spaces";

fn with_fact() -> String {
    format!("{SYSTEM}\n\n{FACT}")
}

/// Every summary request was Pi's isolated one: no cached continuation, no cache written.
fn assert_isolated(calls: &[SummaryCall]) {
    assert!(!calls.is_empty(), "the chat compacted");
    for call in calls {
        assert_ne!(call.cache_retention, Some(CacheRetention::Short), "the isolated request writes no cache");
        assert!(!call.text.contains(CONTINUATION), "no cached continuation was sent");
        assert!(!call.text.to_lowercase().contains(FACT_TEXT), "the isolated request is not told the fact");
    }
}

/// ts: a chat whose prefix states a fact sends the isolated request even though the ledger matches
#[tokio::test]
async fn a_prefix_that_states_a_fact_is_never_continued() {
    let mut chat = compacting_chat(&approved(&[FACT]));
    chat.two_turns(&with_fact()).await;
    assert!(chat.ledger.latest(CHAT_ID).await.is_some(), "the ledger holds a prefix the summary could continue");
    let summary = Summarizer::new(|_, _| {
        format!("{SUMMARY}\n\n## Constraints & Preferences\n{FACT}\n- The user prefers tabs over spaces.")
    });
    chat.compact(Compaction::now(&summary));
    chat.turn("Thanks.", &with_fact(), vec![says("Sure.")]).await;

    assert_isolated(&summary.calls());
    let stored = chat.compactions().await;
    assert!(stored[0].0.contains("List the workspace files."), "the rest of the summary is kept");
    assert!(!stored[0].0.to_lowercase().contains(FACT_TEXT));
    assert!(!stored[0].0.contains("[memory:"));
}

/// ts: a chat that may be told a fact sends the isolated request even when its prefix states none
#[tokio::test]
async fn a_chat_that_may_be_told_a_fact_is_never_continued() {
    let mut chat = compacting_chat(&approved(&[FACT]));
    chat.two_turns(SYSTEM).await;
    assert!(chat.ledger.latest(CHAT_ID).await.is_some(), "the ledger holds a prefix the summary could continue");
    let summary = Summarizer::new(|_, _| SUMMARY.to_owned());
    chat.compact(Compaction::now(&summary));
    chat.turn("Thanks.", SYSTEM, vec![says("Sure.")]).await;

    assert_isolated(&summary.calls());
    assert_eq!(chat.compactions().await.len(), 1);
}

/// ts: a summary that still restates a fact is not stored
#[tokio::test]
async fn a_summary_that_restates_a_fact_is_not_stored() {
    let mut chat = compacting_chat(&approved(&[FACT]));
    chat.two_turns(&with_fact()).await;
    let summary = Summarizer::new(|_, _| format!("{SUMMARY}\n- Prefers tabs\nover spaces."));
    chat.compact(Compaction::now(&summary));
    let failure = chat
        .harness
        .try_turn("Thanks.", false, None, Some((with_fact(), tools())), None, None, vec![says("Sure.")])
        .await
        .expect_err("the turn fails");
    assert!(failure.contains("provider_failed") || failure.contains("ProviderFailed"), "{failure}");
    assert_isolated(&summary.calls());
    assert!(chat.compactions().await.is_empty());
}

/// The memory lines (`- [memory:…] …`) a request quotes.
fn quoted_memory_lines(text: &str) -> Vec<String> {
    text.match_indices("- [memory:")
        .map(|(start, _)| text[start..].split(['\\', '"']).next().unwrap_or_default().to_owned())
        .collect()
}

async fn memory_turn(chat: &mut Chat, approved: &Approved, prompt: &str, facts: &[MemoryFact]) -> Vec<RecordedRequest> {
    let extensions = vec![memory_extension_from(facts.to_vec(), Ok(facts.to_vec()))];
    *approved.lock().unwrap() = approved_memory_fact_lines(&extensions).unwrap();
    chat.harness
        .turn_with_state(prompt, false, Some("main"), ChatSystemPromptPermission::Ask, extensions, vec![says("Done.")])
        .await
}

/// ts: is in no summary request, no stored summary and no later request
#[tokio::test]
async fn a_forgotten_fact_is_in_no_summary_request_stored_summary_or_later_request() {
    let (m1, m2) = (mem_fact("m1", "Prefers short answers."), mem_fact("m2", "Uses pnpm."));
    let forgotten = "Uses pnpm.";
    let approved = approved(&[]);
    let mut chat = compacting_chat(&approved);
    memory_turn(&mut chat, &approved, "Start.", std::slice::from_ref(&m1)).await;
    let learned = memory_turn(&mut chat, &approved, "Remember this.", &[m1.clone(), m2]).await;
    assert!(learned[0].carries(forgotten), "the fact reaches the request before the forget");

    // The summarizer repeats every memory line it is sent, and the facts the chat may be told.
    let told = Arc::clone(&approved);
    let summary = Summarizer::new(move |_, call| {
        let mut lines = vec![SUMMARY.to_owned()];
        lines.extend(quoted_memory_lines(&call.text));
        lines.extend(told.lock().unwrap().iter().cloned());
        lines.join("\n")
    });
    chat.compact(Compaction::now(&summary));
    let forgot = memory_turn(&mut chat, &approved, "Forget it.", std::slice::from_ref(&m1)).await;
    chat.change(|compaction| compaction.settings = OFF);
    let later = memory_turn(&mut chat, &approved, "And now?", &[m1]).await;

    let calls = summary.calls();
    assert!(!calls.is_empty(), "the forget turn compacted");
    assert!(calls.iter().all(|call| !call.text.contains(forgotten)), "a summary request carries the forgotten fact");
    let stored = chat.compactions().await;
    assert!(!stored.is_empty());
    for (text, _) in stored {
        assert!(!text.contains(forgotten), "the stored summary states the forgotten fact");
        assert!(!text.contains("[memory:"), "the stored summary states a memory fact");
    }
    for request in [&forgot[0], &later[0]] {
        assert!(!request.carries(forgotten), "a later request carries the forgotten fact");
    }
}

// ---------------------------------------------------------------------------------------------
// A summary written in the background
// ---------------------------------------------------------------------------------------------

async fn settled(registry: &CompactionPrecomputes) {
    for _ in 0..200 {
        if !registry.running(CHAT_ID) {
            return;
        }
        tokio::task::yield_now().await;
    }
}

async fn tick() {
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
}

/// The text of each message in a stored kept tail, in order.
fn tail_texts(messages: &[AgentMessage]) -> Vec<String> {
    messages
        .iter()
        .map(|message| match message {
            AgentMessage::User(user) => user.content.text(""),
            AgentMessage::Assistant(assistant) => assistant_text(&assistant.content),
            other => format!("{other:?}"),
        })
        .collect()
}

const FIRST_REPLY: &str =
    "Two: a.ts and b.ts. The first holds the entry point and the second holds the helpers it imports.";
const KEEP_RECENT: f64 = 24.0;

/// The first turn brings a long brief the summary replaces and a reply the summary keeps. The
/// chat's context after each turn is about 532, 546 and 556 tokens, and the reply alone fills the
/// keep budget. These triggers put the first turn past the share that starts a summary and say
/// which later turn makes compaction due.
struct Precompute {
    /// `attended`; a flag the test can flip when unset.
    allowed: Option<PrecomputeAllowed>,
    approved: Approved,
    trigger: f64,
    fraction: f64,
    summary: Summarizer,
    hooks: Option<WorkspaceChatHooks>,
    wait: bool,
    system: String,
}

impl Default for Precompute {
    fn default() -> Self {
        Self {
            allowed: None,
            approved: approved(&[]),
            trigger: 550.0,
            fraction: 0.5,
            summary: Summarizer::new(|_, _| SUMMARY.to_owned()),
            hooks: None,
            wait: true,
            system: SYSTEM.to_owned(),
        }
    }
}

struct Precomputing {
    chat: Chat,
    registry: CompactionPrecomputes,
    summary: Summarizer,
    attended: Arc<AtomicBool>,
    events: Events,
}

async fn precomputing_chat(options: Precompute) -> Precomputing {
    let mut chat = compacting_chat(&options.approved);
    let registry = CompactionPrecomputes::new(8, Duration::from_secs(300));
    let attended = Arc::new(AtomicBool::new(true));
    let events: Events = Arc::default();
    let flag = Arc::clone(&attended);
    let allowed = options.allowed.unwrap_or_else(|| {
        Arc::new(move || {
            let now = flag.load(Ordering::SeqCst);
            Box::pin(async move { now })
        })
    });
    chat.compact(Compaction {
        settings: CompactionSettings {
            enabled: true,
            reserve_tokens: 128_000.0 - options.trigger,
            keep_recent_tokens: KEEP_RECENT,
        },
        precompute: Some(PrecomputeOptions {
            registry: registry.clone(),
            chat_key: CHAT_ID.to_owned(),
            allowed,
            fraction: options.fraction,
        }),
        events: Some(Arc::clone(&events)),
        hooks: options.hooks,
        ..Compaction::now(&options.summary)
    });
    let brief = " The workspace keeps its sources at the top level.".repeat(36);
    chat.turn(&format!("Which files are there?{brief}"), &options.system, vec![lists_files(), says(FIRST_REPLY)]).await;
    if options.wait {
        settled(&registry).await;
    } else {
        tick().await;
    }
    Precomputing { chat, registry, summary: options.summary, attended, events }
}

impl Precomputing {
    async fn next_turn(&mut self) {
        self.chat.turn("And which is bigger?", SYSTEM, vec![says("b.ts is bigger.")]).await;
    }

    async fn third_turn(&mut self) {
        self.chat.turn("Thanks.", SYSTEM, vec![says("You're welcome.")]).await;
    }

    async fn go_on(&mut self) -> RecordedRequest {
        self.chat.turn("Go on.", SYSTEM, vec![says("Done.")]).await.remove(0)
    }

    fn has(&self) -> bool {
        self.registry.has(CHAT_ID)
    }

    fn event_kinds(&self) -> Vec<&'static str> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .map(|event| match event {
                CompactionEvent::Start { .. } => "start",
                CompactionEvent::End { .. } => "end",
            })
            .collect()
    }

    /// One compaction ran, wrote a fresh summary and reported no failure.
    fn assert_compacted_as_usual(&self) {
        assert_eq!(self.summary.calls().len(), 2, "the due compaction wrote a fresh summary");
        assert_eq!(self.event_kinds(), ["start", "end"], "one compaction, no failure in between");
        let events = self.events.lock().unwrap();
        let Some(CompactionEvent::End { error_message, compacted, .. }) = events.last() else { panic!("no end event") };
        assert_eq!(*error_message, None);
        assert!(compacted);
    }
}

/// ts: is kept below the trigger and stored, with everything after it, once compaction comes due
#[tokio::test]
async fn a_background_summary_is_stored_once_compaction_comes_due() {
    let mut run = precomputing_chat(Precompute::default()).await;
    assert_eq!(run.summary.calls().len(), 1, "the summary started when the turn ended");
    assert_eq!(run.summary.calls()[0].cache_retention, Some(CacheRetention::Short));
    assert!(run.has() && !run.registry.running(CHAT_ID), "the summary is ready before the next turn");

    run.next_turn().await;
    assert!(run.chat.compactions().await.is_empty(), "below the trigger nothing is stored");
    assert_eq!(run.summary.calls().len(), 1, "a usable summary is not written again");
    assert!(run.has());

    run.third_turn().await;
    assert_eq!(run.summary.calls().len(), 1, "the due compaction stored it without another request");
    let stored = run.chat.compactions().await;
    assert!(stored[0].0.contains("List the workspace files."));
    assert_eq!(
        tail_texts(&stored[0].1),
        [FIRST_REPLY, "And which is bigger?", "b.ts is bigger.", "Thanks.", "You're welcome."],
        "the kept tail is the summary's own tail and every message after it"
    );
    assert_eq!(run.event_kinds(), ["start", "end"]);
    assert!(!run.has());

    let after = run.go_on().await;
    assert!(after.carries("List the workspace files."), "the next request reads the summary");
    assert!(after.carries("You're welcome."), "and the kept tail");
    assert_eq!(run.summary.calls().len(), 1, "the compacted chat sits below the share that starts another");
    assert_eq!(run.chat.compactions().await.len(), 1);
}

/// ts: a follow-up while it is being written does not abort it
#[tokio::test]
async fn a_follow_up_leaves_a_background_summary_running() {
    let (finish, wait) = oneshot::channel::<()>();
    let wait = Mutex::new(Some(wait));
    let summary = Summarizer::pending(Box::new(move |_, _| {
        let wait = wait.lock().unwrap().take();
        Box::pin(async move {
            if let Some(wait) = wait {
                wait.await.ok();
            }
            SUMMARY.to_owned()
        })
    }));
    let mut run = precomputing_chat(Precompute { summary, wait: false, ..Precompute::default() }).await;
    assert_eq!(run.summary.calls().len(), 1);
    run.next_turn().await;
    assert!(!run.summary.calls()[0].signal.is_cancelled(), "the follow-up left the summary running");
    assert!(run.registry.running(CHAT_ID));
    assert_eq!(run.summary.calls().len(), 1, "no second summary was started");

    finish.send(()).unwrap();
    settled(&run.registry).await;
    run.third_turn().await;
    assert_eq!(run.summary.calls().len(), 1);
    assert!(run.chat.compactions().await[0].0.contains("List the workspace files."));
}

/// ts: is discarded when the chat changed other than by an append
#[tokio::test]
async fn a_background_summary_is_discarded_when_the_chat_moved_back() {
    let mut run = precomputing_chat(Precompute::default()).await;
    assert!(run.has());
    run.attended.store(false, Ordering::SeqCst);
    // Regenerating the reply moves the journal back before it.
    let branch = run.chat.harness.session.branch().await.unwrap();
    run.chat.harness.session.move_to(Some(&branch[branch.len() - 2].id)).await.unwrap();
    run.next_turn().await;
    assert!(!run.has());
    assert!(run.chat.compactions().await.is_empty());
}

/// ts: is discarded when the chat's model changed
#[tokio::test]
async fn a_background_summary_is_discarded_when_the_model_changed() {
    let mut run = precomputing_chat(Precompute::default()).await;
    assert!(run.has());
    run.attended.store(false, Ordering::SeqCst);
    run.chat.change(|compaction| compaction.model_id = Some("another-model"));
    run.next_turn().await;
    assert!(!run.has());
}

/// ts: is discarded when the approved memory facts changed
#[tokio::test]
async fn a_background_summary_is_discarded_when_the_approved_facts_changed() {
    let facts = approved(&[]);
    let mut run = precomputing_chat(Precompute { approved: Arc::clone(&facts), ..Precompute::default() }).await;
    assert_eq!(run.summary.calls().len(), 1);
    run.attended.store(false, Ordering::SeqCst);
    *facts.lock().unwrap() = vec!["- [memory:m1] Prefers short answers.".to_owned()];
    run.next_turn().await;
    assert!(run.chat.compactions().await.is_empty());
    assert!(!run.has());
}

/// ts: that would leave the chat at its trigger is dropped without a word, and the chat compacts as usual
#[tokio::test]
async fn a_background_summary_too_long_for_the_trigger_is_dropped() {
    // As on a small window: the background summary is longer than the room left below the
    // trigger, though its kept tail is short.
    let long =
        format!("{SUMMARY}\n{}", "- [x] Read the brief about where the workspace keeps its sources.\n".repeat(32));
    let summary = Summarizer::new(move |index, _| if index == 0 { long.clone() } else { SUMMARY.to_owned() });
    let mut run = precomputing_chat(Precompute { summary, ..Precompute::default() }).await;
    assert_eq!(run.summary.calls().len(), 1);
    run.next_turn().await;
    run.third_turn().await;

    run.assert_compacted_as_usual();
    let stored = run.chat.compactions().await;
    assert_eq!(stored.len(), 1);
    assert!(!stored[0].0.contains("Read the brief"), "the long background summary is not stored");
    assert!(!run.has());

    run.go_on().await;
    assert_eq!(run.chat.compactions().await.len(), 1, "the compacted chat does not compact again straight away");
}

/// ts: whose request would still be past the start once its system prompt and tools are counted is dropped
#[tokio::test]
async fn a_background_summary_counts_the_system_prompt_and_tools() {
    // The summary and its tail are short; the system prompt (about 215 tokens) is what the
    // compacted request cannot shed. The context after each turn is about 747, 761 and 771 tokens.
    let system = format!("{SYSTEM}{}", " Answer about the workspace in plain words.".repeat(20));
    let mut run = precomputing_chat(Precompute {
        system: system.clone(),
        trigger: 766.0,
        fraction: 0.4,
        ..Precompute::default()
    })
    .await;
    assert_eq!(run.summary.calls().len(), 1);
    run.chat.turn("And which is bigger?", &system, vec![says("b.ts is bigger.")]).await;
    assert!(run.chat.compactions().await.is_empty());
    run.chat.turn("Thanks.", &system, vec![says("You're welcome.")]).await;

    run.assert_compacted_as_usual();
    assert_eq!(run.chat.compactions().await.len(), 1);
    assert!(!run.has());
}

/// ts: on a window whose trigger is far past the start, a long kept tail is dropped and the chat compacts as usual
#[tokio::test]
async fn a_background_summary_with_a_long_kept_tail_is_dropped() {
    // As on a 1M window: the room between the share that starts a summary and the trigger (here
    // about 165 tokens) is many times the keep budget.
    let mut run = precomputing_chat(Precompute { fraction: 0.7, ..Precompute::default() }).await;
    assert_eq!(run.summary.calls().len(), 1);
    let question =
        "And which is bigger? Compare a.ts and b.ts by size in bytes, line count and exported functions.".repeat(5);
    run.chat.turn(&question, SYSTEM, vec![says("b.ts is bigger.")]).await;

    run.assert_compacted_as_usual();
    let stored = run.chat.compactions().await;
    assert_eq!(
        tail_texts(&stored[0].1),
        [question.as_str(), "b.ts is bigger."],
        "the kept tail is cut afresh at the keep budget"
    );
    assert!(!run.has());
}

/// ts: is never started for a chat nobody is attending
#[tokio::test]
async fn a_background_summary_is_never_started_unattended() {
    let allowed: PrecomputeAllowed = Arc::new(|| Box::pin(async { false }));
    let mut run = precomputing_chat(Precompute { allowed: Some(allowed), ..Precompute::default() }).await;
    assert!(run.summary.calls().is_empty(), "no summary request for an idle chat");
    assert!(!run.has());
    run.next_turn().await;
    assert!(run.summary.calls().is_empty());
    assert!(run.chat.compactions().await.is_empty());
}

/// The chat past its limit. `aiden-limits` proves the real ledger's answer
/// (`spending_service::the_port_refuses_a_chat_past_its_limit`).
struct PastLimit(UsageOwner);

impl SpendingPort for PastLimit {
    fn record_response(&self, _spend: &ResponseSpend) -> Result<(), PortError> {
        Ok(())
    }
    fn allow_more(&self, _owner: &UsageOwner, _extra_usd: f64) -> Result<SpendingStatusView, PortError> {
        Err(PortError("unused".to_owned()))
    }
    fn has_dispatch_receipt(&self, _dispatch_id: &str) -> bool {
        false
    }
    fn refusal(&self, owner: &UsageOwner) -> Result<Option<String>, PortError> {
        Ok((*owner == self.0).then(|| "This chat reached its spending limit.".to_owned()))
    }
}

/// ts: is never started for a chat over its spending limit
#[tokio::test]
async fn a_background_summary_is_never_started_over_the_spending_limit() {
    let over = UsageOwner::Chat("over".to_owned());
    let spending = Arc::new(PastLimit(over.clone()));
    let within = |owner: UsageOwner| -> PrecomputeAllowed {
        let spending = Arc::clone(&spending);
        Arc::new(move || {
            let within = precompute_within_spending_limit(spending.as_ref(), &owner);
            Box::pin(async move { within })
        })
    };

    let capped = precomputing_chat(Precompute { allowed: Some(within(over)), ..Precompute::default() }).await;
    assert!(capped.summary.calls().is_empty(), "no summary request past the limit");
    assert!(!capped.has());

    let under = within(UsageOwner::Chat("under".to_owned()));
    let allowed = precomputing_chat(Precompute { allowed: Some(under), ..Precompute::default() }).await;
    assert_eq!(allowed.summary.calls().len(), 1, "a chat under its limit still writes one");
}

struct Configured(HookEvent);

#[async_trait]
impl HookDispatcher for Configured {
    async fn dispatch(
        &self,
        _event: HookEvent,
        _payload: HookPayload,
        _context: HookDispatchContext,
    ) -> Result<HookOutcome, String> {
        Ok(HookOutcome::default())
    }

    fn has_hooks(&self, event: HookEvent, _scopes: &[HookScope], _tool_name: Option<&str>) -> bool {
        event == self.0
    }
}

fn hooks(event: HookEvent) -> WorkspaceChatHooks {
    let dispatcher: Arc<dyn HookDispatcher> = Arc::new(Configured(event));
    WorkspaceChatHooks::new(
        WorkspaceChatHookTarget { chat_id: CHAT_ID.to_owned(), workspace_root: None },
        "/Users/aiden",
        Arc::new(move || Arc::clone(&dispatcher)),
        WorkspaceChatHookOptions { on_messages: None },
    )
}

/// ts: is started when no PreCompact hook is configured
#[tokio::test]
async fn a_background_summary_is_started_without_a_pre_compact_hook() {
    let run = precomputing_chat(Precompute { hooks: Some(hooks(HookEvent::Stop)), ..Precompute::default() }).await;
    assert_eq!(run.summary.calls().len(), 1);
}

/// ts: is never started while a PreCompact hook is configured
#[tokio::test]
async fn a_background_summary_is_never_started_with_a_pre_compact_hook() {
    let mut run =
        precomputing_chat(Precompute { hooks: Some(hooks(HookEvent::PreCompact)), ..Precompute::default() }).await;
    assert!(run.summary.calls().is_empty(), "the hook speaks at compaction time, so nothing is written early");
    assert!(!run.has());
    run.next_turn().await;
    assert!(run.summary.calls().is_empty());
}

// ---------------------------------------------------------------------------------------------
// The background summary registry
// ---------------------------------------------------------------------------------------------

fn snapshot(context_key: &str) -> PrecomputeSnapshot {
    PrecomputeSnapshot {
        branch_ids: vec!["entry-1".to_owned()],
        context_key: context_key.to_owned(),
        context_length: 1,
        model_key: "model-1".to_owned(),
        memory_key: "memory-1".to_owned(),
        overhead_tokens: 0.0,
    }
}

fn result(summary: &str) -> CompactionResult {
    CompactionResult {
        summary: summary.to_owned(),
        tokens_before: 10.0,
        usage: None,
        retained_tail: Vec::new(),
        details: json!({}),
    }
}

/// A run the test finishes when it likes.
struct Pending {
    signal: Arc<OnceLock<CancelSignal>>,
    finish: Option<oneshot::Sender<CompactionResult>>,
}

impl Pending {
    fn start(registry: &CompactionPrecomputes, chat_key: &str, context_key: &str) -> Self {
        let signal = Arc::new(OnceLock::new());
        let (finish, wait) = oneshot::channel();
        let seen = Arc::clone(&signal);
        registry.start(chat_key, snapshot(context_key), move |given| {
            seen.set(given).ok();
            Box::pin(async move { wait.await.ok() })
        });
        Self { signal, finish: Some(finish) }
    }

    fn aborted(&self) -> bool {
        self.signal.get().is_some_and(CancelSignal::is_cancelled)
    }

    /// The run may already have been dropped, which closes its channel.
    fn finish(&mut self, summary: &str) {
        self.finish.take().unwrap().send(result(summary)).ok();
    }
}

/// ts: hands out a finished summary once, with the snapshot it was written for
#[tokio::test]
async fn the_registry_hands_out_a_finished_summary_once() {
    let registry = CompactionPrecomputes::default();
    registry.start(CHAT_ID, snapshot("context-1"), |_| Box::pin(async { Some(result("one")) }));
    let running = registry.current(CHAT_ID).expect("a running summary has its snapshot");
    assert_eq!(running.context_key, "context-1");
    settled(&registry).await;
    let (taken, summary) = registry.take(CHAT_ID).unwrap();
    assert_eq!(summary.summary, "one");
    assert_eq!(taken.context_key, "context-1");
    assert!(registry.take(CHAT_ID).is_none(), "a summary is applied once");
    assert!(registry.current(CHAT_ID).is_none());
}

/// ts: a summary still being written is aborted, not awaited
#[tokio::test]
async fn the_registry_aborts_a_summary_still_being_written() {
    let registry = CompactionPrecomputes::default();
    let mut run = Pending::start(&registry, CHAT_ID, "context-1");
    tick().await;
    assert!(registry.take(CHAT_ID).is_none());
    assert!(run.aborted());
    run.finish("late");
    tick().await;
    assert!(!registry.has(CHAT_ID), "a run that finishes after being dropped leaves nothing");
}

/// ts: keeps one summary per chat: a new one replaces and aborts the old
#[tokio::test]
async fn the_registry_keeps_one_summary_per_chat() {
    let registry = CompactionPrecomputes::default();
    let mut first = Pending::start(&registry, CHAT_ID, "context-1");
    tick().await;
    let mut replacement = Pending::start(&registry, CHAT_ID, "context-2");
    tick().await;
    assert!(first.aborted(), "the summary for the older state is aborted");
    assert_eq!(registry.current(CHAT_ID).unwrap().context_key, "context-2");
    first.finish("late");
    replacement.finish("current");
    settled(&registry).await;
    assert_eq!(registry.take(CHAT_ID).unwrap().1.summary, "current", "the aborted run's late result is dropped");
}

/// ts: drops a summary that outlives its time limit, and the oldest chat past the chat limit
#[tokio::test(start_paused = true)]
async fn the_registry_bounds_time_and_chats() {
    let registry = CompactionPrecomputes::new(2, Duration::from_secs(300));
    let slow = Pending::start(&registry, "chat-1", "context-1");
    tick().await;
    tokio::time::advance(Duration::from_secs(301)).await;
    tick().await;
    assert!(slow.aborted());
    assert!(!registry.has("chat-1"));

    let runs: Vec<Pending> =
        ["chat-1", "chat-2", "chat-3"].iter().map(|chat| Pending::start(&registry, chat, "context-1")).collect();
    tick().await;
    assert!(!registry.has("chat-1"), "the oldest chat is dropped");
    assert!(runs[0].aborted());
    assert!(registry.has("chat-2") && registry.has("chat-3"));
}

/// ts: stopping the chat's turn aborts its summary
#[tokio::test]
async fn stopping_the_turn_aborts_its_background_summary() {
    let chat = "chat-compaction-stopped";
    let run = Pending::start(chat_compaction_precomputes(), chat, "context-1");
    tick().await;
    chat_prompt_generation_stopped(chat);
    assert!(run.aborted());
    assert!(!chat_compaction_precomputes().has(chat));
}

/// ts: deleting the chat aborts its summary
#[tokio::test]
async fn deleting_the_chat_aborts_its_background_summary() {
    let chat = "chat-compaction-deleted";
    let run = Pending::start(chat_compaction_precomputes(), chat, "context-1");
    tick().await;
    forget_chat_prompt_cache_state(chat);
    assert!(run.aborted());
    assert!(!chat_compaction_precomputes().has(chat));
}

/// ts: cachedPrefixSummaryInstruction instructs preserving the user's reply language
/// (pi-compaction-core.ts:231, 254)
#[test]
fn the_summary_instruction_keeps_the_reply_language() {
    let instruction = aiden_compaction::cached_prefix::cached_prefix_summary_instruction(None, false);
    assert!(instruction.contains("## Constraints & Preferences\n- [Any constraints, preferences, reply language, or requirements mentioned or used by the user]\n"));
    assert!(instruction.contains("function names, and error messages. Note and preserve the user's reply language so the continuing assistant responds in the same language. Include what any earlier summary in the conversation records. The latest messages"));
}
