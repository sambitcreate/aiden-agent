//! port-of: main/services/form-fill/service.test.ts

use std::sync::{Arc, LazyLock, Mutex};

use aiden_json::{Value, json};
use async_trait::async_trait;
use regex::Regex;
use tokio_util::sync::CancellationToken;

use aiden_computer_use::form_fill::batch::{
    FormFillBatchErrorCode, FormFillBatchPlan, FormFillBatchResult, FormFillBatchWindow, FormFillRowResult,
    FormFillRowResultStatus,
};
use aiden_computer_use::form_fill::extract::form_fill_content_hash;
use aiden_computer_use::form_fill::planner::FormFillElement;
use aiden_computer_use::form_fill::runtime::{create_form_fill_agent_tool, form_fill_turn_note};
use aiden_computer_use::form_fill::service::{
    FormFillAttachment, FormFillCaptureResult, FormFillControllerLike, FormFillError, FormFillMessageRef,
    FormFillOwner, FormFillRawScore, FormFillScorerLike, FormFillService, FormFillServiceDeps,
    FormFillServiceErrorCode, FormFillToolArgs, RowProgressCallback, current_form_fill_attachments,
    normalize_form_fill_args,
};

const DOCUMENT: &str = "First name: Ada\nLast name: Lovelace\n";

fn elements() -> Vec<FormFillElement> {
    let field = |index: usize, token: &str, role: &str, label: &str, value: Option<&str>| FormFillElement {
        index,
        token: Some(token.to_owned()),
        role: Some(role.to_owned()),
        label: Some(label.to_owned()),
        value: value.map(ToOwned::to_owned),
        ..FormFillElement::default()
    };
    vec![
        field(0, "t0", "AXTextField", "First name", Some("")),
        field(1, "t1", "AXTextField", "Last name", Some("")),
        field(2, "t2", "AXButton", "Submit", None),
    ]
}

fn make_attachment() -> FormFillAttachment {
    FormFillAttachment {
        id: "att-1".to_owned(),
        name: "patient.txt".to_owned(),
        kind: "text".to_owned(),
        size: DOCUMENT.encode_utf16().count(),
        text: Some(DOCUMENT.to_owned()),
    }
}

fn registration_window() -> FormFillBatchWindow {
    FormFillBatchWindow { pid: 42, window_id: 7, app_name: "Safari".to_owned(), title: "Registration".to_owned() }
}

struct FakeController {
    capture: Mutex<FormFillCaptureResult>,
    executed: Mutex<Vec<FormFillBatchPlan>>,
    result: Mutex<Option<FormFillBatchResult>>,
}

impl FakeController {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            capture: Mutex::new(FormFillCaptureResult {
                window: registration_window(),
                elements: elements(),
                revision: 3,
            }),
            executed: Mutex::new(Vec::new()),
            result: Mutex::new(None),
        })
    }

    fn executed(&self) -> Vec<FormFillBatchPlan> {
        self.executed.lock().unwrap().clone()
    }
}

#[async_trait]
impl FormFillControllerLike for FakeController {
    fn generation_id(&self) -> &str {
        "gen-1"
    }

    async fn form_fill_capture(
        &self,
        _pid: u64,
        _window_id: u64,
        _cancel: Option<CancellationToken>,
    ) -> Result<FormFillCaptureResult, FormFillError> {
        Ok(self.capture.lock().unwrap().clone())
    }

    async fn execute_form_fill_batch(
        &self,
        plan: &FormFillBatchPlan,
        _cancel: Option<CancellationToken>,
        _on_row: Option<RowProgressCallback>,
    ) -> Result<FormFillBatchResult, FormFillError> {
        self.executed.lock().unwrap().push(plan.clone());
        if let Some(result) = self.result.lock().unwrap().clone() {
            return Ok(result);
        }
        let excluded = plan.excluded_orders.clone().unwrap_or_default();
        let rows: Vec<FormFillRowResult> = plan
            .actions
            .iter()
            .map(|action| FormFillRowResult {
                order: action.order,
                element_index: action.element_index,
                label: action.label.clone(),
                status: if excluded.contains(&action.order) {
                    FormFillRowResultStatus::Untouched
                } else {
                    FormFillRowResultStatus::Filled
                },
                detail: None,
            })
            .collect();
        Ok(FormFillBatchResult {
            plan_id: plan.plan_id.clone(),
            filled: rows.iter().filter(|row| row.status == FormFillRowResultStatus::Filled).count(),
            already_satisfied: 0,
            untouched: rows.iter().filter(|row| row.status == FormFillRowResultStatus::Untouched).count(),
            needs_review: 0,
            failed: 0,
            not_attempted: 0,
            stopped_early: false,
            stop_reason: None,
            rows,
        })
    }
}

