//! Attaching to a dev server the person already runs (`app-attach.ts`, design mode 2c D6–D9).
//!
//! Every decision comes from the process and socket tables. Nothing here makes an HTTP request,
//! opens a TCP connection, or looks up a name.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::app_server_a::listening_ports::{
    EnvironmentMarks, MAX_SCAN_PIDS, ProcessFolders, ProcessRow, SocketAddress, SocketReaderDeps, SocketsByProcess,
    is_loopback_address, listening_sockets_by_process, port_holders, process_environment_marks, process_folders,
    process_names, process_subtree, process_table,
};
use crate::app_server_a::server_core::{BACKGROUND_JOB_MARKER, relative_inside_posix};

const ATTACH_URL_MAX: usize = 256;
const MIN_ATTACH_PORT: u16 = 1024;
const MAX_ROWS: usize = 20;
const MAX_FOLDER_CHARS: usize = 200;
const MAX_REBIND_PIDS: usize = 256;

/// Ports never listed or attached (D6): remote debugging, Node inspector, Vite legacy HMR.
pub const ATTACH_EXCLUDED_PORTS: [u16; 3] = [9222, 9229, 24678];

/// Parsed `apps[].url` from `.aiden/canvas.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAttachUrl {
    /// Display URL without trailing slash.
    pub url: String,
    /// Explicit port in `1024..=65535`.
    pub port: u16,
}

/// Parses an `apps[].url` from `.aiden/canvas.json` (D7): `http://(localhost|127.0.0.1|[::1]):<port>[/]`.
pub fn parse_attach_url(text: &str) -> Option<ParsedAttachUrl> {
    if text.len() > ATTACH_URL_MAX {
        return None;
    }
    let rest = text.strip_prefix("http://")?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (host, port_str) = if let Some(after) = rest.strip_prefix("[::1]:") {
        ("[::1]", after)
    } else if let Some(after) = rest.strip_prefix("localhost:") {
        ("localhost", after)
    } else {
        ("127.0.0.1", rest.strip_prefix("127.0.0.1:")?)
    };
    if port_str.is_empty() || port_str.len() > 5 || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port_num = port_str.parse::<u32>().ok()?;
    if !(u32::from(MIN_ATTACH_PORT)..=65_535).contains(&port_num) {
        return None;
    }
    Some(ParsedAttachUrl { url: format!("http://{host}:{port_str}"), port: port_num as u16 })
}

fn is_ipv4_loopback_exact(address: &str) -> bool {
    address == "127.0.0.1" || address == "::ffff:127.0.0.1"
}

/// Every origin a server holding `sockets` can be loaded at on `port`: `127.0.0.1` (or mapped) and `::1`.
pub fn attach_origins(sockets: &[SocketAddress], port: u16) -> Vec<String> {
    let mut origins = Vec::new();
    if sockets.iter().any(|s| s.port == port && is_ipv4_loopback_exact(&s.address)) {
        origins.push(format!("http://127.0.0.1:{port}"));
    }
    if sockets.iter().any(|s| s.port == port && s.address == "::1") {
        origins.push(format!("http://[::1]:{port}"));
    }
    origins
}

/// The origin Aiden registers for an attached server (A-M2): `127.0.0.1` when held, else `[::1]`, else `None`.
pub fn attach_origin(sockets: &[SocketAddress], port: u16) -> Option<String> {
    attach_origins(sockets, port).into_iter().next()
}

/// Why a discovered running server row cannot be connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunningServerWhy {
    /// Bound beyond loopback.
    BeyondLoopback,
    /// Loopback address other than 127.0.0.1 / ::1.
    OtherAddress,
    /// Child process owned by another uid.
    OtherUser,
    /// App root already running or connected.
    AlreadyRunning,
}

/// One row of Connect running server... (`DesignAppRunningServer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAppRunningServer {
    /// Port number.
    pub port: u16,
    /// Outermost holder pid.
    pub pid: u32,
    /// Canonical loopback origin when connectable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Deepest app root holding the folder, or the folder itself.
    pub app_root: String,
    /// Process folder relative to workspace (POSIX, capped to 200 chars).
    pub folder: String,
    /// Process name (capped to 64 chars).
    pub process_name: String,
    /// Whether this server can be connected.
    pub connectable: bool,
    /// Refusal reason when `connectable` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<RunningServerWhy>,
}

