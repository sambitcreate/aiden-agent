//! Private host-owned workflow lessons (`main/services/workflow-evidence-store.ts`).
//!
//! Evidence bundles freeze references to host verification receipts, and lesson drafts hang off a
//! bundle. They are separate from personal memory, a Bot's persona and executable skills: no model
//! tool, Remote message, retrieval injection or adoption path reads them. The caller supplies
//! trusted artifact readers, never verdicts. Stored in `<root>/workflow-evidence.json` (mode 0600);
//! corrupt or unsupported history is refused and preserved, never replaced.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_agent_core::CancelSignal;
use aiden_core::{Clock, IdSource, RandomIds};
use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use aiden_json::Value;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Deserializer, Serialize};

use crate::verification::{
    EvidenceState, PiVerificationStore, VerificationKind, VerificationReceipt, VerificationResult,
    verification_chat_key, verification_snapshot,
};

/// The store file.
pub const WORKFLOW_EVIDENCE_FILE: &str = "workflow-evidence.json";
const MAX_STORE_BYTES: u64 = 2 * 1024 * 1024;
const WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
const MAX_BUNDLES: usize = 64;
const MAX_LESSONS: usize = 128;
const MAX_CHECKS: usize = 16;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

const UNREADABLE: &str = "Workflow evidence is unreadable and was preserved.";
const SCOPE_UNAVAILABLE: &str = "Workflow evidence scope is unavailable or cancelled.";
const BUNDLE_UNAVAILABLE: &str = "Workflow evidence bundle is unavailable.";
const LINEAGE_CHANGED: &str = "Workflow lesson lineage changed.";
const REQUEST_REUSED: &str = "Workflow lesson request identity reused.";
const LESSONS_FULL: &str = "Workflow lesson evidence is at capacity.";

