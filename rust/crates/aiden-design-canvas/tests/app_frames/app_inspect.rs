//! port-of: main/services/design-canvas/app-frames/app-inspect.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::FakeClock;
use aiden_design_canvas::app_frames::app_export_core::{
    APP_EXPORT_DARK_SCRIPT, APP_EXPORT_SETTLE_SCRIPT, AppExportError, COMPONENT_SNAPSHOT_READY_SCRIPT,
    ExportBluetoothEvent, ExportContents, ExportNavigationEvent, ExportRegistry, ExportWindowOpenAction,
    SnapshotNativeImage, SnapshotResizeOptions, SnapshotSize,
};
use aiden_design_canvas::app_frames::app_frame_registry::{AppFrameRegistry, AppFrameRegistryOptions};
use aiden_design_canvas::app_frames::app_inspect::{
    AppDraftTokens, AppInspectFrameRequest, AppInspectSlotError, AppInspectWindow, AppInspectWindowDeps,
    AppLoadRequest, CaptureRect, DesignInspectError, DesignInspectOutcome, DraftRoutesResult, DraftTokensDeps,
    DraftTokensOutcome, RunDesignInspectDeps, RunDesignInspectInput, acquire_app_inspect_slot, app_draft_tokens_script,
    app_inspect_queued_workspaces, inspect_app_frame, parse_app_draft_tokens, read_app_tokens_for_draft,
    run_design_inspect,
};
use aiden_design_canvas::app_frames::app_inspect_core::{AppInspectPictureError, AppInspectTarget, PixelSize};
use aiden_design_canvas::app_frames::element_source::ResolvedElementSource;
use aiden_design_canvas::app_frames::running_app_origin::{
    AppOriginOwner, BoardOriginOwner, BoardServerTag, RunningAppProvider, RunningAppServers, RunningBoardProvider,
};
use aiden_design_canvas::app_frames::support::{
    AbortController, BoxFuture, DesignBoardRuntime, DesignBoardSnapshot, DesignBoardStatus, NoopTimerHandle,
    TimerHandle, TimerScheduler,
};
use aiden_design_canvas::canvas_store::zoom_gate::DesignZoomGate;
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget,
};
use aiden_design_core::design_tokens::{DesignMdTokenWire, TokenSource};
use aiden_design_core::schema::{DesignColorScheme, DesignFrame, DesignFrameKind};
use aiden_json::Value;
use tokio::sync::Notify;

const ORIGIN: &str = "http://127.0.0.1:4173";
const BOARD_ORIGIN: &str = "http://127.0.0.1:5200";

#[derive(Default)]
struct NoopExportContents;
impl ExportContents for NoopExportContents {
    fn on_did_navigate(&self, _: Arc<dyn Fn() + Send + Sync>) {}
    fn on_will_navigate(&self, _: Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>) {}
    fn on_will_redirect(&self, _: Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>) {}
    fn on_will_frame_navigate(&self, _: Arc<dyn Fn(&mut ExportNavigationEvent) + Send + Sync>) {}
    fn on_select_bluetooth_device(&self, _: Arc<dyn Fn(&mut ExportBluetoothEvent) + Send + Sync>) {}
    fn set_zoom_factor(&self, _: f64) {}
    fn set_window_open_handler(&self, _: Arc<dyn Fn() -> ExportWindowOpenAction + Send + Sync>) {}
    fn set_webrtc_ip_handling_policy(&self, _: &'static str) {}
}

struct StubImage {
    width: u32,
    height: u32,
}

impl SnapshotNativeImage for StubImage {
    fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
    fn get_size(&self) -> SnapshotSize {
        SnapshotSize { width: self.width, height: self.height }
    }
    fn resize(&self, opts: SnapshotResizeOptions) -> Arc<dyn SnapshotNativeImage> {
        Arc::new(Self { width: opts.width, height: opts.height })
    }
    fn to_png(&self) -> Vec<u8> {
        vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]
    }
}

struct FakeWindow {
    id: i64,
    destroyed: AtomicBool,
    loaded_urls: Mutex<Vec<String>>,
    log: Mutex<Vec<String>>,
    probe_reply: String,
    card_mounted: bool,
    content_size: Option<(i64, i64)>,
    capture_sequence: Mutex<Vec<SnapshotSize>>,
    hang_load: bool,
    hang_capture: Option<(Arc<Notify>, Arc<Notify>)>,
}

impl FakeWindow {
    fn new(id: i64, probe_reply: &str) -> Arc<Self> {
        Arc::new(Self {
            id,
            destroyed: AtomicBool::new(false),
            loaded_urls: Mutex::new(Vec::new()),
            log: Mutex::new(Vec::new()),
            probe_reply: probe_reply.to_owned(),
            card_mounted: true,
            content_size: None,
            capture_sequence: Mutex::new(vec![SnapshotSize { width: 1280, height: 800 }]),
            hang_load: false,
            hang_capture: None,
        })
    }
}

impl AppInspectWindow for FakeWindow {
    fn contents_id(&self) -> i64 {
        self.id
    }
    fn export_contents(&self) -> Arc<dyn ExportContents> {
        Arc::new(NoopExportContents)
    }
    fn load_url(&self, url: String) -> BoxFuture<'static, Result<(), String>> {
        self.loaded_urls.lock().unwrap().push(url);
        self.log.lock().unwrap().push("load".to_owned());
        if self.hang_load {
            return Box::pin(async { std::future::pending::<Result<(), String>>().await });
        }
        Box::pin(async { Ok(()) })
    }
    fn execute_javascript(&self, code: String, _user_gesture: bool) -> BoxFuture<'static, Result<Value, String>> {
        if code == APP_EXPORT_DARK_SCRIPT {
            self.log.lock().unwrap().push("dark".to_owned());
            return Box::pin(async { Ok(Value::Null) });
        }
        if code == APP_EXPORT_SETTLE_SCRIPT {
            self.log.lock().unwrap().push("settle".to_owned());
            return Box::pin(async { Ok(Value::Null) });
        }
        if code == COMPONENT_SNAPSHOT_READY_SCRIPT {
            self.log.lock().unwrap().push("ready-check".to_owned());
            let m = self.card_mounted;
            return Box::pin(async move { Ok(Value::Bool(m)) });
        }
        self.log.lock().unwrap().push("probe".to_owned());
        let reply = self.probe_reply.clone();
        Box::pin(async move { Ok(Value::from(reply)) })
    }
    fn capture_page(
        &self,
        _rect: CaptureRect,
        _stay_hidden: bool,
    ) -> Option<BoxFuture<'static, Result<Arc<dyn SnapshotNativeImage>, String>>> {
        self.log.lock().unwrap().push("capture".to_owned());
        if let Some((ref entered, ref gate)) = self.hang_capture {
            let e = Arc::clone(entered);
            let g = Arc::clone(gate);
            return Some(Box::pin(async move {
                e.notify_one();
                g.notified().await;
                Ok(Arc::new(StubImage { width: 1280, height: 800 }) as Arc<dyn SnapshotNativeImage>)
            }));
        }
        let mut seq = self.capture_sequence.lock().unwrap();
        let sz = if seq.len() > 1 {
            seq.remove(0)
        } else {
            seq.first().copied().unwrap_or(SnapshotSize { width: 0, height: 0 })
        };
        Some(Box::pin(async move {
            Ok(Arc::new(StubImage { width: sz.width, height: sz.height }) as Arc<dyn SnapshotNativeImage>)
        }))
    }
    fn set_content_size(&self, _w: i64, _h: i64) {
        self.log.lock().unwrap().push("setContentSize".to_owned());
    }
    fn get_content_size(&self) -> Option<(i64, i64)> {
        self.content_size
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    fn destroy(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
    }
}

