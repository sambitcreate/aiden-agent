//! Headless `aiden serve` lifetime, ownership, lease, control-socket client, and daemon process
//! lifecycle (ports `packages/cli/src/{serve-lifetime,serve-ownership,serve-lifecycle,daemon-control,state}.ts`).

use std::collections::{HashMap, HashSet};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock as _, EnvSnapshot, SystemClock};
use aiden_mcp::transport::{WatchHandle, list_observed_processes, watch_mcp_process_group_records};
use regex::Regex;
use rustix::fs::{FlockOperation, Mode, OFlags, fchmod, flock, fstat, open};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, getuid, kill_process, kill_process_group, test_kill_process};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::sync::Notify;
use tokio::time::{Instant, sleep, timeout};

/// Name of the serve lease directory under `<agentDir>`.
pub const SERVE_LOCK: &str = "serve.lock";
/// Name of the detached daemon log file under `<agentDir>`.
pub const SERVE_LOG: &str = "serve.log";
/// Base name of the short-lived lease serializing `serve --daemon` startups.
pub const START_LOCK: &str = "serve-start";
/// File beside `owner.json` recording live stdio MCP server process groups.
pub const MCP_GROUPS: &str = "mcp-groups.json";
/// Environment flag telling a `serve` child that `start_daemon` spawned it detached.
pub const DETACHED_SERVE_ENV: &str = "AIDEN_SERVE_DETACHED";

/// Maximum request frame size accepted by the Unix control socket (64 KiB).
pub const CONTROL_MAX_REQUEST_BYTES: usize = 65_536;
/// Maximum response frame size accepted by the control-socket client (8 MiB).
pub const CONTROL_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// Maximum simultaneous control-socket clients.
pub const CONTROL_MAX_CLIENTS: usize = 64;
/// Idle timeout for a control client before a complete frame arrives.
pub const CONTROL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum time allowed for a framed control command to finish.
pub const CONTROL_COMMAND_TIMEOUT: Duration = Duration::from_secs(610);
/// Default timeout for `stop_daemon`.
pub const DEFAULT_STOP_TIMEOUT: Duration = Duration::from_secs(15);
/// Default timeout for `start_daemon` readiness polling.
pub const DEFAULT_START_TIMEOUT: Duration = Duration::from_secs(20);

/// Allowed top-level control-socket commands.
pub const ALLOWED_DAEMON_COMMANDS: &[&str] = &["schedule", "remote", "bots", "workspace", "serve", "hooks", "apps"];

/// Phase of one `aiden serve` control-socket lifetime (`ServePhase` in `serve-lifetime.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServePhase {
    /// Services are still starting; accepted commands run.
    Starting,
    /// All services started and the server is serving normally.
    Serving,
    /// Shutdown has begun; new commands are refused and accepted ones drain.
    Draining,
}

impl ServePhase {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Serving => "serving",
            Self::Draining => "draining",
        }
    }
}

/// Control-socket lifetime state machine (`ServeLifetime` in `serve-lifetime.ts`).
///
/// Phases only move forward (`Starting -> Serving -> Draining`, or `Starting -> Draining`).
/// `Draining` is terminal: a late `mark_serving()` cannot reopen command admission.
#[derive(Clone)]
pub struct ServeLifetime {
    inner: Arc<ServeLifetimeInner>,
}

struct ServeLifetimeInner {
    phase: Mutex<ServePhase>,
    in_flight: AtomicUsize,
    settled: Notify,
}

impl Default for ServeLifetime {
    fn default() -> Self {
        Self::new()
    }
}

impl ServeLifetime {
    /// Creates a new lifetime in [`ServePhase::Starting`].
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ServeLifetimeInner {
                phase: Mutex::new(ServePhase::Starting),
                in_flight: AtomicUsize::new(0),
                settled: Notify::new(),
            }),
        }
    }

    /// Current phase.
    pub fn phase(&self) -> ServePhase {
        *self.inner.phase.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether new control commands are accepted (`phase != Draining`).
    pub fn accepts_commands(&self) -> bool {
        self.phase() != ServePhase::Draining
    }

    /// Transitions `Starting -> Serving`. No-op once `Draining`.
    pub fn mark_serving(&self) {
        let mut guard = self.inner.phase.lock().unwrap_or_else(PoisonError::into_inner);
        if *guard == ServePhase::Starting {
            *guard = ServePhase::Serving;
        }
    }

    /// Refuses new commands; already-accepted commands keep running until settled.
    pub fn begin_drain(&self) {
        let mut guard = self.inner.phase.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = ServePhase::Draining;
    }

    /// Acquires an RAII guard for one accepted in-flight command.
    pub fn track_guard(&self) -> CommandTrackGuard {
        self.inner.in_flight.fetch_add(1, Ordering::SeqCst);
        CommandTrackGuard { inner: Arc::clone(&self.inner) }
    }

    /// Spawns and tracks an accepted command future so shutdown waits until it settles,
    /// whether it succeeds, returns an error, or panics.
    pub fn track<F, T>(&self, future: F) -> tokio::task::JoinHandle<()>
    where
        F: std::future::Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        let guard = self.track_guard();
        tokio::spawn(async move {
            let _guard = guard;
            let _ = future.await;
        })
    }

    /// Number of currently tracked in-flight commands.
    pub fn in_flight_count(&self) -> usize {
        self.inner.in_flight.load(Ordering::SeqCst)
    }

    /// Resolves once no tracked command is still running.
    pub async fn settle_commands(&self) {
        loop {
            let notified = self.inner.settled.notified();
            if self.inner.in_flight.load(Ordering::SeqCst) == 0 {
                return;
            }
            notified.await;
        }
    }
}

/// RAII handle keeping a tracked command alive in [`ServeLifetime`] until dropped.
pub struct CommandTrackGuard {
    inner: Arc<ServeLifetimeInner>,
}

impl Drop for CommandTrackGuard {
    fn drop(&mut self) {
        if self.inner.in_flight.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.inner.settled.notify_waiters();
        }
    }
}

/// Classification of the process behind a serve lease PID (`ServeProcessClass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServeProcessClass {
    /// Verified `<entry> serve` daemon.
    Daemon,
    /// Live one-shot Aiden command holding the lease legitimately.
    Aiden,
    /// Inspectable and unrelated process (recycled PID).
    Foreign,
    /// Command line could not be inspected.
    Unknown,
}

/// Observation of a serve lease owner (`ServeOwnerObservation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServeOwnerObservation {
    /// Verified daemon.
    Daemon,
    /// Live Aiden command (not daemon).
    Aiden,
    /// Recycled foreign PID.
    Foreign,
    /// Uninspectable live PID.
    Unknown,
    /// PID has no process behind it.
    Gone,
}

impl From<ServeProcessClass> for ServeOwnerObservation {
    fn from(value: ServeProcessClass) -> Self {
        match value {
            ServeProcessClass::Daemon => Self::Daemon,
            ServeProcessClass::Aiden => Self::Aiden,
            ServeProcessClass::Foreign => Self::Foreign,
            ServeProcessClass::Unknown => Self::Unknown,
        }
    }
}

/// Decision at the start of `serve stop` (`ServeStopStart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServeStopStart {
    /// Send SIGTERM to the verified daemon.
    Signal,
    /// Clear stale lease artifacts without signalling.
    ClearStale,
    /// Refuse: another live Aiden command owns the lock.
    RefuseAiden,
    /// Refuse: process identity cannot be verified.
    RefuseUnverified,
}

/// Only a verified daemon is ever signalled (`decideServeStopStart`).
pub fn decide_serve_stop_start(owner: ServeOwnerObservation) -> ServeStopStart {
    match owner {
        ServeOwnerObservation::Daemon => ServeStopStart::Signal,
        ServeOwnerObservation::Gone | ServeOwnerObservation::Foreign => ServeStopStart::ClearStale,
        ServeOwnerObservation::Aiden => ServeStopStart::RefuseAiden,
        ServeOwnerObservation::Unknown => ServeStopStart::RefuseUnverified,
    }
}

