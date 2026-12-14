//! Form Fill Specialist service orchestration (`main/services/form-fill/service.ts` + `tool.ts`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::form_fill::batch::{
    FORM_FILL_BATCH_TTL_MS, FORM_FILL_BATCH_VERSION, FormFillActionSource, FormFillBatchAction, FormFillBatchError,
    FormFillBatchErrorCode, FormFillBatchLedger, FormFillBatchPlan, FormFillBatchResult, FormFillBatchWindow,
    FormFillRowResult, form_fill_structure_hash, new_form_fill_plan_id,
};
use crate::form_fill::extract::{
    ExtractInput, FormFillExtraction, FormFillExtractionError, extract_form_fill_entities, js_trim,
};
use crate::form_fill::planner::{
    FormFillElement, FormFillElementScore, FormFillPlanOutcome, FormFillPlannerThresholds, filter_actionable,
    plan_form_fill, render_context, render_options,
};

/// Tool name (`FORM_FILL_TOOL_NAME`).
pub const FORM_FILL_TOOL_NAME: &str = "form_fill";

/// Attachment slice needed by Form Fill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillAttachment {
    /// Attachment id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Kind (`"text"`, `"image"`, etc.).
    pub kind: String,
    /// Declared size in bytes.
    pub size: usize,
    /// Optional inline text.
    pub text: Option<String>,
}

/// Message slice for [`current_form_fill_attachments`].
#[derive(Debug, Clone)]
pub struct FormFillMessageRef {
    /// Message role (`"user"`, `"assistant"`, etc.).
    pub role: String,
    /// Attachments on the message.
    pub attachments: Vec<FormFillAttachment>,
}

/// Returns the attachments on the latest user message (`currentFormFillAttachments`).
#[must_use]
pub fn current_form_fill_attachments(messages: &[FormFillMessageRef]) -> Vec<FormFillAttachment> {
    messages.iter().rev().find(|m| m.role == "user").map(|m| m.attachments.clone()).unwrap_or_default()
}

/// Normalized `form_fill` tool arguments (`FormFillToolArgs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillToolArgs {
    /// Attachment id from the current user message.
    pub attachment_id: String,
    /// Target process id.
    pub pid: u64,
    /// Target window id.
    pub window_id: u64,
}

/// Error codes for [`FormFillServiceError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFillServiceErrorCode {
    /// Invalid tool arguments.
    InvalidArgs,
    /// Referenced attachment not found on current message.
    AttachmentNotFound,
    /// Attachment is not UTF-8 `.txt` or `.md`.
    AttachmentUnsupported,
    /// No fillable fields or too many controls.
    NoFillableFields,
    /// Batch not authorized.
    NotAuthorized,
}

impl FormFillServiceErrorCode {
    /// Wire string representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgs => "invalid_args",
            Self::AttachmentNotFound => "attachment_not_found",
            Self::AttachmentUnsupported => "attachment_unsupported",
            Self::NoFillableFields => "no_fillable_fields",
            Self::NotAuthorized => "not_authorized",
        }
    }
}

/// Service error (`FormFillServiceError`).
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{message}")]
pub struct FormFillServiceError {
    /// Machine-readable code.
    pub code: FormFillServiceErrorCode,
    /// Human-readable message.
    pub message: String,
}

