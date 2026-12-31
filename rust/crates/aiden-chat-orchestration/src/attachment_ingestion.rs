//! `main/services/attachments.ts`: reads the files a person attaches in a composer.
//!
//! Images and PDFs come back as base64; everything else is read as UTF-8 text and inlined as
//! context. Reads are bounded, refuse symbolic links, and compare the opened file
//! with the one that was picked, so a path redirected meanwhile never reaches a model.

use std::collections::{HashMap, HashSet};
use std::fs::{File, Metadata, OpenOptions};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{Read, Seek as _};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::Clock as _;
use aiden_protocol::{Attachment, AttachmentKind, JsString};
use aiden_shared::attachment_contract::{
    MAX_ATTACHMENT_INLINE_BYTES, MAX_ATTACHMENTS_PER_MESSAGE, MAX_INLINE_IMAGE_BYTES, MAX_INLINE_PDF_BYTES,
    is_canonical_raster_image_mime_type,
};
use base64::Engine as _;

pub use crate::parse::append::image_bytes_match_mime;

/// `MAX_IMAGE_BYTES`.
pub const MAX_IMAGE_BYTES: u64 = MAX_INLINE_IMAGE_BYTES;
/// `MAX_PDF_BYTES`.
pub const MAX_PDF_BYTES: u64 = MAX_INLINE_PDF_BYTES;
/// `MAX_TEXT_CHARS`, in UTF-16 units.
pub const MAX_TEXT_CHARS: usize = 100_000;
/// `MAX_TEXT_READ_BYTES`.
pub const MAX_TEXT_READ_BYTES: u64 = MAX_TEXT_CHARS as u64 * 4;
/// `MAX_ATTACHMENT_BATCH_BYTES`.
pub const MAX_ATTACHMENT_BATCH_BYTES: u64 = MAX_ATTACHMENT_INLINE_BYTES;
/// `MAX_CLIPBOARD_IMAGES`.
pub const MAX_CLIPBOARD_IMAGES: usize = MAX_ATTACHMENTS_PER_MESSAGE;
const REPRESENTATION_OVERHEAD_BYTES: u64 = 1024;
/// `MAX_ATTACHMENT_INGESTION_REPRESENTATION_BYTES`.
pub const MAX_ATTACHMENT_INGESTION_REPRESENTATION_BYTES: u64 =
    MAX_ATTACHMENT_BATCH_BYTES.div_ceil(3) * 4 + MAX_ATTACHMENTS_PER_MESSAGE as u64 * REPRESENTATION_OVERHEAD_BYTES;
/// `TEXT_TRUNCATION_SUFFIX`.
pub const TEXT_TRUNCATION_SUFFIX: &str = "\n… [truncated]";

pub(crate) const INACTIVE: &str = "The renderer document is no longer active.";
pub(crate) const IMAGE_MISMATCH: &str = "Clipboard image bytes do not match the declared image type.";
const PATH_CHANGED: &str = "The selected file path changed. Please select it again.";
const INVALID_CLIPBOARD: &str = "Invalid clipboard image payload.";
const INVALID_RESERVATION: &str = "Invalid attachment ingestion reservation.";

/// System links a picked path may pass through.
const FIXED_SYSTEM_ALIASES: [(&str, &str); 3] =
    [("/etc", "/private/etc"), ("/tmp", "/private/tmp"), ("/var", "/private/var")];

fn batch_limit_error() -> String {
    format!("The selected attachments exceed the {} MB batch limit.", MAX_ATTACHMENT_BATCH_BYTES / 1024 / 1024)
}

fn image_mime(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_string_lossy().to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "heic" => Some("image/heic"),
        "heif" => Some("image/heif"),
        _ => None,
    }
}

pub(crate) fn clipboard_image_name(mime_type: &str) -> &'static str {
    match mime_type {
        "image/jpeg" => "Pasted image.jpg",
        "image/gif" => "Pasted image.gif",
        "image/webp" => "Pasted image.webp",
        "image/bmp" => "Pasted image.bmp",
        "image/heic" => "Pasted image.heic",
        "image/heif" => "Pasted image.heif",
        _ => "Pasted image.png",
    }
}

