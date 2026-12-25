//! Manual-only on-device speech model download, verification, extraction,
//! atomic swap, and leftover cleanup (`main/services/local-speech-downloads.ts`).
//!
//! Downloads are only ever triggered by explicit user action from pinned URLs.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use aiden_core::spawn_lock::SpawnLocked as _;

static ASIDE_SEQ: AtomicU64 = AtomicU64::new(1);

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
    /// Active phase when downloading.
    pub phase: Option<DownloadPhase>,
    /// Bytes downloaded so far.
    pub downloaded: u64,
    /// Total expected bytes.
    pub total: u64,
    /// Error message when failed.
    pub error: Option<String>,
}

/// Default per-read stall timeout (30 s).
pub const DEFAULT_STALL_TIMEOUT: Duration = Duration::from_secs(30);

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
    /// Optional progress callback.
    pub progress: Option<ProgressCallback>,
    /// Optional rename hook (defaults to `std::fs::rename`).
    pub rename: Option<RenameFn>,
}

impl SpeechModelManagerOptions {
    /// Create options with a root directory and sensible defaults.
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root, catalog: None, stall_timeout: DEFAULT_STALL_TIMEOUT, progress: None, rename: None }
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
    match code {
        Some(c @ ("ENOSPC" | "EDQUOT")) => {
            format!("Could not save the voice model to disk ({c}). Free up space and try again.")
        }
        Some(c) => {
            format!(
                "Could not save the voice model to disk ({c}). Check that Aiden can write to its data folder and try again."
            )
        }
        None => "Could not save the voice model to disk. Check that Aiden can write to its data folder and try again."
            .to_string(),
    }
}

/// Format a user-facing archive extraction failure message.
#[must_use]
pub fn extract_failure_message(stderr: &str, killed: bool, signal: Option<&str>) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("no space left on device") || lower.contains("enospc") || lower.contains("disk quota exceeded") {
        return disk_failure_message(Some("ENOSPC"));
    }
    if killed || signal.is_some() {
        return "Unpacking the voice model took too long. Check free space and try again.".to_string();
    }
    "Could not unpack the downloaded voice model. Please try again.".to_string()
}

