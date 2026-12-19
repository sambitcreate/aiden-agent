//! port-of: main/services/design-canvas/app-frames/app-bridge-source.test.ts

use aiden_design_canvas::app_frames::app_bridge_source::{
    APP_BREAKPOINTS_SOURCE, APP_BRIDGE_PREFIX, APP_BRIDGE_SOURCE, app_bridge_injection,
};
use aiden_design_canvas::app_frames::support::{
    DESIGN_BRIDGE_CORE_SOURCE, INSPECT_CORE_SOURCE, TEXT_EDIT_CORE_SOURCE, validate_js_expression, validate_js_script,
};
use aiden_design_core::app_bridge_messages::{AppBridgeErrorKind, AppBridgeMessage, AppBridgeSourceAt};
use aiden_design_core::inspect_values::{DesignInspectSource, DesignInspectedElement, InspectPxOrNormal, InspectReply};
use aiden_design_core::schema::DesignRect;
use aiden_design_core::text_edit::DesignTextChange;
use base64::Engine as _;
use serde_json::{Value, json};

use crate::js_dom::JsPage;

const ORIGIN: &str = "http://127.0.0.1:5173";
const PRICING: &str = r#"<!doctype html><html><head><title>Pricing</title></head><body><main><h1>Pricing</h1><p id="plan">Pro</p></main></body></html>"#;
const CARDS: &str = r#"<!doctype html><html><head><title>Pricing</title></head><body>
  <main id="main" style="display:flex;row-gap:24px;padding:32px">
    <h1 id="pricing-title" class="title big" style="font-size:32px;line-height:40px;letter-spacing:0.5px;color:rgb(26, 28, 30);font-family:'Inter', sans-serif">Pricing</h1>
    <section class="price-card" style="padding:16px;border-radius:12px;background-color:rgb(240, 246, 252)"><h2>Free</h2></section>
    <section class="price-card" style="padding:16px;border-radius:12px"><h2>Pro</h2></section>
  </main>
</body></html>"#;
const WORDS: &str = r#"<!doctype html><html><head></head><body><main><h1 id="title">Pricing</h1><p id="tagline">Hello <strong>world</strong> again</p><p id="counter"></p><span id="badge">New</span><p id="pic">Look <img src="/a.png"> here</p><form><label id="field">Name <input id="name"></label></form></main></body></html>"#;

fn make_page(html: &str) -> JsPage {
    let page = JsPage::new(html, &format!("{ORIGIN}/pricing"));
    page.install_bridge("nonce-1", None);
    page
}

fn laid_out(page: JsPage) -> JsPage {
    page.set_box("#main", 0.0, 0.0, 664.0, 600.0);
    page.set_box("#pricing-title", 32.0, 32.0, 600.0, 40.0);
    page.set_box("section:nth-of-type(1)", 32.0, 96.0, 600.0, 120.0);
    page.set_box("section:nth-of-type(2)", 32.0, 240.0, 600.0, 120.0);
    page
}

fn inspected_of(page: &JsPage, req_id: &str) -> Option<Option<DesignInspectedElement>> {
    page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Inspect(InspectReply::Inspected { request_id, element }) if request_id == req_id => {
            Some(element.map(|b| *b))
        }
        _ => None,
    })
}

fn settled_of(page: &JsPage, req_id: &str) -> Vec<(String, bool)> {
    page.sent_messages()
        .into_iter()
        .filter_map(|m| match m {
            AppBridgeMessage::Settled { request_id, changed } if request_id == req_id => Some((request_id, changed)),
            _ => None,
        })
        .collect()
}

fn breakpoint_lists(page: &JsPage) -> Vec<Vec<i64>> {
    page.sent_messages()
        .into_iter()
        .filter_map(|m| match m {
            AppBridgeMessage::Breakpoints { widths } => Some(widths),
            _ => None,
        })
        .collect()
}

fn styled(css: &str) -> String {
    format!("<!doctype html><html><head><style>{css}</style></head><body><main>App</main></body></html>")
}

fn begin_edit(page: &JsPage, selector: &str, request_id: &str) {
    page.point_at(Some(selector));
    page.post_from_parent(
        json!({ "type": "aiden-app:inspect-at", "requestId": format!("inspect-{request_id}"), "x": 1, "y": 1 }),
    );
    page.post_from_parent(json!({ "type": "aiden-app:edit-begin", "requestId": request_id }));
}

fn inline_map_module(sources: &[&str], mappings: &str) -> String {
    let body = json!({ "version": 3, "sources": sources, "mappings": mappings }).to_string();
    let b64 = base64::engine::general_purpose::STANDARD.encode(body.as_bytes());
    format!("export function C() {{}}\n//# sourceMappingURL=data:application/json;base64,{b64}\n")
}

fn eval_breakpoints_of(media_text: &str) -> Vec<i64> {
    let page = JsPage::new("<!doctype html><html><body></body></html>", ORIGIN);
    let text_json = serde_json::to_string(media_text).unwrap();
    let out = page.eval_json(&format!("({APP_BREAKPOINTS_SOURCE}).breakpointsOf({text_json})"));
    out.as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect()
}

/// ts: the once-guard installs once per nonce; a guessed value doesn't stop it; a new nonce installs again
#[test]
fn once_guard_installs_once_per_nonce() {
    let page = make_page(PRICING);
    let route_count =
        |p: &JsPage| p.sent_messages().into_iter().filter(|m| matches!(m, AppBridgeMessage::Route { .. })).count();
    assert_eq!(route_count(&page), 1);
    page.install_bridge("nonce-1", None);
    assert_eq!(route_count(&page), 1);
    page.eval_void("window.dispatchEvent(new Event('load'));");
    let ready_count = page.sent_messages().into_iter().filter(|m| matches!(m, AppBridgeMessage::Ready)).count();
    assert_eq!(ready_count, 1);
    page.install_bridge("nonce-2", None);
    assert_eq!(route_count(&page), 2);

    let guessed = JsPage::new(PRICING, &format!("{ORIGIN}/pricing"));
    guessed.eval_void("window.__aidenAppBridge = 'guess';");
    guessed.install_bridge("nonce-1", None);
    assert_eq!(route_count(&guessed), 1);
}

/// ts: the injected expression's value is undefined, even with Promise.prototype.then replaced
#[test]
fn injected_expression_is_valid_void_iife() {
    let expr = app_bridge_injection("n");
    assert!(expr.starts_with("void ("));
    assert!(validate_js_expression(APP_BREAKPOINTS_SOURCE).is_ok());
    assert!(validate_js_expression(&APP_BRIDGE_SOURCE).is_ok());
    assert!(validate_js_script(&expr).is_ok());

    let page = JsPage::new(PRICING, &format!("{ORIGIN}/pricing"));
    page.eval_void("Promise.prototype.then = function () { return { poisoned: true }; };");
    let is_undef = page.eval_json(&format!("(({expr}) === undefined)"));
    assert_eq!(is_undef, json!(true));
}

#[test]
fn js_sources_preserve_ts_comments_byte_for_byte() {
    assert!(APP_BREAKPOINTS_SOURCE.contains("// The first width where \"width op N\" changes."));
    assert!(APP_BREAKPOINTS_SOURCE.contains("// One parenthesised feature, with no parentheses inside it."));
    assert!(DESIGN_BRIDGE_CORE_SOURCE.contains("// The cut falls before a surrogate pair rather than splitting it."));
    assert!(INSPECT_CORE_SOURCE.contains("/** An element's name, enough to find it again (4c, S196). */"));
    assert!(
        INSPECT_CORE_SOURCE
            .contains("/** The hovered element's rect and name, and whether it contains the selected element. */")
    );
    assert!(
        TEXT_EDIT_CORE_SOURCE
            .contains("/** S172: the inspected element itself, with no ancestor walk or promotion. */")
    );
    assert!(TEXT_EDIT_CORE_SOURCE.contains("/** Paste inserts plain text only, as one line (S172). */"));
    assert!(APP_BRIDGE_SOURCE.contains("// The walk passes an AbortSignal and aborts it after 1 s (S148)."));
    assert!(APP_BRIDGE_SOURCE.contains("// HMR (D13): only the page's own Vite client, on the frame's own origin."));
}

