//! Shared deterministic test harness for `app_server_main.rs` (mirrors `app-server-main.test.ts` fakes).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::app_server_b::canvas_config::{CanvasConfig, CanvasConfigApp, SaveCanvasConfigOutcome};
use aiden_design_canvas::app_server_b::launch_support::{
    ActionActor, AttachCheck, AttachProblem, AttachRecheck, BoxFuture, CancelToken, ConsentService,
    DESIGN_APP_CONSENT_TIMEOUT_MS, DesignAppAttachDeps, DesignAppConsent, DesignAppConsentAnswer,
    DesignAppConsentOwner, DesignAppRecords, DesignAppsSnapshot, DesignWorkspace, FileDesignAppRecords, JobSockets,
    LaunchDirIds, LaunchDirs, LaunchScriptEntry, LaunchSurface, LaunchSurfaceOutcome, LaunchSurfaceProblem,
    LaunchSurfaceRead, OwnedRebindInput, OwnedRecheckInput, PidSocket, ProcessRow, RebindResult,
    ScanRunningServersResult, SocketAddress, TimerDriver, UnsubscribeFn, WorkspacePermission,
};
use aiden_design_canvas::app_server_b::mock_app::{
    CanvasConfigSaveStatus, MockDesignMd, MockDesignMdStarterReason, MockWriteResult,
};
use aiden_design_canvas::app_server_b::mock_app_core::{DesignMockKind, MockConfigFile, MockFolderState};
use aiden_design_canvas::app_server_b::real_runtime::{
    DesignAppJobs, DesignJobState, DesignJobView, DesignLogRead, StartDesignJobError, StartDesignJobInput,
};
use aiden_design_canvas::app_server_b::routes_core::DiscoveredRoutes;
use aiden_design_canvas::app_server_b::server_core::{
    AppKind, AppReason, DesktopShell, DetectedApp, PackageManagerInfo, PackageManagerSource, WebAppDetection,
    WorkspacePatterns,
};
use aiden_design_canvas::app_server_b::server_main::{
    DesignAppChooseInput, DesignAppConnectInput, DesignAppLimits, DesignAppReportEvent, DesignAppScaffoldDeps,
    DesignAppScaffoldInput, DesignAppScaffoldPage, DesignAppScaffoldReportEvent, DesignAppServers,
    DesignAppServersDeps, DesignAppStartInput, DesignAppViews, MockOfferInputs, PlaceHomeInput, PlaceHomeOutcome,
    ScaffoldConfigInput,
};
use aiden_design_canvas::app_server_b::toolchain::AppToolchain;
use aiden_design_core::design_app::{DesignAppPhase, DesignAppStatus, FrameworkId, PackageManagerName};
use indexmap::IndexMap;
use serde_json::Value;
use tempfile::TempDir;

use super::mutation_gate::WorkspaceMutationGate;

pub const NODE_PATH: &str = "/opt/tools/bin/node";
pub const MANAGER_PATH: &str = "/opt/tools/bin/npm";

pub async fn settle() {
    for _ in 0..25 {
        tokio::task::yield_now().await;
    }
}

// ── Test-only ManualTimerDriver (moved out of src/ per B22) ─────────────────

struct ScheduledTimer {
    id: u64,
    at: u64,
    cb: Box<dyn FnOnce() + Send>,
}

/// Deterministic manual clock and timer queue for tests.
pub struct ManualTimerDriver {
    now: AtomicU64,
    next_id: AtomicU64,
    timers: Mutex<Vec<ScheduledTimer>>,
}

impl ManualTimerDriver {
    pub fn new(start_ms: u64) -> Self {
        Self { now: AtomicU64::new(start_ms), next_id: AtomicU64::new(1), timers: Mutex::new(Vec::new()) }
    }

    pub async fn advance(&self, delta_ms: u64) {
        let start = self.now.load(Ordering::SeqCst);
        let target = start.saturating_add(delta_ms);
        loop {
            let next_timer = {
                let mut list = self.timers.lock().unwrap();
                let mut best_idx: Option<usize> = None;
                let mut best_at = u64::MAX;
                let mut best_id = u64::MAX;
                for (i, t) in list.iter().enumerate() {
                    if t.at <= target && (t.at < best_at || (t.at == best_at && t.id < best_id)) {
                        best_at = t.at;
                        best_id = t.id;
                        best_idx = Some(i);
                    }
                }
                best_idx.map(|idx| list.remove(idx))
            };
            let Some(timer) = next_timer else {
                break;
            };
            self.now.store(timer.at, Ordering::SeqCst);
            (timer.cb)();
            settle().await;
        }
        self.now.store(target, Ordering::SeqCst);
        settle().await;
    }

    pub fn pending_count(&self) -> usize {
        self.timers.lock().unwrap().len()
    }
}

impl TimerDriver for ManualTimerDriver {
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }

    fn set(&self, delay_ms: u64, cb: Box<dyn FnOnce() + Send>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let at = self.now.load(Ordering::SeqCst).saturating_add(delay_ms);
        self.timers.lock().unwrap().push(ScheduledTimer { id, at, cb });
        id
    }

    fn clear(&self, handle: u64) {
        self.timers.lock().unwrap().retain(|t| t.id != handle);
    }
}

pub fn web_app() -> DetectedApp {
    DetectedApp {
        root: ".".to_owned(),
        name: Some("web".to_owned()),
        kind: AppKind::Web,
        reason: AppReason::Ok,
        desktop_shell: None,
        framework: Some(FrameworkId::Vite),
        script: Some("dev".to_owned()),
        scripts: vec!["build".to_owned(), "dev".to_owned()],
        uses_react: true,
        package_manager: PackageManagerInfo {
            name: Some(PackageManagerName::Npm),
            source: PackageManagerSource::Lockfile,
            lockfile: Some("package-lock.json".to_owned()),
            lockfile_levels_up: 0,
            yarn: None,
            conflict: None,
            field: None,
            unsupported: None,
        },
        install_root: ".".to_owned(),
        installed: true,
        mock: None,
    }
}

pub fn web_app_at(root: &str) -> DetectedApp {
    let mut a = web_app();
    a.root = root.to_owned();
    a.install_root = root.to_owned();
    a
}

pub fn canvas_app(root: &str, script: Option<&str>, url: Option<&str>) -> CanvasConfigApp {
    CanvasConfigApp {
        root: root.to_owned(),
        script: script.map(ToOwned::to_owned),
        design_md: None,
        url: url.map(ToOwned::to_owned),
        url_refused: None,
        routes: None,
        params: None,
    }
}

