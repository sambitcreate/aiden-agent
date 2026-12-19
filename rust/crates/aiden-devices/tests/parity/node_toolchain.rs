//! port-of: main/services/node-toolchain.test.ts
//!
//! The rest of the file is in `aiden-design-canvas` (`tests/parity/node_toolchain.rs`).

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use aiden_devices::device_toolchain::{is_device_node_executable, login_shell_command_lookup_within};
use tempfile::TempDir;

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn env() -> HashMap<String, String> {
    HashMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())])
}

/// ts: isStandaloneNodeExecutable rejects the app binary and its links without running it
#[test]
fn is_standalone_node_executable_rejects_the_app_binary_and_its_links_without_running_it() {
    let dir = TempDir::new().unwrap();
    let app = dir.path().join("Aiden Agent");
    let marker = dir.path().join("launched");
    script(&app, &format!("touch '{}'", marker.display()));
    let symbolic = dir.path().join("node");
    let hard = dir.path().join("hard-node");
    std::os::unix::fs::symlink(&app, &symbolic).unwrap();
    std::fs::hard_link(&app, &hard).unwrap();
    for candidate in [&app, &symbolic, &hard] {
        assert!(!is_device_node_executable(candidate, &env(), Some(&app), true));
    }
    assert!(!marker.exists(), "the app was never launched");

    let real = dir.path().join("real-node");
    script(&real, "printf '%s\\n' '{\"node\":\"22.23.4\",\"electron\":false}'");
    assert!(is_device_node_executable(&real, &env(), Some(&app), true));
}

/// Rust-only: the simulator helpers' login-shell question is bounded too, so a shell whose
/// startup files wait for input can't hold the Devices panel forever.
#[test]
fn a_login_shell_that_never_answers_is_stopped() {
    let dir = TempDir::new().unwrap();
    let shell = dir.path().join("shell");
    script(&shell, "exec sleep 60");
    let shell = shell.to_string_lossy().into_owned();
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        done.send(login_shell_command_lookup_within(&shell, "npm", &env(), 16_384, Duration::from_millis(200)))
    });
    assert_eq!(finished.recv_timeout(Duration::from_secs(20)), Ok(None));
}
