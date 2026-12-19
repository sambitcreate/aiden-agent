//! Design mode's live apps coordinator (port of `app-server-main.ts`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_core::app_routes::AppRouteList;
use aiden_design_core::design_app::{
    DesignAppCandidate, DesignAppPhase, DesignAppProblem, DesignAppSource, DesignAppStatus, DesignAppsTarget,
    FrameworkId, MockRefusal, PackageManagerName, ScaffoldFailureStep, ToolchainProblem,
};
use indexmap::IndexMap;
use tokio::sync::oneshot;
use url::Url;

use super::app_routes::{RealRouteFs, discover_routes};
use super::canvas_config::{
    AttachRoot, CanvasConfig, CanvasConfigInspection, ParsedAttachUrl, SaveCanvasConfigOutcome, attach_roots,
    configured_roots, parse_attach_url,
};
use super::launch_support::{
    ActionActor, AttachCheck, AttachConsentCard, AttachRecheck, BoxFuture, CancelToken, ConsentCard,
    ConsentPackageEntry, ConsentRequestInput, ConsentScriptEntry, ConsentService, DesignAppAttachDeps,
    DesignAppConsentOwner, DesignAppConsentResult, DesignAppLogs, DesignAppRecords, DesignAppRunningScan,
    DesignAppScaffoldResult, DesignAppsSnapshot, DesignMockState, DesignWorkspace, GateAdmission, InstallDecision,
    InstallRecordLike, InstallRecordState, JobSockets, LaunchConsentCard, LaunchDirs, LaunchPlanOptions,
    LaunchSurfaceOutcome, LaunchSurfaceProblem, LaunchSurfaceRead, NeedsInstallInput, OwnedRebindInput,
    OwnedRecheckInput, RebindResult, ScaffoldConsentCard, ScaffoldPlacement, ScanRunningServersResult, SocketAddress,
    TimerDriver, WorkspaceMutationGate, WorkspacePermission, attach_consent_key, attach_origins,
    attach_problem_to_design_app_problem, blank_design_app_status, deepest_root, exposed_sockets,
    install_only_added_lockfile, is_address_in_use, is_desktop_owner, is_ipv4_loopback, last_lines, launch_environment,
    launch_plan, missing_module_hint, mock_package_manager_info, needs_install, race_cancel, ready_port,
    scaffold_consent_key,
};
use super::mock_app::{MockDesignMd, MockDesignMdStarterReason, MockWriteFailureStep, MockWriteResult, mock_files};
use super::mock_app_core::{DesignMockKind, DesignMockOffer, MockConfigFile, MockFolderState, mock_offer};
use super::real_runtime::{DesignAppJobs, DesignJobState, DesignJobView, StartDesignJobError, StartDesignJobInput};
use super::routes_core::{DiscoveredRoutes, MergeRouteListInput, RouteApp, RouteListConfig, merge_route_list};
use super::server_core::{
    AppKind, AppReason, DesktopShell, DetectedApp, WebAppDetection, WorkspacePatterns, design_target,
    framework_default_port, framework_label, install_command, is_safe_script_name,
};
use super::toolchain::AppToolchain;

/// Grace period after last visible canvas leaves before stopping servers.
pub const DESIGN_APP_PRESENCE_GRACE_MS: u64 = 60_000;
/// Inactivity timeout while waiting for a dev server to listen.
pub const DESIGN_APP_READY_IDLE_MS: u64 = 120_000;
/// Hard cap while waiting for a dev server to listen.
pub const DESIGN_APP_READY_CAP_MS: u64 = 10 * 60_000;
/// Maximum duration of a dependency install.
pub const DESIGN_APP_INSTALL_TIMEOUT_MS: u64 = 15 * 60_000;
/// Socket poll interval while any server is starting.
pub const DESIGN_APP_POLL_STARTING_MS: u64 = 500;
/// Socket poll interval while servers are running.
pub const DESIGN_APP_POLL_RUNNING_MS: u64 = 2_000;
/// Consecutive failed socket reads before stopping a running server.
pub const DESIGN_APP_EXPOSURE_FAILURES: usize = 3;
/// Maximum log bytes returned in a single read.
pub const DESIGN_APP_LOG_MAX_BYTES: usize = 64 * 1024;
/// Ticks an attached server may be lost waiting for a rebind before detaching.
pub const DESIGN_APP_REBIND_TICKS: usize = 3;
/// Duration one app root's route walk is cached.
pub const DESIGN_APP_ROUTES_CACHE_MS: u64 = 5_000;
/// Label shown for scaffolded design apps.
pub const DESIGN_APP_LABEL: &str = "Design app";

const ATTACH_CARDS: usize = 2;
const TAIL_LINES: usize = 20;
const TAIL_CHARS: usize = 2_000;
const MAX_CARD_PACKAGES: usize = 20;
const STOP_REASON: &str = "stop";
const GATE_REASON: &str = "gate";

/// Configurable limits (shortened in real-process tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignAppLimits {
    /// Readiness inactivity timeout ms.
    pub ready_idle_ms: u64,
    /// Readiness hard cap ms.
    pub ready_cap_ms: u64,
    /// Presence grace period ms.
    pub grace_ms: u64,
    /// Install timeout ms.
    pub install_timeout_ms: u64,
}

impl Default for DesignAppLimits {
    fn default() -> Self {
        Self {
            ready_idle_ms: DESIGN_APP_READY_IDLE_MS,
            ready_cap_ms: DESIGN_APP_READY_CAP_MS,
            grace_ms: DESIGN_APP_PRESENCE_GRACE_MS,
            install_timeout_ms: DESIGN_APP_INSTALL_TIMEOUT_MS,
        }
    }
}

/// Analytics event emitted when an app attempt finishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAppReportEvent {
    /// Detected framework.
    pub framework: FrameworkId,
    /// Package manager if known.
    pub manager: Option<PackageManagerName>,
    /// Outcome (`"running"`, `"crashed"`, or `"failed"`).
    pub outcome: String,
}

/// Analytics event emitted for scaffold outcomes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAppScaffoldReportEvent {
    /// Mock kind.
    pub kind: DesignMockKind,
    /// Outcome (`"added"`, `"declined"`, or `"failed"`).
    pub outcome: String,
}

/// Disk facts used by `mock_offer`.
#[derive(Debug, Clone)]
pub struct MockOfferInputs {
    /// Folder occupancy states for `design-app`, `design-app-2..9`.
    pub folders: HashMap<String, MockFolderState>,
    /// Root workspace patterns.
    pub patterns: WorkspacePatterns,
    /// Inspected `.aiden/canvas.json`.
    pub config: Option<CanvasConfigInspection>,
}

/// Target page descriptor for placing a scaffolded design app's `/` frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignAppScaffoldPage {
    /// Explicit page id on the user's screen.
    PageId(String),
    /// Turn pages token/handle.
    TurnPages(String),
}

/// Scaffold progress phase reported to callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaffoldPhase {
    /// Waiting for consent card.
    Card,
    /// Writing files & verifying fingerprint.
    Writing,
    /// Starting the scaffolded app.
    App,
}

/// Placement result from `DesignAppScaffoldDeps::place_home`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceHomeOutcome {
    /// Placed `/` on the canvas.
    Placed,
    /// Already on the canvas.
    Already,
    /// Refused/failed.
    Refused,
}

/// Input to `DesignAppScaffoldDeps::place_home`.
#[derive(Clone)]
pub struct PlaceHomeInput {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Workspace root folder path.
    pub workspace_root: String,
    /// App root folder name.
    pub app_root: String,
    /// Initiator.
    pub by: ActionActor,
    /// Page target.
    pub page: DesignAppScaffoldPage,
    /// Optional desktop owner.
    pub owner: Option<Arc<dyn DesignAppConsentOwner>>,
}

/// Config generation input for `DesignAppScaffoldDeps::config`.
#[derive(Debug, Clone)]
pub struct ScaffoldConfigInput {
    /// Mock kind.
    pub kind: DesignMockKind,
    /// Source root for `react-nonweb`.
    pub source: Option<String>,
    /// Desktop shell (`electron`/`tauri`) if any.
    pub shell: Option<DesktopShell>,
    /// Whether source uses React Native.
    pub react_native: bool,
}

/// External disk/canvas effects required by `DesignAppServers::scaffold`.
pub trait DesignAppScaffoldDeps: Send + Sync {
    /// Reads the bundled design-app template files.
    fn template(&self) -> BoxFuture<'static, Result<BTreeMap<String, Vec<u8>>, ()>>;
    /// Generates `aiden.mock.json` configuration.
    fn config(&self, workspace_root: String, input: ScaffoldConfigInput) -> BoxFuture<'static, MockConfigFile>;
    /// Drafts `DESIGN.md` + `theme.css` from the source app.
    fn draft(&self, workspace_root: String, source: String) -> BoxFuture<'static, MockDesignMd>;
    /// Writes scaffolded files into `folder`.
    fn write(
        &self,
        workspace_root: String,
        folder: String,
        files: BTreeMap<String, Vec<u8>>,
        signal: CancelToken,
    ) -> BoxFuture<'static, MockWriteResult>;
    /// Optional post-write hook (e.g. e2e `node_modules` symlink).
    fn after_write(&self, _workspace_root: String, _folder: String) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
    /// Computes expected launch fingerprint from written bytes.
    fn launch_fingerprint(
        &self,
        workspace_root: String,
        folder: String,
        files: BTreeMap<String, Vec<u8>>,
    ) -> BoxFuture<'static, Option<String>>;
    /// Invalidates cached `DESIGN.md` roots for `workspace_root`.
    fn invalidate_roots(&self, workspace_root: &str);
    /// Places `/` frame on the canvas once the scaffolded app reaches `running`.
    fn place_home(&self, input: PlaceHomeInput) -> BoxFuture<'static, PlaceHomeOutcome>;
    /// Reports scaffold analytics event.
    fn report(&self, event: DesignAppScaffoldReportEvent);
    /// Reports `design_md_drafted { source: "mock" }`.
    fn report_drafted(&self);
}

/// Views visibility/presence interface.
pub trait DesignAppViews: Send + Sync {
    /// Number of currently visible canvases for `workspace_id`.
    fn visible(&self, workspace_id: &str) -> usize;
    /// Subscribes to visibility changes `(workspace_id, visible_count)`.
    fn on_presence(&self, listener: Box<dyn Fn(String, usize) + Send + Sync>) -> Box<dyn FnOnce() + Send>;
}

/// Result of `DesignAppServers::routes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignAppRoutesResult {
    /// Merged route list.
    Routes(AppRouteList),
    /// Unknown root requested (or workspace has 0 roots).
    UnknownRoot {
        /// Valid roots for this workspace.
        roots: Vec<String>,
    },
    /// Multiple apps exist and no root was specified.
    ChooseRoot {
        /// Valid roots for this workspace.
        roots: Vec<String>,
    },
    /// Live apps unavailable or workspace has no access.
    Unavailable,
}

/// Input to `DesignAppServers::start`.
#[derive(Clone)]
pub struct DesignAppStartInput {
    /// Workspace id.
    pub workspace_id: String,
    /// Optional app root (defaults to single/configured/attach root).
    pub app_root: Option<String>,
    /// Initiator.
    pub by: ActionActor,
    /// Chat id.
    pub chat_id: String,
    /// Desktop owner window.
    pub owner: Option<Arc<dyn DesignAppConsentOwner>>,
    /// Workspace permission.
    pub permission: WorkspacePermission,
    /// Force dependency install.
    pub install: Option<bool>,
    /// Optional abort signal.
    pub signal: Option<CancelToken>,
}

/// Input to `DesignAppServers::choose`.
#[derive(Clone)]
pub struct DesignAppChooseInput {
    /// Workspace id.
    pub workspace_id: String,
    /// App root to choose.
    pub app_root: String,
    /// Optional explicit script name.
    pub script: Option<String>,
    /// Initiator.
    pub by: ActionActor,
    /// Chat id.
    pub chat_id: String,
    /// Desktop owner window.
    pub owner: Option<Arc<dyn DesignAppConsentOwner>>,
    /// Workspace permission.
    pub permission: WorkspacePermission,
    /// Optional abort signal.
    pub signal: Option<CancelToken>,
}

/// Input to `DesignAppServers::connect`.
#[derive(Clone)]
pub struct DesignAppConnectInput {
    /// Workspace id.
    pub workspace_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Desktop owner window.
    pub owner: Option<Arc<dyn DesignAppConsentOwner>>,
    /// Workspace permission.
    pub permission: WorkspacePermission,
    /// Target port.
    pub port: u16,
    /// Target process id.
    pub pid: u32,
}

/// Input to `DesignAppServers::scaffold`.
#[derive(Clone)]
pub struct DesignAppScaffoldInput {
    /// Workspace id.
    pub workspace_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Initiator.
    pub by: ActionActor,
    /// Desktop owner window.
    pub owner: Option<Arc<dyn DesignAppConsentOwner>>,
    /// Workspace permission.
    pub permission: WorkspacePermission,
    /// Target canvas page.
    pub page: DesignAppScaffoldPage,
    /// Optional phase listener.
    pub on_phase: Option<Arc<dyn Fn(ScaffoldPhase) + Send + Sync>>,
    /// Optional caller abort signal (ends only caller's wait).
    pub signal: Option<CancelToken>,
}

/// Input to `DesignAppServers::running`.
#[derive(Clone)]
pub struct DesignAppRunningInput {
    /// Workspace id.
    pub workspace_id: String,
    /// Desktop owner window.
    pub owner: Option<Arc<dyn DesignAppConsentOwner>>,
    /// Workspace permission.
    pub permission: WorkspacePermission,
}

/// Input to `DesignAppServers::logs`.
#[derive(Debug, Clone)]
pub struct DesignAppLogsOptions {
    /// Byte cursor to read after.
    pub after: Option<usize>,
    /// Run id (`jobId`) expected by caller.
    pub run: Option<String>,
    /// Maximum bytes to return.
    pub max_bytes: usize,
}

/// Type aliases for injected callbacks in `DesignAppServersDeps`.
pub type OnJobChangeFn =
    Arc<dyn Fn(Box<dyn Fn(DesignJobView) + Send + Sync>) -> Box<dyn FnOnce() + Send> + Send + Sync>;
/// Detect callback.
pub type DetectFn = Arc<dyn Fn(String) -> BoxFuture<'static, WebAppDetection> + Send + Sync>;
/// Read canvas config callback.
pub type ReadConfigFn = Arc<dyn Fn(String) -> BoxFuture<'static, Result<Option<CanvasConfig>, String>> + Send + Sync>;
/// Save canvas config app callback.
pub type SaveConfigAppFn = Arc<
    dyn Fn(String, String, String, Option<CancelToken>) -> BoxFuture<'static, Result<SaveCanvasConfigOutcome, String>>
        + Send
        + Sync,
>;
/// Toolchain resolution callback.
pub type ToolchainFn = Arc<dyn Fn(DetectedApp) -> BoxFuture<'static, AppToolchain> + Send + Sync>;
/// Fingerprint read callback.
pub type FingerprintFn = Arc<dyn Fn(String, DetectedApp) -> BoxFuture<'static, LaunchSurfaceOutcome> + Send + Sync>;
/// Diagnostic log callback (`log?(event, detail)`).
pub type LogFn = Arc<dyn Fn(&str, serde_json::Value) + Send + Sync>;
/// Dirs unchanged check callback.
pub type DirsUnchangedFn = Arc<dyn Fn(LaunchDirs) -> BoxFuture<'static, bool> + Send + Sync>;
/// Choose port callback.
pub type ChoosePortFn = Arc<dyn Fn(Option<u16>, u16) -> BoxFuture<'static, Result<u16, String>> + Send + Sync>;
/// OS ephemeral port callback.
pub type OsPortFn = Arc<dyn Fn() -> BoxFuture<'static, Result<u16, String>> + Send + Sync>;
/// Workspace lookup callback.
pub type WorkspaceLookupFn = Arc<dyn Fn(String) -> BoxFuture<'static, Option<DesignWorkspace>> + Send + Sync>;
/// Launch environment callback returning `(env, provider_keys)`.
pub type LaunchEnvFn = Arc<dyn Fn() -> (BTreeMap<String, String>, Vec<String>) + Send + Sync>;
/// Analytics report callback.
pub type ReportFn = Arc<dyn Fn(DesignAppReportEvent) + Send + Sync>;
/// Feature flag callback.
pub type EnabledFn = Arc<dyn Fn() -> bool + Send + Sync>;
/// Toolchain cache invalidation callback.
pub type ClearToolchainCacheFn = Arc<dyn Fn() + Send + Sync>;
/// Route discovery callback.
pub type DiscoverRoutesFn =
    Arc<dyn Fn(String, String, RouteApp) -> BoxFuture<'static, Result<Option<DiscoveredRoutes>, String>> + Send + Sync>;
/// Mock offer disk inputs callback.
pub type MockInputsFn = Arc<dyn Fn(String) -> BoxFuture<'static, Result<MockOfferInputs, String>> + Send + Sync>;
/// Recovery ready future producer / shared readiness.
pub type RecoveryReadyFn = Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync>;

/// Dependencies injected into `DesignAppServers`.
pub struct DesignAppServersDeps {
    /// Background jobs manager.
    pub jobs: Arc<dyn DesignAppJobs>,
    /// Subscribes to job state changes.
    pub on_job_change: OnJobChangeFn,
    /// Web app detector.
    pub detect: DetectFn,
    /// Canvas config reader.
    pub read_config: ReadConfigFn,
    /// Canvas config app writer.
    pub save_config_app: SaveConfigAppFn,
    /// Toolchain resolver.
    pub toolchain: ToolchainFn,
    /// Launch surface reader.
    pub fingerprint: FingerprintFn,
    /// Directory identity verifier.
    pub dirs_unchanged: DirsUnchangedFn,
    /// Device-local records store.
    pub records: Arc<dyn DesignAppRecords>,
    /// Port chooser.
    pub choose_port: ChoosePortFn,
    /// OS ephemeral port chooser.
    pub os_port: OsPortFn,
    /// Consent manager.
    pub consent: Arc<dyn ConsentService>,
    /// Canvas visibility/presence provider.
    pub views: Arc<dyn DesignAppViews>,
    /// Workspace lookup.
    pub workspace: WorkspaceLookupFn,
    /// Workspace mutation gate.
    pub gate: WorkspaceMutationGate,
    /// Recovery completion check.
    pub recovery_ready: RecoveryReadyFn,
    /// Base environment + provider key names.
    pub launch_env: LaunchEnvFn,
    /// Analytics reporter.
    pub report: ReportFn,
    /// Optional feature flag (defaults to true).
    pub enabled: Option<EnabledFn>,
    /// Platform string (`"darwin"`, `"linux"`, `"win32"`). Defaults to current OS.
    pub platform: Option<String>,
    /// Clock and timer driver.
    pub timers: Arc<dyn TimerDriver>,
    /// Optional limit overrides.
    pub limits: DesignAppLimits,
    /// Optional attach dependencies.
    pub attach: Option<Arc<dyn DesignAppAttachDeps>>,
    /// Optional toolchain cache clearer.
    pub clear_toolchain_cache: Option<ClearToolchainCacheFn>,
    /// Optional route discovery override.
    pub discover_routes: Option<DiscoverRoutesFn>,
    /// Optional mock offer inputs reader.
    pub mock_inputs: Option<MockInputsFn>,
    /// Optional scaffold dependencies.
    pub scaffold: Option<Arc<dyn DesignAppScaffoldDeps>>,
    /// Optional diagnostic logger.
    pub log: Option<LogFn>,
}

// ── Internal State Structures ───────────────────────────────────────────────

#[derive(Clone)]
struct AttemptInput {
    by: ActionActor,
    chat_id: String,
    owner: Option<Arc<dyn DesignAppConsentOwner>>,
    install: Option<bool>,
    keep_port: Option<u16>,
    choose: Option<ChooseSpec>,
    signal: Option<CancelToken>,
}

#[derive(Debug, Clone)]
struct ChooseSpec {
    script: Option<String>,
}

#[derive(Debug, Clone)]
enum StartOutcome {
    Ready(u16),
    Exited(DesignJobView),
    Problem(DesignAppProblem),
}

