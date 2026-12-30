//! The notice after a paired computer's app had stopped answering for a while (main #1227): the
//! desktop pairs with a second Aiden over loopback TLS, loses it, and gets it back as a computer
//! that reports a pause. Aiden Rust reports none of its own, so a fake with the same identity
//! answers from then on.

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_analytics::time::to_iso_string;
use aiden_core::{Clock as _, Platform, SystemClock, spawn_lock};
use aiden_desktop::remote_access::{DesktopRemoteConfig, DesktopRemoteHost};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::remote_access::{
    PEER_ADD_DEVICE_BTN_KEY, PEER_SETUP_ADDRESS_KEY, PEER_SETUP_CODE_KEY, RemoteBeginPairingResult,
    RemotePairingTransport,
};
use aiden_json::{Value, json};
use aiden_peer::types::PeerSupervisorState;
use aiden_profile::RuntimeProfileId;
use aiden_remote_tls::{TlsIdentityOptions, load_or_create_tls_identity, server_config};
use aiden_testkit::TempRoot;

#[derive(Default)]
struct Answers {
    stopped: AtomicBool,
    instance: String,
    stall: Value,
    asked: Mutex<Vec<String>>,
}

/// The other computer's listener. Dropping it closes the port and every connection.
struct FrozenComputer {
    answers: Arc<Answers>,
    listening: Option<std::thread::JoinHandle<()>>,
}

impl FrozenComputer {
    /// Serves on `port` with the identity in `user_data`, which the desktop knows from pairing.
    fn start(user_data: &Path, port: u16, instance: &str, stall: Value) -> Self {
        let directory = user_data.join("aiden-remote-identity");
        let identity =
            load_or_create_tls_identity(&TlsIdentityOptions::new(&directory, &[], SystemClock::new().now_ms()))
                .expect("the identity");
        let config = server_config(&identity).expect("a TLS configuration");
        // The listener before this one may need a moment to let go of the port.
        let bind = || spawn_lock::bind_nonblocking(("127.0.0.1", port));
        let mut bound = bind();
        for _ in 0..500 {
            if bound.is_ok() {
                break;
            }
            aiden_e2e::pause(Duration::from_millis(10));
            bound = bind();
        }
        let listener = bound.expect("the same port");
        let answers = Arc::new(Answers { instance: instance.to_owned(), stall, ..Answers::default() });
        let serving = Arc::clone(&answers);
        let listening = std::thread::spawn(move || {
            while !serving.stopped.load(Ordering::SeqCst) {
                let Ok((socket, _)) = listener.accept() else {
                    aiden_e2e::pause(Duration::from_millis(5));
                    continue;
                };
                let (config, serving) = (Arc::clone(&config), Arc::clone(&serving));
                std::thread::spawn(move || drop(serve(socket, config, &serving)));
            }
        });
        Self { answers, listening: Some(listening) }
    }

    fn asked(&self, path: &str) -> usize {
        self.answers.asked.lock().unwrap().iter().filter(|asked| *asked == path).count()
    }
}

impl Drop for FrozenComputer {
    fn drop(&mut self) {
        self.answers.stopped.store(true, Ordering::SeqCst);
        if let Some(listening) = self.listening.take() {
            drop(listening.join());
        }
    }
}

/// One request on one connection.
fn serve(socket: TcpStream, config: Arc<rustls::ServerConfig>, answers: &Answers) -> std::io::Result<()> {
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let session = rustls::ServerConnection::new(config).map_err(std::io::Error::other)?;
    let mut stream = rustls::StreamOwned::new(session, socket);
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0; 1];
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let path = head.split(' ').nth(1).unwrap_or_default().trim_start_matches("/api/aiden/v1").to_owned();
    answers.asked.lock().unwrap().push(path.clone());
    if path == "/host/events" {
        // The chats of this computer: none.
        stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n")?;
        let snapshot = json!({
            "protocolVersion": 1, "streamId": "host", "sequence": 1, "timestamp": "1970-01-01T00:00:01.000Z",
            "type": "snapshot", "terminal": false,
            "payload": {
                "epoch": "epoch_1", "sequence": 1, "summaries": [], "runs": [], "workspaces": [], "bots": [],
            },
        });
        write!(stream, "id: epoch_1:1\nevent: snapshot\ndata: {}\n\n", aiden_json::to_string(&snapshot))?;
        while !answers.stopped.load(Ordering::SeqCst) {
            stream.write_all(b": heartbeat\n\n")?;
            stream.flush()?;
            aiden_e2e::pause(Duration::from_millis(20));
        }
        return Ok(());
    }
    let instance = answers.instance.as_str();
    let (status, body) = match path.as_str() {
        "/server" => (
            "200 OK",
            json!({
                "protocolVersion": 1, "instanceId": instance, "name": "Studio",
                "capabilities": ["chat:read", "host:events"], "features": ["host-events-v1"],
            }),
        ),
        "/health?detail=host" => (
            "200 OK",
            json!({
                "ok": true, "protocolVersion": 1, "instanceId": instance, "displayName": "Studio",
                "contractRevision": 77, "pairingRequests": false, "lastEventLoopStall": answers.stall.clone(),
            }),
        ),
        _ => ("404 Not Found", json!({ "error": { "code": "not_found", "message": "Not here." } })),
    };
    let body = aiden_json::to_string(&body);
    let length = body.len();
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}"
    )?;
    stream.conn.send_close_notify();
    stream.flush()
}

fn stall(detected_at_ms: i64, duration_ms: i64) -> Value {
    json!({
        "detectedAt": to_iso_string(detected_at_ms), "durationMs": duration_ms, "loadAverage": 14.2, "cpuCount": 8,
    })
}

