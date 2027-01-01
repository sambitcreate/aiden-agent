//! port-of: tests/e2e/design-mock-app.spec.ts
//!
//! A workspace with no web app gets a small Vite + React app of its own after the person's Add
//! design app, on the real desktop app. As in TS, the linked `node_modules` is the repo's, so no
//! install runs, and the one case that installs points npm at a closed loopback port through the
//! test HOME's `.npmrc`. The workspace folder and the saved canvas are the oracles. The TS
//! screenshots have no assertion and are not taken.
//!
//! The pages inside the frames (cases A–C and G) run in the real browser engine, and the tests read
//! their documents there.

use std::path::{Path, PathBuf};

use aiden_e2e::{AppHarness, Node};
use aiden_fake_provider::{ScriptedCall, ToolScenario, ToolScenarioHandle};
use aiden_json::{Object, Value, json};

use crate::design_app_server::helpers::*;
use crate::design_live_styles::helpers::{on_big_stack, page_eval, poll_until, use_real_engine, wait_page_text};

const DESIGN_CHAT: &str = "Design the desk notes app";
const ELECTRON_QUESTION: &str = "This is an Electron app, so it can't run on the canvas. Make React mocks of its screens in design-app/ to iterate on?";
const STARTER_QUESTION: &str = "This folder has no web app. Add a small React app in design-app/ to design in?";
const ADD: &str = "Add design app\u{2026}";
const CONNECT: &str = "Connect running server\u{2026}";
const SETTINGS: &str = r#"import { Button } from "@app/components/Button";
import "@app/styles.css";

export default function Settings() {
  return (
    <main>
      <h1>Settings</h1>
      <Button>Save changes</Button>
    </main>
  );
}
"#;

/// Launches with the repo's node_modules linked into the new folder, plus `extra`.
fn linked(extra: &[(&str, &str)]) -> AppHarness {
    let modules = repo("node_modules").to_string_lossy().into_owned();
    let mut env = vec![("AIDEN_E2E_DESIGN_APP_NODE_MODULES", modules.as_str())];
    env.extend_from_slice(extra);
    launch(&env)
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("the folder is made");
    for entry in std::fs::read_dir(from).expect("the fixture").flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("the file is copied");
        }
    }
}

fn seed(app: &AppHarness, fixture: &str) {
    copy_dir(&repo("tests/fixtures").join(fixture), app.workspace_dir());
}

fn in_workspace(app: &AppHarness, path: &str) -> PathBuf {
    app.workspace_dir().join(path)
}

fn scaffold_card(app: &AppHarness, question: &str) -> Option<Node> {
    app.role("group", question)
}

fn any_scaffold_card(app: &AppHarness) -> bool {
    scaffold_card(app, ELECTRON_QUESTION).is_some() || scaffold_card(app, STARTER_QUESTION).is_some()
}

#[track_caller]
fn wait_scaffold_card(app: &mut AppHarness, question: &str) -> Node {
    wait_long(app, "the design app card", 30_000, |a| scaffold_card(a, question).is_some());
    scaffold_card(app, question).expect("the card")
}

/// Presses a card's button from the keyboard: focus, then Enter.
#[track_caller]
fn press_button(app: &mut AppHarness, card: &Node, name: &str) {
    let button = button_in(app, card, name).unwrap_or_else(|| panic!("no {name} button"));
    let key = button.key().to_owned();
    app.h.focus(&key);
    app.pump();
    assert!(app.h.focused_node().is_some_and(|n| n.key() == key), "{name} has focus");
    app.press("Enter");
}

fn call(name: &str, arguments: &Value) -> ScriptedCall {
    let arguments: Object = arguments.as_object().expect("object arguments").clone();
    ScriptedCall { name: name.to_owned(), arguments }
}

fn scaffold_call() -> ScriptedCall {
    call("design_app", &json!({ "action": "scaffold" }))
}

/// Starts one fake-model turn; the caller waits for it to complete.
fn start_turn(app: &mut AppHarness, prompt: &str, calls: Vec<ScriptedCall>) -> ToolScenarioHandle {
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario { prompt: prompt.to_owned(), calls, final_text: "Done.".to_owned() })
        .expect("the scenario queues");
    app.send(prompt);
    scenario
}

#[track_caller]
fn wait_turn(app: &mut AppHarness, scenario: &ToolScenarioHandle, ms: u64) {
    let state = scenario.clone();
    wait_long(app, "the turn to complete", ms, move |_| {
        let now = state.state();
        assert_eq!(now.error, None, "{now:?}");
        now.completed
    });
    app.wait_until("the turn to settle", |a| a.button("Stop").is_none());
}

