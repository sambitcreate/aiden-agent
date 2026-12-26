//! Rust-only: the one-shot `--html-snapshot` worker, a browser of its own that ends after one picture
//! (the Electron app keeps its hidden window for the next one). Shutting Chromium down takes seconds on
//! a busy computer, so the picture must not wait for it.

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Command, Stdio};
use std::time::Duration;

use aiden_browser::engine::{
    BrowserEngine as _, BrowserEngineError, HtmlSnapshotOutput, HtmlSnapshotRequest, SidecarBrowserEngine,
};
use aiden_core::Clock as _;
use aiden_genui_core::snapshot_core::CancelSignal;
use serde_json::json;

use crate::generative_ui_containment::bundled_browser_engine;

const GUEST: &str = "<p>Total 42</p><script>addEventListener('load', () => parent.postMessage({ type: 'aiden:generative-ui:resize', height: 120 }, '*'))</script>";

/// Both pipes of the worker are one file, so the lines in it are in the order it wrote them.
#[test]
fn the_worker_says_its_browser_is_up_and_answers_before_it_shuts_chromium_down() {
    let dir = tempfile::tempdir().expect("dir");
    let written = dir.path().join("written");
    let out = std::fs::File::create(&written).expect("file");
    let mut command = Command::new(bundled_browser_engine());
    command.arg("--html-snapshot");
    command.env("AIDEN_BROWSER_PROFILE", dir.path().join("profile")).env("AIDEN_BROWSER_MOCK_KEYCHAIN", "1");
    command.stdin(Stdio::piped()).stderr(out.try_clone().expect("the same file")).stdout(out);
    let mut worker = aiden_core::spawn_lock::spawn(&mut command).expect("start the worker");
    let request =
        json!({ "guestHtml": GUEST, "columnWidth": 720, "padding": 16, "timeoutMs": 60_000, "announceBrowser": true });
    writeln!(worker.stdin.take().expect("stdin"), "{request}").expect("send the request");
    let end = worker.wait().expect("the worker ends");
    let written = std::fs::read(&written).expect("what the worker wrote");
    let written = String::from_utf8_lossy(&written);
    assert!(end.success(), "{end}: {}", written.chars().take(2_000).collect::<String>());
    let up = written.find(r#"{"browserUp":true}"#).expect("the browser is up");
    let picture = written.find(r#""pngBase64""#).expect("a picture");
    let shutdown = written.find("aiden-browser-engine: shutting Chromium down").expect("a clean end");
    assert!(up < picture, "the browser was up only after the picture");
    assert!(picture < shutdown, "the picture waited for Chromium to shut down");
}

/// A stand-in for the worker that writes its process id and then does `then` with the request read.
fn stand_in(then: &str) -> (tempfile::TempDir, SidecarBrowserEngine) {
    let dir = tempfile::tempdir().expect("dir");
    let worker = dir.path().join("worker");
    let script = format!("#!/bin/sh\necho $$ > '{}'\nread -r request\n{then}\n", dir.path().join("pid").display());
    std::fs::write(&worker, script).expect("worker");
    std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    (dir, SidecarBrowserEngine::with_binary(worker))
}

fn capture(engine: &SidecarBrowserEngine, signal: &CancelSignal) -> Result<HtmlSnapshotOutput, BrowserEngineError> {
    let request =
        HtmlSnapshotRequest { guest_html: GUEST.to_owned(), column_width: 720, padding: 16, timeout_ms: 20_000 };
    engine.capture_html_snapshot(&request, signal)
}

/// Whether the stand-in was still running.
fn kill(dir: &tempfile::TempDir) -> bool {
    let pid = std::fs::read_to_string(dir.path().join("pid")).expect("pid");
    let kill = Command::new("/bin/kill").args(["-KILL", pid.trim()]).stderr(Stdio::null()).status().expect("kill");
    kill.success()
}

#[test]
fn a_picture_is_there_while_its_worker_is_still_shutting_down() {
    let answer = json!({ "pngBase64": "cG5n", "width": 752, "height": 152 });
    // With the line that says the browser is up, and as an engine without it answers.
    for up in ["echo '{\"browserUp\":true}'\n", ""] {
        let (dir, engine) = stand_in(&format!("{up}echo '{answer}'\nexec sleep 25"));
        let picture = capture(&engine, &CancelSignal::new()).expect("the picture");
        assert_eq!((picture.png.as_slice(), picture.width, picture.height), (b"png".as_slice(), 752, 152));
        assert!(kill(&dir), "the capture waited until its worker had ended");
    }
}

/// Stop and quit abort the signal, and nothing may be left behind in either phase.
#[test]
fn an_aborted_capture_ends_its_worker_at_once_whether_its_browser_is_up_or_not() {
    for up in ["", "echo '{\"browserUp\":true}'\n"] {
        let (dir, engine) = stand_in(&format!("{up}: > \"$0.ready\"\nexec sleep 25"));
        let signal = CancelSignal::new();
        let capture = {
            let signal = signal.clone();
            std::thread::spawn(move || capture(&engine, &signal))
        };
        while !dir.path().join("worker.ready").exists() && !capture.is_finished() {
            std::thread::park_timeout(Duration::from_millis(5));
        }
        let clock = aiden_core::SystemClock::new();
        signal.abort();
        assert!(capture.join().expect("the capture").is_err());
        assert!(clock.monotonic() < Duration::from_secs(10), "the capture waited for its worker");
        assert!(!kill(&dir), "the worker outlived its capture");
    }
}
