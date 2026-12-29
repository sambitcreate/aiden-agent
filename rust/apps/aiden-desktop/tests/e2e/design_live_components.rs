//! port-of: tests/e2e/design-live-components.spec.ts
//!
//! Live component cards over `tests/fixtures/design-live-components` and
//! `tests/fixtures/design-live-next-components`. The boards really run, and the cards' pages run
//! in the real browser engine.
//!
//! Deviations: screenshots are not taken, and the axe audits are `audit_names`. The spec maps
//! every outside host to an observer. Here the cards' whole session goes through the engine's
//! loopback gate, which refuses every other host (`loopback_gate.rs` tests that), so there is
//! nothing to observe outside; the tests check instead that the app blocked the request, and that
//! a card's page loaded nothing from another origin.

mod board_env;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_design_canvas::components::board_runtime_install::read_bundled_runner_spec;
use aiden_design_canvas::components::common::{DesignBoardRuntime, DesignBoardStatus};
use aiden_design_core::design_app::{DesignAppPhase, design_app_problem_message};
use aiden_e2e::{AppHarness, Node, RealWait};
use aiden_feature_design_mode::app_chrome::app_consent::{consent_card_key, consent_not_now_key};
use aiden_feature_design_mode::app_chrome::types::DesignAppConsentRequest;
use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
use aiden_feature_design_mode::panels::component_card_picker::PICKER_CONFIRM_KEY;
use aiden_theme::AppearanceMode;
use base64::Engine as _;
use serde_json::{Value, json};

use crate::design_live_consistency::preview;
use crate::design_live_inspect::helpers::{
    answer, click_at, enter, inspector, middle, page_inert, revision, row, toggle_inspect,
};
use crate::design_live_routes::helpers::text_of;
use crate::design_live_styles::helpers::{
    audit_names, canvas, chat_id, design_md_is_watched, invoke, link_node_modules, on_big_stack, open_design_chat,
    options, page_eval, page_text, repository_root, saved_canvas, saved_frames, saves_are_watched, texts_in, turn,
    use_real_engine, wait_page_text,
};

const BUTTON_CARDS: [&str; 8] =
    ["Primary", "Secondary", "Danger", "Ghost", "Disabled", "Loading", "Large", "ExtraSmall"];

/// Boards of separate apps all ask for Vite's default port first, and two that probe it at the
/// same moment both get it, so tests that run a board take turns, as the TS spec's do.
fn one_board_at_a_time() -> MutexGuard<'static, ()> {
    static BOARDS: Mutex<()> = Mutex::new(());
    BOARDS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create folder");
    for entry in std::fs::read_dir(from).expect("read fixture") {
        let entry = entry.expect("fixture entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy fixture file");
        }
    }
}

fn seed_components(workspace: &Path) {
    copy_tree(&repository_root().join("tests/fixtures/design-live-components"), workspace);
    link_node_modules(workspace);
    std::fs::write(workspace.join(".env"), "SECRET_TOKEN=must-not-leak-to-board\n").expect("seed .env");
}

fn run_card(app: &AppHarness) -> Option<Node> {
    app.all("group").into_iter().find(|g| g.name().is_some_and(|n| n.starts_with("Run ") && n.ends_with(" app?")))
}

/// `expect.poll` against discovery, servers and watchers. A timeout says what the picker, the
/// board and the canvas were doing.
#[track_caller]
pub(crate) fn poll_until(app: &mut AppHarness, seconds: u64, what: &str, pred: impl Fn(&AppHarness) -> bool) {
    let mut watch = RealWait::start();
    while !pred(app) {
        if watch.passed(Duration::from_secs(seconds)) {
            let pane = &app.state().design_pane;
            let picker = &pane.shell.toolbar.picker;
            let frames: Vec<_> = saved_frames(app).iter().map(|f| format!("{} {}", f["kind"], f["title"])).collect();
            panic!(
                "timed out after {seconds} s waiting for {what}\npicker: open {} loading {} busy {} problem {:?}\n\
                 board: {:?}\nsaved frames: {frames:?}\nshown frames: {:?}\ngroups: {:?}\nselection: {:?} entered: {:?} focus: {:?}\ntoasts: {:?}\nunder each frame's centre: {:#?}\nsync: {:?}",
                picker.open,
                picker.loading,
                picker.busy,
                picker.problem,
                app.state().services.design.board_servers.status_of(&workspace_id(app), "."),
                pane.shell.shown_doc().map(|d| d.frames.iter().map(|f| f.title.clone()).collect::<Vec<_>>()),
                canvas(app).map(|c| {
                    app.within(&c.info.path, "group")
                        .iter()
                        .filter_map(|g| g.name().map(str::to_owned))
                        .collect::<Vec<_>>()
                }),
                pane.shell.selection,
                pane.shell.entered,
                app.h.focused(),
                app.state().live_toasts(),
                canvas(app).map(|c| {
                    app.within(&c.info.path, "group")
                        .iter()
                        .filter(|g| g.name().is_some())
                        .map(|g| {
                            let (x, y) = g.center();
                            let hit = app.h.rt.element_at_with(x, y, rune::Pick::new().interactive(true));
                            (g.info.path.clone(), g.info.rect, (x, y), hit.map(|h| h.path().to_owned()))
                        })
                        .collect::<Vec<_>>()
                }),
                {
                    let view = pane.shell.sync.view();
                    (view.status, view.doc.is_some(), pane.shell.mounted, pane.shell.hidden)
                },
            );
        }
        watch.round(app);
    }
}

/// The id of the frame whose canvas node holds `node`.
fn frame_id(node: &Node) -> Option<&str> {
    node.info.path.split('/').find_map(|part| part.strip_prefix("frame-node-"))
}

