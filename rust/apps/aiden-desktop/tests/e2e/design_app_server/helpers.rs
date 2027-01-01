//! The steps the live app specs share (`design-mode-helpers.ts` and the specs' own helpers),
//! on the real app: the person's clicks and keys, and `designApp:status:get`'s snapshot.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use aiden_design_core::design_app::{DesignAppPhase, DesignAppProblem, DesignAppStatus};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, E2E_WORKSPACE_ID, Node, Options};
use aiden_shell::top_bar::TITLE_KEY;

pub(crate) const WORKSPACE_NAME: &str = "Aiden E2E workspace";
pub(crate) const CHIP_KEY: &str = "design-app-chip-trigger";

pub(crate) fn repo(path: &str) -> PathBuf {
    aiden_rune_test::repo_root().join(path)
}

/// The fixture's app environment: the machine's `PATH` (as `fixtures.ts` passes it on), so the
/// app finds the same Node and npm, plus the spec's own `appEnvironment`.
pub(crate) fn launch(env: &[(&str, &str)]) -> AppHarness {
    let path = crate::snap_env("PATH").unwrap_or_default();
    let mut options =
        Options::default().with_workspace(WORKSPACE_NAME).with_env("AIDEN_ANALYTICS", "0").with_env("PATH", &path);
    for (key, value) in env {
        options = options.with_env(key, value);
    }
    AppHarness::launch(options)
}

pub(crate) fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("a parent folder")).expect("the folder is made");
    std::fs::write(path, text).expect("the file is written");
}

/// A copy of tests/fixtures/design-app-server with an empty node_modules, so nothing installs.
pub(crate) fn seed_app(dir: &Path, dev: &str, predev: Option<&str>) {
    std::fs::create_dir_all(dir.join("node_modules")).expect("node_modules");
    std::fs::copy(repo("tests/fixtures/design-app-server/server.mjs"), dir.join("server.mjs")).expect("server.mjs");
    let mut scripts = serde_json::json!({ "dev": dev });
    if let Some(predev) = predev {
        scripts["predev"] = predev.into();
    }
    let package = serde_json::json!({ "name": "landing", "private": true, "devDependencies": { "vite": "*" }, "scripts": scripts });
    write(&dir.join("package.json"), &format!("{}\n", serde_json::to_string_pretty(&package).expect("json")));
}

#[track_caller]
pub(crate) fn wait_long(app: &mut AppHarness, what: &str, ms: u64, pred: impl Fn(&AppHarness) -> bool) {
    let watch = aiden_e2e::Stopwatch::start();
    while !app.try_wait_until(100, &pred) {
        assert!(
            !watch.passed(Duration::from_millis(ms)),
            "timed out waiting for {what}\nchip: {:?}\ntoasts: {:?}\ntree: {}",
            chip_text(app),
            app.state().live_toasts(),
            app.h.tree()
        );
    }
}

/// Keeps the app running for `ms` of real time.
pub(crate) fn run_for(app: &mut AppHarness, ms: u64) {
    let watch = aiden_e2e::Stopwatch::start();
    while !watch.passed(Duration::from_millis(ms)) {
        app.try_wait_until(50, &|_| false);
    }
}

pub(crate) fn choose_workspace(app: &mut AppHarness) {
    let picker = |a: &AppHarness| {
        a.all("button").into_iter().find(|b| b.name().is_some_and(|n| n.ends_with("Choose a workspace.")))
    };
    app.wait_until("the workspace picker", |a| picker(a).is_some_and(|n| a.hittable(&n)));
    let node = picker(app).expect("the picker");
    app.h.click_node(&node);
    app.pump();
    app.click_starting("option", WORKSPACE_NAME);
    app.wait_until("the picker to close", |a| a.starting_with("option", WORKSPACE_NAME).is_none());
}

