//! port-of: tests/e2e/design-app-status.spec.ts
//!
//! The live app chip, its menu, logs drawer and connect sheet on the real desktop app, with real
//! dev servers on loopback. Only this test makes HTTP requests to a person's own server, to check
//! what still answers. The TS screenshots have no assertion and are not taken. The browser panel
//! case loads its page in the bundled engine, as the TS app does in its own.

use std::path::Path;
use std::process::Command;

use aiden_design_core::design_app::{DesignAppPhase, DesignAppSource};
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Node};

use crate::design_app_server::helpers::*;

const DESIGN_CHAT: &str = "Design the landing page";
const GRACE: &str = "AIDEN_E2E_DESIGN_APP_GRACE_MS";
const CONNECT_SHEET: &str = "Connect running server";

/// A dev server the person runs from the workspace folder, never Aiden. The test and the app share
/// one process here, so a shell in its own process group starts it and exits: `node` is reparented
/// to PID 1 (not one of Aiden's children) while keeping an isolated PGID for clean teardown.
struct OwnServer {
    pid: u32,
    pgid: u32,
    _log_dir: Option<tempfile::TempDir>,
}

impl OwnServer {
    fn start(dir: &Path, args: &[&str]) -> Self {
        Self::start_with_log(dir, args, None)
    }

    fn start_with_log(dir: &Path, args: &[&str], log: Option<(tempfile::TempDir, std::path::PathBuf)>) -> Self {
        use std::os::unix::process::CommandExt as _;
        let (log_dir, redirect) = match log {
            Some((td, path)) => (Some(td), path.to_string_lossy().into_owned()),
            None => (None, "/dev/null".to_owned()),
        };
        let started = Command::new("/bin/sh")
            .args(["-c", "log=$1; shift; node server.mjs \"$@\" </dev/null >\"$log\" 2>&1 & echo \"$$ $!\"", "sh"])
            .arg(&redirect)
            .args(args)
            .current_dir(dir)
            .process_group(0)
            .output()
            .expect("the shell starts the person's server");
        let text = String::from_utf8_lossy(&started.stdout);
        let mut parts = text.split_whitespace();
        let pgid: u32 = parts.next().and_then(|s| s.parse().ok()).expect("the launcher pgid");
        let pid: u32 = parts.next().and_then(|s| s.parse().ok()).expect("the server's pid");
        Self { pid, pgid, _log_dir: log_dir }
    }

    /// Starts `server.mjs` bound directly to an OS-assigned loopback port (`--port 0`), reading the
    /// bound port from its `Local: http://127.0.0.1:<port>/` line. Eliminates the bind-then-close
    /// TOCTOU port race with parallel tests.
    fn start_bound(dir: &Path) -> (Self, u16) {
        let log_dir = tempfile::tempdir().expect("server log dir");
        let log_path = log_dir.path().join("server.log");
        let own = Self::start_with_log(dir, &["--host", "127.0.0.1", "--port", "0"], Some((log_dir, log_path.clone())));
        let watch = aiden_e2e::Stopwatch::start();
        loop {
            if let Ok(text) = std::fs::read_to_string(&log_path)
                && let Some(port) = text.lines().find_map(|line| {
                    let rest = line.split("http://127.0.0.1:").nth(1)?;
                    rest.split('/').next()?.parse::<u16>().ok().filter(|&p| p > 0)
                })
            {
                return (own, port);
            }
            assert!(
                own.signal("-0"),
                "the person's server exited before listening: {}",
                std::fs::read_to_string(&log_path).unwrap_or_default()
            );
            assert!(
                !watch.passed(std::time::Duration::from_secs(15)),
                "the person's server never printed its bound port: {}",
                std::fs::read_to_string(&log_path).unwrap_or_default()
            );
            aiden_e2e::pause(std::time::Duration::from_millis(25));
        }
    }

    /// Sends `signal`; `0` only asks whether the server still runs.
    fn signal(&self, signal: &str) -> bool {
        let sent = Command::new("/bin/kill").args([signal, &self.pid.to_string()]).output();
        sent.is_ok_and(|done| done.status.success())
    }
}

