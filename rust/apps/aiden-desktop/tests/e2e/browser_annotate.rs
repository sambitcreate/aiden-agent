//! Annotate end to end in the real app: the bundled CEF engine (injected explicitly, never
//! discovered) loads a loopback page this test serves. These cover the annotation steps of
//! `tests/e2e/browser.spec.ts` "browser user and automation share a sandboxed page, annotations
//! and isolated profiles" (that case's other steps belong to other rows): the page-focused ⌘.
//! starts the live picker, the pick opens the editor with focus inside it and no page handler
//! reached, the style preview applies and resets in the page, and ⌘Enter from the comment puts
//! the annotation into the composer.

#![cfg(target_os = "macos")]

use aiden_browser::annotation_preview::{
    BrowserAnnotationPreviewInput, build_browser_annotation_preview_apply_expression,
    build_browser_annotation_preview_reset_expression,
};
use aiden_browser::grab_runtime::grab_eval;
use aiden_desktop::browser_annotate::ANNOTATION_WORLD;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::BrowserHost as _;
use aiden_feature_browser::annotation::{ANNOTATION_COMMENT_KEY, ANNOTATION_FIRST_CONTROL_KEY};
use aiden_feature_browser::host::BrowserPanelCommand;
use serde_json::{Value, json};

/// The `browser.spec.ts` fixture page.
const FIXTURE_HTML: &str = r#"<!doctype html><html><head><title>Browser fixture</title><style>body{font:18px system-ui;padding:32px}button,input{font:inherit;margin:8px;padding:10px} @media(prefers-color-scheme:dark){body{background:#141414;color:#eee}}</style></head><body><h1>Shared browser fixture</h1><label>Name<input id="name" aria-label="Name"></label><button id="save" onclick="document.querySelector('#result').textContent='Saved '+document.querySelector('#name').value">Save settings</button><p id="result">Ready</p><a href="/next">Next page</a><div id="shadow"></div><script>document.querySelector('#shadow').attachShadow({mode:'open'}).innerHTML='<button>Shadow action</button>';</script></body></html>"#;

fn start_fixture_server() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf = [0u8; 4096];
            drop(stream.read(&mut buf));
            let body = FIXTURE_HTML;
            drop(stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            ));
        }
    });
    format!("http://127.0.0.1:{port}")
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

fn launch_with_engine() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app
}

fn command(app: &mut AppHarness, input: BrowserPanelCommand) {
    app.h.update(move |s, tx| s.on_browser_command(input, tx));
    app.pump();
}

fn tab(app: &AppHarness, tab_id: &str) -> Option<aiden_browser::types::BrowserTab> {
    let ws = app.h.state().active_browser_workspace_id();
    app.h.state().services.browser.get_state(&ws).tabs.into_iter().find(|t| t.id == tab_id)
}

fn guest_eval(app: &AppHarness, tab_id: &str, code: &str) -> Value {
    grab_eval(app.h.state().services.browser.engine().as_ref(), tab_id, code, None).unwrap_or(Value::Null)
}

fn open_fixture(app: &mut AppHarness, url: &str) -> String {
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
    app.wait_until("the fixture's title", |a| tab(a, &tab_id).is_some_and(|t| t.title == "Browser fixture"));
    app.wait_until("the tab is visible", |a| tab(a, &tab_id).and_then(|t| t.visible) == Some(true));
    tab_id
}

fn computed_color(app: &AppHarness, tab_id: &str) -> Value {
    guest_eval(app, tab_id, "getComputedStyle(document.querySelector('#save')).color")
}

#[test]
fn annotation_preview_applies_requested_styles_in_the_page_and_reset_restores_them() {
    let url = start_fixture_server();
    let mut app = launch_with_engine();
    let tab_id = open_fixture(&mut app, &url);
    let engine = app.h.state().services.browser.engine();

    let original = computed_color(&app, &tab_id);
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
    let expression = build_browser_annotation_preview_apply_expression(&changes).expect("expression");
    let styled = grab_eval(engine.as_ref(), &tab_id, &expression, Some(ANNOTATION_WORLD)).expect("annotation_preview");
    assert_eq!(styled.as_array().map(Vec::len), Some(2), "{styled}");
    assert_eq!(styled[0]["changes"]["color"]["previous"], original);
    assert_eq!(computed_color(&app, &tab_id), json!("rgb(12, 34, 56)"));
    grab_eval(engine.as_ref(), &tab_id, &build_browser_annotation_preview_reset_expression(), Some(ANNOTATION_WORLD))
        .expect("annotation_reset");
    assert_eq!(computed_color(&app, &tab_id), original);

    command(&mut app, BrowserPanelCommand::Close { tab_id });
}