struct ServerWatch {
    watch_gen: u64,
    job_id: String,
    planned: u16,
    workspace_path: String,
    running: bool,
    stopping: bool,
    failed_reads: usize,
    output_bytes: usize,
    held: Vec<SocketAddress>,
    idle_timer: Option<u64>,
    cap_timer: Option<u64>,
    settle_tx: Option<oneshot::Sender<StartOutcome>>,
}

struct AttachWatch {
    watch_gen: u64,
    pid: u32,
    ppid: u32,
    ident: String,
    port: u16,
    origin: String,
    held: Vec<String>,
    workspace_path: String,
    failed_looks: usize,
    lost_ticks: usize,
    lost: bool,
}

#[derive(Clone)]
struct AttachFound {
    pid: u32,
    ppid: u32,
    ident: String,
    origin: String,
    held: Vec<String>,
    process_name: String,
    folder: String,
}

impl AttachFound {
    fn from_check(check: AttachCheck) -> Result<Self, DesignAppProblem> {
        match check {
            AttachCheck::Ok { pid, ppid, ident, origin, held, process_name, folder } => {
                Ok(Self { pid, ppid, ident, origin, held, process_name, folder })
            }
            AttachCheck::Err(problem) => Err(attach_problem_to_design_app_problem(problem)),
        }
    }
}

struct Attempt {
    id: u64,
    controller: CancelToken,
    job_id: Option<String>,
    result: Option<DesignAppStatus>,
    waiters: Vec<oneshot::Sender<DesignAppStatus>>,
}

#[derive(Clone)]
struct EntryMeta {
    framework: Option<FrameworkId>,
    framework_label: String,
    manager: Option<PackageManagerName>,
    script: Option<String>,
    started_by: Option<String>,
    mock: Option<bool>,
}

struct Entry {
    key: String,
    workspace_id: String,
    app_root: String,
    status: DesignAppStatus,
    meta: EntryMeta,
    queue_tail: Option<oneshot::Receiver<()>>,
    attempt: Option<Attempt>,
    server: Option<ServerWatch>,
    attached: Option<AttachWatch>,
    source: DesignAppSource,
    url: Option<String>,
    last_choose: Option<ChooseSpec>,
    last_job_id: Option<String>,
    port: Option<u16>,
    stops: u64,
}

struct CachedDetection {
    detection: WebAppDetection,
    config: Option<CanvasConfig>,
}

struct CachedRouteWalk {
    at: u64,
    app: RouteApp,
    result: Option<Option<DiscoveredRoutes>>,
    waiters: Vec<oneshot::Sender<Option<DiscoveredRoutes>>>,
}

struct PendingHome {
    id: u64,
    chat_id: String,
    workspace_id: String,
    workspace_root: String,
    app_root: String,
    by: ActionActor,
    page: DesignAppScaffoldPage,
    owner: Option<Arc<dyn DesignAppConsentOwner>>,
    attempts_left: usize,
    on_placing: Option<oneshot::Sender<oneshot::Receiver<PlaceHomeOutcome>>>,
}

struct ScaffoldInFlight {
    phase: Option<ScaffoldPhase>,
    listeners: Vec<Arc<dyn Fn(ScaffoldPhase) + Send + Sync>>,
    waiters: Vec<oneshot::Sender<DesignAppScaffoldResult>>,
}

struct EndError {
    problem: Option<DesignAppProblem>,
    outcome: Option<&'static str>,
    phase: DesignAppPhase,
    exit_code: Option<Option<i32>>,
    signal: Option<String>,
    tail: Option<String>,
}

enum AttemptErr {
    Aborted,
    End(Box<EndError>),
    Unexpected(&'static str),
}

impl AttemptErr {
    fn end(e: EndError) -> Self {
        Self::End(Box::new(e))
    }
}

enum PresenceTimer {
    Arming,
    Armed(u64),
}

/// Ensures a queued slot's completion sender always fires even if the awaiting future is dropped.
struct QueueReleaseGuard(Option<oneshot::Sender<()>>);

impl QueueReleaseGuard {
    fn new(tx: oneshot::Sender<()>) -> Self {
        Self(Some(tx))
    }

    fn release(mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(()).ok();
        }
    }
}

impl Drop for QueueReleaseGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(()).ok();
        }
    }
}

/// Resets `ServerWatch::stopping` if `halt()` is dropped while awaiting `stop_design`.
struct StoppingResetGuard {
    inner: Arc<ServersInner>,
    key: String,
    job_id: String,
    watch_gen: u64,
    armed: bool,
}

impl StoppingResetGuard {
    fn new(inner: Arc<ServersInner>, key: String, job_id: String, watch_gen: u64) -> Self {
        Self { inner, key, job_id, watch_gen, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StoppingResetGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut guard = self.inner.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.entries.get_mut(&self.key)
            && let Some(ref mut w) = entry.server
            && w.job_id == self.job_id
            && w.watch_gen == self.watch_gen
        {
            w.stopping = false;
        }
    }
}

type PhaseListener = Arc<dyn Fn(ScaffoldPhase) + Send + Sync>;

type StatusListener = Arc<dyn Fn(DesignAppsSnapshot) + Send + Sync>;
type OriginListener = Arc<dyn Fn() + Send + Sync>;

struct InnerState {
    entries: IndexMap<String, Entry>,
    stop_tick: u64,
    stop_ticks: HashMap<String, u64>,
    cache: HashMap<String, CachedDetection>,
    route_walks: HashMap<String, CachedRouteWalk>,
    served: HashMap<String, HashSet<String>>,
    mock_offers: HashMap<String, DesignMockOffer>,
    mock_problems: HashMap<String, ToolchainProblem>,
    homes: HashMap<String, PendingHome>,
    scaffolds: HashMap<String, ScaffoldInFlight>,
    presence_timers: HashMap<String, PresenceTimer>,
    job_waiters: HashMap<String, oneshot::Sender<DesignJobView>>,
    status_listeners: Vec<(u64, StatusListener)>,
    origin_listeners: Vec<(u64, OriginListener)>,
    poll_timer: Option<u64>,
    poll_delay: u64,
    polling: bool,
    next_id: u64,
}

struct ServersInner {
    deps: DesignAppServersDeps,
    state: Mutex<InnerState>,
    next_attempt_id: AtomicU64,
    _unsub_job: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    _unsub_presence: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// Design mode's live apps coordinator.
#[derive(Clone)]
pub struct DesignAppServers {
    inner: Arc<ServersInner>,
}

// ── Pure helpers ────────────────────────────────────────────────────────────

fn key_of(workspace_id: &str, app_root: &str) -> String {
    format!("{workspace_id}\0{app_root}")
}

fn app_label(framework: Option<FrameworkId>, mock: bool) -> String {
    if mock { DESIGN_APP_LABEL.to_owned() } else { framework_label(framework).to_owned() }
}

fn default_port(framework: Option<FrameworkId>) -> u16 {
    framework_default_port(framework)
}

fn launch_surface_problem_to_design_app_problem(problem: LaunchSurfaceProblem) -> DesignAppProblem {
    match problem {
        LaunchSurfaceProblem::LaunchFileUnreadable { file } => DesignAppProblem::LaunchFileUnreadable { file },
        LaunchSurfaceProblem::ScriptTooLong => DesignAppProblem::ScriptTooLong,
    }
}

fn is_mock_app(app: &DetectedApp) -> bool {
    app.mock == Some(true)
}

fn runnable(workspace: Option<&DesignWorkspace>) -> Option<&str> {
    let ws = workspace?;
    if ws.permission == WorkspacePermission::None || ws.permission == WorkspacePermission::ReadOnly {
        return None;
    }
    ws.path.as_deref()
}

/// Extracts loopback URL ports printed in `tail`, newest first.
fn printed_ports(tail: &str) -> Vec<u16> {
    let mut ports = Vec::new();
    let bytes = tail.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &tail[i..];
        let after_scheme = if let Some(r) = rest.strip_prefix("http://") {
            r
        } else if let Some(r) = rest.strip_prefix("https://") {
            r
        } else {
            i += tail[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let after_host = after_scheme
            .strip_prefix("127.0.0.1:")
            .or_else(|| after_scheme.strip_prefix("localhost:"))
            .or_else(|| after_scheme.strip_prefix("[::1]:"));
        if let Some(port_start) = after_host {
            let digits_len = port_start.bytes().take_while(u8::is_ascii_digit).count();
            if (2..=5).contains(&digits_len) {
                let boundary_ok =
                    port_start.as_bytes().get(digits_len).is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_');
                if boundary_ok && let Ok(p) = port_start[..digits_len].parse::<u16>() {
                    ports.push(p);
                }
            }
        }
        i += 7;
    }
    ports.reverse();
    ports
}

fn parse_origin(origin: &str) -> Option<(String, u16, String)> {
    if origin.len() > 256 {
        return None;
    }
    let parsed = Url::parse(origin).ok()?;
    let serialized = parsed.origin().ascii_serialization();
    if serialized != origin {
        return None;
    }
    if parsed.scheme() != "http" {
        return None;
    }
    let port = parsed.port()?;
    let host = parsed.host_str()?.to_owned();
    Some((host, port, serialized))
}

fn detection_shape(detection: &WebAppDetection) -> Vec<(String, Option<FrameworkId>, bool)> {
    detection
        .apps
        .iter()
        .filter(|app| app.kind == AppKind::Web)
        .map(|app| (app.root.clone(), app.framework, is_mock_app(app)))
        .collect()
}

fn mock_app_for(folder: &str) -> DetectedApp {
    DetectedApp {
        root: folder.to_owned(),
        name: Some("design-app".to_owned()),
        kind: AppKind::Web,
        reason: AppReason::Ok,
        desktop_shell: None,
        framework: Some(FrameworkId::Vite),
        script: Some("dev".to_owned()),
        uses_react: true,
        scripts: vec!["dev".to_owned()],
        package_manager: mock_package_manager_info(),
        install_root: folder.to_owned(),
        installed: false,
        mock: Some(true),
    }
}

fn same_mock_offer(shown: &DesignMockOffer, now: &DesignMockOffer) -> bool {
    match (shown, now) {
        (DesignMockOffer::Starter { folder: f1 }, DesignMockOffer::Starter { folder: f2 }) => f1 == f2,
        (
            DesignMockOffer::ReactNonweb { folder: f1, source: s1, shell: sh1, react_native: rn1 },
            DesignMockOffer::ReactNonweb { folder: f2, source: s2, shell: sh2, react_native: rn2 },
        ) => f1 == f2 && s1 == s2 && sh1 == sh2 && rn1 == rn2,
        _ => false,
    }
}

fn build_scaffold_card(
    chat_id: &str,
    workspace_id: &str,
    offer: &DesignMockOffer,
    files: &BTreeMap<String, Vec<u8>>,
) -> Option<ScaffoldConsentCard> {
    let (folder, mock_kind, shell_label) = match offer {
        DesignMockOffer::Starter { folder } => (folder.clone(), "starter".to_owned(), None),
        DesignMockOffer::ReactNonweb { folder, shell, react_native, .. } => {
            let label = if *react_native {
                Some("React Native".to_owned())
            } else {
                shell.map(|s| match s {
                    DesktopShell::Electron => "Electron".to_owned(),
                    DesktopShell::Tauri => "Tauri".to_owned(),
                })
            };
            (folder.clone(), "react-nonweb".to_owned(), label)
        }
        _ => return None,
    };
    let pkg_bytes = files.get("package.json")?;
    let pkg: serde_json::Value = serde_json::from_slice(pkg_bytes).ok()?;
    let dev = pkg.get("scripts")?.get("dev")?.as_str()?.to_owned();
    let mut packages = Vec::new();
    for section in ["dependencies", "devDependencies"] {
        if let Some(obj) = pkg.get(section).and_then(serde_json::Value::as_object) {
            for (name, ver) in obj {
                if packages.len() >= MAX_CARD_PACKAGES {
                    break;
                }
                if let Some(v) = ver.as_str() {
                    packages.push(ConsentPackageEntry { name: name.clone(), version: v.to_owned() });
                }
            }
        }
    }
    let file_names: Vec<String> = files.keys().cloned().collect();
    Some(ScaffoldConsentCard {
        chat_id: chat_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        folder,
        mock_kind,
        shell_label,
        install_command: "npm ci".to_owned(),
        run_command: "npm run dev".to_owned(),
        scripts: vec![ConsentScriptEntry { name: "dev".to_owned(), text: dev }],
        packages,
        files: file_names,
    })
}

fn current_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "linux"
    }
}

impl DesignAppServers {
    /// Creates a new `DesignAppServers` coordinator and hooks job/presence listeners.
    pub fn new(deps: DesignAppServersDeps) -> Self {
        let on_job_change = Arc::clone(&deps.on_job_change);
        let views = Arc::clone(&deps.views);
        let inner = Arc::new(ServersInner {
            deps,
            state: Mutex::new(InnerState {
                entries: IndexMap::new(),
                stop_tick: 0,
                stop_ticks: HashMap::new(),
                cache: HashMap::new(),
                route_walks: HashMap::new(),
                served: HashMap::new(),
                mock_offers: HashMap::new(),
                mock_problems: HashMap::new(),
                homes: HashMap::new(),
                scaffolds: HashMap::new(),
                presence_timers: HashMap::new(),
                job_waiters: HashMap::new(),
                status_listeners: Vec::new(),
                origin_listeners: Vec::new(),
                poll_timer: None,
                poll_delay: 0,
                polling: false,
                next_id: 1,
            }),
            next_attempt_id: AtomicU64::new(1),
            _unsub_job: Mutex::new(None),
            _unsub_presence: Mutex::new(None),
        });
        let srv = Self { inner: Arc::clone(&inner) };
        {
            let weak = Arc::downgrade(&inner);
            let unsub = on_job_change(Box::new(move |view| {
                if let Some(strong) = weak.upgrade() {
                    DesignAppServers { inner: strong }.job_changed(view);
                }
            }));
            *inner._unsub_job.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(unsub);
        }
        {
            let weak = Arc::downgrade(&inner);
            let unsub = views.on_presence(Box::new(move |ws_id, count| {
                if let Some(strong) = weak.upgrade() {
                    DesignAppServers { inner: strong }.presence(&ws_id, count);
                }
            }));
            *inner._unsub_presence.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(unsub);
        }
        srv
    }

    // ── Public API ──────────────────────────────────────────────────────────

    /// Returns the workspace's design apps snapshot (detects & reads mock offer if available).
    pub async fn snapshot(&self, workspace_id: &str) -> DesignAppsSnapshot {
        if self.available() {
            let workspace = (self.inner.deps.workspace)(workspace_id.to_owned()).await;
            if let Some(ws) = workspace
                && ws.path.is_some()
                && ws.permission != WorkspacePermission::None
            {
                if let Some(ref path) = ws.path {
                    let cached = self.detect_for(&ws.id, path).await;
                    let _ = self.read_mock_offer(&ws, &cached.detection, false).await;
                }
            } else {
                let mut guard = self.lock_state();
                guard.cache.remove(workspace_id);
                guard.mock_offers.remove(workspace_id);
            }
        }
        self.snapshot_now(workspace_id)
    }

    /// Returns an app root's routes (walk cached 5s per root; `canvas.json` read fresh).
    pub async fn routes(&self, workspace_id: &str, app_root: Option<&str>) -> DesignAppRoutesResult {
        if !self.available() {
            return DesignAppRoutesResult::Unavailable;
        }
        let Some(ws) = (self.inner.deps.workspace)(workspace_id.to_owned()).await else {
            return DesignAppRoutesResult::Unavailable;
        };
        let Some(ws_path) = ws.path.as_deref() else {
            return DesignAppRoutesResult::Unavailable;
        };
        if ws.permission == WorkspacePermission::None {
            return DesignAppRoutesResult::Unavailable;
        }
        let cached = {
            let existing = {
                let guard = self.lock_state();
                guard
                    .cache
                    .get(workspace_id)
                    .map(|c| CachedDetection { detection: c.detection.clone(), config: c.config.clone() })
            };
            match existing {
                Some(c) => c,
                None => self.detect_for(&ws.id, ws_path).await,
            }
        };
        let config = (self.inner.deps.read_config)(ws_path.to_owned()).await.ok().flatten();
        let roots = self.known_roots(&cached.detection, config.as_ref());
        let root = match app_root {
            None => {
                if roots.len() != 1 {
                    return if roots.is_empty() {
                        DesignAppRoutesResult::UnknownRoot { roots }
                    } else {
                        DesignAppRoutesResult::ChooseRoot { roots }
                    };
                }
                roots[0].clone()
            }
            Some(r) => {
                if !roots.iter().any(|k| k == r) {
                    return DesignAppRoutesResult::UnknownRoot { roots };
                }
                r.to_owned()
            }
        };

        let found = cached.detection.apps.iter().find(|a| a.root == root && a.kind == AppKind::Web);
        let framework = found.and_then(|a| a.framework);
        let route_app = RouteApp { framework, mock: found.is_some_and(is_mock_app) };
        let key = key_of(workspace_id, &root);
        let now = self.now();

        enum WalkAction {
            Hit(Option<DiscoveredRoutes>),
            Wait(oneshot::Receiver<Option<DiscoveredRoutes>>),
            SpawnWait(oneshot::Receiver<Option<DiscoveredRoutes>>),
        }

        let action = {
            let mut guard = self.lock_state();
            let valid = guard
                .route_walks
                .get(&key)
                .is_some_and(|w| w.app == route_app && now.saturating_sub(w.at) <= DESIGN_APP_ROUTES_CACHE_MS);
            if valid {
                if let Some(w) = guard.route_walks.get_mut(&key) {
                    if let Some(ref done) = w.result {
                        WalkAction::Hit(done.clone())
                    } else {
                        let (tx, rx) = oneshot::channel();
                        w.waiters.push(tx);
                        WalkAction::Wait(rx)
                    }
                } else {
                    let (tx, rx) = oneshot::channel();
                    guard.route_walks.insert(
                        key.clone(),
                        CachedRouteWalk { at: now, app: route_app, result: None, waiters: vec![tx] },
                    );
                    WalkAction::SpawnWait(rx)
                }
            } else {
                let (tx, rx) = oneshot::channel();
                guard
                    .route_walks
                    .insert(key.clone(), CachedRouteWalk { at: now, app: route_app, result: None, waiters: vec![tx] });
                WalkAction::SpawnWait(rx)
            }
        };

        let discovered = match action {
            WalkAction::Hit(res) => res,
            WalkAction::Wait(rx) => rx.await.ok().flatten(),
            WalkAction::SpawnWait(rx) => {
                // Own the shared walk in a spawned task so dropping this caller never strands other waiters,
                // and run synchronous fs discovery on spawn_blocking so it never blocks the Tokio runtime.
                let srv = self.clone();
                let ws_owned = ws_path.to_owned();
                let root_owned = root.clone();
                let key_owned = key.clone();
                tokio::spawn(async move {
                    let res = if let Some(ref discover_fn) = srv.inner.deps.discover_routes {
                        discover_fn(ws_owned, root_owned, route_app).await.ok().flatten()
                    } else {
                        tokio::task::spawn_blocking(move || {
                            let fs = RealRouteFs;
                            discover_routes(Path::new(&ws_owned), &root_owned, route_app, None, Some(&fs))
                                .ok()
                                .flatten()
                        })
                        .await
                        .ok()
                        .flatten()
                    };
                    let waiters = {
                        let mut guard = srv.lock_state();
                        if let Some(w) = guard.route_walks.get_mut(&key_owned)
                            && w.at == now
                            && w.app == route_app
                        {
                            w.result = Some(res.clone());
                            std::mem::take(&mut w.waiters)
                        } else {
                            Vec::new()
                        }
                    };
                    for tx in waiters {
                        let _ = tx.send(res.clone()).ok();
                    }
                });
                rx.await.ok().flatten()
            }
        };

        let entry = config.as_ref().and_then(|c| c.apps.iter().find(|a| a.root == root));
        let cfg_input = entry.and_then(|e| {
            if e.routes.is_some() || e.params.is_some() {
                let params: HashMap<String, Vec<String>> =
                    e.params.clone().map(|m| m.into_iter().collect()).unwrap_or_default();
                Some(RouteListConfig { routes: e.routes.clone(), params })
            } else {
                None
            }
        });
        DesignAppRoutesResult::Routes(merge_route_list(&MergeRouteListInput {
            app_root: root,
            framework,
            discovered,
            config: cfg_input,
        }))
    }