/// Minimal `lstat` result required by [`AttachScanDeps`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttachLstatInfo {
    /// Whether the entry is a directory.
    pub is_dir: bool,
    /// Whether the entry is a symlink.
    pub is_symlink: bool,
}

/// Platform and service seams for attach scanning, checks, re-binds, and tick re-checks.
pub trait AttachScanDeps: Send + Sync {
    /// Process/socket table reader.
    fn reader(&self) -> &dyn SocketReaderDeps;
    /// Current user's uid.
    fn uid(&self) -> u32;
    /// Aiden's own pid.
    fn self_pid(&self) -> u32;
    /// Canonicalize path.
    fn realpath(&self, target: &str) -> Result<String, String>;
    /// Lstat path without following symlinks.
    fn lstat(&self, target: &str) -> Result<AttachLstatInfo, String>;
    /// Excluded ports (fixed list plus renderer port).
    fn excluded_ports(&self) -> HashSet<u16>;
    /// Pids owned by Aiden background jobs.
    fn owned_pids(&self, rows: &[ProcessRow]) -> HashSet<u32>;
    /// Terminal drawer shell pids (whose children belong to the person).
    fn terminal_shell_pids(&self) -> Vec<u32>;
}

/// Callback returning background-job owned pids from a process table snapshot.
pub type OwnedPidsFn = Box<dyn Fn(&[ProcessRow]) -> HashSet<u32> + Send + Sync>;

/// Default OS-backed [`AttachScanDeps`] for real-process usage.
pub struct RealAttachScanDeps<R: SocketReaderDeps> {
    /// Socket reader.
    pub reader: R,
    /// User uid.
    pub uid: u32,
    /// Aiden's own pid.
    pub self_pid: u32,
    /// Extra excluded ports.
    pub excluded: HashSet<u16>,
    /// Optional owned-pids provider.
    pub owned_fn: Option<OwnedPidsFn>,
    /// Terminal shell pids.
    pub terminal_shells: Vec<u32>,
}

impl<R: SocketReaderDeps> AttachScanDeps for RealAttachScanDeps<R> {
    fn reader(&self) -> &dyn SocketReaderDeps {
        &self.reader
    }

    fn uid(&self) -> u32 {
        self.uid
    }

    fn self_pid(&self) -> u32 {
        self.self_pid
    }

    fn realpath(&self, target: &str) -> Result<String, String> {
        std::fs::canonicalize(target).map(|p| p.to_string_lossy().into_owned()).map_err(|e| e.to_string())
    }

    fn lstat(&self, target: &str) -> Result<AttachLstatInfo, String> {
        let meta = std::fs::symlink_metadata(target).map_err(|e| e.to_string())?;
        let is_symlink = meta.file_type().is_symlink();
        Ok(AttachLstatInfo { is_dir: !is_symlink && meta.is_dir(), is_symlink })
    }

    fn excluded_ports(&self) -> HashSet<u16> {
        self.excluded.clone()
    }

    fn owned_pids(&self, rows: &[ProcessRow]) -> HashSet<u32> {
        match &self.owned_fn {
            Some(f) => f(rows),
            None => HashSet::new(),
        }
    }

    fn terminal_shell_pids(&self) -> Vec<u32> {
        self.terminal_shells.clone()
    }
}

fn aiden_processes(rows: &[ProcessRow], deps: &dyn AttachScanDeps) -> HashSet<u32> {
    let mut aiden: HashSet<u32> = process_subtree(rows, deps.self_pid()).into_iter().collect();
    aiden.insert(deps.self_pid());
    for shell in deps.terminal_shell_pids() {
        if shell == deps.self_pid() || !aiden.contains(&shell) {
            continue;
        }
        for pid in process_subtree(rows, shell) {
            aiden.remove(&pid);
        }
    }
    for pid in deps.owned_pids(rows) {
        aiden.insert(pid);
    }
    aiden
}

