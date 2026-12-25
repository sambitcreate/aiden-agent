//! Manual-only on-device speech model download, verification, extraction,
//! atomic swap, and leftover cleanup (`main/services/local-speech-downloads.ts`).
//!
//! Downloads are only ever triggered by explicit user action from pinned URLs.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;
use sha2::{Digest, Sha256};

use crate::local_speech::catalog::{
    ArchiveFormat, SPEECH_MODELS, SpeechCapabilities, SpeechModelFamily, SpeechModelSpec,
};

/// Download phase reported in progress events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadPhase {
    /// Streaming bytes over HTTP(S).
    Download,
    /// Computing and verifying SHA-256 digest.
    Verify,
    /// Extracting archive or staging single file.
    Extract,
}

/// Overall download state for a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalModelDownloadStatus {
    /// Actively downloading/verifying/extracting.
    Downloading,
    /// Last attempt failed.
    Failed,
}

/// Snapshot of a model's download state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalModelDownloadState {
    /// Model id.
    pub model_id: String,
    /// Status.
    pub status: LocalModelDownloadStatus,
    /// The phase it is in, or stopped in.
    pub phase: DownloadPhase,
    /// How far it is, or got: download 0-90, verify 90, extract 90-100.
    pub percentage: u8,
    /// Error message when failed.
    pub error: Option<String>,
}

/// A download ends when no bytes arrive for this long.
pub const DEFAULT_STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// A download ends when the server does not answer within this long.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// The longest `tar` may take to unpack a model.
const EXTRACT_TIMEOUT: Duration = Duration::from_secs(300);
/// How often a waiting download looks for a cancel.
const POLL: Duration = Duration::from_millis(50);

const PARTIAL_DIR: &str = ".partial";
const PARTIAL_SUFFIX: &str = ".tar.bz2.part";
const EXTRACTING_SUFFIX: &str = ".extracting";
const REPLACED_INFIX: &str = ".replaced-";

const CANCELLED: &str = "Download cancelled.";
const STALLED: &str = "The download stalled. Press Download to resume.";
const CONNECT_TIMEOUT: &str = "Could not reach the download server. Press Download to try again.";
const WRONG_RANGE: &str = "The download server returned an unexpected range. Press Download to restart.";
const OVERSIZE: &str = "The download is larger than expected and was corrupted. Try again.";
const CORRUPTED: &str = "The download was corrupted. Try again.";
const INTERRUPTED: &str = "The download was interrupted. Press Download to resume.";
const EXTRACT_TIMED_OUT: &str =
    "Unpacking the voice model took too long. Check that the disk has free space and try again.";
const MISSING_FILES: &str = "The downloaded model is missing expected files.";

/// The partial files this process is downloading into, across every manager over the same folder
/// (the desktop makes one per download): one model is never downloaded twice at once, and never
/// deleted while it downloads.
static ACTIVE: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How far a download in `phase` is, as the model manager shows it.
#[must_use]
pub fn download_percentage(phase: DownloadPhase, downloaded: u64, total: u64) -> u8 {
    let of = |share: u64| {
        let total = u128::from(total.max(1));
        let scaled = (u128::from(downloaded) * u128::from(share) * 2 + total) / (total * 2);
        u8::try_from(scaled.min(u128::from(share))).unwrap_or(100)
    };
    match phase {
        DownloadPhase::Download => of(90),
        DownloadPhase::Verify => 90,
        DownloadPhase::Extract => 90 + of(10),
    }
}

/// Owned download specification so both static catalog entries and test fixtures
/// can be managed identically.
#[derive(Clone, Debug)]
pub struct DownloadModelSpec {
    /// Unique path-safe id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Runtime family.
    pub family: SpeechModelFamily,
    /// Pinned archive/file URL.
    pub url: String,
    /// Exact expected byte size.
    pub bytes: u64,
    /// Exact lowercase hex SHA-256 digest.
    pub sha256: String,
    /// Archive or single file.
    pub format: ArchiveFormat,
    /// Required files `(role, relative_path)`.
    pub files: Vec<(String, String)>,
    /// Supported base languages.
    pub languages: Vec<String>,
    /// Model capabilities.
    pub capabilities: SpeechCapabilities,
    /// Accuracy score.
    pub accuracy: f64,
    /// Speed score.
    pub speed: f64,
    /// Whether recommended in the catalog.
    pub recommended: bool,
    /// Quantization label (defaults to `"int8"`).
    pub quant: Option<String>,
    /// True if restricted to specific hosts.
    pub has_host_restriction: bool,
}