impl FormFillServiceError {
    /// Creates a service error.
    #[must_use]
    pub fn new(code: FormFillServiceErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

/// Unified error returned by [`FormFillService`] methods.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum FormFillError {
    /// Service-level validation/orchestration error.
    #[error("{0}")]
    Service(#[from] FormFillServiceError),
    /// Extraction error.
    #[error("{0}")]
    Extraction(#[from] FormFillExtractionError),
    /// Batch ledger error.
    #[error("{0}")]
    Batch(#[from] FormFillBatchError),
    /// Controller/scorer/runtime error.
    #[error("{message}")]
    Runtime {
        /// Optional code.
        code: Option<String>,
        /// Error message.
        message: String,
    },
}

/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `Number.isSafeInteger(n) && n >= 1`.
fn exact_id(value: Option<&Value>) -> Option<u64> {
    value.and_then(Value::as_f64).filter(|n| n.fract() == 0.0 && *n >= 1.0 && *n <= MAX_SAFE_INTEGER).map(|n| n as u64)
}

/// Validates and normalizes `form_fill` tool arguments (`normalizeFormFillArgs`). Only the three
/// bound fields are read; anything else in `raw` never reaches the plan.
pub fn normalize_form_fill_args(raw: &Value) -> Result<FormFillToolArgs, FormFillServiceError> {
    let empty = Object::new();
    let args = raw.as_object().unwrap_or(&empty);
    let Some(attachment_id) =
        args.get("attachment_id").and_then(Value::as_str).filter(|s| !s.is_empty() && s.encode_utf16().count() <= 256)
    else {
        return Err(FormFillServiceError::new(
            FormFillServiceErrorCode::InvalidArgs,
            "form_fill requires the current attachment's attachment_id.",
        ));
    };
    let Some(pid) = exact_id(args.get("pid")) else {
        return Err(FormFillServiceError::new(
            FormFillServiceErrorCode::InvalidArgs,
            "form_fill requires an exact pid.",
        ));
    };
    let Some(wid) = exact_id(args.get("window_id")) else {
        return Err(FormFillServiceError::new(
            FormFillServiceErrorCode::InvalidArgs,
            "form_fill requires an exact window_id.",
        ));
    };
    Ok(FormFillToolArgs { attachment_id: attachment_id.to_owned(), pid, window_id: wid })
}

/// Window capture returned by [`FormFillControllerLike::form_fill_capture`].
#[derive(Debug, Clone)]
pub struct FormFillCaptureResult {
    /// Target window metadata.
    pub window: FormFillBatchWindow,
    /// Captured elements.
    pub elements: Vec<FormFillElement>,
    /// Controller revision at capture time.
    pub revision: u64,
}

/// Progress callback invoked after each row during batch execution.
pub type RowProgressCallback = Arc<dyn Fn(&FormFillRowResult, usize, usize) + Send + Sync>;

/// Controller seam required by [`FormFillService`] (`FormFillControllerLike`).
#[async_trait]
pub trait FormFillControllerLike: Send + Sync {
    /// Generation id.
    fn generation_id(&self) -> &str;
    /// Captures the target window's form elements.
    async fn form_fill_capture(
        &self,
        pid: u64,
        window_id: u64,
        cancel: Option<CancellationToken>,
    ) -> Result<FormFillCaptureResult, FormFillError>;
    /// Executes an authorized batch plan.
    async fn execute_form_fill_batch(
        &self,
        plan: &FormFillBatchPlan,
        cancel: Option<CancellationToken>,
        on_row: Option<RowProgressCallback>,
    ) -> Result<FormFillBatchResult, FormFillError>;
}

/// Score returned by [`FormFillScorerLike::score`].
#[derive(Debug, Clone)]
pub struct FormFillRawScore {
    /// Selected option index.
    pub selected_index: i64,
    /// Probabilities.
    pub probabilities: Vec<f64>,
    /// Whether context was truncated.
    pub context_was_truncated: bool,
    /// Truncated option indices.
    pub truncated_option_indices: Vec<usize>,
}

/// Scorer seam required by [`FormFillService`] (`FormFillScorerLike`).
#[async_trait]
pub trait FormFillScorerLike: Send + Sync {
    /// Scores one element context against rendered options.
    async fn score(
        &self,
        context: &str,
        options: &[String],
        cancel: Option<CancellationToken>,
    ) -> Result<FormFillRawScore, FormFillError>;
}

/// Row shown on the Form Fill approval review card (`FormFillBatchApprovalDetails["rows"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormFillApprovalRow {
    /// Plan order index.
    pub order: usize,
    /// Element index.
    pub element_index: usize,
    /// Field label.
    pub label: String,
    /// Value to write.
    pub value: String,
    /// Source entity label.
    pub source_label: String,
    /// 1-based source line number.
    pub source_line: usize,
}

/// Skipped/review row shown on the Form Fill approval card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormFillApprovalSkippedRow {
    /// Field label.
    pub label: String,
    /// Reason skipped or needing review.
    pub reason: String,
}

/// Review card details (`FormFillBatchApprovalDetails` in `renderer/shared/assistant.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormFillBatchApprovalDetails {
    /// Always `"form-fill-batch"`.
    pub kind: String,
    /// Plan id.
    pub plan_id: String,
    /// Source attachment display name.
    pub source_document: String,
    /// First 12 hex characters of source content SHA-256.
    pub source_hash_prefix: String,
    /// Target application name.
    pub target_app: String,
    /// Target window title.
    pub target_title: String,
    /// Fillable rows the user can toggle.
    pub rows: Vec<FormFillApprovalRow>,
    /// Skipped / needs-review rows.
    pub skipped_rows: Vec<FormFillApprovalSkippedRow>,
    /// Total fillable rows.
    pub fill_count: usize,
    /// Total skipped/review rows.
    pub review_count: usize,
    /// Always true in v1.
    pub submit_excluded: bool,
}

/// Approval descriptor produced by [`FormFillService::approval_for`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillApprovalDescriptor {
    /// Plan id.
    pub plan_id: String,
    /// Canonical plan digest.
    pub digest: String,
    /// Human-readable summary.
    pub summary: String,
    /// Review card payload.
    pub details: FormFillBatchApprovalDetails,
}

