//! Port of `main/services/create-images/image-export.ts`: Aiden's auto-saved copies of Create
//! Images output, in a folder people can see:
//! `<Pictures>/Aiden/Create Images/<YYYY-MM-DD>/<HHMMSS> <workflow title> <sha8>.<ext>`.
//!
//! The root folder, file system, clock and zone are injected, so tests never touch the real
//! Pictures folder. File names never contain prompt text.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_chats::chat_image_actions::{MAX_FILE_STEM_BYTES, safe_file_name_stem, truncate_file_name_text};
use aiden_core::{Clock, IdSource as _, RandomIds, SystemClock};
use aiden_fs::io_code;
use aiden_limits::zone::{LocalZone, UTC, local_parts};
use aiden_studio::StudioAssetStoreError;
use async_trait::async_trait;
use futures_util::future::{BoxFuture, FutureExt as _, Shared, join_all};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::OnceCell;
use tokio_util::task::TaskTracker;

use crate::assets::{ImageAssets, ReportIssue, blocking};
use crate::run_ledger::{ExportRecords, ImageRunLedgerError};
use crate::run_types::{ImageMediaType, OutputRef};

/// `SAVE_FOLDER_SEGMENTS`: where auto-saved images go below the platform's Pictures folder.
pub const SAVE_FOLDER_SEGMENTS: [&str; 2] = ["Aiden", "Create Images"];
/// `SAVE_FOLDER_LABEL`: the folder as people see it; no absolute path ever crosses IPC.
pub const SAVE_FOLDER_LABEL: &str = "Pictures › Aiden › Create Images";

/// UTF-16 units of the workflow title kept in a file name (the stem is also capped at 180 UTF-8
/// bytes).
const MAX_TITLE_UNITS: usize = 80;
const MAX_UNIQUE_ATTEMPTS: usize = 1_000;
/// How many of the newest day folders the start-of-session sweep looks in.
const SWEPT_DAY_FOLDERS: usize = 14;

/// `IMAGE_EXTENSIONS`.
pub const fn image_extension(media_type: ImageMediaType) -> &'static str {
    match media_type {
        ImageMediaType::Png => "png",
        ImageMediaType::Jpeg => "jpg",
        ImageMediaType::Webp => "webp",
    }
}

/// Staging files this process is writing now. The leftover sweep skips them: a Save As or Save All
/// into a day folder stages there without waiting for the sweep.
static ACTIVE_STAGING_FILES: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Marks a staging file live until dropped.
struct Staging(PathBuf);

impl Staging {
    fn in_directory(directory: &Path) -> Self {
        let path = directory.join(format!(".aiden-{}.tmp", RandomIds.uuid()));
        lock(&ACTIVE_STAGING_FILES).insert(path.clone());
        Self(path)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        lock(&ACTIVE_STAGING_FILES).remove(&self.0);
    }
}

