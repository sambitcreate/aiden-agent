//! port-of: main/services/design-canvas/app-frames/app-sw-origins.test.ts

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::app_frames::app_sw_origins::{
    APP_SW_ORIGINS_MAX, AppServiceWorkerOrigins, AppSwOriginsOptions, KeepOriginFn, SwStorageSession,
    create_app_service_worker_origins,
};
use aiden_design_canvas::app_frames::support::BoxFuture;
use tokio::sync::Notify;

type SwGate = (String, Arc<Notify>, Arc<Notify>);

#[derive(Default)]
struct FakeSwSession {
    cleared: Mutex<Vec<String>>,
    fail_origins: Mutex<HashSet<String>>,
    gate: Mutex<Option<SwGate>>,
}

impl FakeSwSession {
    fn cleared(&self) -> Vec<String> {
        self.cleared.lock().unwrap().clone()
    }
}

impl SwStorageSession for FakeSwSession {
    fn clear_storage_data<'a>(
        &'a self,
        origin: &'a str,
        _storages: &'a [&'a str],
    ) -> BoxFuture<'a, Result<(), String>> {
        let should_fail = self.fail_origins.lock().unwrap().contains(origin);
        let gate_opt = self.gate.lock().unwrap().as_ref().and_then(|(target, entered, release)| {
            (target == origin).then(|| (Arc::clone(entered), Arc::clone(release)))
        });
        let origin_owned = origin.to_owned();
        if gate_opt.is_none() {
            if should_fail {
                return Box::pin(async move { Err(format!("clear failed for {origin_owned}")) });
            }
            self.cleared.lock().unwrap().push(origin_owned);
            return Box::pin(async { Ok(()) });
        }
        let (entered, release) = gate_opt.unwrap();
        if !should_fail {
            self.cleared.lock().unwrap().push(origin_owned);
        }
        Box::pin(async move {
            entered.notify_waiters();
            release.notified().await;
            if should_fail { Err("clear failed".to_owned()) } else { Ok(()) }
        })
    }
}

/// ts: remember keeps loopback origins only, canonical and without paths, newest last
#[tokio::test]
async fn remember_keeps_canonical_loopback_newest_last() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sw-origins.json");
    let session = Arc::new(FakeSwSession::default());
    let store = create_app_service_worker_origins(AppSwOriginsOptions {
        file: file.clone(),
        session: session.clone(),
        log: None,
    });

    store.remember("http://127.0.0.1:4173/pricing?x=1".to_owned(), None).await.unwrap();
    store.remember("https://example.com/foo".to_owned(), None).await.unwrap();
    store.remember("http://LOCALHOST:3000/a".to_owned(), None).await.unwrap();
    store.remember("http://127.0.0.1:4173/other".to_owned(), None).await.unwrap();

    assert_eq!(store.list().await, vec!["http://localhost:3000", "http://127.0.0.1:4173"]);
}

/// ts: a loopback page on the default port is remembered and cleared, written with or without :80
#[tokio::test]
async fn loopback_default_port_80_remembered_and_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sw-origins.json");
    let session = Arc::new(FakeSwSession::default());
    let store = create_app_service_worker_origins(AppSwOriginsOptions {
        file: file.clone(),
        session: session.clone(),
        log: None,
    });

    store.remember("http://127.0.0.1:80/app".to_owned(), None).await.unwrap();
    store.remember("http://localhost/home".to_owned(), None).await.unwrap();
    store.clear(None, None).await.unwrap();

    assert_eq!(session.cleared(), vec!["http://127.0.0.1", "http://localhost"]);
}

/// ts: past ${APP_SW_ORIGINS_MAX} origins, the oldest are cleared before they are dropped; one that fails to clear stays for the next try
#[tokio::test]
async fn past_max_oldest_cleared_and_failed_stays() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sw-origins.json");
    let session = Arc::new(FakeSwSession::default());
    session.fail_origins.lock().unwrap().insert("http://127.0.0.1:10000".to_owned());
    let store = create_app_service_worker_origins(AppSwOriginsOptions {
        file: file.clone(),
        session: session.clone(),
        log: None,
    });

    for i in 0..=(APP_SW_ORIGINS_MAX + 1) {
        store.remember(format!("http://127.0.0.1:{}", 10_000 + i), None).await.unwrap();
    }

    let list = store.list().await;
    assert!(list.contains(&"http://127.0.0.1:10000".to_owned()), "failed clear stays for next try");
    assert!(!list.contains(&"http://127.0.0.1:10001".to_owned()), "succeeded clear evicted");
}

