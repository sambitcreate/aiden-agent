//! port-of: packages/cli/tests/parity.test.mjs

use std::cell::Cell;
use std::io;
use std::sync::mpsc;

use aiden_json::json;
use aiden_limits::usage_store::UsageTokens;
use aiden_pi_ai::types::Usage;

use super::*;

/// 30 October 2026, 12:00 UTC.
const NOON: f64 = 1_793_361_600_000.0;
const DAY: f64 = 86_400_000.0;

fn message(provider: &str, model: &str, stop_reason: StopReason, timestamp: f64, tokens: f64) -> AssistantMessage {
    let usage = Usage { input: tokens, output: tokens, total_tokens: tokens * 2.0, ..Usage::default() };
    AssistantMessage {
        content: Vec::new(),
        api: "openai-completions".to_owned(),
        provider: provider.to_owned(),
        model: model.to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage,
        stop_reason,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp,
        duration_ms: None,
    }
}

fn unmetered(source: &str, status: UsageRequestStatus) -> UsageRequestRecord {
    UsageRequestRecord {
        timestamp: Some(NOON),
        source: source.to_owned(),
        provider_id: "test".to_owned(),
        provider_label: "Test".to_owned(),
        model_id: "model".to_owned(),
        model_label: "Model".to_owned(),
        local: false,
        status,
        tokens: None,
        cost_status: UsageCostStatus::Unavailable,
        cost_usd: None,
    }
}

fn saved(agent_dir: &Path) -> Value {
    aiden_json::parse(&std::fs::read_to_string(agent_dir.join("usage.json")).unwrap()).unwrap()
}

fn requests(agent_dir: &Path) -> f64 {
    usage_summary(agent_dir).unwrap().totals.requests
}

/// ts: source-attributed usage is stored in the desktop ledger format
#[test]
fn source_attributed_usage_is_stored_in_the_desktop_ledger_format() {
    let dir = tempfile::tempdir().unwrap();
    let said = [message("test", "test", StopReason::Stop, NOON, 10.0)];
    std::thread::scope(|scope| {
        for source in ["chat", "advisor"] {
            scope.spawn(|| record_usages(dir.path(), source, &said).unwrap());
        }
    });
    let ledger = saved(dir.path());
    assert_eq!(ledger.get("version"), Some(&json!(1)));
    let buckets = ledger.get("buckets").and_then(Value::as_array).unwrap();
    let mut sources: Vec<&str> = buckets.iter().filter_map(|bucket| bucket.get("source")?.as_str()).collect();
    sources.sort_unstable();
    assert_eq!(sources, ["advisor", "chat"]);
    assert_eq!(usage_summary(dir.path()).unwrap().totals.tokens.total, 40.0);
}

/// ts: a turn's usage recorded as one batch leaves the same ledger as recording each message, and skips a message it cannot read
///
/// A message is typed here, so none is unreadable; one without usage is still a request.
#[test]
fn a_turn_recorded_as_one_batch_leaves_the_same_ledger_as_each_message() {
    let (batched, single) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let turn = [
        message("test", "one", StopReason::Stop, NOON, 10.0),
        message("test", "two", StopReason::ToolUse, NOON, 10.0),
        message("test", "one", StopReason::Aborted, NOON, 0.0),
        message("ollama", "local", StopReason::Error, NOON, 10.0),
        message("test", "one", StopReason::Length, NOON + DAY, 0.0),
        message("test", "one", StopReason::Stop, NOON, 10.0),
    ];
    for dir in [&batched, &single] {
        record_attempt(dir.path(), "attempt", unmetered("advisor", UsageRequestStatus::Failed)).unwrap();
    }
    record_usages(batched.path(), "chat", &turn).unwrap();
    for one in &turn {
        record_usages(single.path(), "chat", std::slice::from_ref(one)).unwrap();
    }
    assert_eq!(saved(batched.path()), saved(single.path()));
    assert_eq!(requests(batched.path()), 7.0);
    let accounted = saved(batched.path()).get(ACCOUNTED_ATTEMPTS).and_then(Value::as_array).unwrap().len();
    assert_eq!(accounted, 1, "a turn keeps what the advisor counted");

    let empty = tempfile::tempdir().unwrap();
    record_usages(empty.path(), "chat", &[]).unwrap();
    assert!(!empty.path().join("usage.json").exists());
}

