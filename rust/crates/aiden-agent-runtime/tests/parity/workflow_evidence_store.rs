//! port-of: main/services/workflow-evidence-store.test.ts

use std::collections::{BTreeSet, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_agent_core::CancelSignal;
use aiden_agent_runtime::effects::EffectStore;
use aiden_agent_runtime::verification::{
    HostObservation, HostVerificationCheck, PiVerificationStore, VerificationKind, VerificationReceipt,
    VerificationResult, verification_snapshot,
};
use aiden_agent_runtime::workflow_evidence::{
    WORKFLOW_EVIDENCE_FILE, WorkflowBundleInspection, WorkflowConfidence, WorkflowEvidenceBundle,
    WorkflowEvidenceCheck, WorkflowEvidenceStore, WorkflowLessonOutcome, WorkflowLessonRecord, WorkflowLimitation,
    WorkflowObservation, WorkflowReview, WorkflowSnapshotReader,
};
use aiden_core::FakeClock;
use aiden_json::{Value, json};
use aiden_tools::tool_output_store::tool_output_scope_str;
use tokio::sync::Notify;

const DAY: i64 = 86_400_000;
const NEEDS_EVIDENCE: &str = "current host-observed";

fn scope() -> String {
    tool_output_scope_str("workspace-authority")
}

fn component() -> Value {
    json!({ "id": "protected-task-adapter", "version": "v2" })
}

fn proposal() -> Value {
    json!({
        "applicability": "When resuming a durable plan",
        "operation": "Read the existing checkpoint before updating its status.",
        "limitations": ["The six fixtures do not establish live-model gains."],
    })
}

fn input() -> Value {
    json!({
        "requestId": "request-1", "lessonId": "lesson-1", "bundleId": "bundle-1",
        "outcome": "candidate", "proposal": proposal(),
    })
}

/// `{ ...base, ...changes }`; a null change removes the field.
fn with(base: Value, changes: Value) -> Value {
    let mut base = base;
    let Value::Object(changes) = changes else { panic!("changes must be an object") };
    let object = base.as_object_mut().unwrap();
    for (key, value) in changes.iter() {
        if value.is_null() {
            object.remove(key);
        } else {
            object.insert(key.clone(), value.clone());
        }
    }
    base
}

fn capture_input(bundle_id: &str, check_ids: &[&str]) -> Value {
    let ids: Vec<Value> = check_ids.iter().map(|id| Value::from(*id)).collect();
    with(
        json!({ "bundleId": bundle_id, "workflowId": "workflow", "component": component() }),
        json!({ "checkIds": Value::Array(ids) }),
    )
}

fn refused<T: std::fmt::Debug>(result: Result<T, String>, pattern: &str) {
    let error = result.expect_err("the store must refuse this");
    assert!(error.contains(pattern), "{error:?} should contain {pattern:?}");
}

struct Fixture {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    verification: Arc<PiVerificationStore>,
    store: WorkflowEvidenceStore,
    artifact: Arc<Mutex<String>>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(FakeClock::new(1_000));
        let verification = Arc::new(PiVerificationStore::open(dir.path(), clock.clone()));
        let store = WorkflowEvidenceStore::open(Arc::clone(&verification), dir.path(), clock.clone());
        Self { dir, clock, verification, store, artifact: Arc::new(Mutex::new("actual solution".to_owned())) }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn snapshot(&self) -> WorkflowSnapshotReader {
        let artifact = Arc::clone(&self.artifact);
        Arc::new(move |_, _| {
            let digest = verification_snapshot(artifact.lock().unwrap().as_bytes());
            Box::pin(async move { Ok(digest) })
        })
    }

    fn edit(&self) {
        self.artifact.lock().unwrap().push_str(" edited");
    }

    async fn observe(
        &self,
        check_id: &str,
        kind: VerificationKind,
        result: VerificationResult,
        evidence: Option<&'static str>,
    ) -> VerificationReceipt {
        observe(&self.verification, "chat", &self.artifact, check_id, kind, result, evidence).await
    }

    async fn check(&self) -> VerificationReceipt {
        let evidence = Some("SECRET raw evaluation observation");
        self.observe("predicate", VerificationKind::TaskPredicate, VerificationResult::Passed, evidence).await
    }

    async fn try_capture(&self, input: Value) -> Result<WorkflowEvidenceBundle, String> {
        self.store.capture("chat", &scope(), &input, self.snapshot(), None).await
    }

    async fn capture(&self, bundle_id: &str, check_ids: &[&str]) -> WorkflowEvidenceBundle {
        self.try_capture(capture_input(bundle_id, check_ids)).await.unwrap()
    }

    async fn capture_default(&self) -> WorkflowEvidenceBundle {
        self.capture("bundle-1", &["predicate"]).await
    }

    async fn propose(&self, input: Value) -> Result<WorkflowLessonRecord, String> {
        self.store.propose("chat", &scope(), &input, self.snapshot(), None).await
    }

    async fn inspect(&self, bundle_id: &str) -> Result<WorkflowBundleInspection, String> {
        self.store.inspect("chat", &scope(), bundle_id, &self.snapshot(), None).await
    }

    async fn withdraw(&self, expected: &str, request: &str) -> Result<WorkflowLessonRecord, String> {
        self.store.withdraw("chat", &scope(), "lesson-1", expected, request).await
    }

    /// The same files read by a new process at `now`.
    fn restart(&self, now: i64) -> WorkflowEvidenceStore {
        let clock = Arc::new(FakeClock::new(now));
        let verification = Arc::new(PiVerificationStore::open(self.root(), clock.clone()));
        WorkflowEvidenceStore::open(verification, self.root(), clock)
    }
}

async fn observe(
    verification: &PiVerificationStore,
    chat_id: &str,
    artifact: &Arc<Mutex<String>>,
    check_id: &str,
    kind: VerificationKind,
    result: VerificationResult,
    evidence: Option<&'static str>,
) -> VerificationReceipt {
    let artifact = Arc::clone(artifact);
    let check = HostVerificationCheck {
        check_id: check_id.to_owned(),
        run_id: "run".to_owned(),
        turn_id: "turn".to_owned(),
        artifact_id: "solution".to_owned(),
        kind,
        snapshot: Arc::new(move || {
            let digest = verification_snapshot(artifact.lock().unwrap().as_bytes());
            Box::pin(async move { Ok(digest) })
        }),
        observe: Box::new(move |_| {
            Box::pin(async move { Ok(HostObservation { result, evidence: evidence.map(str::to_owned) }) })
        }),
    };
    verification.check(chat_id, &scope(), check, None).await.unwrap()
}

/// ts: private host evidence and tentative lessons survive restart without copying raw output
#[tokio::test]
async fn private_evidence_and_tentative_lessons_survive_restart_without_raw_output() {
    let f = Fixture::new();
    let receipt = f.check().await;
    let bundle = f.capture_default().await;
    assert_eq!(
        bundle.checks,
        [WorkflowEvidenceCheck {
            check_id: "predicate".to_owned(),
            receipt_digest: Some(verification_snapshot(&serde_json::to_vec(&receipt).unwrap())),
            run_id: Some("run".to_owned()),
            artifact_id: Some("solution".to_owned()),
            snapshot: Some(receipt.snapshot.clone()),
            observation: WorkflowObservation::Current,
        }]
    );
    assert_eq!(f.capture_default().await, bundle);

    let mut record = f.propose(input()).await.unwrap();
    assert_eq!(record.confidence, WorkflowConfidence::Tentative);
    assert_eq!(record.review, WorkflowReview::Pending);
    assert_eq!(record.limitations, [WorkflowLimitation::SelectionIsNotCausation, WorkflowLimitation::NotAdopted]);
    assert_eq!(f.propose(input()).await.unwrap(), record);

    let restarted = f.restart(1_000);
    let listed = restarted.list("chat", &scope()).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].record, record);
    assert!(!listed[0].expired);
    assert!(restarted.list("other-chat", &scope()).unwrap().is_empty());
    assert!(restarted.list("chat", &tool_output_scope_str("revoked")).unwrap().is_empty());
    refused(restarted.inspect("other-chat", &scope(), &bundle.bundle_id, &f.snapshot(), None).await, "unavailable");

    let path = f.root().join(WORKFLOW_EVIDENCE_FILE);
    let bytes = std::fs::read_to_string(&path).unwrap();
    assert!(!bytes.contains("SECRET"));
    assert!(!bytes.contains("workspace-authority"));
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);

    record.proposal.as_mut().unwrap().operation = "Caller mutates returned copy".to_owned();
    let kept = f.store.list("chat", &scope()).unwrap().remove(0).record.proposal.unwrap();
    assert_eq!(Some(kept.operation.as_str()), proposal().as_object().unwrap().get("operation").unwrap().as_str());
}

