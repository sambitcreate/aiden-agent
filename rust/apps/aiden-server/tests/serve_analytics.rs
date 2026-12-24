//! port-of: packages/cli/tests/analytics.test.mjs
//!
//! Server analytics parity tests: one-time notice, consent file and OS lock, `aiden telemetry`,
//! crash/rejection sanitization and flush caps, keyed PostHog transport gating, and CLI dispatch.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::Duration;

use aiden_analytics::build_config::{AnalyticsBuildConfig, Channel};
use aiden_analytics::core::{AnalyticsMessage, validate_outgoing_event};
use aiden_analytics::report::report_analytics_event;
use aiden_analytics::transport::{PostError, PostHogPoster, PostSignal, ServiceTransport};
use aiden_core::{Clock as _, EnvSnapshot, SystemClock};
use aiden_json::{Object, Value, json};
use aiden_remote_crypto::{CryptoError, RandomSource, encode_base64, encode_base64url};
use aiden_remote_host::HostResult;
use aiden_remote_host::pairing::{
    PairingDependencies, PairingDevices, PairingHooks, PairingService, PairingTransport, phone_paired_settled,
};
use aiden_remote_host::state::{DeviceProjection, DeviceType, IssueDeviceInput, IssuedCredential};
use aiden_remote_host::util::BoxFut;
use aiden_server::serve_analytics::{
    CRASH_FLUSH_CAP_MS, CrashHost, LAUNCHD_LABEL, MAX_CRASH_REPORTS_PER_DAY, ProcessStderr, SERVE_EXIT_FLUSH_CAP_MS,
    SERVER_ANALYTICS_FILE, SERVER_ANALYTICS_NOTICE, SERVER_CRASH_COUNT_FILE, SendGate, ServerAnalyticsContext,
    ServerAnalyticsRun, ServerBlockReason, ServerErrorValue, ServerLaunch, ServerStderr, ServerTransportFactory,
    consent_lock_file, report_server_rejection, resolve_server_launch, runs_under_service_manager,
    server_analytics_file, server_transport_factory, show_server_notice, show_server_notice_in_terminal,
    stack_below_header, start_server_analytics, telemetry_command, update_server_analytics_state, with_consent_lock,
};
use tempfile::TempDir;
use tokio::sync::Mutex as AsyncMutex;

const SHOWN: &str = "2026-11-01T00:00:00.000Z";
const INSTALL_ID: &str = "0b6f4a6e-3c1d-4f8e-9a2b-7c5d1e0f9a8b";
const NEW_ID: &str = "1c7f5b7f-4d2e-4a9f-8b3c-8d6e2f1a0b9c";
const KEY: &str = "phc_abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";

/// Serializes tests that bind the process-wide `analytics-report` / `REPORT_REJECTION` seams.
static GLOBAL_SEAM_LOCK: LazyLock<AsyncMutex<()>> = LazyLock::new(|| AsyncMutex::new(()));

fn allowed_state() -> Value {
    json!({ "enabled": true, "noticeShownAt": SHOWN })
}

fn allowed_with_id() -> Value {
    json!({ "enabled": true, "noticeShownAt": SHOWN, "installId": INSTALL_ID })
}

fn read_state(agent_dir: &Path) -> Value {
    let text = std::fs::read_to_string(server_analytics_file(agent_dir)).unwrap();
    aiden_json::parse(&text).unwrap()
}

fn event_names(sent: &[AnalyticsMessage]) -> Vec<String> {
    sent.iter().map(|m| m.event.clone()).collect()
}

fn env_from(pairs: &[(&str, &str)]) -> EnvSnapshot {
    EnvSnapshot::from_pairs(pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())))
}

/// Gives something that must not happen the time to happen.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}

/// Waits until `done` holds. Starting reads the system's version and saves the install ID off the
/// startup path, which takes as long as the computer needs.
async fn until(what: &str, done: impl Fn() -> bool) {
    let held = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    assert!(tokio::time::timeout(Duration::from_secs(30), held).await.is_ok(), "{what}");
}

struct CapturedStderr {
    is_tty: bool,
    buf: Mutex<String>,
}

impl CapturedStderr {
    fn new(is_tty: bool) -> Arc<Self> {
        Arc::new(Self { is_tty, buf: Mutex::new(String::new()) })
    }

    fn text(&self) -> String {
        self.buf.lock().unwrap().clone()
    }
}

impl ServerStderr for CapturedStderr {
    fn write(&self, text: &str) {
        self.buf.lock().unwrap().push_str(text);
    }

    fn is_tty(&self) -> bool {
        self.is_tty
    }
}

#[derive(Default)]
struct FakeTransport {
    sent: Arc<Mutex<Vec<AnalyticsMessage>>>,
    calls: Arc<Mutex<Vec<String>>>,
    flush_delay: Option<Duration>,
    flush_hang: bool,
    shutdown_delay: Option<Duration>,
    shutdown_hang: bool,
    opt_out_hang: bool,
}

impl FakeTransport {
    fn sent(&self) -> Vec<AnalyticsMessage> {
        self.sent.lock().unwrap().clone()
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

fn park_forever() {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ignored = rx.recv_timeout(Duration::from_secs(30));
}

fn wait_blocking(duration: Duration) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ignored = rx.recv_timeout(duration);
}

impl ServiceTransport for FakeTransport {
    fn capture(&self, message: AnalyticsMessage) {
        self.sent.lock().unwrap().push(message);
    }

    fn revoke_queue(&self) {
        self.calls.lock().unwrap().push("revokeQueue".to_owned());
    }

    fn capture_opt_out(&self, message: AnalyticsMessage) {
        if self.opt_out_hang {
            park_forever();
            return;
        }
        self.sent.lock().unwrap().push(message);
        self.calls.lock().unwrap().push("captureOptOut".to_owned());
    }

    fn capture_now(&self, message: AnalyticsMessage) -> bool {
        self.sent.lock().unwrap().push(message);
        true
    }

    fn flush(&self) {
        self.calls.lock().unwrap().push("flush".to_owned());
        if self.flush_hang {
            park_forever();
        } else if let Some(delay) = self.flush_delay {
            wait_blocking(delay);
        }
    }

    fn shutdown(&self, _timeout: Duration) {
        self.calls.lock().unwrap().push("shutdown".to_owned());
        if self.shutdown_hang {
            park_forever();
        } else if let Some(delay) = self.shutdown_delay {
            wait_blocking(delay);
        }
    }

    fn discard(&self) {
        self.calls.lock().unwrap().push("discard".to_owned());
    }
}

struct Harness {
    _agent_tmp: Option<TempDir>,
    _app_tmp: TempDir,
    agent_dir: PathBuf,
    app_dir: PathBuf,
    context: ServerAnalyticsContext,
    crash_host: Arc<CrashHost>,
    rethrown: Arc<Mutex<Vec<ServerErrorValue>>>,
    transport: Arc<FakeTransport>,
    stderr_sink: Arc<CapturedStderr>,
    created: Arc<AtomicUsize>,
    allow_send: Arc<Mutex<Option<SendGate>>>,
}

#[derive(Default)]
struct HarnessOpts {
    state: Option<Value>,
    agent_dir: Option<PathBuf>,
    env: Vec<(&'static str, &'static str)>,
    is_tty: bool,
    transport: Option<Arc<FakeTransport>>,
    use_default_transport_factory: bool,
    create_transport: Option<ServerTransportFactory>,
    build_config: Option<AnalyticsBuildConfig<'static>>,
    poster: Option<Arc<dyn PostHogPoster>>,
    now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    random_uuid: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    crash_flush_cap_ms: Option<u64>,
}

impl Harness {
    fn new(opts: HarnessOpts) -> Self {
        let (agent_tmp, agent_dir) = match opts.agent_dir {
            Some(dir) => (None, dir),
            None => {
                let tmp = tempfile::tempdir().unwrap();
                let path = tmp.path().to_path_buf();
                (Some(tmp), path)
            }
        };
        if let Some(state) = &opts.state {
            std::fs::write(server_analytics_file(&agent_dir), aiden_json::to_string(state)).unwrap();
        }
        let app_tmp = tempfile::tempdir().unwrap();
        let app_dir = app_tmp.path().to_path_buf();
        std::fs::write(app_dir.join("package.json"), r#"{"version":"0.1.0"}"#).unwrap();

        let stderr_sink = CapturedStderr::new(opts.is_tty);
        let crash_host = Arc::new(CrashHost::new());
        let rethrown: Arc<Mutex<Vec<ServerErrorValue>>> = Arc::default();
        let transport = opts.transport.unwrap_or_default();
        let created = Arc::new(AtomicUsize::new(0));
        let allow_send: Arc<Mutex<Option<SendGate>>> = Arc::default();

        let create_transport = if opts.use_default_transport_factory {
            None
        } else if let Some(custom) = opts.create_transport {
            Some(custom)
        } else {
            let transport_clone = Arc::clone(&transport);
            let created_clone = Arc::clone(&created);
            let allow_slot = Arc::clone(&allow_send);
            Some(Arc::new(move |gate: Option<SendGate>| {
                created_clone.fetch_add(1, Ordering::SeqCst);
                *allow_slot.lock().unwrap() = gate;
                Ok(Arc::clone(&transport_clone) as Arc<dyn ServiceTransport>)
            }) as ServerTransportFactory)
        };

        let rethrow_sink = Arc::clone(&rethrown);
        let context = ServerAnalyticsContext {
            agent_dir: agent_dir.clone(),
            app_dir: app_dir.clone(),
            env: env_from(&opts.env),
            stderr: Arc::clone(&stderr_sink) as Arc<dyn ServerStderr>,
            build_config: opts.build_config,
            create_transport,
            poster: opts.poster,
            now: opts.now,
            random_uuid: opts.random_uuid.or_else(|| Some(Arc::new(|| NEW_ID.to_owned()))),
            crash_host: Some(Arc::clone(&crash_host)),
            crash_flush_cap_ms: opts.crash_flush_cap_ms,
            exit_flush_cap_ms: None,
            opt_out_cap_ms: None,
            rethrow: Some(Arc::new(move |err| {
                rethrow_sink.lock().unwrap().push(err);
            })),
        };

        Self {
            _agent_tmp: agent_tmp,
            _app_tmp: app_tmp,
            agent_dir,
            app_dir,
            context,
            crash_host,
            rethrown,
            transport,
            stderr_sink,
            created,
            allow_send,
        }
    }

    fn started(&self, launch: ServerLaunch) -> ServerAnalyticsRun {
        let run = start_server_analytics(launch, &self.context);
        run.ready();
        run
    }

    /// The run has its client: it flushes once as soon as it does.
    async fn up(&self) {
        until("the server's analytics start", || self.calls().iter().any(|call| call == "flush")).await;
    }

    async fn reported(&self, count: usize) {
        let reports = || self.sent().iter().filter(|m| m.event == "$exception").count();
        until("the error is reported", || reports() >= count).await;
        assert_eq!(reports(), count);
    }

    /// What a run sends for `error`. Each gets its own run, which sends the same error three times at most.
    async fn report_alone(&self, error: ServerErrorValue) -> AnalyticsMessage {
        let before = self.sent().iter().filter(|m| m.event == "$exception").count();
        let run = self.started(ServerLaunch::Foreground);
        report_server_rejection(error);
        self.reported(before + 1).await;
        run.finish().await;
        self.sent().into_iter().rfind(|m| m.event == "$exception").unwrap()
    }

    fn stderr(&self) -> String {
        self.stderr_sink.text()
    }

    fn created(&self) -> usize {
        self.created.load(Ordering::SeqCst)
    }

    fn sent(&self) -> Vec<AnalyticsMessage> {
        self.transport.sent()
    }

    fn calls(&self) -> Vec<String> {
        self.transport.calls()
    }

    fn check_allow_send(&self) -> bool {
        self.allow_send.lock().unwrap().as_ref().unwrap()()
    }
}

/// A real child OS process holding the `flock` on `aiden-analytics.json.lease.lock` until resumed or killed.
struct ConsentLockHolder {
    child: Child,
    resume_file: PathBuf,
}

impl ConsentLockHolder {
    async fn spawn(agent_dir: &Path) -> Self {
        let lock_path = consent_lock_file(agent_dir);
        let state_path = server_analytics_file(agent_dir);
        let entered = agent_dir.join("lock-entered");
        let resume_file = agent_dir.join("lock-resume");
        let script = r#"
import fcntl, json, os, sys, time
lock_path, state_path, install_id, entered, resume = sys.argv[1:6]
fd = os.open(lock_path, os.O_CREAT | os.O_RDWR, 0o600)
fcntl.flock(fd, fcntl.LOCK_EX)
with open(entered, "w") as f:
    f.write("")
while not os.path.exists(resume):
    time.sleep(0.01)
with open(state_path, "r") as f:
    state = json.load(f)
state["installId"] = install_id
tmp = state_path + ".tmp"
with open(tmp, "w") as f:
    json.dump(state, f)
os.replace(tmp, state_path)
fcntl.flock(fd, fcntl.LOCK_UN)
os.close(fd)
"#;
        let child = Command::new("python3")
            .arg("-c")
            .arg(script)
            .arg(&lock_path)
            .arg(&state_path)
            .arg(INSTALL_ID)
            .arg(&entered)
            .arg(&resume_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("python3 must spawn consent lock holder");
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + Duration::from_secs(10);
        while !entered.exists() {
            assert!(clock.monotonic() < deadline, "the holder took the lock");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Self { child, resume_file }
    }

    fn resume(&self) {
        std::fs::write(&self.resume_file, "").unwrap();
    }

    fn kill(&mut self) {
        let _ignored = self.child.kill();
    }

    fn wait(&mut self) {
        let _ignored = self.child.wait();
    }
}

impl Drop for ConsentLockHolder {
    fn drop(&mut self) {
        let _ignored = self.child.kill();
        let _ignored = self.child.wait();
    }
}

fn make_frame(app_dir: &Path, func: &str, rel: &str, line: u32, col: u32) -> String {
    format!("    at {func} ({}/{rel}:{line}:{col})", app_dir.display())
}

// ---------------------------------------------------------------------------
// 47 parity tests matching packages/cli/tests/analytics.test.mjs

/// ts: the first server on a terminal shows the notice once, records it and starts sending
#[tokio::test]
async fn the_first_server_on_a_terminal_shows_the_notice_once_records_it_and_starts_sending() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { is_tty: true, ..HarnessOpts::default() });
    h.started(ServerLaunch::Foreground).finish().await;
    assert_eq!(h.stderr(), SERVER_ANALYTICS_NOTICE);
    let notice = read_state(&h.agent_dir).get("noticeShownAt").and_then(Value::as_str).unwrap().to_owned();
    assert!(!notice.is_empty());
    assert_eq!(event_names(&h.sent()), vec!["server_started"]);

