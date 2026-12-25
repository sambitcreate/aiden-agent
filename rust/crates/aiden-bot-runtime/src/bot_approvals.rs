//! Profile-owned approval waits (`main/services/bot-runtime/bot-approvals.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};

use aiden_analytics::event::ApprovalMode;
use aiden_approvals::approval_analytics::{ApprovalAnalyticsSource, ApprovalCardAnalytics, ReportEvent};
use aiden_approvals::coordinator::{
    ApprovalAnalytics, ApprovalOutcome, DecisionPayloadInput, Publish, ToolApprovalCoordinator, ToolApprovalPrompt,
    Withdraw,
};
use aiden_shared::tool_approval_scope::{BotApprovalRuleTarget, ToolApprovalScope, bot_approval_rule_key};
use serde_json::Value;

use crate::bot_approval_tallies::{BotApprovalAnswer, BotApprovalDecision, BotApprovalSource};
use crate::error::{BotError, BotResult, BotSignal};

/// Abort reason used when a wait is replaced by a different fingerprint or Bot.
pub const REPLACED_REASON: &str = "The approval was replaced.";
/// Error used when an approval was withdrawn or unavailable.
pub const WITHDRAWN_ERROR: &str = "The approval was withdrawn or unavailable.";

/// `BotApprovalDecisionSource`.
pub type BotApprovalDecisionSource = BotApprovalSource;

/// `BotApprovalOwner`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalOwner {
    /// Run id.
    pub run_id: String,
    /// Input descriptors.
    pub inputs: Vec<Value>,
}

/// `BotApprovalRequest.always`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalOffer {
    /// Offer key.
    pub key: String,
    /// Repeat count.
    pub count: u32,
}

/// `BotApprovalRequest.allowList`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalAllowList {
    /// Exact target.
    pub target: BotApprovalRuleTarget,
    /// Requirements fingerprint.
    pub requirements_fingerprint: String,
    /// Consent revision.
    pub consent_revision: String,
}

/// `BotAllowListRelease`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAllowListRelease {
    /// Exact target.
    pub target: BotApprovalRuleTarget,
    /// Rule id.
    pub rule_id: String,
    /// Consent revision.
    pub consent_revision: String,
}

/// `assertCurrent()` callback.
pub type AssertCurrent = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> + Send + Sync>;

/// `prepareAllowListRelease(grant)`.
pub type PrepareAllowListRelease = Arc<
    dyn Fn(BotAllowListRelease) -> Pin<Box<dyn Future<Output = BotResult<Option<BotApprovalDecision>>> + Send>>
        + Send
        + Sync,
>;

/// `lookupDecision(botId, id, authorizationFingerprint)`.
pub type BotApprovalDecisionLookup = Arc<
    dyn Fn(&str, &str, &str) -> Pin<Box<dyn Future<Output = BotResult<Option<BotApprovalDecision>>> + Send>>
        + Send
        + Sync,
>;

/// `BotApprovalRequirement.remember`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalRuleRemember {
    /// Exact target.
    pub target: BotApprovalRuleTarget,
    /// Card title.
    pub title: String,
    /// Repeat offer.
    pub offer: Option<u32>,
}

/// `BotApprovalRequirements`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalRequirements {
    /// Exact target.
    pub target: BotApprovalRuleTarget,
    /// Requirements fingerprint.
    pub requirements_fingerprint: String,
    /// Consent revision.
    pub consent_revision: String,
    /// Authorization fingerprint.
    pub authorization_fingerprint: String,
    /// Matched rule id.
    pub matched_rule_id: Option<String>,
}

/// `BotApprovalRequirement`: an approval a tool call needs before it runs.
#[derive(Clone, Default)]
pub struct BotApprovalRequirement {
    /// One-line summary.
    pub summary: String,
    /// Remembered-rule offer.
    pub remember: Option<BotApprovalRuleRemember>,
    /// Consent requirements.
    pub requirements: Option<BotApprovalRequirements>,
    /// Auto would judge this call.
    pub auto_would_judge: bool,
    /// Runs after the person allows, before the tool executes.
    pub on_allow: Option<Arc<dyn Fn() -> BotResult<()> + Send + Sync>>,
}