/// The canvas node of the frame titled `title`. The page inside a frame is a group of the same
/// name, so the frame is found by its id.
pub(crate) fn frame(app: &AppHarness, title: &str) -> Option<Node> {
    let canvas = canvas(app)?;
    let groups = app.within(&canvas.info.path, "group");
    let id = groups.iter().find(|g| g.name() == Some(title)).and_then(frame_id)?;
    app.h.by_key(&format!("frame-node-{id}"))
}

/// Clicks the named control inside `inside` once it takes clicks, as Playwright's `click` waits.
#[track_caller]
pub(crate) fn click_in(app: &mut AppHarness, inside: &Node, role: &str, name: &str) {
    let path = inside.info.path.clone();
    let find = |a: &AppHarness| {
        a.within(&path, role).into_iter().find(|n| n.name() == Some(name)).filter(|node| a.hittable(node))
    };
    app.wait_until(&format!("the {role} {name} to take clicks"), |a| find(a).is_some());
    let node = find(app).expect("a control that takes clicks");
    app.h.click_node(&node);
    app.pump();
}

/// `openComponentsChat`: design mode on, with the app's own dev server declined.
fn open_components_chat(app: &mut AppHarness, title: &str) {
    open_design_chat(app, title);
    poll_until(app, 20, "the Run app card", |a| run_card(a).is_some());
    let card = run_card(app).expect("the Run app card");
    click_in(app, &card, "button", "Not now");
    app.wait_until("the Run app card to close", |a| run_card(a).is_none());
}

fn open_component_picker(app: &mut AppHarness) {
    app.click_button("Add");
    app.click_role("menuitem", "Component cards…");
    app.wait_until("the picker", |a| a.role("dialog", "Add component cards").is_some());
}

fn pick_component(app: &mut AppHarness, option: &str) {
    open_component_picker(app);
    poll_until(app, 15, "the discovered cards", |a| a.role("option", option).is_some());
    app.click_role("option", option);
    app.click_key(PICKER_CONFIRM_KEY);
}

/// `[data-consent-kind="board"]`: the waiting board request's id and card.
fn board_consent(app: &AppHarness) -> Option<(String, Node)> {
    let id = app
        .state()
        .design_pane
        .app_consent_store
        .waiting_for(app.state().open_chat_id())
        .into_iter()
        .find(|r| matches!(r, DesignAppConsentRequest::Board(_)))
        .map(|r| r.request_id().to_owned())?;
    let card = app.h.by_key(&consent_card_key(&id))?;
    Some((id, card))
}

fn workspace_id(app: &AppHarness) -> String {
    app.state().design_pane.shell.workspace_id.clone()
}

fn board_phase(app: &AppHarness) -> Option<DesignAppPhase> {
    app.state().services.design.board_servers.status_of(&workspace_id(app), ".").map(|b| b.phase)
}

/// Allows the waiting board and returns its loopback port once it runs.
fn allow_board(app: &mut AppHarness) -> u16 {
    poll_until(app, 20, "the board consent card", |a| board_consent(a).is_some());
    let (_, card) = board_consent(app).expect("the board consent card");
    click_in(app, &card, "button", "Allow");
    poll_until(app, 60, "the running board", |a| board_phase(a) == Some(DesignAppPhase::Running));
    let board = app.state().services.design.board_servers.status_of(&workspace_id(app), ".").expect("the board");
    let port = board.port.expect("the board's port");
    assert_eq!(board.origin, Some(format!("http://127.0.0.1:{port}")));
    // The first board of a run opens the watch of its app's files again.
    saves_are_watched(app);
    port
}

fn component_frames(app: &AppHarness, file: &str) -> Vec<Value> {
    saved_frames(app).into_iter().filter(|f| f["kind"] == "component" && f["componentFile"] == file).collect()
}

/// Clicks a point of the frame `title` that no control or other layer covers, and waits for the
/// frame to be selected. A zoomed-out card's centre can sit under its own header buttons.
pub(crate) fn select_frame(app: &mut AppHarness, title: &str) {
    let spot = |a: &AppHarness| {
        let node = frame(a, title)?;
        let [x, y, w, h] = node.info.rect;
        (1..20)
            .rev()
            .map(|step| (x + w / 2.0, y + h * step as f32 / 20.0))
            .find(|&(px, py)| {
                a.h.rt
                    .element_at_with(px, py, rune::Pick::new().interactive(true))
                    .is_some_and(|hit| hit.path() == node.info.path)
            })
            .map(|at| (node, at))
    };
    poll_until(app, 10, &format!("{title} to take clicks"), |a| spot(a).is_some());
    let (node, (x, y)) = spot(app).expect("a clear point of the frame");
    app.h.click_at(x, y);
    app.pump();
    let id = frame_id(&node).expect("the frame's id").to_owned();
    poll_until(app, 10, &format!("{title} selected"), |a| {
        let selection = &a.state().design_pane.shell.selection;
        selection.len() == 1 && selection.contains(&id)
    });
}

fn select_and_delete(app: &mut AppHarness, title: &str) {
    select_frame(app, title);
    app.press("Backspace");
    poll_until(app, 10, &format!("{title} to leave the canvas"), |a| frame(a, title).is_none());
}

/// A loopback `GET`: the status line's code and the whole answer.
pub(crate) fn http_get(port: u16, path: &str) -> (u16, String) {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect to the server");
    write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").expect("request");
    let mut bytes = Vec::new();
    // A server that stops itself may reset the socket after answering.
    drop(stream.read_to_end(&mut bytes));
    let answer = String::from_utf8_lossy(&bytes).into_owned();
    let status = answer.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    (status, answer)
}

