//! port-of: main/services/subagents/subagent-shell-runner-io.test.ts

use std::fs;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_subagent_tools::shell::runner_io::{
    RunSubagentShellInput, ShellHelperChild, ShellHelperClose, ShellHelperProcessSpawner, ShellHelperSpawner,
    SubagentShellOutcome, SubagentShellRunnerRuntimePaths, SubagentShellWorkspaceRoot, decode_subagent_shell_response,
    encode_subagent_shell_request, pin_subagent_shell_workspace_root, resolve_subagent_shell_runner_binary,
    run_subagent_shell_production_inert,
};
use tokio_util::sync::CancellationToken;

fn digest() -> String {
    "a".repeat(64)
}

fn nonce() -> String {
    "b".repeat(64)
}

fn pinned_tempdir() -> (tempfile::TempDir, SubagentShellWorkspaceRoot) {
    let dir = tempfile::tempdir().unwrap();
    let canon = fs::canonicalize(dir.path()).unwrap();
    let root = pin_subagent_shell_workspace_root(canon.to_str().unwrap()).unwrap();
    (dir, root)
}

/// The runner's deadline for the fixture cases (`FIXTURE_DEADLINE_MS`): it also counts the shell
/// starting the fixture, so it only catches a hang, never races the fixture's own 1 s bound.
const FIXTURE_DEADLINE_MS: u32 = 15_000;

/// `build/native/aiden-subagent-shell-setsid-fixture`: the same in-tree C fixture the TS suite runs
/// (`native/subagent-shell-runner/setsid-fixture.c`), compiled once with the system C compiler the
/// way `scripts/build-subagent-shell-runner.mjs` builds it.
fn setsid_fixture() -> PathBuf {
    static FIXTURE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    FIXTURE
        .get_or_init(|| {
            let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../native/subagent-shell-runner/setsid-fixture.c");
            let out = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("aiden-subagent-shell-setsid-fixture-{}", std::process::id()));
            let status = std::process::Command::new("cc")
                .args(["-O2", "-Wall", "-Werror", "-o"])
                .arg(&out)
                .arg(&source)
                .status()
                .expect("run cc for the setsid fixture");
            assert!(status.success(), "cc failed to build {}", source.display());
            out
        })
        .clone()
}

fn read_pid(path: &std::path::Path) -> Option<i32> {
    fs::read_to_string(path).ok()?.trim().parse::<i32>().ok().filter(|pid| *pid > 1)
}

fn process_alive(pid: i32) -> bool {
    rustix::process::Pid::from_raw(pid).is_some_and(|pid| rustix::process::test_kill_process(pid).is_ok())
}

fn kill_process(pid: i32) {
    if let Some(pid) = rustix::process::Pid::from_raw(pid) {
        rustix::process::kill_process(pid, rustix::process::Signal::KILL).ok();
    }
}

/// Kills the published detached PID when the case ends, however it ends (`t.after(cleanup)`).
/// The case body has already waited for the marker, so one read is enough here.
struct KillOnDrop(std::path::PathBuf);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(pid) = read_pid(&self.0) {
            kill_process(pid);
        }
    }
}

async fn run_fixture(
    root: SubagentShellWorkspaceRoot,
    command: String,
) -> aiden_subagent_tools::shell::runner_io::SubagentShellResult {
    run_subagent_shell_production_inert(RunSubagentShellInput {
        workspace_root: root,
        command,
        effect_digest: digest(),
        timeout_ms: FIXTURE_DEADLINE_MS,
        signal: CancellationToken::new(),
        binary: None,
        nonce: None,
        spawner: None,
        spawn_process: None,
    })
    .await
    .unwrap()
}

/// ts: resolves packaged and development helper locations
#[test]
fn resolves_packaged_and_development_helper_locations() {
    let packaged = resolve_subagent_shell_runner_binary(&SubagentShellRunnerRuntimePaths {
        default_app: false,
        resources_path: Some("/Applications/Aiden.app/Contents/Resources".to_owned()),
        cwd: "/Users/dev/aiden".to_owned(),
    });
    assert_eq!(packaged, PathBuf::from("/Applications/Aiden.app/Contents/Helpers/aiden-subagent-shell-runner"));

    let dev = resolve_subagent_shell_runner_binary(&SubagentShellRunnerRuntimePaths {
        default_app: true,
        resources_path: Some("/Applications/Aiden.app/Contents/Resources".to_owned()),
        cwd: "/Users/dev/aiden".to_owned(),
    });
    assert_eq!(dev, PathBuf::from("/Users/dev/aiden/build/native/aiden-subagent-shell-runner"));

    let linux_packaged = resolve_subagent_shell_runner_binary(&SubagentShellRunnerRuntimePaths {
        default_app: false,
        resources_path: Some("/opt/Aiden Agent/resources".to_owned()),
        cwd: "/workspace".to_owned(),
    });
    assert_eq!(linux_packaged, PathBuf::from("/opt/Aiden Agent/Helpers/aiden-subagent-shell-runner"));
}