impl BotApprovalRequirement {
    /// A requirement with just its summary.
    pub fn summary(summary: impl Into<String>) -> Self {
        Self { summary: summary.into(), ..Self::default() }
    }
}

/// `BotApprovalRequest`.
#[derive(Clone)]
pub struct BotApprovalRequest {
    /// Authorization fingerprint.
    pub authorization_fingerprint: String,
    /// Always offer, when offered.
    pub always: Option<BotApprovalOffer>,
    /// Auto would hand this call to the judge.
    pub auto_would_judge: bool,
    /// Allow-list metadata.
    pub allow_list: Option<BotApprovalAllowList>,
    /// Live owner fence.
    pub assert_current: Option<AssertCurrent>,
    /// Prepare an automatic allow-list release.
    pub prepare_allow_list_release: Option<PrepareAllowListRelease>,
    /// Owner provenance.
    pub owner: Option<BotApprovalOwner>,
    /// Bot id.
    pub bot_id: String,
    /// Stable wait id.
    pub wait_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Tool name.
    pub tool_name: String,
    /// One-line summary.
    pub summary: String,
    /// Arguments hash.
    pub arguments_hash: Option<String>,
    /// Run hash.
    pub run_hash: Option<String>,
    /// Command reading.
    pub reading: Option<Value>,
    /// Aborted when the turn is stopped.
    pub signal: Option<BotSignal>,
}

impl BotApprovalRequest {
    /// A minimal request.
    pub fn new(bot_id: &str, wait_id: &str, tool_call_id: &str, tool_name: &str, summary: &str, fp: &str) -> Self {
        Self {
            authorization_fingerprint: fp.to_owned(),
            always: None,
            auto_would_judge: false,
            allow_list: None,
            assert_current: None,
            prepare_allow_list_release: None,
            owner: None,
            bot_id: bot_id.to_owned(),
            wait_id: wait_id.to_owned(),
            tool_call_id: tool_call_id.to_owned(),
            tool_name: tool_name.to_owned(),
            summary: summary.to_owned(),
            arguments_hash: None,
            run_hash: None,
            reading: None,
            signal: None,
        }
    }
}

/// `BotApprovalPrompt`: what the approval surface sees.
#[derive(Debug, Clone, PartialEq)]
pub struct BotApprovalPrompt {
    /// Owner provenance.
    pub owner: Option<BotApprovalOwner>,
    /// Who answered, when decided.
    pub decision_source: Option<BotApprovalDecisionSource>,
    /// Authorization fingerprint.
    pub authorization_fingerprint: Option<String>,
    /// Allow-list metadata.
    pub allow_list: Option<BotApprovalAllowList>,
    /// Always offer.
    pub always: Option<BotApprovalOffer>,
    /// Auto would judge.
    pub auto_would_judge: bool,
    /// Bot id.
    pub bot_id: String,
    /// Wait id.
    pub wait_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Tool name.
    pub tool_name: String,
    /// Summary.
    pub summary: String,
    /// Arguments hash.
    pub arguments_hash: Option<String>,
    /// Run hash.
    pub run_hash: Option<String>,
    /// Command reading.
    pub reading: Option<Value>,
}

/// The public card projection (`publicBotApprovalPrompt`).
#[derive(Debug, Clone, PartialEq)]
pub struct PublicBotApprovalPrompt {
    /// Bot id.
    pub bot_id: String,
    /// Wait id.
    pub wait_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Tool name.
    pub tool_name: String,
    /// Summary.
    pub summary: String,
    /// Always offer (key and count only).
    pub always: Option<BotApprovalOffer>,
    /// Auto would judge.
    pub auto_would_judge: bool,
    /// Arguments hash.
    pub arguments_hash: Option<String>,
    /// Run hash.
    pub run_hash: Option<String>,
    /// Command reading.
    pub reading: Option<Value>,
}

