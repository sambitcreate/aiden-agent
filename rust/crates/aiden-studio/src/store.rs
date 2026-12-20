//! Content-addressed SQLite + blob store for Studio assets
//! (`main/services/studio-assets/store.ts`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, UNIX_EPOCH};

use aiden_core::{Clock, SystemClock};
use aiden_fs::durable::{WriteAtomic, sync_directory, write_file_atomic};
use aiden_fs::sha256::sha256_hex;
use aiden_fs::sqlite::{
    apply_sqlite_memory_caps, initialize_sqlite_reclamation, reclaim_sqlite_pages, shrink_sqlite_memory,
};
use aiden_fs::time::iso_string;
use rusqlite::{Connection, OptionalExtension, params};

use crate::contract::{
    STUDIO_ASSET_LIMITS, StudioAssetError, StudioAssetErrorCode, StudioAssetHolder, StudioAssetHolderKind,
    StudioAssetLimits, StudioAssetMediaType, StudioAssetRecord, StudioAssetThumbnailEdge, holder_key,
    is_studio_asset_id, parse_holder_key,
};
use crate::image_validation::validate_studio_image;
use crate::thumbnailer::{StudioAssetThumbnailInput, StudioAssetThumbnailer};

/// Periodic collection interval while the store is open (`STUDIO_ASSET_GC_INTERVAL_MS`).
pub const STUDIO_ASSET_GC_INTERVAL_MS: u64 = 20 * 60 * 1000;

const MAX_REMEMBERED_THUMBNAIL_FAILURES: usize = 512;
const DATABASE_FILE: &str = "assets-v1.sqlite";
const DATABASE_SIDECARS: [&str; 3] = ["", "-wal", "-shm"];
const SQLITE_CORRUPT: i32 = 11;
const SQLITE_NOTADB: i32 = 26;

const SCHEMA: &str = "
  CREATE TABLE assets (id TEXT PRIMARY KEY, media_type TEXT NOT NULL, bytes INTEGER NOT NULL,
    width INTEGER NOT NULL, height INTEGER NOT NULL, created_at INTEGER NOT NULL, touched_at INTEGER NOT NULL);
  CREATE TABLE holds (holder TEXT NOT NULL, asset_id TEXT NOT NULL REFERENCES assets(id),
    PRIMARY KEY (holder, asset_id));
  CREATE INDEX holds_by_asset ON holds(asset_id);
  PRAGMA user_version=1;
";

const RECOVERY_SCHEMA: &str = "
  CREATE TABLE IF NOT EXISTS recovered (asset_id TEXT PRIMARY KEY REFERENCES assets(id));
  CREATE TABLE IF NOT EXISTS recovery_pending (id INTEGER PRIMARY KEY CHECK (id = 1));
";

const UNSUPPORTED_SCHEMA_MSG: &str = "The studio asset database uses an unsupported schema.";
const NEWER_SCHEMA_MSG: &str = "The studio asset database was created by a newer version of Aiden.";

/// Opaque handle returned by [`StudioAssetStoreTimers::set_interval`].
pub type TimerHandle = u64;

/// Timer seam for periodic collection (`StudioAssetStoreTimers`).
pub trait StudioAssetStoreTimers: Send + Sync {
    /// Schedule `callback` to run every `ms` milliseconds.
    fn set_interval(&self, callback: Arc<dyn Fn() + Send + Sync>, ms: u64) -> TimerHandle;
    /// Cancel a previously scheduled interval.
    fn clear_interval(&self, handle: TimerHandle);
}

/// Real background-thread interval timer using `Condvar::wait_timeout` so cancellation wakes
/// immediately without calling `std::thread::sleep`.
#[derive(Default)]
pub struct StdStudioTimers {
    inner: Mutex<StdTimersInner>,
}

#[derive(Default)]
struct StdTimersInner {
    next_id: TimerHandle,
    live: HashMap<TimerHandle, Arc<(Mutex<bool>, Condvar)>>,
}

impl StudioAssetStoreTimers for StdStudioTimers {
    fn set_interval(&self, callback: Arc<dyn Fn() + Send + Sync>, ms: u64) -> TimerHandle {
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let handle = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.next_id = inner.next_id.wrapping_add(1);
            let id = inner.next_id;
            inner.live.insert(id, Arc::clone(&stop));
            id
        };
        let period = Duration::from_millis(ms.max(1));
        drop(std::thread::Builder::new().name("aiden-studio-gc".to_owned()).spawn(move || {
            let (lock, cvar) = &*stop;
            let mut stopped = lock.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                if *stopped {
                    break;
                }
                let (guard, timeout) = cvar.wait_timeout(stopped, period).unwrap_or_else(|p| p.into_inner());
                stopped = guard;
                if *stopped {
                    break;
                }
                if timeout.timed_out() {
                    drop(stopped);
                    callback();
                    stopped = lock.lock().unwrap_or_else(|p| p.into_inner());
                }
            }
        }));
        handle
    }

    fn clear_interval(&self, handle: TimerHandle) {
        let stop = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.live.remove(&handle)
        };
        if let Some(stop) = stop {
            let (lock, cvar) = &*stop;
            let mut stopped = lock.lock().unwrap_or_else(|p| p.into_inner());
            *stopped = true;
            cvar.notify_all();
        }
    }
}

/// Directory entry returned by [`StudioAssetStoreIo::read_dir`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudioDirEntry {
    /// Entry filename.
    pub name: String,
    /// Whether this entry is a directory.
    pub is_dir: bool,
}

/// Optional filesystem seam for fault-injection and race-condition tests.
pub trait StudioAssetStoreIo: Send + Sync {
    /// List entries inside `dir`.
    fn read_dir(&self, dir: &Path) -> io::Result<Vec<StudioDirEntry>> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
            entries.push(StudioDirEntry { name, is_dir });
        }
        Ok(entries)
    }

    /// Remove `path`, ignoring `NotFound` (`fs.rm(path, { force: true })`).
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// Atomically create a new private blob file (`writeFileAtomic` with `exclusive: true`, mode 0600, mkdir 0700).
    fn write_blob(&self, target: &Path, bytes: &[u8]) -> Result<(), aiden_fs::StoreError> {
        write_file_atomic(
            target,
            bytes,
            WriteAtomic { mode: Some(0o600), exclusive: true, mkdir_mode: Some(0o700), ..Default::default() },
        )
    }
}

/// Default OS filesystem implementation.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealStudioAssetIo;

impl StudioAssetStoreIo for RealStudioAssetIo {}

/// Availability of the store (`StudioAssetStoreStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudioAssetStoreStatus {
    /// Never opened or shut down.
    Closed,
    /// Open and usable.
    Open,
    /// Last `initialize()` failed; `initialize()` may be called again to retry.
    Failed,
}

/// Error returned by [`StudioAssetStore`] operations.
#[derive(Debug, thiserror::Error)]
pub enum StudioAssetStoreError {
    /// Domain error with a [`StudioAssetErrorCode`].
    #[error(transparent)]
    Asset(#[from] StudioAssetError),
    /// OS filesystem error.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Durable write error.
    #[error(transparent)]
    Store(#[from] aiden_fs::StoreError),
    /// SQLite error.
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    /// Any other failure.
    #[error("{0}")]
    Other(String),
}

impl StudioAssetStoreError {
    /// Return the domain error code when this is a [`StudioAssetError`].
    pub fn code(&self) -> Option<StudioAssetErrorCode> {
        match self {
            Self::Asset(err) => Some(err.code),
            _ => None,
        }
    }

    fn is_unusable_database(&self) -> bool {
        match self {
            Self::Asset(err) => err.code == StudioAssetErrorCode::Unavailable && err.message == UNSUPPORTED_SCHEMA_MSG,
            Self::Sqlite(rusqlite::Error::SqliteFailure(ffi_err, _)) => {
                let primary = ffi_err.extended_code & 0xff;
                primary == SQLITE_CORRUPT || primary == SQLITE_NOTADB
            }
            _ => false,
        }
    }
}

/// Usage summary returned by [`StudioAssetStore::usage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudioAssetUsage {
    /// Number of stored assets.
    pub assets: u64,
    /// Total bytes across stored assets.
    pub bytes: u64,
}

/// Result returned by [`StudioAssetStore::collect_garbage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudioAssetGcResult {
    /// Number of deleted assets.
    pub deleted_assets: u64,
    /// Total bytes freed.
    pub freed_bytes: u64,
}

