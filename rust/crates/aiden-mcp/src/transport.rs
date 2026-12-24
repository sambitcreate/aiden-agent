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

pub use crate::process_group::{
    ObservedProcess, PROBE_TIMEOUT, ProcessIncarnationSurvivor, SurvivorProof, capture_process_group_survivors,
    list_observed_processes, observe_pre_exit_members, parse_darwin_lsof_shared_pipe_pids, probe_output,
    process_group_exists, process_group_still_runs, read_process_start_id, select_verified_process_group_survivors,
};
use crate::process_group::{current_uid, is_descendant_in_group, is_descendant_of, observed_group};
use crate::rpc::{McpError, McpFuture, Transport, TransportListener};
use crate::transport_stderr::{ServerStderr, StderrRecordObserver};

/// The grace period used between close stages (`DEFAULT_CLOSE_GRACE_MS`).
pub const DEFAULT_CLOSE_GRACE_MS: u64 = 2_000;

/// How long a server gets to exit on its own after stdin closes, before it is sent SIGTERM (Pi's
/// `STDIN_CLOSE_GRACE_MS`).
const STDIN_CLOSE_GRACE_MS: u64 = 500;
const SURVIVOR_POLL: Duration = Duration::from_millis(1_000);
const KILL_CONFIRM: Duration = Duration::from_millis(2_000);
const PUBLISH_BOUND: Duration = Duration::from_millis(2_000);
const STOP_POLL: Duration = Duration::from_millis(100);
/// The default cap for one newline-delimited message.
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 1024 * 1024;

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

/// The live groups right now, with their incarnation proof.
pub fn mcp_process_group_records() -> Vec<McpProcessGroupRecord> {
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

/// Tells every watcher about the live groups. A record listener may write them to disk: call this
/// from the blocking pool, or through [`publish_groups`]. No lock is held while listeners run, so
/// changes made together reach a listener together.
fn groups_changed() {
    let ids: Vec<i32> = groups().lock().unwrap_or_else(PoisonError::into_inner).keys().copied().collect();
    let listeners = group_listeners().lock().unwrap_or_else(PoisonError::into_inner).clone();
    for listener in listeners {
        listener(&ids);
    }
    let listeners = record_listeners().lock().unwrap_or_else(PoisonError::into_inner).clone();
    for listener in listeners {
        listener(&mcp_process_group_records());
    }
}

/// [`groups_changed`] off the async workers. Returns once every watcher has the change, or after
/// a bound, so a stuck disk cannot hold a close open.
async fn publish_groups() {
    tokio::time::timeout(PUBLISH_BOUND, blocking(groups_changed)).await.ok();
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
    listener(&mcp_process_group_records());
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
    /// Wait after SIGTERM, and again after SIGKILL (`closeTimeoutMs`). The server first gets 500 ms
    /// (or this long, if shorter) to exit once its stdin closes.
    pub close_grace_ms: Option<u64>,
    /// Sees each redacted stderr record. The server never inherits Aiden's own stderr.
    pub on_stderr_record: Option<StderrRecordObserver>,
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
    stderr: Arc<ServerStderr>,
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
            stderr: ServerStderr::new(options.on_stderr_record.clone()),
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

    fn identify_leader(&self, pid: i32, start_id: String) {
        if let Some(record) = self.state.lock().unwrap_or_else(PoisonError::into_inner).record.as_mut() {
            record.leader_start_id = Some(start_id.clone());
        }
        if let Some(tracked) = groups().lock().unwrap_or_else(PoisonError::into_inner).get_mut(&pid) {
            tracked.leader_start_id = Some(start_id);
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
                if forget_group(pid) {
                    groups_changed();
                }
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
        let Some(pid) = self.pid() else {
            self.reaped.store(true, Ordering::SeqCst);
            return;
        };
        if !self.options.custom_group_probe {
            let runs = self.group_probe(pid).await;
            if !runs {
                remove_record(pid).await;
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
            self.forget_when_gone(pid);
        } else {
            remove_record(pid).await;
        }
        self.reaped.store(true, Ordering::SeqCst);
    }

    fn forget_when_gone(&self, pid: i32) {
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
                    remove_record(pid).await;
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
            command.stderr(std::process::Stdio::piped());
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
                // Known before the first await: a start that is abandoned, or an app that is killed,
                // while the leader is still being identified leaves no unrecorded process behind.
                let record = TrackedGroup {
                    pgid: pid,
                    leader_start_id: None,
                    leader_exited: false,
                    pre_exit_members: Vec::new(),
                    survivors: Vec::new(),
                };
                {
                    let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    state.record = Some(record.clone());
                }
                groups().lock().unwrap_or_else(PoisonError::into_inner).insert(pid, record);
                publish_groups().await;
                // The leader is not waited for yet, so its PID cannot have been reused.
                if let Some(start_id) = blocking(move || read_process_start_id(pid)).await.flatten() {
                    self.identify_leader(pid, start_id);
                    publish_groups().await;
                }
            }
            if let Some(stdout) = stdout {
                self.read_loop(stdout, self.options.max_buffer_size.unwrap_or(DEFAULT_MAX_MESSAGE_BYTES));
            }
            if let Some(stderr) = stderr {
                self.stderr.read(stderr);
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
            // Pi's `StdioTransport.close`: a server that stays after its stdin closes is asked to stop
            // so it can clean up, and killed only when it ignores that.
            let grace_ms = self.grace_ms();
            let mut stopped = exits_within(&exited, grace_ms.min(STDIN_CLOSE_GRACE_MS)).await;
            for signal in [Signal::Term, Signal::Kill] {
                if stopped {
                    break;
                }
                self.signal_group_if_ours(signal);
                stopped = exits_within(&exited, grace_ms).await;
            }
            self.reap_group().await;
            // The server's last words are reported before the close is.
            self.stderr.drained().await;
            self.notify_closed();
            Ok(())
        })
    }

    fn stderr_tail(&self) -> McpFuture<'_, Option<String>> {
        Box::pin(self.stderr.tail())
    }

    fn set_listener(&self, listener: Arc<dyn TransportListener>) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).listener = Some(listener);
    }
}

