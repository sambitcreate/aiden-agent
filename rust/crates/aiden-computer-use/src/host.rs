//! Broker/bridge process host for `cua-driver` (`main/services/computer-use/host.ts`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::binary::CuaDriverInvocation;
use crate::contract::{CuaDriverError, build_cua_driver_environment};
use crate::driver::{CuaDriverHostLike, CuaDriverSessionLike, validate_production_host_options};
use crate::session::CuaDriverSession;

const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CLEANUP_RETRIES: usize = 3;
const RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// Split async stdio streams taken from a [`SpawnedBridgePair`].
pub type BridgeStreamPair = (Box<dyn AsyncRead + Unpin + Send>, Box<dyn AsyncWrite + Unpin + Send>);

/// Handle to a spawned broker+bridge pair owned by one session.
#[async_trait]
pub trait SpawnedBridgePair: Send + Sync {
    /// Bridge process id (or synthetic id in tests).
    fn bridge_pid(&self) -> u32;
    /// Broker process id (or synthetic id in tests).
    fn broker_pid(&self) -> u32;
    /// Waits for the bridge readiness handshake (fd 4 / caller auth).
    async fn wait_ready(&self, cancel: CancellationToken) -> Result<(), CuaDriverError>;
    /// Takes the bidirectional MCP stdio streams once ready.
    fn take_streams(&self) -> Result<BridgeStreamPair, CuaDriverError>;
    /// Returns any bounded stderr diagnostics captured so far.
    fn diagnostics(&self) -> String {
        String::new()
    }
    /// Terminates both bridge and broker processes.
    async fn terminate(&self);
    /// Returns whether process exit has been confirmed (reaped).
    fn exit_confirmed(&self) -> bool;
    /// Resolves when a directly launched broker process exits. A production broker started through
    /// LaunchServices (`/usr/bin/open`) is not a direct child, so the default never resolves.
    async fn wait_broker_exit(&self) {
        std::future::pending::<()>().await;
    }
}

/// Request passed to [`BridgePairLauncher::launch`].
#[derive(Debug, Clone)]
pub struct BridgeLaunchRequest {
    /// Clean child environment (secrets stripped, telemetry disabled).
    pub env: BTreeMap<String, String>,
    /// Per-session lease directory (`<temp_root>/acu-<id>`, mode 0700).
    pub lease_dir: PathBuf,
    /// Broker control socket path (`<lease_dir>/control.sock`).
    pub control_socket_path: PathBuf,
    /// One-shot launch lease Unix socket path (`<lease_dir>/lease.sock`). The broker listens on it
    /// and accepts exactly one bridge; Aiden never binds or connects to it.
    pub lease_socket_path: PathBuf,
    /// Broker `.app` path.
    pub broker_app_path: PathBuf,
}

/// Launcher abstraction for broker + bridge pairs.
#[async_trait]
pub trait BridgePairLauncher: Send + Sync {
    /// Spawns a fresh broker+bridge pair for one session.
    async fn launch(
        &self,
        request: BridgeLaunchRequest,
        cancel: CancellationToken,
    ) -> Result<Arc<dyn SpawnedBridgePair>, CuaDriverError>;
}

/// Optional async verifier run against the spawned bridge PID before accepting readiness.
#[async_trait]
pub trait BridgeProcessVerifier: Send + Sync {
    /// Verifies bridge identity/signature under `cancel`.
    async fn verify(
        &self,
        pid: u32,
        expected_executable: &Path,
        cancel: CancellationToken,
    ) -> Result<(), CuaDriverError>;
}

/// Optional custom directory remover (for fault injection in tests).
#[async_trait]
pub trait DirectoryRemover: Send + Sync {
    /// Removes `dir` recursively.
    async fn remove_dir(&self, dir: &Path) -> Result<(), String>;
}

struct FsDirectoryRemover;

#[async_trait]
impl DirectoryRemover for FsDirectoryRemover {
    async fn remove_dir(&self, dir: &Path) -> Result<(), String> {
        match fs::remove_dir_all(dir) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }
}

