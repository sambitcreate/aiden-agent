//! port-of: main/services/goal/goal-reviewer.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentMessage;
use aiden_goals::{
    GOAL_REVIEW_MAX_TOKENS, GOAL_REVIEW_TIMEOUT_MS, GoalReviewOutcome, GoalReviewPath, GoalReviewUnusableWhy,
    GoalReviewerDeps, GoalText, GoalVerdict, GoalVerdictKind, ReviewCallRequest, ReviewModelInfo, ReviewProviderInfo,
    ReviewUsageRecord, SideCallOptions, SideCallPrefix, goal_review_max_tokens, review_goal,
};
use aiden_json::Object;
use aiden_pi_ai::{
    AssistantMessage, Content, Message, MessageContent, StopReason, ToolCall, Usage, UsageCost, UserMessage,
};
use async_trait::async_trait;
use serde_json::json;
use tokio_util::sync::CancellationToken;

const DONE: &str = r#"{"verdict": "done", "reason": "The last run shows 12 passing tests."}"#;

fn goal() -> GoalText<'static> {
    GoalText { objective: "Make the test suite pass", rounds: 2, max_rounds: 50, check: None }
}

fn default_model() -> ReviewModelInfo {
    ReviewModelInfo {
        api: "anthropic-messages".to_owned(),
        provider: "provider-a".to_owned(),
        id: "model-a".to_owned(),
        name: "Model A".to_owned(),
        base_url: Some("https://example.invalid".to_owned()),
        max_tokens: 64_000,
        context_window: 200_000,
        supports_images: true,
    }
}

fn default_provider() -> ReviewProviderInfo {
    ReviewProviderInfo { id: "provider-a".to_owned(), label: "Provider".to_owned(), local: false }
}

#[derive(Clone)]
enum Answer {
    Text(String),
    ToolCall,
    Error,
    Timeout,
    Throw,
}