/// ts: the bridge answers only its parent, and only aiden-app requests
#[test]
fn bridge_answers_only_parent_and_aiden_app_prefix() {
    let page = make_page(PRICING);
    page.point_at(Some("h1"));
    page.post_from_other(json!({ "type": "aiden-app:pick-at", "requestId": "r1", "x": 1, "y": 1 }));
    page.post_from_parent(json!({ "type": "aiden-design:pick-at", "requestId": "r2", "x": 1, "y": 1 }));
    assert!(!page.sent_messages().iter().any(|m| matches!(m, AppBridgeMessage::Picked { .. })));

    page.post_from_parent(json!({ "type": "aiden-app:pick-at", "requestId": "r3", "x": 1, "y": 1 }));
    let picked_ids: Vec<_> = page
        .sent_messages()
        .into_iter()
        .filter_map(|m| match m {
            AppBridgeMessage::Picked { request_id, .. } => Some(request_id),
            _ => None,
        })
        .collect();
    assert_eq!(picked_ids, vec!["r3"]);
    assert!(page.raw_messages().iter().all(|v| {
        v.as_object()
            .and_then(|o| o.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with(APP_BRIDGE_PREFIX))
    }));
}

/// ts: the shared core answers pick-at and locate as the design bridge does
#[test]
fn shared_core_answers_pick_at_and_locate() {
    let page = make_page(PRICING);
    page.point_at(Some("#plan"));
    page.post_from_parent(json!({ "type": "aiden-app:pick-at", "requestId": "r1", "x": 3, "y": 4 }));
    let picked = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Picked { element, point, .. } => Some((element, point)),
        _ => None,
    });
    let (el, pt) = picked.unwrap();
    assert_eq!(el.as_ref().unwrap().selector, "#plan");
    assert_eq!(el.as_ref().unwrap().text, "Pro");
    assert_eq!(pt, [3.0, 4.0]);

    page.post_from_parent(json!({
        "type": "aiden-app:locate",
        "requestId": "l1",
        "items": [{ "commentId": "c1", "selector": "#plan", "text": "Pro", "tag": "p" }]
    }));
    let anchors = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Anchors { results, .. } => Some(results),
        _ => None,
    });
    assert!(anchors.unwrap()["c1"].candidates[0].selector_match);
}

/// ts: route posts the path at start and after pushState, replaceState and popstate; a long path is cut
#[test]
fn route_posts_on_start_history_and_cuts_long_paths() {
    let page = JsPage::new(PRICING, &format!("{ORIGIN}/pricing?plan=pro"));
    page.install_bridge("nonce-1", None);
    let long = format!("/{}", "x".repeat(3000));
    let long_json = serde_json::to_string(&long).unwrap();
    page.eval_void(&format!(
        r#"
        history.pushState(null, "", "/checkout");
        history.replaceState(null, "", "/checkout?step=2");
        location.pathname = "/back";
        location.search = "";
        window.dispatchEvent(new Event("popstate"));
        history.pushState(null, "", {long_json});
        "#
    ));
    let routes: Vec<String> = page
        .sent_messages()
        .into_iter()
        .filter_map(|m| match m {
            AppBridgeMessage::Route { path } => Some(path),
            _ => None,
        })
        .collect();
    assert_eq!(routes[0], "/pricing?plan=pro");
    assert_eq!(routes[1], "/checkout");
    assert_eq!(routes[2], "/checkout?step=2");
    assert_eq!(routes[3], "/back");
    assert_eq!(routes[4].len(), 2048);
}

/// ts: errors: thrown, rejected, Vite's and Next.js's overlays and a failed module each post their kind
#[test]
fn errors_all_four_kinds_posted_and_bounded() {
    let page = make_page(PRICING);
    page.eval_void(
        r#"
        window.dispatchEvent(new ErrorEvent("error", { message: "ReferenceError: x is not defined" }));
        window.dispatchEvent(new PromiseRejectionEvent("unhandledrejection", { reason: { message: "Rejected: " + "a".repeat(800) } }));
        const vite = document.createElement("vite-error-overlay");
        const shadow = document.createElement("div");
        const msgBody = document.createElement("div");
        msgBody.className = "message-body";
        msgBody.textContent = "Failed to resolve import";
        shadow.appendChild(msgBody);
        vite.shadowRoot = shadow;
        document.body.appendChild(vite);
        const next = document.createElement("nextjs-portal");
        next.textContent = "Module not found";
        document.body.appendChild(next);
        const script = document.createElement("script");
        script.setAttribute("type", "module");
        script.setAttribute("src", "/src/missing.tsx");
        document.body.appendChild(script);
        script.dispatchEvent(new Event("error", { bubbles: false }));
        "#,
    );
    let errors: Vec<(AppBridgeErrorKind, String)> = page
        .sent_messages()
        .into_iter()
        .filter_map(|m| match m {
            AppBridgeMessage::Error { kind, message, .. } => Some((kind, message)),
            _ => None,
        })
        .collect();
    assert!(errors.iter().any(|(k, m)| *k == AppBridgeErrorKind::Error && m.contains("ReferenceError")));
    assert!(errors.iter().any(|(k, m)| *k == AppBridgeErrorKind::Rejection && m.len() <= 500));
    assert!(errors.iter().any(|(k, m)| *k == AppBridgeErrorKind::Overlay && m.contains("Failed to resolve import")));
    assert!(errors.iter().any(|(k, m)| *k == AppBridgeErrorKind::Overlay && m.contains("Module not found")));
    assert!(errors.iter().any(|(k, m)| *k == AppBridgeErrorKind::Module && m.contains("/src/missing.tsx")));
}

/// ts: an error thrown inside a dependency points at the first line of the app's own code below it
#[test]
fn error_inside_dependency_points_at_first_app_frame() {
    let page = make_page(PRICING);
    let module_text = serde_json::to_string(&inline_map_module(&["src/App.tsx"], "AAAA;AAMA")).unwrap();
    page.eval_void(&format!(
        r#"
        window.__fetchHandler = () => Promise.resolve({{ text: () => Promise.resolve({module_text}) }});
        window.dispatchEvent(new ErrorEvent("error", {{
          message: "Boom",
          error: {{ stack: "Error: Boom\n    at dep ({ORIGIN}/node_modules/pkg/index.js:1:1)\n    at App ({ORIGIN}/src/App.tsx:2:1)" }}
        }}));
        "#
    ));
    let found = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Error { at, .. } => at,
        _ => None,
    });
    assert_eq!(found, Some(AppBridgeSourceAt { path: "src/App.tsx".to_owned(), line: Some(7) }));
}

/// ts: hmr: only the page's own Vite client is imported, and its afterUpdate posts hmr
#[test]
fn hmr_imports_only_same_origin_vite_client_and_posts_hmr() {
    let html_same = format!(
        r#"<!doctype html><html><head><script type="module" src="{ORIGIN}/@vite/client"></script></head><body></body></html>"#
    );
    let page = JsPage::new(&html_same, &format!("{ORIGIN}/"));
    page.eval_void(
        r#"
        globalThis.importedUrls = [];
        globalThis.afterUpdateCb = null;
        globalThis.testImporter = (url) => {
          globalThis.importedUrls.push(url);
          return Promise.resolve({
            createHotContext: () => ({ on: (ev, cb) => { if (ev === "vite:afterUpdate") globalThis.afterUpdateCb = cb; } })
          });
        };
        "#,
    );
    page.install_bridge("nonce-1", Some("globalThis.testImporter"));
    assert_eq!(page.eval_json("importedUrls"), json!([format!("{ORIGIN}/@vite/client")]));
    page.eval_void("afterUpdateCb();");
    assert!(page.sent_messages().iter().any(|m| matches!(m, AppBridgeMessage::Hmr)));

    // Cross-origin Vite client is NOT imported!
    let html_cross = r#"<!doctype html><html><head><script type="module" src="https://evil.example/@vite/client"></script></head><body></body></html>"#;
    let page2 = JsPage::new(html_cross, &format!("{ORIGIN}/"));
    page2.eval_void(
        r#"
        globalThis.importedUrls = [];
        globalThis.testImporter = (url) => { globalThis.importedUrls.push(url); return Promise.resolve({}); };
        "#,
    );
    page2.install_bridge("nonce-1", Some("globalThis.testImporter"));
    assert_eq!(page2.eval_json("importedUrls"), json!([]));
}