struct ManualScheduler {
    cbs: Mutex<Vec<Box<dyn FnOnce() + Send + 'static>>>,
}
impl ManualScheduler {
    fn new() -> Arc<Self> {
        Arc::new(Self { cbs: Mutex::new(Vec::new()) })
    }
    fn fire_all(&self) {
        for cb in std::mem::take(&mut *self.cbs.lock().unwrap()) {
            cb();
        }
    }
}
impl TimerScheduler for ManualScheduler {
    fn schedule(&self, callback: Box<dyn FnOnce() + Send + 'static>, _ms: u64) -> Box<dyn TimerHandle> {
        self.cbs.lock().unwrap().push(callback);
        Box::new(NoopTimerHandle)
    }
}

struct LiveApps {
    running: AtomicBool,
    origin: String,
    stall_snapshot: Option<Arc<Notify>>,
    last_ws: Mutex<String>,
}
impl LiveApps {
    fn new(running: bool, origin: &str) -> Self {
        Self {
            running: AtomicBool::new(running),
            origin: origin.to_owned(),
            stall_snapshot: None,
            last_ws: Mutex::new("ws-inspect".to_owned()),
        }
    }
}
impl RunningAppProvider for LiveApps {
    fn snapshot<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, DesignAppsSnapshot> {
        let running = self.running.load(Ordering::SeqCst);
        let origin = self.origin.clone();
        let ws = workspace_id.to_owned();
        *self.last_ws.lock().unwrap() = ws.clone();
        let stall = self.stall_snapshot.clone();
        Box::pin(async move {
            if let Some(n) = stall {
                n.notified().await;
            }
            DesignAppsSnapshot {
                workspace_id: ws.clone(),
                target: DesignAppsTarget::Single,
                apps: vec![DesignAppStatus {
                    workspace_id: ws,
                    app_root: "web".to_owned(),
                    source: DesignAppSource::Started,
                    url: None,
                    framework: None,
                    framework_label: "Vite".to_owned(),
                    manager: None,
                    script: None,
                    phase: if running { DesignAppPhase::Running } else { DesignAppPhase::Stopped },
                    since: 1,
                    origin: running.then_some(origin),
                    port: Some(4173),
                    started_by: None,
                    exit_code: None,
                    signal: None,
                    tail: None,
                    problem: None,
                    mock: None,
                    revision: 1,
                }],
                candidates: Vec::new(),
                chosen: Vec::new(),
            }
        })
    }
    fn app_for_origin(&self, origin: &str) -> Option<AppOriginOwner> {
        if self.running.load(Ordering::SeqCst) && origin == self.origin {
            Some(AppOriginOwner { workspace_id: self.last_ws.lock().unwrap().clone(), app_root: "web".to_owned() })
        } else {
            None
        }
    }
}

struct LiveBoards {
    running: AtomicBool,
    ws_id: String,
}
impl RunningBoardProvider for LiveBoards {
    fn snapshot<'a>(&'a self, _ws: &'a str) -> BoxFuture<'a, DesignBoardSnapshot> {
        let running = self.running.load(Ordering::SeqCst);
        let ws = self.ws_id.clone();
        Box::pin(async move {
            DesignBoardSnapshot {
                workspace_id: ws.clone(),
                boards: vec![DesignBoardStatus {
                    workspace_id: ws,
                    app_root: "web".to_owned(),
                    framework: None,
                    framework_label: Some("Vite".to_owned()),
                    phase: if running { DesignAppPhase::Running } else { DesignAppPhase::Stopped },
                    since: 1,
                    origin: running.then(|| BOARD_ORIGIN.to_owned()),
                    port: Some(5200),
                    started_by: None,
                    exit_code: None,
                    signal: None,
                    tail: None,
                    problem: None,
                    runtime: DesignBoardRuntime::BundledVite,
                    revision: 1,
                }],
            }
        })
    }
    fn board_for_origin(&self, origin: &str) -> Option<BoardOriginOwner> {
        if self.running.load(Ordering::SeqCst) && origin == BOARD_ORIGIN {
            Some(BoardOriginOwner {
                workspace_id: self.ws_id.clone(),
                app_root: "web".to_owned(),
                server: BoardServerTag::Board,
            })
        } else {
            None
        }
    }
}

fn sample_probe_json(with_tokens: bool) -> String {
    let mut obj = serde_json::json!({
        "matched": 1,
        "elements": [{
            "selector": "#title", "tag": "h1", "text": "Pricing",
            "rect": { "x": 0, "y": 0, "w": 200, "h": 40 },
            "values": { "width": 200, "height": 40, "padding": ["16px", "0px", "0px", "0px"] },
            "crumbs": ["body", "h1#title"],
            "steps": { "parent": false, "child": false, "previous": false, "next": false },
            "source": { "component": "Pricing", "owners": [], "path": "src/Pricing.tsx", "line": 7 },
            "ownText": true
        }]
    });
    if with_tokens {
        obj.as_object_mut().unwrap().insert(
            "tokens".to_owned(),
            serde_json::json!({
                "rootFontSize": 16,
                "vars": [{ "name": "--spacing-md", "value": "16px" }],
                "truncated": false
            }),
        );
    }
    obj.to_string()
}

