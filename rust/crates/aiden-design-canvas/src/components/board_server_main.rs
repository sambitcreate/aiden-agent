//! Design mode's component card board servers
//! (`main/services/design-canvas/components/board-server-main.ts`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_design_core::design_app::{DesignAppPhase, DesignAppProblem, FrameworkId};
use indexmap::IndexMap;
use tokio::sync::watch;

use super::board_fingerprint::{BoardSurfaceDirs, BoardSurfaceOptions, BoardSurfaceResult, board_dirs_unchanged};
use super::board_runtime::{BoardRuntimeReady, BoardRuntimeResult};
use super::board_runtime_install::{
    BUNDLED_RUNTIME_INSTALL_COMMAND, BundledRunnerSpec, BundledRuntimeInstallResult, BundledRuntimeReadyResult,
    InstallBundledBoardRuntimeInput, install_bundled_board_runtime, is_bundled_runtime_ready,
};
use super::common::{
    BoardAppConsent, BoardConsentCard, BoardConsentOwner, BoardConsentReason, BoardConsentResult, CancellationToken,
    ConsentOwnerKind, DESIGN_APP_EXPOSURE_FAILURES, DESIGN_APP_LOG_MAX_BYTES, DESIGN_APP_POLL_RUNNING_MS,
    DESIGN_APP_POLL_STARTING_MS, DESIGN_APP_PRESENCE_GRACE_MS, DesignAppRecords, DesignBoardRuntime,
    DesignBoardSnapshot, DesignBoardStatus, DesignStartedBy, DetectedBoardApp, ListeningSocket, board_consent_key,
    epoch_ms, exposed_sockets, framework_label, is_desktop_owner, last_lines, launch_environment, sha256_hex,
    write_file_0600,
};
use super::component_discovery::SetupError;

const BOARD_READY_TIMEOUT_MS: u64 = 60_000;
const BOARD_FALLBACK_PORT: u16 = 5174;
/// How often a start that lost its port to another server picks a new one.
const MAX_PORT_CLASHES: usize = 3;
const TAIL_LINES: usize = 20;
const TAIL_CHARS: usize = 2_000;

/// Boxed future helper.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Per-workspace userData cache root keyed by `sha256(workspaceId)[..16]` so `forgetWorkspace`
/// works even if the workspace folder is already deleted.
pub fn workspace_board_cache_dir(user_data_dir: &Path, workspace_id: &str) -> PathBuf {
    let hash = sha256_hex(workspace_id.as_bytes());
    user_data_dir.join("design-board-cache").join(&hash[..16])
}

/// Per-app cache dir inside [`workspace_board_cache_dir`].
pub fn app_board_cache_dir(user_data_dir: &Path, workspace_id: &str, app_root: &str) -> PathBuf {
    let hash = sha256_hex(app_root.as_bytes());
    workspace_board_cache_dir(user_data_dir, workspace_id).join(&hash[..16])
}

/// Verified `AIDEN_BOARD_READY` line parsed from runner output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedReadyOrigin {
    /// Canonical loopback origin (`http://127.0.0.1:<port>`).
    pub origin: String,
    /// Bound TCP port.
    pub port: u16,
}

/// Scans `tail` bottom-up for `AIDEN_BOARD_READY <json>` matching `expected_port` and `127.0.0.1`.
pub fn parse_ready_origin(tail: &str, expected_port: u16) -> Option<ParsedReadyOrigin> {
    let marker = "AIDEN_BOARD_READY ";
    for line in tail.lines().rev() {
        let Some(at) = line.find(marker) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&line[at + marker.len()..]) else {
            continue;
        };
        let Some(origin) = parsed.get("origin").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(port_u64) = parsed.get("port").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        let Ok(port) = u16::try_from(port_u64) else {
            continue;
        };
        if port == 0 {
            continue;
        }
        if expected_port > 0 && port != expected_port {
            continue;
        }
        if origin == format!("http://127.0.0.1:{port}") {
            return Some(ParsedReadyOrigin { origin: origin.to_owned(), port });
        }
    }
    None
}

/// Scans `tail` bottom-up for `AIDEN_BOARD_ERROR <json>` (`board-config-refused` or `board-config-load-failed`).
pub fn parse_board_error(tail: &str) -> Option<DesignAppProblem> {
    let marker = "AIDEN_BOARD_ERROR ";
    for line in tail.lines().rev() {
        let Some(at) = line.find(marker) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&line[at + marker.len()..]) else {
            continue;
        };
        let reason = parsed.get("reason").and_then(serde_json::Value::as_str).map(str::to_owned);
        match parsed.get("problem").and_then(serde_json::Value::as_str) {
            Some("board-config-refused") => return Some(DesignAppProblem::BoardConfigRefused { reason }),
            Some("board-config-load-failed") => return Some(DesignAppProblem::BoardConfigLoadFailed { reason }),
            _ => {}
        }
    }
    None
}

/// Whether the runner ended because another server was already listening on its port (Vite's strict port).
fn lost_port(tail: &str) -> bool {
    tail.contains("EADDRINUSE") || (tail.contains("Port ") && tail.contains(" is already in use"))
}

/// State of a supervised design background job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignJobState {
    /// Currently running.
    Running,
    /// Explicitly stopped.
    Stopped,
    /// Exited on its own.
    Exited,
}

/// Snapshot of a supervised design job (`DesignJobView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignJobView {
    /// Job identifier.
    pub id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Display command.
    pub command: String,
    /// Description.
    pub description: String,
    /// Working directory.
    pub cwd: PathBuf,
    /// Lifecycle state.
    pub state: DesignJobState,
    /// Epoch ms when started.
    pub started_at: u64,
    /// Optional exit code.
    pub exit_code: Option<i32>,
}

/// Input to `DesignBoardJobs::start_design`.
#[derive(Debug, Clone)]
pub struct StartDesignJobInput {
    /// Workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
    /// Working directory.
    pub cwd: PathBuf,
    /// Executable file path.
    pub file: PathBuf,
    /// CLI arguments.
    pub args: Vec<String>,
    /// Display command string.
    pub display: String,
    /// Description.
    pub description: String,
    /// Scrubbed environment.
    pub env: BTreeMap<String, String>,
}

/// Error starting a design job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartDesignJobError {
    /// Maximum concurrent design jobs reached (`BackgroundJobLimitError`).
    JobLimit,
    /// Other spawn failure.
    Other(String),
}

/// Socket probe reply for one design job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignSocketsReply {
    /// Probe succeeded with observed listening sockets.
    Ok(Vec<ListeningSocket>),
    /// Probe failed.
    Failed,
}

/// Bounded log read slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignLogRead {
    /// Log text slice.
    pub text: String,
    /// Start byte offset.
    pub from: usize,
    /// Next byte offset.
    pub next: usize,
    /// Total log length.
    pub end: usize,
    /// Whether output was truncated.
    pub truncated: bool,
}

/// Logs returned by [`DesignBoardServers::logs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignBoardLogs {
    /// Run/job id if any board has run.
    pub run: Option<String>,
    /// Log text slice.
    pub text: String,
    /// Start offset.
    pub from: usize,
    /// Next offset.
    pub next: usize,
    /// End offset.
    pub end: usize,
    /// Whether truncated.
    pub truncated: bool,
}

/// Job supervisor abstraction (`DesignAppJobs`).
pub trait DesignBoardJobs: Send + Sync {
    /// Start a supervised design process.
    fn start_design(&self, input: StartDesignJobInput) -> Result<DesignJobView, StartDesignJobError>;
    /// Stop a running design job.
    fn stop_design(&self, job_id: &str) -> BoxFuture<Option<DesignJobView>>;
    /// Look up current job view.
    fn get_design(&self, job_id: &str) -> Option<DesignJobView>;
    /// Read recent job tail synchronously.
    fn design_tail(&self, job_id: &str) -> String;
    /// Probe listening sockets for `job_ids`.
    fn design_sockets(&self, job_ids: &[String]) -> BoxFuture<HashMap<String, DesignSocketsReply>>;
    /// Read bounded log bytes.
    fn read_design_log(&self, job_id: &str, after: usize, max_bytes: usize) -> BoxFuture<DesignLogRead>;
}

/// Consent abstraction (`DesignAppConsent` or test mock).
pub trait BoardConsentService: Send + Sync {
    /// Request consent for `key`.
    fn request(
        &self,
        key: String,
        by: DesignStartedBy,
        card: BoardConsentCard,
        owner: Option<Arc<dyn BoardConsentOwner>>,
        signal: Option<CancellationToken>,
    ) -> BoxFuture<BoardConsentResult>;
    /// Forget remembered decline for `key`.
    fn forget_decline(&self, key: &str);
    /// Close all pending cards and clear declines matching `prefix`.
    fn close_all(&self, prefix: &str);
    /// Whether `key` is currently declined.
    fn is_declined(&self, key: &str) -> bool;
}