fn job_marker_prefix() -> String {
    format!("{BACKGROUND_JOB_MARKER}=")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobMarkVerdict {
    Clear,
    Marked,
    Unreadable,
}

fn job_mark_verdict(subtree: &[u32], deps: &dyn AttachScanDeps) -> JobMarkVerdict {
    let prefix = job_marker_prefix();
    match process_environment_marks(subtree, &prefix, deps.reader()) {
        EnvironmentMarks::Err { .. } => JobMarkVerdict::Unreadable,
        EnvironmentMarks::Ok { marked, unreadable, .. } => {
            if subtree.iter().any(|pid| marked.contains(pid)) {
                JobMarkVerdict::Marked
            } else if subtree.iter().any(|pid| unreadable.contains(pid)) {
                JobMarkVerdict::Unreadable
            } else {
                JobMarkVerdict::Clear
            }
        }
    }
}

fn is_excluded_port(port: u16, deps: &dyn AttachScanDeps) -> bool {
    port < MIN_ATTACH_PORT || ATTACH_EXCLUDED_PORTS.contains(&port) || deps.excluded_ports().contains(&port)
}

fn outermost_holders(rows: &[ProcessRow], holders: &[u32]) -> Vec<u32> {
    let parent: HashMap<u32, u32> = rows.iter().map(|r| (r.pid, r.ppid)).collect();
    let set: HashSet<u32> = holders.iter().copied().collect();
    holders
        .iter()
        .copied()
        .filter(|&pid| {
            let mut seen = HashSet::new();
            let mut up = parent.get(&pid).copied();
            while let Some(p) = up {
                if p <= 1 || !seen.insert(p) {
                    break;
                }
                if set.contains(&p) {
                    return false;
                }
                up = parent.get(&p).copied();
            }
            true
        })
        .collect()
}

/// The deepest root holding `folder` (both workspace-relative POSIX), else `folder` itself (B-M3).
pub fn deepest_root(roots: &[String], folder: &str) -> String {
    let mut best: Option<&str> = None;
    for root in roots {
        let inside = root == "." || folder == root || folder.starts_with(&format!("{root}/"));
        if inside && best.is_none_or(|b| b == "." || root.len() > b.len()) {
            best = Some(root.as_str());
        }
    }
    best.unwrap_or(folder).to_owned()
}

enum SubtreeVerdict {
    Ok { origin: String, held: Vec<String> },
    Err(RunningServerWhy),
}

fn judge_subtree<'a>(
    rows: &[ProcessRow],
    holder: u32,
    port: u16,
    uid: u32,
    sockets_of: &dyn Fn(u32) -> &'a [SocketAddress],
) -> SubtreeVerdict {
    let uid_of: HashMap<u32, u32> = rows.iter().map(|r| (r.pid, r.uid)).collect();
    let subtree = process_subtree(rows, holder);
    if subtree.iter().any(|pid| uid_of.get(pid).copied() != Some(uid)) {
        return SubtreeVerdict::Err(RunningServerWhy::OtherUser);
    }
    let sockets: Vec<SocketAddress> = subtree.iter().flat_map(|&pid| sockets_of(pid).iter().cloned()).collect();
    if sockets.iter().any(|s| !is_loopback_address(&s.address)) {
        return SubtreeVerdict::Err(RunningServerWhy::BeyondLoopback);
    }
    let Some(origin) = attach_origin(&sockets, port) else {
        return SubtreeVerdict::Err(RunningServerWhy::OtherAddress);
    };
    let mut held = Vec::new();
    let mut seen = HashSet::new();
    for s in &sockets {
        if s.port == port && seen.insert(s.address.clone()) {
            held.push(s.address.clone());
        }
    }
    SubtreeVerdict::Ok { origin, held }
}

fn short_folder(folder: &str) -> String {
    if folder.chars().count() > MAX_FOLDER_CHARS {
        let mut s: String = folder.chars().take(MAX_FOLDER_CHARS - 1).collect();
        s.push('…');
        s
    } else {
        folder.to_owned()
    }
}

/// Input to [`scan_running_servers`].
pub struct ScanRunningServersInput<'a> {
    /// Workspace path.
    pub workspace_path: &'a str,
    /// Known app roots (POSIX relative).
    pub roots: &'a [String],
    /// App roots currently running or connected.
    pub busy_roots: &'a HashSet<String>,
}

/// Result of [`scan_running_servers`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanRunningServersResult {
    /// Scan succeeded.
    Ok {
        /// True if partial data was returned due to diagnostics or unreadable entries.
        incomplete: bool,
        /// Discovered servers sorted by port, at most 20.
        servers: Vec<DesignAppRunningServer>,
    },
    /// Scan failed closed.
    Failed,
}

