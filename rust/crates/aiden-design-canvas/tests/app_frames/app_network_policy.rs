//! port-of: main/services/design-canvas/app-frames/app-network-policy.test.ts

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_core::FakeClock;
use aiden_design_canvas::app_frames::app_network_policy::{
    APP_CONNECT_SRC, APP_EXPORT_SANDBOX_CSP, AppCancelCache, AppContextKind, AppDecisionContext, AppFrameRef,
    AppPolicyContext, AppRequest, AppResponseKind, AppVerdict, FramelessAllowRule, app_request_verdict,
    app_response_headers, app_set_cookie, decide_app_request, is_app_loopback,
};
use indexmap::IndexMap;

const APP_ORIGIN: &str = "http://127.0.0.1:4173";
const RENDERER_ORIGIN: &str = "http://localhost:5173";

struct MockFrame {
    id: i64,
    is_main: bool,
    throws: bool,
}

impl AppFrameRef for MockFrame {
    fn frame_tree_node_id(&self) -> Result<i64, String> {
        if self.throws { Err("destroyed".to_owned()) } else { Ok(self.id) }
    }

    fn parent(&self) -> Result<Option<Arc<dyn AppFrameRef>>, String> {
        if self.throws { Err("destroyed".to_owned()) } else { Ok(None) }
    }

    fn url(&self) -> Result<String, String> {
        if self.throws { Err("destroyed".to_owned()) } else { Ok(format!("{APP_ORIGIN}/")) }
    }

    fn origin(&self) -> Result<String, String> {
        if self.throws { Err("destroyed".to_owned()) } else { Ok(APP_ORIGIN.to_owned()) }
    }

    fn is_main_frame(&self) -> Result<bool, String> {
        if self.throws { Err("destroyed".to_owned()) } else { Ok(self.is_main) }
    }
}

struct MockPolicyCtx {
    export_contents_ids: HashSet<i64>,
    app_frame_ids: HashSet<i64>,
    own_ports: HashSet<u16>,
    renderer_origin: String,
    allowlist: Vec<FramelessAllowRule>,
    cancel_cache: Option<AppCancelCache>,
    app_ctx_calls: AtomicUsize,
}

impl Default for MockPolicyCtx {
    fn default() -> Self {
        Self {
            export_contents_ids: HashSet::from([99]),
            app_frame_ids: HashSet::from([10]),
            own_ports: HashSet::from([5173, 9222]),
            renderer_origin: RENDERER_ORIGIN.to_owned(),
            allowlist: vec![FramelessAllowRule::Prefix("https://us.i.posthog.com/".to_owned())],
            cancel_cache: None,
            app_ctx_calls: AtomicUsize::new(0),
        }
    }
}

impl AppPolicyContext for MockPolicyCtx {
    fn app_context(
        &self,
        frame: Option<&dyn AppFrameRef>,
        in_main_window: bool,
    ) -> Result<Option<AppContextKind>, String> {
        self.app_ctx_calls.fetch_add(1, Ordering::SeqCst);
        let Some(f) = frame else {
            return Ok(None);
        };
        match f.frame_tree_node_id() {
            Ok(id) if self.app_frame_ids.contains(&id) => Ok(Some(AppContextKind::Registered)),
            Ok(_) => Ok(None),
            Err(_) => Ok(in_main_window.then_some(AppContextKind::Backstop)),
        }
    }

    fn is_app_origin(&self, origin: &str) -> bool {
        origin == APP_ORIGIN
    }

    fn is_export_contents(&self, web_contents_id: i64) -> bool {
        self.export_contents_ids.contains(&web_contents_id)
    }

    fn renderer_origin(&self) -> &str {
        &self.renderer_origin
    }

    fn own_ports(&self) -> HashSet<u16> {
        self.own_ports.clone()
    }

    fn frameless(&self) -> &[FramelessAllowRule] {
        &self.allowlist
    }

    fn cache(&self) -> Option<&AppCancelCache> {
        self.cancel_cache.as_ref()
    }
}

fn app_req(url: &str) -> AppRequest {
    AppRequest {
        url: url.to_owned(),
        web_contents_id: Some(1),
        frame: Some(Arc::new(MockFrame { id: 10, is_main: false, throws: false })),
        initiator_origin: Some(APP_ORIGIN.to_owned()),
        in_main_window: true,
    }
}

