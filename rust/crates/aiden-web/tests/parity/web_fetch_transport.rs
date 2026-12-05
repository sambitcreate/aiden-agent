//! port-of: main/services/web-fetch-transport.test.ts

use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_web::is_public_address;
use aiden_web::transport::{
    AllowAddress, CancelProbe, FetchError, Lookup, WebFetchErrorKind, WebFetchOptions, fetch_public_page,
    normalize_web_fetch_url, normalize_web_fetch_value,
};
use url::Url;

use crate::support::{RawServer, Reply, chunked_start, gzip, http};

fn loopback_only() -> AllowAddress {
    Arc::new(|address: &str| address == "127.0.0.1")
}

fn options() -> WebFetchOptions {
    WebFetchOptions { allow_address: Some(loopback_only()), ..WebFetchOptions::default() }
}

fn resolves_to(addresses: &[&str]) -> Arc<dyn Lookup> {
    let list: Vec<IpAddr> = addresses.iter().map(|a| a.parse().unwrap()).collect();
    Arc::new(move |_: &str| -> std::io::Result<Vec<IpAddr>> { Ok(list.clone()) })
}

fn kind_of(result: Result<impl std::fmt::Debug, FetchError>) -> WebFetchErrorKind {
    match result {
        Err(FetchError::Web(e)) => e.kind,
        other => panic!("expected a WebFetchError, got {other:?}"),
    }
}

fn url(s: &str) -> Url {
    Url::parse(s).unwrap()
}

/// ts: only public unicast addresses are reachable
#[test]
fn only_public_unicast_addresses_are_reachable() {
    for address in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111", "::ffff:8.8.8.8"] {
        assert!(is_public_address(address), "{address}");
    }
    for address in [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "224.0.0.1",
        "::1",
        "::",
        "::ffff:127.0.0.1",
        "::ffff:7f00:1",
        "::ffff:a9fe:a9fe",
        "fe80::1",
        "fd00::1",
        "64:ff9b::a00:1",
        "2001:db8::1",
        "ff02::1",
        "localhost",
        "",
    ] {
        assert!(!is_public_address(address), "{address}");
    }
}

/// ts: model-supplied URLs are http(s) without credentials; bare hosts get https
#[test]
fn model_supplied_urls_are_http_s_without_credentials_bare_hosts_get_https() {
    assert_eq!(normalize_web_fetch_url(" example.com/pricing#plans ").unwrap().as_str(), "https://example.com/pricing");
    assert_eq!(normalize_web_fetch_url("http://example.com/a?b=1").unwrap().as_str(), "http://example.com/a?b=1");
    assert_eq!(
        normalize_web_fetch_value(&aiden_json::Value::Number(42.0)).unwrap_err().kind,
        WebFetchErrorKind::InvalidUrl
    );
    let long = format!("https://example.com/{}", "a".repeat(2_100));
    for bad in [
        "",
        "ftp://example.com",
        "file:///etc/passwd",
        "https://user:secret@example.com",
        "javascript:alert(1)",
        long.as_str(),
    ] {
        assert_eq!(normalize_web_fetch_url(bad).unwrap_err().kind, WebFetchErrorKind::InvalidUrl, "{bad}");
    }
}

/// ts: a page on this computer is refused by default, by address and by name
#[test]
fn a_page_on_this_computer_is_refused_by_default_by_address_and_by_name() {
    let server = RawServer::start(|_| Reply::Bytes(http(200, &[], b"secret")));
    assert_eq!(
        kind_of(fetch_public_page(&url(&server.origin()), &WebFetchOptions::default())),
        WebFetchErrorKind::BlockedAddress
    );
    // A public-looking name that resolves to loopback is refused before connecting.
    let by_name = WebFetchOptions { lookup: Some(resolves_to(&["127.0.0.1"])), ..WebFetchOptions::default() };
    let target = url(&format!("http://pages.example:{}/", server.port()));
    assert_eq!(kind_of(fetch_public_page(&target, &by_name)), WebFetchErrorKind::BlockedAddress);
    assert_eq!(server.hits(), 0);
}

/// ts: a name with one private answer among public ones is refused
#[test]
fn a_name_with_one_private_answer_among_public_ones_is_refused() {
    let mixed =
        WebFetchOptions { lookup: Some(resolves_to(&["93.184.216.34", "10.0.0.7"])), ..WebFetchOptions::default() };
    assert_eq!(kind_of(fetch_public_page(&url("http://mixed.example/"), &mixed)), WebFetchErrorKind::BlockedAddress);
}

/// ts: every redirect is checked again
#[test]
fn every_redirect_is_checked_again() {
    let server = RawServer::start(|request| {
        let path = request.path.as_str();
        if path == "/to-private" {
            Reply::Bytes(http(302, &[("Location", "http://10.0.0.1/admin")], b""))
        } else if path == "/to-file" {
            Reply::Bytes(http(302, &[("Location", "file:///etc/passwd")], b""))
        } else if let Some(n) = path.strip_prefix("/loop") {
            let next = format!("/loop{}", n.parse::<u32>().unwrap_or(0) + 1);
            Reply::Bytes(http(302, &[("Location", &next)], b""))
        } else if path == "/moved" {
            Reply::Bytes(http(301, &[("Location", "/final")], b""))
        } else {
            Reply::Bytes(http(200, &[("Content-Type", "text/plain; charset=utf-8")], format!("at {path}").as_bytes()))
        }
    });
    let origin = server.origin();
    let o = options();
    assert_eq!(
        kind_of(fetch_public_page(&url(&format!("{origin}/to-private")), &o)),
        WebFetchErrorKind::BlockedAddress
    );
    assert_eq!(kind_of(fetch_public_page(&url(&format!("{origin}/to-file")), &o)), WebFetchErrorKind::InvalidUrl);
    assert_eq!(kind_of(fetch_public_page(&url(&format!("{origin}/loop")), &o)), WebFetchErrorKind::TooManyRedirects);
    let page = fetch_public_page(&url(&format!("{origin}/moved")), &o).unwrap();
    assert_eq!(page.url, format!("{origin}/final"));
    assert_eq!(page.body, "at /final");
}

