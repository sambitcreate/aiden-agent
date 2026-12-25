//! Device-local dictation history store, retry coordinator, and IPC handlers
//! (`main/services/dictation-history-core.ts`, `main/handlers/dictation-history.ts`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};

use aiden_json::{Object, Value};
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::history::{
    DICTATION_HISTORY_MAX_AUDIO_BYTES, DICTATION_HISTORY_MAX_AUDIO_UPLOAD_BYTES, DICTATION_HISTORY_MAX_ENTRIES,
    DictationHistoryAudioMeta, DictationHistoryAudioPolicy, DictationHistoryItem, DictationHistoryOutcome,
    DictationHistoryPolicy, DictationHistoryProvider, DictationHistoryRetention, DictationHistoryStatus,
    dictation_history_retention_ms,
};
use crate::wav_audio::{
    CLOUD_CHUNK_SAMPLE_RATE, CLOUD_CHUNK_THRESHOLD_SECONDS, encode_mono_int16_wav, is_retryable_cloud_failure,
    plan_cloud_chunks,
};

const INDEX_FILE: &str = "index.json";
const AUDIO_DIRECTORY: &str = "audio";
const INDEX_VERSION: u32 = 1;
const MAX_TEXT_LENGTH: usize = 100_000;
const MAX_ERROR_LENGTH: usize = 1_000;
const MAX_MODEL_ID_LENGTH: usize = 128;
const MAX_DURATION_SECONDS: f64 = 4.0 * 60.0 * 60.0;

/// User-facing error when a history item has no saved recording.
pub const NO_SAVED_RECORDING_MESSAGE: &str = "This dictation has no saved recording to retry.";
/// User-facing error when a WebM recording needs WAV conversion for local/Gemini retry.
pub const NEEDS_DECODED_AUDIO_MESSAGE: &str =
    "This recording has to be converted before it can be retried with the current voice provider.";

/// Audio container MIME type supported by dictation history.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DictationAudioMime {
    /// 16 kHz mono PCM16 WAV.
    #[serde(rename = "audio/wav")]
    Wav,
    /// WebM/EBML container.
    #[serde(rename = "audio/webm")]
    Webm,
}

impl DictationAudioMime {
    /// Canonical MIME string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wav => "audio/wav",
            Self::Webm => "audio/webm",
        }
    }

    /// File extension for this MIME type.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Webm => "webm",
        }
    }
}

/// On-disk audio reference stored in `index.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAudio {
    /// File name inside `<dir>/audio/`.
    pub file: String,
    /// Container MIME type.
    pub mime_type: DictationAudioMime,
    /// File size in bytes.
    pub bytes: u64,
}

/// Raw audio bytes + detected container MIME type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictationAudio {
    /// Raw container bytes.
    pub bytes: Vec<u8>,
    /// Container MIME type.
    pub mime_type: DictationAudioMime,
}

/// One persisted entry in `index.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationHistoryEntry {
    /// Unique id (`[A-Za-z0-9-]{1,64}`).
    pub id: String,
    /// Epoch milliseconds.
    pub created_at: u64,
    /// Completed or failed.
    pub status: DictationHistoryStatus,
    /// Final text.
    pub text: String,
    /// Recognizer raw text when different from `text`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
    /// Failure reason when failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Provider that ran the dictation.
    pub provider: DictationHistoryProvider,
    /// Model id when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Duration in seconds.
    pub duration_seconds: f64,
    /// Starred entries survive automatic retention pruning.
    pub starred: bool,
    /// Delivery outcome when completed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<DictationHistoryOutcome>,
    /// Stored audio reference when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<StoredAudio>,
}

impl DictationHistoryEntry {
    /// Convert to the Settings-facing [`DictationHistoryItem`] (omitting the internal file name).
    #[must_use]
    pub fn to_item(&self) -> DictationHistoryItem {
        DictationHistoryItem {
            id: self.id.clone(),
            created_at: self.created_at,
            status: self.status,
            text: self.text.clone(),
            raw_text: self.raw_text.clone(),
            error: self.error.clone(),
            provider: self.provider,
            model_id: self.model_id.clone(),
            duration_seconds: self.duration_seconds,
            audio: self
                .audio
                .as_ref()
                .map(|a| DictationHistoryAudioMeta { mime_type: a.mime_type.as_str().to_owned(), bytes: a.bytes }),
            starred: self.starred,
            outcome: self.outcome,
        }
    }
}

/// Input record to insert or update in [`DictationHistoryStore`].
#[derive(Clone, Debug)]
pub struct DictationHistoryRecord {
    /// Unique id.
    pub id: String,
    /// Completed or failed.
    pub status: DictationHistoryStatus,
    /// Final text.
    pub text: String,
    /// Raw text before cleanup/dictionary.
    pub raw_text: Option<String>,
    /// Error message when failed.
    pub error: Option<String>,
    /// Provider.
    pub provider: DictationHistoryProvider,
    /// Model id.
    pub model_id: Option<String>,
    /// Recording duration in seconds.
    pub duration_seconds: f64,
    /// Delivery outcome when completed.
    pub outcome: Option<DictationHistoryOutcome>,
    /// Optional recording audio.
    pub audio: Option<DictationAudio>,
}