/// `isImageAttachmentPath`.
#[must_use]
pub fn is_image_attachment_path(path: &Path) -> bool {
    image_mime(path).is_some()
}

/// What a message does with a PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PdfIntake {
    /// It takes text files and images only.
    #[default]
    Unsupported,
    /// It carries the PDF.
    Accepted,
    /// It takes none, and this says so.
    Refused(&'static str),
}

/// What a message does with a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageIntake {
    /// Its model sees it: the picture itself goes along (`includeImages`).
    #[default]
    Inline,
    /// Its model can't see: the picture stays a file, and the message names its path.
    ByPath,
    /// It takes none.
    Refused,
}

/// `isPdfAttachmentPath`.
fn is_pdf_attachment_path(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

/// `attachmentIngestionRepresentationBytes`: the most memory one request can hold.
pub fn attachment_ingestion_representation_bytes(inline_bytes: u64, attachment_count: usize) -> Result<u64, String> {
    if !(1..=MAX_ATTACHMENT_BATCH_BYTES).contains(&inline_bytes)
        || !(1..=MAX_ATTACHMENTS_PER_MESSAGE).contains(&attachment_count)
    {
        return Err(INVALID_RESERVATION.to_owned());
    }
    Ok(inline_bytes.div_ceil(3) * 4 + attachment_count as u64 * REPRESENTATION_OVERHEAD_BYTES)
}

/// `AttachmentIngestionAdmissionOptions`.
#[derive(Debug, Clone, Copy)]
pub struct AttachmentIngestionAdmissionOptions {
    /// Requests one window may run at once.
    pub max_active_per_document: usize,
    /// Requests the process may run at once.
    pub max_global_active: usize,
    /// Attachments the process may read at once.
    pub max_global_attachments: usize,
    /// Memory the process may reserve at once.
    pub max_global_representation_bytes: u64,
}

impl Default for AttachmentIngestionAdmissionOptions {
    fn default() -> Self {
        Self {
            max_active_per_document: 1,
            max_global_active: 2,
            max_global_attachments: MAX_ATTACHMENTS_PER_MESSAGE * 2,
            max_global_representation_bytes: MAX_ATTACHMENT_INGESTION_REPRESENTATION_BYTES * 2,
        }
    }
}

#[derive(Debug)]
struct IngestionRecord {
    document_id: String,
    attachment_count: usize,
    representation_bytes: u64,
    cancelled: bool,
}

#[derive(Debug, Default)]
struct IngestionState {
    next_id: u64,
    records: HashMap<u64, IngestionRecord>,
}

type SharedIngestion = Arc<Mutex<IngestionState>>;

fn locked(state: &SharedIngestion) -> MutexGuard<'_, IngestionState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `AttachmentIngestionAdmission`: process-owned accounting for picker, drop, and clipboard reads.
#[derive(Debug, Clone, Default)]
pub struct AttachmentIngestionAdmission {
    options: AttachmentIngestionAdmissionOptions,
    state: SharedIngestion,
}

impl AttachmentIngestionAdmission {
    /// An admission with the given limits.
    #[must_use]
    pub fn new(options: AttachmentIngestionAdmissionOptions) -> Self {
        Self { options, state: SharedIngestion::default() }
    }

    /// `acquire`: reserves room for one request, or says why it can't run now.
    pub fn acquire(
        &self,
        document_id: &str,
        attachment_count: usize,
        representation_bytes: u64,
    ) -> Result<AttachmentIngestionLease, String> {
        if document_id.is_empty()
            || !(1..=MAX_ATTACHMENTS_PER_MESSAGE).contains(&attachment_count)
            || !(1..=MAX_ATTACHMENT_INGESTION_REPRESENTATION_BYTES).contains(&representation_bytes)
        {
            return Err(INVALID_RESERVATION.to_owned());
        }
        let mut state = locked(&self.state);
        let for_document = state.records.values().filter(|r| r.document_id == document_id).count();
        if for_document >= self.options.max_active_per_document {
            return Err("Another attachment request is already running for this window.".to_owned());
        }
        let attachments: usize = state.records.values().map(|r| r.attachment_count).sum();
        let bytes: u64 = state.records.values().map(|r| r.representation_bytes).sum();
        if state.records.len() >= self.options.max_global_active
            || attachments + attachment_count > self.options.max_global_attachments
            || bytes + representation_bytes > self.options.max_global_representation_bytes
        {
            return Err("Too many attachment requests are in progress. Try again in a moment.".to_owned());
        }
        state.next_id += 1;
        let id = state.next_id;
        state.records.insert(
            id,
            IngestionRecord {
                document_id: document_id.to_owned(),
                attachment_count,
                representation_bytes,
                cancelled: false,
            },
        );
        drop(state);
        Ok(AttachmentIngestionLease { id, state: Arc::clone(&self.state) })
    }

    /// Cancels what a closing or reloading window still has running; its room stays taken until
    /// the read itself ends.
    pub fn cancel_document(&self, document_id: &str) {
        for record in locked(&self.state).records.values_mut().filter(|r| r.document_id == document_id) {
            record.cancelled = true;
        }
    }
}

/// `AttachmentIngestionLease`: one admitted request. Dropping it releases its room.
#[derive(Debug)]
pub struct AttachmentIngestionLease {
    id: u64,
    state: SharedIngestion,
}

impl AttachmentIngestionLease {
    /// Whether the request may still deliver.
    #[must_use]
    pub fn is_active(&self) -> bool {
        locked(&self.state).records.get(&self.id).is_some_and(|record| !record.cancelled)
    }

    /// Stops delivery without giving the room back.
    pub fn cancel(&self) {
        if let Some(record) = locked(&self.state).records.get_mut(&self.id) {
            record.cancelled = true;
        }
    }

    /// Gives the room back; safe to call twice.
    pub fn release(&self) {
        locked(&self.state).records.remove(&self.id);
    }
}

impl Drop for AttachmentIngestionLease {
    fn drop(&mut self) {
        self.release();
    }
}

/// What tells two reads of one path apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileSnapshot {
    dev: u64,
    ino: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl FileSnapshot {
    fn of(stat: &Metadata) -> Self {
        Self {
            dev: stat.dev(),
            ino: stat.ino(),
            size: stat.size(),
            modified: (stat.mtime(), stat.mtime_nsec()),
            changed: (stat.ctime(), stat.ctime_nsec()),
        }
    }
}

#[derive(Debug)]
struct PathEntry {
    path: PathBuf,
    dev: u64,
    ino: u64,
    directory: bool,
    fixed_alias_target: Option<PathBuf>,
}

#[derive(Debug)]
struct PickedPathIdentity {
    open_path: PathBuf,
    entries: Vec<PathEntry>,
    selected: FileSnapshot,
}

/// A filesystem-race hook, called with the picked path.
pub type AttachmentReadHook<'a> = &'a dyn Fn(&Path);

/// `PickedAttachmentReadOptions`.
#[derive(Clone, Copy, Default)]
pub struct PickedAttachmentReadOptions<'a> {
    /// Whether the window that asked is still there. `None` always is.
    pub is_active: Option<&'a dyn Fn() -> bool>,
    /// Production may narrow, but never widen, the fixed process limit.
    pub max_batch_bytes: Option<u64>,
    /// What to do with a picture.
    pub images: ImageIntake,
    /// What to do with a PDF.
    pub pdfs: PdfIntake,
    /// After the path's identity was captured.
    pub after_lexical_capture: Option<AttachmentReadHook<'a>>,
    /// Right before the file is opened.
    pub before_open: Option<AttachmentReadHook<'a>>,
    /// Between the read and the check that the file did not change.
    pub before_consistency_check: Option<AttachmentReadHook<'a>>,
}