/// `run(t, command, timeoutMs = 2_000)`: the production runner against a fresh pinned workspace.
async fn run(command: &str, timeout_ms: u32) -> aiden_subagent_tools::shell::runner_io::SubagentShellResult {
    let (_dir, root) = pinned_tempdir();
    run_subagent_shell_production_inert(RunSubagentShellInput {
        workspace_root: root,
        command: command.to_owned(),
        effect_digest: digest(),
        timeout_ms,
        signal: CancellationToken::new(),
        binary: None,
        nonce: Some(nonce()),
        spawner: None,
        spawn_process: None,
    })
    .await
    .unwrap()
}

fn unix_like() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
}

/// ts: command exists only in the framed control payload, never helper argv or environment
#[tokio::test]
async fn command_exists_only_in_the_framed_control_payload_never_helper_argv_or_environment() {
    let secret = "COMMAND_SECRET_47f4";
    let args = Arc::new(Mutex::new(Vec::<String>::new()));
    let stdin = Arc::new(Mutex::new(Vec::<u8>::new()));
    let (seen_args, seen_stdin) = (Arc::clone(&args), Arc::clone(&stdin));
    // The spawn seam is the helper boundary; it fails the way TS's child emits `error: stop`.
    // Rust's invocation has no environment channel at all: the helper always starts from
    // `env_clear()` plus the fixed PATH/LANG/LC_ALL, so the command cannot reach its environment.
    let spawner: ShellHelperSpawner = Arc::new(move |invocation, _signal| {
        *seen_args.lock().unwrap() = invocation.args;
        *seen_stdin.lock().unwrap() = invocation.request_bytes;
        Box::pin(async { Err("stop".to_owned()) })
    });
    let error = run_subagent_shell_production_inert(RunSubagentShellInput {
        workspace_root: SubagentShellWorkspaceRoot {
            path: "/workspace".to_owned(),
            device: "1".to_owned(),
            inode: "2".to_owned(),
        },
        command: format!("printf {secret}"),
        effect_digest: digest(),
        timeout_ms: 100,
        signal: CancellationToken::new(),
        binary: None,
        nonce: Some(nonce()),
        spawner: Some(spawner),
        spawn_process: None,
    })
    .await
    .unwrap_err();
    assert!(error.contains("stop"), "{error}");
    assert!(!serde_json::to_string(&*args.lock().unwrap()).unwrap().contains(secret));
    assert!(String::from_utf8_lossy(&stdin.lock().unwrap()).contains(secret));
}

/// ts: protocol rejects hostile commands and response spoofing
#[test]
fn protocol_rejects_hostile_commands_and_response_spoofing() {
    for command in ["", "echo\0bad", "echo\rbad", "echo\u{1b}bad", "echo\u{202e}bad"] {
        let error = encode_subagent_shell_request(command, &digest(), &nonce(), 1).unwrap_err();
        assert!(error.contains("invalid"), "{command:?}: {error}");
    }
    let error = decode_subagent_shell_response(&[0u8; 163], &nonce(), &digest()).unwrap_err();
    assert!(error.contains("malformed"), "{error}");
    let mut spoof = vec![0u8; 164];
    spoof[0..8].copy_from_slice(b"AIDSR001");
    spoof[8..12].copy_from_slice(&1u32.to_be_bytes());
    spoof[12..16].copy_from_slice(&1u32.to_be_bytes());
    spoof[24..28].copy_from_slice(&1u32.to_be_bytes());
    spoof[36..100].copy_from_slice("c".repeat(64).as_bytes());
    spoof[100..164].copy_from_slice(digest().as_bytes());
    let error = decode_subagent_shell_response(&spoof, &nonce(), &digest()).unwrap_err();
    assert!(error.contains("malformed"), "{error}");
}