pub fn pid_sock(pid: u32, address: &str, port: u16) -> PidSocket {
    PidSocket { pid, address: address.to_owned(), port }
}

#[derive(Clone)]
pub struct FakeJob {
    pub input: StartDesignJobInput,
    pub view: DesignJobView,
    pub tail: String,
}

#[derive(Clone)]
pub struct FakeProc {
    pub ppid: u32,
    pub uid: u32,
    pub ident: Option<String>,
    pub sockets: Vec<SocketAddress>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RootFailMode {
    None,
    FailNoRows,
    FailWithRows,
}

type JobChangeCb = Arc<Box<dyn Fn(DesignJobView) + Send + Sync>>;

pub struct FakeJobs {
    pub jobs: Mutex<Vec<FakeJob>>,
    pub sockets: Mutex<HashMap<String, JobSockets>>,
    pub socket_calls: Mutex<Vec<Vec<String>>>,
    pub root_calls: Mutex<Vec<Vec<String>>>,
    pub stop_calls: Mutex<Vec<String>>,
    pub log_reads: Mutex<Vec<(String, usize, usize)>>,
    pub full: AtomicBool,
    pub procs: Mutex<HashMap<u32, FakeProc>>,
    pub root_fails: Mutex<RootFailMode>,
    /// The socket read does not come back.
    pub sockets_hang: AtomicBool,
    pub order: Arc<Mutex<Vec<String>>>,
    listeners: Arc<Mutex<Vec<(u64, JobChangeCb)>>>,
    next_listener: AtomicUsize,
}

impl FakeJobs {
    pub fn new(order: Arc<Mutex<Vec<String>>>) -> Self {
        let mut procs = HashMap::new();
        procs.insert(30, FakeProc { ppid: 1, uid: 501, ident: None, sockets: Vec::new() });
        procs.insert(
            300,
            FakeProc {
                ppid: 30,
                uid: 501,
                ident: None,
                sockets: vec![SocketAddress { address: "127.0.0.1".to_owned(), port: 5173 }],
            },
        );
        Self {
            jobs: Mutex::new(Vec::new()),
            sockets: Mutex::new(HashMap::new()),
            socket_calls: Mutex::new(Vec::new()),
            root_calls: Mutex::new(Vec::new()),
            stop_calls: Mutex::new(Vec::new()),
            log_reads: Mutex::new(Vec::new()),
            full: AtomicBool::new(false),
            procs: Mutex::new(procs),
            root_fails: Mutex::new(RootFailMode::None),
            sockets_hang: AtomicBool::new(false),
            order,
            listeners: Arc::new(Mutex::new(Vec::new())),
            next_listener: AtomicUsize::new(1),
        }
    }

    pub fn on_change(&self, listener: Box<dyn Fn(DesignJobView) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let id = self.next_listener.fetch_add(1, Ordering::Relaxed) as u64;
        self.listeners.lock().unwrap().push((id, Arc::new(listener)));
        let list = Arc::clone(&self.listeners);
        Box::new(move || {
            list.lock().unwrap().retain(|(existing, _)| *existing != id);
        })
    }

    fn emit(&self, view: DesignJobView) {
        let list: Vec<JobChangeCb> = self.listeners.lock().unwrap().iter().map(|(_, cb)| Arc::clone(cb)).collect();
        for cb in list {
            cb(view.clone());
        }
    }

    pub fn last(&self) -> FakeJob {
        self.jobs.lock().unwrap().last().unwrap().clone()
    }

    pub fn output(&self, job_id: &str, text: &str) {
        let mut jobs = self.jobs.lock().unwrap();
        let job = jobs.iter_mut().find(|j| j.view.id == job_id).unwrap();
        job.tail.push_str(text);
        job.view.output_bytes += text.len();
    }

    pub fn exit(&self, job_id: &str, code: Option<i32>, signal: Option<&str>) {
        let view = {
            let mut jobs = self.jobs.lock().unwrap();
            let job = jobs.iter_mut().find(|j| j.view.id == job_id).unwrap();
            job.view.state =
                if code == Some(0) && signal.is_none() { DesignJobState::Exited } else { DesignJobState::Failed };
            job.view.exit_code = code;
            job.view.signal = signal.map(ToOwned::to_owned);
            job.view.clone()
        };
        self.emit(view);
    }

    pub fn stopped_elsewhere(&self, job_id: &str) {
        let view = {
            let mut jobs = self.jobs.lock().unwrap();
            let job = jobs.iter_mut().find(|j| j.view.id == job_id).unwrap();
            job.view.state = DesignJobState::Stopped;
            job.view.clone()
        };
        self.emit(view);
    }

    pub fn running(&self) -> Vec<FakeJob> {
        self.jobs.lock().unwrap().iter().filter(|j| j.view.state == DesignJobState::Running).cloned().collect()
    }
}

impl DesignAppJobs for FakeJobs {
    fn start_design(&self, input: StartDesignJobInput) -> Result<DesignJobView, StartDesignJobError> {
        if self.full.load(Ordering::Relaxed) {
            return Err(StartDesignJobError::JobLimit);
        }
        self.order.lock().unwrap().push(format!("spawn:{}", input.args.join(" ")));
        let mut jobs = self.jobs.lock().unwrap();
        let id = format!("job_{:08}", jobs.len() + 1);
        let view = DesignJobView {
            id,
            workspace_id: input.workspace_id.clone(),
            app_root: input.app_root.clone(),
            command: input.display.clone(),
            description: input.description.clone(),
            state: DesignJobState::Running,
            started_at: 1_000,
            ended_at: None,
            pid: Some(100 + jobs.len() as u32),
            exit_code: None,
            signal: None,
            output_bytes: 0,
            oldest_kept_byte: 0,
        };
        jobs.push(FakeJob { input, view: view.clone(), tail: String::new() });
        Ok(view)
    }

    fn stop_design(&self, job_id: &str) -> BoxFuture<'static, Option<DesignJobView>> {
        self.stop_calls.lock().unwrap().push(job_id.to_owned());
        let (view, changed) = {
            let mut jobs = self.jobs.lock().unwrap();
            let Some(job) = jobs.iter_mut().find(|j| j.view.id == job_id) else {
                return Box::pin(async { None });
            };
            if job.view.state == DesignJobState::Running {
                job.view.state = DesignJobState::Stopped;
                (job.view.clone(), true)
            } else {
                (job.view.clone(), false)
            }
        };
        if changed {
            self.emit(view.clone());
        }
        Box::pin(async move { Some(view) })
    }

