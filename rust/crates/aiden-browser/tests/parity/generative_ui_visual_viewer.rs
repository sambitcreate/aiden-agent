//! port-of: tests/generative-ui/visual-viewer.spec.ts
//!
//! The phone visual viewer document, as iOS and Android load it: an HTML string with no base URL,
//! the network unreachable, and one native message channel (stubbed here as Android's
//! `AidenVisualBridge`). The TS spec loads it in Playwright's Chromium behind
//! `page.route('**/*')`; here it runs in the real CEF engine
//! ([`BrowserEngine::create_routed_page`]: the test's loopback page is the only request that
//! loads, every other one is aborted and recorded) with the same init script.

#![cfg(target_os = "macos")]

use std::collections::BTreeMap;

use aiden_browser::engine::BrowserEngine as _;
use aiden_browser::ui_state::{
    LoadedVisualViewerBundle, VisualViewerAppearance, VisualViewerSource, build_visual_viewer_document,
    load_visual_viewer_bundle_in, load_visual_viewer_libraries, visual_viewer_bundle_directory,
};
use aiden_genui_core::aiden_ui::compile::{CompileAumOptions, compile_aum};
use aiden_genui_core::aiden_ui::types::AIDEN_UI_CATALOG_VERSION;
use aiden_genui_core::aiden_ui::visual::parse_chat_ui_visual_v1;
use serde_json::{Value, json};

use crate::generative_ui_containment::{Page, Reply, Site, TAB};

/// `viewerBundle()`: the built viewer page (`build/renderer/visual-viewer`).
fn viewer_bundle() -> LoadedVisualViewerBundle {
    let directory = visual_viewer_bundle_directory();
    load_visual_viewer_bundle_in(&directory)
        .unwrap_or_else(|e| panic!("the built visual viewer is missing at {}: {e}", directory.display()))
}

/// The `page.addInitScript` of `openDocument`: only the top document gets the channel, as
/// `isMainFrame` checks do natively.
const BRIDGE_INIT_SCRIPT: &str = r#"(() => {
  if (window.top !== window) return;
  const sent = [];
  Object.defineProperty(window, "__viewerMessages", { value: sent });
  Object.defineProperty(window, "AidenVisualBridge", { value: { postMessage: (json) => sent.push(json) } });
})();"#;

/// `openDocument(page, document)`: the entry answers with `document`; every other request is
/// aborted and recorded (`requests`). Keep the returned site alive while the page runs.
fn open_document(page: &Page, document: String, viewport: (f32, f32)) -> Site {
    let site = Site::listen(move |_, _| Reply::html(document.clone()));
    let entry = format!("{}/", site.origin);
    page.engine
        .create_routed_page(TAB, &entry, viewport.0, viewport.1, Some(BRIDGE_INIT_SCRIPT))
        .expect("open the viewer document in the real engine");
    page.poll(
        "the viewer document to load",
        || page.eval_or_null("[location.href, document.readyState]"),
        |v| v[0].as_str() == Some(entry.as_str()) && v[1] == "complete",
    );
    site
}

/// `loaded.requests`.
fn requests(page: &Page) -> Vec<String> {
    page.engine.routed_requests(TAB).expect("routed requests")
}

/// `loaded.messages()`.
fn messages(page: &Page) -> Value {
    page.eval_or_null("(window.__viewerMessages ?? []).map((json) => JSON.parse(json))")
}

/// `expect.poll(loaded.messages).toContainEqual(expected)`.
fn expect_message(page: &Page, expected: Value) {
    page.poll(
        &format!("the viewer message {expected}"),
        || messages(page),
        |v| v.as_array().is_some_and(|all| all.contains(&expected)),
    );
}

