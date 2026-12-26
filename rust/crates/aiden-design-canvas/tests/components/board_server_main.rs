//! port-of: main/services/design-canvas/components/board-server-main.test.ts

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_design_canvas::components::board_fingerprint::{
    BoardSurfaceDirIds, BoardSurfaceDirs, BoardSurfaceRead, BoardSurfaceResult,
};
use aiden_design_canvas::components::board_runtime::{BoardRuntimeReady, BoardRuntimeResult};
use aiden_design_canvas::components::board_runtime_install::{
    BUNDLED_RUNTIME_INSTALL_COMMAND, BundledRunnerFiles, BundledRunnerSpec, BundledRuntimeInstallResult,
    BundledRuntimeReadyInfo, BundledRuntimeReadyResult,
};
use aiden_design_canvas::components::board_server_main::{
    BoardConsentService, BoardGateAdmission, BoardLaunchEnv, BoardMutationGate, BoardOriginInfo, BoardSetupInfo,
    BoardStartInput, BoardTimerScheduler, BoardViewsPresence, BoxFuture, DesignBoardJobs, DesignBoardServers,
    DesignBoardServersDeps, DesignBoardWorkspace, DesignJobState, DesignJobView, DesignLogRead, DesignSocketsReply,
    StartDesignJobError, StartDesignJobInput, UnsubscribeFn, WorkspacePermission, create_design_board_servers,
    workspace_board_cache_dir,
};
use aiden_design_canvas::components::common::{
    BoardAppConsent, BoardConsentCard, BoardConsentOwner, BoardConsentPackage, BoardConsentReason, BoardConsentResult,
    BoardPackageManagerInfo, CancellationToken, ConsentOwnerKind, DESIGN_APP_CONSENT_CHANNEL,
    DESIGN_APP_CONSENT_CLOSED_CHANNEL, DesignAppRecords, DesignBoardRuntime, DesignStartedBy, DetectedBoardApp,
    ListeningSocket,
};
use aiden_design_core::design_app::{DesignAppPhase, DesignAppProblem, FrameworkId};
use tokio::sync::oneshot;

pub(super) type SentConsents = Arc<Mutex<Vec<(String, serde_json::Value)>>>;
type PresenceListenerSlot = Arc<Mutex<Option<Arc<dyn Fn(&str, usize) + Send + Sync>>>>;
pub(super) type OnStartedSlot = Arc<Mutex<Option<Box<dyn Fn(String) + Send + Sync>>>>;
pub(super) type JobListenerSlot = Arc<Mutex<Option<Arc<dyn Fn(DesignJobView) + Send + Sync>>>>;
pub(super) type ChoosePortOpt = Option<Arc<dyn Fn(Option<u16>, u16) -> BoxFuture<u16> + Send + Sync>>;

pub(super) struct FakeOwner {
    kind: ConsentOwnerKind,
    id: u64,
    doc_id: String,
    sent: SentConsents,
}

impl FakeOwner {
    fn desktop() -> (Arc<Self>, SentConsents) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let owner = Arc::new(Self {
            kind: ConsentOwnerKind::Desktop,
            id: 1,
            doc_id: "doc-1".to_owned(),
            sent: Arc::clone(&sent),
        });
        (owner, sent)
    }

    fn remote() -> Arc<Self> {
        Arc::new(Self {
            kind: ConsentOwnerKind::Remote,
            id: 1,
            doc_id: "doc-remote".to_owned(),
            sent: Arc::new(Mutex::new(Vec::new())),
        })
    }
}

impl BoardConsentOwner for FakeOwner {
    fn kind(&self) -> ConsentOwnerKind {
        self.kind
    }
    fn id(&self) -> u64 {
        self.id
    }
    fn document_id(&self) -> &str {
        &self.doc_id
    }
    fn is_destroyed(&self) -> bool {
        false
    }
    fn send(&self, channel: &str, payload: serde_json::Value) -> Result<(), String> {
        self.sent.lock().unwrap().push((channel.to_owned(), payload));
        Ok(())
    }
    fn on_invalidated(&self, _callback: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
}

struct ScheduledEntry {
    id: u64,
    at: u64,
    cleared: bool,
    cb: Option<Box<dyn FnOnce() + Send>>,
}

struct FakeTimers {
    now: Arc<AtomicU64>,
    next_id: AtomicU64,
    entries: Mutex<Vec<ScheduledEntry>>,
}

impl FakeTimers {
    fn new(now: Arc<AtomicU64>) -> Arc<Self> {
        Arc::new(Self { now, next_id: AtomicU64::new(1), entries: Mutex::new(Vec::new()) })
    }

    async fn advance(&self, ms: u64) {
        let target = self.now.fetch_add(ms, Ordering::SeqCst) + ms;
        let due: Vec<Box<dyn FnOnce() + Send>> = {
            let mut guard = self.entries.lock().unwrap();
            let mut fns = Vec::new();
            for item in guard.iter_mut() {
                if !item.cleared && item.at <= target {
                    item.cleared = true;
                    if let Some(cb) = item.cb.take() {
                        fns.push(cb);
                    }
                }
            }
            fns
        };
        for cb in due {
            cb();
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

impl BoardTimerScheduler for FakeTimers {
    fn set(&self, callback: Box<dyn FnOnce() + Send>, ms: u64) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let at = self.now.load(Ordering::SeqCst) + ms;
        self.entries.lock().unwrap().push(ScheduledEntry { id, at, cleared: false, cb: Some(callback) });
        id
    }

    fn clear(&self, handle: u64) {
        if let Ok(mut guard) = self.entries.lock() {
            for item in guard.iter_mut() {
                if item.id == handle {
                    item.cleared = true;
                    item.cb = None;
                }
            }
        }
    }
}

struct FakeConsent {
    calls: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<BoardConsentCard>>>,
    answer: Arc<Mutex<BoardConsentResult>>,
}

impl BoardConsentService for FakeConsent {
    fn request(
        &self,
        _key: String,
        _by: DesignStartedBy,
        card: BoardConsentCard,
        _owner: Option<Arc<dyn BoardConsentOwner>>,
        _signal: Option<CancellationToken>,
    ) -> BoxFuture<BoardConsentResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().unwrap().push(card);
        let ans = *self.answer.lock().unwrap();
        Box::pin(async move { ans })
    }
    fn forget_decline(&self, _key: &str) {}
    fn close_all(&self, _prefix: &str) {}
    fn is_declined(&self, _key: &str) -> bool {
        false
    }
}

struct FakeViews {
    visible_count: Arc<AtomicUsize>,
    listener: PresenceListenerSlot,
}

impl BoardViewsPresence for FakeViews {
    fn visible(&self, _workspace_id: &str) -> usize {
        self.visible_count.load(Ordering::SeqCst)
    }
    fn on_presence(&self, listener: Arc<dyn Fn(&str, usize) + Send + Sync>) -> UnsubscribeFn {
        *self.listener.lock().unwrap() = Some(listener);
        let l = Arc::clone(&self.listener);
        Box::new(move || {
            *l.lock().unwrap() = None;
        })
    }
}

struct FakeGate {
    signal: Arc<Mutex<CancellationToken>>,
}

impl BoardMutationGate for FakeGate {
    fn admit(&self, _workspace_id: &str) -> Option<BoardGateAdmission> {
        Some(BoardGateAdmission { signal: self.signal.lock().unwrap().clone(), release: Box::new(|| {}) })
    }
}

pub(super) struct JobRecord {
    pub(super) view: DesignJobView,
    pub(super) tail: String,
}

pub(super) struct FakeJobs {
    now: Arc<AtomicU64>,
    next_id: AtomicU64,
    start_calls: Arc<AtomicUsize>,
    stopped_jobs: Arc<Mutex<Vec<String>>>,
    pub(super) records: Arc<Mutex<HashMap<String, JobRecord>>>,
    sockets: Arc<Mutex<HashMap<String, DesignSocketsReply>>>,
    next_tail: Arc<Mutex<String>>,
    pub(super) on_started: OnStartedSlot,
    last_config_json: Arc<Mutex<Option<serde_json::Value>>>,
}

impl FakeJobs {
    fn new(now: Arc<AtomicU64>, initial_tail: &str) -> Arc<Self> {
        Arc::new(Self {
            now,
            next_id: AtomicU64::new(1),
            start_calls: Arc::new(AtomicUsize::new(0)),
            stopped_jobs: Arc::new(Mutex::new(Vec::new())),
            records: Arc::new(Mutex::new(HashMap::new())),
            sockets: Arc::new(Mutex::new(HashMap::new())),
            next_tail: Arc::new(Mutex::new(initial_tail.to_owned())),
            on_started: Arc::new(Mutex::new(None)),
            last_config_json: Arc::new(Mutex::new(None)),
        })
    }
}

impl DesignBoardJobs for FakeJobs {
    fn start_design(&self, input: StartDesignJobInput) -> Result<DesignJobView, StartDesignJobError> {
        self.start_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(pos) = input.args.iter().position(|a| a == "--config")
            && let Some(cfg_path) = input.args.get(pos + 1)
            && let Ok(text) = std::fs::read_to_string(cfg_path)
            && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text)
        {
            *self.last_config_json.lock().unwrap() = Some(parsed);
        }
        let id = format!("board-job-{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        let view = DesignJobView {
            id: id.clone(),
            workspace_id: input.workspace_id,
            command: input.display,
            description: input.description,
            cwd: input.cwd,
            state: DesignJobState::Running,
            started_at: self.now.load(Ordering::SeqCst),
            exit_code: None,
        };
        let tail = self.next_tail.lock().unwrap().clone();
        self.records.lock().unwrap().insert(id.clone(), JobRecord { view: view.clone(), tail });
        self.sockets.lock().unwrap().insert(
            id.clone(),
            DesignSocketsReply::Ok(vec![ListeningSocket {
                pid: Some(1234),
                address: "127.0.0.1".to_owned(),
                port: 5174,
            }]),
        );
        if let Some(cb) = self.on_started.lock().unwrap().as_ref() {
            cb(id);
        }
        Ok(view)
    }

