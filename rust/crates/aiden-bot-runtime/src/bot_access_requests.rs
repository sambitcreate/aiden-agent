//! Bot access request waits (`main/services/bot-runtime/bot-access-requests.ts`).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::bot_approvals::AssertCurrent;
use crate::contracts::{
    BotAccessAuthorization, BotPendingAccessRequest, bot_access_authorization_of, bot_pending_access_request_of,
    choice_str, parse_bot_access_choice,
};
pub use crate::contracts::{BotAccessChoice, BotAccessTarget};
use crate::error::{BotError, BotResult, BotSignal, now_ms, random_uuid};

/// A definite refusal before authority was published.
pub fn stale_error(message: impl Into<String>) -> BotError {
    BotError::stale(message)
}

/// `BotAccessRequestPrompt`.
#[derive(Clone)]
pub struct BotAccessRequestPrompt {
    /// Bot id.
    pub bot_id: String,
    /// Wait id.
    pub wait_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Logical request id (host-only).
    pub logical_request_id: String,
    /// Private identity of the immutable host attempt.
    pub authorization_fingerprint: Option<String>,
    /// Target kind.
    pub target: BotAccessTarget,
    /// Card label.
    pub label: String,
    /// Card place.
    pub place: Option<String>,
    /// Why.
    pub why: String,
    /// Choices.
    pub choices: Vec<BotAccessChoice>,
    /// Repeat-approval count.
    pub approval_count: Option<u32>,
    /// Main-only persisted authorization.
    pub authorization: BotAccessAuthorization,
    /// Grant path metadata.
    pub grant: Option<BotAccessGrant>,
    /// Main-only live owner.
    pub owner: Option<BotAccessOwner>,
}

/// `prompt.grant`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAccessGrant {
    /// Folder path.
    pub folder_path: String,
    /// Existing root id.
    pub root_id: Option<String>,
}

/// `prompt.owner`.
#[derive(Clone)]
pub struct BotAccessOwner {
    /// Signal.
    pub signal: BotSignal,
    /// Deadline in ms.
    pub deadline: i64,
    /// Live owner validation.
    pub validate: AssertCurrent,
}

/// The request input (a prompt without `waitId` and `authorizationFingerprint`).
#[derive(Clone)]
pub struct BotAccessRequestInput {
    /// Bot id.
    pub bot_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Logical request id.
    pub logical_request_id: String,
    /// Target kind.
    pub target: BotAccessTarget,
    /// Card label.
    pub label: String,
    /// Card place.
    pub place: Option<String>,
    /// Why.
    pub why: String,
    /// Choices.
    pub choices: Vec<BotAccessChoice>,
    /// Repeat-approval count.
    pub approval_count: Option<u32>,
    /// Main-only persisted authorization.
    pub authorization: BotAccessAuthorization,
    /// Grant metadata.
    pub grant: Option<BotAccessGrant>,
    /// Live owner.
    pub owner: Option<BotAccessOwner>,
    /// Abort signal.
    pub signal: Option<BotSignal>,
}

/// `BotAccessTallyProof`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAccessTallyProof {
    /// Authorization fingerprint.
    pub authorization_fingerprint: String,
    /// Whether Always was offered.
    pub offered: bool,
    /// Decision time.
    pub decided_at: i64,
}

/// `BotAccessAuthorizationReceipt`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotAccessAuthorizationReceipt {
    /// Saved for future tasks.
    pub saved_for_future: Option<bool>,
    /// Nudge hint.
    pub hint: Option<String>,
    /// Effective choice.
    pub effective_choice: Option<BotAccessChoice>,
    /// Private tally proof.
    pub tally: Option<BotAccessTallyProof>,
}

/// `BotAccessDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAccessDecision {
    /// Chosen option.
    pub choice: BotAccessChoice,
    /// Wait id.
    pub wait_id: String,
    /// Saved for future.
    pub saved_for_future: Option<bool>,
    /// Nudge hint.
    pub hint: Option<String>,
    /// Effective choice.
    pub effective_choice: Option<BotAccessChoice>,
    /// Tally proof.
    pub tally: Option<BotAccessTallyProof>,
}

