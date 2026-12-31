//! Steps shared by the live inspect, consistency, styles and board-tools ports
//! (`tests/e2e/design-live-helpers.ts`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine};
use aiden_design_canvas::canvas_tools::handlers::DesignCanvasEvent;
use aiden_e2e::{AppHarness, Node, Options, RealWait, ScriptedCall, ToolScenario, ToolScenarioState};
use serde_json::{Value, json};

pub(crate) const WORKSPACE_NAME: &str = "Aiden E2E workspace";

pub(crate) fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().expect("repository root")
}

pub(crate) fn fixture() -> PathBuf {
    repository_root().join("tests/fixtures/design-live-app")
}

/// The Playwright app inherits the shell's environment; the harness starts with a bare `PATH`,
/// which has no `node` or `npm` for the app's dev server.
pub(crate) fn options() -> Options {
    let path = aiden_core::EnvSnapshot::capture(["PATH"]).get("PATH").map(str::to_owned).expect("PATH");
    Options::default().with_workspace(WORKSPACE_NAME).with_env("AIDEN_ANALYTICS", "0").with_env("PATH", &path)
}

/// Runs a case on a thread with a main-thread-sized stack, as `inline_visuals.rs` does.
pub(crate) fn on_big_stack(run: fn()) {
    let thread = std::thread::Builder::new().stack_size(16 * 1024 * 1024).spawn(run).expect("spawn e2e thread");
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create folder");
    for entry in std::fs::read_dir(from).expect("read fixture") {
        let entry = entry.expect("fixture entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy fixture file");
        }
    }
}

pub(crate) fn link_node_modules(workspace: &Path) {
    std::os::unix::fs::symlink(repository_root().join("node_modules"), workspace.join("node_modules"))
        .expect("link node_modules");
}

/// `seedFixture`: the fixture app at `into`, with the repo's `node_modules` linked at the root.
pub(crate) fn seed_fixture(workspace: &Path, into: &str) {
    copy_dir(&fixture(), &workspace.join(into));
    if into == "." {
        link_node_modules(workspace);
    }
}

/// `seedDesignMd`.
pub(crate) fn seed_design_md(workspace: &Path, into: &str) {
    std::fs::copy(fixture().join("design-md/DESIGN.styles.md"), workspace.join(into).join("DESIGN.md"))
        .expect("seed DESIGN.md");
}

/// `editDesignMd`: a temporary file renamed over the old one, as an editor saves.
pub(crate) fn edit_design_md(workspace: &Path, from: &str, to: &str) {
    let file = workspace.join("DESIGN.md");
    let text = std::fs::read_to_string(&file).expect("read DESIGN.md");
    assert!(text.contains(from), "the edit applies");
    let temporary = workspace.join(".DESIGN.md.e2e.tmp");
    std::fs::write(&temporary, text.replace(from, to)).expect("write temporary");
    std::fs::rename(&temporary, &file).expect("rename over DESIGN.md");
}

/// `expect.poll` against work outside the app (dev servers, file watchers): real time, short sleeps.
#[track_caller]
pub(crate) fn poll_until(app: &mut AppHarness, seconds: u64, what: &str, pred: impl Fn(&AppHarness) -> bool) {
    let mut watch = RealWait::start();
    while !pred(app) {
        assert!(!watch.passed(Duration::from_secs(seconds)), "timed out after {seconds} s waiting for {what}");
        watch.round(app);
    }
}

/// The window's `aidenAPI.ipc.invoke`, over the same handler registry.
pub(crate) fn invoke(app: &AppHarness, channel: &str, args: Vec<Value>) -> Value {
    let design = std::sync::Arc::clone(&app.state().services.design);
    let registry = design.ipc_registry.clone();
    let channel_name = channel.to_owned();
    design
        .block_on_runtime(async move { registry.invoke(&channel_name, DesignCanvasEvent::anonymous(), args).await })
        .and_then(|answer| answer)
        .unwrap_or_else(|error| panic!("{channel}: {error}"))
}

pub(crate) fn chat_id(app: &AppHarness) -> String {
    app.state().open_chat_id().expect("an open chat").to_owned()
}

