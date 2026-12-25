//! port-of: tests/e2e/browser-grab.spec.ts
//!
//! Element Grab end to end in the real app: the bundled CEF engine (injected explicitly, never
//! discovered) loads loopback pages this test serves; Electron's `guest.sendInputEvent` /
//! `executeJavaScript[InIsolatedWorld](1039)` are the engine's own input and `evaluate {world}`
//! calls on the same tab. `command(page, …)` is the panel's `on_browser_command`, and
//! `state(page)` is `BrowserService::get_state` for the E2E workspace.

#![cfg(target_os = "macos")]

use aiden_browser::grab_runtime::{BROWSER_GRAB_WORLD, grab_eval};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Node, Options};
use aiden_feature_browser::BrowserHost as _;
use aiden_feature_browser::host::BrowserPanelCommand;
use serde_json::{Value, json};

const FIXTURE_HTML: &str = r##"<!doctype html>
<html>
  <head>
    <meta charset="utf-8" />
    <title>React Grab fixture</title>
    <style>
      body { font: 16px system-ui, sans-serif; margin: 0; padding: 24px; background: #ffffff; color: #111827; }
      .hero { padding: 20px; border-radius: 12px; background: #eef2ff; margin-bottom: 16px; }
      .hero-cta { padding: 10px 18px; border-radius: 8px; border: 0; background: #2563eb; color: #ffffff; font-weight: 600; }
      .plain-card { padding: 16px; border-radius: 10px; background: #f3f4f6; margin-bottom: 16px; }
      .secret-form { padding: 16px; border-radius: 10px; background: #fef3c7; }
      .secret-form input { display: block; margin-top: 6px; padding: 8px; width: 220px; }
    </style>
  </head>
  <body>
    <main id="app-root">
      <section class="hero" id="hero-section">
        <h1 id="hero-title">Ship faster with Aiden</h1>
        <button id="hero-cta" class="hero-cta" type="button">Get started</button>
      </section>
      <article id="plain-card" class="plain-card">
        <h2>Plain HTML card</h2>
        <p>Static copy without React fibers.</p>
      </article>
      <form id="secret-form" class="secret-form">
        <label for="secret-password">Account password</label>
        <input id="secret-password" type="password" value="hunter2-secret-pass" />
      </form>
      <a id="next-link" href="/next">Next page</a>
    </main>
    <script>
      globalThis.clickSideEffects = 0;
      const cta = document.getElementById("hero-cta");
      cta.addEventListener("pointerdown", () => { globalThis.clickSideEffects += 1; });
      cta.addEventListener("mousedown", () => { globalThis.clickSideEffects += 1; });
      cta.addEventListener("click", () => { globalThis.clickSideEffects += 1; });

      // Hostile Escape listener that tries to swallow Escape when grab is active.
      window.addEventListener("keydown", (event) => {
        if (globalThis.hijackEscape && event.key === "Escape") {
          event.preventDefault();
          event.stopImmediatePropagation();
        }
      }, true);

      // Attach a realistic React 18 fiber tree onto #hero-section and #hero-cta.
      function LandingPage() {}
      function LandingHeroClient() {}
      const pageFiber = {
        tag: 0,
        type: LandingPage,
        memoizedProps: { theme: "light" },
        _debugSource: { fileName: "/src/pages/LandingPage.tsx", lineNumber: 12, columnNumber: 3 },
        return: null,
      };
      const heroFiber = {
        tag: 0,
        type: LandingHeroClient,
        memoizedProps: { variant: "primary", ctaLabel: "Get started", apiToken: "sk-secret-value-12345678901234567890" },
        _debugSource: { fileName: "/src/components/LandingHeroClient.tsx", lineNumber: 42, columnNumber: 7 },
        _debugOwner: pageFiber,
        return: pageFiber,
      };
      const sectionHostFiber = {
        tag: 5,
        type: "section",
        stateNode: document.getElementById("hero-section"),
        _debugOwner: heroFiber,
        return: heroFiber,
      };
      const ctaHostFiber = {
        tag: 5,
        type: "button",
        stateNode: cta,
        _debugOwner: heroFiber,
        return: sectionHostFiber,
      };
      document.getElementById("hero-section")["__reactFiber$e2e"] = sectionHostFiber;
      cta["__reactFiber$e2e"] = ctaHostFiber;
    </script>
  </body>
</html>"##;

const FRAME_CLICK_COUNTER: &str = r#"<script>
  globalThis.frameClicks = 0;
  for (const name of ["pointerover", "pointerenter", "pointermove", "pointerdown", "mousedown", "mouseup", "click"]) {
    document.addEventListener(name, () => { globalThis.frameClicks += 1; }, true);
  }
</script>"#;

fn frame_srcdoc(button_id: &str) -> String {
    format!(
        r#"<!doctype html><html><body style="margin:0;padding:16px"><button id="{button_id}" style="width:160px;height:40px">Inside</button>{FRAME_CLICK_COUNTER}</body></html>"#
    )
}

/// `FRAMES_FIXTURE_HTML`, with `CROSS_ORIGIN_SRC` filled in.
fn frames_fixture_html(cross_origin_src: &str) -> String {
    format!(
        r#"<!doctype html>
<html>
  <head><meta charset="utf-8" /><title>Grab frames fixture</title></head>
  <body style="margin:0;padding:24px">
    <iframe id="same-frame" style="display:block;width:320px;height:120px;border:0" srcdoc='{same}'></iframe>
    <iframe id="cross-frame" style="display:block;width:320px;height:80px;border:0;margin-top:16px" src="{cross_origin_src}"></iframe>
    <div id="shadow-host" style="display:block;width:320px;padding:12px;margin-top:16px;background:#eef2ff"></div>
    <div id="late-host" style="display:block;width:320px;padding:0;margin-top:16px;background:#ecfdf5"></div>
    <div id="stationary-host" style="display:block;width:320px;height:80px;padding:0;margin-top:16px;background:#fef3c7"></div>
    <script>document.getElementById("shadow-host").attachShadow({{ mode: "open" }});</script>
  </body>
</html>"#,
        same = frame_srcdoc("frame-cta").replace('\'', "&#39;"),
    )
}

/// `ADD_SHADOW_FRAMES_SCRIPT`.
fn add_shadow_frames_script() -> String {
    format!(
        r#"(() => {{
  const frame = (id, buttonId) => {{
    const element = document.createElement("iframe");
    element.id = id;
    element.style.cssText = "display:block;width:320px;height:80px;border:0";
    element.srcdoc = {srcdoc}.replace("BUTTON_ID", buttonId);
    return element;
  }};
  document.getElementById("shadow-host").shadowRoot.append(frame("shadow-frame", "shadow-cta"));
  const late = document.getElementById("late-host").attachShadow({{ mode: "open" }});
  late.append(frame("late-frame", "late-cta"));
  return true;
}})()"#,
        srcdoc = serde_json::to_string(&frame_srcdoc("BUTTON_ID")).expect("srcdoc")
    )
}

/// `ADD_STATIONARY_FRAME_SCRIPT`.
fn add_stationary_frame_script() -> String {
    format!(
        r#"(() => {{
  const element = document.createElement("iframe");
  element.id = "stationary-frame";
  element.style.cssText = "display:block;width:320px;height:80px;border:0";
  element.srcdoc = {srcdoc};
  const root = document.getElementById("stationary-host").attachShadow({{ mode: "open" }});
  root.append(element);
  return true;
}})()"#,
        srcdoc = serde_json::to_string(&frame_srcdoc("stationary-cta")).expect("srcdoc")
    )
}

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