impl PickedAttachmentReadOptions<'_> {
    fn ensure_active(&self) -> Result<(), String> {
        if self.is_active.is_none_or(|active| active()) { Ok(()) } else { Err(INACTIVE.to_owned()) }
    }
}

fn run_hook(hook: Option<AttachmentReadHook<'_>>, path: &Path) {
    if let Some(hook) = hook {
        hook(path);
    }
}

fn new_id() -> String {
    let millis = aiden_core::SystemClock::new().now_ms();
    format!("att-{millis:x}-{:016x}", RandomState::new().build_hasher().finish())
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// `path.normalize` for an absolute path.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn link_target(link: &Path) -> std::io::Result<PathBuf> {
    let target = std::fs::read_link(link)?;
    Ok(normalize(&link.parent().unwrap_or(Path::new("/")).join(target)))
}

fn assert_path_entries(entries: &[PathEntry]) -> Result<(), String> {
    let changed = || PATH_CHANGED.to_owned();
    for expected in entries {
        let current = std::fs::symlink_metadata(&expected.path).map_err(|_| changed())?;
        if current.dev() != expected.dev || current.ino() != expected.ino {
            return Err(changed());
        }
        let same_kind = match &expected.fixed_alias_target {
            Some(target) => current.is_symlink() && link_target(&expected.path).is_ok_and(|current| current == *target),
            None => !current.is_symlink() && (!expected.directory || current.is_dir()),
        };
        if !same_kind {
            return Err(changed());
        }
    }
    Ok(())
}