fn make_assistant(model: &ReviewModelInfo, content: Vec<Content>, stop_reason: StopReason) -> AssistantMessage {
    AssistantMessage {
        content,
        api: model.api.clone(),
        provider: model.provider.clone(),
        model: model.id.clone(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage {
            input: 10.0,
            output: 5.0,
            cache_read: 90.0,
            cache_write: 0.0,
            cache_write_1h: None,
            reasoning: None,
            image_output: None,
            total_tokens: 105.0,
            cost: UsageCost {
                input: 0.01,
                output: 0.02,
                cache_read: 0.0,
                cache_write: 0.0,
                total: 0.03,
                total_from_provider: None,
            },
        },
        stop_reason,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 9.0,
        duration_ms: None,
    }
}

fn sample_prefix(
    model: &ReviewModelInfo,
    reasoning: Option<&str>,
    tool_choice: Option<serde_json::Value>,
) -> SideCallPrefix {
    SideCallPrefix {
        model_key: model.side_call_model_key(),
        system_prompt: "You are Aiden, working in a small repository.".to_owned(),
        messages: vec![
            Message::User(UserMessage {
                content: MessageContent::Text("/goal Make the test suite pass".to_owned()),
                timestamp: 1.0,
            }),
            Message::Assistant(make_assistant(
                model,
                vec![Content::text("I listed the files and ran the tests: 12 passing.")],
                StopReason::Stop,
            )),
        ],
        tools: vec![json!({ "name": "list_files" })],
        options: SideCallOptions { reasoning: reasoning.map(str::to_owned), tool_choice, ..SideCallOptions::default() },
    }
}

struct FakeReviewerDeps {
    model: ReviewModelInfo,
    provider: ReviewProviderInfo,
    prefix: Option<SideCallPrefix>,
    answers: Vec<Answer>,
    call_idx: AtomicUsize,
    sent: Arc<Mutex<Vec<ReviewCallRequest>>>,
    usage: Arc<Mutex<Vec<ReviewUsageRecord>>>,
    spent: Arc<Mutex<Vec<f64>>>,
    refusal: Option<String>,
}

#[async_trait]
impl GoalReviewerDeps for FakeReviewerDeps {
    fn model(&self) -> &ReviewModelInfo {
        &self.model
    }
    fn provider(&self) -> &ReviewProviderInfo {
        &self.provider
    }
    fn api_key(&self) -> Option<String> {
        Some("review-secret".to_owned())
    }
    async fn prefix(&self) -> Result<Option<SideCallPrefix>, String> {
        Ok(self.prefix.clone())
    }
    async fn messages(&self) -> Result<Vec<AgentMessage>, String> {
        Ok(vec![
            AgentMessage::User(UserMessage {
                content: MessageContent::Text("/goal Make the test suite pass".to_owned()),
                timestamp: 1.0,
            }),
            AgentMessage::Assistant(make_assistant(&self.model, vec![Content::text("12 passing.")], StopReason::Stop)),
        ])
    }
    async fn spending_refusal(&self) -> Option<String> {
        self.refusal.clone()
    }
    fn count_spend(&self, message: &AssistantMessage) {
        self.spent.lock().expect("lock").push(message.usage.cost.total);
    }
    async fn record_usage(&self, record: ReviewUsageRecord) -> Result<(), String> {
        self.usage.lock().expect("lock").push(record);
        Ok(())
    }
    async fn stream_call(
        &self,
        request: ReviewCallRequest,
        _signal: CancellationToken,
    ) -> Result<AssistantMessage, String> {
        self.sent.lock().expect("lock").push(request);
        let idx = self.call_idx.fetch_add(1, Ordering::SeqCst);
        let ans = self.answers.get(idx.min(self.answers.len().saturating_sub(1))).cloned().unwrap_or(Answer::Error);
        match ans {
            Answer::Throw => Err("dispatch failed".to_owned()),
            Answer::Error => Ok(make_assistant(&self.model, Vec::new(), StopReason::Error)),
            Answer::Timeout => Ok(make_assistant(&self.model, Vec::new(), StopReason::Aborted)),
            Answer::ToolCall => Ok(make_assistant(
                &self.model,
                vec![Content::ToolCall(ToolCall {
                    id: "call-1".to_owned(),
                    name: "list_files".to_owned(),
                    arguments: Object::new(),
                    arguments_error: None,
                    thought_signature: None,
                    namespace: None,
                })],
                StopReason::ToolUse,
            )),
            Answer::Text(text) => Ok(make_assistant(&self.model, vec![Content::text(text)], StopReason::Stop)),
        }
    }
    fn now(&self) -> i64 {
        100
    }
}

fn make_deps(
    model: ReviewModelInfo,
    prefix: Option<SideCallPrefix>,
    answers: Vec<Answer>,
    refusal: Option<&str>,
) -> (
    Arc<dyn GoalReviewerDeps>,
    Arc<Mutex<Vec<ReviewCallRequest>>>,
    Arc<Mutex<Vec<ReviewUsageRecord>>>,
    Arc<Mutex<Vec<f64>>>,
) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let usage = Arc::new(Mutex::new(Vec::new()));
    let spent = Arc::new(Mutex::new(Vec::new()));
    let deps: Arc<dyn GoalReviewerDeps> = Arc::new(FakeReviewerDeps {
        model,
        provider: default_provider(),
        prefix,
        answers,
        call_idx: AtomicUsize::new(0),
        sent: Arc::clone(&sent),
        usage: Arc::clone(&usage),
        spent: Arc::clone(&spent),
        refusal: refusal.map(str::to_owned),
    });
    (deps, sent, usage, spent)
}

/// ts: the review continues the chat's last request, runs no tool and is accounted as goal-review
#[tokio::test]
async fn review_continues_last_request_runs_no_tool_and_accounts_goal_review() {
    let model = default_model();
    let prefix = sample_prefix(&model, None, None);
    let prefix_len = prefix.messages.len();
    let (deps, sent, usage, spent) =
        make_deps(model, Some(prefix), vec![Answer::Text(format!("```json\n{DONE}\n```"))], None);
    let outcome = review_goal(&deps, goal(), false, CancellationToken::new()).await;
    assert_eq!(
        outcome,
        GoalReviewOutcome::Verdict {
            verdict: GoalVerdict {
                verdict: GoalVerdictKind::Done,
                reason: "The last run shows 12 passing tests.".to_owned(),
            },
            via: GoalReviewPath::Continuation,
        }
    );
    let reqs = sent.lock().expect("lock");
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].tools.len(), 1);
    assert_eq!(reqs[0].messages.len(), prefix_len + 1);
    assert_eq!(reqs[0].options.cache_retention.as_deref(), Some("short"));
    assert_eq!(reqs[0].options.max_tokens, Some(GOAL_REVIEW_MAX_TOKENS));
    assert_eq!(reqs[0].options.timeout_ms, Some(GOAL_REVIEW_TIMEOUT_MS));
    assert_eq!(reqs[0].options.max_retries, Some(0));
    assert_eq!(reqs[0].options.api_key.as_deref(), Some("review-secret"));
    let u = usage.lock().expect("lock");
    assert_eq!(u.len(), 1);
    assert_eq!(u[0].source, "goal-review");
    assert_eq!(u[0].status, "completed");
    assert_eq!(*spent.lock().expect("lock"), vec![0.03]);
}