/// `startFixtureServer()`: `http://127.0.0.1:<port>`.
fn start_fixture_server() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            // Node's http server is concurrent: a socket the browser opened ahead of time
            // (a preconnect) must not hold up the requests behind it.
            std::thread::spawn(move || serve_fixture(stream, port));
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn serve_fixture(mut stream: std::net::TcpStream, port: u16) {
    use std::io::{Read, Write};
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).unwrap_or(0);
    let head = String::from_utf8_lossy(&buf[..n]);
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let body = match path.as_str() {
        "/next" => {
            "<!doctype html><html><head><title>Next page</title></head><body><h1>Next</h1></body></html>".to_owned()
        }
        "/frames" => frames_fixture_html(&format!("http://localhost:{port}/cross-frame")),
        "/cross-frame" => format!(
            r#"<!doctype html><html><body style="margin:0"><button id="cross-cta" style="width:100%;height:60px">Cross</button>{FRAME_CLICK_COUNTER}</body></html>"#
        ),
        _ => FIXTURE_HTML.to_owned(),
    };
    drop(stream.write_all(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    ));
}

/// `command(page, input)`.
fn command(app: &mut AppHarness, input: BrowserPanelCommand) {
    app.h.update(move |s, tx| s.on_browser_command(input, tx));
    app.pump();
}

