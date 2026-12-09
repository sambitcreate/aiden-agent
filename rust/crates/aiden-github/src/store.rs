//! Durable chat <-> pull request relationships.
//!
//! One small JSON document per chat under `userData/chat-pull-requests/<chat-id>.json`.
//! Port of `main/services/chat-pull-request-store.ts`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_fs::store::Hook;
use aiden_fs::{DataStore, DataStoreOptions, StoreError, is_data_store_recovery_file};
use aiden_json::Value as AidenValue;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat_pull_requests::{
    CHAT_PULL_REQUEST_SCHEMA_VERSION, ChatPullRequestCreateIntent, ChatPullRequestLink, ChatPullRequestRef,
    ChatPullRequestSnapshot, MAX_CHAT_PULL_REQUEST_LINKS, is_safe_chat_pull_request_chat_id,
    normalize_chat_pull_request_create_intent, normalize_chat_pull_request_link, normalize_chat_pull_request_snapshot,
    normalize_pull_request_ref, pull_request_ref_key,
};

const MAX_FILE_BYTES: u64 = 256 * 1_024;
const MAX_PENDING_CREATES: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPullRequestFile {
    pub schema_version: u32,
    pub chat_id: String,
    pub links: Vec<ChatPullRequestLink>,
    pub dismissed: Vec<ChatPullRequestRef>,
    pub pending_creates: Vec<ChatPullRequestCreateIntent>,
}

fn empty_file(chat_id: &str) -> ChatPullRequestFile {
    ChatPullRequestFile {
        schema_version: CHAT_PULL_REQUEST_SCHEMA_VERSION,
        chat_id: chat_id.to_owned(),
        links: Vec::new(),
        dismissed: Vec::new(),
        pending_creates: Vec::new(),
    }
}

fn aiden_to_serde(value: &AidenValue) -> Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(Value::Null)
}

fn normalize_file(chat_id: &str, value: &AidenValue) -> ChatPullRequestFile {
    let val = aiden_to_serde(value);
    let Some(record) = val.as_object() else {
        return empty_file(chat_id);
    };
    if record.get("chatId").and_then(Value::as_str) != Some(chat_id)
        || record.get("schemaVersion").and_then(Value::as_u64) != Some(u64::from(CHAT_PULL_REQUEST_SCHEMA_VERSION))
    {
        return empty_file(chat_id);
    }

    let mut seen_links = HashSet::new();
    let mut links = Vec::new();
    if let Some(raw_links) = record.get("links").and_then(Value::as_array) {
        for raw in raw_links {
            let Some(link) = normalize_chat_pull_request_link(raw) else {
                continue;
            };
            let key = pull_request_ref_key(&link.pr_ref());
            if !seen_links.insert(key) {
                continue;
            }
            links.push(link);
            if links.len() >= MAX_CHAT_PULL_REQUEST_LINKS {
                break;
            }
        }
    }

    let mut seen_pending = HashSet::new();
    let mut pending_creates = Vec::new();
    if let Some(raw_pending) = record.get("pendingCreates").and_then(Value::as_array) {
        for raw in raw_pending {
            let Some(intent) = normalize_chat_pull_request_create_intent(raw) else {
                continue;
            };
            if !seen_pending.insert(intent.operation_id.clone()) {
                continue;
            }
            pending_creates.push(intent);
            if pending_creates.len() >= MAX_PENDING_CREATES {
                break;
            }
        }
    }

    let dismissed = record
        .get("dismissed")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(normalize_pull_request_ref).collect())
        .unwrap_or_default();

    ChatPullRequestFile {
        schema_version: CHAT_PULL_REQUEST_SCHEMA_VERSION,
        chat_id: chat_id.to_owned(),
        links,
        dismissed,
        pending_creates,
    }
}

