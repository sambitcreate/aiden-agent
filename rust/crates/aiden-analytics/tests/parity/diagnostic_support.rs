//! port-of: main/services/diagnostic-support.test.ts
//!
//! Excluded cases need the subagent runtime journal (subagents are v0.4): the export's subagent
//! projection and counts, its open-string refusal, its accepted-write barrier and the delete
//! ordering behind it. Everything else runs on the real [`Journal`], [`DiagnosticHealth`],
//! Crashpad-shaped dump files and private roots. The profile deletion cases hold the deletion at
//! the health store's removal: like TS's held subagent cleanup, it runs after the journal's
//! barrier and before the final allowlist sweep.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use aiden_analytics::diagnostic_contract::{Area, EventInput, Level};
use aiden_analytics::diagnostic_health::{DiagnosticHealth, HealthFaults, HealthOptions};
use aiden_analytics::diagnostic_journal::{
    Journal, JournalOptions, JournalProfile, MAX_DIAGNOSTIC_LOG_BYTES, WriteMode,
};
use aiden_analytics::diagnostic_ref_salt::{
    DIAGNOSTIC_REF_SALT_FILE, bind_diagnostic_ref_salt_journal, diagnostic_ref_salt, forget_diagnostic_ref_salt,
};
use aiden_analytics::diagnostic_support::{
    ExportOptions, MAX_CRASH_DUMP_BYTES, NoSupportFaults, SupportFaults, SupportRoots, create_diagnostic_export,
    create_diagnostic_export_with_subagents, delete_all_diagnostic_data, delete_all_diagnostic_data_with_faults,
    delete_all_diagnostic_data_with_subagents, diagnostic_mode_status, diagnostic_support_status,
    enable_local_crash_capture, prune_expired_diagnostic_crash_dumps, read_diagnostic_export,
};
use aiden_analytics::subagent_diagnostics::{
    SubagentProcessDiagnostic, SubagentRuntimeFailureRecord, SubagentRuntimeJournal,
};
use aiden_core::{Clock, FakeClock, RandomIds, SystemClock};
use aiden_json::Value;
use aiden_testkit::TempRoot;

struct Fixture {
    _root: TempRoot,
    root: PathBuf,
    logs: PathBuf,
    dumps: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = TempRoot::new();
        let logs = root.path().join("logs");
        let dumps = root.path().join("dumps");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::create_dir_all(&dumps).unwrap();
        Self { root: root.path().to_path_buf(), logs, dumps, _root: root }
    }

    fn roots(&self) -> SupportRoots<'_> {
        SupportRoots { logs_path: &self.logs, crash_dumps_path: &self.dumps }
    }

    fn health(&self) -> DiagnosticHealth {
        DiagnosticHealth::open(
            HealthOptions::new(self.logs.join("diagnostic-health.json"), Arc::new(SystemClock::new())).disabled(),
        )
    }

    fn journal(&self) -> Journal {
        Journal::open(
            JournalOptions::new(self.logs.join("aiden.log"), JournalProfile::Production, Arc::new(SystemClock::new()))
                .session_id("session-test")
                .ids(Arc::new(RandomIds)),
        )
    }

    fn export_options<'a>(&'a self, destination: &'a Path, include_crash_dumps: bool) -> ExportOptions<'a> {
        ExportOptions {
            destination,
            app_name: "Aiden Agent",
            app_version: "1.2.3",
            runtime_profile: JournalProfile::Production,
            now_ms: aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-27T13:00:00.000Z").unwrap(),
            crash_dumps_path: Some(&self.dumps),
            include_crash_dumps,
        }
    }
}

fn warn(event: &str) -> EventInput {
    EventInput::new(Level::Warn, Area::Renderer, event)
}