/// ts: an unmodified Escape posts escape; Shift+Escape doesn't
#[test]
fn unmodified_escape_posts_escape_shift_escape_does_not() {
    let page = make_page(PRICING);
    page.eval_void(
        "document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', shiftKey: true, bubbles: true }));",
    );
    assert!(!page.sent_messages().iter().any(|m| matches!(m, AppBridgeMessage::Escape)));
    page.eval_void("document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));");
    assert_eq!(page.sent_messages().iter().filter(|m| matches!(m, AppBridgeMessage::Escape)).count(), 1);
}

/// ts: set-scheme turns dark on and puts back exactly what it changed
#[test]
fn set_scheme_toggles_and_restores_exact_prior_state() {
    let html = r#"<!doctype html><html data-theme="light" class="app"><head></head><body></body></html>"#;
    let page = make_page(html);
    page.post_from_parent(json!({ "type": "aiden-app:set-scheme", "dark": true }));
    assert_eq!(page.eval_json("document.documentElement.style.colorScheme"), json!("dark"));
    assert_eq!(page.eval_json("document.documentElement.getAttribute('data-theme')"), json!("dark"));
    assert_eq!(page.eval_json("document.documentElement.classList.contains('dark')"), json!(true));
    assert_eq!(page.eval_json("document.documentElement.classList.contains('app')"), json!(true));

    page.post_from_parent(json!({ "type": "aiden-app:set-scheme", "dark": false }));
    assert_eq!(page.eval_json("document.documentElement.style.colorScheme"), json!(""));
    assert_eq!(page.eval_json("document.documentElement.getAttribute('data-theme')"), json!("light"));
    assert_eq!(page.eval_json("document.documentElement.classList.contains('dark')"), json!(false));
    assert_eq!(page.eval_json("document.documentElement.classList.contains('app')"), json!(true));
}

/// ts: source-at answers through the React walk, and with no element, owners only
#[test]
fn source_at_answers_through_react_walk() {
    let page = make_page(PRICING);
    page.eval_void(
        r#"
        function App() {}
        function Pricing() {}
        const app = { type: App };
        const pricing = { type: Pricing, return: app, _debugOwner: app, _debugSource: { fileName: "src/Pricing.tsx", lineNumber: 7 } };
        document.querySelector("h1").__reactFiber$test = { type: "h1", return: pricing };
        "#,
    );
    page.point_at(Some("h1"));
    page.post_from_parent(json!({ "type": "aiden-app:source-at", "requestId": "s1", "x": 1, "y": 1 }));
    let src1 = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Source { request_id, component, owners, path, line, .. } if request_id == "s1" => {
            Some((component, owners, path, line))
        }
        _ => None,
    });
    assert_eq!(
        src1,
        Some((Some("Pricing".to_owned()), vec!["App".to_owned()], Some("src/Pricing.tsx".to_owned()), Some(7)))
    );

    page.point_at(None);
    page.post_from_parent(json!({ "type": "aiden-app:source-at", "requestId": "s2", "x": 1, "y": 1 }));
    let src2 = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Source { request_id, component, owners, path, line, .. } if request_id == "s2" => {
            Some((component, owners, path, line))
        }
        _ => None,
    });
    assert_eq!(src2, Some((None, vec![], None, None)));
}

/// ts: breakpoints come from min-width, max-width and range queries
#[test]
fn breakpoints_from_min_max_and_range_queries() {
    let page = make_page(&styled(
        r#"
        @media (min-width: 640px) { main { color: red; } }
        @media (max-width: 767px) { main { color: blue; } }
        @media (width >= 64rem) { main { color: green; } }
        "#,
    ));
    page.eval_void("window.dispatchEvent(new Event('load'));");
    assert_eq!(breakpoint_lists(&page), vec![vec![640, 768, 1024]]);
}

/// ts: a chained range gives both ends
#[test]
fn chained_range_gives_both_ends() {
    assert_eq!(eval_breakpoints_of("(600px <= width < 1200px)"), vec![600, 1200]);
}

/// ts: nested media inside @supports, @layer and @scope count; container queries don't
#[test]
fn nested_media_in_supports_layer_scope_count_container_does_not() {
    let page = make_page(&styled(
        r#"
        @supports (display: grid) { @media (min-width: 640px) { a {} } }
        @layer base { @media (min-width: 768px) { a {} } }
        @scope (.card) { @media (min-width: 1024px) { a {} } }
        @container (min-width: 500px) { @media (min-width: 900px) { a {} } }
        "#,
    ));
    page.eval_void("window.dispatchEvent(new Event('load'));");
    assert_eq!(breakpoint_lists(&page), vec![vec![640, 768, 1024]]);
}

/// ts: an @import's media and its sheet count, without looping
#[test]
fn import_media_and_cyclic_sheets_walked_once() {
    let page = make_page(PRICING);
    page.eval_void(
        r#"
        const s1 = new CSSStyleSheet([]);
        const s2 = new CSSStyleSheet([
          new CSSMediaRule("(min-width: 800px)", []),
          new CSSImportRule("(min-width: 640px)", s1),
        ]);
        s1.cssRules.push(new CSSImportRule("(min-width: 1024px)", s2));
        document._extraSheets.push(s1);
        window.dispatchEvent(new Event("load"));
        "#,
    );
    assert_eq!(breakpoint_lists(&page), vec![vec![640, 800, 1024]]);
}

/// ts: a cross-origin sheet is skipped without throwing
#[test]
fn cross_origin_sheet_skipped_without_error() {
    let page = make_page(&styled("@media (min-width: 768px) { a {} }"));
    page.eval_void(
        r#"
        const cross = {};
        Object.defineProperty(cross, "cssRules", { get() { throw new Error("SecurityError"); } });
        document._extraSheets.push(cross);
        window.dispatchEvent(new Event("load"));
        "#,
    );
    assert_eq!(breakpoint_lists(&page), vec![vec![768]]);
}

/// ts: the walk stops at its caps
#[test]
fn breakpoint_walk_stops_at_rules_sheets_depth_and_media_length_caps() {
    let page = make_page(PRICING);
    page.eval_void(
        r#"
        // 70 sheets: sheet #65+ should not be visited
        for (let i = 0; i < 70; i++) {
          const w = 300 + i * 10;
          document._extraSheets.push(new CSSStyleSheet([new CSSMediaRule(`(min-width: ${w}px)`, [])]));
        }
        window.dispatchEvent(new Event("load"));
        "#,
    );
    let widths = breakpoint_lists(&page).pop().unwrap();
    assert!(widths.len() <= 24);
    assert!(!widths.contains(&(300 + 65 * 10)));

    // Depth cap (8): rule at depth 10 skipped
    let page_depth = make_page(PRICING);
    page_depth.eval_void(
        r#"
        let rule = new CSSMediaRule("(min-width: 999px)", []);
        for (let d = 0; d < 10; d++) rule = new CSSSupportsRule([rule]);
        document._extraSheets.push(new CSSStyleSheet([rule]));
        window.dispatchEvent(new Event("load"));
        "#,
    );
    assert!(breakpoint_lists(&page_depth).is_empty());

    // Media text > 1024 chars ignored
    let long_media = format!("({}) and (min-width: 700px)", "a".repeat(1100));
    assert!(eval_breakpoints_of(&long_media).is_empty());
}

/// ts: out-of-range ticks are dropped and the list is capped at 24 before posting
#[test]
fn out_of_range_ticks_dropped_and_capped_at_24() {
    let mut css = String::from("@media (min-width: 100px) {} @media (min-width: 5000px) {}");
    for i in 0..30 {
        css.push_str(&format!("@media (min-width: {}px) {{}}", 300 + i * 20));
    }
    let page = make_page(&styled(&css));
    page.eval_void("window.dispatchEvent(new Event('load'));");
    let widths = breakpoint_lists(&page).pop().unwrap();
    assert_eq!(widths.len(), 24);
    assert!(widths.iter().all(|&w| (200..=4000).contains(&w)));
    assert_eq!(widths[0], 300);
}

