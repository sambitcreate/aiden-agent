//! Which TCP ports a set of processes listen on, plus process-tree, cwd, holder, and
//! environment-mark readers (`main/services/follow-through/listening-ports.ts`).
//!
//! Linux reads `/proc`; macOS asks `lsof` and `ps` for those processes. A socket Aiden itself
//! holds is never counted (children can inherit a listening socket from Aiden).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Read;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_core::{Clock, SystemClock};

const LISTEN_STATE: &str = "0A";
const LSOF_TIMEOUT_MS: u64 = 2_000;
const PS_TIMEOUT_MS: u64 = 2_000;
#[cfg(target_os = "linux")]
const MAX_FDS_PER_PROCESS: usize = 4_096;
const READER_MAX_BUFFER: usize = 4 * 1024 * 1024;
const MAX_NAMED_FOLDER_PIDS: usize = 256;
const PROCESS_NAME_MAX: usize = 64;

/// File descriptors read per process on Linux; past this the read fails rather than guesses.
pub const MAX_DESIGN_JOB_FDS: usize = 4_096;
/// Processes discovery looks at, at most; past this it fails closed.
pub const MAX_SCAN_PIDS: usize = 4_096;

/// Listening sockets from a `/proc/net/tcp` or `tcp6` table: socket inode -> port.
pub fn parse_proc_net_tcp(table: &str) -> BTreeMap<String, u16> {
    let mut listening = BTreeMap::new();
    for line in table.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 || fields[3] != LISTEN_STATE {
            continue;
        }
        let hex_port = fields[1].split(':').nth(1).unwrap_or("");
        let Ok(port) = u16::from_str_radix(hex_port, 16) else {
            continue;
        };
        let inode = fields[9];
        if port > 0 && inode != "0" {
            listening.insert(inode.to_owned(), port);
        }
    }
    listening
}

/// Ports from `lsof -Fpn` output, by process: a `p<pid>` line, then one `n<address>:<port>` line per socket.
pub fn parse_lsof_listening(output: &str) -> BTreeMap<u32, Vec<u16>> {
    let mut by_process: BTreeMap<u32, Vec<u16>> = BTreeMap::new();
    let mut current_pid: Option<u32> = None;
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            current_pid = rest.parse::<u32>().ok();
            if let Some(pid) = current_pid {
                by_process.entry(pid).or_default();
            }
            continue;
        }
        let Some(rest) = line.strip_prefix('n') else {
            continue;
        };
        let Some(pid) = current_pid else {
            continue;
        };
        let Some(colon) = rest.rfind(':') else {
            continue;
        };
        let Ok(port) = rest[colon + 1..].parse::<u16>() else {
            continue;
        };
        if port > 0 {
            by_process.entry(pid).or_default().push(port);
        }
    }
    by_process
}

/// The ports `pids` listen on, leaving out any port Aiden's own process (`self_pid`) also listens on.
pub fn ports_of_processes(by_process: &BTreeMap<u32, Vec<u16>>, pids: &[u32], self_pid: u32) -> Vec<u16> {
    let own: BTreeSet<u16> = by_process.get(&self_pid).into_iter().flatten().copied().collect();
    let mut out = Vec::new();
    for &pid in pids {
        if pid == self_pid {
            continue;
        }
        if let Some(ports) = by_process.get(&pid) {
            for &port in ports {
                if !own.contains(&port) {
                    out.push(port);
                }
            }
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn linux_socket_inodes_sync(pid: u32) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return Vec::new();
    };
    let mut inodes = Vec::new();
    for entry in entries.take(MAX_FDS_PER_PROCESS).flatten() {
        let Ok(target) = std::fs::read_link(entry.path()) else {
            continue;
        };
        let target = target.to_string_lossy();
        if let Some(rest) = target.strip_prefix("socket:[").and_then(|s| s.strip_suffix(']'))
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            inodes.push(rest.to_owned());
        }
    }
    inodes
}

#[cfg(target_os = "linux")]
fn linux_listening_ports(pids: &[u32]) -> BTreeMap<u32, Vec<u16>> {
    let mut by_process = BTreeMap::new();
    let mut listening = BTreeMap::new();
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(bytes) = std::fs::read(file) {
            let table = String::from_utf8_lossy(&bytes);
            listening.extend(parse_proc_net_tcp(&table));
        }
    }
    if listening.is_empty() {
        return by_process;
    }
    let self_pid = std::process::id();
    let own: BTreeSet<String> = linux_socket_inodes_sync(self_pid).into_iter().collect();
    for &pid in pids {
        if pid == self_pid {
            continue;
        }
        let mut ports = Vec::new();
        for inode in linux_socket_inodes_sync(pid) {
            if !own.contains(&inode)
                && let Some(&port) = listening.get(&inode)
            {
                ports.push(port);
            }
        }
        if !ports.is_empty() {
            by_process.insert(pid, ports);
        }
    }
    by_process
}

#[cfg(target_os = "macos")]
fn mac_listening_ports(pids: &[u32]) -> BTreeMap<u32, Vec<u16>> {
    let self_pid = std::process::id();
    let mut all = Vec::with_capacity(pids.len() + 1);
    all.extend_from_slice(pids);
    all.push(self_pid);
    let list = all.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let args = vec![
        "-nP".to_owned(),
        "-a".to_owned(),
        "-iTCP".to_owned(),
        "-sTCP:LISTEN".to_owned(),
        "-p".to_owned(),
        list,
        "-Fpn".to_owned(),
    ];
    let exec =
        exec_bounded_raw("/usr/sbin/lsof", &args, ExecLimits { timeout_ms: LSOF_TIMEOUT_MS, max_buffer: 1024 * 1024 });
    let stdout = match exec.result {
        ExecResult::Ok { stdout, .. } => stdout,
        ExecResult::Err { .. } if !exec.partial_stdout.is_empty() => exec.partial_stdout,
        ExecResult::Err { .. } => return BTreeMap::new(),
    };
    let found = parse_lsof_listening(&stdout);
    pids.iter().map(|&pid| (pid, ports_of_processes(&found, &[pid], self_pid))).collect()
}

/// The TCP ports each of these processes listens on, from one lookup for all of them.
pub fn default_listening_ports_by_process(pids: &[u32]) -> BTreeMap<u32, Vec<u16>> {
    let valid: Vec<u32> = pids.iter().copied().filter(|&pid| pid > 1).collect::<BTreeSet<_>>().into_iter().collect();
    if valid.is_empty() {
        return BTreeMap::new();
    }
    #[cfg(target_os = "linux")]
    {
        linux_listening_ports(&valid)
    }
    #[cfg(target_os = "macos")]
    {
        mac_listening_ports(&valid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = valid;
        BTreeMap::new()
    }
}

/// The TCP ports these processes listen on, lowest first, without repeats.
pub fn default_listening_ports(pids: &[u32]) -> Vec<u16> {
    let set: BTreeSet<u16> = default_listening_ports_by_process(pids).into_values().flatten().collect();
    set.into_iter().collect()
}

// ── Addresses, process tree, and fail-closed readers (design mode, S14) ──

/// A listening socket's local address and port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketAddress {
    /// IPv4/IPv6 string (without brackets) or `*`.
    pub address: String,
    /// Local port.
    pub port: u16,
}

