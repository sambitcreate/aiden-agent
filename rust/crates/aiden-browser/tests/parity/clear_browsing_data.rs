//! Rust-only: the browser menu's Clear cookies and Clear cache, and a deleted profile's data,
//! against the real bundled engine and a loopback page.

#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_browser::engine::{BrowserEngine, BrowsingData, SidecarBrowserEngine, UserAction};
use serde_json::json;

use crate::generative_ui_containment::bundled_browser_engine;

/// A page at `/` and a file at `/cached` that the browser may keep for an hour. Returns the origin
/// and how often `/cached` was asked for.
fn site() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let origin = format!("http://{}", listener.local_addr().expect("addr"));
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let count = Arc::clone(&count);
            std::thread::spawn(move || {
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let request = lines.next().unwrap_or_default();
                lines.take_while(|line| !line.is_empty()).for_each(drop);
                let (kind, extra, body) = if request.contains("/cached") {
                    count.fetch_add(1, Ordering::SeqCst);
                    ("text/plain", "cache-control: max-age=3600\r\n", "kept")
                } else {
                    ("text/html", "cache-control: no-store\r\n", "<title>Site</title>")
                };
                let head = format!("HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\n{extra}content-length: {}", body.len());
                drop((&stream).write_all(format!("{head}\r\nconnection: close\r\n\r\n{body}").as_bytes()));
            });
        }
    });
    (origin, asked)
}

fn eval(engine: &SidecarBrowserEngine, tab: &str, expression: &str) -> String {
    let reply = engine.interact(tab, "evaluate", json!({ "expression": expression })).expect("evaluate");
    reply["value"].as_str().unwrap_or_default().to_owned()
}

const KEEP: &str = "document.cookie = 'visit=1; max-age=3600'; localStorage.setItem('visit', '1');
    (async () => {
        const open = indexedDB.open('visits', 1);
        await new Promise((done) => { open.onsuccess = open.onerror = done; });
        open.result.close();
        return 'kept';
    })()";
const KEPT: &str = "(async () => [
        document.cookie, String(localStorage.getItem('visit')), (await indexedDB.databases()).map((d) => d.name).join(),
    ].join('|'))()";
const FETCH_CACHED: &str = "(async () => (await fetch('/cached')).text())()";

/// Opens the site in `profile` as tab `tab` and lets it keep a cookie, a value and a database.
fn visit(engine: &SidecarBrowserEngine, origin: &str, tab: &str, profile: &str) {
    engine.create_page(UserAction::explicit(), "ws", tab, profile, Some(origin)).expect("open the site");
    assert_eq!(eval(engine, tab, KEEP), "kept");
    assert_eq!(eval(engine, tab, KEPT), "visit=1|1|visits");
}

#[test]
fn clear_cookies_and_clear_cache_each_clear_their_own_part_of_one_profile() {
    let (origin, asked) = site();
    let engine = SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral();
    visit(&engine, &origin, "tab-default", "default");
    visit(&engine, &origin, "tab-work", "profile-work");
    for _ in 0..2 {
        assert_eq!(eval(&engine, "tab-work", FETCH_CACHED), "kept");
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1, "the second read came from the cache");

    engine.clear_browsing_data("profile-work", BrowsingData::Sites).expect("clear cookies");
    engine.reload("tab-work", false).expect("reload");
    assert_eq!(eval(&engine, "tab-work", KEPT), "|null|", "cookies, local storage and databases are gone");
    assert_eq!(eval(&engine, "tab-default", KEPT), "visit=1|1|visits", "another profile keeps its own");
    assert_eq!(eval(&engine, "tab-work", FETCH_CACHED), "kept");
    assert_eq!(asked.load(Ordering::SeqCst), 1, "the cache is not a cookie");

    engine.clear_browsing_data("profile-work", BrowsingData::Cache).expect("clear cache");
    assert_eq!(eval(&engine, "tab-work", FETCH_CACHED), "kept");
    assert_eq!(asked.load(Ordering::SeqCst), 2, "the file is read again");
    engine.clear_browsing_data("default", BrowsingData::Sites).expect("clear the default profile");
    engine.reload("tab-default", false).expect("reload");
    assert_eq!(eval(&engine, "tab-default", KEPT), "|null|");
    engine.shutdown();
}

/// `profile_delete` erases the profile: a profile made with the same id later finds nothing.
#[test]
fn a_deleted_profiles_data_is_erased_with_the_engine_running_or_stopped() {
    let (origin, _) = site();
    let dir = tempfile::tempdir().expect("profile dir");
    let launch = || SidecarBrowserEngine::with_binary(bundled_browser_engine()).with_profile_dir(dir.path().to_owned());
    let engine = launch();
    engine.clear_profile_data("profile-work").expect("a profile that kept nothing");
    assert!(!engine.is_running(), "nothing to erase starts nothing");

    visit(&engine, &origin, "tab", "profile-work");
    engine.close_page("tab").expect("close");
    engine.clear_profile_data("profile-work").expect("erase while it runs");
    engine.create_page(UserAction::explicit(), "ws", "tab", "profile-work", Some(&origin)).expect("open again");
    assert_eq!(eval(&engine, "tab", KEPT), "|null|");
    assert_eq!(eval(&engine, "tab", KEEP), "kept");
    engine.shutdown();

    let engine = launch();
    engine.clear_profile_data("profile-work").expect("erase while it is stopped");
    assert!(!engine.is_running());
    engine.create_page(UserAction::explicit(), "ws", "tab", "profile-work", Some(&origin)).expect("open after");
    assert_eq!(eval(&engine, "tab", KEPT), "|null|");
    engine.shutdown();
}

/// Emptying a large cache takes seconds. The engine goes on with other requests meanwhile, or the next
/// browser action would stand still, and the app's window with it.
#[test]
fn a_command_that_takes_long_does_not_hold_up_another_page() {
    let (origin, _) = site();
    let engine = Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    for tab in ["busy", "free"] {
        engine.create_page(UserAction::explicit(), "ws", tab, "default", Some(&origin)).expect("open the site");
    }
    let (told, ended) = std::sync::mpsc::channel();
    let long = {
        let engine = Arc::clone(&engine);
        std::thread::spawn(move || {
            // Answers when the page is told to go on, as a clear does when the disk is done.
            let wait = "new Promise((done) => { document.title = 'waiting'; window.goOn = done; })";
            let command =
                json!({ "method": "Runtime.evaluate", "params": { "expression": wait, "awaitPromise": true } });
            told.send(engine.interact("busy", "cdp", command)).expect("the test listens");
        })
    };
    while eval(&engine, "busy", "document.title") != "waiting" {
        assert!(ended.try_recv().is_err(), "the command ended before the page was told to go on");
    }
    assert_eq!(eval(&engine, "free", "document.title"), "Site");
    assert!(ended.try_recv().is_err(), "both answers came while the command was still open");
    eval(&engine, "busy", "window.goOn(); 'told'");
    ended.recv().expect("an answer").expect("the command ends well");
    long.join().expect("thread");
    engine.shutdown();
}
