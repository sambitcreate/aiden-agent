//! `main/services/mcp-stdio-transport.ts`: a stdio MCP transport that owns its server's whole
//! process tree. The child runs as its own process-group leader, receives only the safe default
//! environment plus the server's declared `env`, and a close reaps whatever the group left
//! behind — including a wrapper's grandchild that inherited the pipes.
//!
//! Close never waits forever: after twice the grace the pipes are dropped and the group is
//! signalled. A process outside the group (`setsid`) that holds stdout cannot keep `close` open.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use aiden_json::{Object, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::watch;

use crate::rpc::{McpError, McpFuture, Transport, TransportListener};

/// The grace period used between close stages (`DEFAULT_CLOSE_GRACE_MS`).
pub const DEFAULT_CLOSE_GRACE_MS: u64 = 2_000;
const SURVIVOR_POLL: Duration = Duration::from_millis(1_000);
const KILL_CONFIRM: Duration = Duration::from_millis(2_000);
const STOP_POLL: Duration = Duration::from_millis(100);
/// The default cap for one newline-delimited message.
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// `ProcessIncarnationSurvivor`: a PID plus the kernel start identifier proving which process it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessIncarnationSurvivor {
    /// The process id.
    pub pid: i32,
    /// The kernel start id (`proc:<ticks>` on Linux, `lstart:<ps lstart>` on macOS).
    pub start_id: String,
}

/// `McpProcessGroupRecord`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpProcessGroupRecord {
    /// The process-group id (the leader's PID).
    pub pgid: i32,
    /// The verified leader's start id.
    pub leader_start_id: Option<String>,
    /// Proven survivors.
    pub survivors: Vec<ProcessIncarnationSurvivor>,
}

#[derive(Debug, Clone)]
struct TrackedGroup {
    pgid: i32,
    leader_start_id: Option<String>,
    leader_exited: bool,
    pre_exit_members: Vec<ProcessIncarnationSurvivor>,
    survivors: Vec<ProcessIncarnationSurvivor>,
}

fn groups() -> &'static Mutex<BTreeMap<i32, TrackedGroup>> {
    static GROUPS: OnceLock<Mutex<BTreeMap<i32, TrackedGroup>>> = OnceLock::new();
    GROUPS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

type GroupListener = Arc<dyn Fn(&[i32]) + Send + Sync>;
type RecordListener = Arc<dyn Fn(&[McpProcessGroupRecord]) + Send + Sync>;

fn group_listeners() -> &'static Mutex<Vec<GroupListener>> {
    static LISTENERS: OnceLock<Mutex<Vec<GroupListener>>> = OnceLock::new();
    LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn record_listeners() -> &'static Mutex<Vec<RecordListener>> {
    static LISTENERS: OnceLock<Mutex<Vec<RecordListener>>> = OnceLock::new();
    LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn snapshot_records() -> Vec<McpProcessGroupRecord> {
    groups()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .map(|record| McpProcessGroupRecord {
            pgid: record.pgid,
            leader_start_id: record.leader_start_id.clone(),
            survivors: record.survivors.clone(),
        })
        .collect()
}

fn groups_changed() {
    let ids: Vec<i32> = groups().lock().unwrap_or_else(PoisonError::into_inner).keys().copied().collect();
    for listener in group_listeners().lock().unwrap_or_else(PoisonError::into_inner).iter() {
        listener(&ids);
    }
    let records = snapshot_records();
    for listener in record_listeners().lock().unwrap_or_else(PoisonError::into_inner).iter() {
        listener(&records);
    }
}

/// An unsubscribe handle (`t.after(stop)` in the TS tests).
pub struct WatchHandle {
    removal: Option<Box<dyn FnOnce() + Send>>,
}

impl WatchHandle {
    /// Stop watching.
    pub fn stop(mut self) {
        if let Some(removal) = self.removal.take() {
            removal();
        }
    }
}

/// `watchMcpProcessGroups`: the live groups now and on every change.
pub fn watch_mcp_process_groups(listener: impl Fn(&[i32]) + Send + Sync + 'static) -> WatchHandle {
    let listener: GroupListener = Arc::new(listener);
    group_listeners().lock().unwrap_or_else(PoisonError::into_inner).push(listener.clone());
    listener(&groups().lock().unwrap_or_else(PoisonError::into_inner).keys().copied().collect::<Vec<_>>());
    WatchHandle {
        removal: Some(Box::new(move || {
            group_listeners()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|candidate| !Arc::ptr_eq(candidate, &listener));
        })),
    }
}

/// `watchMcpProcessGroupRecords`: live groups with kernel start-ID incarnation proof.
pub fn watch_mcp_process_group_records(
    listener: impl Fn(&[McpProcessGroupRecord]) + Send + Sync + 'static,
) -> WatchHandle {
    let listener: RecordListener = Arc::new(listener);
    record_listeners().lock().unwrap_or_else(PoisonError::into_inner).push(listener.clone());
    listener(&snapshot_records());
    WatchHandle {
        removal: Some(Box::new(move || {
            record_listeners()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|candidate| !Arc::ptr_eq(candidate, &listener));
        })),
    }
}

/// The variables every stdio server may see, matching the MCP SDK's default set.
pub const DEFAULT_INHERITED_ENV_VARS: [&str; 6] = ["HOME", "LOGNAME", "PATH", "SHELL", "TERM", "USER"];

/// `defaultMcpStdioEnvironment`: login identity, PATH and terminal basics only. The caller's
/// captured environment is the only source; the transport process environment is never read.
pub fn default_mcp_stdio_environment(environment: &aiden_core::EnvSnapshot) -> BTreeMap<String, String> {
    let mut child = BTreeMap::new();
    for key in DEFAULT_INHERITED_ENV_VARS {
        if let Some(value) = environment.get(key)
            && !value.starts_with("()")
        {
            child.insert(key.to_owned(), value.to_owned());
        }
    }
    child
}

/// `McpStdioTransportOptions`.
#[derive(Clone, Default)]
pub struct McpStdioTransportOptions {
    /// The executable.
    pub command: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// The server's declared environment, layered over the safe default set.
    pub env: BTreeMap<String, String>,
    /// The app's captured environment; only [`DEFAULT_INHERITED_ENV_VARS`] pass through.
    pub environment: aiden_core::EnvSnapshot,
    /// Working directory.
    pub cwd: Option<String>,
    /// Maximum bytes in one newline-delimited message.
    pub max_buffer_size: Option<usize>,
    /// Wait after closing stdin, and again after SIGTERM, before escalating.
    pub close_grace_ms: Option<u64>,
    /// `pipe` keeps a bounded stderr tail instead of inheriting Aiden's stderr.
    pub stderr_pipe: bool,
    /// A force-stop owner's probe: whether the group's incarnation still runs.
    pub group_still_runs: Option<Arc<dyn Fn(i32) -> McpFuture<'static, bool> + Send + Sync>>,
    /// Also use the custom probe to decide whether a leaderless group was dropped.
    pub custom_group_probe: bool,
}

