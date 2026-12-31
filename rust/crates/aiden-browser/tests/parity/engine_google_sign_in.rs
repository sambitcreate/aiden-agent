//! Rust-only: `applyBrowserGuestIdentityHeaders` (main/services/browser/core.ts) on the wire. TS
//! rewrites every request in `onBeforeSendHeaders`: `https://accounts.google.com` gets a current
//! Firefox `User-Agent` and no `sec-ch-ua*` client hints, every other host keeps the Chromium
//! identity. The CEF engine applies the Google rule by pausing that host's requests through CDP
//! `Fetch`. This runs the real engine against a loopback TLS server that the engine's
//! `--host-resolver-rules` maps both hosts onto (never the real network); the self-signed
//! certificate is accepted through `Security.setIgnoreCertificateErrors` on the tab only.

#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use aiden_browser::core_helpers::browser_google_sign_in_user_agent;
use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine, UserAction};
use serde_json::json;

use crate::generative_ui_containment::bundled_browser_engine;

type Seen = Arc<Mutex<Vec<(String, HashMap<String, String>)>>>;

/// An HTTPS server for `accounts.google.com` and `www.example.test` that records each request's
/// `Host` + path and headers (names lowercased).
#[allow(deprecated, reason = "ring is the workspace's only rustls provider (aiden_net_trust::ring_provider)")]
fn tls_site() -> (u16, Seen) {
    tls_site_with(|_| "<!doctype html><title>identity</title>".to_owned())
}

/// [`tls_site`] answering each `Host` + path with `body`.
#[allow(deprecated, reason = "ring is the workspace's only rustls provider (aiden_net_trust::ring_provider)")]
fn tls_site_with(body: impl Fn(&str) -> String + Send + Sync + 'static) -> (u16, Seen) {
    let body = Arc::new(body);
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["accounts.google.com".to_owned(), "www.example.test".to_owned()])
            .expect("self-signed certificate");
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(signing_key.serialize_der().into());
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], key)
        .expect("server certificate");
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let seen: Seen = Arc::default();
    let record = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let (config, record, body) = (Arc::clone(&config), Arc::clone(&record), Arc::clone(&body));
            std::thread::spawn(move || {
                let Ok(conn) = rustls::ServerConnection::new(config) else { return };
                let mut tls = rustls::StreamOwned::new(conn, stream);
                let mut raw = Vec::new();
                let mut buf = [0_u8; 4096];
                while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                    match tls.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&raw).into_owned();
                let mut lines = text.split("\r\n");
                let path = lines.next().and_then(|l| l.split(' ').nth(1)).unwrap_or_default().to_owned();
                let headers: HashMap<String, String> = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                    .collect();
                let host = headers.get("host").cloned().unwrap_or_default();
                let target = format!("{host}{path}");
                let body = body(&target);
                record.lock().unwrap_or_else(PoisonError::into_inner).push((target, headers));
                drop(write!(
                    tls,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                ));
                drop(tls.flush());
            });
        }
    });
    (port, seen)
}

#[allow(
    clippy::disallowed_methods,
    reason = "waits in real time for the real engine's request to reach the loopback server"
)]
fn headers_for(seen: &Seen, target: &str) -> HashMap<String, String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some((_, headers)) =
            seen.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|(url, _)| url == target)
        {
            return headers.clone();
        }
        assert!(Instant::now() < deadline, "no request reached {target}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn google_sign_in_gets_the_firefox_identity_without_client_hints_and_other_hosts_keep_chromium() {
    let (port, seen) = tls_site();
    let rules = format!(
        "--host-resolver-rules=MAP accounts.google.com 127.0.0.1:{port}, MAP www.example.test 127.0.0.1:{port}, MAP * ~NOTFOUND"
    );
    let engine = SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral().with_engine_args(vec![rules]);
    engine.create_page(UserAction::explicit(), "ws", "tab", "default", None).expect("open a tab");
    engine
        .interact(
            "tab",
            "cdp",
            json!({ "method": "Security.setIgnoreCertificateErrors", "params": { "ignore": true } }),
        )
        .expect("accept the loopback certificate on this tab");

    // The map must hold before any Google URL is opened: the other host proves it, and the test
    // stops there otherwise (never the real network).
    engine.navigate("tab", "https://www.example.test/page").expect("open another https host");
    let other = headers_for(&seen, "www.example.test/page");
    let ua = other.get("user-agent").cloned().unwrap_or_default();
    assert!(ua.contains("Chrome/") && !ua.contains("Firefox"), "other hosts keep the Chromium identity: {ua}");
    assert!(other.contains_key("sec-ch-ua"), "a trustworthy origin keeps its client hints: {other:?}");

    engine.navigate("tab", "https://accounts.google.com/signin").expect("open the sign-in page");
    let google = headers_for(&seen, "accounts.google.com/signin");
    let now = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
    assert_eq!(
        google.get("user-agent").map(String::as_str),
        Some(browser_google_sign_in_user_agent("darwin", now).as_str()),
        "the sign-in host sees a current Firefox: {google:?}"
    );
    let hints: Vec<&String> = google.keys().filter(|k| k.starts_with("sec-ch-ua")).collect();
    assert!(hints.is_empty(), "Firefox sends no UA Client Hints: {hints:?}");
    assert!(google.contains_key("accept"), "other headers stay: {google:?}");
    engine.shutdown();
}

