//! Product analytics for the `aiden serve` process (`packages/cli/src/server-analytics.ts` and
//! `packages/cli/src/telemetry.ts`).
//!
//! Kept apart from the desktop's Electron binding: only `aiden serve` sends, plus the switch in
//! `telemetry_command`; admin commands never run it. Consent lives in its own file in the agent
//! directory (`aiden-analytics.json`), never in Pi's `settings.json`. Only registry events leave,
//! and only to the fixed PostHog US host via `aiden-analytics`.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, Once, OnceLock, mpsc};
use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_analytics::build_config::{ANALYTICS_BUILD_CONFIG, AnalyticsBuildConfig};
use aiden_analytics::consent::{
    AnalyticsState, BlockReason, DEFAULT_ANALYTICS_STATE, SendStatus, analytics_send_status, disable_analytics,
    enable_analytics, ensure_install_id, env_disables_analytics, mark_notice_shown, parse_analytics_state,
};
use aiden_analytics::core::{
    AnalyticsCore, AnalyticsMessage, CoreOptions, CoreTransport, ExceptionContext, ExceptionLevel, ExceptionOrigin,
    ExceptionProcessType, ExceptionSource, SuperProperties, TransportError,
};
use aiden_analytics::report::set_analytics_reporter;
use aiden_analytics::sanitize::{ErrorInput, SanitizedException, is_system_error_code, sanitize_exception};
use aiden_analytics::time::calendar_day;
use aiden_analytics::transport::{
    LogTransport, PostError, PostHogPoster, PostHogTransport, PostSignal, ServiceTransport, UreqPoster,
};
use aiden_core::{Clock as _, EnvSnapshot, IdSource, RandomIds, SystemClock};
use aiden_json::{Object, Value};
use aiden_remote_host::pairing::set_phone_paired_reporter;
use regex::Regex;
use rustix::fs::{FlockOperation, flock};
use tokio::sync::Notify;

/// Consent state file inside `agent_dir` (`SERVER_ANALYTICS_FILE`).
pub const SERVER_ANALYTICS_FILE: &str = "aiden-analytics.json";
/// Daily fatal-crash counter file inside `agent_dir` (`SERVER_CRASH_COUNT_FILE`).
pub const SERVER_CRASH_COUNT_FILE: &str = "aiden-analytics-crashes.json";
/// One-time terminal notice (`SERVER_ANALYTICS_NOTICE`).
pub const SERVER_ANALYTICS_NOTICE: &str =
    "This Aiden server sends anonymous usage and crash data. Turn off: aiden telemetry off\n";
/// How long a crash may wait for its report before the process dies (`CRASH_FLUSH_CAP_MS`).
pub const CRASH_FLUSH_CAP_MS: u64 = 1_000;
/// Maximum time analytics adds to a clean server stop (`SERVE_EXIT_FLUSH_CAP_MS`).
pub const SERVE_EXIT_FLUSH_CAP_MS: u64 = 250;
/// Daily fatal crash report budget (`MAX_CRASH_REPORTS_PER_DAY`).
pub const MAX_CRASH_REPORTS_PER_DAY: u64 = 25;
/// How long `aiden telemetry on|off` waits for the consent lock (`CONSENT_SWITCH_WAIT_MS`).
pub const CONSENT_SWITCH_WAIT_MS: u64 = 2_000;
/// launchd job label (`LAUNCHD_LABEL` in `packages/cli/src/service.ts`).
pub const LAUNCHD_LABEL: &str = "com.sambitcreate.aiden-agent.serve";

/// How long a running server waits for the consent lock before giving up.
pub const SERVER_LOCK_WAIT_MS: u64 = 100;
const LOCK_RETRY_MS: u64 = 10;
const OPT_OUT_CAP_MS: u64 = 1_500;
const MAX_EARLY_EVENTS: usize = 50;
const MAX_REPORTED_CAUSES: usize = 4;

const TELEMETRY_USAGE: &str = "Usage: aiden telemetry status | on | off";

/// `ServerLaunch`: how `aiden serve` was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerLaunch {
    /// Started directly in a shell.
    Foreground,
    /// Started with `--daemon` (`AIDEN_SERVE_DETACHED=1`).
    Daemon,
    /// Started by launchd or systemd.
    Service,
}

impl ServerLaunch {
    /// Wire property value for `server_started.launch`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Foreground => "foreground",
            Self::Daemon => "daemon",
            Self::Service => "service",
        }
    }
}

/// True for a process started by launchd or systemd (`runsUnderServiceManager`).
pub fn runs_under_service_manager(env: &EnvSnapshot, on_terminal: bool) -> bool {
    env.get("XPC_SERVICE_NAME") == Some(LAUNCHD_LABEL)
        || (env.get("INVOCATION_ID").is_some_and(|v| !v.is_empty()) && !on_terminal)
}

/// Determines how a server was launched from its environment and TTY status.
pub fn resolve_server_launch(env: &EnvSnapshot, on_terminal: bool) -> ServerLaunch {
    if runs_under_service_manager(env, on_terminal) {
        ServerLaunch::Service
    } else if env.get("AIDEN_SERVE_DETACHED") == Some("1") {
        ServerLaunch::Daemon
    } else {
        ServerLaunch::Foreground
    }
}

/// Decides whether a request may go out (`SendGate`).
pub type SendGate = Arc<dyn Fn() -> bool + Send + Sync>;

/// Factory that constructs a transport when a server may send (`ServerTransportFactory`).
pub type ServerTransportFactory =
    Arc<dyn Fn(Option<SendGate>) -> Result<Arc<dyn ServiceTransport>, String> + Send + Sync>;

/// Injectable stderr sink for notices and debug logs.
pub trait ServerStderr: Send + Sync {
    /// Appends `text` to stderr.
    fn write(&self, text: &str);
    /// Whether stderr is attached to an interactive terminal.
    fn is_tty(&self) -> bool;
}

/// Standard process stderr, querying [`std::io::IsTerminal`] unless explicitly overridden.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessStderr {
    /// Optional TTY override; `None` queries `std::io::stderr().is_terminal()`.
    pub tty: Option<bool>,
}

impl ServerStderr for ProcessStderr {
    fn write(&self, text: &str) {
        eprint!("{text}");
    }

    fn is_tty(&self) -> bool {
        use std::io::IsTerminal as _;
        self.tty.unwrap_or_else(|| std::io::stderr().is_terminal())
    }
}

/// Structured representation of a thrown error or rejection for server crash capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerErrorValue {
    /// An Error-like object with optional name, message, stack, code and cause chain.
    Error {
        /// Error name (e.g. `"TypeError"`).
        name: Option<String>,
        /// Error message (never leaves a server).
        message: Option<String>,
        /// Raw V8/JS stack trace.
        stack: Option<String>,
        /// Optional system error code (e.g. `"EACCES"`, `"ENOSPC"`).
        code: Option<String>,
        /// Optional chained cause.
        cause: Option<Box<ServerErrorValue>>,
    },
    /// A non-object thrown value (string, number, exotic getter that throws, etc.).
    NonError,
}

