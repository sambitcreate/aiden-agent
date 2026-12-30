//! The shared persistent session factory the desktop and the server turn loops use: one
//! [`PiCompactionSessionStore`] per profile under `<userData>/rust-runs/pi-compaction-sessions`,
//! a v0.1 `rust-runs/<chat>.json` journal migrated into the chat's empty Pi journal on first open
//! (kept as `<chat>.json.migrated-to-pi` until the chat is deleted), uncommitted-transaction
//! rollback on open, seed-from-saved-history for an empty journal, chat-scoped deletion and
//! startup reconciliation, and the `aiden.chat-message.v1` marker a persisted visible assistant
//! needs so `syncChatMessagesToPiSession` never re-appends history.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::session::{EntryKind, SessionPort, append_transaction, recover_uncommitted_transaction};
use aiden_core::{Clock, IdSource};
use aiden_json::Value;

use crate::chat_sync::mark_visible_chat_message;
use crate::openings::Openings;
use crate::session_store::PiCompactionSessionStore;
use crate::store::CompactionSessionStore;

/// The Pi journal root under `rust-runs/` (TS `ensureUserDataDir("pi-compaction-sessions")`).
pub const PI_COMPACTION_SESSIONS_DIR: &str = "pi-compaction-sessions";
/// Suffix a migrated v0.1 `rust-runs/` journal is kept under (a `<id>.json.` sidecar, so chat
/// deletion still removes it).
pub const RUST_RUNS_MIGRATED_SUFFIX: &str = ".migrated-to-pi";
/// Files other stores keep, or kept, in `rust-runs/`. They hold many chats and are never one
/// chat's journal, whatever chats the profile lists.
const NOT_JOURNALS: [&str; 6] = [
    aiden_agent_runtime::effects::LEGACY_EFFECTS_FILE,
    "pi-verification-receipts.json",
    "pi-verification-evidence.json",
    "pi-verification-evidence-v2.json",
    "workflow-evidence.json",
    "advisor-attempts.json",
];

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Drive a journal future from synchronous host code (inside or outside the tokio runtime).
fn block_on_journal<F: Future>(future: F) -> Result<F::Output, String> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => Ok(tokio::task::block_in_place(|| handle.block_on(future))),
        Err(_) => {
            let runtime =
                tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
            Ok(runtime.block_on(future))
        }
    }
}

/// The profile's persistent Pi journals plus the v0.1 journals they migrate from.
pub struct PersistentSessions {
    legacy: CompactionSessionStore,
    pi: Arc<PiCompactionSessionStore>,
    open: Mutex<HashMap<String, Arc<dyn SessionPort>>>,
    opening: Openings,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
}

impl PersistentSessions {
    /// Journals under `user_data/rust-runs/pi-compaction-sessions` (and the v0.1 `rust-runs/`
    /// journals they migrate from).
    pub fn new(user_data: impl Into<PathBuf>, clock: Arc<dyn Clock>, ids: Arc<dyn IdSource>) -> Self {
        let legacy = CompactionSessionStore::new(user_data, clock.clone(), ids.clone());
        let pi = PiCompactionSessionStore::new(
            legacy.runs_dir().join(PI_COMPACTION_SESSIONS_DIR),
            clock.clone(),
            ids.clone(),
        );
        Self { legacy, pi: Arc::new(pi), open: Mutex::new(HashMap::new()), opening: Openings::default(), ids, clock }
    }

    /// The Pi journal store (deletion, reconciliation and opening all go through it).
    pub fn pi(&self) -> &Arc<PiCompactionSessionStore> {
        &self.pi
    }

    /// The v0.1 journal store kept for the one-time migration.
    pub fn legacy(&self) -> &CompactionSessionStore {
        &self.legacy
    }

    /// Whether `chat_id` already has an open journal.
    pub fn is_open(&self, chat_id: &str) -> bool {
        lock(&self.open).contains_key(chat_id)
    }

    /// Opens the chat's Pi journal, taking over an existing v0.1 `rust-runs/` branch into an
    /// empty journal first, recovering uncommitted transactions, then seeding an empty journal
    /// from `seed` (the chat's saved history).
    pub fn open(&self, chat_id: &str, seed: Vec<AgentMessage>) -> Result<Arc<dyn SessionPort>, String> {
        if let Some(session) = lock(&self.open).get(chat_id) {
            return Ok(session.clone());
        }
        block_on_journal(async {
            let _opening = self.opening.enter(chat_id).await;
            // Someone else opened it meanwhile.
            if let Some(session) = lock(&self.open).get(chat_id) {
                return Ok(session.clone());
            }
            let session = self.open_async(chat_id, seed).await?;
            lock(&self.open).insert(chat_id.to_owned(), session.clone());
            Ok(session)
        })?
    }

