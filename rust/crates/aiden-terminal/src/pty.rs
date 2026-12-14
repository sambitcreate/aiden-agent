//! Local interactive PTY sessions (`main/services/terminal.ts`).
//!
//! Spawns real interactive shells on a PTY via `script(1)` (no unsafe code), tracks whether the
//! user has typed into the shell, persists output to `<userData>/terminal-history/<sha256>.log`,
//! detects foreground programs via `ps`, and terminates the process tree on drop.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock, Platform};

use crate::history::{
    HistoryLog, MAX_HISTORY_CHARS, MAX_HISTORY_LINES, incomplete_utf8_tail, read_history,
    sanitize_terminal_history_chunk,
};
use crate::vt::VtScreen;

/// Maximum length of a reported foreground command name (`MAX_COMMAND_NAME_CHARS`).
const MAX_COMMAND_NAME_CHARS: usize = 64;
/// How often the tab's foreground program is read (`FOREGROUND_POLL_MS`).
pub const FOREGROUND_POLL_MS: u64 = 1_000;

/// Lifecycle phase of a local PTY session (`integrations.md` §3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalPhase {
    Live { pid: u32 },
    Exited,
}

/// Output/exit events produced by a PTY reader thread.
#[derive(Clone, Debug)]
pub enum PtyEvent {
    Output(Vec<u8>),
    Exited,
}

/// What a local PTY session starts with (`integrations.md` §3.3 `PtySpec`).
#[derive(Clone, Debug)]
pub struct PtySpec<'a> {
    pub id: usize,
    pub workspace_id: String,
    /// The workspace folder the shell starts in.
    pub cwd: &'a Path,
    pub platform: Platform,
    /// `$SHELL` as the app sees it.
    pub shell_env: Option<&'a str>,
    /// The shell's whole environment (`agentCommandEnvironment()`); `None` inherits the app's.
    pub env: Option<&'a [(String, String)]>,
    pub cols: u16,
    pub rows: u16,
    pub history_path: PathBuf,
}

/// Shared state between the PTY reader/monitor threads and the UI thread.
struct SharedSession {
    screen: VtScreen,
    exited: bool,
    /// Monotonic counter incremented on every visible change.
    revision: u64,
    /// The tab's foreground program, confirmed across two polls.
    foreground: Option<String>,
    /// The last poll's reading, waiting for its confirmation.
    foreground_candidate: Option<String>,
    /// The PTY's terminal device (`/dev/ttys003`, `/dev/pts/3`), once found.
    tty: Option<String>,
    /// The last [`OUTPUT_TAIL_CHARS`] characters of decoded output, for the browser's
    /// printed-server discovery (`observeTerminalOutput`).
    output_tail: String,
    /// Characters ever appended to `output_tail`.
    output_total: u64,
}

/// How much decoded PTY output a session keeps for observers (`tail.slice(-8_192)`).
pub const OUTPUT_TAIL_CHARS: usize = 8_192;

/// One running local PTY session with its own `VtScreen`.
pub struct LocalPty {
    pub id: usize,
    pub workspace_id: String,
    pub resolved_shell: String,
    pub preferred_shell_skipped: bool,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Option<Child>,
    root_pid: Option<u32>,
    typed: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    /// Dropped with the session: ends the foreground monitor's wait at once.
    stop_tx: Option<Sender<()>>,
    shared: Arc<Mutex<SharedSession>>,
    /// What starting the shell needs, until it starts.
    pending: Option<PendingStart>,
}

struct PendingStart {
    cwd: PathBuf,
    env: Option<Vec<(String, String)>>,
    original_shell: Option<String>,
    history_path: PathBuf,
    clock: Arc<dyn Clock>,
    on_wake: Arc<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for LocalPty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalPty")
            .field("id", &self.id)
            .field("workspace_id", &self.workspace_id)
            .field("resolved_shell", &self.resolved_shell)
            .field("root_pid", &self.root_pid)
            .field("typed", &self.has_typed())
            .field("foreground_command", &self.foreground_command())
            .finish()
    }
}

impl Drop for LocalPty {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.stop_tx.take();
        if let Ok(mut stdin) = self.stdin.lock() {
            stdin.take();
        }
        if let Some(pid) = self.root_pid {
            kill_process_tree(pid);
        }
        if let Some(mut child) = self.child.take() {
            drop(child.kill());
            drop(child.wait());
        }
    }
}

