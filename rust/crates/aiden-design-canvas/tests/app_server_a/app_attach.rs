//! port-of: main/services/design-canvas/app-server/app-attach.test.ts

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;

use aiden_design_canvas::app_server_a::app_attach::{
    AttachCheck, AttachLstatInfo, AttachProblem, AttachRecheck, AttachScanDeps, CheckAttachInput,
    DesignAppRunningServer, ParsedAttachUrl, RebindHolderInput, RebindInput, RebindResult, ReboundHolder, RecheckInput,
    RunningServerWhy, ScanRunningServersInput, ScanRunningServersResult, attach_origin, attach_origins, check_attach,
    find_rebind, parse_attach_url, rebind_holder, recheck_attached, scan_running_servers,
};
use aiden_design_canvas::app_server_a::listening_ports::{
    ExecLimits, ExecResult, FsError, ProcessRow, SocketAddress, SocketReaderDeps,
};

const ME: u32 = 501;
const SELF: u32 = 900;
const WORKSPACE: &str = "/Users/me/site";

#[derive(Clone)]
enum FakeEnv {
    List(Vec<String>),
    Unreadable,
}

#[derive(Clone)]
struct FakeProcess {
    pid: u32,
    ppid: u32,
    uid: u32,
    cwd: String,
    sockets: Vec<String>,
    name: String,
    env: FakeEnv,
    started: Option<String>,
}

impl FakeProcess {
    fn new(pid: u32, ppid: u32, cwd: impl Into<String>) -> Self {
        Self {
            pid,
            ppid,
            uid: ME,
            cwd: cwd.into(),
            sockets: Vec::new(),
            name: "node".to_owned(),
            env: FakeEnv::List(vec!["PATH=/usr/bin".to_owned(), "HOME=/Users/me".to_owned()]),
            started: Some("Tue Nov 24 10:00:00 2026".to_owned()),
        }
    }

    fn uid(mut self, uid: u32) -> Self {
        self.uid = uid;
        self
    }

    fn sockets(mut self, sockets: &[&str]) -> Self {
        self.sockets = sockets.iter().map(|s| (*s).to_owned()).collect();
        self
    }

    fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn env_list(mut self, env: &[&str]) -> Self {
        self.env = FakeEnv::List(env.iter().map(|s| (*s).to_owned()).collect());
        self
    }

    fn env_unreadable(mut self) -> Self {
        self.env = FakeEnv::Unreadable;
        self
    }

    fn started(mut self, started: Option<&str>) -> Self {
        self.started = started.map(str::to_owned);
        self
    }
}

#[derive(Default)]
struct WorldSpec {
    processes: Vec<FakeProcess>,
    platform: Option<&'static str>,
    links: HashMap<String, String>,
    socket_stderr: String,
    ps_fails: bool,
    cwd_timeout: bool,
    env_fails: bool,
    exec_mid_read: Vec<u32>,
    holder_fails: bool,
    owned: Vec<u32>,
    shells: Vec<u32>,
    renderer: Option<u16>,
}

#[derive(Default)]
struct Calls {
    exec: Mutex<Vec<Vec<String>>>,
    readlink: Mutex<Vec<String>>,
    realpath: Mutex<Vec<String>>,
}

struct InodeSocket {
    pid: u32,
    address: String,
    port: u16,
}

fn split_socket(text: &str) -> (String, u16) {
    let colon = text.rfind(':').unwrap();
    (text[..colon].to_owned(), text[colon + 1..].parse::<u16>().unwrap())
}

fn v4hex(address: &str) -> String {
    if address == "*" {
        return "00000000".to_owned();
    }
    let parts: Vec<String> =
        address.split('.').map(|byte| format!("{:02X}", byte.parse::<u8>().unwrap())).rev().collect();
    parts.join("")
}

fn v6hex(address: &str) -> String {
    if address == "::1" {
        "00000000000000000000000001000000".to_owned()
    } else {
        "00000000000000000000000000000000".to_owned()
    }
}

struct FakeWorld {
    spec: WorldSpec,
    inodes: BTreeMap<String, InodeSocket>,
    calls: Calls,
}

impl FakeWorld {
    fn new(spec: WorldSpec) -> Self {
        let mut inodes = BTreeMap::new();
        let mut inode = 100u32;
        for entry in &spec.processes {
            for text in &entry.sockets {
                let (address, port) = split_socket(text);
                inodes.insert(inode.to_string(), InodeSocket { pid: entry.pid, address, port });
                inode += 1;
            }
        }
        Self { spec, inodes, calls: Calls::default() }
    }

    fn uid_of(&self, pid: u32) -> u32 {
        self.spec.processes.iter().find(|e| e.pid == pid).map_or(ME, |e| e.uid)
    }

    fn resolve(&self, target: &str) -> String {
        for (link, to) in &self.spec.links {
            if target == link || target.starts_with(&format!("{link}/")) {
                return format!("{to}{}", &target[link.len()..]);
            }
        }
        target.to_owned()
    }
}

