//! Support utilities for `design_md`: re-exports of canonical workspace primitives
//! (`canvas_config`, `offer_log`, `app_detect`, `design_notes`, `tokio_util::sync::CancellationToken`,
//! `mock_app_core::alias_path_shape_refused`, `aiden_core::utf16`), plus path confinement and
//! POSIX pinning helpers.

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Component, Path, PathBuf};

use aiden_core::{utf16_len, utf16_prefix};
use aiden_fs::open_no_follow;
use sha2::{Digest, Sha256};

pub use crate::app_server_b::mock_app_core::alias_path_shape_refused;
pub use crate::canvas_store::canvas_config::{
    AppKind, CANVAS_CONFIG_MAX_BYTES, CANVAS_CONFIG_PATH, CanvasConfig, CanvasConfigApp, DetectedApp, WebAppDetection,
    configured_roots, described_roots, is_safe_workspace_relative_path, parse_canvas_config, read_canvas_config,
};
pub use crate::canvas_store::offer_log::{OfferLog, OfferLogOptions, hmac_sha256_hex};
pub use aiden_chat_orchestration::prompt::design_notes::{
    DesignPromptMode, LIVE_DESIGN_MD_PROMPT_BULLET, design_mode_prompt_section,
};

/// macOS `O_NOFOLLOW_ANY` flag (`0x2000_0000`).
pub const O_NOFOLLOW_ANY: i32 = 0x2000_0000;

/// Race errno codes when pinning a folder (`ENOENT`, `ENOTDIR`, `ELOOP`).
pub const PIN_RACE_CODES: [&str; 3] = ["ENOENT", "ENOTDIR", "ELOOP"];

/// Error returned when an operation is cancelled via [`CancellationToken`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct AbortError {
    /// Human-readable cancellation reason.
    pub message: String,
}

impl AbortError {
    /// Construct a new abort error.
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

/// Cooperative async cancellation signal backed by [`tokio_util::sync::CancellationToken`].
#[derive(Clone, Default)]
pub struct CancellationToken(tokio_util::sync::CancellationToken);

impl std::fmt::Debug for CancellationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancellationToken").field("aborted", &self.is_aborted()).finish()
    }
}

impl From<tokio_util::sync::CancellationToken> for CancellationToken {
    fn from(inner: tokio_util::sync::CancellationToken) -> Self {
        Self(inner)
    }
}

impl CancellationToken {
    /// Create a fresh non-aborted token.
    pub fn new() -> Self {
        Self(tokio_util::sync::CancellationToken::new())
    }

    /// Create a child token that cancels when this token cancels.
    pub fn child_token(&self) -> Self {
        Self(self.0.child_token())
    }

    /// Access the underlying [`tokio_util::sync::CancellationToken`].
    pub fn as_tokio(&self) -> &tokio_util::sync::CancellationToken {
        &self.0
    }

    /// Trigger cancellation and wake all waiters.
    pub fn abort(&self) {
        self.0.cancel();
    }

    /// True once [`Self::abort`] has been called.
    pub fn is_aborted(&self) -> bool {
        self.0.is_cancelled()
    }

    /// Resolves as soon as the token is aborted (or immediately if already aborted).
    pub async fn cancelled(&self) {
        self.0.cancelled().await;
    }
}

/// Truncate `text` to at most `max_units` UTF-16 code units, appending `…` when cut.
pub fn cut_chars(text: &str, max_units: usize) -> String {
    if max_units == 0 {
        return String::new();
    }
    if utf16_len(text) <= max_units {
        return text.to_owned();
    }
    let prefix = utf16_prefix(text, max_units.saturating_sub(1));
    format!("{prefix}…")
}

/// SHA-256 hex digest of UTF-8 text.
pub fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    hex_encode(&digest)
}