/// Options for [`CuaDriverHost`].
pub struct CuaDriverHostOptions {
    /// Broker executable invocation.
    pub invocation: CuaDriverInvocation,
    /// Broker `.app` bundle path.
    pub broker_app_path: PathBuf,
    /// Parent temporary directory for `acu-*` lease directories.
    pub temp_root: PathBuf,
    /// Base environment before secret stripping.
    pub base_env: BTreeMap<String, String>,
    /// Startup deadline covering spawn + readiness + verification + MCP connect.
    pub startup_timeout: Duration,
    /// Optional bridge process verifier.
    pub verifier: Option<Arc<dyn BridgeProcessVerifier>>,
    /// Optional custom directory remover.
    pub directory_remover: Option<Arc<dyn DirectoryRemover>>,
    /// Optional override for exit-confirmed predicate (test hook).
    pub exit_confirmed_override: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Poll interval for late exit / failed directory removal retries.
    pub retry_interval: Duration,
}

impl CuaDriverHostOptions {
    /// Creates options with standard defaults.
    #[must_use]
    pub fn new(invocation: CuaDriverInvocation, broker_app_path: PathBuf, temp_root: PathBuf) -> Self {
        Self {
            invocation,
            broker_app_path,
            temp_root,
            base_env: BTreeMap::new(),
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            verifier: None,
            directory_remover: None,
            exit_confirmed_override: None,
            retry_interval: RETRY_INTERVAL,
        }
    }
}

struct ActiveSessionEntry {
    session: Arc<CuaDriverSession>,
    pair: Arc<dyn SpawnedBridgePair>,
    lease_dir: PathBuf,
    reclaimed: Arc<AtomicBool>,
}

struct PendingLeaseCleanup {
    lease_dir: PathBuf,
    pair: Arc<dyn SpawnedBridgePair>,
    attempts: usize,
    exhausted: bool,
}

struct HostState {
    closed: bool,
    active_sessions: Vec<Arc<ActiveSessionEntry>>,
    pending_cleanups: Vec<PendingLeaseCleanup>,
    reaper_running: bool,
}

/// Process host managing per-session broker/bridge pairs and lease directories
/// (`CuaDriverHost` / `TestCuaDriverHost`).
pub struct CuaDriverHost {
    options: CuaDriverHostOptions,
    launcher: Arc<dyn BridgePairLauncher>,
    remover: Arc<dyn DirectoryRemover>,
    state: Arc<Mutex<HostState>>,
    shutdown_cancel: CancellationToken,
}

impl CuaDriverHost {
    /// Validates raw production options (rejecting test hooks such as
    /// `testOnly`, `hostBundleId`, `verifyBridgeProcess`, `broker.testInvocation`).
    pub fn validate_production_options(raw: &aiden_json::Object) -> Result<(), CuaDriverError> {
        validate_production_host_options(raw)
    }

    /// Constructs a host with a launcher implementation.
    #[must_use]
    pub fn new(options: CuaDriverHostOptions, launcher: Arc<dyn BridgePairLauncher>) -> Self {
        let remover = options.directory_remover.clone().unwrap_or_else(|| Arc::new(FsDirectoryRemover));
        Self {
            options,
            launcher,
            remover,
            state: Arc::new(Mutex::new(HostState {
                closed: false,
                active_sessions: Vec::new(),
                pending_cleanups: Vec::new(),
                reaper_running: false,
            })),
            shutdown_cancel: CancellationToken::new(),
        }
    }

    /// Returns true while any session is currently live (`host.running`).
    #[must_use]
    pub fn running(&self) -> bool {
        let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.active_sessions.iter().any(|e| e.session.ready())
    }

