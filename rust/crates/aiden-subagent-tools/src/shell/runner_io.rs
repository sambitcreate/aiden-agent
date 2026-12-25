//! Subagent shell runner binary framing (`AIDSH001`/`AIDSR001`), workspace root pinning,
//! and pure-Rust process-group-isolated runner
//! (1:1 port of `main/services/subagents/subagent-shell-runner-io.ts`).

use std::fs;
use std::future::Future;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const SUBAGENT_SHELL_COMMAND_BYTES: usize = 64 * 1024;
pub const SUBAGENT_SHELL_STREAM_BYTES: usize = 512 * 1024;
const RESPONSE_FIXED_BYTES: usize = 164;
const MAX_PROTOCOL_BYTES: usize = RESPONSE_FIXED_BYTES + SUBAGENT_SHELL_STREAM_BYTES * 2;
const MAX_HELPER_ERROR_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentShellWorkspaceRoot {
    pub path: String,
    pub device: String,
    pub inode: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubagentShellOutcome {
    Exited,
    Signaled,
    TimedOut,
    OutputLimit,
    Cancelled,
    SpawnFailed,
    ProtocolFailed,
    CleanupUnconfirmed,
}

impl SubagentShellOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exited => "exited",
            Self::Signaled => "signaled",
            Self::TimedOut => "timed_out",
            Self::OutputLimit => "output_limit",
            Self::Cancelled => "cancelled",
            Self::SpawnFailed => "spawn_failed",
            Self::ProtocolFailed => "protocol_failed",
            Self::CleanupUnconfirmed => "cleanup_unconfirmed",
        }
    }

    pub fn to_wire_code(self) -> u32 {
        match self {
            Self::Exited => 1,
            Self::Signaled => 2,
            Self::TimedOut => 3,
            Self::OutputLimit => 4,
            Self::Cancelled => 5,
            Self::SpawnFailed => 6,
            Self::ProtocolFailed => 7,
            Self::CleanupUnconfirmed => 8,
        }
    }

    pub fn from_wire_code(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::Exited),
            2 => Some(Self::Signaled),
            3 => Some(Self::TimedOut),
            4 => Some(Self::OutputLimit),
            5 => Some(Self::Cancelled),
            6 => Some(Self::SpawnFailed),
            7 => Some(Self::ProtocolFailed),
            8 => Some(Self::CleanupUnconfirmed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentShellResult {
    pub outcome: SubagentShellOutcome,
    pub exit_code: Option<u32>,
    pub signal: Option<u32>,
    pub cleanup_confirmed: bool,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone)]
pub struct SubagentShellRunnerRuntimePaths {
    pub default_app: bool,
    pub resources_path: Option<String>,
    pub cwd: String,
}

fn normalize_path(path: PathBuf) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The runner's name where commands run in-process, with no helper binary.
pub const SHELL_RUNNER_PROGRAM: &str = "aiden-subagent-shell-runner";

/// `resolveSubagentShellRunnerBinary`.
pub fn resolve_subagent_shell_runner_binary(runtime: &SubagentShellRunnerRuntimePaths) -> PathBuf {
    if !runtime.default_app
        && let Some(res) = runtime.resources_path.as_deref().filter(|s| !s.is_empty())
    {
        return normalize_path(Path::new(res).join("..").join("Helpers").join("aiden-subagent-shell-runner"));
    }
    normalize_path(Path::new(&runtime.cwd).join("build").join("native").join("aiden-subagent-shell-runner"))
}