/// One row from `ps`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRow {
    /// Process id.
    pub pid: u32,
    /// Parent process id.
    pub ppid: u32,
    /// Process group id.
    pub pgid: u32,
    /// Owner user id.
    pub uid: u32,
    /// Optional `lstart + comm` identity (when requested with `identity = true`).
    pub ident: Option<String>,
}

/// Outcome of running a bounded subprocess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecResult {
    /// Subprocess exited with a numeric exit code.
    Ok {
        /// Captured stdout.
        stdout: String,
        /// Captured stderr.
        stderr: String,
        /// Exit code.
        exit_code: i32,
    },
    /// Timed out, exceeded max buffer, or failed to spawn.
    Err {
        /// `"timeout"`, `"max-buffer"`, or `"error"`.
        reason: &'static str,
    },
}

/// Limits passed to [`SocketReaderDeps::exec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecLimits {
    /// Timeout in milliseconds.
    pub timeout_ms: u64,
    /// Max stdout/stderr bytes.
    pub max_buffer: usize,
}

/// Filesystem error returned by [`SocketReaderDeps`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsError {
    /// POSIX error code (`"ENOENT"`, `"EACCES"`, `"EPERM"`, ...).
    pub code: String,
}

impl FsError {
    /// Creates an error with a POSIX code.
    pub fn new(code: impl Into<String>) -> Self {
        Self { code: code.into() }
    }
}

/// Injectable platform dependencies for fail-closed socket/process readers.
pub trait SocketReaderDeps: Send + Sync {
    /// `"darwin"`, `"linux"`, ...
    fn platform(&self) -> &str;
    /// Aiden's own pid.
    fn self_pid(&self) -> u32;
    /// Runs a command with timeout/buffer limits.
    fn exec(&self, file: &str, args: &[String], limits: ExecLimits) -> ExecResult;
    /// Reads a UTF-8 file.
    fn read_file(&self, path: &str) -> Result<String, FsError>;
    /// Lists a directory's entry names.
    fn read_dir(&self, path: &str) -> Result<Vec<String>, FsError>;
    /// Reads a symlink's target string.
    fn read_link(&self, path: &str) -> Result<String, FsError>;
    /// Whether `pid` currently exists.
    fn process_exists(&self, pid: u32) -> bool;
}

struct BoundedExec {
    result: ExecResult,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    partial_stdout: String,
}

fn read_bounded_stream<R: Read + Send + 'static>(
    mut stream: R,
    max_buffer: usize,
    buf: Arc<Mutex<Vec<u8>>>,
    overflowed: Arc<AtomicBool>,
    signal: Arc<(Mutex<usize>, Condvar)>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut out = buf.lock().unwrap_or_else(|e| e.into_inner());
                    if out.len().saturating_add(n) > max_buffer {
                        overflowed.store(true, Ordering::Release);
                        break;
                    }
                    out.extend_from_slice(&chunk[..n]);
                }
            }
        }
        let (lock, cvar) = &*signal;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        *done += 1;
        cvar.notify_all();
    })
}

fn snapshot_buf(buf: &Mutex<Vec<u8>>) -> Vec<u8> {
    buf.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn wait_readers_until(
    signal: &(Mutex<usize>, Condvar),
    expected: usize,
    clock: &SystemClock,
    deadline: Duration,
) -> bool {
    let (lock, cvar) = signal;
    let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
    while *done < expected {
        let Some(remaining) = deadline.checked_sub(clock.monotonic()).filter(|d| !d.is_zero()) else {
            return false;
        };
        let (guard, _) = cvar.wait_timeout(done, remaining).unwrap_or_else(|e| e.into_inner());
        done = guard;
    }
    true
}

fn kill_and_reap(child: &mut std::process::Child) {
    drop(child.kill());
    drop(child.wait());
}

fn exec_bounded_raw(file: &str, args: &[String], limits: ExecLimits) -> BoundedExec {
    let mut child = match Command::new(file)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_locked()
    {
        Ok(child) => child,
        Err(_) => return BoundedExec { result: ExecResult::Err { reason: "error" }, partial_stdout: String::new() },
    };
    let overflowed = Arc::new(AtomicBool::new(false));
    let signal = Arc::new((Mutex::new(0usize), Condvar::new()));
    let stdout_buf = Arc::new(Mutex::new(Vec::new()));
    let stderr_buf = Arc::new(Mutex::new(Vec::new()));
    let mut expected_readers = 0usize;
    let stdout_handle = child.stdout.take().map(|s| {
        expected_readers += 1;
        read_bounded_stream(s, limits.max_buffer, Arc::clone(&stdout_buf), Arc::clone(&overflowed), Arc::clone(&signal))
    });
    let stderr_handle = child.stderr.take().map(|s| {
        expected_readers += 1;
        read_bounded_stream(s, limits.max_buffer, Arc::clone(&stderr_buf), Arc::clone(&overflowed), Arc::clone(&signal))
    });
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + Duration::from_millis(limits.timeout_ms);
    let status = loop {
        if overflowed.load(Ordering::Acquire) {
            kill_and_reap(&mut child);
            return BoundedExec {
                result: ExecResult::Err { reason: "max-buffer" },
                partial_stdout: String::from_utf8_lossy(&snapshot_buf(&stdout_buf)).into_owned(),
            };
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let Some(remaining) = deadline.checked_sub(clock.monotonic()).filter(|d| !d.is_zero()) else {
                    kill_and_reap(&mut child);
                    return BoundedExec {
                        result: ExecResult::Err { reason: "timeout" },
                        partial_stdout: String::from_utf8_lossy(&snapshot_buf(&stdout_buf)).into_owned(),
                    };
                };
                let (lock, cvar) = &*signal;
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                if !overflowed.load(Ordering::Acquire) {
                    drop(cvar.wait_timeout(guard, remaining.min(Duration::from_millis(10))));
                }
            }
            Err(_) => {
                kill_and_reap(&mut child);
                return BoundedExec {
                    result: ExecResult::Err { reason: "error" },
                    partial_stdout: String::from_utf8_lossy(&snapshot_buf(&stdout_buf)).into_owned(),
                };
            }
        }
    };
    let drained = wait_readers_until(&signal, expected_readers, &clock, deadline);
    if drained {
        if let Some(h) = stdout_handle {
            drop(h.join());
        }
        if let Some(h) = stderr_handle {
            drop(h.join());
        }
    }
    let stdout_bytes = snapshot_buf(&stdout_buf);
    let stderr_bytes = snapshot_buf(&stderr_buf);
    if overflowed.load(Ordering::Acquire) {
        return BoundedExec {
            result: ExecResult::Err { reason: "max-buffer" },
            partial_stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        };
    }
    if !drained {
        return BoundedExec {
            result: ExecResult::Err { reason: "timeout" },
            partial_stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        };
    }
    let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
    let Some(exit_code) = status.code() else {
        return BoundedExec { result: ExecResult::Err { reason: "timeout" }, partial_stdout: stdout };
    };
    BoundedExec {
        result: ExecResult::Ok { stdout, stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(), exit_code },
        partial_stdout: String::new(),
    }
}

