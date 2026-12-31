//! `main/services/attachments.ts`, the part for a model that can't see: a pasted picture becomes a
//! private file, and the message names its path.
//!
//! The folder belongs to this user alone (0700) and so does each file (0600). It is Electron's
//! folder too, with the same names and limits, so either app clears what the other left.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use aiden_core::Clock as _;
use aiden_protocol::Attachment;

use crate::attachment_ingestion::{
    IMAGE_MISMATCH, INACTIVE, ValidatedClipboardAttachments, clipboard_image_name, image_bytes_match_mime,
    image_path_attachment,
};

/// `STAGED_CLIPBOARD_MAX_FILES`.
pub const STAGED_CLIPBOARD_MAX_FILES: usize = 100;
/// `STAGED_CLIPBOARD_MAX_AGE_MS`.
pub const STAGED_CLIPBOARD_MAX_AGE: Duration = Duration::from_hours(24);

const UNSAFE_FOLDER: &str = "Could not prepare a safe temporary folder for pasted images.";

/// `defaultClipboardImageTempDir`: the app's own folder in `temp_dir`, or in the system's
/// temporary folder.
#[must_use]
pub fn clipboard_image_dir(temp_dir: Option<&Path>) -> PathBuf {
    let name = format!("aiden-clipboard-images-{}", rustix::process::getuid().as_raw());
    temp_dir.map_or_else(std::env::temp_dir, Path::to_path_buf).join(name)
}

/// `SweepClipboardTempImagesOptions` and the same limits for staging.
#[derive(Debug, Clone, Copy)]
pub struct StagedImageLimits {
    /// Files older than this go.
    pub max_age: Duration,
    /// The newest files that stay.
    pub max_files: usize,
}

impl Default for StagedImageLimits {
    fn default() -> Self {
        Self { max_age: STAGED_CLIPBOARD_MAX_AGE, max_files: STAGED_CLIPBOARD_MAX_FILES }
    }
}

/// Pictures written for one paste. They go again with this value, unless [`Self::keep`] hands
/// them over to a message.
#[derive(Debug, Default)]
pub struct StagedImages {
    attachments: Vec<Attachment>,
    files: Vec<PathBuf>,
}

impl StagedImages {
    /// The text attachments that name the files.
    #[must_use]
    pub fn attachments(&self) -> &[Attachment] {
        &self.attachments
    }

    /// The message took them: the files stay until a sweep finds them old.
    pub fn keep(mut self) {
        self.files.clear();
    }
}

impl Drop for StagedImages {
    fn drop(&mut self) {
        for file in &self.files {
            std::fs::remove_file(file).ok();
        }
    }
}

fn is_own_folder(stat: &std::fs::Metadata) -> bool {
    stat.is_dir() && stat.uid() == rustix::process::getuid().as_raw()
}

/// `ensureSafeClipboardTempDir`.
fn ensure_safe_folder(dir: &Path) -> Result<(), String> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|error| write_error(&error))?;
    let stat = std::fs::symlink_metadata(dir).map_err(|error| write_error(&error))?;
    if !is_own_folder(&stat) {
        return Err(UNSAFE_FOLDER.to_owned());
    }
    // A folder that was there already may be open to others.
    if stat.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|error| write_error(&error))?;
    }
    Ok(())
}

/// `stagedTempWriteError`.
fn write_error(error: &std::io::Error) -> String {
    match error.kind() {
        ErrorKind::StorageFull => "Not enough disk space to save the pasted image.".to_owned(),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
            "Permission denied while saving the pasted image to temporary storage.".to_owned()
        }
        _ => format!("Could not save the pasted image to temporary storage: {error}"),
    }
}

fn file_extension(mime_type: &str) -> &'static str {
    clipboard_image_name(mime_type).rsplit_once('.').map_or("png", |(_, extension)| extension)
}

/// `stageClipboardAttachmentsToTemp`: writes checked pictures into `dir` and names their paths. A
/// window that closed (`is_active`) or a failed write leaves no file behind.
pub fn stage_clipboard_attachments(
    payload: &ValidatedClipboardAttachments<'_>,
    dir: &Path,
    limits: StagedImageLimits,
    is_active: &dyn Fn() -> bool,
) -> Result<StagedImages, String> {
    let ensure_active = || if is_active() { Ok(()) } else { Err(INACTIVE.to_owned()) };
    for image in payload.images {
        ensure_active()?;
        if image.bytes.is_empty() || !image_bytes_match_mime(image.bytes, image.mime_type) {
            return Err(IMAGE_MISMATCH.to_owned());
        }
    }
    ensure_safe_folder(dir)?;
    let clock = aiden_core::SystemClock::new();
    let mut staged = StagedImages::default();
    for image in payload.images {
        ensure_active()?;
        let random = RandomState::new().build_hasher().finish() as u32;
        let file = dir.join(format!("pasted-{}-{random:08x}.{}", clock.now_ms(), file_extension(image.mime_type)));
        let mut opened = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file)
            .map_err(|error| write_error(&error))?;
        // Listed before it is written, so a full disk leaves no half of it.
        staged.files.push(file.clone());
        opened.write_all(image.bytes).map_err(|error| write_error(&error))?;
        ensure_active()?;
        staged.attachments.push(image_path_attachment(clipboard_image_name(image.mime_type), &file).0);
    }
    ensure_active()?;
    let limits = StagedImageLimits { max_files: limits.max_files.max(staged.files.len()), ..limits };
    sweep_staged_images(dir, limits, clock.now_ms()).ok();
    Ok(staged)
}

/// `sweepStaleClipboardTempImages`: removes old files and those beyond the limit from `dir`, and
/// says how many. A folder that is not this user's own, or a link, is left alone.
pub fn sweep_staged_images(dir: &Path, limits: StagedImageLimits, now_ms: i64) -> std::io::Result<usize> {
    match std::fs::symlink_metadata(dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
        Ok(stat) if !is_own_folder(&stat) => return Ok(0),
        Ok(_) => {}
    }
    let max_age = i64::try_from(limits.max_age.as_millis()).unwrap_or(i64::MAX);
    let mut removed = 0;
    let mut kept = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        // `DirEntry::metadata` does not follow a link.
        let Ok(stat) = entry.metadata() else { continue };
        if !stat.is_file() {
            continue;
        }
        let modified_ms = stat.mtime() * 1000 + stat.mtime_nsec() / 1_000_000;
        if now_ms.saturating_sub(modified_ms) > max_age {
            removed += usize::from(std::fs::remove_file(entry.path()).is_ok());
        } else {
            kept.push(((stat.mtime(), stat.mtime_nsec()), entry.path()));
        }
    }
    kept.sort();
    for (_, file) in kept.iter().take(kept.len().saturating_sub(limits.max_files)) {
        removed += usize::from(std::fs::remove_file(file).is_ok());
    }
    Ok(removed)
}
