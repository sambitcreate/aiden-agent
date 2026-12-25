//! Bounded child process runner with timeout, output caps, and cancellation
//! (`main/services/bot-computers/bounded-process.ts`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinSet;

use crate::types::{BotComputerError, BotComputerErrorCode};

/// What to do when stdout/stderr exceeds its byte cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowPolicy {
    Truncate,
    Fail,
}

/// Cancellation handle analogous to `AbortSignal`.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    notify: Arc<Notify>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        if !self.cancelled.swap(true, std::sync::atomic::Ordering::SeqCst) {
            self.notify.notify_waiters();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let notified = self.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }
}

/// Options for [`run_bounded_process`].
pub struct BoundedProcessOptions {
    pub env: BTreeMap<String, String>,
    pub timeout_ms: u64,
    pub cancel: Option<CancelToken>,
    pub max_stdout_bytes: usize,
    pub max_stderr_bytes: usize,
    pub overflow: OverflowPolicy,
    pub stdin: Option<String>,
    pub stdin_file: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub on_spawn: Option<Arc<dyn Fn() + Send + Sync>>,
    pub kill_on_abort: bool,
}

impl Default for BoundedProcessOptions {
    fn default() -> Self {
        Self {
            env: BTreeMap::new(),
            timeout_ms: 30_000,
            cancel: None,
            max_stdout_bytes: 1024 * 1024,
            max_stderr_bytes: 64 * 1024,
            overflow: OverflowPolicy::Fail,
            stdin: None,
            stdin_file: None,
            cwd: None,
            on_spawn: None,
            kill_on_abort: false,
        }
    }
}

/// Result of [`run_bounded_process`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedProcessResult {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub timed_out: bool,
}

const TERMINATE_GRACE: Duration = Duration::from_millis(500);
const KILL_GRACE: Duration = Duration::from_millis(1_000);
/// How long the pipes may stay open once the child was ended (a grandchild can hold them).
const DRAIN_GRACE: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Captured {
    bytes: Vec<u8>,
    truncated: bool,
}

/// Keep the first `limit` bytes and drain the rest, so a chatty child never blocks on a full pipe.
/// The first byte past the cap reports `overflow`, when the caller wants the child ended for it.
async fn read_capped<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
    captured: Arc<Mutex<Captured>>,
    overflow: Option<(mpsc::UnboundedSender<BotComputerError>, &'static str)>,
) {
    let mut buf = [0u8; 8192];
    while let Ok(read) = reader.read(&mut buf).await {
        if read == 0 {
            return;
        }
        let mut captured = captured.lock().unwrap();
        let room = limit.saturating_sub(captured.bytes.len());
        captured.bytes.extend_from_slice(&buf[..read.min(room)]);
        if read > room && !captured.truncated {
            captured.truncated = true;
            if let Some((failures, message)) = &overflow {
                let _ = failures.send(BotComputerError::new(BotComputerErrorCode::LumeFailed, *message));
            }
        }
    }
}

/// `terminateDirectChild`: TERM, a grace period, then KILL. `child` is not reaped until its `wait`
/// returns here, so its pid can never belong to another process.
pub(crate) async fn terminate(child: &mut Child, kill_now: bool) {
    if !kill_now
        && let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()).and_then(rustix::process::Pid::from_raw)
        && rustix::process::kill_process(pid, rustix::process::Signal::TERM).is_ok()
        && tokio::time::timeout(TERMINATE_GRACE, child.wait()).await.is_ok()
    {
        return;
    }
    let _ = child.start_kill();
    let _ = tokio::time::timeout(KILL_GRACE, child.wait()).await;
}

