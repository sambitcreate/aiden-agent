//! port-of: main/services/diagnostic-journal.test.ts
//!
//! The journal is an owned object in Rust (one per test, one in the app) rather than the TS
//! module's globals, and the tests' `context.mock.method` fault injection is a
//! [`JournalFaults`] seam. One TS assertion is structural rather than behavioural: its last test
//! also greps `diagnostic-journal.ts` for `await` inside `pruneFatalRetentionSync`, which is a
//! property of Rust's synchronous `fn prune_fatal_retention_sync` and is not re-grepped here.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use aiden_analytics::diagnostic_contract::{Area, DiagnosticError, EventInput, Level, Outcome, fields};
use aiden_analytics::diagnostic_journal::{
    EventDetail, Journal, JournalFaults, JournalOptions, JournalProfile, LegacyValue, MAX_DIAGNOSTIC_LOG_AGE_MS,
    MAX_DIAGNOSTIC_LOG_BYTES, MAX_DIAGNOSTIC_LOG_FILES, WriteMode,
};
use aiden_core::FakeClock;
use aiden_json::Value;
use aiden_testkit::TempRoot;

const NOW: i64 = 1_793_350_800_000;

struct Ctx {
    journal: Journal,
    dir: PathBuf,
    target: PathBuf,
    clock: FakeClock,
    _root: TempRoot,
}

fn ctx_for(profile: JournalProfile, now: i64, session: &str, faults: Option<Arc<dyn JournalFaults>>) -> Ctx {
    let root = TempRoot::new();
    let dir = root.path().join("logs");
    let target = dir.join(if profile == JournalProfile::Development { "aiden-dev.log" } else { "aiden.log" });
    let clock = FakeClock::new(now);
    let mut options = JournalOptions::new(&target, profile, Arc::new(clock.clone())).session_id(session);
    if let Some(faults) = faults {
        options = options.faults(faults);
    }
    let journal = Journal::open(options);
    Ctx { journal, dir, target, clock, _root: root }
}

fn context(profile: JournalProfile) -> Ctx {
    ctx_for(profile, NOW, "session-test", None)
}

fn reinit(ctx: &Ctx, session: &str) {
    ctx.journal.init(
        JournalOptions::new(&ctx.target, ctx.journal.profile().unwrap(), Arc::new(ctx.clock.clone()))
            .session_id(session),
    );
}

fn flush(ctx: &Ctx) {
    assert!(ctx.journal.flush(None), "the journal flushed");
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{} could not be read: {error}", path.display()))
}

fn records(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| aiden_json::parse(line).unwrap_or_else(|error| panic!("{line:?} is not JSON: {error}")))
        .collect()
}

fn write_private(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    options.open(path).unwrap().write_all(contents.as_bytes()).unwrap();
}

fn append_private(path: &Path, contents: &str) {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    options.open(path).unwrap().write_all(contents.as_bytes()).unwrap();
}

fn set_mtime(path: &Path, ms: i64) {
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    let secs = u64::try_from(ms.div_euclid(1_000)).unwrap();
    let nanos = u32::try_from(ms.rem_euclid(1_000) * 1_000_000).unwrap();
    let time = UNIX_EPOCH + Duration::new(secs, nanos);
    file.set_times(std::fs::FileTimes::new().set_modified(time).set_accessed(time)).unwrap();
}

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

fn warn(journal: &Journal, event: &str, sequence: i64) -> aiden_analytics::diagnostic_contract::Event {
    journal.write_event(
        EventInput::new(Level::Warn, Area::Diagnostics, event).fields(fields([("sequence", Value::from(sequence))])),
    )
}

fn sequence(record: &Value) -> Option<i64> {
    record.get("fields").and_then(|fields| fields.get("sequence")).and_then(Value::as_f64).map(|value| value as i64)
}

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    ready: Condvar,
}

impl Gate {
    fn wait(&self) {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.ready.wait(open).unwrap();
        }
    }

    fn release(&self) {
        *self.open.lock().unwrap() = true;
        self.ready.notify_all();
    }
}

struct HeldRemove {
    target: PathBuf,
    started: Mutex<Option<Sender<()>>>,
    gate: Arc<Gate>,
}

impl JournalFaults for HeldRemove {
    fn before_remove(&self, path: &Path) -> std::io::Result<()> {
        if path == self.target {
            if let Some(started) = self.started.lock().unwrap().take()
                && started.send(()).is_err()
            {}
            self.gate.wait();
        }
        Ok(())
    }
}

struct HeldLstat {
    target: PathBuf,
    started: Mutex<Option<Sender<()>>>,
    gate: Arc<Gate>,
    enabled: AtomicBool,
}

impl JournalFaults for HeldLstat {
    fn before_lstat(&self, path: &Path) -> std::io::Result<()> {
        if self.enabled.load(Ordering::SeqCst) && path == self.target {
            if let Some(started) = self.started.lock().unwrap().take()
                && started.send(()).is_err()
            {}
            self.gate.wait();
        }
        Ok(())
    }
}

struct HeldAppend {
    target: PathBuf,
    started: Mutex<Option<Sender<()>>>,
    gate: Arc<Gate>,
}

impl JournalFaults for HeldAppend {
    fn before_append(&self, path: &Path) -> std::io::Result<()> {
        if path == self.target {
            if let Some(started) = self.started.lock().unwrap().take()
                && started.send(()).is_err()
            {}
            self.gate.wait();
        }
        Ok(())
    }
}

struct HeldMkdir {
    target: PathBuf,
    started: Mutex<Option<Sender<()>>>,
    gate: Arc<Gate>,
}

impl JournalFaults for HeldMkdir {
    fn before_mkdir(&self, path: &Path) -> std::io::Result<()> {
        if path == self.target {
            if let Some(started) = self.started.lock().unwrap().take()
                && started.send(()).is_err()
            {}
            self.gate.wait();
        }
        Ok(())
    }
}

struct FailingRemove {
    target: PathBuf,
    code: i32,
    enabled: AtomicBool,
}

