//! `DataStore<T>`: a direct port of `main/services/data-store.ts`.
//!
//! A JSON document rooted in a caller-chosen directory with a load-once cache, a FIFO mutation
//! queue, rescue copies of unreadable files, protected publication (held and predecessor files)
//! that never overwrites an external edit, and reload on demand by content comparison.
//!
//! Recovery files keep the exact TS names (`.<file>.<sha256|absent>.<uuid v4>.held` /
//! `.previous`, `<file>.invalid-<iso>-<8 hex>`, `<file>.conflict-<uuid>`) so whichever app starts
//! next cleans up after the other.
//!
//! Concurrency: writers (`save`, `update`, `reload`) run one at a time through a
//! [`SerialQueue`]. `load` does not join the queue (as in TS); a separate load gate makes one
//! thread read the file while the others wait for its result. The state lock is never held
//! while a hook or a mutation runs, so hooks may call [`DataStore::load`].

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_json::Value;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::durable::{SyncPolicy, sync_path};
use crate::error::StoreError;
use crate::queue::SerialQueue;
use crate::read::{decode_utf8, read_regular_file};
use crate::sha256::sha256_hex;

/// `isDataStoreRecoveryFile`: the complete destination basename plus the fixed recovery suffix.
pub fn is_data_store_recovery_file(name: &str, destination: &Path) -> bool {
    let base = destination.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let prefix = format!(".{base}.");
    let Some(rest) = name.strip_prefix(&prefix) else { return false };
    let (hash, rest) = match rest.split_once('.') {
        Some(split) => split,
        None => return false,
    };
    let hash_ok = hash == "absent"
        || (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    if !hash_ok {
        return false;
    }
    let (uuid, suffix) = match rest.rsplit_once('.') {
        Some(split) => split,
        None => return false,
    };
    (suffix == "held" || suffix == "previous") && is_lower_uuid_v4(uuid)
}

/// `[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}`.
pub fn is_lower_uuid_v4(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    let hex = |s: &str| s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    groups.len() == 5
        && [8, 4, 4, 4, 12].iter().zip(&groups).all(|(n, g)| g.len() == *n && hex(g))
        && groups[2].starts_with('4')
        && groups[3].starts_with(['8', '9', 'a', 'b'])
}

/// How many publications in a row may overtake one access check before its error stands.
const MAX_OVERTAKEN_CHECKS: u32 = 64;

/// A hook with no arguments (test seams).
pub type Hook = Arc<dyn Fn() -> Result<(), StoreError> + Send + Sync>;
/// `beforeAccess(ownedPublicationPaths)`.
pub type AccessHook = Arc<dyn Fn(&[PathBuf]) -> Result<(), StoreError> + Send + Sync>;
/// A synchronous authority fence over the previous and next values.
pub type CacheFence<T> = Arc<dyn Fn(Option<&T>, &T) -> Result<(), StoreError> + Send + Sync>;
/// The directory flush that follows every publication.
pub type DirectorySync = Arc<dyn Fn(&Path) -> io::Result<()> + Send + Sync>;
/// `normalize(value)`.
pub type Normalize<T> = Arc<dyn Fn(&Value) -> T + Send + Sync>;
/// A `normalize(value)` that throws: a failure loads the file as corrupt (defaults, and a
/// rescue copy before the next write replaces it), as TS treats a throwing normalizer.
pub type TryNormalize<T> = Arc<dyn Fn(&Value) -> Result<T, StoreError> + Send + Sync>;
/// `isSafe(value)`.
pub type IsSafe = Arc<dyn Fn(&Value) -> bool + Send + Sync>;

/// `DataStoreOptions<T>`, field for field. Construct with `..Default::default()`.
pub struct DataStoreOptions<T> {
    /// Validate dedicated storage before reads and writes; a failure never becomes defaults.
    pub before_access: Option<AccessHook>,
    /// Refuse reads (and writes) larger than this many bytes.
    pub max_bytes: Option<u64>,
    /// POSIX mode of every staged replacement.
    pub file_mode: Option<u32>,
    /// Single-line JSON instead of 2-space indentation.
    pub compact: bool,
    /// Keep an unreadable file aside before replacing it (default true).
    pub preserve_corrupt_file: bool,
    /// Normalize valid JSON whose shape does not match `T`.
    pub normalize: Option<Normalize<T>>,
    /// A normalizer that can throw; takes precedence over `normalize`.
    pub try_normalize: Option<TryNormalize<T>>,
    /// Whether valid JSON is safe to persist after normalization.
    pub is_safe: Option<IsSafe>,
    /// Re-read the file at the start of every mutation.
    pub reload_before_write: bool,
    /// Refuse to replace unparseable JSON.
    pub reject_corrupt_write: bool,
    /// Refuse to replace valid-but-unsafe JSON.
    pub reject_unsafe_write: bool,
    /// Abort a save based on a stale snapshot (protected publication).
    pub reject_external_changes: bool,
    /// Test seam: after the destination is held, before publication.
    pub before_protected_publish: Option<Hook>,
    /// Test seam: immediately before the destination is held.
    pub before_protected_hold: Option<Hook>,
    /// Test seam: after a protected publication.
    pub after_protected_publish: Option<Hook>,
    /// Test seam: between a disk read and its commit to the cache.
    pub before_load_commit: Option<Hook>,
    /// Test seam replacing the directory flush after each publication.
    pub sync_directory: Option<DirectorySync>,
    /// Fence before an externally reloaded value replaces the cache.
    pub before_external_cache_commit: Option<CacheFence<T>>,
    /// Fence before an app write is published.
    pub before_write_publish: Option<CacheFence<T>>,
    /// Fence after an app write is published.
    pub after_write_publish: Option<CacheFence<T>>,
    /// Clock for rescue-copy names.
    pub clock: Arc<dyn Clock>,
    /// Ids for staging, held and rescue names.
    pub ids: Arc<dyn IdSource>,
}

impl<T> Default for DataStoreOptions<T> {
    fn default() -> Self {
        Self {
            before_access: None,
            max_bytes: None,
            file_mode: None,
            compact: false,
            preserve_corrupt_file: true,
            normalize: None,
            try_normalize: None,
            is_safe: None,
            reload_before_write: false,
            reject_corrupt_write: false,
            reject_unsafe_write: false,
            reject_external_changes: false,
            before_protected_publish: None,
            before_protected_hold: None,
            after_protected_publish: None,
            before_load_commit: None,
            sync_directory: None,
            before_external_cache_commit: None,
            before_write_publish: None,
            after_write_publish: None,
            clock: Arc::new(SystemClock::new()),
            ids: Arc::new(RandomIds),
        }
    }
}

/// `DataStorePublicationReceipt.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicationState {
    /// Nothing reached the filesystem.
    NotPublished,
    /// The publish syscall was entered; treat the outcome as unknown.
    Uncertain,
    /// The new document is canonical.
    Published,
}

