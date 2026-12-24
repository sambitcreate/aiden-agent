//! port-of: main/services/aiden-remote-service.test.ts
//!
//! The listener cases the headless server owns: which port `Host::serve` binds and commits, and
//! the daily identity reload that serves a renewed leaf without a restart. The desktop toggle,
//! Bonjour and `status()` are v0.2; their assertions are not ported.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use aiden_core::FakeClock;
use aiden_json::{Value, json};
use aiden_profile::RuntimeProfileId;
use aiden_remote_host::state::{STATE_FILE, create_default_state};
use aiden_remote_server::server::BindMode;
use aiden_server::host::Host;
use base64::Engine as _;

use crate::client::Client;
use crate::revocation::pair_device;
use crate::support::{FakeProbe, Profile, Served};

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;

/// Whether `port` binds on IPv4 loopback (where the tests serve).
fn can_bind(port: u16) -> bool {
    std::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)).is_ok()
}

/// The next port to try. Tests draw from below the OS ephemeral range (49152+ on macOS, 32768+
/// on Linux) so a port they release is never handed to another test's `:0` bind, and from a
/// per-process offset so parallel test binaries rarely meet.
static NEXT_PORT: AtomicU32 = AtomicU32::new(0);

fn next_port() -> u16 {
    let base = 20_000 + (std::process::id() % 400) * 30;
    let step = NEXT_PORT.fetch_add(2, Ordering::SeqCst);
    u16::try_from(base + step % 12_000).unwrap()
}

/// A free even port whose odd companion is free too, held by the returned listener.
fn reserve_even_pair() -> (u16, std::net::TcpListener) {
    for _ in 0..2_000 {
        let port = next_port() & !1;
        if !can_bind(port + 1) {
            continue;
        }
        if let Ok(listener) = std::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)) {
            return (port, listener);
        }
    }
    panic!("no free even port pair");
}

/// TS `availableLegacyOddPort`: a free odd port.
fn available_legacy_odd_port() -> u16 {
    for _ in 0..2_000 {
        let port = next_port() | 1;
        if can_bind(port) {
            return port;
        }
    }
    panic!("no free odd port");
}

/// Writes the profile's Remote state: a fresh document with `lanPort`, the commit flag and the
/// connection mode overridden (the TS fixture's `lanPort` and `initial`).
fn seed_state(profile: &Profile, lan_port: u16, committed: bool, mode: &str) {
    let mut seed = 7_u8;
    let document = create_default_state(
        &mut |size| {
            seed = seed.wrapping_add(1);
            vec![seed; size]
        },
        Some("Aiden Test"),
        None,
    )
    .unwrap();
    let mut value = document.to_value();
    let object = value.as_object_mut().unwrap();
    object.insert("lanPort", Value::from(i64::from(lan_port)));
    object.insert("lanPortCommitted", Value::Bool(committed));
    object.insert("connectionMode", Value::from(mode));
    std::fs::write(profile.user_data.join(STATE_FILE), aiden_json::to_string(&value)).unwrap();
}

fn profile() -> Profile {
    Profile::new("http://127.0.0.1:9/v1")
}

async fn open(profile: &Profile) -> Host {
    profile.open(Arc::new(FakeProbe { alive: Vec::new() }), true).await.unwrap()
}

/// Opens `profile` with the fresh-profile candidates fixed (TS `portCandidates`).
async fn open_with_candidates(profile: &Profile, candidates: &[u16]) -> Host {
    let mut options = profile.options(Arc::new(FakeProbe { alive: Vec::new() }), true);
    options.port_candidates = Some(candidates.iter().copied().map(u32::from).collect());
    Host::open(options).await.unwrap()
}

/// Two reserved even port pairs, released so the test can bind them.
fn available_port_pairs() -> (u16, u16) {
    let (first, first_hold) = reserve_even_pair();
    let (second, second_hold) = reserve_even_pair();
    drop((first_hold, second_hold));
    (first, second)
}