impl PublicBotApprovalPrompt {
    /// The public JSON object.
    pub fn to_value(&self) -> Value {
        let mut out = serde_json::Map::new();
        out.insert("botId".into(), Value::String(self.bot_id.clone()));
        out.insert("waitId".into(), Value::String(self.wait_id.clone()));
        out.insert("toolCallId".into(), Value::String(self.tool_call_id.clone()));
        out.insert("toolName".into(), Value::String(self.tool_name.clone()));
        out.insert("summary".into(), Value::String(self.summary.clone()));
        if let Some(always) = &self.always {
            out.insert("always".into(), serde_json::json!({ "key": always.key, "count": always.count }));
        }
        if self.auto_would_judge {
            out.insert("autoWouldJudge".into(), Value::Bool(true));
        }
        if let Some(arguments_hash) = &self.arguments_hash {
            out.insert("argumentsHash".into(), Value::String(arguments_hash.clone()));
        }
        if let Some(run_hash) = &self.run_hash {
            out.insert("runHash".into(), Value::String(run_hash.clone()));
        }
        if let Some(reading) = &self.reading {
            out.insert("reading".into(), reading.clone());
        }
        Value::Object(out)
    }
}

/// `publicBotApprovalPrompt`.
pub fn public_bot_approval_prompt(prompt: &BotApprovalPrompt) -> PublicBotApprovalPrompt {
    PublicBotApprovalPrompt {
        bot_id: prompt.bot_id.clone(),
        wait_id: prompt.wait_id.clone(),
        tool_call_id: prompt.tool_call_id.clone(),
        tool_name: prompt.tool_name.clone(),
        summary: prompt.summary.clone(),
        always: prompt.always.as_ref().map(|always| BotApprovalOffer { key: always.key.clone(), count: always.count }),
        auto_would_judge: prompt.auto_would_judge,
        arguments_hash: prompt.arguments_hash.clone(),
        run_hash: prompt.run_hash.clone(),
        reading: prompt.reading.clone(),
    }
}

/// `BotApprovals` interface.
#[derive(Clone)]
pub struct BotApprovals {
    inner: Arc<Inner>,
}

/// `BotApprovalsOptions`.
pub struct BotApprovalsOptions {
    /// Publish one card.
    pub publish: Arc<dyn Fn(&BotApprovalPrompt) -> Result<(), String> + Send + Sync>,
    /// Withdraw one card.
    pub withdraw: Option<Arc<dyn Fn(&BotApprovalPrompt, ApprovalOutcome) + Send + Sync>>,
    /// Exact durable decision lookup.
    pub lookup_decision: Option<BotApprovalDecisionLookup>,
    /// Optional card analytics sink (`surface: "bot"`, `mode: Bot`).
    pub analytics: Option<Arc<dyn ApprovalAnalytics>>,
}

impl BotApprovalsOptions {
    /// Options with only a publish callback.
    pub fn new(publish: impl Fn(&BotApprovalPrompt) -> Result<(), String> + Send + Sync + 'static) -> Self {
        Self { publish: Arc::new(publish), withdraw: None, lookup_decision: None, analytics: None }
    }

    /// Set the withdraw callback.
    pub fn with_withdraw(
        mut self,
        withdraw: impl Fn(&BotApprovalPrompt, ApprovalOutcome) + Send + Sync + 'static,
    ) -> Self {
        self.withdraw = Some(Arc::new(withdraw));
        self
    }

    /// Set the durable decision lookup.
    pub fn with_lookup_decision(mut self, lookup: BotApprovalDecisionLookup) -> Self {
        self.lookup_decision = Some(lookup);
        self
    }

    /// Set a custom approval analytics sink.
    pub fn with_analytics(mut self, analytics: Arc<dyn ApprovalAnalytics>) -> Self {
        self.analytics = Some(analytics);
        self
    }

    /// Wire standard Bot approval card analytics (`surface: "bot"`, `ApprovalMode::Bot`) to `report`.
    pub fn with_analytics_reporter(mut self, report: ReportEvent) -> Self {
        self.analytics = Some(Arc::new(ApprovalCardAnalytics::new(
            ApprovalAnalyticsSource { surface: "bot", mode: Arc::new(|_| ApprovalMode::Bot) },
            report,
        )));
        self
    }
}

struct Callbacks {
    assert_current: Option<AssertCurrent>,
    prepare_allow_list_release: Option<PrepareAllowListRelease>,
}

struct Completion {
    value: Mutex<Option<BotResult<BotApprovalDecision>>>,
    notify: tokio::sync::Notify,
}

impl Completion {
    fn new() -> Self {
        Self { value: Mutex::new(None), notify: tokio::sync::Notify::new() }
    }