type ScoreFn = Box<dyn Fn(&str, &[String]) -> FormFillRawScore + Send + Sync>;

struct Scorer {
    calls: Mutex<Vec<String>>,
    score: ScoreFn,
}

static ELEMENT_LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"ELEMENT [^"]+ "([^"]+)""#).unwrap());

fn make_scorer() -> Arc<Scorer> {
    with_score(Box::new(|context, options| {
        let label = ELEMENT_LABEL.captures(context).map_or("", |c| c.get(1).unwrap().as_str()).to_owned();
        // Deterministic: pick the entity whose label matches the element label.
        let index =
            options.iter().position(|option| option.starts_with("fill ") && option.contains(&format!("{label}:")));
        let probabilities = (0..options.len()).map(|i| if Some(i) == index { 0.99 } else { 0.001 }).collect();
        FormFillRawScore {
            selected_index: index.map_or(options.len() as i64 - 1, |i| i as i64),
            probabilities,
            context_was_truncated: false,
            truncated_option_indices: Vec::new(),
        }
    }))
}

fn with_score(score: ScoreFn) -> Arc<Scorer> {
    Arc::new(Scorer { calls: Mutex::new(Vec::new()), score })
}

impl Scorer {
    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

#[async_trait]
impl FormFillScorerLike for Scorer {
    async fn score(
        &self,
        context: &str,
        options: &[String],
        _cancel: Option<CancellationToken>,
    ) -> Result<FormFillRawScore, FormFillError> {
        self.calls.lock().unwrap().push(context.to_owned());
        Ok((self.score)(context, options))
    }
}

struct Made {
    service: FormFillService,
    controller: Arc<FakeController>,
    scorer: Arc<Scorer>,
}

#[derive(Default)]
struct Overrides {
    attachments: Option<Arc<Mutex<Vec<FormFillAttachment>>>>,
    controller: Option<Arc<FakeController>>,
    scorer: Option<Arc<Scorer>>,
}

fn make_service(overrides: Overrides) -> Made {
    let controller = overrides.controller.unwrap_or_else(FakeController::new);
    let scorer = overrides.scorer.unwrap_or_else(make_scorer);
    let attachments = overrides.attachments.unwrap_or_else(|| Arc::new(Mutex::new(vec![make_attachment()])));
    let service = FormFillService::new(FormFillServiceDeps {
        controller: Arc::clone(&controller) as Arc<dyn FormFillControllerLike>,
        scorer: Arc::clone(&scorer) as Arc<dyn FormFillScorerLike>,
        attachment_resolver: Arc::new(move || attachments.lock().unwrap().clone()),
        owner: FormFillOwner {
            chat_id: "chat-1".to_owned(),
            generation_id: "gen-1".to_owned(),
            document_id: "doc-1".to_owned(),
        },
        ledger: None,
        now_ms: Arc::new(|| u64::try_from(aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())).unwrap_or(0)),
        on_progress: None,
    });
    Made { service, controller, scorer }
}

fn with_attachments(attachments: Vec<FormFillAttachment>) -> Overrides {
    Overrides { attachments: Some(Arc::new(Mutex::new(attachments))), ..Overrides::default() }
}

fn args() -> Value {
    json!({ "attachment_id": "att-1", "pid": 42, "window_id": 7 })
}

fn batch_code(error: FormFillError) -> FormFillBatchErrorCode {
    match error {
        FormFillError::Batch(error) => error.code,
        other => panic!("expected a FormFillBatchError, got {other:?}"),
    }
}

fn service_code(error: FormFillError) -> FormFillServiceErrorCode {
    match error {
        FormFillError::Service(error) => error.code,
        other => panic!("expected a FormFillServiceError, got {other:?}"),
    }
}

fn assert_message(error: &FormFillError, pattern: &str) {
    let message = error.to_string();
    assert!(Regex::new(pattern).unwrap().is_match(&message), "{message:?} !~ /{pattern}/");
}

