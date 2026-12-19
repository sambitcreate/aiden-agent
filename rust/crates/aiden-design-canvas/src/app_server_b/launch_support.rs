//! Coordinator support types for Design App Servers, unified onto canonical
//! `app_server_a::{app_consent, app_launch_core, app_fingerprint, app_attach, app_records, listening_ports}`
//! and `tokio_util::sync::CancellationToken`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, SystemClock};
use aiden_design_core::design_app::{
    DesignAppCandidate, DesignAppPhase, DesignAppProblem, DesignAppSource, DesignAppStatus, DesignAppsTarget,
    PackageManagerName, ToolchainProblem,
};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

pub use crate::app_server_a::app_attach::{
    ATTACH_EXCLUDED_PORTS, AttachCheck, AttachLstatInfo, AttachProblem, AttachRecheck, AttachScanDeps,
    CheckAttachInput, DesignAppRunningServer, OwnedPidsFn, RealAttachScanDeps, RebindHolderInput, RebindResult,
    ReboundHolder, RunningServerWhy, ScanRunningServersInput, ScanRunningServersResult, attach_origin, attach_origins,
    check_attach, deepest_root, find_rebind, parse_attach_url, rebind_holder, recheck_attached, scan_running_servers,
};
pub use crate::app_server_a::app_consent::{
    AbortController, AbortSignal, AttachConsentCard, BoardConsentCard, CONSENT_CHANNEL, CONSENT_CLOSED_CHANNEL,
    ConsentAnswerOwner, ConsentCard, ConsentPackageEntry, ConsentRequestInput, ConsentScriptEntry,
    DESIGN_APP_CONSENT_TIMEOUT_MS, DesignAppConsent, DesignAppConsentBy, DesignAppConsentOwner, DesignAppConsentResult,
    LaunchConsentCard, ScaffoldConsentCard, UnsubscribeFn, attach_consent_key, board_consent_key, is_desktop_owner,
    scaffold_consent_key,
};
pub use crate::app_server_a::app_fingerprint::{
    HashResult, LaunchDirIds, LaunchDirs, LaunchScriptEntry, LaunchSurfaceOutcome, LaunchSurfaceProblem,
    LaunchSurfaceRead, folder_identity, hash_bounded, launch_dirs_unchanged, read_launch_surface,
    written_mock_launch_fingerprint,
};
pub use crate::app_server_a::app_launch_core::{
    HasAddress, InstallDecision, InstallRecordLike, LaunchPlan, LaunchPlanOptions, LaunchSurface, NeedsInstallInput,
    exposed_sockets, install_only_added_lockfile, is_address_in_use, last_lines, launch_environment,
    launch_fingerprint, launch_fingerprint_input, launch_plan, missing_module_hint, needs_install, provider_key_names,
    ready_port, runs_framework_cli, script_sets_host, script_sets_port,
};
pub use crate::app_server_a::app_records::{
    AttachRecordInput, DESIGN_APP_RECORD_CAPS, DesignAppAttachRecord, DesignAppConsentRecord, DesignAppInstallRecord,
    DesignAppRecordCaps, DesignAppRecords as FileDesignAppRecords, DesignBoardConsentRecord, DesignBoardRuntime,
    InstallRecordInput, InstallRecordState,
};
pub use crate::app_server_a::listening_ports::{
    DefaultSocketReaderDeps, EnvironmentMarks, JobSockets, PidSocket, ProcessRow, SocketAddress, SocketReaderDeps,
    default_socket_reader_deps, is_loopback_address, job_process_tree, listening_sockets_by_process,
    process_environment_marks, process_subtree, process_table, read_job_sockets,
};

use super::mock_app_core::{DesignMockKind, DesignMockOffer};
use super::server_core::{DetectedApp, PackageManagerInfo, PackageManagerSource};

/// Boxed `Send` future alias used across async service traits.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Workspace gate permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkspacePermission {
    /// Full read/write access.
    Full,
    /// Ask before writes.
    Ask,
    /// Read-only access.
    ReadOnly,
    /// No access.
    None,
}