fn exec_bounded(file: &str, args: &[String], limits: ExecLimits) -> ExecResult {
    exec_bounded_raw(file, args, limits).result
}

fn fs_error_from_io(error: &std::io::Error) -> FsError {
    #[cfg(unix)]
    if error.raw_os_error() == Some(rustix::io::Errno::PERM.raw_os_error()) {
        return FsError::new("EPERM");
    }
    match error.kind() {
        std::io::ErrorKind::NotFound => FsError::new("ENOENT"),
        std::io::ErrorKind::PermissionDenied => FsError::new("EACCES"),
        _ => FsError::new("EIO"),
    }
}

fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(raw) = i32::try_from(pid) else {
            return false;
        };
        let Some(p) = rustix::process::Pid::from_raw(raw) else {
            return false;
        };
        match rustix::process::test_kill_process(p) {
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

/// Real OS implementation of [`SocketReaderDeps`] (`defaultSocketReaderDeps`).
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultSocketReaderDeps;

/// Returns the default OS-backed [`SocketReaderDeps`].
pub fn default_socket_reader_deps() -> DefaultSocketReaderDeps {
    DefaultSocketReaderDeps
}

impl SocketReaderDeps for DefaultSocketReaderDeps {
    fn platform(&self) -> &str {
        #[cfg(target_os = "macos")]
        {
            "darwin"
        }
        #[cfg(target_os = "linux")]
        {
            "linux"
        }
        #[cfg(target_os = "windows")]
        {
            "win32"
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            std::env::consts::OS
        }
    }

    fn self_pid(&self) -> u32 {
        std::process::id()
    }

    fn exec(&self, file: &str, args: &[String], limits: ExecLimits) -> ExecResult {
        exec_bounded(file, args, limits)
    }

    fn read_file(&self, path: &str) -> Result<String, FsError> {
        std::fs::read(path)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .map_err(|err| fs_error_from_io(&err))
    }

    fn read_dir(&self, path: &str) -> Result<Vec<String>, FsError> {
        let entries = std::fs::read_dir(path).map_err(|err| fs_error_from_io(&err))?;
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| fs_error_from_io(&err))?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        Ok(names)
    }

    fn read_link(&self, path: &str) -> Result<String, FsError> {
        std::fs::read_link(path)
            .map(|target| target.to_string_lossy().into_owned())
            .map_err(|err| fs_error_from_io(&err))
    }

    fn process_exists(&self, pid: u32) -> bool {
        process_alive(pid)
    }
}

/// Outcome of [`listening_sockets_by_process`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketsByProcess {
    /// Every requested pid was read (or `incomplete` when `partial = true` kept partial results).
    Ok {
        /// Sockets per pid.
        by_pid: BTreeMap<u32, Vec<SocketAddress>>,
        /// True only when `partial = true` and a diagnostic/unreadable pid was skipped.
        incomplete: bool,
    },
    /// One or more reads failed.
    Err {
        /// Human-readable reason.
        reason: String,
        /// Specific failing pids when only a subset failed.
        pids: Option<Vec<u32>>,
        /// Readable pids collected alongside per-pid failures.
        by_pid: Option<BTreeMap<u32, Vec<SocketAddress>>>,
    },
}

/// One socket held by a specific pid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PidSocket {
    /// Owning pid.
    pub pid: u32,
    /// Local address.
    pub address: String,
    /// Local port.
    pub port: u16,
}

/// Outcome per job/root from [`read_job_sockets`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobSockets {
    /// Sockets read cleanly.
    Ok {
        /// Sockets held by the job or attach subtree.
        sockets: Vec<PidSocket>,
        /// Subtree process rows (for attach roots).
        rows: Option<Vec<ProcessRow>>,
    },
    /// Socket or `ps` read failed.
    Err {
        /// Failure reason.
        reason: String,
        /// Subtree process rows (still returned for attach roots when `ps` succeeded).
        rows: Option<Vec<ProcessRow>>,
    },
}

/// Outcome of [`process_folders`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessFolders {
    /// Folders read (possibly `incomplete` when `partial = true`).
    Ok {
        /// Working directory per pid.
        by_pid: BTreeMap<u32, String>,
        /// True when a diagnostic or skipped pid occurred under `partial = true`.
        incomplete: bool,
    },
    /// Read failed.
    Err {
        /// Failure reason.
        reason: String,
    },
}

/// Outcome of [`process_environment_marks`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvironmentMarks {
    /// Read succeeded (per-pid failures are reported in `unreadable`).
    Ok {
        /// Pids carrying an environment entry starting with `prefix`.
        marked: BTreeSet<u32>,
        /// Pids whose environment could not be confirmed.
        unreadable: BTreeSet<u32>,
        /// Subset of `unreadable` that had exited.
        gone: BTreeSet<u32>,
        /// Subset of `unreadable` that exec'd in place between macOS's two `ps` calls.
        changed: BTreeSet<u32>,
    },
    /// Whole read failed.
    Err {
        /// Failure reason.
        reason: String,
    },
}

fn bare_address(address: &str) -> &str {
    address.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(address)
}

/// On `127.0.0.0/8`, `::1`, or `::ffff:127.x.x.x`. `*`, `0.0.0.0`, `::`, other addresses and names are not.
pub fn is_loopback_address(address: &str) -> bool {
    let bare = bare_address(address.trim());
    if let Ok(v4) = bare.parse::<Ipv4Addr>() {
        return v4.octets()[0] == 127;
    }
    if let Ok(v6) = bare.parse::<Ipv6Addr>() {
        if v6.is_loopback() {
            return true;
        }
        if let Some(v4) = v6.to_ipv4_mapped() {
            return v4.octets()[0] == 127;
        }
    }
    false
}

/// `lsof -Fpn` output with addresses: `n127.0.0.1:5173`, `n*:3000`, `n[::1]:4321`.
pub fn parse_lsof_listening_sockets(output: &str) -> BTreeMap<u32, Vec<SocketAddress>> {
    let mut by_process: BTreeMap<u32, Vec<SocketAddress>> = BTreeMap::new();
    let mut current_pid: Option<u32> = None;
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            current_pid = rest.parse::<u32>().ok();
            if let Some(pid) = current_pid {
                by_process.entry(pid).or_default();
            }
            continue;
        }
        let Some(name) = line.strip_prefix('n') else {
            continue;
        };
        let Some(pid) = current_pid else {
            continue;
        };
        let Some(colon) = name.rfind(':') else {
            continue;
        };
        if colon == 0 {
            continue;
        }
        let Ok(port) = name[colon + 1..].parse::<u16>() else {
            continue;
        };
        if port == 0 {
            continue;
        }
        let address = bare_address(&name[..colon]).to_owned();
        by_process.entry(pid).or_default().push(SocketAddress { address, port });
    }
    by_process
}

fn hex_ipv4(hex: &str) -> Option<String> {
    if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let b0 = u8::from_str_radix(&hex[6..8], 16).ok()?;
    let b1 = u8::from_str_radix(&hex[4..6], 16).ok()?;
    let b2 = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b3 = u8::from_str_radix(&hex[0..2], 16).ok()?;
    Some(Ipv4Addr::new(b0, b1, b2, b3).to_string())
}