/// ts: removing every media rule sends an empty list once
#[test]
fn removing_all_media_rules_sends_empty_list_once() {
    let html = format!(
        r#"<!doctype html><html><head><style id="s">@media (min-width: 640px) {{ a {{}} }}</style><script type="module" src="{ORIGIN}/@vite/client"></script></head><body></body></html>"#
    );
    let page = JsPage::new(&html, &format!("{ORIGIN}/"));
    page.eval_void(
        r#"
        globalThis.afterUpdateCb = null;
        globalThis.testImporter = () => Promise.resolve({
          createHotContext: () => ({ on: (ev, cb) => { if (ev === "vite:afterUpdate") globalThis.afterUpdateCb = cb; } })
        });
        "#,
    );
    page.install_bridge("nonce-1", Some("globalThis.testImporter"));
    page.eval_void(
        r##"
        window.dispatchEvent(new Event("load"));
        document.querySelector("#s").textContent = "body { color: black; }";
        afterUpdateCb();
        afterUpdateCb();
        "##,
    );
    assert_eq!(breakpoint_lists(&page), vec![vec![640], vec![]]);
}

/// ts: breakpointsOf follows the tick table: min and >= ceil, max and > floor + 1, < ceil
#[test]
fn breakpoints_of_tick_table() {
    assert_eq!(eval_breakpoints_of("(min-width: 639.2px)"), vec![640]);
    assert_eq!(eval_breakpoints_of("(width >= 639.2px)"), vec![640]);
    assert_eq!(eval_breakpoints_of("(max-width: 767.9px)"), vec![768]);
    assert_eq!(eval_breakpoints_of("(width <= 767.9px)"), vec![768]);
    assert_eq!(eval_breakpoints_of("(width > 767.9px)"), vec![768]);
    assert_eq!(eval_breakpoints_of("(width < 767.2px)"), vec![768]);
    assert_eq!(eval_breakpoints_of("(40rem <= width)"), vec![640]);
    assert_eq!(eval_breakpoints_of("(40em < width)"), vec![641]);
}

/// ts: inspect-at reports the element under the point with its values and parent rect
#[test]
fn inspect_at_reports_values_and_parent_rect() {
    let page = laid_out(make_page(CARDS));
    page.point_at(Some("#pricing-title"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "i1", "x": 40, "y": 40 }));
    let el = inspected_of(&page, "i1").unwrap().unwrap();
    assert_eq!(el.selector, "#pricing-title");
    assert_eq!(el.tag, "h1");
    assert_eq!(el.text, "Pricing");
    assert_eq!(el.rect, DesignRect { x: 32.0, y: 32.0, w: 600.0, h: 40.0 });
    assert_eq!(el.parent_rect, Some(DesignRect { x: 0.0, y: 0.0, w: 664.0, h: 600.0 }));
    assert_eq!(el.values.font.size, Some(32.0));
    assert_eq!(el.values.font.line_height, Some(InspectPxOrNormal::Px(40.0)));
    assert_eq!(el.values.color.as_deref(), Some("#1a1c1e"));
    assert_eq!(el.crumbs.last().map(String::as_str), Some("h1#pricing-title.title.big"));
}

/// ts: inspect-step walks parent, child and siblings from the selected element, and answers null at the ends
#[test]
fn inspect_step_walks_tree_and_returns_null_at_ends() {
    let page = laid_out(make_page(CARDS));
    page.point_at(Some("section:nth-of-type(1)"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "start", "x": 40, "y": 100 }));
    assert_eq!(inspected_of(&page, "start").unwrap().unwrap().tag, "section");

    page.post_from_parent(json!({ "type": "aiden-app:inspect-step", "requestId": "child", "step": "child" }));
    assert_eq!(inspected_of(&page, "child").unwrap().unwrap().tag, "h2");

    page.post_from_parent(json!({ "type": "aiden-app:inspect-step", "requestId": "parent", "step": "parent" }));
    assert_eq!(inspected_of(&page, "parent").unwrap().unwrap().tag, "section");

    page.post_from_parent(json!({ "type": "aiden-app:inspect-step", "requestId": "next", "step": "next" }));
    assert_eq!(inspected_of(&page, "next").unwrap().unwrap().text, "Pro");

    page.post_from_parent(json!({ "type": "aiden-app:inspect-step", "requestId": "end", "step": "next" }));
    assert_eq!(inspected_of(&page, "end"), Some(None));
}

/// ts: inspect-root inspects the first element under body
#[test]
fn inspect_root_selects_first_child_of_body() {
    let page = laid_out(make_page(CARDS));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-root", "requestId": "r1" }));
    assert_eq!(inspected_of(&page, "r1").unwrap().unwrap().selector, "#main");
}

/// ts: measure-at reports the hovered rect and whether it contains the selected element
#[test]
fn measure_at_reports_rect_and_contains() {
    let page = laid_out(make_page(CARDS));
    page.point_at(Some("#pricing-title"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "sel", "x": 40, "y": 40 }));

    page.point_at(Some("#main"));
    page.post_from_parent(json!({ "type": "aiden-app:measure-at", "requestId": "m1", "x": 10, "y": 10 }));

    page.point_at(Some("section:nth-of-type(1)"));
    page.post_from_parent(json!({ "type": "aiden-app:measure-at", "requestId": "m2", "x": 40, "y": 100 }));

    let m1 = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Inspect(InspectReply::Measured { request_id, target, contains, .. })
            if request_id == "m1" =>
        {
            Some((target, contains))
        }
        _ => None,
    });
    let m2 = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Inspect(InspectReply::Measured { request_id, target, contains, .. })
            if request_id == "m2" =>
        {
            Some((target, contains))
        }
        _ => None,
    });
    assert_eq!(m1, Some((Some(DesignRect { x: 0.0, y: 0.0, w: 664.0, h: 600.0 }), true)));
    assert_eq!(m2, Some((Some(DesignRect { x: 32.0, y: 96.0, w: 600.0, h: 120.0 }), false)));
}

/// ts: 4c: measure-at answers the target's selector, tag and text
#[test]
fn measure_at_answers_target_element_identity() {
    let page = laid_out(make_page(CARDS));
    page.point_at(Some("#pricing-title"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "sel", "x": 40, "y": 40 }));

    page.point_at(Some("section:nth-of-type(1)"));
    page.post_from_parent(json!({ "type": "aiden-app:measure-at", "requestId": "m1", "x": 40, "y": 100 }));
    let el = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Inspect(InspectReply::Measured { request_id, element, .. }) if request_id == "m1" => element,
        _ => None,
    });
    let target = el.unwrap();
    assert_eq!(target.tag, "section");
    assert_eq!(target.text, "Free");
}

/// ts: 4c: inspect-at names the parent alongside parentRect, and body has neither
#[test]
fn inspect_at_names_parent_and_body_has_neither() {
    let page = laid_out(make_page(CARDS));
    page.point_at(Some("#pricing-title"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "h", "x": 40, "y": 40 }));
    let h = inspected_of(&page, "h").unwrap().unwrap();
    assert_eq!(h.parent.as_ref().map(|p| p.selector.as_str()), Some("#main"));

    page.point_at(Some("body"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "b", "x": 1, "y": 1 }));
    let b = inspected_of(&page, "b").unwrap().unwrap();
    assert!(b.parent.is_none());
    assert!(b.parent_rect.is_none());
}

/// ts: inspect-clear forgets the selection: a step after it answers null
#[test]
fn inspect_clear_forgets_selection() {
    let page = laid_out(make_page(CARDS));
    page.point_at(Some("#pricing-title"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "i1", "x": 40, "y": 40 }));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-clear" }));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-step", "requestId": "s1", "step": "parent" }));
    assert_eq!(inspected_of(&page, "s1"), Some(None));
}

/// ts: inspect commands from another window are ignored
#[test]
fn inspect_commands_from_other_window_ignored() {
    let page = laid_out(make_page(CARDS));
    page.point_at(Some("#pricing-title"));
    page.post_from_other(json!({ "type": "aiden-app:inspect-at", "requestId": "bad", "x": 40, "y": 40 }));
    assert_eq!(inspected_of(&page, "bad"), None);
}

