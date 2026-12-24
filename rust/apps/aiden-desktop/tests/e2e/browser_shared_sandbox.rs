//! port-of: tests/e2e/browser.spec.ts
//!
//! "browser user and automation share a sandboxed page, annotations and isolated profiles",
//! end to end through the desktop app on the bundled CEF engine (ephemeral profile) and a loopback
//! fixture server.
//!
//! - TS's `command(page, { action })` is the person's browser command. Page actions (evaluate,
//!   type, click, locator clicks) run through `BrowserService::run_user_page_action` (the person's
//!   queue, TS `runPageAction` with `source: "user"`); tab commands (create, navigate, back,
//!   select, close, viewport, appearance, zoom, float) are the Browser panel's own
//!   `BrowserPanelCommand`s; `snapshot` is `BrowserService::snapshot_tab`; `annotation_preview` /
//!   `annotation_reset` are the editor's preview expressions in the service's isolated world.
//! - TS's `guest.focus()` + `sendInputEvent` is the page's own input: the windowless engine gets
//!   every key and pointer event from the app, so ⌘. is a key press with the page surface focused,
//!   and the pick is a press and release at the element (`BrowserService::send_mouse`).
//! - TS's `BrowserWindow.setSize` is the harness window size; `data-surface-mode` has no Rune
//!   attribute, so each size checks the editor and its Add to chat stay on screen and usable.
//! - TS's guest-visibility probe (`attached`/`visible` of the WebContentsView while the editor is
//!   open) is the page surface: the editor replaces it in the panel, and the tab reports itself
//!   hidden while the editor covers it.
//! - TS opens the Changes view from a new workspace tab (its workspace is a git repository); the
//!   harness workspace is not, so the other Environment view is Files.

#![cfg(target_os = "macos")]

use std::sync::Arc;

use aiden_browser::annotation_preview::{
    BrowserAnnotationPreviewInput, build_browser_annotation_preview_apply_expression,
    build_browser_annotation_preview_reset_expression,
};
use aiden_browser::engine::{BrowserEngine as _, BrowserService, SidecarBrowserEngine};
use aiden_browser::grab_runtime::grab_eval;
use aiden_browser::types::{BrowserAppearance, BrowserTab, BrowserViewport, BrowserViewportMode};
use aiden_desktop::browser_annotate::ANNOTATION_WORLD;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::BrowserHost as _;
use aiden_feature_browser::annotation::{ANNOTATION_COMMENT_KEY, ANNOTATION_FIRST_CONTROL_KEY};
use aiden_feature_browser::host::BrowserPanelCommand;
use serde_json::{Value, json};

const FIXTURE_STYLE: &str = "<style>body{font:18px system-ui;padding:32px}button,input{font:inherit;margin:8px;padding:10px} @media(prefers-color-scheme:dark){body{background:#141414;color:#eee}}</style>";
const FIXTURE_BODY: &str = r#"<h1>Shared browser fixture</h1><label>Name<input id="name" aria-label="Name"></label><button id="save" onclick="document.querySelector('#result').textContent='Saved '+document.querySelector('#name').value">Save settings</button><p id="result">Ready</p><a href="/next">Next page</a><div id="shadow"></div><script>document.querySelector('#shadow').attachShadow({mode:'open'}).innerHTML='<button>Shadow action</button>';</script>"#;

