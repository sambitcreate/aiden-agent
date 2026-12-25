//! Rust-only: the engine's request contexts follow TS `session.fromPartition(browserPartition(...))`
//! (main/services/browser/service.ts). Electron keeps a `persist:` partition on disk and every
//! other partition in memory; the CEF engine must do the same across a restart. No TS test covers
//! the Electron behaviour itself, so this runs the real engine against a loopback page.

#![cfg(target_os = "macos")]

use std::io::{Read, Write};
use std::net::TcpListener;

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine, UserAction};
use serde_json::{Value, json};

use crate::generative_ui_containment::bundled_browser_engine;

/// Answers every request with a page; `/set` also sets a lasting cookie.
pub(crate) fn cookie_site() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            // One thread per connection: a socket the engine opened but never sent on must not
            // hold up the requests behind it.
            std::thread::spawn(move || {
                let mut buf = [0_u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]);
                let cookie =
                    if request.starts_with("GET /set ") { "set-cookie: k=v1; Max-Age=3600; Path=/\r\n" } else { "" };
                let body = "<!doctype html><title>cookies</title>";
                drop(write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\n{cookie}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                ));
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn cookie_of(engine: &SidecarBrowserEngine, tab: &str) -> Value {
    engine
        .interact(tab, "evaluate", json!({ "expression": "document.cookie" }))
        .expect("read document.cookie")
        .get("value")
        .cloned()
        .unwrap_or(Value::Null)
}

#[test]
fn a_named_profile_keeps_its_cookies_across_an_engine_restart_and_incognito_does_not() {
    let site = cookie_site();
    let profile = tempfile::tempdir().expect("engine profile");
    let engine = || SidecarBrowserEngine::with_binary(bundled_browser_engine()).with_profile_dir(profile.path().into());

    let first = engine();
    for profile_id in ["work", "incognito"] {
        first
            .create_page(UserAction::explicit(), "ws", profile_id, profile_id, Some(&format!("{site}/set")))
            .expect("open the cookie page");
        assert_eq!(cookie_of(&first, profile_id), json!("k=v1"), "{profile_id} has the cookie it was given");
    }
    first.shutdown();

    let second = engine();
    for (profile_id, expected) in [("work", "k=v1"), ("incognito", ""), ("other", "")] {
        second
            .create_page(UserAction::explicit(), "ws", profile_id, profile_id, Some(&format!("{site}/read")))
            .expect("open the cookie page again");
        assert_eq!(cookie_of(&second, profile_id), json!(expected), "{profile_id} after the engine restarts");
    }
    second.shutdown();
}

/// `import_cookies` before the profile ever opened a page: `browserSession(profileId)` makes the
/// partition's session there too, so the cookies are on disk.
#[test]
fn cookies_imported_before_a_profiles_first_page_are_there_after_a_restart() {
    let site = cookie_site();
    let profile = tempfile::tempdir().expect("engine profile");
    let engine = || SidecarBrowserEngine::with_binary(bundled_browser_engine()).with_profile_dir(profile.path().into());
    let cookie = json!({
        "name": "k", "value": "imported", "domain": "", "path": "/", "expires": 4_102_444_800_f64,
        "url": format!("{site}/"),
    });

    let first = engine();
    assert_eq!(first.import_cookies("profile-new", vec![cookie]).expect("import"), 1);
    first
        .create_page(UserAction::explicit(), "ws", "same", "profile-new", Some(&format!("{site}/read")))
        .expect("its first page");
    assert_eq!(cookie_of(&first, "same"), json!("k=imported"), "the profile's page finds them");
    first.shutdown();

    let second = engine();
    second
        .create_page(UserAction::explicit(), "ws", "after", "profile-new", Some(&format!("{site}/read")))
        .expect("a page after the restart");
    assert_eq!(cookie_of(&second, "after"), json!("k=imported"));
    second.shutdown();
}
