//! Port of `main/services/create-images/run-ledger.ts`: append-friendly run history.
//!
//! One row per node attempt; every write is a single keyed statement. The ledger is history, not a
//! work queue: a restart marks unfinished work interrupted and nothing is ever resubmitted.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::{Clock, SystemClock, utf16_prefix};
use aiden_fs::sqlite::{
    apply_sqlite_memory_caps, initialize_sqlite_reclamation, reclaim_sqlite_pages, shrink_sqlite_memory,
    wait_for_sqlite_locks,
};
use aiden_json::Value;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension as _, Row, params};
use serde::Serialize;

use crate::run_types::{AttemptCostStatus, AttemptSnapshot, AttemptState, OutputRef, RunScope, RunState, RunSummary};
use crate::scheduler_core::StepState;
use crate::schema::is_image_asset_id;
use crate::workflow_store::{LiveNodes, create_private_directory};

/// `RUN_RETENTION`: how many of the newest runs are always kept.
pub const RUN_RETENTION: usize = 100;
const FILE: &str = "runs-v1.sqlite";
const MAX_OUTPUTS: usize = 4;
const MAX_ERROR_MESSAGE: usize = 1_024;
const SIDECARS: [&str; 2] = ["-wal", "-shm"];

/// `ImageRunLedgerError["code"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageRunLedgerCode {
    /// A file-safety refusal (a link, extra hard links, another owner); never repaired.
    Unsafe,
    /// A damaged file, which `quarantine_damaged` moves aside.
    Corrupt,
    /// A schema this build does not know, which `quarantine_damaged` moves aside.
    Unsupported,
    /// Used after `close`.
    Closed,
}

/// What a ledger operation fails with.
#[derive(Debug, thiserror::Error)]
pub enum ImageRunLedgerError {
    /// `ImageRunLedgerError`.
    #[error("{message}")]
    Refused {
        /// Why.
        code: ImageRunLedgerCode,
        /// The text.
        message: &'static str,
    },
    /// SQLite failed.
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    /// A file operation failed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Anything else.
    #[error("{0}")]
    Other(String),
}

impl ImageRunLedgerError {
    const fn refused(code: ImageRunLedgerCode, message: &'static str) -> Self {
        Self::Refused { code, message }
    }

    /// `error.code`, for a refusal.
    pub const fn code(&self) -> Option<ImageRunLedgerCode> {
        match self {
            Self::Refused { code, .. } => Some(*code),
            _ => None,
        }
    }

    /// The ledger was closed under the caller.
    pub fn is_closed(&self) -> bool {
        self.code() == Some(ImageRunLedgerCode::Closed)
    }

    fn is_damaged(&self) -> bool {
        match self {
            Self::Refused { code, .. } => {
                matches!(code, ImageRunLedgerCode::Corrupt | ImageRunLedgerCode::Unsupported)
            }
            Self::Sqlite(error) => {
                matches!(error.sqlite_error_code(), Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase))
            }
            _ => false,
        }
    }
}

/// What every ledger operation returns.
pub type LedgerResult<T> = Result<T, ImageRunLedgerError>;

/// One step of a new run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateAttempt {
    /// The node.
    pub node_id: String,
    /// Always 0 for now.
    pub variant: u32,
    /// Provider id of a Generate step.
    pub provider: Option<String>,
    /// Model id of a Generate step.
    pub model: Option<String>,
}

/// `CreateRunInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateRunInput {
    /// Run id.
    pub run_id: String,
    /// Its workflow.
    pub workflow_id: String,
    /// The document revision it runs.
    pub workflow_revision: u64,
    /// What it covers.
    pub scope: RunScope,
    /// Requests the consent approved.
    pub request_limit: u32,
    /// Its steps in plan order.
    pub attempts: Vec<CreateAttempt>,
}

/// `AttemptFinish`.
#[derive(Debug, Clone, PartialEq)]
pub struct AttemptFinish {
    /// The run.
    pub run_id: String,
    /// The node.
    pub node_id: String,
    /// Always 0 for now.
    pub variant: u32,
    /// How it ended.
    pub state: StepState,
    /// Failure code.
    pub error_code: Option<String>,
    /// Failure text, cut to 1024 UTF-16 units.
    pub error_message: Option<String>,
    /// Some returned images were not kept.
    pub truncated: bool,
    /// Provider-reported cost.
    pub cost_usd: Option<f64>,
    /// Whether a cost was reported.
    pub cost_status: Option<AttemptCostStatus>,
    /// Its images, at most four.
    pub output: Vec<OutputRef>,
}

impl AttemptFinish {
    /// An attempt that ended in `state` with nothing else to record.
    pub fn new(run_id: impl Into<String>, node_id: impl Into<String>, variant: u32, state: StepState) -> Self {
        Self {
            run_id: run_id.into(),
            node_id: node_id.into(),
            variant,
            state,
            error_code: None,
            error_message: None,
            truncated: false,
            cost_usd: None,
            cost_status: None,
            output: Vec::new(),
        }
    }
}

/// `snapshot`: a run with its attempts in plan order.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRecord {
    /// The run.
    pub run: RunSummary,
    /// Its attempts.
    pub attempts: Vec<AttemptSnapshot>,
}

/// `GeneratedAttempt`: one succeeded Generate attempt with its images, for the gallery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedAttempt {
    /// The run.
    pub run_id: String,
    /// How it ended.
    pub run_state: RunState,
    /// Its workflow.
    pub workflow_id: String,
    /// The Generate node.
    pub node_id: String,
    /// Always 0 for now.
    pub variant: u32,
    /// Provider id.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// The prompt text sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// When the request finished.
    pub finished_at: i64,
    /// Its images.
    pub output: Vec<OutputRef>,
}