/// ts: command success, lifecycle, failed predicates and missing checks cannot support lesson candidates
#[tokio::test]
async fn only_passed_artifact_or_task_checks_support_candidates() {
    let f = Fixture::new();
    for (check_id, kind, result) in [
        ("command", VerificationKind::ToolExecution, VerificationResult::Passed),
        ("ended", VerificationKind::ResponseEnded, VerificationResult::Passed),
        ("failed", VerificationKind::TaskPredicate, VerificationResult::Failed),
        ("skipped", VerificationKind::TaskPredicate, VerificationResult::NotRun),
        ("unknown", VerificationKind::ArtifactCheck, VerificationResult::Inconclusive),
    ] {
        f.observe(check_id, kind, result, Some("host result")).await;
        f.capture(check_id, &[check_id]).await;
        refused(f.propose(with(input(), json!({ "bundleId": check_id }))).await, NEEDS_EVIDENCE);
    }
    f.capture("missing", &["no-such-check"]).await;
    refused(f.propose(with(input(), json!({ "bundleId": "missing" }))).await, NEEDS_EVIDENCE);

    let abstention = f
        .propose(json!({ "requestId": "none", "lessonId": "none", "bundleId": "missing", "outcome": "no_lesson" }))
        .await
        .unwrap();
    assert_eq!(abstention.confidence, WorkflowConfidence::Unassessed);
    assert_eq!(abstention.proposal, None);

    f.check().await;
    f.capture("mixed", &["predicate", "failed"]).await;
    refused(f.propose(with(input(), json!({ "bundleId": "mixed" }))).await, NEEDS_EVIDENCE);
    let conflicting = f
        .propose(json!({
            "requestId": "conflict", "lessonId": "conflict", "bundleId": "mixed", "outcome": "conflicting_evidence",
        }))
        .await
        .unwrap();
    assert_eq!(conflicting.outcome, WorkflowLessonOutcome::ConflictingEvidence);
    assert_eq!(conflicting.proposal, None);
}

