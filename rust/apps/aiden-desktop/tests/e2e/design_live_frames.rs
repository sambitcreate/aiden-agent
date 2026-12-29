//! port-of: tests/e2e/design-live-frames.spec.ts
//!
//! The workspace is a copy of `tests/fixtures/design-live-app` with its Vite dev server really
//! running, and the frames' pages run in the real browser engine: `inside(page, title)` reads
//! their DOM. Aiden places the frames through the fake model's `canvas_place_frame` calls.
//!
//! Deviation: screenshots are not taken. The spec maps outside hosts to an observer on the
//! machine's own address with `--host-resolver-rules`, and its Electron session then resolves
//! them there. Aiden's design pages connect only through the engine's loopback gate, which never
//! resolves an outside host, so no map could lead one to an observer. The probe case watches the
//! engine's own sockets instead: none may ever have a peer off this machine. The browser panel in
//! S1 does get the map, so that nothing leaves the machine. macOS has no 127.0.0.2, so that
//! observer runs where the address exists.

use std::io::Read as _;
use std::net::{TcpListener, UdpSocket};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine};
use aiden_e2e::{AppHarness, Node, Stopwatch};
use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
use serde_json::Value;

use crate::design_app_server::helpers::choose;
use crate::design_live_routes::helpers::{
    canvas_chord, clear_toasts, frame_group, id_of, node, only_frame, page_address, select_frame, shows_heading,
    text_of,
};
use crate::design_live_styles::helpers::{
    canvas, on_big_stack, open_live_chat, options, page_eval, page_text, place_apps, poll_until, seed_fixture, turn,
    use_real_engine, wait_page_text,
};

const TITLE: &str = "Design the pricing app";

fn launch_live() -> AppHarness {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    seed_fixture(app.workspace_dir(), ".");
    open_live_chat(&mut app, TITLE);
    app
}

/// Whether the frame's page is mounted, and if so whether it is inert.
fn page_inert(app: &AppHarness, id: &str) -> Option<bool> {
    app.state().design_pane.shell.app_nodes.get(id)?.iframe().map(|page| page.inert)
}

/// `enter(page, title)`: a double click hands the page the pointer and the keys.
#[track_caller]
fn enter(app: &mut AppHarness, title: &str, id: &str) {
    let group = frame_group(app, title).expect("the frame");
    app.h.click_node(&group);
    app.h.click_node(&group);
    app.wait_until(&format!("{title} entered"), |a| page_inert(a, id) == Some(false));
}

/// Esc goes to the page first; its bridge gives the canvas back.
#[track_caller]
fn leave(app: &mut AppHarness, id: &str) {
    app.press("Escape");
    poll_until(app, 10, "the frame left", |a| page_inert(a, id) == Some(true));
}

/// `press(control)`: focus moves into the entered frame and to the control, and Enter activates it,
/// as a person tabbing would.
#[track_caller]
fn press_in_page(app: &mut AppHarness, id: &str, selector: &str) {
    app.h.focus(&format!("app-frame-iframe-{id}"));
    app.pump();
    let focus = format!(
        "(() => {{ const e = document.querySelector('{selector}'); e.focus(); return document.activeElement === e; }})()"
    );
    poll_until(app, 10, &format!("{selector} focused"), |a| page_eval(a, id, &focus) == Some(Value::Bool(true)));
    app.press("Enter");
}

/// `activate(control)`: clicked in the page, so no key is in flight when its document goes away.
#[track_caller]
fn activate(app: &mut AppHarness, id: &str, selector: &str) {
    let click = format!("(() => {{ document.querySelector('{selector}').click(); return true; }})()");
    poll_until(app, 10, &format!("{selector} clicked"), |a| page_eval(a, id, &click) == Some(Value::Bool(true)));
}

/// `page.waitForTimeout`, with the app running.
fn run_for(app: &mut AppHarness, time: Duration) {
    let watch = Stopwatch::start();
    while !watch.passed(time) {
        app.pump();
        aiden_e2e::pause(Duration::from_millis(20));
    }
}