/// ts: args accept only an attachment id and exact window
#[test]
fn args_accept_only_an_attachment_id_and_exact_window() {
    assert_eq!(
        normalize_form_fill_args(&args()).unwrap(),
        FormFillToolArgs { attachment_id: "att-1".to_owned(), pid: 42, window_id: 7 }
    );
    for bad in [
        json!({}),
        json!({ "attachment_id": "att-1" }),
        json!({ "attachment_id": "att-1", "pid": 42 }),
        json!({ "attachment_id": "att-1", "pid": 42, "window_id": 7, "value": "injected" }),
    ] {
        // TS: `if (bad.attachment_id) continue;` — only the id-less case is asserted.
        if bad.as_object().and_then(|o| o.get("attachment_id")).and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
            continue;
        }
        normalize_form_fill_args(&bad).unwrap_err();
    }
    normalize_form_fill_args(&json!({ "attachment_id": "", "pid": 42, "window_id": 7 })).unwrap_err();
}

/// ts: approvalFor extracts, captures, scores, and builds a provenanced plan
#[tokio::test]
async fn approval_for_extracts_captures_scores_and_builds_a_provenanced_plan() {
    let Made { service, scorer, .. } = make_service(Overrides::default());
    let descriptor = service.approval_for(&args(), None).await.unwrap();
    assert_eq!(descriptor.details.kind, "form-fill-batch");
    assert_eq!(descriptor.details.fill_count, 2);
    assert!(descriptor.details.submit_excluded);
    assert_eq!(descriptor.details.source_document, "patient.txt");
    assert_eq!(descriptor.details.source_hash_prefix, form_fill_content_hash(DOCUMENT)[..12]);
    assert_eq!(
        descriptor
            .details
            .rows
            .iter()
            .map(|row| (row.label.as_str(), row.value.as_str(), row.source_line))
            .collect::<Vec<_>>(),
        vec![("First name", "Ada", 1), ("Last name", "Lovelace", 2)]
    );
    // Submit control was scored but excluded from executable rows.
    assert_eq!(descriptor.details.skipped_rows.len(), 1);
    assert_eq!(descriptor.details.skipped_rows[0].label, "Submit");
    assert_eq!(scorer.call_count(), 3);
}

/// ts: the review card is the digest surface: value edits invalidate authorize
#[tokio::test]
async fn the_review_card_is_the_digest_surface_value_edits_invalidate_authorize() {
    let Made { service, .. } = make_service(Overrides::default());
    let descriptor = service.approval_for(&args(), None).await.unwrap();
    let error = service.authorize("tc-1", &descriptor.plan_id, &"0".repeat(64), &[]).unwrap_err();
    assert_eq!(batch_code(error), FormFillBatchErrorCode::PlanMismatch);
}

/// ts: authorize + execute runs the approved plan once through the controller
#[tokio::test]
async fn authorize_execute_runs_the_approved_plan_once_through_the_controller() {
    let Made { service, controller, .. } = make_service(Overrides::default());
    let descriptor = service.approval_for(&args(), None).await.unwrap();
    service.authorize("tc-1", &descriptor.plan_id, &descriptor.digest, &[]).unwrap();
    let result = service.execute("tc-1", &args(), None).await.unwrap();
    assert_eq!(result.batch.filled, 2);
    assert_eq!(result.batch.failed, 0);
    assert_eq!(controller.executed().len(), 1);
    let plan = &controller.executed()[0];
    assert_eq!(plan.chat_id, "chat-1");
    assert_eq!(plan.generation_id, "gen-1");
    assert_eq!(plan.document_id, "doc-1");
    assert_eq!(plan.attachment_hash, form_fill_content_hash(DOCUMENT));
    assert!(!plan.submit);
    assert_eq!(plan.controller_epoch, 3);
    // Second execution is impossible — the authority was consumed.
    let error = service.execute("tc-1", &args(), None).await.unwrap_err();
    assert_eq!(batch_code(error), FormFillBatchErrorCode::NotAuthorized);
}

/// ts: execution requires approval
#[tokio::test]
async fn execution_requires_approval() {
    let Made { service, .. } = make_service(Overrides::default());
    let error = service.execute("tc-never", &args(), None).await.unwrap_err();
    assert_eq!(batch_code(error), FormFillBatchErrorCode::NotAuthorized);
}