/// Decision when the `serve stop` grace period ends (`ServeStopDeadline`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServeStopDeadline {
    /// Owner changed; the original daemon stopped (or was replaced).
    Stopped,
    /// PID died or became foreign; clear stale artifacts.
    ClearStale,
    /// Same owner and still verified daemon; force-stop with SIGKILL.
    Force,
    /// PID is alive and still our lock, but cannot be confirmed as the daemon.
    Unconfirmed,
}

/// Grace-period deadline decision (`decideServeStopDeadline`).
pub fn decide_serve_stop_deadline(owner: ServeOwnerObservation, same_owner: bool) -> ServeStopDeadline {
    if !same_owner {
        return ServeStopDeadline::Stopped;
    }
    match owner {
        ServeOwnerObservation::Daemon => ServeStopDeadline::Force,
        ServeOwnerObservation::Gone | ServeOwnerObservation::Foreign => ServeStopDeadline::ClearStale,
        ServeOwnerObservation::Aiden | ServeOwnerObservation::Unknown => ServeStopDeadline::Unconfirmed,
    }
}

/// Policy when an existing private directory has group/other permission bits set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExistingDirPolicy {
    /// Tighten permissions to `0700`.
    Harden,
    /// Refuse with an unsafe-storage error.
    Reject,
}

fn unsafe_storage_error(target: &Path) -> String {
    format!("Aiden storage must be a private directory or single-link file owned by this user: {}", target.display())
}

fn current_uid() -> u32 {
    getuid().as_raw()
}

fn resolve_against_cwd(path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize_lexical(path)
    } else {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        normalize_lexical(&cwd.join(path))
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    if out.as_os_str().is_empty() { PathBuf::from("/") } else { out }
}

fn verify_directory_chain(directory: &Path) -> Result<(), String> {
    let uid = current_uid();
    let mut current = directory.to_path_buf();
    loop {
        let meta = fs::symlink_metadata(&current).map_err(|e| format!("Cannot inspect {}: {e}", current.display()))?;
        let mode = meta.permissions().mode();
        let foreign_owner = meta.uid() != 0 && meta.uid() != uid;
        let group_or_other_writable_non_sticky = (mode & 0o022) != 0 && (mode & 0o1000) == 0;
        if !meta.is_dir() || foreign_owner || group_or_other_writable_non_sticky {
            return Err(unsafe_storage_error(&current));
        }
        match current.parent() {
            Some(parent) if parent != current => current = parent.to_path_buf(),
            _ => break,
        }
    }
    Ok(())
}

fn verify_lexical_aliases(requested: &Path) -> Result<(), String> {
    let uid = current_uid();
    let mut queue: std::collections::VecDeque<String> = requested
        .components()
        .filter_map(|comp| match comp {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            Component::ParentDir => Some("..".to_owned()),
            _ => None,
        })
        .collect();
    let mut resolved = PathBuf::from("/");
    let mut links = 0usize;
    while let Some(part) = queue.pop_front() {
        if part == ".." {
            if let Some(parent) = resolved.parent() {
                resolved = parent.to_path_buf();
            }
            continue;
        }
        let candidate = resolved.join(&part);
        let meta = match fs::symlink_metadata(&candidate) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(format!("Cannot inspect {}: {err}", candidate.display())),
        };
        if !meta.file_type().is_symlink() {
            resolved = candidate;
            continue;
        }
        links += 1;
        if links > 40 {
            return Err(unsafe_storage_error(requested));
        }
        if meta.uid() != 0 && meta.uid() != uid {
            return Err(unsafe_storage_error(&candidate));
        }
        verify_directory_chain(&resolved)?;
        let target = fs::read_link(&candidate).map_err(|e| format!("Cannot read link {}: {e}", candidate.display()))?;
        if target.is_absolute() {
            resolved = PathBuf::from("/");
        }
        let target_parts: Vec<String> = target
            .components()
            .filter_map(|comp| match comp {
                Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                Component::ParentDir => Some("..".to_owned()),
                _ => None,
            })
            .collect();
        for piece in target_parts.into_iter().rev() {
            queue.push_front(piece);
        }
    }
    Ok(())
}

/// Ensures `target` is a private `0700` directory owned by this user with safe ancestors
/// (ports `ensurePrivateDirectory` from `main/services/private-storage.ts`).
pub fn ensure_private_directory(target: &Path, existing: ExistingDirPolicy, env: &EnvSnapshot) -> Result<(), String> {
    let requested = resolve_against_cwd(target);
    let home = aiden_profile::home_dir(env).map(|h| resolve_against_cwd(&h));
    if requested.parent().is_none() || requested.parent() == Some(requested.as_path()) {
        return Err(unsafe_storage_error(target));
    }
    if let Some(ref home_dir) = home
        && requested == *home_dir
    {
        return Err(unsafe_storage_error(target));
    }
    if !requested.exists() {
        create_private_dir_all(&requested)?;
    }
    verify_lexical_aliases(&requested)?;
    let link_meta =
        fs::symlink_metadata(&requested).map_err(|e| format!("Cannot inspect {}: {e}", target.display()))?;
    let uid = current_uid();
    let absolute = if link_meta.file_type().is_symlink() {
        if link_meta.uid() != uid {
            return Err(unsafe_storage_error(target));
        }
        let canon = fs::canonicalize(&requested).map_err(|e| format!("Cannot resolve {}: {e}", target.display()))?;
        if canon.parent().is_none() || canon.parent() == Some(canon.as_path()) {
            return Err(unsafe_storage_error(target));
        }
        canon
    } else {
        requested.clone()
    };
    let before = fs::symlink_metadata(&absolute).map_err(|e| format!("Cannot inspect {}: {e}", target.display()))?;
    if !before.is_dir() || before.file_type().is_symlink() || before.uid() != uid {
        return Err(unsafe_storage_error(target));
    }
    let canonical = fs::canonicalize(&absolute).map_err(|e| format!("Cannot resolve {}: {e}", target.display()))?;
    if let Some(ref home_dir) = home
        && let Ok(home_meta) = fs::metadata(home_dir)
    {
        let canonical_home = fs::canonicalize(home_dir).unwrap_or_else(|_| home_dir.clone());
        if canonical == canonical_home
            || (before.ino() != 0
                && home_meta.ino() != 0
                && before.dev() == home_meta.dev()
                && before.ino() == home_meta.ino())
        {
            return Err(unsafe_storage_error(target));
        }
    }
    if let Some(parent) = canonical.parent() {
        verify_directory_chain(parent)?;
    }
    let fd = open(&absolute, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY, Mode::empty())
        .map_err(|_| unsafe_storage_error(target))?;
    let opened = fstat(&fd).map_err(|_| unsafe_storage_error(target))?;
    if opened.st_uid != uid || (opened.st_mode & 0o170000) != 0o040000 {
        return Err(unsafe_storage_error(target));
    }
    if opened.st_dev as u64 != before.dev() || opened.st_ino as u64 != before.ino() {
        return Err(unsafe_storage_error(target));
    }
    let mode_bits = opened.st_mode & 0o7777;
    if existing == ExistingDirPolicy::Reject && (mode_bits & 0o077) != 0 {
        return Err(unsafe_storage_error(target));
    }
    if mode_bits != 0o700 {
        fchmod(&fd, Mode::from_raw_mode(0o700)).map_err(|e| format!("Cannot chmod {}: {e}", target.display()))?;
    }
    let after = fs::symlink_metadata(&absolute).map_err(|_| unsafe_storage_error(target))?;
    if after.file_type().is_symlink() || after.dev() != opened.st_dev as u64 || after.ino() != opened.st_ino as u64 {
        return Err(unsafe_storage_error(target));
    }
    if absolute != requested && fs::canonicalize(&requested).ok().as_deref() != Some(absolute.as_path()) {
        return Err(unsafe_storage_error(target));
    }
    Ok(())
}

fn create_private_dir_all(path: &Path) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut cur = path;
    while !cur.exists() {
        missing.push(cur.to_path_buf());
        match cur.parent() {
            Some(parent) if parent != cur => cur = parent,
            _ => break,
        }
    }
    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    for dir in missing.into_iter().rev() {
        match builder.create(&dir) {
            Ok(()) => {
                // Tighten in case process umask masked bits or altered mode unexpectedly.
                drop(fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)));
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("Cannot create {}: {err}", dir.display())),
        }
    }
    Ok(())
}