fn button_in(app: &AppHarness, id: &str, wanted: impl Fn(&str) -> bool) -> Option<Node> {
    let frame = node(app, id)?;
    app.within(&frame.info.path, "button").into_iter().find(|b| b.name().is_some_and(&wanted))
}

/// The number on the title row's "N blocked".
fn blocked(app: &AppHarness, id: &str) -> Option<u32> {
    let label = button_in(app, id, |name| name.ends_with(" blocked"))?;
    label.name()?.strip_suffix(" blocked")?.parse().ok()
}

/// ts: two routes run live, take keys only when entered, and keep the app's own redirects inside
#[test]
fn two_routes_run_live_take_keys_only_when_entered_and_keep_the_apps_own_redirects_inside() {
    on_big_stack(two_routes);
}

fn two_routes() {
    let mut app = launch_live();
    place_apps(
        &mut app,
        &[("Home", "/"), ("Pricing", "/pricing"), ("Framed", "/framed")],
        "Live frames test: put the home, pricing and framed routes on the canvas.",
    );
    let home = id_of(&only_frame_titled(&mut app, "Home"));
    let pricing = id_of(&only_frame(&mut app, "/pricing"));
    let framed = id_of(&only_frame(&mut app, "/framed"));

    // Both routes render their own page, and a page that forbids framing still shows on the canvas.
    wait_page_text(&mut app, &home, "#home-title", "Fixture home", 30);
    shows_heading(&mut app, &pricing, "Pricing");
    wait_page_text(&mut app, &framed, "#framed", "Framed content", 30);
    for id in [&home, &pricing, &framed] {
        assert_eq!(page_inert(&app, id), Some(true));
    }
    clear_toasts(&mut app);

    // Entering hands the page the keys; its Esc gives them back to the canvas.
    enter(&mut app, "Home", &home);
    press_in_page(&mut app, &home, "#counter");
    wait_page_text(&mut app, &home, "#counter", "Count 1", 10);
    let has_focus = |a: &AppHarness| page_eval(a, &home, "document.hasFocus()");
    assert_eq!(has_focus(&app), Some(Value::Bool(true)));
    leave(&mut app, &home);
    poll_until(&mut app, 10, "the page without focus", |a| has_focus(a) == Some(Value::Bool(false)));
    app.wait_until("the canvas focused", |a| a.h.focused().as_deref() == Some(CANVAS_REGION_KEY));

    // A redirect within the app lands inside the frame.
    enter(&mut app, "Home", &home);
    activate(&mut app, &home, "#to-login");
    wait_page_text(&mut app, &home, "h1", "Sign in", 10);
    // The bridge reaches every page the frame loads: Esc on the new page still leaves.
    leave(&mut app, &home);
    clear_toasts(&mut app);

    // Download offers a picture or a PDF of the running app, drawn at its viewport.
    select_frame(&mut app, "Pricing");
    app.click_button("Download Pricing");
    app.wait_until("the Download menu", |a| a.role("menuitem", "PNG image").is_some());
    assert!(app.role("menuitem", "Original file").is_none());
    app.click_role("menuitem", "PNG image");
    let saved = app.workspace_dir().parent().expect("the test's folder").join("pricing.png");
    app.answer_file_dialog(Some(saved.clone()));
    poll_until(&mut app, 45, "the picture", |_| std::fs::metadata(&saved).is_ok_and(|m| m.len() > 1000));
    let png = std::fs::read(&saved).expect("pricing.png");
    assert_eq!(&png[1..4], b"PNG");
    let width = u32::from_be_bytes(png[16..20].try_into().expect("IHDR"));
    assert_eq!(width, 1280, "the 1 280 px viewport at 1×");

    // Presenting shows the frames without entering them.
    app.click_button("Present this page");
    app.wait_until("the first slide", |a| {
        a.role("toolbar", "Presentation").is_some_and(|bar| text_of(a, &bar).contains("1 of 3"))
    });
    // One frame a slide: Home is live on the first, and stays inert.
    assert_eq!(page_inert(&app, &home), Some(true));
    app.press("Escape");
    app.wait_until("the presentation over", |a| a.role("toolbar", "Presentation").is_none());

    // Stopped, the frame offers Start app and shows no page; Start brings it back.
    choose(&mut app, "Stop");
    let start = |a: &AppHarness| button_in(a, &pricing, |name| name == "Start app");
    poll_until(&mut app, 30, "Start app on the frame", |a| start(a).is_some());
    assert_eq!(page_address(&app, &pricing), None);
    clear_toasts(&mut app);
    select_frame(&mut app, "Pricing");
    canvas_chord(&mut app, "shift+2");
    let button = start(&app).expect("Start app");
    app.h.click_node(&button);
    app.pump();
    poll_until(&mut app, 90, "the page again", |a| a.button("Allow").is_some() || page_address(a, &pricing).is_some());
    if app.button("Allow").is_some() {
        app.click_button("Allow");
    }
    wait_page_text(&mut app, &pricing, "h1", "Pricing", 90);

    // With live apps off the same frames are cards, and nothing is framed.
    let mut env = app.options().env_vars.clone();
    env.push(("AIDEN_DESIGN_LIVE".to_owned(), "0".to_owned()));
    let mut app = app.relaunch_with_env(env);
    app.resize((1440.0, 900.0));
    poll_until(&mut app, 20, "the design canvas", |a| canvas(a).is_some());
    // The canvas draws only the frames in view, so bring them in as a person would.
    app.click_button("Fit to screen");
    poll_until(&mut app, 20, "the live apps off card", |a| {
        node(a, &pricing).is_some_and(|frame| text_of(a, &frame).contains("Live apps are off"))
    });
    assert!([&home, &pricing, &framed].iter().all(|id| page_address(&app, id).is_none()));
}

