//! Bot hand-off cards waiting on the person (`main/services/bot-runtime/bot-handoffs.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_browser::policies::BrowserApprovalTarget;
use serde_json::Value;

use crate::contracts::{
    BOT_HANDOFF_RESULT_ENTRY_KIND, BotHandoffAnswer, BotHandoffKind, BotHandoffOutcome, BotHandoffResultDetails,
    BotHandoffRule, BotHandoffSource, BotHandoffTarget, BotPendingHandoff, HandoffOpenUrl, bot_handoff_answer_of,
    bot_handoff_takes_note,
};
use crate::durable_harness::{ASSISTANT_ENTRY_KIND, DurableConversation, DurableError, EntryRecord};
use crate::error::{BotError, BotResult, BotSignal};

/// `botHandoffs` answer outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotHandoffAnswerOutcome {
    /// The answer settled the card.
    Answered,
    /// Nothing waits under that wait id for that Bot.
    NotWaiting,
    /// The value is not a valid answer to this card.
    Invalid,
}

/// `BotHandoffRequest`.
#[derive(Clone)]
pub struct BotHandoffRequest {
    /// Bot id.
    pub bot_id: String,
    /// Wait id.
    pub wait_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Card kind.
    pub kind: BotHandoffKind,
    /// Card action.
    pub action: String,
    /// Why it needs the person.
    pub why: Option<String>,
    /// An https page.
    pub open: Option<HandoffOpenUrl>,
    /// Sign-in origin.
    pub origin: Option<String>,
    /// Where the step happens.
    pub target: Option<BotHandoffTarget>,
    /// Source.
    pub source: BotHandoffSource,
    /// Rule.
    pub rule: Option<BotHandoffRule>,
    /// Browser tab identity (host-only).
    pub browser_target: Option<BrowserApprovalTarget>,
    /// Aborted when the turn stops.
    pub signal: Option<BotSignal>,
}

impl BotHandoffRequest {
    /// The public card shape (no signal/browserTarget, no empty optional fields).
    pub fn prompt(&self) -> BotPendingHandoff {
        BotPendingHandoff {
            bot_id: self.bot_id.clone(),
            wait_id: self.wait_id.clone(),
            tool_call_id: self.tool_call_id.clone(),
            kind: self.kind,
            action: self.action.clone(),
            why: self.why.clone(),
            open: self.open.clone(),
            origin: self.origin.clone(),
            target: self.target,
            source: self.source,
            rule: self.rule.clone(),
            takes_note: None,
        }
    }
}

/// `BotRuleHandoffRequest` (a rule opened a card).
#[derive(Clone)]
pub struct BotRuleHandoffRequest {
    /// Bot id.
    pub bot_id: String,
    /// Wait id.
    pub wait_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// The tool the rule stopped.
    pub tool_name: String,
    /// Card action.
    pub action: String,
    /// Why.
    pub why: String,
    /// Rule.
    pub rule: BotHandoffRule,
    /// Open link.
    pub open: Option<HandoffOpenUrl>,
    /// Browser tab identity.
    pub browser_target: Option<BrowserApprovalTarget>,
    /// Abort signal.
    pub signal: Option<BotSignal>,
}

/// `ruleHandoffRequest`: the card a rule opens instead of running a call.
pub fn rule_handoff_request(request: BotRuleHandoffRequest, target: Option<BotHandoffTarget>) -> BotHandoffRequest {
    BotHandoffRequest {
        bot_id: request.bot_id,
        wait_id: request.wait_id,
        tool_call_id: request.tool_call_id,
        kind: BotHandoffKind::Action,
        action: request.action,
        why: Some(request.why),
        open: request.open,
        origin: None,
        target,
        source: BotHandoffSource::Rule,
        rule: Some(request.rule),
        browser_target: request.browser_target,
        signal: request.signal,
    }
}

/// Whether `entry` is the model's answer that made the call `tool_call_id`.
fn issues_call(entry: &EntryRecord, tool_call_id: &str) -> bool {
    let calls = entry.model.first().and_then(|message| message["content"].as_array()).into_iter().flatten();
    entry.kind == ASSISTANT_ENTRY_KIND
        && calls.into_iter().any(|part| part["type"] == "toolCall" && part["id"] == tool_call_id)
}

/// `recordRuleHandoffEntry`: the transcript row for a settled rule hand-off, written once per tool call.
///
/// Only rows since the answer that made the call count, so a provider that reuses a call id in every
/// turn still gets each turn's answer. Returns whether it wrote.
pub fn record_rule_handoff_entry(
    conversation: &DurableConversation,
    details: &BotHandoffResultDetails,
) -> Result<bool, DurableError> {
    let Some(tool_call_id) = details.tool_call_id.as_deref() else { return Ok(false) };
    let entries = conversation.all_entries()?;
    let made_at = entries.iter().rposition(|entry| issues_call(entry, tool_call_id)).map_or(0, |at| at + 1);
    let recorded = entries[made_at..].iter().any(|entry| {
        entry.kind == BOT_HANDOFF_RESULT_ENTRY_KIND
            && entry.data.as_ref().is_some_and(|data| data["toolCallId"] == tool_call_id)
    });
    if recorded {
        return Ok(false);
    }
    conversation.append_entry(BOT_HANDOFF_RESULT_ENTRY_KIND, Some(details.to_value()), Vec::new())?;
    Ok(true)
}

