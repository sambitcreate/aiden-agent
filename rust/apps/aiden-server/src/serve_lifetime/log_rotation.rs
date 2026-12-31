//! Keeps `serve.log` to [`SERVE_LOG_MAX_BYTES`] plus one backup, `serve.log.1`
//! (`rotateServeLogIfNeeded` in `packages/cli/src/serve-lifecycle.ts`).
//!
//! port-of: packages/cli/tests/serve-startup.test.mjs

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::os::fd::{AsFd as _, BorrowedFd};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fs::{OFlags, fcntl_getfl, fstat};
use rustix::process::getuid;

use super::SERVE_LOG;

/// The size at which `serve.log` is rotated: 10 MiB.
pub const SERVE_LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;
const SERVE_LOG_BACKUP: &str = "serve.log.1";
/// How often a running server looks.
const CHECK_EVERY: Duration = Duration::from_mins(5);

/// `serve.log` when it is this person's own regular file, has one name and is too large.
fn oversized_log(agent_dir: &Path, max_bytes: u64, write: bool) -> io::Result<Option<(PathBuf, File, u64)>> {
    let path = agent_dir.join(SERVE_LOG);
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let flags = i32::try_from(flags.bits()).map_err(io::Error::other)?;
    let file = OpenOptions::new().read(true).write(write).custom_flags(flags).open(&path)?;
    let metadata = file.metadata()?;
    let own = metadata.is_file() && metadata.nlink() == 1 && metadata.uid() == getuid().as_raw();
    Ok((own && metadata.len() > max_bytes).then_some((path, file, metadata.len())))
}

/// Replaces the backup with the last `max_bytes` of the log.
fn back_up_tail(log: &mut File, size: u64, agent_dir: &Path, max_bytes: u64) -> io::Result<()> {
    let temporary = agent_dir.join(format!("{SERVE_LOG_BACKUP}.{}.tmp", uuid::Uuid::new_v4()));
    let mut copy = || -> io::Result<()> {
        let mut backup = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
        log.seek(SeekFrom::Start(size.saturating_sub(max_bytes)))?;
        io::copy(&mut log.take(max_bytes), &mut backup)?;
        fs::rename(&temporary, agent_dir.join(SERVE_LOG_BACKUP))
    };
    let copied = copy();
    if copied.is_err() {
        fs::remove_file(&temporary)?;
    }
    copied
}

fn rotate_closed(agent_dir: &Path, max_bytes: u64) -> io::Result<bool> {
    let Some((path, mut log, size)) = oversized_log(agent_dir, max_bytes, false)? else { return Ok(false) };
    if size <= max_bytes * 2 {
        log.set_permissions(fs::Permissions::from_mode(0o600))?;
        fs::rename(&path, agent_dir.join(SERVE_LOG_BACKUP))?;
    } else {
        back_up_tail(&mut log, size, agent_dir, max_bytes)?;
        fs::remove_file(&path)?;
    }
    Ok(true)
}

