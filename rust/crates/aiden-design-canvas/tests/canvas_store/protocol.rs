//! port-of: main/services/design-canvas/protocol.test.ts

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_design_canvas::canvas_store::{
    DESIGN_BRIDGE_SOURCE, DESIGN_CONTENT_SECURITY_POLICY, DESIGN_OFFLINE_SANDBOX_POLICY, DesignGrantRegistry,
    DesignLibrary, DesignProtocolDeps, DesignProtocolHandlerFn, DesignProtocolRegistrar, DesignProtocolTarget,
    DesignRequest, DesignResponse, DesignResponseDeps, GENERATIVE_UI_OFFLINE_SANDBOX_POLICY, OfflineCompletedDetails,
    design_bridge_source, design_offline_missing_file, design_offline_request_allowed, design_protocol_handler,
    design_response, with_design_offline_sandbox,
};
use indexmap::IndexMap;
use pretty_assertions::assert_eq;

const CSP: &str = DESIGN_CONTENT_SECURITY_POLICY;

struct ProtocolFixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    grant: String,
    grants: Arc<DesignGrantRegistry>,
    deps: DesignResponseDeps,
    library_calls: Arc<Mutex<Vec<String>>>,
}

impl ProtocolFixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join("design")).unwrap();
        let grants = Arc::new(DesignGrantRegistry::new());
        let grant = grants.issue("chat-1", &root.to_string_lossy());
        let library_calls = Arc::new(Mutex::new(Vec::new()));
        let lc = Arc::clone(&library_calls);
        let deps = DesignResponseDeps {
            grants: Arc::clone(&grants),
            read_file: Arc::new(|file| {
                Box::pin(async move { tokio::fs::read(&file).await.map_err(|e| e.to_string()) })
            }),
            read_library: Arc::new(move |name| {
                let lc = Arc::clone(&lc);
                Box::pin(async move {
                    lc.lock().unwrap().push(name.clone());
                    if name == "chart.js" {
                        Some(DesignLibrary {
                            bytes: b"window.Chart = 1;".to_vec(),
                            mime_type: "text/javascript; charset=utf-8".to_owned(),
                        })
                    } else {
                        None
                    }
                })
            }),
        };
        Self { _dir: dir, root, grant, grants, deps, library_calls }
    }

    async fn get(&self, rest: &str) -> DesignResponse {
        design_response(&DesignRequest::get(format!("aiden-design://{}/{rest}", self.grant)), &self.deps).await
    }

    async fn request(&self, rest: &str, method: &str) -> DesignResponse {
        design_response(
            &DesignRequest::with_method(format!("aiden-design://{}/{rest}", self.grant), method),
            &self.deps,
        )
        .await
    }
}

fn bridge_tag(grant: &str) -> String {
    format!("<script src=\"aiden-design://{grant}/__aiden/bridge.js\"></script>")
}

/// ts: a handler whose file read throws answers not found instead of failing the request
#[tokio::test]
async fn handler_whose_file_read_throws_answers_not_found() {
    let fx = ProtocolFixture::new();
    std::fs::write(fx.root.join("design/a.css"), "a{}").unwrap();
    let handler = design_protocol_handler(DesignProtocolDeps {
        grants: Arc::clone(&fx.grants),
        read_file: Some(Arc::new(|_| Box::pin(async { Err("disk gone".to_owned()) }))),
        read_library: None,
    });
    let resp = handler(DesignRequest::get(format!("aiden-design://{}/design/a.css", fx.grant))).await;
    assert_eq!(resp.status, 404);
}

/// ts: the hidden window may reach only Aiden's local schemes, inline data and blobs made from them
#[test]
fn hidden_window_reaches_only_local_schemes_data_and_blobs() {
    for url in [
        "aiden-design://grant-1/design/home.html",
        "aiden-genui://preview/token-1",
        "data:image/png;base64,AAAA",
        "blob:aiden-design://grant-1/0b6f3c8e-1d2a-4f5b-9c7d-2e8a1b3c4d5e",
        "about:blank",
        "about:srcdoc",
    ] {
        assert!(design_offline_request_allowed(url), "expected allowed: {url}");
    }
    for url in [
        "https://example.com/font.woff2",
        "http://127.0.0.1:8080/",
        "ws://localhost:3478/",
        "file:///etc/hosts",
        "blob:https://example.com/0b6f3c8e-1d2a-4f5b-9c7d-2e8a1b3c4d5e",
        "blob:blob:https://example.com/x",
        "about:config",
        "stun:stun.example.com:3478",
        "not a url",
        "",
    ] {
        assert!(!design_offline_request_allowed(url), "expected refused: {url}");
    }
}