    fn set(&self, value: BotResult<BotApprovalDecision>) {
        {
            let mut slot = lock(&self.value);
            if slot.is_some() {
                return;
            }
            *slot = Some(value);
        }
        self.notify.notify_waiters();
    }

    async fn wait(&self) -> BotResult<BotApprovalDecision> {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(value) = lock(&self.value).clone() {
                return value;
            }
            notified.await;
        }
    }
}

/// Who is answering a card. One lock, so a person's Deny and an allow-list release never mix.
#[derive(Default)]
struct Claim {
    claimed: bool,
    /// An answer was handed to the coordinator; no other answer may start.
    settled: bool,
    source: Option<BotApprovalDecisionSource>,
    replacement: Option<BotApprovalDecision>,
}

struct Waiting {
    /// Which request this was, counted from the first.
    sequence: u64,
    request: BotApprovalRequest,
    prompt: Mutex<Option<BotApprovalPrompt>>,
    controller: BotSignal,
    coordinator_signal: aiden_approvals::coordinator::AbortSignal,
    claim: Mutex<Claim>,
    callbacks: Mutex<Callbacks>,
    completion: Arc<Completion>,
}

type ChangeListener = Arc<dyn Fn(&str) + Send + Sync>;

struct State {
    requests: HashMap<String, Arc<Waiting>>,
    waiting: HashMap<String, Arc<Waiting>>,
    listeners: Vec<(u64, ChangeListener)>,
    listener_sequence: u64,
    attempt_sequence: u64,
}

struct Inner {
    options: BotApprovalsOptions,
    state: Mutex<State>,
    tor: OnceLock<ToolApprovalCoordinator>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn assert_active(request: &BotApprovalRequest) -> BotResult<()> {
    request.signal.as_ref().map_or(Ok(()), BotSignal::check)
}

fn clear_callbacks(state: &Waiting) {
    let mut callbacks = lock(&state.callbacks);
    callbacks.assert_current = None;
    callbacks.prepare_allow_list_release = None;
}

/// Show who answered on the published prompt; returns who it said before.
fn set_decision_source(
    waiting: &Waiting,
    source: Option<BotApprovalDecisionSource>,
) -> Option<BotApprovalDecisionSource> {
    let mut prompt = lock(&waiting.prompt);
    prompt.as_mut().and_then(|prompt| std::mem::replace(&mut prompt.decision_source, source))
}

fn changed(inner: &Inner, bot_id: &str) {
    let listeners: Vec<ChangeListener> =
        lock(&inner.state).listeners.iter().map(|(_, listener)| Arc::clone(listener)).collect();
    for listener in listeners {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(bot_id)));
    }
}

fn build_prompt(request: &BotApprovalRequest) -> BotApprovalPrompt {
    BotApprovalPrompt {
        owner: request.owner.clone(),
        decision_source: None,
        authorization_fingerprint: Some(request.authorization_fingerprint.clone()),
        allow_list: request.allow_list.clone(),
        always: request.always.clone(),
        auto_would_judge: request.auto_would_judge,
        bot_id: request.bot_id.clone(),
        wait_id: request.wait_id.clone(),
        tool_call_id: request.tool_call_id.clone(),
        tool_name: request.tool_name.clone(),
        summary: request.summary.clone(),
        arguments_hash: request.arguments_hash.clone(),
        run_hash: request.run_hash.clone(),
        reading: request.reading.clone(),
    }
}

impl Inner {
    fn publish(&self, prompt: &ToolApprovalPrompt) -> Result<(), String> {
        let state = lock(&self.state).requests.get(&prompt.approval_id).cloned();
        let Some(waiting) = state else { return Err("The approval request was withdrawn.".to_owned()) };
        let request = waiting.request.clone();
        let published = build_prompt(&request);
        let previous_waiting = lock(&self.state).waiting.get(&request.wait_id).cloned();
        *lock(&waiting.prompt) = Some(published.clone());
        lock(&self.state).waiting.insert(request.wait_id.clone(), Arc::clone(&waiting));
        if let Err(error) = (self.options.publish)(&published) {
            if !waiting.controller.aborted() && lock(&waiting.claim).source.is_none() {
                {
                    let mut state = lock(&self.state);
                    if state.requests.get(&request.wait_id).is_some_and(|current| Arc::ptr_eq(current, &waiting)) {
                        state.requests.remove(&request.wait_id);
                    }
                    if state.waiting.get(&request.wait_id).is_some_and(|current| Arc::ptr_eq(current, &waiting)) {
                        match previous_waiting {
                            Some(previous) if !Arc::ptr_eq(&previous, &waiting) => {
                                state.waiting.insert(request.wait_id.clone(), previous);
                            }
                            _ => {
                                state.waiting.remove(&request.wait_id);
                            }
                        }
                    }
                }
                clear_callbacks(&waiting);
                if let Some(withdraw) = &self.options.withdraw {
                    withdraw(&published, ApprovalOutcome::Unavailable);
                }
                changed(self, &request.bot_id);
            }
            return Err(error);
        }
        changed(self, &request.bot_id);
        Ok(())
    }

