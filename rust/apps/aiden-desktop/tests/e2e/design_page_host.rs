//! The pages inside the design canvas's live frames, run by the real browser engine: what the
//! app shows, hears and refuses once a File, App or Component frame holds a real document.
//! Every server is on loopback.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine};
use aiden_design_core::app_bridge_messages::AppBridgeCommand;
use aiden_design_core::inspect_values::InspectCommand;
use aiden_e2e::{AppHarness, Node};
use aiden_feature_design_mode::frame_helpers::frame_probe::{FrameCommand, FrameReply};

use crate::design_live_routes::helpers::{
    canvas_chord, frame_group, id_of, node, only_frame, origin, select_frame, text_of,
};
use crate::design_live_styles::helpers::{
    link_node_modules, on_big_stack, open_design_chat, open_live_chat, options, place_apps, poll_until,
    repository_root, seed_fixture, texts_in,
};

fn bundled_browser_engine() -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine`",
        path.display()
    );
    path
}

/// Draws the app's pages with the real engine from here on.
fn use_real_engine(app: &mut AppHarness) -> Arc<dyn BrowserEngine> {
    let engine: Arc<dyn BrowserEngine> =
        Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    let installed = Arc::clone(&engine);
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(installed));
    engine
}

/// A loopback server that remembers what pages ask it for, and answers with empty pages.
#[derive(Clone)]
struct Beacon {
    port: u16,
    heard: Arc<Mutex<Vec<String>>>,
}

impl Beacon {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&heard);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buffer = [0_u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                if let Some(path) = request.split_whitespace().nth(1) {
                    log.lock().expect("beacon").push(path.trim_start_matches('/').to_owned());
                }
                drop(stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"));
            }
        });
        Self { port, heard }
    }

    fn heard(&self, what: &str) -> bool {
        self.heard.lock().expect("beacon").iter().any(|line| line == what)
    }

    fn all(&self) -> Vec<String> {
        self.heard.lock().expect("beacon").clone()
    }
}

/// Waits for `pred`; a timeout says what the pages reported and what the frames show.
#[track_caller]
fn wait_for_page(app: &mut AppHarness, beacon: Option<&Beacon>, what: &str, pred: impl Fn(&AppHarness) -> bool) {
    let watch = aiden_e2e::Stopwatch::start();
    while !pred(app) {
        if watch.passed(std::time::Duration::from_secs(30)) {
            let shell = &app.state().design_pane.shell;
            let frames: BTreeMap<_, _> = shell
                .app_nodes
                .iter()
                .map(|(id, n)| (id, (n.iframe().map(|f| (f.src, f.loaded, f.hidden_visibility)), n.blocked_count)))
                .collect();
            panic!(
                "timed out waiting for {what}\npages said: {:?}\nhost: {:?}\nframes: {frames:#?}\ncanvas: {:?}",
                beacon.map(Beacon::all),
                app.state().design_pane.pages,
                crate::design_live_styles::helpers::canvas(app).map(|c| texts_in(app, &c)),
            );
        }
        app.pump();
        aiden_e2e::pause(std::time::Duration::from_millis(20));
    }
}

/// The colour in the middle of the frame's newest picture, as `[blue, green, red]`.
fn centre_colour(app: &AppHarness, frame_id: &str) -> Option<[u8; 3]> {
    let tab = app.state().design_pane.pages.tab_id(frame_id)?.to_owned();
    let frame = app.state().services.browser.engine().latest_frame(&tab)?;
    let at = ((frame.height / 2 * frame.width + frame.width / 2) * 4) as usize;
    frame.bgra.get(at..at + 3)?.try_into().ok()
}

/// The element the page draws in, below the frame's title row.
fn page_element(app: &AppHarness, frame_id: &str) -> Option<Node> {
    app.h.by_key(&format!("app-frame-iframe-{frame_id}"))
}

/// What the page's bridge answers to `command`.
#[track_caller]
fn ask(app: &mut AppHarness, frame_id: &str, command: FrameCommand) -> String {
    let probes = std::rc::Rc::clone(&app.state().design_pane.shell.stores.probes);
    let token = probes.borrow_mut().request_from_frame(frame_id, command, 60_000);
    let answer: std::cell::RefCell<Option<FrameReply>> = std::cell::RefCell::new(None);
    wait_for_page(app, None, "the page's answer", |_| {
        let resolved = probes.borrow_mut().take_resolution(token);
        resolved.is_some_and(|reply| {
            *answer.borrow_mut() = reply;
            true
        })
    });
    format!("{:?}", answer.into_inner().expect("an answer, not a timeout"))
}

fn inspect_root(app: &mut AppHarness, frame_id: &str) -> String {
    ask(app, frame_id, FrameCommand::Inspect(InspectCommand::InspectRoot { request_id: "root-1".to_owned() }))
}

/// Whether the file frame's header says the page is `height` tall.
fn page_is_tall(app: &AppHarness, frame_id: &str, height: u32) -> bool {
    let node = app.state().design_pane.shell.file_nodes.get(frame_id);
    node.is_some_and(|n| n.status_text().ends_with(&format!("× {height}")))
}

/// A page that says what happens to it: green all over, with one link of every kind.
fn telling_page(beacon: u16) -> String {
    format!(
        r##"<!doctype html><html><head><title>Telling</title><style>
html,body{{margin:0;height:100%}}
h1{{margin:0;width:200px;height:40px;font-size:20px}}
</style></head><body><h1 id="title">Telling</h1><script type="module" src="/src/telling.js"></script><script>
const say = (line) => fetch("http://127.0.0.1:{beacon}/" + line, {{ mode: "no-cors" }}).catch(() => {{}});
say("loaded");
say("framed-" + (window.parent !== window));
try {{ void window.parent.document.title; say("parent-open"); }} catch {{ say("parent-closed"); }}
fetch("https://outside.invalid/secret").then(() => say("outside-open"), () => say("outside-closed"));
const image = new Image();
image.onload = () => say("image-open");
image.onerror = () => say("image-closed");
image.src = "https://images.outside.invalid/x.png";
addEventListener("click", (event) => say("click-" + Math.round(event.clientX / innerWidth * 10) + "-" + Math.round(event.clientY / innerHeight * 10)));
addEventListener("keydown", (event) => say("key-" + event.key));
addEventListener("wheel", (event) => say("wheel-" + (event.deltaY > 0 ? "down" : "up")));
alert("hello");
say("after-alert");
</script></body></html>"##
    )
}

/// An app frame runs the dev server's page for real: it draws, talks to the canvas, takes the
/// pointer and keys only while entered, reloads what Vite changes, and stays on loopback.
#[test]
fn an_app_frame_runs_its_page_and_keeps_it_on_the_apps_own_machine() {
    on_big_stack(an_app_frame_runs_its_page);
}

fn an_app_frame_runs_its_page() {
    let beacon = Beacon::start();
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    seed_fixture(app.workspace_dir(), ".");
    let page = app.workspace_dir().join("public/telling.html");
    std::fs::create_dir_all(page.parent().expect("public")).expect("public folder");
    std::fs::write(&page, telling_page(beacon.port)).expect("the telling page");
    let css = app.workspace_dir().join("src/telling.css");
    std::fs::write(&css, "html, body { background: rgb(0, 160, 80); }").expect("the page's styles");
    std::fs::write(app.workspace_dir().join("src/telling.js"), "import \"./telling.css\";\n").expect("its module");
    open_live_chat(&mut app, "Design the pricing app");
    place_apps(&mut app, &[("Telling", "/telling.html")], "Put the telling page on the canvas.");
    let id = id_of(&only_frame(&mut app, "/telling.html"));

    // It loads, draws, and the canvas hears its bridge.
    wait_for_page(&mut app, Some(&beacon), "the page to load", |a| {
        a.state().design_pane.shell.app_nodes.get(&id).and_then(|n| n.iframe()).is_some_and(|f| f.loaded)
    });
    wait_for_page(&mut app, Some(&beacon), "the page's picture", |a| centre_colour(a, &id) == Some([80, 160, 0]));
    wait_for_page(&mut app, Some(&beacon), "the page's scripts", |_| beacon.heard("after-alert"));
    assert!(beacon.heard("framed-true"));
    assert!(beacon.heard("parent-closed"), "the page cannot read the document around it: {:?}", beacon.all());

    // An outside address is refused, counted on the frame, and never asked for.
    wait_for_page(&mut app, Some(&beacon), "the refused request", |a| {
        let shell = &a.state().design_pane.shell;
        beacon.heard("outside-closed")
            && beacon.heard("image-closed")
            && shell.app_nodes.get(&id).is_some_and(|n| n.blocked_hosts.iter().any(|h| h == "images.outside.invalid"))
    });
    wait_for_page(&mut app, Some(&beacon), "the suppressed dialog", |a| {
        a.state().design_pane.shell.app_nodes.get(&id).is_some_and(|n| !n.suppressed_dialogs.is_empty())
    });

    // The bridge answers inspect, measure and pick from the real document.
    let root = inspect_root(&mut app, &id);
    assert!(root.contains("title"), "{root}");
    let at = InspectCommand::InspectAt { request_id: "at-1".to_owned(), x: 20.0, y: 20.0 };
    let title = ask(&mut app, &id, FrameCommand::Inspect(at));
    assert!(title.contains("#title") && title.contains("w: 200.0, h: 40.0"), "{title}");
    // Measured from the title now selected, to the body around it.
    let measure = InspectCommand::MeasureAt { request_id: "measure-1".to_owned(), x: 20.0, y: 300.0 };
    let measured = ask(&mut app, &id, FrameCommand::Inspect(measure));
    assert!(measured.contains("contains: true") && measured.contains("w: 1280.0"), "{measured}");
    let pick = AppBridgeCommand::PickAt { request_id: "pick-1".to_owned(), x: 20.0, y: 20.0, wide: None };
    let picked = ask(&mut app, &id, FrameCommand::App(pick));
    assert!(picked.contains("#title"), "{picked}");

    // A saved style reaches the page through Vite's own socket, without a reload.
    std::fs::write(&css, "html, body { background: rgb(200, 40, 0); }").expect("save the styles");
    wait_for_page(&mut app, Some(&beacon), "the hot update", |a| centre_colour(a, &id) == Some([0, 40, 200]));
    assert_eq!(beacon.all().iter().filter(|line| *line == "loaded").count(), 1, "{:?}", beacon.all());

    // Not entered, it takes nothing; entered, the pointer and the keys are the page's.
    assert!(!beacon.all().iter().any(|l| l.starts_with("click-")));
    let group = frame_group(&app, "Telling").expect("the Telling frame");
    app.h.click_node(&group);
    app.h.click_node(&group);
    app.wait_until("the frame entered", |a| {
        a.state().design_pane.shell.app_nodes.get(&id).and_then(|n| n.iframe()).is_some_and(|f| !f.inert)
    });
    let [x, y, w, h] = page_element(&app, &id).expect("the page element").info.rect;
    app.h.click_at(x + w * 0.3, y + h * 0.6);
    wait_for_page(&mut app, Some(&beacon), "the click", |_| beacon.heard("click-3-6"));
    app.press("a");
    wait_for_page(&mut app, Some(&beacon), "the key", |_| beacon.heard("key-a"));
    // Escape goes to the page first; its bridge gives the canvas back.
    app.press("Escape");
    wait_for_page(&mut app, Some(&beacon), "the frame left", |a| {
        a.state().design_pane.shell.app_nodes.get(&id).and_then(|n| n.iframe()).is_some_and(|f| f.inert)
    });
    assert!(beacon.heard("key-Escape"));

    // Removing the frame closes its page.
    let tab = app.state().design_pane.pages.tab_id(&id).expect("the page's tab").to_owned();
    canvas_chord(&mut app, "Backspace");
    app.wait_until("the frame to leave", |a| node(a, &id).is_none());
    let engine = app.state().services.browser.engine();
    wait_for_page(&mut app, None, "the page to close", |_| engine.latest_frame(&tab).is_none());
}

/// Redirects to the web are refused with the way out offered, an error answer shows its card, and
/// a page whose server went away says so.
#[test]
fn an_app_frame_refuses_the_web_and_says_why_a_page_did_not_load() {
    on_big_stack(an_app_frame_says_why);
}

fn an_app_frame_says_why() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    seed_fixture(app.workspace_dir(), ".");
    std::fs::write(app.workspace_dir().join("broken-500.flag"), "").expect("break the route");
    open_live_chat(&mut app, "Design the pricing app");
    place_apps(
        &mut app,
        &[("Broken", "/broken-500"), ("Framed", "/framed"), ("Leaving", "/go-out")],
        "Put the broken, framed and leaving routes on the canvas.",
    );
    let broken = id_of(&only_frame(&mut app, "/broken-500"));
    let framed = id_of(&only_frame(&mut app, "/framed"));
    wait_for_page(&mut app, None, "the 500 card", |a| {
        node(a, &broken).is_some_and(|n| text_of(a, &n).contains("The app answered 500 for /broken-500."))
    });
    // `X-Frame-Options: DENY` and `frame-ancestors 'none'` do not keep the app out of its own canvas.
    wait_for_page(&mut app, None, "the framed page", |a| {
        a.state().design_pane.shell.app_nodes.get(&framed).and_then(|n| n.iframe()).is_some_and(|f| f.loaded)
    });
    assert!(node(&app, &framed).is_some_and(|n| !text_of(&app, &n).contains("didn't load")));

    // A redirect to the web is refused before it is asked for; the frame names the host.
    let leaving = id_of(&only_frame(&mut app, "/go-out"));
    wait_for_page(&mut app, None, "the refused redirect", |a| {
        node(a, &leaving).is_some_and(|n| text_of(a, &n).contains("example.com is outside the app"))
    });

    // Mended, Reload brings the page back.
    std::fs::remove_file(app.workspace_dir().join("broken-500.flag")).expect("mend the route");
    select_frame(&mut app, "Broken");
    canvas_chord(&mut app, "shift+2");
    app.pump();
    let card = node(&app, &broken).expect("the broken frame");
    let reload = app.within(&card.info.path, "button").into_iter().find(|b| b.name() == Some("Reload"));
    app.h.click_node(&reload.expect("Reload"));
    wait_for_page(&mut app, None, "the mended page", |a| {
        let shown = a.state().design_pane.shell.app_nodes.get(&broken).and_then(|n| n.iframe());
        shown.is_some_and(|f| f.loaded && !f.hidden_visibility)
    });
    assert!(origin(&app).is_some());
}

/// A design file's page is drawn from the workspace, reports its height, and follows a save.
#[test]
fn a_file_frame_draws_its_page_and_follows_a_save() {
    on_big_stack(a_file_frame_draws);
}

fn file_page(colour: &str, height: u32) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Hero</title>\
         <link rel=\"stylesheet\" href=\"hero.css\"></head>\
         <body style=\"margin:0;background:{colour}\"><div style=\"height:{height}px\"></div></body></html>"
    )
}

fn a_file_frame_draws() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    let hero = app.workspace_dir().join("design/hero.html");
    std::fs::create_dir_all(hero.parent().expect("a folder")).expect("design folder");
    std::fs::write(&hero, file_page("rgb(0,160,80)", 900)).expect("hero.html");
    open_design_chat(&mut app, "Design the hero");
    app.click_button("Add");
    app.click_role("menuitem", "File…");
    app.answer_file_dialog(Some(hero.clone()));
    app.wait_until("the page's frame", |a| !a.state().design_pane.shell.file_nodes.is_empty());
    let id = app.state().design_pane.shell.file_nodes.keys().next().expect("the file frame").clone();

    wait_for_page(&mut app, None, "the page's picture", |a| centre_colour(a, &id) == Some([80, 160, 0]));
    wait_for_page(&mut app, None, "the page's height", |a| page_is_tall(a, &id, 900));
    std::fs::write(&hero, file_page("rgb(200,40,0)", 1200)).expect("save hero.html");
    wait_for_page(&mut app, None, "the saved page", |a| centre_colour(a, &id) == Some([0, 40, 200]));
    wait_for_page(&mut app, None, "the new height", |a| page_is_tall(a, &id, 1200));
}

/// A component card draws the real component from the board server, and its bridge reports in.
#[test]
fn a_component_frame_draws_its_card() {
    on_big_stack(a_component_frame_draws);
}

fn a_component_frame_draws() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    crate::design_live_components::copy_tree(
        &repository_root().join("tests/fixtures/design-live-components"),
        app.workspace_dir(),
    );
    link_node_modules(app.workspace_dir());
    open_design_chat(&mut app, "Design the button");
    poll_until(&mut app, 30, "the Run app card", |a| a.button("Not now").is_some());
    app.click_button("Not now");
    app.wait_until("the card to close", |a| a.button("Not now").is_none());
    app.click_button("Add");
    app.click_role("menuitem", "Component cards…");
    poll_until(&mut app, 15, "the discovered cards", |a| a.role("option", "Primary").is_some());
    app.click_role("option", "Primary");
    app.click_key(aiden_feature_design_mode::panels::component_card_picker::PICKER_CONFIRM_KEY);
    poll_until(&mut app, 30, "the board consent card", |a| a.button("Allow").is_some());
    app.click_button("Allow");
    let drawn = |a: &AppHarness| {
        let shell = &a.state().design_pane.shell;
        shell.component_nodes.iter().find(|(_, n)| n.iframe().is_some()).map(|(id, _)| id.clone())
    };
    poll_until(&mut app, 90, "the card's page", |a| drawn(a).is_some());
    let id = drawn(&app).expect("the card");
    // The card's button is drawn: the picture is not one flat colour.
    wait_for_page(&mut app, None, "the component's picture", |a| {
        let pages = &a.state().design_pane.pages;
        let Some(tab) = pages.tab_id(&id) else { return false };
        let Some(frame) = a.state().services.browser.engine().latest_frame(tab) else { return false };
        frame.bgra.as_chunks::<4>().0.iter().any(|pixel| pixel[..] != frame.bgra[..4])
    });
    // The canvas drops what it asked a document before its bridge reported ready.
    wait_for_page(&mut app, None, "the component's bridge", |a| {
        let probes = a.state().design_pane.shell.stores.probes.borrow();
        probes.frame_probe(&id).is_some_and(|probe| !probe.page_key.ends_with("#0"))
    });
    let root = inspect_root(&mut app, &id);
    assert!(root.contains("button") || root.contains("div"), "{root}");
    assert!(node(&app, &id).is_some_and(|n| !text_of(&app, &n).contains("didn't load")));
}
