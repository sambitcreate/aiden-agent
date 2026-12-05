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
        }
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
        result.map(|()| sha256)
    }

    /// `read(sha256, expectedSize)`: the bytes, or `None` when the file is missing or not the
    /// recorded size.
    pub fn read(&self, sha256: &str, expected_size: u64) -> Result<Option<Vec<u8>>, ImageStoreError> {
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

fn regular_file_size(target: &Path) -> io::Result<Option<u64>> {
    match fs::symlink_metadata(target) {
        Ok(meta) => Ok(meta.is_file().then_some(meta.len())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