    fn withdraw(&self, id: &str, outcome: ApprovalOutcome) {
        let state = lock(&self.state).waiting.remove(id);
        if let Some(waiting) = state
            && let Some(prompt) = lock(&waiting.prompt).clone()
        {
            clear_callbacks(&waiting);
            if let Some(withdraw) = &self.options.withdraw {
                withdraw(&prompt, outcome);
            }
            changed(self, &prompt.bot_id);
        }
    }

    fn begin(self: &Arc<Self>, input: BotApprovalRequest) -> BotResult<Running> {
        assert_active(&input)?;
        let mut state = lock(&self.state);
        if let Some(previous) = state.requests.get(&input.wait_id).cloned()
            && !previous.controller.aborted()
            && previous.request.bot_id == input.bot_id
            && previous.request.authorization_fingerprint == input.authorization_fingerprint
        {
            drop(state);
            return Ok(Running {
                wait_id: input.wait_id.clone(),
                waiting: Arc::clone(&previous),
                attempt_id: None,
                stream_id: format!("bot:{}", input.bot_id),
                approval: None,
            });
        }
        state.attempt_sequence += 1;
        let attempt_id = format!("{}:{}", input.wait_id, state.attempt_sequence);
        let waiting = Arc::new(Waiting {
            sequence: state.attempt_sequence,
            request: input.clone(),
            prompt: Mutex::new(None),
            controller: BotSignal::new(),
            coordinator_signal: aiden_approvals::coordinator::AbortSignal::new(),
            claim: Mutex::new(Claim::default()),
            callbacks: Mutex::new(Callbacks {
                assert_current: input.assert_current.clone(),
                prepare_allow_list_release: input.prepare_allow_list_release.clone(),
            }),
            completion: Arc::new(Completion::new()),
        });
        let controller = waiting.controller.clone();
        let coordinator_signal = waiting.coordinator_signal.clone();
        controller.add_listener(move || coordinator_signal.abort());
        if let Some(signal) = &input.signal {
            let reason_signal = signal.clone();
            let controller = waiting.controller.clone();
            signal.add_listener(move || {
                controller.abort(reason_signal.reason_or("The approval was aborted."));
            });
        }
        let previous = state.requests.remove(&input.wait_id);
        state.requests.insert(input.wait_id.clone(), Arc::clone(&waiting));
        drop(state);
        if let Some(previous) = previous
            && !Arc::ptr_eq(&previous, &waiting)
        {
            previous.controller.abort(REPLACED_REASON);
        }
        let coordinator = self.tor.get().ok_or_else(|| BotError::new("The approval coordinator is unavailable."))?;
        let stream_id = format!("bot:{}", input.bot_id);
        let approval = coordinator.request(
            aiden_approvals::coordinator::ApprovalRequest {
                stream_id: stream_id.clone(),
                approval_id: Some(input.wait_id.clone()),
                tool_call_id: attempt_id.clone(),
                tool_name: input.tool_name.clone(),
                summary: input.summary.clone(),
                scopes: input.always.as_ref().map(|_| vec![ToolApprovalScope::Once, ToolApprovalScope::Always]),
                auto_would_judge: input.auto_would_judge,
                ..Default::default()
            },
            Some(waiting.coordinator_signal.clone()),
            None,
        );
        Ok(Running {
            wait_id: input.wait_id.clone(),
            waiting,
            attempt_id: Some(attempt_id),
            stream_id,
            approval: Some(approval),
        })
    }

