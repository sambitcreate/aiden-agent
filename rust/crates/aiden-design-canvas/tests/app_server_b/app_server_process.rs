//! port-of: main/services/design-canvas/app-server/app-server-process.test.ts

use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_design_canvas::app_server_b::canvas_config::{
    SaveCanvasConfigChoice, read_canvas_config, save_canvas_config_app,
};
use aiden_design_canvas::app_server_b::launch_support::{
    ActionActor, ConsentService, DESIGN_APP_CONSENT_TIMEOUT_MS, DesignAppAttachDeps, DesignAppConsent,
    DesignAppConsentAnswer, DesignAppConsentOwner, DesignAppsSnapshot, DesignWorkspace, FileDesignAppRecords,
    JobSockets, RealDesignAppAttach, TokioTimerDriver, UnsubscribeFn, WorkspacePermission,
};
use aiden_design_canvas::app_server_b::real_runtime::{
    ChooseAppPortInput, DesignAppJobs, DesignJobState, DetectWebAppOptions, RealBackgroundJobs,
    RealBackgroundJobsOptions, StartDesignJobError, StartDesignJobInput, choose_app_port, default_os_port,
    detect_web_app, launch_dirs_unchanged, pid_alive_async, read_launch_surface,
};
use aiden_design_canvas::app_server_b::server_main::{
    DesignAppConnectInput, DesignAppLimits, DesignAppLogsOptions, DesignAppReportEvent, DesignAppServers,
    DesignAppServersDeps, DesignAppStartInput, DesignAppViews,
};
use aiden_design_canvas::app_server_b::toolchain::{AppToolchain, default_app_toolchain_deps, resolve_app_toolchain};
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppProblem, DesignAppStatus, FrameworkId, PackageManagerName,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().parent().unwrap().to_path_buf()
}

fn fixtures_dir() -> PathBuf {
    repo_root().join("tests/fixtures/design-app-server")
}

fn repo_node_modules() -> PathBuf {
    repo_root().join("node_modules")
}

/// Captures the current process environment via `/usr/bin/env -0` (avoids clippy disallowed `std::env::vars`).
async fn current_env_map() -> HashMap<String, String> {
    let output =
        Command::new("/usr/bin/env").arg("-0").stdin(Stdio::null()).stderr(Stdio::null()).output().await.unwrap();
    let raw = String::from_utf8_lossy(&output.stdout);
    let mut map = HashMap::new();
    for entry in raw.split('\0') {
        if let Some((k, v)) = entry.split_once('=') {
            map.insert(k.to_owned(), v.to_owned());
        }
    }
    map
}