async fn health(host: &Host, port: u16) -> (u16, Value) {
    let client = Client::new(&host.tls.ca_certificate, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    let response = client.send("GET", "/api/aiden/v1/health", &[], None).await;
    (response.status, response.json())
}

/// ts: ordinary odd committed legacy ports remain restart-compatible
#[tokio::test]
async fn ordinary_odd_committed_legacy_ports_remain_restart_compatible() {
    let port = available_legacy_odd_port();
    let profile = profile();
    seed_state(&profile, port, true, "both");
    let host = open(&profile).await;
    let running = host.serve(None, BindMode::Loopback).await.unwrap();
    assert_eq!(running.local_addr.port(), port);
    assert_eq!(host.saved_port().await.unwrap(), (u32::from(port), true));
    assert_eq!(health(&host, port).await, (200, json!({"ok": true, "protocolVersion": 1})));
    host.stop(running, Duration::from_secs(1)).await;
}

/// ts: committed legacy port 65535 remains restart-compatible in every connection mode
#[tokio::test]
async fn committed_legacy_port_65535_remains_restart_compatible_in_every_connection_mode() {
    if !can_bind(65_535) {
        eprintln!("skipped: the legacy endpoint port is occupied on this host");
        return;
    }
    for mode in ["lan", "tailscale", "both"] {
        let profile = profile();
        seed_state(&profile, 65_535, true, mode);
        let host = open(&profile).await;
        let running = host.serve(None, BindMode::Loopback).await.unwrap();
        assert_eq!(running.local_addr.port(), 65_535, "{mode}");
        assert_eq!(host.saved_port().await.unwrap(), (65_535, true), "{mode}");
        host.stop(running, Duration::from_secs(1)).await;
    }
}

/// ts: a fresh profile moves to the next complete port pair and advertises only the committed port
#[tokio::test]
async fn a_fresh_profile_moves_to_the_next_complete_port_pair_and_advertises_only_the_committed_port() {
    let (blocked, blocker) = reserve_even_pair();
    let profile = profile();
    seed_state(&profile, blocked, false, "both");
    let candidates =
        aiden_remote_host::lan_ports::port_candidates_for_profile(RuntimeProfileId::Development, Some(blocked.into()));
    assert_eq!(candidates.first().copied(), Some(u32::from(blocked)));
    let host = open(&profile).await;
    let running = host.serve(None, BindMode::Loopback).await.unwrap();
    let bound = running.local_addr.port();
    assert_ne!(bound, blocked, "the occupied preferred port is skipped");
    assert!(candidates.contains(&u32::from(bound)), "the fallback is a profile candidate");
    assert_eq!(bound % 2, 0, "a complete pair starts on an even port");
    assert_eq!(host.saved_port().await.unwrap(), (u32::from(bound), true), "only the bound port is committed");
    assert_eq!(health(&host, bound).await, (200, json!({"ok": true, "protocolVersion": 1})));
    host.stop(running, Duration::from_secs(1)).await;
    drop(blocker);
}

/// ts: fresh endpoint candidates are bounded, unique, and reserve a loopback companion
#[test]
fn fresh_endpoint_candidates_are_bounded_unique_and_reserve_a_loopback_companion() {
    let candidates = aiden_remote_host::lan_ports::port_candidates_for_range(52_000, 52_000);
    assert_eq!(candidates[0], 52_000);
    assert_eq!(candidates.len(), 64);
    let unique: std::collections::BTreeSet<u32> = candidates.iter().copied().collect();
    assert_eq!(unique.len(), candidates.len());
    assert!(candidates.iter().all(|port| *port > 0 && *port < 65_535));
    let companions: Vec<u32> = candidates.iter().map(|port| port + 1).collect();
    assert!(companions.iter().all(|companion| *companion <= 65_535), "every loopback companion is a port");
    assert!(candidates.iter().all(|port| port % 2 == 0));
    assert_ne!(aiden_remote_host::lan_ports::port_candidates_for_range(52_001, 52_000)[0], 52_001);
}

/// ts: a fresh profile skips a LAN candidate occupied only on IPv4 loopback
#[tokio::test]
async fn a_fresh_profile_skips_a_lan_candidate_occupied_only_on_ipv4_loopback() {
    let (blocked, blocker) = reserve_even_pair();
    let (fallback, fallback_hold) = reserve_even_pair();
    drop(fallback_hold);
    let profile = profile();
    seed_state(&profile, blocked, false, "both");
    let host = open_with_candidates(&profile, &[blocked, fallback]).await;
    // Production binding: the dual-stack wildcard, as a phone on the LAN reaches it.
    let running = host.serve(None, BindMode::Wildcard).await.unwrap();
    assert_eq!(running.local_addr.port(), fallback);
    assert_eq!(host.saved_port().await.unwrap(), (u32::from(fallback), true));
    assert_eq!(health(&host, fallback).await, (200, json!({"ok": true, "protocolVersion": 1})));
    host.stop(running, Duration::from_secs(1)).await;
    drop(blocker);
}

/// ts: two fresh profiles racing for the same candidates commit distinct endpoints
#[tokio::test]
async fn two_fresh_profiles_racing_for_the_same_candidates_commit_distinct_endpoints() {
    let (first_port, second_port) = available_port_pairs();
    let (first_profile, second_profile) = (profile(), profile());
    seed_state(&first_profile, first_port, false, "both");
    seed_state(&second_profile, first_port, false, "both");
    let first = open_with_candidates(&first_profile, &[first_port, second_port]).await;
    let second = open_with_candidates(&second_profile, &[first_port, second_port]).await;
    let (a, b) = tokio::join!(first.serve(None, BindMode::Loopback), second.serve(None, BindMode::Loopback));
    let (a, b) = (a.unwrap(), b.unwrap());
    let ports: std::collections::BTreeSet<u16> = [a.local_addr.port(), b.local_addr.port()].into_iter().collect();
    assert_eq!(ports, [first_port, second_port].into_iter().collect());
    assert_eq!(first.saved_port().await.unwrap(), (u32::from(a.local_addr.port()), true));
    assert_eq!(second.saved_port().await.unwrap(), (u32::from(b.local_addr.port()), true));
    first.stop(a, Duration::from_secs(1)).await;
    second.stop(b, Duration::from_secs(1)).await;
}

/// ts: a committed endpoint remains stable across restart even when alternatives are offered
#[tokio::test]
async fn a_committed_endpoint_remains_stable_across_restart_even_when_alternatives_are_offered() {
    let (committed_port, alternate_port) = available_port_pairs();
    let profile = profile();
    seed_state(&profile, committed_port, false, "both");
    {
        let first = open_with_candidates(&profile, &[committed_port, alternate_port]).await;
        let running = first.serve(None, BindMode::Loopback).await.unwrap();
        assert_eq!(first.saved_port().await.unwrap(), (u32::from(committed_port), true));
        first.stop(running, Duration::from_secs(1)).await;
    }
    let restarted = open_with_candidates(&profile, &[alternate_port]).await;
    let running = restarted.serve(None, BindMode::Loopback).await.unwrap();
    assert_eq!(running.local_addr.port(), committed_port);
    assert_eq!(restarted.saved_port().await.unwrap(), (u32::from(committed_port), true));
    restarted.stop(running, Duration::from_secs(1)).await;
}

/// ts: candidate exhaustion leaves a fresh profile uncommitted and publishes nothing
#[tokio::test]
async fn candidate_exhaustion_leaves_a_fresh_profile_uncommitted_and_publishes_nothing() {
    let (first_port, first_blocker) = reserve_even_pair();
    let (second_port, second_blocker) = reserve_even_pair();
    let profile = profile();
    seed_state(&profile, first_port, false, "both");
    let host = open_with_candidates(&profile, &[first_port, second_port]).await;
    let error = host.serve(None, BindMode::Loopback).await.err().expect("every candidate is occupied");
    assert!(error.to_string().starts_with("Aiden could not listen on the Remote port"), "{error}");
    assert_eq!(host.saved_port().await.unwrap(), (u32::from(first_port), false));
    drop((first_blocker, second_blocker));
}

/// ts: a failed endpoint commit releases every listener and never advertises
#[tokio::test]
async fn a_failed_endpoint_commit_releases_every_listener_and_never_advertises() {
    use std::os::unix::fs::PermissionsExt as _;
    let (port, hold) = reserve_even_pair();
    drop(hold);
    let profile = profile();
    seed_state(&profile, port, false, "both");
    let host = open_with_candidates(&profile, &[port]).await;
    host.saved_port().await.unwrap();
    // The commit's atomic write needs a temp file beside the state file: a read-only folder
    // fails it after the listener has bound (TS `failSaveWhen: lanPortCommitted`).
    let mode = std::fs::metadata(&profile.user_data).unwrap().permissions().mode();
    std::fs::set_permissions(&profile.user_data, std::fs::Permissions::from_mode(0o500)).unwrap();
    let result = host.serve(None, BindMode::Loopback).await;
    std::fs::set_permissions(&profile.user_data, std::fs::Permissions::from_mode(mode)).unwrap();
    assert!(result.is_err(), "a failed commit fails the serve");
    assert!(can_bind(port), "the bound listener is released");
    assert_eq!(host.saved_port().await.unwrap(), (u32::from(port), false));
}

/// The leaf the listener serves on a fresh handshake.
async fn served_certificate(client: &Client) -> aiden_remote_tls::ParsedCertificate {
    let stream = client.connect().await;
    let der = stream.get_ref().1.peer_certificates().unwrap()[0].as_ref().to_vec();
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let pem = format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n");
    aiden_remote_tls::parse_certificate_pem(&pem, "served").unwrap()
}

/// ts: a running LAN listener serves a renewed certificate without a restart or a new key
#[tokio::test]
async fn a_running_lan_listener_serves_a_renewed_certificate_without_a_restart_or_a_new_key() {
    let profile = profile();
    // The identity is issued 89 days ago, so its leaf expires within the renewal window once
    // the identity clock returns to now; both leaves are valid at real time for the handshake.
    let now = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
    let identity_clock = FakeClock::new(now - 89 * DAY_MS);
    let mut options = profile.options(Arc::new(FakeProbe { alive: Vec::new() }), true);
    options.identity_clock = Some(Arc::new(identity_clock.clone()));
    options.tls_refresh_interval = Duration::from_millis(25);
    let host = Host::open(options).await.unwrap();
    let running = host.serve(Some(0), BindMode::Loopback).await.unwrap();
    let addr = running.local_addr;
    let client = Client::new(&host.tls.ca_certificate, addr);
    let original = served_certificate(&client).await;

    identity_clock.set_now_ms(now);
    let mut renewed = original.clone();
    for _ in 0..200 {
        if renewed.der != original.der {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        renewed = served_certificate(&client).await;
    }
    assert_ne!(renewed.der, original.der, "the renewed certificate is served");
    assert!(renewed.valid_to_ms > original.valid_to_ms, "the renewed leaf expires later");
    assert_eq!(renewed.spki_pin, original.spki_pin, "paired devices' SPKI pin stays valid");
    assert_eq!(renewed.spki_pin, host.tls.server_spki_sha256);
    assert_eq!(running.local_addr, addr, "the listener was not restarted");
    host.stop(running, Duration::from_secs(1)).await;
}

/// ts: Remote discovery selects the Node Bonjour backend on Linux
#[test]
fn remote_discovery_selects_the_node_bonjour_backend_on_linux() {
    use aiden_remote_server::bonjour::{BonjourBackend, aiden_remote_bonjour_backend};
    assert_eq!(aiden_remote_bonjour_backend("darwin"), BonjourBackend::DnsSd);
    assert_eq!(aiden_remote_bonjour_backend("linux"), BonjourBackend::InProcess);
}

/// ts: Bonjour labels disambiguate duplicate Mac names with a stable bounded instance suffix
#[test]
fn bonjour_labels_disambiguate_duplicate_mac_names_with_a_stable_bounded_instance_suffix() {
    use aiden_remote_server::bonjour::aiden_remote_bonjour_service_name;
    let first = aiden_remote_bonjour_service_name("Studio Mac", "instance_aaaaaa");
    let second = aiden_remote_bonjour_service_name("Studio Mac", "instance_bbbbbb");
    let pattern = |name: &str| -> bool {
        name.strip_prefix("Studio Mac [")
            .and_then(|rest| rest.strip_suffix(']'))
            .is_some_and(|suffix| suffix.len() == 6 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit()))
    };
    assert!(pattern(&first), "{first}");
    assert!(pattern(&second), "{second}");
    assert_ne!(first, second);
    assert!(aiden_remote_bonjour_service_name(&"🖥️".repeat(80), "instance_cccccc").len() <= 63);
}

/// A Bonjour publisher that records instead of announcing.
#[derive(Default)]
struct RecordingBonjour(std::sync::Mutex<Vec<u16>>);

impl aiden_remote_server::access::BonjourPublisher for RecordingBonjour {
    fn start(
        &self,
        input: aiden_remote_server::access::BonjourInput,
        _failure: aiden_remote_server::access::BonjourFailure,
    ) -> aiden_remote_host::util::BoxFut<'_, Result<(), String>> {
        self.0.lock().unwrap().push(input.port);
        Box::pin(async { Ok(()) })
    }

    fn stop(&self) {}
}

