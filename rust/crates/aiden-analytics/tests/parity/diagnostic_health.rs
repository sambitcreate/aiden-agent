//! port-of: main/services/diagnostic-health.test.ts
//!
//! The TS module's globals are an owned [`DiagnosticHealth`] here (each test builds one), and the
//! tests' `context.mock.method(fs.rename/rm)` fault injection is [`HealthFaults`].

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_analytics::diagnostic_contract::{self as contract, Area, Event, Level, Outcome};
use aiden_analytics::diagnostic_health::{
    DiagnosticHealth, HealthFaults, HealthOptions, MAX_DIAGNOSTIC_HEALTH_DAYS, normalize_diagnostic_health,
};
use aiden_core::{Clock, SystemClock};
use aiden_json::{Value, json};
use aiden_testkit::TempRoot;

fn at(ms: &str) -> i64 {
    contract::ms_from_iso(ms).expect("an ISO time")
}

fn failure(at_ms: i64, area: Area, level: Level) -> Event {
    Event {
        version: 1,
        at: contract::iso_from_ms(at_ms),
        session_id: "session-test".to_owned(),
        level,
        area,
        event: "renderer-failed".to_owned(),
        operation_id: None,
        duration_ms: None,
        outcome: Some(Outcome::Failed),
        code: None,
        fields: None,
    }
}

fn started(at_ms: i64, area: Area) -> Event {
    Event {
        version: 1,
        at: contract::iso_from_ms(at_ms),
        session_id: "session-test".to_owned(),
        level: Level::Info,
        area,
        event: "electron-ready".to_owned(),
        operation_id: None,
        duration_ms: None,
        outcome: Some(Outcome::Started),
        code: None,
        fields: None,
    }
}

fn health(target: &Path) -> DiagnosticHealth {
    DiagnosticHealth::open(HealthOptions::new(target, Arc::new(SystemClock::new())))
}

fn health_with_faults(target: &Path, faults: Arc<dyn HealthFaults>) -> DiagnosticHealth {
    DiagnosticHealth::open(HealthOptions::new(target, Arc::new(SystemClock::new())).faults(faults))
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).expect("the file exists").permissions().mode() & 0o777
}

const DAY: &str = "2026-08-27T12:00:00.000Z";

/// ts: health normalization is content-free and keeps only 90 valid days
#[test]
fn health_normalization_is_content_free_and_keeps_only_90_valid_days() {
    let mut days = Vec::new();
    let january_first = at("2026-01-01T00:00:00.000Z");
    for index in 0..100 {
        days.push(json!({
            "date": contract::iso_from_ms(january_first + index * 86_400_000)[..10].to_owned(),
            "counts": [
                { "area": "renderer", "failed": 1, "privateMessage": "must disappear" },
                { "area": "not-an-area", "failed": 100 }
            ],
        }));
    }
    let normalized = normalize_diagnostic_health(&json!({
        "version": 1,
        "privatePrompt": "must disappear",
        "days": days,
    }));
    let kept = normalized.get("days").and_then(Value::as_array).expect("days");
    assert_eq!(kept.len(), MAX_DIAGNOSTIC_HEALTH_DAYS);
    let text = aiden_json::to_string(&normalized);
    for needle in ["privatePrompt", "privateMessage", "must disappear", "not-an-area"] {
        assert!(!text.contains(needle), "{needle} survived: {text}");
    }
}

/// ts: health records closed outcomes and persists owner-only data
#[test]
fn health_records_closed_outcomes_and_persists_owner_only_data() {
    let root = TempRoot::new();
    let target = root.path().join("diagnostic-health.json");
    let health = health(&target);
    let now = at(DAY);
    health.record_event(&started(now, Area::App));
    health.record_event(&failure(now, Area::Renderer, Level::Error));
    assert!(health.flush(None));
    #[cfg(unix)]
    assert_eq!(mode(&target), 0o600);
    assert_eq!(
        health.snapshot().get("days").and_then(Value::as_array).and_then(|days| days[0].get("counts")),
        Some(&json!([
            { "area": "app", "started": 1, "completed": 0, "degraded": 0, "failed": 0, "cancelled": 0, "timedOut": 0, "success2xx": 0, "clientError4xx": 0, "serverError5xx": 0, "slow": 0 },
            { "area": "renderer", "started": 0, "completed": 0, "degraded": 0, "failed": 1, "cancelled": 0, "timedOut": 0, "success2xx": 0, "clientError4xx": 0, "serverError5xx": 0, "slow": 0 }
        ]))
    );
    health.delete().expect("the delete succeeds");
    assert!(!target.exists());
}