    let again =
        Harness::new(HarnessOpts { is_tty: true, agent_dir: Some(h.agent_dir.clone()), ..HarnessOpts::default() });
    again.started(ServerLaunch::Foreground).finish().await;
    assert_eq!(again.stderr(), "", "the notice is one-time");
    assert_eq!(event_names(&again.sent()), vec!["server_started"]);
}

/// ts: a server with no terminal that never showed the notice stays silent and records nothing
#[tokio::test]
async fn a_server_with_no_terminal_that_never_showed_the_notice_stays_silent_and_records_nothing() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { is_tty: false, ..HarnessOpts::default() });
    h.started(ServerLaunch::Service).finish().await;
    assert_eq!(h.stderr(), "");
    assert_eq!(h.created(), 0);
    assert!(!server_analytics_file(&h.agent_dir).exists());
}

/// ts: a server with no terminal sends once the notice was shown earlier
#[tokio::test]
async fn a_server_with_no_terminal_sends_once_the_notice_was_shown_earlier() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { is_tty: false, state: Some(allowed_state()), ..HarnessOpts::default() });
    h.started(ServerLaunch::Service).finish().await;
    assert_eq!(h.stderr(), "");
    let launches: Vec<&str> = h
        .sent()
        .iter()
        .filter_map(|m| m.properties.get("launch").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .into_iter()
        .map(|s| Box::leak(s.to_owned().into_boxed_str()) as &str)
        .collect();
    assert_eq!(launches, vec!["service"]);
}

/// ts: the notice from a service install or a --daemon terminal lets the detached server send
#[tokio::test]
async fn the_notice_from_a_service_install_or_a_daemon_terminal_lets_the_detached_server_send() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let install = Harness::new(HarnessOpts { is_tty: false, ..HarnessOpts::default() });
    show_server_notice(&install.context);
    assert_eq!(install.stderr(), SERVER_ANALYTICS_NOTICE);
    let service = Harness::new(HarnessOpts {
        is_tty: false,
        agent_dir: Some(install.agent_dir.clone()),
        ..HarnessOpts::default()
    });
    service.started(ServerLaunch::Service).finish().await;
    assert_eq!(event_names(&service.sent()), vec!["server_started"]);

    let terminal = Harness::new(HarnessOpts { is_tty: true, ..HarnessOpts::default() });
    show_server_notice_in_terminal(&terminal.context);
    assert_eq!(terminal.stderr(), SERVER_ANALYTICS_NOTICE);
    let log = Harness::new(HarnessOpts { is_tty: false, ..HarnessOpts::default() });
    show_server_notice_in_terminal(&log.context);
    assert_eq!(log.stderr(), "", "a log file is not a person");
    assert!(!server_analytics_file(&log.agent_dir).exists());
}

/// ts: a notice that cannot be recorded stays pending and the server still starts
#[tokio::test]
async fn a_notice_that_cannot_be_recorded_stays_pending_and_the_server_still_starts() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { is_tty: true, ..HarnessOpts::default() });
    std::fs::create_dir(server_analytics_file(&h.agent_dir)).unwrap();
    let run = h.started(ServerLaunch::Foreground);
    run.finish().await;
    assert_eq!(h.created(), 0);
}

/// ts: with CI set nothing is shown, recorded or sent, whatever the state
#[tokio::test]
async fn with_ci_set_nothing_is_shown_recorded_or_sent_whatever_the_state() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    for ci in ["true", "1", "false", ""] {
        let fresh = Harness::new(HarnessOpts { is_tty: true, env: vec![("CI", ci)], ..HarnessOpts::default() });
        fresh.started(ServerLaunch::Foreground).finish().await;
        show_server_notice(&fresh.context);
        assert_eq!(fresh.stderr(), "");
        assert!(!server_analytics_file(&fresh.agent_dir).exists());

        let shown =
            Harness::new(HarnessOpts { state: Some(allowed_state()), env: vec![("CI", ci)], ..HarnessOpts::default() });
        shown.started(ServerLaunch::Foreground).finish().await;
        assert_eq!(shown.created(), 0);
    }
}

/// ts: server_started carries only the launch and the shared fields
#[tokio::test]
async fn server_started_carries_only_the_launch_and_the_shared_fields() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    for launch in [ServerLaunch::Foreground, ServerLaunch::Daemon, ServerLaunch::Service] {
        let h = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
        h.started(launch).finish().await;
        let sent = h.sent();
        assert_eq!(sent.len(), 1);
        let msg = &sent[0];
        assert_eq!(msg.distinct_id, NEW_ID);
        assert_eq!(msg.properties.get("launch").and_then(Value::as_str), Some(launch.as_str()));
        assert_eq!(msg.properties.get("surface").and_then(Value::as_str), Some("server"));
        assert_eq!(msg.properties.get("app_version").and_then(Value::as_str), Some("0.1.0"));
        assert_eq!(msg.properties.get("$process_person_profile"), Some(&Value::Bool(false)));
        if cfg!(any(target_os = "macos", target_os = "linux")) {
            let os_major = msg.properties.get("os_major").and_then(Value::as_f64).unwrap_or(0.0);
            assert!((1.0..=999.0).contains(&os_major), "os_major should reflect OS release, got {os_major}");
        }
    }
}

/// ts: a server that fails before it is ready is not counted
#[tokio::test]
async fn a_server_that_fails_before_it_is_ready_is_not_counted() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    start_server_analytics(ServerLaunch::Foreground, &h.context).finish().await;
    assert!(h.sent().is_empty());
}

/// ts: how a server was started is read from its service manager
#[test]
fn how_a_server_was_started_is_read_from_its_service_manager() {
    assert!(runs_under_service_manager(&env_from(&[("XPC_SERVICE_NAME", LAUNCHD_LABEL)]), false));
    assert!(!runs_under_service_manager(&env_from(&[("XPC_SERVICE_NAME", "application.com.apple.Terminal.1")]), true));
    assert!(runs_under_service_manager(&env_from(&[("INVOCATION_ID", "a1b2")]), false));
    assert!(
        !runs_under_service_manager(&env_from(&[("INVOCATION_ID", "a1b2")]), true),
        "a terminal opened from a unit is a person"
    );
    assert!(!runs_under_service_manager(&env_from(&[]), false));
}

/// ts: the install ID is created on the first send, kept afterwards and stored in its own file
#[tokio::test]
async fn the_install_id_is_created_on_the_first_send_kept_afterwards_and_stored_in_its_own_file() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    h.started(ServerLaunch::Foreground).finish().await;
    assert_eq!(read_state(&h.agent_dir).get("installId").and_then(Value::as_str), Some(NEW_ID));

    let next = Harness::new(HarnessOpts {
        agent_dir: Some(h.agent_dir.clone()),
        random_uuid: Some(Arc::new(|| panic!("the existing ID must be kept"))),
        ..HarnessOpts::default()
    });
    next.started(ServerLaunch::Foreground).finish().await;
    assert_eq!(next.sent()[0].distinct_id, NEW_ID);
    assert!(!h.agent_dir.join("settings.json").exists(), "Pi's settings file is not touched");
}

/// ts: a damaged consent file counts as off, so it can never undo an opt-out
#[tokio::test]
async fn a_damaged_consent_file_counts_as_off_so_it_can_never_undo_an_opt_out() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    for damaged in [
        r#"{"enabled":false,"noticeSh"#,
        r#"{"enabled":"false","noticeShownAt":"2026-11-01T00:00:00.000Z"}"#,
        "null",
        "[]",
        "",
    ] {
        let h = Harness::new(HarnessOpts { is_tty: true, ..HarnessOpts::default() });
        std::fs::write(server_analytics_file(&h.agent_dir), damaged).unwrap();
        h.started(ServerLaunch::Foreground).finish().await;
        show_server_notice(&h.context);
        assert_eq!(h.stderr(), "", "{damaged}");
        assert_eq!(h.created(), 0, "{damaged}");
        assert_eq!(
            std::fs::read_to_string(server_analytics_file(&h.agent_dir)).unwrap(),
            damaged,
            "left for the person to see"
        );
        assert_eq!(
            telemetry_command(&h.agent_dir, &["status"], &h.context).await.unwrap().reason,
            Some(ServerBlockReason::Disabled)
        );
        let report = telemetry_command(&h.agent_dir, &["on"], &h.context).await.unwrap();
        assert!(report.sending, "telemetry on replaces it");
    }
}

/// ts: DO_NOT_TRACK=1 and AIDEN_ANALYTICS=0 turn everything off
#[tokio::test]
async fn do_not_track_1_and_aiden_analytics_0_turn_everything_off() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    for env in [vec![("DO_NOT_TRACK", "1")], vec![("AIDEN_ANALYTICS", "0")]] {
        let fresh = Harness::new(HarnessOpts { is_tty: true, env: env.clone(), ..HarnessOpts::default() });
        fresh.started(ServerLaunch::Foreground).finish().await;
        assert_eq!(fresh.stderr(), "");
        assert_eq!(fresh.created(), 0);

        let shown = Harness::new(HarnessOpts { state: Some(allowed_with_id()), env, ..HarnessOpts::default() });
        shown.started(ServerLaunch::Foreground).finish().await;
        assert_eq!(shown.created(), 0);
        assert_eq!(
            telemetry_command(&shown.agent_dir, &["status"], &shown.context).await.unwrap().reason,
            Some(ServerBlockReason::Environment)
        );
        telemetry_command(&shown.agent_dir, &["off"], &shown.context).await.unwrap();
        assert_eq!(shown.created(), 0, "turning it off under a kill switch sends nothing");
        assert_eq!(read_state(&shown.agent_dir).get("enabled"), Some(&Value::Bool(false)));
    }
}

/// ts: a build with no key never creates a transport and shows no notice
#[tokio::test]
async fn a_build_with_no_key_never_creates_a_transport_and_shows_no_notice() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts {
        use_default_transport_factory: true,
        build_config: Some(AnalyticsBuildConfig { project_key: None, channel: Channel::Dev }),
        is_tty: true,
        ..HarnessOpts::default()
    });
    h.started(ServerLaunch::Foreground).finish().await;
    show_server_notice(&h.context);
    assert_eq!(h.stderr(), "");
    assert_eq!(h.crash_host.listener_count(), 0);
    let status = telemetry_command(&h.agent_dir, &["status"], &h.context).await.unwrap();
    assert_eq!((status.sending, status.reason), (false, Some(ServerBlockReason::NoKey)));
}

/// ts: telemetry status names what is holding sending back
#[tokio::test]
async fn telemetry_status_names_what_is_holding_sending_back() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let report = |opts: HarnessOpts| async {
        let h = Harness::new(opts);
        telemetry_command(&h.agent_dir, &[], &h.context).await.unwrap()
    };
    let pending = report(HarnessOpts::default()).await;
    assert_eq!(
        (pending.enabled, pending.sending, pending.reason),
        (true, false, Some(ServerBlockReason::NoticePending))
    );
    assert_eq!(
        report(HarnessOpts { state: Some(allowed_state()), env: vec![("CI", "1")], ..HarnessOpts::default() })
            .await
            .reason,
        Some(ServerBlockReason::Ci)
    );
    assert_eq!(
        report(HarnessOpts { state: Some(json!({ "enabled": false })), ..HarnessOpts::default() }).await.reason,
        Some(ServerBlockReason::Disabled)
    );
    let sending = report(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() }).await;
    assert!(sending.sending);
    assert_eq!(sending.reason, None);
}

/// ts: telemetry off sends analytics_disabled once under the old ID and forgets it
#[tokio::test]
async fn telemetry_off_sends_analytics_disabled_once_under_the_old_id_and_forgets_it() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { state: Some(allowed_with_id()), ..HarnessOpts::default() });
    let report = telemetry_command(&h.agent_dir, &["off"], &h.context).await.unwrap();
    assert!(!report.enabled);
    assert_eq!(report.reason, Some(ServerBlockReason::Disabled));
    assert_eq!(event_names(&h.sent()), vec!["analytics_disabled"]);
    assert_eq!(h.sent()[0].distinct_id, INSTALL_ID);
    assert_eq!(h.sent()[0].properties.get("surface").and_then(Value::as_str), Some("server"));
    let calls = h.calls();
    assert!(calls.iter().any(|c| c == "captureOptOut") && calls.iter().any(|c| c == "discard"));
    let saved = read_state(&h.agent_dir);
    assert_eq!(saved.get("enabled"), Some(&Value::Bool(false)));
    assert!(saved.get("installId").is_none());
}