/// ts: native runner returns zero, nonzero, signal, and no-output outcomes
#[tokio::test]
async fn native_runner_returns_zero_nonzero_signal_and_no_output_outcomes() {
    if !unix_like() {
        return;
    }
    let hello = run("printf hello", 2_000).await;
    assert_eq!(
        (
            hello.outcome,
            hello.exit_code,
            hello.signal,
            hello.cleanup_confirmed,
            hello.stdout.as_str(),
            hello.stderr.as_str()
        ),
        (SubagentShellOutcome::Exited, Some(0), None, true, "hello", "")
    );
    let nonzero = run("printf bad >&2; exit 7", 2_000).await;
    assert_eq!(nonzero.outcome, SubagentShellOutcome::Exited);
    assert_eq!(nonzero.exit_code, Some(7));
    assert_eq!(nonzero.stderr, "bad");
    let signaled = run("kill -TERM $$", 2_000).await;
    assert_eq!(signaled.outcome, SubagentShellOutcome::Signaled);
    assert_eq!(signaled.signal, Some(15));
    assert_eq!(run(":", 2_000).await.stdout, "");
    assert_eq!(run("printf '\\377'", 2_000).await.stdout, "\u{FFFD}");
}

/// ts: native runner expands filename globs in subagent commands
#[tokio::test]
async fn native_runner_expands_filename_globs_in_subagent_commands() {
    if !unix_like() {
        return;
    }
    // POSIX sh treats -f as noglob, so this breaks if the rc-skipping zsh flag is passed to /bin/sh.
    let result = run("touch a.ts b.ts c.md && printf '%s\\n' *.ts", 2_000).await;
    assert_eq!(result.outcome, SubagentShellOutcome::Exited);
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.stdout, "a.ts\nb.ts\n");
}

const PHASE5D_SECRET: &str = "AIDEN_PHASE5D_SECRET";
const SECRET_ENV_CASE: &str =
    "subagent_shell_runner_io::native_runner_uses_a_secret_free_fixed_environment_and_private_0700_directories";

/// ts: native runner uses a secret-free fixed environment and private 0700 directories
#[tokio::test]
async fn native_runner_uses_a_secret_free_fixed_environment_and_private_0700_directories() {
    if !unix_like() {
        return;
    }
    // `process.env.AIDEN_PHASE5D_SECRET = "must-not-cross"`: the host process carries the secret.
    // Rust may not mutate its own environment, so the case re-runs itself in a child test process
    // started with the secret set, and the assertions run there.
    if aiden_core::EnvSnapshot::capture_all().get(PHASE5D_SECRET) != Some("must-not-cross") {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([SECRET_ENV_CASE, "--exact", "--test-threads=1"])
            .env(PHASE5D_SECRET, "must-not-cross")
            .status()
            .unwrap();
        assert!(status.success(), "the case failed with the secret in the host environment");
        return;
    }
    let mode_command = if cfg!(target_os = "linux") {
        "stat -c '%a' \"$HOME\" \"$TMPDIR\" \"$XDG_CONFIG_HOME\""
    } else {
        "stat -f '%Lp' \"$HOME\" \"$TMPDIR\" \"$XDG_CONFIG_HOME\""
    };
    let result = run(
        &[r#"printf '%s\n' "${AIDEN_PHASE5D_SECRET-unset}" "$PATH" "$LANG""#, mode_command, "test ! -t 0"].join("; "),
        2_000,
    )
    .await;
    assert_eq!(result.outcome, SubagentShellOutcome::Exited);
    assert_eq!(result.stdout, "unset\n/usr/bin:/bin:/usr/sbin:/sbin\nC\n700\n700\n700\n");
    let environment = run("env | sort", 2_000).await.stdout;
    for forbidden in [
        "AIDEN_",
        "ANTHROPIC_",
        "AWS_",
        "AZURE_",
        "DYLD_",
        "ELECTRON_",
        "GOOGLE_",
        "HTTP_PROXY=",
        "HTTPS_PROXY=",
        "MCP_",
        "NODE_",
        "NPM_TOKEN=",
        "OPENAI_",
        "SSH_AUTH_SOCK=",
    ] {
        assert!(!environment.lines().any(|line| line.starts_with(forbidden)), "{forbidden} in:\n{environment}");
    }
}

/// ts: timeout, cancellation, output floods, and held pipes clean the occupied group
#[tokio::test]
async fn timeout_cancellation_output_floods_and_held_pipes_clean_the_occupied_group() {
    if !unix_like() {
        return;
    }
    assert_eq!(run("sleep 30", 30).await.outcome, SubagentShellOutcome::TimedOut);
    assert_eq!(
        run("/usr/bin/yes x & /usr/bin/yes y >&2 & wait", 2_000).await.outcome,
        SubagentShellOutcome::OutputLimit
    );
    assert!(run("(sleep 30) & printf done", 2_000).await.cleanup_confirmed);
    assert_eq!(
        run("(trap '' TERM; while kill -0 $PPID; do sleep 1; done) & wait", 30).await.outcome,
        SubagentShellOutcome::TimedOut
    );

    let (_dir, root) = pinned_tempdir();
    let controller = CancellationToken::new();
    let pending = run_subagent_shell_production_inert(RunSubagentShellInput {
        workspace_root: root,
        command: "sleep 30".to_owned(),
        effect_digest: digest(),
        timeout_ms: 10_000,
        signal: controller.clone(),
        binary: None,
        nonce: Some(nonce()),
        spawner: None,
        spawn_process: None,
    });
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        controller.cancel();
    });
    assert_eq!(pending.await.unwrap().outcome, SubagentShellOutcome::Cancelled);
}