/// ts: a workspace script, import, stylesheet or image the scheme answered as missing is named, and nothing else is
#[test]
fn workspace_missing_subresource_is_named_and_nothing_else() {
    let script = "aiden-design://grant-1/design/js/app.js";
    assert_eq!(
        design_offline_missing_file(OfflineCompletedDetails { url: script, status_code: 404, resource_type: "script" }),
        Some(script),
    );
    assert_eq!(
        design_offline_missing_file(OfflineCompletedDetails { url: script, status_code: 403, resource_type: "script" }),
        Some(script),
    );
    for rt in ["stylesheet", "image", "font", "media", "xhr", "other"] {
        assert_eq!(
            design_offline_missing_file(OfflineCompletedDetails { url: script, status_code: 404, resource_type: rt }),
            Some(script),
            "{rt}",
        );
    }
    assert_eq!(
        design_offline_missing_file(OfflineCompletedDetails { url: script, status_code: 200, resource_type: "script" }),
        None,
    );
    assert_eq!(
        design_offline_missing_file(OfflineCompletedDetails { url: script, status_code: 304, resource_type: "script" }),
        None,
    );
    assert_eq!(
        design_offline_missing_file(OfflineCompletedDetails {
            url: "aiden-design://grant-1/design/home.html",
            status_code: 404,
            resource_type: "mainFrame",
        }),
        None,
    );
    assert_eq!(
        design_offline_missing_file(OfflineCompletedDetails {
            url: "aiden-genui://preview/token-1",
            status_code: 404,
            resource_type: "subFrame",
        }),
        None,
    );
    assert_eq!(
        design_offline_missing_file(OfflineCompletedDetails {
            url: "data:text/javascript,",
            status_code: 404,
            resource_type: "script",
        }),
        None,
    );
}

/// ts: each response in the hidden window keeps its own policy, body and status and adds a sandbox that opens no dialog
#[tokio::test]
async fn hidden_window_response_keeps_policy_body_status_and_adds_sandbox() {
    let fx = ProtocolFixture::new();
    let original = fx.get("design/missing.html").await;
    let status = original.status;
    let mut headers = IndexMap::new();
    headers.insert("content-security-policy".to_owned(), CSP.to_owned());
    headers.insert("x-content-type-options".to_owned(), "nosniff".to_owned());
    let sandboxed =
        with_design_offline_sandbox(DesignResponse::new(203, "Partial", headers, b"<p>hi</p>".to_vec()), None);
    assert_eq!(sandboxed.status, 203);
    assert_eq!(sandboxed.status_text, "Partial");
    assert_eq!(sandboxed.text(), "<p>hi</p>");
    assert_eq!(sandboxed.header("x-content-type-options"), Some("nosniff"));
    let policies: Vec<&str> = sandboxed.header("content-security-policy").unwrap().split(", ").collect();
    assert_eq!(policies, vec![CSP, DESIGN_OFFLINE_SANDBOX_POLICY]);
    let tokens: Vec<&str> = DESIGN_OFFLINE_SANDBOX_POLICY.split_whitespace().collect();
    assert_eq!(tokens[0], "sandbox");
    for opener in ["allow-modals", "allow-popups", "allow-forms", "allow-top-navigation", "allow-downloads"] {
        assert!(!tokens.contains(&opener), "{opener}");
    }
    assert_eq!(with_design_offline_sandbox(original, None).status, status);
}

/// ts: a generative UI preview in the hidden window runs its scripts without an origin, so previews share no storage
#[test]
fn genui_preview_in_hidden_window_runs_without_origin() {
    let mut headers = IndexMap::new();
    headers.insert("content-security-policy".to_owned(), "default-src 'none'".to_owned());
    let sandboxed = with_design_offline_sandbox(
        DesignResponse::new(200, "OK", headers, b"<p>hi</p>".to_vec()),
        Some(GENERATIVE_UI_OFFLINE_SANDBOX_POLICY),
    );
    let policies: Vec<&str> = sandboxed.header("content-security-policy").unwrap().split(", ").collect();
    assert_eq!(policies.len(), 2);
    let tokens: Vec<&str> = policies[1].split_whitespace().collect();
    assert_eq!(tokens[0], "sandbox");
    assert!(tokens.contains(&"allow-scripts"));
    for token in
        ["allow-same-origin", "allow-modals", "allow-popups", "allow-forms", "allow-top-navigation", "allow-downloads"]
    {
        assert!(!tokens.contains(&token), "{token}");
    }
}

