//! port-of: main/services/browser/files-browser.test.ts
//!
//! TS drives Playwright Chromium and projects the preview header from a `context.route` hook
//! that calls `authorizationForRequest`. The port runs the real bundled CEF engine
//! (`SidecarBrowserEngine::with_binary`), whose request hook does the same exact-grant lookup
//! from the grants `set_preview_grants` pushes (as `BrowserService::sync_preview_grants` does in
//! the app). TS's `outgoing` log (URL + whether the hook attached the header) is read where the
//! request lands: `BrowserFileService::observe_requests`. Loopback only.

#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::Clock as _;

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine, UserAction};
use aiden_browser::files::{
    BROWSER_PREVIEW_AUTH_HEADER, BrowserFileService, BrowserFileServiceOptions, BrowserFileWorkspace,
};
use serde_json::{Value, json};
use url::Url;

use crate::generative_ui_containment::bundled_browser_engine;

type Headers = HashMap<String, String>;

/// The TS `receiver`: echoes CORS for the caller, redirects on `?redirect=`, serves `/frame`
/// as HTML and everything else as `received`; records every request's headers.
fn receiver(received: Arc<Mutex<Vec<Headers>>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let received = Arc::clone(&received);
            std::thread::spawn(move || {
                let mut raw = Vec::new();
                let mut buf = [0_u8; 4096];
                while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&raw).into_owned();
                let mut lines = text.split("\r\n");
                let target = lines.next().unwrap_or_default().split(' ').nth(1).unwrap_or("/").to_owned();
                let headers: Headers = lines
                    .take_while(|l| !l.is_empty())
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                    .collect();
                let origin = headers.get("origin").cloned().unwrap_or_else(|| "*".to_owned());
                received.lock().unwrap().push(headers);
                let requested = Url::parse(&format!("http://localhost{target}")).unwrap();
                let redirect = requested.query_pairs().find(|(k, _)| k == "redirect").map(|(_, v)| v.into_owned());
                let cors =
                    format!("access-control-allow-origin: {origin}\r\naccess-control-allow-credentials: true\r\n");
                let reply = if let Some(location) = redirect {
                    format!(
                        "HTTP/1.1 302 Found\r\n{cors}location: {location}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                    )
                } else if requested.path() == "/frame" {
                    let body = "<body>Cross-origin frame</body>";
                    format!(
                        "HTTP/1.1 200 OK\r\n{cors}content-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\n{cors}content-type: text/plain\r\ncontent-length: 8\r\nconnection: close\r\n\r\nreceived"
                    )
                };
                drop(stream.write_all(reply.as_bytes()));
            });
        }
    });
    format!("http://127.0.0.1:{port}/collect")
}

fn evaluate(engine: &SidecarBrowserEngine, tab: &str, expression: &str) -> Value {
    engine
        .interact(tab, "evaluate", json!({ "expression": expression }))
        .unwrap_or_else(|e| panic!("evaluate {expression}: {e}"))
        .get("value")
        .cloned()
        .unwrap_or(Value::Null)
}

/// `page.evaluate(async (url) => { try { return await (await fetch(url, {credentials:"include"})).text(); } catch { return "blocked"; } }, url)`.
fn fetch_text_expression(url: &str) -> String {
    format!(
        "(async () => {{ try {{ return await (await fetch({}, {{ credentials: 'include' }})).text(); }} catch {{ return 'blocked'; }} }})()",
        serde_json::to_string(url).unwrap()
    )
}

/// `page.frameLocator('iframe[name="attacker"]').locator("body").waitFor()`: the index of the
/// attacker frame once its document has loaded.
fn attacker_frame(engine: &SidecarBrowserEngine, tab: &str, frame_url: &str) -> u64 {
    let clock = aiden_core::SystemClock::new();
    let deadline = clock.monotonic() + Duration::from_secs(10);
    loop {
        let frames = engine.interact(tab, "frames", json!({})).expect("list frames");
        let found = frames["frames"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|f| f["name"] == "attacker" && f["url"] == frame_url);
        if let Some(index) = found.and_then(|f| f["index"].as_u64()) {
            let body = engine
                .interact(
                    tab,
                    "evaluate",
                    json!({ "expression": "document.body ? document.body.textContent : ''", "frame": index }),
                )
                .ok()
                .and_then(|v| v.get("value").cloned());
            if body == Some(json!("Cross-origin frame")) {
                return index;
            }
        }
        assert!(clock.monotonic() < deadline, "the attacker frame never loaded: {frames}");
        std::thread::park_timeout(Duration::from_millis(50));
    }
}