/// Rust-only: the same rule for a sign-in frame inside another site's page. Site isolation runs
/// the `accounts.google.com` iframe in its own renderer (an out-of-process iframe with its own
/// DevTools session), and TS's `onBeforeSendHeaders` covers every request of the session, so the
/// frame's document and its own subresources both get the Firefox identity.
#[test]
fn a_google_sign_in_frame_inside_another_site_gets_the_firefox_identity_for_its_own_requests() {
    let (port, seen) = tls_site_with(|target| match target.split_once('/') {
        Some((h, "embed")) if h.starts_with("www.example.test") => {
            r#"<!doctype html><title>embed</title><iframe src="https://accounts.google.com/frame"></iframe>"#.to_owned()
        }
        Some((h, "frame")) if h.starts_with("accounts.google.com") => {
            r#"<!doctype html><title>frame</title><script>fetch("/frame-fetch")</script><img src="/frame-image.png">"#
                .to_owned()
        }
        _ => "<!doctype html><title>identity</title>".to_owned(),
    });
    let rules = format!(
        "--host-resolver-rules=MAP accounts.google.com 127.0.0.1:{port}, MAP www.example.test 127.0.0.1:{port}, MAP * ~NOTFOUND"
    );
    let engine = SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral().with_engine_args(vec![rules]);
    engine.create_page(UserAction::explicit(), "ws", "tab", "default", None).expect("open a tab");
    engine
        .interact(
            "tab",
            "cdp",
            json!({ "method": "Security.setIgnoreCertificateErrors", "params": { "ignore": true } }),
        )
        .expect("accept the loopback certificate on this tab");

    // The map must hold before any Google URL is opened (never the real network).
    engine.navigate("tab", "https://www.example.test/page").expect("open another https host");
    let other = headers_for(&seen, "www.example.test/page");
    assert!(other.get("user-agent").is_some_and(|ua| ua.contains("Chrome/")), "{other:?}");

    engine.navigate("tab", "https://www.example.test/embed").expect("open a page embedding sign-in");
    let embed = headers_for(&seen, "www.example.test/embed");
    assert!(!embed.get("user-agent").is_some_and(|ua| ua.contains("Firefox")), "the embedding page keeps Chromium");
    let now = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
    let firefox = browser_google_sign_in_user_agent("darwin", now);
    for target in
        ["accounts.google.com/frame", "accounts.google.com/frame-fetch", "accounts.google.com/frame-image.png"]
    {
        let headers = headers_for(&seen, target);
        assert_eq!(headers.get("user-agent"), Some(&firefox), "{target} sees a current Firefox: {headers:?}");
        let hints: Vec<&String> = headers.keys().filter(|k| k.starts_with("sec-ch-ua")).collect();
        assert!(hints.is_empty(), "{target}: Firefox sends no UA Client Hints: {hints:?}");
    }
    let frames = engine.interact("tab", "frames", json!({})).expect("frames");
    let urls: Vec<&str> = frames["frames"].as_array().into_iter().flatten().filter_map(|f| f["url"].as_str()).collect();
    assert_eq!(urls, vec!["https://www.example.test/embed", "https://accounts.google.com/frame"], "{frames}");
    engine.shutdown();
}

/// Rust-only: a page's own sign-in window (`popup_windows.rs`) is a page of the same session, so its
/// very first request already has the Firefox identity, and one for another host keeps the guest one.
#[test]
fn a_sign_in_window_asks_google_as_firefox_from_its_first_request() {
    let (port, seen) = tls_site();
    let rules = format!(
        "--host-resolver-rules=MAP accounts.google.com 127.0.0.1:{port}, MAP www.example.test 127.0.0.1:{port}, MAP * ~NOTFOUND"
    );
    // A window has asked before anybody could tell it to accept the certificate, as the tab above is.
    let engine = SidecarBrowserEngine::with_binary(bundled_browser_engine())
        .ephemeral()
        .with_engine_args(vec![rules, "--ignore-certificate-errors".to_owned()])
        .with_test_hooks();
    engine.create_page(UserAction::explicit(), "ws", "tab", "default", None).expect("open a tab");
    engine.test_hook("test_windows", json!({})).expect("the engine keeps its windows off the screen");
    // The map must hold before any Google URL is opened (never the real network).
    engine.navigate("tab", "https://www.example.test/page").expect("open another https host");
    let tab = headers_for(&seen, "www.example.test/page");

    let open = |url: &str| {
        let open = format!("!!window.open('{url}', '_blank', 'width=500,height=600')");
        let opened = engine.interact("tab", "evaluate", json!({ "expression": open })).expect("window.open");
        assert_eq!(opened["value"], json!(true), "{url}");
    };
    open("https://www.example.test/window");
    let other = headers_for(&seen, "www.example.test/window");
    for name in ["user-agent", "sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"] {
        assert!(other.contains_key(name), "{name}: {other:?}");
        assert_eq!(other.get(name), tab.get(name), "{name} is the tab's");
    }

    open("https://accounts.google.com/o/oauth2");
    let google = headers_for(&seen, "accounts.google.com/o/oauth2");
    let now = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
    assert_eq!(
        google.get("user-agent").map(String::as_str),
        Some(browser_google_sign_in_user_agent("darwin", now).as_str()),
        "{google:?}"
    );
    let hints: Vec<&String> = google.keys().filter(|k| k.starts_with("sec-ch-ua")).collect();
    assert!(hints.is_empty(), "Firefox sends no UA Client Hints: {hints:?}");
    engine.shutdown();
}