/// Input to [`StudioAssetStore::put`].
#[derive(Debug, Clone)]
pub struct PutStudioAssetInput<'a> {
    /// Raw image bytes.
    pub bytes: &'a [u8],
    /// Optional caller-declared MIME type (verified against magic bytes).
    pub declared_mime_type: Option<&'a str>,
}

/// Result returned by [`StudioAssetStore::read`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudioAssetReadOutput {
    /// Stored metadata row.
    pub record: StudioAssetRecord,
    /// Validated original bytes.
    pub bytes: Vec<u8>,
}

/// Result returned by [`StudioAssetStore::thumbnail`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudioAssetThumbnailBody {
    /// Rendered PNG bytes, or original bytes when within edge / on decode fallback.
    pub bytes: Vec<u8>,
    /// Media type of `bytes`.
    pub media_type: StudioAssetMediaType,
}

/// Error callback type for non-fatal housekeeping failures.
pub type StoreErrorCallback = Arc<dyn Fn(&StudioAssetStoreError) + Send + Sync>;

/// Warning callback type for recoveries (quarantined DB or re-indexed blobs).
pub type StoreWarningCallback = Arc<dyn Fn(&str, Option<&StudioAssetStoreError>) + Send + Sync>;

/// Options for constructing [`StudioAssetStore`] (`StudioAssetStoreOptions`).
pub struct StudioAssetStoreOptions {
    /// Resolved lazily on `initialize()` so a disabled feature never touches userData.
    pub root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Thumbnail renderer.
    pub thumbnailer: Arc<dyn StudioAssetThumbnailer>,
    /// Time source (defaults to [`SystemClock`]).
    pub clock: Arc<dyn Clock>,
    /// Resource and GC limits (defaults to [`STUDIO_ASSET_LIMITS`]).
    pub limits: StudioAssetLimits,
    /// Non-fatal housekeeping failure observer.
    pub on_error: Option<StoreErrorCallback>,
    /// Recovery warning observer.
    pub on_warning: Option<StoreWarningCallback>,
    /// Periodic GC interval in milliseconds (defaults to [`STUDIO_ASSET_GC_INTERVAL_MS`]).
    pub gc_interval_ms: u64,
    /// Timer implementation (defaults to [`StdStudioTimers`]).
    pub timers: Arc<dyn StudioAssetStoreTimers>,
    /// Filesystem seam (defaults to [`RealStudioAssetIo`]).
    pub io: Arc<dyn StudioAssetStoreIo>,
}

impl StudioAssetStoreOptions {
    /// Construct options with production defaults for everything except `root` and `thumbnailer`.
    pub fn new(
        root: impl Fn() -> PathBuf + Send + Sync + 'static,
        thumbnailer: Arc<dyn StudioAssetThumbnailer>,
    ) -> Self {
        Self {
            root: Arc::new(root),
            thumbnailer,
            clock: Arc::new(SystemClock::new()),
            limits: STUDIO_ASSET_LIMITS,
            on_error: None,
            on_warning: None,
            gc_interval_ms: STUDIO_ASSET_GC_INTERVAL_MS,
            timers: Arc::new(StdStudioTimers::default()),
            io: Arc::new(RealStudioAssetIo),
        }
    }
}

#[derive(Clone)]
enum ThumbnailFlightResult {
    Ok(StudioAssetThumbnailBody),
    ErrAsset(StudioAssetError),
    ErrOther(String),
}

struct InFlightThumbnail {
    result: Mutex<Option<ThumbnailFlightResult>>,
    ready: Condvar,
}

impl InFlightThumbnail {
    fn new() -> Self {
        Self { result: Mutex::new(None), ready: Condvar::new() }
    }

    fn finish(&self, outcome: ThumbnailFlightResult) {
        let mut guard = self.result.lock().unwrap_or_else(|p| p.into_inner());
        *guard = Some(outcome);
        self.ready.notify_all();
    }

    fn wait(&self) -> Result<StudioAssetThumbnailBody, StudioAssetStoreError> {
        let mut guard = self.result.lock().unwrap_or_else(|p| p.into_inner());
        while guard.is_none() {
            guard = self.ready.wait(guard).unwrap_or_else(|p| p.into_inner());
        }
        match guard.as_ref() {
            Some(ThumbnailFlightResult::Ok(body)) => Ok(body.clone()),
            Some(ThumbnailFlightResult::ErrAsset(err)) => Err(StudioAssetStoreError::Asset(err.clone())),
            Some(ThumbnailFlightResult::ErrOther(msg)) => Err(StudioAssetStoreError::Other(msg.clone())),
            None => Err(StudioAssetStoreError::Other("thumbnail load failed".to_owned())),
        }
    }
}

#[derive(Clone)]
enum OpenFlightResult {
    Ok,
    ErrAsset(StudioAssetError),
    ErrOther(String),
}

impl OpenFlightResult {
    fn from_result(result: &Result<(), StudioAssetStoreError>) -> Self {
        match result {
            Ok(()) => Self::Ok,
            Err(StudioAssetStoreError::Asset(err)) => Self::ErrAsset(err.clone()),
            Err(other) => Self::ErrOther(other.to_string()),
        }
    }

    fn into_result(self) -> Result<(), StudioAssetStoreError> {
        match self {
            Self::Ok => Ok(()),
            Self::ErrAsset(err) => Err(StudioAssetStoreError::Asset(err)),
            Self::ErrOther(msg) => Err(StudioAssetStoreError::Other(msg)),
        }
    }
}

struct OpenFlight {
    done: Mutex<Option<OpenFlightResult>>,
    ready: Condvar,
}

impl OpenFlight {
    fn new() -> Self {
        Self { done: Mutex::new(None), ready: Condvar::new() }
    }

    fn finish(&self, outcome: OpenFlightResult) {
        let mut guard = self.done.lock().unwrap_or_else(|p| p.into_inner());
        *guard = Some(outcome);
        self.ready.notify_all();
    }

    fn wait(&self) -> Result<(), StudioAssetStoreError> {
        let mut guard = self.done.lock().unwrap_or_else(|p| p.into_inner());
        while guard.is_none() {
            guard = self.ready.wait(guard).unwrap_or_else(|p| p.into_inner());
        }
        guard.clone().map_or(Ok(()), OpenFlightResult::into_result)
    }
}

struct OpenFlightGuard<'a> {
    store: &'a StudioAssetStore,
    flight: Arc<OpenFlight>,
    finished: bool,
}

impl<'a> OpenFlightGuard<'a> {
    fn new(store: &'a StudioAssetStore, flight: Arc<OpenFlight>) -> Self {
        Self { store, flight, finished: false }
    }

    fn complete(mut self, result: &Result<(), StudioAssetStoreError>) {
        self.finished = true;
        {
            let mut state = self.store.lock_lifecycle();
            state.opening = None;
            match result {
                Ok(()) => state.failed = false,
                Err(_) => state.failed = true,
            }
        }
        self.flight.finish(OpenFlightResult::from_result(result));
    }
}

impl Drop for OpenFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            {
                let mut state = self.store.lock_lifecycle();
                state.opening = None;
                state.db = None;
                state.failed = true;
            }
            self.flight.finish(OpenFlightResult::ErrOther("studio asset store open panicked".to_owned()));
        }
    }
}

struct ThumbnailFlightGuard<'a> {
    store: &'a StudioAssetStore,
    key: String,
    flight: Arc<InFlightThumbnail>,
    finished: bool,
}

impl<'a> ThumbnailFlightGuard<'a> {
    fn new(store: &'a StudioAssetStore, key: String, flight: Arc<InFlightThumbnail>) -> Self {
        Self { store, key, flight, finished: false }
    }

    fn complete(mut self, result: &Result<StudioAssetThumbnailBody, StudioAssetStoreError>) {
        self.finished = true;
        {
            let mut loads = self.store.inner.thumbnail_loads.lock().unwrap_or_else(|p| p.into_inner());
            loads.remove(&self.key);
        }
        let outcome = match result {
            Ok(body) => ThumbnailFlightResult::Ok(body.clone()),
            Err(StudioAssetStoreError::Asset(err)) => ThumbnailFlightResult::ErrAsset(err.clone()),
            Err(other) => ThumbnailFlightResult::ErrOther(other.to_string()),
        };
        self.flight.finish(outcome);
    }
}