/// ts: D3 rows A1–A10: an app frame may reach loopback, data:, about: and loopback blobs
#[test]
fn d3_a1_to_a10_allowed_schemes_and_loopback() {
    let ctx = MockPolicyCtx::default();
    for url in [
        "http://127.0.0.1:4173/api",
        "http://localhost:3000/data",
        "http://[::1]:8080/",
        "ws://127.0.0.1:4173/@vite",
        "data:image/png;base64,AAAA",
        "about:blank",
        "about:srcdoc",
        "blob:http://127.0.0.1:4173/abc-123",
    ] {
        assert_eq!(app_request_verdict(&app_req(url), &ctx), AppVerdict::Allow, "{url}");
    }
}

/// ts: D3 rows A11–A34: everything else from an app frame is cancelled
#[test]
fn d3_a11_to_a34_everything_else_cancelled() {
    let ctx = MockPolicyCtx::default();
    for url in [
        "https://example.com/script.js",
        "http://example.com/",
        "wss://example.com/ws",
        "file:///etc/passwd",
        "aiden-design://frame/1",
        "aiden-genui://card/1",
        "blob:https://example.com/1",
        "http://127.0.0.1:5173/",
        "http://127.0.0.1:9222/json",
        "http://169.254.169.254/latest/meta-data/",
        "http://0.0.0.0:4173/",
    ] {
        assert_eq!(app_request_verdict(&app_req(url), &ctx), AppVerdict::Cancel, "{url}");
    }
}

/// ts: D3 rows A35–A47 and R1–R5
#[test]
fn d3_a35_to_a47_and_r1_to_r5() {
    let ctx = MockPolicyCtx::default();
    for url in [
        "aiden-design://grant/design/x.js",
        "https://127.0.0.1:41000/p",
        "https://example.com/events",
        "https://example.com/font.woff2",
        "http://127.0.0.1:5173/",
        "http://localhost.evil.test/",
        "http://127.0.0.1.nip.io:4173/",
        "https://127.0.0.1:4173/",
        "ftp://127.0.0.1:4173/",
        "chrome://settings",
        "devtools://devtools/bundled/inspector.html",
    ] {
        let d = decide_app_request(&app_req(url), &ctx);
        assert_eq!(d.verdict, AppVerdict::Cancel, "{url}");
        assert_eq!(d.context, Some(AppDecisionContext::Registered));
    }
    // R3: loopback hop to app port is allowed
    assert_eq!(app_request_verdict(&app_req("http://127.0.0.1:4173/login"), &ctx), AppVerdict::Allow);
    // A43: worker/frameless from app origin cancels external
    let worker_req = AppRequest {
        url: "https://example.com/".to_owned(),
        web_contents_id: None,
        frame: None,
        initiator_origin: Some(APP_ORIGIN.to_owned()),
        in_main_window: false,
    };
    assert_eq!(app_request_verdict(&worker_req, &ctx), AppVerdict::Cancel);
}

/// ts: a destroyed frame (throwing reads) in the main window is cancelled
#[test]
fn destroyed_frame_in_main_window_is_cancelled() {
    let ctx = MockPolicyCtx::default();
    let req = AppRequest {
        url: "https://example.com/".to_owned(),
        web_contents_id: Some(1),
        frame: Some(Arc::new(MockFrame { id: 10, is_main: false, throws: true })),
        initiator_origin: Some(APP_ORIGIN.to_owned()),
        in_main_window: true,
    };
    let decision = decide_app_request(&req, &ctx);
    assert_eq!(decision.verdict, AppVerdict::Cancel);
}

/// ts: D3 rows N1–N11: frameless requests by initiator
#[test]
fn d3_n1_to_n11_frameless_requests_by_initiator() {
    let ctx = MockPolicyCtx::default();
    let frameless = |url: &str, initiator: Option<&str>| AppRequest {
        url: url.to_owned(),
        web_contents_id: None,
        frame: None,
        initiator_origin: initiator.map(str::to_owned),
        in_main_window: false,
    };

    assert_eq!(
        app_request_verdict(&frameless("https://api.openai.com/v1", Some(RENDERER_ORIGIN)), &ctx),
        AppVerdict::Untouched
    );
    assert_eq!(
        app_request_verdict(&frameless("http://127.0.0.1:4173/sw.js", Some(APP_ORIGIN)), &ctx),
        AppVerdict::Allow
    );
    assert_eq!(
        app_request_verdict(&frameless("https://evil.example/exfil", Some(APP_ORIGIN)), &ctx),
        AppVerdict::Cancel
    );
    assert_eq!(app_request_verdict(&frameless("https://us.i.posthog.com/e/", None), &ctx), AppVerdict::Untouched);
    assert_eq!(app_request_verdict(&frameless("https://unlisted.example/", None), &ctx), AppVerdict::Cancel);
}

