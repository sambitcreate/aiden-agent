//! The bounded diagnostic health counters (`main/services/diagnostic-health.ts`): 90 days of
//! closed outcomes per diagnostic area, kept owner-only next to the journal. Nothing here is
//! content: a count, an area name, a day. A write is debounced, deletions reserve their place in
//! the same queue as snapshot publication (so a post-delete flush can never resurrect counts the
//! person deleted), and a file that cannot be trusted fails closed to an empty database.
//!
//! Deviations from the TS module, both structural: the store is an owned object (the app builds
//! one) rather than module globals, and the debounce timer is a worker-thread deadline rather than
//! `setTimeout`. The TS tests' `context.mock.method(fs.rename/rm)` fault injection is the
//! [`HealthFaults`] seam.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use aiden_core::{Clock, IdSource, RandomIds};
use aiden_json::{Object, Value};

use crate::diagnostic_contract::{self as contract, Area, Event, Level, Outcome};

/// `DIAGNOSTIC_HEALTH_VERSION`.
pub const DIAGNOSTIC_HEALTH_VERSION: i64 = 1;
/// `MAX_DIAGNOSTIC_HEALTH_DAYS`.
pub const MAX_DIAGNOSTIC_HEALTH_DAYS: usize = 90;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const PERSIST_DELAY_MS: i64 = 1_000;

/// `DiagnosticHealthCount` as the file keeps it (a JSON object, `area` first).
pub fn empty_count(area: Area) -> Value {
    let mut count = Object::new();
    count.insert("area", Value::from(area.as_str()));
    for key in [
        "started",
        "completed",
        "degraded",
        "failed",
        "cancelled",
        "timedOut",
        "success2xx",
        "clientError4xx",
        "serverError5xx",
        "slow",
    ] {
        count.insert(key, Value::from(0));
    }
    Value::Object(count)
}

fn empty_database() -> Value {
    let mut database = Object::new();
    database.insert("version", Value::from(DIAGNOSTIC_HEALTH_VERSION));
    database.insert("days", Value::Array(Vec::new()));
    Value::Object(database)
}

/// A health count is an accepted area and ten non-negative safe integers.
fn safe_count(value: Option<&Value>) -> Value {
    let number = value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && n.fract() == 0.0 && *n > 0.0 && *n <= MAX_SAFE_INTEGER);
    number.map_or_else(|| Value::from(0), |n| Value::from(n as i64))
}

/// `validDate`: `YYYY-MM-DD` that `Date.parse` accepts.
pub fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let digits = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    if !digits(0..4) || !digits(5..7) || !digits(8..10) {
        return false;
    }
    contract::ms_from_iso(&format!("{value}T00:00:00.000Z")).is_some()
}

fn area_of(value: Option<&Value>) -> Option<Area> {
    Area::parse(value?.as_str()?)
}

fn sort_by_key(array: &mut [Value], key: &str) {
    array.sort_by(|left, right| {
        let of = |value: &Value| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        of(left).cmp(&of(right))
    });
}

