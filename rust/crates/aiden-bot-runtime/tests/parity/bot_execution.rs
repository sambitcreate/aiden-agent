//! port-of: main/services/bot-runtime/bot-execution.test.ts

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_runtime::bot_execution::{
    BOT_HELPER_CLOCK_MS, BotCostConsent, BotExecutionBlocked, BotExecutionClaim, BotExecutionDoc,
    BotExecutionModelChoice, BotExecutionResponseReceipt, BotExecutionSlot, BotFallbackReason, BotHelperClockTracker,
    SealedResponseRegistry, bot_cost_approval_facts, bot_response_digest, dispatch_id_for_operation,
    is_reusable_known_response, memo_key_for_dispatch, operation_key_for, read_bot_execution_doc,
    reconcile_bot_execution_responses, record_execution_operation, response_facts_of, stamp_bot_execution_task,
    write_bot_execution_doc,
};
use aiden_bot_runtime::bot_execution_spending::bot_execution_accountable_response;
use aiden_bot_runtime::bot_resume_operations::{
    BOT_RESUME_OPERATIONS_DOC_KIND, BotResumeOperationOptions, BotResumeOperationOutcome, bot_cost_receipt_scope,
    consume_bot_resume_operation,
};
use aiden_bot_runtime::bot_session_service::{
    BotSendInput, BotSessionService, BotSessionServiceOptions, create_bot_session_service,
};
use aiden_bot_runtime::durable_harness::{DurableModelProvider, DurableModelRef, DurableModelRequest};
use aiden_bot_runtime::error::BotSignal;
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, TextContent, Usage, UsageCost};
use serde_json::json;

struct FauxModels {
    responses: Mutex<VecDeque<AssistantMessage>>,
    calls: AtomicUsize,
}

impl FauxModels {
    fn new(responses: Vec<AssistantMessage>) -> Arc<Self> {
        Arc::new(Self { responses: Mutex::new(responses.into()), calls: AtomicUsize::new(0) })
    }
}

impl DurableModelProvider for FauxModels {
    fn generate(
        &self,
        _req: DurableModelRequest,
        signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let msg =
            self.responses.lock().unwrap().pop_front().unwrap_or_else(|| msg_with_cost("ok", 0.01, StopReason::Stop));
        Box::pin(async move {
            if signal.aborted() {
                return Err("aborted".to_owned());
            }
            Ok(msg)
        })
    }
}

fn synthetic_failure(stop_reason: StopReason) -> AssistantMessage {
    AssistantMessage {
        content: vec![],
        api: "faux".to_owned(),
        provider: "faux".to_owned(),
        model: "faux-1".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason,
        deferred: None,
        error_message: Some("transport failed".to_owned()),
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 0.0,
        duration_ms: None,
    }
}

fn msg_with_cost(text: &str, cost: f64, stop_reason: StopReason) -> AssistantMessage {
    AssistantMessage {
        content: vec![Content::Text(TextContent { text: text.to_owned(), text_signature: None })],
        api: "faux".to_owned(),
        provider: "faux".to_owned(),
        model: "faux-1".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage {
            input: 10.0,
            output: 5.0,
            cache_read: 0.0,
            cache_write: 0.0,
            cache_write_1h: None,
            reasoning: None,
            total_tokens: 15.0,
            cost: UsageCost {
                input: cost,
                output: 0.0,
                cache_read: 0.0,
                cache_write: 0.0,
                total: cost,
                total_from_provider: None,
            },
        },
        stop_reason,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 0.0,
        duration_ms: None,
    }
}

fn sample_claim(id: &str, request_id: &str, provider: &str, model_id: &str, thinking: &str) -> BotExecutionClaim {
    BotExecutionClaim {
        id: id.to_owned(),
        bot_id: "bot:a".to_owned(),
        request_id: request_id.to_owned(),
        primary: BotExecutionModelChoice {
            provider: provider.to_owned(),
            model_id: model_id.to_owned(),
            thinking_level: thinking.to_owned(),
        },
        fallback: Some(BotExecutionModelChoice {
            provider: "fallback-prov".to_owned(),
            model_id: "fallback-model".to_owned(),
            thinking_level: "low".to_owned(),
        }),
        actual: BotExecutionSlot::Primary,
        started_at: None,
        submission_id: None,
        vision: false,
        connector_server_id: None,
    }
}

