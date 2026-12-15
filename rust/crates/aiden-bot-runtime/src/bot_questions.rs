//! Bot `ask_user_question` waits (`main/services/bot-runtime/bot-questions.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_composer_core::ask_user_question::{
    AskUserQuestion, AskUserQuestionPrompt, AskUserQuestionResponse, parse_ask_user_question_response,
};
use aiden_json::Value;

use crate::error::{BotError, BotResult, BotSignal};

/// `BotQuestionPrompt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotQuestionPrompt {
    /// Bot id.
    pub bot_id: String,
    /// Wait id.
    pub wait_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Questions.
    pub questions: Vec<AskUserQuestion>,
}

/// `BotQuestionRequest`.
#[derive(Clone)]
pub struct BotQuestionRequest {
    /// Bot id.
    pub bot_id: String,
    /// Wait id.
    pub wait_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Questions.
    pub questions: Vec<AskUserQuestion>,
    /// Aborted when the turn stops.
    pub signal: Option<BotSignal>,
}

/// `BotQuestionAnswerOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotQuestionAnswerOutcome {
    /// The answer settled the question.
    Answered,
    /// Nothing waits under that wait id for that Bot.
    NotWaiting,
    /// The question waits, but the value is not a valid answer.
    Invalid,
}

struct Completion {
    value: Mutex<Option<BotResult<AskUserQuestionResponse>>>,
    notify: tokio::sync::Notify,
}

impl Completion {
    fn new() -> Self {
        Self { value: Mutex::new(None), notify: tokio::sync::Notify::new() }
    }

    fn set(&self, value: BotResult<AskUserQuestionResponse>) {
        {
            let mut slot = lock(&self.value);
            if slot.is_some() {
                return;
            }
            *slot = Some(value);
        }
        self.notify.notify_waiters();
    }

    async fn wait(&self) -> BotResult<AskUserQuestionResponse> {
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
    prompt: BotQuestionPrompt,
    completion: Arc<Completion>,
    signal: Option<BotSignal>,
    signal_listener: Mutex<Option<u64>>,
}

type Listener = Arc<dyn Fn(&str) + Send + Sync>;

struct State {
    waiting: Vec<(String, Arc<Waiting>)>,
    listeners: Vec<Listener>,
}

/// `BotQuestions`.
#[derive(Clone)]
pub struct BotQuestions {
    state: Arc<Mutex<State>>,
}

impl Default for BotQuestions {
    fn default() -> Self {
        Self::new()
    }
}

/// `createBotQuestions()`.
pub fn create_bot_questions() -> BotQuestions {
    BotQuestions::new()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl BotQuestions {
    /// A fresh registry.
    pub fn new() -> Self {
        Self { state: Arc::new(Mutex::new(State { waiting: Vec::new(), listeners: Vec::new() })) }
    }

    /// Ask the person. Resolves with their answer; rejects when `signal` aborts.
    pub fn request(
        &self,
        request: BotQuestionRequest,
    ) -> Pin<Box<dyn Future<Output = BotResult<AskUserQuestionResponse>> + Send>> {
        if let Some(signal) = &request.signal
            && signal.aborted()
        {
            let reason = signal.reason_or("The question was withdrawn.");
            return Box::pin(async move { Err(BotError::Aborted(reason)) });
        }
        let prompt = BotQuestionPrompt {
            bot_id: request.bot_id,
            wait_id: request.wait_id,
            tool_call_id: request.tool_call_id,
            questions: request.questions,
        };
        let stale = {
            let state = lock(&self.state);
            state.waiting.iter().find(|(id, _)| *id == prompt.wait_id).map(|(_, entry)| Arc::clone(entry))
        };
        if let Some(stale) = stale {
            self.settle_waiting(&stale, None, Some("The question was asked again."));
        }
        let completion = Arc::new(Completion::new());
        let waiting = Arc::new(Waiting {
            prompt: prompt.clone(),
            completion: Arc::clone(&completion),
            signal: request.signal.clone(),
            signal_listener: Mutex::new(None),
        });
        lock(&self.state).waiting.push((prompt.wait_id.clone(), Arc::clone(&waiting)));
        if let Some(signal) = &request.signal {
            let target = Arc::clone(&waiting);
            let reason_signal = signal.clone();
            let this = self.clone();
            let listener = signal.add_listener(move || {
                let reason = reason_signal.reason_or("The question was withdrawn.");
                this.settle_waiting(&target, None, Some(&reason));
            });
            *lock(&waiting.signal_listener) = Some(listener);
        }
        self.notify(&prompt.bot_id);
        Box::pin(async move { completion.wait().await })
    }

    fn notify(&self, bot_id: &str) {
        let listeners: Vec<Listener> = lock(&self.state).listeners.clone();
        for listener in listeners {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(bot_id)));
        }
    }

