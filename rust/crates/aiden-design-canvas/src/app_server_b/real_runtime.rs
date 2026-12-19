//! Real OS/disk/process runtime for Design App Servers:
//! - Re-exports canonical `app_server_a::{app_detect, app_fingerprint, app_ports}`
//! - `RealBackgroundJobs` built on `aiden_chat_orchestration::follow_through` and
//!   fail-closed `app_server_a::listening_ports` (`background-jobs.ts` + `listening-ports.ts`).

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use aiden_chat_orchestration::follow_through::{
    ProcessLookups, ReapedJobs, RunningJobEntry, process_start_time, reap_running_jobs, update_running_jobs,
};
use aiden_core::{Clock, SystemClock, spawn_lock};
use aiden_fs::open_no_follow;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::Notify;
use uuid::Uuid;

pub use crate::app_server_a::app_detect::{
    DetectWebAppOptions, ReadBoundedOptions, detect_web_app, read_bounded, read_workspace_patterns,
};

/// Confined wrapper over `detect_web_app` that requires an explicit `home_dir` fence so
/// callers cannot silently disable the enclosing-repo home fence.
pub fn detect_web_app_confined(
    root: &Path,
    stop_at: Option<&Path>,
    home_dir: &Path,
) -> super::server_core::WebAppDetection {
    detect_web_app(
        root,
        &DetectWebAppOptions { stop_at: stop_at.map(Path::to_path_buf), home_dir: Some(home_dir.to_path_buf()) },
    )
}
pub use crate::app_server_a::app_fingerprint::{
    HashResult, LaunchDirIds, LaunchDirs, LaunchScriptEntry, LaunchSurfaceOutcome, LaunchSurfaceProblem,
    LaunchSurfaceRead, folder_identity, hash_bounded, launch_dirs_unchanged, read_launch_surface,
    written_mock_launch_fingerprint,
};
pub use crate::app_server_a::app_ports::{
    ChooseAppPortInput, OsPortFn, PortProbeFn, choose_app_port, default_os_port, default_port_probe,
};

use super::launch_support::{
    BoxFuture, EnvironmentMarks, JobSockets, ProcessRow, default_socket_reader_deps, job_process_tree,
    process_environment_marks, process_table, read_job_sockets,
};
use super::server_core::BACKGROUND_JOB_MARKER;

// ── Background Jobs Contract ────────────────────────────────────────────────

/// Maximum design jobs running concurrently.
pub const MAX_RUNNING_DESIGN_JOBS: usize = 8;
/// Maximum finished design jobs retained in memory (`MAX_FINISHED_DESIGN_JOBS`).
pub const MAX_FINISHED_DESIGN_JOBS: usize = 8;
/// Default log rotation threshold (25 MiB).
pub const DESIGN_JOB_LOG_ROTATE_BYTES: usize = 25 * 1024 * 1024;
/// Maximum characters kept in memory per job tail.
pub const JOB_TAIL_CHARS: usize = 20_000;
/// Maximum command characters allowed in scripts.
pub const MAX_JOB_COMMAND_CHARS: usize = 4_000;
/// Maximum description characters allowed.
pub const MAX_JOB_DESCRIPTION_CHARS: usize = 120;

/// State of a design background job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignJobState {
    /// Still running.
    Running,
    /// Exited cleanly (code 0).
    Exited,
    /// Exited with non-zero code or killed by signal without being stopped.
    Failed,
    /// Explicitly stopped by Aiden.
    Stopped,
}

/// Snapshot view of a design background job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignJobView {
    /// Job id (`job_<8 hex>`).
    pub id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
    /// Display command string.
    pub command: String,
    /// Human-readable description.
    pub description: String,
    /// Current state.
    pub state: DesignJobState,
    /// Epoch ms when started.
    pub started_at: i64,
    /// Epoch ms when ended, if finished.
    pub ended_at: Option<i64>,
    /// Child process id while running (cleared once reaped).
    pub pid: Option<u32>,
    /// Exit code if exited.
    pub exit_code: Option<i32>,
    /// Terminating signal name if any (`"SIGTERM"`, `"SIGKILL"`, ...).
    pub signal: Option<String>,
    /// Total output bytes written so far.
    pub output_bytes: usize,
    /// First byte offset still retained on disk.
    pub oldest_kept_byte: usize,
}

/// Input to start a design job.
#[derive(Debug, Clone)]
pub struct StartDesignJobInput {
    /// Workspace id.
    pub workspace_id: String,
    /// POSIX relative app root.
    pub app_root: String,
    /// Real working directory path.
    pub cwd: String,
    /// Executable path.
    pub file: String,
    /// Command arguments.
    pub args: Vec<String>,
    /// Display command text (e.g. `"npm run dev"`).
    pub display: String,
    /// Job description.
    pub description: String,
    /// Environment map.
    pub env: BTreeMap<String, String>,
}

/// Raw log slice read from a design job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignLogRead {
    /// Decoded UTF-8 text.
    pub text: String,
    /// Starting byte offset.
    pub from: usize,
    /// Next byte offset cursor.
    pub next: usize,
    /// Total bytes emitted by this job so far.
    pub end: usize,
    /// True if `after` was before `oldest_kept_byte`.
    pub truncated: bool,
}

/// Error from `start_design`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartDesignJobError {
    /// Already running `MAX_RUNNING_DESIGN_JOBS` design jobs.
    JobLimit,
    /// Spawn, closed, empty command, or other runtime error.
    Failed(String),
}

/// Design job manager trait consumed by `DesignAppServers`.
pub trait DesignAppJobs: Send + Sync {
    /// Starts a new design job synchronously (returns job view or error).
    fn start_design(&self, input: StartDesignJobInput) -> Result<DesignJobView, StartDesignJobError>;
    /// Stops a design job and waits for it to end.
    fn stop_design(&self, job_id: &str) -> BoxFuture<'static, Option<DesignJobView>>;
    /// Returns the current view of a job.
    fn get_design(&self, job_id: &str) -> Option<DesignJobView>;
    /// Returns the bounded in-memory tail of a job.
    fn design_tail(&self, job_id: &str) -> String;
    /// Reads listening sockets for design jobs and optional attached roots (`"attach:<key>" -> pid`).
    fn design_sockets(
        &self,
        job_ids: Vec<String>,
        roots: BTreeMap<String, u32>,
    ) -> BoxFuture<'static, BTreeMap<String, JobSockets>>;
    /// Reads a slice of a design job's log starting at `after`.
    fn read_design_log(&self, job_id: &str, after: usize, max_bytes: usize) -> BoxFuture<'static, DesignLogRead>;
}