/// An image and the newest attempt that generated it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedAsset {
    /// The attempt.
    pub attempt: GeneratedAttempt,
    /// The image.
    pub image: OutputRef,
}

/// The slice of the ledger the executor writes.
pub trait RunRecords: Send + Sync {
    /// Counts one paid request and marks the attempt submitted, atomically, before the call is
    /// made. `prompt` is the exact text the request sends, kept so history can show it; it is
    /// stored only here and goes away when the run is pruned.
    fn claim_provider_request(
        &self,
        run_id: &str,
        node_id: &str,
        variant: u32,
        prompt: Option<&str>,
    ) -> LedgerResult<bool>;
    /// Records how attempts ended. An attempt that already ended is never overwritten.
    fn finish_attempts(&self, updates: &[AttemptFinish]) -> LedgerResult<()>;
    /// Ends a running run.
    fn finish_run(&self, run_id: &str, state: RunState, end_reason: Option<&str>) -> LedgerResult<()>;
    /// Ends every live attempt and the run in one transaction (quit, or an executor fault). `state`
    /// is [`StepState::Cancelled`] or [`StepState::Failed`].
    fn terminate_run(&self, run_id: &str, state: StepState, end_reason: &str) -> LedgerResult<()>;
    /// One run with its attempts.
    fn snapshot(&self, run_id: &str) -> LedgerResult<Option<RunRecord>>;
}

/// The slice of the ledger auto-saved copies are recorded in.
pub trait ExportRecords: Send + Sync {
    /// Where Aiden auto-saved this asset, if it recorded doing so. The file may since have moved.
    fn export_path(&self, asset_id: &str) -> LedgerResult<Option<String>>;
    /// Every recorded auto-saved copy, by asset id.
    fn export_paths(&self) -> LedgerResult<HashMap<String, String>>;
    /// Records where an asset was saved.
    fn record_export(&self, asset_id: &str, path: &str) -> LedgerResult<()>;
}

/// Everything the coordinator asks of the ledger.
pub trait RunHistory: RunRecords + ExportRecords {
    /// Records a new running run with queued attempts.
    fn create_run(&self, input: &CreateRunInput) -> LedgerResult<()>;
    /// Marks every live attempt stopped, so no further request can be claimed.
    fn request_cancel(&self, run_id: &str) -> LedgerResult<()>;
    /// The workflow's newest run.
    fn latest_run_id(&self, workflow_id: &str) -> LedgerResult<Option<String>>;
    /// The workflow's newest runs.
    fn list_runs(&self, workflow_id: &str, limit: usize) -> LedgerResult<Vec<RunSummary>>;
    /// Each node's latest images.
    fn latest_outputs(&self, workflow_id: &str) -> LedgerResult<BTreeMap<String, Vec<OutputRef>>>;
    /// Same ordering as `latest_outputs`, so the two always agree on which attempt is newest.
    fn latest_output_sequence(&self, workflow_id: &str) -> LedgerResult<BTreeMap<String, i64>>;
    /// Distinct generated image assets per workflow, however many attempts hold them: exactly what
    /// releasing the workflow's `images-run` holders lets go of. Image Input and Output attempts
    /// are not counted; they forward images other holders keep.
    fn image_asset_ids(&self) -> LedgerResult<BTreeMap<String, Vec<String>>>;
    /// Every run with the generated assets its `images-run` holder should keep (possibly none).
    fn run_asset_ids(&self) -> LedgerResult<BTreeMap<String, Vec<String>>>;
    /// Succeeded Generate attempts with their images, newest first: one workflow's, or every
    /// workflow's. Includes latest outputs kept past run retention.
    fn generated_attempts(&self, workflow_id: Option<&str>, limit: usize) -> LedgerResult<Vec<GeneratedAttempt>>;
    /// The newest succeeded Generate attempt that produced this asset.
    fn generated_asset(&self, asset_id: &str) -> LedgerResult<Option<GeneratedAsset>>;
    /// `generated_asset` for many assets in one pass; assets it never generated are absent.
    fn generated_assets(&self, asset_ids: &[String]) -> LedgerResult<HashMap<String, GeneratedAsset>>;
    /// The single restart sweep: unfinished work becomes history, never a queue.
    fn interrupt_in_flight(&self) -> LedgerResult<Vec<String>>;
    /// Keeps the newest `keep` runs, every running run, and each run holding the latest output of a
    /// node that still exists in its workflow's document (every node, while that document is
    /// unreadable). A deleted node or workflow keeps nothing, so retention stays bounded however
    /// often node ids change. Returns the runs it dropped.
    fn prune_runs(&self, keep: usize) -> LedgerResult<Vec<String>>;
    /// Deletes a workflow's runs and returns them.
    fn delete_workflow_runs(&self, workflow_id: &str) -> LedgerResult<Vec<String>>;
    /// Closes the file. Every later call is refused.
    fn close(&self);
}