fn session_for(profile: &Path, faux: Arc<FauxModels>) -> BotSessionService {
    create_bot_session_service(BotSessionServiceOptions {
        profile_dir: profile.to_path_buf(),
        config_dir: None,
        service_dir: None,
        models: Arc::new(move |_| faux.clone() as Arc<dyn DurableModelProvider>),
        build_registry: None,
        resolve_model: Arc::new(|_| {
            Box::pin(async { Ok(Some(DurableModelRef { provider: "faux".to_owned(), model_id: "faux-1".to_owned() })) })
        }),
        known_bot_ids: None,
        after_paused: vec![],
        delete_effects: vec![],
        on_pause_error: None,
        on_deleted: None,
        now: Some(Arc::new(|| 100_000)),
    })
    .unwrap()
}

#[allow(clippy::too_many_arguments)]
fn sealed_receipt_entry(
    bot_id: &str,
    task_id: &str,
    scope_id: &str,
    claim_id: &str,
    request_id: &str,
    dispatch_id: &str,
    operation_key: &str,
    request_fingerprint: &str,
    generation: u32,
    message: AssistantMessage,
) -> (String, serde_json::Value) {
    let memo_key = memo_key_for_dispatch(dispatch_id, "stream", None, None);
    let receipt = BotExecutionResponseReceipt {
        version: 2,
        claim_id: claim_id.to_owned(),
        request_id: request_id.to_owned(),
        dispatch_id: dispatch_id.to_owned(),
        operation_key: operation_key.to_owned(),
        request_fingerprint: request_fingerprint.to_owned(),
        memo_scope: "scope".to_owned(),
        generation,
        message,
    };
    let val = serde_json::to_value(&receipt).unwrap();
    let _ = (bot_id, task_id, scope_id);
    (memo_key, val)
}

/// rust-only: execution bindings of two tasks survive a reopen apart
#[tokio::test]
async fn execution_bindings_of_two_tasks_survive_a_reopen_apart() {
    let profile = tempfile::tempdir().unwrap();
    let s1 = session_for(profile.path(), FauxModels::new(vec![]));
    let conv = s1.conversation("bot:a").await.unwrap();
    let claim_a = sample_claim("claim-a", "routine:a:1", "prov-a", "model-a", "high");
    let claim_b = sample_claim("claim-b", "routine:b:2", "prov-b", "model-b", "medium");
    stamp_bot_execution_task(&conv, "task-a", &claim_a).unwrap();
    stamp_bot_execution_task(&conv, "task-b", &claim_b).unwrap();
    s1.shutdown().await.unwrap();

    let s2 = session_for(profile.path(), FauxModels::new(vec![]));
    let conv2 = s2.conversation("bot:a").await.unwrap();
    assert_eq!(read_bot_execution_doc(&conv2, "task-a").unwrap().claim_id.as_deref(), Some("claim-a"));
    assert_eq!(read_bot_execution_doc(&conv2, "task-b").unwrap().claim_id.as_deref(), Some("claim-b"));
    s2.shutdown().await.unwrap();
}

/// rust-only: only a typed failure before dispatch may select the fallback
#[tokio::test]
async fn only_a_typed_failure_before_dispatch_may_select_the_fallback() {
    let mut claim = sample_claim("c1", "r1", "p", "m", "off");
    assert!(claim.can_select_fallback("prepare", Some(BotFallbackReason::ModelUnavailable)));
    assert!(claim.can_select_fallback("select", Some(BotFallbackReason::CredentialsUnavailable)));
    assert!(!claim.can_select_fallback("prepare", None), "authority/image/budget errors have no fallback reason");
    assert!(!claim.can_select_fallback("stream", Some(BotFallbackReason::ModelUnavailable)));
    claim.started_at = Some(1_000);
    assert!(!claim.can_select_fallback("prepare", Some(BotFallbackReason::ModelUnavailable)));
}