/// ts: a page that replaced getComputedStyle still gets a reply the parser bounds
#[test]
fn hostile_get_computed_style_bounded_by_bridge_and_parser() {
    let page = laid_out(make_page(CARDS));
    page.eval_void(
        r#"
        window.getComputedStyle = () => ({
          fontFamily: "X".repeat(500),
          fontSize: "16px",
          color: "rgb(1, 2, 3)",
          backgroundColor: "not-a-color",
        });
        "#,
    );
    page.point_at(Some("#pricing-title"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "h1", "x": 40, "y": 40 }));
    let el = inspected_of(&page, "h1").unwrap().unwrap();
    assert!(el.values.font.family.as_deref().unwrap_or("").len() <= 80);
    assert_eq!(el.values.font.size, Some(16.0));
}

/// ts: inspected rects are in document pixels: after scrolling 300 px the same element's y grows by 300
#[test]
fn inspected_rects_in_document_pixels_grow_by_scroll_y() {
    let page = laid_out(make_page(CARDS));
    page.point_at(Some("section:nth-of-type(2)"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "a", "x": 1, "y": 1 }));
    let before = inspected_of(&page, "a").unwrap().unwrap().rect.y;

    // Simulate a fixed-viewport rect at y=240 while scrollY=300 -> doc y = 240 + 300 = before + 300
    page.eval_void(
        r#"
        window.scrollY = 300;
        const sec2 = document.querySelector("section:nth-of-type(2)");
        sec2.getBoundingClientRect = () => ({ left: 32, top: 240, right: 632, bottom: 360, width: 600, height: 120 });
        "#,
    );
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "b", "x": 1, "y": 1 }));
    let after = inspected_of(&page, "b").unwrap().unwrap().rect.y;
    assert_eq!(after, before + 300.0);
}

/// ts: inspect-at includes the React walk's source
#[test]
fn inspect_at_includes_react_walk_source() {
    let page = laid_out(make_page(CARDS));
    page.eval_void(
        r#"
        function Pricing() {}
        const comp = { type: Pricing, _debugSource: { fileName: "src/Pricing.tsx", lineNumber: 9 } };
        document.querySelector("h1").__reactFiber$test = { type: "h1", return: comp };
        "#,
    );
    page.point_at(Some("h1"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "i1", "x": 1, "y": 1 }));
    assert_eq!(
        inspected_of(&page, "i1").unwrap().unwrap().source,
        Some(DesignInspectSource {
            component: Some("Pricing".to_owned()),
            owners: vec![],
            path: Some("src/Pricing.tsx".to_owned()),
            line: Some(9),
            base: None,
        })
    );
}

/// ts: pick-at on an app page reports the walk for the element it picked, the parent with wide
#[test]
fn pick_at_reports_walk_and_widens_to_parent() {
    let page = laid_out(make_page(CARDS));
    page.eval_void(
        r#"
        function Pricing() {}
        function Card() {}
        const pricing = { type: Pricing, _debugSource: { fileName: "src/Pricing.tsx", lineNumber: 3 } };
        const card = { type: Card, return: pricing, _debugOwner: pricing, _debugSource: { fileName: "src/Card.tsx", lineNumber: 5 } };
        document.querySelector("section h2").__reactFiber$test = { type: "h2", return: card };
        document.querySelector("section").__reactFiber$test = { type: "section", return: pricing };
        "#,
    );
    page.point_at(Some("section h2"));
    page.post_from_parent(json!({ "type": "aiden-app:pick-at", "requestId": "p1", "x": 1, "y": 1 }));
    page.post_from_parent(json!({ "type": "aiden-app:pick-at", "requestId": "p2", "x": 1, "y": 1, "wide": true }));

    let find = |id: &str| {
        page.sent_messages().into_iter().find_map(|m| match m {
            AppBridgeMessage::Picked { request_id, element, source, .. } if request_id == id => Some((element, source)),
            _ => None,
        })
    };
    let (n_el, n_src) = find("p1").unwrap();
    let (w_el, w_src) = find("p2").unwrap();
    assert_eq!(n_el.unwrap().tag, "h2");
    assert_eq!(n_src.unwrap().component.as_deref(), Some("Card"));
    assert_eq!(w_el.unwrap().tag, "section");
    assert_eq!(w_src.unwrap().component.as_deref(), Some("Pricing"));
}

/// ts: pick-at keeps the element and point it picked when the page scrolls during the source fetch
#[test]
fn pick_at_snapshots_element_and_point_before_slow_fetch() {
    let page = laid_out(make_page(CARDS));
    page.eval_void(&format!(
        r#"
        function Pricing() {{}}
        const comp = {{ type: Pricing }};
        document.querySelector("h1").__reactFiber$test = {{
          type: "h1",
          return: comp,
          _debugStack: {{ stack: "Error\n    at Pricing ({ORIGIN}/src/Pricing.tsx:4:10)" }}
        }};
        globalThis.resolveFetch = null;
        window.__fetchHandler = () => new Promise((res) => {{
          globalThis.resolveFetch = () => res({{ text: () => Promise.resolve("export {{}}") }});
        }});
        "#
    ));
    page.point_at(Some("h1"));
    page.post_from_parent(json!({ "type": "aiden-app:pick-at", "requestId": "p1", "x": 10, "y": 20 }));
    page.eval_void("window.scrollY = 500;");
    page.point_at(Some("section:nth-of-type(2)"));
    page.eval_void("resolveFetch();");

    let picked = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Picked { element, point, source, .. } => Some((element, point, source)),
        _ => None,
    });
    let (el, pt, src) = picked.unwrap();
    assert_eq!(el.as_ref().unwrap().selector, "#pricing-title");
    assert_eq!(el.as_ref().unwrap().rect, DesignRect { x: 32.0, y: 32.0, w: 600.0, h: 40.0 });
    assert_eq!(pt, [10.0, 20.0]);
    assert_eq!(src.unwrap().path.as_deref(), Some("src/Pricing.tsx"));
}

/// ts: the app bridge posts scroll at most once a frame, and once right after ready
#[test]
fn scroll_posts_once_after_ready_and_coalesces_per_frame() {
    let page = make_page(CARDS);
    page.eval_void("window.dispatchEvent(new Event('load'));");
    let msgs = page.sent_messages();
    let ready_at = msgs.iter().position(|m| matches!(m, AppBridgeMessage::Ready)).unwrap();
    let scroll_at = msgs.iter().position(|m| matches!(m, AppBridgeMessage::Scroll { .. })).unwrap();
    assert!(scroll_at > ready_at);

    page.eval_void(
        r#"
        window.scrollY = 120;
        for (let i = 0; i < 5; i++) window.dispatchEvent(new Event("scroll"));
        "#,
    );
    page.flush_raf();
    let scrolls: Vec<_> = page
        .sent_messages()
        .into_iter()
        .filter_map(|m| match m {
            AppBridgeMessage::Scroll { x, y } => Some((x, y)),
            _ => None,
        })
        .collect();
    assert_eq!(scrolls, vec![(0.0, 0.0), (0.0, 120.0)]);
}

/// ts: expect-update after a text change answers settled changed once the DOM has been quiet for 400 ms
#[test]
fn expect_update_answers_after_400ms_quiet() {
    let page = make_page(WORDS);
    page.post_from_parent(json!({ "type": "aiden-app:expect-update", "requestId": "u1", "sinceMs": 0 }));
    page.advance_timers(100);
    page.eval_void("document.querySelector('#title').firstChild.data = 'Plans';");
    page.advance_timers(399);
    assert!(settled_of(&page, "u1").is_empty());
    page.advance_timers(1);
    assert_eq!(settled_of(&page, "u1"), vec![("u1".to_owned(), true)]);
}

/// ts: expect-update with sinceMs counts a mutation that happened before the request
#[test]
fn expect_update_since_ms_counts_recent_mutation_only() {
    let page = make_page(WORDS);
    page.eval_void("document.querySelector('#title').firstChild.data = 'Updated';");
    page.advance_timers(100);
    page.post_from_parent(json!({ "type": "aiden-app:expect-update", "requestId": "u1", "sinceMs": 500 }));
    page.advance_timers(300);
    assert_eq!(settled_of(&page, "u1"), vec![("u1".to_owned(), true)]);

    // Mutation older than sinceMs does not count
    let page2 = make_page(WORDS);
    page2.eval_void("document.querySelector('#title').firstChild.data = 'Old';");
    page2.advance_timers(1000);
    page2.post_from_parent(json!({ "type": "aiden-app:expect-update", "requestId": "u2", "sinceMs": 200 }));
    page2.advance_timers(400);
    assert!(settled_of(&page2, "u2").is_empty());
    page2.advance_timers(4600);
    assert_eq!(settled_of(&page2, "u2"), vec![("u2".to_owned(), false)]);
}