/// `STAGED_FILE`: the hidden file a write is staged in before it gets its visible name.
fn is_staged_file(name: &str) -> bool {
    name.strip_prefix(".aiden-")
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(|id| id.len() == 36 && id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f' | b'-')))
}

/// `DAY_FOLDER`.
fn is_day_folder(name: &str) -> bool {
    name.len() == 10
        && name
            .bytes()
            .enumerate()
            .all(|(at, byte)| if at == 4 || at == 7 { byte == b'-' } else { byte.is_ascii_digit() })
}

/// An open file being written.
#[async_trait]
pub trait ExportFile: Send {
    /// Writes every byte.
    async fn write_file(&mut self, data: &[u8]) -> io::Result<()>;
    /// Closes it.
    async fn close(&mut self) -> io::Result<()>;
}

/// `ExportFileSystem`: the slice of the file system the exporter uses; tests inject failures through
/// it.
#[async_trait]
pub trait ExportFileSystem: Send + Sync {
    /// Creates a folder and its parents.
    async fn mkdir(&self, target: &Path) -> io::Result<()>;
    /// Creates a file that must not exist, readable by everyone as ordinary documents are.
    async fn create_new(&self, target: &Path) -> io::Result<Box<dyn ExportFile>>;
    /// Fails with `AlreadyExists` when `new` exists, which makes publishing a finished file exclusive.
    async fn link(&self, existing: &Path, new: &Path) -> io::Result<()>;
    /// Replaces `new` in one step, so a reader never sees it half-written.
    async fn rename(&self, old: &Path, new: &Path) -> io::Result<()>;
    /// Entry names.
    async fn read_dir(&self, target: &Path) -> io::Result<Vec<String>>;
    /// Removes a file; a missing one is fine.
    async fn remove(&self, target: &Path) -> io::Result<()>;
    /// Whether `target` is a file.
    async fn is_file(&self, target: &Path) -> bool;
}

/// The real file system.
#[derive(Debug, Clone, Copy, Default)]
pub struct NativeExportFileSystem;

struct NativeFile(Option<tokio::fs::File>);

#[async_trait]
impl ExportFile for NativeFile {
    async fn write_file(&mut self, data: &[u8]) -> io::Result<()> {
        match &mut self.0 {
            Some(file) => file.write_all(data).await,
            None => Err(io::Error::other("The file is closed.")),
        }
    }

    async fn close(&mut self) -> io::Result<()> {
        match self.0.take() {
            // tokio reports a failed background write only here.
            Some(mut file) => file.flush().await,
            None => Ok(()),
        }
    }
}

#[async_trait]
impl ExportFileSystem for NativeExportFileSystem {
    async fn mkdir(&self, target: &Path) -> io::Result<()> {
        tokio::fs::create_dir_all(target).await
    }

    async fn create_new(&self, target: &Path) -> io::Result<Box<dyn ExportFile>> {
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o644);
        Ok(Box::new(NativeFile(Some(options.open(target).await?))))
    }

    async fn link(&self, existing: &Path, new: &Path) -> io::Result<()> {
        tokio::fs::hard_link(existing, new).await
    }

    async fn rename(&self, old: &Path, new: &Path) -> io::Result<()> {
        tokio::fs::rename(old, new).await
    }

    async fn read_dir(&self, target: &Path) -> io::Result<Vec<String>> {
        let mut entries = tokio::fs::read_dir(target).await?;
        let mut names = Vec::new();
        while let Some(entry) = entries.next_entry().await? {
            names.extend(entry.file_name().into_string().ok());
        }
        Ok(names)
    }

    async fn remove(&self, target: &Path) -> io::Result<()> {
        match tokio::fs::remove_file(target).await {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
    }

    async fn is_file(&self, target: &Path) -> bool {
        tokio::fs::metadata(target).await.is_ok_and(|info| info.is_file())
    }
}

/// What an export fails with.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    /// `CreateImagesExportUnavailableError`.
    #[error("Saving images to a folder isn't available.")]
    Unavailable,
    /// Every candidate name is taken.
    #[error("No free file name was found for the image.")]
    NoFreeName,
    /// A file operation failed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The run ledger failed.
    #[error(transparent)]
    Ledger(#[from] ImageRunLedgerError),
    /// The image could not be read.
    #[error(transparent)]
    Assets(#[from] StudioAssetStoreError),
    /// The work was dropped before it finished.
    #[error("The image was not saved.")]
    Stopped,
}

impl ExportError {
    /// `fileErrorSummary`: what a log may say about a failed file operation, its error code
    /// (`EACCES`, `ENOSPC`) or kind, never the message, which names the path and so the workflow
    /// title.
    pub fn summary(&self) -> String {
        match self {
            Self::Io(error) | Self::Assets(StudioAssetStoreError::Io(error)) => {
                io_code(error).map_or_else(|| format!("{:?}", error.kind()), str::to_owned)
            }
            Self::Assets(StudioAssetStoreError::Store(error)) => error.code().unwrap_or("StoreError").to_owned(),
            Self::Assets(_) => "StudioAssetError".to_owned(),
            Self::Ledger(_) => "ImageRunLedgerError".to_owned(),
            Self::Unavailable => "CreateImagesExportUnavailableError".to_owned(),
            Self::NoFreeName | Self::Stopped => "Error".to_owned(),
        }
    }
}

/// `exportDayFolder`: the local-time day folder, `YYYY-MM-DD`.
pub fn export_day_folder(at: i64, zone: &dyn LocalZone) -> String {
    let parts = local_parts(zone, at);
    format!("{}-{:02}-{:02}", parts.year, parts.month0 + 1, parts.day)
}

/// `exportFileName`: `<HHMMSS> <title> <sha8>.<ext>` in local time. The title is made safe for any
/// folder, "Image" when empty, and cut between graphemes so the whole name, with a " (n)" suffix,
/// stays well under the 255-byte name limit of Linux file systems.
pub fn export_file_name(
    at: i64,
    zone: &dyn LocalZone,
    workflow_title: Option<&str>,
    asset_id: &str,
    media_type: ImageMediaType,
) -> String {
    let parts = local_parts(zone, at);
    let second = (at + zone.offset_ms(at)).rem_euclid(60_000) / 1_000;
    let title = truncate_file_name_text(workflow_title.unwrap_or_default(), MAX_TITLE_UNITS, MAX_FILE_STEM_BYTES);
    format!(
        "{:02}{:02}{second:02} {} {}.{}",
        parts.hour,
        parts.minute,
        safe_file_name_stem(&title, "Image"),
        asset_id.get(..8).unwrap_or(asset_id),
        image_extension(media_type)
    )
}

/// Creates `target` exclusively and writes `bytes`; on a failed write the file is removed.
async fn write_new_file(fs: &dyn ExportFileSystem, target: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs.create_new(target).await?;
    let written = match file.write_file(bytes).await {
        Ok(()) => file.close().await,
        failed => failed,
    };
    if written.is_err() {
        file.close().await.ok();
        fs.remove(target).await.ok();
    }
    written
}

/// `name`, or `name (n).ext`.
fn candidate(directory: &Path, file_name: &str, attempt: usize) -> PathBuf {
    if attempt == 0 {
        return directory.join(file_name);
    }
    let (stem, extension) = match file_name.rfind('.') {
        Some(dot) if dot > 0 => file_name.split_at(dot),
        _ => (file_name, ""),
    };
    directory.join(format!("{stem} ({attempt}){extension}"))
}

/// `writeUniqueFile`: writes `bytes` to a new file named `file_name` in `directory`, or
/// `name (n).ext` when that is taken; never overwrites. Creates the directory first. Returns the
/// path written.
///
/// The bytes go to a hidden staging file in the same folder first and are then hard-linked to the
/// visible name (exclusive), so a write cut short by quit or a full disk never leaves a truncated
/// image under the real name. Where hard links are not supported (some external or network volumes),
/// the visible name is created and written directly, and removed on failure.
pub async fn write_unique_file(
    fs: &dyn ExportFileSystem,
    directory: &Path,
    file_name: &str,
    bytes: &[u8],
) -> Result<PathBuf, ExportError> {
    fs.mkdir(directory).await?;
    let staging = Staging::in_directory(directory);
    write_new_file(fs, &staging.0, bytes).await?;
    let published = publish_staged(fs, &staging.0, directory, file_name, bytes).await;
    fs.remove(&staging.0).await.ok();
    published
}

async fn publish_staged(
    fs: &dyn ExportFileSystem,
    staging: &Path,
    directory: &Path,
    file_name: &str,
    bytes: &[u8],
) -> Result<PathBuf, ExportError> {
    let mut links = true;
    for attempt in 0..MAX_UNIQUE_ATTEMPTS {
        let target = candidate(directory, file_name, attempt);
        if links {
            match fs.link(staging, &target).await {
                Ok(()) => return Ok(target),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                // No hard links here: this name, and any after it, are written in place.
                Err(_) => links = false,
            }
        }
        match write_new_file(fs, &target, bytes).await {
            Ok(()) => return Ok(target),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(ExportError::NoFreeName)
}

/// `replaceFile`: writes `bytes` over `target`, which may exist (a Save dialog already confirmed
/// replacing it). The bytes go to a hidden staging file beside it and are renamed into place, so a
/// failed or interrupted write leaves the previous file whole.
pub async fn replace_file(fs: &dyn ExportFileSystem, target: &Path, bytes: &[u8]) -> Result<(), ExportError> {
    let staging = Staging::in_directory(target.parent().unwrap_or_else(|| Path::new(".")));
    write_new_file(fs, &staging.0, bytes).await?;
    let renamed = fs.rename(&staging.0, target).await;
    if renamed.is_err() {
        fs.remove(&staging.0).await.ok();
    }
    Ok(renamed?)
}

/// `CreateImagesExportsOptions`.
#[derive(Clone)]
pub struct CreateImagesExportsOptions {
    /// `<Pictures>/Aiden/Create Images`, or `None` when this session saves nothing (tests that don't
    /// opt in).
    pub root: Option<Arc<dyn Fn() -> PathBuf + Send + Sync>>,
    /// Where copies are recorded.
    pub ledger: Arc<dyn ExportRecords>,
    /// Where the bytes are.
    pub assets: Arc<dyn ImageAssets>,
    /// The file system.
    pub fs: Arc<dyn ExportFileSystem>,
    /// The clock.
    pub clock: Arc<dyn Clock>,
    /// The zone day folders and file names are in.
    pub zone: Arc<dyn LocalZone>,
    /// Non-fatal auto-save failures, with only the error code: never prompt text, paths or titles.
    pub report_issue: ReportIssue,
}

impl CreateImagesExportsOptions {
    /// The real file system and clock, in UTC, reporting nothing and saving nowhere.
    pub fn new(ledger: Arc<dyn ExportRecords>, assets: Arc<dyn ImageAssets>) -> Self {
        Self {
            root: None,
            ledger,
            assets,
            fs: Arc::new(NativeExportFileSystem),
            clock: Arc::new(SystemClock::new()),
            zone: Arc::new(UTC),
            report_issue: Arc::new(|_, _| {}),
        }
    }
}

type Exported = Result<PathBuf, Arc<ExportError>>;
type ExportTask = Shared<BoxFuture<'static, Exported>>;

struct Inner {
    options: CreateImagesExportsOptions,
    /// Background auto-saves. Closed from the start, so `wait` ends whenever it is empty.
    pending: TaskTracker,
    /// One export at a time per asset, so an auto-save and a Reveal never write two copies.
    in_flight: Mutex<HashMap<String, ExportTask>>,
    /// The once-per-session removal of staged files a forced quit or crash left behind.
    sweep: OnceCell<()>,
}

/// `CreateImagesExports`: auto-save and on-demand export of Create Images assets, recorded in the
/// run ledger. Clones share one exporter. Saving needs a tokio runtime.
#[derive(Clone)]
pub struct CreateImagesExports(Arc<Inner>);

impl CreateImagesExports {
    /// An exporter.
    pub fn new(options: CreateImagesExportsOptions) -> Self {
        let pending = TaskTracker::new();
        pending.close();
        Self(Arc::new(Inner { options, pending, in_flight: Mutex::default(), sweep: OnceCell::new() }))
    }

    /// `folderLabel`.
    pub const fn folder_label(&self) -> &'static str {
        SAVE_FOLDER_LABEL
    }

    /// Whether this session saves anything.
    pub fn available(&self) -> bool {
        self.0.options.root.is_some()
    }

    /// The auto-save root folder. Fails when this session saves nothing.
    pub fn folder(&self) -> Result<PathBuf, ExportError> {
        self.0.options.root.as_ref().map(|root| root()).ok_or(ExportError::Unavailable)
    }

    /// The file system exports are written with.
    pub fn file_system(&self) -> Arc<dyn ExportFileSystem> {
        Arc::clone(&self.0.options.fs)
    }

    /// `target`: the day folder and name an export made now would use.
    pub fn target(
        &self,
        asset_id: &str,
        media_type: ImageMediaType,
        workflow_title: Option<&str>,
    ) -> Result<(PathBuf, String), ExportError> {
        let options = &self.0.options;
        let at = options.clock.now_ms();
        let directory = self.folder()?.join(export_day_folder(at, &*options.zone));
        Ok((directory, export_file_name(at, &*options.zone, workflow_title, asset_id, media_type)))
    }

    /// `autoSave`: saves each image in the background. Never fails and never delays the caller: a
    /// failure is reported and the run's outcome is unaffected. Does nothing when this session saves
    /// nothing.
    pub fn auto_save(&self, outputs: &[OutputRef], workflow_title: Option<&str>) {
        if !self.available() {
            return;
        }
        for output in outputs {
            let task = self.start_export(&output.asset_id, output.media_type, workflow_title);
            let report = Arc::clone(&self.0.options.report_issue);
            self.0.pending.spawn(async move {
                let Err(error) = task.await else { return };
                // After quit closes the ledger a late auto-save cannot be recorded; that is not worth
                // reporting.
                if !matches!(&*error, ExportError::Ledger(error) if error.is_closed()) {
                    report("Could not auto-save a generated image to the Pictures folder.", &error.summary());
                }
            });
        }
    }

    /// `whenIdle`: resolves once every background auto-save has settled, or after `limit` when given.
    pub async fn when_idle(&self, limit: Option<Duration>) {
        match limit {
            None => self.0.pending.wait().await,
            Some(limit) => {
                tokio::time::timeout(limit, self.0.pending.wait()).await.ok();
            }
        }
    }

    /// `savedPath`: the auto-saved copy's path when one is recorded and still on disk.
    pub async fn saved_path(&self, asset_id: &str) -> Result<Option<PathBuf>, ExportError> {
        let Some(recorded) = self.0.options.ledger.export_path(asset_id)?.map(PathBuf::from) else {
            return Ok(None);
        };
        Ok(self.0.options.fs.is_file(&recorded).await.then_some(recorded))
    }

    /// `savedAssetIds`: which of these assets have an auto-saved copy on disk now.
    pub async fn saved_asset_ids(&self, asset_ids: &HashSet<String>) -> Result<HashSet<String>, ExportError> {
        let mut recorded = self.0.options.ledger.export_paths()?;
        recorded.retain(|asset_id, _| asset_ids.contains(asset_id));
        let fs = &self.0.options.fs;
        let checks = recorded
            .into_iter()
            .map(|(asset_id, path)| async move { fs.is_file(Path::new(&path)).await.then_some(asset_id) });
        Ok(join_all(checks).await.into_iter().flatten().collect())
    }

    /// `ensureExported`: the auto-saved copy of an asset, writing it first when none is recorded or
    /// the recorded file was moved or deleted. A started export finishes even if the caller leaves.
    pub async fn ensure_exported(
        &self,
        asset_id: &str,
        media_type: ImageMediaType,
        workflow_title: Option<&str>,
    ) -> Result<PathBuf, Arc<ExportError>> {
        self.start_export(asset_id, media_type, workflow_title).await
    }

    fn start_export(&self, asset_id: &str, media_type: ImageMediaType, workflow_title: Option<&str>) -> ExportTask {
        let mut in_flight = lock(&self.0.in_flight);
        if let Some(running) = in_flight.get(asset_id) {
            return running.clone();
        }
        let exports = self.clone();
        let (id, title) = (asset_id.to_owned(), workflow_title.map(str::to_owned));
        let work = tokio::spawn(async move {
            let done = Finished { exports: &exports, asset_id: &id };
            let exported = exports.export(&id, media_type, title.as_deref()).await.map_err(Arc::new);
            drop(done);
            exported
        });
        let task = async move { work.await.unwrap_or_else(|_| Err(Arc::new(ExportError::Stopped))) }.boxed().shared();
        in_flight.insert(asset_id.to_owned(), task.clone());
        task
    }

    async fn export(
        &self,
        asset_id: &str,
        media_type: ImageMediaType,
        workflow_title: Option<&str>,
    ) -> Result<PathBuf, ExportError> {
        if let Some(existing) = self.saved_path(asset_id).await? {
            return Ok(existing);
        }
        // Before this session stages anything, so the sweep can only meet files no write still owns.
        self.0.sweep.get_or_init(|| self.remove_leftover_staged_files()).await;
        let (directory, file_name) = self.target(asset_id, media_type, workflow_title)?;
        let options = &self.0.options;
        let (assets, id) = (Arc::clone(&options.assets), asset_id.to_owned());
        let read = blocking(move || assets.read(&id)).await.ok_or(ExportError::Stopped)??;
        let written = write_unique_file(&*options.fs, &directory, &file_name, &read.bytes).await?;
        options.ledger.record_export(asset_id, &written.to_string_lossy())?;
        Ok(written)
    }

    /// A write cut off by a forced quit, a crash or the quit-time wait running out leaves its hidden
    /// staging file in a day folder. Best effort, and only in the newest day folders, so a large
    /// archive is never walked.
    async fn remove_leftover_staged_files(&self) {
        let fs = &self.0.options.fs;
        // No save folder yet, or it cannot be listed: there is nothing to tidy.
        let Ok(root) = self.folder() else { return };
        let Ok(mut days) = fs.read_dir(&root).await else { return };
        days.retain(|name| is_day_folder(name));
        days.sort_unstable_by(|left, right| right.cmp(left));
        for day in days.iter().take(SWEPT_DAY_FOLDERS) {
            let directory = root.join(day);
            for name in fs.read_dir(&directory).await.unwrap_or_default() {
                let file = directory.join(&name);
                if is_staged_file(&name) && !lock(&ACTIVE_STAGING_FILES).contains(&file) {
                    fs.remove(&file).await.ok();
                }
            }
        }
    }
}

/// Forgets an export once it ends, however it ends.
struct Finished<'a> {
    exports: &'a CreateImagesExports,
    asset_id: &'a str,
}

impl Drop for Finished<'_> {
    fn drop(&mut self) {
        lock(&self.exports.0.in_flight).remove(self.asset_id);
    }
}