/// rust-only: main's server calls every refresh failed (`usage-ledger.ts:41-44`), its desktop does not.
#[test]
fn a_cache_refresh_that_ends_at_its_one_token_did_not_fail() {
    let cut_off = message("test", "test", StopReason::Length, NOON, 10.0);
    assert_eq!(usage_record_for("cache-warm", &cut_off).status, UsageRequestStatus::Completed);
    assert_eq!(usage_record_for("chat", &cut_off).status, UsageRequestStatus::Failed);
}

/// rust-only: `tails` is a map by `agentDir` (`usage-ledger.ts:21`, `:121`). With one lock for all of
/// them a stopped chat waited for the disks of every other profile before it was free again.
#[test]
fn one_profiles_slow_disk_holds_up_no_other_profile() {
    struct Slow<'a> {
        dir: &'a Path,
        writing: mpsc::Sender<()>,
        go_on: Mutex<mpsc::Receiver<()>>,
    }
    impl LedgerFile for Slow<'_> {
        fn read(&self) -> Result<Value, String> {
            AgentLedger(self.dir).read()
        }
        fn write(&self, ledger: Value) -> Result<(), String> {
            self.writing.send(()).unwrap();
            lock(&self.go_on).recv().unwrap();
            AgentLedger(self.dir).write(ledger)
        }
    }
    let (slow, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let said = [message("test", "test", StopReason::Stop, NOON, 10.0)];
    let (writing, is_writing) = mpsc::channel();
    let (release, go_on) = mpsc::channel();
    std::thread::scope(|scope| {
        let (dir, said) = (slow.path(), &said);
        let go_on = Mutex::new(go_on);
        scope.spawn(move || {
            let records = [usage_record_for("chat", &said[0])];
            assert!(record_batch(dir, &Slow { dir, writing, go_on }, &records).is_ok());
        });
        is_writing.recv().unwrap();
        let (counted, is_counted) = mpsc::channel();
        let dir = other.path();
        scope.spawn(move || counted.send(record_usages(dir, "chat", said)).unwrap());
        let answer = is_counted.recv_timeout(std::time::Duration::from_secs(5));
        release.send(()).unwrap();
        assert_eq!(answer, Ok(Ok(())), "the other profile waits for the slow one");
    });
    assert_eq!((requests(slow.path()), requests(other.path())), (1.0, 1.0));
}

/// The ledger of a disk that fails once: at one read, or at the sync after a write.
struct Flaky<'a> {
    dir: &'a Path,
    reads: Cell<usize>,
    /// Which read fails, counted from 1.
    failing_read: usize,
    writes: Cell<usize>,
    sync_fails: bool,
}

impl<'a> Flaky<'a> {
    fn new(dir: &'a Path, failing_read: usize, sync_fails: bool) -> Self {
        Self { dir, reads: Cell::new(0), failing_read, writes: Cell::new(0), sync_fails }
    }
}

impl LedgerFile for Flaky<'_> {
    fn read(&self) -> Result<Value, String> {
        self.reads.set(self.reads.get() + 1);
        if self.reads.get() == self.failing_read { Err("EIO".to_owned()) } else { AgentLedger(self.dir).read() }
    }

    fn write(&self, ledger: Value) -> Result<(), String> {
        self.writes.set(self.writes.get() + 1);
        if !self.sync_fails {
            return AgentLedger(self.dir).write(ledger);
        }
        let (clock, ids): (Arc<dyn Clock>, Arc<dyn IdSource>) = (Arc::new(SystemClock::new()), Arc::new(RandomIds));
        let sync_directory: aiden_fs::store::DirectorySync = Arc::new(|_| Err(io::Error::other("EIO")));
        let file = usage_store_file(self.dir, StoreSeams { clock, ids, sync_directory: Some(sync_directory) });
        file.save(ledger, &|| true).map_err(|error| error.to_string())
    }
}

