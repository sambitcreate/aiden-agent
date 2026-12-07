//! The fork service's journal port over the persistent Pi journal store
//! (`main/services/pi-compaction-session-store.ts` `forkChat` /
//! `main/services/chat-fork-service.ts` `ChatForkJournal`).
//!
//! A fork copies the source chat's model-side journal through the cut, so the fork keeps the
//! source's frozen chat head (the next turn's system prompt is byte-identical and reuses the
//! provider's prompt cache) and its tool results and compaction checkpoints. When the source has
//! no provable journal boundary, nothing is created and the fork rebuilds its context from visible
//! history on first use, exactly as the TS service degrades.

use std::future::Future;

use std::sync::Arc;

use aiden_chats::fork::{ChatForkJournal, ForkJournalInput};
use aiden_compaction::session_store::PiCompactionSessionStore;

/// `piCompactionSessionStore` as the fork service's [`ChatForkJournal`].
#[derive(Clone)]
pub struct StoreForkJournal {
    store: Arc<PiCompactionSessionStore>,
}

impl StoreForkJournal {
    /// A journal port over `store`.
    pub fn new(store: Arc<PiCompactionSessionStore>) -> Self {
        Self { store }
    }
}

/// Runs a journal future from synchronous host code (inside or outside the tokio runtime).
fn block_on_journal<T, F: Future<Output = T>>(future: F) -> Result<T, String> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => Ok(tokio::task::block_in_place(|| handle.block_on(future))),
        Err(_) => {
            let runtime =
                tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
            Ok(runtime.block_on(future))
        }
    }
}

impl ChatForkJournal for StoreForkJournal {
    fn fork_chat(&self, input: &ForkJournalInput<'_>) -> Result<bool, String> {
        let store = Arc::clone(&self.store);
        let source = input.source_chat_id.to_owned();
        let target = input.target_chat_id.to_owned();
        let created_at = input.target_created_at;
        let messages = input.messages.to_vec();
        block_on_journal(async move { store.fork_chat(&source, &target, created_at, &messages).await })?
            .map_err(|error| error.to_string())
    }

    fn delete_chat(&self, chat_id: &str) -> Result<(), String> {
        let store = Arc::clone(&self.store);
        let chat_id = chat_id.to_owned();
        block_on_journal(async move { store.delete_chat(&chat_id).await })?.map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use aiden_agent_core::AgentMessage;
    use aiden_agent_runtime::session::SessionPort;
    use aiden_core::{FakeClock, SequentialIds};
    use aiden_testkit::TempRoot;

    use super::*;

    fn store(root: &std::path::Path) -> Arc<PiCompactionSessionStore> {
        Arc::new(PiCompactionSessionStore::new(
            root,
            Arc::new(FakeClock::new(1_000)),
            Arc::new(SequentialIds::new(1, 1)),
        ))
    }

    fn input<'a>(messages: &'a [(String, String)]) -> ForkJournalInput<'a> {
        ForkJournalInput {
            source_chat_id: "source",
            target_chat_id: "fork",
            target_created_at: 2_000.0,
            messages,
            visible: &[],
        }
    }

    /// A turn's prompt and its marker: the source's settled boundary.
    async fn seed_async(root: &std::path::Path) {
        let store = store(root);
        let session = store.open_chat("source").await.unwrap();
        session.append_message(&AgentMessage::user_text("hello", 1.0)).await.unwrap();
        session.append_custom_entry("aiden.chat-message.v1", aiden_json::json!({"chatMessageId": "u1"})).await.unwrap();
    }

    /// The same boundary staged from outside any runtime.
    fn seed(root: &std::path::Path) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(seed_async(root));
    }

    /// The sync adapter the fork service calls runs a journal future from outside any runtime.
    #[test]
    fn the_sync_fork_port_prepares_a_journal_outside_a_runtime() {
        let temp = TempRoot::new();
        seed(&temp.user_data());
        let source = store(&temp.user_data());
        let port = StoreForkJournal::new(Arc::clone(&source));
        assert!(port.fork_chat(&input(&[("u1".to_owned(), "f-u1".to_owned())])).unwrap());
        assert!(port.delete_chat("fork").is_ok());
    }

    /// Inside a multi-thread runtime (the desktop's turn loop) the same call blocks in place.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_sync_fork_port_prepares_a_journal_inside_a_runtime() {
        let temp = TempRoot::new();
        seed_async(&temp.user_data()).await;
        let source = store(&temp.user_data());
        let port = StoreForkJournal::new(Arc::clone(&source));
        assert!(
            port.fork_chat(&input(&[("u1".to_owned(), "f-u1".to_owned())])).unwrap(),
            "the source's boundary is provable"
        );
        assert!(source.path_of("fork").is_some(), "the fork's journal exists");
        port.delete_chat("fork").unwrap();
        assert!(source.path_of("fork").is_none());
    }
}