impl BoardConsentService for BoardAppConsent {
    fn request(
        &self,
        key: String,
        by: DesignStartedBy,
        card: BoardConsentCard,
        owner: Option<Arc<dyn BoardConsentOwner>>,
        signal: Option<CancellationToken>,
    ) -> BoxFuture<BoardConsentResult> {
        let this = self.clone();
        Box::pin(async move { this.request(key, by, card, owner, signal).await })
    }

    fn forget_decline(&self, key: &str) {
        BoardAppConsent::forget_decline(self, key);
    }

    fn close_all(&self, prefix: &str) {
        BoardAppConsent::close_all(self, prefix);
    }

    fn is_declined(&self, key: &str) -> bool {
        BoardAppConsent::is_declined(self, key)
    }
}

/// Workspace access permission level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspacePermission {
    /// Full read/write access.
    Full,
    /// Read-only access (boards refused).
    ReadOnly,
    /// No access (boards refused).
    None,
}

/// Workspace descriptor returned by `DesignBoardServersDeps::workspace`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignBoardWorkspace {
    /// Workspace id.
    pub id: String,
    /// Workspace root path.
    pub path: PathBuf,
    /// Access permission.
    pub permission: WorkspacePermission,
}

/// Setup discovery metadata returned by `discover_setup`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardSetupInfo {
    /// Resolved absolute setup file path, if any.
    pub setup_file: Option<PathBuf>,
    /// Optional duplicate-react error.
    pub setup_error: Option<SetupError>,
    /// Optional entry files for `optimizeDeps.entries`.
    pub entries: Option<Vec<String>>,
}

/// Admission handle returned by the workspace mutation gate.
pub struct BoardGateAdmission {
    /// Aborts if the workspace is mutated/forgotten while admitted.
    pub signal: CancellationToken,
    /// Releases admission when dropped or invoked.
    pub release: Box<dyn FnOnce() + Send>,
}

/// Workspace mutation gate abstraction.
pub trait BoardMutationGate: Send + Sync {
    /// Admit a board operation on `workspace_id`, returning `None` if denied.
    fn admit(&self, workspace_id: &str) -> Option<BoardGateAdmission>;
}

/// Unsubscribe callback returned by event hooks.
pub type UnsubscribeFn = Box<dyn FnOnce() + Send + Sync>;

/// Presence change callback `(workspace_id, visible_count)`.
pub type PresenceListener = Arc<dyn Fn(&str, usize) + Send + Sync>;

/// Presence tracker abstraction (`views`).
pub trait BoardViewsPresence: Send + Sync {
    /// Number of visible desktop views on `workspace_id`.
    fn visible(&self, workspace_id: &str) -> usize;
    /// Subscribe to visibility changes `(workspace_id, visible_count)`.
    fn on_presence(&self, listener: PresenceListener) -> UnsubscribeFn;
}

/// Timer scheduler abstraction for deterministic clock/timer tests.
pub trait BoardTimerScheduler: Send + Sync {
    /// Schedule `callback` to run after `ms` milliseconds, returning a handle id.
    fn set(&self, callback: Box<dyn FnOnce() + Send>, ms: u64) -> u64;
    /// Cancel a previously scheduled timer handle.
    fn clear(&self, handle: u64);
}

/// Default Tokio-backed [`BoardTimerScheduler`].
#[derive(Default)]
pub struct TokioBoardTimers {
    next_id: AtomicU64,
    handles: Arc<Mutex<HashMap<u64, tokio::task::AbortHandle>>>,
}

impl BoardTimerScheduler for TokioBoardTimers {
    fn set(&self, callback: Box<dyn FnOnce() + Send>, ms: u64) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let handles = Arc::clone(&self.handles);
        let task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            if let Ok(mut guard) = handles.lock() {
                guard.remove(&id);
            }
            callback();
        });
        if let Ok(mut guard) = self.handles.lock() {
            guard.insert(id, task.abort_handle());
        }
        id
    }

    fn clear(&self, handle: u64) {
        if let Ok(mut guard) = self.handles.lock()
            && let Some(abort) = guard.remove(&handle)
        {
            abort.abort();
        }
    }
}

/// Lookup result for [`DesignBoardServers::board_for_origin`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardOriginInfo {
    /// Workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
    /// Always `"board"`.
    pub server: &'static str,
}

/// Running board root entry returned by [`DesignBoardServers::running_roots`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningBoardRoot {
    /// App root.
    pub app_root: String,
    /// Epoch ms when running started.
    pub since: u64,
}

/// Start/restart input for [`DesignBoardServers`].
pub struct BoardStartInput {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
    /// Initiator (`person` or `aiden`).
    pub by: DesignStartedBy,
    /// Optional consent owner.
    pub owner: Option<Arc<dyn BoardConsentOwner>>,
    /// Optional external abort signal.
    pub signal: Option<CancellationToken>,
}

/// Retry input for [`DesignBoardServers::retry`].
pub struct BoardRetryInput {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
    /// Optional consent owner.
    pub owner: Option<Arc<dyn BoardConsentOwner>>,
    /// Optional external abort signal.
    pub signal: Option<CancellationToken>,
}

/// Launch env pair returned by `launch_env`.
pub struct BoardLaunchEnv {
    /// Base environment variables.
    pub env: BTreeMap<String, String>,
    /// Provider key variable names to scrub.
    pub provider_keys: Vec<String>,
}

/// Job change listener callback.
pub type JobChangeListener = Arc<dyn Fn(DesignJobView) + Send + Sync>;
/// Hook subscribing to external job state changes.
pub type OnJobChangeFn = Arc<dyn Fn(JobChangeListener) -> UnsubscribeFn + Send + Sync>;
/// Web app detector callback.
pub type DetectAppsFn = Arc<dyn Fn(&Path) -> BoxFuture<Vec<DetectedBoardApp>> + Send + Sync>;
/// Board runtime resolver callback.
pub type ResolveRuntimeFn = Arc<dyn Fn(&Path, &DetectedBoardApp) -> BoxFuture<BoardRuntimeResult> + Send + Sync>;
/// Launch surface fingerprinter callback.
pub type FingerprintFn = Arc<dyn Fn(&Path, &str, &BoardSurfaceOptions) -> BoxFuture<BoardSurfaceResult> + Send + Sync>;
/// Setup file & entries discovery callback.
pub type DiscoverSetupFn = Arc<dyn Fn(&Path, &str) -> BoxFuture<BoardSetupInfo> + Send + Sync>;
/// Directory-identity verifier callback.
pub type DirsUnchangedFn = Arc<dyn Fn(&BoardSurfaceDirs) -> BoxFuture<bool> + Send + Sync>;
/// Bundled runtime installer callback.
pub type InstallBundledRuntimeFn =
    Arc<dyn Fn(InstallBundledBoardRuntimeInput) -> BoxFuture<BundledRuntimeInstallResult> + Send + Sync>;
/// Bundled runtime readiness verifier callback.
pub type VerifyBundledRuntimeReadyFn =
    Arc<dyn Fn(&Path, &BundledRunnerSpec, bool) -> BoxFuture<BundledRuntimeReadyResult> + Send + Sync>;
/// Port picker callback `(sticky, fallback) -> port`.
pub type ChoosePortFn = Arc<dyn Fn(Option<u16>, u16) -> BoxFuture<u16> + Send + Sync>;
/// Workspace lookup callback.
pub type WorkspaceLookupFn = Arc<dyn Fn(&str) -> BoxFuture<Option<DesignBoardWorkspace>> + Send + Sync>;
/// Pending start status watch receiver.
type PendingStartRx = watch::Receiver<Option<DesignBoardStatus>>;