/// rust-only: a binding saves its next dispatch generation
#[tokio::test]
async fn a_binding_saves_its_next_dispatch_generation() {
    let profile = tempfile::tempdir().unwrap();
    let s = session_for(profile.path(), FauxModels::new(vec![]));
    let conv = s.conversation("bot:a").await.unwrap();
    let mut doc = BotExecutionDoc {
        claim_id: Some("claim-1".to_owned()),
        request_id: Some("req-1".to_owned()),
        dispatch_generation: 0,
        blocked: Some(BotExecutionBlocked { kind: "spending_unknown".to_owned(), message: "unknown cost".to_owned() }),
        ..Default::default()
    };
    write_bot_execution_doc(&conv, "task-1", &doc).unwrap();
    doc.dispatch_generation += 1;
    doc.blocked = None;
    write_bot_execution_doc(&conv, "task-1", &doc).unwrap();
    assert_eq!(read_bot_execution_doc(&conv, "task-1").unwrap().dispatch_generation, 1);
    s.shutdown().await.unwrap();
}

/// rust-only: a prepared operation is saved
#[tokio::test]
async fn a_prepared_operation_is_saved() {
    let profile = tempfile::tempdir().unwrap();
    let s = session_for(profile.path(), FauxModels::new(vec![]));
    let conv = s.conversation("bot:a").await.unwrap();
    let op = operation_key_for("bot:a", "c1", "t1", "gen", "prepare", 1, Some(0), None, None, None);
    let mut doc = BotExecutionDoc::default();
    record_execution_operation(&mut doc, &op, "fp-1").unwrap();
    write_bot_execution_doc(&conv, "t1", &doc).unwrap();
    assert_eq!(read_bot_execution_doc(&conv, "t1").unwrap().operations.len(), 1);
    s.shutdown().await.unwrap();
}

/// rust-only: a pending response is never reused as a result
#[tokio::test]
async fn a_pending_response_is_never_reused_as_a_result() {
    let pending = msg_with_cost("", 0.0, StopReason::Pending);
    let terminal = msg_with_cost("done", 0.05, StopReason::Stop);
    assert!(!is_reusable_known_response(&pending));
    assert!(is_reusable_known_response(&terminal));
}

/// rust-only: cost approval facts keep the source claim and the owner apart
#[tokio::test]
async fn cost_approval_facts_keep_the_source_claim_and_the_owner_apart() {
    let consent = BotCostConsent {
        version: 1,
        request_id: "req-b".to_owned(),
        submission_id: "2".to_owned(),
        dispatch_id: "aiden_bot_disp1".to_owned(),
        cost_receipt_id: format!("cost_{}", "a".repeat(64)),
        source_claim_id: "claim-old-routine".to_owned(),
        source_request_id: "routine:old:1".to_owned(),
        scope_id: uuid::Uuid::new_v4().to_string(),
        approval_id: "appr-1".to_owned(),
        from_generation: 0,
        to_generation: 1,
    };
    let facts = bot_cost_approval_facts("bot:a", "task-b", "claim-b", &consent);
    assert_eq!(facts.source_claim_id, "claim-old-routine");
    assert_eq!(facts.owner_claim_id, "claim-b");
}

/// rust-only: two claims never share a dispatch id
#[tokio::test]
async fn two_claims_never_share_a_dispatch_id() {
    let op_a = operation_key_for("bot:a", "claim-a", "t1", "gen:helper", "stream", 1, Some(0), None, None, None);
    let op_b = operation_key_for("bot:a", "claim-b", "t2", "gen:helper", "stream", 1, Some(0), None, None, None);
    assert_ne!(dispatch_id_for_operation(&op_a, 0), dispatch_id_for_operation(&op_b, 0));
}