/// `uiVisual(markup)`: compiled AUM, checked by `parseChatUiVisualV1`.
fn ui_visual(markup: &str) -> Value {
    let compiled = compile_aum(markup, CompileAumOptions::default());
    let tree = compiled.tree.expect("fixture markup did not compile");
    let mut visual = json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-1",
        "title": "Weekly active users",
        "catalogVersion": AIDEN_UI_CATALOG_VERSION,
        "tree": serde_json::to_value(&tree).expect("tree"),
    });
    if let Some(data) = compiled.data_json {
        visual["dataJson"] = Value::from(data);
    }
    if let Some(state) = compiled.state {
        visual["state"] = serde_json::to_value(state).expect("state");
    }
    visual["fallbackText"] = Value::from(compiled.fallback_text);
    let parsed = parse_chat_ui_visual_v1(&aiden_json::parse(&visual.to_string()).expect("visual json"))
        .expect("fixture visual is invalid");
    serde_json::to_value(&parsed).expect("visual")
}

fn appearance(scheme: &str, preset: &str) -> VisualViewerAppearance {
    VisualViewerAppearance { scheme: scheme.to_owned(), preset: preset.to_owned() }
}

fn ui_document(title: &str, visual: Value, scheme: &str, preset: &str, bundle: &LoadedVisualViewerBundle) -> String {
    build_visual_viewer_document(
        &VisualViewerSource::Ui { title, visual, attachments: Vec::new(), layout: None },
        &appearance(scheme, preset),
        &bundle.as_bundle(),
        &BTreeMap::new(),
    )
    .expect("viewer document")
}

fn html_document(
    title: &str,
    html: &str,
    scheme: &str,
    preset: &str,
    bundle: &LoadedVisualViewerBundle,
    libraries: &BTreeMap<String, String>,
) -> String {
    build_visual_viewer_document(
        &VisualViewerSource::Html { title, html, layout: None },
        &appearance(scheme, preset),
        &bundle.as_bundle(),
        libraries,
    )
    .expect("viewer document")
}

/// `page.getByRole("button", { name })`: visible buttons whose accessible name contains `name`
/// (Playwright's default, case-insensitive substring match).
fn buttons_named(name: &str) -> String {
    format!(
        "Array.from(document.querySelectorAll('button,[role=\"button\"]')).filter((e) => {{ \
           const label = (e.getAttribute('aria-label') ?? e.textContent ?? '').replace(/\\s+/g, ' ').trim().toLowerCase(); \
           const r = e.getBoundingClientRect(); \
           return label.includes({}) && !e.closest('[aria-hidden=\"true\"]') && r.width > 0 && r.height > 0 \
             && getComputedStyle(e).visibility !== 'hidden'; }})",
        serde_json::to_string(&name.to_lowercase()).expect("name")
    )
}

/// `getByRole("button", { name }).click()`: scrolled into view, then a real click at its centre.
fn click_button(page: &Page, name: &str) {
    let at = page.poll(
        &format!("the {name} button"),
        || {
            page.eval_or_null(&format!(
                "(() => {{ const [b] = {}; if (!b) return null; b.scrollIntoViewIfNeeded(); \
                 const r = b.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; }})()",
                buttons_named(name)
            ))
        },
        |v| v.is_array(),
    );
    page.click_at(at[0].as_f64().unwrap_or_default() as f32, at[1].as_f64().unwrap_or_default() as f32);
}

/// `expect(rect).toBeInViewport()` for a page-space `[left, top, right, bottom]`.
fn in_viewport(page: &Page, rect: &Value) -> bool {
    let size = page.eval("[innerWidth, innerHeight]");
    let f = |v: &Value| v.as_f64().unwrap_or(f64::NAN);
    let (left, top, right, bottom) = (f(&rect[0]), f(&rect[1]), f(&rect[2]), f(&rect[3]));
    right > 0.0 && bottom > 0.0 && left < f(&size[0]) && top < f(&size[1]) && right > left && bottom > top
}

/// `page.mouse.move(x, y)` then `page.mouse.wheel(0, delta_y)`.
fn wheel_at(page: &Page, x: f32, y: f32, delta_y: i32) {
    page.engine.send_mouse(TAB, "move", x, y, "primary", 0, 1).expect("move");
    // Chromium's wheel delta is positive upwards; Playwright's `deltaY` is positive downwards.
    page.engine.send_wheel(TAB, x, y, 0, -delta_y, 0).expect("wheel");
}