fn rotate_open(agent_dir: &Path, max_bytes: u64, outputs: &[BorrowedFd<'_>]) -> io::Result<bool> {
    let Some((_, mut log, size)) = oversized_log(agent_dir, max_bytes, true)? else { return Ok(false) };
    let own = fstat(&log)?;
    let mut writes_here = false;
    for output in outputs {
        let stat = fstat(output)?;
        if (stat.st_dev, stat.st_ino) == (own.st_dev, own.st_ino) {
            // A writer that does not append (`> serve.log`) keeps its offset after the cut and
            // would fill the start of the file with NUL bytes.
            if !fcntl_getfl(output)?.contains(OFlags::APPEND) {
                return Ok(false);
            }
            writes_here = true;
        }
    }
    if !writes_here {
        return Ok(false);
    }
    log.set_permissions(fs::Permissions::from_mode(0o600))?;
    back_up_tail(&mut log, size, agent_dir, max_bytes)?;
    log.set_len(0)?;
    Ok(true)
}

/// Rotates a large log before a server opens it. Never fails: a server starts without this too.
pub fn rotate_serve_log(agent_dir: &Path) {
    rotate_closed(agent_dir, SERVE_LOG_MAX_BYTES).ok();
}

/// Cuts the log this process writes to when it is too large, without closing it.
fn rotate_own_log(agent_dir: &Path) {
    rotate_open(agent_dir, SERVE_LOG_MAX_BYTES, &[io::stdout().as_fd(), io::stderr().as_fd()]).ok();
}

/// Bounds the log of a running server, now and every five minutes, until it is dropped.
#[derive(Debug)]
pub struct ServeLogRotation(tokio::task::JoinHandle<()>);

impl ServeLogRotation {
    /// Starts watching the log in `agent_dir`.
    pub fn start(agent_dir: &Path) -> Self {
        let agent_dir = agent_dir.to_path_buf();
        Self(tokio::spawn(async move {
            let mut checks = tokio::time::interval(CHECK_EVERY);
            loop {
                checks.tick().await;
                let agent_dir = agent_dir.clone();
                if tokio::task::spawn_blocking(move || rotate_own_log(&agent_dir)).await.is_err() {
                    return;
                }
            }
        }))
    }
}

impl Drop for ServeLogRotation {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test fixtures panic on malformed setup")]
mod tests {
    use std::io::Write as _;

    use super::*;

    struct Folder(tempfile::TempDir);

    impl Folder {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }
        fn write(&self, name: &str, text: &str) {
            fs::write(self.path(name), text).unwrap();
        }
        fn read(&self, name: &str) -> Option<String> {
            fs::read_to_string(self.path(name)).ok()
        }
        fn rotate(&self) -> bool {
            rotate_closed(self.0.path(), 256).unwrap_or(false)
        }
        fn rotate_open(&self, output: &File) -> bool {
            rotate_open(self.0.path(), 256, &[output.as_fd()]).unwrap_or(false)
        }
    }

    // serve-startup.test.mjs:731-756
    #[test]
    fn a_closed_log_is_renamed_or_when_very_large_cut_to_its_end() {
        let folder = Folder::new();
        assert!(!folder.rotate(), "there is no log yet");
        folder.write(SERVE_LOG, &"a".repeat(256));
        assert!(!folder.rotate());
        assert_eq!(folder.read(SERVE_LOG_BACKUP), None);

        folder.write(SERVE_LOG, &"b".repeat(300));
        assert!(folder.rotate());
        assert_eq!((folder.read(SERVE_LOG), folder.read(SERVE_LOG_BACKUP)), (None, Some("b".repeat(300))));
        assert_eq!(fs::metadata(folder.path(SERVE_LOG_BACKUP)).unwrap().mode() & 0o777, 0o600);

        folder.write(SERVE_LOG, &format!("{}{}", "x".repeat(700), "z".repeat(256)));
        assert!(folder.rotate());
        assert_eq!((folder.read(SERVE_LOG), folder.read(SERVE_LOG_BACKUP)), (None, Some("z".repeat(256))));
        assert_eq!(fs::read_dir(folder.0.path()).unwrap().count(), 1, "no temporary file stays");
    }

    // serve-startup.test.mjs:758-786
    /// ts: rotateServeLogIfNeeded refuses copyTruncate on non-append foreground stdout redirection
    #[test]
    fn an_open_log_is_cut_in_place_only_for_a_writer_that_appends_to_it() {
        let folder = Folder::new();
        let old = format!("{}{}", "p".repeat(100), "q".repeat(256));
        folder.write(SERVE_LOG, &old);
        folder.write("other.log", "");
        let open =
            |name: &str, append: bool| OpenOptions::new().write(true).append(append).open(folder.path(name)).unwrap();
        assert!(!folder.rotate_open(&open("other.log", true)));
        assert!(!folder.rotate_open(&open(SERVE_LOG, false)));
        assert_eq!((folder.read(SERVE_LOG), folder.read(SERVE_LOG_BACKUP)), (Some(old), None));

        let mut log = open(SERVE_LOG, true);
        assert!(folder.rotate_open(&log));
        log.write_all(b"after\n").unwrap();
        assert_eq!(folder.read(SERVE_LOG).unwrap(), "after\n");
        assert_eq!(folder.read(SERVE_LOG_BACKUP), Some("q".repeat(256)));
    }

    // serve-startup.test.mjs:788-815
    #[test]
    fn a_log_that_is_another_file_too_is_left_alone() {
        let folder = Folder::new();
        folder.write("target.txt", &"h".repeat(400));
        let output = OpenOptions::new().append(true).open(folder.path("target.txt")).unwrap();
        for link in [|from, to| fs::hard_link(from, to), |from, to| std::os::unix::fs::symlink(from, to)] {
            let link: fn(PathBuf, PathBuf) -> io::Result<()> = link;
            link(folder.path("target.txt"), folder.path(SERVE_LOG)).unwrap();
            assert!(!folder.rotate() && !folder.rotate_open(&output));
            assert_eq!(folder.read("target.txt"), Some("h".repeat(400)));
            assert_eq!(folder.read(SERVE_LOG_BACKUP), None);
            fs::remove_file(folder.path(SERVE_LOG)).unwrap();
        }
    }
}