impl std::fmt::Debug for McpStdioTransportOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpStdioTransportOptions")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("close_grace_ms", &self.close_grace_ms)
            .finish_non_exhaustive()
    }
}

struct TransportState {
    listener: Option<Arc<dyn TransportListener>>,
    stdin: Option<Arc<tokio::sync::Mutex<ChildStdin>>>,
    pid: Option<i32>,
    record: Option<TrackedGroup>,
    closed: bool,
    /// `true` once the leader has exited and its exit (and any survivors) is recorded. A watch
    /// value, not a one-shot wakeup, so a close that starts after the exit sees it at once.
    exited: watch::Sender<bool>,
}

/// A stdio transport that owns its server's whole process tree.
pub struct StdioTransport {
    options: McpStdioTransportOptions,
    state: Mutex<TransportState>,
    started: AtomicBool,
    /// The pre-exit membership snapshot runs on the first message only (TS `prependOnceListener`).
    observed_first_message: AtomicBool,
    reaping: tokio::sync::Mutex<()>,
    reaped: AtomicBool,
    self_weak: Mutex<Option<std::sync::Weak<StdioTransport>>>,
}

impl std::fmt::Debug for StdioTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StdioTransport")
            .field("command", &self.options.command)
            .field("pid", &self.pid())
            .finish()
    }
}

impl StdioTransport {
    /// A transport for one configured server (`createMcpStdioTransport`).
    pub fn new(options: McpStdioTransportOptions) -> Arc<Self> {
        let transport = Arc::new(Self {
            options,
            state: Mutex::new(TransportState {
                listener: None,
                stdin: None,
                pid: None,
                record: None,
                closed: false,
                exited: watch::channel(false).0,
            }),
            started: AtomicBool::new(false),
            observed_first_message: AtomicBool::new(false),
            reaping: tokio::sync::Mutex::new(()),
            reaped: AtomicBool::new(false),
            self_weak: Mutex::new(None),
        });
        *transport.self_weak.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::downgrade(&transport));
        transport
    }

    fn self_ref(&self) -> Option<Arc<Self>> {
        self.self_weak.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(std::sync::Weak::upgrade)
    }

    /// The spawned server's PID (the group id), once started.
    pub fn pid(&self) -> Option<i32> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).pid
    }

    fn grace_ms(&self) -> u64 {
        self.options.close_grace_ms.unwrap_or(DEFAULT_CLOSE_GRACE_MS)
    }

    fn notify_closed(&self) {
        let listener = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.closed {
                return;
            }
            state.closed = true;
            state.listener.clone()
        };
        if let Some(listener) = listener {
            listener.closed();
        }
    }

    fn observe_pre_exit_members(&self) {
        let (pid, record) = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            (state.pid, state.record.clone())
        };
        let Some(pid) = pid else { return };
        let Some(record) = record else { return };
        if record.leader_exited {
            return;
        }
        let Some(leader_start_id) = record.leader_start_id.clone() else { return };
        if !process_group_exists(pid) {
            return;
        }
        let observed = observe_pre_exit_members(pid, &leader_start_id);
        if observed.is_empty() {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(record) = state.record.as_mut() {
            let seen: BTreeSet<(i32, String)> =
                record.pre_exit_members.iter().map(|entry| (entry.pid, entry.start_id.clone())).collect();
            for entry in observed {
                if seen.contains(&(entry.pid, entry.start_id.clone())) {
                    continue;
                }
                record.pre_exit_members.push(entry);
            }
        }
        if let Some(record) = state.record.clone()
            && let Some(tracked) = groups().lock().unwrap_or_else(PoisonError::into_inner).get_mut(&pid)
        {
            *tracked = record;
        }
    }

    fn capture_leader_exit(&self, transport_fds: &[i32]) {
        let (pid, record) = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            (state.pid, state.record.clone())
        };
        let (Some(pid), Some(mut record)) = (pid, record) else { return };
        if record.leader_exited {
            return;
        }
        record.leader_exited = true;
        let survivors = capture_process_group_survivors(
            pid,
            record.leader_start_id.as_deref(),
            &record.pre_exit_members,
            transport_fds,
        );
        let custom = self.options.custom_group_probe;
        if survivors.is_empty() {
            record.survivors.clear();
            if !custom {
                self.remove_record(pid);
                return;
            }
        } else {
            record.survivors = survivors;
        }
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.record = Some(record.clone());
        }
        if let Some(tracked) = groups().lock().unwrap_or_else(PoisonError::into_inner).get_mut(&pid) {
            *tracked = record;
        }
        groups_changed();
    }

    fn remove_record(&self, pid: i32) {
        let removed = groups().lock().unwrap_or_else(PoisonError::into_inner).remove(&pid).is_some();
        let _ = &pid;
        if removed {
            groups_changed();
        }
    }

    fn group_probe(&self, pid: i32) -> McpFuture<'static, bool> {
        match self.options.group_still_runs.clone() {
            Some(probe) => probe(pid),
            None => {
                let record = groups().lock().unwrap_or_else(PoisonError::into_inner).get(&pid).cloned();
                // `ps`/`lsof` block; keep them off the async workers. A probe that cannot run
                // reports the group as still running, so it is never forgotten early.
                Box::pin(async move { blocking(move || incarnation_still_runs(pid, &record)).await.unwrap_or(true) })
            }
        }
    }

    async fn group_stopped_within(&self, pid: i32, ms: u64) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
        loop {
            if !process_group_exists(pid) {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            let runs = tokio::time::timeout(
                deadline.saturating_duration_since(tokio::time::Instant::now()),
                self.group_probe(pid),
            )
            .await
            .unwrap_or(true);
            if !runs {
                return true;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            tokio::time::sleep(STOP_POLL.min(remaining)).await;
        }
    }

    async fn reap_group(&self) {
        if self.reaped.load(Ordering::SeqCst) {
            return;
        }
        let _guard = self.reaping.lock().await;
        if self.reaped.load(Ordering::SeqCst) {
            return;
        }
        let pid = self.pid();
        let record = self.state.lock().unwrap_or_else(PoisonError::into_inner).record.clone();
        let (Some(pid), Some(record)) = (pid, record) else {
            self.reaped.store(true, Ordering::SeqCst);
            return;
        };
        if !self.options.custom_group_probe {
            let runs = self.group_probe(pid).await;
            if !runs {
                self.remove_record(pid);
                self.reaped.store(true, Ordering::SeqCst);
                return;
            }
        }
        signal_group(pid, Signal::Term);
        if !self.group_stopped_within(pid, self.grace_ms()).await {
            let runs = self.group_probe(pid).await;
            if runs {
                signal_group(pid, Signal::Kill);
                self.group_stopped_within(pid, KILL_CONFIRM.as_millis() as u64).await;
            }
        }
        if self.group_probe(pid).await {
            self.forget_when_gone(pid, record);
        } else {
            self.remove_record(pid);
        }
        self.reaped.store(true, Ordering::SeqCst);
    }

    fn forget_when_gone(&self, pid: i32, record: TrackedGroup) {
        let probe = self.options.group_still_runs.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(SURVIVOR_POLL).await;
                let runs = match &probe {
                    Some(probe) => probe(pid).await,
                    None => {
                        let record = groups().lock().unwrap_or_else(PoisonError::into_inner).get(&pid).cloned();
                        blocking(move || incarnation_still_runs(pid, &record)).await.unwrap_or(true)
                    }
                };
                if !runs {
                    let removed = groups().lock().unwrap_or_else(PoisonError::into_inner).remove(&pid).is_some();
                    if removed {
                        groups_changed();
                    }
                    let _ = record;
                    return;
                }
            }
        });
    }

    fn read_loop(&self, stdout: tokio::process::ChildStdout, max_bytes: usize) {
        let Some(transport) = self.self_ref() else { return };
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buffer = Vec::new();
            loop {
                buffer.clear();
                match reader.read_until(b'\n', &mut buffer).await {
                    Ok(0) => break,
                    Ok(_) => {
                        if buffer.len() > max_bytes {
                            let listener =
                                transport.state.lock().unwrap_or_else(PoisonError::into_inner).listener.clone();
                            if let Some(listener) = listener {
                                listener.error(McpError::oversized(max_bytes));
                            }
                            transport.notify_closed();
                            return;
                        }
                        let line = String::from_utf8_lossy(&buffer);
                        let text = line.trim_end_matches(['\n', '\r']);
                        if text.trim().is_empty() {
                            continue;
                        }
                        match aiden_json::parse(text) {
                            Ok(message) => {
                                if !transport.observed_first_message.swap(true, Ordering::SeqCst) {
                                    observe_pre_exit_members_off_thread(&transport).await;
                                }
                                let listener =
                                    transport.state.lock().unwrap_or_else(PoisonError::into_inner).listener.clone();
                                if let Some(listener) = listener {
                                    listener.message(message);
                                }
                            }
                            Err(error) => {
                                let listener =
                                    transport.state.lock().unwrap_or_else(PoisonError::into_inner).listener.clone();
                                if let Some(listener) = listener {
                                    listener.error(McpError::io(format!("Invalid MCP stdio message: {error}")));
                                }
                            }
                        }
                    }
                    Err(error) => {
                        let listener = transport.state.lock().unwrap_or_else(PoisonError::into_inner).listener.clone();
                        if let Some(listener) = listener {
                            listener.error(McpError::io(error.to_string()));
                        }
                        break;
                    }
                }
            }
            transport.notify_closed();
            // Let the child waiter record the leader's exit (and any survivors) first: a pipe
            // close can be observed before `wait()` returns.
            let exited = transport.state.lock().unwrap_or_else(PoisonError::into_inner).exited.subscribe();
            tokio::time::timeout(Duration::from_millis(500), wait_exited(exited)).await.ok();
            transport.reap_group().await;
        });
    }

    fn stderr_loop(stderr: tokio::process::ChildStderr) {
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            // Keep a bounded tail; the headless server's own log must not interleave.
            while let Ok(read) = reader.read_line(&mut line).await {
                if read == 0 {
                    break;
                }
                line.clear();
            }
        });
    }
}