// ── Helpers: sanitization, signal naming, UTF-8 boundaries, private logs ────

/// Flattens control characters, collapses whitespace, and caps to `max` chars (`oneLine`).
fn one_line(value: &str, max: usize) -> String {
    let flattened: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    flattened.chars().take(max).collect()
}

/// Maps a Unix signal number to its canonical POSIX name (e.g. `15 -> "SIGTERM"`).
pub fn posix_signal_name(sig: i32) -> String {
    match sig {
        1 => "SIGHUP".to_owned(),
        2 => "SIGINT".to_owned(),
        3 => "SIGQUIT".to_owned(),
        4 => "SIGILL".to_owned(),
        5 => "SIGTRAP".to_owned(),
        6 => "SIGABRT".to_owned(),
        8 => "SIGFPE".to_owned(),
        9 => "SIGKILL".to_owned(),
        11 => "SIGSEGV".to_owned(),
        13 => "SIGPIPE".to_owned(),
        14 => "SIGALRM".to_owned(),
        15 => "SIGTERM".to_owned(),
        #[cfg(target_os = "macos")]
        10 => "SIGBUS".to_owned(),
        #[cfg(target_os = "macos")]
        30 => "SIGUSR1".to_owned(),
        #[cfg(target_os = "macos")]
        31 => "SIGUSR2".to_owned(),
        #[cfg(target_os = "linux")]
        7 => "SIGBUS".to_owned(),
        #[cfg(target_os = "linux")]
        10 => "SIGUSR1".to_owned(),
        #[cfg(target_os = "linux")]
        12 => "SIGUSR2".to_owned(),
        other => format!("SIG{other}"),
    }
}

/// Number of leading UTF-8 continuation bytes (`10xxxxxx`) at the start of `bytes` (at most 3).
fn leading_continuation_bytes(bytes: &[u8]) -> usize {
    let mut n = 0usize;
    while n < bytes.len() && n < 3 && (bytes[n] & 0b1100_0000) == 0b1000_0000 {
        n += 1;
    }
    n
}

/// Number of bytes forming an incomplete trailing UTF-8 sequence at the end of `bytes`.
fn incomplete_trailing_bytes(bytes: &[u8]) -> usize {
    let len = bytes.len();
    if len == 0 {
        return 0;
    }
    // Walk back at most 3 bytes to find the start byte of the final character.
    let mut start = len - 1;
    let floor = len.saturating_sub(4);
    while start > floor && (bytes[start] & 0b1100_0000) == 0b1000_0000 {
        start -= 1;
    }
    let first = bytes[start];
    let expected = if (first & 0b1000_0000) == 0 {
        1
    } else if (first & 0b1110_0000) == 0b1100_0000 {
        2
    } else if (first & 0b1111_0000) == 0b1110_0000 {
        3
    } else if (first & 0b1111_1000) == 0b1111_0000 {
        4
    } else {
        // Standalone continuation or invalid lead byte: not a valid incomplete multi-byte prefix.
        return 0;
    };
    let have = len - start;
    if have < expected { have } else { 0 }
}

/// Strips NUL bytes and raw control characters (preserving `\n`, `\r`, `\t`) from tail text.
fn sanitize_output_text(text: &str) -> String {
    text.chars()
        .filter(|&c| {
            let code = c as u32;
            c == '\n' || c == '\r' || c == '\t' || !(code < 0x20 || code == 0x7f)
        })
        .collect()
}

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let meta = std::fs::symlink_metadata(dir)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Log directory must be a real directory, not a symlink.",
            ));
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

fn open_private_log_append(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true).write(true);
    #[cfg(unix)]
    {
        opts.mode(0o600).custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Log path is not a regular file."));
    }
    Ok(file)
}

fn new_design_job_id() -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("job_{}", &hex[..8])
}

// ── PID-safe process identity and signaling (B2 & B4) ───────────────────────

/// Reads the `lstart + comm` identity of `pid` using canonical `process_table`.
fn read_pid_ident(pid: u32) -> Option<String> {
    let rows = process_table(&default_socket_reader_deps(), true).ok()?;
    rows.into_iter().find(|r| r.pid == pid).and_then(|r| r.ident)
}

/// Checks whether `pid` is verified to still belong to this job: either its `lstart + comm`
/// identity matches `expected_ident`, OR its environment carries `AIDEN_BACKGROUND_JOB=<job_id>`.
fn verify_pid_belongs_to_job(pid: u32, expected_ident: Option<&str>, job_id: &str) -> bool {
    if pid <= 1 || pid == std::process::id() {
        return false;
    }
    if let Some(expected) = expected_ident
        && read_pid_ident(pid).as_deref() == Some(expected)
    {
        return true;
    }
    let prefix = format!("{BACKGROUND_JOB_MARKER}={job_id}");
    match process_environment_marks(&[pid], &prefix, &default_socket_reader_deps()) {
        EnvironmentMarks::Ok { marked, .. } => marked.contains(&pid),
        EnvironmentMarks::Err { .. } => false,
    }
}

/// Finds all live PIDs carrying `AIDEN_BACKGROUND_JOB=<job_id>` using canonical fail-closed
/// `process_table` + `process_environment_marks` (drops environments immediately after matching).
fn find_marked_pids_sync(job_id: &str) -> Vec<u32> {
    let deps = default_socket_reader_deps();
    let Ok(rows) = process_table(&deps, false) else {
        return Vec::new();
    };
    let self_pid = std::process::id();
    let candidates: Vec<u32> = rows.iter().map(|r| r.pid).filter(|&p| p > 1 && p != self_pid).collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    let prefix = format!("{BACKGROUND_JOB_MARKER}={job_id}");
    match process_environment_marks(&candidates, &prefix, &deps) {
        EnvironmentMarks::Ok { marked, .. } => marked.into_iter().collect(),
        EnvironmentMarks::Err { .. } => Vec::new(),
    }
}