/// ts: a reply that calls a tool is no verdict, and the tool never runs
#[tokio::test]
async fn reply_calling_tool_is_no_verdict() {
    let model = default_model();
    let (deps, sent, _, _) =
        make_deps(model.clone(), Some(sample_prefix(&model, None, None)), vec![Answer::ToolCall], None);
    let outcome = review_goal(&deps, goal(), false, CancellationToken::new()).await;
    assert_eq!(
        outcome,
        GoalReviewOutcome::Unusable { why: GoalReviewUnusableWhy::ToolCall, via: GoalReviewPath::Continuation }
    );
    assert_eq!(sent.lock().expect("lock").len(), 1);
}

/// ts: prose without a verdict, or wait with nothing running, is no verdict
#[tokio::test]
async fn prose_or_disallowed_wait_is_no_verdict() {
    let model = default_model();
    for text in ["It looks done to me.", r#"{"verdict": "wait", "reason": "the build runs"}"#] {
        let (deps, _, _, _) = make_deps(
            model.clone(),
            Some(sample_prefix(&model, None, None)),
            vec![Answer::Text(text.to_owned())],
            None,
        );
        let outcome = review_goal(&deps, goal(), false, CancellationToken::new()).await;
        assert!(matches!(outcome, GoalReviewOutcome::Unusable { why: GoalReviewUnusableWhy::NoVerdict, .. }));
    }
}

/// ts: a stale prefix falls back to an isolated, tool-free request
#[tokio::test]
async fn stale_prefix_falls_back_to_isolated_tool_free() {
    let model = default_model();
    let mut other = model.clone();
    other.id = "model-b".to_owned();
    for (m, p) in [(other, Some(sample_prefix(&model, None, None))), (model.clone(), None)] {
        let (deps, sent, _, _) = make_deps(m, p, vec![Answer::Text(DONE.to_owned())], None);
        let outcome = review_goal(&deps, goal(), false, CancellationToken::new()).await;
        assert!(matches!(outcome, GoalReviewOutcome::Verdict { via: GoalReviewPath::Isolated, .. }));
        let reqs = sent.lock().expect("lock");
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].options.cache_retention.as_deref(), Some("none"));
        assert!(reqs[0].tools.is_empty());
    }
}

/// ts: a chat request that forced a tool call is not continued: the review goes straight to the isolated, tool-free request
#[tokio::test]
async fn forced_tool_call_goes_straight_to_isolated() {
    let model = default_model();
    for tc in [json!("required"), json!("any"), json!({ "type": "tool", "name": "list_files" })] {
        let (deps, sent, _, _) = make_deps(
            model.clone(),
            Some(sample_prefix(&model, None, Some(tc))),
            vec![Answer::Text(DONE.to_owned())],
            None,
        );
        let outcome = review_goal(&deps, goal(), false, CancellationToken::new()).await;
        assert!(matches!(outcome, GoalReviewOutcome::Verdict { via: GoalReviewPath::Isolated, .. }));
        let reqs = sent.lock().expect("lock");
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].options.tool_choice, None);
        assert!(reqs[0].tools.is_empty());
    }
}