fn lock(shared: &Mutex<SharedSession>) -> std::sync::MutexGuard<'_, SharedSession> {
    shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl LocalPty {
    /// Spawns a real interactive PTY shell in `spec.cwd` at `spec.cols` x `spec.rows`,
    /// persisting output to `spec.history_path`. `on_wake` is called whenever output arrives, the
    /// foreground program changes, or the shell exits. Only an explicit user action should call
    /// this.
    pub fn spawn(spec: PtySpec<'_>, clock: Arc<dyn Clock>, on_wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let mut pty = Self::spawn_deferred(spec, clock, on_wake);
        pty.ensure_started();
        pty
    }

    /// A session whose shell starts at its first [`Self::resize`] (the pane's first layout), so
    /// the shell starts at the size it is shown at, as the TS drawer fits the terminal before
    /// `terminal:create`. Input or [`Self::ensure_started`] starts it at the current size.
    pub fn spawn_deferred(spec: PtySpec<'_>, clock: Arc<dyn Clock>, on_wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let PtySpec { id, workspace_id, cwd, platform, shell_env, env, cols, rows, history_path } = spec;
        let (resolved_shell, preferred_shell_skipped) = resolve_shell(platform, shell_env);
        let mut screen = VtScreen::new(cols, rows);
        let restored = read_history(&history_path, MAX_HISTORY_LINES, MAX_HISTORY_CHARS);
        let initial_revision = if restored.is_empty() {
            0
        } else {
            screen.write_bytes(restored.as_bytes(), clock.now_ms());
            // Replayed history must never trigger replies back to a shell.
            drop(screen.take_responses());
            1
        };
        let shared = Arc::new(Mutex::new(SharedSession {
            screen,
            exited: false,
            revision: initial_revision,
            foreground: None,
            foreground_candidate: None,
            output_tail: String::new(),
            output_total: 0,
            tty: None,
        }));
        // `script(1)` runs `/bin/sh` itself on non-macOS, so it must not pick up a user `$SHELL`
        // with another syntax; the shell gets the original value back before it starts.
        let original_shell = env
            .and_then(|pairs| pairs.iter().find(|(k, _)| k == "SHELL").map(|(_, v)| v.clone()))
            .or_else(|| shell_env.map(str::to_owned));
        Self {
            id,
            workspace_id,
            resolved_shell,
            preferred_shell_skipped,
            stdin: Arc::new(Mutex::new(None)),
            child: None,
            root_pid: None,
            typed: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            stop_tx: None,
            shared,
            pending: Some(PendingStart {
                cwd: cwd.to_path_buf(),
                env: env.map(<[(String, String)]>::to_vec),
                original_shell,
                history_path,
                clock,
                on_wake,
            }),
        }
    }

    /// Whether the shell process has been started (or failed to start).
    pub fn is_started(&self) -> bool {
        self.pending.is_none()
    }

    /// Starts the shell at the screen's current size if it has not started yet.
    pub fn ensure_started(&mut self) {
        let Some(PendingStart { cwd, env, original_shell, history_path, clock, on_wake }) = self.pending.take() else {
            return;
        };
        let (cols, rows) = self.with_screen(|vt| (vt.cols(), vt.rows()));
        let (stop_tx, stop_rx) = channel::<()>();
        self.stop_tx = Some(stop_tx);
        let mut cmd = build_pty_command(&self.resolved_shell, original_shell.as_deref(), cols, rows);
        if let Some(pairs) = &env {
            cmd.env_clear();
            cmd.envs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        }
        cmd.current_dir(&cwd)
            .env("TERM", "xterm-256color")
            .env("SHELL", "/bin/sh")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        match aiden_core::spawn_lock::spawn(&mut cmd) {
            Ok(mut child) => {
                let pid = child.id();
                *self.stdin.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = child.stdin.take();
                let reader = Reader {
                    shared: Arc::clone(&self.shared),
                    stdin: Arc::clone(&self.stdin),
                    clock: Arc::clone(&clock),
                    on_wake: Arc::clone(&on_wake),
                    sync_timer: Arc::new(AtomicBool::new(false)),
                };
                let log = Arc::new(Mutex::new(HistoryLog::open(history_path)));
                if let Some(stdout) = child.stdout.take() {
                    reader.spawn(stdout, Some(Arc::clone(&log)), true);
                }
                if let Some(stderr) = child.stderr.take() {
                    reader.spawn(stderr, Some(log), false);
                }
                spawn_foreground_monitor(
                    pid,
                    self.resolved_shell.clone(),
                    Arc::clone(&self.shared),
                    stop_rx,
                    Arc::clone(&on_wake),
                );
                self.child = Some(child);
                self.root_pid = Some(pid);
            }
            Err(err) => {
                let mut guard = lock(&self.shared);
                let msg = format!("Failed to start terminal: {err}\r\n");
                guard.screen.write_bytes(msg.as_bytes(), clock.now_ms());
                guard.exited = true;
                guard.revision += 1;
                drop(guard);
                on_wake();
            }
        }
    }

    /// Writes user input bytes to the PTY and marks the session as having received user input.
    pub fn write_input(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.ensure_started();
        self.typed.store(true, Ordering::SeqCst);
        write_to(&self.stdin, bytes);
    }

    /// Pastes `text` as the shell receives a paste: wrapped in bracketed-paste markers when the
    /// program asked for them, with line breaks as carriage returns.
    pub fn paste(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let bracketed = self.with_screen(VtScreen::is_bracketed_paste);
        let body = text.replace("\r\n", "\r").replace('\n', "\r");
        // A paste must not end bracketed paste early.
        let body = body.replace("\x1b[201~", "");
        let bytes = if bracketed { format!("\x1b[200~{body}\x1b[201~") } else { body };
        self.write_input(bytes.as_bytes());
    }

    pub fn has_typed(&self) -> bool {
        self.typed.load(Ordering::SeqCst)
    }

    pub fn phase(&self) -> TerminalPhase {
        if lock(&self.shared).exited {
            TerminalPhase::Exited
        } else {
            TerminalPhase::Live { pid: self.root_pid.unwrap_or(0) }
        }
    }

    /// Output decoded since `seen` (a previous call's running count), at most the kept tail, and
    /// the new running count. `None` when nothing new arrived.
    pub fn output_since(&self, seen: u64) -> Option<(String, u64)> {
        let guard = lock(&self.shared);
        if guard.output_total == seen {
            return None;
        }
        let fresh = usize::try_from(guard.output_total.saturating_sub(seen)).unwrap_or(usize::MAX);
        let kept = guard.output_tail.chars().count();
        let text: String = guard.output_tail.chars().skip(kept.saturating_sub(fresh)).collect();
        Some((text, guard.output_total))
    }

    pub fn revision(&self) -> u64 {
        lock(&self.shared).revision
    }

    /// Runs a closure with read access to the [`VtScreen`].
    pub fn with_screen<R>(&self, f: impl FnOnce(&VtScreen) -> R) -> R {
        f(&lock(&self.shared).screen)
    }

    /// Runs a closure with mutable access to the [`VtScreen`].
    pub fn with_screen_mut<R>(&self, f: impl FnOnce(&mut VtScreen) -> R) -> R {
        let mut guard = lock(&self.shared);
        let out = f(&mut guard.screen);
        guard.revision += 1;
        out
    }

    /// Fits the screen and the PTY to `cols` x `rows` (clamped like `terminal.ts`). The PTY's
    /// new size reaches the program as `SIGWINCH`. Returns whether the size changed.
    pub fn resize(&mut self, cols: u16, rows: u16) -> bool {
        let (changed, cols, rows) = {
            let mut guard = lock(&self.shared);
            let before = (guard.screen.cols(), guard.screen.rows());
            guard.screen.resize(cols, rows);
            let after = (guard.screen.cols(), guard.screen.rows());
            if before != after {
                guard.revision += 1;
            }
            (before != after, after.0, after.1)
        };
        if !self.is_started() {
            // The first layout: the shell starts at the size it is shown at.
            self.ensure_started();
            return changed;
        }
        if changed
            && let Some(root_pid) = self.root_pid
            && !self.stop.load(Ordering::SeqCst)
        {
            let shared = Arc::clone(&self.shared);
            drop(
                std::thread::Builder::new()
                    .name("aiden-terminal-resize".to_owned())
                    .spawn(move || set_pty_size(root_pid, &shared, cols, rows)),
            );
        }
        changed
    }

    /// The earliest time the screen needs a [`Self::tick_sync`] (an open synchronized redraw's
    /// timeout), if any.
    pub fn sync_deadline_ms(&self) -> Option<i64> {
        lock(&self.shared).screen.sync_deadline_ms()
    }

    /// Ticks DEC 2026 synchronized output timeout at `now_ms`. Returns true if flushed.
    pub fn tick_sync(&self, now_ms: i64) -> bool {
        let mut guard = lock(&self.shared);
        if guard.screen.tick(now_ms) {
            guard.revision += 1;
            true
        } else {
            false
        }
    }

    /// The tab's foreground program, confirmed across two polls (`terminal:activity`).
    pub fn foreground_command(&self) -> Option<String> {
        lock(&self.shared).foreground.clone()
    }

    /// A fresh reading for confirming a close (`terminalApi.foregroundCommand`): the program a
    /// close would stop, or `None` when nothing would be lost. Never reports the shell's own
    /// startup work while nobody has typed.
    pub fn check_foreground_command_now(&mut self) -> Option<String> {
        let root_pid = self.root_pid?;
        if !self.has_typed() || self.phase() == TerminalPhase::Exited {
            return None;
        }
        query_foreground_command(root_pid, &self.resolved_shell, true)
    }

    /// [`Self::check_foreground_command_now`] under its older name.
    pub fn poll_foreground_command(&mut self) -> Option<String> {
        self.check_foreground_command_now()
    }
}