    async fn open_async(&self, chat_id: &str, seed: Vec<AgentMessage>) -> Result<Arc<dyn SessionPort>, String> {
        let journal = self.pi.open_chat(chat_id).await.map_err(|error| error.to_string())?;
        // A takeover torn by a crash left an open transaction: roll it back first, so the
        // empty branch below retries the whole takeover from the kept v0.1 bytes.
        recover_uncommitted_transaction(journal.as_ref()).await.map_err(|error| error.0)?;
        if let Ok(legacy_path) = self.legacy.journal_path(chat_id)
            && legacy_path.is_file()
            && journal.branch().await.map_err(|error| error.0)?.is_empty()
        {
            let legacy = self.legacy.open_chat(chat_id).map_err(|error| error.0)?;
            recover_uncommitted_transaction(&legacy).await.map_err(|error| error.0)?;
            let branch = legacy.branch().await.map_err(|error| error.0)?;
            // One Pi transaction: the takeover is all or nothing.
            let transaction_id = self.ids.uuid();
            append_transaction(journal.as_ref(), &transaction_id, async {
                for entry in branch {
                    Self::take_over_entry(journal.as_ref(), entry).await?;
                }
                Ok(())
            })
            .await
            .map_err(|error| error.0)?;
            // Keep the v0.1 bytes (a `<id>.json.` sidecar that chat deletion removes) instead of
            // migrating them twice.
            let kept = PathBuf::from(format!("{}{RUST_RUNS_MIGRATED_SUFFIX}", legacy_path.display()));
            std::fs::rename(&legacy_path, kept).map_err(|error| error.to_string())?;
        }
        let session: Arc<dyn SessionPort> = journal;
        recover_uncommitted_transaction(session.as_ref()).await.map_err(|error| error.0)?;
        if !seed.is_empty() {
            let empty = session.build_context().await.map(|context| context.messages.is_empty()).unwrap_or(true);
            if empty {
                for message in &seed {
                    session.append_message(message).await.map_err(|error| error.0)?;
                }
            }
        }
        Ok(session)
    }

    /// Re-journals one v0.1 branch entry into the chat's Pi journal.
    async fn take_over_entry(
        journal: &dyn SessionPort,
        entry: aiden_agent_runtime::session::SessionEntry,
    ) -> Result<(), aiden_agent_runtime::session::SessionError> {
        match entry.kind {
            EntryKind::Message { message } => journal.append_message(&message).await.map(|_| ()),
            EntryKind::Compaction { summary, retained_tail, tokens_before, details, usage, .. } => journal
                .append_compaction(aiden_agent_runtime::CompactionAppend {
                    id: entry.id,
                    summary,
                    retained_tail,
                    tokens_before,
                    details,
                    usage,
                })
                .await
                .map(|_| ()),
            EntryKind::BranchSummary { summary, from_id, details, from_hook } => journal
                .append_branch_summary_with(aiden_agent_runtime::BranchSummaryAppend {
                    id: Some(entry.id),
                    from_id: (!from_id.is_empty()).then_some(from_id),
                    summary,
                    details,
                    from_hook,
                })
                .await
                .map(|_| ()),
            EntryKind::Custom { custom_type, data } => {
                journal.append_custom_entry(&custom_type, data).await.map(|_| ())
            }
        }
    }