/// TS's `createServer`: `/next` is titled "Next page", every other path "Browser fixture".
fn serve() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        // One thread per connection: Chromium keeps idle preconnected sockets open, and a fresh
        // profile (the private tab) needs its own connection while those wait.
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let next = String::from_utf8_lossy(&buf[..n]).starts_with("GET /next ");
                let title = if next { "Next page" } else { "Browser fixture" };
                let body = format!(
                    "<!doctype html><html><head><title>{title}</title>{FIXTURE_STYLE}</head><body>{FIXTURE_BODY}</body></html>"
                );
                drop(stream.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                ));
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine --release`",
        path.display()
    );
    path
}

fn service(app: &AppHarness) -> Arc<BrowserService> {
    Arc::clone(&app.h.state().services.browser)
}

fn tab(app: &AppHarness, tab_id: &str) -> Option<BrowserTab> {
    let ws = app.h.state().active_browser_workspace_id();
    service(app).get_state(&ws).tabs.into_iter().find(|t| t.id == tab_id)
}

fn active_tab(app: &AppHarness) -> Option<String> {
    let ws = app.h.state().active_browser_workspace_id();
    service(app).get_state(&ws).active_tab_id
}

fn panel(app: &mut AppHarness, input: BrowserPanelCommand) {
    app.h.update(move |s, tx| s.on_browser_command(input, tx));
    app.pump();
}

/// The person's page command (`command(page, { action, tabId, ... })`), settled.
fn page(app: &mut AppHarness, tab_id: &str, action: &str, params: Value) -> Result<Value, String> {
    let out: Arc<std::sync::Mutex<Option<Result<Value, String>>>> = Arc::default();
    let (slot, browser, ws) = (Arc::clone(&out), service(app), app.h.state().active_browser_workspace_id());
    let (tab, action) = (tab_id.to_owned(), action.to_owned());
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        let result = runtime.block_on(browser.run_user_page_action(&ws, &tab, &action, params));
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
    });
    let watched = Arc::clone(&out);
    app.wait_until("the browser command settles", move |_| watched.lock().unwrap_or_else(|e| e.into_inner()).is_some());
    out.lock().unwrap_or_else(|e| e.into_inner()).take().expect("settled")
}

fn evaluate(app: &mut AppHarness, tab_id: &str, expression: &str) -> Value {
    page(app, tab_id, "evaluate", json!({ "expression": expression })).expect("evaluate")["value"].clone()
}

/// `guest.executeJavaScript`: a direct read that queues no browser command.
fn guest_eval(app: &AppHarness, tab_id: &str, code: &str) -> Value {
    grab_eval(service(app).engine().as_ref(), tab_id, code, None).unwrap_or(Value::Null)
}

#[track_caller]
fn wait_title(app: &mut AppHarness, tab_id: &str, title: &str) {
    let (id, title) = (tab_id.to_owned(), title.to_owned());
    app.wait_until(&format!("the tab title {title}"), move |a| {
        tab(a, &id).is_some_and(|t| t.title == title && !t.loading)
    });
}

/// ts: browser user and automation share a sandboxed page, annotations and isolated profiles
#[test]
fn browser_user_and_automation_share_a_sandboxed_page_annotations_and_isolated_profiles() {
    let url = serve();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    let shutdown = Arc::clone(&engine);
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app.click_role("button", "Show Environment");
    let surface = app.role("complementary", "Environment work surface").expect("Environment work surface");
    let launcher = app
        .within(&surface.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Browser"))
        .expect("Browser launcher");
    app.h.click_node(&launcher);
    app.pump();
    panel(&mut app, BrowserPanelCommand::Create { url: Some(url.clone()), profile_id: None });
    let tab_id = active_tab(&app).expect("the opened tab");
    wait_title(&mut app, &tab_id, "Browser fixture");
    app.wait_until("the tab is visible", |a| tab(a, &tab_id).and_then(|t| t.visible) == Some(true));
    assert!(app.starting_with("button", "Annotate").is_some(), "Annotate is visible");

    // The page is sandboxed: no app bridge, Node or require.
    assert_eq!(
        evaluate(
            &mut app,
            &tab_id,
            "({ bridge: typeof window.aidenAPI, node: typeof process, require: typeof require })"
        ),
        json!({ "bridge": "undefined", "node": "undefined", "require": "undefined" })
    );
    page(&mut app, &tab_id, "type", json!({ "selector": "#name", "text": "Aiden", "clear": true })).expect("type");
    page(&mut app, &tab_id, "click", json!({ "selector": "#save" })).expect("click");
    let ws = app.h.state().active_browser_workspace_id();
    let snapshot = service(&app).snapshot_tab(&ws, &tab_id, true).expect("snapshot");
    assert!(snapshot.text.contains("Saved Aiden"), "{}", snapshot.text);
    assert!(snapshot.elements.iter().any(|e| e.text.contains("Save settings")));
    assert!(snapshot.image.as_ref().is_some_and(|i| i.data.len() > 100), "the snapshot has an image");
    assert!(snapshot.accessibility_tree.is_some(), "the snapshot has an accessibility tree");

    // The annotation preview restyles the page in the isolated world and reset restores it.
    let color = "getComputedStyle(document.querySelector('#save')).color";
    let original = evaluate(&mut app, &tab_id, color);
    let changes = vec![
        BrowserAnnotationPreviewInput {
            ref_id: "save".to_owned(),
            selector: "#save".to_owned(),
            styles: [("color", "rgb(12, 34, 56)"), ("border-radius", "14px")]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
        },
        BrowserAnnotationPreviewInput {
            ref_id: "name".to_owned(),
            selector: "#name".to_owned(),
            styles: [("color".to_owned(), "rgb(78, 90, 12)".to_owned())].into_iter().collect(),
        },
    ];
    let engine = service(&app).engine();
    let expression = build_browser_annotation_preview_apply_expression(&changes).expect("expression");
    let styled = grab_eval(engine.as_ref(), &tab_id, &expression, Some(ANNOTATION_WORLD)).expect("annotation_preview");
    assert_eq!(styled.as_array().map(Vec::len), Some(2), "{styled}");
    assert_eq!(styled[0]["changes"]["color"]["previous"], original);
    assert_eq!(evaluate(&mut app, &tab_id, color), json!("rgb(12, 34, 56)"));
    grab_eval(engine.as_ref(), &tab_id, &build_browser_annotation_preview_reset_expression(), Some(ANNOTATION_WORLD))
        .expect("annotation_reset");
    assert_eq!(evaluate(&mut app, &tab_id, color), original);

    page(&mut app, &tab_id, "click", json!({ "locator": "role=button[name='Shadow action']" })).expect("shadow click");
    // Covered shadow-root targets must never turn into an accidental click on an overlay.
    evaluate(
        &mut app,
        &tab_id,
        "(() => { const cover=document.createElement('div');cover.id='cover';Object.assign(cover.style,{position:'fixed',inset:'0',zIndex:'9999'});document.body.append(cover); })()",
    );
    assert!(
        page(&mut app, &tab_id, "click", json!({ "locator": "role=button[name='Shadow action']", "timeoutMs": 300 }))
            .is_err(),
        "a covered target is refused"
    );
    evaluate(&mut app, &tab_id, "document.querySelector('#cover').remove()");

    // `draft.fill("Existing draft.")`.
    app.h.update(|s, _| s.composer.edit = rune::TextEdit::new("Existing draft."));
    app.pump();
    evaluate(
        &mut app,
        &tab_id,
        "globalThis.pickSideEffects=0;document.querySelector('#save').onpointerdown=()=>globalThis.pickSideEffects++;document.querySelector('#save').onmousedown=()=>globalThis.pickSideEffects++",
    );
    // A focused page forwards ⌘. to the app, then the live picker returns the chosen element
    // and selected text to the actual annotation editor.
    app.wait_until("the page paints", |a| a.h.state().browser_surface(&tab_id).is_some());
    app.h.focus(aiden_feature_browser::BROWSER_VIEWPORT_SLOT_KEY);
    app.press("Cmd+.");
    app.wait_until("the picker is live", |a| {
        guest_eval(a, &tab_id, "typeof globalThis.__aidenPickerCancel === 'function'") == json!(true)
    });
    let point = guest_eval(
        &app,
        &tab_id,
        "(() => { const el=document.querySelector('#save');const range=document.createRange();range.selectNodeContents(el);getSelection().removeAllRanges();getSelection().addRange(range);const r=el.getBoundingClientRect();return { x:Math.round(r.x+r.width/2),y:Math.round(r.y+r.height/2) }; })()",
    );
    let (x, y) = (point["x"].as_f64().expect("x") as f32, point["y"].as_f64().expect("y") as f32);
    let browser = service(&app);
    browser.send_mouse(&tab_id, "move", x, y, "left", 0, 0).expect("mouse move");
    browser.send_mouse(&tab_id, "down", x, y, "left", 0, 1).expect("mouse down");
    browser.send_mouse(&tab_id, "up", x, y, "left", 0, 1).expect("mouse up");
    app.pump();
    app.wait_until("the editor opens", |a| a.role("region", "Annotate browser").is_some());
    // Keyboard focus moves into the editor so its controls and Escape are reachable.
    assert_eq!(app.h.focused().as_deref(), Some(ANNOTATION_FIRST_CONTROL_KEY));
    // The editor covers the page: its live surface is gone from the panel.
    assert!(
        !app.h
            .elements()
            .iter()
            .any(|e| e.key.as_deref() == Some(aiden_feature_browser::BROWSER_VIEWPORT_SLOT_KEY) && !e.inert),
        "the page surface is not shown under the editor"
    );
    // The picker swallowed the click: the page's own handlers never ran.
    assert_eq!(guest_eval(&app, &tab_id, "globalThis.pickSideEffects"), json!(0));
    app.fill(ANNOTATION_COMMENT_KEY, "Make this button clearer.");

    // The editor's Add to chat stays reachable at the default, minimum supported, compact and
    // side-by-side window sizes.
    for (width, height) in [(1280.0, 800.0), (390.0, 456.0), (900.0, 600.0), (1600.0, 900.0)] {
        app.resize((width, height));
        app.pump();
        app.wait_until("the editor stays open", |a| a.role("region", "Annotate browser").is_some());
        app.wait_until("Add to chat is enabled", |a| {
            a.button("Add to chat").is_some() && !a.is_disabled("button", "Add to chat")
        });
        // The Environment's move to the new size animates; read Add to chat once it holds still.
        let last = std::cell::Cell::new(None);
        app.wait_until("the layout settles", move |a| {
            let rect = a.button("Add to chat").map(|n| n.info.rect);
            let still = rect.is_some() && rect == last.get();
            last.set(rect);
            aiden_e2e::pause(std::time::Duration::from_millis(100));
            still
        });
        let [left, _, w, _] = app.button("Add to chat").expect("Add to chat").info.rect;
        // TS scrolls the control into view inside the editor before using it; across the window
        // it must already be reachable.
        assert!(
            left >= 0.0 && left + w <= width,
            "Add to chat is inside the {width}x{height} window: x {left}, width {w}"
        );
        // TS `resolveEnvironmentPanelLayout`: the floating surface never outgrows the window (346 px
        // at 390 wide, `right-3`), so its left edge stays on screen.
        let [surface_left, _, surface_w, _] =
            app.h.by_key(aiden_desktop::environment_ui::TOOLS_SURFACE_KEY).expect("Environment surface").info.rect;
        assert!(
            surface_left >= 0.0 && surface_left + surface_w <= width,
            "the Environment surface is inside the {width}x{height} window: x {surface_left}, width {surface_w}"
        );
        assert_eq!(app.h.state().composer.edit.text, "Existing draft.");
        // Live starts from the send button of an empty draft, so no corner launcher sits over it.
        assert!(app.starting_with("button", "Aiden Live").is_none(), "no Live launcher at {width}x{height}");
    }
    app.resize((1280.0, 800.0));
    app.pump();
    // Compact windows collapse the sidebar until the user explicitly reopens it.
    app.click_button("Show sidebar");
    app.h.focus(ANNOTATION_COMMENT_KEY);
    app.press("Cmd+Enter");
    app.wait_until("the annotation joins the draft", |a| {
        a.h.state().composer.edit.text == "Existing draft.\n\nMake this button clearer."
    });
    assert!(app.button("Remove Browser annotation.txt").is_some(), "the annotation context is attached");

    panel(&mut app, BrowserPanelCommand::Navigate { tab_id: tab_id.clone(), url: format!("{url}/next") });
    wait_title(&mut app, &tab_id, "Next page");
    panel(&mut app, BrowserPanelCommand::Back { tab_id: tab_id.clone() });
    wait_title(&mut app, &tab_id, "Browser fixture");
    app.h.update(|s, _| s.browser.ui.error = None);
    panel(&mut app, BrowserPanelCommand::Navigate { tab_id: tab_id.clone(), url: "file:///etc/passwd".to_owned() });
    app.wait_until("the file URL is refused", |a| a.h.state().browser.ui.error.is_some());
    assert_eq!(tab(&app, &tab_id).map(|t| t.title).as_deref(), Some("Browser fixture"));

    // A private tab does not share the default profile's cookies.
    evaluate(&mut app, &tab_id, "document.cookie='shared=default; path=/'");
    panel(&mut app, BrowserPanelCommand::Create { url: Some(url.clone()), profile_id: Some("incognito".to_owned()) });
    let private_id = active_tab(&app).expect("the private tab");
    assert_ne!(private_id, tab_id);
    wait_title(&mut app, &private_id, "Browser fixture");
    let cookie = evaluate(&mut app, &private_id, "document.cookie");
    assert!(!cookie.as_str().unwrap_or_default().contains("shared=default"), "{cookie}");
    panel(&mut app, BrowserPanelCommand::Close { tab_id: private_id });
    panel(&mut app, BrowserPanelCommand::Select { tab_id: tab_id.clone() });

    let viewport = |mode, width, height, device: Option<&str>| BrowserViewport {
        mode,
        width,
        height,
        device_name: device.map(str::to_owned),
        ..BrowserViewport::default()
    };
    panel(
        &mut app,
        BrowserPanelCommand::Viewport {
            tab_id: tab_id.clone(),
            viewport: viewport(BrowserViewportMode::Responsive, 390, 844, Some("iPhone 12 Pro")),
        },
    );
    assert_eq!(
        evaluate(&mut app, &tab_id, "({ width: innerWidth, height: innerHeight })"),
        json!({ "width": 390, "height": 844 })
    );
    panel(&mut app, BrowserPanelCommand::Appearance { tab_id: tab_id.clone(), appearance: BrowserAppearance::Dark });
    assert_eq!(evaluate(&mut app, &tab_id, "matchMedia('(prefers-color-scheme: dark)').matches"), json!(true));
    panel(
        &mut app,
        BrowserPanelCommand::Viewport {
            tab_id: tab_id.clone(),
            viewport: viewport(BrowserViewportMode::Responsive, 1280, 720, None),
        },
    );
    panel(&mut app, BrowserPanelCommand::Zoom { tab_id: tab_id.clone(), zoom: 1.25 });
    let wide = service(&app).snapshot_tab(&ws, &tab_id, true).expect("wide snapshot");
    let image = wide.image.as_ref().expect("the wide snapshot image");
    let ratio = f64::from(image.width) / f64::from(image.height);
    let expected = f64::from(wide.tab.viewport.width) / f64::from(wide.tab.viewport.height);
    assert!(
        (ratio - expected).abs() < 0.02,
        "image {}x{} vs viewport {:?}",
        image.width,
        image.height,
        wide.tab.viewport
    );
    panel(&mut app, BrowserPanelCommand::Zoom { tab_id: tab_id.clone(), zoom: 1.0 });
    panel(
        &mut app,
        BrowserPanelCommand::Viewport {
            tab_id: tab_id.clone(),
            viewport: viewport(BrowserViewportMode::Fill, 1280, 720, None),
        },
    );

    // Another Environment view hides the page without closing the tab; its tab brings it back.
    let surface = app.role("complementary", "Environment work surface").expect("Environment work surface");
    let new_tab = app
        .within(&surface.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("New workspace tab"))
        .expect("New workspace tab");
    app.h.click_node(&new_tab);
    app.pump();
    let surface = app.role("complementary", "Environment work surface").expect("Environment work surface");
    let other_view =
        app.within(&surface.info.path, "button").into_iter().find(|n| n.name() == Some("Files")).expect("Files");
    app.h.click_node(&other_view);
    app.pump();
    assert!(tab(&app, &tab_id).is_some(), "the browser tab stays open");
    app.click_role("tab", "Browser fixture");
    app.wait_until("the page is visible again", |a| tab(a, &tab_id).and_then(|t| t.visible) == Some(true));

    // The app's dark theme keeps the page visible.
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Appearance);
    app.click_role("radio", "Dark");
    app.wait_until("Dark checked", |a| a.has_state("radio", "Dark", "checked"));
    app.click_button("Back to app");
    app.wait_until("the page is visible in dark mode", |a| tab(a, &tab_id).and_then(|t| t.visible) == Some(true));

    // Floating keeps the page in the app window and survives closing the Environment.
    panel(&mut app, BrowserPanelCommand::Float { tab_id: tab_id.clone(), floating: true });
    app.wait_until("the floating frame", |a| a.role("region", "Floating browser preview").is_some());
    app.click_button("Close environment panel");
    app.wait_until("the Environment closes", |a| a.role("complementary", "Environment work surface").is_none());
    app.wait_until("the floating page stays visible", |a| tab(a, &tab_id).and_then(|t| t.visible) == Some(true));
    let floating = app.role("region", "Floating browser preview").expect("floating frame");
    let new_browser_tab = app
        .within(&floating.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("New browser tab"))
        .expect("New browser tab");
    app.h.click_node(&new_browser_tab);
    app.pump();
    let second = active_tab(&app).expect("the second tab");
    assert_ne!(second, tab_id);
    assert_eq!(tab(&app, &second).map(|t| t.floating), Some(true));
    app.wait_until("the first tab is hidden", |a| tab(a, &tab_id).and_then(|t| t.visible) == Some(false));
    let capture = service(&app).capture_screenshot(&tab_id).expect("inactive capture");
    assert_eq!(capture.mime_type, "image/png");
    assert!(capture.width > 0);
    assert_eq!(active_tab(&app).as_deref(), Some(second.as_str()));
    assert_eq!(tab(&app, &tab_id).and_then(|t| t.visible), Some(false));
    let floating = app.role("region", "Floating browser preview").expect("floating frame");
    let first = app
        .within(&floating.info.path, "tab")
        .into_iter()
        .find(|n| n.name() == Some("Browser fixture"))
        .expect("the first tab in the floating frame");
    app.h.click_node(&first);
    app.pump();
    app.wait_until("the first tab is active", |a| active_tab(a).as_deref() == Some(tab_id.as_str()));
    assert!(app.role("region", "Floating browser preview").is_some(), "the floating frame stays");

    for id in [second, tab_id] {
        panel(&mut app, BrowserPanelCommand::Close { tab_id: id });
    }
    shutdown.shutdown();
}