    fn get_design(&self, job_id: &str) -> Option<DesignJobView> {
        self.jobs.lock().unwrap().iter().find(|j| j.view.id == job_id).map(|j| j.view.clone())
    }

    fn design_tail(&self, job_id: &str) -> String {
        self.jobs.lock().unwrap().iter().find(|j| j.view.id == job_id).map(|j| j.tail.clone()).unwrap_or_default()
    }

    fn design_sockets(
        &self,
        job_ids: Vec<String>,
        roots: BTreeMap<String, u32>,
    ) -> BoxFuture<'static, BTreeMap<String, JobSockets>> {
        self.socket_calls.lock().unwrap().push(job_ids.clone());
        if self.sockets_hang.load(Ordering::Relaxed) {
            return Box::pin(std::future::pending());
        }
        let mut answers = BTreeMap::new();
        {
            let sock_map = self.sockets.lock().unwrap();
            for id in job_ids {
                answers.insert(
                    id.clone(),
                    sock_map.get(&id).cloned().unwrap_or(JobSockets::Ok { sockets: Vec::new(), rows: None }),
                );
            }
        }
        if !roots.is_empty() {
            self.root_calls.lock().unwrap().push(roots.keys().cloned().collect());
            let procs = self.procs.lock().unwrap();
            let fail_mode = *self.root_fails.lock().unwrap();
            for (key, pid) in roots {
                let mut tree = Vec::new();
                let mut queue = if procs.contains_key(&pid) { vec![pid] } else { Vec::new() };
                while let Some(next) = queue.first().copied() {
                    queue.remove(0);
                    tree.push(next);
                    let mut kids: Vec<u32> = procs.iter().filter(|(_, p)| p.ppid == next).map(|(&c, _)| c).collect();
                    kids.sort_unstable();
                    queue.extend(kids);
                }
                let rows: Vec<ProcessRow> = tree
                    .iter()
                    .filter_map(|m| {
                        procs.get(m).map(|p| ProcessRow {
                            pid: *m,
                            ppid: p.ppid,
                            pgid: p.ppid,
                            uid: p.uid,
                            ident: Some(p.ident.clone().unwrap_or_else(|| format!("start-{m}"))),
                        })
                    })
                    .collect();
                match fail_mode {
                    RootFailMode::FailNoRows => {
                        answers
                            .insert(key, JobSockets::Err { reason: "lsof reported a problem".to_owned(), rows: None });
                    }
                    RootFailMode::FailWithRows => {
                        answers.insert(
                            key,
                            JobSockets::Err { reason: "lsof reported a problem".to_owned(), rows: Some(rows) },
                        );
                    }
                    RootFailMode::None => {
                        let mut socks = Vec::new();
                        for m in &tree {
                            if let Some(p) = procs.get(m) {
                                for s in &p.sockets {
                                    socks.push(PidSocket { pid: *m, address: s.address.clone(), port: s.port });
                                }
                            }
                        }
                        answers.insert(key, JobSockets::Ok { sockets: socks, rows: Some(rows) });
                    }
                }
            }
        }
        Box::pin(async move { answers })
    }

    fn read_design_log(&self, job_id: &str, after: usize, max_bytes: usize) -> BoxFuture<'static, DesignLogRead> {
        self.log_reads.lock().unwrap().push((job_id.to_owned(), after, max_bytes));
        let tail = self.design_tail(job_id);
        let bytes = tail.as_bytes();
        let from = after.min(bytes.len());
        let to = from.saturating_add(max_bytes).min(bytes.len());
        let text = String::from_utf8_lossy(&bytes[from..to]).into_owned();
        let next = from + text.len();
        let end = bytes.len();
        Box::pin(async move { DesignLogRead { text, from, next, end, truncated: false } })
    }
}

pub fn planned_port(job: &FakeJob) -> u16 {
    if let Some(idx) = job.input.args.iter().position(|a| a == "--port")
        && let Some(p) = job.input.args.get(idx + 1).and_then(|s| s.parse().ok())
    {
        return p;
    }
    job.input.env.get("PORT").and_then(|s| s.parse().ok()).unwrap_or(5173)
}

pub struct FakeOwner {
    pub id: u64,
    pub remote: bool,
    pub doc_id: String,
    pub destroyed: AtomicBool,
    pub sent: Arc<Mutex<Vec<(String, Value)>>>,
}

impl FakeOwner {
    pub fn desktop(id: u64) -> Arc<Self> {
        Arc::new(Self {
            id,
            remote: false,
            doc_id: format!("doc-{id}"),
            destroyed: AtomicBool::new(false),
            sent: Arc::new(Mutex::new(Vec::new())),
        })
    }

    pub fn remote(id: u64) -> Arc<Self> {
        Arc::new(Self {
            id,
            remote: true,
            doc_id: format!("doc-{id}"),
            destroyed: AtomicBool::new(false),
            sent: Arc::new(Mutex::new(Vec::new())),
        })
    }
}

impl DesignAppConsentOwner for FakeOwner {
    fn kind(&self) -> Option<&str> {
        if self.remote { Some("remote") } else { None }
    }
    fn id(&self) -> u64 {
        self.id
    }
    fn document_id(&self) -> &str {
        &self.doc_id
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::Relaxed)
    }
    fn send(&self, channel: &str, payload: Value) -> Result<(), String> {
        self.sent.lock().unwrap().push((channel.to_owned(), payload));
        Ok(())
    }
    fn on_invalidated(&self, _listener: Box<dyn Fn() + Send + Sync>) -> UnsubscribeFn {
        Box::new(|| {})
    }
}

type PresenceListener = Arc<Box<dyn Fn(String, usize) + Send + Sync>>;

pub struct FakeViews {
    initial: usize,
    counts: Mutex<HashMap<String, usize>>,
    listeners: Arc<Mutex<Vec<(u64, PresenceListener)>>>,
    next_id: AtomicUsize,
}

impl FakeViews {
    pub fn new(initial: usize) -> Self {
        Self {
            initial,
            counts: Mutex::new(HashMap::new()),
            listeners: Arc::new(Mutex::new(Vec::new())),
            next_id: AtomicUsize::new(1),
        }
    }

    pub fn set(&self, workspace_id: &str, count: usize) {
        self.counts.lock().unwrap().insert(workspace_id.to_owned(), count);
        let list: Vec<PresenceListener> = self.listeners.lock().unwrap().iter().map(|(_, l)| Arc::clone(l)).collect();
        for l in list {
            l(workspace_id.to_owned(), count);
        }
    }
}