impl Transport for StdioTransport {
    fn start(&self) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(async move {
            if self.started.swap(true, Ordering::SeqCst) {
                return Err(McpError::io("MCP stdio transport already started."));
            }
            let mut command = Command::new(&self.options.command);
            command.args(&self.options.args);
            command.env_clear();
            for (key, value) in default_mcp_stdio_environment(&self.options.environment) {
                command.env(key, value);
            }
            for (key, value) in &self.options.env {
                command.env(key, value);
            }
            if let Some(cwd) = &self.options.cwd {
                command.current_dir(cwd);
            }
            command.stdin(std::process::Stdio::piped());
            command.stdout(std::process::Stdio::piped());
            command.stderr(if self.options.stderr_pipe {
                std::process::Stdio::piped()
            } else {
                std::process::Stdio::inherit()
            });
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt as _;
                command.as_std_mut().process_group(0);
            }
            let mut child = aiden_core::spawn_lock::with_spawn_lock(|| command.spawn())
                .map_err(|error| McpError::spawn(error.raw_os_error().map(errno_name), error.to_string()))?;
            let pid = child.id().map(|pid| pid as i32);
            let stdin = child.stdin.take();
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            #[cfg(unix)]
            let transport_fds: Vec<i32> = {
                use std::os::fd::AsRawFd as _;
                let mut fds = Vec::new();
                if let Some(stdin) = stdin.as_ref() {
                    fds.push(stdin.as_raw_fd());
                }
                if let Some(stdout) = stdout.as_ref() {
                    fds.push(stdout.as_raw_fd());
                }
                if let Some(stderr) = stderr.as_ref() {
                    fds.push(stderr.as_raw_fd());
                }
                fds
            };
            #[cfg(not(unix))]
            let transport_fds: Vec<i32> = Vec::new();
            {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                state.stdin = stdin.map(|stdin| Arc::new(tokio::sync::Mutex::new(stdin)));
                state.pid = pid;
            }
            if let Some(pid) = pid {
                let leader_start_id = blocking(move || read_process_start_id(pid)).await.flatten();
                let record = TrackedGroup {
                    pgid: pid,
                    leader_start_id,
                    leader_exited: false,
                    pre_exit_members: Vec::new(),
                    survivors: Vec::new(),
                };
                {
                    let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    state.record = Some(record.clone());
                }
                groups().lock().unwrap_or_else(PoisonError::into_inner).insert(pid, record);
                groups_changed();
            }
            if let Some(stdout) = stdout {
                self.read_loop(stdout, self.options.max_buffer_size.unwrap_or(DEFAULT_MAX_MESSAGE_BYTES));
            }
            if let Some(stderr) = stderr {
                Self::stderr_loop(stderr);
            }
            self.wait_for_exit(child, transport_fds);
            Ok(())
        })
    }

    fn send(&self, message: Value) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(async move {
            let text = aiden_json::to_string(&message);
            let stdin = self.state.lock().unwrap_or_else(PoisonError::into_inner).stdin.clone();
            let Some(stdin) = stdin else {
                return Err(McpError::closed());
            };
            let mut stdin = stdin.lock().await;
            if let Err(error) = stdin.write_all(format!("{text}\n").as_bytes()).await {
                let errno = error.raw_os_error().map(errno_name);
                let closed = errno == Some("EPIPE") || errno == Some("EBADF");
                if closed {
                    return Err(McpError::closed());
                }
                return Err(McpError::io(error.to_string()));
            }
            if let Err(error) = stdin.flush().await {
                return Err(McpError::io(error.to_string()));
            }
            Ok(())
        })
    }

    fn close(&self) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(async move {
            if self.pid().is_none() {
                // Never started (or the spawn failed): there is no child to wait for or reap.
                self.notify_closed();
                return Ok(());
            }
            // Capture any non-pipe descendants while our verified leader is still live.
            if let Some(transport) = self.self_ref() {
                observe_pre_exit_members_off_thread(&transport).await;
            }
            let (stdin, exited) = {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                (state.stdin.take(), state.exited.subscribe())
            };
            drop(stdin);
            let settled = tokio::time::timeout(Duration::from_millis(2 * self.grace_ms()), wait_exited(exited.clone()))
                .await
                .is_ok();
            if !settled {
                let record = self.state.lock().unwrap_or_else(PoisonError::into_inner).record.clone();
                if let Some(pid) = self.pid() {
                    let skip = record.as_ref().is_some_and(|record| {
                        record.leader_exited && record.survivors.is_empty() && !self.options.custom_group_probe
                    });
                    if !skip {
                        signal_group(pid, Signal::Kill);
                    }
                }
                tokio::time::timeout(Duration::from_millis(self.grace_ms()), wait_exited(exited)).await.ok();
            }
            self.reap_group().await;
            self.notify_closed();
            Ok(())
        })
    }

    fn set_listener(&self, listener: Arc<dyn TransportListener>) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).listener = Some(listener);
    }
}

