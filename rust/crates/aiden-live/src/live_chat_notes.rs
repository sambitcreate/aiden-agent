//! Ported from renderer/lib/live-chat-notes.test.ts (implementation: `renderer/lib/live-chat-notes.ts`)

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::live_chat_tools::{LiveChatNoteKind, live_chat_note_text};

/// Boxed turn-read future.
pub type TurnFuture = Pin<Box<dyn Future<Output = Option<LiveChatTurn>> + Send>>;

/// Activity for the chats the window knows, as main reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveChatActivity {
    /// Chats with a running reply.
    pub active_chat_ids: HashSet<String>,
    /// Chats waiting for an approval.
    pub approval_chat_ids: HashSet<String>,
    /// Chats waiting for an answer.
    pub input_chat_ids: HashSet<String>,
}

/// How a chat's last reply ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveChatEnding {
    /// Finished.
    Finished,
    /// Failed.
    Failed,
    /// Stopped by the person.
    Stopped,
}

/// The chat's latest turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveChatTurn {
    /// The newest user-side message is one Live sent.
    pub by_voice: bool,
    /// How the reply ended.
    pub ending: Option<LiveChatEnding>,
}

#[derive(Clone)]
struct Watched {
    chat_id: String,
    title: String,
    active: bool,
    approval: bool,
    input: bool,
    fresh: bool,
}

struct State {
    watched: Vec<Watched>,
    generation: u64,
    last: Option<LiveChatActivity>,
}

type NoteFn = Arc<dyn Fn(String) + Send + Sync>;
type TurnFn = Arc<dyn Fn(String) -> TurnFuture + Send + Sync>;

/// Watches chats Live sent to and sends one spoken note per meaningful change.
#[derive(Clone)]
pub struct LiveChatNoteWatcher {
    state: Arc<Mutex<State>>,
    note: NoteFn,
    turn: TurnFn,
}

const MAX_WATCHED: usize = 12;

enum Action {
    Note(LiveChatNoteKind),
    Ending,
}

impl LiveChatNoteWatcher {
    /// Creates a watcher.
    pub fn new(
        note: impl Fn(String) + Send + Sync + 'static,
        turn: impl Fn(String) -> TurnFuture + Send + Sync + 'static,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(State { watched: Vec::new(), generation: 0, last: None })),
            note: Arc::new(note),
            turn: Arc::new(turn),
        }
    }

    /// Live sent a message to this chat in this session.
    pub fn watch(&self, chat_id: &str, title: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = state.watched.iter_mut().find(|entry| entry.chat_id == chat_id) {
            if !title.is_empty() {
                entry.title = title.to_owned();
            }
            return;
        }
        if state.watched.len() >= MAX_WATCHED {
            state.watched.remove(0);
        }
        let last = state.last.clone();
        state.watched.push(Watched {
            chat_id: chat_id.to_owned(),
            title: title.to_owned(),
            active: last.as_ref().is_some_and(|last| last.active_chat_ids.contains(chat_id)),
            approval: last.as_ref().is_some_and(|last| last.approval_chat_ids.contains(chat_id)),
            input: last.as_ref().is_some_and(|last| last.input_chat_ids.contains(chat_id)),
            fresh: last.is_none(),
        });
    }

    /// Forget everything and drop reads in flight.
    pub fn reset(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.watched.clear();
        state.last = None;
        state.generation += 1;
    }

    /// Whether a chat is watched.
    pub fn is_watching(&self, chat_id: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.watched.iter().any(|entry| entry.chat_id == chat_id)
    }

    /// Compares new activity with what each watched chat had and sends notes for changes.
    pub fn observe(&self, activity: LiveChatActivity) {
        let actions: Vec<(String, String, Action, u64)> = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.last = Some(activity.clone());
            let generation = state.generation;
            let mut actions = Vec::new();
            for entry in &mut state.watched {
                let chat_id = entry.chat_id.clone();
                let active = activity.active_chat_ids.contains(&chat_id);
                let approval = activity.approval_chat_ids.contains(&chat_id);
                let input = activity.input_chat_ids.contains(&chat_id);
                if entry.fresh {
                    entry.active = active;
                    entry.approval = approval;
                    entry.input = input;
                    entry.fresh = false;
                    continue;
                }
                if approval && !entry.approval {
                    actions.push((
                        chat_id.clone(),
                        entry.title.clone(),
                        Action::Note(LiveChatNoteKind::Approval),
                        generation,
                    ));
                }
                if input && !entry.input {
                    actions.push((
                        chat_id.clone(),
                        entry.title.clone(),
                        Action::Note(LiveChatNoteKind::Question),
                        generation,
                    ));
                }
                if entry.active && !active {
                    actions.push((chat_id.clone(), entry.title.clone(), Action::Ending, generation));
                }
                entry.active = active;
                entry.approval = approval;
                entry.input = input;
            }
            actions
        };
        for (chat_id, title, action, generation) in actions {
            let state = Arc::clone(&self.state);
            let note = Arc::clone(&self.note);
            let turn = Arc::clone(&self.turn);
            tokio::spawn(async move {
                let result = turn(chat_id.clone()).await;
                let Some(result) = result else { return };
                if !result.by_voice {
                    return;
                }
                {
                    let state = state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.generation != generation || !state.watched.iter().any(|entry| entry.chat_id == chat_id) {
                        return;
                    }
                }
                match action {
                    Action::Note(kind) => note(live_chat_note_text(kind, &title)),
                    Action::Ending => match result.ending {
                        Some(LiveChatEnding::Finished) => note(live_chat_note_text(LiveChatNoteKind::Finished, &title)),
                        Some(LiveChatEnding::Failed) => note(live_chat_note_text(LiveChatNoteKind::Failed, &title)),
                        _ => {}
                    },
                }
            });
        }
    }
}

/// The newest assistant reply's ending.
pub fn live_chat_ending(messages: &[TurnMessage]) -> Option<LiveChatEnding> {
    let last = messages.iter().rev().find(|message| message.role == "assistant")?;
    if last.timeline_status.as_deref() == Some("cancelled") {
        return Some(LiveChatEnding::Stopped);
    }
    if last.provider_failure || last.timeline_status.as_deref() == Some("failed") {
        return Some(LiveChatEnding::Failed);
    }
    Some(LiveChatEnding::Finished)
}

/// One transcript message for turn inspection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnMessage {
    /// Role (`user`, `assistant`, ...).
    pub role: String,
    /// Input source (`voice`).
    pub input_source: Option<String>,
    /// Set when a hook refused the message.
    pub hook_blocked: bool,
    /// Notice row.
    pub notice: bool,
    /// Provider failure marker.
    pub provider_failure: bool,
    /// Timeline status.
    pub timeline_status: Option<String>,
}

/// The newest turn: was its message Live's, and how did the reply end.
pub fn live_chat_turn(messages: &[TurnMessage]) -> LiveChatTurn {
    let mut last_user: Option<usize> = None;
    for index in (0..messages.len()).rev() {
        let message = &messages[index];
        if message.role == "user" && !message.notice {
            last_user = Some(index);
            break;
        }
    }
    let Some(last_user) = last_user else {
        return LiveChatTurn { by_voice: false, ending: None };
    };
    let message = &messages[last_user];
    LiveChatTurn {
        by_voice: message.input_source.as_deref() == Some("voice") && !message.hook_blocked,
        ending: live_chat_ending(&messages[last_user + 1..]),
    }
}
