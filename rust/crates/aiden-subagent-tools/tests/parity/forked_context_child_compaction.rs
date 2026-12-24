//! port-of: main/services/subagents/forked-context.test.ts
//!
//! The child-compaction cases of the forked-context suite. A chat's helper child keeps a
//! one-chat side-call prefix ledger on its stream, so its compaction after its reply is sent as
//! the continuation of its own last request; a Bot helper child (TS `transformRuntime`) keeps
//! none, so its compaction sends the isolated summary request. The child is a real
//! [`SubagentChildHarness`] (TS `SubagentRuntimeRegistry.create`) on a scripted provider that
//! records every request, as TS records each `streamSimple` context on `createFauxCore`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AssistantEventStream, StreamFn, StreamRequest};
use aiden_agent_runtime::{CompletionRequest, ModelRuntimePort, OutcomeKind};
use aiden_compaction::ProviderRetry;
use aiden_generation_core::compaction::{CompactionEngine, CompactionModelBudget, CompactionModelOverrides};
use aiden_pi_ai::faux::{faux_assistant_message, faux_model, faux_text};
use aiden_pi_ai::{AssistantMessage, AssistantMessageEvent, Content, Message, Model, StopReason, Usage};
use aiden_subagent_tools::child_harness::{SubagentChildHarness, SubagentChildHarnessSpec};

/// One recorded provider request: its system head (TS `context.messages[0]` / `systemPrompt`)
/// and the serialized conversation after it.
#[derive(Debug, Clone, PartialEq)]
struct RecordedRequest {
    head: String,
    messages: Vec<String>,
}

#[derive(Clone)]
struct Core {
    model: Model,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    responses: Arc<Mutex<VecDeque<AssistantMessage>>>,
}

impl Core {
    fn next(&self, request: RecordedRequest) -> AssistantMessage {
        self.requests.lock().unwrap().push(request);
        let mut message = self.responses.lock().unwrap().pop_front().unwrap_or_else(|| {
            let mut error = faux_assistant_message(Vec::new(), StopReason::Error, 0.0);
            error.error_message = Some("No more faux responses queued".to_owned());
            error
        });
        message.api = self.model.api.clone();
        message.provider = self.model.provider.clone();
        message.model = self.model.id.clone();
        message
    }
}

fn serialized(messages: &[Message]) -> Vec<String> {
    messages.iter().map(|message| aiden_json::to_string(&aiden_json::to_value(message).unwrap())).collect()
}

#[async_trait::async_trait]
impl StreamFn for Core {
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        let mut messages = serialized(&request.messages);
        let prompt_chars = messages.iter().map(String::len).sum::<usize>() + messages.len().saturating_sub(1) * 2;
        let head = if messages.is_empty() { String::new() } else { messages.remove(0) };
        let mut message = self.next(RecordedRequest { head, messages });
        with_usage_estimate(&mut message, prompt_chars);
        let event = AssistantMessageEvent::Done { reason: message.stop_reason, message };
        Ok(Box::pin(futures_util::stream::iter(vec![AssistantMessageEvent::Start, event])))
    }
}

#[async_trait::async_trait]
impl ModelRuntimePort for Core {
    fn stream_fn(&self) -> Arc<dyn StreamFn> {
        Arc::new(self.clone())
    }

    async fn complete(&self, request: CompletionRequest) -> Result<AssistantMessage, AgentError> {
        Ok(self.next(RecordedRequest { head: request.system_prompt.clone(), messages: serialized(&request.messages) }))
    }
}

/// TS faux `withUsageEstimate` (no prompt-cache simulation): a quarter token per prompt
/// character in, a quarter token per reply character out. The prompt is the request's serialized
/// messages joined with blank lines, so the terminal threshold check sees the reply's real size.
fn with_usage_estimate(message: &mut AssistantMessage, prompt_chars: usize) {
    let reply_chars: usize = message
        .content
        .iter()
        .map(|block| match block {
            Content::Text(text) => text.text.len(),
            _ => 0,
        })
        .sum();
    let input = (prompt_chars as f64 / 4.0).ceil();
    let output = (reply_chars as f64 / 4.0).ceil();
    message.usage = Usage { input, output, total_tokens: input + output, ..Usage::default() };
}

fn text(content: &str) -> AssistantMessage {
    faux_assistant_message(vec![faux_text(content)], StopReason::Stop, 0.0)
}

/// TS `childCompactingAfterItsReply({ botHelper })`: an 8,192-token window, a 2,048-token
/// reserve and a 512-token output cap put the trigger above 6,144 tokens and the cached
/// summary's fit below about 7,600; the one reply (26,000 characters, about 6,500 tokens)
/// crosses the trigger. A documented five-minute lifetime, so the child's ledger keeps its
/// request.
async fn child_compacting_after_its_reply(bot_helper: bool) -> (OutcomeKind, Vec<RecordedRequest>) {
    let reply_text = format!("CHILD-FINDINGS {}", "finding ".repeat(3_250));
    let (outcome, requests, _) = child_compacting_with(bot_helper, CompactionEngine::Llm, Vec::new(), reply_text).await;
    (outcome, requests)
}