fn connected(app: &AppHarness) -> bool {
    app.state().peers.cached_statuses.iter().any(|status| matches!(status.state, PeerSupervisorState::Connected { .. }))
}

fn freeze_toasts(app: &AppHarness) -> usize {
    app.state().live_toasts().iter().filter(|title| title.ends_with(" briefly froze")).count()
}

/// The other computer is gone, and this one looks at once, as it does after its own sleep.
fn wait_for_the_loss(app: &mut AppHarness) {
    app.state().peers.manager.wake();
    app.wait_until("the connection is lost", |a| !connected(a));
}

/// The button for people who do not wait for the next attempt.
fn reconnect(app: &mut AppHarness) {
    if app.button("Reconnect").is_some() {
        app.click_button("Reconnect");
    }
}

#[test]
fn a_paired_computer_that_froze_is_told_of_once_and_named_in_settings() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut app = AppHarness::launch(
        Options::default().with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    // Certificates are checked against the wall clock.
    let behind = SystemClock::new().now_ms() - app.clock.now_ms();
    app.clock.advance(u64::try_from(behind).unwrap_or_default());
    app.finish_lm_studio_onboarding();

    let other = TempRoot::new();
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a runtime");
    let studio = Arc::new(DesktopRemoteHost::new(DesktopRemoteConfig {
        user_data: other.path().to_path_buf(),
        app_version: "0.1.0".into(),
        platform: Platform::current(),
        clock: app.h.state().env.clock.clone(),
        profile: RuntimeProfileId::Development,
        loopback_only: true,
        diagnostics: None,
    }));
    drop(studio.set_enabled(&runtime, true).expect("the other computer serves"));
    let serving = studio.snapshot(Some(&runtime));
    let port = u16::try_from(serving.status.lan_port).expect("a port");
    let RemoteBeginPairingResult::Bootstrap(pairing) =
        studio.begin_pairing(&runtime, RemotePairingTransport::Lan).expect("a setup code")
    else {
        panic!("no setup code");
    };

    app.click_button("Settings");
    app.wait_until("Settings nav", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Connections");
    app.wait_until("Control other devices tab", |a| a.role("tab", "Control other devices").is_some());
    app.click_role("tab", "Control other devices");
    app.wait_until("No computers yet", |a| a.has_text("No computers yet"));
    app.click_key(PEER_ADD_DEVICE_BTN_KEY);
    app.wait_until("Enter setup code", |a| a.button("Enter setup code").is_some());
    app.click_button("Enter setup code");
    app.wait_until("setup form", |a| a.h.by_key(PEER_SETUP_ADDRESS_KEY).is_some());
    app.fill(PEER_SETUP_ADDRESS_KEY, &format!("https://127.0.0.1:{port}/api/aiden/v1"));
    app.fill(PEER_SETUP_CODE_KEY, &pairing.manual_code);
    app.click_button("Pair");
    app.wait_until("paired and connected", |a| !a.state().peers.cached_hosts.is_empty() && connected(a));
    if app.button("Done").is_some() {
        app.click_button("Done");
    }
    let name = app.state().peers.cached_hosts[0].name.clone();
    // An Aiden Rust reports no pause of its own.
    assert_eq!(app.state().peers.cached_statuses[0].last_event_loop_stall, None);

    // It goes away, and comes back with a pause of ten seconds ago.
    studio.stop_and_settle(runtime.handle());
    wait_for_the_loss(&mut app);
    let froze_at = app.clock.now_ms() - 10_000;
    let back = FrozenComputer::start(other.path(), port, &serving.instance_id, stall(froze_at, 6_200));
    app.wait_until("the notice", |a| freeze_toasts(a) == 1);
    assert_eq!(app.state().live_toasts(), [format!("{name} briefly froze")]);
    let sentence = format!(
        "{name} was unresponsive for 6.2 seconds because the host CPU was overloaded (load 14.2 across 8 cores)."
    );
    app.wait_until("the notice and the row say why", |a| {
        a.h.elements().iter().filter(|element| element.text.as_deref() == Some(sentence.as_str())).count() == 2
    });
    assert_eq!(back.asked("/health?detail=host"), 1);

    // Gone again and back: the same pause is not news, and its line stays under Ready.
    app.wait_for_toasts_to_clear();
    drop(back);
    wait_for_the_loss(&mut app);
    let back = FrozenComputer::start(other.path(), port, &serving.instance_id, stall(froze_at, 6_200));
    reconnect(&mut app);
    app.wait_until("it was asked again", |a| connected(a) && back.asked("/health?detail=host") == 1);
    app.wait_until("the row says why", |a| a.has_text("Ready") && a.has_text(&sentence));
    assert_eq!(freeze_toasts(&app), 0);

    // An older pause than five minutes says nothing, not even in the row; a new one does again.
    drop(back);
    wait_for_the_loss(&mut app);
    let old = app.clock.now_ms() - 301_000;
    let back = FrozenComputer::start(other.path(), port, &serving.instance_id, stall(old, 9_000));
    reconnect(&mut app);
    app.wait_until("it was asked", |a| connected(a) && back.asked("/health?detail=host") == 1);
    app.wait_until("the row says no more than Ready", |a| {
        a.has_text("Ready")
            && !a.has_text_containing("was unresponsive")
            && a.state().peers.cached_statuses[0].last_event_loop_stall.is_some()
    });
    assert_eq!(freeze_toasts(&app), 0);
    drop(back);
    wait_for_the_loss(&mut app);
    let new = app.clock.now_ms() - 1_000;
    let _back = FrozenComputer::start(other.path(), port, &serving.instance_id, stall(new, 12_000));
    reconnect(&mut app);
    app.wait_until("the next notice", |a| freeze_toasts(a) == 1);
}
