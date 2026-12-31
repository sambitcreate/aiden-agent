//! Rust-only: the sidecar engine's request bookkeeping, against a tiny `/bin/sh` stand-in for the
//! engine binary (no CEF, no network). A request the engine never answers times out without
//! leaving its reply waiter behind; a tab's frame is copied only when it changed; and each new
//! engine process reports a new process generation, so holders of tab ids from a dead process
//! know to re-create them.

#![cfg(unix)]

use std::path::PathBuf;
use std::time::Duration;

use aiden_browser::engine::{BrowserEngine, BrowserEngineError, PageIcon, SidecarBrowserEngine};
use serde_json::json;

/// A stub engine binary running `body` as its shell script.
fn stub(body: &str) -> (tempfile::TempDir, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("stub dir");
    let bin = dir.path().join("aiden-browser-engine");
    std::fs::write(&bin, format!("#!/bin/sh\n{body}\n")).expect("write stub");
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("chmod stub");
    (dir, bin)
}

#[test]
fn an_engine_from_before_pdf_pages_says_so() {
    let (_dir, bin) = stub(
        r#"while IFS= read -r line; do
  id=${line#*\"id\":}; id=${id%%[,\}]*}
  printf '{"id":%s,"error":"Unknown sidecar method: create_pdf_page"}\n' "$id"
done"#,
    );
    let engine = SidecarBrowserEngine::with_binary(bin);
    let page = aiden_browser::guest_page::PdfPage {
        tab_id: "pdf".to_owned(),
        name: "report.pdf".to_owned(),
        bytes: b"%PDF-1.4".to_vec(),
        width: 300.0,
        height: 200.0,
        scale: 1.0,
    };
    let error = engine.create_pdf_page(&page).expect_err("no such page").to_string();
    assert_eq!(error, "The browser engine on this computer is too old to show PDFs.");
}

#[test]
fn a_request_the_engine_never_answers_times_out_and_drops_its_waiter() {
    let (_dir, bin) = stub("while IFS= read -r line; do :; done");
    let engine = SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_millis(300));
    for _ in 0..3 {
        let err = engine.interact("tab", "evaluate", json!({ "expression": "1" })).expect_err("no reply");
        assert!(matches!(err, BrowserEngineError::Timeout(300)), "{err:?}");
    }
    assert!(engine.is_running(), "a slow engine is not a crashed one");
    assert_eq!(engine.pending_replies(), 0, "every timed-out request removed its waiter");
    engine.shutdown();
}

#[test]
fn a_frame_is_handed_out_only_when_it_changed() {
    // One 1x1 frame (id 7) for tab "t", then silence.
    let (_dir, bin) = stub(
        r#"printf '%s\n' '{"event":"frame","params":{"tabId":"t","width":1,"height":1,"frameId":7,"bgraBase64":"AAAA/w=="}}'
while IFS= read -r line; do :; done"#,
    );
    let engine = SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_millis(300));
    drop(engine.interact("t", "evaluate", json!({ "expression": "1" })));
    assert_eq!(engine.latest_frame("t").map(|f| f.frame_id), Some(7), "the stub's frame arrived");
    assert!(engine.latest_frame_if_changed("t", Some(7)).is_none(), "the drawn frame is not copied again");
    let fresh = engine.latest_frame_if_changed("t", None).expect("a frame nobody drew yet");
    assert_eq!((fresh.width, fresh.height, fresh.frame_id, fresh.bgra.len()), (1, 1, 7, 4));
    assert_eq!(engine.latest_frame_if_changed("t", Some(6)).map(|f| f.frame_id), Some(7));
    assert!(engine.latest_frame_if_changed("other", None).is_none());
    engine.shutdown();
}

#[test]
fn each_new_engine_process_reports_a_new_process_generation() {
    // An engine that dies on its first request.
    let (_dir, bin) = stub("exit 3");
    let engine = SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_secs(5));
    assert_eq!(engine.process_generation(), 0, "nothing started yet");
    let first = engine.interact("t", "evaluate", json!({})).expect_err("the engine died");
    assert!(matches!(first, BrowserEngineError::ProcessCrashed(_)), "{first:?}");
    let after_first = engine.process_generation();
    assert_eq!(after_first, 1);
    drop(engine.interact("t", "evaluate", json!({})));
    assert_eq!(engine.process_generation(), 2, "the respawned process is a new generation");
    engine.shutdown();
}

/// Everybody who waited for the engine that died learns it, and the last of them may do so when another
/// one has started a new engine already.
#[test]
fn an_engine_that_died_does_not_take_the_next_one_along() {
    let (_dir, bin) = stub(
        r#"if [ -e "$0.died" ]; then
  while IFS= read -r line; do id=${line#*\"id\":}; printf '{"id":%s,"result":{}}\n' "${id%%,*}"; done
else
  for n in 1 2 3 4 5 6 7 8; do IFS= read -r line; done
  : > "$0.died"
fi"#,
    );
    let engine = SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_secs(20));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let died = engine.interact("t", "evaluate", json!({})).expect_err("the first engine died");
                assert!(matches!(died, BrowserEngineError::ProcessCrashed(_)), "{died:?}");
                engine.interact("t", "evaluate", json!({})).expect("the second engine answers");
            });
        }
    });
    assert_eq!(engine.process_generation(), 2, "the second engine was left alone");
    engine.shutdown();
}