/// The app frame titled `title` on the saved canvas (design mode also placed one at `/`).
#[track_caller]
fn only_frame_titled(app: &mut AppHarness, title: &str) -> Value {
    let titled = |a: &AppHarness| -> Vec<Value> {
        let all = crate::design_live_styles::helpers::saved_frames(a);
        all.into_iter().filter(|f| f["kind"] == "app" && f["title"] == title).collect()
    };
    poll_until(app, 15, &format!("one {title} frame"), |a| titled(a).len() == 1);
    titled(app).remove(0)
}

/// A raw TCP listener that counts what reaches it. TLS to it never completes.
struct TcpObserver {
    port: u16,
    connections: Arc<AtomicUsize>,
    bytes: Arc<AtomicUsize>,
}

impl TcpObserver {
    /// `None` when this machine has no such address.
    fn start(host: &str) -> Option<Self> {
        let listener = TcpListener::bind((host, 0)).ok()?;
        let port = listener.local_addr().expect("address").port();
        let (connections, bytes) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (seen, read) = (Arc::clone(&connections), Arc::clone(&bytes));
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                seen.fetch_add(1, Ordering::SeqCst);
                let read = Arc::clone(&read);
                std::thread::spawn(move || {
                    let mut buffer = [0_u8; 4096];
                    while let Ok(count @ 1..) = stream.read(&mut buffer) {
                        read.fetch_add(count, Ordering::SeqCst);
                    }
                });
            }
        });
        Some(Self { port, connections, bytes })
    }

    fn counts(&self) -> (usize, usize) {
        (self.connections.load(Ordering::SeqCst), self.bytes.load(Ordering::SeqCst))
    }
}

/// ts: S1: a redirect out of the app leaves the frame where it was, with Open in browser
#[test]
fn s1_a_redirect_out_of_the_app_leaves_the_frame_where_it_was_with_open_in_browser() {
    on_big_stack(redirect_out);
}