    /// Creates a new authenticated `CuaDriverSession` with its own lease directory.
    pub async fn create_typed_session(
        self: &Arc<Self>,
        cancel: CancellationToken,
    ) -> Result<Arc<CuaDriverSession>, CuaDriverError> {
        if cancel.is_cancelled() {
            return Err(CuaDriverError::new("cancelled", "Computer Use startup was cancelled."));
        }
        if self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).closed
            || self.shutdown_cancel.is_cancelled()
        {
            return Err(CuaDriverError::new("host_closed", "Computer Use host is shutting down."));
        }

        // Create the private per-session lease directory `acu-<short>` (`mkdtemp` + `chmod 0700`).
        // The broker owns both sockets inside it: Aiden binds nothing, so there is no reusable
        // pathname authentication oracle on Aiden's side.
        let short_id = Uuid::new_v4().simple().to_string();
        let lease_dir = self.options.temp_root.join(format!("acu-{}", &short_id[..12]));
        fs::create_dir(&lease_dir).map_err(|err| {
            CuaDriverError::with_retryable(
                "bridge_start_failed",
                format!("Aiden could not start Computer Use: {err}"),
                true,
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(err) = fs::set_permissions(&lease_dir, fs::Permissions::from_mode(0o700)) {
                drop(self.remover.remove_dir(&lease_dir).await);
                return Err(CuaDriverError::with_retryable(
                    "bridge_start_failed",
                    format!("Aiden could not start Computer Use: {err}"),
                    true,
                ));
            }
        }
        let control_socket_path = lease_dir.join("control.sock");
        let lease_socket_path = lease_dir.join("lease.sock");

        let base_map: std::collections::HashMap<String, String> =
            self.options.base_env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let env = build_cua_driver_environment(&base_map, None);
        let req = BridgeLaunchRequest {
            env,
            lease_dir: lease_dir.clone(),
            control_socket_path,
            lease_socket_path,
            broker_app_path: self.options.broker_app_path.clone(),
        };

        // Combined startup token: fires on caller cancel, host shutdown, OR startup deadline.
        let startup_cancel = CancellationToken::new();
        let timed_out = Arc::new(AtomicBool::new(false));
        let host_closed_during = Arc::new(AtomicBool::new(false));
        let caller_cancelled = Arc::new(AtomicBool::new(false));

        let watcher_cancel = startup_cancel.clone();
        let caller_c = cancel.clone();
        let shutdown_c = self.shutdown_cancel.clone();
        let timed_out_c = Arc::clone(&timed_out);
        let host_closed_c = Arc::clone(&host_closed_during);
        let caller_flag = Arc::clone(&caller_cancelled);
        let deadline = self.options.startup_timeout;
        let watcher = tokio::spawn(async move {
            tokio::select! {
                biased;
                () = watcher_cancel.cancelled() => {}
                () = caller_c.cancelled() => {
                    caller_flag.store(true, Ordering::SeqCst);
                    watcher_cancel.cancel();
                }
                () = shutdown_c.cancelled() => {
                    host_closed_c.store(true, Ordering::SeqCst);
                    watcher_cancel.cancel();
                }
                () = tokio::time::sleep(deadline) => {
                    timed_out_c.store(true, Ordering::SeqCst);
                    watcher_cancel.cancel();
                }
            }
        });

        let pair = match self.launcher.launch(req, startup_cancel.clone()).await {
            Ok(p) => p,
            Err(err) => {
                startup_cancel.cancel();
                watcher.abort();
                self.reclaim_failed_startup(None, &lease_dir).await;
                return Err(classify_startup_err(
                    err,
                    timed_out.load(Ordering::SeqCst),
                    host_closed_during.load(Ordering::SeqCst),
                    caller_cancelled.load(Ordering::SeqCst),
                ));
            }
        };

        // Optional bridge verification under the SAME startup deadline token.
        if let Some(verifier) = &self.options.verifier {
            let expected = PathBuf::from(&self.options.invocation.command);
            if let Err(err) = verifier.verify(pair.bridge_pid(), &expected, startup_cancel.clone()).await {
                startup_cancel.cancel();
                watcher.abort();
                pair.terminate().await;
                self.reclaim_failed_startup(Some(&pair), &lease_dir).await;
                return Err(with_startup_diagnostic(
                    classify_startup_err(
                        err,
                        timed_out.load(Ordering::SeqCst),
                        host_closed_during.load(Ordering::SeqCst),
                        caller_cancelled.load(Ordering::SeqCst),
                    ),
                    &pair.diagnostics(),
                ));
            }
        }

        // Wait for bridge readiness (caller auth + broker lease connect).
        if let Err(err) = pair.wait_ready(startup_cancel.clone()).await {
            startup_cancel.cancel();
            watcher.abort();
            pair.terminate().await;
            self.reclaim_failed_startup(Some(&pair), &lease_dir).await;
            return Err(with_startup_diagnostic(
                classify_startup_err(
                    err,
                    timed_out.load(Ordering::SeqCst),
                    host_closed_during.load(Ordering::SeqCst),
                    caller_cancelled.load(Ordering::SeqCst),
                ),
                &pair.diagnostics(),
            ));
        }

        let (reader, writer) = match pair.take_streams() {
            Ok(streams) => streams,
            Err(err) => {
                startup_cancel.cancel();
                watcher.abort();
                pair.terminate().await;
                self.reclaim_failed_startup(Some(&pair), &lease_dir).await;
                return Err(err);
            }
        };

        let reclaimed = Arc::new(AtomicBool::new(false));
        let host_weak = Arc::downgrade(self);
        let pair_for_close = Arc::clone(&pair);
        let lease_for_close = lease_dir.clone();
        let reclaimed_for_close = Arc::clone(&reclaimed);
        let session = Arc::new(CuaDriverSession::new(
            reader,
            writer,
            None,
            Some(Arc::new(move || {
                if let Some(host) = host_weak.upgrade() {
                    let pair_c = Arc::clone(&pair_for_close);
                    let lease_c = lease_for_close.clone();
                    let rec_c = Arc::clone(&reclaimed_for_close);
                    tokio::spawn(async move {
                        host.handle_session_closed(pair_c, lease_c, rec_c).await;
                    });
                }
            })),
        ));
        let diag = pair.diagnostics();
        if !diag.is_empty() {
            session.append_diagnostic(&diag);
        }

        let connect_res = session.connect(true, Some(startup_cancel.clone()), Some(self.options.startup_timeout)).await;

        startup_cancel.cancel();
        watcher.abort();

        if let Err(err) = connect_res {
            drop(session.close().await);
            pair.terminate().await;
            self.reclaim_failed_startup(Some(&pair), &lease_dir).await;
            return Err(with_startup_diagnostic(
                classify_startup_err(
                    err,
                    timed_out.load(Ordering::SeqCst),
                    host_closed_during.load(Ordering::SeqCst),
                    caller_cancelled.load(Ordering::SeqCst),
                ),
                &pair.diagnostics(),
            ));
        }

        // Final check: did shutdown race with startup? Never return an orphan session!
        let closed_now = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.closed || self.shutdown_cancel.is_cancelled() {
                true
            } else {
                s.active_sessions.push(Arc::new(ActiveSessionEntry {
                    session: Arc::clone(&session),
                    pair: Arc::clone(&pair),
                    lease_dir: lease_dir.clone(),
                    reclaimed: Arc::clone(&reclaimed),
                }));
                false
            }
        };
        if closed_now {
            drop(session.close().await);
            pair.terminate().await;
            self.reclaim_failed_startup(Some(&pair), &lease_dir).await;
            return Err(CuaDriverError::new("host_closed", "Computer Use host is shutting down."));
        }

        // A directly launched broker that dies takes its session with it (`brokerLauncher.once("close")`).
        let broker_pair = Arc::clone(&pair);
        let broker_session = Arc::clone(&session);
        tokio::spawn(async move {
            tokio::select! {
                () = broker_pair.wait_broker_exit() => broker_session.invalidate().await,
                () = broker_session.wait_closed() => {}
            }
        });

        Ok(session)
    }