fn make_frame(kind: DesignFrameKind) -> DesignFrame {
    let mut f = DesignFrame::new("f1", kind, "Pricing", "p1");
    f.w = 1280.0;
    f.h = 800.0;
    f.app_root = Some("web".to_owned());
    f.route = Some("/pricing".to_owned());
    f.component_file = (kind == DesignFrameKind::Component).then(|| "src/Card.tsx".to_owned());
    f.export_name = (kind == DesignFrameKind::Component).then(|| "Card".to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.color_scheme = Some(DesignColorScheme::Light);
    f
}

fn win_deps(win: Arc<FakeWindow>) -> AppInspectWindowDeps {
    AppInspectWindowDeps {
        create_window: Arc::new(move |_| win.clone() as Arc<dyn AppInspectWindow>),
        zoom_gate: Some(Arc::new(DesignZoomGate::new())),
        timeout_ms: Some(5000),
        quiet_ms: Some(0),
        schedule: None,
        picture_retry_delay_ms: Some(1),
        picture_max_bytes: None,
        clock: None,
    }
}

/// ts: two calls from two chats in one workspace run one after the other; another workspace isn't held up
#[tokio::test]
async fn slot_serializes_same_workspace_and_allows_other_workspace() {
    let g1 = acquire_app_inspect_slot("ws-serial-a", None, None, None).await.unwrap();
    let g_other = acquire_app_inspect_slot("ws-serial-b", None, None, None).await.unwrap();
    g_other.release();

    let entered = Arc::new(AtomicBool::new(false));
    let entered_c = Arc::clone(&entered);
    let waiter = tokio::spawn(async move {
        let g2 = acquire_app_inspect_slot("ws-serial-a", None, None, None).await.unwrap();
        entered_c.store(true, Ordering::SeqCst);
        g2.release();
    });
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    assert!(!entered.load(Ordering::SeqCst), "second call waits for first");
    g1.release();
    waiter.await.unwrap();
    assert!(entered.load(Ordering::SeqCst));
}

/// ts: an abort while waiting leaves the queue at once, and the call after it still gets its turn
#[tokio::test]
async fn abort_while_waiting_leaves_queue_and_passes_turn() {
    let g1 = acquire_app_inspect_slot("ws-abort-q", None, None, None).await.unwrap();
    let ctrl = AbortController::new();
    let sig = ctrl.signal();
    let t2 = tokio::spawn(async move { acquire_app_inspect_slot("ws-abort-q", Some(&sig), None, None).await });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let t3 = tokio::spawn(async move { acquire_app_inspect_slot("ws-abort-q", None, None, None).await });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;

    ctrl.abort();
    assert!(matches!(t2.await.unwrap(), Err(AppInspectSlotError::Aborted)));
    g1.release();
    let g3 = t3.await.unwrap().expect("third call still gets its turn");
    g3.release();
}

/// ts: a wait past 30 s answers busy
#[tokio::test]
async fn wait_past_30s_answers_busy() {
    let g1 = acquire_app_inspect_slot("ws-busy-30s", None, None, None).await.unwrap();
    let sched = ManualScheduler::new();
    let sched_c = Arc::clone(&sched);
    let waiter = tokio::spawn(async move { acquire_app_inspect_slot("ws-busy-30s", None, Some(sched_c), None).await });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    sched.fire_all();
    assert!(matches!(waiter.await.unwrap(), Err(AppInspectSlotError::Busy)));
    g1.release();
}

/// ts: an abort during the quiet-network wait stops its loop and closes the window with no timer left running
#[tokio::test]
async fn abort_during_quiet_network_closes_window() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let win = FakeWindow::new(40, &sample_probe_json(false));
    let mut deps = win_deps(win.clone());
    deps.quiet_ms = Some(60_000);
    let ctrl = AbortController::new();
    let ctrl_c = ctrl.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        ctrl_c.abort();
    });
    let res = inspect_app_frame(
        &AppInspectFrameRequest {
            load: AppLoadRequest {
                url: format!("{ORIGIN}/"),
                origin: ORIGIN.to_owned(),
                width: 1280,
                height: 800,
                color_scheme: None,
            },
            target: AppInspectTarget::Selector("h1".to_owned()),
            limit: 1,
        },
        Some(reg),
        Some(&ctrl.signal()),
        &deps,
    )
    .await;
    assert!(matches!(res, Err(AppExportError::Aborted(_))));
    assert!(win.is_destroyed());
}

/// ts: a page that hits the 30 s cap answers not-settled
#[tokio::test]
async fn page_hitting_30s_cap_answers_not_settled() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let win = Arc::new(FakeWindow {
        id: 41,
        destroyed: AtomicBool::new(false),
        loaded_urls: Mutex::new(Vec::new()),
        log: Mutex::new(Vec::new()),
        probe_reply: String::new(),
        card_mounted: true,
        content_size: None,
        capture_sequence: Mutex::new(Vec::new()),
        hang_load: true,
        hang_capture: None,
    });
    let sched = ManualScheduler::new();
    let sched_f = Arc::clone(&sched);
    let mut deps = win_deps(win.clone());
    deps.schedule = Some(sched);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        sched_f.fire_all();
    });

    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None };
    let out = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-page_hitting_30s_cap_answers_not_settled".to_owned(),
            workspace_root: "/tmp".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: Some(AppInspectTarget::Selector("h1".to_owned())),
            limit: 1,
            picture: false,
            signal: None,
        },
        RunDesignInspectDeps {
            servers,
            clear_settled: None,
            registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
            inspect_window: deps,
            resolve_source: None,
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    assert_eq!(out, DesignInspectOutcome::Err(DesignInspectError::NotSettled));
    assert!(win.is_destroyed());
}

/// ts: a fresh load of the frame's route, after its origin's workers are cleared, with each source resolved by main
#[tokio::test]
async fn fresh_load_clears_workers_and_resolves_sources() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let win = FakeWindow::new(42, &sample_probe_json(false));
    let cleared = Arc::new(Mutex::new(Vec::<String>::new()));
    let cleared_c = Arc::clone(&cleared);

    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None };
    let out = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-fresh_load_clears_workers_and_resolves_sources".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: Some(AppInspectTarget::Selector("#title".to_owned())),
            limit: 1,
            picture: false,
            signal: None,
        },
        RunDesignInspectDeps {
            servers,
            clear_settled: Some(Arc::new(move |o| {
                cleared_c.lock().unwrap().push(o);
                Box::pin(async { Ok(()) })
            })),
            registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
            inspect_window: win_deps(win.clone()),
            resolve_source: Some(Arc::new(|_ws, req| {
                Box::pin(
                    async move { Some(ResolvedElementSource { path: format!("web/{}", req.path), line: req.line }) },
                )
            })),
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    assert_eq!(*cleared.lock().unwrap(), vec![ORIGIN.to_owned()]);
    assert_eq!(*win.loaded_urls.lock().unwrap(), vec![format!("{ORIGIN}/pricing")]);
    match out {
        DesignInspectOutcome::Ok(res) => {
            assert_eq!(res.matched, 1);
            assert_eq!(
                res.elements[0].resolved,
                Some(ResolvedElementSource { path: "web/src/Pricing.tsx".to_owned(), line: Some(7) })
            );
        }
        other => panic!("expected Ok, got {other:?}"),
    }
}

/// ts: an app that isn't running refuses before any window opens
#[tokio::test]
async fn stopped_app_refuses_before_opening_window() {
    let opened = Arc::new(AtomicUsize::new(0));
    let opened_c = Arc::clone(&opened);
    let win = FakeWindow::new(43, "");
    let deps = AppInspectWindowDeps {
        create_window: Arc::new(move |_| {
            opened_c.fetch_add(1, Ordering::SeqCst);
            win.clone() as Arc<dyn AppInspectWindow>
        }),
        zoom_gate: None,
        timeout_ms: None,
        quiet_ms: Some(0),
        schedule: None,
        picture_retry_delay_ms: None,
        picture_max_bytes: None,
        clock: None,
    };
    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(false, ORIGIN)), boards: None };
    let out = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-stopped_app_refuses_before_opening_window".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: Some(AppInspectTarget::Selector("h1".to_owned())),
            limit: 1,
            picture: false,
            signal: None,
        },
        RunDesignInspectDeps {
            servers,
            clear_settled: None,
            registry: Arc::new(|| None),
            inspect_window: deps,
            resolve_source: None,
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    assert_eq!(out, DesignInspectOutcome::Err(DesignInspectError::AppNotRunning));
    assert_eq!(opened.load(Ordering::SeqCst), 0);
}