/// Hardens an existing file to `0600` (missing files are ignored; symlinks, special files,
/// foreign-owned files, and hard-linked files are rejected).
pub fn harden_private_file(target: &Path) -> Result<(), String> {
    let before = match fs::symlink_metadata(target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("Cannot inspect {}: {err}", target.display())),
    };
    let uid = current_uid();
    if !before.is_file() || before.file_type().is_symlink() || before.uid() != uid || before.nlink() != 1 {
        return Err(unsafe_storage_error(target));
    }
    let fd = open(target, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK, Mode::empty())
        .map_err(|_| unsafe_storage_error(target))?;
    let opened = fstat(&fd).map_err(|_| unsafe_storage_error(target))?;
    if opened.st_uid != uid
        || (opened.st_mode & 0o170000) != 0o100000
        || opened.st_dev as u64 != before.dev()
        || opened.st_ino as u64 != before.ino()
        || opened.st_nlink as u64 != 1
    {
        return Err(unsafe_storage_error(target));
    }
    if (opened.st_mode & 0o7777) != 0o600 {
        fchmod(&fd, Mode::from_raw_mode(0o600)).map_err(|e| format!("Cannot chmod {}: {e}", target.display()))?;
    }
    let after = fs::symlink_metadata(target).map_err(|_| unsafe_storage_error(target))?;
    if after.file_type().is_symlink()
        || !after.is_file()
        || after.uid() != uid
        || after.dev() != opened.st_dev as u64
        || after.ino() != opened.st_ino as u64
        || after.nlink() != 1
    {
        return Err(unsafe_storage_error(target));
    }
    Ok(())
}

/// Atomically writes pretty JSON (`0600`) to `file` and fsyncs both file and parent directory.
pub fn atomic_json<T: Serialize + ?Sized>(file: &Path, value: &T) -> Result<(), String> {
    let parent = file.parent().unwrap_or_else(|| Path::new("."));
    create_private_dir_all(parent)?;
    let temp = parent.join(format!(
        "{}.{}.tmp",
        file.file_name().and_then(|n| n.to_str()).unwrap_or("state"),
        uuid::Uuid::new_v4()
    ));
    let body = serde_json::to_string_pretty(value).map_err(|e| format!("Cannot serialize JSON: {e}"))?;
    let write_result = (|| -> Result<(), String> {
        let mut handle = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|e| format!("Cannot open {}: {e}", temp.display()))?;
        handle
            .write_all(format!("{body}\n").as_bytes())
            .map_err(|e| format!("Cannot write {}: {e}", temp.display()))?;
        handle.sync_all().map_err(|e| format!("Cannot fsync {}: {e}", temp.display()))?;
        drop(handle);
        fs::rename(&temp, file).map_err(|e| format!("Cannot rename {} to {}: {e}", temp.display(), file.display()))?;
        if let Ok(dir) = File::open(parent) {
            drop(dir.sync_all());
        }
        Ok(())
    })();
    if write_result.is_err() {
        drop(fs::remove_file(&temp));
    }
    write_result
}

/// Reads JSON from `file`, returning `Ok(None)` when missing.
pub fn read_json<T: DeserializeOwned>(file: &Path) -> Result<Option<T>, String> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("Cannot read {}: {err}", file.display())),
    };
    serde_json::from_str(&text).map(Some).map_err(|e| format!("Cannot read {}: {e}", file.display()))
}

/// Reads a required JSON file argument, resolving its path for error messages (`requireJsonFile`).
pub fn require_json_file<T: DeserializeOwned>(file: Option<&str>, usage: &str) -> Result<T, String> {
    let Some(file) = file.filter(|s| !s.is_empty()) else {
        return Err(usage.to_owned());
    };
    let resolved = resolve_against_cwd(Path::new(file));
    let text = match fs::read_to_string(&resolved) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(format!("No file at {}. {usage}", resolved.display()));
        }
        Err(err) => return Err(format!("Cannot read {}: {err}", resolved.display())),
    };
    serde_json::from_str(&text).map_err(|e| format!("{} is not valid JSON: {e}", resolved.display()))
}

/// Resolves relative file arguments of `aiden bots …` against the caller's working directory
/// before forwarding them to the daemon (`botsArgsForDaemon` in `commands.ts`).
pub fn bots_args_for_daemon(args: &[String], cwd: &Path) -> Vec<String> {
    let file_index = match args.first().map(String::as_str) {
        Some("create" | "update" | "chat-access") => Some(1usize),
        Some("access" | "chat" | "send") => Some(2usize),
        _ => None,
    };
    let Some(index) = file_index else {
        return args.to_vec();
    };
    let Some(arg) = args.get(index) else {
        return args.to_vec();
    };
    if arg.is_empty() {
        return args.to_vec();
    }
    let resolved = normalize_lexical(&cwd.join(arg));
    let mut out = args.to_vec();
    if let Some(slot) = out.get_mut(index) {
        *slot = resolved.to_string_lossy().into_owned();
    }
    out
}

/// Control socket path `<agentDir>/serve.sock`.
pub fn daemon_socket(agent_dir: &Path) -> PathBuf {
    agent_dir.join("serve.sock")
}

/// Unix socket path byte ceiling for `platform` (`darwin` = 103, other POSIX = 107, `win32` = none).
pub fn daemon_socket_limit_for_platform(platform: &str) -> Option<usize> {
    match platform {
        "win32" => None,
        "darwin" => Some(103),
        _ => Some(107),
    }
}

/// Current platform string matching Node's `process.platform`.
pub fn current_platform_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(windows) {
        "win32"
    } else {
        "linux"
    }
}

/// Validates that `<agentDir>/serve.sock` fits within the OS `sun_path` byte limit
/// (`assertDaemonSocketPathFits`).
pub fn assert_daemon_socket_path_fits(agent_dir: &Path) -> Result<(), String> {
    assert_daemon_socket_path_fits_for_platform(agent_dir, current_platform_name())
}

/// Platform-parameterized version of [`assert_daemon_socket_path_fits`].
pub fn assert_daemon_socket_path_fits_for_platform(agent_dir: &Path, platform: &str) -> Result<(), String> {
    let Some(limit) = daemon_socket_limit_for_platform(platform) else {
        return Ok(());
    };
    let path = daemon_socket(agent_dir);
    let bytes = path.as_os_str().as_encoded_bytes().len();
    if bytes <= limit {
        return Ok(());
    }
    Err(format!(
        "The server's control socket path is {bytes} bytes, over the {limit}-byte limit for Unix sockets on this system: {}. Set AIDEN_CODING_AGENT_DIR to a shorter directory (the default ~/.aiden/agent fits).",
        path.display()
    ))
}

/// Guard lock file path `<file>.lease.lock` (`leaseGuardPath`).
pub fn lease_guard_path(file: &Path) -> PathBuf {
    PathBuf::from(format!("{}.lease.lock", file.display()))
}

/// Lease directory path `<file>.lock`.
pub fn lease_lock_dir(file: &Path) -> PathBuf {
    PathBuf::from(format!("{}.lock", file.display()))
}

/// Metadata written to `<agentDir>/serve.lock/owner.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServeOwner {
    /// Lock protocol (`"flock-v1"` for modern leases; absent for legacy leases).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// Owner process ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<i64>,
    /// Recorded command-line arguments of the owner process.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argv: Option<Vec<String>>,
    /// Unix epoch milliseconds when the lease was acquired.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    /// Unique lease incarnation token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// True when spawned detached by `start_daemon` (its own process group).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detached: Option<bool>,
}

fn valid_pid(pid: i64) -> Option<i32> {
    if pid > 0 { i32::try_from(pid).ok() } else { None }
}

/// Returns `true` when `pid` refers to a live process (`EPERM` still means alive).
pub fn pid_alive(pid: i32) -> bool {
    let Some(raw) = Pid::from_raw(pid) else {
        return false;
    };
    match test_kill_process(raw) {
        Ok(()) => true,
        Err(Errno::PERM) => true,
        Err(_) => false,
    }
}