/// ts: captured evidence must still match the actual artifact and retained host observation
#[tokio::test]
async fn captured_evidence_must_still_match_the_artifact_and_observation() {
    let f = Fixture::new();
    f.check().await;
    f.capture_default().await;
    f.edit();
    let inspected = f.inspect("bundle-1").await.unwrap();
    assert!(inspected.supporting_checks.is_empty());
    assert_eq!(inspected.checks[0].observation, WorkflowObservation::Stale);
    refused(f.propose(input()).await, NEEDS_EVIDENCE);
    let not_a_digest: WorkflowSnapshotReader = Arc::new(|_, _| Box::pin(async { Ok("not-a-digest".to_owned()) }));
    refused(f.store.propose("chat", &scope(), &input(), not_a_digest, None).await, NEEDS_EVIDENCE);

    let expired = Fixture::new();
    expired.check().await;
    expired.capture_default().await;
    expired.clock.set_now_ms(8 * DAY);
    assert!(expired.inspect("bundle-1").await.unwrap().expired);
    refused(expired.propose(input()).await, "expired");

    let absent = Fixture::new();
    absent.capture_default().await;
    absent.check().await;
    assert!(absent.inspect("bundle-1").await.unwrap().supporting_checks.is_empty());
    refused(absent.propose(input()).await, NEEDS_EVIDENCE);

    let forgotten = Fixture::new();
    forgotten.check().await;
    forgotten.capture_default().await;
    forgotten.verification.delete_by_chat("chat").unwrap();
    refused(forgotten.propose(input()).await, NEEDS_EVIDENCE);
}