/// ts: a turn stopped while the inspect waits behind a 2× export rejects as an abort, not as a page that didn't load
#[tokio::test]
async fn abort_while_waiting_behind_2x_zoom_gate_returns_aborted() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let gate = Arc::new(DesignZoomGate::new());
    let lease_2x = gate.enter(2.0, None).await.unwrap();
    let ctrl = AbortController::new();
    let ctrl_c = ctrl.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        ctrl_c.abort();
    });

    let win = FakeWindow::new(44, &sample_probe_json(false));
    let mut wdeps = win_deps(win);
    wdeps.zoom_gate = Some(gate);

    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None };
    let out = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-abort_while_waiting_behind_2x_zoom_gate_returns_aborted".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: Some(AppInspectTarget::Selector("h1".to_owned())),
            limit: 1,
            picture: false,
            signal: Some(ctrl.signal()),
        },
        RunDesignInspectDeps {
            servers,
            clear_settled: None,
            registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
            inspect_window: wdeps,
            resolve_source: None,
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    assert_eq!(out, DesignInspectOutcome::Aborted);
    lease_2x.leave();
}

/// ts: a call that waited for its turn while the app stopped answers app-not-running and opens no window
#[tokio::test]
async fn app_stopping_while_waiting_for_slot_answers_not_running() {
    let slot_holder =
        acquire_app_inspect_slot("ws-app_stopping_while_waiting_for_slot_answers_not_running", None, None, None)
            .await
            .unwrap();
    let apps = Arc::new(LiveApps::new(true, ORIGIN));
    let apps_stop = Arc::clone(&apps);
    let opened = Arc::new(AtomicUsize::new(0));
    let opened_c = Arc::clone(&opened);
    let win = FakeWindow::new(45, "");
    let wdeps = AppInspectWindowDeps {
        create_window: Arc::new(move |_| {
            opened_c.fetch_add(1, Ordering::SeqCst);
            win.clone() as Arc<dyn AppInspectWindow>
        }),
        zoom_gate: None,
        timeout_ms: None,
        quiet_ms: Some(0),
        schedule: None,
        picture_retry_delay_ms: None,
        picture_max_bytes: None,
        clock: None,
    };
    let servers = RunningAppServers { apps, boards: None };
    let task = tokio::spawn(async move {
        run_design_inspect(
            RunDesignInspectInput {
                workspace_id: "ws-app_stopping_while_waiting_for_slot_answers_not_running".to_owned(),
                workspace_root: "/ws".to_owned(),
                frame: make_frame(DesignFrameKind::App),
                target: Some(AppInspectTarget::Selector("h1".to_owned())),
                limit: 1,
                picture: false,
                signal: None,
            },
            RunDesignInspectDeps {
                servers,
                clear_settled: None,
                registry: Arc::new(|| None),
                inspect_window: wdeps,
                resolve_source: None,
                design_md_tokens: None,
                slot_schedule: None,
                slot_wait_ms: None,
            },
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    apps_stop.running.store(false, Ordering::SeqCst);
    slot_holder.release();
    assert_eq!(task.await.unwrap(), DesignInspectOutcome::Err(DesignInspectError::AppNotRunning));
    assert_eq!(opened.load(Ordering::SeqCst), 0);
}

/// ts: 5a (S265): the frame's DESIGN.md and the page's variables make the answer's token set; no page tokens, no set
#[tokio::test]
async fn design_md_and_page_vars_build_token_set() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None };
    let with_tokens = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-design_md_and_page_vars_build_token_set".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: Some(AppInspectTarget::Selector("#title".to_owned())),
            limit: 1,
            picture: false,
            signal: None,
        },
        RunDesignInspectDeps {
            servers: servers.clone(),
            clear_settled: None,
            registry: {
                let r = Arc::clone(&reg);
                Arc::new(move || Some(r.clone() as Arc<dyn ExportRegistry>))
            },
            inspect_window: win_deps(FakeWindow::new(46, &sample_probe_json(true))),
            resolve_source: Some(Arc::new(|_, _| Box::pin(async { None }))),
            design_md_tokens: Some(Arc::new(|_, _, _| {
                Box::pin(async {
                    Some(vec![DesignMdTokenWire {
                        path: "colors.brand".to_owned(),
                        kind: "color".to_owned(),
                        value: "#0055ff".to_owned(),
                        parts: None,
                    }])
                })
            })),
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    let DesignInspectOutcome::Ok(ok1) = with_tokens else { panic!("expected ok") };
    let ts = ok1.token_set.expect("token set present");
    assert_eq!(ts.scales.color.source, TokenSource::DesignMd);
    assert_eq!(ts.scales.spacing.source, TokenSource::CssVars);

    let without_tokens = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-design_md_and_page_vars_build_token_set".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: Some(AppInspectTarget::Selector("#title".to_owned())),
            limit: 1,
            picture: false,
            signal: None,
        },
        RunDesignInspectDeps {
            servers,
            clear_settled: None,
            registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
            inspect_window: win_deps(FakeWindow::new(47, &sample_probe_json(false))),
            resolve_source: Some(Arc::new(|_, _| Box::pin(async { None }))),
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    let DesignInspectOutcome::Ok(ok2) = without_tokens else { panic!("expected ok") };
    assert!(ok2.token_set.is_none());
}

/// ts: readAppTokensForDraft loads / when it's a route, else the first concrete route, never /blog/[slug], and / when there is none; it parses the reply with 5a's rules
#[tokio::test]
async fn read_app_tokens_for_draft_picks_concrete_route_and_parses() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let tokens_json = r##"{"rootFontSize":16,"vars":[{"name":"--accent","value":"#112233"}],"truncated":false}"##;
    let cases = vec![
        (DraftRoutesResult::Routes(vec!["/blog/[slug]".to_owned(), "/".to_owned()]), "/"),
        (DraftRoutesResult::Routes(vec!["/blog/[slug]".to_owned(), "/pricing".to_owned()]), "/pricing"),
        (DraftRoutesResult::Routes(vec!["/blog/[slug]".to_owned()]), "/"),
        (DraftRoutesResult::Unavailable, "/"),
    ];
    for (routes, expected_route) in cases {
        let win = FakeWindow::new(50, tokens_json);
        let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None };
        let out = read_app_tokens_for_draft(
            DraftTokensDeps {
                servers,
                list_routes: Arc::new(move |_, _| {
                    let r = routes.clone();
                    Box::pin(async move { Ok(r) })
                }),
                clear_settled: None,
                registry: {
                    let r = Arc::clone(&reg);
                    Arc::new(move || Some(r.clone() as Arc<dyn ExportRegistry>))
                },
                inspect_window: win_deps(win.clone()),
                schedule: None,
                clock: None,
            },
            "ws-read_app_tokens_for_draft_picks_concrete_route_and_parses",
            "web",
            None,
        )
        .await;
        assert_eq!(*win.loaded_urls.lock().unwrap(), vec![format!("{ORIGIN}{expected_route}")]);
        match out {
            DraftTokensOutcome::Some(AppDraftTokens { vars, root_font_size }) => {
                assert_eq!(root_font_size, 16.0);
                assert_eq!(vars.len(), 1);
                assert_eq!(vars[0].name, "--accent");
            }
            other => panic!("expected Some, got {other:?}"),
        }
    }
}