impl From<&SpeechModelSpec> for DownloadModelSpec {
    fn from(spec: &SpeechModelSpec) -> Self {
        Self {
            id: spec.id.to_string(),
            name: spec.name.to_string(),
            description: spec.description.to_string(),
            family: spec.family,
            url: spec.archive.url.to_string(),
            bytes: spec.archive.bytes,
            sha256: spec.archive.sha256.to_string(),
            format: spec.archive.format,
            files: spec.files.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect(),
            languages: spec.languages.iter().map(|l| (*l).to_string()).collect(),
            capabilities: spec.capabilities,
            accuracy: spec.accuracy,
            speed: spec.speed,
            recommended: spec.recommended,
            quant: spec.quant.map(str::to_string),
            has_host_restriction: spec.hosts.is_some(),
        }
    }
}

/// Model metadata projected by [`SpeechModelManager::list_models`].
#[derive(Clone, Debug, PartialEq)]
pub struct ListedSpeechModel {
    /// Model id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Engine family.
    pub family: SpeechModelFamily,
    /// Human-readable size label (e.g. `"487 MB"`).
    pub size_label: String,
    /// Quantization label (e.g. `"int8"`, `"Q8_0"`).
    pub quant: String,
    /// Whether all required files exist on disk.
    pub installed: bool,
    /// Whether this model is the recommended badge holder (at most one per list).
    pub recommended: bool,
    /// Supported base languages.
    pub languages: Vec<String>,
    /// Model capabilities.
    pub capabilities: SpeechCapabilities,
    /// Expected archive byte size.
    pub bytes: u64,
}

/// Progress update emitted during a model download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadProgress {
    /// Model id.
    pub model_id: String,
    /// Current phase.
    pub phase: DownloadPhase,
    /// Bytes downloaded so far.
    pub downloaded: u64,
    /// Total expected bytes.
    pub total: u64,
    /// See [`download_percentage`].
    pub percentage: u8,
}

/// Progress callback.
pub type ProgressCallback = Arc<dyn Fn(DownloadProgress) + Send + Sync>;

/// Optional rename hook (defaults to `std::fs::rename`), allowing tests to
/// inject atomic-swap failures cleanly.
pub type RenameFn = Arc<dyn Fn(&Path, &Path) -> io::Result<()> + Send + Sync>;

/// Options for [`SpeechModelManager::new`].
#[derive(Clone)]
pub struct SpeechModelManagerOptions {
    /// Root directory where models and `.partial/` are stored.
    pub root: PathBuf,
    /// Catalog entries to manage. Defaults to the portable catalog (no host-restricted models).
    pub catalog: Option<Vec<DownloadModelSpec>>,
    /// Per-read stall timeout.
    pub stall_timeout: Duration,
    /// How long the server may take to answer.
    pub connect_timeout: Duration,
    /// Optional progress callback.
    pub progress: Option<ProgressCallback>,
    /// Optional rename hook (defaults to `std::fs::rename`).
    pub rename: Option<RenameFn>,
}

impl SpeechModelManagerOptions {
    /// Create options with a root directory and sensible defaults.
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            catalog: None,
            stall_timeout: DEFAULT_STALL_TIMEOUT,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            progress: None,
            rename: None,
        }
    }
}

/// Format a byte count into a decimal megabyte label (e.g. `"487 MB"`).
#[must_use]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn format_size_label(bytes: u64) -> String {
    let mb = ((bytes as f64) / 1_000_000.0).round() as u64;
    format!("{mb} MB")
}

/// Map a raw OS errno to a POSIX error code string where known.
#[must_use]
pub fn errno_code_name(err: &io::Error) -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        match err.raw_os_error() {
            Some(13) => return Some("EACCES"),
            Some(20) => return Some("ENOTDIR"),
            Some(21) => return Some("EISDIR"),
            Some(28) => return Some("ENOSPC"),
            Some(30) => return Some("EROFS"),
            Some(69) => return Some("EDQUOT"),
            Some(5) => return Some("EIO"),
            _ => {}
        }
    }
    #[cfg(target_os = "linux")]
    {
        match err.raw_os_error() {
            Some(13) => return Some("EACCES"),
            Some(20) => return Some("ENOTDIR"),
            Some(21) => return Some("EISDIR"),
            Some(28) => return Some("ENOSPC"),
            Some(30) => return Some("EROFS"),
            Some(122) => return Some("EDQUOT"),
            Some(5) => return Some("EIO"),
            _ => {}
        }
    }
    match err.kind() {
        io::ErrorKind::PermissionDenied => Some("EACCES"),
        io::ErrorKind::IsADirectory => Some("EISDIR"),
        io::ErrorKind::NotADirectory => Some("ENOTDIR"),
        io::ErrorKind::StorageFull => Some("ENOSPC"),
        io::ErrorKind::ReadOnlyFilesystem => Some("EROFS"),
        _ => None,
    }
}