/// Validate a dictation history entry id (`^[A-Za-z0-9-]{1,64}$`).
#[must_use]
pub fn is_dictation_history_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Sniff WAV (`RIFF....WAVE`) or WebM (`0x1A 0x45 0xDF 0xA3`) from raw container bytes.
#[must_use]
pub fn sniff_dictation_audio(bytes: &[u8]) -> Option<DictationAudioMime> {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return Some(DictationAudioMime::Wav);
    }
    if bytes.len() >= 4 && bytes[0..4] == [0x1a, 0x45, 0xdf, 0xa3] {
        return Some(DictationAudioMime::Webm);
    }
    None
}

/// Validated capture report from the pill.
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedDictationCapture {
    /// Clamped non-negative duration in seconds.
    pub duration_seconds: f64,
    /// Trimmed, bounded cloud model id.
    pub model_id: Option<String>,
    /// Validated audio container when present and within upload limits.
    pub audio: Option<DictationAudio>,
}

/// Validate an untrusted capture report from the pill.
#[must_use]
pub fn parse_dictation_capture(
    duration_seconds: Option<f64>,
    model_id: Option<&str>,
    raw_audio: Option<&[u8]>,
) -> Option<ParsedDictationCapture> {
    let duration = duration_seconds?;
    if !duration.is_finite() || duration < 0.0 {
        return None;
    }
    let model_id = model_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(MAX_MODEL_ID_LENGTH).collect::<String>());
    let audio = raw_audio
        .filter(|b| !b.is_empty() && b.len() <= DICTATION_HISTORY_MAX_AUDIO_UPLOAD_BYTES)
        .and_then(|b| sniff_dictation_audio(b).map(|mime_type| DictationAudio { bytes: b.to_vec(), mime_type }));
    Some(ParsedDictationCapture { duration_seconds: duration.min(MAX_DURATION_SECONDS), model_id, audio })
}

/// Decode 16 kHz mono PCM16 samples from a WAV file.
///
/// # Errors
/// Rejects non-WAV containers, non-16 kHz/mono/16-bit formats, or empty/missing data chunks.
pub fn pcm16_from_dictation_wav(bytes: &[u8]) -> Result<Vec<i16>, String> {
    if sniff_dictation_audio(bytes) != Some(DictationAudioMime::Wav) {
        return Err("The saved recording isn't a WAV file.".into());
    }
    let mut offset = 12usize;
    let mut format: Option<(u16, u16, u32, u16)> = None;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size =
            u32::from_le_bytes([bytes[offset + 4], bytes[offset + 5], bytes[offset + 6], bytes[offset + 7]]) as usize;
        let body = offset + 8;
        if id == b"fmt " && size >= 16 && body + 16 <= bytes.len() {
            let codec = u16::from_le_bytes([bytes[body], bytes[body + 1]]);
            let channels = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
            let sample_rate = u32::from_le_bytes([bytes[body + 4], bytes[body + 5], bytes[body + 6], bytes[body + 7]]);
            let bits = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
            format = Some((codec, channels, sample_rate, bits));
        } else if id == b"data" {
            let Some((1, 1, 16_000, 16)) = format else {
                return Err("The saved recording isn't 16 kHz mono audio.".into());
            };
            let available = size.min(bytes.len().saturating_sub(body)) & !1;
            if available == 0 {
                return Err("The saved recording is empty.".into());
            }
            let mut samples = Vec::with_capacity(available / 2);
            for chunk in bytes[body..body + available].as_chunks::<2>().0 {
                samples.push(i16::from_le_bytes([chunk[0], chunk[1]]));
            }
            return Ok(samples);
        }
        offset = body.saturating_add(size).saturating_add(size % 2);
    }
    Err("The saved recording has no audio data.".into())
}

/// Limits applied during history pruning.
#[derive(Clone, Copy, Debug)]
pub struct PruneLimits {
    /// Maximum entries kept.
    pub max_entries: usize,
    /// Maximum total audio bytes kept.
    pub max_audio_bytes: u64,
}

impl Default for PruneLimits {
    fn default() -> Self {
        Self { max_entries: DICTATION_HISTORY_MAX_ENTRIES, max_audio_bytes: DICTATION_HISTORY_MAX_AUDIO_BYTES }
    }
}

/// Output of [`plan_dictation_history_prune`].
#[derive(Clone, Debug)]
pub struct PrunePlan {
    /// Kept entries sorted newest first.
    pub entries: Vec<DictationHistoryEntry>,
    /// Audio file names that must be deleted.
    pub removed_files: Vec<String>,
}