impl DesignAppViews for FakeViews {
    fn visible(&self, workspace_id: &str) -> usize {
        self.counts.lock().unwrap().get(workspace_id).copied().unwrap_or(self.initial)
    }

    fn on_presence(&self, listener: Box<dyn Fn(String, usize) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) as u64;
        self.listeners.lock().unwrap().push((id, Arc::new(listener)));
        let list = Arc::clone(&self.listeners);
        Box::new(move || {
            list.lock().unwrap().retain(|(existing, _)| *existing != id);
        })
    }
}

#[derive(Clone)]
pub struct HolderState {
    pub pid: u32,
    pub ppid: u32,
    pub ident: String,
    pub port: u16,
    pub origin: String,
    pub held: Vec<String>,
    pub process_name: String,
    pub folder: String,
}

type CheckOverrideFn = Arc<dyn Fn(String, u16, Option<u32>) -> BoxFuture<'static, AttachCheck> + Send + Sync>;

pub struct FakeAttach {
    pub holder: Mutex<HolderState>,
    pub jobs: Arc<FakeJobs>,
    pub check_override: Mutex<Option<CheckOverrideFn>>,
    pub scan_result: Mutex<ScanRunningServersResult>,
    pub rebind_result: Mutex<RebindResult>,
    pub recheck_result: Mutex<AttachRecheck>,
    pub realpaths: Mutex<HashMap<String, String>>,
    pub scans: Mutex<Vec<(Vec<String>, HashSet<String>)>>,
    pub checks: Mutex<Vec<(String, u16, Option<u32>)>>,
    pub rebinds: Mutex<Vec<OwnedRebindInput>>,
    pub rechecks: Mutex<Vec<OwnedRecheckInput>>,
}

impl FakeAttach {
    pub fn new(jobs: Arc<FakeJobs>) -> Self {
        Self {
            holder: Mutex::new(HolderState {
                pid: 300,
                ppid: 30,
                ident: "start-300".to_owned(),
                port: 5173,
                origin: "http://127.0.0.1:5173".to_owned(),
                held: vec!["127.0.0.1".to_owned()],
                process_name: "vite".to_owned(),
                folder: ".".to_owned(),
            }),
            jobs,
            check_override: Mutex::new(None),
            scan_result: Mutex::new(ScanRunningServersResult::Ok { incomplete: false, servers: Vec::new() }),
            rebind_result: Mutex::new(RebindResult::Pending),
            recheck_result: Mutex::new(AttachRecheck::Ok),
            realpaths: Mutex::new(HashMap::new()),
            scans: Mutex::new(Vec::new()),
            checks: Mutex::new(Vec::new()),
            rebinds: Mutex::new(Vec::new()),
            rechecks: Mutex::new(Vec::new()),
        }
    }
}

impl DesignAppAttachDeps for FakeAttach {
    fn uid(&self) -> u32 {
        501
    }

    fn scan(
        &self,
        _workspace_path: String,
        roots: Vec<String>,
        busy_roots: HashSet<String>,
    ) -> BoxFuture<'static, ScanRunningServersResult> {
        self.scans.lock().unwrap().push((roots, busy_roots));
        let res = self.scan_result.lock().unwrap().clone();
        Box::pin(async move { res })
    }

    fn check(
        &self,
        _workspace_path: String,
        app_root: String,
        port: u16,
        pid: Option<u32>,
    ) -> BoxFuture<'static, AttachCheck> {
        self.checks.lock().unwrap().push((app_root.clone(), port, pid));
        if let Some(ref f) = *self.check_override.lock().unwrap() {
            return f(app_root, port, pid);
        }
        let h = self.holder.lock().unwrap().clone();
        let has_proc = self.jobs.procs.lock().unwrap().contains_key(&h.pid);
        let res = if let Some(req_pid) = pid
            && req_pid != h.pid
        {
            AttachCheck::Err(AttachProblem::AttachNotInApp)
        } else if !has_proc || port != h.port {
            AttachCheck::Err(AttachProblem::AttachUnreachable)
        } else {
            AttachCheck::Ok {
                pid: h.pid,
                ppid: h.ppid,
                ident: h.ident,
                origin: h.origin,
                held: h.held,
                process_name: h.process_name,
                folder: h.folder,
            }
        };
        Box::pin(async move { res })
    }

    fn rebind(&self, input: OwnedRebindInput) -> BoxFuture<'static, RebindResult> {
        self.rebinds.lock().unwrap().push(input);
        let res = self.rebind_result.lock().unwrap().clone();
        Box::pin(async move { res })
    }

    fn recheck(&self, input: OwnedRecheckInput) -> BoxFuture<'static, AttachRecheck> {
        self.rechecks.lock().unwrap().push(input);
        let res = self.recheck_result.lock().unwrap().clone();
        Box::pin(async move { res })
    }

    fn realpath(&self, target: String) -> BoxFuture<'static, Result<String, String>> {
        let resolved = self.realpaths.lock().unwrap().get(&target).cloned().unwrap_or(target);
        Box::pin(async move { Ok(resolved) })
    }
}

pub type SurfaceOverrideFn = Arc<dyn Fn(&str, &DetectedApp) -> LaunchSurfaceOutcome + Send + Sync>;
pub type WrittenCall = (String, BTreeMap<String, Vec<u8>>);
pub type OnWriteHookFn = Arc<dyn Fn(&str, &BTreeMap<String, Vec<u8>>) + Send + Sync>;
type MockInputsFn = Arc<dyn Fn(String) -> BoxFuture<'static, Result<MockOfferInputs, String>> + Send + Sync>;

pub struct HarnessState {
    pub apps: Vec<DetectedApp>,
    pub config: Option<CanvasConfig>,
    pub fingerprints: HashMap<String, String>,
    pub surface_problem: Option<LaunchSurfaceProblem>,
    pub surface_throws: bool,
    pub toolchain: AppToolchain,
    pub lock_hash: String,
    pub detect_calls: usize,
    pub toolchain_calls: usize,
    pub fingerprint_calls: usize,
    pub config_calls: usize,
    pub port_calls: Vec<(Option<u16>, u16)>,
    pub os_ports: u16,
    pub saved: Vec<(String, String)>,
    pub save_outcome: Result<SaveCanvasConfigOutcome, String>,
    pub checkouts: HashMap<String, String>,
    pub real_dirs: HashMap<String, String>,
    pub dirs_swapped: bool,
    pub enabled: bool,
    pub clear_cache_calls: usize,
    pub discover_calls: usize,
    pub discover_route_args: Vec<(String, String, Option<FrameworkId>, bool)>,
    pub discovered_routes: Option<DiscoveredRoutes>,
    pub mock_inputs: Option<MockOfferInputs>,
    pub mock_inputs_reads: Vec<String>,
    pub workspaces: HashMap<String, DesignWorkspace>,
    pub surface_override: Option<SurfaceOverrideFn>,
}