/// `state(page).tabs.find(tab => tab.id === tabId)`.
fn tab(app: &AppHarness, tab_id: &str) -> Option<aiden_browser::types::BrowserTab> {
    let ws = app.h.state().active_browser_workspace_id();
    app.h.state().services.browser.get_state(&ws).tabs.into_iter().find(|t| t.id == tab_id)
}

fn grabbing(app: &AppHarness, tab_id: &str) -> bool {
    tab(app, tab_id).and_then(|t| t.grabbing) == Some(true)
}

/// `guest.executeJavaScript(code)`.
fn guest_eval(app: &AppHarness, tab_id: &str, code: &str) -> Value {
    grab_eval(app.h.state().services.browser.engine().as_ref(), tab_id, code, None).unwrap_or(Value::Null)
}

/// `guest.executeJavaScriptInIsolatedWorld(1039, [{ code }])`.
fn isolated_eval(app: &AppHarness, tab_id: &str, code: &str) -> Value {
    grab_eval(app.h.state().services.browser.engine().as_ref(), tab_id, code, Some(BROWSER_GRAB_WORLD))
        .unwrap_or(Value::Null)
}

/// The centre of the element `script` returns, after `scrollIntoView` (as the TS point scripts).
fn point_of(app: &AppHarness, tab_id: &str, element_id: &str) -> (f32, f32) {
    let point = guest_eval(
        app,
        tab_id,
        &format!(
            "(() => {{ const el = document.getElementById('{element_id}'); el.scrollIntoView({{ block: 'center', inline: 'center' }}); const r = el.getBoundingClientRect(); return {{ x: Math.round(r.x + r.width / 2), y: Math.round(r.y + r.height / 2) }}; }})()"
        ),
    );
    (point["x"].as_f64().expect("x") as f32, point["y"].as_f64().expect("y") as f32)
}

/// `MOD_SHIFT` in the engine's input protocol.
const SHIFT: u32 = 1;

fn mouse(app: &AppHarness, tab_id: &str, kind: &str, (x, y): (f32, f32), modifiers: u32) {
    let clicks = if kind == "move" { 0 } else { 1 };
    app.h
        .state()
        .services
        .browser
        .engine()
        .send_mouse(tab_id, kind, x, y, "primary", modifiers, clicks)
        .expect("mouse input reaches the page");
}

/// `guest.sendInputEvent({ type: "mouseMove" })`, a 40ms settle, then a left click.
fn move_and_click(app: &mut AppHarness, tab_id: &str, point: (f32, f32), modifiers: u32) {
    mouse(app, tab_id, "move", point, 0);
    app.advance_clock(40);
    mouse(app, tab_id, "down", point, modifiers);
    mouse(app, tab_id, "up", point, modifiers);
    app.pump();
}

fn key(app: &AppHarness, tab_id: &str, name: &str, modifiers: u32) {
    let engine = app.h.state().services.browser.engine();
    engine.send_key(tab_id, "down", name, None, modifiers).expect("key down");
    engine.send_key(tab_id, "up", name, None, modifiers).expect("key up");
}