/// Lowercase hex encoding.
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Strip a leading UTF-8 BOM (`\u{FEFF}`) if present.
pub fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// Lexically resolve `path` against the current working directory, collapsing `.` and `..`
/// without following symlinks (matching Node's `path.resolve`).
pub fn resolve_path_lexical(path: &Path) -> PathBuf {
    let base = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => path.to_path_buf(),
        }
    };
    let mut out = PathBuf::new();
    for comp in base.components() {
        match comp {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

/// True when `target` is equal to `root` or strictly inside `root` (component-wise).
pub fn is_path_inside(root: &Path, target: &Path) -> bool {
    target == root || target.starts_with(root)
}

/// Convert `target` relative to `root` using POSIX `/` separators.
pub fn relative_posix(root: &Path, target: &Path) -> Option<String> {
    let rel = target.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        parts.push(comp.as_os_str().to_string_lossy().into_owned());
    }
    Some(parts.join("/"))
}

/// POSIX `path.posix.normalize`.
pub fn posix_normalize(raw: &str) -> String {
    if raw.is_empty() {
        return ".".to_owned();
    }
    let is_absolute = raw.starts_with('/');
    let trailing_slash = raw.ends_with('/') && raw.len() > 1;
    let mut stack: Vec<&str> = Vec::new();
    for part in raw.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if let Some(&last) = stack.last()
                && last != ".."
            {
                stack.pop();
                continue;
            }
            if !is_absolute {
                stack.push("..");
            }
        } else {
            stack.push(part);
        }
    }
    let mut out = if is_absolute { format!("/{}", stack.join("/")) } else { stack.join("/") };
    if out.is_empty() {
        out = if is_absolute { "/".to_owned() } else { ".".to_owned() };
    } else if trailing_slash && out != "/" {
        out.push('/');
    }
    out
}

/// POSIX `path.posix.dirname`.
pub fn posix_dirname(raw: &str) -> String {
    let trimmed = raw.trim_end_matches('/');
    match trimmed.rfind('/') {
        None => ".".to_owned(),
        Some(0) => "/".to_owned(),
        Some(idx) => trimmed[..idx].to_owned(),
    }
}

/// POSIX `path.posix.basename`.
pub fn posix_basename(raw: &str) -> &str {
    let trimmed = raw.trim_end_matches('/');
    match trimmed.rfind('/') {
        None => trimmed,
        Some(idx) => &trimmed[idx + 1..],
    }
}

/// Read a regular file with `O_NOFOLLOW | O_NONBLOCK`, bounded to `cap` bytes.
pub fn read_bounded(path: &Path, cap: usize) -> Option<String> {
    let mut file = open_no_follow(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut buf = Vec::new();
    file.by_ref().take((cap as u64).saturating_add(1)).read_to_end(&mut buf).ok()?;
    if buf.len() > cap {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Canonical web-app detection delegating to `crate::app_server_a::app_detect::detect_web_app`.
pub fn detect_web_app(workspace_root: &Path) -> WebAppDetection {
    let raw = crate::app_server_a::app_detect::detect_web_app(
        workspace_root,
        &crate::app_server_a::app_detect::DetectWebAppOptions::default(),
    );
    let apps = raw
        .apps
        .into_iter()
        .map(|app| DetectedApp {
            root: app.root,
            kind: match app.kind {
                crate::app_server_a::server_core::AppKind::Web => AppKind::Web,
                crate::app_server_a::server_core::AppKind::ReactNonweb => AppKind::ReactNonweb,
                crate::app_server_a::server_core::AppKind::None => AppKind::None,
            },
        })
        .collect();
    WebAppDetection { apps, truncated: raw.truncated }
}

// ---------------------------------------------------------------------------
// Path confinement and pinning helpers for watcher & draft
// ---------------------------------------------------------------------------

/// Confined watched root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfinedRoot {
    /// Absolute real path to the folder.
    pub absolute: PathBuf,
    /// Workspace-relative POSIX path (`.` for workspace root).
    pub relative: String,
}

/// Refusal reason from [`confined_folder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfineRefusal {
    /// Short refusal code (e.g. `link`, `shape`, `not-folder`, `ENOENT`, `EACCES`).
    pub refused: String,
    /// True when the refusal describes missing/bad config shape rather than an OS/watch error.
    pub config: bool,
}

/// Extract a short errno code (1-24 ASCII uppercase/digits/underscore) or `"error"`.
pub fn code_of_io_error(err: &std::io::Error) -> String {
    if let Some(code) = aiden_fs::io_code(err)
        && is_valid_code(code)
    {
        return code.to_owned();
    }
    match err.kind() {
        std::io::ErrorKind::NotFound => "ENOENT".to_owned(),
        std::io::ErrorKind::PermissionDenied => "EACCES".to_owned(),
        std::io::ErrorKind::NotADirectory => "ENOTDIR".to_owned(),
        _ => "error".to_owned(),
    }
}

/// Validate a short error code string (1-24 chars `[A-Z0-9_]`), falling back to `"error"`.
pub fn sanitize_error_code(code: Option<&str>) -> String {
    match code {
        Some(c) if is_valid_code(c) => c.to_owned(),
        _ => "error".to_owned(),
    }
}

fn is_valid_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 24
        && code.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Confine a workspace-relative folder without following symlinks (`app-save-watch.ts`).
pub fn confined_folder(workspace_real: &Path, relative: &str) -> Result<ConfinedRoot, ConfineRefusal> {
    if relative != "." && alias_path_shape_refused(Some(relative)) {
        return Err(ConfineRefusal { refused: "shape".to_owned(), config: true });
    }
    let segments: Vec<&str> = if relative == "." { Vec::new() } else { relative.split('/').collect() };
    let mut current = workspace_real.to_path_buf();
    for segment in &segments {
        if *segment == "." || *segment == ".." {
            return Err(ConfineRefusal { refused: "shape".to_owned(), config: true });
        }
        current.push(segment);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(ConfineRefusal { refused: "link".to_owned(), config: true });
                }
                if !meta.is_dir() {
                    return Err(ConfineRefusal { refused: "not-folder".to_owned(), config: true });
                }
            }
            Err(err) => {
                let code = code_of_io_error(&err);
                let config = matches!(code.as_str(), "ENOENT" | "ENOTDIR");
                return Err(ConfineRefusal { refused: code, config });
            }
        }
    }
    match std::fs::canonicalize(&current) {
        Ok(real) if real == current => {
            let rel = if relative == "." { ".".to_owned() } else { segments.join("/") };
            Ok(ConfinedRoot { absolute: current, relative: rel })
        }
        Ok(_) => Err(ConfineRefusal { refused: "moved".to_owned(), config: true }),
        Err(err) => {
            let code = code_of_io_error(&err);
            let config = matches!(code.as_str(), "ENOENT" | "ENOTDIR");
            Err(ConfineRefusal { refused: code, config })
        }
    }
}

