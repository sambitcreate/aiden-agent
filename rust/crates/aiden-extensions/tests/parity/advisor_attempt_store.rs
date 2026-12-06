//! port-of: main/services/advisor-attempt-store.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_extensions::advisor::{
    AdvisorAttemptFailure, AdvisorAttemptJournal, AdvisorAttemptState, AdvisorAttemptStore,
};

/// ts: advisor attempt journal reconciles prepared and dispatched calls without replay
#[tokio::test]
async fn advisor_attempt_journal_reconciles_prepared_and_dispatched_calls_without_replay() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicU64::new(100));
    let clk1 = clock.clone();
    let first = AdvisorAttemptStore::new(
        dir.path().to_path_buf(),
        None,
        Some(Arc::new(move || clk1.load(Ordering::Acquire) as f64)),
    );
    first.initialize().await.unwrap();
    first.prepare("prepared", "provider", "model").await.unwrap();
    first.prepare("dispatched", "provider", "model").await.unwrap();
    first.mark_dispatch_started("dispatched").await.unwrap();

    clock.store(200, Ordering::Release);
    let clk2 = clock.clone();
    let restarted = AdvisorAttemptStore::new(
        dir.path().to_path_buf(),
        None,
        Some(Arc::new(move || clk2.load(Ordering::Acquire) as f64)),
    );
    restarted.initialize().await.unwrap();
    let attempts = restarted.list().await.unwrap();
    assert_eq!(
        attempts.iter().find(|a| a.attempt_id == "prepared").map(|a| a.state),
        Some(AdvisorAttemptState::Cancelled),
    );
    assert_eq!(
        attempts.iter().find(|a| a.attempt_id == "dispatched").map(|a| a.state),
        Some(AdvisorAttemptState::Unknown),
    );
    assert!(attempts.iter().all(|a| !a.usage_recorded));
}

/// ts: advisor attempt journal enforces ordered settlement and usage evidence
#[tokio::test]
async fn advisor_attempt_journal_enforces_ordered_settlement_and_usage_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let store = AdvisorAttemptStore::new(dir.path().to_path_buf(), None, Some(Arc::new(|| 100.0)));
    store.initialize().await.unwrap();
    store.prepare("attempt", "provider", "model").await.unwrap();
    let err = store.settle("attempt", AdvisorAttemptState::Completed, AdvisorAttemptFailure::None).await.unwrap_err();
    assert!(err.contains("dispatch evidence"));
    store.mark_dispatch_started("attempt").await.unwrap();
    store.settle("attempt", AdvisorAttemptState::Completed, AdvisorAttemptFailure::None).await.unwrap();
    store.mark_usage_recorded("attempt").await.unwrap();
    assert!(store.list().await.unwrap()[0].usage_recorded);
}