impl JournalFaults for FailingRemove {
    fn before_remove(&self, path: &Path) -> std::io::Result<()> {
        if path == self.target && self.enabled.load(Ordering::SeqCst) {
            return Err(std::io::Error::from_raw_os_error(self.code));
        }
        Ok(())
    }
}

fn held_remove(target: &Path) -> (Arc<dyn JournalFaults>, std::sync::mpsc::Receiver<()>, Arc<Gate>) {
    let (sender, receiver) = std::sync::mpsc::channel();
    let gate = Arc::new(Gate::default());
    let faults =
        Arc::new(HeldRemove { target: target.to_path_buf(), started: Mutex::new(Some(sender)), gate: gate.clone() });
    (faults, receiver, gate)
}

fn held_lstat(target: &Path) -> (Arc<HeldLstat>, std::sync::mpsc::Receiver<()>, Arc<Gate>) {
    let (sender, receiver) = std::sync::mpsc::channel();
    let gate = Arc::new(Gate::default());
    let faults = Arc::new(HeldLstat {
        target: target.to_path_buf(),
        started: Mutex::new(Some(sender)),
        gate: gate.clone(),
        enabled: AtomicBool::new(false),
    });
    (faults, receiver, gate)
}

fn held_append(target: &Path) -> (Arc<dyn JournalFaults>, std::sync::mpsc::Receiver<()>, Arc<Gate>) {
    let (sender, receiver) = std::sync::mpsc::channel();
    let gate = Arc::new(Gate::default());
    let faults =
        Arc::new(HeldAppend { target: target.to_path_buf(), started: Mutex::new(Some(sender)), gate: gate.clone() });
    (faults, receiver, gate)
}

fn held_mkdir(target: &Path) -> (Arc<dyn JournalFaults>, std::sync::mpsc::Receiver<()>, Arc<Gate>) {
    let (sender, receiver) = std::sync::mpsc::channel();
    let gate = Arc::new(Gate::default());
    let faults =
        Arc::new(HeldMkdir { target: target.to_path_buf(), started: Mutex::new(Some(sender)), gate: gate.clone() });
    (faults, receiver, gate)
}

/// ts: production legacy adapter omits arbitrary messages and secrets
#[test]
fn production_legacy_adapter_omits_arbitrary_messages_and_secrets() {
    let ctx = context(JournalProfile::Production);
    ctx.journal.write_legacy(
        Level::Error,
        "providers",
        &[
            LegacyValue::text("provider failed Authorization: Bearer live-secret at /workspace/private/file.ts"),
            LegacyValue::Error(DiagnosticError::named("Error")),
        ],
        false,
    );
    flush(&ctx);
    let contents = read(&ctx.target);
    for forbidden in ["provider failed", "live-secret", "workspace", "private", "raw provider response"] {
        assert!(!contents.contains(forbidden), "{forbidden:?} leaked: {contents}");
    }
    let record = records(&contents)
        .into_iter()
        .find(|record| record.get("event").and_then(Value::as_str) == Some("providers-failed"))
        .expect("a providers-failed record");
    let mut keys: Vec<&str> = record
        .get("fields")
        .and_then(Value::as_object)
        .map(|fields| fields.keys().map(String::as_str).collect())
        .unwrap_or_default();
    keys.sort_unstable();
    assert_eq!(keys, ["errorType", "fingerprint"]);
}

/// ts: production Bot failures keep their class and a distinct fingerprint without message text
#[test]
fn production_bot_failures_keep_their_class_and_a_distinct_fingerprint_without_message_text() {
    let ctx = context(JournalProfile::Production);
    ctx.journal.write_legacy(
        Level::Warn,
        "bots",
        &[
            LegacyValue::text("Bot creation failed."),
            LegacyValue::Error(DiagnosticError::named("BotRuntimeInventoryLeaseInvalidError")),
        ],
        false,
    );
    ctx.journal.write_legacy(
        Level::Warn,
        "bots",
        &[
            LegacyValue::text("Bot turn admission failed."),
            LegacyValue::Error(DiagnosticError::named("BotCapabilityUnavailableError")),
        ],
        false,
    );
    flush(&ctx);
    let contents = read(&ctx.target);
    for forbidden in ["creation failed", "admission failed", "acme-private", "capabilities changed"] {
        assert!(!contents.contains(forbidden), "{forbidden:?} leaked: {contents}");
    }
    let errors: Vec<Option<String>> = records(&contents)
        .iter()
        .filter(|record| record.get("area").and_then(Value::as_str) == Some("bots"))
        .map(|record| {
            record.get("fields").and_then(|fields| fields.get("errorType")).and_then(Value::as_str).map(str::to_owned)
        })
        .collect();
    assert_eq!(
        errors,
        [Some("BotRuntimeInventoryLeaseInvalidError".to_owned()), Some("BotCapabilityUnavailableError".to_owned())]
    );
    let fingerprints: Vec<String> = records(&contents)
        .iter()
        .filter(|record| record.get("area").and_then(Value::as_str) == Some("bots"))
        .filter_map(|record| {
            record.get("fields").and_then(|fields| fields.get("fingerprint")).and_then(Value::as_str).map(str::to_owned)
        })
        .collect();
    assert_eq!(fingerprints.len(), 2);
    assert_ne!(fingerprints[0], fingerprints[1]);
}

/// ts: production journal strips development-only fields from typed callers
#[test]
fn production_journal_strips_development_only_fields_from_typed_callers() {
    let ctx = context(JournalProfile::Production);
    let event = ctx.journal.write_event(
        EventInput::new(Level::Error, Area::Providers, "provider-failed").outcome(Outcome::Failed).fields(fields([
            ("legacyScope", Value::from("providers")),
            ("message", Value::from("Authorization: Bearer raw-secret at /private/workspace/file.ts")),
            ("errorType", Value::from("TypeError")),
        ])),
    );
    flush(&ctx);
    let fields = event.fields.as_ref().expect("the projected fields");
    assert_eq!(fields.len(), 1);
    assert_eq!(fields.get("errorType").and_then(Value::as_str), Some("TypeError"));
    let contents = read(&ctx.target);
    for forbidden in ["legacyScope", "message", "raw-secret", "workspace"] {
        assert!(!contents.contains(forbidden), "{forbidden:?} leaked: {contents}");
    }
}

