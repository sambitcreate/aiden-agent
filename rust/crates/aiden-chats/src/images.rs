//! Content-addressed image files beside the chats (`main/services/chat-image-store.ts`).
//!
//! A chat file keeps each image's id, name, type, size, pixel size and the SHA-256 of its bytes;
//! the bytes live once in `chats/images/<2 hex>/<sha256>`. A file is published with an exclusive
//! hard link, so two writers of the same image (this app and the Electron build) never replace
//! each other. Removing files is the sweep's job, which is not ported in v0.1: the Rust app
//! never deletes an image file.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use aiden_core::{Clock, SystemClock};
use aiden_fs::{DurableIo, RealIo, StoreError, WriteAtomic, write_file_atomic};

/// `CHAT_IMAGES_DIRECTORY`.
pub const CHAT_IMAGES_DIRECTORY: &str = "images";

/// `isImageSha256`: 64 lowercase hex digits.
pub fn is_image_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `imageSha256(bytes)`.
pub fn image_sha256(bytes: &[u8]) -> String {
    aiden_fs::sha256::sha256_hex(bytes)
}

/// Errors from the image store.
#[derive(Debug, thiserror::Error)]
pub enum ImageStoreError {
    /// `Invalid image hash.`
    #[error("Invalid image hash.")]
    InvalidHash,
    /// A filesystem failure.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// A durable-write failure.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// `createChatImageStore(resolveChatsDir, io)`.
pub struct ChatImageStore {
    chats_dir: PathBuf,
    io: Arc<dyn DurableIo>,
    clock: Arc<dyn Clock>,
    durable_directories: Mutex<HashSet<PathBuf>>,
    durable_images: Mutex<HashSet<String>>,
    put_queues: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    puts_in_flight: Mutex<HashMap<String, usize>>,
    removals: Mutex<HashMap<String, Arc<Removal>>>,
    on_read: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// A removal a put must wait for (`removals` in `chat-image-store.ts`).
#[derive(Default)]
struct Removal {
    done: Mutex<bool>,
    signal: std::sync::Condvar,
}

const STAGING: &str = ".tmp";

/// A hash-protection predicate (`isProtected`).
pub type ImageProtection = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// `ChatImageSweepOptions`.
#[derive(Clone)]
pub struct ChatImageSweepOptions {
    /// Files younger than this are kept: a chat that refers to them may still be on its way to disk.
    pub grace_ms: u64,
    /// Hashes a write in this process started referring to after the sweep's chat scan began.
    pub is_protected: Option<ImageProtection>,
}

impl Default for ChatImageSweepOptions {
    fn default() -> Self {
        Self { grace_ms: 24 * 60 * 60 * 1_000, is_protected: None }
    }
}

/// `sweep(referenced, options)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChatImageSweepResult {
    /// Image files removed.
    pub removed: usize,
    /// Unused files kept for now (recent, protected or in flight).
    pub deferred: usize,
    /// How soon the first deferred file may be removable.
    pub next_due_in_ms: Option<u64>,
}

fn is_staging(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.len() < 70 || !name.starts_with('.') || !name.ends_with(STAGING) {
        return false;
    }
    let rest = &name[1..name.len() - STAGING.len()];
    // `.<sha256>.<uuid>.tmp`
    let Some((sha, uuid)) = rest.split_once('.') else { return false };
    is_image_sha256(sha)
        && uuid.len() == 36
        && uuid.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

impl ChatImageStore {
    /// A store under `<chats_dir>/images`.
    pub fn new(chats_dir: impl Into<PathBuf>, io: Option<Arc<dyn DurableIo>>, clock: Option<Arc<dyn Clock>>) -> Self {
        Self {
            chats_dir: chats_dir.into(),
            io: io.unwrap_or_else(|| Arc::new(RealIo)),
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            durable_directories: Mutex::default(),
            durable_images: Mutex::default(),
            put_queues: Mutex::default(),
            puts_in_flight: Mutex::default(),
            removals: Mutex::default(),
            on_read: None,
        }
    }

    /// Told on every file read of stored bytes (an observability seam, like TS's test store).
    pub fn with_read_hook(mut self, hook: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.on_read = Some(hook);
        self
    }

    fn images_directory(&self) -> PathBuf {
        self.chats_dir.join(CHAT_IMAGES_DIRECTORY)
    }

    /// `path(sha256)`: absolute path of an image's file, for streaming it.
    pub fn path(&self, sha256: &str) -> Result<PathBuf, ImageStoreError> {
        if !is_image_sha256(sha256) {
            return Err(ImageStoreError::InvalidHash);
        }
        Ok(self.images_directory().join(&sha256[..2]).join(sha256))
    }

    /// Create `directory` and make its entry durable in its parent, once per process.
    fn ensure_durable_directory(&self, directory: &Path) -> io::Result<()> {
        let mut known = self.durable_directories.lock().unwrap_or_else(PoisonError::into_inner);
        if known.contains(directory) {
            return Ok(());
        }
        fs::DirBuilder::new().recursive(true).mode(0o700).create(directory)?;
        if let Some(parent) = directory.parent() {
            self.io.sync_directory(parent)?;
        }
        known.insert(directory.to_path_buf());
        Ok(())
    }

    fn make_durable(&self, target: &Path, shard: &Path) -> io::Result<()> {
        self.ensure_durable_directory(&self.images_directory())?;
        self.ensure_durable_directory(shard)?;
        self.io.sync_file(target)?;
        self.io.sync_directory(shard)
    }

    fn write_exclusive(&self, target: &Path, bytes: &[u8]) -> Result<(), StoreError> {
        write_file_atomic(
            target,
            bytes,
            WriteAtomic { exclusive: true, mode: Some(0o600), io: Some(&*self.io), ..Default::default() },
        )
    }

    fn publish(&self, sha256: &str, bytes: &[u8]) -> Result<(), ImageStoreError> {
        // A put and a sweep never cross on one hash: the put waits for a removal first.
        if let Some(removal) = self.removals.lock().unwrap_or_else(PoisonError::into_inner).get(sha256).cloned() {
            let mut done = removal.done.lock().unwrap_or_else(PoisonError::into_inner);
            while !*done {
                done = removal.signal.wait(done).unwrap_or_else(PoisonError::into_inner);
            }
        }
        let target = self.path(sha256)?;
        let shard = target.parent().map(Path::to_path_buf).unwrap_or_default();
        let durable = |set: bool| {
            let mut images = self.durable_images.lock().unwrap_or_else(PoisonError::into_inner);
            if set { images.insert(sha256.to_owned()) } else { images.remove(sha256) }
        };
        if regular_file_size(&target)? == Some(bytes.len() as u64) {
            // Reused bytes count as fresh for the sweep's grace window.
            let now = UNIX_EPOCH + Duration::from_millis(u64::try_from(self.clock.now_ms()).unwrap_or(0));
            if let Ok(file) = fs::File::options().write(true).open(&target) {
                file.set_times(fs::FileTimes::new().set_accessed(now).set_modified(now)).ok();
            }
            let known = self.durable_images.lock().unwrap_or_else(PoisonError::into_inner).contains(sha256);
            if !known {
                self.make_durable(&target, &shard)?;
            }
            durable(true);
            return Ok(());
        }
        durable(false);
        self.ensure_durable_directory(&self.images_directory())?;
        self.ensure_durable_directory(&shard)?;
        if let Err(error) = self.write_exclusive(&target, bytes) {
            if error.code() != Some("EEXIST") {
                return Err(error.into());
            }
            // Another process published the same bytes first, or a damaged file holds the
            // name: replace only the latter.
            if regular_file_size(&target)? == Some(bytes.len() as u64) {
                self.make_durable(&target, &shard)?;
            } else {
                match fs::remove_file(&target) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
                self.write_exclusive(&target, bytes)?;
            }
        }
        durable(true);
        Ok(())
    }

    /// `put(bytes)`: store an image's bytes and return their hash once the file is durable.
    /// Puts of one hash run one after another.
    pub fn put(&self, bytes: &[u8]) -> Result<String, ImageStoreError> {
        let sha256 = image_sha256(bytes);
        *self.puts_in_flight.lock().unwrap_or_else(PoisonError::into_inner).entry(sha256.clone()).or_default() += 1;
        let result = self.put_serialized(&sha256, bytes);
        {
            let mut in_flight = self.puts_in_flight.lock().unwrap_or_else(PoisonError::into_inner);
            let remaining = in_flight.get(&sha256).copied().unwrap_or(1).saturating_sub(1);
            if remaining == 0 {
                in_flight.remove(&sha256);
            } else {
                in_flight.insert(sha256.clone(), remaining);
            }
        }
        result.map(|()| sha256)
    }

    fn put_serialized(&self, sha256: &str, bytes: &[u8]) -> Result<(), ImageStoreError> {
        let sha256 = sha256.to_owned();
        let lane = {
            let mut queues = self.put_queues.lock().unwrap_or_else(PoisonError::into_inner);
            queues.entry(sha256.clone()).or_default().clone()
        };
        let result = {
            let _turn = lane.lock().unwrap_or_else(PoisonError::into_inner);
            self.publish(&sha256, bytes)
        };
        let mut queues = self.put_queues.lock().unwrap_or_else(PoisonError::into_inner);
        if Arc::strong_count(&lane) == 2 {
            queues.remove(&sha256);
        }
        drop(queues);
        result
    }

    /// `sweep(referenced, options)`: remove image files no chat refers to.
    pub fn sweep(
        &self,
        referenced: &HashSet<String>,
        options: &ChatImageSweepOptions,
    ) -> Result<ChatImageSweepResult, ImageStoreError> {
        let images = self.images_directory();
        let shards = match fs::read_dir(&images) {
            Ok(shards) => shards,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(ChatImageSweepResult::default()),
            Err(e) => return Err(e.into()),
        };
        let now = self.clock.now_ms();
        let mut removed_count = 0usize;
        let mut deferred = 0usize;
        let mut next_due: Option<u64> = None;
        let mut defer = |in_ms: u64| {
            deferred += 1;
            next_due = Some(next_due.map_or(in_ms, |next| next.min(in_ms)));
        };
        for shard in shards.flatten() {
            let shard_name = shard.file_name().to_string_lossy().into_owned();
            if shard_name.len() != 2 || !shard_name.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let directory = images.join(&shard_name);
            let Ok(entries) = fs::read_dir(&directory) else { continue };
            let mut changed = false;
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else { continue };
                if !kind.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let image = is_image_sha256(&name) && name.starts_with(&shard_name);
                if !image && !is_staging(&name) {
                    continue;
                }
                if image && referenced.contains(&name) {
                    continue;
                }
                if image && options.is_protected.as_ref().is_some_and(|p| p(&name)) {
                    defer(options.grace_ms);
                    continue;
                }
                let Ok(stat) = fs::symlink_metadata(entry.path()) else { continue };
                let modified = stat
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_millis() as i64);
                let age = (now - modified).max(0) as u64;
                let young = age < options.grace_ms;
                // Re-check right before removing: a write may have started using it. The check
                // and the removal's registration happen under the in-flight lock, so a put either
                // started first (and is skipped here) or waits for this removal and rewrites.
                let removal = new_removal();
                let registered = {
                    let in_flight = self.puts_in_flight.lock().unwrap_or_else(PoisonError::into_inner);
                    let busy = image
                        && (in_flight.contains_key(&name) || options.is_protected.as_ref().is_some_and(|p| p(&name)));
                    if young || busy {
                        false
                    } else {
                        if image {
                            self.removals
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .insert(name.clone(), removal.clone());
                        }
                        true
                    }
                };
                if !registered {
                    // A young staging file is kept too, and still needs a later pass.
                    defer(if young { options.grace_ms - age } else { options.grace_ms });
                    continue;
                }
                if image {
                    self.durable_images.lock().unwrap_or_else(PoisonError::into_inner).remove(&name);
                }
                // `fs.rm(target, { force: true })`: a file already gone is not an error.
                let removed = match fs::remove_file(entry.path()) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                    other => other,
                };
                if image {
                    {
                        let mut done = removal.done.lock().unwrap_or_else(PoisonError::into_inner);
                        *done = true;
                    }
                    removal.signal.notify_all();
                    self.removals.lock().unwrap_or_else(PoisonError::into_inner).remove(&name);
                }
                removed?;
                changed = true;
                if image {
                    removed_count += 1;
                }
            }
            if changed {
                self.io.sync_directory(&directory).ok();
            }
        }
        let _ = &mut defer;
        Ok(ChatImageSweepResult { removed: removed_count, deferred, next_due_in_ms: next_due })
    }

    /// `read(sha256, expectedSize)`: the bytes, or `None` when the file is missing or not the
    /// recorded size.
    pub fn read(&self, sha256: &str, expected_size: u64) -> Result<Option<Vec<u8>>, ImageStoreError> {
        if let Some(hook) = &self.on_read {
            hook();
        }
        let target = self.path(sha256)?;
        if regular_file_size(&target)? != Some(expected_size) {
            return Ok(None);
        }
        match fs::read(&target) {
            Ok(bytes) => Ok((bytes.len() as u64 == expected_size).then_some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// `has(sha256, expectedSize)`.
    pub fn has(&self, sha256: &str, expected_size: u64) -> Result<bool, ImageStoreError> {
        Ok(regular_file_size(&self.path(sha256)?)? == Some(expected_size))
    }
}

fn new_removal() -> Arc<Removal> {
    Arc::new(Removal::default())
}

fn regular_file_size(target: &Path) -> io::Result<Option<u64>> {
    match fs::symlink_metadata(target) {
        Ok(meta) => Ok(meta.is_file().then_some(meta.len())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