/// Run one fixed executable with no shell, an exact environment, and bounded output (`runBoundedProcess`).
/// A timeout ends the child (TERM, then KILL) and is reported in the result; Cancel rejects.
pub async fn run_bounded_process(
    command: &str,
    args: &[String],
    options: BoundedProcessOptions,
) -> Result<BoundedProcessResult, BotComputerError> {
    let cancelled = || BotComputerError::new(BotComputerErrorCode::Cancelled, "The request was cancelled.");
    let unreadable = || BotComputerError::new(BotComputerErrorCode::Invalid, "The file to copy can't be read.");
    if options.cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
        return Err(cancelled());
    }
    // Opened before the child starts, so a missing file leaves no child waiting for input.
    let stdin_file = match &options.stdin_file {
        Some(path) if options.stdin.is_none() => Some(tokio::fs::File::open(path).await.map_err(|_| unreadable())?),
        _ => None,
    };
    let mut cmd = Command::new(command);
    cmd.args(args).env_clear().envs(&options.env).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(cwd) = &options.cwd {
        cmd.current_dir(cwd);
    }
    let has_stdin = options.stdin.is_some() || stdin_file.is_some();
    cmd.stdin(if has_stdin { Stdio::piped() } else { Stdio::null() });

    let mut child = aiden_core::spawn_lock::with_spawn_lock(|| cmd.spawn()).map_err(|err| {
        let msg = if err.kind() == std::io::ErrorKind::NotFound {
            format!("{command} is missing.")
        } else {
            format!("{command} could not start.")
        };
        BotComputerError::new(BotComputerErrorCode::LumeFailed, msg)
    })?;
    if let Some(cb) = &options.on_spawn {
        cb();
    }

    let (failures, mut failed) = mpsc::unbounded_channel();
    let mut pipes = JoinSet::new();
    if let Some(mut child_stdin) = child.stdin.take() {
        let stdin_failures = failures.clone();
        let text = options.stdin;
        // Not in `pipes`: a child that exits without reading its input is done all the same.
        tokio::spawn(async move {
            if let Some(text) = text {
                let _ = child_stdin.write_all(text.as_bytes()).await;
            } else if let Some(mut file) = stdin_file {
                let mut chunk = vec![0u8; 64 * 1024];
                loop {
                    match file.read(&mut chunk).await {
                        Ok(0) => break,
                        Ok(read) if child_stdin.write_all(&chunk[..read]).await.is_ok() => {}
                        Ok(_) => return,
                        Err(_) => {
                            let _ = stdin_failures.send(BotComputerError::new(
                                BotComputerErrorCode::Invalid,
                                "The file to copy can't be read.",
                            ));
                            return;
                        }
                    }
                }
            }
            let _ = child_stdin.shutdown().await;
        });
    }

    let ends_child = options.overflow == OverflowPolicy::Fail;
    let stdout = Arc::new(Mutex::new(Captured::default()));
    let stderr = Arc::new(Mutex::new(Captured::default()));
    pipes.spawn(read_capped(
        child.stdout.take().expect("stdout piped"),
        options.max_stdout_bytes,
        Arc::clone(&stdout),
        ends_child.then(|| (failures.clone(), "The helper returned too much output.")),
    ));
    pipes.spawn(read_capped(
        child.stderr.take().expect("stderr piped"),
        options.max_stderr_bytes,
        Arc::clone(&stderr),
        ends_child.then(|| (failures.clone(), "The helper returned too much diagnostic output.")),
    ));

    enum End {
        Closed,
        Cancelled,
        TimedOut,
        Failed(BotComputerError),
    }
    let end = {
        let cancel = async {
            match &options.cancel {
                Some(token) => token.cancelled().await,
                None => std::future::pending().await,
            }
        };
        // Exit alone isn't the end: the output is complete only once both pipes have closed, and the
        // timeout and Cancel still bound that wait.
        let closed = async {
            let _ = child.wait().await;
            while pipes.join_next().await.is_some() {}
        };
        tokio::select! {
            biased;
            () = cancel => End::Cancelled,
            Some(error) = failed.recv() => End::Failed(error),
            () = closed => End::Closed,
            () = tokio::time::sleep(Duration::from_millis(options.timeout_ms)) => End::TimedOut,
        }
    };
    if !matches!(end, End::Closed) {
        terminate(&mut child, options.kill_on_abort && matches!(end, End::Cancelled)).await;
        let _ = tokio::time::timeout(DRAIN_GRACE, async { while pipes.join_next().await.is_some() {} }).await;
        pipes.abort_all();
    }
    let timed_out = match end {
        End::Cancelled => return Err(cancelled()),
        End::Failed(error) => return Err(error),
        End::TimedOut => true,
        End::Closed => false,
    };
    // Output past the cap that was read in the same moment the child exited.
    if let Ok(error) = failed.try_recv() {
        return Err(error);
    }
    let exit_code = child.try_wait().ok().flatten().and_then(|status| status.code());
    let stdout = std::mem::take(&mut *stdout.lock().unwrap());
    let stderr = std::mem::take(&mut *stderr.lock().unwrap());
    Ok(BoundedProcessResult {
        exit_code,
        stdout: String::from_utf8_lossy(&stdout.bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr.bytes).into_owned(),
        truncated: stdout.truncated || stderr.truncated,
        timed_out,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Vec<String> {
        vec!["-c".to_owned(), script.to_owned()]
    }

    fn options(timeout_ms: u64) -> BoundedProcessOptions {
        BoundedProcessOptions { timeout_ms, ..BoundedProcessOptions::default() }
    }

    /// `lume create` cleans up its half-made VM on TERM; a KILL would never let it.
    #[tokio::test]
    async fn cancel_lets_a_child_that_handles_term_finish_cleaning_up() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let cleaned = dir.path().join("cleaned");
        let script = format!(
            "trap 'echo done > {0}; exit 0' TERM; echo > {1}; while [ -e {1} ]; do /bin/sleep 0.05; done",
            cleaned.display(),
            ready.display()
        );
        let cancel = CancelToken::new();
        let running = tokio::spawn({
            let options = BoundedProcessOptions { cancel: Some(cancel.clone()), ..options(30_000) };
            async move { run_bounded_process("/bin/sh", &sh(&script), options).await }
        });
        while !ready.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
        assert_eq!(running.await.unwrap().unwrap_err().code, BotComputerErrorCode::Cancelled);
        assert!(cleaned.exists(), "TERM reached the child before any KILL");
    }

    /// A background process that inherits stdout must not outlast the caller's timeout.
    #[tokio::test]
    async fn a_grandchild_holding_the_pipes_cannot_outlast_the_timeout() {
        let started = tokio::time::Instant::now();
        let result =
            run_bounded_process("/bin/sh", &sh("echo hi; /bin/sleep 20 & exit 0"), options(1_000)).await.unwrap();
        assert!(result.timed_out);
        assert_eq!(result.stdout, "hi\n", "what was printed is still reported");
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    #[tokio::test]
    async fn a_missing_stdin_file_starts_no_child() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran");
        let options = BoundedProcessOptions { stdin_file: Some(dir.path().join("absent")), ..options(5_000) };
        let error = run_bounded_process("/usr/bin/touch", &[marker.display().to_string()], options).await.unwrap_err();
        assert_eq!(error.message, "The file to copy can't be read.");
        assert!(!marker.exists());
    }
}