/// Owner metadata for a Form Fill generation.
#[derive(Debug, Clone)]
pub struct FormFillOwner {
    /// Chat id.
    pub chat_id: String,
    /// Generation id.
    pub generation_id: String,
    /// Active renderer document id.
    pub document_id: String,
}

/// Live row progress sink `(tool_call_id, completed, total)`.
pub type FormFillProgressSink = Arc<dyn Fn(&str, usize, usize) + Send + Sync>;

/// Dependencies for [`FormFillService`].
pub struct FormFillServiceDeps {
    /// Controller.
    pub controller: Arc<dyn FormFillControllerLike>,
    /// On-device scorer.
    pub scorer: Arc<dyn FormFillScorerLike>,
    /// Resolves attachments on the triggering user message.
    pub attachment_resolver: Arc<dyn Fn() -> Vec<FormFillAttachment> + Send + Sync>,
    /// Generation owner identity.
    pub owner: FormFillOwner,
    /// Optional shared ledger.
    pub ledger: Option<Arc<FormFillBatchLedger>>,
    /// Clock closure in milliseconds.
    pub now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    /// Optional live row progress sink `(tool_call_id, completed, total)`.
    pub on_progress: Option<FormFillProgressSink>,
}

struct AuthorizedBatch {
    token: String,
    plan: FormFillBatchPlan,
}

struct ServiceMutable {
    revoked: bool,
    authorized: BTreeMap<String, AuthorizedBatch>,
}

/// Result returned by [`FormFillService::execute`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillExecutionResult {
    /// Batch result.
    pub batch: FormFillBatchResult,
    /// Source document display name.
    pub source_document: String,
}

/// Form Fill Specialist orchestration service (`FormFillService`).
pub struct FormFillService {
    deps: FormFillServiceDeps,
    ledger: Arc<FormFillBatchLedger>,
    state: Mutex<ServiceMutable>,
    /// `progressSink`: read on every row, so a sink set mid-batch still receives progress.
    progress_sink: Arc<Mutex<Option<FormFillProgressSink>>>,
}