    fn stop_design(&self, job_id: &str) -> BoxFuture<Option<DesignJobView>> {
        self.stopped_jobs.lock().unwrap().push(job_id.to_owned());
        let updated = self.records.lock().unwrap().get_mut(job_id).map(|rec| {
            rec.view.state = DesignJobState::Stopped;
            rec.view.clone()
        });
        Box::pin(async move { updated })
    }

    fn get_design(&self, job_id: &str) -> Option<DesignJobView> {
        self.records.lock().unwrap().get(job_id).map(|r| r.view.clone())
    }

    fn design_tail(&self, job_id: &str) -> String {
        self.records.lock().unwrap().get(job_id).map(|r| r.tail.clone()).unwrap_or_default()
    }

    fn design_sockets(&self, job_ids: &[String]) -> BoxFuture<HashMap<String, DesignSocketsReply>> {
        let map = self.sockets.lock().unwrap();
        let mut out = HashMap::new();
        for id in job_ids {
            out.insert(id.clone(), map.get(id).cloned().unwrap_or(DesignSocketsReply::Ok(Vec::new())));
        }
        Box::pin(async move { out })
    }

    fn read_design_log(&self, job_id: &str, _after: usize, _max_bytes: usize) -> BoxFuture<DesignLogRead> {
        let text = self.records.lock().unwrap().get(job_id).map(|r| r.tail.clone()).unwrap_or_default();
        let len = text.len();
        Box::pin(async move { DesignLogRead { text, from: 0, next: len, end: len, truncated: false } })
    }
}

fn detected_vite_app() -> DetectedBoardApp {
    DetectedBoardApp {
        root: ".".to_owned(),
        install_root: ".".to_owned(),
        framework: Some(FrameworkId::Vite),
        script: Some("dev".to_owned()),
        scripts: vec!["dev".to_owned()],
        uses_react: true,
        installed: true,
        mock: false,
        package_manager: BoardPackageManagerInfo::default(),
    }
}

fn valid_app_vite_runtime() -> BoardRuntimeResult {
    BoardRuntimeResult::Ok(BoardRuntimeReady::AppVite {
        node: PathBuf::from("/usr/local/bin/node"),
        node_version: "22.23.4".to_owned(),
        vite_entry: PathBuf::from("/ws/node_modules/vite/dist/node/index.js"),
        vite_major: 8,
        react_major: 19,
    })
}

/// ts: never auto-starts, checks pre-card refusals, persists board consent, tracks stopped origins, cleans cache even when workspace folder is gone (S411, M5, m7, m-G, R3 note 4)
#[tokio::test]
async fn never_auto_starts_checks_pre_card_refusals_persists_consent_tracks_stopped_origins_cleans_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let user_data = tmp.path().join("userData");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(&user_data).unwrap();
    std::fs::write(ws.join("package.json"), serde_json::json!({ "name": "demo" }).to_string()).unwrap();
    std::fs::write(ws.join("vite.config.ts"), "export default {};\n").unwrap();

    let ud_rec = user_data.clone();
    let records = DesignAppRecords::new(move || ud_rec.join("design-app-records.json"));
    let now = Arc::new(AtomicU64::new(1000));
    let timers = FakeTimers::new(Arc::clone(&now));
    let visible_count = Arc::new(AtomicUsize::new(1));
    let presence_listener = Arc::new(Mutex::new(None));
    let jobs =
        FakeJobs::new(Arc::clone(&now), "AIDEN_BOARD_READY {\"origin\":\"http://127.0.0.1:5174\",\"port\":5174}\n");
    let consent_calls = Arc::new(AtomicUsize::new(0));
    let consent = Arc::new(FakeConsent {
        calls: Arc::clone(&consent_calls),
        requests: Arc::new(Mutex::new(Vec::new())),
        answer: Arc::new(Mutex::new(BoardConsentResult::Allow)),
    });
    let runtime_result = Arc::new(Mutex::new(valid_app_vite_runtime()));
    let gate = Arc::new(FakeGate { signal: Arc::new(Mutex::new(CancellationToken::new())) });