/// `normalizeDiagnosticHealth`: only the known shape survives, days sorted and capped at 90.
pub fn normalize_diagnostic_health(value: &Value) -> Value {
    let Some(input) = value.as_object() else { return empty_database() };
    if input.get("version").and_then(Value::as_f64) != Some(DIAGNOSTIC_HEALTH_VERSION as f64) {
        return empty_database();
    }
    let Some(raw_days) = input.get("days").and_then(Value::as_array) else { return empty_database() };
    let mut days = Vec::new();
    for raw in raw_days {
        let Some(candidate) = raw.as_object() else { continue };
        let Some(date) = candidate.get("date").and_then(Value::as_str) else { continue };
        if !valid_date(date) {
            continue;
        }
        let Some(raw_counts) = candidate.get("counts").and_then(Value::as_array) else { continue };
        let mut by_area: Vec<(String, Value)> = Vec::new();
        for item in raw_counts {
            let Some(count) = item.as_object() else { continue };
            let Some(area) = area_of(count.get("area")) else { continue };
            let mut normalized = Object::new();
            normalized.insert("area", Value::from(area.as_str()));
            for key in [
                "started",
                "completed",
                "degraded",
                "failed",
                "cancelled",
                "timedOut",
                "success2xx",
                "clientError4xx",
                "serverError5xx",
                "slow",
            ] {
                normalized.insert(key, safe_count(count.get(key)));
            }
            let value = Value::Object(normalized);
            match by_area.iter_mut().find(|(existing, _)| *existing == area.as_str()) {
                Some((_, slot)) => *slot = value,
                None => by_area.push((area.as_str().to_owned(), value)),
            }
        }
        by_area.sort_by(|left, right| left.0.cmp(&right.0));
        let mut day = Object::new();
        day.insert("date", Value::from(date));
        day.insert("counts", Value::Array(by_area.into_iter().map(|(_, value)| value).collect()));
        days.push(Value::Object(day));
    }
    days.sort_by(|left, right| {
        let of = |value: &Value| value.get("date").and_then(Value::as_str).unwrap_or_default().to_owned();
        of(left).cmp(&of(right))
    });
    let keep = days.len().saturating_sub(MAX_DIAGNOSTIC_HEALTH_DAYS);
    let mut database = Object::new();
    database.insert("version", Value::from(DIAGNOSTIC_HEALTH_VERSION));
    database.insert("days", Value::Array(days.split_off(keep)));
    Value::Object(database)
}

