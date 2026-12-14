//! Browser recording storage & magic-byte validation (`main/services/browser/recordings.ts`).

use std::path::{Path, PathBuf};

/// Maximum recording file size (128 MiB, `BROWSER_RECORDING_MAX_BYTES` in
/// `renderer/shared/browser-recording.ts`).
pub const BROWSER_RECORDING_MAX_BYTES: u64 = 128 * 1024 * 1024;

const WEBM_MAGIC: [u8; 4] = [0x1a, 0x45, 0xdf, 0xa3];
const MP4_BOX: &[u8; 4] = b"ftyp";

/// Supported browser recording MIME types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BrowserRecordingMimeType {
    /// `video/mp4`.
    #[serde(rename = "video/mp4")]
    Mp4,
    /// `video/webm`.
    #[serde(rename = "video/webm")]
    Webm,
}

impl BrowserRecordingMimeType {
    /// File extension without dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Webm => "webm",
        }
    }

    /// MIME type string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mp4 => "video/mp4",
            Self::Webm => "video/webm",
        }
    }
}

/// `BROWSER_RECORDING_ID_PATTERN` in `renderer/shared/browser-recording.ts`:
/// `recording-` followed by a lowercase hyphenated UUID (8-4-4-4-12 hex digits).
pub fn is_browser_recording_id(id: &str) -> bool {
    let Some(uuid) = id.strip_prefix("recording-") else {
        return false;
    };
    let groups: Vec<&str> = uuid.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, len)| {
            group.len() == len && group.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

/// `<userData>/browser/recordings`.
pub fn browser_recordings_folder(user_data: &Path) -> PathBuf {
    user_data.join("browser").join("recordings")
}

/// Checks container magic bytes: WebM opens with EBML (`1a 45 df a3`), MP4 has `ftyp` at `4..8`.
pub fn browser_recording_bytes_match(bytes: &[u8], mime_type: BrowserRecordingMimeType) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    match mime_type {
        BrowserRecordingMimeType::Mp4 => &bytes[4..8] == MP4_BOX,
        BrowserRecordingMimeType::Webm => bytes[0..4] == WEBM_MAGIC,
    }
}

/// Metadata for a stored browser recording file on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBrowserRecording {
    /// Recording id.
    pub id: String,
    /// Full path inside `<userData>/browser/recordings`.
    pub path: PathBuf,
    /// Video MIME type.
    pub mime_type: BrowserRecordingMimeType,
    /// File size in bytes.
    pub size_bytes: u64,
}

/// Look up a stored recording by id; refuses malformed ids, symlinks, empty files, and >100 MiB files.
pub fn find_browser_recording(user_data: &Path, id: &str) -> Option<StoredBrowserRecording> {
    if !is_browser_recording_id(id) {
        return None;
    }
    let folder = browser_recordings_folder(user_data);
    for mime_type in [BrowserRecordingMimeType::Mp4, BrowserRecordingMimeType::Webm] {
        let file = folder.join(format!("{id}.{}", mime_type.extension()));
        let Ok(meta) = std::fs::symlink_metadata(&file) else {
            continue;
        };
        if !meta.file_type().is_file() || meta.len() < 1 || meta.len() > BROWSER_RECORDING_MAX_BYTES {
            continue;
        }
        return Some(StoredBrowserRecording { id: id.to_owned(), path: file, mime_type, size_bytes: meta.len() });
    }
    None
}

/// Read a stored recording's bytes, verifying size cap and container magic bytes.
pub fn read_browser_recording(user_data: &Path, id: &str) -> Option<(BrowserRecordingMimeType, Vec<u8>)> {
    let stored = find_browser_recording(user_data, id)?;
    let data = std::fs::read(&stored.path).ok()?;
    if data.len() as u64 > BROWSER_RECORDING_MAX_BYTES || !browser_recording_bytes_match(&data, stored.mime_type) {
        return None;
    }
    Some((stored.mime_type, data))
}

/// Write a new recording into `<userData>/browser/recordings` atomically with `0600` permissions.
pub fn save_browser_recording(
    user_data: &Path,
    id: &str,
    mime_type: BrowserRecordingMimeType,
    bytes: &[u8],
) -> Result<StoredBrowserRecording, String> {
    if !is_browser_recording_id(id) {
        return Err("Invalid browser recording id.".to_owned());
    }
    if bytes.is_empty() || bytes.len() as u64 > BROWSER_RECORDING_MAX_BYTES {
        return Err("Browser recording size is out of bounds.".to_owned());
    }
    if !browser_recording_bytes_match(bytes, mime_type) {
        return Err("Browser recording bytes do not match container format.".to_owned());
    }
    let folder = browser_recordings_folder(user_data);
    let path = folder.join(format!("{id}.{}", mime_type.extension()));
    let opts = aiden_fs::WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..Default::default() };
    aiden_fs::write_file_atomic(&path, bytes, opts).map_err(|e| e.to_string())?;
    Ok(StoredBrowserRecording { id: id.to_owned(), path, mime_type, size_bytes: bytes.len() as u64 })
}