/// What one observation of a check found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowObservation {
    Current,
    Stale,
    Missing,
    EvidenceMissing,
    ObservationFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowLessonOutcome {
    Candidate,
    NoLesson,
    ConflictingEvidence,
    Withdrawn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowConfidence {
    Unassessed,
    Tentative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowReview {
    Pending,
    Withdrawn,
}

/// A draft is never an authority to apply a change or inject context; every record says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowLimitation {
    SelectionIsNotCausation,
    NotAdopted,
}

const LIMITATIONS: [WorkflowLimitation; 2] =
    [WorkflowLimitation::SelectionIsNotCausation, WorkflowLimitation::NotAdopted];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowComponent {
    pub id: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowProposal {
    pub applicability: String,
    pub operation: String,
    pub limitations: Vec<String>,
}

/// An absent optional field stays `None`; an explicit `null` is refused, as in the TS guards.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// One check of a bundle: a host receipt reference, never a caller-provided verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowEvidenceCheck {
    pub check_id: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub receipt_digest: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    pub observation: WorkflowObservation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowEvidenceBundle {
    pub version: u8,
    pub bundle_id: String,
    pub workflow_id: String,
    pub component: WorkflowComponent,
    pub checks: Vec<WorkflowEvidenceCheck>,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowLessonRecord {
    pub version: u8,
    pub record_id: String,
    pub request_id: String,
    pub lesson_id: String,
    pub revision: usize,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub previous_record_id: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub rollback_of_record_id: Option<String>,
    pub bundle_id: String,
    pub workflow_id: String,
    pub component: WorkflowComponent,
    pub outcome: WorkflowLessonOutcome,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub proposal: Option<WorkflowProposal>,
    pub confidence: WorkflowConfidence,
    pub review: WorkflowReview,
    pub limitations: Vec<WorkflowLimitation>,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scoped<T> {
    chat: String,
    scope: String,
    value: T,
}

impl<T> Scoped<T> {
    fn is(&self, chat: &str, scope: &str) -> bool {
        self.chat == chat && self.scope == scope
    }

    fn same_scope<U>(&self, other: &Scoped<U>) -> bool {
        self.is(&other.chat, &other.scope)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Database {
    version: u8,
    bundles: Vec<Scoped<WorkflowEvidenceBundle>>,
    lessons: Vec<Scoped<WorkflowLessonRecord>>,
}

impl Default for Database {
    fn default() -> Self {
        Self { version: 1, bundles: Vec::new(), lessons: Vec::new() }
    }
}

/// `capture` input as the caller sent it; unknown fields are refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowCaptureInput {
    pub bundle_id: String,
    pub workflow_id: String,
    pub component: WorkflowComponent,
    pub check_ids: Vec<String>,
}

/// `propose` input as the caller sent it; unknown fields are refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowLessonInput {
    pub request_id: String,
    pub lesson_id: String,
    pub bundle_id: String,
    pub outcome: WorkflowLessonOutcome,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub proposal: Option<WorkflowProposal>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub previous_record_id: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub rollback_of_record_id: Option<String>,
}

/// `inspect(...)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowBundleInspection {
    pub expired: bool,
    pub checks: Vec<WorkflowEvidenceCheck>,
    pub supporting_checks: Vec<String>,
}

/// The newest record of one lesson.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowLessonListing {
    pub record: WorkflowLessonRecord,
    pub expired: bool,
}

/// Hashes the current bytes of an artifact (`readSnapshot(artifactId, signal)`).
pub type WorkflowSnapshotReader =
    Arc<dyn Fn(String, Option<CancelSignal>) -> BoxFuture<'static, Result<String, String>> + Send + Sync>;

fn id(value: &str) -> bool {
    value.len() <= 160
        && value.bytes().next().is_some_and(|first| first.is_ascii_alphanumeric())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-'))
}

fn hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn time(value: i64) -> bool {
    (0..=MAX_SAFE_INTEGER).contains(&value)
}

fn window(created_at: i64, expires_at: i64) -> bool {
    time(created_at) && time(expires_at) && expires_at > created_at && expires_at <= created_at + WEEK_MS
}

fn text(value: &str, max: usize) -> bool {
    value.len() <= max
        && value.chars().any(|c| !c.is_whitespace() && c != '\u{feff}')
        && value.chars().all(|c| (c >= ' ' && c != '\u{7f}') || c == '\t' || c == '\n')
}

fn unique<T: std::hash::Hash + Eq>(items: impl Iterator<Item = T>) -> bool {
    let mut seen = HashSet::new();
    items.into_iter().all(|item| seen.insert(item))
}

fn valid_component(value: &WorkflowComponent) -> bool {
    let version = value.version.as_bytes();
    id(&value.id)
        && version.len() <= 80
        && version.first().is_some_and(u8::is_ascii_alphanumeric)
        && version.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'_' | b'-'))
}

fn valid_proposal(value: &WorkflowProposal) -> bool {
    text(&value.applicability, 1_024)
        && text(&value.operation, 2_048)
        && value.limitations.len() <= 8
        && value.limitations.iter().all(|item| text(item, 512))
}

/// Only a candidate carries a proposal.
fn proposal_fits(outcome: WorkflowLessonOutcome, proposal: Option<&WorkflowProposal>) -> bool {
    match outcome {
        WorkflowLessonOutcome::Candidate => proposal.is_some_and(valid_proposal),
        _ => proposal.is_none(),
    }
}

fn confidence(outcome: WorkflowLessonOutcome) -> WorkflowConfidence {
    match outcome {
        WorkflowLessonOutcome::Candidate => WorkflowConfidence::Tentative,
        _ => WorkflowConfidence::Unassessed,
    }
}

fn valid_check(value: &WorkflowEvidenceCheck) -> bool {
    let reference = match (&value.receipt_digest, &value.run_id, &value.artifact_id, &value.snapshot) {
        (None, None, None, None) => value.observation == WorkflowObservation::Missing,
        (Some(digest), Some(run), Some(artifact), Some(snapshot)) => {
            hash(digest) && id(run) && id(artifact) && hash(snapshot)
        }
        _ => false,
    };
    id(&value.check_id) && reference
}

fn valid_bundle(value: &WorkflowEvidenceBundle) -> bool {
    value.version == 1
        && id(&value.bundle_id)
        && id(&value.workflow_id)
        && valid_component(&value.component)
        && window(value.created_at, value.expires_at)
        && (1..=MAX_CHECKS).contains(&value.checks.len())
        && value.checks.iter().all(valid_check)
        && unique(value.checks.iter().map(|check| &check.check_id))
}