/// ts: legacy logging safely classifies cancellation and ignores hostile proxy errors
#[test]
fn legacy_logging_safely_classifies_cancellation_and_ignores_hostile_proxy_errors() {
    for profile in [JournalProfile::Production, JournalProfile::Development] {
        let ctx = context(profile);
        for values in [&[LegacyValue::Hostile][..], &[LegacyValue::Hostile][..], &[LegacyValue::Hostile][..]] {
            let _ = ctx.journal.write_legacy(Level::Error, "pi", values, false);
        }
        let event = ctx.journal.write_legacy(
            Level::Error,
            "pi",
            &[LegacyValue::Exception(DiagnosticError::named("AbortError"))],
            false,
        );
        assert_eq!(event.code, Some("cancelled"));
        assert_eq!(event.outcome, Some(Outcome::Cancelled));
        assert_eq!(ctx.journal.write_legacy(Level::Warn, "pi", &[LegacyValue::Other], false).code, None);
        assert_eq!(ctx.journal.write_legacy(Level::Warn, "pi", &[LegacyValue::Other], false).code, None);
    }
}

/// ts: production legacy adapter retains structural SDK causes without serializing envelopes
#[test]
fn production_legacy_adapter_retains_structural_sdk_causes_without_serializing_envelopes() {
    let ctx = context(JournalProfile::Production);
    let cause = DiagnosticError::default().with_code("ECONNREFUSED").with_status(503);
    let event = ctx.journal.write_legacy(
        Level::Warn,
        "mcp",
        &[
            LegacyValue::text("Skipping private server"),
            LegacyValue::Structural(DiagnosticError::structural(Some(cause))),
        ],
        false,
    );
    assert_eq!(event.event, "mcp-degraded");
    assert_eq!(event.code, Some("network-failed"));
    assert_eq!(event.field("causeCode").and_then(Value::as_str), Some("network-failed"));
    assert_eq!(event.field("httpStatus").and_then(Value::as_f64), Some(503.0));
    flush(&ctx);
    assert!(!read(&ctx.target).contains("private-"));
}

/// ts: journal enforces owner-only modes
#[test]
fn journal_enforces_owner_only_modes() {
    let ctx = context(JournalProfile::Production);
    flush(&ctx);
    assert_eq!(mode(&ctx.dir), 0o700);
    assert_eq!(mode(&ctx.target), 0o600);
}

/// ts: rollback mode preserves fatal tombstones while disabling general writes
#[test]
fn rollback_mode_preserves_fatal_tombstones_while_disabling_general_writes() {
    let root = TempRoot::new();
    let dir = root.path().join("rollback");
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("aiden.log");
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Production, Arc::new(clock))
            .session_id("session-rollback")
            .write_mode(WriteMode::FatalOnly),
    );
    journal.write_event(EventInput::new(Level::Error, Area::App, "app-failed").outcome(Outcome::Failed));
    journal
        .write_event_sync(EventInput::new(Level::Fatal, Area::App, "bootstrap-import-failed").outcome(Outcome::Failed));
    assert!(journal.flush(None));
    let contents = read(&dir.join("aiden-fatal.log"));
    assert!(!contents.contains("app-failed"));
    assert!(contents.contains("bootstrap-import-failed"));
}

/// ts: active writes rotate before the cap and remove stale artifacts
#[test]
fn active_writes_rotate_before_the_cap_and_remove_stale_artifacts() {
    let ctx = context(JournalProfile::Production);
    flush(&ctx);
    write_private(&PathBuf::from(format!("{}.4", ctx.target.display())), "stale");
    write_private(&PathBuf::from(format!("{}.tmp", ctx.target.display())), "stale");
    reinit(&ctx, "session-rotate");
    flush(&ctx);
    let current_bytes = std::fs::metadata(&ctx.target).unwrap().len();
    append_private(&ctx.target, &"x".repeat(usize::try_from(MAX_DIAGNOSTIC_LOG_BYTES - current_bytes - 64).unwrap()));
    warn(&ctx.journal, "rotation-fixture", 1);
    flush(&ctx);
    let files = ctx.journal.list_files().unwrap();
    assert!(files.len() >= 3 && files.len() <= MAX_DIAGNOSTIC_LOG_FILES + 1, "{files:?}");
    for file in &files {
        assert!(std::fs::metadata(file).unwrap().len() <= MAX_DIAGNOSTIC_LOG_BYTES);
        assert_eq!(mode(file), 0o600);
    }
    assert!(!PathBuf::from(format!("{}.4", ctx.target.display())).exists());
    assert!(!PathBuf::from(format!("{}.tmp", ctx.target.display())).exists());
}

/// ts: expired rotations are pruned on the next append
#[test]
fn expired_rotations_are_pruned_on_the_next_append() {
    let current = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-27T12:00:00.000Z").unwrap();
    let ctx = ctx_for(JournalProfile::Production, current, "session-retention", None);
    flush(&ctx);
    let old_rotation = PathBuf::from(format!("{}.1", ctx.target.display()));
    write_private(&old_rotation, "old");
    set_mtime(&old_rotation, current - MAX_DIAGNOSTIC_LOG_AGE_MS - 1_000);
    reinit(&ctx, "session-retention");
    warn(&ctx.journal, "retention-check", 1);
    flush(&ctx);
    assert!(!PathBuf::from(format!("{}.2", ctx.target.display())).exists());
}