/// ts: missing retained evidence is explicit even when the check itself passed
#[tokio::test]
async fn missing_retained_evidence_is_explicit() {
    let f = Fixture::new();
    f.observe("predicate", VerificationKind::TaskPredicate, VerificationResult::Passed, None).await;
    let bundle = f.capture_default().await;
    assert_eq!(bundle.checks[0].observation, WorkflowObservation::EvidenceMissing);
    refused(f.propose(input()).await, NEEDS_EVIDENCE);
}

/// ts: lesson revision, rollback lineage and withdrawal are scoped immutable draft history
#[tokio::test]
async fn revisions_rollback_and_withdrawal_are_immutable_history() {
    let f = Fixture::new();
    f.check().await;
    f.capture_default().await;
    let original = f.propose(input()).await.unwrap();
    let revised = f
        .propose(with(
            input(),
            json!({
                "requestId": "revision-2", "previousRecordId": original.record_id.as_str(),
                "outcome": "no_lesson", "proposal": null,
            }),
        ))
        .await
        .unwrap();
    assert_eq!(revised.revision, 2);
    assert_eq!(revised.previous_record_id.as_ref(), Some(&original.record_id));

    let rollback = f
        .propose(with(
            input(),
            json!({
                "requestId": "rollback-draft", "previousRecordId": revised.record_id.as_str(),
                "rollbackOfRecordId": original.record_id.as_str(),
            }),
        ))
        .await
        .unwrap();
    assert_eq!(rollback.rollback_of_record_id.as_ref(), Some(&original.record_id));
    assert_eq!(rollback.review, WorkflowReview::Pending);
    let stale = json!({ "requestId": "stale", "previousRecordId": original.record_id.as_str() });
    refused(f.propose(with(input(), stale)).await, "lineage changed");
    let forged = json!({
        "requestId": "forged-rollback", "previousRecordId": rollback.record_id.as_str(),
        "rollbackOfRecordId": "unknown-record",
    });
    refused(f.propose(with(input(), forged)).await, "rollback lineage");

    let withdrawn = f.withdraw(&rollback.record_id, "withdraw-1").await.unwrap();
    assert_eq!(withdrawn.revision, 4);
    assert_eq!(withdrawn.review, WorkflowReview::Withdrawn);
    assert_eq!(withdrawn.proposal, None);
    assert_eq!(f.withdraw(&rollback.record_id, "withdraw-1").await.unwrap(), withdrawn);
    refused(f.withdraw(&rollback.record_id, "withdraw-2").await, "lineage changed");
    let listed = f.store.list("chat", &scope()).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].record, withdrawn);
    assert!(!listed[0].expired);
    assert_eq!(f.restart(1_000).list("chat", &scope()).unwrap()[0].record.revision, 4);
}