/// Collects stray descendants of `pgid` (outside the process group) before signaling.
fn find_design_strays_sync(pgid: u32) -> Vec<u32> {
    let deps = default_socket_reader_deps();
    let Ok(rows) = process_table(&deps, false) else {
        return Vec::new();
    };
    let self_pid = std::process::id();
    let pgid_by_pid: BTreeMap<u32, u32> = rows.iter().map(|r| (r.pid, r.pgid)).collect();
    job_process_tree(&rows, pgid)
        .into_iter()
        .filter(|&pid| pid > 1 && pid != self_pid && pgid_by_pid.get(&pid).copied() != Some(pgid))
        .collect()
}

#[cfg(unix)]
fn signal_pid_raw(pid: u32, sig: rustix::process::Signal) -> Result<(), rustix::io::Errno> {
    let raw = i32::try_from(pid).map_err(|_| rustix::io::Errno::INVAL)?;
    let Some(typed) = rustix::process::Pid::from_raw(raw) else {
        return Err(rustix::io::Errno::INVAL);
    };
    rustix::process::kill_process(typed, sig)
}

#[cfg(unix)]
fn signal_group_raw(pgid: u32, sig: rustix::process::Signal) -> Result<(), rustix::io::Errno> {
    let raw = i32::try_from(pgid).map_err(|_| rustix::io::Errno::INVAL)?;
    let Some(typed) = rustix::process::Pid::from_raw(raw) else {
        return Err(rustix::io::Errno::INVAL);
    };
    rustix::process::kill_process_group(typed, sig)
}

/// Checks if a process group currently has any live member verified to belong to `job_id`
/// (either matching `expected_ident` or carrying `AIDEN_BACKGROUND_JOB=<job_id>`).
fn group_has_verified_members(pgid: u32, expected_ident: Option<&str>, job_id: &str) -> bool {
    let deps = default_socket_reader_deps();
    let Ok(rows) = process_table(&deps, true) else {
        return false;
    };
    let members: Vec<&ProcessRow> = rows.iter().filter(|r| r.pgid == pgid && r.pid > 1).collect();
    if members.is_empty() {
        return false;
    }
    if let Some(expected) = expected_ident
        && members.iter().any(|r| r.pid == pgid && r.ident.as_deref() == Some(expected))
    {
        return true;
    }
    let pids: Vec<u32> = members.iter().map(|r| r.pid).collect();
    let prefix = format!("{BACKGROUND_JOB_MARKER}={job_id}");
    match process_environment_marks(&pids, &prefix, &deps) {
        EnvironmentMarks::Ok { marked, .. } => !marked.is_empty(),
        EnvironmentMarks::Err { .. } => false,
    }
}

/// Signals a job safely following exact TS order + identity verification (B2):
/// 1. If `live_pid` is still present (not yet reaped) and the process group has verified members:
///    signal the process group (`-pgid`).
/// 2. Only if the group signal fails with `ESRCH`/`EPERM`, verify bare `pid` identity (`lstart + comm`
///    or job marker) and signal `pid`.
/// 3. Signal any pre-collected strays whose identity still carries our job marker.
/// 4. Sweep any remaining descendants carrying `AIDEN_BACKGROUND_JOB=<job_id>`.
#[cfg(unix)]
fn signal_job_safely_sync(
    live_pid: Option<u32>,
    expected_ident: Option<&str>,
    job_id: &str,
    strays: &[u32],
    sig: rustix::process::Signal,
) {
    let self_pid = std::process::id();
    if let Some(pid) = live_pid
        && pid > 1
        && pid != self_pid
    {
        if group_has_verified_members(pid, expected_ident, job_id) {
            if let Err(err) = signal_group_raw(pid, sig)
                && matches!(err, rustix::io::Errno::SRCH | rustix::io::Errno::PERM)
                && verify_pid_belongs_to_job(pid, expected_ident, job_id)
            {
                let _ = signal_pid_raw(pid, sig).ok();
            }
        } else if verify_pid_belongs_to_job(pid, expected_ident, job_id) {
            let _ = signal_pid_raw(pid, sig).ok();
        }
    }
    let mut signaled: HashSet<u32> = HashSet::new();
    for &stray in strays {
        if stray > 1 && stray != self_pid && verify_pid_belongs_to_job(stray, None, job_id) && signaled.insert(stray) {
            let _ = signal_pid_raw(stray, sig).ok();
        }
    }
    for mpid in find_marked_pids_sync(job_id) {
        if mpid > 1 && mpid != self_pid && signaled.insert(mpid) {
            let _ = signal_pid_raw(mpid, sig).ok();
        }
    }
}