/// ts: an HTML response carries the fixed CSP, nosniff and no-store
#[tokio::test]
async fn html_response_carries_fixed_csp_nosniff_and_no_store() {
    let fx = ProtocolFixture::new();
    std::fs::write(fx.root.join("design/a.html"), "<html><head></head><body>hi</body></html>").unwrap();
    let resp = fx.get("design/a.html").await;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.header("content-type"), Some("text/html; charset=utf-8"));
    assert_eq!(resp.header("content-security-policy"), Some(CSP));
    assert_eq!(resp.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(resp.header("cache-control"), Some("no-store"));
}

/// ts: one bridge script is injected directly after the head tag
#[tokio::test]
async fn one_bridge_script_injected_directly_after_head_tag() {
    let fx = ProtocolFixture::new();
    std::fs::write(
        fx.root.join("design/a.html"),
        r#"<!doctype html><html lang="en"><HEAD data-x="1"><title>t</title></head><body><header>x</header></body></html>"#,
    )
    .unwrap();
    let body = fx.get("design/a.html").await.text();
    assert_eq!(
        body,
        format!(
            r#"<!doctype html><html lang="en"><HEAD data-x="1">{}<title>t</title></head><body><header>x</header></body></html>"#,
            bridge_tag(&fx.grant)
        ),
    );
    assert_eq!(body.matches("__aiden/bridge.js").count(), 1);
}

/// ts: without a head tag the bridge goes first, after any doctype and html tag
#[tokio::test]
async fn without_head_tag_bridge_goes_after_doctype_or_html_or_first() {
    let fx = ProtocolFixture::new();
    std::fs::write(fx.root.join("design/bare.html"), "<p>hi</p>").unwrap();
    std::fs::write(fx.root.join("design/doc.html"), "<!DOCTYPE html>\n<p>hi</p>").unwrap();
    std::fs::write(fx.root.join("design/html.html"), "<!doctype html><html><body><header>h</header></body></html>")
        .unwrap();
    assert_eq!(fx.get("design/bare.html").await.text(), format!("{}<p>hi</p>", bridge_tag(&fx.grant)));
    assert_eq!(fx.get("design/doc.html").await.text(), format!("<!DOCTYPE html>{}\n<p>hi</p>", bridge_tag(&fx.grant)));
    assert_eq!(
        fx.get("design/html.html").await.text(),
        format!("<!doctype html><html>{}<body><header>h</header></body></html>", bridge_tag(&fx.grant)),
    );
}

/// ts: injection keeps the rest of the file byte for byte, including non-UTF-8 bytes
#[tokio::test]
async fn injection_keeps_rest_of_file_byte_for_byte_including_non_utf8() {
    let fx = ProtocolFixture::new();
    let before = b"<head>";
    let after: &[u8] = &[0xff, 0xfe, 0x00, 0xe9, 0x3c, 0x2f, 0x70, 0x3e];
    let mut raw = Vec::new();
    raw.extend_from_slice(before);
    raw.extend_from_slice(after);
    std::fs::write(fx.root.join("design/raw.html"), &raw).unwrap();
    let bytes = fx.get("design/raw.html").await.body;
    let mut expected = Vec::new();
    expected.extend_from_slice(before);
    expected.extend_from_slice(bridge_tag(&fx.grant).as_bytes());
    expected.extend_from_slice(after);
    assert_eq!(bytes, expected);
}

/// ts: the bridge script is served as JavaScript under the same CSP
#[tokio::test]
async fn bridge_script_served_as_javascript_under_same_csp() {
    let fx = ProtocolFixture::new();
    let resp = fx.get("__aiden/bridge.js").await;
    assert_eq!(resp.status, 200);
    assert!(resp.header("content-type").unwrap_or("").starts_with("text/javascript"));
    assert_eq!(resp.header("content-security-policy"), Some(CSP));
    let body = resp.text();
    assert!(body.len() > 30_000, "expected real built bridge script (>30 KiB), got {} bytes", body.len());
    for marker in ["aiden-design:", "set-tweaks", "pick-at", "locate", "edit-enable", "tweak-action"] {
        assert!(body.contains(marker), "bridge script missing real marker {marker:?}");
    }
    assert_eq!(body, DESIGN_BRIDGE_SOURCE);
    assert_eq!(body, design_bridge_source());
}