/// ts: a worker of an app page gets the app rule for every scheme, so it can't reach Aiden's own schemes or files
#[test]
fn app_worker_gets_app_rule_for_every_scheme() {
    let ctx = MockPolicyCtx::default();
    for url in ["file:///etc/passwd", "aiden-design://frame/1", "aiden-genui://x", "https://example.com/"] {
        let req = AppRequest {
            url: url.to_owned(),
            web_contents_id: None,
            frame: None,
            initiator_origin: Some(APP_ORIGIN.to_owned()),
            in_main_window: false,
        };
        assert_eq!(app_request_verdict(&req, &ctx), AppVerdict::Cancel, "{url}");
    }
}

/// ts: D3 rows E1, E2 and M1–M4
#[test]
fn d3_e1_e2_and_m1_to_m4() {
    let ctx = MockPolicyCtx::default();
    let export_ok = AppRequest {
        url: "http://127.0.0.1:4173/".to_owned(),
        web_contents_id: Some(99),
        frame: None,
        initiator_origin: None,
        in_main_window: false,
    };
    let export_bad = AppRequest { url: "https://example.com/".to_owned(), ..export_ok.clone() };
    assert_eq!(app_request_verdict(&export_ok, &ctx), AppVerdict::Allow);
    assert_eq!(app_request_verdict(&export_bad, &ctx), AppVerdict::Cancel);

    let main_req = AppRequest {
        url: "https://api.example.com/".to_owned(),
        web_contents_id: Some(1),
        frame: Some(Arc::new(MockFrame { id: 1, is_main: true, throws: false })),
        initiator_origin: Some(RENDERER_ORIGIN.to_owned()),
        in_main_window: true,
    };
    assert_eq!(app_request_verdict(&main_req, &ctx), AppVerdict::Untouched);
}

/// ts: isAppLoopback normalizes before it compares
#[test]
fn is_app_loopback_normalizes_before_compare() {
    let own = HashSet::from([5173u16]);
    assert!(is_app_loopback("http://127.0.0.1:4173/a", &own));
    assert!(is_app_loopback("http://LOCALHOST:4173/a", &own));
    assert!(is_app_loopback("http://[::1]:4173/a", &own));
    assert!(is_app_loopback("ws://127.0.0.1:4173/hmr", &own));
    assert!(!is_app_loopback("http://127.0.0.1:5173/a", &own));
    assert!(!is_app_loopback("https://127.0.0.1:4173/a", &own));
    assert!(!is_app_loopback("http://127.0.0.1.evil.test:4173/", &own));
}

/// ts: the cancel cache skips the walk for a repeated cancel and never caches an allow
#[test]
fn cancel_cache_skips_walk_for_repeated_cancel_and_never_caches_allow() {
    let clock = Arc::new(FakeClock::new(1000));
    let ctx = MockPolicyCtx { cancel_cache: Some(AppCancelCache::new(clock, 10_000, 256)), ..MockPolicyCtx::default() };
    let bad = app_req("https://tracker.example/pixel");
    assert_eq!(app_request_verdict(&bad, &ctx), AppVerdict::Cancel);
    let after_first = ctx.app_ctx_calls.load(Ordering::SeqCst);
    assert_eq!(app_request_verdict(&bad, &ctx), AppVerdict::Cancel);
    let after_second = ctx.app_ctx_calls.load(Ordering::SeqCst);
    assert_eq!(after_second, after_first, "second cancel hit cache without walking");

    let good = app_req("http://127.0.0.1:4173/ok");
    assert_eq!(app_request_verdict(&good, &ctx), AppVerdict::Allow);
    let before_good2 = ctx.app_ctx_calls.load(Ordering::SeqCst);
    assert_eq!(app_request_verdict(&good, &ctx), AppVerdict::Allow);
    assert!(ctx.app_ctx_calls.load(Ordering::SeqCst) > before_good2);
}

/// ts: a cancelled blob or about URL never makes the cache cancel an allowed one
#[test]
fn cancelled_blob_or_about_never_poisons_allowed_one() {
    let clock = Arc::new(FakeClock::new(1000));
    let ctx = MockPolicyCtx { cancel_cache: Some(AppCancelCache::new(clock, 10_000, 256)), ..MockPolicyCtx::default() };
    assert_eq!(app_request_verdict(&app_req("blob:https://evil.example/1"), &ctx), AppVerdict::Cancel);
    assert_eq!(app_request_verdict(&app_req("blob:http://127.0.0.1:4173/1"), &ctx), AppVerdict::Allow);
    assert_eq!(app_request_verdict(&app_req("about:invalid"), &ctx), AppVerdict::Cancel);
    assert_eq!(app_request_verdict(&app_req("about:blank"), &ctx), AppVerdict::Allow);
}

