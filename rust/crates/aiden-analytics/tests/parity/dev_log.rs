//! port-of: main/services/dev-log.test.ts
//!
//! `dev-log.ts` is a compatibility adapter over the journal. In Rust its callers use the
//! development-profile [`Journal`] directly, so these cases run against that. A native error's
//! message never reaches the journal at all: [`DiagnosticError`] has no field for it, so the TS
//! "boom is not in the file" checks have nothing left to observe.

use std::path::Path;
use std::sync::Arc;

use aiden_analytics::diagnostic_contract::{DiagnosticError, Level, sanitize_diagnostic_text};
use aiden_analytics::diagnostic_journal::{Journal, JournalOptions, JournalProfile, LegacyValue};
use aiden_core::FakeClock;
use aiden_json::Value;
use aiden_testkit::TempRoot;

const NOW: i64 = 1_793_350_800_000;

fn open(target: &Path) -> Journal {
    Journal::open(JournalOptions::new(target, JournalProfile::Development, Arc::new(FakeClock::new(NOW))))
}

fn records(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path).unwrap().lines().map(|line| aiden_json::parse(line).unwrap()).collect()
}

fn text<'a>(record: &'a Value, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// ts: initDevLog creates a versioned JSONL journal and writes structured legacy events
#[test]
fn init_dev_log_creates_a_versioned_jsonl_journal_and_writes_structured_legacy_events() {
    let root = TempRoot::new();
    let target = root.path().join("nested").join("aiden-dev.log");
    let journal = open(&target);
    assert_eq!(journal.path().as_deref(), Some(target.as_path()));
    journal.write_legacy(Level::Info, "main", &[LegacyValue::text("hello"), LegacyValue::text("42")], false);
    let error = LegacyValue::Error(DiagnosticError::named("Error"));
    journal.write_legacy(Level::Error, "renderer", &[error], false);
    journal.write_legacy(Level::Warn, "main", &[LegacyValue::Other], false);
    assert!(journal.flush(None));

    let records = records(&target);
    assert_eq!(text(&records[0], "event"), Some("session-started"));
    assert!(records.iter().all(|record| record.get("version").and_then(Value::as_f64) == Some(1.0)));
    for (level, area) in [("info", "app"), ("error", "renderer"), ("warn", "app")] {
        assert!(
            records.iter().any(|record| text(record, "level") == Some(level) && text(record, "area") == Some(area)),
            "{level} {area}"
        );
    }
}

/// ts: long lines are truncated to the cap
#[test]
fn long_lines_are_truncated_to_the_cap() {
    let root = TempRoot::new();
    let target = root.path().join("aiden-dev.log");
    let journal = open(&target);
    journal.write_legacy(Level::Info, "main", &[LegacyValue::text(&"x".repeat(10_000))], false);
    assert!(journal.flush(None));
    let contents = std::fs::read_to_string(&target).unwrap();
    let line = contents.lines().find(|line| line.contains("xxx")).unwrap();
    assert!(line.len() <= 4096, "{}", line.len());
}

/// ts: fatal diagnostics are appended synchronously
#[test]
fn fatal_diagnostics_are_appended_synchronously() {
    let root = TempRoot::new();
    let journal = open(&root.path().join("aiden-dev.log"));
    let error = LegacyValue::Error(DiagnosticError::named("Error"));
    journal.write_legacy(Level::Error, "process", &[LegacyValue::text("fatal"), error], true);

    // No flush: the record is already on disk.
    let path = root.path().join("aiden-fatal.log");
    let record = &records(&path)[0];
    assert_eq!(text(record, "level"), Some("error"));
    let fields = record.get("fields").unwrap();
    assert_eq!(text(fields, "legacyScope"), Some("process"));
    assert_eq!(text(fields, "errorType"), Some("Error"));
    let fingerprint = text(fields, "fingerprint").unwrap();
    assert!(
        fingerprint.len() == 16 && fingerprint.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "{fingerprint}"
    );
}

/// ts: credentials are redacted before they reach disk
#[test]
fn credentials_are_redacted_before_they_reach_disk() {
    let line = "Authorization: Bearer live-token access_token=\"oauth-token\" client_secret=secret api_key: sk-abcdefghijklmnop";
    let redacted = sanitize_diagnostic_text(line, 4_096);
    let root = TempRoot::new();
    let target = root.path().join("aiden-dev.log");
    let journal = open(&target);
    journal.write_legacy(Level::Info, "main", &[LegacyValue::text(line)], false);
    assert!(journal.flush(None));
    let written = std::fs::read_to_string(&target).unwrap();
    for credential in ["live-token", "oauth-token", "=secret", "sk-abcdefghijklmnop"] {
        assert!(!redacted.contains(credential), "{redacted}");
        assert!(!written.contains(credential), "{written}");
    }
    assert!(redacted.contains("REDACTED"), "{redacted}");
}

/// ts: an oversized existing log is discarded before a bounded session starts
#[test]
fn an_oversized_existing_log_is_discarded_before_a_bounded_session_starts() {
    let root = TempRoot::new();
    let target = root.path().join("aiden-dev.log");
    let legacy = "{\"version\":1,\"at\":\"2026-08-27T12:00:00.000Z\"}\n";
    std::fs::write(&target, legacy.repeat((3 * 1024 * 1024_usize).div_ceil(legacy.len()))).unwrap();
    let journal = open(&target);
    journal.write_legacy(Level::Info, "main", &[LegacyValue::text("fresh")], false);
    assert!(journal.flush(None));

    assert!(!root.path().join("aiden-dev.log.1").exists());
    let current = std::fs::read_to_string(&target).unwrap();
    assert!(current.contains("fresh"));
    assert!(current.len() < 1024, "{}", current.len());
}

/// ts: logging never throws, even when the path is unusable
#[test]
fn logging_never_throws_even_when_the_path_is_unusable() {
    let root = TempRoot::new();
    let blocker = root.path().join("blocker");
    std::fs::write(&blocker, "file").unwrap();
    let journal = open(&blocker.join("aiden-dev.log")); // the parent is a file
    journal.write_legacy(Level::Info, "main", &[LegacyValue::text("ignored")], false);
    journal.flush(None);
    assert_eq!(std::fs::read_to_string(&blocker).unwrap(), "file");
}