/// ts: a failed continuation falls back once; a timed-out one does not
#[tokio::test]
async fn failed_continuation_falls_back_once_timeout_does_not() {
    let model = default_model();
    let (deps, sent, usage, _) = make_deps(
        model.clone(),
        Some(sample_prefix(&model, None, None)),
        vec![Answer::Error, Answer::Text(DONE.to_owned())],
        None,
    );
    let recovered = review_goal(&deps, goal(), false, CancellationToken::new()).await;
    assert!(matches!(recovered, GoalReviewOutcome::Verdict { via: GoalReviewPath::Isolated, .. }));
    let retentions: Vec<Option<String>> =
        sent.lock().expect("lock").iter().map(|r| r.options.cache_retention.clone()).collect();
    assert_eq!(retentions, vec![Some("short".to_owned()), Some("none".to_owned())]);
    assert_eq!(usage.lock().expect("lock").len(), 2);

    let (deps_t, sent_t, _, _) =
        make_deps(model.clone(), Some(sample_prefix(&model, None, None)), vec![Answer::Timeout], None);
    assert_eq!(
        review_goal(&deps_t, goal(), false, CancellationToken::new()).await,
        GoalReviewOutcome::Unusable { why: GoalReviewUnusableWhy::Failed, via: GoalReviewPath::Continuation }
    );
    assert_eq!(sent_t.lock().expect("lock").len(), 1);

    let (deps_th, _, usage_th, _) = make_deps(model, None, vec![Answer::Throw], None);
    assert_eq!(
        review_goal(&deps_th, goal(), false, CancellationToken::new()).await,
        GoalReviewOutcome::Unusable { why: GoalReviewUnusableWhy::Failed, via: GoalReviewPath::Isolated }
    );
    let u = usage_th.lock().expect("lock");
    assert_eq!(u.len(), 1);
    assert_eq!(u[0].source, "goal-review");
    assert_eq!(u[0].status, "failed");
}

/// ts: over the spending limit nothing is sent
#[tokio::test]
async fn over_spending_limit_nothing_sent() {
    let model = default_model();
    let (deps, sent, usage, _) = make_deps(
        model.clone(),
        Some(sample_prefix(&model, None, None)),
        vec![Answer::Text(DONE.to_owned())],
        Some("This chat reached its spending limit."),
    );
    assert_eq!(
        review_goal(&deps, goal(), false, CancellationToken::new()).await,
        GoalReviewOutcome::Refused { message: "This chat reached its spending limit.".to_owned() }
    );
    assert!(sent.lock().expect("lock").is_empty());
    assert!(usage.lock().expect("lock").is_empty());
}

/// ts: a cancelled review sends nothing more
#[tokio::test]
async fn cancelled_review_sends_nothing() {
    let model = default_model();
    let token = CancellationToken::new();
    token.cancel();
    let (deps, sent, _, _) =
        make_deps(model.clone(), Some(sample_prefix(&model, None, None)), vec![Answer::Text(DONE.to_owned())], None);
    assert_eq!(review_goal(&deps, goal(), false, token).await, GoalReviewOutcome::Cancelled);
    assert!(sent.lock().expect("lock").is_empty());
}

/// ts: a chat that thinks keeps its thinking, and the review's cap makes room for it
#[tokio::test]
async fn thinking_chat_keeps_thinking_and_cap_makes_room() {
    let model = default_model();
    let (deps, sent, _, _) = make_deps(
        model.clone(),
        Some(sample_prefix(&model, Some("high"), None)),
        vec![Answer::Text(DONE.to_owned())],
        None,
    );
    let outcome = review_goal(&deps, goal(), false, CancellationToken::new()).await;
    assert!(matches!(outcome, GoalReviewOutcome::Verdict { via: GoalReviewPath::Continuation, .. }));
    let reqs = sent.lock().expect("lock");
    assert_eq!(reqs[0].options.reasoning.as_deref(), Some("high"));
    assert_eq!(reqs[0].options.max_tokens, Some(400 + 16_384));
}

/// ts: the review's output cap
#[test]
fn review_output_cap() {
    assert_eq!(goal_review_max_tokens(None, None, 64_000), 400);
    assert_eq!(goal_review_max_tokens(Some("low"), None, 64_000), 400 + 2_048);
    let mut custom = BTreeMap::new();
    custom.insert("medium".to_owned(), 4_000);
    assert_eq!(goal_review_max_tokens(Some("medium"), Some(&custom), 64_000), 4_400);
    assert_eq!(goal_review_max_tokens(Some("xhigh"), None, 64_000), 400 + 16_384);
    let mut huge = BTreeMap::new();
    huge.insert("high".to_owned(), 100_000);
    assert_eq!(goal_review_max_tokens(Some("high"), Some(&huge), 64_000), 400 + 16_384);
    assert_eq!(goal_review_max_tokens(Some("high"), None, 8_192), 8_192);
}