impl StdioTransport {
    fn wait_for_exit(&self, mut child: Child, transport_fds: Vec<i32>) {
        let Some(transport) = self.self_ref() else { return };
        tokio::spawn(async move {
            child.wait().await.ok();
            {
                let transport = transport.clone();
                // Survivor capture runs `ps`/`lsof`; keep it off the async workers.
                blocking(move || transport.capture_leader_exit(&transport_fds)).await;
            }
            transport.state.lock().unwrap_or_else(PoisonError::into_inner).exited.send_replace(true);
            transport.notify_closed();
        });
    }
}

/// Run blocking process inspection (`ps`, `lsof`) on the blocking pool.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

async fn observe_pre_exit_members_off_thread(transport: &Arc<StdioTransport>) {
    let transport = transport.clone();
    blocking(move || transport.observe_pre_exit_members()).await;
}

async fn wait_exited(mut exited: watch::Receiver<bool>) {
    exited.wait_for(|exited| *exited).await.ok();
}

impl Drop for StdioTransport {
    /// Last resort for a transport dropped without `close` (TS: the process `exit` hook). A
    /// group this transport already reaped, or one no longer registered as ours, is never
    /// signalled: its PGID may now belong to someone else.
    fn drop(&mut self) {
        if self.reaped.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(state) = self.state.lock()
            && let Some(pid) = state.pid
        {
            let registered = groups().lock().unwrap_or_else(PoisonError::into_inner).contains_key(&pid);
            let record = state.record.as_ref();
            let skip = record.is_some_and(|record| record.leader_exited && record.survivors.is_empty());
            if registered && !skip {
                signal_group(pid, Signal::Term);
            }
        }
    }
}

/// `killed` signal names used here.
#[derive(Debug, Clone, Copy)]
enum Signal {
    Term,
    Kill,
}

fn signal_group(pid: i32, signal: Signal) {
    let Some(pid) = rustix::process::Pid::from_raw(pid) else { return };
    match signal {
        Signal::Term => rustix::process::kill_process_group(pid, rustix::process::Signal::TERM).ok(),
        Signal::Kill => rustix::process::kill_process_group(pid, rustix::process::Signal::KILL).ok(),
    };
}

/// The errno name for an OS error (`ENOENT`, `EPIPE`, …).
pub fn errno_name(code: i32) -> &'static str {
    match code {
        2 => "ENOENT",
        13 => "EACCES",
        1 => "EPERM",
        8 => "ENOEXEC",
        32 => "EPIPE",
        9 => "EBADF",
        7 => "E2BIG",
        _ => "EIO",
    }
}

/// Whether a signal can be delivered to any member of `pgid` (`processGroupExists`).
pub fn process_group_exists(pgid: i32) -> bool {
    if pgid <= 0 {
        return false;
    }
    match rustix::process::Pid::from_raw(pgid) {
        Some(pid) => rustix::process::test_kill_process_group(pid).is_ok(),
        None => false,
    }
}

/// The kernel-recorded start identifier for `pid`.
pub fn read_process_start_id(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    #[cfg(target_os = "linux")]
    if let Some((_, start)) = linux_proc_stat(pid) {
        return Some(start);
    }
    let output = probe_output(
        std::process::Command::new("ps")
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            .env("LC_ALL", "C")
            .env("TZ", "UTC"),
    )?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() { None } else { Some(format!("lstart:{text}")) }
}

/// The process group and `proc:<start ticks>` id in `/proc/<pid>/stat` (`readLinuxProcStat`).
#[cfg(target_os = "linux")]
fn linux_proc_stat(pid: i32) -> Option<(i32, String)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.get(stat.rfind(')')? + 2..)?.split_whitespace();
    let pgid = fields.nth(2)?.parse::<i32>().ok().filter(|pgid| *pgid > 0)?;
    let start = fields.nth(16)?.parse::<u64>().ok()?;
    Some((pgid, format!("proc:{start}")))
}