/// ts: Scenario F: Kill switch AIDEN_DESIGN_LIVE=0 preserves stored cards as Live apps are off and hides Component cards…
#[test]
fn scenario_f_kill_switch_preserves_stored_cards_and_hides_component_cards() {
    on_big_stack(|| {
        let mut app = AppHarness::launch(options());
        seed_components(app.workspace_dir());
        open_components_chat(&mut app, "Kill switch components");

        // Place a card while live is on.
        pick_component(&mut app, "Primary");
        poll_until(&mut app, 15, "the Primary card", |a| frame(a, "Primary").is_some());
        poll_until(&mut app, 20, "the board consent card", |a| board_consent(a).is_some());
        let (_, card) = board_consent(&app).expect("the board consent card");
        click_in(&mut app, &card, "button", "Not now");
        poll_until(&mut app, 10, "the saved card", |a| {
            saved_frames(a).iter().any(|f| f["kind"] == "component" && f["title"] == "Primary")
        });

        // Relaunch with AIDEN_DESIGN_LIVE=0.
        let mut env = app.options().env_vars.clone();
        env.push(("AIDEN_DESIGN_LIVE".to_owned(), "0".to_owned()));
        let chat = chat_id(&app);
        let mut app = app.relaunch_with_env(env);
        app.resize((1440.0, 900.0));
        poll_until(&mut app, 20, "the design canvas", |a| canvas(a).is_some());
        poll_until(&mut app, 15, "the Primary card", |a| frame(a, "Primary").is_some());
        let primary = frame(&app, "Primary").expect("the Primary card");
        assert!(texts_in(&app, &primary).iter().any(|t| t == "Live apps are off"));
        let nodes = &app.state().design_pane.shell.component_nodes;
        assert!(!nodes.is_empty(), "the stored card is on the canvas");
        assert!(nodes.values().all(|n| n.iframe().is_none()), "no card mounts a page");

        // Add ▸ Component cards… is absent.
        app.click_button("Add");
        app.wait_until("the Add menu", |a| a.role("menu", "Add").is_some());
        let menu = app.role("menu", "Add").expect("the Add menu");
        let items = texts_in(&app, &menu);
        assert!(!items.iter().any(|t| t.contains("Component cards")), "{items:?}");

        // No board process. The spec reads `designApp:boardStatus:get`; this app has no such channel
        // (its canvas reads the board servers directly), so the refusal is the one its board
        // actions give.
        let refused = {
            let ipc = app.state().design_pane.ipc().borrow();
            ipc.restart_board(&chat, &workspace_id(&app), ".").expect("the board answers")
        };
        let problem = refused.problem.expect("a refusal");
        assert_eq!(design_app_problem_message(&problem, false), "Live apps are not available.");
        assert_ne!(refused.phase, DesignAppPhase::Running);
        assert_eq!(refused.port, None);
    });
}

const BUTTON: &str = "[data-testid=\"fixture-button\"]";
const SNAPSHOT_SECONDS: u64 = 30;

/// A window over a seeded component app, its cards run by the real browser engine.
fn launch_components(title: &str) -> AppHarness {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    seed_components(app.workspace_dir());
    open_components_chat(&mut app, title);
    app
}

/// Removes the stopped `/` app frame that design mode opens with, if it does.
fn remove_root_frame(app: &mut AppHarness) {
    poll_until(app, 10, "the entry canvas to be saved", |a| saved_canvas(a).is_some());
    if saved_frames(app).iter().any(|f| f["kind"] == "app") {
        poll_until(app, 10, "the / frame", |a| frame(a, "/").is_some());
        select_and_delete(app, "/");
    }
}

/// The id of the card titled `title`.
fn card(app: &AppHarness, title: &str) -> Option<String> {
    frame_id(&frame(app, title)?).map(str::to_owned)
}

fn board(app: &AppHarness) -> Option<DesignBoardStatus> {
    app.state().services.design.board_servers.status_of(&workspace_id(app), ".")
}

/// Whether the page inside the card has an element for `selector`.
fn has(app: &AppHarness, id: &str, selector: &str) -> bool {
    page_eval(app, id, &format!("document.querySelector({}) !== null", json!(selector))) == Some(Value::Bool(true))
}

/// The address of everything the card's page loaded from another origin than its board's.
fn loaded_elsewhere(app: &AppHarness, id: &str) -> Value {
    let expression = "performance.getEntriesByType('resource')
        .filter((r) => r.responseStatus > 0 && !r.name.startsWith(location.origin) && !r.name.startsWith('data:'))
        .map((r) => r.name)";
    page_eval(app, id, expression).expect("the page's requests")
}

fn mounted(app: &AppHarness, id: &str) -> bool {
    app.state().design_pane.shell.component_nodes.get(id).is_some_and(|n| n.iframe().is_some())
}

/// The picture an off-live card shows, as the data URL it was captured to.
fn snapshot(app: &AppHarness, title: &str) -> Option<String> {
    let id = card(app, title)?;
    let frame = frame(app, title)?;
    let shown = format!("{}/", frame.info.path);
    let drawn =
        app.h.elements().into_iter().any(|e| {
            e.path.starts_with(&shown) && e.key.as_deref().is_some_and(|k| k.ends_with("-component-snapshot"))
        });
    let node = app.state().design_pane.shell.component_nodes.get(&id)?;
    let src = node.off_live_snapshot_img()?.src;
    (drawn && node.iframe().is_none() && src.starts_with("data:image/png;base64,")).then_some(src)
}

/// What each Button card shows.
#[derive(Debug, Default)]
struct CardStates {
    live: Vec<&'static str>,
    off_live: Vec<&'static str>,
    snapshots: usize,
}

impl CardStates {
    fn counts(&self) -> (usize, usize, usize) {
        (self.live.len(), self.off_live.len(), self.snapshots)
    }
}

