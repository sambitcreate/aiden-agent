//! Goal reviewer (`main/services/goal/goal-reviewer.ts`).

use std::collections::BTreeMap;
use std::sync::Arc;

use aiden_agent_core::AgentMessage;
use aiden_pi_ai::{AssistantMessage, Content, Message, MessageContent, StopReason, UserMessage};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::prompts::{GoalText, goal_reviewer_prompt};
use crate::verdict::{GoalVerdict, GoalVerdictOptions, parse_goal_verdict};

pub const GOAL_REVIEW_MAX_TOKENS: u32 = 400;
pub const GOAL_REVIEW_MAX_THINKING_TOKENS: u32 = 16_384;
pub const GOAL_REVIEW_TIMEOUT_MS: u64 = 60_000;
pub const GOAL_REVIEWER_SYSTEM_PROMPT: &str = "You check whether a goal set in a chat is done, judging only on the evidence in the conversation. You have no tools. Answer with one JSON object.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewModelInfo {
    pub api: String,
    pub provider: String,
    pub id: String,
    pub name: String,
    pub base_url: Option<String>,
    pub max_tokens: u32,
    pub context_window: u32,
    pub supports_images: bool,
}

impl ReviewModelInfo {
    pub fn side_call_model_key(&self) -> String {
        format!("{}\0{}\0{}\0{}", self.api, self.provider, self.id, self.base_url.as_deref().unwrap_or(""))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewProviderInfo {
    pub id: String,
    pub label: String,
    pub local: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SideCallOptions {
    pub reasoning: Option<String>,
    pub thinking_budgets: Option<BTreeMap<String, u32>>,
    pub tool_choice: Option<serde_json::Value>,
    pub cache_retention: Option<String>,
    pub max_tokens: Option<u32>,
    pub timeout_ms: Option<u64>,
    pub max_retries: Option<u32>,
    pub max_retry_delay_ms: Option<u64>,
    pub api_key: Option<String>,
    pub headers: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone)]
pub struct SideCallPrefix {
    pub model_key: String,
    pub system_prompt: String,
    pub messages: Vec<Message>,
    pub tools: Vec<serde_json::Value>,
    pub options: SideCallOptions,
}

#[derive(Debug, Clone)]
pub struct ReviewCallRequest {
    pub system_prompt: String,
    pub messages: Vec<Message>,
    pub tools: Vec<serde_json::Value>,
    pub options: SideCallOptions,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewUsageRecord {
    pub source: String,
    pub provider_id: String,
    pub provider_label: String,
    pub model_id: String,
    pub model_label: String,
    pub local: bool,
    pub status: String,
    /// The answer, whose tokens and price are recorded. None when the review got none.
    pub answer: Option<Box<AssistantMessage>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalReviewPath {
    Continuation,
    Isolated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalReviewUnusableWhy {
    ToolCall,
    NoVerdict,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalReviewOutcome {
    Verdict { verdict: GoalVerdict, via: GoalReviewPath },
    Unusable { why: GoalReviewUnusableWhy, via: GoalReviewPath },
    Cancelled,
    Refused { message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewFailureArea {
    Dispatch,
    Context,
    Usage,
}

#[async_trait]
pub trait GoalReviewerDeps: Send + Sync {
    fn model(&self) -> &ReviewModelInfo;
    fn provider(&self) -> &ReviewProviderInfo;
    fn api_key(&self) -> Option<String> {
        None
    }
    fn headers(&self) -> Option<BTreeMap<String, String>> {
        None
    }
    async fn prefix(&self) -> Result<Option<SideCallPrefix>, String>;
    async fn messages(&self) -> Result<Vec<AgentMessage>, String>;
    async fn spending_refusal(&self) -> Option<String>;
    fn count_spend(&self, message: &AssistantMessage);
    async fn record_usage(&self, record: ReviewUsageRecord) -> Result<(), String>;
    async fn stream_call(
        &self,
        request: ReviewCallRequest,
        signal: CancellationToken,
    ) -> Result<AssistantMessage, String>;
    fn report_failure(&self, _area: ReviewFailureArea, _error: &str) {}
    fn now(&self) -> i64 {
        aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())
    }
}

pub fn goal_review_max_tokens(
    reasoning: Option<&str>,
    thinking_budgets: Option<&BTreeMap<String, u32>>,
    model_max_tokens: u32,
) -> u32 {
    let Some(level) = reasoning else {
        return GOAL_REVIEW_MAX_TOKENS;
    };
    if level.is_empty() || level == "off" {
        return GOAL_REVIEW_MAX_TOKENS;
    }
    let named = if level == "xhigh" || level == "max" { "high" } else { level };
    let default_budget = match named {
        "minimal" => 1_024u32,
        "low" => 2_048u32,
        "medium" => 8_192u32,
        "high" => 16_384u32,
        _ => 0u32,
    };
    let raw_budget = thinking_budgets.and_then(|b| b.get(named).copied()).unwrap_or(default_budget);
    let thinking = raw_budget.min(GOAL_REVIEW_MAX_THINKING_TOKENS);
    let cap = GOAL_REVIEW_MAX_TOKENS.saturating_add(thinking);
    if model_max_tokens > 0 { cap.min(model_max_tokens) } else { cap }
}

fn forces_tool_call(tool_choice: Option<&serde_json::Value>) -> bool {
    let Some(tc) = tool_choice else {
        return false;
    };
    if tc.is_null() {
        return false;
    }
    !matches!(tc.as_str(), Some("auto" | "none"))
}

fn reply_text(message: &AssistantMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|part| match part {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

enum Sent {
    Completed(Box<AssistantMessage>),
    Failed,
    TimedOut,
    Cancelled,
    Refused(String),
}

async fn send_review(deps: &dyn GoalReviewerDeps, request: ReviewCallRequest, signal: &CancellationToken) -> Sent {
    if let Some(refusal) = deps.spending_refusal().await {
        return Sent::Refused(refusal);
    }
    if signal.is_cancelled() {
        return Sent::Cancelled;
    }
    let response = match deps.stream_call(request, signal.clone()).await {
        Ok(resp) => resp,
        Err(err) => {
            deps.report_failure(ReviewFailureArea::Dispatch, &err);
            let status = if signal.is_cancelled() { "cancelled" } else { "failed" };
            record_safe(deps, make_usage(deps, status, None)).await;
            return if signal.is_cancelled() { Sent::Cancelled } else { Sent::Failed };
        }
    };
    deps.count_spend(&response);
    let status = match response.stop_reason {
        StopReason::Error => "failed",
        StopReason::Aborted => "cancelled",
        _ => "completed",
    };
    record_safe(deps, make_usage(deps, status, Some(&response))).await;
    if signal.is_cancelled() {
        return Sent::Cancelled;
    }
    match response.stop_reason {
        StopReason::Aborted => Sent::TimedOut,
        StopReason::Error => Sent::Failed,
        _ => Sent::Completed(Box::new(response)),
    }
}

fn make_usage(deps: &dyn GoalReviewerDeps, status: &str, answer: Option<&AssistantMessage>) -> ReviewUsageRecord {
    let p = deps.provider();
    let m = deps.model();
    ReviewUsageRecord {
        source: "goal-review".to_owned(),
        provider_id: p.id.clone(),
        provider_label: p.label.clone(),
        model_id: m.id.clone(),
        model_label: m.name.clone(),
        local: p.local,
        status: status.to_owned(),
        answer: answer.cloned().map(Box::new),
    }
}

async fn record_safe(deps: &dyn GoalReviewerDeps, usage: ReviewUsageRecord) {
    if let Err(err) = deps.record_usage(usage).await {
        deps.report_failure(ReviewFailureArea::Usage, &err);
    }
}

fn interpret_sent(sent: Sent, via: GoalReviewPath, allow_wait: bool) -> GoalReviewOutcome {
    match sent {
        Sent::Refused(message) => GoalReviewOutcome::Refused { message },
        Sent::Cancelled => GoalReviewOutcome::Cancelled,
        Sent::Failed | Sent::TimedOut => GoalReviewOutcome::Unusable { why: GoalReviewUnusableWhy::Failed, via },
        Sent::Completed(response) => {
            if response.content.iter().any(|part| matches!(part, Content::ToolCall(_))) {
                return GoalReviewOutcome::Unusable { why: GoalReviewUnusableWhy::ToolCall, via };
            }
            match parse_goal_verdict(&reply_text(&response), GoalVerdictOptions { allow_wait }) {
                Some(verdict) => GoalReviewOutcome::Verdict { verdict, via },
                None => GoalReviewOutcome::Unusable { why: GoalReviewUnusableWhy::NoVerdict, via },
            }
        }
    }
}

pub async fn review_goal(
    deps: &Arc<dyn GoalReviewerDeps>,
    goal: GoalText<'_>,
    allow_wait: bool,
    signal: CancellationToken,
) -> GoalReviewOutcome {
    let model = deps.model();
    let instruction_msg = Message::User(UserMessage {
        content: MessageContent::Blocks(vec![Content::text(goal_reviewer_prompt(goal, allow_wait))]),
        timestamp: deps.now() as f64,
    });

    if let Ok(Some(prefix)) = deps.prefix().await
        && prefix.model_key == model.side_call_model_key()
        && !forces_tool_call(prefix.options.tool_choice.as_ref())
    {
        let mut messages = prefix.messages;
        messages.push(instruction_msg.clone());
        let mut options = prefix.options;
        options.cache_retention = Some("short".to_owned());
        options.api_key = deps.api_key();
        if let Some(h) = deps.headers() {
            options.headers = Some(h);
        }
        options.max_tokens = Some(goal_review_max_tokens(
            options.reasoning.as_deref(),
            options.thinking_budgets.as_ref(),
            model.max_tokens,
        ));
        options.timeout_ms = Some(GOAL_REVIEW_TIMEOUT_MS);
        options.max_retries = Some(0);
        options.max_retry_delay_ms = Some(0);

        let sent = send_review(
            deps.as_ref(),
            ReviewCallRequest { system_prompt: prefix.system_prompt, messages, tools: prefix.tools, options },
            &signal,
        )
        .await;
        if !matches!(sent, Sent::Failed) {
            return interpret_sent(sent, GoalReviewPath::Continuation, allow_wait);
        }
    }

    let live_messages = match deps.messages().await {
        Ok(msgs) => msgs,
        Err(err) => {
            deps.report_failure(ReviewFailureArea::Context, &err);
            return GoalReviewOutcome::Unusable { why: GoalReviewUnusableWhy::Failed, via: GoalReviewPath::Isolated };
        }
    };
    let mut projected = Vec::new();
    for msg in live_messages {
        match msg {
            AgentMessage::System(m) => projected.push(Message::System(m)),
            AgentMessage::User(m) => projected.push(Message::User(m)),
            AgentMessage::Assistant(m) => projected.push(Message::Assistant(m)),
            AgentMessage::ToolResult(m) => projected.push(Message::ToolResult(aiden_pi_ai::ToolResultMessage {
                tool_call_id: m.tool_call_id,
                tool_name: m.tool_name,
                content: m.content,
                details: None,
                is_error: m.is_error,
                timestamp: m.timestamp,
            })),
            AgentMessage::Custom(_) | AgentMessage::CompactionSummary(_) | AgentMessage::BranchSummary(_) => {}
        }
    }
    projected.push(instruction_msg);

    let isolated = ReviewCallRequest {
        system_prompt: GOAL_REVIEWER_SYSTEM_PROMPT.to_owned(),
        messages: projected,
        tools: Vec::new(),
        options: SideCallOptions {
            reasoning: None,
            thinking_budgets: None,
            tool_choice: None,
            cache_retention: Some("none".to_owned()),
            max_tokens: Some(GOAL_REVIEW_MAX_TOKENS),
            timeout_ms: Some(GOAL_REVIEW_TIMEOUT_MS),
            max_retries: Some(0),
            max_retry_delay_ms: Some(0),
            api_key: deps.api_key(),
            headers: deps.headers(),
        },
    };
    let sent = send_review(deps.as_ref(), isolated, &signal).await;
    interpret_sent(sent, GoalReviewPath::Isolated, allow_wait)
}
