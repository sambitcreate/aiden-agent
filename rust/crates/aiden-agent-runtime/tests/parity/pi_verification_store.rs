//! port-of: main/services/pi-verification-store.test.ts

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::CancelSignal;
use aiden_agent_runtime::verification::{
    EvidenceState, HostObservation, HostObserver, HostVerificationCheck, PiVerificationStore, VerificationKind,
    VerificationLimitation, VerificationResult, verification_snapshot,
};
use aiden_core::{Clock, FakeClock};
use aiden_tools::tool_output_store::{ToolOutputStore, tool_output_scope_str};
use tokio::sync::Notify;

const RECEIPTS: &str = "pi-verification-receipts.json";
const EVIDENCE: &str = "pi-verification-evidence.json";
const EVIDENCE_INDEX: &str = "pi-verification-evidence-v2.json";

fn scope() -> String {
    tool_output_scope_str("authority")
}

fn clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::new(1_000_000))
}

fn store(root: &Path) -> Arc<PiVerificationStore> {
    Arc::new(PiVerificationStore::open(root, clock()))
}

fn saw(result: VerificationResult, evidence: Option<&str>) -> Result<HostObservation, String> {
    Ok(HostObservation { result, evidence: evidence.map(str::to_owned) })
}

fn observes(seen: Result<HostObservation, String>) -> HostObserver {
    Box::new(move |_| Box::pin(async move { seen }))
}

fn check(check_id: &str, observe: HostObserver) -> HostVerificationCheck {
    HostVerificationCheck {
        check_id: check_id.to_owned(),
        run_id: "run-1".to_owned(),
        turn_id: "turn-1".to_owned(),
        artifact_id: "artifact-1".to_owned(),
        kind: VerificationKind::TaskPredicate,
        snapshot: Arc::new(|| Box::pin(async { Ok(verification_snapshot(b"actual bytes")) })),
        observe,
    }
}

fn passes() -> HostObserver {
    observes(saw(VerificationResult::Passed, Some("private output")))
}

/// An observer that says when it entered and waits to be released.
fn held(entered: &Arc<Notify>, release: &Arc<Notify>, evidence: Option<&'static str>) -> HostObserver {
    let (entered, release) = (Arc::clone(entered), Arc::clone(release));
    Box::new(move |_| {
        Box::pin(async move {
            entered.notify_one();
            release.notified().await;
            saw(VerificationResult::Passed, evidence)
        })
    })
}

fn read(root: &Path, file: &str) -> String {
    std::fs::read_to_string(root.join(file)).unwrap()
}

/// ts: host observations survive restart, remain scoped, and duplicates never run twice
#[tokio::test]
async fn host_observations_survive_restart_and_duplicates_never_run_twice() {
    let root = tempfile::tempdir().unwrap();
    let (root, scope) = (root.path(), scope());
    let first = store(root);
    let runs = Arc::new(AtomicUsize::new(0));
    let spec = || {
        let runs = Arc::clone(&runs);
        check(
            "check-1",
            Box::new(move |_| {
                Box::pin(async move {
                    runs.fetch_add(1, Ordering::SeqCst);
                    saw(VerificationResult::Passed, Some("SECRET raw command output"))
                })
            }),
        )
    };
    let (receipt, duplicate) =
        tokio::join!(first.check("chat", &scope, spec(), None), first.check("chat", &scope, spec(), None));
    let receipt = receipt.unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!(receipt, duplicate.unwrap());
    assert_eq!(receipt.result, VerificationResult::Passed);
    assert!(first.read_evidence("chat", &scope, &receipt.check_id).unwrap().contains("SECRET raw command output"));
    assert!(first.read_evidence("other-chat", &scope, &receipt.check_id).unwrap_err().contains("unavailable"));
    assert!(first.inspect("chat", &scope, &receipt, &verification_snapshot(b"edited bytes")).unwrap().stale);
    let restarted = store(root);
    assert_eq!(restarted.list("chat", &scope).unwrap(), std::slice::from_ref(&receipt));
    assert_eq!(restarted.list("other-chat", &scope).unwrap(), []);
    assert_eq!(restarted.list("chat", &tool_output_scope_str("revoked")).unwrap(), []);
    let inspected = |store: &PiVerificationStore| store.inspect("chat", &scope, &receipt, &receipt.snapshot).unwrap();
    assert_eq!(inspected(&restarted).evidence, EvidenceState::Available);
    assert!(!read(root, RECEIPTS).contains("SECRET"));
    let (dir, time) = (root.to_path_buf(), clock());
    ToolOutputStore::new(
        Arc::new(move || dir.clone()),
        Arc::new(move || time.now_ms()),
        Some(EVIDENCE),
        Arc::new(aiden_core::RandomIds),
    )
    .delete_by_chat("chat")
    .unwrap();
    assert_eq!(inspected(&store(root)).evidence, EvidenceState::Missing);
    restarted.delete_by_chat("chat").unwrap();
    assert_eq!(restarted.list("chat", &scope).unwrap(), []);
}