pub struct FakeScaffoldDeps {
    pub template_files: Mutex<Result<BTreeMap<String, Vec<u8>>, ()>>,
    pub template_calls: AtomicUsize,
    pub config_file: Mutex<MockConfigFile>,
    pub draft_md: Mutex<MockDesignMd>,
    pub write_result: Mutex<MockWriteResult>,
    pub written_calls: Mutex<Vec<WrittenCall>>,
    pub expected_fp: Mutex<Option<String>>,
    pub invalidated_roots: Mutex<Vec<String>>,
    pub place_calls: Mutex<Vec<PlaceHomeInput>>,
    pub place_outcome: Mutex<PlaceHomeOutcome>,
    pub reports: Mutex<Vec<DesignAppScaffoldReportEvent>>,
    pub drafted_reports: AtomicUsize,
    pub on_write_hook: Mutex<Option<OnWriteHookFn>>,
}

impl FakeScaffoldDeps {
    pub fn new() -> Self {
        let mut files = BTreeMap::new();
        files.insert(
            "package.json".to_owned(),
            serde_json::to_vec(&serde_json::json!({
                "name": "design-app",
                "private": true,
                "aiden": { "designApp": 1 },
                "scripts": { "dev": "vite" },
                "dependencies": { "react": "19.0.0" },
                "devDependencies": { "vite": "6.0.0" }
            }))
            .unwrap(),
        );
        files.insert("package-lock.json".to_owned(), b"{\"lockfileVersion\":3}\n".to_vec());
        files.insert("vite.config.js".to_owned(), b"export default {};\n".to_vec());
        Self {
            template_files: Mutex::new(Ok(files)),
            template_calls: AtomicUsize::new(0),
            config_file: Mutex::new(MockConfigFile {
                version: 1,
                kind: DesignMockKind::Starter,
                source: None,
                aliases: IndexMap::new(),
                stubs: IndexMap::new(),
                globals: Vec::new(),
            }),
            draft_md: Mutex::new(MockDesignMd::Starter {
                style_sources: Vec::new(),
                reason: MockDesignMdStarterReason::NoTokens,
            }),
            write_result: Mutex::new(MockWriteResult::Ok {
                written: vec!["package.json".to_owned()],
                canvas_config: CanvasConfigSaveStatus::Saved,
            }),
            written_calls: Mutex::new(Vec::new()),
            expected_fp: Mutex::new(Some("F1".to_owned())),
            invalidated_roots: Mutex::new(Vec::new()),
            place_calls: Mutex::new(Vec::new()),
            place_outcome: Mutex::new(PlaceHomeOutcome::Placed),
            reports: Mutex::new(Vec::new()),
            drafted_reports: AtomicUsize::new(0),
            on_write_hook: Mutex::new(None),
        }
    }
}

impl DesignAppScaffoldDeps for FakeScaffoldDeps {
    fn template(&self) -> BoxFuture<'static, Result<BTreeMap<String, Vec<u8>>, ()>> {
        self.template_calls.fetch_add(1, Ordering::Relaxed);
        let res = self.template_files.lock().unwrap().clone();
        Box::pin(async move { res })
    }

    fn config(&self, _workspace_root: String, input: ScaffoldConfigInput) -> BoxFuture<'static, MockConfigFile> {
        let mut cfg = self.config_file.lock().unwrap().clone();
        cfg.kind = input.kind;
        cfg.source = input.source;
        Box::pin(async move { cfg })
    }

    fn draft(&self, _workspace_root: String, _source: String) -> BoxFuture<'static, MockDesignMd> {
        let md = self.draft_md.lock().unwrap().clone();
        Box::pin(async move { md })
    }

    fn write(
        &self,
        _workspace_root: String,
        folder: String,
        files: BTreeMap<String, Vec<u8>>,
        _signal: CancelToken,
    ) -> BoxFuture<'static, MockWriteResult> {
        self.written_calls.lock().unwrap().push((folder.clone(), files.clone()));
        if let Some(ref hook) = *self.on_write_hook.lock().unwrap() {
            hook(&folder, &files);
        }
        let res = self.write_result.lock().unwrap().clone();
        Box::pin(async move { res })
    }

    fn launch_fingerprint(
        &self,
        _workspace_root: String,
        _folder: String,
        _files: BTreeMap<String, Vec<u8>>,
    ) -> BoxFuture<'static, Option<String>> {
        let fp = self.expected_fp.lock().unwrap().clone();
        Box::pin(async move { fp })
    }

    fn invalidate_roots(&self, workspace_root: &str) {
        self.invalidated_roots.lock().unwrap().push(workspace_root.to_owned());
    }

    fn place_home(&self, input: PlaceHomeInput) -> BoxFuture<'static, PlaceHomeOutcome> {
        self.place_calls.lock().unwrap().push(input);
        let outcome = *self.place_outcome.lock().unwrap();
        Box::pin(async move { outcome })
    }

    fn report(&self, event: DesignAppScaffoldReportEvent) {
        self.reports.lock().unwrap().push(event);
    }

    fn report_drafted(&self) {
        self.drafted_reports.fetch_add(1, Ordering::Relaxed);
    }
}

pub struct HarnessOptions {
    pub apps: Vec<DetectedApp>,
    pub config: Option<CanvasConfig>,
    pub visible: usize,
    pub recovery_rx: Option<Arc<tokio::sync::Mutex<Option<tokio::sync::oneshot::Receiver<bool>>>>>,
    pub recovery_value: bool,
    pub with_attach: bool,
    pub with_scaffold: bool,
    pub mock_inputs: Option<MockOfferInputs>,
    pub enabled: bool,
    pub consent_timeout_ms: u64,
}

impl Default for HarnessOptions {
    fn default() -> Self {
        Self {
            apps: vec![web_app()],
            config: None,
            visible: 1,
            recovery_rx: None,
            recovery_value: true,
            with_attach: true,
            with_scaffold: false,
            mock_inputs: None,
            enabled: true,
            consent_timeout_ms: DESIGN_APP_CONSENT_TIMEOUT_MS,
        }
    }
}