    /// Reclaims a failed startup's lease directory only once every launched child was seen
    /// exiting; an unseen exit keeps the directory on record (`childrenExited` /
    /// `unconfirmedExits`), because a live bridge could still hold it.
    async fn reclaim_failed_startup(self: &Arc<Self>, pair: Option<&Arc<dyn SpawnedBridgePair>>, lease_dir: &Path) {
        let Some(pair) = pair else {
            drop(self.remover.remove_dir(lease_dir).await);
            return;
        };
        if !self.is_exit_confirmed(pair) {
            self.enqueue_pending_cleanup(lease_dir.to_path_buf(), Arc::clone(pair), 0);
        } else if self.remover.remove_dir(lease_dir).await.is_err() {
            self.enqueue_pending_cleanup(lease_dir.to_path_buf(), Arc::clone(pair), 1);
        }
    }

    fn is_exit_confirmed(&self, pair: &Arc<dyn SpawnedBridgePair>) -> bool {
        if let Some(override_fn) = &self.options.exit_confirmed_override {
            override_fn()
        } else {
            pair.exit_confirmed()
        }
    }

    async fn handle_session_closed(
        self: &Arc<Self>,
        pair: Arc<dyn SpawnedBridgePair>,
        lease_dir: PathBuf,
        reclaimed: Arc<AtomicBool>,
    ) {
        pair.terminate().await;
        if reclaimed.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.is_exit_confirmed(&pair) {
            if self.remover.remove_dir(&lease_dir).await.is_ok() {
                return;
            }
            self.enqueue_pending_cleanup(lease_dir, pair, 1);
        } else {
            self.enqueue_pending_cleanup(lease_dir, pair, 0);
        }
    }