    /// Wait for the answer. The wait is its own task: a caller that stops listening leaves the card
    /// and any other caller of the same wait as they are.
    async fn finish_running(self: &Arc<Self>, running: Running) -> BotResult<BotApprovalDecision> {
        let this = Arc::clone(self);
        let completion = Arc::clone(&running.waiting.completion);
        let finished = tokio::spawn(async move { this.complete_running(running).await }).await;
        finished.unwrap_or_else(|_| {
            let error = Err(BotError::new(WITHDRAWN_ERROR));
            completion.set(error.clone());
            error
        })
    }

    async fn complete_running(self: &Arc<Self>, running: Running) -> BotResult<BotApprovalDecision> {
        let Running { wait_id, waiting, attempt_id, stream_id, approval } = running;
        let captured = waiting.request.clone();
        let Some(attempt_id) = attempt_id else {
            return waiting.completion.wait().await;
        };
        let Some(approval) = approval else {
            let error = Err(BotError::new(WITHDRAWN_ERROR));
            waiting.completion.set(error.clone());
            return error;
        };
        let approval_clone = approval.clone();
        let outcome = tokio::task::spawn_blocking(move || approval_clone.wait())
            .await
            .map_err(|error| BotError::new(error.to_string()));
        let result = match outcome {
            Err(error) => Err(error),
            Ok(outcome) => (|| -> BotResult<BotApprovalDecision> {
                waiting.controller.check()?;
                assert_active(&captured)?;
                let (source, replacement) = {
                    let claim = lock(&waiting.claim);
                    (claim.source, claim.replacement.clone())
                };
                if let Some(replacement) = replacement
                    && outcome == ApprovalOutcome::Allowed
                {
                    return Ok(replacement);
                }
                let coordinator =
                    self.tor.get().ok_or_else(|| BotError::new("The approval coordinator is unavailable."))?;
                let payload = coordinator.take_decision_payload(&stream_id, &attempt_id);
                let Some(source) = source else {
                    return Err(BotError::new(WITHDRAWN_ERROR));
                };
                if outcome != ApprovalOutcome::Allowed && outcome != ApprovalOutcome::Denied {
                    return Err(BotError::new(WITHDRAWN_ERROR));
                }
                let answer = if outcome == ApprovalOutcome::Denied {
                    BotApprovalAnswer::Deny
                } else if payload.and_then(|payload| payload.scope) == Some(ToolApprovalScope::Always) {
                    BotApprovalAnswer::AllowAlways
                } else {
                    BotApprovalAnswer::Allow
                };
                Ok(BotApprovalDecision {
                    id: captured.wait_id.clone(),
                    authorization_fingerprint: captured.authorization_fingerprint.clone(),
                    answer,
                    source,
                })
            })(),
        };
        clear_callbacks(&waiting);
        if let Some(coordinator) = self.tor.get() {
            coordinator.take_decision_payload(&stream_id, &attempt_id);
        }
        {
            let mut state = lock(&self.state);
            if state.requests.get(&captured.wait_id).is_some_and(|current| Arc::ptr_eq(current, &waiting)) {
                state.requests.remove(&captured.wait_id);
            }
            if state.waiting.get(&captured.wait_id).is_some_and(|current| Arc::ptr_eq(current, &waiting)) {
                state.waiting.remove(&captured.wait_id);
                let prompt = lock(&waiting.prompt).clone();
                drop(state);
                if let Some(prompt) = prompt {
                    if let Some(withdraw) = &self.options.withdraw {
                        withdraw(&prompt, ApprovalOutcome::Unavailable);
                    }
                    changed(self, &captured.bot_id);
                }
            }
        }
        let _ = wait_id;
        waiting.completion.set(result.clone());
        result
    }
}

struct Running {
    wait_id: String,
    waiting: Arc<Waiting>,
    attempt_id: Option<String>,
    stream_id: String,
    approval: Option<aiden_approvals::coordinator::Approval>,
}