pub struct Harness {
    pub _records_dir: TempDir,
    pub servers: DesignAppServers,
    pub clock: Arc<ManualTimerDriver>,
    pub jobs: Arc<FakeJobs>,
    pub owner: Arc<FakeOwner>,
    pub views: Arc<FakeViews>,
    pub gate: WorkspaceMutationGate,
    pub reports: Arc<Mutex<Vec<DesignAppReportEvent>>>,
    pub statuses: Arc<Mutex<Vec<DesignAppsSnapshot>>>,
    pub logs: Arc<Mutex<Vec<(String, Value)>>>,
    pub state: Arc<Mutex<HarnessState>>,
    pub records: Arc<FileDesignAppRecords>,
    pub consent: Arc<DesignAppConsent>,
    pub order: Arc<Mutex<Vec<String>>>,
    pub attach: Arc<FakeAttach>,
    pub scaffold: Arc<FakeScaffoldDeps>,
    pub origin_changes: Arc<AtomicUsize>,
}

impl Harness {
    pub fn new(opts: HarnessOptions) -> Self {
        let records_dir = TempDir::new().unwrap();
        let records_path = records_dir.path().join("design-app-records.json");
        let clock = Arc::new(ManualTimerDriver::new(1_000));
        let order = Arc::new(Mutex::new(Vec::new()));
        let jobs = Arc::new(FakeJobs::new(Arc::clone(&order)));
        let owner = FakeOwner::desktop(7);
        let views = Arc::new(FakeViews::new(opts.visible));
        let gate = WorkspaceMutationGate::new();
        let reports = Arc::new(Mutex::new(Vec::new()));
        let statuses = Arc::new(Mutex::new(Vec::new()));
        let logs = Arc::new(Mutex::new(Vec::new()));
        let origin_changes = Arc::new(AtomicUsize::new(0));
        let clock_for_records = Arc::clone(&clock);
        let records = Arc::new(FileDesignAppRecords::with_now(
            move || records_path.clone(),
            move || clock_for_records.now_ms() as i64,
        ));
        let consent = Arc::new(DesignAppConsent::new(opts.consent_timeout_ms));
        let attach = Arc::new(FakeAttach::new(Arc::clone(&jobs)));
        let scaffold = Arc::new(FakeScaffoldDeps::new());

        let mut workspaces = HashMap::new();
        workspaces.insert(
            "ws".to_owned(),
            DesignWorkspace {
                id: "ws".to_owned(),
                path: Some("/w/ws".to_owned()),
                permission: WorkspacePermission::Full,
            },
        );
        workspaces.insert(
            "other".to_owned(),
            DesignWorkspace {
                id: "other".to_owned(),
                path: Some("/w/other".to_owned()),
                permission: WorkspacePermission::Full,
            },
        );

        let state = Arc::new(Mutex::new(HarnessState {
            apps: opts.apps,
            config: opts.config,
            fingerprints: HashMap::new(),
            surface_problem: None,
            surface_throws: false,
            toolchain: AppToolchain::Ok {
                node: NODE_PATH.to_owned(),
                manager_name: PackageManagerName::Npm,
                manager_path: MANAGER_PATH.to_owned(),
            },
            lock_hash: "L1".to_owned(),
            detect_calls: 0,
            toolchain_calls: 0,
            fingerprint_calls: 0,
            config_calls: 0,
            port_calls: Vec::new(),
            os_ports: 40_000,
            saved: Vec::new(),
            save_outcome: Ok(SaveCanvasConfigOutcome::Saved),
            checkouts: HashMap::new(),
            real_dirs: HashMap::new(),
            dirs_swapped: false,
            enabled: opts.enabled,
            clear_cache_calls: 0,
            discover_calls: 0,
            discover_route_args: Vec::new(),
            discovered_routes: None,
            mock_inputs: opts.mock_inputs,
            mock_inputs_reads: Vec::new(),
            workspaces,
            surface_override: None,
        }));

        let jobs_sub = Arc::clone(&jobs);
        let st_det = Arc::clone(&state);
        let st_cfg = Arc::clone(&state);
        let st_save = Arc::clone(&state);
        let ord_save = Arc::clone(&order);
        let st_tc = Arc::clone(&state);
        let st_fp = Arc::clone(&state);
        let st_dirs = Arc::clone(&state);
        let st_port = Arc::clone(&state);
        let st_os = Arc::clone(&state);
        let st_ws = Arc::clone(&state);
        let st_en = Arc::clone(&state);
        let st_clr = Arc::clone(&state);
        let st_disc = Arc::clone(&state);
        let st_mock = Arc::clone(&state);
        let rep_ref = Arc::clone(&reports);
        let log_ref = Arc::clone(&logs);

        let rec_val = opts.recovery_value;
        let rec_rx = opts.recovery_rx;
        let rec_cached = Arc::new(tokio::sync::Mutex::new(Option::<bool>::None));

        let mock_inputs_fn: Option<MockInputsFn> = if opts.with_scaffold || state.lock().unwrap().mock_inputs.is_some()
        {
            Some(Arc::new(move |ws_root| {
                let mi = {
                    let mut st = st_mock.lock().unwrap();
                    st.mock_inputs_reads.push(ws_root);
                    st.mock_inputs.clone()
                };
                Box::pin(async move { mi.ok_or_else(|| "no mock inputs".to_owned()) })
            }))
        } else {
            None
        };

        let servers = DesignAppServers::new(DesignAppServersDeps {
            jobs: Arc::clone(&jobs) as Arc<dyn DesignAppJobs>,
            on_job_change: Arc::new(move |cb| jobs_sub.on_change(cb)),
            detect: Arc::new(move |_| {
                let apps = {
                    let mut st = st_det.lock().unwrap();
                    st.detect_calls += 1;
                    st.apps.clone()
                };
                Box::pin(async move { WebAppDetection { apps, truncated: false } })
            }),
            read_config: Arc::new(move |_| {
                let cfg = {
                    let mut st = st_cfg.lock().unwrap();
                    st.config_calls += 1;
                    st.config.clone()
                };
                Box::pin(async move { Ok(cfg) })
            }),
            save_config_app: Arc::new(move |_, root, script, _| {
                ord_save.lock().unwrap().push(format!("save:{root}:{script}"));
                let out = {
                    let mut st = st_save.lock().unwrap();
                    st.saved.push((root, script));
                    st.save_outcome.clone()
                };
                Box::pin(async move { out })
            }),
            toolchain: Arc::new(move |_| {
                let tc = {
                    let mut st = st_tc.lock().unwrap();
                    st.toolchain_calls += 1;
                    st.toolchain.clone()
                };
                Box::pin(async move { tc })
            }),
            fingerprint: Arc::new(move |root, app| {
                let res = {
                    let mut st = st_fp.lock().unwrap();
                    st.fingerprint_calls += 1;
                    if let Some(ref f) = st.surface_override {
                        f(&root, &app)
                    } else if let Some(ref prob) = st.surface_problem {
                        LaunchSurfaceOutcome::Problem(prob.clone())
                    } else if st.surface_throws {
                        LaunchSurfaceOutcome::Error("ENOENT: folder vanished mid-read".to_owned())
                    } else {
                        let script = app.script.clone().unwrap_or_else(|| "dev".to_owned());
                        let checkout = st.checkouts.get(&root).cloned().unwrap_or_else(|| root.clone());
                        let under = |rel: &str| {
                            if rel == "." { checkout.clone() } else { format!("{checkout}/{rel}") }
                        };
                        let app_dir = st.real_dirs.get(&app.root).cloned().unwrap_or_else(|| under(&app.root));
                        let install_dir =
                            st.real_dirs.get(&app.install_root).cloned().unwrap_or_else(|| under(&app.install_root));
                        let fp = st.fingerprints.get(&app.root).cloned().unwrap_or_else(|| "F1".to_owned());
                        let mut scripts = BTreeMap::new();
                        scripts.insert(format!("app:{script}"), Some("vite".to_owned()));
                        LaunchSurfaceOutcome::Read(Box::new(LaunchSurfaceRead {
                            fingerprint: fp,
                            surface: LaunchSurface {
                                checkout,
                                app_root: app.root.clone(),
                                install_root: app.install_root.clone(),
                                lockfile_levels_up: app.package_manager.lockfile_levels_up,
                                manager: app.package_manager.name,
                                yarn: None,
                                script: script.clone(),
                                scripts,
                                package_manager: (None, None),
                                dev_engines: (None, None),
                                install_argv: Some(vec!["npm".to_owned(), "ci".to_owned()]),
                                run_argv: vec!["npm".to_owned(), "run".to_owned(), script.clone()],
                                files: Vec::new(),
                            },
                            scripts: vec![LaunchScriptEntry { name: script, text: "vite".to_owned() }],
                            launch_files: vec!["vite.config.ts".to_owned()],
                            package_name: app.name.clone(),
                            lock_hash: st.lock_hash.clone(),
                            dirs: LaunchDirs {
                                app: PathBuf::from(app_dir),
                                install: PathBuf::from(install_dir),
                                ids: LaunchDirIds { app: "1:1".to_owned(), install: "1:2".to_owned() },
                            },
                        }))
                    }
                };
                Box::pin(async move { res })
            }),
            dirs_unchanged: Arc::new(move |_| {
                let ok = !st_dirs.lock().unwrap().dirs_swapped;
                Box::pin(async move { ok })
            }),
            records: Arc::clone(&records) as Arc<dyn DesignAppRecords>,
            choose_port: Arc::new(move |sticky, fallback| {
                st_port.lock().unwrap().port_calls.push((sticky, fallback));
                Box::pin(async move { Ok(sticky.unwrap_or(fallback)) })
            }),
            os_port: Arc::new(move || {
                let p = {
                    let mut st = st_os.lock().unwrap();
                    st.os_ports += 1;
                    st.os_ports
                };
                Box::pin(async move { Ok(p) })
            }),
            consent: Arc::clone(&consent) as Arc<dyn ConsentService>,
            views: Arc::clone(&views) as Arc<dyn DesignAppViews>,
            workspace: Arc::new(move |id| {
                let ws = st_ws.lock().unwrap().workspaces.get(&id).cloned();
                Box::pin(async move { ws })
            }),
            gate: Arc::new(gate.clone()),
            recovery_ready: Arc::new(move || {
                let rx_opt = rec_rx.clone();
                let cached = Arc::clone(&rec_cached);
                Box::pin(async move {
                    if let Some(val) = *cached.lock().await {
                        return val;
                    }
                    if let Some(rx_mu) = rx_opt {
                        let rx = rx_mu.lock().await.take();
                        if let Some(rx) = rx {
                            let val = rx.await.unwrap_or(false);
                            *cached.lock().await = Some(val);
                            return val;
                        }
                    }
                    rec_val
                })
            }),
            launch_env: Arc::new(|| {
                let mut env = BTreeMap::new();
                env.insert("PATH".to_owned(), "/usr/bin".to_owned());
                env.insert("OPENAI_API_KEY".to_owned(), "sk-secret".to_owned());
                env.insert("NODE_ENV".to_owned(), "production".to_owned());
                (env, vec!["OPENAI_API_KEY".to_owned()])
            }),
            report: Arc::new(move |ev| rep_ref.lock().unwrap().push(ev)),
            enabled: Some(Arc::new(move || st_en.lock().unwrap().enabled)),
            platform: Some("darwin".to_owned()),
            timers: Arc::clone(&clock) as Arc<dyn TimerDriver>,
            limits: DesignAppLimits::default(),
            attach: if opts.with_attach { Some(Arc::clone(&attach) as Arc<dyn DesignAppAttachDeps>) } else { None },
            clear_toolchain_cache: Some(Arc::new(move || {
                st_clr.lock().unwrap().clear_cache_calls += 1;
            })),
            discover_routes: Some(Arc::new(move |ws_root, app_root, route_app| {
                let res = {
                    let mut st = st_disc.lock().unwrap();
                    st.discover_calls += 1;
                    st.discover_route_args.push((ws_root, app_root, route_app.framework, route_app.mock));
                    st.discovered_routes.clone()
                };
                Box::pin(async move { Ok(res) })
            })),
            mock_inputs: mock_inputs_fn,
            scaffold: if opts.with_scaffold {
                Some(Arc::clone(&scaffold) as Arc<dyn DesignAppScaffoldDeps>)
            } else {
                None
            },
            log: Some(Arc::new(move |event, detail| {
                log_ref.lock().unwrap().push((event.to_owned(), detail));
            })),
        });

        let st_list = Arc::clone(&statuses);
        let unsub_s = servers.on_status(move |snap| st_list.lock().unwrap().push(snap));
        std::mem::forget(unsub_s);
        let oc = Arc::clone(&origin_changes);
        let unsub_o = servers.on_origins_changed(move || {
            oc.fetch_add(1, Ordering::Relaxed);
        });
        std::mem::forget(unsub_o);

        Self {
            _records_dir: records_dir,
            servers,
            clock,
            jobs,
            owner,
            views,
            gate,
            reports,
            statuses,
            logs,
            state,
            records,
            consent,
            order,
            attach,
            scaffold,
            origin_changes,
        }
    }