/// [`list_observed_processes`] with the members of `pgid` carrying the same exact start ids as
/// [`read_process_start_id`] (`exactStartIdForPgids`). On Linux `ps` only knows the second a
/// process started, which never equals the boot-tick id recorded for the leader.
fn list_observed_processes_exact(pgid: i32) -> Option<Vec<ObservedProcess>> {
    let processes = list_observed_processes()?;
    #[cfg(target_os = "linux")]
    let processes = processes
        .into_iter()
        .map(|mut process| {
            if process.pgid == pgid {
                // A `/proc` row in another group means the `ps` row is stale (the PID was reused).
                process.start_id =
                    linux_proc_stat(process.pid).filter(|(group, _)| *group == pgid).map(|(_, start)| start);
            }
            process
        })
        .collect();
    #[cfg(not(target_os = "linux"))]
    let _ = pgid;
    Some(processes)
}

/// One `ps` row (`ObservedProcessEntry`).
#[derive(Debug, Clone)]
pub struct ObservedProcess {
    /// PID.
    pub pid: i32,
    /// Parent PID.
    pub ppid: i32,
    /// Process-group id.
    pub pgid: i32,
    /// Owner uid, when `ps` reports one.
    pub uid: Option<u32>,
    /// Zombie state.
    pub zombie: bool,
    /// Kernel start id.
    pub start_id: Option<String>,
}

/// How long one `ps`/`lsof` probe may run (`process-group.ts`: `spawnSync(.., { timeout: 2_000 })`).
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(2_000);

/// Runs a process-group probe like `spawnSync` with `timeout: 2_000`: spawned under the spawn
/// lock, stdout read to the end, and killed once [`PROBE_TIMEOUT`] passes, which counts as no
/// answer. A `ps` slowed by a busy machine must not hold the first stdio message (and with it
/// the MCP handshake) past the connect deadline.
pub fn probe_output(command: &mut std::process::Command) -> Option<std::process::Output> {
    probe_output_within(command, PROBE_TIMEOUT)
}

fn probe_output_within(command: &mut std::process::Command, timeout: Duration) -> Option<std::process::Output> {
    use std::io::Read as _;
    command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    let mut child = aiden_core::spawn_lock::spawn(command).ok()?;
    let mut stdout = child.stdout.take()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = stdout.read_to_end(&mut bytes).map(|_| bytes);
        sender.send(read).ok();
    });
    match receiver.recv_timeout(timeout) {
        Ok(Ok(stdout)) => {
            let status = child.wait().ok()?;
            Some(std::process::Output { status, stdout, stderr: Vec::new() })
        }
        _ => {
            child.kill().ok();
            child.wait().ok();
            None
        }
    }
}

/// `listObservedProcesses`: live and zombie POSIX processes with start identifiers.
pub fn list_observed_processes() -> Option<Vec<ObservedProcess>> {
    let output = probe_output(
        std::process::Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,pgid=,uid=,stat=,lstart="])
            .env("LC_ALL", "C")
            .env("TZ", "UTC"),
    )?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut processes = Vec::new();
    for line in text.lines() {
        let mut columns = line.split_whitespace();
        let (Some(pid), Some(ppid), Some(pgid)) = (
            columns.next().and_then(|value| value.parse::<i32>().ok()),
            columns.next().and_then(|value| value.parse::<i32>().ok()),
            columns.next().and_then(|value| value.parse::<i32>().ok()),
        ) else {
            continue;
        };
        let uid = columns.next().and_then(|value| value.parse::<u32>().ok());
        let Some(stat) = columns.next() else { continue };
        let lstart = columns.collect::<Vec<_>>().join(" ");
        processes.push(ObservedProcess {
            pid,
            ppid,
            pgid,
            uid,
            zombie: stat.starts_with('Z'),
            start_id: (!lstart.is_empty()).then(|| format!("lstart:{lstart}")),
        });
    }
    Some(processes)
}

/// `ps lstart` counts whole seconds, and the two probes may straddle one (`LSTART_TOLERANCE_MS`).
const LSTART_TOLERANCE_SECONDS: i64 = 2;

/// `startIdNotOlderThan`: whether `candidate` started no earlier than `leader`. Ids that cannot be
/// compared do not rule a process out; they are no proof of membership either.
fn start_id_not_older_than(candidate: Option<&str>, leader: Option<&str>) -> bool {
    let (Some(candidate), Some(leader)) = (candidate, leader) else { return true };
    if let (Some(candidate), Some(leader)) = (candidate.strip_prefix("proc:"), leader.strip_prefix("proc:")) {
        return match (candidate.parse::<u64>(), leader.parse::<u64>()) {
            (Ok(candidate), Ok(leader)) => candidate >= leader,
            _ => true,
        };
    }
    let seconds = |id: &str| id.strip_prefix("lstart:").and_then(lstart_seconds);
    match (seconds(candidate), seconds(leader)) {
        (Some(candidate), Some(leader)) => candidate >= leader - LSTART_TOLERANCE_SECONDS,
        _ => true,
    }
}

/// Seconds since the epoch of a UTC `ps lstart` (`Sat Dec 19 06:58:53 2026`).
fn lstart_seconds(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let mut fields = text.split_whitespace().skip(1);
    let month = fields.next()?;
    let month = MONTHS.iter().position(|name| *name == month)? as i64 + 1;
    let day = fields.next()?.parse::<i64>().ok()?;
    let mut time = fields.next()?.split(':').map(|part| part.parse::<i64>().ok());
    let (hour, minute, second) = (time.next()??, time.next()??, time.next()??);
    let year = fields.next()?.parse::<i64>().ok()?;
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// `observePreExitProcessGroupMembers`: non-zombie same-UID members while our verified leader is live.
pub fn observe_pre_exit_members(pgid: i32, leader_start_id: &str) -> Vec<ProcessIncarnationSurvivor> {
    let Some(processes) = list_observed_processes_exact(pgid) else { return Vec::new() };
    let Some(leader) = processes.iter().find(|process| process.pid == pgid) else {
        return Vec::new();
    };
    if leader.zombie || leader.pgid != pgid || leader.ppid != std::process::id() as i32 {
        return Vec::new();
    }
    if leader.start_id.as_deref() != Some(leader_start_id) {
        return Vec::new();
    }
    let uid = current_uid();
    processes
        .iter()
        .filter(|process| {
            process.pgid == pgid
                && process.pid != pgid
                && !process.zombie
                && (uid.is_none() || process.uid == uid)
                && process.start_id.is_some()
                && start_id_not_older_than(process.start_id.as_deref(), Some(leader_start_id))
        })
        .filter_map(|process| {
            process.start_id.clone().map(|start_id| ProcessIncarnationSurvivor { pid: process.pid, start_id })
        })
        .collect()
}

/// What [`select_verified_process_group_survivors`] judges (`VerifyProcessGroupSurvivorsInput`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SurvivorProof<'a> {
    /// The group.
    pub pgid: i32,
    /// One process snapshot.
    pub processes: &'a [ObservedProcess],
    /// The start id recorded for our leader.
    pub leader_start_id: Option<&'a str>,
    /// The process that spawned the leader.
    pub parent_pid: Option<i32>,
    /// Our user; other users' processes are never ours.
    pub current_uid: Option<u32>,
    /// Members observed while the verified leader was still live.
    pub pre_exit_members: &'a [ProcessIncarnationSurvivor],
    /// Processes proven to hold our transport's own stdio pipe.
    pub pipe_verified_pids: Option<&'a BTreeSet<i32>>,
}