/// Confine an app/source root folder: every segment must be a real directory inside `workspace_root`.
pub fn confined_root(workspace_root: &Path, app_root: &str) -> Option<PathBuf> {
    if !is_safe_workspace_relative_path(app_root, None) {
        return None;
    }
    let real_workspace = std::fs::canonicalize(workspace_root).ok()?;
    let mut current = real_workspace.clone();
    if app_root != "." {
        for segment in app_root.split('/') {
            current.push(segment);
            let meta = std::fs::symlink_metadata(&current).ok()?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return None;
            }
        }
    }
    let real = std::fs::canonicalize(&current).ok()?;
    is_path_inside(&real_workspace, &real).then_some(real)
}

/// Check that the opened directory `file` is still the exact inode at `dir` and `dir` is canonical.
pub fn still_at(file: &File, dir: &Path) -> bool {
    let Ok(held) = file.metadata() else { return false };
    let Ok(now) = std::fs::symlink_metadata(dir) else { return false };
    let Ok(real) = std::fs::canonicalize(dir) else { return false };
    real == dir && now.is_dir() && held.dev() == now.dev() && held.ino() == now.ino()
}

/// Platform `O_DIRECTORY` flag.
#[cfg(target_os = "macos")]
pub const OS_O_DIRECTORY: i32 = 0x0010_0000;
/// Platform `O_NOFOLLOW` flag.
#[cfg(target_os = "macos")]
pub const OS_O_NOFOLLOW: i32 = 0x0000_0100;

/// Platform `O_DIRECTORY` flag (x86_64 Linux).
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub const OS_O_DIRECTORY: i32 = 0o200_000;
/// Platform `O_NOFOLLOW` flag (x86_64 Linux).
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub const OS_O_NOFOLLOW: i32 = 0o400_000;

/// Platform `O_DIRECTORY` flag (aarch64 Linux).
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub const OS_O_DIRECTORY: i32 = 0o40_000;
/// Platform `O_NOFOLLOW` flag (aarch64 Linux).
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub const OS_O_NOFOLLOW: i32 = 0o100_000;

/// Fallback flags for other Unix targets.
#[cfg(not(any(
    target_os = "macos",
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "aarch64")
)))]
pub const OS_O_DIRECTORY: i32 = 0;
/// Fallback flags for other Unix targets.
#[cfg(not(any(
    target_os = "macos",
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "aarch64")
)))]
pub const OS_O_NOFOLLOW: i32 = 0;

/// Open a directory with exact custom POSIX flags.
pub fn open_dir_with_flags(folder: &Path, flags: i32) -> std::io::Result<File> {
    OpenOptions::new().read(true).custom_flags(flags).open(folder)
}

/// Linux folder pin: opens `O_RDONLY | O_DIRECTORY | O_NOFOLLOW` and resolves `/proc/self/fd/<fd>`.
pub fn linux_pin_folder_handle(folder: &Path) -> std::io::Result<(File, PathBuf, PathBuf)> {
    let file = open_dir_with_flags(folder, OS_O_DIRECTORY | OS_O_NOFOLLOW)?;
    let watch_path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
    let real = std::fs::read_link(&watch_path)?;
    Ok((file, watch_path, real))
}