impl Drop for OwnServer {
    fn drop(&mut self) {
        self.signal("-KILL");
        // Safe because `start_with_log` created an isolated process group (`process_group(0)`).
        drop(Command::new("/bin/kill").args(["-KILL", "--", &format!("-{}", self.pgid)]).output());
    }
}

/// The engine bundle `cargo xtask build-browser-engine` leaves in `rust/target`.
fn bundled_browser_engine() -> std::path::PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(path.is_file(), "run `cargo xtask build-browser-engine` first: {}", path.display());
    path
}

fn graced() -> AppHarness {
    launch(&[(GRACE, "15000")])
}

fn connect_sheet(app: &AppHarness) -> Option<Node> {
    app.role("dialog", CONNECT_SHEET)
}

/// Not now on the card design mode shows when it turns on, so nothing runs.
fn decline_first_card(app: &mut AppHarness, chat_id: &str) {
    let card = wait_card(app);
    click_in(app, &card, "Not now");
    app.wait_until("the card to go", |a| run_card(a).is_none());
    app.wait_until("the declined problem", |a| declined(a, chat_id));
}

/// ts: the chip starts the app after the card, shows its port, its logs show the server's URL line, and Stop returns to Start
#[test]
fn the_chip_starts_the_app_shows_its_port_and_logs_and_stop_returns_to_start() {
    let mut app = graced();
    seed_app(app.workspace_dir(), "node server.mjs", None);
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    wait_chip(&mut app, "Waiting for approval", 20_000);
    decline_first_card(&mut app, &chat_id);
    wait_chip(&mut app, "Not running", 10_000);

    choose(&mut app, "Start");
    allow_and_run(&mut app, &chat_id);
    let port = root_app(&app, &chat_id).and_then(|a| a.port).expect("a port");
    wait_chip(&mut app, &format!("Vite \u{b7} :{port}"), 10_000);
    let name = format!("Live app: Vite, running at port {port}");
    assert_eq!(chip(&app).as_ref().and_then(Node::name), Some(name.as_str()));

    // The keyboard reaches the chip, and its ring shows only for the keyboard.
    app.h.focus(CHIP_KEY);
    app.press("shift+Tab");
    app.press("Tab");
    assert_eq!(app.h.focused().as_deref(), Some(CHIP_KEY));
    assert!(app.h.focused_node().is_some_and(|n| n.info.focus_visible), "the keyboard focus shows its ring");

    let menu_node = open_menu(&mut app);
    assert!(text_in(&app, &menu_node).contains(&format!("Running at 127.0.0.1:{port}")));
    app.click_role("menuitem", "Show logs");
    let log = |a: &AppHarness| a.starting_with("log", "Output of Vite");
    let line = format!("Local:   http://127.0.0.1:{port}/");
    wait_long(&mut app, "the server's URL line", 15_000, |a| log(a).is_some_and(|n| text_in(a, &n).contains(&line)));
    let output = log(&app).expect("the output");
    app.wait_until("the output to have focus", |a| a.h.focused_node().is_some_and(|n| n.key() == output.key()));
    // The drawer leaves room for the zoom controls: they stay visible and take clicks.
    let zoom = app.role("toolbar", "Zoom").expect("the zoom controls");
    let zoom_in = button_in(&app, &zoom, "Zoom in").expect("Zoom in");
    assert!(app.hittable(&zoom_in), "Zoom in takes clicks");
    let drawer = app.h.by_key("design-app-logs-drawer").expect("the drawer").info.rect;
    assert!(zoom.info.rect[1] >= drawer[1] + drawer[3], "zoom {:?} below the drawer {drawer:?}", zoom.info.rect);
    app.press("Escape");
    app.wait_until("the drawer to close", |a| log(a).is_none());
    app.wait_until("focus back on the chip", |a| a.h.focused().as_deref() == Some(CHIP_KEY));

    choose(&mut app, "Stop");
    wait_chip(&mut app, "Start", 20_000);
    app.wait_until("the app to stop", |a| phase(a, &chat_id) == Some(DesignAppPhase::Stopped));
}