/// The saved canvas (one workspace per test).
pub(crate) fn saved_canvas(app: &AppHarness) -> Option<Value> {
    let folder = app.paths().user_data.join("design-canvases");
    let file = std::fs::read_dir(folder)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|e| e == "json"))?;
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

pub(crate) fn saved_frames(app: &AppHarness) -> Vec<Value> {
    saved_canvas(app).and_then(|doc| doc.get("frames").and_then(Value::as_array).cloned()).unwrap_or_default()
}

pub(crate) fn canvas(app: &AppHarness) -> Option<Node> {
    app.role("region", "Design canvas")
}

/// Every text and accessible name under `node`, in tree order.
pub(crate) fn texts_in(app: &AppHarness, node: &Node) -> Vec<String> {
    let prefix = format!("{}/", node.info.path);
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.path.starts_with(&prefix))
        .flat_map(|e| [e.text, e.label])
        .flatten()
        .collect()
}

pub(crate) fn running(app: &AppHarness) -> bool {
    app.state()
        .design_pane
        .shell
        .apps_snapshot()
        .apps
        .iter()
        .any(|a| a.app_root == "." && a.phase == aiden_design_core::design_app::DesignAppPhase::Running)
}

/// Sizes the window, sends the first message and turns design mode on with `/design`.
pub(crate) fn open_design_chat(app: &mut AppHarness, title: &str) {
    app.finish_lm_studio_onboarding();
    app.wait_for_toasts_to_clear();
    app.resize((1440.0, 900.0));
    app.send(title);
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.send("/design");
    app.wait_until("the design canvas", |a| canvas(a).is_some());
}

/// `openLiveChat`: the same, with the workspace's app allowed and running.
pub(crate) fn open_live_chat(app: &mut AppHarness, title: &str) {
    open_design_chat(app, title);
    let card = |a: &AppHarness| {
        a.all("group").iter().any(|g| g.name().is_some_and(|n| n.starts_with("Run ") && n.ends_with(" app?")))
    };
    poll_until(app, 30, "the Run app card", |a| card(a) || running(a));
    if card(app) {
        app.click_button("Allow");
    }
    poll_until(app, 90, "the running app", running);
    saves_are_watched(app);
}

/// Waits until the running app's files are watched. macOS opens a watch in a moment, or in seconds while many programs
/// open theirs, and nothing tells of a save made before that. A person never saves that fast; a test does.
pub(crate) fn saves_are_watched(app: &mut AppHarness) {
    poll_until(app, 30, "the watch of the app's files", |a| {
        let workspace = &a.state().design_pane.shell.workspace_id;
        a.state().services.design.app_save_watcher.open_apps(workspace).iter().any(|root| root == ".")
    });
}

/// The same for the folders that decide which `DESIGN.md` a Styles frame shows.
pub(crate) fn design_md_is_watched(app: &mut AppHarness) {
    poll_until(app, 30, "the watch of DESIGN.md", |a| {
        let workspace = &a.state().design_pane.shell.workspace_id;
        !a.state().services.design.design_md_watcher.open_apps(workspace).is_empty()
    });
}

/// The same for a workspace page on the canvas, for a test that says how soon a save must show.
pub(crate) fn page_is_watched(app: &mut AppHarness, page: &str) {
    poll_until(app, 30, "the watch of the page", |a| {
        let chat = &a.state().design_pane.shell.chat_id;
        a.state().services.design.file_watcher.open_pages(chat).iter().any(|open| open == page)
    });
}

/// One fake-model turn that runs these tool calls.
pub(crate) fn turn(app: &mut AppHarness, prompt: &str, calls: &[(&str, Value)]) -> ToolScenarioState {
    let calls = calls
        .iter()
        .map(|(name, arguments)| {
            let parsed = aiden_json::parse(&arguments.to_string()).expect("arguments");
            ScriptedCall { name: (*name).to_owned(), arguments: parsed.as_object().cloned().expect("an object") }
        })
        .collect();
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario { prompt: prompt.to_owned(), calls, final_text: "Done.".to_owned() })
        .expect("enqueue the scenario");
    app.send(prompt);
    poll_until(app, 60, "the scenario to finish", |a| scenario.state().completed && a.state().turns.live.is_empty());
    let state = scenario.state();
    assert_eq!(state.error, None);
    state
}

