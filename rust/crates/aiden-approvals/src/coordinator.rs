//! Ports main/services/tool-approval.ts
//!
//! Owns approval prompts and their abort listeners. A decision is one-shot; every settlement path
//! removes both the pending entry and the signal listener.
//!
//! The TS coordinator hands back promises. Here a request hands back an [`Approval`]: a one-shot
//! cell that settles synchronously when the decision, abort or cancellation happens, and that a
//! caller can poll ([`Approval::outcome`]) or block on ([`Approval::wait`]). Callbacks (publish,
//! withdraw, the short-circuit observer and settle continuations) always run with no coordinator
//! lock held, so they may re-enter the coordinator exactly as the TS callbacks may.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};

use aiden_json::Value;
use aiden_shared::tool_approval_scope::{ToolApprovalScope, parse_tool_approval_scope};
use indexmap::IndexMap;
use sha2::{Digest, Sha256};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

// ---------------------------------------------------------------------------------------------
// canonical JSON and effects

/// A value canonical JSON cannot hold (`throw new Error("not JSON")`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotJson;

/// `canonicalJson`: JSON with object keys sorted (by UTF-16 code units, as JS `<` compares), so
/// equal values read the same. A non-finite number is not JSON.
pub fn canonical_json(value: &Value) -> Result<String, NotJson> {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => Ok(aiden_json::to_string(value)),
        Value::Number(n) => {
            if n.is_finite() {
                Ok(aiden_json::to_string(value))
            } else {
                Err(NotJson)
            }
        }
        Value::Array(items) => {
            let parts = items.iter().map(canonical_json).collect::<Result<Vec<_>, _>>()?;
            Ok(format!("[{}]", parts.join(",")))
        }
        Value::Object(object) => {
            let mut entries: Vec<(&String, &Value)> = object.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            let parts = entries
                .into_iter()
                .map(|(key, child)| {
                    Ok(format!("{}:{}", aiden_json::to_string(&Value::from(key.as_str())), canonical_json(child)?))
                })
                .collect::<Result<Vec<_>, NotJson>>()?;
            Ok(format!("{{{}}}", parts.join(",")))
        }
    }
}

/// `toolCallApprovalEffect`: SHA-256 hex of `canonicalJson({ toolName, args, target })`, or
/// `None` when a value is not JSON. `None` args or target read as `null`.
pub fn tool_call_approval_effect(tool_name: &str, args: Option<&Value>, target: Option<&Value>) -> Option<String> {
    let mut object = aiden_json::Object::new();
    object.insert("toolName", Value::from(tool_name));
    object.insert("args", args.cloned().unwrap_or(Value::Null));
    object.insert("target", target.cloned().unwrap_or(Value::Null));
    let text = canonical_json(&Value::Object(object)).ok()?;
    Some(Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect())
}

// ---------------------------------------------------------------------------------------------
// Signals and outcomes

/// `ToolApprovalOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    /// The person allowed it.
    Allowed,
    /// The person denied it.
    Denied,
    /// Aborted, replaced, cancelled or shut down.
    Cancelled,
    /// The renderer detached.
    Detached,
    /// The card could not be presented.
    Unavailable,
}

impl ApprovalOutcome {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::Cancelled => "cancelled",
            Self::Detached => "detached",
            Self::Unavailable => "unavailable",
        }
    }
}

/// `toolApprovalBlockReason`: what the model is told for a call that was not allowed.
pub fn tool_approval_block_reason(outcome: ApprovalOutcome, attended_schedule_approval: bool) -> &'static str {
    if attended_schedule_approval && outcome == ApprovalOutcome::Denied {
        return "The user declined this automation. Do not retry it. Reply briefly, \"Okay—what else should we do?\" and wait for their direction.";
    }
    match outcome {
        ApprovalOutcome::Denied => "The user denied this action.",
        ApprovalOutcome::Detached => {
            "Approval is unavailable while this response continues in the background. Return to the chat and retry the action."
        }
        ApprovalOutcome::Unavailable => {
            "Aiden could not present the approval request. Return to the chat and retry the action."
        }
        ApprovalOutcome::Cancelled | ApprovalOutcome::Allowed => "The action was cancelled before approval.",
    }
}