    let ws_fp = ws.clone();
    let ws_lookup = ws.clone();
    let ud_srv = user_data.clone();
    let rt_ref = Arc::clone(&runtime_result);
    let now_ref = Arc::clone(&now);
    let server = create_design_board_servers(DesignBoardServersDeps {
        jobs: jobs.clone(),
        on_job_change: Arc::new(|_| Box::new(|| {})),
        detect: Arc::new(|_| Box::pin(async { vec![detected_vite_app()] })),
        resolve_runtime: Arc::new(move |_, _| {
            let res = rt_ref.lock().unwrap().clone();
            Box::pin(async move { res })
        }),
        fingerprint: Arc::new(move |_, _, _| {
            let app = ws_fp.clone();
            Box::pin(async move {
                BoardSurfaceResult::Ok(BoardSurfaceRead {
                    fingerprint: "fp-1".to_owned(),
                    launch_files: vec!["vite.config.ts".to_owned()],
                    package_name: Some("demo".to_owned()),
                    dirs: BoardSurfaceDirs { app, ids: BoardSurfaceDirIds { app: "1:1".to_owned() } },
                })
            })
        }),
        discover_setup: Arc::new(|_, _| Box::pin(async { BoardSetupInfo::default() })),
        dirs_unchanged: Some(Arc::new(|_| Box::pin(async { true }))),
        install_bundled_runtime: None,
        verify_bundled_runtime_ready: None,
        cancel_runtime_installs: None,
        is_packaged: false,
        records: records.clone(),
        choose_port: Arc::new(|_, _| Box::pin(async { 5174 })),
        consent,
        views: Arc::new(FakeViews {
            visible_count: Arc::clone(&visible_count),
            listener: Arc::clone(&presence_listener),
        }),
        workspace: Arc::new(move |_| {
            let path = ws_lookup.clone();
            Box::pin(async move {
                Some(DesignBoardWorkspace { id: "ws-1".to_owned(), path, permission: WorkspacePermission::Full })
            })
        }),
        gate,
        recovery_ready: Arc::new(|| Box::pin(async { true })),
        launch_env: Arc::new(|| BoardLaunchEnv {
            env: BTreeMap::from([("PATH".to_owned(), "/usr/bin".to_owned())]),
            provider_keys: vec!["OPENAI_API_KEY".to_owned()],
        }),
        user_data_dir: Arc::new(move || ud_srv.clone()),
        runner_path: Arc::new(|| PathBuf::from("/app/build/main/design-board-runner.mjs")),
        enabled: Some(Arc::new(|| true)),
        platform: "darwin".to_owned(),
        now: Some(Arc::new(move || now_ref.load(Ordering::SeqCst))),
        timers: Some(timers.clone()),
        clear_toolchain_cache: None,
    });

    // Never auto-starts on snapshot read (S411)
    let snap0 = server.snapshot("ws-1").await;
    assert!(snap0.boards.is_empty());
    assert_eq!(consent_calls.load(Ordering::SeqCst), 0);

    // Pre-card refusal (node-too-old) refuses BEFORE raising any consent card
    *runtime_result.lock().unwrap() = BoardRuntimeResult::Err(DesignAppProblem::NodeTooOld {
        required: ">=22.12.0".to_owned(),
        found: "22.10.0".to_owned(),
    });
    let (owner, _) = FakeOwner::desktop();
    let refused = server
        .start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner.clone()),
            signal: None,
        })
        .await;
    assert!(matches!(refused.problem, Some(DesignAppProblem::NodeTooOld { .. })));
    assert_eq!(consent_calls.load(Ordering::SeqCst), 0, "no consent card on pre-card refusal");

    // Restore valid runtime -> first start shows consent card, persists record, starts server
    *runtime_result.lock().unwrap() = valid_app_vite_runtime();
    let started = server
        .start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner.clone()),
            signal: None,
        })
        .await;
    assert_eq!(consent_calls.load(Ordering::SeqCst), 1);
    assert_eq!(started.phase, DesignAppPhase::Running);
    assert_eq!(started.origin.as_deref(), Some("http://127.0.0.1:5174"));
    assert_eq!(
        server.board_for_origin("http://127.0.0.1:5174"),
        Some(BoardOriginInfo { workspace_id: "ws-1".to_owned(), app_root: ".".to_owned(), server: "board" })
    );
    assert!(server.is_board_origin("http://127.0.0.1:5174"));

    // Cache folder exists under userData keyed by hash(workspaceId)
    let ws_cache_dir = workspace_board_cache_dir(&user_data, "ws-1");
    assert!(ws_cache_dir.exists());

    // Presence drops to 0 -> stops after 60s grace
    visible_count.store(0, Ordering::SeqCst);
    if let Some(cb) = presence_listener.lock().unwrap().as_ref() {
        cb("ws-1", 0);
    }
    timers.advance(59_000).await;
    assert_eq!(server.status_of("ws-1", ".").map(|s| s.phase), Some(DesignAppPhase::Running));
    timers.advance(1_500).await;
    assert_eq!(server.status_of("ws-1", ".").map(|s| s.phase), Some(DesignAppPhase::Stopped));
    // Stopped board origin stays restricted for the session
    assert!(server.is_board_origin("http://127.0.0.1:5174"));
    assert_eq!(server.board_for_origin("http://127.0.0.1:5174"), None);

    // Second explicit start with unchanged fingerprint skips consent card!
    visible_count.store(1, Ordering::SeqCst);
    let restarted = server
        .start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner),
            signal: None,
        })
        .await;
    assert_eq!(consent_calls.load(Ordering::SeqCst), 1, "unchanged fingerprint skips consent card");
    assert_eq!(restarted.phase, DesignAppPhase::Running);

    // Delete the workspace folder on disk BEFORE forgetWorkspace
    std::fs::remove_dir_all(&ws).unwrap();
    server.forget_workspace("ws-1").await;
    assert!(!ws_cache_dir.exists(), "userData board cache deleted even when workspace folder is already gone");
    assert_eq!(records.board_consent_of("ws-1", ".").await, None);
    assert!(jobs.stopped_jobs.lock().unwrap().len() >= 2);

    server.dispose();
}

pub(super) struct LifecycleHarness {
    _tmp: tempfile::TempDir,
    user_data: PathBuf,
    pub(super) server: DesignBoardServers,
    pub(super) owner: Arc<FakeOwner>,
    real_consent: BoardAppConsent,
    sent_consents: SentConsents,
    pub(super) jobs: Arc<FakeJobs>,
    pub(super) job_listener: JobListenerSlot,
    gate_signal: Arc<Mutex<CancellationToken>>,
}

