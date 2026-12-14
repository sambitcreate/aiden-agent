//! Immutable batch authorization and one-use ledger (`main/services/form-fill/batch-core.ts`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use aiden_approvals::coordinator::canonical_json;
use aiden_json::{Object, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

use crate::form_fill::planner::FormFillElement;

/// Batch plan schema version.
pub const FORM_FILL_BATCH_VERSION: u32 = 1;
/// Batch plan TTL (120s).
pub const FORM_FILL_BATCH_TTL_MS: u64 = 120_000;

/// Window bound by a form-fill batch (`FormFillBatchWindow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillBatchWindow {
    /// Process id.
    pub pid: u64,
    /// Window id.
    pub window_id: u64,
    /// App name.
    pub app_name: String,
    /// Window title.
    pub title: String,
}

/// Source provenance for one batch action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillActionSource {
    /// Attachment id.
    pub attachment_id: String,
    /// Label text.
    pub label: String,
    /// 1-based line number.
    pub line: usize,
}

/// One approved fill action (`FormFillBatchAction`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillBatchAction {
    /// Position in ordered plan.
    pub order: usize,
    /// Plan-time element index.
    pub element_index: usize,
    /// Optional snapshot-bound token.
    pub element_token: Option<String>,
    /// Element role.
    pub role: String,
    /// Element label.
    pub label: String,
    /// Entity index in source set.
    pub entity_index: usize,
    /// Verbatim source value.
    pub value: String,
    /// Provenance.
    pub source: FormFillActionSource,
}

/// Immutable batch plan (`FormFillBatchPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillBatchPlan {
    /// Always `FORM_FILL_BATCH_VERSION` (1).
    pub version: u32,
    /// Unique plan id.
    pub plan_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Generation id.
    pub generation_id: String,
    /// Renderer document id.
    pub document_id: String,
    /// Source attachment id.
    pub attachment_id: String,
    /// SHA-256 of source document text.
    pub attachment_hash: String,
    /// Source attachment display name.
    pub attachment_name: String,
    /// Bound window.
    pub window: FormFillBatchWindow,
    /// Controller revision at plan time.
    pub controller_epoch: u64,
    /// Optional descriptive structure hash.
    pub structure_hash: Option<String>,
    /// Ordered actions.
    pub actions: Vec<FormFillBatchAction>,
    /// Orders deselected by the user on the review card.
    pub excluded_orders: Option<Vec<usize>>,
    /// Maximum actions.
    pub max_actions: usize,
    /// Always `false` in v1 (never submits).
    pub submit: bool,
    /// Expiration timestamp in ms.
    pub expires_at: u64,
}

impl FormFillBatchPlan {
    fn to_canonical_value(&self) -> Value {
        let mut win = Object::new();
        win.insert("pid", Value::from(self.window.pid as f64));
        win.insert("windowId", Value::from(self.window.window_id as f64));
        win.insert("appName", Value::from(self.window.app_name.as_str()));
        win.insert("title", Value::from(self.window.title.as_str()));

        let actions: Vec<Value> = self
            .actions
            .iter()
            .map(|a| {
                let mut src = Object::new();
                src.insert("attachmentId", Value::from(a.source.attachment_id.as_str()));
                src.insert("label", Value::from(a.source.label.as_str()));
                src.insert("line", Value::from(a.source.line as f64));
                let mut obj = Object::new();
                obj.insert("order", Value::from(a.order as f64));
                obj.insert("elementIndex", Value::from(a.element_index as f64));
                if let Some(tok) = &a.element_token {
                    obj.insert("elementToken", Value::from(tok.as_str()));
                }
                obj.insert("role", Value::from(a.role.as_str()));
                obj.insert("label", Value::from(a.label.as_str()));
                obj.insert("action", Value::from("fill"));
                obj.insert("entityIndex", Value::from(a.entity_index as f64));
                obj.insert("value", Value::from(a.value.as_str()));
                obj.insert("source", Value::Object(src));
                Value::Object(obj)
            })
            .collect();

        let mut obj = Object::new();
        obj.insert("version", Value::from(self.version as f64));
        obj.insert("planId", Value::from(self.plan_id.as_str()));
        obj.insert("chatId", Value::from(self.chat_id.as_str()));
        obj.insert("generationId", Value::from(self.generation_id.as_str()));
        obj.insert("documentId", Value::from(self.document_id.as_str()));
        obj.insert("attachmentId", Value::from(self.attachment_id.as_str()));
        obj.insert("attachmentHash", Value::from(self.attachment_hash.as_str()));
        obj.insert("attachmentName", Value::from(self.attachment_name.as_str()));
        obj.insert("window", Value::Object(win));
        obj.insert("controllerEpoch", Value::from(self.controller_epoch as f64));
        if let Some(sh) = &self.structure_hash {
            obj.insert("structureHash", Value::from(sh.as_str()));
        }
        obj.insert("actions", Value::Array(actions));
        if let Some(excl) = &self.excluded_orders {
            obj.insert("excludedOrders", Value::Array(excl.iter().map(|&o| Value::from(o as f64)).collect()));
        }
        obj.insert("maxActions", Value::from(self.max_actions as f64));
        obj.insert("submit", Value::Bool(self.submit));
        obj.insert("expiresAt", Value::from(self.expires_at as f64));
        Value::Object(obj)
    }
}

