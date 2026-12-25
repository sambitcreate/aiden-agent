//! One supervised ACP agent process (`main/services/acp/process.ts`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use aiden_shared::stderr_diagnostics::{StderrDiagnosticFramer, StderrTail, Utf8Decoder};

use crate::errors::{AcpHarnessError, AcpHarnessErrorCode, redact_secrets};

const STDERR_TAIL_BYTES: usize = 16 * 1024;
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
const TERM_GRACE_MS: u64 = 1_000;
const KILL_GRACE_MS: u64 = 1_500;
/// How long an exit waits for the last stderr bytes. A helper that left the group can hold the
/// pipe open for longer.
const STDERR_DRAIN_MS: u64 = 250;
/// The raw line the sign-in observer may accumulate.
const MAX_RAW_STDERR_LINE_BYTES: usize = 64 * 1024;
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Process groups of agents that are still running (`liveGroups`) and the exit hook that kills
/// them (`installExitHook`). Node runs `process.once("exit")` synchronously; Rust has no exit hook
/// without unsafe code, so the set lives in one small reaper shell the app starts with the first
/// agent. The app holds the write end of the reaper's stdin; when the app exits by any route
/// (quit, `std::process::exit`, a crash), the pipe closes and the reaper `SIGKILL`s every group
/// still in the set, so agents never outlive Aiden.
#[cfg(unix)]
mod exit_hook {
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    use std::process::{ChildStdin, Command, Stdio};
    use std::sync::{Mutex, OnceLock};

    use aiden_core::spawn_lock::SpawnLocked as _;

