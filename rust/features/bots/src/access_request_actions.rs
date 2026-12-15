//! Shared in-flight state and outcomes for Bot access-request cards
//! (`renderer/main/bots/use-bot-access-request-actions.ts`).
//!
//! Mounted copies share in-flight counts by Bot and authorization attempt, not the durable logical
//! request: an old answer cannot keep a new card busy or unlock a newer answer.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// `BotAccessChoice`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BotAccessChoice {
    NotNow,
    Always,
    Once,
}

impl BotAccessChoice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotNow => "not_now",
            Self::Always => "always",
            Self::Once => "once",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "not_now" => Some(Self::NotNow),
            "always" => Some(Self::Always),
            "once" => Some(Self::Once),
            _ => None,
        }
    }
}

/// `BotPendingAccessRequest` (the fields the answer action needs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPendingAccessRequest {
    pub bot_id: String,
    pub wait_id: String,
    pub tool_call_id: String,
    pub target: String,
    pub label: String,
    pub why: String,
    pub choices: Vec<BotAccessChoice>,
}

/// `bots:answerAccessRequest` result: whether the card was still waiting, and whether a
/// historical Always receipt recorded folder approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotAccessAnswerResult {
    pub answered: bool,
    pub saved_for_future: bool,
}

/// The IPC call arguments (`{ botId, waitId, choice }`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessAnswerCall {
    pub bot_id: String,
    pub wait_id: String,
    pub choice: BotAccessChoice,
}

/// `cardKey(botId, waitId)`.
pub fn access_card_key(bot_id: &str, wait_id: &str) -> String {
    format!("{bot_id}\u{0}{wait_id}")
}

/// Where the answer action's toasts go (the app's toast host; tests record them).
pub trait AccessRequestToastSink {
    fn toast_error(&mut self, message: &str);
    fn toast_success(&mut self, message: &str);
}

/// A toast sink that records the messages shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessToastRecorder {
    pub errors: Vec<String>,
    pub successes: Vec<String>,
}

impl AccessRequestToastSink for AccessToastRecorder {
    fn toast_error(&mut self, message: &str) {
        self.errors.push(message.to_owned());
    }

    fn toast_success(&mut self, message: &str) {
        self.successes.push(message.to_owned());
    }
}

/// Electron's remote-method wrapper and serialized error class name (`ipc-error.ts`).
fn strip_ipc_error_prefix(message: &str) -> String {
    let Some(rest) = message.strip_prefix("Error invoking remote method") else {
        return message.to_owned();
    };
    let mut rest = rest;
    if rest.starts_with(" '") || rest.starts_with(" \"") {
        let quote = rest.as_bytes()[1] as char;
        if let Some(end) = rest[2..].find(quote) {
            rest = &rest[2 + end + 1..];
        }
    }
    let Some(unwrapped) = rest.strip_prefix(':') else { return message.to_owned() };
    let unwrapped = unwrapped.trim_start();
    let stripped = strip_error_class(unwrapped);
    let trimmed = stripped.trim();
    if !trimmed.is_empty() {
        trimmed.to_owned()
    } else if !unwrapped.trim().is_empty() {
        unwrapped.trim().to_owned()
    } else {
        message.to_owned()
    }
}

fn strip_error_class(message: &str) -> &str {
    let Some(colon) = message.find(':') else { return message };
    let head = &message[..colon];
    if !head.is_empty() && head.ends_with("Error") && head.chars().all(|c| c.is_ascii_alphabetic()) {
        return message[colon + 1..].trim_start();
    }
    message
}

/// `userFacingErrorMessage`: user-facing text for any caught error, with the IPC wrapper removed.
pub fn user_facing_error_message(raw: &str, fallback: &str) -> String {
    let stripped = strip_ipc_error_prefix(raw);
    let trimmed = stripped.trim();
    if trimmed.is_empty() { fallback.to_owned() } else { trimmed.to_owned() }
}

struct InFlightState {
    counts: HashMap<String, usize>,
    listeners: HashMap<u64, Rc<dyn Fn()>>,
    next_listener: u64,
    next_attempt: u64,
}

impl InFlightState {
    fn notify(&self) {
        for listener in self.listeners.values() {
            listener();
        }
    }
}

/// The shared in-flight answer store behind mounted copies of the access-request action hook.
#[derive(Clone)]
pub struct BotAccessRequestActions {
    inner: Rc<RefCell<InFlightState>>,
}

impl Default for BotAccessRequestActions {
    fn default() -> Self {
        Self::new()
    }
}

/// One hook instance for a Bot and authorization attempt.
#[derive(Clone)]
pub struct BotAccessRequestActionsHandle {
    actions: BotAccessRequestActions,
    bot_id: String,
    wait_id: Option<String>,
}