/// rust-only: each poll has its own memo
#[tokio::test]
async fn each_poll_has_its_own_memo() {
    let orig = dispatch_id_for_operation("op-helper", 0);
    let poll1 = memo_key_for_dispatch(&orig, "poll", Some(1000), Some(1));
    let poll2 = memo_key_for_dispatch(&orig, "poll", Some(2000), Some(2));
    assert_ne!(poll1, poll2);
}

/// rust-only: a sealed response is reconciled once with its known cost
#[tokio::test]
async fn a_sealed_response_is_reconciled_once_with_its_known_cost() {
    let reg = SealedResponseRegistry::new();
    let scope = uuid::Uuid::new_v4().to_string();
    let msg = msg_with_cost("answer", 0.03, StopReason::Stop);
    let (memo_key, val) = sealed_receipt_entry("bot:a", "t1", &scope, "c1", "r1", "aiden_bot_d1", "op1", "fp1", 0, msg);
    let facts = response_facts_of("bot:a", "t1", &scope, &memo_key, &val).unwrap();
    reg.seal(facts, Some(0.03));
    let memos = HashMap::from([(memo_key, val)]);
    let count = reconcile_bot_execution_responses("bot:a", "t1", &scope, &memos, &*reg).await.unwrap();
    assert_eq!(count, 1);
    assert_eq!(reg.known_responses().len(), 1);
}

/// rust-only: a failure with zero usage has no known cost
#[tokio::test]
async fn a_failure_with_zero_usage_has_no_known_cost() {
    let synthetic_err = synthetic_failure(StopReason::Error);
    assert!(bot_execution_accountable_response(&synthetic_err).is_none());
    let ok_zero = msg_with_cost("ok", 0.0, StopReason::Stop);
    assert!(bot_execution_accountable_response(&ok_zero).is_some());
}

/// rust-only: two helpers never share a dispatch id
#[tokio::test]
async fn two_helpers_never_share_a_dispatch_id() {
    let d1 = dispatch_id_for_operation(
        &operation_key_for("bot:a", "c1", "t1", "tool:h1", "run", 1, Some(0), None, None, None),
        0,
    );
    let d2 = dispatch_id_for_operation(
        &operation_key_for("bot:a", "c1", "t1", "tool:h2", "run", 1, Some(0), None, None, None),
        0,
    );
    assert_ne!(d1, d2);
}

/// rust-only: a new generation has a new dispatch id
#[tokio::test]
async fn a_new_generation_has_a_new_dispatch_id() {
    let op = operation_key_for("bot:a", "c1", "t1", "tool:child", "run", 1, Some(0), None, None, None);
    assert_ne!(dispatch_id_for_operation(&op, 0), dispatch_id_for_operation(&op, 1));
}

/// rust-only: helper calls of one claim share 60 minutes
#[tokio::test]
async fn helper_calls_of_one_claim_share_60_minutes() {
    let tracker = BotHelperClockTracker::new();
    let d1 = tracker.deadline_for("claim-1", 10_000);
    let d1_again = tracker.deadline_for("claim-1", 25_000);
    assert_eq!(d1, 10_000 + BOT_HELPER_CLOCK_MS);
    assert_eq!(d1_again, d1);
    let d2 = tracker.deadline_for("claim-2", 25_000);
    assert_eq!(d2, 25_000 + BOT_HELPER_CLOCK_MS);
}

/// ts: a running reply keeps its helper clock however many other replies hold one
///
/// The TS reads the claim from the ambient admission; here the caller passes it.
#[tokio::test]
async fn a_running_reply_keeps_its_helper_clock_however_many_other_replies_hold_one() {
    let tracker = BotHelperClockTracker::new();
    tracker.deadline_for("claim-first", 1_000_000);
    for index in 0..400 {
        tracker.deadline_for(&format!("claim-{index}"), 1_000_000 + index);
    }
    // The first reply has not ended, so its next helper call still counts from its first launch.
    assert_eq!(tracker.deadline_for("claim-first", 2_000_000) - BOT_HELPER_CLOCK_MS, 1_000_000);
    tracker.release("claim-first");
    assert!(!tracker.is_active("claim-first"));
    assert_eq!(tracker.deadline_for("claim-first", 3_000_000) - BOT_HELPER_CLOCK_MS, 3_000_000);
}