/// Connect running server... (D6): discover loopback servers run by this user from this workspace.
pub fn scan_running_servers(
    input: &ScanRunningServersInput<'_>,
    deps: &dyn AttachScanDeps,
) -> ScanRunningServersResult {
    let Ok(rows) = process_table(deps.reader(), false) else {
        return ScanRunningServersResult::Failed;
    };
    let aiden = aiden_processes(&rows, deps);
    let mine: Vec<&ProcessRow> = rows.iter().filter(|r| r.uid == deps.uid() && r.pid > 1).collect();
    let kept: Vec<u32> = mine.iter().filter(|r| !aiden.contains(&r.pid)).map(|r| r.pid).collect();
    let (folders_by_pid, folders_incomplete) =
        match process_folders(&kept, deps.reader(), deps.uid(), MAX_SCAN_PIDS, true) {
            ProcessFolders::Ok { by_pid, incomplete } => (by_pid, incomplete),
            ProcessFolders::Err { .. } => return ScanRunningServersResult::Failed,
        };
    let Ok(workspace_real) = deps.realpath(input.workspace_path) else {
        return ScanRunningServersResult::Failed;
    };
    let workspace_real_path = Path::new(&workspace_real);
    let mut inside: BTreeMap<u32, String> = BTreeMap::new();
    for (pid, folder) in folders_by_pid {
        if let Some(rel) = relative_inside_posix(workspace_real_path, Path::new(&folder)) {
            inside.insert(pid, rel);
        }
    }
    let my_pids: HashSet<u32> = mine.iter().map(|r| r.pid).collect();
    let mut subtree_pids: BTreeSet<u32> = BTreeSet::new();
    for &pid in inside.keys() {
        for member in process_subtree(&rows, pid) {
            if my_pids.contains(&member) {
                subtree_pids.insert(member);
            }
        }
    }
    for &pid in &aiden {
        if my_pids.contains(&pid) && pid != deps.self_pid() {
            subtree_pids.insert(pid);
        }
    }
    if subtree_pids.len() > MAX_SCAN_PIDS {
        return ScanRunningServersResult::Failed;
    }
    let subtree_vec: Vec<u32> = subtree_pids.into_iter().collect();
    let (sockets_by_pid, read_incomplete) = match listening_sockets_by_process(&subtree_vec, deps.reader(), true) {
        SocketsByProcess::Ok { by_pid, incomplete } => (by_pid, incomplete),
        SocketsByProcess::Err { .. } => return ScanRunningServersResult::Failed,
    };
    let empty_sockets: Vec<SocketAddress> = Vec::new();
    let sockets_of =
        |pid: u32| -> &[SocketAddress] { sockets_by_pid.get(&pid).map(Vec::as_slice).unwrap_or(&empty_sockets) };
    let aiden_ports: HashSet<u16> = aiden.iter().flat_map(|&pid| sockets_of(pid).iter().map(|s| s.port)).collect();

    let mut holders_by_port: BTreeMap<u16, Vec<u32>> = BTreeMap::new();
    for &pid in inside.keys() {
        for socket in sockets_of(pid) {
            if is_excluded_port(socket.port, deps) || aiden_ports.contains(&socket.port) {
                continue;
            }
            let list = holders_by_port.entry(socket.port).or_default();
            if !list.contains(&pid) {
                list.push(pid);
            }
        }
    }
    let listed: Vec<u16> = holders_by_port.keys().copied().take(MAX_ROWS).collect();
    let mut chosen: BTreeMap<u16, u32> = BTreeMap::new();
    for &port in &listed {
        if let Some(holders) = holders_by_port.get(&port) {
            let mut out = outermost_holders(&rows, holders);
            out.sort_unstable();
            if let Some(&first) = out.first() {
                chosen.insert(port, first);
            }
        }
    }

    let mut subtree_of: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut env_pids: BTreeSet<u32> = BTreeSet::new();
    for &pid in chosen.values() {
        if let std::collections::hash_map::Entry::Vacant(e) = subtree_of.entry(pid) {
            let members: Vec<u32> = process_subtree(&rows, pid).into_iter().filter(|m| my_pids.contains(m)).collect();
            for &m in &members {
                env_pids.insert(m);
            }
            e.insert(members);
        }
    }
    let env_pid_vec: Vec<u32> = env_pids.into_iter().collect();
    let (marked, unreadable) = match process_environment_marks(&env_pid_vec, &job_marker_prefix(), deps.reader()) {
        EnvironmentMarks::Ok { marked, unreadable, .. } => (marked, unreadable),
        EnvironmentMarks::Err { .. } => return ScanRunningServersResult::Failed,
    };
    let mut hidden = false;
    let mut visible: Vec<u16> = Vec::new();
    for &port in &listed {
        let Some(&pid) = chosen.get(&port) else {
            continue;
        };
        let Some(subtree) = subtree_of.get(&pid) else {
            continue;
        };
        if subtree.iter().any(|p| marked.contains(p)) {
            continue;
        }
        if subtree.iter().any(|p| unreadable.contains(p)) {
            hidden = true;
            continue;
        }
        visible.push(port);
    }

    let name_pids: Vec<u32> =
        visible.iter().filter_map(|p| chosen.get(p).copied()).collect::<BTreeSet<_>>().into_iter().collect();
    let Ok(names_by_pid) = process_names(&name_pids, deps.reader()) else {
        return ScanRunningServersResult::Failed;
    };

    let mut servers = Vec::with_capacity(visible.len());
    for port in visible {
        let Some(&pid) = chosen.get(&port) else {
            continue;
        };
        let Some(folder) = inside.get(&pid) else {
            continue;
        };
        let app_root = deepest_root(input.roots, folder);
        let verdict = judge_subtree(&rows, pid, port, deps.uid(), &sockets_of);
        let process_name = names_by_pid.get(&pid).cloned().unwrap_or_default();
        let short_root = short_folder(&app_root);
        let short_dir = short_folder(folder);
        match verdict {
            SubtreeVerdict::Err(why) => servers.push(DesignAppRunningServer {
                port,
                pid,
                origin: None,
                app_root: short_root,
                folder: short_dir,
                process_name,
                connectable: false,
                why: Some(why),
            }),
            SubtreeVerdict::Ok { origin, .. } => {
                if input.busy_roots.contains(&app_root) {
                    servers.push(DesignAppRunningServer {
                        port,
                        pid,
                        origin: None,
                        app_root: short_root,
                        folder: short_dir,
                        process_name,
                        connectable: false,
                        why: Some(RunningServerWhy::AlreadyRunning),
                    });
                } else {
                    servers.push(DesignAppRunningServer {
                        port,
                        pid,
                        origin: Some(origin),
                        app_root: short_root,
                        folder: short_dir,
                        process_name,
                        connectable: true,
                        why: None,
                    });
                }
            }
        }
    }
    ScanRunningServersResult::Ok { incomplete: folders_incomplete || read_incomplete || hidden, servers }
}

