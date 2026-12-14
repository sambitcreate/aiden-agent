//! 1:1 Rust port of `renderer/lib/hosts/chat-intent-ledger.ts`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::hosts::host_chat_adapter::{
    HostChatAdapter, HostChatControlError, ReplayOutcome, SavedChatIntent, SavedChatRequest, replay_chat_request,
};
use crate::intent_store::chat_intent_retry_allowed;

/// `ChatIntentRef`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChatIntentRef {
    pub host_id: String,
    pub chat_id: String,
}

impl ChatIntentRef {
    pub fn new(host_id: impl Into<String>, chat_id: impl Into<String>) -> Self {
        Self { host_id: host_id.into(), chat_id: chat_id.into() }
    }

    fn key(&self) -> String {
        format!("{}\u{0000}{}", self.host_id, self.chat_id)
    }
}

/// `ChatIntentKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChatIntentKind {
    Send,
    Cancel,
    RespondApproval,
    AnswerQuestion,
    SubmitInput,
}

impl ChatIntentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Cancel => "cancel",
            Self::RespondApproval => "respondApproval",
            Self::AnswerQuestion => "answerQuestion",
            Self::SubmitInput => "submitInput",
        }
    }
}

/// Replay closure for a keyed mutation.
pub type IntentReplayFn = Arc<
    dyn Fn(
            Arc<dyn HostChatAdapter>,
            String,
        ) -> Pin<Box<dyn Future<Output = Result<ReplayOutcome, HostChatControlError>> + Send>>
        + Send
        + Sync,
>;

/// `ChatIntent`.
#[derive(Clone)]
pub struct ChatIntent {
    pub kind: ChatIntentKind,
    pub idempotency_key: String,
    pub text: Option<String>,
    pub attachment_ids: Vec<String>,
    pub created_at: Option<i64>,
    pub request: Option<SavedChatRequest>,
    pub replay: IntentReplayFn,
}

impl std::fmt::Debug for ChatIntent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatIntent")
            .field("kind", &self.kind)
            .field("idempotency_key", &self.idempotency_key)
            .field("text", &self.text)
            .field("attachment_ids", &self.attachment_ids)
            .field("created_at", &self.created_at)
            .finish_non_exhaustive()
    }
}

/// `ChatForkIntent`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatForkIntent {
    pub signature: String,
    pub idempotency_key: String,
    pub created_at: Option<i64>,
    pub request: Option<SavedChatRequest>,
    pub uncertain: bool,
}

/// `ChatIntentUnresolved`.
#[derive(Debug, Clone)]
pub struct ChatIntentUnresolved {
    pub intent: ChatIntent,
    pub retrying: bool,
}

/// `ChatIntentPersistence`.
#[async_trait]
pub trait ChatIntentPersistence: Send + Sync {
    async fn list(&self, host_id: &str, chat_id: &str) -> Result<Vec<SavedChatIntent>, String>;
    async fn put(&self, intent: SavedChatIntent) -> Result<(), String>;
    async fn remove(&self, host_id: &str, chat_id: &str, key: &str) -> Result<(), String>;
}

/// Outcome passed to `ChatIntentLedger::settle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentSettleOutcome {
    Known,
    Unknown,
}

struct PendingIntent {
    intent: ChatIntent,
    settled: tokio::sync::watch::Sender<bool>,
    done: bool,
}

#[derive(Default)]
struct Entry {
    pending: BTreeMap<String, PendingIntent>,
    unresolved: Option<ChatIntentUnresolved>,
    fork: Option<ChatForkIntent>,
    waiting: VecDeque<ChatIntent>,
}

type ListenerList = Vec<(u64, Arc<dyn Fn() + Send + Sync>)>;

struct LedgerInner {
    hydrated: BTreeSet<String>,
    entries: BTreeMap<String, Entry>,
    listeners: BTreeMap<String, ListenerList>,
    next_listener_id: u64,
}

impl Default for LedgerInner {
    fn default() -> Self {
        Self { hydrated: BTreeSet::new(), entries: BTreeMap::new(), listeners: BTreeMap::new(), next_listener_id: 1 }
    }
}