impl StdioTransport {
    /// Signals the server's group, unless it was reaped, is no longer registered as ours, or its
    /// leader exited and left nothing behind: its PGID may then belong to someone else.
    fn signal_group_if_ours(&self, signal: Signal) {
        if self.reaped.load(Ordering::SeqCst) {
            return;
        }
        let (pid, record) = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            (state.pid, state.record.clone())
        };
        let Some(pid) = pid else { return };
        let gone = record.is_some_and(|record| {
            record.leader_exited && record.survivors.is_empty() && !self.options.custom_group_probe
        });
        if !gone && groups().lock().unwrap_or_else(PoisonError::into_inner).contains_key(&pid) {
            signal_group(pid, signal);
        }
    }

    /// Kills whatever is left of the server at once, for an app that cannot wait for [`Transport::close`].
    pub fn kill_now(&self) {
        self.signal_group_if_ours(Signal::Kill);
    }

    fn wait_for_exit(&self, mut child: Child, transport_fds: Vec<i32>) {
        let Some(transport) = self.self_ref() else { return };
        tokio::spawn(async move {
            // Before the leader is reaped: a wrapper that exits at once still pins the group for as
            // long as it is a zombie, which proves a child that shares none of our pipes.
            observe_pre_exit_members_off_thread(&transport).await;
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

/// Drops the group from the live set; whether it was there.
fn forget_group(pid: i32) -> bool {
    groups().lock().unwrap_or_else(PoisonError::into_inner).remove(&pid).is_some()
}

async fn remove_record(pid: i32) {
    if forget_group(pid) {
        publish_groups().await;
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

async fn exits_within(exited: &watch::Receiver<bool>, ms: u64) -> bool {
    tokio::time::timeout(Duration::from_millis(ms), wait_exited(exited.clone())).await.is_ok()
}

async fn wait_exited(mut exited: watch::Receiver<bool>) {
    exited.wait_for(|exited| *exited).await.ok();
}

impl Drop for StdioTransport {
    /// Last resort for a transport dropped without `close` (TS: the process `exit` hook). A
    /// group this transport already reaped, or one no longer registered as ours, is never
    /// signalled: its PGID may now belong to someone else.
    fn drop(&mut self) {
        self.signal_group_if_ours(Signal::Term);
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

/// Whether the tracked incarnation still runs (`incarnationStillRuns` without a custom probe).
fn incarnation_still_runs(pgid: i32, record: &Option<TrackedGroup>) -> bool {
    if !process_group_exists(pgid) {
        return false;
    }
    let Some(processes) = observed_group(pgid) else { return process_group_still_runs(pgid) };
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