#[track_caller]
fn turn(app: &mut AppHarness, prompt: &str, calls: Vec<ScriptedCall>) -> ToolScenarioHandle {
    let scenario = start_turn(app, prompt, calls);
    wait_turn(app, &scenario, 60_000);
    scenario
}

/// Every answer a tool gave, as text.
fn result_text(scenario: &ToolScenarioHandle) -> String {
    scenario.state().results.iter().map(|(_, content)| text_of(content)).collect::<Vec<_>>().join("\n")
}

fn text_of(content: &Value) -> String {
    content.as_str().map_or_else(|| aiden_json::to_string(content), str::to_owned)
}

/// The first answer's `status`: the result's text is the tool's JSON.
fn first_status(scenario: &ToolScenarioHandle) -> Option<String> {
    let state = scenario.state();
    let (_, content) = state.results.first()?;
    let answer: serde_json::Value = serde_json::from_str(&text_of(content)).ok()?;
    answer.get("status")?.as_str().map(str::to_owned)
}

fn read(path: &Path) -> Value {
    aiden_e2e::read_json(path)
}

fn saved_frames(app: &AppHarness) -> Vec<Value> {
    let Ok(dir) = std::fs::read_dir(app.paths().user_data.join("design-canvases")) else { return Vec::new() };
    dir.flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .and_then(|file| aiden_e2e::read_optional_json(&file))
        .and_then(|doc| doc.get("frames").and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

fn field<'a>(frame: &'a Value, key: &str) -> Option<&'a str> {
    frame.get(key).and_then(Value::as_str)
}

fn titled(app: &AppHarness, title: &str) -> Option<Value> {
    saved_frames(app).into_iter().find(|f| field(f, "title") == Some(title))
}

fn app_frames(app: &AppHarness, route: &str) -> Vec<Value> {
    let mut frames = saved_frames(app);
    frames.retain(|f| {
        field(f, "kind") == Some("app") && field(f, "appRoot") == Some("design-app") && field(f, "route") == Some(route)
    });
    frames
}

#[track_caller]
fn only_frame(app: &mut AppHarness, route: &str) -> Value {
    wait_long(app, &format!("the {route} frame"), 30_000, |a| app_frames(a, route).len() == 1);
    app_frames(app, route).remove(0)
}

fn frame_group(app: &AppHarness, title: &str) -> Option<Node> {
    let canvas = canvas(app)?;
    app.within(&canvas.info.path, "group").into_iter().find(|n| n.name() == Some(title))
}

/// `fitOnceDrawn`: the canvas fits once every one of these frames is drawn on it.
#[track_caller]
fn fit_once_drawn(app: &mut AppHarness, ids: &[&str]) {
    for id in ids {
        let key = format!("frame-node-{id}");
        wait_long(app, "the frame on the canvas", 30_000, |a| a.h.by_key(&key).is_some());
    }
    let canvas_region = canvas(app).expect("the canvas");
    click_in(app, &canvas_region, "Fit to screen");
}

/// ts: A–C: an Electron project gets React mocks after Add design app; its own components render in a route, and ⌘D copies one
#[test]
fn an_electron_project_gets_react_mocks_and_its_routes_land_and_copy() {
    on_big_stack(electron_mocks);
}

