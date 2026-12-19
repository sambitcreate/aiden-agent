//! `main/services/chat-activity-core.ts`: turns stream ownership into a small per-chat signal.
//!
//! Stream ids make begin and settle idempotent; counts keep the signal right when one chat has
//! several kinds of work. Prompts are keyed by their id and belong to a chat through the stream
//! that raised them, so a prompt from a stream the registry doesn't own is ignored, and settling
//! a stream withdraws every prompt it still holds.

use aiden_shared::chat_activity::ChatActivitySnapshot;
use indexmap::IndexMap;

/// `ChatAttentionKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatAttentionKind {
    /// A tool approval.
    Approval,
    /// A question.
    Input,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Attention {
    /// The stream or background run that raised it.
    source: String,
    chat_id: String,
    kind: ChatAttentionKind,
}

/// Every running turn, background run and waiting prompt, as [`ChatActivityRegistry::reconcile`]
/// reads them.
#[derive(Debug, Clone, Default)]
pub struct ChatActivityNow {
    /// `(stream id, chat id)`.
    pub streams: Vec<(String, String)>,
    /// `(run id, chat id)`.
    pub background_runs: Vec<(String, String)>,
    /// `(prompt id, chat id, kind)`.
    pub prompts: Vec<(String, String, ChatAttentionKind)>,
}

/// `ChatActivityRegistry`.
pub struct ChatActivityRegistry {
    stream_chat_ids: IndexMap<String, String>,
    background_run_chat_ids: IndexMap<String, String>,
    active_stream_counts: IndexMap<String, usize>,
    active_background_run_counts: IndexMap<String, usize>,
    attention: IndexMap<String, Attention>,
    background_attention: IndexMap<String, Attention>,
    revision: u64,
    on_change: Box<dyn FnMut(ChatActivitySnapshot)>,
}

impl std::fmt::Debug for ChatActivityRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatActivityRegistry").field("snapshot", &self.snapshot()).finish_non_exhaustive()
    }
}

/// Adds one; whether it was the chat's first.
fn count_up(counts: &mut IndexMap<String, usize>, chat_id: &str) -> bool {
    let count = counts.entry(chat_id.to_owned()).or_default();
    *count += 1;
    *count == 1
}

/// Takes one away; whether it was the chat's last.
fn count_down(counts: &mut IndexMap<String, usize>, chat_id: &str) -> bool {
    match counts.get_mut(chat_id) {
        Some(count) if *count > 1 => {
            *count -= 1;
            false
        }
        _ => {
            counts.shift_remove(chat_id);
            true
        }
    }
}

/// Withdraws what `gone` matches; whether there was anything.
fn withdraw(attention: &mut IndexMap<String, Attention>, gone: impl Fn(&Attention) -> bool) -> bool {
    let before = attention.len();
    attention.retain(|_, entry| !gone(entry));
    attention.len() != before
}

impl ChatActivityRegistry {
    /// A registry that hands every visible change to `on_change`.
    pub fn new(on_change: impl FnMut(ChatActivitySnapshot) + 'static) -> Self {
        Self {
            stream_chat_ids: IndexMap::new(),
            background_run_chat_ids: IndexMap::new(),
            active_stream_counts: IndexMap::new(),
            active_background_run_counts: IndexMap::new(),
            attention: IndexMap::new(),
            background_attention: IndexMap::new(),
            revision: 0,
            on_change: Box::new(on_change),
        }
    }

    /// `begin`: a stream runs for a chat.
    pub fn begin(&mut self, stream_id: &str, chat_id: &str) {
        match self.stream_chat_ids.get(stream_id) {
            Some(existing) if existing == chat_id => return,
            Some(_) => self.settle(stream_id),
            None => {}
        }
        self.stream_chat_ids.insert(stream_id.to_owned(), chat_id.to_owned());
        if count_up(&mut self.active_stream_counts, chat_id) {
            self.publish();
        }
    }

    /// `settle`: a stream ended, with every prompt it still held.
    pub fn settle(&mut self, stream_id: &str) {
        let Some(chat_id) = self.stream_chat_ids.shift_remove(stream_id) else { return };
        let withdrew = withdraw(&mut self.attention, |entry| entry.source == stream_id);
        if count_down(&mut self.active_stream_counts, &chat_id) || withdrew {
            self.publish();
        }
    }

    /// `beginBackgroundSubagent`: a background run works on an otherwise idle chat.
    pub fn begin_background_subagent(&mut self, run_id: &str, chat_id: &str) {
        match self.background_run_chat_ids.get(run_id) {
            Some(existing) if existing == chat_id => return,
            Some(_) => self.settle_background_subagent(run_id),
            None => {}
        }
        self.background_run_chat_ids.insert(run_id.to_owned(), chat_id.to_owned());
        if count_up(&mut self.active_background_run_counts, chat_id) {
            self.publish();
        }
    }

    /// `settleBackgroundSubagent`: a background run ended.
    pub fn settle_background_subagent(&mut self, run_id: &str) {
        let withdrew = withdraw(&mut self.background_attention, |entry| entry.source == run_id);
        let ended = self
            .background_run_chat_ids
            .shift_remove(run_id)
            .is_some_and(|chat_id| count_down(&mut self.active_background_run_counts, &chat_id));
        if ended || withdrew {
            self.publish();
        }
    }