/// Format a user-facing disk failure message.
///
/// Only `ENOSPC` and `EDQUOT` advise freeing up space; every other disk error
/// advises checking write permissions to Aiden's data folder.
#[must_use]
pub fn disk_failure_message(code: Option<&str>) -> String {
    let code = code.unwrap_or("unknown error");
    let advice = if matches!(code, "ENOSPC" | "EDQUOT") {
        "Free up space and try again."
    } else {
        "Check that Aiden can write to its data folder and try again."
    };
    format!("Aiden couldn't write the voice model to disk: {code}. {advice}")
}

fn disk_error(err: &io::Error) -> String {
    disk_failure_message(errno_code_name(err))
}

/// Format a user-facing archive extraction failure message.
#[must_use]
pub fn extract_failure_message(stderr: &str, killed: bool, signal: Option<&str>) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("no space left on device") || lower.contains("enospc") {
        return disk_failure_message(Some("ENOSPC"));
    }
    if lower.contains("disk quota exceeded") || lower.contains("edquot") {
        return disk_failure_message(Some("EDQUOT"));
    }
    if killed || signal.is_some() {
        return EXTRACT_TIMED_OUT.to_string();
    }
    "Aiden couldn't unpack the voice model. Press Download to try again.".to_string()
}

/// Inspect a `.part` path and return its byte count (0 if missing).
///
/// A non-regular entry (such as a directory) or an uninspectable path (such as
/// `ENOTDIR`) is reported as a disk failure rather than a fresh download.
pub fn partial_download_bytes(path: &Path) -> Result<u64, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_file() {
                let code = if meta.is_dir() { "EISDIR" } else { "EEXIST" };
                return Err(disk_failure_message(Some(code)));
            }
            Ok(meta.len())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(err) => Err(disk_failure_message(errno_code_name(&err))),
    }
}

/// Manages manual-only on-device speech model downloads, verification, and lifecycle.
pub struct SpeechModelManager {
    root: PathBuf,
    catalog: Vec<DownloadModelSpec>,
    stall_timeout: Duration,
    connect_timeout: Duration,
    progress: Option<ProgressCallback>,
    rename: RenameFn,
    states: Mutex<BTreeMap<String, LocalModelDownloadState>>,
    cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    settled: Condvar,
}

/// One accepted download. It is listed, and nothing else may start or delete its model, from the
/// moment it exists until it is dropped; [`Self::run`] does the work.
pub struct AcceptedDownload<M: Deref<Target = SpeechModelManager>> {
    manager: M,
    spec: DownloadModelSpec,
    part: PathBuf,
    cancelled: Arc<AtomicBool>,
}

impl<M: Deref<Target = SpeechModelManager>> AcceptedDownload<M> {
    fn accept(manager: M, model_id: &str) -> Result<Self, String> {
        let spec = manager.find_spec(model_id)?.clone();
        let part = manager.partial_path(model_id);
        if !locked(&ACTIVE).insert(part.clone()) {
            return Err("This model is already downloading.".to_string());
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        locked(&manager.cancels).insert(spec.id.clone(), Arc::clone(&cancelled));
        manager.emit_progress(&spec.id, DownloadPhase::Download, 0, spec.bytes);
        Ok(Self { manager, spec, part, cancelled })
    }

    /// Downloads, verifies and installs the model; blocks until that settles.
    pub fn run(self) -> Result<(), String> {
        let (manager, id) = (&*self.manager, self.spec.id.as_str());
        match manager.download_model_inner(&self.spec, &self.part, &self.cancelled) {
            Err(_) if self.cancelled.load(Ordering::SeqCst) => {
                locked(&manager.states).remove(id);
                Err(CANCELLED.to_string())
            }
            Err(message) => {
                manager.record_failure(id, &message);
                Err(message)
            }
            Ok(()) => {
                locked(&manager.states).remove(id);
                Ok(())
            }
        }
    }
}

impl<M: Deref<Target = SpeechModelManager>> Drop for AcceptedDownload<M> {
    fn drop(&mut self) {
        locked(&ACTIVE).remove(&self.part);
        let mut cancels = locked(&self.manager.cancels);
        cancels.remove(&self.spec.id);
        self.manager.settled.notify_all();
    }
}

/// What the network thread reports, in order: one head, then chunks until the end or an error.
enum Arrival {
    Head { status: u16, content_range: Option<String> },
    Chunk(Vec<u8>),
    End,
    Unreachable,
    Broken,
}

impl SpeechModelManager {
    /// Create a new model manager.
    #[must_use]
    pub fn new(options: SpeechModelManagerOptions) -> Self {
        let catalog = options.catalog.unwrap_or_else(|| {
            SPEECH_MODELS.iter().filter(|m| m.hosts.is_none()).map(DownloadModelSpec::from).collect()
        });
        let rename = options.rename.unwrap_or_else(|| Arc::new(|from, to| fs::rename(from, to)));
        Self {
            root: options.root,
            catalog,
            stall_timeout: options.stall_timeout,
            connect_timeout: options.connect_timeout,
            progress: options.progress,
            rename,
            states: Mutex::new(BTreeMap::new()),
            cancels: Mutex::new(HashMap::new()),
            settled: Condvar::new(),
        }
    }