struct Completion {
    value: Mutex<Option<BotResult<BotHandoffAnswer>>>,
    notify: tokio::sync::Notify,
}

impl Completion {
    fn new() -> Self {
        Self { value: Mutex::new(None), notify: tokio::sync::Notify::new() }
    }

    fn set(&self, value: BotResult<BotHandoffAnswer>) {
        {
            let mut slot = lock(&self.value);
            if slot.is_some() {
                return;
            }
            *slot = Some(value);
        }
        self.notify.notify_waiters();
    }

    async fn wait(&self) -> BotResult<BotHandoffAnswer> {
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

struct Waiting {
    prompt: BotPendingHandoff,
    browser_target: Option<BrowserApprovalTarget>,
    completion: Arc<Completion>,
    signal: Option<BotSignal>,
    signal_listener: Mutex<Option<u64>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn each<T>(listeners: &[T], call: impl Fn(&T)) {
    for listener in listeners {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call(listener)));
    }
}

type ChangeListener = Arc<dyn Fn(&str) + Send + Sync>;
type SettledListener = Arc<dyn Fn(&BotPendingHandoff, Option<&BotHandoffAnswer>) + Send + Sync>;

struct State {
    waiting: Vec<(String, Arc<Waiting>)>,
    change_listeners: Vec<ChangeListener>,
    settled_listeners: Vec<SettledListener>,
}

/// `BotHandoffs`.
#[derive(Clone)]
pub struct BotHandoffs {
    state: Arc<Mutex<State>>,
}

impl Default for BotHandoffs {
    fn default() -> Self {
        Self::new()
    }
}

/// `createBotHandoffs()`.
pub fn create_bot_handoffs() -> BotHandoffs {
    BotHandoffs::new()
}

impl BotHandoffs {
    /// A fresh registry.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                waiting: Vec::new(),
                change_listeners: Vec::new(),
                settled_listeners: Vec::new(),
            })),
        }
    }

    /// Show the card. Resolves with the answer; rejects with the abort reason when `signal`
    /// aborts.
    pub fn request(
        &self,
        request: BotHandoffRequest,
    ) -> Pin<Box<dyn Future<Output = BotResult<BotHandoffAnswer>> + Send>> {
        if let Some(signal) = &request.signal
            && signal.aborted()
        {
            let reason = signal.reason_or("The hand-off was withdrawn.");
            return Box::pin(async move { Err(BotError::Aborted(reason)) });
        }
        let prompt = request.prompt();
        // Withdraw a stale invocation of the same wait id before asking again.
        let stale = {
            let state = lock(&self.state);
            state.waiting.iter().find(|(id, _)| *id == request.wait_id).map(|(_, entry)| Arc::clone(entry))
        };
        if let Some(stale) = stale {
            self.settle_waiting(&stale, None, Some("The hand-off was asked again."));
        }
        let completion = Arc::new(Completion::new());
        let waiting = Arc::new(Waiting {
            prompt: prompt.clone(),
            browser_target: request.browser_target.clone(),
            completion: Arc::clone(&completion),
            signal: request.signal.clone(),
            signal_listener: Mutex::new(None),
        });
        {
            let mut state = lock(&self.state);
            state.waiting.push((request.wait_id.clone(), Arc::clone(&waiting)));
        }
        if let Some(signal) = &request.signal {
            let target = Arc::clone(&waiting);
            let reason_signal = signal.clone();
            let this = self.clone();
            let listener = signal.add_listener(move || {
                let reason = reason_signal.reason_or("The hand-off was withdrawn.");
                this.settle_waiting(&target, None, Some(&reason));
            });
            *lock(&waiting.signal_listener) = Some(listener);
        }
        let change_listeners = lock(&self.state).change_listeners.clone();
        each(&change_listeners, |listener| listener(&prompt.bot_id));
        Box::pin(async move { completion.wait().await })
    }

    /// Whether this call settled it: the first answer or withdrawal wins.
    fn settle_waiting(&self, waiting: &Arc<Waiting>, answer: Option<BotHandoffAnswer>, reason: Option<&str>) -> bool {
        {
            let mut state = lock(&self.state);
            let Some(index) = state.waiting.iter().position(|(_, entry)| Arc::ptr_eq(entry, waiting)) else {
                return false;
            };
            state.waiting.remove(index);
        }
        if let (Some(signal), Some(listener)) = (&waiting.signal, lock(&waiting.signal_listener).take()) {
            signal.remove_listener(listener);
        }
        let (change_listeners, settled_listeners) = {
            let state = lock(&self.state);
            (state.change_listeners.clone(), state.settled_listeners.clone())
        };
        each(&change_listeners, |listener| listener(&waiting.prompt.bot_id));
        each(&settled_listeners, |listener| listener(&waiting.prompt, answer.as_ref()));
        match answer {
            Some(answer) => waiting.completion.set(Ok(answer)),
            None => waiting
                .completion
                .set(Err(BotError::Aborted(reason.unwrap_or("The hand-off was withdrawn.").to_owned()))),
        }
        true
    }

    /// Settle the card `wait_id` of `bot_id`; the first valid answer wins.
    pub fn answer(&self, bot_id: &str, wait_id: &str, value: &Value) -> BotHandoffAnswerOutcome {
        let entry = {
            let state = lock(&self.state);
            state.waiting.iter().find(|(id, _)| id == wait_id).map(|(_, entry)| Arc::clone(entry))
        };
        let Some(entry) = entry else { return BotHandoffAnswerOutcome::NotWaiting };
        if entry.prompt.bot_id != bot_id {
            return BotHandoffAnswerOutcome::NotWaiting;
        }
        let Some(answer) = bot_handoff_answer_of(value) else {
            return BotHandoffAnswerOutcome::Invalid;
        };
        if answer.note.is_some() && !bot_handoff_takes_note(&entry.prompt) {
            return BotHandoffAnswerOutcome::Invalid;
        }
        if self.settle_waiting(&entry, Some(answer), None) {
            BotHandoffAnswerOutcome::Answered
        } else {
            BotHandoffAnswerOutcome::NotWaiting
        }
    }

    /// Cards waiting on the person, oldest first.
    pub fn pending(&self, bot_id: Option<&str>) -> Vec<BotPendingHandoff> {
        lock(&self.state)
            .waiting
            .iter()
            .filter(|(_, entry)| bot_id.is_none_or(|id| entry.prompt.bot_id == id))
            .map(|(_, entry)| entry.prompt.clone())
            .collect()
    }

    /// The host-only browser target of a waiting card.
    pub fn browser_target(&self, bot_id: &str, wait_id: &str) -> Option<BrowserApprovalTarget> {
        let state = lock(&self.state);
        let (_, entry) = state.waiting.iter().find(|(id, _)| id == wait_id)?;
        (entry.prompt.bot_id == bot_id).then(|| entry.browser_target.clone()).flatten()
    }

    /// One waiting card's prompt.
    pub fn get(&self, bot_id: &str, wait_id: &str) -> Option<BotPendingHandoff> {
        let state = lock(&self.state);
        let (_, entry) = state.waiting.iter().find(|(id, _)| id == wait_id)?;
        (entry.prompt.bot_id == bot_id).then(|| entry.prompt.clone())
    }

    /// Called with the Bot id whenever its waiting cards change.
    pub fn on_change(&self, listener: impl Fn(&str) + Send + Sync + 'static) -> HandoffUnsubscribe {
        let listener: ChangeListener = Arc::new(listener);
        lock(&self.state).change_listeners.push(Arc::clone(&listener));
        HandoffUnsubscribe { handoffs: self.clone(), kind: UnsubscribeKind::Change(listener) }
    }

    /// Called once per settled card: with the answer, or `None` when withdrawn.
    pub fn on_settled(
        &self,
        listener: impl Fn(&BotPendingHandoff, Option<&BotHandoffAnswer>) + Send + Sync + 'static,
    ) -> HandoffUnsubscribe {
        let listener: SettledListener = Arc::new(listener);
        lock(&self.state).settled_listeners.push(Arc::clone(&listener));
        HandoffUnsubscribe { handoffs: self.clone(), kind: UnsubscribeKind::Settled(listener) }
    }

    /// Lets go of every listener. Some hold these hand-offs in turn, so a closing host calls it.
    pub fn close(&self) {
        let listeners = {
            let mut state = lock(&self.state);
            (std::mem::take(&mut state.change_listeners), std::mem::take(&mut state.settled_listeners))
        };
        drop(listeners);
    }
}

