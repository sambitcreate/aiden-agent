//! Private host verification receipts (`main/services/pi-verification-store.ts`).
//!
//! Deliberately absent from model tools and Remote messages. Stored in
//! `<root>/pi-verification-receipts.json` (mode 0600, bounded to 512 entries, 7-day retention) with
//! raw evidence in `<root>/pi-verification-evidence-v2.json`, its `-blobs` folder and the older
//! `<root>/pi-verification-evidence.json`. Corrupt or unreadable files fail closed
//! and are preserved untouched without blocking startup or failing a finished run.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_agent_core::CancelSignal;
use aiden_core::Clock;
use aiden_tools::tool_output_store::{ToolOutputStore, tool_output_scope, tool_output_scope_str};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Receipt retention window (7 days in ms, `VERIFICATION_RETENTION_MS`).
pub const VERIFICATION_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
const MAX_RECEIPTS: usize = 512;
pub(crate) const RECEIPTS_FILE: &str = "pi-verification-receipts.json";
/// The older evidence list; [`ToolOutputStore`] names the current index and payloads after it.
pub(crate) const EVIDENCE_FILE: &str = "pi-verification-evidence.json";
pub(crate) const EVIDENCE_INDEX_FILE: &str = "pi-verification-evidence-v2.json";
pub(crate) const EVIDENCE_BLOBS_FOLDER: &str = "pi-verification-evidence-blobs";
/// The tool name raw evidence is retained under.
const EVIDENCE_TOOL: &str = "host_verification";
const UNREADABLE: &str = "Verification evidence is unreadable and was preserved.";
const DELETED: &str = "Verification chat was deleted.";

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
    tool_output_scope_str(chat_id)
}

/// Compute the hashed run/session scope key matching `toolOutputScope({ runId, sessionId })`.
#[must_use]
pub fn verification_run_scope(run_id: &str, session_id: &str) -> String {
    tool_output_scope(&aiden_json::json!({ "runId": run_id, "sessionId": session_id }))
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

/// What a host observer saw (`observe()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostObservation {
    pub result: VerificationResult,
    pub evidence: Option<String>,
}

/// Hashes the complete artifact examined, not its model description.
pub type ArtifactSnapshot = Arc<dyn Fn() -> BoxFuture<'static, Result<String, String>> + Send + Sync>;
/// Observes the artifact once.
pub type HostObserver =
    Box<dyn FnOnce(Option<CancelSignal>) -> BoxFuture<'static, Result<HostObservation, String>> + Send>;

/// `HostVerificationCheck`: a check [`PiVerificationStore::check`] runs at most once.
pub struct HostVerificationCheck {
    pub check_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub artifact_id: String,
    pub kind: VerificationKind,
    pub snapshot: ArtifactSnapshot,
    pub observe: HostObserver,
}

/// Whether a receipt's raw evidence can still be read ([`PiVerificationStore::inspect`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceState {
    Available,
    Missing,
    NotRetained,
}

/// `inspect(...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerificationInspection {
    /// The artifact changed since it was checked.
    pub stale: bool,
    pub evidence: EvidenceState,
}

/// The identity a receipt is recorded under.
struct CheckIdentity<'a> {
    check_id: &'a str,
    run_id: &'a str,
    turn_id: &'a str,
    artifact_id: &'a str,
    kind: VerificationKind,
}

impl CheckIdentity<'_> {
    fn valid(&self) -> bool {
        [self.check_id, self.run_id, self.turn_id, self.artifact_id].iter().all(|id| is_valid_id(id))
    }

    fn receipt(
        &self,
        snapshot: String,
        result: VerificationResult,
        observed_at: i64,
        evidence_handle: Option<String>,
        limitations: Vec<VerificationLimitation>,
    ) -> VerificationReceipt {
        let mut unique: Vec<VerificationLimitation> = Vec::new();
        for limitation in limitations {
            if !unique.contains(&limitation) {
                unique.push(limitation);
            }
        }
        VerificationReceipt {
            version: 1,
            check_id: self.check_id.to_owned(),
            run_id: self.run_id.to_owned(),
            turn_id: self.turn_id.to_owned(),
            artifact_id: self.artifact_id.to_owned(),
            snapshot,
            kind: self.kind,
            result,
            observed_at,
            evidence_handle,
            limitations: unique,
        }
    }
}

fn kind_limitations(kind: VerificationKind) -> Vec<VerificationLimitation> {
    match kind {
        VerificationKind::ResponseEnded => vec![VerificationLimitation::LifecycleOnly],
        VerificationKind::ToolExecution => vec![VerificationLimitation::CommandOnly],
        VerificationKind::ArtifactCheck | VerificationKind::TaskPredicate => Vec::new(),
    }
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
    outputs: ToolOutputStore,
    /// Checks run one at a time, in the order they were asked for.
    queue: tokio::sync::Mutex<()>,
}