    /// Starts (or attaches) a workspace app.
    pub async fn start(&self, input: DesignAppStartInput) -> DesignAppStatus {
        let initial_root = input.app_root.as_deref().unwrap_or(".");
        if let Some(refusal) = self.refusal(&input.workspace_id, initial_root, input.owner.as_ref(), input.permission) {
            return refusal;
        }
        let app_root = match input.app_root.clone() {
            Some(r) => r,
            None => {
                if !self.recovered().await {
                    return self.status_with(&input.workspace_id, ".", Some(DesignAppProblem::RecoveryFailed));
                }
                let ws = (self.inner.deps.workspace)(input.workspace_id.clone()).await;
                let Some(ws_path) = runnable(ws.as_ref()) else {
                    return self.status_with(&input.workspace_id, ".", Some(DesignAppProblem::NoAccess));
                };
                let cached = self.detect_for(&input.workspace_id, ws_path).await;
                let picked = self
                    .toggle_roots(&cached.detection, cached.config.as_ref())
                    .into_iter()
                    .next()
                    .or_else(|| attach_roots(cached.config.as_ref()).into_iter().next().map(|r| r.root));
                match picked {
                    Some(r) => r,
                    None => {
                        return self.status_with(&input.workspace_id, ".", Some(DesignAppProblem::NotWeb));
                    }
                }
            }
        };
        let key = self.ensure(&input.workspace_id, &app_root);
        self.begin(
            &key,
            AttemptInput {
                by: input.by,
                chat_id: input.chat_id,
                owner: input.owner,
                install: input.install,
                keep_port: None,
                choose: None,
                signal: input.signal,
            },
        )
        .await
    }

    /// Stops (or disconnects) an app root.
    pub async fn stop(&self, workspace_id: &str, app_root: &str) -> DesignAppStatus {
        let key = key_of(workspace_id, app_root);
        let slot = {
            let mut guard = self.lock_state();
            guard.stop_tick = guard.stop_tick.saturating_add(1);
            let tick = guard.stop_tick;
            guard.stop_ticks.insert(key.clone(), tick);
            let Some(entry) = guard.entries.get_mut(&key) else {
                drop(guard);
                return self.status_with(workspace_id, app_root, None);
            };
            entry.stops = entry.stops.saturating_add(1);
            let (tx, rx) = oneshot::channel();
            let prev = entry.queue_tail.replace(rx);
            (prev, tx)
        };
        let (prev, done_tx) = slot;
        let queue_guard = QueueReleaseGuard::new(done_tx);
        if let Some(rx) = prev {
            let _ = rx.await.ok();
        }
        self.halt(&key, None, false).await;
        // Copy out and drop the lock before calling `status_with` (which re-acquires `state`).
        let existing = self.lock_state().entries.get(&key).map(|e| e.status.clone());
        let status = existing.unwrap_or_else(|| self.status_with(workspace_id, app_root, None));
        queue_guard.release();
        status
    }

    /// Restarts an app root, keeping its previous port.
    pub async fn restart(&self, input: DesignAppStartInput) -> DesignAppStatus {
        let app_root = input.app_root.clone().unwrap_or_else(|| ".".to_owned());
        if let Some(refusal) = self.refusal(&input.workspace_id, &app_root, input.owner.as_ref(), input.permission) {
            return refusal;
        }
        let key = self.ensure(&input.workspace_id, &app_root);
        let (attached_status, keep_port) = {
            let guard = self.lock_state();
            let entry = guard.entries.get(&key);
            let attached = entry.and_then(|e| {
                e.attached.as_ref().map(|_| {
                    let mut s = e.status.clone();
                    s.problem = Some(DesignAppProblem::AlreadyRunning { started: None });
                    s
                })
            });
            let port = entry.and_then(|e| e.port);
            (attached, port)
        };
        if let Some(status) = attached_status {
            return status;
        }
        let _ = self.stop(&input.workspace_id, &app_root).await;
        self.begin(
            &key,
            AttemptInput {
                by: input.by,
                chat_id: input.chat_id,
                owner: input.owner,
                install: input.install,
                keep_port,
                choose: None,
                signal: input.signal,
            },
        )
        .await
    }

    /// Chooses an app root (and optional script), saves to `.aiden/canvas.json` after consent, and starts it.
    pub async fn choose(&self, input: DesignAppChooseInput) -> DesignAppStatus {
        if let Some(refusal) =
            self.refusal(&input.workspace_id, &input.app_root, input.owner.as_ref(), input.permission)
        {
            return refusal;
        }
        let key = self.ensure(&input.workspace_id, &input.app_root);
        let attached_status = {
            let guard = self.lock_state();
            guard.entries.get(&key).and_then(|e| {
                e.attached.as_ref().map(|_| {
                    let mut s = e.status.clone();
                    s.problem = Some(DesignAppProblem::AlreadyRunning { started: None });
                    s
                })
            })
        };
        if let Some(status) = attached_status {
            return status;
        }
        self.begin(
            &key,
            AttemptInput {
                by: input.by,
                chat_id: input.chat_id,
                owner: input.owner,
                install: None,
                keep_port: None,
                choose: Some(ChooseSpec { script: input.script }),
                signal: input.signal,
            },
        )
        .await
    }

    /// Retries an app root based on how it last ended (replaying choose or forcing install on install/module failure).
    pub async fn retry(&self, input: DesignAppStartInput) -> DesignAppStatus {
        let app_root = input.app_root.clone().unwrap_or_else(|| ".".to_owned());
        if let Some(refusal) = self.refusal(&input.workspace_id, &app_root, input.owner.as_ref(), input.permission) {
            return refusal;
        }
        let key = key_of(&input.workspace_id, &app_root);
        let state_info = {
            let guard = self.lock_state();
            guard.entries.get(&key).map(|e| (e.attached.is_some(), e.status.clone(), e.last_choose.clone()))
        };
        if let Some((true, status, _)) = state_info {
            return status;
        }
        if let Some(ref clear) = self.inner.deps.clear_toolchain_cache {
            clear();
        }
        let Some((_, status, last_choose)) = state_info else {
            return self.start(input).await;
        };
        if let Some(choose_spec) = last_choose {
            return self
                .choose(DesignAppChooseInput {
                    workspace_id: input.workspace_id,
                    app_root,
                    script: choose_spec.script,
                    by: input.by,
                    chat_id: input.chat_id,
                    owner: input.owner,
                    permission: input.permission,
                    signal: input.signal,
                })
                .await;
        }
        let reinstall =
            matches!(status.problem, Some(DesignAppProblem::InstallFailed { .. } | DesignAppProblem::InstallTimeout))
                || (status.phase == DesignAppPhase::Crashed
                    && missing_module_hint(status.tail.as_deref().unwrap_or("")).is_some());
        self.restart(DesignAppStartInput {
            install: if reinstall { Some(true) } else { input.install },
            app_root: Some(app_root),
            ..input
        })
        .await
    }

    /// Scans the user's running servers in the workspace.
    pub async fn running(&self, input: DesignAppRunningInput) -> DesignAppRunningScan {
        let refused = DesignAppRunningScan {
            workspace_id: input.workspace_id.clone(),
            ok: false,
            incomplete: false,
            servers: Vec::new(),
        };
        let Some(ref attach) = self.inner.deps.attach else {
            return refused;
        };
        if self.refusal(&input.workspace_id, ".", input.owner.as_ref(), input.permission).is_some() {
            return refused;
        }
        let ws = (self.inner.deps.workspace)(input.workspace_id.clone()).await;
        let Some(ws_path) = runnable(ws.as_ref()) else {
            return refused;
        };
        let cached = self.detect_for(&input.workspace_id, ws_path).await;
        let busy_roots: HashSet<String> = {
            let guard = self.lock_state();
            guard
                .entries
                .values()
                .filter(|e| e.workspace_id == input.workspace_id && (e.attempt.is_some() || e.server.is_some()))
                .map(|e| e.app_root.clone())
                .collect()
        };
        match attach
            .scan(ws_path.to_owned(), self.known_roots(&cached.detection, cached.config.as_ref()), busy_roots)
            .await
        {
            ScanRunningServersResult::Ok { incomplete, servers } => {
                DesignAppRunningScan { workspace_id: input.workspace_id, ok: true, incomplete, servers }
            }
            ScanRunningServersResult::Failed => DesignAppRunningScan {
                workspace_id: input.workspace_id,
                ok: false,
                incomplete: false,
                servers: Vec::new(),
            },
        }
    }

    /// Connects to a server the user picked from `running()`.
    pub async fn connect(&self, input: DesignAppConnectInput) -> DesignAppStatus {
        if let Some(refusal) = self.refusal(&input.workspace_id, ".", input.owner.as_ref(), input.permission) {
            return refusal;
        }
        let Some(ref attach) = self.inner.deps.attach else {
            return self.status_with(&input.workspace_id, ".", Some(DesignAppProblem::Unavailable));
        };
        let ws = (self.inner.deps.workspace)(input.workspace_id.clone()).await;
        let Some(ws_path_str) = runnable(ws.as_ref()) else {
            return self.status_with(&input.workspace_id, ".", Some(DesignAppProblem::NoAccess));
        };
        let workspace_path = ws_path_str.to_owned();
        let begun = self.lock_state().stop_tick;
        let first = match AttachFound::from_check(
            attach.check(workspace_path.clone(), ".".to_owned(), input.port, Some(input.pid)).await,
        ) {
            Ok(ok) => ok,
            Err(problem) => {
                return self.status_with(&input.workspace_id, ".", Some(problem));
            }
        };
        if first.folder.ends_with('…') {
            return self.status_with(&input.workspace_id, ".", Some(DesignAppProblem::AttachNotInApp));
        }
        let cached = self.detect_for(&input.workspace_id, &workspace_path).await;
        let app_root = deepest_root(&self.known_roots(&cached.detection, cached.config.as_ref()), &first.folder);
        let found = if app_root == "." {
            first
        } else {
            match AttachFound::from_check(
                attach.check(workspace_path.clone(), app_root.clone(), input.port, Some(first.pid)).await,
            ) {
                Ok(ok) => ok,
                Err(problem) => {
                    return self.status_with(&input.workspace_id, &app_root, Some(problem));
                }
            }
        };
        let key = self.ensure(&input.workspace_id, &app_root);
        let (prev, done_tx) = {
            let mut guard = self.lock_state();
            let (tx, rx) = oneshot::channel();
            let prev = guard.entries.get_mut(&key).and_then(|e| e.queue_tail.replace(rx));
            (prev, tx)
        };
        let queue_guard = QueueReleaseGuard::new(done_tx);
        if let Some(rx) = prev {
            let _ = rx.await.ok();
        }
        let early = {
            let guard = self.lock_state();
            if let Some(entry) = guard.entries.get(&key) {
                if entry.attempt.is_some() || entry.server.is_some() {
                    let mut s = entry.status.clone();
                    s.problem = Some(DesignAppProblem::AlreadyRunning { started: Some(true) });
                    Some(s)
                } else if guard.stop_ticks.get(&key).copied().unwrap_or(0) > begun {
                    Some(entry.status.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(status) = early {
            queue_guard.release();
            return status;
        }
        let has_attached = self.lock_state().entries.get(&key).is_some_and(|e| e.attached.is_some());
        if has_attached {
            self.detach(&key, None, false);
        }
        let current = (self.inner.deps.workspace)(input.workspace_id.clone()).await;
        let status = match runnable(current.as_ref()) {
            None => self.set_phase(&key, DesignAppPhase::Stopped, StatusExtra::problem(DesignAppProblem::NoAccess)),
            Some(path) if path != workspace_path => {
                self.set_phase(&key, DesignAppPhase::Stopped, StatusExtra::problem(DesignAppProblem::Interrupted))
            }
            Some(_) => {
                {
                    let mut guard = self.lock_state();
                    if let Some(e) = guard.entries.get_mut(&key) {
                        e.url = None;
                    }
                }
                self.register(&key, &found, &workspace_path, ActionActor::Person, &cached.detection)
            }
        };
        queue_guard.release();
        status
    }

    /// Scaffolds a design app for a workspace with no web app (one in flight per workspace).
    pub async fn scaffold(&self, input: DesignAppScaffoldInput) -> DesignAppScaffoldResult {
        if input.signal.as_ref().is_some_and(CancelToken::is_aborted) {
            return DesignAppScaffoldResult::Problem { problem: DesignAppProblem::Interrupted };
        }
        if let Some(problem) = self.scaffold_refusal(&input) {
            return DesignAppScaffoldResult::Problem { problem };
        }
        let ws_id = input.workspace_id.clone();
        let (rx, is_leader, immediate_phase) = {
            let mut guard = self.lock_state();
            let (tx, rx) = oneshot::channel();
            if let Some(existing) = guard.scaffolds.get_mut(&ws_id) {
                let mut immediate: Option<(PhaseListener, ScaffoldPhase)> = None;
                if let Some(ref listener) = input.on_phase {
                    existing.listeners.push(Arc::clone(listener));
                    if let Some(p) = existing.phase {
                        immediate = Some((Arc::clone(listener), p));
                    }
                }
                existing.waiters.push(tx);
                (rx, false, immediate)
            } else {
                let mut listeners = Vec::new();
                if let Some(ref l) = input.on_phase {
                    listeners.push(Arc::clone(l));
                }
                guard.scaffolds.insert(ws_id.clone(), ScaffoldInFlight { phase: None, listeners, waiters: vec![tx] });
                (rx, true, None)
            }
        };
        if let Some((listener, phase)) = immediate_phase {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(phase))).ok();
            return self.await_scaffold_waiter(rx, input.signal.as_ref()).await;
        }

        if is_leader {
            let srv = self.clone();
            let leader_input = DesignAppScaffoldInput { signal: None, on_phase: None, ..input.clone() };
            let ws_for_task = ws_id.clone();
            tokio::spawn(async move {
                let result = srv.run_scaffold(leader_input).await;
                let waiters = {
                    let mut guard = srv.lock_state();
                    guard.scaffolds.remove(&ws_for_task).map(|s| s.waiters).unwrap_or_default()
                };
                for tx in waiters {
                    let _ = tx.send(result.clone()).ok();
                }
            });
        }

        self.await_scaffold_waiter(rx, input.signal.as_ref()).await
    }

    async fn await_scaffold_waiter(
        &self,
        rx: oneshot::Receiver<DesignAppScaffoldResult>,
        signal: Option<&CancelToken>,
    ) -> DesignAppScaffoldResult {
        match signal {
            None => rx.await.unwrap_or(DesignAppScaffoldResult::Problem { problem: DesignAppProblem::Interrupted }),
            Some(sig) => match race_cancel(rx, sig).await {
                Ok(Ok(res)) => res,
                _ => DesignAppScaffoldResult::Problem { problem: DesignAppProblem::Interrupted },
            },
        }
    }

    fn emit_scaffold_phase(&self, workspace_id: &str, phase: ScaffoldPhase) {
        let listeners = {
            let mut guard = self.lock_state();
            if let Some(entry) = guard.scaffolds.get_mut(workspace_id) {
                entry.phase = Some(phase);
                entry.listeners.clone()
            } else {
                Vec::new()
            }
        };
        for l in listeners {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l(phase))).ok();
        }
    }

    fn scaffold_refusal(&self, input: &DesignAppScaffoldInput) -> Option<DesignAppProblem> {
        if !self.available() || self.inner.deps.scaffold.is_none() || self.inner.deps.mock_inputs.is_none() {
            return Some(DesignAppProblem::Unavailable);
        }
        if !is_desktop_owner(input.owner.as_deref()) {
            return Some(DesignAppProblem::DesktopOnly);
        }
        if input.permission == WorkspacePermission::None || input.permission == WorkspacePermission::ReadOnly {
            return Some(DesignAppProblem::NoAccess);
        }
        None
    }