/// Inspect a `.part` path and return its byte count (0 if missing).
///
/// A non-regular entry (such as a directory) or an uninspectable path (such as
/// `ENOTDIR`) is reported as a disk failure rather than a fresh download.
pub fn partial_download_bytes(path: &Path) -> Result<u64, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_file() {
                let code = if meta.is_dir() { "EISDIR" } else { "EINVAL" };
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
    progress: Option<ProgressCallback>,
    rename: RenameFn,
    states: Mutex<BTreeMap<String, LocalModelDownloadState>>,
    cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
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
            progress: options.progress,
            rename,
            states: Mutex::new(BTreeMap::new()),
            cancels: Mutex::new(HashMap::new()),
        }
    }

    fn find_spec(&self, model_id: &str) -> Result<&DownloadModelSpec, String> {
        self.catalog.iter().find(|m| m.id == model_id).ok_or_else(|| format!("Unknown speech model: {model_id}"))
    }

    /// Path to a model's installed directory.
    #[must_use]
    pub fn model_dir(&self, model_id: &str) -> PathBuf {
        self.root.join(model_id)
    }

    /// Path to a model's `.part` file under `.partial/`.
    #[must_use]
    pub fn partial_path(&self, model_id: &str) -> PathBuf {
        self.root.join(".partial").join(format!("{model_id}.tar.bz2.part"))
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
        self.states.lock().map(|guard| guard.values().cloned().collect()).unwrap_or_default()
    }

    /// Cancel an active download, keeping its partial file for resume.
    pub fn cancel_download(&self, model_id: &str) -> bool {
        let flag = self.cancels.lock().ok().and_then(|guard| guard.get(model_id).cloned());
        if let Some(flag) = flag {
            flag.store(true, Ordering::SeqCst);
            if let Ok(mut states) = self.states.lock() {
                states.remove(model_id);
            }
            true
        } else {
            false
        }
    }

    /// Remove an installed model directory and any partial download.
    pub fn delete_model(&self, model_id: &str) -> io::Result<()> {
        let dir = self.model_dir(model_id);
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        let part = self.partial_path(model_id);
        if part.exists() {
            drop(fs::remove_file(&part));
        }
        if let Ok(mut states) = self.states.lock() {
            states.remove(model_id);
        }
        Ok(())
    }

    /// Clean up stale staging directories, oversized/unknown partials, and
    /// recover or remove `.replaced-<ts>` backups.
    pub fn cleanup_leftovers(&self) -> io::Result<()> {
        let partial_dir = self.root.join(".partial");
        if partial_dir.is_dir() {
            for entry in fs::read_dir(&partial_dir)?.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                let Some(model_id) = name_str.strip_suffix(".tar.bz2.part") else {
                    drop(fs::remove_file(&path));
                    continue;
                };
                let spec = self.catalog.iter().find(|m| m.id == model_id);
                let keep = match (spec, fs::metadata(&path)) {
                    (Some(s), Ok(meta)) if meta.is_file() => meta.len() < s.bytes,
                    _ => false,
                };
                if !keep {
                    drop(fs::remove_file(&path));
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
                if name_str == ".partial" {
                    continue;
                }
                if name_str.ends_with(".extracting") || (name_str.starts_with('.') && name_str.contains(".staging-")) {
                    drop(fs::remove_dir_all(&path));
                    continue;
                }
                if let Some((model_id, _ts)) = name_str.split_once(".replaced-") {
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
        if let Ok(mut states) = self.states.lock() {
            states.insert(
                model_id.to_string(),
                LocalModelDownloadState {
                    model_id: model_id.to_string(),
                    status: LocalModelDownloadStatus::Downloading,
                    phase: Some(phase),
                    downloaded,
                    total,
                    error: None,
                },
            );
        }
        if let Some(cb) = &self.progress {
            cb(DownloadProgress { model_id: model_id.to_string(), phase, downloaded, total });
        }
    }

    fn record_failure(&self, model_id: &str, total: u64, message: &str) {
        if let Ok(mut states) = self.states.lock() {
            states.insert(
                model_id.to_string(),
                LocalModelDownloadState {
                    model_id: model_id.to_string(),
                    status: LocalModelDownloadStatus::Failed,
                    phase: None,
                    downloaded: 0,
                    total,
                    error: Some(message.to_string()),
                },
            );
        }
    }

    /// Download, verify (SHA-256), extract/place, prune, and atomically install
    /// `model_id`. Manual-only: called only on explicit user action.
    pub fn download_model(&self, model_id: &str) -> Result<(), String> {
        let spec = self.find_spec(model_id)?.clone();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut cancels) = self.cancels.lock() {
            cancels.insert(spec.id.clone(), Arc::clone(&cancel_flag));
        }

        let result = self.download_model_inner(&spec, &cancel_flag);

        if let Ok(mut cancels) = self.cancels.lock() {
            cancels.remove(&spec.id);
        }
        match &result {
            Ok(()) => {
                if let Ok(mut states) = self.states.lock() {
                    states.remove(&spec.id);
                }
            }
            Err(msg) => {
                if cancel_flag.load(Ordering::SeqCst) {
                    if let Ok(mut states) = self.states.lock() {
                        states.remove(&spec.id);
                    }
                } else {
                    self.record_failure(&spec.id, spec.bytes, msg);
                }
            }
        }
        result
    }

    fn download_model_inner(&self, spec: &DownloadModelSpec, cancel_flag: &AtomicBool) -> Result<(), String> {
        let partial_dir = self.root.join(".partial");
        fs::create_dir_all(&partial_dir).map_err(|err| disk_failure_message(errno_code_name(&err)))?;

        let part_path = self.partial_path(&spec.id);
        let existing = partial_download_bytes(&part_path)?;
        let resume_from = if existing > 0 && existing < spec.bytes {
            existing
        } else {
            if existing > 0 {
                drop(fs::remove_file(&part_path));
            }
            0
        };

        self.emit_progress(&spec.id, DownloadPhase::Download, resume_from, spec.bytes);

        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(self.stall_timeout))
            .timeout_recv_response(Some(self.stall_timeout))
            .http_status_as_error(false)
            .build()
            .into();

        let mut req = agent.get(&spec.url);
        if resume_from > 0 {
            req = req.header("Range", &format!("bytes={resume_from}-"));
        }
        let resp = req.call().map_err(|err| classify_ureq_error(&err))?;

        let status = resp.status().as_u16();
        let content_range = resp.headers().get("content-range").and_then(|v| v.to_str().ok()).map(str::to_string);

        let mut offset: u64;
        let mut file: File;

        if status == 416 {
            drop(fs::remove_file(&part_path));
            return Err("Downloaded voice model is corrupted (range unsatisfiable). Please try again.".to_string());
        } else if status == 206 && resume_from > 0 {
            let range_start = content_range.as_deref().and_then(parse_content_range_start);
            if range_start != Some(resume_from) {
                drop(fs::remove_file(&part_path));
                return Err("Download offset mismatch; partial discarded. Please restart and try again.".to_string());
            }
            offset = resume_from;
            file = OpenOptions::new()
                .append(true)
                .open(&part_path)
                .map_err(|err| disk_failure_message(errno_code_name(&err)))?;
        } else if status == 200 {
            offset = 0;
            file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&part_path)
                .map_err(|err| disk_failure_message(errno_code_name(&err)))?;
        } else {
            return Err(format!("Download failed with HTTP {status}. Please try again."));
        }

        #[allow(clippy::disallowed_methods, reason = "streams a download to disk")]
        let mut reader = resp.into_body().into_reader();
        let (chunk_tx, chunk_rx) = std::sync::mpsc::sync_channel::<io::Result<Vec<u8>>>(4);
        std::thread::spawn(move || {
            let mut buf = [0u8; 32 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => {
                        drop(chunk_tx.send(Ok(Vec::new())));
                        break;
                    }
                    Ok(n) => {
                        if chunk_tx.send(Ok(buf[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        drop(chunk_tx.send(Err(err)));
                        break;
                    }
                }
            }
        });

        let mut left = self.stall_timeout;
        loop {
            if cancel_flag.load(Ordering::SeqCst) {
                return Err("Download cancelled.".to_string());
            }
            if left.is_zero() {
                return Err("Download stalled. Please try again.".to_string());
            }
            let step = left.min(Duration::from_millis(50));
            match chunk_rx.recv_timeout(step) {
                Ok(Ok(chunk)) if chunk.is_empty() => break,
                Ok(Ok(chunk)) => {
                    left = self.stall_timeout;
                    let next = offset.saturating_add(chunk.len() as u64);
                    if next > spec.bytes {
                        drop(file);
                        drop(fs::remove_file(&part_path));
                        return Err("Downloaded voice model exceeded expected size and may be corrupted.".to_string());
                    }
                    file.write_all(&chunk).map_err(|err| disk_failure_message(errno_code_name(&err)))?;
                    offset = next;
                    self.emit_progress(&spec.id, DownloadPhase::Download, offset, spec.bytes);
                    if cancel_flag.load(Ordering::SeqCst) {
                        return Err("Download cancelled.".to_string());
                    }
                }
                Ok(Err(err)) => {
                    if cancel_flag.load(Ordering::SeqCst) {
                        return Err("Download cancelled.".to_string());
                    }
                    if matches!(err.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)
                        || err.to_string().to_ascii_lowercase().contains("timeout")
                    {
                        return Err("Download stalled. Please try again.".to_string());
                    }
                    return Err(format!("Download interrupted: {err}"));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    left = left.saturating_sub(step);
                    if left.is_zero() {
                        return Err("Download stalled. Please try again.".to_string());
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        file.flush().map_err(|err| disk_failure_message(errno_code_name(&err)))?;
        drop(file);

        if offset < spec.bytes {
            return Err("Download interrupted before all bytes arrived. Please try again.".to_string());
        }

        // Phase: verify SHA-256
        self.emit_progress(&spec.id, DownloadPhase::Verify, spec.bytes, spec.bytes);
        let actual_sha = sha256_file(&part_path).map_err(|err| disk_failure_message(errno_code_name(&err)))?;
        if actual_sha != spec.sha256 {
            drop(fs::remove_file(&part_path));
            return Err("Downloaded voice model is corrupted (checksum mismatch). Please try again.".to_string());
        }

        // Phase: extract / stage
        self.emit_progress(&spec.id, DownloadPhase::Extract, spec.bytes, spec.bytes);
        let staging = self.root.join(format!("{}.extracting", spec.id));
        if staging.exists() {
            drop(fs::remove_dir_all(&staging));
        }
        fs::create_dir_all(&staging).map_err(|err| disk_failure_message(errno_code_name(&err)))?;

        let stage_result = match spec.format {
            ArchiveFormat::File => self.stage_single_file(spec, &part_path, &staging),
            ArchiveFormat::TarBz2 => self.stage_tar_bz2(spec, &part_path, &staging),
        };
        if let Err(err) = stage_result {
            drop(fs::remove_dir_all(&staging));
            return Err(err);
        }

        // Atomic swap with rollback if final rename fails.
        let target = self.model_dir(&spec.id);
        let aside = if target.exists() {
            let seq = ASIDE_SEQ.fetch_add(1, Ordering::Relaxed);
            let aside_path = self.root.join(format!("{}.replaced-{seq}", spec.id));
            (self.rename)(&target, &aside_path).map_err(|err| {
                drop(fs::remove_dir_all(&staging));
                err.to_string()
            })?;
            Some(aside_path)
        } else {
            None
        };

        if let Err(err) = (self.rename)(&staging, &target) {
            drop(fs::remove_dir_all(&staging));
            if let Some(aside_path) = aside {
                drop(fs::rename(&aside_path, &target));
            }
            return Err(err.to_string());
        }

        if let Some(aside_path) = aside {
            drop(fs::remove_dir_all(&aside_path));
        }
        drop(fs::remove_file(&part_path));
        Ok(())
    }

    fn stage_single_file(&self, spec: &DownloadModelSpec, part_path: &Path, staging: &Path) -> Result<(), String> {
        let (_, filename) = spec.files.first().ok_or_else(|| "Model spec has no target file".to_string())?;
        let dest = staging.join(filename);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|err| disk_failure_message(errno_code_name(&err)))?;
        }
        fs::rename(part_path, &dest)
            .or_else(|_| fs::copy(part_path, &dest).map(|_| ()))
            .map_err(|err| disk_failure_message(errno_code_name(&err)))?;
        Ok(())
    }

    fn stage_tar_bz2(&self, spec: &DownloadModelSpec, part_path: &Path, staging: &Path) -> Result<(), String> {
        let unpack = self.root.join(format!(".{}.staging-unpack", spec.id));
        if unpack.exists() {
            drop(fs::remove_dir_all(&unpack));
        }
        fs::create_dir_all(&unpack).map_err(|err| disk_failure_message(errno_code_name(&err)))?;

        let output = Command::new("tar").arg("-xjf").arg(part_path).arg("-C").arg(&unpack).output_locked();

        let output = match output {
            Ok(out) => out,
            Err(err) => {
                drop(fs::remove_dir_all(&unpack));
                return Err(extract_failure_message(&err.to_string(), false, None));
            }
        };
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            drop(fs::remove_dir_all(&unpack));
            return Err(extract_failure_message(&stderr, false, None));
        }

        // Locate top-level directory inside unpack (or unpack itself) and copy only spec.files.
        let src_root = find_extracted_root(&unpack, &spec.files).unwrap_or_else(|| unpack.clone());
        for (_, rel) in &spec.files {
            let src = src_root.join(rel);
            if !src.is_file() {
                drop(fs::remove_dir_all(&unpack));
                return Err("Could not unpack the downloaded voice model (missing expected file). Please try again."
                    .to_string());
            }
            let dst = staging.join(rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|err| disk_failure_message(errno_code_name(&err)))?;
            }
            fs::rename(&src, &dst)
                .or_else(|_| fs::copy(&src, &dst).map(|_| ()))
                .map_err(|err| disk_failure_message(errno_code_name(&err)))?;
        }
        drop(fs::remove_dir_all(&unpack));
        Ok(())
    }
}

fn find_extracted_root(unpack: &Path, files: &[(String, String)]) -> Option<PathBuf> {
    if files.iter().all(|(_, rel)| unpack.join(rel).is_file()) {
        return Some(unpack.to_path_buf());
    }
    for entry in fs::read_dir(unpack).ok()?.flatten() {
        let p = entry.path();
        if p.is_dir() && files.iter().all(|(_, rel)| p.join(rel).is_file()) {
            return Some(p);
        }
    }
    None
}

fn parse_content_range_start(header: &str) -> Option<u64> {
    let rest = header.strip_prefix("bytes ")?;
    let (start_str, _) = rest.split_once('-')?;
    start_str.parse::<u64>().ok()
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn classify_ureq_error(err: &ureq::Error) -> String {
    match err {
        ureq::Error::Timeout(_) => "Download stalled. Please try again.".to_string(),
        other => format!("Download interrupted: {other}"),
    }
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

        let root =
            std::env::temp_dir().join(format!("aiden-voice-drip-test-{}", ASIDE_SEQ.fetch_add(1, Ordering::Relaxed)));
        drop(fs::remove_dir_all(&root));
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
        drop(fs::remove_dir_all(&root));
    }
}