async fn find_node_bin() -> String {
    let out = Command::new("/bin/sh")
        .args(["-lc", "command -v node"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

async fn eventually<F, Fut>(mut check: F, what: &str, timeout_ms: u64)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    while tokio::time::Instant::now() < deadline {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("Timed out waiting for {what}");
}

async fn http_get_status(origin: &str) -> u16 {
    let addr = origin.trim_start_matches("http://");
    let Ok(mut stream) = TcpStream::connect(addr).await else {
        return 0;
    };
    let req = format!("GET / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    if stream.write_all(req.as_bytes()).await.is_err() {
        return 0;
    }
    let mut buf = Vec::new();
    if stream.read_to_end(&mut buf).await.is_err() {
        return 0;
    }
    let text = String::from_utf8_lossy(&buf);
    let first_line = text.lines().next().unwrap_or("");
    first_line.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0)
}

async fn kill_pid(pid: u32) {
    if pid <= 1 {
        return;
    }
    let _ = Command::new("/bin/kill")
        .args(["-KILL", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .ok();
}

fn extract_labeled_pid(text: &str, label: &str) -> Option<u32> {
    let idx = text.find(label)?;
    let rest = &text[idx + label.len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u32>().ok()
}

struct AlwaysVisibleViews;
impl DesignAppViews for AlwaysVisibleViews {
    fn visible(&self, _workspace_id: &str) -> usize {
        1
    }
    fn on_presence(&self, _listener: Box<dyn Fn(String, usize) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
}

struct AutoAllowOwner {
    consent: Arc<DesignAppConsent>,
    cards: Arc<Mutex<Vec<Value>>>,
}

impl DesignAppConsentOwner for AutoAllowOwner {
    fn kind(&self) -> Option<&str> {
        None
    }
    fn id(&self) -> u64 {
        7
    }
    fn document_id(&self) -> &str {
        "doc-7"
    }
    fn is_destroyed(&self) -> bool {
        false
    }
    fn send(&self, channel: &str, payload: Value) -> Result<(), String> {
        if channel != "designApp:consent" {
            return Ok(());
        }
        self.cards.lock().unwrap().push(payload.clone());
        if let Some(req_id) = payload["requestId"].as_str().map(ToOwned::to_owned) {
            let consent = Arc::clone(&self.consent);
            let owner = AutoAllowOwner { consent: Arc::clone(&self.consent), cards: Arc::clone(&self.cards) };
            tokio::spawn(async move {
                ConsentService::answer(consent.as_ref(), &req_id, DesignAppConsentAnswer::Allow, &owner);
            });
        }
        Ok(())
    }
    fn on_invalidated(&self, _listener: Box<dyn Fn() + Send + Sync>) -> UnsubscribeFn {
        Box::new(|| {})
    }
}

#[derive(Clone, Copy)]
enum NodeModulesSetup {
    None,
    Empty,
    RepoSymlink,
}

struct Setup {
    scripts: BTreeMap<String, String>,
    lockfile: bool,
    node_modules: NodeModulesSetup,
    real_toolchain: bool,
    limits: DesignAppLimits,
    rotate_bytes: Option<usize>,
    files: BTreeMap<String, String>,
}

impl Setup {
    fn dev(script: impl Into<String>) -> Self {
        Self {
            scripts: BTreeMap::from([("dev".to_owned(), script.into())]),
            lockfile: false,
            node_modules: NodeModulesSetup::Empty,
            real_toolchain: false,
            limits: DesignAppLimits { ready_idle_ms: 5_000, grace_ms: 1_000, ..DesignAppLimits::default() },
            rotate_bytes: None,
            files: BTreeMap::new(),
        }
    }
}

struct Harness {
    _tmp: TempDir,
    app_data: PathBuf,
    root: PathBuf,
    jobs: Arc<RealBackgroundJobs>,
    servers: DesignAppServers,
    records: Arc<FileDesignAppRecords>,
    cards: Arc<Mutex<Vec<Value>>>,
    reports: Arc<Mutex<Vec<DesignAppReportEvent>>>,
    snapshots: Arc<Mutex<Vec<DesignAppsSnapshot>>>,
    owner: Arc<dyn DesignAppConsentOwner>,
}

impl Harness {
    async fn new(setup: Setup) -> Self {
        let tmp = TempDir::new().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let root = base.join("workspace");
        let tools = base.join("tools");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&tools).unwrap();

        let fixtures = fixtures_dir();
        std::fs::copy(fixtures.join("server.mjs"), root.join("server.mjs")).unwrap();
        let pkg = json!({
            "name": "fixture",
            "private": true,
            "devDependencies": { "vite": "*" },
            "scripts": setup.scripts,
        });
        std::fs::write(root.join("package.json"), serde_json::to_string_pretty(&pkg).unwrap()).unwrap();
        if setup.lockfile {
            std::fs::write(
                root.join("package-lock.json"),
                serde_json::to_string(&json!({ "lockfileVersion": 3, "packages": {} })).unwrap(),
            )
            .unwrap();
        }
        match setup.node_modules {
            NodeModulesSetup::None => {}
            NodeModulesSetup::Empty => {
                std::fs::create_dir_all(root.join("node_modules")).unwrap();
            }
            NodeModulesSetup::RepoSymlink => {
                std::os::unix::fs::symlink(repo_node_modules(), root.join("node_modules")).unwrap();
            }
        }
        for (name, text) in &setup.files {
            std::fs::write(root.join(name), text).unwrap();
        }

        let node_bin = find_node_bin().await;
        let fake_pm = fixtures.join("fake-pm.mjs");
        let shim = tools.join("npm");
        let shim_text = format!(
            "#!/bin/sh\nexec {} {} \"$@\"\n",
            serde_json::to_string(&node_bin).unwrap(),
            serde_json::to_string(&fake_pm.to_string_lossy()).unwrap(),
        );
        std::fs::write(&shim, shim_text).unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env_map = current_env_map().await;
        let btree_env: BTreeMap<String, String> = env_map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();

        let app_data = base.join("app-data");
        std::fs::create_dir_all(&app_data).unwrap();
        let timers = Arc::new(TokioTimerDriver::new());
        let mut job_opts = RealBackgroundJobsOptions::in_app_data(&app_data);
        job_opts.stop_grace_ms = 1_000;
        job_opts.design_log_rotate_bytes = setup.rotate_bytes.unwrap_or(25 * 1024 * 1024);
        let jobs = Arc::new(RealBackgroundJobs::new(job_opts));
        let records_path = base.join("design-apps.json");
        let records = Arc::new(FileDesignAppRecords::new(move || records_path.clone()));
        let consent = Arc::new(DesignAppConsent::new(DESIGN_APP_CONSENT_TIMEOUT_MS));
        let cards = Arc::new(Mutex::new(Vec::new()));
        let owner: Arc<dyn DesignAppConsentOwner> =
            Arc::new(AutoAllowOwner { consent: Arc::clone(&consent), cards: Arc::clone(&cards) });
        let reports = Arc::new(Mutex::new(Vec::new()));
        let snapshots = Arc::new(Mutex::new(Vec::new()));

        let jobs_for_sub = Arc::clone(&jobs);
        let jobs_for_attach = Arc::clone(&jobs);
        let root_str = root.to_string_lossy().into_owned();
        let real_tc = setup.real_toolchain;
        let shim_str = shim.to_string_lossy().into_owned();
        let reports_ref = Arc::clone(&reports);
        let attach = Arc::new(RealDesignAppAttach::default_for_process(
            HashSet::new(),
            Some(Box::new(move |rows| jobs_for_attach.owned_pids(rows))),
            Vec::new(),
        ));

        let servers = DesignAppServers::new(DesignAppServersDeps {
            jobs: Arc::clone(&jobs) as Arc<dyn DesignAppJobs>,
            on_job_change: Arc::new(move |listener| jobs_for_sub.on_design_change(listener)),
            detect: Arc::new(|ws_root| {
                Box::pin(async move {
                    let p = PathBuf::from(ws_root);
                    let parent = p.parent().map(Path::to_path_buf);
                    detect_web_app(&p, &DetectWebAppOptions { stop_at: parent.clone(), home_dir: parent })
                })
            }),
            read_config: Arc::new(|ws_root| Box::pin(async move { Ok(read_canvas_config(Path::new(&ws_root))) })),
            save_config_app: Arc::new(|ws_root, app_root, script, _| {
                Box::pin(async move {
                    save_canvas_config_app(
                        Path::new(&ws_root),
                        &SaveCanvasConfigChoice { root: app_root, script },
                        None,
                    )
                    .await
                })
            }),
            toolchain: Arc::new(move |app| {
                let env_c = env_map.clone();
                let node_c = node_bin.clone();
                let shim_c = shim_str.clone();
                Box::pin(async move {
                    if real_tc {
                        resolve_app_toolchain(&app.package_manager, &default_app_toolchain_deps(env_c))
                    } else {
                        AppToolchain::Ok { node: node_c, manager_name: PackageManagerName::Npm, manager_path: shim_c }
                    }
                })
            }),
            fingerprint: Arc::new(|ws_root, app| {
                Box::pin(async move { read_launch_surface(Path::new(&ws_root), &app) })
            }),
            dirs_unchanged: Arc::new(|dirs| Box::pin(async move { launch_dirs_unchanged(&dirs) })),
            records: Arc::clone(&records)
                as Arc<dyn aiden_design_canvas::app_server_b::launch_support::DesignAppRecords>,
            choose_port: Arc::new(|sticky, fallback| {
                Box::pin(async move {
                    choose_app_port(ChooseAppPortInput { sticky, fallback, probe: None, os_port: None }).await
                })
            }),
            os_port: Arc::new(|| Box::pin(async { default_os_port().await })),
            consent: Arc::clone(&consent) as Arc<dyn ConsentService>,
            views: Arc::new(AlwaysVisibleViews),
            workspace: Arc::new(move |id| {
                let path = root_str.clone();
                Box::pin(async move {
                    if id == "ws" {
                        Some(DesignWorkspace { id, path: Some(path), permission: WorkspacePermission::Full })
                    } else {
                        None
                    }
                })
            }),
            gate: Arc::new(super::mutation_gate::WorkspaceMutationGate::new()),
            recovery_ready: Arc::new(|| Box::pin(async { true })),
            launch_env: Arc::new(move || (btree_env.clone(), Vec::new())),
            report: Arc::new(move |ev| reports_ref.lock().unwrap().push(ev)),
            enabled: None,
            platform: None,
            timers,
            limits: setup.limits,
            attach: Some(attach as Arc<dyn DesignAppAttachDeps>),
            clear_toolchain_cache: None,
            discover_routes: None,
            mock_inputs: None,
            scaffold: None,
            log: None,
        });

        let snaps_ref = Arc::clone(&snapshots);
        let _unsub = servers.on_status(move |snap| snaps_ref.lock().unwrap().push(snap));
        std::mem::forget(_unsub);

        Self { _tmp: tmp, app_data, root, jobs, servers, records, cards, reports, snapshots, owner }
    }

    fn latest(&self) -> Option<DesignAppStatus> {
        let snaps = self.snapshots.lock().unwrap();
        for snap in snaps.iter().rev() {
            if let Some(app) = snap.apps.iter().find(|a| a.app_root == ".") {
                return Some(app.clone());
            }
        }
        None
    }

    async fn start(&self, install: Option<bool>) -> DesignAppStatus {
        self.servers
            .start(DesignAppStartInput {
                workspace_id: "ws".to_owned(),
                app_root: Some(".".to_owned()),
                by: ActionActor::Person,
                chat_id: "chat-1".to_owned(),
                owner: Some(Arc::clone(&self.owner)),
                permission: WorkspacePermission::Full,
                install,
                signal: None,
            })
            .await
    }

    async fn log_text(&self) -> String {
        self.servers
            .logs("ws", ".", DesignAppLogsOptions { after: Some(0), run: None, max_bytes: 64 * 1024 })
            .await
            .text
    }

    async fn cleanup(&self) {
        self.servers.forget_workspace("ws").await;
        self.jobs.shutdown().await;
    }
}

fn serve(flags: &str) -> String {
    if flags.is_empty() { "node server.mjs".to_owned() } else { format!("node server.mjs {flags}") }
}

/// ts: a custom dev script starts on loopback and runs at http://127.0.0.1:<port>
#[tokio::test]
async fn custom_dev_script_starts_on_loopback() {
    let h = Harness::new(Setup::dev(serve(""))).await;
    let status = h.start(None).await;
    assert_eq!(status.phase, DesignAppPhase::Running, "{status:?}");
    let port = status.port.unwrap();
    let origin = status.origin.as_deref().unwrap();
    assert_eq!(origin, format!("http://127.0.0.1:{port}"));
    assert_eq!(http_get_status(origin).await, 200);
    assert_eq!(h.cards.lock().unwrap().len(), 1);
    assert_eq!(
        *h.reports.lock().unwrap(),
        vec![DesignAppReportEvent {
            framework: FrameworkId::Vite,
            manager: Some(PackageManagerName::Npm),
            outcome: "running".to_owned(),
        }]
    );
    assert_eq!(h.servers.app_for_origin(origin), Some(("ws".to_owned(), ".".to_owned())));
    h.cleanup().await;
}

/// ts: the real Vite starts through a node_modules symlink with --host, --port and --strictPort, and binds loopback only
#[tokio::test]
async fn real_vite_starts_through_symlink_and_binds_loopback_only() {
    let mut setup = Setup::dev("vite");
    setup.node_modules = NodeModulesSetup::RepoSymlink;
    setup.real_toolchain = true;
    setup.limits.ready_idle_ms = 30_000;
    setup.files.insert("index.html".to_owned(), "<!doctype html><title>fixture</title><h1>Hello</h1>\n".to_owned());
    let h = Harness::new(setup).await;
    let parent = h.root.parent().map(Path::to_path_buf);
    let detected = detect_web_app(&h.root, &DetectWebAppOptions { stop_at: parent.clone(), home_dir: parent });
    assert!(detected.apps[0].installed);
    let status = h.start(None).await;
    assert_eq!(status.phase, DesignAppPhase::Running, "{status:?}\n{}", h.log_text().await);
    assert_eq!(http_get_status(status.origin.as_deref().unwrap()).await, 200);
    let job = h.jobs.list_design("ws")[0].clone();
    assert_eq!(job.command, "npm run dev");
    let sock_map = h.jobs.design_sockets(vec![job.id.clone()], BTreeMap::new()).await;
    let JobSockets::Ok { sockets, .. } = sock_map.get(&job.id).unwrap() else {
        panic!("expected JobSockets::Ok, got {:?}", sock_map.get(&job.id));
    };
    let listening: Vec<_> = sockets.iter().filter(|s| Some(s.port) == status.port).collect();
    assert!(!listening.is_empty());
    let addrs: HashSet<&str> = sockets.iter().map(|s| s.address.as_str()).collect();
    assert_eq!(addrs, HashSet::from(["127.0.0.1"]));
    h.cleanup().await;
}

/// ts: a wildcard listener is stopped as exposed
#[tokio::test]
async fn wildcard_listener_is_stopped_as_exposed() {
    let h = Harness::new(Setup::dev(serve("--fake-wildcard"))).await;
    let status = h.start(None).await;
    assert_eq!(status.problem, Some(DesignAppProblem::Exposed));
    assert_eq!(h.jobs.list_design("ws")[0].state, DesignJobState::Stopped);
    h.cleanup().await;
}

/// ts: a late wildcard listener is stopped as exposed while running
#[tokio::test]
async fn late_wildcard_listener_is_stopped_as_exposed() {
    let h = Harness::new(Setup::dev(serve("--fake-late-wildcard=1500"))).await;
    assert_eq!(h.start(None).await.phase, DesignAppPhase::Running);
    eventually(
        || async { h.latest().is_some_and(|s| s.phase == DesignAppPhase::Stopped) },
        "the exposure stop",
        10_000,
    )
    .await;
    assert_eq!(h.latest().and_then(|s| s.problem), Some(DesignAppProblem::Exposed));
    h.cleanup().await;
}

/// ts: a setsid child's wildcard listener is caught, and the stop ends it
#[tokio::test]
async fn setsid_child_wildcard_listener_is_caught_and_stopped() {
    let h = Harness::new(Setup::dev(serve("--fake-setsid-child"))).await;
    let status = h.start(None).await;
    let pid = extract_labeled_pid(&h.log_text().await, "setsid pid ").unwrap_or(0);
    eventually(
        || async { h.latest().is_some_and(|s| s.phase == DesignAppPhase::Stopped) },
        "the exposure stop",
        10_000,
    )
    .await;
    let prob = h.latest().and_then(|s| s.problem).or(status.problem);
    assert_eq!(prob, Some(DesignAppProblem::Exposed));
    assert!(pid > 0);
    eventually(|| async { !pid_alive_async(pid).await }, "setsid listener end", 5_000).await;
    kill_pid(pid).await;
    h.cleanup().await;
}

/// ts: a crash ends the setsid child the server started, found by the job's marker
#[tokio::test]
async fn crash_ends_setsid_child_found_by_marker() {
    let h = Harness::new(Setup::dev(serve("--fake-setsid-loopback-child --fake-crash-after=1500"))).await;
    assert_eq!(h.start(None).await.phase, DesignAppPhase::Running);
    let pid = extract_labeled_pid(&h.log_text().await, "setsid pid ").unwrap_or(0);
    assert!(pid > 0 && pid_alive_async(pid).await);
    eventually(|| async { h.latest().is_some_and(|s| s.phase == DesignAppPhase::Crashed) }, "the crash", 10_000).await;
    eventually(|| async { !pid_alive_async(pid).await }, "setsid child end with crash", 5_000).await;
    kill_pid(pid).await;
    h.cleanup().await;
}

/// ts: a server that never listens is stopped as not-ready, and its process is gone
#[tokio::test]
async fn never_listening_server_stopped_as_not_ready() {
    let h = Harness::new(Setup::dev(serve("--fake-never-listen"))).await;
    let status = h.start(None).await;
    assert!(matches!(status.problem, Some(DesignAppProblem::NotReady { .. })));
    let job = h.jobs.list_design("ws")[0].clone();
    assert_eq!(job.state, DesignJobState::Stopped);
    if let Some(pid) = job.pid {
        eventually(|| async { !pid_alive_async(pid).await }, "process end", 5_000).await;
    }
    assert_eq!(
        *h.reports.lock().unwrap(),
        vec![DesignAppReportEvent {
            framework: FrameworkId::Vite,
            manager: Some(PackageManagerName::Npm),
            outcome: "failed".to_owned(),
        }]
    );
    h.cleanup().await;
}

/// ts: a chatty server that never listens survives past the inactivity timer, until the hard cap
#[tokio::test]
async fn chatty_server_survives_idle_timer_until_hard_cap() {
    let mut setup = Setup::dev(serve("--fake-chatty-never-listen"));
    setup.limits.ready_idle_ms = 2_500;
    setup.limits.ready_cap_ms = 8_000;
    let h = Harness::new(setup).await;
    let began = tokio::time::Instant::now();
    let status = h.start(None).await;
    let took = began.elapsed();
    match &status.problem {
        Some(DesignAppProblem::NotReady { tail }) => assert!(tail.contains("compiling")),
        _ => panic!("expected NotReady, got after {} ms {status:?}", took.as_millis()),
    }
    assert!(took >= Duration::from_millis(7_500), "stopped after {} ms, before hard cap", took.as_millis());
    h.cleanup().await;
}

/// ts: a crash after start is reported as crashed with its tail
#[tokio::test]
async fn crash_after_start_reported_with_tail() {
    let h = Harness::new(Setup::dev(serve("--fake-crash-after=1500"))).await;
    assert_eq!(h.start(None).await.phase, DesignAppPhase::Running);
    eventually(|| async { h.latest().is_some_and(|s| s.phase == DesignAppPhase::Crashed) }, "the crash", 10_000).await;
    let latest = h.latest().unwrap();
    assert_eq!(latest.exit_code, Some(Some(1)));
    assert!(latest.tail.unwrap_or_default().contains("the fake server broke"));
    h.cleanup().await;
}

/// ts: a server listening on another port than it prints is ready on the port it really holds
#[tokio::test]
async fn server_listening_on_other_port_uses_real_port() {
    let h = Harness::new(Setup::dev(serve("--fake-other-port"))).await;
    let status = h.start(None).await;
    assert_eq!(status.phase, DesignAppPhase::Running);
    let printed = extract_labeled_pid(&h.log_text().await, "127.0.0.1:").unwrap_or(0) as u16;
    assert_ne!(status.port.unwrap(), printed);
    assert_eq!(http_get_status(status.origin.as_deref().unwrap()).await, 200);
    h.cleanup().await;
}

/// ts: a flood of 8 MB keeps the server running, with the log rotated
#[tokio::test]
async fn flood_of_8mb_keeps_server_running_with_log_rotated() {
    let mut setup = Setup::dev(serve(&format!("--fake-flood={}", 8 * 1024 * 1024)));
    setup.rotate_bytes = Some(1024 * 1024);
    let h = Harness::new(setup).await;
    let status = h.start(None).await;
    assert_eq!(status.phase, DesignAppPhase::Running);
    let job_id = h.jobs.list_design("ws")[0].id.clone();
    eventually(
        || async { h.jobs.get_design(&job_id).is_some_and(|v| v.output_bytes >= 8 * 1024 * 1024) },
        "the flood",
        20_000,
    )
    .await;
    let view = h.jobs.get_design(&job_id).unwrap();
    assert_eq!(view.state, DesignJobState::Running);
    assert!(view.oldest_kept_byte > 0);
    assert_eq!(http_get_status(status.origin.as_deref().unwrap()).await, 200);
    assert_eq!(h.latest().map(|s| s.phase), Some(DesignAppPhase::Running));
    h.cleanup().await;
}

/// ts: stop ends the server and its SIGTERM-ignoring child
#[tokio::test]
async fn stop_ends_server_and_sigterm_ignoring_child() {
    let h = Harness::new(Setup::dev(serve("--fake-child"))).await;
    assert_eq!(h.start(None).await.phase, DesignAppPhase::Running);
    let child = extract_labeled_pid(&h.log_text().await, "child pid ").unwrap_or(0);
    assert!(child > 0 && pid_alive_async(child).await);
    let stopped = h.servers.stop("ws", ".").await;
    assert_eq!(stopped.phase, DesignAppPhase::Stopped);
    assert_eq!(stopped.problem, None);
    eventually(|| async { !pid_alive_async(child).await }, "child end", 5_000).await;
    kill_pid(child).await;
    h.cleanup().await;
}

/// ts: a first install runs fake-pm ci, writes the stamp, and the next start skips it
#[tokio::test]
async fn first_install_runs_ci_writes_stamp_and_next_start_skips() {
    let mut setup = Setup::dev(serve(""));
    setup.lockfile = true;
    setup.node_modules = NodeModulesSetup::None;
    let h = Harness::new(setup).await;
    let status = h.start(None).await;
    assert_eq!(status.phase, DesignAppPhase::Running, "{status:?}");
    assert_eq!(std::fs::read_to_string(h.root.join("node_modules/.fake-installed")).unwrap(), "ci\n");
    use aiden_design_canvas::app_server_b::launch_support::InstallRecordState;
    assert_eq!(h.records.install_of("ws", ".").await.map(|r| r.state), Some(InstallRecordState::Done));
    let jobs_before = h.jobs.list_design("ws").len();
    assert_eq!(jobs_before, 2);
    h.servers.stop("ws", ".").await;
    assert_eq!(h.start(None).await.phase, DesignAppPhase::Running);
    assert_eq!(h.jobs.list_design("ws").len(), jobs_before + 1);
    h.cleanup().await;
}

/// ts: with no lockfile, one card covers the install that writes one: one install, and the next start asks nothing
#[tokio::test]
async fn no_lockfile_one_card_covers_install_that_writes_lockfile() {
    let mut setup = Setup::dev(serve(""));
    setup.lockfile = false;
    setup.node_modules = NodeModulesSetup::None;
    let h = Harness::new(setup).await;
    let status = h.start(None).await;
    assert_eq!(status.phase, DesignAppPhase::Running, "{status:?}");
    assert_eq!(std::fs::read_to_string(h.root.join("node_modules/.fake-installed")).unwrap(), "install\n");
    assert!(std::fs::read_to_string(h.root.join("package-lock.json")).unwrap().contains("lockfileVersion"));
    let install_count = || {
        h.jobs
            .list_design("ws")
            .into_iter()
            .filter(|j| j.command.ends_with(" install") || j.command.ends_with(" ci"))
            .count()
    };
    assert_eq!(h.cards.lock().unwrap().len(), 1);
    assert_eq!(install_count(), 1);
    h.servers.stop("ws", ".").await;
    assert_eq!(h.start(None).await.phase, DesignAppPhase::Running);
    assert_eq!(h.cards.lock().unwrap().len(), 1);
    assert_eq!(install_count(), 1);
    h.cleanup().await;
}

/// ts: CRA's address-in-use message is retried once on another port
#[tokio::test]
async fn cra_address_in_use_retried_once_on_another_port() {
    let h = Harness::new(Setup::dev(serve("--fake-in-use-once=.in-use-once"))).await;
    let status = h.start(None).await;
    assert_eq!(status.phase, DesignAppPhase::Running, "{status:?}");
    assert_eq!(h.jobs.list_design("ws").len(), 2);
    assert_eq!(h.cards.lock().unwrap().len(), 1);
    h.cleanup().await;
}

/// Regression test for B1/B4: real `RealDesignAppAttach` + `RealBackgroundJobs::design_sockets`
/// share identical `lstart + comm` process identities so an attached server stays connected across ticks.
#[tokio::test]
async fn real_attach_keeps_consistent_lstart_comm_ident_across_ticks() {
    let h = Harness::new(Setup::dev(serve(""))).await;
    let node_bin = find_node_bin().await;
    let port = default_os_port().await.unwrap();
    // Spawn detached outside the test process's subtree (simulating a user's external terminal)
    // so `aiden_processes` does not exclude it as an internal Aiden subprocess.
    let spawn_script = r#"
const { spawn } = require('node:child_process');
const child = spawn(process.execPath, [process.argv[1]], {
  cwd: process.cwd(),
  env: { ...process.env, PORT: process.argv[2] },
  detached: true,
  stdio: 'ignore',
});
console.log(child.pid);
child.unref();
"#;
    let out = Command::new(&node_bin)
        .args(["-e", spawn_script, &h.root.join("server.mjs").to_string_lossy(), &port.to_string()])
        .current_dir(&h.root)
        .output()
        .await
        .unwrap();
    assert!(out.status.success(), "detached spawn failed: {}", String::from_utf8_lossy(&out.stderr));
    let pid: u32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
    eventually(|| async { http_get_status(&format!("http://127.0.0.1:{port}")).await == 200 }, "server ready", 5_000)
        .await;

    let connected = h
        .servers
        .connect(DesignAppConnectInput {
            workspace_id: "ws".to_owned(),
            chat_id: "chat-1".to_owned(),
            owner: Some(Arc::clone(&h.owner)),
            permission: WorkspacePermission::Full,
            port,
            pid,
        })
        .await;
    assert_eq!(connected.phase, DesignAppPhase::Running, "{connected:?}");
    assert_eq!(connected.port, Some(port));

    // Wait across multiple 2-second poll ticks: ident must match so it never detaches as lost.
    tokio::time::sleep(Duration::from_millis(4_600)).await;
    let after = h.latest().unwrap();
    assert_eq!(after.phase, DesignAppPhase::Running, "attached server must stay running: {after:?}");
    assert_eq!(after.problem, None);

    kill_pid(pid).await;
    h.cleanup().await;
}

/// Regression test for B14 & B15: private 0700/0600 log files under app_data_dir,
/// durable `running.json`, `DesignJobState::Failed`, empty-command refusal, and closed-after-shutdown.
#[tokio::test]
async fn real_jobs_private_logs_and_lifecycle_guarantees() {
    let h = Harness::new(Setup::dev(serve(""))).await;
    let status = h.start(None).await;
    assert_eq!(status.phase, DesignAppPhase::Running, "{status:?}");

    let log_dir = h.app_data.join("logs");
    let dir_mode = std::fs::symlink_metadata(&log_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "log dir must be 0700, got {dir_mode:o}");
    let job = h.jobs.list_design("ws")[0].clone();
    let log_file = log_dir.join(format!("{}.log", job.id));
    let file_mode = std::fs::symlink_metadata(&log_file).unwrap().permissions().mode() & 0o777;
    assert_eq!(file_mode, 0o600, "log file must be 0600, got {file_mode:o}");
    let state_dir = h.app_data.join("background-jobs");
    let state_dir_mode = std::fs::symlink_metadata(&state_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(state_dir_mode, 0o700, "state dir must be 0700, got {state_dir_mode:o}");
    assert!(state_dir.join("running.json").exists(), "running.json must be written while job runs");

    // Empty command is refused.
    let empty_err = h.jobs.start_design(StartDesignJobInput {
        workspace_id: "ws".to_owned(),
        app_root: ".".to_owned(),
        cwd: h.root.to_string_lossy().into_owned(),
        file: "   ".to_owned(),
        args: Vec::new(),
        display: String::new(),
        description: "empty".to_owned(),
        env: BTreeMap::new(),
    });
    assert!(matches!(empty_err, Err(StartDesignJobError::Failed(_))));

    // Unknown job id returns JobSockets::Err (fail-closed, B3).
    let unknown = h.jobs.design_sockets(vec!["job_unknown".to_owned()], BTreeMap::new()).await;
    assert!(matches!(unknown.get("job_unknown"), Some(JobSockets::Err { .. })));

    // Non-zero exit produces DesignJobState::Failed (B15).
    let failing = h
        .jobs
        .start_design(StartDesignJobInput {
            workspace_id: "ws".to_owned(),
            app_root: ".".to_owned(),
            cwd: h.root.to_string_lossy().into_owned(),
            file: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "exit 7".to_owned()],
            display: "sh -c exit 7".to_owned(),
            description: "fail".to_owned(),
            env: BTreeMap::new(),
        })
        .unwrap();
    eventually(
        || {
            let jobs = Arc::clone(&h.jobs);
            let id = failing.id.clone();
            async move { jobs.get_design(&id).is_some_and(|v| v.state != DesignJobState::Running) }
        },
        "failing job exit",
        5_000,
    )
    .await;
    let failed_view = h.jobs.get_design(&failing.id).unwrap();
    assert_eq!(failed_view.state, DesignJobState::Failed);
    assert_eq!(failed_view.exit_code, Some(7));

    h.cleanup().await;
    // After shutdown, new starts are refused.
    let after_shutdown = h.jobs.start_design(StartDesignJobInput {
        workspace_id: "ws".to_owned(),
        app_root: ".".to_owned(),
        cwd: h.root.to_string_lossy().into_owned(),
        file: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), "true".to_owned()],
        display: "true".to_owned(),
        description: "after shutdown".to_owned(),
        env: BTreeMap::new(),
    });
    assert!(matches!(after_shutdown, Err(StartDesignJobError::Failed(_))));
}