fn valid_lesson(value: &WorkflowLessonRecord) -> bool {
    let review = match value.outcome {
        WorkflowLessonOutcome::Withdrawn => WorkflowReview::Withdrawn,
        _ => WorkflowReview::Pending,
    };
    value.version == 1
        && [&value.record_id, &value.request_id, &value.lesson_id, &value.bundle_id, &value.workflow_id]
            .iter()
            .all(|item| id(item))
        && valid_component(&value.component)
        && (1..=MAX_LESSONS).contains(&value.revision)
        && match &value.previous_record_id {
            None => value.revision == 1,
            Some(previous) => id(previous) && value.revision > 1,
        }
        && value.rollback_of_record_id.as_deref().is_none_or(id)
        && proposal_fits(value.outcome, value.proposal.as_ref())
        && value.confidence == confidence(value.outcome)
        && value.review == review
        && value.limitations == LIMITATIONS
        && window(value.created_at, value.expires_at)
}

/// A lesson's bundle, predecessor and rollback target must all be present and belong to it.
fn valid_lineage(row: &Scoped<WorkflowLessonRecord>, database: &Database) -> bool {
    let lesson = &row.value;
    let Some(evidence) = database
        .bundles
        .iter()
        .find(|item| item.same_scope(row) && item.value.bundle_id == lesson.bundle_id)
        .map(|item| &item.value)
    else {
        return false;
    };
    if evidence.workflow_id != lesson.workflow_id || evidence.component != lesson.component {
        return false;
    }
    let same_lesson =
        |item: &Scoped<WorkflowLessonRecord>| item.same_scope(row) && item.value.lesson_id == lesson.lesson_id;
    let record = |record_id: &str| database.lessons.iter().find(|item| item.value.record_id == record_id);
    let prior_ok = lesson.previous_record_id.as_deref().is_none_or(|previous| {
        record(previous).is_some_and(|prior| {
            same_lesson(prior)
                && prior.value.revision + 1 == lesson.revision
                && prior.value.workflow_id == lesson.workflow_id
                && prior.value.created_at <= lesson.created_at
        })
    });
    let rollback_ok = lesson.rollback_of_record_id.as_deref().is_none_or(|target| {
        record(target).is_some_and(|rollback| same_lesson(rollback) && rollback.value.revision < lesson.revision)
    });
    let same_revision =
        database.lessons.iter().filter(|item| same_lesson(item) && item.value.revision == lesson.revision).count();
    prior_ok && rollback_ok && same_revision == 1
}

fn parse_database(value: &Value) -> Option<Database> {
    let database: Database = aiden_json::from_value_ref(value).ok()?;
    let ok = database.version == 1
        && database.bundles.len() <= MAX_BUNDLES
        && database.lessons.len() <= MAX_LESSONS
        && database.bundles.iter().all(|row| hash(&row.chat) && hash(&row.scope) && valid_bundle(&row.value))
        && database.lessons.iter().all(|row| hash(&row.chat) && hash(&row.scope) && valid_lesson(&row.value))
        && unique(database.bundles.iter().map(|row| (&row.chat, &row.scope, &row.value.bundle_id)))
        && unique(database.lessons.iter().map(|row| (&row.chat, &row.scope, &row.value.request_id)))
        && unique(database.lessons.iter().map(|row| &row.value.record_id))
        && database.lessons.iter().all(|row| valid_lineage(row, &database));
    ok.then_some(database)
}

/// Drop expired rows, but keep a lesson's complete lineage, and the bundles it cites, while any
/// revision is live: a live rollback must never point into a pruned prefix of its own history.
fn prune(database: &mut Database, now: i64) {
    type Key = (String, String, String);
    let lesson_key = |row: &Scoped<WorkflowLessonRecord>| -> Key {
        (row.chat.clone(), row.scope.clone(), row.value.lesson_id.clone())
    };
    let live: HashSet<Key> = database.lessons.iter().filter(|row| row.value.expires_at > now).map(lesson_key).collect();
    database.lessons.retain(|row| live.contains(&lesson_key(row)));
    let referenced: HashSet<Key> =
        database.lessons.iter().map(|row| (row.chat.clone(), row.scope.clone(), row.value.bundle_id.clone())).collect();
    database.bundles.retain(|row| {
        row.value.expires_at > now
            || referenced.contains(&(row.chat.clone(), row.scope.clone(), row.value.bundle_id.clone()))
    });
}