/// `openBrowserFixture(page, url)`: the Environment's Browser, then a tab on `url`.
fn open_browser_fixture(app: &mut AppHarness, url: &str, title: &str) -> String {
    app.click_role("button", "Show Environment");
    let surface = app.role("complementary", "Environment work surface").expect("Environment work surface");
    let browser = app
        .within(&surface.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Browser"))
        .expect("Browser launcher");
    app.h.click_node(&browser);
    app.pump();
    command(app, BrowserPanelCommand::Create { url: Some(url.to_owned()), profile_id: None });
    let tab_id = app.h.state().visible_browser_state().active_tab_id.expect("the opened tab");
    app.wait_until("the fixture's title", |a| tab(a, &tab_id).is_some_and(|t| t.title == title));
    app.wait_until("the tab is visible", |a| tab(a, &tab_id).and_then(|t| t.visible) == Some(true));
    tab_id
}

/// `page.locator("[data-grabbed-element-trigger]")`: the composer's chip triggers, in order.
fn chip_triggers(app: &AppHarness) -> Vec<Node> {
    let Some(list) = app.role("list", "Selected browser elements") else { return Vec::new() };
    app.within(&list.info.path, "button")
        .into_iter()
        .filter(|n| n.name().is_some_and(|name| name.starts_with("Inspect browser element ")))
        .collect()
}

/// Every text and label inside `node` (`toContainText`).
fn texts_in(app: &AppHarness, node: &Node) -> String {
    let prefix = format!("{}/", node.info.path);
    app.h
        .elements()
        .into_iter()
        .filter(|n| !n.inert && (n.path == node.info.path || n.path.starts_with(&prefix)))
        .filter_map(|n| n.text.or(n.label))
        .collect::<Vec<_>>()
        .join("\n")
}

/// An image with pixels inside `node` (`img` visible with `naturalWidth > 0`).
fn has_painted_image(app: &AppHarness, node: &Node) -> bool {
    let prefix = format!("{}/", node.info.path);
    app.h
        .elements()
        .into_iter()
        .any(|n| !n.inert && n.role == "image" && n.path.starts_with(&prefix) && n.rect[2] > 0.0 && n.rect[3] > 0.0)
}

fn launch_with_engine() -> AppHarness {
    launch_with(std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    ))
}

fn launch_with(engine: std::sync::Arc<aiden_browser::engine::SidecarBrowserEngine>) -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app
}