/// A chat's queued or running check; reconciliation fences chats that have one.
struct PendingCheck<'a> {
    store: &'a PiVerificationStore,
    chat: String,
}

impl Drop for PendingCheck<'_> {
    fn drop(&mut self) {
        let mut st = self.store.state();
        if let Some(count) = st.pending_chats.get_mut(&self.chat) {
            *count -= 1;
            if *count == 0 {
                st.pending_chats.remove(&self.chat);
            }
        }
    }
}

impl PiVerificationStore {
    #[must_use]
    pub fn open(root: &Path, clock: Arc<dyn Clock>) -> Self {
        let evidence_root = root.to_path_buf();
        let evidence_clock = Arc::clone(&clock);
        Self {
            root: root.to_path_buf(),
            clock,
            outputs: ToolOutputStore::new(
                Arc::new(move || evidence_root.clone()),
                Arc::new(move || evidence_clock.now_ms()),
                Some(EVIDENCE_FILE),
                Arc::new(aiden_core::RandomIds),
            ),
            queue: tokio::sync::Mutex::new(()),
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
        self.state().interceptor = interceptor;
    }

    fn receipts_path(&self) -> PathBuf {
        self.root.join(RECEIPTS_FILE)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn io(&self) -> std::sync::MutexGuard<'_, ()> {
        self.io_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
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
        let rows: Vec<StoredReceipt> = serde_json::from_str(&text).map_err(|_| UNREADABLE.to_owned())?;
        if rows.len() > MAX_RECEIPTS
            || !rows.iter().all(|r| is_valid_hash(&r.chat) && is_valid_hash(&r.scope) && valid_receipt(&r.receipt))
        {
            return Err(UNREADABLE.to_owned());
        }
        Ok(rows)
    }

    fn can_publish(&self, chat_hash: &str) -> bool {
        !self.state().deleted_chats.contains(chat_hash)
    }

    fn pending(&self, chat: &str) -> PendingCheck<'_> {
        *self.state().pending_chats.entry(chat.to_owned()).or_insert(0) += 1;
        PendingCheck { store: self, chat: chat.to_owned() }
    }

    /// The receipt already recorded for this check; its identity must match.
    fn prior(
        &self,
        chat: &str,
        scope: &str,
        identity: &CheckIdentity<'_>,
    ) -> Result<Option<VerificationReceipt>, String> {
        let rows = {
            let _io = self.io();
            self.load_receipts_locked()?
        };
        let Some(prior) = rows
            .into_iter()
            .find(|r| r.chat == chat && r.scope == scope && r.receipt.check_id == identity.check_id)
            .map(|r| r.receipt)
        else {
            return Ok(None);
        };
        let same = prior.run_id == identity.run_id
            && prior.turn_id == identity.turn_id
            && prior.artifact_id == identity.artifact_id
            && prior.kind == identity.kind;
        if same { Ok(Some(prior)) } else { Err("Verification identity reused.".into()) }
    }

    /// Publish a receipt, unless the chat was deleted meanwhile.
    fn commit(&self, chat: &str, scope: &str, receipt: &VerificationReceipt) -> Result<(), String> {
        if !valid_receipt(receipt) {
            return Err("Invalid host verification receipt.".into());
        }
        let _io = self.io();
        let mut rows = self.load_receipts_locked()?;
        if !self.can_publish(chat) {
            return Err(DELETED.into());
        }
        if rows.iter().any(|r| r.chat == chat && r.scope == scope && r.receipt.check_id == receipt.check_id) {
            return Err("Verification observation already recorded.".into());
        }
        let now = self.now_ms();
        let cutoff = now - VERIFICATION_RETENTION_MS;
        rows.retain(|r| r.receipt.observed_at > cutoff && r.receipt.observed_at <= now);
        if rows.len() >= MAX_RECEIPTS {
            let drop_count = rows.len() - (MAX_RECEIPTS - 1);
            rows.drain(0..drop_count);
        }
        rows.push(StoredReceipt { chat: chat.to_owned(), scope: scope.to_owned(), receipt: receipt.clone() });
        let bytes = serde_json::to_vec(&rows).map_err(|e| e.to_string())?;
        Self::write_private_json(&self.receipts_path(), &bytes)
    }