impl LifecycleHarness {
    pub(super) async fn new(seed_consent: bool, choose_port: ChoosePortOpt) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let user_data = tmp.path().join("userData");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&user_data).unwrap();

        let ud_rec = user_data.clone();
        let records = DesignAppRecords::new(move || ud_rec.join("design-app-records.json"));
        if seed_consent {
            assert!(
                records
                    .approve_board_shown("ws-1", ".", DesignBoardRuntime::AppVite, false, "fp-1", "fp-1")
                    .await
                    .unwrap()
            );
        }

        let now = Arc::new(AtomicU64::new(1000));
        let jobs = FakeJobs::new(Arc::clone(&now), "");
        let job_listener: JobListenerSlot = Arc::new(Mutex::new(None));
        let jl_ref = Arc::clone(&job_listener);
        let (owner, sent_consents) = FakeOwner::desktop();
        let real_consent = BoardAppConsent::new(60_000);
        let gate_signal = Arc::new(Mutex::new(CancellationToken::new()));

        let ws_fp = ws.clone();
        let ws_lu = ws.clone();
        let ud_srv = user_data.clone();
        let server = create_design_board_servers(DesignBoardServersDeps {
            jobs: jobs.clone(),
            on_job_change: Arc::new(move |cb| {
                *jl_ref.lock().unwrap() = Some(cb);
                let jl_c = Arc::clone(&jl_ref);
                Box::new(move || {
                    *jl_c.lock().unwrap() = None;
                })
            }),
            detect: Arc::new(|_| Box::pin(async { vec![detected_vite_app()] })),
            resolve_runtime: Arc::new(|_, _| Box::pin(async { valid_app_vite_runtime() })),
            fingerprint: Arc::new(move |_, _, _| {
                let app = ws_fp.clone();
                Box::pin(async move {
                    BoardSurfaceResult::Ok(BoardSurfaceRead {
                        fingerprint: "fp-1".to_owned(),
                        launch_files: vec!["vite.config.ts".to_owned()],
                        package_name: Some("demo".to_owned()),
                        dirs: BoardSurfaceDirs { app, ids: BoardSurfaceDirIds { app: "1:1".to_owned() } },
                    })
                })
            }),
            discover_setup: Arc::new(|_, _| Box::pin(async { BoardSetupInfo::default() })),
            dirs_unchanged: Some(Arc::new(|_| Box::pin(async { true }))),
            install_bundled_runtime: None,
            verify_bundled_runtime_ready: None,
            cancel_runtime_installs: None,
            is_packaged: false,
            records,
            choose_port: choose_port.unwrap_or_else(|| Arc::new(|_, _| Box::pin(async { 5174 }))),
            consent: Arc::new(real_consent.clone()),
            views: Arc::new(FakeViews {
                visible_count: Arc::new(AtomicUsize::new(1)),
                listener: Arc::new(Mutex::new(None)),
            }),
            workspace: Arc::new(move |_| {
                let path = ws_lu.clone();
                Box::pin(async move {
                    Some(DesignBoardWorkspace { id: "ws-1".to_owned(), path, permission: WorkspacePermission::Full })
                })
            }),
            gate: Arc::new(FakeGate { signal: Arc::clone(&gate_signal) }),
            recovery_ready: Arc::new(|| Box::pin(async { true })),
            launch_env: Arc::new(|| BoardLaunchEnv {
                env: BTreeMap::from([("PATH".to_owned(), "/usr/bin".to_owned())]),
                provider_keys: Vec::new(),
            }),
            user_data_dir: Arc::new(move || ud_srv.clone()),
            runner_path: Arc::new(|| PathBuf::from("/app/build/main/design-board-runner.mjs")),
            enabled: Some(Arc::new(|| true)),
            platform: "darwin".to_owned(),
            now: None,
            timers: None,
            clear_toolchain_cache: None,
        });

        Self { _tmp: tmp, user_data, server, owner, real_consent, sent_consents, jobs, job_listener, gate_signal }
    }

    async fn wait_for_phase(&self, target: DesignAppPhase) {
        if self.server.status_of("ws-1", ".").is_some_and(|s| s.phase == target) {
            return;
        }
        let (tx, rx) = oneshot::channel::<()>();
        let tx = Arc::new(Mutex::new(Some(tx)));
        let tx_c = Arc::clone(&tx);
        let unsub = self.server.on_status(Arc::new(move |snap| {
            if snap.boards.iter().any(|b| b.app_root == "." && b.phase == target)
                && let Some(sender) = tx_c.lock().unwrap().take()
            {
                let _ignored = sender.send(());
            }
        }));
        if self.server.status_of("ws-1", ".").is_some_and(|s| s.phase == target) {
            unsub();
            return;
        }
        let _ignored = rx.await;
        unsub();
    }
}

/// ts: Main M3: remote owner is refused with desktop-only even when stored board consent exists
#[tokio::test]
async fn remote_owner_refused_with_desktop_only_even_when_stored_board_consent_exists() {
    let h = LifecycleHarness::new(true, None).await;
    let res = h
        .server
        .start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Aiden,
            owner: Some(FakeOwner::remote()),
            signal: None,
        })
        .await;
    assert_eq!(res.problem, Some(DesignAppProblem::DesktopOnly));
    assert_eq!(h.jobs.start_calls.load(Ordering::SeqCst), 0, "remote owner must never spawn a board");
    h.server.dispose();
}

/// ts: Main m2 + m3 + m4: spoofed READY port is ignored until exact port arrives; crash preserves logs and board-config-load-failed
#[tokio::test]
async fn spoofed_ready_port_ignored_until_exact_port_and_crash_preserves_logs_and_error() {
    let h = LifecycleHarness::new(true, None).await;
    let (started_tx, started_rx) = oneshot::channel::<String>();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    *h.jobs.on_started.lock().unwrap() = Some(Box::new(move |id| {
        if let Some(tx) = started_tx.lock().unwrap().take() {
            let _ignored = tx.send(id);
        }
    }));
    *h.jobs.next_tail.lock().unwrap() =
        "AIDEN_BOARD_READY {\"origin\":\"http://127.0.0.1:5173\",\"port\":5173}\n".to_owned();

    let srv = h.server.clone();
    let owner = h.owner.clone();
    let start_task = tokio::spawn(async move {
        srv.start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner),
            signal: None,
        })
        .await
    });

    let job_id = started_rx.await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        h.server.status_of("ws-1", ".").map(|s| s.phase),
        Some(DesignAppPhase::Starting),
        "spoofed port 5173 must not mark board running"
    );

    h.jobs
        .records
        .lock()
        .unwrap()
        .get_mut(&job_id)
        .unwrap()
        .tail
        .push_str("AIDEN_BOARD_READY {\"origin\":\"http://127.0.0.1:5174\",\"port\":5174}\n");

    let running = start_task.await.unwrap();
    assert_eq!(running.phase, DesignAppPhase::Running);
    assert_eq!(running.port, Some(5174));

    let crashed_view = {
        let mut recs = h.jobs.records.lock().unwrap();
        let rec = recs.get_mut(&job_id).unwrap();
        rec.tail.push_str(
            "SyntaxError: unexpected token\nAIDEN_BOARD_ERROR {\"problem\":\"board-config-load-failed\",\"reason\":\"bad syntax\"}\n",
        );
        rec.view.state = DesignJobState::Exited;
        rec.view.exit_code = Some(1);
        rec.view.clone()
    };
    if let Some(cb) = h.job_listener.lock().unwrap().as_ref() {
        cb(crashed_view);
    }

    let status = h.server.status_of("ws-1", ".").unwrap();
    assert_eq!(status.phase, DesignAppPhase::Crashed);
    assert_eq!(status.problem, Some(DesignAppProblem::BoardConfigLoadFailed { reason: Some("bad syntax".to_owned()) }));
    let crashed_logs = h.server.logs("ws-1", ".", None, None).await;
    assert_eq!(crashed_logs.run.as_deref(), Some(job_id.as_str()));
    assert!(crashed_logs.text.contains("SyntaxError"));

    h.server.dispose();
}

/// ts: Main M6 (deterministic): admission.signal abort and restart during starting stop stale jobs cleanly
#[tokio::test]
async fn admission_signal_abort_and_restart_during_starting_stop_stale_jobs_cleanly() {
    let h = LifecycleHarness::new(true, None).await;

    let (j1_tx, j1_rx) = oneshot::channel::<String>();
    let j1_tx = Arc::new(Mutex::new(Some(j1_tx)));
    *h.jobs.on_started.lock().unwrap() = Some(Box::new(move |id| {
        if let Some(tx) = j1_tx.lock().unwrap().take() {
            let _ignored = tx.send(id);
        }
    }));

    let srv1 = h.server.clone();
    let owner1 = h.owner.clone();
    let aborted_start = tokio::spawn(async move {
        srv1.start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner1),
            signal: None,
        })
        .await
    });
    let job1_id = j1_rx.await.unwrap();
    assert_eq!(h.server.status_of("ws-1", ".").map(|s| s.phase), Some(DesignAppPhase::Starting));
    h.gate_signal.lock().unwrap().cancel();
    let after_abort = aborted_start.await.unwrap();
    assert_eq!(after_abort.phase, DesignAppPhase::Stopped, "admission.signal abort leaves board stopped, not crashed");
    assert!(h.jobs.stopped_jobs.lock().unwrap().contains(&job1_id));

    // Reset admission and start a stuck job, then restart
    *h.gate_signal.lock().unwrap() = CancellationToken::new();
    let (j2_tx, j2_rx) = oneshot::channel::<String>();
    let j2_tx = Arc::new(Mutex::new(Some(j2_tx)));
    *h.jobs.on_started.lock().unwrap() = Some(Box::new(move |id| {
        if let Some(tx) = j2_tx.lock().unwrap().take() {
            let _ignored = tx.send(id);
        }
    }));

    let srv2 = h.server.clone();
    let owner2 = h.owner.clone();
    let stuck_start = tokio::spawn(async move {
        srv2.start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner2),
            signal: None,
        })
        .await
    });
    let job2_id = j2_rx.await.unwrap();
    assert_eq!(h.server.status_of("ws-1", ".").map(|s| s.phase), Some(DesignAppPhase::Starting));

    *h.jobs.on_started.lock().unwrap() = None;
    *h.jobs.next_tail.lock().unwrap() =
        "AIDEN_BOARD_READY {\"origin\":\"http://127.0.0.1:5174\",\"port\":5174}\n".to_owned();
    let restarted = h
        .server
        .restart(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(h.owner.clone()),
            signal: None,
        })
        .await;
    let _ignored = stuck_start.await;
    assert_eq!(restarted.phase, DesignAppPhase::Running);
    assert!(h.jobs.stopped_jobs.lock().unwrap().contains(&job2_id), "restart during starting stopped stale job");

    h.server.dispose();
}