/// ts: expect-update with no mutation answers changed false at 5 s, and a page that mutates every 100 ms answers changed true at 5 s
#[test]
fn expect_update_5s_deadline_quiet_vs_mutating() {
    let quiet = make_page(WORDS);
    quiet.post_from_parent(json!({ "type": "aiden-app:expect-update", "requestId": "q1", "sinceMs": 0 }));
    quiet.advance_timers(4999);
    assert!(settled_of(&quiet, "q1").is_empty());
    quiet.advance_timers(1);
    assert_eq!(settled_of(&quiet, "q1"), vec![("q1".to_owned(), false)]);

    let busy = make_page(WORDS);
    busy.post_from_parent(json!({ "type": "aiden-app:expect-update", "requestId": "b1", "sinceMs": 0 }));
    for i in 0..50 {
        busy.advance_timers(100);
        busy.eval_void(&format!("document.querySelector('#counter').textContent = 'tick {i}';"));
    }
    assert_eq!(settled_of(&busy, "b1"), vec![("b1".to_owned(), true)]);
}

/// ts: two overlapping expect-updates count one mutation once: the second stays open and answers changed false at 5 s
#[test]
fn overlapping_expect_updates_count_mutation_once() {
    let page = make_page(WORDS);
    page.post_from_parent(json!({ "type": "aiden-app:expect-update", "requestId": "a", "sinceMs": 0 }));
    page.post_from_parent(json!({ "type": "aiden-app:expect-update", "requestId": "b", "sinceMs": 0 }));
    page.advance_timers(50);
    page.eval_void("document.querySelector('#title').firstChild.data = 'Changed once';");
    page.advance_timers(400);
    assert_eq!(settled_of(&page, "a"), vec![("a".to_owned(), true)]);
    assert!(settled_of(&page, "b").is_empty());
    page.advance_timers(4600);
    assert_eq!(settled_of(&page, "b"), vec![("b".to_owned(), false)]);
}

/// ts: attribute changes alone don't count as a mutation
#[test]
fn attribute_changes_alone_do_not_count() {
    let page = make_page(WORDS);
    page.post_from_parent(json!({ "type": "aiden-app:expect-update", "requestId": "a1", "sinceMs": 0 }));
    page.eval_void("document.querySelector('#title').setAttribute('class', 'active');");
    page.advance_timers(500);
    assert!(settled_of(&page, "a1").is_empty());
    page.advance_timers(4500);
    assert_eq!(settled_of(&page, "a1"), vec![("a1".to_owned(), false)]);
}

/// ts: a vite-error-overlay appearing after expect-update answers changed false, and the bridge's own outline and style nodes never count
#[test]
fn overlay_and_bridge_nodes_never_count_as_mutations() {
    let page = make_page(WORDS);
    page.post_from_parent(json!({ "type": "aiden-app:expect-update", "requestId": "o1", "sinceMs": 0 }));
    page.eval_void("document.body.appendChild(document.createElement('vite-error-overlay'));");
    page.point_at(Some("#title"));
    page.post_from_parent(json!({ "type": "aiden-app:hover-at", "x": 1, "y": 1 }));
    page.advance_timers(500);
    assert!(settled_of(&page, "o1").is_empty());
    page.advance_timers(4500);
    assert_eq!(settled_of(&page, "o1"), vec![("o1".to_owned(), false)]);
}

/// ts: one mutation answers changed true for one expect-update; the next request with the same sinceMs answers false
#[test]
fn one_mutation_consumed_by_first_expect_update() {
    let page = make_page(WORDS);
    page.eval_void("document.querySelector('#title').firstChild.data = 'Once';");
    page.advance_timers(100);
    page.post_from_parent(json!({ "type": "aiden-app:expect-update", "requestId": "u1", "sinceMs": 500 }));
    page.advance_timers(300);
    assert_eq!(settled_of(&page, "u1"), vec![("u1".to_owned(), true)]);

    page.post_from_parent(json!({ "type": "aiden-app:expect-update", "requestId": "u2", "sinceMs": 500 }));
    page.advance_timers(5000);
    assert_eq!(settled_of(&page, "u2"), vec![("u2".to_owned(), false)]);
}

/// ts: committing or cancelling a text edit, then expect-update {sinceMs: 1000}, answers changed false
#[test]
fn text_edit_commit_or_cancel_never_counts_for_expect_update() {
    let page = make_page(WORDS);
    begin_edit(&page, "#title", "e1");
    page.eval_void("document.querySelector('#title').firstChild.data = 'Edited';");
    page.eval_void("document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));");
    page.post_from_parent(json!({ "type": "aiden-app:expect-update", "requestId": "u1", "sinceMs": 1000 }));
    page.advance_timers(5000);
    assert_eq!(settled_of(&page, "u1"), vec![("u1".to_owned(), false)]);
}

/// ts: edit-begin edits the inspector's selected element; Enter commits and edit-end reports the plain change
#[test]
fn edit_begin_and_enter_commit_reports_plain_change() {
    let page = make_page(WORDS);
    begin_edit(&page, "#title", "e1");
    assert_eq!(page.eval_json("document.querySelector('#title').getAttribute('contenteditable')"), json!("true"));
    page.eval_void("document.querySelector('#title').firstChild.data = 'Plans & Pricing';");
    page.eval_void("document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));");

    let ended = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::EditEnd { request_id, cancelled, plain, changes, .. } if request_id == "e1" => {
            Some((cancelled, plain, changes))
        }
        _ => None,
    });
    assert_eq!(
        ended,
        Some((
            false,
            true,
            vec![DesignTextChange { before: "Pricing".to_owned(), after: "Plans & Pricing".to_owned() }]
        ))
    );
}

/// ts: a click inside the element being edited (a Space on an edited button) reaches none of the page's own handlers; after the edit it does
#[test]
fn click_inside_edited_element_blocked_during_edit_allowed_after() {
    let page = make_page(WORDS);
    page.eval_void(
        r##"
        globalThis.clicks = 0;
        document.querySelector("#title").addEventListener("click", () => { globalThis.clicks += 1; });
        "##,
    );
    begin_edit(&page, "#title", "e1");
    page.eval_void(
        "document.querySelector('#title').dispatchEvent(new Event('click', { bubbles: true, cancelable: true }));",
    );
    assert_eq!(page.eval_json("clicks"), json!(0));

    page.post_from_parent(json!({ "type": "aiden-app:edit-finish", "cancel": true }));
    page.eval_void(
        "document.querySelector('#title').dispatchEvent(new Event('click', { bubbles: true, cancelable: true }));",
    );
    assert_eq!(page.eval_json("clicks"), json!(1));
}

/// ts: after edit-end the element holds its original child nodes, the same objects, with their original text
#[test]
fn after_edit_end_original_child_nodes_and_text_restored() {
    let page = make_page(WORDS);
    page.eval_void("globalThis.origText = document.querySelector('#title').firstChild;");
    begin_edit(&page, "#title", "e1");
    page.eval_void("document.querySelector('#title').replaceChildren(document.createTextNode('Replaced'));");
    page.post_from_parent(json!({ "type": "aiden-app:edit-finish", "cancel": false }));
    assert_eq!(page.eval_json("document.querySelector('#title').firstChild === origText"), json!(true));
    assert_eq!(page.eval_json("document.querySelector('#title').firstChild.data"), json!("Pricing"));
}