/// Workspace metadata passed into `DesignAppServers`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignWorkspace {
    /// Workspace identifier.
    pub id: String,
    /// Folder path on disk, if any.
    pub path: Option<String>,
    /// Access permission.
    pub permission: WorkspacePermission,
}

/// Who initiated an action (`"person"` or `"aiden"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionActor {
    /// The user via UI controls.
    Person,
    /// Aiden via the `design_app` tool.
    Aiden,
}

impl ActionActor {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Aiden => "aiden",
        }
    }

    /// Convert to canonical `app_server_a::app_consent::DesignAppConsentBy`.
    pub fn to_consent_by(self) -> DesignAppConsentBy {
        match self {
            Self::Person => DesignAppConsentBy::Person,
            Self::Aiden => DesignAppConsentBy::Aiden,
        }
    }
}

/// User's answer from a consent card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignAppConsentAnswer {
    /// Allow.
    Allow,
    /// Decline.
    Decline,
}

impl DesignAppConsentAnswer {
    /// Canonical wire string accepted by `app_server_a::app_consent::DesignAppConsent::answer`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Decline => "decline",
        }
    }
}

/// The snapshot's `mock` field: the offer, plus a toolchain problem the last scaffold hit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignMockState {
    /// Underlying offer.
    #[serde(flatten)]
    pub offer: DesignMockOffer,
    /// Optional toolchain problem from last scaffold attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<ToolchainProblem>,
}

/// Snapshot of a workspace's design apps (includes `mock` offer state).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAppsSnapshot {
    /// Workspace id.
    pub workspace_id: String,
    /// Target mode.
    pub target: DesignAppsTarget,
    /// Known app statuses.
    pub apps: Vec<DesignAppStatus>,
    /// Web app candidates.
    pub candidates: Vec<DesignAppCandidate>,
    /// Chosen roots in `.aiden/canvas.json`.
    pub chosen: Vec<String>,
    /// Optional design-app offer when no web app exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mock: Option<DesignMockState>,
}

/// One log read answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAppLogs {
    /// Run id (`jobId`), absent before the app's first run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// Log text slice.
    pub text: String,
    /// Byte offset where `text` starts.
    pub from: usize,
    /// Byte offset cursor for the next read.
    pub next: usize,
    /// Total bytes emitted by this run so far.
    pub end: usize,
    /// Whether older output was dropped or cursor came from another run.
    pub truncated: bool,
}

/// Result of `running()` scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAppRunningScan {
    /// Workspace id.
    pub workspace_id: String,
    /// Whether scan succeeded.
    pub ok: bool,
    /// Whether process/socket table was partial.
    pub incomplete: bool,
    /// Discovered servers.
    pub servers: Vec<DesignAppRunningServer>,
}

/// Placement outcome for a scaffolded design app's `/` frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScaffoldPlacement {
    /// Placed `/` on the canvas.
    Placed,
    /// Already on the canvas.
    Already,
    /// Start hasn't reached running yet; kept pending for one retry.
    Pending,
    /// Refused or not placed.
    None,
}

/// Result of `scaffold()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum DesignAppScaffoldResult {
    /// Newly scaffolded design app.
    #[serde(rename_all = "camelCase")]
    Scaffolded {
        /// Folder name (e.g. `design-app`).
        root: String,
        /// Mock kind (`react-nonweb` or `starter`).
        kind: DesignMockKind,
        /// Start status of the new app.
        app: DesignAppStatus,
        /// Home frame placement state.
        placed: ScaffoldPlacement,
        /// Configured aliases.
        aliases: BTreeMap<String, String>,
        /// Configured stubs.
        stubs: BTreeMap<String, String>,
        /// Exposed globals.
        globals: Vec<String>,
        /// `"drafted"` or `"starter"`.
        design_md: String,
        /// Style sources used to draft DESIGN.md.
        style_sources: Vec<String>,
    },
    /// Workspace already has a design app.
    Existing {
        /// Existing design app root.
        root: String,
        /// Current app status.
        app: DesignAppStatus,
    },
    /// Scaffold stopped with a problem.
    Problem {
        /// Problem detail.
        problem: DesignAppProblem,
    },
}