/// The TS tests' `context.mock.method` on `fs.rename`/`fs.rm`.
pub trait HealthFaults: Send + Sync {
    /// Before a snapshot's temporary file is renamed onto the target (may block the writer).
    fn before_rename(&self, _target: &Path) {}
    /// Before a removal; an error fails the deletion (the queue stays usable).
    fn before_remove(&self, _path: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

/// No injected faults.
#[derive(Debug, Default)]
pub struct NoHealthFaults;

impl HealthFaults for NoHealthFaults {}

/// `initDiagnosticHealth(file, enabled)` options.
pub struct HealthOptions {
    /// `file`: `<logs>/diagnostic-health.json`.
    pub target: PathBuf,
    /// `enabled`: false keeps the store empty and writes nothing.
    pub enabled: bool,
    /// Time (the debounce deadline and remote-event dates).
    pub clock: Arc<dyn Clock>,
    /// Test faults.
    pub faults: Arc<dyn HealthFaults>,
}

impl HealthOptions {
    /// An enabled store over `target`.
    pub fn new(target: impl Into<PathBuf>, clock: Arc<dyn Clock>) -> Self {
        Self { target: target.into(), enabled: true, clock, faults: Arc::new(NoHealthFaults) }
    }

    /// `initDiagnosticHealth(file, false)`.
    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    /// Inject faults.
    pub fn faults(mut self, faults: Arc<dyn HealthFaults>) -> Self {
        self.faults = faults;
        self
    }
}

/// A health persistence error (`fs.rm` failing, or the deletion queue dying).
#[derive(Debug)]
pub struct HealthError(pub std::io::Error);

impl std::fmt::Display for HealthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for HealthError {}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Job {
    Write { snapshot: Vec<u8>, done: Option<std::sync::mpsc::Sender<Result<(), HealthError>>> },
    Delete { target: Option<PathBuf>, done: std::sync::mpsc::Sender<Result<(), HealthError>> },
    Barrier { done: std::sync::mpsc::Sender<Result<(), HealthError>> },
}

struct State {
    target: Option<PathBuf>,
    database: Value,
    dirty: bool,
    due_ms: i64,
    jobs: VecDeque<Job>,
    shutdown: bool,
    persistence_failed: bool,
    clock: Arc<dyn Clock>,
}

struct Shared {
    state: Mutex<State>,
    idle: Condvar,
    faults: Arc<dyn HealthFaults>,
}

/// The diagnostic health counters. Clones share one writer.
#[derive(Clone)]
pub struct DiagnosticHealth {
    shared: Arc<Shared>,
    worker: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl Drop for DiagnosticHealth {
    fn drop(&mut self) {
        // The last clone stops the writer; an in-flight file write finishes first. The writer holds
        // `shared` too, so only `worker` counts the clones.
        if Arc::strong_count(&self.worker) != 1 {
            return;
        }
        if let Ok(mut state) = self.shared.state.lock() {
            state.shutdown = true;
            state.jobs.clear();
            self.shared.idle.notify_all();
        }
        if let Some(worker) = self.worker.lock().unwrap_or_else(PoisonError::into_inner).take() {
            drop(worker.join());
        }
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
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

fn owned_regular_file(metadata: &std::fs::Metadata) -> bool {
    metadata.is_file() && !metadata.file_type().is_symlink() && link_count(metadata) == 1
}

/// `ensurePrivateHealthDirectory`: a real directory, 0700, never a link.
fn ensure_private_health_directory(directory: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(directory) {
        Ok(metadata) => {
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                return Err(std::io::Error::other("Invalid diagnostic health directory."));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(directory)?;
        }
        Err(error) => return Err(error),
    }
    set_mode(directory, 0o700)
}

/// `readHealthFile`: owner-only, single-link, never a link, chmod 0600 on the way in.
fn read_health_file(file: &Path) -> std::io::Result<Vec<u8>> {
    let metadata = std::fs::symlink_metadata(file)?;
    if !owned_regular_file(&metadata) {
        return Err(std::io::Error::other("Invalid diagnostic health file."));
    }
    set_mode(file, 0o600)?;
    std::fs::read(file)
}

/// `ensurePrivateHealthDirectory` then a new 0600 temporary in the same directory, written,
/// synced and renamed over the target (never through a link: the temporary is `create_new`).
fn publish(shared: &Shared, target: &Path, snapshot: &[u8]) -> std::io::Result<()> {
    let Some(parent) = target.parent() else {
        return Err(std::io::Error::other("Invalid diagnostic health directory."));
    };
    ensure_private_health_directory(parent)?;
    let temporary = target.with_file_name(format!(
        "{}.{}.tmp",
        target.file_name().and_then(|name| name.to_str()).unwrap_or("diagnostic-health.json"),
        RandomIds.uuid()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = options.open(&temporary)?;
        let metadata = file.metadata()?;
        if !owned_regular_file(&metadata) {
            return Err(std::io::Error::other("Invalid diagnostic health temporary file."));
        }
        file.write_all(snapshot)?;
        set_mode(&temporary, 0o600)?;
        file.sync_all()
    })();
    if let Err(error) = result {
        drop(std::fs::remove_file(&temporary));
        return Err(error);
    }
    shared.faults.before_rename(target);
    if let Err(error) = std::fs::rename(&temporary, target) {
        drop(std::fs::remove_file(&temporary));
        return Err(error);
    }
    Ok(())
}

impl DiagnosticHealth {
    /// `initDiagnosticHealth`: an unreadable or unsafe file fails closed to empty and turns
    /// persistence off; a missing file, or a regular one a power loss left empty or damaged,
    /// starts empty and writable.
    pub fn open(options: HealthOptions) -> Self {
        let (target, database, persistence_failed) = if options.enabled {
            match ensure_private_health_directory(options.target.parent().unwrap_or_else(|| Path::new("."))) {
                Err(_) => (None, empty_database(), true),
                Ok(()) => match read_health_file(&options.target) {
                    Ok(bytes) => {
                        let saved = aiden_json::parse(&String::from_utf8_lossy(&bytes));
                        let database =
                            saved.map_or_else(|_| empty_database(), |value| normalize_diagnostic_health(&value));
                        (Some(options.target.clone()), database, false)
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        (Some(options.target.clone()), empty_database(), false)
                    }
                    Err(_) => (None, empty_database(), true),
                },
            }
        } else {
            (None, empty_database(), false)
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                target,
                database,
                dirty: false,
                due_ms: 0,
                jobs: VecDeque::new(),
                shutdown: false,
                persistence_failed,
                clock: options.clock,
            }),
            idle: Condvar::new(),
            faults: options.faults,
        });
        let worker = spawn_worker(&shared);
        Self { shared, worker: Arc::new(Mutex::new(worker)) }
    }

    /// `diagnosticHealthSnapshot`.
    pub fn snapshot(&self) -> Value {
        normalize_diagnostic_health(&lock(&self.shared.state).database)
    }

    /// `diagnosticHealthPersistenceFailed`.
    pub fn persistence_failed(&self) -> bool {
        lock(&self.shared.state).persistence_failed
    }

    /// `recordDiagnosticHealth`: one closed outcome on its day and area.
    pub fn record_event(&self, event: &Event) {
        self.record_at(&event.at, event.area, event.outcome, event.level);
    }

    /// `recordRemoteRequestHealth(status, latencyMs, at)`: the remote aggregate.
    pub fn record_remote_request_health(&self, status: f64, latency_ms: f64, at_ms: i64) {
        if !status.is_finite() || !latency_ms.is_finite() {
            return;
        }
        let at = contract::iso_from_ms(at_ms);
        let equal_area = Area::Remote;
        let mut state = lock(&self.shared.state);
        if state.target.is_none() {
            return;
        }
        let Some(date) = at.get(..10).filter(|date| valid_date(date)) else { return };
        let mut count = take_count(&mut state, date, equal_area);
        if (200.0..300.0).contains(&status) {
            increment_count(&mut count, "success2xx");
        } else if (400.0..500.0).contains(&status) {
            increment_count(&mut count, "clientError4xx");
        } else if status >= 500.0 {
            increment_count(&mut count, "serverError5xx");
        }
        if latency_ms >= 2_000.0 {
            increment_count(&mut count, "slow");
        }
        store_count(&mut state, date, equal_area, count);
        mark_dirty(&mut state);
    }

    fn record_at(&self, at: &str, area: Area, outcome: Option<Outcome>, level: Level) {
        let mut state = lock(&self.shared.state);
        if state.target.is_none() {
            return;
        }
        let Some(date) = at.get(..10).filter(|date| valid_date(date)) else { return };
        let mut count = take_count(&mut state, date, area);
        match outcome {
            Some(Outcome::Started) => increment_count(&mut count, "started"),
            Some(Outcome::Completed | Outcome::Recovered) => increment_count(&mut count, "completed"),
            Some(Outcome::Degraded | Outcome::Unavailable) => increment_count(&mut count, "degraded"),
            Some(Outcome::Cancelled | Outcome::Rejected) => increment_count(&mut count, "cancelled"),
            Some(Outcome::TimedOut) => increment_count(&mut count, "timedOut"),
            Some(Outcome::Failed) => increment_count(&mut count, "failed"),
            None if matches!(level, Level::Error | Level::Fatal) => increment_count(&mut count, "failed"),
            _ => return,
        }
        store_count(&mut state, date, area, count);
        mark_dirty(&mut state);
    }

    /// `flushDiagnosticHealth`: publish the current snapshot after everything already queued.
    /// `None` waits for the queue; a timeout reports whether it finished in time.
    pub fn flush(&self, timeout: Option<Duration>) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let mut state = lock(&self.shared.state);
            if state.target.is_some() && state.dirty {
                let snapshot = snapshot_bytes(&state.database);
                state.dirty = false;
                state.jobs.push_back(Job::Write { snapshot, done: None });
            }
            state.jobs.push_back(Job::Barrier { done: tx });
            self.shared.idle.notify_all();
        }
        match timeout {
            None => rx.recv().map(|_| true).unwrap_or(false),
            Some(timeout) => matches!(rx.recv_timeout(timeout), Ok(Ok(()))),
        }
    }