/// ts: a retained rotation is pruned on the first append after it expires mid-session
#[test]
fn a_retained_rotation_is_pruned_on_the_first_append_after_it_expires_mid_session() {
    let mut current = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-01T00:00:00.000Z").unwrap();
    let ctx = ctx_for(JournalProfile::Production, current, "session-live-retention", None);
    // TS writes this fixture before any journal owns the directory; settle the opening append's
    // retention prune first so it cannot read the rotation half-written and remove it.
    flush(&ctx);
    let rotation = PathBuf::from(format!("{}.1", ctx.target.display()));
    write_private(
        &rotation,
        &format!(
            "{}\n",
            aiden_json::to_string(&Value::Object(fields([
                ("version", Value::from(1)),
                ("at", Value::from(aiden_analytics::diagnostic_contract::iso_from_ms(current)))
            ])))
        ),
    );
    set_mtime(&rotation, current);
    reinit(&ctx, "session-live-retention");
    warn(&ctx.journal, "retention-check", 1);
    flush(&ctx);

    current += MAX_DIAGNOSTIC_LOG_AGE_MS - 60_000;
    ctx.clock.set_now_ms(current);
    warn(&ctx.journal, "retention-check", 2);
    flush(&ctx);
    assert!(rotation.exists());

    current += 120_000;
    ctx.clock.set_now_ms(current);
    warn(&ctx.journal, "retention-check", 3);
    flush(&ctx);
    assert!(!rotation.exists());
}

/// ts: a burst of lines lands complete and in order
#[test]
fn a_burst_of_lines_lands_complete_and_in_order() {
    let ctx = context(JournalProfile::Production);
    flush(&ctx);
    for index in 0..200 {
        warn(&ctx.journal, "backpressure-fixture", index);
        if index % 50 == 0 {
            std::thread::yield_now();
        }
    }
    flush(&ctx);
    let sequences: Vec<i64> = records(&read(&ctx.target))
        .iter()
        .filter(|record| record.get("event").and_then(Value::as_str) == Some("backpressure-fixture"))
        .filter_map(sequence)
        .collect();
    assert_eq!(sequences, (0..200).collect::<Vec<_>>());
    assert_eq!(ctx.journal.status().pending_writes, 0);
}

/// ts: a batch that crosses the size cap rotates without splitting or losing lines
#[test]
fn a_batch_that_crosses_the_size_cap_rotates_without_splitting_or_losing_lines() {
    let ctx = context(JournalProfile::Production);
    flush(&ctx);
    let current_bytes = std::fs::metadata(&ctx.target).unwrap().len();
    append_private(
        &ctx.target,
        &format!("{}\n", "x".repeat(usize::try_from(MAX_DIAGNOSTIC_LOG_BYTES - current_bytes - 2_000).unwrap())),
    );
    for index in 0..100 {
        warn(&ctx.journal, "rotation-fixture", index);
    }
    flush(&ctx);
    let mut sequences = Vec::new();
    for file in [PathBuf::from(format!("{}.1", ctx.target.display())), ctx.target.clone()] {
        assert!(std::fs::metadata(&file).unwrap().len() <= MAX_DIAGNOSTIC_LOG_BYTES);
        for line in read(&file).split('\n') {
            if !line.starts_with('{') {
                continue;
            }
            let record = aiden_json::parse(line).unwrap();
            if record.get("event").and_then(Value::as_str) == Some("rotation-fixture") {
                sequences.push(sequence(&record).unwrap());
            }
        }
    }
    assert_eq!(sequences, (0..100).collect::<Vec<_>>());
}

/// ts: a log directory removed mid-session is recreated owner-only on the next append
#[test]
fn a_log_directory_removed_mid_session_is_recreated_owner_only_on_the_next_append() {
    let ctx = context(JournalProfile::Production);
    flush(&ctx);
    std::fs::remove_dir_all(&ctx.dir).unwrap();
    warn(&ctx.journal, "retention-check", 9);
    flush(&ctx);
    assert!(read(&ctx.target).contains("\"sequence\":9"));
    assert_eq!(mode(&ctx.dir), 0o700);
    assert_eq!(mode(&ctx.target), 0o600);
    assert!(!ctx.journal.status().write_failed);
}

/// ts: a log directory swapped for a symlink mid-session is not written through
#[test]
fn a_log_directory_swapped_for_a_symlink_mid_session_is_not_written_through() {
    let root = TempRoot::new();
    let outside = root.path().join("outside");
    let logs = root.path().join("logs");
    std::fs::create_dir_all(&outside).unwrap();
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(logs.join("aiden.log"), JournalProfile::Production, Arc::new(clock))
            .session_id("session-root-swap"),
    );
    warn(&journal, "retention-check", 1);
    assert!(journal.flush(None));
    assert!(!journal.status().write_failed);

    std::fs::rename(&logs, root.path().join("logs-moved")).unwrap();
    std::os::unix::fs::symlink(&outside, &logs).unwrap();
    warn(&journal, "retention-check", 2);
    assert!(journal.flush(None));

    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    assert!(journal.status().write_failed);
}

/// ts: lines lost to a failed append are reported as dropped
#[test]
fn lines_lost_to_a_failed_append_are_reported_as_dropped() {
    let ctx = context(JournalProfile::Production);
    flush(&ctx);
    std::fs::hard_link(&ctx.target, ctx.dir.join("second-link")).unwrap();
    for index in 0..3 {
        warn(&ctx.journal, "backpressure-fixture", index);
    }
    flush(&ctx);
    let status = ctx.journal.status();
    assert!(status.write_failed);
    assert_eq!(status.dropped_writes, 3);
    assert_eq!(status.pending_writes, 0);
}

/// ts: oversized retained rotations are removed at startup
#[test]
fn oversized_retained_rotations_are_removed_at_startup() {
    let root = TempRoot::new();
    let dir = root.path().join("retained");
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("aiden.log");
    write_private(
        &PathBuf::from(format!("{}.1", target.display())),
        &"x".repeat(usize::try_from(MAX_DIAGNOSTIC_LOG_BYTES + 1).unwrap()),
    );
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Production, Arc::new(clock)).session_id("session-retained-size"),
    );
    assert!(journal.flush(None));
    assert!(!PathBuf::from(format!("{}.1", target.display())).exists());
}

