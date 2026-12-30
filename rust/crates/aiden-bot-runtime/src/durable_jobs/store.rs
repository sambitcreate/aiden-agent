//! The SQLite ledger (`durable-jobs/store.ts`): one file per profile, one transaction per call.

use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::Clock;
use aiden_fs::sqlite::{
    apply_sqlite_memory_caps, initialize_sqlite_reclamation, reclaim_sqlite_pages, shrink_sqlite_memory,
    wait_for_sqlite_locks,
};
use rusqlite::{Connection, OptionalExtension as _, Row, params};
use rustix::fs::{Mode, OFlags};

use super::contract::{
    DurableJobAction, DurableJobCheckpoint, DurableJobContinuation, DurableJobInput, DurableJobIntent,
    DurableJobRecovery, DurableJobSnapshot, DurableJobState, JOB_LIMITS, JobError, JobErrorCode, LEASE_MS,
    RecoveryEvidence, digest, ensure, identifier, integer, json,
};
use super::service::JobMode;

const SCHEMA: &str = "
CREATE TABLE metadata (id INTEGER PRIMARY KEY CHECK(id=1), profile TEXT NOT NULL, clock INTEGER NOT NULL);
CREATE TABLE jobs (id TEXT PRIMARY KEY, chat_id TEXT NOT NULL, state TEXT NOT NULL, revision INTEGER NOT NULL,
  lease_id TEXT, lease_owner TEXT, lease_until INTEGER, fence INTEGER NOT NULL, data TEXT NOT NULL);
CREATE UNIQUE INDEX one_unresolved_chat ON jobs(chat_id) WHERE state NOT IN ('succeeded','cancelled');
CREATE INDEX claimable_jobs ON jobs(state, lease_until);
CREATE UNIQUE INDEX unique_input_message ON jobs(json_extract(data, '$.input.messageId'));
CREATE UNIQUE INDEX unique_logical_turn ON jobs(json_extract(data, '$.input.turnId'));
CREATE TABLE admissions (actor TEXT NOT NULL, key TEXT NOT NULL, digest TEXT NOT NULL, job_id TEXT NOT NULL REFERENCES jobs(id), PRIMARY KEY(actor,key));
CREATE TABLE controls (actor TEXT NOT NULL, key TEXT NOT NULL, digest TEXT NOT NULL, response TEXT NOT NULL, PRIMARY KEY(actor,key));
CREATE TABLE events (sequence INTEGER PRIMARY KEY AUTOINCREMENT, job_id TEXT NOT NULL REFERENCES jobs(id), revision INTEGER NOT NULL, state TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE attempts (id TEXT PRIMARY KEY, job_id TEXT NOT NULL REFERENCES jobs(id), started_at INTEGER NOT NULL, finished_at INTEGER, outcome TEXT);
PRAGMA user_version=1;
";

/// One claim on a job. Every write it makes is refused once it expires or is superseded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobLease {
    pub job_id: String,
    pub lease_id: String,
    pub owner: String,
    pub fence: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimedJob {
    pub job: DurableJobSnapshot,
    pub lease: JobLease,
}

/// A person's request to change a job they saw at `expected_revision`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobControl {
    pub actor: String,
    /// The request's own identity: repeating it returns the first answer.
    pub key: String,
    pub job_id: String,
    pub expected_revision: i64,
    pub action: DurableJobAction,
}