/// A fresh per-update receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicationReceipt {
    /// Where the publication got to.
    pub state: PublicationState,
}

impl Default for PublicationReceipt {
    fn default() -> Self {
        Self { state: PublicationState::NotPublished }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Snapshot {
    /// Never loaded (`undefined`), or unreadable bytes.
    Unknown,
    /// The file was absent (`null`).
    Absent,
    /// The exact bytes observed.
    Bytes(Vec<u8>),
}

struct State<T> {
    cache: Option<Arc<T>>,
    file_path: Option<PathBuf>,
    disk_snapshot: Snapshot,
    corrupt: bool,
    unsafe_: bool,
    live_held: HashSet<PathBuf>,
    owned: Vec<PathBuf>,
    /// How often this store began to own paths, so a check that failed can tell whether one of its
    /// own publications began meanwhile.
    publications: u64,
    external_reload_previous: Option<Option<Arc<T>>>,
}

/// Root resolver: the directory holding the file.
pub type RootResolver = Arc<dyn Fn() -> PathBuf + Send + Sync>;

/// A JSON document store (`DataStore<T>`).
pub struct DataStore<T> {
    filename: String,
    default_value: T,
    root: RootResolver,
    options: DataStoreOptions<T>,
    queue: SerialQueue,
    load_gate: Mutex<()>,
    state: Mutex<State<T>>,
}

fn lock<S>(m: &Mutex<S>) -> MutexGuard<'_, S> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// JSON text of a serializable value with `JSON.stringify` semantics.
pub fn json_text<T: Serialize>(value: &T, compact: bool) -> Result<String, StoreError> {
    let value = aiden_json::to_value(value).map_err(|e| StoreError::other(e.to_string()))?;
    Ok(if compact { aiden_json::to_string(&value) } else { aiden_json::to_string_pretty(&value) })
}

fn json_value<T: Serialize>(value: &T) -> Result<Value, StoreError> {
    aiden_json::to_value(value).map_err(|e| StoreError::other(e.to_string()))
}

impl<T> DataStore<T>
where
    T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
{
    /// `new DataStore(filename, defaultValue, rootResolver, options)`.
    pub fn new(
        filename: impl Into<String>,
        default_value: T,
        root: RootResolver,
        options: DataStoreOptions<T>,
    ) -> Self {
        Self {
            filename: filename.into(),
            default_value,
            root,
            options,
            queue: SerialQueue::new(),
            load_gate: Mutex::new(()),
            state: Mutex::new(State {
                cache: None,
                file_path: None,
                disk_snapshot: Snapshot::Unknown,
                corrupt: false,
                unsafe_: false,
                live_held: HashSet::new(),
                owned: Vec::new(),
                publications: 0,
                external_reload_previous: None,
            }),
        }
    }

    /// A store rooted at a fixed directory.
    pub fn at(
        filename: impl Into<String>,
        default_value: T,
        root: impl Into<PathBuf>,
        options: DataStoreOptions<T>,
    ) -> Self {
        let root = root.into();
        Self::new(filename, default_value, Arc::new(move || root.clone()), options)
    }

    fn file_path(&self) -> Result<PathBuf, StoreError> {
        if let Some(path) = lock(&self.state).file_path.clone() {
            return Ok(path);
        }
        let root = (self.root)();
        fs::create_dir_all(&root).map_err(|e| StoreError::io(&e, "mkdir", &root))?;
        let path = root.join(&self.filename);
        lock(&self.state).file_path = Some(path.clone());
        Ok(path)
    }

    /// Absolute path of the backing file.
    pub fn path(&self) -> Result<PathBuf, StoreError> {
        self.file_path()
    }

    /// Runs the access hook, as every load and write does; a caller that is about to use this
    /// store's folder itself (TS `protectPortable()`) runs it too. TS hands it the store's live array of
    /// owned paths; here another thread may publish after the paths were read, and its link would
    /// look foreign. So a check that a new publication overtook runs again.
    ///
    /// # Errors
    /// The hook's error.
    pub fn before_access(&self) -> Result<(), StoreError> {
        let Some(hook) = &self.options.before_access else { return Ok(()) };
        let mut overtaken = 0;
        loop {
            let (owned, publications) = {
                let state = lock(&self.state);
                (state.owned.clone(), state.publications)
            };
            let Err(error) = hook(&owned) else { return Ok(()) };
            overtaken += 1;
            if overtaken > MAX_OVERTAKEN_CHECKS || lock(&self.state).publications == publications {
                return Err(error);
            }
        }
    }

    fn sync_directory(&self, directory: &Path) -> Result<(), StoreError> {
        match &self.options.sync_directory {
            Some(sync) => sync(directory)?,
            None => sync_path(directory, SyncPolicy::Full)?,
        }
        Ok(())
    }

    /// `load()`: the cached value, reading the file once.
    pub fn load(&self) -> Result<T, StoreError> {
        self.load_shared().map(|cache| T::clone(&cache))
    }

    /// [`DataStore::load`] without the deep copy, for readers that only look: the same access hook
    /// and the same cache entry. Every commit (write, reload) replaces the entry, so a document a
    /// caller holds never changes under it and the next call returns the new one.
    pub fn load_shared(&self) -> Result<Arc<T>, StoreError> {
        self.before_access()?;
        if let Some(cache) = lock(&self.state).cache.clone() {
            return Ok(cache);
        }
        let _gate = lock(&self.load_gate);
        self.load_gated()
    }

    /// The load body; the caller holds the load gate.
    fn load_gated(&self) -> Result<Arc<T>, StoreError> {
        if let Some(cache) = lock(&self.state).cache.clone() {
            return Ok(cache);
        }
        let mut bytes_seen: Option<Vec<u8>> = None;
        let mut file_path: Option<PathBuf> = None;
        let attempt = (|| -> Result<(Vec<u8>, Value), StoreError> {
            let path = self.file_path()?;
            file_path = Some(path.clone());
            self.recover_held_files(&path)?;
            let bytes = read_regular_file(&path, self.options.max_bytes, None)?;
            bytes_seen = Some(bytes.clone());
            let text = decode_utf8(&bytes)?;
            let parsed = aiden_json::parse(text).map_err(|e| StoreError::other(e.to_string()))?;
            Ok((bytes, parsed))
        })();
        match attempt {
            Ok((bytes, parsed)) => {
                lock(&self.state).disk_snapshot = Snapshot::Bytes(bytes);
                let committed = (|| -> Result<Arc<T>, StoreError> {
                    if let Some(hook) = &self.options.before_load_commit {
                        hook()?;
                    }
                    let unsafe_ = self.options.is_safe.as_ref().is_some_and(|is_safe| !is_safe(&parsed));
                    let (next, shape_unsafe) = match (&self.options.try_normalize, &self.options.normalize) {
                        (Some(try_normalize), _) => (try_normalize(&parsed)?, false),
                        (None, Some(normalize)) => (normalize(&parsed), false),
                        (None, None) => match aiden_json::from_value_ref::<T>(&parsed) {
                            Ok(value) => (value, false),
                            // TS would cache the raw value under a type cast; Rust cannot, so a
                            // wrong-shaped document without a normalizer reads as defaults and is
                            // write-protected like an unsafe one.
                            Err(_) => (self.default_value.clone(), true),
                        },
                    };
                    let previous = lock(&self.state).external_reload_previous.clone();
                    if let (Some(previous), Some(fence)) = (previous, &self.options.before_external_cache_commit) {
                        fence(previous.as_deref(), &next)?;
                    }
                    let next = Arc::new(next);
                    let mut state = lock(&self.state);
                    state.unsafe_ = unsafe_ || shape_unsafe;
                    state.cache = Some(Arc::clone(&next));
                    state.corrupt = false;
                    Ok(next)
                })();
                match committed {
                    Ok(value) => Ok(value),
                    Err(_) => self.load_failed(file_path.as_deref(), bytes_seen, None),
                }
            }
            Err(error) => self.load_failed(file_path.as_deref(), bytes_seen, Some(&error)),
        }
    }

    fn load_failed(
        &self,
        file_path: Option<&Path>,
        bytes: Option<Vec<u8>>,
        error: Option<&StoreError>,
    ) -> Result<Arc<T>, StoreError> {
        // A missing file is the first-run path. A file that exists but will not parse is the
        // user's data, and a later write must not be allowed to quietly destroy it. A dangling
        // symlink also reads as ENOENT; it is an existing object and stays write-protected.
        let corrupt = match (error, file_path) {
            (Some(e), Some(path)) if e.is_not_found() => match fs::symlink_metadata(path) {
                Ok(_) => true,
                Err(e) => e.kind() != io::ErrorKind::NotFound,
            },
            _ => true,
        };
        let next = self.default_value.clone();
        let previous = lock(&self.state).external_reload_previous.clone();
        if let (Some(previous), Some(fence)) = (previous, &self.options.before_external_cache_commit) {
            fence(previous.as_deref(), &next)?;
        }
        let next = Arc::new(next);
        let mut state = lock(&self.state);
        state.disk_snapshot = if corrupt { bytes.map_or(Snapshot::Unknown, Snapshot::Bytes) } else { Snapshot::Absent };
        state.unsafe_ = false;
        state.cache = Some(Arc::clone(&next));
        state.corrupt = corrupt;
        Ok(next)
    }

    /// Whether the cached value came from an unparseable or unreadable file.
    pub fn loaded_from_corrupt_file(&self) -> Result<bool, StoreError> {
        self.load()?;
        Ok(lock(&self.state).corrupt)
    }

    /// Whether valid JSON was unsafe and only normalized for reads.
    pub fn loaded_from_unsafe_file(&self) -> Result<bool, StoreError> {
        self.load()?;
        Ok(lock(&self.state).unsafe_)
    }

    /// The exact bytes of the cached load, or `None` when the file was absent.
    pub fn loaded_disk_contents(&self) -> Result<Option<Vec<u8>>, StoreError> {
        self.load()?;
        Ok(match &lock(&self.state).disk_snapshot {
            Snapshot::Bytes(bytes) => Some(bytes.clone()),
            _ => None,
        })
    }

    fn rescue_name(&self, destination: &Path) -> PathBuf {
        let stamp = crate::time::iso_string(self.options.clock.now_ms()).replace([':', '.'], "-");
        let uuid = self.options.ids.uuid();
        let short: String = uuid.chars().take(8).collect();
        PathBuf::from(format!("{}.invalid-{stamp}-{short}", destination.display()))
    }

    /// Park an unparseable or unreadable file beside itself: hard link, else exclusive copy, else
    /// rename. When the destination still exists and none worked, fail closed.
    fn preserve_corrupt(&self, destination: &Path) -> Result<(), StoreError> {
        let rescue = self.rescue_name(destination);
        let info = match fs::symlink_metadata(destination) {
            Ok(info) => info,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(StoreError::io(&e, "lstat", destination)),
        };
        if info.is_dir() {
            return Ok(());
        }
        let mut attempts: Vec<Box<dyn Fn() -> io::Result<()>>> = Vec::new();
        if !info.file_type().is_symlink() {
            attempts.push(Box::new(|| fs::hard_link(destination, &rescue)));
        }
        if info.is_file() {
            attempts.push(Box::new(|| {
                let mut source = fs::File::open(destination)?;
                let mut out = OpenOptions::new().write(true).create_new(true).open(&rescue)?;
                io::copy(&mut source, &mut out)?;
                out.set_permissions(source.metadata()?.permissions())
            }));
        }
        attempts.push(Box::new(|| fs::rename(destination, &rescue)));
        for attempt in attempts {
            if attempt().is_ok() {
                self.sync_directory(&crate::durable::parent_of(destination)).ok();
                return Ok(());
            }
            fs::remove_file(&rescue).ok();
        }
        Err(StoreError::CorruptWrite)
    }

    fn conflict_name(&self, destination: &Path) -> PathBuf {
        PathBuf::from(format!("{}.conflict-{}", destination.display(), self.options.ids.uuid()))
    }

    fn restore_held_file(&self, held: &Path, destination: &Path, preserve_conflict: bool) -> Result<(), StoreError> {
        let mut added: Vec<PathBuf> = Vec::new();
        let attempt = (|| -> Result<bool, StoreError> {
            let info = fs::symlink_metadata(held).map_err(|e| StoreError::io(&e, "lstat", held))?;
            if info.file_type().is_symlink() {
                let target = fs::read_link(held).map_err(|e| StoreError::io(&e, "readlink", held))?;
                std::os::unix::fs::symlink(target, destination)
                    .map_err(|e| StoreError::io(&e, "symlink", destination))?;
            } else if info.is_dir() {
                copy_tree_exclusive(held, destination).map_err(|e| StoreError::io(&e, "cp", destination))?;
            } else {
                {
                    let mut state = lock(&self.state);
                    state.publications += 1;
                    for candidate in [destination, held] {
                        if !state.owned.iter().any(|p| p == candidate) {
                            state.owned.push(candidate.to_path_buf());
                            added.push(candidate.to_path_buf());
                        }
                    }
                }
                fs::hard_link(held, destination).map_err(|e| StoreError::io(&e, "link", destination))?;
            }
            Ok(info.is_dir())
        })();
        let result = match attempt {
            Ok(is_dir) => {
                let removed = if is_dir { fs::remove_dir_all(held) } else { fs::remove_file(held) };
                match removed {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(StoreError::io(&e, "rm", held)),
                }
            }
            Err(error) => {
                if fs::symlink_metadata(destination).is_err() {
                    Err(error)
                } else if preserve_conflict {
                    let conflict = self.conflict_name(destination);
                    fs::rename(held, &conflict).map_err(|e| StoreError::io(&e, "rename", held))
                } else {
                    remove_any(held);
                    Ok(())
                }
            }
        };
        let mut state = lock(&self.state);
        state.owned.retain(|p| !added.contains(p));
        result
    }

    fn recover_held_files(&self, destination: &Path) -> Result<(), StoreError> {
        let directory = crate::durable::parent_of(destination);
        let base = destination.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let prefix = format!(".{base}.");
        let mut names: Vec<String> = match fs::read_dir(&directory) {
            Ok(entries) => entries
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| is_data_store_recovery_file(name, destination))
                .collect(),
            Err(_) => return Ok(()),
        };
        names.sort();
        for name in names {
            let held = directory.join(&name);
            if lock(&self.state).live_held.contains(&held) {
                continue;
            }
            let predecessor = name.ends_with(".previous");
            let Ok(info) = fs::symlink_metadata(&held) else { continue };
            let regular = info.is_file() && !info.file_type().is_symlink();
            if !predecessor {
                let destination_exists = match fs::symlink_metadata(destination) {
                    Ok(_) => true,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                    Err(e) => return Err(StoreError::io(&e, "lstat", destination)),
                };
                if !destination_exists || !regular {
                    self.restore_held_file(&held, destination, true)?;
                    self.sync_directory(&directory)?;
                    continue;
                }
            }
            if !regular {
                continue;
            }
            let suffix = if predecessor { ".previous" } else { ".held" };
            let encoded =
                name[prefix.len()..name.len() - suffix.len()].split('.').next().unwrap_or_default().to_owned();
            let outcome = (|| -> Result<(), StoreError> {
                let contents = read_regular_file(&held, self.options.max_bytes, None)?;
                let is_hash =
                    encoded.len() == 64 && encoded.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
                if is_hash && sha256_hex(&contents) == encoded {
                    fs::remove_file(&held)?;
                } else {
                    fs::rename(&held, self.conflict_name(destination))?;
                }
                self.sync_directory(&directory)
            })();
            // Leave an unreadable recovery candidate untouched for manual review.
            outcome.ok();
        }
        Ok(())
    }

    fn publish_protected(
        &self,
        staged: &Path,
        destination: &Path,
        is_current: &dyn Fn() -> bool,
        on_published: &dyn Fn(),
        mut receipt: Option<&mut PublicationReceipt>,
    ) -> Result<(), StoreError> {
        let snapshot = lock(&self.state).disk_snapshot.clone();
        let expected = match &snapshot {
            Snapshot::Unknown => return Err(StoreError::NotLoaded),
            Snapshot::Absent => None,
            Snapshot::Bytes(bytes) => Some(bytes.clone()),
        };
        let had_previous = expected.is_some();
        let expected_hash = expected.as_deref().map_or_else(|| "absent".to_owned(), sha256_hex);
        let base = destination.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let directory = crate::durable::parent_of(destination);
        let held = directory.join(format!(".{base}.{expected_hash}.{}.held", self.options.ids.uuid()));
        lock(&self.state).live_held.insert(held.clone());
        let mut held_matches = false;
        let mut destination_published = false;
        let mut destination_held = false;
        if had_previous {
            let hold = (|| -> Result<(), StoreError> {
                if let Some(hook) = &self.options.before_protected_hold {
                    hook()?;
                }
                fs::rename(destination, &held).map_err(|e| StoreError::io(&e, "rename", destination))
            })();
            match hold {
                Ok(()) => destination_held = true,
                Err(error) => {
                    lock(&self.state).live_held.remove(&held);
                    if error.is_not_found() {
                        return Err(StoreError::ExternalChange);
                    }
                    return Err(error);
                }
            }
        }
        let body = (|| -> Result<(), StoreError> {
            if let Some(expected) = &expected {
                let held_bytes =
                    read_regular_file(&held, self.options.max_bytes, None).map_err(|_| StoreError::ExternalChange)?;
                held_matches = held_bytes == *expected;
                if !held_matches {
                    return Err(StoreError::ExternalChange);
                }
            }
            if let Some(hook) = &self.options.before_protected_publish {
                hook()?;
            }
            if !is_current() {
                return Err(StoreError::NotCurrent);
            }
            if let Some(expected) = &expected {
                let again = read_regular_file(&held, self.options.max_bytes, None).ok();
                if again.as_deref() != Some(expected.as_slice()) {
                    held_matches = false;
                    lock(&self.state).live_held.remove(&held);
                    destination_held = false;
                    self.restore_held_file(&held, destination, true)?;
                    return Err(StoreError::ExternalChange);
                }
            }
            if !is_current() {
                return Err(StoreError::NotCurrent);
            }
            if let Some(r) = receipt.as_deref_mut() {
                r.state = PublicationState::Uncertain;
            }
            fs::hard_link(staged, destination).map_err(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    StoreError::ExternalChange
                } else {
                    StoreError::io(&e, "link", destination)
                }
            })?;
            if let Some(r) = receipt.as_deref_mut() {
                r.state = PublicationState::Published;
            }
            destination_published = true;
            on_published();
            self.sync_directory(&directory)?;
            if let Some(hook) = &self.options.after_protected_publish {
                hook()?;
            }
            Ok(())
        })();
        if had_previous {
            if destination_held && !destination_published {
                lock(&self.state).live_held.remove(&held);
                if self.restore_held_file(&held, destination, true).is_ok() {
                    self.sync_directory(&directory).ok();
                }
            } else if held_matches && destination_published {
                let previous =
                    PathBuf::from(format!("{}.previous", held.display().to_string().trim_end_matches(".held")));
                if fs::rename(&held, &previous).is_ok() {
                    let mut state = lock(&self.state);
                    state.live_held.remove(&held);
                    state.live_held.insert(previous);
                    drop(state);
                    self.sync_directory(&directory).ok();
                }
            }
        }
        body
    }

    fn write_now(
        &self,
        data: &T,
        is_current: &dyn Fn() -> bool,
        mut receipt: Option<&mut PublicationReceipt>,
    ) -> Result<(), StoreError> {
        if !is_current() {
            return Err(StoreError::NotCurrent);
        }
        let as_value = json_value(data)?;
        if let Some(is_safe) = &self.options.is_safe
            && !is_safe(&as_value)
        {
            return Err(StoreError::UnsafeWrite);
        }
        let mut serialized = if self.options.compact {
            aiden_json::to_string(&as_value)
        } else {
            aiden_json::to_string_pretty(&as_value)
        };
        serialized.push('\n');
        if let Some(max) = self.options.max_bytes
            && serialized.len() as u64 > max
        {
            return Err(StoreError::UnsafeWrite);
        }
        self.before_access()?;
        let destination = self.file_path()?;
        if self.options.preserve_corrupt_file {
            if lock(&self.state).cache.is_none() {
                self.load()?;
            }
            if lock(&self.state).corrupt {
                self.preserve_corrupt(&destination)?;
            }
        }
        let base = destination.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let directory = crate::durable::parent_of(&destination);
        let staged = directory.join(format!(".{base}.{}.tmp", self.options.ids.uuid()));
        {
            let mut state = lock(&self.state);
            state.owned = vec![destination.clone(), staged.clone()];
            state.publications += 1;
        }
        let result = (|| -> Result<(), StoreError> {
            {
                let mut options = OpenOptions::new();
                options.write(true).create(true).truncate(true);
                if let Some(mode) = self.options.file_mode {
                    options.mode(mode);
                }
                let mut file = options.open(&staged).map_err(|e| StoreError::io(&e, "open", &staged))?;
                file.write_all(serialized.as_bytes())?;
            }
            sync_path(&staged, SyncPolicy::Full)?;
            if !is_current() {
                return Err(StoreError::NotCurrent);
            }
            let has_hooks = self.options.before_write_publish.is_some() || self.options.after_write_publish.is_some();
            let previous = if has_hooks { lock(&self.state).cache.clone() } else { None };
            if let Some(fence) = &self.options.before_write_publish {
                fence(previous.as_deref(), data)?;
            }
            let commit = || {
                let mut state = lock(&self.state);
                state.cache = Some(Arc::new(data.clone()));
                state.disk_snapshot = Snapshot::Bytes(serialized.as_bytes().to_vec());
                state.corrupt = false;
                state.unsafe_ = false;
            };
            if self.options.reject_external_changes {
                self.publish_protected(&staged, &destination, is_current, &commit, receipt.as_deref_mut())?;
            } else {
                if !is_current() {
                    return Err(StoreError::NotCurrent);
                }
                if let Some(r) = receipt.as_deref_mut() {
                    r.state = PublicationState::Uncertain;
                }
                fs::rename(&staged, &destination).map_err(|e| StoreError::io(&e, "rename", &destination))?;
                if let Some(r) = receipt.as_deref_mut() {
                    r.state = PublicationState::Published;
                }
                commit();
                self.sync_directory(&directory)?;
            }
            if let Some(fence) = &self.options.after_write_publish {
                fence(previous.as_deref(), data)?;
            }
            Ok(())
        })();
        fs::remove_file(&staged).ok();
        lock(&self.state).owned.clear();
        result
    }

    fn write_guards(&self) -> Result<(), StoreError> {
        let state = lock(&self.state);
        if self.options.reject_corrupt_write && state.corrupt {
            return Err(StoreError::CorruptWrite);
        }
        if self.options.reject_unsafe_write && state.unsafe_ {
            return Err(StoreError::UnsafeWrite);
        }
        Ok(())
    }

    /// `save(data, isCurrent)`: replace the whole document.
    pub fn save(&self, data: T, is_current: &dyn Fn() -> bool) -> Result<(), StoreError> {
        self.queue.run(|| {
            let had_cache = lock(&self.state).cache.is_some();
            let changed = if self.options.reload_before_write { self.reload_now()? } else { false };
            self.write_guards()?;
            if self.options.reject_external_changes {
                let snapshot_present = lock(&self.state).disk_snapshot != Snapshot::Absent;
                if (had_cache && changed) || (!had_cache && snapshot_present) {
                    return Err(StoreError::ExternalChange);
                }
            }
            self.write_now(&data, is_current, None)
        })
    }

    /// `update(mutation, isCurrent, receipt)`: a fresh read-modify-write transaction serialized
    /// with every other writer.
    pub fn update<R>(
        &self,
        mutation: impl FnOnce(&mut T) -> Result<R, StoreError>,
        is_current: &dyn Fn() -> bool,
        mut receipt: Option<&mut PublicationReceipt>,
    ) -> Result<R, StoreError> {
        if let Some(r) = receipt.as_deref_mut() {
            r.state = PublicationState::NotPublished;
        }
        self.queue.run(|| {
            if !is_current() {
                return Err(StoreError::NotCurrent);
            }
            if self.options.reload_before_write {
                self.reload_now()?;
            }
            self.write_guards()?;
            let mut draft = self.load()?;
            let result = mutation(&mut draft)?;
            self.write_now(&draft, is_current, receipt)?;
            Ok(result)
        })
    }

    /// [`DataStore::update`] with an always-current writer and no receipt.
    pub fn mutate<R>(&self, mutation: impl FnOnce(&mut T) -> Result<R, StoreError>) -> Result<R, StoreError> {
        self.update(mutation, &|| true, None)
    }

    /// `reload()`: re-read the file and report whether the parsed contents changed (content
    /// comparison, never mtime or size).
    pub fn reload(&self) -> Result<bool, StoreError> {
        self.queue.run(|| self.reload_now())
    }

    fn reload_now(&self) -> Result<bool, StoreError> {
        let _gate = lock(&self.load_gate);
        let previous = lock(&self.state).cache.take();
        let before = match &previous {
            Some(value) => Some(json_text(value.as_ref(), true)?),
            None => None,
        };
        lock(&self.state).external_reload_previous = Some(previous);
        let outcome = (|| -> Result<bool, StoreError> {
            self.before_access()?;
            let next = self.load_gated()?;
            Ok(before.as_deref() != Some(json_text(next.as_ref(), true)?.as_str()))
        })();
        lock(&self.state).external_reload_previous = None;
        outcome
    }

    /// Calls waiting in the mutation queue (test seam for arrival-order checks).
    pub fn queued_writers(&self) -> u64 {
        self.queue.waiting()
    }
}

fn remove_any(path: &Path) {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => {
            fs::remove_dir_all(path).ok();
        }
        Ok(_) => {
            fs::remove_file(path).ok();
        }
        Err(_) => {}
    }
}

/// `fs.cp(held, destination, { recursive, errorOnExist, dereference: false, preserveTimestamps })`.
fn copy_tree_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let info = fs::symlink_metadata(from)?;
    if info.file_type().is_symlink() {
        return std::os::unix::fs::symlink(fs::read_link(from)?, to);
    }
    if info.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree_exclusive(&entry.path(), &to.join(entry.file_name()))?;
        }
        fs::set_permissions(to, info.permissions())?;
        return Ok(());
    }
    let mut source = fs::File::open(from)?;
    let mut out = OpenOptions::new().write(true).create_new(true).open(to)?;
    io::copy(&mut source, &mut out)?;
    out.set_permissions(info.permissions())?;
    let times = fs::FileTimes::new().set_modified(info.modified()?).set_accessed(info.accessed()?);
    out.set_times(times)?;
    Ok(())
}