    fn enqueue_pending_cleanup(
        self: &Arc<Self>,
        lease_dir: PathBuf,
        pair: Arc<dyn SpawnedBridgePair>,
        initial_attempts: usize,
    ) {
        let should_spawn = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !s.pending_cleanups.iter().any(|p| p.lease_dir == lease_dir) {
                s.pending_cleanups.push(PendingLeaseCleanup {
                    lease_dir,
                    pair,
                    attempts: initial_attempts,
                    exhausted: initial_attempts >= MAX_CLEANUP_RETRIES,
                });
            }
            if s.reaper_running {
                false
            } else {
                s.reaper_running = true;
                true
            }
        };
        if should_spawn {
            let host = Arc::clone(self);
            tokio::spawn(async move {
                host.run_cleanup_reaper().await;
            });
        }
    }

    async fn run_cleanup_reaper(self: &Arc<Self>) {
        loop {
            tokio::time::sleep(self.options.retry_interval).await;
            let candidates: Vec<(PathBuf, Arc<dyn SpawnedBridgePair>, usize)> = {
                let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let active: Vec<_> = s
                    .pending_cleanups
                    .iter()
                    .filter(|p| !p.exhausted)
                    .map(|p| (p.lease_dir.clone(), Arc::clone(&p.pair), p.attempts))
                    .collect();
                active
            };
            if candidates.is_empty() {
                let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if s.pending_cleanups.iter().all(|p| p.exhausted) {
                    s.reaper_running = false;
                    return;
                }
                continue;
            }
            for (dir, pair, _) in candidates {
                if !self.is_exit_confirmed(&pair) {
                    continue;
                }
                let ok = self.remover.remove_dir(&dir).await.is_ok();
                let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if ok {
                    s.pending_cleanups.retain(|p| p.lease_dir != dir);
                } else if let Some(entry) = s.pending_cleanups.iter_mut().find(|p| p.lease_dir == dir) {
                    entry.attempts += 1;
                    if entry.attempts >= MAX_CLEANUP_RETRIES {
                        entry.exhausted = true;
                    }
                }
            }
        }
    }

    /// Shuts down all sessions and cleans up lease directories (`host.shutdown`).
    /// Fails with `cleanup_unconfirmed` if a bridge exit was never observed.
    pub async fn shutdown_host(self: &Arc<Self>) -> Result<(), CuaDriverError> {
        self.shutdown_cancel.cancel();
        let entries = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.closed = true;
            std::mem::take(&mut s.active_sessions)
        };

        let mut unconfirmed = false;
        let mut newly_enqueued = Vec::new();
        for entry in entries {
            drop(entry.session.close().await);
            entry.pair.terminate().await;
            if entry.reclaimed.swap(true, Ordering::SeqCst) {
                continue;
            }
            if self.is_exit_confirmed(&entry.pair) {
                if self.remover.remove_dir(&entry.lease_dir).await.is_err() {
                    newly_enqueued.push(entry.lease_dir.clone());
                    self.enqueue_pending_cleanup(entry.lease_dir.clone(), Arc::clone(&entry.pair), 1);
                }
            } else {
                unconfirmed = true;
                newly_enqueued.push(entry.lease_dir.clone());
                self.enqueue_pending_cleanup(entry.lease_dir.clone(), Arc::clone(&entry.pair), 0);
            }
        }

        // Also attempt one synchronous pass over any previously pending cleanups
        // (skipping items we just enqueued above so we never double-count an attempt).
        let pending_now: Vec<(PathBuf, Arc<dyn SpawnedBridgePair>, bool)> = {
            let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.pending_cleanups
                .iter()
                .filter(|p| !newly_enqueued.contains(&p.lease_dir))
                .map(|p| (p.lease_dir.clone(), Arc::clone(&p.pair), p.exhausted))
                .collect()
        };
        for (dir, pair, exhausted) in pending_now {
            if exhausted {
                continue;
            }
            if self.is_exit_confirmed(&pair) {
                let ok = self.remover.remove_dir(&dir).await.is_ok();
                let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if ok {
                    s.pending_cleanups.retain(|p| p.lease_dir != dir);
                } else if let Some(entry) = s.pending_cleanups.iter_mut().find(|p| p.lease_dir == dir) {
                    entry.attempts += 1;
                    if entry.attempts >= MAX_CLEANUP_RETRIES {
                        entry.exhausted = true;
                    }
                }
            } else {
                unconfirmed = true;
            }
        }

        if unconfirmed {
            return Err(CuaDriverError::new(
                "cleanup_unconfirmed",
                "Computer Use bridge exit was not confirmed; keeping lease directory.",
            ));
        }
        Ok(())
    }
}