    async fn run_scaffold(&self, input: DesignAppScaffoldInput) -> DesignAppScaffoldResult {
        let prob = |p: DesignAppProblem| DesignAppScaffoldResult::Problem { problem: p };
        let Some(ref scaffold) = self.inner.deps.scaffold else {
            return prob(DesignAppProblem::Unavailable);
        };
        if !self.recovered().await {
            return prob(DesignAppProblem::RecoveryFailed);
        }
        let ws = (self.inner.deps.workspace)(input.workspace_id.clone()).await;
        let Some(workspace_path) = runnable(ws.as_ref()).map(ToOwned::to_owned) else {
            return prob(DesignAppProblem::NoAccess);
        };
        let Some(ws) = ws else {
            return prob(DesignAppProblem::NoAccess);
        };
        if input.by == ActionActor::Person
            && let Some(ref clear) = self.inner.deps.clear_toolchain_cache
        {
            clear();
        }
        let cached = self.detect_for(&ws.id, &workspace_path).await;
        let offer = self.read_mock_offer(&ws, &cached.detection, true).await;
        let Some(offer) = offer else {
            let existing = design_target(&cached.detection);
            if let super::server_core::DesignTarget::Single(app) = existing
                && is_mock_app(&app)
            {
                return DesignAppScaffoldResult::Existing {
                    app: self.status_with(&ws.id, &app.root, None),
                    root: app.root,
                };
            }
            return prob(DesignAppProblem::ScaffoldRefused { why: MockRefusal::HasWebApp, folder: None });
        };
        let (kind, folder) = match &offer {
            DesignMockOffer::Existing { folder } => {
                return DesignAppScaffoldResult::Existing {
                    root: folder.clone(),
                    app: self.status_with(&ws.id, folder, None),
                };
            }
            DesignMockOffer::Refused { why, folder } => {
                return prob(DesignAppProblem::ScaffoldRefused { why: *why, folder: folder.clone() });
            }
            DesignMockOffer::Starter { folder } => (DesignMockKind::Starter, folder.clone()),
            DesignMockOffer::ReactNonweb { folder, .. } => (DesignMockKind::ReactNonweb, folder.clone()),
        };

        let toolchain = (self.inner.deps.toolchain)(mock_app_for(&folder)).await;
        if let AppToolchain::Err(tc_prob) = toolchain {
            self.lock_state().mock_problems.insert(ws.id.clone(), tc_prob.clone());
            self.emit(&ws.id);
            return prob(toolchain_to_design_problem(tc_prob));
        }
        if self.lock_state().mock_problems.remove(&ws.id).is_some() {
            self.emit(&ws.id);
        }

        let Ok(template_files) = scaffold.template().await else {
            return prob(DesignAppProblem::ScaffoldFailed { step: ScaffoldFailureStep::Template });
        };
        let Some(card) = build_scaffold_card(&input.chat_id, &ws.id, &offer, &template_files) else {
            return prob(DesignAppProblem::ScaffoldFailed { step: ScaffoldFailureStep::Template });
        };

        let consent_key = scaffold_consent_key(&ws.id);
        if input.by == ActionActor::Person {
            self.inner.deps.consent.forget_decline(&consent_key);
        }
        let cardless = input.by == ActionActor::Aiden && self.inner.deps.consent.is_declined(&consent_key);
        self.emit_scaffold_phase(&ws.id, ScaffoldPhase::Card);
        let answer = self
            .inner
            .deps
            .consent
            .request(ConsentRequestInput {
                key: consent_key,
                by: input.by.to_consent_by(),
                request: ConsentCard::Scaffold(card),
                owner: input.owner.clone(),
                signal: None,
            })
            .await;
        if answer != DesignAppConsentResult::Allow {
            if answer == DesignAppConsentResult::Decline && !cardless {
                scaffold.report(DesignAppScaffoldReportEvent { kind, outcome: "declined".to_owned() });
            }
            return prob(match answer {
                DesignAppConsentResult::Decline => DesignAppProblem::ConsentDeclined,
                DesignAppConsentResult::Unanswered => DesignAppProblem::ConsentUnanswered,
                _ => DesignAppProblem::ConsentUnavailable,
            });
        }

        self.emit_scaffold_phase(&ws.id, ScaffoldPhase::Writing);
        let failed = |step: ScaffoldFailureStep| {
            scaffold.report(DesignAppScaffoldReportEvent { kind, outcome: "failed".to_owned() });
            prob(DesignAppProblem::ScaffoldFailed { step })
        };
        let Ok(admission) = self.inner.deps.gate.admit(&ws.id) else {
            return failed(ScaffoldFailureStep::Write);
        };

        let (config, design_md, written_canvas_config) = {
            let current = (self.inner.deps.workspace)(ws.id.clone()).await;
            let Some(cur_ws) = current else {
                admission.release();
                return failed(ScaffoldFailureStep::Write);
            };
            if runnable(Some(&cur_ws)) != Some(workspace_path.as_str()) {
                admission.release();
                return failed(ScaffoldFailureStep::Write);
            }
            let recheck = self.detect_for(&ws.id, &workspace_path).await;
            let again = self.read_mock_offer(&cur_ws, &recheck.detection, true).await;
            let Some(again) = again else {
                admission.release();
                scaffold.report(DesignAppScaffoldReportEvent { kind, outcome: "failed".to_owned() });
                return prob(DesignAppProblem::ScaffoldRefused { why: MockRefusal::HasWebApp, folder: None });
            };
            if let DesignMockOffer::Refused { why, folder: rf } = again {
                admission.release();
                scaffold.report(DesignAppScaffoldReportEvent { kind, outcome: "failed".to_owned() });
                return prob(DesignAppProblem::ScaffoldRefused { why, folder: rf });
            }
            if !same_mock_offer(&offer, &again) {
                admission.release();
                return failed(ScaffoldFailureStep::Changed);
            }
            let (source, shell, react_native) = match &offer {
                DesignMockOffer::ReactNonweb { source, shell, react_native, .. } => {
                    (Some(source.clone()), *shell, *react_native)
                }
                _ => (None, None, false),
            };
            let config = scaffold
                .config(
                    workspace_path.clone(),
                    ScaffoldConfigInput { kind, source: source.clone(), shell, react_native },
                )
                .await;
            let design_md = match source {
                Some(src) => scaffold.draft(workspace_path.clone(), src).await,
                None => {
                    MockDesignMd::Starter { style_sources: Vec::new(), reason: MockDesignMdStarterReason::NoTokens }
                }
            };
            if admission.signal.is_aborted() {
                admission.release();
                return failed(ScaffoldFailureStep::Write);
            }
            let files = mock_files(&template_files, &config, &design_md);
            let write_res =
                scaffold.write(workspace_path.clone(), folder.clone(), files.clone(), admission.signal.clone()).await;
            let canvas_config = match write_res {
                MockWriteResult::Ok { canvas_config, .. } => canvas_config,
                MockWriteResult::Err { step, .. } => {
                    admission.release();
                    let fail_step = match step {
                        MockWriteFailureStep::Write => ScaffoldFailureStep::Write,
                        MockWriteFailureStep::Verify => ScaffoldFailureStep::Verify,
                    };
                    return failed(fail_step);
                }
            };
            scaffold.after_write(workspace_path.clone(), folder.clone()).await;

            if admission.signal.is_aborted() {
                admission.release();
                return failed(ScaffoldFailureStep::Verify);
            }
            let fresh = self.detect_for(&ws.id, &workspace_path).await;
            let app = self.resolve_app(&fresh.detection, fresh.config.as_ref(), &folder, None);
            let approved = match app {
                Some(app) if is_mock_app(&app) => {
                    let (surface, shown) = tokio::join!(
                        (self.inner.deps.fingerprint)(workspace_path.clone(), app.clone()),
                        scaffold.launch_fingerprint(workspace_path.clone(), folder.clone(), files)
                    );
                    match (surface, shown, app.script) {
                        (LaunchSurfaceOutcome::Read(surface), Some(shown_fp), Some(script)) => self
                            .inner
                            .deps
                            .records
                            .approve_shown(&ws.id, &folder, script, true, shown_fp, surface.fingerprint)
                            .await
                            .unwrap_or(false),
                        _ => false,
                    }
                }
                _ => false,
            };
            admission.release();
            if !approved {
                return failed(ScaffoldFailureStep::Verify);
            }
            (config, design_md, canvas_config)
        };

        scaffold.report(DesignAppScaffoldReportEvent { kind, outcome: "added".to_owned() });
        let (design_md_tag, style_sources) = match &design_md {
            MockDesignMd::Drafted { style_sources, .. } => {
                scaffold.report_drafted();
                ("drafted".to_owned(), style_sources.clone())
            }
            MockDesignMd::Starter { style_sources, .. } => ("starter".to_owned(), style_sources.clone()),
        };
        scaffold.invalidate_roots(&workspace_path);
        self.lock_state().mock_offers.remove(&ws.id);
        self.log_diag(
            "design-app-scaffolded",
            serde_json::json!({ "kind": kind, "canvasConfig": written_canvas_config }),
        );

        self.emit_scaffold_phase(&ws.id, ScaffoldPhase::App);
        let key = key_of(&ws.id, &folder);
        let (placing_tx, mut placing_rx) = oneshot::channel();
        let home_id = self.next_id();
        self.lock_state().homes.insert(
            key.clone(),
            PendingHome {
                id: home_id,
                chat_id: input.chat_id.clone(),
                workspace_id: ws.id.clone(),
                workspace_root: workspace_path.clone(),
                app_root: folder.clone(),
                by: input.by,
                page: input.page,
                owner: input.owner.clone(),
                attempts_left: 2,
                on_placing: Some(placing_tx),
            },
        );

        let status = self
            .start(DesignAppStartInput {
                workspace_id: ws.id.clone(),
                app_root: Some(folder.clone()),
                by: input.by,
                chat_id: input.chat_id,
                owner: input.owner,
                permission: ws.permission,
                install: None,
                signal: None,
            })
            .await;

        let still_pending = {
            let mut guard = self.lock_state();
            if let Some(h) = guard.homes.get_mut(&key) {
                if h.id == home_id {
                    h.on_placing = None;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };

        let placed = if let Ok(outcome_rx) = placing_rx.try_recv() {
            match outcome_rx.await {
                Ok(PlaceHomeOutcome::Placed) => ScaffoldPlacement::Placed,
                Ok(PlaceHomeOutcome::Already) => ScaffoldPlacement::Already,
                _ => ScaffoldPlacement::None,
            }
        } else if still_pending {
            ScaffoldPlacement::Pending
        } else {
            ScaffoldPlacement::None
        };

        DesignAppScaffoldResult::Scaffolded {
            root: folder,
            kind,
            app: status,
            placed,
            aliases: config.aliases.into_iter().collect(),
            stubs: config.stubs.into_iter().collect(),
            globals: config.globals,
            design_md: design_md_tag,
            style_sources,
        }
    }

    /// Reads the latest run's output from `after`.
    pub async fn logs(&self, workspace_id: &str, app_root: &str, options: DesignAppLogsOptions) -> DesignAppLogs {
        let key = key_of(workspace_id, app_root);
        let job_id = {
            let guard = self.lock_state();
            guard.entries.get(&key).and_then(|e| if e.attached.is_some() { None } else { e.last_job_id.clone() })
        };
        let Some(job_id) = job_id else {
            return DesignAppLogs { run: None, text: String::new(), from: 0, next: 0, end: 0, truncated: false };
        };
        let max_bytes = options.max_bytes.min(DESIGN_APP_LOG_MAX_BYTES);
        let after = options.after.unwrap_or(0);
        if options.run.is_none() || options.run.as_deref() == Some(job_id.as_str()) {
            let read = self.inner.deps.jobs.read_design_log(&job_id, after, max_bytes).await;
            if after <= read.end {
                return DesignAppLogs {
                    run: Some(job_id),
                    text: read.text,
                    from: read.from,
                    next: read.next,
                    end: read.end,
                    truncated: read.truncated,
                };
            }
        }
        let read = self.inner.deps.jobs.read_design_log(&job_id, 0, max_bytes).await;
        DesignAppLogs {
            run: Some(job_id),
            text: read.text,
            from: read.from,
            next: read.next,
            end: read.end,
            truncated: true,
        }
    }

    /// Fire-and-forget handler when the user enters design mode for a chat/workspace.
    pub fn design_mode_entered(&self, chat_id: String, workspace_id: String, owner: Arc<dyn DesignAppConsentOwner>) {
        let srv = self.clone();
        tokio::spawn(async move {
            if !srv.available() || !is_desktop_owner(Some(owner.as_ref())) {
                return;
            }
            if !srv.recovered().await {
                return;
            }
            let ws = (srv.inner.deps.workspace)(workspace_id.clone()).await;
            let Some(ws_path) = runnable(ws.as_ref()).map(ToOwned::to_owned) else {
                return;
            };
            let Some(ws) = ws else {
                return;
            };
            let cached = srv.detect_for(&ws.id, &ws_path).await;
            let mut roots = srv.toggle_roots(&cached.detection, cached.config.as_ref());
            for r in attach_roots(cached.config.as_ref()) {
                if !r.refused {
                    roots.push(r.root);
                }
            }
            let mut futs = Vec::new();
            for app_root in roots {
                let s = srv.clone();
                let ws_id = ws.id.clone();
                let cid = chat_id.clone();
                let ow = Arc::clone(&owner);
                let perm = ws.permission;
                futs.push(async move {
                    let _ = s
                        .start(DesignAppStartInput {
                            workspace_id: ws_id,
                            app_root: Some(app_root),
                            by: ActionActor::Person,
                            chat_id: cid,
                            owner: Some(ow),
                            permission: perm,
                            install: None,
                            signal: None,
                        })
                        .await;
                });
            }
            let mut handles = Vec::new();
            for fut in futs {
                handles.push(tokio::spawn(fut));
            }
            for h in handles {
                let _ = h.await.ok();
            }
        });
    }

    /// Stops every app in `workspace_id`, clears caches/consents/records, and emits status.
    pub async fn forget_workspace(&self, workspace_id: &str) {
        self.clear_presence(workspace_id);
        let (keys, mut origins_go) = {
            let guard = self.lock_state();
            let keys: Vec<String> =
                guard.entries.values().filter(|e| e.workspace_id == workspace_id).map(|e| e.key.clone()).collect();
            let served_non_empty = guard.served.get(workspace_id).is_some_and(|s| !s.is_empty());
            (keys, served_non_empty)
        };
        for key in &keys {
            {
                let guard = self.lock_state();
                if let Some(e) = guard.entries.get(key)
                    && (e.server.as_ref().is_some_and(|w| w.running) || e.attached.is_some())
                {
                    origins_go = true;
                }
            }
            self.halt(key, None, true).await;
        }
        let prefix = format!("{workspace_id}\0");
        {
            let mut guard = self.lock_state();
            for key in &keys {
                guard.entries.shift_remove(key);
            }
            guard.stop_ticks.retain(|k, _| !k.starts_with(&prefix));
            guard.served.remove(workspace_id);
            guard.cache.remove(workspace_id);
            guard.route_walks.retain(|k, _| !k.starts_with(&prefix));
            guard.mock_offers.remove(workspace_id);
            guard.mock_problems.remove(workspace_id);
            guard.homes.retain(|k, _| !k.starts_with(&prefix));
        }
        self.inner.deps.consent.close_all(&prefix);
        if self.inner.deps.records.forget_workspace(workspace_id).await.is_err() {
            self.log_diag("design-app-forget-records-failed", serde_json::json!({ "error": "records-write-failed" }));
        }
        if origins_go {
            self.origins_changed();
        }
        self.emit(workspace_id);
    }

    /// Resolves `(workspace_id, app_root)` currently serving `origin` on `127.0.0.1` or `[::1]`.
    pub fn app_for_origin(&self, origin: &str) -> Option<(String, String)> {
        let (host, port, _) = parse_origin(origin)?;
        if host != "127.0.0.1" && host != "[::1]" {
            return None;
        }
        let guard = self.lock_state();
        for entry in guard.entries.values() {
            if let Some(ref attached) = entry.attached {
                if attached.lost || attached.port != port {
                    continue;
                }
                let exact = if host == "127.0.0.1" {
                    attached.held.iter().any(|a| a == "127.0.0.1" || a == "::ffff:127.0.0.1")
                } else {
                    attached.held.iter().any(|a| a == "::1")
                };
                if exact {
                    return Some((entry.workspace_id.clone(), entry.app_root.clone()));
                }
                continue;
            }
            let Some(ref watch) = entry.server else {
                continue;
            };
            if !watch.running || entry.status.port != Some(port) {
                continue;
            }
            let held = watch.held.iter().any(|s| {
                s.port == port
                    && if host == "127.0.0.1" {
                        s.address == "127.0.0.1" || s.address == "::ffff:127.0.0.1"
                    } else {
                        s.address == "::1"
                    }
            });
            if held {
                return Some((entry.workspace_id.clone(), entry.app_root.clone()));
            }
        }
        None
    }

    /// Whether `origin` has been served by any workspace this session (until forgotten).
    pub fn is_app_origin(&self, origin: &str) -> bool {
        let Some((_, _, canonical)) = parse_origin(origin) else {
            return false;
        };
        let guard = self.lock_state();
        guard.served.values().any(|origins| origins.contains(&canonical))
    }

    /// Subscribes to origin changes; returns an unsubscribe closure.
    pub fn on_origins_changed(&self, listener: impl Fn() + Send + Sync + 'static) -> Box<dyn FnOnce() + Send> {
        let id = self.next_id();
        self.lock_state().origin_listeners.push((id, Arc::new(listener)));
        let inner = Arc::clone(&self.inner);
        Box::new(move || {
            inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .origin_listeners
                .retain(|(existing, _)| *existing != id);
        })
    }

    /// Subscribes to status snapshot emissions; returns an unsubscribe closure.
    pub fn on_status(&self, listener: impl Fn(DesignAppsSnapshot) + Send + Sync + 'static) -> Box<dyn FnOnce() + Send> {
        let id = self.next_id();
        self.lock_state().status_listeners.push((id, Arc::new(listener)));
        let inner = Arc::clone(&self.inner);
        Box::new(move || {
            inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .status_listeners
                .retain(|(existing, _)| *existing != id);
        })
    }

    // ── Core Internals ──────────────────────────────────────────────────────

    fn lock_state(&self) -> std::sync::MutexGuard<'_, InnerState> {
        self.inner.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn next_id(&self) -> u64 {
        let mut guard = self.lock_state();
        let id = guard.next_id;
        guard.next_id = guard.next_id.saturating_add(1);
        id
    }

    fn now(&self) -> u64 {
        self.inner.deps.timers.now_ms()
    }

    fn log_diag(&self, event: &str, detail: serde_json::Value) {
        if let Some(ref log) = self.inner.deps.log {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| log(event, detail))).ok();
        }
    }

    fn available(&self) -> bool {
        let platform = self.inner.deps.platform.as_deref().unwrap_or(current_platform());
        platform != "win32" && self.inner.deps.enabled.as_ref().is_none_or(|f| f())
    }

    async fn recovered(&self) -> bool {
        (self.inner.deps.recovery_ready)().await
    }

    fn refusal(
        &self,
        workspace_id: &str,
        app_root: &str,
        owner: Option<&Arc<dyn DesignAppConsentOwner>>,
        permission: WorkspacePermission,
    ) -> Option<DesignAppStatus> {
        if !self.available() {
            return Some(self.status_with(workspace_id, app_root, Some(DesignAppProblem::Unavailable)));
        }
        if !is_desktop_owner(owner.map(Arc::as_ref)) {
            return Some(self.status_with(workspace_id, app_root, Some(DesignAppProblem::DesktopOnly)));
        }
        if permission == WorkspacePermission::None || permission == WorkspacePermission::ReadOnly {
            return Some(self.status_with(workspace_id, app_root, Some(DesignAppProblem::NoAccess)));
        }
        None
    }

    fn ensure(&self, workspace_id: &str, app_root: &str) -> String {
        let key = key_of(workspace_id, app_root);
        let mut guard = self.lock_state();
        guard.entries.entry(key.clone()).or_insert_with(|| Entry {
            key: key.clone(),
            workspace_id: workspace_id.to_owned(),
            app_root: app_root.to_owned(),
            status: blank_design_app_status(workspace_id, app_root, None, DesignAppSource::Started, "App".to_owned()),
            meta: EntryMeta {
                framework: None,
                framework_label: "App".to_owned(),
                manager: None,
                script: None,
                started_by: None,
                mock: None,
            },
            queue_tail: None,
            attempt: None,
            server: None,
            attached: None,
            source: DesignAppSource::Started,
            url: None,
            last_choose: None,
            last_job_id: None,
            port: None,
            stops: 0,
        });
        key
    }

    fn status_with(&self, workspace_id: &str, app_root: &str, problem: Option<DesignAppProblem>) -> DesignAppStatus {
        let key = key_of(workspace_id, app_root);
        let mut status = self.lock_state().entries.get(&key).map(|e| e.status.clone()).unwrap_or_else(|| {
            blank_design_app_status(workspace_id, app_root, None, DesignAppSource::Started, "App".to_owned())
        });
        if let Some(p) = problem {
            status.problem = Some(p);
        }
        status
    }

    async fn after_queued(&self, key: &str) -> DesignAppStatus {
        let (prev, done_tx) = {
            let mut guard = self.lock_state();
            let (tx, rx) = oneshot::channel();
            let prev = guard.entries.get_mut(key).and_then(|e| e.queue_tail.replace(rx));
            (prev, tx)
        };
        let queue_guard = QueueReleaseGuard::new(done_tx);
        if let Some(rx) = prev {
            let _ = rx.await.ok();
        }
        let status = self
            .lock_state()
            .entries
            .get(key)
            .map(|e| e.status.clone())
            .unwrap_or_else(|| blank_design_app_status("", ".", None, DesignAppSource::Started, "App".to_owned()));
        queue_guard.release();
        status
    }