impl Drop for ThumbnailFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            {
                let mut loads = self.store.inner.thumbnail_loads.lock().unwrap_or_else(|p| p.into_inner());
                loads.remove(&self.key);
            }
            self.flight.finish(ThumbnailFlightResult::ErrOther("studio asset thumbnail render panicked".to_owned()));
        }
    }
}

/// Fair FIFO ticket lock matching TS's `blobWrites` promise chain.
///
/// Operations acquire a monotonically increasing ticket and run strictly in arrival order.
/// Releasing the guard (including during unwind on panic) advances `serving` so later waiters
/// are never blocked by a failed or panicking operation.
struct FifoQueue {
    state: Mutex<FifoQueueState>,
    turn: Condvar,
}

struct FifoQueueState {
    next_ticket: u64,
    serving: u64,
}

struct FifoQueueGuard<'a> {
    queue: &'a FifoQueue,
}

impl FifoQueue {
    fn new() -> Self {
        Self { state: Mutex::new(FifoQueueState { next_ticket: 0, serving: 0 }), turn: Condvar::new() }
    }

    fn lock(&self) -> FifoQueueGuard<'_> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let my_ticket = state.next_ticket;
        state.next_ticket = state.next_ticket.wrapping_add(1);
        while state.serving != my_ticket {
            state = self.turn.wait(state).unwrap_or_else(|p| p.into_inner());
        }
        FifoQueueGuard { queue: self }
    }
}

impl Drop for FifoQueueGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.queue.state.lock().unwrap_or_else(|p| p.into_inner());
        state.serving = state.serving.wrapping_add(1);
        self.queue.turn.notify_all();
    }
}

struct StoreLifecycle {
    db: Option<Arc<Mutex<Connection>>>,
    root: PathBuf,
    failed: bool,
    opening: Option<Arc<OpenFlight>>,
    gc_timer: Option<TimerHandle>,
}

struct ThumbnailFailureCache {
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl ThumbnailFailureCache {
    fn new() -> Self {
        Self { set: HashSet::new(), order: VecDeque::new() }
    }

    fn contains(&self, key: &str) -> bool {
        self.set.contains(key)
    }

    fn insert(&mut self, key: String) {
        if self.set.insert(key.clone()) {
            self.order.push_back(key);
            if self.set.len() > MAX_REMEMBERED_THUMBNAIL_FAILURES
                && let Some(oldest) = self.order.pop_front()
            {
                self.set.remove(&oldest);
            }
        }
    }

    fn clear(&mut self) {
        self.set.clear();
        self.order.clear();
    }
}

struct StoreInner {
    options: StudioAssetStoreOptions,
    lifecycle: Mutex<StoreLifecycle>,
    /// FIFO queue serializing operations that create or unlink blobs (`put`, `collect_garbage`,
    /// `sweep_orphan_files`) and drained by `close()` before closing the SQLite connection.
    blob_writes: FifoQueue,
    thumbnail_loads: Mutex<HashMap<String, Arc<InFlightThumbnail>>>,
    thumbnail_failures: Mutex<ThumbnailFailureCache>,
}

/// Content-addressed image store for Studio features (`StudioAssetStore`).
#[derive(Clone)]
pub struct StudioAssetStore {
    inner: Arc<StoreInner>,
}

impl StudioAssetStore {
    /// Construct a closed store; call [`Self::initialize`] before use.
    pub fn new(options: StudioAssetStoreOptions) -> Self {
        Self {
            inner: Arc::new(StoreInner {
                options,
                lifecycle: Mutex::new(StoreLifecycle {
                    db: None,
                    root: PathBuf::new(),
                    failed: false,
                    opening: None,
                    gc_timer: None,
                }),
                blob_writes: FifoQueue::new(),
                thumbnail_loads: Mutex::new(HashMap::new()),
                thumbnail_failures: Mutex::new(ThumbnailFailureCache::new()),
            }),
        }
    }

    /// Current store availability (`closed`, `open`, or `failed`).
    pub fn status(&self) -> StudioAssetStoreStatus {
        let state = self.lock_lifecycle();
        if state.db.is_some() {
            StudioAssetStoreStatus::Open
        } else if state.failed {
            StudioAssetStoreStatus::Failed
        } else {
            StudioAssetStoreStatus::Closed
        }
    }

    /// Open the database, run startup housekeeping, and start periodic collection.
    /// Concurrent `initialize()` calls share a single open.
    pub fn initialize(&self) -> Result<(), StudioAssetStoreError> {
        let flight = {
            let mut state = self.lock_lifecycle();
            if state.db.is_some() {
                return Ok(());
            }
            if let Some(existing) = state.opening.clone() {
                Err(existing)
            } else {
                let flight = Arc::new(OpenFlight::new());
                state.opening = Some(Arc::clone(&flight));
                Ok(flight)
            }
        };

        let flight = match flight {
            Ok(leader) => leader,
            Err(waiter) => {
                return waiter.wait();
            }
        };

        let guard = OpenFlightGuard::new(self, flight);
        let result = self.open();
        guard.complete(&result);
        result
    }

    fn open(&self) -> Result<(), StudioAssetStoreError> {
        let root = (self.inner.options.root)();
        create_dir_private(&root.join("blobs"))?;
        create_dir_private(&root.join("thumbs"))?;
        let file = root.join(DATABASE_FILE);

        let (db, recovering) = self.connect(&file, None)?;
        let db_arc = Arc::new(Mutex::new(db));
        {
            let mut state = self.lock_lifecycle();
            state.db = Some(Arc::clone(&db_arc));
            state.root = root.clone();
        }

        if let Err(error) = self.housekeep(recovering) {
            if !error.is_unusable_database() {
                self.emit_error(&error);
            } else {
                // Opening reads only the header and schema, so a damaged table page first
                // shows up in the full scan. Close, quarantine, and rebuild once.
                {
                    let mut state = self.lock_lifecycle();
                    state.db = None;
                }
                drop(db_arc);
                let (rebuilt_db, rebuilt_recovering) = self.connect(&file, Some(&error))?;
                {
                    let mut state = self.lock_lifecycle();
                    state.db = Some(Arc::new(Mutex::new(rebuilt_db)));
                }
                if let Err(retry_error) = self.housekeep(rebuilt_recovering) {
                    self.emit_error(&retry_error);
                }
            }
        }

        let weak: Weak<StoreInner> = Arc::downgrade(&self.inner);
        let handle = self.inner.options.timers.set_interval(
            Arc::new(move || {
                if let Some(inner) = weak.upgrade() {
                    let store = StudioAssetStore { inner };
                    store.collect_periodically();
                }
            }),
            self.inner.options.gc_interval_ms,
        );
        {
            let mut state = self.lock_lifecycle();
            state.gc_timer = Some(handle);
        }
        Ok(())
    }

    fn connect(
        &self,
        file: &Path,
        damaged: Option<&StudioAssetStoreError>,
    ) -> Result<(Connection, bool), StudioAssetStoreError> {
        let mut opened: Option<(Connection, bool)> = None;
        let mut cause_owned: Option<StudioAssetStoreError> = None;

        if damaged.is_none() {
            match open_database(file) {
                Ok(pair) => opened = Some(pair),
                Err(err) => {
                    if !err.is_unusable_database() {
                        return Err(err);
                    }
                    cause_owned = Some(err);
                }
            }
        }

        let (db, recovering) = match opened {
            Some(pair) => pair,
            None => {
                let quarantined = quarantine_database(file, self.now_ms())?;
                let pair = open_database(file)?;
                let basename = quarantined
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| quarantined.display().to_string());
                let cause_ref = damaged.or(cause_owned.as_ref());
                self.emit_warning(
                    &format!(
                        "The studio asset database could not be read and was moved aside as {basename}; rebuilding it from stored images."
                    ),
                    cause_ref,
                );
                pair
            }
        };

        if let Err(err) = restrict_database_files(file) {
            drop(db);
            return Err(err.into());
        }
        reclaim_sqlite_pages(&db);
        Ok((db, recovering))
    }