type Listener = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct SignalInner {
    aborted: AtomicBool,
    next: AtomicU64,
    listeners: Mutex<Vec<(u64, Listener)>>,
}

/// An `AbortController` and its signal in one: clone it to share.
#[derive(Clone, Default)]
pub struct AbortSignal(Arc<SignalInner>);

impl AbortSignal {
    /// A fresh, live signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// `controller.abort()`: mark aborted and run each listener once.
    pub fn abort(&self) {
        if self.0.aborted.swap(true, Ordering::SeqCst) {
            return;
        }
        let listeners: Vec<Listener> =
            std::mem::take(&mut *lock(&self.0.listeners)).into_iter().map(|(_, l)| l).collect();
        for listener in listeners {
            listener();
        }
    }

    /// `signal.aborted`.
    pub fn aborted(&self) -> bool {
        self.0.aborted.load(Ordering::SeqCst)
    }

    /// `addEventListener("abort", listener, { once: true })`.
    pub fn add_listener(&self, listener: impl Fn() + Send + Sync + 'static) -> u64 {
        let id = self.0.next.fetch_add(1, Ordering::SeqCst);
        lock(&self.0.listeners).push((id, Arc::new(listener)));
        id
    }

    /// `removeEventListener("abort", listener)`.
    pub fn remove_listener(&self, id: u64) {
        lock(&self.0.listeners).retain(|(entry, _)| *entry != id);
    }

    /// Abort listeners still registered (tests check every path removes its own).
    pub fn listener_count(&self) -> usize {
        lock(&self.0.listeners).len()
    }
}

type Continuation = Box<dyn FnOnce(ApprovalOutcome) + Send>;

#[derive(Default)]
struct Cell {
    value: Mutex<Option<ApprovalOutcome>>,
    ready: Condvar,
    continuations: Mutex<Vec<Continuation>>,
}

impl Cell {
    fn settled(outcome: ApprovalOutcome) -> Arc<Self> {
        let cell = Arc::new(Self::default());
        *lock(&cell.value) = Some(outcome);
        cell
    }

    fn settle(&self, outcome: ApprovalOutcome) {
        {
            let mut value = lock(&self.value);
            if value.is_some() {
                return;
            }
            *value = Some(outcome);
        }
        self.ready.notify_all();
        let continuations = std::mem::take(&mut *lock(&self.continuations));
        for continuation in continuations {
            continuation(outcome);
        }
    }

    fn on_settle(&self, continuation: Continuation) {
        let settled = {
            let value = lock(&self.value);
            if value.is_none() {
                lock(&self.continuations).push(continuation);
                return;
            }
            *value
        };
        if let Some(outcome) = settled {
            continuation(outcome);
        }
    }

    fn get(&self) -> Option<ApprovalOutcome> {
        *lock(&self.value)
    }
}

/// One request's eventual outcome (the TS promise).
#[derive(Clone)]
pub struct Approval(Arc<Cell>);

impl Approval {
    /// The outcome, once settled.
    pub fn outcome(&self) -> Option<ApprovalOutcome> {
        self.0.get()
    }