fn card_states(app: &AppHarness) -> CardStates {
    let mut states = CardStates::default();
    for title in BUTTON_CARDS {
        let Some(id) = card(app, title) else { continue };
        if mounted(app, &id) {
            if has(app, &id, "[data-setup-wrapper=\"v1\"]") && has(app, &id, BUTTON) {
                states.live.push(title);
            }
            continue;
        }
        let pictured = snapshot(app, title).is_some();
        let not_live = frame(app, title).is_some_and(|f| texts_in(app, &f).iter().any(|t| t.contains("Not live")));
        if pictured || not_live {
            states.off_live.push(title);
        }
        if pictured && !not_live {
            states.snapshots += 1;
        }
    }
    states
}

struct Picture {
    /// The colour just inside the top left corner.
    inset: [u8; 3],
    pixels: Vec<[u8; 3]>,
}

fn picture(src: &str) -> Picture {
    let data = src.strip_prefix("data:image/png;base64,").expect("a PNG data URL");
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).expect("base64");
    let image = image::load_from_memory(&bytes).expect("a PNG").to_rgb8();
    let (x, y) = (8.min(image.width() - 1), 8.min(image.height() - 1));
    Picture { inset: image.get_pixel(x, y).0, pixels: image.pixels().map(|p| p.0).collect() }
}

fn close(a: [u8; 3], b: [u8; 3], tolerance: u8) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= tolerance)
}

impl Picture {
    /// Something is drawn over the card's own background, and that background is `color`.
    fn shows_on(&self, color: [u8; 3]) -> bool {
        close(self.inset, color, 10) && self.pixels.iter().any(|p| !close(*p, self.inset, 10))
    }

    fn has(&self, color: [u8; 3]) -> bool {
        self.pixels.iter().any(|p| close(*p, color, 14))
    }
}

/// Waits for an off-live picture of the card that `accept`s, and gives it.
#[track_caller]
fn wait_snapshot(app: &mut AppHarness, title: &str, what: &str, accept: impl Fn(&str) -> bool) -> String {
    let found = |a: &AppHarness| snapshot(a, title).filter(|src| accept(src));
    poll_until(app, SNAPSHOT_SECONDS, &format!("{title}'s picture: {what}"), |a| found(a).is_some());
    found(app).expect("the picture")
}

/// `patchCanvasFrames`: new sizes for these cards on the saved canvas, as another window saves it.
fn resize_cards(app: &mut AppHarness, sizes: &BTreeMap<&str, (u32, u32, f64, u32, u32)>) {
    let saved = |a: &AppHarness| {
        let sync = &a.state().design_pane.shell.sync;
        !sync.design_dirty() && !sync.design_saving()
    };
    poll_until(app, 15, "the canvas's own saves", saved);
    let (chat, workspace) = (chat_id(app), workspace_id(app));
    let mut doc = invoke(app, "designCanvas:get", vec![json!(chat)]);
    let before = doc["revision"].as_i64().expect("revision");
    for frame in doc["frames"].as_array_mut().expect("frames") {
        let Some(&(width, height, scale, w, h)) = frame["title"].as_str().and_then(|t| sizes.get(t)) else { continue };
        frame["viewport"] = json!({ "width": width, "height": height });
        frame["scale"] = json!(scale);
        frame["w"] = json!(w);
        frame["h"] = json!(h);
    }
    let arguments = vec![json!(chat), doc, json!(before), json!({ "workspaceId": workspace })];
    assert_eq!(invoke(app, "designCanvas:save", arguments)["ok"], json!(true));
    poll_until(app, 15, "the resized cards", |a| {
        revision(a) > Some(before) && a.state().design_pane.shell.toolbar.doc.revision as i64 > before
    });
    app.click_button("Fit to screen");
}

const LIGHT: [u8; 3] = [219, 234, 254];
const NARROW: [u8; 3] = [254, 243, 199];
const WIDE: [u8; 3] = [237, 233, 254];
const DARK: [u8; 3] = [17, 24, 39];

/// ts: Scenarios A & G: Discovery, consent, 6-live cap, offscreen snapshots (6c), zero repo cache writes, accessibility, and theme screenshots
#[test]
fn scenarios_a_and_g_every_button_card_is_live_or_pictured() {
    let _turn = one_board_at_a_time();
    on_big_stack(every_button_card);
}

fn every_button_card() {
    let mut app = launch_components("Design button components");
    let workspace = app.workspace_dir().to_path_buf();
    let cache_before = vite_cache(&workspace);
    assert_eq!(board_phase(&app), None, "entering design mode starts no board");
    assert!(board_consent(&app).is_none());
    remove_root_frame(&mut app);

    open_component_picker(&mut app);
    poll_until(&mut app, 15, "the whole-file option", |a| a.role("option", "Add all 8 cards · Button").is_some());
    let picker = app.role("dialog", "Add component cards").and_then(|d| d.info.key).expect("the picker's key");
    assert_eq!(audit_names(&app, &picker), Vec::<String>::new());
    app.click_button("Add 8 cards");
    poll_until(&mut app, 20, "the board consent card", |a| board_consent(a).is_some());
    let (id, _) = board_consent(&app).expect("the board consent card");
    app.wait_until("Not now to take focus", |a| a.h.focused().as_deref() == Some(&*consent_not_now_key(&id)));
    assert_eq!(audit_names(&app, &consent_card_key(&id)), Vec::<String>::new());

    let port = allow_board(&mut app);
    app.wait_until("the chip to name the board", |a| {
        a.all("button").iter().any(|b| {
            b.name().is_some_and(|n| n.starts_with("Live app:"))
                && texts_in(a, b).iter().any(|t| t.contains(&format!("Board · :{port}")))
        })
    });

    // All eight cards are in view: six live, two not, which then show their offscreen pictures.
    app.click_button("Fit to screen");
    for title in BUTTON_CARDS {
        assert!(frame(&app, title).is_some(), "the {title} card is on the canvas");
    }
    poll_until(&mut app, 60, "six live cards and two that aren't", |a| {
        let (live, off_live, _) = card_states(a).counts();
        (live, off_live) == (6, 2)
    });
    poll_until(&mut app, SNAPSHOT_SECONDS, "both pictures", |a| card_states(a).counts() == (6, 2, 2));

    pictures_follow_size_and_look(&mut app);
    live_cards_open_and_pictured_ones_go_live(&mut app);

    // No cache in the workspace. `node_modules` links to the repository's, where another run may
    // have left one: this run neither makes nor touches it.
    assert!(!workspace.join(".vite-cache").exists());
    assert_eq!(vite_cache(&workspace), cache_before, "node_modules/.vite");
    assert_eq!(http_get(port, "/.env").0, 403);
}