/// Stop for one exact turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobInterrupt {
    pub actor: String,
    pub key: String,
    pub job_id: String,
    pub expected_revision: i64,
    pub turn_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobEvent {
    pub sequence: i64,
    pub revision: i64,
    pub state: String,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobAttempt {
    pub id: String,
    pub job_id: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub outcome: Option<String>,
}

/// Runs inside the transaction just before a change commits; an error undoes the change.
pub type BeforeCommit = Arc<dyn Fn() -> Result<(), JobError> + Send + Sync>;

pub struct DurableJobStoreOptions {
    /// The ledger's own private folder.
    pub root: PathBuf,
    pub profile_id: String,
    pub clock: Arc<dyn Clock>,
    /// How many jobs may be held at once, across every connection: 1 to 16.
    pub max_concurrent: i64,
    pub before_commit: Option<BeforeCommit>,
}

impl DurableJobStoreOptions {
    /// Three jobs at once and no commit hook.
    pub fn new(root: PathBuf, profile_id: impl Into<String>, clock: Arc<dyn Clock>) -> Self {
        Self { root, profile_id: profile_id.into(), clock, max_concurrent: 3, before_commit: None }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    dev: u64,
    ino: u64,
}

struct JobRow {
    id: String,
    chat_id: String,
    state: String,
    revision: i64,
    lease_id: Option<String>,
    lease_owner: Option<String>,
    lease_until: Option<i64>,
    fence: i64,
    data: String,
}

impl JobRow {
    const COLUMNS: &'static str = "id,chat_id,state,revision,lease_id,lease_owner,lease_until,fence,data";

    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            chat_id: row.get(1)?,
            state: row.get(2)?,
            revision: row.get(3)?,
            lease_id: row.get(4)?,
            lease_owner: row.get(5)?,
            lease_until: row.get(6)?,
            fence: row.get(7)?,
            data: row.get(8)?,
        })
    }
}

/// What a save does besides writing the record.
#[derive(Clone, Copy, Default)]
struct SaveOptions {
    release_lease: bool,
    finish_attempt: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ControlAction {
    Asked(DurableJobAction),
    Stop,
}

impl ControlAction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Asked(DurableJobAction::Pause) => "pause",
            Self::Asked(DurableJobAction::Resume) => "resume",
            Self::Asked(DurableJobAction::Cancel) => "cancel",
            Self::Asked(DurableJobAction::Retry) => "retry",
            Self::Stop => "stop",
        }
    }
}

/// The job ledger of one profile on one computer.
pub struct DurableJobStore {
    /// `None` once closed.
    db: Mutex<Option<Connection>>,
    options: DurableJobStoreOptions,
    file: PathBuf,
    root_identity: FileIdentity,
    file_identity: FileIdentity,
}