/// Checks if a process is currently alive (`rustix::process::test_kill_process`).
pub async fn pid_alive_async(pid: u32) -> bool {
    if pid <= 1 {
        return false;
    }
    #[cfg(unix)]
    {
        let Ok(raw) = i32::try_from(pid) else {
            return false;
        };
        let Some(typed) = rustix::process::Pid::from_raw(raw) else {
            return false;
        };
        match rustix::process::test_kill_process(typed) {
            Ok(()) => true,
            Err(err) => err == rustix::io::Errno::PERM,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// How long launch waits for a crashed run's server to end politely before forcing it.
const RECOVERY_GRACE_MS: u64 = 500;

// ── RealBackgroundJobs ──────────────────────────────────────────────────────

type JobChangeListener = Arc<dyn Fn(DesignJobView) + Send + Sync>;

/// Options for `RealBackgroundJobs`.
pub struct RealBackgroundJobsOptions {
    /// Private per-app user data directory (holds `background-jobs/running.json` and `logs/`).
    pub app_data_dir: PathBuf,
    /// Optional explicit log directory override (defaults to `<app_data_dir>/logs`).
    pub log_dir: Option<PathBuf>,
    /// Grace window between SIGTERM and SIGKILL in milliseconds.
    pub stop_grace_ms: u64,
    /// Rotation threshold in bytes per log file.
    pub design_log_rotate_bytes: usize,
}

impl RealBackgroundJobsOptions {
    /// Creates options rooted at `app_data_dir` (never `/tmp`).
    pub fn in_app_data(app_data_dir: impl Into<PathBuf>) -> Self {
        Self {
            app_data_dir: app_data_dir.into(),
            log_dir: None,
            stop_grace_ms: 4_000,
            design_log_rotate_bytes: DESIGN_JOB_LOG_ROTATE_BYTES,
        }
    }

    fn resolved_log_dir(&self) -> PathBuf {
        self.log_dir.clone().unwrap_or_else(|| self.app_data_dir.join("logs"))
    }
}

struct LiveJob {
    view: DesignJobView,
    /// Live pid while child is un-reaped; cleared immediately once `child.wait()` returns.
    live_pid: Option<u32>,
    /// Verified `lstart + comm` process identity captured after spawn.
    live_ident: Option<String>,
    /// OS `lstart` timestamp persisted in `running.json` for crash recovery.
    process_start: Option<String>,
    tail_bytes: VecDeque<u8>,
    log_file: Option<File>,
    log_current: PathBuf,
    log_prev: PathBuf,
    prev_start: usize,
    prev_len: usize,
    curr_start: usize,
    curr_len: usize,
    stopping: bool,
    exited: Arc<Notify>,
}

struct JobsState {
    closed: bool,
    jobs: IndexMap<String, LiveJob>,
}

/// Real process-spawning `DesignAppJobs` implementation for macOS/Linux.
pub struct RealBackgroundJobs {
    app_data_dir: PathBuf,
    log_dir: PathBuf,
    stop_grace_ms: u64,
    rotate_bytes: usize,
    clock: Arc<dyn Clock>,
    state: Arc<Mutex<JobsState>>,
    listeners: Arc<Mutex<Vec<(u64, JobChangeListener)>>>,
    next_listener_id: Arc<Mutex<u64>>,
    max_running: usize,
    job_sockets: JobSocketsLook,
    other_groups: OnceLock<RunningGroups>,
}

/// The process groups of the profile's other running jobs.
pub type RunningGroups = Arc<dyn Fn() -> Vec<u32> + Send + Sync>;

/// `jobSockets`: every job's and attach root's listening sockets, from one look for all of them.
pub type JobSocketsLook =
    Arc<dyn Fn(&BTreeMap<String, u32>, Option<&BTreeMap<String, u32>>) -> BTreeMap<String, JobSockets> + Send + Sync>;

impl RealBackgroundJobs {
    /// Creates a new `RealBackgroundJobs` manager rooted at `options.app_data_dir`.
    pub fn new(options: RealBackgroundJobsOptions) -> Self {
        let log_dir = options.resolved_log_dir();
        let _ = ensure_private_dir(&log_dir).ok();
        Self {
            app_data_dir: options.app_data_dir,
            log_dir,
            stop_grace_ms: options.stop_grace_ms,
            rotate_bytes: options.design_log_rotate_bytes.max(1024),
            clock: Arc::new(SystemClock::new()),
            state: Arc::new(Mutex::new(JobsState { closed: false, jobs: IndexMap::new() })),
            listeners: Arc::new(Mutex::new(Vec::new())),
            next_listener_id: Arc::new(Mutex::new(1)),
            max_running: MAX_RUNNING_DESIGN_JOBS,
            job_sockets: Arc::new(|groups, roots| read_job_sockets(groups, &default_socket_reader_deps(), roots)),
            other_groups: OnceLock::new(),
        }
    }

    /// `maxRunningDesign`.
    pub fn with_max_running(mut self, max_running: usize) -> Self {
        self.max_running = max_running;
        self
    }

    /// `jobSockets`.
    pub fn with_job_sockets(mut self, job_sockets: JobSocketsLook) -> Self {
        self.job_sockets = job_sockets;
        self
    }

    /// Reaps the design jobs a crashed run left in `<app_data_dir>/background-jobs/running.json`,
    /// wherever their processes are now; returns the entries whose end could not be confirmed. Chat
    /// jobs and checks in the same ledger are their own registry's to reap.
    pub fn recover(&self) -> Vec<RunningJobEntry> {
        self.reap().survivors
    }

    /// [`Self::recover`], as how many jobs were stopped (`reapPreviousLaunch`).
    pub fn reap_previous_launch(&self) -> usize {
        self.reap().stopped
    }

    fn reap(&self) -> ReapedJobs {
        let own: HashSet<String> =
            self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).jobs.keys().cloned().collect();
        let grace = Duration::from_millis(self.stop_grace_ms.min(RECOVERY_GRACE_MS));
        reap_running_jobs(&self.app_data_dir, &ProcessLookups::default(), grace, |entry| {
            entry.design && !own.contains(&entry.id)
        })
    }

    /// `stopWorkspace`: stops every design job serving the workspace's folder.
    pub async fn stop_workspace(&self, workspace_id: &str) -> Result<(), String> {
        self.stop_all(|view| view.workspace_id == workspace_id).await;
        if self.list_design(workspace_id).iter().any(|view| view.state == DesignJobState::Running) {
            return Err("Could not confirm the workspace’s background jobs stopped. Try again.".to_owned());
        }
        Ok(())
    }

    /// Stops the running jobs `pick` accepts, all at once.
    async fn stop_all(&self, pick: impl Fn(&DesignJobView) -> bool) {
        let running: Vec<String> = {
            let guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .jobs
                .values()
                .filter(|j| j.view.state == DesignJobState::Running && pick(&j.view))
                .map(|j| j.view.id.clone())
                .collect()
        };
        let mut stopping = tokio::task::JoinSet::new();
        for id in &running {
            stopping.spawn(self.stop_design(id));
        }
        while stopping.join_next().await.is_some() {}
    }

    /// Registers a job-change listener; returns an unsubscribe closure.
    pub fn on_design_change(
        &self,
        listener: impl Fn(DesignJobView) + Send + Sync + 'static,
    ) -> Box<dyn FnOnce() + Send> {
        let id = {
            let mut next = self.next_listener_id.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = *next;
            *next = next.saturating_add(1);
            id
        };
        self.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((id, Arc::new(listener)));
        let listeners = Arc::clone(&self.listeners);
        Box::new(move || {
            listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|(existing, _)| *existing != id);
        })
    }

    /// Lists design jobs belonging to `workspace_id`, newest first.
    pub fn list_design(&self, workspace_id: &str) -> Vec<DesignJobView> {
        let guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut list: Vec<(usize, DesignJobView)> = guard
            .jobs
            .values()
            .enumerate()
            .filter(|(_, j)| j.view.workspace_id == workspace_id)
            .map(|(idx, j)| (idx, j.view.clone()))
            .collect();
        list.sort_by(|(idx_a, a), (idx_b, b)| b.started_at.cmp(&a.started_at).then_with(|| idx_b.cmp(idx_a)));
        list.into_iter().map(|(_, v)| v).collect()
    }

    /// Counts the chat's running jobs as Aiden's own in [`Self::owned_pids`].
    pub fn own_groups_of(&self, groups: RunningGroups) {
        let _ = self.other_groups.set(groups).ok();
    }

    /// `ownedPids`: every process in a running job's tree, design, chat and adopted alike, from
    /// rows the caller already read (for `RealDesignAppAttach`).
    pub fn owned_pids(&self, rows: &[ProcessRow]) -> HashSet<u32> {
        let mut groups: Vec<u32> = {
            let guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.jobs.values().filter(|j| j.view.state == DesignJobState::Running).filter_map(|j| j.live_pid).collect()
        };
        groups.extend(self.other_groups.get().map(|others| others()).unwrap_or_default());
        groups.into_iter().flat_map(|group| job_process_tree(rows, group)).collect()
    }

    /// Marks the manager closed (refusing new starts) and stops all running design jobs.
    pub async fn shutdown(&self) {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).closed = true;
        self.stop_all(|_| true).await;
    }

    fn emit_change(listeners: &Arc<Mutex<Vec<(u64, JobChangeListener)>>>, view: DesignJobView) {
        let snapshot: Vec<JobChangeListener> = listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(_, cb)| Arc::clone(cb))
            .collect();
        for cb in snapshot {
            cb(view.clone());
        }
    }

    fn persist_running_record(app_data_dir: &Path, state: &JobsState) {
        let written = update_running_jobs(app_data_dir, |entries| {
            // Remove all entries belonging to jobs tracked by this manager, then re-add running ones.
            entries.retain(|e| !state.jobs.contains_key(&e.id));
            entries.extend(state.jobs.values().filter(|job| job.view.state == DesignJobState::Running).filter_map(
                |job| {
                    Some(RunningJobEntry {
                        id: job.view.id.clone(),
                        pid: job.live_pid?,
                        process_start: job.process_start.clone(),
                        check: None,
                        design: true,
                    })
                },
            ));
        });
        let _ = written.ok();
    }

    /// Forgets the oldest finished jobs past [`MAX_FINISHED_DESIGN_JOBS`], with their logs; design
    /// mode hears about each.
    fn prune_finished(state: &mut JobsState) -> Vec<DesignJobView> {
        let mut finished: Vec<(i64, String)> = state
            .jobs
            .values()
            .filter(|j| j.view.state != DesignJobState::Running)
            .map(|j| (j.view.ended_at.unwrap_or_default(), j.view.id.clone()))
            .collect();
        finished.sort_by_key(|(ended_at, _)| *ended_at);
        let extra = finished.len().saturating_sub(MAX_FINISHED_DESIGN_JOBS);
        let mut forgotten = Vec::new();
        for (_, id) in finished.into_iter().take(extra) {
            if let Some(job) = state.jobs.shift_remove(&id) {
                let _ = std::fs::remove_file(&job.log_current).ok();
                let _ = std::fs::remove_file(&job.log_prev).ok();
                forgotten.push(job.view);
            }
        }
        forgotten
    }

    fn append_output(state_arc: &Arc<Mutex<JobsState>>, rotate_bytes: usize, job_id: &str, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        let mut guard = state_arc.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(job) = guard.jobs.get_mut(job_id) else {
            return;
        };
        if job.curr_len > 0 && job.curr_len.saturating_add(chunk.len()) > rotate_bytes {
            job.log_file = None;
            let _ = std::fs::remove_file(&job.log_prev).ok();
            if std::fs::rename(&job.log_current, &job.log_prev).is_ok() {
                job.prev_start = job.curr_start;
                job.prev_len = job.curr_len;
                job.curr_start = job.view.output_bytes;
                job.curr_len = 0;
                job.view.oldest_kept_byte = job.prev_start;
            }
        }
        if job.log_file.is_none() {
            job.log_file = open_private_log_append(&job.log_current).ok();
        }
        if let Some(ref mut f) = job.log_file {
            let _ = f.write_all(chunk).ok();
        }
        job.curr_len = job.curr_len.saturating_add(chunk.len());
        job.view.output_bytes = job.view.output_bytes.saturating_add(chunk.len());

        let cap = JOB_TAIL_CHARS * 4;
        if chunk.len() >= cap {
            job.tail_bytes.clear();
            job.tail_bytes.extend(&chunk[chunk.len() - cap..]);
        } else {
            let overflow = job.tail_bytes.len().saturating_add(chunk.len()).saturating_sub(cap);
            if overflow > 0 {
                job.tail_bytes.drain(..overflow);
            }
            job.tail_bytes.extend(chunk);
        }
    }
}