/// ts: past ${APP_SW_ORIGINS_MAX} origins, one still owned is never evicted: the oldest unowned goes, and with every origin owned the list grows
#[tokio::test]
async fn past_max_owned_never_evicted_oldest_unowned_goes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sw-origins.json");
    let session = Arc::new(FakeSwSession::default());
    let owned = Arc::new(Mutex::new(HashSet::from(["http://127.0.0.1:20000".to_owned()])));
    let owned_clone = Arc::clone(&owned);
    let keep: KeepOriginFn = Arc::new(move |o: &str| owned_clone.lock().unwrap().contains(o));
    let store = create_app_service_worker_origins(AppSwOriginsOptions {
        file: file.clone(),
        session: session.clone(),
        log: None,
    });

    for i in 0..=APP_SW_ORIGINS_MAX {
        store.remember(format!("http://127.0.0.1:{}", 20_000 + i), Some(keep.clone())).await.unwrap();
    }
    let list = store.list().await;
    assert!(list.contains(&"http://127.0.0.1:20000".to_owned()), "owned origin never evicted");
    assert!(!list.contains(&"http://127.0.0.1:20001".to_owned()), "oldest unowned evicted");

    for o in &list {
        owned.lock().unwrap().insert(o.clone());
    }
    owned.lock().unwrap().insert("http://127.0.0.1:29999".to_owned());
    store.remember("http://127.0.0.1:29999".to_owned(), Some(keep)).await.unwrap();
    assert_eq!(store.list().await.len(), APP_SW_ORIGINS_MAX + 1);
}

/// ts: an eviction is a clear like any other: whenCleared covers it while it runs
#[tokio::test]
async fn eviction_covered_by_when_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sw-origins.json");
    let session = Arc::new(FakeSwSession::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *session.gate.lock().unwrap() =
        Some(("http://127.0.0.1:30000".to_owned(), Arc::clone(&entered), Arc::clone(&release)));

    let store = create_app_service_worker_origins(AppSwOriginsOptions { file, session: session.clone(), log: None });
    for i in 0..APP_SW_ORIGINS_MAX {
        store.remember(format!("http://127.0.0.1:{}", 30_000 + i), None).await.unwrap();
    }

    let store_bg = Arc::clone(&store);
    let evict_task = tokio::spawn(async move {
        store_bg.remember("http://127.0.0.1:39999".to_owned(), None).await.unwrap();
    });
    entered.notified().await;

    let waited = Arc::new(AtomicBool::new(false));
    let waited_clone = Arc::clone(&waited);
    let pending = store.when_cleared("http://127.0.0.1:30000").expect("eviction tracked");
    let wait_task = tokio::spawn(async move {
        let _ = pending.await;
        waited_clone.store(true, Ordering::SeqCst);
    });
    tokio::task::yield_now().await;
    assert!(!waited.load(Ordering::SeqCst), "whenCleared waits while eviction runs");

    release.notify_waiters();
    evict_task.await.unwrap();
    wait_task.await.unwrap();
    assert!(waited.load(Ordering::SeqCst));
}

/// ts: clear clears each origin's service workers and empties the list; a subset clears only those
#[tokio::test]
async fn clear_all_and_subset() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sw-origins.json");
    let session = Arc::new(FakeSwSession::default());
    let store = create_app_service_worker_origins(AppSwOriginsOptions {
        file: file.clone(),
        session: session.clone(),
        log: None,
    });
    store.remember("http://127.0.0.1:4001".to_owned(), None).await.unwrap();
    store.remember("http://127.0.0.1:4002".to_owned(), None).await.unwrap();

    store.clear(Some(vec!["http://127.0.0.1:4001".to_owned()]), None).await.unwrap();
    assert_eq!(session.cleared(), vec!["http://127.0.0.1:4001"]);
    assert_eq!(store.list().await, vec!["http://127.0.0.1:4002"]);

    store.clear(None, None).await.unwrap();
    assert_eq!(session.cleared(), vec!["http://127.0.0.1:4001", "http://127.0.0.1:4002"]);
    assert!(store.list().await.is_empty());
}

/// ts: one origin failing to clear doesn't stop the rest, and it stays listed so the next clear tries again
#[tokio::test]
async fn failing_clear_continues_and_retains_failed_origin() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sw-origins.json");
    let session = Arc::new(FakeSwSession::default());
    session.fail_origins.lock().unwrap().insert("http://127.0.0.1:5001".to_owned());
    let store = create_app_service_worker_origins(AppSwOriginsOptions {
        file: file.clone(),
        session: session.clone(),
        log: None,
    });
    store.remember("http://127.0.0.1:5001".to_owned(), None).await.unwrap();
    store.remember("http://127.0.0.1:5002".to_owned(), None).await.unwrap();

    store.clear(None, None).await.unwrap();
    assert_eq!(session.cleared(), vec!["http://127.0.0.1:5002"]);
    assert_eq!(store.list().await, vec!["http://127.0.0.1:5001"]);

    session.fail_origins.lock().unwrap().clear();
    store.clear(None, None).await.unwrap();
    assert_eq!(session.cleared(), vec!["http://127.0.0.1:5002", "http://127.0.0.1:5001"]);
}

