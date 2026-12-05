//! Errors with the same user-visible text as the TS stores (storage.md 2.1: the `Display` text
//! reaches toasts and settings rows, so it must match character for character).

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::Arc;

/// Why a guarded read refused a file (`main/services/regular-file-read.ts`). The Node error codes
/// are kept ([`ReadError::code`]) because callers branch on them.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// The OS refused the open or read (`ENOENT`, `ELOOP` for a symlink, `EACCES`, ...).
    #[error(transparent)]
    Io(#[from] io::Error),
    /// `EFTYPE`: not a regular file (FIFO, directory, socket, device).
    #[error("Refusing to read a non-regular file at {0}.")]
    NotRegular(String),
    /// `EFBIG`: above the byte ceiling, including a file that grew while it was read.
    #[error("Refusing to read an oversized file at {0}.")]
    TooLarge(String),
    /// `EIDENTITY`: not the expected single-link inode.
    #[error("Refusing to read {0}: it is not the expected single-link file.")]
    Identity(String),
    /// The bytes are not valid UTF-8 (`TextDecoder` with `fatal: true`).
    #[error("The encoded data was not valid for encoding utf-8")]
    InvalidUtf8,
}

impl ReadError {
    /// The Node error code (`ENOENT`, `ELOOP`, `EFTYPE`, `EFBIG`, `EIDENTITY`, ...).
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Io(e) => io_code(e),
            Self::NotRegular(_) => Some("EFTYPE"),
            Self::TooLarge(_) => Some("EFBIG"),
            Self::Identity(_) => Some("EIDENTITY"),
            Self::InvalidUtf8 => Some("ERR_ENCODING_INVALID_ENCODED_DATA"),
        }
    }

    /// Whether this is an ordinary "file does not exist".
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Io(e) if e.kind() == io::ErrorKind::NotFound)
    }
}

/// The Node `code` of an I/O error, from its errno.
pub fn io_code(error: &io::Error) -> Option<&'static str> {
    let errno = error.raw_os_error()?;
    let code = rustix::io::Errno::from_raw_os_error(errno);
    use rustix::io::Errno as E;
    Some(match code {
        E::NOENT => "ENOENT",
        E::EXIST => "EEXIST",
        E::ACCESS => "EACCES",
        E::PERM => "EPERM",
        E::LOOP => "ELOOP",
        E::NOTDIR => "ENOTDIR",
        E::ISDIR => "EISDIR",
        E::NOSPC => "ENOSPC",
        E::IO => "EIO",
        E::MLINK => "EMLINK",
        E::NOTEMPTY => "ENOTEMPTY",
        E::XDEV => "EXDEV",
        E::ROFS => "EROFS",
        E::BUSY => "EBUSY",
        E::INVAL => "EINVAL",
        E::NAMETOOLONG => "ENAMETOOLONG",
        _ => return None,
    })
}

/// A store failure. The first five variants carry the TS messages verbatim.
#[derive(Debug, Clone, thiserror::Error)]
pub enum StoreError {
    /// `DataStoreExternalChangeError`.
    #[error("Cannot overwrite a JSON file that changed outside the app.")]
    ExternalChange,
    /// `DataStoreCorruptWriteError`.
    #[error("Cannot overwrite a JSON file that does not parse.")]
    CorruptWrite,
    /// `DataStoreUnsafeWriteError`.
    #[error("Cannot overwrite a JSON file whose schema is not safe for this app version.")]
    UnsafeWrite,
    /// The writer lost its authority (TS: renderer document no longer active).
    #[error("The renderer document is no longer active.")]
    NotCurrent,
    /// A protected publication was attempted before any load.
    #[error("Cannot overwrite a JSON file before loading its current contents.")]
    NotLoaded,
    /// `private-storage.ts` `unsafe()`.
    #[error("Aiden storage must be a private directory or single-link file owned by this user: {0}")]
    UnsafeStorage(String),
    /// An OS error, with its Node code kept.
    #[error("{message}")]
    Io {
        /// Node-style message.
        message: String,
        /// Node code (`EACCES`, `EEXIST`, ...), when known.
        code: Option<&'static str>,
        /// The `io::ErrorKind`.
        kind: io::ErrorKind,
    },
    /// Any other failure (hooks, callers' fences).
    #[error("{0}")]
    Other(Arc<str>),
}

impl StoreError {
    /// An arbitrary failure with this message (hooks and fences).
    pub fn other(message: impl fmt::Display) -> Self {
        Self::Other(Arc::from(message.to_string()))
    }

    /// An I/O error about `path`, formatted the way Node formats it (`EACCES: ..., open '<path>'`).
    pub fn io(error: &io::Error, syscall: &str, path: &Path) -> Self {
        let code = io_code(error);
        let message = match code {
            Some(code) => format!("{code}: {error}, {syscall} '{}'", path.display()),
            None => format!("{error}, {syscall} '{}'", path.display()),
        };
        Self::Io { message, code, kind: error.kind() }
    }

    /// The Node error code, when this is an OS error.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Io { code, .. } => *code,
            _ => None,
        }
    }

    /// Whether this is "not found".
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Io { kind: io::ErrorKind::NotFound, .. })
    }
}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        let code = io_code(&error);
        let message = match code {
            Some(code) if !error.to_string().contains(code) => format!("{code}: {error}"),
            _ => error.to_string(),
        };
        Self::Io { message, code, kind: error.kind() }
    }
}

impl From<ReadError> for StoreError {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::Io(e) => e.into(),
            other => Self::Io { message: other.to_string(), code: other.code(), kind: io::ErrorKind::InvalidData },
        }
    }
}