const SCHEMA: &str = "
  CREATE TABLE runs (id TEXT PRIMARY KEY, workflow_id TEXT NOT NULL, workflow_revision INTEGER NOT NULL,
    scope TEXT NOT NULL CHECK(scope IN ('all','from-node','node-only')), scope_node_id TEXT
    CHECK((scope = 'all' AND scope_node_id IS NULL) OR (scope <> 'all' AND coalesce(length(scope_node_id), 0) > 0)),
    state TEXT NOT NULL CHECK(state IN
    ('running','succeeded','partial','failed','cancelled','interrupted')),
    request_limit INTEGER NOT NULL, requests_sent INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL, finished_at INTEGER, end_reason TEXT);
  CREATE INDEX runs_by_workflow ON runs(workflow_id, created_at DESC);
  CREATE TABLE attempts (id INTEGER PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL, variant INTEGER NOT NULL DEFAULT 0, state TEXT NOT NULL CHECK(state IN
    ('queued','running','succeeded','failed','skipped','cancelled','interrupted')),
    provider TEXT, model TEXT, submitted_at INTEGER, finished_at INTEGER, error_code TEXT,
    error_message TEXT CHECK(length(error_message) <= 1024), cancel_requested INTEGER NOT NULL DEFAULT 0,
    truncated INTEGER NOT NULL DEFAULT 0, cost_usd REAL, cost_status TEXT, output TEXT,
    UNIQUE(run_id, node_id, variant));
  CREATE INDEX live_attempts ON attempts(state) WHERE state IN ('queued','running');
  PRAGMA user_version=1;
";

// "Newest" is the attempt id: rows are inserted in order, so it never depends on the wall clock (an
// NTP step backwards would otherwise reorder `finished_at`). Every query that picks a node's latest
// output uses this same ordering, so display, staleness and retention always agree.
const LATEST_PER_NODE: &str = "
  SELECT r.workflow_id, a.node_id, a.run_id
  FROM attempts a JOIN runs r ON r.id = a.run_id
  WHERE a.id IN (
    SELECT MAX(b.id) FROM attempts b JOIN runs s ON s.id = b.run_id
    WHERE b.state = 'succeeded' AND b.output IS NOT NULL
    GROUP BY s.workflow_id, b.node_id
  )";
const OLDER_THAN_RECENT: &str = "
  WITH recent AS (SELECT id FROM runs ORDER BY created_at DESC, rowid DESC LIMIT ?)
  SELECT id FROM runs WHERE state <> 'running' AND id NOT IN (SELECT id FROM recent)";
const RUN_COLUMNS: &str = "id, workflow_id, workflow_revision, scope, scope_node_id, state, request_limit, requests_sent, created_at, finished_at, end_reason";
const GENERATED: &str = "
  SELECT r.id, r.state, r.workflow_id, a.node_id, a.variant, a.provider, a.model, a.prompt, a.finished_at, r.created_at, a.output
  FROM attempts a JOIN runs r ON r.id = a.run_id
  WHERE a.state = 'succeeded' AND a.output IS NOT NULL AND a.provider IS NOT NULL";
/// Newest first by finish time, then insertion order for attempts of the same millisecond.
const NEWEST_FIRST: &str = "ORDER BY a.finished_at DESC, a.id DESC";

/// Additions made after schema v1 shipped. Pre-1.0 there is no migration code and `user_version`
/// stays 1: every open adds whatever is missing, so a ledger from an older build gains them.
/// `attempts.prompt` is the prompt text sent with a Generate request (removed with its run);
/// `exports` maps an image asset to Aiden's auto-saved copy of it in the Pictures folder.
fn ensure_additions(db: &Connection) -> LedgerResult<()> {
    let has_prompt = {
        let mut columns = db.prepare("SELECT name FROM pragma_table_info('attempts')")?;
        let names = columns.query_map([], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        names.iter().any(|name| name == "prompt")
    };
    if !has_prompt {
        db.execute_batch("ALTER TABLE attempts ADD COLUMN prompt TEXT")?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS exports (asset_id TEXT PRIMARY KEY, path TEXT NOT NULL, exported_at INTEGER NOT NULL)",
    )?;
    Ok(())
}

/// A column holding one of a closed set of words.
fn word<T>(row: &Row<'_>, index: usize, parse: impl Fn(&str) -> Option<T>) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    parse(&text).ok_or_else(|| {
        let unknown = format!("unknown value {text}");
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, unknown.into())
    })
}

fn parse_output(text: Option<&str>) -> Vec<OutputRef> {
    let Some(Ok(Value::Array(entries))) = text.map(aiden_json::parse) else { return Vec::new() };
    entries
        .into_iter()
        .filter_map(|entry| aiden_json::from_value::<OutputRef>(entry).ok())
        .filter(|output| is_image_asset_id(&output.asset_id))
        .take(MAX_OUTPUTS)
        .collect()
}

fn summary_from(row: &Row<'_>) -> rusqlite::Result<RunSummary> {
    let scope: String = row.get(3)?;
    let scope = match (scope.as_str(), row.get::<_, Option<String>>(4)?) {
        ("from-node", Some(node_id)) if !node_id.is_empty() => RunScope::FromNode { node_id },
        ("node-only", Some(node_id)) if !node_id.is_empty() => RunScope::NodeOnly { node_id },
        _ => RunScope::All,
    };
    Ok(RunSummary {
        run_id: row.get(0)?,
        workflow_id: row.get(1)?,
        workflow_revision: row.get::<_, i64>(2)?.unsigned_abs(),
        scope,
        state: word(row, 5, RunState::parse)?,
        request_limit: row.get(6)?,
        requests_sent: row.get(7)?,
        created_at: row.get(8)?,
        finished_at: row.get(9)?,
        end_reason: row.get(10)?,
    })
}

