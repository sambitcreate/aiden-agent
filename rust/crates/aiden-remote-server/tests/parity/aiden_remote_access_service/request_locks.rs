//! The host lists the open connection requests from inside `notify_changed`, on the thread that
//! closed one of them, as the desktop's notifier does. No lock may be held while it is called:
//! the calls here run under a deadline and hang without that. No TS twin (Node has one thread
//! and no locks).

use std::sync::atomic::AtomicI64;

use super::*;

/// `call` on its own thread, so a hang fails the test instead of holding it.
fn on_a_thread<T: Send + 'static>(what: &str, call: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || drop(done.send(call())));
    wait.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| panic!("{what} hangs"))
}

/// A host whose `notify_changed` lists the requests, with two of them open.
async fn two_open_requests(now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>) -> (Fixture, String, Arc<AtomicUsize>) {
    let app = Fixture::new(FixtureOptions { now, ..FixtureOptions::default() }).await;
    let listed = Arc::new(AtomicUsize::new(0));
    let (service, lists) = (app.service.clone(), Arc::clone(&listed));
    app.service.with_pairing_requests(aiden_remote_server::access::PairingRequestSettingsPort {
        load: Arc::new(|| Box::pin(async { Ok(true) })),
        save: Arc::new(|_| Box::pin(async { Ok(()) })),
        revoke_device: Arc::new(|_| Box::pin(async { Ok(true) })),
        notify_changed: Some(Arc::new(move || {
            service.list_pairing_requests();
            lists.fetch_add(1, Ordering::SeqCst);
        })),
        notify_pairing_changed: None,
    });
    app.service.initialize().await.unwrap();
    app.service.set_enabled(true).await.unwrap();
    let opened = app.service.begin_pairing(PairingTransport::Lan).await.unwrap();
    let client = app.lan_client().await;
    let sender = Sender::Tls(&client);
    for name in ["Desk Mac", "Travel Mac"] {
        request_connection(&sender, name).await;
    }
    assert_eq!(app.service.list_pairing_requests().len(), 2);
    listed.store(0, Ordering::SeqCst);
    (app, opened.pairing.session_id, listed)
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_requests_off_closes_both_while_the_host_lists_them() {
    let (app, _, listed) = two_open_requests(None).await;
    let service = app.service.clone();
    on_a_thread("sync_accept_pairing_requests", move || service.sync_accept_pairing_requests(false));
    assert!(listed.load(Ordering::SeqCst) >= 2, "the host heard about each request");
    assert!(app.service.list_pairing_requests().is_empty());
    app.cleanup().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn saving_the_setting_closes_both_while_the_host_lists_them() {
    let (app, _, listed) = two_open_requests(None).await;
    let (service, runtime) = (app.service.clone(), tokio::runtime::Handle::current());
    on_a_thread("set_accept_pairing_requests", move || runtime.block_on(service.set_accept_pairing_requests(false)))
        .unwrap();
    assert!(listed.load(Ordering::SeqCst) >= 2, "the host heard about each request");
    assert!(app.service.list_pairing_requests().is_empty());
    app.cleanup().await;
}

/// The same callback runs when a phone finishes pairing with the code on screen.
#[tokio::test(flavor = "multi_thread")]
async fn closing_the_pairing_window_closes_both_while_the_host_lists_them() {
    let (app, session, listed) = two_open_requests(None).await;
    let (service, runtime) = (app.service.clone(), tokio::runtime::Handle::current());
    assert!(on_a_thread("close_pairing", move || runtime.block_on(service.close_pairing(&session))));
    assert!(listed.load(Ordering::SeqCst) >= 2, "the host heard about each request");
    assert!(app.service.list_pairing_requests().is_empty());
    app.cleanup().await;
}

/// After sleep the clock is past the expiry while the expiry timer still waits, so the listing
/// itself closes the requests.
#[tokio::test(flavor = "multi_thread")]
async fn listing_requests_that_have_just_expired_closes_them() {
    let ahead = Arc::new(AtomicI64::new(0));
    let clock = Arc::clone(&ahead);
    let (app, _, listed) = two_open_requests(Some(Arc::new(move || wall_ms() + clock.load(Ordering::SeqCst)))).await;
    ahead.store(3 * 60_000, Ordering::SeqCst);
    let service = app.service.clone();
    assert!(on_a_thread("list_pairing_requests", move || service.list_pairing_requests()).is_empty());
    assert!(listed.load(Ordering::SeqCst) >= 2, "the host heard about each request");
    app.cleanup().await;
}