/// The page's scroller: `document.querySelector("main").parentElement.scrollTop`.
fn scrolled(page: &Page) -> Value {
    page.eval_or_null("document.querySelector('main').parentElement.scrollTop")
}

/// ts: a native visual draws its chart offline in the phone's dark theme and hands follow-ups to the host
#[test]
fn a_native_visual_draws_its_chart_offline_in_the_phones_dark_theme_and_hands_follow_ups_to_the_host() {
    let visual = ui_visual(
        r#"<Visual title="Weekly active users">
  <Chart kind="bar" data={$data.weeks} x="week" y="users" height={220} label="Users per week" />
  <Button variant="accent" action={sendPrompt("Break down W3")}>Drill into W3</Button>
  <Button action={openUrl("https://example.com/report")}>Open report</Button>
  <Data name="data">{"weeks": [{"week": "W1", "users": 1180}, {"week": "W2", "users": 1240}, {"week": "W3", "users": 1310}]}</Data>
</Visual>"#,
    );
    let title = visual["title"].as_str().expect("title").to_owned();
    let page = Page::unopened();
    let document = ui_document(&title, visual, "dark", "aiden", &viewer_bundle());
    let _site = open_document(&page, document, (1280.0, 720.0));

    page.poll(
        "one ready chart canvas",
        || page.eval_or_null("document.querySelectorAll(\"canvas[role='img'][data-chart-ready='true']\").length"),
        |v| *v == json!(1),
    );
    assert_eq!(page.eval("document.documentElement.classList.contains('dark')"), json!(true));
    expect_message(&page, json!({ "type": "ready" }));

    // The viewer draws no Send chip of its own: the phone confirms.
    click_button(&page, "Drill into W3");
    expect_message(&page, json!({ "type": "prompt", "text": "Break down W3" }));
    page.poll("no Send button", || page.eval_or_null(&format!("{}.length", buttons_named("Send"))), |v| *v == json!(0));
    // Links go to the phone, which asks before opening them.
    click_button(&page, "Open report");
    expect_message(&page, json!({ "type": "openUrl", "url": "https://example.com/report" }));
    assert_eq!(requests(&page), Vec::<String>::new());
}

/// ts: an HTML visual runs sandboxed with its inlined library, takes the phone's theme, and its prompts are admitted once
#[test]
fn an_html_visual_runs_sandboxed_with_its_inlined_library_takes_the_phones_theme_and_its_prompts_are_admitted_once() {
    let html = r#"<canvas id="c" width="300" height="150"></canvas>
<p id="scheme"></p>
<script>
  new Chart(document.getElementById("c"), { type: "bar", data: { labels: ["a", "b"], datasets: [{ data: [1, 2], backgroundColor: aiden.series()[0] }] } });
  const show = () => { document.getElementById("scheme").textContent = document.documentElement.dataset.colorScheme; };
  show();
  window.addEventListener("aiden:themechange", show);
  let parentReadable = "blocked";
  try { parentReadable = String(window.parent.document.title); } catch (error) {}
  document.body.dataset.parent = parentReadable;
  aiden.sendPrompt("Explain bar b");
  aiden.sendPrompt("Explain bar b again");
</script>"#;
    let libraries = load_visual_viewer_libraries().expect("host libraries");
    let page = Page::unopened();
    let document = html_document("Bars", html, "dark", "midnight", &viewer_bundle(), &libraries);
    let _site = open_document(&page, document, (1280.0, 720.0));

    page.poll(
        "one themed iframe",
        || page.eval_or_null("document.querySelectorAll(\"iframe[data-themed='true']\").length"),
        |v| *v == json!(1),
    );
    page.poll(
        "the guest's #scheme text",
        || page.eval_in_frame(1, "document.querySelector('#scheme')?.textContent ?? null").unwrap_or(Value::Null),
        |v| *v == json!("dark"),
    );
    page.poll(
        "the guest body's data-parent",
        || page.eval_in_frame(1, "document.body?.getAttribute('data-parent') ?? null").unwrap_or(Value::Null),
        |v| *v == json!("blocked"),
    );
    assert_eq!(page.guest("typeof window.Chart"), json!("function"));
    assert_eq!(page.guest("'AidenVisualBridge' in window"), json!(false));

    expect_message(&page, json!({ "type": "ready" }));
    let prompts: Vec<Value> =
        messages(&page).as_array().cloned().unwrap_or_default().into_iter().filter(|m| m["type"] == "prompt").collect();
    // The second request falls inside the 3 s cooldown.
    assert_eq!(prompts, vec![json!({ "type": "prompt", "text": "Explain bar b" })]);
    assert_eq!(requests(&page), Vec::<String>::new());
}