/// Sends the first message, then names the chat after it.
pub(crate) fn send_first_message(app: &mut AppHarness, text: &str) {
    app.send(text);
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("the chat title menu", |a| a.h.by_key(TITLE_KEY).is_some() && a.state().top.persisted);
    app.click_key(TITLE_KEY);
    app.click_role("menuitem", "Rename\u{2026}");
    app.wait_until("the rename dialog", |a| a.role("dialog", "Rename chat").is_some());
    app.fill(aiden_shell::dialogs::RENAME_INPUT, text);
    app.click_button("Save");
    app.wait_until("the rename dialog to close", |a| a.role("dialog", "Rename chat").is_none());
    app.wait_until("the chat's new name", |a| {
        a.h.by_key(TITLE_KEY).and_then(|n| n.name().map(str::to_owned)).as_deref() == Some(text)
    });
}

pub(crate) fn slash(app: &mut AppHarness, command: &str) {
    app.send(command);
    app.wait_until("the command to leave the composer", |a| {
        a.h.by_key(aiden_desktop::view::COMPOSER_INPUT_KEY)
            .is_some_and(|n| !n.info.text.as_deref().unwrap_or_default().contains("/design"))
    });
}

pub(crate) fn canvas(app: &AppHarness) -> Option<Node> {
    app.role("region", "Design canvas")
}

/// Sizes the window, opens a chat in the seeded workspace and turns design mode on.
pub(crate) fn open_design_chat(app: &mut AppHarness, title: &str) -> String {
    app.finish_lm_studio_onboarding();
    app.wait_for_toasts_to_clear();
    app.resize((1440.0, 900.0));
    choose_workspace(app);
    send_first_message(app, title);
    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    slash(app, "/design");
    app.wait_until("the design canvas", |a| canvas(a).is_some());
    chat_id
}

/// `designApp:status:get` for the chat's workspace.
pub(crate) fn apps(app: &AppHarness, chat_id: &str) -> Vec<DesignAppStatus> {
    let design = &app.state().services.design;
    let workspace = design.chat_record(chat_id).expect("the chat's record").workspace_id;
    design.block_on_runtime(async { design.app_servers.snapshot(&workspace).await }).expect("a snapshot").apps
}

pub(crate) fn app_at(app: &AppHarness, chat_id: &str, root: &str) -> Option<DesignAppStatus> {
    apps(app, chat_id).into_iter().find(|a| a.app_root == root)
}

pub(crate) fn root_app(app: &AppHarness, chat_id: &str) -> Option<DesignAppStatus> {
    app_at(app, chat_id, ".")
}

pub(crate) fn phase(app: &AppHarness, chat_id: &str) -> Option<DesignAppPhase> {
    root_app(app, chat_id).map(|a| a.phase)
}

pub(crate) fn declined(app: &AppHarness, chat_id: &str) -> bool {
    root_app(app, chat_id).is_some_and(|a| a.problem == Some(DesignAppProblem::ConsentDeclined))
}

/// `getByRole("group", { name: /^Run .* app\?$/u })`.
pub(crate) fn run_card(app: &AppHarness) -> Option<Node> {
    app.all("group").into_iter().find(|n| n.name().is_some_and(|n| n.starts_with("Run ") && n.ends_with(" app?")))
}

pub(crate) fn wait_card(app: &mut AppHarness) -> Node {
    wait_long(app, "the run-app card", 20_000, |a| run_card(a).is_some());
    run_card(app).expect("the card")
}

/// Every text inside `node`, joined, as `toContainText` reads it.
pub(crate) fn text_in(app: &AppHarness, node: &Node) -> String {
    let prefix = format!("{}/", node.info.path);
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && (e.path == node.info.path || e.path.starts_with(&prefix)))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn button_in(app: &AppHarness, node: &Node, name: &str) -> Option<Node> {
    app.within(&node.info.path, "button").into_iter().find(|b| b.name() == Some(name))
}