/// ts: clear asks whether to keep each origin when it gets to it: one kept, or claimed while its own clear ran, stays listed
#[tokio::test]
async fn clear_honors_keep_before_and_after_clear() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sw-origins.json");
    let session = Arc::new(FakeSwSession::default());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *session.gate.lock().unwrap() =
        Some(("http://127.0.0.1:6002".to_owned(), Arc::clone(&entered), Arc::clone(&release)));

    let kept = Arc::new(Mutex::new(HashSet::from(["http://127.0.0.1:6001".to_owned()])));
    let kept_clone = Arc::clone(&kept);
    let keep: KeepOriginFn = Arc::new(move |o: &str| kept_clone.lock().unwrap().contains(o));
    let store = create_app_service_worker_origins(AppSwOriginsOptions {
        file: file.clone(),
        session: session.clone(),
        log: None,
    });
    store.remember("http://127.0.0.1:6001".to_owned(), None).await.unwrap();
    store.remember("http://127.0.0.1:6002".to_owned(), None).await.unwrap();

    let store_bg = Arc::clone(&store);
    let task = tokio::spawn(async move {
        store_bg.clear(None, Some(keep)).await.unwrap();
    });
    entered.notified().await;
    kept.lock().unwrap().insert("http://127.0.0.1:6002".to_owned());
    release.notify_waiters();
    task.await.unwrap();

    assert_eq!(store.list().await, vec!["http://127.0.0.1:6001", "http://127.0.0.1:6002"]);
}

/// ts: a corrupt file clears nothing and is reset
#[tokio::test]
async fn corrupt_file_clears_nothing_and_is_reset() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sw-origins.json");
    std::fs::write(&file, "{not-valid-json").unwrap();
    let session = Arc::new(FakeSwSession::default());
    let store = create_app_service_worker_origins(AppSwOriginsOptions {
        file: file.clone(),
        session: session.clone(),
        log: None,
    });

    store.clear(None, None).await.unwrap();
    assert!(session.cleared().is_empty());
    assert!(store.list().await.is_empty());
}

/// ts: a missing file is an empty list and clearing it writes nothing
#[tokio::test]
async fn missing_file_clears_nothing_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("missing-sw-origins.json");
    let session = Arc::new(FakeSwSession::default());
    let store = create_app_service_worker_origins(AppSwOriginsOptions {
        file: file.clone(),
        session: session.clone(),
        log: None,
    });

    store.clear(None, None).await.unwrap();
    assert!(session.cleared().is_empty());
    assert!(!file.exists());
}

/// ts: remember and clear run in order, so a clear queued first never wipes a later admission
#[tokio::test]
async fn remember_and_clear_run_in_fifo_order() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sw-origins.json");
    let session = Arc::new(FakeSwSession::default());
    let store = create_app_service_worker_origins(AppSwOriginsOptions {
        file: file.clone(),
        session: session.clone(),
        log: None,
    });
    store.remember("http://127.0.0.1:7001".to_owned(), None).await.unwrap();

    let f1 = store.clear(None, None);
    let f2 = store.remember("http://127.0.0.1:7002".to_owned(), None);
    let (r1, r2) = tokio::join!(f1, f2);
    r1.unwrap();
    r2.unwrap();

    assert_eq!(store.list().await, vec!["http://127.0.0.1:7002"]);
}

#[tokio::test]
async fn write_error_propagates_and_unpolled_remember_still_runs_eviction_clear() {
    let dir = tempfile::tempdir().unwrap();
    // Point `file` at an existing directory so rename fails and `write_origins` returns Err.
    let bad_file = dir.path().join("is-a-dir");
    std::fs::create_dir(&bad_file).unwrap();
    let session = Arc::new(FakeSwSession::default());
    let bad_store =
        create_app_service_worker_origins(AppSwOriginsOptions { file: bad_file, session: session.clone(), log: None });
    assert!(bad_store.remember("http://127.0.0.1:9001".to_owned(), None).await.is_err());

    // Eviction clear must run inside the worker even if the caller drops the `remember` future unpolled.
    let file = dir.path().join("evict-unpolled.json");
    let store = create_app_service_worker_origins(AppSwOriginsOptions { file, session: session.clone(), log: None });
    for i in 0..APP_SW_ORIGINS_MAX {
        store.remember(format!("http://127.0.0.1:{}", 40_000 + i), None).await.unwrap();
    }
    // Drop the returned future without polling it!
    drop(store.remember("http://127.0.0.1:49999".to_owned(), None));
    // Subsequent `list()` runs after both the remember and its worker-enqueued eviction clear.
    let list = store.list().await;
    // Give the worker one more serial round-trip in case `list()` landed between remember and clear.
    let _ = store.list().await;
    let list = if list.contains(&"http://127.0.0.1:40000".to_owned()) { store.list().await } else { list };
    assert!(
        !list.contains(&"http://127.0.0.1:40000".to_owned()),
        "eviction clear ran even when remember future was dropped"
    );
    assert!(session.cleared().contains(&"http://127.0.0.1:40000".to_owned()));
}