    fn find_spec(&self, model_id: &str) -> Result<&DownloadModelSpec, String> {
        self.catalog.iter().find(|m| m.id == model_id).ok_or_else(|| format!("Unknown model \"{model_id}\"."))
    }

    /// Path to a model's installed directory.
    #[must_use]
    pub fn model_dir(&self, model_id: &str) -> PathBuf {
        self.root.join(model_id)
    }

    /// Path to a model's `.part` file under `.partial/`.
    #[must_use]
    pub fn partial_path(&self, model_id: &str) -> PathBuf {
        self.root.join(PARTIAL_DIR).join(format!("{model_id}{PARTIAL_SUFFIX}"))
    }

    fn is_active(&self, model_id: &str) -> bool {
        locked(&ACTIVE).contains(&self.partial_path(model_id))
    }

    /// Whether all required files for `model_id` are present on disk.
    #[must_use]
    pub fn is_model_installed(&self, model_id: &str) -> bool {
        let Ok(spec) = self.find_spec(model_id) else {
            return false;
        };
        let dir = self.model_dir(model_id);
        spec.files.iter().all(|(_, rel)| fs::metadata(dir.join(rel)).is_ok_and(|m| m.is_file()))
    }

    /// Project catalog metadata with derived size labels, quant, and install state.
    /// At most the first recommended model in the catalog receives `recommended = true`.
    #[must_use]
    pub fn list_models(&self) -> Vec<ListedSpeechModel> {
        let mut recommended_assigned = false;
        self.catalog
            .iter()
            .map(|spec| {
                let recommended = if spec.recommended && !recommended_assigned {
                    recommended_assigned = true;
                    true
                } else {
                    false
                };
                ListedSpeechModel {
                    id: spec.id.clone(),
                    name: spec.name.clone(),
                    description: spec.description.clone(),
                    family: spec.family,
                    size_label: format_size_label(spec.bytes),
                    quant: spec.quant.clone().unwrap_or_else(|| "int8".to_string()),
                    installed: self.is_model_installed(&spec.id),
                    recommended,
                    languages: spec.languages.clone(),
                    capabilities: spec.capabilities,
                    bytes: spec.bytes,
                }
            })
            .collect()
    }

    /// Snapshot of active and failed download states.
    #[must_use]
    pub fn local_model_download_states(&self) -> Vec<LocalModelDownloadState> {
        locked(&self.states).values().cloned().collect()
    }

    /// Cancel an active download, keeping its partial file for resume.
    pub fn cancel_download(&self, model_id: &str) -> bool {
        let Some(flag) = locked(&self.cancels).get(model_id).cloned() else {
            return false;
        };
        flag.store(true, Ordering::SeqCst);
        locked(&self.states).remove(model_id);
        true
    }

    /// `stopDownloads`: cancels every download this manager runs and waits up to `wait` for them
    /// to settle. Returns whether they all did.
    pub fn stop_downloads(&self, wait: Duration) -> bool {
        let running: Vec<String> = locked(&self.cancels).keys().cloned().collect();
        for id in running {
            self.cancel_download(&id);
        }
        let (cancels, _) = self
            .settled
            .wait_timeout_while(locked(&self.cancels), wait, |cancels| !cancels.is_empty())
            .unwrap_or_else(PoisonError::into_inner);
        cancels.is_empty()
    }

    /// Remove an installed model directory and any partial download. Only an id of the catalog
    /// names a folder: a paired phone sends this one, and `..` is not a model.
    pub fn delete_model(&self, model_id: &str) -> Result<(), String> {
        self.find_spec(model_id)?;
        if self.is_active(model_id) {
            return Err("Cancel the model download before deleting it.".to_string());
        }
        locked(&self.states).remove(model_id);
        remove_if_present(fs::remove_dir_all(self.model_dir(model_id)))?;
        remove_if_present(fs::remove_file(self.partial_path(model_id)))
    }

