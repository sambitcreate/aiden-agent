//! A long history is counted beside the window. main counts in its main process and the composer
//! draws the last answer meanwhile (context-pressure-feed.ts).

use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, PoisonError};

use aiden_agent_core::AgentMessage;
use aiden_chat_orchestration::generation::{
    ChatContextPressure, GenerationContextOptions, project_chat_context_pressure,
};
use aiden_generation_core::messages::attachments_for_pricing;
use aiden_json::JsString;
use aiden_protocol::{Attachment, ChatMessage, ChatRole};

use super::{PRICED, person_message, same_options, weak_matches};
use crate::app::App;

/// From this many bytes on, a history is counted beside the window.
const LONG_HISTORY: usize = 256 * 1024;
/// What a message costs to walk, however short it is.
const PER_MESSAGE: usize = 256;
/// A reply that is being written counts again after this many more bytes.
const STREAM_STEP: usize = 2048;
/// Answers kept: two chats, each with and without its draft, and room for the one just left.
const KEPT: usize = 6;

/// How much there is to walk in `messages`.
pub(crate) fn weight(messages: &[AgentMessage]) -> usize {
    let tokens: f64 = messages.iter().map(aiden_compaction::engine::estimate_tokens).sum();
    messages.len() * PER_MESSAGE + tokens as usize * 4
}

/// The parts the next request of a chat is made of.
pub(in crate::hosts::transcript) struct NextRequest<'a> {
    pub(in crate::hosts::transcript) chat_id: &'a str,
    pub(in crate::hosts::transcript) with_draft: bool,
    /// The journal and its [`weight`].
    pub(in crate::hosts::transcript) journal: Option<(Arc<Vec<AgentMessage>>, usize)>,
    /// The visible messages the journal does not hold yet.
    pub(in crate::hosts::transcript) unread: &'a [ChatMessage],
    pub(in crate::hosts::transcript) streaming: Option<&'a str>,
    pub(in crate::hosts::transcript) draft_text: &'a str,
    pub(in crate::hosts::transcript) draft_files: &'a [Attachment],
    /// [`super::draft_key`] of the draft.
    pub(in crate::hosts::transcript) draft: Option<&'a str>,
}

/// One visible message as the count reads it.
struct Said {
    person: bool,
    text: JsString,
    files: Vec<Attachment>,
    at: f64,
}

/// [`NextRequest`] on its way to the thread that counts it.
pub(in crate::hosts::transcript) struct Parts {
    journal: Option<Arc<Vec<AgentMessage>>>,
    unread: Vec<Said>,
    streaming: Option<String>,
    draft: Option<(JsString, Vec<Attachment>)>,
}

impl NextRequest<'_> {
    fn is_long(&self) -> bool {
        let journal = self.journal.as_ref().map_or(0, |(_, weight)| *weight);
        let unread: usize = self.unread.iter().map(|message| PER_MESSAGE + message.content.as_str().len()).sum();
        journal + unread >= LONG_HISTORY
    }

    fn key(&self) -> LongKey {
        let mut visible = DefaultHasher::new();
        for message in self.unread {
            message.id.hash(&mut visible);
            message.content.as_str().len().hash(&mut visible);
            message.hook_blocked.is_some().hash(&mut visible);
            message.attachments.as_ref().map(Vec::len).hash(&mut visible);
        }
        LongKey {
            journal: self.journal.as_ref().map(|(journal, _)| Arc::downgrade(journal)),
            visible: (self.unread.len(), visible.finish()),
            streaming: self.streaming.map(|text| text.len() / STREAM_STEP),
            draft: self.draft.map(str::to_owned),
        }
    }

    pub(in crate::hosts::transcript) fn parts(&self, options: &GenerationContextOptions) -> Parts {
        // Never with their bytes: a picture counts the same without them.
        let files = |files: &[Attachment]| attachments_for_pricing(files, options.supports_pdf);
        let said = self.unread.iter().filter(|message| message.hook_blocked.is_none());
        let said = said.filter(|message| !matches!(message.role, ChatRole::System)).map(|message| Said {
            person: matches!(message.role, ChatRole::User),
            text: message.content.clone(),
            files: files(message.attachments.as_deref().unwrap_or_default()),
            at: message.created_at,
        });
        Parts {
            journal: self.journal.as_ref().map(|(journal, _)| Arc::clone(journal)),
            unread: said.collect(),
            streaming: self.streaming.map(str::to_owned),
            draft: self.draft.is_some().then(|| (JsString::from(self.draft_text), files(self.draft_files))),
        }
    }
}