/// Dependencies for [`create_design_board_servers`].
pub struct DesignBoardServersDeps {
    /// Supervised job manager.
    pub jobs: Arc<dyn DesignBoardJobs>,
    /// Subscribe to external job state changes.
    pub on_job_change: OnJobChangeFn,
    /// Web app detector.
    pub detect: DetectAppsFn,
    /// Board runtime resolver.
    pub resolve_runtime: ResolveRuntimeFn,
    /// Launch surface fingerprinter.
    pub fingerprint: FingerprintFn,
    /// Setup file & entries discovery.
    pub discover_setup: DiscoverSetupFn,
    /// Optional directory-identity verifier (defaults to [`board_dirs_unchanged`]).
    pub dirs_unchanged: Option<DirsUnchangedFn>,
    /// Optional bundled runtime installer override.
    pub install_bundled_runtime: Option<InstallBundledRuntimeFn>,
    /// Optional bundled runtime readiness verifier override.
    pub verify_bundled_runtime_ready: Option<VerifyBundledRuntimeReadyFn>,
    /// Optional cancel-all-installs hook.
    pub cancel_runtime_installs: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Whether running in a packaged build.
    pub is_packaged: bool,
    /// Persistent device-local records store.
    pub records: DesignAppRecords,
    /// Port picker (`(sticky, fallback) -> port`).
    pub choose_port: ChoosePortFn,
    /// Consent card manager.
    pub consent: Arc<dyn BoardConsentService>,
    /// Desktop view visibility tracker.
    pub views: Arc<dyn BoardViewsPresence>,
    /// Workspace lookup.
    pub workspace: WorkspaceLookupFn,
    /// Workspace mutation gate.
    pub gate: Arc<dyn BoardMutationGate>,
    /// Whether startup process recovery succeeded.
    pub recovery_ready: Arc<dyn Fn() -> BoxFuture<bool> + Send + Sync>,
    /// Base launch environment supplier.
    pub launch_env: Arc<dyn Fn() -> BoardLaunchEnv + Send + Sync>,
    /// `<userData>` directory supplier.
    pub user_data_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Unpacked board runner script path supplier.
    pub runner_path: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Feature flag check (defaults to `true`).
    pub enabled: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Platform name (`"darwin"` / `"linux"`).
    pub platform: String,
    /// Optional injectable clock (epoch ms).
    pub now: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    /// Optional injectable timer scheduler.
    pub timers: Option<Arc<dyn BoardTimerScheduler>>,
    /// Optional toolchain cache clearer for `retry`.
    pub clear_toolchain_cache: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct BoardState {
    workspace_id: String,
    app_root: String,
    framework: Option<FrameworkId>,
    framework_label: Option<String>,
    runtime: DesignBoardRuntime,
    runtime_lock_hash: Option<String>,
    phase: DesignAppPhase,
    since: u64,
    origin: Option<String>,
    port: Option<u16>,
    started_by: Option<DesignStartedBy>,
    exit_code: Option<Option<i32>>,
    signal: Option<String>,
    tail: Option<String>,
    problem: Option<DesignAppProblem>,
    revision: u64,
    job_id: Option<String>,
    last_job_id: Option<String>,
    config_file: Option<PathBuf>,
    exposure_failures: usize,
    pending_start: Option<watch::Receiver<Option<DesignBoardStatus>>>,
    attempt_abort: Option<CancellationToken>,
    forgotten: bool,
}

impl BoardState {
    fn new(workspace_id: &str, app_root: &str, now: u64) -> Self {
        Self {
            workspace_id: workspace_id.to_owned(),
            app_root: app_root.to_owned(),
            framework: None,
            framework_label: None,
            runtime: DesignBoardRuntime::AppVite,
            runtime_lock_hash: None,
            phase: DesignAppPhase::Stopped,
            since: now,
            origin: None,
            port: None,
            started_by: None,
            exit_code: None,
            signal: None,
            tail: None,
            problem: None,
            revision: 0,
            job_id: None,
            last_job_id: None,
            config_file: None,
            exposure_failures: 0,
            pending_start: None,
            attempt_abort: None,
            forgotten: false,
        }
    }

    fn to_public(&self) -> DesignBoardStatus {
        DesignBoardStatus {
            workspace_id: self.workspace_id.clone(),
            app_root: self.app_root.clone(),
            framework: self.framework,
            framework_label: self.framework_label.clone(),
            phase: self.phase,
            since: self.since,
            origin: self.origin.clone(),
            port: self.port,
            started_by: self.started_by,
            exit_code: self.exit_code,
            signal: self.signal.clone(),
            tail: self.tail.clone(),
            problem: self.problem.clone(),
            runtime: self.runtime,
            revision: self.revision,
        }
    }
}

struct ManagerState {
    boards: IndexMap<String, BoardState>,
    session_origins: HashSet<String>,
    next_listener_id: u64,
    listeners: HashMap<u64, Arc<dyn Fn(DesignBoardSnapshot) + Send + Sync>>,
    presence_timers: HashMap<String, u64>,
    poll_timer: Option<u64>,
    polling: bool,
    disposed: bool,
    unsub_jobs: Option<UnsubscribeFn>,
    unsub_presence: Option<UnsubscribeFn>,
}

fn key_of(workspace_id: &str, app_root: &str) -> String {
    format!("{workspace_id}\0{app_root}")
}

/// Lifecycle manager for component card board servers (`DesignBoardServers`).
#[derive(Clone)]
pub struct DesignBoardServers {
    deps: Arc<DesignBoardServersDeps>,
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
    timers: Arc<dyn BoardTimerScheduler>,
    state: Arc<Mutex<ManagerState>>,
}

/// Create and wire a new [`DesignBoardServers`] instance.
pub fn create_design_board_servers(deps: DesignBoardServersDeps) -> DesignBoardServers {
    let now = deps.now.clone().unwrap_or_else(|| Arc::new(epoch_ms));
    let timers: Arc<dyn BoardTimerScheduler> =
        deps.timers.clone().unwrap_or_else(|| Arc::new(TokioBoardTimers::default()));

    let server = DesignBoardServers {
        deps: Arc::new(deps),
        now,
        timers,
        state: Arc::new(Mutex::new(ManagerState {
            boards: IndexMap::new(),
            session_origins: HashSet::new(),
            next_listener_id: 1,
            listeners: HashMap::new(),
            presence_timers: HashMap::new(),
            poll_timer: None,
            polling: false,
            disposed: false,
            unsub_jobs: None,
            unsub_presence: None,
        })),
    };

    // Wire external job change notifications.
    let srv_jobs = server.clone();
    let unsub_jobs = (server.deps.on_job_change)(Arc::new(move |view: DesignJobView| {
        srv_jobs.handle_job_change(view);
    }));

    // Wire presence notifications.
    let srv_pres = server.clone();
    let unsub_presence = server.deps.views.on_presence(Arc::new(move |ws_id: &str, visible_count: usize| {
        srv_pres.handle_presence_change(ws_id, visible_count);
    }));

    if let Ok(mut guard) = server.state.lock() {
        guard.unsub_jobs = Some(unsub_jobs);
        guard.unsub_presence = Some(unsub_presence);
    }

    server
}

impl DesignBoardServers {
    fn now_ms(&self) -> u64 {
        (self.now)()
    }

    fn snapshot_from_guard(guard: &ManagerState, workspace_id: &str) -> DesignBoardSnapshot {
        let boards =
            guard.boards.values().filter(|b| b.workspace_id == workspace_id).map(BoardState::to_public).collect();
        DesignBoardSnapshot { workspace_id: workspace_id.to_owned(), boards }
    }

    fn emit_snapshot(&self, snap: DesignBoardSnapshot) {
        let listeners: Vec<Arc<dyn Fn(DesignBoardSnapshot) + Send + Sync>> =
            self.state.lock().map(|g| g.listeners.values().cloned().collect()).unwrap_or_default();
        for listener in listeners {
            listener(snap.clone());
        }
    }

    fn in_use_runtime_hashes(&self) -> HashSet<String> {
        let Ok(guard) = self.state.lock() else {
            return HashSet::new();
        };
        guard
            .boards
            .values()
            .filter_map(|s| {
                if s.runtime == DesignBoardRuntime::BundledVite
                    && matches!(
                        s.phase,
                        DesignAppPhase::Running | DesignAppPhase::Starting | DesignAppPhase::Installing
                    )
                {
                    s.runtime_lock_hash.clone()
                } else {
                    None
                }
            })
            .collect()
    }

    fn schedule_poll(&self) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        if guard.disposed {
            return;
        }
        let active_phases: Vec<DesignAppPhase> = guard
            .boards
            .values()
            .filter(|b| matches!(b.phase, DesignAppPhase::Starting | DesignAppPhase::Running) && b.job_id.is_some())
            .map(|b| b.phase)
            .collect();
        if active_phases.is_empty() {
            if let Some(handle) = guard.poll_timer.take() {
                self.timers.clear(handle);
            }
            return;
        }
        if guard.poll_timer.is_some() {
            return;
        }
        let interval = if active_phases.contains(&DesignAppPhase::Starting) {
            DESIGN_APP_POLL_STARTING_MS
        } else {
            DESIGN_APP_POLL_RUNNING_MS
        };
        let this = self.clone();
        let handle = self.timers.set(
            Box::new(move || {
                if let Ok(mut g) = this.state.lock() {
                    g.poll_timer = None;
                }
                let srv = this.clone();
                tokio::spawn(async move {
                    srv.run_poll().await;
                });
            }),
            interval,
        );
        guard.poll_timer = Some(handle);
    }