    fn begin<'a>(&'a self, key: &'a str, input: AttemptInput) -> BoxFuture<'a, DesignAppStatus> {
        Box::pin(async move {
            let (stops, prev, done_tx) = {
                let mut guard = self.lock_state();
                let (tx, rx) = oneshot::channel();
                let Some(entry) = guard.entries.get_mut(key) else {
                    return blank_design_app_status("", ".", None, DesignAppSource::Started, "App".to_owned());
                };
                let stops = entry.stops;
                let prev = entry.queue_tail.replace(rx);
                (stops, prev, tx)
            };
            let queue_guard = QueueReleaseGuard::new(done_tx);
            if let Some(rx) = prev {
                let _ = rx.await.ok();
            }

            enum Decision {
                AfterQueued,
                Immediate(Box<DesignAppStatus>),
                JoinPending(oneshot::Receiver<DesignAppStatus>),
                WaitThenChoose(oneshot::Receiver<DesignAppStatus>),
                ChooseOverRunning,
                Started(oneshot::Receiver<DesignAppStatus>),
            }

            let decision = {
                let mut guard = self.lock_state();
                let Some(entry) = guard.entries.get_mut(key) else {
                    drop(guard);
                    queue_guard.release();
                    return blank_design_app_status("", ".", None, DesignAppSource::Started, "App".to_owned());
                };
                if input.choose.is_some() && entry.stops != stops {
                    Decision::AfterQueued
                } else if entry.attached.is_some() {
                    let mut s = entry.status.clone();
                    if input.choose.is_some() {
                        s.problem = Some(DesignAppProblem::AlreadyRunning { started: None });
                    }
                    Decision::Immediate(Box::new(s))
                } else if let Some(ref mut pending) = entry.attempt {
                    let (tx, rx) = oneshot::channel();
                    if let Some(ref done) = pending.result {
                        let _ = tx.send(done.clone()).ok();
                    } else {
                        pending.waiters.push(tx);
                    }
                    if input.choose.is_some() { Decision::WaitThenChoose(rx) } else { Decision::JoinPending(rx) }
                } else if entry.server.as_ref().is_some_and(|w| w.running) {
                    if input.choose.is_some() {
                        Decision::ChooseOverRunning
                    } else {
                        Decision::Immediate(Box::new(entry.status.clone()))
                    }
                } else {
                    let attempt_id = self.inner.next_attempt_id.fetch_add(1, Ordering::Relaxed);
                    let controller = CancelToken::new();
                    let (tx, rx) = oneshot::channel();
                    entry.attempt = Some(Attempt {
                        id: attempt_id,
                        controller: controller.clone(),
                        job_id: None,
                        result: None,
                        waiters: vec![tx],
                    });
                    let srv = self.clone();
                    let key_owned = key.to_owned();
                    let input_owned = input.clone();
                    tokio::spawn(async move {
                        let status = srv.run_attempt(&key_owned, input_owned.clone(), attempt_id, controller).await;
                        let waiters = {
                            let mut g = srv.lock_state();
                            if let Some(e) = g.entries.get_mut(&key_owned) {
                                e.last_choose = if input_owned.choose.is_some()
                                    && status.phase != DesignAppPhase::Running
                                    && status.problem.is_some()
                                {
                                    input_owned.choose.clone()
                                } else {
                                    None
                                };
                                let ws = if let Some(ref mut att) = e.attempt
                                    && att.id == attempt_id
                                {
                                    att.result = Some(status.clone());
                                    std::mem::take(&mut att.waiters)
                                } else {
                                    Vec::new()
                                };
                                if e.attempt.as_ref().is_some_and(|a| a.id == attempt_id) {
                                    e.attempt = None;
                                }
                                ws
                            } else {
                                Vec::new()
                            }
                        };
                        srv.attempt_ended(&key_owned, &status);
                        for waiter in waiters {
                            let _ = waiter.send(status.clone()).ok();
                        }
                    });
                    Decision::Started(rx)
                }
            };
            // Release queue slot immediately after state transition!
            queue_guard.release();

            match decision {
                Decision::AfterQueued => self.after_queued(key).await,
                Decision::Immediate(status) => *status,
                Decision::JoinPending(rx) | Decision::Started(rx) => rx.await.unwrap_or_else(|_| {
                    self.lock_state().entries.get(key).map(|e| e.status.clone()).unwrap_or_else(|| {
                        blank_design_app_status("", ".", None, DesignAppSource::Started, "App".to_owned())
                    })
                }),
                Decision::WaitThenChoose(rx) => {
                    let _ = rx.await.ok();
                    let cur_stops = self.lock_state().entries.get(key).map_or(stops, |e| e.stops);
                    if cur_stops == stops { self.begin(key, input).await } else { self.after_queued(key).await }
                }
                Decision::ChooseOverRunning => self.choose_over_running(key, input).await,
            }
        })
    }

    async fn choose_over_running(&self, key: &str, mut input: AttemptInput) -> DesignAppStatus {
        let (ws_id, app_root, keep_port, stops_before) = {
            let guard = self.lock_state();
            let Some(e) = guard.entries.get(key) else {
                return blank_design_app_status("", ".", None, DesignAppSource::Started, "App".to_owned());
            };
            (e.workspace_id.clone(), e.app_root.clone(), e.port, e.stops)
        };
        let expected_stops = stops_before.saturating_add(1);
        let _ = self.stop(&ws_id, &app_root).await;
        let current_stops = self.lock_state().entries.get(key).map_or(expected_stops, |e| e.stops);
        if current_stops != expected_stops {
            return self.after_queued(key).await;
        }
        if input.keep_port.is_none() {
            input.keep_port = keep_port;
        }
        self.begin(key, input).await
    }

    async fn run_attempt(
        &self,
        key: &str,
        input: AttemptInput,
        attempt_id: u64,
        controller: CancelToken,
    ) -> DesignAppStatus {
        let caller_listener = input.signal.as_ref().and_then(|sig| {
            let ctrl = controller.clone();
            sig.on_abort(Box::new(move || ctrl.abort(Some(STOP_REASON)))).map(|id| (sig.clone(), id))
        });

        let (workspace_id, app_root) = {
            let mut guard = self.lock_state();
            let Some(entry) = guard.entries.get_mut(key) else {
                return blank_design_app_status("", ".", None, DesignAppSource::Started, "App".to_owned());
            };
            entry.meta.started_by = Some(input.by.as_str().to_owned());
            (entry.workspace_id.clone(), entry.app_root.clone())
        };

        let mut ctx = AttemptRunCtx {
            key,
            workspace_id: &workspace_id,
            app_root: &app_root,
            input: &input,
            attempt_id,
            signal: &controller,
            framework: None,
            manager: None,
            admission: None,
            gate_listener: None,
        };

        let outcome = self.run_attempt_body(&mut ctx).await;
        let framework = ctx.framework;
        let manager = ctx.manager;

        if let Some((sig, lid)) = caller_listener {
            sig.remove_listener(lid);
        }
        if let Some((sig, lid)) = ctx.gate_listener {
            sig.remove_listener(lid);
        }
        if let Some(adm) = ctx.admission {
            adm.release();
        }

        match outcome {
            Ok(status) => status,
            Err(err) => {
                // Cleanup any non-running server watch or running job spawned by this attempt.
                let (clear_watch, job_id) = {
                    let mut guard = self.lock_state();
                    let clear = guard.entries.get(key).and_then(|e| e.server.as_ref()).is_some_and(|w| !w.running);
                    let jid = guard
                        .entries
                        .get(key)
                        .and_then(|e| e.attempt.as_ref())
                        .filter(|a| a.id == attempt_id)
                        .and_then(|a| a.job_id.clone());
                    if let Some(ref id) = jid {
                        guard.job_waiters.remove(id);
                    }
                    (clear, jid)
                };
                if clear_watch {
                    self.clear_watch(key);
                }
                if let Some(ref jid) = job_id
                    && self.inner.deps.jobs.get_design(jid).is_some_and(|v| v.state == DesignJobState::Running)
                {
                    let _ = self.inner.deps.jobs.stop_design(jid).await;
                }
                match err {
                    AttemptErr::Aborted => {
                        let problem = if controller.reason().as_deref() == Some(GATE_REASON) {
                            let ws = (self.inner.deps.workspace)(workspace_id.clone()).await;
                            if runnable(ws.as_ref()).is_none() {
                                Some(DesignAppProblem::NoAccess)
                            } else {
                                Some(DesignAppProblem::Interrupted)
                            }
                        } else {
                            None
                        };
                        self.set_phase(key, DesignAppPhase::Stopped, StatusExtra { problem, ..StatusExtra::default() })
                    }
                    AttemptErr::End(end) => {
                        if let Some(out) = end.outcome
                            && let Some(fw) = framework
                        {
                            (self.inner.deps.report)(DesignAppReportEvent {
                                framework: fw,
                                manager,
                                outcome: out.to_owned(),
                            });
                        }
                        self.set_phase(
                            key,
                            end.phase,
                            StatusExtra {
                                problem: end.problem,
                                exit_code: end.exit_code,
                                signal: end.signal,
                                tail: end.tail,
                                ..StatusExtra::default()
                            },
                        )
                    }
                    AttemptErr::Unexpected(kind) => {
                        self.log_diag("design-app-start-failed", serde_json::json!({ "error": kind }));
                        self.set_phase(
                            key,
                            DesignAppPhase::Stopped,
                            StatusExtra::problem(DesignAppProblem::Unavailable),
                        )
                    }
                }
            }
        }
    }