/// Convert `app_server_a::app_attach::AttachProblem` into `DesignAppProblem`.
pub fn attach_problem_to_design_app_problem(value: AttachProblem) -> DesignAppProblem {
    match value {
        AttachProblem::AttachNotLoopback => DesignAppProblem::AttachNotLoopback,
        AttachProblem::AttachUnreachable => DesignAppProblem::AttachUnreachable,
        AttachProblem::AttachNotInApp => DesignAppProblem::AttachNotInApp,
    }
}

/// Whether `address` is IPv4 loopback (`127.0.0.0/8` or `::ffff:127.x.x.x`).
pub fn is_ipv4_loopback(address: &str) -> bool {
    let bare = address.trim().trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<std::net::Ipv4Addr>() {
        return ip.octets()[0] == 127;
    }
    if let Ok(ip6) = bare.parse::<std::net::Ipv6Addr>()
        && let Some(v4) = ip6.to_ipv4_mapped()
    {
        return v4.octets()[0] == 127;
    }
    false
}

// ── Cancellation (built on tokio_util::sync::CancellationToken) ─────────────

/// Cooperative cancellation token wrapping `tokio_util::sync::CancellationToken`
/// with an optional abort reason (e.g. `"stop"` vs `"gate"`).
#[derive(Clone, Default)]
pub struct CancelToken {
    token: CancellationToken,
    inner: Arc<Mutex<CancelMeta>>,
}

#[derive(Default)]
struct CancelMeta {
    reason: Option<String>,
    next_id: u64,
    listeners: Vec<(u64, Box<dyn FnOnce() + Send>)>,
}

impl CancelToken {
    /// Creates a new non-aborted token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Access the underlying `tokio_util::sync::CancellationToken`.
    pub fn as_cancellation_token(&self) -> &CancellationToken {
        &self.token
    }

    /// Cancels the token with an optional reason. No-op if already cancelled.
    pub fn abort(&self, reason: Option<&str>) {
        if self.token.is_cancelled() {
            return;
        }
        let listeners = {
            let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.token.is_cancelled() {
                return;
            }
            guard.reason = reason.map(ToOwned::to_owned);
            self.token.cancel();
            std::mem::take(&mut guard.listeners)
        };
        for (_, cb) in listeners {
            cb();
        }
    }

    /// Whether cancelled.
    pub fn is_aborted(&self) -> bool {
        self.token.is_cancelled()
    }

    /// Abort reason if cancelled.
    pub fn reason(&self) -> Option<String> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).reason.clone()
    }

    /// Registers a one-shot callback invoked on cancel. If already cancelled, invokes immediately.
    pub fn on_abort(&self, cb: Box<dyn FnOnce() + Send>) -> Option<u64> {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.token.is_cancelled() {
            drop(guard);
            cb();
            return None;
        }
        guard.next_id = guard.next_id.saturating_add(1);
        let id = guard.next_id;
        guard.listeners.push((id, cb));
        Some(id)
    }

    /// Removes a previously registered callback by id.
    pub fn remove_listener(&self, id: u64) {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.listeners.retain(|(existing, _)| *existing != id);
    }

    /// Completes when cancelled.
    pub async fn cancelled(&self) {
        self.token.cancelled().await;
    }

    /// Bridges this token to an `app_server_a::app_consent::AbortSignal`.
    pub fn to_abort_signal(&self) -> AbortSignal {
        if self.is_aborted() {
            return AbortController::aborted_signal();
        }
        let ctrl = AbortController::new();
        let sig = ctrl.signal();
        let ctrl_cb = ctrl.clone();
        let _ = self.on_abort(Box::new(move || {
            ctrl_cb.abort();
        }));
        sig
    }
}