/// ts: untrusted proposal fields never authorize adoption, inflate confidence or forge receipts
#[tokio::test]
async fn untrusted_fields_never_authorize_adoption_or_forge_receipts() {
    let f = Fixture::new();
    f.check().await;
    f.capture_default().await;
    for extra in [
        json!({ "adopted": true }),
        json!({ "confidence": "high" }),
        json!({ "permissions": ["network"] }),
        json!({ "evidence": { "result": "passed" } }),
    ] {
        refused(f.propose(with(input(), extra)).await, "Invalid");
    }
    let forged = with(capture_input("forged", &["forged"]), json!({ "receipt": { "result": "passed" } }));
    refused(f.try_capture(forged).await, "Invalid");
    let long = with(proposal(), json!({ "operation": "é".repeat(1_025) }));
    refused(f.propose(with(input(), json!({ "proposal": long }))).await, "Invalid");
    let many = with(proposal(), json!({ "limitations": Value::Array(vec![Value::from("too many"); 9]) }));
    refused(f.propose(with(input(), json!({ "proposal": many }))).await, "Invalid");
    refused(f.try_capture(capture_input("duplicates", &["predicate", "predicate"])).await, "Invalid");
    let ids: Vec<String> = (0..17).map(|index| format!("check-{index}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    refused(f.try_capture(capture_input("oversized", &ids)).await, "Invalid");
    let request = capture_input("bad-scope", &["predicate"]);
    refused(f.store.capture("chat", "not-an-authority-scope", &request, f.snapshot(), None).await, "scope");
    let other = with(capture_input("bundle-1", &["predicate"]), json!({ "workflowId": "different-workflow" }));
    refused(f.try_capture(other).await, "identity reused");

    let record = f.propose(input()).await.unwrap();
    let altered = with(proposal(), json!({ "operation": "Altered request" }));
    refused(f.propose(with(input(), json!({ "proposal": altered }))).await, "identity reused");
    assert_eq!(f.store.list("chat", &scope()).unwrap()[0].record.record_id, record.record_id);
}

/// ts: bounded stores reject excess active history and reclaim expired bundles
#[tokio::test]
async fn bounded_stores_reject_excess_and_reclaim_expired_bundles() {
    let f = Fixture::new();
    for index in 0..64 {
        f.capture(&format!("bundle-{index}"), &["predicate"]).await;
    }
    refused(f.try_capture(capture_input("overflow", &["predicate"])).await, "capacity");
    f.clock.set_now_ms(8 * DAY);
    assert_eq!(f.capture("after-expiry", &["predicate"]).await.bundle_id, "after-expiry");
    refused(f.inspect("bundle-0").await, "unavailable");
}

/// ts: withdrawal after expiry retains immutable bundle and rollback history until the chain expires
#[tokio::test]
async fn late_withdrawal_retains_its_history_until_the_chain_expires() {
    let f = Fixture::new();
    f.check().await;
    let original_bundle = f.capture_default().await;
    let original = f.propose(input()).await.unwrap();
    f.clock.set_now_ms(8 * DAY);
    let withdrawn = f.withdraw(&original.record_id, "late-withdrawal").await.unwrap();
    assert_eq!(withdrawn.previous_record_id.as_ref(), Some(&original.record_id));
    f.capture("fresh-bundle", &["predicate"]).await;
    assert_eq!(f.capture_default().await, original_bundle);
    assert!(f.inspect("bundle-1").await.unwrap().expired);
    assert_eq!(f.restart(8 * DAY).list("chat", &scope()).unwrap()[0].record.record_id, withdrawn.record_id);

    f.clock.set_now_ms(16 * DAY);
    f.capture("after-chain-expiry", &["predicate"]).await;
    assert!(f.store.list("chat", &scope()).unwrap().is_empty());
    refused(f.inspect("bundle-1").await, "unavailable");
}

/// ts: cancelled and deleted in-flight capture cannot republish private evidence
#[tokio::test]
async fn cancelled_and_deleted_captures_cannot_republish() {
    for action in ["cancel", "delete", "reconcile"] {
        let f = Fixture::new();
        f.check().await;
        let cancellation = CancelSignal::new();
        let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let paused: WorkflowSnapshotReader = {
            let (entered, release, snapshot) = (Arc::clone(&entered), Arc::clone(&release), f.snapshot());
            Arc::new(move |artifact, signal| {
                let (entered, release, snapshot) = (Arc::clone(&entered), Arc::clone(&release), Arc::clone(&snapshot));
                Box::pin(async move {
                    entered.notify_one();
                    release.notified().await;
                    snapshot(artifact, signal).await
                })
            })
        };
        let (scope, request) = (scope(), capture_input("bundle-1", &["predicate"]));
        let capturing = f.store.capture("chat", &scope, &request, paused, Some(cancellation.clone()));
        let interfering = async {
            entered.notified().await;
            match action {
                "cancel" => cancellation.cancel(),
                "delete" => f.store.delete_by_chat("chat").unwrap(),
                _ => f.store.reconcile_chats(&HashSet::new()).unwrap(),
            }
            release.notify_one();
        };
        let (captured, ()) = tokio::join!(capturing, interfering);
        let error = captured.expect_err("the capture lost its authority");
        assert!(error.contains("cancelled") || error.contains("no longer active"), "{action}: {error}");
        assert!(f.restart(1_000).list("chat", &scope).unwrap().is_empty());
        let file = std::fs::read_to_string(f.root().join(WORKFLOW_EVIDENCE_FILE)).unwrap_or_default();
        assert!(!file.contains("bundle-1"), "{action} left the bundle on disk");
    }
}

/// ts: unsupported, malformed and conflicting durable history fails closed without overwriting
#[tokio::test]
async fn unsupported_history_fails_closed_without_overwriting() {
    let f = Fixture::new();
    f.check().await;
    f.capture_default().await;
    f.propose(input()).await.unwrap();
    let path = f.root().join(WORKFLOW_EVIDENCE_FILE);
    let source = aiden_json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut lineage = source.clone();
    let lesson = lineage.as_object_mut().unwrap().get_mut("lessons").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .get_mut("value")
        .unwrap()
        .as_object_mut()
        .unwrap();
    lesson.insert("previousRecordId", Value::from("unavailable"));
    lesson.insert("revision", json!(2));
    for corrupt in [
        "{bad json".to_owned(),
        aiden_json::to_string(&with(source.clone(), json!({ "version": 2 }))),
        aiden_json::to_string(&lineage),
        aiden_json::to_string(&with(source.clone(), json!({ "executable": true }))),
    ] {
        std::fs::write(&path, &corrupt).unwrap();
        let restarted = f.restart(1_000);
        refused(restarted.list("chat", &scope()), "unreadable");
        let request = capture_input("new", &["predicate"]);
        refused(restarted.capture("chat", &scope(), &request, f.snapshot(), None).await, "unreadable");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), corrupt);
    }
}