    /// Clean up stale staging directories, oversized/unknown partials, and
    /// recover or remove `.replaced-<n>` backups. Nothing of a running download is touched.
    pub fn cleanup_leftovers(&self) -> io::Result<()> {
        let partial_dir = self.root.join(PARTIAL_DIR);
        if partial_dir.is_dir() {
            for entry in fs::read_dir(&partial_dir)?.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                let model_id = name_str.strip_suffix(PARTIAL_SUFFIX);
                if model_id.is_some_and(|id| self.is_active(id)) {
                    continue;
                }
                let spec = model_id.and_then(|id| self.find_spec(id).ok());
                // A partial of exactly the pinned size only needs verifying, so it stays.
                let keep = match (spec, fs::symlink_metadata(&path)) {
                    (Some(s), Ok(meta)) if meta.is_file() => meta.len() <= s.bytes,
                    _ => false,
                };
                if !keep {
                    drop(fs::remove_file(&path).or_else(|_| fs::remove_dir_all(&path)));
                }
            }
        }

        if self.root.is_dir() {
            for entry in fs::read_dir(&self.root)?.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                if name_str == PARTIAL_DIR || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    continue;
                }
                if let Some(model_id) = name_str.strip_suffix(EXTRACTING_SUFFIX) {
                    if !self.is_active(model_id) {
                        drop(fs::remove_dir_all(&path));
                    }
                    continue;
                }
                if name_str.starts_with('.') && name_str.contains(".staging-") {
                    drop(fs::remove_dir_all(&path));
                    continue;
                }
                if let Some((model_id, stamp)) = name_str.rsplit_once(REPLACED_INFIX)
                    && !stamp.is_empty()
                    && stamp.bytes().all(|b| b.is_ascii_digit())
                    && !self.is_active(model_id)
                {
                    let live = self.root.join(model_id);
                    if live.exists() {
                        drop(fs::remove_dir_all(&path));
                    } else {
                        drop((self.rename)(&path, &live));
                    }
                }
            }
        }
        Ok(())
    }

    fn emit_progress(&self, model_id: &str, phase: DownloadPhase, downloaded: u64, total: u64) {
        let percentage = download_percentage(phase, downloaded, total);
        // A cancelled download is no longer listed, even while it winds down.
        if locked(&self.cancels).get(model_id).is_some_and(|flag| !flag.load(Ordering::SeqCst)) {
            locked(&self.states).insert(
                model_id.to_string(),
                LocalModelDownloadState {
                    model_id: model_id.to_string(),
                    status: LocalModelDownloadStatus::Downloading,
                    phase,
                    percentage,
                    error: None,
                },
            );
        }
        if let Some(cb) = &self.progress {
            cb(DownloadProgress { model_id: model_id.to_string(), phase, downloaded, total, percentage });
        }
    }

    /// The failed state keeps how far the download got.
    fn record_failure(&self, model_id: &str, message: &str) {
        let mut states = locked(&self.states);
        let (phase, percentage) =
            states.get(model_id).map_or((DownloadPhase::Download, 0), |state| (state.phase, state.percentage));
        states.insert(
            model_id.to_string(),
            LocalModelDownloadState {
                model_id: model_id.to_string(),
                status: LocalModelDownloadStatus::Failed,
                phase,
                percentage,
                error: Some(message.to_string()),
            },
        );
    }

    /// Download, verify (SHA-256), extract/place, prune, and atomically install
    /// `model_id`. Manual-only: called only on explicit user action.
    pub fn download_model(&self, model_id: &str) -> Result<(), String> {
        AcceptedDownload::accept(self, model_id)?.run()
    }

    /// [`Self::download_model`] in two steps, for a caller that answers before the bytes arrive:
    /// the download is listed when this returns, and the result's `run` does the work.
    pub fn accept_download(self: &Arc<Self>, model_id: &str) -> Result<AcceptedDownload<Arc<Self>>, String> {
        AcceptedDownload::accept(Arc::clone(self), model_id)
    }

    fn download_model_inner(
        &self,
        spec: &DownloadModelSpec,
        part_path: &Path,
        cancelled: &AtomicBool,
    ) -> Result<(), String> {
        create_private_dir(&self.root.join(PARTIAL_DIR)).map_err(|err| disk_error(&err))?;

        let mut have = partial_download_bytes(part_path)?;
        if have > spec.bytes {
            fs::remove_file(part_path).map_err(|err| disk_error(&err))?;
            have = 0;
        }
        // A partial of the full size only needs verifying.
        if have < spec.bytes {
            self.fetch_into(spec, part_path, have, cancelled)?;
        }

        // Verify the whole partial in one pass, which covers resumed bytes too.
        self.emit_progress(&spec.id, DownloadPhase::Verify, spec.bytes, spec.bytes);
        let actual_sha = sha256_file(part_path, cancelled).map_err(|err| disk_error(&err))?;
        if cancelled.load(Ordering::SeqCst) {
            return Err(CANCELLED.to_string());
        }
        if actual_sha != spec.sha256 {
            drop(fs::remove_file(part_path));
            return Err(CORRUPTED.to_string());
        }

        self.emit_progress(&spec.id, DownloadPhase::Extract, 0, 1);
        let staging = self.root.join(format!("{}{EXTRACTING_SUFFIX}", spec.id));
        let installed =
            stage(spec, part_path, &staging, cancelled).and_then(|()| self.replace_install(&spec.id, &staging));
        if let Err(message) = installed {
            drop(fs::remove_dir_all(&staging));
            return Err(message);
        }
        drop(fs::remove_file(part_path));
        self.emit_progress(&spec.id, DownloadPhase::Extract, 1, 1);
        Ok(())
    }

    /// Append the archive's remaining bytes to the partial, resuming from `have`.
    fn fetch_into(
        &self,
        spec: &DownloadModelSpec,
        part_path: &Path,
        have: u64,
        cancelled: &AtomicBool,
    ) -> Result<(), String> {
        let fetched = fetch(&spec.url, have, self.connect_timeout);
        let mut offset = match next_arrival(&fetched, self.connect_timeout, CONNECT_TIMEOUT, cancelled)? {
            Arrival::Head { status: 206, content_range } => {
                if content_range.as_deref().and_then(parse_content_range_start) != Some(have) {
                    drop(fs::remove_file(part_path));
                    return Err(WRONG_RANGE.to_string());
                }
                have
            }
            // Verification decides whether the partial is complete and valid.
            Arrival::Head { status: 416, .. } => return Ok(()),
            // A 200 to a Range request restarts from zero.
            Arrival::Head { status: 200..=299, .. } => 0,
            Arrival::Head { status, .. } => return Err(format!("Download failed: {status}")),
            Arrival::Unreachable => return Err(CONNECT_TIMEOUT.to_string()),
            Arrival::Chunk(_) | Arrival::End | Arrival::Broken => return Err(INTERRUPTED.to_string()),
        };

        let mut file = open_partial(part_path, offset > 0).map_err(|err| disk_error(&err))?;
        self.emit_progress(&spec.id, DownloadPhase::Download, offset, spec.bytes);
        loop {
            match next_arrival(&fetched, self.stall_timeout, STALLED, cancelled)? {
                Arrival::Chunk(chunk) => {
                    let next = offset.saturating_add(chunk.len() as u64);
                    if next > spec.bytes {
                        drop(file);
                        drop(fs::remove_file(part_path));
                        return Err(OVERSIZE.to_string());
                    }
                    file.write_all(&chunk).map_err(|err| disk_error(&err))?;
                    offset = next;
                    self.emit_progress(&spec.id, DownloadPhase::Download, offset, spec.bytes);
                }
                Arrival::End => break,
                Arrival::Head { .. } | Arrival::Unreachable | Arrival::Broken => return Err(INTERRUPTED.to_string()),
            }
        }
        file.flush().map_err(|err| disk_error(&err))?;
        // The server ended cleanly but early: the partial stays, so the next run resumes.
        if offset < spec.bytes { Err(INTERRUPTED.to_string()) } else { Ok(()) }
    }

    /// Publishes `staging` by rename-swap: a previous install is moved aside first and only removed
    /// once the new files are in place, so a failed commit puts it back.
    fn replace_install(&self, model_id: &str, staging: &Path) -> Result<(), String> {
        let target = self.model_dir(model_id);
        let aside = target.exists().then(|| free_aside_path(&self.root, model_id));
        if let Some(aside_path) = &aside {
            (self.rename)(&target, aside_path).map_err(|err| err.to_string())?;
        }
        if let Err(err) = (self.rename)(staging, &target) {
            if let Some(aside_path) = aside {
                drop(fs::rename(&aside_path, &target));
            }
            return Err(err.to_string());
        }
        if let Some(aside_path) = aside {
            drop(fs::remove_dir_all(&aside_path));
        }
        Ok(())
    }
}