    /// Block until settled.
    pub fn wait(&self) -> ApprovalOutcome {
        let mut value = lock(&self.0.value);
        loop {
            if let Some(outcome) = *value {
                return outcome;
            }
            value = self.0.ready.wait(value).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Prompts

/// `ToolApprovalPrompt`: what the approval surface shows.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolApprovalPrompt {
    /// The generation.
    pub stream_id: String,
    /// The card's id.
    pub approval_id: String,
    /// The tool call it gates.
    pub tool_call_id: String,
    /// The tool.
    pub tool_name: String,
    /// One-line summary.
    pub summary: String,
    /// Structured details.
    pub details: Option<Value>,
    /// The exact command or file change (owning desktop window only).
    pub preview: Option<Value>,
    /// The plain-words reading of a command.
    pub reading: Option<Value>,
    /// Scopes the card may offer; absent means once only.
    pub scopes: Option<Vec<ToolApprovalScope>>,
    /// In Ask, Auto would hand this call to the judge.
    pub auto_would_judge: bool,
}

impl ToolApprovalPrompt {
    /// The prompt as the JSON the renderer receives.
    pub fn to_value(&self) -> Value {
        let mut out = aiden_json::Object::new();
        out.insert("streamId", Value::from(self.stream_id.as_str()));
        out.insert("approvalId", Value::from(self.approval_id.as_str()));
        out.insert("toolCallId", Value::from(self.tool_call_id.as_str()));
        out.insert("toolName", Value::from(self.tool_name.as_str()));
        out.insert("summary", Value::from(self.summary.as_str()));
        for (key, value) in [("details", &self.details), ("preview", &self.preview), ("reading", &self.reading)] {
            if let Some(value) = value {
                out.insert(key, value.clone());
            }
        }
        if let Some(scopes) = &self.scopes {
            out.insert("scopes", Value::Array(scopes.iter().map(|s| Value::from(s.as_str())).collect()));
        }
        if self.auto_would_judge {
            out.insert("autoWouldJudge", Value::Bool(true));
        }
        Value::Object(out)
    }
}

/// `request(...)`'s argument: a prompt without its id (or with a caller's), plus the effect.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ApprovalRequest {
    /// The generation.
    pub stream_id: String,
    /// A caller-supplied id (Bot waits); `None` mints `a-<uuid>`.
    pub approval_id: Option<String>,
    /// The tool call.
    pub tool_call_id: String,
    /// The tool.
    pub tool_name: String,
    /// One-line summary.
    pub summary: String,
    /// Structured details.
    pub details: Option<Value>,
    /// Exact preview.
    pub preview: Option<Value>,
    /// Plain-words reading.
    pub reading: Option<Value>,
    /// Offered scopes.
    pub scopes: Option<Vec<ToolApprovalScope>>,
    /// Auto would judge.
    pub auto_would_judge: bool,
    /// `toolCallApprovalEffect` of the call, when the caller can name it exactly.
    pub effect: Option<String>,
}

impl ApprovalRequest {
    fn prompt(&self, approval_id: &str) -> ToolApprovalPrompt {
        ToolApprovalPrompt {
            stream_id: self.stream_id.clone(),
            approval_id: approval_id.to_owned(),
            tool_call_id: self.tool_call_id.clone(),
            tool_name: self.tool_name.clone(),
            summary: self.summary.clone(),
            details: self.details.clone(),
            preview: self.preview.clone(),
            reading: self.reading.clone(),
            scopes: self.scopes.clone(),
            auto_would_judge: self.auto_would_judge,
        }
    }

    /// `approvalEffectKey`: the card two calls may share and a denial is remembered by.
    fn effect_key(&self) -> Option<String> {
        let effect = self.effect.as_ref()?;
        let or_null = |value: &Option<Value>| value.clone().unwrap_or(Value::Null);
        let scopes = self
            .scopes
            .as_ref()
            .map_or(Value::Null, |scopes| Value::Array(scopes.iter().map(|s| Value::from(s.as_str())).collect()));
        Some(aiden_json::to_string(&Value::Array(vec![
            Value::from(effect.as_str()),
            Value::from(self.tool_name.as_str()),
            Value::from(self.summary.as_str()),
            or_null(&self.details),
            or_null(&self.preview),
            or_null(&self.reading),
            scopes,
        ])))
    }
}

/// A decision's optional payload as the surface sent it (`ToolApprovalDecisionPayload`), with
/// the scope still unparsed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DecisionPayloadInput {
    /// Form Fill orders the user deselected.
    pub form_fill_excluded_orders: Option<Vec<f64>>,
    /// The requested scope, any JSON value.
    pub scope: Option<Value>,
}