fn write_private(path: &Path, contents: &str) {
    std::fs::write(path, contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

fn dump(path: &Path, bytes: u64, age: Duration) {
    let file = std::fs::File::create(path).unwrap();
    file.set_len(bytes).unwrap();
    if !age.is_zero() {
        let now = Clock::now_ms(&SystemClock::new());
        file.set_modified(UNIX_EPOCH + Duration::from_millis((now as u64).saturating_sub(age.as_millis() as u64)))
            .unwrap();
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// ts: status reports bounded local evidence without exposing file paths
#[test]
fn status_reports_bounded_local_evidence_without_exposing_file_paths() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    journal.write_event(warn("renderer-unresponsive"));
    assert!(journal.flush(None));
    let status = diagnostic_support_status(&journal, &fixture.health(), &fixture.roots()).expect("a status");
    assert!(status.retained_bytes > 0);
    assert_eq!(status.file_count, 2);
    // `/^\d{4}-/u`
    assert!(
        status.oldest_at.as_deref().is_some_and(|at| at.len() > 4
            && at.as_bytes()[..4].iter().all(u8::is_ascii_digit)
            && at.as_bytes()[4] == b'-'),
        "{:?}",
        status.oldest_at
    );
    // The view carries no path: its Display/Debug shape has only numbers and times.
    assert!(!format!("{status:?}").contains(fixture.root.to_str().unwrap()));
}

/// ts: status reports corrupt journal and health evidence as a sink failure
#[test]
fn status_reports_corrupt_journal_and_health_evidence_as_a_sink_failure() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    assert!(journal.flush(None));
    write_private(&fixture.logs.join("aiden.log"), "not-json\n");
    write_private(&fixture.logs.join("diagnostic-health.json"), "not-json\n");
    let health = DiagnosticHealth::open(HealthOptions::new(
        fixture.logs.join("diagnostic-health.json"),
        Arc::new(SystemClock::new()),
    ));
    let status = diagnostic_support_status(&journal, &health, &fixture.roots()).expect("a status");
    assert!(status.sink_failed);
}

/// ts: export snapshots every general record accepted before its queue barrier
#[test]
fn export_snapshots_every_general_record_accepted_before_its_queue_barrier() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    for index in 0..500 {
        let mut input = warn("backpressure-fixture");
        input.fields = Some(aiden_json::json!({ "sequence": index }).as_object().cloned().unwrap());
        journal.write_event(input);
    }
    let destination = fixture.root.join("general-backlog.json.gz");
    let manifest = create_diagnostic_export(
        &journal,
        &fixture.health(),
        &fixture.logs,
        &fixture.export_options(&destination, false),
    )
    .expect("an export");
    assert_eq!(
        manifest.get("included").and_then(|included| included.get("generalRecords")).and_then(Value::as_f64),
        Some(501.0)
    );
}

/// ts: crash dumps require explicit inclusion and remain count and size bounded
#[test]
fn crash_dumps_require_explicit_inclusion_and_remain_count_and_size_bounded() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    assert!(journal.flush(None));
    dump(&fixture.dumps.join("one.dmp"), 12, Duration::ZERO);
    let without_destination = fixture.root.join("without.json.gz");
    let without = create_diagnostic_export(
        &journal,
        &fixture.health(),
        &fixture.logs,
        &fixture.export_options(&without_destination, false),
    )
    .expect("an export without dumps");
    assert_eq!(
        without.get("included").and_then(|included| included.get("crashDumps")).and_then(Value::as_f64),
        Some(0.0)
    );
    let with_destination = fixture.root.join("with.json.gz");
    let included = create_diagnostic_export(
        &journal,
        &fixture.health(),
        &fixture.logs,
        &fixture.export_options(&with_destination, true),
    )
    .expect("an export with dumps");
    assert_eq!(
        included.get("included").and_then(|included| included.get("crashDumps")).and_then(Value::as_f64),
        Some(1.0)
    );
    let bundle = read_diagnostic_export(&with_destination).expect("a readable export");
    assert_eq!(
        bundle
            .get("crashDumps")
            .and_then(Value::as_array)
            .and_then(|dumps| dumps[0].get("base64"))
            .and_then(Value::as_str),
        Some("AAAAAAAAAAAAAAAA")
    );
}