/// Error returned when `race_cancel` is cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CancelAborted;

/// Races a future against a `CancelToken`.
pub async fn race_cancel<T, F: Future<Output = T>>(fut: F, signal: &CancelToken) -> Result<T, CancelAborted> {
    if signal.is_aborted() {
        return Err(CancelAborted);
    }
    tokio::select! {
        biased;
        () = signal.cancelled() => Err(CancelAborted),
        val = fut => Ok(val),
    }
}

// ── Clock & Timers ──────────────────────────────────────────────────────────

/// Injectable clock and timer driver (Tokio in production; test doubles live in `tests/`).
pub trait TimerDriver: Send + Sync {
    /// Current wall-clock timestamp in milliseconds.
    fn now_ms(&self) -> u64;
    /// Schedules `cb` after `delay_ms` milliseconds and returns a handle id.
    fn set(&self, delay_ms: u64, cb: Box<dyn FnOnce() + Send>) -> u64;
    /// Cancels a previously scheduled handle id (no-op if unknown or already fired).
    fn clear(&self, handle: u64);
}

/// Real Tokio timer driver backed by `aiden_core::SystemClock` and `tokio::time::sleep`.
pub struct TokioTimerDriver {
    clock: SystemClock,
    next_id: AtomicU64,
    active: Arc<Mutex<HashMap<u64, oneshot::Sender<()>>>>,
}

impl Default for TokioTimerDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl TokioTimerDriver {
    /// Creates a real Tokio timer driver.
    pub fn new() -> Self {
        Self { clock: SystemClock::new(), next_id: AtomicU64::new(1), active: Arc::new(Mutex::new(HashMap::new())) }
    }
}

impl TimerDriver for TokioTimerDriver {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.now_ms()).unwrap_or(0)
    }

    fn set(&self, delay_ms: u64, cb: Box<dyn FnOnce() + Send>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(id, tx);
        let active = Arc::clone(&self.active);
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return id;
        };
        handle.spawn(async move {
            let fired = tokio::select! {
                () = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => true,
                _ = rx => false,
            };
            let removed = active.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&id).is_some();
            if fired && removed {
                cb();
            }
        });
        id
    }

    fn clear(&self, handle: u64) {
        if let Some(tx) = self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&handle) {
            let _ = tx.send(()).ok();
        }
    }
}

// ── Consent Service Bridge (delegating to app_server_a::app_consent) ────────

/// Consent manager trait used by `DesignAppServers` and `handler.rs`, implemented by
/// canonical `app_server_a::app_consent::DesignAppConsent`.
pub trait ConsentService: Send + Sync {
    /// Requests consent for a card.
    fn request(&self, input: ConsentRequestInput) -> BoxFuture<'static, DesignAppConsentResult>;
    /// Forgets a prior decline for `key`.
    fn forget_decline(&self, key: &str);
    /// Whether `key` was declined.
    fn is_declined(&self, key: &str) -> bool;
    /// Closes every pending card and forgets every decline whose key starts with `prefix`.
    fn close_all(&self, prefix: &str);
    /// Answers a pending card from a renderer owner.
    fn answer(&self, request_id: &str, answer: DesignAppConsentAnswer, owner: &dyn DesignAppConsentOwner) -> bool;
}

impl ConsentService for DesignAppConsent {
    fn request(&self, input: ConsentRequestInput) -> BoxFuture<'static, DesignAppConsentResult> {
        DesignAppConsent::request(self, input)
    }

    fn forget_decline(&self, key: &str) {
        DesignAppConsent::forget_decline(self, key);
    }

    fn is_declined(&self, key: &str) -> bool {
        DesignAppConsent::is_declined(self, key)
    }

    fn close_all(&self, prefix: &str) {
        DesignAppConsent::close_all(self, prefix);
    }

    fn answer(&self, request_id: &str, answer: DesignAppConsentAnswer, owner: &dyn DesignAppConsentOwner) -> bool {
        let snap = ConsentAnswerOwner::from_owner(owner);
        DesignAppConsent::answer(self, request_id, answer.as_str(), &snap)
    }
}