/// Plan which entries stay and which audio files should be deleted under `policy` and `limits`.
#[must_use]
pub fn plan_dictation_history_prune(
    entries: &[DictationHistoryEntry],
    policy: DictationHistoryPolicy,
    now_ms: u64,
    limits: PruneLimits,
) -> PrunePlan {
    let mut removed_files = Vec::new();
    let Some(window_ms) = dictation_history_retention_ms(policy.retention) else {
        for entry in entries {
            if let Some(audio) = &entry.audio {
                removed_files.push(audio.file.clone());
            }
        }
        return PrunePlan { entries: Vec::new(), removed_files };
    };
    let mut sorted = entries.to_vec();
    sorted.sort_by_key(|e| std::cmp::Reverse(e.created_at));
    let cutoff = now_ms.saturating_sub(window_ms);
    let mut kept = Vec::new();
    for mut entry in sorted {
        if !entry.starred && entry.created_at < cutoff {
            if let Some(audio) = entry.audio.take() {
                removed_files.push(audio.file);
            }
            continue;
        }
        if (policy.audio == DictationHistoryAudioPolicy::None
            || (policy.audio == DictationHistoryAudioPolicy::Failed
                && entry.status == DictationHistoryStatus::Completed
                && !entry.starred))
            && let Some(audio) = entry.audio.take()
        {
            removed_files.push(audio.file);
        }
        kept.push(entry);
    }

    if kept.len() > limits.max_entries {
        let mut excess = kept.len() - limits.max_entries;
        let mut evicted = vec![false; kept.len()];
        for starred_pass in [false, true] {
            for idx in (0..kept.len()).rev() {
                if excess == 0 {
                    break;
                }
                if kept[idx].starred != starred_pass || evicted[idx] {
                    continue;
                }
                evicted[idx] = true;
                if let Some(audio) = kept[idx].audio.take() {
                    removed_files.push(audio.file);
                }
                excess -= 1;
            }
        }
        let mut remaining = Vec::with_capacity(limits.max_entries);
        for (idx, entry) in kept.into_iter().enumerate() {
            if !evicted[idx] {
                remaining.push(entry);
            }
        }
        kept = remaining;
    }

    let mut audio_bytes: u64 = kept.iter().filter_map(|e| e.audio.as_ref().map(|a| a.bytes)).sum();
    for starred_pass in [false, true] {
        for entry in kept.iter_mut().rev() {
            if audio_bytes <= limits.max_audio_bytes {
                break;
            }
            if entry.starred != starred_pass {
                continue;
            }
            if let Some(audio) = entry.audio.take() {
                audio_bytes = audio_bytes.saturating_sub(audio.bytes);
                removed_files.push(audio.file);
            }
        }
    }

    PrunePlan { entries: kept, removed_files }
}

/// Dependencies for [`DictationHistoryStore`].
pub struct DictationHistoryStoreDeps {
    /// Directory holding `index.json` and `audio/`.
    pub directory: PathBuf,
    /// Clock returning epoch milliseconds.
    pub now: Arc<dyn Fn() -> u64 + Send + Sync>,
    /// Policy provider returning current retention + audio policy.
    pub policy: Arc<dyn Fn() -> DictationHistoryPolicy + Send + Sync>,
    /// Optional change listener invoked after mutations.
    pub on_change: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Pruning limits.
    pub limits: PruneLimits,
}

#[derive(Serialize)]
struct IndexFile<'a> {
    version: u32,
    entries: &'a [DictationHistoryEntry],
}

/// How often a history folder's index was written, under the lock every store of that folder takes.
type FolderWrites = Mutex<u64>;

/// The history folders with a store open in this process.
static FOLDERS: LazyLock<Mutex<HashMap<PathBuf, Weak<FolderWrites>>>> = LazyLock::new(Mutex::default);

fn folder_writes(directory: &Path) -> Arc<FolderWrites> {
    let mut folders = FOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(open) = folders.get(directory).and_then(Weak::upgrade) {
        return open;
    }
    folders.retain(|_, open| open.strong_count() > 0);
    let writes = Arc::default();
    folders.insert(directory.to_owned(), Arc::downgrade(&writes));
    writes
}

/// The index as a store last read or wrote it; `None` before it was opened.
#[derive(Default)]
struct Index {
    entries: Option<Vec<DictationHistoryEntry>>,
    /// The folder's write count at that time.
    seen: u64,
}

/// A store's index, with its folder locked for one operation.
struct OpenIndex<'a> {
    index: MutexGuard<'a, Index>,
    writes: MutexGuard<'a, u64>,
}

impl OpenIndex<'_> {
    fn entries(&self) -> Vec<DictationHistoryEntry> {
        self.index.entries.clone().unwrap_or_default()
    }

    /// Keeps what was just written, and lets the folder's other stores read it again.
    fn wrote(&mut self, entries: Vec<DictationHistoryEntry>) {
        *self.writes += 1;
        self.index.seen = *self.writes;
        self.index.entries = Some(entries);
    }
}

/// Serialized, atomic, private-permission dictation history store. Main has one for the whole app
/// (`dictation-history.ts`); here every store of a folder in this process takes turns, and reads
/// the index again after another one wrote it.
pub struct DictationHistoryStore {
    deps: DictationHistoryStoreDeps,
    writes: Arc<FolderWrites>,
    state: Mutex<Index>,
}

impl DictationHistoryStore {
    /// Create a history store with the given dependencies.
    #[must_use]
    pub fn new(deps: DictationHistoryStoreDeps) -> Self {
        Self { writes: folder_writes(&deps.directory), deps, state: Mutex::default() }
    }