/// ts: a crashing app shows Crashed, and its menu offers Retry with the fixed message, never the output
#[test]
fn a_crashing_app_shows_crashed_and_offers_retry_with_the_fixed_message() {
    let mut app = graced();
    seed_app(app.workspace_dir(), "node server.mjs --fake-crash-after=4000", None);
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    allow_and_run(&mut app, &chat_id);
    wait_chip(&mut app, "Crashed", 30_000);
    let menu_node = open_menu(&mut app);
    let names = items(&app, &menu_node);
    assert!(names.iter().any(|n| n == "Retry") && names.iter().any(|n| n == "Restart"), "{names:?}");
    let text = text_in(&app, &menu_node);
    assert!(text.contains("The app's dev server stopped."), "{text}");
    assert!(!text.contains("the fake server broke"), "{text}");
    app.click_role("menuitem", "Retry");
    app.wait_until("the chip to leave Crashed", |a| chip_text(a).is_some_and(|t| t != "Crashed"));
}

/// ts: Connect running server lists the person's own server, Connect shows it running, and Disconnect leaves it answering
#[test]
fn connect_running_server_connects_the_persons_server_and_disconnect_leaves_it_answering() {
    let mut app = graced();
    seed_app(app.workspace_dir(), "node server.mjs", None);
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    decline_first_card(&mut app, &chat_id);
    let (own, port) = OwnServer::start_bound(app.workspace_dir());
    let origin = format!("http://127.0.0.1:{port}");
    wait_long(&mut app, "the person's server", 15_000, |_| answers(&origin));
    choose(&mut app, "Connect running server\u{2026}");
    app.wait_until("the sheet", |a| connect_sheet(a).is_some());
    let connect = format!("Connect to 127.0.0.1:{port}");
    wait_long(&mut app, "the server's row", 15_000, |a| {
        a.button(&connect).is_some() && !a.is_disabled("button", &connect)
    });
    let sheet = connect_sheet(&app).expect("the sheet");
    assert!(text_in(&app, &sheet).contains("App workspace folder"));
    app.click_button(&connect);
    app.wait_until("the sheet to close", |a| connect_sheet(a).is_none());
    wait_chip(&mut app, &format!("Vite \u{b7} :{port}"), 20_000);
    assert_eq!(root_app(&app, &chat_id).map(|a| a.source), Some(DesignAppSource::Attached));
    let menu_node = open_menu(&mut app);
    assert!(text_in(&app, &menu_node).contains(&format!("Connected to your server at 127.0.0.1:{port}")));
    assert!(!items(&app, &menu_node).iter().any(|n| n == "Show logs"));
    app.click_role("menuitem", "Disconnect");
    wait_chip(&mut app, "Connect again", 20_000);
    // Disconnecting never stops the person's server.
    assert!(answers(&origin));
    assert!(own.signal("-0"), "the server still runs");
}