async fn child_compacting_with(
    bot_helper: bool,
    engine: CompactionEngine,
    initial_messages: Vec<aiden_agent_core::AgentMessage>,
    reply_text: String,
) -> (OutcomeKind, Vec<RecordedRequest>, Vec<aiden_agent_runtime::session::SessionEntry>) {
    let model = Model {
        id: "child-prefix".to_owned(),
        provider: "aiden-child-prefix".to_owned(),
        context_window: 8_192.0,
        max_tokens: 512.0,
        prompt_cache: Some(aiden_pi_ai::prompt_cache_lifetimes::PromptCacheConfig { short: Some(300.0), long: None }),
        ..faux_model()
    };
    let mut responses = VecDeque::from([text(&reply_text)]);
    for _ in 0..4 {
        responses.push_back(text("## Goal\nchild checkpoint\n\n## Next Steps\n1. Report the findings."));
    }
    let core = Core { model: model.clone(), requests: Arc::default(), responses: Arc::new(Mutex::new(responses)) };
    let mut overrides = CompactionModelOverrides::new();
    overrides.insert(
        "aiden-child-prefix/child-prefix".to_owned(),
        CompactionModelBudget { reserve_tokens: Some(2_048.0), keep_recent_tokens: Some(1_024.0) },
    );
    let child = SubagentChildHarness::create(SubagentChildHarnessSpec {
        session_id: "subagent:child-prefix:child".to_owned(),
        run_id: "child-prefix-child".to_owned(),
        parent_run_id: "child-prefix-generation".to_owned(),
        model,
        thinking_level: "high".to_owned(),
        system_prompt: "Complete one bounded child task.".to_owned(),
        tools: Vec::new(),
        initial_messages,
        before_tool_call: None,
        prepare_next_turn: None,
        stream: Arc::new(core.clone()),
        runtime: Arc::new(core.clone()),
        compaction_overrides: Some(overrides),
        compaction_engine: engine,
        summary_accounting: None,
        summary_refusal: None,
        append_messages: None,
        on_journal_error: None,
        provider_retry: ProviderRetry { enabled: false, max_retries: 0, base_delay_ms: 0.0 },
        clock: aiden_agent_testkit::clock(),
        ids: aiden_agent_testkit::ids(),
        keeps_prefix: !bot_helper,
        cached_fork_prefix: None,
    })
    .expect("child harness");
    let outcome = child.run("Collect the findings.".to_owned()).await.expect("child run");
    let requests = core.requests.lock().unwrap().clone();
    let branch = child.session().branch().await.expect("child session branch");
    (outcome.kind, requests, branch)
}

/// ts: a child's compaction after its reply extends the child's last request byte for byte
#[tokio::test]
async fn a_childs_compaction_after_its_reply_extends_the_childs_last_request_byte_for_byte() {
    let (outcome, requests) = child_compacting_after_its_reply(false).await;

    assert_eq!(outcome, OutcomeKind::Completed);
    assert_eq!(requests.len(), 2, "one child turn, then one summary request: {requests:?}");
    let (turn, summary) = (&requests[0], &requests[1]);
    // TS `context.messages` carries the system head at index 0; here it is `head`.
    assert_eq!(summary.messages.len(), turn.messages.len() + 2);
    assert_eq!(summary.head, turn.head);
    assert_eq!(summary.messages[..turn.messages.len()], turn.messages[..]);
    let reply: aiden_json::Value = aiden_json::parse(&summary.messages[turn.messages.len()]).unwrap();
    assert_eq!(reply.get("role").and_then(aiden_json::Value::as_str), Some("assistant"));
    assert!(aiden_json::to_string(reply.get("content").unwrap()).contains("CHILD-FINDINGS"));
    let instruction: aiden_json::Value = aiden_json::parse(&summary.messages[turn.messages.len() + 1]).unwrap();
    assert_eq!(instruction.get("role").and_then(aiden_json::Value::as_str), Some("user"));
}

/// ts: a Bot helper child's compaction keeps the isolated summary request
#[tokio::test]
async fn a_bot_helper_childs_compaction_keeps_the_isolated_summary_request() {
    let (outcome, requests) = child_compacting_after_its_reply(true).await;

    assert_eq!(outcome, OutcomeKind::Completed);
    assert!(requests.len() >= 2, "the reply crosses the trigger, so a summary is requested: {requests:?}");
    let (turn, summary) = (&requests[0], &requests[1]);
    assert_ne!(summary.head, turn.head, "the summary has its own system prompt");
    assert!(summary.head.contains("context summarization assistant"), "{}", summary.head);
}