/// rust-only: the profile's Remote Access manager serves this host's API on the committed LAN
/// port and its loopback companion (Tailscale's stripped base path), advertises that port, and
/// releases both when Remote Access is turned off.
#[tokio::test(flavor = "multi_thread")]
async fn the_host_remote_access_manager_serves_the_lan_pair_only_while_enabled() {
    let (port, hold) = reserve_even_pair();
    drop(hold);
    let profile = profile();
    seed_state(&profile, port, false, "both");
    let host = open_with_candidates(&profile, &[port]).await;
    let bonjour = Arc::new(RecordingBonjour::default());
    let access = host.remote_access(bonjour.clone());
    access.initialize().await.unwrap();
    assert!(!access.status().await.unwrap().running, "disabled startup binds nothing");

    access.set_enabled(true).await.unwrap();
    let status = access.status().await.unwrap();
    assert!(status.running);
    assert_eq!(status.lan_port, u32::from(port));
    assert_eq!(health(&host, port).await, (200, json!({"ok": true, "protocolVersion": 1})));
    let mut companion =
        tokio::net::TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port + 1)).await.unwrap();
    tokio::io::AsyncWriteExt::write_all(
        &mut companion,
        b"GET /health HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n",
    )
    .await
    .unwrap();
    let mut response = String::new();
    tokio::io::AsyncReadExt::read_to_string(&mut companion, &mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.ends_with(r#"{"ok":true,"protocolVersion":1}"#), "{response}");
    assert_eq!(*bonjour.0.lock().unwrap(), [port]);

    access.set_enabled(false).await.unwrap();
    assert!(!access.status().await.unwrap().running);
    assert!(can_bind(port) && can_bind(port + 1), "both listeners are released");
    access.stop_and_settle().await;
}

/// rust-only: turning Remote Access off ends every phone's hint feed, including one another
/// listener of this host carries, and leaves the feed open to a later connection (TS `settle`).
#[tokio::test(flavor = "multi_thread")]
async fn turning_remote_access_off_ends_hint_feeds_that_may_reconnect() {
    const FEED: &str = "/api/aiden/v1/inbox/events";
    let (port, hold) = reserve_even_pair();
    drop(hold);
    let profile = profile();
    seed_state(&profile, port, false, "both");
    let host = open_with_candidates(&profile, &[port]).await;
    let running = host.serve(Some(0), BindMode::Loopback).await.unwrap();
    let client = Client::new(&host.tls.ca_certificate, running.local_addr);
    let provider = aiden_fake_provider::FakeProvider::start().unwrap();
    let mut served = Served { provider, profile, host, running: Some(running), client };
    let (_phone, credential) = pair_device(&served, "Subscribed iPhone").await;
    let accepts = json!({"accepts": ["inbox:events"]});
    let path = "/api/aiden/v1/device/capabilities";
    assert_eq!(served.client.post(path, &credential, "accept-settle-feed-1", &accepts).await.status, 200);

    let access = served.host.remote_access(Arc::new(RecordingBonjour::default()));
    access.initialize().await.unwrap();
    access.set_enabled(true).await.unwrap();
    let feed = served.client.open_sse(FEED, &credential).await;
    assert_eq!(feed.status, 200);
    eventually("the feed opens", || feed.text().contains("event: ready")).await;
    assert!(!feed.is_closed());

    access.set_enabled(false).await.unwrap();
    eventually("the feed ends", || feed.is_closed()).await;
    let again = served.client.open_sse(FEED, &credential).await;
    assert_eq!(again.status, 200);
    eventually("the phone reconnects", || again.text().contains("event: ready")).await;
    access.stop_and_settle().await;
    served.stop().await;
}

async fn eventually(what: &str, done: impl Fn() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out: {what}");
}