/// ts: telemetry off sends nothing when this install never sent anything
#[tokio::test]
async fn telemetry_off_sends_nothing_when_this_install_never_sent_anything() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    telemetry_command(&h.agent_dir, &["off"], &h.context).await.unwrap();
    assert_eq!(h.created(), 0);
    assert_eq!(read_state(&h.agent_dir).get("enabled"), Some(&Value::Bool(false)));
}

/// ts: telemetry off is saved and returns within its cap when the network hangs
#[tokio::test]
async fn telemetry_off_is_saved_and_returns_within_its_cap_when_the_network_hangs() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let hanging = Arc::new(FakeTransport { opt_out_hang: true, ..FakeTransport::default() });
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_with_id()),
        transport: Some(Arc::clone(&hanging)),
        ..HarnessOpts::default()
    });
    let clock = SystemClock::new();
    let began = clock.monotonic();
    telemetry_command(&h.agent_dir, &["off"], &h.context).await.unwrap();
    assert!(clock.monotonic() - began < Duration::from_secs(3));
    assert!(hanging.calls().iter().any(|c| c == "discard"));
    assert_eq!(read_state(&h.agent_dir).get("enabled"), Some(&Value::Bool(false)));
}

/// ts: telemetry on answers the notice and a later send uses a new install ID
#[tokio::test]
async fn telemetry_on_answers_the_notice_and_a_later_send_uses_a_new_install_id() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { state: Some(json!({ "enabled": false })), ..HarnessOpts::default() });
    let report = telemetry_command(&h.agent_dir, &["on"], &h.context).await.unwrap();
    assert_eq!((report.enabled, report.sending), (true, true));
    assert!(read_state(&h.agent_dir).get("noticeShownAt").is_some());
    h.started(ServerLaunch::Foreground).finish().await;
    assert_eq!(h.sent()[0].distinct_id, NEW_ID);
}

/// ts: telemetry rejects anything but status, on and off
#[tokio::test]
async fn telemetry_rejects_anything_but_status_on_and_off() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts::default());
    assert!(
        telemetry_command(&h.agent_dir, &["maybe"], &h.context).await.unwrap_err().contains("Usage: aiden telemetry")
    );
    assert!(
        telemetry_command(&h.agent_dir, &["on", "now"], &h.context)
            .await
            .unwrap_err()
            .contains("Usage: aiden telemetry")
    );
}

/// ts: turning it off from another process stops a running server at its next event or request
#[tokio::test]
async fn turning_it_off_from_another_process_stops_a_running_server_at_its_next_event_or_request() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let server = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    let run = server.started(ServerLaunch::Foreground);
    server.up().await;
    assert_eq!(event_names(&server.sent()), vec!["server_started"]);
    assert!(server.check_allow_send());

    // Another `aiden telemetry off`, with its own transport.
    let other = Harness::new(HarnessOpts { agent_dir: Some(server.agent_dir.clone()), ..HarnessOpts::default() });
    telemetry_command(&server.agent_dir, &["off"], &other.context).await.unwrap();

    assert!(!server.check_allow_send(), "the queued batch may no longer leave");
    assert!(server.calls().iter().any(|c| c == "revokeQueue"));
    let mut props = Object::new();
    props.insert("search_provider", "brave".into());
    report_analytics_event("web_search_used", Some(&props));
    assert_eq!(event_names(&server.sent()), vec!["server_started"]);

    // Turning it back on creates a new ID the old server does not own.
    telemetry_command(&server.agent_dir, &["on"], &other.context).await.unwrap();
    assert!(!server.check_allow_send());
    run.finish().await;
}

/// ts: an opt-out racing a server's first start stays off, and the server can't bring the old ID back
#[tokio::test]
async fn an_opt_out_racing_a_server_s_first_start_stays_off_and_the_server_can_t_bring_the_old_id_back() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let agent_tmp = tempfile::tempdir().unwrap();
    let agent_dir = agent_tmp.path().to_path_buf();
    std::fs::write(server_analytics_file(&agent_dir), aiden_json::to_string(&allowed_state())).unwrap();

    let opt_out_harness =
        Arc::new(Harness::new(HarnessOpts { agent_dir: Some(agent_dir.clone()), ..HarnessOpts::default() }));
    let opt_out_started = Arc::new(AtomicBool::new(false));
    let opt_out_handle: Arc<Mutex<Option<std::thread::JoinHandle<()>>>> = Arc::default();

    // Runs between the server's read of the file and its write while holding the consent lock.
    let random_uuid: Arc<dyn Fn() -> String + Send + Sync> = {
        let opt_out_harness = Arc::clone(&opt_out_harness);
        let opt_out_started = Arc::clone(&opt_out_started);
        let opt_out_handle = Arc::clone(&opt_out_handle);
        let agent_dir_for_race = agent_dir.clone();
        Arc::new(move || {
            let h2 = Arc::clone(&opt_out_harness);
            let started_flag = Arc::clone(&opt_out_started);
            let dir = agent_dir_for_race.clone();
            let handle = std::thread::spawn(move || {
                started_flag.store(true, Ordering::SeqCst);
                let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
                rt.block_on(async {
                    telemetry_command(&dir, &["off"], &h2.context).await.unwrap();
                });
            });
            *opt_out_handle.lock().unwrap() = Some(handle);
            let clock = SystemClock::new();
            let deadline = clock.monotonic() + Duration::from_secs(5);
            while !opt_out_started.load(Ordering::SeqCst) && clock.monotonic() < deadline {
                wait_blocking(Duration::from_millis(5));
            }
            // Wait 100ms while holding the lock: without the lock, opt-out would finish here and
            // our write would undo it.
            wait_blocking(Duration::from_millis(100));
            NEW_ID.to_owned()
        })
    };

    let h = Harness::new(HarnessOpts {
        agent_dir: Some(agent_dir.clone()),
        random_uuid: Some(random_uuid),
        ..HarnessOpts::default()
    });
    let run = h.started(ServerLaunch::Foreground);
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + Duration::from_secs(5);
    while opt_out_handle.lock().unwrap().is_none() && clock.monotonic() < deadline {
        settle().await;
    }
    let handle = opt_out_handle.lock().unwrap().take().expect("the server wrote an install ID");
    tokio::task::spawn_blocking(move || handle.join().unwrap()).await.unwrap();

    let saved = read_state(&agent_dir);
    assert_eq!(saved.get("enabled"), Some(&Value::Bool(false)));
    assert!(saved.get("installId").is_none());
    let opt_out_sent = opt_out_harness.sent();
    assert_eq!(opt_out_sent.len(), 1);
    assert_eq!(opt_out_sent[0].distinct_id, NEW_ID, "the last event carries the ID the server had just saved");
    run.finish().await;
    assert!(!h.check_allow_send());
}

/// ts: an opt-out can't take the lock from a paused process, so its late write can't undo the opt-out
#[tokio::test]
async fn an_opt_out_can_t_take_the_lock_from_a_paused_process_so_its_late_write_can_t_undo_the_opt_out() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    let mut holder = ConsentLockHolder::spawn(&h.agent_dir).await;

    let err = telemetry_command(&h.agent_dir, &["off"], &h.context).await.unwrap_err();
    assert!(err.contains("Another Aiden process"), "got: {err}");
    assert_eq!(
        read_state(&h.agent_dir).get("enabled"),
        Some(&Value::Bool(true)),
        "a failed opt-out says so instead of claiming success"
    );

    holder.resume();
    holder.wait();
    assert_eq!(read_state(&h.agent_dir).get("installId").and_then(Value::as_str), Some(INSTALL_ID));

    telemetry_command(&h.agent_dir, &["off"], &h.context).await.unwrap();
    let saved = read_state(&h.agent_dir);
    assert_eq!(saved.get("enabled"), Some(&Value::Bool(false)));
    assert!(saved.get("installId").is_none());
}

/// ts: a process that died holding the consent lock can't stop the switch
#[tokio::test]
async fn a_process_that_died_holding_the_consent_lock_can_t_stop_the_switch() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    let mut holder = ConsentLockHolder::spawn(&h.agent_dir).await;
    holder.kill();
    holder.wait();

    telemetry_command(&h.agent_dir, &["off"], &h.context).await.unwrap();
    let saved = read_state(&h.agent_dir);
    assert_eq!(saved.get("enabled"), Some(&Value::Bool(false)));
    assert!(saved.get("installId").is_none());
}

/// ts: events shared services report reach the server's client, before and after it is ready
#[tokio::test]
async fn events_shared_services_report_reach_the_server_s_client_before_and_after_it_is_ready() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    let run = start_server_analytics(ServerLaunch::Foreground, &h.context);
    let mut web_props = Object::new();
    web_props.insert("search_provider", "brave".into());
    report_analytics_event("web_search_used", Some(&web_props));
    h.up().await;
    let mut conn_props = Object::new();
    conn_props.insert("preset_id", "github".into());
    conn_props.insert("transport", "http".into());
    conn_props.insert("url", "https://private.example".into());
    report_analytics_event("connector_added", Some(&conn_props));

    let sent = h.sent();
    assert_eq!(event_names(&sent), vec!["web_search_used", "connector_added"]);
    assert_eq!(sent[0].properties.get("surface").and_then(Value::as_str), Some("server"));
    let serialized: String = sent.iter().map(|m| aiden_json::to_string(&Value::Object(m.properties.clone()))).collect();
    assert!(!serialized.contains("private.example"));

    run.finish().await;
    report_analytics_event("web_search_used", Some(&web_props));
    assert_eq!(h.sent().len(), 2, "a finished run reports nothing");
}

/// ts: nothing is registered for shared events when the server may not send
#[tokio::test]
async fn nothing_is_registered_for_shared_events_when_the_server_may_not_send() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts::default());
    h.started(ServerLaunch::Foreground).finish().await;
    let mut props = Object::new();
    props.insert("search_provider", "brave".into());
    report_analytics_event("web_search_used", Some(&props));
    assert!(h.sent().is_empty());
}

/// ts: starting never waits on the transport, and a hung client cannot hold a server's stop
#[tokio::test]
async fn starting_never_waits_on_the_transport_and_a_hung_client_cannot_hold_a_server_s_stop() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        create_transport: Some(Arc::new(|_| {
            park_forever();
            Err("hung".to_owned())
        })),
        ..HarnessOpts::default()
    });
    let clock = SystemClock::new();
    let began = clock.monotonic();
    let run = h.started(ServerLaunch::Foreground);
    assert!(clock.monotonic() - began < Duration::from_millis(100), "starting returns at once");
    let stopping = clock.monotonic();
    run.finish().await;
    let took = clock.monotonic() - stopping;
    assert!(
        took >= Duration::from_millis(SERVE_EXIT_FLUSH_CAP_MS - 20)
            && took < Duration::from_millis(SERVE_EXIT_FLUSH_CAP_MS + 500),
        "took {took:?}"
    );
}

/// ts: a shutdown flush that hangs is capped
#[tokio::test]
async fn a_shutdown_flush_that_hangs_is_capped() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let hanging = Arc::new(FakeTransport { shutdown_hang: true, ..FakeTransport::default() });
    let h =
        Harness::new(HarnessOpts { state: Some(allowed_state()), transport: Some(hanging), ..HarnessOpts::default() });
    let clock = SystemClock::new();
    let began = clock.monotonic();
    h.started(ServerLaunch::Foreground).finish().await;
    assert!(clock.monotonic() - began < Duration::from_millis(SERVE_EXIT_FLUSH_CAP_MS + 500));
}

/// ts: a failing client leaves the server and the crash path as they were
#[tokio::test]
async fn a_failing_client_leaves_the_server_and_the_crash_path_as_they_were() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        create_transport: Some(Arc::new(|_| Err("no client".to_owned()))),
        ..HarnessOpts::default()
    });
    let run = h.started(ServerLaunch::Foreground);
    until("the crash path is as it was, without waiting for the server to stop", || h.crash_host.listener_count() == 0)
        .await;
    run.finish().await;
}

/// ts: an uncaught exception is sanitized, flushed with a cap, then rethrown
#[tokio::test]
async fn an_uncaught_exception_is_sanitized_flushed_with_a_cap_then_rethrown() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let hanging = Arc::new(FakeTransport { flush_hang: true, ..FakeTransport::default() });
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        transport: Some(hanging),
        crash_flush_cap_ms: Some(500),
        ..HarnessOpts::default()
    });
    let _run = h.started(ServerLaunch::Foreground);
    h.up().await;

    let failure = ServerErrorValue::with_stack(
        "Error",
        "failed for jane@example.com in /Users/jane/secret/project.ts with sk-abcdefghijklmnopqrstuvwxyz012345",
        &make_frame(&h.app_dir, "runServer", "chunks/server.js", 10, 5),
    );
    h.crash_host.emit(failure.clone(), "uncaughtException");
    // A second failure during the wait does not start a second report.
    h.crash_host.emit(
        ServerErrorValue::with_stack(
            "Error",
            "second",
            &make_frame(&h.app_dir, "runServer", "chunks/server.js", 11, 5),
        ),
        "uncaughtException",
    );
    h.reported(1).await;
    assert!(h.rethrown.lock().unwrap().is_empty(), "the report still has time");
    until("the crash ends the process", || !h.rethrown.lock().unwrap().is_empty()).await;
    assert_eq!(*h.rethrown.lock().unwrap(), vec![failure], "the original error ends the process");
    assert_eq!(h.crash_host.listener_count(), 0, "the rethrow reaches default handling");

    let sent = h.sent();
    let exceptions: Vec<&AnalyticsMessage> = sent.iter().filter(|m| m.event == "$exception").collect();
    assert_eq!(exceptions.len(), 1);
    let report = exceptions[0];
    assert_eq!(report.properties.get("source").and_then(Value::as_str), Some("server"));
    assert_eq!(report.properties.get("level").and_then(Value::as_str), Some("fatal"));
    assert_eq!(report.properties.get("process_type").and_then(Value::as_str), Some("server"));
    assert_eq!(report.properties.get("origin").and_then(Value::as_str), Some("uncaught_exception"));
    let json = aiden_json::to_string(&Value::Object(report.properties.clone()));
    assert!(!json.contains("jane") && !json.contains("sk-abc") && !json.contains("/Users"));
}

