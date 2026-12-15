//! Bot inbound attachment inbox writer:
//! `main/services/bot-inbound-attachment-inbox.ts` and `native/bot-inbox-writer/main.c`.
//!
//! Electron hands each write to a native helper because Node cannot create a file relative to a directory
//! descriptor. Rust can, so the same traversal runs here on its own thread: every directory below the
//! managed home is created and opened from its parent's descriptor without following links, so a swapped
//! path can never send the bytes elsewhere.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use regex::Regex;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fchmod, fstat, fsync, mkdirat, open, openat, unlinkat};
use rustix::io::Errno;

/// Telegram download size ceiling (`MAX_TELEGRAM_DOWNLOAD_BYTES` = 20 MiB).
pub const MAX_TELEGRAM_DOWNLOAD_BYTES: usize = 20 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_DIAGNOSTIC_BYTES: u64 = 4_096;

/// Runtime layout paths for locating the inbox writer helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotInboxWriterRuntimePaths {
    /// Whether running as Electron `defaultApp` (dev mode).
    pub default_app: bool,
    /// Packaged `Resources` directory (when not `default_app`).
    pub resources_path: Option<String>,
    /// Current working directory.
    pub cwd: String,
}

/// Resolve the path of the native `aiden-bot-inbox-writer` helper binary.
pub fn resolve_bot_inbox_writer_binary(runtime: &BotInboxWriterRuntimePaths) -> PathBuf {
    if !runtime.default_app
        && let Some(resources) = runtime.resources_path.as_deref().filter(|s| !s.is_empty())
    {
        return normalize_path(&PathBuf::from(resources).join("..").join("Helpers").join("aiden-bot-inbox-writer"));
    }
    normalize_path(&PathBuf::from(&runtime.cwd).join("build").join("native").join("aiden-bot-inbox-writer"))
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Revalidation lease passed to [`write_bot_inbound_attachment`].
pub struct BotInboxHomeLease<'a> {
    /// Canonical absolute managed home path.
    pub home_path: &'a Path,
    /// Expected `(device, inode)` decimal strings.
    pub device: &'a str,
    /// Expected inode decimal string.
    pub inode: &'a str,
    /// Revalidate before/after effect.
    pub revalidate_before_effect: &'a dyn Fn() -> Result<(), String>,
}

/// A hook run inside a write.
pub type BotInboxWriteHook = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// Optional test handshake hooks for verifying symlink-swap safety and the deadline.
pub struct BotInboxWriterTestControl<'a> {
    /// Run this helper, killed at the deadline, in place of the built-in writer.
    pub binary: Option<&'a Path>,
    /// Runs once the inbox directory is pinned, before anything is created in it.
    pub after_inbox_pinned: BotInboxWriteHook,
    /// Runs after the file is complete and synced, before the write returns.
    pub before_exit: BotInboxWriteHook,
}

fn is_safe_component(value: &str, max_len: usize) -> bool {
    if value.is_empty() || value.len() > max_len || value == "." || value == ".." {
        return false;
    }
    value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[allow(clippy::expect_used, reason = "compile-time constant regex")]
fn is_decimal_identity(value: &str) -> bool {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^(?:0|[1-9][0-9]*)$").expect("valid regex"));
    re.is_match(value)
}

const WRITE_FAILED: &str = "Bot inbox write failed.";
const NOT_STORED: &str = "This Bot's Telegram attachment could not be stored safely.";

fn write_failed<E>(_: E) -> String {
    WRITE_FAILED.to_owned()
}

/// `open_directory_at`: the private directory `name` in `parent`, created if missing, never a link.
fn open_directory_at(parent: &OwnedFd, name: &str) -> Result<OwnedFd, String> {
    match mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(error) => return Err(write_failed(error)),
    }
    let directory = openat(parent, name, DIRECTORY, Mode::empty()).map_err(write_failed)?;
    if fstat(&directory).map_err(write_failed)?.st_uid != rustix::process::geteuid().as_raw() {
        return Err(write_failed(()));
    }
    fchmod(&directory, Mode::RWXU).map_err(write_failed)?;
    Ok(directory)
}

const DIRECTORY: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

/// One write, owned by the thread that does it.
struct InboxWrite {
    home: PathBuf,
    device: String,
    inode: String,
    profile: String,
    leaf: String,
    bytes: Vec<u8>,
    /// The caller stopped waiting: whatever was written must go.
    abandoned: Arc<AtomicBool>,
    hooks: Option<(BotInboxWriteHook, BotInboxWriteHook)>,
}

impl InboxWrite {
    #[allow(clippy::unnecessary_cast, reason = "device ids are signed and 32-bit on macOS")]
    fn is_home(&self, home: &OwnedFd) -> Result<bool, String> {
        let metadata = fstat(home).map_err(write_failed)?;
        Ok(FileType::from_raw_mode(metadata.st_mode) == FileType::Directory
            && (metadata.st_dev as u64).to_string() == self.device
            && metadata.st_ino.to_string() == self.inode
            && metadata.st_uid == rustix::process::geteuid().as_raw())
    }