fn capture_identity(path: &Path, options: &PickedAttachmentReadOptions<'_>) -> Result<PickedPathIdentity, String> {
    if !path.is_absolute() {
        return Err("The selected file path is invalid.".to_owned());
    }
    let normalized = normalize(path);
    let mut entries = Vec::new();
    let mut selected = None;
    let mut lexical = PathBuf::new();
    for component in normalized.components() {
        lexical.push(component);
        if !matches!(component, Component::Normal(_)) {
            continue;
        }
        let stat = std::fs::symlink_metadata(&lexical).map_err(|error| error.to_string())?;
        let directory = lexical != normalized;
        let fixed_alias_target = if stat.is_symlink() {
            let target = link_target(&lexical).map_err(|error| error.to_string())?;
            if !FIXED_SYSTEM_ALIASES.iter().any(|(alias, to)| lexical == Path::new(alias) && target == Path::new(to)) {
                return Err("The selected file path contains an unsafe symbolic link.".to_owned());
            }
            Some(target)
        } else {
            if directory && !stat.is_dir() {
                return Err("The selected file path contains a non-directory ancestor.".to_owned());
            }
            if !directory {
                selected = Some(FileSnapshot::of(&stat));
            }
            None
        };
        entries.push(PathEntry {
            path: lexical.clone(),
            dev: stat.dev(),
            ino: stat.ino(),
            directory,
            fixed_alias_target,
        });
    }
    let selected = selected.ok_or("The selected file path is not a regular file.")?;
    run_hook(options.after_lexical_capture, path);
    assert_path_entries(&entries)?;
    // The exact lexical path is opened later and its descriptor compared with this snapshot, so an
    // ancestor redirected only during the open still can't pass.
    Ok(PickedPathIdentity { open_path: normalized, entries, selected })
}

fn assert_identity(identity: &PickedPathIdentity, opened: FileSnapshot) -> Result<(), String> {
    assert_path_entries(&identity.entries)?;
    if opened == identity.selected { Ok(()) } else { Err(PATH_CHANGED.to_owned()) }
}

/// Reads at most `limit` bytes and refuses a file that changed or a window that closed meanwhile.
fn read_checked(
    file: &mut File,
    limit: u64,
    initial: FileSnapshot,
    identity: &PickedPathIdentity,
    path: &Path,
    name: &str,
    options: &PickedAttachmentReadOptions<'_>,
) -> Result<Vec<u8>, String> {
    let changed = || format!("{name} changed while it was being attached. Please select it again.");
    let expected = initial.size.min(limit);
    let mut bytes = Vec::with_capacity(usize::try_from(expected).unwrap_or_default());
    file.by_ref().take(expected).read_to_end(&mut bytes).map_err(|_| format!("{name} couldn't be read."))?;
    if bytes.len() as u64 != expected {
        return Err(changed());
    }
    options.ensure_active()?;
    run_hook(options.before_consistency_check, path);
    let current = FileSnapshot::of(&file.metadata().map_err(|_| changed())?);
    if (current.size, current.modified, current.changed) != (initial.size, initial.modified, initial.changed) {
        return Err(changed());
    }
    assert_identity(identity, initial)?;
    options.ensure_active()?;
    Ok(bytes)
}