    /// `check(chatId, scope, check, signal)`: run a host observation once and record what it saw.
    /// Duplicates return the recorded receipt without observing again. The artifact is hashed
    /// before and after, so a result for bytes that changed is inconclusive.
    pub fn check<'a>(
        &'a self,
        chat_id: &'a str,
        scope: &'a str,
        check: HostVerificationCheck,
        signal: Option<CancelSignal>,
    ) -> BoxFuture<'a, Result<VerificationReceipt, String>> {
        // Counted before the future is first polled: a queued check is fenced too.
        let pending = self.pending(&verification_chat_key(chat_id));
        Box::pin(async move {
            let _turn = self.queue.lock().await;
            self.check_once(chat_id, &pending.chat, scope, check, signal).await
        })
    }

    async fn check_once(
        &self,
        chat_id: &str,
        chat: &str,
        scope: &str,
        check: HostVerificationCheck,
        signal: Option<CancelSignal>,
    ) -> Result<VerificationReceipt, String> {
        let HostVerificationCheck { check_id, run_id, turn_id, artifact_id, kind, snapshot, observe } = check;
        let identity =
            CheckIdentity { check_id: &check_id, run_id: &run_id, turn_id: &turn_id, artifact_id: &artifact_id, kind };
        if !is_valid_hash(scope) || !identity.valid() {
            return Err("Invalid host verification identity.".into());
        }
        if !self.can_publish(chat) {
            return Err(DELETED.into());
        }
        if let Some(prior) = self.prior(chat, scope, &identity)? {
            return Ok(prior);
        }
        let before = snapshot().await?;
        if !is_valid_hash(&before) {
            return Err("Invalid artifact snapshot.".into());
        }
        let aborted = || signal.as_ref().is_some_and(CancelSignal::is_cancelled);
        let mut limitations = kind_limitations(kind);
        let mut result = VerificationResult::NotRun;
        let mut evidence_handle = None;
        if aborted() {
            limitations.push(VerificationLimitation::Cancelled);
        } else {
            match observe(signal.clone()).await {
                Ok(observed) => {
                    result = observed.result;
                    if let Some(evidence) = observed.evidence {
                        let current = || !aborted() && self.can_publish(chat);
                        match self.outputs.put(chat_id, scope, EVIDENCE_TOOL, &evidence, &current) {
                            Ok(handle) => evidence_handle = Some(handle),
                            Err(_) => {
                                limitations.push(VerificationLimitation::EvidenceUnavailable);
                                result = VerificationResult::Inconclusive;
                            }
                        }
                    }
                }
                Err(_) => {
                    limitations.push(VerificationLimitation::ObserverFailed);
                    result = VerificationResult::Inconclusive;
                }
            }
            if aborted() {
                limitations.push(VerificationLimitation::Cancelled);
                result = VerificationResult::Inconclusive;
            }
            match snapshot().await {
                Ok(after) if after == before => {}
                Ok(_) => {
                    limitations.push(VerificationLimitation::ArtifactChanged);
                    result = VerificationResult::Inconclusive;
                }
                Err(_) => {
                    limitations.push(VerificationLimitation::ObserverFailed);
                    result = VerificationResult::Inconclusive;
                }
            }
        }
        let receipt = identity.receipt(before, result, self.now_ms(), evidence_handle, limitations);
        self.commit(chat, scope, &receipt)?;
        Ok(receipt)
    }

    /// Record a receipt for something the host already observed (a command's result, a finished
    /// operation), without re-reading an artifact.
    pub fn record(
        &self,
        chat_id: &str,
        scope: &str,
        input: HostVerificationInput,
    ) -> Result<VerificationReceipt, String> {
        let identity = CheckIdentity {
            check_id: &input.check_id,
            run_id: &input.run_id,
            turn_id: &input.turn_id,
            artifact_id: &input.artifact_id,
            kind: input.kind,
        };
        if !is_valid_hash(scope) || !identity.valid() {
            return Err("Invalid host verification identity.".into());
        }
        if !is_valid_hash(&input.snapshot) {
            return Err("Invalid artifact snapshot.".into());
        }
        let chat = verification_chat_key(chat_id);
        let _pending = self.pending(&chat);
        let interceptor = self.state().interceptor.clone();
        if let Some(hook) = interceptor {
            hook(chat_id, scope, &input.check_id)?;
        }
        if !self.can_publish(&chat) {
            return Err(DELETED.into());
        }
        if let Some(prior) = self.prior(&chat, scope, &identity)? {
            return Ok(prior);
        }
        let mut limitations = kind_limitations(input.kind);
        let mut result = input.result;
        let mut evidence_handle = None;
        if input.cancelled {
            limitations.push(VerificationLimitation::Cancelled);
            result = VerificationResult::Inconclusive;
        } else if let Some(content) = &input.evidence {
            match self.outputs.put(chat_id, scope, EVIDENCE_TOOL, content, &|| self.can_publish(&chat)) {
                Ok(handle) => evidence_handle = Some(handle),
                Err(_) => {
                    limitations.push(VerificationLimitation::EvidenceUnavailable);
                    result = VerificationResult::Inconclusive;
                }
            }
        }
        let receipt = identity.receipt(input.snapshot.clone(), result, self.now_ms(), evidence_handle, limitations);
        self.commit(&chat, scope, &receipt)?;
        Ok(receipt)
    }

    /// List retained receipts for `(chat_id, scope)`.
    pub fn list(&self, chat_id: &str, scope: &str) -> Result<Vec<VerificationReceipt>, String> {
        let _io = self.io();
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

    /// `inspect(chatId, scope, receipt, currentSnapshot)`: whether the checked artifact changed
    /// since, and whether the receipt's raw evidence can still be read.
    pub fn inspect(
        &self,
        chat_id: &str,
        scope: &str,
        receipt: &VerificationReceipt,
        current_snapshot: &str,
    ) -> Result<VerificationInspection, String> {
        let stored = self
            .list(chat_id, scope)?
            .into_iter()
            .find(|row| row == receipt)
            .ok_or("Verification receipt is unavailable.")?;
        let evidence = match &stored.evidence_handle {
            None => EvidenceState::NotRetained,
            Some(handle) if self.evidence(chat_id, scope, handle, 0, 1).is_ok() => EvidenceState::Available,
            Some(_) => EvidenceState::Missing,
        };
        Ok(VerificationInspection { stale: stored.snapshot != current_snapshot, evidence })
    }

    fn evidence(
        &self,
        chat_id: &str,
        scope: &str,
        handle: &str,
        offset: usize,
        length: usize,
    ) -> Result<String, String> {
        self.outputs
            .read(chat_id, scope, &HashSet::from([EVIDENCE_TOOL.to_owned()]), handle, offset, length)
            .map_err(|error| error.to_string())
    }

    /// `readEvidence(chatId, scope, checkId)`: the first window of a receipt's raw evidence.
    pub fn read_evidence(&self, chat_id: &str, scope: &str, check_id: &str) -> Result<String, String> {
        let handle = self
            .list(chat_id, scope)?
            .into_iter()
            .find(|r| r.check_id == check_id)
            .and_then(|r| r.evidence_handle)
            .ok_or("Verification evidence is unavailable.")?;
        self.evidence(chat_id, scope, &handle, 0, 8_000)
    }

    /// Fence publication for chats synchronously (`revokeChats`).
    pub fn revoke_chats<I, S>(&self, chat_ids: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut st = self.state();
        for chat_id in chat_ids {
            st.deleted_chats.insert(verification_chat_key(chat_id.as_ref()));
        }
    }

    /// Delete all receipts and evidence for `chat_id` (`deleteByChat`).
    pub fn delete_by_chat(&self, chat_id: &str) -> Result<(), String> {
        let chat_hash = verification_chat_key(chat_id);
        self.state().deleted_chats.insert(chat_hash.clone());
        let _io = self.io();
        let receipt_res = self.load_receipts_locked().and_then(|mut rows| {
            let before = rows.len();
            rows.retain(|r| r.chat != chat_hash);
            if rows.len() != before {
                let bytes = serde_json::to_vec(&rows).map_err(|e| e.to_string())?;
                Self::write_private_json(&self.receipts_path(), &bytes)?;
            }
            Ok(())
        });
        // Raw evidence lives in its own store; clean it even when the receipt index is unreadable
        // and must stay preserved.
        let evidence_res = self.outputs.delete_by_chat(chat_id).map_err(|error| error.to_string());
        receipt_res.and(evidence_res)
    }

    /// Reconcile receipts and evidence against the set of live `valid_chat_ids` (`reconcileChats`).
    pub fn reconcile_chats(&self, valid_chat_ids: &HashSet<String>) -> Result<(), String> {
        let valid: HashSet<String> = valid_chat_ids.iter().map(|id| verification_chat_key(id)).collect();
        {
            let mut st = self.state();
            let pending: Vec<String> = st.pending_chats.keys().cloned().collect();
            for chat in pending {
                if !valid.contains(&chat) {
                    st.deleted_chats.insert(chat);
                }
            }
        }
        let _io = self.io();
        let receipt_res = self.load_receipts_locked().and_then(|mut rows| {
            {
                let mut st = self.state();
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
        // Raw evidence lives in its own store; clean it even when the receipt index is unreadable
        // and must stay preserved.
        let evidence_res = self.outputs.reconcile_chats(valid_chat_ids).map_err(|error| error.to_string());
        receipt_res.and(evidence_res)
    }
}