fn electron_mocks() {
    let mut app = linked(&[]);
    use_real_engine(&mut app);
    seed(&app, "design-mock-electron");
    open_design_chat(&mut app, DESIGN_CHAT);
    wait_chip(&mut app, "Connect", 20_000);

    let scenario = start_turn(&mut app, "Mock test: add a design app.", vec![scaffold_call()]);
    let card = wait_scaffold_card(&mut app, ELECTRON_QUESTION);
    let text = text_in(&app, &card);
    for entry in ["react 19.2.7", "react-dom 19.2.7", "vite 8.3.5", "@vitejs/plugin-react 6.0.3"] {
        assert!(text.contains(entry), "{entry}: {text}");
    }
    assert!(text.contains("Adds design-app/ and an entry in .aiden/canvas.json"), "{text}");
    let writes = app.within(&card.info.path, "list").into_iter().find(|l| l.name() == Some("Files it writes"));
    let writes = writes.expect("the files it writes");
    let files: Vec<String> = app.within(&writes.info.path, "listitem").iter().map(|item| text_in(&app, item)).collect();
    for file in ["package.json", "package-lock.json", ".npmrc", "aiden.mock.json", "src/routes/index.tsx"] {
        assert_eq!(files.iter().filter(|f| f.as_str() == file).count(), 1, "{file}: {files:?}");
    }
    assert!(!in_workspace(&app, "design-app").exists(), "nothing is written before Add design app");
    press_button(&mut app, &card, "Add design app");
    wait_turn(&mut app, &scenario, 90_000);
    let result = result_text(&scenario);
    assert!(result.contains("design-app") && !result.contains("refused"), "{result}");

    let config = read(&in_workspace(&app, "design-app/aiden.mock.json"));
    assert_eq!(field(&config, "kind"), Some("react-nonweb"));
    assert_eq!(config.get("aliases"), Some(&json!({ "@app": "src/renderer" })));
    assert_eq!(config.get("globals"), Some(&json!(["api"])));
    let package = read(&in_workspace(&app, "design-app/package.json"));
    assert_eq!(package.get("aiden"), Some(&json!({ "designApp": 1 })));
    wait_long(&mut app, "the chip to name the design app", 90_000, |a| {
        chip_text(a).is_some_and(|t| t.contains("Design app"))
    });

    // The design app's / lands live on the chat's page, and its heading carries a workspace source stamp.
    let home = only_frame(&mut app, "/");
    let home_id = field(&home, "id").expect("the home frame's id").to_owned();
    fit_once_drawn(&mut app, &[&home_id]);
    wait_page_text(&mut app, &home_id, "h1", "Design app", 60);
    let stamp = page_eval(&app, &home_id, "document.querySelector('h1').getAttribute('data-aiden-src')");
    let line =
        stamp.as_ref().and_then(|s| s.as_str()).and_then(|s| s.strip_prefix("ws:design-app/src/routes/index.tsx:"));
    assert!(line.is_some_and(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit())), "{stamp:?}");

    // B. A route Aiden writes uses the project's own Button and stylesheet through @app, and lands by itself.
    let write = call("write_file", &json!({ "path": "design-app/src/routes/settings.tsx", "content": SETTINGS }));
    turn(&mut app, "Mock test: write the settings page.", vec![write]);
    let settings = only_frame(&mut app, "/settings");
    assert_eq!(field(&settings, "createdBy"), Some("aiden"));
    let id = field(&settings, "id").expect("the frame's id").to_owned();
    fit_once_drawn(&mut app, &[&home_id, &id]);
    wait_page_text(&mut app, &id, "button", "Save changes", 60);
    let background = "getComputedStyle(document.querySelector('button')).backgroundColor";
    poll_until(&mut app, 10, "the project's own button colour", |a| {
        page_eval(a, &id, background).is_some_and(|c| c == "rgb(14, 116, 144)")
    });

    // C. ⌘D on the mock route copies its file as -v2 beside it; ⌘Z takes both away.
    let copy = in_workspace(&app, "design-app/src/routes/settings-v2.tsx");
    let node = app.h.by_key(&format!("frame-node-{id}")).expect("the frame");
    app.h.click_node(&node);
    app.pump();
    app.wait_until("the route's frame to be selected", |a| a.state().design_pane.shell.selection.contains(&id));
    app.press("mod+d");
    app.wait_until("the copy's file", |_| copy.exists());
    let variant = only_frame(&mut app, "/settings-v2");
    assert_eq!(field(&variant, "label"), Some("v2"));
    let variant_id = field(&variant, "id").expect("the copy's id").to_owned();
    fit_once_drawn(&mut app, &[&home_id, &id, &variant_id]);
    wait_page_text(&mut app, &variant_id, "button", "Save changes", 60);
    app.press("mod+z");
    app.wait_until("the copy's frame to go", |a| app_frames(a, "/settings-v2").is_empty());
    app.wait_until("the copy's file to go", |_| !copy.exists());
}