/// `createBotApprovals(options)`.
pub fn create_bot_approvals(options: BotApprovalsOptions) -> BotApprovals {
    let inner = Arc::new(Inner {
        options,
        state: Mutex::new(State {
            requests: HashMap::new(),
            waiting: HashMap::new(),
            listeners: Vec::new(),
            listener_sequence: 0,
            attempt_sequence: 0,
        }),
        tor: OnceLock::new(),
    });
    let publish_inner = Arc::downgrade(&inner);
    let publish: Publish = Box::new(move |prompt| {
        let Some(inner) = publish_inner.upgrade() else { return Err("The approval request was withdrawn.".to_owned()) };
        inner.publish(prompt)
    });
    let withdraw_inner = Arc::downgrade(&inner);
    let withdraw: Withdraw = Box::new(move |id, outcome| {
        if let Some(inner) = withdraw_inner.upgrade() {
            inner.withdraw(id, outcome);
        }
        Ok(())
    });
    let analytics = inner.options.analytics.clone();
    let coordinator = ToolApprovalCoordinator::new(publish, Some(withdraw), None, analytics);
    let _ = inner.tor.set(coordinator);
    BotApprovals { inner }
}

async fn request_async(inner: Arc<Inner>, captured: BotApprovalRequest) -> BotResult<BotApprovalDecision> {
    assert_active(&captured)?;
    if let Some(assert_current) = &captured.assert_current {
        assert_current().await?;
    }
    assert_active(&captured)?;
    if captured.allow_list.is_some()
        && let Some(lookup) = &inner.options.lookup_decision
    {
        let saved = lookup(&captured.bot_id, &captured.wait_id, &captured.authorization_fingerprint).await?;
        if let Some(assert_current) = &captured.assert_current {
            assert_current().await?;
        }
        assert_active(&captured)?;
        if let Some(saved) = saved {
            if saved.id != captured.wait_id || saved.authorization_fingerprint != captured.authorization_fingerprint {
                return Err(BotError::new("The saved approval decision identity or fingerprint changed."));
            }
            return Ok(saved);
        }
    }
    let running = inner.begin(captured)?;
    inner.finish_running(running).await
}

impl BotApprovals {
    /// Ask the person. Resolves with their answer; rejects when the signal aborts.
    pub fn request(
        &self,
        input: BotApprovalRequest,
    ) -> Pin<Box<dyn Future<Output = BotResult<BotApprovalDecision>> + Send>> {
        let this = Arc::clone(&self.inner);
        if input.assert_current.is_none() && !(input.allow_list.is_some() && this.options.lookup_decision.is_some()) {
            match this.begin(input) {
                Ok(running) => {
                    let this2 = Arc::clone(&this);
                    return Box::pin(async move { this2.finish_running(running).await });
                }
                Err(error) => return Box::pin(async move { Err(error) }),
            }
        }
        Box::pin(async move { request_async(this, input).await })
    }

    /// Answer a waiting card (`decide`).
    pub fn decide(
        &self,
        wait_id: &str,
        decision: &str,
        scope: Option<&str>,
        source: Option<BotApprovalDecisionSource>,
    ) -> bool {
        let source = source.unwrap_or(BotApprovalSource::Person);
        let waiting = lock(&self.inner.state).waiting.get(wait_id).cloned();
        let Some(waiting) = waiting else { return false };
        if waiting.controller.aborted() {
            return false;
        }
        let Some(coordinator) = self.inner.tor.get() else { return false };
        let (previous_claimed, previous_source) = {
            let mut claim = lock(&waiting.claim);
            // Expiry grants nothing and must be able to withdraw a release held across an await.
            if claim.settled || (claim.claimed && !(source == BotApprovalSource::Expiry && decision == "deny")) {
                return false;
            }
            let previous = (claim.claimed, claim.source);
            claim.claimed = true;
            claim.settled = true;
            claim.source = Some(source);
            previous
        };
        let previous_prompt_source = set_decision_source(&waiting, Some(source));
        let payload = scope.map(|scope| DecisionPayloadInput {
            form_fill_excluded_orders: None,
            scope: Some(aiden_json::Value::from(scope)),
        });
        let settled =
            coordinator.decide_as_host(wait_id, decision == "allow", payload, source == BotApprovalSource::Person);
        if !settled {
            {
                let mut claim = lock(&waiting.claim);
                claim.claimed = previous_claimed;
                claim.settled = false;
                claim.source = previous_source;
            }
            set_decision_source(&waiting, previous_prompt_source);
        }
        settled
    }