fn attempt_from(row: &Row<'_>) -> rusqlite::Result<AttemptSnapshot> {
    let state = word(row, 2, AttemptState::parse)?;
    let submitted_at: Option<i64> = row.get(5)?;
    Ok(AttemptSnapshot {
        node_id: row.get(0)?,
        variant: row.get(1)?,
        state,
        provider: row.get(3)?,
        model: row.get(4)?,
        submitted_at,
        finished_at: row.get(6)?,
        error_code: row.get(7)?,
        error_message: row.get(8)?,
        cancel_requested: row.get::<_, i64>(9)? == 1,
        truncated: row.get::<_, i64>(10)? == 1,
        cost_usd: row.get(11)?,
        cost_status: row.get::<_, Option<String>>(12)?.as_deref().and_then(AttemptCostStatus::parse),
        output: parse_output(row.get::<_, Option<String>>(13)?.as_deref()),
        may_have_been_billed: submitted_at.is_some()
            && matches!(state, AttemptState::Failed | AttemptState::Cancelled | AttemptState::Interrupted),
        prompt: row.get(14)?,
    })
}

fn generated_attempt_from(row: &Row<'_>) -> rusqlite::Result<GeneratedAttempt> {
    Ok(GeneratedAttempt {
        run_id: row.get(0)?,
        run_state: word(row, 1, RunState::parse)?,
        workflow_id: row.get(2)?,
        node_id: row.get(3)?,
        variant: row.get(4)?,
        provider: row.get(5)?,
        model: row.get::<_, Option<String>>(6)?.unwrap_or_default(),
        prompt: row.get(7)?,
        finished_at: row.get::<_, Option<i64>>(8)?.map_or_else(|| row.get(9), Ok)?,
        output: parse_output(row.get::<_, Option<String>>(10)?.as_deref()),
    })
}

const NOT_PRIVATE: ImageRunLedgerError =
    ImageRunLedgerError::refused(ImageRunLedgerCode::Unsafe, "The image run ledger is not a private file.");

#[cfg(unix)]
fn is_private(info: &std::fs::Metadata, directory: bool) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let shaped = if directory { info.is_dir() } else { info.is_file() && info.nlink() == 1 };
    shaped && info.uid() == rustix::process::getuid().as_raw()
}

#[cfg(not(unix))]
fn is_private(info: &std::fs::Metadata, directory: bool) -> bool {
    if directory { info.is_dir() } else { info.is_file() }
}