    async fn run_attempt_body(&self, ctx: &mut AttemptRunCtx<'_>) -> Result<DesignAppStatus, AttemptErr> {
        let key = ctx.key;
        let workspace_id = ctx.workspace_id;
        let app_root = ctx.app_root;
        let input = ctx.input;
        let attempt_id = ctx.attempt_id;
        let signal = ctx.signal;

        let recovered = race_cancel(self.recovered(), signal).await.map_err(|_| AttemptErr::Aborted)?;
        if !recovered {
            return Err(AttemptErr::end(EndError::problem(DesignAppProblem::RecoveryFailed, None)));
        }
        let ws = race_cancel((self.inner.deps.workspace)(workspace_id.to_owned()), signal)
            .await
            .map_err(|_| AttemptErr::Aborted)?;
        let Some(workspace_path) = runnable(ws.as_ref()).map(ToOwned::to_owned) else {
            return Err(AttemptErr::end(EndError::problem(DesignAppProblem::NoAccess, None)));
        };
        let adm = self
            .inner
            .deps
            .gate
            .admit(workspace_id)
            .map_err(|_| AttemptErr::end(EndError::problem(DesignAppProblem::Interrupted, None)))?;
        let gate_sig = adm.signal.clone();
        let ctrl = signal.clone();
        if let Some(lid) = gate_sig.on_abort(Box::new(move || ctrl.abort(Some(GATE_REASON)))) {
            ctx.gate_listener = Some((gate_sig, lid));
        }
        ctx.admission = Some(adm);

        let mut install_done = false;
        let mut port = input.keep_port;
        let mut port_chosen = false;
        let mut retried = false;
        let mut choose_asked = false;
        let mut allowed = false;
        let mut shown: Option<(String, bool, String)> = None;
        let mut saved = false;

        loop {
            let cached = race_cancel(self.detect_for(workspace_id, &workspace_path), signal)
                .await
                .map_err(|_| AttemptErr::Aborted)?;
            let url_root = attach_roots(cached.config.as_ref()).into_iter().find(|r| r.root == app_root);
            {
                let mut guard = self.lock_state();
                if let Some(e) = guard.entries.get_mut(key) {
                    e.source = if url_root.is_some() { DesignAppSource::Attached } else { DesignAppSource::Started };
                }
            }
            if let Some(ur) = url_root {
                if input.choose.is_some() {
                    return Err(AttemptErr::end(EndError::problem(DesignAppProblem::NotWeb, None)));
                }
                return self
                    .run_attach(&AttachRunCtx {
                        key,
                        workspace_id,
                        app_root,
                        input,
                        url_root: &ur,
                        workspace_path: &workspace_path,
                        detection: &cached.detection,
                        signal,
                    })
                    .await;
            }

            let chosen_script = input.choose.as_ref().and_then(|c| c.script.as_deref());
            let Some(app) = self.resolve_app(&cached.detection, cached.config.as_ref(), app_root, chosen_script) else {
                return Err(AttemptErr::end(EndError::problem(DesignAppProblem::NotWeb, None)));
            };
            let Some(script_name) = app.script.clone() else {
                return Err(AttemptErr::end(EndError::problem(DesignAppProblem::NotWeb, None)));
            };
            ctx.framework = app.framework;
            let app_is_mock = is_mock_app(&app);
            {
                let mut guard = self.lock_state();
                if let Some(e) = guard.entries.get_mut(key) {
                    if let Some(fw) = app.framework {
                        e.meta.framework = Some(fw);
                    }
                    e.meta.framework_label = app_label(app.framework, app_is_mock);
                    e.meta.script = Some(script_name.clone());
                    if let Some(m) = app.package_manager.name {
                        e.meta.manager = Some(m);
                    }
                    if app_is_mock {
                        e.meta.mock = Some(true);
                    }
                }
            }

            let tc =
                race_cancel((self.inner.deps.toolchain)(app.clone()), signal).await.map_err(|_| AttemptErr::Aborted)?;
            let (node_path, mgr_name, mgr_path) = match tc {
                AppToolchain::Ok { node, manager_name, manager_path } => (node, manager_name, manager_path),
                AppToolchain::Err(p) => {
                    return Err(AttemptErr::end(EndError::problem(toolchain_to_design_problem(p), Some("failed"))));
                }
            };
            ctx.manager = Some(mgr_name);

            let surface = match race_cancel((self.inner.deps.fingerprint)(workspace_path.clone(), app.clone()), signal)
                .await
                .map_err(|_| AttemptErr::Aborted)?
            {
                LaunchSurfaceOutcome::Read(read) => *read,
                LaunchSurfaceOutcome::Problem(p) => {
                    return Err(AttemptErr::end(EndError::problem(
                        launch_surface_problem_to_design_app_problem(p),
                        None,
                    )));
                }
                LaunchSurfaceOutcome::Error(_) => {
                    return Err(AttemptErr::Unexpected("fingerprint-failed"));
                }
            };

            let install_record =
                race_cancel(self.inner.deps.records.install_of(workspace_id, &app.install_root), signal)
                    .await
                    .map_err(|_| AttemptErr::Aborted)?;
            let install_record_like = install_record.as_ref().map(|r| InstallRecordLike {
                state: r.state,
                manager: r.manager,
                lock_hash: r.lock_hash.clone(),
            });

            let decision = needs_install(&NeedsInstallInput {
                installed: app.installed,
                lockfile_levels_up: app.package_manager.lockfile_levels_up,
                record: install_record_like.as_ref(),
                lock_hash: &surface.lock_hash,
                manager: mgr_name,
                forced: input.install == Some(true) && !install_done,
            });
            if decision == InstallDecision::OutsideWorkspace {
                return Err(AttemptErr::end(EndError::problem(
                    DesignAppProblem::InstallOutsideWorkspace,
                    Some("failed"),
                )));
            }
            let will_install = decision == InstallDecision::Install;

            if let Some((shown_fp, install_shown, shown_script)) = shown.take() {
                let stored = race_cancel(
                    self.inner.deps.records.approve_shown(
                        workspace_id,
                        app_root,
                        shown_script,
                        install_shown,
                        shown_fp,
                        surface.fingerprint.clone(),
                    ),
                    signal,
                )
                .await
                .map_err(|_| AttemptErr::Aborted)?
                .map_err(|_| AttemptErr::Unexpected("records-write-failed"))?;
                if stored && input.choose.is_some() {
                    choose_asked = true;
                }
            }

            let consent_rec = race_cancel(self.inner.deps.records.consent_of(workspace_id, app_root), signal)
                .await
                .map_err(|_| AttemptErr::Aborted)?;

            let reason = if input.choose.is_some() && !choose_asked {
                Some("choose")
            } else if let Some(ref c) = consent_rec {
                if c.fingerprint != surface.fingerprint {
                    Some("changed")
                } else if will_install && !c.install_shown {
                    Some("install")
                } else {
                    None
                }
            } else if allowed {
                Some("changed")
            } else {
                Some("first")
            };

            if let Some(reason) = reason {
                let install_cmd_str = if will_install {
                    install_command(&app.package_manager).ok().map(|c| {
                        let mut parts = vec![c.command.as_str().to_owned()];
                        parts.extend(c.args);
                        parts.join(" ")
                    })
                } else {
                    None
                };
                let card = LaunchConsentCard {
                    chat_id: input.chat_id.clone(),
                    workspace_id: workspace_id.to_owned(),
                    app_root: app_root.to_owned(),
                    package_name: surface.package_name.clone(),
                    framework_label: app_label(app.framework, app_is_mock),
                    reason: reason.to_owned(),
                    run_command: surface.surface.run_argv.join(" "),
                    install_command: install_cmd_str,
                    scripts: surface
                        .scripts
                        .iter()
                        .map(|s| ConsentScriptEntry { name: s.name.clone(), text: s.text.clone() })
                        .collect(),
                    launch_files: surface.launch_files.clone(),
                    saves_choice: input.choose.is_some(),
                };
                if input.by == ActionActor::Person {
                    self.inner.deps.consent.forget_decline(key);
                }
                self.set_phase(key, DesignAppPhase::Consent, StatusExtra::default());
                let answer = self
                    .inner
                    .deps
                    .consent
                    .request(ConsentRequestInput {
                        key: key.to_owned(),
                        by: input.by.to_consent_by(),
                        request: ConsentCard::Launch(card),
                        owner: input.owner.clone(),
                        signal: Some(signal.to_abort_signal()),
                    })
                    .await;
                if signal.is_aborted() {
                    return Err(AttemptErr::Aborted);
                }
                if answer != DesignAppConsentResult::Allow {
                    return Err(AttemptErr::end(EndError::problem(
                        match answer {
                            DesignAppConsentResult::Decline => DesignAppProblem::ConsentDeclined,
                            DesignAppConsentResult::Unanswered => DesignAppProblem::ConsentUnanswered,
                            _ => DesignAppProblem::ConsentUnavailable,
                        },
                        None,
                    )));
                }
                shown = Some((surface.fingerprint.clone(), will_install, script_name.clone()));
                allowed = true;
                continue;
            }

            let current_ws = race_cancel((self.inner.deps.workspace)(workspace_id.to_owned()), signal)
                .await
                .map_err(|_| AttemptErr::Aborted)?;
            let Some(cur_path) = runnable(current_ws.as_ref()) else {
                return Err(AttemptErr::end(EndError::problem(DesignAppProblem::NoAccess, None)));
            };
            if cur_path != workspace_path {
                return Err(AttemptErr::end(EndError::problem(DesignAppProblem::Interrupted, None)));
            }

            if input.choose.is_some() && !saved {
                let save_res = race_cancel(
                    (self.inner.deps.save_config_app)(
                        workspace_path.clone(),
                        app_root.to_owned(),
                        script_name.clone(),
                        Some(signal.clone()),
                    ),
                    signal,
                )
                .await
                .map_err(|_| AttemptErr::Aborted)?;
                match save_res {
                    Ok(SaveCanvasConfigOutcome::Saved) => {
                        saved = true;
                    }
                    Ok(SaveCanvasConfigOutcome::UnknownVersion) => {
                        self.log_diag(
                            "design-app-choice-not-saved",
                            serde_json::json!({ "outcome": "unknown-version" }),
                        );
                        return Err(AttemptErr::end(EndError::problem(DesignAppProblem::ChoiceNotSaved, None)));
                    }
                    Err(_) => {
                        self.log_diag("design-app-choice-not-saved", serde_json::json!({ "outcome": "failed" }));
                        return Err(AttemptErr::end(EndError::problem(DesignAppProblem::ChoiceNotSaved, None)));
                    }
                }
            }

            let (base_env, provider_keys) = (self.inner.deps.launch_env)();
            let bin_dirs = vec![
                Path::new(&node_path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
                Path::new(&mgr_path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            ];
            let platform = self.inner.deps.platform.clone().unwrap_or_else(|| current_platform().to_owned());
            let plan_opts = LaunchPlanOptions {
                bin_dirs,
                provider_keys: provider_keys.into_iter().collect(),
                platform: Some(platform),
            };

            if will_install {
                race_cancel(
                    self.inner.deps.records.mark_install(
                        workspace_id,
                        &app.install_root,
                        InstallRecordState::Started,
                        mgr_name,
                        surface.lock_hash.clone(),
                    ),
                    signal,
                )
                .await
                .map_err(|_| AttemptErr::Aborted)?
                .map_err(|_| AttemptErr::Unexpected("records-write-failed"))?;

                let unchanged = race_cancel((self.inner.deps.dirs_unchanged)(surface.dirs.clone()), signal)
                    .await
                    .map_err(|_| AttemptErr::Aborted)?;
                if !unchanged {
                    return Err(AttemptErr::end(EndError::problem(DesignAppProblem::Interrupted, None)));
                }
                self.set_phase(key, DesignAppPhase::Installing, StatusExtra::default());
                let cmd = install_command(&app.package_manager)
                    .map_err(|_| AttemptErr::Unexpected("install-command-failed"))?;
                let mut disp = vec![cmd.command.as_str().to_owned()];
                disp.extend(cmd.args.clone());
                let job = self.spawn_job(
                    key,
                    attempt_id,
                    StartDesignJobInput {
                        workspace_id: workspace_id.to_owned(),
                        app_root: app_root.to_owned(),
                        cwd: surface.dirs.install.to_string_lossy().into_owned(),
                        file: mgr_path.clone(),
                        args: cmd.args,
                        display: disp.join(" "),
                        description: "Install the app's dependencies".to_owned(),
                        env: launch_environment(&base_env, &plan_opts),
                    },
                )?;
                let ended = self.wait_install(&job.id, signal).await?;
                if ended.state != DesignJobState::Exited || ended.exit_code != Some(0) {
                    let tail = last_lines(&self.inner.deps.jobs.design_tail(&job.id), TAIL_LINES, TAIL_CHARS);
                    return Err(AttemptErr::end(EndError::problem(
                        DesignAppProblem::InstallFailed { exit_code: ended.exit_code, tail },
                        Some("failed"),
                    )));
                }
                let mut lock_hash = surface.lock_hash.clone();
                let after =
                    race_cancel(self.read_surface(workspace_id, app_root, &workspace_path, chosen_script), signal)
                        .await
                        .map_err(|_| AttemptErr::Aborted)?;
                if let Some(after) = after {
                    lock_hash = after.lock_hash.clone();
                    if let Some(ref c) = consent_rec
                        && c.fingerprint == surface.fingerprint
                        && install_only_added_lockfile(&surface.surface, &after.surface)
                    {
                        let _ = race_cancel(
                            self.inner.deps.records.approve_shown(
                                workspace_id,
                                app_root,
                                c.script.clone(),
                                c.install_shown,
                                after.fingerprint.clone(),
                                after.fingerprint.clone(),
                            ),
                            signal,
                        )
                        .await
                        .map_err(|_| AttemptErr::Aborted)?
                        .map_err(|_| AttemptErr::Unexpected("records-write-failed"))?;
                    }
                }
                race_cancel(
                    self.inner.deps.records.mark_install(
                        workspace_id,
                        &app.install_root,
                        InstallRecordState::Done,
                        mgr_name,
                        lock_hash,
                    ),
                    signal,
                )
                .await
                .map_err(|_| AttemptErr::Aborted)?
                .map_err(|_| AttemptErr::Unexpected("records-write-failed"))?;
                install_done = true;
                continue;
            }

            if port.is_none() || !port_chosen {
                let sticky = match port {
                    Some(p) => Some(p),
                    None => race_cancel(self.inner.deps.records.port_of(workspace_id, app_root), signal)
                        .await
                        .map_err(|_| AttemptErr::Aborted)?,
                };
                let chosen_p = race_cancel((self.inner.deps.choose_port)(sticky, default_port(app.framework)), signal)
                    .await
                    .map_err(|_| AttemptErr::Aborted)?
                    .map_err(|_| AttemptErr::Unexpected("choose-port-failed"))?;
                port = Some(chosen_p);
                port_chosen = true;
            }
            let planned_port = port.unwrap_or(5173);
            let mut scripts_map = BTreeMap::new();
            let app_script_key = format!("app:{script_name}");
            if let Some(Some(script_text)) = surface.surface.scripts.get(&app_script_key) {
                scripts_map.insert(script_name.clone(), script_text.clone());
            }
            let plan = launch_plan(&app, &scripts_map, planned_port, &base_env, &plan_opts)
                .map_err(|_| AttemptErr::Unexpected("launch-plan-failed"))?;

            let unchanged = race_cancel((self.inner.deps.dirs_unchanged)(surface.dirs.clone()), signal)
                .await
                .map_err(|_| AttemptErr::Aborted)?;
            if !unchanged {
                return Err(AttemptErr::end(EndError::problem(DesignAppProblem::Interrupted, None)));
            }
            self.set_phase(key, DesignAppPhase::Starting, StatusExtra::default());
            let job = self.spawn_job(
                key,
                attempt_id,
                StartDesignJobInput {
                    workspace_id: workspace_id.to_owned(),
                    app_root: app_root.to_owned(),
                    cwd: surface.dirs.app.to_string_lossy().into_owned(),
                    file: mgr_path.clone(),
                    args: plan.run.args,
                    display: surface.surface.run_argv.join(" "),
                    description: "Run the app's dev server".to_owned(),
                    env: plan.env,
                },
            )?;
            let outcome = self.watch_start(key, &job.id, planned_port, &workspace_path, signal).await?;
            match outcome {
                StartOutcome::Ready(ready_p) => {
                    {
                        let mut guard = self.lock_state();
                        if let Some(e) = guard.entries.get_mut(key) {
                            e.port = Some(ready_p);
                        }
                    }
                    if let Some(adm) = ctx.admission.take() {
                        adm.release();
                    }
                    if self.inner.deps.records.set_port(workspace_id, app_root, ready_p).await.is_err() {
                        self.log_diag(
                            "design-app-set-port-failed",
                            serde_json::json!({
                                "error": "records-write-failed",
                            }),
                        );
                    }
                    let watch_held = {
                        let guard = self.lock_state();
                        guard.entries.get(key).and_then(|e| {
                            e.server
                                .as_ref()
                                .and_then(|w| if w.job_id == job.id && w.running { Some(w.held.clone()) } else { None })
                        })
                    };
                    let Some(held) = watch_held else {
                        // Drop the lock before falling back to `status_with` (which re-acquires `state`).
                        let existing = self.lock_state().entries.get(key).map(|e| e.status.clone());
                        return Ok(existing.unwrap_or_else(|| self.status_with(workspace_id, app_root, None)));
                    };
                    self.serve(workspace_id, ready_p, &held);
                    let status = self.set_phase(
                        key,
                        DesignAppPhase::Running,
                        StatusExtra {
                            origin: Some(format!("http://127.0.0.1:{ready_p}")),
                            port: Some(ready_p),
                            ..StatusExtra::default()
                        },
                    );
                    self.origins_changed();
                    if let Some(fw) = ctx.framework {
                        (self.inner.deps.report)(DesignAppReportEvent {
                            framework: fw,
                            manager: ctx.manager,
                            outcome: "running".to_owned(),
                        });
                    }
                    return Ok(status);
                }
                StartOutcome::Problem(problem) => {
                    let _ = self.inner.deps.jobs.stop_design(&job.id).await;
                    self.clear_watch(key);
                    return Err(AttemptErr::end(EndError::problem(problem, Some("failed"))));
                }
                StartOutcome::Exited(view) => {
                    self.clear_watch(key);
                    let tail = last_lines(&self.inner.deps.jobs.design_tail(&job.id), TAIL_LINES, TAIL_CHARS);
                    if !retried && view.state != DesignJobState::Stopped && is_address_in_use(&tail) {
                        retried = true;
                        let new_port = race_cancel((self.inner.deps.os_port)(), signal)
                            .await
                            .map_err(|_| AttemptErr::Aborted)?
                            .map_err(|_| AttemptErr::Unexpected("os-port-failed"))?;
                        port = Some(new_port);
                        continue;
                    }
                    if view.state == DesignJobState::Stopped {
                        return Err(AttemptErr::end(EndError {
                            problem: None,
                            outcome: None,
                            phase: DesignAppPhase::Stopped,
                            exit_code: None,
                            signal: None,
                            tail: None,
                        }));
                    }
                    return Err(AttemptErr::end(EndError {
                        problem: None,
                        outcome: Some("crashed"),
                        phase: DesignAppPhase::Crashed,
                        exit_code: Some(view.exit_code),
                        signal: view.signal,
                        tail: Some(tail),
                    }));
                }
            }
        }
    }

    async fn run_attach(&self, ctx: &AttachRunCtx<'_>) -> Result<DesignAppStatus, AttemptErr> {
        let key = ctx.key;
        let workspace_id = ctx.workspace_id;
        let app_root = ctx.app_root;
        let input = ctx.input;
        let url_root = ctx.url_root;
        let workspace_path = ctx.workspace_path;
        let detection = ctx.detection;
        let signal = ctx.signal;

        {
            let mut guard = self.lock_state();
            if let Some(e) = guard.entries.get_mut(key) {
                e.url = url_root.url.clone();
            }
        }
        let parsed_port = match url_root.url.as_deref().and_then(parse_attach_url) {
            Some(ParsedAttachUrl { port, .. }) => port,
            None => {
                return Err(AttemptErr::end(EndError::problem(DesignAppProblem::AttachUrlInvalid, None)));
            }
        };
        let config_url = url_root.url.clone().unwrap_or_default();
        let Some(ref attach) = self.inner.deps.attach else {
            return Err(AttemptErr::end(EndError::problem(DesignAppProblem::Unavailable, None)));
        };

        let mut shown: Option<AttachFound> = None;
        let mut cards: usize = 0;

        loop {
            let check =
                race_cancel(attach.check(workspace_path.to_owned(), app_root.to_owned(), parsed_port, None), signal)
                    .await
                    .map_err(|_| AttemptErr::Aborted)?;
            let found = AttachFound::from_check(check).map_err(|p| AttemptErr::end(EndError::problem(p, None)))?;

            let workspace_real = race_cancel(attach.realpath(workspace_path.to_owned()), signal)
                .await
                .map_err(|_| AttemptErr::Aborted)?
                .map_err(|_| AttemptErr::Unexpected("attach-realpath-failed"))?;

            if let Some(prev) = shown.take() {
                let same = found.pid == prev.pid
                    && found.process_name == prev.process_name
                    && found.folder == prev.folder
                    && found.origin == prev.origin;
                if same {
                    race_cancel(
                        self.inner.deps.records.approve_attach(
                            workspace_id,
                            app_root,
                            found.origin.clone(),
                            config_url.clone(),
                            workspace_real,
                        ),
                        signal,
                    )
                    .await
                    .map_err(|_| AttemptErr::Aborted)?
                    .map_err(|_| AttemptErr::Unexpected("records-write-failed"))?;
                    return self.register_checked(key, workspace_id, &found, workspace_path, input.by, detection).await;
                }
                if cards >= ATTACH_CARDS {
                    return Err(AttemptErr::end(EndError::problem(DesignAppProblem::AttachUnreachable, None)));
                }
            } else {
                let record = race_cancel(self.inner.deps.records.attach_of(workspace_id, app_root), signal)
                    .await
                    .map_err(|_| AttemptErr::Aborted)?;
                if let Some(rec) = record
                    && rec.origin == found.origin
                    && rec.config_url == config_url
                    && rec.workspace_real == workspace_real
                {
                    return self.register_checked(key, workspace_id, &found, workspace_path, input.by, detection).await;
                }
            }

            let card = AttachConsentCard {
                chat_id: input.chat_id.clone(),
                workspace_id: workspace_id.to_owned(),
                app_root: app_root.to_owned(),
                url: found.origin.clone(),
                config_url: config_url.clone(),
                process_name: found.process_name.clone(),
                folder: found.folder.clone(),
            };
            let consent_key = attach_consent_key(workspace_id, app_root);
            if input.by == ActionActor::Person {
                self.inner.deps.consent.forget_decline(&consent_key);
            }
            self.set_phase(key, DesignAppPhase::Consent, StatusExtra::default());
            let answer = self
                .inner
                .deps
                .consent
                .request(ConsentRequestInput {
                    key: consent_key,
                    by: input.by.to_consent_by(),
                    request: ConsentCard::Attach(card),
                    owner: input.owner.clone(),
                    signal: Some(signal.to_abort_signal()),
                })
                .await;
            if signal.is_aborted() {
                return Err(AttemptErr::Aborted);
            }
            if answer != DesignAppConsentResult::Allow {
                return Err(AttemptErr::end(EndError::problem(
                    match answer {
                        DesignAppConsentResult::Decline => DesignAppProblem::ConsentDeclined,
                        DesignAppConsentResult::Unanswered => DesignAppProblem::ConsentUnanswered,
                        _ => DesignAppProblem::ConsentUnavailable,
                    },
                    None,
                )));
            }
            shown = Some(found);
            cards += 1;
        }
    }

    async fn register_checked(
        &self,
        key: &str,
        workspace_id: &str,
        found: &AttachFound,
        workspace_path: &str,
        by: ActionActor,
        detection: &WebAppDetection,
    ) -> Result<DesignAppStatus, AttemptErr> {
        let current = (self.inner.deps.workspace)(workspace_id.to_owned()).await;
        let Some(cur_path) = runnable(current.as_ref()) else {
            return Err(AttemptErr::end(EndError::problem(DesignAppProblem::NoAccess, None)));
        };
        if cur_path != workspace_path {
            return Err(AttemptErr::end(EndError::problem(DesignAppProblem::Interrupted, None)));
        }
        Ok(self.register(key, found, workspace_path, by, detection))
    }

    fn register(
        &self,
        key: &str,
        found: &AttachFound,
        workspace_path: &str,
        by: ActionActor,
        detection: &WebAppDetection,
    ) -> DesignAppStatus {
        let port = Url::parse(&found.origin).ok().and_then(|u| u.port()).unwrap_or(0);
        let watch_gen = self.next_id();
        let (ws_id, held_clone) = {
            let mut guard = self.lock_state();
            let Some(entry) = guard.entries.get_mut(key) else {
                return blank_design_app_status("", ".", None, DesignAppSource::Attached, "App".to_owned());
            };
            let app = detection.apps.iter().find(|c| c.root == entry.app_root && c.kind == AppKind::Web);
            entry.meta = EntryMeta {
                framework: app.and_then(|a| a.framework),
                framework_label: app_label(app.and_then(|a| a.framework), app.is_some_and(is_mock_app)),
                manager: None,
                script: None,
                started_by: Some(by.as_str().to_owned()),
                mock: None,
            };
            entry.source = DesignAppSource::Attached;
            entry.attached = Some(AttachWatch {
                watch_gen,
                pid: found.pid,
                ppid: found.ppid,
                ident: found.ident.clone(),
                port,
                origin: found.origin.clone(),
                held: found.held.clone(),
                workspace_path: workspace_path.to_owned(),
                failed_looks: 0,
                lost_ticks: 0,
                lost: false,
            });
            (entry.workspace_id.clone(), found.held.clone())
        };
        self.serve_attached(&ws_id, port, &held_clone);
        let status = self.set_phase(
            key,
            DesignAppPhase::Running,
            StatusExtra { origin: Some(found.origin.clone()), port: Some(port), ..StatusExtra::default() },
        );
        self.origins_changed();
        self.ensure_poller();
        status
    }

    fn detach(&self, key: &str, problem: Option<DesignAppProblem>, quiet: bool) {
        self.detach_matching(key, None, problem, quiet);
    }

    fn detach_if(&self, key: &str, expected_gen: u64, problem: Option<DesignAppProblem>, quiet: bool) {
        self.detach_matching(key, Some(expected_gen), problem, quiet);
    }

    fn detach_matching(&self, key: &str, expected_gen: Option<u64>, problem: Option<DesignAppProblem>, quiet: bool) {
        let had = {
            let mut guard = self.lock_state();
            if let Some(entry) = guard.entries.get_mut(key) {
                let matches = entry.attached.as_ref().is_some_and(|a| expected_gen.is_none_or(|g| a.watch_gen == g));
                if matches { entry.attached.take().is_some() } else { false }
            } else {
                false
            }
        };
        if !had {
            return;
        }
        self.stop_poller_if_idle();
        if quiet {
            return;
        }
        self.set_phase(key, DesignAppPhase::Stopped, StatusExtra { problem, ..StatusExtra::default() });
        self.origins_changed();
    }

    fn spawn_job(&self, key: &str, attempt_id: u64, input: StartDesignJobInput) -> Result<DesignJobView, AttemptErr> {
        let job = self.inner.deps.jobs.start_design(input).map_err(|e| match e {
            StartDesignJobError::JobLimit => {
                AttemptErr::end(EndError::problem(DesignAppProblem::JobLimit, Some("failed")))
            }
            StartDesignJobError::Failed(_) => AttemptErr::Unexpected("spawn-failed"),
        })?;
        let mut guard = self.lock_state();
        if let Some(e) = guard.entries.get_mut(key) {
            if let Some(ref mut att) = e.attempt
                && att.id == attempt_id
            {
                att.job_id = Some(job.id.clone());
            }
            e.last_job_id = Some(job.id.clone());
        }
        Ok(job)
    }

    async fn wait_install(&self, job_id: &str, signal: &CancelToken) -> Result<DesignJobView, AttemptErr> {
        if let Some(view) = self.inner.deps.jobs.get_design(job_id)
            && view.state != DesignJobState::Running
        {
            return Ok(view);
        }
        let (tx, rx) = oneshot::channel();
        let (timeout_tx, timeout_rx) = oneshot::channel::<()>();
        let timer_handle = self.inner.deps.timers.set(
            self.inner.deps.limits.install_timeout_ms,
            Box::new(move || {
                let _ = timeout_tx.send(()).ok();
            }),
        );
        self.lock_state().job_waiters.insert(job_id.to_owned(), tx);
        // Re-check after registering waiter in case exit raced synchronously.
        if let Some(view) = self.inner.deps.jobs.get_design(job_id)
            && view.state != DesignJobState::Running
        {
            self.lock_state().job_waiters.remove(job_id);
            self.inner.deps.timers.clear(timer_handle);
            return Ok(view);
        }

        let res = tokio::select! {
            biased;
            () = signal.cancelled() => Err(AttemptErr::Aborted),
            _ = timeout_rx => {
                self.lock_state().job_waiters.remove(job_id);
                let _ = self.inner.deps.jobs.stop_design(job_id).await;
                Err(AttemptErr::end(EndError::problem(DesignAppProblem::InstallTimeout, Some("failed"))))
            }
            view = rx => {
                match view {
                    Ok(v) => Ok(v),
                    Err(_) => Err(AttemptErr::Aborted),
                }
            }
        };
        self.lock_state().job_waiters.remove(job_id);
        self.inner.deps.timers.clear(timer_handle);
        res
    }

    async fn watch_start(
        &self,
        key: &str,
        job_id: &str,
        planned: u16,
        workspace_path: &str,
        signal: &CancelToken,
    ) -> Result<StartOutcome, AttemptErr> {
        let (tx, rx) = oneshot::channel();
        let watch_gen = self.next_id();
        let srv_cap = self.clone();
        let key_cap = key.to_owned();
        let job_cap = job_id.to_owned();
        let cap_timer = self.inner.deps.timers.set(
            self.inner.deps.limits.ready_cap_ms,
            Box::new(move || srv_cap.fire_not_ready(&key_cap, &job_cap, watch_gen)),
        );
        let srv_idle = self.clone();
        let key_idle = key.to_owned();
        let job_idle = job_id.to_owned();
        let idle_timer = self.inner.deps.timers.set(
            self.inner.deps.limits.ready_idle_ms,
            Box::new(move || srv_idle.fire_not_ready(&key_idle, &job_idle, watch_gen)),
        );

        {
            let mut guard = self.lock_state();
            if let Some(entry) = guard.entries.get_mut(key) {
                entry.server = Some(ServerWatch {
                    watch_gen,
                    job_id: job_id.to_owned(),
                    planned,
                    workspace_path: workspace_path.to_owned(),
                    running: false,
                    stopping: false,
                    failed_reads: 0,
                    output_bytes: 0,
                    held: Vec::new(),
                    idle_timer: Some(idle_timer),
                    cap_timer: Some(cap_timer),
                    settle_tx: Some(tx),
                });
            }
        }
        self.ensure_poller();

        if let Some(view) = self.inner.deps.jobs.get_design(job_id)
            && view.state != DesignJobState::Running
        {
            self.settle_watch_if(key, job_id, watch_gen, StartOutcome::Exited(view));
        }

        tokio::select! {
            biased;
            () = signal.cancelled() => {
                self.stop_watch_timers_if(key, job_id, watch_gen);
                Err(AttemptErr::Aborted)
            }
            outcome = rx => {
                self.stop_watch_timers_if(key, job_id, watch_gen);
                outcome.map_err(|_| AttemptErr::Aborted)
            }
        }
    }

    fn fire_not_ready(&self, key: &str, job_id: &str, watch_gen: u64) {
        let still_same = self
            .lock_state()
            .entries
            .get(key)
            .and_then(|e| e.server.as_ref())
            .is_some_and(|w| w.job_id == job_id && w.watch_gen == watch_gen);
        if !still_same {
            return;
        }
        let tail = last_lines(&self.inner.deps.jobs.design_tail(job_id), TAIL_LINES, TAIL_CHARS);
        self.settle_watch_if(key, job_id, watch_gen, StartOutcome::Problem(DesignAppProblem::NotReady { tail }));
    }

    fn settle_watch_if(&self, key: &str, job_id: &str, watch_gen: u64, outcome: StartOutcome) {
        let (tx, timers) = {
            let mut guard = self.lock_state();
            if let Some(entry) = guard.entries.get_mut(key)
                && let Some(ref mut watch) = entry.server
                && watch.job_id == job_id
                && watch.watch_gen == watch_gen
            {
                let tx = watch.settle_tx.take();
                let t = (watch.idle_timer.take(), watch.cap_timer.take());
                (tx, t)
            } else {
                (None, (None, None))
            }
        };
        if let Some(h) = timers.0 {
            self.inner.deps.timers.clear(h);
        }
        if let Some(h) = timers.1 {
            self.inner.deps.timers.clear(h);
        }
        if let Some(tx) = tx {
            let _ = tx.send(outcome).ok();
        }
    }

    fn stop_watch_timers_if(&self, key: &str, job_id: &str, watch_gen: u64) {
        let timers = {
            let mut guard = self.lock_state();
            if let Some(entry) = guard.entries.get_mut(key)
                && let Some(ref mut watch) = entry.server
                && watch.job_id == job_id
                && watch.watch_gen == watch_gen
            {
                watch.settle_tx = None;
                (watch.idle_timer.take(), watch.cap_timer.take())
            } else {
                (None, None)
            }
        };
        if let Some(h) = timers.0 {
            self.inner.deps.timers.clear(h);
        }
        if let Some(h) = timers.1 {
            self.inner.deps.timers.clear(h);
        }
    }

    fn note_output(&self, key: &str, job_id: &str, watch_gen: u64, output_bytes: usize) {
        let rearm = {
            let mut guard = self.lock_state();
            let Some(entry) = guard.entries.get_mut(key) else {
                return;
            };
            let Some(ref mut watch) = entry.server else {
                return;
            };
            if watch.job_id != job_id
                || watch.watch_gen != watch_gen
                || watch.running
                || watch.output_bytes == output_bytes
            {
                return;
            }
            watch.output_bytes = output_bytes;
            if watch.settle_tx.is_some() {
                let old = watch.idle_timer.take();
                Some(old)
            } else {
                None
            }
        };
        if let Some(old) = rearm {
            if let Some(h) = old {
                self.inner.deps.timers.clear(h);
            }
            let srv = self.clone();
            let k = key.to_owned();
            let jid = job_id.to_owned();
            let new_timer = self
                .inner
                .deps
                .timers
                .set(self.inner.deps.limits.ready_idle_ms, Box::new(move || srv.fire_not_ready(&k, &jid, watch_gen)));
            let mut guard = self.lock_state();
            if let Some(e) = guard.entries.get_mut(key)
                && let Some(ref mut w) = e.server
                && w.job_id == job_id
                && w.watch_gen == watch_gen
                && w.settle_tx.is_some()
            {
                w.idle_timer = Some(new_timer);
            } else {
                drop(guard);
                self.inner.deps.timers.clear(new_timer);
            }
        }
    }

    fn job_changed(&self, view: DesignJobView) {
        if view.state != DesignJobState::Running
            && let Some(tx) = self.lock_state().job_waiters.remove(&view.id)
        {
            let _ = tx.send(view.clone()).ok();
        }
        let found = {
            let guard = self.lock_state();
            guard
                .entries
                .values()
                .find(|e| e.server.as_ref().is_some_and(|w| w.job_id == view.id))
                .and_then(|e| e.server.as_ref().map(|s| (e.key.clone(), s.watch_gen, s.running, s.stopping)))
        };
        let Some((key, watch_gen, running, stopping)) = found else {
            return;
        };
        if view.state == DesignJobState::Running {
            self.note_output(&key, &view.id, watch_gen, view.output_bytes);
            return;
        }
        if !running {
            let job_id = view.id.clone();
            self.settle_watch_if(&key, &job_id, watch_gen, StartOutcome::Exited(view));
            return;
        }
        if stopping {
            return;
        }
        let tail = last_lines(&self.inner.deps.jobs.design_tail(&view.id), TAIL_LINES, TAIL_CHARS);
        if !self.clear_watch_if(&key, &view.id, watch_gen) {
            return;
        }
        if view.state == DesignJobState::Stopped {
            self.set_phase(&key, DesignAppPhase::Stopped, StatusExtra::default());
        } else {
            self.set_phase(
                &key,
                DesignAppPhase::Crashed,
                StatusExtra {
                    exit_code: Some(view.exit_code),
                    signal: view.signal,
                    tail: Some(tail),
                    ..StatusExtra::default()
                },
            );
        }
        self.origins_changed();
    }

    async fn halt(&self, key: &str, problem: Option<DesignAppProblem>, quiet: bool) {
        self.halt_matching(key, None, problem, quiet).await;
    }

    async fn halt_if_server(
        &self,
        key: &str,
        expected_job_id: &str,
        expected_gen: u64,
        problem: Option<DesignAppProblem>,
        quiet: bool,
    ) {
        self.halt_matching(key, Some((expected_job_id, expected_gen)), problem, quiet).await;
    }

    async fn halt_matching(
        &self,
        key: &str,
        expected_server: Option<(&str, u64)>,
        problem: Option<DesignAppProblem>,
        quiet: bool,
    ) {
        if expected_server.is_none() {
            let attempt_wait = {
                let mut guard = self.lock_state();
                guard.entries.get_mut(key).and_then(|e| {
                    e.attempt.as_mut().map(|att| {
                        let ctrl = att.controller.clone();
                        let (tx, rx) = oneshot::channel();
                        if let Some(ref done) = att.result {
                            let _ = tx.send(done.clone()).ok();
                        } else {
                            att.waiters.push(tx);
                        }
                        (ctrl, rx)
                    })
                })
            };
            if let Some((ctrl, rx)) = attempt_wait {
                ctrl.abort(Some(STOP_REASON));
                let _ = rx.await.ok();
            }
            let has_attached = self.lock_state().entries.get(key).is_some_and(|e| e.attached.is_some());
            if has_attached {
                self.detach(key, problem, quiet);
                return;
            }
        }
        let job_info = {
            let mut guard = self.lock_state();
            guard.entries.get_mut(key).and_then(|e| {
                e.server.as_mut().and_then(|w| {
                    if let Some((exp_job, exp_gen)) = expected_server
                        && (w.job_id != exp_job || w.watch_gen != exp_gen)
                    {
                        return None;
                    }
                    w.stopping = true;
                    Some((w.job_id.clone(), w.watch_gen, w.running))
                })
            })
        };
        let Some((job_id, watch_gen, was_running)) = job_info else {
            return;
        };
        let mut reset_guard =
            StoppingResetGuard::new(Arc::clone(&self.inner), key.to_owned(), job_id.clone(), watch_gen);
        let _ = self.inner.deps.jobs.stop_design(&job_id).await;
        reset_guard.disarm();
        if !self.clear_watch_if(key, &job_id, watch_gen) {
            return;
        }
        if !quiet {
            self.set_phase(key, DesignAppPhase::Stopped, StatusExtra { problem, ..StatusExtra::default() });
            if was_running {
                self.origins_changed();
            }
        }
    }

    fn clear_watch(&self, key: &str) {
        let timers = {
            let mut guard = self.lock_state();
            guard.entries.get_mut(key).and_then(|e| e.server.take()).map(|w| (w.idle_timer, w.cap_timer))
        };
        if let Some((idle, cap)) = timers {
            if let Some(h) = idle {
                self.inner.deps.timers.clear(h);
            }
            if let Some(h) = cap {
                self.inner.deps.timers.clear(h);
            }
            self.stop_poller_if_idle();
        }
    }

    fn clear_watch_if(&self, key: &str, job_id: &str, watch_gen: u64) -> bool {
        let timers = {
            let mut guard = self.lock_state();
            guard.entries.get_mut(key).and_then(|e| {
                let matches = e.server.as_ref().is_some_and(|w| w.job_id == job_id && w.watch_gen == watch_gen);
                if matches { e.server.take().map(|w| (w.idle_timer, w.cap_timer)) } else { None }
            })
        };
        if let Some((idle, cap)) = timers {
            if let Some(h) = idle {
                self.inner.deps.timers.clear(h);
            }
            if let Some(h) = cap {
                self.inner.deps.timers.clear(h);
            }
            self.stop_poller_if_idle();
            true
        } else {
            false
        }
    }

    fn stop_poller_if_idle(&self) {
        let timer = {
            let mut guard = self.lock_state();
            let any = guard.entries.values().any(|e| e.server.is_some() || e.attached.is_some());
            if !any { guard.poll_timer.take() } else { None }
        };
        if let Some(h) = timer {
            self.inner.deps.timers.clear(h);
        }
    }

    fn ensure_poller(&self) {
        let old_timer = {
            let mut guard = self.lock_state();
            if guard.polling {
                return;
            }
            let any_starting = guard.entries.values().any(|e| e.server.as_ref().is_some_and(|w| !w.running));
            let any_active = guard.entries.values().any(|e| e.server.is_some() || e.attached.is_some());
            if !any_active {
                return;
            }
            let delay = if any_starting { DESIGN_APP_POLL_STARTING_MS } else { DESIGN_APP_POLL_RUNNING_MS };
            if guard.poll_timer.is_some() && guard.poll_delay <= delay {
                return;
            }
            guard.poll_timer.take()
        };
        if let Some(h) = old_timer {
            self.inner.deps.timers.clear(h);
        }
        self.schedule_poll();
    }

    fn schedule_poll(&self) {
        let delay = {
            let mut guard = self.lock_state();
            guard.poll_timer = None;
            let any_starting = guard.entries.values().any(|e| e.server.as_ref().is_some_and(|w| !w.running));
            let any_active = guard.entries.values().any(|e| e.server.is_some() || e.attached.is_some());
            if !any_active {
                return;
            }
            let delay = if any_starting { DESIGN_APP_POLL_STARTING_MS } else { DESIGN_APP_POLL_RUNNING_MS };
            guard.poll_delay = delay;
            delay
        };
        let srv = self.clone();
        let handle = self.inner.deps.timers.set(
            delay,
            Box::new(move || {
                srv.lock_state().poll_timer = None;
                let s = srv.clone();
                tokio::spawn(async move {
                    s.tick().await;
                });
            }),
        );
        self.lock_state().poll_timer = Some(handle);
    }

    async fn tick(&self) {
        {
            let mut guard = self.lock_state();
            if guard.polling {
                return;
            }
            guard.polling = true;
        }
        let (server_items, attached_items) = {
            let guard = self.lock_state();
            let servers: Vec<(String, String, u64)> = guard
                .entries
                .values()
                .filter_map(|e| e.server.as_ref().map(|w| (e.key.clone(), w.job_id.clone(), w.watch_gen)))
                .collect();
            let attached: Vec<(String, String, u32, u64)> = guard
                .entries
                .values()
                .filter_map(|e| {
                    e.attached.as_ref().map(|a| (e.key.clone(), format!("attach:{}", e.key), a.pid, a.watch_gen))
                })
                .collect();
            (servers, attached)
        };
        if !server_items.is_empty() || !attached_items.is_empty() {
            let ids: Vec<String> = server_items.iter().map(|(_, jid, _)| jid.clone()).collect();
            let mut roots = BTreeMap::new();
            for (_, akey, pid, _) in &attached_items {
                roots.insert(akey.clone(), *pid);
            }
            let results = self.inner.deps.jobs.design_sockets(ids, roots).await;
            for (key, job_id, watch_gen) in &server_items {
                let res = results
                    .get(job_id)
                    .cloned()
                    .unwrap_or_else(|| JobSockets::Err { reason: "not read".to_owned(), rows: None });
                self.check_sockets(key, job_id, *watch_gen, res).await;
            }
            for (key, akey, _, attach_gen) in &attached_items {
                let res = results
                    .get(akey)
                    .cloned()
                    .unwrap_or_else(|| JobSockets::Err { reason: "not read".to_owned(), rows: None });
                self.check_attached(key, *attach_gen, res).await;
            }
        }
        let should_reschedule = {
            let mut guard = self.lock_state();
            guard.polling = false;
            guard.poll_timer.is_none()
        };
        if should_reschedule {
            self.schedule_poll();
        }
    }

    async fn check_sockets(&self, key: &str, job_id: &str, watch_gen: u64, result: JobSockets) {
        let still_active = self
            .lock_state()
            .entries
            .get(key)
            .and_then(|e| e.server.as_ref())
            .is_some_and(|w| w.job_id == job_id && w.watch_gen == watch_gen);
        if !still_active {
            return;
        }
        if let Some(view) = self.inner.deps.jobs.get_design(job_id) {
            self.note_output(key, job_id, watch_gen, view.output_bytes);
        }
        let sockets = match result {
            JobSockets::Ok { sockets, .. } => sockets,
            JobSockets::Err { .. } => {
                let stop_unknown = {
                    let mut guard = self.lock_state();
                    if let Some(e) = guard.entries.get_mut(key)
                        && let Some(ref mut w) = e.server
                        && w.job_id == job_id
                        && w.watch_gen == watch_gen
                    {
                        if w.running {
                            w.failed_reads += 1;
                            w.failed_reads >= DESIGN_APP_EXPOSURE_FAILURES
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if stop_unknown {
                    self.halt_if_server(key, job_id, watch_gen, Some(DesignAppProblem::ExposureUnknown), false).await;
                }
                return;
            }
        };

        if !exposed_sockets(&sockets).is_empty() {
            let running = self
                .lock_state()
                .entries
                .get(key)
                .and_then(|e| e.server.as_ref())
                .filter(|w| w.job_id == job_id && w.watch_gen == watch_gen)
                .map(|w| w.running);
            match running {
                Some(true) => {
                    self.halt_if_server(key, job_id, watch_gen, Some(DesignAppProblem::Exposed), false).await;
                }
                Some(false) => {
                    self.settle_watch_if(key, job_id, watch_gen, StartOutcome::Problem(DesignAppProblem::Exposed));
                }
                None => {}
            }
            return;
        }

        let socket_addrs: Vec<SocketAddress> =
            sockets.iter().map(|s| SocketAddress { address: s.address.clone(), port: s.port }).collect();

        let (running, planned, ws_id, ws_path, status_port) = {
            let mut guard = self.lock_state();
            let Some(e) = guard.entries.get_mut(key) else {
                return;
            };
            let Some(ref mut w) = e.server else {
                return;
            };
            if w.job_id != job_id || w.watch_gen != watch_gen {
                return;
            }
            w.failed_reads = 0;
            w.held = socket_addrs.clone();
            (w.running, w.planned, e.workspace_id.clone(), w.workspace_path.clone(), e.status.port)
        };

        if !running {
            let owned: Vec<u16> =
                socket_addrs.iter().filter(|s| is_ipv4_loopback(&s.address)).map(|s| s.port).collect();
            let printed = printed_ports(&self.inner.deps.jobs.design_tail(job_id));
            if let Some(p) = ready_port(&owned, &printed, planned) {
                let can_settle = {
                    let mut guard = self.lock_state();
                    if let Some(e) = guard.entries.get_mut(key)
                        && let Some(ref mut w) = e.server
                        && w.job_id == job_id
                        && w.watch_gen == watch_gen
                        && w.settle_tx.is_some()
                    {
                        w.running = true;
                        true
                    } else {
                        false
                    }
                };
                if can_settle {
                    self.settle_watch_if(key, job_id, watch_gen, StartOutcome::Ready(p));
                }
            }
            return;
        }

        if let Some(p) = status_port
            && self.serve(&ws_id, p, &socket_addrs)
        {
            self.origins_changed();
        }
        let ws = (self.inner.deps.workspace)(ws_id).await;
        let still_same = self
            .lock_state()
            .entries
            .get(key)
            .and_then(|e| e.server.as_ref())
            .is_some_and(|w| w.job_id == job_id && w.watch_gen == watch_gen);
        if !still_same {
            return;
        }
        match runnable(ws.as_ref()) {
            None => self.halt_if_server(key, job_id, watch_gen, Some(DesignAppProblem::NoAccess), false).await,
            Some(path) if path != ws_path => {
                self.halt_if_server(key, job_id, watch_gen, Some(DesignAppProblem::Interrupted), false).await
            }
            Some(_) => {}
        }
    }

    async fn check_attached(&self, key: &str, attach_gen: u64, result: JobSockets) {
        let snap = {
            let guard = self.lock_state();
            guard.entries.get(key).and_then(|e| {
                e.attached.as_ref().filter(|a| a.watch_gen == attach_gen).map(|a| {
                    (
                        a.pid,
                        a.ppid,
                        a.ident.clone(),
                        a.port,
                        a.origin.clone(),
                        a.held.clone(),
                        a.workspace_path.clone(),
                        e.workspace_id.clone(),
                        e.app_root.clone(),
                    )
                })
            })
        };
        let Some((pid, ppid, ident, port, origin, prev_held, ws_path, ws_id, app_root)) = snap else {
            return;
        };

        let uid = self.inner.deps.attach.as_ref().map(|a| a.uid());
        let (ok, sockets, rows) = match result {
            JobSockets::Ok { sockets, rows } => (true, sockets, rows.unwrap_or_default()),
            JobSockets::Err { rows, .. } => (false, Vec::new(), rows.unwrap_or_default()),
        };
        if uid.is_none() || rows.iter().any(|r| Some(r.uid) != uid) {
            self.detach_if(key, attach_gen, Some(DesignAppProblem::AttachNotLoopback), false);
            return;
        }
        if !ok {
            self.failed_attach_look_if(key, attach_gen);
            return;
        }

        let holder = rows.iter().find(|r| r.pid == pid);
        let holder_ok = holder.is_some_and(|h| h.ident.as_deref() == Some(ident.as_str()));
        if !holder_ok {
            {
                let mut guard = self.lock_state();
                if let Some(e) = guard.entries.get_mut(key)
                    && let Some(ref mut a) = e.attached
                    && a.watch_gen == attach_gen
                {
                    a.failed_looks = 0;
                    a.lost = true;
                } else {
                    return;
                }
            }
            let rebind_res = if let Some(ref attach) = self.inner.deps.attach {
                attach.rebind(OwnedRebindInput { ppid, port, held: prev_held, workspace_path: ws_path, app_root }).await
            } else {
                RebindResult::Pending
            };
            let detach_prob = {
                let mut guard = self.lock_state();
                let Some(e) = guard.entries.get_mut(key) else {
                    return;
                };
                let Some(ref mut a) = e.attached else {
                    return;
                };
                if a.watch_gen != attach_gen || a.pid != pid || a.ident != ident {
                    return;
                }
                match rebind_res {
                    RebindResult::Rebound { pid: npid, ppid: nppid, ident: nident } => {
                        a.pid = npid;
                        a.ppid = nppid;
                        a.ident = nident;
                        a.lost_ticks = 0;
                        a.lost = false;
                        None
                    }
                    RebindResult::Refused(p) => Some(attach_problem_to_design_app_problem(p)),
                    RebindResult::Pending => {
                        a.lost_ticks += 1;
                        if a.lost_ticks >= DESIGN_APP_REBIND_TICKS {
                            Some(DesignAppProblem::AttachUnreachable)
                        } else {
                            None
                        }
                    }
                }
            };
            if let Some(p) = detach_prob {
                self.detach_if(key, attach_gen, Some(p), false);
            }
            return;
        }

        {
            let mut guard = self.lock_state();
            if let Some(e) = guard.entries.get_mut(key)
                && let Some(ref mut a) = e.attached
                && a.watch_gen == attach_gen
            {
                a.lost_ticks = 0;
                a.lost = false;
            } else {
                return;
            }
        }
        if !exposed_sockets(&sockets).is_empty() {
            self.detach_if(key, attach_gen, Some(DesignAppProblem::AttachNotLoopback), false);
            return;
        }
        let mut held: Vec<String> = Vec::new();
        for s in &sockets {
            if s.port == port && !held.contains(&s.address) {
                held.push(s.address.clone());
            }
        }
        let ipv4 = origin.starts_with("http://127.0.0.1:");
        let has_origin_addr = held
            .iter()
            .any(|addr| if ipv4 { addr == "127.0.0.1" || addr == "::ffff:127.0.0.1" } else { addr == "::1" });
        if !has_origin_addr {
            self.detach_if(key, attach_gen, Some(DesignAppProblem::AttachUnreachable), false);
            return;
        }

        let recheck = if let Some(ref attach) = self.inner.deps.attach {
            attach
                .recheck(OwnedRecheckInput {
                    holder: pid,
                    subtree: rows.iter().map(|r| r.pid).collect(),
                    workspace_path: ws_path.clone(),
                    app_root,
                })
                .await
        } else {
            AttachRecheck::FailedLook("no attach deps".to_owned())
        };
        let still_same = self
            .lock_state()
            .entries
            .get(key)
            .and_then(|e| e.attached.as_ref())
            .is_some_and(|a| a.watch_gen == attach_gen && a.pid == pid && a.ident == ident);
        if !still_same {
            return;
        }
        match recheck {
            AttachRecheck::Ok => {}
            AttachRecheck::Refused(p) => {
                self.detach_if(key, attach_gen, Some(attach_problem_to_design_app_problem(p)), false);
                return;
            }
            AttachRecheck::FailedLook(_) => {
                self.failed_attach_look_if(key, attach_gen);
                return;
            }
        }
        {
            let mut guard = self.lock_state();
            if let Some(e) = guard.entries.get_mut(key)
                && let Some(ref mut a) = e.attached
                && a.watch_gen == attach_gen
            {
                a.failed_looks = 0;
                a.held = held.clone();
            } else {
                return;
            }
        }
        if self.serve_attached(&ws_id, port, &held) {
            self.origins_changed();
        }
        let ws = (self.inner.deps.workspace)(ws_id).await;
        let still_same = self
            .lock_state()
            .entries
            .get(key)
            .and_then(|e| e.attached.as_ref())
            .is_some_and(|a| a.watch_gen == attach_gen && a.pid == pid && a.ident == ident);
        if !still_same {
            return;
        }
        match runnable(ws.as_ref()) {
            None => self.detach_if(key, attach_gen, Some(DesignAppProblem::NoAccess), false),
            Some(path) if path != ws_path => {
                self.detach_if(key, attach_gen, Some(DesignAppProblem::Interrupted), false)
            }
            Some(_) => {}
        }
    }

    fn failed_attach_look_if(&self, key: &str, attach_gen: u64) {
        let should_detach = {
            let mut guard = self.lock_state();
            if let Some(e) = guard.entries.get_mut(key)
                && let Some(ref mut a) = e.attached
                && a.watch_gen == attach_gen
            {
                a.failed_looks += 1;
                a.failed_looks >= DESIGN_APP_EXPOSURE_FAILURES
            } else {
                false
            }
        };
        if should_detach {
            self.detach_if(key, attach_gen, Some(DesignAppProblem::AttachUnreachable), false);
        }
    }

    fn serve_attached(&self, workspace_id: &str, port: u16, held: &[String]) -> bool {
        let sockets: Vec<SocketAddress> = held.iter().map(|a| SocketAddress { address: a.clone(), port }).collect();
        let mut guard = self.lock_state();
        let origins = guard.served.entry(workspace_id.to_owned()).or_default();
        let before = origins.len();
        for o in attach_origins(&sockets, port) {
            origins.insert(o);
        }
        origins.insert(format!("http://localhost:{port}"));
        origins.len() > before
    }

    fn serve(&self, workspace_id: &str, port: u16, held: &[SocketAddress]) -> bool {
        let mut guard = self.lock_state();
        let origins = guard.served.entry(workspace_id.to_owned()).or_default();
        let before = origins.len();
        origins.insert(format!("http://127.0.0.1:{port}"));
        origins.insert(format!("http://localhost:{port}"));
        if held.iter().any(|s| s.port == port && s.address == "::1") {
            origins.insert(format!("http://[::1]:{port}"));
        }
        origins.len() > before
    }

    // ── Presence ────────────────────────────────────────────────────────────

    fn presence(&self, workspace_id: &str, count: usize) {
        if count > 0 {
            self.clear_presence(workspace_id);
            return;
        }
        let active = {
            let guard = self.lock_state();
            guard.entries.values().any(|e| {
                e.workspace_id == workspace_id && (e.attempt.is_some() || e.server.is_some() || e.attached.is_some())
            })
        };
        if active {
            self.arm_presence(workspace_id);
        }
    }

    fn arm_presence(&self, workspace_id: &str) {
        {
            let mut guard = self.lock_state();
            if guard.presence_timers.contains_key(workspace_id) {
                return;
            }
            guard.presence_timers.insert(workspace_id.to_owned(), PresenceTimer::Arming);
        }
        let srv = self.clone();
        let ws = workspace_id.to_owned();
        let handle = self.inner.deps.timers.set(
            self.inner.deps.limits.grace_ms,
            Box::new(move || {
                srv.lock_state().presence_timers.remove(&ws);
                if srv.inner.deps.views.visible(&ws) > 0 {
                    return;
                }
                let roots: Vec<String> = {
                    let guard = srv.lock_state();
                    guard
                        .entries
                        .values()
                        .filter(|e| {
                            e.workspace_id == ws && (e.attempt.is_some() || e.server.is_some() || e.attached.is_some())
                        })
                        .map(|e| e.app_root.clone())
                        .collect()
                };
                for root in roots {
                    let s = srv.clone();
                    let w = ws.clone();
                    tokio::spawn(async move {
                        let _ = s.stop(&w, &root).await;
                    });
                }
            }),
        );
        let mut guard = self.lock_state();
        if matches!(guard.presence_timers.get(workspace_id), Some(PresenceTimer::Arming)) {
            guard.presence_timers.insert(workspace_id.to_owned(), PresenceTimer::Armed(handle));
        } else {
            drop(guard);
            self.inner.deps.timers.clear(handle);
        }
    }

    fn clear_presence(&self, workspace_id: &str) {
        if let Some(PresenceTimer::Armed(h)) = self.lock_state().presence_timers.remove(workspace_id) {
            self.inner.deps.timers.clear(h);
        }
    }

    // ── Detection, Homes & Status ───────────────────────────────────────────

    fn place_pending_home(&self, key: &str) {
        let Some(ref scaffold) = self.inner.deps.scaffold else {
            return;
        };
        let home = self.lock_state().homes.remove(key);
        let Some(home) = home else {
            return;
        };
        let scaffold = Arc::clone(scaffold);
        let (tx, rx) = oneshot::channel();
        if let Some(on_placing) = home.on_placing {
            let _ = on_placing.send(rx).ok();
        }
        tokio::spawn(async move {
            let outcome = scaffold
                .place_home(PlaceHomeInput {
                    chat_id: home.chat_id,
                    workspace_id: home.workspace_id,
                    workspace_root: home.workspace_root,
                    app_root: home.app_root,
                    by: home.by,
                    page: home.page,
                    owner: home.owner,
                })
                .await;
            let _ = tx.send(outcome).ok();
        });
    }

    fn attempt_ended(&self, key: &str, status: &DesignAppStatus) {
        if status.phase == DesignAppPhase::Running {
            return;
        }
        let mut guard = self.lock_state();
        if let Some(home) = guard.homes.get_mut(key) {
            home.attempts_left = home.attempts_left.saturating_sub(1);
            if home.attempts_left == 0 {
                guard.homes.remove(key);
            }
        }
    }

    async fn read_surface(
        &self,
        workspace_id: &str,
        app_root: &str,
        workspace_path: &str,
        chosen: Option<&str>,
    ) -> Option<LaunchSurfaceRead> {
        let cached = self.detect_for(workspace_id, workspace_path).await;
        let app = self.resolve_app(&cached.detection, cached.config.as_ref(), app_root, chosen)?;
        match (self.inner.deps.fingerprint)(workspace_path.to_owned(), app).await {
            LaunchSurfaceOutcome::Read(read) => Some(*read),
            LaunchSurfaceOutcome::Problem(_) | LaunchSurfaceOutcome::Error(_) => None,
        }
    }

    async fn detect_for(&self, workspace_id: &str, workspace_path: &str) -> CachedDetection {
        let (detection, config_res) = tokio::join!(
            (self.inner.deps.detect)(workspace_path.to_owned()),
            (self.inner.deps.read_config)(workspace_path.to_owned())
        );
        let config = config_res.ok().flatten();
        let cached = CachedDetection { detection: detection.clone(), config: config.clone() };
        let prefix = format!("{workspace_id}\0");
        {
            let mut guard = self.lock_state();
            let shape_changed = guard
                .cache
                .get(workspace_id)
                .is_some_and(|before| detection_shape(&before.detection) != detection_shape(&detection));
            if shape_changed {
                guard.route_walks.retain(|k, _| !k.starts_with(&prefix));
            }
            guard.cache.insert(workspace_id.to_owned(), CachedDetection { detection, config });
        }
        cached
    }

    async fn read_mock_offer(
        &self,
        workspace: &DesignWorkspace,
        detection: &WebAppDetection,
        announce: bool,
    ) -> Option<DesignMockOffer> {
        let before = self.lock_state().mock_offers.get(&workspace.id).cloned();
        let offer = self.read_mock_offer_now(workspace, detection).await;
        if announce && before != offer {
            self.emit(&workspace.id);
        }
        offer
    }

    async fn read_mock_offer_now(
        &self,
        workspace: &DesignWorkspace,
        detection: &WebAppDetection,
    ) -> Option<DesignMockOffer> {
        let target = design_target(detection);
        let Some(ref mock_inputs_fn) = self.inner.deps.mock_inputs else {
            self.lock_state().mock_offers.remove(&workspace.id);
            return None;
        };
        if !matches!(
            target,
            super::server_core::DesignTarget::ReactNonweb(_) | super::server_core::DesignTarget::None(_)
        ) {
            self.lock_state().mock_offers.remove(&workspace.id);
            return None;
        }
        let Some(ws_path) = workspace.path.as_deref() else {
            self.lock_state().mock_offers.remove(&workspace.id);
            return None;
        };
        let Ok(inputs) = mock_inputs_fn(ws_path.to_owned()).await else {
            self.lock_state().mock_offers.remove(&workspace.id);
            return None;
        };
        let access = if workspace.permission == WorkspacePermission::None
            || workspace.permission == WorkspacePermission::ReadOnly
        {
            "read-only"
        } else {
            "write"
        };
        let offer = mock_offer(detection, inputs.config.as_ref(), &inputs.folders, &inputs.patterns, access);
        self.lock_state().mock_offers.insert(workspace.id.clone(), offer.clone());
        Some(offer)
    }

    fn resolve_app(
        &self,
        detection: &WebAppDetection,
        config: Option<&CanvasConfig>,
        app_root: &str,
        chosen: Option<&str>,
    ) -> Option<DetectedApp> {
        let app = detection.apps.iter().find(|c| c.root == app_root && c.kind == AppKind::Web)?;
        let is_runnable = |script: Option<&str>| -> Option<String> {
            let s = script?;
            if is_safe_script_name(s) && app.scripts.iter().any(|x| x == s) { Some(s.to_owned()) } else { None }
        };
        if let Some(ch) = chosen {
            let s = is_runnable(Some(ch))?;
            let mut out = app.clone();
            out.script = Some(s);
            return Some(out);
        }
        let configured = config.and_then(|cfg| {
            cfg.apps
                .iter()
                .find(|e| e.root == app_root && is_runnable(e.script.as_deref()).is_some())
                .and_then(|e| e.script.as_deref())
        });
        let script = is_runnable(configured.or(app.script.as_deref()))?;
        let mut out = app.clone();
        out.script = Some(script);
        Some(out)
    }

    fn toggle_roots(&self, detection: &WebAppDetection, config: Option<&CanvasConfig>) -> Vec<String> {
        let urls: HashSet<String> = attach_roots(config).into_iter().map(|r| r.root).collect();
        let configured: Vec<String> =
            configured_roots(config, detection).into_iter().filter(|r| !urls.contains(r)).collect();
        if !configured.is_empty() || !urls.is_empty() {
            return configured
                .into_iter()
                .filter(|root| {
                    let entry = config.and_then(|c| c.apps.iter().find(|e| e.root == *root && e.script.is_some()));
                    entry
                        .and_then(|e| e.script.as_deref())
                        .is_some_and(|s| self.resolve_app(detection, None, root, Some(s)).is_some())
                })
                .collect();
        }
        match design_target(detection) {
            super::server_core::DesignTarget::Single(app)
                if self.resolve_app(detection, config, &app.root, None).is_some() =>
            {
                vec![app.root]
            }
            _ => Vec::new(),
        }
    }

    fn known_roots(&self, detection: &WebAppDetection, config: Option<&CanvasConfig>) -> Vec<String> {
        let mut roots = Vec::new();
        for app in &detection.apps {
            if app.kind == AppKind::Web && !roots.contains(&app.root) {
                roots.push(app.root.clone());
            }
        }
        for r in configured_roots(config, detection) {
            if !roots.contains(&r) {
                roots.push(r);
            }
        }
        for r in attach_roots(config) {
            if !roots.contains(&r.root) {
                roots.push(r.root);
            }
        }
        roots
    }

    fn set_phase(&self, key: &str, phase: DesignAppPhase, extra: StatusExtra) -> DesignAppStatus {
        let now = self.now();
        let (ws_id, status) = {
            let mut guard = self.lock_state();
            let Some(entry) = guard.entries.get_mut(key) else {
                return blank_design_app_status("", ".", None, DesignAppSource::Started, "App".to_owned());
            };
            entry.status = DesignAppStatus {
                workspace_id: entry.workspace_id.clone(),
                app_root: entry.app_root.clone(),
                source: entry.source,
                url: if entry.source == DesignAppSource::Attached { entry.url.clone() } else { None },
                framework: entry.meta.framework,
                framework_label: entry.meta.framework_label.clone(),
                manager: entry.meta.manager,
                script: entry.meta.script.clone(),
                phase,
                since: now,
                origin: extra.origin,
                port: extra.port,
                started_by: entry.meta.started_by.clone(),
                exit_code: extra.exit_code,
                signal: extra.signal,
                tail: extra.tail,
                problem: extra.problem,
                mock: entry.meta.mock,
                revision: entry.status.revision + 1,
            };
            (entry.workspace_id.clone(), entry.status.clone())
        };
        if phase == DesignAppPhase::Starting && self.inner.deps.views.visible(&ws_id) == 0 {
            self.arm_presence(&ws_id);
        }
        if phase == DesignAppPhase::Running {
            self.place_pending_home(key);
        }
        self.emit(&ws_id);
        status
    }

    fn snapshot_now(&self, workspace_id: &str) -> DesignAppsSnapshot {
        let available = self.available();
        let guard = self.lock_state();
        let cached = guard.cache.get(workspace_id);
        let known: Vec<&Entry> = guard.entries.values().filter(|e| e.workspace_id == workspace_id).collect();
        let mut apps: Vec<DesignAppStatus> = known.iter().map(|e| e.status.clone()).collect();
        let target = if !available {
            DesignAppsTarget::Unavailable
        } else if let Some(c) = cached {
            match design_target(&c.detection) {
                super::server_core::DesignTarget::Single(_) => DesignAppsTarget::Single,
                super::server_core::DesignTarget::Choose(_) => DesignAppsTarget::Choose,
                super::server_core::DesignTarget::ReactNonweb(_) => DesignAppsTarget::ReactNonweb,
                super::server_core::DesignTarget::None(_) => DesignAppsTarget::None,
            }
        } else {
            DesignAppsTarget::None
        };
        let mut candidates = Vec::new();
        let mut chosen = Vec::new();
        if let Some(c) = cached {
            for app in &c.detection.apps {
                if app.kind != AppKind::Web {
                    continue;
                }
                candidates.push(DesignAppCandidate {
                    app_root: app.root.clone(),
                    framework: app.framework,
                    framework_label: app_label(app.framework, is_mock_app(app)),
                    script: app.script.clone(),
                    name: app.name.clone(),
                    mock: is_mock_app(app).then_some(true),
                });
            }
            chosen = configured_roots(c.config.as_ref(), &c.detection);
            for root in self.toggle_roots(&c.detection, c.config.as_ref()) {
                if known.iter().any(|e| e.app_root == root) {
                    continue;
                }
                let resolved = self.resolve_app(&c.detection, c.config.as_ref(), &root, None);
                let label =
                    app_label(resolved.as_ref().and_then(|a| a.framework), resolved.as_ref().is_some_and(is_mock_app));
                apps.push(blank_design_app_status(
                    workspace_id,
                    &root,
                    resolved.as_ref(),
                    DesignAppSource::Started,
                    label,
                ));
            }
            for root in attach_roots(c.config.as_ref()) {
                if known.iter().any(|e| e.app_root == root.root) {
                    continue;
                }
                let app = c.detection.apps.iter().find(|cand| cand.root == root.root && cand.kind == AppKind::Web);
                let mut app_no_script = app.cloned();
                if let Some(ref mut a) = app_no_script {
                    a.script = None;
                }
                let label = app_label(
                    app_no_script.as_ref().and_then(|a| a.framework),
                    app_no_script.as_ref().is_some_and(is_mock_app),
                );
                let mut blank = blank_design_app_status(
                    workspace_id,
                    &root.root,
                    app_no_script.as_ref(),
                    DesignAppSource::Attached,
                    label,
                );
                blank.url = root.url;
                if root.refused {
                    blank.problem = Some(DesignAppProblem::AttachUrlInvalid);
                }
                apps.push(blank);
            }
        }
        let offer = if available
            && cached.is_some()
            && matches!(target, DesignAppsTarget::ReactNonweb | DesignAppsTarget::None)
        {
            guard.mock_offers.get(workspace_id).cloned()
        } else {
            None
        };
        let mock = offer.map(|o| DesignMockState { offer: o, problem: guard.mock_problems.get(workspace_id).cloned() });
        DesignAppsSnapshot { workspace_id: workspace_id.to_owned(), target, apps, candidates, chosen, mock }
    }

    fn emit(&self, workspace_id: &str) {
        let listeners: Vec<StatusListener> = {
            let guard = self.lock_state();
            if guard.status_listeners.is_empty() {
                return;
            }
            guard.status_listeners.iter().map(|(_, l)| Arc::clone(l)).collect()
        };
        let snapshot = self.snapshot_now(workspace_id);
        for l in listeners {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l(snapshot.clone()))).is_err() {
                self.log_diag("design-app-status-listener-failed", serde_json::json!({ "error": "panic" }));
            }
        }
    }

    fn origins_changed(&self) {
        let listeners: Vec<OriginListener> =
            self.lock_state().origin_listeners.iter().map(|(_, l)| Arc::clone(l)).collect();
        for l in listeners {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l())).is_err() {
                self.log_diag("design-app-origins-listener-failed", serde_json::json!({ "error": "panic" }));
            }
        }
    }
}

struct AttemptRunCtx<'a> {
    key: &'a str,
    workspace_id: &'a str,
    app_root: &'a str,
    input: &'a AttemptInput,
    attempt_id: u64,
    signal: &'a CancelToken,
    framework: Option<FrameworkId>,
    manager: Option<PackageManagerName>,
    admission: Option<GateAdmission>,
    gate_listener: Option<(CancelToken, u64)>,
}

struct AttachRunCtx<'a> {
    key: &'a str,
    workspace_id: &'a str,
    app_root: &'a str,
    input: &'a AttemptInput,
    url_root: &'a AttachRoot,
    workspace_path: &'a str,
    detection: &'a WebAppDetection,
    signal: &'a CancelToken,
}