/// ts: waiting 8 s for a running design_inspect leaves 2 s for the load, and the whole probe gives null at 10 s
#[tokio::test]
async fn draft_probe_splits_10s_deadline_across_slot_and_load() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let clock = Arc::new(FakeClock::new(1000));
    let holder = acquire_app_inspect_slot("ws-draft_probe_splits_10s_deadline_across_slot_and_load", None, None, None)
        .await
        .unwrap();
    let sched = ManualScheduler::new();
    let sched_f = Arc::clone(&sched);
    let win = Arc::new(FakeWindow {
        id: 51,
        destroyed: AtomicBool::new(false),
        loaded_urls: Mutex::new(Vec::new()),
        log: Mutex::new(Vec::new()),
        probe_reply: String::new(),
        card_mounted: true,
        content_size: None,
        capture_sequence: Mutex::new(Vec::new()),
        hang_load: true,
        hang_capture: None,
    });
    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None };
    let clock_c = Arc::clone(&clock);
    let task = tokio::spawn(async move {
        read_app_tokens_for_draft(
            DraftTokensDeps {
                servers,
                list_routes: Arc::new(|_, _| Box::pin(async { Ok(DraftRoutesResult::Routes(vec!["/".to_owned()])) })),
                clear_settled: None,
                registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
                inspect_window: win_deps(win),
                schedule: Some(sched),
                clock: Some(clock_c),
            },
            "ws-draft_probe_splits_10s_deadline_across_slot_and_load",
            "web",
            None,
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    clock.advance(8000);
    holder.release();
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    clock.advance(2000);
    sched_f.fire_all();
    assert_eq!(task.await.unwrap(), DraftTokensOutcome::None);
}

/// ts: design_inspect alone still waits up to 30 s for its slot
#[tokio::test]
async fn design_inspect_alone_waits_up_to_30s() {
    let ws = "ws-30s-default";
    let g1 = acquire_app_inspect_slot(ws, None, None, None).await.unwrap();
    let recorded_ms = Arc::new(Mutex::new(Vec::<u64>::new()));
    let rec_c = Arc::clone(&recorded_ms);
    struct RecordSched(Arc<Mutex<Vec<u64>>>);
    impl TimerScheduler for RecordSched {
        fn schedule(&self, _cb: Box<dyn FnOnce() + Send + 'static>, ms: u64) -> Box<dyn TimerHandle> {
            self.0.lock().unwrap().push(ms);
            Box::new(NoopTimerHandle)
        }
    }
    let waiter =
        tokio::spawn(async move { acquire_app_inspect_slot(ws, None, Some(Arc::new(RecordSched(rec_c))), None).await });
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    assert_eq!(*recorded_ms.lock().unwrap(), vec![30_000]);
    g1.release();
    let g2 = waiter.await.unwrap().unwrap();
    g2.release();
    let _ = app_inspect_queued_workspaces();
}

/// ts: an app that stopped while the probe waited for the slot isn't loaded, and clearSettled is called for its origin
#[tokio::test]
async fn draft_probe_rechecks_running_and_calls_clear_settled() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let apps = Arc::new(LiveApps::new(true, ORIGIN));
    let cleared = Arc::new(Mutex::new(Vec::<String>::new()));
    let cleared_c = Arc::clone(&cleared);
    let win = FakeWindow::new(52, r#"{"rootFontSize":16,"vars":[],"truncated":false}"#);

    let out = read_app_tokens_for_draft(
        DraftTokensDeps {
            servers: RunningAppServers { apps: apps.clone(), boards: None },
            list_routes: Arc::new(|_, _| Box::pin(async { Ok(DraftRoutesResult::Routes(vec!["/".to_owned()])) })),
            clear_settled: Some(Arc::new(move |o| {
                cleared_c.lock().unwrap().push(o);
                Box::pin(async { Ok(()) })
            })),
            registry: {
                let r = Arc::clone(&reg);
                Arc::new(move || Some(r.clone() as Arc<dyn ExportRegistry>))
            },
            inspect_window: win_deps(win.clone()),
            schedule: None,
            clock: None,
        },
        "ws-draft_probe_rechecks_running_and_calls_clear_settled",
        "web",
        None,
    )
    .await;
    assert!(matches!(out, DraftTokensOutcome::Some(_)));
    assert_eq!(*cleared.lock().unwrap(), vec![ORIGIN.to_owned()]);

    // Now stop app while slot is held -> never opens window
    let holder = acquire_app_inspect_slot("ws-draft_probe_rechecks_running_and_calls_clear_settled", None, None, None)
        .await
        .unwrap();
    let apps2 = Arc::new(LiveApps::new(true, ORIGIN));
    let apps2_stop = Arc::clone(&apps2);
    let opened = Arc::new(AtomicUsize::new(0));
    let opened_c = Arc::clone(&opened);
    let win2 = FakeWindow::new(53, "");
    let wdeps2 = AppInspectWindowDeps {
        create_window: Arc::new(move |_| {
            opened_c.fetch_add(1, Ordering::SeqCst);
            win2.clone() as Arc<dyn AppInspectWindow>
        }),
        zoom_gate: None,
        timeout_ms: None,
        quiet_ms: Some(0),
        schedule: None,
        picture_retry_delay_ms: None,
        picture_max_bytes: None,
        clock: None,
    };
    let task = tokio::spawn(async move {
        read_app_tokens_for_draft(
            DraftTokensDeps {
                servers: RunningAppServers { apps: apps2, boards: None },
                list_routes: Arc::new(|_, _| Box::pin(async { Ok(DraftRoutesResult::Routes(vec!["/".to_owned()])) })),
                clear_settled: None,
                registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
                inspect_window: wdeps2,
                schedule: None,
                clock: None,
            },
            "ws-draft_probe_rechecks_running_and_calls_clear_settled",
            "web",
            None,
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    apps2_stop.running.store(false, Ordering::SeqCst);
    holder.release();
    assert_eq!(task.await.unwrap(), DraftTokensOutcome::None);
    assert_eq!(opened.load(Ordering::SeqCst), 0);
}

/// ts: a snapshot or clearSettled that stalls once the probe holds the slot ends at the deadline, or at the turn's stop, and frees the slot
#[tokio::test]
async fn stalled_clear_settled_ends_on_abort_and_frees_slot() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let ctrl = AbortController::new();
    let ctrl_c = ctrl.clone();
    let entered = Arc::new(Notify::new());
    let entered_c = Arc::clone(&entered);

    let task = tokio::spawn(async move {
        read_app_tokens_for_draft(
            DraftTokensDeps {
                servers: RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None },
                list_routes: Arc::new(|_, _| Box::pin(async { Ok(DraftRoutesResult::Routes(vec!["/".to_owned()])) })),
                clear_settled: Some(Arc::new(move |_| {
                    let e = Arc::clone(&entered_c);
                    Box::pin(async move {
                        e.notify_one();
                        std::future::pending::<Result<(), String>>().await
                    })
                })),
                registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
                inspect_window: win_deps(FakeWindow::new(54, "")),
                schedule: None,
                clock: None,
            },
            "ws-stalled_clear_settled_ends_on_abort_and_frees_slot",
            "web",
            Some(&ctrl.signal()),
        )
        .await
    });
    entered.notified().await;
    ctrl_c.abort();
    assert_eq!(task.await.unwrap(), DraftTokensOutcome::Aborted);
    // Slot must be free now
    let g = acquire_app_inspect_slot("ws-stalled_clear_settled_ends_on_abort_and_frees_slot", None, None, Some(100))
        .await
        .expect("slot freed");
    g.release();
}

/// ts: a malformed reply gives null
#[test]
fn malformed_draft_tokens_reply_returns_none() {
    assert_eq!(parse_app_draft_tokens(None), None);
    assert_eq!(parse_app_draft_tokens(Some("not-json")), None);
    assert_eq!(parse_app_draft_tokens(Some(r#"{"error":"unreadable"}"#)), None);
    assert_eq!(parse_app_draft_tokens(Some(&"x".repeat(70_000))), None);
}

/// ts: 6a (S408): runDesignInspect loads a component frame from runningBoardOrigin + cardPath and refuses when only app runs
#[tokio::test]
async fn component_frame_uses_running_board_origin_and_refuses_when_only_app_runs() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let apps = Arc::new(LiveApps::new(true, ORIGIN));
    let boards = Arc::new(LiveBoards {
        running: AtomicBool::new(false),
        ws_id: "ws-component_frame_uses_running_board_origin_and_refuses_when_only_app_runs".to_owned(),
    });

    // Only app running -> component frame refuses
    let refused = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-component_frame_uses_running_board_origin_and_refuses_when_only_app_runs".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::Component),
            target: Some(AppInspectTarget::Selector("#title".to_owned())),
            limit: 1,
            picture: false,
            signal: None,
        },
        RunDesignInspectDeps {
            servers: RunningAppServers { apps: apps.clone(), boards: Some(boards.clone()) },
            clear_settled: None,
            registry: {
                let r = Arc::clone(&reg);
                Arc::new(move || Some(r.clone() as Arc<dyn ExportRegistry>))
            },
            inspect_window: win_deps(FakeWindow::new(60, &sample_probe_json(false))),
            resolve_source: Some(Arc::new(|_, _| Box::pin(async { None }))),
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    assert_eq!(refused, DesignInspectOutcome::Err(DesignInspectError::AppNotRunning));

    // Board running -> loads BOARD_ORIGIN + /__aiden/card?...
    boards.running.store(true, Ordering::SeqCst);
    let win = FakeWindow::new(61, &sample_probe_json(false));
    let ok = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-component_frame_uses_running_board_origin_and_refuses_when_only_app_runs".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::Component),
            target: Some(AppInspectTarget::Selector("#title".to_owned())),
            limit: 1,
            picture: false,
            signal: None,
        },
        RunDesignInspectDeps {
            servers: RunningAppServers { apps, boards: Some(boards) },
            clear_settled: None,
            registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
            inspect_window: win_deps(win.clone()),
            resolve_source: Some(Arc::new(|_, _| Box::pin(async { None }))),
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    assert!(matches!(ok, DesignInspectOutcome::Ok(_)));
    let loaded = win.loaded_urls.lock().unwrap().clone();
    assert_eq!(loaded.len(), 1);
    assert!(loaded[0].starts_with(&format!("{BOARD_ORIGIN}/__aiden/card?")));
}

/// ts: F4: picture: true with target captures a 1× bounded PNG in the same hidden window and calls setContentSize
#[tokio::test]
async fn f4_picture_with_target_captures_png_and_calls_set_content_size() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let win = FakeWindow::new(70, &sample_probe_json(false));
    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None };
    let out = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-f4_picture_with_target_captures_png_and_calls_set_content_size".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: Some(AppInspectTarget::Selector("#title".to_owned())),
            limit: 1,
            picture: true,
            signal: None,
        },
        RunDesignInspectDeps {
            servers,
            clear_settled: None,
            registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
            inspect_window: win_deps(win.clone()),
            resolve_source: Some(Arc::new(|_, _| Box::pin(async { None }))),
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    let DesignInspectOutcome::Ok(res) = out else { panic!("expected ok") };
    assert!(res.picture.is_some());
    assert!(win.log.lock().unwrap().contains(&"setContentSize".to_owned()));
}

/// ts: F4: picture-only call skips DOM probe script and works on app frames
#[tokio::test]
async fn f4_picture_only_skips_probe_script() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let win = FakeWindow::new(71, "");
    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None };
    let out = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-f4_picture_only_skips_probe_script".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: None,
            limit: 1,
            picture: true,
            signal: None,
        },
        RunDesignInspectDeps {
            servers,
            clear_settled: None,
            registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
            inspect_window: win_deps(win.clone()),
            resolve_source: None,
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    let DesignInspectOutcome::Ok(res) = out else { panic!("expected ok") };
    assert!(res.picture.is_some());
    assert!(!win.log.lock().unwrap().contains(&"probe".to_owned()));
}

/// ts: F4: empty capturePage retries up to 3 times; persistent failure degrades gracefully with target and fails picture-only
#[tokio::test]
async fn f4_empty_capture_retries_and_degrades_or_fails() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None };

    // Empty twice, succeeds on 3rd try
    let win_retry = FakeWindow::new(72, &sample_probe_json(false));
    *win_retry.capture_sequence.lock().unwrap() = vec![
        SnapshotSize { width: 0, height: 0 },
        SnapshotSize { width: 0, height: 0 },
        SnapshotSize { width: 1280, height: 800 },
    ];
    let ok = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-f4_empty_capture_retries_and_degrades_or_fails".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: Some(AppInspectTarget::Selector("#title".to_owned())),
            limit: 1,
            picture: true,
            signal: None,
        },
        RunDesignInspectDeps {
            servers: servers.clone(),
            clear_settled: None,
            registry: {
                let r = Arc::clone(&reg);
                Arc::new(move || Some(r.clone() as Arc<dyn ExportRegistry>))
            },
            inspect_window: win_deps(win_retry),
            resolve_source: Some(Arc::new(|_, _| Box::pin(async { None }))),
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    let DesignInspectOutcome::Ok(r1) = ok else { panic!("expected ok") };
    assert!(r1.picture.is_some());

    // Persistent empty with target -> degrades gracefully with picture_error = Empty
    let win_empty = FakeWindow::new(73, &sample_probe_json(false));
    *win_empty.capture_sequence.lock().unwrap() = vec![SnapshotSize { width: 0, height: 0 }];
    let degraded = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-f4_empty_capture_retries_and_degrades_or_fails".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: Some(AppInspectTarget::Selector("#title".to_owned())),
            limit: 1,
            picture: true,
            signal: None,
        },
        RunDesignInspectDeps {
            servers: servers.clone(),
            clear_settled: None,
            registry: {
                let r = Arc::clone(&reg);
                Arc::new(move || Some(r.clone() as Arc<dyn ExportRegistry>))
            },
            inspect_window: win_deps(win_empty),
            resolve_source: Some(Arc::new(|_, _| Box::pin(async { None }))),
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    let DesignInspectOutcome::Ok(r2) = degraded else { panic!("expected degraded ok") };
    assert!(r2.picture.is_none());
    assert_eq!(r2.picture_error, Some(AppInspectPictureError::Empty));

    // Persistent empty picture-only -> PictureFailed
    let win_empty2 = FakeWindow::new(74, "");
    *win_empty2.capture_sequence.lock().unwrap() = vec![SnapshotSize { width: 0, height: 0 }];
    let failed = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-f4_empty_capture_retries_and_degrades_or_fails".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: None,
            limit: 1,
            picture: true,
            signal: None,
        },
        RunDesignInspectDeps {
            servers,
            clear_settled: None,
            registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
            inspect_window: win_deps(win_empty2),
            resolve_source: None,
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    assert_eq!(failed, DesignInspectOutcome::Err(DesignInspectError::PictureFailed));
}