impl ServerErrorValue {
    /// Convenience constructor for an error with a standard V8 header + stack frames.
    pub fn with_stack(name: &str, message: &str, frames: &str) -> Self {
        let stack =
            if message.is_empty() { format!("{name}\n{frames}") } else { format!("{name}: {message}\n{frames}") };
        Self::Error {
            name: Some(name.to_owned()),
            message: Some(message.to_owned()),
            stack: Some(stack),
            code: None,
            cause: None,
        }
    }

    /// Attaches a system error code.
    #[must_use]
    pub fn with_code(mut self, code: &str) -> Self {
        if let Self::Error { code: slot, .. } = &mut self {
            *slot = Some(code.to_owned());
        }
        self
    }

    /// Attaches a chained `cause`.
    #[must_use]
    pub fn with_cause(mut self, cause: ServerErrorValue) -> Self {
        if let Self::Error { cause: slot, .. } = &mut self {
            *slot = Some(Box::new(cause));
        }
        self
    }
}

type UncaughtListener = Arc<dyn Fn(ServerErrorValue, &str) + Send + Sync>;

/// The parts of `process` crash capture touches (`CrashHost`).
#[derive(Default)]
pub struct CrashHost {
    next_id: AtomicU64,
    listeners: Mutex<Vec<(u64, UncaughtListener)>>,
}

impl CrashHost {
    /// Creates an empty crash host.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an `uncaughtException` listener and returns its handle id.
    pub fn on(&self, listener: UncaughtListener) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        guard(&self.listeners).push((id, listener));
        id
    }

    /// Removes the listener with `id`.
    pub fn remove_listener(&self, id: u64) {
        guard(&self.listeners).retain(|(entry_id, _)| *entry_id != id);
    }

    /// Current number of `uncaughtException` listeners.
    pub fn listener_count(&self) -> usize {
        guard(&self.listeners).len()
    }

    /// Dispatches an `uncaughtException` event with `origin` (`"uncaughtException"` or
    /// `"unhandledRejection"`).
    pub fn emit(&self, error: ServerErrorValue, origin: &str) {
        let snapshot: Vec<UncaughtListener> = guard(&self.listeners).iter().map(|(_, f)| Arc::clone(f)).collect();
        for listener in snapshot {
            listener(error.clone(), origin);
        }
    }
}

/// Context passed into server analytics functions (`ServerAnalyticsContext`).
#[derive(Clone)]
pub struct ServerAnalyticsContext {
    /// Agent state directory holding `aiden-analytics.json`.
    pub agent_dir: PathBuf,
    /// App/bundle root holding `package.json`; stack frames under it count as `in_app`.
    pub app_dir: PathBuf,
    /// Captured process environment.
    pub env: EnvSnapshot,
    /// Stderr sink for notices and debug logging.
    pub stderr: Arc<dyn ServerStderr>,
    /// Optional build config override; defaults to [`ANALYTICS_BUILD_CONFIG`].
    pub build_config: Option<AnalyticsBuildConfig<'static>>,
    /// Test transport factory override.
    pub create_transport: Option<ServerTransportFactory>,
    /// Optional PostHog HTTP poster override (for keyed-client tests).
    pub poster: Option<Arc<dyn PostHogPoster>>,
    /// Wall clock override returning epoch ms.
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// UUID v4 generator override.
    pub random_uuid: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Crash host override.
    pub crash_host: Option<Arc<CrashHost>>,
    /// Crash flush timeout override in milliseconds.
    pub crash_flush_cap_ms: Option<u64>,
    /// Exit flush timeout override in milliseconds.
    pub exit_flush_cap_ms: Option<u64>,
    /// Opt-out flush timeout override in milliseconds.
    pub opt_out_cap_ms: Option<u64>,
    /// Rethrow callback for fatal crashes.
    pub rethrow: Option<Arc<dyn Fn(ServerErrorValue) + Send + Sync>>,
}

impl ServerAnalyticsContext {
    /// Current wall clock in epoch milliseconds.
    fn now_ms(&self) -> i64 {
        match &self.now {
            Some(f) => f(),
            None => SystemClock::new().now_ms(),
        }
    }

    /// UTC `YYYY-MM-DD` date string (`today`).
    fn today(&self) -> String {
        calendar_day(self.now_ms(), 0)
    }

    fn build_config(&self) -> AnalyticsBuildConfig<'static> {
        self.build_config.unwrap_or(ANALYTICS_BUILD_CONFIG)
    }
}

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn pause(duration: Duration) {
    let (_keep, idle) = mpsc::channel::<()>();
    let _ignored = idle.recv_timeout(duration);
}

/// Path to `aiden-analytics.json` (`serverAnalyticsFile`).
pub fn server_analytics_file(agent_dir: &Path) -> PathBuf {
    agent_dir.join(SERVER_ANALYTICS_FILE)
}

/// Path to the OS lockfile guarding `aiden-analytics.json` (`leaseGuardPath`).
pub fn consent_lock_file(agent_dir: &Path) -> PathBuf {
    agent_dir.join(format!("{SERVER_ANALYTICS_FILE}.lease.lock"))
}

const UNREADABLE_STATE: AnalyticsState = AnalyticsState {
    enabled: false,
    install_id: None,
    notice_shown_at: None,
    last_active_day: None,
    last_version: None,
};

/// Reads the consent file (`readServerAnalyticsState`).
///
/// Missing file reads as [`DEFAULT_ANALYTICS_STATE`] (which has no notice and sends nothing).
/// Unreadable or damaged files count as off so a corrupt file can never undo an opt-out.
pub fn read_server_analytics_state(agent_dir: &Path) -> AnalyticsState {
    let text = match std::fs::read_to_string(server_analytics_file(agent_dir)) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return DEFAULT_ANALYTICS_STATE,
        Err(_) => return UNREADABLE_STATE,
    };
    let Ok(raw) = aiden_json::parse(&text) else {
        return UNREADABLE_STATE;
    };
    match raw.as_object().and_then(|o| o.get("enabled")) {
        Some(Value::Bool(_)) => parse_analytics_state(Some(&raw)),
        _ => UNREADABLE_STATE,
    }
}

struct LockGuard(File);

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ignored = flock(&self.0, FlockOperation::Unlock);
    }
}

/// Acquires an OS-level exclusive process-lifetime lock (`flock`) around `work`.
///
/// Releasing the file descriptor (or process death) releases the lock automatically.
pub fn with_consent_lock<T>(agent_dir: &Path, wait_ms: u64, work: impl FnOnce() -> T) -> Result<T, String> {
    let file_path = server_analytics_file(agent_dir);
    let lock_path = consent_lock_file(agent_dir);
    if let Some(parent) = lock_path.parent() {
        let _ignored = std::fs::create_dir_all(parent);
    }
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + Duration::from_millis(wait_ms);
    loop {
        let opened = open_lock_file(&lock_path)
            .map_err(|err| format!("Failed to open consent lock {}: {err}", lock_path.display()))?;
        match flock(&opened, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {
                let _lock = LockGuard(opened);
                return Ok(work());
            }
            Err(rustix::io::Errno::WOULDBLOCK) => {
                if clock.monotonic() >= deadline {
                    return Err(format!("Another Aiden process is changing {}. Try again.", file_path.display()));
                }
                pause(Duration::from_millis(LOCK_RETRY_MS));
            }
            Err(err) => return Err(format!("Failed to lock {}: {err}", file_path.display())),
        }
    }
}