/// ts: an expired active journal is segmented at startup and removed
#[test]
fn an_expired_active_journal_is_segmented_at_startup_and_removed() {
    let current = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-27T12:00:00.000Z").unwrap();
    let root = TempRoot::new();
    let dir = root.path().join("active-age");
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("aiden.log");
    write_private(
        &target,
        &format!(
            "{}\n",
            aiden_json::to_string(&Value::Object(fields([
                ("version", Value::from(1)),
                ("at", Value::from("2025-01-01T00:00:00.000Z"))
            ])))
        ),
    );
    set_mtime(&target, current - MAX_DIAGNOSTIC_LOG_AGE_MS - 1_000);
    let clock = FakeClock::new(current);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Production, Arc::new(clock)).session_id("session-active-age"),
    );
    assert!(journal.flush(None));
    assert!(!read(&target).contains("2025-01-01"));
    assert!(!PathBuf::from(format!("{}.1", target.display())).exists());
}

/// ts: legacy development logs are preserved owner-only but excluded from the structured journal
#[test]
fn legacy_development_logs_are_preserved_owner_only_but_excluded_from_the_structured_journal() {
    let root = TempRoot::new();
    let dir = root.path().join("legacy");
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("aiden-dev.log");
    write_private(&target, "=== Aiden dev session ===\npassword=legacy-secret\n");
    write_private(&dir.join("aiden-dev.prev.log"), "legacy");
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Development, Arc::new(clock)).session_id("session-legacy"),
    );
    assert!(journal.flush(None));
    let contents = read(&target);
    assert!(!contents.contains("legacy-secret"));
    assert!(!contents.contains("Aiden dev session"));
    assert!(!dir.join("aiden-dev.prev.log").exists());
    assert!(read(&dir.join("aiden-dev.legacy.log")).contains("legacy-secret"));
    assert_eq!(mode(&dir.join("aiden-dev.legacy.log")), 0o600);
    assert_eq!(read(&dir.join("aiden-dev.legacy.prev.log")), "legacy");
}

/// ts: active and fatal segments rotate by age without a restart
#[test]
fn active_and_fatal_segments_rotate_by_age_without_a_restart() {
    let mut current = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-01T00:00:00.000Z").unwrap();
    let ctx = ctx_for(JournalProfile::Production, current, "session-live-age", None);
    warn(&ctx.journal, "retention-check", 1);
    ctx.journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(1))])),
    );
    flush(&ctx);
    current += MAX_DIAGNOSTIC_LOG_AGE_MS + 1_000;
    ctx.clock.set_now_ms(current);
    warn(&ctx.journal, "retention-check", 2);
    ctx.journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(2))])),
    );
    flush(&ctx);
    assert!(!read(&ctx.target).contains("\"sequence\":1"));
    assert!(!PathBuf::from(format!("{}.1", ctx.target.display())).exists());
    assert!(!read(&ctx.dir.join("aiden-fatal.log")).contains("\"sequence\":1"));
}

/// ts: fatal retention age survives restarts and expired legacy archives are pruned
#[test]
fn fatal_retention_age_survives_restarts_and_expired_legacy_archives_are_pruned() {
    let mut current = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-01T00:00:00.000Z").unwrap();
    let root = TempRoot::new();
    let dir = root.path().join("restart-age");
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("aiden-dev.log");
    let clock = FakeClock::new(current);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Development, Arc::new(clock.clone()))
            .session_id("session-restart-age"),
    );
    journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(1))])),
    );
    assert!(journal.flush(None));

    current += 6 * 24 * 60 * 60 * 1_000;
    clock.set_now_ms(current);
    journal.init(
        JournalOptions::new(&target, JournalProfile::Development, Arc::new(clock.clone()))
            .session_id("session-restart-age"),
    );
    journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(2))])),
    );
    assert!(journal.flush(None));

    let legacy = dir.join("aiden-dev.legacy.log");
    let legacy_previous = dir.join("aiden-dev.legacy.prev.log");
    write_private(&legacy, "legacy");
    write_private(&legacy_previous, "legacy");
    let expired = current - MAX_DIAGNOSTIC_LOG_AGE_MS - 1_000;
    set_mtime(&legacy, expired);
    set_mtime(&legacy_previous, expired);

    current += 2 * 24 * 60 * 60 * 1_000;
    clock.set_now_ms(current);
    journal.init(
        JournalOptions::new(&target, JournalProfile::Development, Arc::new(clock.clone()))
            .session_id("session-restart-age"),
    );
    assert!(journal.flush(None));
    assert!(!read(&dir.join("aiden-fatal.log")).contains("\"sequence\":1"));
    assert!(!legacy.exists());
    assert!(!legacy_previous.exists());
}

/// ts: a retention sweep cannot erase a synchronous fatal written at its boundary
#[test]
fn a_retention_sweep_cannot_erase_a_synchronous_fatal_written_at_its_boundary() {
    let mut current = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-01T00:00:00.000Z").unwrap();
    let ctx = ctx_for(JournalProfile::Production, current, "session-fatal-sweep", None);
    ctx.journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(1))])),
    );
    flush(&ctx);
    current += MAX_DIAGNOSTIC_LOG_AGE_MS + 1_000;
    ctx.clock.set_now_ms(current);
    let sweep = ctx.journal.prune_retention(current);
    ctx.journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(2))])),
    );
    sweep.wait().unwrap();
    let fatal = read(&ctx.dir.join("aiden-fatal.log"));
    assert!(fatal.contains("\"sequence\":2"));
    assert!(!fatal.contains("\"sequence\":1"));
}

/// ts: a symlinked log root disables the journal
#[test]
fn a_symlinked_log_root_disables_the_journal() {
    let root = TempRoot::new();
    let outside = root.path().join("outside");
    let logs = root.path().join("logs");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, &logs).unwrap();
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(logs.join("aiden.log"), JournalProfile::Production, Arc::new(clock))
            .session_id("session-root-link"),
    );
    journal.write_event(EventInput::new(Level::Error, Area::App, "app-failed"));
    assert!(journal.flush(None));
    assert!(!journal.status().enabled);
    assert!(!outside.join("aiden.log").exists());
}