fn assert_private(target: &Path, directory: bool) -> LedgerResult<()> {
    if !is_private(&std::fs::symlink_metadata(target)?, directory) {
        return Err(NOT_PRIVATE);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = if directory { 0o700 } else { 0o600 };
        std::fs::set_permissions(target, std::fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// Creates the file when it is missing, and refuses a link before SQLite could follow it.
#[cfg(unix)]
fn claim_private_file(file: &Path) -> LedgerResult<()> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::CREATE | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let opened = match rustix::fs::open(file, flags, Mode::RUSR | Mode::WUSR) {
        Ok(descriptor) => std::fs::File::from(descriptor),
        Err(rustix::io::Errno::LOOP) => {
            let message = "The image run ledger is a symbolic link.";
            return Err(ImageRunLedgerError::refused(ImageRunLedgerCode::Unsafe, message));
        }
        Err(error) => return Err(io::Error::from(error).into()),
    };
    if is_private(&opened.metadata()?, false) { Ok(()) } else { Err(NOT_PRIVATE) }
}

#[cfg(not(unix))]
fn claim_private_file(file: &Path) -> LedgerResult<()> {
    std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(file)?;
    Ok(())
}

fn with_suffix(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Renames the ledger and its sidecars to `runs-v1.sqlite.corrupt-<time>[-n]`, keeping SQLite's suffixes.
fn quarantine(file: &Path, at: i64) -> io::Result<PathBuf> {
    let taken = |target: &Path| target.exists() || SIDECARS.iter().any(|suffix| with_suffix(target, suffix).exists());
    let mut target = with_suffix(file, &format!(".corrupt-{at}"));
    let mut attempt = 1;
    while taken(&target) {
        target = with_suffix(file, &format!(".corrupt-{at}-{attempt}"));
        attempt += 1;
    }
    std::fs::rename(file, &target)?;
    for suffix in SIDECARS {
        let sidecar = with_suffix(file, suffix);
        if sidecar.exists() {
            std::fs::rename(sidecar, with_suffix(&target, suffix))?;
        }
    }
    Ok(target)
}

/// The nodes a workflow's document has now, or `None` when the document is gone.
pub type LiveNodeIds = Arc<dyn Fn(&str) -> Option<LiveNodes> + Send + Sync>;

/// Told where a damaged ledger went, and what was wrong with it.
pub type QuarantineDamaged = Arc<dyn Fn(&Path, &ImageRunLedgerError) + Send + Sync>;

/// `ImageRunLedgerOptions`.
#[derive(Clone)]
pub struct ImageRunLedgerOptions {
    /// The `create-images` folder.
    pub directory: PathBuf,
    /// The clock.
    pub clock: Arc<dyn Clock>,
    /// Retention keeps a node's latest output only while that node still exists. Without this the
    /// ledger cannot see documents and treats every node it has history for as live.
    pub live_node_ids: Option<LiveNodeIds>,
    /// When given, a corrupt ledger or one with an unsupported schema is renamed aside (with its
    /// -wal and -shm files) and an empty ledger is created. The ledger is history only, so damage
    /// must not lock anyone out of their workflows. File-safety refusals are never quarantined.
    pub quarantine_damaged: Option<QuarantineDamaged>,
}

impl ImageRunLedgerOptions {
    /// Production defaults around `directory`.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            clock: Arc::new(SystemClock::new()),
            live_node_ids: None,
            quarantine_damaged: None,
        }
    }
}

/// `ImageRunLedger`.
pub struct ImageRunLedger {
    /// `None` once closed.
    db: Mutex<Option<Connection>>,
    clock: Arc<dyn Clock>,
    live_node_ids: Option<LiveNodeIds>,
}

impl ImageRunLedger {
    /// Opens (or creates) `runs-v1.sqlite` in the options' directory.
    pub fn open(options: &ImageRunLedgerOptions) -> LedgerResult<Self> {
        match Self::open_file(options) {
            Err(error) if error.is_damaged() => {
                let Some(told) = &options.quarantine_damaged else { return Err(error) };
                let moved = quarantine(&options.directory.join(FILE), options.clock.now_ms())?;
                told(&moved, &error);
                Self::open_file(options)
            }
            opened => opened,
        }
    }

    fn open_file(options: &ImageRunLedgerOptions) -> LedgerResult<Self> {
        create_private_directory(&options.directory)?;
        assert_private(&options.directory, true)?;
        let file = options.directory.join(FILE);
        claim_private_file(&file)?;
        assert_private(&file, false)?;
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(&file, flags)?;
        wait_for_sqlite_locks(&db)?;
        apply_sqlite_memory_caps(&db)?;
        initialize_sqlite_reclamation(&db)?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        let tables = |filter: &str| -> rusqlite::Result<i64> {
            let sql = format!("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'{filter}");
            db.query_row(&sql, [], |row| row.get(0))
        };
        match version {
            0 if tables("")? > 0 => {
                let message = "The image run ledger has no schema version.";
                return Err(ImageRunLedgerError::refused(ImageRunLedgerCode::Corrupt, message));
            }
            0 => db.execute_batch(&format!("BEGIN IMMEDIATE; {SCHEMA} COMMIT;"))?,
            1 => {}
            _ => {
                let message = "The image run ledger uses an unsupported schema.";
                return Err(ImageRunLedgerError::refused(ImageRunLedgerCode::Unsupported, message));
            }
        }
        if tables(" AND name IN ('runs', 'attempts')")? != 2 {
            let message = "The image run ledger is missing its tables.";
            return Err(ImageRunLedgerError::refused(ImageRunLedgerCode::Corrupt, message));
        }
        in_transaction(&db, ensure_additions)?;
        for suffix in SIDECARS {
            let sidecar = with_suffix(&file, suffix);
            if sidecar.exists() {
                assert_private(&sidecar, false)?;
            }
        }
        reclaim_sqlite_pages(&db);
        Ok(Self {
            db: Mutex::new(Some(db)),
            clock: Arc::clone(&options.clock),
            live_node_ids: options.live_node_ids.clone(),
        })
    }

    /// Release cached SQLite pager memory (`PRAGMA shrink_memory`) while the ledger is open.
    pub fn shrink_memory(&self) {
        if let Some(db) = self.slot().as_ref() {
            shrink_sqlite_memory(db);
        }
    }

    fn slot(&self) -> MutexGuard<'_, Option<Connection>> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn with<T>(&self, work: impl FnOnce(&Connection) -> LedgerResult<T>) -> LedgerResult<T> {
        match self.slot().as_ref() {
            Some(db) => work(db),
            None => Err(ImageRunLedgerError::refused(ImageRunLedgerCode::Closed, "The image run ledger is closed.")),
        }
    }

    fn transaction<T>(&self, work: impl FnOnce(&Connection) -> LedgerResult<T>) -> LedgerResult<T> {
        self.with(|db| in_transaction(db, work))
    }

    fn is_live_node(&self, workflow_id: &str, node_id: &str) -> bool {
        let Some(live_node_ids) = &self.live_node_ids else { return true };
        match live_node_ids(workflow_id) {
            None => false,
            Some(LiveNodes::All) => true,
            Some(LiveNodes::Only(live)) => live.contains(node_id),
        }
    }

    /// Distinct generated assets, grouped by the first (run) or second (workflow) column.
    ///
    /// Only provider (Generate) attempts: their outputs are what an `images-run` holder retains.
    /// Image Input and Output attempts only forward images other holders already keep.
    fn generated_by(&self, column: usize) -> LedgerResult<BTreeMap<String, Vec<String>>> {
        self.with(|db| {
            let mut statement = db.prepare(
                "SELECT r.id, r.workflow_id, a.output FROM runs r LEFT JOIN attempts a ON a.run_id = r.id AND a.state = 'succeeded' AND a.output IS NOT NULL AND a.provider IS NOT NULL",
            )?;
            let mut rows = statement.query([])?;
            let mut grouped: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            while let Some(row) = rows.next()? {
                let output: Option<String> = row.get(2)?;
                grouped
                    .entry(row.get(column)?)
                    .or_default()
                    .extend(parse_output(output.as_deref()).into_iter().map(|image| image.asset_id));
            }
            Ok(grouped.into_iter().map(|(key, ids)| (key, ids.into_iter().collect())).collect())
        })
    }
}

fn in_transaction<T>(db: &Connection, work: impl FnOnce(&Connection) -> LedgerResult<T>) -> LedgerResult<T> {
    db.execute_batch("BEGIN IMMEDIATE")?;
    let outcome = work(db).and_then(|value| db.execute_batch("COMMIT").map(|()| value).map_err(Into::into));
    if outcome.is_err() && !db.is_autocommit() {
        // SQLite may already have rolled back; never mask the original error.
        db.execute_batch("ROLLBACK").ok();
    }
    outcome
}