/// ts: startup pruning enforces crash dump age and count without reading dump contents
#[test]
fn startup_pruning_enforces_crash_dump_age_and_count_without_reading_dump_contents() {
    let fixture = Fixture::new();
    dump(&fixture.dumps.join("stale.dmp"), 5, Duration::from_secs(8 * 24 * 60 * 60));
    for index in 0..5 {
        dump(&fixture.dumps.join(format!("recent-{index}.dmp")), 4, Duration::from_millis(index as u64 * 1_000));
    }
    let oversized = fixture.dumps.join("oversized.dmp");
    dump(&oversized, MAX_CRASH_DUMP_BYTES + 1, Duration::ZERO);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&oversized, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    prune_expired_diagnostic_crash_dumps(&fixture.dumps).expect("pruning");
    let retained: Vec<String> = std::fs::read_dir(&fixture.dumps)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".dmp"))
        .collect();
    assert_eq!(retained.len(), 3);
    assert!(!retained.iter().any(|name| name == "stale.dmp"));
    assert!(!retained.iter().any(|name| name == "oversized.dmp"));
    #[cfg(unix)]
    for name in retained {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(fixture.dumps.join(name)).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

/// ts: unknown records and symlinked sources fail closed or stay excluded
#[test]
fn unknown_records_and_symlinked_sources_fail_closed_or_stay_excluded() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    assert!(journal.flush(None));
    let outside = fixture.root.join("outside.jsonl");
    std::fs::write(&outside, "{\"secret\":\"outside\"}\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, fixture.logs.join("aiden.log.1")).unwrap();
    let destination = fixture.root.join("safe.json.gz");
    create_diagnostic_export(&journal, &fixture.health(), &fixture.logs, &fixture.export_options(&destination, false))
        .expect("the symlink stays excluded");
    let bundle = read_diagnostic_export(&destination).expect("a readable export");
    assert!(!aiden_json::to_string_pretty(&bundle).contains("outside"));

    write_private(&fixture.logs.join("aiden.log"), "{\"unknown\":true}\n");
    let rejected = create_diagnostic_export(
        &journal,
        &fixture.health(),
        &fixture.logs,
        &fixture.export_options(&fixture.root.join("rejected.json.gz"), false),
    );
    assert!(
        rejected.as_ref().is_err_and(|error| error.to_string().contains("unknown record")),
        "an unknown record rejects the export: {rejected:?}"
    );

    let now = aiden_analytics::diagnostic_contract::iso_from_ms(
        aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-27T12:00:00.000Z").unwrap(),
    );
    write_private(
        &fixture.logs.join("aiden.log"),
        &format!(
            "{{\"version\":1,\"at\":\"{now}\",\"sessionId\":\"session-forged\",\"level\":\"error\",\"area\":\"app\",\"event\":\"app-failed\",\"fields\":{{\"attackerContent\":\"looks structurally valid\"}}}}\n"
        ),
    );
    let forged = create_diagnostic_export(
        &journal,
        &fixture.health(),
        &fixture.logs,
        &fixture.export_options(&fixture.root.join("forged-rejected.json.gz"), false),
    );
    assert!(
        forged.as_ref().is_err_and(|error| error.to_string().contains("unknown record")),
        "a forged field rejects the export: {forged:?}"
    );
}

/// ts: export atomically replaces a symlink destination without modifying its target
#[test]
fn export_atomically_replaces_a_symlink_destination_without_modifying_its_target() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    assert!(journal.flush(None));
    let victim = fixture.root.join("victim.txt");
    let destination = fixture.root.join("export.json.gz");
    std::fs::write(&victim, "keep").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&victim, &destination).unwrap();
    create_diagnostic_export(&journal, &fixture.health(), &fixture.logs, &fixture.export_options(&destination, false))
        .expect("an export over a link");
    assert_eq!(read(&victim), "keep");
    assert!(!std::fs::symlink_metadata(&destination).unwrap().file_type().is_symlink());
}

/// ts: export atomically replaces a hardlink destination without truncating its peer
#[test]
fn export_atomically_replaces_a_hardlink_destination_without_truncating_its_peer() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    assert!(journal.flush(None));
    let victim = fixture.root.join("victim.txt");
    let destination = fixture.root.join("export.json.gz");
    std::fs::write(&victim, "keep").unwrap();
    std::fs::hard_link(&victim, &destination).unwrap();
    create_diagnostic_export(&journal, &fixture.health(), &fixture.logs, &fixture.export_options(&destination, false))
        .expect("an export over a hardlink");
    assert_eq!(read(&victim), "keep");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_ne!(std::fs::metadata(&victim).unwrap().ino(), std::fs::metadata(&destination).unwrap().ino());
    }
}