fn hex_ipv6(hex: &str) -> Option<String> {
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0u8; 16];
    for word in 0..4 {
        let chunk = &hex[word * 8..word * 8 + 8];
        for index in 0..4 {
            let offset = (3 - index) * 2;
            bytes[word * 4 + index] = u8::from_str_radix(&chunk[offset..offset + 2], 16).ok()?;
        }
    }
    if bytes[0..10].iter().all(|&b| b == 0) && bytes[10] == 0xff && bytes[11] == 0xff {
        return Some(format!("::ffff:{}.{}.{}.{}", bytes[12], bytes[13], bytes[14], bytes[15]));
    }
    Some(Ipv6Addr::from(bytes).to_string())
}

/// Listening sockets of a `/proc/net/tcp` (`family = 4`) or `tcp6` (`family = 6`) table: inode -> address + port.
pub fn parse_proc_net_tcp_sockets(table: &str, family: u8) -> BTreeMap<String, SocketAddress> {
    let mut listening = BTreeMap::new();
    for line in table.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 || fields[3] != LISTEN_STATE {
            continue;
        }
        let mut parts = fields[1].split(':');
        let hex_addr = parts.next().unwrap_or("");
        let hex_port = parts.next().unwrap_or("");
        let Ok(port) = u16::from_str_radix(hex_port, 16) else {
            continue;
        };
        let address = match family {
            4 => hex_ipv4(hex_addr),
            6 => hex_ipv6(hex_addr),
            _ => None,
        };
        let inode = fields[9];
        if let Some(address) = address
            && port > 0
            && inode != "0"
        {
            listening.insert(inode.to_owned(), SocketAddress { address, port });
        }
    }
    listening
}

/// One `ps -A -o pid=,ppid=,pgid=,uid=` (with optional `lstart=,comm=` identity); fails closed.
pub fn process_table(deps: &dyn SocketReaderDeps, identity: bool) -> Result<Vec<ProcessRow>, String> {
    let columns = if identity { "pid=,ppid=,pgid=,uid=,lstart=,comm=" } else { "pid=,ppid=,pgid=,uid=" };
    let args = vec!["-A".to_owned(), "-o".to_owned(), columns.to_owned()];
    let result = deps.exec("ps", &args, ExecLimits { timeout_ms: PS_TIMEOUT_MS, max_buffer: READER_MAX_BUFFER });
    let stdout = match result {
        ExecResult::Err { reason } => return Err(format!("ps: {reason}")),
        ExecResult::Ok { exit_code, .. } if exit_code != 0 => return Err(format!("ps exited {exit_code}")),
        ExecResult::Ok { stdout, .. } => stdout,
    };
    let mut rows = Vec::new();
    for line in stdout.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.len() < 4 || (!identity && words.len() != 4) {
            continue;
        }
        let (Ok(pid), Ok(ppid), Ok(pgid), Ok(uid)) =
            (words[0].parse::<u32>(), words[1].parse::<u32>(), words[2].parse::<u32>(), words[3].parse::<u32>())
        else {
            continue;
        };
        let ident = if identity && words.len() > 4 { Some(words[4..].join(" ")) } else { None };
        rows.push(ProcessRow { pid, ppid, pgid, uid, ident });
    }
    if rows.is_empty() {
        return Err("ps listed no processes".to_owned());
    }
    Ok(rows)
}

/// A job's processes: its process group, plus every descendant by parent pid (`setsid` children included).
pub fn job_process_tree(rows: &[ProcessRow], pgid: u32) -> Vec<u32> {
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for row in rows {
        children.entry(row.ppid).or_default().push(row.pid);
    }
    let mut found = BTreeSet::new();
    let mut queue: VecDeque<u32> = rows.iter().filter(|row| row.pgid == pgid).map(|row| row.pid).collect();
    while let Some(pid) = queue.pop_front() {
        if pid <= 1 || !found.insert(pid) {
            continue;
        }
        if let Some(kids) = children.get(&pid) {
            queue.extend(kids.iter().copied());
        }
    }
    found.into_iter().collect()
}

/// A process and every descendant by parent pid (unlike `job_process_tree`, not its whole process group).
pub fn process_subtree(rows: &[ProcessRow], pid: u32) -> Vec<u32> {
    if !rows.iter().any(|row| row.pid == pid) {
        return Vec::new();
    }
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for row in rows {
        children.entry(row.ppid).or_default().push(row.pid);
    }
    let mut found = BTreeSet::new();
    let mut queue = VecDeque::from([pid]);
    while let Some(next) = queue.pop_front() {
        if next <= 1 || !found.insert(next) {
            continue;
        }
        if let Some(kids) = children.get(&next) {
            queue.extend(kids.iter().copied());
        }
    }
    found.into_iter().collect()
}

fn mac_sockets(pids: &[u32], deps: &dyn SocketReaderDeps, partial: bool) -> SocketsByProcess {
    let mut list_pids = pids.to_vec();
    list_pids.push(deps.self_pid());
    let pid_arg = list_pids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let args = vec![
        "-nP".to_owned(),
        "-a".to_owned(),
        "-iTCP".to_owned(),
        "-sTCP:LISTEN".to_owned(),
        "-p".to_owned(),
        pid_arg,
        "-Fpn".to_owned(),
    ];
    let result =
        deps.exec("/usr/sbin/lsof", &args, ExecLimits { timeout_ms: LSOF_TIMEOUT_MS, max_buffer: READER_MAX_BUFFER });
    let (stdout, stderr, exit_code) = match result {
        ExecResult::Err { reason } => {
            return SocketsByProcess::Err { reason: format!("lsof: {reason}"), pids: None, by_pid: None };
        }
        ExecResult::Ok { stdout, stderr, exit_code } => (stdout, stderr, exit_code),
    };
    let noisy = !stderr.trim().is_empty();
    if noisy && !partial {
        return SocketsByProcess::Err { reason: "lsof reported a problem".to_owned(), pids: None, by_pid: None };
    }
    if exit_code != 0 && exit_code != 1 {
        return SocketsByProcess::Err { reason: format!("lsof exited {exit_code}"), pids: None, by_pid: None };
    }
    let found = parse_lsof_listening_sockets(&stdout);
    let own = found.get(&deps.self_pid()).map(Vec::as_slice).unwrap_or(&[]);
    let by_pid = pids
        .iter()
        .map(|&pid| {
            let sockets = found
                .get(&pid)
                .map(|list| list.iter().filter(|socket| !own.iter().any(|mine| mine == *socket)).cloned().collect())
                .unwrap_or_default();
            (pid, sockets)
        })
        .collect();
    SocketsByProcess::Ok { by_pid, incomplete: noisy }
}