/// Appends bounded bridge diagnostics to a startup failure (`… Diagnostic: <stderr>`), as the TS
/// host does for every driver error that is not a shutdown, cancellation or deadline.
fn with_startup_diagnostic(err: CuaDriverError, diagnostic: &str) -> CuaDriverError {
    let trimmed = diagnostic.trim();
    if trimmed.is_empty()
        || matches!(err.code.as_str(), "host_closed" | "cancelled" | "startup_timeout")
        || err.message.contains(trimmed)
    {
        return err;
    }
    let skip = trimmed.chars().count().saturating_sub(600);
    let tail: String = trimmed.chars().skip(skip).collect();
    CuaDriverError::with_retryable(err.code, format!("{} Diagnostic: {tail}", err.message), err.retryable)
}

fn classify_startup_err(
    err: CuaDriverError,
    timed_out: bool,
    host_closed: bool,
    caller_cancelled: bool,
) -> CuaDriverError {
    if host_closed {
        return CuaDriverError::new("host_closed", "Computer Use host is shutting down.");
    }
    if timed_out {
        return CuaDriverError::with_retryable("startup_timeout", "Computer Use startup timed out.", true);
    }
    if caller_cancelled {
        return CuaDriverError::new("cancelled", "Computer Use startup was cancelled.");
    }
    err
}

#[async_trait]
impl CuaDriverHostLike for Arc<CuaDriverHost> {
    async fn create_session(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError> {
        let session = CuaDriverHost::create_typed_session(self, cancel).await?;
        Ok(session)
    }

    async fn shutdown(&self) -> Result<(), CuaDriverError> {
        CuaDriverHost::shutdown_host(self).await
    }
}