impl DesignAppJobs for RealBackgroundJobs {
    fn start_design(&self, input: StartDesignJobInput) -> Result<DesignJobView, StartDesignJobError> {
        let display = one_line(&input.display, MAX_JOB_COMMAND_CHARS);
        if input.file.trim().is_empty() || display.is_empty() {
            return Err(StartDesignJobError::Failed("Give the command to run.".to_owned()));
        }
        let description = one_line(&input.description, MAX_JOB_DESCRIPTION_CHARS);

        if let Err(err) = ensure_private_dir(&self.log_dir) {
            return Err(StartDesignJobError::Failed(format!("Could not prepare log directory: {err}")));
        }

        let job_id = new_design_job_id();
        let log_current = self.log_dir.join(format!("{job_id}.log"));
        let log_prev = self.log_dir.join(format!("{job_id}.1.log"));
        let log_file = open_private_log_append(&log_current)
            .map_err(|err| StartDesignJobError::Failed(format!("Could not open job log: {err}")))?;

        let started_at = self.clock.now_ms();
        let exited = Arc::new(Notify::new());

        // Atomically check `closed` + `MAX_RUNNING_DESIGN_JOBS` and reserve the slot under one lock.
        {
            let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.closed {
                return Err(StartDesignJobError::Failed(
                    "Aiden is closing; background jobs cannot start now.".to_owned(),
                ));
            }
            let running = guard.jobs.values().filter(|j| j.view.state == DesignJobState::Running).count();
            if running >= self.max_running {
                return Err(StartDesignJobError::JobLimit);
            }
            let placeholder_view = DesignJobView {
                id: job_id.clone(),
                workspace_id: input.workspace_id.clone(),
                app_root: input.app_root.clone(),
                command: display.clone(),
                description: description.clone(),
                state: DesignJobState::Running,
                started_at,
                ended_at: None,
                pid: None,
                exit_code: None,
                signal: None,
                output_bytes: 0,
                oldest_kept_byte: 0,
            };
            guard.jobs.insert(
                job_id.clone(),
                LiveJob {
                    view: placeholder_view,
                    live_pid: None,
                    live_ident: None,
                    process_start: None,
                    tail_bytes: VecDeque::new(),
                    log_file: Some(log_file),
                    log_current,
                    log_prev,
                    prev_start: 0,
                    prev_len: 0,
                    curr_start: 0,
                    curr_len: 0,
                    stopping: false,
                    exited: Arc::clone(&exited),
                },
            );
        }

        let mut cmd = Command::new(&input.file);
        cmd.args(&input.args)
            .current_dir(&input.cwd)
            .env_clear()
            .envs(&input.env)
            .env(BACKGROUND_JOB_MARKER, &job_id)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let spawn_result = spawn_lock::with_spawn_lock(|| cmd.spawn());
        let mut child = match spawn_result {
            Ok(child) => child,
            Err(err) => {
                let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.jobs.shift_remove(&job_id);
                return Err(StartDesignJobError::Failed(format!("spawn failed: {err}")));
            }
        };

        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let view = {
            let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(job) = guard.jobs.get_mut(&job_id) {
                job.live_pid = pid;
                job.view.pid = pid;
                let v = job.view.clone();
                Self::persist_running_record(&self.app_data_dir, &guard);
                v
            } else {
                DesignJobView {
                    id: job_id.clone(),
                    workspace_id: input.workspace_id,
                    app_root: input.app_root,
                    command: display,
                    description,
                    state: DesignJobState::Running,
                    started_at,
                    ended_at: None,
                    pid,
                    exit_code: None,
                    signal: None,
                    output_bytes: 0,
                    oldest_kept_byte: 0,
                }
            }
        };

        // Emit start-change event (matching TS `this.options.onDesignChange?.(designView(record))`).
        Self::emit_change(&self.listeners, view.clone());

        let state_arc = Arc::clone(&self.state);
        let listeners_arc = Arc::clone(&self.listeners);
        let app_data_dir = self.app_data_dir.clone();
        let clock = Arc::clone(&self.clock);
        let rotate_bytes = self.rotate_bytes;
        let stop_grace_ms = self.stop_grace_ms;

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            // Capture process identity (`lstart + comm`) and `process_start` asynchronously for crash recovery & PID-safe signaling.
            if let Some(child_pid) = pid {
                let state_id = Arc::clone(&state_arc);
                let data_id = app_data_dir.clone();
                let jid = job_id.clone();
                handle.spawn(async move {
                    let (ident, start) =
                        tokio::task::spawn_blocking(move || (read_pid_ident(child_pid), process_start_time(child_pid)))
                            .await
                            .unwrap_or((None, None));
                    let mut guard = state_id.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(job) = guard.jobs.get_mut(&jid)
                        && job.view.state == DesignJobState::Running
                        && job.live_pid == Some(child_pid)
                    {
                        job.live_ident = ident;
                        job.process_start = start;
                        RealBackgroundJobs::persist_running_record(&data_id, &guard);
                    }
                });
            }

            let stdout_task = stdout.map(|mut out| {
                let state_r = Arc::clone(&state_arc);
                let id_r = job_id.clone();
                handle.spawn(async move {
                    let mut buf = vec![0u8; 65_536];
                    loop {
                        match out.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                RealBackgroundJobs::append_output(&state_r, rotate_bytes, &id_r, &buf[..n]);
                            }
                        }
                    }
                })
            });
            let stderr_task = stderr.map(|mut err| {
                let state_r = Arc::clone(&state_arc);
                let id_r = job_id.clone();
                handle.spawn(async move {
                    let mut buf = vec![0u8; 65_536];
                    loop {
                        match err.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                RealBackgroundJobs::append_output(&state_r, rotate_bytes, &id_r, &buf[..n]);
                            }
                        }
                    }
                })
            });

            let id_w = job_id.clone();
            handle.spawn(async move {
                let status = child.wait().await.ok();
                // Immediately clear live_pid once the child has been reaped so a reused PID is never signaled (B2).
                {
                    let mut guard = state_arc.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(job) = guard.jobs.get_mut(&id_w) {
                        job.live_pid = None;
                        job.live_ident = None;
                    }
                }
                if let Some(t) = stdout_task {
                    let _ = tokio::time::timeout(Duration::from_millis(500), t).await.ok();
                }
                if let Some(t) = stderr_task {
                    let _ = tokio::time::timeout(Duration::from_millis(500), t).await.ok();
                }

                // Sweep only marker-verified descendants (never signaling the reaped leader PID!).
                #[cfg(unix)]
                {
                    let id_sweep = id_w.clone();
                    let still = tokio::task::spawn_blocking(move || {
                        let marked = find_marked_pids_sync(&id_sweep);
                        if !marked.is_empty() {
                            signal_job_safely_sync(None, None, &id_sweep, &[], rustix::process::Signal::TERM);
                        }
                        marked
                    })
                    .await
                    .unwrap_or_default();
                    if !still.is_empty() {
                        tokio::time::sleep(Duration::from_millis(stop_grace_ms.min(300))).await;
                        let id_kill = id_w.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            signal_job_safely_sync(None, None, &id_kill, &[], rustix::process::Signal::KILL);
                        })
                        .await
                        .ok();
                    }
                }

                let (updated_view, forgotten) = {
                    let mut guard = state_arc.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let updated = if let Some(job) = guard.jobs.get_mut(&id_w) {
                        job.log_file = None;
                        job.view.pid = None;
                        if job.view.state == DesignJobState::Running {
                            let code = status.and_then(|s| s.code());
                            #[cfg(unix)]
                            let sig_name = {
                                use std::os::unix::process::ExitStatusExt;
                                status.and_then(|s| s.signal()).map(posix_signal_name)
                            };
                            #[cfg(not(unix))]
                            let sig_name: Option<String> = None;

                            job.view.exit_code = code;
                            job.view.signal = sig_name.clone();
                            job.view.ended_at = Some(clock.now_ms());
                            job.view.state = if job.stopping {
                                DesignJobState::Stopped
                            } else if code == Some(0) && sig_name.is_none() {
                                DesignJobState::Exited
                            } else {
                                DesignJobState::Failed
                            };
                        }
                        Some(job.view.clone())
                    } else {
                        None
                    };
                    RealBackgroundJobs::persist_running_record(&app_data_dir, &guard);
                    (updated, RealBackgroundJobs::prune_finished(&mut guard))
                };
                exited.notify_waiters();
                for v in updated_view.into_iter().chain(forgotten) {
                    RealBackgroundJobs::emit_change(&listeners_arc, v);
                }
            });
        }

        Ok(view)
    }

    fn stop_design(&self, job_id: &str) -> BoxFuture<'static, Option<DesignJobView>> {
        let state = Arc::clone(&self.state);
        let listeners = Arc::clone(&self.listeners);
        let app_data_dir = self.app_data_dir.clone();
        let clock = Arc::clone(&self.clock);
        let grace_ms = self.stop_grace_ms;
        let id = job_id.to_owned();
        Box::pin(async move {
            let (live_pid, live_ident, exited, already_done) = {
                let mut guard = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let job = guard.jobs.get_mut(&id)?;
                job.stopping = true;
                (
                    job.live_pid,
                    job.live_ident.clone(),
                    Arc::clone(&job.exited),
                    job.view.state != DesignJobState::Running,
                )
            };
            if already_done {
                // Only sweep marker-verified descendants; NEVER signal a reaped PID (B2).
                #[cfg(unix)]
                {
                    let id_s = id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        signal_job_safely_sync(None, None, &id_s, &[], rustix::process::Signal::KILL);
                    })
                    .await
                    .ok();
                }
                return state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .jobs
                    .get(&id)
                    .map(|j| j.view.clone());
            }

            // Collect strays before signaling while parent links are still intact.
            let strays: Vec<u32> = match live_pid {
                Some(p) => tokio::task::spawn_blocking(move || find_design_strays_sync(p)).await.unwrap_or_default(),
                None => Vec::new(),
            };

            #[cfg(unix)]
            {
                let id_t = id.clone();
                let ident_t = live_ident.clone();
                let strays_t = strays.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    signal_job_safely_sync(
                        live_pid,
                        ident_t.as_deref(),
                        &id_t,
                        &strays_t,
                        rustix::process::Signal::TERM,
                    );
                })
                .await
                .ok();
            }

            let deadline = tokio::time::Instant::now() + Duration::from_millis(grace_ms);
            loop {
                let (is_running, cur_pid, cur_ident) = {
                    let guard = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    match guard.jobs.get(&id) {
                        Some(j) => (j.view.state == DesignJobState::Running, j.live_pid, j.live_ident.clone()),
                        None => (false, None, None),
                    }
                };
                let id_chk = id.clone();
                let marked_left = tokio::task::spawn_blocking(move || !find_marked_pids_sync(&id_chk).is_empty())
                    .await
                    .unwrap_or(false);
                let group_alive = match cur_pid {
                    Some(p) => {
                        let id_g = id.clone();
                        let ident_g = cur_ident.clone();
                        tokio::task::spawn_blocking(move || group_has_verified_members(p, ident_g.as_deref(), &id_g))
                            .await
                            .unwrap_or(false)
                    }
                    None => false,
                };
                if !is_running && !marked_left && !group_alive {
                    break;
                }
                if tokio::time::Instant::now() >= deadline {
                    #[cfg(unix)]
                    {
                        let id_k = id.clone();
                        let strays_k = strays.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            signal_job_safely_sync(
                                cur_pid,
                                cur_ident.as_deref(),
                                &id_k,
                                &strays_k,
                                rustix::process::Signal::KILL,
                            );
                        })
                        .await
                        .ok();
                    }
                    let _ = tokio::time::timeout(Duration::from_millis(500), exited.notified()).await.ok();
                    break;
                }
                tokio::select! {
                    () = exited.notified() => {}
                    () = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }

            // Final SIGKILL sweep strictly on still-verified PIDs / marker-matched descendants.
            #[cfg(unix)]
            {
                let (cur_pid, cur_ident) = {
                    let guard = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.jobs.get(&id).map(|j| (j.live_pid, j.live_ident.clone())).unwrap_or((None, None))
                };
                let id_k = id.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    signal_job_safely_sync(
                        cur_pid,
                        cur_ident.as_deref(),
                        &id_k,
                        &strays,
                        rustix::process::Signal::KILL,
                    );
                })
                .await
                .ok();
            }

            let (final_view, forgotten) = {
                let mut guard = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let updated = if let Some(job) = guard.jobs.get_mut(&id) {
                    if job.view.state == DesignJobState::Running {
                        job.view.state = DesignJobState::Stopped;
                        job.view.ended_at = Some(clock.now_ms());
                        job.view.pid = None;
                        job.live_pid = None;
                        job.live_ident = None;
                        job.log_file = None;
                    }
                    Some(job.view.clone())
                } else {
                    None
                };
                RealBackgroundJobs::persist_running_record(&app_data_dir, &guard);
                (updated, RealBackgroundJobs::prune_finished(&mut guard))
            };
            for v in final_view.iter().cloned().chain(forgotten) {
                RealBackgroundJobs::emit_change(&listeners, v);
            }
            final_view
        })
    }

    fn get_design(&self, job_id: &str) -> Option<DesignJobView> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).jobs.get(job_id).map(|j| j.view.clone())
    }

    fn design_tail(&self, job_id: &str) -> String {
        let bytes: Vec<u8> = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .jobs
            .get(job_id)
            .map(|j| j.tail_bytes.iter().copied().collect())
            .unwrap_or_default();
        let skip = leading_continuation_bytes(&bytes);
        let text = String::from_utf8_lossy(&bytes[skip..]);
        let clean = sanitize_output_text(&text);
        let char_count = clean.chars().count();
        if char_count > JOB_TAIL_CHARS {
            let drop_chars = char_count - JOB_TAIL_CHARS;
            if let Some((byte_idx, _)) = clean.char_indices().nth(drop_chars) {
                return clean[byte_idx..].to_owned();
            }
        }
        clean
    }

    fn design_sockets(
        &self,
        job_ids: Vec<String>,
        roots: BTreeMap<String, u32>,
    ) -> BoxFuture<'static, BTreeMap<String, JobSockets>> {
        let state = Arc::clone(&self.state);
        let look = Arc::clone(&self.job_sockets);
        Box::pin(async move {
            let mut results: BTreeMap<String, JobSockets> = BTreeMap::new();
            let mut groups: BTreeMap<String, u32> = BTreeMap::new();
            {
                let guard = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                for job_id in &job_ids {
                    match guard.jobs.get(job_id) {
                        Some(job) if job.view.state == DesignJobState::Running => match job.live_pid {
                            Some(pid) => {
                                groups.insert(job_id.clone(), pid);
                            }
                            None => {
                                results.insert(
                                    job_id.clone(),
                                    JobSockets::Err { reason: "not running".to_owned(), rows: None },
                                );
                            }
                        },
                        _ => {
                            results.insert(
                                job_id.clone(),
                                JobSockets::Err { reason: "not running".to_owned(), rows: None },
                            );
                        }
                    }
                }
            }

            if !groups.is_empty() || !roots.is_empty() {
                let groups_read = groups.clone();
                let roots_read = roots.clone();
                let read = tokio::task::spawn_blocking(move || {
                    look(&groups_read, (!roots_read.is_empty()).then_some(&roots_read))
                })
                .await
                .unwrap_or_default();

                for key in groups.keys().chain(roots.keys()) {
                    let entry = read
                        .get(key)
                        .cloned()
                        .unwrap_or_else(|| JobSockets::Err { reason: "not read".to_owned(), rows: None });
                    results.insert(key.clone(), entry);
                }
            }
            results
        })
    }

    fn read_design_log(&self, job_id: &str, after: usize, max_bytes: usize) -> BoxFuture<'static, DesignLogRead> {
        let info = {
            let guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.jobs.get(job_id).map(|j| {
                (
                    j.log_prev.clone(),
                    j.log_current.clone(),
                    j.prev_start,
                    j.prev_len,
                    j.curr_start,
                    j.curr_len,
                    j.view.output_bytes,
                    j.view.oldest_kept_byte,
                    j.view.state == DesignJobState::Running,
                )
            })
        };
        Box::pin(async move {
            let Some((log_prev, log_curr, prev_start, prev_len, curr_start, curr_len, end, oldest, is_running)) = info
            else {
                return DesignLogRead { text: String::new(), from: 0, next: 0, end: 0, truncated: false };
            };
            let truncated = after < oldest;
            let from = after.max(oldest).min(end);
            if max_bytes == 0 || from >= end {
                return DesignLogRead { text: String::new(), from, next: from, end, truncated };
            }
            let want_total = max_bytes.min(end - from);
            tokio::task::spawn_blocking(move || {
                let mut want = want_total;
                let mut bytes = Vec::with_capacity(want);
                let mut cursor = from;

                // Read from rotated previous file if cursor falls in it (opened with O_NOFOLLOW).
                if prev_len > 0 && cursor < prev_start.saturating_add(prev_len) && want > 0 {
                    let offset = cursor.saturating_sub(prev_start);
                    let avail = prev_start.saturating_add(prev_len).saturating_sub(cursor);
                    let take = want.min(avail);
                    if let Ok(mut f) = open_no_follow(&log_prev)
                        && f.seek(SeekFrom::Start(offset as u64)).is_ok()
                    {
                        let mut buf = vec![0u8; take];
                        if let Ok(n) = f.read(&mut buf) {
                            bytes.extend_from_slice(&buf[..n]);
                            cursor = cursor.saturating_add(n);
                            want = want.saturating_sub(n);
                        }
                    }
                }
                // Read from current log file (opened with O_NOFOLLOW).
                if curr_len > 0 && cursor >= curr_start && cursor < curr_start.saturating_add(curr_len) && want > 0 {
                    let offset = cursor.saturating_sub(curr_start);
                    let avail = curr_start.saturating_add(curr_len).saturating_sub(cursor);
                    let take = want.min(avail);
                    if let Ok(mut f) = open_no_follow(&log_curr)
                        && f.seek(SeekFrom::Start(offset as u64)).is_ok()
                    {
                        let mut buf = vec![0u8; take];
                        if let Ok(n) = f.read(&mut buf) {
                            bytes.extend_from_slice(&buf[..n]);
                            cursor = cursor.saturating_add(n);
                        }
                    }
                }

                // UTF-8 chunk boundary alignment matching TS `background-jobs.ts:911-921`.
                let skipped = leading_continuation_bytes(&bytes);
                let mut slice = &bytes[skipped..];
                if is_running || cursor < end {
                    let cut = incomplete_trailing_bytes(slice);
                    slice = &slice[..slice.len().saturating_sub(cut)];
                    cursor = cursor.saturating_sub(cut);
                }
                let text = String::from_utf8_lossy(slice).into_owned();
                DesignLogRead { text, from: from.saturating_add(skipped), next: cursor, end, truncated }
            })
            .await
            .unwrap_or(DesignLogRead { text: String::new(), from, next: from, end, truncated })
        })
    }
}
