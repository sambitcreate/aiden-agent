//! port-of: tests/e2e/browser.spec.ts
//!
//! The guest identity case, carried into the page's workers. TS sets the identity on the guest's
//! session (`session.setUserAgent` + `applyBrowserGuestIdentityHeaders` in `onBeforeSendHeaders`),
//! which covers every request of the session: the page's dedicated workers and its service
//! worker included. Here the bundled CEF engine (ephemeral profile) loads a loopback page that
//! starts a dedicated worker and registers a service worker; each fetches from its own scope and
//! reports its own `navigator.userAgent` / `navigator.userAgentData`. Every request any of them
//! makes, and every identity their JavaScript sees, must be the page's guest identity.

use std::sync::{Arc, Mutex};

use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options};

fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine`",
        path.display()
    );
    path
}

/// `(path with query, lowercased headers)` of every request.
type Seen = Arc<Mutex<Vec<(String, Vec<(String, String)>)>>>;

const PAGE: &str = r#"<!doctype html><title>Worker identity</title><script>
new Worker('/worker.js');
navigator.serviceWorker.register('/sw.js');
</script>"#;

/// The worker reports what its own JavaScript sees through the query of its own request.
const REPORT: &str = r#"
const data = self.navigator.userAgentData;
const brands = data ? data.brands.map(({ brand, version }) => `"${brand}";v="${version}"`).join(', ') : '';
const report = (path) => fetch(path + '?ua=' + encodeURIComponent(self.navigator.userAgent)
  + '&brands=' + encodeURIComponent(brands)
  + '&mobile=' + (data && data.mobile ? '1' : '0')
  + '&platform=' + encodeURIComponent(data ? data.platform : ''));
"#;

fn spawn_server(seen: Seen) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let seen = Arc::clone(&seen);
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 16_384];
                let n = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                let mut lines = request.split("\r\n");
                let target = lines.next().and_then(|l| l.split(' ').nth(1)).unwrap_or("").to_owned();
                let headers: Vec<(String, String)> = lines
                    .take_while(|l| !l.is_empty())
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                    .collect();
                let path = target.split('?').next().unwrap_or("").to_owned();
                let (kind, body) = match path.as_str() {
                    "/" => ("text/html", PAGE.to_owned()),
                    "/worker.js" => ("text/javascript", format!("{REPORT}\nreport('/from-worker');")),
                    "/sw.js" => (
                        "text/javascript",
                        format!(
                            "{REPORT}\nself.addEventListener('install', (event) => event.waitUntil(report('/from-service-worker')));"
                        ),
                    ),
                    _ => ("text/plain", "ok".to_owned()),
                };
                // Chromium preconnects sockets it may close unused: only real requests count.
                if !target.is_empty() && path != "/favicon.ico" {
                    seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((target, headers));
                }
                drop(stream.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                ));
            });
        }
    });
    port
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn query(target: &str, key: &str) -> String {
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    let raw = query.split('&').find_map(|pair| pair.strip_prefix(&format!("{key}="))).unwrap_or("");
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&raw[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// ts: guest identity headers match the renderer's navigator.userAgentData
#[cfg(target_os = "macos")]
#[test]
fn the_guest_identity_covers_the_page_s_dedicated_and_service_workers() {
    let seen: Seen = Arc::default();
    let port = spawn_server(Arc::clone(&seen));
    let url = format!("http://127.0.0.1:{port}/");
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine =
        Arc::new(aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    let opened = app
        .h
        .state()
        .services
        .browser
        .create_tab(aiden_browser::engine::UserAction::explicit(), E2E_WORKSPACE_ID, Some(&url), None, None, true)
        .expect("create the tab");
    let tab_id = opened.state.active_tab_id.clone().expect("active tab");
    let reported = |seen: &Seen, path: &str| {
        seen.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|(target, _)| target.starts_with(&format!("{path}?")))
    };
    app.wait_until("the dedicated worker and the service worker report", |_| {
        reported(&seen, "/from-worker") && reported(&seen, "/from-service-worker")
    });
    let renderer = app
        .h
        .state()
        .services
        .browser
        .engine()
        .interact(
            &tab_id,
            "evaluate",
            serde_json::json!({ "expression": "({ userAgent: navigator.userAgent, brands: navigator.userAgentData.brands.map(({ brand, version }) => `\"${brand}\";v=\"${version}\"`).join(', '), mobile: navigator.userAgentData.mobile, platform: navigator.userAgentData.platform })" }),
        )
        .expect("evaluate the page identity");
    let renderer = renderer.get("value").cloned().unwrap_or_default();
    let user_agent = renderer["userAgent"].as_str().expect("userAgent").to_owned();
    let lower = user_agent.to_lowercase();
    assert!(!lower.contains("electron") && !lower.contains("aiden"), "{user_agent}");
    let brands = renderer["brands"].as_str().expect("brands").to_owned();
    let mobile = if renderer["mobile"].as_bool() == Some(true) { "?1" } else { "?0" };
    let platform = renderer["platform"].as_str().unwrap_or("").to_owned();
    let seen = seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    for (target, headers) in &seen {
        // Every request of the page, its workers and its service worker carries the identity.
        assert_eq!(header(headers, "user-agent"), Some(user_agent.as_str()), "{target}");
        // Known gap: Chromium's browser process fetches a service worker registration's main
        // script itself and CEF hands that one request to no request handler, so it carries
        // Chromium's (identical) User-Agent but no client hints. Everything the worker then
        // requests does carry them.
        if target == "/sw.js" {
            continue;
        }
        assert_eq!(header(headers, "sec-ch-ua"), Some(brands.as_str()), "{target}");
        assert_eq!(header(headers, "sec-ch-ua-mobile"), Some(mobile), "{target}");
        assert_eq!(header(headers, "sec-ch-ua-platform"), Some(format!("\"{platform}\"").as_str()), "{target}");
        // And each worker's own JavaScript sees that same identity.
        if target.starts_with("/from-") {
            assert_eq!(query(target, "ua"), user_agent, "{target}");
            assert_eq!(query(target, "brands"), brands, "{target}");
            assert_eq!(query(target, "mobile"), if mobile == "?1" { "1" } else { "0" }, "{target}");
            assert_eq!(query(target, "platform"), platform, "{target}");
        }
    }
    for script in ["/worker.js", "/sw.js"] {
        assert!(seen.iter().any(|(target, _)| target == script), "{script} was requested");
    }
    app.h.state().services.browser.close_tab(E2E_WORKSPACE_ID, &tab_id).expect("close the tab");
}
