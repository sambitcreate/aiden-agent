//! port-of: main/services/bot-runtime/profile-lock.test.ts

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use aiden_bot_runtime::profile_lock::{
    BOT_PROFILE_GUARD_FILE, BOT_PROFILE_LOCK_FILE, ProfileLockResult, acquire_bot_profile_lock,
};
use serde_json::{Value, json};
use tempfile::TempDir;

struct Roots(Option<TempDir>);

impl Roots {
    fn new() -> Self {
        Self(Some(tempfile::tempdir().unwrap()))
    }

    fn bots_dir(&self) -> PathBuf {
        self.0.as_ref().unwrap().path().join("bots")
    }

    fn root_dir(&self) -> PathBuf {
        self.0.as_ref().unwrap().path().to_path_buf()
    }
}

impl Drop for Roots {
    fn drop(&mut self) {
        self.0.take();
    }
}

const CHILD_MARKER: &str = "profile-lock-child";

fn child_arguments() -> Option<Vec<String>> {
    let arguments: Vec<String> = std::env::args().collect();
    let index = arguments.iter().position(|argument| argument == CHILD_MARKER)?;
    Some(arguments[index + 1..].to_vec())
}

fn reply_value(result: Result<ProfileLockResult, aiden_bot_runtime::error::BotError>) -> Value {
    match result {
        Ok(ProfileLockResult::Ok(lock)) => {
            std::mem::forget(lock);
            json!({ "ok": true })
        }
        Ok(ProfileLockResult::Refused { pid }) => {
            json!({ "ok": false, "reason": "held_by_live_process", "pid": pid })
        }
        Err(_) => json!({ "ok": false, "reason": "error" }),
    }
}

fn write_reply(value: &Value) {
    println!("LOCK {value}");
    let _ = std::io::stdout().flush();
}

/// Child-mode helper for the kill harness; returns immediately in normal test runs.
#[test]
fn profile_lock_kill_harness() {
    let Some(arguments) = child_arguments() else { return };
    let mode = arguments.first().map(String::as_str).unwrap_or("");
    let dir = PathBuf::from(arguments.get(1).unwrap());
    if mode == "lock-gated" {
        println!("READY ready");
        let _ = std::io::stdout().flush();
        let gate = PathBuf::from(arguments.get(2).unwrap());
        while !gate.exists() {
            std::thread::park_timeout(Duration::from_millis(5));
        }
    }
    let result = acquire_bot_profile_lock(&dir);
    write_reply(&reply_value(result));
    loop {
        std::thread::park();
    }
}

fn module_test_name() -> String {
    let module = module_path!().split_once("::").map_or(module_path!(), |(_, module)| module);
    format!("{module}::profile_lock_kill_harness")
}

struct HarnessChild {
    child: Child,
    lines: Receiver<String>,
}

impl HarnessChild {
    fn spawn(mode: &str, args: &[&str]) -> Self {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .arg("--exact")
            .arg(module_test_name())
            .args(["--test-threads=1", "--nocapture", CHILD_MARKER, mode])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn wait_for(&self, tag: &str) -> String {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("child never printed {tag}"));
            let prefix = format!("{tag} ");
            if let Some(index) = line.find(&prefix) {
                return line[index + prefix.len()..].to_owned();
            }
        }
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn signal(&self, signal: &str) {
        let status = Command::new("kill").args([signal, &self.child.id().to_string()]).status().unwrap();
        assert!(status.success());
    }
}

impl Drop for HarnessChild {
    fn drop(&mut self) {
        self.kill();
    }
}

fn acquire_ok(dir: &Path) -> aiden_bot_runtime::profile_lock::BotProfileLock {
    match acquire_bot_profile_lock(dir).unwrap() {
        ProfileLockResult::Ok(lock) => lock,
        ProfileLockResult::Refused { pid } => panic!("refused by {pid}"),
    }
}

/// ts: the first acquire succeeds and release removes the lock file
#[test]
fn the_first_acquire_succeeds_and_release_removes_the_lock_file() {
    let roots = Roots::new();
    let dir = roots.bots_dir();
    let lock = acquire_ok(&dir);
    assert!(dir.join(BOT_PROFILE_LOCK_FILE).exists());
    lock.release().unwrap();
    assert!(!dir.join(BOT_PROFILE_LOCK_FILE).exists());
}