#[track_caller]
pub(crate) fn click_in(app: &mut AppHarness, node: &Node, name: &str) {
    let (path, what) = (node.info.path.clone(), format!("{name} to take clicks"));
    let find = move |a: &AppHarness, name: &str| {
        a.within(&path, "button").into_iter().find(|b| b.name() == Some(name) && a.hittable(b))
    };
    app.wait_until(&what, |a| find(a, name).is_some());
    let button = find(app, name).expect("the button");
    app.h.click_node(&button);
    app.pump();
}

/// Allow on the run card; the card goes.
pub(crate) fn allow(app: &mut AppHarness) {
    let card = wait_card(app);
    click_in(app, &card, "Allow");
    app.wait_until("the card to go", |a| run_card(a).is_none());
}

/// Allow on the card, then wait until the app runs; returns its origin.
pub(crate) fn allow_and_run(app: &mut AppHarness, chat_id: &str) -> String {
    allow(app);
    let id = chat_id.to_owned();
    wait_long(app, "the app to run", 60_000, move |a| {
        let root = root_app(a, &id);
        assert!(root.as_ref().is_none_or(|r| r.phase != DesignAppPhase::Crashed), "the app stopped: {root:?}");
        root.is_some_and(|r| r.phase == DesignAppPhase::Running)
    });
    let origin = root_app(app, chat_id).and_then(|a| a.origin).expect("an origin");
    assert!(port_of(&origin) > 0, "{origin}");
    origin
}

/// The port of `http://127.0.0.1:<port>`.
pub(crate) fn port_of(origin: &str) -> u16 {
    origin.strip_prefix("http://127.0.0.1:").and_then(|p| p.parse().ok()).expect("http://127.0.0.1:<port>")
}

/// Whether the loopback server on `origin` answers 200.
pub(crate) fn answers(origin: &str) -> bool {
    let timeout = Duration::from_secs(2);
    let Ok(mut stream) =
        std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], port_of(origin))), timeout)
    else {
        return false;
    };
    let (Ok(()), Ok(())) = (stream.set_read_timeout(Some(timeout)), stream.set_write_timeout(Some(timeout))) else {
        return false;
    };
    let mut reply = String::new();
    stream.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").is_ok()
        && stream.read_to_string(&mut reply).is_ok()
        && reply.starts_with("HTTP/1.1 200")
}

pub(crate) fn chip(app: &AppHarness) -> Option<Node> {
    app.starting_with("button", "Live app:")
}

pub(crate) fn chip_text(app: &AppHarness) -> Option<String> {
    chip(app).map(|n| text_in(app, &n))
}

#[track_caller]
pub(crate) fn wait_chip(app: &mut AppHarness, text: &str, ms: u64) {
    wait_long(app, &format!("the chip to say {text}"), ms, |a| chip_text(a).as_deref() == Some(text));
}

pub(crate) fn menu(app: &AppHarness) -> Option<Node> {
    app.all("menu").into_iter().next()
}

#[track_caller]
pub(crate) fn open_menu(app: &mut AppHarness) -> Node {
    app.click_key(CHIP_KEY);
    app.wait_until("the chip's menu", |a| menu(a).is_some());
    menu(app).expect("the menu")
}

pub(crate) fn close_menu(app: &mut AppHarness) {
    app.press("Escape");
    app.wait_until("the menu to close", |a| menu(a).is_none());
}

pub(crate) fn items(app: &AppHarness, menu: &Node) -> Vec<String> {
    app.within(&menu.info.path, "menuitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

#[track_caller]
pub(crate) fn choose(app: &mut AppHarness, item: &str) {
    open_menu(app);
    app.click_role("menuitem", item);
    app.wait_until("the menu to close", |a| menu(a).is_none());
}

/// The browser panel's servers for the seeded workspace.
pub(crate) fn browser_servers(app: &AppHarness) -> Vec<aiden_browser::types::BrowserServer> {
    app.state().browser.servers.servers(E2E_WORKSPACE_ID)
}