fn open_lock_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    opts.open(path)
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static CONSENT_GENERATION: AtomicU64 = AtomicU64::new(0);

fn atomic_json(path: &Path, value: &Value) -> io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("state.json");
    let tmp = parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let text = aiden_json::to_string(value);
    {
        use std::io::Write as _;
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ignored = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Atomically updates `aiden-analytics.json` under the process-lifetime consent lock
/// (`updateServerAnalyticsState`).
pub fn update_server_analytics_state(
    agent_dir: &Path,
    mutate: impl FnOnce(AnalyticsState) -> Result<AnalyticsState, String>,
    wait_ms: u64,
) -> Result<AnalyticsState, String> {
    with_consent_lock(agent_dir, wait_ms, || {
        let current = read_server_analytics_state(agent_dir);
        let next = mutate(current.clone())?;
        if next != current {
            atomic_json(&server_analytics_file(agent_dir), &next.to_value()).map_err(|e| e.to_string())?;
            CONSENT_GENERATION.fetch_add(1, Ordering::SeqCst);
        }
        Ok(next)
    })?
}

fn admit_send(agent_dir: &Path, allow_send: &SendGate, signal: &PostSignal) -> Option<u64> {
    with_consent_lock(agent_dir, SERVER_LOCK_WAIT_MS, || {
        if signal.is_aborted() || !allow_send() {
            return None;
        }
        Some(CONSENT_GENERATION.load(Ordering::SeqCst))
    })
    .ok()
    .flatten()
}

/// Why a server cannot send (`ServerBlockReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerBlockReason {
    /// User turned telemetry off.
    Disabled,
    /// `DO_NOT_TRACK=1` or `AIDEN_ANALYTICS=0`.
    Environment,
    /// One-time terminal notice has not been shown.
    NoticePending,
    /// Build carries no project key.
    NoKey,
    /// `CI` environment variable is set.
    Ci,
}

impl ServerBlockReason {
    /// Wire/CLI string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Environment => "environment",
            Self::NoticePending => "notice_pending",
            Self::NoKey => "no_key",
            Self::Ci => "ci",
        }
    }
}

/// Whether a server may send (`ServerSendStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerSendStatus {
    /// Sending is allowed.
    CanSend,
    /// Sending is blocked for the given reason.
    Blocked(ServerBlockReason),
}

impl ServerSendStatus {
    /// True when sending is allowed.
    pub const fn can_send(self) -> bool {
        matches!(self, Self::CanSend)
    }

    /// Block reason if blocked.
    pub const fn reason(self) -> Option<ServerBlockReason> {
        match self {
            Self::CanSend => None,
            Self::Blocked(reason) => Some(reason),
        }
    }
}

/// The desktop's rules plus `CI` (`serverSendStatus`).
pub fn server_send_status(state: &AnalyticsState, env: &EnvSnapshot, has_key: bool) -> ServerSendStatus {
    if !env_disables_analytics(env) && env.get("CI").is_some() {
        return ServerSendStatus::Blocked(ServerBlockReason::Ci);
    }
    match analytics_send_status(state, env, has_key) {
        SendStatus::CanSend => ServerSendStatus::CanSend,
        SendStatus::Blocked(BlockReason::Disabled) => ServerSendStatus::Blocked(ServerBlockReason::Disabled),
        SendStatus::Blocked(BlockReason::Environment) => ServerSendStatus::Blocked(ServerBlockReason::Environment),
        SendStatus::Blocked(BlockReason::NoticePending) => ServerSendStatus::Blocked(ServerBlockReason::NoticePending),
        SendStatus::Blocked(BlockReason::NoKey) => ServerSendStatus::Blocked(ServerBlockReason::NoKey),
    }
}

/// Wraps a `PostHogPoster` so every outgoing HTTP request verifies consent under the OS lock and
/// releases the lock before blocking on network I/O, so `aiden telemetry off` is never blocked by
/// a slow or stalled send.
struct GatedPoster {
    agent_dir: PathBuf,
    allow_send: Option<SendGate>,
    inner: Arc<dyn PostHogPoster>,
}

impl PostHogPoster for GatedPoster {
    fn post(&self, url: &str, body: &str, signal: &PostSignal) -> Result<(), PostError> {
        let Some(allow_send) = &self.allow_send else {
            return self.inner.post(url, body, signal);
        };
        // Answered as Ok(()) when refused because the transport should not log errors for an opt-out.
        let Some(admitted_gen) = admit_send(&self.agent_dir, allow_send, signal) else {
            return Ok(());
        };
        // Re-verify cancellation, in-process consent generation, and on-disk consent immediately
        // before starting blocking HTTP I/O so an opt-out racing the lock release prevents the
        // send without holding the OS lock across a stalled network call.
        // Accepted residual window (A-m2): a cross-process `telemetry off` that lands strictly
        // between this re-check and `inner.post` can still let one in-flight request leave,
        // because holding the OS file lock across blocking network I/O would wedge `telemetry off`.
        if signal.is_aborted() || CONSENT_GENERATION.load(Ordering::SeqCst) != admitted_gen || !allow_send() {
            return Ok(());
        }
        self.inner.post(url, body, signal)
    }
}

/// Enforces `shutdown(timeout)` on [`PostHogTransport`], aborting pending retries via `discard()`
/// when the cap elapses.
struct CappedShutdownTransport {
    inner: Arc<PostHogTransport>,
}

impl ServiceTransport for CappedShutdownTransport {
    fn capture(&self, message: AnalyticsMessage) {
        self.inner.capture(message);
    }

    fn revoke_queue(&self) {
        self.inner.revoke_queue();
    }

    fn capture_opt_out(&self, message: AnalyticsMessage) {
        self.inner.capture_opt_out(message);
    }

    fn capture_now(&self, message: AnalyticsMessage) -> bool {
        self.inner.capture_now(message)
    }

    fn capture_now_begin(&self, message: AnalyticsMessage) -> Box<dyn FnOnce() -> bool + Send> {
        self.inner.capture_now_begin(message)
    }

    fn flush(&self) {
        self.inner.flush();
    }

    fn shutdown(&self, timeout: Duration) {
        let inner = Arc::clone(&self.inner);
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("aiden-analytics-shutdown".to_owned()).spawn(move || {
            inner.shutdown(timeout);
            let _ignored = tx.send(());
        });
        if spawned.is_err() {
            self.inner.discard();
            return;
        }
        if rx.recv_timeout(timeout).is_err() {
            self.inner.discard();
        }
    }

    fn discard(&self) {
        self.inner.discard();
    }
}

