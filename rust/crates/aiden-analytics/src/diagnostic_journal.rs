//! The bounded local diagnostics journal (`main/services/diagnostic-journal.ts`).
//!
//! A production journal is a JSON-lines file under `<userData>/logs` that is written for the
//! person, never uploaded; every record passes the diagnostics contract before it is admitted.
//! The journal owns a single writer thread so a burst keeps its order, while fatal records are
//! written synchronously on the crash path (a process that is ending cannot wait for a queue).
//!
//! The TS file's behaviour is ported case for case by `tests/parity/diagnostic_journal.rs`:
//! rotation at 2 MiB and 7 days, owner-only files and directories, no-follow/single-link checks,
//! retention, bounded queues with dropped-write accounting, deletions and snapshots that reserve
//! their place in the queue before yielding, and the observer that sees every event while never
//! letting its failures or message text touch the journal.
//!
//! Deviations from the TS implementation, both structural: the journal is an owned object rather
//! than module globals (so two journals cannot share a queue), and the hourly retention timer is
//! not started here (the app sweeps at startup and on demand); no case depends on the timer.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};

use crate::diagnostic_contract::{
    self as contract, Area, DiagnosticError, ErrorProjection, Event, EventInput, Level, Outcome, legacy_area,
    legacy_event_name, legacy_fields, legacy_text, project_error,
};

/// `MAX_DIAGNOSTIC_LOG_BYTES`.
pub const MAX_DIAGNOSTIC_LOG_BYTES: u64 = 2 * 1024 * 1024;
/// `MAX_DIAGNOSTIC_LOG_FILES`.
pub const MAX_DIAGNOSTIC_LOG_FILES: usize = 4;
/// `MAX_DIAGNOSTIC_LOG_AGE_MS`.
pub const MAX_DIAGNOSTIC_LOG_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
/// `MAX_DIAGNOSTIC_FATAL_BYTES`.
pub const MAX_DIAGNOSTIC_FATAL_BYTES: u64 = 64 * 1024;
const MAX_PENDING_WRITES: usize = 1_024;
const MAX_STALE_ROTATION_INDEX: usize = 32;

/// `DiagnosticRuntimeProfile`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalProfile {
    Development,
    Production,
}

impl JournalProfile {
    /// The wire spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Development => "development",
            Self::Production => "production",
        }
    }
}

/// `writeMode`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WriteMode {
    #[default]
    All,
    FatalOnly,
}

/// A journal fault seam for tests (`JournalFaults`): the port of the TS tests' `context.mock.method`
/// on `fs.rm`, `fs.lstat` and `fs.mkdir`, and of the EACCES injection.
pub trait JournalFaults: Send + Sync {
    /// Before a removal.
    fn before_remove(&self, _path: &Path) -> std::io::Result<()> {
        Ok(())
    }
    /// Before a metadata read.
    fn before_lstat(&self, _path: &Path) -> std::io::Result<()> {
        Ok(())
    }
    /// Before a directory creation.
    fn before_mkdir(&self, _path: &Path) -> std::io::Result<()> {
        Ok(())
    }
    /// Before an async append.
    fn before_append(&self, _path: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

/// No injected faults.
#[derive(Debug, Default)]
pub struct NoFaults;

impl JournalFaults for NoFaults {}

/// `DiagnosticJournalOptions`.
pub struct JournalOptions {
    /// `targetPath`.
    pub target_path: PathBuf,
    /// `profile`.
    pub profile: JournalProfile,
    /// `writeMode`.
    pub write_mode: WriteMode,
    /// `now`.
    pub clock: Arc<dyn Clock>,
    /// `sessionId`.
    pub session_id: Option<String>,
    /// The id source for a generated session id.
    pub ids: Arc<dyn IdSource>,
    /// Test faults.
    pub faults: Arc<dyn JournalFaults>,
}

impl JournalOptions {
    /// The required options; everything else defaults.
    pub fn new(target_path: impl Into<PathBuf>, profile: JournalProfile, clock: Arc<dyn Clock>) -> Self {
        Self {
            target_path: target_path.into(),
            profile,
            write_mode: WriteMode::All,
            clock,
            session_id: None,
            ids: Arc::new(RandomIds),
            faults: Arc::new(NoFaults),
        }
    }

    /// `writeMode`.
    pub fn write_mode(mut self, mode: WriteMode) -> Self {
        self.write_mode = mode;
        self
    }

    /// `sessionId`.
    pub fn session_id(mut self, id: &str) -> Self {
        self.session_id = Some(id.to_owned());
        self
    }

    /// The id source for a generated session id.
    pub fn ids(mut self, ids: Arc<dyn IdSource>) -> Self {
        self.ids = ids;
        self
    }

    /// Test faults.
    pub fn faults(mut self, faults: Arc<dyn JournalFaults>) -> Self {
        self.faults = faults;
        self
    }
}

/// `DiagnosticJournalStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalStatus {
    pub enabled: bool,
    pub path: Option<PathBuf>,
    pub profile: Option<JournalProfile>,
    pub pending_writes: usize,
    pub dropped_writes: u64,
    pub write_failed: bool,
}

/// `DiagnosticEventDetail`: passed beside an event and never written.
#[derive(Clone, Default)]
pub struct EventDetail {
    /// The original error or a renderer's raw fields; only an observer reads it.
    pub raw_error: Option<Arc<dyn std::any::Any + Send + Sync>>,
    pub during_shutdown: bool,
}

impl std::fmt::Debug for EventDetail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventDetail")
            .field("has_raw_error", &self.raw_error.is_some())
            .field("during_shutdown", &self.during_shutdown)
            .finish()
    }
}

/// An event observer (`observeDiagnosticEvents`).
pub type Observer = dyn Fn(&Event, Option<&EventDetail>) + Send + Sync;

/// A value passed to [`Journal::write_legacy`].
#[derive(Debug, Clone)]
pub enum LegacyValue {
    /// A plain text value (joined into the development message).
    Text(String),
    /// A native error class.
    Error(DiagnosticError),
    /// A DOMException-style exception.
    Exception(DiagnosticError),
    /// A structural SDK envelope (its own string `message`).
    Structural(DiagnosticError),
    /// Any other object, including one with a `status` or a `name`.
    Other,
    /// A revoked proxy or an object whose inspection throws.
    Hostile,
}