/// Appends decoded output to the session's bounded tail.
fn append_output_tail(session: &mut SharedSession, text: &str) {
    if text.is_empty() {
        return;
    }
    session.output_tail.push_str(text);
    session.output_total += text.chars().count() as u64;
    let kept = session.output_tail.chars().count();
    if kept > OUTPUT_TAIL_CHARS {
        let cut = session.output_tail.char_indices().nth(kept - OUTPUT_TAIL_CHARS).map_or(0, |(i, _)| i);
        session.output_tail.drain(..cut);
    }
}

fn write_to(stdin: &Mutex<Option<ChildStdin>>, bytes: &[u8]) {
    if let Some(stdin) = stdin.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut() {
        drop(stdin.write_all(bytes));
        drop(stdin.flush());
    }
}

/// `defaultShellCandidates` (`terminal.ts`): `$SHELL` when absolute, then the platform's list,
/// de-duplicated; the first executable one runs.
pub fn default_shell_candidates(platform: Platform, shell_env: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(shell) = shell_env.filter(|sh| Path::new(sh).is_absolute()) {
        out.push(shell.to_owned());
    }
    let list: [&str; 3] = if platform == Platform::MacOs {
        ["/bin/zsh", "/bin/bash", "/bin/sh"]
    } else {
        ["/bin/bash", "/bin/sh", "/bin/zsh"]
    };
    for candidate in list {
        if !out.iter().any(|c| c == candidate) {
            out.push(candidate.to_owned());
        }
    }
    out
}

/// Resolves the first executable shell candidate and whether `$SHELL` was skipped.
pub fn resolve_shell(platform: Platform, shell_env: Option<&str>) -> (String, bool) {
    let candidates = default_shell_candidates(platform, shell_env);
    let preferred = shell_env.filter(|sh| Path::new(sh).is_absolute());
    for candidate in &candidates {
        if is_executable(candidate) {
            let skipped = preferred.is_some_and(|p| p != candidate);
            return (candidate.clone(), skipped);
        }
    }
    ("/bin/sh".to_owned(), preferred.is_some_and(|p| p != "/bin/sh"))
}