/// ts: pages are decoded and bounded; non-text content and errors are refused
#[test]
fn pages_are_decoded_and_bounded_non_text_content_and_errors_are_refused() {
    let server = RawServer::start(|request| match request.path.as_str() {
        "/gzip" => Reply::Bytes(http(
            200,
            &[("Content-Type", "text/html"), ("Content-Encoding", "gzip")],
            &gzip(b"<p>compressed</p>"),
        )),
        "/latin1" => {
            Reply::Bytes(http(200, &[("Content-Type", "text/plain; charset=iso-8859-1")], &[0x63, 0x61, 0x66, 0xe9]))
        }
        "/large" => Reply::Bytes(http(200, &[("Content-Type", "text/plain")], "x".repeat(5_000).as_bytes())),
        "/pdf" => Reply::Bytes(http(200, &[("Content-Type", "application/pdf")], b"%PDF")),
        "/missing" => Reply::Bytes(http(404, &[("Content-Type", "text/html")], b"not here")),
        // Never answers, so the request times out.
        _ => Reply::Hang,
    });
    let origin = server.origin();
    let o = options();
    assert_eq!(fetch_public_page(&url(&format!("{origin}/gzip")), &o).unwrap().body, "<p>compressed</p>");
    assert_eq!(fetch_public_page(&url(&format!("{origin}/latin1")), &o).unwrap().body, "café");
    let large =
        fetch_public_page(&url(&format!("{origin}/large")), &WebFetchOptions { max_bytes: Some(1_000), ..options() })
            .unwrap();
    assert_eq!(large.body.len(), 1_000);
    assert!(large.truncated);
    assert_eq!(kind_of(fetch_public_page(&url(&format!("{origin}/pdf")), &o)), WebFetchErrorKind::UnsupportedContent);
    match fetch_public_page(&url(&format!("{origin}/missing")), &o) {
        Err(FetchError::Web(e)) => {
            assert_eq!(e.kind, WebFetchErrorKind::HttpStatus);
            assert_eq!(e.status, Some(404));
            assert!(e.message().contains("404"));
        }
        other => panic!("{other:?}"),
    }
    let hang = WebFetchOptions { timeout: Some(Duration::from_millis(50)), ..options() };
    assert_eq!(kind_of(fetch_public_page(&url(&format!("{origin}/hang")), &hang)), WebFetchErrorKind::Timeout);
}

fn stop_after(ms: u64) -> CancelProbe {
    let flag = Arc::new(AtomicBool::new(false));
    let setter = flag.clone();
    std::thread::spawn(move || {
        // Wait without sleeping: a channel that never receives times out after `ms`.
        let (_tx, rx) = std::sync::mpsc::channel::<()>();
        let _waited = rx.recv_timeout(Duration::from_millis(ms));
        setter.store(true, Ordering::SeqCst);
    });
    Arc::new(move || flag.load(Ordering::SeqCst).then(|| "stopped".to_owned()))
}

/// ts: stopping the turn rejects with the caller's reason, not a fetch error
#[test]
fn stopping_the_turn_rejects_with_the_caller_s_reason_not_a_fetch_error() {
    let server = RawServer::start(|_| Reply::Hang);
    let o = WebFetchOptions { cancel: Some(stop_after(20)), ..options() };
    match fetch_public_page(&url(&format!("{}/hang", server.origin())), &o) {
        Err(FetchError::Aborted(reason)) => assert!(reason.contains("stopped")),
        other => panic!("{other:?}"),
    }
}

/// ts: a compressed page that stalls or drops after its headers still settles
#[test]
fn a_compressed_page_that_stalls_or_drops_after_its_headers_still_settles() {
    let server = RawServer::start(|request| {
        let partial = chunked_start(
            &[("Content-Type", "text/html"), ("Content-Encoding", "gzip")],
            &gzip(b"<p>never finished</p>")[..12],
        );
        if request.path == "/reset" {
            Reply::WriteThenClose(partial, Duration::from_millis(20))
        } else {
            Reply::WriteThenStall(partial)
        }
    });
    let origin = server.origin();
    assert_eq!(kind_of(fetch_public_page(&url(&format!("{origin}/reset")), &options())), WebFetchErrorKind::Network);
    let short = WebFetchOptions { timeout: Some(Duration::from_millis(50)), ..options() };
    assert_eq!(kind_of(fetch_public_page(&url(&format!("{origin}/stall")), &short)), WebFetchErrorKind::Timeout);
    let stopped = WebFetchOptions { cancel: Some(stop_after(50)), ..options() };
    match fetch_public_page(&url(&format!("{origin}/stall")), &stopped) {
        Err(FetchError::Aborted(reason)) => assert!(reason.contains("stopped")),
        other => panic!("{other:?}"),
    }
}