    pub fn cards(&self) -> Vec<Value> {
        self.owner
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter(|(ch, _)| ch == "designApp:consent")
            .map(|(_, p)| p.clone())
            .collect()
    }

    pub fn closed_cards(&self) -> Vec<String> {
        self.owner
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter(|(ch, _)| ch == "designApp:consentClosed")
            .filter_map(|(_, p)| p["requestId"].as_str().map(ToOwned::to_owned))
            .collect()
    }

    pub fn open_card(&self) -> Option<Value> {
        let closed = self.closed_cards();
        self.cards().into_iter().find(|c| c["requestId"].as_str().is_some_and(|id| !closed.contains(&id.to_owned())))
    }

    pub async fn answer(&self, value: DesignAppConsentAnswer) {
        let card = self.open_card().expect("a card is waiting");
        let req_id = card["requestId"].as_str().unwrap();
        assert!(ConsentService::answer(self.consent.as_ref(), req_id, value, self.owner.as_ref()));
        settle().await;
    }

    pub fn input(&self) -> DesignAppStartInput {
        DesignAppStartInput {
            workspace_id: "ws".to_owned(),
            app_root: Some(".".to_owned()),
            by: ActionActor::Person,
            chat_id: "chat-1".to_owned(),
            owner: Some(Arc::clone(&self.owner) as Arc<dyn DesignAppConsentOwner>),
            permission: WorkspacePermission::Full,
            install: None,
            signal: None,
        }
    }