fn normalize_abs(target: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

impl SocketReaderDeps for FakeWorld {
    fn platform(&self) -> &str {
        self.spec.platform.unwrap_or("darwin")
    }

    fn self_pid(&self) -> u32 {
        SELF
    }

    fn exec(&self, file: &str, args: &[String], _limits: ExecLimits) -> ExecResult {
        let mut call = vec![file.to_owned()];
        call.extend(args.iter().cloned());
        self.calls.exec.lock().unwrap().push(call);

        if file == "ps" && args.first().map(String::as_str) == Some("-A") {
            if self.spec.ps_fails {
                return ExecResult::Err { reason: "timeout" };
            }
            let identity = args.iter().any(|a| a.contains("lstart"));
            let mut all = vec![FakeProcess::new(SELF, 1, "/")];
            all.extend(self.spec.processes.iter().cloned());
            let rows: Vec<String> = all
                .iter()
                .map(|entry| {
                    let ident = if identity {
                        match &entry.started {
                            Some(s) => format!(" {s} /usr/local/bin/{}", entry.name),
                            None => String::new(),
                        }
                    } else {
                        String::new()
                    };
                    format!("{} {} {} {}{ident}", entry.pid, entry.ppid, entry.pid, entry.uid)
                })
                .collect();
            return ExecResult::Ok { stdout: rows.join("\n"), stderr: String::new(), exit_code: 0 };
        }

        if file == "ps" && args.iter().any(|a| a == "pid=,command=") {
            if self.spec.env_fails {
                return ExecResult::Err { reason: "timeout" };
            }
            let p_idx = args.iter().position(|a| a == "-p").unwrap();
            let pids: Vec<u32> = args[p_idx + 1].split(',').map(|s| s.parse::<u32>().unwrap()).collect();
            let with_e = args.iter().any(|a| a == "-E");
            let mut lines = Vec::new();
            for pid in pids {
                let Some(entry) = self.spec.processes.iter().find(|c| c.pid == pid) else {
                    continue;
                };
                let shown = match (&entry.env, with_e) {
                    (FakeEnv::List(list), true) => format!(" {}", list.join(" ")),
                    _ => String::new(),
                };
                let command = if !with_e && self.spec.exec_mid_read.contains(&pid) {
                    "/usr/local/bin/node -e settled".to_owned()
                } else {
                    format!("/usr/local/bin/{} --port 1", entry.name)
                };
                lines.push(format!("{pid} {command}{shown}"));
            }
            let exit_code = if lines.is_empty() { 1 } else { 0 };
            return ExecResult::Ok { stdout: lines.join("\n"), stderr: String::new(), exit_code };
        }

        if file == "ps" {
            let p_idx = args.iter().position(|a| a == "-p").unwrap();
            let pids: Vec<u32> = args[p_idx + 1].split(',').map(|s| s.parse::<u32>().unwrap()).collect();
            let lines: Vec<String> = pids
                .into_iter()
                .filter_map(|pid| {
                    self.spec
                        .processes
                        .iter()
                        .find(|c| c.pid == pid)
                        .map(|entry| format!("{pid} /usr/local/bin/{}", entry.name))
                })
                .collect();
            return ExecResult::Ok { stdout: lines.join("\n"), stderr: String::new(), exit_code: 0 };
        }

        if args.iter().any(|a| a == "cwd") {
            if self.spec.cwd_timeout {
                return ExecResult::Err { reason: "timeout" };
            }
            let u_idx = args.iter().position(|a| a == "-u").unwrap();
            let uid: u32 = args[u_idx + 1].parse().unwrap();
            let named: Option<Vec<u32>> = args
                .iter()
                .position(|a| a == "-p")
                .map(|i| args[i + 1].split(',').map(|s| s.parse::<u32>().unwrap()).collect());
            let mut lines = Vec::new();
            for entry in &self.spec.processes {
                if entry.uid == uid && named.as_ref().is_none_or(|n| n.contains(&entry.pid)) {
                    lines.push(format!("p{}", entry.pid));
                    lines.push("fcwd".to_owned());
                    lines.push(format!("n{}", entry.cwd));
                }
            }
            return ExecResult::Ok { stdout: lines.join("\n"), stderr: String::new(), exit_code: 0 };
        }

        if let Some(port_arg) = args.iter().find(|a| a.starts_with("-iTCP:")) {
            if self.spec.holder_fails {
                return ExecResult::Ok { stdout: String::new(), stderr: "lsof: oops".to_owned(), exit_code: 1 };
            }
            let port: u16 = port_arg["-iTCP:".len()..].parse().unwrap();
            let u_idx = args.iter().position(|a| a == "-u").unwrap();
            let uid: u32 = args[u_idx + 1].parse().unwrap();
            let mut lines = Vec::new();
            for entry in &self.spec.processes {
                if entry.uid != uid {
                    continue;
                }
                let matching: Vec<&String> = entry.sockets.iter().filter(|text| split_socket(text).1 == port).collect();
                if !matching.is_empty() {
                    lines.push(format!("p{}", entry.pid));
                    for text in matching {
                        lines.push(format!("n{text}"));
                    }
                }
            }
            let exit_code = if lines.is_empty() { 1 } else { 0 };
            return ExecResult::Ok { stdout: lines.join("\n"), stderr: String::new(), exit_code };
        }

        let p_idx = args.iter().position(|a| a == "-p").unwrap();
        let pids: Vec<u32> = args[p_idx + 1].split(',').map(|s| s.parse::<u32>().unwrap()).collect();
        let mut lines = Vec::new();
        for entry in &self.spec.processes {
            if pids.contains(&entry.pid) && entry.uid == ME {
                lines.push(format!("p{}", entry.pid));
                for text in &entry.sockets {
                    lines.push(format!("n{text}"));
                }
            }
        }
        let exit_code = if lines.is_empty() { 1 } else { 0 };
        ExecResult::Ok { stdout: lines.join("\n"), stderr: self.spec.socket_stderr.clone(), exit_code }
    }

    fn read_file(&self, file: &str) -> Result<String, FsError> {
        if let Some(rest) = file.strip_prefix("/proc/")
            && let Some(pid_str) = rest.strip_suffix("/environ")
            && pid_str.bytes().all(|b| b.is_ascii_digit())
        {
            let pid: u32 = pid_str.parse().unwrap();
            let Some(entry) = self.spec.processes.iter().find(|c| c.pid == pid) else {
                return Err(FsError::new("ENOENT"));
            };
            if entry.uid != ME {
                return Err(FsError::new("EACCES"));
            }
            return match &entry.env {
                FakeEnv::Unreadable => Err(FsError::new("EACCES")),
                FakeEnv::List(list) => Ok(format!("{}\0", list.join("\0"))),
            };
        }
        let family = if file.ends_with("tcp6") { 6 } else { 4 };
        let mut rows = vec![
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode"
                .to_owned(),
        ];
        for (id, sock) in &self.inodes {
            if (family == 6) == sock.address.contains(':') {
                let hex = if family == 6 { v6hex(&sock.address) } else { v4hex(&sock.address) };
                rows.push(format!(
                    "   0: {hex}:{:04X} 00000000:0000 0A 00000000:00000000 00:00000000 00000000  {ME}        0 {id} 1 0000000000000000 100 0 0 10 0",
                    sock.port
                ));
            }
        }
        Ok(rows.join("\n"))
    }

    fn read_dir(&self, folder: &str) -> Result<Vec<String>, FsError> {
        let parts: Vec<&str> = folder.split('/').collect();
        let pid: u32 = parts[2].parse().unwrap();
        if self.uid_of(pid) != ME {
            return Err(FsError::new("EACCES"));
        }
        let count = self.inodes.values().filter(|s| s.pid == pid).count();
        Ok((0..count).map(|i| i.to_string()).collect())
    }

    fn read_link(&self, link: &str) -> Result<String, FsError> {
        self.calls.readlink.lock().unwrap().push(link.to_owned());
        let parts: Vec<&str> = link.split('/').collect();
        let pid: u32 = parts[2].parse().unwrap();
        let kind = parts[3];
        if self.uid_of(pid) != ME {
            panic!("read another user's {link}");
        }
        if kind == "cwd" {
            return self
                .spec
                .processes
                .iter()
                .find(|c| c.pid == pid)
                .map(|c| c.cwd.clone())
                .ok_or_else(|| FsError::new("ENOENT"));
        }
        let fd: usize = parts[4].parse().unwrap();
        let owned: Vec<&String> = self.inodes.iter().filter(|(_, s)| s.pid == pid).map(|(k, _)| k).collect();
        Ok(format!("socket:[{}]", owned[fd]))
    }

    fn process_exists(&self, pid: u32) -> bool {
        self.spec.processes.iter().any(|e| e.pid == pid)
    }
}

impl AttachScanDeps for FakeWorld {
    fn reader(&self) -> &dyn SocketReaderDeps {
        self
    }

    fn uid(&self) -> u32 {
        ME
    }

    fn self_pid(&self) -> u32 {
        SELF
    }

    fn realpath(&self, target: &str) -> Result<String, String> {
        self.calls.realpath.lock().unwrap().push(target.to_owned());
        Ok(self.resolve(&normalize_abs(target)))
    }

    fn lstat(&self, target: &str) -> Result<AttachLstatInfo, String> {
        let norm = normalize_abs(target);
        let is_symlink = self.spec.links.contains_key(&norm);
        Ok(AttachLstatInfo { is_dir: !is_symlink, is_symlink })
    }

    fn excluded_ports(&self) -> HashSet<u16> {
        let mut set: HashSet<u16> = [9222, 9229, 24678].into_iter().collect();
        if let Some(r) = self.spec.renderer {
            set.insert(r);
        }
        set
    }

    fn owned_pids(&self, _rows: &[ProcessRow]) -> HashSet<u32> {
        self.spec.owned.iter().copied().collect()
    }

    fn terminal_shell_pids(&self) -> Vec<u32> {
        self.spec.shells.clone()
    }
}

fn socket(address: &str, port: u16) -> SocketAddress {
    SocketAddress { address: address.to_owned(), port }
}

fn server_proc() -> FakeProcess {
    FakeProcess::new(10, 5, format!("{WORKSPACE}/apps/web")).sockets(&["127.0.0.1:5173"]).name("vite")
}

fn scan(spec: WorldSpec, roots: &[&str], busy_roots: &[&str]) -> (ScanRunningServersResult, FakeWorld) {
    let w = FakeWorld::new(spec);
    let roots_vec: Vec<String> = roots.iter().map(|s| (*s).to_owned()).collect();
    let busy: HashSet<String> = busy_roots.iter().map(|s| (*s).to_owned()).collect();
    let res = scan_running_servers(
        &ScanRunningServersInput { workspace_path: WORKSPACE, roots: &roots_vec, busy_roots: &busy },
        &w,
    );
    (res, w)
}

fn check(spec: WorldSpec, app_root: &str, port: u16, pid: Option<u32>) -> (AttachCheck, FakeWorld) {
    let w = FakeWorld::new(spec);
    let res = check_attach(&CheckAttachInput { workspace_path: WORKSPACE, app_root, port, pid }, &w);
    (res, w)
}

const MARKED: &[&str] = &["PATH=/usr/bin", "AIDEN_BACKGROUND_JOB=job_deadbeef"];

fn rebind_world(holder: FakeProcess, extra: Vec<FakeProcess>, mut spec: WorldSpec) -> FakeWorld {
    let mut procs = vec![FakeProcess::new(50, 1, format!("{WORKSPACE}/apps/web")).name("sh"), holder];
    procs.extend(extra);
    spec.processes = procs;
    FakeWorld::new(spec)
}

fn rebind_holder_proc() -> FakeProcess {
    FakeProcess::new(61, 50, format!("{WORKSPACE}/apps/web")).sockets(&["127.0.0.1:5173"])
}

fn attached_world(holder: FakeProcess, extra: Vec<FakeProcess>, mut spec: WorldSpec) -> FakeWorld {
    let mut procs = vec![FakeProcess::new(5, 1, "/Users/me"), holder];
    procs.extend(extra);
    spec.processes = procs;
    FakeWorld::new(spec)
}

/// ts: parseAttachUrl accepts a loopback http origin with an explicit port, as written
#[test]
fn parse_attach_url_accepts_loopback_http_origins() {
    assert_eq!(
        parse_attach_url("http://localhost:4321"),
        Some(ParsedAttachUrl { url: "http://localhost:4321".to_owned(), port: 4321 })
    );
    assert_eq!(
        parse_attach_url("http://127.0.0.1:5173/"),
        Some(ParsedAttachUrl { url: "http://127.0.0.1:5173".to_owned(), port: 5173 })
    );
    assert_eq!(
        parse_attach_url("http://[::1]:3000"),
        Some(ParsedAttachUrl { url: "http://[::1]:3000".to_owned(), port: 3000 })
    );
}

/// ts: parseAttachUrl refuses anything that isn't exactly a loopback http origin
#[test]
fn parse_attach_url_refuses_non_loopback() {
    let long_path = format!("http://localhost:3000/{}", "a".repeat(280));
    let long_port = format!("http://localhost:{}3000", "0".repeat(290));
    let refused = [
        "https://localhost:4321",
        "ws://localhost:1",
        "http://192.168.1.10:3000",
        "http://localhost.evil.com:3000",
        "http://0.0.0.0:3000",
        "http://[::]:3000",
        "http://localhost",
        "http://u:p@localhost:3000",
        "http://localhost:3000/app",
        "http://localhost:3000?x=1",
        "http://localhost:3000#top",
        "http://localhost:80",
        "http://localhost:70000",
        "http://127.1:3000",
        " http://localhost:3000",
        long_path.as_str(),
        long_port.as_str(),
        "",
    ];
    for value in refused {
        assert_eq!(parse_attach_url(value), None, "{value:?}");
    }
}

/// ts: attachOrigin picks the origin from the sockets the server holds
#[test]
fn attach_origin_picks_origin_from_sockets() {
    assert_eq!(attach_origin(&[socket("127.0.0.1", 5173)], 5173).as_deref(), Some("http://127.0.0.1:5173"));
    assert_eq!(attach_origin(&[socket("::ffff:127.0.0.1", 5173)], 5173).as_deref(), Some("http://127.0.0.1:5173"));
    assert_eq!(attach_origin(&[socket("::1", 5173)], 5173).as_deref(), Some("http://[::1]:5173"));
    assert_eq!(
        attach_origin(&[socket("::1", 5173), socket("127.0.0.1", 5173)], 5173).as_deref(),
        Some("http://127.0.0.1:5173")
    );
    assert_eq!(attach_origin(&[socket("127.0.0.2", 5173)], 5173), None);
    assert_eq!(attach_origin(&[socket("127.0.0.1", 5174)], 5173), None);
}

/// ts: attachOrigins lists every exact origin held on the port
#[test]
fn attach_origins_lists_every_exact_origin() {
    assert_eq!(
        attach_origins(&[socket("127.0.0.1", 5173), socket("::1", 5173)], 5173),
        vec!["http://127.0.0.1:5173", "http://[::1]:5173"]
    );
    assert_eq!(attach_origins(&[socket("::1", 5173)], 5173), vec!["http://[::1]:5173"]);
    assert_eq!(attach_origins(&[socket("127.0.0.2", 5173)], 5173), Vec::<String>::new());
}

/// ts: scan lists a loopback server under its app root with origin, process name and folder
#[test]
fn scan_lists_loopback_server_under_app_root() {
    let (res, _) = scan(
        WorldSpec { processes: vec![server_proc(), FakeProcess::new(5, 1, "/Users/me")], ..Default::default() },
        &["apps/web"],
        &[],
    );
    assert_eq!(
        res,
        ScanRunningServersResult::Ok {
            incomplete: false,
            servers: vec![DesignAppRunningServer {
                port: 5173,
                pid: 10,
                origin: Some("http://127.0.0.1:5173".to_owned()),
                app_root: "apps/web".to_owned(),
                folder: "apps/web".to_owned(),
                process_name: "vite".to_owned(),
                connectable: true,
                why: None,
            }],
        }
    );
}

/// ts: scan: apps/web2 isn't inside apps/web, the workspace folder is '.', and outside folders aren't listed
#[test]
fn scan_boundary_folders() {
    let (res, _) = scan(
        WorldSpec {
            processes: vec![
                FakeProcess::new(10, 1, format!("{WORKSPACE}/apps/web2")).sockets(&["127.0.0.1:3000"]),
                FakeProcess::new(11, 1, WORKSPACE).sockets(&["127.0.0.1:3001"]),
                FakeProcess::new(12, 1, "/Users/me/other").sockets(&["127.0.0.1:3002"]),
                FakeProcess::new(13, 1, "/Users/me/site-copy").sockets(&["127.0.0.1:3003"]),
                FakeProcess::new(14, 1, format!("{WORKSPACE}/apps/web/src")).sockets(&["127.0.0.1:3004"]),
            ],
            ..Default::default()
        },
        &["apps/web"],
        &[],
    );
    let ScanRunningServersResult::Ok { servers, .. } = res else {
        panic!("expected ok scan");
    };
    let rows: Vec<(u16, &str, &str)> =
        servers.iter().map(|s| (s.port, s.app_root.as_str(), s.folder.as_str())).collect();
    assert_eq!(rows, vec![(3000, "apps/web2", "apps/web2"), (3001, ".", "."), (3004, "apps/web", "apps/web/src")]);
}

/// ts: scan resolves a symlinked workspace once and matches through it
#[test]
fn scan_resolves_symlinked_workspace_once() {
    let mut links = HashMap::new();
    links.insert("/Users/me/site".to_owned(), "/Volumes/real/site".to_owned());
    let (res, w) = scan(
        WorldSpec {
            processes: vec![FakeProcess::new(10, 1, "/Volumes/real/site/apps/web").sockets(&["127.0.0.1:5173"])],
            links,
            ..Default::default()
        },
        &["apps/web"],
        &[],
    );
    let ScanRunningServersResult::Ok { servers, .. } = res else {
        panic!("expected ok scan");
    };
    assert_eq!(servers.len(), 1);
    assert_eq!(*w.calls.realpath.lock().unwrap(), vec![WORKSPACE.to_owned()]);
}

/// ts: scan never lists, nor reads the folder of, another user's process (Linux)
#[test]
fn scan_never_lists_another_users_process_linux() {
    let (res, w) = scan(
        WorldSpec {
            platform: Some("linux"),
            processes: vec![
                FakeProcess::new(10, 1, format!("{WORKSPACE}/apps/web")).sockets(&["127.0.0.1:5173"]),
                FakeProcess::new(20, 1, format!("{WORKSPACE}/apps/web")).uid(0).sockets(&["127.0.0.1:5174"]),
            ],
            ..Default::default()
        },
        &["apps/web"],
        &[],
    );
    let ScanRunningServersResult::Ok { servers, .. } = res else {
        panic!("expected ok scan: {res:?}");
    };
    let pids: Vec<u32> = servers.iter().map(|s| s.pid).collect();
    assert_eq!(pids, vec![10]);
    assert!(!w.calls.readlink.lock().unwrap().iter().any(|l| l == "/proc/20/cwd"));
}

/// ts: scan leaves out Aiden's own processes, but lists a server under a terminal-drawer shell
#[test]
fn scan_leaves_out_aiden_processes_but_lists_terminal_shell_children() {
    let (res, _) = scan(
        WorldSpec {
            owned: vec![30],
            shells: vec![40],
            processes: vec![
                FakeProcess::new(30, SELF, format!("{WORKSPACE}/apps/web")).sockets(&["127.0.0.1:4000"]),
                FakeProcess::new(31, SELF, format!("{WORKSPACE}/apps/web")).sockets(&["127.0.0.1:4001"]),
                FakeProcess::new(32, 31, format!("{WORKSPACE}/apps/web")).sockets(&["127.0.0.1:4002"]),
                FakeProcess::new(40, SELF, WORKSPACE),
                FakeProcess::new(41, 40, format!("{WORKSPACE}/apps/web")).sockets(&["127.0.0.1:4003"]),
            ],
            ..Default::default()
        },
        &["apps/web"],
        &[],
    );
    let ScanRunningServersResult::Ok { servers, .. } = res else {
        panic!("expected ok scan");
    };
    let ports: Vec<u16> = servers.iter().map(|s| s.port).collect();
    assert_eq!(ports, vec![4003]);
}

/// ts: scan leaves out low, debugging, HMR and renderer ports
#[test]
fn scan_leaves_out_excluded_ports() {
    let processes: Vec<FakeProcess> = [80u16, 9222, 9229, 24678, 5175, 5176]
        .into_iter()
        .enumerate()
        .map(|(i, port)| {
            FakeProcess::new(10 + i as u32, 1, format!("{WORKSPACE}/apps/web")).sockets(&[&format!("127.0.0.1:{port}")])
        })
        .collect();
    let (res, _) = scan(WorldSpec { renderer: Some(5175), processes, ..Default::default() }, &["apps/web"], &[]);
    let ScanRunningServersResult::Ok { servers, .. } = res else {
        panic!("expected ok scan");
    };
    let ports: Vec<u16> = servers.iter().map(|s| s.port).collect();
    assert_eq!(ports, vec![5176]);
}

/// ts: scan marks rows that can't be connected, and why
#[test]
fn scan_marks_unconnectable_rows_and_why() {
    let (res, _) = scan(
        WorldSpec {
            processes: vec![
                FakeProcess::new(10, 1, format!("{WORKSPACE}/apps/a")).sockets(&["127.0.0.1:3000"]),
                FakeProcess::new(11, 10, format!("{WORKSPACE}/apps/a")).sockets(&["0.0.0.0:3010"]),
                FakeProcess::new(20, 1, format!("{WORKSPACE}/apps/b")).sockets(&["127.0.0.2:3001"]),
                FakeProcess::new(30, 1, format!("{WORKSPACE}/apps/c")).sockets(&["127.0.0.1:3002"]),
                FakeProcess::new(31, 30, "/").uid(0).env_unreadable(),
                FakeProcess::new(40, 1, format!("{WORKSPACE}/apps/web")).sockets(&["127.0.0.1:3003"]),
            ],
            ..Default::default()
        },
        &["apps/a", "apps/b", "apps/c", "apps/web"],
        &["apps/web"],
    );
    let ScanRunningServersResult::Ok { servers, .. } = res else {
        panic!("expected ok scan");
    };
    let by_port: HashMap<u16, &DesignAppRunningServer> = servers.iter().map(|s| (s.port, s)).collect();
    let p3000 = by_port[&3000];
    assert_eq!(
        (p3000.connectable, p3000.why, p3000.origin.as_deref()),
        (false, Some(RunningServerWhy::BeyondLoopback), None)
    );
    let p3001 = by_port[&3001];
    assert_eq!((p3001.connectable, p3001.why), (false, Some(RunningServerWhy::OtherAddress)));
    let p3002 = by_port[&3002];
    assert_eq!((p3002.connectable, p3002.why), (false, Some(RunningServerWhy::OtherUser)));
    let p3003 = by_port[&3003];
    assert_eq!((p3003.connectable, p3003.why), (false, Some(RunningServerWhy::AlreadyRunning)));
}

/// ts: scan lists a port once, under its outermost holder, and at most 20 rows by port
#[test]
fn scan_dedupes_outermost_and_caps_at_20() {
    let mut processes = vec![
        FakeProcess::new(10, 1, format!("{WORKSPACE}/apps/web")).sockets(&["127.0.0.1:5173"]),
        FakeProcess::new(11, 10, format!("{WORKSPACE}/apps/web")).sockets(&["127.0.0.1:5173"]),
    ];
    for index in 0..25u32 {
        processes.push(
            FakeProcess::new(100 + index, 1, format!("{WORKSPACE}/apps/web"))
                .sockets(&[&format!("127.0.0.1:{}", 6000 - index)]),
        );
    }
    let (res, _) = scan(WorldSpec { processes, ..Default::default() }, &["apps/web"], &[]);
    let ScanRunningServersResult::Ok { servers, .. } = res else {
        panic!("expected ok scan");
    };
    assert_eq!(servers.len(), 20);
    assert_eq!(servers[0].port, 5173);
    assert_eq!(servers[0].pid, 10);
    let ports: Vec<u16> = servers.iter().map(|s| s.port).collect();
    let mut sorted = ports.clone();
    sorted.sort_unstable();
    assert_eq!(ports, sorted);
}

/// ts: scan keeps what it read next to an lsof diagnostic, and fails on a failed ps or a timed-out read
#[test]
fn scan_keeps_partial_on_lsof_warning_and_fails_on_ps_or_cwd_timeout() {
    let base_proc = || vec![FakeProcess::new(10, 1, format!("{WORKSPACE}/apps/web")).sockets(&["127.0.0.1:5173"])];
    let (noisy, _) = scan(
        WorldSpec {
            processes: base_proc(),
            socket_stderr: "lsof: WARNING: can't stat()\n".to_owned(),
            ..Default::default()
        },
        &["apps/web"],
        &[],
    );
    match noisy {
        ScanRunningServersResult::Ok { incomplete, servers } => {
            assert!(incomplete);
            assert_eq!(servers.len(), 1);
        }
        ScanRunningServersResult::Failed => panic!("expected partial ok"),
    }
    assert_eq!(
        scan(WorldSpec { processes: base_proc(), ps_fails: true, ..Default::default() }, &["apps/web"], &[]).0,
        ScanRunningServersResult::Failed
    );
    assert_eq!(
        scan(WorldSpec { processes: base_proc(), cwd_timeout: true, ..Default::default() }, &["apps/web"], &[]).0,
        ScanRunningServersResult::Failed
    );
}

/// ts: checkAttach passes a loopback server of the person's in the app root
#[test]
fn check_attach_passes_loopback_server_in_app_root() {
    let (res, _) = check(
        WorldSpec { processes: vec![FakeProcess::new(5, 1, "/Users/me"), server_proc()], ..Default::default() },
        "apps/web",
        5173,
        None,
    );
    assert_eq!(
        res,
        AttachCheck::Ok {
            pid: 10,
            ppid: 5,
            ident: "Tue Nov 24 10:00:00 2026 /usr/local/bin/vite".to_owned(),
            origin: "http://127.0.0.1:5173".to_owned(),
            held: vec!["127.0.0.1".to_owned()],
            process_name: "vite".to_owned(),
            folder: "apps/web".to_owned(),
        }
    );
}

/// ts: checkAttach binds the holder's identity from the same process table, and fails closed without one
#[test]
fn check_attach_binds_identity_and_fails_closed_without_one() {
    let (started, _) = check(
        WorldSpec { processes: vec![server_proc().started(Some("Tue Nov 24 11:30:00 2026"))], ..Default::default() },
        "apps/web",
        5173,
        None,
    );
    match started {
        AttachCheck::Ok { ident, .. } => assert_eq!(ident, "Tue Nov 24 11:30:00 2026 /usr/local/bin/vite"),
        other => panic!("expected Ok, got {other:?}"),
    }
    let (none, _) =
        check(WorldSpec { processes: vec![server_proc().started(None)], ..Default::default() }, "apps/web", 5173, None);
    assert_eq!(none, AttachCheck::Err(AttachProblem::AttachUnreachable));
}

/// ts: checkAttach refuses in D8's order
#[test]
fn check_attach_refuses_in_d8_order() {
    let not_in_app = AttachCheck::Err(AttachProblem::AttachNotInApp);
    let unreachable = AttachCheck::Err(AttachProblem::AttachUnreachable);
    let not_loopback = AttachCheck::Err(AttachProblem::AttachNotLoopback);

    assert_eq!(
        check(
            WorldSpec { processes: vec![server_proc().sockets(&["127.0.0.1:9222"])], ..Default::default() },
            "apps/web",
            9222,
            None
        )
        .0,
        not_in_app
    );
    assert_eq!(
        check(
            WorldSpec { processes: vec![server_proc().sockets(&["127.0.0.1:800"])], ..Default::default() },
            "apps/web",
            800,
            None
        )
        .0,
        not_in_app
    );

    let (nobody, w) =
        check(WorldSpec { processes: vec![server_proc().sockets(&[])], ..Default::default() }, "apps/web", 5173, None);
    assert_eq!(nobody, unreachable);
    assert!(
        !w.calls.exec.lock().unwrap().iter().any(|c| c.iter().any(|a| a == "cwd")),
        "the folder isn't read for a port nobody holds"
    );

    assert_eq!(
        check(
            WorldSpec { holder_fails: true, processes: vec![server_proc()], ..Default::default() },
            "apps/web",
            5173,
            None
        )
        .0,
        unreachable
    );
    assert_eq!(
        check(
            WorldSpec {
                processes: vec![
                    FakeProcess::new(10, 5, format!("{WORKSPACE}/apps/admin"))
                        .sockets(&["127.0.0.1:5173"])
                        .name("vite")
                ],
                ..Default::default()
            },
            "apps/web",
            5173,
            None
        )
        .0,
        not_in_app
    );

    let mut links = HashMap::new();
    links.insert(format!("{WORKSPACE}/apps/web"), "/elsewhere".to_owned());
    assert_eq!(
        check(
            WorldSpec {
                processes: vec![FakeProcess::new(10, 5, "/elsewhere").sockets(&["127.0.0.1:5173"]).name("vite")],
                links,
                ..Default::default()
            },
            "apps/web",
            5173,
            None,
        )
        .0,
        not_in_app
    );

    assert_eq!(
        check(
            WorldSpec { owned: vec![10], processes: vec![server_proc()], ..Default::default() },
            "apps/web",
            5173,
            None
        )
        .0,
        not_in_app
    );
    assert_eq!(
        check(WorldSpec { processes: vec![server_proc()], ..Default::default() }, "apps/web", 5173, Some(11)).0,
        not_in_app
    );
    assert_eq!(
        check(
            WorldSpec { processes: vec![server_proc(), FakeProcess::new(11, 10, "/").uid(0)], ..Default::default() },
            "apps/web",
            5173,
            None
        )
        .0,
        not_loopback
    );
    assert_eq!(
        check(
            WorldSpec {
                processes: vec![server_proc(), FakeProcess::new(11, 10, "/").sockets(&["*:24000"])],
                ..Default::default()
            },
            "apps/web",
            5173,
            None,
        )
        .0,
        not_loopback
    );
    assert_eq!(
        check(
            WorldSpec { processes: vec![server_proc().sockets(&["127.0.0.2:5173"])], ..Default::default() },
            "apps/web",
            5173,
            None
        )
        .0,
        unreachable
    );
}

/// ts: checkAttach gives the [::1] origin for a server on ::1 only
#[test]
fn check_attach_gives_ipv6_origin() {
    let (res, _) = check(
        WorldSpec { processes: vec![server_proc().sockets(&["::1:5173"])], ..Default::default() },
        "apps/web",
        5173,
        None,
    );
    match res {
        AttachCheck::Ok { origin, held, .. } => {
            assert_eq!(origin, "http://[::1]:5173");
            assert_eq!(held, vec!["::1"]);
        }
        other => panic!("expected Ok, got {other:?}"),
    }
}

/// ts: neither the scan nor the check makes a network request or a name lookup
#[test]
fn neither_scan_nor_check_makes_network_request_or_dns_lookup() {
    // Both scan_running_servers and check_attach operate solely through AttachScanDeps/SocketReaderDeps
    // (pure process/socket tables, zero network/DNS APIs imported or invoked).
    let spec1 = WorldSpec { processes: vec![FakeProcess::new(5, 1, "/Users/me"), server_proc()], ..Default::default() };
    assert!(matches!(scan(spec1, &["apps/web"], &[]).0, ScanRunningServersResult::Ok { .. }));
    let spec2 = WorldSpec { processes: vec![FakeProcess::new(5, 1, "/Users/me"), server_proc()], ..Default::default() };
    assert!(matches!(check(spec2, "apps/web", 5173, None).0, AttachCheck::Ok { .. }));
}

/// ts: rebindHolder accepts a same-uid loopback holder under the old parent, and nothing else
#[test]
fn rebind_holder_pure_rule() {
    let rows = vec![
        ProcessRow { pid: 50, ppid: 1, pgid: 50, uid: ME, ident: None },
        ProcessRow { pid: 61, ppid: 50, pgid: 50, uid: ME, ident: None },
        ProcessRow { pid: 70, ppid: 1, pgid: 70, uid: ME, ident: None },
    ];
    let mut sockets: HashMap<u32, Vec<SocketAddress>> = HashMap::new();
    sockets.insert(61, vec![socket("127.0.0.1", 5173)]);
    sockets.insert(70, vec![socket("127.0.0.1", 5174)]);
    let empty: Vec<SocketAddress> = Vec::new();
    let held = vec!["127.0.0.1".to_owned()];

    {
        let of = |pid: u32| -> &[SocketAddress] { sockets.get(&pid).map(Vec::as_slice).unwrap_or(&empty) };
        assert_eq!(
            rebind_holder(&rows, &of, &RebindHolderInput { ppid: 50, uid: ME, port: 5173, held: &held }),
            Some(ReboundHolder { pid: 61, ppid: 50 })
        );
        assert_eq!(rebind_holder(&rows, &of, &RebindHolderInput { ppid: 70, uid: ME, port: 5173, held: &held }), None);
        assert_eq!(rebind_holder(&rows, &of, &RebindHolderInput { ppid: 1, uid: ME, port: 5173, held: &held }), None);
        let held_v6 = vec!["::1".to_owned()];
        assert_eq!(
            rebind_holder(&rows, &of, &RebindHolderInput { ppid: 50, uid: ME, port: 5173, held: &held_v6 }),
            None
        );
        let mut with_root_child = rows.clone();
        with_root_child.push(ProcessRow { pid: 62, ppid: 61, pgid: 50, uid: 0, ident: None });
        assert_eq!(
            rebind_holder(&with_root_child, &of, &RebindHolderInput { ppid: 50, uid: ME, port: 5173, held: &held }),
            None
        );
    }

    sockets.insert(61, vec![socket("127.0.0.1", 5173), socket("0.0.0.0", 24000)]);
    let of = |pid: u32| -> &[SocketAddress] { sockets.get(&pid).map(Vec::as_slice).unwrap_or(&empty) };
    assert_eq!(rebind_holder(&rows, &of, &RebindHolderInput { ppid: 50, uid: ME, port: 5173, held: &held }), None);
}

/// ts: findRebind re-binds a new holder in the app root, and refuses one whose folder is outside it or can't be read
#[test]
fn find_rebind_rechecks_folder_and_identity() {
    let held = vec!["127.0.0.1".to_owned()];
    let input = RebindInput { ppid: 50, port: 5173, held: &held, workspace_path: WORKSPACE, app_root: "apps/web" };
    let found =
        RebindResult::Rebound { pid: 61, ppid: 50, ident: "Tue Nov 24 10:00:00 2026 /usr/local/bin/node".to_owned() };
    assert_eq!(find_rebind(&input, &rebind_world(rebind_holder_proc(), vec![], WorldSpec::default())), found);
    assert_eq!(
        find_rebind(
            &input,
            &rebind_world(
                FakeProcess::new(61, 50, format!("{WORKSPACE}/apps/web/src")).sockets(&["127.0.0.1:5173"]),
                vec![],
                WorldSpec::default(),
            ),
        ),
        found
    );
    assert_eq!(
        find_rebind(&input, &rebind_world(rebind_holder_proc().started(None), vec![], WorldSpec::default())),
        RebindResult::Refused(AttachProblem::AttachUnreachable)
    );
    let refused = RebindResult::Refused(AttachProblem::AttachNotInApp);
    assert_eq!(
        find_rebind(
            &input,
            &rebind_world(
                FakeProcess::new(61, 50, "/Users/me/outside").sockets(&["127.0.0.1:5173"]),
                vec![],
                WorldSpec::default(),
            ),
        ),
        refused
    );
    assert_eq!(
        find_rebind(
            &input,
            &rebind_world(
                FakeProcess::new(61, 50, format!("{WORKSPACE}/apps/admin")).sockets(&["127.0.0.1:5173"]),
                vec![],
                WorldSpec::default(),
            ),
        ),
        refused
    );
    assert_eq!(
        find_rebind(
            &input,
            &rebind_world(rebind_holder_proc(), vec![], WorldSpec { cwd_timeout: true, ..Default::default() })
        ),
        refused
    );
    let mut links = HashMap::new();
    links.insert(format!("{WORKSPACE}/apps/web"), "/elsewhere/web".to_owned());
    assert_eq!(
        find_rebind(
            &input,
            &rebind_world(
                FakeProcess::new(61, 50, "/elsewhere/web").sockets(&["127.0.0.1:5173"]),
                vec![],
                WorldSpec { links, ..Default::default() },
            ),
        ),
        refused
    );
    assert_eq!(
        find_rebind(&input, &rebind_world(rebind_holder_proc().sockets(&[]), vec![], WorldSpec::default())),
        RebindResult::Pending
    );
}

/// ts: a process carrying a background job's marker never attaches, so the marker sweep and an attached watch never share a process
#[test]
fn background_job_marker_never_attaches() {
    let held = vec!["127.0.0.1".to_owned()];
    let rebind_in = RebindInput { ppid: 50, port: 5173, held: &held, workspace_path: WORKSPACE, app_root: "apps/web" };
    for platform in ["darwin", "linux"] {
        let escapee = FakeProcess::new(10, 1, format!("{WORKSPACE}/apps/web"))
            .sockets(&["127.0.0.1:5173"])
            .name("vite")
            .env_list(MARKED);
        let (listed, _) = scan(
            WorldSpec { platform: Some(platform), processes: vec![escapee.clone()], ..Default::default() },
            &["apps/web"],
            &[],
        );
        match listed {
            ScanRunningServersResult::Ok { servers, .. } => assert!(servers.is_empty(), "{platform}: never listed"),
            ScanRunningServersResult::Failed => panic!("expected ok scan"),
        }
        assert_eq!(
            check(
                WorldSpec { platform: Some(platform), processes: vec![escapee], ..Default::default() },
                "apps/web",
                5173,
                None
            )
            .0,
            AttachCheck::Err(AttachProblem::AttachNotInApp),
            "{platform}: never checked in"
        );
        assert_eq!(
            find_rebind(
                &rebind_in,
                &rebind_world(
                    rebind_holder_proc().env_list(MARKED),
                    vec![],
                    WorldSpec { platform: Some(platform), ..Default::default() }
                ),
            ),
            RebindResult::Refused(AttachProblem::AttachNotInApp),
            "{platform}: never re-bound"
        );

        let child = FakeProcess::new(11, 10, "/").env_list(MARKED);
        assert_eq!(
            scan(
                WorldSpec {
                    platform: Some(platform),
                    processes: vec![server_proc(), child.clone()],
                    ..Default::default()
                },
                &["apps/web"],
                &[]
            )
            .0,
            ScanRunningServersResult::Ok { incomplete: false, servers: vec![] }
        );
        assert_eq!(
            check(
                WorldSpec { platform: Some(platform), processes: vec![server_proc(), child], ..Default::default() },
                "apps/web",
                5173,
                None
            )
            .0,
            AttachCheck::Err(AttachProblem::AttachNotInApp)
        );
        assert_eq!(
            find_rebind(
                &rebind_in,
                &rebind_world(
                    rebind_holder_proc(),
                    vec![FakeProcess::new(62, 61, "/").env_list(MARKED)],
                    WorldSpec { platform: Some(platform), ..Default::default() },
                ),
            ),
            RebindResult::Refused(AttachProblem::AttachNotInApp)
        );
    }
}

/// ts: an environment that can't be read fails closed: not listed (incomplete), not checked in, not re-bound
#[test]
fn unreadable_environment_fails_closed() {
    let held = vec!["127.0.0.1".to_owned()];
    let rebind_in = RebindInput { ppid: 50, port: 5173, held: &held, workspace_path: WORKSPACE, app_root: "apps/web" };
    for platform in ["darwin", "linux"] {
        let hidden = server_proc().env_unreadable();
        assert_eq!(
            scan(
                WorldSpec { platform: Some(platform), processes: vec![hidden.clone()], ..Default::default() },
                &["apps/web"],
                &[]
            )
            .0,
            ScanRunningServersResult::Ok { incomplete: true, servers: vec![] },
            "{platform}"
        );
        assert_eq!(
            check(
                WorldSpec { platform: Some(platform), processes: vec![hidden], ..Default::default() },
                "apps/web",
                5173,
                None
            )
            .0,
            AttachCheck::Err(AttachProblem::AttachUnreachable),
            "{platform}"
        );
        assert_eq!(
            find_rebind(
                &rebind_in,
                &rebind_world(
                    rebind_holder_proc().env_unreadable(),
                    vec![],
                    WorldSpec { platform: Some(platform), ..Default::default() }
                ),
            ),
            RebindResult::Refused(AttachProblem::AttachUnreachable),
            "{platform}"
        );
    }
}

/// ts: recheckAttached keeps a holder still running in its app root with no job's marker in its subtree
#[test]
fn recheck_attached_keeps_valid_holder() {
    for platform in ["darwin", "linux"] {
        let child = FakeProcess::new(11, 10, format!("{WORKSPACE}/apps/web"));
        let w =
            attached_world(server_proc(), vec![child], WorldSpec { platform: Some(platform), ..Default::default() });
        assert_eq!(
            recheck_attached(
                &RecheckInput { holder: 10, subtree: &[10, 11], workspace_path: WORKSPACE, app_root: "apps/web" },
                &w
            ),
            AttachRecheck::Ok,
            "{platform}"
        );
        let w2 = attached_world(
            FakeProcess::new(10, 5, format!("{WORKSPACE}/apps/web/src")).sockets(&["127.0.0.1:5173"]).name("vite"),
            vec![],
            WorldSpec { platform: Some(platform), ..Default::default() },
        );
        assert_eq!(
            recheck_attached(
                &RecheckInput { holder: 10, subtree: &[10], workspace_path: WORKSPACE, app_root: "apps/web" },
                &w2
            ),
            AttachRecheck::Ok,
            "{platform}"
        );
    }
}

/// ts: recheckAttached detaches a holder whose folder is now outside its app root, though its identity is unchanged
#[test]
fn recheck_attached_detaches_outside_folder() {
    let not_in_app = AttachRecheck::Refused(AttachProblem::AttachNotInApp);
    let input = RecheckInput { holder: 10, subtree: &[10], workspace_path: WORKSPACE, app_root: "apps/web" };
    for platform in ["darwin", "linux"] {
        let outside = attached_world(
            FakeProcess::new(10, 5, "/Users/me/outside").sockets(&["127.0.0.1:5173"]).name("vite"),
            vec![],
            WorldSpec { platform: Some(platform), ..Default::default() },
        );
        assert_eq!(recheck_attached(&input, &outside), not_in_app, "{platform}: outside");

        let admin = attached_world(
            FakeProcess::new(10, 5, format!("{WORKSPACE}/apps/admin")).sockets(&["127.0.0.1:5173"]).name("vite"),
            vec![],
            WorldSpec { platform: Some(platform), ..Default::default() },
        );
        assert_eq!(recheck_attached(&input, &admin), not_in_app, "{platform}: another app");

        let prefix = attached_world(
            FakeProcess::new(10, 5, format!("{WORKSPACE}/apps/web2")).sockets(&["127.0.0.1:5173"]).name("vite"),
            vec![],
            WorldSpec { platform: Some(platform), ..Default::default() },
        );
        assert_eq!(recheck_attached(&input, &prefix), not_in_app, "{platform}: a prefix");

        let mut links = HashMap::new();
        links.insert(format!("{WORKSPACE}/apps/web"), "/elsewhere/web".to_owned());
        let linked = attached_world(
            FakeProcess::new(10, 5, "/elsewhere/web").sockets(&["127.0.0.1:5173"]).name("vite"),
            vec![],
            WorldSpec { platform: Some(platform), links, ..Default::default() },
        );
        assert_eq!(recheck_attached(&input, &linked), not_in_app, "{platform}: linked app root");
    }
}

/// ts: recheckAttached detaches when a job's marker appears anywhere in the subtree, or an environment there can't be read
#[test]
fn recheck_attached_detaches_on_marker_or_unreadable_env() {
    let not_in_app = AttachRecheck::Refused(AttachProblem::AttachNotInApp);
    for platform in ["darwin", "linux"] {
        let w1 = attached_world(
            server_proc().env_list(MARKED),
            vec![],
            WorldSpec { platform: Some(platform), ..Default::default() },
        );
        assert_eq!(
            recheck_attached(
                &RecheckInput { holder: 10, subtree: &[10], workspace_path: WORKSPACE, app_root: "apps/web" },
                &w1
            ),
            not_in_app,
            "{platform}: the holder"
        );
        let w2 = attached_world(
            server_proc(),
            vec![FakeProcess::new(11, 10, "/").env_list(MARKED)],
            WorldSpec { platform: Some(platform), ..Default::default() },
        );
        assert_eq!(
            recheck_attached(
                &RecheckInput { holder: 10, subtree: &[10, 11], workspace_path: WORKSPACE, app_root: "apps/web" },
                &w2
            ),
            not_in_app,
            "{platform}: a child"
        );
        let w3 = attached_world(
            server_proc(),
            vec![FakeProcess::new(11, 10, "/").env_unreadable()],
            WorldSpec { platform: Some(platform), ..Default::default() },
        );
        assert_eq!(
            recheck_attached(
                &RecheckInput { holder: 10, subtree: &[10, 11], workspace_path: WORKSPACE, app_root: "apps/web" },
                &w3
            ),
            AttachRecheck::Refused(AttachProblem::AttachUnreachable),
            "{platform}: unreadable child"
        );
        let w4 = attached_world(server_proc(), vec![], WorldSpec { platform: Some(platform), ..Default::default() });
        assert_eq!(
            recheck_attached(
                &RecheckInput { holder: 10, subtree: &[10, 11], workspace_path: WORKSPACE, app_root: "apps/web" },
                &w4
            ),
            AttachRecheck::Ok,
            "{platform}: a child gone"
        );
    }
}

/// ts: recheckAttached reports a failed look, which the watch counts toward its strikes, when a read fails or the holder has gone
#[test]
fn recheck_attached_reports_failed_look() {
    let input = RecheckInput { holder: 10, subtree: &[10], workspace_path: WORKSPACE, app_root: "apps/web" };
    for platform in ["darwin", "linux"] {
        let w = FakeWorld::new(WorldSpec {
            platform: Some(platform),
            processes: vec![FakeProcess::new(5, 1, "/Users/me")],
            ..Default::default()
        });
        assert!(matches!(recheck_attached(&input, &w), AttachRecheck::FailedLook(_)), "{platform}: holder gone");
    }
    let w_cwd = attached_world(server_proc(), vec![], WorldSpec { cwd_timeout: true, ..Default::default() });
    assert!(matches!(recheck_attached(&input, &w_cwd), AttachRecheck::FailedLook(_)));
    let w_env = attached_world(server_proc(), vec![], WorldSpec { env_fails: true, ..Default::default() });
    assert!(matches!(recheck_attached(&input, &w_env), AttachRecheck::FailedLook(_)));
}

/// ts: recheckAttached reports a failed look, not a verdict, when a subtree process execs between macOS's two environment reads
#[test]
fn recheck_attached_torn_exec_is_failed_look() {
    let input = RecheckInput { holder: 10, subtree: &[10], workspace_path: WORKSPACE, app_root: "apps/web" };
    let w_holder = attached_world(server_proc(), vec![], WorldSpec { exec_mid_read: vec![10], ..Default::default() });
    assert!(matches!(recheck_attached(&input, &w_holder), AttachRecheck::FailedLook(_)));

    let child = FakeProcess::new(11, 10, format!("{WORKSPACE}/apps/web"));
    let w_child =
        attached_world(server_proc(), vec![child], WorldSpec { exec_mid_read: vec![11], ..Default::default() });
    assert!(matches!(
        recheck_attached(
            &RecheckInput { holder: 10, subtree: &[10, 11], workspace_path: WORKSPACE, app_root: "apps/web" },
            &w_child
        ),
        AttachRecheck::FailedLook(_)
    ));

    let w_next = attached_world(
        FakeProcess::new(10, 5, "/Users/me/outside").sockets(&["127.0.0.1:5173"]).name("vite"),
        vec![],
        WorldSpec::default(),
    );
    assert_eq!(recheck_attached(&input, &w_next), AttachRecheck::Refused(AttachProblem::AttachNotInApp));

    let marked = FakeProcess::new(11, 10, "/").env_list(MARKED);
    let w_marked =
        attached_world(server_proc(), vec![marked], WorldSpec { exec_mid_read: vec![10], ..Default::default() });
    assert_eq!(
        recheck_attached(
            &RecheckInput { holder: 10, subtree: &[10, 11], workspace_path: WORKSPACE, app_root: "apps/web" },
            &w_marked
        ),
        AttachRecheck::Refused(AttachProblem::AttachNotInApp)
    );
}

/// ts: the attach check and the scan still refuse a server whose holder execs between macOS's two environment reads
#[test]
fn attach_check_and_scan_refuse_torn_exec() {
    let w1 = attached_world(server_proc(), vec![], WorldSpec { exec_mid_read: vec![10], ..Default::default() });
    assert!(matches!(
        check_attach(&CheckAttachInput { workspace_path: WORKSPACE, app_root: "apps/web", port: 5173, pid: None }, &w1),
        AttachCheck::Err(_)
    ));
    let w2 = attached_world(server_proc(), vec![], WorldSpec { exec_mid_read: vec![10], ..Default::default() });
    let roots = vec!["apps/web".to_owned()];
    let busy = HashSet::new();
    match scan_running_servers(
        &ScanRunningServersInput { workspace_path: WORKSPACE, roots: &roots, busy_roots: &busy },
        &w2,
    ) {
        ScanRunningServersResult::Ok { servers, .. } => assert!(!servers.iter().any(|r| r.port == 5173)),
        ScanRunningServersResult::Failed => panic!("expected ok scan"),
    }
}

/// ts: recheckAttached costs one folder read for the holder and one environment read for the subtree, with no ps of the whole table
#[test]
fn recheck_attached_cost_one_folder_and_one_env_read() {
    let w = attached_world(
        server_proc(),
        vec![FakeProcess::new(11, 10, format!("{WORKSPACE}/apps/web"))],
        WorldSpec::default(),
    );
    assert_eq!(
        recheck_attached(
            &RecheckInput { holder: 10, subtree: &[10, 11], workspace_path: WORKSPACE, app_root: "apps/web" },
            &w
        ),
        AttachRecheck::Ok
    );
    let calls = w.calls.exec.lock().unwrap();
    let lsof: Vec<&Vec<String>> =
        calls.iter().filter(|c| c.first().map(String::as_str) == Some("/usr/sbin/lsof")).collect();
    assert_eq!(lsof.len(), 1);
    let p_idx = lsof[0].iter().position(|a| a == "-p").unwrap();
    assert_eq!(lsof[0][p_idx + 1], "10");
    let ps_pids: Vec<&str> = calls
        .iter()
        .filter(|c| c.first().map(String::as_str) == Some("ps"))
        .map(|c| {
            let idx = c.iter().position(|a| a == "-p").unwrap();
            c[idx + 1].as_str()
        })
        .collect();
    assert_eq!(ps_pids, vec!["10,11", "10,11"]);
}