/// ts: a symlinked journal cannot modify its target
#[test]
fn a_symlinked_journal_cannot_modify_its_target() {
    let root = TempRoot::new();
    let dir = root.path().join("symlink");
    std::fs::create_dir_all(&dir).unwrap();
    let victim = dir.join("victim.txt");
    let target = dir.join("aiden.log");
    write_private(&victim, "keep");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    std::os::unix::fs::symlink(&victim, &target).unwrap();
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Production, Arc::new(clock)).session_id("session-symlink"),
    );
    journal.write_event(EventInput::new(Level::Error, Area::App, "app-failed"));
    assert!(journal.flush(None));
    assert_eq!(read(&victim), "keep");
    assert_eq!(mode(&victim), 0o644);
    assert!(journal.status().write_failed);
}

/// ts: queue overflow is bounded and reported without throwing
#[test]
fn queue_overflow_is_bounded_and_reported_without_throwing() {
    let root = TempRoot::new();
    let dir = root.path().join("overflow");
    let target = dir.join("aiden.log");
    let (faults, started, gate) = held_append(&target);
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Production, Arc::new(clock))
            .session_id("session-overflow")
            .faults(faults),
    );
    started.recv_timeout(Duration::from_secs(5)).expect("the writer reached the held append");
    for index in 0..2_000 {
        warn(&journal, "backpressure-fixture", index);
    }
    assert!(journal.status().dropped_writes > 0);
    gate.release();
    assert!(journal.flush(None));
    assert_eq!(journal.status().pending_writes, 0);
}

/// ts: list and delete are exhaustive without touching neighboring state
#[test]
fn list_and_delete_are_exhaustive_without_touching_neighboring_state() {
    let ctx = context(JournalProfile::Production);
    // In TS the opening append starts before the test's first `await` and lands before the
    // fixture is written; its retention prune removes a rotation with no dated first record, so
    // the fixture must not exist until that append settles.
    flush(&ctx);
    let authoritative = ctx.dir.join("settings.json");
    std::fs::write(&authoritative, "keep").unwrap();
    write_private(&PathBuf::from(format!("{}.1", ctx.target.display())), "{}\n");
    assert_eq!(ctx.journal.list_files().unwrap().len(), 3);
    ctx.journal.delete_files().wait().unwrap();
    let mut listed = ctx.journal.list_files().unwrap();
    listed.sort();
    let mut expected = vec![ctx.target.clone(), ctx.dir.join("aiden-fatal.log")];
    expected.sort();
    assert_eq!(listed, expected);
    assert_eq!(read(&ctx.target), "");
    assert_eq!(read(&authoritative), "keep");
}

/// ts: unusable paths never throw and expose an in-memory failure status
#[test]
fn unusable_paths_never_throw_and_expose_an_in_memory_failure_status() {
    let root = TempRoot::new();
    let dir = root.path().join("failure");
    std::fs::create_dir_all(&dir).unwrap();
    let blocker = dir.join("blocker");
    std::fs::write(&blocker, "file").unwrap();
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(blocker.join("aiden.log"), JournalProfile::Production, Arc::new(clock))
            .session_id("session-failure"),
    );
    journal.write_event(EventInput::new(Level::Error, Area::Diagnostics, "write-failure"));
    assert!(journal.flush(None));
    assert!(journal.status().write_failed);
}

/// ts: flush waits for an in-flight journal deletion
#[test]
fn flush_waits_for_an_in_flight_journal_deletion() {
    let root = TempRoot::new();
    let dir = root.path().join("held-delete");
    let target = dir.join("aiden.log");
    let (faults, started, gate) = held_remove(&target);
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Production, Arc::new(clock))
            .session_id("session-held-delete")
            .faults(faults),
    );
    assert!(journal.flush(None));
    let deletion = journal.delete_files();
    started.recv_timeout(Duration::from_secs(5)).expect("the deletion reached the held remove");
    assert!(!journal.flush(Some(Duration::ZERO)));
    gate.release();
    deletion.wait().unwrap();
    assert!(journal.flush(None));
}

/// ts: journal deletion preserves later accepted writes even when they would rotate old logs
#[test]
fn journal_deletion_preserves_later_accepted_writes_even_when_they_would_rotate_old_logs() {
    let root = TempRoot::new();
    let dir = root.path().join("held-delete-write");
    let target = dir.join("aiden.log");
    let (faults, started, gate) = held_remove(&target);
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Production, Arc::new(clock))
            .session_id("session-held-delete-write")
            .faults(faults),
    );
    assert!(journal.flush(None));
    let current_bytes = std::fs::metadata(&target).unwrap().len();
    append_private(&target, &"x".repeat(usize::try_from(MAX_DIAGNOSTIC_LOG_BYTES - current_bytes - 64).unwrap()));
    let deletion = journal.delete_files();
    started.recv_timeout(Duration::from_secs(5)).expect("the deletion reached the held remove");
    journal.write_event(
        EventInput::new(Level::Warn, Area::Diagnostics, "rotation-fixture")
            .fields(fields([("sequence", Value::from(27))])),
    );
    let _ = journal.flush(Some(Duration::from_millis(100)));
    gate.release();
    deletion.wait().unwrap();
    // `withHeldDeletion` flushes after the deletion settles, before the file is read.
    assert!(journal.flush(None));
    let contents = read(&target);
    assert!(contents.contains("\"sequence\":27"));
    assert!(!contents.contains("session-started"));
    assert!(!contents.contains("xxx"));
    for index in 1..MAX_DIAGNOSTIC_LOG_FILES {
        assert!(!PathBuf::from(format!("{}.{}", target.display(), index)).exists());
    }
    let status = journal.status();
    assert_eq!(status.pending_writes, 0);
    assert!(!status.write_failed);
}

/// ts: snapshots admitted during journal deletion exclude deleted records
#[test]
fn snapshots_admitted_during_journal_deletion_exclude_deleted_records() {
    let root = TempRoot::new();
    let dir = root.path().join("held-delete-snapshot");
    let target = dir.join("aiden.log");
    let (faults, started, gate) = held_remove(&target);
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Production, Arc::new(clock))
            .session_id("session-held-delete-snapshot")
            .faults(faults),
    );
    assert!(journal.flush(None));
    let deletion = journal.delete_files();
    started.recv_timeout(Duration::from_secs(5)).expect("the deletion reached the held remove");
    let snapshot = journal.snapshot_files(&dir.join("snapshot"), NOW);
    gate.release();
    deletion.wait().unwrap();
    for file in snapshot.wait().unwrap() {
        assert_eq!(read(&file), "", "{}", file.display());
    }
}