/// ts: the Connect list leaves out Aiden's own processes and its running app, and shows a 0.0.0.0 server it can't connect
#[test]
fn the_connect_list_leaves_out_aidens_processes_and_shows_a_wildcard_server_it_cannot_connect() {
    let mut app = graced();
    seed_app(app.workspace_dir(), "node server.mjs", None);
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    allow_and_run(&mut app, &chat_id);
    let started = root_app(&app, &chat_id).and_then(|a| a.port).expect("a port");
    let _wildcard = OwnServer::start(app.workspace_dir(), &["--fake-wildcard"]);
    choose(&mut app, "Connect running server\u{2026}");
    let blocked = |a: &AppHarness| -> Vec<Node> {
        let Some(list) = a.role("list", "Running servers") else { return Vec::new() };
        let mut rows = a.within(&list.info.path, "button");
        rows.retain(|b| {
            b.name()
                .and_then(|n| n.strip_prefix("Connect to :"))
                .is_some_and(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()))
        });
        rows
    };
    // The list is read when the sheet opens; it is read again until the wildcard server shows.
    let watch = aiden_e2e::Stopwatch::start();
    while !app.try_wait_until(2_000, &|a| blocked(a).len() == 1) {
        assert!(!watch.passed(std::time::Duration::from_secs(30)), "the wildcard server never showed");
        if app.button("Refresh").is_some() {
            app.click_button("Refresh");
        } else {
            app.click_button("Close");
            app.wait_until("the sheet to close", |a| connect_sheet(a).is_none());
            choose(&mut app, "Connect running server\u{2026}");
        }
    }
    let name = blocked(&app)[0].name().expect("a name").to_owned();
    assert!(app.is_disabled("button", &name));
    let sheet = connect_sheet(&app).expect("the sheet");
    let text = text_in(&app, &sheet);
    assert!(text.contains("It listens beyond this computer."), "{text}");
    // Only the wildcard server is listed: not the app Aiden started, nor Aiden itself.
    let list = app.role("list", "Running servers").expect("the list");
    assert_eq!(app.within(&list.info.path, "listitem").len(), 1);
    assert!(!text.contains(&format!(":{started}")), "{text}");
}

/// ts: a workspace with no web app shows a Connect chip whose menu offers Add design app… and Connect running server…
#[test]
fn a_workspace_with_no_web_app_shows_a_connect_chip() {
    let mut app = graced();
    open_design_chat(&mut app, DESIGN_CHAT);
    wait_chip(&mut app, "Connect", 20_000);
    let menu_node = open_menu(&mut app);
    assert_eq!(items(&app, &menu_node), ["Add design app\u{2026}", "Connect running server\u{2026}"]);
}

/// ts: a server that hasn't listened yet shows Starting…, and Stop from the menu stops it
#[test]
fn a_server_that_has_not_listened_yet_shows_starting_and_stop_stops_it() {
    let mut app = graced();
    seed_app(app.workspace_dir(), "node server.mjs --fake-never-listen", None);
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    allow(&mut app);
    wait_chip(&mut app, "Starting\u{2026}", 30_000);
    assert_eq!(chip(&app).as_ref().and_then(Node::name), Some("Live app: Vite, starting"));
    choose(&mut app, "Stop");
    wait_chip(&mut app, "Start", 20_000);
    app.wait_until("the app to stop", |a| phase(a, &chat_id) == Some(DesignAppPhase::Stopped));
}