/// Vite's own cache folder as it stands: when it was last changed, or None without one.
fn vite_cache(workspace: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(workspace.join("node_modules/.vite")).and_then(|meta| meta.modified()).ok()
}

/// A picture is taken at the card's own viewport, in Aiden's look, and again after a save.
fn pictures_follow_size_and_look(app: &mut AppHarness) {
    // The two smallest cards are the ones that aren't live.
    let sizes = [("Large", (480, 200, 0.4, 192, 116)), ("ExtraSmall", (260, 140, 0.7, 182, 134))];
    resize_cards(app, &sizes.into());
    let large = wait_snapshot(app, "Large", "the middle width's blue", |src| picture(src).shows_on(LIGHT));
    let narrow = wait_snapshot(app, "ExtraSmall", "the narrow yellow", |src| picture(src).shows_on(NARROW));
    assert_ne!(large, narrow);
    resize_cards(app, &[("ExtraSmall", (1600, 900, 0.1, 160, 126))].into());
    wait_snapshot(app, "ExtraSmall", "the wide violet", |src| src != narrow && picture(src).shows_on(WIDE));

    // Dark: both a live card and an off-live card's picture follow.
    let live = card_states(app).live[0];
    let live = card(app, live).expect("a live card");
    let original = app.state().appearance.clone();
    let mut dark = original.clone();
    dark.mode = AppearanceMode::Dark;
    preview(app, &dark);
    poll_until(app, 15, "the live card in dark", |a| has(a, &live, "[data-color-scheme=\"dark\"]"));
    wait_snapshot(app, "Large", "the dark look", |src| src != large && picture(src).shows_on(DARK));
    preview(app, &original);
    let before_save = wait_snapshot(app, "Large", "the light look again", |src| picture(src).shows_on(LIGHT));

    // A save refreshes the picture.
    edit(app, "src/components/Button.tsx", "#2563eb", "#16a34a");
    wait_snapshot(app, "Large", "the saved green", |src| src != before_save && picture(src).has([22, 163, 74]));
    assert_eq!(audit_names(app, CANVAS_REGION_KEY), Vec::<String>::new());
    for title in card_states(app).live {
        let id = card(app, title).expect("a live card");
        assert_eq!(loaded_elsewhere(app, &id), json!([]), "{title}");
    }
}

/// A live card starts inert, Enter enters it and Esc leaves; a click on a pictured card makes it live.
fn live_cards_open_and_pictured_ones_go_live(app: &mut AppHarness) {
    let states = card_states(app);
    let (title, pictured) = (states.live[0], states.off_live[0]);
    let id = card(app, title).expect("a live card");
    let entered = |a: &AppHarness| a.state().design_pane.shell.entered.clone();
    assert_eq!(page_inert(app, &id), Some(true));
    assert_ne!(entered(app).as_deref(), Some(&*id));
    select_frame(app, title);
    app.press("Enter");
    app.wait_until("the card entered", |a| page_inert(a, &id) == Some(false));
    assert_eq!(entered(app).as_deref(), Some(&*id));
    app.press("Escape");
    app.wait_until("the card left", |a| page_inert(a, &id) == Some(true));

    poll_until(app, 10, "the card's picture", |a| snapshot(a, pictured).is_some());
    select_frame(app, pictured);
    let id = card(app, pictured).expect("the pictured card");
    poll_until(app, 20, "the card to go live", |a| {
        mounted(a, &id) && has(a, &id, "[data-setup-wrapper=\"v1\"]") && has(a, &id, BUTTON)
    });
}

/// Replaces `from` in a file of the workspace's copy of the fixture.
fn edit(app: &AppHarness, path: &str, from: &str, to: &str) {
    let file = app.workspace_dir().join(path);
    let before = std::fs::read_to_string(&file).expect("read the file");
    assert!(before.contains(from), "the edit applies");
    std::fs::write(file, before.replace(from, to)).expect("write the file");
}

fn updated_dot(app: &AppHarness, title: &str) -> Option<Node> {
    let frame = frame(app, title)?;
    app.within(&frame.info.path, "button").into_iter().find(|b| b.name() == Some("Updated"))
}

/// ts: Scenario B: HMR updates, setup HMR, Inspect, Code tab, Error card, and localhost containment
#[test]
fn scenario_b_hmr_inspect_code_error_card_and_containment() {
    let _turn = one_board_at_a_time();
    on_big_stack(updates_and_errors);
}