    fn housekeep(&self, recovering: bool) -> Result<(), StudioAssetStoreError> {
        {
            let _guard = self.lock_blob_writes();
            self.sweep_orphan_files(recovering)?;
        }
        let _ = self.collect_garbage()?;
        Ok(())
    }

    fn collect_periodically(&self) {
        if self.lock_lifecycle().db.is_none() {
            return;
        }
        if let Err(error) = self.collect_garbage() {
            if error.code() == Some(StudioAssetErrorCode::Unavailable) && self.lock_lifecycle().db.is_none() {
                return;
            }
            self.emit_error(&error);
        }
    }

    /// Release cached SQLite pager memory (`PRAGMA shrink_memory`) if the store is currently open.
    pub fn shrink_memory(&self) {
        let db = self.lock_lifecycle().db.clone();
        if let Some(db) = db {
            let conn = db.lock().unwrap_or_else(|p| p.into_inner());
            shrink_sqlite_memory(&conn);
        }
    }

    /// Close the store. New operations fail with `unavailable` immediately; any in-flight
    /// blob write drains before the SQLite handle is closed.
    pub fn close(&self) {
        loop {
            let opening = { self.lock_lifecycle().opening.clone() };
            if let Some(flight) = opening {
                drop(flight.wait());
                continue;
            }
            break;
        }

        let (db, gc_timer) = {
            let mut state = self.lock_lifecycle();
            state.failed = false;
            (state.db.take(), state.gc_timer.take())
        };
        let Some(db) = db else {
            return;
        };
        if let Some(handle) = gc_timer {
            self.inner.options.timers.clear_interval(handle);
        }
        self.inner.thumbnail_failures.lock().unwrap_or_else(|p| p.into_inner()).clear();

        // Drain any in-flight put / GC / sweep before reclaiming and closing the database handle.
        let _drain = self.lock_blob_writes();
        {
            let conn = db.lock().unwrap_or_else(|p| p.into_inner());
            reclaim_sqlite_pages(&conn);
        }
        drop(db);
    }

    /// Look up metadata for `asset_id`, returning `None` if absent or invalid.
    pub fn get(&self, asset_id: &str) -> Result<Option<StudioAssetRecord>, StudioAssetStoreError> {
        if !is_studio_asset_id(asset_id) {
            return Ok(None);
        }
        let (db, _) = self.require_db_and_root()?;
        let conn = db.lock().unwrap_or_else(|p| p.into_inner());
        row_in_conn(&conn, asset_id)
    }

    /// Current asset count and total bytes stored.
    pub fn usage(&self) -> Result<StudioAssetUsage, StudioAssetStoreError> {
        let (db, _) = self.require_db_and_root()?;
        let conn = db.lock().unwrap_or_else(|p| p.into_inner());
        usage_in_conn(&conn)
    }

    /// Validate, deduplicate, and store an image asset.
    pub fn put(&self, input: PutStudioAssetInput<'_>) -> Result<StudioAssetRecord, StudioAssetStoreError> {
        let _guard = self.lock_blob_writes();
        self.put_now(input)
    }

    fn put_now(&self, input: PutStudioAssetInput<'_>) -> Result<StudioAssetRecord, StudioAssetStoreError> {
        let (db, root) = self.require_db_and_root()?;
        let limits = self.inner.options.limits;
        let incoming_bytes = input.bytes.len() as u64;
        if incoming_bytes > limits.max_asset_bytes {
            return Err(StudioAssetError::new(
                StudioAssetErrorCode::TooLarge,
                format!("The image is larger than the {} MiB asset limit.", limits.max_asset_bytes / (1024 * 1024)),
            )
            .into());
        }
        let image = validate_studio_image(input.bytes, input.declared_mime_type, limits.into())?;
        let id = sha256_hex(input.bytes);

        {
            let conn = db.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(existing) = row_in_conn(&conn, &id)? {
                conn.execute("UPDATE assets SET touched_at = ?1 WHERE id = ?2", params![self.now_ms(), id])?;
                return Ok(existing);
            }
        }

        let exceeds = {
            let conn = db.lock().unwrap_or_else(|p| p.into_inner());
            exceeds_quota_in_conn(&conn, &limits, incoming_bytes)?
        };
        if exceeds {
            if let Err(err) = self.collect_garbage_now() {
                self.emit_error(&err);
            }
            let conn = db.lock().unwrap_or_else(|p| p.into_inner());
            if exceeds_quota_in_conn(&conn, &limits, incoming_bytes)? {
                let message = quota_message_in_conn(&conn, &limits)?;
                return Err(StudioAssetError::new(StudioAssetErrorCode::Quota, message).into());
            }
        }

        let target = blob_path(&root, &id);
        match self.inner.options.io.write_blob(&target, input.bytes) {
            Ok(()) => {}
            Err(err) if err.code() == Some("EEXIST") => {
                let size = fs::metadata(&target)?.len();
                if size != incoming_bytes {
                    return Err(StudioAssetError::new(
                        StudioAssetErrorCode::Unavailable,
                        "A stored studio asset is damaged.",
                    )
                    .into());
                }
            }
            Err(err) => return Err(err.into()),
        }

        let now = self.now_ms();
        {
            let conn = db.lock().unwrap_or_else(|p| p.into_inner());
            conn.execute(
                "INSERT OR IGNORE INTO assets (id, media_type, bytes, width, height, created_at, touched_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    id,
                    image.media_type.as_str(),
                    i64::try_from(incoming_bytes).unwrap_or(i64::MAX),
                    i64::from(image.width),
                    i64::from(image.height),
                    now,
                    now
                ],
            )?;
        }

