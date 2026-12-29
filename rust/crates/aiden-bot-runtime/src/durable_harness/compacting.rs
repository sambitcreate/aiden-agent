//! Shortening a conversation: the summary that takes the place of its older entries.

use aiden_agent_runtime::media::limits::classify_media_rejection;
use aiden_agent_runtime::media::{PICTURES_REFUSED, newest_images_never_went_through};

use super::*;

/// What a summary reads as in the conversation (pi-durable `compaction.js:13-14`).
const SUMMARY_PREFIX: &str =
    "The conversation history before this point was compacted into the following summary:\n\n<summary>\n";
const SUMMARY_SUFFIX: &str = "\n</summary>";

/// While it lives, the chat says that the Bot is tidying up its conversation.
pub(crate) struct Tidying(DurableConversation);

impl Drop for Tidying {
    fn drop(&mut self) {
        self.0.show_tidying(false);
    }
}

impl DurableConversation {
    /// Start a durable compaction task on this conversation (`root.compact()`).
    /// Returns the durable task id. If the harness closes mid-compaction, the task stays `"pending"`
    /// so reopening leaves scheduling paused without resuming compaction.
    pub fn compact(&self) -> Result<u64, DurableError> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(DurableError::Closed);
        }
        let task = self.inner.storage.insert_compaction_task(&self.inner.id)?;
        let conv = self.clone();
        let task_id = task.id;
        tokio::spawn(async move {
            let _ = conv.inner.storage.update_compaction_task_status(task_id, "running");
            let signal = BotSignal::new();
            let entries = conv.inner.storage.active_context(&conv.inner.id, None).unwrap_or_default();
            let messages: Vec<Value> = entries.iter().flat_map(|e| e.model.clone()).collect();
            let agent = lock(&conv.inner.agent).clone();
            let request = DurableModelRequest {
                conversation_id: conv.inner.id.clone(),
                model: agent.model,
                system_prompt: Some("Summarize the conversation concisely.".to_owned()),
                messages,
                tool_names: Vec::new(),
            };
            let mut changes = conv.inner.notifier.subscribe();
            let result = tokio::select! {
                biased;
                _ = async {
                    loop {
                        if conv.inner.closed.load(Ordering::SeqCst) {
                            signal.abort(HARNESS_CLOSING);
                            break;
                        }
                        if changes.recv().await.is_err() {
                            break;
                        }
                    }
                } => None,
                res = conv.inner.models.generate(request, signal.clone()) => Some(res),
            };
            if conv.inner.closed.load(Ordering::SeqCst) {
                let _ = conv.inner.storage.update_compaction_task_status(task_id, "pending");
                return;
            }
            if let Some(Ok(_summary)) = result {
                let _ = conv.inner.storage.update_compaction_task_status(task_id, "terminal");
            } else {
                let _ = conv.inner.storage.update_compaction_task_status(task_id, "pending");
            }
        });
        Ok(task.id)
    }

    /// Append a `pi.compaction` head marker whose `head` points to `first_kept` (or itself).
    pub fn append_compaction(
        &self,
        first_kept: Option<u64>,
        data: Option<Value>,
        summary: &str,
    ) -> Result<EntryRecord, DurableError> {
        if summary.trim().is_empty() {
            return Err(DurableError::Other("Compaction failed: the summary is empty".to_owned()));
        }
        // A user message, as pi-durable writes it (`compaction.js:377`): a conversation may not open
        // with an assistant's.
        let text = format!("{SUMMARY_PREFIX}{summary}{SUMMARY_SUFFIX}");
        let model =
            vec![json!({ "role": "user", "content": [{ "type": "text", "text": text }], "timestamp": now_ms() })];
        let rec = match first_kept {
            Some(_) => self.inner.storage.append_entry(&self.inner.id, "pi.compaction", first_kept, data, model)?,
            None => self.inner.storage.append_self_head(&self.inner.id, "pi.compaction", data, model)?,
        };
        let _ = self.inner.notifier.send(());
        Ok(rec)
    }

    pub(crate) fn tidying(&self) -> Tidying {
        self.show_tidying(true);
        Tidying(self.clone())
    }

    fn show_tidying(&self, tidying: bool) {
        lock(&self.inner.live).tidying = tidying;
        let _ = self.inner.notifier.send(());
    }

    /// Gives `failed` the person's words when the provider refused the pictures they just sent: those are
    /// never cut (see [`super::trim_request_images`]), so only the person can make them fewer.
    pub(super) fn name_refused_pictures(&self, failed: &mut AssistantMessage) -> Result<(), DurableError> {
        if classify_media_rejection(failed).is_some() {
            let entries = self.context(None)?.entries;
            if newest_images_never_went_through(entries.iter().flat_map(|entry| &entry.model).filter_map(media_turn)) {
                failed.error_message = Some(PICTURES_REFUSED.to_owned());
            }
        }
        Ok(())
    }

    /// The model the conversation answers with.
    pub(crate) fn model(&self) -> Option<DurableModelRef> {
        lock(&self.inner.agent).model.clone()
    }

    /// The turn ends without an answer, and the chat says why.
    pub(super) fn fail_turn(&self, error: String) -> Result<TurnEnd, DurableError> {
        let message = json!({
            "role": "assistant", "stopReason": "error", "errorMessage": error,
            "content": [], "timestamp": now_ms(),
        });
        self.append_assistant(message, &[], false)?;
        Ok(TurnEnd::unanswered("model_error", Some(error)))
    }

    /// Let the model's side shorten the conversation before a request. `None`: the turn was stopped.
    pub(super) async fn make_room(&self, signal: &BotSignal) -> Option<Result<(), String>> {
        tokio::select! {
            biased;
            () = signal.cancelled() => None,
            room = self.inner.models.make_room(self.clone(), signal.clone()) => (!signal.aborted()).then_some(room),
        }
    }

    /// Ask the model's side whether the request that ended with `failed` can go again, shorter or later.
    /// If it can, what it had written so far is saved and the turn goes back to before its request.
    pub(super) async fn recover(
        &self,
        failed: &AssistantMessage,
        before: ModelFailures,
        signal: &BotSignal,
    ) -> Result<Option<Result<bool, String>>, DurableError> {
        let recovered = tokio::select! {
            biased;
            () = signal.cancelled() => None,
            recovered = self.inner.models.recover(self.clone(), failed.clone(), before, signal.clone()) => {
                (!signal.aborted()).then_some(recovered)
            }
        };
        match &recovered {
            Some(Ok(false)) => {}
            Some(Ok(true)) => self.end_partial(false)?,
            Some(Err(_)) => self.end_partial(true)?,
            // Stopped keeps what was written; closing goes back to before the request.
            None => self.end_partial(signal.reason().as_deref() != Some(HARNESS_CLOSING))?,
        }
        Ok(recovered)
    }
}