/// A started answer call: the handle the async bridge completes once main answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessAnswerAttempt {
    call: AccessAnswerCall,
    key: String,
}

impl AccessAnswerAttempt {
    pub fn call(&self) -> &AccessAnswerCall {
        &self.call
    }

    pub fn key(&self) -> &str {
        &self.key
    }
}

impl BotAccessRequestActions {
    pub fn new() -> Self {
        Self {
            inner: Rc::new(RefCell::new(InFlightState {
                counts: HashMap::new(),
                listeners: HashMap::new(),
                next_listener: 1,
                next_attempt: 1,
            })),
        }
    }

    pub fn subscribe(&self, listener: impl Fn() + 'static) -> u64 {
        let mut inner = self.inner.borrow_mut();
        let id = inner.next_listener;
        inner.next_listener += 1;
        inner.listeners.insert(id, Rc::new(listener));
        id
    }

    pub fn unsubscribe(&self, id: u64) {
        self.inner.borrow_mut().listeners.remove(&id);
    }

    fn adjust(&self, key: &str, by: isize) {
        {
            let mut inner = self.inner.borrow_mut();
            let current = inner.counts.get(key).copied().unwrap_or(0) as isize;
            let next = (current + by).max(0) as usize;
            if next == 0 {
                inner.counts.remove(key);
            } else {
                inner.counts.insert(key.to_owned(), next);
            }
        }
        let inner = self.inner.borrow();
        inner.notify();
    }

    /// `useBotAccessRequestActions(botId, waitId)`: a mounted copy.
    pub fn handle(&self, bot_id: &str, wait_id: Option<&str>) -> BotAccessRequestActionsHandle {
        BotAccessRequestActionsHandle {
            actions: self.clone(),
            bot_id: bot_id.to_owned(),
            wait_id: wait_id.map(str::to_owned),
        }
    }

    /// Whether the card for `(bot_id, wait_id)` has an answer in flight.
    pub fn busy(&self, bot_id: &str, wait_id: Option<&str>) -> bool {
        let Some(wait_id) = wait_id else { return false };
        let key = access_card_key(bot_id, wait_id);
        self.inner.borrow().counts.get(&key).copied().unwrap_or(0) > 0
    }

    /// Begins an answer: counts it in flight and returns the attempt to complete when main
    /// answers (`bots:answerAccessRequest`).
    pub fn begin_answer(
        &self,
        bot_id: &str,
        pending: &BotPendingAccessRequest,
        choice: BotAccessChoice,
    ) -> AccessAnswerAttempt {
        let key = access_card_key(bot_id, &pending.wait_id);
        self.adjust(&key, 1);
        let id = {
            let mut inner = self.inner.borrow_mut();
            let id = inner.next_attempt;
            inner.next_attempt += 1;
            id
        };
        let _ignored = id;
        AccessAnswerAttempt {
            call: AccessAnswerCall { bot_id: bot_id.to_owned(), wait_id: pending.wait_id.clone(), choice },
            key,
        }
    }

    /// Completes an answer with main's result or error: toasts the outcome and releases the
    /// in-flight count for that attempt only.
    pub fn complete_answer(
        &self,
        attempt: AccessAnswerAttempt,
        result: Result<BotAccessAnswerResult, String>,
        toasts: &mut dyn AccessRequestToastSink,
    ) {
        match result {
            Err(error) => {
                toasts.toast_error(&user_facing_error_message(&error, "Aiden couldn’t send that answer."));
            }
            Ok(result) if !result.answered => {
                toasts.toast_error("That card was already answered or closed.");
            }
            Ok(result) if result.saved_for_future => {
                toasts.toast_success("Folder approval recorded.");
            }
            Ok(_) => {}
        }
        self.adjust(&attempt.key, -1);
    }
}

impl BotAccessRequestActionsHandle {
    pub fn busy(&self) -> bool {
        self.actions.busy(&self.bot_id, self.wait_id.as_deref())
    }

    /// `answer(pending, choice)`: begins the answer, keyed by the Bot and the *pending card's*
    /// wait id.
    pub fn answer(&self, pending: &BotPendingAccessRequest, choice: BotAccessChoice) -> AccessAnswerAttempt {
        self.actions.begin_answer(&self.bot_id, pending, choice)
    }

    pub fn complete(
        &self,
        attempt: AccessAnswerAttempt,
        result: Result<BotAccessAnswerResult, String>,
        toasts: &mut dyn AccessRequestToastSink,
    ) {
        self.actions.complete_answer(attempt, result, toasts);
    }
}