#[derive(Default)]
struct StatusExtra {
    origin: Option<String>,
    port: Option<u16>,
    exit_code: Option<Option<i32>>,
    signal: Option<String>,
    tail: Option<String>,
    problem: Option<DesignAppProblem>,
}

impl StatusExtra {
    fn problem(p: DesignAppProblem) -> Self {
        Self { problem: Some(p), ..Self::default() }
    }
}

impl EndError {
    fn problem(p: DesignAppProblem, outcome: Option<&'static str>) -> Self {
        Self { problem: Some(p), outcome, phase: DesignAppPhase::Stopped, exit_code: None, signal: None, tail: None }
    }
}

fn toolchain_to_design_problem(p: ToolchainProblem) -> DesignAppProblem {
    match p {
        ToolchainProblem::NodeMissing => DesignAppProblem::NodeMissing,
        ToolchainProblem::NodeTooOld { required, found } => DesignAppProblem::NodeTooOld { required, found },
        ToolchainProblem::ManagerMissing { manager } => DesignAppProblem::ManagerMissing { manager },
        ToolchainProblem::ManagerConflict { conflict, field } => DesignAppProblem::ManagerConflict { conflict, field },
        ToolchainProblem::UnsupportedManager { manager } => DesignAppProblem::UnsupportedManager { manager },
    }
}