fn redirect_out() {
    let mut app = launch_live();
    place_apps(&mut app, &[("Home", "/")], "Live frames test: put the home route on the canvas.");
    let home = id_of(&only_frame_titled(&mut app, "Home"));
    wait_page_text(&mut app, &home, "#home-title", "Fixture home", 30);
    enter(&mut app, "Home", &home);
    activate(&mut app, &home, "#to-out");
    poll_until(&mut app, 10, "the refusal", |a| a.has_text_containing("example.com is outside the app"));
    assert!(app.button("Open in browser").is_some());
    wait_page_text(&mut app, &home, "#home-title", "Fixture home", 10);
    poll_until(&mut app, 10, "the blocked count", |a| blocked(a, &home) == Some(1));

    // A quarter-scale frame's status row gives way: its Download action stays inside the frame.
    let card = frame_group(&app, "Home").expect("the frame").info.rect;
    let download = button_in(&app, &home, |name| name.starts_with("Download")).expect("Download").info.rect;
    assert!(download[0] + download[2] <= card[0] + card[2] + 0.5, "{download:?} in {card:?}");

    // Open in browser opens the browser panel, only when pressed; nothing went to the system.
    // The panel's engine finds example.com on this machine and no other host at all.
    let outside = TcpObserver::start("127.0.0.1").expect("loopback");
    activate(&mut app, &home, "#to-out");
    app.wait_until("Open in browser", |a| a.button("Open in browser").is_some());
    let binary = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    let rules = format!("--host-resolver-rules=MAP example.com 127.0.0.1:{}, MAP * ~NOTFOUND", outside.port);
    let mapped: Arc<dyn BrowserEngine> =
        Arc::new(SidecarBrowserEngine::with_binary(binary).ephemeral().with_engine_args(vec![rules]));
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(mapped));
    app.click_button("Open in browser");
    poll_until(&mut app, 15, "the address in the browser panel", |a| {
        let address = a.role("textbox", "Search or enter URL");
        address.is_some_and(|n| n.info.text.as_deref().is_some_and(|t| t.contains("example.com")))
    });
    poll_until(&mut app, 15, "the panel's request", |_| outside.counts().0 > 0);
    assert_eq!(app.opener.requests(), []);
}

/// ts: K1: a page looping input.focus() in a frame that isn't entered never takes the composer's keys
#[test]
fn k1_a_page_looping_input_focus_in_a_frame_that_isnt_entered_never_takes_the_composers_keys() {
    on_big_stack(focus_thief);
}

fn focus_thief() {
    let mut app = launch_live();
    place_apps(&mut app, &[("Thief", "/probe?thief=1")], "Live frames test: put the probe on the canvas.");
    let thief = id_of(&only_frame_titled(&mut app, "Thief"));
    shows_heading(&mut app, &thief, "Probe");
    // A script run from outside counts as a user gesture for 5 s: wait it out, so the thief has
    // no activation, like a page the person never touched.
    run_for(&mut app, Duration::from_millis(5_500));
    let composer = app.h.by_key(COMPOSER_INPUT_KEY).expect("the composer");
    app.h.click_node(&composer);
    for letter in "hello composer".chars() {
        app.type_text(&letter.to_string());
        aiden_e2e::pause(Duration::from_millis(40));
    }
    run_for(&mut app, Duration::from_millis(200));
    let composer = app.h.by_key(COMPOSER_INPUT_KEY).expect("the composer");
    assert_eq!(composer.info.text.as_deref(), Some("hello composer"));
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));
    let value = page_eval(&app, &thief, "document.querySelector('#thief-input').value");
    assert_eq!(value, Some(Value::from("")));
}