/// `ChatIntentLedger`: keyed intents for every chat in this window, outliving panes and adapters.
pub struct ChatIntentLedger {
    persistence: Option<Arc<dyn ChatIntentPersistence>>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    inner: Mutex<LedgerInner>,
    hydration_locks: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

fn default_now_ms() -> i64 {
    crate::system_now_ms()
}

impl Default for ChatIntentLedger {
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl ChatIntentLedger {
    pub fn new(
        persistence: Option<Arc<dyn ChatIntentPersistence>>,
        now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    ) -> Self {
        Self {
            persistence,
            now: now.unwrap_or_else(|| Arc::new(default_now_ms)),
            inner: Mutex::new(LedgerInner::default()),
            hydration_locks: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn durable(&self) -> bool {
        self.persistence.is_some()
    }

    pub fn now_ms(&self) -> i64 {
        (self.now)()
    }

    pub fn is_ready(&self, r: &ChatIntentRef) -> bool {
        if self.persistence.is_none() || r.host_id == "local" {
            return true;
        }
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).hydrated.contains(&r.key())
    }

    pub async fn ready(&self, r: &ChatIntentRef) -> Result<(), String> {
        let Some(persistence) = &self.persistence else {
            return Ok(());
        };
        if r.host_id == "local" {
            return Ok(());
        }
        let key = r.key();
        let lock = {
            let mut map = self.hydration_locks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            map.entry(key.clone()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
        };
        let _guard = lock.lock().await;
        if self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).hydrated.contains(&key) {
            return Ok(());
        }
        let rows = persistence.list(&r.host_id, &r.chat_id).await?;
        let durable = self.durable();
        for row in rows {
            if row.host_id != r.host_id || row.chat_id != r.chat_id {
                continue;
            }
            match &row.request {
                SavedChatRequest::Fork { signature, .. } => {
                    let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let entry = inner.entries.entry(key.clone()).or_default();
                    if let Some(existing) = &entry.fork
                        && existing.idempotency_key != row.idempotency_key
                    {
                        return Err("Several saved forks need recovery on that computer.".to_owned());
                    }
                    entry.fork = Some(ChatForkIntent {
                        signature: signature.clone(),
                        idempotency_key: row.idempotency_key,
                        created_at: Some(row.created_at),
                        request: Some(row.request),
                        uncertain: true,
                    });
                }
                req => {
                    let kind = match req {
                        SavedChatRequest::Send(_) => ChatIntentKind::Send,
                        SavedChatRequest::Cancel { .. } => ChatIntentKind::Cancel,
                        SavedChatRequest::RespondApproval(_) => ChatIntentKind::RespondApproval,
                        SavedChatRequest::AnswerQuestion(_) => ChatIntentKind::AnswerQuestion,
                        SavedChatRequest::SubmitInput(_) => ChatIntentKind::SubmitInput,
                        SavedChatRequest::Fork { .. } => unreachable!(),
                    };
                    let chat_id = r.chat_id.clone();
                    let req_clone = req.clone();
                    let replay: IntentReplayFn = Arc::new(move |adapter, _key| {
                        let chat_id = chat_id.clone();
                        let req_clone = req_clone.clone();
                        Box::pin(
                            async move { replay_chat_request(adapter.as_ref(), &chat_id, &req_clone, durable).await },
                        )
                    });
                    let intent = ChatIntent {
                        kind,
                        idempotency_key: row.idempotency_key.clone(),
                        text: req.text().map(str::to_owned),
                        attachment_ids: req.attachment_ids().unwrap_or(&[]).to_vec(),
                        created_at: Some(row.created_at),
                        request: Some(row.request),
                        replay,
                    };
                    self.begin(r, intent);
                    self.settle(r, &row.idempotency_key, IntentSettleOutcome::Unknown);
                }
            }
        }
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).hydrated.insert(key);
        self.changed(r);
        Ok(())
    }

    pub async fn persist_intent(&self, r: &ChatIntentRef, intent: &mut ChatIntent) -> Result<(), String> {
        let created_at = *intent.created_at.get_or_insert_with(|| self.now_ms());
        if let Some(persistence) = &self.persistence
            && r.host_id != "local"
        {
            let req =
                intent.request.clone().ok_or_else(|| "The request could not be saved. Nothing was sent.".to_owned())?;
            persistence
                .put(SavedChatIntent {
                    host_id: r.host_id.clone(),
                    chat_id: r.chat_id.clone(),
                    idempotency_key: intent.idempotency_key.clone(),
                    created_at,
                    request: req,
                })
                .await?;
        }
        Ok(())
    }

    pub async fn persist_fork(&self, r: &ChatIntentRef, fork: &mut ChatForkIntent) -> Result<(), String> {
        let created_at = *fork.created_at.get_or_insert_with(|| self.now_ms());
        if let Some(persistence) = &self.persistence
            && r.host_id != "local"
        {
            let req =
                fork.request.clone().ok_or_else(|| "The request could not be saved. Nothing was sent.".to_owned())?;
            persistence
                .put(SavedChatIntent {
                    host_id: r.host_id.clone(),
                    chat_id: r.chat_id.clone(),
                    idempotency_key: fork.idempotency_key.clone(),
                    created_at,
                    request: req,
                })
                .await?;
        }
        Ok(())
    }

    pub async fn validate_retry_intent(&self, r: &ChatIntentRef, intent: &ChatIntent) -> Result<(), String> {
        self.validate_retry_common(r, &intent.idempotency_key, intent.created_at, intent.request.as_ref()).await
    }

    pub async fn validate_retry_fork(&self, r: &ChatIntentRef, fork: &ChatForkIntent) -> Result<(), String> {
        self.validate_retry_common(r, &fork.idempotency_key, fork.created_at, fork.request.as_ref()).await
    }

    async fn validate_retry_common(
        &self,
        r: &ChatIntentRef,
        idempotency_key: &str,
        created_at: Option<i64>,
        request: Option<&SavedChatRequest>,
    ) -> Result<(), String> {
        if let Some(persistence) = &self.persistence
            && r.host_id != "local"
        {
            let rows = persistence.list(&r.host_id, &r.chat_id).await?;
            let expected_json = request.map(SavedChatRequest::to_json);
            let found = rows.iter().any(|row| {
                row.idempotency_key == idempotency_key
                    && Some(row.created_at) == created_at
                    && Some(row.request.to_json()) == expected_json
            });
            if !found {
                return Err(
                    "The saved request no longer belongs to this pairing. Check that computer before dismissing it."
                        .to_owned(),
                );
            }
        }
        if !chat_intent_retry_allowed(created_at.unwrap_or(0), self.now_ms()) {
            return Err(
                "The safe retry window has ended. Check that computer before dismissing this request.".to_owned()
            );
        }
        Ok(())
    }

    pub fn retry_allowed_at(&self, created_at: Option<i64>) -> bool {
        chat_intent_retry_allowed(created_at.unwrap_or(0), self.now_ms())
    }

    pub async fn forget_saved(&self, r: &ChatIntentRef, key: &str) -> Result<(), String> {
        if let Some(persistence) = &self.persistence
            && r.host_id != "local"
        {
            persistence.remove(&r.host_id, &r.chat_id, key).await?;
        }
        Ok(())
    }

    pub fn fork_intent(&self, r: &ChatIntentRef) -> Option<ChatForkIntent> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .get(&r.key())
            .and_then(|e| e.fork.clone())
    }