/// ts: F4: abort during capturePage rejects with AbortError and destroys window; missing target and picture returns unreadable
#[tokio::test]
async fn f4_abort_during_capture_destroys_window_and_missing_both_unreadable() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None };
    let missing = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-f4_abort_during_capture_destroys_window_and_missing_both_unreadable".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: None,
            limit: 1,
            picture: false,
            signal: None,
        },
        RunDesignInspectDeps {
            servers: servers.clone(),
            clear_settled: None,
            registry: {
                let r = Arc::clone(&reg);
                Arc::new(move || Some(r.clone() as Arc<dyn ExportRegistry>))
            },
            inspect_window: win_deps(FakeWindow::new(75, "")),
            resolve_source: None,
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    assert_eq!(missing, DesignInspectOutcome::Err(DesignInspectError::Unreadable));

    let entered = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    let win = Arc::new(FakeWindow {
        id: 76,
        destroyed: AtomicBool::new(false),
        loaded_urls: Mutex::new(Vec::new()),
        log: Mutex::new(Vec::new()),
        probe_reply: String::new(),
        card_mounted: true,
        content_size: None,
        capture_sequence: Mutex::new(Vec::new()),
        hang_load: false,
        hang_capture: Some((Arc::clone(&entered), Arc::clone(&gate))),
    });
    let ctrl = AbortController::new();
    let ctrl_c = ctrl.clone();
    let win_c = Arc::clone(&win);
    let task = tokio::spawn(async move {
        run_design_inspect(
            RunDesignInspectInput {
                workspace_id: "ws-f4_abort_during_capture_destroys_window_and_missing_both_unreadable".to_owned(),
                workspace_root: "/ws".to_owned(),
                frame: make_frame(DesignFrameKind::App),
                target: None,
                limit: 1,
                picture: true,
                signal: Some(ctrl.signal()),
            },
            RunDesignInspectDeps {
                servers,
                clear_settled: None,
                registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
                inspect_window: win_deps(win_c),
                resolve_source: None,
                design_md_tokens: None,
                slot_schedule: None,
                slot_wait_ms: None,
            },
        )
        .await
    });
    entered.notified().await;
    ctrl_c.abort();
    assert_eq!(task.await.unwrap(), DesignInspectOutcome::Aborted);
    assert!(win.is_destroyed());
}