// ── Attach Async Adapter (bridging to app_server_a::app_attach via spawn_blocking) ──

/// Owned input to `DesignAppAttachDeps::rebind`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedRebindInput {
    /// Previous holder parent pid.
    pub ppid: u32,
    /// Port number.
    pub port: u16,
    /// Previously held loopback addresses.
    pub held: Vec<String>,
    /// Workspace path.
    pub workspace_path: String,
    /// App root.
    pub app_root: String,
}

/// Owned input to `DesignAppAttachDeps::recheck`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedRecheckInput {
    /// Holder pid.
    pub holder: u32,
    /// Subtree pids from this tick.
    pub subtree: Vec<u32>,
    /// Workspace path.
    pub workspace_path: String,
    /// App root.
    pub app_root: String,
}

/// Async attach dependency interface injected into `DesignAppServers`.
pub trait DesignAppAttachDeps: Send + Sync {
    /// Person's uid.
    fn uid(&self) -> u32;
    /// Scans running servers in the workspace.
    fn scan(
        &self,
        workspace_path: String,
        roots: Vec<String>,
        busy_roots: HashSet<String>,
    ) -> BoxFuture<'static, ScanRunningServersResult>;
    /// Checks a specific port (and optional pid) for an app root.
    fn check(
        &self,
        workspace_path: String,
        app_root: String,
        port: u16,
        pid: Option<u32>,
    ) -> BoxFuture<'static, AttachCheck>;
    /// Looks for a watch-mode rebind under the old parent.
    fn rebind(&self, input: OwnedRebindInput) -> BoxFuture<'static, RebindResult>;
    /// Re-checks folder and job rules for a still-running attached holder.
    fn recheck(&self, input: OwnedRecheckInput) -> BoxFuture<'static, AttachRecheck>;
    /// Resolves realpath of `target`.
    fn realpath(&self, target: String) -> BoxFuture<'static, Result<String, String>>;
}

/// Production adapter bridging `DesignAppAttachDeps` onto canonical
/// `app_server_a::app_attach::AttachScanDeps` via `tokio::task::spawn_blocking`.
#[derive(Clone)]
pub struct RealDesignAppAttach {
    deps: Arc<dyn AttachScanDeps>,
}

impl RealDesignAppAttach {
    /// Creates an async attach adapter around any `app_server_a::app_attach::AttachScanDeps`.
    pub fn new(deps: Arc<dyn AttachScanDeps>) -> Self {
        Self { deps }
    }

    /// Creates the default OS-backed attach adapter for the current process and user.
    pub fn default_for_process(
        excluded: HashSet<u16>,
        owned_fn: Option<OwnedPidsFn>,
        terminal_shells: Vec<u32>,
    ) -> Self {
        #[cfg(unix)]
        let uid = rustix::process::getuid().as_raw();
        #[cfg(not(unix))]
        let uid = 0u32;
        Self::new(Arc::new(RealAttachScanDeps {
            reader: default_socket_reader_deps(),
            uid,
            self_pid: std::process::id(),
            excluded,
            owned_fn,
            terminal_shells,
        }))
    }
}

impl DesignAppAttachDeps for RealDesignAppAttach {
    fn uid(&self) -> u32 {
        self.deps.uid()
    }