/// ts: failed, not-run, cancelled, observer failure and changing artifacts have distinct evidence
#[tokio::test]
async fn each_unfinished_outcome_has_distinct_evidence() {
    let root = tempfile::tempdir().unwrap();
    let scope = scope();
    let store = store(root.path());
    let failed = observes(saw(VerificationResult::Failed, None));
    let failed = store.check("chat", &scope, check("check-1", failed), None).await.unwrap();
    assert_eq!(failed.result, VerificationResult::Failed);
    assert_eq!(store.inspect("chat", &scope, &failed, &failed.snapshot).unwrap().evidence, EvidenceState::NotRetained);

    let invoked = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&invoked);
    let observe: HostObserver = Box::new(move |_| {
        seen.store(true, Ordering::SeqCst);
        Box::pin(async { saw(VerificationResult::Passed, None) })
    });
    let cancel = CancelSignal::new();
    cancel.cancel();
    let skipped = store.check("chat", &scope, check("skip", observe), Some(cancel)).await.unwrap();
    assert!(!invoked.load(Ordering::SeqCst));
    assert_eq!(skipped.result, VerificationResult::NotRun);
    assert_eq!(skipped.limitations, [VerificationLimitation::Cancelled]);

    let broken = observes(Err("private secret".to_owned()));
    let errored = store.check("chat", &scope, check("error", broken), None).await.unwrap();
    assert_eq!(errored.result, VerificationResult::Inconclusive);
    assert_eq!(errored.limitations, [VerificationLimitation::ObserverFailed]);

    let bytes = Arc::new(Mutex::new("before"));
    let (hashed, edited) = (Arc::clone(&bytes), Arc::clone(&bytes));
    let edit = HostVerificationCheck {
        snapshot: Arc::new(move || {
            let hash = verification_snapshot(hashed.lock().unwrap().as_bytes());
            Box::pin(async move { Ok(hash) })
        }),
        ..check(
            "edit",
            Box::new(move |_| {
                *edited.lock().unwrap() = "after";
                Box::pin(async { saw(VerificationResult::Passed, None) })
            }),
        )
    };
    let stale = store.check("chat", &scope, edit, None).await.unwrap();
    assert_eq!(stale.result, VerificationResult::Inconclusive);
    assert_eq!(stale.limitations, [VerificationLimitation::ArtifactChanged]);

    let during = CancelSignal::new();
    let abort = during.clone();
    let observe: HostObserver = Box::new(move |_| {
        abort.cancel();
        Box::pin(async { saw(VerificationResult::Passed, None) })
    });
    let interrupted = store.check("chat", &scope, check("during", observe), Some(during)).await.unwrap();
    assert_eq!(interrupted.result, VerificationResult::Inconclusive);
    assert_eq!(interrupted.limitations, [VerificationLimitation::Cancelled]);
}