fn updates_and_errors() {
    let mut app = launch_components("Inspect and HMR components");
    pick_component(&mut app, "Primary");
    allow_board(&mut app);
    for option in ["ExternalFetch", "ThrowingCard"] {
        pick_component(&mut app, option);
        poll_until(&mut app, 15, option, |a| frame(a, option).is_some());
    }
    app.click_button("Fit to screen");
    let primary = card(&app, "Primary").expect("the Primary card");
    wait_page_text(&mut app, &primary, BUTTON, "Don't click", 30);

    // Localhost containment: ExternalFetch is blocked and its card says so.
    let external = card(&app, "ExternalFetch").expect("the ExternalFetch card");
    wait_page_text(&mut app, &external, "[data-testid=\"fetch-status\"]", "blocked", 20);
    poll_until(&mut app, 10, "the blocked badge", |a| {
        let Some(card) = frame(a, "ExternalFetch") else { return false };
        a.within(&card.info.path, "button").iter().any(|b| b.name().is_some_and(|n| n.contains("1 blocked")))
    });
    assert_eq!(loaded_elsewhere(&app, &external), json!([]));

    // ThrowingCard shows an error card.
    poll_until(&mut app, 20, "Fix with Aiden", |a| {
        let Some(card) = frame(a, "ThrowingCard") else { return false };
        a.within(&card.info.path, "button").iter().any(|b| b.name() == Some("Fix with Aiden"))
    });

    // A save of the component updates Primary live and lights its dot, which a press puts out.
    let marked = "data-testid=\"fixture-button\" data-hmr=\"updated\"";
    edit(&app, "src/components/Button.tsx", "data-testid=\"fixture-button\"", marked);
    poll_until(&mut app, 20, "the hot update", |a| has(a, &primary, &format!("{BUTTON}[data-hmr=\"updated\"]")));
    poll_until(&mut app, 10, "the Updated dot", |a| updated_dot(a, "Primary").is_some());
    let dot = updated_dot(&app, "Primary").expect("the dot");
    app.h.click_node(&dot);
    app.wait_until("the dot to go", |a| updated_dot(a, "Primary").is_none());
    edit(&app, ".aiden/canvas/setup.tsx", "data-setup-wrapper=\"v1\"", "data-setup-wrapper=\"v2\"");
    poll_until(&mut app, 20, "the setup's update", |a| has(a, &primary, "[data-setup-wrapper=\"v2\"]"));
    poll_until(&mut app, 10, "the dot again", |a| updated_dot(a, "Primary").is_some());

    // The Code tab shows the card's file when Primary is selected.
    select_frame(&mut app, "Primary");
    if app.button("Show side panel").is_some() {
        app.click_button("Show side panel");
    }
    app.click_role("radio", "Code");
    poll_until(&mut app, 10, "the card's file", |a| a.has_text_containing("src/components/Button.canvas.tsx"));
    poll_until(&mut app, 10, "its code", |a| {
        let elements = a.h.elements();
        let code: Vec<_> =
            elements.iter().filter(|e| e.label.as_deref() == Some("Code") && e.role != "radio").collect();
        code.iter().any(|c| {
            let inside = format!("{}/", c.path);
            elements
                .iter()
                .filter(|e| e.path == c.path || e.path.starts_with(&inside))
                .any(|e| e.text.as_deref().is_some_and(|t| t.contains("export function Primary")))
        })
    });

    // With the panel out of the way, Inspect finds the component and its file.
    if app.button("Hide side panel").is_some() {
        app.click_button("Hide side panel");
    }
    app.click_button("Fit to screen");
    toggle_inspect(&mut app, true);
    let at = middle(&app, &primary, BUTTON);
    click_at(&mut app, at);
    poll_until(&mut app, 10, "the inspector", |a| inspector(a).is_some() && !row(a, "Size").is_empty());
    poll_until(&mut app, 10, "the component and its file", |a| {
        inspector(a).is_some_and(|d| {
            let shown = format!("{:?} {}", d.name(), text_of(a, &d));
            shown.contains("Button") && shown.contains("src/components/Button.tsx")
        })
    });
}

/// ts: Scenario E: Agent flow (components discovery, write auto-place, removal persistence, undo/redo, design_inspect)
#[test]
fn scenario_e_cards_aiden_writes_are_placed_and_a_removed_card_stays_removed() {
    let _turn = one_board_at_a_time();
    on_big_stack(cards_aiden_writes);
}

fn cards_aiden_writes() {
    const BADGE: &str = "[data-testid=\"badge-default\"]";
    let mut app = launch_components("Agent component cards flow");
    let badge = [
        r#"export const meta = { title: "Badge", width: 220, height: 120 };"#,
        r#"export function Default() { return <span data-testid="badge-default">New</span>; }"#,
        r#"export function Subtle() { return <span data-testid="badge-subtle">Draft</span>; }"#,
        "",
    ]
    .join("\n");
    turn(
        &mut app,
        "Discover components and write Badge.canvas.tsx",
        &[
            ("design_app", json!({ "action": "components" })),
            ("write_file", json!({ "path": "src/components/Badge.canvas.tsx", "content": badge })),
        ],
    );
    poll_until(&mut app, 15, "the placed cards", |a| frame(a, "Default").is_some() && frame(a, "Subtle").is_some());

    let default = frame(&app, "Default").expect("the Default card");
    click_in(&mut app, &default, "button", "Start board");
    allow_board(&mut app);
    app.click_button("Fit to screen");
    let id = card(&app, "Default").expect("the Default card");
    wait_page_text(&mut app, &id, BADGE, "New", 30);

    select_and_delete(&mut app, "Subtle");
    poll_until(&mut app, 10, "the removal to be saved", |a| {
        saved_canvas(a).is_some_and(|doc| {
            doc["removedComponentCards"].as_array().is_some_and(|keys| {
                keys.iter().filter_map(Value::as_str).any(|k| k.contains("Badge.canvas.tsx") && k.contains("Subtle"))
            })
        })
    });
    app.press("mod+z");
    poll_until(&mut app, 10, "undo to restore Subtle", |a| frame(a, "Subtle").is_some());
    app.press("mod+shift+z");
    poll_until(&mut app, 10, "redo to remove Subtle", |a| frame(a, "Subtle").is_none());

    // An edit of the file on disk updates the card and does not place the removed one again.
    edit(&app, "src/components/Badge.canvas.tsx", "New", "Updated");
    wait_page_text(&mut app, &id, BADGE, "Updated", 20);
    assert!(frame(&app, "Subtle").is_none(), "a removed card is not placed again");

    // Nor does Aiden's own edit of it.
    turn(
        &mut app,
        "Reword the badge",
        &[(
            "write_file",
            json!({ "path": "src/components/Badge.canvas.tsx", "content": badge.replace("New", "Updated") }),
        )],
    );
    assert!(frame(&app, "Default").is_some());
    assert!(frame(&app, "Subtle").is_none(), "a removed card is not placed again");

    let arguments = json!({ "frameId": id, "selector": BADGE });
    let read = answer(&mut app, "Inspect the Default badge card", "design_inspect", arguments);
    assert!(read.contains(&format!("Frame {id}")) && read.contains("Updated"), "{read}");
}

