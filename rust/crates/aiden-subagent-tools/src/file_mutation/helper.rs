//! Pure-Rust fd-confined file mutator engine implementing the exact `aiden-subagent-file-mutator`
//! protocol (`scripts/subagent-file-mutator.test.mjs`, `main/services/subagents/subagent-file-mutator-io.ts`).
//!
//! Uses safe `rustix::fs` descriptor-relative syscalls (`openat` with `O_NOFOLLOW`, `fstat`,
//! `renameat_with(EXCHANGE / NOREPLACE)`, `fchmod`, `fsync`, `unlinkat`) so every traversal
//! stays strictly beneath the pinned workspace root with zero `unsafe`.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

use crate::file_mutation::core::{
    MAX_SUBAGENT_FILE_CONTENT_BYTES, canonical_subagent_file_effect_id, canonical_subagent_file_relative_path,
    is_decimal_identity, is_sha256_hex, sha256_hex_bytes,
};

pub const MAX_COMMAND_BYTES: usize = 275_000;
pub const MAX_HTML_CONTENT_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutatorCheckpoint {
    BeforeStage,
    BeforeInstall,
    AfterInstall,
    AfterPrepare,
    DuringHtmlRead,
    AfterHtmlOpen,
}

pub type CheckpointHook = Arc<dyn Fn(MutatorCheckpoint) + Send + Sync>;

/// Optional deterministic test hooks mirroring the C helper's `AIDEN_SUBAGENT_FILE_MUTATOR_TEST_*`
/// markers (all in-process, zero global state).
#[derive(Clone, Default)]
pub struct MutatorTestHooks {
    pub on_checkpoint: Option<CheckpointHook>,
    pub fail_commit_fsync_once: Arc<AtomicBool>,
    pub fail_finalize_fsync_once: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperError {
    Conflict,
    Indeterminate,
    InvalidInput,
    IoFailed,
}

impl HelperError {
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::Conflict => "conflict",
            Self::Indeterminate => "indeterminate",
            Self::InvalidInput => "invalid_input",
            Self::IoFailed => "io_failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileMetadataSnapshot {
    dev: u64,
    ino: u64,
    mode: u32,
    sha256: String,
    bytes: usize,
    xattrs: BTreeMap<String, Vec<u8>>,
    has_acl: bool,
}

#[derive(Debug, Clone)]
struct RootPin {
    canonical_path: PathBuf,
    dev: u64,
    ino: u64,
}

fn parse_u64_canonical(value: &str) -> Result<u64, HelperError> {
    if !is_decimal_identity(value) {
        return Err(HelperError::InvalidInput);
    }
    value.parse::<u64>().map_err(|_| HelperError::InvalidInput)
}

pub fn encode_wire_value(value: &str) -> String {
    if value.is_empty() { "-".to_owned() } else { BASE64.encode(value.as_bytes()) }
}

pub fn decode_wire_value(encoded: &str) -> Result<String, HelperError> {
    if encoded == "-" {
        return Ok(String::new());
    }
    let decoded = BASE64.decode(encoded.as_bytes()).map_err(|_| HelperError::InvalidInput)?;
    if BASE64.encode(&decoded) != encoded {
        return Err(HelperError::InvalidInput);
    }
    String::from_utf8(decoded).map_err(|_| HelperError::InvalidInput)
}

#[cfg(unix)]
mod unix_ops {
    use super::*;
    use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags, RenameFlags, Stat};
    use std::os::fd::AsFd;

    pub fn open_pinned_root(root: &str, device: &str, inode: &str) -> Result<(RootPin, OwnedFd), HelperError> {
        let expected_dev = parse_u64_canonical(device)?;
        let expected_ino = parse_u64_canonical(inode)?;
        if !Path::new(root).is_absolute() || root.contains('\0') {
            return Err(HelperError::InvalidInput);
        }
        let fd = rfs::openat(rfs::CWD, root, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW, Mode::empty())
            .map_err(|_| HelperError::Conflict)?;
        let st = rfs::fstat(&fd).map_err(|_| HelperError::Conflict)?;
        if FileType::from_raw_mode(st.st_mode) != FileType::Directory
            || st.st_dev as u64 != expected_dev
            || st.st_ino as u64 != expected_ino
        {
            return Err(HelperError::Conflict);
        }
        Ok((RootPin { canonical_path: PathBuf::from(root), dev: expected_dev, ino: expected_ino }, fd))
    }

    pub fn verify_root_still_pinned(pin: &RootPin) -> Result<(), HelperError> {
        let st =
            rfs::statat(rfs::CWD, &pin.canonical_path, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| HelperError::Conflict)?;
        if FileType::from_raw_mode(st.st_mode) != FileType::Directory
            || st.st_dev as u64 != pin.dev
            || st.st_ino as u64 != pin.ino
        {
            return Err(HelperError::Conflict);
        }
        Ok(())
    }

    #[allow(clippy::unnecessary_cast)]
    pub fn stat_dev_ino(st: &Stat) -> (u64, u64) {
        (st.st_dev as u64, st.st_ino as u64)
    }

    /// Permission bits. `st_mode` is already 32-bit on Linux and 16-bit on macOS.
    pub fn stat_mode(st: &Stat) -> u32 {
        #[cfg(target_os = "linux")]
        let mode = st.st_mode;
        #[cfg(not(target_os = "linux"))]
        let mode = u32::from(st.st_mode);
        mode & 0o7777
    }

    pub fn open_ancestors(
        root_fd: &OwnedFd,
        components: &[&str],
        create_missing: bool,
        pause_after_first: Option<&CheckpointHook>,
    ) -> Result<OwnedFd, HelperError> {
        let mut current = rfs::openat(root_fd, ".", OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty())
            .map_err(|_| HelperError::IoFailed)?;
        for (idx, comp) in components.iter().enumerate() {
            let next = match rfs::openat(
                &current,
                *comp,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                Err(rustix::io::Errno::NOENT) if create_missing => {
                    rfs::mkdirat(&current, *comp, Mode::from_raw_mode(0o755)).map_err(|_| HelperError::Conflict)?;
                    rfs::openat(&current, *comp, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW, Mode::empty())
                        .map_err(|_| HelperError::Conflict)?
                }
                Err(_) => return Err(HelperError::Conflict),
            };
            current = next;
            if idx == 0
                && let Some(hook) = pause_after_first
            {
                hook(MutatorCheckpoint::DuringHtmlRead);
            }
        }
        Ok(current)
    }