fn try_acquire_guard(file: &Path) -> Option<File> {
    let guard_path = lease_guard_path(file);
    if let Some(parent) = guard_path.parent() {
        drop(create_private_dir_all(parent));
    }
    let handle =
        OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(&guard_path).ok()?;
    match flock(&handle, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Some(handle),
        Err(_) => None,
    }
}

fn lock_owner_is_live(lock_dir: &Path) -> bool {
    let owner: ServeOwner = match read_json(&lock_dir.join("owner.json")) {
        Ok(Some(owner)) => owner,
        _ => return false,
    };
    if owner.protocol.as_deref() == Some("flock-v1") {
        return false;
    }
    owner.pid.and_then(valid_pid).is_some_and(pid_alive)
}

/// An exclusively held cross-process lease (`acquireLease`).
///
/// Dropping it removes `<file>.lock` and releases the underlying OS `flock`.
#[derive(Debug)]
pub struct ServeLease {
    lock_dir: PathBuf,
    guard_file: Option<File>,
    released: bool,
}

impl ServeLease {
    /// Path to `<file>.lock`.
    pub fn lock_dir(&self) -> &Path {
        &self.lock_dir
    }

    /// Explicitly releases the lease (idempotent; also happens on drop).
    pub fn release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        drop(fs::remove_dir_all(&self.lock_dir));
        if let Some(file) = self.guard_file.take() {
            flock(&file, FlockOperation::Unlock).ok();
        }
    }
}

impl Drop for ServeLease {
    fn drop(&mut self) {
        self.release();
    }
}

/// Acquires an exclusive cross-process lease at `<file>.lock` guarded by `flock` on
/// `<file>.lease.lock` (`acquireLease` in `state.ts`).
pub fn acquire_lease(file: &Path, detached: bool, argv_override: Option<Vec<String>>) -> Result<ServeLease, String> {
    if let Some(parent) = file.parent() {
        create_private_dir_all(parent)?;
    }
    let lock_dir = lease_lock_dir(file);
    let Some(guard_file) = try_acquire_guard(file) else {
        return Err(format!("Another Aiden process owns {}.", file.display()));
    };
    let mut may_have_published = false;
    let setup = (|| -> Result<(), String> {
        if lock_dir.exists() {
            if lock_owner_is_live(&lock_dir) {
                return Err(format!("Another Aiden process owns {}.", file.display()));
            }
            drop(fs::remove_dir_all(&lock_dir));
        }
        let mut lock_builder = DirBuilder::new();
        lock_builder.mode(0o700);
        lock_builder.create(&lock_dir).map_err(|e| format!("Cannot create {}: {e}", lock_dir.display()))?;
        drop(fs::set_permissions(&lock_dir, fs::Permissions::from_mode(0o700)));
        may_have_published = true;
        let argv = argv_override.unwrap_or_else(|| std::env::args().take(5).collect());
        let owner = ServeOwner {
            protocol: Some("flock-v1".to_owned()),
            pid: Some(i64::from(std::process::id())),
            argv: Some(argv),
            started_at: Some(SystemClock::new().now_ms()),
            token: Some(uuid::Uuid::new_v4().to_string()),
            detached: detached.then_some(true),
        };
        atomic_json(&lock_dir.join("owner.json"), &owner)?;
        Ok(())
    })();
    if let Err(err) = setup {
        if may_have_published {
            drop(fs::remove_dir_all(&lock_dir));
        }
        flock(&guard_file, FlockOperation::Unlock).ok();
        return Err(err);
    }
    Ok(ServeLease { lock_dir, guard_file: Some(guard_file), released: false })
}

/// Reads `<agentDir>/serve.lock/owner.json`, returning `None` if absent or corrupt.
pub fn serve_owner(agent_dir: &Path) -> Option<ServeOwner> {
    read_json(&agent_dir.join(SERVE_LOCK).join("owner.json")).ok().flatten()
}

fn same_owner(current: Option<&ServeOwner>, expected: &ServeOwner) -> bool {
    match current {
        Some(cur) => {
            cur.pid == expected.pid
                && cur.started_at == expected.started_at
                && cur.token == expected.token
                && cur.protocol == expected.protocol
        }
        None => false,
    }
}

/// Timeout for `ps` subprocess probes (TS `processCommandLine` uses `2_000` ms).
const PS_TIMEOUT: Duration = Duration::from_secs(2);

fn run_command_stdout_with_timeout(program: &str, args: &[&str], budget: Duration) -> Option<String> {
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let pid = i32::try_from(child.id()).ok();
    let (tx, rx) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || {
        drop(tx.send(child.wait_with_output()));
    });
    match rx.recv_timeout(budget) {
        Ok(Ok(output)) => {
            drop(waiter.join());
            output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
        }
        Ok(Err(_)) => {
            drop(waiter.join());
            None
        }
        Err(_) => {
            if let Some(raw_pid) = pid
                && let Some(target) = Pid::from_raw(raw_pid)
            {
                kill_process(target, Signal::KILL).ok();
            }
            drop(waiter.join());
            None
        }
    }
}

/// Reads a process's command line via `/proc/<pid>/cmdline` or `ps -o args= -p <pid>` (2 s timeout).
pub fn process_command_line(pid: i32) -> Option<String> {
    let proc_path = PathBuf::from(format!("/proc/{pid}/cmdline"));
    if proc_path.exists()
        && let Ok(raw) = fs::read(&proc_path)
    {
        let text = String::from_utf8_lossy(&raw).replace('\0', " ");
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    let pid_str = pid.to_string();
    let text = run_command_stdout_with_timeout("ps", &["-o", "args=", "-p", &pid_str], PS_TIMEOUT)?;
    if !text.trim().is_empty() {
        return Some(text);
    }
    None
}

fn process_group_id(pid: i32) -> Option<i32> {
    let pid_str = pid.to_string();
    let text = run_command_stdout_with_timeout("ps", &["-o", "pgid=", "-p", &pid_str], PS_TIMEOUT)?;
    let pgid: i32 = text.trim().parse().ok()?;
    (pgid > 0).then_some(pgid)
}

fn cli_entry_candidates(env: &EnvSnapshot) -> Vec<String> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |value: String| {
        if !value.is_empty() && seen.insert(value.clone()) {
            candidates.push(value);
        }
    };
    if let Some(entry) = env.get("AIDEN_CLI_ENTRY").map(str::trim).filter(|s| !s.is_empty())
        && Path::new(entry).exists()
    {
        push(entry.to_owned());
    }
    if let Ok(exe) = std::env::current_exe() {
        push(exe.to_string_lossy().into_owned());
        if let Ok(canon) = fs::canonicalize(&exe) {
            push(canon.to_string_lossy().into_owned());
        }
    }
    if let Some(argv1) = std::env::args().nth(1) {
        let resolved = resolve_against_cwd(Path::new(&argv1));
        push(resolved.to_string_lossy().into_owned());
        if let Ok(canon) = fs::canonicalize(&resolved) {
            push(canon.to_string_lossy().into_owned());
        }
    }
    candidates
}

fn is_runtime_argv0(argv0: &str) -> bool {
    let Ok(re) = Regex::new(r"(?i)(?:^|[/\\])(?:node(?:js)?|bun|deno|tsx|aiden(?:-cli|-server)?)(?:\.exe)?$") else {
        return false;
    };
    re.is_match(argv0)
}

fn is_script_runner_argv0(argv0: &str) -> bool {
    let Ok(re) = Regex::new(r"(?i)(?:^|[/\\])(?:node(?:js)?|bun|deno|tsx|sh|bash|zsh|dash)(?:\.exe)?$") else {
        return false;
    };
    re.is_match(argv0)
}

/// True only when `serve` is in the command position of `recorded`: index 2 for a script runner
/// (`node cli.js serve`, `/bin/sh wrapper serve`) and index 1 for a native binary (`aiden serve`,
/// `aiden-server serve`). Never treats a later argument such as `workspace add serve` as the daemon.
pub fn recorded_is_serve(recorded: &[String]) -> bool {
    let Some(argv0) = recorded.first() else {
        return false;
    };
    if is_script_runner_argv0(argv0) {
        recorded.get(2).is_some_and(|a| a == "serve")
    } else {
        recorded.get(1).is_some_and(|a| a == "serve")
    }
}