/// The transport this build can use, or `None` (`serverTransportFactory`).
pub fn server_transport_factory(context: &ServerAnalyticsContext) -> Option<ServerTransportFactory> {
    if let Some(factory) = &context.create_transport {
        return Some(Arc::clone(factory));
    }
    if let Some(api_key) = context.build_config().project_key {
        let agent_dir = context.agent_dir.clone();
        let poster_override = context.poster.clone();
        return Some(Arc::new(move |allow_send| {
            let inner: Arc<dyn PostHogPoster> = poster_override.clone().unwrap_or_else(|| Arc::new(UreqPoster::new()));
            let gated = Arc::new(GatedPoster { agent_dir: agent_dir.clone(), allow_send, inner });
            let posthog =
                Arc::new(PostHogTransport::with_poster(api_key, gated, Duration::from_millis(10), Box::new(|_| {})));
            Ok(Arc::new(CappedShutdownTransport { inner: posthog }))
        }));
    }
    if context.env.get("AIDEN_ANALYTICS_DEBUG") == Some("1") {
        let stderr = Arc::clone(&context.stderr);
        return Some(Arc::new(move |_| {
            let stderr = Arc::clone(&stderr);
            Ok(Arc::new(LogTransport::new(Box::new(move |line| {
                stderr.write(&format!("{line}\n"));
            }))))
        }));
    }
    None
}

fn os_major() -> i64 {
    static OS_MAJOR: OnceLock<i64> = OnceLock::new();
    *OS_MAJOR.get_or_init(|| {
        // Matches `apps/aiden-desktop/src/analytics_wiring.rs`: macOS product major; elsewhere kernel major.
        let output = if cfg!(target_os = "macos") {
            std::process::Command::new("sw_vers").arg("-productVersion").output_locked()
        } else {
            std::process::Command::new("uname").arg("-r").output_locked()
        };
        let text = output.ok().and_then(|output| String::from_utf8(output.stdout).ok()).unwrap_or_default();
        let digits: String = text.trim().chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<i64>().ok().filter(|major| (0..=999).contains(major)).unwrap_or(0)
    })
}

fn read_app_version(app_dir: &Path) -> Result<String, String> {
    let text = match std::fs::read_to_string(app_dir.join("package.json")) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(env!("CARGO_PKG_VERSION").to_owned()),
        Err(err) => return Err(err.to_string()),
    };
    let parsed = aiden_json::parse(&text).map_err(|e| e.to_string())?;
    parsed
        .get("version")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "package.json missing version".to_owned())
}

fn super_properties(context: &ServerAnalyticsContext) -> Result<SuperProperties, String> {
    let version = read_app_version(&context.app_dir)?;
    let platform = if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "other"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86_64") {
        "x64"
    } else {
        "other"
    };
    Ok(SuperProperties {
        app_version: version,
        platform: platform.to_owned(),
        arch: arch.to_owned(),
        os_major: os_major(),
        surface: "server".to_owned(),
        channel: context.build_config().channel.as_str().to_owned(),
    })
}

fn crashes_today(agent_dir: &Path, day: &str) -> u64 {
    let Ok(text) = std::fs::read_to_string(agent_dir.join(SERVER_CRASH_COUNT_FILE)) else {
        return 0;
    };
    let Ok(parsed) = aiden_json::parse(&text) else {
        return 0;
    };
    let saved_day = parsed.get("day").and_then(Value::as_str);
    let saved_count = parsed.get("count").and_then(Value::as_f64);
    match (saved_day, saved_count) {
        (Some(d), Some(c)) if d == day && c.is_finite() && c >= 0.0 && c.fract() == 0.0 => c as u64,
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// Messageless server exception sanitization

// JS `\w` is strictly ASCII `[A-Za-z0-9_]`.
static HEADER_WITHOUT_MESSAGE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_$.]+(?: \[[A-Za-z0-9_]+\])?$").ok());
static HEADER_BEFORE_MESSAGE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_$.]+(?: \[[A-Za-z0-9_]+\])?: $").ok());

/// Returns the frames of a stack, or `None` if its header isn't the error's name and current
/// message (`stackBelowHeader`).
pub fn stack_below_header(stack: Option<&str>, message: Option<&str>) -> Option<String> {
    let stack = stack?;
    let message = message?;
    let (start, header_ok) = if message.is_empty() {
        let start = stack.find('\n').unwrap_or(stack.len());
        let ok = HEADER_WITHOUT_MESSAGE.as_ref().is_some_and(|re| re.is_match(&stack[..start]));
        (start, ok)
    } else {
        let start = stack.find(message)?;
        let ok = HEADER_BEFORE_MESSAGE.as_ref().is_some_and(|re| re.is_match(&stack[..start]));
        (start, ok)
    };
    if !header_ok {
        return None;
    }
    let frames = &stack[start + message.len()..];
    if frames.is_empty() || frames.starts_with('\n') { Some(frames.to_owned()) } else { None }
}

fn without_message(value: &ServerErrorValue, depth: usize, codes: &mut Vec<Option<String>>) -> ErrorInput {
    match value {
        ServerErrorValue::NonError => {
            codes.push(None);
            ErrorInput::Error { name: Some("NonError".to_owned()), message: String::new(), stack: None, cause: None }
        }
        ServerErrorValue::Error { name, message, stack, code, cause } => {
            codes.push(code.clone());
            let frames = stack_below_header(stack.as_deref(), message.as_deref());
            let next_cause = cause
                .as_deref()
                .filter(|_| depth < MAX_REPORTED_CAUSES)
                .map(|c| Arc::new(without_message(c, depth + 1, codes)));
            ErrorInput::Error { name: name.clone(), message: String::new(), stack: frames, cause: next_cause }
        }
    }
}

/// Builds a sanitized server exception: keeps type, frames and fixed system error codes, and never
/// any free-text message (`serverException`).
pub fn server_exception(value: &ServerErrorValue, app_roots: &[String]) -> SanitizedException {
    let mut codes = Vec::new();
    let link = without_message(value, 0, &mut codes);
    let mut exception = sanitize_exception(&link, app_roots);
    for (error, code) in exception.errors.iter_mut().zip(codes) {
        if let Some(code) = code
            && is_system_error_code(&code)
        {
            error.value = code;
        }
    }
    exception
}

// ---------------------------------------------------------------------------
// Running server analytics

struct ServiceCoreTransport(Arc<dyn ServiceTransport>);

impl CoreTransport for ServiceCoreTransport {
    fn capture(&self, message: AnalyticsMessage) -> Result<(), TransportError> {
        self.0.capture(message);
        Ok(())
    }
}

struct ClosureIds(Arc<dyn Fn() -> String + Send + Sync>);

impl IdSource for ClosureIds {
    fn uuid(&self) -> String {
        (self.0)()
    }
}

type RejectionReporter = Arc<dyn Fn(ServerErrorValue) + Send + Sync>;

static REPORT_REJECTION: LazyLock<Mutex<Option<RejectionReporter>>> = LazyLock::new(|| Mutex::new(None));

/// Reports a rejection the server logged and survived (`reportServerRejection`).
pub fn report_server_rejection(reason: ServerErrorValue) {
    let reporter = guard(&REPORT_REJECTION).clone();
    if let Some(reporter) = reporter {
        let call = std::panic::AssertUnwindSafe(|| reporter(reason));
        let _ignored = std::panic::catch_unwind(call);
    }
}