/// ts: grabbing a React element attaches an inspectable chip, masks secrets, and sends structured context + thumbnail to the model
#[test]
fn grabbing_a_react_element_attaches_an_inspectable_chip_masks_secrets_and_sends_structured_context_thumbnail_to_the_model()
 {
    let url = start_fixture_server();
    let mut app = launch_with_engine();
    let tab_id = open_browser_fixture(&mut app, &url, "React Grab fixture");

    assert!(app.button("Grab element").is_some(), "Grab element is visible");
    assert!(!app.has_state("button", "Grab element", "checked"), "aria-pressed false");
    assert!(app.starting_with("button", "Annotate").is_some(), "Annotate is visible");

    app.click_button("Grab element");
    app.wait_until("Stop grabbing is pressed", |a| a.has_state("button", "Stop grabbing", "checked"));
    assert!(app.has_text_containing("Click an element to grab for chat"));
    app.wait_until("the runtime lives only in Grab's isolated world", |a| {
        isolated_eval(
            a,
            &tab_id,
            "typeof globalThis.__aidenGrabStart === 'function' && Boolean(document.querySelector('[data-aiden-grab-host=\"true\"]'))",
        ) == json!(true)
            && guest_eval(a, &tab_id, "typeof globalThis.__aidenGrabStart") == json!("undefined")
    });

    // Move over #hero-cta, step up with ArrowUp and back down with ArrowDown, then click.
    let point = point_of(&app, &tab_id, "hero-cta");
    mouse(&app, &tab_id, "move", point, 0);
    app.advance_clock(60);
    key(&app, &tab_id, "ArrowUp", 0);
    app.advance_clock(40);
    key(&app, &tab_id, "ArrowDown", 0);
    app.advance_clock(40);
    mouse(&app, &tab_id, "down", point, 0);
    mouse(&app, &tab_id, "up", point, 0);

    // Grab completes cleanly with zero page click side effects.
    app.wait_until("grabbing ends", |a| !grabbing(a, &tab_id));
    assert_eq!(guest_eval(&app, &tab_id, "globalThis.clickSideEffects"), json!(0));

    // Close the floating Environment panel so the composer & inspection popover are unobstructed.
    app.click_role("button", "Close environment panel");
    app.wait_until("the surface hides", |a| a.role("complementary", "Environment work surface").is_none());

    // Composer shows the React component chip and hides the raw grab-thumb_* attachment card.
    app.wait_until("the chip appears", |a| !chip_triggers(a).is_empty());
    let chip_trigger = chip_triggers(&app).remove(0);
    assert!(texts_in(&app, &chip_trigger).contains("<LandingHeroClient />"), "{}", texts_in(&app, &chip_trigger));
    assert!(app.button("Remove LandingHeroClient.png").is_none());

    // Click to pin the inspection popover and inspect thumbnail, hierarchy, and details.
    app.h.click_node(&chip_trigger);
    app.pump();
    let popover = |a: &AppHarness| a.role("dialog", "Included with your message");
    app.wait_until("the popover opens", |a| popover(a).is_some());
    let open = popover(&app).expect("popover");
    // `await expect(thumb).toBeVisible()`: the bitmap decodes off the UI thread.
    app.wait_until("the popover shows the thumbnail", |a| has_painted_image(a, &open));
    let text = texts_in(&app, &open);
    assert!(text.contains("<LandingHeroClient />"), "{text}");
    assert!(text.contains("LandingHeroClient in LandingPage"), "{text}");

    let details_toggle = app
        .within(&open.info.path, "button")
        .into_iter()
        .find(|n| n.info.key.as_deref().is_some_and(|k| k.ends_with("-details-toggle")))
        .expect("details toggle");
    app.h.click_node(&details_toggle);
    app.pump();
    let expanded = app
        .within(&popover(&app).expect("popover").info.path, "button")
        .into_iter()
        .find(|n| n.info.key.as_deref().is_some_and(|k| k.ends_with("-details-toggle")))
        .expect("details toggle");
    let toggle_name = expanded.name().expect("toggle name").to_owned();
    assert!(app.has_state("button", &toggle_name, "expanded"), "aria-expanded true");
    let text = texts_in(&app, &popover(&app).expect("popover"));
    assert!(text.contains("src/components/LandingHeroClient.tsx:42:7"), "{text}");
    assert!(text.contains("React"), "{text}");
    assert!(text.contains("#hero-cta"), "{text}");
    assert!(text.contains("[redacted]"), "{text}");
    assert!(!text.contains("sk-secret-value-12345678901234567890"), "{text}");

    // Escape closes the popover and returns focus to the chip trigger.
    app.press("Escape");
    app.wait_until("the popover closes", |a| popover(a).is_none());
    assert_eq!(app.h.focused(), chip_trigger.info.key.clone(), "focus returns to the chip trigger");

    // Send the message and verify mock LM Studio received structured element context + cropped thumbnail.
    let prompt = "Tighten the CTA padding";
    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.type_text(prompt);
    app.click_button("Send message");
    app.wait_until("the reply", |a| a.has_text(E2E_ASSISTANT_RESPONSE));

    let completion = app
        .provider
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.url == "/v1/chat/completions")
        .expect("a completion request");
    let body: Value = serde_json::from_str(&aiden_json::to_string(&completion.body)).expect("json body");
    let last_user = body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .expect("user message");
    let parts = last_user["content"].as_array().expect("content parts");
    let text_part =
        parts.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n");
    assert!(text_part.contains("<attached-browser-elements>"), "{text_part}");
    assert!(text_part.contains("<LandingHeroClient />"), "{text_part}");
    assert!(text_part.contains("src/components/LandingHeroClient.tsx:42:7"), "{text_part}");
    assert!(text_part.contains("- Thumbnail: attached cropped screenshot"), "{text_part}");
    assert!(text_part.contains(prompt), "{text_part}");
    assert!(!text_part.contains("sk-secret-value-12345678901234567890"), "{text_part}");
    assert!(
        parts.iter().any(|p| p["type"] == "image_url"
            && p["image_url"]["url"].as_str().is_some_and(|u| u.starts_with("data:image/"))),
        "a cropped thumbnail image part"
    );

    // Sent user message renders the read-only chip with popover and no Remove button.
    let transcript_trigger = |a: &AppHarness| a.button("Inspect browser element <LandingHeroClient />");
    app.wait_until("the transcript chip", |a| transcript_trigger(a).is_some());
    assert!(
        !app.h.elements().iter().any(|e| !e.inert
            && e.key
                .as_deref()
                .is_some_and(|k| k.rsplit('/').next().is_some_and(|l| l.starts_with("grabbed-element-remove-")))),
        "no Remove button"
    );
    let trigger = transcript_trigger(&app).expect("transcript chip");
    app.h.click_node(&trigger);
    app.pump();
    let transcript_popover = |a: &AppHarness| a.role("dialog", "Included with message");
    app.wait_until("the transcript popover opens", |a| transcript_popover(a).is_some());
    // `await expect(transcriptThumb).toBeVisible()`.
    app.wait_until("its thumbnail is shown", |a| transcript_popover(a).is_some_and(|d| has_painted_image(a, &d)));
    app.press("Escape");
    app.wait_until("the transcript popover closes", |a| transcript_popover(a).is_none());

    command(&mut app, BrowserPanelCommand::Close { tab_id });
}