/// ts: workspace identity drift is rejected before shell execution
#[tokio::test]
async fn workspace_identity_drift_is_rejected_before_shell_execution() {
    if !unix_like() {
        return;
    }
    let (dir, mut root) = pinned_tempdir();
    root.inode = (root.inode.parse::<u128>().unwrap() + 1).to_string();
    let error = run_subagent_shell_production_inert(RunSubagentShellInput {
        workspace_root: root,
        command: "printf should-not-run".to_owned(),
        effect_digest: digest(),
        timeout_ms: 1_000,
        signal: CancellationToken::new(),
        binary: None,
        nonce: Some(nonce()),
        spawner: None,
        spawn_process: None,
    })
    .await
    .unwrap_err();
    assert!(error.contains("failed before"), "{error}");
    assert!(fs::metadata(dir.path()).unwrap().is_dir());
}

/// ts: a deliberate setsid double-fork proves the documented containment limit and self-cleans${delay ? " after delayed detachment" : ""}
#[tokio::test]
async fn a_deliberate_setsid_double_fork_proves_the_documented_containment_limit_and_self_cleans() {
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        return;
    }
    let fixture = setsid_fixture();
    for delay in [false, true] {
        let (dir, root) = pinned_tempdir();
        let marker = dir.path().join("detached.pid");
        let _cleanup = KillOnDrop(marker.clone());
        let command =
            format!("{} {}{}", fixture.display(), marker.display(), if delay { " --delay-detach" } else { "" });
        let result = run_fixture(root, command).await;
        assert_eq!(result.exit_code, Some(0), "delay={delay}");
        assert_eq!(result.outcome, SubagentShellOutcome::Exited, "delay={delay}");
        // Up to 20 s (`markerDeadline`), polling every 50 ms.
        let mut pid = None;
        for _ in 0..400 {
            pid = read_pid(&marker);
            if pid.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let pid = pid.expect("detached fixture must publish its PID");
        assert!(pid > 1, "detached fixture must publish its PID");
        assert!(process_alive(pid), "the detached grandchild escaped the process group (delay={delay})");
    }
}

/// What the test's fake helper child exposes (TS: `child`, its PassThrough/Writable pipes and
/// `kill`): each pipe reports `destroyed` when the runner drops it.
struct FakeChild {
    stdin_destroyed: Arc<AtomicBool>,
    stdout_destroyed: Arc<AtomicBool>,
    stderr_destroyed: Arc<AtomicBool>,
    stdout: Option<tokio::io::DuplexStream>,
    close: Option<tokio::sync::oneshot::Sender<ShellHelperClose>>,
    kills: Arc<Mutex<Vec<&'static str>>>,
}

impl FakeChild {
    fn emit_close(&mut self, code: Option<i32>, signal: Option<&str>) {
        if let Some(close) = self.close.take() {
            let _ = close.send(ShellHelperClose { code, signal: signal.map(str::to_owned) });
        }
    }
}