struct Gate {
    done: Mutex<bool>,
    cvar: Condvar,
    notify: Notify,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self { done: Mutex::new(false), cvar: Condvar::new(), notify: Notify::new() })
    }

    fn is_done(&self) -> bool {
        *guard(&self.done)
    }

    fn complete(&self) {
        let mut done = guard(&self.done);
        *done = true;
        self.cvar.notify_all();
        self.notify.notify_waiters();
    }

    fn wait_blocking(&self) {
        let mut done = guard(&self.done);
        while !*done {
            done = self.cvar.wait(done).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn wait_blocking_timeout(&self, timeout: Duration) -> bool {
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + timeout;
        let mut done = guard(&self.done);
        while !*done {
            let now = clock.monotonic();
            if now >= deadline {
                return false;
            }
            let (next, _) =
                self.cvar.wait_timeout(done, deadline - now).unwrap_or_else(std::sync::PoisonError::into_inner);
            done = next;
        }
        true
    }

    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_done() {
                return;
            }
            notified.await;
        }
    }
}

enum CoreState {
    Pending(Vec<(String, Option<Object>)>),
    Ready(Arc<AnalyticsCore>),
}

type PanicHookFn = Box<dyn Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync + 'static>;

static PROCESS_CRASH_HOST: LazyLock<Arc<CrashHost>> = LazyLock::new(|| Arc::new(CrashHost::new()));
static PROCESS_PANIC_RUN: LazyLock<Mutex<Option<Arc<RunInner>>>> = LazyLock::new(|| Mutex::new(None));
static PREVIOUS_PANIC_HOOK: OnceLock<PanicHookFn> = OnceLock::new();
static PANIC_HOOK_ONCE: Once = Once::new();

fn panic_info_to_error_value(info: &std::panic::PanicHookInfo<'_>) -> ServerErrorValue {
    let payload = if let Some(text) = info.payload().downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = info.payload().downcast_ref::<String>() {
        text.clone()
    } else {
        String::new()
    };
    let frames = info
        .location()
        .map_or_else(String::new, |loc| format!("    at panic ({}:{}:{})", loc.file(), loc.line(), loc.column()));
    ServerErrorValue::with_stack("Error", &payload, &frames)
}

fn ensure_process_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        let _ignored = PREVIOUS_PANIC_HOOK.set(previous);
        std::panic::set_hook(Box::new(|info| {
            let active = guard(&PROCESS_PANIC_RUN).clone();
            if let Some(run) = active {
                let error = panic_info_to_error_value(info);
                let _ignored = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run.on_panic_sync(&error);
                }));
            }
            if let Some(previous) = PREVIOUS_PANIC_HOOK.get() {
                previous(info);
            }
        }));
    });
}

fn default_rethrow(error: ServerErrorValue) {
    match &error {
        ServerErrorValue::Error { name, message, stack, .. } => {
            if let Some(stack) = stack {
                eprintln!("{stack}");
            } else {
                let kind = name.as_deref().unwrap_or("Error");
                let msg = message.as_deref().unwrap_or("");
                if msg.is_empty() {
                    eprintln!("{kind}");
                } else {
                    eprintln!("{kind}: {msg}");
                }
            }
        }
        ServerErrorValue::NonError => eprintln!("Uncaught non-error exception"),
    }
    std::process::exit(1);
}

#[derive(Clone)]
struct CrashGateEntry {
    gate: Arc<Gate>,
    /// True only when a fatal `CrashHost` uncaught error owns process exit through `rethrow`.
    fatal_rethrow: bool,
}

/// Ensures a non-rethrow crash gate is always cleared and completed, even on early return or unwind.
struct CrashGateGuard {
    inner: Arc<RunInner>,
    gate: Arc<Gate>,
}

impl Drop for CrashGateGuard {
    fn drop(&mut self) {
        {
            let mut slot = guard(&self.inner.crash_gate);
            if slot.as_ref().is_some_and(|entry| Arc::ptr_eq(&entry.gate, &self.gate)) {
                *slot = None;
            }
        }
        self.gate.complete();
    }
}

const MAX_QUEUED_SURVIVABLE_PANICS: usize = 32;

struct RunInner {
    launch: ServerLaunch,
    context: ServerAnalyticsContext,
    crash_host: Arc<CrashHost>,
    uses_process_panic_hook: bool,
    main_thread_id: std::thread::ThreadId,
    rethrow: Arc<dyn Fn(ServerErrorValue) + Send + Sync>,
    started_at: Duration,
    clock: SystemClock,
    core_state: Mutex<CoreState>,
    transport: Mutex<Option<Arc<dyn ServiceTransport>>>,
    install_id: Mutex<Option<String>>,
    stopped: AtomicBool,
    listener_id: Mutex<Option<u64>>,
    activation: Arc<Gate>,
    crash_gate: Mutex<Option<CrashGateEntry>>,
    survivable_panic_queue: Mutex<std::collections::VecDeque<ServerErrorValue>>,
    survivable_panic_draining: AtomicBool,
}

impl RunInner {
    fn detach(self: &Arc<Self>) {
        if let Some(id) = guard(&self.listener_id).take() {
            self.crash_host.remove_listener(id);
        }
        if self.uses_process_panic_hook {
            let mut active = guard(&PROCESS_PANIC_RUN);
            if active.as_ref().is_some_and(|current| Arc::ptr_eq(current, self)) {
                *active = None;
            }
        }
        set_analytics_reporter(None, None);
        set_phone_paired_reporter(None);
        *guard(&REPORT_REJECTION) = None;
    }