/// ts: tall visuals scroll on a phone-sized screen so below-the-fold actions stay reachable
#[test]
fn tall_visuals_scroll_on_a_phone_sized_screen_so_below_the_fold_actions_stay_reachable() {
    let viewport = (390.0, 600.0);
    let bundle = viewer_bundle();
    let page = Page::unopened();

    let visual = ui_visual(
        r#"<Visual title="Tall">
  <Chart kind="bar" data={$data.rows} x="k" y="v" height={900} label="Tall chart" />
  <Button action={sendPrompt("From the bottom")}>Bottom action</Button>
  <Data name="data">{"rows": [{"k": "a", "v": 1}, {"k": "b", "v": 2}]}</Data>
</Visual>"#,
    );
    let native = open_document(&page, ui_document("Tall", visual, "light", "aiden", &bundle), viewport);
    page.set_viewport_size(viewport.0, viewport.1);
    expect_message(&page, json!({ "type": "ready" }));
    wheel_at(&page, 195.0, 300.0, 2000);
    page.poll("the viewer to scroll", || scrolled(&page), |v| v.as_f64().is_some_and(|top| top > 0.0));
    page.poll(
        "Bottom action in the viewport",
        || {
            page.eval_or_null(&format!(
                "(() => {{ const [b] = {}; if (!b) return null; const r = b.getBoundingClientRect(); return [r.left, r.top, r.right, r.bottom]; }})()",
                buttons_named("Bottom action")
            ))
        },
        |rect| rect.is_array() && in_viewport(&page, rect),
    );
    click_button(&page, "Bottom action");
    expect_message(&page, json!({ "type": "prompt", "text": "From the bottom" }));
    drop(native);

    // `page.unrouteAll()`, then the next document behind its own route.
    let html = r#"<div style="height: 1600px"></div><button id="b" onclick="aiden.sendPrompt('Guest bottom')">Guest bottom</button>"#;
    let _guest =
        open_document(&page, html_document("Tall guest", html, "light", "aiden", &bundle, &BTreeMap::new()), viewport);
    expect_message(&page, json!({ "type": "ready" }));
    wheel_at(&page, 195.0, 300.0, 3000);
    page.poll("the viewer to scroll", || scrolled(&page), |v| v.as_f64().is_some_and(|top| top > 0.0));
    page.poll(
        "the guest's #b in the viewport",
        || {
            let Some(inner) = page.eval_in_frame(
                1,
                "(() => { const r = document.querySelector('#b')?.getBoundingClientRect(); return r ? [r.left, r.top, r.right, r.bottom] : null; })()",
            ) else {
                return Value::Null;
            };
            let frame = page.eval_or_null(
                "(() => { const f = document.querySelector('iframe'); const r = f.getBoundingClientRect(); return [r.left + f.clientLeft, r.top + f.clientTop]; })()",
            );
            if !inner.is_array() || !frame.is_array() {
                return Value::Null;
            }
            let f = |v: &Value| v.as_f64().unwrap_or_default();
            json!([
                f(&inner[0]) + f(&frame[0]),
                f(&inner[1]) + f(&frame[1]),
                f(&inner[2]) + f(&frame[0]),
                f(&inner[3]) + f(&frame[1])
            ])
        },
        |rect| rect.is_array() && in_viewport(&page, rect),
    );
    page.click_in_guest("iframe", "#b");
    expect_message(&page, json!({ "type": "prompt", "text": "Guest bottom" }));
}