/// `pinSubagentShellWorkspaceRoot`.
pub fn pin_subagent_shell_workspace_root(candidate: &str) -> Result<SubagentShellWorkspaceRoot, String> {
    let candidate_path = Path::new(candidate);
    let canonical = fs::canonicalize(candidate_path)
        .map_err(|_| "The shell workspace root must be canonical and non-symlinked.".to_owned())?;
    let resolved = if candidate_path.is_absolute() {
        normalize_path(candidate_path.to_path_buf())
    } else {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        normalize_path(cwd.join(candidate_path))
    };
    if canonical != resolved {
        return Err("The shell workspace root must be canonical and non-symlinked.".to_owned());
    }
    let meta =
        fs::symlink_metadata(&canonical).map_err(|_| "The shell workspace root must be a directory.".to_owned())?;
    if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
        return Err("The shell workspace root must be a directory.".to_owned());
    }
    Ok(SubagentShellWorkspaceRoot {
        path: canonical.to_string_lossy().into_owned(),
        device: meta.dev().to_string(),
        inode: meta.ino().to_string(),
    })
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_forbidden_shell_command_code_point(point: u32) -> bool {
    point == 0
        || point == 0x0d
        || point == 0x1b
        || (point < 0x20 && point != 0x09 && point != 0x0a)
        || (0x7f..=0x9f).contains(&point)
        || point == 0x2028
        || point == 0x2029
        || (0x202a..=0x202e).contains(&point)
        || (0x2066..=0x2069).contains(&point)
}

fn validate_command(command: &str) -> Result<&[u8], String> {
    let bytes = command.as_bytes();
    if command.is_empty()
        || bytes.len() > SUBAGENT_SHELL_COMMAND_BYTES
        || command.chars().any(|c| is_forbidden_shell_command_code_point(c as u32))
    {
        return Err("The shell command is invalid or exceeds the fixed bound.".to_owned());
    }
    Ok(bytes)
}

