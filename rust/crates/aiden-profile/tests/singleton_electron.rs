//! Drives the Electron that `package.json` pins against the Rust singleton, both ways, with
//! `rust/tools/ts-fixtures/storage/singleton-probe.mjs` (a windowless Electron main script with
//! a temporary `--user-data-dir`). Ignored by default because it launches Electron; run with
//! `cargo test -p aiden-profile --test singleton_electron -- --ignored --nocapture` after
//! `npm ci`.

#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::RandomIds;
use aiden_json::Value;
use aiden_profile::singleton::{ClaimOptions, RealHost, activate, claim};

fn probe_script() -> std::path::PathBuf {
    aiden_testkit::repo_path("rust/tools/ts-fixtures/storage/singleton-probe.mjs")
}

fn events(stdout: std::process::ChildStdout) -> mpsc::Receiver<Value> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(value) = aiden_json::parse(&line) {
                tx.send(value).ok();
            }
        }
    });
    rx
}

#[test]
#[ignore = "launches a windowless Electron; run on request"]
fn electron_second_launch_brings_the_rust_holder_forward() {
    let user_data = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let held = claim(
        user_data.path(),
        ClaimOptions {
            temp_dir: temp.path(),
            host: &RealHost,
            ids: &RandomIds,
            on_second_instance: Arc::new(move |m| {
                tx.lock().unwrap().send(m).ok();
            }),
        },
    )
    .unwrap();
    let mut electron = Command::new("node")
        .arg(probe_script())
        .args(["contend"])
        .arg(user_data.path())
        .arg("-")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = events(electron.stdout.take().unwrap());
    let locked = out.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(locked.get("gotLock"), Some(&Value::Bool(false)), "{locked:?}");
    let message = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(message.argv.iter().any(|a| a.starts_with("--user-data-dir=")));
    assert_eq!(message.additional_data, None);
    electron.wait().unwrap();
    held.release().unwrap();
}

#[test]
#[ignore = "launches a windowless Electron; run on request"]
fn a_rust_launch_brings_a_running_electron_forward() {
    let user_data = tempfile::tempdir().unwrap();
    let mut electron = Command::new("node")
        .arg(probe_script())
        .arg("hold")
        .arg(user_data.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = events(electron.stdout.take().unwrap());
    let locked = out.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(locked.get("gotLock"), Some(&Value::Bool(true)), "{locked:?}");
    activate(user_data.path(), "/tmp", &["aiden-desktop".into(), "--flag".into()], Duration::from_secs(10)).unwrap();
    let second = out.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(second.get("event").and_then(Value::as_str), Some("second-instance"));
    assert_eq!(second.get("workingDirectory").and_then(Value::as_str), Some("/tmp"));
    drop(electron.stdin.take());
    let status = electron.wait().unwrap();
    assert!(status.success(), "{status:?}");
}