fn outgoing_exception_values(msg: &AnalyticsMessage) -> Vec<String> {
    let checked = validate_outgoing_event(&msg.event, Some(&msg.properties)).expect("outgoing guard must accept");
    checked
        .get("$exception_list")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|entry| entry.get("value").and_then(Value::as_str).unwrap().to_owned())
        .collect()
}

/// ts: a crash report keeps the error's type, frames and code, and never its message
#[tokio::test]
async fn a_crash_report_keeps_the_error_s_type_frames_and_code_and_never_its_message() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        crash_flush_cap_ms: Some(20),
        ..HarnessOpts::default()
    });
    let _run = h.started(ServerLaunch::Foreground);
    h.up().await;

    let cause = ServerErrorValue::with_stack(
        "Error",
        r#"Your prompt "fire Bob next Tuesday" was flagged by db.internal.acme.com"#,
        &make_frame(&h.app_dir, "inner", "chunks/server.js", 4, 2),
    );
    let unreadable = ServerErrorValue::with_stack(
        "TypeError",
        "EACCES: permission denied, open 'acme-merger-q3.md'",
        &make_frame(&h.app_dir, "outer", "chunks/server.js", 8, 3),
    )
    .with_code("EACCES")
    .with_cause(cause);

    h.crash_host.emit(unreadable, "uncaughtException");
    h.reported(1).await;
    let sent = h.sent();
    let crash = sent.last().unwrap();
    let list = crash.properties.get("$exception_list").and_then(Value::as_array).unwrap();
    let types: Vec<&str> = list.iter().map(|e| e.get("type").and_then(Value::as_str).unwrap()).collect();
    assert_eq!(types, vec!["TypeError", "Error"]);
    assert_eq!(outgoing_exception_values(crash), vec!["EACCES", ""]);
    assert!(
        !list[0].get("stacktrace").unwrap().get("frames").and_then(Value::as_array).unwrap().is_empty(),
        "frames still say where it failed"
    );
    let serialized = aiden_json::to_string(&Value::Object(crash.properties.clone()));
    assert!(!serialized.contains("acme") && !serialized.contains("Bob") && !serialized.contains("prompt"));

    let nested = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    let nested_run = nested.started(ServerLaunch::Foreground);
    nested.up().await;
    let outer = ServerErrorValue::with_stack(
        "Error",
        "could not save acme-merger-q3.md",
        &make_frame(&nested.app_dir, "save", "chunks/server.js", 12, 1),
    )
    .with_cause(
        ServerErrorValue::with_stack(
            "Error",
            "no room for acme-merger-q3.md",
            &make_frame(&nested.app_dir, "write", "chunks/server.js", 20, 1),
        )
        .with_code("ENOSPC"),
    );
    report_server_rejection(outer);
    nested.reported(1).await;
    assert_eq!(outgoing_exception_values(nested.sent().last().unwrap()), vec!["", "ENOSPC"]);
    nested_run.finish().await;

    let logged = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    let logged_run = logged.started(ServerLaunch::Foreground);
    logged.up().await;
    let reasons = [
        ServerErrorValue::NonError,
        ServerErrorValue::with_stack(
            "Error",
            "~/work/acme/plan.md failed",
            &make_frame(&logged.app_dir, "load", "chunks/server.js", 3, 1),
        ),
        ServerErrorValue::with_stack(
            "Error",
            "hello my ssn",
            &make_frame(&logged.app_dir, "check", "chunks/server.js", 4, 1),
        )
        .with_code("not a code"),
        ServerErrorValue::with_stack(
            "Error",
            "hello my ssn",
            &make_frame(&logged.app_dir, "check", "chunks/server.js", 5, 1),
        )
        .with_code("ACME_MERGER_Q3"),
    ];
    for reason in reasons {
        report_server_rejection(reason);
    }
    logged.reported(4).await;
    let logged_sent = logged.sent();
    let reports: Vec<&AnalyticsMessage> = logged_sent.iter().filter(|m| m.event == "$exception").collect();
    assert_eq!(reports.len(), 4);
    for report in reports {
        assert_eq!(outgoing_exception_values(report), vec![""]);
    }
    logged_run.finish().await;
}

/// ts: the lines of a crash's message can't pose as frames, on an error or its cause
#[tokio::test]
async fn the_lines_of_a_crash_s_message_can_t_pose_as_frames_on_an_error_or_its_cause() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    let run = h.started(ServerLaunch::Foreground);
    h.up().await;

    let real_frames = make_frame(&h.app_dir, "realFn", "chunks/real.js", 22, 4);
    let posing = |name: &str| {
        format!(
            "save failed\n    at {name} ({}/chunks/server.js:7:9)\n    at /home/jane/notes.js:1:1",
            h.app_dir.display()
        )
    };
    let failure = ServerErrorValue::with_stack("Error", &posing("acme_merger_q3"), &real_frames)
        .with_cause(ServerErrorValue::with_stack("Error", &posing("fire_bob_tuesday"), &real_frames));
    let plain = ServerErrorValue::with_stack("Error", "save failed", &real_frames)
        .with_cause(ServerErrorValue::with_stack("Error", "save failed", &real_frames));

    let frames_of = |msg: &AnalyticsMessage| -> Vec<usize> {
        msg.properties
            .get("$exception_list")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .map(|entry| entry.get("stacktrace").unwrap().get("frames").and_then(Value::as_array).unwrap().len())
            .collect()
    };

    report_server_rejection(failure);
    h.reported(1).await;
    let posed = h.sent().last().unwrap().clone();
    let posed_json = aiden_json::to_string(&Value::Object(posed.properties.clone()));
    assert!(!posed_json.contains("acme_merger_q3"));
    assert!(!posed_json.contains("fire_bob_tuesday"));
    assert!(!posed_json.contains("server.js"));

    report_server_rejection(plain);
    h.reported(2).await;
    let plain_report = h.sent().last().unwrap().clone();
    assert_eq!(frames_of(&posed), frames_of(&plain_report), "only the error's real frames remain");
    run.finish().await;
}

/// ts: a stack written before its error's message changed sends no frames
#[tokio::test]
async fn a_stack_written_before_its_error_s_message_changed_sends_no_frames() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    let real_frames = make_frame(&h.app_dir, "realFn", "chunks/real.js", 12, 3);
    let posing = |name: &str| {
        format!(
            "save failed\n    at {name} ({}/chunks/server.js:7:9)\n    at /home/jane/notes.js:1:1",
            h.app_dir.display()
        )
    };
    let changed = |name: &str, new_message: &str| {
        let orig = posing(name);
        ServerErrorValue::Error {
            name: Some("Error".to_owned()),
            message: Some(new_message.to_owned()),
            stack: Some(format!("Error: {orig}\n{real_frames}")),
            code: None,
            cause: None,
        }
    };
    let frames_of = |msg: &AnalyticsMessage| -> Vec<usize> {
        msg.properties
            .get("$exception_list")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .map(|entry| entry.get("stacktrace").unwrap().get("frames").and_then(Value::as_array).unwrap().len())
            .collect()
    };

    let cases =
        [("replaced_q3", "could not save"), ("emptied_q3", ""), ("shortened_q3", "save"), ("tail_q3", "failed")];
    for (name, message) in cases {
        let last = h.report_alone(changed(name, message)).await;
        assert_eq!(frames_of(&last), vec![0], "message now {message:?}");
        let json = aiden_json::to_string(&Value::Object(last.properties));
        assert!(!json.contains(name) && !json.contains("server.js"));
    }

    let cleared = ServerErrorValue::Error {
        name: Some("Error".to_owned()),
        message: Some(String::new()),
        stack: Some(format!(
            "Error: \n    at private_customer_name ({}/chunks/server.js:7:9)\n{real_frames}",
            h.app_dir.display()
        )),
        code: None,
        cause: None,
    };
    let last = h.report_alone(cleared).await;
    assert_eq!(frames_of(&last), vec![0], "a message that opened on a new line leaves a header with a colon");
    let json = aiden_json::to_string(&Value::Object(last.properties));
    assert!(!json.contains("private_customer_name") && !json.contains("server.js"));

    let wrapper = ServerErrorValue::with_stack("Error", "save failed", &real_frames)
        .with_cause(changed("cause_q3", "could not save"));
    let last = h.report_alone(wrapper).await;
    assert_eq!(frames_of(&last)[1], 0, "a cause is held to the same rule");
    let json = aiden_json::to_string(&Value::Object(last.properties));
    assert!(!json.contains("cause_q3") && !json.contains("server.js"));

    let coded = ServerErrorValue::Error {
        name: Some("RangeError".to_owned()),
        message: Some("The value of \"size\" is out of range.".to_owned()),
        stack: Some(format!("RangeError [ERR_OUT_OF_RANGE]: The value of \"size\" is out of range.\n{real_frames}")),
        code: Some("ERR_OUT_OF_RANGE".to_owned()),
        cause: None,
    };
    let intact_cases = [
        ServerErrorValue::with_stack("Error", "save failed", &real_frames),
        coded,
        ServerErrorValue::with_stack("Error", "", &real_frames),
    ];
    for intact in intact_cases {
        let last = h.report_alone(intact).await;
        assert!(frames_of(&last)[0] > 0, "intact error keeps its frames");
    }
}

/// ts: a crash during the stop still ends the process with the crash, not a clean exit
#[tokio::test]
async fn a_crash_during_the_stop_still_ends_the_process_with_the_crash_not_a_clean_exit() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let slow_stop = Arc::new(FakeTransport {
        shutdown_delay: Some(Duration::from_millis(40)),
        flush_delay: Some(Duration::from_millis(80)),
        ..FakeTransport::default()
    });
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        transport: Some(slow_stop),
        crash_flush_cap_ms: Some(500),
        ..HarnessOpts::default()
    });
    let run = h.started(ServerLaunch::Foreground);
    h.up().await;

    let finished = Arc::new(AtomicBool::new(false));
    let finish_task = {
        let run = run.clone();
        let finished = Arc::clone(&finished);
        tokio::spawn(async move {
            run.finish().await;
            finished.store(true, Ordering::SeqCst);
        })
    };
    // finish() is in its shutdown before the crash.
    until("the stop begins", || h.calls().iter().any(|call| call == "shutdown")).await;
    let failure = ServerErrorValue::with_stack(
        "Error",
        "failed while stopping",
        &make_frame(&h.app_dir, "stop", "chunks/server.js", 9, 1),
    );
    h.crash_host.emit(failure.clone(), "uncaughtException");
    until("the crash ends the process", || !h.rethrown.lock().unwrap().is_empty()).await;
    settle().await;
    assert_eq!(*h.rethrown.lock().unwrap(), vec![failure]);
    assert!(!finished.load(Ordering::SeqCst), "a normal exit must not overtake the crash's exit code");
    finish_task.abort();
}

/// ts: a fatal rejection is reported as one, and a stop in progress waits for the crash path
#[tokio::test]
async fn a_fatal_rejection_is_reported_as_one_and_a_stop_in_progress_waits_for_the_crash_path() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        crash_flush_cap_ms: Some(20),
        ..HarnessOpts::default()
    });
    let run = h.started(ServerLaunch::Foreground);
    h.up().await;

    h.crash_host.emit(
        ServerErrorValue::with_stack("Error", "rejected", &make_frame(&h.app_dir, "rej", "chunks/server.js", 5, 1)),
        "unhandledRejection",
    );
    let finished = Arc::new(AtomicBool::new(false));
    let finish_task = {
        let run = run.clone();
        let finished = Arc::clone(&finished);
        tokio::spawn(async move {
            run.finish().await;
            finished.store(true, Ordering::SeqCst);
        })
    };
    until("the rejection ends the process", || !h.rethrown.lock().unwrap().is_empty()).await;
    settle().await;
    assert_eq!(h.sent().last().unwrap().properties.get("origin").and_then(Value::as_str), Some("unhandled_rejection"));
    assert_eq!(h.rethrown.lock().unwrap().len(), 1);
    assert!(!finished.load(Ordering::SeqCst), "a normal exit must not overtake the crash's exit code");
    finish_task.abort();
}

/// ts: when another listener owns uncaught exceptions the process keeps running
#[tokio::test]
async fn when_another_listener_owns_uncaught_exceptions_the_process_keeps_running() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        crash_flush_cap_ms: Some(20),
        ..HarnessOpts::default()
    });
    let run = h.started(ServerLaunch::Foreground);
    h.up().await;
    h.crash_host.on(Arc::new(|_, _| {}));
    h.crash_host.emit(
        ServerErrorValue::with_stack("Error", "survived", &make_frame(&h.app_dir, "ok", "chunks/server.js", 3, 1)),
        "uncaughtException",
    );
    // Stopping during the report still completes: this crash ends nothing.
    run.finish().await;
    assert!(h.rethrown.lock().unwrap().is_empty());
    assert_eq!(h.sent().last().unwrap().properties.get("level").and_then(Value::as_str), Some("error"));
    assert!(
        !h.agent_dir.join(SERVER_CRASH_COUNT_FILE).exists(),
        "only a crash that ends the process counts towards the budget"
    );
}