    /// `deleteDiagnosticHealth`'s synchronous first half: empty the database and reserve the
    /// removal's place in the queue, exactly as the TS function does before its first `await`.
    /// The returned handle waits for the file to be gone.
    pub fn begin_delete(&self) -> HealthDelete {
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let mut state = lock(&self.shared.state);
            state.database = empty_database();
            state.dirty = false;
            let target = state.target.clone();
            state.jobs.push_back(Job::Delete { target, done: tx });
            self.shared.idle.notify_all();
        }
        HealthDelete { receiver: rx, shared: Arc::clone(&self.shared) }
    }

    /// `deleteDiagnosticHealth`: begin the deletion, then wait for it. A failure is reported and
    /// does not poison the queue.
    pub fn delete(&self) -> Result<(), HealthError> {
        self.begin_delete().wait()
    }
}

/// The removal [`DiagnosticHealth::begin_delete`] reserved.
pub struct HealthDelete {
    receiver: std::sync::mpsc::Receiver<Result<(), HealthError>>,
    shared: Arc<Shared>,
}

impl HealthDelete {
    /// Wait for the removal; an error also marks persistence failed.
    pub fn wait(self) -> Result<(), HealthError> {
        let result =
            self.receiver.recv().unwrap_or_else(|_| Err(HealthError(std::io::Error::other("health queue died"))));
        if result.is_err() {
            lock(&self.shared.state).persistence_failed = true;
        }
        result
    }
}

