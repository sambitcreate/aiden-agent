//! Rust-only: the one-shot `--html-snapshot` worker, a browser of its own that ends after one picture
//! (the Electron app keeps its hidden window for the next one). Shutting Chromium down takes seconds on
//! a busy computer, so the picture must not wait for it.

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Command, Stdio};

use aiden_browser::engine::{BrowserEngine as _, HtmlSnapshotRequest, SidecarBrowserEngine};
use serde_json::json;

use crate::generative_ui_containment::bundled_browser_engine;

const GUEST: &str = "<p>Total 42</p><script>addEventListener('load', () => parent.postMessage({ type: 'aiden:generative-ui:resize', height: 120 }, '*'))</script>";

/// Both pipes of the worker are one file, so the lines in it are in the order it wrote them.
#[test]
fn the_worker_answers_before_it_shuts_chromium_down() {
    let dir = tempfile::tempdir().expect("dir");
    let written = dir.path().join("written");
    let out = std::fs::File::create(&written).expect("file");
    let mut command = Command::new(bundled_browser_engine());
    command.arg("--html-snapshot");
    command.env("AIDEN_BROWSER_PROFILE", dir.path().join("profile")).env("AIDEN_BROWSER_MOCK_KEYCHAIN", "1");
    command.stdin(Stdio::piped()).stderr(out.try_clone().expect("the same file")).stdout(out);
    let mut worker = aiden_core::spawn_lock::spawn(&mut command).expect("start the worker");
    let request = json!({ "guestHtml": GUEST, "columnWidth": 720, "padding": 16, "timeoutMs": 60_000 });
    writeln!(worker.stdin.take().expect("stdin"), "{request}").expect("send the request");
    let end = worker.wait().expect("the worker ends");
    let written = std::fs::read(&written).expect("what the worker wrote");
    let written = String::from_utf8_lossy(&written);
    assert!(end.success(), "{end}: {}", written.chars().take(2_000).collect::<String>());
    let picture = written.find(r#""pngBase64""#).expect("a picture");
    let shutdown = written.find("aiden-browser-engine: shutting Chromium down").expect("a clean end");
    assert!(picture < shutdown, "the picture waited for Chromium to shut down");
}

#[test]
fn a_picture_is_there_while_its_worker_is_still_shutting_down() {
    let dir = tempfile::tempdir().expect("dir");
    let (worker, pid) = (dir.path().join("worker"), dir.path().join("pid"));
    let script = format!(
        "#!/bin/sh\necho $$ > '{}'\nread -r request\necho '{}'\nexec sleep 25\n",
        pid.display(),
        json!({ "pngBase64": "cG5n", "width": 752, "height": 152 })
    );
    std::fs::write(&worker, script).expect("worker");
    std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let request =
        HtmlSnapshotRequest { guest_html: GUEST.to_owned(), column_width: 720, padding: 16, timeout_ms: 20_000 };

    let picture = SidecarBrowserEngine::with_binary(worker).capture_html_snapshot(&request).expect("the picture");
    assert_eq!((picture.png.as_slice(), picture.width, picture.height), (b"png".as_slice(), 752, 152));

    let pid = std::fs::read_to_string(pid).expect("pid");
    let stopped = Command::new("/bin/kill").args(["-KILL", pid.trim()]).status().expect("kill");
    assert!(stopped.success(), "the capture waited until its worker had ended");
}