fn ids(db: &Connection, sql: &str, parameters: impl rusqlite::Params) -> LedgerResult<Vec<String>> {
    let mut statement = db.prepare(sql)?;
    let found = statement.query_map(parameters, |row| row.get(0))?.collect::<Result<_, _>>()?;
    Ok(found)
}

fn finish_run_in(db: &Connection, run_id: &str, state: &str, at: i64, end_reason: Option<&str>) -> LedgerResult<()> {
    db.prepare("UPDATE runs SET state = ?, finished_at = ?, end_reason = ? WHERE id = ? AND state = 'running'")?
        .execute(params![state, at, end_reason, run_id])?;
    Ok(())
}

/// Deletes runs, and the export records of assets no attempt names any more; the files themselves
/// are the person's and stay.
fn delete_runs(db: &Connection, run_ids: &[String]) -> LedgerResult<()> {
    if run_ids.is_empty() {
        return Ok(());
    }
    let mut delete = db.prepare("DELETE FROM runs WHERE id = ?")?;
    for run_id in run_ids {
        delete.execute([run_id])?;
    }
    let known: HashSet<String> = ids(db, "SELECT output FROM attempts WHERE output IS NOT NULL", [])?
        .iter()
        .flat_map(|output| parse_output(Some(output)))
        .map(|image| image.asset_id)
        .collect();
    let mut forget = db.prepare("DELETE FROM exports WHERE asset_id = ?")?;
    for asset_id in ids(db, "SELECT asset_id FROM exports", [])?.iter().filter(|id| !known.contains(*id)) {
        forget.execute([asset_id])?;
    }
    Ok(())
}