fn is_executable(path: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        fs::metadata(path).is_ok_and(|m| m.is_file())
    }
}

/// Quotes `value` for a POSIX shell command line.
fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// The `/bin/sh` script that sizes the PTY, restores `$SHELL`, and becomes the interactive shell.
fn shell_bootstrap(shell: &str, original_shell: Option<&str>, cols: u16, rows: u16) -> String {
    let restore = match original_shell {
        Some(value) => format!("SHELL={}; export SHELL; ", sh_quote(value)),
        None => "unset SHELL; ".to_owned(),
    };
    format!("stty cols {cols} rows {rows} 2>/dev/null; {restore}exec {} -i", sh_quote(shell))
}

/// Builds an interactive shell on a real PTY without unsafe code: `script(1)` allocates the
/// PTY and runs a `/bin/sh` bootstrap that sizes it and `exec`s the shell, so the shell is
/// `script`'s direct child. BSD `script` (macOS) takes the command as arguments after the
/// output file; util-linux `script` (Linux) takes it as one string with `-c` and runs it with
/// `$SHELL -c`, which the caller pins to `/bin/sh`.
fn build_pty_command(shell: &str, original_shell: Option<&str>, cols: u16, rows: u16) -> Command {
    let bootstrap = shell_bootstrap(shell, original_shell, cols, rows);
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("/usr/bin/script");
        cmd.args(["-q", "/dev/null", "/bin/sh", "-c", &bootstrap]);
        cmd
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut cmd = Command::new("script");
        cmd.args(["-q", "-f", "-c", &bootstrap, "/dev/null"]);
        cmd
    }
}

struct Reader {
    shared: Arc<Mutex<SharedSession>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    clock: Arc<dyn Clock>,
    on_wake: Arc<dyn Fn() + Send + Sync>,
    /// Whether a synchronized-redraw timeout wake is pending.
    sync_timer: Arc<AtomicBool>,
}

/// Wakes the app when the open synchronized redraw times out, following the deadline as
/// back-to-back groups move it, so an unfinished redraw appears without other input.
fn arm_sync_timer(
    shared: &Arc<Mutex<SharedSession>>,
    armed: &Arc<AtomicBool>,
    clock: &Arc<dyn Clock>,
    on_wake: &Arc<dyn Fn() + Send + Sync>,
) {
    if armed.swap(true, Ordering::SeqCst) {
        return;
    }
    let (shared, armed, clock, on_wake) =
        (Arc::clone(shared), Arc::clone(armed), Arc::clone(clock), Arc::clone(on_wake));
    drop(std::thread::Builder::new().name("aiden-terminal-sync".to_owned()).spawn(move || {
        loop {
            let deadline = lock(&shared).screen.sync_deadline_ms();
            let Some(deadline) = deadline else { break };
            let wait = deadline - clock.now_ms();
            if wait <= 0 {
                break;
            }
            // `park_timeout` may return early; the loop reads the deadline again.
            std::thread::park_timeout(Duration::from_millis(u64::try_from(wait).unwrap_or(0) + 1));
        }
        armed.store(false, Ordering::SeqCst);
        on_wake();
    }));
}

impl Reader {
    /// Reads one PTY stream on its own thread. Only the primary (stdout) reader marks the
    /// session exited at EOF.
    fn spawn<R: Read + Send + 'static>(&self, mut reader: R, history: Option<Arc<Mutex<HistoryLog>>>, primary: bool) {
        let shared = Arc::clone(&self.shared);
        let stdin = Arc::clone(&self.stdin);
        let clock = Arc::clone(&self.clock);
        let on_wake = Arc::clone(&self.on_wake);
        let sync_timer = Arc::clone(&self.sync_timer);
        drop(std::thread::Builder::new().name("aiden-terminal-pty".to_owned()).spawn(move || {
            let mut chunk = [0u8; 4096];
            let mut pending_control_seq = String::new();
            // The head of a character split across reads, decoded with the next read.
            let mut utf8_carry: Vec<u8> = Vec::new();
            let mut output_carry: Vec<u8> = Vec::new();
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let bytes = &chunk[..n];
                        if let Some(log) = &history {
                            utf8_carry.extend_from_slice(bytes);
                            let whole = utf8_carry.len() - incomplete_utf8_tail(&utf8_carry);
                            let raw = String::from_utf8_lossy(&utf8_carry[..whole]).into_owned();
                            utf8_carry.drain(..whole);
                            let sanitized = sanitize_terminal_history_chunk(&pending_control_seq, &raw);
                            pending_control_seq = sanitized.pending_control_sequence;
                            if !sanitized.visible_text.is_empty() {
                                log.lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .append(&sanitized.visible_text);
                            }
                        }
                        let now = clock.now_ms();
                        output_carry.extend_from_slice(bytes);
                        let whole = output_carry.len() - incomplete_utf8_tail(&output_carry);
                        let decoded = String::from_utf8_lossy(&output_carry[..whole]).into_owned();
                        output_carry.drain(..whole);
                        let (replies, sync_open) = {
                            let mut guard = lock(&shared);
                            append_output_tail(&mut guard, &decoded);
                            guard.screen.write_bytes(bytes, now);
                            guard.revision += 1;
                            (guard.screen.take_responses(), guard.screen.sync_deadline_ms().is_some())
                        };
                        if sync_open {
                            arm_sync_timer(&shared, &sync_timer, &clock, &on_wake);
                        }
                        // Device attribute and cursor reports go back to the program, as the
                        // TS core's PTY writer sends them.
                        if !replies.is_empty() {
                            write_to(&stdin, &replies);
                        }
                        on_wake();
                    }
                }
            }
            if primary {
                let mut guard = lock(&shared);
                guard.exited = true;
                guard.foreground = None;
                guard.revision += 1;
            }
            on_wake();
        }));
    }
}