enum UnsubscribeKind {
    Change(ChangeListener),
    Settled(SettledListener),
}

/// Removes a hand-off listener.
pub struct HandoffUnsubscribe {
    handoffs: BotHandoffs,
    kind: UnsubscribeKind,
}

impl HandoffUnsubscribe {
    /// Stop listening.
    pub fn call(self) {
        let mut state = lock(&self.handoffs.state);
        match self.kind {
            UnsubscribeKind::Change(gone) => state.change_listeners.retain(|listener| !Arc::ptr_eq(listener, &gone)),
            UnsubscribeKind::Settled(gone) => state.settled_listeners.retain(|listener| !Arc::ptr_eq(listener, &gone)),
        }
    }
}

/// Convert an outcome to the public `BotHandoffAnswerOutcome` from its wire name (helper).
pub fn outcome_label(outcome: BotHandoffOutcome) -> &'static str {
    outcome.as_str()
}

/// `BotHandoffAnswerOutcome` as the wire string.
pub fn answer_outcome_str(outcome: BotHandoffAnswerOutcome) -> &'static str {
    match outcome {
        BotHandoffAnswerOutcome::Answered => "answered",
        BotHandoffAnswerOutcome::NotWaiting => "not_waiting",
        BotHandoffAnswerOutcome::Invalid => "invalid",
    }
}