/// ts: corrupt health state fails closed to an empty database
#[test]
fn corrupt_health_state_fails_closed_to_an_empty_database() {
    let root = TempRoot::new();
    let target = root.path().join("diagnostic-health.json");
    std::fs::write(&target, "not-json").unwrap();
    let health = health(&target);
    assert_eq!(health.snapshot(), json!({ "version": 1, "days": [] }));
}

/// ts: 0-byte or corrupt regular health file recovers without locking out future writes or deletion
#[test]
fn an_empty_or_corrupt_health_file_recovers_without_locking_out_writes_or_deletion() {
    for damaged in [&b""[..], b"not-json", b"\xff\xfe"] {
        let root = TempRoot::new();
        let target = root.path().join("diagnostic-health.json");
        std::fs::write(&target, damaged).unwrap();
        let health = health(&target);
        assert!(!health.persistence_failed());
        assert_eq!(health.snapshot(), json!({ "version": 1, "days": [] }));
        health.record_event(&failure(at(DAY), Area::App, Level::Error));
        assert!(health.flush(None));
        let saved = aiden_json::parse(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(saved, health.snapshot());
        assert_eq!(saved.get("days").and_then(Value::as_array).map(Vec::len), Some(1));
        health.delete().expect("the delete succeeds");
        assert!(!target.exists());
    }
}

/// `recordRemoteRequestHealth` (no TS test of its own): statuses and slow requests land on the
/// remote area of the event's day, never a message.
#[test]
fn remote_request_health_counts_status_classes_and_slow_requests() {
    let root = TempRoot::new();
    let target = root.path().join("diagnostic-health.json");
    let health = self::health(&target);
    let now = at(DAY);
    health.record_remote_request_health(204.0, 10.0, now);
    health.record_remote_request_health(404.0, 2_500.0, now);
    health.record_remote_request_health(503.0, 1_000.0, now);
    let counts = health
        .snapshot()
        .get("days")
        .and_then(Value::as_array)
        .and_then(|days| days[0].get("counts"))
        .and_then(Value::as_array)
        .and_then(|counts| counts.first().cloned())
        .expect("a remote count");
    assert_eq!(counts.get("area").and_then(Value::as_str), Some("remote"));
    assert_eq!(counts.get("success2xx"), Some(&Value::from(1)));
    assert_eq!(counts.get("clientError4xx"), Some(&Value::from(1)));
    assert_eq!(counts.get("serverError5xx"), Some(&Value::from(1)));
    assert_eq!(counts.get("slow"), Some(&Value::from(1)));
}

// ---------------------------------------------------------------------------------------------
// Fault seams (the TS tests' mocked `fs.rename` / `fs.rm`)

struct Gate {
    open: Mutex<bool>,
    reached: Mutex<bool>,
    opened: Condvar,
    touched: Condvar,
}

impl Gate {
    fn new() -> Self {
        Self { open: Mutex::new(false), reached: Mutex::new(false), opened: Condvar::new(), touched: Condvar::new() }
    }

    fn reach(&self) {
        *self.reached.lock().unwrap() = true;
        self.touched.notify_all();
    }

    fn wait_reached(&self) {
        let mut reached = self.reached.lock().unwrap();
        while !*reached {
            reached = self.touched.wait(reached).unwrap();
        }
    }

    fn wait_open(&self) {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }
}

struct HoldFirstRename {
    gate: Gate,
    renames: Mutex<usize>,
}

impl HoldFirstRename {
    fn new() -> Self {
        Self { gate: Gate::new(), renames: Mutex::new(0) }
    }
}

impl HealthFaults for HoldFirstRename {
    fn before_rename(&self, _target: &Path) {
        let mut renames = self.renames.lock().unwrap();
        *renames += 1;
        let first = *renames == 1;
        drop(renames);
        if first {
            self.gate.reach();
            self.gate.wait_open();
        }
    }
}

struct HoldFirstRemove {
    gate: Gate,
    removals: Mutex<usize>,
}

impl HoldFirstRemove {
    fn new() -> Self {
        Self { gate: Gate::new(), removals: Mutex::new(0) }
    }
}

impl HealthFaults for HoldFirstRemove {
    fn before_remove(&self, _path: &Path) -> std::io::Result<()> {
        let mut removals = self.removals.lock().unwrap();
        *removals += 1;
        let first = *removals == 1;
        drop(removals);
        if first {
            self.gate.reach();
            self.gate.wait_open();
        }
        Ok(())
    }
}

struct FailFirstRemove {
    first: Mutex<bool>,
}

impl HealthFaults for FailFirstRemove {
    fn before_remove(&self, _path: &Path) -> std::io::Result<()> {
        let mut first = self.first.lock().unwrap();
        if *first {
            *first = false;
            return Err(std::io::Error::from_raw_os_error(13));
        }
        Ok(())
    }
}

/// ts: deletion separates fresh health counts from an in-flight pre-delete snapshot
#[test]
fn deletion_separates_fresh_health_counts_from_an_in_flight_pre_delete_snapshot() {
    let root = TempRoot::new();
    let target = root.path().join("diagnostic-health.json");
    let hold = Arc::new(HoldFirstRename::new());
    let health = health_with_faults(&target, Arc::clone(&hold) as Arc<dyn HealthFaults>);
    let now = at("2026-09-19T12:00:00.000Z");
    let failure = failure(now, Area::Renderer, Level::Error);
    health.record_event(&failure);
    health.record_event(&failure);

    let flushing = health.clone();
    let before = std::thread::spawn(move || flushing.flush(None));
    hold.gate.wait_reached();

    // `deleteDiagnosticHealth()` reserves its barrier synchronously (before its first await).
    let deletion = health.begin_delete();
    health.record_event(&failure);
    let fresh = health.snapshot();
    let flushing = health.clone();
    let after = std::thread::spawn(move || flushing.flush(None));
    hold.gate.open();

    assert!(before.join().expect("the first flush thread"));
    assert!(deletion.wait().is_ok());
    assert!(after.join().expect("the second flush thread"));

    let written = aiden_json::parse(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(
        written
            .get("days")
            .and_then(Value::as_array)
            .and_then(|days| days[0].get("counts"))
            .and_then(Value::as_array)
            .and_then(|counts| counts[0].get("failed")),
        Some(&Value::from(1)),
        "a later flush must not resurrect the two deleted failures"
    );
    assert_eq!(
        fresh
            .get("days")
            .and_then(Value::as_array)
            .and_then(|days| days[0].get("counts"))
            .and_then(Value::as_array)
            .and_then(|counts| counts[0].get("failed")),
        Some(&Value::from(1))
    );
    assert_eq!(health.snapshot(), fresh);
    assert_eq!(written, fresh);
    #[cfg(unix)]
    assert_eq!(mode(&target), 0o600);
    assert!(!health.persistence_failed());
    health.delete().expect("the final delete succeeds");
}

/// ts: back-to-back deletions discard only health history admitted before each barrier
#[test]
fn back_to_back_deletions_discard_only_health_history_admitted_before_each_barrier() {
    let root = TempRoot::new();
    let target = root.path().join("diagnostic-health.json");
    let health = health(&target);
    let failure = failure(SystemClock::new().now_ms(), Area::App, Level::Error);
    // TS starts each flush and deletion without awaiting it: every barrier is placed in order on
    // this thread. A zero-timeout flush enqueues its snapshot and returns at once.
    health.record_event(&failure);
    health.flush(Some(Duration::ZERO));
    let first_delete = health.begin_delete();
    health.record_event(&failure);
    health.flush(Some(Duration::ZERO));
    let second_delete = health.begin_delete();
    assert!(first_delete.wait().is_ok());
    assert!(second_delete.wait().is_ok());
    assert!(health.flush(None));
    assert_eq!(health.snapshot(), json!({ "version": 1, "days": [] }));
    assert!(!target.exists());

    health.record_event(&failure);
    assert!(health.flush(None));
    assert_eq!(
        aiden_json::parse(&std::fs::read_to_string(&target).unwrap())
            .unwrap()
            .get("days")
            .and_then(Value::as_array)
            .and_then(|days| days[0].get("counts"))
            .and_then(Value::as_array)
            .and_then(|counts| counts[0].get("failed")),
        Some(&Value::from(1))
    );
    health.delete().expect("cleanup");
}

/// ts: bounded health flush includes an in-flight deletion barrier
#[test]
fn bounded_health_flush_includes_an_in_flight_deletion_barrier() {
    let root = TempRoot::new();
    let target = root.path().join("diagnostic-health.json");
    let hold = Arc::new(HoldFirstRemove::new());
    let health = health_with_faults(&target, Arc::clone(&hold) as Arc<dyn HealthFaults>);
    let deletion = health.begin_delete();
    hold.gate.wait_reached();
    assert!(!health.flush(Some(Duration::ZERO)));
    hold.gate.open();
    assert!(deletion.wait().is_ok());
    assert!(health.flush(None));
}

/// ts: a failed health deletion rejects without poisoning later persistence
#[test]
fn a_failed_health_deletion_rejects_without_poisoning_later_persistence() {
    let root = TempRoot::new();
    let target = root.path().join("diagnostic-health.json");
    let health = health_with_faults(&target, Arc::new(FailFirstRemove { first: Mutex::new(true) }));
    let failure = failure(SystemClock::new().now_ms(), Area::App, Level::Error);
    health.record_event(&failure);
    health.record_event(&failure);
    assert!(health.flush(None));
    assert!(health.delete().is_err());
    assert!(health.persistence_failed());
    assert_eq!(health.snapshot(), json!({ "version": 1, "days": [] }));

    health.record_event(&failure);
    assert!(health.flush(None));
    assert_eq!(
        aiden_json::parse(&std::fs::read_to_string(&target).unwrap())
            .unwrap()
            .get("days")
            .and_then(Value::as_array)
            .and_then(|days| days[0].get("counts"))
            .and_then(Value::as_array)
            .and_then(|counts| counts[0].get("failed")),
        Some(&Value::from(1))
    );
    health.delete().expect("a later delete succeeds");
    assert!(!target.exists());
}

/// ts: health persistence rejects symlinked roots and predictable temporary symlinks
#[test]
fn health_persistence_rejects_symlinked_roots_and_predictable_temporary_symlinks() {
    let root = TempRoot::new();
    let outside = root.path().join("outside");
    let linked = root.path().join("logs");
    std::fs::create_dir_all(&outside).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &linked).unwrap();
    let broken = health(&linked.join("diagnostic-health.json"));
    assert!(broken.persistence_failed());
    assert!(!outside.join("diagnostic-health.json").exists());

    let safe_root = root.path().join("safe");
    std::fs::create_dir_all(&safe_root).unwrap();
    let target = safe_root.join("diagnostic-health.json");
    let victim = root.path().join("victim");
    std::fs::write(&victim, "keep").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(&victim, target.with_file_name("diagnostic-health.json.tmp")).unwrap();
    }
    let safe = self::health(&target);
    safe.record_event(&failure(SystemClock::new().now_ms(), Area::App, Level::Error));
    assert!(safe.flush(None));
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
    #[cfg(unix)]
    assert_eq!(mode(&victim), 0o644);
}