/// ts: Main m1-R2 + m6: stop() cancels pending consent card without wiping remembered Not now declines
#[tokio::test]
async fn stop_cancels_pending_consent_card_without_wiping_remembered_declines() {
    let h = LifecycleHarness::new(false, None).await;

    // 1) stop() during pending consent aborts attempt signal -> closes consent card cleanly
    let srv1 = h.server.clone();
    let owner1 = h.owner.clone();
    let start1 = tokio::spawn(async move {
        srv1.start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner1),
            signal: None,
        })
        .await
    });
    h.wait_for_phase(DesignAppPhase::Consent).await;
    // Let request send IPC message
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(h.sent_consents.lock().unwrap().iter().filter(|(ch, _)| ch == DESIGN_APP_CONSENT_CHANNEL).count(), 1);
    let _stopped = h.server.stop("ws-1", ".").await;
    let _ignored = start1.await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        h.sent_consents.lock().unwrap().iter().filter(|(ch, _)| ch == DESIGN_APP_CONSENT_CLOSED_CHANNEL).count(),
        1
    );
    assert_eq!(h.server.status_of("ws-1", ".").map(|s| s.phase), Some(DesignAppPhase::Stopped));

    // 2) Person declines -> remembered decline survives stop() / restart(by: "aiden") without re-prompting!
    let srv2 = h.server.clone();
    let owner2 = h.owner.clone();
    let start2 = tokio::spawn(async move {
        srv2.start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner2),
            signal: None,
        })
        .await
    });
    h.wait_for_phase(DesignAppPhase::Consent).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let req_id = h
        .sent_consents
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(ch, _)| ch == DESIGN_APP_CONSENT_CHANNEL)
        .and_then(|(_, p)| p["requestId"].as_str().map(str::to_owned))
        .unwrap();
    assert!(h.real_consent.answer(&req_id, false, h.owner.as_ref()));
    let declined_status = start2.await.unwrap();
    assert_eq!(declined_status.problem, Some(DesignAppProblem::ConsentDeclined));

    let prompts_before =
        h.sent_consents.lock().unwrap().iter().filter(|(ch, _)| ch == DESIGN_APP_CONSENT_CHANNEL).count();
    let after_aiden_restart = h
        .server
        .restart(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Aiden,
            owner: Some(h.owner.clone()),
            signal: None,
        })
        .await;
    assert_eq!(
        after_aiden_restart.problem,
        Some(DesignAppProblem::ConsentDeclined),
        "m1-R2: stopOne inside restart must not wipe declined"
    );
    assert_eq!(
        h.sent_consents.lock().unwrap().iter().filter(|(ch, _)| ch == DESIGN_APP_CONSENT_CHANNEL).count(),
        prompts_before,
        "Aiden restart after Not now must not show a second consent card"
    );

    h.server.dispose();
}

/// ts: Main m4-R2 + M6: forgetWorkspace during deferred choosePort (pre-job) and during starting leaves zero jobs and zero cache dir
#[tokio::test]
async fn forget_workspace_during_deferred_choose_port_and_starting_leaves_zero_jobs_and_zero_cache_dir() {
    let (entered_tx, entered_rx) = oneshot::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let (port_tx, port_rx) = oneshot::channel::<u16>();
    let port_rx = Arc::new(Mutex::new(Some(port_rx)));

    let h = LifecycleHarness::new(
        true,
        Some(Arc::new(move |_, _| {
            let etx = Arc::clone(&entered_tx);
            let prx = Arc::clone(&port_rx);
            Box::pin(async move {
                if let Some(tx) = etx.lock().unwrap().take() {
                    let _ignored = tx.send(());
                }
                let rx = prx.lock().unwrap().take();
                match rx {
                    Some(r) => r.await.unwrap_or(5174),
                    None => 5174,
                }
            })
        })),
    )
    .await;

    let srv1 = h.server.clone();
    let owner1 = h.owner.clone();
    let start_pre_job = tokio::spawn(async move {
        srv1.start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner1),
            signal: None,
        })
        .await
    });
    let _ignored = entered_rx.await;
    let srv_f = h.server.clone();
    let forget_task = tokio::spawn(async move { srv_f.forget_workspace("ws-1").await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    let _ignored = port_tx.send(5174);
    let _joined = tokio::join!(forget_task, start_pre_job);

    assert_eq!(h.jobs.start_calls.load(Ordering::SeqCst), 0, "abort during choosePort must never spawn a job");
    assert!(
        !workspace_board_cache_dir(&h.user_data, "ws-1").exists(),
        "cache dir must not remain after forgetWorkspace"
    );
    assert_eq!(h.server.status_of("ws-1", "."), None);
    h.server.dispose();

    let h2 = LifecycleHarness::new(true, None).await;
    let (started_tx, started_rx) = oneshot::channel::<String>();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    *h2.jobs.on_started.lock().unwrap() = Some(Box::new(move |id| {
        if let Some(tx) = started_tx.lock().unwrap().take() {
            let _ignored = tx.send(id);
        }
    }));
    let srv2 = h2.server.clone();
    let owner2 = h2.owner.clone();
    let forget_start = tokio::spawn(async move {
        srv2.start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner2),
            signal: None,
        })
        .await
    });
    let job_id = started_rx.await.unwrap();
    h2.server.forget_workspace("ws-1").await;
    let _ignored = forget_start.await;
    assert!(h2.jobs.stopped_jobs.lock().unwrap().contains(&job_id));
    assert!(!workspace_board_cache_dir(&h2.user_data, "ws-1").exists());
    assert_eq!(h2.server.status_of("ws-1", "."), None);
    h2.server.dispose();
}

