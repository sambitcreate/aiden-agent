//! Process-wide live desktop Design Mode & Studio runtime (`DesktopDesignRuntime`).
//!
//! Composes the real production services from `aiden-design-canvas`, `aiden-studio`,
//! `aiden-chats::application::design`, and `aiden-feature-design-mode` with zero fakes or stubs:
//! - ONE shared `DesignAppRecords` instance cloned into both `DesignAppServers` and `DesignBoardServers`
//! - ONE shared `DesignRefusedWorkspaces` instance
//! - ONE shared `ElementChipStore` instance
//! - Real native `notify` watchers (`DesignFileWatcher`, `DesignMdWatcher`)
//! - Real `RealBackgroundJobs` (in `<data_dir>/logs`, never `/tmp`) + `RealDesignAppAttach`
//! - Real embedded `design-board-runner.mjs` materialized in `<data_dir>/design-board-runtime/`
//! - Real `StudioAssetStore` (SQLite + content-addressed blobs + `NativeStudioThumbnailer`)

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};

use crate::design::canvas_snapshot::report_app_frame_added;
use crate::design::page_broker::{DesignPageBroker, PageBrokerDeps};
use aiden_browser::engine::BrowserService;
use aiden_chats::ChatStore;
use aiden_chats::application::AppResult;
use aiden_chats::application::design::{
    DeletedChatCanvasRecovery, DesignCanvasCarry, DesignChatCleanup, DesignPagesOnEntry, DesignRefusedWorkspaces,
    recover_deleted_chat_canvas,
};
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_design_canvas::app_frames::app_frame_errors::DesignAppFrameErrors;
use aiden_design_canvas::app_frames::app_frame_registry::{AppFrameRegistry, AppFrameRegistryOptions};
use aiden_design_canvas::app_frames::app_save_watch::{
    DesignAppSaveWatcher, DesignAppSaveWatcherDeps, SaveWatchStopped, native_app_save_watch, read_mock_aliases,
};
use aiden_design_canvas::app_frames::running_app_origin::AppOriginOwner;
use aiden_design_canvas::app_server_a::app_consent::{
    CONSENT_CHANNEL, CONSENT_CLOSED_CHANNEL, ConsentAnswerOwner, DESIGN_APP_CONSENT_TIMEOUT_MS, DesignAppConsent,
    DesignAppConsentOwner, UnsubscribeFn as AppConsentUnsubscribeFn,
};
use aiden_design_canvas::app_server_a::app_fingerprint::written_mock_launch_fingerprint;
use aiden_design_canvas::app_server_a::app_records::DesignAppRecords;
use aiden_design_canvas::app_server_b::app_routes::{RealRouteFs, discover_routes};
use aiden_design_canvas::app_server_b::canvas_config::{
    SaveCanvasConfigChoice, read_canvas_config, save_canvas_config_app,
};
use aiden_design_canvas::app_server_b::launch_support::{
    ActionActor, CancelToken as AppCancelToken, DesignAppsSnapshot, DesignWorkspace, JobSockets, RealDesignAppAttach,
    TokioTimerDriver, WorkspaceMutationGate, WorkspacePermission,
};
use aiden_design_canvas::app_server_b::mock_app::{
    FirstMockConfigInput, MockDesignMd, MockWriteFailureStep, MockWriteResult, ReadTemplateResult, TEMPLATE_LIMITS,
    WriteMockAppOptions, design_app_template_dir, draft_mock_design_md, e2e_design_app_node_modules, first_mock_config,
    link_design_app_node_modules, read_mock_inputs, read_template, write_mock_app,
};
use aiden_design_canvas::app_server_b::mock_app_core::MockConfigFile;
use aiden_design_canvas::app_server_b::real_runtime::{
    DesignAppJobs, DesignJobState as AppDesignJobState, DesignJobView as AppDesignJobView, RealBackgroundJobs,
    RealBackgroundJobsOptions, StartDesignJobError as AppStartJobError, StartDesignJobInput as AppStartJobInput,
    choose_app_port, default_os_port, detect_web_app_confined, launch_dirs_unchanged, read_launch_surface,
};
use aiden_design_canvas::app_server_b::server_core::{AppKind, DetectedApp};
use aiden_design_canvas::app_server_b::server_main::{
    DesignAppLimits, DesignAppScaffoldDeps, DesignAppScaffoldPage, DesignAppScaffoldReportEvent, DesignAppServers,
    DesignAppServersDeps, DesignAppViews, MockOfferInputs, PlaceHomeInput, PlaceHomeOutcome, ScaffoldConfigInput,
};
use aiden_design_canvas::app_server_b::toolchain::{
    DesignToolchainRuntime, clear_app_toolchain_cache, default_app_toolchain_deps, resolve_design_toolchain,
};
use aiden_design_canvas::canvas_store::canvas_snapshots::{
    DesignCanvasSnapshotRequest, DesignCanvasSnapshots, SnapshotOwner, SnapshotOwnerIdentity,
};
use aiden_design_canvas::canvas_store::carry::{DesignCanvasCarryDeps, DesignCanvasCarryService};
use aiden_design_canvas::canvas_store::cleanup::{
    DesignChatCleanupDeps, DesignChatCleanupService, DesignDeletedChatCanvasRecovery, DesignWorkspaceCleanupDeps,
    DesignWorkspaceCleanupService, StylesWatchCleanup, WorkspaceAppsCleanup,
};
use aiden_design_canvas::canvas_store::entry::{
    DesignEntryDeps, DesignEntryLiveDeps, DesignEntryService, DesignFocusRequest,
};
use aiden_design_canvas::canvas_store::grants::DesignGrantRegistry;
use aiden_design_canvas::canvas_store::lazy_main::{
    DESIGN_VIEWS_SHUTDOWN_DRAIN_BUDGET_MS, DesignCanvasFlushableModule, DesignCanvasFlushableViews, DesignCanvasLoader,
    DesignCanvasLoaderDeps, FlushViewsOptions,
};
use aiden_design_canvas::canvas_store::liveness::{
    ChatIndexLister, DesignLiveChats, LiveChatMeta, create_design_live_chats,
};
use aiden_design_canvas::canvas_store::offer_log::{OfferLog, OfferLogOptions};
use aiden_design_canvas::canvas_store::protocol::{DesignProtocolDeps, design_protocol_handler};
use aiden_design_canvas::canvas_store::retired_design_system_offers::{
    RetiredOffersCleanupOptions, clean_up_retired_design_system_offers,
};
use aiden_design_canvas::canvas_store::store::{
    BoxFuture, DesignCanvasStore, DesignCanvasStoreOptions, DesignCanvasUpdated, DesignChatCanvases,
    DesignChatCanvasesOptions,
};
use aiden_design_canvas::canvas_store::title_follow::{DesignTitleFollowDeps, DesignTitleFollowService};
use aiden_design_canvas::canvas_store::views::{DesignCanvasViews, DesignCanvasViewsOptions, DesignTurnPages};
use aiden_design_canvas::canvas_store::watch::{DesignFileWatcher, DesignFileWatcherDeps, DesignFilesChanged};
use aiden_design_canvas::canvas_store::written_pages::{PendingEntries, RecentWrittenPages};
use aiden_design_canvas::canvas_tools::app_page_ledger::{PageFileLedger, PageFileOutcome};
use aiden_design_canvas::canvas_tools::design_mode_tool::{
    ChatGenerationOwner, DesignModeConsent, GenerationOwnerKind, UnsubscribeFn as ModeConsentUnsubscribeFn,
};
use aiden_design_canvas::canvas_tools::handlers::support::{
    ComponentSnapshotRenderFailure, ComponentSnapshotRenderResult, HandlerAppCandidate, HandlerAppStatus,
    HandlerAppsSnapshot,
};
use aiden_design_canvas::canvas_tools::handlers::{
    AppFramesDeps, AppRenderRequest, CaptureImage, CaptureRect, CaptureWindow, DesignCanvasChat,
    DesignCanvasHandlerDeps, DesignCanvasIpcRegistry, DesignMdDeps, DesignWorkspacePermission, ExportRenderRequest,
    FileWatcherDeps, FocusRequest, HandlerComponentCard, HandlerComponentDiscovery, HandlerComponentFile,
    PickFileOptions, SaveFileOptions, StylesWatchDeps, WorkspaceAccess, register_design_canvas_handlers,
};
use aiden_design_canvas::canvas_tools::mock_home::{MockHomeInput, MockHomeOutcome, place_mock_home};
use aiden_design_canvas::components::board_fingerprint::{board_dirs_unchanged, read_board_surface};
use aiden_design_canvas::components::board_runtime::{
    BoardRuntimeDeps, BoardRuntimeEnv, clear_board_toolchain_cache, default_board_runner_path, resolve_board_runtime,
};
use aiden_design_canvas::components::board_runtime_install::{
    BundledRuntimeReadyResult, install_bundled_board_runtime, is_bundled_runtime_ready,
};
use aiden_design_canvas::components::board_server_main::{
    BoardGateAdmission, BoardLaunchEnv, BoardMutationGate, BoardSetupInfo, BoardViewsPresence, DesignBoardJobs,
    DesignBoardServers, DesignBoardServersDeps, DesignBoardWorkspace, DesignJobState as BoardJobState,
    DesignJobView as BoardJobView, DesignLogRead as BoardLogRead, DesignSocketsReply,
    PresenceListener as BoardPresenceListener, StartDesignJobError as BoardStartJobError,
    StartDesignJobInput as BoardStartJobInput, UnsubscribeFn as BoardUnsubscribeFn,
    WorkspacePermission as BoardWorkspacePermission, create_design_board_servers,
};
use aiden_design_canvas::components::common::{
    BoardAppConsent, BoardConsentOwner, CancellationToken as BoardCancelToken, ConsentOwnerKind, DesignBoardSnapshot,
    DetectedBoardApp, ListeningSocket,
};
use aiden_design_canvas::components::component_discovery::{
    ComponentDiscoveryOutput, ComponentDiscoveryService, DesignComponentDiscovery, discover_workspace_components_with,
    owning_app_root_for_path,
};
use aiden_design_canvas::components::component_snapshot_queue::{
    ComponentSnapshotQueue, create_component_snapshot_queue,
};
use aiden_design_canvas::design_md::component_refs::resolve_component_ref_watch_targets;
use aiden_design_canvas::design_md::locate::LocatedDesignMd;
use aiden_design_canvas::design_md::reader::{DesignMdReader, DesignMdReaderDeps};
use aiden_design_canvas::design_md::watcher::{
    DesignMdWatchLocation, DesignMdWatcher, DesignMdWatcherDeps, DesignSystemChanged, WatchPlatform,
};
use aiden_design_core::app_saved::{DesignAppSaveWatchOff, DesignAppSaved};
use aiden_design_core::canvas_summary::DesignViewState;
use aiden_design_core::design_app::DesignAppsTarget;
use aiden_feature_design_mode::canvas_core::element_chip_store::ElementChipStore;
use aiden_genui_core::generative_ui::GENERATIVE_UI_KIT_LIB;
use aiden_genui_core::host_libraries::{generative_ui_library_directory, load_generative_ui_host_libraries_in};
use aiden_genui_core::html::{
    GenerativeUiWrapOptions, generative_ui_export_document, inline_generative_ui_host_libraries,
    wrap_generative_ui_html,
};
use aiden_json::{Object, Value};
use aiden_studio::{
    NativeStudioThumbnailer, StudioAssetGrants, StudioAssetProtocolRegistry, StudioAssetStore, StudioAssetStoreOptions,
    install_studio_asset_protocol, start_studio_assets,
};
use base64::Engine as _;

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn new_uuid() -> String {
    RandomIds.uuid()
}

fn current_platform_name() -> &'static str {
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
        "other"
    }
}