    /// Locks the folder for one operation.
    fn lock(&self) -> Result<OpenIndex<'_>, String> {
        let writes = self.writes.lock().unwrap_or_else(PoisonError::into_inner);
        let mut index = self.state.lock().map_err(|_| "history lock poisoned".to_owned())?;
        if index.seen != *writes {
            index.entries = None;
        }
        Ok(OpenIndex { index, writes })
    }

    fn index_path(&self) -> PathBuf {
        self.deps.directory.join(INDEX_FILE)
    }

    fn audio_dir(&self) -> PathBuf {
        self.deps.directory.join(AUDIO_DIRECTORY)
    }

    fn set_dir_mode(path: &Path) -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        }
        #[cfg(not(unix))]
        drop(path);
        Ok(())
    }

    fn set_file_mode(path: &Path) -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        }
        #[cfg(not(unix))]
        drop(path);
        Ok(())
    }

    fn ensure_directories(&self) -> Result<(), String> {
        fs::create_dir_all(self.audio_dir()).map_err(|e| e.to_string())?;
        Self::set_dir_mode(&self.deps.directory)?;
        Self::set_dir_mode(&self.audio_dir())?;
        Ok(())
    }

    fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        let tmp = path.with_file_name(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));
        fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
        Self::set_file_mode(&tmp)?;
        fs::rename(&tmp, path).map_err(|e| {
            drop(fs::remove_file(&tmp));
            e.to_string()
        })?;
        Ok(())
    }

    fn set_aside_corrupt_index(&self) {
        let aside = self.deps.directory.join(format!("index.corrupt-{}.json", (self.deps.now)()));
        drop(fs::rename(self.index_path(), aside));
    }

    fn parse_entry(raw: &Value) -> Option<DictationHistoryEntry> {
        let obj = raw.as_object()?;
        let id = obj.get("id")?.as_str()?;
        if !is_dictation_history_id(id) {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let created_at = obj.get("createdAt")?.as_f64().filter(|v| v.is_finite() && *v >= 0.0)? as u64;
        let status = match obj.get("status")?.as_str()? {
            "completed" => DictationHistoryStatus::Completed,
            "failed" => DictationHistoryStatus::Failed,
            _ => return None,
        };
        let provider = match obj.get("provider")?.as_str()? {
            "local" => DictationHistoryProvider::Local,
            "openai" => DictationHistoryProvider::Openai,
            "gemini" => DictationHistoryProvider::Gemini,
            _ => return None,
        };
        let duration_seconds = obj.get("durationSeconds")?.as_f64().filter(|v| v.is_finite() && *v >= 0.0)?;
        let text = obj.get("text").and_then(Value::as_str).unwrap_or("").chars().take(MAX_TEXT_LENGTH).collect();
        let raw_text = obj
            .get("rawText")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(MAX_TEXT_LENGTH).collect());
        let error = if status == DictationHistoryStatus::Failed {
            obj.get("error")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(MAX_ERROR_LENGTH).collect())
        } else {
            None
        };
        let model_id = obj
            .get("modelId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(MAX_MODEL_ID_LENGTH).collect());
        let outcome = match obj.get("outcome").and_then(Value::as_str) {
            Some("pasted") => Some(DictationHistoryOutcome::Pasted),
            Some("copied") => Some(DictationHistoryOutcome::Copied),
            _ => None,
        };
        let audio = obj.get("audio").and_then(Value::as_object).and_then(|a| {
            let mime_type = match a.get("mimeType")?.as_str()? {
                "audio/wav" => DictationAudioMime::Wav,
                "audio/webm" => DictationAudioMime::Webm,
                _ => return None,
            };
            let expected_file = format!("{id}.{}", mime_type.extension());
            if a.get("file")?.as_str()? != expected_file {
                return None;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let bytes = a.get("bytes")?.as_f64().filter(|v| v.is_finite() && v.fract() == 0.0 && *v > 0.0)? as u64;
            Some(StoredAudio { file: expected_file, mime_type, bytes })
        });
        Some(DictationHistoryEntry {
            id: id.to_owned(),
            created_at,
            status,
            text,
            raw_text,
            error,
            provider,
            model_id,
            duration_seconds: duration_seconds.min(MAX_DURATION_SECONDS),
            starred: obj.get("starred") == Some(&Value::Bool(true)),
            outcome,
            audio,
        })
    }

    fn read_index(&self) -> Result<Vec<DictationHistoryEntry>, String> {
        let text = match fs::read_to_string(self.index_path()) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.to_string()),
        };
        let Ok(parsed) = aiden_json::parse(&text) else {
            self.set_aside_corrupt_index();
            return Ok(Vec::new());
        };
        let Some(entries_arr) = parsed.get("entries").and_then(Value::as_array) else {
            self.set_aside_corrupt_index();
            return Ok(Vec::new());
        };
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for raw in entries_arr {
            if let Some(entry) = Self::parse_entry(raw)
                && seen.insert(entry.id.clone())
            {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    fn reconcile_audio(&self, entries: Vec<DictationHistoryEntry>) -> Vec<DictationHistoryEntry> {
        let names: Vec<String> = fs::read_dir(self.audio_dir())
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().and_then(|d| d.file_name().into_string().ok()))
            .collect();
        let present: HashSet<String> = names.iter().cloned().collect();
        let mut referenced = HashSet::new();
        let mut out = Vec::with_capacity(entries.len());
        for mut entry in entries {
            if let Some(audio) = &mut entry.audio {
                let path = self.audio_dir().join(&audio.file);
                if present.contains(&audio.file)
                    && let Ok(meta) = fs::metadata(&path)
                    && meta.is_file()
                    && meta.len() > 0
                {
                    audio.bytes = meta.len();
                    referenced.insert(audio.file.clone());
                } else {
                    entry.audio = None;
                }
            }
            out.push(entry);
        }
        for name in names {
            if !referenced.contains(&name) {
                let target = self.audio_dir().join(&name);
                drop(if target.is_dir() { fs::remove_dir_all(&target) } else { fs::remove_file(&target) });
            }
        }
        out
    }

    fn wipe(&self) {
        drop(fs::remove_dir_all(&self.deps.directory));
    }

    fn commit_locked(
        &self,
        slot: &mut OpenIndex<'_>,
        next: Vec<DictationHistoryEntry>,
        policy: DictationHistoryPolicy,
        removed_files: Vec<String>,
    ) -> Result<(), String> {
        if policy.retention == DictationHistoryRetention::Off {
            self.wipe();
            slot.wrote(Vec::new());
            return Ok(());
        }
        let plan = plan_dictation_history_prune(&next, policy, (self.deps.now)(), self.deps.limits);
        self.ensure_directories()?;
        let payload = serde_json::to_vec_pretty(&IndexFile { version: INDEX_VERSION, entries: &plan.entries })
            .map_err(|e| e.to_string())?;
        Self::write_file_atomic(&self.index_path(), &payload)?;
        let still_referenced: HashSet<String> =
            plan.entries.iter().filter_map(|e| e.audio.as_ref().map(|a| a.file.clone())).collect();
        let mut to_delete: HashSet<String> = removed_files.into_iter().collect();
        to_delete.extend(plan.removed_files);
        for file in to_delete {
            if !still_referenced.contains(&file) {
                drop(fs::remove_file(self.audio_dir().join(file)));
            }
        }
        slot.wrote(plan.entries);
        Ok(())
    }

    fn ensure_open_locked(&self, slot: &mut OpenIndex<'_>) -> Result<DictationHistoryPolicy, String> {
        let policy = (self.deps.policy)();
        if slot.index.entries.is_some() {
            return Ok(policy);
        }
        if policy.retention == DictationHistoryRetention::Off {
            self.wipe();
            slot.wrote(Vec::new());
            return Ok(policy);
        }
        self.ensure_directories()?;
        let loaded = self.reconcile_audio(self.read_index()?);
        self.commit_locked(slot, loaded, policy, Vec::new())?;
        Ok(policy)
    }

    fn notify_change(&self) {
        if let Some(cb) = &self.deps.on_change {
            cb();
        }
    }

    /// List all entries newest first.
    ///
    /// # Errors
    /// Propagates filesystem or lock errors.
    pub fn list(&self) -> Result<Vec<DictationHistoryItem>, String> {
        let mut slot = self.lock()?;
        let _policy = self.ensure_open_locked(&mut slot)?;
        let mut entries = slot.entries();
        entries.sort_by_key(|e| std::cmp::Reverse(e.created_at));
        Ok(entries.iter().map(DictationHistoryEntry::to_item).collect())
    }

    /// Fetch one persisted entry by id.
    ///
    /// # Errors
    /// Propagates filesystem or lock errors.
    pub fn get(&self, id: &str) -> Result<Option<DictationHistoryEntry>, String> {
        let mut slot = self.lock()?;
        let _policy = self.ensure_open_locked(&mut slot)?;
        Ok(slot.entries().into_iter().find(|e| e.id == id))
    }

    /// Read saved recording bytes for `id`.
    ///
    /// # Errors
    /// Propagates filesystem or lock errors.
    pub fn read_audio(&self, id: &str) -> Result<Option<DictationAudio>, String> {
        let mut slot = self.lock()?;
        let _policy = self.ensure_open_locked(&mut slot)?;
        let Some(audio) = slot.entries().into_iter().find(|e| e.id == id).and_then(|e| e.audio) else {
            return Ok(None);
        };
        match fs::read(self.audio_dir().join(&audio.file)) {
            Ok(bytes) => Ok(Some(DictationAudio { bytes, mime_type: audio.mime_type })),
            Err(_) => Ok(None),
        }
    }

    /// Insert or replace one dictation record. Returns `false` when History is off.
    ///
    /// # Errors
    /// Rejects invalid ids or propagates filesystem errors.
    pub fn record(&self, input: DictationHistoryRecord) -> Result<bool, String> {
        if !is_dictation_history_id(&input.id) {
            return Err("Invalid dictation history id.".into());
        }
        let changed = {
            let mut slot = self.lock()?;
            let policy = self.ensure_open_locked(&mut slot)?;
            if policy.retention == DictationHistoryRetention::Off {
                return Ok(false);
            }
            let entries = slot.entries();
            let existing = entries.iter().find(|e| e.id == input.id).cloned();
            let text: String = input.text.chars().take(MAX_TEXT_LENGTH).collect();
            let raw_text = input
                .raw_text
                .map(|r| r.chars().take(MAX_TEXT_LENGTH).collect::<String>())
                .filter(|r| !r.is_empty() && r != &text);
            let error = if input.status == DictationHistoryStatus::Failed {
                Some(input.error.unwrap_or_else(|| "Dictation failed.".into()).chars().take(MAX_ERROR_LENGTH).collect())
            } else {
                None
            };
            let outcome = if input.status == DictationHistoryStatus::Completed { input.outcome } else { None };
            let model_id = input
                .model_id
                .map(|m| m.chars().take(MAX_MODEL_ID_LENGTH).collect::<String>())
                .filter(|m| !m.is_empty());

            let mut removed_files = Vec::new();
            let wants_audio = input.audio.is_some()
                && (policy.audio == DictationHistoryAudioPolicy::All
                    || (policy.audio == DictationHistoryAudioPolicy::Failed
                        && input.status == DictationHistoryStatus::Failed));
            let audio = if wants_audio && let Some(audio) = input.audio {
                let file = format!("{}.{}", input.id, audio.mime_type.extension());
                self.ensure_directories()?;
                Self::write_file_atomic(&self.audio_dir().join(&file), &audio.bytes)?;
                if let Some(prev) = existing.as_ref().and_then(|e| e.audio.as_ref())
                    && prev.file != file
                {
                    removed_files.push(prev.file.clone());
                }
                Some(StoredAudio { file, mime_type: audio.mime_type, bytes: audio.bytes.len() as u64 })
            } else {
                existing.as_ref().and_then(|e| e.audio.clone())
            };

            let entry = DictationHistoryEntry {
                id: input.id.clone(),
                created_at: existing.as_ref().map_or_else(|| (self.deps.now)(), |e| e.created_at),
                status: input.status,
                text,
                raw_text,
                error,
                provider: input.provider,
                model_id,
                duration_seconds: input.duration_seconds.clamp(0.0, MAX_DURATION_SECONDS),
                starred: existing.as_ref().is_some_and(|e| e.starred),
                outcome,
                audio,
            };
            let mut next: Vec<DictationHistoryEntry> = entries.into_iter().filter(|e| e.id != input.id).collect();
            next.push(entry);
            self.commit_locked(&mut slot, next, policy, removed_files)?;
            true
        };
        if changed {
            self.notify_change();
        }
        Ok(changed)
    }

    fn update_entry<F>(&self, id: &str, change: F) -> Result<bool, String>
    where
        F: FnOnce(&DictationHistoryEntry) -> DictationHistoryEntry,
    {
        let updated = {
            let mut slot = self.lock()?;
            let policy = self.ensure_open_locked(&mut slot)?;
            let mut entries = slot.entries();
            let Some(idx) = entries.iter().position(|e| e.id == id) else {
                return Ok(false);
            };
            entries[idx] = change(&entries[idx]);
            self.commit_locked(&mut slot, entries, policy, Vec::new())?;
            true
        };
        if updated {
            self.notify_change();
        }
        Ok(updated)
    }

    /// Mark a retried entry as completed and copied.
    ///
    /// # Errors
    /// Propagates filesystem or lock errors.
    pub fn complete_retry(
        &self,
        id: &str,
        text: &str,
        raw_text: Option<&str>,
        provider: DictationHistoryProvider,
        model_id: Option<&str>,
    ) -> Result<(), String> {
        let _updated = self.update_entry(id, |entry| {
            let text_clean: String = text.chars().take(MAX_TEXT_LENGTH).collect();
            let mut next = entry.clone();
            next.status = DictationHistoryStatus::Completed;
            next.text = text_clean;
            next.outcome = Some(DictationHistoryOutcome::Copied);
            next.provider = provider;
            next.error = None;
            next.raw_text =
                raw_text.filter(|r| !r.is_empty() && *r != text).map(|r| r.chars().take(MAX_TEXT_LENGTH).collect());
            next.model_id = model_id.filter(|m| !m.is_empty()).map(|m| m.chars().take(MAX_MODEL_ID_LENGTH).collect());
            next
        })?;
        Ok(())
    }

    /// Record a failed retry reason on a failed entry.
    ///
    /// # Errors
    /// Propagates filesystem or lock errors.
    pub fn fail_retry(&self, id: &str, error: &str) -> Result<(), String> {
        let _updated = self.update_entry(id, |entry| {
            if entry.status == DictationHistoryStatus::Failed {
                let mut next = entry.clone();
                next.error = Some(error.chars().take(MAX_ERROR_LENGTH).collect());
                next
            } else {
                entry.clone()
            }
        })?;
        Ok(())
    }

    /// Star or unstar an entry.
    ///
    /// # Errors
    /// Propagates filesystem or lock errors.
    pub fn set_starred(&self, id: &str, starred: bool) -> Result<bool, String> {
        self.update_entry(id, |entry| {
            let mut next = entry.clone();
            next.starred = starred;
            next
        })
    }

    /// Delete a single entry and its recording.
    ///
    /// # Errors
    /// Propagates filesystem or lock errors.
    pub fn delete(&self, id: &str) -> Result<bool, String> {
        let removed = {
            let mut slot = self.lock()?;
            let policy = self.ensure_open_locked(&mut slot)?;
            let entries = slot.entries();
            let Some(pos) = entries.iter().position(|e| e.id == id) else {
                return Ok(false);
            };
            let removed_files = entries[pos].audio.as_ref().map(|a| a.file.clone()).into_iter().collect();
            let next: Vec<_> = entries.into_iter().filter(|e| e.id != id).collect();
            self.commit_locked(&mut slot, next, policy, removed_files)?;
            true
        };
        if removed {
            self.notify_change();
        }
        Ok(removed)
    }

    /// Remove every entry and recording, starred ones included.
    ///
    /// # Errors
    /// Propagates filesystem or lock errors.
    pub fn clear(&self) -> Result<(), String> {
        {
            let mut slot = self.lock()?;
            let policy = self.ensure_open_locked(&mut slot)?;
            let removed_files: Vec<String> =
                slot.entries().into_iter().filter_map(|e| e.audio.map(|a| a.file)).collect();
            self.commit_locked(&mut slot, Vec::new(), policy, removed_files)?;
        }
        self.notify_change();
        Ok(())
    }

    /// Apply current retention and audio policy immediately.
    ///
    /// # Errors
    /// Propagates filesystem or lock errors.
    pub fn prune(&self) -> Result<(), String> {
        {
            let mut slot = self.lock()?;
            let policy = self.ensure_open_locked(&mut slot)?;
            let entries = slot.entries();
            self.commit_locked(&mut slot, entries, policy, Vec::new())?;
        }
        self.notify_change();
        Ok(())
    }
}