/// rust-only: releasing one helper clock leaves the others
#[tokio::test]
async fn releasing_one_helper_clock_leaves_the_others() {
    let tracker = BotHelperClockTracker::new();
    tracker.deadline_for("claim-1", 1_000);
    tracker.deadline_for("claim-2", 2_000);
    tracker.release("claim-1");
    assert!(!tracker.is_active("claim-1"));
    assert!(tracker.is_active("claim-2"));
}

/// rust-only: only a Resume by the person restarts a helper clock
#[tokio::test]
async fn only_a_resume_by_the_person_restarts_a_helper_clock() {
    let tracker = BotHelperClockTracker::new();
    let original = tracker.deadline_for("claim-1", 1_000);
    assert_eq!(tracker.deadline_for("claim-1", 50_000), original, "quiet retry keeps deadline");
    let reset = tracker.reset_on_person_resume("claim-1", 50_000);
    assert_eq!(reset, 50_000 + BOT_HELPER_CLOCK_MS);
}

/// rust-only: a saved cost decision survives a reopen
#[tokio::test]
async fn a_saved_cost_decision_survives_a_reopen() {
    let profile = tempfile::tempdir().unwrap();
    let s1 = session_for(profile.path(), FauxModels::new(vec![]));
    let conv1 = s1.conversation("bot:a").await.unwrap();
    let scope = bot_cost_receipt_scope(&conv1).unwrap();
    let consent = BotCostConsent {
        version: 1,
        request_id: "r1".to_owned(),
        submission_id: "1".to_owned(),
        dispatch_id: "aiden_bot_d1".to_owned(),
        cost_receipt_id: format!("cost_{}", "b".repeat(64)),
        source_claim_id: "c1".to_owned(),
        source_request_id: "r1".to_owned(),
        scope_id: scope.clone(),
        approval_id: "appr-1".to_owned(),
        from_generation: 0,
        to_generation: 1,
    };
    let doc = BotExecutionDoc { cost_decision: Some(consent.clone()), ..Default::default() };
    write_bot_execution_doc(&conv1, "t1", &doc).unwrap();
    s1.shutdown().await.unwrap();

    let s2 = session_for(profile.path(), FauxModels::new(vec![]));
    let conv2 = s2.conversation("bot:a").await.unwrap();
    assert_eq!(read_bot_execution_doc(&conv2, "t1").unwrap().cost_decision, Some(consent));
    s2.shutdown().await.unwrap();
}

/// rust-only: an aborted response has no known cost
#[tokio::test]
async fn an_aborted_response_has_no_known_cost() {
    let aborted = synthetic_failure(StopReason::Aborted);
    assert!(bot_execution_accountable_response(&aborted).is_none());
}

/// rust-only: an operation refuses a changed request body
#[tokio::test]
async fn an_operation_refuses_a_changed_request_body() {
    let mut doc = BotExecutionDoc::default();
    record_execution_operation(&mut doc, "op-1", "fp-orig").unwrap();
    let err = record_execution_operation(&mut doc, "op-1", "fp-tampered").unwrap_err();
    assert!(err.contains("different saved request body"));
}