    fn stop(self: &Arc<Self>) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        self.detach();
        let transport = guard(&self.transport).clone();
        if let Some(transport) = transport {
            transport.revoke_queue();
            std::thread::spawn(move || {
                transport.discard();
            });
        }
    }

    fn consent_holds(self: &Arc<Self>) -> bool {
        if self.stopped.load(Ordering::SeqCst) {
            return false;
        }
        let current = read_server_analytics_state(&self.context.agent_dir);
        let expected = guard(&self.install_id).clone();
        if current.enabled && expected.is_some() && current.install_id == expected {
            return true;
        }
        self.stop();
        false
    }

    fn report_event(&self, event: &str, props: Option<&Object>) {
        let ready_core = {
            let mut state = guard(&self.core_state);
            match &mut *state {
                CoreState::Ready(core) => Some(Arc::clone(core)),
                CoreState::Pending(early) => {
                    if !self.stopped.load(Ordering::SeqCst) && early.len() < MAX_EARLY_EVENTS {
                        early.push((event.to_owned(), props.cloned()));
                    }
                    None
                }
            }
        };
        if let Some(core) = ready_core {
            core.track_raw(event, props);
        }
    }

    fn capture_error(&self, error: &ServerErrorValue, level: ExceptionLevel, origin: ExceptionOrigin) {
        let core = match &*guard(&self.core_state) {
            CoreState::Ready(core) => Arc::clone(core),
            CoreState::Pending(_) => return,
        };
        let app_roots = vec![self.context.app_dir.to_string_lossy().into_owned()];
        let sanitized = server_exception(error, &app_roots);
        let uptime_seconds = (self.clock.monotonic().saturating_sub(self.started_at)).as_secs_f64();
        let ctx = ExceptionContext {
            source: ExceptionSource::Server,
            level,
            process_type: Some(ExceptionProcessType::Server),
            origin: Some(origin),
            uptime_seconds: Some(uptime_seconds),
            app_version: None,
            event_id: None,
            occurred_at: None,
        };
        let _ignored = core.capture_sanitized_exception(&sanitized, &ctx);
    }

    fn record_fatal_crash_day(&self) {
        let day = self.context.today();
        let count = crashes_today(&self.context.agent_dir, &day) + 1;
        let mut record = Object::new();
        record.insert("day", day.as_str().into());
        record.insert("count", Value::Number(count as f64));
        let _ignored = atomic_json(&self.context.agent_dir.join(SERVER_CRASH_COUNT_FILE), &Value::Object(record));
    }

    fn on_panic_sync(self: &Arc<Self>, error: &ServerErrorValue) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        // Panics inside spawned Tokio tasks (`tokio::spawn` / `spawn_blocking`) OR non-main
        // `std::thread` workers are caught by their task/thread harness, so the server process
        // survives. Top-level panics on the main thread are fatal crashes.
        let is_main_thread =
            std::thread::current().id() == self.main_thread_id || std::thread::current().name() == Some("main");
        let survivable = tokio::task::try_id().is_some() || !is_main_thread;

        if survivable {
            // Queue concurrent survivable panics instead of dropping them when another capture is
            // already in flight.
            {
                let mut queue = guard(&self.survivable_panic_queue);
                if queue.len() < MAX_QUEUED_SURVIVABLE_PANICS {
                    queue.push_back(error.clone());
                }
            }
            if self.survivable_panic_draining.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err()
            {
                return;
            }
            let cap = Duration::from_millis(self.context.crash_flush_cap_ms.unwrap_or(CRASH_FLUSH_CAP_MS));
            loop {
                let mut batch = Vec::new();
                {
                    let mut queue = guard(&self.survivable_panic_queue);
                    while let Some(item) = queue.pop_front() {
                        batch.push(item);
                    }
                }
                if !batch.is_empty()
                    && !self.stopped.load(Ordering::SeqCst)
                    && self.activation.wait_blocking_timeout(cap)
                {
                    for item in &batch {
                        self.capture_error(item, ExceptionLevel::Error, ExceptionOrigin::UncaughtException);
                    }
                    if let Some(transport) = guard(&self.transport).clone() {
                        // Flush in the background so caught panics never stall worker threads or
                        // delay shutdown on a slow network; `finish()` flushes on exit.
                        let _ignored = std::thread::Builder::new()
                            .name("aiden-analytics-panic-flush".to_owned())
                            .spawn(move || {
                                transport.flush();
                            });
                    }
                }
                self.survivable_panic_draining.store(false, Ordering::SeqCst);
                let has_more = !guard(&self.survivable_panic_queue).is_empty();
                if !has_more
                    || self.stopped.load(Ordering::SeqCst)
                    || self
                        .survivable_panic_draining
                        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                        .is_err()
                {
                    break;
                }
            }
            return;
        }

        let gate = Gate::new();
        {
            let mut slot = guard(&self.crash_gate);
            if slot.is_some() {
                return;
            }
            *slot = Some(CrashGateEntry { gate: Arc::clone(&gate), fatal_rethrow: false });
        }
        let _gate_guard = CrashGateGuard { inner: Arc::clone(self), gate };

        let cap = Duration::from_millis(self.context.crash_flush_cap_ms.unwrap_or(CRASH_FLUSH_CAP_MS));
        let deadline = self.clock.monotonic() + cap;
        self.record_fatal_crash_day();
        if self.activation.wait_blocking_timeout(cap) {
            self.capture_error(error, ExceptionLevel::Fatal, ExceptionOrigin::UncaughtException);
            if let Some(transport) = guard(&self.transport).clone() {
                let remaining = deadline.saturating_sub(self.clock.monotonic());
                if !remaining.is_zero() {
                    let (tx, rx) = mpsc::channel();
                    let spawned =
                        std::thread::Builder::new().name("aiden-analytics-panic-flush".to_owned()).spawn(move || {
                            transport.flush();
                            let _ignored = tx.send(());
                        });
                    if spawned.is_ok() {
                        let _ignored = rx.recv_timeout(remaining);
                    }
                }
            }
        }
        self.detach();
    }

    fn activate(self: &Arc<Self>, create_transport: ServerTransportFactory) {
        if self.stopped.load(Ordering::SeqCst) {
            self.activation.complete();
            return;
        }
        let ids: Box<dyn IdSource> = match &self.context.random_uuid {
            Some(f) => Box::new(ClosureIds(Arc::clone(f))),
            None => Box::new(RandomIds),
        };
        let state = update_server_analytics_state(
            &self.context.agent_dir,
            |current| ensure_install_id(current, ids.as_ref()).map_err(|e| e.to_string()),
            SERVER_LOCK_WAIT_MS,
        );
        let Ok(state) = state else {
            self.stop();
            self.activation.complete();
            return;
        };
        let Some(id) = state.install_id.filter(|_| state.enabled) else {
            self.stop();
            self.activation.complete();
            return;
        };
        *guard(&self.install_id) = Some(id.clone());

        let allow_send: SendGate = {
            let inner = Arc::clone(self);
            Arc::new(move || inner.consent_holds())
        };
        let created = match create_transport(Some(allow_send)) {
            Ok(transport) => transport,
            Err(_) => {
                self.stop();
                self.activation.complete();
                return;
            }
        };
        if self.stopped.load(Ordering::SeqCst) {
            created.discard();
            self.activation.complete();
            return;
        }
        let Ok(super_props) = super_properties(&self.context) else {
            created.discard();
            self.stop();
            self.activation.complete();
            return;
        };
        let distinct_id = {
            let inner = Arc::clone(self);
            let id = id.clone();
            Box::new(move || if inner.consent_holds() { Some(id.clone()) } else { None })
        };
        let core = Arc::new(AnalyticsCore::new(CoreOptions {
            transport: Box::new(ServiceCoreTransport(Arc::clone(&created))),
            distinct_id,
            super_properties: super_props,
            app_roots: vec![self.context.app_dir.to_string_lossy().into_owned()],
            limits: None,
            on_internal_error: None,
        }));
        *guard(&self.transport) = Some(Arc::clone(&created));
        let queued = {
            let mut state = guard(&self.core_state);
            let prev = std::mem::replace(&mut *state, CoreState::Ready(Arc::clone(&core)));
            match prev {
                CoreState::Pending(early) => early,
                CoreState::Ready(_) => Vec::new(),
            }
        };
        for (event, props) in queued {
            core.track_raw(&event, props.as_ref());
        }
        self.activation.complete();
        // Flush queued startup events without blocking activation completion.
        let flush_transport = Arc::clone(&created);
        let _ignored = std::thread::Builder::new().name("aiden-analytics-start-flush".to_owned()).spawn(move || {
            flush_transport.flush();
        });
    }

    fn on_uncaught(self: &Arc<Self>, error: ServerErrorValue, origin: &str) {
        let fatal = self.crash_host.listener_count() == 1;
        let gate = Gate::new();
        {
            let mut slot = guard(&self.crash_gate);
            if slot.is_some() {
                return;
            }
            *slot = Some(CrashGateEntry { gate: Arc::clone(&gate), fatal_rethrow: fatal });
        }
        if fatal {
            self.record_fatal_crash_day();
        }
        let cap_ms = self.context.crash_flush_cap_ms.unwrap_or(CRASH_FLUSH_CAP_MS);
        let origin_enum = if origin == "unhandledRejection" {
            ExceptionOrigin::UnhandledRejection
        } else {
            ExceptionOrigin::UncaughtException
        };
        let inner = Arc::clone(self);
        let spawn_work = async move {
            let _non_fatal_guard = (!fatal).then(|| CrashGateGuard { inner: Arc::clone(&inner), gate });
            let _ignored = tokio::time::timeout(Duration::from_millis(cap_ms), async {
                inner.activation.wait().await;
                inner.capture_error(
                    &error,
                    if fatal { ExceptionLevel::Fatal } else { ExceptionLevel::Error },
                    origin_enum,
                );
                let transport = guard(&inner.transport).clone();
                if let Some(transport) = transport {
                    let _ignored = tokio::task::spawn_blocking(move || transport.flush()).await;
                }
            })
            .await;

            if !fatal {
                return;
            }
            if let Some(id) = guard(&inner.listener_id).take() {
                inner.crash_host.remove_listener(id);
            }
            (inner.rethrow)(error);
            // Leave fatal_rethrow crash_gate pending so finish() cannot overtake a fatal crash.
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(spawn_work);
        } else {
            // Fallback when called outside a tokio runtime.
            let _ignored = std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_time().build() {
                    rt.block_on(spawn_work);
                }
            });
        }
    }
}