    async fn run_poll(&self) {
        let active_jobs: Vec<(String, String)> = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            if guard.disposed || guard.polling {
                return;
            }
            let jobs: Vec<(String, String)> = guard
                .boards
                .iter()
                .filter_map(|(k, b)| {
                    if matches!(b.phase, DesignAppPhase::Starting | DesignAppPhase::Running) {
                        b.job_id.as_ref().map(|jid| (k.clone(), jid.clone()))
                    } else {
                        None
                    }
                })
                .collect();
            if jobs.is_empty() {
                return;
            }
            guard.polling = true;
            jobs
        };

        let job_ids: Vec<String> = active_jobs.iter().map(|(_, jid)| jid.clone()).collect();
        let sockets_map = self.deps.jobs.design_sockets(&job_ids).await;

        let mut to_stop: Vec<(String, String, DesignAppProblem)> = Vec::new();
        {
            if let Ok(mut guard) = self.state.lock() {
                for (key, job_id) in active_jobs {
                    let Some(board) = guard.boards.get_mut(&key) else {
                        continue;
                    };
                    if board.job_id.as_deref() != Some(job_id.as_str()) {
                        continue;
                    }
                    match sockets_map.get(&job_id) {
                        Some(DesignSocketsReply::Ok(socks)) => {
                            board.exposure_failures = 0;
                            if !exposed_sockets(socks).is_empty() {
                                to_stop.push((
                                    board.workspace_id.clone(),
                                    board.app_root.clone(),
                                    DesignAppProblem::Exposed,
                                ));
                            }
                        }
                        _ => {
                            board.exposure_failures += 1;
                            if board.exposure_failures >= DESIGN_APP_EXPOSURE_FAILURES {
                                to_stop.push((
                                    board.workspace_id.clone(),
                                    board.app_root.clone(),
                                    DesignAppProblem::ExposureUnknown,
                                ));
                            }
                        }
                    }
                }
                guard.polling = false;
            }
        }