fn linux_socket_inodes(pid: u32, deps: &dyn SocketReaderDeps) -> Result<Vec<String>, String> {
    let fds = match deps.read_dir(&format!("/proc/{pid}/fd")) {
        Ok(fds) => fds,
        Err(error) => {
            if error.code == "ENOENT" && !deps.process_exists(pid) {
                return Ok(Vec::new());
            }
            return Err(format!("fd folder of {pid} unreadable"));
        }
    };
    if fds.len() > MAX_DESIGN_JOB_FDS {
        return Err(format!("{pid} has more than {MAX_DESIGN_JOB_FDS} open files"));
    }
    let mut inodes = Vec::new();
    for fd in fds {
        let target = match deps.read_link(&format!("/proc/{pid}/fd/{fd}")) {
            Ok(target) => target,
            Err(error) => {
                if error.code == "ENOENT" {
                    continue;
                }
                return Err(format!("fd of {pid} unreadable"));
            }
        };
        if let Some(rest) = target.strip_prefix("socket:[").and_then(|s| s.strip_suffix(']'))
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            inodes.push(rest.to_owned());
        }
    }
    Ok(inodes)
}

fn linux_listening_table(deps: &dyn SocketReaderDeps) -> Result<BTreeMap<String, SocketAddress>, String> {
    let mut listening = BTreeMap::new();
    for (file, family) in [("/proc/net/tcp", 4u8), ("/proc/net/tcp6", 6u8)] {
        let table = match deps.read_file(file) {
            Ok(table) => table,
            Err(error) => {
                if family == 6 && error.code == "ENOENT" {
                    continue;
                }
                return Err(format!("{file} unreadable"));
            }
        };
        listening.extend(parse_proc_net_tcp_sockets(&table, family));
    }
    Ok(listening)
}

fn linux_sockets(pids: &[u32], deps: &dyn SocketReaderDeps, partial: bool) -> SocketsByProcess {
    let listening = match linux_listening_table(deps) {
        Ok(table) => table,
        Err(reason) => return SocketsByProcess::Err { reason, pids: None, by_pid: None },
    };
    let own: BTreeSet<String> = match linux_socket_inodes(deps.self_pid(), deps) {
        Ok(inodes) => inodes.into_iter().collect(),
        Err(_) => {
            return SocketsByProcess::Err {
                reason: "Aiden's own sockets unreadable".to_owned(),
                pids: None,
                by_pid: None,
            };
        }
    };
    let mut by_pid = BTreeMap::new();
    let mut failed = Vec::new();
    let mut reason = String::new();
    for &pid in pids {
        match linux_socket_inodes(pid, deps) {
            Err(err) => {
                failed.push(pid);
                if reason.is_empty() {
                    reason = err;
                }
            }
            Ok(inodes) => {
                let sockets: Vec<SocketAddress> = inodes
                    .into_iter()
                    .filter_map(|inode| if own.contains(&inode) { None } else { listening.get(&inode).cloned() })
                    .collect();
                by_pid.insert(pid, sockets);
            }
        }
    }
    if !failed.is_empty() && partial {
        return SocketsByProcess::Ok { by_pid, incomplete: true };
    }
    if !failed.is_empty() {
        return SocketsByProcess::Err { reason, pids: Some(failed), by_pid: Some(by_pid) };
    }
    SocketsByProcess::Ok { by_pid, incomplete: false }
}

/// Every listening TCP socket, with its address, of each of these processes.
pub fn listening_sockets_by_process(pids: &[u32], deps: &dyn SocketReaderDeps, partial: bool) -> SocketsByProcess {
    let self_pid = deps.self_pid();
    let valid: Vec<u32> =
        pids.iter().copied().filter(|&pid| pid > 1 && pid != self_pid).collect::<BTreeSet<_>>().into_iter().collect();
    if valid.is_empty() {
        return SocketsByProcess::Ok { by_pid: BTreeMap::new(), incomplete: false };
    }
    match deps.platform() {
        "darwin" => mac_sockets(&valid, deps, partial),
        "linux" => linux_sockets(&valid, deps, partial),
        _ => SocketsByProcess::Err { reason: "unsupported platform".to_owned(), pids: None, by_pid: None },
    }
}

type RowsLookup<'a> = &'a dyn Fn(&[u32]) -> Vec<ProcessRow>;

fn answer_trees(
    trees: &BTreeMap<String, Vec<u32>>,
    deps: &dyn SocketReaderDeps,
    results: &mut BTreeMap<String, JobSockets>,
    rows_of: Option<RowsLookup<'_>>,
) {
    if trees.is_empty() {
        return;
    }
    let all_pids: Vec<u32> = trees.values().flatten().copied().collect::<BTreeSet<_>>().into_iter().collect();
    let read = listening_sockets_by_process(&all_pids, deps, false);
    match read {
        SocketsByProcess::Ok { by_pid, .. } => {
            for (key, tree) in trees {
                let sockets = tree
                    .iter()
                    .flat_map(|&pid| {
                        by_pid.get(&pid).into_iter().flatten().map(move |socket| PidSocket {
                            pid,
                            address: socket.address.clone(),
                            port: socket.port,
                        })
                    })
                    .collect();
                results.insert(key.clone(), JobSockets::Ok { sockets, rows: rows_of.map(|f| f(tree)) });
            }
        }
        SocketsByProcess::Err { reason, pids, by_pid } => {
            let failed_pids: BTreeSet<u32> = pids.as_deref().into_iter().flatten().copied().collect();
            let by_pid = by_pid.unwrap_or_default();
            for (key, tree) in trees {
                if pids.is_none() || tree.iter().any(|pid| failed_pids.contains(pid)) {
                    results.insert(
                        key.clone(),
                        JobSockets::Err { reason: reason.clone(), rows: rows_of.map(|f| f(tree)) },
                    );
                } else {
                    let sockets = tree
                        .iter()
                        .flat_map(|&pid| {
                            by_pid.get(&pid).into_iter().flatten().map(move |socket| PidSocket {
                                pid,
                                address: socket.address.clone(),
                                port: socket.port,
                            })
                        })
                        .collect();
                    results.insert(key.clone(), JobSockets::Ok { sockets, rows: rows_of.map(|f| f(tree)) });
                }
            }
        }
    }
}

/// Each job's listening sockets from one `ps` and one socket read (plus a separate read for `roots`).
pub fn read_job_sockets(
    groups: &BTreeMap<String, u32>,
    deps: &dyn SocketReaderDeps,
    roots: Option<&BTreeMap<String, u32>>,
) -> BTreeMap<String, JobSockets> {
    let mut results = BTreeMap::new();
    let has_roots = roots.is_some_and(|r| !r.is_empty());
    if groups.is_empty() && !has_roots {
        return results;
    }
    let rows = match process_table(deps, has_roots) {
        Ok(rows) => rows,
        Err(reason) => {
            for key in groups.keys() {
                results.insert(key.clone(), JobSockets::Err { reason: reason.clone(), rows: None });
            }
            if let Some(roots) = roots {
                for key in roots.keys() {
                    results.insert(key.clone(), JobSockets::Err { reason: reason.clone(), rows: None });
                }
            }
            return results;
        }
    };
    let group_trees: BTreeMap<String, Vec<u32>> =
        groups.iter().map(|(id, &pgid)| (id.clone(), job_process_tree(&rows, pgid))).collect();
    answer_trees(&group_trees, deps, &mut results, None);
    if let Some(roots) = roots
        && !roots.is_empty()
    {
        let by_pid: BTreeMap<u32, &ProcessRow> = rows.iter().map(|row| (row.pid, row)).collect();
        let root_trees: BTreeMap<String, Vec<u32>> =
            roots.iter().map(|(key, &pid)| (key.clone(), process_subtree(&rows, pid))).collect();
        let rows_of = |tree: &[u32]| tree.iter().filter_map(|pid| by_pid.get(pid).map(|row| (*row).clone())).collect();
        answer_trees(&root_trees, deps, &mut results, Some(&rows_of));
    }
    results
}