fn increment_count(count: &mut Object, key: &str) {
    let value = count.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    count.insert(key, Value::from(if value >= MAX_SAFE_INTEGER { value as i64 } else { (value + 1.0) as i64 }));
}

fn snapshot_bytes(database: &Value) -> Vec<u8> {
    let normalized = normalize_diagnostic_health(database);
    let mut text = aiden_json::to_string_pretty(&normalized);
    text.push('\n');
    text.into_bytes()
}

/// The stored count, created (and kept sorted) when the day or area is new.
fn take_count(state: &mut State, date: &str, area: Area) -> Object {
    let mut days = state.database.get("days").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut day_index = days.iter().position(|day| day.get("date").and_then(Value::as_str) == Some(date));
    if day_index.is_none() {
        let mut day = Object::new();
        day.insert("date", Value::from(date));
        day.insert("counts", Value::Array(Vec::new()));
        days.push(Value::Object(day));
        sort_by_key(&mut days, "date");
        if days.len() > MAX_DIAGNOSTIC_HEALTH_DAYS {
            days.drain(..days.len() - MAX_DIAGNOSTIC_HEALTH_DAYS);
        }
        day_index = days.iter().position(|day| day.get("date").and_then(Value::as_str) == Some(date));
    }
    let Some(day_index) = day_index else {
        // The ninety-day cap dropped a day this late event belongs to.
        state.database = database_with(days);
        return Object::new();
    };
    let mut counts =
        days.get(day_index).and_then(|day| day.get("counts")).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut index = counts.iter().position(|count| count.get("area").and_then(Value::as_str) == Some(area.as_str()));
    if index.is_none() {
        counts.push(empty_count(area));
        sort_by_key(&mut counts, "area");
        index = counts.iter().position(|count| count.get("area").and_then(Value::as_str) == Some(area.as_str()));
    }
    let Some(index) = index else {
        state.database = database_with(days);
        return Object::new();
    };
    let count = counts.get(index).and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(day) = days.get_mut(day_index).and_then(Value::as_object_mut) {
        day.insert("counts", Value::Array(counts));
    }
    state.database = database_with(days);
    count
}

fn store_count(state: &mut State, date: &str, area: Area, count: Object) {
    let mut days = state.database.get("days").and_then(Value::as_array).cloned().unwrap_or_default();
    let Some(day_index) = days.iter().position(|day| day.get("date").and_then(Value::as_str) == Some(date)) else {
        return;
    };
    let counts =
        days.get(day_index).and_then(|day| day.get("counts")).and_then(Value::as_array).cloned().unwrap_or_default();
    let Some(index) = counts.iter().position(|item| item.get("area").and_then(Value::as_str) == Some(area.as_str()))
    else {
        return;
    };
    store_counts(&mut days, day_index, index, Value::Object(count));
    state.database = database_with(days);
}