/// Polls the tab's foreground program every [`FOREGROUND_POLL_MS`] off the UI thread
/// (`pollForegroundCommands`): a program must hold across two polls before the tab shows it, and
/// going back to the shell reports at once.
fn spawn_foreground_monitor(
    root_pid: u32,
    shell: String,
    shared: Arc<Mutex<SharedSession>>,
    stop: Receiver<()>,
    on_wake: Arc<dyn Fn() + Send + Sync>,
) {
    drop(std::thread::Builder::new().name("aiden-terminal-foreground".to_owned()).spawn(move || {
        loop {
            match stop.recv_timeout(Duration::from_millis(FOREGROUND_POLL_MS)) {
                Err(RecvTimeoutError::Timeout) => {}
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
            }
            if lock(&shared).exited {
                return;
            }
            let reading = query_foreground_command(root_pid, &shell, false);
            let mut guard = lock(&shared);
            let settled = reading.is_none() || reading == guard.foreground_candidate;
            guard.foreground_candidate = reading.clone();
            if settled && reading != guard.foreground {
                guard.foreground = reading;
                guard.revision += 1;
                drop(guard);
                on_wake();
            }
        }
    }));
}

/// Finds the PTY's device from the shell's controlling terminal and sets its size with `stty`
/// (`-f` on macOS, `-F` elsewhere); the kernel then signals the foreground program.
fn set_pty_size(root_pid: u32, shared: &Mutex<SharedSession>, cols: u16, rows: u16) {
    let known = lock(shared).tty.clone();
    let tty = match known {
        Some(tty) => tty,
        None => {
            let Some(tty) = find_pty_device(root_pid) else { return };
            lock(shared).tty = Some(tty.clone());
            tty
        }
    };
    let flag = if cfg!(target_os = "macos") { "-f" } else { "-F" };
    drop(
        Command::new("stty")
            .args([flag, &tty, "cols", &cols.to_string(), "rows", &rows.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
    );
}

/// The terminal device of `root_pid`'s child (the shell `script(1)` started), as a `/dev` path.
fn find_pty_device(root_pid: u32) -> Option<String> {
    let output = Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "ppid=", "-o", "tty="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    parse_pty_device(&text, root_pid)
}

/// Parses `ps -A -o pid= -o ppid= -o tty=` for the device of `root_pid`'s child.
pub fn parse_pty_device(ps_output: &str, root_pid: u32) -> Option<String> {
    ps_output.lines().find_map(|line| {
        let mut it = line.split_whitespace();
        let _pid = it.next()?.parse::<u32>().ok()?;
        let ppid = it.next()?.parse::<u32>().ok()?;
        let tty = it.next()?;
        if ppid != root_pid || tty.starts_with('?') || tty == "-" {
            return None;
        }
        // Only names `ps` prints for terminals: never a path elsewhere.
        if !tty.chars().all(|c| c.is_ascii_alphanumeric() || c == '/') || tty.contains("..") {
            return None;
        }
        Some(format!("/dev/{tty}"))
    })
}

fn command_base_name(value: &str) -> String {
    let trimmed = value.trim();
    let base = Path::new(trimmed).file_name().and_then(|s| s.to_str()).unwrap_or(trimmed);
    base.trim_start_matches('-').to_owned()
}

/// The foreground program's name, or `None` when that program is the shell itself (`foregroundCommandName`).
pub fn foreground_command_name(process_title: &str, shell: &str) -> Option<String> {
    let name = command_base_name(process_title);
    if name.is_empty() || name == command_base_name(shell) {
        return None;
    }
    Some(name.chars().take(MAX_COMMAND_NAME_CHARS).collect())
}

#[derive(Clone, Debug)]
struct PsRow {
    pid: u32,
    ppid: u32,
    pgid: u32,
    tpgid: i64,
    stat: String,
    comm: String,
}

fn parse_ps_rows(output: &str) -> Vec<PsRow> {
    let mut rows = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(pid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Some(ppid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Some(pgid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Some(tpgid) = parts.next().and_then(|s| s.parse::<i64>().ok()) else { continue };
        let Some(stat) = parts.next() else { continue };
        let comm = parts.collect::<Vec<_>>().join(" ");
        if comm.is_empty() {
            continue;
        }
        rows.push(PsRow { pid, ppid, pgid, tpgid, stat: stat.to_owned(), comm });
    }
    rows
}

/// Parses `ps -A -o pid= -o ppid= -o pgid= -o tpgid= -o stat= -o comm=` output to find the
/// foreground program running inside a `script(1)`-hosted shell rooted at `root_pid`.
/// With `include_same_group`, a busy child in the shell's own process group (a `$(...)` or a
/// builtin loop) counts too, as the close check's second reading does; the tab poll reads the
/// terminal's foreground group only.
pub fn parse_foreground_command_from_ps(
    ps_output: &str,
    root_pid: u32,
    shell: &str,
    include_same_group: bool,
) -> Option<String> {
    let rows = parse_ps_rows(ps_output);
    let shell_base = command_base_name(shell);

    // Find the interactive shell child of `script(1)` (or `root_pid` itself if direct).
    let shell_row = rows
        .iter()
        .find(|r| r.ppid == root_pid && !r.stat.starts_with('Z') && command_base_name(&r.comm) == shell_base)
        .or_else(|| rows.iter().find(|r| r.ppid == root_pid && !r.stat.starts_with('Z')))
        .or_else(|| rows.iter().find(|r| r.pid == root_pid && !r.stat.starts_with('Z')))?;

    // 1. If the shell's controlling terminal has a distinct foreground process group (`tpgid`),
    //    report the process leading or belonging to that group.
    if shell_row.tpgid > 0 {
        let fg_pgid = shell_row.tpgid as u32;
        if fg_pgid != shell_row.pgid {
            // The close check counts a script run by the shell's own interpreter (it reads as the
            // shell by name); the tab shows only a program with a name of its own.
            let fallback = include_same_group.then(|| shell_base.clone());
            if let Some(leader) = rows.iter().find(|r| r.pid == fg_pgid && !r.stat.starts_with('Z')) {
                return foreground_command_name(&leader.comm, shell).or(fallback);
            }
            if let Some(member) = rows.iter().find(|r| r.pgid == fg_pgid && !r.stat.starts_with('Z')) {
                return foreground_command_name(&member.comm, shell).or(fallback);
            }
            return fallback;
        }
    }

    // 2. Check for a live child process of the shell in the same process group (e.g. `$(...)` subshell).
    if !include_same_group {
        return None;
    }
    if let Some(child) =
        rows.iter().find(|r| r.ppid == shell_row.pid && r.pgid == shell_row.pgid && !r.stat.starts_with('Z'))
    {
        return foreground_command_name(&child.comm, shell).or(Some(shell_base));
    }

    None
}

fn query_foreground_command(root_pid: u32, shell: &str, include_same_group: bool) -> Option<String> {
    let output = Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "ppid=", "-o", "pgid=", "-o", "tpgid=", "-o", "stat=", "-o", "comm="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_foreground_command_from_ps(&text, root_pid, shell, include_same_group)
}

/// Kills any child processes spawned under `root_pid` (such as `sleep 60` inside `script(1)`).
fn kill_process_tree(root_pid: u32) {
    let Ok(output) = Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "ppid="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return;
    };
    if !output.status.success() {
        return;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let pairs: Vec<(u32, u32)> = text
        .lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            let pid = it.next()?.parse::<u32>().ok()?;
            let ppid = it.next()?.parse::<u32>().ok()?;
            Some((pid, ppid))
        })
        .collect();
    let mut stack = vec![root_pid];
    let mut descendants = Vec::new();
    while let Some(parent) = stack.pop() {
        for &(pid, ppid) in &pairs {
            if ppid == parent && !descendants.contains(&pid) {
                descendants.push(pid);
                stack.push(pid);
            }
        }
    }
    // Only `root_pid`'s own descendants (never its parent or siblings) are killed, leaf first;
    // the caller then kills `root_pid` itself through its `Child` handle.
    for pid in descendants.into_iter().rev() {
        drop(
            Command::new("kill")
                .args(["-9", &pid.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_foreground_sleep_under_script_and_shell() {
        let ps = "\
 100 1 100 -1 S /usr/bin/script
 101 100 101 102 S /bin/zsh
 102 101 102 102 S+ /bin/sleep
";
        assert_eq!(parse_foreground_command_from_ps(ps, 100, "/bin/zsh", true).as_deref(), Some("sleep"));
    }

    #[test]
    fn idle_shell_reports_no_foreground_command() {
        let ps = "\
 100 1 100 -1 S /usr/bin/script
 101 100 101 101 S+ /bin/zsh
";
        assert_eq!(parse_foreground_command_from_ps(ps, 100, "/bin/zsh", true), None);
    }

    #[test]
    fn foreground_command_name_ignores_shell_itself() {
        assert_eq!(foreground_command_name("-zsh", "/bin/zsh"), None);
        assert_eq!(foreground_command_name("/usr/bin/sleep", "/bin/zsh").as_deref(), Some("sleep"));
    }

    #[test]
    fn local_pty_spawns_runs_command_and_persists_history() {
        let dir = tempfile::tempdir().expect("tempdir");
        let history = dir.path().join("history.log");
        let clock: Arc<dyn Clock> = Arc::new(aiden_core::SystemClock::new());
        let signal = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let signal_cb = Arc::clone(&signal);
        let mut pty = LocalPty::spawn(
            PtySpec {
                id: 1,
                workspace_id: "ws-test".to_owned(),
                cwd: dir.path(),
                platform: Platform::current(),
                shell_env: None,
                env: None,
                cols: 80,
                rows: 24,
                history_path: history.clone(),
            },
            Arc::clone(&clock),
            Arc::new(move || {
                if let Ok(mut g) = signal_cb.0.lock() {
                    *g = true;
                    signal_cb.1.notify_all();
                }
            }),
        );
        pty.write_input(b"echo aiden-pty-ok\r");
        let deadline = clock.now_ms() + 5_000;
        while clock.now_ms() < deadline {
            if pty.with_screen(|vt| vt.visible_text().contains("aiden-pty-ok")) {
                break;
            }
            if let Ok(mut g) = signal.0.lock() {
                *g = false;
                drop(signal.1.wait_timeout(g, std::time::Duration::from_millis(50)));
            }
        }
        assert!(pty.with_screen(|vt| vt.visible_text().contains("aiden-pty-ok")));
        assert!(fs::read_to_string(&history).is_ok_and(|s| s.contains("aiden-pty-ok")));
    }

    #[test]
    fn local_pty_handles_sync_redraw_and_foreground_sleep() {
        let dir = tempfile::tempdir().expect("tempdir");
        let history = dir.path().join("history.log");
        let clock: Arc<dyn Clock> = Arc::new(aiden_core::SystemClock::new());
        let signal = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let signal_cb = Arc::clone(&signal);
        let mut pty = LocalPty::spawn(
            PtySpec {
                id: 2,
                workspace_id: "ws-test-2".to_owned(),
                cwd: dir.path(),
                platform: Platform::current(),
                shell_env: None,
                env: None,
                cols: 80,
                rows: 12,
                history_path: history,
            },
            Arc::clone(&clock),
            Arc::new(move || {
                if let Ok(mut g) = signal_cb.0.lock() {
                    *g = true;
                    signal_cb.1.notify_all();
                }
            }),
        );
        // Wait for initial prompt.
        let deadline = clock.now_ms() + 3_000;
        while clock.now_ms() < deadline {
            if pty.with_screen(|vt| vt.visible_text().chars().any(|c| !c.is_whitespace())) {
                break;
            }
            if let Ok(g) = signal.0.lock() {
                drop(signal.1.wait_timeout(g, std::time::Duration::from_millis(50)));
            }
        }
        pty.write_input(br#"M=frame; printf "\033[?2026h$M-begun"; sleep 0.25; printf " $M-finished\033[?2026l\n""#);
        pty.write_input(b"\r");
        let deadline = clock.now_ms() + 5_000;
        let mut saw_frame = false;
        while clock.now_ms() < deadline {
            pty.tick_sync(clock.now_ms());
            if pty.with_screen(|vt| vt.visible_text().contains("frame-begun frame-finished")) {
                saw_frame = true;
                break;
            }
            if let Ok(g) = signal.0.lock() {
                drop(signal.1.wait_timeout(g, std::time::Duration::from_millis(25)));
            }
        }
        assert!(saw_frame, "expected frame-begun frame-finished, got:\n{}", pty.with_screen(|vt| vt.visible_text()));

        pty.write_input(
            br#"M=tick; printf "\033[?2026h"; for i in $(seq 1 40); do sleep 0.05; printf "$M-$i\n\033[?2026l\033[?2026h"; done"#,
        );
        pty.write_input(b"\r");
        let deadline = clock.now_ms() + 5_000;
        let mut saw_tick = false;
        while clock.now_ms() < deadline {
            pty.tick_sync(clock.now_ms());
            if pty.with_screen(|vt| vt.visible_text().contains("tick-3")) {
                saw_tick = true;
                break;
            }
            if let Ok(g) = signal.0.lock() {
                drop(signal.1.wait_timeout(g, std::time::Duration::from_millis(25)));
            }
        }
        assert!(saw_tick, "expected tick-3, got:\n{}", pty.with_screen(|vt| vt.visible_text()));
        pty.write_input(b"\x03");

        pty.write_input(b"sleep 60\r");
        let deadline = clock.now_ms() + 5_000;
        let mut saw_sleep = false;
        while clock.now_ms() < deadline {
            if pty.poll_foreground_command().as_deref() == Some("sleep") {
                saw_sleep = true;
                break;
            }
            if let Ok(g) = signal.0.lock() {
                drop(signal.1.wait_timeout(g, std::time::Duration::from_millis(50)));
            }
        }
        assert!(
            saw_sleep,
            "expected foreground command sleep, got {:?}, screen:\n{}",
            pty.foreground_command(),
            pty.with_screen(|vt| vt.visible_text())
        );
    }
    /// rust-only: `ps` terminal names become `/dev` paths on macOS and Linux; detached rows are skipped.
    #[test]
    fn pty_device_is_read_from_the_shells_controlling_terminal() {
        let mac = " 100 1 ??\n 101 100 ttys012\n";
        assert_eq!(parse_pty_device(mac, 100).as_deref(), Some("/dev/ttys012"));
        let linux = " 100 1 ?\n 101 100 pts/3\n";
        assert_eq!(parse_pty_device(linux, 100).as_deref(), Some("/dev/pts/3"));
        assert_eq!(parse_pty_device(" 101 100 ??\n", 100), None);
        assert_eq!(parse_pty_device(" 101 100 ../etc\n", 100), None);
    }

    /// rust-only: the tab ignores a script run by the shell's interpreter; the close check counts it.
    #[test]
    fn shell_named_foreground_group_counts_only_for_close() {
        let ps = "\
 100 1 100 -1 S /usr/bin/script
 101 100 101 105 S /bin/bash
 105 101 105 105 S+ /bin/bash
";
        assert_eq!(parse_foreground_command_from_ps(ps, 100, "/bin/bash", false), None);
        assert_eq!(parse_foreground_command_from_ps(ps, 100, "/bin/bash", true).as_deref(), Some("bash"));
    }

    /// rust-only: the bootstrap quotes the shell and `$SHELL` and sizes the PTY before the shell starts.
    #[test]
    fn bootstrap_sizes_the_pty_and_restores_shell() {
        assert_eq!(
            shell_bootstrap("/opt/it's/zsh", Some("/bin/fish"), 100, 30),
            "stty cols 100 rows 30 2>/dev/null; SHELL='/bin/fish'; export SHELL; exec '/opt/it'\\''s/zsh' -i"
        );
        assert_eq!(
            shell_bootstrap("/bin/sh", None, 80, 24),
            "stty cols 80 rows 24 2>/dev/null; unset SHELL; exec '/bin/sh' -i"
        );
    }

    /// Waits about `ms` of real time (the PTY's shell runs on it).
    fn pause(ms: i64) {
        let clock = aiden_core::SystemClock::new();
        let until = clock.now_ms() + ms;
        while clock.now_ms() < until {
            std::thread::park_timeout(Duration::from_millis(10));
        }
    }

    fn wait_for(pty: &LocalPty, what: &str, pred: impl Fn(&LocalPty) -> bool) {
        let clock = aiden_core::SystemClock::new();
        let deadline = clock.now_ms() + 8_000;
        while clock.now_ms() < deadline {
            if pred(pty) {
                return;
            }
            pause(20);
        }
        panic!("timed out waiting for {what}; screen:\n{}", pty.with_screen(|vt| vt.visible_text()));
    }

    /// rust-only: the PTY starts at the requested size, follows resizes, uses the given environment,
    /// reports a foreground program after two polls, and closing kills the program it runs.
    #[test]
    fn local_pty_size_env_foreground_and_kill() {
        let dir = tempfile::tempdir().expect("tempdir");
        let clock: Arc<dyn Clock> = Arc::new(aiden_core::SystemClock::new());
        let mut env: Vec<(String, String)> = vec![
            ("PATH".to_owned(), "/usr/bin:/bin:/usr/sbin:/sbin".to_owned()),
            ("HOME".to_owned(), dir.path().display().to_string()),
            ("AIDEN_PTY_ENV".to_owned(), "from-spec".to_owned()),
            ("SHELL".to_owned(), "/bin/sh".to_owned()),
        ];
        env.sort();
        let mut pty = LocalPty::spawn(
            PtySpec {
                id: 3,
                workspace_id: "ws-test-3".to_owned(),
                cwd: dir.path(),
                platform: Platform::current(),
                shell_env: Some("/bin/sh"),
                env: Some(&env),
                cols: 90,
                rows: 20,
                history_path: dir.path().join("history.log"),
            },
            clock,
            Arc::new(|| {}),
        );
        assert_eq!(pty.resolved_shell, "/bin/sh");
        pty.write_input(b"echo size=$(stty size) env=$AIDEN_PTY_ENV shell=$SHELL\r");
        wait_for(&pty, "initial size", |p| {
            p.with_screen(|vt| vt.visible_text().contains("size=20 90 env=from-spec shell=/bin/sh"))
        });

        assert!(pty.resize(100, 30));
        pause(300);
        pty.write_input(b"echo resized=$(stty size)\r");
        wait_for(&pty, "resized", |p| p.with_screen(|vt| vt.visible_text().contains("resized=30 100")));

        pty.write_input(b"sleep 61\r");
        wait_for(&pty, "foreground sleep", |p| p.foreground_command().as_deref() == Some("sleep"));
        assert_eq!(pty.check_foreground_command_now().as_deref(), Some("sleep"));
        let sleep_pids = || {
            let out = Command::new("ps").args(["-A", "-o", "pid=", "-o", "args="]).output().expect("ps");
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|l| l.trim_end().ends_with("sleep 61"))
                .filter_map(|l| l.split_whitespace().next().and_then(|p| p.parse::<u32>().ok()))
                .collect::<Vec<_>>()
        };
        let before = sleep_pids();
        assert!(!before.is_empty(), "sleep 61 should be running");
        drop(pty);
        pause(200);
        let after = sleep_pids();
        assert!(before.iter().all(|pid| !after.contains(pid)), "closing must kill the running program: {after:?}");
    }
    /// rust-only: a deferred session starts its shell at its first layout's size, not before.
    #[test]
    fn deferred_session_starts_at_its_first_layout_size() {
        let dir = tempfile::tempdir().expect("tempdir");
        let clock: Arc<dyn Clock> = Arc::new(aiden_core::SystemClock::new());
        let mut pty = LocalPty::spawn_deferred(
            PtySpec {
                id: 4,
                workspace_id: "ws-test-4".to_owned(),
                cwd: dir.path(),
                platform: Platform::current(),
                shell_env: Some("/bin/sh"),
                env: None,
                cols: 80,
                rows: 24,
                history_path: dir.path().join("history.log"),
            },
            clock,
            Arc::new(|| {}),
        );
        assert!(!pty.is_started());
        assert_eq!(pty.check_foreground_command_now(), None);
        pty.resize(64, 9);
        assert!(pty.is_started());
        pty.write_input(b"echo first=$(stty size)\r");
        wait_for(&pty, "first size", |p| p.with_screen(|vt| vt.visible_text().contains("first=9 64")));
    }
}