/// ts: vendored libraries come through readLibrary and unknown names are not found
#[tokio::test]
async fn vendored_libraries_come_through_read_library_and_unknowns_not_found() {
    let fx = ProtocolFixture::new();
    let chart = fx.get("__aiden/lib/chart.js").await;
    assert_eq!(chart.status, 200);
    assert_eq!(chart.text(), "window.Chart = 1;");
    assert_eq!(chart.header("content-type"), Some("text/javascript; charset=utf-8"));
    assert_eq!(fx.get("__aiden/lib/unknown.js").await.status, 404);
    assert_eq!(fx.get("__aiden/lib/../bridge.js").await.status, 404);
    assert_eq!(fx.get("__aiden/lib/a/b.js").await.status, 404);
    assert_eq!(fx.get("__aiden/other.js").await.status, 404);
    assert_eq!(*fx.library_calls.lock().unwrap(), vec!["chart.js", "unknown.js"]);
}

/// ts: an unknown, revoked or malformed grant is not found
#[tokio::test]
async fn unknown_revoked_or_malformed_grant_is_not_found() {
    let fx = ProtocolFixture::new();
    std::fs::write(fx.root.join("design/a.html"), "<p>a</p>").unwrap();
    let root_str = fx.root.to_string_lossy().into_owned();
    for url in [
        format!("aiden-design://{}/design/a.html", "b".repeat(52)),
        "aiden-design:///design/a.html".to_owned(),
        format!("aiden-design://{}", fx.grant),
        format!("https://{}/design/a.html", fx.grant),
        "not a url".to_owned(),
    ] {
        let resp = design_response(&DesignRequest::get(&url), &fx.deps).await;
        assert_eq!(resp.status, 404, "{url}");
        assert_eq!(resp.header("cache-control"), Some("no-store"));
        assert!(!resp.text().contains(&root_str), "leaked root in {url}");
    }
    fx.grants.revoke_chat("chat-1");
    assert_eq!(fx.get("design/a.html").await.status, 404);
}

/// ts: a non-HTML file is served byte for byte with its type and no injection
#[tokio::test]
async fn non_html_file_served_byte_for_byte_with_no_injection() {
    let fx = ProtocolFixture::new();
    let png: Vec<u8> = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff];
    std::fs::write(fx.root.join("design/logo.png"), &png).unwrap();
    std::fs::write(fx.root.join("design/style.css"), "<head>body{}").unwrap();
    let image = fx.get("design/logo.png").await;
    assert_eq!(image.header("content-type"), Some("image/png"));
    assert_eq!(image.body, png);
    assert_eq!(fx.get("design/style.css").await.text(), "<head>body{}");
}

/// ts: query strings and fragments are ignored when resolving the file
#[tokio::test]
async fn query_strings_and_fragments_ignored_when_resolving() {
    let fx = ProtocolFixture::new();
    std::fs::write(fx.root.join("design/a.css"), "a{}").unwrap();
    assert_eq!(fx.get("design/a.css?v=3#top").await.text(), "a{}");
}

/// ts: refusals keep their status, carry no path and are never cached
#[tokio::test]
async fn refusals_keep_status_carry_no_path_and_never_cached() {
    let fx = ProtocolFixture::new();
    std::fs::write(fx.root.join("design/a.exe"), "MZ").unwrap();
    std::fs::write(fx.root.join("design/big.png"), vec![0u8; 9 * 1024 * 1024]).unwrap();
    let root_str = fx.root.to_string_lossy().into_owned();
    for (rest, status) in [
        ("design/a.exe", 403u16),
        (".git/config", 403),
        ("%2e%2e/secret.txt", 404),
        ("design/missing.html", 404),
        ("design/big.png", 413),
    ] {
        let resp = fx.get(rest).await;
        assert_eq!(resp.status, status, "{rest}");
        assert_eq!(resp.header("cache-control"), Some("no-store"), "{rest}");
        assert_eq!(resp.header("content-security-policy"), Some(CSP), "{rest}");
        assert!(!resp.text().contains(&root_str), "{rest}");
    }
}