/// Active analytics session for one `aiden serve` process (`ServerAnalyticsRun`).
#[derive(Clone)]
pub struct ServerAnalyticsRun {
    inner: Option<Arc<RunInner>>,
}

impl ServerAnalyticsRun {
    fn inert() -> Self {
        Self { inner: None }
    }

    /// Marks the server as up (`ready`). A start that fails before this is not counted.
    pub fn ready(&self) {
        let Some(inner) = &self.inner else { return };
        let mut props = Object::new();
        props.insert("launch", inner.launch.as_str().into());
        inner.report_event("server_started", Some(&props));
        if let Some(transport) = guard(&inner.transport).clone() {
            let _ignored =
                std::thread::Builder::new().name("aiden-analytics-ready-flush".to_owned()).spawn(move || {
                    transport.flush();
                });
        }
    }

    /// Sends what is queued within a short cap before exiting (`finish`).
    pub async fn finish(&self) {
        let Some(inner) = &self.inner else { return };
        let crash_wait_cap = Duration::from_millis(
            inner.context.crash_flush_cap_ms.unwrap_or(CRASH_FLUSH_CAP_MS).saturating_add(SERVE_EXIT_FLUSH_CAP_MS),
        );
        let initial_entry = guard(&inner.crash_gate).clone();
        if let Some(entry) = initial_entry {
            if entry.fatal_rethrow {
                entry.gate.wait().await;
            } else {
                let _ignored = tokio::time::timeout(crash_wait_cap, entry.gate.wait()).await;
            }
        }
        let cap_ms = inner.context.exit_flush_cap_ms.unwrap_or(SERVE_EXIT_FLUSH_CAP_MS);
        let cap = Duration::from_millis(cap_ms);
        let timed = tokio::time::timeout(cap, async {
            inner.activation.wait().await;
            let transport = guard(&inner.transport).clone();
            if let Some(transport) = transport {
                let _ignored = tokio::task::spawn_blocking(move || transport.shutdown(cap)).await;
            }
        })
        .await;
        if timed.is_err()
            && let Some(transport) = guard(&inner.transport).clone()
        {
            transport.discard();
        }
        loop {
            let entry = guard(&inner.crash_gate).clone();
            let Some(entry) = entry else { break };
            if entry.fatal_rethrow {
                entry.gate.wait().await;
            } else if tokio::time::timeout(crash_wait_cap, entry.gate.wait()).await.is_err() {
                break;
            }
        }
        inner.stopped.store(true, Ordering::SeqCst);
        inner.detach();
    }
}

fn create_run(
    launch: ServerLaunch,
    context: ServerAnalyticsContext,
    create_transport: ServerTransportFactory,
) -> ServerAnalyticsRun {
    let uses_process_panic_hook = context.crash_host.is_none();
    let crash_host = if let Some(host) = &context.crash_host {
        Arc::clone(host)
    } else {
        ensure_process_panic_hook();
        Arc::clone(&PROCESS_CRASH_HOST)
    };
    let rethrow = context.rethrow.clone().unwrap_or_else(|| Arc::new(default_rethrow));
    let clock = SystemClock::new();
    let started_at = clock.monotonic();
    let inner = Arc::new(RunInner {
        launch,
        context,
        crash_host: Arc::clone(&crash_host),
        uses_process_panic_hook,
        main_thread_id: std::thread::current().id(),
        rethrow,
        started_at,
        clock,
        core_state: Mutex::new(CoreState::Pending(Vec::new())),
        transport: Mutex::new(None),
        install_id: Mutex::new(None),
        stopped: AtomicBool::new(false),
        listener_id: Mutex::new(None),
        activation: Gate::new(),
        crash_gate: Mutex::new(None),
        survivable_panic_queue: Mutex::new(std::collections::VecDeque::new()),
        survivable_panic_draining: AtomicBool::new(false),
    });

    {
        let inner = Arc::clone(&inner);
        set_analytics_reporter(
            Some(Arc::new(move |event, props| {
                inner.report_event(event, props);
            })),
            None,
        );
    }
    {
        let inner = Arc::clone(&inner);
        set_phone_paired_reporter(Some(Arc::new(move |event| {
            let mut props = Object::new();
            props.insert("transport", event.transport.into());
            props.insert("device_count", event.device_count.into());
            inner.report_event("phone_paired", Some(&props));
        })));
    }

    if uses_process_panic_hook {
        *guard(&PROCESS_PANIC_RUN) = Some(Arc::clone(&inner));
    }

    let listener_id = {
        let inner = Arc::clone(&inner);
        crash_host.on(Arc::new(move |error, origin| {
            inner.on_uncaught(error, origin);
        }))
    };
    *guard(&inner.listener_id) = Some(listener_id);

    {
        let inner = Arc::clone(&inner);
        *guard(&REPORT_REJECTION) = Some(Arc::new(move |reason| {
            let inner = Arc::clone(&inner);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    inner.activation.wait().await;
                    inner.capture_error(&reason, ExceptionLevel::Error, ExceptionOrigin::UnhandledRejection);
                });
            } else if inner.activation.is_done() {
                inner.capture_error(&reason, ExceptionLevel::Error, ExceptionOrigin::UnhandledRejection);
            } else {
                let _ignored =
                    std::thread::Builder::new().name("aiden-analytics-rejection".to_owned()).spawn(move || {
                        inner.activation.wait_blocking();
                        inner.capture_error(&reason, ExceptionLevel::Error, ExceptionOrigin::UnhandledRejection);
                    });
            }
        }));
    }

    // Off the startup path: nothing here delays the server that is starting.
    let bg = Arc::clone(&inner);
    let _ignored = std::thread::Builder::new().name("aiden-analytics-activate".to_owned()).spawn(move || {
        bg.activate(create_transport);
    });

    ServerAnalyticsRun { inner: Some(inner) }
}