/// Classifies the process behind `pid` (`classifyPid` in `serve-lifecycle.ts`).
pub fn classify_pid(pid: i32, owner: Option<&ServeOwner>, env: &EnvSnapshot) -> ServeProcessClass {
    let Some(command) = process_command_line(pid).map(|s| s.trim().to_owned()) else {
        return ServeProcessClass::Unknown;
    };
    if let Some(recorded) = owner.and_then(|o| o.argv.as_deref())
        && recorded.len() >= 2
    {
        let prefix = recorded.join(" ");
        if command == prefix || command.starts_with(&format!("{prefix} ")) {
            return if recorded_is_serve(recorded) { ServeProcessClass::Daemon } else { ServeProcessClass::Aiden };
        }
    }
    let candidates = cli_entry_candidates(env);
    if candidates.is_empty() {
        return ServeProcessClass::Unknown;
    }
    let argv0 = command.split_whitespace().next().unwrap_or("");
    let runtime_argv0 = is_runtime_argv0(argv0);
    let matches_suffix = |suffix: &str| -> bool {
        candidates.iter().any(|candidate| {
            let pattern = format!(r"(?:^|\s){}{suffix}", regex::escape(candidate));
            let Ok(re) = Regex::new(&pattern) else { return false };
            re.find(&command).is_some_and(|m| m.start() == 0 || runtime_argv0)
        })
    };
    if matches_suffix(r"\s+serve(?:\s|$)") {
        return ServeProcessClass::Daemon;
    }
    if matches_suffix(r"(?:\s|$)") { ServeProcessClass::Aiden } else { ServeProcessClass::Foreign }
}

/// Removes stale serve lock and socket artifacts while holding the permanent OS guard
/// (`clearServeArtifacts`).
pub fn clear_serve_artifacts(
    agent_dir: &Path,
    expected: Option<&ServeOwner>,
    env: &EnvSnapshot,
) -> Result<bool, String> {
    ensure_private_directory(agent_dir, ExistingDirPolicy::Reject, env)?;
    let lock = agent_dir.join(SERVE_LOCK);
    let Some(guard) = try_acquire_guard(&agent_dir.join("serve")) else {
        return Ok(false);
    };
    let result = (|| -> bool {
        let current = serve_owner(agent_dir);
        if let Some(expected_owner) = expected
            && !same_owner(current.as_ref(), expected_owner)
        {
            return false;
        }
        if let Some(ref cur) = current
            && cur.protocol.as_deref() != Some("flock-v1")
            && let Some(pid) = cur.pid.and_then(valid_pid)
            && pid_alive(pid)
            && classify_pid(pid, Some(cur), env) != ServeProcessClass::Foreign
        {
            return false;
        }
        if !lock.exists() {
            return false;
        }
        drop(fs::remove_dir_all(&lock));
        drop(fs::remove_file(daemon_socket(agent_dir)));
        true
    })();
    flock(&guard, FlockOperation::Unlock).ok();
    Ok(result)
}

/// Drops a stale serve lock left behind by a killed daemon or crashed one-shot command
/// (`recoverStaleServeLease`).
pub fn recover_stale_serve_lease(agent_dir: &Path, env: &EnvSnapshot) -> Result<bool, String> {
    recover_stale_serve_lease_with_hook(agent_dir, env, |_| {})
}

/// Same as [`recover_stale_serve_lease`], invoking `on_guard` while holding the permanent OS
/// `flock` guard (used by tests to prove a replacement owner cannot race cleanup).
#[doc(hidden)]
pub fn recover_stale_serve_lease_with_hook<F>(agent_dir: &Path, env: &EnvSnapshot, on_guard: F) -> Result<bool, String>
where
    F: FnOnce(&Path),
{
    ensure_private_directory(agent_dir, ExistingDirPolicy::Reject, env)?;
    let lock = agent_dir.join(SERVE_LOCK);
    if !lock.exists() {
        return Ok(false);
    }
    let Some(guard) = try_acquire_guard(&agent_dir.join("serve")) else {
        return Ok(false);
    };
    let result = (|| -> bool {
        let current = serve_owner(agent_dir);
        if let Some(ref cur) = current
            && cur.protocol.as_deref() != Some("flock-v1")
            && let Some(pid) = cur.pid.and_then(valid_pid)
            && pid_alive(pid)
            && classify_pid(pid, Some(cur), env) != ServeProcessClass::Foreign
        {
            return false;
        }
        if !lock.exists() {
            return false;
        }
        on_guard(agent_dir);
        drop(fs::remove_dir_all(&lock));
        drop(fs::remove_file(daemon_socket(agent_dir)));
        true
    })();
    flock(&guard, FlockOperation::Unlock).ok();
    Ok(result)
}

/// An observed OS process entry for MCP process-group ownership selection (`ObservedProcess`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedProcess {
    /// Process ID.
    pub pid: i32,
    /// Parent process ID.
    pub ppid: i32,
    /// Process group ID.
    pub pgid: i32,
    /// Effective/real UID when known.
    pub uid: Option<u32>,
    /// True if zombie (`Z`).
    pub zombie: bool,
    /// Kernel process incarnation start ID (`proc:<ticks>` or `lstart:...`).
    pub start_id: Option<String>,
}

/// Recorded survivor incarnation proof (`RecordedMcpGroupSurvivor`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedMcpGroupSurvivor {
    /// Survivor PID.
    pub pid: i32,
    /// Survivor kernel start ID.
    pub start_id: String,
}

/// Recorded MCP stdio process group entry (`RecordedMcpGroup`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedMcpGroup {
    /// Process group ID (original wrapper leader PID).
    pub pgid: i32,
    /// Original leader start ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leader_start_id: Option<String>,
    /// Captured orphaned grandchild survivors.
    #[serde(default)]
    pub survivors: Vec<RecordedMcpGroupSurvivor>,
}

/// Input entry to [`select_daemon_mcp_groups`]: either a bare PGID or a full incarnation record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordedMcpGroupInput {
    /// Legacy bare process-group ID with no incarnation proof.
    BarePgid(i32),
    /// Rich group record with optional leader start ID and survivor proofs.
    Record(RecordedMcpGroup),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpGroupsFile {
    pid: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    #[serde(default)]
    groups: Vec<i32>,
    #[serde(default)]
    group_records: Vec<RecordedMcpGroup>,
}

/// Publishes live stdio MCP process groups beside `owner.json` (`recordServeMcpGroups`).
pub fn record_serve_mcp_groups(agent_dir: &Path) -> WatchHandle {
    let agent_dir = agent_dir.to_path_buf();
    let lock = agent_dir.join(SERVE_LOCK);
    let my_pid = i64::from(std::process::id());
    watch_mcp_process_group_records(move |records| {
        if !lock.exists() {
            return;
        }
        let owner = serve_owner(&agent_dir);
        let token = owner.and_then(|o| if o.pid == Some(my_pid) { o.token } else { None });
        let groups: Vec<i32> = records.iter().map(|r| r.pgid).collect();
        let group_records: Vec<RecordedMcpGroup> = records
            .iter()
            .map(|r| RecordedMcpGroup {
                pgid: r.pgid,
                leader_start_id: r.leader_start_id.clone(),
                survivors: r
                    .survivors
                    .iter()
                    .map(|s| RecordedMcpGroupSurvivor { pid: s.pid, start_id: s.start_id.clone() })
                    .collect(),
            })
            .collect();
        let payload = McpGroupsFile { pid: my_pid, token, groups, group_records };
        drop(atomic_json(&lock.join(MCP_GROUPS), &payload));
    })
}