/// ts: tool args cannot repoint the approved plan
#[tokio::test]
async fn tool_args_cannot_repoint_the_approved_plan() {
    let Made { service, .. } = make_service(Overrides::default());
    let descriptor = service.approval_for(&args(), None).await.unwrap();
    service.authorize("tc-1", &descriptor.plan_id, &descriptor.digest, &[]).unwrap();
    let error = service
        .execute("tc-1", &json!({ "attachment_id": "att-1", "pid": 42, "window_id": 99 }), None)
        .await
        .unwrap_err();
    assert_eq!(batch_code(error), FormFillBatchErrorCode::PlanMismatch);
}

/// ts: row deselection marks rows untouched
#[tokio::test]
async fn row_deselection_marks_rows_untouched() {
    let Made { service, controller, .. } = make_service(Overrides::default());
    let descriptor = service.approval_for(&args(), None).await.unwrap();
    service.authorize("tc-1", &descriptor.plan_id, &descriptor.digest, &[1]).unwrap();
    let result = service.execute("tc-1", &args(), None).await.unwrap();
    assert_eq!(result.batch.filled, 1);
    assert_eq!(result.batch.untouched, 1);
    assert_eq!(controller.executed()[0].excluded_orders, Some(vec![1]));
}

/// ts: revoke drops pending plans and outstanding authority
#[tokio::test]
async fn revoke_drops_pending_plans_and_outstanding_authority() {
    let Made { service, .. } = make_service(Overrides::default());
    let descriptor = service.approval_for(&args(), None).await.unwrap();
    service.authorize("tc-1", &descriptor.plan_id, &descriptor.digest, &[]).unwrap();
    service.revoke();
    let error = service.execute("tc-1", &args(), None).await.unwrap_err();
    assert_eq!(batch_code(error), FormFillBatchErrorCode::PlanRevoked);
}

/// ts: the source must be an attachment on the triggering message
#[tokio::test]
async fn the_source_must_be_an_attachment_on_the_triggering_message() {
    let Made { service, .. } = make_service(with_attachments(Vec::new()));
    let error = service.approval_for(&args(), None).await.unwrap_err();
    assert_eq!(service_code(error), FormFillServiceErrorCode::AttachmentNotFound);
    let image_only = FormFillAttachment { kind: "image".to_owned(), text: None, ..make_attachment() };
    let Made { service: image_only, .. } = make_service(with_attachments(vec![image_only]));
    let error = image_only.approval_for(&args(), None).await.unwrap_err();
    assert_eq!(service_code(error), FormFillServiceErrorCode::AttachmentUnsupported);
}

/// ts: extraction failures fail closed before any mutation
#[tokio::test]
async fn extraction_failures_fail_closed_before_any_mutation() {
    let comments_only =
        FormFillAttachment { text: Some("# only comments\n// none\n".to_owned()), size: 30, ..make_attachment() };
    let Made { service, .. } = make_service(with_attachments(vec![comments_only]));
    let error = service.approval_for(&args(), None).await.unwrap_err();
    assert_message(&error, "(?i)no.*label.*value|entities");
}

/// ts: changed attachment bytes cannot execute an approved plan
#[tokio::test]
async fn changed_attachment_bytes_cannot_execute_an_approved_plan() {
    let attachments = Arc::new(Mutex::new(vec![make_attachment()]));
    let Made { service, controller, .. } =
        make_service(Overrides { attachments: Some(Arc::clone(&attachments)), ..Overrides::default() });
    let descriptor = service.approval_for(&args(), None).await.unwrap();
    service.authorize("tc", &descriptor.plan_id, &descriptor.digest, &[]).unwrap();
    attachments.lock().unwrap()[0].text = Some(DOCUMENT.replacen("Ada", "Eve", 1));
    let error = service.execute("tc", &args(), None).await.unwrap_err();
    assert_message(&error, "document changed");
    assert_eq!(controller.executed().len(), 0);
}

/// ts: skip-only plans never create executable approval
#[tokio::test]
async fn skip_only_plans_never_create_executable_approval() {
    let scorer = with_score(Box::new(|_context, options| FormFillRawScore {
        selected_index: options.len() as i64 - 1,
        probabilities: (0..options.len()).map(|i| if i == options.len() - 1 { 0.99 } else { 0.001 }).collect(),
        context_was_truncated: false,
        truncated_option_indices: Vec::new(),
    }));
    let Made { service, controller, .. } = make_service(Overrides { scorer: Some(scorer), ..Overrides::default() });
    let error = service.approval_for(&args(), None).await.unwrap_err();
    assert_eq!(service_code(error), FormFillServiceErrorCode::NoFillableFields);
    assert_eq!(controller.executed().len(), 0);
}