impl LegacyValue {
    /// A plain text value.
    pub fn text(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

/// A journal operation failed.
#[derive(Debug)]
pub enum JournalError {
    /// The file system refused the operation.
    Io(std::io::Error),
    /// A path is not the owned regular file/directory the journal requires.
    UnusablePath(String),
}

impl JournalError {
    /// The OS error kind, when one exists.
    pub fn kind(&self) -> Option<std::io::ErrorKind> {
        match self {
            Self::Io(error) => Some(error.kind()),
            Self::UnusablePath(_) => None,
        }
    }
}

impl std::fmt::Display for JournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::UnusablePath(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for JournalError {}

impl From<std::io::Error> for JournalError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// A queued job's completion.
pub struct JobHandle<T> {
    receiver: Option<std::sync::mpsc::Receiver<Result<T, JournalError>>>,
    ready: Option<Result<T, JournalError>>,
}

impl<T> JobHandle<T> {
    fn queued(receiver: std::sync::mpsc::Receiver<Result<T, JournalError>>) -> Self {
        Self { receiver: Some(receiver), ready: None }
    }

    fn ready(result: Result<T, JournalError>) -> Self {
        Self { receiver: None, ready: Some(result) }
    }

    /// Wait for the job.
    pub fn wait(mut self) -> Result<T, JournalError> {
        if let Some(ready) = self.ready.take() {
            return ready;
        }
        let Some(receiver) = self.receiver.take() else {
            return Err(JournalError::UnusablePath("the journal job never ran".to_owned()));
        };
        receiver.recv().unwrap_or_else(|_| Err(JournalError::UnusablePath("the journal job never ran".to_owned())))
    }
}

struct Batch {
    lines: Vec<String>,
}

enum Job {
    Append(Arc<Mutex<Batch>>),
    General {
        at_ms: i64,
        done: std::sync::mpsc::Sender<Result<(), JournalError>>,
    },
    Snapshot {
        destination: PathBuf,
        at_ms: i64,
        fatal: Option<Vec<u8>>,
        done: std::sync::mpsc::Sender<Result<Vec<PathBuf>, JournalError>>,
    },
    Delete {
        fatal_reset_error: Option<JournalError>,
        done: std::sync::mpsc::Sender<Result<(), JournalError>>,
    },
}

struct State {
    target: Option<PathBuf>,
    profile: Option<JournalProfile>,
    write_mode: WriteMode,
    clock: Arc<dyn Clock>,
    session_id: String,
    jobs: VecDeque<Job>,
    running: bool,
    shutdown: bool,
    worker_failed: bool,
    pending_writes: usize,
    dropped_writes: u64,
    write_failed: bool,
    open_batch: Option<Arc<Mutex<Batch>>>,
    active_started_ms: i64,
    fatal_started_ms: i64,
    next_rotation_expiry_ms: i64,
    observer: Option<Arc<Observer>>,
    observing: bool,
    /// `recordDiagnosticHealth`'s store: fed from the write path, not the observer.
    health: Option<crate::diagnostic_health::DiagnosticHealth>,
}

impl Default for State {
    fn default() -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        Self {
            target: None,
            profile: None,
            write_mode: WriteMode::All,
            clock,
            session_id: String::new(),
            jobs: VecDeque::new(),
            running: false,
            shutdown: false,
            worker_failed: false,
            pending_writes: 0,
            dropped_writes: 0,
            write_failed: false,
            open_batch: None,
            active_started_ms: 0,
            fatal_started_ms: 0,
            next_rotation_expiry_ms: 0,
            observer: None,
            observing: false,
            health: None,
        }
    }
}

struct Shared {
    state: Mutex<State>,
    idle: Condvar,
    faults: Arc<dyn JournalFaults>,
    /// Directory identity (dev, ino) for the journal's logs directory.
    validated_identity: Mutex<Option<(u64, u64)>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The diagnostics journal. Clones share one writer (an observer may write while it runs).
#[derive(Clone)]
pub struct Journal {
    core: Arc<JournalCore>,
}

impl std::ops::Deref for Journal {
    type Target = JournalCore;

    fn deref(&self) -> &Self::Target {
        &self.core
    }
}

/// The journal's writer core. [`Journal`] derefs to it so clones share one queue.
pub struct JournalCore {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for JournalCore {
    fn drop(&mut self) {
        {
            let mut state = lock(&self.shared.state);
            state.shutdown = true;
        }
        self.shared.idle.notify_all();
        if let Some(handle) = lock(&self.worker).take() {
            drop(handle.join());
        }
    }
}

fn rotated_path(target: &Path, index: usize) -> PathBuf {
    let mut name = target.as_os_str().to_os_string();
    name.push(format!(".{index}"));
    PathBuf::from(name)
}

fn fatal_path(target: &Path) -> PathBuf {
    target.parent().map_or_else(|| PathBuf::from("aiden-fatal.log"), |parent| parent.join("aiden-fatal.log"))
}

#[cfg(unix)]
fn identity(metadata: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (metadata.dev(), metadata.ino())
}

#[cfg(not(unix))]
fn identity(_metadata: &std::fs::Metadata) -> (u64, u64) {
    (0, 0)
}

#[cfg(unix)]
fn link_count(metadata: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    metadata.nlink()
}

#[cfg(not(unix))]
fn link_count(_metadata: &std::fs::Metadata) -> u64 {
    1
}

#[cfg(unix)]
fn mode_of(metadata: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode()
}

#[cfg(not(unix))]
fn mode_of(_metadata: &std::fs::Metadata) -> u32 {
    0
}

fn is_owned_regular_file(metadata: &std::fs::Metadata) -> bool {
    metadata.is_file() && !metadata.file_type().is_symlink() && link_count(metadata) == 1
}

fn lstat(shared: &Shared, path: &Path) -> std::io::Result<std::fs::Metadata> {
    shared.faults.before_lstat(path)?;
    std::fs::symlink_metadata(path)
}

fn remove(shared: &Shared, path: &Path) -> std::io::Result<()> {
    shared.faults.before_remove(path)?;
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

fn ensure_private_directory(shared: &Shared, directory: &Path) -> std::io::Result<(u64, u64)> {
    let mut metadata = match lstat(shared, directory) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            shared.faults.before_mkdir(directory)?;
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(directory)?;
            lstat(shared, directory)?
        }
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(std::io::Error::other("Diagnostic directory is not a private directory."));
    }
    set_mode(directory, 0o700)?;
    metadata = lstat(shared, directory)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(std::io::Error::other("Diagnostic directory changed during validation."));
    }
    Ok(identity(&metadata))
}

fn open_owned(
    shared: &Shared,
    path: &Path,
    read: bool,
    write: bool,
    create: bool,
    append: bool,
) -> std::io::Result<std::fs::File> {
    match lstat(shared, path) {
        Ok(metadata) => {
            if !is_owned_regular_file(&metadata) {
                return Err(std::io::Error::other("Diagnostic journal is not an owned regular file."));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {}
        Err(error) => return Err(error),
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(read).write(write).create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if append {
        options.append(true);
    } else if write {
        options.truncate(false);
    }
    options.open(path)
}

fn ensure_journal_file(shared: &Shared, target: &Path) -> std::io::Result<()> {
    let Some(parent) = target.parent() else {
        return Err(std::io::Error::other("Diagnostic journal has no directory."));
    };
    ensure_private_directory(shared, parent)?;
    let file = open_owned(shared, target, true, true, true, false)?;
    let metadata = file.metadata()?;
    if !is_owned_regular_file(&metadata) {
        return Err(std::io::Error::other("Diagnostic journal is not an owned regular file."));
    }
    drop(file);
    set_mode(target, 0o600)
}

fn append_no_follow(shared: &Shared, target: &Path, contents: &str) -> std::io::Result<()> {
    shared.faults.before_append(target)?;
    let Some(directory) = target.parent() else {
        return Err(std::io::Error::other("Diagnostic journal has no directory."));
    };
    if !is_validated_directory(shared, directory) {
        let identity = ensure_private_directory(shared, directory)?;
        *lock(&shared.validated_identity) = Some(identity);
    }
    let mut file = match open_owned(shared, target, false, true, true, true) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let identity = ensure_private_directory(shared, directory)?;
            *lock(&shared.validated_identity) = Some(identity);
            open_owned(shared, target, false, true, true, true)?
        }
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !is_owned_regular_file(&metadata) {
        return Err(std::io::Error::other("Diagnostic journal is not an owned regular file."));
    }
    #[cfg(unix)]
    if mode_of(&metadata) & 0o777 != 0o600 {
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(contents.as_bytes())?;
    Ok(())
}

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

fn is_validated_directory(shared: &Shared, directory: &Path) -> bool {
    let Some(expected) = *lock(&shared.validated_identity) else {
        return false;
    };
    let Ok(metadata) = lstat(shared, directory) else {
        return false;
    };
    metadata.is_dir() && !metadata.file_type().is_symlink() && identity(&metadata) == expected
}

fn oldest_record_at_ms(shared: &Shared, path: &Path) -> Option<i64> {
    let file = open_owned(shared, path, true, false, false, false).ok()?;
    let metadata = file.metadata().ok()?;
    if !is_owned_regular_file(&metadata) || metadata.len() == 0 {
        return None;
    }
    let limit = usize::try_from(metadata.len().min((contract::MAX_DIAGNOSTIC_EVENT_BYTES + 1) as u64)).ok()?;
    let mut bytes = vec![0_u8; limit];
    let mut file = file;
    let mut read = 0;
    while read < bytes.len() {
        match file.read(&mut bytes[read..]) {
            Ok(0) => break,
            Ok(count) => read += count,
            Err(_) => return None,
        }
    }
    bytes.truncate(read);
    let text = String::from_utf8_lossy(&bytes);
    let first = text.split('\n').next()?;
    if first.is_empty() {
        return None;
    }
    let value = aiden_json::parse(first).ok()?;
    let at = value.get("at")?.as_str()?;
    contract::ms_from_iso(at)
}

fn remove_legacy_development_logs(shared: &Shared, target: &Path, now_ms: i64) -> std::io::Result<()> {
    if target.file_name().and_then(|name| name.to_str()) != Some("aiden-dev.log") {
        return Ok(());
    }
    let Some(directory) = target.parent() else {
        return Ok(());
    };
    let cutoff = now_ms - MAX_DIAGNOSTIC_LOG_AGE_MS;
    let prune_existing = |candidate: &Path| -> std::io::Result<()> {
        match lstat(shared, candidate) {
            Ok(metadata) => {
                if !is_owned_regular_file(&metadata)
                    || metadata.len() > MAX_DIAGNOSTIC_LOG_BYTES
                    || modified_ms(&metadata) < cutoff
                {
                    remove(shared, candidate)?;
                }
                Ok(())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    };
    prune_existing(&directory.join("aiden-dev.legacy.log"))?;
    prune_existing(&directory.join("aiden-dev.legacy.prev.log"))?;
    let preserve = |source: &Path, destination: &Path| -> std::io::Result<()> {
        match lstat(shared, source) {
            Ok(metadata) => {
                if !is_owned_regular_file(&metadata)
                    || metadata.len() > MAX_DIAGNOSTIC_LOG_BYTES
                    || modified_ms(&metadata) < cutoff
                {
                    remove(shared, source)?;
                    return Ok(());
                }
                remove(shared, destination)?;
                std::fs::rename(source, destination)?;
                set_mode(destination, 0o600)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    };
    preserve(&directory.join("aiden-dev.prev.log"), &directory.join("aiden-dev.legacy.prev.log"))?;
    match lstat(shared, target) {
        Ok(metadata) => {
            if !is_owned_regular_file(&metadata) || metadata.len() == 0 {
                return Ok(());
            }
            let mut file = open_owned(shared, target, true, false, false, false)?;
            let limit = usize::try_from(metadata.len().min(256)).unwrap_or(0);
            let mut prefix = vec![0_u8; limit];
            let read = file.read(&mut prefix).unwrap_or(0);
            prefix.truncate(read);
            let text = String::from_utf8_lossy(&prefix);
            if !text.trim_start().starts_with('{') {
                preserve(target, &directory.join("aiden-dev.legacy.log"))?;
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn modified_ms(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
}

fn remove_stale_rotation_artifacts(shared: &Shared, target: &Path) -> std::io::Result<()> {
    let mut tmp = target.as_os_str().to_os_string();
    tmp.push(".tmp");
    remove(shared, &PathBuf::from(tmp))?;
    for index in MAX_DIAGNOSTIC_LOG_FILES..=MAX_STALE_ROTATION_INDEX {
        remove(shared, &rotated_path(target, index))?;
    }
    Ok(())
}

fn rotate_sync(shared: &Shared, target: &Path) -> std::io::Result<()> {
    remove(shared, &rotated_path(target, MAX_DIAGNOSTIC_LOG_FILES - 1))?;
    for index in (1..=MAX_DIAGNOSTIC_LOG_FILES - 2).rev() {
        match std::fs::rename(rotated_path(target, index), rotated_path(target, index + 1)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            result => {
                result?;
            }
        }
    }
    match std::fs::rename(target, rotated_path(target, 1)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        result => {
            result?;
        }
    }
    ensure_journal_file(shared, target)
}

fn prune_expired_sync(shared: &Shared, target: &Path, now_ms: i64) -> std::io::Result<()> {
    let cutoff = now_ms - MAX_DIAGNOSTIC_LOG_AGE_MS;
    for index in 1..MAX_DIAGNOSTIC_LOG_FILES {
        let candidate = rotated_path(target, index);
        match lstat(shared, &candidate) {
            Ok(metadata) => {
                let oldest = oldest_record_at_ms(shared, &candidate);
                if !is_owned_regular_file(&metadata)
                    || metadata.len() > MAX_DIAGNOSTIC_LOG_BYTES
                    || modified_ms(&metadata) < cutoff
                    || oldest.is_none_or(|at| at < cutoff)
                {
                    remove(shared, &candidate)?;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn rotate_before_append(shared: &Shared, target: &Path, incoming_bytes: usize) -> std::io::Result<u64> {
    let now_ms = now(shared);
    let mut current_bytes = 0_u64;
    match lstat(shared, target) {
        Ok(metadata) => {
            if !is_owned_regular_file(&metadata) {
                return Err(std::io::Error::other("Diagnostic journal is not an owned regular file."));
            }
            current_bytes = metadata.len();
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let active_started = lock(&shared.state).active_started_ms;
    let age_expired = now_ms - active_started >= MAX_DIAGNOSTIC_LOG_AGE_MS;
    if current_bytes + incoming_bytes as u64 <= MAX_DIAGNOSTIC_LOG_BYTES && !age_expired {
        return Ok(current_bytes);
    }
    if age_expired {
        remove(shared, target)?;
        append_no_follow(shared, target, "")?;
        lock(&shared.state).active_started_ms = now_ms;
        return Ok(0);
    }
    remove(shared, &rotated_path(target, MAX_DIAGNOSTIC_LOG_FILES - 1))?;
    for index in (1..=MAX_DIAGNOSTIC_LOG_FILES - 2).rev() {
        match std::fs::rename(rotated_path(target, index), rotated_path(target, index + 1)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            result => {
                result?;
            }
        }
    }
    if current_bytes > 0 {
        match std::fs::rename(target, rotated_path(target, 1)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            result => {
                result?;
            }
        }
    }
    append_no_follow(shared, target, "")?;
    {
        let mut state = lock(&shared.state);
        state.active_started_ms = now_ms;
        state.next_rotation_expiry_ms = 0;
    }
    Ok(0)
}

fn prune_expired(shared: &Shared, target: &Path) -> std::io::Result<()> {
    let cutoff = now(shared) - MAX_DIAGNOSTIC_LOG_AGE_MS;
    let mut next_expiry = i64::MAX;
    for index in 1..MAX_DIAGNOSTIC_LOG_FILES {
        let candidate = rotated_path(target, index);
        match lstat(shared, &candidate) {
            Ok(metadata) => {
                let oldest = oldest_record_at_ms(shared, &candidate);
                if !is_owned_regular_file(&metadata)
                    || metadata.len() > MAX_DIAGNOSTIC_LOG_BYTES
                    || modified_ms(&metadata) < cutoff
                    || oldest.is_none_or(|at| at < cutoff)
                {
                    remove(shared, &candidate)?;
                } else if let Some(oldest) = oldest {
                    next_expiry = next_expiry.min(modified_ms(&metadata).min(oldest) + MAX_DIAGNOSTIC_LOG_AGE_MS);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    lock(&shared.state).next_rotation_expiry_ms = next_expiry;
    Ok(())
}

fn append_batch(shared: &Shared, target: &Path, lines: &[String]) -> (usize, std::io::Result<()>) {
    let mut index = 0;
    while index < lines.len() {
        let chunk_start = index;
        let first = &lines[index];
        let mut chunk = first.clone();
        let mut chunk_bytes = first.len();
        let current_bytes = match rotate_before_append(shared, target, chunk_bytes) {
            Ok(bytes) => bytes,
            Err(error) => return (chunk_start, Err(error)),
        };
        if now(shared) > lock(&shared.state).next_rotation_expiry_ms
            && let Err(error) = prune_expired(shared, target)
        {
            return (chunk_start, Err(error));
        }
        index += 1;
        while index < lines.len() {
            let next = &lines[index];
            let next_bytes = next.len();
            if current_bytes + chunk_bytes as u64 + next_bytes as u64 > MAX_DIAGNOSTIC_LOG_BYTES {
                break;
            }
            chunk.push_str(next);
            chunk_bytes += next_bytes;
            index += 1;
        }
        if let Err(error) = append_no_follow(shared, target, &chunk) {
            return (chunk_start, Err(error));
        }
    }
    (lines.len(), Ok(()))
}

fn remove_expired_structured(
    shared: &Shared,
    candidate: &Path,
    maximum_bytes: u64,
    cutoff: i64,
) -> std::io::Result<bool> {
    match lstat(shared, candidate) {
        Ok(metadata) => {
            if !is_owned_regular_file(&metadata) || metadata.len() > maximum_bytes {
                remove(shared, candidate)?;
                return Ok(true);
            }
            let oldest = oldest_record_at_ms(shared, candidate);
            let expired = if metadata.len() == 0 {
                false
            } else {
                oldest.map_or(modified_ms(&metadata) < cutoff, |at| at < cutoff)
            };
            if expired {
                remove(shared, candidate)?;
                return Ok(true);
            }
            Ok(false)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn prune_general_retention_at(shared: &Shared, target: &Path, current_ms: i64) -> std::io::Result<()> {
    let cutoff = current_ms - MAX_DIAGNOSTIC_LOG_AGE_MS;
    if remove_expired_structured(shared, target, MAX_DIAGNOSTIC_LOG_BYTES, cutoff)? {
        append_no_follow(shared, target, "")?;
        lock(&shared.state).active_started_ms = current_ms;
    }
    for index in 1..MAX_DIAGNOSTIC_LOG_FILES {
        remove_expired_structured(shared, &rotated_path(target, index), MAX_DIAGNOSTIC_LOG_BYTES, cutoff)?;
    }
    if target.file_name().and_then(|name| name.to_str()) == Some("aiden-dev.log")
        && let Some(directory) = target.parent()
    {
        for name in ["aiden-dev.legacy.log", "aiden-dev.legacy.prev.log"] {
            let candidate = directory.join(name);
            match lstat(shared, &candidate) {
                Ok(metadata) => {
                    if !is_owned_regular_file(&metadata)
                        || metadata.len() > MAX_DIAGNOSTIC_LOG_BYTES
                        || modified_ms(&metadata) < cutoff
                    {
                        remove(shared, &candidate)?;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

fn prune_fatal_retention_sync(shared: &Shared, target: &Path, current_ms: i64) -> std::io::Result<()> {
    let fatal = fatal_path(target);
    let cutoff = current_ms - MAX_DIAGNOSTIC_LOG_AGE_MS;
    match lstat(shared, &fatal) {
        Ok(metadata) => {
            let mut remove_file = !is_owned_regular_file(&metadata) || metadata.len() > MAX_DIAGNOSTIC_FATAL_BYTES;
            if !remove_file && metadata.len() > 0 {
                let oldest = oldest_record_at_ms(shared, &fatal);
                remove_file = oldest.map_or(modified_ms(&metadata) < cutoff, |at| at < cutoff);
            }
            if remove_file {
                remove(shared, &fatal)?;
                ensure_journal_file(shared, &fatal)?;
                lock(&shared.state).fatal_started_ms = current_ms;
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn write_fatal_line(shared: &Shared, event: &Event) {
    let (target, now_ms, fatal_started) = {
        let state = lock(&shared.state);
        (state.target.clone(), state.clock.now_ms(), state.fatal_started_ms)
    };
    let Some(target) = target else {
        return;
    };
    let line = event.line();
    let fatal = fatal_path(&target);
    let result = (|| -> std::io::Result<()> {
        let Some(directory) = fatal.parent() else {
            return Err(std::io::Error::other("Diagnostic journal has no directory."));
        };
        ensure_private_directory(shared, directory)?;
        ensure_journal_file(shared, &fatal)?;
        let metadata = lstat(shared, &fatal)?;
        if !is_owned_regular_file(&metadata) {
            return Err(std::io::Error::other("Invalid fatal journal."));
        }
        if metadata.len() + line.len() as u64 > MAX_DIAGNOSTIC_FATAL_BYTES
            || now_ms - fatal_started >= MAX_DIAGNOSTIC_LOG_AGE_MS
        {
            remove(shared, &fatal)?;
            ensure_journal_file(shared, &fatal)?;
            lock(&shared.state).fatal_started_ms = now_ms;
        }
        let mut file = open_owned(shared, &fatal, false, true, true, true)?;
        let metadata = file.metadata()?;
        if !is_owned_regular_file(&metadata) {
            return Err(std::io::Error::other("Invalid fatal journal."));
        }
        file.write_all(line.as_bytes())?;
        set_mode(&fatal, 0o600)
    })();
    if result.is_err() {
        lock(&shared.state).write_failed = true;
    }
}

fn read_fatal_snapshot_sync(shared: &Shared, target: &Path, current_ms: i64) -> std::io::Result<Option<Vec<u8>>> {
    prune_fatal_retention_sync(shared, target, current_ms)?;
    let fatal = fatal_path(target);
    let mut file = match open_owned(shared, &fatal, true, false, false, false) {
        Ok(file) => file,
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound) => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !is_owned_regular_file(&metadata) || metadata.len() > MAX_DIAGNOSTIC_FATAL_BYTES {
        return Err(std::io::Error::other("Invalid fatal diagnostic source."));
    }
    let mut contents = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    file.read_to_end(&mut contents)?;
    Ok(Some(contents))
}

fn write_snapshot(shared: &Shared, destination: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Ok(metadata) = lstat(shared, destination)
        && (!metadata.is_file() || metadata.file_type().is_symlink())
    {
        return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(false).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(destination)?;
    file.write_all(contents)?;
    set_mode(destination, 0o600)
}

fn copy_no_follow(shared: &Shared, source: &Path, destination: &Path) -> std::io::Result<bool> {
    let mut file = match open_owned(shared, source, true, false, false, false) {
        Ok(file) => file,
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound) => return Ok(false),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !is_owned_regular_file(&metadata) {
        return Err(std::io::Error::other("Invalid diagnostic source."));
    }
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)?;
    write_snapshot(shared, destination, &contents)?;
    Ok(true)
}

fn now(shared: &Shared) -> i64 {
    lock(&shared.state).clock.now_ms()
}

fn spawn_worker(shared: &Arc<Shared>) -> Option<JoinHandle<()>> {
    let worker_shared = Arc::clone(shared);
    std::thread::Builder::new().name("aiden-diagnostics".to_owned()).spawn(move || worker_loop(worker_shared)).ok()
}

fn worker_loop(shared: Arc<Shared>) {
    loop {
        let job = {
            let mut state = lock(&shared.state);
            while state.jobs.is_empty() && !state.shutdown {
                state = shared.idle.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
            let Some(job) = state.jobs.pop_front() else {
                break;
            };
            state.running = true;
            job
        };
        run_job(&shared, job);
        {
            let mut state = lock(&shared.state);
            state.running = false;
        }
        shared.idle.notify_all();
    }
}

fn run_job(shared: &Shared, job: Job) {
    match job {
        Job::Append(batch) => {
            let target = {
                let mut state = lock(&shared.state);
                if state.open_batch.as_ref().is_some_and(|open| Arc::ptr_eq(open, &batch)) {
                    state.open_batch = None;
                }
                state.target.clone()
            };
            let lines = lock(&batch).lines.clone();
            let Some(target) = target else {
                let mut state = lock(&shared.state);
                state.pending_writes = state.pending_writes.saturating_sub(lines.len());
                return;
            };
            let (written, result) = append_batch(shared, &target, &lines);
            let mut state = lock(&shared.state);
            state.pending_writes = state.pending_writes.saturating_sub(lines.len());
            if let Err(_error) = result {
                state.write_failed = true;
                *lock(&shared.validated_identity) = None;
                state.dropped_writes = state.dropped_writes.saturating_add((lines.len() - written) as u64);
            }
        }
        Job::General { at_ms, done } => {
            let target = lock(&shared.state).target.clone();
            let result = match target {
                Some(target) => prune_general_retention_at(shared, &target, at_ms).map_err(JournalError::Io),
                None => Ok(()),
            };
            if result.is_err() {
                lock(&shared.state).write_failed = true;
            }
            drop(done.send(result));
        }
        Job::Snapshot { destination, at_ms, fatal, done } => {
            let target = lock(&shared.state).target.clone();
            let result = match target {
                Some(target) => snapshot_job(shared, &target, &destination, at_ms, fatal.as_deref()),
                None => Ok(Vec::new()),
            };
            if result.is_err() {
                lock(&shared.state).write_failed = true;
            }
            drop(done.send(result));
        }
        Job::Delete { fatal_reset_error, done } => {
            if let Some(error) = fatal_reset_error {
                lock(&shared.state).write_failed = true;
                drop(done.send(Err(error)));
                return;
            }
            let target = lock(&shared.state).target.clone();
            let result = match target {
                Some(target) => delete_job(shared, &target),
                None => Ok(()),
            };
            if result.is_err() {
                lock(&shared.state).write_failed = true;
            }
            drop(done.send(result));
        }
    }
}

fn snapshot_job(
    shared: &Shared,
    target: &Path,
    destination: &Path,
    at_ms: i64,
    fatal: Option<&[u8]>,
) -> Result<Vec<PathBuf>, JournalError> {
    prune_general_retention_at(shared, target, at_ms)?;
    shared.faults.before_mkdir(destination)?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(destination)?;
    let mut sources = vec![target.to_path_buf()];
    for index in 1..MAX_DIAGNOSTIC_LOG_FILES {
        sources.push(rotated_path(target, index));
    }
    let mut copied = Vec::new();
    for source in sources {
        let Some(name) = source.file_name() else {
            continue;
        };
        let destination = destination.join(name);
        if copy_no_follow(shared, &source, &destination)? {
            copied.push(destination);
        }
    }
    if let Some(contents) = fatal {
        let destination = destination.join("aiden-fatal.log");
        write_snapshot(shared, &destination, contents)?;
        copied.push(destination);
    }
    Ok(copied)
}

fn delete_job(shared: &Shared, target: &Path) -> Result<(), JournalError> {
    for index in 0..MAX_DIAGNOSTIC_LOG_FILES {
        let candidate = if index == 0 { target.to_path_buf() } else { rotated_path(target, index) };
        remove(shared, &candidate)?;
    }
    ensure_journal_file(shared, target)?;
    lock(&shared.state).active_started_ms = now(shared);
    Ok(())
}

impl Journal {
    /// Opens and initializes a journal; failures leave it disabled and report `write_failed`.
    pub fn open(options: JournalOptions) -> Self {
        Self { core: Arc::new(JournalCore::open(options)) }
    }
}

impl JournalCore {
    /// Opens and initializes a journal; failures leave it disabled and report `write_failed`.
    fn open(options: JournalOptions) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            idle: Condvar::new(),
            faults: Arc::clone(&options.faults),
            validated_identity: Mutex::new(None),
        });
        let worker = spawn_worker(&shared);
        if worker.is_none() {
            lock(&shared.state).worker_failed = true;
        }
        let journal = Self { shared, worker: Mutex::new(worker) };
        journal.init(options);
        journal
    }

    /// `initDiagnosticJournal`.
    pub fn init(&self, options: JournalOptions) {
        let now_ms = options.clock.now_ms();
        let session_id = options.session_id.clone().unwrap_or_else(|| format!("session-{}", options.ids.uuid()));
        {
            let mut state = lock(&self.shared.state);
            state.target = None;
            state.profile = Some(options.profile);
            state.write_mode = options.write_mode;
            state.clock = Arc::clone(&options.clock);
            state.session_id = session_id;
            state.jobs.clear();
            // `running` belongs to the writer: a job already in flight keeps writing after a
            // re-init, and `flush` must keep waiting for it.
            state.pending_writes = 0;
            state.dropped_writes = 0;
            state.write_failed = false;
            state.open_batch = None;
            state.active_started_ms = now_ms;
            state.fatal_started_ms = now_ms;
            state.next_rotation_expiry_ms = 0;
        }
        *lock(&self.shared.validated_identity) = None;
        let setup = (|| -> std::io::Result<()> {
            let target = &options.target_path;
            let Some(directory) = target.parent() else {
                return Err(std::io::Error::other("Diagnostic journal has no directory."));
            };
            let identity = ensure_private_directory(&self.shared, directory)?;
            *lock(&self.shared.validated_identity) = Some(identity);
            remove_legacy_development_logs(&self.shared, target, now_ms)?;
            remove_stale_rotation_artifacts(&self.shared, target)?;
            ensure_journal_file(&self.shared, target)?;
            let metadata = lstat(&self.shared, target)?;
            if !is_owned_regular_file(&metadata) {
                return Err(std::io::Error::other("Diagnostic journal is not an owned regular file."));
            }
            if metadata.len() > MAX_DIAGNOSTIC_LOG_BYTES {
                remove(&self.shared, target)?;
                ensure_journal_file(&self.shared, target)?;
            } else if metadata.len() > 0 {
                rotate_sync(&self.shared, target)?;
            }
            prune_expired_sync(&self.shared, target, now_ms)?;
            let fatal = fatal_path(target);
            ensure_journal_file(&self.shared, &fatal)?;
            let fatal_metadata = lstat(&self.shared, &fatal)?;
            let oldest_fatal = oldest_record_at_ms(&self.shared, &fatal);
            if fatal_metadata.len() > MAX_DIAGNOSTIC_FATAL_BYTES
                || (fatal_metadata.len() > 0 && oldest_fatal.is_none_or(|at| at < now_ms - MAX_DIAGNOSTIC_LOG_AGE_MS))
            {
                remove(&self.shared, &fatal)?;
                ensure_journal_file(&self.shared, &fatal)?;
            } else if let Some(oldest) = oldest_fatal {
                lock(&self.shared.state).fatal_started_ms = oldest;
            }
            Ok(())
        })();
        match setup {
            Ok(()) => {
                lock(&self.shared.state).target = Some(options.target_path);
            }
            Err(_) => {
                lock(&self.shared.state).write_failed = true;
            }
        }
        let status = self.status();
        let profile = status.profile;
        let mut event = EventInput::new(Level::Info, Area::Diagnostics, "session-started").outcome(Outcome::Started);
        if let Some(profile) = profile {
            event.fields = Some(contract::fields([("profile", aiden_json::Value::from(profile.as_str()))]));
        }
        let _ = self.write_event(event);
    }

    /// `diagnosticJournalPath`.
    pub fn path(&self) -> Option<PathBuf> {
        lock(&self.shared.state).target.clone()
    }

    /// `diagnosticJournalRole`/profile.
    pub fn profile(&self) -> Option<JournalProfile> {
        lock(&self.shared.state).profile
    }

    /// `diagnosticJournalStatus`.
    pub fn status(&self) -> JournalStatus {
        let state = lock(&self.shared.state);
        JournalStatus {
            enabled: state.target.is_some(),
            path: state.target.clone(),
            profile: state.profile,
            pending_writes: state.pending_writes,
            dropped_writes: state.dropped_writes,
            write_failed: state.write_failed,
        }
    }

    /// `observeDiagnosticEvents`.
    pub fn observe(&self, observer: Option<Arc<Observer>>) {
        lock(&self.shared.state).observer = observer;
    }

    /// The health counters this journal feeds. TS calls `recordDiagnosticHealth` in
    /// `writeDiagnosticEvent` / `writeFatalLine`: only events the write mode admits are counted
    /// (a fatal-only journal counts fatal events only), whether or not a file is open, and the
    /// single observer stays free for analytics.
    pub fn record_health(&self, health: Option<crate::diagnostic_health::DiagnosticHealth>) {
        lock(&self.shared.state).health = health;
    }

    /// `writeDiagnosticEvent`.
    pub fn write_event(&self, input: EventInput) -> Event {
        self.write_event_with_detail(input, None)
    }

    /// `writeDiagnosticEvent` with the observer-only detail.
    pub fn write_event_with_detail(&self, input: EventInput, detail: Option<EventDetail>) -> Event {
        let event = self.event_for_runtime(input);
        {
            let state = lock(&self.shared.state);
            if state.write_mode != WriteMode::FatalOnly || event.level == Level::Fatal {
                let health = state.health.clone();
                let target = state.target.is_some();
                drop(state);
                if let Some(health) = health {
                    health.record_event(&event);
                }
                if target {
                    self.enqueue_line(event.line());
                }
            }
        }
        self.notify(&event, detail.as_ref());
        event
    }

    /// `writeDiagnosticEventSync`.
    pub fn write_event_sync(&self, input: EventInput) -> Event {
        self.write_event_sync_with_detail(input, None)
    }

    /// `writeDiagnosticEventSync` with the observer-only detail.
    pub fn write_event_sync_with_detail(&self, input: EventInput, detail: Option<EventDetail>) -> Event {
        let event = self.event_for_runtime(input);
        {
            let state = lock(&self.shared.state);
            if state.write_mode != WriteMode::FatalOnly || event.level == Level::Fatal {
                let health = state.health.clone();
                drop(state);
                if let Some(health) = health {
                    health.record_event(&event);
                }
                write_fatal_line(&self.shared, &event);
            }
        }
        self.notify(&event, detail.as_ref());
        event
    }

    /// `writeLegacyDiagnostic`.
    pub fn write_legacy(&self, level: Level, scope: &str, values: &[LegacyValue], synchronous: bool) -> Event {
        let error = values.iter().find_map(|value| match value {
            LegacyValue::Error(error) | LegacyValue::Exception(error) => Some(error),
            _ => None,
        });
        let structural = values.iter().find_map(|value| match value {
            LegacyValue::Structural(error) if project_error(error).code != "unknown" => Some(error),
            _ => None,
        });
        let projection: Option<ErrorProjection> = error.map(project_error).or_else(|| structural.map(project_error));
        let profile = self.profile().unwrap_or(JournalProfile::Development);
        let area = legacy_area(scope);
        let event_name = if profile == JournalProfile::Production {
            legacy_event_name(level, area)
        } else {
            "legacy-log".to_owned()
        };
        let mut input = EventInput::new(level, area, &event_name);
        if let Some(projection) = &projection {
            if projection.code == "cancelled" {
                input.outcome = Some(Outcome::Cancelled);
            } else if level == Level::Error {
                input.outcome = Some(Outcome::Failed);
            } else if level == Level::Warn {
                input.outcome = Some(Outcome::Degraded);
            }
            input.code = Some(projection.code);
        } else if level == Level::Error {
            input.outcome = Some(Outcome::Failed);
        } else if level == Level::Warn {
            input.outcome = Some(Outcome::Degraded);
        }
        let message = (profile == JournalProfile::Development).then(|| {
            legacy_text(values.iter().filter_map(|value| match value {
                LegacyValue::Text(text) => Some(text.clone()),
                _ => None,
            }))
        });
        input.fields = Some(legacy_fields(scope, message, projection.as_ref()));
        if profile == JournalProfile::Production && matches!(level, Level::Debug | Level::Info) {
            return self.event_for_runtime(input);
        }
        if synchronous { self.write_event_sync(input) } else { self.write_event(input) }
    }

    fn event_for_runtime(&self, input: EventInput) -> Event {
        let (session_id, profile, now_ms) = {
            let state = lock(&self.shared.state);
            (state.session_id.clone(), state.profile.unwrap_or(JournalProfile::Development), state.clock.now_ms())
        };
        let event = contract::create_event(input, &session_id, now_ms);
        project_for_profile(event, profile)
    }

    fn enqueue_line(&self, line: String) {
        let mut state = lock(&self.shared.state);
        if state.target.is_none() {
            return;
        }
        if state.pending_writes >= MAX_PENDING_WRITES {
            state.dropped_writes = state.dropped_writes.saturating_add(1);
            return;
        }
        state.pending_writes += 1;
        if let Some(batch) = &state.open_batch {
            lock(batch).lines.push(line);
            return;
        }
        let batch = Arc::new(Mutex::new(Batch { lines: vec![line] }));
        state.open_batch = Some(Arc::clone(&batch));
        if state.worker_failed {
            drop(state);
            run_job(&self.shared, Job::Append(batch));
            return;
        }
        state.jobs.push_back(Job::Append(batch));
        drop(state);
        self.shared.idle.notify_all();
    }

    fn enqueue(&self, job: Job) {
        let mut state = lock(&self.shared.state);
        if state.worker_failed {
            drop(state);
            run_job(&self.shared, job);
            return;
        }
        state.jobs.push_back(job);
        drop(state);
        self.shared.idle.notify_all();
    }

    fn notify(&self, event: &Event, detail: Option<&EventDetail>) {
        let observer = {
            let mut state = lock(&self.shared.state);
            if state.observing {
                return;
            }
            let Some(observer) = state.observer.clone() else {
                return;
            };
            state.observing = true;
            observer
        };
        let call = std::panic::AssertUnwindSafe(|| observer(event, detail));
        drop(std::panic::catch_unwind(call));
        lock(&self.shared.state).observing = false;
    }

    /// `flushDiagnosticJournal`: wait for every queued operation (`None` = no deadline).
    pub fn flush(&self, timeout: Option<Duration>) -> bool {
        let state = lock(&self.shared.state);
        if state.jobs.is_empty() && !state.running {
            return true;
        }
        let busy = |state: &mut State| !state.jobs.is_empty() || state.running;
        match timeout {
            None => {
                drop(self.shared.idle.wait_while(state, busy));
                true
            }
            Some(timeout) => {
                let (state, result) =
                    self.shared.idle.wait_timeout_while(state, timeout, busy).unwrap_or_else(PoisonError::into_inner);
                drop(state);
                !result.timed_out()
            }
        }
    }

    /// `pruneDiagnosticJournalRetention`.
    pub fn prune_retention(&self, at_ms: i64) -> JobHandle<()> {
        let target = self.path();
        let Some(target) = target else {
            return JobHandle::ready(Ok(()));
        };
        if let Err(error) = prune_fatal_retention_sync(&self.shared, &target, at_ms) {
            lock(&self.shared.state).write_failed = true;
            return JobHandle::ready(Err(JournalError::Io(error)));
        }
        lock(&self.shared.state).open_batch = None;
        let (sender, receiver) = std::sync::mpsc::channel();
        self.enqueue(Job::General { at_ms, done: sender });
        JobHandle::queued(receiver)
    }

    /// `snapshotDiagnosticJournalFiles`.
    pub fn snapshot_files(&self, destination: &Path, at_ms: i64) -> JobHandle<Vec<PathBuf>> {
        let target = self.path();
        let Some(target) = target else {
            return JobHandle::ready(Ok(Vec::new()));
        };
        let fatal = match read_fatal_snapshot_sync(&self.shared, &target, at_ms) {
            Ok(fatal) => fatal,
            Err(error) => {
                lock(&self.shared.state).write_failed = true;
                return JobHandle::ready(Err(JournalError::Io(error)));
            }
        };
        lock(&self.shared.state).open_batch = None;
        let (sender, receiver) = std::sync::mpsc::channel();
        self.enqueue(Job::Snapshot { destination: destination.to_path_buf(), at_ms, fatal, done: sender });
        JobHandle::queued(receiver)
    }

    /// `deleteDiagnosticJournalFiles`.
    pub fn delete_files(&self) -> JobHandle<()> {
        let target = self.path();
        let Some(target) = target else {
            return JobHandle::ready(Ok(()));
        };
        lock(&self.shared.state).open_batch = None;
        let now_ms = now(&self.shared);
        let fatal = fatal_path(&target);
        let fatal_reset_error = match (|| -> std::io::Result<()> {
            remove(&self.shared, &fatal)?;
            ensure_journal_file(&self.shared, &fatal)
        })() {
            Ok(()) => {
                lock(&self.shared.state).fatal_started_ms = now_ms;
                None
            }
            Err(error) => Some(JournalError::Io(error)),
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        self.enqueue(Job::Delete { fatal_reset_error, done: sender });
        JobHandle::queued(receiver)
    }

    /// `listDiagnosticJournalFiles`.
    pub fn list_files(&self) -> Result<Vec<PathBuf>, JournalError> {
        let target = self.path();
        let Some(target) = target else {
            return Ok(Vec::new());
        };
        let _ = self.flush(None);
        let mut files = Vec::new();
        for index in 0..MAX_DIAGNOSTIC_LOG_FILES {
            let candidate = if index == 0 { target.clone() } else { rotated_path(&target, index) };
            match std::fs::metadata(&candidate) {
                Ok(metadata) if metadata.is_file() => files.push(candidate),
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(JournalError::Io(error)),
            }
        }
        let fatal = fatal_path(&target);
        match lstat(&self.shared, &fatal) {
            Ok(metadata) if is_owned_regular_file(&metadata) => files.push(fatal),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(JournalError::Io(error)),
        }
        Ok(files)
    }
}

fn project_for_profile(event: Event, profile: JournalProfile) -> Event {
    if profile != JournalProfile::Production {
        return event;
    }
    let Some(fields) = &event.fields else {
        return event;
    };
    let projected = contract::exportable_fields(Some(fields));
    Event { fields: projected, ..event }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_core::FakeClock;

    /// Holds the first append to `target` until released.
    struct HeldAppend {
        target: PathBuf,
        started: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        released: Mutex<bool>,
        release: Condvar,
    }

    impl HeldAppend {
        fn release(&self) {
            *lock(&self.released) = true;
            self.release.notify_all();
        }
    }

    /// Releases the hold even when an assertion fails, so dropping the journal can join its writer.
    struct ReleaseOnDrop(Arc<HeldAppend>);

    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    impl JournalFaults for HeldAppend {
        fn before_append(&self, path: &Path) -> std::io::Result<()> {
            if path == self.target
                && let Some(started) = lock(&self.started).take()
            {
                // The test may already have stopped listening; the hold still applies.
                started.send(()).ok();
                let mut released = lock(&self.released);
                while !*released {
                    released = self.release.wait(released).unwrap_or_else(PoisonError::into_inner);
                }
            }
            Ok(())
        }
    }

    #[test]
    fn flush_after_a_reinit_still_waits_for_the_append_already_in_flight() {
        let root = aiden_testkit::TempRoot::new();
        let target = root.path().join("logs").join("aiden.log");
        let (sender, started) = std::sync::mpsc::channel();
        let faults = Arc::new(HeldAppend {
            target: target.clone(),
            started: Mutex::new(Some(sender)),
            released: Mutex::new(false),
            release: Condvar::new(),
        });
        let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(1_793_350_800_000));
        let journal = Journal::open(
            JournalOptions::new(&target, JournalProfile::Production, Arc::clone(&clock))
                .session_id("session-first")
                .faults(faults.clone()),
        );
        let hold = ReleaseOnDrop(Arc::clone(&faults));
        started.recv_timeout(Duration::from_secs(30)).expect("the writer reached the held append");

        // Re-initializing onto an unusable path queues nothing, so only the in-flight append is busy.
        let blocker = root.path().join("blocker");
        std::fs::write(&blocker, "file").unwrap();
        journal.init(JournalOptions::new(blocker.join("aiden.log"), JournalProfile::Production, clock));
        assert!(!journal.status().enabled);
        assert!(!journal.flush(Some(Duration::ZERO)), "flush returned while an append was still being written");

        drop(hold);
        assert!(journal.flush(None));
        assert!(std::fs::read_to_string(&target).unwrap().contains("session-started"));
    }
}