        for (ws_id, app_root, prob) in to_stop {
            let _ = self.stop_one(&ws_id, &app_root, Some(prob)).await;
        }
        self.schedule_poll();
    }

    fn handle_job_change(&self, view: DesignJobView) {
        if view.state == DesignJobState::Running {
            return;
        }
        let raw_tail = self.deps.jobs.design_tail(&view.id);
        let tail = last_lines(&raw_tail, TAIL_LINES, TAIL_CHARS);
        let parsed_problem = parse_board_error(&raw_tail);

        let (config_to_remove, snap_to_emit) = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            let Some(board) = guard.boards.values_mut().find(|b| b.job_id.as_deref() == Some(view.id.as_str())) else {
                return;
            };
            // The start that lost its port is still watching this job, and picks another port.
            if board.phase == DesignAppPhase::Starting && lost_port(&raw_tail) {
                return;
            }
            let ws_id = board.workspace_id.clone();
            let cfg = board.config_file.take();
            board.last_job_id = board.job_id.take();
            board.phase = DesignAppPhase::Crashed;
            board.since = self.now_ms();
            board.origin = None;
            board.port = None;
            board.exit_code = Some(view.exit_code);
            board.tail = Some(tail);
            if let Some(prob) = parsed_problem {
                board.problem = Some(prob);
            }
            board.revision += 1;
            let emit = (!board.forgotten).then(|| Self::snapshot_from_guard(&guard, &ws_id));
            (cfg, emit)
        };

        if let Some(cfg) = config_to_remove {
            drop(std::fs::remove_file(cfg));
        }
        if let Some(snap) = snap_to_emit {
            self.emit_snapshot(snap);
        }
        self.schedule_poll();
    }

    fn handle_presence_change(&self, workspace_id: &str, visible_count: usize) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        if let Some(existing) = guard.presence_timers.remove(workspace_id) {
            self.timers.clear(existing);
        }
        if visible_count > 0 {
            return;
        }
        let has_running = guard.boards.values().any(|b| {
            b.workspace_id == workspace_id && matches!(b.phase, DesignAppPhase::Running | DesignAppPhase::Starting)
        });
        if !has_running {
            return;
        }
        let this = self.clone();
        let ws = workspace_id.to_owned();
        let handle = self.timers.set(
            Box::new(move || {
                if let Ok(mut g) = this.state.lock() {
                    g.presence_timers.remove(&ws);
                }
                if this.deps.views.visible(&ws) > 0 {
                    return;
                }
                let targets: Vec<String> = this
                    .state
                    .lock()
                    .map(|g| {
                        g.boards
                            .values()
                            .filter(|b| {
                                b.workspace_id == ws
                                    && matches!(b.phase, DesignAppPhase::Running | DesignAppPhase::Starting)
                            })
                            .map(|b| b.app_root.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                let srv = this.clone();
                tokio::spawn(async move {
                    for app_root in targets {
                        let _ = srv.stop_one(&ws, &app_root, None).await;
                    }
                });
            }),
            DESIGN_APP_PRESENCE_GRACE_MS,
        );
        guard.presence_timers.insert(workspace_id.to_owned(), handle);
    }

    fn update_state(
        &self,
        workspace_id: &str,
        app_root: &str,
        mutate: impl FnOnce(&mut BoardState, u64),
    ) -> DesignBoardStatus {
        let now = self.now_ms();
        let (status, snap_opt) = {
            let Ok(mut guard) = self.state.lock() else {
                return BoardState::new(workspace_id, app_root, now).to_public();
            };
            let key = key_of(workspace_id, app_root);
            // Never recreate a forgotten or removed board entry.
            let Some(board) = guard.boards.get_mut(&key) else {
                return BoardState::new(workspace_id, app_root, now).to_public();
            };
            let prev_phase = board.phase;
            mutate(board, now);
            board.revision += 1;
            if board.phase != prev_phase {
                board.since = now;
            }
            let origin_to_record = board.origin.clone();
            let forgotten = board.forgotten;
            let status = board.to_public();
            if let Some(origin) = origin_to_record {
                guard.session_origins.insert(origin);
            }
            let snap = (!forgotten).then(|| Self::snapshot_from_guard(&guard, workspace_id));
            (status, snap)
        };
        if let Some(snap) = snap_opt {
            self.emit_snapshot(snap);
        }
        self.schedule_poll();
        status
    }

    async fn stop_one(
        &self,
        workspace_id: &str,
        app_root: &str,
        reason: Option<DesignAppProblem>,
    ) -> DesignBoardStatus {
        let (existed, job_id, config_file) = {
            let now = self.now_ms();
            let Ok(mut guard) = self.state.lock() else {
                return BoardState::new(workspace_id, app_root, now).to_public();
            };
            let key = key_of(workspace_id, app_root);
            // Never recreate a forgotten or absent board entry on stop.
            let Some(board) = guard.boards.get_mut(&key) else {
                return BoardState::new(workspace_id, app_root, now).to_public();
            };
            if let Some(ref attempt) = board.attempt_abort {
                attempt.cancel();
            }
            let jid = board.job_id.take();
            if let Some(ref id) = jid {
                board.last_job_id = Some(id.clone());
            }
            let cfg = board.config_file.take();
            (true, jid, cfg)
        };

        if let Some(cfg) = config_file {
            drop(std::fs::remove_file(cfg));
        }
        if let Some(jid) = job_id {
            let _ = self.deps.jobs.stop_design(&jid).await;
        }
        if !existed {
            return BoardState::new(workspace_id, app_root, self.now_ms()).to_public();
        }

        let target_phase = if reason.is_some() { DesignAppPhase::Crashed } else { DesignAppPhase::Stopped };
        self.update_state(workspace_id, app_root, |b, now| {
            b.phase = target_phase;
            b.since = now;
            b.origin = None;
            b.port = None;
            b.problem = reason;
            b.exposure_failures = 0;
        })
    }

    fn is_aborted(&self, workspace_id: &str, app_root: &str, attempt: &CancellationToken) -> bool {
        if attempt.is_cancelled() {
            return true;
        }
        let Ok(guard) = self.state.lock() else {
            return true;
        };
        if guard.disposed {
            return true;
        }
        guard.boards.get(&key_of(workspace_id, app_root)).is_none_or(|b| b.forgotten)
    }

    fn current_public(&self, workspace_id: &str, app_root: &str) -> DesignBoardStatus {
        let now = self.now_ms();
        self.state
            .lock()
            .ok()
            .and_then(|g| g.boards.get(&key_of(workspace_id, app_root)).map(BoardState::to_public))
            .unwrap_or_else(|| BoardState::new(workspace_id, app_root, now).to_public())
    }

    fn refuse(
        &self,
        workspace_id: &str,
        app_root: &str,
        attempt: &CancellationToken,
        problem: DesignAppProblem,
    ) -> DesignBoardStatus {
        if self.is_aborted(workspace_id, app_root, attempt) {
            return self.current_public(workspace_id, app_root);
        }
        self.update_state(workspace_id, app_root, |b, now| {
            b.phase = DesignAppPhase::Stopped;
            b.since = now;
            b.origin = None;
            b.port = None;
            b.problem = Some(problem);
        })
    }

    async fn do_start(&self, input: BoardStartInput, attempt: CancellationToken) -> DesignBoardStatus {
        let ws_id = input.workspace_id.clone();
        let app_root = input.app_root.clone();

        // Link external signal to attempt token.
        let ext_bridge = input.signal.as_ref().map(|ext| {
            let ext_c = ext.clone();
            let att_c = attempt.clone();
            if ext_c.is_cancelled() {
                att_c.cancel();
            }
            tokio::spawn(async move {
                ext_c.cancelled().await;
                att_c.cancel();
            })
        });

        let result = if self.is_aborted(&ws_id, &app_root, &attempt) {
            self.current_public(&ws_id, &app_root)
        } else {
            self.do_start_inner(input, attempt.clone()).await
        };

        if let Some(h) = ext_bridge {
            h.abort();
        }
        result
    }

    async fn do_start_inner(&self, input: BoardStartInput, attempt: CancellationToken) -> DesignBoardStatus {
        let ws_id = &input.workspace_id;
        let app_root = &input.app_root;

        let is_enabled = self.deps.enabled.as_ref().map(|f| f()).unwrap_or(true);
        if !is_enabled || (self.deps.platform != "darwin" && self.deps.platform != "linux") {
            return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::Unavailable);
        }

        // Main M3 (D5): desktop-only check MUST run BEFORE stored board consent.
        let is_remote = input.owner.as_ref().is_some_and(|o| o.kind() == ConsentOwnerKind::Remote);
        if !is_desktop_owner(input.owner.as_ref()) {
            let prob = if is_remote { DesignAppProblem::DesktopOnly } else { DesignAppProblem::ConsentUnavailable };
            return self.refuse(ws_id, app_root, &attempt, prob);
        }

        if !(self.deps.recovery_ready)().await {
            return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::RecoveryFailed);
        }
        if self.is_aborted(ws_id, app_root, &attempt) {
            return self.current_public(ws_id, app_root);
        }

        let ws = (self.deps.workspace)(ws_id).await;
        if self.is_aborted(ws_id, app_root, &attempt) {
            return self.current_public(ws_id, app_root);
        }
        let Some(ws) = ws.filter(|w| w.permission == WorkspacePermission::Full && !w.path.as_os_str().is_empty())
        else {
            return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::NoAccess);
        };

        let apps = (self.deps.detect)(&ws.path).await;
        if self.is_aborted(ws_id, app_root, &attempt) {
            return self.current_public(ws_id, app_root);
        }
        let Some(app) = apps.into_iter().find(|entry| entry.root == *app_root) else {
            return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::NotWeb);
        };
        let fw_label = framework_label(app.framework, app.mock).to_owned();
        if let Ok(mut guard) = self.state.lock()
            && let Some(board) = guard.boards.get_mut(&key_of(ws_id, app_root))
        {
            board.framework = app.framework;
            board.framework_label = Some(fw_label.clone());
        }

        // Pre-card runtime check
        let runtime = match (self.deps.resolve_runtime)(&ws.path, &app).await {
            BoardRuntimeResult::Ok(rt) => rt,
            BoardRuntimeResult::Err(prob) => {
                if self.is_aborted(ws_id, app_root, &attempt) {
                    return self.current_public(ws_id, app_root);
                }
                return self.refuse(ws_id, app_root, &attempt, prob);
            }
        };
        if self.is_aborted(ws_id, app_root, &attempt) {
            return self.current_public(ws_id, app_root);
        }

        let (runtime_kind, runtime_lock_hash, vite_major, node_path, show_install, spec_packages) = match &runtime {
            BoardRuntimeReady::AppVite { node, vite_major, .. } => {
                (DesignBoardRuntime::AppVite, None, *vite_major, node.clone(), false, None)
            }
            BoardRuntimeReady::BundledVite { node, vite_major, spec, needs_install, .. } => (
                DesignBoardRuntime::BundledVite,
                Some(spec.lock_hash.clone()),
                *vite_major,
                node.clone(),
                *needs_install,
                (*needs_install).then(|| spec.packages.clone()),
            ),
        };

        if let Ok(mut guard) = self.state.lock()
            && let Some(board) = guard.boards.get_mut(&key_of(ws_id, app_root))
        {
            board.runtime = runtime_kind;
            board.runtime_lock_hash = runtime_lock_hash.clone();
        }

        let setup_info = (self.deps.discover_setup)(&ws.path, app_root).await;
        if self.is_aborted(ws_id, app_root, &attempt) {
            return self.current_public(ws_id, app_root);
        }
        if setup_info.setup_error == Some(SetupError::BoardSetupDuplicateReact) {
            return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::BoardSetupDuplicateReact);
        }

        let surface_options =
            BoardSurfaceOptions { runtime: Some(runtime_kind), bundled_lock_hash: runtime_lock_hash.clone() };
        let surface = match (self.deps.fingerprint)(&ws.path, app_root, &surface_options).await {
            BoardSurfaceResult::Ok(s) => s,
            BoardSurfaceResult::Problem(p) => {
                if self.is_aborted(ws_id, app_root, &attempt) {
                    return self.current_public(ws_id, app_root);
                }
                return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::LaunchFileUnreadable { file: p.file });
            }
        };
        if self.is_aborted(ws_id, app_root, &attempt) {
            return self.current_public(ws_id, app_root);
        }

        let consent_key = board_consent_key(ws_id, app_root);
        if input.by == DesignStartedBy::Person {
            self.deps.consent.forget_decline(&consent_key);
        }

        let existing_consent = self.deps.records.board_consent_of(ws_id, app_root).await;
        if self.is_aborted(ws_id, app_root, &attempt) {
            return self.current_public(ws_id, app_root);
        }

        // M1: whenever bundled runtime install is needed, ALWAYS prompt with installCommand + packages.
        let needs_consent = show_install
            || existing_consent
                .as_ref()
                .is_none_or(|c| c.fingerprint != surface.fingerprint || c.runtime != runtime_kind);

        let run_command_display = match runtime_kind {
            DesignBoardRuntime::BundledVite => format!("node design-board-runner.mjs (bundled Vite {vite_major})"),
            DesignBoardRuntime::AppVite => format!("node design-board-runner.mjs (Vite {vite_major})"),
        };

        if needs_consent {
            let reason = match existing_consent.as_ref() {
                None => BoardConsentReason::First,
                Some(prev)
                    if show_install && prev.fingerprint == surface.fingerprint && prev.runtime == runtime_kind =>
                {
                    BoardConsentReason::Install
                }
                Some(_) => BoardConsentReason::Changed,
            };
            self.update_state(ws_id, app_root, |b, now| {
                b.phase = DesignAppPhase::Consent;
                b.since = now;
                b.problem = None;
            });
            let card = BoardConsentCard {
                kind: "board".to_owned(),
                chat_id: input.chat_id.clone(),
                workspace_id: ws_id.clone(),
                app_root: app_root.clone(),
                package_name: surface.package_name.clone(),
                framework_label: fw_label.clone(),
                reason,
                runtime: runtime_kind,
                run_command: run_command_display.clone(),
                install_command: show_install.then(|| BUNDLED_RUNTIME_INSTALL_COMMAND.to_owned()),
                packages: spec_packages,
                launch_files: surface.launch_files.clone(),
            };
            let answer = self
                .deps
                .consent
                .request(consent_key, input.by, card, input.owner.clone(), Some(attempt.clone()))
                .await;
            if self.is_aborted(ws_id, app_root, &attempt) {
                return self.current_public(ws_id, app_root);
            }
            match answer {
                BoardConsentResult::Allow => {}
                BoardConsentResult::Decline => {
                    return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::ConsentDeclined);
                }
                BoardConsentResult::Unanswered => {
                    return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::ConsentUnanswered);
                }
                BoardConsentResult::Unavailable => {
                    return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::ConsentUnavailable);
                }
            }

            // Re-hash before persisting approval (S26 / TOCTOU)
            let current_surface = match (self.deps.fingerprint)(&ws.path, app_root, &surface_options).await {
                BoardSurfaceResult::Ok(s) => s,
                BoardSurfaceResult::Problem(p) => {
                    if self.is_aborted(ws_id, app_root, &attempt) {
                        return self.current_public(ws_id, app_root);
                    }
                    return self.refuse(
                        ws_id,
                        app_root,
                        &attempt,
                        DesignAppProblem::LaunchFileUnreadable { file: p.file },
                    );
                }
            };
            if self.is_aborted(ws_id, app_root, &attempt) {
                return self.current_public(ws_id, app_root);
            }
            let install_shown = show_install || existing_consent.as_ref().is_some_and(|c| c.install_shown);
            let saved = self
                .deps
                .records
                .approve_board_shown(
                    ws_id,
                    app_root,
                    runtime_kind,
                    install_shown,
                    &surface.fingerprint,
                    &current_surface.fingerprint,
                )
                .await
                .unwrap_or(false);
            if self.is_aborted(ws_id, app_root, &attempt) {
                return self.current_public(ws_id, app_root);
            }
            if !saved {
                return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::Interrupted);
            }
        }

        let dirs_ok = match &self.deps.dirs_unchanged {
            Some(f) => f(&surface.dirs).await,
            None => board_dirs_unchanged(&surface.dirs),
        };
        if !dirs_ok {
            return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::Interrupted);
        }
        if self.is_aborted(ws_id, app_root, &attempt) {
            return self.current_public(ws_id, app_root);
        }

        let Some(admission) = self.deps.gate.admit(ws_id) else {
            return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::NoAccess);
        };
        let admission_signal = admission.signal;
        let admission_release = admission.release;
        if admission_signal.is_cancelled() {
            attempt.cancel();
        }
        let att_from_adm = attempt.clone();
        let adm_bridge = tokio::spawn(async move {
            admission_signal.cancelled().await;
            att_from_adm.cancel();
        });

        let outcome = async {
            if self.is_aborted(ws_id, app_root, &attempt) {
                return self.current_public(ws_id, app_root);
            }

            // M4: install bundled runtime AFTER consent & dirsUnchanged, INSIDE gate.admit, BEFORE choosePort.
            let (vite_entry, react_plugin_entry, runtime_node_modules_dir, shims_dir) = match &runtime {
                BoardRuntimeReady::AppVite { vite_entry, .. } => (vite_entry.clone(), None, None, None),
                BoardRuntimeReady::BundledVite {
                    node,
                    npm,
                    spec,
                    runtime_dir,
                    e2e_node_modules,
                    ready_runtime,
                    ..
                } => {
                    if ready_runtime.is_some() {
                        let check = match &self.deps.verify_bundled_runtime_ready {
                            Some(f) => f(runtime_dir, spec, self.deps.is_packaged).await,
                            None => is_bundled_runtime_ready(runtime_dir, spec, self.deps.is_packaged),
                        };
                        if self.is_aborted(ws_id, app_root, &attempt) {
                            return self.current_public(ws_id, app_root);
                        }
                        let BundledRuntimeReadyResult::Ready(still) = check else {
                            // M1: readiness flipped after consent skipped -> never install unprompted.
                            return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::Interrupted);
                        };
                        (
                            still.vite_entry,
                            Some(still.react_plugin_entry),
                            Some(still.node_modules_dir),
                            Some(spec.shims_dir.clone()),
                        )
                    } else {
                        self.update_state(ws_id, app_root, |b, now| {
                            b.phase = DesignAppPhase::Installing;
                            b.since = now;
                            b.started_by = Some(input.by);
                            b.problem = None;
                            b.tail = None;
                            b.exit_code = None;
                        });
                        let base = (self.deps.launch_env)();
                        let mut bin_dirs = Vec::new();
                        if let Some(d) = node.parent() {
                            bin_dirs.push(d.to_path_buf());
                        }
                        if let Some(d) = npm.as_ref().and_then(|p| p.parent()) {
                            bin_dirs.push(d.to_path_buf());
                        }
                        let install_env = launch_environment(&base.env, &bin_dirs, &base.provider_keys);
                        let srv_hashes = self.clone();
                        let install_input = InstallBundledBoardRuntimeInput {
                            user_data_dir: (self.deps.user_data_dir)(),
                            spec: spec.clone(),
                            is_packaged: self.deps.is_packaged,
                            npm: npm.clone(),
                            env: install_env,
                            e2e_node_modules: e2e_node_modules.clone(),
                            signal: Some(attempt.clone()),
                            get_in_use_hashes: Some(Arc::new(move || srv_hashes.in_use_runtime_hashes())),
                            now: None,
                            timeout_ms: None,
                            stale_tmp_age_ms: None,
                            run_npm_ci: None,
                            await_prune_for_test: false,
                            on_settled_for_test: None,
                        };
                        let installed = match &self.deps.install_bundled_runtime {
                            Some(f) => f(install_input).await,
                            None => install_bundled_board_runtime(install_input).await,
                        };
                        if self.is_aborted(ws_id, app_root, &attempt) {
                            return self.current_public(ws_id, app_root);
                        }
                        match installed {
                            BundledRuntimeInstallResult::Ok {
                                vite_entry,
                                react_plugin_entry,
                                node_modules_dir,
                                ..
                            } => (
                                vite_entry,
                                Some(react_plugin_entry),
                                Some(node_modules_dir),
                                Some(spec.shims_dir.clone()),
                            ),
                            BundledRuntimeInstallResult::Err(prob) => {
                                return self.refuse(ws_id, app_root, &attempt, prob);
                            }
                        }
                    }
                }
            };

            // The port is free when it is picked, but another board or app can take it before this one
            // listens. Then it is picked again: the winner answers on the port by now.
            let mut port_clashes = 0;
            'port: loop {
                let sticky = self.deps.records.board_port_of(ws_id, app_root).await;
                if self.is_aborted(ws_id, app_root, &attempt) {
                    return self.current_public(ws_id, app_root);
                }
                let port = (self.deps.choose_port)(sticky, BOARD_FALLBACK_PORT).await;
                if self.is_aborted(ws_id, app_root, &attempt) {
                    return self.current_public(ws_id, app_root);
                }

                let cache_dir = app_board_cache_dir(&(self.deps.user_data_dir)(), ws_id, app_root);
                if std::fs::create_dir_all(&cache_dir).is_err()
                    || std::fs::set_permissions(&cache_dir, std::fs::Permissions::from_mode(0o700)).is_err()
                {
                    return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::Unavailable);
                }
                if self.is_aborted(ws_id, app_root, &attempt) {
                    return self.current_public(ws_id, app_root);
                }

                let config_file = cache_dir.join(format!("board-config-{}.json", self.now_ms()));
                let mut cfg_map = serde_json::Map::new();
                cfg_map.insert(
                    "mode".to_owned(),
                    serde_json::json!(match runtime_kind {
                        DesignBoardRuntime::AppVite => "app-vite",
                        DesignBoardRuntime::BundledVite => "bundled-vite",
                    }),
                );
                cfg_map.insert("workspaceRoot".to_owned(), serde_json::json!(ws.path.to_string_lossy()));
                cfg_map.insert("appRoot".to_owned(), serde_json::json!(surface.dirs.app.to_string_lossy()));
                cfg_map.insert("cacheDir".to_owned(), serde_json::json!(cache_dir.to_string_lossy()));
                cfg_map.insert("viteEntry".to_owned(), serde_json::json!(vite_entry.to_string_lossy()));
                cfg_map.insert("viteMajor".to_owned(), serde_json::json!(vite_major));
                cfg_map.insert("port".to_owned(), serde_json::json!(port));
                if let Some(ref s) = shims_dir {
                    cfg_map.insert("shimsDir".to_owned(), serde_json::json!(s.to_string_lossy()));
                }
                if let Some(ref rp) = react_plugin_entry {
                    cfg_map.insert("reactPluginEntry".to_owned(), serde_json::json!(rp.to_string_lossy()));
                }
                if let Some(ref nm) = runtime_node_modules_dir {
                    cfg_map.insert("runtimeNodeModulesDir".to_owned(), serde_json::json!(nm.to_string_lossy()));
                }
                if let Some(ref sf) = setup_info.setup_file {
                    cfg_map.insert("setupFile".to_owned(), serde_json::json!(sf.to_string_lossy()));
                }
                if let Some(ref entries) = setup_info.entries {
                    cfg_map.insert("entries".to_owned(), serde_json::json!(entries));
                }
                let cfg_bytes = serde_json::Value::Object(cfg_map).to_string();
                if write_file_0600(&config_file, cfg_bytes.as_bytes()).is_err() {
                    return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::Unavailable);
                }

                if let Ok(mut guard) = self.state.lock()
                    && let Some(board) = guard.boards.get_mut(&key_of(ws_id, app_root))
                {
                    board.config_file = Some(config_file.clone());
                }
                if self.is_aborted(ws_id, app_root, &attempt) {
                    drop(std::fs::remove_file(&config_file));
                    return self.current_public(ws_id, app_root);
                }

                let base = (self.deps.launch_env)();
                let bin_dirs = node_path.parent().map(|d| vec![d.to_path_buf()]).unwrap_or_default();
                let env = launch_environment(&base.env, &bin_dirs, &base.provider_keys);

                self.update_state(ws_id, app_root, |b, now| {
                    b.phase = DesignAppPhase::Starting;
                    b.since = now;
                    b.started_by = Some(input.by);
                    b.problem = None;
                    b.tail = None;
                    b.exit_code = None;
                });

                let job = match self.deps.jobs.start_design(StartDesignJobInput {
                    workspace_id: ws_id.clone(),
                    app_root: app_root.clone(),
                    cwd: surface.dirs.app.clone(),
                    file: node_path.clone(),
                    args: vec![
                        (self.deps.runner_path)().to_string_lossy().into_owned(),
                        "--config".to_owned(),
                        config_file.to_string_lossy().into_owned(),
                    ],
                    display: run_command_display.clone(),
                    description: format!("Component board ({app_root})"),
                    env,
                }) {
                    Ok(j) => j,
                    Err(StartDesignJobError::JobLimit) => {
                        drop(std::fs::remove_file(&config_file));
                        return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::JobLimit);
                    }
                    Err(StartDesignJobError::Other(_)) => {
                        drop(std::fs::remove_file(&config_file));
                        return self.refuse(ws_id, app_root, &attempt, DesignAppProblem::Unavailable);
                    }
                };

                if let Ok(mut guard) = self.state.lock()
                    && let Some(board) = guard.boards.get_mut(&key_of(ws_id, app_root))
                {
                    board.job_id = Some(job.id.clone());
                    board.last_job_id = Some(job.id.clone());
                }

                if self.is_aborted(ws_id, app_root, &attempt) {
                    return self.stop_one(ws_id, app_root, None).await;
                }

                let current_job_matches = || -> bool {
                    self.state
                        .lock()
                        .ok()
                        .and_then(|g| g.boards.get(&key_of(ws_id, app_root)).and_then(|b| b.job_id.clone()))
                        .as_deref()
                        == Some(job.id.as_str())
                };

                let deadline = self.now_ms().saturating_add(BOARD_READY_TIMEOUT_MS);
                while self.now_ms() <= deadline {
                    if self.is_aborted(ws_id, app_root, &attempt) || !current_job_matches() {
                        if current_job_matches() {
                            return self.stop_one(ws_id, app_root, None).await;
                        }
                        return self.current_public(ws_id, app_root);
                    }
                    let current_job = self.deps.jobs.get_design(&job.id);
                    let raw_tail = self.deps.jobs.design_tail(&job.id);
                    if current_job.as_ref().is_none_or(|j| j.state != DesignJobState::Running) {
                        if self.is_aborted(ws_id, app_root, &attempt) || !current_job_matches() {
                            return self.current_public(ws_id, app_root);
                        }
                        drop(std::fs::remove_file(&config_file));
                        if port_clashes < MAX_PORT_CLASHES && lost_port(&raw_tail) {
                            port_clashes += 1;
                            continue 'port;
                        }
                        let err_prob = parse_board_error(&raw_tail);
                        return self.update_state(ws_id, app_root, |b, now| {
                            b.last_job_id = Some(job.id.clone());
                            b.job_id = None;
                            b.config_file = None;
                            b.phase = DesignAppPhase::Crashed;
                            b.since = now;
                            b.exit_code = Some(current_job.as_ref().and_then(|j| j.exit_code));
                            b.tail = Some(last_lines(&raw_tail, TAIL_LINES, TAIL_CHARS));
                            b.problem = err_prob;
                        });
                    }

                    if let Some(ready) = parse_ready_origin(&raw_tail, port) {
                        let sock_map = self.deps.jobs.design_sockets(std::slice::from_ref(&job.id)).await;
                        if self.is_aborted(ws_id, app_root, &attempt) || !current_job_matches() {
                            if current_job_matches() {
                                return self.stop_one(ws_id, app_root, None).await;
                            }
                            return self.current_public(ws_id, app_root);
                        }
                        if let Some(DesignSocketsReply::Ok(socks)) = sock_map.get(&job.id)
                            && !exposed_sockets(socks).is_empty()
                        {
                            return self.stop_one(ws_id, app_root, Some(DesignAppProblem::Exposed)).await;
                        }
                        drop(self.deps.records.set_board_port(ws_id, app_root, ready.port).await);
                        if self.is_aborted(ws_id, app_root, &attempt) || !current_job_matches() {
                            if current_job_matches() {
                                return self.stop_one(ws_id, app_root, None).await;
                            }
                            return self.current_public(ws_id, app_root);
                        }
                        return self.update_state(ws_id, app_root, |b, now| {
                            b.phase = DesignAppPhase::Running;
                            b.since = now;
                            b.origin = Some(ready.origin);
                            b.port = Some(ready.port);
                            b.problem = None;
                            b.exposure_failures = 0;
                        });
                    }

                    // Wait 50ms via scheduler, wake early on attempt abort.
                    let (wake_tx, wake_rx) = tokio::sync::oneshot::channel::<()>();
                    let handle = self.timers.set(
                        Box::new(move || {
                            let _ignored = wake_tx.send(());
                        }),
                        50,
                    );
                    tokio::select! {
                        _ = wake_rx => {}
                        () = attempt.cancelled() => {
                            self.timers.clear(handle);
                        }
                    }
                }

                if self.is_aborted(ws_id, app_root, &attempt) || !current_job_matches() {
                    if current_job_matches() {
                        return self.stop_one(ws_id, app_root, None).await;
                    }
                    return self.current_public(ws_id, app_root);
                }
                let tail = last_lines(&self.deps.jobs.design_tail(&job.id), TAIL_LINES, TAIL_CHARS);
                return self.stop_one(ws_id, app_root, Some(DesignAppProblem::NotReady { tail })).await;
            }
        }
        .await;

        adm_bridge.abort();
        admission_release();
        outcome
    }

    async fn await_pending(mut rx: watch::Receiver<Option<DesignBoardStatus>>) -> Option<DesignBoardStatus> {
        loop {
            if let Some(status) = rx.borrow().clone() {
                return Some(status);
            }
            if rx.changed().await.is_err() {
                return rx.borrow().clone();
            }
        }
    }

    /// Snapshot of all boards for `workspace_id`. Never auto-starts (`S411`).
    pub async fn snapshot(&self, workspace_id: &str) -> DesignBoardSnapshot {
        self.state
            .lock()
            .map(|g| Self::snapshot_from_guard(&g, workspace_id))
            .unwrap_or_else(|_| DesignBoardSnapshot { workspace_id: workspace_id.to_owned(), boards: Vec::new() })
    }

    /// Current status of one board, or `None` if never touched.
    pub fn status_of(&self, workspace_id: &str, app_root: &str) -> Option<DesignBoardStatus> {
        self.state.lock().ok()?.boards.get(&key_of(workspace_id, app_root)).map(BoardState::to_public)
    }

    /// Explicitly start a component board server.
    pub async fn start(&self, input: BoardStartInput) -> DesignBoardStatus {
        let ws_id = input.workspace_id.clone();
        let app_root = input.app_root.clone();
        let pending_rx = {
            let now = self.now_ms();
            let Ok(mut guard) = self.state.lock() else {
                return BoardState::new(&ws_id, &app_root, now).to_public();
            };
            let key = key_of(&ws_id, &app_root);
            let board = guard.boards.entry(key).or_insert_with(|| BoardState::new(&ws_id, &app_root, now));
            if board.phase == DesignAppPhase::Running && board.origin.is_some() {
                return board.to_public();
            }
            if let Some(ref rx) = board.pending_start {
                rx.clone()
            } else {
                let (tx, rx) = watch::channel(None);
                let attempt = CancellationToken::new();
                if input.signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
                    attempt.cancel();
                }
                board.pending_start = Some(rx.clone());
                board.attempt_abort = Some(attempt.clone());
                let this = self.clone();
                let ws_c = ws_id.clone();
                let ar_c = app_root.clone();
                tokio::spawn(async move {
                    let status = this.do_start(input, attempt).await;
                    if let Ok(mut g) = this.state.lock()
                        && let Some(b) = g.boards.get_mut(&key_of(&ws_c, &ar_c))
                    {
                        b.attempt_abort = None;
                        b.pending_start = None;
                    }
                    let _ignored = tx.send(Some(status));
                });
                rx
            }
        };

        Self::await_pending(pending_rx).await.unwrap_or_else(|| self.current_public(&ws_id, &app_root))
    }

    /// Stop a board (cancelling any pending consent or start cleanly).
    pub async fn stop(&self, workspace_id: &str, app_root: &str) -> DesignBoardStatus {
        let pending = self
            .state
            .lock()
            .ok()
            .and_then(|g| g.boards.get(&key_of(workspace_id, app_root)).and_then(|b| b.pending_start.clone()));
        let stopped = self.stop_one(workspace_id, app_root, None).await;
        if let Some(rx) = pending {
            let _ = Self::await_pending(rx).await;
        }
        self.status_of(workspace_id, app_root).unwrap_or(stopped)
    }

    /// Stop then start a board (without wiping remembered consent declines).
    pub async fn restart(&self, input: BoardStartInput) -> DesignBoardStatus {
        let pending = self.state.lock().ok().and_then(|g| {
            g.boards.get(&key_of(&input.workspace_id, &input.app_root)).and_then(|b| b.pending_start.clone())
        });
        let _ = self.stop_one(&input.workspace_id, &input.app_root, None).await;
        if let Some(rx) = pending {
            let _ = Self::await_pending(rx).await;
        }
        self.start(input).await
    }

    /// Clear toolchain cache and retry starting as `person`.
    pub async fn retry(&self, input: BoardRetryInput) -> DesignBoardStatus {
        if let Some(ref clear) = self.deps.clear_toolchain_cache {
            clear();
        }
        self.start(BoardStartInput {
            chat_id: input.chat_id,
            workspace_id: input.workspace_id,
            app_root: input.app_root,
            by: DesignStartedBy::Person,
            owner: input.owner,
            signal: input.signal,
        })
        .await
    }

    /// Read bounded logs from the current or last job (survives crash).
    pub async fn logs(
        &self,
        workspace_id: &str,
        app_root: &str,
        after: Option<usize>,
        max_bytes: Option<usize>,
    ) -> DesignBoardLogs {
        let job_id = self.state.lock().ok().and_then(|g| {
            let b = g.boards.get(&key_of(workspace_id, app_root))?;
            b.job_id.clone().or_else(|| b.last_job_id.clone())
        });
        let Some(job_id) = job_id else {
            return DesignBoardLogs { run: None, text: String::new(), from: 0, next: 0, end: 0, truncated: false };
        };
        let capped = max_bytes.unwrap_or(DESIGN_APP_LOG_MAX_BYTES).clamp(1, DESIGN_APP_LOG_MAX_BYTES);
        let read = self.deps.jobs.read_design_log(&job_id, after.unwrap_or(0), capped).await;
        DesignBoardLogs {
            run: Some(job_id),
            text: read.text,
            from: read.from,
            next: read.next,
            end: read.end,
            truncated: read.truncated,
        }
    }

    /// Running board origin lookup (`M5`, `S408`). Returns `None` once stopped.
    pub fn board_for_origin(&self, origin: &str) -> Option<BoardOriginInfo> {
        let guard = self.state.lock().ok()?;
        guard.boards.values().find(|s| s.phase == DesignAppPhase::Running && s.origin.as_deref() == Some(origin)).map(
            |s| BoardOriginInfo { workspace_id: s.workspace_id.clone(), app_root: s.app_root.clone(), server: "board" },
        )
    }

    /// True for any board origin started during this session, even after stopping (`S29`, `M5`).
    pub fn is_board_origin(&self, origin: &str) -> bool {
        self.state.lock().map(|g| g.session_origins.contains(origin)).unwrap_or(false)
    }

    /// Running board roots for save-watch syncing (`m5`).
    pub fn running_roots(&self, workspace_id: &str) -> Vec<RunningBoardRoot> {
        self.state
            .lock()
            .map(|g| {
                g.boards
                    .values()
                    .filter(|b| b.workspace_id == workspace_id && b.phase == DesignAppPhase::Running)
                    .map(|b| RunningBoardRoot { app_root: b.app_root.clone(), since: b.since })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Subscribe to board status snapshots.
    pub fn on_change(&self, listener: Arc<dyn Fn(DesignBoardSnapshot) + Send + Sync>) -> UnsubscribeFn {
        let id = {
            let Ok(mut guard) = self.state.lock() else {
                return Box::new(|| {});
            };
            let id = guard.next_listener_id;
            guard.next_listener_id += 1;
            guard.listeners.insert(id, listener);
            id
        };
        let state = Arc::clone(&self.state);
        Box::new(move || {
            if let Ok(mut guard) = state.lock() {
                guard.listeners.remove(&id);
            }
        })
    }

    /// Alias of [`Self::on_change`].
    pub fn on_status(&self, listener: Arc<dyn Fn(DesignBoardSnapshot) + Send + Sync>) -> UnsubscribeFn {
        self.on_change(listener)
    }

    /// Stop all boards, clear consent & records, and delete userData board cache for `workspace_id`.
    pub async fn forget_workspace(&self, workspace_id: &str) {
        let (matching, pending_runs) = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            if let Some(timer) = guard.presence_timers.remove(workspace_id) {
                self.timers.clear(timer);
            }
            let mut matching: Vec<(String, String)> = Vec::new();
            let mut pending: Vec<watch::Receiver<Option<DesignBoardStatus>>> = Vec::new();
            for board in guard.boards.values_mut() {
                if board.workspace_id == workspace_id {
                    board.forgotten = true;
                    if let Some(ref rx) = board.pending_start {
                        pending.push(rx.clone());
                    }
                    matching.push((board.workspace_id.clone(), board.app_root.clone()));
                }
            }
            (matching, pending)
        };

        self.deps.consent.close_all(&format!("{workspace_id}\0"));

        for (ws_id, app_root) in &matching {
            let _ = self.stop_one(ws_id, app_root, None).await;
        }
        for rx in pending_runs {
            let _ = Self::await_pending(rx).await;
        }
        for (ws_id, app_root) in &matching {
            let still_has_job = self
                .state
                .lock()
                .ok()
                .and_then(|g| g.boards.get(&key_of(ws_id, app_root)).and_then(|b| b.job_id.clone()))
                .is_some();
            if still_has_job {
                let _ = self.stop_one(ws_id, app_root, None).await;
            }
            if let Ok(mut guard) = self.state.lock() {
                guard.boards.shift_remove(&key_of(ws_id, app_root));
            }
        }

        drop(self.deps.records.forget_workspace(workspace_id).await);
        let cache_root = workspace_board_cache_dir(&(self.deps.user_data_dir)(), workspace_id);
        drop(std::fs::remove_dir_all(cache_root));
    }

    /// Stop all active/starting/installing/consent boards and cancel in-flight installs.
    pub async fn stop_all(&self) {
        if let Some(ref cancel) = self.deps.cancel_runtime_installs {
            cancel();
        }
        let targets: Vec<(String, String, Option<PendingStartRx>)> = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            for (_, timer) in guard.presence_timers.drain() {
                self.timers.clear(timer);
            }
            guard
                .boards
                .values()
                .filter(|s| {
                    matches!(
                        s.phase,
                        DesignAppPhase::Running
                            | DesignAppPhase::Starting
                            | DesignAppPhase::Installing
                            | DesignAppPhase::Consent
                    )
                })
                .map(|s| (s.workspace_id.clone(), s.app_root.clone(), s.pending_start.clone()))
                .collect()
        };
        for (ws_id, app_root, pending) in targets {
            let _ = self.stop_one(&ws_id, &app_root, None).await;
            if let Some(rx) = pending {
                let _ = Self::await_pending(rx).await;
            }
        }
    }

    /// Dispose timers, subscriptions, and abort active start attempts.
    pub fn dispose(&self) {
        let (unsub_jobs, unsub_presence) = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            guard.disposed = true;
            for board in guard.boards.values() {
                if let Some(ref att) = board.attempt_abort {
                    att.cancel();
                }
            }
            if let Some(timer) = guard.poll_timer.take() {
                self.timers.clear(timer);
            }
            for (_, timer) in guard.presence_timers.drain() {
                self.timers.clear(timer);
            }
            (guard.unsub_jobs.take(), guard.unsub_presence.take())
        };
        if let Some(ref cancel) = self.deps.cancel_runtime_installs {
            cancel();
        }
        if let Some(u) = unsub_jobs {
            u();
        }
        if let Some(u) = unsub_presence {
            u();
        }
    }
}