    fn scan(
        &self,
        workspace_path: String,
        roots: Vec<String>,
        busy_roots: HashSet<String>,
    ) -> BoxFuture<'static, ScanRunningServersResult> {
        let deps = Arc::clone(&self.deps);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                scan_running_servers(
                    &ScanRunningServersInput {
                        workspace_path: &workspace_path,
                        roots: &roots,
                        busy_roots: &busy_roots,
                    },
                    deps.as_ref(),
                )
            })
            .await
            .unwrap_or(ScanRunningServersResult::Failed)
        })
    }

    fn check(
        &self,
        workspace_path: String,
        app_root: String,
        port: u16,
        pid: Option<u32>,
    ) -> BoxFuture<'static, AttachCheck> {
        let deps = Arc::clone(&self.deps);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                check_attach(
                    &CheckAttachInput { workspace_path: &workspace_path, app_root: &app_root, port, pid },
                    deps.as_ref(),
                )
            })
            .await
            .unwrap_or(AttachCheck::Err(AttachProblem::AttachUnreachable))
        })
    }

    fn rebind(&self, input: OwnedRebindInput) -> BoxFuture<'static, RebindResult> {
        let deps = Arc::clone(&self.deps);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                find_rebind(
                    &crate::app_server_a::app_attach::RebindInput {
                        ppid: input.ppid,
                        port: input.port,
                        held: &input.held,
                        workspace_path: &input.workspace_path,
                        app_root: &input.app_root,
                    },
                    deps.as_ref(),
                )
            })
            .await
            .unwrap_or(RebindResult::Pending)
        })
    }

    fn recheck(&self, input: OwnedRecheckInput) -> BoxFuture<'static, AttachRecheck> {
        let deps = Arc::clone(&self.deps);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                recheck_attached(
                    &crate::app_server_a::app_attach::RecheckInput {
                        holder: input.holder,
                        subtree: &input.subtree,
                        workspace_path: &input.workspace_path,
                        app_root: &input.app_root,
                    },
                    deps.as_ref(),
                )
            })
            .await
            .unwrap_or_else(|e| AttachRecheck::FailedLook(e.to_string()))
        })
    }

    fn realpath(&self, target: String) -> BoxFuture<'static, Result<String, String>> {
        let deps = Arc::clone(&self.deps);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || deps.realpath(&target)).await.unwrap_or_else(|e| Err(e.to_string()))
        })
    }
}

// ── Records Store Trait (implemented by canonical app_server_a::app_records) ─

/// Device-local records store trait, implemented by canonical
/// `app_server_a::app_records::DesignAppRecords` (`FileDesignAppRecords`).
pub trait DesignAppRecords: Send + Sync {
    /// Reads launch consent for `(workspace_id, app_root)`.
    fn consent_of(&self, workspace_id: &str, app_root: &str) -> BoxFuture<'static, Option<DesignAppConsentRecord>>;
    /// Stores consent only if `shown == current`; propagates write failures.
    fn approve_shown(
        &self,
        workspace_id: &str,
        app_root: &str,
        script: String,
        install_shown: bool,
        shown: String,
        current: String,
    ) -> BoxFuture<'static, Result<bool, String>>;
    /// Reads install stamp for `(workspace_id, install_root)`.
    fn install_of(&self, workspace_id: &str, install_root: &str) -> BoxFuture<'static, Option<DesignAppInstallRecord>>;
    /// Writes install stamp for `(workspace_id, install_root)`.
    fn mark_install(
        &self,
        workspace_id: &str,
        install_root: &str,
        state: InstallRecordState,
        manager: PackageManagerName,
        lock_hash: String,
    ) -> BoxFuture<'static, Result<(), String>>;
    /// Reads sticky port for `(workspace_id, app_root)`.
    fn port_of(&self, workspace_id: &str, app_root: &str) -> BoxFuture<'static, Option<u16>>;
    /// Writes sticky port for `(workspace_id, app_root)`.
    fn set_port(&self, workspace_id: &str, app_root: &str, port: u16) -> BoxFuture<'static, Result<(), String>>;
    /// Reads attach approval for `(workspace_id, app_root)`.
    fn attach_of(&self, workspace_id: &str, app_root: &str) -> BoxFuture<'static, Option<DesignAppAttachRecord>>;
    /// Stores attach approval for `(workspace_id, app_root)`.
    fn approve_attach(
        &self,
        workspace_id: &str,
        app_root: &str,
        origin: String,
        config_url: String,
        workspace_real: String,
    ) -> BoxFuture<'static, Result<(), String>>;
    /// Deletes all records for `workspace_id`.
    fn forget_workspace(&self, workspace_id: &str) -> BoxFuture<'static, Result<(), String>>;
}