/// ts: deletion preserves synchronous fatal records accepted after its request
#[test]
fn deletion_preserves_synchronous_fatal_records_accepted_after_its_request() {
    let ctx = context(JournalProfile::Production);
    flush(&ctx);
    ctx.journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(1))])),
    );
    let deletion = ctx.journal.delete_files();
    ctx.journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(2))])),
    );
    deletion.wait().unwrap();
    let contents = read(&ctx.dir.join("aiden-fatal.log"));
    assert!(!contents.contains("\"sequence\":1"));
    assert!(contents.contains("\"sequence\":2"));
}

/// ts: failed journal deletion rejects, reports failure, and leaves the queue usable
#[test]
fn failed_journal_deletion_rejects_reports_failure_and_leaves_the_queue_usable() {
    let root = TempRoot::new();
    let dir = root.path().join("failing-delete");
    let target = dir.join("aiden.log");
    let fault = Arc::new(FailingRemove { target: target.clone(), code: 13, enabled: AtomicBool::new(true) });
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Production, Arc::new(clock))
            .session_id("session-failing-delete")
            .faults(fault.clone()),
    );
    assert!(journal.flush(None));
    let error = journal.delete_files().wait().expect_err("the removal failed");
    assert_eq!(error.kind(), Some(std::io::ErrorKind::PermissionDenied));
    assert!(journal.status().write_failed);
    fault.enabled.store(false, Ordering::SeqCst);
    journal.write_event(
        EventInput::new(Level::Warn, Area::Diagnostics, "retention-check")
            .fields(fields([("sequence", Value::from(27))])),
    );
    assert!(journal.flush(None));
    assert!(read(&target).contains("\"sequence\":27"));
    journal.delete_files().wait().unwrap();
    assert_eq!(read(&target), "");
}

/// ts: successive journal deletions retain only writes admitted after the last request
#[test]
fn successive_journal_deletions_retain_only_writes_admitted_after_the_last_request() {
    let ctx = context(JournalProfile::Production);
    warn(&ctx.journal, "retention-check", 1);
    let first = ctx.journal.delete_files();
    warn(&ctx.journal, "retention-check", 2);
    ctx.journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(2))])),
    );
    let second = ctx.journal.delete_files();
    warn(&ctx.journal, "retention-check", 3);
    ctx.journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(3))])),
    );
    first.wait().unwrap();
    second.wait().unwrap();
    flush(&ctx);
    for file in [ctx.target.clone(), ctx.dir.join("aiden-fatal.log")] {
        let contents = read(&file);
        assert!(contents.contains("\"sequence\":3"), "{}: {contents}", file.display());
        assert!(!contents.contains("\"sequence\":1"));
        assert!(!contents.contains("\"sequence\":2"));
        assert!(!contents.contains("session-started"));
        assert_eq!(mode(&file), 0o600);
    }
}

/// ts: fatal deletion failure is reported without poisoning later journal operations
#[test]
fn fatal_deletion_failure_is_reported_without_poisoning_later_journal_operations() {
    let ctx = context(JournalProfile::Production);
    flush(&ctx);
    let fatal = ctx.dir.join("aiden-fatal.log");
    std::fs::remove_file(&fatal).unwrap();
    std::fs::create_dir(&fatal).unwrap();
    assert!(ctx.journal.delete_files().wait().is_err());
    assert!(ctx.journal.status().write_failed);
    std::fs::remove_dir(&fatal).unwrap();
    ctx.journal.delete_files().wait().unwrap();
    warn(&ctx.journal, "retention-check", 27);
    ctx.journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(27))])),
    );
    flush(&ctx);
    for file in [ctx.target.clone(), fatal] {
        assert!(read(&file).contains("\"sequence\":27"), "{}", file.display());
    }
}

/// ts: a pre-deletion snapshot retains its fatal evidence across a later fatal reset
#[test]
fn a_pre_deletion_snapshot_retains_its_fatal_evidence_across_a_later_fatal_reset() {
    let root = TempRoot::new();
    let dir = root.path().join("pre-delete-snapshot");
    let target = dir.join("aiden.log");
    let destination = dir.join("before-delete");
    let (faults, started, gate) = held_mkdir(&destination);
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Production, Arc::new(clock))
            .session_id("session-pre-delete-snapshot")
            .faults(faults),
    );
    assert!(journal.flush(None));
    journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(1))])),
    );
    let snapshot = journal.snapshot_files(&destination, NOW);
    started.recv_timeout(Duration::from_secs(5)).expect("the snapshot reached the held mkdir");
    let deletion = journal.delete_files();
    journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(2))])),
    );
    gate.release();
    snapshot.wait().unwrap();
    deletion.wait().unwrap();
    let before = read(&destination.join("aiden-fatal.log"));
    assert!(before.contains("\"sequence\":1"));
    assert!(!before.contains("\"sequence\":2"));
    let live = read(&dir.join("aiden-fatal.log"));
    assert!(live.contains("\"sequence\":2"));
    assert!(!live.contains("\"sequence\":1"));
    let after = dir.join("after-delete");
    journal.snapshot_files(&after, NOW).wait().unwrap();
    assert_eq!(read(&after.join("aiden-fatal.log")), live);
}

/// ts: fatal retention finishes before queued general maintenance can cross a deletion
#[test]
fn fatal_retention_finishes_before_queued_general_maintenance_can_cross_a_deletion() {
    let mut current = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-01T00:00:00.000Z").unwrap();
    let root = TempRoot::new();
    let dir = root.path().join("fatal-before-maintenance");
    let target = dir.join("aiden.log");
    let (faults, started, gate) = held_lstat(&target);
    let clock = FakeClock::new(current);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Production, Arc::new(clock.clone()))
            .session_id("session-fatal-before-maintenance")
            .faults(faults.clone()),
    );
    assert!(journal.flush(None));
    journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(1))])),
    );
    assert!(journal.flush(None));
    current += MAX_DIAGNOSTIC_LOG_AGE_MS + 1_000;
    clock.set_now_ms(current);
    faults.enabled.store(true, Ordering::SeqCst);
    // The held lstat is released after the first worker pass reaches it.
    let sweep = journal.prune_retention(current);
    started.recv_timeout(Duration::from_secs(5)).expect("the sweep reached the held lstat");
    assert_eq!(read(&dir.join("aiden-fatal.log")), "");
    let deletion = journal.delete_files();
    journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(2))])),
    );
    gate.release();
    sweep.wait().unwrap();
    deletion.wait().unwrap();
    assert!(read(&dir.join("aiden-fatal.log")).contains("\"sequence\":2"));
}

