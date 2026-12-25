//! port-of: main/services/design-canvas/app-server/app-attach-process.test.ts

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_design_canvas::app_server_a::app_attach::{
    AttachCheck, AttachProblem, AttachRecheck, CheckAttachInput, DesignAppRunningServer, RealAttachScanDeps,
    RebindHolderInput, RebindInput, RebindResult, RecheckInput, RunningServerWhy, ScanRunningServersInput,
    ScanRunningServersResult, check_attach, find_rebind, rebind_holder, recheck_attached, scan_running_servers,
};
use aiden_design_canvas::app_server_a::app_ports::default_os_port;
use aiden_design_canvas::app_server_a::listening_ports::{
    DefaultSocketReaderDeps, ExecLimits, ExecResult, FsError, JobSockets, SocketAddress, SocketReaderDeps,
    default_socket_reader_deps, job_process_tree, port_holders, process_alive, process_subtree, process_table,
    read_job_sockets,
};
use aiden_design_canvas::app_server_a::server_core::BACKGROUND_JOB_MARKER;
use tempfile::TempDir;

fn fixture_server() -> String {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let server = manifest.join("../../../tests/fixtures/design-app-server/server.mjs");
    fs::canonicalize(&server).unwrap_or(server).to_string_lossy().into_owned()
}