/// ts: delete removes only diagnostic allowlist files and dumps
#[test]
fn delete_removes_only_diagnostic_allowlist_files_and_dumps() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    assert!(journal.flush(None));
    let settings = fixture.logs.join("settings.json");
    std::fs::write(&settings, "keep").unwrap();
    write_private(&fixture.logs.join("subagent-runtime.log"), "{}\n");
    std::fs::write(fixture.dumps.join("crash.dmp"), "dump").unwrap();
    delete_all_diagnostic_data(&journal, &fixture.health(), &fixture.roots()).expect("a deletion");
    assert_eq!(read(&settings), "keep");
    assert!(!fixture.logs.join("subagent-runtime.log").exists());
    assert!(!fixture.dumps.join("crash.dmp").exists());
}

/// ts: delete reaches dumps Crashpad filed in subfolders, and follows no link out
#[test]
fn delete_reaches_dumps_crashpad_filed_in_subfolders_and_follows_no_link_out() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    std::fs::create_dir_all(fixture.dumps.join("completed")).unwrap();
    std::fs::create_dir_all(fixture.dumps.join("pending").join("deep")).unwrap();
    std::fs::write(fixture.dumps.join("completed").join("a.dmp"), "dump").unwrap();
    std::fs::write(fixture.dumps.join("pending").join("deep").join("b.dmp"), "dump").unwrap();
    std::fs::write(fixture.dumps.join("completed").join("settings.dat"), "keep").unwrap();
    let elsewhere = fixture.root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("c.dmp"), "keep").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, fixture.dumps.join("linked")).unwrap();

    delete_all_diagnostic_data(&journal, &fixture.health(), &fixture.roots()).expect("a deletion");

    assert!(!fixture.dumps.join("completed").join("a.dmp").exists());
    assert!(!fixture.dumps.join("pending").join("deep").join("b.dmp").exists());
    assert_eq!(read(&fixture.dumps.join("completed").join("settings.dat")), "keep");
    assert_eq!(read(&elsewhere.join("c.dmp")), "keep");
}

/// ts: the per-install reference salt persists beside the journal and is replaced after delete
#[test]
fn the_per_install_reference_salt_persists_beside_the_journal_and_is_replaced_after_delete() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    bind_diagnostic_ref_salt_journal(journal.path().as_deref());
    let salt = diagnostic_ref_salt();
    let file = fixture.logs.join(DIAGNOSTIC_REF_SALT_FILE);
    assert_eq!(read(&file).trim(), salt);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    forget_diagnostic_ref_salt();
    assert_eq!(diagnostic_ref_salt(), salt, "a restart reads the same salt");
    delete_all_diagnostic_data(&journal, &fixture.health(), &fixture.roots()).expect("a deletion");
    assert!(!file.exists());
    assert_ne!(diagnostic_ref_salt(), salt);
    bind_diagnostic_ref_salt_journal(None);
}

/// ts: concurrent crash pruning and status tolerate disappearing dumps
#[test]
fn concurrent_crash_pruning_and_status_tolerate_disappearing_dumps() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    assert!(journal.flush(None));
    for index in 0..8 {
        dump(&fixture.dumps.join(format!("stale-{index}.dmp")), 4, Duration::from_secs(8 * 24 * 60 * 60));
    }
    let mut handles = Vec::new();
    for _ in 0..20 {
        let journal = journal.clone();
        let logs = fixture.logs.clone();
        let dumps = fixture.dumps.clone();
        handles.push(std::thread::spawn(move || {
            let health = DiagnosticHealth::open(
                HealthOptions::new(logs.join("diagnostic-health.json"), Arc::new(SystemClock::new())).disabled(),
            );
            let roots = SupportRoots { logs_path: &logs, crash_dumps_path: &dumps };
            diagnostic_support_status(&journal, &health, &roots).expect("status tolerates a vanished dump");
        }));
    }
    for _ in 0..10 {
        let dumps = fixture.dumps.clone();
        handles.push(std::thread::spawn(move || {
            prune_expired_diagnostic_crash_dumps(&dumps).expect("pruning tolerates a vanished dump");
        }));
    }
    for handle in handles {
        handle.join().expect("a worker never panicked");
    }
}