    pub fn begin(&self, r: &ChatIntentRef, mut intent: ChatIntent) {
        if intent.created_at.is_none() {
            intent.created_at = Some(self.now_ms());
        }
        let key = r.key();
        {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = inner.entries.entry(key).or_default();
            let (settled, _) = tokio::sync::watch::channel(false);
            entry.pending.insert(intent.idempotency_key.clone(), PendingIntent { intent, settled, done: false });
        }
        self.changed(r);
    }

    pub fn update_pending_intent(
        &self,
        r: &ChatIntentRef,
        idempotency_key: &str,
        update: impl FnOnce(&mut ChatIntent),
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pending) = inner.entries.get_mut(&r.key()).and_then(|e| e.pending.get_mut(idempotency_key)) {
            update(&mut pending.intent);
        }
    }

    pub fn settle(&self, r: &ChatIntentRef, idempotency_key: &str, outcome: IntentSettleOutcome) {
        let notify = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let key = r.key();
            let Some(entry) = inner.entries.get_mut(&key) else { return };
            let Some(mut pending) = entry.pending.remove(idempotency_key) else { return };
            if outcome == IntentSettleOutcome::Unknown {
                if entry.unresolved.is_none() {
                    entry.unresolved = Some(ChatIntentUnresolved { intent: pending.intent, retrying: false });
                } else if entry.unresolved.as_ref().is_some_and(|u| u.intent.idempotency_key != idempotency_key) {
                    entry.waiting.push_back(pending.intent);
                }
            }
            pending.done = true;
            if entry.pending.is_empty() && entry.unresolved.is_none() && entry.fork.is_none() {
                inner.entries.remove(&key);
            }
            pending.settled
        };
        let _ignored = notify.send(true);
        self.changed(r);
    }

    pub fn unresolved(&self, r: &ChatIntentRef) -> Option<ChatIntentUnresolved> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .get(&r.key())
            .and_then(|e| e.unresolved.clone())
    }

    pub fn sending(&self, r: &ChatIntentRef) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .get(&r.key())
            .is_some_and(|e| e.pending.values().any(|p| p.intent.kind == ChatIntentKind::Send))
    }

    /// Returns a future that resolves once every in-flight send/guidance for `r` settles, or `None`.
    pub fn submissions_settled(&self, r: &ChatIntentRef) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>> {
        let receivers: Vec<tokio::sync::watch::Receiver<bool>> = {
            let inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = inner.entries.get(&r.key())?;
            entry
                .pending
                .values()
                .filter(|p| p.intent.text.is_some() && !p.done)
                .map(|p| p.settled.subscribe())
                .collect()
        };
        if receivers.is_empty() {
            return None;
        }
        Some(Box::pin(async move {
            for mut rx in receivers {
                let _ignored = rx.wait_for(|&done| done).await;
            }
        }))
    }

    pub fn retrying(&self, r: &ChatIntentRef, idempotency_key: &str, retrying: bool) {
        let changed = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(unresolved) = inner.entries.get_mut(&r.key()).and_then(|e| e.unresolved.as_mut())
                && unresolved.intent.idempotency_key == idempotency_key
            {
                unresolved.retrying = retrying;
                true
            } else {
                false
            }
        };
        if changed {
            self.changed(r);
        }
    }

    pub fn resolve(&self, r: &ChatIntentRef, idempotency_key: &str) {
        let changed = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let key = r.key();
            if let Some(entry) = inner.entries.get_mut(&key)
                && entry.unresolved.as_ref().is_some_and(|u| u.intent.idempotency_key == idempotency_key)
            {
                entry.unresolved =
                    entry.waiting.pop_front().map(|intent| ChatIntentUnresolved { intent, retrying: false });
                if entry.pending.is_empty() && entry.unresolved.is_none() && entry.fork.is_none() {
                    inner.entries.remove(&key);
                }
                true
            } else {
                false
            }
        };
        if changed {
            self.changed(r);
        }
    }

    pub fn fork_key(&self, r: &ChatIntentRef, signature: &str) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .get(&r.key())
            .and_then(|e| e.fork.as_ref())
            .filter(|f| f.signature == signature)
            .map(|f| f.idempotency_key.clone())
    }

    pub fn begin_fork(&self, r: &ChatIntentRef, mut fork: ChatForkIntent) {
        if fork.created_at.is_none() {
            fork.created_at = Some(self.now_ms());
        }
        {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            inner.entries.entry(r.key()).or_default().fork = Some(fork);
        }
        self.changed(r);
    }

    pub fn settle_fork(&self, r: &ChatIntentRef, idempotency_key: &str) {
        let changed = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let key = r.key();
            if let Some(entry) = inner.entries.get_mut(&key)
                && entry.fork.as_ref().is_some_and(|f| f.idempotency_key == idempotency_key)
            {
                entry.fork = None;
                if entry.pending.is_empty() && entry.unresolved.is_none() && entry.fork.is_none() {
                    inner.entries.remove(&key);
                }
                true
            } else {
                false
            }
        };
        if changed {
            self.changed(r);
        }
    }

    pub fn subscribe(
        &self,
        r: &ChatIntentRef,
        listener: Arc<dyn Fn() + Send + Sync>,
    ) -> Box<dyn FnOnce() + Send + Sync> {
        let key = r.key();
        let id = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = inner.next_listener_id;
            inner.next_listener_id += 1;
            inner.listeners.entry(key.clone()).or_default().push((id, listener));
            id
        };
        let weak_self_ptr = &self.inner as *const Mutex<LedgerInner> as usize;
        let _ignored = weak_self_ptr;
        // Callers holding Arc<ChatIntentLedger> can use `subscribe_arc`; this returns a no-op guard
        // if called on a non-Arc reference.
        let _ignored = (key, id);
        Box::new(|| {})
    }

    pub fn subscribe_arc(
        self: &Arc<Self>,
        r: &ChatIntentRef,
        listener: Arc<dyn Fn() + Send + Sync>,
    ) -> Box<dyn FnOnce() + Send + Sync> {
        let key = r.key();
        let id = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = inner.next_listener_id;
            inner.next_listener_id += 1;
            inner.listeners.entry(key.clone()).or_default().push((id, listener));
            id
        };
        let ledger = Arc::clone(self);
        Box::new(move || {
            let mut inner = ledger.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(list) = inner.listeners.get_mut(&key) {
                list.retain(|(entry_id, _)| *entry_id != id);
                if list.is_empty() {
                    inner.listeners.remove(&key);
                }
            }
        })
    }

    fn changed(&self, r: &ChatIntentRef) {
        let listeners: Vec<Arc<dyn Fn() + Send + Sync>> = {
            let inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            inner
                .listeners
                .get(&r.key())
                .map(|list| list.iter().map(|(_, f)| Arc::clone(f)).collect())
                .unwrap_or_default()
        };
        for listener in listeners {
            listener();
        }
    }
}