fn sql_limit(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

impl RunRecords for ImageRunLedger {
    fn claim_provider_request(
        &self,
        run_id: &str,
        node_id: &str,
        variant: u32,
        prompt: Option<&str>,
    ) -> LedgerResult<bool> {
        self.with(|db| {
            db.execute_batch("BEGIN IMMEDIATE")?;
            let claimed = (|| -> rusqlite::Result<bool> {
                let counted = db
                    .prepare("UPDATE runs SET requests_sent = requests_sent + 1 WHERE id = ? AND state = 'running' AND requests_sent < request_limit")?
                    .execute([run_id])?;
                if counted != 1 {
                    return Ok(false);
                }
                let submitted = db
                    .prepare("UPDATE attempts SET state = 'running', submitted_at = ?, prompt = ? WHERE run_id = ? AND node_id = ? AND variant = ? AND state = 'queued' AND cancel_requested = 0")?
                    .execute(params![self.clock.now_ms(), prompt, run_id, node_id, variant])?;
                Ok(submitted == 1)
            })();
            let outcome = match claimed {
                Ok(true) => db.execute_batch("COMMIT").map(|()| true),
                other => other,
            };
            // A refused claim takes its count back with it.
            if !matches!(outcome, Ok(true)) && !db.is_autocommit() {
                db.execute_batch("ROLLBACK").ok();
            }
            Ok(outcome?)
        })
    }

    fn finish_attempts(&self, updates: &[AttemptFinish]) -> LedgerResult<()> {
        if updates.is_empty() {
            return Ok(());
        }
        self.transaction(|db| {
            let at = self.clock.now_ms();
            let mut finish = db.prepare(
                "UPDATE attempts SET state = ?, finished_at = ?, error_code = ?, error_message = ?, truncated = ?, cost_usd = ?, cost_status = ?, output = ? WHERE run_id = ? AND node_id = ? AND variant = ? AND state IN ('queued', 'running')",
            )?;
            for update in updates {
                let kept = &update.output[..update.output.len().min(MAX_OUTPUTS)];
                let output = if kept.is_empty() {
                    None
                } else {
                    let value =
                        aiden_json::to_value(kept).map_err(|error| ImageRunLedgerError::Other(error.to_string()))?;
                    Some(aiden_json::to_string(&value))
                };
                finish.execute(params![
                    update.state.as_str(),
                    at,
                    update.error_code,
                    update.error_message.as_deref().map(|message| utf16_prefix(message, MAX_ERROR_MESSAGE)),
                    update.truncated,
                    update.cost_usd,
                    update.cost_status.map(AttemptCostStatus::as_str),
                    output,
                    update.run_id,
                    update.node_id,
                    update.variant,
                ])?;
            }
            Ok(())
        })
    }

    fn finish_run(&self, run_id: &str, state: RunState, end_reason: Option<&str>) -> LedgerResult<()> {
        self.with(|db| finish_run_in(db, run_id, state.as_str(), self.clock.now_ms(), end_reason))
    }

    fn terminate_run(&self, run_id: &str, state: StepState, end_reason: &str) -> LedgerResult<()> {
        self.transaction(|db| {
            let at = self.clock.now_ms();
            db.prepare(
                "UPDATE attempts SET state = ?, finished_at = ? WHERE run_id = ? AND state IN ('queued', 'running')",
            )?
            .execute(params![state.as_str(), at, run_id])?;
            finish_run_in(db, run_id, state.as_str(), at, Some(end_reason))
        })
    }

    fn snapshot(&self, run_id: &str) -> LedgerResult<Option<RunRecord>> {
        self.with(|db| {
            let run = db
                .prepare(&format!("SELECT {RUN_COLUMNS} FROM runs WHERE id = ?"))?
                .query_row([run_id], summary_from)
                .optional()?;
            let Some(run) = run else { return Ok(None) };
            let mut statement = db.prepare(
                "SELECT node_id, variant, state, provider, model, submitted_at, finished_at, error_code, error_message, cancel_requested, truncated, cost_usd, cost_status, output, prompt FROM attempts WHERE run_id = ? ORDER BY id",
            )?;
            let attempts = statement.query_map([run_id], attempt_from)?.collect::<Result<_, _>>()?;
            Ok(Some(RunRecord { run, attempts }))
        })
    }
}

impl ExportRecords for ImageRunLedger {
    fn export_path(&self, asset_id: &str) -> LedgerResult<Option<String>> {
        self.with(|db| {
            let mut statement = db.prepare("SELECT path FROM exports WHERE asset_id = ?")?;
            Ok(statement.query_row([asset_id], |row| row.get(0)).optional()?)
        })
    }

    fn export_paths(&self) -> LedgerResult<HashMap<String, String>> {
        self.with(|db| {
            let mut statement = db.prepare("SELECT asset_id, path FROM exports")?;
            let paths = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?;
            Ok(paths)
        })
    }

    fn record_export(&self, asset_id: &str, path: &str) -> LedgerResult<()> {
        self.with(|db| {
            db.prepare(
                "INSERT INTO exports (asset_id, path, exported_at) VALUES (?, ?, ?) ON CONFLICT(asset_id) DO UPDATE SET path = excluded.path, exported_at = excluded.exported_at",
            )?
            .execute(params![asset_id, path, self.clock.now_ms()])?;
            Ok(())
        })
    }
}

impl RunHistory for ImageRunLedger {
    fn create_run(&self, input: &CreateRunInput) -> LedgerResult<()> {
        self.transaction(|db| {
            db.prepare(
                "INSERT INTO runs (id, workflow_id, workflow_revision, scope, scope_node_id, state, request_limit, created_at) VALUES (?, ?, ?, ?, ?, 'running', ?, ?)",
            )?
            .execute(params![
                input.run_id,
                input.workflow_id,
                i64::try_from(input.workflow_revision).unwrap_or(i64::MAX),
                input.scope.kind(),
                input.scope.node_id(),
                input.request_limit,
                self.clock.now_ms(),
            ])?;
            let mut insert = db.prepare(
                "INSERT INTO attempts (run_id, node_id, variant, state, provider, model) VALUES (?, ?, ?, 'queued', ?, ?)",
            )?;
            for attempt in &input.attempts {
                insert.execute(params![
                    input.run_id,
                    attempt.node_id,
                    attempt.variant,
                    attempt.provider,
                    attempt.model
                ])?;
            }
            Ok(())
        })
    }

    fn request_cancel(&self, run_id: &str) -> LedgerResult<()> {
        self.with(|db| {
            db.prepare("UPDATE attempts SET cancel_requested = 1 WHERE run_id = ? AND state IN ('queued', 'running')")?
                .execute([run_id])?;
            Ok(())
        })
    }

    fn latest_run_id(&self, workflow_id: &str) -> LedgerResult<Option<String>> {
        self.with(|db| {
            let mut statement =
                db.prepare("SELECT id FROM runs WHERE workflow_id = ? ORDER BY created_at DESC, rowid DESC LIMIT 1")?;
            Ok(statement.query_row([workflow_id], |row| row.get(0)).optional()?)
        })
    }

    fn list_runs(&self, workflow_id: &str, limit: usize) -> LedgerResult<Vec<RunSummary>> {
        self.with(|db| {
            let mut statement = db.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM runs WHERE workflow_id = ? ORDER BY created_at DESC, rowid DESC LIMIT ?"
            ))?;
            let runs =
                statement.query_map(params![workflow_id, sql_limit(limit)], summary_from)?.collect::<Result<_, _>>()?;
            Ok(runs)
        })
    }

    fn latest_outputs(&self, workflow_id: &str) -> LedgerResult<BTreeMap<String, Vec<OutputRef>>> {
        self.with(|db| {
            let mut statement = db.prepare(
                "SELECT a.node_id, a.output FROM attempts a JOIN runs r ON r.id = a.run_id WHERE r.workflow_id = ? AND a.state = 'succeeded' AND a.output IS NOT NULL ORDER BY a.id DESC",
            )?;
            let mut rows = statement.query([workflow_id])?;
            let mut latest = BTreeMap::new();
            while let Some(row) = rows.next()? {
                let output: String = row.get(1)?;
                latest.entry(row.get(0)?).or_insert_with(|| parse_output(Some(&output)));
            }
            Ok(latest)
        })
    }

    fn latest_output_sequence(&self, workflow_id: &str) -> LedgerResult<BTreeMap<String, i64>> {
        self.with(|db| {
            let mut statement = db.prepare(
                "SELECT a.node_id, MAX(a.id) FROM attempts a JOIN runs r ON r.id = a.run_id WHERE r.workflow_id = ? AND a.state = 'succeeded' AND a.output IS NOT NULL GROUP BY a.node_id",
            )?;
            let latest =
                statement.query_map([workflow_id], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?;
            Ok(latest)
        })
    }

    fn image_asset_ids(&self) -> LedgerResult<BTreeMap<String, Vec<String>>> {
        let mut workflows = self.generated_by(1)?;
        workflows.retain(|_, ids| !ids.is_empty());
        Ok(workflows)
    }

    fn run_asset_ids(&self) -> LedgerResult<BTreeMap<String, Vec<String>>> {
        self.generated_by(0)
    }

    fn generated_attempts(&self, workflow_id: Option<&str>, limit: usize) -> LedgerResult<Vec<GeneratedAttempt>> {
        self.with(|db| {
            let sql = format!("{GENERATED} AND (?1 IS NULL OR r.workflow_id = ?1) {NEWEST_FIRST} LIMIT ?2");
            let mut statement = db.prepare(&sql)?;
            let attempts = statement
                .query_map(params![workflow_id, sql_limit(limit)], generated_attempt_from)?
                .collect::<Result<_, _>>()?;
            Ok(attempts)
        })
    }

    fn generated_asset(&self, asset_id: &str) -> LedgerResult<Option<GeneratedAsset>> {
        self.with(|db| {
            if asset_id.is_empty() {
                return Ok(None);
            }
            // Narrowed to outputs whose JSON text contains the id; the match is confirmed on the
            // parsed output, so this only skips parsing attempts that cannot name the asset.
            let mut statement = db.prepare(&format!("{GENERATED} AND instr(a.output, ?1) > 0 {NEWEST_FIRST}"))?;
            let mut rows = statement.query([asset_id])?;
            while let Some(row) = rows.next()? {
                let attempt = generated_attempt_from(row)?;
                if let Some(image) = attempt.output.iter().find(|image| image.asset_id == asset_id).cloned() {
                    return Ok(Some(GeneratedAsset { attempt, image }));
                }
            }
            Ok(None)
        })
    }

    fn generated_assets(&self, asset_ids: &[String]) -> LedgerResult<HashMap<String, GeneratedAsset>> {
        self.with(|db| {
            let wanted: HashSet<&str> = asset_ids.iter().map(String::as_str).collect();
            let mut found: HashMap<String, GeneratedAsset> = HashMap::new();
            if wanted.is_empty() {
                return Ok(found);
            }
            let mut statement = db.prepare(&format!("{GENERATED} {NEWEST_FIRST}"))?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let attempt = generated_attempt_from(row)?;
                for image in &attempt.output {
                    // Rows come newest first, so the first attempt naming an asset is its newest.
                    if wanted.contains(image.asset_id.as_str()) && !found.contains_key(&image.asset_id) {
                        let asset = GeneratedAsset { attempt: attempt.clone(), image: image.clone() };
                        found.insert(image.asset_id.clone(), asset);
                    }
                }
                if found.len() == wanted.len() {
                    break;
                }
            }
            Ok(found)
        })
    }

    fn interrupt_in_flight(&self) -> LedgerResult<Vec<String>> {
        self.transaction(|db| {
            let runs = ids(db, "SELECT id FROM runs WHERE state = 'running' ORDER BY created_at", [])?;
            let at = self.clock.now_ms();
            db.prepare(
                "UPDATE attempts SET state = 'interrupted', finished_at = ? WHERE state IN ('queued', 'running')",
            )?
            .execute([at])?;
            db.prepare(
                "UPDATE runs SET state = 'interrupted', finished_at = ?, end_reason = 'app-restart' WHERE state = 'running'",
            )?
            .execute([at])?;
            Ok(runs)
        })
    }

    fn prune_runs(&self, keep: usize) -> LedgerResult<Vec<String>> {
        self.transaction(|db| {
            let mut holding: HashSet<String> = HashSet::new();
            let mut statement = db.prepare(LATEST_PER_NODE)?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                if self.is_live_node(&row.get::<_, String>(0)?, &row.get::<_, String>(1)?) {
                    holding.insert(row.get(2)?);
                }
            }
            let mut old = ids(db, OLDER_THAN_RECENT, [sql_limit(keep)])?;
            old.retain(|run_id| !holding.contains(run_id));
            delete_runs(db, &old)?;
            Ok(old)
        })
    }

    fn delete_workflow_runs(&self, workflow_id: &str) -> LedgerResult<Vec<String>> {
        self.transaction(|db| {
            let runs = ids(db, "SELECT id FROM runs WHERE workflow_id = ? ORDER BY created_at", [workflow_id])?;
            delete_runs(db, &runs)?;
            Ok(runs)
        })
    }

    fn close(&self) {
        if let Some(db) = self.slot().take() {
            reclaim_sqlite_pages(&db);
            drop(db);
        }
    }
}