/// Refusal problem returned by attach checks and re-binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttachProblem {
    /// Server bound beyond loopback (or child owned by another user).
    AttachNotLoopback,
    /// Server unreachable or unreadable.
    AttachUnreachable,
    /// Server does not belong to this workspace/app root.
    AttachNotInApp,
}

/// Result of [`check_attach`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachCheck {
    /// Approved server details.
    Ok {
        /// Holder pid.
        pid: u32,
        /// Holder parent pid.
        ppid: u32,
        /// Holder `ps` identity (`lstart + comm`).
        ident: String,
        /// Canonical loopback origin.
        origin: String,
        /// Exact bound loopback addresses held on `port`.
        held: Vec<String>,
        /// Process name.
        process_name: String,
        /// Folder relative to workspace (POSIX, capped to 200 chars).
        folder: String,
    },
    /// Refused.
    Err(AttachProblem),
}

fn real_app_root(
    workspace_real: &str,
    workspace_path: &str,
    app_root: &str,
    deps: &dyn AttachScanDeps,
) -> Option<String> {
    if Path::new(app_root).is_absolute() || app_root.split('/').any(|seg| seg == "..") {
        return None;
    }
    let folder = if app_root == "." {
        workspace_path.to_owned()
    } else {
        let mut pb = Path::new(workspace_path).to_path_buf();
        for seg in app_root.split('/') {
            pb.push(seg);
        }
        pb.to_string_lossy().into_owned()
    };
    let info = deps.lstat(&folder).ok()?;
    if info.is_symlink || !info.is_dir {
        return None;
    }
    let real = deps.realpath(&folder).ok()?;
    relative_inside_posix(Path::new(workspace_real), Path::new(&real))?;
    Some(real)
}

/// Input to [`check_attach`].
pub struct CheckAttachInput<'a> {
    /// Workspace path.
    pub workspace_path: &'a str,
    /// App root (POSIX relative).
    pub app_root: &'a str,
    /// Target port.
    pub port: u16,
    /// Optional expected holder pid.
    pub pid: Option<u32>,
}