fn remove_if_present(removed: io::Result<()>) -> Result<(), String> {
    match removed {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err.to_string()),
        _ => Ok(()),
    }
}

/// `<id>.replaced-<n>`, the first name no earlier crash left behind.
fn free_aside_path(root: &Path, model_id: &str) -> PathBuf {
    let mut n = 1_u64;
    loop {
        let path = root.join(format!("{model_id}{REPLACED_INFIX}{n}"));
        if !path.exists() {
            return path;
        }
        n += 1;
    }
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

fn open_partial(path: &Path, append: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true);
    if append {
        options.append(true);
    } else {
        options.write(true).truncate(true);
    }
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// One request in progress. Dropping it closes its connection, as main's `AbortController` does, so
/// a stalled or cancelled download leaves no socket behind and no thread reading one.
struct Fetch {
    arrivals: Receiver<Arrival>,
    agent: ureq::Agent,
}

impl Drop for Fetch {
    fn drop(&mut self) {
        self.agent.clone().shutdown();
    }
}

/// Requests `url` from byte `have` on a thread of its own, so a cancel never waits for the server.
/// The thread ends with the connection.
fn fetch(url: &str, have: u64, connect_timeout: Duration) -> Fetch {
    let (tx, arrivals) = sync_channel(4);
    let url = url.to_owned();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(connect_timeout))
        .timeout_recv_response(Some(connect_timeout))
        .http_status_as_error(false)
        .build()
        .into();
    let fetch = Fetch { arrivals, agent: agent.clone() };
    std::thread::spawn(move || {
        let mut request = agent.get(&url);
        if have > 0 {
            request = request.header("Range", &format!("bytes={have}-"));
        }
        let response = match request.call() {
            Ok(response) => response,
            Err(err) => {
                let arrival =
                    if matches!(err, ureq::Error::Timeout(_)) { Arrival::Unreachable } else { Arrival::Broken };
                tx.send(arrival).ok();
                return;
            }
        };
        let content_range = response.headers().get("content-range").and_then(|v| v.to_str().ok()).map(str::to_string);
        if tx.send(Arrival::Head { status: response.status().as_u16(), content_range }).is_err() {
            return;
        }
        #[allow(clippy::disallowed_methods, reason = "streams a download to disk")]
        let mut reader = response.into_body().into_reader();
        let mut buf = [0_u8; 32 * 1024];
        loop {
            let arrival = match reader.read(&mut buf) {
                Ok(0) => Arrival::End,
                Ok(n) => Arrival::Chunk(buf[..n].to_vec()),
                Err(_) => Arrival::Broken,
            };
            let more = matches!(arrival, Arrival::Chunk(_));
            if tx.send(arrival).is_err() || !more {
                return;
            }
        }
    });
    fetch
}