/// The payload the tool caller consumes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DecisionPayload {
    /// Form Fill orders the user deselected.
    pub form_fill_excluded_orders: Option<Vec<f64>>,
    /// How far the allow reaches, when broader than once and offered.
    pub scope: Option<ToolApprovalScope>,
}

/// `ApprovalAnalytics`: counts cards shown and the person's answers (enums only).
pub trait ApprovalAnalytics: Send + Sync {
    /// A card was shown.
    fn shown(&self, prompt: &ToolApprovalPrompt);
    /// The person answered.
    fn answered(&self, approval_id: &str, allowed: bool, scope: Option<ToolApprovalScope>);
    /// The card settled.
    fn forget(&self, approval_id: &str);
}

/// The publish callback: an `Err` is a publication failure.
pub type Publish = Box<dyn Fn(&ToolApprovalPrompt) -> Result<(), String> + Send + Sync>;
/// The withdraw callback.
pub type Withdraw = Box<dyn Fn(&str, ApprovalOutcome) -> Result<(), String> + Send + Sync>;
/// The short-circuit observer.
pub type ShortCircuited = Box<dyn Fn(&ToolApprovalPrompt) -> Result<(), String> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Admitted,
    Publishing,
    Published,
    Settled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Closed {
    Cancelled,
    Detached,
}

impl Closed {
    fn outcome(self) -> ApprovalOutcome {
        match self {
            Self::Cancelled => ApprovalOutcome::Cancelled,
            Self::Detached => ApprovalOutcome::Detached,
        }
    }
}

struct Entry {
    approval_id: String,
    stream_id: String,
    tool_call_id: String,
    owner_document_id: Mutex<Option<String>>,
    prompt: ToolApprovalPrompt,
    scopes: Vec<ToolApprovalScope>,
    followers: Mutex<Vec<String>>,
    effect: Option<String>,
    phase: Mutex<Phase>,
    settled_while_publishing: Mutex<Option<ApprovalOutcome>>,
    signal: Option<AbortSignal>,
    abort_listener: Mutex<Option<u64>>,
    cell: Arc<Cell>,
}

struct Publication {
    replaced: AtomicBool,
}

struct Shared {
    entry: Arc<Entry>,
    cell: Arc<Cell>,
}

#[derive(Default)]
struct State {
    publications: HashMap<String, Arc<Publication>>,
    pending: IndexMap<String, Arc<Entry>>,
    closed_streams: HashMap<String, Closed>,
    decision_payloads: IndexMap<String, DecisionPayload>,
    shared: HashMap<String, HashMap<String, Shared>>,
    denied: HashMap<String, HashSet<String>>,
    stopped: bool,
}

struct Inner {
    publish: Publish,
    withdraw: Option<Withdraw>,
    on_short_circuited: Option<ShortCircuited>,
    analytics: Option<Arc<dyn ApprovalAnalytics>>,
    state: Mutex<State>,
}

fn payload_key(stream_id: &str, tool_call_id: &str) -> String {
    format!("{stream_id}\u{0000}{tool_call_id}")
}

/// `ToolApprovalCoordinator`.
#[derive(Clone)]
pub struct ToolApprovalCoordinator {
    inner: Arc<Inner>,
}