fn surface_visible(app: &AppHarness) -> bool {
    app.role("complementary", "Environment work surface").is_some()
}

/// The toolbar's Grab element button in the Environment surface, clicked.
fn click_grab(app: &mut AppHarness, tab_id: &str) {
    app.click_button("Grab element");
    app.wait_until("grabbing starts", |a| grabbing(a, tab_id));
}

/// ts: shortcut, unstoppable Escape, Shift+Click multi-grab, DevTools-open capture, and navigation/tab cleanup work reliably
#[test]
fn shortcut_unstoppable_escape_shift_click_multi_grab_dev_tools_open_capture_and_navigation_tab_cleanup_work_reliably()
{
    let url = start_fixture_server();
    let mut app = launch_with(crate::browser_panel_grab::engine_that_hides_dev_tools());
    let tab_id = open_browser_fixture(&mut app, &url, "React Grab fixture");

    // 1. Activate grab via keyboard shortcut from the focused page (`guest.focus()`: the live
    // page, not the placeholder shown before its first frame).
    app.wait_until("the page paints", |a| a.h.state().browser_surface(&tab_id).is_some());
    app.h.focus(aiden_feature_browser::BROWSER_VIEWPORT_SLOT_KEY);
    app.press("Shift+Cmd+G");
    app.wait_until("the shortcut starts grabbing", |a| grabbing(a, &tab_id));

    // 2. Guest-focused Escape is unstoppable even when the page attempts to swallow Escape.
    assert_eq!(guest_eval(&app, &tab_id, "globalThis.hijackEscape = true"), json!(true));
    app.h.focus(aiden_feature_browser::BROWSER_VIEWPORT_SLOT_KEY);
    app.press("Escape");
    app.wait_until("Escape in the page ends grabbing", |a| !grabbing(a, &tab_id));
    assert!(surface_visible(&app));

    // 3. Host-focused Escape cancels grab without closing the Environment panel.
    click_grab(&mut app, &tab_id);
    app.h.focus("browser-grab-btn");
    assert!(app.button("Stop grabbing").is_some_and(|b| app.h.focused() == b.info.key), "Stop grabbing is focused");
    app.press("Escape");
    app.wait_until("Escape on the panel ends grabbing", |a| !grabbing(a, &tab_id));
    assert!(surface_visible(&app));

    // 4. Shift+Click keeps grab active for multi-grab, then plain click completes it.
    click_grab(&mut app, &tab_id);
    let cta = point_of(&app, &tab_id, "hero-cta");
    move_and_click(&mut app, &tab_id, cta, SHIFT);
    app.wait_until("one chip", |a| chip_triggers(a).len() == 1);
    assert!(grabbing(&app, &tab_id), "Shift+Click keeps grabbing");

    let card = point_of(&app, &tab_id, "plain-card");
    move_and_click(&mut app, &tab_id, card, 0);
    app.wait_until("two chips", |a| chip_triggers(a).len() == 2);
    app.wait_until("the plain click ends grabbing", |a| !grabbing(a, &tab_id));

    // 5. DevTools-open capture still grabs cleanly; with DevTools open it skips the thumbnail, since credential fields cannot be masked.
    command(&mut app, BrowserPanelCommand::DevTools { tab_id: tab_id.clone() });
    app.wait_until("DevTools opens", |a| {
        a.h.state().services.browser.engine().dev_tools_open(&tab_id).unwrap_or(false)
    });
    click_grab(&mut app, &tab_id);
    let form = point_of(&app, &tab_id, "secret-form");
    move_and_click(&mut app, &tab_id, form, 0);
    app.wait_until("three chips", |a| chip_triggers(a).len() == 3);
    app.wait_until("grabbing ends", |a| !grabbing(a, &tab_id));
    app.h.state().services.browser.engine().close_dev_tools(&tab_id).expect("close DevTools");

    // 6. Navigation stops grab automatically.
    click_grab(&mut app, &tab_id);
    command(&mut app, BrowserPanelCommand::Navigate { tab_id: tab_id.clone(), url: format!("{url}/next") });
    app.wait_until("navigation ends grabbing", |a| !grabbing(a, &tab_id));

    // 7. Tab switch stops grab automatically.
    click_grab(&mut app, &tab_id);
    command(&mut app, BrowserPanelCommand::Create { url: Some(url.clone()), profile_id: None });
    let second_tab_id = app.h.state().visible_browser_state().active_tab_id.expect("the second tab");
    assert_ne!(second_tab_id, tab_id);
    app.wait_until("a tab switch ends grabbing", |a| !grabbing(a, &tab_id));

    command(&mut app, BrowserPanelCommand::Close { tab_id: second_tab_id });
    command(&mut app, BrowserPanelCommand::Close { tab_id });
}