const LINKED_DESIGN_MD: &str = r##"---
version: alpha
name: Button System
description: Phase 6b Scenario C DESIGN.md with component links.
colors:
  primary: "#1A1C1E"
typography:
  body:
    fontFamily: sans-serif
    fontSize: 16px
    lineHeight: "1.5"
rounded:
  md: 8px
spacing:
  md: 16px
components:
  button:
    backgroundColor: "{colors.primary}"
---

## Overview

Buttons for the fixture app.

## Components

Primary button cards live in @src/components/Button.canvas.tsx.
Upcoming badge cards live in @src/components/Missing.canvas.tsx.

## Do's and Don'ts

- Do keep button labels concise.
"##;

/// The Styles frame's own region.
fn styles_region(app: &AppHarness) -> Option<Node> {
    app.starting_with("region", "Styles for ")
}

fn styles_say(app: &AppHarness, text: &str) -> usize {
    styles_region(app).map_or(0, |r| texts_in(app, &r).iter().filter(|t| t.contains(text)).count())
}

fn styles_buttons(app: &AppHarness) -> Vec<Node> {
    styles_region(app).map(|r| app.within(&r.info.path, "button")).unwrap_or_default()
}

fn card_link(app: &AppHarness, label: &str) -> Option<Node> {
    styles_buttons(app)
        .into_iter()
        .find(|b| b.name().is_some_and(|n| n.starts_with(&format!("{label} for ")) && n.ends_with("Button.canvas.tsx")))
}

/// ts: Scenario C (6b): DESIGN.md component links show live File not found -> Show cards flip, place & start board, then Focus cards
#[test]
fn scenario_c_design_md_component_links_follow_their_files_and_place_cards_once() {
    let _turn = one_board_at_a_time();
    on_big_stack(component_links);
}

fn component_links() {
    const FILE: &str = "src/components/Button.canvas.tsx";
    let mut app = launch_components("Styles component links");
    std::fs::write(app.workspace_dir().join("DESIGN.md"), LINKED_DESIGN_MD).expect("seed DESIGN.md");
    remove_root_frame(&mut app);

    app.click_button("Add");
    app.click_role("menuitem", "Styles frame");
    poll_until(&mut app, 15, "the Styles frame", |a| saved_frames(a).iter().any(|f| f["kind"] == "styles"));
    let styles = saved_frames(&app).into_iter().find(|f| f["kind"] == "styles").expect("the Styles frame");
    let styles = styles["title"].as_str().expect("title").to_owned();
    app.click_button("Fit to screen");

    // Not entered, the frame draws its links with nothing to press.
    poll_until(&mut app, 15, "the component links", |a| {
        styles_say(a, FILE) > 0 && styles_say(a, "Show cards") == 1 && styles_say(a, "File not found") == 1
    });
    assert_eq!(styles_buttons(&app).len(), 0);
    design_md_is_watched(&mut app);

    // Creating the missing file flips its link without an edit to DESIGN.md.
    std::fs::write(
        app.workspace_dir().join("src/components/Missing.canvas.tsx"),
        "export function Later() { return <span data-testid=\"later-card\">Later</span>; }\n",
    )
    .expect("write Missing.canvas.tsx");
    poll_until(&mut app, 15, "the link to find its file", |a| {
        styles_say(a, "Show cards") == 2 && styles_say(a, "File not found") == 0
    });
    assert_eq!(styles_say(&app, "Can't read file"), 0);

    let focus_inside = |a: &AppHarness| {
        let region = styles_region(a).map(|r| format!("{}/", r.info.path));
        region.is_some_and(|r| a.h.elements().iter().any(|e| e.focused && e.path.starts_with(&r)))
    };
    select_frame(&mut app, &styles);
    app.h.focus(CANVAS_REGION_KEY);
    app.press("Enter");
    app.wait_until("focus in the Styles frame", focus_inside);
    let region = styles_region(&app).and_then(|r| r.info.key).expect("the region's key");
    assert_eq!(audit_names(&app, &region), Vec::<String>::new());
    app.wait_until("Show cards", |a| card_link(a, "Show cards").is_some());
    let show = card_link(&app, "Show cards").and_then(|b| b.name().map(str::to_owned)).expect("Show cards");
    app.click_role("button", &show);
    allow_board(&mut app);

    // The new cards come into view by themselves, live.
    poll_until(&mut app, 30, "Primary live", |a| card(a, "Primary").is_some_and(|id| has(a, &id, BUTTON)));
    poll_until(&mut app, 10, "eight saved cards", |a| component_frames(a, FILE).len() == 8);

    // Back on the Styles frame, the same link now focuses those cards and adds none.
    app.click_button("Fit to screen");
    select_frame(&mut app, &styles);
    app.h.focus(CANVAS_REGION_KEY);
    app.press("shift+2");
    app.press("Enter");
    app.wait_until("focus in the Styles frame", focus_inside);
    app.wait_until("Focus cards", |a| card_link(a, "Focus cards").is_some());
    let focus = card_link(&app, "Focus cards").and_then(|b| b.name().map(str::to_owned)).expect("Focus cards");
    app.click_role("button", &focus);
    app.wait_until("the Styles frame left", |a| styles_buttons(a).is_empty());
    poll_until(&mut app, 20, "Primary live again", |a| card(a, "Primary").is_some_and(|id| has(a, &id, BUTTON)));
    let buttons: Vec<String> =
        component_frames(&app, FILE).iter().map(|f| f["id"].as_str().expect("id").to_owned()).collect();
    assert_eq!(buttons.len(), 8);
    app.wait_until("the Button cards selected", |a| {
        let selection = &a.state().design_pane.shell.selection;
        selection.len() == 8 && buttons.iter().all(|id| selection.contains(id))
    });
    let primary = card(&app, "Primary").expect("the Primary card");
    assert_eq!(loaded_elsewhere(&app, &primary), json!([]));
}

