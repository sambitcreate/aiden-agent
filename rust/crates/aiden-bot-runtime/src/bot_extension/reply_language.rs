//! The reply-language reminder after a compaction (`bot-extension.ts`: `captureHumanLanguageSample`,
//! `withPostCompactionLanguageReminder`): the first run that goes on from a summary is told which
//! language the person last wrote in.

use std::sync::{Mutex, MutexGuard, PoisonError};

use aiden_bots::memory::compaction::{
    format_reply_language_reminder, sanitize_reply_language_sample, select_reply_language_sample,
};
use aiden_bots::memory::review::memory_provenance;

use crate::bot_compaction::{DurableMemoryConversation, durable_to_memory_entry};
use crate::bot_execution::BotBeforeCompact;
use crate::bot_input_entry::BOT_ROUTINE_INPUT_KIND;
use crate::bot_owner_request::{BotRunInputForJudge, owner_words_of};

#[derive(Default)]
struct State {
    /// The newest sample of what the person wrote.
    sample: Option<String>,
    /// A compaction ran since the last reminder.
    pending: bool,
    /// The reminder, and the run it belongs to.
    reminder: Option<(String, String)>,
}

/// What one Bot's requests need to stay in the person's language.
#[derive(Default)]
pub(super) struct ReplyLanguage(Mutex<State>);

impl ReplyLanguage {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps a sample of the newest input the person wrote. A routine's, peer's, chat's or another
    /// Bot's words are never one, and neither is a slash command.
    pub(super) fn heard(&self, inputs: &[BotRunInputForJudge]) {
        let sample = inputs
            .iter()
            .rev()
            .filter(|input| input.kind != BOT_ROUTINE_INPUT_KIND)
            .filter_map(owner_words_of)
            .find_map(|words| sanitize_reply_language_sample(&words));
        if sample.is_some() {
            self.state().sample = sample;
        }
    }

    /// A compaction begins. After a restart nothing was heard yet, so the sample comes from what is
    /// being summarized.
    pub(super) fn compacting(&self, compaction: &BotBeforeCompact) {
        let unheard = {
            let mut state = self.state();
            state.pending = true;
            state.reminder = None;
            state.sample.is_none()
        };
        let (true, Some(conversation), Some(floor)) = (unheard, &compaction.conversation, compaction.entries.first())
        else {
            return;
        };
        let floor = floor.id.to_string();
        let Ok(provenance) = memory_provenance(&DurableMemoryConversation(conversation.clone()), Some(&floor)) else {
            return;
        };
        let entries: Vec<_> = compaction.entries.iter().map(durable_to_memory_entry).collect();
        self.state().sample = select_reply_language_sample(&entries, &provenance);
    }

    /// The reminder for a request of the run `run_key`: every request of the first run after a
    /// compaction has it, and no later one.
    pub(super) fn reminder(&self, run_key: impl FnOnce() -> String) -> Option<String> {
        let mut state = self.state();
        if !state.pending && state.reminder.is_none() {
            return None;
        }
        let run_key = run_key();
        if std::mem::take(&mut state.pending) {
            let text = state.sample.as_deref().map(format_reply_language_reminder);
            state.reminder = text.map(|text| (run_key.clone(), text));
        }
        state.reminder.take_if(|(owner, _)| *owner != run_key);
        state.reminder.as_ref().map(|(_, text)| text.clone())
    }
}
