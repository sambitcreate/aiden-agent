//! Guarded reads (`main/services/regular-file-read.ts`).
//!
//! The file is opened `O_RDONLY | O_NOFOLLOW | O_NONBLOCK` and checked through the opened
//! descriptor, so a path swapped for a FIFO or a symlink can neither block nor be followed.

use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{Mode, OFlags};

use crate::error::ReadError;

/// An inode the bytes must come from (`RegularFileIdentity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    /// `st_dev`.
    pub device: u64,
    /// `st_ino`.
    pub inode: u64,
}

/// `O_NOFOLLOW` for `OpenOptionsExt::custom_flags`. The value depends on the Linux architecture
/// (0x20000 on x86_64, 0x8000 on arm64), so callers take it from here instead of spelling it out.
pub const O_NOFOLLOW: i32 = OFlags::NOFOLLOW.bits() as i32;

/// Open `path` for a guarded read: no symlink following, no blocking on FIFOs.
pub fn open_no_follow(path: &Path) -> std::io::Result<File> {
    let fd =
        rustix::fs::open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())
            .map_err(std::io::Error::from)?;
    Ok(File::from(fd))
}

/// Create or truncate `path` for writing without following a symlink. `mode` applies only to a new
/// file; an existing one keeps its own.
pub fn create_no_follow(path: &Path, mode: u32) -> std::io::Result<File> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::open(path, flags, Mode::from_bits_truncate(mode as _)).map_err(std::io::Error::from)?;
    Ok(File::from(fd))
}

/// `readRegularFile(path, maxBytes, { exclusiveIdentity })`.
pub fn read_regular_file(
    path: &Path,
    max_bytes: Option<u64>,
    identity: Option<FileIdentity>,
) -> Result<Vec<u8>, ReadError> {
    read_regular_file_observed(path, max_bytes, identity, None)
}

/// [`read_regular_file`], with `after_stat` called on the opened file once it has been checked and
/// before its bytes are read: the point where another program can still grow the file.
pub fn read_regular_file_observed(
    path: &Path,
    max_bytes: Option<u64>,
    identity: Option<FileIdentity>,
    after_stat: Option<&dyn Fn(&File)>,
) -> Result<Vec<u8>, ReadError> {
    let display = path.display().to_string();
    let mut file = open_no_follow(path)?;
    let verify = |file: &File| -> Result<(), ReadError> {
        let Some(expected) = identity else { return Ok(()) };
        let current = file.metadata()?;
        if !current.is_file()
            || current.nlink() != 1
            || current.dev() != expected.device
            || current.ino() != expected.inode
        {
            return Err(ReadError::Identity(display.clone()));
        }
        Ok(())
    };
    let info = file.metadata()?;
    if !info.is_file() {
        return Err(ReadError::NotRegular(display));
    }
    verify(&file)?;
    if let Some(after_stat) = after_stat {
        after_stat(&file);
    }
    let bytes = read_opened(&mut file, &display, info.len(), max_bytes)?;
    verify(&file)?;
    Ok(bytes)
}

fn read_opened(file: &mut File, display: &str, size: u64, max_bytes: Option<u64>) -> Result<Vec<u8>, ReadError> {
    let Some(max) = max_bytes else {
        let mut out = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        file.read_to_end(&mut out)?;
        return Ok(out);
    };
    if max == 0 || max > 9_007_199_254_740_991 || size > max {
        return Err(ReadError::TooLarge(display.to_owned()));
    }
    let mut out = Vec::new();
    let limit = max.saturating_add(1);
    file.take(limit).read_to_end(&mut out)?;
    if out.len() as u64 > max {
        return Err(ReadError::TooLarge(display.to_owned()));
    }
    Ok(out)
}

/// `decodeUtf8`: strict UTF-8 that keeps a byte-order mark (`ignoreBOM: true`), so a later write
/// can never turn invalid bytes into a different, apparently valid file.
pub fn decode_utf8(bytes: &[u8]) -> Result<&str, ReadError> {
    std::str::from_utf8(bytes).map_err(|_| ReadError::InvalidUtf8)
}

/// `readRegularUtf8File`.
pub fn read_regular_utf8_file(path: &Path) -> Result<String, ReadError> {
    let bytes = read_regular_file(path, None, None)?;
    decode_utf8(&bytes)?;
    String::from_utf8(bytes).map_err(|_| ReadError::InvalidUtf8)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::OpenOptionsExt as _;

    use super::O_NOFOLLOW;

    #[test]
    fn the_no_follow_flag_opens_real_files_and_refuses_symlinks_on_this_architecture() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        let link = dir.path().join("link");
        std::fs::write(&real, "bytes").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let open = |path| std::fs::OpenOptions::new().read(true).custom_flags(O_NOFOLLOW).open(path);

        assert_eq!(std::io::read_to_string(open(&real).unwrap()).unwrap(), "bytes");
        assert_eq!(open(&link).unwrap_err().raw_os_error(), Some(rustix::io::Errno::LOOP.raw_os_error()));
    }
}