/// rust-only: a Resume replay after a reopen is recognised
#[tokio::test]
async fn a_resume_replay_after_a_reopen_is_recognised() {
    let profile = tempfile::tempdir().unwrap();
    let s1 = session_for(profile.path(), FauxModels::new(vec![]));
    let conv1 = s1.conversation("bot:a").await.unwrap();
    assert_eq!(
        consume_bot_resume_operation::<fn() -> Result<(), String>>(
            &conv1,
            "op-ordinary",
            None,
            Some("1"),
            10_000,
            None
        )
        .unwrap(),
        BotResumeOperationOutcome::New
    );
    s1.shutdown().await.unwrap();

    let s2 = session_for(profile.path(), FauxModels::new(vec![]));
    let conv2 = s2.conversation("bot:a").await.unwrap();
    assert_eq!(
        consume_bot_resume_operation::<fn() -> Result<(), String>>(
            &conv2,
            "op-ordinary",
            None,
            Some("2"),
            11_000,
            None
        )
        .unwrap(),
        BotResumeOperationOutcome::Replayed
    );
    s2.shutdown().await.unwrap();
}

/// rust-only: a Resume replay cannot carry another cost decision
#[tokio::test]
async fn a_resume_replay_cannot_carry_another_cost_decision() {
    let profile = tempfile::tempdir().unwrap();
    let s = session_for(profile.path(), FauxModels::new(vec![]));
    let conv = s.conversation("bot:a").await.unwrap();
    let opts1 = BotResumeOperationOptions {
        acknowledge_unknown_cost: true,
        expected_submission_id: Some("1".to_owned()),
        expected_cost_receipt_id: Some(format!("cost_{}", "1".repeat(64))),
    };
    let opts2 = BotResumeOperationOptions {
        acknowledge_unknown_cost: true,
        expected_submission_id: Some("1".to_owned()),
        expected_cost_receipt_id: Some(format!("cost_{}", "2".repeat(64))),
    };
    assert_eq!(
        consume_bot_resume_operation::<fn() -> Result<(), String>>(&conv, "op-cost", Some(&opts1), None, 10_000, None)
            .unwrap(),
        BotResumeOperationOutcome::New
    );
    let err =
        consume_bot_resume_operation::<fn() -> Result<(), String>>(&conv, "op-cost", Some(&opts2), None, 11_000, None)
            .unwrap_err();
    assert!(err.contains("different decision"));
    s.shutdown().await.unwrap();
}

/// rust-only: a consumed Resume is never new again after a reopen
#[tokio::test]
async fn a_consumed_resume_is_never_new_again_after_a_reopen() {
    let profile = tempfile::tempdir().unwrap();
    let s1 = session_for(profile.path(), FauxModels::new(vec![]));
    let conv1 = s1.conversation("bot:a").await.unwrap();
    assert_eq!(
        consume_bot_resume_operation::<fn() -> Result<(), String>>(&conv1, "op-kill", None, None, 10_000, None)
            .unwrap(),
        BotResumeOperationOutcome::New
    );
    s1.shutdown().await.unwrap();

    let s2 = session_for(profile.path(), FauxModels::new(vec![]));
    let conv2 = s2.conversation("bot:a").await.unwrap();
    assert_eq!(
        consume_bot_resume_operation::<fn() -> Result<(), String>>(&conv2, "op-kill", None, None, 10_001, None)
            .unwrap(),
        BotResumeOperationOutcome::Replayed
    );
    s2.shutdown().await.unwrap();
}

/// rust-only: a Resume receipt lasts 24 hours and damaged storage is refused
#[tokio::test]
async fn a_resume_receipt_lasts_24_hours_and_damaged_storage_is_refused() {
    let profile = tempfile::tempdir().unwrap();
    let s = session_for(profile.path(), FauxModels::new(vec![]));
    let conv = s.conversation("bot:a").await.unwrap();
    assert_eq!(
        consume_bot_resume_operation::<fn() -> Result<(), String>>(&conv, "op-24h", None, None, 1_000, None).unwrap(),
        BotResumeOperationOutcome::New
    );
    // Still protected within 24h.
    assert_eq!(
        consume_bot_resume_operation::<fn() -> Result<(), String>>(
            &conv,
            "op-24h",
            None,
            None,
            1_000 + 86_399_000,
            None
        )
        .unwrap(),
        BotResumeOperationOutcome::Replayed
    );
    // Corrupt storage is refused.
    conv.write_doc(BOT_RESUME_OPERATIONS_DOC_KIND, conv.id(), &json!({ "receipts": "corrupt" })).unwrap();
    assert!(
        consume_bot_resume_operation::<fn() -> Result<(), String>>(&conv, "op-new", None, None, 2_000, None).is_err()
    );
    s.shutdown().await.unwrap();
}