/// ts: diagnostic mode is explicit, idempotent, and disables on restart
#[test]
fn diagnostic_mode_is_explicit_idempotent_and_disables_on_restart() {
    let starts = Arc::new(AtomicUsize::new(0));
    let first = {
        let starts = Arc::clone(&starts);
        enable_local_crash_capture(move || {
            starts.fetch_add(1, Ordering::SeqCst);
        })
    };
    let second = enable_local_crash_capture(|| {
        starts.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert!(first.enabled);
    assert_eq!(first.expires_at, None);
    assert!(first.disables_on_restart);
    assert_eq!(second.enabled, first.enabled);
    assert!(diagnostic_mode_status().enabled);
}

/// ts: support deletion still clears journal files when the live journal is disabled
#[test]
fn support_deletion_still_clears_journal_files_when_the_live_journal_is_disabled() {
    let fixture = Fixture::new();
    let blocker = fixture.logs.join("settings.json");
    std::fs::write(&blocker, "keep").unwrap();
    // A journal whose target cannot be a file (a directory path component) is disabled.
    let journal = Journal::open(
        JournalOptions::new(blocker.join("aiden.log"), JournalProfile::Production, Arc::new(SystemClock::new()))
            .write_mode(WriteMode::FatalOnly),
    );
    assert!(journal.path().is_none());
    let names = ["aiden.log", "aiden.log.1", "aiden-dev.log", "aiden-dev.log.1", "aiden-fatal.log"];
    for name in names {
        std::fs::write(fixture.logs.join(name), "old").unwrap();
    }
    delete_all_diagnostic_data(&journal, &fixture.health(), &fixture.roots()).expect("a deletion");
    for name in names {
        assert!(!fixture.logs.join(name).exists(), "{name} was cleared");
    }
    assert_eq!(read(&blocker), "keep");
}

struct FailInactiveRemove;

impl SupportFaults for FailInactiveRemove {
    fn before_remove(&self, path: &Path) -> std::io::Result<()> {
        if path.file_name().and_then(|name| name.to_str()) == Some("aiden-dev.log") {
            return Err(std::io::Error::from_raw_os_error(13));
        }
        Ok(())
    }
}

/// ts: support deletion still reports inactive journal cleanup failures
#[test]
fn support_deletion_still_reports_inactive_journal_cleanup_failures() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    assert!(journal.flush(None));
    let result =
        delete_all_diagnostic_data_with_faults(&journal, &fixture.health(), &fixture.roots(), &FailInactiveRemove);
    assert!(result.is_err(), "the EACCES removal is reported");
}

fn sequenced(level: Level, area: Area, event: &str, sequence: i64) -> EventInput {
    let mut input = EventInput::new(level, area, event);
    input.fields = Some(aiden_json::json!({ "sequence": sequence }).as_object().cloned().unwrap());
    input
}

/// ts: an export after a long idle period sweeps expired general fatal and subagent records
#[test]
fn an_export_after_a_long_idle_period_sweeps_expired_general_fatal_and_subagent_records() {
    let fixture = Fixture::new();
    let first_day = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-01T00:00:00.000Z").unwrap();
    let ninth_day = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-09T00:00:00.001Z").unwrap();
    let journal = Journal::open(
        JournalOptions::new(
            fixture.logs.join("aiden.log"),
            JournalProfile::Production,
            Arc::new(FakeClock::new(first_day)),
        )
        .ids(Arc::new(RandomIds)),
    );
    journal.write_event(sequenced(Level::Warn, Area::Diagnostics, "retention-check", 1));
    journal.write_event_sync(sequenced(Level::Fatal, Area::App, "app-failed", 1));
    assert!(journal.flush(None));

    let subagent = fixture.logs.join("subagent-runtime.log");
    let subagent_journal = SubagentRuntimeJournal::open(&subagent, Arc::new(FakeClock::new(first_day)));
    write_private(
        &subagent,
        "{\"at\":\"2026-08-01T00:00:00.000Z\",\"diagnosticId\":\"SA-expired\",\"providerId\":\"custom:test\",\"modelId\":\"test-model\",\"failure\":\"provider\",\"attempts\":1,\"diagnostics\":[{\"stage\":\"provider\",\"code\":\"provider_failure\"}]}\n",
    );
    std::fs::File::options()
        .write(true)
        .open(&subagent)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_millis(first_day as u64))
        .unwrap();

    let destination = fixture.root.join("idle-export.json.gz");
    let mut options = fixture.export_options(&destination, false);
    options.now_ms = ninth_day;
    let manifest = create_diagnostic_export_with_subagents(
        &journal,
        &fixture.health(),
        Some(&subagent_journal),
        &fixture.logs,
        &options,
    )
    .expect("an idle export");
    let included = manifest.get("included").expect("included counts");
    assert_eq!(included.get("generalRecords").and_then(Value::as_f64), Some(0.0));
    assert_eq!(included.get("subagentRecords").and_then(Value::as_f64), Some(0.0));
    let bundle = aiden_json::to_string(&read_diagnostic_export(&destination).expect("a readable export"));
    assert!(!bundle.contains("SA-expired"), "{bundle}");
    assert!(!bundle.contains("\"sequence\":1"), "{bundle}");
}