fn is_safe_file(chat_id: &str, value: &AidenValue) -> bool {
    let val = aiden_to_serde(value);
    let Some(record) = val.as_object() else {
        return false;
    };
    if record.get("schemaVersion").and_then(Value::as_u64) != Some(u64::from(CHAT_PULL_REQUEST_SCHEMA_VERSION)) {
        return false;
    }
    if record.get("chatId").and_then(Value::as_str) != Some(chat_id) {
        return false;
    }
    if !record.get("links").is_some_and(Value::is_array) {
        return false;
    }
    if let Some(pending) = record.get("pendingCreates") {
        let Some(arr) = pending.as_array() else {
            return false;
        };
        if arr.len() > MAX_PENDING_CREATES {
            return false;
        }
        let mut op_ids = HashSet::new();
        for raw in arr {
            let Some(intent) = normalize_chat_pull_request_create_intent(raw) else {
                return false;
            };
            if !op_ids.insert(intent.operation_id) {
                return false;
            }
        }
    }
    true
}

#[derive(Debug, thiserror::Error)]
pub enum ChatPullRequestStoreError {
    #[error("{0}")]
    Validation(String),
    #[error("This chat has been deleted.")]
    ChatDeleted,
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

type RootFn = Arc<dyn Fn() -> PathBuf + Send + Sync>;

struct Inner {
    stores: HashMap<String, Arc<DataStore<ChatPullRequestFile>>>,
    deleted_chats: HashSet<String>,
}

fn lock_inner(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Durable per-chat pull request store.
#[derive(Clone)]
pub struct ChatPullRequestStore {
    root: RootFn,
    inner: Arc<Mutex<Inner>>,
    before_load_commit: Option<Hook>,
    before_write_publish: Option<Hook>,
}

impl ChatPullRequestStore {
    pub fn new(root: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self {
            root: Arc::new(root),
            inner: Arc::new(Mutex::new(Inner { stores: HashMap::new(), deleted_chats: HashSet::new() })),
            before_load_commit: None,
            before_write_publish: None,
        }
    }

    pub fn at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self::new(move || root.clone())
    }

    /// Test seam: hook invoked between disk read/recovery and cache commit.
    pub fn with_before_load_commit(mut self, hook: Hook) -> Self {
        self.before_load_commit = Some(hook);
        self
    }

    /// Test seam: hook invoked right before publishing an app write to disk.
    pub fn with_before_write_publish(mut self, hook: Hook) -> Self {
        self.before_write_publish = Some(hook);
        self
    }

    pub fn list(&self, chat_id: &str) -> Result<Vec<ChatPullRequestLink>, ChatPullRequestStoreError> {
        let file = self.store(chat_id)?.load()?;
        Ok(file.links)
    }

    pub fn get(
        &self,
        chat_id: &str,
        pr_ref: &ChatPullRequestRef,
    ) -> Result<Option<ChatPullRequestLink>, ChatPullRequestStoreError> {
        let key = pull_request_ref_key(pr_ref);
        let file = self.store(chat_id)?.load()?;
        Ok(file.links.into_iter().find(|l| pull_request_ref_key(&l.pr_ref()) == key))
    }

    /// Insert or refresh a link. Deduplicates on `(host, repository, number)`: a re-link keeps
    /// the original `linkedAt` and merges the freshest snapshot.
    pub fn link(
        &self,
        chat_id: &str,
        link: &ChatPullRequestLink,
        operation_id: Option<&str>,
    ) -> Result<ChatPullRequestLink, ChatPullRequestStoreError> {
        let raw = serde_json::to_value(link).map_err(|e| ChatPullRequestStoreError::Validation(e.to_string()))?;
        let normalized = normalize_chat_pull_request_link(&raw)
            .ok_or_else(|| ChatPullRequestStoreError::Validation("The pull request link is invalid.".into()))?;
        let op_id = operation_id.map(str::to_owned);
        self.update(chat_id, move |file| {
            let key = pull_request_ref_key(&normalized.pr_ref());
            if let Some(ref oid) = op_id {
                if !file.pending_creates.iter().any(|i| i.operation_id == *oid) {
                    return Err(StoreError::other("The pull request creation is no longer pending."));
                }
                file.pending_creates.retain(|i| i.operation_id != *oid);
            }
            file.dismissed.retain(|r| pull_request_ref_key(r) != key);
            if let Some(existing) = file.links.iter_mut().find(|e| pull_request_ref_key(&e.pr_ref()) == key) {
                existing.url = normalized.url;
                existing.source = normalized.source;
                if let Some(snap) = normalized.snapshot {
                    existing.snapshot = Some(snap);
                }
                return Ok(existing.clone());
            }
            if file.links.len() >= MAX_CHAT_PULL_REQUEST_LINKS {
                return Err(StoreError::other("This chat already has the maximum number of linked pull requests."));
            }
            file.links.push(normalized.clone());
            Ok(normalized)
        })
    }

    pub fn unlink(&self, chat_id: &str, pr_ref: &ChatPullRequestRef) -> Result<bool, ChatPullRequestStoreError> {
        let key = pull_request_ref_key(pr_ref);
        let pr_ref = pr_ref.clone();
        self.update(chat_id, move |file| {
            let before = file.links.len();
            file.links.retain(|e| pull_request_ref_key(&e.pr_ref()) != key);
            if file.links.len() == before {
                return Ok(false);
            }
            if !file.dismissed.iter().any(|e| pull_request_ref_key(e) == key) {
                file.dismissed.push(pr_ref);
            }
            Ok(true)
        })
    }

    pub fn list_dismissed(&self, chat_id: &str) -> Result<Vec<ChatPullRequestRef>, ChatPullRequestStoreError> {
        Ok(self.store(chat_id)?.load()?.dismissed)
    }

    pub fn update_snapshot(
        &self,
        chat_id: &str,
        pr_ref: &ChatPullRequestRef,
        snapshot: &ChatPullRequestSnapshot,
    ) -> Result<Option<ChatPullRequestLink>, ChatPullRequestStoreError> {
        let raw = serde_json::to_value(snapshot).map_err(|e| ChatPullRequestStoreError::Validation(e.to_string()))?;
        let normalized = normalize_chat_pull_request_snapshot(&raw)
            .ok_or_else(|| ChatPullRequestStoreError::Validation("The pull request snapshot is invalid.".into()))?;
        let key = pull_request_ref_key(pr_ref);
        self.update(chat_id, move |file| {
            let Some(existing) = file.links.iter_mut().find(|e| pull_request_ref_key(&e.pr_ref()) == key) else {
                return Ok(None);
            };
            existing.snapshot = Some(normalized);
            Ok(Some(existing.clone()))
        })
    }

    /// Persist create intent before PR creation runs; survives a crash.
    pub fn record_create_intent(
        &self,
        chat_id: &str,
        intent: &ChatPullRequestCreateIntent,
    ) -> Result<ChatPullRequestCreateIntent, ChatPullRequestStoreError> {
        let raw = serde_json::to_value(intent).map_err(|e| ChatPullRequestStoreError::Validation(e.to_string()))?;
        let normalized = normalize_chat_pull_request_create_intent(&raw).ok_or_else(|| {
            ChatPullRequestStoreError::Validation("The pull request creation intent is invalid.".into())
        })?;
        let result = normalized.clone();
        self.update(chat_id, move |file| {
            if file.pending_creates.iter().any(|entry| {
                entry.operation_id != normalized.operation_id
                    && entry.host == normalized.host
                    && entry.repository == normalized.repository
                    && entry.head_branch == normalized.head_branch
                    && entry.base_branch == normalized.base_branch
            }) {
                return Err(StoreError::other(
                    "This branch already has an unresolved pull request creation. Refresh it before retrying.",
                ));
            }
            file.pending_creates.retain(|e| e.operation_id != normalized.operation_id);
            if file.pending_creates.len() >= MAX_PENDING_CREATES {
                return Err(StoreError::other(
                    "This chat has too many unresolved pull request creations. Resolve or clear them before creating another.",
                ));
            }
            file.pending_creates.push(normalized);
            Ok(())
        })?;
        Ok(result)
    }

    pub fn list_create_intents(
        &self,
        chat_id: &str,
    ) -> Result<Vec<ChatPullRequestCreateIntent>, ChatPullRequestStoreError> {
        Ok(self.store(chat_id)?.load()?.pending_creates)
    }

    pub fn clear_create_intent(&self, chat_id: &str, operation_id: &str) -> Result<(), ChatPullRequestStoreError> {
        let oid = operation_id.to_owned();
        self.update(chat_id, move |file| {
            file.pending_creates.retain(|e| e.operation_id != oid);
            Ok(())
        })
    }

    /// Remove every link for a chat. Local files only — never touches GitHub.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), ChatPullRequestStoreError> {
        if !is_safe_chat_pull_request_chat_id(chat_id) {
            return Err(ChatPullRequestStoreError::Validation("Invalid chat id.".into()));
        }
        let existing = {
            let mut inner = lock_inner(&self.inner);
            inner.deleted_chats.insert(chat_id.to_owned());
            inner.stores.get(chat_id).cloned()
        };
        if let Some(store) = existing {
            drop(store.load());
            drop(store.update(|_| Ok(()), &|| false, None));
        }
        let root = (self.root)();
        let destination = root.join(format!("{chat_id}.json"));
        match fs::read_dir(&root) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if is_data_store_recovery_file(&name, &destination) {
                        let path = root.join(&name);
                        if path.is_dir() {
                            drop(fs::remove_dir_all(&path));
                        } else {
                            drop(fs::remove_file(&path));
                        }
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(ChatPullRequestStoreError::Io(e)),
        }
        match fs::remove_file(&destination) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(ChatPullRequestStoreError::Io(e)),
        }
        lock_inner(&self.inner).stores.remove(chat_id);
        Ok(())
    }

    fn update<R>(
        &self,
        chat_id: &str,
        mutation: impl FnOnce(&mut ChatPullRequestFile) -> Result<R, StoreError>,
    ) -> Result<R, ChatPullRequestStoreError> {
        let store = self.store(chat_id)?;
        let inner = Arc::clone(&self.inner);
        let id = chat_id.to_owned();
        store
            .update(mutation, &move || !lock_inner(&inner).deleted_chats.contains(&id), None)
            .map_err(ChatPullRequestStoreError::from)
    }

    fn store(&self, chat_id: &str) -> Result<Arc<DataStore<ChatPullRequestFile>>, ChatPullRequestStoreError> {
        if !is_safe_chat_pull_request_chat_id(chat_id) {
            return Err(ChatPullRequestStoreError::Validation("Invalid chat id.".into()));
        }
        let mut inner = lock_inner(&self.inner);
        if inner.deleted_chats.contains(chat_id) {
            return Err(ChatPullRequestStoreError::ChatDeleted);
        }
        if let Some(existing) = inner.stores.get(chat_id) {
            return Ok(Arc::clone(existing));
        }
        let id_norm = chat_id.to_owned();
        let id_safe = chat_id.to_owned();
        let before_write_publish = self.before_write_publish.clone().map(|hook| {
            let fence: aiden_fs::store::CacheFence<ChatPullRequestFile> = Arc::new(move |_prev, _next| hook());
            fence
        });
        let opts = DataStoreOptions {
            max_bytes: Some(MAX_FILE_BYTES),
            file_mode: Some(0o600),
            preserve_corrupt_file: true,
            reload_before_write: true,
            reject_unsafe_write: true,
            normalize: Some(Arc::new(move |val| normalize_file(&id_norm, val))),
            is_safe: Some(Arc::new(move |val| is_safe_file(&id_safe, val))),
            before_load_commit: self.before_load_commit.clone(),
            before_write_publish,
            ..Default::default()
        };
        let created =
            Arc::new(DataStore::new(format!("{chat_id}.json"), empty_file(chat_id), Arc::clone(&self.root), opts));
        inner.stores.insert(chat_id.to_owned(), Arc::clone(&created));
        Ok(created)
    }
}