/// Aiden places app frames for these routes at a quarter size, and the canvas fits them.
pub(crate) fn place_apps(app: &mut AppHarness, frames: &[(&str, &str)], prompt: &str) {
    let calls: Vec<_> = frames
        .iter()
        .map(|(title, route)| {
            ("canvas_place_frame", json!({ "kind": "app", "title": title, "route": route, "scale": 0.25 }))
        })
        .collect();
    turn(app, prompt, &calls);
    for (title, _) in frames {
        app.wait_until(&format!("the {title} frame"), |a| a.role("group", title).is_some());
    }
    app.click_button("Fit to screen");
}

/// `auditAccessibility(page, { include })`: the checks the accessibility tree can answer, as in
/// `accessibility.rs`. Every control under `key` needs a name.
pub(crate) fn audit_names(app: &AppHarness, key: &str) -> Vec<String> {
    const NAMED: [&str; 8] = ["button", "menuitem", "option", "combobox", "textbox", "region", "dialog", "listbox"];
    let root = app.h.by_key(key).expect("the audited surface").info.path;
    let within = format!("{root}/");
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && (e.path == root || e.path.starts_with(&within)) && NAMED.contains(&e.role))
        .filter(|e| e.label.as_deref().or(e.text.as_deref()).is_none_or(|n| n.trim().is_empty()))
        .map(|e| format!("a {} has no accessible name: {}", e.role, e.path))
        .collect()
}

/// Draws the app's pages with the real browser engine from here on (again after a relaunch).
pub(crate) fn use_real_engine(app: &mut AppHarness) {
    let binary = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(binary.is_file(), "no browser engine at {}: run `cargo xtask build-browser-engine`", binary.display());
    let engine: Arc<dyn BrowserEngine> = Arc::new(SidecarBrowserEngine::with_binary(binary).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
}

/// `frameLocator(...).evaluate`: what `expression` is in the document inside the frame's iframe,
/// or why no page answers there.
fn ask_page(app: &AppHarness, frame_id: &str, expression: &str) -> Result<Value, String> {
    let tab = app.state().design_pane.pages.tab_id(frame_id).ok_or("the frame has no page")?.to_owned();
    let engine = app.state().services.browser.engine();
    let answer = engine
        .interact(&tab, "evaluate", json!({ "frame": 1, "expression": expression }))
        .map_err(|error| error.to_string())?;
    Ok(answer.get("value").cloned().unwrap_or(answer))
}

/// What `expression` is in the frame's page, or `None` while no page answers or it is null.
pub(crate) fn page_eval(app: &AppHarness, frame_id: &str, expression: &str) -> Option<Value> {
    ask_page(app, frame_id, expression).ok().filter(|v| !v.is_null())
}

/// The text of the first visible element for `selector` in the frame's page, trimmed.
pub(crate) fn page_text(app: &AppHarness, frame_id: &str, selector: &str) -> Option<String> {
    let expression = format!(
        "(() => {{ const e = document.querySelector({}); if (!e) return null; const r = e.getBoundingClientRect(); \
         return r.width > 0 && r.height > 0 && getComputedStyle(e).visibility === 'visible' ? e.textContent.trim() : null; }})()",
        json!(selector)
    );
    page_eval(app, frame_id, &expression)?.as_str().map(str::to_owned)
}

/// Waits until the frame's own page shows `text` in `selector`.
#[track_caller]
pub(crate) fn wait_page_text(app: &mut AppHarness, frame_id: &str, selector: &str, text: &str, seconds: u64) {
    let mut watch = RealWait::start();
    loop {
        let shown = page_text(app, frame_id, selector);
        if shown.as_deref() == Some(text) {
            return;
        }
        assert!(
            !watch.passed(Duration::from_secs(seconds)),
            "{selector} should read {text:?}, reads {shown:?}; the page: {:?}; host: {:?}; missing: {:?}",
            ask_page(app, frame_id, "location.href + ' ' + document.body.innerText.slice(0, 400)"),
            app.state().design_pane.pages,
            // A page that does not report within 2 s of its load event is taken for a missing file.
            app.state().design_pane.shell.file_nodes.get(frame_id).map(|node| node.is_missing()),
        );
        watch.round(app);
    }
}
