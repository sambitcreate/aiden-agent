//! port-of: scripts/bot-inbox-writer.test.mjs

use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use tempfile::TempDir;

fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("build")
        .join("native")
        .join("aiden-bot-inbox-writer")
}

fn validate_stdin_outcome(error: Option<&io::Error>, code: Option<i32>, signal: Option<i32>) -> Result<(), String> {
    if let Some(error) = error {
        let expected = error.kind() == io::ErrorKind::BrokenPipe && code == Some(1) && signal.is_none();
        if !expected {
            return Err(error.to_string());
        }
    }
    Ok(())
}

#[derive(Default)]
struct Overrides {
    device: Option<String>,
    inode: Option<String>,
    profile: Option<String>,
    leaf: Option<String>,
    size: Option<String>,
}

struct WriterResult {
    code: Option<i32>,
    signal: Option<i32>,
    stdin_error: Option<io::Error>,
    stdout: String,
    stderr: String,
}

fn run_writer(root: &Path, overrides: Overrides, input: Vec<u8>) -> WriterResult {
    let metadata = std::fs::metadata(root).unwrap();
    let device = overrides.device.unwrap_or_else(|| metadata.dev().to_string());
    let inode = overrides.inode.unwrap_or_else(|| metadata.ino().to_string());
    let profile = overrides.profile.unwrap_or_else(|| "default".to_owned());
    let leaf = overrides.leaf.unwrap_or_else(|| "file.bin".to_owned());
    let size = overrides.size.unwrap_or_else(|| input.len().to_string());
    let mut child = Command::new(binary())
        .args([
            "--home",
            root.to_str().unwrap(),
            "--device",
            &device,
            "--inode",
            &inode,
            "--profile",
            &profile,
            "--leaf",
            &leaf,
            "--size",
            &size,
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input_thread = thread::spawn(move || {
        let result = stdin.write_all(&input).and_then(|()| stdin.flush());
        drop(stdin);
        result
    });
    let mut stdout = child.stdout.take().unwrap();
    let stdout_thread = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let mut stderr = child.stderr.take().unwrap();
    let stderr_thread = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let status = child.wait().unwrap();
    let stdin_error = input_thread.join().unwrap().err();
    let stdout = String::from_utf8(stdout_thread.join().unwrap()).unwrap();
    let stderr = String::from_utf8(stderr_thread.join().unwrap()).unwrap();
    let code = status.code();
    let signal = status.signal();
    validate_stdin_outcome(stdin_error.as_ref(), code, signal).unwrap_or_else(|message| panic!("{message}"));
    WriterResult { code, signal, stdin_error, stdout, stderr }
}

fn readdir(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn temp_root() -> TempDir {
    tempfile::tempdir().unwrap()
}

/// ts: native Bot inbox writer rejects the wrong managed-home inode before creation
#[test]
fn native_bot_inbox_writer_rejects_the_wrong_managed_home_inode_before_creation() {
    if !(cfg!(target_os = "macos") || cfg!(target_os = "linux")) {
        return;
    }
    let temp = temp_root();
    let result = run_writer(temp.path(), Overrides { inode: Some("1".to_owned()), ..Overrides::default() }, Vec::new());
    assert_eq!(result.code, Some(1));
    assert_eq!(result.signal, None);
    assert_eq!(result.stdout, "");
    assert_eq!(readdir(temp.path()), Vec::<String>::new());
}

/// ts: inbox harness does not accept unrelated stdin errors, success, or a signal as rejection
#[test]
fn inbox_harness_does_not_accept_unrelated_stdin_errors_success_or_a_signal_as_rejection() {
    let pipe_error = io::Error::new(io::ErrorKind::BrokenPipe, "closed pipe");
    let other_error = io::Error::other("other stdin failure");
    for (code, signal) in [(Some(0), None), (None, Some(15))] {
        assert!(validate_stdin_outcome(Some(&pipe_error), code, signal).is_err());
    }
    assert!(validate_stdin_outcome(Some(&other_error), Some(1), None).is_err());
}

/// ts: native Bot inbox writer preserves early rejection when stdin gets EPIPE
#[test]
fn native_bot_inbox_writer_preserves_early_rejection_when_stdin_gets_epipe() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let temp = temp_root();
    let result = run_writer(
        temp.path(),
        Overrides { inode: Some("1".to_owned()), ..Overrides::default() },
        vec![0u8; 4 * 1024 * 1024],
    );
    assert_eq!(result.stdin_error.as_ref().map(|error| error.kind()), Some(io::ErrorKind::BrokenPipe));
    assert_eq!(result.code, Some(1));
    assert_eq!(result.signal, None);
    assert_eq!(result.stdout, "");
    assert!(result.stderr.contains("Bot inbox write failed"), "{}", result.stderr);
    assert_eq!(readdir(temp.path()), Vec::<String>::new());
}

/// ts: native Bot inbox writer rejects extra stdin bytes and removes the leaf
#[test]
fn native_bot_inbox_writer_rejects_extra_stdin_bytes_and_removes_the_leaf() {
    if !(cfg!(target_os = "macos") || cfg!(target_os = "linux")) {
        return;
    }
    let temp = temp_root();
    let result =
        run_writer(temp.path(), Overrides { size: Some("3".to_owned()), ..Overrides::default() }, vec![0, 1, 2, 3]);
    assert_eq!(result.code, Some(1));
    assert_eq!(result.signal, None);
    assert_eq!(result.stdout, "");
    assert_eq!(readdir(&temp.path().join(".aiden").join("telegram-inbox").join("default")), Vec::<String>::new());
}

/// ts: native Bot inbox writer rejects values above Telegram's 20 MB ceiling
#[test]
fn native_bot_inbox_writer_rejects_values_above_telegrams_20_mb_ceiling() {
    if !(cfg!(target_os = "macos") || cfg!(target_os = "linux")) {
        return;
    }
    let temp = temp_root();
    let result = run_writer(
        temp.path(),
        Overrides { size: Some((20 * 1024 * 1024 + 1).to_string()), ..Overrides::default() },
        Vec::new(),
    );
    assert_eq!(result.code, Some(1));
    assert_eq!(result.signal, None);
    assert_eq!(readdir(temp.path()), Vec::<String>::new());
}