/// The next arrival within `limit` (else `late`), looking for a cancel as it waits.
fn next_arrival(fetch: &Fetch, limit: Duration, late: &str, cancelled: &AtomicBool) -> Result<Arrival, String> {
    let mut left = limit;
    loop {
        if cancelled.load(Ordering::SeqCst) {
            return Err(CANCELLED.to_string());
        }
        let step = left.min(POLL);
        match fetch.arrivals.recv_timeout(step) {
            Ok(arrival) => return Ok(arrival),
            Err(RecvTimeoutError::Disconnected) => return Ok(Arrival::Broken),
            Err(RecvTimeoutError::Timeout) => {
                left = left.saturating_sub(step);
                if left.is_zero() {
                    return Err(late.to_string());
                }
            }
        }
    }
}

/// Puts the verified download's files, and only those the spec names, into `staging`.
fn stage(spec: &DownloadModelSpec, part: &Path, staging: &Path, cancelled: &AtomicBool) -> Result<(), String> {
    drop(fs::remove_dir_all(staging));
    create_private_dir(staging).map_err(|err| disk_error(&err))?;
    match spec.format {
        ArchiveFormat::File => {
            let [(_, name)] = spec.files.as_slice() else {
                return Err(format!("{} must name exactly one file.", spec.id));
            };
            fs::rename(part, staging.join(name)).map_err(|err| disk_error(&err))?;
        }
        ArchiveFormat::TarBz2 => unpack(part, staging, cancelled)?,
    }
    let keep: BTreeSet<&Path> = spec.files.iter().map(|(_, rel)| Path::new(rel.as_str())).collect();
    prune_to_spec(staging, staging, &keep).map_err(|err| disk_error(&err))?;
    let complete = keep.iter().all(|rel| fs::symlink_metadata(staging.join(rel)).is_ok_and(|meta| meta.is_file()));
    if complete { Ok(()) } else { Err(MISSING_FILES.to_string()) }
}

