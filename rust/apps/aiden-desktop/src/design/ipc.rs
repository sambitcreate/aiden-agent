//! Live desktop host IPC transport (`DesktopDesignCanvasIpc`) implementing [`DesignCanvasIpc`]
//! over [`DesktopDesignRuntime`], plus [`DesignUiEvent`] for asynchronous delivery into
//! `DesignCanvasShell::deliver_*` during `App::poll`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};

use aiden_design_canvas::app_frames::app_save_watch::SaveWatchStopped;
use aiden_design_canvas::app_server_a::app_consent::DesignAppConsentOwner;
use aiden_design_canvas::app_server_b::launch_support::{
    ActionActor, DesignAppLogs, DesignAppRunningScan, DesignAppScaffoldResult, DesignAppsSnapshot as ServerAppsSnapshot,
};
use aiden_design_canvas::app_server_b::server_main::{
    DesignAppChooseInput, DesignAppConnectInput, DesignAppLogsOptions, DesignAppRoutesResult, DesignAppRunningInput,
    DesignAppScaffoldInput, DesignAppScaffoldPage, DesignAppStartInput,
};
use aiden_design_canvas::canvas_store::store::{ChatSaveOptions, DesignCanvasSaveResult, OnCommittedHook};
use aiden_design_canvas::canvas_store::views::DesignCanvasViews;
use aiden_design_canvas::canvas_tools::app_page_ledger::PageFileOutcome;
use aiden_design_canvas::canvas_tools::handlers::DesignCanvasEvent;
use aiden_design_canvas::components::board_server_main::{BoardRetryInput, BoardStartInput, DesignBoardLogs};
use aiden_design_canvas::components::common::{
    BoardConsentOwner, DesignBoardSnapshot, DesignBoardStatus, DesignStartedBy,
};
use aiden_design_canvas::components::component_discovery::ComponentDiscoveryOutput;
use aiden_design_canvas::design_md::draft::design_md_draft_for;
use aiden_design_canvas::design_md::linter::DesignMdExportFormat;
use aiden_design_canvas::design_md::locate::locate_design_md;
use aiden_design_canvas::design_md::reader::{DesignMdContentState, DesignMdExportState};
use aiden_design_canvas::design_md::support::read_canvas_config;
use aiden_design_canvas::design_md::watcher::DesignSystemChanged;
use aiden_design_core::app_frame_errors::AppFrameErrorReport;
use aiden_design_core::app_frame_events::{DesignAppFrameMountError, DesignAppFrameMountResult};
use aiden_design_core::app_saved::{DesignAppSaveWatchOff, DesignAppSaved};
use aiden_design_core::component_frame::{ComponentSnapshotError, ComponentSnapshotResult};
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget, design_app_root_text,
};
use aiden_design_core::frame_export::DesignExportFormat;
use aiden_design_core::schema::DesignCanvas;
use aiden_design_core::styles_frame::styles_component_refs;
use aiden_design_core::text_edit::DesignTextChange;
use aiden_design_core::tweaks::DesignTweakValues;
use aiden_feature_design_mode::app_actions::app_adopt::AdoptExecuteRequest;
use aiden_feature_design_mode::app_actions::app_page_actions::{AddAppViewReply, AppViewSize, RefusalAt};
use aiden_feature_design_mode::app_actions::app_route_picker::{
    AppRoutePlaceAnswer, AppRoutePlaceError, AppRoutePlaceRequest, AppRouteRootOption, AppRoutesAnswer, AppRoutesError,
};
use aiden_feature_design_mode::app_chrome::app_logs::LogDrawerKind;
use aiden_feature_design_mode::app_chrome::app_sheets::ConnectAttempt;
use aiden_feature_design_mode::app_chrome::types::DesignAppLogs as UiDesignAppLogs;
use aiden_feature_design_mode::canvas_core::consistency_check::DesignSystemReply;
use aiden_feature_design_mode::canvas_shell::design_canvas_state::{
    AdoptPlanFrame, AdoptPlanTrashed, DesignAdoptPlan, DesignAdoptPlanReply, DesignAdoptRefusal, DesignAdoptResult,
    DesignAdoptSuccess, DuplicateAppPageReply, PageActionError, parse_adopt_refusal, parse_page_action_error,
};
use aiden_feature_design_mode::canvas_shell::design_canvas_sync::DesignCanvasUpdatedEvent;
use aiden_feature_design_mode::canvas_shell::design_view::{DesignViewReport, DesignViewReportPayload, KeptDesignView};
use aiden_feature_design_mode::canvas_shell::ipc::{
    AdoptPlan, AppAdoptReply, AppFrameMountReply, AppPageTrashReply, AppPageVariantReply, ArtifactSrcReply,
    BakeTweaksReply, CopyImageReply, DesignCanvasIpc, DesignCanvasSaveOptions, DesignCanvasSaveReply,
    DesignSystemPayload, FrameSourceReply, GrantReply, IpcDispatch, PickFileReply, PlaceComponentsReply,
    PlaceStylesReply, UndoBakeTweaksReply,
};
use aiden_feature_design_mode::frame_helpers::app_frame_error_card::{DesignAppLogs as CardLogs, read_last_log_lines};
use aiden_feature_design_mode::frame_helpers::styles_frame_data::StylesWatchAnswer;
use aiden_feature_design_mode::inspect::chips::ResolvedSource;
use aiden_feature_design_mode::panels::component_card_picker::{
    ComponentCardApp, ComponentCardPlacerRequest, ComponentCardsLoadAnswer, ComponentCardsLoadError,
    ComponentCardsPlaceAnswer, ComponentCardsPlaceError,
};
use aiden_studio::{
    PutStudioAssetInput, StudioAssetHolder, StudioAssetReadOutput, StudioAssetRecord, StudioAssetStoreError,
};
use serde_json::{Value, json};

use crate::design::page_host::FramePost;
use crate::design::runtime::{
    DesignHostRequest, DesignRuntimeNotification, DesktopConsentOwner, DesktopDesignRuntime, save_watch_off,
};

/// Asynchronous events produced by [`DesktopDesignCanvasIpc`] and drained by `App::poll` /
/// [`crate::design::window::DesktopDesignPane::drain_events`] into `DesignCanvasShell::deliver_*`.
#[derive(Debug, Clone)]
pub enum DesignUiEvent {
    /// Reply for `designCanvas:get`.
    GetReply {
        req_id: u64,
        result: Result<DesignCanvas, String>,
    },
    /// Reply for `designCanvas:save`.
    SaveReply {
        req_id: u64,
        reply: DesignCanvasSaveReply,
    },
    /// Reply for `designCanvas:grant`.
    GrantReply {
        generation: u64,
        reply: GrantReply,
    },
    /// Reply for `designCanvas:capture`.
    CaptureReply {
        req_id: u64,
        data_url: Option<String>,
    },
    /// Reply for `designCanvas:appPageTrash`.
    TrashReply {
        req_id: u64,
        reply: AppPageTrashReply,
    },
    /// Reply for `designCanvas:appAdopt`.
    AdoptReply {
        req_id: u64,
        reply: DesignAdoptResult,
    },
    /// Reply for `designCanvas:appPageVariant`.
    PageVariantReply {
        req_id: u64,
        reply: DuplicateAppPageReply,
    },
    /// Reply for `designCanvas:addAppView`.
    AddAppViewReply {
        req_id: u64,
        reply: AddAppViewReply,
    },
    /// Reply for a frame node's own `designCanvas:appFrameMount`, with main's reason when it refused.
    AppFrameMountResult {
        req_id: u64,
        result: DesignAppFrameMountResult,
    },
    /// Reply for `designCanvas:view:get`: where main kept this chat's view.
    KeptViewReply {
        req_id: u64,
        kept: Option<KeptDesignView>,
    },
    /// Reply for `designCanvas:copyImage`.
    CopyImageReply {
        req_id: u64,
        reply: CopyImageReply,
    },
    /// Reply for a Styles frame's `designCanvas:placeComponents`.
    PlaceComponentsReply {
        req_id: u64,
        reply: PlaceComponentsReply,
    },
    /// Reply for `designCanvas:source`.
    SourceReply {
        req_id: u64,
        reply: FrameSourceReply,
    },
    ImageReply {
        req_id: u64,
        picture: Option<String>,
    },
    /// Reply for `designCanvas:editText`; an error says why the file was kept.
    TextEditReply {
        req_id: u64,
        reply: Result<(), String>,
    },
    /// Reply for `designCanvas:stylesWatch` call `seq`.
    StylesWatchReply {
        seq: u64,
        answer: StylesWatchAnswer,
    },
    /// Reply for the Connect sheet's `designApp:connect`.
    ConnectSettled {
        attempt: ConnectAttempt,
        result: Result<DesignAppStatus, String>,
    },
    /// Reply for `designCanvas:pickFile`.
    PickFileReply {
        req_id: u64,
        reply: PickFileReply,
    },
    /// Reply for `designCanvas:placeStyles`.
    PlaceStylesReply {
        req_id: u64,
        reply: PlaceStylesReply,
    },
    /// Reply for `designCanvas:appRoutes`.
    AppRoutesReply {
        req_id: u64,
        reply: AppRoutesAnswer,
    },
    /// Reply for `designApp:components` (the component card picker).
    ComponentCardsReply {
        req_id: u64,
        reply: ComponentCardsLoadAnswer,
    },
    /// Reply for the picker's `designCanvas:placeComponents`.
    PlaceComponentCardsReply {
        req_id: u64,
        reply: ComponentCardsPlaceAnswer,
    },
    /// A stopped app server's last output lines.
    CrashLogLines {
        req_id: u64,
        lines: Vec<String>,
    },
    /// Reply for `designCanvas:placeAppRoute`.
    PlaceAppRouteReply {
        req_id: u64,
        reply: AppRoutePlaceAnswer,
    },
    /// Broadcast `designCanvas:focus`: show these frames on their page.
    FocusRequested(aiden_design_canvas::canvas_tools::handlers::FocusRequest),
    /// Reply for `designCanvas:bakeTweaks`.
    BakeTweaksReply {
        req_id: u64,
        reply: BakeTweaksReply,
    },
    /// Reply for `designCanvas:undoBakeTweaks`.
    UndoBakeTweaksReply {
        req_id: u64,
        reply: UndoBakeTweaksReply,
    },
    /// Reply for `designCanvas:elementSource`.
    ElementSourceReply {
        req_id: u64,
        resolved: Option<ResolvedSource>,
    },
    /// Reply for `designCanvas:appFrameMount`.
    AppFrameMountReply {
        req_id: u64,
        reply: Option<AppFrameMountReply>,
    },
    /// Reply for `designCanvas:appAdoptPlan`.
    AdoptPlanReply {
        req_id: u64,
        reply: DesignAdoptPlanReply,
    },
    /// Reply for `designCanvas:designSystem` (Inspect).
    InspectDesignSystemReply {
        req_id: u64,
        payload: Option<DesignSystemPayload>,
    },
    /// Outcome for `designCanvas:export` (`download`).
    ExportFinished {
        frame_id: String,
        format: DesignExportFormat,
        ok: bool,
        canceled: bool,
        error: Option<String>,
    },
    /// Async reply for app chip Start/Stop/Restart/Retry/Choose/Connect.
    AppActionSettled {
        app_root: String,
        result: Result<DesignAppStatus, String>,
    },
    /// Async reply for `Fix with Aiden` app log read.
    AppFixLogsReady {
        app_root: String,
        logs: Option<UiDesignAppLogs>,
    },
    /// Async reply for component board Start/Stop/Restart/Retry.
    BoardActionSettled {
        app_root: String,
        prev_phase: DesignAppPhase,
        result: Result<DesignBoardStatus, String>,
    },
    /// Async reply for design app scaffold.
    ScaffoldFinished {
        result: Result<DesignAppScaffoldResult, String>,
    },
    /// Async reply for `designApp:running` scan.
    RunningAppsScanned {
        workspace_id: String,
        scan: Result<DesignAppRunningScan, String>,
    },
    /// Async reply for logs drawer read (`app_logs` or `board_logs`).
    LogsRead {
        app_root: String,
        kind: LogDrawerKind,
        result: Result<UiDesignAppLogs, String>,
    },
    /// Broadcast `designApp:consent` card payload.
    AppConsentRequested(Value),
    /// Broadcast `designApp:consentClosed` request id.
    AppConsentClosed(String),
    /// Broadcast `designCanvas:consent` ("Open design mode?") request.
    ModeConsentRequested {
        request_id: String,
        chat_id: String,
        reason: String,
    },
    /// Broadcast `designCanvas:consentClosed` request id.
    ModeConsentClosed(String),
    /// Async reply for answering `designCanvas:consent`.
    ModeConsentAnswerSettled {
        request_id: String,
        result: Result<bool, String>,
    },
    /// Host UI request (`PickFile`, `SaveFile`, `WriteClipboardImage`).
    HostRequest(DesignHostRequest),
    /// A turn asks for a picture of `chat_id`'s canvas (`designCanvas:snapshot`).
    SnapshotRequested {
        request_id: String,
        chat_id: String,
    },
    /// The picture taken for a [`DesignUiEvent::SnapshotRequested`], and what the canvas showed then.
    SnapshotCaptured {
        request_id: String,
        chat_id: String,
        epoch: u64,
        data_url: Option<String>,
    },
    /// Broadcast `designCanvas:updated`.
    CanvasUpdated(DesignCanvasUpdatedEvent),
    /// Broadcast `designCanvas:filesChanged`.
    FilesChanged {
        chat_id: String,
        paths: Vec<String>,
    },
    /// Broadcast `designCanvas:designSystemChanged`.
    DesignSystemChanged {
        workspace_id: String,
        app_root: String,
        watch_failed: bool,
    },
    /// Broadcast `designApp:status`.
    AppsSnapshot(ServerAppsSnapshot),
    /// Broadcast `designBoard:status`.
    BoardSnapshot(DesignBoardSnapshot),
    /// Broadcast `designApp:saved`.
    AppSaved(DesignAppSaved),
    /// Broadcast `designApp:saveWatchOff`, or one this window missed (`designApp:saveWatchOff:get`).
    AppSaveWatchOff(DesignAppSaveWatchOff),
    /// Reply for `designCanvas:captureComponentSnapshot`.
    ComponentSnapshotReply {
        ticket: u64,
        result: ComponentSnapshotResult,
    },
    /// Broadcast `designCanvas:pageFile`.
    PageFileOutcome(PageFileOutcome),
    /// Host request to toggle design mode on the active chat (`chats:setDesignMode`).
    SetDesignModeRequested {
        chat_id: String,
        enabled: bool,
    },
    /// Host request to open chat find when canvas does not own `⌘F`.
    ChatFindRequested {
        command: String,
    },
    /// Host request to save a JSON backup file of the canvas document.
    DownloadBackupRequested {
        json: String,
    },
    /// Host request to write plain text to the system clipboard.
    CopyClipboardRequested {
        text: String,
    },
    /// Host request to open an external/app URL in the system browser.
    OpenUrlRequested {
        url: String,
    },
}

