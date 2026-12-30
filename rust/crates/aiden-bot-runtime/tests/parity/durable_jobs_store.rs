//! port-of: main/services/durable-jobs/store.test.ts

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Arc;

use aiden_bot_runtime::durable_jobs::{
    DurableJobAction, DurableJobCheckpoint, DurableJobInput, DurableJobRecovery, DurableJobSnapshot, DurableJobState,
    DurableJobStore, DurableJobStoreOptions, JOB_LIMITS, JobError, JobErrorCode, JobInterrupt, JobMode, LEASE_MS,
    RecoveryEvidence,
};
use aiden_core::{EnvSnapshot, FakeClock};
use pretty_assertions::assert_eq;

use crate::durable_jobs_support::{Fixture, checkpoint, checkpoint_at, control, evidence, input, input_for};

#[track_caller]
fn refused<T>(result: Result<T, JobError>, code: JobErrorCode) {
    assert_eq!(result.err().map(|error| error.code), Some(code));
}

fn stop(job: &DurableJobSnapshot, turn: &str) -> JobInterrupt {
    JobInterrupt {
        actor: "actor".to_owned(),
        key: "stop".to_owned(),
        job_id: job.id.clone(),
        expected_revision: job.revision,
        turn_id: turn.to_owned(),
    }
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// ts: admission is durable, deduplicated, profile-bound and reserves one unresolved chat
#[test]
fn admission_is_durable_deduplicated_profile_bound_and_reserves_one_unresolved_chat() {
    let f = Fixture::new();
    let vacuum: i64 = f.raw().query_row("PRAGMA auto_vacuum", [], |row| row.get(0)).unwrap();
    assert_eq!(vacuum, 2);
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    let other = f.open();
    assert_eq!(other.enqueue(&input(), "actor", "key").unwrap(), job);
    let changed = DurableJobInput { model_id: "other".to_owned(), ..input() };
    refused(other.enqueue(&changed, "actor", "key"), JobErrorCode::Conflict);
    refused(other.enqueue(&input(), "actor", "new-key"), JobErrorCode::Conflict);
    let foreign = DurableJobInput { profile_id: "other".to_owned(), ..input() };
    refused(other.enqueue(&foreign, "actor", "new-key"), JobErrorCode::Unsafe);
    refused(
        DurableJobStore::open(DurableJobStoreOptions::new(
            f.root.path().to_path_buf(),
            "other",
            Arc::new(f.clock.clone()),
        )),
        JobErrorCode::Unsafe,
    );
    assert_eq!(other.get(&job.id).unwrap().state, DurableJobState::Admitting);
}

/// ts: two connections claim once, renew without public revision, and fence takeover
#[test]
fn two_connections_claim_once_renew_without_public_revision_and_fence_takeover() {
    let f = Fixture::new();
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    let other = f.open();
    let first = f.store.claim("one").unwrap().unwrap();
    assert_eq!(other.claim("two").unwrap(), None);
    let revision = other.get(&job.id).unwrap().revision;
    f.clock.set_now_ms(20_000);
    f.store.heartbeat(&first.lease).unwrap();
    assert_eq!(other.get(&job.id).unwrap().revision, revision);
    f.clock.set_now_ms(80_000);
    refused(f.store.heartbeat(&first.lease), JobErrorCode::LostLease);
    let second = other.claim("two").unwrap().unwrap();
    assert!(second.lease.fence > first.lease.fence);
    refused(f.store.checkpoint(&first.lease, &checkpoint()), JobErrorCode::LostLease);
    refused(f.store.settle(&first.lease, &evidence(DurableJobRecovery::Completed)), JobErrorCode::LostLease);
    refused(f.store.admitted(&first.lease, &checkpoint()), JobErrorCode::LostLease);
    assert_eq!(other.get(&job.id).unwrap().result_ref, None);
}

/// ts: expired owner cannot renew or execute before another claimant arrives
#[test]
fn expired_owner_cannot_renew_or_execute_before_another_claimant_arrives() {
    let f = Fixture::new();
    f.store.enqueue(&input(), "actor", "key").unwrap();
    let lease = f.store.claim("one").unwrap().unwrap().lease;
    f.clock.set_now_ms(1_000 + LEASE_MS);
    refused(f.store.assert_lease(&lease, false), JobErrorCode::LostLease);
    refused(f.store.begin_execution(&lease, JobMode::Start), JobErrorCode::LostLease);
    refused(f.store.heartbeat(&lease), JobErrorCode::LostLease);
}

/// ts: persisted high-water clock prevents backward-clock resurrection
#[test]
fn persisted_high_water_clock_prevents_backward_clock_resurrection() {
    let f = Fixture::new();
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    let lease = f.store.claim("one").unwrap().unwrap().lease;
    f.clock.set_now_ms(100_000);
    f.get(&job);
    f.clock.set_now_ms(1_001);
    let other = f.open();
    refused(other.heartbeat(&lease), JobErrorCode::LostLease);
    assert!(other.claim("two").unwrap().is_some());
}

/// ts: global concurrent lease bound is shared by connections
#[test]
fn global_concurrent_lease_bound_is_shared_by_connections() {
    let f = Fixture::with_limit(1);
    f.store.enqueue(&input(), "actor", "key").unwrap();
    f.store.enqueue(&input_for("other", "m2", "t2"), "actor", "key2").unwrap();
    let other = f.open();
    let first = f.store.claim("one").unwrap().unwrap();
    assert_eq!(other.claim("two").unwrap(), None);
    f.store.settle(&first.lease, &evidence(DurableJobRecovery::Completed)).unwrap();
    assert_eq!(other.claim("two").unwrap().unwrap().job.input.chat_id, "other");
}

/// ts: dispatch marker and attempt commit before execution; reclaim does not create an attempt
#[test]
fn dispatch_marker_and_attempt_commit_before_execution_reclaim_does_not_create_an_attempt() {
    let f = Fixture::new();
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    let first = f.store.claim("one").unwrap().unwrap();
    f.store.admitted(&first.lease, &checkpoint()).unwrap();
    assert_eq!(f.store.begin_execution(&first.lease, JobMode::Start).unwrap().execution_count, 1);
    f.clock.set_now_ms(100_000);
    let next = f.open().claim("two").unwrap().unwrap();
    assert_eq!(next.job.execution_count, 1);
    assert_eq!(f.store.attempts(&job.id).unwrap().len(), 1);
    refused(f.store.begin_execution(&next.lease, JobMode::Start), JobErrorCode::Unsafe);
}

/// ts: ${action} receipt fences old callbacks and survives reopen
#[test]
fn every_control_receipt_fences_old_callbacks_and_survives_reopen() {
    for (action, ended) in [
        (Some(DurableJobAction::Pause), DurableJobState::Paused),
        (Some(DurableJobAction::Cancel), DurableJobState::Cancelled),
        (None, DurableJobState::Interrupted),
    ] {
        let f = Fixture::new();
        f.store.enqueue(&input(), "actor", "key").unwrap();
        let first = f.store.claim("one").unwrap().unwrap();
        let request = |store: &DurableJobStore| match action {
            Some(action) => store.control(&control(&first.job, "control", action)),
            None => store.interrupt(&stop(&first.job, "turn")),
        };
        let result = request(&f.store).unwrap();
        refused(f.store.admitted(&first.lease, &checkpoint()), JobErrorCode::LostLease);
        let other = f.open();
        assert_eq!(request(&other).unwrap(), result);
        let next = other.claim("two").unwrap().unwrap();
        other.settle(&next.lease, &evidence(DurableJobRecovery::NotStarted)).unwrap();
        assert_eq!(f.get(&first.job).state, ended);
        assert_eq!(other.claim("three").unwrap(), None);
    }
}

/// ts: stale controls, wrong turn and changed idempotency payload cannot change work
#[test]
fn stale_controls_wrong_turn_and_changed_idempotency_payload_cannot_change_work() {
    let f = Fixture::new();
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    refused(f.store.interrupt(&stop(&job, "another-turn")), JobErrorCode::Conflict);
    f.store.control(&control(&job, "control", DurableJobAction::Pause)).unwrap();
    refused(f.store.control(&control(&job, "control", DurableJobAction::Cancel)), JobErrorCode::Conflict);
    refused(f.store.control(&control(&job, "new-key", DurableJobAction::Cancel)), JobErrorCode::Conflict);
}

/// ts: unknown evidence stays unresolved after cancel and cannot be resumed or retried
#[test]
fn unknown_evidence_stays_unresolved_after_cancel_and_cannot_be_resumed_or_retried() {
    let f = Fixture::new();
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    let unknown = evidence(DurableJobRecovery::Unknown);
    f.store.settle(&f.store.claim("one").unwrap().unwrap().lease, &unknown).unwrap();
    for (key, action) in [("resume", DurableJobAction::Resume), ("retry", DurableJobAction::Retry)] {
        refused(f.store.control(&control(&f.get(&job), key, action)), JobErrorCode::Unsafe);
    }
    f.store.control(&control(&f.get(&job), "cancel", DurableJobAction::Cancel)).unwrap();
    f.store.settle(&f.store.claim("two").unwrap().unwrap().lease, &unknown).unwrap();
    assert_eq!(f.get(&job).state, DurableJobState::NeedsAttention);
    refused(f.store.enqueue(&input(), "actor", "replacement"), JobErrorCode::Conflict);
}

/// ts: completed evidence wins a cancellation race without losing its receipt
#[test]
fn completed_evidence_wins_a_cancellation_race_without_losing_its_receipt() {
    let f = Fixture::new();
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    f.store.control(&control(&job, "cancel", DurableJobAction::Cancel)).unwrap();
    let lease = f.store.claim("one").unwrap().unwrap().lease;
    f.store.settle(&lease, &evidence(DurableJobRecovery::Completed)).unwrap();
    assert_eq!(f.get(&job).state, DurableJobState::Succeeded);
    assert_eq!(f.get(&job).result_ref.as_deref(), Some("assistant-result"));
}

/// ts: ${kind} releases the worker lease without granting continuation
#[test]
fn waiting_releases_the_worker_lease_without_granting_continuation() {
    for (kind, state) in [
        (DurableJobRecovery::WaitingApproval, DurableJobState::WaitingApproval),
        (DurableJobRecovery::WaitingInput, DurableJobState::WaitingInput),
    ] {
        let f = Fixture::new();
        let job = f.store.enqueue(&input(), "actor", "key").unwrap();
        f.store.settle(&f.store.claim("one").unwrap().unwrap().lease, &evidence(kind)).unwrap();
        let waiting = f.get(&job);
        assert_eq!(waiting.state, state);
        assert_eq!(waiting.wait_id.as_deref(), Some("approval-1"));
        assert_eq!(f.store.claim("two").unwrap(), None);
        refused(f.store.control(&control(&waiting, "resume", DurableJobAction::Resume)), JobErrorCode::Unsafe);
    }
}

/// ts: failed commit rolls back admission, dispatch and Stop acknowledgments
#[test]
fn failed_commit_rolls_back_admission_dispatch_and_stop_acknowledgments() {
    let f = Fixture::new();
    #[track_caller]
    fn disk_failure<T>(result: Result<T, JobError>) {
        assert!(result.err().unwrap().message.contains("disk failure"));
    }
    f.fail_writes(true);
    disk_failure(f.store.enqueue(&input(), "actor", "key"));
    f.fail_writes(false);
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    let claim = f.store.claim("one").unwrap().unwrap();
    f.store.admitted(&claim.lease, &checkpoint()).unwrap();
    let before = f.get(&job);
    f.fail_writes(true);
    disk_failure(f.store.begin_execution(&claim.lease, JobMode::Start));
    disk_failure(f.store.interrupt(&stop(&before, "turn")));
    f.fail_writes(false);
    assert_eq!(f.open().get(&job.id).unwrap(), before);
    assert!(f.store.attempts(&job.id).unwrap().is_empty());
}

/// ts: private database and sidecars are repaired; symlinks and unsupported schemas fail closed
#[test]
fn private_database_and_sidecars_are_repaired_symlinks_and_unsupported_schemas_fail_closed() {
    let f = Fixture::new();
    f.store.enqueue(&input(), "actor", "key").unwrap();
    let root = f.root.path();
    let files = || std::fs::read_dir(root).unwrap().map(|entry| entry.unwrap().path()).collect::<Vec<PathBuf>>();
    let chmod = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    chmod(root, 0o755);
    assert!(files().len() > 1, "the write-ahead log is beside the database");
    files().iter().for_each(|path| chmod(path, 0o666));
    f.open();
    assert_eq!(mode(root), 0o700);
    for path in files() {
        assert_eq!(mode(&path), 0o600, "{}", path.display());
    }
    let alias = root.join("alias");
    symlink(root, &alias).unwrap();
    refused(
        DurableJobStore::open(DurableJobStoreOptions::new(alias, "profile", Arc::new(f.clock.clone()))),
        JobErrorCode::Unsafe,
    );
    f.raw().execute_batch("PRAGMA user_version=99").unwrap();
    assert!(f.try_open().err().unwrap().message.contains("Unsupported"));
}

/// ts: corrupt database is preserved rather than replaced
#[test]
fn corrupt_database_is_preserved_rather_than_replaced() {
    let f = Fixture::new();
    f.store.close();
    let file = f.root.path().join("jobs-v1.sqlite");
    std::fs::write(&file, "not a database").unwrap();
    assert!(f.try_open().is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "not a database");
}

/// ts: input and persisted record validation fail closed
#[test]
fn input_and_persisted_record_validation_fail_closed() {
    let f = Fixture::new();
    let bad = DurableJobInput { input_digest: "bad".to_owned(), ..input() };
    refused(f.store.enqueue(&bad, "actor", "key"), JobErrorCode::Invalid);
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    let stored = serde_json::to_value(&job).unwrap();
    let damage: [fn(&mut serde_json::Map<String, serde_json::Value>); 3] = [
        |record| drop(record.insert("version".to_owned(), 2.into())),
        |record| drop(record.insert("extra".to_owned(), true.into())),
        |record| drop(record.remove("waitId")),
    ];
    for change in damage {
        let mut record = stored.clone();
        change(record.as_object_mut().unwrap());
        f.raw().execute("UPDATE jobs SET data=? WHERE id=?", [&record.to_string(), &job.id]).unwrap();
        refused(f.store.get(&job.id), JobErrorCode::Invalid);
    }
}

/// ts: event history is bounded and checkpoint references cannot cross input ownership
#[test]
fn event_history_is_bounded_and_checkpoint_references_cannot_cross_input_ownership() {
    let f = Fixture::new();
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    let lease = f.store.claim("one").unwrap().unwrap().lease;
    let foreign = DurableJobCheckpoint { input_message_id: "foreign".to_owned(), ..checkpoint() };
    refused(f.store.admitted(&lease, &foreign), JobErrorCode::Unsafe);
    f.store.admitted(&lease, &checkpoint()).unwrap();
    f.store.begin_execution(&lease, JobMode::Start).unwrap();
    for index in 0..70 {
        f.store.checkpoint(&lease, &checkpoint_at(&format!("head-{index}"))).unwrap();
    }
    let events = f.store.events(&job.id, 0).unwrap();
    assert_eq!(events.len() as i64, JOB_LIMITS.events_per_job);
    assert_eq!(f.store.events(&job.id, events[60].sequence).unwrap(), events[61..]);
    assert_eq!(f.get(&job).checkpoint.unwrap().head_id, "head-69");
}

/// ts: observing expiry on a rejected write cannot revive the lease after clock rollback and reopen
#[test]
fn observing_expiry_on_a_rejected_write_cannot_revive_the_lease_after_clock_rollback_and_reopen() {
    let f = Fixture::new();
    f.store.enqueue(&input(), "actor", "key").unwrap();
    let lease = f.store.claim("old").unwrap().unwrap().lease;
    f.clock.set_now_ms(100_000);
    refused(f.store.heartbeat(&lease), JobErrorCode::LostLease);
    f.clock.set_now_ms(1_001);
    refused(f.open().assert_lease(&lease, false), JobErrorCode::LostLease);
}

/// ts: cancel intent cannot be downgraded to pause or Stop
#[test]
fn cancel_intent_cannot_be_downgraded_to_pause_or_stop() {
    let f = Fixture::new();
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    let cancelled = f.store.control(&control(&job, "cancel", DurableJobAction::Cancel)).unwrap();
    refused(f.store.control(&control(&cancelled, "pause", DurableJobAction::Pause)), JobErrorCode::Conflict);
    refused(f.store.interrupt(&stop(&cancelled, "turn")), JobErrorCode::Conflict);
}

/// ts: new admission keys cannot reuse a terminal run's transcript/turn identity
#[test]
fn new_admission_keys_cannot_reuse_a_terminal_runs_transcript_turn_identity() {
    let f = Fixture::new();
    f.store.enqueue(&input(), "actor", "key").unwrap();
    let lease = f.store.claim("owner").unwrap().unwrap().lease;
    f.store.settle(&lease, &evidence(DurableJobRecovery::Completed)).unwrap();
    assert!(f.store.enqueue(&input(), "actor", "new-key").is_err());
    assert!(f.store.enqueue(&input_for("chat", "new-message", "turn"), "actor", "new-key").is_err());
    f.store.enqueue(&input_for("chat", "new-message", "new-turn"), "actor", "new-key").unwrap();
}

/// ts: bounded SQLite contention rejects without partial admission and can retry
#[test]
fn bounded_sqlite_contention_rejects_without_partial_admission_and_can_retry() {
    let f = Fixture::new();
    let raw = f.raw();
    raw.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(f.store.enqueue(&input(), "actor", "key").err().unwrap().message.contains("locked"));
    raw.execute_batch("ROLLBACK").unwrap();
    f.store.enqueue(&input(), "actor", "key").unwrap();
}

/// rust-only: a backup holds the file for a moment, and the job is still admitted.
#[test]
fn a_short_lock_of_another_program_only_delays_a_job() {
    let f = Fixture::new();
    let store = &f.store;
    let raw = f.raw();
    raw.execute_batch("BEGIN IMMEDIATE").unwrap();
    std::thread::scope(|scope| {
        let (done, answer) = std::sync::mpsc::channel();
        scope.spawn(move || done.send(store.enqueue(&input(), "actor", "key").map(|_| ())));
        let early = answer.recv_timeout(std::time::Duration::from_millis(400));
        assert!(early.is_err(), "it waits for the lock: {early:?}");
        raw.execute_batch("ROLLBACK").unwrap();
        answer.recv().unwrap().unwrap();
    });
}

/// ts: independent profile roots do not share leases, receipts or reservations
#[test]
fn independent_profile_roots_do_not_share_leases_receipts_or_reservations() {
    let (f, g) = (Fixture::with_limit(1), Fixture::with_limit(1));
    let first = f.store.enqueue(&input(), "actor", "key").unwrap();
    let second = g.store.enqueue(&input(), "actor", "key").unwrap();
    assert_ne!(first.id, second.id);
    assert!(f.store.claim("one").unwrap().is_some());
    assert!(g.store.claim("one").unwrap().is_some());
}

/// Set for a child that opens the ledger in this folder.
const CHILD_ROOT: &str = "AIDEN_JOB_TEST_ROOT";
const CHILD_ROLE: &str = "AIDEN_JOB_TEST_ROLE";

/// A second process holding the same ledger; it answers on stdout and acts when stdin says so.
pub struct LedgerProcess {
    child: Child,
    replies: BufReader<ChildStdout>,
}

impl LedgerProcess {
    pub fn spawn(root: &Path, role: &str) -> Self {
        let module = module_path!().split_once("::").map_or("", |(_, module)| module);
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("{module}::ledger_process"), "--test-threads=1", "--nocapture"])
            .env(CHILD_ROOT, root)
            .env(CHILD_ROLE, role)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let replies = BufReader::new(child.stdout.take().unwrap());
        Self { child, replies }
    }

    /// The child's next reply, past the test runner's own output.
    pub fn reply(&mut self) -> String {
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(self.replies.read_line(&mut line).unwrap(), 0, "the ledger process ended early");
            if let Some((_, reply)) = line.split_once("JOB ") {
                return reply.trim().to_owned();
            }
        }
    }

    fn go(&mut self) {
        self.child.stdin.as_mut().unwrap().write_all(b"go\n").unwrap();
    }

    /// SIGKILL: nothing in the child gets to clean up.
    pub fn kill(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

impl Drop for LedgerProcess {
    fn drop(&mut self) {
        self.kill();
    }
}

/// What a [`LedgerProcess`] runs; does nothing in an ordinary test run.
#[test]
fn ledger_process() {
    let env = EnvSnapshot::capture([CHILD_ROOT, CHILD_ROLE]);
    let Some(root) = env.get(CHILD_ROOT) else { return };
    let clock = Arc::new(FakeClock::new(1_000));
    let store = DurableJobStore::open(DurableJobStoreOptions::new(root.into(), "profile", clock)).unwrap();
    let wait = || std::io::stdin().read_line(&mut String::new()).unwrap();
    if env.get(CHILD_ROLE) == Some("dispatch") {
        let lease = store.claim("killed-process").unwrap().unwrap().lease;
        store.admitted(&lease, &checkpoint()).unwrap();
        store.begin_execution(&lease, JobMode::Start).unwrap();
        println!("JOB dispatched");
        wait();
        return;
    }
    println!("JOB ready");
    wait();
    let claimed = store.claim(&std::process::id().to_string());
    println!("JOB {}", claimed.unwrap().map_or("none", |_| "claimed"));
}

/// ts: simultaneous process contenders admit exactly one SQL owner
#[test]
fn simultaneous_process_contenders_admit_exactly_one_sql_owner() {
    let f = Fixture::new();
    f.store.enqueue(&input(), "actor", "key").unwrap();
    let mut contenders = [(); 2].map(|()| LedgerProcess::spawn(f.root.path(), "claim"));
    for contender in &mut contenders {
        assert_eq!(contender.reply(), "ready");
    }
    contenders.iter_mut().for_each(LedgerProcess::go);
    let mut replies = contenders.each_mut().map(LedgerProcess::reply);
    replies.sort();
    assert_eq!(replies, ["claimed", "none"]);
}

/// ts: completed history and receipts do not exhaust active admission/control quotas
#[test]
fn completed_history_and_receipts_do_not_exhaust_active_admission_control_quotas() {
    let f = Fixture::new();
    let first = f.store.enqueue(&input(), "actor", "key").unwrap();
    let lease = f.store.claim("one").unwrap().unwrap().lease;
    let completed = f.store.settle(&lease, &evidence(DurableJobRecovery::Completed)).unwrap();
    let raw = f.raw();
    raw.execute_batch("BEGIN IMMEDIATE").unwrap();
    for index in 1..JOB_LIMITS.unresolved_jobs {
        let job = DurableJobSnapshot {
            id: format!("history-{index}"),
            input: input_for(
                &format!("old-chat-{index}"),
                &format!("old-message-{index}"),
                &format!("old-turn-{index}"),
            ),
            ..completed.clone()
        };
        raw.execute(
            "INSERT INTO jobs VALUES(?,?,'succeeded',?,NULL,NULL,NULL,0,?)",
            rusqlite::params![job.id, job.input.chat_id, job.revision, serde_json::to_string(&job).unwrap()],
        )
        .unwrap();
    }
    let response = serde_json::to_string(&completed).unwrap();
    for index in 0..JOB_LIMITS.unresolved_controls {
        raw.execute("INSERT INTO controls VALUES('actor',?,'old',?)", [&format!("old-control-{index}"), &response])
            .unwrap();
    }
    raw.execute_batch("COMMIT").unwrap();

    let next = f.store.enqueue(&input_for("chat", "new-message", "new-turn"), "actor", "new-key").unwrap();
    f.store.control(&control(&next, "new-control", DurableJobAction::Pause)).unwrap();
    assert_eq!(f.store.enqueue(&input(), "actor", "key").unwrap().id, first.id);
    let changed = DurableJobInput { model_id: "other".to_owned(), ..input() };
    refused(f.store.enqueue(&changed, "actor", "key"), JobErrorCode::Conflict);
}

/// ts: ${action} preserves the prior settled execution attempt
#[test]
fn a_continuation_preserves_the_prior_settled_execution_attempt() {
    for (action, kind) in [
        (DurableJobAction::Resume, DurableJobRecovery::Checkpoint),
        (DurableJobAction::Retry, DurableJobRecovery::FailedSafe),
    ] {
        let f = Fixture::new();
        let job = f.store.enqueue(&input(), "actor", "key").unwrap();
        let lease = f.store.claim("one").unwrap().unwrap().lease;
        f.store.admitted(&lease, &checkpoint()).unwrap();
        f.store.begin_execution(&lease, JobMode::Start).unwrap();
        let settled = f.store.settle(&lease, &evidence(kind)).unwrap();
        let attempts = f.store.attempts(&job.id).unwrap();
        assert_eq!(attempts[0].finished_at, Some(1_000));
        f.clock.set_now_ms(2_000);
        f.store.control(&control(&settled, "continue", action)).unwrap();
        assert_eq!(f.store.attempts(&job.id).unwrap(), attempts);
    }
}

/// ts: control requests do not finish an unsettled execution attempt
#[test]
fn control_requests_do_not_finish_an_unsettled_execution_attempt() {
    let f = Fixture::new();
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    let lease = f.store.claim("one").unwrap().unwrap().lease;
    f.store.admitted(&lease, &checkpoint()).unwrap();
    let running = f.store.begin_execution(&lease, JobMode::Start).unwrap();
    f.store.control(&control(&running, "pause", DurableJobAction::Pause)).unwrap();
    assert_eq!(f.store.attempts(&job.id).unwrap()[0].finished_at, None);
    let lease = f.store.claim("two").unwrap().unwrap().lease;
    f.store.settle(&lease, &evidence(DurableJobRecovery::Checkpoint)).unwrap();
    assert_eq!(f.store.attempts(&job.id).unwrap()[0].outcome.as_deref(), Some("paused"));
}

/// ts: checkpoint input mismatch is an integrity failure, not lease loss
#[test]
fn checkpoint_input_mismatch_is_an_integrity_failure_not_lease_loss() {
    let f = Fixture::new();
    f.store.enqueue(&input(), "actor", "key").unwrap();
    let lease = f.store.claim("one").unwrap().unwrap().lease;
    f.store.admitted(&lease, &checkpoint()).unwrap();
    f.store.begin_execution(&lease, JobMode::Start).unwrap();
    let other = DurableJobCheckpoint { input_message_id: "other-message".to_owned(), ..checkpoint() };
    refused(f.store.checkpoint(&lease, &other), JobErrorCode::Unsafe);
}

/// ts: failed-safe evidence requires a checkpoint for an admissible retry
#[test]
fn failed_safe_evidence_requires_a_checkpoint_for_an_admissible_retry() {
    let f = Fixture::new();
    f.store.enqueue(&input(), "actor", "key").unwrap();
    let lease = f.store.claim("one").unwrap().unwrap().lease;
    let bare = RecoveryEvidence::bare(DurableJobRecovery::FailedSafe);
    refused(f.store.settle(&lease, &bare), JobErrorCode::Invalid);
}

/// ts: reconciliation without execution preserves a finished attempt
#[test]
fn reconciliation_without_execution_preserves_a_finished_attempt() {
    let f = Fixture::new();
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    let lease = f.store.claim("one").unwrap().unwrap().lease;
    f.store.admitted(&lease, &checkpoint()).unwrap();
    f.store.begin_execution(&lease, JobMode::Start).unwrap();
    let settled = f.store.settle(&lease, &evidence(DurableJobRecovery::Checkpoint)).unwrap();
    let attempts = f.store.attempts(&job.id).unwrap();
    f.clock.set_now_ms(2_000);
    f.store.control(&control(&settled, "cancel", DurableJobAction::Cancel)).unwrap();
    let lease = f.store.claim("two").unwrap().unwrap().lease;
    f.store.settle(&lease, &evidence(DurableJobRecovery::Checkpoint)).unwrap();
    assert_eq!(f.get(&job).state, DurableJobState::Cancelled);
    assert_eq!(f.store.attempts(&job.id).unwrap(), attempts);
}

/// ts: reconciliation lease does not authorize input admission or execution
#[test]
fn reconciliation_lease_does_not_authorize_input_admission_or_execution() {
    let f = Fixture::new();
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    let first = f.store.claim("old").unwrap().unwrap().lease;
    f.store.admitted(&first, &checkpoint()).unwrap();
    let blocked = f.store.settle(&first, &evidence(DurableJobRecovery::StaleAuthority)).unwrap();
    f.store.reconcile(&job.id, blocked.revision).unwrap();
    let lease = f.store.claim("new").unwrap().unwrap().lease;
    refused(f.store.admitted(&lease, &checkpoint()), JobErrorCode::Unsafe);
    refused(f.store.begin_execution(&lease, JobMode::Start), JobErrorCode::Unsafe);
}