/// `lsof -d cwd -Fpn` output: a `p<pid>` line, then `n<folder>`.
pub fn parse_lsof_cwd(output: &str) -> BTreeMap<u32, String> {
    let mut by_pid = BTreeMap::new();
    let mut current_pid: Option<u32> = None;
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            current_pid = rest.parse::<u32>().ok().filter(|&pid| pid > 0);
            continue;
        }
        if let Some(rest) = line.strip_prefix('n')
            && !rest.is_empty()
            && let Some(pid) = current_pid
        {
            by_pid.entry(pid).or_insert_with(|| rest.to_owned());
        }
    }
    by_pid
}

/// Each process's working folder.
pub fn process_folders(
    pids: &[u32],
    deps: &dyn SocketReaderDeps,
    uid: u32,
    max_pids: usize,
    partial: bool,
) -> ProcessFolders {
    let wanted: Vec<u32> = pids.iter().copied().filter(|&pid| pid > 1).collect::<BTreeSet<_>>().into_iter().collect();
    if wanted.len() > max_pids {
        return ProcessFolders::Err { reason: "too many processes".to_owned() };
    }
    let mut by_pid = BTreeMap::new();
    if wanted.is_empty() {
        return ProcessFolders::Ok { by_pid, incomplete: false };
    }
    match deps.platform() {
        "darwin" => {
            let mut args = vec![
                "-nP".to_owned(),
                "-a".to_owned(),
                "-d".to_owned(),
                "cwd".to_owned(),
                "-Fpn".to_owned(),
                "-u".to_owned(),
                uid.to_string(),
            ];
            if wanted.len() <= MAX_NAMED_FOLDER_PIDS {
                args.push("-p".to_owned());
                args.push(wanted.iter().map(u32::to_string).collect::<Vec<_>>().join(","));
            }
            let result = deps.exec(
                "/usr/sbin/lsof",
                &args,
                ExecLimits { timeout_ms: LSOF_TIMEOUT_MS, max_buffer: READER_MAX_BUFFER },
            );
            let (stdout, stderr, exit_code) = match result {
                ExecResult::Err { reason } => return ProcessFolders::Err { reason: format!("lsof: {reason}") },
                ExecResult::Ok { stdout, stderr, exit_code } => (stdout, stderr, exit_code),
            };
            if exit_code != 0 && exit_code != 1 {
                return ProcessFolders::Err { reason: format!("lsof exited {exit_code}") };
            }
            let noisy = !stderr.trim().is_empty();
            if noisy && !partial {
                return ProcessFolders::Err { reason: "lsof reported a problem".to_owned() };
            }
            let found = parse_lsof_cwd(&stdout);
            for pid in wanted {
                if let Some(folder) = found.get(&pid) {
                    by_pid.insert(pid, folder.clone());
                }
            }
            ProcessFolders::Ok { by_pid, incomplete: noisy }
        }
        "linux" => {
            let mut skipped = false;
            for pid in wanted {
                match deps.read_link(&format!("/proc/{pid}/cwd")) {
                    Ok(folder) => {
                        by_pid.insert(pid, folder);
                    }
                    Err(error) => {
                        if !matches!(error.code.as_str(), "EACCES" | "ENOENT" | "EPERM") || !partial {
                            return ProcessFolders::Err { reason: format!("cwd of {pid} unreadable") };
                        }
                        skipped = true;
                    }
                }
            }
            ProcessFolders::Ok { by_pid, incomplete: skipped }
        }
        _ => ProcessFolders::Err { reason: "unsupported platform".to_owned() },
    }
}

/// Each process's name from `ps -o pid=,comm= -p <list>`; fails closed.
pub fn process_names(pids: &[u32], deps: &dyn SocketReaderDeps) -> Result<BTreeMap<u32, String>, String> {
    let wanted: Vec<u32> = pids.iter().copied().filter(|&pid| pid > 1).collect::<BTreeSet<_>>().into_iter().collect();
    let mut by_pid = BTreeMap::new();
    if wanted.is_empty() {
        return Ok(by_pid);
    }
    let args = vec![
        "-o".to_owned(),
        "pid=,comm=".to_owned(),
        "-p".to_owned(),
        wanted.iter().map(u32::to_string).collect::<Vec<_>>().join(","),
    ];
    let result = deps.exec("ps", &args, ExecLimits { timeout_ms: PS_TIMEOUT_MS, max_buffer: READER_MAX_BUFFER });
    let (stdout, exit_code) = match result {
        ExecResult::Err { reason } => return Err(format!("ps: {reason}")),
        ExecResult::Ok { stdout, exit_code, .. } => (stdout, exit_code),
    };
    if exit_code != 0 && exit_code != 1 {
        return Err(format!("ps exited {exit_code}"));
    }
    let wanted_set: BTreeSet<u32> = wanted.into_iter().collect();
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some((pid_str, rest)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        let name = rest.trim().split('/').rfind(|segment| !segment.is_empty()).unwrap_or("");
        if wanted_set.contains(&pid) && !name.is_empty() {
            by_pid.insert(pid, name.chars().take(PROCESS_NAME_MAX).collect());
        }
    }
    Ok(by_pid)
}