/// ts: a crash loop stops reporting for the day instead of flooding the project
#[tokio::test]
async fn a_crash_loop_stops_reporting_for_the_day_instead_of_flooding_the_project() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let base_now = SystemClock::new().now_ms();
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        crash_flush_cap_ms: Some(10),
        now: Some(Arc::new(move || base_now)),
        ..HarnessOpts::default()
    });
    let _run = h.started(ServerLaunch::Foreground);
    h.up().await;
    h.crash_host.emit(
        ServerErrorValue::with_stack("Error", "loop", &make_frame(&h.app_dir, "boom", "chunks/server.js", 2, 1)),
        "uncaughtException",
    );
    until("the crash ends the process", || !h.rethrown.lock().unwrap().is_empty()).await;
    let saved_text = std::fs::read_to_string(h.agent_dir.join(SERVER_CRASH_COUNT_FILE)).unwrap();
    let saved = aiden_json::parse(&saved_text).unwrap();
    assert_eq!(saved.get("count").and_then(Value::as_f64), Some(1.0));

    let day = saved.get("day").and_then(Value::as_str).unwrap().to_owned();
    let capped = json!({ "day": day, "count": MAX_CRASH_REPORTS_PER_DAY as f64 });
    std::fs::write(h.agent_dir.join(SERVER_CRASH_COUNT_FILE), aiden_json::to_string(&capped)).unwrap();

    let restarted = Harness::new(HarnessOpts {
        agent_dir: Some(h.agent_dir.clone()),
        now: Some(Arc::new(move || base_now)),
        ..HarnessOpts::default()
    });
    restarted.started(ServerLaunch::Foreground).finish().await;
    assert_eq!(restarted.created(), 0);
    assert_eq!(restarted.crash_host.listener_count(), 0, "the crash path stays default");

    let tomorrow = Harness::new(HarnessOpts {
        agent_dir: Some(h.agent_dir.clone()),
        now: Some(Arc::new(move || base_now + 86_400_000)),
        ..HarnessOpts::default()
    });
    tomorrow.started(ServerLaunch::Foreground).finish().await;
    assert_eq!(event_names(&tomorrow.sent()), vec!["server_started"]);
}

/// ts: a rejection the server logged and survived is reported as an error, not a crash
#[tokio::test]
async fn a_rejection_the_server_logged_and_survived_is_reported_as_an_error_not_a_crash() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    let run = h.started(ServerLaunch::Foreground);
    h.up().await;

    report_server_rejection(ServerErrorValue::with_stack(
        "Error",
        "turn failed in /Users/jane/project",
        &make_frame(&h.app_dir, "turn", "chunks/server.js", 7, 2),
    ));
    h.reported(1).await;
    let report = h.sent().last().unwrap().clone();
    assert_eq!(report.event, "$exception");
    assert_eq!(report.properties.get("level").and_then(Value::as_str), Some("error"));
    assert_eq!(report.properties.get("origin").and_then(Value::as_str), Some("unhandled_rejection"));
    assert!(h.rethrown.lock().unwrap().is_empty());

    run.finish().await;
    report_server_rejection(ServerErrorValue::with_stack(
        "Error",
        "after the run",
        &make_frame(&h.app_dir, "turn", "chunks/server.js", 8, 2),
    ));
    settle().await;
    assert_eq!(h.sent().last().unwrap(), &report);
}

type OnPostHook = Arc<dyn Fn(&str, &str) + Send + Sync>;

struct RecordingPoster {
    requests: Arc<Mutex<Vec<(String, String)>>>,
    on_post: Option<OnPostHook>,
}

impl PostHogPoster for RecordingPoster {
    fn post(&self, url: &str, body: &str, _signal: &PostSignal) -> Result<(), PostError> {
        if let Some(hook) = &self.on_post {
            hook(url, body);
        }
        self.requests.lock().unwrap().push((url.to_owned(), body.to_owned()));
        Ok(())
    }
}

/// ts: a keyed client reaches only PostHog, and stops the moment the switch is off
#[tokio::test]
async fn a_keyed_client_reaches_only_posthog_and_stops_the_moment_the_switch_is_off() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let requests: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let poster = Arc::new(RecordingPoster { requests: Arc::clone(&requests), on_post: None });
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        use_default_transport_factory: true,
        build_config: Some(AnalyticsBuildConfig { project_key: Some(KEY), channel: Channel::Release }),
        poster: Some(poster),
        ..HarnessOpts::default()
    });
    let run = h.started(ServerLaunch::Foreground);
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + Duration::from_secs(3);
    while requests.lock().unwrap().is_empty() && clock.monotonic() < deadline {
        settle().await;
    }
    assert_eq!(requests.lock().unwrap().len(), 1);
    let url = requests.lock().unwrap()[0].0.clone();
    assert!(url.starts_with("https://us.i.posthog.com/"), "unexpected url: {url}");

    // Queued before the switch, so stopping must take it back out of the queue.
    let mut props = Object::new();
    props.insert("search_provider", "brave".into());
    report_analytics_event("web_search_used", Some(&props));
    std::fs::write(
        server_analytics_file(&h.agent_dir),
        aiden_json::to_string(&json!({ "enabled": false, "noticeShownAt": SHOWN })),
    )
    .unwrap();
    run.finish().await;
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert_eq!(h.stderr(), "", "turning it off leaves no stack trace in the server's log");
}

/// ts: a keyed client starts a request only while it holds the consent lock, and sends nothing without it
///
/// Rust's `PostHogPoster::post` is synchronous blocking I/O, so `GatedPoster` checks consent under
/// the OS lock, releases the lock before blocking on the network (verified by
/// `telemetry_off_succeeds_during_a_stalled_keyed_post`), and re-verifies cancellation and consent
/// generation immediately before sending.
#[tokio::test]
async fn a_keyed_client_verifies_consent_under_the_consent_lock_and_sends_nothing_without_it() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let agent_tmp = tempfile::tempdir().unwrap();
    let agent_dir = agent_tmp.path().to_path_buf();
    let requests: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let lock_free_during_post: Arc<Mutex<Vec<bool>>> = Arc::default();

    let agent_dir_for_hook = agent_dir.clone();
    let lock_free_for_hook = Arc::clone(&lock_free_during_post);
    let poster = Arc::new(RecordingPoster {
        requests: Arc::clone(&requests),
        on_post: Some(Arc::new(move |_url, _body| {
            // The OS consent lock must already be released before blocking HTTP I/O runs so a
            // stalled send cannot block `aiden telemetry off`.
            let free = with_consent_lock(&agent_dir_for_hook, 0, || true).unwrap_or(false);
            lock_free_for_hook.lock().unwrap().push(free);
        })),
    });

    let h = Harness::new(HarnessOpts {
        agent_dir: Some(agent_dir.clone()),
        state: Some(allowed_state()),
        use_default_transport_factory: true,
        build_config: Some(AnalyticsBuildConfig { project_key: Some(KEY), channel: Channel::Release }),
        poster: Some(poster),
        ..HarnessOpts::default()
    });
    let run = h.started(ServerLaunch::Foreground);
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + Duration::from_secs(3);
    while requests.lock().unwrap().is_empty() && clock.monotonic() < deadline {
        settle().await;
    }
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert_eq!(*lock_free_during_post.lock().unwrap(), vec![true]);

    // Another process is changing the switch, so consent admission cannot acquire the lock and this
    // batch must not leave.
    let mut holder = ConsentLockHolder::spawn(&agent_dir).await;
    let mut props = Object::new();
    props.insert("search_provider", "brave".into());
    report_analytics_event("web_search_used", Some(&props));
    run.finish().await;
    holder.kill();
    holder.wait();
    assert_eq!(requests.lock().unwrap().len(), 1);
}

#[test]
fn keyed_client_refuses_send_when_consent_flips_after_admission() {
    let requests: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let poster = Arc::new(RecordingPoster { requests: Arc::clone(&requests), on_post: None });
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_with_id()),
        use_default_transport_factory: true,
        build_config: Some(AnalyticsBuildConfig { project_key: Some(KEY), channel: Channel::Release }),
        poster: Some(poster),
        ..HarnessOpts::default()
    });
    let factory = server_transport_factory(&h.context).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_gate = Arc::clone(&calls);
    let agent_dir_for_gate = h.agent_dir.clone();
    // First call (under consent lock) admits; immediately after releasing the lock, simulate an
    // opt-out arriving before the HTTP request starts so the second check sees consent revoked.
    let allow_send: SendGate = Arc::new(move || {
        let n = calls_for_gate.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            true
        } else {
            let _ignored = update_server_analytics_state(
                &agent_dir_for_gate,
                |mut state| {
                    state.enabled = false;
                    state.install_id = None;
                    Ok(state)
                },
                500,
            );
            false
        }
    });
    let transport = factory(Some(allow_send)).unwrap();
    let mut props = Object::new();
    props.insert("launch", "foreground".into());
    props.insert("surface", "server".into());
    props.insert("app_version", "0.1.0".into());
    props.insert("platform", "darwin".into());
    props.insert("arch", "arm64".into());
    props.insert("os_major", Value::Number(15.0));
    props.insert("channel", "release".into());
    props.insert("$process_person_profile", Value::Bool(false));
    transport.capture(AnalyticsMessage {
        event: "server_started".to_owned(),
        distinct_id: INSTALL_ID.to_owned(),
        properties: props,
        uuid: None,
        timestamp: None,
    });
    transport.flush();
    assert!(requests.lock().unwrap().is_empty(), "revoked consent before dispatch must prevent starting HTTP POST");
    assert!(calls.load(Ordering::SeqCst) >= 2, "consent must be re-checked after releasing the OS lock");
}

/// ts: a keyed client delivers what is queued at exit while the switch stays on
#[tokio::test]
async fn a_keyed_client_delivers_what_is_queued_at_exit_while_the_switch_stays_on() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let requests: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let poster = Arc::new(RecordingPoster { requests: Arc::clone(&requests), on_post: None });
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        use_default_transport_factory: true,
        build_config: Some(AnalyticsBuildConfig { project_key: Some(KEY), channel: Channel::Release }),
        poster: Some(poster),
        ..HarnessOpts::default()
    });
    let run = h.started(ServerLaunch::Foreground);
    let mut props = Object::new();
    props.insert("search_provider", "brave".into());
    report_analytics_event("web_search_used", Some(&props));
    run.finish().await;
    assert!(!requests.lock().unwrap().is_empty());
}

/// Subprocess entrypoint invoked by [`a_real_crash_keeps_its_exit_code_and_message_and_waits_at_most_the_flush_cap`].
/// Does nothing when run directly by `cargo test` unless `AIDEN_TEST_CRASH_CHILD` is set.
#[test]
fn crash_subprocess_entry() {
    let env = EnvSnapshot::capture_all();
    let Some(kind) = env.get("AIDEN_TEST_CRASH_CHILD") else { return };
    let mode = env.get("AIDEN_TEST_CRASH_MODE").unwrap_or("");
    let agent_dir = PathBuf::from(env.get("AIDEN_TEST_CRASH_AGENT_DIR").unwrap());
    let app_dir = PathBuf::from(env.get("AIDEN_TEST_CRASH_APP_DIR").unwrap());

    struct StdoutLineTransport {
        hang_flush: bool,
    }
    impl ServiceTransport for StdoutLineTransport {
        fn capture(&self, message: AnalyticsMessage) {
            let checked = validate_outgoing_event(&message.event, Some(&message.properties));
            let line = aiden_json::to_string(&json!({
                "event": message.event,
                "properties": checked.map(Value::Object).unwrap_or(Value::Null),
            }));
            println!("{line}");
        }
        fn revoke_queue(&self) {}
        fn capture_opt_out(&self, _message: AnalyticsMessage) {}
        fn capture_now(&self, _message: AnalyticsMessage) -> bool {
            true
        }
        fn flush(&self) {
            if self.hang_flush {
                park_forever();
            }
        }
        fn shutdown(&self, _timeout: Duration) {}
        fn discard(&self) {}
    }

    let crash_host = if kind == "rejection" { Some(Arc::new(CrashHost::new())) } else { None };
    let _run = if mode == "analytics" {
        let context = ServerAnalyticsContext {
            agent_dir,
            app_dir: app_dir.clone(),
            env: env_from(&[]),
            stderr: Arc::new(ProcessStderr { tty: Some(false) }),
            build_config: None,
            create_transport: Some(Arc::new(|_| Ok(Arc::new(StdoutLineTransport { hang_flush: true })))),
            poster: None,
            now: None,
            random_uuid: Some(Arc::new(|| NEW_ID.to_owned())),
            // For "exception" we leave BOTH crash_host and rethrow as None to exercise the real
            // production panic hook; for "rejection" we leave rethrow as None to exercise default_rethrow.
            crash_host: crash_host.clone(),
            crash_flush_cap_ms: None,
            exit_flush_cap_ms: None,
            opt_out_cap_ms: None,
            rethrow: None,
        };
        let run = start_server_analytics(ServerLaunch::Foreground, &context);
        run.ready();
        // Give activation thread time to finish before triggering the crash.
        wait_blocking(Duration::from_millis(80));
        Some(run)
    } else {
        None
    };

    let crashed_at = SystemClock::new().now_ms();
    println!("crashing {crashed_at}");
    if kind == "exception" {
        panic!("boom in /Users/jane/project/secret.ts");
    } else {
        let failure = ServerErrorValue::with_stack(
            "Error",
            "boom in /Users/jane/project/secret.ts",
            &make_frame(&app_dir, "boom", "chunks/server.js", 27, 1),
        );
        if let Some(host) = crash_host {
            if mode == "analytics" {
                host.emit(failure, "unhandledRejection");
                // Wait for the fatal default_rethrow to exit the process.
                park_forever();
            } else {
                eprintln!("Error: boom in /Users/jane/project/secret.ts");
                std::process::exit(1);
            }
        }
    }
}

