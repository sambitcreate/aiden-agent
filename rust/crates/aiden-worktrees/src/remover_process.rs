//! The packaged `aiden-worktree-remover` helper as a subprocess: TS
//! `removeManagedWorktreeDirectory(identity, binary)` / `finalizeManagedWorktreeRemovalManifest`
//! spawn the native helper with a sandboxed environment, and only a helper named
//! `aiden-worktree-remover-test` may carry test controls (`removerEnvironment`).
//!
//! [`InProcessHelper`](crate::remover::InProcessHelper) is the helper the apps install
//! ([`crate::git_remover::native_remover`]); this module is for a host that ships Electron's
//! packaged binary, and it is what the wrapper's spawn protocol (ready handshake, exit-code and
//! output mapping, exact argv/environment) is tested against. The environment, timeout, output
//! caps and exit codes are Electron's exactly.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use crate::remover::{
    HelperRemove, ManagedWorktreeHelper, ManagedWorktreeRemovalFailure, ManagedWorktreeRemoverError, native,
};
use aiden_core::spawn_lock::SpawnLocked as _;

/// The helper's whole environment (TS `removerEnvironment`).
const SANDBOX_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";
/// TS `30_000` ms helper budget.
const HELPER_TIMEOUT: Duration = Duration::from_secs(30);
/// TS caps the `remove` handshake's stdout at 256 bytes and its stderr at 16 KiB.
const MAX_STDOUT_BYTES: usize = 256;
const MAX_STDERR_BYTES: usize = 16 * 1024;
/// The only helper binary that may be given test controls.
pub const TEST_HELPER_NAME: &str = "aiden-worktree-remover-test";

/// TS `ManagedWorktreeRemoverTestControls`: pauses and failures the test helper honours.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedWorktreeRemoverTestControls {
    /// `AIDEN_REMOVER_TEST_FAIL_BEFORE_MANIFEST_UNLINK`.
    pub fail_before_manifest_unlink: bool,
    /// `AIDEN_REMOVER_TEST_PAUSE_AFTER_SCAN`.
    pub pause_after_scan_path: Option<PathBuf>,
    /// `AIDEN_REMOVER_TEST_PAUSE_AFTER_UNLINK` with [`Self::pause_after_unlink_name`].
    pub pause_after_unlink_path: Option<PathBuf>,
    /// `AIDEN_REMOVER_TEST_PAUSE_AFTER_UNLINK_NAME`.
    pub pause_after_unlink_name: Option<String>,
}

impl ManagedWorktreeRemoverTestControls {
    fn is_empty(&self) -> bool {
        !self.fail_before_manifest_unlink
            && self.pause_after_scan_path.is_none()
            && self.pause_after_unlink_path.is_none()
            && self.pause_after_unlink_name.is_none()
    }
}

fn invalid_input() -> ManagedWorktreeRemoverError {
    ManagedWorktreeRemoverError::new(ManagedWorktreeRemovalFailure::InvalidInput)
}

/// TS `removerEnvironment(binary, controls)`: the helper's exact environment, or `invalid_input`
/// for test controls a non-test helper may not receive.
pub fn remover_environment(
    binary: &Path,
    controls: Option<&ManagedWorktreeRemoverTestControls>,
) -> Result<BTreeMap<String, String>, ManagedWorktreeRemoverError> {
    let mut environment = BTreeMap::new();
    environment.insert("PATH".to_owned(), SANDBOX_PATH.to_owned());
    environment.insert("LANG".to_owned(), "C".to_owned());
    environment.insert("LC_ALL".to_owned(), "C".to_owned());
    let Some(controls) = controls.filter(|controls| !controls.is_empty()) else {
        return Ok(environment);
    };
    if binary.file_name().and_then(|name| name.to_str()) != Some(TEST_HELPER_NAME) {
        return Err(invalid_input());
    }
    if controls.pause_after_scan_path.as_deref().is_some_and(|path| !path.is_absolute())
        || controls.pause_after_unlink_path.as_deref().is_some_and(|path| !path.is_absolute())
        || controls
            .pause_after_unlink_name
            .as_deref()
            .is_some_and(|name| name.is_empty() || name == "." || name == ".." || name.contains('/'))
        || controls.pause_after_unlink_path.is_some() != controls.pause_after_unlink_name.is_some()
    {
        return Err(invalid_input());
    }
    if let Some(path) = &controls.pause_after_scan_path {
        environment.insert("AIDEN_REMOVER_TEST_PAUSE_AFTER_SCAN".to_owned(), path.to_string_lossy().into_owned());
    }
    if let (Some(path), Some(name)) = (&controls.pause_after_unlink_path, &controls.pause_after_unlink_name) {
        environment.insert("AIDEN_REMOVER_TEST_PAUSE_AFTER_UNLINK".to_owned(), path.to_string_lossy().into_owned());
        environment.insert("AIDEN_REMOVER_TEST_PAUSE_AFTER_UNLINK_NAME".to_owned(), name.clone());
    }
    if controls.fail_before_manifest_unlink {
        environment.insert("AIDEN_REMOVER_TEST_FAIL_BEFORE_MANIFEST_UNLINK".to_owned(), "1".to_owned());
    }
    Ok(environment)
}