impl Parts {
    /// The messages of the next request, as far as a count needs them.
    pub(in crate::hosts::transcript) fn messages(
        self,
        options: &GenerationContextOptions,
        now: f64,
    ) -> Vec<AgentMessage> {
        use aiden_chat_orchestration::history::seed_message;
        let mut messages = self.journal.map_or_else(Vec::new, |journal| journal.as_ref().clone());
        for said in self.unread {
            messages.extend(if said.person && !said.files.is_empty() {
                person_message(&said.text, &said.files, options, said.at)
            } else {
                seed_message(if said.person { "user" } else { "assistant" }, said.text.as_str(), said.at)
            });
        }
        messages.extend(self.streaming.and_then(|text| seed_message("assistant", text.as_str(), now)));
        messages.extend(self.draft.and_then(|(text, files)| person_message(&text, &files, options, now)));
        messages
    }
}

/// What tells one count of a long history from another.
struct LongKey {
    journal: Option<std::sync::Weak<Vec<AgentMessage>>>,
    visible: (usize, u64),
    streaming: Option<usize>,
    draft: Option<String>,
}

impl PartialEq for LongKey {
    fn eq(&self, other: &Self) -> bool {
        self.visible == other.visible
            && self.streaming == other.streaming
            && self.draft == other.draft
            && match (&self.journal, &other.journal) {
                (Some(a), Some(b)) => weak_matches(a, b),
                (a, b) => a.is_none() && b.is_none(),
            }
    }
}

struct Counted {
    chat_id: String,
    with_draft: bool,
    key: LongKey,
    options: GenerationContextOptions,
    pressure: ChatContextPressure,
}

/// The counts of long histories, one for each chat with and without its draft.
#[derive(Default)]
pub(super) struct LongHistories {
    counted: VecDeque<Counted>,
    counting: bool,
    /// The chat whose drawn reading is older than what it shows.
    behind: Option<String>,
}

impl LongHistories {
    fn forget(&mut self, chat_id: &str, with_draft: bool) {
        self.counted.retain(|one| one.chat_id != chat_id || one.with_draft != with_draft);
    }
}

impl App {
    /// The reading of a long history. `None` when it is short: the caller counts it at once.
    /// `Some(None)` while there is no answer yet.
    pub(in crate::hosts::transcript) fn long_history_pressure(
        &self,
        request: &NextRequest<'_>,
        options: &GenerationContextOptions,
        now: f64,
    ) -> Option<Option<ChatContextPressure>> {
        let slot = self.kernel.slots.peek(&PRICED).filter(|_| request.is_long())?;
        let key = request.key();
        let mut readings = slot.lock().unwrap_or_else(PoisonError::into_inner);
        let long = &mut readings.long;
        let last =
            long.counted.iter().find(|one| one.chat_id == request.chat_id && one.with_draft == request.with_draft);
        let current = last.is_some_and(|one| one.key == key && same_options(&one.options, options));
        let answer = last.map(|one| ChatContextPressure { computed_at: now, ..one.pressure.clone() });
        if request.with_draft {
            long.behind = (!current).then(|| request.chat_id.to_owned());
        }
        if current {
            return Some(answer);
        }
        // One at a time: the answer's own refresh asks for what has changed since.
        if !std::mem::replace(&mut long.counting, true) {
            drop(readings);
            self.count_long_history(request, key, options.clone(), now);
        }
        // Without the draft it decides whether a chat is compacted: never by an old count.
        Some(answer.filter(|_| request.with_draft))
    }

    fn count_long_history(&self, request: &NextRequest<'_>, key: LongKey, options: GenerationContextOptions, now: f64) {
        let (parts, chat_id, with_draft) = (request.parts(&options), request.chat_id.to_owned(), request.with_draft);
        let work = move || {
            let pressure = project_chat_context_pressure(&parts.messages(&options, now), &options, now);
            Ok(Counted { chat_id, with_draft, key, options, pressure })
        };
        let started = self.run_apart(work, |app, counted| {
            let done = counted.is_ok();
            app.long_history_counted(counted.ok());
            if done {
                app.sync();
            }
        });
        if started.is_err() {
            self.long_history_counted(None);
        }
    }

    fn long_history_counted(&self, counted: Option<Counted>) {
        let Some(slot) = self.kernel.slots.peek(&PRICED) else { return };
        let mut readings = slot.lock().unwrap_or_else(PoisonError::into_inner);
        let long = &mut readings.long;
        long.counting = false;
        if let Some(counted) = counted {
            long.forget(&counted.chat_id, counted.with_draft);
            long.counted.push_front(counted);
            long.counted.truncate(KEPT);
        }
    }

    /// The chat's drawn reading is still the one from before its last change.
    pub(crate) fn context_reading_is_behind(&self, chat_id: &str) -> bool {
        self.kernel.slots.peek(&PRICED).is_some_and(|slot| {
            slot.lock().unwrap_or_else(PoisonError::into_inner).long.behind.as_deref() == Some(chat_id)
        })
    }
}