/// Authorize callback for one answer.
pub type BotAccessAuthorize = Arc<
    dyn Fn(
            BotAccessRequestPrompt,
            BotAccessChoice,
        ) -> Pin<Box<dyn Future<Output = BotResult<Option<BotAccessAuthorizationReceipt>>> + Send>>
        + Send
        + Sync,
>;

/// Settle callback for one answer.
pub type BotAccessSettle = Arc<
    dyn Fn(
            BotAccessRequestPrompt,
            BotAccessChoice,
            Option<BotAccessAuthorizationReceipt>,
        ) -> Pin<Box<dyn Future<Output = BotResult<Option<BotAccessAuthorizationReceipt>>> + Send>>
        + Send
        + Sync,
>;

/// `BotAccessAnswerOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotAccessAnswerOutcome {
    /// Answered.
    Answered,
    /// Saved for future.
    SavedForFuture,
    /// Not waiting.
    NotWaiting,
    /// Invalid.
    Invalid,
}

/// Wire string for the answer outcome.
pub fn answer_outcome_str(outcome: BotAccessAnswerOutcome) -> &'static str {
    match outcome {
        BotAccessAnswerOutcome::Answered => "answered",
        BotAccessAnswerOutcome::SavedForFuture => "saved_for_future",
        BotAccessAnswerOutcome::NotWaiting => "not_waiting",
        BotAccessAnswerOutcome::Invalid => "invalid",
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn public_prompt(prompt: &BotAccessRequestPrompt) -> BotPendingAccessRequest {
    BotPendingAccessRequest {
        bot_id: prompt.bot_id.clone(),
        wait_id: prompt.wait_id.clone(),
        tool_call_id: prompt.tool_call_id.clone(),
        target: prompt.target,
        label: prompt.label.clone(),
        place: prompt.place.clone(),
        why: prompt.why.clone(),
        choices: prompt.choices.clone(),
        approval_count: prompt.approval_count,
    }
}

struct Completion {
    value: Mutex<Option<BotResult<BotAccessDecision>>>,
    notify: tokio::sync::Notify,
}

impl Completion {
    fn new() -> Self {
        Self { value: Mutex::new(None), notify: tokio::sync::Notify::new() }
    }

    fn set(&self, value: BotResult<BotAccessDecision>) {
        {
            let mut slot = lock(&self.value);
            if slot.is_some() {
                return;
            }
            *slot = Some(value);
        }
        self.notify.notify_waiters();
    }

    async fn wait(&self) -> BotResult<BotAccessDecision> {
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

#[derive(Clone)]
struct Authorized {
    choice: BotAccessChoice,
    receipt: Option<BotAccessAuthorizationReceipt>,
}

struct Waiting {
    prompt: BotAccessRequestPrompt,
    fingerprint: String,
    claimed: Mutex<bool>,
    completion: Arc<Completion>,
    authorized: Mutex<Option<Authorized>>,
    signal: Option<BotSignal>,
    signal_listener: Mutex<Option<u64>>,
    logical_key: String,
}

/// One answer in progress. Dropped unfinished (it failed, or its caller went away), the card can be
/// answered again.
struct Claim {
    entry: Arc<Waiting>,
    finished: bool,
}

impl Drop for Claim {
    fn drop(&mut self) {
        if !self.finished {
            *lock(&self.entry.claimed) = false;
        }
    }
}

type Listener = Arc<dyn Fn(&str) + Send + Sync>;

struct State {
    waiting: Vec<(String, Arc<Waiting>)>,
    logical: HashMap<String, String>,
    listeners: Vec<Listener>,
    saved: HashMap<String, String>,
    saved_order: VecDeque<String>,
}

/// `BotAccessRequests`.
#[derive(Clone)]
pub struct BotAccessRequests {
    state: Arc<Mutex<State>>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl Default for BotAccessRequests {
    fn default() -> Self {
        Self::new()
    }
}

/// `createBotAccessRequests()`.
pub fn create_bot_access_requests() -> BotAccessRequests {
    BotAccessRequests::new()
}

impl BotAccessRequests {
    /// A fresh registry.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                waiting: Vec::new(),
                logical: HashMap::new(),
                listeners: Vec::new(),
                saved: HashMap::new(),
                saved_order: VecDeque::new(),
            })),
            now: Arc::new(now_ms),
        }
    }

    /// Reads the time a card has left from the clock its deadline was set with.
    #[must_use]
    pub fn with_now(mut self, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.now = now;
        self
    }

    fn notify(&self, bot_id: &str) {
        let listeners: Vec<Listener> = lock(&self.state).listeners.clone();
        for listener in listeners {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(bot_id)));
        }
    }

    fn fingerprint_data(input: &BotAccessRequestInput) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("botId".into(), json!(input.bot_id));
        map.insert("toolCallId".into(), json!(input.tool_call_id));
        map.insert("logicalRequestId".into(), json!(input.logical_request_id));
        map.insert(
            "target".into(),
            json!(match input.target {
                BotAccessTarget::Folder => "folder",
                BotAccessTarget::WholeMac => "whole_mac",
            }),
        );
        map.insert("label".into(), json!(input.label));
        if let Some(place) = &input.place {
            map.insert("place".into(), json!(place));
        }
        map.insert("why".into(), json!(input.why));
        map.insert("choices".into(), json!(input.choices.iter().map(|choice| choice_str(*choice)).collect::<Vec<_>>()));
        if let Some(count) = input.approval_count {
            map.insert("approvalCount".into(), json!(count));
        }
        map.insert("authorization".into(), serde_json::to_value(&input.authorization).unwrap_or(Value::Null));
        if let Some(grant) = &input.grant {
            let mut grant_map = serde_json::Map::new();
            grant_map.insert("folderPath".into(), json!(grant.folder_path));
            if let Some(root_id) = &grant.root_id {
                grant_map.insert("rootId".into(), json!(root_id));
            }
            map.insert("grant".into(), Value::Object(grant_map));
        }
        Value::Object(map)
    }

    fn fingerprint_for(input: &BotAccessRequestInput) -> String {
        serde_json::to_string(&Self::fingerprint_data(input)).unwrap_or_default()
    }

    fn authorization_fingerprint(input: &BotAccessRequestInput, wait_id: &str) -> String {
        let mut map = serde_json::Map::new();
        map.insert("version".into(), json!(1));
        map.insert("waitId".into(), json!(wait_id));
        map.insert("botId".into(), json!(input.bot_id));
        map.insert("authorization".into(), serde_json::to_value(&input.authorization).unwrap_or(Value::Null));
        if let Some(owner) = &input.owner {
            map.insert("ownerDeadline".into(), json!(owner.deadline));
        }
        let encoded = serde_json::to_string(&Value::Object(map)).unwrap_or_default();
        Sha256::digest(encoded.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn settle_entry(
        &self,
        wait_id: &str,
        entry: &Arc<Waiting>,
        choice: Option<BotAccessChoice>,
        reason: Option<BotError>,
        receipt: Option<BotAccessAuthorizationReceipt>,
    ) {
        {
            let mut state = lock(&self.state);
            let Some(index) =
                state.waiting.iter().position(|(id, waiting)| id == wait_id && Arc::ptr_eq(waiting, entry))
            else {
                return;
            };
            state.waiting.remove(index);
            if state.logical.get(&entry.logical_key).is_some_and(|id| id == wait_id) {
                state.logical.remove(&entry.logical_key);
            }
        }
        if let (Some(signal), Some(listener)) = (&entry.signal, lock(&entry.signal_listener).take()) {
            signal.remove_listener(listener);
        }
        self.notify(&entry.prompt.bot_id);
        match choice {
            Some(choice) => {
                let receipt = receipt.unwrap_or_default();
                entry.completion.set(Ok(BotAccessDecision {
                    choice,
                    wait_id: wait_id.to_owned(),
                    saved_for_future: receipt.saved_for_future,
                    hint: receipt.hint,
                    effective_choice: receipt.effective_choice,
                    tally: receipt.tally,
                }));
            }
            None => entry.completion.set(Err(reason.unwrap_or_else(|| BotError::new("This access request closed.")))),
        }
    }

    /// Ask the person for access (`request`).
    pub fn request(
        &self,
        input: BotAccessRequestInput,
    ) -> Pin<Box<dyn Future<Output = BotResult<BotAccessDecision>> + Send>> {
        if let Some(signal) = &input.signal
            && signal.aborted()
        {
            let reason = signal.reason_or("The access request was aborted.");
            return Box::pin(async move { Err(BotError::Aborted(reason)) });
        }
        let fingerprint = Self::fingerprint_for(&input);
        let logical_key = json!([input.bot_id, input.logical_request_id]).to_string();
        if let Some(same) = self.settle_previous(&logical_key, &fingerprint) {
            return Box::pin(async move { same.completion.wait().await });
        }
        let wait_id = random_uuid();
        let prompt = BotAccessRequestPrompt {
            bot_id: input.bot_id.clone(),
            wait_id: wait_id.clone(),
            tool_call_id: input.tool_call_id.clone(),
            logical_request_id: input.logical_request_id.clone(),
            authorization_fingerprint: Some(Self::authorization_fingerprint(&input, &wait_id)),
            target: input.target,
            label: input.label.clone(),
            place: input.place.clone(),
            why: input.why.clone(),
            choices: input.choices.clone(),
            approval_count: input.approval_count,
            authorization: input.authorization.clone(),
            grant: input.grant.clone(),
            owner: input.owner.clone(),
        };
        let public = public_prompt(&prompt);
        let public_value = public.to_value();
        let authorization_value = serde_json::to_value(&prompt.authorization).unwrap_or(Value::Null);
        let choices_match = choices_match(&prompt);
        if bot_pending_access_request_of(&public_value).is_none()
            || bot_access_authorization_of(&authorization_value).is_none()
            || !choices_match
        {
            return Box::pin(async move { Err(BotError::new("Invalid Bot access request.")) });
        }
        let completion = Arc::new(Completion::new());
        let entry = Arc::new(Waiting {
            prompt: prompt.clone(),
            fingerprint: fingerprint.clone(),
            claimed: Mutex::new(false),
            completion: Arc::clone(&completion),
            authorized: Mutex::new(None),
            signal: input.signal.clone(),
            signal_listener: Mutex::new(None),
            logical_key: logical_key.clone(),
        });
        // Another caller may have asked the same thing meanwhile: one logical request, one card.
        loop {
            {
                let mut state = lock(&self.state);
                if !state.logical.contains_key(&logical_key) {
                    state.waiting.push((wait_id.clone(), Arc::clone(&entry)));
                    state.logical.insert(logical_key, wait_id.clone());
                    break;
                }
            }
            if let Some(same) = self.settle_previous(&logical_key, &fingerprint) {
                return Box::pin(async move { same.completion.wait().await });
            }
        }
        if let Some(signal) = &input.signal {
            let target = Arc::clone(&entry);
            let reason_signal = signal.clone();
            let this = self.clone();
            let id = signal.add_listener(move || {
                let reason = BotError::Aborted(reason_signal.reason_or("The access request was aborted."));
                this.settle_entry(&target.prompt.wait_id, &target, None, Some(reason), None);
            });
            *lock(&entry.signal_listener) = Some(id);
        }
        self.notify(&prompt.bot_id);
        if let Some(owner) = &prompt.owner {
            // The card closes at its deadline even when nobody polls the caller.
            let remaining = std::time::Duration::from_millis((owner.deadline - (self.now)()).max(0).unsigned_abs());
            let this = self.clone();
            let target = Arc::clone(&entry);
            let expiry = async move {
                tokio::select! {
                    _ = target.completion.wait() => {}
                    () = tokio::time::sleep(remaining) => {
                        let expired = BotError::new("This access request expired.");
                        this.settle_entry(&target.prompt.wait_id, &target, None, Some(expired), None);
                    }
                }
            };
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(expiry);
            } else {
                return Box::pin(async move { tokio::join!(completion.wait(), expiry).0 });
            }
        }
        Box::pin(async move { completion.wait().await })
    }

    /// The waiting card that asks exactly this, or `None` once any other card for the same logical
    /// request was withdrawn.
    fn settle_previous(&self, logical_key: &str, fingerprint: &str) -> Option<Arc<Waiting>> {
        let previous = {
            let state = lock(&self.state);
            let wait_id = state.logical.get(logical_key)?;
            state.waiting.iter().find(|(id, _)| id == wait_id).map(|(_, entry)| Arc::clone(entry))?
        };
        if previous.fingerprint == fingerprint {
            return Some(previous);
        }
        let changed = BotError::new("The authorization changed. This request was asked again.");
        self.settle_entry(&previous.prompt.wait_id, &previous, None, Some(changed), None);
        None
    }

    /// Answer a waiting card.
    pub async fn answer(
        &self,
        bot_id: &str,
        wait_id: &str,
        choice: BotAccessChoice,
        authorize: BotAccessAuthorize,
        settle: Option<BotAccessSettle>,
    ) -> BotResult<BotAccessAnswerOutcome> {
        if choice == BotAccessChoice::Always {
            let saved = lock(&self.state).saved.get(wait_id) == Some(&bot_id.to_owned());
            if saved {
                return Ok(BotAccessAnswerOutcome::SavedForFuture);
            }
        }
        let entry = {
            let state = lock(&self.state);
            state.waiting.iter().find(|(id, _)| id == wait_id).map(|(_, entry)| Arc::clone(entry))
        };
        let Some(entry) = entry else { return Ok(BotAccessAnswerOutcome::NotWaiting) };
        if entry.prompt.bot_id != bot_id {
            return Ok(BotAccessAnswerOutcome::NotWaiting);
        }
        // Checked and taken in one step: two taps never both authorize.
        let mut claim = {
            let mut claimed = lock(&entry.claimed);
            if *claimed {
                return Ok(BotAccessAnswerOutcome::NotWaiting);
            }
            if !entry.prompt.choices.contains(&choice) {
                return Ok(BotAccessAnswerOutcome::Invalid);
            }
            *claimed = true;
            Claim { entry: Arc::clone(&entry), finished: false }
        };
        let result = self.answer_inner(&entry, wait_id, choice, authorize, settle).await;
        match result {
            Ok(outcome) => {
                claim.finished = true;
                Ok(outcome)
            }
            Err(error) => {
                let authorized = lock(&entry.authorized).clone();
                if authorized.as_ref().is_some_and(|authorized| authorized.choice == BotAccessChoice::Always) {
                    let mut guard = lock(&entry.authorized);
                    if let Some(authorized) = guard.as_mut() {
                        let mut receipt = authorized.receipt.clone().unwrap_or_default();
                        receipt.saved_for_future = Some(true);
                        authorized.receipt = Some(receipt);
                    }
                }
                drop(claim);
                if error.is_stale() {
                    self.settle_entry(wait_id, &entry, None, Some(error.clone()), None);
                }
                Err(error)
            }
        }
    }

    async fn answer_inner(
        &self,
        entry: &Arc<Waiting>,
        wait_id: &str,
        choice: BotAccessChoice,
        authorize: BotAccessAuthorize,
        settle: Option<BotAccessSettle>,
    ) -> BotResult<BotAccessAnswerOutcome> {
        let prompt_snapshot = entry.prompt.clone();
        if lock(&entry.authorized).is_none() {
            let authorized = authorize(prompt_snapshot.clone(), choice).await?;
            let effective_choice = if authorized.as_ref().and_then(|receipt| receipt.saved_for_future) == Some(true) {
                BotAccessChoice::Always
            } else {
                authorized.as_ref().and_then(|receipt| receipt.effective_choice).unwrap_or(choice)
            };
            *lock(&entry.authorized) = Some(Authorized { choice: effective_choice, receipt: authorized });
        }
        let (effective_choice, receipt) = {
            let authorized = lock(&entry.authorized).clone();
            match authorized {
                Some(authorized) => (authorized.choice, authorized.receipt.clone()),
                None => (choice, None),
            }
        };
        let receipt = match &settle {
            Some(settle) => settle(prompt_snapshot, effective_choice, receipt).await?,
            None => receipt,
        };
        if receipt.as_ref().and_then(|receipt| receipt.saved_for_future) == Some(true) {
            self.remember_saved(wait_id, &entry.prompt.bot_id);
            self.settle_entry(wait_id, entry, Some(BotAccessChoice::Always), None, receipt);
            return Ok(BotAccessAnswerOutcome::SavedForFuture);
        }
        if effective_choice == BotAccessChoice::Always {
            self.remember_saved(wait_id, &entry.prompt.bot_id);
        }
        let still_waiting = {
            let state = lock(&self.state);
            state.waiting.iter().any(|(id, waiting)| id == wait_id && Arc::ptr_eq(waiting, entry))
        };
        if !still_waiting {
            return Ok(if effective_choice == BotAccessChoice::Always {
                BotAccessAnswerOutcome::SavedForFuture
            } else {
                BotAccessAnswerOutcome::NotWaiting
            });
        }
        self.settle_entry(wait_id, entry, Some(effective_choice), None, receipt);
        Ok(BotAccessAnswerOutcome::Answered)
    }

    fn remember_saved(&self, wait_id: &str, bot_id: &str) {
        let mut state = lock(&self.state);
        if state.saved.insert(wait_id.to_owned(), bot_id.to_owned()).is_none() {
            state.saved_order.push_back(wait_id.to_owned());
        }
        while state.saved.len() > 4096 {
            if let Some(old) = state.saved_order.pop_front() {
                state.saved.remove(&old);
            }
        }
    }

    /// Cards waiting on the person.
    pub fn pending(&self, bot_id: Option<&str>) -> Vec<BotPendingAccessRequest> {
        lock(&self.state)
            .waiting
            .iter()
            .filter(|(_, entry)| bot_id.is_none_or(|id| entry.prompt.bot_id == id))
            .map(|(_, entry)| public_prompt(&entry.prompt))
            .collect()
    }

    /// One waiting card.
    pub fn get(&self, bot_id: &str, wait_id: &str) -> Option<BotPendingAccessRequest> {
        let state = lock(&self.state);
        let (_, entry) = state.waiting.iter().find(|(id, _)| id == wait_id)?;
        (entry.prompt.bot_id == bot_id).then(|| public_prompt(&entry.prompt))
    }

    /// Called with the Bot id whenever its waiting cards change.
    pub fn on_change(&self, listener: impl Fn(&str) + Send + Sync + 'static) -> AccessUnsubscribe {
        let listener: Listener = Arc::new(listener);
        lock(&self.state).listeners.push(Arc::clone(&listener));
        AccessUnsubscribe { requests: self.clone(), listener }
    }
}

fn choices_match(prompt: &BotAccessRequestPrompt) -> bool {
    let choice_values: Vec<&str> = prompt.choices.iter().map(|choice| choice_str(*choice)).collect();
    let auth_values: Vec<&str> = prompt.authorization.choices.iter().map(|choice| choice_str(*choice)).collect();
    choice_values == auth_values
}

/// Removes an access-request listener.
pub struct AccessUnsubscribe {
    requests: BotAccessRequests,
    listener: Listener,
}

impl AccessUnsubscribe {
    /// Stop listening.
    pub fn call(self) {
        lock(&self.requests.state).listeners.retain(|listener| !Arc::ptr_eq(listener, &self.listener));
    }
}

/// Parse a wire value into a choice (for test and handler helpers).
pub fn parse_choice_value(value: &Value) -> Option<BotAccessChoice> {
    parse_bot_access_choice(value)
}