/// ts: 6b M1: bundled-vite always prompts with installCommand + packages when needsInstall is true, and refuses readiness flip without installCommand
#[tokio::test]
async fn bundled_vite_always_prompts_with_install_command_when_needs_install_and_refuses_readiness_flip() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let user_data = tmp.path().join("userData");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&user_data).unwrap();

    let ud_rec = user_data.clone();
    let records = DesignAppRecords::new(move || ud_rec.join("design-app-records.json"));
    // Pre-seed stored consent WITH installShown: true and matching fingerprint & runtime!
    assert!(
        records
            .approve_board_shown("ws-1", ".", DesignBoardRuntime::BundledVite, true, "fp-next", "fp-next")
            .await
            .unwrap()
    );

    let mut next_app = detected_vite_app();
    next_app.framework = Some(FrameworkId::Next);

    let fake_spec = BundledRunnerSpec {
        lock_hash: "0123456789abcdef".to_owned(),
        packages: vec![
            BoardConsentPackage { name: "vite".to_owned(), version: "8.3.5".to_owned() },
            BoardConsentPackage { name: "@vitejs/plugin-react".to_owned(), version: "6.0.3".to_owned() },
        ],
        vite_version: "8.3.5".to_owned(),
        plugin_react_version: "6.0.3".to_owned(),
        engines_node: None,
        files: BundledRunnerFiles {
            package_json: "{}".to_owned(),
            package_lock_json: "{}".to_owned(),
            npmrc: "ignore-scripts=true\n".to_owned(),
        },
        shims_dir: PathBuf::from("/app/resources/design-board-runner/shims/next"),
    };

    let now = Arc::new(AtomicU64::new(1000));
    let jobs =
        FakeJobs::new(Arc::clone(&now), "AIDEN_BOARD_READY {\"origin\":\"http://127.0.0.1:5174\",\"port\":5174}\n");
    let consent_requests: Arc<Mutex<Vec<BoardConsentCard>>> = Arc::new(Mutex::new(Vec::new()));
    let consent_answer = Arc::new(Mutex::new(BoardConsentResult::Decline));
    let consent = Arc::new(FakeConsent {
        calls: Arc::new(AtomicUsize::new(0)),
        requests: Arc::clone(&consent_requests),
        answer: Arc::clone(&consent_answer),
    });
    let install_calls = Arc::new(AtomicUsize::new(0));
    let verify_flip_not_ready = Arc::new(AtomicBool::new(false));
    let runtime_needs_install = Arc::new(AtomicBool::new(true));

    let spec_rt = fake_spec.clone();
    let ud_rt = user_data.clone();
    let rni = Arc::clone(&runtime_needs_install);
    let ws_fp = ws.clone();
    let ws_lu = ws.clone();
    let ud_inst = user_data.clone();
    let lock_inst = fake_spec.lock_hash.clone();
    let ic = Arc::clone(&install_calls);
    let vflip = Arc::clone(&verify_flip_not_ready);
    let ud_srv = user_data.clone();
    let next_app_det = next_app.clone();

    let server = create_design_board_servers(DesignBoardServersDeps {
        jobs: jobs.clone(),
        on_job_change: Arc::new(|_| Box::new(|| {})),
        detect: Arc::new(move |_| {
            let a = next_app_det.clone();
            Box::pin(async move { vec![a] })
        }),
        resolve_runtime: Arc::new(move |_, _| {
            let needs = rni.load(Ordering::SeqCst);
            let spec = spec_rt.clone();
            let rt_dir = ud_rt.join("design-board-runtime").join(&spec.lock_hash);
            Box::pin(async move {
                BoardRuntimeResult::Ok(BoardRuntimeReady::BundledVite {
                    node: PathBuf::from("/usr/local/bin/node"),
                    node_version: "22.23.4".to_owned(),
                    npm: Some(PathBuf::from("/usr/local/bin/npm")),
                    vite_major: 8,
                    react_major: 19,
                    spec,
                    runtime_dir: rt_dir,
                    e2e_node_modules: None,
                    ready_runtime: (!needs).then(|| BundledRuntimeReadyInfo {
                        vite_entry: PathBuf::from("/rt/node_modules/vite/dist/node/index.js"),
                        react_plugin_entry: PathBuf::from("/rt/node_modules/@vitejs/plugin-react/dist/index.js"),
                        node_modules_dir: PathBuf::from("/rt/node_modules"),
                    }),
                    needs_install: needs,
                })
            })
        }),
        fingerprint: Arc::new(move |_, _, _| {
            let app = ws_fp.clone();
            Box::pin(async move {
                BoardSurfaceResult::Ok(BoardSurfaceRead {
                    fingerprint: "fp-next".to_owned(),
                    launch_files: vec!["tsconfig.json".to_owned()],
                    package_name: Some("next-demo".to_owned()),
                    dirs: BoardSurfaceDirs { app, ids: BoardSurfaceDirIds { app: "1:1".to_owned() } },
                })
            })
        }),
        discover_setup: Arc::new(|_, _| Box::pin(async { BoardSetupInfo::default() })),
        dirs_unchanged: Some(Arc::new(|_| Box::pin(async { true }))),
        install_bundled_runtime: Some(Arc::new(move |_| {
            ic.fetch_add(1, Ordering::SeqCst);
            let rt_dir = ud_inst.join("design-board-runtime").join(&lock_inst);
            Box::pin(async move {
                BundledRuntimeInstallResult::Ok {
                    runtime_dir: rt_dir,
                    vite_entry: PathBuf::from("/rt/node_modules/vite/dist/node/index.js"),
                    react_plugin_entry: PathBuf::from("/rt/node_modules/@vitejs/plugin-react/dist/index.js"),
                    node_modules_dir: PathBuf::from("/rt/node_modules"),
                }
            })
        })),
        verify_bundled_runtime_ready: Some(Arc::new(move |_, _, _| {
            let flip = vflip.load(Ordering::SeqCst);
            Box::pin(async move {
                if flip {
                    BundledRuntimeReadyResult::NotReady
                } else {
                    BundledRuntimeReadyResult::Ready(BundledRuntimeReadyInfo {
                        vite_entry: PathBuf::from("/rt/node_modules/vite/dist/node/index.js"),
                        react_plugin_entry: PathBuf::from("/rt/node_modules/@vitejs/plugin-react/dist/index.js"),
                        node_modules_dir: PathBuf::from("/rt/node_modules"),
                    })
                }
            })
        })),
        cancel_runtime_installs: None,
        is_packaged: false,
        records,
        choose_port: Arc::new(|_, _| Box::pin(async { 5174 })),
        consent,
        views: Arc::new(FakeViews {
            visible_count: Arc::new(AtomicUsize::new(1)),
            listener: Arc::new(Mutex::new(None)),
        }),
        workspace: Arc::new(move |_| {
            let path = ws_lu.clone();
            Box::pin(async move {
                Some(DesignBoardWorkspace { id: "ws-1".to_owned(), path, permission: WorkspacePermission::Full })
            })
        }),
        gate: Arc::new(FakeGate { signal: Arc::new(Mutex::new(CancellationToken::new())) }),
        recovery_ready: Arc::new(|| Box::pin(async { true })),
        launch_env: Arc::new(|| BoardLaunchEnv {
            env: BTreeMap::from([("PATH".to_owned(), "/usr/bin".to_owned())]),
            provider_keys: Vec::new(),
        }),
        user_data_dir: Arc::new(move || ud_srv.clone()),
        runner_path: Arc::new(|| PathBuf::from("/app/build/main/design-board-runner.mjs")),
        enabled: Some(Arc::new(|| true)),
        platform: "darwin".to_owned(),
        now: None,
        timers: None,
        clear_toolchain_cache: None,
    });

    let (owner, _) = FakeOwner::desktop();

    // 1) Even with stored consent (installShown: true + matching fp), needsInstall: true MUST prompt with reason: "install"!
    let declined = server
        .start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner.clone()),
            signal: None,
        })
        .await;
    assert_eq!(declined.problem, Some(DesignAppProblem::ConsentDeclined));
    {
        let reqs = consent_requests.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].reason, BoardConsentReason::Install);
        assert_eq!(reqs[0].runtime, DesignBoardRuntime::BundledVite);
        assert_eq!(reqs[0].install_command.as_deref(), Some(BUNDLED_RUNTIME_INSTALL_COMMAND));
        assert_eq!(reqs[0].packages.as_ref(), Some(&fake_spec.packages));
    }
    assert_eq!(install_calls.load(Ordering::SeqCst), 0, "installer must NOT run when consent is declined");

    // 2) Allowing installs and spawns with mode: "bundled-vite" + shimsDir + reactPluginEntry + runtimeNodeModulesDir
    *consent_answer.lock().unwrap() = BoardConsentResult::Allow;
    let running = server
        .start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner.clone()),
            signal: None,
        })
        .await;
    assert_eq!(running.phase, DesignAppPhase::Running);
    assert_eq!(running.runtime, DesignBoardRuntime::BundledVite);
    assert_eq!(install_calls.load(Ordering::SeqCst), 1);
    let cfg = jobs.last_config_json.lock().unwrap().clone().unwrap();
    assert_eq!(cfg["mode"], "bundled-vite");
    assert_eq!(cfg["shimsDir"], fake_spec.shims_dir.to_string_lossy().as_ref());
    assert_eq!(cfg["reactPluginEntry"], "/rt/node_modules/@vitejs/plugin-react/dist/index.js");
    assert_eq!(cfg["runtimeNodeModulesDir"], "/rt/node_modules");

    let _stopped = server.stop("ws-1", ".").await;

    // 3) M1 readiness flip: runtime reported ready before card (so card skipped), then verify returns NotReady -> Interrupted, NEVER install!
    runtime_needs_install.store(false, Ordering::SeqCst);
    verify_flip_not_ready.store(true, Ordering::SeqCst);
    let flipped = server
        .start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner),
            signal: None,
        })
        .await;
    assert_eq!(flipped.problem, Some(DesignAppProblem::Interrupted));
    assert_eq!(
        install_calls.load(Ordering::SeqCst),
        1,
        "readiness flip without installCommand card must never run installer"
    );

    server.dispose();
}