fn run_crash_subprocess(kind: &str, mode: &str) -> (i32, String, String, u64) {
    let agent_tmp = tempfile::tempdir().unwrap();
    let app_tmp = tempfile::tempdir().unwrap();
    std::fs::write(server_analytics_file(agent_tmp.path()), aiden_json::to_string(&allowed_state())).unwrap();
    std::fs::write(app_tmp.path().join("package.json"), r#"{"version":"0.1.0"}"#).unwrap();
    let exe = std::env::current_exe().unwrap();
    let output = Command::new(exe)
        .args(["--exact", "crash_subprocess_entry", "--nocapture"])
        .env("AIDEN_TEST_CRASH_CHILD", kind)
        .env("AIDEN_TEST_CRASH_MODE", mode)
        .env("AIDEN_TEST_CRASH_AGENT_DIR", agent_tmp.path())
        .env("AIDEN_TEST_CRASH_APP_DIR", app_tmp.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("crash subprocess must run");
    let ended = SystemClock::new().now_ms();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let crashed_at = stdout
        .lines()
        .find_map(|line| line.strip_prefix("crashing ").and_then(|rest| rest.trim().parse::<i64>().ok()))
        .unwrap_or(ended);
    let waited = ended.saturating_sub(crashed_at).max(0) as u64;
    let code = output.status.code().unwrap_or(-1);
    (code, stdout, stderr, waited)
}

/// ts: a real crash keeps its exit code and message, and waits at most the flush cap
#[test]
fn a_real_crash_keeps_its_exit_code_and_message_and_waits_at_most_the_flush_cap() {
    for kind in ["exception", "rejection"] {
        let (plain_code, _plain_out, plain_err, _plain_waited) = run_crash_subprocess(kind, "plain");
        let (reported_code, reported_out, reported_err, waited) = run_crash_subprocess(kind, "analytics");
        assert_eq!(reported_code, plain_code, "{kind}: exit code must match plain crash");
        assert_ne!(reported_code, 0, "{kind}: must exit non-zero");
        assert!(plain_err.contains("boom in"), "{kind}: plain stderr: {plain_err}");
        assert!(reported_err.contains("boom in"), "{kind}: reported stderr: {reported_err}");
        assert!(reported_out.contains(r#""$exception""#), "{kind}: stdout must contain $exception: {reported_out}");
        assert!(!reported_out.contains("jane"), "{kind}: report must not leak path/username: {reported_out}");
        assert!(waited >= CRASH_FLUSH_CAP_MS - 50, "{kind} waited {waited} ms (< cap)");
        assert!(waited < CRASH_FLUSH_CAP_MS + 1_500, "{kind} waited {waited} ms (> cap + slack)");
    }
}

// ---------------------------------------------------------------------------
// Additional behavioral tests covering Blocker 1, Blocker 2, Majors 6-8, Minors 17-20

#[test]
fn consent_lock_file_matches_ts_lease_guard_path() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(consent_lock_file(dir.path()), dir.path().join("aiden-analytics.json.lease.lock"));
}

#[tokio::test]
async fn telemetry_off_succeeds_during_a_stalled_keyed_post() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let entered_tx = Mutex::new(Some(entered_tx));
    let release_rx = Mutex::new(release_rx);
    let requests: Arc<Mutex<Vec<String>>> = Arc::default();

    struct StallingPoster {
        entered_tx: Mutex<Option<mpsc::Sender<()>>>,
        release_rx: Mutex<mpsc::Receiver<()>>,
        requests: Arc<Mutex<Vec<String>>>,
    }

    impl PostHogPoster for StallingPoster {
        fn post(&self, url: &str, _body: &str, _signal: &PostSignal) -> Result<(), PostError> {
            self.requests.lock().unwrap().push(url.to_owned());
            if let Some(tx) = self.entered_tx.lock().unwrap().take() {
                let _ignored = tx.send(());
                let _ignored = self.release_rx.lock().unwrap().recv_timeout(Duration::from_secs(10));
            }
            Ok(())
        }
    }

    let poster = Arc::new(StallingPoster { entered_tx, release_rx, requests: Arc::clone(&requests) });
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        use_default_transport_factory: true,
        build_config: Some(AnalyticsBuildConfig { project_key: Some(KEY), channel: Channel::Release }),
        poster: Some(poster),
        ..HarnessOpts::default()
    });
    let run = h.started(ServerLaunch::Foreground);
    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(5)).unwrap()).await.unwrap();

    // While the server's HTTP POST is stalled, `aiden telemetry off` MUST succeed promptly.
    let other = Harness::new(HarnessOpts { agent_dir: Some(h.agent_dir.clone()), ..HarnessOpts::default() });
    let clock = SystemClock::new();
    let began = clock.monotonic();
    let report = telemetry_command(&h.agent_dir, &["off"], &other.context).await.unwrap();
    assert!(clock.monotonic() - began < Duration::from_secs(1), "opt-out must not wait on stalled HTTP POST");
    assert!(!report.enabled);
    assert_eq!(read_state(&h.agent_dir).get("enabled"), Some(&Value::Bool(false)));

    // Unblock the in-flight POST and ensure no later batch leaves after opt-out.
    let _ignored = release_tx.send(());
    let mut props = Object::new();
    props.insert("search_provider", "brave".into());
    report_analytics_event("web_search_used", Some(&props));
    run.finish().await;
    assert_eq!(requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn report_event_never_loses_events_racing_activation() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let transport = Arc::new(FakeTransport::default());
    let transport_for_factory = Arc::clone(&transport);
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        transport: Some(Arc::clone(&transport)),
        create_transport: Some(Arc::new(move |_| {
            wait_blocking(Duration::from_millis(25));
            Ok(Arc::clone(&transport_for_factory) as Arc<dyn ServiceTransport>)
        })),
        ..HarnessOpts::default()
    });
    let run = start_server_analytics(ServerLaunch::Foreground, &h.context);
    let mut handles = Vec::new();
    for _ in 0..4 {
        handles.push(std::thread::spawn(|| {
            for _ in 0..10 {
                let mut props = Object::new();
                props.insert("search_provider", "brave".into());
                report_analytics_event("web_search_used", Some(&props));
                wait_blocking(Duration::from_millis(3));
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    run.finish().await;
    let count = transport.sent().iter().filter(|m| m.event == "web_search_used").count();
    assert_eq!(count, 40, "no event may be dropped across the Pending -> Ready transition");
}

struct StubRandom(AtomicU8);

impl RandomSource for StubRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        let byte = self.0.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        buf.fill(byte);
        Ok(())
    }
}

struct PhonePairingDevices {
    listed: Vec<DeviceProjection>,
}

impl PairingDevices for PhonePairingDevices {
    fn issue_device(&self, input: IssueDeviceInput) -> BoxFut<'_, HostResult<IssuedCredential>> {
        Box::pin(async move {
            Ok(IssuedCredential {
                credential: encode_base64url(&[9; 32]),
                device: DeviceProjection {
                    id: "phone-1".into(),
                    name: input.name,
                    device_type: input.device_type.unwrap(),
                    client_version: input.client_version,
                    capabilities: input.capabilities.unwrap_or_default(),
                    created_at: 1_000,
                    last_seen_at: 1_000,
                    revoked_at: None,
                },
            })
        })
    }

    fn revoke_device<'a>(&'a self, _device_id: &'a str) -> BoxFut<'a, HostResult<bool>> {
        Box::pin(async { Ok(true) })
    }

    fn list_devices(&self) -> Option<BoxFut<'_, HostResult<Vec<DeviceProjection>>>> {
        let listed = self.listed.clone();
        Some(Box::pin(async move { Ok(listed) }))
    }
}

#[tokio::test]
async fn phone_paired_flows_from_pairing_service_into_server_analytics_and_detaches_on_finish() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let h = Harness::new(HarnessOpts { state: Some(allowed_state()), ..HarnessOpts::default() });
    let run = h.started(ServerLaunch::Foreground);
    h.up().await;

    let device = |id: &str, device_type: DeviceType, revoked_at: Option<i64>| DeviceProjection {
        id: id.into(),
        name: id.into(),
        device_type,
        client_version: "1.0".into(),
        capabilities: Vec::new(),
        created_at: 1_000,
        last_seen_at: 1_000,
        revoked_at,
    };
    let devices = Arc::new(PhonePairingDevices {
        listed: vec![
            device("d1", DeviceType::Iphone, None),
            device("d2", DeviceType::Android, None),
            device("d3", DeviceType::Ipad, Some(500)),
            device("d4", DeviceType::Mac, None),
        ],
    });
    let service = PairingService::new(
        "instance-1",
        devices,
        PairingDependencies { now: Arc::new(|| 1_000), random: Arc::new(StubRandom(AtomicU8::new(0))) },
        PairingHooks::default(),
    );
    let spki = format!("sha256/{}", encode_base64(&[4; 32]));
    let opened = service.begin("https://aiden.example.test/api/aiden/v1", &spki, PairingTransport::Tailscale).unwrap();
    let secret = opened.bootstrap.get("secret").unwrap().as_str().unwrap().to_owned();
    service
        .exchange(
            &json!({
                "secret": secret,
                "deviceName": "Test iPhone",
                "deviceType": "iphone",
                "clientVersion": "1.0",
            }),
            "phone",
        )
        .await
        .unwrap();
    phone_paired_settled().await;

    let sent = h.sent();
    let paired: Vec<&AnalyticsMessage> = sent.iter().filter(|m| m.event == "phone_paired").collect();
    assert_eq!(paired.len(), 1);
    assert_eq!(paired[0].properties.get("transport").and_then(Value::as_str), Some("tailscale"));
    assert_eq!(paired[0].properties.get("device_count").and_then(Value::as_str), Some("2-3"));
    assert_eq!(paired[0].properties.get("surface").and_then(Value::as_str), Some("server"));
    assert!(validate_outgoing_event(&paired[0].event, Some(&paired[0].properties)).is_some());

    // After finish(), the reporter is detached so subsequent pairings report nothing.
    run.finish().await;
    let opened_after = service.begin("https://aiden.example.test/api/aiden/v1", &spki, PairingTransport::Lan).unwrap();
    let secret_after = opened_after.bootstrap.get("secret").unwrap().as_str().unwrap().to_owned();
    service
        .exchange(
            &json!({
                "secret": secret_after,
                "deviceName": "Second iPhone",
                "deviceType": "iphone",
                "clientVersion": "1.0",
            }),
            "phone",
        )
        .await
        .unwrap();
    phone_paired_settled().await;
    let paired_after = h.sent().into_iter().filter(|m| m.event == "phone_paired").count();
    assert_eq!(paired_after, 1);
}

#[test]
fn keyed_transport_shutdown_enforces_timeout_cap() {
    struct HangingPoster;
    impl PostHogPoster for HangingPoster {
        fn post(&self, _url: &str, _body: &str, _signal: &PostSignal) -> Result<(), PostError> {
            park_forever();
            Ok(())
        }
    }

    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        use_default_transport_factory: true,
        build_config: Some(AnalyticsBuildConfig { project_key: Some(KEY), channel: Channel::Release }),
        poster: Some(Arc::new(HangingPoster)),
        ..HarnessOpts::default()
    });
    let factory = server_transport_factory(&h.context).unwrap();
    let transport = factory(None).unwrap();
    let mut props = Object::new();
    props.insert("launch", "foreground".into());
    props.insert("surface", "server".into());
    props.insert("app_version", "0.1.0".into());
    props.insert("platform", "darwin".into());
    props.insert("arch", "arm64".into());
    props.insert("os_major", Value::Number(15.0));
    props.insert("channel", "release".into());
    props.insert("$process_person_profile", Value::Bool(false));
    transport.capture(AnalyticsMessage {
        event: "server_started".to_owned(),
        distinct_id: INSTALL_ID.to_owned(),
        properties: props,
        uuid: None,
        timestamp: None,
    });
    let clock = SystemClock::new();
    let began = clock.monotonic();
    transport.shutdown(Duration::from_millis(80));
    assert!(clock.monotonic() - began < Duration::from_millis(500));
}

#[test]
fn stack_below_header_requires_ascii_error_names() {
    let unicode_header = "Érror: bad\n    at fn (/app/chunks/server.js:1:1)";
    assert_eq!(stack_below_header(Some(unicode_header), Some("bad")), None);
    let unicode_code = "Error [ÉRR]: bad\n    at fn (/app/chunks/server.js:1:1)";
    assert_eq!(stack_below_header(Some(unicode_code), Some("bad")), None);
    let ascii_coded = "RangeError [ERR_OUT_OF_RANGE]: bad\n    at fn (/app/chunks/server.js:1:1)";
    assert_eq!(
        stack_below_header(Some(ascii_coded), Some("bad")),
        Some("\n    at fn (/app/chunks/server.js:1:1)".to_owned())
    );
}