/// `cross.executeJavaScript(code)` in the frame at `frame_url` (`mainFrame.framesInSubtree`).
fn frame_eval(app: &AppHarness, tab_id: &str, frame_url: &str, code: &str) -> Option<Value> {
    let engine = app.h.state().services.browser.engine();
    let frames = engine.interact(tab_id, "frames", json!({})).ok()?;
    let index = frames["frames"].as_array()?.iter().find(|f| f["url"] == frame_url)?["index"].as_u64()?;
    engine.interact(tab_id, "evaluate", json!({ "expression": code, "frame": index })).ok().map(|r| r["value"].clone())
}

/// `SAME_ORIGIN_FRAMES` and `BUTTON_IDS`.
const SAME_ORIGIN_FRAMES: [(&str, &str, &str); 4] = [
    ("same", "document.getElementById('same-frame')", "frame-cta"),
    ("shadow", "document.getElementById('shadow-host').shadowRoot.getElementById('shadow-frame')", "shadow-cta"),
    ("late", "document.getElementById('late-host').shadowRoot.getElementById('late-frame')", "late-cta"),
    (
        "stationary",
        "document.getElementById('stationary-host').shadowRoot.getElementById('stationary-frame')",
        "stationary-cta",
    ),
];

fn same_origin_frame(name: &str) -> (&'static str, &'static str) {
    let (_, frame, button) = SAME_ORIGIN_FRAMES.iter().find(|f| f.0 == name).expect("a fixture frame");
    (frame, button)
}

/// `clickAt(selector, shift)`.
fn click_at(app: &mut AppHarness, tab_id: &str, selector: &str, shift: bool) {
    let script = if selector == "cross" {
        "(() => { const el = document.getElementById('cross-frame'); el.scrollIntoView({ block: 'center' }); const r = el.getBoundingClientRect(); return { x: Math.round(r.x + r.width / 2), y: Math.round(r.y + r.height / 2) }; })()".to_owned()
    } else {
        let (frame, button) = same_origin_frame(selector);
        format!(
            "(() => {{ const element = {frame}; element.scrollIntoView({{ block: 'center' }}); const frame = element.getBoundingClientRect(); const r = element.contentDocument.getElementById('{button}').getBoundingClientRect(); return {{ x: Math.round(frame.x + r.x + r.width / 2), y: Math.round(frame.y + r.y + r.height / 2) }}; }})()"
        )
    };
    let point = guest_eval(app, tab_id, &script);
    let point = (point["x"].as_f64().expect("x") as f32, point["y"].as_f64().expect("y") as f32);
    move_and_click(app, tab_id, point, if shift { SHIFT } else { 0 });
}