    /// Whether this call settled it: the first answer or withdrawal wins.
    fn settle_waiting(
        &self,
        waiting: &Arc<Waiting>,
        response: Option<AskUserQuestionResponse>,
        reason: Option<&str>,
    ) -> bool {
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
        self.notify(&waiting.prompt.bot_id);
        match response {
            Some(response) => waiting.completion.set(Ok(response)),
            None => waiting
                .completion
                .set(Err(BotError::Aborted(reason.unwrap_or("The question was withdrawn.").to_owned()))),
        }
        true
    }

    fn parser_prompt(prompt: &BotQuestionPrompt) -> AskUserQuestionPrompt {
        AskUserQuestionPrompt {
            prompt_id: prompt.wait_id.clone(),
            stream_id: "s-bot".to_owned(),
            tool_call_id: prompt.tool_call_id.clone(),
            questions: prompt.questions.clone(),
            expires_at: None,
        }
    }

    /// Settle the question `wait_id` of `bot_id` with `value`.
    pub fn answer(&self, bot_id: &str, wait_id: &str, value: &Value) -> BotQuestionAnswerOutcome {
        let entry = {
            let state = lock(&self.state);
            state.waiting.iter().find(|(id, _)| id == wait_id).map(|(_, entry)| Arc::clone(entry))
        };
        let Some(entry) = entry else { return BotQuestionAnswerOutcome::NotWaiting };
        if entry.prompt.bot_id != bot_id {
            return BotQuestionAnswerOutcome::NotWaiting;
        }
        let parser_prompt = Self::parser_prompt(&entry.prompt);
        let converted = aiden_json::to_value(value).unwrap_or(aiden_json::Value::Null);
        let Some(response) = parse_ask_user_question_response(&converted, &parser_prompt) else {
            return BotQuestionAnswerOutcome::Invalid;
        };
        if self.settle_waiting(&entry, Some(response), None) {
            BotQuestionAnswerOutcome::Answered
        } else {
            BotQuestionAnswerOutcome::NotWaiting
        }
    }

    /// Questions waiting for an answer, oldest first.
    pub fn pending(&self, bot_id: Option<&str>) -> Vec<BotQuestionPrompt> {
        lock(&self.state)
            .waiting
            .iter()
            .filter(|(_, entry)| bot_id.is_none_or(|id| entry.prompt.bot_id == id))
            .map(|(_, entry)| entry.prompt.clone())
            .collect()
    }

    /// Called with the Bot id whenever its waiting questions change.
    pub fn on_change(&self, listener: impl Fn(&str) + Send + Sync + 'static) -> QuestionUnsubscribe {
        let listener: Listener = Arc::new(listener);
        lock(&self.state).listeners.push(Arc::clone(&listener));
        QuestionUnsubscribe { questions: self.clone(), listener }
    }
}

/// Removes a question listener.
pub struct QuestionUnsubscribe {
    questions: BotQuestions,
    listener: Listener,
}

impl QuestionUnsubscribe {
    /// Stop listening.
    pub fn call(self) {
        lock(&self.questions.state).listeners.retain(|listener| !Arc::ptr_eq(listener, &self.listener));
    }
}