/// ts: F4: execution order runs dark -> setContentSize -> settle -> probe -> capturePage, and setContentSize runs on text-only loads too
#[tokio::test]
async fn f4_execution_order_dark_size_settle_probe_capture() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None };
    let mut dark_frame = make_frame(DesignFrameKind::App);
    dark_frame.color_scheme = Some(DesignColorScheme::Dark);

    let win = FakeWindow::new(77, &sample_probe_json(false));
    let _ = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-f4_execution_order_dark_size_settle_probe_capture".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: dark_frame.clone(),
            target: Some(AppInspectTarget::Selector("#title".to_owned())),
            limit: 1,
            picture: true,
            signal: None,
        },
        RunDesignInspectDeps {
            servers: servers.clone(),
            clear_settled: None,
            registry: {
                let r = Arc::clone(&reg);
                Arc::new(move || Some(r.clone() as Arc<dyn ExportRegistry>))
            },
            inspect_window: win_deps(win.clone()),
            resolve_source: Some(Arc::new(|_, _| Box::pin(async { None }))),
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    assert_eq!(*win.log.lock().unwrap(), vec!["load", "dark", "setContentSize", "settle", "probe", "capture"]);

    // Text-only load also calls setContentSize
    let win2 = FakeWindow::new(78, &sample_probe_json(false));
    let _ = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-f4_execution_order_dark_size_settle_probe_capture".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: dark_frame,
            target: Some(AppInspectTarget::Selector("#title".to_owned())),
            limit: 1,
            picture: false,
            signal: None,
        },
        RunDesignInspectDeps {
            servers,
            clear_settled: None,
            registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
            inspect_window: win_deps(win2.clone()),
            resolve_source: Some(Arc::new(|_, _| Box::pin(async { None }))),
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    assert_eq!(*win2.log.lock().unwrap(), vec!["load", "dark", "setContentSize", "settle", "probe"]);
}