impl DurableJobStore {
    /// Opens the ledger in `options.root`, creating it on first use. A database that is damaged,
    /// newer or another profile's is left as it is and refused.
    pub fn open(options: DurableJobStoreOptions) -> Result<Self, JobError> {
        identifier(&options.profile_id)?;
        ensure(options.root.is_absolute() && (1..=16).contains(&options.max_concurrent), JobErrorCode::Invalid)?;
        DirBuilder::new().recursive(true).mode(0o700).create(&options.root)?;
        let root_identity = private_path(&options.root, true)?;
        let file = options.root.join("jobs-v1.sqlite");
        let created = fs::File::from(rustix::fs::open(
            &file,
            OFlags::CREATE | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        let file_identity = owned_identity(&created.metadata()?, false)?;
        drop(created);

        let store = Self { db: Mutex::new(None), options, file, root_identity, file_identity };
        store.check_files()?;
        let db = Connection::open(&store.file)?;
        store.prepare(&db)?;
        store.check_files()?;
        reclaim_sqlite_pages(&db);
        *store.lock() = Some(db);
        Ok(store)
    }

    fn prepare(&self, db: &Connection) -> Result<(), JobError> {
        wait_for_sqlite_locks(db)?;
        apply_sqlite_memory_caps(db)?;
        initialize_sqlite_reclamation(db)?;
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version != 0 && version != 1 {
            return Err(JobError::new(JobErrorCode::Unsafe, "Unsupported durable-job schema."));
        }
        let fresh = version == 0;
        if fresh && db.prepare("SELECT name FROM sqlite_master WHERE type='table'")?.exists([])? {
            return Err(JobError::new(JobErrorCode::Unsafe, "Unversioned durable-job database."));
        }
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; BEGIN IMMEDIATE;")?;
        let prepared = (|| {
            if fresh {
                db.execute_batch(SCHEMA)?;
                db.execute("INSERT INTO metadata VALUES(1,?,0)", [&self.options.profile_id])?;
            }
            let profile: Option<String> =
                db.query_row("SELECT profile FROM metadata WHERE id=1", [], |row| row.get(0)).optional()?;
            if profile.as_deref() != Some(self.options.profile_id.as_str()) {
                return Err(JobError::new(JobErrorCode::Unsafe, "Job profile mismatch."));
            }
            db.execute_batch("COMMIT")?;
            Ok(())
        })();
        if prepared.is_err() {
            roll_back(db);
        }
        prepared
    }

    fn lock(&self) -> MutexGuard<'_, Option<Connection>> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The ledger is still the files it opened, readable by this account alone.
    fn check_files(&self) -> Result<(), JobError> {
        let root = private_path(&self.options.root, true)?;
        let file = private_path(&self.file, false)?;
        if root != self.root_identity || file != self.file_identity {
            return Err(JobError::new(JobErrorCode::Unsafe, "Job storage identity changed."));
        }
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = self.file.clone().into_os_string();
            sidecar.push(suffix);
            let sidecar = PathBuf::from(sidecar);
            if sidecar.try_exists()? {
                private_path(&sidecar, false)?;
            }
        }
        Ok(())
    }

    fn transaction<T>(&self, operation: impl FnOnce(&Connection, i64) -> Result<T, JobError>) -> Result<T, JobError> {
        let guard = self.lock();
        let db = guard.as_ref().ok_or(JobErrorCode::Closed)?;
        self.check_files()?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        let outcome = self.mutate(db, operation);
        if outcome.is_err() {
            roll_back(db);
        }
        outcome
    }

    fn mutate<T>(
        &self,
        db: &Connection,
        operation: impl FnOnce(&Connection, i64) -> Result<T, JobError>,
    ) -> Result<T, JobError> {
        let sampled = self.options.clock.now_ms();
        integer(sampled)?;
        let previous: i64 = db.query_row("SELECT clock FROM metadata WHERE id=1", [], |row| row.get(0))?;
        integer(previous)?;
        // The stored high-water mark keeps a clock set back from reviving an expired lease.
        let now = sampled.max(previous);
        db.execute("UPDATE metadata SET clock=? WHERE id=1", [now])?;
        db.execute_batch("SAVEPOINT mutation")?;
        let result = operation(db, now).and_then(|value| {
            self.check_files()?;
            if let Some(before_commit) = &self.options.before_commit {
                before_commit()?;
            }
            Ok(value)
        });
        match result {
            Ok(value) => {
                db.execute_batch("RELEASE mutation; COMMIT")?;
                Ok(value)
            }
            Err(error) => {
                // The refused change is undone, but having seen a lease expire must outlive it
                // (and a reopen), so the clock still commits.
                db.execute_batch("ROLLBACK TO mutation; RELEASE mutation; COMMIT")?;
                Err(error)
            }
        }
    }

    fn row(db: &Connection, id: &str) -> Result<JobRow, JobError> {
        identifier(id)?;
        db.query_row(&format!("SELECT {} FROM jobs WHERE id=?", JobRow::COLUMNS), [id], JobRow::read)
            .optional()?
            .ok_or_else(|| JobError::new(JobErrorCode::Invalid, "Unknown durable job."))
    }

    fn snapshot(&self, row: &JobRow) -> Result<DurableJobSnapshot, JobError> {
        let job = DurableJobSnapshot::parse(&row.data)?;
        ensure(
            job.id == row.id
                && job.input.chat_id == row.chat_id
                && job.input.profile_id == self.options.profile_id
                && job.state.as_str() == row.state
                && job.revision == row.revision,
            JobErrorCode::Unsafe,
        )?;
        Ok(job)
    }

    fn save(
        db: &Connection,
        mut job: DurableJobSnapshot,
        now: i64,
        options: SaveOptions,
    ) -> Result<DurableJobSnapshot, JobError> {
        let revision = job.revision;
        job.revision += 1;
        job.updated_at = now;
        job.validate()?;
        let data = json(&job)?;
        ensure(data.len() <= JOB_LIMITS.record_bytes, JobErrorCode::Capacity)?;
        let state = job.state.as_str();
        let release = if options.release_lease { ",lease_id=NULL,lease_owner=NULL,lease_until=NULL" } else { "" };
        let updated = db.execute(
            &format!("UPDATE jobs SET state=?, revision=?, data=? {release} WHERE id=? AND revision=?"),
            params![state, job.revision, data, job.id, revision],
        )?;
        ensure(updated == 1, JobErrorCode::Conflict)?;
        db.execute(
            "INSERT INTO events(job_id,revision,state,at) VALUES(?,?,?,?)",
            params![job.id, job.revision, state, now],
        )?;
        db.execute(
            "DELETE FROM events WHERE job_id=?1 AND sequence NOT IN \
             (SELECT sequence FROM events WHERE job_id=?1 ORDER BY sequence DESC LIMIT ?2)",
            params![job.id, JOB_LIMITS.events_per_job],
        )?;
        if options.finish_attempt
            && let Some(attempt) = &job.attempt_id
        {
            db.execute(
                "UPDATE attempts SET finished_at=?,outcome=? WHERE id=? AND finished_at IS NULL",
                params![now, state, attempt],
            )?;
        }
        Ok(job)
    }

    /// The job `lease` still holds.
    fn owned(&self, db: &Connection, lease: &JobLease, now: i64) -> Result<DurableJobSnapshot, JobError> {
        let row = Self::row(db, &lease.job_id)?;
        ensure(
            row.lease_id.as_ref() == Some(&lease.lease_id)
                && row.lease_owner.as_ref() == Some(&lease.owner)
                && row.fence == lease.fence
                && row.lease_until.is_some_and(|until| until > now),
            JobErrorCode::LostLease,
        )?;
        self.snapshot(&row)
    }

    pub fn get(&self, id: &str) -> Result<DurableJobSnapshot, JobError> {
        self.transaction(|db, _| self.snapshot(&Self::row(db, id)?))
    }

    /// The job's changes after event `after`, oldest first.
    pub fn events(&self, id: &str, after: i64) -> Result<Vec<JobEvent>, JobError> {
        identifier(id)?;
        integer(after)?;
        self.transaction(|db, _| {
            let mut statement = db.prepare(
                "SELECT sequence,revision,state,at FROM events WHERE job_id=? AND sequence>? ORDER BY sequence LIMIT ?",
            )?;
            let events = statement.query_map(params![id, after, JOB_LIMITS.events_per_job], |row| {
                Ok(JobEvent { sequence: row.get(0)?, revision: row.get(1)?, state: row.get(2)?, at: row.get(3)? })
            })?;
            Ok(events.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Every time the job was executed, oldest first.
    pub fn attempts(&self, id: &str) -> Result<Vec<JobAttempt>, JobError> {
        identifier(id)?;
        self.transaction(|db, _| {
            let mut statement = db.prepare(
                "SELECT id,job_id,started_at,finished_at,outcome FROM attempts WHERE job_id=? ORDER BY started_at,id",
            )?;
            let attempts = statement.query_map([id], |row| {
                Ok(JobAttempt {
                    id: row.get(0)?,
                    job_id: row.get(1)?,
                    started_at: row.get(2)?,
                    finished_at: row.get(3)?,
                    outcome: row.get(4)?,
                })
            })?;
            Ok(attempts.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Records the request `key` from `actor` once; repeating it returns the same job.
    pub fn enqueue(&self, input: &DurableJobInput, actor: &str, key: &str) -> Result<DurableJobSnapshot, JobError> {
        input.validate()?;
        identifier(actor)?;
        identifier(key)?;
        ensure(input.profile_id == self.options.profile_id, JobErrorCode::Unsafe)?;
        let fingerprint = digest(input)?;
        self.transaction(|db, now| {
            let previous: Option<(String, String)> = db
                .query_row("SELECT digest,job_id FROM admissions WHERE actor=? AND key=?", [actor, key], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .optional()?;
            if let Some((digest, job_id)) = previous {
                ensure(digest == fingerprint, JobErrorCode::Conflict)?;
                return self.snapshot(&Self::row(db, &job_id)?);
            }
            if db
                .prepare("SELECT id FROM jobs WHERE chat_id=? AND state NOT IN ('succeeded','cancelled')")?
                .exists([&input.chat_id])?
            {
                return Err(JobError::new(JobErrorCode::Conflict, "Chat already has unresolved work."));
            }
            let unresolved: i64 =
                db.query_row("SELECT count(*) FROM jobs WHERE state NOT IN ('succeeded','cancelled')", [], |row| {
                    row.get(0)
                })?;
            ensure(unresolved < JOB_LIMITS.unresolved_jobs, JobErrorCode::Capacity)?;
            let job = DurableJobSnapshot {
                version: 1,
                id: fresh_id(),
                input: input.clone(),
                state: DurableJobState::Admitting,
                intent: DurableJobIntent::None,
                revision: 0,
                created_at: now,
                updated_at: now,
                recovery: DurableJobRecovery::NotStarted,
                checkpoint: None,
                result_ref: None,
                wait_id: None,
                dispatched: false,
                execution_count: 0,
                attempt_id: None,
                continuation: DurableJobContinuation::None,
                pending_reconciliation: true,
            };
            db.execute(
                "INSERT INTO jobs VALUES(?,?,?,?,NULL,NULL,NULL,0,?)",
                params![job.id, input.chat_id, job.state.as_str(), job.revision, json(&job)?],
            )?;
            db.execute("INSERT INTO admissions VALUES(?,?,?,?)", params![actor, key, fingerprint, job.id])?;
            Self::save(db, job, now, SaveOptions::default())
        })
    }

    /// Takes the oldest job that needs an owner, unless the concurrency limit is reached.
    pub fn claim(&self, owner: &str) -> Result<Option<ClaimedJob>, JobError> {
        identifier(owner)?;
        self.transaction(|db, now| {
            let active: i64 = db.query_row("SELECT count(*) FROM jobs WHERE lease_until>?", [now], |row| row.get(0))?;
            if active >= self.options.max_concurrent {
                return Ok(None);
            }
            let rows: Vec<JobRow> = db
                .prepare(&format!(
                    "SELECT {} FROM jobs WHERE state NOT IN ('succeeded','cancelled') \
                     AND (lease_until IS NULL OR lease_until<=?) ORDER BY rowid",
                    JobRow::COLUMNS
                ))?
                .query_map([now], JobRow::read)?
                .collect::<rusqlite::Result<_>>()?;
            for row in rows {
                let mut job = self.snapshot(&row)?;
                let runnable = matches!(
                    job.state,
                    DurableJobState::Queued | DurableJobState::Admitting | DurableJobState::Running
                );
                if !job.pending_reconciliation && !runnable {
                    continue;
                }
                let lease = JobLease {
                    job_id: job.id.clone(),
                    lease_id: fresh_id(),
                    owner: owner.to_owned(),
                    fence: row.fence + 1,
                };
                integer(lease.fence)?;
                integer(now + LEASE_MS)?;
                let changed = db.execute(
                    "UPDATE jobs SET lease_id=?,lease_owner=?,lease_until=?,fence=? \
                     WHERE id=? AND fence=? AND (lease_until IS NULL OR lease_until<=?)",
                    params![lease.lease_id, owner, now + LEASE_MS, lease.fence, job.id, row.fence, now],
                )?;
                if changed != 1 {
                    continue;
                }
                job.pending_reconciliation = true;
                let job = Self::save(db, job, now, SaveOptions::default())?;
                return Ok(Some(ClaimedJob { job, lease }));
            }
            Ok(None)
        })
    }

    /// Refuses unless `lease` still holds its job and, for `dispatch`, the job may still act.
    pub fn assert_lease(&self, lease: &JobLease, dispatch: bool) -> Result<(), JobError> {
        self.transaction(|db, now| {
            let job = self.owned(db, lease, now)?;
            ensure(
                !dispatch || (job.intent == DurableJobIntent::None && job.state == DurableJobState::Running),
                JobErrorCode::LostLease,
            )
        })
    }

    pub fn heartbeat(&self, lease: &JobLease) -> Result<(), JobError> {
        self.transaction(|db, now| {
            self.owned(db, lease, now)?;
            integer(now + LEASE_MS)?;
            db.execute(
                "UPDATE jobs SET lease_until=? WHERE id=? AND lease_id=? AND fence=?",
                params![now + LEASE_MS, lease.job_id, lease.lease_id, lease.fence],
            )?;
            Ok(())
        })
    }

    /// The job's input is in its transcript, so it may start.
    pub fn admitted(&self, lease: &JobLease, checkpoint: &DurableJobCheckpoint) -> Result<(), JobError> {
        checkpoint.validate()?;
        self.transaction(|db, now| {
            let mut job = self.owned(db, lease, now)?;
            ensure(
                !job.dispatched
                    && matches!(job.state, DurableJobState::Admitting | DurableJobState::Queued)
                    && checkpoint.input_message_id == job.input.message_id
                    && job.intent == DurableJobIntent::None,
                JobErrorCode::Unsafe,
            )?;
            job.checkpoint = Some(checkpoint.clone());
            job.state = DurableJobState::Queued;
            Self::save(db, job, now, SaveOptions::default())?;
            Ok(())
        })
    }

    /// Records the attempt before any of it runs, so a crash right after can't repeat it.
    pub fn begin_execution(&self, lease: &JobLease, mode: JobMode) -> Result<DurableJobSnapshot, JobError> {
        self.transaction(|db, now| {
            let mut job = self.owned(db, lease, now)?;
            let continues = match mode {
                JobMode::Start => !job.dispatched,
                JobMode::Resume => job.continuation == DurableJobContinuation::Resume,
                JobMode::Retry => job.continuation == DurableJobContinuation::Retry,
            };
            ensure(
                job.intent == DurableJobIntent::None
                    && job.state == DurableJobState::Queued
                    && job.checkpoint.is_some()
                    && continues,
                JobErrorCode::Unsafe,
            )?;
            ensure(job.execution_count < JOB_LIMITS.attempts_per_job, JobErrorCode::Capacity)?;
            let attempt = fresh_id();
            db.execute("INSERT INTO attempts VALUES(?,?,?,NULL,NULL)", params![attempt, job.id, now])?;
            job.state = DurableJobState::Running;
            job.dispatched = true;
            job.continuation = DurableJobContinuation::None;
            job.execution_count += 1;
            job.attempt_id = Some(attempt);
            Self::save(db, job, now, SaveOptions::default())
        })
    }

    pub fn checkpoint(&self, lease: &JobLease, checkpoint: &DurableJobCheckpoint) -> Result<(), JobError> {
        checkpoint.validate()?;
        self.transaction(|db, now| {
            let mut job = self.owned(db, lease, now)?;
            ensure(
                job.state == DurableJobState::Running && job.intent == DurableJobIntent::None,
                JobErrorCode::LostLease,
            )?;
            ensure(checkpoint.input_message_id == job.input.message_id, JobErrorCode::Unsafe)?;
            job.checkpoint = Some(checkpoint.clone());
            Self::save(db, job, now, SaveOptions::default())?;
            Ok(())
        })
    }

    /// Ends the claim with what the host found, which decides the job's state.
    pub fn settle(&self, lease: &JobLease, evidence: &RecoveryEvidence) -> Result<DurableJobSnapshot, JobError> {
        evidence.validate()?;
        self.transaction(|db, now| {
            let mut job = self.owned(db, lease, now)?;
            ensure(
                evidence.checkpoint.as_ref().is_none_or(|c| c.input_message_id == job.input.message_id),
                JobErrorCode::Unsafe,
            )?;
            job.recovery = evidence.kind;
            job.result_ref.clone_from(&evidence.result_ref);
            job.wait_id.clone_from(&evidence.wait_id);
            if evidence.checkpoint.is_some() {
                job.checkpoint.clone_from(&evidence.checkpoint);
            }
            job.pending_reconciliation = false;
            job.continuation = DurableJobContinuation::None;
            job.state = settled_state(&job, evidence.kind);
            Self::save(db, job, now, SaveOptions { release_lease: true, finish_attempt: true })
        })
    }

    /// The host asks for the evidence to be read again; this never allows a resume or retry.
    pub fn reconcile(&self, id: &str, expected_revision: i64) -> Result<(), JobError> {
        integer(expected_revision)?;
        self.transaction(|db, now| {
            let row = Self::row(db, id)?;
            let mut job = self.snapshot(&row)?;
            ensure(
                !job.state.terminal()
                    && job.revision == expected_revision
                    && row.lease_until.is_none_or(|until| until <= now),
                JobErrorCode::Conflict,
            )?;
            job.pending_reconciliation = true;
            Self::save(db, job, now, SaveOptions::default())?;
            Ok(())
        })
    }

    pub fn control(&self, request: &JobControl) -> Result<DurableJobSnapshot, JobError> {
        self.apply_control(
            [&request.actor, &request.key, &request.job_id],
            request.expected_revision,
            ControlAction::Asked(request.action),
            None,
        )
    }

    pub fn interrupt(&self, request: &JobInterrupt) -> Result<DurableJobSnapshot, JobError> {
        identifier(&request.turn_id)?;
        self.apply_control(
            [&request.actor, &request.key, &request.job_id],
            request.expected_revision,
            ControlAction::Stop,
            Some(&request.turn_id),
        )
    }

    fn apply_control(
        &self,
        [actor, key, job_id]: [&String; 3],
        expected_revision: i64,
        action: ControlAction,
        turn_id: Option<&str>,
    ) -> Result<DurableJobSnapshot, JobError> {
        for value in [actor, key, job_id] {
            identifier(value)?;
        }
        integer(expected_revision)?;
        let fingerprint = digest(&(job_id, expected_revision, action.as_str(), turn_id))?;
        self.transaction(|db, now| {
            let previous: Option<(String, String)> = db
                .query_row("SELECT digest,response FROM controls WHERE actor=? AND key=?", [actor, key], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .optional()?;
            if let Some((digest, response)) = previous {
                ensure(digest == fingerprint, JobErrorCode::Conflict)?;
                return DurableJobSnapshot::parse(&response);
            }
            let mut job = self.snapshot(&Self::row(db, job_id)?)?;
            ensure(
                job.revision == expected_revision
                    && turn_id.is_none_or(|turn| turn == job.input.turn_id)
                    && !job.state.terminal()
                    && (job.intent != DurableJobIntent::Cancel
                        || action == ControlAction::Asked(DurableJobAction::Cancel)),
                JobErrorCode::Conflict,
            )?;
            let unresolved: i64 = db.query_row(
                "SELECT count(*) FROM controls JOIN jobs ON jobs.id=json_extract(controls.response, '$.id') \
                 WHERE jobs.state NOT IN ('succeeded','cancelled')",
                [],
                |row| row.get(0),
            )?;
            ensure(unresolved < JOB_LIMITS.unresolved_controls, JobErrorCode::Capacity)?;
            job.request(action)?;
            // An older callback is fenced off at once, even one between two awaits.
            db.execute("UPDATE jobs SET fence=fence+1 WHERE id=?", [job_id])?;
            let response = Self::save(db, job, now, SaveOptions { release_lease: true, finish_attempt: false })?;
            db.execute("INSERT INTO controls VALUES(?,?,?,?)", params![actor, key, fingerprint, json(&response)?])?;
            Ok(response)
        })
    }

    /// Release cached SQLite pager memory (`PRAGMA shrink_memory`) while the store is open.
    pub fn shrink_memory(&self) {
        if let Some(db) = self.lock().as_ref() {
            shrink_sqlite_memory(db);
        }
    }

    /// Closes the ledger; every later call is refused.
    pub fn close(&self) {
        if let Some(db) = self.lock().take() {
            reclaim_sqlite_pages(&db);
        }
    }
}

impl Drop for DurableJobStore {
    fn drop(&mut self) {
        self.close();
    }
}

impl DurableJobSnapshot {
    /// Applies a control to the record, or refuses a continuation the evidence does not allow.
    fn request(&mut self, action: ControlAction) -> Result<(), JobError> {
        let continuation = match action {
            ControlAction::Asked(DurableJobAction::Resume) => Some((
                DurableJobContinuation::Resume,
                matches!(self.state, DurableJobState::Paused | DurableJobState::Interrupted)
                    && (self.recovery == DurableJobRecovery::Checkpoint
                        || (!self.dispatched && self.recovery == DurableJobRecovery::NotStarted)),
            )),
            ControlAction::Asked(DurableJobAction::Retry) => Some((
                DurableJobContinuation::Retry,
                self.state == DurableJobState::Failed && self.recovery == DurableJobRecovery::FailedSafe,
            )),
            _ => None,
        };
        if let Some((continuation, allowed)) = continuation {
            ensure(allowed && !self.pending_reconciliation, JobErrorCode::Unsafe)?;
            self.continuation = if self.dispatched { continuation } else { DurableJobContinuation::None };
            self.intent = DurableJobIntent::None;
            self.state = DurableJobState::Queued;
        } else {
            (self.intent, self.state) = match action {
                ControlAction::Asked(DurableJobAction::Pause) => {
                    (DurableJobIntent::Pause, DurableJobState::PauseRequested)
                }
                ControlAction::Stop => (DurableJobIntent::Stop, DurableJobState::Interrupted),
                ControlAction::Asked(_) => (DurableJobIntent::Cancel, DurableJobState::CancelRequested),
            };
            self.continuation = DurableJobContinuation::None;
        }
        self.pending_reconciliation = true;
        Ok(())
    }
}

/// Where the evidence leaves a job: a finished run beats any request, then doubt beats intent.
fn settled_state(job: &DurableJobSnapshot, kind: DurableJobRecovery) -> DurableJobState {
    match kind {
        DurableJobRecovery::Completed => return DurableJobState::Succeeded,
        DurableJobRecovery::Unknown
        | DurableJobRecovery::Missing
        | DurableJobRecovery::StaleAuthority
        | DurableJobRecovery::Unsettled => return DurableJobState::NeedsAttention,
        DurableJobRecovery::NotStarted if job.dispatched => return DurableJobState::NeedsAttention,
        _ => {}
    }
    match (job.intent, kind) {
        (DurableJobIntent::Cancel, _) => DurableJobState::Cancelled,
        (DurableJobIntent::Stop, _) => DurableJobState::Interrupted,
        (DurableJobIntent::Pause, _) => DurableJobState::Paused,
        (DurableJobIntent::None, DurableJobRecovery::WaitingApproval) => DurableJobState::WaitingApproval,
        (DurableJobIntent::None, DurableJobRecovery::WaitingInput) => DurableJobState::WaitingInput,
        (DurableJobIntent::None, DurableJobRecovery::FailedSafe) => DurableJobState::Failed,
        (DurableJobIntent::None, _) => DurableJobState::Interrupted,
    }
}

fn fresh_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Undoes an open transaction. After a refused change there is none: its clock has committed.
fn roll_back(db: &Connection) {
    if !db.is_autocommit() {
        drop(db.execute_batch("ROLLBACK"));
    }
}

/// Repairs `path` to this account alone, refusing a link, a second name or another owner.
fn private_path(path: &Path, directory: bool) -> Result<FileIdentity, JobError> {
    let identity = owned_identity(&fs::symlink_metadata(path)?, directory)?;
    fs::set_permissions(path, Permissions::from_mode(if directory { 0o700 } else { 0o600 }))?;
    Ok(identity)
}

fn owned_identity(metadata: &fs::Metadata, directory: bool) -> Result<FileIdentity, JobError> {
    let kind = if directory { metadata.is_dir() } else { metadata.is_file() && metadata.nlink() == 1 };
    ensure(kind && metadata.uid() == rustix::process::getuid().as_raw(), JobErrorCode::Unsafe)?;
    Ok(FileIdentity { dev: metadata.dev(), ino: metadata.ino() })
}

#[cfg(test)]
mod sqlite_memory_tests {
    use std::sync::Arc;

    use aiden_core::FakeClock;

    use super::{DurableJobStore, DurableJobStoreOptions};

    #[test]
    fn durable_job_store_applies_memory_caps_and_shrinks_safely() {
        let dir = tempfile::tempdir().unwrap();
        let store = DurableJobStore::open(DurableJobStoreOptions::new(
            dir.path().to_path_buf(),
            "profile-test",
            Arc::new(FakeClock::new(1_000)),
        ))
        .unwrap();
        {
            let guard = store.lock();
            let db = guard.as_ref().unwrap();
            let mmap: i64 = db.query_row("PRAGMA mmap_size", [], |r| r.get(0)).unwrap();
            let cache: i64 = db.query_row("PRAGMA cache_size", [], |r| r.get(0)).unwrap();
            assert_eq!(mmap, 0);
            assert_eq!(cache, aiden_fs::sqlite::SQLITE_CACHE_SIZE_KIB);
            let wait: i64 = db.query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
            assert_eq!(wait, 5_000, "a backup may hold the file for a moment");
        }
        store.shrink_memory();
        store.close();
        store.shrink_memory();
    }
}