/// ts: only GET and HEAD are answered; HEAD has no body
#[tokio::test]
async fn only_get_and_head_answered_head_has_no_body() {
    let fx = ProtocolFixture::new();
    std::fs::write(fx.root.join("design/a.css"), "a{}").unwrap();
    assert_eq!(fx.request("design/a.css", "POST").await.status, 405);
    let head = fx.request("design/a.css", "HEAD").await;
    assert_eq!(head.status, 200);
    assert_eq!(head.text(), "");
}

/// ts: a file that cannot be read after resolving is not found
#[tokio::test]
async fn unreadable_file_after_resolving_is_not_found() {
    let fx = ProtocolFixture::new();
    std::fs::write(fx.root.join("design/a.css"), "a{}").unwrap();
    let root_str = fx.root.to_string_lossy().into_owned();
    let root_err = root_str.clone();
    let deps = DesignResponseDeps {
        grants: Arc::clone(&fx.grants),
        read_file: Arc::new(move |_| {
            let root_err = root_err.clone();
            Box::pin(async move { Err(format!("EACCES {root_err}")) })
        }),
        read_library: fx.deps.read_library.clone(),
    };
    let resp = design_response(&DesignRequest::get(format!("aiden-design://{}/design/a.css", fx.grant)), &deps).await;
    assert_eq!(resp.status, 404);
    assert!(!resp.text().contains(&root_str));
}

struct StubProtocolTarget {
    handlers: Mutex<HashMap<String, DesignProtocolHandlerFn>>,
}

impl DesignProtocolTarget for StubProtocolTarget {
    fn handle(&self, scheme: &str, handler: DesignProtocolHandlerFn) {
        let mut map = self.handlers.lock().unwrap();
        assert!(!map.contains_key(scheme), "{scheme} registered twice");
        map.insert(scheme.to_owned(), handler);
    }
}

/// ts: registerDesignProtocol registers one aiden-design handler that serves the grant's files
#[tokio::test]
async fn register_design_protocol_registers_one_handler_serving_grant_files() {
    let fx = ProtocolFixture::new();
    std::fs::write(fx.root.join("design/a.css"), "a{}").unwrap();
    let target = Arc::new(StubProtocolTarget { handlers: Mutex::new(HashMap::new()) });
    let registrar = DesignProtocolRegistrar::new();
    registrar
        .register(&target, DesignProtocolDeps { grants: Arc::clone(&fx.grants), read_file: None, read_library: None });
    registrar
        .register(&target, DesignProtocolDeps { grants: Arc::clone(&fx.grants), read_file: None, read_library: None });
    let keys: Vec<String> = target.handlers.lock().unwrap().keys().cloned().collect();
    assert_eq!(keys, vec!["aiden-design"]);
    let handler = target.handlers.lock().unwrap().get("aiden-design").unwrap().clone();
    let resp = handler(DesignRequest::get(format!("aiden-design://{}/design/a.css", fx.grant))).await;
    assert_eq!(resp.text(), "a{}");
}

#[tokio::test]
async fn default_protocol_handler_serves_real_vendored_host_libraries() {
    let fx = ProtocolFixture::new();
    let handler = design_protocol_handler(DesignProtocolDeps {
        grants: Arc::clone(&fx.grants),
        read_file: None,
        read_library: None,
    });

    let kit = handler(DesignRequest::get(format!("aiden-design://{}/__aiden/lib/aiden-ui.css", fx.grant))).await;
    assert_eq!(kit.status, 200);
    assert_eq!(kit.header("content-type"), Some("text/css; charset=utf-8"));
    assert!(!kit.body.is_empty(), "aiden-ui.css must be non-empty");

    let chart = handler(DesignRequest::get(format!("aiden-design://{}/__aiden/lib/chart.js", fx.grant))).await;
    assert_eq!(chart.status, 200);
    assert_eq!(chart.header("content-type"), Some("text/javascript; charset=utf-8"));
    assert!(chart.body.len() > 10_000, "chart.js should serve real vendored library");

    let unknown = handler(DesignRequest::get(format!("aiden-design://{}/__aiden/lib/unknown.js", fx.grant))).await;
    assert_eq!(unknown.status, 404);
}