impl ToolApprovalCoordinator {
    /// `new ToolApprovalCoordinator(publish, withdraw, onShortCircuited, analytics)`.
    pub fn new(
        publish: Publish,
        withdraw: Option<Withdraw>,
        on_short_circuited: Option<ShortCircuited>,
        analytics: Option<Arc<dyn ApprovalAnalytics>>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                publish,
                withdraw,
                on_short_circuited,
                analytics,
                state: Mutex::new(State::default()),
            }),
        }
    }

    /// Ask for an approval. See the TS doc: a caller-supplied id withdraws any still-pending ask
    /// with that id; with an effect and no id, an identical pending card is shared and a denied
    /// action is not asked again in the stream.
    pub fn request(
        &self,
        request: ApprovalRequest,
        signal: Option<AbortSignal>,
        owner_document_id: Option<String>,
    ) -> Approval {
        Inner::request(&self.inner, request, signal, owner_document_id)
    }

    /// Answer a card from the renderer document that owns it.
    pub fn decide(
        &self,
        approval_id: &str,
        allowed: bool,
        owner_document_id: Option<&str>,
        payload: Option<DecisionPayloadInput>,
    ) -> bool {
        let entry = lock(&self.inner.state).pending.get(approval_id).cloned();
        let Some(entry) = entry else { return false };
        if lock(&entry.owner_document_id).as_deref() != owner_document_id {
            return false;
        }
        self.inner.settle_decision(&entry, allowed, payload, true)
    }

    /// Host-authority decision: skips the owner check but keeps one-shot settlement.
    pub fn decide_as_host(
        &self,
        approval_id: &str,
        allowed: bool,
        payload: Option<DecisionPayloadInput>,
        by_person: bool,
    ) -> bool {
        let entry = lock(&self.inner.state).pending.get(approval_id).cloned();
        let Some(entry) = entry else { return false };
        self.inner.settle_decision(&entry, allowed, payload, by_person)
    }

    /// Consume the decision payload recorded for a settled tool call, if any.
    pub fn take_decision_payload(&self, stream_id: &str, tool_call_id: &str) -> Option<DecisionPayload> {
        lock(&self.inner.state).decision_payloads.shift_remove(&payload_key(stream_id, tool_call_id))
    }

    /// Close a stream's admission and settle its pending prompts.
    pub fn cancel_stream(&self, stream_id: &str) {
        self.inner.close_stream(stream_id, Closed::Cancelled);
    }

    /// A detached renderer cannot attend pending or future approval prompts.
    pub fn detach_stream(&self, stream_id: &str) {
        self.inner.close_stream(stream_id, Closed::Detached);
    }

    /// Move a stream's pending prompts to another renderer document.
    pub fn rebind_stream_owner(
        &self,
        stream_id: &str,
        from_document_id: &str,
        to_document_id: &str,
    ) -> Vec<ToolApprovalPrompt> {
        let state = lock(&self.inner.state);
        if state.stopped || state.closed_streams.contains_key(stream_id) {
            return Vec::new();
        }
        let mut rebound = Vec::new();
        for entry in state.pending.values() {
            let mut owner = lock(&entry.owner_document_id);
            if entry.stream_id != stream_id || owner.as_deref() != Some(from_document_id) {
                continue;
            }
            *owner = Some(to_document_id.to_owned());
            rebound.push(entry.prompt.clone());
        }
        rebound
    }

    /// Release bounded per-stream state after the owning generation settles.
    pub fn release_stream(&self, stream_id: &str) {
        self.inner.close_stream(stream_id, Closed::Cancelled);
        let mut state = lock(&self.inner.state);
        state.closed_streams.remove(stream_id);
        state.denied.remove(stream_id);
    }

    /// Settle everything and refuse every later request.
    pub fn shutdown(&self) {
        let entries: Vec<Arc<Entry>> = {
            let mut state = lock(&self.inner.state);
            state.stopped = true;
            state.pending.values().cloned().collect()
        };
        for entry in entries {
            self.inner.finish(&entry, ApprovalOutcome::Cancelled);
        }
        let mut state = lock(&self.inner.state);
        state.closed_streams.clear();
        state.denied.clear();
    }

    /// Prompts still waiting.
    pub fn pending_count(&self) -> usize {
        lock(&self.inner.state).pending.len()
    }
}

impl Inner {
    fn short_circuited(&self, prompt: &ToolApprovalPrompt) {
        if let Some(observer) = &self.on_short_circuited {
            // Advisory bookkeeping; the request still settles.
            observer(prompt).ok();
        }
    }