impl DesignAppRecords for FileDesignAppRecords {
    fn consent_of(&self, workspace_id: &str, app_root: &str) -> BoxFuture<'static, Option<DesignAppConsentRecord>> {
        let store = self.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        Box::pin(async move { FileDesignAppRecords::consent_of(&store, &ws, &root).await })
    }

    fn approve_shown(
        &self,
        workspace_id: &str,
        app_root: &str,
        script: String,
        install_shown: bool,
        shown: String,
        current: String,
    ) -> BoxFuture<'static, Result<bool, String>> {
        let store = self.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        Box::pin(async move {
            FileDesignAppRecords::approve_shown(&store, &ws, &root, &script, install_shown, &shown, &current).await
        })
    }

    fn install_of(&self, workspace_id: &str, install_root: &str) -> BoxFuture<'static, Option<DesignAppInstallRecord>> {
        let store = self.clone();
        let ws = workspace_id.to_owned();
        let root = install_root.to_owned();
        Box::pin(async move { FileDesignAppRecords::install_of(&store, &ws, &root).await })
    }

    fn mark_install(
        &self,
        workspace_id: &str,
        install_root: &str,
        state: InstallRecordState,
        manager: PackageManagerName,
        lock_hash: String,
    ) -> BoxFuture<'static, Result<(), String>> {
        let store = self.clone();
        let ws = workspace_id.to_owned();
        let root = install_root.to_owned();
        Box::pin(async move {
            FileDesignAppRecords::mark_install(&store, &ws, &root, InstallRecordInput { state, manager, lock_hash })
                .await
        })
    }

    fn port_of(&self, workspace_id: &str, app_root: &str) -> BoxFuture<'static, Option<u16>> {
        let store = self.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        Box::pin(async move { FileDesignAppRecords::port_of(&store, &ws, &root).await })
    }

    fn set_port(&self, workspace_id: &str, app_root: &str, port: u16) -> BoxFuture<'static, Result<(), String>> {
        let store = self.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        Box::pin(async move { FileDesignAppRecords::set_port(&store, &ws, &root, port).await })
    }

    fn attach_of(&self, workspace_id: &str, app_root: &str) -> BoxFuture<'static, Option<DesignAppAttachRecord>> {
        let store = self.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        Box::pin(async move { FileDesignAppRecords::attach_of(&store, &ws, &root).await })
    }

    fn approve_attach(
        &self,
        workspace_id: &str,
        app_root: &str,
        origin: String,
        config_url: String,
        workspace_real: String,
    ) -> BoxFuture<'static, Result<(), String>> {
        let store = self.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        Box::pin(async move {
            FileDesignAppRecords::approve_attach(
                &store,
                &ws,
                &root,
                AttachRecordInput { origin, config_url, workspace_real },
            )
            .await
        })
    }

    fn forget_workspace(&self, workspace_id: &str) -> BoxFuture<'static, Result<(), String>> {
        let store = self.clone();
        let ws = workspace_id.to_owned();
        Box::pin(async move { FileDesignAppRecords::forget_workspace(&store, &ws).await })
    }
}

// ── WorkspaceMutationGate (port of workspace-mutation-gate.ts) ──────────────

struct GateState {
    changing: HashSet<String>,
    admissions: HashMap<String, Vec<(u64, CancelToken)>>,
    next_id: u64,
}