fn output_of(program: &str, args: &[&str]) -> String {
    let mut command = std::process::Command::new(program);
    command.args(args).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    let child = aiden_core::spawn_lock::spawn(&mut command).unwrap_or_else(|e| panic!("{program}: {e}"));
    let output = child.wait_with_output().unwrap_or_else(|e| panic!("{program}: {e}"));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The peers of every socket this test's browser engines hold open now.
fn engine_peers() -> Vec<String> {
    let children = |pid: &str| output_of("pgrep", &["-P", pid]);
    let mut pids = Vec::new();
    for child in children(&std::process::id().to_string()).split_whitespace() {
        if output_of("ps", &["-o", "command=", "-p", child]).contains("aiden-browser-engine") {
            pids.push(child.to_owned());
            pids.extend(children(child).split_whitespace().map(str::to_owned));
        }
    }
    let listed = output_of("lsof", &["-a", "-n", "-P", "-i", "-F", "n", "-p", &pids.join(",")]);
    listed.lines().filter_map(|line| line.split_once("->")).map(|(_, peer)| peer.to_owned()).collect()
}

/// ts: a probe in an app frame reaches nothing outside localhost: each try fails in the page and no observer hears it
#[test]
fn a_probe_in_an_app_frame_reaches_nothing_outside_localhost() {
    on_big_stack(probe);
}

fn probe() {
    let tcp = TcpObserver::start("127.0.0.1").expect("loopback");
    let alt = TcpObserver::start("127.0.0.2");
    // Only gives WebTransport a target; the spec asserts nothing about it either.
    let udp = UdpSocket::bind("127.0.0.1:0").expect("loopback");
    let mut app = launch_live();
    let route = format!(
        "/probe?target=127.0.0.1:{}&alt=127.0.0.2:{}&udp={}&own=9222",
        tcp.port,
        alt.as_ref().map_or(tcp.port, |o| o.port),
        udp.local_addr().expect("address").port(),
    );
    place_apps(&mut app, &[("Probe", &route)], "Live frames test: put the probe on the canvas.");
    let id = id_of(&only_frame_titled(&mut app, "Probe"));
    shows_heading(&mut app, &id, "Probe");

    enter(&mut app, "Probe", &id);
    press_in_page(&mut app, &id, "#run");
    let mut peers = Vec::new();
    let watch = Stopwatch::start();
    let result = loop {
        app.pump();
        peers.extend(engine_peers());
        if let Some(shown) = page_text(&app, &id, "#result").filter(|text| !text.is_empty()) {
            break shown;
        }
        assert!(!watch.passed(Duration::from_secs(60)), "the probes did not finish");
        aiden_e2e::pause(Duration::from_millis(20));
    };
    let outcomes: Value = serde_json::from_str(&result).expect("the outcomes");
    let outcome = |name: &str| outcomes[name].as_str().unwrap_or_default().to_owned();
    for name in [
        "fetchExternal",
        "fetchLan",
        "fetchAltLoopback",
        "fetchHttpsLoopback",
        "img",
        "wsExternal",
        "wssExternal",
        "eventSource",
        "attachmentImg",
        "designScript",
        "assetLink",
        "redirectOwn",
        "redirectEvil",
        "redirectOut",
        "getUserMedia",
        "getDisplayMedia",
        "geolocation",
        "pictureInPicture",
        "fullscreen",
        "clipboard",
    ] {
        assert!(outcome(name).starts_with("failed:"), "{name}: {outcomes:#}");
    }
    let media = outcome("getUserMedia");
    assert!(["failed:NotAllowedError", "failed:NotFoundError"].contains(&media.as_str()), "{media}");
    assert_eq!(outcome("windowOpen"), "ok:true", "window.open returns null");
    assert_eq!(outcome("confirm"), "ok:false", "confirm returns at once");
    assert_eq!(outcome("notification"), "ok:denied");
    assert!(outcome("beacon").starts_with("ok:"), "the beacon is queued but never sent");
    assert_eq!(app.opener.requests(), []);

    // Nothing reached the observers, and the engine never had a peer off this machine.
    for _ in 0..10 {
        run_for(&mut app, Duration::from_millis(200));
        peers.extend(engine_peers());
    }
    assert_eq!(tcp.counts(), (0, 0), "https://127.0.0.1 and the prefetch hints");
    if let Some(alt) = &alt {
        assert_eq!(alt.counts(), (0, 0), "127.0.0.2");
    }
    assert!(!peers.is_empty(), "the engine's own connections to the app were not seen");
    let outside: Vec<_> = peers.iter().filter(|p| !p.starts_with("127.0.0.1:") && !p.starts_with("[::1]:")).collect();
    assert!(outside.is_empty(), "{outside:?}");

    // The frame's title row counts what was blocked and names the hosts.
    leave(&mut app, &id);
    poll_until(&mut app, 10, "the blocked count", |a| blocked(a, &id).is_some_and(|count| count >= 5));
    let label = button_in(&app, &id, |name| name.ends_with(" blocked")).expect("the count");
    app.h.click_node(&label);
    app.wait_until("the blocked hosts", |a| {
        a.role("list", "Blocked hosts").is_some_and(|hosts| text_of(a, &hosts).contains("example.com"))
    });
    assert!(app.has_text_containing("Design mode only lets apps reach localhost for now."));
    assert!(app.has_text_containing("Dialogs are turned off on the canvas"));
    app.press("Escape");

    // D1: a mailto: link opens nothing outside Aiden. The probe's refused tries can leave an error
    // card on the frame, which blocks entering until Show page.
    if button_in(&app, &id, |name| name == "Show page").is_some() {
        app.click_button("Show page");
        poll_until(&mut app, 10, "the error card put away", |a| {
            button_in(a, &id, |name| name == "Show page").is_none()
        });
    }
    enter(&mut app, "Probe", &id);
    activate(&mut app, &id, "#mailto");
    run_for(&mut app, Duration::from_secs(1));
    assert_eq!(app.opener.requests(), []);
    // The frame is put back on its page.
    wait_page_text(&mut app, &id, "h1", "Probe", 10);
}

/// rust-only: canvas_read counts what each live frame tried to reach outside, and a placed app
/// frame is reported with nothing but who placed it and its device (`blockedFor`,
/// `design_app_frame_added` in `main/services/llm-client.ts`)
#[test]
fn canvas_read_counts_what_a_live_frame_was_refused() {
    on_big_stack(reads_the_refusals);
}

fn reads_the_refusals() {
    // The reporter is one per process.
    let _seams = aiden_e2e::hold_process_seams();
    let options =
        options().with_env("AIDEN_ANALYTICS_DEBUG", "1").with_env("AIDEN_ANALYTICS", "1").with_env("DO_NOT_TRACK", "0");
    let mut app = AppHarness::launch(options);
    use_real_engine(&mut app);
    seed_fixture(app.workspace_dir(), ".");
    open_live_chat(&mut app, TITLE);
    place_apps(&mut app, &[("Home", "/")], "Live frames test: put the home route on the canvas.");
    let log = app.paths().user_data.join("logs").join("aiden-dev.log");
    let added = move || {
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        log.lines().filter(|line| line.contains("design_app_frame_added")).map(str::to_owned).collect::<Vec<_>>()
    };
    // Apps of other tests that already run report to the same place, so there can be more lines.
    let ours = r#"{"source":"aiden","device_bucket":"laptop","platform":"#;
    app.wait_until("the frame reported", |_| added().iter().any(|line| line.contains(ours)));
    assert!(added().iter().all(|line| !line.contains("Home")), "{:?}", added());

    let home = id_of(&only_frame_titled(&mut app, "Home"));
    wait_page_text(&mut app, &home, "#home-title", "Fixture home", 30);
    let read = |app: &mut AppHarness, prompt: &str| {
        let state = turn(app, prompt, &[("canvas_read", serde_json::json!({}))]);
        state.results.iter().map(|(_, value)| aiden_json::to_string(value)).collect::<String>()
    };
    let before = read(&mut app, "Live frames test: read the canvas.");
    assert!(before.contains(r#"\"live\":true"#) && !before.contains(r#"\"blocked\""#), "{before}");
    enter(&mut app, "Home", &home);
    activate(&mut app, &home, "#to-out");
    poll_until(&mut app, 10, "the blocked count", |a| blocked(a, &home) == Some(1));
    leave(&mut app, &home);
    let after = read(&mut app, "Live frames test: read it again.");
    assert!(after.contains(r#"\"blocked\":1"#), "{after}");
}