/// ts: D: Not now writes nothing and Aiden doesn't ask again in the chat; the chip's Add design app… asks again
#[test]
fn not_now_writes_nothing_and_only_the_person_asks_again() {
    let mut app = linked(&[]);
    seed(&app, "design-mock-empty");
    open_design_chat(&mut app, DESIGN_CHAT);
    wait_chip(&mut app, "Connect", 20_000);

    let first = start_turn(&mut app, "Mock test: start a design app.", vec![scaffold_call()]);
    let card = wait_scaffold_card(&mut app, STARTER_QUESTION);
    press_button(&mut app, &card, "Not now");
    app.wait_until("the card to go", |a| !any_scaffold_card(a));
    wait_turn(&mut app, &first, 30_000);
    assert_eq!(first_status(&first).as_deref(), Some("declined"));
    assert!(!in_workspace(&app, "design-app").exists());

    // A second scaffold in the same chat shows no card and answers that the person said no.
    let second = turn(&mut app, "Mock test: try the design app again.", vec![scaffold_call()]);
    assert_eq!(first_status(&second).as_deref(), Some("declined"));
    assert!(!any_scaffold_card(&app));

    // The person can still ask from the chip.
    let menu_node = open_menu(&mut app);
    assert_eq!(items(&app, &menu_node), [ADD, CONNECT]);
    close_menu(&mut app);
    choose(&mut app, ADD);
    let card = wait_scaffold_card(&mut app, STARTER_QUESTION);
    press_button(&mut app, &card, "Not now");
    app.wait_until("the card to go", |a| !any_scaffold_card(a));
    assert!(!in_workspace(&app, "design-app").exists());
}

/// rust-only (`preferKeptView: true`, `design-canvas/main.ts:521`): the home frame lands on the page the
/// person went to while the card waited
#[test]
fn the_home_frame_lands_on_the_page_shown_when_the_card_is_answered() {
    let mut app = linked(&[]);
    seed(&app, "design-mock-empty");
    open_design_chat(&mut app, DESIGN_CHAT);
    wait_chip(&mut app, "Connect", 20_000);
    choose(&mut app, ADD);
    let card = wait_scaffold_card(&mut app, STARTER_QUESTION);
    app.click_button("Page: Page 1");
    app.click_role("menuitem", "New page");
    app.wait_until("the second page", |a| a.button("Page: Page 2").is_some());
    app.advance_clock(1_500);
    press_button(&mut app, &card, "Add design app");
    let home = only_frame(&mut app, "/");
    assert_ne!(field(&home, "pageId"), Some("page-1"), "{home:?}");
}

/// rust-only (`scaffoldPage: () => ({ pages: designPages })`, `llm-client.ts`): Aiden's own app lands on
/// the page its turn works on, also when the person looks at another page by then
#[test]
fn aidens_home_frame_stays_on_the_page_the_message_was_sent_from() {
    let mut app = linked(&[]);
    seed(&app, "design-mock-empty");
    open_design_chat(&mut app, DESIGN_CHAT);
    wait_chip(&mut app, "Connect", 20_000);
    let scenario = start_turn(&mut app, "Mock test: start a design app.", vec![scaffold_call()]);
    let card = wait_scaffold_card(&mut app, STARTER_QUESTION);
    app.click_button("Page: Page 1");
    app.click_role("menuitem", "New page");
    app.wait_until("the second page", |a| a.button("Page: Page 2").is_some());
    app.advance_clock(1_500);
    press_button(&mut app, &card, "Add design app");
    let home = only_frame(&mut app, "/");
    assert_eq!(field(&home, "pageId"), Some("page-1"), "{home:?}");
    wait_turn(&mut app, &scenario, 90_000);
}

/// rust-only: a page that Aiden added and showed in the turn is the turn's page from then on
#[test]
fn aidens_home_frame_lands_on_the_page_aiden_showed_in_the_turn() {
    let mut app = linked(&[]);
    seed(&app, "design-mock-empty");
    open_design_chat(&mut app, DESIGN_CHAT);
    wait_chip(&mut app, "Connect", 20_000);
    let add = call("canvas_page", &json!({ "action": "add", "name": "Mobile" }));
    let scenario = start_turn(&mut app, "Mock test: a page and a design app.", vec![add, scaffold_call()]);
    let card = wait_scaffold_card(&mut app, STARTER_QUESTION);
    app.wait_until("Aiden's page", |a| a.button("Page: Mobile").is_some());
    app.click_button("Page: Mobile");
    app.click_role("menuitemradio", "Page 1, This chat");
    app.wait_until("the first page", |a| a.button("Page: Page 1").is_some());
    app.advance_clock(1_500);
    press_button(&mut app, &card, "Add design app");
    let home = only_frame(&mut app, "/");
    assert!(field(&home, "pageId").is_some_and(|page| page != "page-1"), "{home:?}");
    wait_turn(&mut app, &scenario, 90_000);
}