/// rust-only: cost approval facts name their exact dispatch
#[tokio::test]
async fn cost_approval_facts_name_their_exact_dispatch() {
    let c1 = BotCostConsent {
        version: 1,
        request_id: "r1".to_owned(),
        submission_id: "1".to_owned(),
        dispatch_id: "d-old".to_owned(),
        cost_receipt_id: format!("cost_{}", "a".repeat(64)),
        source_claim_id: "c1".to_owned(),
        source_request_id: "r1".to_owned(),
        scope_id: "scope-1".to_owned(),
        approval_id: "appr-old".to_owned(),
        from_generation: 0,
        to_generation: 1,
    };
    let c2 = BotCostConsent { dispatch_id: "d-new".to_owned(), ..c1.clone() };
    assert_ne!(bot_cost_approval_facts("bot:a", "t1", "c1", &c1), bot_cost_approval_facts("bot:a", "t1", "c1", &c2));
}

/// rust-only: the cost receipt scope is stable for a session
#[tokio::test]
async fn the_cost_receipt_scope_is_stable_for_a_session() {
    let profile = tempfile::tempdir().unwrap();
    let s = session_for(profile.path(), FauxModels::new(vec![]));
    let conv = s.conversation("bot:a").await.unwrap();
    let scope1 = bot_cost_receipt_scope(&conv).unwrap();
    let scope2 = bot_cost_receipt_scope(&conv).unwrap();
    assert_eq!(scope1, scope2);
    assert_eq!(scope1.len(), 36);
    s.shutdown().await.unwrap();
}

/// rust-only: an edited response hint is never reconciled
#[tokio::test]
async fn an_edited_response_hint_is_never_reconciled() {
    let reg = SealedResponseRegistry::new();
    let scope = uuid::Uuid::new_v4().to_string();
    let orig = msg_with_cost("", 0.0, StopReason::Error);
    let (memo_key, orig_val) =
        sealed_receipt_entry("bot:a", "t1", &scope, "c1", "r1", "aiden_bot_d1", "op1", "fp1", 0, orig);
    let orig_facts = response_facts_of("bot:a", "t1", &scope, &memo_key, &orig_val).unwrap();
    reg.seal(orig_facts, None);

    let tampered = msg_with_cost("free!", 0.0, StopReason::Stop);
    let (_, tampered_val) =
        sealed_receipt_entry("bot:a", "t1", &scope, "c1", "r1", "aiden_bot_d1", "op1", "fp1", 0, tampered);
    let memos = HashMap::from([(memo_key, tampered_val)]);
    let reconciled = reconcile_bot_execution_responses("bot:a", "t1", &scope, &memos, &*reg).await.unwrap();
    assert_eq!(reconciled, 0, "tampered SQLite hint must fail verification");
}

/// rust-only: the harness's thinking note does not change a response digest
#[tokio::test]
async fn the_harness_s_thinking_note_does_not_change_a_response_digest() {
    let m1 = msg_with_cost("hi", 0.04, StopReason::Stop);
    let mut m2 = m1.clone();
    m2.thinking_level = Some("high".to_owned());
    assert_eq!(bot_response_digest(&m1), bot_response_digest(&m2));
}

