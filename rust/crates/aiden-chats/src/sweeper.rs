//! Unused chat-image cleanup (`sweepUnusedImages` in `main/services/chat-store-core.ts`).
//!
//! Image files are content-addressed and shared by copied and forked chats, so a file is removed
//! only when no file in the chats folder names its hash — chat payloads, staged writes and
//! quarantined payloads alike — and it has not been stored or referenced for a grace window. A
//! delete or clear drops a marker (`.sweep-needed`) before and after its write, so a sweep that
//! overlapped it never uses up its cleanup.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::Clock;

use crate::images::{ChatImageStore, ChatImageSweepOptions};
use crate::triage::{SystemTriageTimer, TriageTimer};

/// `.sweep-needed`.
pub const IMAGE_SWEEP_MARKER: &str = ".sweep-needed";
/// `IMAGE_SWEEP_GRACE_MS`: a day.
pub const IMAGE_SWEEP_GRACE_MS: u64 = 24 * 60 * 60 * 1_000;
/// `imageSweepDelayMs` in `main/services/chat-store.ts`: two minutes after a delete or clear,
/// and once after startup.
pub const APP_IMAGE_SWEEP_DELAY_MS: u64 = 2 * 60 * 1_000;
/// `IMAGE_SWEEP_MAX_RETRY_MS`: an hour.
pub const IMAGE_SWEEP_MAX_RETRY_MS: u64 = 60 * 60 * 1_000;

/// `sweepUnusedImages`' answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SweepOutcome {
    /// Image files removed.
    pub removed: usize,
    /// How soon the next sweep is due, when unused files wait out their grace.
    pub next_due_in_ms: Option<u64>,
    /// A chats file could not be read, so nothing was known to be unused.
    pub incomplete: bool,
}

/// The image sweep: the chats folder, the image store and the timers that drive it.
pub struct ImageSweeper {
    chats_dir: PathBuf,
    ids: Arc<dyn aiden_core::IdSource>,
    images: Arc<ChatImageStore>,
    clock: Arc<dyn Clock>,
    grace_ms: u64,
    /// `imageSweepDelayMs`: unset means only explicit sweeps run.
    delay_ms: Option<u64>,
    timer: Arc<dyn TriageTimer>,
    /// When a write in this process started referring to a hash (`imageReferencedAt`).
    referenced_at: Arc<Mutex<HashMap<String, i64>>>,
    timer_handle: Mutex<Option<u64>>,
    running: Mutex<bool>,
    retry_ms: Mutex<Option<u64>>,
    self_ref: std::sync::Weak<ImageSweeper>,
}

impl ImageSweeper {
    /// A sweeper over `chats_dir`.
    pub fn new(
        chats_dir: impl Into<PathBuf>,
        images: Arc<ChatImageStore>,
        clock: Arc<dyn Clock>,
        grace_ms: Option<u64>,
        delay_ms: Option<u64>,
        timer: Option<Arc<dyn TriageTimer>>,
        ids: Option<Arc<dyn aiden_core::IdSource>>,
    ) -> Arc<Self> {
        Arc::new_cyclic(|self_ref| Self {
            chats_dir: chats_dir.into(),
            ids: ids.unwrap_or_else(|| Arc::new(aiden_core::RandomIds)),
            images,
            clock,
            grace_ms: grace_ms.unwrap_or(IMAGE_SWEEP_GRACE_MS),
            delay_ms,
            timer: timer.unwrap_or_else(|| Arc::new(SystemTriageTimer::default())),
            referenced_at: Arc::default(),
            timer_handle: Mutex::default(),
            running: Mutex::default(),
            retry_ms: Mutex::default(),
            self_ref: self_ref.clone(),
        })
    }

    /// The image store.
    pub fn images(&self) -> &ChatImageStore {
        &self.images
    }

    /// `imageReferencedAt.set(sha256, Date.now())`.
    pub fn note_reference(&self, sha256: &str) {
        self.referenced_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(sha256.to_owned(), self.clock.now_ms());
    }

    fn images_directory(&self) -> PathBuf {
        self.chats_dir.join(crate::images::CHAT_IMAGES_DIRECTORY)
    }

    fn marker_path(&self) -> PathBuf {
        self.images_directory().join(IMAGE_SWEEP_MARKER)
    }

    /// `markImageSweepNeeded`: a unique mark per write.
    pub fn mark_needed(&self) -> io::Result<()> {
        let marker = self.marker_path();
        let body = format!("{} {}", self.clock.now_ms(), self.ids.uuid());
        let written = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&marker)
            .and_then(|mut file| file.write_all(body.as_bytes()));
        match written {
            Ok(()) => Ok(()),
            // No images folder means no image files to clean up.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// `referencedImageHashes`: every hash named by any file in the chats folder.
    fn referenced_hashes(&self) -> io::Result<Option<HashSet<String>>> {
        let mut referenced = HashSet::new();
        for entry in fs::read_dir(&self.chats_dir)? {
            let entry = entry?;
            let Ok(kind) = entry.file_type() else { continue };
            if !kind.is_file() {
                continue;
            }
            let text = match fs::read(entry.path()) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return Ok(None),
            };
            for hash in stored_image_hashes(&text) {
                referenced.insert(hash);
            }
        }
        Ok(Some(referenced))
    }