/// `gate: workspaceMutationGate` (`design-canvas/main.ts:453`): nothing is written into a workspace
/// that is being changed or deleted.
#[test]
fn no_design_app_is_written_while_its_workspace_is_changing() {
    let mut app = linked(&[]);
    open_design_chat(&mut app, DESIGN_CHAT);
    wait_chip(&mut app, "Connect", 20_000);
    choose(&mut app, ADD);
    let card = wait_scaffold_card(&mut app, STARTER_QUESTION);
    let change = app.state().workspace_changes.mutations.begin(aiden_e2e::E2E_WORKSPACE_ID).expect("the change");
    press_button(&mut app, &card, "Add design app");
    wait_long(&mut app, "the card to go", 30_000, |a| !any_scaffold_card(a));
    run_for(&mut app, 1_000);
    assert!(!in_workspace(&app, "design-app").exists());

    drop(change);
    choose(&mut app, ADD);
    let card = wait_scaffold_card(&mut app, STARTER_QUESTION);
    press_button(&mut app, &card, "Add design app");
    wait_long(&mut app, "the design app", 30_000, |a| in_workspace(a, "design-app/package.json").exists());
}

/// ts: E: a root script that hands off to a workspace runner gets no card; the tool and the chip say why
#[test]
fn a_root_script_that_hands_off_to_a_workspace_runner_gets_no_card() {
    let mut app = linked(&[]);
    write(
        &in_workspace(&app, "package.json"),
        r#"{ "name": "mono", "private": true, "dependencies": { "react": "19.2.7" }, "scripts": { "dev": "turbo run dev" } }"#,
    );
    open_design_chat(&mut app, DESIGN_CHAT);
    wait_chip(&mut app, "Connect", 20_000);
    let scenario = turn(&mut app, "Mock test: add a design app here.", vec![scaffold_call()]);
    let result = result_text(&scenario);
    assert!(result.contains("workspace-runner"), "{result}");
    assert!(!any_scaffold_card(&app));
    let menu_node = open_menu(&mut app);
    let text = text_in(&app, &menu_node);
    assert!(text.contains("This workspace's dev script hands off to a workspace runner."), "{text}");
    assert_eq!(items(&app, &menu_node), [CONNECT]);
    close_menu(&mut app);
    assert!(!in_workspace(&app, "design-app").exists());
}

/// ts: Add design app… says Node.js is missing and offers Retry, writing nothing
#[test]
fn add_design_app_says_node_is_missing_and_offers_retry() {
    let mut app = linked(&[("AIDEN_E2E_DESIGN_NODE_MISSING", "1")]);
    seed(&app, "design-mock-empty");
    open_design_chat(&mut app, DESIGN_CHAT);
    wait_chip(&mut app, "Connect", 20_000);
    choose(&mut app, ADD);
    // The closed chip says so too, and a screen reader hears it.
    wait_long(&mut app, "the chip to name Node.js", 20_000, |a| {
        a.starting_with("button", "Live app: can't add a design app. Node.js").is_some()
    });
    let after = open_menu(&mut app);
    let text = text_in(&app, &after);
    assert!(text.contains("wasn't found. Install it from nodejs.org or Homebrew, then try again."), "{text}");
    assert!(items(&app, &after).iter().any(|n| n == "Retry"));
    close_menu(&mut app);
    assert!(!any_scaffold_card(&app));
    assert!(!in_workspace(&app, "design-app").exists());
}

/// ts: a failed install keeps the files, and the chip names the network hint with Retry
#[test]
fn a_failed_install_keeps_the_files_and_names_the_network_hint() {
    // No node_modules link: npm ci runs, against a registry on a closed loopback port.
    let mut app = launch(&[]);
    seed(&app, "design-mock-empty");
    // The test HOME's npm settings, which design apps use as the person's own.
    write(&app.paths().home.join(".npmrc"), "registry=http://127.0.0.1:9/\nfetch-retries=0\nfetch-timeout=5000\n");
    open_design_chat(&mut app, DESIGN_CHAT);
    wait_chip(&mut app, "Connect", 20_000);
    choose(&mut app, ADD);
    let card = wait_scaffold_card(&mut app, STARTER_QUESTION);
    press_button(&mut app, &card, "Add design app");
    wait_long(&mut app, "the card to go", 30_000, |a| !any_scaffold_card(a));
    wait_chip(&mut app, "Not running", 120_000);
    assert!(in_workspace(&app, "design-app/package.json").exists(), "the files stay for Retry");

    // npm's own output, kept with the result: the hint is chosen from its error codes.
    open_menu(&mut app);
    app.click_role("menuitem", "Show logs");
    let log = |a: &AppHarness| a.starting_with("log", "Output of ").map(|n| text_in(a, &n));
    wait_long(&mut app, "npm's output", 20_000, |a| log(a).is_some_and(|t| t.contains("npm")));
    let output = log(&app).expect("the output");
    assert!(output.contains("ECONNREFUSED"), "{output}");
    app.press("Escape");
    app.wait_until("the drawer to close", |a| log(a).is_none());
    let after = open_menu(&mut app);
    let text = text_in(&app, &after);
    assert!(
        text.contains("The design app's install needs the npm registry. Check your network or proxy, then Retry."),
        "{text}"
    );
    assert!(items(&app, &after).iter().any(|n| n == "Retry"));
    close_menu(&mut app);
}