#[tokio::test]
async fn c2_stop_right_after_start_cancels_queued_start_before_consent_or_job() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let user_data = tmp.path().join("userData");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&user_data).unwrap();

    let ud_rec = user_data.clone();
    let records = DesignAppRecords::new(move || ud_rec.join("design-app-records.json"));
    let now = Arc::new(AtomicU64::new(1000));
    let jobs =
        FakeJobs::new(Arc::clone(&now), "AIDEN_BOARD_READY {\"origin\":\"http://127.0.0.1:5174\",\"port\":5174}\n");
    let consent_calls = Arc::new(AtomicUsize::new(0));
    let consent = Arc::new(FakeConsent {
        calls: Arc::clone(&consent_calls),
        requests: Arc::new(Mutex::new(Vec::new())),
        answer: Arc::new(Mutex::new(BoardConsentResult::Allow)),
    });

    let ws_fp = ws.clone();
    let ws_lu = ws.clone();
    let ud_srv = user_data.clone();
    let server = create_design_board_servers(DesignBoardServersDeps {
        jobs: jobs.clone(),
        on_job_change: Arc::new(|_| Box::new(|| {})),
        detect: Arc::new(|_| Box::pin(async { vec![detected_vite_app()] })),
        resolve_runtime: Arc::new(|_, _| Box::pin(async { valid_app_vite_runtime() })),
        fingerprint: Arc::new(move |_, _, _| {
            let app = ws_fp.clone();
            Box::pin(async move {
                BoardSurfaceResult::Ok(BoardSurfaceRead {
                    fingerprint: "fp-1".to_owned(),
                    launch_files: vec!["vite.config.ts".to_owned()],
                    package_name: Some("demo".to_owned()),
                    dirs: BoardSurfaceDirs { app, ids: BoardSurfaceDirIds { app: "1:1".to_owned() } },
                })
            })
        }),
        discover_setup: Arc::new(|_, _| Box::pin(async { BoardSetupInfo::default() })),
        dirs_unchanged: Some(Arc::new(|_| Box::pin(async { true }))),
        install_bundled_runtime: None,
        verify_bundled_runtime_ready: None,
        cancel_runtime_installs: None,
        is_packaged: false,
        records,
        choose_port: Arc::new(|_, _| Box::pin(async { 5174 })),
        consent,
        views: Arc::new(FakeViews {
            visible_count: Arc::new(AtomicUsize::new(1)),
            listener: Arc::new(Mutex::new(None)),
        }),
        workspace: Arc::new(move |_| {
            let path = ws_lu.clone();
            Box::pin(async move {
                Some(DesignBoardWorkspace { id: "ws-1".to_owned(), path, permission: WorkspacePermission::Full })
            })
        }),
        gate: Arc::new(FakeGate { signal: Arc::new(Mutex::new(CancellationToken::new())) }),
        recovery_ready: Arc::new(|| Box::pin(async { true })),
        launch_env: Arc::new(|| BoardLaunchEnv {
            env: BTreeMap::from([("PATH".to_owned(), "/usr/bin".to_owned())]),
            provider_keys: Vec::new(),
        }),
        user_data_dir: Arc::new(move || ud_srv.clone()),
        runner_path: Arc::new(|| PathBuf::from("/app/build/main/design-board-runner.mjs")),
        enabled: Some(Arc::new(|| true)),
        platform: "darwin".to_owned(),
        now: None,
        timers: None,
        clear_toolchain_cache: None,
    });

    let (owner, _) = FakeOwner::desktop();
    let (start_res, stop_res) = tokio::join!(
        server.start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(owner),
            signal: None,
        }),
        server.stop("ws-1", "."),
    );
    assert_eq!(start_res.phase, DesignAppPhase::Stopped, "queued start must be cancelled by immediate stop");
    assert_eq!(stop_res.phase, DesignAppPhase::Stopped);
    assert_eq!(consent_calls.load(Ordering::SeqCst), 0, "consent must never run after immediate stop");
    assert_eq!(jobs.start_calls.load(Ordering::SeqCst), 0, "job must never spawn after immediate stop");
    server.dispose();
}

