//! Port of `main/services/peer-project-file-io.ts` and the shared limits of
//! `renderer/shared/peer-project-clone.ts`: fd-confined, symlink/FIFO/hardlink-safe environment
//! file I/O (via `rustix::fs::openat` with `O_NOFOLLOW | O_NONBLOCK`). Lives here so both the
//! peer client (`aiden-peer`, reading a source project) and the Remote host (`aiden-remote-host`,
//! writing a cloned project's environment files) reach the same pinned-directory code.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{Mode, OFlags, fstat, openat};

/// Maximum size of a single environment file transferred during project clone (128 KiB).
pub const PEER_PROJECT_FILE_MAX_BYTES: usize = 128 * 1024;
/// Maximum total size of environment files transferred during project clone (512 KiB).
pub const PEER_PROJECT_FILES_MAX_BYTES: usize = 512 * 1024;
/// Maximum number of environment files transferred during project clone.
pub const PEER_PROJECT_FILES_MAX_COUNT: usize = 16;

/// Root-level environment files only (`^\.(?:env|dev\.vars)(?:\.[A-Za-z0-9_-][A-Za-z0-9_.-]*)?$`, <= 80 chars).
pub fn is_peer_project_environment_file(name: &str) -> bool {
    if name.is_empty() || name.len() > 80 {
        return false;
    }
    let rest = if let Some(r) = name.strip_prefix(".env") {
        r
    } else if let Some(r) = name.strip_prefix(".dev.vars") {
        r
    } else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let Some(suffix) = rest.strip_prefix('.') else {
        return false;
    };
    let mut chars = suffix.bytes();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphanumeric() || first == b'_' || first == b'-') {
        return false;
    }
    chars.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Pinned real directory identity (`ManagedWorktreeRootIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerProjectRootIdentity {
    pub path: PathBuf,
    pub device: u64,
    pub inode: u64,
}

/// Pinned regular file identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerProjectFileIdentity {
    pub device: u64,
    pub inode: u64,
}

fn normalize_expected_root(value: &Path) -> Result<PathBuf, String> {
    let abs = if value.is_absolute() {
        value.to_path_buf()
    } else {
        std::env::current_dir().map_err(|_| "The project folder changed or is a link.".to_owned())?.join(value)
    };
    let mut normalized = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(s) = normalized.to_str() {
            for prefix in ["/tmp", "/var", "/etc"] {
                if s == prefix || s.starts_with(&format!("{prefix}/")) {
                    return Ok(PathBuf::from(format!("/private{s}")));
                }
            }
        }
    }
    Ok(normalized)
}

/// Opens `root` walking component-by-component with `O_DIRECTORY | O_NOFOLLOW` so no symlink
/// swap can redirect any path segment.
fn open_confined_root(path: &Path) -> Result<(OwnedFd, PeerProjectRootIdentity), String> {
    let expected = normalize_expected_root(path)?;
    let mut current = openat(
        rustix::fs::CWD,
        "/",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| "The project folder changed or is a link.".to_owned())?;
    for comp in expected.components() {
        match comp {
            Component::RootDir => {}
            Component::Normal(part) => {
                let next = openat(
                    &current,
                    part,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|_| "The project folder changed or is a link.".to_owned())?;
                current = next;
            }
            _ => return Err("Invalid project folder.".to_owned()),
        }
    }
    let st = fstat(&current).map_err(|_| "The project folder changed or is a link.".to_owned())?;
    Ok((current, PeerProjectRootIdentity { path: expected, device: st.st_dev as u64, inode: st.st_ino as u64 }))
}

/// Captures the real, non-symlink identity of a project root (`capturePeerProjectRoot`).
pub fn capture_peer_project_root(path: &Path) -> Result<PeerProjectRootIdentity, String> {
    let (_fd, identity) = open_confined_root(path)?;
    Ok(identity)
}

/// Asserts that the project root still points to the same `(device, inode)` (`assertPeerProjectRoot`).
pub fn assert_peer_project_root(root: &PeerProjectRootIdentity) -> Result<(), String> {
    let current = capture_peer_project_root(&root.path)?;
    if current.device != root.device || current.inode != root.inode {
        return Err("The project folder changed.".to_owned());
    }
    Ok(())
}

/// Opens and reads one confined environment file directly beneath `root` without following
/// symlinks, blocking on FIFOs, or accepting hard links or mid-read swaps (`readPeerProjectFile`).
pub fn read_peer_project_file(
    root: &PeerProjectRootIdentity,
    name: &str,
    identity: PeerProjectFileIdentity,
) -> Result<Vec<u8>, String> {
    if !is_peer_project_environment_file(name) {
        return Err("Invalid environment file.".to_owned());
    }
    let (dir_fd, current_root) = open_confined_root(&root.path)?;
    if current_root.device != root.device || current_root.inode != root.inode {
        return Err("The project folder changed.".to_owned());
    }
    let file_fd =
        openat(&dir_fd, name, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())
            .map_err(|_| "The environment file changed.".to_owned())?;
    let st = fstat(&file_fd).map_err(|_| "The environment file changed.".to_owned())?;
    let is_regular = (st.st_mode & rustix::fs::FileType::RegularFile.as_raw_mode())
        == rustix::fs::FileType::RegularFile.as_raw_mode()
        && rustix::fs::FileType::from_raw_mode(st.st_mode) == rustix::fs::FileType::RegularFile;
    if !is_regular
        || st.st_nlink != 1
        || st.st_dev as u64 != identity.device
        || st.st_ino as u64 != identity.inode
        || st.st_size < 0
        || (st.st_size as usize) > PEER_PROJECT_FILE_MAX_BYTES
    {
        return Err("The environment file changed.".to_owned());
    }
    let mut file = File::from(file_fd);
    let mut buf = Vec::with_capacity((st.st_size as usize).min(PEER_PROJECT_FILE_MAX_BYTES));
    let mut limited = (&mut file).take((PEER_PROJECT_FILE_MAX_BYTES + 1) as u64);
    limited.read_to_end(&mut buf).map_err(|_| "The environment file changed.".to_owned())?;
    if buf.len() > PEER_PROJECT_FILE_MAX_BYTES {
        return Err("An environment file is too large.".to_owned());
    }
    let after = fstat(&file).map_err(|_| "The environment file changed while being read.".to_owned())?;
    if after.st_nlink != 1
        || after.st_size != st.st_size
        || after.st_mtime != st.st_mtime
        || after.st_mtime_nsec != st.st_mtime_nsec
        || after.st_ctime != st.st_ctime
        || after.st_ctime_nsec != st.st_ctime_nsec
    {
        return Err("The environment file changed while being read.".to_owned());
    }
    Ok(buf)
}

/// Atomically creates a private (`0o600`), non-overwriting environment file directly beneath
/// `root` (`createPeerProjectFile`).
/// `aborted` is the caller's abort signal (`signal.throwIfAborted()`).
pub fn create_peer_project_file(
    root: &PeerProjectRootIdentity,
    name: &str,
    content: &str,
    aborted: &dyn Fn() -> bool,
) -> Result<(), String> {
    if !is_peer_project_environment_file(name) || content.len() > PEER_PROJECT_FILE_MAX_BYTES {
        return Err("Invalid environment file.".to_owned());
    }
    if aborted() {
        return Err("Project transfer stopped.".to_owned());
    }
    let (dir_fd, current_root) = open_confined_root(&root.path)?;
    if current_root.device != root.device || current_root.inode != root.inode {
        return Err("The project folder changed.".to_owned());
    }
    let mode = Mode::from_raw_mode(0o600);
    let file_fd = openat(
        &dir_fd,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        mode,
    )
    .map_err(|err| {
        if err == rustix::io::Errno::EXIST {
            "Environment file already exists on the destination.".to_owned()
        } else {
            "Could not create environment file.".to_owned()
        }
    })?;
    if aborted() {
        return Err("Project transfer stopped.".to_owned());
    }
    let mut file = File::from(file_fd);
    file.write_all(content.as_bytes()).map_err(|_| "Could not write environment file.".to_owned())?;
    file.sync_all().map_err(|_| "Could not sync environment file.".to_owned())?;
    Ok(())
}