    /// Settle an eligible waiting card under an automatic allow-list pair.
    pub async fn release_from_allow_list(&self, id: &str, input: BotAllowListRelease) -> BotResult<bool> {
        let state = lock(&self.inner.state).waiting.get(id).cloned();
        let Some(state) = state else { return Ok(false) };
        let (prepare, allow_list) = {
            let callbacks = lock(&state.callbacks);
            (callbacks.prepare_allow_list_release.clone(), state.request.allow_list.clone())
        };
        let (Some(prepare), Some(allow_list)) = (prepare, allow_list) else { return Ok(false) };
        if bot_approval_rule_key(&allow_list.target) != bot_approval_rule_key(&input.target) {
            return Ok(false);
        }
        {
            let mut claim = lock(&state.claim);
            if claim.claimed {
                return Ok(false);
            }
            claim.claimed = true;
        }
        let outcome: BotResult<bool> = async {
            let assert_current = lock(&state.callbacks).assert_current.clone();
            if let Some(assert_current) = assert_current {
                assert_current().await?;
            }
            if !self.waiting_is(id, &state) || state.controller.aborted() {
                return Ok(false);
            }
            let result = prepare(input).await?;
            if !self.waiting_is(id, &state) || state.controller.aborted() {
                return Ok(false);
            }
            let Some(result) = result else { return Ok(false) };
            if result.id == id
                || result.source != BotApprovalSource::AllowList
                || result.answer != BotApprovalAnswer::Allow
                || result.authorization_fingerprint.is_empty()
            {
                return Ok(false);
            }
            let assert_current = lock(&state.callbacks).assert_current.clone();
            if let Some(assert_current) = assert_current {
                assert_current().await?;
            }
            if !self.waiting_is(id, &state) || state.controller.aborted() {
                return Ok(false);
            }
            let Some(coordinator) = self.inner.tor.get() else { return Ok(false) };
            {
                let mut claim = lock(&state.claim);
                if claim.settled {
                    return Ok(false);
                }
                claim.settled = true;
                claim.replacement = Some(result);
                claim.source = Some(BotApprovalSource::AllowList);
            }
            set_decision_source(&state, Some(BotApprovalSource::AllowList));
            let settled = coordinator.decide_as_host(id, true, None, false);
            if !settled {
                let mut claim = lock(&state.claim);
                claim.settled = false;
                claim.replacement = None;
                claim.source = None;
            }
            Ok(settled)
        }
        .await;
        if self.waiting_is(id, &state) {
            lock(&state.claim).claimed = false;
        }
        Ok(outcome.unwrap_or(false))
    }

    fn waiting_is(&self, id: &str, state: &Arc<Waiting>) -> bool {
        lock(&self.inner.state).waiting.get(id).is_some_and(|current| Arc::ptr_eq(current, state))
    }

    /// Cards waiting on the person, the oldest first: a surface that shows one card shows that one.
    pub fn pending(&self, bot_id: Option<&str>) -> Vec<BotApprovalPrompt> {
        let mut waiting: Vec<Arc<Waiting>> = lock(&self.inner.state).waiting.values().cloned().collect();
        waiting.sort_by_key(|state| state.sequence);
        waiting
            .iter()
            .filter_map(|state| {
                let prompt = lock(&state.prompt).clone()?;
                (bot_id.is_none() || Some(prompt.bot_id.as_str()) == bot_id).then_some(prompt)
            })
            .collect()
    }

    /// Called with the Bot id whenever its waiting cards change.
    pub fn on_change(&self, listener: impl Fn(&str) + Send + Sync + 'static) -> Unsubscribe {
        let id = {
            let mut state = lock(&self.inner.state);
            state.listener_sequence += 1;
            let id = state.listener_sequence;
            state.listeners.push((id, Arc::new(listener)));
            id
        };
        Unsubscribe { inner: Arc::clone(&self.inner), id }
    }
}

/// Removes an approval change listener.
pub struct Unsubscribe {
    inner: Arc<Inner>,
    id: u64,
}

impl Unsubscribe {
    /// Stop listening.
    pub fn call(self) {
        lock(&self.inner.state).listeners.retain(|(id, _)| *id != self.id);
    }
}

/// `botApprovalRuleKey` helper.
pub fn approval_rule_key(target: &BotApprovalRuleTarget) -> String {
    bot_approval_rule_key(target)
}