/// ts: Chromium previews load exact assets without leaking another grant through cookies or cross-port requests
#[test]
fn chromium_previews_load_exact_assets_without_leaking_another_grant_through_cookies_or_cross_port_requests() {
    let dir = tempfile::Builder::new().prefix("aiden-preview-browser-").tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let lookup_root = root.clone();
    let service = BrowserFileService::new(BrowserFileServiceOptions {
        get_workspace: Arc::new(move |id| {
            (id == "workspace").then(|| BrowserFileWorkspace {
                id: "workspace".to_owned(),
                folder_path: Some(lookup_root.clone()),
                permission: "full".to_owned(),
            })
        }),
        before_read: None,
        before_discovery_read: None,
        on_lifecycle: None,
    });
    let received: Arc<Mutex<Vec<Headers>>> = Arc::default();
    let outgoing: Arc<Mutex<Vec<(String, bool)>>> = Arc::default();
    let log = Arc::clone(&outgoing);
    service.observe_requests(Arc::new(move |url, authorized| log.lock().unwrap().push((url.to_owned(), authorized))));
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();

    std::fs::write(
        root.join("first.html"),
        r#"<link rel="stylesheet" href="first.css"><script src="first.js"></script><p>First approved document</p>"#,
    )
    .unwrap();
    std::fs::write(root.join("first.css"), "p{color:rgb(12, 34, 56)}").unwrap();
    std::fs::write(root.join("first.js"), "globalThis.previewScriptLoaded = true;").unwrap();
    std::fs::write(root.join("second.html"), "<p>Second private grant</p>").unwrap();
    let assets = vec!["first.css".to_owned(), "first.js".to_owned()];
    let first = rt.block_on(service.open("workspace", "first.html", None, Some(&assets), None)).expect("open first");
    let second = rt.block_on(service.open("workspace", "second.html", None, None, None)).expect("open second");
    let first_url = Url::parse(&first.url).unwrap();
    let second_url = Url::parse(&second.url).unwrap();
    assert_ne!(first_url.origin(), second_url.origin());
    let receiver_url = receiver(Arc::clone(&received));

    let profile = tempfile::tempdir().expect("engine profile");
    let engine = SidecarBrowserEngine::with_binary(bundled_browser_engine()).with_profile_dir(profile.path().into());
    engine.set_preview_grants(&service.preview_grants()).expect("push the preview grants");
    engine
        .create_page(UserAction::explicit(), "workspace", "first", "default", Some(&first.url))
        .expect("open the first preview");
    engine
        .create_page(UserAction::explicit(), "workspace", "second", "default", Some(&second.url))
        .expect("open the second preview");

    assert_eq!(
        evaluate(&engine, "first", "getComputedStyle(document.querySelector('p')).color"),
        json!("rgb(12, 34, 56)")
    );
    assert_eq!(evaluate(&engine, "first", "globalThis.previewScriptLoaded"), json!(true));
    assert_eq!(
        engine.cookies_list(None).expect("list cookies")["cookies"],
        json!([]),
        "preview grants must never become host-wide cookies"
    );
    let asset_url = first_url.join("first.css").unwrap().to_string();
    assert_eq!(
        evaluate(
            &engine,
            "first",
            &format!("(async () => (await fetch({})).text())()", serde_json::to_string(&asset_url).unwrap())
        ),
        json!("p{color:rgb(12, 34, 56)}")
    );
    evaluate(
        &engine,
        "first",
        &format!(
            "(async () => {{ await fetch({}, {{ credentials: 'include' }}); }})()",
            serde_json::to_string(&receiver_url).unwrap()
        ),
    );
    let mut second_plain = second_url.clone();
    second_plain.set_query(None);
    let redirect: String = url::form_urlencoded::byte_serialize(second_plain.as_str().as_bytes()).collect();
    for target in [second_plain.to_string(), format!("{receiver_url}?redirect={redirect}")] {
        let result = evaluate(&engine, "first", &fetch_text_expression(&target));
        assert!(!result.as_str().unwrap_or_default().contains("Second private grant"), "{target} leaked: {result}");
    }
    let frame_url = Url::parse(&receiver_url).unwrap().join("/frame").unwrap().to_string();
    evaluate(
        &engine,
        "first",
        &format!(
            "(() => {{ const frame = document.createElement('iframe'); frame.name = 'attacker'; frame.src = {}; document.body.append(frame); }})()",
            serde_json::to_string(&frame_url).unwrap()
        ),
    );
    let frame = attacker_frame(&engine, "first", &frame_url);
    let frame_result = engine
        .interact("first", "evaluate", json!({ "expression": fetch_text_expression(&asset_url), "frame": frame }))
        .expect("fetch from the attacker frame");
    assert_eq!(frame_result["value"], json!("blocked"));

    let received = received.lock().unwrap().clone();
    assert!(received.len() >= 3, "{received:?}");
    for headers in &received {
        assert_eq!(headers.get("cookie"), None);
        assert_eq!(headers.get(&BROWSER_PREVIEW_AUTH_HEADER.to_ascii_lowercase()), None);
    }
    let outgoing = outgoing.lock().unwrap().clone();
    assert!(outgoing.iter().any(|(url, authorized)| *url == asset_url && *authorized), "{outgoing:?}");
    assert!(
        outgoing.iter().any(|(url, authorized)| *url == asset_url && !*authorized),
        "the cross-origin iframe receives no header: {outgoing:?}"
    );
    assert!(outgoing.iter().filter(|(url, _)| *url == second_plain.as_str()).all(|(_, authorized)| !*authorized));

    engine.shutdown();
    service.shutdown();
    drop(first);
    drop(second);
}