#[tokio::test]
async fn report_server_rejection_outside_tokio_waits_for_activation() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    let transport = Arc::new(FakeTransport::default());
    let transport_for_factory = Arc::clone(&transport);
    let (activate, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        transport: Some(Arc::clone(&transport)),
        create_transport: Some(Arc::new(move |_| {
            held.lock().unwrap().recv().unwrap();
            Ok(Arc::clone(&transport_for_factory) as Arc<dyn ServiceTransport>)
        })),
        ..HarnessOpts::default()
    });
    let run = start_server_analytics(ServerLaunch::Foreground, &h.context);
    let app_dir = h.app_dir.clone();
    std::thread::spawn(move || {
        report_server_rejection(ServerErrorValue::with_stack(
            "Error",
            "rejected outside tokio",
            &make_frame(&app_dir, "outside", "chunks/server.js", 5, 1),
        ));
    })
    .join()
    .unwrap();
    assert!(transport.sent().is_empty(), "nothing is sent before the client is there");
    activate.send(()).unwrap();
    h.reported(1).await;
    run.finish().await;
}

#[test]
fn process_stderr_default_allows_tty_override_and_resolve_launch_modes() {
    assert_eq!(ProcessStderr::default().tty, None);
    assert!(ProcessStderr { tty: Some(true) }.is_tty());
    assert!(!ProcessStderr { tty: Some(false) }.is_tty());
    assert_eq!(resolve_server_launch(&env_from(&[]), false), ServerLaunch::Foreground);
    assert_eq!(resolve_server_launch(&env_from(&[("AIDEN_SERVE_DETACHED", "1")]), false), ServerLaunch::Daemon);
    assert_eq!(resolve_server_launch(&env_from(&[("INVOCATION_ID", "a1b2")]), false), ServerLaunch::Service);
    assert_eq!(SERVER_ANALYTICS_FILE, "aiden-analytics.json");
}

// ---------------------------------------------------------------------------
// Real `aiden-server` binary subprocess parity tests (`packages/cli/tests/analytics.test.mjs`)

const AIDEN_SERVER_BIN: &str = env!("CARGO_BIN_EXE_aiden-server");
const SERVER_READY: &str = "Aiden Remote is off";

fn binary_agent_dir(state: Option<Value>) -> TempDir {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::Builder::new().prefix("as-").tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    if let Some(state) = state {
        std::fs::write(server_analytics_file(dir.path()), aiden_json::to_string(&state)).unwrap();
    }
    dir
}

fn configure_binary_command(cmd: &mut Command, agent_dir: &Path, extra_env: &[(&str, &str)]) {
    for name in [
        "CI",
        "DO_NOT_TRACK",
        "AIDEN_ANALYTICS",
        "AIDEN_ANALYTICS_DEBUG",
        "INVOCATION_ID",
        "XPC_SERVICE_NAME",
        "AIDEN_SERVE_DETACHED",
    ] {
        cmd.env_remove(name);
    }
    cmd.env("AIDEN_CODING_AGENT_DIR", agent_dir).env("PI_OFFLINE", "1");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
}

struct BinRunOutput {
    status: i32,
    stdout: String,
    stderr: String,
}

fn run_aiden_binary(args: &[&str], agent_dir: &Path, extra_env: &[(&str, &str)]) -> BinRunOutput {
    let mut cmd = Command::new(AIDEN_SERVER_BIN);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    configure_binary_command(&mut cmd, agent_dir, extra_env);
    let output = cmd.output().expect("aiden-server binary must execute");
    BinRunOutput {
        status: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Spawns `aiden-server serve --no-remote --no-pair` until `ready` appears on combined stdout/stderr,
/// runs `while_running`, sends `SIGTERM`, and returns `(exit_code, combined_output)`.
fn serve_binary_until(
    agent_dir: &Path,
    extra_env: &[(&str, &str)],
    ready: &str,
    while_running: impl FnOnce(),
) -> (i32, String) {
    use std::io::Read as _;

    let mut cmd = Command::new(AIDEN_SERVER_BIN);
    cmd.args(["serve", "--no-remote", "--no-pair"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    configure_binary_command(&mut cmd, agent_dir, extra_env);
    let mut child = cmd.spawn().expect("aiden-server serve must spawn");

    let combined = Arc::new(Mutex::new(String::new()));
    let mut readers = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        let buf = Arc::clone(&combined);
        readers.push(std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = stdout.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                buf.lock().unwrap().push_str(&String::from_utf8_lossy(&chunk[..n]));
            }
        }));
    }
    if let Some(mut stderr) = child.stderr.take() {
        let buf = Arc::clone(&combined);
        readers.push(std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                buf.lock().unwrap().push_str(&String::from_utf8_lossy(&chunk[..n]));
            }
        }));
    }

    let clock = SystemClock::new();
    let deadline = clock.monotonic() + Duration::from_secs(30);
    loop {
        let snapshot = combined.lock().unwrap().clone();
        if snapshot.contains(ready) {
            break;
        }
        if let Ok(Some(exited)) = child.try_wait() {
            for r in readers {
                let _ignored = r.join();
            }
            panic!("aiden-server serve exited early ({exited}) before {ready:?}:\n{}", combined.lock().unwrap());
        }
        assert!(
            clock.monotonic() < deadline,
            "aiden-server serve did not reach {ready:?}:\n{}",
            combined.lock().unwrap()
        );
        wait_blocking(Duration::from_millis(50));
    }

    while_running();

    if let Some(pid) = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()) {
        let _ignored = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    let exit_deadline = clock.monotonic() + Duration::from_secs(15);
    let status = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break status;
        }
        if clock.monotonic() >= exit_deadline {
            let _ignored = child.kill();
            break child.wait().expect("wait after SIGKILL");
        }
        wait_blocking(Duration::from_millis(25));
    };
    for r in readers {
        let _ignored = r.join();
    }
    let output = combined.lock().unwrap().clone();
    (status.code().unwrap_or(-1), output)
}