/// Holds the health removal (which follows the journal's barrier and precedes the final sweep)
/// until the test has written new live records.
struct HoldHealthRemoval {
    reached: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl HealthFaults for HoldHealthRemoval {
    fn before_remove(&self, _path: &Path) -> std::io::Result<()> {
        if let Some(reached) = self.reached.lock().unwrap().take() {
            reached.send(()).unwrap();
            self.release.lock().unwrap().recv().unwrap();
        }
        Ok(())
    }
}

fn support_deletion_preserves_new_journal_records_through_its_final_sweep(profile: JournalProfile) {
    let fixture = Fixture::new();
    let (target_name, inactive_name) = match profile {
        JournalProfile::Production => ("aiden.log", "aiden-dev.log"),
        JournalProfile::Development => ("aiden-dev.log", "aiden.log"),
    };
    let target = fixture.logs.join(target_name);
    let inactive = fixture.logs.join(inactive_name);
    let fatal = fixture.logs.join("aiden-fatal.log");
    let journal =
        Journal::open(JournalOptions::new(&target, profile, Arc::new(SystemClock::new())).ids(Arc::new(RandomIds)));
    journal.write_event(sequenced(Level::Warn, Area::Diagnostics, "retention-check", 1));
    journal.write_event_sync(sequenced(Level::Fatal, Area::App, "app-failed", 1));
    assert!(journal.flush(None));
    let rotated_inactive = fixture.logs.join(format!("{inactive_name}.1"));
    let stale =
        [inactive.clone(), rotated_inactive, fixture.logs.join("aiden-dev.legacy.log"), fixture.dumps.join("old.dmp")];
    for file in &stale {
        write_private(file, "old");
    }
    let neighbor = fixture.logs.join("settings.json");
    write_private(&neighbor, "keep");

    let (reached_tx, reached_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let health = DiagnosticHealth::open(
        HealthOptions::new(fixture.logs.join("diagnostic-health.json"), Arc::new(SystemClock::new())).faults(Arc::new(
            HoldHealthRemoval {
                reached: std::sync::Mutex::new(Some(reached_tx)),
                release: std::sync::Mutex::new(release_rx),
            },
        )),
    );
    let deletion = {
        let journal = journal.clone();
        let health = health.clone();
        let logs = fixture.logs.clone();
        let dumps = fixture.dumps.clone();
        std::thread::spawn(move || {
            delete_all_diagnostic_data(&journal, &health, &SupportRoots { logs_path: &logs, crash_dumps_path: &dumps })
        })
    };
    reached_rx.recv().expect("the deletion reached its held removal");
    journal.write_event(sequenced(Level::Warn, Area::Diagnostics, "retention-check", 2));
    journal.write_event_sync(sequenced(Level::Fatal, Area::App, "app-failed", 2));
    assert!(journal.flush(None));
    let current_bytes = std::fs::metadata(&target).unwrap().len();
    {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new().append(true).open(&target).unwrap();
        file.write_all(" ".repeat((MAX_DIAGNOSTIC_LOG_BYTES - current_bytes - 64) as usize).as_bytes()).unwrap();
    }
    journal.write_event(sequenced(Level::Warn, Area::Diagnostics, "rotation-fixture", 3));
    assert!(journal.flush(None));
    release_tx.send(()).unwrap();
    deletion.join().expect("the deletion thread").expect("a deletion");

    let rotated = fixture.logs.join(format!("{target_name}.1"));
    assert!(read(&target).contains("\"sequence\":3"));
    assert!(read(&rotated).contains("\"sequence\":2"));
    assert!(read(&fatal).contains("\"sequence\":2"));
    for file in [&target, &rotated, &fatal] {
        assert!(!read(file).contains("\"sequence\":1"), "{}", file.display());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
    for file in &stale {
        assert!(!file.exists(), "{} was swept", file.display());
    }
    assert_eq!(read(&neighbor), "keep");
}

/// ts: support deletion preserves new ${profile} journal records through its final sweep
#[test]
fn support_deletion_preserves_new_production_journal_records_through_its_final_sweep() {
    support_deletion_preserves_new_journal_records_through_its_final_sweep(JournalProfile::Production);
}

/// ts: support deletion preserves new ${profile} journal records through its final sweep
#[test]
fn support_deletion_preserves_new_development_journal_records_through_its_final_sweep() {
    support_deletion_preserves_new_journal_records_through_its_final_sweep(JournalProfile::Development);
}

/// ts: export is manifest-first, projects subagent identifiers, and validates its round trip
#[test]
fn export_is_manifest_first_projects_subagent_identifiers_and_validates_its_round_trip() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    let mut input = EventInput::new(Level::Error, Area::Providers, "provider-failed");
    input.code = Some("provider-failed");
    journal.write_event(input);
    assert!(journal.flush(None));

    let subagent_path = fixture.logs.join("subagent-runtime.log");
    let subagent_journal = SubagentRuntimeJournal::open_default(&subagent_path);
    write_private(
        &subagent_path,
        &format!(
            "{}\n",
            aiden_json::to_string(&aiden_json::json!({
                "at": "2026-08-27T12:00:00.000Z",
                "diagnosticId": "private-diagnostic-id",
                "runId": "private-run-id",
                "providerId": "private-provider-id",
                "modelId": "private-model-id",
                "failure": "provider",
                "attempts": 2,
                "diagnostics": [{ "stage": "provider", "code": "provider_failure", "detail": "private detail" }]
            }))
        ),
    );
    let destination = fixture.root.join("export.json.gz");
    let manifest = create_diagnostic_export_with_subagents(
        &journal,
        &fixture.health(),
        Some(&subagent_journal),
        &fixture.logs,
        &fixture.export_options(&destination, false),
    )
    .expect("an export");
    let included = manifest.get("included").expect("included counts");
    assert_eq!(included.get("generalRecords").and_then(Value::as_f64), Some(2.0));
    assert_eq!(included.get("subagentRecords").and_then(Value::as_f64), Some(1.0));
    assert_eq!(included.get("healthDays").and_then(Value::as_f64), Some(0.0));
    assert_eq!(included.get("crashDumps").and_then(Value::as_f64), Some(0.0));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&destination).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let bundle = read_diagnostic_export(&destination).expect("a readable export");
    let text = aiden_json::to_string(&bundle);
    for forbidden in
        ["private-diagnostic-id", "private-run-id", "private-provider-id", "private-model-id", "private detail"]
    {
        assert!(!text.contains(forbidden), "leaked {forbidden}: {text}");
    }
    assert!(text.contains("provider_failure"), "{text}");
}

/// ts: export snapshots every subagent record accepted before its queue barrier
#[test]
fn export_snapshots_every_subagent_record_accepted_before_its_queue_barrier() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    let subagent_path = fixture.logs.join("subagent-runtime.log");
    let subagent_journal = SubagentRuntimeJournal::open_default(&subagent_path);
    for index in 0..100 {
        subagent_journal.write_failure(&SubagentRuntimeFailureRecord {
            diagnostic_id: format!("SA-backlog-{index}"),
            run_id: None,
            generation_id: None,
            child_id: None,
            provider_id: "custom:test".to_owned(),
            model_id: "test-model".to_owned(),
            failure: "provider".to_owned(),
            attempts: 1,
            diagnostics: vec![SubagentProcessDiagnostic {
                stage: "provider".to_owned(),
                code: "provider_failure".to_owned(),
                duration_ms: None,
                exit_code: None,
                provider_category: None,
                detail: None,
            }],
        });
    }
    let destination = fixture.root.join("backlog.json.gz");
    let mut opts = fixture.export_options(&destination, false);
    opts.now_ms = SystemClock::new().now_ms();
    let manifest = create_diagnostic_export_with_subagents(
        &journal,
        &fixture.health(),
        Some(&subagent_journal),
        &fixture.logs,
        &opts,
    )
    .expect("backlog export");
    assert_eq!(
        manifest.get("included").and_then(|inc| inc.get("subagentRecords")).and_then(Value::as_f64),
        Some(100.0)
    );
}

