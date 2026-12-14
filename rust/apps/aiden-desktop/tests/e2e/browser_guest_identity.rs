//! port-of: tests/e2e/browser.spec.ts
//!
//! The guest identity case of the browser spec: the bundled CEF engine
//! (`SidecarBrowserEngine::with_binary`, ephemeral profile) loads a loopback page that records the
//! document and subresource request headers, and the page's own `navigator.userAgentData` must
//! describe the same identity those requests carried.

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

type SeenHeaders = Arc<Mutex<Vec<Vec<(String, String)>>>>;

/// Serves the identity fixture and records the lowercased headers of `/` and `/pixel`.
fn spawn_identity_server(seen: SeenHeaders) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            drop(stream.set_nonblocking(false));
            let mut buf = vec![0u8; 16_384];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).into_owned();
            let mut lines = request.split("\r\n");
            let path = lines.next().and_then(|l| l.split(' ').nth(1)).unwrap_or("").to_owned();
            // /favicon.ico is fetched by the browser chrome, not by the guest page.
            if path == "/" || path == "/pixel" {
                let headers = lines
                    .take_while(|l| !l.is_empty())
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                    .collect();
                seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(headers);
            }
            let body = "<!doctype html><title>Identity fixture</title><img src=\"/pixel\">";
            drop(stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            ));
        }
    });
    port
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// ts: guest identity headers match the renderer's navigator.userAgentData
#[cfg(target_os = "macos")]
#[test]
fn guest_identity_headers_match_the_renderer_s_navigator_user_agent_data() {
    let seen: SeenHeaders = Arc::default();
    let port = spawn_identity_server(Arc::clone(&seen));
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
    app.wait_until("the identity fixture loads", |a| {
        a.h.state().services.browser.apply_engine_page_updates(E2E_WORKSPACE_ID);
        a.h.state()
            .services
            .browser
            .get_state(E2E_WORKSPACE_ID)
            .tabs
            .iter()
            .any(|t| t.id == tab_id && t.title == "Identity fixture")
    });
    app.wait_until("the document and its pixel were requested", |_| {
        seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).len() >= 2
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
            serde_json::json!({ "expression": "({ userAgent: navigator.userAgent, brands: navigator.userAgentData.brands.map(({ brand, version }) => ({ brand, version })), mobile: navigator.userAgentData.mobile, platform: navigator.userAgentData.platform })" }),
        )
        .expect("evaluate the page identity");
    let renderer = renderer.get("value").cloned().unwrap_or_default();
    let user_agent = renderer["userAgent"].as_str().expect("userAgent").to_owned();
    let lower = user_agent.to_lowercase();
    assert!(!lower.contains("electron") && !lower.contains("aiden"), "{user_agent}");
    let brands = renderer["brands"].as_array().expect("brands").clone();
    assert!(brands.iter().all(|b| b["brand"] != "Electron"));
    let expected_brands = brands
        .iter()
        .map(|b| format!("\"{}\";v=\"{}\"", b["brand"].as_str().unwrap_or(""), b["version"].as_str().unwrap_or("")))
        .collect::<Vec<_>>()
        .join(", ");
    let mobile = if renderer["mobile"].as_bool() == Some(true) { "?1" } else { "?0" };
    let platform = format!("\"{}\"", renderer["platform"].as_str().unwrap_or(""));
    // Document and subresource requests carry the identity the page's JavaScript sees.
    for headers in seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter() {
        assert_eq!(header(headers, "user-agent"), Some(user_agent.as_str()));
        assert_eq!(header(headers, "sec-ch-ua"), Some(expected_brands.as_str()));
        assert_eq!(header(headers, "sec-ch-ua-mobile"), Some(mobile));
        assert_eq!(header(headers, "sec-ch-ua-platform"), Some(platform.as_str()));
        let mut hints: Vec<&str> =
            headers.iter().map(|(k, _)| k.as_str()).filter(|k| k.starts_with("sec-ch-ua")).collect();
        hints.sort_unstable();
        assert_eq!(hints, ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"]);
    }
    app.h.state().services.browser.close_tab(E2E_WORKSPACE_ID, &tab_id).expect("close the tab");
}