/// `writeDiagnosticEvent` / `writeFatalLine` call `recordDiagnosticHealth` (no TS case of its own):
/// the journal feeds the health store only for events its write mode admits, and the journal's one
/// observer stays free for analytics.
#[test]
fn the_journal_counts_only_admitted_events_and_leaves_its_observer_free() {
    use aiden_analytics::diagnostic_contract::EventInput;
    use aiden_analytics::diagnostic_journal::{Journal, JournalOptions, JournalProfile, WriteMode};
    use aiden_core::FakeClock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = TempRoot::new();
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(at(DAY)));
    let health =
        DiagnosticHealth::open(HealthOptions::new(root.path().join("diagnostic-health.json"), Arc::clone(&clock)));
    let journal = Journal::open(
        JournalOptions::new(root.path().join("aiden.log"), JournalProfile::Production, clock)
            .write_mode(WriteMode::FatalOnly),
    );
    journal.record_health(Some(health.clone()));
    let observed = Arc::new(AtomicUsize::new(0));
    {
        let observed = Arc::clone(&observed);
        journal.observe(Some(Arc::new(move |_, _| {
            observed.fetch_add(1, Ordering::SeqCst);
        })));
    }
    journal.write_event(EventInput::new(Level::Error, Area::Renderer, "renderer-failed").outcome(Outcome::Failed));
    journal.write_event_sync(EventInput::new(Level::Fatal, Area::App, "app-failed").outcome(Outcome::Failed));
    assert!(journal.flush(None));
    assert_eq!(observed.load(Ordering::SeqCst), 2, "the observer still sees every event");
    let counts = health.snapshot();
    let counts = counts
        .get("days")
        .and_then(Value::as_array)
        .and_then(|days| days[0].get("counts"))
        .and_then(Value::as_array)
        .cloned()
        .expect("one day");
    assert_eq!(counts.len(), 1, "the fatal-only journal dropped the renderer failure: {counts:?}");
    assert_eq!(counts[0].get("area").and_then(Value::as_str), Some("app"));
    assert_eq!(counts[0].get("failed"), Some(&Value::from(1)));
}

/// The writer thread ends with the last clone: a closed app leaves none behind.
#[test]
fn the_last_clone_stops_the_writer() {
    struct Watched {
        _alive: Arc<()>,
    }
    impl HealthFaults for Watched {}

    let root = TempRoot::new();
    let alive = Arc::new(());
    let health = health_with_faults(
        &root.path().join("diagnostic-health.json"),
        Arc::new(Watched { _alive: Arc::clone(&alive) }),
    );
    let clone = health.clone();
    drop(health);
    assert_eq!(Arc::strong_count(&alive), 2, "a clone is still in use");
    drop(clone);
    // Dropping the last clone joins the writer, which held the other reference to the state.
    assert_eq!(Arc::strong_count(&alive), 1, "the writer thread is gone");
}