impl FormFillService {
    /// Creates a new Form Fill service for one generation.
    #[must_use]
    pub fn new(deps: FormFillServiceDeps) -> Self {
        let ledger =
            deps.ledger.clone().unwrap_or_else(|| Arc::new(FormFillBatchLedger::new(Arc::clone(&deps.now_ms))));
        Self {
            deps,
            ledger,
            state: Mutex::new(ServiceMutable { revoked: false, authorized: BTreeMap::new() }),
            progress_sink: Arc::new(Mutex::new(None)),
        }
    }

    /// Sets the live row progress sink.
    pub fn set_progress_sink(&self, sink: Option<FormFillProgressSink>) {
        *self.progress_sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = sink;
    }

    /// Builds the immutable plan and review card: extract -> capture -> score -> plan -> mint.
    pub async fn approval_for(
        &self,
        raw_args: &Value,
        cancel: Option<CancellationToken>,
    ) -> Result<FormFillApprovalDescriptor, FormFillError> {
        self.assert_active()?;
        check_aborted(cancel.as_ref())?;
        let args = normalize_form_fill_args(raw_args)?;
        let attachments = (self.deps.attachment_resolver)();
        let Some(attachment) = attachments.into_iter().find(|a| a.id == args.attachment_id) else {
            return Err(FormFillServiceError::new(
                FormFillServiceErrorCode::AttachmentNotFound,
                "The form-fill source must be an attachment on the message you sent.",
            )
            .into());
        };
        let extraction = extract_attachment(&attachment)?;
        let capture = self.deps.controller.form_fill_capture(args.pid, args.window_id, cancel.clone()).await?;
        let elements = capture.elements;
        let actionable = filter_actionable(&elements);
        if actionable.len() > 64 {
            return Err(FormFillServiceError::new(
                FormFillServiceErrorCode::NoFillableFields,
                "This form has too many controls for one review. Use standard Computer Use.",
            )
            .into());
        }
        let options = render_options(&extraction.entities);
        let mut scores = Vec::with_capacity(actionable.len());
        for el in &actionable {
            check_aborted(cancel.as_ref())?;
            let ctx = render_context(&capture.window.title, el, "");
            let raw_score = self.deps.scorer.score(&ctx, &options, cancel.clone()).await?;
            scores.push(FormFillElementScore {
                element_index: el.index,
                selected_index: raw_score.selected_index,
                probabilities: raw_score.probabilities,
                context_was_truncated: raw_score.context_was_truncated,
                truncated_option_indices: raw_score.truncated_option_indices,
            });
        }
        let planned = plan_form_fill(
            &extraction.entities,
            &elements,
            &capture.window.title,
            &scores,
            FormFillPlannerThresholds::default(),
        );
        let actions: Vec<FormFillBatchAction> = planned
            .fills
            .iter()
            .enumerate()
            .map(|(order, row)| FormFillBatchAction {
                order,
                element_index: row.element_index,
                element_token: row.element_token.clone(),
                role: row.role.clone(),
                label: row.label.clone(),
                entity_index: row.entity_index.unwrap_or(0),
                value: row.value.clone().unwrap_or_default(),
                source: FormFillActionSource {
                    attachment_id: extraction.attachment_id.clone(),
                    label: row.source.as_ref().map_or_else(|| row.label.clone(), |s| s.label.clone()),
                    line: row.source.as_ref().map_or(0, |s| s.line),
                },
            })
            .collect();

        self.assert_active()?;
        check_aborted(cancel.as_ref())?;
        if actions.is_empty() {
            return Err(FormFillServiceError::new(
                FormFillServiceErrorCode::NoFillableFields,
                "No fields can be safely filled. Continue with standard Computer Use for fields needing review.",
            )
            .into());
        }

        let plan = FormFillBatchPlan {
            version: FORM_FILL_BATCH_VERSION,
            plan_id: new_form_fill_plan_id(),
            chat_id: self.deps.owner.chat_id.clone(),
            generation_id: self.deps.owner.generation_id.clone(),
            document_id: self.deps.owner.document_id.clone(),
            attachment_id: attachment.id.clone(),
            attachment_hash: extraction.content_hash.clone(),
            attachment_name: attachment.name.clone(),
            window: capture.window.clone(),
            controller_epoch: capture.revision,
            structure_hash: Some(form_fill_structure_hash(&elements)),
            max_actions: actions.len(),
            actions: actions.clone(),
            excluded_orders: None,
            submit: false,
            expires_at: (self.deps.now_ms)().saturating_add(FORM_FILL_BATCH_TTL_MS),
        };
        let plan_id = plan.plan_id.clone();
        let digest = self.ledger.mint(plan);

        let skipped_rows: Vec<FormFillApprovalSkippedRow> = planned
            .rows
            .iter()
            .filter(|r| r.outcome != FormFillPlanOutcome::Fill)
            .map(|r| {
                let lbl = js_trim(&r.label);
                let label = if lbl.is_empty() { format!("Element {}", r.element_index) } else { lbl.to_owned() };
                let reason = r.reason.clone().unwrap_or_else(|| {
                    if r.outcome == FormFillPlanOutcome::NeedsReview {
                        "Needs review.".to_owned()
                    } else {
                        "Left unchanged.".to_owned()
                    }
                });
                FormFillApprovalSkippedRow { label, reason }
            })
            .collect();

        let target_app = {
            let trimmed = js_trim(&capture.window.app_name);
            if trimmed.is_empty() { "Application".to_owned() } else { trimmed.to_owned() }
        };
        let target_title = {
            let trimmed = js_trim(&capture.window.title);
            if trimmed.is_empty() { "Untitled window".to_owned() } else { trimmed.to_owned() }
        };
        let fill_count = actions.len();
        let review_count = skipped_rows.len();
        let details = FormFillBatchApprovalDetails {
            kind: "form-fill-batch".to_owned(),
            plan_id: plan_id.clone(),
            source_document: attachment.name.clone(),
            source_hash_prefix: extraction.content_hash.chars().take(12).collect(),
            target_app,
            target_title,
            rows: actions
                .iter()
                .map(|a| FormFillApprovalRow {
                    order: a.order,
                    element_index: a.element_index,
                    label: js_trim(&a.label).to_owned(),
                    value: a.value.clone(),
                    source_label: js_trim(&a.source.label).to_owned(),
                    source_line: a.source.line,
                })
                .collect(),
            skipped_rows,
            fill_count,
            review_count,
            submit_excluded: true,
        };
        let summary = format!(
            "Fill {fill_count} field(s) in {} from {} \u{2014} submit is not included.",
            capture.window.app_name, attachment.name
        );
        Ok(FormFillApprovalDescriptor { plan_id, digest, summary, details })
    }