/// ts: a second process is refused while the holder is alive
#[test]
fn a_second_process_is_refused_while_the_holder_is_alive() {
    let roots = Roots::new();
    let dir = roots.bots_dir();
    let lock = acquire_ok(&dir);
    let child = HarnessChild::spawn("lock", &[dir.to_str().unwrap()]);
    let reply: Value = serde_json::from_str(&child.wait_for("LOCK")).unwrap();
    assert_eq!(reply, json!({ "ok": false, "reason": "held_by_live_process", "pid": std::process::id() as i64 }));
    lock.release().unwrap();
}

/// ts: a raw read and close of the guard cannot release a live owner's lock
#[test]
fn a_raw_read_and_close_of_the_guard_cannot_release_a_live_owners_lock() {
    let roots = Roots::new();
    let dir = roots.bots_dir();
    let owner = acquire_ok(&dir);
    let child = HarnessChild::spawn("lock", &[dir.to_str().unwrap()]);
    let _ = std::fs::read(dir.join(BOT_PROFILE_GUARD_FILE)).unwrap();
    let reply: Value = serde_json::from_str(&child.wait_for("LOCK")).unwrap();
    assert_eq!(reply.get("ok"), Some(&Value::Bool(false)));
    owner.release().unwrap();
}

/// ts: this process cannot take the lock twice
#[test]
fn this_process_cannot_take_the_lock_twice() {
    let roots = Roots::new();
    let dir = roots.bots_dir();
    let first = acquire_bot_profile_lock(&dir).unwrap();
    let second = acquire_bot_profile_lock(&dir).unwrap();
    assert!(first.is_ok());
    assert_eq!(second.pid(), Some(i64::from(std::process::id())));
    assert_eq!(second.pid(), Some(i64::from(std::process::id())));
    let first = first.into_lock().unwrap();
    first.release().unwrap();
    let third = acquire_ok(&dir);
    third.release().unwrap();
}

/// ts: a lock left by a dead process is reclaimed
#[test]
fn a_lock_left_by_a_dead_process_is_reclaimed() {
    let roots = Roots::new();
    let dir = roots.bots_dir();
    let mut child = HarnessChild::spawn("lock", &[dir.to_str().unwrap()]);
    let reply: Value = serde_json::from_str(&child.wait_for("LOCK")).unwrap();
    assert_eq!(reply, json!({ "ok": true }));
    child.kill();
    assert!(dir.join(BOT_PROFILE_LOCK_FILE).exists());
    let lock = acquire_ok(&dir);
    lock.release().unwrap();
}

/// ts: three ready processes competing after SIGKILL never overlap
#[test]
fn three_ready_processes_competing_after_sigkill_never_overlap() {
    let roots = Roots::new();
    let dir = roots.bots_dir();
    let mut stale = HarnessChild::spawn("lock", &[dir.to_str().unwrap()]);
    let reply: Value = serde_json::from_str(&stale.wait_for("LOCK")).unwrap();
    assert_eq!(reply, json!({ "ok": true }));
    stale.kill();
    let gate = roots.root_dir().join("go");
    let mut contenders: Vec<HarnessChild> =
        (0..3).map(|_| HarnessChild::spawn("lock-gated", &[dir.to_str().unwrap(), gate.to_str().unwrap()])).collect();
    for child in &contenders {
        assert_eq!(child.wait_for("READY"), "ready");
    }
    std::fs::write(&gate, "go").unwrap();
    let mut results = Vec::new();
    for child in &contenders {
        results.push(serde_json::from_str::<Value>(&child.wait_for("LOCK")).unwrap());
    }
    let won: Vec<usize> = results
        .iter()
        .enumerate()
        .filter(|(_, value)| value.get("ok") == Some(&Value::Bool(true)))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(won.len(), 1);
    let winner = won[0];
    assert!(!acquire_bot_profile_lock(&dir).unwrap().is_ok());
    contenders[winner].kill();
    let recovered = acquire_ok(&dir);
    recovered.release().unwrap();
    for child in &mut contenders {
        child.kill();
    }
}