/// ts: subagent export rejects open-string categorical fields
#[test]
fn subagent_export_rejects_open_string_categorical_fields() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    let subagent_path = fixture.logs.join("subagent-runtime.log");
    let subagent_journal = SubagentRuntimeJournal::open_default(&subagent_path);
    let now_iso = aiden_analytics::diagnostic_contract::iso_from_ms(SystemClock::new().now_ms());
    write_private(
        &subagent_path,
        &format!(
            "{}\n",
            aiden_json::to_string(&aiden_json::json!({
                "at": now_iso,
                "diagnosticId": "SA-forged",
                "providerId": "private",
                "modelId": "private",
                "failure": "plaintext-private-value",
                "attempts": 1,
                "diagnostics": []
            }))
        ),
    );
    let destination = fixture.root.join("forged-subagent.json.gz");
    let mut opts = fixture.export_options(&destination, false);
    opts.now_ms = SystemClock::new().now_ms();
    let err = create_diagnostic_export_with_subagents(
        &journal,
        &fixture.health(),
        Some(&subagent_journal),
        &fixture.logs,
        &opts,
    );
    assert!(
        err.as_ref().is_err_and(|e| e.to_string().contains("unknown record")),
        "forged categorical failure must reject export: {err:?}"
    );
}

/// ts: delete is ordered after already accepted subagent writes
#[test]
fn delete_is_ordered_after_already_accepted_subagent_writes() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    let subagent_path = fixture.logs.join("subagent-runtime.log");
    let subagent_prev = fixture.logs.join("subagent-runtime.prev.log");
    let subagent_journal = SubagentRuntimeJournal::open_default(&subagent_path);
    for index in 0..100 {
        subagent_journal.write_failure(&SubagentRuntimeFailureRecord {
            diagnostic_id: format!("SA-delete-{index}"),
            run_id: None,
            generation_id: None,
            child_id: None,
            provider_id: "custom:test".to_owned(),
            model_id: "test-model".to_owned(),
            failure: "policy".to_owned(),
            attempts: 1,
            diagnostics: vec![SubagentProcessDiagnostic {
                stage: "runtime".to_owned(),
                code: "unknown".to_owned(),
                duration_ms: None,
                exit_code: None,
                provider_category: None,
                detail: None,
            }],
        });
    }
    delete_all_diagnostic_data_with_subagents(
        &journal,
        &fixture.health(),
        Some(&subagent_journal),
        &fixture.roots(),
        &NoSupportFaults,
    )
    .expect("delete");
    assert!(subagent_journal.flush(None));
    assert!(!subagent_path.exists());
    assert!(!subagent_prev.exists());
}

/// ts: an export keeps records from an area that newer versions no longer log
/// Rust-only (origin/main #1124): an export keeps records from an area (`telegram`) that newer
/// versions no longer log.
#[test]
fn export_keeps_records_from_a_retired_area() {
    let fixture = Fixture::new();
    let journal = fixture.journal();
    assert!(journal.flush(None));
    let record = aiden_json::json!({
        "version": 1,
        "at": "2026-12-10T00:00:00.000Z",
        "sessionId": "session-earlier",
        "level": "warn",
        "area": "telegram",
        "event": "telegram-degraded",
    });
    let mut existing = std::fs::read_to_string(fixture.logs.join("aiden.log")).unwrap_or_default();
    existing.push_str(&format!("{}\n", aiden_json::to_string(&record)));
    std::fs::write(fixture.logs.join("aiden.log"), existing).expect("append record");
    let destination = fixture.root.join("earlier.json.gz");
    create_diagnostic_export(&journal, &fixture.health(), &fixture.logs, &fixture.export_options(&destination, false))
        .expect("export keeps retired-area record");
    let exported = read_diagnostic_export(&destination).expect("read export");
    assert!(aiden_json::to_string(&exported).contains("telegram-degraded"));
}
