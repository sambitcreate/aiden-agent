//! Bot approval waits the message courier observes: the Rust port of the parts of
//! `main/services/bot-runtime/bot-approvals.ts` the courier uses.
//!
//! The courier reads pending prompts, denies them by expiry (deadline, deletion, replacement),
//! and follows `onChange` to mirror approval waits into a delivery's `waiting` list. The
//! in-memory registry here is the real approvals object for standalone callers and tests; a host
//! can replace it through the [`BotApprovals`] trait.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::sessions::BotMessageInputMetadata;
use super::shared::BotMessageCancel;

/// One input an approval wait belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalOwnerInput {
    /// The submission.
    pub submission_id: String,
    /// Its request id, when it has one.
    pub request_id: Option<String>,
    /// The Bot message input, when this input is one.
    pub bot_message: Option<BotMessageInputMetadata>,
}

/// `BotApprovalOwner`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalOwner {
    /// The run that owns the wait.
    pub run_id: String,
    /// The inputs the run serves.
    pub inputs: Vec<BotApprovalOwnerInput>,
}

impl BotApprovalOwner {
    /// Whether any input belongs to `delivery_id`.
    pub fn covers_delivery(&self, delivery_id: &str) -> bool {
        self.inputs
            .iter()
            .any(|input| input.bot_message.as_ref().is_some_and(|message| message.delivery_id == delivery_id))
    }
}

/// `BotApprovalPrompt`: the public card of a pending approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalPrompt {
    /// The Bot that needs the approval.
    pub bot_id: String,
    /// Stable wait id.
    pub wait_id: String,
    /// The tool call.
    pub tool_call_id: String,
    /// The tool name.
    pub tool_name: String,
    /// One-line summary.
    pub summary: String,
    /// The authorization fingerprint.
    pub authorization_fingerprint: Option<String>,
    /// The owning run and inputs.
    pub owner: Option<BotApprovalOwner>,
    /// How the card was decided, once decided.
    pub decision_source: Option<String>,
}

impl BotApprovalPrompt {
    /// Whether any owned input belongs to `delivery_id`.
    pub fn covers_delivery(&self, delivery_id: &str) -> bool {
        self.owner.as_ref().is_some_and(|owner| owner.covers_delivery(delivery_id))
    }
}

/// `BotApprovalAnswer` (the decision payload, without provenance).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotApprovalAnswer {
    /// Allow once.
    Allow,
    /// Deny.
    Deny,
    /// Allow always.
    AllowAlways,
}

impl BotApprovalAnswer {
    /// The TS wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
            Self::AllowAlways => "allow_always",
        }
    }
}

/// `BotApprovalDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalDecision {
    /// The wait id.
    pub id: String,
    /// The authorization fingerprint.
    pub authorization_fingerprint: String,
    /// What was decided.
    pub answer: BotApprovalAnswer,
    /// Who or what decided it (`person`, `expiry`, ...).
    pub source: String,
}

/// `BotApprovalRequest`: everything a caller supplies when it asks for an approval.
#[derive(Debug, Clone)]
pub struct BotApprovalRequest {
    /// The Bot that needs the approval.
    pub bot_id: String,
    /// Stable wait id.
    pub wait_id: String,
    /// The tool call.
    pub tool_call_id: String,
    /// The authorization fingerprint.
    pub authorization_fingerprint: String,
    /// The tool name.
    pub tool_name: String,
    /// One-line summary.
    pub summary: String,
    /// Aborted when the turn is stopped.
    pub signal: Option<BotMessageCancel>,
    /// The owning run and inputs.
    pub owner: Option<BotApprovalOwner>,
}

/// One approval change listener.
pub type BotApprovalListener = Arc<dyn Fn(&str) + Send + Sync>;
/// Removes a listener when called.
pub type BotApprovalUnsubscribe = Box<dyn FnOnce() + Send>;

/// The approval ports the courier uses.
pub trait BotApprovals: Send + Sync {
    /// Pending prompts, optionally only one Bot's.
    fn pending(&self, bot_id: Option<&str>) -> Vec<BotApprovalPrompt>;
    /// Decide a pending wait. `source` defaults to `person` in TS; pass it explicitly here.
    fn decide(&self, wait_id: &str, answer: BotApprovalAnswer, scope: Option<&str>, source: &str) -> bool;
    /// Listen for pending-prompt changes; the returned closure removes the listener.
    fn on_change(&self, listener: BotApprovalListener) -> BotApprovalUnsubscribe;
}

struct TicketState {
    decision: Option<BotApprovalDecision>,
    error: Option<String>,
}