/// ts: tool never reports an interrupted batch as success
#[tokio::test]
async fn tool_never_reports_an_interrupted_batch_as_success() {
    let Made { service, controller, .. } = make_service(Overrides::default());
    let tool = create_form_fill_agent_tool(&service);
    let descriptor = service.approval_for(&args(), None).await.unwrap();
    service.authorize("tc", &descriptor.plan_id, &descriptor.digest, &[]).unwrap();
    *controller.result.lock().unwrap() = Some(FormFillBatchResult {
        plan_id: descriptor.plan_id.clone(),
        rows: Vec::new(),
        filled: 0,
        already_satisfied: 0,
        untouched: 0,
        needs_review: 0,
        failed: 0,
        not_attempted: 2,
        stopped_early: true,
        stop_reason: Some("cancelled".to_owned()),
    });
    let result = tool.execute("tc", &args(), None).await.unwrap();
    let parsed = aiden_json::parse(&result.text).unwrap();
    assert_eq!(parsed.as_object().unwrap().get("ok"), Some(&Value::Bool(false)));
}

/// ts: oversized forms fail before scoring and sources enforce supported text types
#[tokio::test]
async fn oversized_forms_fail_before_scoring_and_sources_enforce_supported_text_types() {
    let controller = FakeController::new();
    *controller.capture.lock().unwrap() = FormFillCaptureResult {
        window: registration_window(),
        revision: 3,
        elements: (0..65)
            .map(|index| FormFillElement {
                index,
                role: Some("AXTextField".to_owned()),
                label: Some(format!("Field {index}")),
                value: Some(String::new()),
                ..FormFillElement::default()
            })
            .collect(),
    };
    let Made { service, scorer, .. } = make_service(Overrides { controller: Some(controller), ..Overrides::default() });
    let error = service.approval_for(&args(), None).await.unwrap_err();
    assert_message(&error, "too many controls");
    assert_eq!(scorer.call_count(), 0);
    let unsupported =
        make_service(with_attachments(vec![FormFillAttachment { name: "source.csv".to_owned(), ..make_attachment() }]));
    let error = unsupported.service.approval_for(&args(), None).await.unwrap_err();
    assert_message(&error, "txt or .md");
}

/// ts: the source pool never falls back to an earlier attached turn
#[test]
fn the_source_pool_never_falls_back_to_an_earlier_attached_turn() {
    let attachments = vec![make_attachment()];
    let message =
        |role: &str, attachments: Vec<FormFillAttachment>| FormFillMessageRef { role: role.to_owned(), attachments };
    assert_eq!(
        current_form_fill_attachments(&[
            message("user", attachments.clone()),
            message("assistant", Vec::new()),
            message("user", Vec::new()),
        ]),
        Vec::<FormFillAttachment>::new()
    );
    assert_eq!(
        current_form_fill_attachments(&[message("user", attachments.clone()), message("assistant", Vec::new())]),
        attachments
    );
}

/// ts: the tool is declared the same for every message; the message's sources ride in its note
#[test]
fn the_tool_is_declared_the_same_for_every_message_the_message_s_sources_ride_in_its_note() {
    let first = make_service(with_attachments(vec![make_attachment()])).service;
    let second = make_service(with_attachments(vec![FormFillAttachment {
        id: "att-2".to_owned(),
        name: "intake.txt".to_owned(),
        ..make_attachment()
    }]))
    .service;
    assert_eq!(create_form_fill_agent_tool(&first).description(), create_form_fill_agent_tool(&second).description());
    assert!(!Regex::new(r"att-2|intake\.txt").unwrap().is_match(create_form_fill_agent_tool(&second).description()));
    let note = form_fill_turn_note(&second);
    assert!(Regex::new(r#""attachment_id":"att-2""#).unwrap().is_match(&note), "{note}");
    assert!(Regex::new(r"intake\.txt").unwrap().is_match(&note), "{note}");
    assert!(!Regex::new("att-1").unwrap().is_match(&note), "{note}");
}