    /// `sweepUnusedImages({ onlyWhenNeeded })`.
    pub fn sweep(&self, only_when_needed: bool) -> io::Result<SweepOutcome> {
        let marker = self.marker_path();
        let mark = match fs::read_to_string(&marker) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if only_when_needed && mark.is_none() {
            return Ok(SweepOutcome::default());
        }
        if fs::metadata(self.images_directory()).is_err() {
            return Ok(SweepOutcome::default());
        }
        let Some(referenced) = self.referenced_hashes()? else {
            return Ok(SweepOutcome { removed: 0, next_due_in_ms: None, incomplete: mark.is_some() });
        };
        let started_at = self.clock.now_ms();
        let grace = self.grace_ms;
        // `isProtected` reads the live map and clock, like TS: a write that starts referring to a
        // hash while this sweep runs keeps its file.
        let is_protected = {
            let referenced_at = self.referenced_at.clone();
            let clock = self.clock.clone();
            Arc::new(move |sha256: &str| {
                let at = referenced_at.lock().unwrap_or_else(PoisonError::into_inner).get(sha256).copied();
                at.is_some_and(|at| clock.now_ms() - at < grace as i64)
            }) as Arc<dyn Fn(&str) -> bool + Send + Sync>
        };
        let result = self
            .images
            .sweep(&referenced, &ChatImageSweepOptions { grace_ms: grace, is_protected: Some(is_protected) })
            .map_err(io::Error::other)?;
        {
            let mut referenced_at = self.referenced_at.lock().unwrap_or_else(PoisonError::into_inner);
            referenced_at.retain(|_, at| started_at - *at < grace as i64);
        }
        // Keep the marker while unused files wait out their grace, or when a delete marked it
        // again during this sweep.
        if let Some(mark) = mark
            && result.deferred == 0
        {
            let current = fs::read_to_string(&marker).ok();
            if current.as_deref() == Some(mark.as_str()) {
                fs::remove_file(&marker).ok();
            }
        }
        Ok(SweepOutcome { removed: result.removed, next_due_in_ms: result.next_due_in_ms, incomplete: false })
    }

    /// `afterChatImagesDropped`: leave a marker and ask for a sweep.
    pub fn after_chat_images_dropped(&self) {
        self.mark_needed().ok();
        self.schedule(None);
    }

    /// Drops the planned sweep: quitting does not wait for it, and its marker brings it back.
    pub fn stop(&self) {
        self.clear_timer();
    }

    fn clear_timer(&self) {
        let handle = self.timer_handle.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(handle) = handle {
            self.timer.clear(handle);
        }
    }

    /// `scheduleImageSweep(afterMs)`: sweep after the usual delay (or `after_ms`).
    pub fn schedule(&self, after_ms: Option<u64>) {
        let Some(delay) = self.delay_ms else { return };
        self.clear_timer();
        let weak = self.self_ref.clone();
        let ms = after_ms.unwrap_or(delay);
        let callback: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(sweeper) = weak.upgrade() {
                *sweeper.timer_handle.lock().unwrap_or_else(PoisonError::into_inner) = None;
                sweeper.run_scheduled();
            }
        });
        let handle = self.timer.set(callback, ms);
        *self.timer_handle.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
    }

    fn run_scheduled(&self) {
        let delay = self.delay_ms.unwrap_or(0);
        let running = {
            let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
            if *running {
                true
            } else {
                *running = true;
                false
            }
        };
        if running {
            // A sweep is already running; check again after the usual delay.
            self.schedule(None);
            return;
        }
        let result = self.sweep(true).unwrap_or(SweepOutcome { removed: 0, next_due_in_ms: None, incomplete: true });
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) = false;
        // A sweep that could not finish keeps its marker; try again later, waiting twice as long
        // each time (up to an hour).
        let retry = if result.incomplete {
            let mut retry_ms = self.retry_ms.lock().unwrap_or_else(PoisonError::into_inner);
            let previous = retry_ms.unwrap_or(delay / 2);
            let next = delay.max(previous.saturating_mul(2)).min(IMAGE_SWEEP_MAX_RETRY_MS);
            *retry_ms = Some(next);
            Some(next)
        } else {
            *self.retry_ms.lock().unwrap_or_else(PoisonError::into_inner) = None;
            None
        };
        if let Some(next) = retry.or(result.next_due_in_ms)
            && self.timer_handle.lock().unwrap_or_else(PoisonError::into_inner).is_none()
        {
            self.schedule(Some(delay.max(next)));
        }
    }
}

/// `STORED_IMAGE_HASH`: `"sha256"\s*:\s*"([0-9a-f]{64})"`.
fn stored_image_hashes(text: &str) -> Vec<String> {
    let mut hashes = Vec::new();
    let bytes = text.as_bytes();
    let needle = b"\"sha256\"";
    let mut index = 0;
    while let Some(at) = find_from(bytes, needle, index) {
        let mut cursor = at + needle.len();
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t' | b'\n' | b'\r') {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b':') {
            index = at + 1;
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t' | b'\n' | b'\r') {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'"') {
            index = at + 1;
            continue;
        }
        cursor += 1;
        let start = cursor;
        let mut end = cursor;
        while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
            end += 1;
        }
        let candidate = &text[start.min(text.len())..end.min(text.len())];
        if bytes.get(end) == Some(&b'"') && candidate.len() == 64 && crate::images::is_image_sha256(candidate) {
            hashes.push(candidate.to_owned());
            index = end + 1;
        } else {
            index = at + 1;
        }
    }
    hashes
}

fn find_from(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > haystack.len() {
        return None;
    }
    haystack[from..].windows(needle.len()).position(|window| window == needle).map(|at| at + from)
}

/// True when `path` is the sweep marker.
pub fn is_sweep_marker(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == IMAGE_SWEEP_MARKER)
}