/// ts: F: with AIDEN_DESIGN_LIVE=0, no chip, no design_app, and a design/ page Aiden writes does not auto-place
#[test]
fn with_live_apps_off_there_is_no_chip_no_design_app_and_no_auto_place() {
    let mut app = launch(&[("AIDEN_DESIGN_LIVE", "0")]);
    seed(&app, "design-mock-electron");
    open_design_chat(&mut app, DESIGN_CHAT);
    assert!(chip(&app).is_none());
    let off = start_turn(&mut app, "Mock test: the flag is off.", vec![scaffold_call()]);
    let state = off.clone();
    wait_long(&mut app, "the missing tool", 30_000, move |_| {
        state.state().error.as_deref() == Some("The real generation did not advertise required tool design_app.")
    });
    app.wait_until("the turn to end", |a| a.button("Stop").is_none());
    let page =
        json!({ "path": "design/home.html", "content": "<!doctype html><title>Home</title><h1>Desk notes</h1>" });
    turn(&mut app, "Mock test: write an HTML page.", vec![call("write_file", &page)]);
    assert!(in_workspace(&app, "design/home.html").exists());
    assert!(titled(&app, "home.html").is_none());
    assert!(frame_group(&app, "home.html").is_none());
    assert!(!in_workspace(&app, "design-app").exists());
}

/// ts: G: the person's file frame of a design/ page reloads on save; a new design/ page Aiden writes doesn't land
#[test]
fn the_persons_file_frame_reloads_on_save_and_a_new_design_page_does_not_land() {
    on_big_stack(file_frame_reloads);
}

fn file_frame_reloads() {
    let mut app = linked(&[]);
    use_real_engine(&mut app);
    seed(&app, "design-mock-empty");
    let page_file = in_workspace(&app, "design/home.html");
    write(&page_file, "<!doctype html><title>Home</title><h1>Desk notes</h1>");
    open_design_chat(&mut app, DESIGN_CHAT);
    let canvas_region = canvas(&app).expect("the canvas");
    click_in(&mut app, &canvas_region, "Add");
    app.wait_until("the Add menu", |a| a.role("menuitem", "File\u{2026}").is_some());
    app.click_role("menuitem", "File\u{2026}");
    app.answer_file_dialog(Some(page_file.clone()));
    wait_long(&mut app, "the file's frame", 30_000, |a| frame_group(a, "home.html").is_some());
    app.wait_until("the saved frame", |a| {
        titled(a, "home.html").is_some_and(|f| field(&f, "createdBy") == Some("person"))
    });

    // A save to the file reloads the frame the person placed.
    let home = titled(&app, "home.html").and_then(|f| field(&f, "id").map(str::to_owned)).expect("its id");
    fit_once_drawn(&mut app, &[&home]);
    wait_page_text(&mut app, &home, "h1", "Desk notes", 30);
    let edit = json!({ "path": "design/home.html", "old_string": "Desk notes", "new_string": "Desk notes, calmer" });
    turn(&mut app, "Mock test: retitle the page.", vec![call("edit_file", &edit)]);
    assert!(std::fs::read_to_string(&page_file).expect("the page").contains("Desk notes, calmer"));
    wait_page_text(&mut app, &home, "h1", "Desk notes, calmer", 30);

    // A new design/ page Aiden writes stays off the canvas.
    let library =
        json!({ "path": "design/library.html", "content": "<!doctype html><title>Library</title><h1>Library</h1>" });
    turn(&mut app, "Mock test: write a second HTML page.", vec![call("write_file", &library)]);
    assert!(in_workspace(&app, "design/library.html").exists());
    assert!(titled(&app, "library.html").is_none());
    assert!(frame_group(&app, "library.html").is_none());
    let mut names: Vec<String> = std::fs::read_dir(in_workspace(&app, "design"))
        .expect("the folder")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["home.html", "library.html"]);
}