/// ts: an element with adjacent text nodes (Count {count}) keeps both text node objects, and the page never calls normalize
#[test]
fn adjacent_text_nodes_preserved_without_normalize() {
    let page = make_page(WORDS);
    page.eval_void(
        r##"
        const c = document.querySelector("#counter");
        globalThis.t1 = document.createTextNode("Count ");
        globalThis.t2 = document.createTextNode("3");
        c.appendChild(t1);
        c.appendChild(t2);
        globalThis.liveNormalizeCalled = false;
        c.normalize = () => { globalThis.liveNormalizeCalled = true; };
        "##,
    );
    begin_edit(&page, "#counter", "e1");
    page.eval_void("t2.data = '4';");
    page.post_from_parent(json!({ "type": "aiden-app:edit-finish", "cancel": false }));
    assert_eq!(page.eval_json("liveNormalizeCalled"), json!(false));
    assert_eq!(page.eval_json("document.querySelector('#counter').childNodes.length"), json!(2));
    assert_eq!(page.eval_json("document.querySelector('#counter').childNodes[0] === t1"), json!(true));
    assert_eq!(page.eval_json("document.querySelector('#counter').childNodes[1] === t2"), json!(true));
    assert_eq!(page.eval_json("t2.data"), json!("3"));
}

/// ts: an edit inside <p>Hello <strong>world</strong></p> puts back the strong's own text node
#[test]
fn edit_inside_nested_strong_restores_strong_text_node() {
    let page = make_page(WORDS);
    page.eval_void("globalThis.origStrongText = document.querySelector('#tagline strong').firstChild;");
    begin_edit(&page, "#tagline", "e1");
    page.eval_void("document.querySelector('#tagline strong').firstChild.data = 'friends';");
    page.post_from_parent(json!({ "type": "aiden-app:edit-finish", "cancel": false }));
    assert_eq!(page.eval_json("document.querySelector('#tagline strong').firstChild === origStrongText"), json!(true));
    assert_eq!(page.eval_json("document.querySelector('#tagline strong').firstChild.data"), json!("world"));
    let changes = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::EditEnd { request_id, changes, .. } if request_id == "e1" => Some(changes),
        _ => None,
    });
    assert_eq!(changes, Some(vec![DesignTextChange { before: "world".to_owned(), after: "friends".to_owned() }]));
}

/// ts: edit-start and edit-end carry edit-begin's requestId, and nothing posts edit-* without an edit-begin
#[test]
fn edit_start_and_end_echo_request_id_and_never_fire_unasked() {
    let page = make_page(WORDS);
    page.eval_void("document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));");
    assert!(
        !page
            .sent_messages()
            .iter()
            .any(|m| matches!(m, AppBridgeMessage::EditStart { .. } | AppBridgeMessage::EditEnd { .. }))
    );

    begin_edit(&page, "#title", "req-99");
    page.post_from_parent(json!({ "type": "aiden-app:edit-finish", "cancel": false }));
    let start_id = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::EditStart { request_id, .. } => Some(request_id),
        _ => None,
    });
    let end_id = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::EditEnd { request_id, .. } => Some(request_id),
        _ => None,
    });
    assert_eq!(start_id.as_deref(), Some("req-99"));
    assert_eq!(end_id.as_deref(), Some("req-99"));
}

/// ts: a double-click on an app page starts no edit
#[test]
fn double_click_starts_no_edit() {
    let page = make_page(WORDS);
    page.eval_void("document.querySelector('#title').dispatchEvent(new Event('dblclick', { bubbles: true }));");
    assert!(!page.sent_messages().iter().any(|m| matches!(m, AppBridgeMessage::EditStart { .. })));
}

/// ts: Esc cancels, posts edit-end cancelled, and no escape message goes out while editing
#[test]
fn esc_cancels_edit_without_posting_escape() {
    let page = make_page(WORDS);
    begin_edit(&page, "#title", "esc-1");
    page.eval_void("document.querySelector('#title').firstChild.data = 'Draft';");
    page.eval_void("document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));");
    assert!(!page.sent_messages().iter().any(|m| matches!(m, AppBridgeMessage::Escape)));
    let ended = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::EditEnd { request_id, cancelled, changes, .. } if request_id == "esc-1" => {
            Some((cancelled, changes))
        }
        _ => None,
    });
    assert_eq!(ended, Some((true, vec![])));
    assert_eq!(page.eval_json("document.querySelector('#title').textContent"), json!("Pricing"));
}

/// ts: deleting every character reports not plain with text ''
#[test]
fn deleting_all_text_reports_not_plain_empty_text() {
    let page = make_page(WORDS);
    begin_edit(&page, "#title", "del-1");
    page.eval_void("document.querySelector('#title').replaceChildren();");
    page.post_from_parent(json!({ "type": "aiden-app:edit-finish", "cancel": false }));
    let ended = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::EditEnd { request_id, plain, text, .. } if request_id == "del-1" => Some((plain, text)),
        _ => None,
    });
    assert_eq!(ended, Some((false, Some(String::new()))));
}

/// ts: pasting rich text inserts plain text
#[test]
fn pasting_rich_text_inserts_plain_text_via_exec_command() {
    let page = make_page(WORDS);
    page.eval_void(
        r##"
        globalThis.inserted = null;
        document._execCommand = (cmd, _ui, text) => {
          if (cmd === "insertText") {
            globalThis.inserted = text;
            document.querySelector("#title").firstChild.data = text;
            return true;
          }
          return false;
        };
        "##,
    );
    begin_edit(&page, "#title", "paste-1");
    page.eval_void(
        r##"
        const ev = new Event("paste", { bubbles: true, cancelable: true });
        ev.clipboardData = { getData: (t) => (t === "text/plain" ? "Line 1\n  Line 2" : "<b>Line 1</b>") };
        document.querySelector("#title").dispatchEvent(ev);
        "##,
    );
    assert_eq!(page.eval_json("inserted"), json!("Line 1 Line 2"));
    page.post_from_parent(json!({ "type": "aiden-app:edit-finish", "cancel": false }));
    let changes = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::EditEnd { request_id, changes, .. } if request_id == "paste-1" => Some(changes),
        _ => None,
    });
    assert_eq!(
        changes,
        Some(vec![DesignTextChange { before: "Pricing".to_owned(), after: "Line 1 Line 2".to_owned() }])
    );
}

/// ts: paste falls back to a Range insert when execCommand is unavailable
#[test]
fn paste_falls_back_to_plain_text_node_when_exec_command_absent() {
    let page = make_page(WORDS);
    begin_edit(&page, "#title", "paste-2");
    page.eval_void(
        r##"
        const ev = new Event("paste", { bubbles: true, cancelable: true });
        ev.clipboardData = { getData: () => " extra" };
        document.querySelector("#title").dispatchEvent(ev);
        "##,
    );
    page.post_from_parent(json!({ "type": "aiden-app:edit-finish", "cancel": false }));
    let changes = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::EditEnd { request_id, changes, .. } if request_id == "paste-2" => Some(changes),
        _ => None,
    });
    assert_eq!(
        changes,
        Some(vec![DesignTextChange { before: "Pricing".to_owned(), after: "Pricing extra".to_owned() }])
    );
}

/// ts: edit-finish from the canvas commits
#[test]
fn edit_finish_from_canvas_commits() {
    let page = make_page(WORDS);
    begin_edit(&page, "#title", "fin-1");
    page.eval_void("document.querySelector('#title').firstChild.data = 'Committed';");
    page.post_from_parent(json!({ "type": "aiden-app:edit-finish", "cancel": false }));
    let ended = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::EditEnd { request_id, cancelled, changes, .. } if request_id == "fin-1" => {
            Some((cancelled, changes))
        }
        _ => None,
    });
    assert_eq!(
        ended,
        Some((false, vec![DesignTextChange { before: "Pricing".to_owned(), after: "Committed".to_owned() }]))
    );
}

/// ts: inspected reports editable for a heading and not for an input or an element with 21 text nodes
#[test]
fn inspected_editable_flag_rules() {
    let page = make_page(WORDS);
    page.eval_void(
        r#"
        const many = document.createElement("div");
        many.id = "many";
        for (let i = 0; i < 21; i++) {
          const s = document.createElement("span");
          s.textContent = "t" + i;
          many.appendChild(s);
        }
        many.appendChild(document.createTextNode("own"));
        document.body.appendChild(many);
        "#,
    );
    page.point_at(Some("#title"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "e-ok", "x": 1, "y": 1 }));
    assert_eq!(inspected_of(&page, "e-ok").unwrap().unwrap().editable, Some(true));

    page.point_at(Some("#field"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "e-input", "x": 1, "y": 1 }));
    assert_ne!(inspected_of(&page, "e-input").unwrap().unwrap().editable, Some(true));

    page.point_at(Some("#many"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "e-many", "x": 1, "y": 1 }));
    assert_ne!(inspected_of(&page, "e-many").unwrap().unwrap().editable, Some(true));
}