/// ts: a stopped live owner survives missing diagnostic metadata
#[test]
fn a_stopped_live_owner_survives_missing_diagnostic_metadata() {
    let roots = Roots::new();
    let dir = roots.bots_dir();
    let mut owner = HarnessChild::spawn("lock", &[dir.to_str().unwrap()]);
    let reply: Value = serde_json::from_str(&owner.wait_for("LOCK")).unwrap();
    assert_eq!(reply, json!({ "ok": true }));
    owner.signal("-STOP");
    std::fs::remove_file(dir.join(BOT_PROFILE_LOCK_FILE)).unwrap();
    let contender = HarnessChild::spawn("lock", &[dir.to_str().unwrap()]);
    let reply: Value = serde_json::from_str(&contender.wait_for("LOCK")).unwrap();
    assert_eq!(reply.get("ok"), Some(&Value::Bool(false)));
    drop(contender);
    owner.signal("-CONT");
    owner.kill();
    let recovered = acquire_ok(&dir);
    recovered.release().unwrap();
}

/// ts: a symlinked guard fails closed and leaves its target untouched
#[test]
fn a_symlinked_guard_fails_closed_and_leaves_its_target_untouched() {
    let roots = Roots::new();
    let dir = roots.bots_dir();
    let first = acquire_ok(&dir);
    first.release().unwrap();
    let guard = dir.join(BOT_PROFILE_GUARD_FILE);
    let target = roots.root_dir().join("target");
    std::fs::write(&target, "untouched").unwrap();
    std::fs::remove_file(&guard).unwrap();
    symlink(&target, &guard).unwrap();
    assert!(acquire_bot_profile_lock(&dir).is_err());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
}

/// ts: a guard made readable by other users fails closed
#[test]
fn a_guard_made_readable_by_other_users_fails_closed() {
    let roots = Roots::new();
    let dir = roots.bots_dir();
    let first = acquire_ok(&dir);
    first.release().unwrap();
    let guard = dir.join(BOT_PROFILE_GUARD_FILE);
    std::fs::set_permissions(&guard, std::fs::Permissions::from_mode(0o644)).unwrap();
    let error = match acquire_bot_profile_lock(&dir) {
        Ok(_) => panic!("expected a refusal"),
        Err(error) => error,
    };
    assert!(error.message().contains("Unsafe lease guard"), "{}", error.message());
}

/// ts: a lock naming a pid that does not exist is reclaimed
#[test]
fn a_lock_naming_a_pid_that_does_not_exist_is_reclaimed() {
    let roots = Roots::new();
    let dir = roots.bots_dir();
    let first = acquire_ok(&dir);
    first.release().unwrap();
    std::fs::write(
        dir.join(BOT_PROFILE_LOCK_FILE),
        serde_json::to_string(&json!({ "pid": 999_999, "startedAt": 1, "token": "stale" })).unwrap(),
    )
    .unwrap();
    let lock = acquire_ok(&dir);
    lock.release().unwrap();
}

/// ts: new-protocol metadata with a recycled live pid is reclaimed, while legacy metadata is respected
#[test]
fn new_protocol_metadata_with_a_recycled_live_pid_is_reclaimed_while_legacy_metadata_is_respected() {
    let roots = Roots::new();
    let dir = roots.bots_dir();
    let file = dir.join(BOT_PROFILE_LOCK_FILE);
    let initial = acquire_ok(&dir);
    initial.release().unwrap();
    std::fs::write(
        &file,
        serde_json::to_string(&json!({ "pid": std::process::id(), "startedAt": 1, "token": "legacy" })).unwrap(),
    )
    .unwrap();
    let refused = acquire_bot_profile_lock(&dir).unwrap();
    assert_eq!(refused.pid(), Some(i64::from(std::process::id())));
    assert!(!refused.is_ok());
    std::fs::write(
        &file,
        serde_json::to_string(
            &json!({ "protocol": "flock-v1", "pid": std::process::id(), "startedAt": 1, "token": "retired" }),
        )
        .unwrap(),
    )
    .unwrap();
    let recovered = acquire_ok(&dir);
    recovered.release().unwrap();
}

/// ts: an unreadable lock file is treated as stale
#[test]
fn an_unreadable_lock_file_is_treated_as_stale() {
    let roots = Roots::new();
    let dir = roots.bots_dir();
    let first = acquire_ok(&dir);
    first.release().unwrap();
    std::fs::write(dir.join(BOT_PROFILE_LOCK_FILE), "{torn").unwrap();
    let lock = acquire_ok(&dir);
    lock.release().unwrap();
}