/// `engine: spec.compactionEngine` (child-agent-runtime.ts): the same child on VCC crosses the same
/// trigger and compiles a local VCC checkpoint without asking its model for a summary.
#[tokio::test]
async fn a_vcc_childs_compaction_sends_no_summary_request() {
    // Seed ~8 000 tokens of prior turns with a small final reply so `retained_tail` (~1 000 tokens)
    // fits inside the 6 144-token budget while total context clearly crosses the threshold.
    let mut prior = Vec::new();
    for turn in 0..8 {
        let at = 1_000.0 + f64::from(turn) * 10.0;
        let ask = format!(
            "Prior step {turn}: scan file_{turn}.rs and record every symbol. {}",
            format!("Entry {turn} covers symbol_{turn} in chunk_{turn}. ").repeat(60)
        );
        prior.push(aiden_agent_core::AgentMessage::user_text(ask, at));
        let mut ans = text(&format!(
            "Scanned file_{turn}.rs completely. {}",
            format!("Recorded symbol_{turn} at line_{turn}. ").repeat(60)
        ));
        ans.timestamp = at + 1.0;
        prior.push(aiden_agent_core::AgentMessage::Assistant(ans));
    }
    let reply_text = format!("CHILD-FINDINGS summary complete. {}", "detail ".repeat(200));
    let (outcome, requests, branch) = child_compacting_with(false, CompactionEngine::Vcc, prior, reply_text).await;

    assert_eq!(outcome, OutcomeKind::Completed);
    assert_eq!(requests.len(), 1, "only the child's own turn reaches the provider: {requests:?}");
    let checkpoints: Vec<(&str, &str)> = branch
        .iter()
        .filter_map(|entry| match &entry.kind {
            aiden_agent_runtime::session::EntryKind::Compaction { summary, details, .. } => {
                let engine = details.as_ref()?.get("engine")?.as_str()?;
                Some((engine, summary.as_str()))
            }
            _ => None,
        })
        .collect();
    assert!(!checkpoints.is_empty(), "VCC must write a real compaction checkpoint into the child session");
    assert!(checkpoints.iter().all(|(engine, _)| *engine == "vcc"), "{checkpoints:?}");
    assert!(
        checkpoints.iter().any(|(_, summary)| summary.contains("Use `vcc_recall` to search for prior work")),
        "{checkpoints:?}"
    );
}

/// rust-only: a subagent child stages media recovery after an image-count rejection
/// (main c4eed4f557, #1147)
#[tokio::test]
async fn a_child_retries_an_image_count_refusal_with_fewer_images() {
    use aiden_pi_ai::{ImageContent, MessageContent, UserMessage};
    let mut refusal = faux_assistant_message(Vec::new(), StopReason::Error, 0.0);
    refusal.error_message = Some("Request may contain at most 2 images.".to_owned());
    let model = Model { id: "child-vision".to_owned(), provider: "aiden-child-media".to_owned(), ..faux_model() };
    let core = Core {
        model: model.clone(),
        requests: Arc::default(),
        responses: Arc::new(Mutex::new(VecDeque::from([refusal, text("Recovered child answer.")]))),
    };
    let mockups = (0..4).map(|index| {
        Content::Image(ImageContent { data: format!("child-img-{index}"), mime_type: "image/png".to_owned() })
    });
    let child = SubagentChildHarness::create(SubagentChildHarnessSpec {
        session_id: "subagent:child-media:child".to_owned(),
        run_id: "child-media-child".to_owned(),
        parent_run_id: "child-media-generation".to_owned(),
        model,
        thinking_level: "off".to_owned(),
        system_prompt: "Complete one bounded child task.".to_owned(),
        tools: Vec::new(),
        initial_messages: vec![aiden_agent_core::AgentMessage::User(UserMessage {
            content: MessageContent::Blocks([faux_text("Four mockups")].into_iter().chain(mockups).collect()),
            timestamp: 1.0,
        })],
        before_tool_call: None,
        prepare_next_turn: None,
        stream: Arc::new(core.clone()),
        runtime: Arc::new(core.clone()),
        compaction_overrides: None,
        compaction_engine: CompactionEngine::Llm,
        summary_accounting: None,
        summary_refusal: None,
        append_messages: None,
        on_journal_error: None,
        provider_retry: ProviderRetry { enabled: false, max_retries: 0, base_delay_ms: 0.0 },
        clock: aiden_agent_testkit::clock(),
        ids: aiden_agent_testkit::ids(),
        keeps_prefix: false,
        cached_fork_prefix: None,
    })
    .expect("child harness");
    let outcome = child.run("Continue with the review.".to_owned()).await.expect("child run");
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    let images: Vec<usize> = core
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.messages.iter().map(|message| message.matches("child-img-").count()).sum())
        .collect();
    assert_eq!(images, [4, 2]);
}