    /// `settleBackgroundSubagentsForChat`: a chat was deleted.
    pub fn settle_background_subagents_for_chat(&mut self, chat_id: &str) {
        let withdrew = withdraw(&mut self.background_attention, |entry| entry.chat_id == chat_id);
        self.background_run_chat_ids.retain(|_, tracked| tracked != chat_id);
        if self.active_background_run_counts.shift_remove(chat_id).is_some() || withdrew {
            self.publish();
        }
    }

    /// `requestAttention`: a prompt raised by a running turn now waits on the person.
    pub fn request_attention(&mut self, prompt_id: &str, stream_id: &str, kind: ChatAttentionKind) {
        let Some(chat_id) = self.stream_chat_ids.get(stream_id).cloned() else { return };
        let entry = Attention { source: stream_id.to_owned(), chat_id, kind };
        self.change_attention(|registry| {
            registry.attention.insert(prompt_id.to_owned(), entry);
        });
    }

    /// `resolveAttention`: the prompt was answered, cancelled, or detached.
    pub fn resolve_attention(&mut self, prompt_id: &str) {
        self.change_attention(|registry| {
            registry.attention.shift_remove(prompt_id);
        });
    }

    /// `requestBackgroundAttention`: a subagent's prompt now waits on the person.
    pub fn request_background_attention(
        &mut self,
        prompt_id: &str,
        run_id: &str,
        chat_id: &str,
        kind: ChatAttentionKind,
    ) {
        let entry = Attention { source: run_id.to_owned(), chat_id: chat_id.to_owned(), kind };
        self.change_attention(|registry| {
            registry.background_attention.insert(prompt_id.to_owned(), entry);
        });
    }

    /// `resolveBackgroundAttention`: the subagent's prompt was answered, timed out, or cancelled.
    pub fn resolve_background_attention(&mut self, prompt_id: &str) {
        self.change_attention(|registry| {
            registry.background_attention.shift_remove(prompt_id);
        });
    }

    /// `touch`: a new revision with the same chats, for a change the lists can't show.
    pub fn touch(&mut self) {
        self.publish();
    }

    /// Settles and begins what changed since the last call, so an owner that keeps its own turns
    /// and prompts can't leave a chat busy or waiting.
    pub fn reconcile(&mut self, now: &ChatActivityNow) {
        let waits = |id: &str| now.prompts.iter().any(|(prompt, ..)| prompt == id);
        let answered: Vec<String> = self.attention.keys().filter(|id| !waits(id)).cloned().collect();
        let answered_background: Vec<String> =
            self.background_attention.keys().filter(|id| !waits(id)).cloned().collect();
        let ended = |owned: &IndexMap<String, String>, running: &[(String, String)]| -> Vec<String> {
            owned.keys().filter(|id| !running.iter().any(|(running, _)| running == *id)).cloned().collect()
        };
        let streams = ended(&self.stream_chat_ids, &now.streams);
        let runs = ended(&self.background_run_chat_ids, &now.background_runs);
        answered.iter().for_each(|id| self.resolve_attention(id));
        answered_background.iter().for_each(|id| self.resolve_background_attention(id));
        streams.iter().for_each(|id| self.settle(id));
        runs.iter().for_each(|id| self.settle_background_subagent(id));
        for (stream_id, chat_id) in &now.streams {
            self.begin(stream_id, chat_id);
        }
        for (run_id, chat_id) in &now.background_runs {
            self.begin_background_subagent(run_id, chat_id);
        }
        for (prompt_id, chat_id, kind) in &now.prompts {
            match now.streams.iter().find(|(_, owner)| owner == chat_id) {
                Some((stream_id, _)) => {
                    self.resolve_background_attention(prompt_id);
                    self.request_attention(prompt_id, stream_id, *kind);
                }
                // Nothing runs in the chat: a subagent asks, or a question outlived its turn.
                None => self.request_background_attention(prompt_id, prompt_id, chat_id, *kind),
            }
        }
    }

    /// `snapshot`.
    #[must_use]
    pub fn snapshot(&self) -> ChatActivitySnapshot {
        let waiting = |kind: ChatAttentionKind| {
            let mut chats: Vec<String> = Vec::new();
            for entry in self.attention.values().chain(self.background_attention.values()) {
                if entry.kind == kind && !chats.contains(&entry.chat_id) {
                    chats.push(entry.chat_id.clone());
                }
            }
            chats
        };
        ChatActivitySnapshot {
            revision: self.revision,
            active_chat_ids: self.active_stream_counts.keys().cloned().collect(),
            background_subagent_chat_ids: self.active_background_run_counts.keys().cloned().collect(),
            approval_chat_ids: waiting(ChatAttentionKind::Approval),
            input_chat_ids: waiting(ChatAttentionKind::Input),
        }
    }

    /// Publishes only a chat-level change; another prompt in a waiting chat is not one.
    fn change_attention(&mut self, change: impl FnOnce(&mut Self)) {
        let waiting = |registry: &Self| {
            let mut snapshot = registry.snapshot();
            snapshot.approval_chat_ids.sort();
            snapshot.input_chat_ids.sort();
            (snapshot.approval_chat_ids, snapshot.input_chat_ids)
        };
        let before = waiting(self);
        change(self);
        if waiting(self) != before {
            self.publish();
        }
    }

    fn publish(&mut self) {
        self.revision += 1;
        let snapshot = self.snapshot();
        (self.on_change)(snapshot);
    }
}