/// `encodeSubagentShellRequest`.
pub fn encode_subagent_shell_request(
    command: &str,
    effect_digest: &str,
    nonce: &str,
    timeout_ms: u32,
) -> Result<Vec<u8>, String> {
    let cmd_bytes = validate_command(command)?;
    if !is_sha256_hex(effect_digest) || !is_sha256_hex(nonce) {
        return Err("The shell request identity is invalid.".to_owned());
    }
    if !(1..=3_600_000).contains(&timeout_ms) {
        return Err("The shell timeout is invalid.".to_owned());
    }
    let mut out = Vec::with_capacity(28 + 64 + 64 + cmd_bytes.len());
    out.extend_from_slice(b"AIDSH001");
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(&64u32.to_be_bytes());
    out.extend_from_slice(&64u32.to_be_bytes());
    out.extend_from_slice(&timeout_ms.to_be_bytes());
    out.extend_from_slice(&(cmd_bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(nonce.as_bytes());
    out.extend_from_slice(effect_digest.as_bytes());
    out.extend_from_slice(cmd_bytes);
    Ok(out)
}

/// Encode a `AIDSR001` binary response frame (used by the in-process runner and protocol tests).
#[allow(clippy::too_many_arguments)]
pub fn encode_subagent_shell_response(
    outcome: SubagentShellOutcome,
    exit_code: Option<u32>,
    signal: Option<u32>,
    cleanup_confirmed: bool,
    nonce: &str,
    effect_digest: &str,
    stdout: &[u8],
    stderr: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(RESPONSE_FIXED_BYTES + stdout.len() + stderr.len());
    out.extend_from_slice(b"AIDSR001");
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(&outcome.to_wire_code().to_be_bytes());
    out.extend_from_slice(&exit_code.unwrap_or(0xffff_ffff).to_be_bytes());
    out.extend_from_slice(&signal.unwrap_or(0).to_be_bytes());
    out.extend_from_slice(&u32::from(cleanup_confirmed).to_be_bytes());
    out.extend_from_slice(&(stdout.len() as u32).to_be_bytes());
    out.extend_from_slice(&(stderr.len() as u32).to_be_bytes());
    out.extend_from_slice(nonce.as_bytes());
    out.extend_from_slice(effect_digest.as_bytes());
    out.extend_from_slice(stdout);
    out.extend_from_slice(stderr);
    out
}

fn decode_utf8_lossy_no_nul(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace('\0', "\u{FFFD}")
}

/// `decodeSubagentShellResponse`.
pub fn decode_subagent_shell_response(
    response: &[u8],
    expected_nonce: &str,
    expected_effect_digest: &str,
) -> Result<SubagentShellResult, String> {
    if response.len() < RESPONSE_FIXED_BYTES || response.len() > MAX_PROTOCOL_BYTES {
        return Err("The shell helper response was malformed.".to_owned());
    }
    if &response[0..8] != b"AIDSR001" {
        return Err("The shell helper response was malformed.".to_owned());
    }
    let read_u32 = |off: usize| -> u32 {
        u32::from_be_bytes([response[off], response[off + 1], response[off + 2], response[off + 3]])
    };
    if read_u32(8) != 1 {
        return Err("The shell helper response was malformed.".to_owned());
    }
    let outcome = SubagentShellOutcome::from_wire_code(read_u32(12))
        .ok_or_else(|| "The shell helper response was malformed.".to_owned())?;
    let exit_code_raw = read_u32(16);
    let signal_raw = read_u32(20);
    let cleanup_raw = read_u32(24);
    let stdout_len = read_u32(28) as usize;
    let stderr_len = read_u32(32) as usize;
    let nonce =
        std::str::from_utf8(&response[36..100]).map_err(|_| "The shell helper response was malformed.".to_owned())?;
    let digest =
        std::str::from_utf8(&response[100..164]).map_err(|_| "The shell helper response was malformed.".to_owned())?;
    if cleanup_raw > 1
        || stdout_len > SUBAGENT_SHELL_STREAM_BYTES
        || stderr_len > SUBAGENT_SHELL_STREAM_BYTES
        || RESPONSE_FIXED_BYTES + stdout_len + stderr_len != response.len()
        || nonce != expected_nonce
        || digest != expected_effect_digest
    {
        return Err("The shell helper response was malformed.".to_owned());
    }
    let stdout_start = RESPONSE_FIXED_BYTES;
    Ok(SubagentShellResult {
        outcome,
        exit_code: if exit_code_raw == 0xffff_ffff { None } else { Some(exit_code_raw) },
        signal: if signal_raw == 0 { None } else { Some(signal_raw) },
        cleanup_confirmed: cleanup_raw == 1,
        stdout: decode_utf8_lossy_no_nul(&response[stdout_start..stdout_start + stdout_len]),
        stderr: decode_utf8_lossy_no_nul(&response[stdout_start + stdout_len..]),
    })
}

/// Decoded `AIDSH001` request frame.
pub struct DecodedShellRequest {
    pub timeout_ms: u32,
    pub nonce: String,
    pub effect_digest: String,
    pub command: String,
}

pub fn decode_subagent_shell_request(frame: &[u8]) -> Result<DecodedShellRequest, String> {
    if frame.len() < 28 + 128 {
        return Err("Malformed shell request.".to_owned());
    }
    if &frame[0..8] != b"AIDSH001" {
        return Err("Malformed shell request.".to_owned());
    }
    let read_u32 =
        |off: usize| -> u32 { u32::from_be_bytes([frame[off], frame[off + 1], frame[off + 2], frame[off + 3]]) };
    let version = read_u32(8);
    let nonce_len = read_u32(12) as usize;
    let digest_len = read_u32(16) as usize;
    let timeout_ms = read_u32(20);
    let cmd_len = read_u32(24) as usize;
    if version != 1 || nonce_len != 64 || digest_len != 64 || cmd_len == 0 || cmd_len > SUBAGENT_SHELL_COMMAND_BYTES {
        return Err("Malformed shell request.".to_owned());
    }
    if frame.len() != 28 + nonce_len + digest_len + cmd_len {
        return Err("Malformed shell request.".to_owned());
    }
    let nonce = std::str::from_utf8(&frame[28..92]).map_err(|_| "Invalid nonce".to_owned())?.to_owned();
    let effect_digest = std::str::from_utf8(&frame[92..156]).map_err(|_| "Invalid digest".to_owned())?.to_owned();
    let command = std::str::from_utf8(&frame[156..]).map_err(|_| "Invalid command UTF-8".to_owned())?.to_owned();
    validate_command(&command)?;
    Ok(DecodedShellRequest { timeout_ms, nonce, effect_digest, command })
}

pub struct ShellSpawnInvocation {
    pub binary: PathBuf,
    pub args: Vec<String>,
    pub request_bytes: Vec<u8>,
}

pub struct ShellSpawnOutcome {
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub control_write_failed: bool,
}

pub type ShellHelperSpawner = Arc<
    dyn Fn(
            ShellSpawnInvocation,
            CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<ShellSpawnOutcome, String>> + Send>>
        + Send
        + Sync,
>;

/// How a helper process closed (Node's `close` event: `(code, signal)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellHelperClose {
    pub code: Option<i32>,
    pub signal: Option<String>,
}

/// A spawned helper as `runSubagentShellProductionInert` drives it (TS `ChildProcessWithoutNullStreams`):
/// its three pipes, its `close` event, and `kill("SIGKILL")`.
pub struct ShellHelperChild {
    pub stdin: Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
    pub stdout: Box<dyn tokio::io::AsyncRead + Unpin + Send>,
    pub stderr: Box<dyn tokio::io::AsyncRead + Unpin + Send>,
    /// Resolves on helper close; an `Err` is the child's `error` event.
    pub closed: Pin<Box<dyn Future<Output = Result<ShellHelperClose, String>> + Send>>,
    /// `child.kill("SIGKILL")`.
    pub kill: Arc<dyn Fn() + Send + Sync>,
}

/// TS `spawnProcess`: starts the helper binary with the given argv (fixed env, cwd `/`).
pub type ShellHelperProcessSpawner =
    Arc<dyn Fn(ShellSpawnInvocation) -> Result<ShellHelperChild, String> + Send + Sync>;

pub struct RunSubagentShellInput {
    pub workspace_root: SubagentShellWorkspaceRoot,
    pub command: String,
    pub effect_digest: String,
    pub timeout_ms: u32,
    pub signal: CancellationToken,
    pub binary: Option<PathBuf>,
    pub nonce: Option<String>,
    pub spawner: Option<ShellHelperSpawner>,
    /// TS `spawnProcess`: the stream-level helper launcher `binary` runs through (default: the
    /// real process).
    pub spawn_process: Option<ShellHelperProcessSpawner>,
}

fn generate_hex_nonce() -> String {
    let mut out = String::with_capacity(64);
    for _ in 0..2 {
        for b in Uuid::new_v4().as_bytes() {
            out.push_str(&format!("{b:02x}"));
        }
    }
    out
}

/// Pure-Rust in-process implementation of `aiden-subagent-shell-runner serve`.
async fn run_inprocess_shell_helper(
    invocation: ShellSpawnInvocation,
    signal: CancellationToken,
) -> Result<ShellSpawnOutcome, String> {
    // Verify argv pinned root: serve --root <path> --device <dev> --inode <ino>
    if invocation.args.len() != 7
        || invocation.args[0] != "serve"
        || invocation.args[1] != "--root"
        || invocation.args[3] != "--device"
        || invocation.args[5] != "--inode"
    {
        return Ok(ShellSpawnOutcome {
            exit_code: Some(2),
            signal: None,
            stdout: Vec::new(),
            stderr: b"invalid args".to_vec(),
            control_write_failed: true,
        });
    }
    let root_path = &invocation.args[2];
    let expected_dev = &invocation.args[4];
    let expected_ino = &invocation.args[6];
    let pinned = match pin_subagent_shell_workspace_root(root_path) {
        Ok(p) if p.device == *expected_dev && p.inode == *expected_ino => p,
        _ => {
            return Ok(ShellSpawnOutcome {
                exit_code: Some(2),
                signal: None,
                stdout: Vec::new(),
                stderr: b"root mismatch".to_vec(),
                control_write_failed: true,
            });
        }
    };
    let req = match decode_subagent_shell_request(&invocation.request_bytes) {
        Ok(r) => r,
        Err(_) => {
            return Ok(ShellSpawnOutcome {
                exit_code: Some(2),
                signal: None,
                stdout: Vec::new(),
                stderr: b"bad request".to_vec(),
                control_write_failed: false,
            });
        }
    };

    // Private 0700 temp home/tmpdir cleaned up after run.
    struct PrivateDirGuard(PathBuf);
    impl Drop for PrivateDirGuard {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }
    let private_path = std::env::temp_dir().join(format!("aiden-subagent-shell-{}", Uuid::new_v4()));
    fs::create_dir_all(&private_path).map_err(|e| format!("private tmpdir failed: {e}"))?;
    let _private_guard = PrivateDirGuard(private_path.clone());
    fs::set_permissions(&private_path, fs::Permissions::from_mode(0o700)).ok();
    let home_dir = private_path.join("home");
    let tmp_dir = private_path.join("tmp");
    let xdg_dir = private_path.join("xdg");
    fs::create_dir_all(&home_dir).ok();
    fs::create_dir_all(&tmp_dir).ok();
    fs::create_dir_all(&xdg_dir).ok();
    fs::set_permissions(&home_dir, fs::Permissions::from_mode(0o700)).ok();
    fs::set_permissions(&tmp_dir, fs::Permissions::from_mode(0o700)).ok();
    fs::set_permissions(&xdg_dir, fs::Permissions::from_mode(0o700)).ok();

    let (shell_exe, shell_args): (&str, &[&str]) =
        if cfg!(target_os = "macos") { ("/bin/zsh", &["-f", "-c"]) } else { ("/bin/sh", &["-c"]) };

    let mut cmd = Command::new(shell_exe);
    cmd.args(shell_args)
        .arg(&req.command)
        .current_dir(&pinned.path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .env("HOME", &home_dir)
        .env("TMPDIR", &tmp_dir)
        .env("XDG_CONFIG_HOME", &xdg_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = match aiden_core::spawn_lock::with_spawn_lock(|| cmd.spawn()) {
        Ok(c) => c,
        Err(_) => {
            let payload = encode_subagent_shell_response(
                SubagentShellOutcome::SpawnFailed,
                None,
                None,
                true,
                &req.nonce,
                &req.effect_digest,
                b"",
                b"",
            );
            return Ok(ShellSpawnOutcome {
                exit_code: Some(0),
                signal: None,
                stdout: payload,
                stderr: Vec::new(),
                control_write_failed: false,
            });
        }
    };

    let child_pid = child.id().unwrap_or(0);
    let (Some(child_stdout), Some(child_stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err("Failed to capture child stdout/stderr pipes.".to_owned());
    };

    let limit_exceeded = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let limit_out = Arc::clone(&limit_exceeded);
    let limit_err = Arc::clone(&limit_exceeded);
    let limit_notify = Arc::new(tokio::sync::Notify::new());
    let notify_out = Arc::clone(&limit_notify);
    let notify_err = Arc::clone(&limit_notify);

    // Readers append into shared buffers so the runner can stop waiting once the group is gone:
    // like the native helper, a process that escaped the group (`setsid`) and still holds the
    // pipes must not keep the call open; whatever was captured is returned.
    fn spawn_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
        mut reader: R,
        buf: Arc<std::sync::Mutex<Vec<u8>>>,
        limit: Arc<std::sync::atomic::AtomicBool>,
        notify: Arc<tokio::sync::Notify>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut chunk = [0u8; 8192];
            loop {
                match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut guard = buf.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if guard.len() + n > SUBAGENT_SHELL_STREAM_BYTES {
                            let rem = SUBAGENT_SHELL_STREAM_BYTES.saturating_sub(guard.len());
                            guard.extend_from_slice(&chunk[..rem]);
                            drop(guard);
                            limit.store(true, std::sync::atomic::Ordering::SeqCst);
                            notify.notify_waiters();
                            break;
                        }
                        guard.extend_from_slice(&chunk[..n]);
                    }
                }
            }
        })
    }
    let out_buf = Arc::new(std::sync::Mutex::new(Vec::new()));
    let err_buf = Arc::new(std::sync::Mutex::new(Vec::new()));
    let out_task = spawn_reader(child_stdout, Arc::clone(&out_buf), limit_out, notify_out);
    let err_task = spawn_reader(child_stderr, Arc::clone(&err_buf), limit_err, notify_err);

    let kill_group = |pid_raw: u32| {
        if let Some(pid) = rustix::process::Pid::from_raw(pid_raw as i32) {
            rustix::process::kill_process_group(pid, rustix::process::Signal::KILL).ok();
        }
    };

    let mut outcome = SubagentShellOutcome::Exited;
    let mut exit_code: Option<u32> = None;
    let mut term_signal: Option<u32> = None;
    let timeout = tokio::time::sleep(Duration::from_millis(u64::from(req.timeout_ms)));
    tokio::pin!(timeout);

    tokio::select! {
        status_res = child.wait() => {
            if limit_exceeded.load(std::sync::atomic::Ordering::SeqCst) {
                outcome = SubagentShellOutcome::OutputLimit;
                kill_group(child_pid);
            } else if let Ok(status) = status_res {
                use std::os::unix::process::ExitStatusExt;
                if let Some(code) = status.code() {
                    outcome = SubagentShellOutcome::Exited;
                    exit_code = Some(code as u32);
                } else if let Some(sig) = status.signal() {
                    outcome = SubagentShellOutcome::Signaled;
                    term_signal = Some(sig as u32);
                }
            } else {
                outcome = SubagentShellOutcome::ProtocolFailed;
            }
        }
        () = &mut timeout => {
            outcome = SubagentShellOutcome::TimedOut;
            kill_group(child_pid);
            child.kill().await.ok();
            child.wait().await.ok();
        }
        () = signal.cancelled() => {
            outcome = SubagentShellOutcome::Cancelled;
            kill_group(child_pid);
            child.kill().await.ok();
            child.wait().await.ok();
        }
        () = limit_notify.notified() => {
            outcome = SubagentShellOutcome::OutputLimit;
            kill_group(child_pid);
            child.kill().await.ok();
            child.wait().await.ok();
        }
    }

    // Reap process group & confirm no live processes remain in it.
    kill_group(child_pid);
    let mut cleanup_confirmed = false;
    for _ in 0..40 {
        let alive = rustix::process::Pid::from_raw(child_pid as i32)
            .is_some_and(|pid| rustix::process::test_kill_process_group(pid).is_ok());
        if !alive {
            cleanup_confirmed = true;
            break;
        }
        kill_group(child_pid);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    if !cleanup_confirmed {
        outcome = SubagentShellOutcome::CleanupUnconfirmed;
    }

    // `cleanup_group` drains while the group exists, then closes the pipes without waiting for
    // EOF from processes that left it. Give the readers a short bounded drain, then stop them.
    let (out_abort, err_abort) = (out_task.abort_handle(), err_task.abort_handle());
    let drain = async {
        drop(out_task.await);
        drop(err_task.await);
    };
    if tokio::time::timeout(Duration::from_millis(250), drain).await.is_err() {
        out_abort.abort();
        err_abort.abort();
    }
    let stdout_bytes = std::mem::take(&mut *out_buf.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    let stderr_bytes = std::mem::take(&mut *err_buf.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    let frame = encode_subagent_shell_response(
        outcome,
        exit_code,
        term_signal,
        cleanup_confirmed,
        &req.nonce,
        &req.effect_digest,
        &stdout_bytes,
        &stderr_bytes,
    );
    Ok(ShellSpawnOutcome {
        exit_code: Some(0),
        signal: None,
        stdout: frame,
        stderr: Vec::new(),
        control_write_failed: false,
    })
}

/// Spawn an external helper binary (used when a test passes a custom helper script/binary).
/// The production `spawnProcess`: the real helper with a fixed, secret-free environment.
fn spawn_shell_helper_process(invocation: ShellSpawnInvocation) -> Result<ShellHelperChild, String> {
    let mut cmd = Command::new(&invocation.binary);
    cmd.args(&invocation.args)
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = aiden_core::spawn_lock::with_spawn_lock(|| cmd.spawn())
        .map_err(|e| format!("Failed to spawn shell helper: {e}"))?;
    let (Some(stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err("Failed to capture helper stdio pipes.".to_owned());
    };
    let kill_requested = Arc::new(tokio::sync::Notify::new());
    let kill_waiter = Arc::clone(&kill_requested);
    let closed = Box::pin(async move {
        let status = tokio::select! {
            status = child.wait() => status,
            () = kill_waiter.notified() => {
                child.start_kill().ok();
                child.wait().await
            }
        }
        .map_err(|e| e.to_string())?;
        use std::os::unix::process::ExitStatusExt;
        Ok(ShellHelperClose { code: status.code(), signal: status.signal().map(signal_name) })
    });
    Ok(ShellHelperChild {
        stdin: Box::new(stdin),
        stdout: Box::new(stdout),
        stderr: Box::new(stderr),
        closed,
        kill: Arc::new(move || kill_requested.notify_one()),
    })
}

fn signal_name(signal: i32) -> String {
    match signal {
        9 => "SIGKILL".to_owned(),
        15 => "SIGTERM".to_owned(),
        other => format!("SIG{other}"),
    }
}

/// The helper lifecycle of `runSubagentShellProductionInert`: write the framed request, collect
/// bounded stdout, and settle only once the helper closed **and** the control write settled. A
/// failed write closes stdin but never bypasses helper close; the watchdog (`timeoutMs + 2_500`)
/// fails the write and SIGKILLs the helper; an abort closes the control channel.
async fn drive_shell_helper_child(
    child: ShellHelperChild,
    request: Vec<u8>,
    signal: CancellationToken,
    timeout_ms: u32,
) -> Result<ShellSpawnOutcome, String> {
    type Writer = Box<dyn tokio::io::AsyncWrite + Unpin + Send>;
    type PendingWrite = Pin<Box<dyn Future<Output = Result<Writer, std::io::Error>> + Send>>;
    let ShellHelperChild { stdin, mut stdout, mut stderr, mut closed, kill } = child;
    // `child.stdin.write(request, callback)`: the in-flight write owns stdin, so dropping it is
    // `stdin.destroy()`, and a failed write destroys stdin at once (`failControlWrite`).
    let mut write: Option<PendingWrite> = Some(Box::pin(async move {
        let mut writer = stdin;
        writer.write_all(&request).await?;
        writer.flush().await?;
        Ok(writer)
    }));
    let mut stdin: Option<Writer> = None;
    let mut control_write_failed = false;
    let mut control_written = false;
    let mut chunks: Vec<u8> = Vec::new();
    let mut bytes = 0usize;
    let mut helper_error_bytes = 0usize;
    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut ended: Option<Result<ShellHelperClose, String>> = None;
    let mut aborted = false;
    let watchdog = tokio::time::sleep(Duration::from_millis(u64::from(timeout_ms) + 2_500));
    tokio::pin!(watchdog);
    let mut watchdog_fired = false;
    let mut out_buf = vec![0u8; 8192];
    let mut err_buf = vec![0u8; 4096];
    // `await Promise.all([closed, controlWritten])`.
    while !matches!(ended, Some(Err(_))) && (ended.is_none() || !control_written) {
        tokio::select! {
            biased;
            read = stdout.read(&mut out_buf), if stdout_open => match read {
                Ok(0) | Err(_) => stdout_open = false,
                Ok(n) => {
                    bytes += n;
                    if bytes > MAX_PROTOCOL_BYTES {
                        kill();
                    } else {
                        chunks.extend_from_slice(&out_buf[..n]);
                    }
                }
            },
            read = stderr.read(&mut err_buf), if stderr_open => match read {
                Ok(0) | Err(_) => stderr_open = false,
                Ok(n) => {
                    helper_error_bytes += n;
                    if helper_error_bytes > MAX_HELPER_ERROR_BYTES {
                        kill();
                    }
                }
            },
            result = async {
                match write.as_mut() {
                    Some(pending) => pending.await,
                    None => std::future::pending().await,
                }
            }, if write.is_some() => {
                write = None;
                control_written = true;
                match result {
                    Ok(writer) => stdin = Some(writer),
                    Err(_) => control_write_failed = true,
                }
            },
            result = &mut closed, if ended.is_none() => ended = Some(result),
            () = &mut watchdog, if !watchdog_fired => {
                watchdog_fired = true;
                // `failControlWrite(); child.kill("SIGKILL")`.
                control_write_failed = true;
                control_written = true;
                write = None;
                stdin = None;
                kill();
            },
            () = signal.cancelled(), if !aborted => {
                aborted = true;
                // `closeControl()`: destroying stdin fails a write still in flight.
                if write.take().is_some() {
                    control_write_failed = true;
                    control_written = true;
                }
                stdin = None;
            },
        }
    }
    // `finally`: every pipe is destroyed.
    drop(stdin);
    drop(stdout);
    drop(stderr);
    let Some(ended) = ended else {
        return Err("The shell helper failed before returning a verified outcome.".to_owned());
    };
    let ended = ended?;
    Ok(ShellSpawnOutcome {
        exit_code: ended.code,
        signal: ended.signal,
        stdout: chunks,
        stderr: Vec::new(),
        control_write_failed,
    })
}

/// `runSubagentShellProductionInert`.
pub async fn run_subagent_shell_production_inert(input: RunSubagentShellInput) -> Result<SubagentShellResult, String> {
    if input.signal.is_cancelled() {
        return Err("The shell request was cancelled.".to_owned());
    }
    let nonce = input.nonce.unwrap_or_else(generate_hex_nonce);
    let request_bytes = encode_subagent_shell_request(&input.command, &input.effect_digest, &nonce, input.timeout_ms)?;
    let args = vec![
        "serve".to_owned(),
        "--root".to_owned(),
        input.workspace_root.path.clone(),
        "--device".to_owned(),
        input.workspace_root.device.clone(),
        "--inode".to_owned(),
        input.workspace_root.inode.clone(),
    ];
    let outcome = if let Some(spawner) = input.spawner {
        let inv = ShellSpawnInvocation {
            binary: input.binary.unwrap_or_else(|| PathBuf::from(SHELL_RUNNER_PROGRAM)),
            args,
            request_bytes,
        };
        spawner(inv, input.signal.clone()).await?
    } else if input.binary.is_some() || input.spawn_process.is_some() {
        let binary = input.binary.unwrap_or_else(|| PathBuf::from(SHELL_RUNNER_PROGRAM));
        let spawn = input.spawn_process.unwrap_or_else(|| Arc::new(spawn_shell_helper_process));
        let child = spawn(ShellSpawnInvocation { binary, args, request_bytes: request_bytes.clone() })?;
        drive_shell_helper_child(child, request_bytes, input.signal.clone(), input.timeout_ms).await?
    } else {
        let inv = ShellSpawnInvocation { binary: PathBuf::from(SHELL_RUNNER_PROGRAM), args, request_bytes };
        run_inprocess_shell_helper(inv, input.signal.clone()).await?
    };

    if outcome.control_write_failed || outcome.exit_code != Some(0) || outcome.signal.is_some() {
        return Err("The shell helper failed before returning a verified outcome.".to_owned());
    }
    decode_subagent_shell_response(&outcome.stdout, &nonce, &input.effect_digest)
}
