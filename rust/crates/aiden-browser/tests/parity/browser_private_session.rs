//! port-of: main/services/browser/private-session.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_browser::private_session::{BrowserPrivateSession, PrivateSessionHandle};
use tokio::sync::watch;

/// `deferred()` from shared/async-test-support.
#[derive(Clone)]
struct Deferred(watch::Sender<bool>);

impl Deferred {
    fn new() -> Self {
        Self(watch::channel(false).0)
    }
    fn resolve(&self) {
        self.0.send_replace(true);
    }
    async fn promise(&self) {
        let mut rx = self.0.subscribe();
        drop(rx.wait_for(|done| *done).await);
    }
}

/// `setImmediate`: let spawned cleanup work run.
async fn turn() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

#[derive(Default)]
struct StateSession {
    cookies: Mutex<HashMap<String, String>>,
    cache: Mutex<HashSet<String>>,
    // Basic/NTLM credentials Chromium keeps per session, apart from storage and cache.
    auth: Mutex<HashSet<String>>,
}

#[async_trait::async_trait]
impl PrivateSessionHandle for StateSession {
    async fn clear_storage_data(&self) -> Result<(), String> {
        self.cookies.lock().unwrap().clear();
        Ok(())
    }
    async fn clear_cache(&self) -> Result<(), String> {
        self.cache.lock().unwrap().clear();
        Ok(())
    }
    async fn clear_auth_cache(&self) -> Result<(), String> {
        self.auth.lock().unwrap().clear();
        Ok(())
    }
}

/// ts: private browsing cycles reuse one session and remove the prior cycle's state
#[tokio::test]
async fn private_browsing_cycles_reuse_one_session_and_remove_the_prior_cycles_state() {
    let created = Arc::new(AtomicUsize::new(0));
    let shared = Arc::new(StateSession::default());
    let counter = Arc::clone(&created);
    let handle = Arc::clone(&shared);
    let sessions = BrowserPrivateSession::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Arc::clone(&handle)
    });
    let mut original: Option<Arc<StateSession>> = None;
    for cycle in 0..5 {
        sessions
            .open(|session| {
                let first = original.get_or_insert_with(|| Arc::clone(&session));
                assert!(Arc::ptr_eq(&session, first));
                assert_eq!(session.cookies.lock().unwrap().len(), 0);
                assert_eq!(session.cache.lock().unwrap().len(), 0);
                assert_eq!(session.auth.lock().unwrap().len(), 0);
                session.cookies.lock().unwrap().insert("login".to_owned(), format!("cycle-{cycle}"));
                session.cache.lock().unwrap().insert("private-response".to_owned());
                session.auth.lock().unwrap().insert("intranet.example:basic".to_owned());
            })
            .await
            .unwrap();
        sessions.clear();
    }
    sessions.open(|_| {}).await.unwrap();
    assert_eq!(created.load(Ordering::SeqCst), 1);
}

struct GatedSession {
    storage: Deferred,
    cache: Deferred,
    cleanup_started: Option<Deferred>,
    fail: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl PrivateSessionHandle for GatedSession {
    async fn clear_storage_data(&self) -> Result<(), String> {
        if let Some(started) = &self.cleanup_started {
            started.resolve();
        }
        self.storage.promise().await;
        if self.fail.load(Ordering::SeqCst) { Err("storage cleanup failed".to_owned()) } else { Ok(()) }
    }
    async fn clear_cache(&self) -> Result<(), String> {
        self.cache.promise().await;
        Ok(())
    }
    async fn clear_auth_cache(&self) -> Result<(), String> {
        Ok(())
    }
}

fn gated(
    storage: &Deferred,
    cache: &Deferred,
    started: Option<&Deferred>,
    fail: &Arc<AtomicBool>,
) -> BrowserPrivateSession<GatedSession> {
    let (storage, cache, started, fail) = (storage.clone(), cache.clone(), started.cloned(), Arc::clone(fail));
    BrowserPrivateSession::new(move || {
        Arc::new(GatedSession {
            storage: storage.clone(),
            cache: cache.clone(),
            cleanup_started: started.clone(),
            fail: Arc::clone(&fail),
        })
    })
}

/// ts: opening waits for both private storage and cache cleanup
#[tokio::test]
async fn opening_waits_for_both_private_storage_and_cache_cleanup() {
    let (storage, cache, cleanup_started) = (Deferred::new(), Deferred::new(), Deferred::new());
    let sessions = Arc::new(gated(&storage, &cache, Some(&cleanup_started), &Arc::new(AtomicBool::new(false))));
    sessions.open(|_| {}).await.unwrap();
    sessions.clear();
    cleanup_started.promise().await;
    let opened = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&opened);
    let opener = Arc::clone(&sessions);
    let opening = tokio::spawn(async move { opener.open(move |_| flag.store(true, Ordering::SeqCst)).await });
    storage.resolve();
    turn().await;
    assert!(!opened.load(Ordering::SeqCst));
    cache.resolve();
    opening.await.unwrap().unwrap();
    assert!(opened.load(Ordering::SeqCst));
}

/// ts: cleanup failure refuses reuse after both cleanup operations settle
#[tokio::test]
async fn cleanup_failure_refuses_reuse_after_both_cleanup_operations_settle() {
    let (storage, cache) = (Deferred::new(), Deferred::new());
    storage.resolve();
    let fail = Arc::new(AtomicBool::new(true));
    let sessions = Arc::new(gated(&storage, &cache, None, &fail));
    sessions.open(|_| {}).await.unwrap();
    sessions.clear();
    let settled = Arc::new(AtomicBool::new(false));
    let opener = Arc::clone(&sessions);
    let flag = Arc::clone(&settled);
    let rejected = tokio::spawn(async move {
        let result = opener.open(|_| panic!("dirty session opened")).await;
        flag.store(true, Ordering::SeqCst);
        result
    });
    turn().await;
    assert!(!settled.load(Ordering::SeqCst));
    cache.resolve();
    let error = rejected.await.unwrap().unwrap_err();
    assert!(error.contains("storage cleanup failed"), "{error}");
    fail.store(false, Ordering::SeqCst);
    sessions.clear();
    assert_eq!(sessions.open(|_| "clean").await, Ok("clean"));
}

/// ts: a last-close cleanup that starts while opening waits is also awaited
#[tokio::test]
async fn a_last_close_cleanup_that_starts_while_opening_waits_is_also_awaited() {
    let (storage, cache) = (Deferred::new(), Deferred::new());
    cache.resolve();
    let sessions = Arc::new(gated(&storage, &cache, None, &Arc::new(AtomicBool::new(false))));
    sessions.open(|_| {}).await.unwrap();
    let opened = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&opened);
    let opener = Arc::clone(&sessions);
    let opening = tokio::spawn(async move { opener.open(move |_| flag.store(true, Ordering::SeqCst)).await });
    sessions.clear();
    turn().await;
    assert!(!opened.load(Ordering::SeqCst));
    storage.resolve();
    opening.await.unwrap().unwrap();
    assert!(opened.load(Ordering::SeqCst));
}