fn base_process_env() -> BTreeMap<String, String> {
    aiden_core::EnvSnapshot::capture_all().iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

fn home_dir_fallback(data_dir: &Path) -> PathBuf {
    let env = aiden_core::EnvSnapshot::capture_all();
    env.non_empty("HOME")
        .or_else(|| env.non_empty("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir.to_path_buf())
}

fn locate_app_path() -> PathBuf {
    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        candidates.push(parent.to_path_buf());
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    for start in candidates {
        let mut cursor = Some(start.as_path());
        while let Some(dir) = cursor {
            if dir.join("resources").join("design-app-template").is_dir() {
                return dir.to_path_buf();
            }
            cursor = dir.parent();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn parse_e2e_grace_ms(env: &HashMap<String, String>) -> Option<u64> {
    let raw = env.get("AIDEN_E2E_DESIGN_APP_GRACE_MS")?.trim();
    raw.parse::<u64>().ok().filter(|v| *v > 0)
}

/// A saved workspace `permission` as the design handlers read it. Config normalization keeps only
/// the known values and turns a missing or unknown one into `"ask"` (`config-store-core.ts`).
pub fn design_workspace_permission(raw: Option<&str>) -> DesignWorkspacePermission {
    match raw {
        Some("none") => DesignWorkspacePermission::None,
        Some("read-only") => DesignWorkspacePermission::ReadOnly,
        Some("full") => DesignWorkspacePermission::Full,
        _ => DesignWorkspacePermission::ReadWrite,
    }
}

/// The same permission as the app servers and the turn tools read it.
pub fn launch_workspace_permission(permission: DesignWorkspacePermission) -> WorkspacePermission {
    match permission {
        DesignWorkspacePermission::None => WorkspacePermission::None,
        DesignWorkspacePermission::ReadOnly => WorkspacePermission::ReadOnly,
        DesignWorkspacePermission::ReadWrite => WorkspacePermission::Ask,
        DesignWorkspacePermission::Full => WorkspacePermission::Full,
    }
}

fn decode_png_data_url(data_url: &str) -> Option<Vec<u8>> {
    let b64 = data_url.strip_prefix("data:image/png;base64,")?;
    base64::engine::general_purpose::STANDARD.decode(b64).ok()
}

pub(crate) fn trash_file_to_os_trash(path: &Path, home_dir: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err("File does not exist.".to_owned());
    }
    #[cfg(target_os = "macos")]
    let trash_dir = home_dir.join(".Trash");
    #[cfg(not(target_os = "macos"))]
    let trash_dir = {
        let env = aiden_core::EnvSnapshot::capture_all();
        env.non_empty("XDG_DATA_HOME")
            .map(|p| PathBuf::from(p).join("Trash").join("files"))
            .unwrap_or_else(|| home_dir.join(".local").join("share").join("Trash").join("files"))
    };
    let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("trashed-page");
    // `shell.trashItem` never deletes: when the Trash cannot take the file, the file stays.
    std::fs::create_dir_all(&trash_dir).map_err(|e| format!("The Trash could not be opened: {e}"))?;
    let mut dest = trash_dir.join(file_name);
    if dest.exists() {
        dest = trash_dir.join(format!("{}-{file_name}", new_uuid()));
    }
    std::fs::rename(path, &dest).map_err(|e| format!("The file could not be moved to the Trash: {e}"))
}

/// Host UI requests emitted from `designCanvas:*` handlers to the active Rune window.
#[derive(Clone)]
pub enum DesignHostRequest {
    PickFile {
        options: PickFileOptions,
        reply: Arc<Mutex<Option<tokio::sync::oneshot::Sender<Option<PathBuf>>>>>,
    },
    SaveFile {
        options: SaveFileOptions,
        reply: Arc<Mutex<Option<tokio::sync::oneshot::Sender<Option<PathBuf>>>>>,
    },
    WriteClipboardImage {
        png_bytes: Vec<u8>,
    },
    /// Draw `rect` of the canvas (canvas points).
    CaptureCanvas {
        rect: CaptureRect,
        reply: CaptureReply,
    },
}

/// Answers one [`DesignHostRequest::CaptureCanvas`].
pub type CaptureReply = Arc<Mutex<Option<tokio::sync::oneshot::Sender<Result<CaptureImage, String>>>>>;

impl std::fmt::Debug for DesignHostRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PickFile { options, .. } => f.debug_struct("PickFile").field("options", options).finish(),
            Self::SaveFile { options, .. } => f.debug_struct("SaveFile").field("options", options).finish(),
            Self::WriteClipboardImage { png_bytes } => {
                f.debug_struct("WriteClipboardImage").field("bytes", &png_bytes.len()).finish()
            }
            Self::CaptureCanvas { rect, .. } => f.debug_struct("CaptureCanvas").field("rect", rect).finish(),
        }
    }
}

/// Real-time notifications fanned out from the process-wide [`DesktopDesignRuntime`] to mounted
/// window IPC bridges and `DesktopDesignPane` instances.
#[derive(Debug, Clone)]
pub enum DesignRuntimeNotification {
    CanvasUpdated(DesignCanvasUpdated),
    FilesChanged(DesignFilesChanged),
    DesignSystemChanged(DesignSystemChanged),
    AppsSnapshot(DesignAppsSnapshot),
    BoardSnapshot(DesignBoardSnapshot),
    AppSaved(DesignAppSaved),
    AppSaveWatchOff(DesignAppSaveWatchOff),
    FocusRequested(FocusRequest),
    EntryFocused(DesignFocusRequest),
    PageFileOutcome(PageFileOutcome),
    AppConsentRequested(serde_json::Value),
    AppConsentClosed(String),
    ModeConsentRequested {
        request_id: String,
        chat_id: String,
        reason: String,
    },
    ModeConsentClosed(String),
    /// `designCanvas:snapshot`: a turn asks for a picture of `chat_id`'s canvas.
    SnapshotRequested {
        request_id: String,
        chat_id: String,
    },
    HostRequest(DesignHostRequest),
}

/// The broadcast for a save watch that gave up.
pub(crate) fn save_watch_off(off: SaveWatchStopped) -> DesignAppSaveWatchOff {
    let since = i64::try_from(off.since).unwrap_or(i64::MAX);
    DesignAppSaveWatchOff { workspace_id: off.workspace_id, app_root: off.app_root, since }
}

type ConsentInvalidatedListener = Box<dyn FnOnce() + Send>;

/// Desktop window consent owner implementing [`DesignAppConsentOwner`], [`BoardConsentOwner`],
/// and [`ChatGenerationOwner`] so app/board/design-mode consent cards route cleanly to the window.
pub struct DesktopConsentOwner {
    id: u64,
    document_id: String,
    destroyed: Arc<AtomicBool>,
    next_listener: AtomicU64,
    listeners: Arc<Mutex<Vec<(u64, ConsentInvalidatedListener)>>>,
    notify: Arc<dyn Fn(DesignRuntimeNotification) + Send + Sync>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl DesktopConsentOwner {
    /// Creates a new live desktop window owner with a non-zero numeric id.
    pub fn new(
        id: u64,
        document_id: impl Into<String>,
        notify: Arc<dyn Fn(DesignRuntimeNotification) + Send + Sync>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self {
            id: id.max(1),
            document_id: document_id.into(),
            destroyed: Arc::new(AtomicBool::new(false)),
            next_listener: AtomicU64::new(1),
            listeners: Arc::new(Mutex::new(Vec::new())),
            notify,
            wake,
        }
    }

    /// Numeric desktop window id (always non-zero).
    pub fn window_id(&self) -> u64 {
        self.id
    }

    /// Document identity string bound to this window.
    pub fn doc_id(&self) -> &str {
        &self.document_id
    }

    /// Snapshot answer identity for [`DesignAppConsent::answer`].
    pub fn answer_owner(&self) -> ConsentAnswerOwner {
        ConsentAnswerOwner::from_owner(self)
    }

    /// Marks this window owner destroyed and fires all invalidation listeners.
    pub fn invalidate(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let listeners = std::mem::take(&mut *lock_unpoisoned(&self.listeners));
        for (_, listener) in listeners {
            listener();
        }
    }

    fn add_invalidation_listener(&self, listener: ConsentInvalidatedListener) -> Box<dyn FnOnce() + Send> {
        if self.destroyed.load(Ordering::SeqCst) {
            listener();
            return Box::new(|| {});
        }
        let listener_id = self.next_listener.fetch_add(1, Ordering::Relaxed);
        lock_unpoisoned(&self.listeners).push((listener_id, listener));
        let listeners = Arc::clone(&self.listeners);
        Box::new(move || {
            lock_unpoisoned(&listeners).retain(|(id, _)| *id != listener_id);
        })
    }

    fn emit_app_channel(&self, channel: &str, payload: serde_json::Value) -> Result<(), String> {
        if self.destroyed.load(Ordering::SeqCst) {
            return Err("Window owner is destroyed.".to_owned());
        }
        if channel == CONSENT_CHANNEL {
            (self.notify)(DesignRuntimeNotification::AppConsentRequested(payload));
        } else if channel == CONSENT_CLOSED_CHANNEL
            && let Some(req_id) = payload.get("requestId").and_then(serde_json::Value::as_str)
        {
            (self.notify)(DesignRuntimeNotification::AppConsentClosed(req_id.to_owned()));
        }
        if let Some(ref w) = self.wake {
            w();
        }
        Ok(())
    }
}

impl DesignAppConsentOwner for DesktopConsentOwner {
    fn kind(&self) -> Option<&str> {
        Some("desktop")
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> &str {
        &self.document_id
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn send(&self, channel: &str, payload: serde_json::Value) -> Result<(), String> {
        self.emit_app_channel(channel, payload)
    }

    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> AppConsentUnsubscribeFn {
        self.add_invalidation_listener(listener)
    }
}

impl SnapshotOwner for DesktopConsentOwner {
    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> &str {
        &self.document_id
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn send(&self, _channel: &str, payload: DesignCanvasSnapshotRequest) -> Result<(), String> {
        if self.destroyed.load(Ordering::SeqCst) {
            return Err("Window owner is destroyed.".to_owned());
        }
        let DesignCanvasSnapshotRequest { request_id, chat_id } = payload;
        (self.notify)(DesignRuntimeNotification::SnapshotRequested { request_id, chat_id });
        if let Some(wake) = &self.wake {
            wake();
        }
        Ok(())
    }

    fn on_invalidated(&self, callback: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        self.add_invalidation_listener(callback)
    }
}

impl BoardConsentOwner for DesktopConsentOwner {
    fn kind(&self) -> ConsentOwnerKind {
        ConsentOwnerKind::Desktop
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> &str {
        &self.document_id
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn send(&self, channel: &str, payload: serde_json::Value) -> Result<(), String> {
        self.emit_app_channel(channel, payload)
    }

    fn on_invalidated(&self, callback: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        self.add_invalidation_listener(callback)
    }
}

impl ChatGenerationOwner for DesktopConsentOwner {
    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> &str {
        &self.document_id
    }

    fn kind(&self) -> GenerationOwnerKind {
        GenerationOwnerKind::Local
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn send(&self, channel: &str, payload: Value) -> Result<(), String> {
        if self.destroyed.load(Ordering::SeqCst) {
            return Err("Window owner is destroyed.".to_owned());
        }
        if channel == "designCanvas:consent" {
            let request_id = payload.get("requestId").and_then(Value::as_str).unwrap_or("").to_owned();
            let chat_id = payload.get("chatId").and_then(Value::as_str).unwrap_or("").to_owned();
            let reason = payload.get("reason").and_then(Value::as_str).unwrap_or("").to_owned();
            if !request_id.is_empty() && !chat_id.is_empty() {
                (self.notify)(DesignRuntimeNotification::ModeConsentRequested { request_id, chat_id, reason });
            }
        } else if channel == "designCanvas:consentClosed"
            && let Some(req_id) = payload.get("requestId").and_then(Value::as_str)
        {
            (self.notify)(DesignRuntimeNotification::ModeConsentClosed(req_id.to_owned()));
        }
        if let Some(ref w) = self.wake {
            w();
        }
        Ok(())
    }

    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> ModeConsentUnsubscribeFn {
        self.add_invalidation_listener(listener)
    }
}

type HostPickFileFn = Arc<dyn Fn(PickFileOptions) -> Option<PathBuf> + Send + Sync>;
type HostSaveFileFn = Arc<dyn Fn(SaveFileOptions) -> Option<PathBuf> + Send + Sync>;
type HostClipboardImageFn = Arc<dyn Fn(Vec<u8>) + Send + Sync>;
type HostCaptureRectFn = Arc<dyn Fn(CaptureRect) -> Result<CaptureImage, String> + Send + Sync>;

#[derive(Default)]
struct HostIoBridge {
    viewport: (u32, u32),
    pick_file: Option<HostPickFileFn>,
    save_file: Option<HostSaveFileFn>,
    clipboard_image: Option<HostClipboardImageFn>,
    capture_rect: Option<HostCaptureRectFn>,
}

/// The window `designCanvas:capture` and `designCanvas:copyImage` take their picture of.
struct DesktopCaptureWindow {
    host_io: Arc<Mutex<HostIoBridge>>,
    subscribers: Arc<Mutex<Vec<mpsc::Sender<DesignRuntimeNotification>>>>,
    notify: Arc<dyn Fn(DesignRuntimeNotification) + Send + Sync>,
}

impl CaptureWindow for DesktopCaptureWindow {
    fn content_size(&self) -> (u32, u32) {
        let (w, h) = lock_unpoisoned(&self.host_io).viewport;
        (if w == 0 { 1440 } else { w }, if h == 0 { 900 } else { h })
    }

    fn capture_page(&self, rect: CaptureRect) -> BoxFuture<'static, Result<CaptureImage, String>> {
        let custom = lock_unpoisoned(&self.host_io).capture_rect.clone();
        let watched = !lock_unpoisoned(&self.subscribers).is_empty();
        let notify = Arc::clone(&self.notify);
        Box::pin(async move {
            if let Some(f) = custom {
                return f(rect);
            }
            if !watched {
                return Err("No window shows the canvas.".to_owned());
            }
            // Only the UI thread can draw the canvas; it answers through `App::poll`.
            let (tx, rx) = tokio::sync::oneshot::channel();
            notify(DesignRuntimeNotification::HostRequest(DesignHostRequest::CaptureCanvas {
                rect,
                reply: Arc::new(Mutex::new(Some(tx))),
            }));
            rx.await.unwrap_or_else(|_| Err("The window closed.".to_owned()))
        })
    }

    fn resize(&self, image: &CaptureImage, width: u32, height: u32) -> CaptureImage {
        crate::design::export_render::resize_capture(image, width, height)
    }
}

struct DesktopDesignAppScaffoldDeps {
    app_path: PathBuf,
    env: HashMap<String, String>,
    design_md_reader: Arc<DesignMdReader>,
    chat_canvases: Arc<DesignChatCanvases>,
    views: DesignCanvasViews,
    directory: Arc<Mutex<HostDirectory>>,
    broadcast: Arc<dyn Fn(DesignCanvasUpdated) + Send + Sync>,
    notify: Arc<dyn Fn(DesignRuntimeNotification) + Send + Sync>,
}

impl DesignAppScaffoldDeps for DesktopDesignAppScaffoldDeps {
    fn template(&self) -> BoxFuture<'static, Result<BTreeMap<String, Vec<u8>>, ()>> {
        let dir = design_app_template_dir(false, &self.app_path, &self.app_path);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || match read_template(&dir, TEMPLATE_LIMITS) {
                ReadTemplateResult::Ok(files) => Ok(files),
                ReadTemplateResult::TemplateProblem => Err(()),
            })
            .await
            .unwrap_or(Err(()))
        })
    }

    fn config(&self, workspace_root: String, input: ScaffoldConfigInput) -> BoxFuture<'static, MockConfigFile> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                first_mock_config(
                    Path::new(&workspace_root),
                    FirstMockConfigInput {
                        kind: input.kind,
                        source: input.source.as_deref(),
                        shell: input.shell,
                        react_native: input.react_native,
                    },
                    None,
                )
            })
            .await
            .unwrap_or_else(|_| {
                first_mock_config(
                    Path::new("."),
                    FirstMockConfigInput {
                        kind: aiden_design_canvas::app_server_b::mock_app_core::DesignMockKind::Starter,
                        source: None,
                        shell: None,
                        react_native: false,
                    },
                    None,
                )
            })
        })
    }

    fn draft(&self, workspace_root: String, source: String) -> BoxFuture<'static, MockDesignMd> {
        let reader = Arc::clone(&self.design_md_reader);
        Box::pin(async move { draft_mock_design_md(Path::new(&workspace_root), &source, reader.as_ref(), None).await })
    }

    fn write(
        &self,
        workspace_root: String,
        folder: String,
        files: BTreeMap<String, Vec<u8>>,
        signal: AppCancelToken,
    ) -> BoxFuture<'static, MockWriteResult> {
        Box::pin(async move {
            let cancel = tokio_util::sync::CancellationToken::new();
            if signal.is_aborted() {
                cancel.cancel();
            } else {
                let c = cancel.clone();
                signal.on_abort(Box::new(move || c.cancel()));
            }
            tokio::task::spawn_blocking(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                    return MockWriteResult::Err { step: MockWriteFailureStep::Write, kept: Vec::new() };
                };
                rt.block_on(write_mock_app(
                    Path::new(&workspace_root),
                    &folder,
                    &files,
                    WriteMockAppOptions {
                        signal: &cancel,
                        fs: None,
                        save_config: None,
                        after_folder: None,
                        before_verify: None,
                    },
                ))
                .unwrap_or_else(|_| MockWriteResult::Err { step: MockWriteFailureStep::Write, kept: Vec::new() })
            })
            .await
            .unwrap_or_else(|_| MockWriteResult::Err { step: MockWriteFailureStep::Write, kept: Vec::new() })
        })
    }

    fn after_write(&self, workspace_root: String, folder: String) -> BoxFuture<'static, ()> {
        let e2e_target = e2e_design_app_node_modules(false, &self.env);
        Box::pin(async move {
            if let Some(target) = e2e_target {
                drop(
                    tokio::task::spawn_blocking(move || {
                        drop(link_design_app_node_modules(Path::new(&workspace_root), &folder, Path::new(&target)));
                    })
                    .await,
                );
            }
        })
    }

    fn launch_fingerprint(
        &self,
        workspace_root: String,
        folder: String,
        files: BTreeMap<String, Vec<u8>>,
    ) -> BoxFuture<'static, Option<String>> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                // The checkout is the workspace's real path, as `read_launch_surface`'s is.
                let checkout = std::fs::canonicalize(&workspace_root).ok()?;
                written_mock_launch_fingerprint(&checkout.to_string_lossy(), &folder, &files)
            })
            .await
            .ok()
            .flatten()
        })
    }

    fn invalidate_roots(&self, _workspace_root: &str) {}

    fn place_home(&self, input: PlaceHomeInput) -> BoxFuture<'static, PlaceHomeOutcome> {
        let store = Arc::clone(&self.chat_canvases);
        let views = self.views.clone();
        let dir = Arc::clone(&self.directory);
        let broadcast = Arc::clone(&self.broadcast);
        let notify = Arc::clone(&self.notify);
        let by_person = input.by == ActionActor::Person;
        Box::pin(async move {
            let msg_view = match input.page {
                DesignAppScaffoldPage::PageId(ref pid) if !pid.is_empty() => {
                    Some(DesignViewState { selection: Vec::new(), page_id: Some(pid.clone()), view_size: None })
                }
                _ => None,
            };
            let pages = aiden_design_canvas::canvas_store::views::design_turn_pages(
                aiden_design_canvas::canvas_store::views::DesignTurnPagesOptions {
                    views: Some(views),
                    chat_id: input.chat_id.clone(),
                    message: msg_view,
                    prefer_kept_view: false,
                },
            );
            let outcome = place_mock_home(
                &MockHomeInput {
                    chat_id: &input.chat_id,
                    workspace_id: &input.workspace_id,
                    app_root: &input.app_root,
                    pages: &pages,
                },
                &store,
                move |cid: &str| {
                    let dir_c = Arc::clone(&dir);
                    let cid_owned = cid.to_owned();
                    async move { lock_unpoisoned(&dir_c).resolve_chat(&cid_owned).is_some_and(|c| c.design_mode) }
                },
                broadcast,
                Arc::new(new_uuid),
                &|req| {
                    notify(DesignRuntimeNotification::FocusRequested(FocusRequest {
                        chat_id: req.chat_id,
                        page_id: req.page_id,
                        frame_ids: req.frame_ids,
                        focus_id: req.focus_id,
                        own: Some(true),
                    }));
                },
                // S115, call site 7: the design app's `/`, after the store commit.
                &move |width| report_app_frame_added(if by_person { "person" } else { "aiden" }, width),
                None,
            )
            .await;
            match outcome {
                MockHomeOutcome::Placed => PlaceHomeOutcome::Placed,
                MockHomeOutcome::Already => PlaceHomeOutcome::Already,
                MockHomeOutcome::Refused => PlaceHomeOutcome::Refused,
            }
        })
    }

    fn report(&self, _event: DesignAppScaffoldReportEvent) {}

    fn report_drafted(&self) {}
}