/// Resolved voice provider for a History retry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetryVoice {
    /// On-device local model.
    Local {
        /// Local catalog model id.
        model_id: String,
    },
    /// OpenAI cloud transcription.
    Openai,
    /// Google Gemini cloud transcription.
    Gemini,
    /// Provider needs setup.
    NeedsSetup(String),
}

/// Dependencies for [`retry_dictation_history`].
pub trait DictationHistoryRetryDeps {
    /// Fetch entry metadata.
    fn get_entry(&self, id: &str) -> Result<Option<DictationHistoryEntry>, String>;
    /// Read entry audio.
    fn read_audio(&self, id: &str) -> Result<Option<DictationAudio>, String>;
    /// Mark entry completed after retry.
    fn complete_retry(
        &mut self,
        id: &str,
        text: &str,
        raw_text: Option<&str>,
        provider: DictationHistoryProvider,
        model_id: Option<&str>,
    ) -> Result<(), String>;
    /// Record retry failure on entry.
    fn fail_retry(&mut self, id: &str, error: &str) -> Result<(), String>;
    /// Resolve active voice provider.
    fn resolve_voice(&mut self) -> Result<RetryVoice, String>;
    /// Run on-device transcription on 16 kHz mono PCM16.
    fn transcribe_local(&mut self, pcm: &[i16], model_id: &str) -> Result<String, String>;
    /// Run one cloud transcription request (`audio_base64`, `mime_type`, `provider`).
    fn transcribe_cloud(
        &mut self,
        audio_base64: &str,
        mime_type: &str,
        provider: DictationHistoryProvider,
    ) -> Result<String, String>;
    /// Apply user dictionary (never LLM cleanup).
    fn apply_dictionary(&self, text: &str) -> String;
    /// Write final text to clipboard.
    fn write_clipboard(&mut self, text: &str);
    /// Active cloud model id for metadata.
    fn cloud_model_id(&self, provider: DictationHistoryProvider) -> Option<String>;
}