/// Checks whether the server on `port` may attach for `app_root` in D8's order.
pub fn check_attach(input: &CheckAttachInput<'_>, deps: &dyn AttachScanDeps) -> AttachCheck {
    if is_excluded_port(input.port, deps) {
        return AttachCheck::Err(AttachProblem::AttachNotInApp);
    }
    let Ok(holder_pids) = port_holders(input.port, deps.uid(), deps.reader()) else {
        return AttachCheck::Err(AttachProblem::AttachUnreachable);
    };
    if holder_pids.is_empty() {
        return AttachCheck::Err(AttachProblem::AttachUnreachable);
    }
    let Ok(rows) = process_table(deps.reader(), true) else {
        return AttachCheck::Err(AttachProblem::AttachUnreachable);
    };
    let in_table: Vec<u32> = holder_pids.into_iter().filter(|pid| rows.iter().any(|r| r.pid == *pid)).collect();
    let mut outermost = outermost_holders(&rows, &in_table);
    outermost.sort_unstable();
    if outermost.is_empty() {
        return AttachCheck::Err(AttachProblem::AttachUnreachable);
    }
    let holder = match input.pid {
        Some(expected) => outermost.iter().copied().find(|&p| p == expected),
        None => outermost.first().copied(),
    };
    let Some(holder) = holder else {
        return AttachCheck::Err(AttachProblem::AttachNotInApp);
    };
    if aiden_processes(&rows, deps).contains(&holder) {
        return AttachCheck::Err(AttachProblem::AttachNotInApp);
    }
    let Some(holder_row) = rows.iter().find(|r| r.pid == holder) else {
        return AttachCheck::Err(AttachProblem::AttachUnreachable);
    };
    let Some(ident) = holder_row.ident.clone() else {
        return AttachCheck::Err(AttachProblem::AttachUnreachable);
    };
    let Ok(workspace_real) = deps.realpath(input.workspace_path) else {
        return AttachCheck::Err(AttachProblem::AttachNotInApp);
    };
    let Some(root_real) = real_app_root(&workspace_real, input.workspace_path, input.app_root, deps) else {
        return AttachCheck::Err(AttachProblem::AttachNotInApp);
    };
    let folder = match process_folders(&[holder], deps.reader(), deps.uid(), 1, false) {
        ProcessFolders::Ok { by_pid, .. } => by_pid.get(&holder).cloned(),
        ProcessFolders::Err { .. } => None,
    };
    let Some(folder) = folder else {
        return AttachCheck::Err(AttachProblem::AttachNotInApp);
    };
    if relative_inside_posix(Path::new(&root_real), Path::new(&folder)).is_none() {
        return AttachCheck::Err(AttachProblem::AttachNotInApp);
    }
    let subtree = process_subtree(&rows, holder);
    let uid_of: HashMap<u32, u32> = rows.iter().map(|r| (r.pid, r.uid)).collect();
    if subtree.iter().any(|pid| uid_of.get(pid).copied() != Some(deps.uid())) {
        return AttachCheck::Err(AttachProblem::AttachNotLoopback);
    }
    match job_mark_verdict(&subtree, deps) {
        JobMarkVerdict::Marked => return AttachCheck::Err(AttachProblem::AttachNotInApp),
        JobMarkVerdict::Unreadable => return AttachCheck::Err(AttachProblem::AttachUnreachable),
        JobMarkVerdict::Clear => {}
    }
    let sockets_by_pid = match listening_sockets_by_process(&subtree, deps.reader(), false) {
        SocketsByProcess::Ok { by_pid, .. } => by_pid,
        SocketsByProcess::Err { .. } => return AttachCheck::Err(AttachProblem::AttachUnreachable),
    };
    let empty_sockets: Vec<SocketAddress> = Vec::new();
    let sockets_of =
        |pid: u32| -> &[SocketAddress] { sockets_by_pid.get(&pid).map(Vec::as_slice).unwrap_or(&empty_sockets) };
    let (origin, held) = match judge_subtree(&rows, holder, input.port, deps.uid(), &sockets_of) {
        SubtreeVerdict::Ok { origin, held } => (origin, held),
        SubtreeVerdict::Err(RunningServerWhy::OtherAddress) => {
            return AttachCheck::Err(AttachProblem::AttachUnreachable);
        }
        SubtreeVerdict::Err(_) => return AttachCheck::Err(AttachProblem::AttachNotLoopback),
    };
    let Ok(names) = process_names(&[holder], deps.reader()) else {
        return AttachCheck::Err(AttachProblem::AttachUnreachable);
    };
    let Some(process_name) = names.get(&holder).cloned() else {
        return AttachCheck::Err(AttachProblem::AttachUnreachable);
    };
    let Some(rel_folder) = relative_inside_posix(Path::new(&workspace_real), Path::new(&folder)) else {
        return AttachCheck::Err(AttachProblem::AttachNotInApp);
    };
    AttachCheck::Ok {
        pid: holder,
        ppid: holder_row.ppid,
        ident,
        origin,
        held,
        process_name,
        folder: short_folder(&rel_folder),
    }
}