/// SHA-256 hex digest of the canonicalized batch plan (`formFillPlanDigest`).
#[must_use]
pub fn form_fill_plan_digest(plan: &FormFillBatchPlan) -> String {
    let canonical = canonical_json(&plan.to_canonical_value()).unwrap_or_default();
    let digest = Sha256::digest(canonical.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Generates a unique plan id (`ffp-...`).
#[must_use]
pub fn new_form_fill_plan_id() -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("ffp-{}", &hex[..24])
}

/// Ledger entry status (`FormFillBatchStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFillBatchStatus {
    /// Plan minted, awaiting approval.
    Pending,
    /// Approval granted, one-use token issued.
    Authorized,
    /// Token consumed.
    Consumed,
    /// Revoked.
    Revoked,
    /// Expired.
    Expired,
}

impl FormFillBatchStatus {
    /// Wire string representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Authorized => "authorized",
            Self::Consumed => "consumed",
            Self::Revoked => "revoked",
            Self::Expired => "expired",
        }
    }
}

/// Batch error codes (`FormFillBatchError["code"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFillBatchErrorCode {
    /// Unknown plan id.
    PlanUnknown,
    /// Digest or deselection mismatch.
    PlanMismatch,
    /// Plan TTL elapsed.
    PlanExpired,
    /// Plan was revoked.
    PlanRevoked,
    /// Token/plan already consumed.
    PlanConsumed,
    /// Missing/invalid authority token.
    NotAuthorized,
}

impl FormFillBatchErrorCode {
    /// Wire string representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PlanUnknown => "plan_unknown",
            Self::PlanMismatch => "plan_mismatch",
            Self::PlanExpired => "plan_expired",
            Self::PlanRevoked => "plan_revoked",
            Self::PlanConsumed => "plan_consumed",
            Self::NotAuthorized => "not_authorized",
        }
    }
}

/// Error returned by [`FormFillBatchLedger`].
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{message}")]
pub struct FormFillBatchError {
    /// Machine-readable code.
    pub code: FormFillBatchErrorCode,
    /// Human-readable message.
    pub message: String,
}