fn latest<'a>(database: &'a Database, chat: &str, scope: &str, lesson_id: &str) -> Option<&'a WorkflowLessonRecord> {
    database
        .lessons
        .iter()
        .filter(|row| row.is(chat, scope) && row.value.lesson_id == lesson_id)
        .map(|row| &row.value)
        .max_by_key(|record| record.revision)
}

fn bundle<'a>(database: &'a Database, chat: &str, scope: &str, bundle_id: &str) -> Option<&'a WorkflowEvidenceBundle> {
    database.bundles.iter().find(|row| row.is(chat, scope) && row.value.bundle_id == bundle_id).map(|row| &row.value)
}

fn request<'a>(database: &'a Database, chat: &str, scope: &str, request_id: &str) -> Option<&'a WorkflowLessonRecord> {
    database.lessons.iter().find(|row| row.is(chat, scope) && row.value.request_id == request_id).map(|row| &row.value)
}

/// A lifecycle or command receipt, or one with a limitation, never supports a lesson.
fn supports_lesson(receipt: &VerificationReceipt) -> bool {
    receipt.result == VerificationResult::Passed
        && matches!(receipt.kind, VerificationKind::ArtifactCheck | VerificationKind::TaskPredicate)
        && receipt.limitations.is_empty()
}

fn cancelled(signal: Option<&CancelSignal>) -> bool {
    signal.is_some_and(CancelSignal::is_cancelled)
}

fn message(error: StoreError) -> String {
    error.to_string()
}

#[derive(Default)]
struct Fences {
    deleted_chats: HashSet<String>,
    pending_chats: HashMap<String, usize>,
}

/// A chat's queued or running write; reconciliation fences chats that have one.
struct PendingWrite<'a> {
    store: &'a WorkflowEvidenceStore,
    chat: String,
}

impl Drop for PendingWrite<'_> {
    fn drop(&mut self) {
        let mut fences = self.store.fences();
        if let Some(count) = fences.pending_chats.get_mut(&self.chat) {
            *count -= 1;
            if *count == 0 {
                fences.pending_chats.remove(&self.chat);
            }
        }
    }
}

/// `WorkflowEvidenceStore`.
pub struct WorkflowEvidenceStore {
    verification: Arc<PiVerificationStore>,
    data: DataStore<Database>,
    clock: Arc<dyn Clock>,
    fences: Mutex<Fences>,
    /// Writes run one at a time, in the order they were asked for.
    queue: tokio::sync::Mutex<()>,
}

impl WorkflowEvidenceStore {
    /// The store under `root`, observing receipts of `verification`.
    #[must_use]
    pub fn open(verification: Arc<PiVerificationStore>, root: &Path, clock: Arc<dyn Clock>) -> Self {
        let options = DataStoreOptions {
            file_mode: Some(0o600),
            compact: true,
            max_bytes: Some(MAX_STORE_BYTES),
            normalize: Some(Arc::new(|value: &Value| parse_database(value).unwrap_or_default())),
            is_safe: Some(Arc::new(|value: &Value| parse_database(value).is_some())),
            reject_corrupt_write: true,
            reject_unsafe_write: true,
            clock: Arc::clone(&clock),
            ..DataStoreOptions::default()
        };
        Self {
            verification,
            data: DataStore::at(WORKFLOW_EVIDENCE_FILE, Database::default(), root, options),
            clock,
            fences: Mutex::new(Fences::default()),
            queue: tokio::sync::Mutex::new(()),
        }
    }

    fn fences(&self) -> MutexGuard<'_, Fences> {
        self.fences.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> Result<i64, String> {
        let now = self.clock.now_ms();
        if time(now) { Ok(now) } else { Err("Invalid workflow evidence clock.".into()) }
    }

    fn load(&self) -> Result<Database, String> {
        let database = self.data.load().map_err(message)?;
        if self.data.loaded_from_corrupt_file().map_err(message)?
            || self.data.loaded_from_unsafe_file().map_err(message)?
        {
            return Err(UNREADABLE.into());
        }
        Ok(database)
    }