/// Candidate holder returned by [`rebind_holder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReboundHolder {
    /// New holder pid.
    pub pid: u32,
    /// New holder parent pid.
    pub ppid: u32,
}

/// Input to [`rebind_holder`].
pub struct RebindHolderInput<'a> {
    /// Old holder's parent pid.
    pub ppid: u32,
    /// Owner user id.
    pub uid: u32,
    /// Attached port.
    pub port: u16,
    /// Previously held loopback addresses.
    pub held: &'a [String],
}

/// Pure rule for watch-mode re-bind (D9, A-M5).
pub fn rebind_holder<'a>(
    rows: &[ProcessRow],
    sockets_of: &dyn Fn(u32) -> &'a [SocketAddress],
    input: &RebindHolderInput<'_>,
) -> Option<ReboundHolder> {
    let parent = rows.iter().find(|r| r.pid == input.ppid)?;
    if parent.pid <= 1 || parent.uid != input.uid {
        return None;
    }
    let under: Vec<u32> = process_subtree(rows, parent.pid).into_iter().filter(|&p| p != parent.pid).collect();
    let holders: Vec<u32> = under
        .into_iter()
        .filter(|&pid| sockets_of(pid).iter().any(|s| s.port == input.port && input.held.contains(&s.address)))
        .collect();
    let mut outermost = outermost_holders(rows, &holders);
    outermost.sort_unstable();
    let holder = *outermost.first()?;
    match judge_subtree(rows, holder, input.port, input.uid, sockets_of) {
        SubtreeVerdict::Ok { .. } => {
            let row = rows.iter().find(|r| r.pid == holder)?;
            Some(ReboundHolder { pid: holder, ppid: row.ppid })
        }
        SubtreeVerdict::Err(_) => None,
    }
}

/// Input to [`find_rebind`].
pub struct RebindInput<'a> {
    /// Old holder's parent pid.
    pub ppid: u32,
    /// Attached port.
    pub port: u16,
    /// Previously held loopback addresses.
    pub held: &'a [String],
    /// Workspace path.
    pub workspace_path: &'a str,
    /// App root (POSIX relative).
    pub app_root: &'a str,
}

/// Result of [`find_rebind`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RebindResult {
    /// Nothing holds the port yet (keep waiting).
    Pending,
    /// New holder passed all checks.
    Rebound {
        /// New holder pid.
        pid: u32,
        /// New holder ppid.
        ppid: u32,
        /// New holder `ps` identity.
        ident: String,
    },
    /// New holder failed a rule; detach immediately.
    Refused(AttachProblem),
}