/// ts: snapshot admission precedes an immediately requested journal deletion
#[test]
fn snapshot_admission_precedes_an_immediately_requested_journal_deletion() {
    let ctx = context(JournalProfile::Production);
    warn(&ctx.journal, "retention-check", 1);
    ctx.journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(1))])),
    );
    let destination = ctx.dir.join("snapshot");
    let snapshot = ctx.journal.snapshot_files(&destination, NOW);
    let deletion = ctx.journal.delete_files();
    warn(&ctx.journal, "retention-check", 2);
    ctx.journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(2))])),
    );
    snapshot.wait().unwrap();
    deletion.wait().unwrap();
    flush(&ctx);
    for file in ["aiden.log", "aiden-fatal.log"] {
        let before = read(&destination.join(file));
        assert!(before.contains("\"sequence\":1"), "{file}: {before}");
        assert!(!before.contains("\"sequence\":2"), "{file}: {before}");
        let live = read(&ctx.dir.join(file));
        assert!(live.contains("\"sequence\":2"), "{file}: {live}");
        assert!(!live.contains("\"sequence\":1"), "{file}: {live}");
    }
}

/// ts: a fatal snapshot publication failure preserves its destination and releases the queue
#[test]
fn a_fatal_snapshot_publication_failure_preserves_its_destination_and_releases_the_queue() {
    let ctx = context(JournalProfile::Production);
    let destination = ctx.dir.join("snapshot");
    std::fs::create_dir_all(&destination).unwrap();
    let occupied = destination.join("aiden-fatal.log");
    std::fs::write(&occupied, "keep").unwrap();
    assert!(ctx.journal.snapshot_files(&destination, NOW).wait().is_err());
    assert_eq!(read(&occupied), "keep");
    assert!(ctx.journal.status().write_failed);
    ctx.journal.delete_files().wait().unwrap();
    ctx.journal.write_event_sync(
        EventInput::new(Level::Fatal, Area::App, "app-failed").fields(fields([("sequence", Value::from(2))])),
    );
    let next = ctx.dir.join("next-snapshot");
    ctx.journal.snapshot_files(&next, NOW).wait().unwrap();
    assert!(read(&next.join("aiden-fatal.log")).contains("\"sequence\":2"));
}

/// ts: what is passed beside an event reaches the observer and never the journal
#[test]
fn what_is_passed_beside_an_event_reaches_the_observer_and_never_the_journal() {
    let ctx = context(JournalProfile::Production);
    let raw_error: Arc<dyn std::any::Any + Send + Sync> =
        Arc::new(String::from("reply: my landlord refuses at /Users/jane/secret-plan/x.js:1:1"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&seen);
    ctx.journal.observe(Some(Arc::new(
        move |event: &aiden_analytics::diagnostic_contract::Event, detail: Option<&EventDetail>| {
            capture.lock().unwrap().push((event.event.clone(), detail.and_then(|detail| detail.raw_error.clone())));
        },
    )));
    let detail = EventDetail { raw_error: Some(Arc::clone(&raw_error)), during_shutdown: false };
    ctx.journal.write_event_with_detail(
        EventInput::new(Level::Error, Area::Renderer, "renderer-global-error").outcome(Outcome::Failed),
        Some(detail.clone()),
    );
    ctx.journal.write_event_sync_with_detail(
        EventInput::new(Level::Fatal, Area::App, "uncaught-exception").outcome(Outcome::Failed),
        Some(detail),
    );
    flush(&ctx);
    ctx.journal.observe(None);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].0, "renderer-global-error");
    assert_eq!(seen[1].0, "uncaught-exception");
    assert!(Arc::ptr_eq(seen[0].1.as_ref().unwrap(), &raw_error));
    assert!(Arc::ptr_eq(seen[1].1.as_ref().unwrap(), &raw_error));
    for file in [ctx.target.clone(), ctx.dir.join("aiden-fatal.log")] {
        let written = read(&file);
        for forbidden in ["landlord", "secret-plan", "jane"] {
            assert!(!written.contains(forbidden), "{forbidden:?} leaked into {}", file.display());
        }
    }
}

/// ts: the observer sees events the journal drops, and its failures stay out of the writer
#[test]
fn the_observer_sees_events_the_journal_drops_and_its_failures_stay_out_of_the_writer() {
    let root = TempRoot::new();
    let dir = root.path().join("observer");
    let target = dir.join("aiden.log");
    let clock = FakeClock::new(NOW);
    let journal = Journal::open(
        JournalOptions::new(&target, JournalProfile::Production, Arc::new(clock))
            .session_id("session-observer")
            .write_mode(WriteMode::FatalOnly),
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&seen);
    let writer = journal.clone();
    journal.observe(Some(Arc::new(
        move |event: &aiden_analytics::diagnostic_contract::Event, _: Option<&EventDetail>| {
            capture.lock().unwrap().push(event.event.clone());
            // Reporting that itself writes an event must not come back here.
            writer.write_event(EventInput::new(Level::Warn, Area::Diagnostics, "retention-check"));
            panic!("observer failed");
        },
    )));
    journal.write_event(EventInput::new(Level::Error, Area::Electron, "child-process-gone"));
    journal.write_event_sync(EventInput::new(Level::Fatal, Area::App, "uncaught-exception"));
    assert_eq!(*seen.lock().unwrap(), ["child-process-gone", "uncaught-exception"]);
    journal.observe(None);
    assert!(journal.flush(None));
}