fn is_descendant_of_any(proc: &ObservedProcess, roots: &HashSet<i32>, by_pid: &HashMap<i32, &ObservedProcess>) -> bool {
    if roots.contains(&proc.pid) {
        return true;
    }
    let mut visited = HashSet::new();
    visited.insert(proc.pid);
    let mut parent_pid = proc.ppid;
    while parent_pid > 0 {
        if roots.contains(&parent_pid) {
            return true;
        }
        if !visited.insert(parent_pid) {
            return false;
        }
        let Some(parent) = by_pid.get(&parent_pid) else {
            return false;
        };
        parent_pid = parent.ppid;
    }
    false
}

/// Selects which recorded MCP process groups belong to `daemon_pid` and may be force-stopped
/// when the daemon is SIGKILLed (`selectDaemonMcpGroups` in `serve-lifecycle.ts`).
pub fn select_daemon_mcp_groups(
    daemon_pid: i32,
    recorded_groups: &[RecordedMcpGroupInput],
    processes: &[ObservedProcess],
    daemon_pgid_override: Option<i32>,
    daemon_uid_override: Option<u32>,
) -> Vec<i32> {
    let mut by_pid: HashMap<i32, &ObservedProcess> = HashMap::new();
    let mut by_pgid: HashMap<i32, Vec<&ObservedProcess>> = HashMap::new();
    for proc in processes {
        by_pid.insert(proc.pid, proc);
        by_pgid.entry(proc.pgid).or_default().push(proc);
    }
    let daemon_proc = by_pid.get(&daemon_pid).copied();
    let daemon_pgid = daemon_pgid_override.or_else(|| daemon_proc.map(|p| p.pgid));
    let daemon_uid = daemon_proc.and_then(|p| p.uid).or(daemon_uid_override);
    let daemon_roots: HashSet<i32> = [daemon_pid].into_iter().collect();
    let is_descendant_of_daemon = |proc: &ObservedProcess| -> bool {
        if proc.pid == daemon_pid {
            return false;
        }
        is_descendant_of_any(proc, &daemon_roots, &by_pid)
    };
    let mut owned = Vec::new();
    let mut seen_owned = HashSet::new();
    for entry in recorded_groups {
        let (group, leader_start_id, recorded_survivors) = match entry {
            RecordedMcpGroupInput::BarePgid(pgid) => (*pgid, None, &[][..]),
            RecordedMcpGroupInput::Record(rec) => (rec.pgid, rec.leader_start_id.as_deref(), rec.survivors.as_slice()),
        };
        if group <= 0 || group == daemon_pid || daemon_pgid == Some(group) {
            continue;
        }
        let Some(members) = by_pgid.get(&group) else {
            continue;
        };
        if members.is_empty() {
            continue;
        }
        if let Some(leader) = by_pid.get(&group) {
            if !is_descendant_of_daemon(leader) {
                continue;
            }
            if let (Some(expected_start), Some(actual_start)) = (leader_start_id, leader.start_id.as_deref())
                && actual_start != expected_start
            {
                continue;
            }
        }
        if members.iter().any(|member| is_descendant_of_daemon(member)) {
            if seen_owned.insert(group) {
                owned.push(group);
            }
            continue;
        }
        let live_members: Vec<&ObservedProcess> = members.iter().copied().filter(|m| !m.zombie).collect();
        if live_members.is_empty() {
            continue;
        }
        if let Some(expected_uid) = daemon_uid
            && live_members.iter().any(|m| m.uid != Some(expected_uid))
        {
            continue;
        }
        let valid_survivors: Vec<&RecordedMcpGroupSurvivor> = recorded_survivors
            .iter()
            .filter(|s| s.pid > 0 && s.pid != group && s.pid != daemon_pid && !s.start_id.is_empty())
            .collect();
        if valid_survivors.is_empty() {
            continue;
        }
        let mut verified_survivor_pids = HashSet::new();
        for member in members {
            if let Some(expected_uid) = daemon_uid
                && member.uid != Some(expected_uid)
            {
                continue;
            }
            let Some(member_start_id) = member.start_id.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            if valid_survivors.iter().any(|s| s.pid == member.pid && s.start_id == member_start_id) {
                verified_survivor_pids.insert(member.pid);
            }
        }
        if verified_survivor_pids.is_empty() {
            continue;
        }
        if live_members.iter().any(|member| is_descendant_of_any(member, &verified_survivor_pids, &by_pid))
            && seen_owned.insert(group)
        {
            owned.push(group);
        }
    }
    owned
}

/// Parses `mcp-groups.json` tolerantly (`parseRecordedMcpGroups` in `serve-lifecycle.ts`).
///
/// One malformed item in `groupRecords` is skipped rather than discarding the whole file, and an
/// explicit empty `groupRecords: []` array is honored without falling back to legacy `groups`.
pub fn parse_recorded_mcp_groups(recorded: &Value, daemon_pid: i32) -> Vec<RecordedMcpGroupInput> {
    if let Some(records) = recorded.get("groupRecords").and_then(Value::as_array) {
        let mut parsed = Vec::new();
        for item in records {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(pgid) = obj.get("pgid").and_then(Value::as_i64).and_then(valid_pid) else {
                continue;
            };
            if pgid == daemon_pid {
                continue;
            }
            let leader_start_id =
                obj.get("leaderStartId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
            let mut survivors = Vec::new();
            if let Some(raw_survivors) = obj.get("survivors").and_then(Value::as_array) {
                for raw in raw_survivors {
                    let Some(s_obj) = raw.as_object() else {
                        continue;
                    };
                    let Some(s_pid) = s_obj.get("pid").and_then(Value::as_i64).and_then(valid_pid) else {
                        continue;
                    };
                    let Some(start_id) = s_obj.get("startId").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    survivors.push(RecordedMcpGroupSurvivor { pid: s_pid, start_id: start_id.to_owned() });
                }
            }
            parsed.push(RecordedMcpGroupInput::Record(RecordedMcpGroup { pgid, leader_start_id, survivors }));
        }
        return parsed;
    }
    let Some(groups) = recorded.get("groups").and_then(Value::as_array) else {
        return Vec::new();
    };
    groups
        .iter()
        .filter_map(|v| v.as_i64().and_then(valid_pid))
        .filter(|&pgid| pgid != daemon_pid)
        .map(RecordedMcpGroupInput::BarePgid)
        .collect()
}

fn daemon_mcp_groups(agent_dir: &Path, pid: i32, owner: Option<&ServeOwner>) -> Vec<i32> {
    let Ok(Some(recorded)) = read_json::<Value>(&agent_dir.join(SERVE_LOCK).join(MCP_GROUPS)) else {
        return Vec::new();
    };
    if recorded.get("pid").and_then(Value::as_i64) != Some(i64::from(pid)) {
        return Vec::new();
    }
    if recorded.get("groups").and_then(Value::as_array).is_none()
        && recorded.get("groupRecords").and_then(Value::as_array).is_none()
    {
        return Vec::new();
    }
    if let (Some(rec_tok), Some(own_tok)) =
        (recorded.get("token").and_then(Value::as_str), owner.and_then(|o| o.token.as_deref()))
        && rec_tok != own_tok
    {
        return Vec::new();
    }
    let wanted = parse_recorded_mcp_groups(&recorded, pid);
    if wanted.is_empty() {
        return Vec::new();
    }
    let Some(observed) = list_observed_processes() else {
        return Vec::new();
    };
    let processes: Vec<ObservedProcess> = observed
        .into_iter()
        .map(|p| ObservedProcess {
            pid: p.pid,
            ppid: p.ppid,
            pgid: p.pgid,
            uid: p.uid,
            zombie: p.zombie,
            start_id: p.start_id,
        })
        .collect();
    select_daemon_mcp_groups(pid, &wanted, &processes, None, Some(current_uid()))
}

/// Result of [`daemon_status`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonStatus {
    /// Whether the daemon is live and its control socket exists.
    pub running: bool,
    /// Owner PID when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<i64>,
    /// Start timestamp when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    /// Path to `serve.sock`.
    pub socket: String,
    /// Path to `serve.log`.
    pub log: String,
}