    pub fn open_parent_for_read(
        root_fd: &OwnedFd,
        relative_path: &str,
        create_missing: bool,
        pause_after_first: Option<&CheckpointHook>,
    ) -> Result<(OwnedFd, String), HelperError> {
        let parts: Vec<&str> = relative_path.split('/').collect();
        let (leaf, ancestors) = parts.split_last().ok_or(HelperError::InvalidInput)?;
        let parent = open_ancestors(root_fd, ancestors, create_missing, pause_after_first)?;
        Ok((parent, (*leaf).to_owned()))
    }

    pub fn read_regular_fd_bounded(fd: &OwnedFd, max_bytes: usize) -> Result<(Vec<u8>, Stat), HelperError> {
        let st = rfs::fstat(fd).map_err(|_| HelperError::Conflict)?;
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            return Err(HelperError::Conflict);
        }
        if st.st_nlink != 1 {
            return Err(HelperError::Conflict);
        }
        if st.st_size < 0 || (st.st_size as usize) > max_bytes {
            return Err(HelperError::InvalidInput);
        }
        let cloned = fd.try_clone().map_err(|_| HelperError::IoFailed)?;
        let mut file = std::fs::File::from(cloned);
        let mut buf = Vec::with_capacity((st.st_size as usize).min(max_bytes));
        let mut chunk = [0u8; 8192];
        loop {
            let n = file.read(&mut chunk).map_err(|_| HelperError::IoFailed)?;
            if n == 0 {
                break;
            }
            if buf.len() + n > max_bytes {
                return Err(HelperError::InvalidInput);
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let st_after = rfs::fstat(fd).map_err(|_| HelperError::Conflict)?;
        if st_after.st_nlink != 1 {
            return Err(HelperError::Conflict);
        }
        Ok((buf, st_after))
    }

    /// A system tool on `path`; one that does not end in time has failed.
    #[cfg(target_os = "macos")]
    fn run_tool(tool: &str, args: &[&str], path: &Path) -> Result<aiden_core::BoundedOutput, HelperError> {
        let mut command = std::process::Command::new(tool);
        let output = aiden_core::bounded_output(
            command.args(args).arg(path),
            std::time::Duration::from_secs(10),
            64 * 1024 * 1024,
        )
        .map_err(|_| HelperError::IoFailed)?;
        if output.status.is_some() { Ok(output) } else { Err(HelperError::IoFailed) }
    }

    #[cfg(target_os = "macos")]
    pub fn inspect_metadata_policy(path: &Path) -> Result<(BTreeMap<String, Vec<u8>>, bool), HelperError> {
        // Check ACL via `/bin/ls -lde`: it lists each ACL entry on its own line after the file's
        // line. The mode suffix alone is not enough: `@` (any xattr, which the kernel's own
        // `com.apple.provenance` now always is) hides the `+` that marks an ACL.
        let ls_out = run_tool("/bin/ls", &["-lde", "--"], path)?;
        if !ls_out.success() {
            return Err(HelperError::Conflict);
        }
        let listing = String::from_utf8_lossy(&ls_out.stdout);
        let mut lines = listing.lines();
        let mode_has_acl =
            lines.next().and_then(|line| line.split_whitespace().next()).is_some_and(|mode| mode.ends_with('+'));
        let has_acl = mode_has_acl || lines.any(|line| !line.trim().is_empty());

        // List xattrs via `/usr/bin/xattr`.
        let list_out = run_tool("/usr/bin/xattr", &[], path)?;
        let mut xattrs = BTreeMap::new();
        for name in String::from_utf8_lossy(&list_out.stdout).lines().map(str::trim).filter(|s| !s.is_empty()) {
            let val_out = run_tool("/usr/bin/xattr", &["-px", name], path)?;
            if !val_out.success() {
                return Err(HelperError::Conflict);
            }
            let hex: String = String::from_utf8_lossy(&val_out.stdout).split_whitespace().collect();
            let mut bytes = Vec::with_capacity(hex.len() / 2);
            let hex_bytes = hex.as_bytes();
            let mut i = 0;
            while i + 1 < hex_bytes.len() {
                let pair = std::str::from_utf8(&hex_bytes[i..i + 2]).map_err(|_| HelperError::IoFailed)?;
                let b = u8::from_str_radix(pair, 16).map_err(|_| HelperError::IoFailed)?;
                bytes.push(b);
                i += 2;
            }
            xattrs.insert(name.to_owned(), bytes);
        }
        Ok((xattrs, has_acl))
    }

    #[cfg(target_os = "macos")]
    pub fn enforce_metadata_policy(xattrs: &BTreeMap<String, Vec<u8>>, has_acl: bool) -> Result<(), HelperError> {
        if has_acl {
            return Err(HelperError::Conflict);
        }
        for name in xattrs.keys() {
            if name != "com.apple.provenance" {
                return Err(HelperError::Conflict);
            }
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub fn apply_preserved_xattrs(path: &Path, xattrs: &BTreeMap<String, Vec<u8>>) -> Result<(), HelperError> {
        for (name, bytes) in xattrs {
            if name == "com.apple.provenance" {
                let mut hex = String::with_capacity(bytes.len() * 2);
                for b in bytes {
                    use std::fmt::Write as _;
                    write!(&mut hex, "{b:02x}").ok();
                }
                if !run_tool("/usr/bin/xattr", &["-wx", name, &hex], path)?.success() {
                    return Err(HelperError::IoFailed);
                }
            }
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub fn inspect_metadata_policy(path: &Path) -> Result<(BTreeMap<String, Vec<u8>>, bool), HelperError> {
        let mut list_buf = vec![0u8; 64 * 1024];
        let n = match rfs::llistxattr(path, &mut list_buf) {
            Ok(n) => n,
            Err(rustix::io::Errno::OPNOTSUPP | rustix::io::Errno::NOSYS) => return Ok((BTreeMap::new(), false)),
            Err(_) => return Err(HelperError::IoFailed),
        };
        let mut xattrs = BTreeMap::new();
        for raw_name in list_buf[..n].split(|b| *b == 0).filter(|s| !s.is_empty()) {
            let name = String::from_utf8_lossy(raw_name).into_owned();
            let mut val_buf = vec![0u8; 64 * 1024];
            let vn = rfs::lgetxattr(path, name.as_str(), &mut val_buf).map_err(|_| HelperError::Conflict)?;
            xattrs.insert(name, val_buf[..vn].to_vec());
        }
        let has_acl = xattrs.contains_key("system.posix_acl_access");
        Ok((xattrs, has_acl))
    }

    #[cfg(target_os = "linux")]
    pub fn enforce_metadata_policy(xattrs: &BTreeMap<String, Vec<u8>>, has_acl: bool) -> Result<(), HelperError> {
        if has_acl {
            return Err(HelperError::Conflict);
        }
        for name in xattrs.keys() {
            if !name.starts_with("user.") && name != "security.selinux" && name != "security.capability" {
                return Err(HelperError::Conflict);
            }
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub fn apply_preserved_xattrs(path: &Path, xattrs: &BTreeMap<String, Vec<u8>>) -> Result<(), HelperError> {
        for (name, bytes) in xattrs {
            if name.starts_with("user.") || name == "security.selinux" || name == "security.capability" {
                rfs::setxattr(path, name.as_str(), bytes, rfs::XattrFlags::empty())
                    .map_err(|_| HelperError::IoFailed)?;
            }
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn inspect_metadata_policy(_path: &Path) -> Result<(BTreeMap<String, Vec<u8>>, bool), HelperError> {
        Ok((BTreeMap::new(), false))
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn enforce_metadata_policy(_xattrs: &BTreeMap<String, Vec<u8>>, _has_acl: bool) -> Result<(), HelperError> {
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn apply_preserved_xattrs(_path: &Path, _xattrs: &BTreeMap<String, Vec<u8>>) -> Result<(), HelperError> {
        Ok(())
    }

    pub fn snapshot_file_at(
        parent_fd: &OwnedFd,
        leaf: &str,
        full_path: &Path,
    ) -> Result<FileMetadataSnapshot, HelperError> {
        let fd = rfs::openat(parent_fd, leaf, OFlags::RDONLY | OFlags::NOFOLLOW, Mode::empty())
            .map_err(|_| HelperError::Conflict)?;
        let (bytes, st) = read_regular_fd_bounded(&fd, MAX_SUBAGENT_FILE_CONTENT_BYTES)?;
        let (xattrs, has_acl) = inspect_metadata_policy(full_path)?;
        enforce_metadata_policy(&xattrs, has_acl)?;
        let (dev, ino) = stat_dev_ino(&st);
        Ok(FileMetadataSnapshot {
            dev,
            ino,
            mode: stat_mode(&st),
            sha256: sha256_hex_bytes(&bytes),
            bytes: bytes.len(),
            xattrs,
            has_acl,
        })
    }

    pub fn stage_file_in_parent(
        parent_fd: &OwnedFd,
        stage_name: &str,
        full_stage_path: &Path,
        content: &[u8],
        mode: u32,
        xattrs: &BTreeMap<String, Vec<u8>>,
    ) -> Result<(u64, u64), HelperError> {
        let fd = rfs::openat(
            parent_fd,
            stage_name,
            OFlags::CREATE | OFlags::EXCL | OFlags::RDWR | OFlags::NOFOLLOW,
            Mode::from_raw_mode((mode & 0o777) as _),
        )
        .map_err(|_| HelperError::IoFailed)?;
        rfs::fchmod(&fd, Mode::from_raw_mode((mode & 0o777) as _)).map_err(|_| HelperError::IoFailed)?;
        {
            let cloned = fd.try_clone().map_err(|_| HelperError::IoFailed)?;
            let mut file = std::fs::File::from(cloned);
            file.write_all(content).map_err(|_| HelperError::IoFailed)?;
            file.sync_all().map_err(|_| HelperError::IoFailed)?;
        }
        apply_preserved_xattrs(full_stage_path, xattrs)?;
        let st = rfs::fstat(&fd).map_err(|_| HelperError::IoFailed)?;
        Ok(stat_dev_ino(&st))
    }

    pub fn verify_parent_path(
        root_pin: &RootPin,
        relative_path: &str,
        expected_parent_dev: u64,
        expected_parent_ino: u64,
    ) -> Result<(), HelperError> {
        verify_root_still_pinned(root_pin)?;
        let root_fd = rfs::openat(
            rfs::CWD,
            &root_pin.canonical_path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map_err(|_| HelperError::Conflict)?;
        let (parent_fd, _) = open_parent_for_read(&root_fd, relative_path, false, None)?;
        let st = rfs::fstat(&parent_fd).map_err(|_| HelperError::Conflict)?;
        let (dev, ino) = stat_dev_ino(&st);
        if dev != expected_parent_dev || ino != expected_parent_ino {
            return Err(HelperError::Conflict);
        }
        Ok(())
    }

    pub fn exchange_in_parent(parent_fd: &OwnedFd, a: &str, b: &str) -> Result<(), HelperError> {
        rfs::renameat_with(parent_fd, a, parent_fd, b, RenameFlags::EXCHANGE).map_err(|_| HelperError::Conflict)
    }

    pub fn publish_absent_in_parent(parent_fd: &OwnedFd, stage: &str, leaf: &str) -> Result<(), HelperError> {
        // `linkat` fails with EEXIST if another process created `leaf` concurrently, then we unlink `stage`.
        // Works atomically on both macOS and Linux!
        rfs::linkat(parent_fd, stage, parent_fd, leaf, AtFlags::empty()).map_err(|_| HelperError::Conflict)?;
        rfs::unlinkat(parent_fd, stage, AtFlags::empty()).ok();
        Ok(())
    }

    pub fn unlink_in_parent(parent_fd: &OwnedFd, name: &str) -> Result<(), rustix::io::Errno> {
        rfs::unlinkat(parent_fd, name, AtFlags::empty())
    }

    pub fn sync_dir(parent_fd: &OwnedFd) -> Result<(), HelperError> {
        rfs::fsync(parent_fd.as_fd()).map_err(|_| HelperError::Indeterminate)
    }

    pub fn parent_dev_ino(parent_fd: &OwnedFd) -> Result<(u64, u64), HelperError> {
        let st = rfs::fstat(parent_fd).map_err(|_| HelperError::Conflict)?;
        Ok(stat_dev_ino(&st))
    }

    pub fn open_leaf_nofollow(parent_fd: &OwnedFd, leaf: &str) -> Result<Option<OwnedFd>, HelperError> {
        match rfs::openat(parent_fd, leaf, OFlags::RDONLY | OFlags::NOFOLLOW, Mode::empty()) {
            Ok(fd) => Ok(Some(fd)),
            Err(rustix::io::Errno::NOENT) => Ok(None),
            Err(_) => Err(HelperError::Conflict),
        }
    }

    pub fn stat_leaf_nofollow(parent_fd: &OwnedFd, leaf: &str) -> Result<Option<Stat>, HelperError> {
        match rfs::statat(parent_fd, leaf, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => Ok(Some(st)),
            Err(rustix::io::Errno::NOENT) => Ok(None),
            Err(_) => Err(HelperError::Conflict),
        }
    }

    pub fn overwrite_in_place_fd(fd: &OwnedFd, content: &[u8]) -> Result<(), HelperError> {
        rfs::ftruncate(fd, 0).map_err(|_| HelperError::IoFailed)?;
        let cloned = fd.try_clone().map_err(|_| HelperError::IoFailed)?;
        let mut file = std::fs::File::from(cloned);
        use std::io::Seek as _;
        file.seek(std::io::SeekFrom::Start(0)).map_err(|_| HelperError::IoFailed)?;
        file.write_all(content).map_err(|_| HelperError::IoFailed)?;
        file.sync_all().map_err(|_| HelperError::IoFailed)?;
        Ok(())
    }

    pub fn open_leaf_rdwr_nofollow(parent_fd: &OwnedFd, leaf: &str) -> Result<OwnedFd, HelperError> {
        rfs::openat(parent_fd, leaf, OFlags::RDWR | OFlags::NOFOLLOW, Mode::empty()).map_err(|_| HelperError::Conflict)
    }
}

struct InspectedTx {
    effect_id: String,
    relative_path: String,
    parent_fd: OwnedFd,
    parent_dev: u64,
    parent_ino: u64,
    leaf: String,
    expected_revision: String,
    existing_snapshot: Option<FileMetadataSnapshot>,
}

struct PreparedTx {
    effect_id: String,
    relative_path: String,
    parent_fd: OwnedFd,
    parent_dev: u64,
    parent_ino: u64,
    leaf: String,
    #[allow(dead_code)]
    expected_revision: String,
    existing_snapshot: Option<FileMetadataSnapshot>,
    postimage_content: String,
    postimage_sha256: String,
    postimage_bytes: usize,
}

struct RecoveryTx {
    effect_id: String,
    relative_path: String,
    parent_fd: OwnedFd,
    recovery_name: String,
    original_snapshot: FileMetadataSnapshot,
    unlinked: bool,
}

enum ServerState {
    Idle,
    Inspected(InspectedTx),
    Prepared(PreparedTx),
    Committed(RecoveryTx),
    Indeterminate(RecoveryTx),
}

/// Stateful in-process server speaking the exact `aiden-subagent-file-mutator` line protocol.
pub struct SubagentFileMutatorServer {
    root_pin: RootPin,
    root_fd: OwnedFd,
    hooks: MutatorTestHooks,
    state: ServerState,
    closed: bool,
}

impl SubagentFileMutatorServer {
    #[cfg(unix)]
    pub fn open(root: &str, device: &str, inode: &str, hooks: MutatorTestHooks) -> Result<Self, HelperError> {
        let (root_pin, root_fd) = unix_ops::open_pinned_root(root, device, inode)?;
        Ok(Self { root_pin, root_fd, hooks, state: ServerState::Idle, closed: false })
    }

    fn full_path(&self, relative_path: &str) -> PathBuf {
        self.root_pin.canonical_path.join(relative_path)
    }

    fn parent_dir_path(&self, relative_path: &str) -> PathBuf {
        let full = self.full_path(relative_path);
        full.parent().map_or_else(|| self.root_pin.canonical_path.clone(), Path::to_path_buf)
    }

    fn fire(&self, cp: MutatorCheckpoint) {
        if let Some(hook) = &self.hooks.on_checkpoint {
            hook(cp);
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    #[cfg(unix)]
    pub fn handle_line(&mut self, line: &str) -> String {
        if line.len() > MAX_COMMAND_BYTES {
            return format!("error {}", HelperError::InvalidInput.as_wire());
        }
        let parts: Vec<&str> = line.split(' ').collect();
        let Some(&cmd) = parts.first() else {
            return format!("error {}", HelperError::InvalidInput.as_wire());
        };
        let res = match cmd {
            "inspect" => self.cmd_inspect(&parts[1..]),
            "prepare" => self.cmd_prepare(&parts[1..]),
            "prepare-inspected" => self.cmd_prepare_inspected(&parts[1..]),
            "commit" => self.cmd_commit(&parts[1..]),
            "finalize" => self.cmd_finalize(&parts[1..]),
            "preserve" => self.cmd_preserve(&parts[1..]),
            "cancel" => self.cmd_cancel(&parts[1..]),
            "read-html" => self.cmd_read_html(&parts[1..]),
            "close" => {
                if parts.len() != 1 {
                    Err(HelperError::InvalidInput)
                } else {
                    self.closed = true;
                    Ok("ok".to_owned())
                }
            }
            _ => Err(HelperError::InvalidInput),
        };
        match res {
            Ok(ok) => ok,
            Err(err) => format!("error {}", err.as_wire()),
        }
    }

    #[cfg(unix)]
    fn cmd_read_html(&mut self, args: &[&str]) -> Result<String, HelperError> {
        if !matches!(self.state, ServerState::Idle) || args.len() != 2 {
            return Err(HelperError::InvalidInput);
        }
        let req_id = canonical_subagent_file_effect_id(args[0]).map_err(|_| HelperError::InvalidInput)?;
        let raw_path = decode_wire_value(args[1])?;
        let rel_path = canonical_subagent_file_relative_path(&raw_path).map_err(|_| HelperError::InvalidInput)?;
        unix_ops::verify_root_still_pinned(&self.root_pin)?;
        let (parent_fd, leaf) =
            unix_ops::open_parent_for_read(&self.root_fd, &rel_path, false, self.hooks.on_checkpoint.as_ref())?;
        let Some(fd) = unix_ops::open_leaf_nofollow(&parent_fd, &leaf)? else {
            return Err(HelperError::Conflict);
        };
        self.fire(MutatorCheckpoint::AfterHtmlOpen);
        let (bytes, _st) = unix_ops::read_regular_fd_bounded(&fd, MAX_HTML_CONTENT_BYTES)?;
        if bytes.is_empty() {
            return Err(HelperError::InvalidInput);
        }
        let text = String::from_utf8(bytes).map_err(|_| HelperError::InvalidInput)?;
        Ok(format!("html-read {req_id} {} {}", text.len(), encode_wire_value(&text)))
    }

    #[cfg(unix)]
    fn cmd_inspect(&mut self, args: &[&str]) -> Result<String, HelperError> {
        if !matches!(self.state, ServerState::Idle) {
            return Err(HelperError::Conflict);
        }
        if args.len() != 2 {
            return Err(HelperError::InvalidInput);
        }
        let effect_id = canonical_subagent_file_effect_id(args[0]).map_err(|_| HelperError::InvalidInput)?;
        let raw_path = decode_wire_value(args[1])?;
        let rel_path = canonical_subagent_file_relative_path(&raw_path).map_err(|_| HelperError::InvalidInput)?;
        unix_ops::verify_root_still_pinned(&self.root_pin)?;
        let (parent_fd, leaf) = match unix_ops::open_parent_for_read(&self.root_fd, &rel_path, false, None) {
            Ok(pair) => pair,
            Err(HelperError::Conflict) => unix_ops::open_parent_for_read(&self.root_fd, &rel_path, true, None)?,
            Err(e) => return Err(e),
        };
        let (parent_dev, parent_ino) = unix_ops::parent_dev_ino(&parent_fd)?;

        match unix_ops::open_leaf_nofollow(&parent_fd, &leaf)? {
            None => {
                self.state = ServerState::Inspected(InspectedTx {
                    effect_id: effect_id.clone(),
                    relative_path: rel_path,
                    parent_fd,
                    parent_dev,
                    parent_ino,
                    leaf,
                    expected_revision: "absent".to_owned(),
                    existing_snapshot: None,
                });
                Ok(format!("inspected {effect_id} absent"))
            }
            Some(fd) => {
                let (bytes, st) = unix_ops::read_regular_fd_bounded(&fd, MAX_SUBAGENT_FILE_CONTENT_BYTES)?;
                let content = String::from_utf8(bytes).map_err(|_| HelperError::InvalidInput)?;
                if content.contains('\0') {
                    return Err(HelperError::InvalidInput);
                }
                let full = self.full_path(&rel_path);
                let (xattrs, has_acl) = unix_ops::inspect_metadata_policy(&full)?;
                unix_ops::enforce_metadata_policy(&xattrs, has_acl)?;
                let sha = sha256_hex_bytes(content.as_bytes());
                let (dev, ino) = unix_ops::stat_dev_ino(&st);
                let snap = FileMetadataSnapshot {
                    dev,
                    ino,
                    mode: unix_ops::stat_mode(&st),
                    sha256: sha.clone(),
                    bytes: content.len(),
                    xattrs,
                    has_acl,
                };
                let resp = format!("inspected {effect_id} {sha} {} {}", content.len(), encode_wire_value(&content));
                self.state = ServerState::Inspected(InspectedTx {
                    effect_id,
                    relative_path: rel_path,
                    parent_fd,
                    parent_dev,
                    parent_ino,
                    leaf,
                    expected_revision: sha,
                    existing_snapshot: Some(snap),
                });
                Ok(resp)
            }
        }
    }

    #[cfg(unix)]
    fn cmd_prepare(&mut self, args: &[&str]) -> Result<String, HelperError> {
        if !matches!(self.state, ServerState::Idle) {
            return Err(HelperError::Conflict);
        }
        if args.len() != 4 {
            return Err(HelperError::InvalidInput);
        }
        let effect_id = canonical_subagent_file_effect_id(args[0]).map_err(|_| HelperError::InvalidInput)?;
        let expected = args[1];
        if expected != "absent" && !is_sha256_hex(expected) {
            return Err(HelperError::InvalidInput);
        }
        let raw_path = decode_wire_value(args[2])?;
        let rel_path = canonical_subagent_file_relative_path(&raw_path).map_err(|_| HelperError::InvalidInput)?;
        let content = decode_wire_value(args[3])?;
        if content.len() > MAX_SUBAGENT_FILE_CONTENT_BYTES || content.contains('\0') {
            return Err(HelperError::InvalidInput);
        }
        unix_ops::verify_root_still_pinned(&self.root_pin)?;
        let create_dirs = expected == "absent";
        let (parent_fd, leaf) = unix_ops::open_parent_for_read(&self.root_fd, &rel_path, create_dirs, None)?;
        let (parent_dev, parent_ino) = unix_ops::parent_dev_ino(&parent_fd)?;

        let existing_snapshot = if expected == "absent" {
            if unix_ops::stat_leaf_nofollow(&parent_fd, &leaf)?.is_some() {
                return Err(HelperError::Conflict);
            }
            None
        } else {
            let full = self.full_path(&rel_path);
            let snap = unix_ops::snapshot_file_at(&parent_fd, &leaf, &full)?;
            if snap.sha256 != expected {
                return Err(HelperError::Conflict);
            }
            Some(snap)
        };

        let post_sha = sha256_hex_bytes(content.as_bytes());
        let post_bytes = content.len();
        self.state = ServerState::Prepared(PreparedTx {
            effect_id: effect_id.clone(),
            relative_path: rel_path,
            parent_fd,
            parent_dev,
            parent_ino,
            leaf,
            expected_revision: expected.to_owned(),
            existing_snapshot,
            postimage_content: content,
            postimage_sha256: post_sha.clone(),
            postimage_bytes: post_bytes,
        });
        self.fire(MutatorCheckpoint::AfterPrepare);
        Ok(format!("prepared {effect_id} {post_sha} {post_bytes}"))
    }

    #[cfg(unix)]
    fn cmd_prepare_inspected(&mut self, args: &[&str]) -> Result<String, HelperError> {
        if args.len() != 3 {
            return Err(HelperError::InvalidInput);
        }
        let effect_id = canonical_subagent_file_effect_id(args[0]).map_err(|_| HelperError::InvalidInput)?;
        let expected = args[1];
        let content = decode_wire_value(args[2])?;
        if content.len() > MAX_SUBAGENT_FILE_CONTENT_BYTES || content.contains('\0') {
            return Err(HelperError::InvalidInput);
        }
        let insp = match &self.state {
            ServerState::Inspected(tx) if tx.effect_id == effect_id && tx.expected_revision == expected => tx,
            _ => return Err(HelperError::InvalidInput),
        };
        // Re-verify root, parent, and leaf haven't drifted since inspect.
        unix_ops::verify_parent_path(&self.root_pin, &insp.relative_path, insp.parent_dev, insp.parent_ino)?;
        if expected == "absent" {
            if unix_ops::stat_leaf_nofollow(&insp.parent_fd, &insp.leaf)?.is_some() {
                return Err(HelperError::Conflict);
            }
        } else {
            let full = self.full_path(&insp.relative_path);
            let live = unix_ops::snapshot_file_at(&insp.parent_fd, &insp.leaf, &full)?;
            if insp.existing_snapshot.as_ref() != Some(&live) {
                return Err(HelperError::Conflict);
            }
        }

        let ServerState::Inspected(insp) = std::mem::replace(&mut self.state, ServerState::Idle) else {
            unreachable!();
        };
        let post_sha = sha256_hex_bytes(content.as_bytes());
        let post_bytes = content.len();
        self.state = ServerState::Prepared(PreparedTx {
            effect_id: insp.effect_id,
            relative_path: insp.relative_path,
            parent_fd: insp.parent_fd,
            parent_dev: insp.parent_dev,
            parent_ino: insp.parent_ino,
            leaf: insp.leaf,
            expected_revision: insp.expected_revision,
            existing_snapshot: insp.existing_snapshot,
            postimage_content: content,
            postimage_sha256: post_sha.clone(),
            postimage_bytes: post_bytes,
        });
        self.fire(MutatorCheckpoint::AfterPrepare);
        Ok(format!("prepared {effect_id} {post_sha} {post_bytes}"))
    }

    #[cfg(unix)]
    fn cmd_commit(&mut self, args: &[&str]) -> Result<String, HelperError> {
        if args.len() != 1 {
            return Err(HelperError::InvalidInput);
        }
        let effect_id = args[0];
        let matches_prepared = matches!(&self.state, ServerState::Prepared(tx) if tx.effect_id == effect_id);
        if !matches_prepared {
            return Err(HelperError::InvalidInput);
        }
        let ServerState::Prepared(tx) = std::mem::replace(&mut self.state, ServerState::Idle) else {
            unreachable!();
        };

        self.fire(MutatorCheckpoint::BeforeStage);

        // Verify root & parent directory identity before staging.
        unix_ops::verify_parent_path(&self.root_pin, &tx.relative_path, tx.parent_dev, tx.parent_ino)?;
        let parent_dir = self.parent_dir_path(&tx.relative_path);
        let stage_name = format!(".aiden-subagent-file-{}-{}.tmp", tx.effect_id, Uuid::new_v4());
        let full_stage = parent_dir.join(&stage_name);
        let full_target = self.full_path(&tx.relative_path);

        if let Some(orig) = &tx.existing_snapshot {
            // Re-verify target before staging.
            let live_before = unix_ops::snapshot_file_at(&tx.parent_fd, &tx.leaf, &full_target)?;
            if &live_before != orig {
                return Err(HelperError::Conflict);
            }
            let (stage_dev, stage_ino) = unix_ops::stage_file_in_parent(
                &tx.parent_fd,
                &stage_name,
                &full_stage,
                tx.postimage_content.as_bytes(),
                orig.mode,
                &orig.xattrs,
            )?;

            self.fire(MutatorCheckpoint::BeforeInstall);

            // Re-verify root, parent, target, AND staged file right before atomic exchange.
            let check_all = (|| -> Result<(), HelperError> {
                unix_ops::verify_parent_path(&self.root_pin, &tx.relative_path, tx.parent_dev, tx.parent_ino)?;
                let live_target = unix_ops::snapshot_file_at(&tx.parent_fd, &tx.leaf, &full_target)?;
                if &live_target != orig {
                    return Err(HelperError::Conflict);
                }
                let live_stage = unix_ops::snapshot_file_at(&tx.parent_fd, &stage_name, &full_stage)?;
                if live_stage.dev != stage_dev
                    || live_stage.ino != stage_ino
                    || live_stage.mode != orig.mode
                    || live_stage.sha256 != tx.postimage_sha256
                    || live_stage.xattrs != orig.xattrs
                    || live_stage.has_acl
                {
                    return Err(HelperError::Conflict);
                }
                Ok(())
            })();
            if let Err(err) = check_all {
                unix_ops::unlink_in_parent(&tx.parent_fd, &stage_name).ok();
                return Err(err);
            }

            // Atomically exchange target <-> stage so target gets new content and stage holds original recovery.
            if let Err(err) = unix_ops::exchange_in_parent(&tx.parent_fd, &stage_name, &tx.leaf) {
                unix_ops::unlink_in_parent(&tx.parent_fd, &stage_name).ok();
                return Err(err);
            }

            // Verify displaced recovery inode matches original; if a race swapped target right at exchange, roll back!
            let displaced_ok = unix_ops::snapshot_file_at(&tx.parent_fd, &stage_name, &full_stage)
                .is_ok_and(|snap| snap.dev == orig.dev && snap.ino == orig.ino && snap.sha256 == orig.sha256);
            if !displaced_ok {
                unix_ops::exchange_in_parent(&tx.parent_fd, &stage_name, &tx.leaf).ok();
                unix_ops::unlink_in_parent(&tx.parent_fd, &stage_name).ok();
                return Err(HelperError::Conflict);
            }

            self.fire(MutatorCheckpoint::AfterInstall);

            let recovery = RecoveryTx {
                effect_id: tx.effect_id.clone(),
                relative_path: tx.relative_path,
                parent_fd: tx.parent_fd,
                recovery_name: stage_name.clone(),
                original_snapshot: orig.clone(),
                unlinked: false,
            };

            if self.hooks.fail_commit_fsync_once.swap(false, Ordering::SeqCst) {
                self.state = ServerState::Indeterminate(recovery);
                return Err(HelperError::Indeterminate);
            }
            if unix_ops::sync_dir(&recovery.parent_fd).is_err() {
                self.state = ServerState::Indeterminate(recovery);
                return Err(HelperError::Indeterminate);
            }

            let resp =
                format!("committed {} {} {} {}", tx.effect_id, tx.postimage_sha256, tx.postimage_bytes, stage_name);
            self.state = ServerState::Committed(recovery);
            Ok(resp)
        } else {
            // Absent create: stage, re-verify, publish with NOREPLACE semantics (linkat + unlink stage).
            if unix_ops::stat_leaf_nofollow(&tx.parent_fd, &tx.leaf)?.is_some() {
                return Err(HelperError::Conflict);
            }
            let empty_xattrs = BTreeMap::new();
            let _ = unix_ops::stage_file_in_parent(
                &tx.parent_fd,
                &stage_name,
                &full_stage,
                tx.postimage_content.as_bytes(),
                0o644,
                &empty_xattrs,
            )?;

            self.fire(MutatorCheckpoint::BeforeInstall);

            if unix_ops::verify_parent_path(&self.root_pin, &tx.relative_path, tx.parent_dev, tx.parent_ino).is_err() {
                unix_ops::unlink_in_parent(&tx.parent_fd, &stage_name).ok();
                return Err(HelperError::Conflict);
            }
            if let Err(err) = unix_ops::publish_absent_in_parent(&tx.parent_fd, &stage_name, &tx.leaf) {
                unix_ops::unlink_in_parent(&tx.parent_fd, &stage_name).ok();
                return Err(err);
            }
            self.fire(MutatorCheckpoint::AfterInstall);
            unix_ops::sync_dir(&tx.parent_fd).ok();
            Ok(format!("committed {} {} {} none", tx.effect_id, tx.postimage_sha256, tx.postimage_bytes))
        }
    }

    #[cfg(unix)]
    fn verify_recovery(&self, rec: &RecoveryTx) -> Result<(), HelperError> {
        let full_rec = self.parent_dir_path(&rec.relative_path).join(&rec.recovery_name);
        let live = unix_ops::snapshot_file_at(&rec.parent_fd, &rec.recovery_name, &full_rec)?;
        if live != rec.original_snapshot {
            return Err(HelperError::Conflict);
        }
        Ok(())
    }

    #[cfg(unix)]
    fn cmd_finalize(&mut self, args: &[&str]) -> Result<String, HelperError> {
        if args.len() != 1 {
            return Err(HelperError::InvalidInput);
        }
        let effect_id = args[0];
        let rec = match &mut self.state {
            ServerState::Committed(r) | ServerState::Indeterminate(r) if r.effect_id == effect_id => r,
            _ => return Err(HelperError::InvalidInput),
        };
        if !rec.unlinked {
            let full_rec = self.root_pin.canonical_path.join(&rec.relative_path);
            let parent_dir = full_rec.parent().map_or_else(|| self.root_pin.canonical_path.clone(), Path::to_path_buf);
            let live =
                unix_ops::snapshot_file_at(&rec.parent_fd, &rec.recovery_name, &parent_dir.join(&rec.recovery_name))?;
            if live != rec.original_snapshot {
                return Err(HelperError::Conflict);
            }
            unix_ops::unlink_in_parent(&rec.parent_fd, &rec.recovery_name).map_err(|_| HelperError::Conflict)?;
            rec.unlinked = true;
        }
        if self.hooks.fail_finalize_fsync_once.swap(false, Ordering::SeqCst) {
            if let ServerState::Committed(r) = std::mem::replace(&mut self.state, ServerState::Idle) {
                self.state = ServerState::Indeterminate(r);
            }
            return Err(HelperError::Indeterminate);
        }
        if unix_ops::sync_dir(&rec.parent_fd).is_err() {
            if let ServerState::Committed(r) = std::mem::replace(&mut self.state, ServerState::Idle) {
                self.state = ServerState::Indeterminate(r);
            }
            return Err(HelperError::Indeterminate);
        }
        self.state = ServerState::Idle;
        Ok(format!("finalized {effect_id}"))
    }

    #[cfg(unix)]
    fn cmd_preserve(&mut self, args: &[&str]) -> Result<String, HelperError> {
        if args.len() != 1 {
            return Err(HelperError::InvalidInput);
        }
        let effect_id = args[0];
        let rec = match &self.state {
            ServerState::Committed(r) | ServerState::Indeterminate(r) if r.effect_id == effect_id => r,
            _ => return Err(HelperError::InvalidInput),
        };
        if rec.unlinked {
            return Err(HelperError::Indeterminate);
        }
        self.verify_recovery(rec)?;
        unix_ops::sync_dir(&rec.parent_fd)?;
        self.state = ServerState::Idle;
        Ok(format!("preserved {effect_id}"))
    }

    fn cmd_cancel(&mut self, args: &[&str]) -> Result<String, HelperError> {
        if args.len() != 1 {
            return Err(HelperError::InvalidInput);
        }
        let effect_id = args[0];
        let matches = match &self.state {
            ServerState::Inspected(tx) => tx.effect_id == effect_id,
            ServerState::Prepared(tx) => tx.effect_id == effect_id,
            _ => false,
        };
        if !matches {
            return Err(HelperError::InvalidInput);
        }
        self.state = ServerState::Idle;
        Ok(format!("cancelled {effect_id}"))
    }
}

/// Runs one `SubagentFileMutatorServer` over arbitrary async streams (in-process duplex pipes).
#[cfg(unix)]
pub async fn serve_mutator_streams<R, W>(
    root: String,
    device: String,
    inode: String,
    hooks: MutatorTestHooks,
    input: R,
    mut output: W,
) -> Result<(), HelperError>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let mut server = SubagentFileMutatorServer::open(&root, &device, &inode, hooks)?;
    output.write_all(b"ready\n").await.map_err(|_| HelperError::IoFailed)?;
    output.flush().await.map_err(|_| HelperError::IoFailed)?;

    let mut reader = BufReader::new(input);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await.map_err(|_| HelperError::IoFailed)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let response = server.handle_line(trimmed);
        let mut wire = response.into_bytes();
        wire.push(b'\n');
        output.write_all(&wire).await.map_err(|_| HelperError::IoFailed)?;
        output.flush().await.map_err(|_| HelperError::IoFailed)?;
        if server.is_closed() {
            break;
        }
    }
    Ok(())
}

/// One-shot `edit-file` helper (`scripts/subagent-file-mutator.test.mjs` `parentEdit`).
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
pub fn parent_edit_file(
    root: &str,
    root_device: &str,
    root_inode: &str,
    relative_path: &str,
    file_device: &str,
    file_inode: &str,
    expected_sha256: &str,
    updated: &str,
) -> Result<(), HelperError> {
    let rel = canonical_subagent_file_relative_path(relative_path).map_err(|_| HelperError::InvalidInput)?;
    let expected_fdev = parse_u64_canonical(file_device)?;
    let expected_fino = parse_u64_canonical(file_inode)?;
    if !is_sha256_hex(expected_sha256) || updated.len() > MAX_SUBAGENT_FILE_CONTENT_BYTES {
        return Err(HelperError::InvalidInput);
    }
    let (_pin, root_fd) = unix_ops::open_pinned_root(root, root_device, root_inode)?;
    let (parent_fd, leaf) = unix_ops::open_parent_for_read(&root_fd, &rel, false, None)?;
    let fd = unix_ops::open_leaf_rdwr_nofollow(&parent_fd, &leaf)?;
    let (current_bytes, st) = unix_ops::read_regular_fd_bounded(&fd, MAX_SUBAGENT_FILE_CONTENT_BYTES)?;
    let (dev, ino) = unix_ops::stat_dev_ino(&st);
    if dev != expected_fdev || ino != expected_fino || sha256_hex_bytes(&current_bytes) != expected_sha256 {
        return Err(HelperError::Conflict);
    }
    unix_ops::overwrite_in_place_fd(&fd, updated.as_bytes())?;
    Ok(())
}

/// Existing-file identity for one-shot `write-file` (`parentWrite`).
#[derive(Debug, Clone)]
pub struct ParentWriteExisting {
    pub device: String,
    pub inode: String,
    pub expected_sha256: String,
}

/// One-shot `write-file` helper (`scripts/subagent-file-mutator.test.mjs` `parentWrite`).
#[cfg(unix)]
pub fn parent_write_file(
    root: &str,
    root_device: &str,
    root_inode: &str,
    relative_path: &str,
    existing: Option<&ParentWriteExisting>,
    updated: &str,
) -> Result<(), HelperError> {
    let rel = canonical_subagent_file_relative_path(relative_path).map_err(|_| HelperError::InvalidInput)?;
    if updated.len() > MAX_SUBAGENT_FILE_CONTENT_BYTES {
        return Err(HelperError::InvalidInput);
    }
    let (_pin, root_fd) = unix_ops::open_pinned_root(root, root_device, root_inode)?;
    let (parent_fd, leaf) = unix_ops::open_parent_for_read(&root_fd, &rel, true, None)?;
    match existing {
        Some(before) => {
            let expected_fdev = parse_u64_canonical(&before.device)?;
            let expected_fino = parse_u64_canonical(&before.inode)?;
            if !is_sha256_hex(&before.expected_sha256) {
                return Err(HelperError::InvalidInput);
            }
            let fd = unix_ops::open_leaf_rdwr_nofollow(&parent_fd, &leaf)?;
            let (current_bytes, st) = unix_ops::read_regular_fd_bounded(&fd, MAX_SUBAGENT_FILE_CONTENT_BYTES)?;
            let (dev, ino) = unix_ops::stat_dev_ino(&st);
            if dev != expected_fdev
                || ino != expected_fino
                || sha256_hex_bytes(&current_bytes) != before.expected_sha256
            {
                return Err(HelperError::Conflict);
            }
            unix_ops::overwrite_in_place_fd(&fd, updated.as_bytes())?;
            Ok(())
        }
        None => {
            if unix_ops::stat_leaf_nofollow(&parent_fd, &leaf)?.is_some() {
                return Err(HelperError::Conflict);
            }
            let stage_name = format!(".aiden-subagent-file-write-{}.tmp", Uuid::new_v4());
            let full_stage = PathBuf::from(root)
                .join(&rel)
                .parent()
                .map_or_else(|| PathBuf::from(root), Path::to_path_buf)
                .join(&stage_name);
            let empty_xattrs = BTreeMap::new();
            let _ = unix_ops::stage_file_in_parent(
                &parent_fd,
                &stage_name,
                &full_stage,
                updated.as_bytes(),
                0o644,
                &empty_xattrs,
            )?;
            if let Err(err) = unix_ops::publish_absent_in_parent(&parent_fd, &stage_name, &leaf) {
                unix_ops::unlink_in_parent(&parent_fd, &stage_name).ok();
                return Err(err);
            }
            unix_ops::sync_dir(&parent_fd).ok();
            Ok(())
        }
    }
}