/// `TextDecoder("utf-8", { fatal: true })`; a bounded prefix may end inside a character.
fn decode_text(bytes: &[u8], partial: bool) -> Option<&str> {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) if partial && error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    Some(text.strip_prefix('\u{feff}').unwrap_or(text))
}

fn truncate_text(text: &str) -> String {
    let mut room = MAX_TEXT_CHARS - utf16_len(TEXT_TRUNCATION_SUFFIX);
    let kept: String = text
        .chars()
        .take_while(|c| {
            let fits = c.len_utf16() <= room;
            room = if fits { room - c.len_utf16() } else { 0 };
            fits
        })
        .collect();
    kept + TEXT_TRUNCATION_SUFFIX
}

fn attachment(name: &str, mime_type: &str, kind: AttachmentKind, size: u64) -> Attachment {
    Attachment {
        id: new_id(),
        name: JsString::from(name),
        mime_type: mime_type.to_owned(),
        kind,
        size: size as f64,
        data: None,
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: None,
        extra: Default::default(),
    }
}

fn image_attachment(name: &str, mime_type: &str, bytes: &[u8]) -> Attachment {
    Attachment {
        data: Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
        ..attachment(name, mime_type, AttachmentKind::Image, bytes.len() as u64)
    }
}

/// A picture as a text attachment that names its file (`formatImagePathAttachmentText`), and the
/// bytes that text takes of the message.
pub(crate) fn image_path_attachment(name: &str, path: &Path) -> (Attachment, u64) {
    let text = format!("Image file path: {}", path.display());
    let bytes = text.len() as u64;
    let named = attachment(name, "text/plain", AttachmentKind::Text, bytes);
    (Attachment { text: Some(JsString::from(text)), ..named }, bytes)
}

/// Whether a file that is not named `.pdf` is one. A text that only mentions the signature, like
/// this program's own sources, stays a text.
fn is_unnamed_pdf(bytes: &[u8], partial: bool) -> bool {
    aiden_pdf::is_pdf(bytes)
        && (bytes.trim_ascii_start().starts_with(b"%PDF-")
            || bytes.contains(&0)
            || decode_text(bytes, partial).is_none())
}

/// `readPdfAttachment`.
fn read_pdf(
    file: &mut File,
    initial: FileSnapshot,
    identity: &PickedPathIdentity,
    remaining_batch_bytes: u64,
    path: &Path,
    name: &str,
    options: &PickedAttachmentReadOptions<'_>,
) -> Result<(Attachment, u64), String> {
    match options.pdfs {
        PdfIntake::Accepted => {}
        PdfIntake::Refused(reason) => return Err(reason.to_owned()),
        PdfIntake::Unsupported => return Err(format!("{name} isn't a supported text or image file.")),
    }
    if initial.size == 0 {
        return Err(format!("{name} is empty and can't be attached as a PDF."));
    }
    if initial.size > MAX_PDF_BYTES {
        return Err(format!("{name} is too large to attach (max 8 MB)."));
    }
    if initial.size > remaining_batch_bytes {
        return Err(batch_limit_error());
    }
    file.rewind().map_err(|_| format!("{name} couldn't be read."))?;
    let bytes = read_checked(file, MAX_PDF_BYTES, initial, identity, path, name, options)?;
    if !aiden_pdf::is_pdf(&bytes) {
        return Err(format!("{name} doesn't look like a valid PDF file."));
    }
    if aiden_pdf::pdf_encryption(&bytes).needs_password {
        return Err(format!("{name} is password-protected. Please attach an unlocked copy."));
    }
    let read = Attachment {
        data: Some(base64::engine::general_purpose::STANDARD.encode(&bytes)),
        ..attachment(name, "application/pdf", AttachmentKind::Document, initial.size)
    };
    Ok((read, initial.size))
}