#[tokio::test]
async fn c3_one_unreadable_board_row_does_not_erase_valid_consents_or_app_records() {
    let tmp = tempfile::tempdir().unwrap();
    let records_file = tmp.path().join("design-app-records.json");
    std::fs::write(
        &records_file,
        serde_json::json!({
            "version": 1,
            "workspaces": {
                "ws-valid": {
                    "at": 1000,
                    "consents": {
                        ".": { "fingerprint": "app-fp", "script": "dev", "installShown": false, "at": 1000 }
                    },
                    "installs": {
                        ".": { "state": "done", "manager": "npm", "lockHash": "abc123", "at": 1000 }
                    },
                    "ports": {
                        ".": { "port": 3000, "at": 1000 }
                    },
                    "attaches": {
                        ".": { "origin": "http://127.0.0.1:3000", "configUrl": "http://localhost:3000", "workspaceReal": "/ws", "at": 1000 }
                    },
                    "boards": {
                        ".": { "fingerprint": "board-fp-good", "runtime": "app-vite", "installShown": false, "at": 1000 },
                        "apps/corrupt": { "fingerprint": "board-fp-bad", "runtime": "unknown-future-runtime", "installShown": false, "at": 1000 }
                    },
                    "boardPorts": {}
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let rf = records_file.clone();
    let records = DesignAppRecords::new(move || rf.clone());
    let valid_board = records.board_consent_of("ws-valid", ".").await;
    assert_eq!(valid_board.as_ref().map(|r| r.fingerprint.as_str()), Some("board-fp-good"));
    assert_eq!(records.board_consent_of("ws-valid", "apps/corrupt").await, None);

    // Updating board port must preserve valid board consent AND all app server records.
    records.set_board_port("ws-valid", ".", 5174).await.unwrap();
    assert_eq!(records.board_port_of("ws-valid", ".").await, Some(5174));
    assert_eq!(
        records.board_consent_of("ws-valid", ".").await.map(|r| r.fingerprint),
        Some("board-fp-good".to_owned())
    );
    assert_eq!(records.consent_of("ws-valid", ".").await.map(|r| r.fingerprint), Some("app-fp".to_owned()));
    assert!(records.install_of("ws-valid", ".").await.is_some());
    assert_eq!(records.port_of("ws-valid", ".").await, Some(3000));
    assert!(records.attach_of("ws-valid", ".").await.is_some());
}

#[tokio::test]
async fn c6_launch_errors_propagated_and_config_created_with_0600() {
    use std::os::unix::fs::PermissionsExt;

    // 1) Cache dir creation failure refuses cleanly and never spawns a job without config.
    let h = LifecycleHarness::new(true, None).await;
    std::fs::write(h.user_data.join("design-board-cache"), "not-a-directory").unwrap();
    let failed = h
        .server
        .start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(h.owner.clone()),
            signal: None,
        })
        .await;
    assert_eq!(failed.problem, Some(DesignAppProblem::Unavailable));
    assert_eq!(h.jobs.start_calls.load(Ordering::SeqCst), 0, "runner must not launch without config");
    h.server.dispose();

    // 2) Normal start writes board config file with mode 0600.
    let h2 = LifecycleHarness::new(true, None).await;
    *h2.jobs.next_tail.lock().unwrap() =
        "AIDEN_BOARD_READY {\"origin\":\"http://127.0.0.1:5174\",\"port\":5174}\n".to_owned();
    let running = h2
        .server
        .start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(h2.owner.clone()),
            signal: None,
        })
        .await;
    assert_eq!(running.phase, DesignAppPhase::Running);
    let cache_dir = aiden_design_canvas::components::board_server_main::app_board_cache_dir(&h2.user_data, "ws-1", ".");
    let cfg_entry = std::fs::read_dir(&cache_dir)
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("board-config-"))
        .expect("board config file must exist while running");
    let mode = std::fs::metadata(cfg_entry.path()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "board config file must have mode 0600");
    h2.server.dispose();
}

#[tokio::test]
async fn c7_snapshot_preserves_insertion_order_and_stop_after_forget_does_not_recreate() {
    let h = LifecycleHarness::new(false, None).await;
    // Touch 3 app roots in non-alphabetical order (will refuse as not-web for apps/z, apps/a, apps/m).
    for root in ["apps/z", "apps/a", "apps/m"] {
        let _ = h
            .server
            .start(BoardStartInput {
                chat_id: "c1".to_owned(),
                workspace_id: "ws-1".to_owned(),
                app_root: root.to_owned(),
                by: DesignStartedBy::Person,
                owner: Some(h.owner.clone()),
                signal: None,
            })
            .await;
    }
    let snap = h.server.snapshot("ws-1").await;
    let roots: Vec<&str> = snap.boards.iter().map(|b| b.app_root.as_str()).collect();
    assert_eq!(roots, vec!["apps/z", "apps/a", "apps/m"], "snapshot must preserve deterministic insertion order");

    h.server.forget_workspace("ws-1").await;
    assert!(h.server.snapshot("ws-1").await.boards.is_empty());

    // Calling stop after forget must NOT recreate the board entry.
    let stopped = h.server.stop("ws-1", "apps/z").await;
    assert_eq!(stopped.phase, DesignAppPhase::Stopped);
    assert_eq!(h.server.status_of("ws-1", "apps/z"), None);
    assert!(h.server.snapshot("ws-1").await.boards.is_empty());
    h.server.dispose();
}

/// CM1: two separate `DesignAppRecords::new` instances targeting the same file serialize writes
/// via the process-wide path lock and never lose concurrent updates.
#[tokio::test]
async fn cm1_two_records_instances_on_same_path_serialize_concurrent_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let file_path = tmp.path().join("design-app-records.json");
    let path_a = file_path.clone();
    let path_b = file_path.clone();
    let rec_a = DesignAppRecords::new(move || path_a.clone());
    let rec_b = DesignAppRecords::new(move || path_b.clone());

    let mut handles = Vec::new();
    for i in 0..8usize {
        let a = rec_a.clone();
        let b = rec_b.clone();
        handles.push(tokio::spawn(async move {
            let root = format!("apps/a-{i}");
            a.set_port("ws-shared", &root, 5000 + i as u16).await.unwrap();
        }));
        handles.push(tokio::spawn(async move {
            let root = format!("apps/b-{i}");
            b.set_board_port("ws-shared", &root, 6000 + i as u16).await.unwrap();
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    for i in 0..8usize {
        assert_eq!(rec_a.port_of("ws-shared", &format!("apps/a-{i}")).await, Some(5000 + i as u16));
        assert_eq!(rec_b.board_port_of("ws-shared", &format!("apps/b-{i}")).await, Some(6000 + i as u16));
    }
}

/// Starts a board whose first `lost` runs find their port taken; what start answered, the jobs it
/// launched and how often a port was picked.
async fn start_after_lost_ports(
    lost: usize,
) -> (aiden_design_canvas::components::common::DesignBoardStatus, usize, usize) {
    let picks = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&picks);
    let choose: ChoosePortOpt = Some(Arc::new(move |_, _| {
        let pick = counted.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { 5174 + u16::try_from(pick).unwrap() })
    }));
    let h = LifecycleHarness::new(true, choose).await;
    let (records, runs) = (Arc::clone(&h.jobs.records), AtomicUsize::new(0));
    *h.jobs.on_started.lock().unwrap() = Some(Box::new(move |id| {
        let run = runs.fetch_add(1, Ordering::SeqCst);
        let port = 5174 + run;
        let mut records = records.lock().unwrap();
        let record = records.get_mut(&id).unwrap();
        if run < lost {
            record.tail = format!("Error: Port {port} is already in use\n");
            record.view.state = DesignJobState::Exited;
            record.view.exit_code = Some(1);
        } else {
            record.tail = format!("AIDEN_BOARD_READY {{\"origin\":\"http://127.0.0.1:{port}\",\"port\":{port}}}\n");
        }
    }));
    let start = h.server.start(BoardStartInput {
        chat_id: "c1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        app_root: ".".to_owned(),
        by: DesignStartedBy::Person,
        owner: Some(h.owner.clone()),
        signal: None,
    });
    let status = tokio::time::timeout(Duration::from_secs(20), start).await.expect("start answers");
    h.server.dispose();
    (status, h.jobs.start_calls.load(Ordering::SeqCst), picks.load(Ordering::SeqCst))
}

#[tokio::test]
async fn a_board_that_loses_its_port_picks_another_and_runs_there() {
    let (status, jobs, picks) = start_after_lost_ports(1).await;
    assert_eq!((status.phase, status.port, jobs, picks), (DesignAppPhase::Running, Some(5175), 2, 2));
}

#[tokio::test]
async fn a_board_that_keeps_losing_its_port_ends_crashed_with_its_output() {
    let (status, jobs, picks) = start_after_lost_ports(usize::MAX).await;
    assert_eq!((status.phase, jobs, picks), (DesignAppPhase::Crashed, 4, 4));
    assert_eq!(status.exit_code, Some(Some(1)));
    assert!(status.tail.is_some_and(|tail| tail.contains("Port 5177 is already in use")));
}