/// ts: a real server reports how it was started, and only when it may
#[test]
fn a_real_server_reports_how_it_was_started_and_only_when_it_may() {
    let cases: &[(&[(&str, &str)], &str)] =
        &[(&[], "foreground"), (&[("AIDEN_SERVE_DETACHED", "1")], "daemon"), (&[("INVOCATION_ID", "a1b2")], "service")];
    for (extra, launch) in cases {
        let agent_dir = binary_agent_dir(Some(allowed_state()));
        let mut env: Vec<(&str, &str)> = vec![("AIDEN_ANALYTICS_DEBUG", "1")];
        env.extend_from_slice(extra);
        let (code, output) = serve_binary_until(agent_dir.path(), &env, "[analytics debug] server_started", || {});
        assert_eq!(code, 0, "launch={launch}: {output}");
        assert!(output.contains(&format!(r#""launch":"{launch}""#)), "launch={launch}: {output}");
        assert!(output.contains(r#""surface":"server""#), "launch={launch}: {output}");
        assert!(
            read_state(agent_dir.path()).get("installId").and_then(Value::as_str).is_some(),
            "the first send creates the install ID"
        );
    }
}

/// ts: a real server with no terminal and no prior notice sends nothing, and neither does CI
#[test]
fn a_real_server_with_no_terminal_and_no_prior_notice_sends_nothing_and_neither_does_ci() {
    type EnvPairs<'a> = &'a [(&'a str, &'a str)];
    let cases: &[(Option<Value>, EnvPairs<'_>)] =
        &[(None, &[]), (Some(allowed_state()), &[("CI", "true")]), (Some(allowed_state()), &[("DO_NOT_TRACK", "1")])];
    for (state, extra) in cases {
        let agent_dir = binary_agent_dir(state.clone());
        let mut env: Vec<(&str, &str)> = vec![("AIDEN_ANALYTICS_DEBUG", "1")];
        env.extend_from_slice(extra);
        let (code, output) = serve_binary_until(agent_dir.path(), &env, SERVER_READY, || {});
        assert_eq!(code, 0, "{output}");
        assert!(!output.contains("analytics debug"), "unexpected analytics debug output: {output}");
        assert!(!output.contains("anonymous usage"), "unexpected notice output: {output}");
    }
}

/// ts: a server that fails to start is not counted
#[test]
fn a_server_that_fails_to_start_is_not_counted() {
    let agent_dir = binary_agent_dir(Some(allowed_state()));
    let debug = [("AIDEN_ANALYTICS_DEBUG", "1")];
    let mut second: Option<BinRunOutput> = None;
    let (first_code, first_output) =
        serve_binary_until(agent_dir.path(), &debug, "[analytics debug] server_started", || {
            second = Some(run_aiden_binary(&["serve", "--no-remote", "--no-pair"], agent_dir.path(), &debug));
        });
    assert_eq!(first_code, 0, "{first_output}");
    let second = second.expect("second serve invocation must have run");
    assert_ne!(second.status, 0, "contending server must fail: {}", second.stderr);
    assert!(second.stderr.contains("Another Aiden process owns"), "stderr: {}", second.stderr);
    assert!(!second.stderr.contains("server_started"), "failed server must not emit server_started: {}", second.stderr);
}

/// ts: admin commands, help and version send nothing, even when a server would
#[test]
fn admin_commands_help_and_version_send_nothing_even_when_a_server_would() {
    let debug = [("AIDEN_ANALYTICS_DEBUG", "1")];
    let agent_dir = binary_agent_dir(Some(allowed_state()));
    let commands: &[&[&str]] = &[
        &["workspace", "list"],
        &["schedule", "list"],
        &["serve", "status"],
        &["service", "status"],
        &["--version"],
        &["help"],
        &["serve", "--help"],
        &["service", "install", "--bogus"],
    ];
    for args in commands {
        let result = run_aiden_binary(args, agent_dir.path(), &debug);
        assert!(
            !result.stderr.contains("analytics debug") && !result.stderr.contains("anonymous usage"),
            "{}: stderr={}",
            args.join(" "),
            result.stderr
        );
    }
    assert!(read_state(agent_dir.path()).get("installId").is_none());
}

/// ts: aiden telemetry works end to end through the bundle
#[test]
fn aiden_telemetry_works_end_to_end_through_the_bundle() {
    let agent_dir = binary_agent_dir(Some(allowed_with_id()));
    let debug = [("AIDEN_ANALYTICS_DEBUG", "1")];

    let status_out = run_aiden_binary(&["telemetry", "status"], agent_dir.path(), &debug);
    assert_eq!(status_out.status, 0, "{}", status_out.stderr);
    let status = aiden_json::parse(&status_out.stdout).expect("telemetry status JSON");
    assert_eq!(status.get("sending"), Some(&Value::Bool(true)));
    assert_eq!(
        status.get("file").and_then(Value::as_str),
        Some(server_analytics_file(agent_dir.path()).to_string_lossy().as_ref())
    );

    let off = run_aiden_binary(&["telemetry", "off"], agent_dir.path(), &debug);
    assert_eq!(off.status, 0, "{}", off.stderr);
    assert!(off.stderr.contains("[analytics debug] analytics_disabled "), "{}", off.stderr);
    let off_json = aiden_json::parse(&off.stdout).expect("telemetry off JSON");
    assert_eq!(off_json.get("enabled"), Some(&Value::Bool(false)));
    assert!(read_state(agent_dir.path()).get("installId").is_none());

    let on = run_aiden_binary(&["telemetry", "on"], agent_dir.path(), &[]);
    assert_eq!(on.status, 0, "{}", on.stderr);
    let on_json = aiden_json::parse(&on.stdout).expect("telemetry on JSON");
    assert_eq!(on_json.get("reason").and_then(Value::as_str), Some("no_key"));

    let help = run_aiden_binary(&["help"], agent_dir.path(), &[]);
    assert_eq!(help.status, 0, "{}", help.stderr);
    assert!(help.stdout.contains("telemetry status|on|off"), "{}", help.stdout);

    let bad = run_aiden_binary(&["telemetry", "maybe"], agent_dir.path(), &[]);
    assert_ne!(bad.status, 0);
}

/// Smoke/dispatch verification against the real compiled `aiden-server` binary across all v0.6
/// subcommands (`help`, `--version`, `serve --daemon`/`status`/`stop`, `service status`,
/// `remote check`, `workspace`, `schedule`, `hooks`, `apps`, `auth`, `provider`, `settings`,
/// `extensions`, and unknown command rejection).
#[test]
fn aiden_server_binary_dispatches_v06_commands_end_to_end() {
    let agent_dir = binary_agent_dir(None);
    let workspace_tmp = tempfile::Builder::new().prefix("as-ws-").tempdir().unwrap();

    // Static help & version flags exit 0 with accurate output.
    for flag in ["--version", "-v", "-V", "version"] {
        let out = run_aiden_binary(&[flag], agent_dir.path(), &[]);
        assert_eq!(out.status, 0, "{flag}: {}", out.stderr);
        assert_eq!(out.stdout.trim(), env!("CARGO_PKG_VERSION"), "{flag}");
    }
    for flag in ["help", "--help", "-h"] {
        let out = run_aiden_binary(&[flag], agent_dir.path(), &[]);
        assert_eq!(out.status, 0, "{flag}: {}", out.stderr);
        assert!(out.stdout.contains("Aiden commands:"), "{flag}: {}", out.stdout);
    }

    // Offline admin commands execute cleanly through the real binary.
    let ws_list = run_aiden_binary(&["workspace", "list"], agent_dir.path(), &[]);
    assert_eq!(ws_list.status, 0, "{}", ws_list.stderr);
    assert_eq!(aiden_json::parse(&ws_list.stdout).unwrap(), json!([]));

    let ws_path = workspace_tmp.path().to_string_lossy().into_owned();
    // Unknown flags on `workspace add` (such as `--access full`) must be rejected cleanly.
    let ws_add_bad = run_aiden_binary(&["workspace", "add", &ws_path, "--access", "full"], agent_dir.path(), &[]);
    assert_ne!(ws_add_bad.status, 0, "workspace add must reject --access: {}", ws_add_bad.stdout);

    let ws_add = run_aiden_binary(&["workspace", "add", &ws_path], agent_dir.path(), &[]);
    assert_eq!(ws_add.status, 0, "{}", ws_add.stderr);
    let ws_added = aiden_json::parse(&ws_add.stdout).unwrap();
    assert_eq!(ws_added.get("access").and_then(Value::as_str), Some("ask"));

    let sched_list = run_aiden_binary(&["schedule", "list"], agent_dir.path(), &[]);
    assert_eq!(sched_list.status, 0, "{}", sched_list.stderr);
    assert!(aiden_json::parse(&sched_list.stdout).unwrap().is_array());

    let hooks_list = run_aiden_binary(&["hooks", "list"], agent_dir.path(), &[]);
    assert_eq!(hooks_list.status, 0, "{}", hooks_list.stderr);
    assert!(aiden_json::parse(&hooks_list.stdout).unwrap().get("hooks").is_some());

    let svc_status = run_aiden_binary(&["service", "status"], agent_dir.path(), &[]);
    assert_eq!(svc_status.status, 0, "{}", svc_status.stderr);
    let svc_json = aiden_json::parse(&svc_status.stdout).unwrap();
    assert!(svc_json.get("installed").is_some(), "{}", svc_status.stdout);

    let remote_check = run_aiden_binary(&["remote", "check"], agent_dir.path(), &[]);
    // Without a running server, `remote check` prints the diagnostic checklists and exits 1.
    assert_eq!(remote_check.status, 1, "stdout={} stderr={}", remote_check.stdout, remote_check.stderr);
    assert!(remote_check.stdout.contains("Aiden server"), "{}", remote_check.stdout);

    for args in [
        &["auth", "list"][..],
        &["provider", "list"][..],
        &["settings", "show"][..],
        &["extensions", "list"][..],
        &["app", "status"][..],
    ] {
        let out = run_aiden_binary(args, agent_dir.path(), &[]);
        assert_eq!(out.status, 0, "{args:?}: {}", out.stderr);
        assert!(aiden_json::parse(&out.stdout).is_ok(), "{args:?}: {}", out.stdout);
    }

    // Unknown command exits non-zero.
    let unknown = run_aiden_binary(&["not-a-real-command"], agent_dir.path(), &[]);
    assert_ne!(unknown.status, 0);
    assert!(unknown.stderr.contains("unknown command"), "{}", unknown.stderr);

    // Real detached daemon lifecycle through the shipped binary: `serve --daemon --no-remote`,
    // `serve status`, `apps list` (reports Remote off over control socket), and `serve stop`.
    let started = run_aiden_binary(&["serve", "--daemon", "--no-remote"], agent_dir.path(), &[]);
    assert_eq!(started.status, 0, "stdout={} stderr={}", started.stdout, started.stderr);
    let started_json = aiden_json::parse(&started.stdout).expect("serve --daemon JSON");
    assert!(started_json.get("pid").and_then(Value::as_f64).is_some(), "{}", started.stdout);

    let status = run_aiden_binary(&["serve", "status"], agent_dir.path(), &[]);
    assert_eq!(status.status, 0, "{}", status.stderr);
    let status_json = aiden_json::parse(&status.stdout).expect("serve status JSON");
    assert_eq!(status_json.get("running"), Some(&Value::Bool(true)));

    // `apps list` reaches the running daemon over `serve.sock` (and explains Remote is off).
    let apps = run_aiden_binary(&["apps", "list"], agent_dir.path(), &[]);
    assert_ne!(apps.status, 0);
    assert!(apps.stderr.contains("Remote"), "{}", apps.stderr);

    let stopped = run_aiden_binary(&["serve", "stop"], agent_dir.path(), &[]);
    assert_eq!(stopped.status, 0, "{}", stopped.stderr);
    let stopped_json = aiden_json::parse(&stopped.stdout).expect("serve stop JSON");
    assert_eq!(stopped_json.get("stopped"), Some(&Value::Bool(true)));

    let status_after = run_aiden_binary(&["serve", "status"], agent_dir.path(), &[]);
    assert_eq!(status_after.status, 0, "{}", status_after.stderr);
    let after_json = aiden_json::parse(&status_after.stdout).expect("serve status after stop JSON");
    assert_eq!(after_json.get("running"), Some(&Value::Bool(false)));
}

/// B-3 & M-1 regression: a panic caught by a spawned Tokio task uses the production process panic
/// hook, records a non-fatal error without consuming the fatal crash budget, keeps analytics
/// attached, and `finish()` returns promptly instead of hanging on `crash_gate`.
#[tokio::test]
async fn spawned_tokio_task_panic_does_not_hang_finish_and_keeps_analytics_attached() {
    let _lock = GLOBAL_SEAM_LOCK.lock().await;
    for flush_hang in [false, true] {
        let transport = Arc::new(FakeTransport { flush_hang, ..FakeTransport::default() });
        let mut h = Harness::new(HarnessOpts {
            state: Some(allowed_state()),
            transport: Some(Arc::clone(&transport)),
            crash_flush_cap_ms: Some(100),
            ..HarnessOpts::default()
        });
        // Leave `crash_host` as `None` to exercise the real production process panic hook.
        h.context.crash_host = None;
        h.context.rethrow = None;

        let run = h.started(ServerLaunch::Foreground);
        let activate_clock = SystemClock::new();
        let activate_deadline = activate_clock.monotonic() + Duration::from_secs(3);
        while !transport.sent().iter().any(|m| m.event == "server_started")
            && activate_clock.monotonic() < activate_deadline
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            transport.sent().iter().any(|m| m.event == "server_started"),
            "analytics must activate before testing caught task panic"
        );

        let join_err = tokio::spawn(async {
            panic!("task boom in /Users/jane/project/secret.rs");
        })
        .await
        .unwrap_err();
        assert!(join_err.is_panic(), "spawned tokio task panic must be caught by JoinHandle");

        let sent_after_panic = transport.sent();
        let exception = sent_after_panic
            .iter()
            .find(|m| m.event == "$exception")
            .expect("caught tokio task panic must be reported as $exception");
        assert_eq!(
            exception.properties.get("level").and_then(Value::as_str),
            Some("error"),
            "caught tokio task panic must be non-fatal"
        );
        assert_eq!(exception.properties.get("origin").and_then(Value::as_str), Some("uncaught_exception"));
        let serialized = aiden_json::to_string(&Value::Object(exception.properties.clone()));
        assert!(!serialized.contains("jane"), "panic report must not leak path/username: {serialized}");
        assert!(
            !h.agent_dir.join(SERVER_CRASH_COUNT_FILE).exists(),
            "survivable task panic must not increment the daily fatal crash counter"
        );

        // Analytics must stay attached after a survivable task panic.
        let mut props = Object::new();
        props.insert("search_provider", "brave".into());
        report_analytics_event("web_search_used", Some(&props));
        assert!(
            transport.sent().iter().any(|m| m.event == "web_search_used"),
            "analytics must remain attached after a caught task panic"
        );

        // `finish()` must return promptly (well under 2s), never hanging on `crash_gate`.
        let clock = SystemClock::new();
        let began = clock.monotonic();
        tokio::time::timeout(Duration::from_secs(2), run.finish())
            .await
            .expect("finish() must not hang after a caught tokio task panic");
        assert!(clock.monotonic() - began < Duration::from_secs(2), "finish() took too long (flush_hang={flush_hang})");
    }
}

/// A-m1: non-main `std::thread` panics are survivable (never recorded as fatal or detaching
/// analytics), and concurrent survivable panics are queued instead of dropping the second capture.
#[tokio::test(flavor = "multi_thread")]
async fn non_main_std_thread_panics_are_survivable_and_concurrent_panics_queue_both_captures() {
    let _guard = GLOBAL_SEAM_LOCK.lock().await;
    let transport = Arc::new(FakeTransport::default());
    let mut h = Harness::new(HarnessOpts {
        state: Some(allowed_state()),
        transport: Some(Arc::clone(&transport)),
        crash_flush_cap_ms: Some(100),
        ..HarnessOpts::default()
    });
    h.context.crash_host = None;
    h.context.rethrow = None;

    let run = h.started(ServerLaunch::Foreground);
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + Duration::from_secs(3);
    while !transport.sent().iter().any(|m| m.event == "server_started") && clock.monotonic() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(transport.sent().iter().any(|m| m.event == "server_started"));

    let barrier = Arc::new(std::sync::Barrier::new(2));
    let b1 = Arc::clone(&barrier);
    let b2 = Arc::clone(&barrier);
    let th1 = std::thread::Builder::new()
        .name("worker-alpha".to_owned())
        .spawn(move || {
            b1.wait();
            panic!("worker-alpha-boom");
        })
        .unwrap();
    let th2 = std::thread::Builder::new()
        .name("worker-beta".to_owned())
        .spawn(move || {
            b2.wait();
            panic!("worker-beta-boom");
        })
        .unwrap();
    assert!(th1.join().is_err());
    assert!(th2.join().is_err());

    let wait_deadline = clock.monotonic() + Duration::from_secs(3);
    while transport.sent().iter().filter(|m| m.event == "$exception").count() < 2 && clock.monotonic() < wait_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let exceptions: Vec<_> = transport.sent().into_iter().filter(|m| m.event == "$exception").collect();
    assert_eq!(exceptions.len(), 2, "both concurrent survivable std::thread panics must be captured: {exceptions:?}");
    for ex in &exceptions {
        assert_eq!(ex.properties.get("level").and_then(Value::as_str), Some("error"));
    }
    assert!(
        !h.agent_dir.join(SERVER_CRASH_COUNT_FILE).exists(),
        "non-main std::thread panics must not increment fatal crash counter"
    );
    // Analytics must stay attached after non-main std::thread panics.
    let mut props = Object::new();
    props.insert("search_provider", "brave".into());
    report_analytics_event("web_search_used", Some(&props));
    assert!(transport.sent().iter().any(|m| m.event == "web_search_used"));

    run.finish().await;
}

/// M-1 regression: real `CARGO_BIN_EXE_aiden-server` `serve` + `SIGTERM` analytics lifecycle check,
/// covering startup reporting, live `telemetry off` while running, and prompt clean shutdown.
#[test]
fn real_binary_serve_sigterm_analytics_lifecycle() {
    let debug = [("AIDEN_ANALYTICS_DEBUG", "1")];

    // Phase 1: clean `serve` startup -> `server_started` + persisted installId -> prompt SIGTERM exit.
    let agent_dir = binary_agent_dir(Some(allowed_state()));
    let clock = SystemClock::new();
    let mut stop_started_at = None;
    let mut running_status: Option<BinRunOutput> = None;
    let (code, output) = serve_binary_until(agent_dir.path(), &debug, "[analytics debug] server_started", || {
        running_status = Some(run_aiden_binary(&["serve", "status"], agent_dir.path(), &debug));
        stop_started_at = Some(clock.monotonic());
    });
    let shutdown_elapsed = clock.monotonic() - stop_started_at.unwrap();
    assert_eq!(code, 0, "serve must exit 0 on SIGTERM: {output}");
    assert!(
        shutdown_elapsed < Duration::from_secs(5),
        "serve SIGTERM shutdown took {shutdown_elapsed:?} (analytics finish() should not stall)"
    );
    let running_json = aiden_json::parse(&running_status.unwrap().stdout).expect("serve status JSON");
    assert_eq!(running_json.get("running"), Some(&Value::Bool(true)));
    assert!(output.contains(r#""launch":"foreground""#), "{output}");
    assert!(output.contains(r#""surface":"server""#), "{output}");
    assert!(
        read_state(agent_dir.path()).get("installId").and_then(Value::as_str).is_some(),
        "real serve must persist installId"
    );
    assert!(
        !agent_dir.path().join(SERVER_CRASH_COUNT_FILE).exists(),
        "clean SIGTERM shutdown must not create fatal crash counter"
    );

    // Phase 2: live `telemetry off` while `serve` is running, followed by clean SIGTERM exit.
    let mut off_out: Option<BinRunOutput> = None;
    let mut phase2_stop_at = None;
    let (code2, output2) = serve_binary_until(agent_dir.path(), &debug, "[analytics debug] server_started", || {
        off_out = Some(run_aiden_binary(&["telemetry", "off"], agent_dir.path(), &debug));
        phase2_stop_at = Some(clock.monotonic());
    });
    let phase2_elapsed = clock.monotonic() - phase2_stop_at.unwrap();
    assert_eq!(code2, 0, "serve after live telemetry off must exit 0 on SIGTERM: {output2}");
    assert!(phase2_elapsed < Duration::from_secs(5), "serve shutdown after opt-out took {phase2_elapsed:?}");
    let off = off_out.expect("telemetry off must have run");
    assert_eq!(off.status, 0, "telemetry off stderr: {}", off.stderr);
    assert!(off.stderr.contains("[analytics debug] analytics_disabled "), "{}", off.stderr);
    let final_state = read_state(agent_dir.path());
    assert_eq!(final_state.get("enabled"), Some(&Value::Bool(false)));
    assert!(final_state.get("installId").is_none());
}