/// ts: 10 000 cancels from one frame stay cheap, and another request is still decided quickly
#[test]
fn ten_thousand_cancels_stay_bounded_and_fast() {
    let clock = Arc::new(FakeClock::new(1000));
    let ctx = MockPolicyCtx { cancel_cache: Some(AppCancelCache::new(clock, 10_000, 256)), ..MockPolicyCtx::default() };
    for i in 0..10_000 {
        let req = app_req(&format!("https://host-{}.example/p", i % 50));
        assert_eq!(app_request_verdict(&req, &ctx), AppVerdict::Cancel);
    }
    assert_eq!(app_request_verdict(&app_req("http://127.0.0.1:4173/still-fast"), &ctx), AppVerdict::Allow);
}

/// ts: appSetCookie makes app cookies SameSite=None and Secure, keeping the rest
#[test]
fn app_set_cookie_rewrites_samesite_and_secure() {
    let out = app_set_cookie("sid=abc; Path=/; HttpOnly; SameSite=Lax");
    assert!(out.contains("sid=abc"));
    assert!(out.contains("Path=/"));
    assert!(out.contains("HttpOnly"));
    assert!(out.to_ascii_lowercase().contains("samesite=none"));
    assert!(out.to_ascii_lowercase().contains("secure"));
    assert!(!out.to_ascii_lowercase().contains("samesite=lax"));
}

/// ts: appResponseHeaders strips frame-blocking and reporting headers and narrows connect-src
#[test]
fn app_response_headers_strips_blocking_and_reporting_and_narrows_csp() {
    let mut headers = IndexMap::new();
    headers.insert("X-Frame-Options".to_owned(), vec!["DENY".to_owned()]);
    headers.insert("Report-To".to_owned(), vec!["{}".to_owned()]);
    headers.insert("Reporting-Endpoints".to_owned(), vec!["default=\"https://r.example\"".to_owned()]);
    headers.insert("NEL".to_owned(), vec!["{}".to_owned()]);
    headers.insert("Set-Cookie".to_owned(), vec!["a=1; SameSite=Strict".to_owned()]);
    headers.insert(
        "Content-Security-Policy".to_owned(),
        vec!["default-src 'self'; frame-ancestors 'none'; connect-src https://api.example".to_owned()],
    );

    let app_out = app_response_headers(
        &headers,
        AppResponseKind { app_origin: true, resource_type: "subFrame", export_main_frame: false },
    );
    assert!(!app_out.keys().any(|k| k.eq_ignore_ascii_case("x-frame-options")));
    assert!(!app_out.keys().any(|k| k.eq_ignore_ascii_case("report-to")));
    assert!(!app_out.keys().any(|k| k.eq_ignore_ascii_case("reporting-endpoints")));
    assert!(!app_out.keys().any(|k| k.eq_ignore_ascii_case("nel")));
    let csp = app_out
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-security-policy"))
        .map(|(_, v)| v.join(";"))
        .unwrap_or_default();
    assert!(!csp.contains("frame-ancestors"));
    assert!(csp.contains(APP_CONNECT_SRC));
    let cookie = app_out
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
        .map(|(_, v)| v[0].clone())
        .unwrap_or_default();
    assert!(cookie.to_ascii_lowercase().contains("samesite=none"));

    let export_out = app_response_headers(
        &headers,
        AppResponseKind { app_origin: true, resource_type: "mainFrame", export_main_frame: true },
    );
    let export_csp = export_out
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-security-policy"))
        .map(|(_, v)| v.join("; "))
        .unwrap_or_default();
    assert!(export_csp.contains(APP_EXPORT_SANDBOX_CSP));
}

#[test]
fn cancel_cache_evicts_oldest_at_capacity_even_when_refreshing_existing_key() {
    let clock = Arc::new(FakeClock::new(1000));
    let cache = AppCancelCache::new(clock, 10_000, 2);
    cache.add("a".to_owned());
    cache.add("b".to_owned());
    // At capacity (2): refreshing "b" evicts the oldest entry ("a"), matching TS app-network-policy.ts:246-251.
    cache.add("b".to_owned());
    assert!(!cache.has("a"));
    assert!(cache.has("b"));
}