/// Shows the one-time notice and records it (`showServerNotice`). Never panics or errors.
pub fn show_server_notice(context: &ServerAnalyticsContext) {
    let Some(_) = server_transport_factory(context) else { return };
    let status = server_send_status(&read_server_analytics_state(&context.agent_dir), &context.env, true);
    if status != ServerSendStatus::Blocked(ServerBlockReason::NoticePending) {
        return;
    }
    context.stderr.write(SERVER_ANALYTICS_NOTICE);
    let now_ms = context.now_ms();
    let _ignored = update_server_analytics_state(
        &context.agent_dir,
        |current| Ok(mark_notice_shown(current, now_ms)),
        SERVER_LOCK_WAIT_MS,
    );
}

/// Shows the notice only when stderr is attached to a terminal (`showServerNoticeInTerminal`).
pub fn show_server_notice_in_terminal(context: &ServerAnalyticsContext) {
    if context.stderr.is_tty() {
        show_server_notice(context);
    }
}

/// Starts reporting for this `aiden serve` process if it may send (`startServerAnalytics`).
pub fn start_server_analytics(launch: ServerLaunch, context: &ServerAnalyticsContext) -> ServerAnalyticsRun {
    show_server_notice_in_terminal(context);
    let Some(create_transport) = server_transport_factory(context) else {
        return ServerAnalyticsRun::inert();
    };
    let state = read_server_analytics_state(&context.agent_dir);
    if !server_send_status(&state, &context.env, true).can_send() {
        return ServerAnalyticsRun::inert();
    }
    if crashes_today(&context.agent_dir, &context.today()) >= MAX_CRASH_REPORTS_PER_DAY {
        return ServerAnalyticsRun::inert();
    }
    create_run(launch, context.clone(), create_transport)
}

/// Sends the final `analytics_disabled` event under the old install ID (`sendServerOptOut`).
pub async fn send_server_opt_out(
    install_id: &str,
    context: &ServerAnalyticsContext,
    create_transport: ServerTransportFactory,
) {
    let cap_ms = context.opt_out_cap_ms.unwrap_or(OPT_OUT_CAP_MS);
    let Ok(super_props) = super_properties(context) else { return };
    let Ok(created) = create_transport(None) else { return };
    let captured: Arc<Mutex<Option<AnalyticsMessage>>> = Arc::default();
    struct CaptureOne(Arc<Mutex<Option<AnalyticsMessage>>>);
    impl CoreTransport for CaptureOne {
        fn capture(&self, message: AnalyticsMessage) -> Result<(), TransportError> {
            *guard(&self.0) = Some(message);
            Ok(())
        }
    }
    let id_owned = install_id.to_owned();
    let core = AnalyticsCore::new(CoreOptions {
        transport: Box::new(CaptureOne(Arc::clone(&captured))),
        distinct_id: Box::new(move || Some(id_owned.clone())),
        super_properties: super_props,
        app_roots: vec![context.app_dir.to_string_lossy().into_owned()],
        limits: None,
        on_internal_error: None,
    });
    let _ignored = core.track_raw("analytics_disabled", Some(&Object::new()));
    let final_message = guard(&captured).take();
    if let Some(message) = final_message {
        let transport_for_send = Arc::clone(&created);
        let _ignored = tokio::time::timeout(
            Duration::from_millis(cap_ms),
            tokio::task::spawn_blocking(move || transport_for_send.capture_opt_out(message)),
        )
        .await;
    }
    let transport_for_discard = Arc::clone(&created);
    let _ignored = tokio::task::spawn_blocking(move || transport_for_discard.discard()).await;
}

// ---------------------------------------------------------------------------
// `aiden telemetry status | on | off` (packages/cli/src/telemetry.ts)

/// Report returned by [`telemetry_command`] (`TelemetryReport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryReport {
    /// Whether the user setting is enabled.
    pub enabled: bool,
    /// Whether this install can send right now.
    pub sending: bool,
    /// Why sending is blocked, if not sending.
    pub reason: Option<ServerBlockReason>,
    /// Path to `aiden-analytics.json`.
    pub file: PathBuf,
}

impl TelemetryReport {
    /// Serializes to the CLI JSON shape (`enabled`, `sending`, optional `reason`, `file`).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("enabled", self.enabled.into());
        o.insert("sending", self.sending.into());
        if let Some(reason) = self.reason {
            o.insert("reason", reason.as_str().into());
        }
        o.insert("file", self.file.to_string_lossy().as_ref().into());
        Value::Object(o)
    }
}

fn telemetry_report(state: &AnalyticsState, context: &ServerAnalyticsContext) -> TelemetryReport {
    let status = server_send_status(state, &context.env, server_transport_factory(context).is_some());
    TelemetryReport {
        enabled: state.enabled,
        sending: status.can_send(),
        reason: status.reason(),
        file: server_analytics_file(&context.agent_dir),
    }
}

/// `aiden telemetry status | on | off` (`telemetryCommand`).
pub async fn telemetry_command(
    agent_dir: &Path,
    args: &[&str],
    context: &ServerAnalyticsContext,
) -> Result<TelemetryReport, String> {
    let action = args.first().copied().unwrap_or("status");
    if args.len() > 1 {
        return Err(TELEMETRY_USAGE.to_owned());
    }
    match action {
        "status" => Ok(telemetry_report(&read_server_analytics_state(agent_dir), context)),
        "on" => {
            let now_ms = context.now_ms();
            let next = update_server_analytics_state(
                agent_dir,
                |state| Ok(mark_notice_shown(enable_analytics(state), now_ms)),
                CONSENT_SWITCH_WAIT_MS,
            )?;
            Ok(telemetry_report(&next, context))
        }
        "off" => {
            let mut before = DEFAULT_ANALYTICS_STATE;
            let after = update_server_analytics_state(
                agent_dir,
                |state| {
                    before = state.clone();
                    Ok(disable_analytics(state))
                },
                CONSENT_SWITCH_WAIT_MS,
            )?;
            if let Some(create_transport) = server_transport_factory(context) {
                let could_send = server_send_status(&before, &context.env, true).can_send();
                if could_send && let Some(install_id) = before.install_id {
                    send_server_opt_out(&install_id, context, create_transport).await;
                }
            }
            Ok(telemetry_report(&after, context))
        }
        _ => Err(TELEMETRY_USAGE.to_owned()),
    }
}