        // Matches TS line 430: requireRow re-checks that the store is still open.
        let (live_db, _) = self.require_db_and_root()?;
        let conn = live_db.lock().unwrap_or_else(|p| p.into_inner());
        require_row_in_conn(&conn, &id)
    }

    /// Read an asset's metadata and original bytes.
    pub fn read(&self, asset_id: &str) -> Result<StudioAssetReadOutput, StudioAssetStoreError> {
        let (db, root) = self.require_db_and_root()?;
        let record = {
            let conn = db.lock().unwrap_or_else(|p| p.into_inner());
            require_row_in_conn(&conn, asset_id)?
        };
        let bytes = read_blob(&root, &record.asset_id)?;
        Ok(StudioAssetReadOutput { record, bytes })
    }

    /// Render (or return cached) thumbnail for `asset_id`, falling back to the original when the
    /// image is already within `edge` or when decoding fails.
    pub fn thumbnail(
        &self,
        asset_id: &str,
        edge: StudioAssetThumbnailEdge,
    ) -> Result<StudioAssetThumbnailBody, StudioAssetStoreError> {
        let (db, root) = self.require_db_and_root()?;
        let record = {
            let conn = db.lock().unwrap_or_else(|p| p.into_inner());
            require_row_in_conn(&conn, asset_id)?
        };
        if record.width.max(record.height) <= edge.pixels() {
            return Ok(StudioAssetThumbnailBody {
                bytes: read_blob(&root, &record.asset_id)?,
                media_type: record.media_type,
            });
        }
        let key = format!("{}:{}", record.asset_id, edge.pixels());
        if self.inner.thumbnail_failures.lock().unwrap_or_else(|p| p.into_inner()).contains(&key) {
            return Ok(StudioAssetThumbnailBody {
                bytes: read_blob(&root, &record.asset_id)?,
                media_type: record.media_type,
            });
        }

        let (leader, flight) = {
            let mut loads = self.inner.thumbnail_loads.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(existing) = loads.get(&key) {
                (false, Arc::clone(existing))
            } else {
                let flight = Arc::new(InFlightThumbnail::new());
                loads.insert(key.clone(), Arc::clone(&flight));
                (true, flight)
            }
        };

        if !leader {
            return flight.wait();
        }

        let guard = ThumbnailFlightGuard::new(self, key.clone(), flight);
        let result = self.load_thumbnail(&root, &record, edge, &key);
        guard.complete(&result);
        result
    }

    fn load_thumbnail(
        &self,
        root: &Path,
        record: &StudioAssetRecord,
        edge: StudioAssetThumbnailEdge,
        key: &str,
    ) -> Result<StudioAssetThumbnailBody, StudioAssetStoreError> {
        let cached = thumb_path(root, &record.asset_id, edge);
        match fs::read(&cached) {
            Ok(bytes) => {
                return Ok(StudioAssetThumbnailBody { bytes, media_type: StudioAssetMediaType::Png });
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }

        let original = read_blob(root, &record.asset_id)?;
        let rendered = match self.inner.options.thumbnailer.render(StudioAssetThumbnailInput {
            bytes: original.clone(),
            media_type: record.media_type,
            edge,
        }) {
            Ok(rendered) => rendered,
            Err(_) => {
                self.inner.thumbnail_failures.lock().unwrap_or_else(|p| p.into_inner()).insert(key.to_owned());
                return Ok(StudioAssetThumbnailBody { bytes: original, media_type: record.media_type });
            }
        };

        drop(write_file_atomic(
            &cached,
            &rendered.bytes,
            WriteAtomic { mode: Some(0o600), no_fsync: true, ..Default::default() },
        ));
        Ok(StudioAssetThumbnailBody { bytes: rendered.bytes, media_type: StudioAssetMediaType::Png })
    }

    /// Atomically retain `asset_ids` for `holder`. Refuses unknown assets or unsafe holders.
    pub fn retain<S: AsRef<str>>(
        &self,
        holder: &StudioAssetHolder,
        asset_ids: &[S],
    ) -> Result<(), StudioAssetStoreError> {
        let key = holder_key(holder)?;
        let (db, _) = self.require_db_and_root()?;
        let conn = db.lock().unwrap_or_else(|p| p.into_inner());
        transaction(&conn, |tx| {
            let mut seen = HashSet::new();
            let mut insert = tx.prepare("INSERT OR IGNORE INTO holds (holder, asset_id) VALUES (?1, ?2)")?;
            for asset_id in asset_ids {
                let id = asset_id.as_ref();
                if !seen.insert(id) {
                    continue;
                }
                require_row_in_conn(tx, id)?;
                insert.execute(params![key, id])?;
            }
            Ok(())
        })
    }

    /// Release `asset_ids` for `holder`, touching `touched_at` on each removed hold.
    pub fn release<S: AsRef<str>>(
        &self,
        holder: &StudioAssetHolder,
        asset_ids: &[S],
    ) -> Result<(), StudioAssetStoreError> {
        let key = holder_key(holder)?;
        let (db, _) = self.require_db_and_root()?;
        let conn = db.lock().unwrap_or_else(|p| p.into_inner());
        let now = self.now_ms();
        transaction(&conn, |tx| {
            let mut seen = HashSet::new();
            let mut remove = tx.prepare("DELETE FROM holds WHERE holder = ?1 AND asset_id = ?2")?;
            let mut touch = tx.prepare("UPDATE assets SET touched_at = ?1 WHERE id = ?2")?;
            for asset_id in asset_ids {
                let id = asset_id.as_ref();
                if !seen.insert(id) {
                    continue;
                }
                if remove.execute(params![key, id])? > 0 {
                    touch.execute(params![now, id])?;
                }
            }
            Ok(())
        })
    }

    /// Release every hold owned by `holder` and return the number of holds removed.
    pub fn release_all_for_holder(&self, holder: &StudioAssetHolder) -> Result<u64, StudioAssetStoreError> {
        let key = holder_key(holder)?;
        let (db, _) = self.require_db_and_root()?;
        let conn = db.lock().unwrap_or_else(|p| p.into_inner());
        let now = self.now_ms();
        transaction(&conn, |tx| {
            tx.execute(
                "UPDATE assets SET touched_at = ?1 WHERE id IN (SELECT asset_id FROM holds WHERE holder = ?2)",
                params![now, key],
            )?;
            let deleted = tx.execute("DELETE FROM holds WHERE holder = ?1", params![key])?;
            Ok(deleted as u64)
        })
    }

    /// Atomically replace the exact set of assets held by `holder`.
    pub fn replace_holder<S: AsRef<str>>(
        &self,
        holder: &StudioAssetHolder,
        asset_ids: &[S],
    ) -> Result<(), StudioAssetStoreError> {
        let key = holder_key(holder)?;
        let next: HashSet<&str> = asset_ids.iter().map(AsRef::as_ref).collect();
        let (db, _) = self.require_db_and_root()?;
        let conn = db.lock().unwrap_or_else(|p| p.into_inner());
        let now = self.now_ms();
        transaction(&conn, |tx| {
            for id in &next {
                require_row_in_conn(tx, id)?;
            }
            let current: Vec<String> = {
                let mut stmt = tx.prepare("SELECT asset_id FROM holds WHERE holder = ?1")?;
                let rows = stmt.query_map(params![key], |row| row.get::<_, String>(0))?;
                let mut out = Vec::new();
                for row in rows {
                    out.push(row?);
                }
                out
            };
            let mut remove = tx.prepare("DELETE FROM holds WHERE holder = ?1 AND asset_id = ?2")?;
            let mut touch = tx.prepare("UPDATE assets SET touched_at = ?1 WHERE id = ?2")?;
            for asset_id in current {
                if next.contains(asset_id.as_str()) {
                    continue;
                }
                remove.execute(params![key, asset_id])?;
                touch.execute(params![now, asset_id])?;
            }
            let mut insert = tx.prepare("INSERT OR IGNORE INTO holds (holder, asset_id) VALUES (?1, ?2)")?;
            for id in &next {
                insert.execute(params![key, id])?;
            }
            Ok(())
        })
    }

    /// Return all holders currently keeping `asset_id` alive, ordered by holder key.
    pub fn holders(&self, asset_id: &str) -> Result<Vec<StudioAssetHolder>, StudioAssetStoreError> {
        let (db, _) = self.require_db_and_root()?;
        let conn = db.lock().unwrap_or_else(|p| p.into_inner());
        require_row_in_conn(&conn, asset_id)?;
        let mut stmt = conn.prepare("SELECT holder FROM holds WHERE asset_id = ?1 ORDER BY holder")?;
        let rows = stmt.query_map(params![asset_id], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(parse_holder_key(&row?)?);
        }
        Ok(out)
    }

    /// Ids of every holder of `kind` that holds at least one asset, sorted lexicographically.
    pub fn holder_ids(&self, kind: StudioAssetHolderKind) -> Result<Vec<String>, StudioAssetStoreError> {
        let (db, _) = self.require_db_and_root()?;
        let conn = db.lock().unwrap_or_else(|p| p.into_inner());
        let prefix = format!("{}:", kind.as_str());
        let prefix_len = i64::try_from(prefix.len()).unwrap_or(i64::MAX);
        let mut stmt =
            conn.prepare("SELECT DISTINCT holder FROM holds WHERE substr(holder, 1, ?1) = ?2 ORDER BY holder")?;
        let rows = stmt.query_map(params![prefix_len, prefix], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            let full = row?;
            out.push(full[prefix.len()..].to_owned());
        }
        Ok(out)
    }

    /// Delete unheld, non-recovered assets whose `touched_at` is older than `gc_grace_ms`.
    pub fn collect_garbage(&self) -> Result<StudioAssetGcResult, StudioAssetStoreError> {
        let _guard = self.lock_blob_writes();
        self.collect_garbage_now()
    }

    fn collect_garbage_now(&self) -> Result<StudioAssetGcResult, StudioAssetStoreError> {
        let (db, root) = self.require_db_and_root()?;
        let cutoff = self.now_ms() - self.inner.options.limits.gc_grace_ms;
        let doomed: Vec<(String, u64)> = {
            let conn = db.lock().unwrap_or_else(|p| p.into_inner());
            transaction(&conn, |tx| {
                let mut select = tx.prepare(
                    "SELECT id, bytes FROM assets WHERE touched_at < ?1 AND NOT EXISTS (SELECT 1 FROM holds WHERE holds.asset_id = assets.id) AND NOT EXISTS (SELECT 1 FROM recovered WHERE recovered.asset_id = assets.id)",
                )?;
                let rows =
                    select.query_map(params![cutoff], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?;
                let mut doomed = Vec::new();
                for row in rows {
                    let (id, bytes) = row?;
                    doomed.push((id, u64::try_from(bytes).unwrap_or(0)));
                }
                drop(select);
                let mut remove = tx.prepare("DELETE FROM assets WHERE id = ?1")?;
                for (id, _) in &doomed {
                    remove.execute(params![id])?;
                }
                Ok(doomed)
            })?
        };

        let mut touched = HashSet::new();
        for (id, _) in &doomed {
            self.remove_files(&root, id)?;
            if let Some(parent) = blob_path(&root, id).parent() {
                touched.insert(parent.to_path_buf());
            }
        }
        if !doomed.is_empty() {
            touched.insert(root.join("thumbs"));
            sync_directories(&touched);
        }
        let freed_bytes = doomed.iter().map(|(_, bytes)| *bytes).sum();
        Ok(StudioAssetGcResult { deleted_assets: doomed.len() as u64, freed_bytes })
    }

    fn sweep_orphan_files(&self, recovering: bool) -> Result<(), StudioAssetStoreError> {
        let (db, root) = self.require_db_and_root()?;
        let blobs = root.join("blobs");
        let mut touched = HashSet::new();
        let mut recovered: Vec<StudioAssetRecord> = Vec::new();

        for shard in self.inner.options.io.read_dir(&blobs)? {
            if !shard.is_dir {
                continue;
            }
            let directory = blobs.join(&shard.name);
            for entry in self.inner.options.io.read_dir(&directory)? {
                let name = entry.name;
                let staged = name.starts_with('.') && name.ends_with(".tmp");
                if !staged {
                    if !is_studio_asset_id(&name) {
                        continue;
                    }
                    let has_row = {
                        let conn = db.lock().unwrap_or_else(|p| p.into_inner());
                        row_in_conn(&conn, &name)?.is_some()
                    };
                    if has_row {
                        continue;
                    }
                }
                let file = directory.join(&name);
                if recovering
                    && !staged
                    && name.len() >= 2
                    && shard.name == name[..2]
                    && let Some(record) = self.revalidate_blob(&file, &name)?
                {
                    recovered.push(record);
                    continue;
                }
                self.inner.options.io.remove_file(&file)?;
                touched.insert(directory.clone());
            }
        }

        if recovering {
            let now = self.now_ms();
            let conn = db.lock().unwrap_or_else(|p| p.into_inner());
            transaction(&conn, |tx| {
                tx.execute("DELETE FROM recovery_pending", [])?;
                let mut insert = tx.prepare(
                    "INSERT OR IGNORE INTO assets (id, media_type, bytes, width, height, created_at, touched_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?;
                let mut mark = tx.prepare("INSERT OR IGNORE INTO recovered (asset_id) VALUES (?1)")?;
                for asset in &recovered {
                    insert.execute(params![
                        asset.asset_id,
                        asset.media_type.as_str(),
                        i64::try_from(asset.bytes).unwrap_or(i64::MAX),
                        i64::from(asset.width),
                        i64::from(asset.height),
                        asset.created_at,
                        now
                    ])?;
                    mark.execute(params![asset.asset_id])?;
                }
                Ok(())
            })?;
        }

        if !recovered.is_empty() {
            let noun = if recovered.len() == 1 { "image" } else { "images" };
            self.emit_warning(
                &format!("Re-indexed {} stored studio {noun} that had no database entry.", recovered.len()),
                None,
            );
        }

        let thumbs = root.join("thumbs");
        for entry in self.inner.options.io.read_dir(&thumbs)? {
            let id =
                if entry.name.len() >= 64 && entry.name.is_char_boundary(64) { &entry.name[..64] } else { &entry.name };
            let keep = if is_studio_asset_id(id) {
                let conn = db.lock().unwrap_or_else(|p| p.into_inner());
                row_in_conn(&conn, id)?.is_some()
            } else {
                false
            };
            if !keep {
                self.inner.options.io.remove_file(&thumbs.join(&entry.name))?;
                touched.insert(thumbs.clone());
            }
        }

        sync_directories(&touched);
        Ok(())
    }

    fn revalidate_blob(&self, file: &Path, id: &str) -> Result<Option<StudioAssetRecord>, StudioAssetStoreError> {
        let meta = fs::metadata(file)?;
        if !meta.is_file() || meta.len() > self.inner.options.limits.max_asset_bytes {
            return Ok(None);
        }
        let bytes = fs::read(file)?;
        if sha256_hex(&bytes) != id {
            return Ok(None);
        }
        let Ok(image) = validate_studio_image(&bytes, None, self.inner.options.limits.into()) else {
            return Ok(None);
        };
        let created_at = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        Ok(Some(StudioAssetRecord {
            asset_id: id.to_owned(),
            media_type: image.media_type,
            bytes: bytes.len() as u64,
            width: image.width,
            height: image.height,
            created_at,
        }))
    }

    fn remove_files(&self, root: &Path, id: &str) -> io::Result<()> {
        self.inner.options.io.remove_file(&blob_path(root, id))?;
        for edge in StudioAssetThumbnailEdge::ALL {
            self.inner.options.io.remove_file(&thumb_path(root, id, edge))?;
        }
        Ok(())
    }

    fn require_db_and_root(&self) -> Result<(Arc<Mutex<Connection>>, PathBuf), StudioAssetStoreError> {
        let state = self.lock_lifecycle();
        let Some(db) = state.db.clone() else {
            return Err(
                StudioAssetError::new(StudioAssetErrorCode::Unavailable, "Studio asset storage is not open.").into()
            );
        };
        Ok((db, state.root.clone()))
    }

    fn now_ms(&self) -> i64 {
        self.inner.options.clock.now_ms()
    }

    fn emit_error(&self, error: &StudioAssetStoreError) {
        if let Some(cb) = &self.inner.options.on_error {
            cb(error);
        }
    }

    fn emit_warning(&self, message: &str, error: Option<&StudioAssetStoreError>) {
        if let Some(cb) = &self.inner.options.on_warning {
            cb(message, error);
        }
    }

    fn lock_lifecycle(&self) -> std::sync::MutexGuard<'_, StoreLifecycle> {
        self.inner.lifecycle.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Acquire the FIFO blob-write queue in arrival order, matching TS's `blobWrites` promise chain.
    fn lock_blob_writes(&self) -> FifoQueueGuard<'_> {
        self.inner.blob_writes.lock()
    }
}

fn open_database(file: &Path) -> Result<(Connection, bool), StudioAssetStoreError> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let created = opts.open(file)?;
    drop(created);

    let db = Connection::open(file)?;
    let init_result = (|| -> Result<bool, StudioAssetStoreError> {
        db.execute_batch("PRAGMA busy_timeout=100;")?;
        apply_sqlite_memory_caps(&db)?;
        initialize_sqlite_reclamation(&db)?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version == 0 {
            db.execute_batch(&format!(
                "BEGIN IMMEDIATE; {SCHEMA} {RECOVERY_SCHEMA} INSERT INTO recovery_pending (id) VALUES (1); COMMIT;"
            ))?;
        } else if version > 1 {
            return Err(StudioAssetError::new(StudioAssetErrorCode::Unavailable, NEWER_SCHEMA_MSG).into());
        } else if version != 1 {
            return Err(StudioAssetError::new(StudioAssetErrorCode::Unavailable, UNSUPPORTED_SCHEMA_MSG).into());
        }
        db.execute_batch(RECOVERY_SCHEMA)?;
        let mut stmt = db.prepare("SELECT 1 FROM recovery_pending")?;
        let recovering = stmt.exists([])?;
        Ok(recovering)
    })();

    match init_result {
        Ok(recovering) => Ok((db, recovering)),
        Err(err) => {
            drop(db);
            Err(err)
        }
    }
}

