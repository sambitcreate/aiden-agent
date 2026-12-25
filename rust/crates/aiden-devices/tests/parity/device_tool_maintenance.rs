//! port-of: main/services/devices/device-tool-maintenance.test.ts

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aiden_devices::device_tool_maintenance::{ToolMaintenancePolicy, ToolMaintenanceSpec, run_tool_maintenance};
use tempfile::tempdir;

fn find_node() -> PathBuf {
    for cand in ["/opt/homebrew/bin/node", "/usr/local/bin/node", "/usr/bin/node"] {
        if Path::new(cand).exists() {
            return PathBuf::from(cand);
        }
    }
    let out = Command::new("/bin/sh").args(["-lc", "command -v node"]).output().expect("node lookup");
    PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
}

fn hub_spec() -> ToolMaintenanceSpec {
    ToolMaintenanceSpec { name: "expo-device-hub".to_string(), version: "0.12.0".to_string() }
}

fn agent_spec() -> ToolMaintenanceSpec {
    ToolMaintenanceSpec { name: "agent-device".to_string(), version: "0.21.12".to_string() }
}

fn install(root: &Path, name: &str, version: &str, age_seconds: u64) -> PathBuf {
    let dir = root.join(name).join(version);
    fs::create_dir_all(dir.join("node_modules").join(name)).unwrap();
    let sentinel = dir.join(".install-complete");
    fs::write(&sentinel, format!("{version}\n")).unwrap();
    if age_seconds > 0 {
        let past = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000u64.saturating_sub(age_seconds));
        let file = fs::File::options().write(true).open(&sentinel).unwrap();
        let _res = file.set_modified(past);
    }
    dir
}

fn versions(root: &Path, name: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root.join(name)) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            (!n.starts_with('.')).then_some(n)
        })
        .collect();
    out.sort();
    out
}

/// ts: an explicit prune removes every unpinned completed install and leaves partial ones alone
#[test]
fn explicit_prune_removes_unpinned_completed_installs() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("tools");
    let node = find_node();
    install(&root, "expo-device-hub", "0.10.0", 0);
    install(&root, "expo-device-hub", "0.11.0", 0);
    install(&root, "expo-device-hub", "0.12.0", 0);
    install(&root, "agent-device", "0.20.0", 0);
    fs::create_dir_all(root.join("expo-device-hub").join("0.9.0")).unwrap();

    let mut removed =
        run_tool_maintenance(&node, &root, &[hub_spec(), agent_spec()], ToolMaintenancePolicy::Prune).unwrap();
    removed.sort();
    assert_eq!(removed, vec!["agent-device@0.20.0", "expo-device-hub@0.10.0", "expo-device-hub@0.11.0"]);
    assert_eq!(versions(&root, "expo-device-hub"), vec!["0.12.0", "0.9.0"]);
    assert!(versions(&root, "agent-device").is_empty());
}

/// ts: an automatic reclaim keeps the newest previous install and waits for the pinned one
#[test]
fn automatic_reclaim_keeps_newest_previous_and_waits_for_pinned() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("tools");
    let node = find_node();
    install(&root, "expo-device-hub", "0.10.0", 300);
    install(&root, "expo-device-hub", "0.11.0", 60);
    assert!(run_tool_maintenance(&node, &root, &[hub_spec()], ToolMaintenancePolicy::Reclaim).unwrap().is_empty());
    install(&root, "expo-device-hub", "0.12.0", 0);
    assert_eq!(
        run_tool_maintenance(&node, &root, &[hub_spec()], ToolMaintenancePolicy::Reclaim).unwrap(),
        vec!["expo-device-hub@0.10.0"]
    );
    assert_eq!(versions(&root, "expo-device-hub"), vec!["0.11.0", "0.12.0"]);
}

/// ts: a version a running process was started from is never removed
#[test]
fn running_process_version_is_never_removed() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("tools");
    let node = find_node();
    let in_use = install(&root, "agent-device", "0.20.0", 0);
    install(&root, "agent-device", "0.19.0", 0);
    let mut child = Command::new(&node)
        .args(["-e", "setTimeout(() => {}, 30000)", in_use.join("bin/agent.mjs").to_str().unwrap()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let (mu, cv) = (std::sync::Mutex::new(()), std::sync::Condvar::new());
    let _wait = cv.wait_timeout(mu.lock().unwrap(), std::time::Duration::from_millis(100));
    let removed = run_tool_maintenance(&node, &root, &[agent_spec()], ToolMaintenancePolicy::Prune).unwrap();
    let _kill = child.kill();
    let _st = child.wait();
    assert_eq!(removed, vec!["agent-device@0.19.0"]);
    assert_eq!(versions(&root, "agent-device"), vec!["0.20.0"]);
}

/// ts: maintenance runs one at a time and recovers a lock left by a dead process
#[test]
fn maintenance_serializes_and_recovers_dead_lock() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("tools");
    let node = find_node();
    install(&root, "expo-device-hub", "0.11.0", 0);
    install(&root, "expo-device-hub", "0.12.0", 0);
    let lock = root.join(".maintenance-lock");
    fs::create_dir_all(&lock).unwrap();
    fs::write(lock.join("999999.dead.json"), r#"{"pid":999999}"#).unwrap();

    let n1 = node.clone();
    let r1 = root.clone();
    let h1 = std::thread::spawn(move || {
        run_tool_maintenance(&n1, &r1, &[hub_spec()], ToolMaintenancePolicy::Prune).unwrap()
    });
    let h2 = std::thread::spawn(move || {
        run_tool_maintenance(&node, &root, &[hub_spec()], ToolMaintenancePolicy::Prune).unwrap()
    });
    let mut all = h1.join().unwrap();
    all.extend(h2.join().unwrap());
    assert_eq!(all, vec!["expo-device-hub@0.11.0"]);
    let locks: Vec<_> = fs::read_dir(dir.path().join("tools"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".maintenance-lock"))
        .collect();
    assert!(locks.is_empty());
}

/// rust-only: main deletes a version in place (device-tool-maintenance.ts:108), so one stopped half-way
/// by the time limit stays without its mark, and no later run removes it.
#[test]
fn a_removal_stopped_half_way_is_finished_by_the_next_run() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("tools");
    let node = find_node();
    install(&root, "expo-device-hub", "0.10.0", 0);
    install(&root, "expo-device-hub", "0.12.0", 0);
    // The run ends inside the deletion of 0.10.0, once its first entry is gone.
    let stop_half_way = |node: &Path, script: &str| {
        let broken = format!(
            "const fs = require('node:fs'); const remove = fs.rmSync;
fs.rmSync = (target, options) => {{
  if (!target.includes('0.10.0')) return remove(target, options);
  remove(target + '/.install-complete');
  process.kill(process.pid, 'SIGKILL');
}};
{script}"
        );
        aiden_devices::device_tool_maintenance::run_node_script(node, &broken)
    };
    let policy = ToolMaintenancePolicy::Prune;
    let stopped = aiden_devices::device_tool_maintenance::run_tool_maintenance_with_runner(
        &node,
        &root,
        &[hub_spec()],
        policy,
        stop_half_way,
    );
    assert!(stopped.is_err());
    assert_eq!(versions(&root, "expo-device-hub"), ["0.12.0"], "a half-deleted version is out of use at once");

    run_tool_maintenance(&node, &root, &[hub_spec()], policy).unwrap();
    let left: Vec<_> = fs::read_dir(root.join("expo-device-hub")).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(left, ["0.12.0"]);
}