    fn request(
        this: &Arc<Self>,
        request: ApprovalRequest,
        signal: Option<AbortSignal>,
        owner_document_id: Option<String>,
    ) -> Approval {
        if lock(&this.state).stopped || signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Approval(Cell::settled(ApprovalOutcome::Cancelled));
        }
        let approval_id = request
            .approval_id
            .clone()
            .unwrap_or_else(|| format!("a-{}", aiden_core::IdSource::uuid(&aiden_core::RandomIds)));
        let closed = lock(&this.state).closed_streams.get(&request.stream_id).copied();
        if let Some(closed) = closed {
            if closed == Closed::Detached {
                this.short_circuited(&request.prompt(&approval_id));
            }
            return Approval(Cell::settled(closed.outcome()));
        }
        let effect = if request.approval_id.is_none() { request.effect_key() } else { None };
        if let Some(effect) = &effect {
            let leader = {
                let state = lock(&this.state);
                if state.denied.get(&request.stream_id).is_some_and(|denied| denied.contains(effect)) {
                    return Approval(Cell::settled(ApprovalOutcome::Denied));
                }
                state
                    .shared
                    .get(&request.stream_id)
                    .and_then(|shared| shared.get(effect))
                    .map(|shared| (Arc::clone(&shared.entry), Arc::clone(&shared.cell)))
            };
            if let Some((entry, cell)) = leader {
                return Self::follow(this, entry, cell, request, signal, owner_document_id);
            }
        }
        let previous = lock(&this.state).pending.get(&approval_id).cloned();
        if let Some(previous) = previous {
            this.finish(&previous, ApprovalOutcome::Cancelled);
        }
        Self::ask(this, &request, approval_id, signal, owner_document_id, effect)
    }

    /// Wait on an identical card already pending in this run.
    fn follow(
        this: &Arc<Self>,
        leader: Arc<Entry>,
        leader_cell: Arc<Cell>,
        request: ApprovalRequest,
        signal: Option<AbortSignal>,
        owner_document_id: Option<String>,
    ) -> Approval {
        lock(&leader.followers).push(request.tool_call_id.clone());
        let mine = Arc::new(Cell::default());
        let listener = signal.as_ref().map(|signal| {
            let (weak, mine, leader, stream, call) = (
                Arc::downgrade(this),
                Arc::clone(&mine),
                Arc::clone(&leader),
                request.stream_id.clone(),
                request.tool_call_id.clone(),
            );
            signal.add_listener(move || {
                if mine.get().is_some() {
                    return;
                }
                lock(&leader.followers).retain(|id| *id != call);
                if let Some(inner) = weak.upgrade() {
                    lock(&inner.state).decision_payloads.shift_remove(&payload_key(&stream, &call));
                }
                mine.settle(ApprovalOutcome::Cancelled);
            })
        });
        let weak: Weak<Self> = Arc::downgrade(this);
        let next = Arc::clone(&mine);
        let leader_owner = lock(&leader.owner_document_id).clone();
        leader_cell.on_settle(Box::new(move |outcome| {
            if let (Some(signal), Some(id)) = (&signal, listener) {
                signal.remove_listener(id);
            }
            if next.get().is_some() {
                return;
            }
            let Some(inner) = weak.upgrade() else {
                next.settle(outcome);
                return;
            };
            let retry =
                outcome == ApprovalOutcome::Cancelled && !signal.as_ref().is_some_and(AbortSignal::aborted) && {
                    let state = lock(&inner.state);
                    !state.stopped && !state.closed_streams.contains_key(&request.stream_id)
                };
            if retry {
                // The shared card went away for its own call only: this call still waits.
                let again = Self::request(&inner, request, signal, leader_owner.or(owner_document_id));
                let forward = Arc::clone(&next);
                again.0.on_settle(Box::new(move |outcome| forward.settle(outcome)));
            } else {
                next.settle(outcome);
            }
        }));
        Approval(mine)
    }

    fn ask(
        this: &Arc<Self>,
        request: &ApprovalRequest,
        approval_id: String,
        signal: Option<AbortSignal>,
        owner_document_id: Option<String>,
        effect: Option<String>,
    ) -> Approval {
        let prompt = request.prompt(&approval_id);
        let entry = Arc::new(Entry {
            approval_id: approval_id.clone(),
            stream_id: request.stream_id.clone(),
            tool_call_id: request.tool_call_id.clone(),
            owner_document_id: Mutex::new(owner_document_id),
            prompt: prompt.clone(),
            scopes: request.scopes.clone().unwrap_or_else(|| vec![ToolApprovalScope::Once]),
            followers: Mutex::new(Vec::new()),
            effect: effect.clone(),
            phase: Mutex::new(Phase::Admitted),
            settled_while_publishing: Mutex::new(None),
            signal: signal.clone(),
            abort_listener: Mutex::new(None),
            cell: Arc::new(Cell::default()),
        });
        let approval = Approval(Arc::clone(&entry.cell));
        lock(&this.state).pending.insert(approval_id.clone(), Arc::clone(&entry));
        if let Some(signal) = &signal {
            let (weak, target) = (Arc::downgrade(this), Arc::clone(&entry));
            let id = signal.add_listener(move || {
                if let Some(inner) = weak.upgrade() {
                    inner.finish(&target, ApprovalOutcome::Cancelled);
                }
            });
            *lock(&entry.abort_listener) = Some(id);
        }
        let (stopped, closed) = {
            let state = lock(&this.state);
            (state.stopped, state.closed_streams.get(&request.stream_id).copied())
        };
        if stopped || signal.as_ref().is_some_and(AbortSignal::aborted) {
            this.finish(&entry, ApprovalOutcome::Cancelled);
            return approval;
        }
        if let Some(closed) = closed {
            if closed == Closed::Detached {
                this.short_circuited(&prompt);
            }
            this.finish(&entry, closed.outcome());
            return approval;
        }
        *lock(&entry.phase) = Phase::Publishing;
        let publication = Arc::new(Publication { replaced: AtomicBool::new(false) });
        let enclosing = lock(&this.state).publications.insert(approval_id.clone(), Arc::clone(&publication));
        let published = (this.publish)(&prompt);
        {
            let mut state = lock(&this.state);
            match &enclosing {
                Some(enclosing) => {
                    state.publications.insert(approval_id.clone(), Arc::clone(enclosing));
                }
                None => {
                    state.publications.remove(&approval_id);
                }
            }
        }
        let settled_while_publishing = *lock(&entry.settled_while_publishing);
        if published.is_err() && settled_while_publishing.is_none() {
            // Nothing settled it, so treat it as never shown: no withdrawal.
            *lock(&entry.phase) = Phase::Admitted;
            this.finish(&entry, ApprovalOutcome::Unavailable);
            return approval;
        }
        // Reaching here means this prompt was shown, so it owns the id from now on.
        if let Some(enclosing) = &enclosing {
            enclosing.replaced.store(true, Ordering::SeqCst);
        }
        match settled_while_publishing {
            None => {
                *lock(&entry.phase) = Phase::Published;
                if let Some(analytics) = &this.analytics {
                    analytics.shown(&prompt);
                }
            }
            // Withdrawal goes by id, so a same-id replacement asked during publication owns the
            // id from then on, even if it has already settled and withdrawn.
            Some(outcome) if !publication.replaced.load(Ordering::SeqCst) => {
                this.withdraw_prompt(&approval_id, outcome)
            }
            Some(_) => {}
        }
        if let Some(effect) = effect {
            let mut state = lock(&this.state);
            if state.pending.get(&approval_id).is_some_and(|current| Arc::ptr_eq(current, &entry)) {
                state
                    .shared
                    .entry(request.stream_id.clone())
                    .or_default()
                    .insert(effect, Shared { entry: Arc::clone(&entry), cell: Arc::clone(&entry.cell) });
            }
        }
        approval
    }

    fn withdraw_prompt(&self, approval_id: &str, outcome: ApprovalOutcome) {
        if let Some(withdraw) = &self.withdraw {
            // Owner loss can make the withdrawal channel unavailable. The approval capability is
            // still removed and must always settle.
            withdraw(approval_id, outcome).ok();
        }
    }

    fn finish(&self, entry: &Arc<Entry>, outcome: ApprovalOutcome) {
        let prior = {
            let mut phase = lock(&entry.phase);
            if *phase == Phase::Settled {
                return;
            }
            std::mem::replace(&mut *phase, Phase::Settled)
        };
        {
            let mut state = lock(&self.state);
            state.pending.shift_remove(&entry.approval_id);
            if let Some(effect) = &entry.effect {
                let mut empty = false;
                if let Some(stream_shared) = state.shared.get_mut(&entry.stream_id) {
                    if stream_shared.get(effect).is_some_and(|shared| Arc::ptr_eq(&shared.entry, entry)) {
                        stream_shared.remove(effect);
                    }
                    empty = stream_shared.is_empty();
                }
                if empty {
                    state.shared.remove(&entry.stream_id);
                }
                if outcome == ApprovalOutcome::Denied
                    && !state.closed_streams.contains_key(&entry.stream_id)
                    && !state.stopped
                {
                    state.denied.entry(entry.stream_id.clone()).or_default().insert(effect.clone());
                }
            }
        }
        if let Some(analytics) = &self.analytics {
            analytics.forget(&entry.approval_id);
        }
        if let (Some(signal), Some(id)) = (&entry.signal, lock(&entry.abort_listener).take()) {
            signal.remove_listener(id);
        }
        match prior {
            Phase::Published => self.withdraw_prompt(&entry.approval_id, outcome),
            Phase::Publishing => *lock(&entry.settled_while_publishing) = Some(outcome),
            Phase::Admitted | Phase::Settled => {}
        }
        entry.cell.settle(outcome);
    }

    fn settle_decision(
        &self,
        entry: &Arc<Entry>,
        allowed: bool,
        payload: Option<DecisionPayloadInput>,
        by_person: bool,
    ) -> bool {
        let mut answered_scope = None;
        if let Some(payload) = payload {
            let scope = payload.scope.as_ref().and_then(parse_tool_approval_scope);
            // Never widen past what the card offered; an unoffered scope is "once".
            let effective = DecisionPayload {
                form_fill_excluded_orders: payload.form_fill_excluded_orders,
                scope: scope
                    .filter(|scope| allowed && *scope != ToolApprovalScope::Once && entry.scopes.contains(scope)),
            };
            answered_scope = effective.scope;
            if effective.scope.is_some() || effective.form_fill_excluded_orders.is_some() {
                // Calls sharing this card get the same answer, scope included.
                let followers = lock(&entry.followers).clone();
                let mut state = lock(&self.state);
                for call in std::iter::once(&entry.tool_call_id).chain(followers.iter()) {
                    state.decision_payloads.insert(payload_key(&entry.stream_id, call), effective.clone());
                }
            }
        }
        if by_person && let Some(analytics) = &self.analytics {
            analytics.answered(&entry.approval_id, allowed, answered_scope);
        }
        self.finish(entry, if allowed { ApprovalOutcome::Allowed } else { ApprovalOutcome::Denied });
        true
    }

    fn close_stream(&self, stream_id: &str, outcome: Closed) {
        // Close admission before settling: delayed child preparation and reentrant withdrawal
        // callbacks must not publish a fresh prompt for this generation.
        let entries: Vec<Arc<Entry>> = {
            let mut state = lock(&self.state);
            let closed = if state.closed_streams.get(stream_id) == Some(&Closed::Cancelled) {
                Closed::Cancelled
            } else {
                outcome
            };
            state.closed_streams.insert(stream_id.to_owned(), closed);
            state.pending.values().filter(|entry| entry.stream_id == stream_id).cloned().collect()
        };
        let closed = lock(&self.state).closed_streams.get(stream_id).copied().unwrap_or(outcome);
        for entry in entries {
            self.finish(&entry, closed.outcome());
        }
        let prefix = format!("{stream_id}\u{0000}");
        lock(&self.state).decision_payloads.retain(|key, _| !key.starts_with(&prefix));
    }
}