/// Checks whether the background daemon is running (`daemonStatus`).
pub fn daemon_status(agent_dir: &Path, env: &EnvSnapshot) -> Result<DaemonStatus, String> {
    let _ = recover_stale_serve_lease(agent_dir, env)?;
    let owner = serve_owner(agent_dir);
    let socket = daemon_socket(agent_dir);
    let klass = owner
        .as_ref()
        .and_then(|o| o.pid.and_then(valid_pid).map(|pid| (pid, o)))
        .filter(|(pid, _)| pid_alive(*pid))
        .map(|(pid, o)| classify_pid(pid, Some(o), env));
    let running = matches!(klass, Some(ServeProcessClass::Daemon | ServeProcessClass::Unknown)) && socket.exists();
    Ok(DaemonStatus {
        running,
        pid: owner.as_ref().and_then(|o| o.pid),
        started_at: owner.as_ref().and_then(|o| o.started_at),
        socket: socket.to_string_lossy().into_owned(),
        log: agent_dir.join(SERVE_LOG).to_string_lossy().into_owned(),
    })
}

/// How [`start_daemon`] launches the detached server executable.
#[derive(Debug, Clone)]
pub struct DaemonLaunchSpec {
    /// Program binary to spawn.
    pub program: PathBuf,
    /// Prefix arguments placed before `"serve"`.
    pub prefix_args: Vec<String>,
    /// Additional environment variables for the child process.
    pub extra_env: Vec<(String, String)>,
}

/// Options for [`start_daemon`].
#[derive(Debug, Clone)]
pub struct StartDaemonOptions {
    /// Whether to start Remote (default `true`).
    pub remote: bool,
    /// Readiness wait budget (default 20 s).
    pub timeout: Duration,
    /// Custom executable/args (tests use this to spawn a custom launcher).
    pub launch: Option<DaemonLaunchSpec>,
    /// Extra flags appended to the spawned `serve` invocation (e.g. `--port <n>`).
    pub extra_args: Vec<String>,
}

impl Default for StartDaemonOptions {
    fn default() -> Self {
        Self { remote: true, timeout: DEFAULT_START_TIMEOUT, launch: None, extra_args: Vec::new() }
    }
}

/// Result of [`start_daemon`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartedDaemon {
    /// Spawned child PID.
    pub pid: u32,
    /// Path to `<agentDir>/serve.log`.
    pub log: String,
}

fn acquire_start_lease(agent_dir: &Path) -> Result<ServeLease, String> {
    acquire_lease(&agent_dir.join(START_LOCK), false, None)
        .map_err(|_| "Another daemon start is already in progress.".to_owned())
}

fn signal_group_or_pid(pid: i32, sig: Signal) {
    if let Some(raw) = Pid::from_raw(pid)
        && kill_process_group(raw, sig).is_err()
    {
        kill_process(raw, sig).ok();
    }
}

/// Spawns `aiden serve` detached and waits for its control socket (`startDaemon`).
pub async fn start_daemon(
    agent_dir: &Path,
    options: StartDaemonOptions,
    env: &EnvSnapshot,
) -> Result<StartedDaemon, String> {
    if cfg!(windows) {
        return Err("`aiden serve --daemon` is not supported on Windows; run `aiden serve` in the foreground instead."
            .to_owned());
    }
    assert_daemon_socket_path_fits(agent_dir)?;
    ensure_private_directory(agent_dir, ExistingDirPolicy::Reject, env)?;
    let _start_lease = acquire_start_lease(agent_dir)?;
    let _ = recover_stale_serve_lease(agent_dir, env)?;
    if daemon_status(agent_dir, env)?.running {
        return Err("The Aiden daemon is already running.".to_owned());
    }
    let log_path = agent_dir.join(SERVE_LOG);
    harden_private_file(&log_path)?;
    let log_stdout = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&log_path)
        .map_err(|e| format!("Cannot open {}: {e}", log_path.display()))?;
    let log_stderr = log_stdout.try_clone().map_err(|e| format!("Cannot clone log handle: {e}"))?;

    let (program, mut cmd_args, extra_env) = match options.launch {
        Some(spec) => (spec.program, spec.prefix_args, spec.extra_env),
        None => {
            let exe = std::env::current_exe()
                .map_err(|_| "Cannot determine the Aiden CLI entry point for a background daemon.".to_owned())?;
            (exe, Vec::new(), Vec::new())
        }
    };
    cmd_args.push("serve".to_owned());
    if !options.remote {
        cmd_args.push("--no-remote".to_owned());
    }
    cmd_args.push("--no-pair".to_owned());
    cmd_args.extend(options.extra_args);

    let mut command = Command::new(&program);
    command
        .args(&cmd_args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_stdout))
        .stderr(Stdio::from(log_stderr))
        .process_group(0)
        .env_clear();
    for (k, v) in env.iter() {
        command.env(k, v);
    }
    command.env(DETACHED_SERVE_ENV, "1");
    for (k, v) in extra_env {
        command.env(k, v);
    }

    let mut child = command.spawn().map_err(|e| format!("The daemon process could not be started: {e}"))?;
    let child_pid = child.id();
    let child_pid_i32 = i32::try_from(child_pid).unwrap_or(0);
    let socket = daemon_socket(agent_dir);
    let deadline = Instant::now() + options.timeout;

    let wait_result = loop {
        if let Ok(Some(status)) = child.try_wait() {
            let code = status.code().map_or_else(|| "unknown".to_owned(), |c| c.to_string());
            break Err(format!("The daemon exited during startup (code {code}). See {}.", log_path.display()));
        }
        if socket.exists()
            && serve_owner(agent_dir).and_then(|o| o.pid) == Some(i64::from(child_pid))
            && timeout(Duration::from_millis(250), UnixStream::connect(&socket)).await.is_ok_and(|r| r.is_ok())
        {
            break Ok(());
        }
        if Instant::now() >= deadline {
            break Err(format!(
                "The daemon did not open its control socket within {}s. See {}.",
                options.timeout.as_secs().max(1),
                log_path.display()
            ));
        }
        sleep(Duration::from_millis(100)).await;
    };

    if let Err(err) = wait_result {
        if child_pid_i32 > 0 {
            signal_group_or_pid(child_pid_i32, Signal::TERM);
            sleep(Duration::from_secs(2)).await;
            if child.try_wait().ok().flatten().is_none() {
                signal_group_or_pid(child_pid_i32, Signal::KILL);
            }
        }
        return Err(err);
    }

    Ok(StartedDaemon { pid: child_pid, log: log_path.to_string_lossy().into_owned() })
}

/// Result of [`stop_daemon`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoppedDaemon {
    /// Always `true` on success.
    pub stopped: bool,
    /// PID of the stopped daemon.
    pub pid: i32,
    /// `Some(true)` if SIGKILL was needed after the grace deadline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forced: Option<bool>,
}