/// Registered workspace metadata known to the design runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignWorkspaceRecord {
    pub id: String,
    pub folder_path: Option<PathBuf>,
    pub permission: DesignWorkspacePermission,
    pub no_workspace: bool,
}

/// Registered chat metadata known to the design runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignChatRecord {
    pub id: String,
    pub title: String,
    pub workspace_id: String,
    pub design_mode: bool,
    pub bot_id: Option<String>,
    pub owner: Option<String>,
}

#[derive(Default)]
struct HostDirectory {
    chats: HashMap<String, DesignChatRecord>,
    workspaces: HashMap<String, DesignWorkspaceRecord>,
    chat_store: Option<Arc<ChatStore>>,
    config_stores: Option<Arc<PortableConfigStores>>,
    generative_ui_artifacts: Option<Arc<aiden_chats::generative_ui_store::GenerativeUiArtifactStore>>,
    browser: Option<Arc<BrowserService>>,
}

impl HostDirectory {
    fn resolve_chat(&self, chat_id: &str) -> Option<DesignChatRecord> {
        if let Some(chat) = self.chats.get(chat_id) {
            return Some(chat.clone());
        }
        let store = self.chat_store.as_ref()?;
        let meta = store.get_meta(chat_id).ok().flatten()?;
        let workspace_id = aiden_chats::application::persisted_chat_workspace_id(&meta);
        let title = meta.get("title").and_then(Value::as_str).unwrap_or("New chat").to_owned();
        let design_mode = meta.get("designMode").and_then(Value::as_bool).unwrap_or(false);
        let bot_id = meta.get("botId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        // `ChatOwnerV1` is `{ kind, .. }`: the chat belongs to another feature, whichever it is.
        let owner = meta
            .get("owner")
            .map(|owner| owner.get("kind").or(Some(owner)).and_then(Value::as_str).unwrap_or("feature").to_owned());
        Some(DesignChatRecord { id: chat_id.to_owned(), title, workspace_id, design_mode, bot_id, owner })
    }

    fn resolve_workspace(&self, workspace_id: &str) -> Option<DesignWorkspaceRecord> {
        if let Some(ws) = self.workspaces.get(workspace_id) {
            return Some(ws.clone());
        }
        let stores = self.config_stores.as_ref()?;
        let doc = stores.local.load().ok()?;
        let list = doc.get("workspaces")?.as_array()?;
        let entry = list
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(workspace_id))
            .and_then(Value::as_object)?;
        let folder_path = entry.get("folderPath").and_then(Value::as_str).filter(|s| !s.is_empty()).map(PathBuf::from);
        let no_workspace = entry.get("noWorkspace").and_then(Value::as_bool).unwrap_or(false);
        let permission = design_workspace_permission(entry.get("permission").and_then(Value::as_str));
        Some(DesignWorkspaceRecord { id: workspace_id.to_owned(), folder_path, permission, no_workspace })
    }

    fn list_live_chats(&self, workspace_id: Option<&str>) -> Vec<LiveChatMeta> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for chat in self.chats.values() {
            if workspace_id.is_none_or(|ws| chat.workspace_id == ws) && seen.insert(chat.id.clone()) {
                out.push(LiveChatMeta { id: chat.id.clone() });
            }
        }
        if let Some(ref store) = self.chat_store
            && let Ok(rows) = store.list(workspace_id)
        {
            for row in rows {
                let Some(id) = row.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let ws = aiden_chats::application::persisted_chat_workspace_id(&row);
                if workspace_id.is_none_or(|target| ws == target) && seen.insert(id.to_owned()) {
                    out.push(LiveChatMeta { id: id.to_owned() });
                }
            }
        }
        out
    }
}

struct DirectoryChatLister {
    directory: Arc<Mutex<HostDirectory>>,
}

impl ChatIndexLister for DirectoryChatLister {
    fn list(&self, workspace_id: Option<&str>) -> BoxFuture<'_, Result<Vec<LiveChatMeta>, String>> {
        let rows = lock_unpoisoned(&self.directory).list_live_chats(workspace_id);
        Box::pin(async move { Ok(rows) })
    }
}

/// Flushable module wrapper registered with [`DesignCanvasLoader`] so shutdown drains views cleanly.
pub struct DesktopDesignFlushableModule {
    views: DesignCanvasViews,
}

impl DesignCanvasFlushableModule for DesktopDesignFlushableModule {
    fn design_canvas_views(&self) -> &dyn DesignCanvasFlushableViews {
        &self.views
    }
}

struct ViewsPresenceAdapter {
    views: DesignCanvasViews,
}

impl DesignAppViews for ViewsPresenceAdapter {
    fn visible(&self, workspace_id: &str) -> usize {
        self.views.visible(workspace_id)
    }

    fn on_presence(&self, listener: Box<dyn Fn(String, usize) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let shared = Arc::new(listener);
        self.views.on_presence(Arc::new(move |ws, count| shared(ws.to_owned(), count)))
    }
}

impl BoardViewsPresence for ViewsPresenceAdapter {
    fn visible(&self, workspace_id: &str) -> usize {
        self.views.visible(workspace_id)
    }

    fn on_presence(&self, listener: BoardPresenceListener) -> BoardUnsubscribeFn {
        let unsub = self.views.on_presence(listener);
        let guard = Mutex::new(Some(unsub));
        Box::new(move || {
            if let Some(f) = lock_unpoisoned(&guard).take() {
                f();
            }
        })
    }
}

struct MutationGateAdapter {
    gate: WorkspaceMutationGate,
}

impl BoardMutationGate for MutationGateAdapter {
    fn admit(&self, workspace_id: &str) -> Option<BoardGateAdmission> {
        let admission = self.gate.admit(workspace_id).ok()?;
        let board_signal = BoardCancelToken::new();
        let board_signal_abort = board_signal.clone();
        admission.signal.on_abort(Box::new(move || board_signal_abort.cancel()));
        Some(BoardGateAdmission { signal: board_signal, release: Box::new(move || admission.release()) })
    }
}

fn convert_app_job_to_board_job(view: AppDesignJobView) -> BoardJobView {
    BoardJobView {
        id: view.id,
        workspace_id: view.workspace_id,
        command: view.command,
        description: view.description,
        cwd: PathBuf::new(),
        state: match view.state {
            AppDesignJobState::Running => BoardJobState::Running,
            AppDesignJobState::Stopped => BoardJobState::Stopped,
            AppDesignJobState::Exited | AppDesignJobState::Failed => BoardJobState::Exited,
        },
        started_at: u64::try_from(view.started_at).unwrap_or(0),
        exit_code: view.exit_code,
    }
}

struct RealBoardJobsAdapter {
    jobs: Arc<RealBackgroundJobs>,
}

impl DesignBoardJobs for RealBoardJobsAdapter {
    fn start_design(&self, input: BoardStartJobInput) -> Result<BoardJobView, BoardStartJobError> {
        let app_input = AppStartJobInput {
            workspace_id: input.workspace_id,
            app_root: input.app_root,
            cwd: input.cwd.to_string_lossy().into_owned(),
            file: input.file.to_string_lossy().into_owned(),
            args: input.args,
            display: input.display,
            description: input.description,
            env: input.env,
        };
        match self.jobs.start_design(app_input) {
            Ok(view) => Ok(convert_app_job_to_board_job(view)),
            Err(AppStartJobError::JobLimit) => Err(BoardStartJobError::JobLimit),
            Err(AppStartJobError::Failed(msg)) => Err(BoardStartJobError::Other(msg)),
        }
    }

    fn stop_design(
        &self,
        job_id: &str,
    ) -> aiden_design_canvas::components::board_server_main::BoxFuture<Option<BoardJobView>> {
        let jobs = Arc::clone(&self.jobs);
        let id = job_id.to_owned();
        Box::pin(async move { jobs.stop_design(&id).await.map(convert_app_job_to_board_job) })
    }

    fn get_design(&self, job_id: &str) -> Option<BoardJobView> {
        self.jobs.get_design(job_id).map(convert_app_job_to_board_job)
    }

    fn design_tail(&self, job_id: &str) -> String {
        self.jobs.design_tail(job_id)
    }

    fn design_sockets(
        &self,
        job_ids: &[String],
    ) -> aiden_design_canvas::components::board_server_main::BoxFuture<HashMap<String, DesignSocketsReply>> {
        let jobs = Arc::clone(&self.jobs);
        let ids = job_ids.to_vec();
        Box::pin(async move {
            let raw: BTreeMap<String, JobSockets> = jobs.design_sockets(ids, BTreeMap::new()).await;
            raw.into_iter()
                .map(|(k, v)| {
                    let reply = match v {
                        JobSockets::Ok { sockets, .. } => DesignSocketsReply::Ok(
                            sockets
                                .into_iter()
                                .map(|s| ListeningSocket { pid: Some(s.pid), address: s.address, port: s.port })
                                .collect(),
                        ),
                        JobSockets::Err { .. } => DesignSocketsReply::Failed,
                    };
                    (k, reply)
                })
                .collect()
        })
    }

    fn read_design_log(
        &self,
        job_id: &str,
        after: usize,
        max_bytes: usize,
    ) -> aiden_design_canvas::components::board_server_main::BoxFuture<BoardLogRead> {
        let jobs = Arc::clone(&self.jobs);
        let id = job_id.to_owned();
        Box::pin(async move {
            let read = jobs.read_design_log(&id, after, max_bytes).await;
            BoardLogRead { text: read.text, from: read.from, next: read.next, end: read.end, truncated: read.truncated }
        })
    }
}

struct FileWatcherAdapter {
    watcher: Arc<DesignFileWatcher>,
}

impl FileWatcherDeps for FileWatcherAdapter {
    fn set(&self, chat_id: &str, root: &Path, paths: Vec<String>) -> BoxFuture<'static, ()> {
        let watcher = Arc::clone(&self.watcher);
        let chat = chat_id.to_owned();
        let root_buf = root.to_path_buf();
        Box::pin(async move {
            let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
            watcher.set(&chat, &root_buf, &refs).await;
        })
    }

    fn clear(&self, chat_id: &str) {
        self.watcher.clear(chat_id);
    }

    fn own_write(&self, chat_id: &str, rel_path: &str, next: &str) -> Box<dyn FnOnce(bool) + Send> {
        self.watcher.own_write(chat_id, rel_path, next)
    }
}

struct StylesWatcherAdapter {
    watcher: DesignMdWatcher,
}

impl StylesWatchCleanup for StylesWatcherAdapter {
    fn clear_chat(&self, chat_id: &str) {
        self.watcher.clear_chat(chat_id);
    }
}

impl StylesWatchDeps for StylesWatcherAdapter {
    fn set(
        &self,
        chat_id: &str,
        workspace_id: &str,
        seq: u64,
        app_roots: Vec<String>,
    ) -> BoxFuture<'static, Vec<String>> {
        let watcher = self.watcher.clone();
        let chat = chat_id.to_owned();
        let ws = workspace_id.to_owned();
        Box::pin(async move {
            let refs: Vec<&str> = app_roots.iter().map(String::as_str).collect();
            watcher.set(&chat, &ws, seq, &refs).await.failed
        })
    }

    fn clear_chat(&self, chat_id: &str) {
        self.watcher.clear_chat(chat_id);
    }
}

struct WorkspaceAppsCleanupAdapter {
    app_servers: DesignAppServers,
    board_servers: DesignBoardServers,
    app_frame_errors: Arc<Mutex<DesignAppFrameErrors>>,
    design_md_watcher: DesignMdWatcher,
    app_save_watcher: DesignAppSaveWatcher,
    component_snapshots: ComponentSnapshotQueue,
    file_watcher: Arc<DesignFileWatcher>,
    grants: Arc<DesignGrantRegistry>,
}

impl WorkspaceAppsCleanup for WorkspaceAppsCleanupAdapter {
    fn forget_workspace<'a>(
        &'a self,
        workspace_id: &'a str,
        folder_path: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.app_save_watcher.forget_workspace(workspace_id);
            self.design_md_watcher.forget_workspace(workspace_id);
            self.component_snapshots.cancel_workspace(workspace_id);
            lock_unpoisoned(&self.app_frame_errors).forget_workspace(workspace_id);
            if let Some(folder) = folder_path {
                self.file_watcher.clear_root(Path::new(folder));
                self.grants.revoke_root(folder);
            }
            tokio::join!(
                self.app_servers.forget_workspace(workspace_id),
                self.board_servers.forget_workspace(workspace_id),
            );
            Ok(())
        })
    }
}

/// Bundle of `aiden_chats::application::design` hooks ready to mount in `chat_application.rs`.
pub struct DesignChatApplicationHooks {
    pub cleanup: Arc<dyn DesignChatCleanup>,
    pub carry: Arc<dyn DesignCanvasCarry>,
    pub entry: Arc<dyn DesignPagesOnEntry>,
    pub refused_workspaces: DesignRefusedWorkspaces,
}

/// Summary of startup recovery actions performed by [`DesktopDesignRuntime::startup_recovery`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesignStartupRecoveryReport {
    pub recovered_jobs: usize,
    pub recovered_deleted_chats: usize,
    pub studio_assets_opened: bool,
    pub errors: Vec<String>,
}

fn convert_apps_snapshot_to_handler(snap: &DesignAppsSnapshot) -> HandlerAppsSnapshot {
    let target = match snap.target {
        DesignAppsTarget::Single => "single",
        DesignAppsTarget::Choose => "choose",
        DesignAppsTarget::ReactNonweb => "react-nonweb",
        DesignAppsTarget::None => "none",
        DesignAppsTarget::Unavailable => "unavailable",
    };
    HandlerAppsSnapshot {
        workspace_id: snap.workspace_id.clone(),
        target: target.to_owned(),
        apps: snap
            .apps
            .iter()
            .map(|a| HandlerAppStatus {
                workspace_id: a.workspace_id.clone(),
                app_root: a.app_root.clone(),
                source: match a.source {
                    aiden_design_core::design_app::DesignAppSource::Attached => "attached".to_owned(),
                    aiden_design_core::design_app::DesignAppSource::Started => "started".to_owned(),
                },
                framework_label: a.framework_label.clone(),
                phase: a.phase,
                origin: a.origin.clone(),
                port: a.port,
            })
            .collect(),
        candidates: snap
            .candidates
            .iter()
            .map(|c| HandlerAppCandidate {
                app_root: c.app_root.clone(),
                name: c.name.clone(),
                framework: c
                    .framework
                    .and_then(|f| serde_json::to_value(f).ok().and_then(|v| v.as_str().map(ToOwned::to_owned))),
                framework_label: c.framework_label.clone(),
                mock: c.mock == Some(true),
            })
            .collect(),
        chosen: snap.chosen.clone(),
    }
}

fn convert_to_core_apps_snapshot(snap: &DesignAppsSnapshot) -> aiden_design_core::design_app::DesignAppsSnapshot {
    aiden_design_core::design_app::DesignAppsSnapshot {
        workspace_id: snap.workspace_id.clone(),
        target: snap.target,
        apps: snap.apps.clone(),
        candidates: snap.candidates.clone(),
        chosen: snap.chosen.clone(),
    }
}

fn to_detected_board_app(app: &DetectedApp) -> DetectedBoardApp {
    use aiden_design_canvas::app_server_a::server_core::PackageManagerSource;
    use aiden_design_canvas::components::common::{BoardPackageManagerInfo, BoardPackageManagerSource};
    DetectedBoardApp {
        root: app.root.clone(),
        install_root: app.install_root.clone(),
        framework: app.framework,
        script: app.script.clone(),
        scripts: app.scripts.clone(),
        uses_react: app.uses_react,
        installed: app.installed,
        mock: app.mock.unwrap_or(false),
        package_manager: BoardPackageManagerInfo {
            name: app.package_manager.name,
            source: match app.package_manager.source {
                PackageManagerSource::PackageManager => BoardPackageManagerSource::Field,
                PackageManagerSource::Lockfile
                | PackageManagerSource::Installed
                | PackageManagerSource::WorkspaceFile
                | PackageManagerSource::Enclosing => BoardPackageManagerSource::Lockfile,
                PackageManagerSource::None => BoardPackageManagerSource::None,
            },
            lockfile: app.package_manager.lockfile.clone(),
            lockfile_levels_up: app.package_manager.lockfile_levels_up,
            conflict: app.package_manager.conflict.clone(),
            field: app.package_manager.field,
            unsupported: app.package_manager.unsupported.clone(),
        },
    }
}