#[test]
fn page_focused_cmd_period_picks_an_element_into_the_editor_and_cmd_enter_adds_it_to_the_draft() {
    let url = start_fixture_server();
    let mut app = launch_with_engine();
    let tab_id = open_fixture(&mut app, &url);
    assert!(app.starting_with("button", "Annotate").is_some(), "Annotate is visible");

    // `draft.fill("Existing draft.")`: Playwright fills the field without clicking it.
    app.h.update(|s, _| s.composer.edit = rune::TextEdit::new("Existing draft."));
    app.pump();
    assert_eq!(
        guest_eval(
            &app,
            &tab_id,
            "(() => { globalThis.pickSideEffects=0;document.querySelector('#save').onpointerdown=()=>globalThis.pickSideEffects++;document.querySelector('#save').onmousedown=()=>globalThis.pickSideEffects++; return true; })()",
        ),
        json!(true)
    );

    // A focused page forwards ⌘. to the app, and the live picker waits for a click.
    app.wait_until("the page paints", |a| a.h.state().browser_surface(&tab_id).is_some());
    app.h.focus(aiden_feature_browser::BROWSER_VIEWPORT_SLOT_KEY);
    app.press("Cmd+.");
    app.wait_until("the picker is live", |a| {
        guest_eval(a, &tab_id, "typeof globalThis.__aidenPickerCancel === 'function'") == json!(true)
    });
    // `await expect(status).toBeVisible()`: the panel redraws a frame after the page's picker starts.
    app.wait_until("the picker's status shows", |a| {
        a.has_text("Select an element or highlighted text. Press Esc to cancel.")
    });

    let point = guest_eval(
        &app,
        &tab_id,
        "(() => { const el=document.querySelector('#save');const range=document.createRange();range.selectNodeContents(el);getSelection().removeAllRanges();getSelection().addRange(range);const r=el.getBoundingClientRect();return { x:Math.round(r.x+r.width/2),y:Math.round(r.y+r.height/2) }; })()",
    );
    let (x, y) = (point["x"].as_f64().expect("x") as f32, point["y"].as_f64().expect("y") as f32);
    let engine = app.h.state().services.browser.engine();
    engine.send_mouse(&tab_id, "down", x, y, "primary", 0, 1).expect("mouse down");
    engine.send_mouse(&tab_id, "up", x, y, "primary", 0, 1).expect("mouse up");
    app.pump();

    app.wait_until("the editor opens", |a| a.role("region", "Annotate browser").is_some());
    // Keyboard focus moves into the editor so its controls and Escape are reachable.
    assert_eq!(app.h.focused().as_deref(), Some(ANNOTATION_FIRST_CONTROL_KEY));
    assert!(app.has_state("button", "Element", "checked"), "Element mode is pressed");
    // The picker swallowed the click: the page's own handlers never ran.
    assert_eq!(guest_eval(&app, &tab_id, "globalThis.pickSideEffects"), json!(0));
    // The editor shows the pick and its selected text.
    assert!(app.role("list", "Selected elements").is_some(), "the picked element is listed");
    crate::look_workbench::snap(&mut app, "browser-annotate");
    // The highlight sits on the picked element in the captured image: a fill viewport carries
    // the page's own size, so `browserAnnotationElementBounds` scales by image / innerWidth.
    {
        let page_width = guest_eval(&app, &tab_id, "innerWidth").as_f64().expect("innerWidth");
        let state = app.h.state();
        let editor = state.browser.ui.annotation.as_ref().expect("the editor is open");
        let image = editor.snapshot.image.as_ref().expect("the editor has a capture");
        let save = editor.selected_elements().into_iter().find(|e| e.selector == "#save").expect("#save is selected");
        let mapped = aiden_browser::annotations::browser_annotation_element_bounds(&save, &editor.snapshot, None);
        let scale = f64::from(image.width) / page_width;
        assert!((mapped.x - save.bounds.x * scale).abs() < 1.0, "box x {} vs {}", mapped.x, save.bounds.x * scale);
        assert!(
            (mapped.width - save.bounds.width * scale).abs() < 1.0,
            "box width {} vs {}",
            mapped.width,
            save.bounds.width * scale
        );
    }
    assert!(app.has_text("Save settings"), "the selected text is quoted");

    app.fill(ANNOTATION_COMMENT_KEY, "Make this button clearer.");
    app.wait_until("Add to chat is enabled", |a| {
        a.button("Add to chat").is_some() && !a.is_disabled("button", "Add to chat")
    });
    app.press("Cmd+Enter");
    app.wait_until("the annotation joins the draft", |a| {
        a.h.state().composer.edit.text == "Existing draft.\n\nMake this button clearer."
    });
    assert!(app.button("Remove Browser annotation.txt").is_some(), "the annotation context is attached");
    assert!(app.role("region", "Annotate browser").is_none(), "the editor closes");
    assert!(
        app.h.state().composer.attachments.iter().any(|a| a.kind == aiden_protocol::AttachmentKind::Image),
        "the cropped, painted capture is attached"
    );

    command(&mut app, BrowserPanelCommand::Close { tab_id });
}

#[test]
fn escape_closes_the_editor_and_returns_focus_to_annotate() {
    let url = start_fixture_server();
    let mut app = launch_with_engine();
    let tab_id = open_fixture(&mut app, &url);
    app.click_button("Annotate");
    app.wait_until("the picker is live", |a| {
        guest_eval(a, &tab_id, "typeof globalThis.__aidenPickerCancel === 'function'") == json!(true)
    });
    assert!(app.has_state("button", "Cancel annotation", "checked"), "Annotate shows as active");
    let point = guest_eval(
        &app,
        &tab_id,
        "(() => { const r=document.querySelector('#save').getBoundingClientRect(); return { x:Math.round(r.x+r.width/2),y:Math.round(r.y+r.height/2) }; })()",
    );
    let (x, y) = (point["x"].as_f64().expect("x") as f32, point["y"].as_f64().expect("y") as f32);
    let engine = app.h.state().services.browser.engine();
    engine.send_mouse(&tab_id, "down", x, y, "primary", 0, 1).expect("mouse down");
    engine.send_mouse(&tab_id, "up", x, y, "primary", 0, 1).expect("mouse up");
    app.pump();
    app.wait_until("the editor opens", |a| a.role("region", "Annotate browser").is_some());

    app.press("Escape");
    app.wait_until("the editor closes", |a| a.role("region", "Annotate browser").is_none());
    assert_eq!(app.h.focused().as_deref(), Some("browser-annotate-btn"));
    assert!(app.h.state().composer.attachments.is_empty(), "nothing was added to chat");

    command(&mut app, BrowserPanelCommand::Close { tab_id });
}