/// `selectVerifiedProcessGroupSurvivors`: the live members of the group proven to belong to this
/// incarnation, directly or through an ancestor in the group. A group whose leader id now
/// belongs to somebody else yields nothing, and neither does a member that is only "newer".
pub fn select_verified_process_group_survivors(proof: &SurvivorProof<'_>) -> Vec<ProcessIncarnationSurvivor> {
    let SurvivorProof { pgid, processes, leader_start_id, parent_pid, current_uid, .. } = *proof;
    if pgid <= 0 {
        return Vec::new();
    }
    if let Some(leader) = processes.iter().find(|process| process.pid == pgid) {
        let own_unreaped = parent_pid == Some(leader.ppid)
            && leader_start_id.is_some()
            && leader.start_id.as_deref() == leader_start_id;
        if !own_unreaped {
            return Vec::new();
        }
    }
    // Zombies stay in: one observed before the leader exited still vouches for its children.
    let members: Vec<(&ObservedProcess, &str)> = processes
        .iter()
        .filter(|process| process.pgid == pgid && process.pid != pgid)
        .filter(|process| current_uid.is_none() || process.uid == current_uid)
        .filter_map(|process| process.start_id.as_deref().map(|start_id| (process, start_id)))
        .filter(|(_, start_id)| start_id_not_older_than(Some(start_id), leader_start_id))
        .collect();
    let by_pid: BTreeMap<i32, &ObservedProcess> = processes.iter().map(|process| (process.pid, process)).collect();
    let verified_roots: BTreeSet<i32> = members
        .iter()
        .filter(|(process, start_id)| {
            proof.pre_exit_members.iter().any(|entry| entry.pid == process.pid && entry.start_id == *start_id)
                || (!process.zombie && proof.pipe_verified_pids.is_some_and(|pids| pids.contains(&process.pid)))
                || parent_pid.is_some_and(|parent| is_descendant_of(process, parent, &by_pid))
        })
        .map(|(process, _)| process.pid)
        .collect();
    if verified_roots.is_empty() {
        return Vec::new();
    }
    let group: BTreeMap<i32, &ObservedProcess> = members.iter().map(|(process, _)| (process.pid, *process)).collect();
    members
        .iter()
        .filter(|(process, _)| !process.zombie && is_descendant_in_group(process, &verified_roots, &group))
        .map(|(process, start_id)| ProcessIncarnationSurvivor { pid: process.pid, start_id: (*start_id).to_owned() })
        .collect()
}

/// `captureProcessGroupSurvivors`: survivors proven to belong to this incarnation.
pub fn capture_process_group_survivors(
    pgid: i32,
    leader_start_id: Option<&str>,
    pre_exit_members: &[ProcessIncarnationSurvivor],
    transport_fds: &[i32],
) -> Vec<ProcessIncarnationSurvivor> {
    if pgid <= 0 || !process_group_exists(pgid) {
        return Vec::new();
    }
    let Some(processes) = list_observed_processes_exact(pgid) else { return Vec::new() };
    let uid = current_uid();
    let proof = SurvivorProof {
        pgid,
        processes: &processes,
        leader_start_id,
        parent_pid: Some(std::process::id() as i32),
        current_uid: uid,
        pre_exit_members,
        pipe_verified_pids: None,
    };
    let verified = select_verified_process_group_survivors(&proof);
    if transport_fds.is_empty() {
        return verified;
    }
    // Pipes are inspected only for members nothing else has proven yet.
    let unverified: Vec<&ObservedProcess> = processes
        .iter()
        .filter(|process| {
            process.pgid == pgid
                && process.pid != pgid
                && !process.zombie
                && (uid.is_none() || process.uid == uid)
                && process.start_id.is_some()
                && start_id_not_older_than(process.start_id.as_deref(), leader_start_id)
                && !verified.iter().any(|survivor| survivor.pid == process.pid)
        })
        .collect();
    if unverified.is_empty() {
        return verified;
    }
    let pipe_verified = find_transport_pipe_verified_pids(&unverified, transport_fds);
    select_verified_process_group_survivors(&SurvivorProof { pipe_verified_pids: Some(&pipe_verified), ..proof })
}

fn current_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        Some(rustix::process::getuid().as_raw())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn is_descendant_of(process: &ObservedProcess, ancestor_pid: i32, by_pid: &BTreeMap<i32, &ObservedProcess>) -> bool {
    if process.pid == ancestor_pid {
        return false;
    }
    let mut visited = BTreeSet::new();
    visited.insert(process.pid);
    let mut parent = process.ppid;
    while parent > 0 {
        if parent == ancestor_pid {
            return true;
        }
        if !visited.insert(parent) {
            return false;
        }
        let Some(entry) = by_pid.get(&parent) else { return false };
        parent = entry.ppid;
    }
    false
}

/// Whether `member` is a verified root or descends from one through `group` only.
fn is_descendant_in_group(
    member: &ObservedProcess,
    roots: &BTreeSet<i32>,
    group: &BTreeMap<i32, &ObservedProcess>,
) -> bool {
    if roots.contains(&member.pid) {
        return true;
    }
    let mut visited = BTreeSet::new();
    visited.insert(member.pid);
    let mut parent = member.ppid;
    while parent > 0 {
        if roots.contains(&parent) {
            return true;
        }
        if !visited.insert(parent) {
            return false;
        }
        let Some(entry) = group.get(&parent) else { return false };
        parent = entry.ppid;
    }
    false
}