#[cfg(test)]
mod sqlite_memory_tests {
    use std::sync::Arc;

    use aiden_core::FakeClock;
    use aiden_testkit::TempRoot;

    use super::{ImageRunLedger, ImageRunLedgerOptions, RunHistory as _};

    #[test]
    fn image_run_ledger_applies_memory_caps_and_shrinks_safely() {
        let dir = TempRoot::new();
        let mut options = ImageRunLedgerOptions::new(dir.path().to_path_buf());
        options.clock = Arc::new(FakeClock::new(1_000));
        let ledger = ImageRunLedger::open(&options).unwrap();
        {
            let slot = ledger.slot();
            let db = slot.as_ref().unwrap();
            let mmap: i64 = db.query_row("PRAGMA mmap_size", [], |r| r.get(0)).unwrap();
            let cache: i64 = db.query_row("PRAGMA cache_size", [], |r| r.get(0)).unwrap();
            assert_eq!(mmap, 0);
            assert_eq!(cache, aiden_fs::sqlite::SQLITE_CACHE_SIZE_KIB);
            let wait: i64 = db.query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
            assert_eq!(wait, 5_000, "a backup may hold the file for a moment");
        }
        ledger.shrink_memory();
        ledger.close();
        ledger.shrink_memory();
    }
}