/// A pipe end that records `destroyed` when dropped.
struct Tracked<T> {
    inner: T,
    destroyed: Arc<AtomicBool>,
}

impl<T> Drop for Tracked<T> {
    fn drop(&mut self) {
        self.destroyed.store(true, Ordering::SeqCst);
    }
}

impl<T: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Tracked<T> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

/// How the fake stdin settles the control write (TS's `stdin.write` callback / `error` event).
enum WriteScript {
    /// `callback(Object.assign(new Error(`write ${code}`), { code }))`, asynchronously.
    CallbackError(std::io::ErrorKind),
    /// `stdin.write = () => { throw ... }`.
    Synchronous,
    /// The callback is held by the test (`finishWrite`) and settled later, or never.
    Held(tokio::sync::oneshot::Receiver<HeldSettlement>),
}

enum HeldSettlement {
    Success,
    CallbackError,
    StreamError,
}

struct FakeStdin {
    script: WriteScript,
    polled: bool,
    stream_error: bool,
}

impl tokio::io::AsyncWrite for FakeStdin {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        use std::task::Poll;
        let first = !self.polled;
        self.polled = true;
        match &mut self.script {
            WriteScript::Synchronous => Poll::Ready(Err(std::io::Error::other("synchronous write failure"))),
            WriteScript::CallbackError(kind) => {
                if first {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(Err(std::io::Error::new(*kind, "write failed")))
                }
            }
            WriteScript::Held(settle) => match std::pin::Pin::new(settle).poll(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(Ok(HeldSettlement::Success)) => Poll::Ready(Ok(buf.len())),
                Poll::Ready(Ok(HeldSettlement::StreamError)) => {
                    self.stream_error = true;
                    Poll::Ready(Ok(buf.len()))
                }
                Poll::Ready(Ok(HeldSettlement::CallbackError) | Err(_)) => {
                    Poll::Ready(Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "late EPIPE")))
                }
            },
        }
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        // `stdin.emit("error", error)`: the stream itself fails after accepting the bytes.
        std::task::Poll::Ready(if self.stream_error {
            Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "late EPIPE"))
        } else {
            Ok(())
        })
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

impl tokio::io::AsyncWrite for Tracked<FakeStdin> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// TS `spawnProcess: () => child`: hands the runner one scripted child; `kill` records the signal
/// and, when `close_on_kill`, emits `close(null, "SIGKILL")` like the TS fake.
fn fake_child(script: WriteScript, close_on_kill: bool) -> (ShellHelperProcessSpawner, Arc<Mutex<Option<FakeChild>>>) {
    let handle: Arc<Mutex<Option<FakeChild>>> = Arc::default();
    let slot = Arc::new(Mutex::new(Some(script)));
    let spawned = Arc::clone(&handle);
    let spawner: ShellHelperProcessSpawner = Arc::new(move |_invocation| {
        let script = slot.lock().unwrap().take().expect("one spawn");
        let (stdin_destroyed, stdout_destroyed, stderr_destroyed) = (Arc::default(), Arc::default(), Arc::default());
        let (stdout_writer, stdout_reader) = tokio::io::duplex(64 * 1024);
        let (stderr_writer, stderr_reader) = tokio::io::duplex(1024);
        let (close_tx, close_rx) = tokio::sync::oneshot::channel::<ShellHelperClose>();
        let kills: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let kill_handle = Arc::clone(&spawned);
        let kill_log = Arc::clone(&kills);
        let kill: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            kill_log.lock().unwrap().push("SIGKILL");
            if close_on_kill && let Some(child) = kill_handle.lock().unwrap().as_mut() {
                child.emit_close(None, Some("SIGKILL"));
            }
        });
        *spawned.lock().unwrap() = Some(FakeChild {
            stdin_destroyed: Arc::clone(&stdin_destroyed),
            stdout_destroyed: Arc::clone(&stdout_destroyed),
            stderr_destroyed: Arc::clone(&stderr_destroyed),
            stdout: Some(stdout_writer),
            close: Some(close_tx),
            kills,
        });
        // The stderr writer stays open with the child, like an idle PassThrough.
        std::mem::forget(stderr_writer);
        Ok(ShellHelperChild {
            stdin: Box::new(Tracked {
                inner: FakeStdin { script, polled: false, stream_error: false },
                destroyed: stdin_destroyed,
            }),
            stdout: Box::new(Tracked { inner: stdout_reader, destroyed: stdout_destroyed }),
            stderr: Box::new(Tracked { inner: stderr_reader, destroyed: stderr_destroyed }),
            closed: Box::pin(async move { close_rx.await.map_err(|_| "helper vanished".to_owned()) }),
            kill,
        })
    });
    (spawner, handle)
}