/// Active admission to a workspace mutation gate.
pub struct GateAdmission {
    /// Aborted if a workspace mutation starts while admitted.
    pub signal: CancelToken,
    release_fn: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl GateAdmission {
    /// Releases this admission. Idempotent.
    pub fn release(&self) {
        if let Some(f) = self.release_fn.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            f();
        }
    }
}

impl Drop for GateAdmission {
    fn drop(&mut self) {
        self.release();
    }
}

/// Coordinates workspace folder/permission mutations with in-flight design app starts/scaffolds.
#[derive(Clone)]
pub struct WorkspaceMutationGate {
    state: Arc<Mutex<GateState>>,
}

impl Default for WorkspaceMutationGate {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceMutationGate {
    /// Creates a new mutation gate.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(GateState { changing: HashSet::new(), admissions: HashMap::new(), next_id: 1 })),
        }
    }

    /// Whether `workspace_id` is currently undergoing a mutation.
    pub fn is_changing(&self, workspace_id: Option<&str>) -> bool {
        let Some(id) = workspace_id else {
            return false;
        };
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).changing.contains(id)
    }

    /// Begins a workspace mutation, aborting all active admissions for `workspace_id`.
    pub fn begin(&self, workspace_id: &str) -> Result<Box<dyn FnOnce() + Send>, String> {
        let tokens = {
            let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.changing.contains(workspace_id) {
                return Err("The workspace is already changing.".to_owned());
            }
            guard.changing.insert(workspace_id.to_owned());
            guard
                .admissions
                .get(workspace_id)
                .map(|list| list.iter().map(|(_, t)| t.clone()).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        for token in tokens {
            token.abort(Some("The workspace is changing."));
        }
        let state = Arc::clone(&self.state);
        let ws = workspace_id.to_owned();
        Ok(Box::new(move || {
            state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).changing.remove(&ws);
        }))
    }

    /// Admits an operation on `workspace_id`, returning an admission whose `signal` aborts on mutation.
    pub fn admit(&self, workspace_id: &str) -> Result<GateAdmission, String> {
        let (id, signal) = {
            let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.changing.contains(workspace_id) {
                return Err("The workspace is changing. Try again in a moment.".to_owned());
            }
            let id = guard.next_id;
            guard.next_id = guard.next_id.saturating_add(1);
            let signal = CancelToken::new();
            guard.admissions.entry(workspace_id.to_owned()).or_default().push((id, signal.clone()));
            (id, signal)
        };
        let state = Arc::clone(&self.state);
        let ws = workspace_id.to_owned();
        let release = Box::new(move || {
            let mut guard = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(list) = guard.admissions.get_mut(&ws) {
                list.retain(|(existing, _)| *existing != id);
                if list.is_empty() {
                    guard.admissions.remove(&ws);
                }
            }
        });
        Ok(GateAdmission { signal, release_fn: Mutex::new(Some(release)) })
    }
}

/// Helper to create a default blank `DesignAppStatus`.
pub fn blank_design_app_status(
    workspace_id: &str,
    app_root: &str,
    app: Option<&DetectedApp>,
    source: DesignAppSource,
    label: String,
) -> DesignAppStatus {
    DesignAppStatus {
        workspace_id: workspace_id.to_owned(),
        app_root: app_root.to_owned(),
        source,
        url: None,
        framework: app.and_then(|a| a.framework),
        framework_label: label,
        manager: app.and_then(|a| a.package_manager.name),
        script: app.and_then(|a| a.script.clone()),
        phase: DesignAppPhase::Stopped,
        since: 0,
        origin: None,
        port: None,
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: app.and_then(|a| a.mock),
        revision: 0,
    }
}

/// Package manager info helper for a mock design app.
pub fn mock_package_manager_info() -> PackageManagerInfo {
    PackageManagerInfo {
        name: Some(PackageManagerName::Npm),
        source: PackageManagerSource::Lockfile,
        lockfile: Some("package-lock.json".to_owned()),
        lockfile_levels_up: 0,
        yarn: None,
        conflict: None,
        field: None,
        unsupported: None,
    }
}