/// The packaged helper binary driven as a subprocess.
#[derive(Debug, Clone)]
pub struct ExternalHelper {
    binary: PathBuf,
    environment: BTreeMap<String, String>,
}

impl ExternalHelper {
    /// `aiden-worktree-remover` at `binary`, with no test controls.
    ///
    /// # Errors
    /// When the path is not a helper name test controls could target (never, without controls).
    pub fn new(binary: impl Into<PathBuf>) -> Result<Self, ManagedWorktreeRemoverError> {
        let binary = binary.into();
        let environment = remover_environment(&binary, None)?;
        Ok(Self { binary, environment })
    }

    /// The helper at `binary` with `controls` (only `aiden-worktree-remover-test` accepts them).
    ///
    /// # Errors
    /// `invalid_input` for controls a non-test helper may not receive.
    pub fn with_test_controls(
        binary: impl Into<PathBuf>,
        controls: &ManagedWorktreeRemoverTestControls,
    ) -> Result<Self, ManagedWorktreeRemoverError> {
        let binary = binary.into();
        let environment = remover_environment(&binary, Some(controls))?;
        Ok(Self { binary, environment })
    }

    /// The binary.
    pub fn binary(&self) -> &Path {
        &self.binary
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.binary);
        command.env_clear().envs(&self.environment);
        command
    }

    /// One spawn whose stdout and stderr are capped; `on_stdout` sees each stdout chunk. `None`
    /// from `on_stdout` means the helper broke the protocol, so it is killed.
    fn run(
        &self,
        args: &[&str],
        stdin: Option<&str>,
        pipe_stdin: bool,
        max_stdout: usize,
        max_stderr: usize,
        mut on_stdout: impl FnMut(&[u8]) -> Option<String>,
    ) -> native::NativeResult {
        let mut child = match self
            .command()
            .args(args)
            .stdin(if pipe_stdin { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn_locked()
        {
            Ok(child) => child,
            Err(_) => return native::NativeResult { code: None, stdout: String::new(), stderr: String::new() },
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let (out_tx, out_rx) = channel::<Option<Vec<u8>>>();
        let (err_tx, err_rx) = channel::<Option<Vec<u8>>>();
        if let Some(mut pipe) = child.stdout.take() {
            std::thread::spawn(move || pump(&mut pipe, &out_tx));
        }
        if let Some(mut pipe) = child.stderr.take() {
            std::thread::spawn(move || pump(&mut pipe, &err_tx));
        }
        let mut stdin_pipe = child.stdin.take();
        if let (Some(pipe), Some(response)) = (stdin_pipe.as_mut(), stdin) {
            drop(pipe.write_all(response.as_bytes()));
        }
        if stdin.is_some() {
            drop(stdin_pipe.take());
        }
        let clock = aiden_core::SystemClock::new();
        let deadline = aiden_core::Clock::monotonic(&clock) + HELPER_TIMEOUT;
        let mut failed = false;
        let mut answered = stdin.is_some();
        loop {
            failed |= drain(&out_rx, &mut stdout, max_stdout);
            failed |= drain(&err_rx, &mut stderr, max_stderr);
            if !answered && let Some(line) = complete_line(&stdout) {
                answered = true;
                match on_stdout(line) {
                    Some(answer) => {
                        if let Some(mut pipe) = stdin_pipe.take() {
                            drop(pipe.write_all(answer.as_bytes()));
                        }
                    }
                    None => {
                        failed = true;
                    }
                }
            }
            if failed {
                drop(child.kill());
                drop(child.wait());
                break;
            }
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if aiden_core::Clock::monotonic(&clock) >= deadline => {
                    drop(child.kill());
                    drop(child.wait());
                    break;
                }
                Ok(None) => pause(Duration::from_millis(2)),
                Err(_) => break,
            }
        }
        drop(stdin_pipe);
        // The child's pipes close at exit; keep the bytes it wrote before that.
        let drain_deadline = aiden_core::Clock::monotonic(&clock) + Duration::from_secs(2);
        loop {
            let mut open = false;
            match out_rx.try_recv() {
                Ok(Some(chunk)) => {
                    push_capped(&mut stdout, &chunk, max_stdout);
                }
                Ok(None) | Err(TryRecvError::Disconnected) => {}
                Err(TryRecvError::Empty) => open = true,
            }
            match err_rx.try_recv() {
                Ok(Some(chunk)) => {
                    push_capped(&mut stderr, &chunk, max_stderr);
                }
                Ok(None) | Err(TryRecvError::Disconnected) => {}
                Err(TryRecvError::Empty) => open = true,
            }
            if !open || aiden_core::Clock::monotonic(&clock) >= drain_deadline {
                break;
            }
            pause(Duration::from_millis(1));
        }
        let code = child.wait().ok().and_then(|status| status.code());
        native::NativeResult {
            code,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        }
    }
}

/// Wait `duration` without `thread::sleep` (reserved for the clock seam).
fn pause(duration: Duration) {
    let (_keep, idle) = std::sync::mpsc::channel::<()>();
    let _ignored = idle.recv_timeout(duration);
}

fn pump(pipe: &mut impl Read, sink: &std::sync::mpsc::Sender<Option<Vec<u8>>>) {
    let mut buffer = [0_u8; 4096];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) | Err(_) => {
                drop(sink.send(None));
                return;
            }
            Ok(count) => {
                if sink.send(Some(buffer[..count].to_vec())).is_err() {
                    return;
                }
            }
        }
    }
}