/// Looks for a watch-mode re-bind over a fresh process table and strict socket/folder/env checks.
pub fn find_rebind(input: &RebindInput<'_>, deps: &dyn AttachScanDeps) -> RebindResult {
    if input.ppid <= 1 {
        return RebindResult::Pending;
    }
    let Ok(rows) = process_table(deps.reader(), true) else {
        return RebindResult::Pending;
    };
    let under = process_subtree(&rows, input.ppid);
    if under.is_empty() || under.len() > MAX_REBIND_PIDS {
        return RebindResult::Pending;
    }
    let aiden = aiden_processes(&rows, deps);
    let sockets_by_pid = match listening_sockets_by_process(&under, deps.reader(), false) {
        SocketsByProcess::Ok { by_pid, .. } => by_pid,
        SocketsByProcess::Err { .. } => return RebindResult::Pending,
    };
    let empty_sockets: Vec<SocketAddress> = Vec::new();
    let sockets_of =
        |pid: u32| -> &[SocketAddress] { sockets_by_pid.get(&pid).map(Vec::as_slice).unwrap_or(&empty_sockets) };
    let Some(found) = rebind_holder(
        &rows,
        &sockets_of,
        &RebindHolderInput { ppid: input.ppid, uid: deps.uid(), port: input.port, held: input.held },
    ) else {
        return RebindResult::Pending;
    };
    if aiden.contains(&found.pid) {
        return RebindResult::Refused(AttachProblem::AttachNotInApp);
    }
    let Ok(workspace_real) = deps.realpath(input.workspace_path) else {
        return RebindResult::Refused(AttachProblem::AttachNotInApp);
    };
    let Some(root_real) = real_app_root(&workspace_real, input.workspace_path, input.app_root, deps) else {
        return RebindResult::Refused(AttachProblem::AttachNotInApp);
    };
    let folder = match process_folders(&[found.pid], deps.reader(), deps.uid(), 1, false) {
        ProcessFolders::Ok { by_pid, .. } => by_pid.get(&found.pid).cloned(),
        ProcessFolders::Err { .. } => None,
    };
    let Some(folder) = folder else {
        return RebindResult::Refused(AttachProblem::AttachNotInApp);
    };
    if relative_inside_posix(Path::new(&root_real), Path::new(&folder)).is_none() {
        return RebindResult::Refused(AttachProblem::AttachNotInApp);
    }
    match job_mark_verdict(&process_subtree(&rows, found.pid), deps) {
        JobMarkVerdict::Marked => return RebindResult::Refused(AttachProblem::AttachNotInApp),
        JobMarkVerdict::Unreadable => return RebindResult::Refused(AttachProblem::AttachUnreachable),
        JobMarkVerdict::Clear => {}
    }
    let Some(ident) = rows.iter().find(|r| r.pid == found.pid).and_then(|r| r.ident.clone()) else {
        return RebindResult::Refused(AttachProblem::AttachUnreachable);
    };
    RebindResult::Rebound { pid: found.pid, ppid: found.ppid, ident }
}

/// Input to [`recheck_attached`].
pub struct RecheckInput<'a> {
    /// Current attached holder pid.
    pub holder: u32,
    /// Holder's subtree pids from the tick's process table.
    pub subtree: &'a [u32],
    /// Workspace path.
    pub workspace_path: &'a str,
    /// App root (POSIX relative).
    pub app_root: &'a str,
}

/// Result of [`recheck_attached`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachRecheck {
    /// Holder may stay attached.
    Ok,
    /// Definite policy violation; detach immediately.
    Refused(AttachProblem),
    /// Transient/failed look; count toward watch strikes.
    FailedLook(String),
}

/// Every-tick re-check of an attached server's folder and job-marker rules.
pub fn recheck_attached(input: &RecheckInput<'_>, deps: &dyn AttachScanDeps) -> AttachRecheck {
    let Ok(workspace_real) = deps.realpath(input.workspace_path) else {
        return AttachRecheck::Refused(AttachProblem::AttachNotInApp);
    };
    let Some(root_real) = real_app_root(&workspace_real, input.workspace_path, input.app_root, deps) else {
        return AttachRecheck::Refused(AttachProblem::AttachNotInApp);
    };
    let folders = match process_folders(&[input.holder], deps.reader(), deps.uid(), 1, false) {
        ProcessFolders::Ok { by_pid, .. } => by_pid,
        ProcessFolders::Err { reason } => return AttachRecheck::FailedLook(reason),
    };
    let Some(folder) = folders.get(&input.holder) else {
        return AttachRecheck::FailedLook("the holder's folder wasn't shown".to_owned());
    };
    if relative_inside_posix(Path::new(&root_real), Path::new(folder)).is_none() {
        return AttachRecheck::Refused(AttachProblem::AttachNotInApp);
    }
    let mut subtree = input.subtree.to_vec();
    if !subtree.contains(&input.holder) {
        subtree.insert(0, input.holder);
    }
    match process_environment_marks(&subtree, &job_marker_prefix(), deps.reader()) {
        EnvironmentMarks::Err { reason } => AttachRecheck::FailedLook(reason),
        EnvironmentMarks::Ok { marked, unreadable, gone, changed } => {
            if subtree.iter().any(|pid| marked.contains(pid)) {
                return AttachRecheck::Refused(AttachProblem::AttachNotInApp);
            }
            if gone.contains(&input.holder) {
                return AttachRecheck::FailedLook("the holder has gone".to_owned());
            }
            if subtree.iter().any(|pid| changed.contains(pid)) {
                return AttachRecheck::FailedLook("a process exec'd during the environment read".to_owned());
            }
            if subtree.iter().any(|pid| unreadable.contains(pid) && !gone.contains(pid)) {
                return AttachRecheck::Refused(AttachProblem::AttachUnreachable);
            }
            AttachRecheck::Ok
        }
    }
}
