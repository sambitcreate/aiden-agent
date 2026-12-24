//! What runs between a Bot's final answer and the end of its turn.

use super::*;

/// Set in the data of a user entry an [`AnswerHook`] wrote: nobody sent it.
pub const ANSWER_HOOK_INPUT_KEY: &str = "answerHook";

/// Async hook run after each turn finishes (before the submission settles).
pub type AfterTurnHook =
    Arc<dyn Fn(DurableConversation, u64, String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// A final answer that is not saved yet.
#[derive(Clone)]
pub struct TurnAnswer {
    /// The task that owns the running turn. Every answer of a turn has its own.
    pub task_id: u64,
    pub message: AssistantMessage,
    pub signal: BotSignal,
}

/// Async hook run on an answer that asks for no more tools, before it is saved (`onYield`).
///
/// Text it returns is saved as the turn's next user message, and the turn goes on. The first hook that
/// returns some wins. A message already waiting for the Bot is answered instead.
pub type AnswerHook =
    Arc<dyn Fn(DurableConversation, TurnAnswer) -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;

/// How a turn goes on after an answer.
pub(super) enum Concluded {
    /// No hook had anything to add.
    Ends,
    /// The answer is saved and the model reads what follows it.
    GoesOn,
    /// The turn ended here.
    Ended(TurnEnd),
}

impl DurableRegistry {
    /// Register an `after_turn` hook.
    pub fn on_after_turn(&self, hook: AfterTurnHook) {
        self.after_turn_hooks.lock().unwrap_or_else(|e| e.into_inner()).push(hook);
    }

    /// Register an [`AnswerHook`].
    pub fn on_answer(&self, hook: AnswerHook) {
        self.answer_hooks.lock().unwrap_or_else(|e| e.into_inner()).push(hook);
    }
}

impl DurableConversation {
    /// Ask the hooks about an answer. When one has text for the model, save the answer and that text.
    pub(super) async fn conclude_answer(
        &self,
        assistant: &AssistantMessage,
        message: &Value,
        signal: &BotSignal,
        stopped: &(dyn Fn() -> TurnEnd + Sync),
    ) -> Result<Concluded, DurableError> {
        let next = self.after_answer(assistant, signal).await?;
        if signal.aborted() {
            lock(&self.inner.live).generation = Some(message.clone());
            let end = stopped();
            self.end_partial(end.status == "unanswered")?;
            return Ok(Concluded::Ended(end));
        }
        let Some(next) = next else { return Ok(Concluded::Ends) };
        let (entry, goes_on) = self.inner.storage.append_answer_and_ask(&self.inner.id, message.clone(), &next)?;
        self.answer_saved();
        if goes_on || !lock(&self.inner.schedule).steers.is_empty() {
            return Ok(Concluded::GoesOn);
        }
        Ok(Concluded::Ended(TurnEnd::done(entry.id)))
    }

    /// The transcript changed: nothing of the answer is only live any more.
    pub(super) fn answer_saved(&self) {
        {
            let mut live = lock(&self.inner.live);
            live.generation = None;
            live.saved_at = 0;
        }
        let _ = self.inner.notifier.send(());
    }

    /// What the hooks want the model to read next instead of ending the turn with `message`.
    async fn after_answer(
        &self,
        message: &AssistantMessage,
        signal: &BotSignal,
    ) -> Result<Option<String>, DurableError> {
        let hooks: Vec<AnswerHook> = lock(&self.inner.registry.answer_hooks).clone();
        let Some(task_id) = self.running_task()? else { return Ok(None) };
        for hook in hooks {
            let answer = TurnAnswer { task_id, message: message.clone(), signal: signal.clone() };
            if let Some(next) = hook(self.clone(), answer).await {
                return Ok(Some(next));
            }
        }
        Ok(None)
    }

    /// The task that owns the running turn. The work of each answer and its tool calls has its own.
    pub fn running_task(&self) -> Result<Option<u64>, DurableError> {
        self.inner.storage.running_task(&self.inner.id)
    }

    /// The signal that stops the running turn.
    pub fn running_signal(&self) -> Option<BotSignal> {
        lock(&self.inner.active).as_ref().map(|run| run.signal.clone())
    }

    /// Read or save a value on a task. The first value saved stays.
    pub(crate) fn task_memo(&self, task: u64, name: &str, new: Option<&Value>) -> Result<Option<Value>, DurableError> {
        match new {
            Some(value) => self.inner.storage.memo_get_or_set(task, name, value).map(Some),
            None => self.inner.storage.memo_get(task, name),
        }
    }
}