/// `tar -xjf`, stopped by a cancel or after [`EXTRACT_TIMEOUT`].
fn unpack(archive: &Path, staging: &Path, cancelled: &AtomicBool) -> Result<(), String> {
    let system = Path::new("/usr/bin/tar");
    let mut child = Command::new(if system.exists() { system } else { Path::new("tar") })
        .arg("-xjf")
        .arg(archive)
        .arg("-C")
        .arg(staging)
        .arg("--strip-components=1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_locked()
        .map_err(|err| extract_failure_message(&err.to_string(), false, None))?;
    let (tx, ended) = channel();
    if let Some(stderr) = child.stderr.take() {
        std::thread::spawn(move || {
            let mut text = Vec::new();
            let read = stderr.take(64 * 1024).read_to_end(&mut text);
            tx.send(read.map(|_| String::from_utf8_lossy(&text).into_owned()).unwrap_or_default()).ok();
        });
    }
    // Waits on a channel nobody sends on.
    let (_open, tick) = channel::<()>();
    let mut left = EXTRACT_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => {
                let stderr = ended.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
                return Err(extract_failure_message(&stderr, false, None));
            }
            Ok(None) => {
                tick.recv_timeout(POLL).ok();
                left = left.saturating_sub(POLL);
            }
            Err(err) => return Err(extract_failure_message(&err.to_string(), false, None)),
        }
        let stop = cancelled.load(Ordering::SeqCst);
        if stop || left.is_zero() {
            drop(child.kill());
            drop(child.wait());
            return Err(if stop { CANCELLED.to_string() } else { extract_failure_message("", true, None) });
        }
    }
}

/// Removes every file the spec does not name, then the folders that left empty. Returns whether
/// `current` is empty now.
fn prune_to_spec(root: &Path, current: &Path, keep: &BTreeSet<&Path>) -> io::Result<bool> {
    let mut empty = true;
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if prune_to_spec(root, &path, keep)? {
                fs::remove_dir(&path)?;
            } else {
                empty = false;
            }
        } else if kind.is_file() && path.strip_prefix(root).is_ok_and(|rel| keep.contains(rel)) {
            empty = false;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(empty)
}

fn parse_content_range_start(header: &str) -> Option<u64> {
    let rest = header.strip_prefix("bytes ")?;
    let (start_str, _) = rest.split_once('-')?;
    start_str.parse::<u64>().ok()
}

/// The file's digest; it stops early, with a digest of nothing useful, once cancelled.
fn sha256_file(path: &Path, cancelled: &AtomicBool) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; 256 * 1024];
    while !cancelled.load(Ordering::SeqCst) {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    use super::*;

    #[test]
    fn slow_dripping_download_exceeding_stall_timeout_succeeds() {
        let chunks: Vec<&[u8]> = vec![b"chunk-01-", b"chunk-02-", b"chunk-03-", b"chunk-04-", b"chunk-05!"];
        let payload: Vec<u8> = chunks.iter().flat_map(|c| c.iter().copied()).collect();
        let sha256 = {
            let mut hasher = Sha256::new();
            hasher.update(&payload);
            hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()
        };

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server_chunks: Vec<Vec<u8>> = chunks.into_iter().map(|c| c.to_vec()).collect();
        let total_len = payload.len();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                drop(stream.read(&mut req_buf));
                let header = format!("HTTP/1.1 200 OK\r\nContent-Length: {total_len}\r\nConnection: close\r\n\r\n");
                drop(stream.write_all(header.as_bytes()));
                drop(stream.flush());
                let (_pause_tx, pause_rx) = std::sync::mpsc::channel::<()>();
                for chunk in server_chunks {
                    let _ = pause_rx.recv_timeout(Duration::from_millis(60)).ok();
                    drop(stream.write_all(&chunk));
                    drop(stream.flush());
                }
            }
        });

        let folder = tempfile::tempdir().expect("temp folder");
        let root = folder.path().to_path_buf();
        let spec = DownloadModelSpec {
            id: "drip-model".to_string(),
            name: "Drip Model".to_string(),
            description: "Test dripping model".to_string(),
            family: SpeechModelFamily::NemoTransducer,
            url: format!("http://{addr}/model.bin"),
            sha256,
            bytes: payload.len() as u64,
            format: ArchiveFormat::File,
            files: vec![("model".to_string(), "model.bin".to_string())],
            languages: vec!["en".to_string()],
            capabilities: SpeechCapabilities {
                auto_detect: false,
                language_hint: false,
                translate_to_english: false,
                max_window_seconds: None,
            },
            accuracy: 0.5,
            speed: 0.5,
            recommended: false,
            quant: None,
            has_host_restriction: false,
        };
        let mut opts = SpeechModelManagerOptions::new(root.clone());
        opts.catalog = Some(vec![spec]);
        // 5 chunks * 60ms = 300ms total > 150ms stall_timeout, but each gap is < 150ms.
        opts.stall_timeout = Duration::from_millis(150);
        let mgr = SpeechModelManager::new(opts);

        mgr.download_model("drip-model").expect("dripping download should succeed past whole-body stall_timeout");
        let installed = fs::read(root.join("drip-model").join("model.bin")).expect("installed model file");
        assert_eq!(installed, payload);
        drop(server.join());
    }
}