fn read_one(
    path: &Path,
    remaining_batch_bytes: u64,
    options: &PickedAttachmentReadOptions<'_>,
) -> Result<(Attachment, u64), String> {
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let shown = if name.is_empty() { "The selected file" } else { name.as_str() };
    let identity = capture_identity(path, options).map_err(|_| format!("{shown} couldn't be read safely."))?;
    run_hook(options.before_open, path);
    options.ensure_active()?;
    let flags = rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOFOLLOW;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(&identity.open_path)
        .map_err(|_| format!("{shown} couldn't be read."))?;
    let stat = file.metadata().map_err(|_| format!("{shown} couldn't be read."))?;
    if !stat.is_file() {
        return Err(format!("{shown} isn't a regular file."));
    }
    let initial = FileSnapshot::of(&stat);
    assert_identity(&identity, initial)?;
    options.ensure_active()?;

    if let Some(mime_type) = image_mime(path) {
        if initial.size == 0 {
            return Err(format!("{name} is empty and can't be attached as an image."));
        }
        if initial.size > MAX_IMAGE_BYTES {
            return Err(format!("{name} is too large to attach (max 8 MB)."));
        }
        let inline = options.images == ImageIntake::Inline;
        if inline && initial.size > remaining_batch_bytes {
            return Err(batch_limit_error());
        }
        let bytes = read_checked(&mut file, MAX_IMAGE_BYTES, initial, &identity, path, &name, options)?;
        if !image_bytes_match_mime(&bytes, mime_type) {
            return Err(format!("{name} doesn't match its image file type."));
        }
        if !inline {
            let (read, text_bytes) = image_path_attachment(&name, &identity.open_path);
            return if text_bytes > remaining_batch_bytes { Err(batch_limit_error()) } else { Ok((read, text_bytes)) };
        }
        return Ok((image_attachment(&name, mime_type, &bytes), bytes.len() as u64));
    }

    if options.pdfs != PdfIntake::Unsupported && is_pdf_attachment_path(path) {
        return read_pdf(&mut file, initial, &identity, remaining_batch_bytes, path, &name, options);
    }

    let limit = MAX_TEXT_READ_BYTES.min(remaining_batch_bytes);
    if limit == 0 {
        return Err(batch_limit_error());
    }
    let bytes = read_checked(&mut file, limit, initial, &identity, path, &name, options)?;
    let partial = initial.size > bytes.len() as u64;
    if is_unnamed_pdf(&bytes, partial) {
        return read_pdf(&mut file, initial, &identity, remaining_batch_bytes, path, &name, options);
    }
    if bytes.contains(&0) {
        return Err(format!("{name} isn't a supported text or image file."));
    }
    let text = decode_text(&bytes, partial).ok_or_else(|| format!("{name} isn't valid UTF-8 text."))?;
    let text = if partial || utf16_len(text) > MAX_TEXT_CHARS { truncate_text(text) } else { text.to_owned() };
    let inline_bytes = text.len() as u64;
    if inline_bytes > remaining_batch_bytes {
        return Err(batch_limit_error());
    }
    let read = Attachment {
        text: Some(JsString::from(text)),
        ..attachment(&name, "text/plain", AttachmentKind::Text, initial.size)
    };
    Ok((read, inline_bytes))
}

/// `readPickedAttachments`: reads paths a native picker or drop gave, in order, or none of them.
pub fn read_picked_attachments(
    paths: &[PathBuf],
    options: &PickedAttachmentReadOptions<'_>,
) -> Result<Vec<Attachment>, String> {
    if paths.len() > MAX_ATTACHMENTS_PER_MESSAGE {
        return Err(format!("Up to {MAX_ATTACHMENTS_PER_MESSAGE} files can be attached to one message."));
    }
    let mut remaining = options.max_batch_bytes.unwrap_or(MAX_ATTACHMENT_BATCH_BYTES);
    if !(1..=MAX_ATTACHMENT_BATCH_BYTES).contains(&remaining) {
        return Err("Invalid attachment batch limit.".to_owned());
    }
    let mut attachments = Vec::with_capacity(paths.len());
    for path in paths {
        options.ensure_active()?;
        let (attachment, inline_bytes) = read_one(path, remaining, options)?;
        remaining = remaining.saturating_sub(inline_bytes);
        attachments.push(attachment);
    }
    options.ensure_active()?;
    Ok(attachments)
}