fn fake_input(command: &str, timeout_ms: u32, spawn_process: ShellHelperProcessSpawner) -> RunSubagentShellInput {
    RunSubagentShellInput {
        workspace_root: SubagentShellWorkspaceRoot {
            path: "/workspace".to_owned(),
            device: "1".to_owned(),
            inode: "2".to_owned(),
        },
        command: command.to_owned(),
        effect_digest: digest(),
        timeout_ms,
        signal: CancellationToken::new(),
        binary: None,
        nonce: Some(nonce()),
        spawner: None,
        spawn_process: Some(spawn_process),
    }
}

fn destroyed(flag: &Arc<AtomicBool>) -> bool {
    flag.load(Ordering::SeqCst)
}

/// `await new Promise((resolve) => setImmediate(resolve))`.
async fn set_immediate() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

/// ts: control-channel ${failure} failure waits for helper close and rejects normally
#[tokio::test]
async fn control_channel_failure_waits_for_helper_close_and_rejects_normally() {
    for failure in ["EPIPE", "EIO", "synchronous"] {
        let script = match failure {
            "EPIPE" => WriteScript::CallbackError(std::io::ErrorKind::BrokenPipe),
            "EIO" => WriteScript::CallbackError(std::io::ErrorKind::Other),
            _ => WriteScript::Synchronous,
        };
        let (spawn_process, child) = fake_child(script, false);
        let settled = Arc::new(AtomicBool::new(false));
        let pending = tokio::spawn({
            let settled = Arc::clone(&settled);
            async move {
                let result =
                    run_subagent_shell_production_inert(fake_input("printf should-not-run", 1_000, spawn_process))
                        .await;
                settled.store(true, Ordering::SeqCst);
                result
            }
        });
        while child.lock().unwrap().is_none() {
            tokio::task::yield_now().await;
        }
        set_immediate().await;
        let (stdin_destroyed, stdout_destroyed, stderr_destroyed) = {
            let guard = child.lock().unwrap();
            let child = guard.as_ref().unwrap();
            (
                Arc::clone(&child.stdin_destroyed),
                Arc::clone(&child.stdout_destroyed),
                Arc::clone(&child.stderr_destroyed),
            )
        };
        assert!(destroyed(&stdin_destroyed), "{failure}");
        assert!(!settled.load(Ordering::SeqCst), "write errors must not bypass helper close/cleanup ({failure})");
        // Even a zero exit cannot turn a failed control write into trusted success.
        child.lock().unwrap().as_mut().unwrap().emit_close(Some(0), None);
        let error = pending.await.unwrap().unwrap_err();
        assert!(error.contains("failed before returning a verified outcome"), "{failure}: {error}");
        assert!(destroyed(&stdout_destroyed), "{failure}");
        assert!(destroyed(&stderr_destroyed), "{failure}");
    }
}

/// ts: a failed control write keeps the watchdog until helper close
#[tokio::test]
async fn a_failed_control_write_keeps_the_watchdog_until_helper_close() {
    let (spawn_process, child) = fake_child(WriteScript::CallbackError(std::io::ErrorKind::BrokenPipe), true);
    let error =
        run_subagent_shell_production_inert(fake_input("printf should-not-run", 1, spawn_process)).await.unwrap_err();
    assert!(error.contains("failed before returning a verified outcome"), "{error}");
    let guard = child.lock().unwrap();
    let child = guard.as_ref().unwrap();
    assert_eq!(*child.kills.lock().unwrap(), ["SIGKILL"]);
    assert!(destroyed(&child.stdin_destroyed));
    assert!(destroyed(&child.stdout_destroyed));
    assert!(destroyed(&child.stderr_destroyed));
}