/// Another page has its own rules for pictures, and a tab's next page counts its documents afresh.
#[test]
fn only_the_document_that_named_an_icon_is_asked_for_it() {
    let update = |tab: &str, document: u64, icon: serde_json::Value| {
        let mut params = json!({ "tabId": tab, "url": "https://a.test/", "committedNavigation": document });
        params.as_object_mut().expect("an object").extend(icon.as_object().expect("an object").clone());
        format!("printf '%s\\n' '{}'\n", json!({ "event": "tab_update", "params": params }))
    };
    let named = |document: u64| json!({ "favicon": "https://a.test/icon.png", "faviconDocument": document });
    let script = [
        update("open", 2, named(2)),
        update("moved on", 1, named(1)),
        update("moved on", 2, named(1)),
        update("new page", 1, named(1)),
        update("new page", 1, json!({ "favicon": null, "faviconDocument": 0 })),
        update("older engine", 3, json!({ "favicon": "https://a.test/icon.png" })),
        r#"read -r _; printf '{"id":1,"result":{}}\n'; read -r _"#.to_owned(),
    ];
    let (_dir, bin) = stub(&script.concat());
    let engine = SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_secs(5));
    engine.interact("open", "evaluate", json!({})).expect("the updates came before the reply");
    let document = |tab: &str| engine.page_icon(tab).map(|icon| icon.document);
    assert_eq!((document("open"), document("older engine")), (Some(2), Some(3)));
    assert_eq!((document("moved on"), document("new page")), (None, None));
    assert!(engine.page_favicon("moved on").is_some(), "the strip keeps the address meanwhile");
    engine.shutdown();
}

/// An engine that nobody asked for would run empty until Aiden quits.
#[test]
fn a_favicon_does_not_start_an_engine() {
    // The first request, for an icon, never gets to an engine.
    let (_dir, bin) = stub(r#"read -r _; printf '{"id":2,"result":{}}\n'"#);
    let engine = SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_secs(5));
    let icon = PageIcon { url: "https://a.test/icon.png".to_owned(), document: 1 };
    let not_running = |engine: &SidecarBrowserEngine| {
        let error = engine.favicon_image("t", &icon).expect_err("no engine");
        assert!(matches!(error, BrowserEngineError::ProcessCrashed(_)), "{error:?}");
    };
    not_running(&engine);
    assert_eq!(engine.process_generation(), 0);

    // This one answers a request and dies, which the next request notices.
    engine.interact("t", "evaluate", json!({})).expect("the first request");
    not_running(&engine);
    not_running(&engine);
    assert_eq!(engine.process_generation(), 1, "a new engine was started for a favicon");
    engine.shutdown();
}

/// Exit code 40 is the engine that left without `cef::shutdown` because DevTools did not close in time.
#[test]
fn an_engine_that_was_asked_to_quit_may_end_with_any_code() {
    let (_dir, bin) = stub(
        r#"IFS= read -r line
printf '{"id":1,"result":{"ready":true}}\n'
IFS= read -r line
exit 40"#,
    );
    let engine = SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_secs(5));
    engine.interact("t", "evaluate", json!({})).expect("the stub answers");
    engine.shutdown();
    assert!(!engine.is_running());
    let refused = engine.interact("t", "evaluate", json!({})).expect_err("the app is quitting");
    assert!(matches!(refused, BrowserEngineError::SidecarUnavailable(_)), "not a crash: {refused:?}");
}

/// Main's quit fence (#1144): a page that asks for the engine while Aiden quits does not leave a new
/// engine process behind.
#[test]
fn an_engine_that_was_shut_down_does_not_start_again() {
    let (_dir, bin) = stub("exit 0");
    let engine = SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_secs(5));
    engine.shutdown();
    let refused = engine.interact("t", "evaluate", json!({})).expect_err("the app is quitting");
    assert!(
        matches!(&refused, BrowserEngineError::SidecarUnavailable(why) if why == "Aiden is quitting."),
        "{refused:?}"
    );
    assert_eq!(engine.process_generation(), 0, "nothing started");
}

/// The stub answers its first request with the cookie key the host asked for.
fn keychain_probe() -> (tempfile::TempDir, PathBuf) {
    stub(
        r#"IFS= read -r line
printf '{"id":1,"result":{"mockKeychain":"%s"}}\n' "${AIDEN_BROWSER_MOCK_KEYCHAIN:-}"
while IFS= read -r line; do :; done"#,
    )
}