    /// Removes `chat_id`'s Pi journals (with backups, quarantined copies and index entry), its
    /// v0.1 `rust-runs/` files and sidecars, and the open handle.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), String> {
        lock(&self.open).remove(chat_id);
        block_on_journal(self.pi.delete_chat(chat_id))?.map_err(|error| error.to_string())?;
        self.legacy.delete_chat(chat_id).map_err(|error| error.0)?;
        Ok(())
    }

    /// Prunes Pi journals and orphan `rust-runs/<chat_id>.json` journals absent from `valid`.
    pub fn reconcile_chats(&self, valid: &BTreeSet<String>) -> Result<(), String> {
        lock(&self.open).retain(|chat_id, _| valid.contains(chat_id));
        block_on_journal(self.pi.reconcile_chats(valid))?.map_err(|error| error.to_string())?;
        let entries = match std::fs::read_dir(self.legacy.runs_dir()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.to_string()),
        };
        let mut stale_ids = BTreeSet::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || NOT_JOURNALS.contains(&name.as_ref()) {
                continue;
            }
            let stem = name
                .strip_suffix(".json")
                .or_else(|| name.strip_suffix(RUST_RUNS_MIGRATED_SUFFIX).and_then(|name| name.strip_suffix(".json")));
            if let Some(stem) = stem
                && !valid.contains(stem)
            {
                stale_ids.insert(stem.to_owned());
            }
        }
        for chat_id in stale_ids {
            self.legacy.delete_chat(&chat_id).map_err(|error| error.0)?;
        }
        Ok(())
    }

    /// Records the `aiden.chat-message.v1` marker for a visible chat message whose journal
    /// message is already durable. No journal is created for a chat that was never opened.
    pub fn mark_visible_message(&self, chat_id: &str, visible_chat_message_id: &str) -> Result<bool, String> {
        let Some(session) = lock(&self.open).get(chat_id).cloned() else { return Ok(false) };
        block_on_journal(mark_visible_chat_message(session.as_ref(), visible_chat_message_id))?.map_err(|error| error.0)
    }

    /// `recordWorkspaceAttached(chatId, info)`: records a workspace-transition boundary only when the
    /// chat already has a journal. Never creates one for a chat without history.
    pub fn record_workspace_attached(
        &self,
        chat_id: &str,
        boundary: &crate::workspace_attached::WorkspaceAttachedBoundary,
    ) -> Result<bool, String> {
        let legacy = self.legacy.journal_path(chat_id).is_ok_and(|path| path.is_file());
        if !self.is_open(chat_id)
            && !legacy
            && !block_on_journal(self.pi.has_chat_history(chat_id))?.map_err(|error| error.to_string())?
        {
            return Ok(false);
        }
        let session = self.open(chat_id, Vec::new())?;
        let now = self.clock.now_ms() as f64;
        block_on_journal(crate::workspace_attached::record_workspace_attached_boundary(
            session.as_ref(),
            boundary,
            &self.ids.uuid(),
            now,
        ))?
        .map_err(|error| error.0)?;
        Ok(true)
    }

    /// The journal's current model context (for diagnostics and tests).
    pub fn context_messages(&self, chat_id: &str) -> Result<Vec<AgentMessage>, String> {
        let Some(session) = lock(&self.open).get(chat_id).cloned() else {
            return Err("The chat has no open Pi journal.".into());
        };
        block_on_journal(session.build_context())?.map(|context| context.messages).map_err(|error| error.0)
    }

    /// The open journal's active branch as entry JSON, oldest first (`session.getBranch()`, which
    /// `replayTodoState` reads). Errors when the chat has no open journal.
    pub fn branch_values(&self, chat_id: &str) -> Result<Vec<Value>, String> {
        let Some(session) = lock(&self.open).get(chat_id).cloned() else {
            return Err("The chat has no open Pi journal.".into());
        };
        let branch = block_on_journal(session.branch())?.map_err(|error| error.0)?;
        branch.iter().map(|entry| aiden_json::to_value(entry).map_err(|error| error.to_string())).collect()
    }

    /// One journal's raw header value, for tests and diagnostics.
    pub fn journal_header(&self, chat_id: &str) -> Result<Option<Value>, String> {
        let Some(path) = self.pi.path_of(chat_id) else { return Ok(None) };
        let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
        let text = String::from_utf8_lossy(&bytes).to_string();
        Ok(text.split('\n').next().and_then(|line| aiden_json::parse(line).ok()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_agent_runtime::session::PI_TRANSACTION_MARKER;

    fn sessions(root: &std::path::Path) -> PersistentSessions {
        PersistentSessions::new(
            root,
            Arc::new(aiden_core::FakeClock::new(1_767_225_600_000)),
            Arc::new(aiden_core::SequentialIds::new(1, 1)),
        )
    }

    fn texts(messages: &[AgentMessage]) -> Vec<String> {
        messages
            .iter()
            .map(|message| match message {
                AgentMessage::User(user) => aiden_agent_core::message::user_text(user),
                other => format!("{other:?}"),
            })
            .collect()
    }

    /// A crash part-way through the v0.1 takeover leaves an open Pi transaction; the next open
    /// rolls it back and re-takes the whole v0.1 branch once, so no history is lost or doubled.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_torn_v01_takeover_is_rolled_back_and_retaken_whole() {
        let temp = tempfile::tempdir().unwrap();
        let chat = "torn-takeover";
        {
            let store = sessions(temp.path());
            let legacy = store.legacy().open_chat(chat).unwrap();
            legacy.append_message(&AgentMessage::user_text("first", 10.0)).await.unwrap();
            legacy.append_message(&AgentMessage::user_text("second", 20.0)).await.unwrap();
            // The torn takeover: `begin`, the first entry, then the process died.
            let journal = store.pi().open_chat(chat).await.unwrap();
            journal
                .append_custom_entry(
                    PI_TRANSACTION_MARKER,
                    aiden_json::json!({"transactionId": "torn", "phase": "begin"}),
                )
                .await
                .unwrap();
            journal.append_message(&AgentMessage::user_text("first", 10.0)).await.unwrap();
        }
        let legacy_path = temp.path().join("rust-runs").join(format!("{chat}.json"));
        assert!(legacy_path.is_file(), "the v0.1 bytes stay until a takeover commits");

        let store = sessions(temp.path());
        let session = store.open(chat, Vec::new()).unwrap();
        let context = session.build_context().await.unwrap();
        assert_eq!(texts(&context.messages), ["first", "second"]);
        assert!(!legacy_path.exists());
        assert!(
            temp.path().join("rust-runs").join(format!("{chat}.json{RUST_RUNS_MIGRATED_SUFFIX}")).is_file(),
            "the committed takeover keeps the v0.1 bytes as a sidecar"
        );
    }
}