    const REAPER: &str = r#"groups=" "
while IFS= read -r line; do
  case "$line" in
    +*) groups="$groups${line#+} " ;;
    -*) id=${line#-}; next=" "; for g in $groups; do [ "$g" = "$id" ] || next="$next$g "; done; groups=$next ;;
  esac
done
for g in $groups; do kill -KILL -- "-$g" 2>/dev/null; done
"#;

    static HOOK: OnceLock<Mutex<Option<ChildStdin>>> = OnceLock::new();

    fn hook() -> &'static Mutex<Option<ChildStdin>> {
        HOOK.get_or_init(|| {
            // Its own process group, so a terminal's Ctrl-C reaches the app, not the reaper.
            let stdin = Command::new("/bin/sh")
                .args(["-c", REAPER])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn_locked()
                .ok()
                .and_then(|mut child| child.stdin.take());
            Mutex::new(stdin)
        })
    }

    fn send(line: &str) {
        let mut guard = hook().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(stdin) = guard.as_mut()
            && stdin.write_all(line.as_bytes()).and_then(|()| stdin.flush()).is_err()
        {
            // The reaper is gone; nothing more can be registered.
            *guard = None;
        }
    }

    /// `liveGroups.add(group)`.
    pub fn add(pgid: u32) {
        send(&format!("+{pgid}\n"));
    }

    /// `liveGroups.delete(group)`.
    pub fn delete(pgid: u32) {
        send(&format!("-{pgid}\n"));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpProcessExit {
    pub code: Option<i32>,
    pub signal: Option<String>,
    pub stderr_tail: String,
}

pub type LineCallback = Arc<dyn Fn(&str) + Send + Sync>;

pub struct AcpProcessOptions {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    /// Sees each ANSI-stripped, redacted, multiline-framed stderr record.
    pub on_stderr_line: Option<LineCallback>,
    /// Raw stderr lines, only for interactive sign-in (reading an OAuth URL).
    pub on_raw_stderr_line: Option<LineCallback>,
    pub on_stdout_noise: Option<LineCallback>,
    pub on_spawn: Option<Arc<dyn Fn(u32) + Send + Sync>>,
    pub on_exit: Option<Arc<dyn Fn(Option<u32>) + Send + Sync>>,
}

#[derive(Debug, Clone)]
pub enum LineEvent {
    Line(String),
    Error(AcpHarnessError),
}

type SignalFn = Arc<dyn Fn(&str) + Send + Sync>;

/// One agent's stderr. Only redacted records are kept; raw text reaches the sign-in observer alone.
struct AgentStderr {
    framer: Mutex<StderrDiagnosticFramer>,
    tail: Arc<Mutex<StderrTail>>,
}

impl AgentStderr {
    fn new(on_line: Option<LineCallback>) -> Arc<Self> {
        let tail = Arc::new(Mutex::new(StderrTail::new(STDERR_TAIL_BYTES * 2)));
        let records = Arc::clone(&tail);
        let framer = Mutex::new(StderrDiagnosticFramer::new(move |record| {
            records.lock().unwrap_or_else(|e| e.into_inner()).push(&record);
            if let Some(cb) = &on_line {
                cb(&record);
            }
        }));
        Arc::new(Self { framer, tail })
    }

    fn push(&self, chunk: &[u8]) {
        self.framer.lock().unwrap_or_else(|e| e.into_inner()).push_bytes(chunk);
    }

    fn flush(&self) {
        self.framer.lock().unwrap_or_else(|e| e.into_inner()).flush();
    }

    /// Redacted again on reading: a secret may have been registered after its record.
    fn tail(&self, note: Option<&str>) -> String {
        let mut tail = self.tail.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(note) = note {
            tail.push(note);
        }
        tail_bytes(&redact_secrets(tail.last(usize::MAX)), STDERR_TAIL_BYTES)
    }
}

/// Splits raw stderr into lines for the sign-in observer.
struct RawLines {
    decoder: Utf8Decoder,
    partial: String,
    on_line: LineCallback,
}

impl RawLines {
    fn push(&mut self, chunk: &[u8]) {
        self.partial.push_str(&self.decoder.decode(chunk));
        while let Some(end) = self.partial.find('\n') {
            let line: String = self.partial.drain(..=end).collect();
            (self.on_line)(line.trim_end_matches(['\r', '\n']));
        }
        if self.partial.len() > MAX_RAW_STDERR_LINE_BYTES {
            let keep = self.partial.ceil_char_boundary(self.partial.len() - MAX_RAW_STDERR_LINE_BYTES);
            self.partial.drain(..keep);
        }
    }

    fn flush(&mut self) {
        self.partial.push_str(&self.decoder.finish());
        if !self.partial.is_empty() {
            (self.on_line)(&std::mem::take(&mut self.partial));
        }
    }
}

pub struct AcpProcess {
    pub generation: u64,
    pid: Option<u32>,
    kill_group_on_drop: bool,
    alive: Arc<AtomicBool>,
    stderr: Arc<AgentStderr>,
    noise_lines: Arc<AtomicUsize>,
    stdin_tx: mpsc::UnboundedSender<Vec<u8>>,
    stdout_rx: Mutex<Option<mpsc::UnboundedReceiver<LineEvent>>>,
    exit_rx: watch::Receiver<Option<AcpProcessExit>>,
    signal_fn: SignalFn,
    closing: Arc<tokio::sync::Mutex<Option<()>>>,
}

impl Drop for AcpProcess {
    fn drop(&mut self) {
        if self.kill_group_on_drop && self.alive.swap(false, Ordering::SeqCst) {
            (self.signal_fn)("SIGKILL");
        }
    }
}

impl AcpProcess {
    pub fn spawn(options: AcpProcessOptions) -> Result<Arc<Self>, AcpHarnessError> {
        let mut cmd = Command::new(&options.command);
        cmd.args(&options.args)
            .current_dir(&options.cwd)
            .env_clear()
            .envs(&options.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = aiden_core::spawn_lock::with_spawn_lock(|| cmd.spawn())
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Spawn, format!("spawn failed: {e}")))?;

        let pid = child.id();
        #[cfg(unix)]
        if let Some(group) = pid {
            exit_hook::add(group);
        }
        if let (Some(p), Some(cb)) = (pid, &options.on_spawn) {
            cb(p);
        }

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AcpHarnessError::new(AcpHarnessErrorCode::Spawn, "missing child stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AcpHarnessError::new(AcpHarnessErrorCode::Spawn, "missing child stdout"))?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| AcpHarnessError::new(AcpHarnessErrorCode::Spawn, "missing child stderr"))?;

        let signal_fn: SignalFn = Arc::new(move |sig: &str| {
            #[cfg(unix)]
            if let Some(p) = pid {
                send_unix_signal(p, sig);
            }
            #[cfg(not(unix))]
            drop((pid, sig));
        });

        let (exit_tx, exit_rx) = watch::channel(None);
        let alive = Arc::new(AtomicBool::new(true));
        let stderr = AgentStderr::new(options.on_stderr_line.clone());
        let noise_lines = Arc::new(AtomicUsize::new(0));
        let (stdin_tx, stdout_rx, stderr_reader) = Self::start_io_tasks(
            stdin,
            stdout,
            stderr_pipe,
            Arc::clone(&stderr),
            Arc::clone(&noise_lines),
            options.on_raw_stderr_line.clone(),
            options.on_stdout_noise.clone(),
            Arc::clone(&signal_fn),
        );

        let alive_wait = Arc::clone(&alive);
        let stderr_wait = Arc::clone(&stderr);
        let on_exit = options.on_exit.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            alive_wait.store(false, Ordering::SeqCst);
            #[cfg(unix)]
            if let Some(p) = pid {
                // The leader is gone, but helpers it started may live on in its group.
                send_unix_signal(p, "SIGKILL");
                exit_hook::delete(p);
            }
            if let Some(cb) = on_exit {
                cb(pid);
            }
            drop(tokio::time::timeout(Duration::from_millis(STDERR_DRAIN_MS), stderr_reader).await);
            stderr_wait.flush();
            let exit = match status {
                Ok(st) => {
                    #[cfg(unix)]
                    let sig = {
                        use std::os::unix::process::ExitStatusExt;
                        st.signal().map(signal_name)
                    };
                    #[cfg(not(unix))]
                    let sig = None;
                    AcpProcessExit { code: st.code(), signal: sig, stderr_tail: stderr_wait.tail(None) }
                }
                Err(err) => AcpProcessExit {
                    code: None,
                    signal: None,
                    stderr_tail: stderr_wait.tail(Some(&format!("spawn failed: {err}"))),
                },
            };
            drop(exit_tx.send(Some(exit)));
        });

        Ok(Arc::new(Self {
            generation: NEXT_GENERATION.fetch_add(1, Ordering::SeqCst),
            pid,
            kill_group_on_drop: true,
            alive,
            stderr,
            noise_lines,
            stdin_tx,
            stdout_rx: Mutex::new(Some(stdout_rx)),
            exit_rx,
            signal_fn,
            closing: Arc::new(tokio::sync::Mutex::new(None)),
        }))
    }

    /// Construct a process backed by in-memory async pipes (for deterministic tests).
    pub fn from_streams<W, R, E>(
        stdin: W,
        stdout: R,
        stderr_pipe: E,
        on_stderr_line: Option<LineCallback>,
        on_stdout_noise: Option<LineCallback>,
        signal_fn: SignalFn,
        exit_rx: watch::Receiver<Option<AcpProcessExit>>,
    ) -> Arc<Self>
    where
        W: AsyncWrite + Unpin + Send + 'static,
        R: AsyncRead + Unpin + Send + 'static,
        E: AsyncRead + Unpin + Send + 'static,
    {
        let alive = Arc::new(AtomicBool::new(true));
        let stderr = AgentStderr::new(on_stderr_line);
        let noise_lines = Arc::new(AtomicUsize::new(0));
        let (stdin_tx, stdout_rx, _) = Self::start_io_tasks(
            stdin,
            stdout,
            stderr_pipe,
            Arc::clone(&stderr),
            Arc::clone(&noise_lines),
            None,
            on_stdout_noise,
            Arc::clone(&signal_fn),
        );
        let mut watch_clone = exit_rx.clone();
        let alive_clone = Arc::clone(&alive);
        tokio::spawn(async move {
            drop(watch_clone.wait_for(Option::is_some).await);
            alive_clone.store(false, Ordering::SeqCst);
        });
        Arc::new(Self {
            generation: NEXT_GENERATION.fetch_add(1, Ordering::SeqCst),
            pid: None,
            kill_group_on_drop: false,
            alive,
            stderr,
            noise_lines,
            stdin_tx,
            stdout_rx: Mutex::new(Some(stdout_rx)),
            exit_rx,
            signal_fn,
            closing: Arc::new(tokio::sync::Mutex::new(None)),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn start_io_tasks<W, R, E>(
        mut stdin: W,
        mut stdout: R,
        mut stderr_pipe: E,
        stderr: Arc<AgentStderr>,
        noise_lines: Arc<AtomicUsize>,
        on_raw_stderr_line: Option<LineCallback>,
        on_stdout_noise: Option<LineCallback>,
        signal_fn: SignalFn,
    ) -> (mpsc::UnboundedSender<Vec<u8>>, mpsc::UnboundedReceiver<LineEvent>, JoinHandle<()>)
    where
        W: AsyncWrite + Unpin + Send + 'static,
        R: AsyncRead + Unpin + Send + 'static,
        E: AsyncRead + Unpin + Send + 'static,
    {
        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(bytes) = stdin_rx.recv().await {
                if stdin.write_all(&bytes).await.is_err() {
                    break;
                }
                drop(stdin.flush().await);
            }
        });

        let (stdout_tx, stdout_rx) = mpsc::unbounded_channel::<LineEvent>();
        tokio::spawn(async move {
            let mut pending: Vec<u8> = Vec::new();
            let mut buf = vec![0u8; 64 * 1024];
            let mut closed = false;
            loop {
                let n = match stdout.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                if closed {
                    continue;
                }
                let chunk = &buf[..n];
                let mut start = 0usize;
                while let Some(rel) = chunk[start..].iter().position(|&b| b == b'\n') {
                    let end = start + rel;
                    let line_bytes = if pending.is_empty() {
                        chunk[start..end].to_vec()
                    } else {
                        pending.extend_from_slice(&chunk[start..end]);
                        std::mem::take(&mut pending)
                    };
                    if !emit_stdout_line(&line_bytes, &stdout_tx, &noise_lines, &on_stdout_noise) {
                        closed = true;
                        break;
                    }
                    start = end + 1;
                }
                if closed {
                    continue;
                }
                if start < chunk.len() {
                    pending.extend_from_slice(&chunk[start..]);
                }
                if pending.len() > MAX_LINE_BYTES {
                    pending.clear();
                    closed = true;
                    stdout_tx
                        .send(LineEvent::Error(AcpHarnessError::new(
                            AcpHarnessErrorCode::Protocol,
                            "The agent sent an oversized protocol line.",
                        )))
                        .ok();
                    signal_fn("SIGTERM");
                }
            }
            if !closed && !pending.is_empty() {
                let _ = emit_stdout_line(&pending, &stdout_tx, &noise_lines, &on_stdout_noise);
            }
        });

        let stderr_reader = tokio::spawn(async move {
            let mut raw = on_raw_stderr_line.map(|on_line| RawLines {
                decoder: Utf8Decoder::default(),
                partial: String::new(),
                on_line,
            });
            let mut buf = vec![0u8; 8192];
            while let Ok(n) = stderr_pipe.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                stderr.push(&buf[..n]);
                if let Some(raw) = &mut raw {
                    raw.push(&buf[..n]);
                }
            }
            stderr.flush();
            if let Some(raw) = &mut raw {
                raw.flush();
            }
        });

        (stdin_tx, stdout_rx, stderr_reader)
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn stderr_tail(&self) -> String {
        self.stderr.tail(None)
    }

    pub fn ignored_stdout_lines(&self) -> usize {
        self.noise_lines.load(Ordering::SeqCst)
    }

    pub fn write_line(&self, json_line: &str) -> Result<(), AcpHarnessError> {
        let mut bytes = Vec::with_capacity(json_line.len() + 1);
        bytes.extend_from_slice(json_line.as_bytes());
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        self.stdin_tx
            .send(bytes)
            .map_err(|_| AcpHarnessError::new(AcpHarnessErrorCode::ProcessExit, "The agent stdin closed."))
    }

    pub fn take_stdout(&self) -> Option<mpsc::UnboundedReceiver<LineEvent>> {
        self.stdout_rx.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    pub async fn exited(&self) -> AcpProcessExit {
        let mut rx = self.exit_rx.clone();
        if let Some(exit) = rx.borrow().clone() {
            self.alive.store(false, Ordering::SeqCst);
            return exit;
        }
        drop(rx.wait_for(Option::is_some).await);
        self.alive.store(false, Ordering::SeqCst);
        rx.borrow().clone().unwrap_or(AcpProcessExit { code: None, signal: None, stderr_tail: String::new() })
    }

    pub async fn close(&self) {
        let mut guard = self.closing.lock().await;
        if guard.is_some() {
            return;
        }
        *guard = Some(());
        if !self.alive() {
            return;
        }
        (self.signal_fn)("SIGTERM");
        if tokio::time::timeout(Duration::from_millis(TERM_GRACE_MS), self.exited()).await.is_ok() {
            self.alive.store(false, Ordering::SeqCst);
            return;
        }
        (self.signal_fn)("SIGKILL");
        drop(tokio::time::timeout(Duration::from_millis(KILL_GRACE_MS), self.exited()).await);
        self.alive.store(false, Ordering::SeqCst);
    }
}

fn emit_stdout_line(
    line_bytes: &[u8],
    stdout_tx: &mpsc::UnboundedSender<LineEvent>,
    noise_lines: &AtomicUsize,
    on_stdout_noise: &Option<LineCallback>,
) -> bool {
    let text = String::from_utf8_lossy(line_bytes);
    let text = text.strip_suffix('\r').unwrap_or(&text);
    if text.trim().is_empty() {
        return true;
    }
    if text.trim_start().starts_with('{') {
        return stdout_tx.send(LineEvent::Line(text.to_owned())).is_ok();
    }
    noise_lines.fetch_add(1, Ordering::SeqCst);
    if let Some(cb) = on_stdout_noise {
        cb(text);
    }
    true
}

fn tail_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let start = s.ceil_char_boundary(s.len() - max_bytes);
    s[start..].to_owned()
}

#[cfg(unix)]
fn send_unix_signal(pid: u32, sig: &str) {
    use rustix::process::{Pid, Signal, kill_process, kill_process_group};
    let signal = match sig {
        "SIGTERM" => Signal::TERM,
        "SIGKILL" => Signal::KILL,
        _ => Signal::TERM,
    };
    if let Some(p) = Pid::from_raw(pid as i32)
        && kill_process_group(p, signal).is_err()
    {
        kill_process(p, signal).ok();
    }
}

#[cfg(unix)]
fn signal_name(sig: i32) -> String {
    match sig {
        1 => "SIGHUP".to_owned(),
        2 => "SIGINT".to_owned(),
        9 => "SIGKILL".to_owned(),
        15 => "SIGTERM".to_owned(),
        other => format!("SIG{other}"),
    }
}