    pub fn choose_input(&self, app_root: &str, script: Option<&str>) -> DesignAppChooseInput {
        DesignAppChooseInput {
            workspace_id: "ws".to_owned(),
            app_root: app_root.to_owned(),
            script: script.map(ToOwned::to_owned),
            by: ActionActor::Person,
            chat_id: "chat-1".to_owned(),
            owner: Some(Arc::clone(&self.owner) as Arc<dyn DesignAppConsentOwner>),
            permission: WorkspacePermission::Full,
            signal: None,
        }
    }

    pub fn scaffold_input(&self) -> DesignAppScaffoldInput {
        DesignAppScaffoldInput {
            workspace_id: "ws".to_owned(),
            chat_id: "chat-1".to_owned(),
            by: ActionActor::Person,
            owner: Some(Arc::clone(&self.owner) as Arc<dyn DesignAppConsentOwner>),
            permission: WorkspacePermission::Full,
            page: DesignAppScaffoldPage::PageId("page-1".to_owned()),
            on_phase: None,
            signal: None,
        }
    }

    pub async fn connect_default(&self) -> DesignAppStatus {
        let h = self.attach.holder.lock().unwrap().clone();
        self.servers
            .connect(DesignAppConnectInput {
                workspace_id: "ws".to_owned(),
                chat_id: "chat-1".to_owned(),
                owner: Some(Arc::clone(&self.owner) as Arc<dyn DesignAppConsentOwner>),
                permission: WorkspacePermission::Full,
                port: h.port,
                pid: h.pid,
            })
            .await
    }

    pub fn latest(&self, app_root: &str, workspace_id: &str) -> Option<DesignAppStatus> {
        let list = self.statuses.lock().unwrap();
        for snap in list.iter().rev() {
            if snap.workspace_id != workspace_id {
                continue;
            }
            if let Some(app) = snap.apps.iter().find(|a| a.app_root == app_root) {
                return Some(app.clone());
            }
        }
        None
    }

    pub fn phases(&self, app_root: &str) -> Vec<DesignAppPhase> {
        let mut seen = Vec::new();
        for snap in self.statuses.lock().unwrap().iter() {
            if snap.workspace_id != "ws" {
                continue;
            }
            if let Some(app) = snap.apps.iter().find(|a| a.app_root == app_root)
                && seen.last() != Some(&app.phase)
            {
                seen.push(app.phase);
            }
        }
        seen
    }

    pub async fn make_ready(&self, job: Option<FakeJob>, port: Option<u16>) {
        let job = job.unwrap_or_else(|| self.jobs.last());
        let p = port.unwrap_or_else(|| planned_port(&job));
        let pid = job.view.pid.unwrap_or(100);
        self.jobs.output(&job.view.id, &format!("  ➜  Local:   http://127.0.0.1:{p}/\n"));
        self.jobs
            .sockets
            .lock()
            .unwrap()
            .insert(job.view.id.clone(), JobSockets::Ok { sockets: vec![pid_sock(pid, "127.0.0.1", p)], rows: None });
        self.clock.advance(500).await;
    }

    pub async fn run_app(&self, input: DesignAppStartInput) -> DesignAppStatus {
        let srv = self.servers.clone();
        let handle = tokio::spawn(async move { srv.start(input).await });
        settle().await;
        if self.open_card().is_some() {
            self.answer(DesignAppConsentAnswer::Allow).await;
        }
        self.make_ready(None, None).await;
        handle.await.unwrap()
    }
}

pub fn empty_mock_inputs() -> MockOfferInputs {
    let mut folders = HashMap::new();
    for f in aiden_design_canvas::app_server_b::mock_app_core::MOCK_FOLDERS {
        folders.insert(f.to_owned(), MockFolderState::Missing);
    }
    MockOfferInputs { folders, patterns: WorkspacePatterns::default(), config: None }
}

pub fn nonweb_react_app(shell: Option<DesktopShell>) -> DetectedApp {
    DetectedApp {
        root: ".".to_owned(),
        name: Some("desktop".to_owned()),
        kind: AppKind::ReactNonweb,
        reason: if shell.is_some() { AppReason::Desktop } else { AppReason::ReactNative },
        desktop_shell: shell,
        framework: None,
        script: None,
        scripts: vec!["dev".to_owned()],
        uses_react: true,
        package_manager: PackageManagerInfo {
            name: Some(PackageManagerName::Npm),
            source: PackageManagerSource::Lockfile,
            lockfile: Some("package-lock.json".to_owned()),
            lockfile_levels_up: 0,
            yarn: None,
            conflict: None,
            field: None,
            unsupported: None,
        },
        install_root: ".".to_owned(),
        installed: true,
        mock: None,
    }
}

pub fn mock_detected_app(folder: &str) -> DetectedApp {
    let mut a = web_app_at(folder);
    a.name = Some("design-app".to_owned());
    a.installed = false;
    a.mock = Some(true);
    a
}