/// Whether the tracked incarnation still runs (`incarnationStillRuns` without a custom probe).
fn incarnation_still_runs(pgid: i32, record: &Option<TrackedGroup>) -> bool {
    if !process_group_exists(pgid) {
        return false;
    }
    let Some(processes) = list_observed_processes_exact(pgid) else { return process_group_still_runs(pgid) };
    let members: Vec<&ObservedProcess> = processes.iter().filter(|process| process.pgid == pgid).collect();
    if members.is_empty() {
        return false;
    }
    let leader = processes.iter().find(|process| process.pid == pgid);
    let Some(record) = record else { return members.iter().any(|process| !process.zombie) };
    if !record.leader_exited {
        return match leader {
            Some(leader) => {
                if let (Some(tracked), Some(active)) = (&record.leader_start_id, &leader.start_id)
                    && tracked != active
                {
                    return false;
                }
                members.iter().any(|process| !process.zombie)
            }
            None => {
                let by_pid: BTreeMap<i32, &ObservedProcess> =
                    processes.iter().map(|process| (process.pid, process)).collect();
                let self_pid = std::process::id() as i32;
                members.iter().any(|process| !process.zombie && is_descendant_of(process, self_pid, &by_pid))
                    || process_group_still_runs(pgid)
            }
        };
    }
    // The leader already exited and was reaped: a live leader PID now means PGID reuse.
    if leader.is_some() || record.survivors.is_empty() {
        return false;
    }
    // A survivor counts only as the same incarnation: same PID *and* kernel start id, same user.
    let uid = current_uid();
    let same_user = |process: &ObservedProcess| uid.is_none() || process.uid == uid;
    let verified: BTreeSet<i32> = members
        .iter()
        .filter(|member| same_user(member))
        .filter(|member| {
            member.start_id.as_ref().is_some_and(|start_id| {
                record.survivors.iter().any(|survivor| survivor.pid == member.pid && &survivor.start_id == start_id)
            })
        })
        .map(|member| member.pid)
        .collect();
    if verified.is_empty() {
        return false;
    }
    let group: BTreeMap<i32, &ObservedProcess> =
        members.iter().filter(|process| same_user(process)).map(|process| (process.pid, *process)).collect();
    group.values().any(|process| !process.zombie && is_descendant_in_group(process, &verified, &group))
}

/// `processGroupStillRuns`: whether anything non-zombie is in the group.
pub fn process_group_still_runs(pgid: i32) -> bool {
    if !process_group_exists(pgid) {
        return false;
    }
    let output = probe_output(std::process::Command::new("ps").args(["-A", "-o", "pgid=,stat="]).env("LC_ALL", "C"));
    match output {
        Some(output) if output.status.success() => String::from_utf8_lossy(&output.stdout).lines().any(|line| {
            let mut columns = line.split_whitespace();
            let group = columns.next().and_then(|value| value.parse::<i32>().ok());
            let stat = columns.next().unwrap_or_default();
            group == Some(pgid) && !stat.is_empty() && !stat.starts_with('Z')
        }),
        _ => true,
    }
}

/// PIDs proven to hold the other end of one of our transport pipes: `lsof` on macOS, `/proc` on
/// Linux (our stdio is always a pipe there, so no socketpair lookup is needed).
fn find_transport_pipe_verified_pids(candidates: &[&ObservedProcess], transport_fds: &[i32]) -> BTreeSet<i32> {
    #[cfg(target_os = "macos")]
    {
        let self_pid = std::process::id() as i32;
        let pids = std::iter::once(self_pid.to_string())
            .chain(candidates.iter().map(|process| process.pid.to_string()))
            .collect::<Vec<_>>()
            .join(",");
        let output = probe_output(std::process::Command::new("lsof").args(["-nP", "-p", &pids, "-F", "pftdDn"]));
        let Some(output) = output else { return BTreeSet::new() };
        let text = String::from_utf8_lossy(&output.stdout);
        let candidate_pids = candidates.iter().map(|process| process.pid).collect();
        let matched = parse_darwin_lsof_shared_pipe_pids(
            &text,
            self_pid,
            &transport_fds.iter().copied().collect(),
            &candidate_pids,
        );
        // The PID may have been reused while `lsof` ran.
        candidates
            .iter()
            .filter(|process| matched.contains(&process.pid) && read_process_start_id(process.pid) == process.start_id)
            .map(|process| process.pid)
            .collect()
    }
    #[cfg(target_os = "linux")]
    {
        let link = |path: String| std::fs::read_link(path).ok().and_then(|target| target.to_str().map(str::to_owned));
        let ours: BTreeSet<String> = transport_fds
            .iter()
            .filter_map(|fd| link(format!("/proc/self/fd/{fd}")))
            .filter(|target| target.starts_with("pipe:["))
            .collect();
        candidates
            .iter()
            .filter(|process| {
                let Ok(entries) = std::fs::read_dir(format!("/proc/{}/fd", process.pid)) else { return false };
                let holds_ours = entries
                    .flatten()
                    .any(|entry| link(entry.path().display().to_string()).is_some_and(|target| ours.contains(&target)));
                // The PID may have been reused while its descriptors were read.
                holds_ours && linux_proc_stat(process.pid).map(|(_, start)| start) == process.start_id
            })
            .map(|process| process.pid)
            .collect()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (candidates, transport_fds);
        BTreeSet::new()
    }
}

/// One descriptor in `lsof -F pftdDn` output.
#[derive(Debug, Default)]
struct LsofDescriptor {
    fd: Option<i32>,
    kind: Option<String>,
    dev_char: Option<String>,
    dev_num: Option<String>,
    peer: Option<String>,
    named: bool,
}