/// Re-transcribe a saved recording with the current voice provider, apply the
/// dictionary, copy to clipboard, and update the entry.
///
/// # Errors
/// Validates id/entry/audio/provider and propagates transcription errors (recording them on the entry).
pub fn retry_dictation_history<D: DictationHistoryRetryDeps>(
    deps: &mut D,
    id: &str,
    decoded_wav: Option<&[u8]>,
) -> Result<String, String> {
    if !is_dictation_history_id(id) {
        return Err("Invalid dictation history id.".into());
    }
    if deps.get_entry(id)?.is_none() {
        return Err("This dictation is no longer in History.".into());
    }
    let Some(audio) = deps.read_audio(id)? else {
        return Err(NO_SAVED_RECORDING_MESSAGE.into());
    };
    let voice = deps.resolve_voice()?;
    if let RetryVoice::NeedsSetup(msg) = voice {
        return Err(msg);
    }

    let result = (|| -> Result<String, String> {
        let wav_bytes: Option<&[u8]> = if audio.mime_type == DictationAudioMime::Wav {
            Some(&audio.bytes)
        } else {
            decoded_wav.filter(|b| {
                b.len() <= DICTATION_HISTORY_MAX_AUDIO_UPLOAD_BYTES
                    && sniff_dictation_audio(b) == Some(DictationAudioMime::Wav)
            })
        };

        let (raw_text, provider, model_id) = match &voice {
            RetryVoice::Local { model_id } => {
                let Some(wav) = wav_bytes else {
                    return Err(NEEDS_DECODED_AUDIO_MESSAGE.into());
                };
                let pcm = pcm16_from_dictation_wav(wav)?;
                let raw = deps.transcribe_local(&pcm, model_id)?;
                (raw, DictationHistoryProvider::Local, Some(model_id.clone()))
            }
            RetryVoice::Openai | RetryVoice::Gemini => {
                let provider = if matches!(voice, RetryVoice::Openai) {
                    DictationHistoryProvider::Openai
                } else {
                    DictationHistoryProvider::Gemini
                };
                let wav_seconds = wav_bytes
                    .map_or(0.0, |w| (w.len().saturating_sub(44) as f64) / 2.0 / (CLOUD_CHUNK_SAMPLE_RATE as f64));
                let raw = if let Some(wav) = wav_bytes
                    && wav_seconds > (CLOUD_CHUNK_THRESHOLD_SECONDS as f64)
                {
                    let pcm = pcm16_from_dictation_wav(wav)?;
                    let chunks = plan_cloud_chunks(&pcm, CLOUD_CHUNK_SAMPLE_RATE);
                    let mut parts = Vec::with_capacity(chunks.len());
                    for chunk in chunks {
                        #[allow(clippy::cast_possible_truncation)]
                        let chunk_wav =
                            encode_mono_int16_wav(&pcm[chunk.start..chunk.end], CLOUD_CHUNK_SAMPLE_RATE as u32);
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&chunk_wav);
                        let piece = match deps.transcribe_cloud(&b64, "audio/wav", provider) {
                            Ok(t) => t,
                            Err(err) if is_retryable_cloud_failure(&err) => {
                                deps.transcribe_cloud(&b64, "audio/wav", provider)?
                            }
                            Err(err) => return Err(err),
                        };
                        let trimmed = piece.trim();
                        if !trimmed.is_empty() {
                            parts.push(trimmed.to_owned());
                        }
                    }
                    parts.join(" ")
                } else {
                    let (upload_bytes, upload_mime) = if provider == DictationHistoryProvider::Openai {
                        (audio.bytes.as_slice(), audio.mime_type.as_str())
                    } else if let Some(wav) = wav_bytes {
                        (wav, "audio/wav")
                    } else {
                        return Err(NEEDS_DECODED_AUDIO_MESSAGE.into());
                    };
                    let b64 = base64::engine::general_purpose::STANDARD.encode(upload_bytes);
                    deps.transcribe_cloud(&b64, upload_mime, provider)?
                };
                let model = deps.cloud_model_id(provider);
                (raw, provider, model)
            }
            RetryVoice::NeedsSetup(msg) => return Err(msg.clone()),
        };

        let raw: String = raw_text.trim().chars().take(MAX_TEXT_LENGTH).collect();
        if raw.is_empty() {
            return Err("No speech detected.".into());
        }
        let corrected = deps.apply_dictionary(&raw);
        let corrected_trimmed = corrected.trim();
        let text = if corrected_trimmed.is_empty() {
            raw.clone()
        } else {
            corrected_trimmed.chars().take(MAX_TEXT_LENGTH).collect()
        };
        deps.write_clipboard(&text);
        deps.complete_retry(id, &text, Some(&raw), provider, model_id.as_deref())?;
        Ok(text)
    })();

    if let Err(err) = &result {
        let msg = if err.trim().is_empty() { "Retry failed." } else { err.trim() };
        drop(deps.fail_retry(id, msg));
    }
    result
}