/// One shared process-wide composition of all production Design Mode & Studio services.
pub struct DesktopDesignRuntime {
    pub data_dir: PathBuf,
    pub rt_handle: Option<tokio::runtime::Handle>,
    directory: Arc<Mutex<HostDirectory>>,
    pub canvas_store: Arc<DesignCanvasStore>,
    pub chat_canvases: Arc<DesignChatCanvases>,
    pub views: DesignCanvasViews,
    pub grants: Arc<DesignGrantRegistry>,
    pub file_watcher: Arc<DesignFileWatcher>,
    pub pending_entries: PendingEntries,
    pub recent_written: RecentWrittenPages,
    pub loader: Arc<DesignCanvasLoader<DesktopDesignFlushableModule>>,
    pub chat_cleanup: Arc<DesignChatCleanupService>,
    pub workspace_cleanup: Arc<DesignWorkspaceCleanupService>,
    pub carry: Arc<DesignCanvasCarryService>,
    pub entry: Arc<DesignEntryService>,
    pub title_follow: Arc<DesignTitleFollowService>,
    pub offer_log: Arc<OfferLog>,
    pub refused_workspaces: DesignRefusedWorkspaces,
    pub app_records: DesignAppRecords,
    pub background_jobs: Arc<RealBackgroundJobs>,
    pub app_consent: Arc<DesignAppConsent>,
    pub board_consent: Arc<BoardAppConsent>,
    pub mode_consent: DesignModeConsent,
    /// The turns under way that may hold the canvas.
    pub(crate) canvas_turns: super::turn_notes::CanvasTurns,
    /// The pictures of the canvas asked of the window (`designCanvasSnapshots`).
    pub snapshots: DesignCanvasSnapshots,
    /// Which chats' frames count as somebody's own (`designLiveChats`).
    pub live_chats: DesignLiveChats,
    /// The DESIGN.md glue of the turns under way.
    pub(crate) design_md_turns: super::design_md_turn::ChatDesignMdTurns,
    /// What the open canvas shows, with the chat it belongs to.
    open_view_state: Mutex<Option<(String, DesignViewState)>>,
    pub mutation_gate: WorkspaceMutationGate,
    pub app_servers: DesignAppServers,
    pub board_servers: DesignBoardServers,
    pub component_discovery: Arc<ComponentDiscoveryService>,
    pub component_snapshots: ComponentSnapshotQueue,
    pub design_md_reader: Arc<DesignMdReader>,
    pub design_md_watcher: DesignMdWatcher,
    pub app_frame_registry: AppFrameRegistry,
    /// Decides every request and navigation of the canvas's live pages.
    pub page_broker: Arc<DesignPageBroker>,
    /// Says when a running app's or board's files were saved.
    pub app_save_watcher: DesignAppSaveWatcher,
    /// Whether Aiden itself is drawn dark (`effectiveAppScheme`).
    app_dark: Arc<AtomicBool>,
    pub app_frame_errors: Arc<Mutex<DesignAppFrameErrors>>,
    pub studio_assets: StudioAssetStore,
    pub studio_grants: Arc<StudioAssetGrants>,
    pub studio_protocol: Arc<StudioAssetProtocolRegistry>,
    pub element_chips: ElementChipStore,
    pub ipc_registry: DesignCanvasIpcRegistry,
    pub page_ledger: Option<Arc<PageFileLedger>>,
    home_dir: PathBuf,
    recovery_done: Arc<AtomicBool>,
    design_mode_enabled: Arc<AtomicBool>,
    design_live_enabled: Arc<AtomicBool>,
    create_images_enabled: Arc<AtomicBool>,
    host_io: Arc<Mutex<HostIoBridge>>,
    primary_owner: Mutex<Option<Arc<DesktopConsentOwner>>>,
    next_owner_id: AtomicU64,
    notify_fn: Arc<dyn Fn(DesignRuntimeNotification) + Send + Sync>,
    subscribers: Arc<Mutex<Vec<mpsc::Sender<DesignRuntimeNotification>>>>,
    pub(super) _unsub_app_status: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub(super) _unsub_board_status: Mutex<Option<BoardUnsubscribeFn>>,
}

impl DesktopDesignRuntime {
    /// The window's answer to a [`DesignRuntimeNotification::SnapshotRequested`]: its picture, or
    /// `None` when the canvas is not on screen.
    pub fn answer_snapshot(&self, request_id: &str, data_url: Option<&str>) {
        if let Some(owner) = self.primary_owner() {
            let answerer = SnapshotOwnerIdentity {
                id: owner.window_id(),
                document_id: owner.doc_id().to_owned(),
                is_destroyed: SnapshotOwner::is_destroyed(owner.as_ref()),
            };
            self.snapshots.answer(request_id, data_url, &answerer);
        }
    }

    /// `settleDesignSystemOffer`: the chat's turn ended, normally when `delivered`. A DESIGN.md it
    /// drafted and wrote gets its Styles frame, and `on_drafted` runs for each.
    pub(crate) fn settle_design_md_turn(
        &self,
        chat_id: &str,
        delivered: bool,
        on_drafted: impl Fn() + Send + Sync + 'static,
    ) {
        self.canvas_turns.end(chat_id);
        let Some(turn) = self.design_md_turns.take(chat_id) else { return };
        self.spawn(async move { (0..turn.settle(delivered).await).for_each(|_| on_drafted()) });
    }

    /// The held canvas tools once design mode is on in the chat (`canvasToolsEnteredNow`).
    pub(crate) fn entered_canvas_tools(&self, chat_id: &str) -> Option<crate::design::DesignTurnToolsInput> {
        let input = self.canvas_turns.held(chat_id)?;
        (self.design_mode_enabled() && self.is_chat_design_mode_on(chat_id)).then_some(input)
    }

    /// Creates the single process-wide Design Mode & Studio runtime rooted at `data_dir`
    /// with the long-lived desktop Tokio `rt_handle`.
    pub fn new(data_dir: &Path, rt_handle: tokio::runtime::Handle) -> Arc<Self> {
        Self::new_with_optional_runtime(data_dir, Some(rt_handle), base_process_env(), home_dir_fallback(data_dir))
    }

    /// Creates the single process-wide Design Mode & Studio runtime for the desktop app.
    /// Reuses an ambient Tokio runtime when present (e.g. inside `#[tokio::test]`), otherwise
    /// builds a dedicated 2-worker Tokio runtime owned by `Services`.
    pub fn new_for_desktop(data_dir: &Path) -> (Arc<Self>, Option<Arc<tokio::runtime::Runtime>>) {
        Self::new_for_desktop_with_env(data_dir, &home_dir_fallback(data_dir), &aiden_core::EnvSnapshot::empty())
    }