/// `parseDarwinLsofSharedPipePids`: the candidates that hold the peer of an anonymous `PIPE` or
/// `unix` socketpair `self_pid` holds on one of `transport_fds`. Named sockets, all-zero
/// addresses, malformed suffixes and unconnected endpoints prove nothing.
pub fn parse_darwin_lsof_shared_pipe_pids(
    text: &str,
    self_pid: i32,
    transport_fds: &BTreeSet<i32>,
    candidate_pids: &BTreeSet<i32>,
) -> BTreeSet<i32> {
    struct Endpoint {
        pid: i32,
        kind: String,
        local: String,
        peer: Option<String>,
    }
    let mut ours: Vec<Endpoint> = Vec::new();
    let mut theirs: Vec<Endpoint> = Vec::new();
    let mut file = |pid: Option<i32>, descriptor: LsofDescriptor| {
        let LsofDescriptor { fd: Some(fd), kind: Some(kind), dev_char, dev_num, peer, named: false } = descriptor
        else {
            return;
        };
        let (Some(pid), Some(local)) = (pid, dev_char.or(dev_num)) else { return };
        let endpoint = Endpoint { pid, kind, local, peer };
        if pid == self_pid && transport_fds.contains(&fd) {
            ours.push(endpoint);
        } else if candidate_pids.contains(&pid) {
            theirs.push(endpoint);
        }
    };
    let mut pid: Option<i32> = None;
    let mut current = LsofDescriptor::default();
    for line in text.lines() {
        let mut chars = line.chars();
        let Some(tag) = chars.next() else { continue };
        let value = chars.as_str();
        match tag {
            'p' => {
                file(pid, std::mem::take(&mut current));
                pid = value.parse::<i32>().ok().filter(|value| *value > 0);
            }
            'f' => {
                file(pid, std::mem::take(&mut current));
                let digits = value.strip_suffix(['r', 'w', 'u']).unwrap_or(value);
                current.fd = digits.parse::<i32>().ok();
            }
            't' => current.kind = (value == "PIPE" || value == "unix").then(|| value.to_owned()),
            'd' => current.dev_char = kernel_hex(value),
            'D' => current.dev_num = kernel_hex(value),
            'n' if !value.trim().is_empty() => match lsof_peer_address(value.trim()) {
                Some(address) => current.peer = Some(address),
                None => current.named = true,
            },
            _ => {}
        }
    }
    file(pid, current);
    theirs
        .iter()
        .filter(|candidate| {
            ours.iter().any(|own| {
                own.kind == candidate.kind
                    && (own.peer.is_some() || candidate.peer.is_some())
                    && own.peer.as_ref().is_none_or(|peer| *peer == candidate.local)
                    && candidate.peer.as_ref().is_none_or(|peer| *peer == own.local)
            })
        })
        .map(|candidate| candidate.pid)
        .collect()
}

/// The peer in an anonymous endpoint's name: `->0x<hex>`, then `, cnt=<bytes>` when the pipe holds
/// unread bytes, then a parenthesised note.
fn lsof_peer_address(name: &str) -> Option<String> {
    let rest = name.strip_prefix("->")?;
    let end = rest.find(|ch: char| ch == ',' || ch.is_whitespace()).unwrap_or(rest.len());
    let (address, mut suffix) = rest.split_at(end);
    if let Some(count) = suffix.strip_prefix(',') {
        let count = count.trim_start().strip_prefix("cnt=")?;
        let digits = count.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(count.len());
        if digits == 0 {
            return None;
        }
        suffix = &count[digits..];
    }
    let note = suffix.trim_start();
    let noted = note.len() < suffix.len()
        && note.strip_prefix('(').and_then(|note| note.strip_suffix(')')).is_some_and(|note| !note.contains(')'));
    if !suffix.is_empty() && !noted {
        return None;
    }
    kernel_hex(address)
}

fn kernel_hex(value: &str) -> Option<String> {
    let trimmed = value.trim().to_ascii_lowercase();
    let digits = trimmed.strip_prefix("0x")?;
    if !digits.chars().all(|ch| ch.is_ascii_hexdigit()) || digits.chars().all(|ch| ch == '0') {
        return None;
    }
    Some(trimmed)
}

/// A JSON-RPC notification message builder, for transports that send one directly.
pub fn notification(method: &str, params: Option<Value>) -> Value {
    let mut message = Object::new();
    message.insert("jsonrpc", Value::from("2.0"));
    message.insert("method", Value::from(method));
    if let Some(params) = params {
        message.insert("params", params);
    }
    Value::Object(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_environment_has_no_aiden_secrets() {
        let environment = default_mcp_stdio_environment(&aiden_core::EnvSnapshot::empty());
        for key in environment.keys() {
            assert!(DEFAULT_INHERITED_ENV_VARS.contains(&key.as_str()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_probe_that_outlives_its_timeout_is_killed_and_gives_no_answer() {
        use aiden_core::Clock as _;
        let clock = aiden_core::SystemClock::new();
        let started = clock.monotonic();
        let output = probe_output_within(std::process::Command::new("sleep").arg("30"), Duration::from_millis(200));
        assert!(output.is_none(), "a timed-out probe must count as no answer");
        let elapsed = clock.monotonic() - started;
        assert!(elapsed < Duration::from_secs(10), "the probe was not killed at its bound: {elapsed:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_probe_within_its_timeout_returns_its_output() {
        let output = probe_output(std::process::Command::new("echo").arg("lstart")).expect("echo answers");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "lstart");
    }

    #[test]
    fn a_process_older_than_the_leader_is_ruled_out_to_the_second_ps_reports() {
        let leader = Some("lstart:Sat Dec 19 06:58:53 2026");
        assert_eq!(lstart_seconds("Thu Jan 1 00:00:00 1970"), Some(0));
        assert_eq!(lstart_seconds("Sat Dec 19 06:58:53 2026"), Some(1_797_663_533));
        assert!(start_id_not_older_than(Some("lstart:Sat Dec 19 06:58:51 2026"), leader));
        assert!(!start_id_not_older_than(Some("lstart:Sat Dec 19 06:58:50 2026"), leader));
        assert!(!start_id_not_older_than(Some("proc:99"), Some("proc:100")));
    }

    #[test]
    fn errno_names_match_the_diagnostics_grammar() {
        assert_eq!(errno_name(2), "ENOENT");
        assert_eq!(errno_name(32), "EPIPE");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn closing_a_server_that_already_exited_does_not_wait_out_the_grace() {
        use crate::rpc::Transport as _;
        let transport = StdioTransport::new(McpStdioTransportOptions {
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "exit 0".to_owned()],
            close_grace_ms: Some(2_000),
            stderr_pipe: true,
            ..McpStdioTransportOptions::default()
        });
        transport.start().await.unwrap();
        let mut exited = transport.state.lock().unwrap().exited.subscribe();
        tokio::time::timeout(Duration::from_secs(10), exited.wait_for(|exited| *exited)).await.unwrap().unwrap();
        let started = tokio::time::Instant::now();
        transport.close().await.unwrap();
        // Before the exit was a recorded value, a close after the exit waited 2x grace + grace.
        assert!(started.elapsed() < Duration::from_millis(1_500), "close took {:?}", started.elapsed());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn closing_a_transport_that_never_started_returns_at_once() {
        use crate::rpc::Transport as _;
        let transport = StdioTransport::new(McpStdioTransportOptions {
            command: "/bin/sh".to_owned(),
            close_grace_ms: Some(2_000),
            ..McpStdioTransportOptions::default()
        });
        let started = tokio::time::Instant::now();
        transport.close().await.unwrap();
        assert!(started.elapsed() < Duration::from_millis(500));
    }
}