/// SIGTERMs the daemon recorded in `serve.lock/owner.json`, waits up to `timeout_budget`, and
/// force-stops the daemon (plus its process group if detached, and verified stdio MCP server
/// groups) on deadline (`stopDaemon` in `serve-lifecycle.ts`).
pub async fn stop_daemon(
    agent_dir: &Path,
    timeout_budget: Duration,
    env: &EnvSnapshot,
) -> Result<StoppedDaemon, String> {
    let _ = recover_stale_serve_lease(agent_dir, env)?;
    let owner = serve_owner(agent_dir);
    let Some(owner) = owner else {
        let _ = recover_stale_serve_lease(agent_dir, env)?;
        return Err("The Aiden daemon is not running.".to_owned());
    };
    let Some(pid) = owner.pid.and_then(valid_pid) else {
        let _ = recover_stale_serve_lease(agent_dir, env)?;
        return Err("The Aiden daemon is not running.".to_owned());
    };
    let observe = || -> ServeOwnerObservation {
        if pid_alive(pid) { classify_pid(pid, Some(&owner), env).into() } else { ServeOwnerObservation::Gone }
    };
    let lock_path = agent_dir.join(SERVE_LOCK);
    match decide_serve_stop_start(observe()) {
        ServeStopStart::ClearStale => {
            drop(clear_serve_artifacts(agent_dir, Some(&owner), env));
            return Err(format!("The Aiden daemon was not running; cleared the stale lock left by PID {pid}."));
        }
        ServeStopStart::RefuseAiden => {
            return Err(format!(
                "PID {pid} is a running Aiden command, not the daemon — its lock releases when the command exits."
            ));
        }
        ServeStopStart::RefuseUnverified => {
            return Err(format!(
                "Cannot verify that PID {pid} is the Aiden daemon; refusing to signal it. If it is, run kill {pid} and remove {}.",
                lock_path.display()
            ));
        }
        ServeStopStart::Signal => {}
    }
    let Some(raw_pid) = Pid::from_raw(pid) else {
        return Err("The Aiden daemon is not running.".to_owned());
    };
    if let Err(err) = kill_process(raw_pid, Signal::TERM) {
        if err == Errno::SRCH {
            drop(clear_serve_artifacts(agent_dir, Some(&owner), env));
            return Ok(StoppedDaemon { stopped: true, pid, forced: None });
        }
        return Err(format!("Cannot signal daemon PID {pid}: {err}"));
    }

    let deadline = Instant::now() + timeout_budget;
    let socket_path = daemon_socket(agent_dir);
    let mut polls = 0u32;
    while Instant::now() < deadline {
        if !lock_path.exists() && !socket_path.exists() {
            return Ok(StoppedDaemon { stopped: true, pid, forced: None });
        }
        if !same_owner(serve_owner(agent_dir).as_ref(), &owner) {
            return Ok(StoppedDaemon { stopped: true, pid, forced: None });
        }
        if !pid_alive(pid) || (polls % 10 == 9 && classify_pid(pid, Some(&owner), env) == ServeProcessClass::Foreign) {
            drop(clear_serve_artifacts(agent_dir, Some(&owner), env));
            return Ok(StoppedDaemon { stopped: true, pid, forced: None });
        }
        polls = polls.saturating_add(1);
        sleep(Duration::from_millis(150)).await;
    }

    let current_same = same_owner(serve_owner(agent_dir).as_ref(), &owner);
    match decide_serve_stop_deadline(observe(), current_same) {
        ServeStopDeadline::Stopped => return Ok(StoppedDaemon { stopped: true, pid, forced: None }),
        ServeStopDeadline::ClearStale => {
            drop(clear_serve_artifacts(agent_dir, Some(&owner), env));
            return Ok(StoppedDaemon { stopped: true, pid, forced: None });
        }
        ServeStopDeadline::Unconfirmed => {
            return Err(format!(
                "Could not confirm that PID {pid} is still the Aiden daemon {}s after asking it to stop. Check what that process is before acting on it; its lock stays at {}.",
                timeout_budget.as_secs().max(1),
                lock_path.display()
            ));
        }
        ServeStopDeadline::Force => {
            let mcp_groups = daemon_mcp_groups(agent_dir, pid, Some(&owner));
            let own_group = owner.detached == Some(true) && process_group_id(pid) == Some(pid);
            if own_group {
                kill_process_group(raw_pid, Signal::KILL).ok();
            } else {
                kill_process(raw_pid, Signal::KILL).ok();
            }
            for group in mcp_groups {
                if let Some(group_pid) = Pid::from_raw(group) {
                    kill_process_group(group_pid, Signal::KILL).ok();
                }
            }
            let kill_deadline = Instant::now() + Duration::from_secs(5);
            while pid_alive(pid) && Instant::now() < kill_deadline {
                sleep(Duration::from_millis(50)).await;
            }
        }
    }

    if !pid_alive(pid) {
        drop(clear_serve_artifacts(agent_dir, Some(&owner), env));
        return Ok(StoppedDaemon { stopped: true, pid, forced: Some(true) });
    }
    Err(format!(
        "The Aiden daemon (PID {pid}) did not stop within {}s — try kill -9 {pid} and remove {}.",
        timeout_budget.as_secs().max(1),
        lock_path.display()
    ))
}

/// Error returned by [`remote_daemon_command`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct DaemonClientError {
    /// Optional POSIX-like error code (`"ENOENT"`, `"ECONNREFUSED"`).
    pub code: Option<String>,
    /// True when the daemon returned invalid JSON.
    pub is_syntax_error: bool,
    /// Human-readable error message.
    pub message: String,
}

impl DaemonClientError {
    fn plain(message: impl Into<String>) -> Self {
        Self { code: None, is_syntax_error: false, message: message.into() }
    }

    fn with_code(code: &'static str, message: impl Into<String>) -> Self {
        Self { code: Some(code.to_owned()), is_syntax_error: false, message: message.into() }
    }

    fn syntax(message: impl Into<String>) -> Self {
        Self { code: None, is_syntax_error: true, message: message.into() }
    }
}

/// Sends one newline-framed JSON command to `<agentDir>/serve.sock` and returns its `result`
/// (`remoteDaemonCommand` in `daemon-control.ts`).
pub async fn remote_daemon_command(
    agent_dir: &Path,
    command: &str,
    args: &[String],
    env: &EnvSnapshot,
) -> Result<Value, DaemonClientError> {
    remote_daemon_command_with_timeout(agent_dir, command, args, CONTROL_COMMAND_TIMEOUT, env).await
}

/// Same as [`remote_daemon_command`] with a caller-specified timeout budget.
pub async fn remote_daemon_command_with_timeout(
    agent_dir: &Path,
    command: &str,
    args: &[String],
    budget: Duration,
    env: &EnvSnapshot,
) -> Result<Value, DaemonClientError> {
    ensure_private_directory(agent_dir, ExistingDirPolicy::Reject, env).map_err(DaemonClientError::plain)?;
    let socket_path = daemon_socket(agent_dir);
    let mut stream = UnixStream::connect(&socket_path).await.map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => DaemonClientError::with_code(
            "ENOENT",
            "The Aiden daemon is not running. Start it with `aiden serve` (or `aiden serve --daemon` to run it in the background).",
        ),
        io::ErrorKind::ConnectionRefused => DaemonClientError::with_code(
            "ECONNREFUSED",
            "The Aiden daemon is not running. Start it with `aiden serve` (or `aiden serve --daemon` to run it in the background).",
        ),
        _ => DaemonClientError::plain(err.to_string()),
    })?;

    let payload = format!(
        "{}\n",
        serde_json::to_string(&json!({ "command": command, "args": args }))
            .map_err(|e| DaemonClientError::plain(e.to_string()))?
    );
    timeout(budget, stream.write_all(payload.as_bytes()))
        .await
        .map_err(|_| DaemonClientError::plain("Daemon response timed out."))?
        .map_err(|e| DaemonClientError::plain(e.to_string()))?;

    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 16_384];
    let deadline = Instant::now() + budget;

    let frame_bytes = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DaemonClientError::plain("Daemon response timed out."));
        }
        let read_res = timeout(remaining, stream.read(&mut chunk))
            .await
            .map_err(|_| DaemonClientError::plain("Daemon response timed out."))?;
        let n = read_res.map_err(|e| DaemonClientError::plain(e.to_string()))?;
        if n == 0 {
            return Err(DaemonClientError::plain("Daemon closed without a response."));
        }
        let previous_len = buffer.len();
        buffer.extend_from_slice(&chunk[..n]);
        if let Some(rel_pos) = buffer[previous_len..].iter().position(|&b| b == b'\n') {
            let end = previous_len + rel_pos;
            // The ceiling is on the frame: bytes after the newline are ignored, not counted.
            if end > CONTROL_MAX_RESPONSE_BYTES {
                drop(stream);
                return Err(DaemonClientError::plain("Daemon response is too large."));
            }
            // The first frame is the whole answer; close the connection immediately so a talkative
            // peer stops writing.
            drop(stream);
            break &buffer[..end];
        }
        if buffer.len() > CONTROL_MAX_RESPONSE_BYTES {
            drop(stream);
            return Err(DaemonClientError::plain("Daemon response is too large."));
        }
    };

    let text = std::str::from_utf8(frame_bytes).map_err(|e| DaemonClientError::syntax(e.to_string()))?;
    let parsed: Value = serde_json::from_str(text).map_err(|e| DaemonClientError::syntax(e.to_string()))?;
    if let Some(error_msg) = parsed.get("error").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return Err(DaemonClientError::plain(error_msg));
    }
    Ok(parsed.get("result").cloned().unwrap_or(Value::Null))
}