    fn run(&self) -> Result<(), String> {
        let home = open(&self.home, DIRECTORY, Mode::empty()).map_err(write_failed)?;
        if !self.is_home(&home)? {
            return Err(write_failed(()));
        }
        let inbox = [".aiden", "telegram-inbox", &self.profile]
            .into_iter()
            .try_fold(None, |parent: Option<OwnedFd>, name| {
                open_directory_at(parent.as_ref().unwrap_or(&home), name).map(Some)
            })?
            .ok_or_else(|| write_failed(()))?;
        if let Some((after_inbox_pinned, _)) = &self.hooks {
            after_inbox_pinned()?;
        }
        if !self.is_home(&home)? {
            return Err(write_failed(()));
        }
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mode = Mode::RUSR | Mode::WUSR;
        let mut file = File::from(openat(&inbox, &self.leaf, flags, mode).map_err(write_failed)?);
        let written = file
            .write_all(&self.bytes)
            .map_err(write_failed)
            .and_then(|()| fchmod(&file, mode).map_err(write_failed))
            .and_then(|()| file.sync_all().map_err(write_failed))
            .and_then(|()| fsync(&inbox).map_err(write_failed))
            .and_then(|()| self.hooks.as_ref().map_or(Ok(()), |(_, before_exit)| before_exit()))
            .and_then(|()| if self.abandoned.load(Ordering::SeqCst) { Err(write_failed(())) } else { Ok(()) });
        if written.is_err() {
            // Best effort, as the helper's own cleanup: the write has failed either way.
            unlinkat(&inbox, &self.leaf, AtFlags::empty()).and_then(|()| fsync(&inbox)).ok();
        }
        written
    }
}

/// Write one inbound attachment beneath the exact managed-home inode.
///
/// A write not done by `timeout_ms` (30 seconds by default) is stalled on its volume, a hung network or
/// FUSE mount. The caller then gets an error and moves on, and a write that completes later removes its
/// file.
pub fn write_bot_inbound_attachment(
    home: &BotInboxHomeLease<'_>,
    profile: &str,
    leaf: &str,
    bytes: &[u8],
    timeout_ms: Option<u64>,
    test_control: Option<&BotInboxWriterTestControl<'_>>,
) -> Result<PathBuf, String> {
    if !is_safe_component(profile, 120) || !is_safe_component(leaf, 200) {
        return Err("This Bot's Telegram inbox has an unsafe path component.".to_owned());
    }
    if !home.home_path.is_absolute()
        || !is_decimal_identity(home.device)
        || !is_decimal_identity(home.inode)
        || bytes.len() > MAX_TELEGRAM_DOWNLOAD_BYTES
    {
        return Err("This Bot's Telegram attachment cannot be stored safely.".to_owned());
    }
    (home.revalidate_before_effect)()?;

    let stored_path = home.home_path.join(".aiden").join("telegram-inbox").join(profile).join(leaf);
    let timeout = Duration::from_millis(timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS));

    if let Some(binary) = test_control.and_then(|control| control.binary) {
        run_helper_with_deadline(binary, home, profile, leaf, bytes, timeout)?;
    } else {
        let abandoned = Arc::new(AtomicBool::new(false));
        let write = InboxWrite {
            home: home.home_path.to_owned(),
            device: home.device.to_owned(),
            inode: home.inode.to_owned(),
            profile: profile.to_owned(),
            leaf: leaf.to_owned(),
            bytes: bytes.to_vec(),
            abandoned: Arc::clone(&abandoned),
            hooks: test_control
                .map(|control| (Arc::clone(&control.after_inbox_pinned), Arc::clone(&control.before_exit))),
        };
        let (done, finished) = mpsc::channel();
        std::thread::Builder::new()
            .name("bot-inbox-write".to_owned())
            .spawn(move || drop(done.send(write.run())))
            .map_err(|_| NOT_STORED.to_owned())?;
        match finished.recv_timeout(timeout) {
            Ok(written) => written?,
            Err(_) => {
                abandoned.store(true, Ordering::SeqCst);
                // A write that finished just as the deadline fired is still a good write.
                finished.try_recv().map_err(|_| NOT_STORED.to_owned())??;
            }
        }
    }
    (home.revalidate_before_effect)()?;
    Ok(stored_path)
}

fn run_helper_with_deadline(
    binary: &Path,
    home: &BotInboxHomeLease<'_>,
    profile: &str,
    leaf: &str,
    bytes: &[u8],
    timeout: Duration,
) -> Result<(), String> {
    const CHECK_EVERY: Duration = Duration::from_millis(10);

    let home_path = home.home_path.to_string_lossy();
    let size = bytes.len().to_string();
    let mut child = Command::new(binary)
        .args(["--home", &home_path, "--device", home.device, "--inode", home.inode])
        .args(["--profile", profile, "--leaf", leaf, "--size", &size])
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| NOT_STORED.to_owned())?;

    // A stalled helper never drains its input, so feeding it must not hold the deadline. The pipe breaks
    // when the helper exits or is killed, which ends the thread.
    if let Some(mut stdin) = child.stdin.take() {
        let bytes = bytes.to_vec();
        std::thread::spawn(move || drop(stdin.write_all(&bytes)));
    }
    let mut waited = Duration::ZERO;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if waited < timeout => {
                let pause = CHECK_EVERY.min(timeout - waited);
                std::thread::park_timeout(pause);
                waited += pause;
            }
            _ => break None,
        }
    };
    let Some(status) = status else {
        if child.kill().is_ok() {
            drop(child.wait());
        }
        return Err(NOT_STORED.to_owned());
    };
    let (mut output, mut diagnostic) = (String::new(), String::new());
    let read = child.stdout.take().map(|stdout| stdout.take(MAX_DIAGNOSTIC_BYTES).read_to_string(&mut output));
    let explained = child.stderr.take().map(|stderr| stderr.take(MAX_DIAGNOSTIC_BYTES).read_to_string(&mut diagnostic));
    if status.success() && matches!(read, Some(Ok(_))) && output == "ok\n" {
        return Ok(());
    }
    let diagnostic = diagnostic.trim();
    Err(if matches!(explained, Some(Ok(_))) && !diagnostic.is_empty() { diagnostic } else { NOT_STORED }.to_owned())
}
