//! (b) a device Electron paired keeps working; (c) one profile, one owner; (e) Electron
//! starting on a served profile makes the server drain and stop.

use std::sync::Arc;
use std::time::Duration;

use aiden_fake_provider::FakeProvider;
use aiden_server::guard::watch_singleton;
use aiden_server::host::HostOpenError;
use tokio_util::sync::CancellationToken;

use crate::support::{FakeProbe, Profile, Served, fake_singleton_lock};

const API: &str = "/api/aiden/v1";

/// The Electron vector credential (`crypto-vectors.json` `credentials[0]`) whose digests the
/// fixture stores.
const ELECTRON_CREDENTIAL: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";

fn electron_state() -> String {
    aiden_testkit::repo_file("rust/parity/fixtures/server/aiden-remote-v1.json")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_electron_paired_authenticates_with_its_existing_bearer() {
    let provider = FakeProvider::start().unwrap();
    let profile = Profile::new(&provider.base_url());
    std::fs::write(profile.user_data.join("aiden-remote-v1.json"), electron_state()).unwrap();
    // The production scrypt digest, as Electron derived it.
    let mut served = Served::start_with(provider, profile, false).await;
    let server = served.client.get(&format!("{API}/server"), ELECTRON_CREDENTIAL, &[]).await;
    assert_eq!(server.status, 200, "{}", String::from_utf8_lossy(&server.decoded()));
    let body = server.json();
    let capabilities = aiden_json::to_string(body.get("capabilities").unwrap());
    assert!(capabilities.contains("chat:read"), "{capabilities}");
    let wrong = served.client.get(&format!("{API}/server"), &"C".repeat(43), &[]).await;
    assert_eq!(wrong.status, 401);
    served.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_another_process_holds_is_refused() {
    let provider = FakeProvider::start().unwrap();
    let profile = Profile::new(&provider.base_url());
    let first = profile.open(Arc::new(FakeProbe { alive: Vec::new() }), true).await.unwrap();
    let second = profile.open(Arc::new(FakeProbe { alive: Vec::new() }), true).await;
    assert!(matches!(second, Err(HostOpenError::LeaseHeld)), "the lease is exclusive");
    drop(first);
    let reopened = profile.open(Arc::new(FakeProbe { alive: Vec::new() }), true).await;
    assert!(reopened.is_ok(), "dropping the owner releases the lease");
    drop(reopened);

    fake_singleton_lock(&profile.user_data, 4_242);
    let refused = profile.open(Arc::new(FakeProbe { alive: vec![4_242] }), true).await;
    assert!(matches!(refused, Err(HostOpenError::DesktopRunning { pid: 4_242 })), "Electron owns the profile");
    let stale = profile.open(Arc::new(FakeProbe { alive: Vec::new() }), true).await;
    assert!(stale.is_ok(), "a stale SingletonLock does not block the server");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn electron_opening_a_served_profile_drains_the_server() {
    let mut served = Served::start().await;
    let health = served.client.send("GET", &format!("{API}/health"), &[], None).await;
    assert_eq!(health.status, 200);

    let probe: Arc<dyn aiden_profile::HostProbe> = Arc::new(FakeProbe { alive: vec![4_242] });
    let stop = CancellationToken::new();
    let watch =
        tokio::spawn(watch_singleton(served.profile.user_data.clone(), probe, Duration::from_millis(20), stop.clone()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!watch.is_finished(), "no SingletonLock: keep serving");
    fake_singleton_lock(&served.profile.user_data, 4_242);
    let foreign = tokio::time::timeout(Duration::from_secs(5), watch).await.unwrap().unwrap();
    assert!(foreign, "a live foreign SingletonLock ends the watch");
    stop.cancel();

    served.stop().await;
    // Check via the server's unique private-CA TLS client rather than bare TCP connect:
    // after `stop()` drops the listener, another parallel test in this binary can legitimately
    // bind the freed ephemeral port, whereas only THIS server holds its private CA leaf.
    let refused = served.client.try_connect(Duration::from_secs(2)).await;
    assert!(refused.is_err(), "the listener is closed after the drain");
}
