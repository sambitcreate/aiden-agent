//! Private host verification receipts (`main/services/pi-verification-store.ts`).
//!
//! Deliberately absent from model tools and Remote messages. Stored in
//! `<root>/pi-verification-receipts.json` (mode 0600, bounded to 512 entries, 7-day retention) with
//! raw evidence in `<root>/pi-verification-evidence.json`. Corrupt or unreadable files fail closed
//! and are preserved untouched without blocking startup or failing a finished run.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_core::Clock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Receipt retention window (7 days in ms, `VERIFICATION_RETENTION_MS`).
pub const VERIFICATION_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
const MAX_RECEIPTS: usize = 512;
const RECEIPTS_FILE: &str = "pi-verification-receipts.json";
const EVIDENCE_FILE: &str = "pi-verification-evidence.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationResult {
    Passed,
    Failed,
    NotRun,
    Inconclusive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationKind {
    ResponseEnded,
    ToolExecution,
    ArtifactCheck,
    TaskPredicate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationLimitation {
    CommandOnly,
    LifecycleOnly,
    Cancelled,
    ObserverFailed,
    ArtifactChanged,
    EvidenceUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationReceipt {
    pub version: u8,
    pub check_id: String,
    pub run_id: String,
    pub turn_id: String,
    /// Opaque host identity; never a path or command.
    pub artifact_id: String,
    pub snapshot: String,
    pub kind: VerificationKind,
    pub result: VerificationResult,
    pub observed_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_handle: Option<String>,
    pub limitations: Vec<VerificationLimitation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredReceipt {
    chat: String,
    scope: String,
    receipt: VerificationReceipt,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct EvidenceEntry {
    chat: String,
    scope: String,
    content: String,
}

/// SHA-256 hex digest (`verificationSnapshot`).
#[must_use]
pub fn verification_snapshot(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Convert existing runtime identities to private, bounded receipt identities
/// (`verificationIdentity`).
#[must_use]
pub fn verification_identity(kind: &str, value: &str) -> String {
    format!("{kind}:{}", verification_snapshot(value.as_bytes()))
}

/// Compute the hashed chat scope key matching `toolOutputScope(chatId)`.
#[must_use]
pub fn verification_chat_key(chat_id: &str) -> String {
    verification_snapshot(chat_id.as_bytes())
}

/// Compute the hashed run/session scope key matching `toolOutputScope({ runId, sessionId })`.
#[must_use]
pub fn verification_run_scope(run_id: &str, session_id: &str) -> String {
    let payload = format!("{{\"runId\":{:?},\"sessionId\":{:?}}}", run_id, session_id);
    verification_snapshot(payload.as_bytes())
}

fn is_valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 160
        && bytes[0].is_ascii_alphanumeric()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-'))
}

fn is_valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_receipt(r: &VerificationReceipt) -> bool {
    r.version == 1
        && is_valid_id(&r.check_id)
        && is_valid_id(&r.run_id)
        && is_valid_id(&r.turn_id)
        && is_valid_id(&r.artifact_id)
        && is_valid_hash(&r.snapshot)
        && r.observed_at >= 0
}

/// Observation input for [`PiVerificationStore::record`].
pub struct HostVerificationInput {
    pub check_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub artifact_id: String,
    pub kind: VerificationKind,
    pub snapshot: String,
    pub result: VerificationResult,
    pub evidence: Option<String>,
    pub cancelled: bool,
}

type CheckInterceptor = Arc<dyn Fn(&str, &str, &str) -> Result<(), String> + Send + Sync>;

struct Inner {
    deleted_chats: HashSet<String>,
    pending_chats: HashMap<String, usize>,
    interceptor: Option<CheckInterceptor>,
}

/// Private host verification receipt store (`PiVerificationStore`).
pub struct PiVerificationStore {
    root: PathBuf,
    clock: Arc<dyn Clock>,
    io_lock: Mutex<()>,
    inner: Mutex<Inner>,
}

impl PiVerificationStore {
    #[must_use]
    pub fn open(root: &Path, clock: Arc<dyn Clock>) -> Self {
        Self {
            root: root.to_path_buf(),
            clock,
            io_lock: Mutex::new(()),
            inner: Mutex::new(Inner {
                deleted_chats: HashSet::new(),
                pending_chats: HashMap::new(),
                interceptor: None,
            }),
        }
    }

    /// Test seam: intercept before a receipt check commits (e.g. to simulate a transient failure
    /// or pause publication while reconciliation runs).
    pub fn set_interceptor(&self, interceptor: Option<CheckInterceptor>) {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).interceptor = interceptor;
    }

    fn receipts_path(&self) -> PathBuf {
        self.root.join(RECEIPTS_FILE)
    }

    fn evidence_path(&self) -> PathBuf {
        self.root.join(EVIDENCE_FILE)
    }

    fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    fn write_private_json(path: &Path, data: &[u8]) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("tmp");
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        f.write_all(data).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        drop(f);
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn load_receipts_locked(&self) -> Result<Vec<StoredReceipt>, String> {
        let path = self.receipts_path();
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.to_string()),
        };
        let rows: Vec<StoredReceipt> = serde_json::from_str(&text)
            .map_err(|_| "Verification evidence is unreadable and was preserved.".to_owned())?;
        if rows.len() > MAX_RECEIPTS
            || !rows.iter().all(|r| is_valid_hash(&r.chat) && is_valid_hash(&r.scope) && valid_receipt(&r.receipt))
        {
            return Err("Verification evidence is unreadable and was preserved.".to_owned());
        }
        Ok(rows)
    }

    fn load_evidence_locked(&self) -> BTreeMap<String, EvidenceEntry> {
        let path = self.evidence_path();
        fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<BTreeMap<String, EvidenceEntry>>(&t).ok())
            .unwrap_or_default()
    }

    fn can_publish(&self, chat_hash: &str) -> bool {
        !self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).deleted_chats.contains(chat_hash)
    }

    /// Record one verification receipt (`PiVerificationStore.check`).
    pub fn record(
        &self,
        chat_id: &str,
        scope: &str,
        input: HostVerificationInput,
    ) -> Result<VerificationReceipt, String> {
        if !is_valid_hash(scope)
            || !is_valid_id(&input.check_id)
            || !is_valid_id(&input.run_id)
            || !is_valid_id(&input.turn_id)
            || !is_valid_id(&input.artifact_id)
        {
            return Err("Invalid host verification identity.".into());
        }
        if !is_valid_hash(&input.snapshot) {
            return Err("Invalid artifact snapshot.".into());
        }
        let chat_hash = verification_chat_key(chat_id);
        let interceptor = {
            let mut st = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *st.pending_chats.entry(chat_hash.clone()).or_insert(0) += 1;
            st.interceptor.clone()
        };
        let outcome = (|| -> Result<VerificationReceipt, String> {
            if let Some(hook) = interceptor {
                hook(chat_id, scope, &input.check_id)?;
            }
            if !self.can_publish(&chat_hash) {
                return Err("Verification chat was deleted.".into());
            }
            let _io = self.io_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut rows = self.load_receipts_locked()?;
            if let Some(prior) =
                rows.iter().find(|r| r.chat == chat_hash && r.scope == scope && r.receipt.check_id == input.check_id)
            {
                if prior.receipt.run_id != input.run_id
                    || prior.receipt.turn_id != input.turn_id
                    || prior.receipt.artifact_id != input.artifact_id
                    || prior.receipt.kind != input.kind
                {
                    return Err("Verification identity reused.".into());
                }
                return Ok(prior.receipt.clone());
            }

            let mut limitations = match input.kind {
                VerificationKind::ResponseEnded => vec![VerificationLimitation::LifecycleOnly],
                VerificationKind::ToolExecution => vec![VerificationLimitation::CommandOnly],
                _ => Vec::new(),
            };
            let mut result = input.result;
            let mut evidence_handle = None;
            if input.cancelled {
                limitations.push(VerificationLimitation::Cancelled);
                result = VerificationResult::Inconclusive;
            } else if let Some(content) = input.evidence {
                let handle = verification_snapshot(format!("{}:{}:{}", chat_hash, scope, input.check_id).as_bytes())
                    [..36]
                    .to_owned();
                let mut evidence = self.load_evidence_locked();
                evidence.insert(
                    handle.clone(),
                    EvidenceEntry { chat: chat_hash.clone(), scope: scope.to_owned(), content },
                );
                match serde_json::to_vec(&evidence)
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| Self::write_private_json(&self.evidence_path(), &bytes))
                {
                    Ok(()) => evidence_handle = Some(handle),
                    Err(_) => {
                        limitations.push(VerificationLimitation::EvidenceUnavailable);
                        result = VerificationResult::Inconclusive;
                    }
                }
            }

            if !self.can_publish(&chat_hash) {
                return Err("Verification chat was deleted.".into());
            }

            let now = self.now_ms();
            let receipt = VerificationReceipt {
                version: 1,
                check_id: input.check_id,
                run_id: input.run_id,
                turn_id: input.turn_id,
                artifact_id: input.artifact_id,
                snapshot: input.snapshot,
                kind: input.kind,
                result,
                observed_at: now,
                evidence_handle,
                limitations,
            };
            if !valid_receipt(&receipt) {
                return Err("Invalid host verification receipt.".into());
            }
            let cutoff = now - VERIFICATION_RETENTION_MS;
            rows.retain(|r| r.receipt.observed_at > cutoff && r.receipt.observed_at <= now);
            if rows.len() >= MAX_RECEIPTS {
                let drop_count = rows.len() - (MAX_RECEIPTS - 1);
                rows.drain(0..drop_count);
            }
            rows.push(StoredReceipt { chat: chat_hash.clone(), scope: scope.to_owned(), receipt: receipt.clone() });
            let bytes = serde_json::to_vec(&rows).map_err(|e| e.to_string())?;
            Self::write_private_json(&self.receipts_path(), &bytes)?;
            Ok(receipt)
        })();
        {
            let mut st = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(count) = st.pending_chats.get_mut(&chat_hash) {
                if *count <= 1 {
                    st.pending_chats.remove(&chat_hash);
                } else {
                    *count -= 1;
                }
            }
        }
        outcome
    }

    /// List retained receipts for `(chat_id, scope)`.
    pub fn list(&self, chat_id: &str, scope: &str) -> Result<Vec<VerificationReceipt>, String> {
        let _io = self.io_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let rows = self.load_receipts_locked()?;
        let chat_hash = verification_chat_key(chat_id);
        let now = self.now_ms();
        let cutoff = now - VERIFICATION_RETENTION_MS;
        Ok(rows
            .into_iter()
            .filter(|r| {
                r.chat == chat_hash
                    && r.scope == scope
                    && r.receipt.observed_at > cutoff
                    && r.receipt.observed_at <= now
            })
            .map(|r| r.receipt)
            .collect())
    }

    /// Read stored evidence text for `(chat_id, scope, check_id)`.
    pub fn read_evidence(&self, chat_id: &str, scope: &str, check_id: &str) -> Result<String, String> {
        let receipts = self.list(chat_id, scope)?;
        let Some(handle) = receipts.into_iter().find(|r| r.check_id == check_id).and_then(|r| r.evidence_handle) else {
            return Err("Verification evidence is unavailable.".into());
        };
        let _io = self.io_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let evidence = self.load_evidence_locked();
        let chat_hash = verification_chat_key(chat_id);
        evidence
            .get(&handle)
            .filter(|e| e.chat == chat_hash && e.scope == scope)
            .map(|e| e.content.clone())
            .ok_or_else(|| "Verification evidence is unavailable.".into())
    }

    /// Fence publication for chats synchronously (`revokeChats`).
    pub fn revoke_chats<I, S>(&self, chat_ids: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut st = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for chat_id in chat_ids {
            st.deleted_chats.insert(verification_chat_key(chat_id.as_ref()));
        }
    }

    /// Delete all receipts and evidence for `chat_id` (`deleteByChat`).
    pub fn delete_by_chat(&self, chat_id: &str) -> Result<(), String> {
        let chat_hash = verification_chat_key(chat_id);
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).deleted_chats.insert(chat_hash.clone());
        let _io = self.io_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let receipt_res = self.load_receipts_locked().and_then(|mut rows| {
            let before = rows.len();
            rows.retain(|r| r.chat != chat_hash);
            if rows.len() != before {
                let bytes = serde_json::to_vec(&rows).map_err(|e| e.to_string())?;
                Self::write_private_json(&self.receipts_path(), &bytes)?;
            }
            Ok(())
        });
        let mut evidence = self.load_evidence_locked();
        let before = evidence.len();
        evidence.retain(|_, v| v.chat != chat_hash);
        if evidence.len() != before
            && let Ok(bytes) = serde_json::to_vec(&evidence)
        {
            drop(Self::write_private_json(&self.evidence_path(), &bytes));
        }
        receipt_res
    }

    /// Reconcile receipts and evidence against the set of live `valid_chat_ids` (`reconcileChats`).
    pub fn reconcile_chats(&self, valid_chat_ids: &HashSet<String>) -> Result<(), String> {
        let valid: HashSet<String> = valid_chat_ids.iter().map(|id| verification_chat_key(id)).collect();
        {
            let mut st = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let pending: Vec<String> = st.pending_chats.keys().cloned().collect();
            for chat in pending {
                if !valid.contains(&chat) {
                    st.deleted_chats.insert(chat);
                }
            }
        }
        let _io = self.io_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let receipt_res = self.load_receipts_locked().and_then(|mut rows| {
            {
                let mut st = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                for row in &rows {
                    if !valid.contains(&row.chat) {
                        st.deleted_chats.insert(row.chat.clone());
                    }
                }
            }
            let before = rows.len();
            rows.retain(|r| valid.contains(&r.chat));
            if rows.len() != before {
                let bytes = serde_json::to_vec(&rows).map_err(|e| e.to_string())?;
                Self::write_private_json(&self.receipts_path(), &bytes)?;
            }
            Ok(())
        });
        let mut evidence = self.load_evidence_locked();
        let before = evidence.len();
        evidence.retain(|_, v| valid.contains(&v.chat));
        if evidence.len() != before
            && let Ok(bytes) = serde_json::to_vec(&evidence)
        {
            drop(Self::write_private_json(&self.evidence_path(), &bytes));
        }
        receipt_res
    }
}