/// The decision handle of one approval request (`Promise<BotApprovalDecision>` in TS).
#[derive(Clone)]
pub struct BotApprovalTicket {
    state: Arc<Mutex<TicketState>>,
}

impl BotApprovalTicket {
    /// The decision once decided.
    pub fn decision(&self) -> Option<BotApprovalDecision> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).decision.clone()
    }

    /// The withdrawal error, when the request was withdrawn or aborted.
    pub fn error(&self) -> Option<String> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).error.clone()
    }

    /// Whether the ticket still waits for a decision.
    pub fn is_pending(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.decision.is_none() && guard.error.is_none()
    }
}

struct WaitingEntry {
    prompt: BotApprovalPrompt,
    ticket: BotApprovalTicket,
    decision: Option<BotApprovalDecision>,
    aborted: bool,
}

struct RegistryInner {
    waiting: HashMap<String, WaitingEntry>,
    order: Vec<String>,
    listeners: HashMap<u64, BotApprovalListener>,
    next_listener: AtomicU64,
}

impl RegistryInner {
    fn listeners(&self) -> Vec<BotApprovalListener> {
        self.listeners.values().cloned().collect()
    }

    fn remove_waiting(&mut self, wait_id: &str) -> Option<WaitingEntry> {
        let entry = self.waiting.remove(wait_id)?;
        self.order.retain(|id| id != wait_id);
        Some(entry)
    }
}

fn notify_listeners(listeners: &[BotApprovalListener], bot_id: &str) {
    for listener in listeners {
        listener(bot_id);
    }
}

/// The in-memory approvals registry (`createBotApprovals` subset used by Bot messages).
#[derive(Clone)]
pub struct BotApprovalRegistry {
    inner: Arc<Mutex<RegistryInner>>,
}

impl Default for BotApprovalRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl BotApprovalRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(RegistryInner {
                waiting: HashMap::new(),
                order: Vec::new(),
                listeners: HashMap::new(),
                next_listener: AtomicU64::new(1),
            })),
        }
    }

    /// Request an approval (`request` / `requestOutcome`).
    pub fn request(&self, request: &BotApprovalRequest) -> BotApprovalTicket {
        let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if request.signal.as_ref().is_some_and(BotMessageCancel::is_cancelled) {
            let ticket = BotApprovalTicket {
                state: Arc::new(Mutex::new(TicketState {
                    decision: None,
                    error: Some("The approval was withdrawn or unavailable.".to_owned()),
                })),
            };
            return ticket;
        }
        if let Some(existing) = inner.waiting.get(&request.wait_id) {
            let same_owner = existing.prompt.bot_id == request.bot_id
                && existing.prompt.authorization_fingerprint.as_deref()
                    == Some(request.authorization_fingerprint.as_str())
                && !existing.aborted;
            if same_owner {
                return existing.ticket.clone();
            }
        }
        let mut replaced_bot: Option<String> = None;
        if let Some(previous) = inner.remove_waiting(&request.wait_id) {
            let mut state = previous.ticket.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.error = Some("The approval was replaced.".to_owned());
            drop(state);
            replaced_bot = Some(previous.prompt.bot_id.clone());
        }
        let ticket = BotApprovalTicket { state: Arc::new(Mutex::new(TicketState { decision: None, error: None })) };
        let prompt = BotApprovalPrompt {
            bot_id: request.bot_id.clone(),
            wait_id: request.wait_id.clone(),
            tool_call_id: request.tool_call_id.clone(),
            tool_name: request.tool_name.clone(),
            summary: request.summary.clone(),
            authorization_fingerprint: Some(request.authorization_fingerprint.clone()),
            owner: request.owner.clone(),
            decision_source: None,
        };
        inner.waiting.insert(
            request.wait_id.clone(),
            WaitingEntry { prompt, ticket: ticket.clone(), decision: None, aborted: false },
        );
        inner.order.push(request.wait_id.clone());
        let listeners = inner.listeners();
        drop(inner);
        if let Some(bot_id) = replaced_bot {
            notify_listeners(&listeners, &bot_id);
        }
        notify_listeners(&listeners, &request.bot_id);
        if let Some(signal) = &request.signal {
            let inner = Arc::clone(&self.inner);
            let wait_id = request.wait_id.clone();
            signal.on_cancel(move || {
                let mut guard = inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let Some(bot_id) = guard.waiting.get(&wait_id).map(|entry| {
                    let mut state = entry.ticket.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    state.error = Some("The approval was withdrawn or unavailable.".to_owned());
                    entry.prompt.bot_id.clone()
                }) else {
                    return;
                };
                if let Some(entry) = guard.waiting.get_mut(&wait_id) {
                    entry.aborted = true;
                }
                guard.remove_waiting(&wait_id);
                let listeners = guard.listeners();
                drop(guard);
                notify_listeners(&listeners, &bot_id);
            });
        }
        ticket
    }

    /// Decide a pending wait (the registry's own implementation).
    pub fn decide_wait(&self, wait_id: &str, answer: BotApprovalAnswer, scope: Option<&str>, source: &str) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = inner.waiting.get(wait_id) else { return false };
        if entry.aborted || entry.decision.is_some() {
            return false;
        }
        let resolved_answer = if answer == BotApprovalAnswer::Allow && scope == Some("always") {
            BotApprovalAnswer::AllowAlways
        } else {
            answer
        };
        let decision = BotApprovalDecision {
            id: wait_id.to_owned(),
            authorization_fingerprint: entry.prompt.authorization_fingerprint.clone().unwrap_or_default(),
            answer: resolved_answer,
            source: source.to_owned(),
        };
        let bot_id = entry.prompt.bot_id.clone();
        if let Some(ticket_state) = inner.waiting.get(wait_id) {
            let mut state = ticket_state.ticket.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.decision = Some(decision);
        }
        inner.remove_waiting(wait_id);
        let listeners = inner.listeners();
        drop(inner);
        notify_listeners(&listeners, &bot_id);
        true
    }

    /// Pending prompts, optionally only one Bot's.
    pub fn pending_prompts(&self, bot_id: Option<&str>) -> Vec<BotApprovalPrompt> {
        let inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        inner
            .order
            .iter()
            .filter_map(|id| inner.waiting.get(id))
            .filter(|entry| bot_id.is_none_or(|bot| entry.prompt.bot_id == bot))
            .map(|entry| entry.prompt.clone())
            .collect()
    }

    /// Register a change listener; the returned closure removes it.
    pub fn subscribe(&self, listener: BotApprovalListener) -> BotApprovalUnsubscribe {
        let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let id = inner.next_listener.fetch_add(1, Ordering::SeqCst);
        inner.listeners.insert(id, listener);
        let shared = Arc::clone(&self.inner);
        Box::new(move || {
            let mut guard = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.listeners.remove(&id);
        })
    }
}