/// The processes of `uid` that hold a listening TCP socket on `port`.
pub fn port_holders(port: u16, uid: u32, deps: &dyn SocketReaderDeps) -> Result<Vec<u32>, String> {
    if port == 0 {
        return Err("bad port".to_owned());
    }
    match deps.platform() {
        "darwin" => {
            let args = vec![
                "-nP".to_owned(),
                "-a".to_owned(),
                format!("-iTCP:{port}"),
                "-sTCP:LISTEN".to_owned(),
                "-u".to_owned(),
                uid.to_string(),
                "-Fpn".to_owned(),
            ];
            let result = deps.exec(
                "/usr/sbin/lsof",
                &args,
                ExecLimits { timeout_ms: LSOF_TIMEOUT_MS, max_buffer: READER_MAX_BUFFER },
            );
            let (stdout, stderr, exit_code) = match result {
                ExecResult::Err { reason } => return Err(format!("lsof: {reason}")),
                ExecResult::Ok { stdout, stderr, exit_code } => (stdout, stderr, exit_code),
            };
            if !stderr.trim().is_empty() {
                return Err("lsof reported a problem".to_owned());
            }
            if exit_code != 0 && exit_code != 1 {
                return Err(format!("lsof exited {exit_code}"));
            }
            let found = parse_lsof_listening_sockets(&stdout);
            Ok(found
                .into_iter()
                .filter_map(|(pid, sockets)| sockets.iter().any(|socket| socket.port == port).then_some(pid))
                .collect())
        }
        "linux" => {
            let listening = linux_listening_table(deps)?;
            let inodes: BTreeSet<String> =
                listening.into_iter().filter_map(|(inode, socket)| (socket.port == port).then_some(inode)).collect();
            if inodes.is_empty() {
                return Ok(Vec::new());
            }
            let rows = process_table(deps, false)?;
            let mine: Vec<u32> = rows.iter().filter(|row| row.uid == uid && row.pid > 1).map(|row| row.pid).collect();
            if mine.len() > MAX_SCAN_PIDS {
                return Err("too many processes".to_owned());
            }
            let mut pids = Vec::new();
            let mut held = BTreeSet::new();
            let mut unreadable = BTreeSet::new();
            for pid in mine {
                match linux_socket_inodes(pid, deps) {
                    Err(_) => {
                        unreadable.insert(pid);
                    }
                    Ok(read_inodes) => {
                        let mine_here: Vec<String> =
                            read_inodes.into_iter().filter(|inode| inodes.contains(inode)).collect();
                        if !mine_here.is_empty() {
                            pids.push(pid);
                        }
                        for inode in mine_here {
                            held.insert(inode);
                        }
                    }
                }
            }
            if !unreadable.is_empty() && inodes.iter().any(|inode| !held.contains(inode)) {
                return Err(format!("a holder of port {port} couldn't be read"));
            }
            if !unreadable.is_empty() {
                let parent: BTreeMap<u32, u32> = rows.iter().map(|row| (row.pid, row.ppid)).collect();
                let holding: BTreeSet<u32> = pids.iter().copied().collect();
                for &pid in &pids {
                    let mut seen = BTreeSet::new();
                    let mut outermost = pid;
                    while let Some(&ppid) = parent.get(&outermost)
                        && holding.contains(&ppid)
                        && seen.insert(outermost)
                    {
                        outermost = ppid;
                    }
                    if parent.get(&outermost).is_some_and(|ppid| unreadable.contains(ppid)) {
                        return Err(format!("the process above port {port}'s holder couldn't be read"));
                    }
                }
            }
            Ok(pids)
        }
        _ => Err("unsupported platform".to_owned()),
    }
}