fn store_counts(days: &mut [Value], day_index: usize, count_index: usize, value: Value) {
    let Some(day) = days.get_mut(day_index).and_then(Value::as_object_mut) else { return };
    let Some(counts) = day.get_mut("counts").and_then(Value::as_array_mut) else { return };
    if let Some(slot) = counts.get_mut(count_index) {
        *slot = value;
    }
}

fn database_with(days: Vec<Value>) -> Value {
    let mut database = Object::new();
    database.insert("version", Value::from(DIAGNOSTIC_HEALTH_VERSION));
    database.insert("days", Value::Array(days));
    Value::Object(database)
}

fn mark_dirty(state: &mut State) {
    state.dirty = true;
    state.due_ms = state.clock.now_ms().saturating_add(PERSIST_DELAY_MS);
}

fn spawn_worker(shared: &Arc<Shared>) -> Option<JoinHandle<()>> {
    let worker = Arc::clone(shared);
    std::thread::Builder::new().name("aiden-health".to_owned()).spawn(move || worker_loop(worker)).ok()
}

fn worker_loop(shared: Arc<Shared>) {
    loop {
        let job = {
            let mut state = lock(&shared.state);
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(job) = state.jobs.pop_front() {
                    break Some(job);
                }
                if state.target.is_some() && state.dirty {
                    let now = state.clock.now_ms();
                    if now >= state.due_ms {
                        let snapshot = snapshot_bytes(&state.database);
                        state.dirty = false;
                        break Some(Job::Write { snapshot, done: None });
                    }
                    let wait = u64::try_from(state.due_ms.saturating_sub(now)).unwrap_or(u64::MAX);
                    state = shared
                        .idle
                        .wait_timeout(state, Duration::from_millis(wait.max(1)))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                    continue;
                }
                state = shared.idle.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let Some(job) = job else { return };
        match job {
            Job::Write { snapshot, done } => {
                let target = lock(&shared.state).target.clone();
                let outcome = match target {
                    Some(target) => publish(&shared, &target, &snapshot),
                    None => Ok(()),
                };
                match outcome {
                    Ok(()) => {
                        if let Some(done) = done {
                            drop(done.send(Ok(())));
                        }
                    }
                    Err(error) => {
                        {
                            let mut state = lock(&shared.state);
                            state.persistence_failed = true;
                            state.target = None;
                        }
                        if let Some(done) = done {
                            drop(done.send(Err(HealthError(error))));
                        }
                    }
                }
            }
            Job::Delete { target, done } => {
                let outcome = match target {
                    Some(target) => {
                        shared.faults.before_remove(&target).and_then(|()| match std::fs::remove_file(&target) {
                            Ok(()) => Ok(()),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                            Err(error) => Err(error),
                        })
                    }
                    None => Ok(()),
                };
                if outcome.is_err() {
                    lock(&shared.state).persistence_failed = true;
                }
                drop(done.send(outcome.map_err(HealthError)));
            }
            Job::Barrier { done } => drop(done.send(Ok(()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_is_ten_digits_and_a_real_day() {
        assert!(valid_date("2026-08-27"));
        assert!(!valid_date("2026-8-27"));
        assert!(!valid_date("2026-13-01"));
        assert!(!valid_date("not-a-date"));
    }

    #[test]
    fn normalization_drops_unknown_content_and_keeps_ninety_days() {
        let mut days = Vec::new();
        for index in 0..100 {
            days.push(aiden_json::json!({
                "date": format!("2026-{:02}-{:02}", (index % 12) + 1, (index % 28) + 1),
                "counts": [
                    { "area": "renderer", "failed": 1, "privateMessage": "must disappear" },
                    { "area": "not-an-area", "failed": 100 }
                ],
            }));
        }
        let normalized = normalize_diagnostic_health(&aiden_json::json!({
            "version": 1,
            "privatePrompt": "must disappear",
            "days": days,
        }));
        assert!(normalized.get("days").and_then(Value::as_array).is_some_and(|days| days.len() <= 90));
        let text = aiden_json::to_string(&normalized);
        assert!(!text.contains("private"), "{text}");
        assert!(!text.contains("not-an-area"), "{text}");
    }
}