fn create_dir_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)
    }
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os: OsString = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn restrict_database_files(file: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for suffix in DATABASE_SIDECARS {
            let target = append_suffix(file, suffix);
            match fs::set_permissions(&target, fs::Permissions::from_mode(0o600)) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
    }
    Ok(())
}

fn path_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn quarantine_database(file: &Path, now_ms: i64) -> io::Result<PathBuf> {
    let stamp = iso_string(now_ms).replace([':', '.'], "-");
    let mut target = append_suffix(file, &format!(".corrupt-{stamp}"));
    let mut attempt: u64 = 1;
    while path_exists(&target)? {
        target = append_suffix(file, &format!(".corrupt-{stamp}-{attempt}"));
        attempt += 1;
    }
    for suffix in DATABASE_SIDECARS {
        let from = append_suffix(file, suffix);
        let to = append_suffix(&target, suffix);
        match fs::rename(&from, &to) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            drop(fs::set_permissions(&to, fs::Permissions::from_mode(0o600)));
        }
    }
    if let Some(parent) = file.parent() {
        drop(sync_directory(parent));
    }
    Ok(target)
}

fn sync_directories(directories: &HashSet<PathBuf>) {
    for directory in directories {
        drop(sync_directory(directory));
    }
}

fn blob_path(root: &Path, id: &str) -> PathBuf {
    root.join("blobs").join(&id[..2]).join(id)
}

