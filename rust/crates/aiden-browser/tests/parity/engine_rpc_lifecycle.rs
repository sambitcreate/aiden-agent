//! Rust-only: the sidecar engine's request bookkeeping, against a tiny `/bin/sh` stand-in for the
//! engine binary (no CEF, no network). A request the engine never answers times out without
//! leaving its reply waiter behind; a tab's frame is copied only when it changed; and each new
//! engine process reports a new process generation, so holders of tab ids from a dead process
//! know to re-create them.

#![cfg(unix)]

use std::path::PathBuf;
use std::time::Duration;

use aiden_browser::engine::{BrowserEngine, BrowserEngineError, SidecarBrowserEngine};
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