/// What [`select_attachment_paths`] kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedAttachmentPaths {
    /// Paths to read.
    pub paths: Vec<PathBuf>,
    /// Picked files left out.
    pub skipped: usize,
}

/// Which picked files the message still has room for: no images when it takes none, and each file
/// once.
#[must_use]
pub fn select_attachment_paths(
    picked: &[PathBuf],
    remaining_slots: usize,
    images: ImageIntake,
) -> SelectedAttachmentPaths {
    let mut seen = HashSet::new();
    let paths: Vec<PathBuf> = picked
        .iter()
        .take(200)
        .filter(|path| {
            (images != ImageIntake::Refused || !is_image_attachment_path(path)) && seen.insert(path.as_path())
        })
        .take(remaining_slots)
        .cloned()
        .collect();
    let skipped = picked.len() - paths.len();
    SelectedAttachmentPaths { paths, skipped }
}

/// One clipboard image as the window hands it over.
#[derive(Debug, Clone, Copy)]
pub struct ClipboardImage<'a> {
    /// Declared MIME type.
    pub mime_type: &'a str,
    /// Image bytes.
    pub bytes: &'a [u8],
}

/// `ValidatedClipboardAttachmentPayload`.
#[derive(Debug)]
pub struct ValidatedClipboardAttachments<'a> {
    pub(crate) images: &'a [ClipboardImage<'a>],
    /// Bytes of every image together.
    pub inline_bytes: u64,
    /// Room to reserve before converting them.
    pub representation_bytes: u64,
}

impl ValidatedClipboardAttachments<'_> {
    /// How many images there are.
    #[must_use]
    pub fn count(&self) -> usize {
        self.images.len()
    }
}

/// `validateClipboardAttachmentPayload`: checks clipboard images before reserving room.
pub fn validate_clipboard_attachments<'a>(
    images: &'a [ClipboardImage<'a>],
    remaining_slots: usize,
    remaining_inline_bytes: u64,
) -> Result<ValidatedClipboardAttachments<'a>, String> {
    if !(1..=MAX_CLIPBOARD_IMAGES).contains(&remaining_slots)
        || !(1..=MAX_ATTACHMENT_BATCH_BYTES).contains(&remaining_inline_bytes)
        || !(1..=remaining_slots).contains(&images.len())
    {
        return Err(INVALID_CLIPBOARD.to_owned());
    }
    let mut inline_bytes = 0;
    for image in images {
        let size = image.bytes.len() as u64;
        if !is_canonical_raster_image_mime_type(image.mime_type) || !(1..=MAX_IMAGE_BYTES).contains(&size) {
            return Err(INVALID_CLIPBOARD.to_owned());
        }
        inline_bytes += size;
        if inline_bytes > remaining_inline_bytes {
            return Err("Clipboard images exceed the remaining attachment data limit.".to_owned());
        }
    }
    let representation_bytes = attachment_ingestion_representation_bytes(inline_bytes, images.len())?;
    Ok(ValidatedClipboardAttachments { images, inline_bytes, representation_bytes })
}

/// `materializeClipboardAttachments`: converts admitted images; grants no filesystem access.
pub fn materialize_clipboard_attachments(
    payload: &ValidatedClipboardAttachments<'_>,
    is_active: &dyn Fn() -> bool,
) -> Result<Vec<Attachment>, String> {
    let mut attachments = Vec::with_capacity(payload.images.len());
    for image in payload.images {
        if !is_active() {
            return Err(INACTIVE.to_owned());
        }
        if !image_bytes_match_mime(image.bytes, image.mime_type) {
            return Err(IMAGE_MISMATCH.to_owned());
        }
        attachments.push(image_attachment(clipboard_image_name(image.mime_type), image.mime_type, image.bytes));
    }
    if is_active() { Ok(attachments) } else { Err(INACTIVE.to_owned()) }
}

/// `readClipboardAttachments`.
pub fn read_clipboard_attachments(
    images: &[ClipboardImage<'_>],
    remaining_slots: usize,
    remaining_inline_bytes: u64,
) -> Result<Vec<Attachment>, String> {
    let payload = validate_clipboard_attachments(images, remaining_slots, remaining_inline_bytes)?;
    materialize_clipboard_attachments(&payload, &|| true)
}