fn thumb_path(root: &Path, id: &str, edge: StudioAssetThumbnailEdge) -> PathBuf {
    root.join("thumbs").join(format!("{id}-{}.png", edge.pixels()))
}

fn read_blob(root: &Path, id: &str) -> Result<Vec<u8>, StudioAssetStoreError> {
    match fs::read(blob_path(root, id)) {
        Ok(bytes) => Ok(bytes),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            Err(StudioAssetError::new(StudioAssetErrorCode::NotFound, "This studio asset is no longer available.")
                .into())
        }
        Err(err) => Err(err.into()),
    }
}

fn row_in_conn(conn: &Connection, asset_id: &str) -> Result<Option<StudioAssetRecord>, StudioAssetStoreError> {
    if !is_studio_asset_id(asset_id) {
        return Ok(None);
    }
    let row = conn
        .query_row(
            "SELECT id, media_type, bytes, width, height, created_at FROM assets WHERE id = ?1",
            params![asset_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((id, media_type_str, bytes, width, height, created_at)) = row else {
        return Ok(None);
    };
    let media_type = media_type_str.parse::<StudioAssetMediaType>()?;
    Ok(Some(StudioAssetRecord {
        asset_id: id,
        media_type,
        bytes: u64::try_from(bytes).unwrap_or(0),
        width: u32::try_from(width).unwrap_or(0),
        height: u32::try_from(height).unwrap_or(0),
        created_at,
    }))
}

fn require_row_in_conn(conn: &Connection, asset_id: &str) -> Result<StudioAssetRecord, StudioAssetStoreError> {
    row_in_conn(conn, asset_id)?.ok_or_else(|| {
        StudioAssetError::new(StudioAssetErrorCode::NotFound, "This studio asset is no longer available.").into()
    })
}

fn usage_in_conn(conn: &Connection) -> Result<StudioAssetUsage, StudioAssetStoreError> {
    let (assets, bytes): (i64, i64) =
        conn.query_row("SELECT COUNT(*) AS assets, COALESCE(SUM(bytes), 0) AS bytes FROM assets", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    Ok(StudioAssetUsage { assets: u64::try_from(assets).unwrap_or(0), bytes: u64::try_from(bytes).unwrap_or(0) })
}

fn exceeds_quota_in_conn(
    conn: &Connection,
    limits: &StudioAssetLimits,
    incoming_bytes: u64,
) -> Result<bool, StudioAssetStoreError> {
    let usage = usage_in_conn(conn)?;
    Ok(usage.assets.saturating_add(1) > limits.max_assets
        || usage.bytes.saturating_add(incoming_bytes) > limits.max_total_bytes)
}

fn describe_duration(ms: i64) -> String {
    const HOUR_MS: i64 = 60 * 60 * 1000;
    const MINUTE_MS: i64 = 60 * 1000;
    if ms >= HOUR_MS && ms % HOUR_MS == 0 {
        let hours = ms / HOUR_MS;
        return if hours == 1 { "an hour".to_owned() } else { format!("{hours} hours") };
    }
    let minutes = ((ms as f64 / MINUTE_MS as f64).ceil() as i64).max(1);
    if minutes == 1 { "a minute".to_owned() } else { format!("{minutes} minutes") }
}

fn describe_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["bytes", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} bytes") } else { format!("{value:.1} {}", UNITS[unit]) }
}

fn quota_message_in_conn(conn: &Connection, limits: &StudioAssetLimits) -> Result<String, StudioAssetStoreError> {
    let message = format!(
        "Studio asset storage is full. Space from deleted projects and workflows is freed up to {} after you delete them, so try again later or delete more unused items.",
        describe_duration(limits.gc_grace_ms)
    );
    let (count, bytes): (i64, i64) = conn.query_row(
        "SELECT COUNT(*) AS assets, COALESCE(SUM(bytes), 0) AS bytes FROM assets JOIN recovered ON recovered.asset_id = assets.id",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if count <= 0 {
        return Ok(message);
    }
    let images = if count == 1 { "1 image".to_owned() } else { format!("{count} images") };
    let size_text = describe_bytes(u64::try_from(bytes).unwrap_or(0));
    Ok(format!(
        "{message} Aiden also keeps {images} ({size_text}) recovered when its image index was rebuilt, because it cannot tell which projects still use them; deleting items does not free that space."
    ))
}

fn transaction<T>(
    conn: &Connection,
    work: impl FnOnce(&Connection) -> Result<T, StudioAssetStoreError>,
) -> Result<T, StudioAssetStoreError> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    match work(conn) {
        Ok(result) => {
            conn.execute_batch("COMMIT")?;
            Ok(result)
        }
        Err(error) => {
            // SQLite may already have rolled back (for example on a RAISE(ROLLBACK) trigger);
            // a failing ROLLBACK must not mask the original error.
            drop(conn.execute_batch("ROLLBACK"));
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::thumbnailer::{NativeStudioThumbnailer, StudioAssetThumbnailOutput};

    struct Gate {
        reached: (Mutex<bool>, Condvar),
        release: (Mutex<bool>, Condvar),
    }

    impl Gate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                reached: (Mutex::new(false), Condvar::new()),
                release: (Mutex::new(false), Condvar::new()),
            })
        }

        fn arrive_and_wait(&self) {
            {
                let (lock, cvar) = &self.reached;
                *lock.lock().unwrap() = true;
                cvar.notify_all();
            }
            let (lock, cvar) = &self.release;
            let mut released = lock.lock().unwrap();
            while !*released {
                released = cvar.wait(released).unwrap();
            }
        }

        fn wait_reached(&self) {
            let (lock, cvar) = &self.reached;
            let mut arrived = lock.lock().unwrap();
            while !*arrived {
                arrived = cvar.wait(arrived).unwrap();
            }
        }

        fn release(&self) {
            let (lock, cvar) = &self.release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
    }

    fn minimal_png(width: u32, height: u32, seed: u8) -> Vec<u8> {
        fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
            let mut out = Vec::with_capacity(12 + data.len());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(data);
            out.extend_from_slice(&[0u8; 4]);
            out
        }
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = 6;
        let mut out = Vec::new();
        out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
        out.extend_from_slice(&chunk(b"IHDR", &ihdr));
        out.extend_from_slice(&chunk(b"IDAT", &[seed, 0]));
        out.extend_from_slice(&chunk(b"IEND", &[]));
        out
    }

    fn wait_for_opening_refs(store: &StudioAssetStore, expected: usize) {
        loop {
            let count = {
                let state = store.lock_lifecycle();
                state.opening.as_ref().map(Arc::strong_count).unwrap_or(0)
            };
            if count >= expected {
                return;
            }
            std::thread::yield_now();
        }
    }

    #[test]
    fn concurrent_initialize_waiters_receive_typed_error_code() {
        let dir = tempfile::Builder::new().prefix("aiden-studio-open-err-").tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let db = Connection::open(root.join(DATABASE_FILE)).unwrap();
        db.execute_batch("PRAGMA user_version=2;").unwrap();
        drop(db);

        let gate = Gate::new();
        let root_calls = Arc::new(AtomicUsize::new(0));
        let gate_for_root = Arc::clone(&gate);
        let calls_for_root = Arc::clone(&root_calls);
        let root_for_store = root.clone();
        let store = StudioAssetStore::new(StudioAssetStoreOptions::new(
            move || {
                calls_for_root.fetch_add(1, Ordering::SeqCst);
                gate_for_root.arrive_and_wait();
                root_for_store.clone()
            },
            Arc::new(NativeStudioThumbnailer),
        ));

        let leader_store = store.clone();
        let leader = std::thread::spawn(move || leader_store.initialize());
        gate.wait_reached();

        let mut waiters = Vec::new();
        for _ in 0..3 {
            let s = store.clone();
            waiters.push(std::thread::spawn(move || s.initialize()));
        }
        // 1 in state.opening + 1 in OpenFlightGuard + 3 in waiters.
        wait_for_opening_refs(&store, 5);

        gate.release();
        let leader_err = leader.join().unwrap().unwrap_err();
        assert_eq!(leader_err.code(), Some(StudioAssetErrorCode::Unavailable));
        for waiter in waiters {
            let err = waiter.join().unwrap().unwrap_err();
            assert_eq!(err.code(), Some(StudioAssetErrorCode::Unavailable));
            assert_eq!(err.to_string(), leader_err.to_string());
        }
        assert_eq!(root_calls.load(Ordering::SeqCst), 1);
        assert_eq!(store.status(), StudioAssetStoreStatus::Failed);
    }

    #[test]
    fn open_panic_clears_flight_and_unblocks_waiters() {
        let dir = tempfile::Builder::new().prefix("aiden-studio-open-panic-").tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let gate = Gate::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let gate_for_root = Arc::clone(&gate);
        let calls_for_root = Arc::clone(&calls);
        let root_for_store = root.clone();

        let store = StudioAssetStore::new(StudioAssetStoreOptions::new(
            move || {
                if calls_for_root.fetch_add(1, Ordering::SeqCst) == 0 {
                    gate_for_root.arrive_and_wait();
                    panic!("injected open panic");
                }
                root_for_store.clone()
            },
            Arc::new(NativeStudioThumbnailer),
        ));

        let leader_store = store.clone();
        let leader = std::thread::spawn(move || catch_unwind(AssertUnwindSafe(|| leader_store.initialize())));
        gate.wait_reached();

        let mut waiters = Vec::new();
        for _ in 0..2 {
            let s = store.clone();
            waiters.push(std::thread::spawn(move || s.initialize()));
        }
        wait_for_opening_refs(&store, 4);

        gate.release();
        assert!(leader.join().unwrap().is_err(), "leader panic must unwind");
        for waiter in waiters {
            let err = waiter.join().unwrap().unwrap_err();
            assert!(err.to_string().contains("panicked"), "unexpected waiter error: {err}");
        }
        assert!(store.lock_lifecycle().opening.is_none());
        assert_eq!(store.status(), StudioAssetStoreStatus::Failed);

        store.initialize().unwrap();
        assert_eq!(store.status(), StudioAssetStoreStatus::Open);
        store.close();
    }

    struct PanicOnceThumbnailer {
        gate: Arc<Gate>,
        calls: AtomicUsize,
    }

    impl StudioAssetThumbnailer for PanicOnceThumbnailer {
        fn render(&self, input: StudioAssetThumbnailInput) -> Result<StudioAssetThumbnailOutput, String> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.gate.arrive_and_wait();
                panic!("injected thumbnailer panic");
            }
            let edge = input.edge.pixels();
            Ok(StudioAssetThumbnailOutput { bytes: minimal_png(edge, edge, 9), width: edge, height: edge })
        }
    }

    #[test]
    fn thumbnail_panic_clears_flight_and_unblocks_waiters() {
        let dir = tempfile::Builder::new().prefix("aiden-studio-thumb-panic-").tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let gate = Gate::new();
        let thumb = Arc::new(PanicOnceThumbnailer { gate: Arc::clone(&gate), calls: AtomicUsize::new(0) });
        let store = StudioAssetStore::new(StudioAssetStoreOptions::new(move || root.clone(), thumb));
        store.initialize().unwrap();

        let large =
            store.put(PutStudioAssetInput { bytes: &minimal_png(600, 400, 3), declared_mime_type: None }).unwrap();
        let key = format!("{}:256", large.asset_id);

        let leader_store = store.clone();
        let leader_id = large.asset_id.clone();
        let leader = std::thread::spawn(move || {
            catch_unwind(AssertUnwindSafe(|| leader_store.thumbnail(&leader_id, StudioAssetThumbnailEdge::Edge256)))
        });
        gate.wait_reached();

        let mut waiters = Vec::new();
        for _ in 0..2 {
            let s = store.clone();
            let id = large.asset_id.clone();
            waiters.push(std::thread::spawn(move || s.thumbnail(&id, StudioAssetThumbnailEdge::Edge256)));
        }
        loop {
            let count = {
                let loads = store.inner.thumbnail_loads.lock().unwrap();
                loads.get(&key).map(Arc::strong_count).unwrap_or(0)
            };
            if count >= 4 {
                break;
            }
            std::thread::yield_now();
        }

        gate.release();
        assert!(leader.join().unwrap().is_err(), "leader panic must unwind");
        for waiter in waiters {
            let err = waiter.join().unwrap().unwrap_err();
            assert!(err.to_string().contains("panicked"), "unexpected waiter error: {err}");
        }
        assert!(store.inner.thumbnail_loads.lock().unwrap().is_empty());

        let recovered = store.thumbnail(&large.asset_id, StudioAssetThumbnailEdge::Edge256).unwrap();
        assert_eq!(recovered.media_type, StudioAssetMediaType::Png);
        store.close();
    }

    #[test]
    fn get_with_invalid_id_on_closed_store_returns_none() {
        let dir = tempfile::Builder::new().prefix("aiden-studio-closed-get-").tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let store = StudioAssetStore::new(StudioAssetStoreOptions::new(
            move || root.clone(),
            Arc::new(NativeStudioThumbnailer),
        ));

        let valid_id = "a".repeat(64);
        for invalid in ["", "not-a-hash", "../escape", &"G".repeat(64)] {
            assert_eq!(store.get(invalid).unwrap(), None, "closed before init: {invalid:?}");
        }
        assert_eq!(store.get(&valid_id).unwrap_err().code(), Some(StudioAssetErrorCode::Unavailable));

        store.initialize().unwrap();
        store.close();
        for invalid in ["", "not-a-hash", "../escape", &"G".repeat(64)] {
            assert_eq!(store.get(invalid).unwrap(), None, "closed after close: {invalid:?}");
        }
        assert_eq!(store.get(&valid_id).unwrap_err().code(), Some(StudioAssetErrorCode::Unavailable));
    }

    #[test]
    fn fifo_queue_preserves_arrival_order_and_recovers_after_panic() {
        let queue = Arc::new(FifoQueue::new());
        let order = Arc::new(Mutex::new(Vec::<usize>::new()));

        let head = queue.lock();
        let mut handles = Vec::new();
        for idx in 1..=3usize {
            let q = Arc::clone(&queue);
            let log = Arc::clone(&order);
            handles.push(std::thread::spawn(move || {
                let res = catch_unwind(AssertUnwindSafe(|| {
                    let _guard = q.lock();
                    log.lock().unwrap().push(idx);
                    if idx == 1 {
                        panic!("holder panic");
                    }
                }));
                assert_eq!(res.is_err(), idx == 1);
            }));
            let expected_next = (idx + 1) as u64;
            loop {
                if queue.state.lock().unwrap().next_ticket >= expected_next {
                    break;
                }
                std::thread::yield_now();
            }
        }

        drop(head);
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn studio_store_applies_memory_caps_and_shrinks_safely() {
        let dir = tempfile::Builder::new().prefix("aiden-studio-memcaps-").tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let store = StudioAssetStore::new(StudioAssetStoreOptions::new(
            move || root.clone(),
            Arc::new(NativeStudioThumbnailer),
        ));
        store.shrink_memory();
        store.initialize().unwrap();
        {
            let db = store.lock_lifecycle().db.clone().unwrap();
            let conn = db.lock().unwrap();
            let mmap: i64 = conn.query_row("PRAGMA mmap_size", [], |r| r.get(0)).unwrap();
            let cache: i64 = conn.query_row("PRAGMA cache_size", [], |r| r.get(0)).unwrap();
            assert_eq!(mmap, 0);
            assert_eq!(cache, aiden_fs::sqlite::SQLITE_CACHE_SIZE_KIB);
        }
        store.shrink_memory();
        assert_eq!(store.usage().unwrap().assets, 0);
        store.close();
        store.shrink_memory();
    }
}