/// ts: expired evidence and corrupt receipts fail closed
#[tokio::test]
async fn expired_evidence_and_corrupt_receipts_fail_closed() {
    let root = tempfile::tempdir().unwrap();
    let scope = scope();
    let now = clock();
    let store_then = PiVerificationStore::open(root.path(), now.clone());
    store_then.check("chat", &scope, check("check-1", passes()), None).await.unwrap();
    assert_eq!(store_then.list("chat", &scope).unwrap().len(), 1);
    now.advance(8 * 86_400_000);
    assert_eq!(store_then.list("chat", &scope).unwrap(), []);
    std::fs::write(root.path().join(RECEIPTS), r#"[{"result":"passed","version":999}]"#).unwrap();
    assert!(store(root.path()).list("chat", &scope).unwrap_err().contains("unreadable"));
}

/// ts: raw evidence is removed even when the receipt index is unreadable
#[tokio::test]
async fn raw_evidence_is_removed_even_when_the_receipt_index_is_unreadable() {
    type Delete = fn(&PiVerificationStore) -> Result<(), String>;
    let deletions: [Delete; 2] = [|store| store.delete_by_chat("chat"), |store| store.reconcile_chats(&HashSet::new())];
    for remove in deletions {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let secret = observes(saw(VerificationResult::Passed, Some("SECRET raw command output")));
        let receipt = store(root).check("chat", &scope(), check("check-1", secret), None).await.unwrap();
        let text = format!("pi-verification-evidence-blobs/{}.txt", receipt.evidence_handle.unwrap());
        assert!(read(root, &text).contains("SECRET"));
        assert!(!read(root, EVIDENCE_INDEX).contains("SECRET"));
        std::fs::write(root.join(RECEIPTS), "{not json").unwrap();
        assert!(remove(&store(root)).unwrap_err().contains("unreadable"));
        assert!(!root.join(text).exists());
        assert_eq!(aiden_json::parse(&read(root, EVIDENCE_INDEX)).unwrap(), aiden_json::json!([]));
        assert_eq!(read(root, RECEIPTS), "{not json");
    }
}

/// ts: deletion and orphan reconciliation revoke an in-flight observation publication
#[tokio::test]
async fn deletion_and_reconciliation_revoke_an_in_flight_publication() {
    for delete in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let store_now = store(dir.path());
        let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let running = {
            let store = Arc::clone(&store_now);
            let observe = held(&entered, &release, Some("private output"));
            tokio::spawn(async move { store.check("chat", &scope(), check("check-1", observe), None).await })
        };
        entered.notified().await;
        if delete {
            store_now.delete_by_chat("chat").unwrap();
        } else {
            store_now.reconcile_chats(&HashSet::new()).unwrap();
        }
        release.notify_one();
        assert!(running.await.unwrap().unwrap_err().contains("deleted"));
        assert_eq!(store(dir.path()).list("chat", &scope()).unwrap(), []);
        // The refused text was neither listed nor written.
        assert!(!dir.path().join(EVIDENCE_INDEX).exists());
        assert!(!dir.path().join("pi-verification-evidence-blobs").exists());
    }
}

/// ts: orphan reconciliation revokes queued checks before their first observation
#[tokio::test]
async fn orphan_reconciliation_revokes_queued_checks() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let scope = scope();
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let active = {
        let (store, scope) = (Arc::clone(&store), scope.clone());
        let observe = held(&entered, &release, None);
        tokio::spawn(async move { store.check("kept", &scope, check("check-1", observe), None).await })
    };
    entered.notified().await;
    let orphan_observed = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&orphan_observed);
    let observe: HostObserver = Box::new(move |_| {
        seen.store(true, Ordering::SeqCst);
        Box::pin(async { saw(VerificationResult::Passed, Some("private")) })
    });
    let orphan = store.check("orphan", &scope, check("check-1", observe), None);
    store.reconcile_chats(&HashSet::from(["kept".to_owned()])).unwrap();
    release.notify_one();
    active.await.unwrap().unwrap();
    assert!(orphan.await.unwrap_err().contains("deleted"));
    assert!(!orphan_observed.load(Ordering::SeqCst));
    assert_eq!(store.list("orphan", &scope).unwrap(), []);
    // Reconciliation must still permit an unrelated newly created chat later.
    let later = store.check("new-chat", &scope, check("check-1", passes()), None).await.unwrap();
    assert_eq!(later.result, VerificationResult::Passed);
}