fn find_in_path(binary: &str, skip_usr_bin_on_darwin: bool) -> Option<String> {
    let env = EnvSnapshot::capture(["PATH"]);
    let path_var = env.get("PATH").unwrap_or("");
    for dir in path_var.split(':') {
        if dir.is_empty() {
            continue;
        }
        if skip_usr_bin_on_darwin && cfg!(target_os = "macos") && dir == "/usr/bin" {
            continue;
        }
        let candidate = Path::new(dir).join(binary);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

fn node_bin() -> String {
    find_in_path("node", false).unwrap_or_else(|| "node".to_owned())
}

fn python_bin() -> Option<String> {
    find_in_path("python3", true)
}

fn kill_sigkill(pid: u32) {
    if process_alive(pid) {
        drop(
            Command::new("/bin/kill")
                .args(["-KILL", &pid.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
        );
    }
}

fn current_uid(dir: &Path) -> u32 {
    fs::metadata(dir).unwrap().uid()
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

async fn eventually<T, F>(mut read: F, what: &str) -> T
where
    F: FnMut() -> Option<T>,
{
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + Duration::from_secs(20);
    while clock.monotonic() < deadline {
        if let Some(value) = read() {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("Timed out waiting for {what}");
}

struct Harness {
    _port_guard: tokio::sync::MutexGuard<'static, ()>,
    _dir: TempDir,
    workspace: PathBuf,
    web: PathBuf,
    outside: PathBuf,
    marker: String,
    uid: u32,
    direct: Vec<u32>,
    children: Vec<std::process::Child>,
}

impl Harness {
    async fn new() -> Self {
        let port_guard = crate::port_test_guard().await;
        let dir = TempDir::new().unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        let workspace = base.join("workspace");
        let web = workspace.join("apps/web");
        let outside = base.join("outside");
        fs::create_dir_all(&web).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let base_name = base.file_name().unwrap().to_string_lossy();
        let marker = format!("--aiden-attach-test={base_name}");
        let uid = current_uid(&base);
        Self {
            _port_guard: port_guard,
            _dir: dir,
            workspace,
            web,
            outside,
            marker,
            uid,
            direct: Vec::new(),
            children: Vec::new(),
        }
    }

    fn deps(&self) -> RealAttachScanDeps<DefaultSocketReaderDeps> {
        RealAttachScanDeps {
            reader: default_socket_reader_deps(),
            uid: self.uid,
            self_pid: std::process::id(),
            excluded: HashSet::new(),
            owned_fn: None,
            terminal_shells: Vec::new(),
        }
    }

    fn start_orphan(&self, cwd: &Path, args: &[&str]) -> u32 {
        let mut cmd_parts = vec![node_bin(), fixture_server()];
        cmd_parts.extend(args.iter().map(|s| (*s).to_owned()));
        cmd_parts.push(self.marker.clone());
        let line: String = cmd_parts.iter().map(|s| shell_quote(s)).collect::<Vec<_>>().join(" ");
        let out = Command::new("/bin/sh")
            .args(["-c", &format!("{line} >/dev/null 2>&1 & echo $!")])
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .unwrap();
        let pid_str = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let pid: u32 = pid_str.parse().unwrap_or_else(|_| panic!("a pid from the shell: {pid_str}"));
        assert!(pid > 1);
        pid
    }

    fn start_orphan_cmd(&self, cwd: &Path, argv: &[String]) -> u32 {
        let line: String = argv.iter().map(|s| shell_quote(s)).collect::<Vec<_>>().join(" ");
        let out = Command::new("/bin/sh")
            .args(["-c", &format!("{line} >/dev/null 2>&1 & echo $!")])
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .unwrap();
        let pid_str = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let pid: u32 = pid_str.parse().unwrap_or_else(|_| panic!("a pid from the shell: {pid_str}"));
        assert!(pid > 1);
        pid
    }

    fn start_child(&mut self, cwd: &Path, args: &[&str]) -> u32 {
        let mut cmd = Command::new(node_bin());
        cmd.arg(fixture_server());
        for arg in args {
            cmd.arg(arg);
        }
        cmd.arg(&self.marker);
        let child =
            cmd.current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let pid = child.id();
        self.children.push(child);
        pid
    }

    fn track_child(&mut self, child: std::process::Child) -> u32 {
        let pid = child.id();
        self.children.push(child);
        pid
    }

    fn track_pid(&mut self, pid: u32) {
        self.direct.push(pid);
    }

    fn workspace_str(&self) -> String {
        self.workspace.to_string_lossy().into_owned()
    }

    fn outside_str(&self) -> String {
        self.outside.to_string_lossy().into_owned()
    }

    fn scan(&self) -> ScanRunningServersResult {
        let ws = self.workspace_str();
        let roots = vec!["apps/web".to_owned()];
        let busy = HashSet::new();
        scan_running_servers(
            &ScanRunningServersInput { workspace_path: &ws, roots: &roots, busy_roots: &busy },
            &self.deps(),
        )
    }

    async fn listed(&self, port: u16) -> DesignAppRunningServer {
        eventually(
            || match self.scan() {
                ScanRunningServersResult::Ok { servers, .. } => servers.into_iter().find(|s| s.port == port),
                ScanRunningServersResult::Failed => None,
            },
            &format!("port {port} to be listed"),
        )
        .await
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        // The servers have the marker on their command line, but what they started does not.
        let marked = Command::new("pgrep").args(["-f", &self.marker[2..]]).output();
        let marked = marked.map(|out| String::from_utf8_lossy(&out.stdout).into_owned()).unwrap_or_default();
        let mut servers: Vec<u32> = marked.lines().filter_map(|pid| pid.trim().parse().ok()).collect();
        servers.extend(self.children.iter().map(std::process::Child::id));
        servers.append(&mut self.direct);
        let rows = process_table(&default_socket_reader_deps(), false).unwrap_or_default();
        let started: HashSet<u32> = servers.iter().flat_map(|&pid| process_subtree(&rows, pid)).collect();
        started.into_iter().for_each(kill_sigkill);
        for child in &mut self.children {
            drop(child.kill());
            drop(child.wait());
        }
    }
}

const EXEC_IN_PLACE: &str = "\
import os, socket, sys, time
port, trigger = int(sys.argv[1]), sys.argv[2]
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind((\"127.0.0.1\", port))
s.listen(8)
s.set_inheritable(True)
while not os.path.exists(trigger): time.sleep(0.05)
os.execv(\"/bin/sleep\", [\"sleep\", \"60\"])";

const SAME_NAME_EXEC: &str = "\
import os, socket, sys, time
python, port, trigger, mode, outside, marker_name = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4], sys.argv[5], sys.argv[6]
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind((\"127.0.0.1\", port))
s.listen(8)
s.set_inheritable(True)
while not os.path.exists(trigger): time.sleep(0.05)
env = dict(os.environ)
if mode == \"cwd\": os.chdir(outside)
else: env[marker_name] = \"job_0badc0de\"
os.execve(python, [python, \"-c\", \"import time; time.sleep(60)\"] + sys.argv[7:], env)";

/// ts: a server started from apps/web on 127.0.0.1 is listed under apps/web with its real process name
#[tokio::test]
async fn server_from_apps_web_on_loopback_is_listed() {
    let h = Harness::new().await;
    let port = default_os_port().await.unwrap();
    let port_s = port.to_string();
    let pid = h.start_orphan(&h.web, &["--host", "127.0.0.1", "--port", &port_s]);
    let server = h.listed(port).await;
    assert_eq!(server.pid, pid);
    assert_eq!(server.app_root, "apps/web");
    assert_eq!(server.folder, "apps/web");
    assert!(server.connectable);
    assert_eq!(server.origin.as_deref(), Some(format!("http://127.0.0.1:{port}").as_str()));
    assert!(server.process_name.to_ascii_lowercase().contains("node"), "{}", server.process_name);
}

/// ts: the same server started from outside the workspace isn't listed
#[tokio::test]
async fn server_from_outside_workspace_not_listed() {
    let h = Harness::new().await;
    let port = default_os_port().await.unwrap();
    let port_s = port.to_string();
    let pid = h.start_orphan(&h.outside, &["--host", "127.0.0.1", "--port", &port_s]);
    let out_ws = h.outside_str();
    let deps = h.deps();
    eventually(
        || {
            matches!(
                check_attach(&CheckAttachInput { workspace_path: &out_ws, app_root: ".", port, pid: None }, &deps),
                AttachCheck::Ok { .. }
            )
            .then_some(())
        },
        "the outside server to listen",
    )
    .await;
    assert!(process_alive(pid));
    match h.scan() {
        ScanRunningServersResult::Ok { servers, .. } => assert!(!servers.iter().any(|s| s.port == port)),
        ScanRunningServersResult::Failed => panic!("expected ok scan"),
    }
    let ws = h.workspace_str();
    assert_eq!(
        check_attach(&CheckAttachInput { workspace_path: &ws, app_root: "apps/web", port, pid: None }, &deps),
        AttachCheck::Err(AttachProblem::AttachNotInApp)
    );
}

/// ts: a server on 0.0.0.0 is listed as not connectable
#[tokio::test]
async fn server_on_wildcard_is_not_connectable() {
    let h = Harness::new().await;
    let port = default_os_port().await.unwrap();
    let port_s = port.to_string();
    h.start_orphan(&h.web, &["--host", "0.0.0.0", "--port", &port_s]);
    let server = h.listed(port).await;
    assert!(!server.connectable);
    assert_eq!(server.why, Some(RunningServerWhy::BeyondLoopback));
    assert_eq!(server.origin, None);
    let ws = h.workspace_str();
    assert_eq!(
        check_attach(&CheckAttachInput { workspace_path: &ws, app_root: "apps/web", port, pid: None }, &h.deps()),
        AttachCheck::Err(AttachProblem::AttachNotLoopback)
    );
}

/// ts: a server whose child binds 0.0.0.0 is listed as not connectable
#[tokio::test]
async fn server_whose_child_binds_wildcard_is_not_connectable() {
    let h = Harness::new().await;
    let port = default_os_port().await.unwrap();
    let port_s = port.to_string();
    h.start_orphan(&h.web, &["--host", "127.0.0.1", "--port", &port_s, "--fake-child-wildcard"]);
    let server = eventually(
        || match h.scan() {
            ScanRunningServersResult::Ok { servers, .. } => {
                servers.into_iter().find(|c| c.port == port && !c.connectable)
            }
            ScanRunningServersResult::Failed => None,
        },
        "the child's wildcard to show",
    )
    .await;
    assert_eq!(server.why, Some(RunningServerWhy::BeyondLoopback));
}

/// ts: checkAttach passes for the loopback server and gives the 127.0.0.1 origin
#[tokio::test]
async fn check_attach_passes_for_loopback_server() {
    let h = Harness::new().await;
    let port = default_os_port().await.unwrap();
    let port_s = port.to_string();
    let pid = h.start_orphan(&h.web, &["--host", "127.0.0.1", "--port", &port_s]);
    let ws = h.workspace_str();
    let deps = h.deps();
    let ok = eventually(
        || match check_attach(
            &CheckAttachInput { workspace_path: &ws, app_root: "apps/web", port, pid: Some(pid) },
            &deps,
        ) {
            AttachCheck::Ok { pid, origin, held, folder, .. } => Some((pid, origin, held, folder)),
            AttachCheck::Err(_) => None,
        },
        "the check to pass",
    )
    .await;
    assert_eq!(ok.0, pid);
    assert_eq!(ok.1, format!("http://127.0.0.1:{port}"));
    assert_eq!(ok.2, vec!["127.0.0.1".to_owned()]);
    assert_eq!(ok.3, "apps/web");
    assert_eq!(
        check_attach(
            &CheckAttachInput { workspace_path: &ws, app_root: "apps/web", port, pid: Some(pid + 100_000) },
            &deps
        ),
        AttachCheck::Err(AttachProblem::AttachNotInApp)
    );
}

/// ts: the test runner's own process tree is never listed
#[tokio::test]
async fn test_runners_own_process_tree_never_listed() {
    let mut h = Harness::new().await;
    let port = default_os_port().await.unwrap();
    let port_s = port.to_string();
    let web = h.web.clone();
    h.start_child(&web, &["--host", "127.0.0.1", "--port", &port_s]);
    let ws = h.workspace_str();
    let roots = vec!["apps/web".to_owned()];
    let busy = HashSet::new();
    let mut alt_deps = h.deps();
    alt_deps.self_pid = 1;
    eventually(
        || match scan_running_servers(
            &ScanRunningServersInput { workspace_path: &ws, roots: &roots, busy_roots: &busy },
            &alt_deps,
        ) {
            ScanRunningServersResult::Ok { servers, .. } if servers.iter().any(|s| s.port == port) => Some(()),
            _ => None,
        },
        "the child to listen",
    )
    .await;
    match h.scan() {
        ScanRunningServersResult::Ok { servers, .. } => assert!(!servers.iter().any(|s| s.port == port)),
        ScanRunningServersResult::Failed => panic!("expected ok scan"),
    }
    assert_eq!(
        check_attach(&CheckAttachInput { workspace_path: &ws, app_root: "apps/web", port, pid: None }, &h.deps()),
        AttachCheck::Err(AttachProblem::AttachNotInApp)
    );
}

/// ts: after the server exits, readJobSockets with its root pid shows no sockets
#[tokio::test]
async fn after_server_exits_read_job_sockets_shows_no_sockets() {
    let h = Harness::new().await;
    let port = default_os_port().await.unwrap();
    let port_s = port.to_string();
    let pid = h.start_orphan(&h.web, &["--host", "127.0.0.1", "--port", &port_s]);
    h.listed(port).await;
    let reader = default_socket_reader_deps();
    let groups = BTreeMap::new();
    let mut roots = BTreeMap::new();
    roots.insert("attach:web".to_owned(), pid);
    let before = read_job_sockets(&groups, &reader, Some(&roots));
    match before.get("attach:web") {
        Some(JobSockets::Ok { sockets, .. }) => assert!(sockets.iter().any(|s| s.port == port && s.pid == pid)),
        other => panic!("expected Ok sockets, got {other:?}"),
    }
    kill_sigkill(pid);
    eventually(|| (!process_alive(pid)).then_some(()), "the server to exit").await;
    let after = read_job_sockets(&groups, &reader, Some(&roots));
    match after.get("attach:web") {
        Some(JobSockets::Ok { sockets, rows }) => {
            assert!(sockets.is_empty());
            assert!(rows.as_deref().unwrap_or(&[]).is_empty());
        }
        other => panic!("expected empty Ok sockets, got {other:?}"),
    }
}

/// ts: with --respawn-child, killing the child leaves a new child under the same parent holding the port, which the re-bind rule accepts
#[tokio::test]
async fn respawn_child_rebind_rule_accepts_new_child() {
    let h = Harness::new().await;
    let port = default_os_port().await.unwrap();
    let port_s = port.to_string();
    let parent = h.start_orphan(&h.web, &["--respawn-child", "--host", "127.0.0.1", "--port", &port_s]);
    let ws = h.workspace_str();
    let deps = h.deps();
    let first = eventually(
        || match check_attach(&CheckAttachInput { workspace_path: &ws, app_root: "apps/web", port, pid: None }, &deps) {
            AttachCheck::Ok { pid, ppid, held, .. } => Some((pid, ppid, held)),
            AttachCheck::Err(_) => None,
        },
        "the first child to listen",
    )
    .await;
    assert_ne!(first.0, parent, "the child holds the port, not the parent");
    assert_eq!(first.1, parent);
    kill_sigkill(first.0);

    let reader = default_socket_reader_deps();
    let groups = BTreeMap::new();
    let mut roots = BTreeMap::new();
    roots.insert("parent".to_owned(), parent);
    let found = eventually(
        || {
            let map = read_job_sockets(&groups, &reader, Some(&roots));
            let Some(JobSockets::Ok { sockets, rows: Some(rows) }) = map.get("parent") else {
                return None;
            };
            let mut by_pid: BTreeMap<u32, Vec<SocketAddress>> = BTreeMap::new();
            for s in sockets {
                by_pid.entry(s.pid).or_default().push(SocketAddress { address: s.address.clone(), port: s.port });
            }
            let empty: Vec<SocketAddress> = Vec::new();
            let sockets_of = |pid: u32| -> &[SocketAddress] { by_pid.get(&pid).map(Vec::as_slice).unwrap_or(&empty) };
            let next = rebind_holder(
                rows,
                &sockets_of,
                &RebindHolderInput { ppid: parent, uid: h.uid, port, held: &first.2 },
            )?;
            if next.pid == first.0 {
                return None;
            }
            let ident = rows.iter().find(|r| r.pid == next.pid)?.ident.clone()?;
            Some((next.pid, next.ppid, ident))
        },
        "a new child to hold the port",
    )
    .await;
    assert_eq!(found.1, parent);
    assert!(process_alive(found.0));
    assert_ne!(found.0, first.0);

    assert_eq!(
        find_rebind(
            &RebindInput { ppid: parent, port, held: &first.2, workspace_path: &ws, app_root: "apps/web" },
            &deps
        ),
        RebindResult::Rebound { pid: found.0, ppid: found.1, ident: found.2 }
    );
    fs::create_dir_all(h.workspace.join("apps/admin")).unwrap();
    assert_eq!(
        find_rebind(
            &RebindInput { ppid: parent, port, held: &first.2, workspace_path: &ws, app_root: "apps/admin" },
            &deps
        ),
        RebindResult::Refused(AttachProblem::AttachNotInApp)
    );
    assert_eq!(
        find_rebind(&RebindInput { ppid: 1, port, held: &first.2, workspace_path: &ws, app_root: "apps/web" }, &deps),
        RebindResult::Pending
    );
}

/// ts: a server that a background job started and that left the job's tree with setsid is neither listed nor attachable
#[tokio::test]
async fn setsid_escapee_from_background_job_is_neither_listed_nor_attachable() {
    let mut h = Harness::new().await;
    let port = default_os_port().await.unwrap();
    let port_s = port.to_string();
    let args_json = serde_json::to_string(&vec![
        fixture_server(),
        "--host".to_owned(),
        "127.0.0.1".to_owned(),
        "--port".to_owned(),
        port_s,
        h.marker.clone(),
    ])
    .unwrap();
    let launcher = format!(
        "require(\"node:child_process\").spawn(process.execPath, {args_json}, {{ detached: true, stdio: \"ignore\" }}).unref()"
    );
    let sh_cmd = format!("{} -e {}; exec sleep 60", shell_quote(&node_bin()), shell_quote(&launcher));
    let leader = Command::new("/bin/sh")
        .args(["-c", &sh_cmd])
        .current_dir(&h.web)
        .env(BACKGROUND_JOB_MARKER, "job_0badc0de")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let leader_pid = h.track_child(leader);

    let reader = default_socket_reader_deps();
    let escapee = eventually(
        || port_holders(port, h.uid, &reader).ok().and_then(|pids| pids.into_iter().next()),
        "the escapee to listen",
    )
    .await;
    let table = process_table(&reader, false).unwrap();
    assert!(!job_process_tree(&table, leader_pid).contains(&escapee), "it left the job's tree");

    let mut job_deps = h.deps();
    job_deps.owned_fn = Some(Box::new(move |rows| job_process_tree(rows, leader_pid).into_iter().collect()));
    let ws = h.workspace_str();
    let roots = vec!["apps/web".to_owned()];
    let busy = HashSet::new();
    match scan_running_servers(
        &ScanRunningServersInput { workspace_path: &ws, roots: &roots, busy_roots: &busy },
        &job_deps,
    ) {
        ScanRunningServersResult::Ok { servers, .. } => assert!(!servers.iter().any(|s| s.port == port)),
        ScanRunningServersResult::Failed => panic!("expected ok scan"),
    }
    assert_eq!(
        check_attach(&CheckAttachInput { workspace_path: &ws, app_root: "apps/web", port, pid: None }, &job_deps),
        AttachCheck::Err(AttachProblem::AttachNotInApp)
    );
}

/// ts: a holder that execs in place keeps its pid and its socket but not its identity, so the watch's look shows it lost
#[tokio::test]
async fn holder_that_execs_in_place_loses_identity() {
    let Some(python) = python_bin() else {
        return;
    };
    let mut h = Harness::new().await;
    let port = default_os_port().await.unwrap();
    let trigger = h.outside.join("exec-now");
    let pid = h.start_orphan_cmd(
        &h.web,
        &[
            python,
            "-c".to_owned(),
            EXEC_IN_PLACE.to_owned(),
            port.to_string(),
            trigger.to_string_lossy().into_owned(),
            h.marker.clone(),
        ],
    );
    h.track_pid(pid);

    let ws = h.workspace_str();
    let deps = h.deps();
    let (attached_ident, attached_ppid) = eventually(
        || match check_attach(
            &CheckAttachInput { workspace_path: &ws, app_root: "apps/web", port, pid: Some(pid) },
            &deps,
        ) {
            AttachCheck::Ok { ident, ppid, .. } => Some((ident, ppid)),
            AttachCheck::Err(_) => None,
        },
        "the holder to listen and pass the check",
    )
    .await;

    let reader = default_socket_reader_deps();
    let groups = BTreeMap::new();
    let mut roots = BTreeMap::new();
    roots.insert("attach:web".to_owned(), pid);
    let look = || read_job_sockets(&groups, &reader, Some(&roots)).remove("attach:web");
    match look() {
        Some(JobSockets::Ok { rows: Some(rows), .. }) => {
            assert_eq!(
                rows.iter().find(|r| r.pid == pid).and_then(|r| r.ident.as_deref()),
                Some(attached_ident.as_str())
            );
        }
        other => panic!("expected Ok look, got {other:?}"),
    }

    fs::write(&trigger, "").unwrap();
    let (after_ppid, holds_port) = eventually(
        || {
            let Some(JobSockets::Ok { sockets, rows: Some(rows) }) = look() else {
                return None;
            };
            let row = rows.iter().find(|r| r.pid == pid)?;
            if row.ident.as_deref() == Some(attached_ident.as_str()) {
                return None;
            }
            Some((row.ppid, sockets.iter().any(|s| s.pid == pid && s.port == port)))
        },
        "the exec to show as another identity",
    )
    .await;
    assert_eq!(after_ppid, attached_ppid);
    assert!(holds_port, "the same pid still holds the port");
}

/// ts: a same-name exec in place that keeps the listener and the identity, but ${mode === "cwd" ? "runs outside the app" : "carries a job's marker"}, fails the tick's re-check
#[tokio::test]
async fn same_name_exec_in_place_fails_recheck_for_cwd_and_marker() {
    let Some(python) = python_bin() else {
        return;
    };
    for mode in ["cwd", "marker"] {
        let mut h = Harness::new().await;
        let port = default_os_port().await.unwrap();
        let trigger = h.outside.join(format!("exec-{mode}"));
        let pid = h.start_orphan_cmd(
            &h.web,
            &[
                python.clone(),
                "-c".to_owned(),
                SAME_NAME_EXEC.to_owned(),
                python.clone(),
                port.to_string(),
                trigger.to_string_lossy().into_owned(),
                mode.to_owned(),
                h.outside_str(),
                BACKGROUND_JOB_MARKER.to_owned(),
                h.marker.clone(),
            ],
        );
        h.track_pid(pid);

        let ws = h.workspace_str();
        let deps = h.deps();
        let attached_ident = eventually(
            || match check_attach(
                &CheckAttachInput { workspace_path: &ws, app_root: "apps/web", port, pid: Some(pid) },
                &deps,
            ) {
                AttachCheck::Ok { ident, .. } => Some(ident),
                AttachCheck::Err(_) => None,
            },
            "the holder to listen and pass the check",
        )
        .await;

        let reader = default_socket_reader_deps();
        let groups = BTreeMap::new();
        let mut roots = BTreeMap::new();
        roots.insert("attach:web".to_owned(), pid);
        let look = || read_job_sockets(&groups, &reader, Some(&roots)).remove("attach:web");
        let recheck = || {
            let Some(JobSockets::Ok { rows: Some(rows), .. }) = look() else {
                return AttachRecheck::FailedLook("socket look failed".to_owned());
            };
            let subtree: Vec<u32> = rows.iter().map(|r| r.pid).collect();
            recheck_attached(
                &RecheckInput { holder: pid, subtree: &subtree, workspace_path: &ws, app_root: "apps/web" },
                &deps,
            )
        };

        assert_eq!(recheck(), AttachRecheck::Ok, "{mode}: before exec");
        fs::write(&trigger, "").unwrap();

        let verdict = eventually(
            || match recheck() {
                AttachRecheck::Refused(problem) => Some(problem),
                AttachRecheck::Ok | AttachRecheck::FailedLook(_) => None,
            },
            "the re-check to refuse the exec'd holder",
        )
        .await;
        assert_eq!(verdict, AttachProblem::AttachNotInApp, "{mode}");

        let holds_port = eventually(
            || {
                let Some(JobSockets::Ok { sockets, rows: Some(rows) }) = look() else {
                    return None;
                };
                let row = rows.iter().find(|r| r.pid == pid)?;
                (row.ident.as_deref() == Some(attached_ident.as_str()))
                    .then(|| sockets.iter().any(|s| s.pid == pid && s.port == port))
            },
            "the exec'd holder to show the bound identity",
        )
        .await;
        assert!(holds_port, "{mode}: same pid still holds the port under the same identity");
    }
}

struct ExecMidReadReader {
    real: DefaultSocketReaderDeps,
    armed: AtomicBool,
    trigger: PathBuf,
    pid: u32,
}

impl SocketReaderDeps for ExecMidReadReader {
    fn platform(&self) -> &str {
        self.real.platform()
    }

    fn self_pid(&self) -> u32 {
        self.real.self_pid()
    }

    fn exec(&self, file: &str, args: &[String], limits: ExecLimits) -> ExecResult {
        let result = self.real.exec(file, args, limits);
        if file == "ps" && args.iter().any(|a| a == "-E") && self.armed.swap(false, Ordering::AcqRel) {
            fs::write(&self.trigger, "").unwrap();
            let clock = SystemClock::new();
            let deadline = clock.monotonic() + Duration::from_secs(20);
            while clock.monotonic() < deadline {
                let shown = self.real.exec(
                    "ps",
                    &["-ww".to_owned(), "-o".to_owned(), "command=".to_owned(), "-p".to_owned(), self.pid.to_string()],
                    limits,
                );
                if let ExecResult::Ok { stdout, .. } = shown
                    && stdout.contains("time.sleep(60)")
                    && !stdout.contains("socket")
                {
                    break;
                }
            }
        }
        result
    }

    fn read_file(&self, path: &str) -> Result<String, FsError> {
        self.real.read_file(path)
    }

    fn read_dir(&self, path: &str) -> Result<Vec<String>, FsError> {
        self.real.read_dir(path)
    }

    fn read_link(&self, path: &str) -> Result<String, FsError> {
        self.real.read_link(path)
    }

    fn process_exists(&self, pid: u32) -> bool {
        self.real.process_exists(pid)
    }
}

/// ts: a same-name exec in place that lands between macOS's two environment reads is a failed look, and the next look refuses it as outside the app
#[tokio::test]
async fn same_name_exec_between_macos_env_reads_is_failed_look() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Some(python) = python_bin() else {
        return;
    };
    let mut h = Harness::new().await;
    let port = default_os_port().await.unwrap();
    let trigger = h.outside.join("exec-mid-read");
    let pid = h.start_orphan_cmd(
        &h.web,
        &[
            python.clone(),
            "-c".to_owned(),
            SAME_NAME_EXEC.to_owned(),
            python,
            port.to_string(),
            trigger.to_string_lossy().into_owned(),
            "cwd".to_owned(),
            h.outside_str(),
            BACKGROUND_JOB_MARKER.to_owned(),
            h.marker.clone(),
        ],
    );
    h.track_pid(pid);

    let ws = h.workspace_str();
    let deps = h.deps();
    eventually(
        || {
            matches!(
                check_attach(
                    &CheckAttachInput { workspace_path: &ws, app_root: "apps/web", port, pid: Some(pid) },
                    &deps
                ),
                AttachCheck::Ok { .. }
            )
            .then_some(())
        },
        "the holder to listen and pass the check",
    )
    .await;

    let racing_reader =
        ExecMidReadReader { real: default_socket_reader_deps(), armed: AtomicBool::new(true), trigger, pid };
    let racing_deps = RealAttachScanDeps {
        reader: racing_reader,
        uid: h.uid,
        self_pid: std::process::id(),
        excluded: HashSet::new(),
        owned_fn: None,
        terminal_shells: Vec::new(),
    };
    let input = RecheckInput { holder: pid, subtree: &[pid], workspace_path: &ws, app_root: "apps/web" };
    let torn = recheck_attached(&input, &racing_deps);
    assert!(!racing_deps.reader.armed.load(Ordering::Acquire), "the look read the environment");
    assert!(matches!(torn, AttachRecheck::FailedLook(_)), "expected FailedLook, got {torn:?}");
    assert_eq!(recheck_attached(&input, &deps), AttachRecheck::Refused(AttachProblem::AttachNotInApp));
}