impl BotApprovals for BotApprovalRegistry {
    fn pending(&self, bot_id: Option<&str>) -> Vec<BotApprovalPrompt> {
        self.pending_prompts(bot_id)
    }

    fn decide(&self, wait_id: &str, answer: BotApprovalAnswer, scope: Option<&str>, source: &str) -> bool {
        self.decide_wait(wait_id, answer, scope, source)
    }

    fn on_change(&self, listener: BotApprovalListener) -> BotApprovalUnsubscribe {
        self.subscribe(listener)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(wait_id: &str) -> BotApprovalRequest {
        BotApprovalRequest {
            bot_id: "B".to_owned(),
            wait_id: wait_id.to_owned(),
            tool_call_id: "call".to_owned(),
            authorization_fingerprint: "fp".to_owned(),
            tool_name: "change".to_owned(),
            summary: "Change".to_owned(),
            signal: None,
            owner: None,
        }
    }

    #[test]
    fn decide_resolves_the_ticket_and_clears_pending() {
        let registry = BotApprovalRegistry::new();
        let changes = Arc::new(Mutex::new(Vec::new()));
        let seen = changes.clone();
        let _remove = registry.subscribe(Arc::new(move |bot| {
            seen.lock().unwrap_or_else(|p| p.into_inner()).push(bot.to_owned());
        }));
        let ticket = registry.request(&request("one"));
        assert_eq!(registry.pending(Some("B")).len(), 1);
        assert!(registry.decide_wait("one", BotApprovalAnswer::Allow, None, "person"));
        let decision = ticket.decision().expect("decided");
        assert_eq!(decision.answer, BotApprovalAnswer::Allow);
        assert_eq!(decision.source, "person");
        assert!(registry.pending(None).is_empty());
        assert_eq!(*changes.lock().unwrap_or_else(|p| p.into_inner()), vec!["B", "B"]);
        assert!(!registry.decide_wait("one", BotApprovalAnswer::Deny, None, "expiry"));
    }

    #[test]
    fn abort_withdraws_a_pending_wait() {
        let registry = BotApprovalRegistry::new();
        let signal = BotMessageCancel::new();
        let mut req = request("one");
        req.signal = Some(signal.clone());
        let ticket = registry.request(&req);
        signal.cancel();
        assert!(ticket.error().expect("withdrawn").contains("withdrawn"));
        assert!(registry.pending(None).is_empty());
    }
}