    /// [`Self::new_for_desktop`] with the app's home folder and launch environment. The launch
    /// snapshot (which may hold only the names the app reads) is laid over the process
    /// environment, so its `HOME`, `PATH` and `AIDEN_*` values reach the dev servers and knobs.
    pub fn new_for_desktop_with_env(
        data_dir: &Path,
        home: &Path,
        launch_env: &aiden_core::EnvSnapshot,
    ) -> (Arc<Self>, Option<Arc<tokio::runtime::Runtime>>) {
        let mut env = base_process_env();
        env.extend(launch_env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())));
        let home = home.to_path_buf();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            return (Self::new_with_optional_runtime(data_dir, Some(handle), env, home), None);
        }
        match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
            Ok(rt) => {
                let handle = rt.handle().clone();
                (Self::new_with_optional_runtime(data_dir, Some(handle), env, home), Some(Arc::new(rt)))
            }
            Err(_) => (Self::new_with_optional_runtime(data_dir, None, env, home), None),
        }
    }

    fn new_with_optional_runtime(
        data_dir: &Path,
        rt_handle: Option<tokio::runtime::Handle>,
        process_env: BTreeMap<String, String>,
        home_dir: PathBuf,
    ) -> Arc<Self> {
        let data_dir_buf = data_dir.to_path_buf();
        let app_path = locate_app_path();
        let directory = Arc::new(Mutex::new(HostDirectory::default()));
        let host_io = Arc::new(Mutex::new(HostIoBridge { viewport: (1440, 900), ..HostIoBridge::default() }));
        let subscribers: Arc<Mutex<Vec<mpsc::Sender<DesignRuntimeNotification>>>> = Arc::new(Mutex::new(Vec::new()));
        let recovery_done = Arc::new(AtomicBool::new(false));
        let design_mode_enabled = Arc::new(AtomicBool::new(true));
        let design_live_enabled = Arc::new(AtomicBool::new(true));
        let create_images_enabled = Arc::new(AtomicBool::new(false));

        let notify_fn: Arc<dyn Fn(DesignRuntimeNotification) + Send + Sync> = {
            let subs = Arc::clone(&subscribers);
            Arc::new(move |event: DesignRuntimeNotification| {
                let mut guard = lock_unpoisoned(&subs);
                guard.retain(|tx| tx.send(event.clone()).is_ok());
            })
        };

        let broadcast_canvas: Arc<dyn Fn(DesignCanvasUpdated) + Send + Sync> = {
            let notify = Arc::clone(&notify_fn);
            Arc::new(move |updated| notify(DesignRuntimeNotification::CanvasUpdated(updated)))
        };

        // 1. Canvas store & views with long-lived tokio runtime handle.
        let canvases_root = data_dir_buf.join("design-canvases");
        let base_store = DesignCanvasStore::new(DesignCanvasStoreOptions::for_root(canvases_root));
        let canvas_store = Arc::new(match rt_handle.clone() {
            Some(h) => base_store.with_runtime(h),
            None => base_store,
        });

        let views_root = data_dir_buf.join("design-canvas-views");
        let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
            root: Some(Arc::new(move || views_root.clone())),
            runtime: rt_handle.clone(),
            ..DesignCanvasViewsOptions::default()
        });

        let workspace_id_of = {
            let dir = Arc::clone(&directory);
            Arc::new(move |chat_id: String| {
                let dir = Arc::clone(&dir);
                Box::pin(async move { lock_unpoisoned(&dir).resolve_chat(&chat_id).map(|c| c.workspace_id) })
                    as BoxFuture<'static, Option<String>>
            })
        };
        let workspace_exists = {
            let dir = Arc::clone(&directory);
            Arc::new(move |workspace_id: String| {
                let dir = Arc::clone(&dir);
                Box::pin(async move {
                    let guard = lock_unpoisoned(&dir);
                    if guard.workspaces.is_empty() && guard.config_stores.is_none() {
                        // Allow standalone workspace IDs before desktop binds workspace directory.
                        true
                    } else {
                        guard.resolve_workspace(&workspace_id).is_some()
                    }
                }) as BoxFuture<'static, bool>
            })
        };
        let chat_is_live = {
            let dir = Arc::clone(&directory);
            Arc::new(move |chat_id: String, workspace_id: String| {
                let dir = Arc::clone(&dir);
                Box::pin(async move {
                    lock_unpoisoned(&dir).resolve_chat(&chat_id).is_some_and(|c| c.workspace_id == workspace_id)
                }) as BoxFuture<'static, bool>
            })
        };

        let chat_canvases = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
            store: Arc::clone(&canvas_store)
                as Arc<dyn aiden_design_canvas::canvas_store::store::ChatCanvasesStoreBackend>,
            workspace_id_of,
            workspace_exists: Some(workspace_exists),
            chat_is_live: Some(chat_is_live),
        }));

        // 2. Grants, watchers, pending entries, loader, offer log, refused workspaces.
        let grants = Arc::new(DesignGrantRegistry::new());
        let refused_workspaces = DesignRefusedWorkspaces::new();
        let pending_entries = PendingEntries::new();
        let recent_written = RecentWrittenPages::new();
        let offer_log = Arc::new(OfferLog::new(OfferLogOptions::for_file(data_dir_buf.join("design-offers.json"))));

        let file_watcher = Arc::new(DesignFileWatcher::new(DesignFileWatcherDeps {
            on_change: {
                let notify = Arc::clone(&notify_fn);
                Arc::new(move |changed| notify(DesignRuntimeNotification::FilesChanged(changed)))
            },
            allowed: None,
            // Native OS `notify::recommended_watcher` backend.
            watch: None,
            debounce_ms: None,
            own_write_window_ms: None,
            now: None,
            wall_now: None,
            neighbour_lookback_ms: None,
            noting: None,
        }));

        let views_for_loader = views.clone();
        let views_for_peek = views.clone();
        let loader = Arc::new(DesignCanvasLoader::new(DesignCanvasLoaderDeps {
            load_module: Arc::new(move || {
                let v = views_for_loader.clone();
                Box::pin(async move { Ok(Arc::new(DesktopDesignFlushableModule { views: v })) })
            }),
            peek_registered: Some(Arc::new(move || {
                Some(Arc::new(views_for_peek.clone()) as Arc<dyn DesignCanvasFlushableViews>)
            })),
            on_flush_error: Some(Arc::new(|err| {
                eprintln!("[design] views flush error: {err}");
            })),
        }));

        // 3. DESIGN.md reader + native `notify` watcher.
        let design_md_reader = Arc::new(DesignMdReader::new(DesignMdReaderDeps {
            clock: Some(Arc::new(SystemClock::new())),
            ..DesignMdReaderDeps::default()
        }));
        let design_md_watcher = DesignMdWatcher::new(DesignMdWatcherDeps {
            platform: WatchPlatform::current(),
            // Native OS `notify::recommended_watcher`.
            watch: None,
            pin_folder: None,
            confine: None,
            workspace_root: {
                let dir = Arc::clone(&directory);
                Arc::new(move |ws_id: String| {
                    let dir = Arc::clone(&dir);
                    Box::pin(async move { lock_unpoisoned(&dir).resolve_workspace(&ws_id).and_then(|w| w.folder_path) })
                })
            },
            locate: None,
            ref_targets: Some({
                // A linked component file that appears or goes refreshes the Styles frame's links.
                let reader = Arc::clone(&design_md_reader);
                Arc::new(move |root: PathBuf, app_root: String, at: DesignMdWatchLocation| {
                    let reader = Arc::clone(&reader);
                    Box::pin(async move {
                        let (Some(path), Some(source)) = (at.file, at.source) else { return Ok(Vec::new()) };
                        let located =
                            LocatedDesignMd::Found { path, source, searched: Vec::new(), target_file: at.target_file };
                        let refs = reader.read_component_refs(&root, &located, &app_root).await;
                        let files: Vec<&str> = refs.iter().map(|r| r.file.as_str()).collect();
                        Ok(resolve_component_ref_watch_targets(&root, &app_root, &files).await)
                    })
                })
            }),
            on_changed: {
                let notify = Arc::clone(&notify_fn);
                Arc::new(move |changed| notify(DesignRuntimeNotification::DesignSystemChanged(changed)))
            },
            log: Arc::new(|code| {
                eprintln!("[design-md-watch] {code}");
            }),
            enabled: {
                let live = Arc::clone(&design_live_enabled);
                Arc::new(move || live.load(Ordering::Acquire))
            },
            sleep: None,
        });

        // 4. ONE shared `DesignAppRecords` instance cloned into BOTH `DesignAppServers` and `DesignBoardServers` (Opus CM1).
        let records_path = data_dir_buf.join("design-app-records.json");
        let app_records = DesignAppRecords::new(move || records_path.clone());

        // 5. Real background jobs in `<data_dir>/logs` (never `/tmp`), real attach scanner, consents, gate.
        let background_jobs = Arc::new(RealBackgroundJobs::new(RealBackgroundJobsOptions::in_app_data(&data_dir_buf)));
        let app_consent = Arc::new(DesignAppConsent::new(DESIGN_APP_CONSENT_TIMEOUT_MS));
        let board_consent = Arc::new(BoardAppConsent::new(DESIGN_APP_CONSENT_TIMEOUT_MS));
        let mode_consent = DesignModeConsent::default();
        let mutation_gate = WorkspaceMutationGate::new();

        let owned_jobs = Arc::clone(&background_jobs);
        let attach = Arc::new(RealDesignAppAttach::default_for_process(
            HashSet::new(),
            Some(Box::new(move |rows| owned_jobs.owned_pids(rows))),
            Vec::new(),
        ));

        let views_presence = Arc::new(ViewsPresenceAdapter { views: views.clone() });
        let env_map: HashMap<String, String> = process_env.clone().into_iter().collect();

        // 6. Real `DesignAppServers`.
        let app_servers = DesignAppServers::new(DesignAppServersDeps {
            jobs: Arc::clone(&background_jobs) as Arc<dyn DesignAppJobs>,
            on_job_change: {
                let jobs = Arc::clone(&background_jobs);
                Arc::new(move |listener| jobs.on_design_change(listener))
            },
            detect: {
                let home = home_dir.clone();
                Arc::new(move |root: String| {
                    let home = home.clone();
                    Box::pin(async move {
                        tokio::task::spawn_blocking(move || detect_web_app_confined(Path::new(&root), None, &home))
                            .await
                            .unwrap_or_else(|_| aiden_design_canvas::app_server_b::server_core::WebAppDetection {
                                apps: Vec::new(),
                                truncated: false,
                            })
                    })
                })
            },
            read_config: Arc::new(|root: String| {
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || read_canvas_config(Path::new(&root)))
                        .await
                        .map_err(|e| e.to_string())
                })
            }),
            save_config_app: Arc::new(|root: String, app_root: String, script: String, _signal| {
                Box::pin(async move {
                    save_canvas_config_app(Path::new(&root), &SaveCanvasConfigChoice { root: app_root, script }, None)
                        .await
                })
            }),
            toolchain: {
                let env_for_tc = env_map.clone();
                Arc::new(move |app: DetectedApp| {
                    let env_for_tc = env_for_tc.clone();
                    Box::pin(async move {
                        tokio::task::spawn_blocking(move || {
                            let deps = default_app_toolchain_deps(env_for_tc.clone());
                            let rt_env = DesignToolchainRuntime { is_packaged: false, env: env_for_tc };
                            resolve_design_toolchain(&app.package_manager, &rt_env, &deps)
                        })
                        .await
                        .unwrap_or(
                            aiden_design_canvas::app_server_b::toolchain::AppToolchain::Err(
                                aiden_design_core::design_app::ToolchainProblem::NodeMissing,
                            ),
                        )
                    })
                })
            },
            fingerprint: Arc::new(|ws_root: String, app: DetectedApp| {
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || read_launch_surface(Path::new(&ws_root), &app))
                        .await
                        .unwrap_or_else(|e| {
                            aiden_design_canvas::app_server_b::launch_support::LaunchSurfaceOutcome::Error(
                                e.to_string(),
                            )
                        })
                })
            }),
            dirs_unchanged: Arc::new(|dirs| {
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || launch_dirs_unchanged(&dirs)).await.unwrap_or(false)
                })
            }),
            records: Arc::new(app_records.clone()),
            choose_port: Arc::new(|sticky, fallback| {
                Box::pin(async move {
                    choose_app_port(aiden_design_canvas::app_server_a::app_ports::ChooseAppPortInput {
                        sticky,
                        fallback,
                        probe: None,
                        os_port: None,
                    })
                    .await
                })
            }),
            os_port: Arc::new(|| Box::pin(default_os_port())),
            consent: Arc::clone(&app_consent)
                as Arc<dyn aiden_design_canvas::app_server_b::launch_support::ConsentService>,
            views: Arc::clone(&views_presence) as Arc<dyn DesignAppViews>,
            workspace: {
                let dir = Arc::clone(&directory);
                Arc::new(move |ws_id: String| {
                    let dir = Arc::clone(&dir);
                    Box::pin(async move {
                        let rec = lock_unpoisoned(&dir).resolve_workspace(&ws_id)?;
                        Some(DesignWorkspace {
                            id: rec.id,
                            path: rec.folder_path.map(|p| p.to_string_lossy().into_owned()),
                            permission: launch_workspace_permission(rec.permission),
                        })
                    })
                })
            },
            gate: mutation_gate.clone(),
            recovery_ready: {
                let done = Arc::clone(&recovery_done);
                Arc::new(move || {
                    let ready = done.load(Ordering::Acquire);
                    Box::pin(async move { ready })
                })
            },
            launch_env: {
                let env = process_env.clone();
                Arc::new(move || (env.clone(), Vec::new()))
            },
            report: Arc::new(|_| {}),
            enabled: Some({
                let live = Arc::clone(&design_live_enabled);
                Arc::new(move || live.load(Ordering::Acquire))
            }),
            platform: Some(current_platform_name().to_owned()),
            timers: Arc::new(TokioTimerDriver::new()),
            limits: {
                let mut lim = DesignAppLimits::default();
                if let Some(grace) = parse_e2e_grace_ms(&env_map) {
                    lim.grace_ms = grace;
                }
                lim
            },
            attach: Some(attach),
            clear_toolchain_cache: Some(Arc::new(clear_app_toolchain_cache)),
            discover_routes: Some(Arc::new(|ws_root, app_root, route_app| {
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || {
                        discover_routes(Path::new(&ws_root), &app_root, route_app, None, Some(&RealRouteFs))
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                })
            })),
            mock_inputs: Some(Arc::new(|root: String| {
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || {
                        let read = read_mock_inputs(Path::new(&root));
                        MockOfferInputs { folders: read.folders, patterns: read.patterns, config: read.config }
                    })
                    .await
                    .map_err(|e| e.to_string())
                })
            })),
            scaffold: Some(Arc::new(DesktopDesignAppScaffoldDeps {
                app_path: app_path.clone(),
                env: env_map.clone(),
                design_md_reader: Arc::clone(&design_md_reader),
                chat_canvases: Arc::clone(&chat_canvases),
                views: views.clone(),
                directory: Arc::clone(&directory),
                broadcast: Arc::clone(&broadcast_canvas),
                notify: Arc::clone(&notify_fn),
            })),
            log: None,
        });

        // 7. Real `DesignBoardServers` sharing the EXACT same `app_records` instance + embedded runner.
        let component_discovery = Arc::new(ComponentDiscoveryService::new());
        let data_dir_for_board = data_dir_buf.clone();
        let data_dir_for_resolve = data_dir_buf.clone();
        let data_dir_for_runner = data_dir_buf.clone();
        let home_for_board = home_dir.clone();
        let app_path_for_board = app_path.clone();
        let env_for_resolve = process_env.clone();
        let discovery_for_board = Arc::clone(&component_discovery);
        let board_servers = create_design_board_servers(DesignBoardServersDeps {
            jobs: Arc::new(RealBoardJobsAdapter { jobs: Arc::clone(&background_jobs) }),
            on_job_change: {
                let jobs = Arc::clone(&background_jobs);
                Arc::new(move |listener| {
                    let unsub = jobs.on_design_change(move |view| {
                        listener(convert_app_job_to_board_job(view));
                    });
                    let guard = Mutex::new(Some(unsub));
                    Box::new(move || {
                        if let Some(f) = lock_unpoisoned(&guard).take() {
                            f();
                        }
                    })
                })
            },
            detect: Arc::new(move |ws_root: &Path| {
                let ws_buf = ws_root.to_path_buf();
                let home = home_for_board.clone();
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || {
                        let detected = detect_web_app_confined(&ws_buf, None, &home);
                        detected.apps.iter().filter(|app| app.kind == AppKind::Web).map(to_detected_board_app).collect()
                    })
                    .await
                    .unwrap_or_default()
                })
            }),
            resolve_runtime: Arc::new(move |ws_root: &Path, app: &DetectedBoardApp| {
                let ws_buf = ws_root.to_path_buf();
                let app_owned = app.clone();
                let ud = data_dir_for_resolve.clone();
                let ap = app_path_for_board.clone();
                let env = env_for_resolve.clone();
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || {
                        let deps = BoardRuntimeDeps {
                            runtime: Some(BoardRuntimeEnv {
                                is_packaged: false,
                                env,
                                resources_path: None,
                                app_path: Some(ap),
                            }),
                            user_data_dir: Some(ud),
                            ..BoardRuntimeDeps::default()
                        };
                        resolve_board_runtime(&ws_buf, &app_owned, &deps)
                    })
                    .await
                    .unwrap_or(
                        aiden_design_canvas::components::board_runtime::BoardRuntimeResult::Err(
                            aiden_design_core::design_app::DesignAppProblem::NoAccess,
                        ),
                    )
                })
            }),
            fingerprint: Arc::new(|ws_root: &Path, app_root: &str, opts| {
                let ws_buf = ws_root.to_path_buf();
                let root_owned = app_root.to_owned();
                let opts_owned = opts.clone();
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || read_board_surface(&ws_buf, &root_owned, &opts_owned))
                        .await
                        .unwrap_or_else(|_| {
                            aiden_design_canvas::components::board_fingerprint::BoardSurfaceResult::Problem(
                                aiden_design_canvas::components::board_fingerprint::BoardSurfaceProblem {
                                    problem: "launch-file-unreadable".to_owned(),
                                    file: String::new(),
                                },
                            )
                        })
                })
            }),
            discover_setup: Arc::new(move |ws_root: &Path, app_root: &str| {
                let ws_buf = ws_root.to_path_buf();
                let root_owned = app_root.to_owned();
                let svc = Arc::clone(&discovery_for_board);
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || match svc.discover(&ws_buf, &root_owned, false) {
                        ComponentDiscoveryOutput::Ok(res) => BoardSetupInfo {
                            setup_file: res.setup_file.map(|rel| ws_buf.join(rel)),
                            setup_error: res.setup_error,
                            entries: Some(res.files.into_iter().map(|f| f.file).collect()),
                        },
                        ComponentDiscoveryOutput::Unconfined { .. } => BoardSetupInfo::default(),
                    })
                    .await
                    .unwrap_or_default()
                })
            }),
            dirs_unchanged: Some(Arc::new(|dirs| {
                let dirs_owned = dirs.clone();
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || board_dirs_unchanged(&dirs_owned)).await.unwrap_or(false)
                })
            })),
            install_bundled_runtime: Some(Arc::new(|input| Box::pin(install_bundled_board_runtime(input)))),
            verify_bundled_runtime_ready: Some(Arc::new(|runtime_dir, spec, is_packaged| {
                let dir = runtime_dir.to_path_buf();
                let spec_owned = spec.clone();
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || is_bundled_runtime_ready(&dir, &spec_owned, is_packaged))
                        .await
                        .unwrap_or(BundledRuntimeReadyResult::NotReady)
                })
            })),
            cancel_runtime_installs: None,
            is_packaged: false,
            records: app_records.clone(),
            choose_port: Arc::new(|sticky, fallback| {
                Box::pin(async move {
                    choose_app_port(aiden_design_canvas::app_server_a::app_ports::ChooseAppPortInput {
                        sticky,
                        fallback,
                        probe: None,
                        os_port: None,
                    })
                    .await
                    .unwrap_or(fallback)
                })
            }),
            consent: Arc::clone(&board_consent)
                as Arc<dyn aiden_design_canvas::components::board_server_main::BoardConsentService>,
            views: views_presence as Arc<dyn BoardViewsPresence>,
            workspace: {
                let dir = Arc::clone(&directory);
                Arc::new(move |ws_id: &str| {
                    let dir = Arc::clone(&dir);
                    let ws_id = ws_id.to_owned();
                    Box::pin(async move {
                        let rec = lock_unpoisoned(&dir).resolve_workspace(&ws_id)?;
                        let path = rec.folder_path?;
                        Some(DesignBoardWorkspace {
                            id: rec.id,
                            path,
                            permission: match rec.permission {
                                DesignWorkspacePermission::None => BoardWorkspacePermission::None,
                                DesignWorkspacePermission::ReadOnly => BoardWorkspacePermission::ReadOnly,
                                DesignWorkspacePermission::ReadWrite | DesignWorkspacePermission::Full => {
                                    BoardWorkspacePermission::Full
                                }
                            },
                        })
                    })
                })
            },
            gate: Arc::new(MutationGateAdapter { gate: mutation_gate.clone() }),
            recovery_ready: {
                let done = Arc::clone(&recovery_done);
                Arc::new(move || {
                    let ready = done.load(Ordering::Acquire);
                    Box::pin(async move { ready })
                })
            },
            launch_env: Arc::new(move || BoardLaunchEnv { env: process_env.clone(), provider_keys: Vec::new() }),
            user_data_dir: Arc::new(move || data_dir_for_board.clone()),
            runner_path: Arc::new(move || {
                default_board_runner_path(&data_dir_for_runner).unwrap_or_else(|_| {
                    data_dir_for_runner.join("design-board-runtime").join("design-board-runner.mjs")
                })
            }),
            enabled: Some({
                let live = Arc::clone(&design_live_enabled);
                Arc::new(move || live.load(Ordering::Acquire))
            }),
            platform: current_platform_name().to_owned(),
            now: Some(Arc::new(|| {
                let clock = SystemClock::new();
                u64::try_from(clock.now_ms()).unwrap_or(0)
            })),
            timers: None,
            clear_toolchain_cache: Some(Arc::new(clear_board_toolchain_cache)),
        });

        // 8. Component snapshot queue, app frame registry, and frame errors store.
        // The live pages' requests and navigations, decided as main's default session decides them.
        let page_broker = DesignPageBroker::new(PageBrokerDeps {
            live: Arc::clone(&design_live_enabled),
            is_app_origin: {
                let (apps, boards) = (app_servers.clone(), board_servers.clone());
                Arc::new(move |origin: &str| apps.is_app_origin(origin) || boards.is_board_origin(origin))
            },
            app_for_origin: {
                let (apps, boards) = (app_servers.clone(), board_servers.clone());
                Arc::new(move |origin: &str| {
                    let (workspace_id, app_root) = apps
                        .app_for_origin(origin)
                        .or_else(|| boards.board_for_origin(origin).map(|b| (b.workspace_id, b.app_root)))?;
                    Some(AppOriginOwner { workspace_id, app_root })
                })
            },
            files: design_protocol_handler(DesignProtocolDeps {
                grants: Arc::clone(&grants),
                read_file: None,
                read_library: None,
            }),
            runtime: rt_handle.clone(),
        });
        // `renderComponentSnapshot`: a card loads behind the containment its live frame loads behind.
        let component_snapshots = {
            let (dir, broker) = (Arc::clone(&directory), Arc::clone(&page_broker));
            create_component_snapshot_queue(Arc::new(move |req, cancel| {
                let (dir, broker) = (Arc::clone(&dir), Arc::clone(&broker));
                Box::pin(async move {
                    let failed = ComponentSnapshotRenderResult::Err { reason: ComponentSnapshotRenderFailure::Failed };
                    let Some(browser) = lock_unpoisoned(&dir).browser.clone() else { return failed };
                    let engine = browser.engine();
                    let stopped = Arc::new(AtomicBool::new(false));
                    let stop = Arc::clone(&stopped);
                    let mut drawing = tokio::task::spawn_blocking(move || {
                        crate::design::hidden_pages::render_component_snapshot(engine, &broker, &req, stop)
                    });
                    tokio::select! {
                        drawn = &mut drawing => drawn.unwrap_or(failed),
                        () = cancel.cancelled() => {
                            stopped.store(true, Ordering::Release);
                            drawing.await.unwrap_or(failed)
                        }
                    }
                })
            }))
        };
        // 4b (S150, S151): saves in a running app's folders, told to every canvas once a burst.
        let app_save_watcher = DesignAppSaveWatcher::new(DesignAppSaveWatcherDeps {
            platform: current_platform_name().to_owned(),
            watch: native_app_save_watch(),
            list_directory: None,
            pin_folder: None,
            workspace_root: {
                let dir = Arc::clone(&directory);
                Arc::new(move |ws_id: &str| {
                    let root = lock_unpoisoned(&dir).resolve_workspace(ws_id).and_then(|w| w.folder_path);
                    Box::pin(async move { root })
                })
            },
            read_mock_aliases: Arc::new(|root: &Path| {
                let root = root.to_path_buf();
                Box::pin(async move { read_mock_aliases(&root).await })
            }),
            on_saved: {
                let (notify, discovery) = (Arc::clone(&notify_fn), Arc::clone(&component_discovery));
                Arc::new(move |saved| {
                    discovery.clear();
                    notify(DesignRuntimeNotification::AppSaved(saved));
                })
            },
            on_stopped: Some({
                let notify = Arc::clone(&notify_fn);
                Arc::new(move |off: SaveWatchStopped| {
                    notify(DesignRuntimeNotification::AppSaveWatchOff(save_watch_off(off)));
                })
            }),
            log: Arc::new(|code| eprintln!("[design] the app save watcher stopped: {code}")),
            enabled: {
                let live = Arc::clone(&design_live_enabled);
                Arc::new(move || live.load(Ordering::Acquire))
            },
            clock: None,
            scheduler: None,
        });
        let app_dark = Arc::new(AtomicBool::new(false));
        let app_frame_registry =
            page_broker.registry().unwrap_or_else(|| AppFrameRegistry::new(AppFrameRegistryOptions::default()));
        let app_frame_errors = Arc::new(Mutex::new(DesignAppFrameErrors::new()));

        // Subscribe to live status updates from app & board servers so UI subscribers and
        // `DesignAppFrameErrors` stay synchronized automatically.
        let unsub_app_status = {
            let (saves, runtime) = (app_save_watcher.clone(), rt_handle.clone());
            let errors = Arc::clone(&app_frame_errors);
            let notify = Arc::clone(&notify_fn);
            app_servers.on_status(move |snap| {
                lock_unpoisoned(&errors).sync_status(&snap.workspace_id, &snap.apps);
                if let Some(runtime) = &runtime {
                    let (saves, ws, apps) = (saves.clone(), snap.workspace_id.clone(), snap.apps.clone());
                    runtime.spawn(async move { saves.sync(&ws, &apps).await });
                }
                notify(DesignRuntimeNotification::AppsSnapshot(snap));
            })
        };
        let unsub_board_status = {
            let (saves, runtime) = (app_save_watcher.clone(), rt_handle.clone());
            let errors = Arc::clone(&app_frame_errors);
            let snapshots = component_snapshots.clone();
            let notify = Arc::clone(&notify_fn);
            board_servers.on_status(Arc::new(move |snap: DesignBoardSnapshot| {
                lock_unpoisoned(&errors).sync_board_status(&snap.workspace_id, &snap.boards);
                if let Some(runtime) = &runtime {
                    let (saves, ws, boards) = (saves.clone(), snap.workspace_id.clone(), snap.boards.clone());
                    runtime.spawn(async move { saves.sync_boards(&ws, &boards).await });
                }
                snapshots.sync_board_status(&snap);
                notify(DesignRuntimeNotification::BoardSnapshot(snap));
            }))
        };

        // 9. Liveness, title follow, chat cleanup, workspace cleanup, carry, and entry services.
        let is_live = create_design_live_chats(Arc::new(DirectoryChatLister { directory: Arc::clone(&directory) }));

        let title_follow = Arc::new(DesignTitleFollowService::new(DesignTitleFollowDeps {
            canvases: Arc::clone(&chat_canvases),
            title_of: {
                let dir = Arc::clone(&directory);
                Arc::new(move |chat_id: String| {
                    let dir = Arc::clone(&dir);
                    Box::pin(async move {
                        // `chatStore.getMeta(chatId)?.title`: the cached record keeps the title the
                        // chat had when design mode opened, so the store answers first.
                        let guard = lock_unpoisoned(&dir);
                        let stored = guard.chat_store.as_ref().and_then(|s| s.get_meta(&chat_id).ok().flatten());
                        stored
                            .and_then(|m| m.get("title").and_then(Value::as_str).map(str::to_owned))
                            .or_else(|| guard.resolve_chat(&chat_id).map(|c| c.title))
                    })
                })
            },
            broadcast: Arc::clone(&broadcast_canvas),
            on_error: Some(Arc::new(|err| eprintln!("[design-title-follow] {err}"))),
        }));

        let styles_watch_adapter = Arc::new(StylesWatcherAdapter { watcher: design_md_watcher.clone() });

        let base_cleanup = DesignChatCleanupService::new(DesignChatCleanupDeps {
            store: Arc::clone(&canvas_store)
                as Arc<dyn aiden_design_canvas::canvas_store::cleanup::CleanupStoreBackend>,
            views: Arc::new(views.clone()),
            broadcast: Some(Arc::clone(&broadcast_canvas)),
            styles_watch: Some(Arc::clone(&styles_watch_adapter) as Arc<dyn StylesWatchCleanup>),
        });
        let chat_cleanup = Arc::new(match rt_handle.clone() {
            Some(h) => base_cleanup.with_runtime(h),
            None => base_cleanup,
        });

        let workspace_cleanup = Arc::new(DesignWorkspaceCleanupService::new(DesignWorkspaceCleanupDeps {
            store: Arc::clone(&canvas_store)
                as Arc<dyn aiden_design_canvas::canvas_store::cleanup::WorkspaceCleanupStoreBackend>,
            views: Arc::new(views.clone()),
            apps: Some(Arc::new(WorkspaceAppsCleanupAdapter {
                app_servers: app_servers.clone(),
                board_servers: board_servers.clone(),
                app_frame_errors: Arc::clone(&app_frame_errors),
                design_md_watcher: design_md_watcher.clone(),
                app_save_watcher: app_save_watcher.clone(),
                component_snapshots: component_snapshots.clone(),
                file_watcher: Arc::clone(&file_watcher),
                grants: Arc::clone(&grants),
            })),
        }));

        let base_carry = DesignCanvasCarryService::new(DesignCanvasCarryDeps {
            store: Arc::clone(&canvas_store),
            views: views.clone(),
            broadcast: Some(Arc::clone(&broadcast_canvas)),
            new_id: Arc::new(new_uuid),
            is_live: Some(Arc::clone(&is_live)),
        });
        let carry = Arc::new(match rt_handle.clone() {
            Some(h) => base_carry.with_runtime(h),
            None => base_carry,
        });

        let base_entry = DesignEntryService::new(DesignEntryDeps {
            store: Arc::clone(&chat_canvases),
            views: views.clone(),
            recent: recent_written.clone(),
            pending: pending_entries.clone(),
            title_follow: Arc::clone(&title_follow)
                as Arc<dyn aiden_design_canvas::canvas_store::entry::EntryTitleFollower>,
            is_live: Arc::clone(&is_live),
            design_mode_on: {
                let dir = Arc::clone(&directory);
                Arc::new(move |chat_id: String| {
                    let dir = Arc::clone(&dir);
                    Box::pin(async move { lock_unpoisoned(&dir).resolve_chat(&chat_id).is_some_and(|c| c.design_mode) })
                })
            },
            broadcast: Arc::clone(&broadcast_canvas),
            focus: {
                let notify = Arc::clone(&notify_fn);
                Arc::new(move |req| notify(DesignRuntimeNotification::EntryFocused(req)))
            },
            new_id: Arc::new(new_uuid),
            live: Some(DesignEntryLiveDeps {
                snapshot: {
                    let srv = app_servers.clone();
                    Arc::new(move |ws_id: String| {
                        let srv = srv.clone();
                        Box::pin(async move { Ok(convert_to_core_apps_snapshot(&srv.snapshot(&ws_id).await)) })
                    })
                },
                read_config: Arc::new(|ws_root: PathBuf| {
                    Box::pin(async move {
                        tokio::task::spawn_blocking(move || read_canvas_config(&ws_root)).await.ok().flatten()
                    })
                }),
                on_app_frame_added: Arc::new(|width| report_app_frame_added("aiden", width)),
            }),
        });
        let entry = Arc::new(match rt_handle.clone() {
            Some(h) => base_entry.with_runtime(h),
            None => base_entry,
        });

        // 10. Real `aiden-studio` asset store + grants + protocol registry.
        let studio_root = data_dir_buf.join("studio-assets");
        let studio_assets = StudioAssetStore::new(StudioAssetStoreOptions::new(
            move || studio_root.clone(),
            Arc::new(NativeStudioThumbnailer),
        ));
        let studio_grants = Arc::new(StudioAssetGrants::new());
        let studio_protocol = Arc::new(StudioAssetProtocolRegistry::new());
        let studio_protocol_install = Arc::clone(&studio_protocol);
        let _ = install_studio_asset_protocol(
            true,
            Arc::new(studio_assets.clone()),
            Arc::clone(&studio_grants) as Arc<dyn aiden_studio::StudioAssetGrantResolver>,
            move |handler| {
                let _ = studio_protocol_install.register(handler, |_, _| {});
            },
        );

        // 11. ONE shared `ElementChipStore`.
        let element_chips = ElementChipStore::new();

        // 12. Real `designCanvas:*` IPC handler registry.
        let ipc_registry = DesignCanvasIpcRegistry::new();
        let page_ledger = register_design_canvas_handlers(
            &ipc_registry,
            DesignCanvasHandlerDeps {
                enabled: {
                    let mode_on = Arc::clone(&design_mode_enabled);
                    Arc::new(move || mode_on.load(Ordering::Acquire))
                },
                store: Arc::clone(&chat_canvases),
                broadcast: Arc::clone(&broadcast_canvas),
                get_chat: {
                    let dir = Arc::clone(&directory);
                    Arc::new(move |chat_id: String| {
                        let dir = Arc::clone(&dir);
                        Box::pin(async move {
                            lock_unpoisoned(&dir).resolve_chat(&chat_id).map(|c| DesignCanvasChat {
                                id: c.id,
                                workspace_id: Some(c.workspace_id),
                                design_mode: c.design_mode,
                                bot_id: c.bot_id,
                                owner: c.owner,
                            })
                        })
                    })
                },
                grants: Arc::clone(&grants),
                views: views.clone(),
                when_sender_resets: None,
                refused_workspaces: Some(refused_workspaces.clone()),
                styles_watch: Some(styles_watch_adapter as Arc<dyn StylesWatchDeps>),
                sender_window_shown: None,
                send_focus: Some({
                    let notify = Arc::clone(&notify_fn);
                    Arc::new(move |_ev, req| notify(DesignRuntimeNotification::FocusRequested(req)))
                }),
                workspace_root: {
                    let dir = Arc::clone(&directory);
                    Arc::new(move |chat: DesignCanvasChat| {
                        let dir = Arc::clone(&dir);
                        Box::pin(async move {
                            let ws_id = chat.workspace_id.as_deref().unwrap_or("default");
                            lock_unpoisoned(&dir).resolve_workspace(ws_id).and_then(|w| w.folder_path)
                        })
                    })
                },
                window_for: {
                    let host_io = Arc::clone(&host_io);
                    let subscribers = Arc::clone(&subscribers);
                    let notify = Arc::clone(&notify_fn);
                    Arc::new(move |event| {
                        if event.is_destroyed() {
                            return None;
                        }
                        Some(Arc::new(DesktopCaptureWindow {
                            host_io: Arc::clone(&host_io),
                            subscribers: Arc::clone(&subscribers),
                            notify: Arc::clone(&notify),
                        }) as Arc<dyn CaptureWindow>)
                    })
                },
                write_clipboard_image: Some({
                    let host_io = Arc::clone(&host_io);
                    let notify = Arc::clone(&notify_fn);
                    Arc::new(move |img: CaptureImage| {
                        let Some(png_bytes) = decode_png_data_url(&img.data_url) else {
                            return;
                        };
                        if let Some(custom) = lock_unpoisoned(&host_io).clipboard_image.clone() {
                            custom(png_bytes);
                            return;
                        }
                        notify(DesignRuntimeNotification::HostRequest(DesignHostRequest::WriteClipboardImage {
                            png_bytes,
                        }));
                    })
                }),
                watcher: Arc::new(FileWatcherAdapter { watcher: Arc::clone(&file_watcher) }),
                pick_file: {
                    let host_io = Arc::clone(&host_io);
                    let subs = Arc::clone(&subscribers);
                    let notify = Arc::clone(&notify_fn);
                    Arc::new(move |_event, options: PickFileOptions| {
                        let host_io = Arc::clone(&host_io);
                        let subs = Arc::clone(&subs);
                        let notify = Arc::clone(&notify);
                        Box::pin(async move {
                            if let Some(custom) = lock_unpoisoned(&host_io).pick_file.clone() {
                                return custom(options);
                            }
                            if lock_unpoisoned(&subs).is_empty() {
                                return None;
                            }
                            let (tx, rx) = tokio::sync::oneshot::channel();
                            notify(DesignRuntimeNotification::HostRequest(DesignHostRequest::PickFile {
                                options,
                                reply: Arc::new(Mutex::new(Some(tx))),
                            }));
                            rx.await.ok().flatten()
                        })
                    })
                },
                save_file: {
                    let host_io = Arc::clone(&host_io);
                    let subs = Arc::clone(&subscribers);
                    let notify = Arc::clone(&notify_fn);
                    Arc::new(move |_event, options: SaveFileOptions| {
                        let host_io = Arc::clone(&host_io);
                        let subs = Arc::clone(&subs);
                        let notify = Arc::clone(&notify);
                        Box::pin(async move {
                            if let Some(custom) = lock_unpoisoned(&host_io).save_file.clone() {
                                return custom(options);
                            }
                            if lock_unpoisoned(&subs).is_empty() {
                                return None;
                            }
                            let (tx, rx) = tokio::sync::oneshot::channel();
                            notify(DesignRuntimeNotification::HostRequest(DesignHostRequest::SaveFile {
                                options,
                                reply: Arc::new(Mutex::new(Some(tx))),
                            }));
                            rx.await.ok().flatten()
                        })
                    })
                },
                render_frame: {
                    let (dir, broker) = (Arc::clone(&directory), Arc::clone(&page_broker));
                    Arc::new(move |req: ExportRenderRequest| {
                        let (dir, broker) = (Arc::clone(&dir), Arc::clone(&broker));
                        Box::pin(async move {
                            let browser = lock_unpoisoned(&dir).browser.clone().ok_or("No browser engine.")?;
                            let engine = browser.engine();
                            tokio::task::spawn_blocking(move || {
                                use crate::design::export_render::{render_artifact_frame, render_file_frame};
                                if req.url.starts_with("data:") {
                                    render_artifact_frame(engine, &req)
                                } else {
                                    render_file_frame(engine, &broker, &req)
                                }
                            })
                            .await
                            .map_err(|e| e.to_string())?
                        })
                    })
                },
                artifact_preview: {
                    let dir = Arc::clone(&directory);
                    Arc::new(move |chat_id: String, media_id: String, _theme: Option<serde_json::Value>| {
                        let dir = Arc::clone(&dir);
                        Box::pin(async move {
                            let store = lock_unpoisoned(&dir).generative_ui_artifacts.clone()?;
                            let artifact = store.artifact_for(&chat_id, &media_id).ok().flatten()?;
                            let html = store.html_for(&chat_id, &media_id).ok().flatten()?;
                            let wrap_opts =
                                GenerativeUiWrapOptions { inline: true, bridge_nonce: None, still_image: true };
                            let wrapped = wrap_generative_ui_html(&html, &artifact.title, None, &wrap_opts).ok()?;
                            let libs = load_generative_ui_host_libraries_in(&generative_ui_library_directory())
                                .unwrap_or_default();
                            let guest = inline_generative_ui_host_libraries(&wrapped, &libs, |lib| {
                                lib == GENERATIVE_UI_KIT_LIB
                                    || (aiden_browser::ui_state::referenced_library(&html, lib)
                                        && libs.contains_key(lib))
                            })
                            .unwrap_or(wrapped);
                            let b64 = base64::engine::general_purpose::STANDARD.encode(guest.as_bytes());
                            Some(format!("data:text/html;base64,{b64}"))
                        })
                    })
                },
                export_artifact_source: {
                    let dir = Arc::clone(&directory);
                    let host_io = Arc::clone(&host_io);
                    let subs = Arc::clone(&subscribers);
                    let notify = Arc::clone(&notify_fn);
                    Arc::new(move |_event, chat_id: String, media_id: String| {
                        let dir = Arc::clone(&dir);
                        let host_io = Arc::clone(&host_io);
                        let subs = Arc::clone(&subs);
                        let notify = Arc::clone(&notify);
                        Box::pin(async move {
                            let Some(store) = lock_unpoisoned(&dir).generative_ui_artifacts.clone() else {
                                return Err("Artifact store unavailable.".to_owned());
                            };
                            let Some(artifact) = store.artifact_for(&chat_id, &media_id).map_err(|e| e.to_string())?
                            else {
                                return Err("Artifact not found.".to_owned());
                            };
                            let Some(html) = store.html_for(&chat_id, &media_id).map_err(|e| e.to_string())? else {
                                return Err("Artifact HTML missing.".to_owned());
                            };
                            let libs = load_generative_ui_host_libraries_in(&generative_ui_library_directory())
                                .unwrap_or_default();
                            let document =
                                generative_ui_export_document(&html, &artifact.title, &libs, None).unwrap_or(html);
                            let opts = SaveFileOptions {
                                default_path: format!("{}.html", artifact.title.replace(['/', '\\'], "-")),
                                filters: vec![("HTML".to_owned(), vec!["html".to_owned()])],
                            };
                            let dest = if let Some(custom) = lock_unpoisoned(&host_io).save_file.clone() {
                                custom(opts)
                            } else if lock_unpoisoned(&subs).is_empty() {
                                None
                            } else {
                                let (tx, rx) = tokio::sync::oneshot::channel();
                                notify(DesignRuntimeNotification::HostRequest(DesignHostRequest::SaveFile {
                                    options: opts,
                                    reply: Arc::new(Mutex::new(Some(tx))),
                                }));
                                rx.await.ok().flatten()
                            };
                            let Some(dest) = dest else {
                                return Ok(false);
                            };
                            tokio::task::spawn_blocking(move || {
                                aiden_fs::write_file_atomic(
                                    &dest,
                                    document.as_bytes(),
                                    aiden_fs::WriteAtomic {
                                        mode: Some(0o600),
                                        mkdir_mode: Some(0o700),
                                        ..Default::default()
                                    },
                                )
                                .map_err(|e| e.to_string())
                            })
                            .await
                            .map_err(|e| e.to_string())??;
                            Ok(true)
                        })
                    })
                },
                artifact_html: {
                    let dir = Arc::clone(&directory);
                    Arc::new(move |chat_id: String, media_id: String| {
                        let dir = Arc::clone(&dir);
                        Box::pin(async move {
                            let store = lock_unpoisoned(&dir).generative_ui_artifacts.clone()?;
                            store.html_for(&chat_id, &media_id).ok().flatten()
                        })
                    })
                },
                artifact_title: {
                    let dir = Arc::clone(&directory);
                    Arc::new(move |chat_id: String, media_id: String| {
                        let dir = Arc::clone(&dir);
                        Box::pin(async move {
                            let store = lock_unpoisoned(&dir).generative_ui_artifacts.clone()?;
                            store.artifact_for(&chat_id, &media_id).ok().flatten().map(|a| a.title)
                        })
                    })
                },
                new_id: Some(Arc::new(new_uuid)),
                design_md: Some(DesignMdDeps {
                    enabled: {
                        let live = Arc::clone(&design_live_enabled);
                        Arc::new(move || live.load(Ordering::Acquire))
                    },
                    reader: None,
                    app_roots: None,
                }),
                app_frames: Some(AppFramesDeps {
                    enabled: {
                        let live = Arc::clone(&design_live_enabled);
                        Arc::new(move || live.load(Ordering::Acquire))
                    },
                    registry: {
                        let reg = app_frame_registry.clone();
                        Arc::new(move || Some(reg.clone()))
                    },
                    clear_settled: None,
                    render_app: Some({
                        let (dir, broker) = (Arc::clone(&directory), Arc::clone(&page_broker));
                        Arc::new(move |req: AppRenderRequest| {
                            let (dir, broker) = (Arc::clone(&dir), Arc::clone(&broker));
                            Box::pin(async move {
                                let browser = lock_unpoisoned(&dir).browser.clone().ok_or("No browser engine.")?;
                                let engine = browser.engine();
                                tokio::task::spawn_blocking(move || {
                                    crate::design::export_render::render_app_frame(engine, &broker, &req)
                                })
                                .await
                                .map_err(|e| e.to_string())?
                            })
                        })
                    }),
                    apps_snapshot: {
                        let srv = app_servers.clone();
                        Arc::new(move |ws_id: String| {
                            let srv = srv.clone();
                            Box::pin(async move { convert_apps_snapshot_to_handler(&srv.snapshot(&ws_id).await) })
                        })
                    },
                    app_for_origin: {
                        let srv = app_servers.clone();
                        Arc::new(move |origin: &str| srv.app_for_origin(origin))
                    },
                    app_routes: Some({
                        let srv = app_servers.clone();
                        Arc::new(move |ws_id: String, app_root: String| {
                            let srv = srv.clone();
                            Box::pin(async move {
                                use aiden_design_canvas::app_server_b::server_main::DesignAppRoutesResult;
                                match srv.routes(&ws_id, Some(&app_root)).await {
                                    DesignAppRoutesResult::Routes(list) => {
                                        serde_json::to_value(list).map_err(|e| e.to_string())
                                    }
                                    DesignAppRoutesResult::Unavailable => Err("unavailable".to_owned()),
                                    DesignAppRoutesResult::ChooseRoot { .. }
                                    | DesignAppRoutesResult::UnknownRoot { .. } => Err("no-app".to_owned()),
                                }
                            })
                        })
                    }),
                    boards_snapshot: Some({
                        let boards = board_servers.clone();
                        Arc::new(move |ws_id: String| {
                            let boards = boards.clone();
                            Box::pin(async move { boards.snapshot(&ws_id).await })
                        })
                    }),
                    board_for_origin: Some({
                        let boards = board_servers.clone();
                        Arc::new(move |origin: &str| {
                            boards.board_for_origin(origin).map(|info| (info.workspace_id, info.app_root))
                        })
                    }),
                    component_snapshots: Some(component_snapshots.clone()),
                    effective_app_scheme: Some({
                        let dark = Arc::clone(&app_dark);
                        Arc::new(move || {
                            let scheme = if dark.load(Ordering::Acquire) { "dark" } else { "light" };
                            Box::pin(async move { scheme.to_owned() })
                        })
                    }),
                    discover_components: Some({
                        let disc = Arc::clone(&component_discovery);
                        Arc::new(move |ws_root: PathBuf, app_root: String| {
                            let disc = Arc::clone(&disc);
                            Box::pin(async move {
                                tokio::task::spawn_blocking(move || match disc.discover(&ws_root, &app_root, false) {
                                    ComponentDiscoveryOutput::Ok(res) => HandlerComponentDiscovery::Ok {
                                        files: res
                                            .files
                                            .into_iter()
                                            .map(|f| HandlerComponentFile {
                                                file: f.file,
                                                title: Some(f.title),
                                                cards: f
                                                    .cards
                                                    .into_iter()
                                                    .map(|c| HandlerComponentCard {
                                                        export_name: c.export_name,
                                                        title: c.title,
                                                        width: c.width,
                                                        height: c.height,
                                                    })
                                                    .collect(),
                                                problem: f.problem.map(|p| format!("{p:?}").to_ascii_lowercase()),
                                            })
                                            .collect(),
                                    },
                                    ComponentDiscoveryOutput::Unconfined { .. } => {
                                        HandlerComponentDiscovery::Unavailable
                                    }
                                })
                                .await
                                .unwrap_or(HandlerComponentDiscovery::Unavailable)
                            })
                        })
                    }),
                    on_app_frame_added: Some(Arc::new(|width| report_app_frame_added("person", width))),
                    on_point_used: None,
                    on_drift_checked: None,
                    errors: Some(Arc::clone(&app_frame_errors)),
                    trash: Some({
                        let home = home_dir.clone();
                        Arc::new(move |path: PathBuf| {
                            let home = home.clone();
                            Box::pin(async move {
                                tokio::task::spawn_blocking(move || trash_file_to_os_trash(&path, &home))
                                    .await
                                    .map_err(|e| e.to_string())?
                            })
                        })
                    }),
                    broadcast_page_file: Some({
                        let notify = Arc::clone(&notify_fn);
                        Arc::new(move |outcome| notify(DesignRuntimeNotification::PageFileOutcome(outcome)))
                    }),
                    on_direction_adopted: None,
                }),
                workspace_access: Some({
                    let dir = Arc::clone(&directory);
                    Arc::new(move |chat: DesignCanvasChat| {
                        let dir = Arc::clone(&dir);
                        Box::pin(async move {
                            let ws_id = chat.workspace_id.as_deref().unwrap_or("default");
                            let rec = lock_unpoisoned(&dir).resolve_workspace(ws_id)?;
                            let root = rec.folder_path?;
                            Some(WorkspaceAccess { root, permission: rec.permission })
                        })
                    })
                }),
                track_background_work: None,
                page_fs: None,
            },
        );

        Arc::new(Self {
            canvas_turns: Default::default(),
            design_md_turns: Default::default(),
            open_view_state: Mutex::default(),
            data_dir: data_dir_buf,
            rt_handle,
            directory,
            canvas_store,
            chat_canvases,
            views,
            grants,
            file_watcher,
            pending_entries,
            recent_written,
            loader,
            chat_cleanup,
            workspace_cleanup,
            carry,
            entry,
            title_follow,
            offer_log,
            refused_workspaces,
            app_records,
            background_jobs,
            app_consent,
            board_consent,
            mode_consent,
            snapshots: DesignCanvasSnapshots::default(),
            live_chats: is_live,
            mutation_gate,
            app_servers,
            board_servers,
            component_discovery,
            component_snapshots,
            design_md_reader,
            design_md_watcher,
            app_frame_registry,
            page_broker,
            app_save_watcher,
            app_dark,
            app_frame_errors,
            studio_assets,
            studio_grants,
            studio_protocol,
            element_chips,
            ipc_registry,
            page_ledger,
            home_dir,
            recovery_done,
            design_mode_enabled,
            design_live_enabled,
            create_images_enabled,
            host_io,
            primary_owner: Mutex::new(None),
            next_owner_id: AtomicU64::new(1),
            notify_fn,
            subscribers,
            _unsub_app_status: Mutex::new(Some(unsub_app_status)),
            _unsub_board_status: Mutex::new(Some(unsub_board_status)),
        })
    }

    /// Attaches the desktop's real [`BrowserService`] for offscreen frame/component snapshots.
    pub fn bind_browser(&self, browser: Arc<BrowserService>) {
        lock_unpoisoned(&self.directory).browser = Some(browser);
    }

    /// The engine hidden pages are drawn with, once the window bound one.
    pub(super) fn browser_engine(&self) -> Option<Arc<dyn aiden_browser::engine::BrowserEngine>> {
        lock_unpoisoned(&self.directory).browser.as_ref().map(|browser| browser.engine())
    }

    /// Whether Aiden is drawn dark, which a component card reads as `prefers-color-scheme`.
    pub fn set_app_dark(&self, dark: bool) {
        self.app_dark.store(dark, Ordering::Release);
    }

    /// Updates the window's logical viewport size for `CaptureWindow::content_size`.
    pub fn set_window_viewport(&self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            lock_unpoisoned(&self.host_io).viewport = (width, height);
        }
    }

    /// Installs a custom file-picker callback (primarily for unit/integration tests).
    pub fn set_host_pick_file(&self, cb: Option<HostPickFileFn>) {
        lock_unpoisoned(&self.host_io).pick_file = cb;
    }

    /// Installs a custom save-file callback (primarily for unit/integration tests).
    pub fn set_host_save_file(&self, cb: Option<HostSaveFileFn>) {
        lock_unpoisoned(&self.host_io).save_file = cb;
    }

    /// Installs a custom clipboard-image callback (primarily for unit/integration tests).
    pub fn set_host_clipboard_image(&self, cb: Option<HostClipboardImageFn>) {
        lock_unpoisoned(&self.host_io).clipboard_image = cb;
    }

    /// Installs a custom capture-rect callback (primarily for unit/integration tests).
    pub fn set_host_capture_rect(&self, cb: Option<HostCaptureRectFn>) {
        lock_unpoisoned(&self.host_io).capture_rect = cb;
    }

    /// Creates a new live [`DesktopConsentOwner`] bound to this runtime's notification bus.
    pub fn create_window_owner(
        &self,
        document_id: impl Into<String>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Arc<DesktopConsentOwner> {
        let id = self.next_owner_id.fetch_add(1, Ordering::Relaxed);
        Arc::new(DesktopConsentOwner::new(id, document_id, Arc::clone(&self.notify_fn), wake))
    }

    /// Sets the active desktop window's consent owner (used by agent tools & app/board IPC).
    pub fn set_primary_owner(&self, owner: Arc<DesktopConsentOwner>) {
        *lock_unpoisoned(&self.primary_owner) = Some(owner);
    }

    /// Returns the active desktop window's consent owner, if mounted.
    pub fn primary_owner(&self) -> Option<Arc<DesktopConsentOwner>> {
        lock_unpoisoned(&self.primary_owner).clone()
    }

    /// Returns the active desktop owner as a [`DesignAppConsentOwner`] trait object.
    pub fn primary_app_owner(&self) -> Option<Arc<dyn DesignAppConsentOwner>> {
        self.primary_owner().map(|o| o as Arc<dyn DesignAppConsentOwner>)
    }

    /// Returns the active desktop owner as a [`BoardConsentOwner`] trait object.
    pub fn primary_board_owner(&self) -> Option<Arc<dyn BoardConsentOwner>> {
        self.primary_owner().map(|o| o as Arc<dyn BoardConsentOwner>)
    }

    /// Returns the active desktop owner as a [`ChatGenerationOwner`] trait object.
    pub fn primary_mode_owner(&self) -> Option<Arc<dyn ChatGenerationOwner>> {
        self.primary_owner().map(|o| o as Arc<dyn ChatGenerationOwner>)
    }

    /// Answers a pending app or board consent card from `owner`.
    pub fn answer_app_or_board_consent(&self, request_id: &str, allow: bool, owner: &DesktopConsentOwner) -> bool {
        let answer_str = if allow { "allow" } else { "decline" };
        if self.app_consent.answer(request_id, answer_str, &owner.answer_owner()) {
            return true;
        }
        self.board_consent.answer(request_id, allow, owner)
    }

    /// Resolves the workspace's real [`WorkspacePermission`] from the host directory / config store.
    pub fn workspace_permission(&self, workspace_id: &str) -> WorkspacePermission {
        lock_unpoisoned(&self.directory)
            .resolve_workspace(workspace_id)
            .map_or(WorkspacePermission::None, |w| launch_workspace_permission(w.permission))
    }

    /// The open canvas tells the runtime what it shows, for a turn's tools and prompt.
    pub fn set_open_view_state(&self, open: Option<(String, DesignViewState)>) {
        *lock_unpoisoned(&self.open_view_state) = open;
    }

    /// What `chat_id`'s canvas shows now, when it is the open one.
    pub fn open_view_state(&self, chat_id: &str) -> Option<DesignViewState> {
        let open = lock_unpoisoned(&self.open_view_state);
        open.as_ref().filter(|(chat, _)| chat == chat_id).map(|(_, view)| view.clone())
    }

    /// Whether Create Images studio is enabled (`AIDEN_EXPERIMENTAL_CREATE_IMAGES=1`).
    pub fn create_images_enabled(&self) -> bool {
        self.create_images_enabled.load(Ordering::Acquire)
    }

    /// Enables or disables the Create Images studio flag on this runtime.
    pub fn set_create_images_enabled(&self, enabled: bool) {
        self.create_images_enabled.store(enabled, Ordering::Release);
    }

    /// Whether the Studio asset store should open on startup (`design_mode_enabled || create_images_enabled`).
    pub fn studio_assets_enabled(&self) -> bool {
        self.design_mode_enabled() || self.create_images_enabled()
    }

    /// Attaches the desktop's real [`ChatStore`] and [`PortableConfigStores`] so chat/workspace
    /// lookups reflect live persisted desktop state.
    pub fn bind_desktop_stores(&self, chats: Arc<ChatStore>, config_stores: Arc<PortableConfigStores>) {
        let mut dir = lock_unpoisoned(&self.directory);
        dir.chat_store = Some(chats);
        dir.config_stores = Some(config_stores);
    }

    /// Attaches the desktop's real [`GenerativeUiArtifactStore`] so `designCanvas:placeArtifact`
    /// and `load_artifact` resolve stored inline HTML visuals cleanly.
    pub fn bind_generative_ui_artifacts(
        &self,
        store: Arc<aiden_chats::generative_ui_store::GenerativeUiArtifactStore>,
    ) {
        lock_unpoisoned(&self.directory).generative_ui_artifacts = Some(store);
    }

    /// Reads `(title, html)` for an inline HTML visual stored in the bound
    /// [`GenerativeUiArtifactStore`].
    pub fn read_html_artifact(&self, chat_id: &str, media_id: &str) -> Option<(String, String)> {
        let store = lock_unpoisoned(&self.directory).generative_ui_artifacts.clone()?;
        let artifact = store.artifact_for(chat_id, media_id).ok().flatten()?;
        let html = store.html_for(chat_id, media_id).ok().flatten()?;
        Some((artifact.title, html))
    }

    /// Places a stored HTML visual on `chat_id`'s canvas via the live `designCanvas:placeArtifact`
    /// IPC handler.
    pub fn place_artifact(
        &self,
        sender_id: &str,
        chat_id: &str,
        media_id: &str,
        view_size: Option<(u32, u32)>,
    ) -> Result<serde_json::Value, String> {
        let ipc = self.ipc_registry.clone();
        let ev = aiden_design_canvas::canvas_tools::handlers::DesignCanvasEvent::from_sender(sender_id.to_owned());
        let mut args = vec![serde_json::json!(chat_id), serde_json::json!(media_id)];
        if let Some((w, h)) = view_size {
            args.push(serde_json::json!({ "viewSize": { "w": w, "h": h } }));
        }
        self.block_on_runtime(async move { ipc.invoke("designCanvas:placeArtifact", ev, args).await })?
    }

    /// Reads a Studio asset by `asset_id` through the live `StudioAssetStore`.
    pub fn studio_asset_read(
        &self,
        asset_id: &str,
    ) -> Result<aiden_studio::StudioAssetReadOutput, aiden_studio::StudioAssetStoreError> {
        self.studio_assets.read(asset_id)
    }

    /// Whether Design Mode is currently on for `chat_id`.
    pub fn is_chat_design_mode_on(&self, chat_id: &str) -> bool {
        self.chat_record(chat_id).is_some_and(|c| c.design_mode)
    }

    /// Whether Design Mode is enabled for this process (`AIDEN_DESIGN_MODE != "0"`).
    pub fn design_mode_enabled(&self) -> bool {
        self.design_mode_enabled.load(Ordering::Acquire)
    }

    /// Enables or disables Design Mode for this runtime.
    pub fn set_design_mode_enabled(&self, enabled: bool) {
        self.design_mode_enabled.store(enabled, Ordering::Release);
    }

    /// Ends a chat's `aiden-design` file-serving grant (`designGrants.revokeChat`).
    pub fn revoke_design_grant(&self, chat_id: &str) {
        self.grants.revoke_chat(chat_id);
    }

    /// Clears a chat's `DESIGN.md` style watches (`designStylesWatch.clearChat`).
    pub fn clear_design_styles_watch(&self, chat_id: &str) {
        self.design_md_watcher.clear_chat(chat_id);
    }

    /// Forgets the user's prior "Not now" consent decline once they open design mode themselves.
    pub fn forget_design_mode_decline(&self, chat_id: &str) {
        self.mode_consent.forget_decline(chat_id);
    }

    /// Registers or updates a workspace record in the runtime directory (used both for live
    /// desktop sync and standalone tests).
    pub fn register_workspace(&self, record: DesignWorkspaceRecord) {
        lock_unpoisoned(&self.directory).workspaces.insert(record.id.clone(), record);
    }

    /// Registers or updates a chat record in the runtime directory.
    pub fn register_chat(&self, record: DesignChatRecord) {
        lock_unpoisoned(&self.directory).chats.insert(record.id.clone(), record);
    }

    /// Updates the in-memory design-mode flag for `chat_id`.
    pub fn set_chat_design_mode(&self, chat_id: &str, enabled: bool) {
        let mut dir = lock_unpoisoned(&self.directory);
        if let Some(chat) = dir.chats.get_mut(chat_id) {
            chat.design_mode = enabled;
        } else if let Some(mut resolved) = dir.resolve_chat(chat_id) {
            resolved.design_mode = enabled;
            dir.chats.insert(chat_id.to_owned(), resolved);
        }
    }

    /// A person turned design mode on for `chat_id` (`designAppServers.designModeEntered`): asks to
    /// run the workspace's web app. A Bot's or a feature-owned chat never starts an app.
    pub fn design_mode_entered(&self, chat_id: &str) {
        if !self.design_live_enabled() {
            return;
        }
        let Some(chat) = self.chat_record(chat_id) else { return };
        if !aiden_design_core::design_app::chat_runs_design_apps(true, chat.bot_id.as_deref(), chat.owner.is_some()) {
            return;
        }
        let Some(owner) = self.primary_app_owner() else { return };
        let Some(_guard) = self.rt_handle.as_ref().map(tokio::runtime::Handle::enter) else { return };
        self.app_servers.design_mode_entered(chat_id.to_owned(), chat.workspace_id, owner);
    }

    /// Classifies a workspace's app and discovers its component cards (`discoverWorkspaceComponents`).
    /// Reads the disk: call it off the UI thread.
    pub fn discover_workspace_components(&self, root: &Path, app_root: Option<&str>) -> DesignComponentDiscovery {
        let apps = self.detect_board_apps(root);
        self.discover_in(root, app_root, apps)
    }

    /// The same for the app that owns a workspace file (`discoverWorkspaceComponentsForFile`), read
    /// again after a write; `None` when no web app owns it.
    pub fn discover_components_for_file(&self, root: &Path, relative: &str) -> Option<DesignComponentDiscovery> {
        self.component_discovery.invalidate(root, None);
        let apps = self.detect_board_apps(root);
        let roots: Vec<&str> = apps.iter().map(|app| app.root.as_str()).collect();
        let owner = owning_app_root_for_path(&roots, relative)?.to_owned();
        Some(self.discover_in(root, Some(&owner), apps))
    }

    fn detect_board_apps(&self, root: &Path) -> Vec<DetectedBoardApp> {
        let detected = detect_web_app_confined(root, None, &self.home_dir);
        detected.apps.iter().filter(|app| app.kind == AppKind::Web).map(to_detected_board_app).collect()
    }

    fn discover_in(
        &self,
        root: &Path,
        app_root: Option<&str>,
        apps: Vec<DetectedBoardApp>,
    ) -> DesignComponentDiscovery {
        discover_workspace_components_with(
            root,
            app_root,
            |_| apps,
            |root, target| self.component_discovery.discover(root, target, false),
            None,
        )
    }

    /// Resolves a chat record from the live directory or bound `ChatStore`.
    pub fn chat_record(&self, chat_id: &str) -> Option<DesignChatRecord> {
        lock_unpoisoned(&self.directory).resolve_chat(chat_id)
    }

    /// Resolves a workspace record from the live directory or bound `PortableConfigStores`.
    pub fn workspace_record(&self, workspace_id: &str) -> Option<DesignWorkspaceRecord> {
        lock_unpoisoned(&self.directory).resolve_workspace(workspace_id)
    }

    /// Whether live app frames and `DESIGN.md` tools are enabled.
    pub fn design_live_enabled(&self) -> bool {
        self.design_live_enabled.load(Ordering::Acquire)
    }

    /// Enables or disables live app frames for this runtime.
    pub fn set_design_live_enabled(&self, enabled: bool) {
        self.design_live_enabled.store(enabled, Ordering::Release);
    }

    /// Subscribes to live runtime notifications (`CanvasUpdated`, `FilesChanged`, `AppsSnapshot`, etc.).
    pub fn subscribe(&self) -> mpsc::Receiver<DesignRuntimeNotification> {
        let (tx, rx) = mpsc::channel();
        lock_unpoisoned(&self.subscribers).push(tx);
        rx
    }

    /// Broadcasts a notification to all active UI subscribers.
    pub fn emit_notification(&self, event: DesignRuntimeNotification) {
        let mut guard = lock_unpoisoned(&self.subscribers);
        guard.retain(|tx| tx.send(event.clone()).is_ok());
    }

    /// Runs startup recovery:
    /// 1. Reaps orphaned design background jobs recorded in `<data_dir>/background-jobs/running.json`.
    /// 2. Opens the `aiden-studio` SQLite + blob store and runs housekeeping.
    /// 3. Reconciles any crash-interrupted deleted-chat canvas cleanups via
    ///    [`recover_deleted_chat_canvas`] (Opus C2).
    /// 4. Cleans up retired design-system offer files.
    /// 5. Marks recovery complete so live app/board servers can start.
    pub fn startup_recovery(&self, pending_deleted_chats: &[String]) -> DesignStartupRecoveryReport {
        let mut report = DesignStartupRecoveryReport::default();

        let reaped = self.background_jobs.recover();
        report.recovered_jobs = reaped.len();

        if self.studio_assets_enabled() {
            let studio_errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let studio_errors_cb = Arc::clone(&studio_errors);
            report.studio_assets_opened = start_studio_assets(true, &self.studio_assets, move |err| {
                lock_unpoisoned(&studio_errors_cb).push(err.to_string());
            });
            report.errors.extend(lock_unpoisoned(&studio_errors).drain(..));
        }

        if !pending_deleted_chats.is_empty() {
            let recovery_errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let recovery_errors_cb = Arc::clone(&recovery_errors);
            let dir_meta = Arc::clone(&self.directory);
            let dir_remove = Arc::clone(&self.directory);
            let recovery = self.deleted_chat_recovery(
                move |chat_id| {
                    let guard = lock_unpoisoned(&dir_meta);
                    if let Some(ref store) = guard.chat_store {
                        return store.get_meta(chat_id).map_err(|e| e.to_string());
                    }
                    Ok(guard.chats.get(chat_id).map(|c| {
                        let mut obj = Object::new();
                        obj.insert("id".to_owned(), Value::from(c.id.as_str()));
                        obj.insert("workspaceId".to_owned(), Value::from(c.workspace_id.as_str()));
                        obj
                    }))
                },
                move |chat_id| {
                    let mut guard = lock_unpoisoned(&dir_remove);
                    guard.chats.remove(chat_id);
                    if let Some(ref store) = guard.chat_store {
                        store.remove(chat_id).map_err(|e| e.to_string())?;
                    }
                    Ok(())
                },
                move |err| {
                    lock_unpoisoned(&recovery_errors_cb).push(err.to_owned());
                },
            );
            for chat_id in pending_deleted_chats {
                match recover_deleted_chat_canvas(&recovery, chat_id) {
                    Ok(()) => report.recovered_deleted_chats += 1,
                    Err(err) => report.errors.push(format!("recover deleted chat {chat_id}: {err}")),
                }
            }
            report.errors.extend(lock_unpoisoned(&recovery_errors).drain(..));
        }

        // Clean up retired design-system offer files best-effort.
        let data_dir_for_retired = self.data_dir.clone();
        if let Err(err) = self.block_on_runtime(async move {
            clean_up_retired_design_system_offers(Some(&data_dir_for_retired), RetiredOffersCleanupOptions::default())
                .await;
        }) {
            report.errors.push(format!("retired design-system offers cleanup: {err}"));
        }

        self.recovery_done.store(true, Ordering::Release);
        report
    }

    /// Clean shutdown on app quit: drains `DesignCanvasLoader` & views, stops board servers and
    /// background design jobs, clears native file/DESIGN.md watchers, revokes grants, and closes
    /// the Studio asset store.
    pub fn shutdown(&self) {
        self.close_pages();

        let loader = Arc::clone(&self.loader);
        let views = self.views.clone();
        let boards = self.board_servers.clone();
        let jobs = Arc::clone(&self.background_jobs);
        drop(self.block_on_runtime(async move {
            let drain_opts = FlushViewsOptions { drain_budget_ms: Some(DESIGN_VIEWS_SHUTDOWN_DRAIN_BUDGET_MS) };
            drop(loader.flush_for_shutdown(drain_opts).await);
            drop(views.flush(drain_opts).await);
            boards.stop_all().await;
            boards.dispose();
            jobs.shutdown().await;
        }));

        self.studio_assets.close();
    }

    /// Builds the `aiden_chats::application::design` trait hooks (`cleanup`, `carry`, `entry`,
    /// `refused_workspaces`) ready for `chat_application.rs`.
    pub fn chat_application_hooks(&self) -> DesignChatApplicationHooks {
        DesignChatApplicationHooks {
            cleanup: Arc::clone(&self.chat_cleanup) as Arc<dyn DesignChatCleanup>,
            carry: Arc::clone(&self.carry) as Arc<dyn DesignCanvasCarry>,
            entry: Arc::clone(&self.entry) as Arc<dyn DesignPagesOnEntry>,
            refused_workspaces: self.refused_workspaces.clone(),
        }
    }

    /// Builds a [`DesignDeletedChatCanvasRecovery`] adapter over this runtime's real canvas store
    /// and chat cleanup service for `chat_application.rs` startup roll-forward.
    pub fn deleted_chat_recovery(
        &self,
        get_meta_fn: impl Fn(&str) -> AppResult<Option<Object>> + Send + Sync + 'static,
        remove_fn: impl Fn(&str) -> AppResult<()> + Send + Sync + 'static,
        on_error_fn: impl Fn(&str) + Send + Sync + 'static,
    ) -> DesignDeletedChatCanvasRecovery {
        let base_cleanup = DesignChatCleanupService::new(DesignChatCleanupDeps {
            store: Arc::clone(&self.canvas_store)
                as Arc<dyn aiden_design_canvas::canvas_store::cleanup::CleanupStoreBackend>,
            views: Arc::new(self.views.clone()),
            broadcast: Some({
                let subs = Arc::clone(&self.subscribers);
                Arc::new(move |updated| {
                    let mut guard = lock_unpoisoned(&subs);
                    guard.retain(|tx| tx.send(DesignRuntimeNotification::CanvasUpdated(updated.clone())).is_ok());
                })
            }),
            styles_watch: Some(Arc::new(StylesWatcherAdapter { watcher: self.design_md_watcher.clone() })),
        });
        let cleanup = match self.rt_handle.clone() {
            Some(h) => base_cleanup.with_runtime(h),
            None => base_cleanup,
        };
        let base_recovery = DesignDeletedChatCanvasRecovery::new(
            Arc::clone(&self.canvas_store),
            cleanup,
            get_meta_fn,
            remove_fn,
            on_error_fn,
        );
        match self.rt_handle.clone() {
            Some(h) => base_recovery.with_runtime(h),
            None => base_recovery,
        }
    }

    /// Creates a [`DesignTurnPages`] resolver bound to this runtime's `DesignCanvasViews`.
    pub fn turn_pages(&self, chat_id: &str, message: Option<DesignViewState>) -> DesignTurnPages {
        aiden_design_canvas::canvas_store::views::design_turn_pages(
            aiden_design_canvas::canvas_store::views::DesignTurnPagesOptions {
                views: Some(self.views.clone()),
                chat_id: chat_id.to_owned(),
                message,
                prefer_kept_view: false,
            },
        )
    }

    /// Helper for running async futures on this runtime's Tokio handle from synchronous callers
    /// without deadlocking whether called inside a multi-thread runtime, current-thread runtime,
    /// or plain UI thread.
    pub fn block_on_runtime<F, T>(&self, fut: F) -> Result<T, String>
    where
        F: Future<Output = T> + Send,
        T: Send,
    {
        let Some(handle) = self.rt_handle.clone() else {
            return Err("Design runtime executor is unavailable.".to_owned());
        };
        match tokio::runtime::Handle::try_current() {
            Ok(curr) if curr.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                Ok(tokio::task::block_in_place(|| handle.block_on(fut)))
            }
            Ok(_) => std::thread::scope(|scope| {
                scope
                    .spawn(move || handle.block_on(fut))
                    .join()
                    .map_err(|_| "Design runtime async bridge thread panicked.".to_owned())
            }),
            Err(_) => Ok(handle.block_on(fut)),
        }
    }

    /// Spawns a future onto the runtime's Tokio executor and returns a `JoinHandle` if available.
    pub fn spawn<F>(&self, fut: F) -> Option<tokio::task::JoinHandle<F::Output>>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.rt_handle.as_ref().map(|h| h.spawn(fut))
    }

    /// Returns a [`DeletedChatCanvasRecovery`] view backed by the bound `ChatStore` if present.
    pub fn deleted_chat_recovery_for_store(
        &self,
        chats: Arc<ChatStore>,
        on_error: impl Fn(&str) + Send + Sync + 'static,
    ) -> impl DeletedChatCanvasRecovery + 'static {
        let meta_store = Arc::clone(&chats);
        let remove_store = chats;
        self.deleted_chat_recovery(
            move |chat_id| meta_store.get_meta(chat_id).map_err(|e| e.to_string()),
            move |chat_id| remove_store.remove(chat_id).map_err(|e| e.to_string()),
            on_error,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_the_trash_cannot_take_stays_where_it_is() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let page = tmp.path().join("page.tsx");
        std::fs::write(&page, "export default 1;").expect("page");
        // A file where the Trash folder would be.
        let home = tmp.path().join("home");
        std::fs::write(&home, "").expect("home");
        assert!(trash_file_to_os_trash(&page, &home).is_err());
        assert_eq!(std::fs::read_to_string(&page).expect("still there"), "export default 1;");
    }

    #[test]
    fn an_unset_workspace_permission_asks_everywhere() {
        for raw in [None, Some("ask"), Some("unheard-of")] {
            assert_eq!(design_workspace_permission(raw), DesignWorkspacePermission::ReadWrite);
            assert_eq!(launch_workspace_permission(design_workspace_permission(raw)), WorkspacePermission::Ask);
        }
        assert_eq!(launch_workspace_permission(design_workspace_permission(Some("full"))), WorkspacePermission::Full);
        assert_eq!(launch_workspace_permission(design_workspace_permission(Some("none"))), WorkspacePermission::None);
    }
}