#[test]
fn only_an_engine_given_the_os_keychain_is_allowed_to_use_it() {
    // Every engine a test (or anything but the desktop app's own) starts uses the mock key.
    let (_dir, bin) = keychain_probe();
    let engine = SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_secs(5));
    let asked = engine.interact("t", "evaluate", json!({})).expect("the stub answers");
    assert_eq!(asked["mockKeychain"], "1");
    engine.shutdown();

    // The app's own engine (`with_os_keychain`) leaves the Keychain-backed key in place.
    let (_dir, bin) = keychain_probe();
    let engine = SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_secs(5)).with_os_keychain();
    let asked = engine.interact("t", "evaluate", json!({})).expect("the stub answers");
    assert_eq!(asked["mockKeychain"], "");
    engine.shutdown();
}

/// Emptying a cache on a busy disk outlasts the 10 s one command gets: the host asks until it is done,
/// but not for ever. The stub's cache clear times out `slow` times.
fn slow_cache_engine(slow: u32) -> (tempfile::TempDir, SidecarBrowserEngine) {
    let (dir, bin) = stub(&format!(
        r#"asked=0
while IFS= read -r line; do
  id=${{line#*'"id":'}}; id=${{id%%,*}}
  reply='"result":{{"tabId":"t","url":"","title":""}}'
  case "$line" in *Network.clearBrowserCache*)
    asked=$((asked + 1))
    [ $asked -le {slow} ] && reply='"error":"CDP Network.clearBrowserCache timed out"';;
  esac
  printf '{{"id":%d,%s}}\n' "$id" "$reply"
done"#
    ));
    (dir, SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_secs(5)))
}

#[test]
fn a_cache_that_takes_longer_than_one_command_to_empty_is_waited_for() {
    use aiden_browser::engine::BrowsingData;
    let (_dir, engine) = slow_cache_engine(3);
    engine.clear_browsing_data("default", BrowsingData::Cache).expect("done at the fourth ask");
    engine.shutdown();
    let (_dir, engine) = slow_cache_engine(100);
    let error = engine.clear_browsing_data("default", BrowsingData::Cache).expect_err("it never ends");
    assert!(error.to_string().contains("timed out"), "{error}");
    engine.shutdown();
}

/// Without the partition the engine cannot tell a saved profile from a private one.
#[test]
fn every_cookie_request_names_its_profile_and_partition() {
    let log = tempfile::NamedTempFile::new().expect("log");
    let (_dir, bin) = stub(&format!(
        r#"while IFS= read -r line; do
  printf '%s\n' "$line" >> '{}'
  id=${{line#*'"id":'}}; id=${{id%%,*}}
  printf '{{"id":%d,"result":{{"imported":1}}}}\n' "$id"
done"#,
        log.path().display()
    ));
    let engine = SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_secs(5));
    assert_eq!(engine.import_cookies("profile-work", vec![json!({ "name": "k" })]).expect("import"), 1);
    engine.cookies_list(None).expect("list");
    engine.cookies_delete(None, None).expect("delete");
    let asked = std::fs::read_to_string(log.path()).expect("log");
    let asked: Vec<serde_json::Value> =
        asked.lines().map(|line| serde_json::from_str(line).expect("request")).collect();
    let named: Vec<_> = asked
        .iter()
        .filter(|request| request["method"].as_str().is_some_and(|method| method.contains("cookie")))
        .map(|request| (request["params"]["profileId"].clone(), request["params"]["partition"].clone()))
        .collect();
    let of = |id: &str| (json!(id), json!(aiden_browser::core_helpers::browser_partition(id, false)));
    assert_eq!(named, [of("profile-work"), of("default"), of("default")]);
    engine.shutdown();
}

/// The engine's own app inside another one, as `xtask package macos` lays it out and
/// `find_bundled_sidecar` finds it. Chromium once took the outer app for its own and ended at once,
/// so a packaged Aiden had no browser, while every other test starts the engine where it was built.
#[cfg(target_os = "macos")]
#[test]
fn the_engine_opens_pages_from_inside_a_packaged_app() {
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
            let (kind, target) = (entry.file_type().unwrap(), to.join(entry.file_name()));
            if kind.is_symlink() {
                std::os::unix::fs::symlink(std::fs::read_link(entry.path()).unwrap(), target).unwrap();
            } else if kind.is_dir() {
                copy(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let built = crate::generative_ui_containment::bundled_browser_engine();
    let dir = tempfile::tempdir().unwrap();
    let contents = dir.path().join("Aiden Agent.app/Contents");
    std::fs::create_dir_all(contents.join("MacOS")).unwrap();
    copy(built.ancestors().nth(3).unwrap(), &contents.join("Frameworks/Aiden Browser Engine.app"));

    let engine = SidecarBrowserEngine::with_binary(
        contents.join("MacOS/../Frameworks/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine"),
    )
    .ephemeral();
    let page = "data:text/html,<title>In the app</title>";
    engine
        .create_page(aiden_browser::engine::UserAction::explicit(), "packaged", "tab", "default", Some(page))
        .unwrap();
    let answer = engine.interact("tab", "evaluate", json!({ "expression": "6 * 7" })).unwrap();
    assert_eq!(answer["value"], 42);
}