/// ts: helper close waits for the control-write callback (${settlement})
#[tokio::test]
async fn helper_close_waits_for_the_control_write_callback() {
    for settlement in ["success", "callback-error", "stream-error", "watchdog"] {
        let (finish_write, held) = tokio::sync::oneshot::channel::<HeldSettlement>();
        let (spawn_process, child) = fake_child(WriteScript::Held(held), false);
        let settled = Arc::new(AtomicBool::new(false));
        let pending = tokio::spawn({
            let settled = Arc::clone(&settled);
            async move {
                let result = run_subagent_shell_production_inert(fake_input("printf done", 1, spawn_process)).await;
                settled.store(true, Ordering::SeqCst);
                result
            }
        });
        while child.lock().unwrap().is_none() {
            tokio::task::yield_now().await;
        }
        let mut response = vec![0u8; 164];
        response[0..8].copy_from_slice(b"AIDSR001");
        response[8..12].copy_from_slice(&1u32.to_be_bytes());
        response[12..16].copy_from_slice(&1u32.to_be_bytes());
        response[24..28].copy_from_slice(&1u32.to_be_bytes());
        response[36..100].copy_from_slice(nonce().as_bytes());
        response[100..164].copy_from_slice(digest().as_bytes());
        // `stdout.write(response); child.emit("close", 0, null)`; the writer stays open (a
        // PassThrough is never ended), so the runner must rely on close, not EOF.
        let mut stdout = child.lock().unwrap().as_mut().unwrap().stdout.take().unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut stdout, &response).await.unwrap();
        let (stdin_destroyed, stdout_destroyed, stderr_destroyed) = {
            let mut guard = child.lock().unwrap();
            let child = guard.as_mut().unwrap();
            child.emit_close(Some(0), None);
            (
                Arc::clone(&child.stdin_destroyed),
                Arc::clone(&child.stdout_destroyed),
                Arc::clone(&child.stderr_destroyed),
            )
        };
        set_immediate().await;
        assert!(!settled.load(Ordering::SeqCst), "a valid response cannot precede write settlement ({settlement})");
        match settlement {
            "success" => drop(finish_write.send(HeldSettlement::Success)),
            "callback-error" => drop(finish_write.send(HeldSettlement::CallbackError)),
            "stream-error" => drop(finish_write.send(HeldSettlement::StreamError)),
            // The watchdog case deliberately never settles the callback.
            _ => std::mem::forget(finish_write),
        }
        let result = pending.await.unwrap();
        if settlement == "success" {
            assert_eq!(result.unwrap().outcome, SubagentShellOutcome::Exited);
        } else {
            let error = result.unwrap_err();
            assert!(error.contains("failed before returning a verified outcome"), "{settlement}: {error}");
        }
        assert!(destroyed(&stdin_destroyed), "{settlement}");
        assert!(destroyed(&stdout_destroyed), "{settlement}");
        assert!(destroyed(&stderr_destroyed), "{settlement}");
        drop(stdout);
    }
}

/// ts: a stalled setsid handshake fails closed on the fixture's own bounded wait
#[tokio::test]
async fn a_stalled_setsid_handshake_fails_closed_on_the_fixtures_own_bounded_wait() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let (dir, root) = pinned_tempdir();
    let marker = dir.path().join("detached.pid");
    let result = run_fixture(root, format!("{} {} --stall-detach", setsid_fixture().display(), marker.display())).await;
    assert_eq!(result.outcome, SubagentShellOutcome::Exited);
    assert_eq!(result.exit_code, Some(75));
    assert_eq!(fs::metadata(&marker).map_err(|e| e.kind()).unwrap_err(), std::io::ErrorKind::NotFound);
}

/// ts: a timed-out publication cannot leave a detached child without a readiness marker
#[tokio::test]
async fn a_timed_out_publication_cannot_leave_a_detached_child_without_a_readiness_marker() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let (dir, root) = pinned_tempdir();
    let marker = dir.path().join("detached.pid");
    let witness = dir.path().join("detached.pid.spawned");
    let _cleanup = KillOnDrop(witness.clone());
    let result =
        run_fixture(root, format!("{} {} --stall-publish", setsid_fixture().display(), marker.display())).await;
    assert_eq!(result.outcome, SubagentShellOutcome::Exited);
    assert_eq!(result.exit_code, Some(75));
    let pid = read_pid(&witness).expect("the fixture's spawned witness");
    assert!(pid > 1);
    assert_eq!(fs::metadata(&marker).map_err(|e| e.kind()).unwrap_err(), std::io::ErrorKind::NotFound);
    // Up to 5 s, polling every 25 ms.
    for _ in 0..200 {
        if !process_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("detached child must exit after failed publication");
}