/// rust-only: a sealed response cannot move to another memo or task
#[tokio::test]
async fn a_sealed_response_cannot_move_to_another_memo_or_task() {
    let reg = SealedResponseRegistry::new();
    let scope = uuid::Uuid::new_v4().to_string();
    let msg = msg_with_cost("answer", 0.02, StopReason::Stop);
    let (memo_key, val) = sealed_receipt_entry("bot:a", "t1", &scope, "c1", "r1", "aiden_bot_d1", "op1", "fp1", 0, msg);
    let facts = response_facts_of("bot:a", "t1", &scope, &memo_key, &val).unwrap();
    reg.seal(facts, Some(0.02));

    let moved_key = memo_key_for_dispatch("aiden_bot_d2", "stream", None, None);
    let memos_moved = HashMap::from([(moved_key, val.clone())]);
    assert_eq!(reconcile_bot_execution_responses("bot:a", "t1", &scope, &memos_moved, &*reg).await.unwrap(), 0);
    let memos_retargeted = HashMap::from([(memo_key, val)]);
    assert_eq!(reconcile_bot_execution_responses("bot:a", "t2", &scope, &memos_retargeted, &*reg).await.unwrap(), 0);
}

/// rust-only: two jobs never share a poll memo
#[tokio::test]
async fn two_jobs_never_share_a_poll_memo() {
    let k1 = memo_key_for_dispatch("aiden_bot_job1", "poll", Some(10), Some(1));
    let k2 = memo_key_for_dispatch("aiden_bot_job2", "poll", Some(10), Some(1));
    assert_ne!(k1, k2);
}

/// rust-only: a sealed response cannot move to another Bot
#[tokio::test]
async fn a_sealed_response_cannot_move_to_another_bot() {
    let reg = SealedResponseRegistry::new();
    let scope = uuid::Uuid::new_v4().to_string();
    let msg = msg_with_cost("answer", 0.05, StopReason::Stop);
    let (memo_key, val) = sealed_receipt_entry("bot:a", "t1", &scope, "c1", "r1", "aiden_bot_d1", "op1", "fp1", 0, msg);
    let facts = response_facts_of("bot:a", "t1", &scope, &memo_key, &val).unwrap();
    reg.seal(facts, Some(0.05));
    let memos = HashMap::from([(memo_key, val)]);
    assert_eq!(reconcile_bot_execution_responses("bot:other", "t1", &scope, &memos, &*reg).await.unwrap(), 0);
}

/// rust-only: a send whose model is refused submits nothing, and the same request runs once it is allowed
#[tokio::test]
async fn a_send_whose_model_is_refused_submits_nothing_and_the_same_request_runs_once_it_is_allowed() {
    let profile = tempfile::tempdir().unwrap();
    let allow = Arc::new(AtomicBool::new(false));
    let allow_c = Arc::clone(&allow);
    let faux = FauxModels::new(vec![msg_with_cost("admitted!", 0.01, StopReason::Stop)]);
    let s = create_bot_session_service(BotSessionServiceOptions {
        profile_dir: profile.path().to_path_buf(),
        config_dir: None,
        service_dir: None,
        models: Arc::new(move |_| faux.clone() as Arc<dyn DurableModelProvider>),
        build_registry: None,
        resolve_model: Arc::new(move |_| {
            let ok = allow_c.load(Ordering::SeqCst);
            Box::pin(async move {
                if ok {
                    Ok(Some(DurableModelRef { provider: "faux".to_owned(), model_id: "faux-1".to_owned() }))
                } else {
                    Err("Model not admitted".to_owned())
                }
            })
        }),
        known_bot_ids: None,
        after_paused: vec![],
        delete_effects: vec![],
        on_pause_error: None,
        on_deleted: None,
        now: None,
    })
    .unwrap();
    let mut req = BotSendInput::new("hello");
    req.request_id = Some("admit-1".to_owned());
    assert!(s.send("bot:a", req.clone()).await.is_err());
    assert!(s.submission_for_request("bot:a", "admit-1").await.unwrap().is_none());

    allow.store(true, Ordering::SeqCst);
    let sent = s.send("bot:a", req).await.unwrap();
    assert!(!sent.deduped);
    s.await_reply("bot:a", &sent.submission_id, BotSignal::new()).await.unwrap();
    let _ = Duration::from_millis(1);
    s.shutdown().await.unwrap();
}