    fn deleted(&self, chat: &str) -> bool {
        self.fences().deleted_chats.contains(chat)
    }

    fn authorize(&self, chat_id: &str, chat: &str, scope: &str, signal: Option<&CancelSignal>) -> Result<(), String> {
        if chat_id.is_empty() || !hash(scope) || self.deleted(chat) || cancelled(signal) {
            return Err(SCOPE_UNAVAILABLE.into());
        }
        Ok(())
    }

    fn pending(&self, chat: String) -> PendingWrite<'_> {
        *self.fences().pending_chats.entry(chat.clone()).or_insert(0) += 1;
        PendingWrite { store: self, chat }
    }

    /// Publish a change, unless the write was cancelled or its chat deleted meanwhile.
    fn publish<R>(
        &self,
        chat: &str,
        signal: Option<&CancelSignal>,
        mutation: impl FnOnce(&mut Database) -> Result<R, &'static str>,
    ) -> Result<R, String> {
        let current = || !cancelled(signal) && !self.deleted(chat);
        self.data.update(|draft| mutation(draft).map_err(StoreError::other), &current, None).map_err(message)
    }

    async fn observe(
        &self,
        chat_id: &str,
        scope: &str,
        check_id: &str,
        read_snapshot: &WorkflowSnapshotReader,
        signal: Option<&CancelSignal>,
    ) -> Result<WorkflowEvidenceCheck, String> {
        let receipt = self.verification.list(chat_id, scope)?.into_iter().find(|row| row.check_id == check_id);
        let Some(receipt) = receipt else {
            return Ok(WorkflowEvidenceCheck {
                check_id: check_id.to_owned(),
                receipt_digest: None,
                run_id: None,
                artifact_id: None,
                snapshot: None,
                observation: WorkflowObservation::Missing,
            });
        };
        let digest = verification_snapshot(&serde_json::to_vec(&receipt).map_err(|error| error.to_string())?);
        let inspected = match read_snapshot(receipt.artifact_id.clone(), signal.cloned()).await {
            Ok(snapshot) if hash(&snapshot) => self.verification.inspect(chat_id, scope, &receipt, &snapshot).ok(),
            _ => None,
        };
        let observation = match inspected {
            None => WorkflowObservation::ObservationFailed,
            Some(seen) if seen.stale => WorkflowObservation::Stale,
            Some(seen) if seen.evidence != EvidenceState::Available => WorkflowObservation::EvidenceMissing,
            Some(_) => WorkflowObservation::Current,
        };
        Ok(WorkflowEvidenceCheck {
            check_id: receipt.check_id,
            receipt_digest: Some(digest),
            run_id: Some(receipt.run_id),
            artifact_id: Some(receipt.artifact_id),
            snapshot: Some(receipt.snapshot),
            observation,
        })
    }

    /// Freeze what the host currently observes for `checkIds`. Repeating the same request returns
    /// the recorded bundle.
    pub fn capture<'a>(
        &'a self,
        chat_id: &'a str,
        scope: &'a str,
        input: &Value,
        read_snapshot: WorkflowSnapshotReader,
        signal: Option<CancelSignal>,
    ) -> BoxFuture<'a, Result<WorkflowEvidenceBundle, String>> {
        let requested = aiden_json::from_value_ref::<WorkflowCaptureInput>(input).ok();
        // Counted before the future is first polled: a queued write is fenced too.
        let pending = self.pending(verification_chat_key(chat_id));
        Box::pin(async move {
            let _turn = self.queue.lock().await;
            let (chat, signal) = (pending.chat.as_str(), signal.as_ref());
            self.authorize(chat_id, chat, scope, signal)?;
            let requested = requested
                .filter(|input| {
                    id(&input.bundle_id)
                        && id(&input.workflow_id)
                        && valid_component(&input.component)
                        && (1..=MAX_CHECKS).contains(&input.check_ids.len())
                        && input.check_ids.iter().all(|check| id(check))
                        && unique(input.check_ids.iter())
                })
                .ok_or("Invalid workflow evidence request.")?;
            if let Some(prior) = bundle(&self.load()?, chat, scope, &requested.bundle_id) {
                let same = prior.workflow_id == requested.workflow_id
                    && prior.component == requested.component
                    && prior.checks.iter().map(|check| &check.check_id).eq(requested.check_ids.iter());
                return if same { Ok(prior.clone()) } else { Err("Workflow bundle identity reused.".into()) };
            }
            let mut checks = Vec::with_capacity(requested.check_ids.len());
            for check_id in &requested.check_ids {
                self.authorize(chat_id, chat, scope, signal)?;
                checks.push(self.observe(chat_id, scope, check_id, &read_snapshot, signal).await?);
            }
            let created_at = self.now()?;
            let value = WorkflowEvidenceBundle {
                version: 1,
                bundle_id: requested.bundle_id,
                workflow_id: requested.workflow_id,
                component: requested.component,
                checks,
                created_at,
                expires_at: created_at + WEEK_MS,
            };
            self.publish(chat, signal, |draft| {
                prune(draft, created_at);
                if draft.bundles.len() >= MAX_BUNDLES {
                    return Err("Workflow evidence is at capacity.");
                }
                draft.bundles.push(Scoped { chat: chat.to_owned(), scope: scope.to_owned(), value: value.clone() });
                Ok(())
            })?;
            Ok(value)
        })
    }

    /// Observe a bundle's checks again. Only checks that still match the frozen receipts can
    /// support a lesson.
    pub async fn inspect(
        &self,
        chat_id: &str,
        scope: &str,
        bundle_id: &str,
        read_snapshot: &WorkflowSnapshotReader,
        signal: Option<&CancelSignal>,
    ) -> Result<WorkflowBundleInspection, String> {
        let chat = verification_chat_key(chat_id);
        self.authorize(chat_id, &chat, scope, signal)?;
        let value = bundle(&self.load()?, &chat, scope, bundle_id).cloned().ok_or(BUNDLE_UNAVAILABLE)?;
        let now = self.now()?;
        let expired = value.expires_at <= now || value.created_at > now;
        let receipts = self.verification.list(chat_id, scope)?;
        let mut checks = Vec::with_capacity(value.checks.len());
        let mut supporting_checks = Vec::new();
        for reference in &value.checks {
            let mut observed = self.observe(chat_id, scope, &reference.check_id, read_snapshot, signal).await?;
            // A receipt recorded after the bundle was frozen cannot upgrade it: new checks need a
            // new bundle.
            if observed.receipt_digest != reference.receipt_digest {
                observed.observation = WorkflowObservation::Missing;
            }
            let supports = receipts.iter().find(|row| row.check_id == reference.check_id).is_some_and(supports_lesson);
            if !expired && observed.observation == WorkflowObservation::Current && supports {
                supporting_checks.push(reference.check_id.clone());
            }
            checks.push(observed);
        }
        self.authorize(chat_id, &chat, scope, signal)?;
        Ok(WorkflowBundleInspection { expired, checks, supporting_checks })
    }

    /// Record a lesson draft. A candidate needs every check of its bundle to be current and passed.
    pub fn propose<'a>(
        &'a self,
        chat_id: &'a str,
        scope: &'a str,
        input: &Value,
        read_snapshot: WorkflowSnapshotReader,
        signal: Option<CancelSignal>,
    ) -> BoxFuture<'a, Result<WorkflowLessonRecord, String>> {
        let requested = aiden_json::from_value_ref::<WorkflowLessonInput>(input).ok();
        let pending = self.pending(verification_chat_key(chat_id));
        Box::pin(async move {
            let _turn = self.queue.lock().await;
            let (chat, signal) = (pending.chat.as_str(), signal.as_ref());
            self.authorize(chat_id, chat, scope, signal)?;
            let requested = requested
                .filter(|input| {
                    [&input.request_id, &input.lesson_id, &input.bundle_id].iter().all(|item| id(item))
                        && input.outcome != WorkflowLessonOutcome::Withdrawn
                        && proposal_fits(input.outcome, input.proposal.as_ref())
                        && input.previous_record_id.as_deref().is_none_or(id)
                        && input.rollback_of_record_id.as_deref().is_none_or(id)
                })
                .ok_or("Invalid workflow lesson proposal.")?;
            let stored = self.load()?;
            if let Some(existing) = request(&stored, chat, scope, &requested.request_id) {
                // A field the caller left out is not compared.
                let matches = |asked: &Option<String>, kept: &Option<String>| asked.is_none() || asked == kept;
                let same = existing.lesson_id == requested.lesson_id
                    && existing.bundle_id == requested.bundle_id
                    && existing.outcome == requested.outcome
                    && existing.proposal == requested.proposal
                    && matches(&requested.previous_record_id, &existing.previous_record_id)
                    && matches(&requested.rollback_of_record_id, &existing.rollback_of_record_id);
                return if same { Ok(existing.clone()) } else { Err(REQUEST_REUSED.into()) };
            }
            let evidence = bundle(&stored, chat, scope, &requested.bundle_id).ok_or(BUNDLE_UNAVAILABLE)?;
            let inspected = self.inspect(chat_id, scope, &requested.bundle_id, &read_snapshot, signal).await?;
            if inspected.expired {
                return Err("Workflow evidence bundle expired.".into());
            }
            if requested.outcome == WorkflowLessonOutcome::Candidate
                && inspected.supporting_checks.len() != evidence.checks.len()
            {
                return Err(
                    "A candidate needs current host-observed artifact or task evidence for every supporting check."
                        .into(),
                );
            }
            let created_at = self.now()?;
            self.publish(chat, signal, |draft| {
                prune(draft, created_at);
                let previous = latest(draft, chat, scope, &requested.lesson_id);
                if previous.map(|record| &record.record_id) != requested.previous_record_id.as_ref()
                    || previous.is_some_and(|record| record.workflow_id != evidence.workflow_id)
                {
                    return Err(LINEAGE_CHANGED);
                }
                let revision = previous.map_or(0, |record| record.revision) + 1;
                if let Some(target) = &requested.rollback_of_record_id
                    && !draft.lessons.iter().any(|row| {
                        row.is(chat, scope)
                            && row.value.lesson_id == requested.lesson_id
                            && &row.value.record_id == target
                    })
                {
                    return Err("Workflow rollback lineage is unavailable.");
                }
                if draft.lessons.len() >= MAX_LESSONS {
                    return Err(LESSONS_FULL);
                }
                let value = WorkflowLessonRecord {
                    version: 1,
                    record_id: RandomIds.uuid(),
                    request_id: requested.request_id,
                    lesson_id: requested.lesson_id,
                    revision,
                    previous_record_id: requested.previous_record_id,
                    rollback_of_record_id: requested.rollback_of_record_id,
                    bundle_id: requested.bundle_id,
                    workflow_id: evidence.workflow_id.clone(),
                    component: evidence.component.clone(),
                    outcome: requested.outcome,
                    proposal: requested.proposal,
                    confidence: confidence(requested.outcome),
                    review: WorkflowReview::Pending,
                    limitations: LIMITATIONS.to_vec(),
                    created_at,
                    expires_at: evidence.expires_at,
                };
                draft.lessons.push(Scoped { chat: chat.to_owned(), scope: scope.to_owned(), value: value.clone() });
                Ok(value)
            })
        })
    }

    /// Withdraw a lesson's newest draft by appending a record; the history stays.
    pub fn withdraw<'a>(
        &'a self,
        chat_id: &'a str,
        scope: &'a str,
        lesson_id: &'a str,
        expected_record_id: &'a str,
        request_id: &'a str,
    ) -> BoxFuture<'a, Result<WorkflowLessonRecord, String>> {
        let pending = self.pending(verification_chat_key(chat_id));
        Box::pin(async move {
            let _turn = self.queue.lock().await;
            let chat = pending.chat.as_str();
            self.authorize(chat_id, chat, scope, None)?;
            if ![lesson_id, expected_record_id, request_id].into_iter().all(id) {
                return Err("Invalid workflow withdrawal.".into());
            }
            self.load()?;
            let created_at = self.now()?;
            self.publish(chat, None, |draft| {
                if let Some(duplicate) = request(draft, chat, scope, request_id) {
                    let same = duplicate.outcome == WorkflowLessonOutcome::Withdrawn
                        && duplicate.lesson_id == lesson_id
                        && duplicate.previous_record_id.as_deref() == Some(expected_record_id);
                    return if same { Ok(duplicate.clone()) } else { Err(REQUEST_REUSED) };
                }
                let previous = latest(draft, chat, scope, lesson_id)
                    .filter(|record| {
                        record.record_id == expected_record_id && record.review != WorkflowReview::Withdrawn
                    })
                    .cloned()
                    .ok_or(LINEAGE_CHANGED)?;
                let value = WorkflowLessonRecord {
                    version: 1,
                    record_id: RandomIds.uuid(),
                    request_id: request_id.to_owned(),
                    lesson_id: lesson_id.to_owned(),
                    revision: previous.revision + 1,
                    previous_record_id: Some(previous.record_id),
                    rollback_of_record_id: None,
                    bundle_id: previous.bundle_id,
                    workflow_id: previous.workflow_id,
                    component: previous.component,
                    outcome: WorkflowLessonOutcome::Withdrawn,
                    proposal: None,
                    confidence: WorkflowConfidence::Unassessed,
                    review: WorkflowReview::Withdrawn,
                    limitations: LIMITATIONS.to_vec(),
                    created_at,
                    expires_at: created_at + WEEK_MS,
                };
                // Added before pruning: the withdrawal keeps its whole preceding chain, even when
                // the original evidence has already expired.
                draft.lessons.push(Scoped { chat: chat.to_owned(), scope: scope.to_owned(), value: value.clone() });
                prune(draft, created_at);
                if draft.lessons.len() > MAX_LESSONS {
                    return Err(LESSONS_FULL);
                }
                Ok(value)
            })
        })
    }

    /// The newest record of every lesson in `(chat_id, scope)`, oldest lesson first.
    pub fn list(&self, chat_id: &str, scope: &str) -> Result<Vec<WorkflowLessonListing>, String> {
        let chat = verification_chat_key(chat_id);
        self.authorize(chat_id, &chat, scope, None)?;
        let database = self.load()?;
        let now = self.now()?;
        let mut seen = HashSet::new();
        Ok(database
            .lessons
            .iter()
            .filter(|row| row.is(&chat, scope) && seen.insert(row.value.lesson_id.as_str()))
            .filter_map(|row| latest(&database, &chat, scope, &row.value.lesson_id))
            .map(|record| WorkflowLessonListing {
                expired: record.expires_at <= now || record.created_at > now,
                record: record.clone(),
            })
            .collect())
    }

    /// Remove a chat's records and refuse any write for it that is still in flight.
    pub fn delete_by_chat(&self, chat_id: &str) -> Result<(), String> {
        let chat = verification_chat_key(chat_id);
        self.fences().deleted_chats.insert(chat.clone());
        self.load()?;
        self.retain_chats(|row| row != chat)
    }

    /// Fence publication for chats at once, before any cleanup that might fail.
    pub fn revoke_chats<I, S>(&self, chat_ids: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut fences = self.fences();
        for chat_id in chat_ids {
            fences.deleted_chats.insert(verification_chat_key(chat_id.as_ref()));
        }
    }

    /// Remove records of chats that no longer exist.
    pub fn reconcile_chats(&self, valid_chat_ids: &HashSet<String>) -> Result<(), String> {
        let valid: HashSet<String> = valid_chat_ids.iter().map(|chat_id| verification_chat_key(chat_id)).collect();
        {
            let mut fences = self.fences();
            let orphans: Vec<String> =
                fences.pending_chats.keys().filter(|chat| !valid.contains(*chat)).cloned().collect();
            fences.deleted_chats.extend(orphans);
        }
        let stored = self.load()?;
        let chats =
            stored.bundles.into_iter().map(|row| row.chat).chain(stored.lessons.into_iter().map(|row| row.chat));
        self.fences().deleted_chats.extend(chats.filter(|chat| !valid.contains(chat)));
        self.retain_chats(|row| valid.contains(row))
    }

    fn retain_chats(&self, keep: impl Fn(&str) -> bool) -> Result<(), String> {
        self.data
            .mutate(|draft| {
                draft.bundles.retain(|row| keep(&row.chat));
                draft.lessons.retain(|row| keep(&row.chat));
                Ok(())
            })
            .map_err(message)
    }
}