/// ts: a turn's usage batch survives a transient ledger failure without losing or doubling records
///
/// Main also fails the release of the lease after the write. Here a release cannot fail a write.
#[test]
fn a_batch_survives_a_transient_failure_without_losing_or_doubling_records() {
    let said = ["one", "two", "three"].map(|model| message("test", model, StopReason::Stop, NOON, 10.0));
    let records = said.map(|message| usage_record_for("chat", &message));
    let expected = tempfile::tempdir().unwrap();
    record_batch(expected.path(), &AgentLedger(expected.path()), &records).unwrap();
    let expected = saved(expected.path());
    // (which read fails, whether the sync fails, writes, whether it is reported)
    let cases = [(1, false, 3, false), (0, true, 1, false), (2, true, 1, true)];
    for (failing_read, sync_fails, writes, reported) in cases {
        let dir = tempfile::tempdir().unwrap();
        let file = Flaky::new(dir.path(), failing_read, sync_fails);
        let written = record_batch(dir.path(), &file, &records);
        let what = format!("read {failing_read} fails, sync fails: {sync_fails}");
        assert_eq!(written.is_err(), reported, "{what}: {written:?}");
        assert_eq!(file.writes.get(), writes, "{what}");
        assert_eq!(saved(dir.path()), expected, "{what}");
        assert_eq!(requests(dir.path()), 3.0, "{what}");
    }
}

/// ts: advisor attempt accounting keeps recording usage past any number of attempts
#[test]
fn attempt_accounting_keeps_recording_past_any_number_of_attempts() {
    let dir = tempfile::tempdir().unwrap();
    let mut ledger = UsageDatabase::default().to_value();
    let seeded = (0..100_000).map(|index| Value::from(format!("{index:064x}").as_str())).collect();
    ledger.as_object_mut().unwrap().insert(ACCOUNTED_ATTEMPTS, Value::Array(seeded));
    std::fs::write(dir.path().join("usage.json"), aiden_json::to_string(&ledger)).unwrap();
    for attempt in ["fresh", "fresh", "another", "another"] {
        record_attempt(dir.path(), attempt, unmetered("advisor", UsageRequestStatus::Failed)).unwrap();
    }
    assert_eq!(requests(dir.path()), 2.0);
    let kept = saved(dir.path()).get(ACCOUNTED_ATTEMPTS).and_then(Value::as_array).unwrap().len();
    assert_eq!(kept, ACCOUNTED_ATTEMPT_WINDOW);
}

/// ts: failed advisor attempts retain unknown usage and persist idempotently
#[test]
fn failed_attempts_retain_unknown_usage_and_count_once() {
    let dir = tempfile::tempdir().unwrap();
    let attempt = |id: &str, status| record_attempt(dir.path(), id, unmetered("advisor", status)).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| attempt("one", UsageRequestStatus::Failed));
        }
    });
    attempt("two", UsageRequestStatus::Cancelled);
    let tokens = UsageTokens { input: 1.0, output: 1.0, total: 2.0, ..aiden_limits::usage_store::empty_usage_tokens() };
    let completed = UsageRequestRecord {
        tokens: Some(tokens),
        cost_status: UsageCostStatus::Reported,
        cost_usd: Some(0.01),
        ..unmetered("chat", UsageRequestStatus::Completed)
    };
    record_batch(dir.path(), &AgentLedger(dir.path()), &[completed]).unwrap();
    attempt("one", UsageRequestStatus::Failed);
    let totals = usage_summary(dir.path()).unwrap().totals;
    assert_eq!((totals.requests, totals.failed_requests, totals.cancelled_requests), (3.0, 1.0, 1.0));
    assert_eq!((totals.unmetered_requests, totals.unpriced_hosted_requests), (2.0, 2.0));
}
