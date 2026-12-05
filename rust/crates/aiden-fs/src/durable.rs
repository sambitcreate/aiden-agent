//! Durable-write primitives (`main/services/durable-fs.ts`).
//!
//! A crash-safe replacement stages a uniquely named sibling, flushes it, publishes it over (or
//! beside) the destination atomically, then flushes the directory so the new name survives power
//! loss. Readers observe the previous whole file or the new whole file, never a mix.
//!
//! # Flush semantics (master plan D19)
//!
//! Node's `FileHandle.sync()` is `fsync(2)`. On macOS plain `fsync` hands the data to the drive
//! but does not ask it to flush its cache; `F_FULLFSYNC` (what Rust's `File::sync_all` does on
//! Apple platforms) does, and is far slower. Two policies are therefore offered:
//!
//! - [`SyncPolicy::Node`] (`rustix::fs::fsync`): the chat store's append path (`appendMessage`,
//!   `updateMessage` during streaming), so the Rust app commits a turn at the same cost and with
//!   the same guarantee as Electron.
//! - [`SyncPolicy::Full`] (`File::sync_all`): whole-document atomic renames (`DataStore`
//!   documents such as `settings.json` and `config.json`), which are rare and user-maintained.
//!
//! Measured on the development machine (Apple silicon, APFS, `cargo test -p aiden-fs --release
//! -- --ignored measure_sync_policies --nocapture`, 200 writes of a 4 KiB chat payload through
//! [`write_file_atomic`]): plain `fsync` took a median 0.24 ms per write and `F_FULLFSYNC`
//! 10.1 ms, about 40 times slower ([`MEASURED_APPEND_PATH`]). A streamed turn writes the chat
//! payload several times, so the append path matches Node. On Linux `sync_all` is plain `fsync`,
//! so both policies cost the same there.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use aiden_core::{IdSource, RandomIds};

use crate::error::StoreError;

/// What the append-path measurement found (per atomic write through [`write_file_atomic`]).
/// Recorded by the storage builder on 2026-12-05; re-run the ignored `measure_sync_policies`
/// test to refresh.
pub const MEASURED_APPEND_PATH: &str = "macOS 27 APFS (Apple silicon, debug build, 4 KiB payload, 200 writes): Node policy (fsync) median 0.24 ms, p90 0.31 ms; Full policy (F_FULLFSYNC) median 10.1 ms, p90 14.1 ms. Linux: sync_all is fsync, so both policies cost the same";

/// How a staged file and its directory are flushed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncPolicy {
    /// Plain `fsync(2)`, as Node does.
    Node,
    /// `File::sync_all` (`F_FULLFSYNC` on macOS).
    #[default]
    Full,
}

/// Flush a directory entry table so renames and unlinks inside it are durable.
pub fn sync_directory(directory: &Path) -> io::Result<()> {
    sync_path(directory, SyncPolicy::Node)
}

/// Flush a regular file's contents and metadata (`fsync`, as Node).
pub fn sync_file(target: &Path) -> io::Result<()> {
    sync_path(target, SyncPolicy::Node)
}

/// Flush `path` with `policy`.
pub fn sync_path(path: &Path, policy: SyncPolicy) -> io::Result<()> {
    let file = File::open(path)?;
    match policy {
        SyncPolicy::Node => rustix::fs::fsync(&file).map_err(io::Error::from),
        SyncPolicy::Full => file.sync_all(),
    }
}

/// Filesystem seams for fault-injection tests (`DurableFsIo`). Production callers use
/// [`RealIo`]; a test overrides only the calls it breaks.
pub trait DurableIo: Send + Sync {
    /// Flush a staged file.
    fn sync_file(&self, target: &Path) -> io::Result<()> {
        sync_file(target)
    }
    /// Flush a directory.
    fn sync_directory(&self, directory: &Path) -> io::Result<()> {
        sync_directory(directory)
    }
    /// `rename(2)`.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }
    /// `link(2)`.
    fn link(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::hard_link(from, to)
    }
}

/// The real filesystem with Node flush semantics.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealIo;

impl DurableIo for RealIo {}

/// The real filesystem with full (`F_FULLFSYNC`) flushes.
#[derive(Debug, Clone, Copy, Default)]
pub struct FullSyncIo;

impl DurableIo for FullSyncIo {
    fn sync_file(&self, target: &Path) -> io::Result<()> {
        sync_path(target, SyncPolicy::Full)
    }
    fn sync_directory(&self, directory: &Path) -> io::Result<()> {
        sync_path(directory, SyncPolicy::Full)
    }
}

/// A fence run after the staged bytes are durable and immediately before publication.
pub type PublishFence<'a> = &'a dyn Fn() -> Result<(), StoreError>;