/// ts: in a monorepo, Choose apps… runs each app after its card, and the chip says 2 apps
#[test]
fn in_a_monorepo_choose_apps_runs_each_app_after_its_card() {
    let mut app = graced();
    let dir = app.workspace_dir().to_path_buf();
    std::fs::create_dir_all(dir.join("node_modules")).expect("node_modules");
    write(&dir.join("package.json"), r#"{ "name": "landing-monorepo", "private": true, "workspaces": ["apps/*"] }"#);
    for name in ["docs", "web"] {
        let root = dir.join("apps").join(name);
        write(
            &root.join("package.json"),
            &format!(
                r#"{{ "name": "{name}", "private": true, "devDependencies": {{ "vite": "*" }}, "scripts": {{ "dev": "node server.mjs" }} }}"#
            ),
        );
        std::fs::copy(repo("tests/fixtures/design-app-server/server.mjs"), root.join("server.mjs")).expect("server");
    }
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    wait_chip(&mut app, "Choose apps\u{2026}", 20_000);
    for root in ["apps/docs", "apps/web"] {
        choose(&mut app, "Choose apps\u{2026}");
        app.wait_until("the sheet", |a| a.role("dialog", "Choose apps").is_some());
        app.click_button(&format!("Run {root}"));
        app.wait_until("the sheet to close", |a| a.role("dialog", "Choose apps").is_none());
        allow(&mut app);
        wait_long(&mut app, root, 60_000, |a| {
            app_at(a, &chat_id, root).is_some_and(|s| s.phase == DesignAppPhase::Running)
        });
    }
    wait_chip(&mut app, "2 apps", 10_000);
    let menu_node = open_menu(&mut app);
    let text = text_in(&app, &menu_node);
    assert!(text.contains("apps/docs") && text.contains("apps/web"), "{text}");
}

/// ts: the browser panel's Local servers lists the running design app, and opening it loads the page
#[test]
fn the_browser_panels_local_servers_lists_the_running_design_app_and_opens_it() {
    let mut app = graced();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    seed_app(app.workspace_dir(), "node server.mjs", None);
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    let origin = allow_and_run(&mut app, &chat_id);
    let label = "Vite \u{b7} . \u{b7} design mode";
    let url = format!("{origin}/");
    app.wait_until("the server in the browser's list", |a| {
        browser_servers(a).iter().any(|s| s.url == url && s.label.as_str() == label)
    });

    app.click_button("Show Environment");
    app.wait_until("the work surface", |a| a.role("complementary", "Environment work surface").is_some());
    let surface = app.role("complementary", "Environment work surface").expect("the surface");
    click_in(&mut app, &surface, "Browser");
    let row = browser_row(&mut app, label);
    app.click_role("button", &row);
    wait_long(&mut app, "the page's tab", 30_000, |a| {
        a.state().services.browser.get_state(E2E_WORKSPACE_ID).tabs.iter().any(|t| t.url.starts_with(&origin))
    });
}

/// The accessible name of the Local servers row that names `label`.
fn browser_row(app: &mut AppHarness, label: &str) -> String {
    let row = |a: &AppHarness| {
        a.all("button").into_iter().find_map(|b| b.name().filter(|n| n.contains(label)).map(str::to_owned))
    };
    app.wait_until("the Local servers row", |a| row(a).is_some());
    row(app).expect("the row")
}

/// ts: a canvas.json url root asks with the attach card; Allow connects, and design mode off and on connects again without a card
#[test]
fn a_canvas_json_url_root_asks_with_the_attach_card_and_reconnects_without_one() {
    let mut app = launch(&[(GRACE, "2000")]);
    let dir = app.workspace_dir().to_path_buf();
    seed_app(&dir, "node server.mjs", None);
    let (_own, port) = OwnServer::start_bound(&dir);
    let origin = format!("http://127.0.0.1:{port}");
    write(
        &dir.join(".aiden/canvas.json"),
        &format!(r#"{{ "version": 1, "apps": [{{ "root": ".", "url": "{origin}" }}] }}"#),
    );
    let watch = aiden_e2e::Stopwatch::start();
    while !answers(&origin) {
        assert!(!watch.passed(std::time::Duration::from_secs(15)), "the person's server never listened");
        aiden_e2e::pause(std::time::Duration::from_millis(50));
    }
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    let ending = format!(" at 127.0.0.1:{port}?");
    let attach = move |a: &AppHarness| {
        a.all("group")
            .into_iter()
            .find(|n| n.name().is_some_and(|n| n.starts_with("Connect to ") && n.ends_with(&ending)))
    };
    wait_long(&mut app, "the attach card", 20_000, |a| attach(a).is_some());
    let card = attach(&app).expect("the card");
    assert!(text_in(&app, &card).contains(".aiden/canvas.json"));
    assert!(run_card(&app).is_none());
    click_in(&mut app, &card, "Allow");
    app.wait_until("the card to go", |a| attach(a).is_none());
    let running = format!("Vite \u{b7} :{port}");
    wait_chip(&mut app, &running, 20_000);

    slash(&mut app, "/design off");
    app.wait_until("the canvas to go", |a| canvas(a).is_none());
    // Past the grace, the attachment ends; the person's server keeps running.
    wait_long(&mut app, "the attachment to end", 20_000, |a| phase(a, &chat_id) == Some(DesignAppPhase::Stopped));
    assert!(answers(&origin));

    slash(&mut app, "/design");
    app.wait_until("the design canvas", |a| canvas(a).is_some());
    wait_chip(&mut app, &running, 20_000);
    assert!(attach(&app).is_none());
}