/// The six IPC channel names for dictation history (`main/handlers/dictation-history.ts`).
pub const DICTATION_HISTORY_CHANNELS: [&str; 6] = [
    "dictation:historyAudio",
    "dictation:historyClear",
    "dictation:historyDelete",
    "dictation:historyList",
    "dictation:historyRetry",
    "dictation:historyStar",
];

/// Validate and dispatch a dictation history IPC call, enforcing main-window ownership
/// and argument validation before touching the store.
///
/// # Errors
/// Rejects non-main-window senders, invalid ids, or invalid argument shapes.
pub fn dispatch_dictation_history_channel<F>(
    channel: &str,
    is_main_window: bool,
    args: &[Value],
    mut exec: F,
) -> Result<Value, String>
where
    F: FnMut(&str, Option<&str>, Option<bool>) -> Result<Value, String>,
{
    if !DICTATION_HISTORY_CHANNELS.contains(&channel) {
        return Err(format!("Unknown channel: {channel}"));
    }
    if !is_main_window {
        return Err("Dictation history needs the active window.".into());
    }
    fn require_id(arg: Option<&Value>) -> Result<&str, String> {
        let id = arg.and_then(Value::as_str).ok_or_else(|| "Invalid dictation history id.".to_owned())?;
        if !is_dictation_history_id(id) {
            return Err("Invalid dictation history id.".into());
        }
        Ok(id)
    }
    match channel {
        "dictation:historyList" | "dictation:historyClear" => exec(channel, None, None),
        "dictation:historyAudio" | "dictation:historyDelete" | "dictation:historyRetry" => {
            let id = require_id(args.first())?;
            exec(channel, Some(id), None)
        }
        "dictation:historyStar" => {
            let id = require_id(args.first())?;
            let starred = args.get(1).and_then(Value::as_bool).ok_or_else(|| "Invalid star value.".to_owned())?;
            exec(channel, Some(id), Some(starred))
        }
        _ => Err(format!("Unknown channel: {channel}")),
    }
}

/// Helper to build a JSON object from key-value pairs for tests/handlers.
#[must_use]
pub fn audio_to_value(audio: &DictationAudio) -> Value {
    let mut obj = Object::new();
    obj.insert("mimeType", Value::from(audio.mime_type.as_str()));
    obj.insert("bytes", Value::Array(audio.bytes.iter().map(|&b| Value::from(i64::from(b))).collect()));
    Value::Object(obj)
}