/// ts: runtime chat deletion and orphan reconciliation also remove private workflow records
#[tokio::test]
async fn runtime_chat_deletion_and_reconciliation_remove_workflow_records() {
    for action in ["delete", "reconcile"] {
        let f = Fixture::new();
        let open = || {
            let effects = EffectStore::new(f.root(), Arc::new(FakeClock::new(1_000)));
            effects.initialize().unwrap();
            effects
        };
        let effects = open();
        for chat_id in ["chat", "kept-chat"] {
            let (kind, passed) = (VerificationKind::TaskPredicate, VerificationResult::Passed);
            let evidence = Some("host predicate");
            observe(effects.verification(), chat_id, &f.artifact, "predicate", kind, passed, evidence).await;
            let workflow = effects.workflow_evidence();
            let request = capture_input("bundle-1", &["predicate"]);
            workflow.capture(chat_id, &scope(), &request, f.snapshot(), None).await.unwrap();
            workflow.propose(chat_id, &scope(), &input(), f.snapshot(), None).await.unwrap();
        }
        if action == "delete" {
            effects.delete_chat("chat").unwrap();
        } else {
            effects.reconcile_chats(&BTreeSet::from(["kept-chat".to_owned()])).unwrap();
        }
        let restarted = open();
        assert!(restarted.workflow_evidence().list("chat", &scope()).unwrap().is_empty(), "{action}");
        assert_eq!(restarted.workflow_evidence().list("kept-chat", &scope()).unwrap().len(), 1, "{action}");
        assert!(restarted.verification().list("chat", &scope()).unwrap().is_empty(), "{action}");
    }
}
