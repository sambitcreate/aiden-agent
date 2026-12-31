//! A Bot conversation watch whose frames carry the whole active transcript
//! (`main/services/bot-runtime/active-transcript-watch.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::durable_harness::{
    ActiveContext, ConversationView, DurableConversation, DurableConversationWatch, DurableError, EntryRecord,
    LIVE_DOC_KEY, WatchEnd,
};

/// One frame: the conversation's documents and its whole active transcript, head marker first.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveConversationView {
    pub conversation_id: String,
    pub docs: HashMap<String, Value>,
    pub entries: Vec<EntryRecord>,
}

/// Async active-context reader port (implemented by [`DurableConversation`]).
pub trait ActiveContextReader: Send + Sync {
    fn read_context(
        &self,
        at: Option<u64>,
    ) -> Pin<Box<dyn Future<Output = Result<ActiveContext, DurableError>> + Send>>;
}

impl ActiveContextReader for DurableConversation {
    fn read_context(
        &self,
        at: Option<u64>,
    ) -> Pin<Box<dyn Future<Output = Result<ActiveContext, DurableError>> + Send>> {
        let res = self.context(at);
        Box::pin(async move { res })
    }
}

/// Newest entry ID a window shows, or what the window starts after when empty.
fn newest_shown(entries: &[EntryRecord], before: Option<u64>) -> Option<u64> {
    let mut newest = before;
    for entry in entries {
        if newest.is_none_or(|n| entry.id > n) {
            newest = Some(entry.id);
        }
    }
    newest
}

/// Folds windowed `ConversationView` frames into the full active transcript.
pub struct ActiveTranscript {
    reader: Arc<dyn ActiveContextReader>,
    entries: Vec<EntryRecord>,
    through: Option<u64>,
}

impl ActiveTranscript {
    /// Create a new folder backed by `reader`.
    pub fn new(reader: Arc<dyn ActiveContextReader>) -> Self {
        Self { reader, entries: Vec::new(), through: None }
    }

    /// Current active entries.
    pub fn entries(&self) -> &[EntryRecord] {
        &self.entries
    }

    async fn read_as_of(&mut self, through: Option<u64>) -> Result<(), DurableError> {
        match through {
            None => {
                self.entries.clear();
            }
            Some(cap) => {
                let active = self.reader.read_context(Some(cap)).await?;
                self.entries = active.entries.into_iter().filter(|e| e.id <= cap).collect();
            }
        }
        self.through = through;
        Ok(())
    }

    /// First frame of a watch: read the active transcript up to what the window shows.
    pub async fn start(&mut self, view: &ConversationView) -> Result<Vec<EntryRecord>, DurableError> {
        self.read_as_of(newest_shown(&view.entries, view.before)).await?;
        Ok(self.entries.clone())
    }

    /// Later frame: append newer entries, or re-read after a head marker or skipped stretch.
    pub async fn advance(&mut self, view: &ConversationView) -> Result<Vec<EntryRecord>, DurableError> {
        let through = newest_shown(&view.entries, view.before);
        let Some(through_id) = through else {
            return Ok(self.entries.clone());
        };
        if let Some(held) = self.through
            && through_id <= held
        {
            return Ok(self.entries.clone());
        }
        let held = self.through;
        let skipped = view.before.is_some_and(|b| held.is_none_or(|h| b > h));
        let newer: Vec<EntryRecord> = view.entries.iter().filter(|e| held.is_none_or(|h| e.id > h)).cloned().collect();
        if skipped || newer.iter().any(|e| e.head.is_some()) {
            self.read_as_of(Some(through_id)).await?;
        } else {
            self.entries.extend(newer);
            self.through = Some(through_id);
        }
        Ok(self.entries.clone())
    }
}

/// Active-transcript watch returned by [`watch_active_conversation`].
pub struct ActiveConversationWatch {
    conversation: DurableConversation,
    watch: DurableConversationWatch,
    transcript: Arc<tokio::sync::Mutex<ActiveTranscript>>,
    value: Arc<Mutex<ActiveConversationView>>,
    /// The end of the last frame the listener has dealt with.
    dealt_with: Arc<Mutex<FrameEnd>>,
}

/// The newest entry of a frame, and the inputs of the turn it shows as running.
#[derive(Debug, Clone, PartialEq)]
struct FrameEnd(Option<u64>, Option<Value>);

impl FrameEnd {
    fn of(view: &ConversationView) -> Self {
        let run = view.docs.get(LIVE_DOC_KEY).and_then(|live| live.get("run")).cloned();
        Self(view.entries.last().map(|entry| entry.id), run)
    }
}

impl ActiveConversationWatch {
    /// Newest active-transcript frame.
    pub fn value(&self) -> ActiveConversationView {
        self.value.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Whether the conversation has gone on, in an entry or a turn that began or ended, since the last
    /// frame the listener dealt with. What is read elsewhere about the conversation can be newer then.
    pub fn is_behind(&self) -> bool {
        let now = self.conversation.snapshot_view();
        now.is_ok_and(|view| FrameEnd::of(&view) != *self.dealt_with.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Install the listener receiving full active-transcript frames.
    pub fn start<F, Fut>(&self, listener: F)
    where
        F: Fn(ActiveConversationView) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let transcript = Arc::clone(&self.transcript);
        let value_slot = Arc::clone(&self.value);
        let dealt_with = Arc::clone(&self.dealt_with);
        let listener = Arc::new(listener);
        self.watch.start(move |view| {
            let transcript = Arc::clone(&transcript);
            let value_slot = Arc::clone(&value_slot);
            let dealt_with = Arc::clone(&dealt_with);
            let listener = Arc::clone(&listener);
            async move {
                let end = FrameEnd::of(&view);
                let entries = transcript.lock().await.advance(&view).await;
                if let Ok(entries) = entries {
                    let frame =
                        ActiveConversationView { conversation_id: view.conversation_id, docs: view.docs, entries };
                    *value_slot.lock().unwrap_or_else(|e| e.into_inner()) = frame.clone();
                    listener(frame).await;
                }
                *dealt_with.lock().unwrap_or_else(|e| e.into_inner()) = end;
            }
        });
    }

    /// Stop the underlying watch.
    pub async fn stop(&self) -> WatchEnd {
        self.watch.stop().await
    }
}

/// Open a watch whose frames carry the whole active transcript instead of a 50-entry window.
pub async fn watch_active_conversation(
    conversation: DurableConversation,
) -> Result<ActiveConversationWatch, DurableError> {
    let watch = conversation.watch()?;
    let initial_view = watch.value();
    let mut transcript = ActiveTranscript::new(Arc::new(conversation.clone()));
    let entries = match transcript.start(&initial_view).await {
        Ok(entries) => entries,
        Err(err) => {
            let _ = watch.stop().await;
            return Err(err);
        }
    };
    let dealt_with = Arc::new(Mutex::new(FrameEnd::of(&initial_view)));
    let initial =
        ActiveConversationView { conversation_id: initial_view.conversation_id, docs: initial_view.docs, entries };
    Ok(ActiveConversationWatch {
        conversation,
        watch,
        transcript: Arc::new(tokio::sync::Mutex::new(transcript)),
        value: Arc::new(Mutex::new(initial)),
        dealt_with,
    })
}