/// Callback invoked when [`DesktopDesignCanvasIpc`] enqueues a [`DesignUiEvent`] so the Rune
/// event loop wakes immediately (`App::poll`).
pub type DesignWakeFn = Arc<dyn Fn() + Send + Sync>;

/// Live host IPC implementation backed by [`DesktopDesignRuntime`].
pub struct DesktopDesignCanvasIpc {
    runtime: Arc<DesktopDesignRuntime>,
    sender_id: String,
    owner: Arc<DesktopConsentOwner>,
    bridge_id: AtomicU64,
    /// Request id ranges handed to shells so far (`first_request_id`).
    request_ranges: AtomicU64,
    active_chat_id: Mutex<String>,
    active_workspace_id: Mutex<String>,
    cached_apps: Arc<Mutex<HashMap<String, DesignAppsSnapshot>>>,
    cached_boards: Arc<Mutex<HashMap<String, DesignBoardSnapshot>>>,
    event_tx: mpsc::Sender<DesignUiEvent>,
    wake: Option<DesignWakeFn>,
    runtime_rx: mpsc::Receiver<DesignRuntimeNotification>,
    /// Bridge commands waiting for the page host (`contentWindow.postMessage`).
    frame_posts: Vec<FramePost>,
    /// FIFO queue serializing `report_view` (`View` and `Unmounted`) so an in-flight async
    /// `views.report(...).await` can never complete after a later `views.unmount(...)` and
    /// re-arm presence (mirroring `core_channels.rs`'s `view_queues`).
    view_report_tx: tokio::sync::mpsc::UnboundedSender<(String, String, DesignViewReportPayload)>,
}