/// ts: F4: component card picture checks mount readiness and invalid-selector skips capturePage
#[tokio::test]
async fn f4_component_card_checks_mount_and_invalid_selector_skips_capture() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let boards = Arc::new(LiveBoards {
        running: AtomicBool::new(true),
        ws_id: "ws-f4_component_card_checks_mount_and_invalid_selector_skips_capture".to_owned(),
    });
    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: Some(boards) };

    // Unmounted card -> picture_error = NotMounted, no capture
    let win_unmounted = Arc::new(FakeWindow {
        id: 79,
        destroyed: AtomicBool::new(false),
        loaded_urls: Mutex::new(Vec::new()),
        log: Mutex::new(Vec::new()),
        probe_reply: sample_probe_json(false),
        card_mounted: false,
        content_size: None,
        capture_sequence: Mutex::new(vec![SnapshotSize { width: 400, height: 240 }]),
        hang_load: false,
        hang_capture: None,
    });
    let res = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-f4_component_card_checks_mount_and_invalid_selector_skips_capture".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::Component),
            target: Some(AppInspectTarget::Selector("#title".to_owned())),
            limit: 1,
            picture: true,
            signal: None,
        },
        RunDesignInspectDeps {
            servers: servers.clone(),
            clear_settled: None,
            registry: {
                let r = Arc::clone(&reg);
                Arc::new(move || Some(r.clone() as Arc<dyn ExportRegistry>))
            },
            inspect_window: win_deps(win_unmounted.clone()),
            resolve_source: Some(Arc::new(|_, _| Box::pin(async { None }))),
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    let DesignInspectOutcome::Ok(r) = res else { panic!("expected ok") };
    assert_eq!(r.picture_error, Some(AppInspectPictureError::NotMounted));
    assert!(!win_unmounted.log.lock().unwrap().contains(&"capture".to_owned()));

    // Invalid selector skips capturePage
    let win_invalid = FakeWindow::new(80, r#"{"error":"invalid-selector"}"#);
    let inv = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-f4_component_card_checks_mount_and_invalid_selector_skips_capture".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: Some(AppInspectTarget::Selector("[[".to_owned())),
            limit: 1,
            picture: true,
            signal: None,
        },
        RunDesignInspectDeps {
            servers,
            clear_settled: None,
            registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
            inspect_window: win_deps(win_invalid.clone()),
            resolve_source: None,
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    assert_eq!(inv, DesignInspectOutcome::Err(DesignInspectError::InvalidSelector));
    assert!(!win_invalid.log.lock().unwrap().contains(&"capture".to_owned()));
}

/// ts: F4: HiDPI two-axis clipped capture uses window.getContentSize() for exact coverage and marks unmappable without it
#[tokio::test]
async fn f4_hidpi_two_axis_clipped_uses_content_size_or_marks_unmappable() {
    let reg = Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions::default()));
    let servers = RunningAppServers { apps: Arc::new(LiveApps::new(true, ORIGIN)), boards: None };

    // With getContentSize() = (800, 500) and 2x capture (1600, 1000) of 1280x800 viewport -> exact coverage (800, 500)
    let win_with = Arc::new(FakeWindow {
        id: 81,
        destroyed: AtomicBool::new(false),
        loaded_urls: Mutex::new(Vec::new()),
        log: Mutex::new(Vec::new()),
        probe_reply: String::new(),
        card_mounted: true,
        content_size: Some((800, 500)),
        capture_sequence: Mutex::new(vec![SnapshotSize { width: 1600, height: 1000 }]),
        hang_load: false,
        hang_capture: None,
    });
    let ok_with = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-f4_hidpi_two_axis_clipped_uses_content_size_or_marks_unmappable".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: None,
            limit: 1,
            picture: true,
            signal: None,
        },
        RunDesignInspectDeps {
            servers: servers.clone(),
            clear_settled: None,
            registry: {
                let r = Arc::clone(&reg);
                Arc::new(move || Some(r.clone() as Arc<dyn ExportRegistry>))
            },
            inspect_window: win_deps(win_with),
            resolve_source: None,
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    let DesignInspectOutcome::Ok(r1) = ok_with else { panic!("expected ok") };
    let pic1 = r1.picture.expect("pic");
    assert!(!pic1.unmappable);
    assert_eq!(pic1.covered, Some(PixelSize { width: 800, height: 500 }));

    // Without getContentSize() and 1600x900 (non-uniform aspect) -> unmappable
    let win_without = Arc::new(FakeWindow {
        id: 82,
        destroyed: AtomicBool::new(false),
        loaded_urls: Mutex::new(Vec::new()),
        log: Mutex::new(Vec::new()),
        probe_reply: String::new(),
        card_mounted: true,
        content_size: None,
        capture_sequence: Mutex::new(vec![SnapshotSize { width: 1600, height: 900 }]),
        hang_load: false,
        hang_capture: None,
    });
    let ok_without = run_design_inspect(
        RunDesignInspectInput {
            workspace_id: "ws-f4_hidpi_two_axis_clipped_uses_content_size_or_marks_unmappable".to_owned(),
            workspace_root: "/ws".to_owned(),
            frame: make_frame(DesignFrameKind::App),
            target: None,
            limit: 1,
            picture: true,
            signal: None,
        },
        RunDesignInspectDeps {
            servers,
            clear_settled: None,
            registry: Arc::new(move || Some(reg.clone() as Arc<dyn ExportRegistry>)),
            inspect_window: win_deps(win_without),
            resolve_source: None,
            design_md_tokens: None,
            slot_schedule: None,
            slot_wait_ms: None,
        },
    )
    .await;
    let DesignInspectOutcome::Ok(r2) = ok_without else { panic!("expected ok") };
    let pic2 = r2.picture.expect("pic");
    assert!(pic2.unmappable);
    assert_eq!(pic2.covered, None);
}

#[tokio::test]
async fn dropping_acquiring_inspect_slot_future_mid_wait_never_wedges_workspace() {
    let ws = "ws-cancel-safe-drop-mid-wait";
    let g1 = acquire_app_inspect_slot(ws, None, None, Some(5_000)).await.unwrap();

    // Queue a second acquirer, poll it until it parks behind `g1`, then drop it (simulating select!/timeout cancel).
    let dropped_mid_wait = tokio::time::timeout(
        std::time::Duration::from_millis(15),
        acquire_app_inspect_slot(ws, None, None, Some(5_000)),
    )
    .await;
    assert!(dropped_mid_wait.is_err(), "second acquirer timed out and was dropped mid-wait");

    // Queue a third acquirer behind the dropped second acquirer.
    let t3 = tokio::spawn(async move { acquire_app_inspect_slot(ws, None, None, Some(1_000)).await });
    tokio::task::yield_now().await;

    // Release g1 -> g3 must succeed immediately rather than wedging until Busy.
    g1.release();
    let g3 = t3.await.unwrap().expect("subsequent inspect slot must acquire immediately after dropped waiter");
    g3.release();
}

#[test]
fn draft_tokens_probe_script_runs_in_rquickjs_and_trims_under_max_bytes() {
    let page = crate::js_dom::JsPage::new(
        r#"<!doctype html><html><head><style>:root { font-size: 18px; --brand: #112233; --pad: 16px; }</style></head><body></body></html>"#,
        ORIGIN,
    );
    let script = app_draft_tokens_script(16_384);
    let raw = page.eval_async_json(&script).as_str().expect("json string").to_owned();
    let parsed = parse_app_draft_tokens(Some(&raw)).expect("valid draft tokens");
    assert_eq!(parsed.root_font_size, 18.0);
    assert_eq!(parsed.vars.len(), 2);
    assert_eq!(parsed.vars[0].name, "--brand");
    assert_eq!(parsed.vars[0].value, "#112233");

    // Tight byte budget trims vars from the end and sets truncated: true.
    let tight_script = app_draft_tokens_script(90);
    let tight_raw = page.eval_async_json(&tight_script).as_str().expect("json string").to_owned();
    assert!(tight_raw.len() <= 90 || tight_raw.contains(r#""truncated":true"#));
    let tight_parsed = parse_app_draft_tokens(Some(&tight_raw)).expect("valid trimmed tokens");
    assert!(tight_parsed.vars.len() < 2);
}