/// ts: inspecting an img inside a p reports not editable, and inspecting a span reports the span, not its paragraph
#[test]
fn inspecting_img_not_editable_and_span_edits_span() {
    let page = make_page(WORDS);
    page.point_at(Some("#pic img"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "img", "x": 1, "y": 1 }));
    assert_ne!(inspected_of(&page, "img").unwrap().unwrap().editable, Some(true));

    page.point_at(Some("#badge"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "sp", "x": 1, "y": 1 }));
    let sp = inspected_of(&page, "sp").unwrap().unwrap();
    assert_eq!(sp.selector, "#badge");
    assert_eq!(sp.editable, Some(true));
}

/// ts: an error thrown from a module with an inline map posts at with the mapped source line
#[test]
fn error_from_module_with_inline_map_posts_mapped_line() {
    let page = make_page(PRICING);
    let module_text = serde_json::to_string(&inline_map_module(&["src/Widget.tsx"], "AAAA;AAIA")).unwrap();
    page.eval_void(&format!(
        r#"
        window.__fetchHandler = () => Promise.resolve({{ text: () => Promise.resolve({module_text}) }});
        window.dispatchEvent(new ErrorEvent("error", {{
          message: "fail",
          error: {{ stack: "Error: fail\n    at Widget ({ORIGIN}/src/Widget.tsx:2:1)" }}
        }}));
        "#
    ));
    let at = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Error { at, .. } => at,
        _ => None,
    });
    assert_eq!(at, Some(AppBridgeSourceAt { path: "src/Widget.tsx".to_owned(), line: Some(5) }));
}

/// ts: an error whose module has no map posts at with the path and no line
#[test]
fn error_whose_module_has_no_map_posts_path_without_line() {
    let page = make_page(PRICING);
    page.eval_void(&format!(
        r#"
        window.__fetchHandler = () => Promise.resolve({{ text: () => Promise.resolve("export {{}}") }});
        window.dispatchEvent(new ErrorEvent("error", {{
          message: "no map",
          error: {{ stack: "Error\n    at C ({ORIGIN}/src/Plain.tsx:3:1)" }}
        }}));
        "#
    ));
    let at = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Error { at, .. } => at,
        _ => None,
    });
    assert_eq!(at, Some(AppBridgeSourceAt { path: "src/Plain.tsx".to_owned(), line: None }));
}

/// ts: a module fetch that never answers posts the error within 1 s, with the path and no line
#[test]
fn hanging_error_module_fetch_posts_within_1s_with_path_only() {
    let page = make_page(PRICING);
    page.eval_void(&format!(
        r#"
        window.__fetchHandler = () => new Promise(() => {{}});
        window.dispatchEvent(new ErrorEvent("error", {{
          message: "hanging",
          error: {{ stack: "Error\n    at C ({ORIGIN}/src/Hang.tsx:3:1)" }}
        }}));
        "#
    ));
    assert!(!page.sent_messages().iter().any(|m| matches!(m, AppBridgeMessage::Error { .. })));
    page.advance_timers(1000);
    let at = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Error { at, .. } => at,
        _ => None,
    });
    assert_eq!(at, Some(AppBridgeSourceAt { path: "src/Hang.tsx".to_owned(), line: None }));
}

/// ts: a stack whose top frames are /@vite/client, /@react-refresh and another origin maps the app frame below them
#[test]
fn error_stack_skips_vite_client_refresh_and_other_origin() {
    let page = make_page(PRICING);
    page.eval_void(&format!(
        r#"
        window.__fetchHandler = () => Promise.resolve({{ text: () => Promise.resolve("export {{}}") }});
        window.dispatchEvent(new ErrorEvent("error", {{
          message: "nested",
          error: {{
            stack: "Error: nested\n    at a ({ORIGIN}/@vite/client:1:1)\n    at b ({ORIGIN}/@react-refresh:1:1)\n    at c (https://cdn.example/x.js:1:1)\n    at App ({ORIGIN}/src/Real.tsx:5:1)"
          }}
        }}));
        "#
    ));
    let at = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Error { at, .. } => at,
        _ => None,
    });
    assert_eq!(at, Some(AppBridgeSourceAt { path: "src/Real.tsx".to_owned(), line: None }));
}

/// ts: an error whose module fetch is slow posts before a later error with no stack
#[test]
fn slow_error_fetch_posts_before_later_stackless_error() {
    let page = make_page(PRICING);
    page.eval_void(&format!(
        r#"
        globalThis.releaseFirst = null;
        window.__fetchHandler = () => new Promise((res) => {{
          globalThis.releaseFirst = () => res({{ text: () => Promise.resolve("export {{}}") }});
        }});
        window.dispatchEvent(new ErrorEvent("error", {{
          message: "first",
          error: {{ stack: "Error\n    at First ({ORIGIN}/src/First.tsx:1:1)" }}
        }}));
        window.dispatchEvent(new ErrorEvent("error", {{ message: "second" }}));
        "#
    ));
    // Neither posted while first is in flight
    assert!(!page.sent_messages().iter().any(|m| matches!(m, AppBridgeMessage::Error { .. })));
    page.eval_void("releaseFirst();");
    let msgs: Vec<String> = page
        .sent_messages()
        .into_iter()
        .filter_map(|m| match m {
            AppBridgeMessage::Error { message, .. } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(msgs, vec!["first", "second"]);
}

/// ts: 5a: tokens-read answers the page's root variables with its request id; nothing is sent without one
#[test]
fn tokens_read_request_only_and_answers_root_vars() {
    let page = make_page(&styled(":root { font-size: 18px; --brand: #123456; }"));
    assert!(!page.sent_messages().iter().any(|m| matches!(m, AppBridgeMessage::Tokens { .. })));

    page.post_from_parent(json!({ "type": "aiden-app:tokens-read", "requestId": "tok-1" }));
    let reply = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Tokens(r) => Some((r.request_id, r.root_font_size, r.vars)),
        _ => None,
    });
    let (req_id, rfs, vars) = reply.expect("tokens reply");
    assert_eq!(req_id, "tok-1");
    assert_eq!(rfs, 18.0);
    assert!(vars.iter().any(|v| v.name == "--brand" && v.value == "#123456"));
}

/// ts: 5a: scan answers the laid-out page's groups with its request id, and nothing is sent without one
#[test]
fn scan_request_only_and_answers_laid_out_groups() {
    let page = laid_out(make_page(CARDS));
    assert!(!page.sent_messages().iter().any(|m| matches!(m, AppBridgeMessage::Scanned { .. })));

    page.post_from_parent(json!({ "type": "aiden-app:scan", "requestId": "scan-1" }));
    let reply = page.sent_messages().into_iter().find_map(|m| match m {
        AppBridgeMessage::Scanned(r) => Some((r.request_id, r.groups, r.elements)),
        _ => None,
    });
    let (req_id, groups, elements) = reply.expect("scanned reply");
    assert_eq!(req_id, "scan-1");
    assert!(elements > 0);
    assert!(
        groups
            .iter()
            .any(|g| g.property == aiden_design_core::design_tokens::ScanProperty::Padding && g.value == "16px")
    );
}

/// ts: 5a: describe reports ownText for a span with text and not for a div that only wraps one
#[test]
fn describe_reports_own_text_accurately() {
    let html = r#"<!doctype html><html><body><div id="wrap"><span id="inner">Hi</span></div></body></html>"#;
    let page = make_page(html);
    page.point_at(Some("#wrap"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "w", "x": 1, "y": 1 }));
    assert!(!inspected_of(&page, "w").unwrap().unwrap().own_text);

    page.point_at(Some("#inner"));
    page.post_from_parent(json!({ "type": "aiden-app:inspect-at", "requestId": "i", "x": 1, "y": 1 }));
    assert!(inspected_of(&page, "i").unwrap().unwrap().own_text);
}