/// ts: grabbing inside same-origin and cross-origin frames captures the element and never reaches frame handlers
#[test]
fn grabbing_inside_same_origin_and_cross_origin_frames_captures_the_element_and_never_reaches_frame_handlers() {
    let url = start_fixture_server();
    let mut app = launch_with_engine();
    let tab_id = open_browser_fixture(&mut app, &format!("{url}/frames"), "Grab frames fixture");
    let port = url.rsplit(':').next().expect("port");
    let cross_url = format!("http://localhost:{port}/cross-frame");
    app.wait_until("the fixture's frames are ready", |a| {
        let cross = frame_eval(a, &tab_id, &cross_url, "typeof globalThis.frameClicks") == Some(json!("number"));
        let same = guest_eval(
            a,
            &tab_id,
            "document.getElementById('same-frame').contentDocument?.getElementById('frame-cta') ? true : false",
        ) == json!(true);
        cross && same
    });

    click_grab(&mut app, &tab_id);

    // The element inside the same-origin frame is captured, not the frame.
    click_at(&mut app, &tab_id, "same", true);
    app.wait_until("one chip", |a| chip_triggers(a).len() == 1);
    let first = texts_in(&app, &chip_triggers(&app)[0]);
    assert!(first.contains("button#frame-cta"), "{first}");

    // Frames added inside shadow trees after the grab started are shielded too:
    // one in a shadow root the grab already knew, one in a zero-padding root entered directly.
    assert_eq!(guest_eval(&app, &tab_id, &add_shadow_frames_script()), json!(true));
    let (shadow, _) = same_origin_frame("shadow");
    let (late, _) = same_origin_frame("late");
    let ready = format!(
        "[{shadow}, {late}].every((frame) => typeof frame?.contentWindow?.frameClicks === \"number\" && frame.contentDocument.querySelector(\"button\"))"
    );
    app.wait_until("the shadow frames load", |a| guest_eval(a, &tab_id, &ready) == json!(true));
    click_at(&mut app, &tab_id, "shadow", true);
    app.wait_until("two chips", |a| chip_triggers(a).len() == 2);
    let second = texts_in(&app, &chip_triggers(&app)[1]);
    assert!(second.contains("button#shadow-cta"), "{second}");
    // Direct pointer entry onto late-frame (zero host padding, no prior edge hover).
    click_at(&mut app, &tab_id, "late", true);
    app.wait_until("three chips", |a| chip_triggers(a).len() == 3);
    let third = texts_in(&app, &chip_triggers(&app)[2]);
    assert!(third.contains("button#late-cta"), "{third}");

    // Stationary pointer: park pointer over #stationary-host BEFORE its shadow root or
    // iframe exists, attach the shadow-root iframe right underneath it, then click with
    // zero intervening mouseMove events.
    let point = guest_eval(
        &app,
        &tab_id,
        "(() => { const host = document.getElementById('stationary-host'); host.scrollIntoView({ block: 'center' }); const r = host.getBoundingClientRect(); return { x: Math.round(r.x + 16 + 80), y: Math.round(r.y + 16 + 20) }; })()",
    );
    let stationary_point = (point["x"].as_f64().expect("x") as f32, point["y"].as_f64().expect("y") as f32);
    mouse(&app, &tab_id, "move", stationary_point, 0);
    app.advance_clock(40);
    app.pump();
    assert_eq!(guest_eval(&app, &tab_id, &add_stationary_frame_script()), json!(true));
    let (stationary, _) = same_origin_frame("stationary");
    let ready = format!(
        "(() => {{ const frame = {stationary}; return Boolean(typeof frame?.contentWindow?.frameClicks === \"number\" && frame.contentDocument.getElementById(\"stationary-cta\")); }})()"
    );
    app.wait_until("the stationary frame loads", |a| guest_eval(a, &tab_id, &ready) == json!(true));
    mouse(&app, &tab_id, "down", stationary_point, SHIFT);
    mouse(&app, &tab_id, "up", stationary_point, SHIFT);
    app.pump();
    app.wait_until("four chips", |a| chip_triggers(a).len() == 4);
    let fourth = texts_in(&app, &chip_triggers(&app)[3]);
    assert!(fourth.contains("button#stationary-cta"), "{fourth}");

    // A cross-origin frame is captured as the frame element itself.
    click_at(&mut app, &tab_id, "cross", false);
    app.wait_until("five chips", |a| chip_triggers(a).len() == 5);
    let fifth = texts_in(&app, &chip_triggers(&app)[4]);
    assert!(fifth.contains("iframe#cross-frame"), "{fifth}");
    app.wait_until("grabbing ends", |a| !grabbing(a, &tab_id));

    // No frame saw any pointerover/pointermove/pointerdown/mousedown/mouseup/click event,
    // and the frames are clickable again afterwards.
    let same_origin = format!("[{}]", SAME_ORIGIN_FRAMES.iter().map(|f| f.1).collect::<Vec<_>>().join(", "));
    let counts = json!({
        "same": guest_eval(&app, &tab_id, &format!("{same_origin}.map((frame) => frame.contentWindow.frameClicks)")),
        "cross": frame_eval(&app, &tab_id, &cross_url, "globalThis.frameClicks").unwrap_or(Value::Null),
        "restored": guest_eval(
            &app,
            &tab_id,
            &format!("[...document.querySelectorAll('iframe'), ...{same_origin}].every((frame) => frame.style.pointerEvents === '')"),
        ),
    });
    assert_eq!(counts, json!({ "same": [0, 0, 0, 0], "cross": 0, "restored": true }));

    command(&mut app, BrowserPanelCommand::Close { tab_id });
}