/// `WriteFileAtomicOptions`.
#[derive(Clone, Copy, Default)]
pub struct WriteAtomic<'a> {
    /// Exact POSIX mode of the published file, independent of the umask.
    pub mode: Option<u32>,
    /// Publish only when the destination does not exist (hard link; `EEXIST` otherwise).
    pub exclusive: bool,
    /// Skip both flushes (regenerable or ephemeral state only). Default: flush.
    pub no_fsync: bool,
    /// Create missing parent directories with this mode first.
    pub mkdir_mode: Option<u32>,
    /// `beforePublish`: a failure aborts the write and removes the staged file.
    pub before_publish: Option<PublishFence<'a>>,
    /// `assertCurrent`: a synchronous authority fence right before the publish syscall.
    pub assert_current: Option<PublishFence<'a>>,
    /// Test-only filesystem seams; [`RealIo`] when absent.
    pub io: Option<&'a dyn DurableIo>,
    /// Ids for the staging name; [`RandomIds`] when absent.
    pub ids: Option<&'a dyn IdSource>,
}

/// Bytes of the target name kept in a staging name (`STAGED_NAME_HINT_BYTES`).
pub const STAGED_NAME_HINT_BYTES: usize = 100;

/// `stagedPathFor`: `.<name, at most 100 UTF-8 bytes of whole characters>.<uuid>.tmp`.
pub fn staged_path_for(target: &Path, ids: &dyn IdSource) -> PathBuf {
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut hint = String::new();
    for ch in name.chars() {
        if hint.len() + ch.len_utf8() > STAGED_NAME_HINT_BYTES {
            break;
        }
        hint.push(ch);
    }
    parent_of(target).join(format!(".{hint}.{}.tmp", ids.uuid()))
}

/// `path.dirname`, with `.` for a bare name.
pub fn parent_of(target: &Path) -> PathBuf {
    match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// `writeFileAtomic`: atomically replace (or exclusively create) `target` with `data`.
///
/// On any failure the staged file is removed and the previous destination is untouched; a
/// directory flush failing after publication is reported while the new bytes are already whole.
pub fn write_file_atomic(target: &Path, data: &[u8], options: WriteAtomic<'_>) -> Result<(), StoreError> {
    let real = RealIo;
    let io: &dyn DurableIo = options.io.unwrap_or(&real);
    let random = RandomIds;
    let ids: &dyn IdSource = options.ids.unwrap_or(&random);
    let durable = !options.no_fsync;
    let directory = parent_of(target);
    if let Some(mode) = options.mkdir_mode {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(mode)
            .create(&directory)
            .map_err(|e| StoreError::io(&e, "mkdir", &directory))?;
    }
    let staged = staged_path_for(target, ids);
    let mut published = false;
    let result = (|| -> Result<(), StoreError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(options.mode.unwrap_or(0o666))
            .open(&staged)
            .map_err(|e| StoreError::io(&e, "open", &staged))?;
        file.write_all(data)?;
        if let Some(mode) = options.mode {
            // open()'s mode is filtered by the umask; fchmod pins the requested bits.
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        drop(file);
        if durable {
            io.sync_file(&staged)?;
        }
        if let Some(fence) = options.before_publish {
            fence()?;
        }
        if let Some(fence) = options.assert_current {
            fence()?;
        }
        if options.exclusive {
            io.link(&staged, target).map_err(|e| StoreError::io(&e, "link", target))?;
            published = true;
            fs::remove_file(&staged).ok();
        } else {
            io.rename(&staged, target).map_err(|e| StoreError::io(&e, "rename", target))?;
            published = true;
        }
        if durable {
            io.sync_directory(&directory)?;
        }
        Ok(())
    })();
    if !published || options.exclusive {
        fs::remove_file(&staged).ok();
    }
    result
}

/// `WriteJsonAtomicOptions`.
#[derive(Clone, Copy, Default)]
pub struct WriteJson<'a> {
    /// `JSON.stringify` indentation in spaces; compact when absent.
    pub space: Option<usize>,
    /// Append `\n`.
    pub trailing_newline: bool,
    /// The file options.
    pub write: WriteAtomic<'a>,
}

/// `writeJsonAtomic`: serialize with `JSON.stringify` semantics and publish.
pub fn write_json_atomic(target: &Path, value: &aiden_json::Value, options: WriteJson<'_>) -> Result<(), StoreError> {
    let mut text = match options.space {
        Some(n) if n > 0 => aiden_json::to_string_indent(value, &" ".repeat(n.min(10))),
        _ => aiden_json::to_string(value),
    };
    if options.trailing_newline {
        text.push('\n');
    }
    write_file_atomic(target, text.as_bytes(), options.write)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Re-measures [`MEASURED_APPEND_PATH`]; opt-in because it flushes hundreds of times.
    #[test]
    #[ignore = "measurement, not a check: run with --ignored --nocapture"]
    fn measure_sync_policies() {
        use aiden_core::{Clock, SystemClock};
        let clock = SystemClock::new();
        let dir = tempfile::tempdir().unwrap();
        let payload = vec![b'x'; 4096];
        for (label, io) in [("node", &RealIo as &dyn DurableIo), ("full", &FullSyncIo as &dyn DurableIo)] {
            let mut samples = Vec::new();
            for i in 0..200 {
                let target = dir.path().join(format!("chat-{label}-{}.json", i % 4));
                let start = clock.monotonic();
                write_file_atomic(
                    &target,
                    &payload,
                    WriteAtomic { mode: Some(0o600), io: Some(io), ..Default::default() },
                )
                .unwrap();
                samples.push(clock.monotonic() - start);
            }
            samples.sort();
            println!("{label}: median {:?} p90 {:?}", samples[100], samples[180]);
        }
    }
}