fn push_capped(sink: &mut Vec<u8>, chunk: &[u8], cap: usize) -> bool {
    if sink.len() + chunk.len() > cap {
        return true;
    }
    sink.extend_from_slice(chunk);
    false
}

fn drain(rx: &Receiver<Option<Vec<u8>>>, sink: &mut Vec<u8>, cap: usize) -> bool {
    let mut overflow = false;
    loop {
        match rx.try_recv() {
            Ok(Some(chunk)) => overflow |= push_capped(sink, &chunk, cap),
            Ok(None) | Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => return overflow,
        }
    }
}

/// The first complete line of `output`, or `None` until one arrives.
fn complete_line(output: &[u8]) -> Option<&[u8]> {
    let end = output.iter().position(|byte| *byte == b'\n')?;
    Some(&output[..=end])
}

/// `ready:<isolated name>:<manifest digest>` (TS's handshake regex, without its exact name).
fn parse_ready(line: &[u8]) -> Option<(&str, &str)> {
    let text = std::str::from_utf8(line).ok()?;
    let rest = text.strip_prefix("ready:")?.strip_suffix('\n')?;
    let (name, digest) = rest.rsplit_once(':')?;
    if name.is_empty()
        || digest.len() != 64
        || !digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    Some((name, digest))
}

impl ManagedWorktreeHelper for ExternalHelper {
    fn remove(
        &mut self,
        request: &HelperRemove<'_>,
        respond: &mut dyn FnMut(&str, &str) -> String,
    ) -> native::NativeResult {
        let parent = request.parent.to_string_lossy().into_owned();
        let device = request.device.to_string();
        let inode = request.inode.to_string();
        let args = [
            "remove",
            "--parent",
            &parent,
            "--name",
            request.name,
            "--device",
            &device,
            "--inode",
            &inode,
            "--manifest-mode",
            request.manifest_mode,
        ];
        // TS answers the helper's ready line; a line it cannot parse is a protocol failure.
        self.run(&args, None, true, MAX_STDOUT_BYTES, MAX_STDERR_BYTES, |line| {
            let (name, digest) = parse_ready(line)?;
            Some(respond(name, digest))
        })
    }

    fn finalize_manifest(&mut self, parent: &Path, token: &str, digest: &str) -> native::NativeResult {
        let parent = parent.to_string_lossy().into_owned();
        let args = ["finalize-manifest", "--parent", &parent, "--token", token, "--digest", digest];
        self.run(&args, None, false, MAX_STDOUT_BYTES, MAX_STDOUT_BYTES, |_| None)
    }
}
