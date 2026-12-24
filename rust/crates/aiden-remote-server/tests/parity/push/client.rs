//! port-of: main/services/push/push-client.test.ts
//!
//! Against a loopback relay: nothing here leaves the computer.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_remote_proto::push::ApnsEnvironment;
use aiden_remote_server::push::client::{PUSH_RELAY_ORIGIN, PUSH_SEND_TIMEOUT};
use aiden_remote_server::push::contract::{AlertChannel, PushAlertKind};
use aiden_remote_server::push::{PushOutcome, PushSender as _, RelaySendRequest, RelaySender};

fn request() -> RelaySendRequest {
    RelaySendRequest::Alert {
        token: "a".repeat(64),
        kind: PushAlertKind::Test,
        thread: "test".to_owned(),
        pairing: "0123456789abcdef".to_owned(),
        sealed: "c2VhbGVkLXRlc3QtcGF5bG9hZA==".to_owned(),
        channel: AlertChannel::Ios { environment: ApnsEnvironment::Production, category: None, time_sensitive: false },
    }
}

fn env(pairs: &[(&str, &str)]) -> EnvSnapshot {
    EnvSnapshot::from_pairs(pairs.iter().copied())
}

const SECRET: (&str, &str) = ("AIDEN_PUSH_RELAY_TOKEN", "host-sender-secret");

/// A relay that answers each request with the next status, or never when they run out. Returns its
/// origin and the requests it read.
fn relay(statuses: Vec<&'static str>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        let mut held = Vec::new();
        let mut statuses = statuses.into_iter();
        while let Ok((mut stream, _)) = listener.accept() {
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut text = String::new();
            let mut buffer = [0; 4_096];
            // The body is the last thing sent and ends the JSON object.
            while !text.ends_with('}') {
                match stream.read(&mut buffer) {
                    Ok(read) if read > 0 => text.push_str(&String::from_utf8_lossy(&buffer[..read])),
                    _ => break,
                }
            }
            log.lock().unwrap().push(text);
            match statuses.next() {
                Some(status) => {
                    let head = format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                    stream.write_all(head.as_bytes()).unwrap();
                }
                None => held.push(stream),
            }
        }
    });
    (origin, seen)
}

/// ts: refuses invalid origins and only sends to the configured fixed origin with redirect: error
#[tokio::test]
async fn refuses_invalid_origins_and_only_sends_to_the_configured_origin_without_redirects() {
    for origin in [
        "https://relay.example.com/extra/path",
        "https://relay.example.com/?q=1",
        "http://relay.example.com",
        "relay.example.com",
    ] {
        assert!(RelaySender::new(origin, &env(&[SECRET]), PUSH_SEND_TIMEOUT).is_err(), "{origin}");
    }
    let (elsewhere, followed) = relay(vec!["200 OK"]);
    let location: &'static str = format!("307 Temporary Redirect\r\nlocation: {elsewhere}/v1/send").leak();
    let (origin, seen) = relay(vec!["200 OK", location]);
    let sender = RelaySender::new(&origin, &env(&[SECRET]), PUSH_SEND_TIMEOUT).unwrap();
    assert!(sender.is_configured());
    assert_eq!(sender.send(request()).await, PushOutcome::Sent);
    {
        let seen = seen.lock().unwrap();
        let (head, body) = seen[0].split_once("\r\n\r\n").unwrap();
        let head = head.to_ascii_lowercase();
        assert!(head.starts_with("post /v1/send http/1.1"), "{head}");
        assert!(head.contains("authorization: bearer host-sender-secret"), "{head}");
        assert_eq!(aiden_json::parse(body).unwrap(), request().to_value());
    }
    assert_eq!(sender.send(request()).await, PushOutcome::Dropped);
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert_eq!(followed.lock().unwrap().len(), 0, "a redirect is never followed");
}

/// ts: a slow relay times out, returns dropped, and is never retried
#[tokio::test]
async fn a_slow_relay_times_out_returns_dropped_and_is_never_retried() {
    let (origin, seen) = relay(Vec::new());
    let sender = RelaySender::new(&origin, &env(&[SECRET]), Duration::from_millis(200)).unwrap();
    assert_eq!(sender.send(request()).await, PushOutcome::Dropped);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

/// ts: AIDEN_PUSH=0, empty origin, and missing auth token send nothing
#[tokio::test]
async fn aiden_push_0_empty_origin_and_missing_auth_token_send_nothing() {
    let (origin, seen) = relay(vec!["200 OK"; 3]);
    let sender =
        |origin: &str, pairs: &[(&str, &str)]| RelaySender::new(origin, &env(pairs), PUSH_SEND_TIMEOUT).unwrap();
    let disabled = sender(&origin, &[SECRET, ("AIDEN_PUSH", "0")]);
    assert_eq!(disabled.send(request()).await, PushOutcome::Dropped);
    for unconfigured in [sender("", &[SECRET]), sender(&origin, &[])] {
        assert!(!unconfigured.is_configured());
        assert_eq!(unconfigured.send(request()).await, PushOutcome::Dropped);
    }
    assert_eq!(seen.lock().unwrap().len(), 0);
}

/// ts: maps 410 to gone and other non-2xx statuses to dropped
#[tokio::test]
async fn maps_410_to_gone_and_other_non_2xx_statuses_to_dropped() {
    let (origin, _) = relay(vec!["410 Gone", "429 Too Many Requests", "502 Bad Gateway"]);
    let sender = RelaySender::new(&origin, &env(&[SECRET]), PUSH_SEND_TIMEOUT).unwrap();
    for expected in [PushOutcome::Gone, PushOutcome::Dropped, PushOutcome::Dropped] {
        assert_eq!(sender.send(request()).await, expected);
    }
}

/// rust-only: the built in origin is empty or an https origin and an app without one is off
#[tokio::test]
async fn the_built_in_origin_is_empty_or_an_https_origin_and_an_app_without_one_is_off() {
    assert!(PUSH_RELAY_ORIGIN.is_empty() || PUSH_RELAY_ORIGIN.starts_with("https://"));
    assert!(RelaySender::new(PUSH_RELAY_ORIGIN, &env(&[SECRET]), PUSH_SEND_TIMEOUT).is_ok());
    // A sender token alone turns nothing on.
    assert_eq!(RelaySender::from_env(&env(&[SECRET])).is_configured(), !PUSH_RELAY_ORIGIN.is_empty());
}