fn lock_unpoisoned<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DesktopDesignCanvasIpc {
    /// Creates a new IPC bridge bound to `runtime` and returns `(ipc, event_rx)`.
    pub fn new(
        runtime: Arc<DesktopDesignRuntime>,
        sender_id: impl Into<String>,
        wake: Option<DesignWakeFn>,
    ) -> (Self, mpsc::Receiver<DesignUiEvent>) {
        let sender_id_str = sender_id.into();
        let (event_tx, event_rx) = mpsc::channel();
        let runtime_rx = runtime.subscribe();
        let owner = runtime.create_window_owner(sender_id_str.clone(), wake.clone());
        runtime.set_primary_owner(Arc::clone(&owner));
        let (view_report_tx, mut view_report_rx) =
            tokio::sync::mpsc::unbounded_channel::<(String, String, DesignViewReportPayload)>();
        let views_worker = runtime.views.clone();
        runtime.spawn(async move {
            while let Some((chat_id, ws_fallback, payload)) = view_report_rx.recv().await {
                match payload {
                    DesignViewReportPayload::View { workspace_id, view, focus_id, visible } => {
                        let ws = if workspace_id.is_empty() { ws_fallback } else { workspace_id };
                        drop(views_worker.report(&chat_id, &ws, view, focus_id, visible, None).await);
                    }
                    DesignViewReportPayload::Unmounted { .. } => {
                        views_worker.unmount(&chat_id);
                    }
                }
            }
        });
        let ipc = Self {
            runtime,
            sender_id: sender_id_str,
            owner,
            bridge_id: AtomicU64::new(1),
            request_ranges: AtomicU64::new(0),
            active_chat_id: Mutex::new(String::new()),
            active_workspace_id: Mutex::new(String::new()),
            cached_apps: Arc::new(Mutex::new(HashMap::new())),
            cached_boards: Arc::new(Mutex::new(HashMap::new())),
            event_tx,
            wake,
            runtime_rx,
            frame_posts: Vec::new(),
            view_report_tx,
        };
        (ipc, event_rx)
    }

    /// Underlying process-wide [`DesktopDesignRuntime`].
    pub fn runtime(&self) -> &Arc<DesktopDesignRuntime> {
        &self.runtime
    }

    /// Takes the bridge commands the nodes posted since the last call, oldest first.
    pub fn take_frame_posts(&mut self) -> Vec<FramePost> {
        std::mem::take(&mut self.frame_posts)
    }

    /// Desktop window consent owner bound to this IPC bridge.
    pub fn owner(&self) -> &Arc<DesktopConsentOwner> {
        &self.owner
    }

    /// Runs `reply` off the UI thread and hands its event to the window.
    fn reply_with(&self, reply: impl Future<Output = DesignUiEvent> + Send + 'static) {
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            drop(tx.send(reply.await));
            if let Some(wk) = wake {
                wk();
            }
        });
    }

    fn app_owner(&self) -> Option<Arc<dyn DesignAppConsentOwner>> {
        Some(Arc::clone(&self.owner) as Arc<dyn DesignAppConsentOwner>)
    }

    fn board_owner(&self) -> Option<Arc<dyn BoardConsentOwner>> {
        Some(Arc::clone(&self.owner) as Arc<dyn BoardConsentOwner>)
    }

    /// Updates the chat & workspace context currently mounted on this window.
    pub fn set_context(&self, chat_id: &str, workspace_id: &str) {
        *lock_unpoisoned(&self.active_chat_id) = chat_id.to_owned();
        *lock_unpoisoned(&self.active_workspace_id) = workspace_id.to_owned();
        self.refresh_snapshots_async(workspace_id);
        // A canvas that opens after a watch gave up is told too.
        if self.runtime.design_live_enabled() {
            for (app_root, since) in self.runtime.app_save_watcher.stopped_apps(workspace_id) {
                let off = SaveWatchStopped { workspace_id: workspace_id.to_owned(), app_root, since };
                self.emit(DesignUiEvent::AppSaveWatchOff(save_watch_off(off)));
            }
        }
    }

    /// Refreshes cached app and board snapshots for `workspace_id` asynchronously.
    pub fn refresh_snapshots_async(&self, workspace_id: &str) {
        if workspace_id.is_empty() {
            return;
        }
        let runtime = Arc::clone(&self.runtime);
        let ws = workspace_id.to_owned();
        let cached_apps = Arc::clone(&self.cached_apps);
        let cached_boards = Arc::clone(&self.cached_boards);
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let (apps_snap, board_snap) =
                tokio::join!(runtime.app_servers.snapshot(&ws), runtime.board_servers.snapshot(&ws));
            let core_snap = DesignAppsSnapshot {
                workspace_id: apps_snap.workspace_id.clone(),
                target: apps_snap.target,
                apps: apps_snap.apps.clone(),
                candidates: apps_snap.candidates.clone(),
                chosen: apps_snap.chosen.clone(),
            };
            lock_unpoisoned(&cached_apps).insert(ws.clone(), core_snap);
            lock_unpoisoned(&cached_boards).insert(ws, board_snap.clone());
            drop(tx.send(DesignUiEvent::AppsSnapshot(apps_snap)));
            drop(tx.send(DesignUiEvent::BoardSnapshot(board_snap)));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Pumps runtime-wide broadcasts into the window's [`DesignUiEvent`] channel and updates
    /// local snapshot caches. Called by `DesktopDesignPane::drain_events`.
    pub fn pump_runtime_notifications(&self) {
        while let Ok(notif) = self.runtime_rx.try_recv() {
            match notif {
                DesignRuntimeNotification::CanvasUpdated(u) => {
                    self.emit(DesignUiEvent::CanvasUpdated(DesignCanvasUpdatedEvent {
                        workspace_id: u.workspace_id,
                        chat_id: u.chat_id,
                        revision: u.revision,
                        aiden_turn: u.aiden_turn,
                        step: u.step,
                    }));
                }
                DesignRuntimeNotification::FilesChanged(changed) => {
                    self.emit(DesignUiEvent::FilesChanged { chat_id: changed.chat_id, paths: changed.paths });
                }
                DesignRuntimeNotification::DesignSystemChanged(changed) => {
                    self.emit(DesignUiEvent::DesignSystemChanged {
                        workspace_id: changed.workspace_id,
                        app_root: changed.app_root,
                        watch_failed: changed.watch_failed,
                    });
                }
                DesignRuntimeNotification::AppsSnapshot(snap) => {
                    let core = DesignAppsSnapshot {
                        workspace_id: snap.workspace_id.clone(),
                        target: snap.target,
                        apps: snap.apps.clone(),
                        candidates: snap.candidates.clone(),
                        chosen: snap.chosen.clone(),
                    };
                    lock_unpoisoned(&self.cached_apps).insert(snap.workspace_id.clone(), core);
                    self.emit(DesignUiEvent::AppsSnapshot(snap));
                }
                DesignRuntimeNotification::BoardSnapshot(snap) => {
                    lock_unpoisoned(&self.cached_boards).insert(snap.workspace_id.clone(), snap.clone());
                    self.emit(DesignUiEvent::BoardSnapshot(snap));
                }
                DesignRuntimeNotification::AppSaved(saved) => self.emit(DesignUiEvent::AppSaved(saved)),
                DesignRuntimeNotification::AppSaveWatchOff(off) => self.emit(DesignUiEvent::AppSaveWatchOff(off)),
                DesignRuntimeNotification::PageFileOutcome(outcome) => {
                    self.emit(DesignUiEvent::PageFileOutcome(outcome));
                }
                DesignRuntimeNotification::AppConsentRequested(payload) => {
                    self.emit(DesignUiEvent::AppConsentRequested(payload));
                }
                DesignRuntimeNotification::AppConsentClosed(request_id) => {
                    self.emit(DesignUiEvent::AppConsentClosed(request_id));
                }
                DesignRuntimeNotification::ModeConsentRequested { request_id, chat_id, reason } => {
                    self.emit(DesignUiEvent::ModeConsentRequested { request_id, chat_id, reason });
                }
                DesignRuntimeNotification::ModeConsentClosed(request_id) => {
                    self.emit(DesignUiEvent::ModeConsentClosed(request_id));
                }
                DesignRuntimeNotification::SnapshotRequested { request_id, chat_id } => {
                    self.emit(DesignUiEvent::SnapshotRequested { request_id, chat_id });
                }
                DesignRuntimeNotification::HostRequest(req) => {
                    self.emit(DesignUiEvent::HostRequest(req));
                }
                DesignRuntimeNotification::FocusRequested(req) => self.emit(DesignUiEvent::FocusRequested(req)),
                // Entering design mode shows the chat its page (`designCanvas:focus`). Without its
                // `focus_id` every view the canvas reports is older than main's, and is dropped.
                DesignRuntimeNotification::EntryFocused(req) => {
                    self.emit(DesignUiEvent::FocusRequested(
                        aiden_design_canvas::canvas_tools::handlers::FocusRequest {
                            chat_id: req.chat_id,
                            page_id: req.page_id,
                            frame_ids: req.frame_ids,
                            focus_id: req.focus_id,
                            own: None,
                        },
                    ));
                }
            }
        }
    }

    fn emit(&self, ev: DesignUiEvent) {
        drop(self.event_tx.send(ev));
        if let Some(ref w) = self.wake {
            w();
        }
    }

    fn event_for_sender(&self) -> DesignCanvasEvent {
        DesignCanvasEvent::from_sender(self.sender_id.clone())
    }

    fn workspace_for_chat(&self, chat_id: &str) -> String {
        if let Some(rec) = self.runtime.chat_record(chat_id) {
            return rec.workspace_id;
        }
        let active = lock_unpoisoned(&self.active_workspace_id).clone();
        if active.is_empty() { "default".to_owned() } else { active }
    }

    // ── Live App Server operations (designApp:*) ──

    /// Starts a live design app server asynchronously and emits `DesignUiEvent::AppActionSettled`.
    pub fn start_app_async(&self, workspace_id: &str, chat_id: &str, app_root: &str) {
        let srv = self.runtime.app_servers.clone();
        let input = DesignAppStartInput {
            workspace_id: workspace_id.to_owned(),
            app_root: (!app_root.is_empty()).then(|| app_root.to_owned()),
            by: ActionActor::Person,
            chat_id: chat_id.to_owned(),
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
            install: None,
            signal: None,
        };
        let root_key = app_root.to_owned();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let status = srv.start(input).await;
            drop(tx.send(DesignUiEvent::AppActionSettled { app_root: root_key, result: Ok(status) }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Retries a failed live design app server asynchronously and emits `DesignUiEvent::AppActionSettled`.
    pub fn retry_app_async(&self, workspace_id: &str, chat_id: &str, app_root: &str) {
        let srv = self.runtime.app_servers.clone();
        let input = DesignAppStartInput {
            workspace_id: workspace_id.to_owned(),
            app_root: (!app_root.is_empty()).then(|| app_root.to_owned()),
            by: ActionActor::Person,
            chat_id: chat_id.to_owned(),
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
            install: None,
            signal: None,
        };
        let root_key = app_root.to_owned();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let status = srv.retry(input).await;
            drop(tx.send(DesignUiEvent::AppActionSettled { app_root: root_key, result: Ok(status) }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Stops a live design app server asynchronously and emits `DesignUiEvent::AppActionSettled`.
    pub fn stop_app_async(&self, workspace_id: &str, app_root: &str) {
        let srv = self.runtime.app_servers.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        let root_key = root.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let status = srv.stop(&ws, &root).await;
            drop(tx.send(DesignUiEvent::AppActionSettled { app_root: root_key, result: Ok(status) }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Restarts a live design app server asynchronously and emits `DesignUiEvent::AppActionSettled`.
    pub fn restart_app_async(&self, workspace_id: &str, chat_id: &str, app_root: &str) {
        let srv = self.runtime.app_servers.clone();
        let input = DesignAppStartInput {
            workspace_id: workspace_id.to_owned(),
            app_root: (!app_root.is_empty()).then(|| app_root.to_owned()),
            by: ActionActor::Person,
            chat_id: chat_id.to_owned(),
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
            install: None,
            signal: None,
        };
        let root_key = app_root.to_owned();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let status = srv.restart(input).await;
            drop(tx.send(DesignUiEvent::AppActionSettled { app_root: root_key, result: Ok(status) }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Chooses an app root in a monorepo asynchronously and emits `DesignUiEvent::AppActionSettled`.
    pub fn choose_app_async(&self, workspace_id: &str, chat_id: &str, app_root: &str, script: Option<&str>) {
        let srv = self.runtime.app_servers.clone();
        let input = DesignAppChooseInput {
            workspace_id: workspace_id.to_owned(),
            app_root: app_root.to_owned(),
            script: script.map(ToOwned::to_owned),
            by: ActionActor::Person,
            chat_id: chat_id.to_owned(),
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
            signal: None,
        };
        let root_key = app_root.to_owned();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let status = srv.choose(input).await;
            drop(tx.send(DesignUiEvent::AppActionSettled { app_root: root_key, result: Ok(status) }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Scans running user dev servers asynchronously and emits `DesignUiEvent::RunningAppsScanned`.
    pub fn scan_running_apps_async(&self, workspace_id: &str) {
        let srv = self.runtime.app_servers.clone();
        let ws = workspace_id.to_owned();
        let input = DesignAppRunningInput {
            workspace_id: ws.clone(),
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
        };
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let scan = srv.running(input).await;
            drop(tx.send(DesignUiEvent::RunningAppsScanned { workspace_id: ws, scan: Ok(scan) }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Connects to a running local dev server asynchronously and emits `DesignUiEvent::ConnectSettled`
    /// for the sheet that asked, which shows a refusal in its row.
    pub fn connect_app_async(&self, workspace_id: &str, chat_id: &str, attempt: ConnectAttempt) {
        let srv = self.runtime.app_servers.clone();
        let input = DesignAppConnectInput {
            workspace_id: workspace_id.to_owned(),
            chat_id: chat_id.to_owned(),
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
            port: attempt.port,
            pid: attempt.pid,
        };
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let status = srv.connect(input).await;
            drop(tx.send(DesignUiEvent::ConnectSettled { attempt, result: Ok(status) }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Scaffolds a design app asynchronously and emits `DesignUiEvent::ScaffoldFinished`.
    pub fn scaffold_app_async(&self, workspace_id: &str, chat_id: &str, page_id: &str) {
        let srv = self.runtime.app_servers.clone();
        let input = DesignAppScaffoldInput {
            workspace_id: workspace_id.to_owned(),
            chat_id: chat_id.to_owned(),
            by: ActionActor::Person,
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
            page: DesignAppScaffoldPage::PageId(page_id.to_owned()),
            on_phase: None,
            signal: None,
        };
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let res = srv.scaffold(input).await;
            drop(tx.send(DesignUiEvent::ScaffoldFinished { result: Ok(res) }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Reads bounded app server logs asynchronously for `Fix with Aiden`.
    pub fn app_fix_logs_async(&self, workspace_id: &str, app_root: &str) {
        let srv = self.runtime.app_servers.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        let root_key = root.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let l = srv.logs(&ws, &root, DesignAppLogsOptions { after: Some(0), run: None, max_bytes: 16_384 }).await;
            let ui_logs = UiDesignAppLogs {
                run: l.run,
                text: l.text,
                from: l.from,
                next: l.next,
                end: l.end,
                truncated: l.truncated,
            };
            drop(tx.send(DesignUiEvent::AppFixLogsReady { app_root: root_key, logs: Some(ui_logs) }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Reads bounded app or board server logs asynchronously for the logs drawer.
    pub fn read_logs_async(
        &self,
        workspace_id: &str,
        app_root: &str,
        kind: LogDrawerKind,
        after: usize,
        run: Option<String>,
        max_bytes: usize,
    ) {
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        let root_key = root.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        match kind {
            LogDrawerKind::App => {
                let srv = self.runtime.app_servers.clone();
                self.runtime.spawn(async move {
                    let l = srv.logs(&ws, &root, DesignAppLogsOptions { after: Some(after), run, max_bytes }).await;
                    let ui_logs = UiDesignAppLogs {
                        run: l.run,
                        text: l.text,
                        from: l.from,
                        next: l.next,
                        end: l.end,
                        truncated: l.truncated,
                    };
                    drop(tx.send(DesignUiEvent::LogsRead { app_root: root_key, kind, result: Ok(ui_logs) }));
                    if let Some(w) = wake {
                        w();
                    }
                });
            }
            LogDrawerKind::Board => {
                let boards = self.runtime.board_servers.clone();
                self.runtime.spawn(async move {
                    let l = boards.logs(&ws, &root, Some(after), Some(max_bytes)).await;
                    let ui_logs = UiDesignAppLogs {
                        run: l.run,
                        text: l.text,
                        from: l.from,
                        next: l.next,
                        end: l.end,
                        truncated: l.truncated,
                    };
                    drop(tx.send(DesignUiEvent::LogsRead { app_root: root_key, kind, result: Ok(ui_logs) }));
                    if let Some(w) = wake {
                        w();
                    }
                });
            }
        }
    }

    /// Takes a picture of the whole canvas, `size` points large, for a turn's request
    /// (`captureDesignFrame`) and emits [`DesignUiEvent::SnapshotCaptured`].
    pub fn capture_snapshot(&self, request_id: String, chat_id: String, epoch: u64, size: (f64, f64)) {
        let (ipc, sender) = (self.runtime.ipc_registry.clone(), self.event_for_sender());
        let args = vec![json!({ "x": 0, "y": 0, "width": size.0, "height": size.1 })];
        self.reply_with(async move {
            let shot = ipc.invoke("designCanvas:capture", sender, args).await.ok();
            let data_url = shot.and_then(|shot| parse_capture_rect_reply(&shot));
            DesignUiEvent::SnapshotCaptured { request_id, chat_id, epoch, data_url }
        });
    }

    /// Stops a component board server asynchronously and emits `DesignUiEvent::BoardActionSettled`.
    pub fn stop_board_async(&self, workspace_id: &str, app_root: &str, prev_phase: DesignAppPhase) {
        let boards = self.runtime.board_servers.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        let root_key = root.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let status = boards.stop(&ws, &root).await;
            drop(tx.send(DesignUiEvent::BoardActionSettled { app_root: root_key, prev_phase, result: Ok(status) }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Restarts a component board server asynchronously and emits `DesignUiEvent::BoardActionSettled`.
    pub fn restart_board_async(&self, chat_id: &str, workspace_id: &str, app_root: &str, prev_phase: DesignAppPhase) {
        let boards = self.runtime.board_servers.clone();
        let input = BoardStartInput {
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            app_root: app_root.to_owned(),
            by: DesignStartedBy::Person,
            owner: self.board_owner(),
            signal: None,
        };
        let root_key = app_root.to_owned();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let status = boards.restart(input).await;
            drop(tx.send(DesignUiEvent::BoardActionSettled { app_root: root_key, prev_phase, result: Ok(status) }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Retries a component board server asynchronously and emits `DesignUiEvent::BoardActionSettled`.
    pub fn retry_board_async(&self, chat_id: &str, workspace_id: &str, app_root: &str, prev_phase: DesignAppPhase) {
        let boards = self.runtime.board_servers.clone();
        let input = BoardRetryInput {
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            app_root: app_root.to_owned(),
            owner: self.board_owner(),
            signal: None,
        };
        let root_key = app_root.to_owned();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let status = boards.retry(input).await;
            drop(tx.send(DesignUiEvent::BoardActionSettled { app_root: root_key, prev_phase, result: Ok(status) }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Answers a pending `designApp:consent` (launch/attach/scaffold/board) card.
    pub fn answer_app_consent(&self, request_id: &str, allow: bool) -> bool {
        self.runtime.answer_app_or_board_consent(request_id, allow, self.owner.as_ref())
    }

    /// Answers a pending `designCanvas:consent` ("Open design mode?") card asynchronously.
    pub fn answer_mode_consent_async<F>(&self, request_id: &str, enter: bool, on_enter: F)
    where
        F: FnOnce(String) -> Result<(), String> + Send + 'static,
    {
        let mode_consent = self.runtime.mode_consent.clone();
        let req_id = request_id.to_owned();
        let owner = Arc::clone(&self.owner);
        let choice = if enter { "enter" } else { "decline" };
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let result =
                mode_consent.answer(&req_id, choice, owner.as_ref(), move |cid| async move { on_enter(cid) }).await;
            drop(tx.send(DesignUiEvent::ModeConsentAnswerSettled { request_id: req_id, result }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Starts a live design app server for `(workspace_id, chat_id, app_root)`.
    pub fn start_app(
        &self,
        workspace_id: &str,
        chat_id: &str,
        app_root: Option<&str>,
    ) -> Result<DesignAppStatus, String> {
        let srv = self.runtime.app_servers.clone();
        let input = DesignAppStartInput {
            workspace_id: workspace_id.to_owned(),
            app_root: app_root.map(ToOwned::to_owned),
            by: ActionActor::Person,
            chat_id: chat_id.to_owned(),
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
            install: None,
            signal: None,
        };
        self.runtime.block_on_runtime(async move { srv.start(input).await })
    }

    /// Stops a live design app server.
    pub fn stop_app(&self, workspace_id: &str, app_root: &str) -> Result<DesignAppStatus, String> {
        let srv = self.runtime.app_servers.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        self.runtime.block_on_runtime(async move { srv.stop(&ws, &root).await })
    }

    /// Restarts a live design app server.
    pub fn restart_app(
        &self,
        workspace_id: &str,
        chat_id: &str,
        app_root: Option<&str>,
    ) -> Result<DesignAppStatus, String> {
        let srv = self.runtime.app_servers.clone();
        let input = DesignAppStartInput {
            workspace_id: workspace_id.to_owned(),
            app_root: app_root.map(ToOwned::to_owned),
            by: ActionActor::Person,
            chat_id: chat_id.to_owned(),
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
            install: None,
            signal: None,
        };
        self.runtime.block_on_runtime(async move { srv.restart(input).await })
    }

    /// Chooses an app root / script in a monorepo workspace.
    pub fn choose_app(
        &self,
        workspace_id: &str,
        chat_id: &str,
        app_root: &str,
        script: Option<&str>,
    ) -> Result<DesignAppStatus, String> {
        let srv = self.runtime.app_servers.clone();
        let input = DesignAppChooseInput {
            workspace_id: workspace_id.to_owned(),
            app_root: app_root.to_owned(),
            script: script.map(ToOwned::to_owned),
            by: ActionActor::Person,
            chat_id: chat_id.to_owned(),
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
            signal: None,
        };
        self.runtime.block_on_runtime(async move { srv.choose(input).await })
    }

    /// Scans running user dev servers in `workspace_id`.
    pub fn scan_running_apps(&self, workspace_id: &str) -> Result<DesignAppRunningScan, String> {
        let srv = self.runtime.app_servers.clone();
        let input = DesignAppRunningInput {
            workspace_id: workspace_id.to_owned(),
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
        };
        self.runtime.block_on_runtime(async move { srv.running(input).await })
    }

    /// Connects to an already-running local dev server at `(port, pid)`.
    pub fn connect_app(
        &self,
        workspace_id: &str,
        chat_id: &str,
        port: u16,
        pid: u32,
    ) -> Result<DesignAppStatus, String> {
        let srv = self.runtime.app_servers.clone();
        let input = DesignAppConnectInput {
            workspace_id: workspace_id.to_owned(),
            chat_id: chat_id.to_owned(),
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
            port,
            pid,
        };
        self.runtime.block_on_runtime(async move { srv.connect(input).await })
    }

    /// Scaffolds a design app for a workspace without a web app.
    pub fn scaffold_app(
        &self,
        workspace_id: &str,
        chat_id: &str,
        page_id: &str,
    ) -> Result<DesignAppScaffoldResult, String> {
        let srv = self.runtime.app_servers.clone();
        let input = DesignAppScaffoldInput {
            workspace_id: workspace_id.to_owned(),
            chat_id: chat_id.to_owned(),
            by: ActionActor::Person,
            owner: self.app_owner(),
            permission: self.runtime.workspace_permission(workspace_id),
            page: DesignAppScaffoldPage::PageId(page_id.to_owned()),
            on_phase: None,
            signal: None,
        };
        self.runtime.block_on_runtime(async move { srv.scaffold(input).await })
    }

    /// Lists discovered/configured routes for `(workspace_id, app_root)`.
    pub fn app_routes(&self, workspace_id: &str, app_root: Option<&str>) -> Result<DesignAppRoutesResult, String> {
        let srv = self.runtime.app_servers.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.map(ToOwned::to_owned);
        self.runtime.block_on_runtime(async move { srv.routes(&ws, root.as_deref()).await })
    }

    /// Reads bounded app server logs.
    pub fn app_logs(
        &self,
        workspace_id: &str,
        app_root: &str,
        after: Option<usize>,
        run: Option<String>,
        max_bytes: usize,
    ) -> Result<DesignAppLogs, String> {
        let srv = self.runtime.app_servers.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        self.runtime
            .block_on_runtime(async move { srv.logs(&ws, &root, DesignAppLogsOptions { after, run, max_bytes }).await })
    }

    // ── Component Board operations ──

    /// Stops a component board server.
    pub fn stop_board(&self, workspace_id: &str, app_root: &str) -> Result<DesignBoardStatus, String> {
        let boards = self.runtime.board_servers.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        self.runtime.block_on_runtime(async move { boards.stop(&ws, &root).await })
    }

    /// Restarts a component board server.
    pub fn restart_board(
        &self,
        chat_id: &str,
        workspace_id: &str,
        app_root: &str,
    ) -> Result<DesignBoardStatus, String> {
        let boards = self.runtime.board_servers.clone();
        let input = BoardStartInput {
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            app_root: app_root.to_owned(),
            by: DesignStartedBy::Person,
            owner: self.board_owner(),
            signal: None,
        };
        self.runtime.block_on_runtime(async move { boards.restart(input).await })
    }

    /// Retries a failed component board server.
    pub fn retry_board(&self, chat_id: &str, workspace_id: &str, app_root: &str) -> Result<DesignBoardStatus, String> {
        let boards = self.runtime.board_servers.clone();
        let input = BoardRetryInput {
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            app_root: app_root.to_owned(),
            owner: self.board_owner(),
            signal: None,
        };
        self.runtime.block_on_runtime(async move { boards.retry(input).await })
    }

    /// Discovers `*.canvas.{tsx,jsx}` component cards for `(workspace_id, app_root)`.
    pub fn discover_components(
        &self,
        workspace_id: &str,
        app_root: &str,
        refresh: bool,
    ) -> Result<ComponentDiscoveryOutput, String> {
        let ws_root = self
            .runtime
            .workspace_record(workspace_id)
            .and_then(|w| w.folder_path)
            .ok_or_else(|| "Workspace folder is unavailable.".to_owned())?;
        Ok(self.runtime.component_discovery.discover(&ws_root, app_root, refresh))
    }

    /// Reads component board server logs.
    pub fn board_logs(
        &self,
        workspace_id: &str,
        app_root: &str,
        after: Option<usize>,
        max_bytes: Option<usize>,
    ) -> Result<DesignBoardLogs, String> {
        let boards = self.runtime.board_servers.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        self.runtime.block_on_runtime(async move { boards.logs(&ws, &root, after, max_bytes).await })
    }

    // ── DESIGN.md read / lint / draft / export ──

    /// Lints raw `DESIGN.md` markdown content.
    pub fn lint_design_md(&self, content: &str) -> Result<DesignMdContentState, String> {
        let reader = Arc::clone(&self.runtime.design_md_reader);
        let owned = content.to_owned();
        self.runtime.block_on_runtime(async move { reader.lint_content(&owned, None).await.map_err(|e| e.message) })?
    }

    /// Drafts a starter `DESIGN.md` from `(workspace_id, app_root)`.
    pub fn draft_design_md(&self, workspace_id: &str, app_root: &str) -> Result<String, String> {
        let ws_root = self
            .runtime
            .workspace_record(workspace_id)
            .and_then(|w| w.folder_path)
            .ok_or_else(|| "Workspace folder is unavailable.".to_owned())?;
        let root = app_root.to_owned();
        self.runtime.block_on_runtime(async move {
            design_md_draft_for(&ws_root, &root, None, None).await.map_err(|e| e.message)
        })?
    }

    /// Exports an app's `DESIGN.md` in `format`.
    pub fn export_design_md(
        &self,
        workspace_id: &str,
        app_root: &str,
        format: DesignMdExportFormat,
    ) -> Result<DesignMdExportState, String> {
        let ws_root = self
            .runtime
            .workspace_record(workspace_id)
            .and_then(|w| w.folder_path)
            .ok_or_else(|| "Workspace folder is unavailable.".to_owned())?;
        let reader = Arc::clone(&self.runtime.design_md_reader);
        let root = app_root.to_owned();
        self.runtime.block_on_runtime(async move {
            let cfg = read_canvas_config(&ws_root);
            let located = locate_design_md(&ws_root, &root, cfg.as_ref(), None).await.map_err(|e| e.message)?;
            reader.export(&ws_root, &located, format, None).await.map_err(|e| e.message)
        })?
    }

    // ── aiden-studio asset import / read / release ──

    /// Imports raw image bytes into `aiden-studio`'s content-addressed asset store and retains a
    /// hold for `holder`.
    pub fn import_studio_asset(
        &self,
        bytes: &[u8],
        declared_mime_type: Option<&str>,
        holder: &StudioAssetHolder,
    ) -> Result<StudioAssetRecord, StudioAssetStoreError> {
        let record = self.runtime.studio_assets.put(PutStudioAssetInput { bytes, declared_mime_type })?;
        self.runtime.studio_assets.retain(holder, &[record.asset_id.as_str()])?;
        Ok(record)
    }

    /// Reads an asset and its validated bytes back from `aiden-studio`.
    pub fn read_studio_asset(&self, asset_id: &str) -> Result<StudioAssetReadOutput, StudioAssetStoreError> {
        self.runtime.studio_assets.read(asset_id)
    }

    /// Releases every asset held by `holder` (for example on chat or studio teardown).
    pub fn release_studio_asset_holder(&self, holder: &StudioAssetHolder) -> Result<u64, StudioAssetStoreError> {
        self.runtime.studio_assets.release_all_for_holder(holder)
    }
}

/// A one-off mount token (`MOUNT_TOKEN_RE`: 16 to 64 of `A-Za-z0-9_-`).
fn fresh_mount_token() -> String {
    crate::design::runtime::new_uuid()
}

/// `designCanvas:view:get`: where this chat's view was left.
async fn kept_view_of(views: DesignCanvasViews, chat_id: String, workspace_id: String) -> Option<KeptDesignView> {
    let kept = views.kept(&chat_id, &workspace_id).await.ok().flatten()?;
    Some(KeptDesignView {
        page_id: kept.page_id,
        viewport: kept.viewport,
        focus_id: kept.focus_id,
        viewports: kept.viewports.into_iter().collect(),
    })
}

fn parse_text_edit_reply(reply: Result<Value, String>) -> Result<(), String> {
    let val = reply?;
    if val.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    Err(val.get("reason").and_then(Value::as_str).unwrap_or("unavailable").to_owned())
}

fn place_components_args(chat_id: &str, app_root: &str, component_file: &str, export_name: Option<&str>) -> Vec<Value> {
    let mut req = json!({ "appRoot": app_root, "componentFile": component_file });
    if let Some(name) = export_name {
        req["exportName"] = json!(name);
    }
    vec![json!(chat_id), req]
}

fn parse_place_components_reply(reply: Result<Value, String>) -> PlaceComponentsReply {
    let val = match reply {
        Ok(val) => val,
        Err(msg) => return PlaceComponentsReply::Error(msg),
    };
    let ids = |key: &str| -> Vec<String> {
        let list = val.get(key).and_then(Value::as_array);
        list.map(|ids| ids.iter().filter_map(|id| id.as_str().map(str::to_owned)).collect()).unwrap_or_default()
    };
    match val.get("pageId").and_then(Value::as_str) {
        Some(page_id) => {
            PlaceComponentsReply::Ok { page_id: page_id.to_owned(), placed: ids("placed"), already: ids("already") }
        }
        None => {
            PlaceComponentsReply::Error(val.get("error").and_then(Value::as_str).unwrap_or("unavailable").to_owned())
        }
    }
}

fn parse_source_reply(reply: Result<Value, String>) -> FrameSourceReply {
    let val = match reply {
        Ok(val) => val,
        Err(msg) => return FrameSourceReply::Error(msg),
    };
    match val.get("text").and_then(Value::as_str) {
        Some(text) => FrameSourceReply::Ok {
            text: text.to_owned(),
            truncated: val.get("truncated").and_then(Value::as_bool).unwrap_or(false),
        },
        None => FrameSourceReply::Error(val.get("error").and_then(Value::as_str).unwrap_or("unavailable").to_owned()),
    }
}

fn parse_pick_file_reply(val: &Value) -> PickFileReply {
    if let Some(path) = val.get("path").and_then(Value::as_str) {
        return PickFileReply::Picked { path: path.to_owned() };
    }
    if val.get("cancelled").and_then(Value::as_bool) == Some(true) {
        return PickFileReply::Cancelled;
    }
    if let Some(err) = val.get("error").and_then(Value::as_str) {
        return PickFileReply::Error(err.to_owned());
    }
    PickFileReply::Cancelled
}

fn parse_capture_rect_reply(val: &Value) -> Option<String> {
    val.get("dataUrl").and_then(Value::as_str).map(ToOwned::to_owned)
}

fn parse_copy_image_reply(val: &Value) -> CopyImageReply {
    let width = val.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
    let height = val.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
    if val.get("ok").and_then(Value::as_bool) == Some(true) && width > 0 && height > 0 {
        CopyImageReply::Ok { width, height }
    } else if let Some(err) = val.get("error").and_then(Value::as_str) {
        CopyImageReply::Error(err.to_owned())
    } else if width > 0 && height > 0 {
        CopyImageReply::Ok { width, height }
    } else {
        CopyImageReply::Error("Could not copy image.".to_owned())
    }
}

fn parse_app_frame_mount_reply(val: &Value) -> Option<AppFrameMountReply> {
    let origin = val.get("origin")?.as_str()?.to_owned();
    let card_path = val.get("cardPath").and_then(Value::as_str).unwrap_or("").to_owned();
    Some(AppFrameMountReply { origin, card_path })
}

/// The whole reply to a frame node's own mount: main's reason is kept, so the frame can say it and
/// try again when its app moves.
fn parse_app_frame_mount_result(val: &Value) -> DesignAppFrameMountResult {
    let unavailable = DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::Unavailable };
    serde_json::from_value(val.clone()).unwrap_or(unavailable)
}

fn parse_duplicate_page_reply(val: &Value) -> DuplicateAppPageReply {
    let path = |key: &str| val.get(key).and_then(Value::as_str).map(ToOwned::to_owned);
    match parse_app_page_variant_reply(val) {
        AppPageVariantReply::Placed { file, .. } => DuplicateAppPageReply::Ok { file },
        AppPageVariantReply::Error(err) => DuplicateAppPageReply::Error {
            error: parse_page_action_error(&err),
            kept: path("kept"),
            empty: path("empty"),
        },
    }
}

pub(super) fn parse_app_page_variant_reply(val: &Value) -> AppPageVariantReply {
    if let (Some(id), Some(page_id), Some(route), Some(file)) = (
        val.get("placed").and_then(Value::as_str),
        val.get("pageId").and_then(Value::as_str),
        val.get("route").and_then(Value::as_str),
        val.get("file").and_then(Value::as_str),
    ) {
        AppPageVariantReply::Placed {
            id: id.to_owned(),
            page_id: page_id.to_owned(),
            route: route.to_owned(),
            file: file.to_owned(),
        }
    } else {
        let err = val.get("error").and_then(Value::as_str).unwrap_or("unavailable").to_owned();
        AppPageVariantReply::Error(err)
    }
}

pub(super) fn parse_app_page_trash_reply(val: &Value) -> AppPageTrashReply {
    if let (Some(file), Some(route), Some(revision)) = (
        val.get("trashed").and_then(Value::as_str),
        val.get("route").and_then(Value::as_str),
        val.get("revision").and_then(Value::as_u64),
    ) {
        let removed = val
            .get("removed")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
            .unwrap_or_default();
        AppPageTrashReply::Trashed { file: file.to_owned(), route: route.to_owned(), removed, revision }
    } else {
        let err = val.get("error").and_then(Value::as_str).unwrap_or("unavailable").to_owned();
        if val.get("restore").and_then(Value::as_str) == Some("failed") {
            return AppPageTrashReply::RestoreFailed(err);
        }
        AppPageTrashReply::Error(err)
    }
}

pub(super) fn parse_app_adopt_plan_reply(val: &Value) -> Option<AdoptPlan> {
    let plan = val.get("plan")?;
    let n = plan.get("n").and_then(Value::as_u64).and_then(|v| u8::try_from(v).ok())?;
    let original = plan.get("original")?;
    let direction = plan.get("direction")?;
    let trashed_routes = plan
        .get("trashed")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let route = item.get("route")?.as_str()?.to_owned();
                    let file = item.get("file")?.as_str()?.to_owned();
                    Some((route, file))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(AdoptPlan {
        n,
        original_frame_id: original.get("frameId")?.as_str()?.to_owned(),
        original_route: original.get("route")?.as_str()?.to_owned(),
        original_file: original.get("file")?.as_str()?.to_owned(),
        direction_frame_id: direction.get("frameId")?.as_str()?.to_owned(),
        direction_route: direction.get("route")?.as_str()?.to_owned(),
        direction_file: direction.get("file")?.as_str()?.to_owned(),
        trashed_routes,
    })
}

fn refusal_at(val: &Value) -> Option<RefusalAt> {
    let text = |key: &str| val.get(key).and_then(Value::as_str).map(ToOwned::to_owned);
    let at = RefusalAt { route: text("route"), file: text("file") };
    (at.route.is_some() || at.file.is_some()).then_some(at)
}

fn parse_design_adopt_plan(val: &Value) -> Option<DesignAdoptPlan> {
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(ToOwned::to_owned);
    let count = |key: &str| val.get(key).and_then(Value::as_u64).and_then(|v| usize::try_from(v).ok());
    let frame = |key: &str| {
        let f = val.get(key)?;
        Some(AdoptPlanFrame { frame_id: text(f, "frameId")?, route: text(f, "route")?, file: text(f, "file")? })
    };
    Some(DesignAdoptPlan {
        n: val.get("n").and_then(Value::as_u64).and_then(|v| u8::try_from(v).ok())?,
        original: frame("original")?,
        direction: frame("direction")?,
        trashed: val
            .get("trashed")?
            .as_array()?
            .iter()
            .map(|t| Some(AdoptPlanTrashed { route: text(t, "route")?, file: text(t, "file")? }))
            .collect::<Option<_>>()?,
        frames: count("frames")?,
        views: count("views")?,
    })
}

/// The whole reply to `designCanvas:appAdoptPlan`: the plan, or why main refuses.
fn parse_adopt_plan_answer(reply: Result<Value, String>) -> DesignAdoptPlanReply {
    let Ok(val) = reply else {
        return DesignAdoptPlanReply::Refused { error: DesignAdoptRefusal::Io, at: None };
    };
    if let Some(plan) = val.get("plan").and_then(parse_design_adopt_plan) {
        return DesignAdoptPlanReply::Plan(plan);
    }
    let error = val.get("error").and_then(Value::as_str).map_or(DesignAdoptRefusal::Unavailable, parse_adopt_refusal);
    DesignAdoptPlanReply::Refused { error, at: refusal_at(&val) }
}

/// The whole reply to `designCanvas:appAdopt`.
fn parse_adopt_result(reply: Result<Value, String>) -> DesignAdoptResult {
    let refused = |error| DesignAdoptResult::Error { error, plan: None, at: None, unrestored: Vec::new() };
    let Ok(val) = reply else { return refused(DesignAdoptRefusal::Io) };
    let files = |list: Option<&Value>| -> Vec<String> {
        let all = list.and_then(Value::as_array);
        all.map(|l| l.iter().filter_map(|f| f.as_str().map(ToOwned::to_owned)).collect()).unwrap_or_default()
    };
    match parse_app_adopt_reply(&val) {
        AppAdoptReply::Adopted { revision, file, n } => DesignAdoptResult::Adopted(DesignAdoptSuccess {
            original: file,
            trashed: files(val.get("adopted").and_then(|a| a.get("trashed"))),
            original_frame_id: val.get("originalFrameId").and_then(Value::as_str).unwrap_or_default().to_owned(),
            removed: files(val.get("removed")),
            revision,
            n,
        }),
        AppAdoptReply::Error(code) => DesignAdoptResult::Error {
            error: parse_adopt_refusal(&code),
            plan: val.get("plan").and_then(parse_design_adopt_plan),
            at: refusal_at(&val),
            unrestored: files(val.get("unrestored")),
        },
    }
}

pub(super) fn parse_app_adopt_reply(val: &Value) -> AppAdoptReply {
    if let (Some(revision), Some(file), Some(n)) = (
        val.get("revision").and_then(Value::as_u64),
        val.get("adopted").and_then(|a| a.get("original")).and_then(Value::as_str),
        val.get("n").and_then(Value::as_u64).and_then(|v| u8::try_from(v).ok()),
    ) {
        AppAdoptReply::Adopted { revision, file: file.to_owned(), n }
    } else {
        let err = val.get("error").and_then(Value::as_str).unwrap_or("unavailable").to_owned();
        AppAdoptReply::Error(err)
    }
}

pub(super) fn parse_place_styles_reply(val: &Value) -> PlaceStylesReply {
    let page_id = val.get("pageId").and_then(Value::as_str).unwrap_or("").to_owned();
    if let Some(id) = val.get("placed").and_then(Value::as_str) {
        return PlaceStylesReply::Placed { id: id.to_owned(), page_id };
    }
    if let Some(id) = val.get("already").and_then(Value::as_str) {
        return PlaceStylesReply::Already { id: id.to_owned(), page_id };
    }
    let err = val.get("error").and_then(Value::as_str).unwrap_or("unavailable").to_owned();
    PlaceStylesReply::Error(err)
}

fn parse_app_routes_answer(val: &Value) -> AppRoutesAnswer {
    let apps = val.get("apps").and_then(Value::as_array).map(|apps| {
        apps.iter()
            .filter_map(|app| {
                Some(AppRouteRootOption {
                    app_root: app.get("appRoot")?.as_str()?.to_owned(),
                    label: app.get("label")?.as_str()?.to_owned(),
                })
            })
            .collect::<Vec<_>>()
    });
    let list = val.get("list").and_then(|list| serde_json::from_value(list.clone()).ok());
    if let (Some(apps), Some(app_root), Some(list)) = (apps, val.get("appRoot").and_then(Value::as_str), list) {
        return AppRoutesAnswer::Loaded { apps, app_root: app_root.to_owned(), list };
    }
    let no_app = val.get("error").and_then(Value::as_str) == Some("no-app");
    AppRoutesAnswer::Error(if no_app { AppRoutesError::NoApp } else { AppRoutesError::Unavailable })
}

/// The picker's app list (`designAppApi.status` in `design-canvas.tsx`): candidates, then apps, then
/// the discovered app, each root once.
fn component_card_apps(snapshot: &ServerAppsSnapshot, discovered: Option<&str>) -> Vec<ComponentCardApp> {
    let mut apps: Vec<ComponentCardApp> = Vec::new();
    let mut add = |root: &str, framework: &str| {
        if apps.iter().any(|app| app.app_root == root) {
            return;
        }
        let text = design_app_root_text(root);
        let label = if framework.is_empty() { text } else { format!("{framework} · {text}") };
        apps.push(ComponentCardApp { app_root: root.to_owned(), label });
    };
    for candidate in &snapshot.candidates {
        add(&candidate.app_root, &candidate.framework_label);
    }
    for app in &snapshot.apps {
        add(&app.app_root, &app.framework_label);
    }
    if let Some(root) = discovered {
        add(root, "");
    }
    apps
}

fn parse_component_cards_place_answer(val: &Value) -> ComponentCardsPlaceAnswer {
    let ids = |key: &str| -> Option<Vec<String>> {
        Some(val.get(key)?.as_array()?.iter().filter_map(|id| id.as_str().map(str::to_owned)).collect())
    };
    if let Some(placed) = ids("placed") {
        return ComponentCardsPlaceAnswer::Placed {
            placed,
            already: ids("already").unwrap_or_default(),
            page_id: val.get("pageId").and_then(Value::as_str).unwrap_or_default().to_owned(),
            truncated: val.get("truncated").and_then(Value::as_bool) == Some(true),
        };
    }
    ComponentCardsPlaceAnswer::Error(match val.get("error").and_then(Value::as_str) {
        Some("no-app") => ComponentCardsPlaceError::NoApp,
        Some("bad-component") => ComponentCardsPlaceError::BadComponent,
        Some("not-found") => ComponentCardsPlaceError::NotFound,
        Some("full") => ComponentCardsPlaceError::Full,
        _ => ComponentCardsPlaceError::Unavailable,
    })
}

fn parse_app_route_place_answer(val: &Value) -> AppRoutePlaceAnswer {
    let page_id = val.get("pageId").and_then(Value::as_str).unwrap_or_default().to_owned();
    if let Some(id) = val.get("placed").and_then(Value::as_str) {
        return AppRoutePlaceAnswer::Placed { frame_id: id.to_owned(), page_id };
    }
    if let Some(id) = val.get("already").and_then(Value::as_str) {
        return AppRoutePlaceAnswer::Already { frame_id: id.to_owned(), page_id };
    }
    AppRoutePlaceAnswer::Error(match val.get("error").and_then(Value::as_str) {
        Some("bad-route") => AppRoutePlaceError::BadRoute,
        Some("unknown-root") => AppRoutePlaceError::UnknownRoot,
        Some("full") => AppRoutePlaceError::Full,
        _ => AppRoutePlaceError::Unavailable,
    })
}

fn parse_design_system_payload(app_root: &str, val: Value) -> DesignSystemPayload {
    let app_root = app_root.to_owned();
    let path = val.get("path").and_then(Value::as_str).map(str::to_owned);
    let reply = match val.get("status").and_then(Value::as_str) {
        Some("ok") => DesignSystemReply::Ok {
            app_root,
            path: path.unwrap_or_default(),
            hash: val.get("hash").and_then(Value::as_str).unwrap_or_default().to_owned(),
            tokens: val.get("tokens").and_then(|t| serde_json::from_value(t.clone()).ok()).unwrap_or_default(),
        },
        Some("missing") => DesignSystemReply::Missing { app_root },
        Some("too-large") => DesignSystemReply::TooLarge { app_root, path },
        Some("unreadable") => DesignSystemReply::Unreadable { app_root, path },
        Some("invalid") => DesignSystemReply::Invalid { app_root, path, tokens: Vec::new() },
        Some(status) => DesignSystemReply::Status { status: status.to_owned(), app_root },
        None => DesignSystemReply::Error(val.get("error").and_then(Value::as_str).unwrap_or("unavailable").to_owned()),
    };
    let refs = val.get("componentRefs").map(|refs| aiden_json::Value::from(refs.clone()));
    DesignSystemPayload { reply, component_refs: styles_component_refs(refs.as_ref()), wire: Some(val) }
}

impl DesignCanvasIpc for DesktopDesignCanvasIpc {
    fn bridge_id(&self) -> u64 {
        self.bridge_id.load(Ordering::Acquire)
    }

    fn post_frame_command(&mut self, frame_id: &str, payload: aiden_json::Value, origin: Option<&str>) {
        self.frame_posts.push((frame_id.to_owned(), payload, origin.map(str::to_owned)));
        if let Some(wake) = &self.wake {
            wake();
        }
    }

    fn first_request_id(&self) -> u64 {
        (self.request_ranges.fetch_add(1, Ordering::AcqRel) << 32) | 1
    }

    fn get(&mut self, req_id: u64, chat_id: &str) -> IpcDispatch<Result<DesignCanvas, String>> {
        let runtime = Arc::clone(&self.runtime);
        let chat = chat_id.to_owned();
        let workspace_hint = self.workspace_for_chat(chat_id);
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let result = runtime
                .chat_canvases
                .get(&chat, Some(&workspace_hint))
                .await
                .map(|read| read.doc)
                .map_err(|e| e.to_string());
            drop(tx.send(DesignUiEvent::GetReply { req_id, result }));
            if let Some(w) = wake {
                w();
            }
        });
        IpcDispatch::Pending
    }

    fn save(
        &mut self,
        req_id: u64,
        chat_id: &str,
        doc: &DesignCanvas,
        base_revision: u64,
        options: &DesignCanvasSaveOptions,
    ) -> IpcDispatch<DesignCanvasSaveReply> {
        let runtime = Arc::clone(&self.runtime);
        let chat = chat_id.to_owned();
        let doc_owned = doc.clone();
        let sender_id = self.sender_id.clone();
        let workspace_id = if options.workspace_id.is_empty() {
            self.workspace_for_chat(chat_id)
        } else {
            options.workspace_id.clone()
        };
        let undone_routes: HashSet<String> = options.undone_routes.clone().unwrap_or_default().into_iter().collect();
        let undone_cards: HashSet<String> = options.undone_cards.clone().unwrap_or_default().into_iter().collect();
        // An undo or redo that this save commits moves its page files too, as main's own save does.
        let on_committed = runtime.page_ledger.clone().map(|ledger| {
            let (workspace, chat) = (workspace_id.clone(), chat.clone());
            let undone = options.undone_routes.clone().unwrap_or_default();
            let redone = options.redone_routes.clone().unwrap_or_default();
            let reconciler = Arc::clone(&runtime);
            let hook: OnCommittedHook<'static> = Box::new(move |committed: DesignCanvas| {
                ledger.begin_background_reconcile();
                reconciler.spawn(async move {
                    ledger.reconcile(&workspace, &chat, &committed, &undone, &redone).await;
                    ledger.end_background_reconcile();
                });
            });
            hook
        });
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let saved = runtime
                .chat_canvases
                .save(
                    &chat,
                    &doc_owned,
                    base_revision,
                    ChatSaveOptions {
                        undone_routes,
                        undone_cards,
                        workspace_id: Some(workspace_id.clone()),
                        on_committed,
                    },
                )
                .await;
            let reply = match saved {
                Ok(res) => match res.result {
                    DesignCanvasSaveResult::Ok { revision, chat_pages, named_for } => {
                        runtime.refused_workspaces.clear(&sender_id, &res.workspace_id);
                        runtime.emit_notification(DesignRuntimeNotification::CanvasUpdated(
                            aiden_design_canvas::canvas_store::store::DesignCanvasUpdated {
                                workspace_id: res.workspace_id,
                                chat_id: chat,
                                revision,
                                aiden_turn: None,
                                step: None,
                            },
                        ));
                        DesignCanvasSaveReply::Ok {
                            revision,
                            chat_pages: chat_pages.map(|m| m.into_iter().collect()),
                            named_for: named_for.map(|m| m.into_iter().collect()),
                        }
                    }
                    DesignCanvasSaveResult::Conflict { doc } => DesignCanvasSaveReply::Conflict { doc },
                    DesignCanvasSaveResult::Moved { workspace_id } => {
                        runtime.refused_workspaces.clear(&sender_id, &res.workspace_id);
                        DesignCanvasSaveReply::Moved { workspace_id }
                    }
                    DesignCanvasSaveResult::Invalid { issues } => {
                        runtime.refused_workspaces.mark(&sender_id, &res.workspace_id);
                        DesignCanvasSaveReply::Invalid { issues }
                    }
                },
                Err(err) => DesignCanvasSaveReply::TransportError { message: err.to_string() },
            };
            drop(tx.send(DesignUiEvent::SaveReply { req_id, reply }));
            if let Some(w) = wake {
                w();
            }
        });
        IpcDispatch::Pending
    }

    fn capture_component_snapshot(&mut self, ticket: u64, chat_id: &str, frame_id: &str) {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!(chat_id), json!(frame_id)];
        self.reply_with(async move {
            let answer = ipc.invoke("designCanvas:captureComponentSnapshot", ev, args).await;
            let result = answer
                .ok()
                .and_then(|val| serde_json::from_value(val).ok())
                .unwrap_or(ComponentSnapshotResult::Err { error: ComponentSnapshotError::Failed });
            DesignUiEvent::ComponentSnapshotReply { ticket, result }
        });
    }

    fn cancel_component_snapshots(&mut self, chat_id: &str, frame_ids: Option<&[String]>) {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!(chat_id), json!(frame_ids)];
        self.runtime.spawn(async move {
            drop(ipc.invoke("designCanvas:cancelComponentSnapshots", ev, args).await);
        });
    }

    fn clear_refused(&mut self, workspace_id: &str) {
        self.runtime.refused_workspaces.clear(&self.sender_id, workspace_id);
    }

    fn get_kept_view(&mut self, chat_id: &str) -> Option<KeptDesignView> {
        let ws = self.workspace_for_chat(chat_id);
        let views = self.runtime.views.clone();
        let chat = chat_id.to_owned();
        self.runtime.block_on_runtime(kept_view_of(views, chat, ws)).ok().flatten()
    }

    fn get_kept_view_dispatch(&mut self, req_id: u64, chat_id: &str) -> IpcDispatch<Option<KeptDesignView>> {
        if chat_id.is_empty() {
            return IpcDispatch::Ready(None);
        }
        let kept = kept_view_of(self.runtime.views.clone(), chat_id.to_owned(), self.workspace_for_chat(chat_id));
        self.reply_with(async move { DesignUiEvent::KeptViewReply { req_id, kept: kept.await } });
        IpcDispatch::Pending
    }

    fn report_view(&mut self, report: &DesignViewReport) {
        let ws_fallback = self.workspace_for_chat(&report.chat_id);
        drop(self.view_report_tx.send((report.chat_id.clone(), ws_fallback, report.payload.clone())));
    }

    fn request_grant(&mut self, generation: u64, chat_id: &str) -> IpcDispatch<GrantReply> {
        let runtime = Arc::clone(&self.runtime);
        let chat = chat_id.to_owned();
        let ws = self.workspace_for_chat(chat_id);
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let grant = runtime
                .workspace_record(&ws)
                .and_then(|w| w.folder_path)
                .map(|root| runtime.grants.issue(&chat, &root.to_string_lossy()));
            let v2_backup_dir = runtime.chat_canvases.consume_v2_backup_notice(None).await.ok().flatten();
            drop(tx.send(DesignUiEvent::GrantReply { generation, reply: GrantReply { grant, v2_backup_dir } }));
            if let Some(w) = wake {
                w();
            }
        });
        IpcDispatch::Pending
    }

    fn watch_files(&mut self, chat_id: &str, paths: &[String]) {
        let runtime = Arc::clone(&self.runtime);
        let chat = chat_id.to_owned();
        let ws = self.workspace_for_chat(chat_id);
        let owned_paths: Vec<String> = paths.to_vec();
        self.runtime.spawn(async move {
            if owned_paths.is_empty() {
                runtime.file_watcher.clear(&chat);
                return;
            }
            if let Some(root) = runtime.workspace_record(&ws).and_then(|w| w.folder_path) {
                let refs: Vec<&str> = owned_paths.iter().map(String::as_str).collect();
                runtime.file_watcher.set(&chat, &root, &refs).await;
            }
        });
    }

    fn pick_file(&mut self, chat_id: &str, kind: &str) -> PickFileReply {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!(chat_id), json!(kind)];
        match self.runtime.block_on_runtime(async move { ipc.invoke("designCanvas:pickFile", ev, args).await }) {
            Ok(Ok(val)) => parse_pick_file_reply(&val),
            Ok(Err(msg)) | Err(msg) => PickFileReply::Error(msg),
        }
    }

    /// The dialog opens on the UI thread, so a press there never waits for its answer.
    fn pick_file_dispatch(&mut self, req_id: u64, chat_id: &str, kind: &str) -> IpcDispatch<PickFileReply> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let args = vec![json!(chat_id), json!(kind)];
        self.runtime.spawn(async move {
            let reply = match ipc.invoke("designCanvas:pickFile", ev, args).await {
                Ok(val) => parse_pick_file_reply(&val),
                Err(msg) => PickFileReply::Error(msg),
            };
            drop(tx.send(DesignUiEvent::PickFileReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn edit_page_text_dispatch(
        &mut self,
        req_id: u64,
        chat_id: &str,
        frame_id: &str,
        changes: &[DesignTextChange],
        stamp: Option<&str>,
    ) -> IpcDispatch<Result<(), String>> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let mut args = vec![json!(chat_id), json!(frame_id), json!(changes)];
        if let Some(stamp) = stamp {
            args.push(json!(stamp));
        }
        self.reply_with(async move {
            let reply = ipc.invoke("designCanvas:editText", ev, args).await;
            DesignUiEvent::TextEditReply { req_id, reply: parse_text_edit_reply(reply) }
        });
        IpcDispatch::Pending
    }

    fn load_artifact(&mut self, chat_id: &str, media_id: &str) -> Option<ArtifactSrcReply> {
        let (title, src) = self.runtime.read_html_artifact(chat_id, media_id)?;
        Some(ArtifactSrcReply { title, src })
    }

    fn capture_rect(&mut self, req_id: u64, x: f64, y: f64, w: f64, h: f64) -> IpcDispatch<Option<String>> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let args = vec![json!({ "x": x, "y": y, "width": w, "height": h })];
        self.runtime.spawn(async move {
            let data_url =
                ipc.invoke("designCanvas:capture", ev, args).await.ok().and_then(|v| parse_capture_rect_reply(&v));
            drop(tx.send(DesignUiEvent::CaptureReply { req_id, data_url }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn copy_image(&mut self, x: f64, y: f64, w: f64, h: f64, capturing_chrome: bool) -> CopyImageReply {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!({ "x": x, "y": y, "width": w, "height": h, "capturingChrome": capturing_chrome })];
        match self.runtime.block_on_runtime(async move { ipc.invoke("designCanvas:copyImage", ev, args).await }) {
            Ok(Ok(val)) => parse_copy_image_reply(&val),
            Ok(Err(msg)) | Err(msg) => CopyImageReply::Error(msg),
        }
    }

    fn copy_image_dispatch(
        &mut self,
        req_id: u64,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        capturing_chrome: bool,
    ) -> IpcDispatch<CopyImageReply> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!({ "x": x, "y": y, "width": w, "height": h, "capturingChrome": capturing_chrome })];
        self.reply_with(async move {
            let reply = match ipc.invoke("designCanvas:copyImage", ev, args).await {
                Ok(val) => parse_copy_image_reply(&val),
                Err(msg) => CopyImageReply::Error(msg),
            };
            DesignUiEvent::CopyImageReply { req_id, reply }
        });
        IpcDispatch::Pending
    }

    fn apps_snapshot(&self) -> DesignAppsSnapshot {
        let ws = lock_unpoisoned(&self.active_workspace_id).clone();
        if let Some(cached) = lock_unpoisoned(&self.cached_apps).get(&ws).cloned() {
            return cached;
        }
        DesignAppsSnapshot {
            workspace_id: ws,
            target: DesignAppsTarget::None,
            apps: Vec::new(),
            candidates: Vec::new(),
            chosen: Vec::new(),
        }
    }

    fn board_running(&self, app_root: &str) -> bool {
        let ws = lock_unpoisoned(&self.active_workspace_id).clone();
        if ws.is_empty() {
            return false;
        }
        self.runtime
            .board_servers
            .status_of(&ws, app_root)
            .is_some_and(|st| st.phase == aiden_design_core::design_app::DesignAppPhase::Running)
    }

    fn board_snapshot(&self, app_root: &str) -> Option<DesignBoardSnapshot> {
        let ws = lock_unpoisoned(&self.active_workspace_id).clone();
        if ws.is_empty() {
            return None;
        }
        if let Some(cached) = lock_unpoisoned(&self.cached_boards).get(&ws).cloned()
            && (app_root.is_empty() || cached.boards.iter().any(|b| b.app_root == app_root))
        {
            return Some(cached);
        }
        let status = self.runtime.board_servers.status_of(&ws, app_root)?;
        Some(DesignBoardSnapshot { workspace_id: ws, boards: vec![status] })
    }

    fn start_board(&mut self, chat_id: &str, app_root: &str) {
        let boards = self.runtime.board_servers.clone();
        let ws = self.workspace_for_chat(chat_id);
        let input = BoardStartInput {
            chat_id: chat_id.to_owned(),
            workspace_id: ws,
            app_root: app_root.to_owned(),
            by: DesignStartedBy::Person,
            owner: self.board_owner(),
            signal: None,
        };
        self.runtime.spawn(async move {
            let _ = boards.start(input).await;
        });
    }

    fn start_app(&mut self, chat_id: &str, app_root: &str) {
        let srv = self.runtime.app_servers.clone();
        let ws = self.workspace_for_chat(chat_id);
        let permission = self.runtime.workspace_permission(&ws);
        let input = DesignAppStartInput {
            workspace_id: ws,
            app_root: (!app_root.is_empty()).then(|| app_root.to_owned()),
            by: ActionActor::Person,
            chat_id: chat_id.to_owned(),
            owner: self.app_owner(),
            permission,
            install: None,
            signal: None,
        };
        self.runtime.spawn(async move {
            let _ = srv.start(input).await;
        });
    }

    fn retry_app(&mut self, chat_id: &str, app_root: &str) {
        let srv = self.runtime.app_servers.clone();
        let ws = self.workspace_for_chat(chat_id);
        let permission = self.runtime.workspace_permission(&ws);
        let input = DesignAppStartInput {
            workspace_id: ws,
            app_root: (!app_root.is_empty()).then(|| app_root.to_owned()),
            by: ActionActor::Person,
            chat_id: chat_id.to_owned(),
            owner: self.app_owner(),
            permission,
            install: None,
            signal: None,
        };
        self.runtime.spawn(async move {
            let _ = srv.retry(input).await;
        });
    }

    fn app_frame_mount(&mut self, chat_id: &str, frame_id: &str) -> Option<AppFrameMountReply> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!(chat_id), json!({ "frameId": frame_id, "mountToken": fresh_mount_token() })];
        let val = self
            .runtime
            .block_on_runtime(async move { ipc.invoke("designCanvas:appFrameMount", ev, args).await })
            .ok()?
            .ok()?;
        parse_app_frame_mount_reply(&val)
    }

    fn app_frame_mount_dispatch(
        &mut self,
        req_id: u64,
        chat_id: &str,
        frame_id: &str,
    ) -> IpcDispatch<Option<AppFrameMountReply>> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let args = vec![json!(chat_id), json!({ "frameId": frame_id, "mountToken": fresh_mount_token() })];
        self.runtime.spawn(async move {
            let reply = ipc
                .invoke("designCanvas:appFrameMount", ev, args)
                .await
                .ok()
                .and_then(|v| parse_app_frame_mount_reply(&v));
            drop(tx.send(DesignUiEvent::AppFrameMountReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn app_frame_mount_tokened(
        &mut self,
        req_id: u64,
        chat_id: &str,
        frame_id: &str,
        mount_token: &str,
    ) -> IpcDispatch<DesignAppFrameMountResult> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let args = vec![json!(chat_id), json!({ "frameId": frame_id, "mountToken": mount_token })];
        self.runtime.spawn(async move {
            let result = match ipc.invoke("designCanvas:appFrameMount", ev, args).await {
                Ok(val) => parse_app_frame_mount_result(&val),
                Err(_) => DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::Unavailable },
            };
            drop(tx.send(DesignUiEvent::AppFrameMountResult { req_id, result }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn add_app_view(
        &mut self,
        req_id: u64,
        chat_id: &str,
        frame_id: &str,
        size: AppViewSize,
    ) -> IpcDispatch<AddAppViewReply> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let request = match size {
            AppViewSize::Device(device) => json!({ "frameId": frame_id, "device": device.as_str() }),
            AppViewSize::Custom(size) => json!({ "frameId": frame_id, "width": size.width, "height": size.height }),
        };
        let args = vec![json!(chat_id), request];
        self.runtime.spawn(async move {
            let reply = match ipc.invoke("designCanvas:addAppView", ev, args).await {
                Ok(val) => match val.get("error").and_then(Value::as_str) {
                    None => AddAppViewReply::Ok,
                    Some("bad-size") => AddAppViewReply::BadSize,
                    Some(code) => AddAppViewReply::Error(parse_page_action_error(code)),
                },
                Err(_) => AddAppViewReply::Error(PageActionError::Unavailable),
            };
            drop(tx.send(DesignUiEvent::AddAppViewReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn app_page_variant(&mut self, chat_id: &str, frame_id: &str) -> AppPageVariantReply {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!(chat_id), json!({ "frameId": frame_id })];
        match self.runtime.block_on_runtime(async move { ipc.invoke("designCanvas:appPageVariant", ev, args).await }) {
            Ok(Ok(val)) => parse_app_page_variant_reply(&val),
            Ok(Err(msg)) | Err(msg) => AppPageVariantReply::Error(msg),
        }
    }

    fn app_page_variant_dispatch(
        &mut self,
        req_id: u64,
        chat_id: &str,
        frame_id: &str,
    ) -> IpcDispatch<AppPageVariantReply> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let args = vec![json!(chat_id), json!({ "frameId": frame_id })];
        self.runtime.spawn(async move {
            let reply = match ipc.invoke("designCanvas:appPageVariant", ev, args).await {
                Ok(val) => parse_duplicate_page_reply(&val),
                Err(_) => DuplicateAppPageReply::Error { error: PageActionError::Io, kept: None, empty: None },
            };
            drop(tx.send(DesignUiEvent::PageVariantReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn app_page_trash(&mut self, req_id: u64, chat_id: &str, frame_id: &str) -> IpcDispatch<AppPageTrashReply> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let args = vec![json!(chat_id), json!({ "frameId": frame_id })];
        self.runtime.spawn(async move {
            let reply = match ipc.invoke("designCanvas:appPageTrash", ev, args).await {
                Ok(val) => parse_app_page_trash_reply(&val),
                Err(msg) => AppPageTrashReply::Error(msg),
            };
            drop(tx.send(DesignUiEvent::TrashReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn app_adopt_plan(&mut self, chat_id: &str, frame_id: &str) -> Option<AdoptPlan> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!(chat_id), json!({ "frameId": frame_id })];
        let val = self
            .runtime
            .block_on_runtime(async move { ipc.invoke("designCanvas:appAdoptPlan", ev, args).await })
            .ok()?
            .ok()?;
        parse_app_adopt_plan_reply(&val)
    }

    fn app_adopt_plan_dispatch(
        &mut self,
        req_id: u64,
        chat_id: &str,
        frame_id: &str,
    ) -> IpcDispatch<Option<AdoptPlan>> {
        // The whole answer, refusal included, is what the shell settles a plan request with.
        let _ = self.app_adopt_plan_answer(req_id, chat_id, frame_id);
        IpcDispatch::Pending
    }

    fn app_adopt_plan_answer(
        &mut self,
        req_id: u64,
        chat_id: &str,
        frame_id: &str,
    ) -> IpcDispatch<Option<DesignAdoptPlanReply>> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let args = vec![json!(chat_id), json!({ "frameId": frame_id })];
        self.runtime.spawn(async move {
            let reply = parse_adopt_plan_answer(ipc.invoke("designCanvas:appAdoptPlan", ev, args).await);
            drop(tx.send(DesignUiEvent::AdoptPlanReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn app_adopt_exec(&mut self, req_id: u64, request: &AdoptExecuteRequest) -> IpcDispatch<DesignAdoptResult> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let args = vec![
            json!(request.chat_id),
            json!({
                "frameId": request.frame_id,
                "workspaceId": request.workspace_id,
                "expect": { "original": request.expect.original, "trashed": request.expect.trashed },
            }),
        ];
        self.runtime.spawn(async move {
            let reply = parse_adopt_result(ipc.invoke("designCanvas:appAdopt", ev, args).await);
            drop(tx.send(DesignUiEvent::AdoptReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn design_system(&mut self, chat_id: &str, app_root: &str) -> Option<DesignSystemPayload> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!({ "chatId": chat_id, "appRoot": app_root })];
        let val = self
            .runtime
            .block_on_runtime(async move { ipc.invoke("designCanvas:designSystem", ev, args).await })
            .ok()?
            .ok()?;
        Some(parse_design_system_payload(app_root, val))
    }

    fn design_system_dispatch(
        &mut self,
        req_id: u64,
        chat_id: &str,
        app_root: &str,
    ) -> IpcDispatch<Option<DesignSystemPayload>> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!({ "chatId": chat_id, "appRoot": app_root })];
        let root = app_root.to_owned();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let answer = ipc.invoke("designCanvas:designSystem", ev, args).await.ok();
            let payload = answer.map(|val| parse_design_system_payload(&root, val));
            drop(tx.send(DesignUiEvent::InspectDesignSystemReply { req_id, payload }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    /// Whether a family is installed, as the Styles probe asks it: `72px "Family", fallback` against
    /// `72px fallback`. Rune draws a family it can't find in the sans slot, so both fallbacks are it.
    fn measure_font(&mut self, font: &str, text: &str) -> Result<f64, String> {
        let families = font.split_once("px ").map(|(_, families)| families).ok_or("No font size.")?;
        let mut style = rune::TextStyle::new(72.0, 400.0);
        if let Some((name, _)) = families.rsplit_once(", ") {
            style.family = aiden_feature_design_mode::nodes::styles_node::named_family(name);
        }
        Ok(f64::from(rune::text::measure(text, &[], style, None).0))
    }

    fn styles_watch(&mut self, chat_id: &str, seq: u64, app_roots: &[String]) -> StylesWatchAnswer {
        let ws = self.workspace_for_chat(chat_id);
        let watcher = self.runtime.design_md_watcher.clone();
        let chat = chat_id.to_owned();
        let roots: Vec<String> = app_roots.to_vec();
        match self.runtime.block_on_runtime(async move {
            let refs: Vec<&str> = roots.iter().map(String::as_str).collect();
            watcher.set(&chat, &ws, seq, &refs).await
        }) {
            Ok(res) => StylesWatchAnswer::Ok { failed: res.failed },
            Err(_) => StylesWatchAnswer::Ok { failed: app_roots.to_vec() },
        }
    }

    fn styles_watch_dispatch(
        &mut self,
        chat_id: &str,
        seq: u64,
        app_roots: &[String],
    ) -> IpcDispatch<StylesWatchAnswer> {
        let ws = self.workspace_for_chat(chat_id);
        let watcher = self.runtime.design_md_watcher.clone();
        let chat = chat_id.to_owned();
        let roots: Vec<String> = app_roots.to_vec();
        let runtime = Arc::clone(&self.runtime);
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let refs: Vec<&str> = roots.iter().map(String::as_str).collect();
            let res = watcher.set(&chat, &ws, seq, &refs).await;
            drop(tx.send(DesignUiEvent::StylesWatchReply {
                seq,
                answer: StylesWatchAnswer::Ok { failed: res.failed.clone() },
            }));
            if let Some(wk) = wake {
                wk();
            }
            // The frame read its system while the folders were still being pinned, so a file that
            // changed in between reached neither. Read once more now that the watch is in place.
            for app_root in roots.into_iter().filter(|root| !res.failed.contains(root)) {
                runtime.emit_notification(DesignRuntimeNotification::DesignSystemChanged(DesignSystemChanged {
                    workspace_id: ws.clone(),
                    app_root,
                    watch_failed: false,
                }));
            }
        });
        IpcDispatch::Pending
    }

    fn place_styles(
        &mut self,
        req_id: u64,
        chat_id: &str,
        app_root: &str,
        page_id: &str,
    ) -> IpcDispatch<PlaceStylesReply> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let args = vec![json!(chat_id), json!({ "appRoot": app_root, "pageId": page_id })];
        self.runtime.spawn(async move {
            let reply = match ipc.invoke("designCanvas:placeStyles", ev, args).await {
                Ok(val) => parse_place_styles_reply(&val),
                Err(msg) => PlaceStylesReply::Error(msg),
            };
            drop(tx.send(DesignUiEvent::PlaceStylesReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn app_routes(&mut self, req_id: u64, chat_id: &str, app_root: Option<&str>) -> IpcDispatch<AppRoutesAnswer> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let args = vec![json!(chat_id), app_root.map_or_else(|| json!({}), |root| json!({ "appRoot": root }))];
        self.runtime.spawn(async move {
            let reply = ipc
                .invoke("designCanvas:appRoutes", ev, args)
                .await
                .map_or(AppRoutesAnswer::Error(AppRoutesError::Unavailable), |val| parse_app_routes_answer(&val));
            drop(tx.send(DesignUiEvent::AppRoutesReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn place_app_route(
        &mut self,
        req_id: u64,
        chat_id: &str,
        request: &AppRoutePlaceRequest,
    ) -> IpcDispatch<AppRoutePlaceAnswer> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let mut req = json!({ "appRoot": request.app_root, "route": request.route, "pageId": request.page_id });
        if let Some(size) = request.view_size {
            req["viewSize"] = json!({ "w": size.w, "h": size.h });
        }
        let args = vec![json!(chat_id), req];
        self.runtime.spawn(async move {
            let reply = ipc
                .invoke("designCanvas:placeAppRoute", ev, args)
                .await
                .map_or(AppRoutePlaceAnswer::Error(AppRoutePlaceError::Unavailable), |val| {
                    parse_app_route_place_answer(&val)
                });
            drop(tx.send(DesignUiEvent::PlaceAppRouteReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn component_cards(
        &mut self,
        req_id: u64,
        chat_id: &str,
        app_root: Option<&str>,
    ) -> IpcDispatch<ComponentCardsLoadAnswer> {
        let workspace_id = self.workspace_for_chat(chat_id);
        let Some(root) = self.runtime.workspace_record(&workspace_id).and_then(|w| w.folder_path) else {
            return IpcDispatch::Ready(ComponentCardsLoadAnswer::Error(ComponentCardsLoadError::Unavailable));
        };
        let runtime = Arc::clone(&self.runtime);
        let app_root = app_root.map(str::to_owned);
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let snapshot = runtime.app_servers.snapshot(&workspace_id).await;
            let found = tokio::task::spawn_blocking(move || {
                crate::design::tools::tool_component_discovery(
                    runtime.discover_workspace_components(&root, app_root.as_deref()),
                )
            })
            .await;
            let reply = found.map_or(
                ComponentCardsLoadAnswer::Error(ComponentCardsLoadError::Unavailable),
                |(discovered, discovery)| ComponentCardsLoadAnswer::Loaded {
                    apps: component_card_apps(&snapshot, discovered.as_deref()),
                    discovery,
                },
            );
            drop(tx.send(DesignUiEvent::ComponentCardsReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn place_component_cards(
        &mut self,
        req_id: u64,
        chat_id: &str,
        request: &ComponentCardPlacerRequest,
    ) -> IpcDispatch<ComponentCardsPlaceAnswer> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let boards = self.runtime.board_servers.clone();
        let board = BoardStartInput {
            chat_id: chat_id.to_owned(),
            workspace_id: self.workspace_for_chat(chat_id),
            app_root: request.app_root.clone(),
            by: DesignStartedBy::Person,
            owner: self.board_owner(),
            signal: None,
        };
        let mut req = json!({
            "appRoot": request.app_root,
            "componentFile": request.component_file,
            "pageId": request.page_id,
            "evenIfRemoved": request.even_if_removed,
        });
        if let Some(name) = &request.export_name {
            req["exportName"] = json!(name);
        }
        if let Some(size) = request.view_size {
            req["viewSize"] = json!({ "w": size.w, "h": size.h });
        }
        let args = vec![json!(chat_id), req];
        self.runtime.spawn(async move {
            let reply = ipc
                .invoke("designCanvas:placeComponents", ev, args)
                .await
                .map_or(ComponentCardsPlaceAnswer::Error(ComponentCardsPlaceError::Unavailable), |val| {
                    parse_component_cards_place_answer(&val)
                });
            let start = matches!(&reply, ComponentCardsPlaceAnswer::Placed { placed, already, .. }
                if !placed.is_empty() || !already.is_empty());
            drop(tx.send(DesignUiEvent::PlaceComponentCardsReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
            if start {
                let _ = boards.start(board).await;
            }
        });
        IpcDispatch::Pending
    }

    fn crash_log_lines(&mut self, req_id: u64, chat_id: &str, app_root: &str) -> IpcDispatch<Vec<String>> {
        const READ_BYTES: usize = 16_384;
        let servers = self.runtime.app_servers.clone();
        let workspace_id = self.workspace_for_chat(chat_id);
        let app_root = app_root.to_owned();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        self.runtime.spawn(async move {
            let handle = tokio::runtime::Handle::current();
            let lines = tokio::task::spawn_blocking(move || {
                read_last_log_lines(|query| {
                    let options =
                        DesignAppLogsOptions { after: Some(query.after), run: query.run, max_bytes: READ_BYTES };
                    let logs = handle.block_on(servers.logs(&workspace_id, &app_root, options));
                    Some(CardLogs {
                        run: logs.run,
                        text: logs.text,
                        from: logs.from,
                        next: logs.next,
                        end: logs.end,
                        truncated: logs.truncated,
                    })
                })
            })
            .await
            .unwrap_or_default();
            drop(tx.send(DesignUiEvent::CrashLogLines { req_id, lines }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn place_components(
        &mut self,
        chat_id: &str,
        app_root: &str,
        component_file: &str,
        export_name: Option<&str>,
    ) -> PlaceComponentsReply {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = place_components_args(chat_id, app_root, component_file, export_name);
        match self.runtime.block_on_runtime(async move { ipc.invoke("designCanvas:placeComponents", ev, args).await }) {
            Ok(reply) => parse_place_components_reply(reply),
            Err(msg) => PlaceComponentsReply::Error(msg),
        }
    }

    fn place_components_dispatch(
        &mut self,
        req_id: u64,
        chat_id: &str,
        app_root: &str,
        component_file: &str,
        export_name: Option<&str>,
    ) -> IpcDispatch<PlaceComponentsReply> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = place_components_args(chat_id, app_root, component_file, export_name);
        self.reply_with(async move {
            let reply = parse_place_components_reply(ipc.invoke("designCanvas:placeComponents", ev, args).await);
            DesignUiEvent::PlaceComponentsReply { req_id, reply }
        });
        IpcDispatch::Pending
    }

    fn read_source(&mut self, chat_id: &str, frame_id: &str) -> FrameSourceReply {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!(chat_id), json!(frame_id)];
        match self.runtime.block_on_runtime(async move { ipc.invoke("designCanvas:source", ev, args).await }) {
            Ok(reply) => parse_source_reply(reply),
            Err(msg) => FrameSourceReply::Error(msg),
        }
    }

    fn read_image_dispatch(&mut self, req_id: u64, src: &str) -> IpcDispatch<Option<String>> {
        let broker = Arc::clone(&self.runtime.page_broker);
        let src = src.to_owned();
        self.reply_with(async move {
            let picture = broker.read_image(src).await;
            DesignUiEvent::ImageReply { req_id, picture }
        });
        IpcDispatch::Pending
    }

    fn read_source_dispatch(&mut self, req_id: u64, chat_id: &str, frame_id: &str) -> IpcDispatch<FrameSourceReply> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!(chat_id), json!(frame_id)];
        self.reply_with(async move {
            let reply = parse_source_reply(ipc.invoke("designCanvas:source", ev, args).await);
            DesignUiEvent::SourceReply { req_id, reply }
        });
        IpcDispatch::Pending
    }

    fn element_source_dispatch(
        &mut self,
        req_id: u64,
        chat_id: &str,
        frame_id: &str,
        path: &str,
        line: Option<i64>,
        base: Option<&str>,
    ) -> IpcDispatch<Option<ResolvedSource>> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let mut req = serde_json::Map::new();
        req.insert("frameId".to_owned(), json!(frame_id));
        req.insert("path".to_owned(), json!(path));
        if let Some(l) = line {
            req.insert("line".to_owned(), json!(l));
        }
        if let Some(b) = base {
            req.insert("base".to_owned(), json!(b));
        }
        let args = vec![json!(chat_id), Value::Object(req)];
        self.runtime.spawn(async move {
            let resolved = ipc.invoke("designCanvas:elementSource", ev, args).await.ok().and_then(|val| {
                let p = val.get("path")?.as_str()?.to_owned();
                let l = val.get("line").and_then(Value::as_i64);
                Some(ResolvedSource { path: p, line: l })
            });
            drop(tx.send(DesignUiEvent::ElementSourceReply { req_id, resolved }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn download(&mut self, chat_id: &str, frame_id: &str, format: DesignExportFormat) {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let args = vec![json!(chat_id), json!(frame_id), json!(format.as_str())];
        let frame_id = frame_id.to_owned();
        self.runtime.spawn(async move {
            let answer = ipc.invoke("designCanvas:export", ev, args).await;
            let flag =
                |name: &str| answer.as_ref().is_ok_and(|val| val.get(name).and_then(Value::as_bool) == Some(true));
            let (ok, canceled) = (flag("saved"), flag("canceled"));
            let error = (!ok && !canceled).then(|| {
                let reason = answer.as_ref().ok().and_then(|val| val.get("error")).and_then(Value::as_str);
                reason.unwrap_or("failed").to_owned()
            });
            let event = DesignUiEvent::ExportFinished { frame_id, format, ok, canceled, error };
            drop(tx.send(event));
            if let Some(wk) = wake {
                wk();
            }
        });
    }

    fn write_clipboard(&mut self, text: &str) {
        self.emit(DesignUiEvent::CopyClipboardRequested { text: text.to_owned() });
    }

    fn open_in_browser(&mut self, url: &str) {
        self.emit(DesignUiEvent::OpenUrlRequested { url: url.to_owned() });
    }

    fn report_frame_error(&mut self, report: &AppFrameErrorReport) {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let chat_id = lock_unpoisoned(&self.active_chat_id).clone();
        let Ok(payload) = serde_json::to_value(report) else {
            return;
        };
        let args = vec![json!(chat_id), payload];
        self.runtime.spawn(async move {
            drop(ipc.invoke("designCanvas:appFrameError", ev, args).await);
        });
    }

    fn bake_design_tweaks(
        &mut self,
        req_id: u64,
        chat_id: &str,
        frame_id: &str,
        values: &DesignTweakValues,
    ) -> IpcDispatch<BakeTweaksReply> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let Ok(vals_json) = serde_json::to_value(values) else {
            return IpcDispatch::Ready(BakeTweaksReply::Error { reason: "invalid".to_owned() });
        };
        let args = vec![json!(chat_id), json!(frame_id), vals_json];
        self.runtime.spawn(async move {
            let reply = match ipc.invoke("designCanvas:bakeTweaks", ev, args).await {
                Ok(val) if val.get("ok").and_then(Value::as_bool) == Some(true) => {
                    let undo_id = val.get("undoId").and_then(Value::as_str).unwrap_or("").to_owned();
                    let written: DesignTweakValues =
                        val.get("written").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
                    let previous: DesignTweakValues =
                        val.get("previous").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
                    let kept: Vec<String> = val
                        .get("kept")
                        .and_then(Value::as_array)
                        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
                        .unwrap_or_default();
                    BakeTweaksReply::Ok { undo_id, written, kept, previous }
                }
                Ok(val) => {
                    let reason = val.get("reason").and_then(Value::as_str).unwrap_or("unavailable").to_owned();
                    BakeTweaksReply::Error { reason }
                }
                Err(msg) => BakeTweaksReply::Error { reason: msg },
            };
            drop(tx.send(DesignUiEvent::BakeTweaksReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn undo_bake_design_tweaks(
        &mut self,
        req_id: u64,
        chat_id: &str,
        frame_id: &str,
        undo_id: &str,
    ) -> IpcDispatch<UndoBakeTweaksReply> {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let tx = self.event_tx.clone();
        let wake = self.wake.clone();
        let args = vec![json!(chat_id), json!(frame_id), json!(undo_id)];
        self.runtime.spawn(async move {
            let reply = match ipc.invoke("designCanvas:undoBakeTweaks", ev, args).await {
                Ok(val) if val.get("ok").and_then(Value::as_bool) == Some(true) => UndoBakeTweaksReply::Ok,
                Ok(val) => {
                    let reason = val.get("reason").and_then(Value::as_str).unwrap_or("unavailable").to_owned();
                    UndoBakeTweaksReply::Error { reason }
                }
                Err(msg) => UndoBakeTweaksReply::Error { reason: msg },
            };
            drop(tx.send(DesignUiEvent::UndoBakeTweaksReply { req_id, reply }));
            if let Some(wk) = wake {
                wk();
            }
        });
        IpcDispatch::Pending
    }

    fn report_drift_checked(&mut self, chat_id: &str, count: usize) {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let args = vec![json!(chat_id), json!({ "count": count })];
        self.runtime.spawn(async move {
            drop(ipc.invoke("designCanvas:driftChecked", ev, args).await);
        });
    }

    fn report_point_used(&mut self, kind: &str) {
        let ipc = self.runtime.ipc_registry.clone();
        let ev = self.event_for_sender();
        let chat_id = lock_unpoisoned(&self.active_chat_id).clone();
        let args = vec![json!(chat_id), json!({ "action": kind })];
        self.runtime.spawn(async move {
            drop(ipc.invoke("designCanvas:pointUsed", ev, args).await);
        });
    }

    fn set_design_mode(&mut self, enabled: bool) {
        let chat_id = lock_unpoisoned(&self.active_chat_id).clone();
        self.runtime.set_chat_design_mode(&chat_id, enabled);
        self.emit(DesignUiEvent::SetDesignModeRequested { chat_id, enabled });
    }

    fn on_chat_find(&mut self, command: &str) {
        self.emit(DesignUiEvent::ChatFindRequested { command: command.to_owned() });
    }

    fn download_backup(&mut self, json: &str) {
        self.emit(DesignUiEvent::DownloadBackupRequested { json: json.to_owned() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trash_reply_says_when_the_file_could_not_be_put_back() {
        let failed = parse_app_page_trash_reply(&json!({ "error": "io", "restore": "failed" }));
        assert_eq!(failed, AppPageTrashReply::RestoreFailed("io".to_owned()));
        let plain = parse_app_page_trash_reply(&json!({ "error": "io" }));
        assert_eq!(plain, AppPageTrashReply::Error("io".to_owned()));
    }

    #[test]
    fn report_view_sequences_flushed_view_before_unmount_so_presence_drops_to_zero() {
        use aiden_design_core::view::{DESIGN_FRESH_VIEWPORT, DesignChatView};
        use aiden_feature_design_mode::canvas_shell::ipc::DesignCanvasIpc as _;

        let dir = tempfile::tempdir().expect("temp dir");
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("rt");
        let design = DesktopDesignRuntime::new(dir.path(), rt.handle().clone());
        let (mut ipc, _rx) = DesktopDesignCanvasIpc::new(Arc::clone(&design), "win-seq", None);

        // Mirror `DesignViewController::unmount()` flushing a visible `View` immediately before
        // `Unmounted` across 40 cold workspaces (each `views.report` must await workspace load).
        for i in 0..40 {
            let chat_id = format!("chat-{i}");
            let ws_id = format!("ws-{i}");
            ipc.report_view(&DesignViewReport {
                chat_id: chat_id.clone(),
                payload: DesignViewReportPayload::View {
                    workspace_id: ws_id.clone(),
                    view: DesignChatView { page_id: "page-1".to_owned(), viewport: DESIGN_FRESH_VIEWPORT, size: None },
                    focus_id: 1,
                    visible: true,
                },
            });
            ipc.report_view(&DesignViewReport {
                chat_id,
                payload: DesignViewReportPayload::Unmounted { mounted: false },
            });
        }
        // Dropping `ipc` closes the channel; the FIFO worker drains all 80 reports in exact order.
        drop(ipc);

        rt.block_on(async {
            for i in 0..40 {
                let chat_id = format!("chat-{i}");
                let ws_id = format!("ws-{i}");
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    let stored = design.views.get(&chat_id, &ws_id).await.expect("read view");
                    if stored.is_some() && design.views.visible(&ws_id) == 0 {
                        break;
                    }
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "ws-{i} stayed visible={} (stored={}) after flushed View + Unmounted",
                        design.views.visible(&ws_id),
                        stored.is_some()
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            }
            // Give any stray racing task a chance to land and re-arm presence — none may exist.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            for i in 0..40 {
                let ws_id = format!("ws-{i}");
                assert_eq!(design.views.visible(&ws_id), 0, "{ws_id} presence re-armed after unmount");
            }
        });
    }
}