/// ts: consents and runs Next.js Hero.canvas.tsx via bundled Vite runtime without node_modules/next or external network
#[test]
fn scenario_d_a_next_app_runs_its_cards_from_the_bundled_vite_runtime_after_consent() {
    let _turn = one_board_at_a_time();
    on_big_stack(next_cards);
}

fn next_cards() {
    let root = repository_root();
    let modules = root.join("node_modules");
    let mut app =
        AppHarness::launch(options().with_env("AIDEN_E2E_DESIGN_BOARD_NODE_MODULES", &modules.to_string_lossy()));
    use_real_engine(&mut app);
    let workspace = app.workspace_dir().to_path_buf();
    copy_tree(&root.join("tests/fixtures/design-live-next-components"), &workspace);
    std::fs::create_dir_all(workspace.join("node_modules")).expect("node_modules");
    for package in ["react", "react-dom", "scheduler"] {
        std::os::unix::fs::symlink(modules.join(package), workspace.join("node_modules").join(package))
            .expect("link package");
    }
    std::fs::write(workspace.join(".env"), "NEXT_PUBLIC_FOO=secret-must-not-leak\n").expect("seed .env");
    open_components_chat(&mut app, "Design Next.js hero card");

    pick_component(&mut app, "HeroBanner");
    poll_until(&mut app, 20, "the board consent card", |a| board_consent(a).is_some());
    let (id, consent) = board_consent(&app).expect("the board consent card");
    app.wait_until("Not now to take focus", |a| a.h.focused().as_deref() == Some(&*consent_not_now_key(&id)));
    let copy = texts_in(&app, &consent).join("\n");
    for expected in [
        "npm ci --ignore-scripts --no-audit --no-fund",
        "vite 8.3.5",
        "@vitejs/plugin-react 6.0.3",
        "The packages' install scripts don't run.",
        "Saved once in Aiden's app data",
        "runs Aiden's bundled Vite with this app's component code, setup file and tsconfig paths",
    ] {
        assert!(copy.contains(expected), "the card says {expected:?}:\n{copy}");
    }
    assert!(!copy.contains("own Vite config"));
    assert_eq!(audit_names(&app, &consent_card_key(&id)), Vec::<String>::new());

    let port = allow_board(&mut app);
    assert_eq!(board(&app).expect("the board").runtime, DesignBoardRuntime::BundledVite);
    let spec = read_bundled_runner_spec(&root.join("resources/design-board-runner")).expect("the runner spec");
    let stamp = app
        .paths()
        .user_data
        .join("design-board-runtime")
        .join(format!("{}-e2e", spec.lock_hash))
        .join(".aiden-runtime-complete.json");
    let stamp: Value = serde_json::from_str(&std::fs::read_to_string(stamp).expect("the stamp")).expect("JSON");
    assert_eq!(stamp["version"], 1);
    assert_eq!(stamp["lockHash"], spec.lock_hash.as_str());
    assert_eq!(stamp["source"], "e2e");

    // The card renders with every Next.js shim, the tsconfig alias and none of the environment.
    app.click_button("Fit to screen");
    let hero = card(&app, "HeroBanner").expect("the HeroBanner card");
    poll_until(&mut app, 30, "the card's setup", |a| has(a, &hero, "[data-next-setup=\"v1\"]"));
    for (test_id, text) in [("alias-copy", "Next.js alias resolved"), ("nav-path", "/"), ("env-value", "unset")] {
        wait_page_text(&mut app, &hero, &format!("[data-testid=\"{test_id}\"]"), text, 10);
    }
    let font = page_eval(
        &app,
        &hero,
        "(() => { const e = document.querySelector('[data-testid=\"next-hero\"]'); return [e.className, getComputedStyle(e).fontFamily]; })()",
    )
    .expect("the hero's font");
    assert!(font.as_array().expect("two").iter().all(|v| v.as_str().is_some_and(|v| !v.is_empty())), "{font}");
    for image in ["img-string", "img-object"] {
        let loaded = format!(
            "(() => {{ const i = document.querySelector('[data-testid=\"{image}\"]'); return i.complete && i.naturalWidth > 0; }})()"
        );
        poll_until(&mut app, 15, image, |a| page_eval(a, &hero, &loaded) == Some(Value::Bool(true)));
    }

    // Entered, next/link updates React's state and stays on the card's page.
    enter(&mut app, "HeroBanner", &hero);
    page_eval(&app, &hero, "(document.querySelector('[data-testid=\"next-link\"]').click(), true)").expect("the click");
    wait_page_text(&mut app, &hero, "[data-testid=\"link-clicks\"]", "1", 10);
    assert_eq!(page_eval(&app, &hero, "location.pathname"), Some(json!("/__aiden/card")));
    app.press("Escape");
    app.wait_until("the card left", |a| page_inert(a, &hero) == Some(true));

    assert_eq!(http_get(port, "/.env").0, 403);
    for cache in [".vite-cache", "node_modules/.vite", ".next"] {
        assert!(!workspace.join(cache).exists(), "{cache} stays out of the workspace");
    }
    assert_eq!(loaded_elsewhere(&app, &hero), json!([]));
    assert_eq!(audit_names(&app, &format!("frame-node-{hero}")), Vec::<String>::new());
    assert!(page_text(&app, &hero, "[data-testid=\"next-hero\"]").is_some());
}