/// Which of these processes started with an environment entry beginning with `prefix`.
pub fn process_environment_marks(pids: &[u32], prefix: &str, deps: &dyn SocketReaderDeps) -> EnvironmentMarks {
    let wanted: Vec<u32> = pids.iter().copied().filter(|&pid| pid > 1).collect::<BTreeSet<_>>().into_iter().collect();
    let mut marked = BTreeSet::new();
    let mut unreadable = BTreeSet::new();
    let mut gone = BTreeSet::new();
    let mut changed = BTreeSet::new();
    if wanted.is_empty() {
        return EnvironmentMarks::Ok { marked, unreadable, gone, changed };
    }
    if wanted.len() > MAX_SCAN_PIDS {
        return EnvironmentMarks::Err { reason: "too many processes".to_owned() };
    }
    match deps.platform() {
        "linux" => {
            for pid in wanted {
                match deps.read_file(&format!("/proc/{pid}/environ")) {
                    Ok(env_text) => {
                        if env_text.split('\0').any(|entry| entry.starts_with(prefix)) {
                            marked.insert(pid);
                        }
                    }
                    Err(_) => {
                        unreadable.insert(pid);
                        if !deps.process_exists(pid) {
                            gone.insert(pid);
                        }
                    }
                }
            }
            EnvironmentMarks::Ok { marked, unreadable, gone, changed }
        }
        "darwin" => {
            let list = wanted.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
            let limits = ExecLimits { timeout_ms: PS_TIMEOUT_MS, max_buffer: 32 * 1024 * 1024 };
            let with_env = deps.exec(
                "ps",
                &[
                    "-E".to_owned(),
                    "-ww".to_owned(),
                    "-o".to_owned(),
                    "pid=,command=".to_owned(),
                    "-p".to_owned(),
                    list.clone(),
                ],
                limits,
            );
            let plain = deps.exec(
                "ps",
                &["-ww".to_owned(), "-o".to_owned(), "pid=,command=".to_owned(), "-p".to_owned(), list],
                limits,
            );
            let full_stdout = match with_env {
                ExecResult::Err { reason } => return EnvironmentMarks::Err { reason: format!("ps: {reason}") },
                ExecResult::Ok { exit_code, .. } if exit_code != 0 && exit_code != 1 => {
                    return EnvironmentMarks::Err { reason: format!("ps exited {exit_code}") };
                }
                ExecResult::Ok { stdout, .. } => stdout,
            };
            let bare_stdout = match plain {
                ExecResult::Err { reason } => return EnvironmentMarks::Err { reason: format!("ps: {reason}") },
                ExecResult::Ok { exit_code, .. } if exit_code != 0 && exit_code != 1 => {
                    return EnvironmentMarks::Err { reason: format!("ps exited {exit_code}") };
                }
                ExecResult::Ok { stdout, .. } => stdout,
            };
            let parse_lines = |stdout: &str| {
                let mut by_pid = BTreeMap::new();
                for line in stdout.lines() {
                    let trimmed = line.trim_start();
                    let Some((pid_str, rest)) = trimmed.split_once(' ') else {
                        continue;
                    };
                    if !pid_str.is_empty()
                        && pid_str.bytes().all(|b| b.is_ascii_digit())
                        && let Ok(pid) = pid_str.parse::<u32>()
                    {
                        by_pid.insert(pid, rest.to_owned());
                    }
                }
                by_pid
            };
            let full = parse_lines(&full_stdout);
            let bare = parse_lines(&bare_stdout);
            for pid in wanted {
                let line = full.get(&pid);
                let command = bare.get(&pid);
                match (line, command) {
                    (Some(line), Some(command)) if line.starts_with(command.as_str()) && line.len() > command.len() => {
                        if line[command.len()..].split_whitespace().any(|entry| entry.starts_with(prefix)) {
                            marked.insert(pid);
                        }
                    }
                    (line, command) => {
                        unreadable.insert(pid);
                        if command.is_none() {
                            gone.insert(pid);
                        } else if let (Some(line), Some(command)) = (line, command)
                            && !line.starts_with(command.as_str())
                        {
                            changed.insert(pid);
                        }
                    }
                }
            }
            EnvironmentMarks::Ok { marked, unreadable, gone, changed }
        }
        _ => EnvironmentMarks::Err { reason: "unsupported platform".to_owned() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    static SPAWN_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[cfg(unix)]
    fn sh(script: &str) -> Vec<String> {
        vec!["-c".to_owned(), script.to_owned()]
    }

    #[cfg(unix)]
    #[test]
    fn exec_bounded_success_captures_stdout_stderr_and_zero_exit() {
        let _guard = SPAWN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let deps = default_socket_reader_deps();
        let res = deps.exec(
            "/bin/sh",
            &sh("printf 'hello out'; printf 'hello err' >&2"),
            ExecLimits { timeout_ms: 2_000, max_buffer: 4096 },
        );
        assert_eq!(
            res,
            ExecResult::Ok { stdout: "hello out".to_owned(), stderr: "hello err".to_owned(), exit_code: 0 }
        );
    }

    #[cfg(unix)]
    #[test]
    fn exec_bounded_nonzero_exit_preserves_output_and_exit_code() {
        let _guard = SPAWN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let deps = default_socket_reader_deps();
        let res = deps.exec(
            "/bin/sh",
            &sh("printf 'out'; printf 'err' >&2; exit 7"),
            ExecLimits { timeout_ms: 2_000, max_buffer: 4096 },
        );
        assert_eq!(res, ExecResult::Ok { stdout: "out".to_owned(), stderr: "err".to_owned(), exit_code: 7 });
    }

    #[cfg(unix)]
    #[test]
    fn exec_bounded_timeout_kills_child_and_preserves_partial_stdout() {
        let _guard = SPAWN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let clock = SystemClock::new();
        let start = clock.monotonic();
        let raw = exec_bounded_raw(
            "/bin/sh",
            &sh("echo before-timeout; sleep 5"),
            ExecLimits { timeout_ms: 150, max_buffer: 4096 },
        );
        let elapsed = clock.monotonic().saturating_sub(start);
        assert_eq!(raw.result, ExecResult::Err { reason: "timeout" });
        assert!(elapsed < Duration::from_secs(2), "timeout took {elapsed:?}");
        assert!(raw.partial_stdout.contains("before-timeout"), "partial_stdout={:?}", raw.partial_stdout);
    }

    #[cfg(unix)]
    #[test]
    fn exec_bounded_timeout_bounds_reader_wait_when_grandchild_holds_stdout_open() {
        let _guard = SPAWN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let clock = SystemClock::new();
        let start = clock.monotonic();
        let raw =
            exec_bounded_raw("/bin/sh", &sh("sleep 1 & echo hi"), ExecLimits { timeout_ms: 150, max_buffer: 4096 });
        let elapsed = clock.monotonic().saturating_sub(start);
        assert_eq!(raw.result, ExecResult::Err { reason: "timeout" });
        assert!(elapsed < Duration::from_secs(2), "reader wait exceeded deadline: {elapsed:?}");
        assert!(raw.partial_stdout.contains("hi"), "partial_stdout={:?}", raw.partial_stdout);
    }

    #[cfg(unix)]
    #[test]
    fn exec_bounded_max_buffer_overflow_returns_max_buffer_and_keeps_partial_stdout() {
        let _guard = SPAWN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let raw = exec_bounded_raw(
            "/bin/sh",
            &sh("printf '%012000d' 0"),
            ExecLimits { timeout_ms: 2_000, max_buffer: 9_000 },
        );
        assert_eq!(raw.result, ExecResult::Err { reason: "max-buffer" });
        assert!(raw.partial_stdout.len() <= 9_000);
        assert!(!raw.partial_stdout.is_empty(), "expected first chunk preserved before overflow");
    }

    #[cfg(unix)]
    #[test]
    fn exec_bounded_signal_termination_returns_timeout_and_preserves_partial_stdout() {
        let _guard = SPAWN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let raw = exec_bounded_raw(
            "/bin/sh",
            &sh("echo before-signal; kill -9 $$"),
            ExecLimits { timeout_ms: 2_000, max_buffer: 4096 },
        );
        assert_eq!(raw.result, ExecResult::Err { reason: "timeout" });
        assert!(raw.partial_stdout.contains("before-signal"), "partial_stdout={:?}", raw.partial_stdout);
    }

    #[test]
    fn exec_bounded_spawn_failure_returns_error() {
        #[cfg(unix)]
        let _guard = SPAWN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let deps = default_socket_reader_deps();
        let res = deps.exec(
            "/nonexistent/aiden-listening-ports-missing-bin",
            &[],
            ExecLimits { timeout_ms: 500, max_buffer: 4096 },
        );
        assert_eq!(res, ExecResult::Err { reason: "error" });
    }

    #[test]
    fn fs_error_from_io_maps_posix_codes() {
        assert_eq!(fs_error_from_io(&std::io::Error::from(std::io::ErrorKind::NotFound)), FsError::new("ENOENT"));
        assert_eq!(
            fs_error_from_io(&std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
            FsError::new("EACCES")
        );
        assert_eq!(fs_error_from_io(&std::io::Error::from(std::io::ErrorKind::BrokenPipe)), FsError::new("EIO"));
        #[cfg(unix)]
        {
            let eperm = std::io::Error::from_raw_os_error(rustix::io::Errno::PERM.raw_os_error());
            assert_eq!(fs_error_from_io(&eperm), FsError::new("EPERM"));
            let eacces = std::io::Error::from_raw_os_error(rustix::io::Errno::ACCESS.raw_os_error());
            assert_eq!(fs_error_from_io(&eacces), FsError::new("EACCES"));
        }
    }

    #[test]
    fn default_deps_fs_reads_lossy_utf8_and_reports_enoent() {
        let deps = default_socket_reader_deps();
        assert_eq!(deps.self_pid(), std::process::id());
        #[cfg(target_os = "macos")]
        assert_eq!(deps.platform(), "darwin");
        #[cfg(target_os = "linux")]
        assert_eq!(deps.platform(), "linux");

        let dir = tempfile::tempdir().expect("tempdir");
        let environ_file = dir.path().join("environ");
        std::fs::write(&environ_file, b"PATH=/bin\0BAD=\xff\xfe\0AIDEN_BACKGROUND_JOB=job_1\0").expect("write");

        let text = deps.read_file(environ_file.to_str().expect("utf8 path")).expect("lossy read");
        assert!(text.split('\0').any(|entry| entry == "AIDEN_BACKGROUND_JOB=job_1"));
        assert!(text.contains('\u{FFFD}'));

        let entries = deps.read_dir(dir.path().to_str().expect("utf8 dir")).expect("read_dir");
        assert!(entries.iter().any(|name| name == "environ"));

        #[cfg(unix)]
        {
            let link_path = dir.path().join("cwd");
            std::os::unix::fs::symlink(&environ_file, &link_path).expect("symlink");
            let target = deps.read_link(link_path.to_str().expect("utf8 link")).expect("read_link");
            assert_eq!(target, environ_file.to_str().expect("utf8 path"));
        }

        let missing = dir.path().join("does-not-exist");
        let missing_str = missing.to_str().expect("utf8 missing");
        assert_eq!(deps.read_file(missing_str), Err(FsError::new("ENOENT")));
        assert_eq!(deps.read_dir(missing_str), Err(FsError::new("ENOENT")));
        assert_eq!(deps.read_link(missing_str), Err(FsError::new("ENOENT")));
    }

    #[cfg(unix)]
    #[test]
    fn default_deps_process_exists_checks_live_and_reaped_pids() {
        let _guard = SPAWN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let deps = default_socket_reader_deps();
        assert!(deps.process_exists(std::process::id()));
        assert!(!deps.process_exists(0));
        assert!(!deps.process_exists(u32::MAX));

        let mut short = Command::new("/bin/sh")
            .args(["-c", "sleep 5"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child");
        let pid = short.id();
        assert!(deps.process_exists(pid), "live child {pid} should exist");
        drop(short.kill());
        drop(short.wait());
        assert!(!deps.process_exists(pid), "reaped child {pid} should not exist");
    }
}