impl FormFillBatchError {
    /// Constructs a batch error.
    #[must_use]
    pub fn new(code: FormFillBatchErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

struct LedgerEntry {
    plan: FormFillBatchPlan,
    digest: String,
    status: FormFillBatchStatus,
    _token: Option<String>,
    _consumed_at: Option<u64>,
}

struct LedgerInner {
    entries: BTreeMap<String, LedgerEntry>,
    token_index: BTreeMap<String, String>,
}

/// Main-owned one-use authority ledger (`FormFillBatchLedger`).
pub struct FormFillBatchLedger {
    inner: Mutex<LedgerInner>,
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl FormFillBatchLedger {
    /// Creates a new ledger using clock closure `now_ms`.
    #[must_use]
    pub fn new(now_ms: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        Self { inner: Mutex::new(LedgerInner { entries: BTreeMap::new(), token_index: BTreeMap::new() }), now: now_ms }
    }

    /// Records a pending plan and returns its canonical SHA-256 digest.
    pub fn mint(&self, plan: FormFillBatchPlan) -> String {
        let digest = form_fill_plan_digest(&plan);
        let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.entries.insert(
            plan.plan_id.clone(),
            LedgerEntry {
                plan,
                digest: digest.clone(),
                status: FormFillBatchStatus::Pending,
                _token: None,
                _consumed_at: None,
            },
        );
        digest
    }

    /// Returns the current status of `plan_id`, transitioning expired pending/authorized entries.
    pub fn status_of(&self, plan_id: &str) -> Option<FormFillBatchStatus> {
        let now = (self.now)();
        let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = inner.entries.get_mut(plan_id)?;
        if matches!(entry.status, FormFillBatchStatus::Pending | FormFillBatchStatus::Authorized)
            && entry.plan.expires_at <= now
        {
            entry.status = FormFillBatchStatus::Expired;
        }
        Some(entry.status)
    }

    /// Returns the stored digest of `plan_id`.
    pub fn digest_of(&self, plan_id: &str) -> Option<String> {
        let inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.entries.get(plan_id).map(|e| e.digest.clone())
    }

    /// Converts an approved plan into a one-use authority token.
    pub fn authorize(
        &self,
        plan_id: &str,
        expected_digest: &str,
        excluded_orders: &[usize],
    ) -> Result<(String, FormFillBatchPlan), FormFillBatchError> {
        let now = (self.now)();
        let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = inner.entries.get_mut(plan_id) else {
            return Err(FormFillBatchError::new(FormFillBatchErrorCode::PlanUnknown, "The form-fill plan is unknown."));
        };
        if entry.digest != expected_digest {
            return Err(FormFillBatchError::new(
                FormFillBatchErrorCode::PlanMismatch,
                "The form-fill plan changed after review. It was not approved.",
            ));
        }
        if entry.status == FormFillBatchStatus::Expired || entry.plan.expires_at <= now {
            entry.status = FormFillBatchStatus::Expired;
            return Err(FormFillBatchError::new(FormFillBatchErrorCode::PlanExpired, "The form-fill plan expired."));
        }
        if entry.status == FormFillBatchStatus::Revoked {
            return Err(FormFillBatchError::new(
                FormFillBatchErrorCode::PlanRevoked,
                "The form-fill plan was revoked.",
            ));
        }
        if entry.status != FormFillBatchStatus::Pending {
            return Err(FormFillBatchError::new(
                FormFillBatchErrorCode::PlanConsumed,
                "The form-fill plan was already used.",
            ));
        }
        let excluded: Vec<usize> = excluded_orders.iter().copied().collect::<BTreeSet<_>>().into_iter().collect();
        if !excluded.is_empty() {
            let valid: BTreeSet<usize> = entry.plan.actions.iter().map(|a| a.order).collect();
            if excluded.iter().any(|o| !valid.contains(o)) {
                return Err(FormFillBatchError::new(
                    FormFillBatchErrorCode::PlanMismatch,
                    "A deselected row is not part of the reviewed plan.",
                ));
            }
            entry.plan.excluded_orders = Some(excluded);
            entry.digest = form_fill_plan_digest(&entry.plan);
        }
        let token = format!("ffb-{}", Uuid::new_v4().simple());
        entry.status = FormFillBatchStatus::Authorized;
        entry._token = Some(token.clone());
        let plan_out = entry.plan.clone();
        inner.token_index.insert(token.clone(), plan_id.to_owned());
        Ok((token, plan_out))
    }

    /// Consumes a one-use authority token.
    pub fn consume(&self, token: &str, plan: &FormFillBatchPlan) -> Result<FormFillBatchPlan, FormFillBatchError> {
        let now = (self.now)();
        let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(plan_id) = inner.token_index.get(token).cloned() else {
            return Err(FormFillBatchError::new(
                FormFillBatchErrorCode::NotAuthorized,
                "The form-fill batch was not authorized.",
            ));
        };
        let Some(entry) = inner.entries.get_mut(&plan_id) else {
            return Err(FormFillBatchError::new(FormFillBatchErrorCode::PlanUnknown, "The form-fill plan is unknown."));
        };
        if entry.plan.plan_id != plan.plan_id {
            return Err(FormFillBatchError::new(FormFillBatchErrorCode::PlanUnknown, "The form-fill plan is unknown."));
        }
        if form_fill_plan_digest(plan) != entry.digest {
            return Err(FormFillBatchError::new(
                FormFillBatchErrorCode::PlanMismatch,
                "The form-fill plan changed after approval.",
            ));
        }
        if entry.status == FormFillBatchStatus::Authorized && entry.plan.expires_at <= now {
            entry.status = FormFillBatchStatus::Expired;
        }
        if entry.status != FormFillBatchStatus::Authorized {
            let code = match entry.status {
                FormFillBatchStatus::Consumed => FormFillBatchErrorCode::PlanConsumed,
                FormFillBatchStatus::Revoked => FormFillBatchErrorCode::PlanRevoked,
                FormFillBatchStatus::Expired => FormFillBatchErrorCode::PlanExpired,
                FormFillBatchStatus::Pending | FormFillBatchStatus::Authorized => FormFillBatchErrorCode::NotAuthorized,
            };
            return Err(FormFillBatchError::new(code, format!("The form-fill plan is {}.", entry.status.as_str())));
        }
        entry.status = FormFillBatchStatus::Consumed;
        entry._consumed_at = Some(now);
        Ok(entry.plan.clone())
    }

    /// Revokes one plan if not yet consumed.
    pub fn revoke(&self, plan_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = inner.entries.get_mut(plan_id)
            && entry.status != FormFillBatchStatus::Consumed
        {
            entry.status = FormFillBatchStatus::Revoked;
        }
    }

    /// Revokes every unconsumed plan belonging to `generation_id`.
    pub fn revoke_generation(&self, generation_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in inner.entries.values_mut() {
            if entry.plan.generation_id == generation_id && entry.status != FormFillBatchStatus::Consumed {
                entry.status = FormFillBatchStatus::Revoked;
            }
        }
    }

    /// Revokes every unconsumed plan.
    pub fn revoke_all(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in inner.entries.values_mut() {
            if entry.status != FormFillBatchStatus::Consumed {
                entry.status = FormFillBatchStatus::Revoked;
            }
        }
    }
}

/// Descriptive snapshot structure hash excluding mutable values and capture-scoped tokens
/// (`formFillStructureHash`).
#[must_use]
pub fn form_fill_structure_hash(elements: &[FormFillElement]) -> String {
    let items: Vec<Value> = elements
        .iter()
        .map(|el| {
            let mut obj = Object::new();
            obj.insert("index", Value::from(el.index as f64));
            if let Some(role) = &el.role {
                obj.insert("role", Value::from(role.as_str()));
            }
            if let Some(label) = &el.label {
                obj.insert("label", Value::from(label.as_str()));
            }
            if let Some(frame) = el.frame {
                let mut f = Object::new();
                f.insert("x", Value::from(frame.x));
                f.insert("y", Value::from(frame.y));
                f.insert("width", Value::from(frame.width));
                f.insert("height", Value::from(frame.height));
                obj.insert("frame", Value::Object(f));
            }
            if let Some(d) = el.depth {
                obj.insert("depth", Value::from(d as f64));
            }
            if let Some(p) = el.parent_index {
                obj.insert("parentIndex", Value::from(p as f64));
            }
            Value::Object(obj)
        })
        .collect();
    let canonical = canonical_json(&Value::Array(items)).unwrap_or_default();
    let digest = Sha256::digest(canonical.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Row execution outcome (`FormFillRowResultStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFillRowResultStatus {
    /// Filled successfully.
    Filled,
    /// Already held the approved value.
    AlreadySatisfied,
    /// Deselected / untouched.
    Untouched,
    /// Skipped for review.
    NeedsReview,
    /// Write failed.
    Failed,
    /// Not attempted after an earlier stop.
    NotAttempted,
}

/// One row result (`FormFillRowResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillRowResult {
    /// Plan order.
    pub order: usize,
    /// Element index.
    pub element_index: usize,
    /// Field label.
    pub label: String,
    /// Outcome status.
    pub status: FormFillRowResultStatus,
    /// Safe display detail (never contains values).
    pub detail: Option<String>,
}

/// Batch execution summary (`FormFillBatchResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillBatchResult {
    /// Executed plan id.
    pub plan_id: String,
    /// Per-row outcomes.
    pub rows: Vec<FormFillRowResult>,
    /// Count of filled fields.
    pub filled: usize,
    /// Count of already-satisfied fields.
    pub already_satisfied: usize,
    /// Count of untouched fields.
    pub untouched: usize,
    /// Count of fields needing review.
    pub needs_review: usize,
    /// Count of failed fields.
    pub failed: usize,
    /// Count of not-attempted fields.
    pub not_attempted: usize,
    /// Whether execution stopped early.
    pub stopped_early: bool,
    /// Optional stop reason (no values).
    pub stop_reason: Option<String>,
}