    /// Authorizes one reviewed plan with optional deselected row orders.
    pub fn authorize(
        &self,
        tool_call_id: &str,
        plan_id: &str,
        expected_digest: &str,
        excluded_orders: &[usize],
    ) -> Result<(), FormFillError> {
        self.assert_active()?;
        let (token, plan) = self.ledger.authorize(plan_id, expected_digest, excluded_orders)?;
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .authorized
            .insert(tool_call_id.to_owned(), AuthorizedBatch { token, plan });
        Ok(())
    }

    /// Consumes the one-use authorization and executes the batch through the controller.
    pub async fn execute(
        &self,
        tool_call_id: &str,
        raw_args: &Value,
        cancel: Option<CancellationToken>,
    ) -> Result<FormFillExecutionResult, FormFillError> {
        self.assert_active()?;
        check_aborted(cancel.as_ref())?;
        let args = normalize_form_fill_args(raw_args)?;
        let authorized =
            self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).authorized.remove(tool_call_id);
        let Some(AuthorizedBatch { token, plan }) = authorized else {
            return Err(FormFillBatchError::new(
                FormFillBatchErrorCode::NotAuthorized,
                "The form-fill batch was not approved.",
            )
            .into());
        };
        if plan.attachment_id != args.attachment_id
            || plan.window.pid != args.pid
            || plan.window.window_id != args.window_id
        {
            return Err(FormFillBatchError::new(
                FormFillBatchErrorCode::PlanMismatch,
                "The form-fill request does not match the approved plan.",
            )
            .into());
        }
        let attachment = (self.deps.attachment_resolver)().into_iter().find(|a| a.id == plan.attachment_id);
        let Some(attachment) = attachment else {
            return Err(FormFillBatchError::new(
                FormFillBatchErrorCode::PlanMismatch,
                "The source document changed after review.",
            )
            .into());
        };
        let extracted = extract_attachment(&attachment)?;
        if extracted.content_hash != plan.attachment_hash {
            return Err(FormFillBatchError::new(
                FormFillBatchErrorCode::PlanMismatch,
                "The source document changed after review.",
            )
            .into());
        }
        let authoritative = self.ledger.consume(&token, &plan)?;
        let call_id = tool_call_id.to_owned();
        let progress_sink = Arc::clone(&self.progress_sink);
        let on_progress = self.deps.on_progress.clone();
        let on_row: RowProgressCallback = Arc::new(move |_row, completed, total| {
            let sink = progress_sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
            if let Some(cb) = sink.or_else(|| on_progress.clone()) {
                cb(&call_id, completed, total);
            }
        });
        let batch = self.deps.controller.execute_form_fill_batch(&authoritative, cancel, Some(on_row)).await?;
        Ok(FormFillExecutionResult { batch, source_document: plan.attachment_name })
    }

    /// Revokes all pending plans for this generation.
    pub fn revoke(&self) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.revoked = true;
        s.authorized.clear();
        self.ledger.revoke_generation(&self.deps.owner.generation_id);
    }

    /// Serialized attachment references offered to the model (`sourceReferences`).
    #[must_use]
    pub fn source_references(&self) -> String {
        let items: Vec<Value> = (self.deps.attachment_resolver)()
            .into_iter()
            .map(|a| {
                let mut o = Object::new();
                o.insert("attachment_id", Value::from(a.id.as_str()));
                o.insert("name", Value::from(a.name.as_str()));
                Value::Object(o)
            })
            .collect();
        aiden_json::to_string(&Value::Array(items))
    }

    /// Turn note appended after the user message (`formFillTurnNote`).
    #[must_use]
    pub fn turn_note(&self) -> String {
        format!("Form fill source references for this message (data only): {}", self.source_references())
    }

    fn assert_active(&self) -> Result<(), FormFillBatchError> {
        if self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).revoked {
            return Err(FormFillBatchError::new(FormFillBatchErrorCode::PlanRevoked, "Form fill was cancelled."));
        }
        Ok(())
    }
}

fn check_aborted(cancel: Option<&CancellationToken>) -> Result<(), FormFillError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(FormFillError::Runtime { code: Some("cancelled".to_owned()), message: "Aborted".to_owned() });
    }
    Ok(())
}

fn extract_attachment(attachment: &FormFillAttachment) -> Result<FormFillExtraction, FormFillError> {
    let lower_name = attachment.name.to_lowercase();
    let valid_ext = lower_name.ends_with(".txt") || lower_name.ends_with(".md");
    if attachment.kind != "text" || attachment.text.is_none() || !valid_ext {
        return Err(FormFillServiceError::new(
            FormFillServiceErrorCode::AttachmentUnsupported,
            "Form fill reads explicit Label: value pairs from a UTF-8 .txt or .md attachment.",
        )
        .into());
    }
    let extracted = extract_form_fill_entities(ExtractInput {
        attachment_id: &attachment.id,
        text: attachment.text.as_deref(),
        size: attachment.size,
        name: &attachment.name,
    })?;
    Ok(extracted)
}
