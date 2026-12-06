//! POSIX protection for dedicated Aiden state directories (`main/services/private-storage.ts`).
//! Never chmods an ancestor.
//!
//! The home folder is injected (TS reads `os.homedir()`), so headless callers and tests decide it.

use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use rustix::fs::{Mode, OFlags};

use crate::error::StoreError;

/// The filesystem and user lookups private storage performs. Production uses [`RealStorageIo`];
/// tests wrap it to fake the uid, count syscalls and interleave a hard link with a check.
pub trait StorageIo: Send + Sync {
    /// `process.getuid()`.
    fn uid(&self) -> u32 {
        rustix::process::getuid().as_raw()
    }

    /// `lstat`.
    fn lstat(&self, path: &Path) -> io::Result<Metadata> {
        fs::symlink_metadata(path)
    }

    /// `stat`.
    fn stat(&self, path: &Path) -> io::Result<Metadata> {
        fs::metadata(path)
    }

    /// `realpath`.
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        fs::canonicalize(path)
    }

    /// `readlink`.
    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        fs::read_link(path)
    }

    /// `readdir`: entry names in directory order.
    fn read_dir(&self, path: &Path) -> io::Result<Vec<OsString>> {
        fs::read_dir(path)?.map(|entry| entry.map(|entry| entry.file_name())).collect()
    }

    /// `open(dir, O_RDONLY | O_NOFOLLOW | O_DIRECTORY)`.
    fn open_dir(&self, path: &Path) -> io::Result<File> {
        let fd = rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(File::from(fd))
    }

    /// `open(file, O_RDONLY | O_NOFOLLOW | O_NONBLOCK)`.
    fn open_file(&self, path: &Path) -> io::Result<File> {
        crate::read::open_no_follow(path)
    }

    /// A candidate owned publication alias is about to be inspected. A test adds a third link
    /// here so the scan itself sees the raised link count.
    fn before_owned_alias_lstat(&self, _alias: &Path) {}

    /// An owned publication alias matched `target` with two links. The inode is re-checked next;
    /// a test adds a third link or performs a link-count-preserving swap here.
    fn before_owned_alias_restat(&self, _alias: &Path, _target: &Path) {}

    /// The re-check confirmed two links. The matched alias is inspected again next.
    fn before_owned_alias_recheck(&self, _alias: &Path, _target: &Path) {}
}

/// The real filesystem and this process's uid.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealStorageIo;

impl StorageIo for RealStorageIo {}

/// One symlink met while resolving a private directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymlinkHop {
    /// The link's path.
    pub path: PathBuf,
    /// Its raw target.
    pub target: PathBuf,
    /// Whether the link is the requested leaf (and so must belong to this user).
    pub require_current_user: bool,
}

/// `PrivateDirectoryResolution`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateDirectoryResolution {
    /// The requested path, resolved lexically.
    pub requested: PathBuf,
    /// The real directory.
    pub canonical: PathBuf,
    /// Ancestors checked for foreign writers.
    pub ancestors: Vec<PathBuf>,
    /// Links followed on the way.
    pub symlink_hops: Vec<SymlinkHop>,
    /// Other directories traversed.
    pub traversed_directories: Vec<PathBuf>,
}

/// What to do with an existing directory whose mode is wider than 0700.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Existing {
    /// Tighten it to 0700.
    #[default]
    Harden,
    /// Refuse it.
    Reject,
}

fn unsafe_storage(target: &Path) -> StoreError {
    StoreError::UnsafeStorage(target.display().to_string())
}

fn verify_owner(io: &dyn StorageIo, info: &Metadata, target: &Path) -> Result<(), StoreError> {
    if info.uid() != io.uid() {
        return Err(unsafe_storage(target));
    }
    Ok(())
}

fn lstat(io: &dyn StorageIo, path: &Path) -> Result<Metadata, StoreError> {
    io.lstat(path).map_err(|e| StoreError::io(&e, "lstat", path))
}

/// `path.resolve` for an absolute or relative path, without touching the filesystem.
pub fn resolve_lexically(path: &Path, cwd: &Path) -> PathBuf {
    let joined = if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) };
    let mut out = PathBuf::from("/");
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
}

fn dirname(path: &Path) -> PathBuf {
    path.parent().map_or_else(|| PathBuf::from("/"), Path::to_path_buf)
}

/// Check `directory` and every ancestor: a directory, owned by root or this user, and not
/// group/other-writable unless sticky.
fn verify_directory_chain(io: &dyn StorageIo, directory: &Path, visited: &mut Vec<PathBuf>) -> Result<(), StoreError> {
    let mut parent = directory.to_path_buf();
    loop {
        let info = lstat(io, &parent)?;
        let uid = info.uid();
        let foreign = uid != 0 && uid != io.uid();
        let mode = info.mode();
        if !info.is_dir() || foreign || ((mode & 0o022) != 0 && (mode & 0o1000) == 0) {
            return Err(unsafe_storage(&parent));
        }
        if !visited.contains(&parent) {
            visited.push(parent.clone());
        }
        let next = dirname(&parent);
        if next == parent {
            return Ok(());
        }
        parent = next;
    }
}

fn parts(value: &Path) -> Vec<String> {
    value
        .components()
        .filter_map(|c| match c {
            Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
            Component::ParentDir => Some("..".to_owned()),
            _ => None,
        })
        .collect()
}

fn verify_lexical_aliases(
    io: &dyn StorageIo,
    requested: &Path,
    ancestors: &mut Vec<PathBuf>,
    hops: &mut Vec<SymlinkHop>,
    traversed: &mut Vec<PathBuf>,
) -> Result<(), StoreError> {
    let initial = parts(requested);
    let count = initial.len();
    let mut queue: std::collections::VecDeque<(String, bool)> =
        initial.into_iter().enumerate().map(|(i, p)| (p, i + 1 == count)).collect();
    let mut resolved = PathBuf::from("/");
    let mut links = 0;
    while let Some((part, is_leaf)) = queue.pop_front() {
        if part == ".." {
            resolved = dirname(&resolved);
            continue;
        }
        let candidate = resolved.join(&part);
        let info = match io.lstat(&candidate) {
            Ok(info) => info,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(StoreError::io(&e, "lstat", &candidate)),
        };
        if !info.file_type().is_symlink() {
            resolved = candidate.clone();
            if !traversed.contains(&candidate) {
                traversed.push(candidate);
            }
            continue;
        }
        links += 1;
        if links > 40 {
            return Err(unsafe_storage(requested));
        }
        if info.uid() != 0 && info.uid() != io.uid() {
            return Err(unsafe_storage(&candidate));
        }
        verify_directory_chain(io, &resolved, ancestors)?;
        let target = io.read_link(&candidate).map_err(|e| StoreError::io(&e, "readlink", &candidate))?;
        match hops.iter_mut().find(|h| h.path == candidate) {
            Some(hop) => {
                hop.target.clone_from(&target);
                hop.require_current_user |= is_leaf;
            }
            None => {
                hops.push(SymlinkHop { path: candidate.clone(), target: target.clone(), require_current_user: is_leaf })
            }
        }
        if target.is_absolute() {
            resolved = PathBuf::from("/");
        }
        for p in parts(&target).into_iter().rev() {
            queue.push_front((p, false));
        }
    }
    Ok(())
}

/// `ensurePrivateDirectoryAsync`: create `target` (0700) if needed and prove it is a private
/// directory of this user whose ancestors no other user can replace. A symlinked root is allowed
/// when the link, its folder and its target all belong to this user; the protection then applies
/// to the target. `home` is the user's home folder, which may never be the root itself.
pub fn ensure_private_directory(
    target: &Path,
    existing: Existing,
    home: &Path,
    cwd: &Path,
) -> Result<PrivateDirectoryResolution, StoreError> {
    ensure_private_directory_with(&RealStorageIo, target, existing, home, cwd)
}

/// [`ensure_private_directory`] over an injectable filesystem (tests: uid, syscall counts).
pub fn ensure_private_directory_with(
    io: &dyn StorageIo,
    target: &Path,
    existing: Existing,
    home: &Path,
    cwd: &Path,
) -> Result<PrivateDirectoryResolution, StoreError> {
    let requested = resolve_lexically(target, cwd);
    if requested == dirname(&requested) || requested == resolve_lexically(home, cwd) {
        return Err(unsafe_storage(target));
    }
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&requested)
            .map_err(|e| StoreError::io(&e, "mkdir", &requested))?;
    }
    let mut ancestors = Vec::new();
    let mut hops = Vec::new();
    let mut traversed = Vec::new();
    verify_lexical_aliases(io, &requested, &mut ancestors, &mut hops, &mut traversed)?;
    let link = lstat(io, &requested)?;
    let mut absolute = requested.clone();
    if link.file_type().is_symlink() {
        verify_owner(io, &link, target)?;
        absolute = io.canonicalize(&requested).map_err(|e| StoreError::io(&e, "realpath", &requested))?;
        if absolute == dirname(&absolute) {
            return Err(unsafe_storage(target));
        }
    }
    let before = lstat(io, &absolute)?;
    if !before.is_dir() || before.file_type().is_symlink() {
        return Err(unsafe_storage(target));
    }
    verify_owner(io, &before, target)?;
    let home_info = io.stat(home).map_err(|e| StoreError::io(&e, "stat", home))?;
    let canonical = io.canonicalize(&absolute).map_err(|e| StoreError::io(&e, "realpath", &absolute))?;
    let canonical_home = io.canonicalize(home).map_err(|e| StoreError::io(&e, "realpath", home))?;
    if canonical == canonical_home
        || (before.ino() != 0
            && home_info.ino() != 0
            && before.dev() == home_info.dev()
            && before.ino() == home_info.ino())
    {
        return Err(unsafe_storage(target));
    }
    verify_directory_chain(io, &dirname(&canonical), &mut ancestors)?;
    let handle = io.open_dir(&absolute).map_err(|e| StoreError::io(&e, "open", &absolute))?;
    let opened = handle.metadata()?;
    verify_owner(io, &opened, target)?;
    if !opened.is_dir() || opened.dev() != before.dev() || opened.ino() != before.ino() {
        return Err(unsafe_storage(target));
    }
    if existing == Existing::Reject && (opened.mode() & 0o077) != 0 {
        return Err(unsafe_storage(target));
    }
    if (opened.mode() & 0o7777) != 0o700 {
        handle.set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    let after = lstat(io, &absolute)?;
    if after.file_type().is_symlink() || after.dev() != opened.dev() || after.ino() != opened.ino() {
        return Err(unsafe_storage(target));
    }
    if absolute != requested {
        let again = io.canonicalize(&requested).map_err(|e| StoreError::io(&e, "realpath", &requested))?;
        if again != absolute {
            return Err(unsafe_storage(target));
        }
    }
    let traversed_directories = traversed.into_iter().filter(|d| *d != canonical && !ancestors.contains(d)).collect();
    Ok(PrivateDirectoryResolution { requested, canonical, ancestors, symlink_hops: hops, traversed_directories })
}

enum LinkCheck {
    Valid,
    Retry,
    Unsafe,
    Mismatch,
}

fn lstat_or_none(io: &dyn StorageIo, path: &Path) -> Result<Option<Metadata>, StoreError> {
    match io.lstat(path) {
        Ok(info) => Ok(Some(info)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(StoreError::io(&e, "lstat", path)),
    }
}

fn same_inode(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

fn is_plain_file(info: &Metadata) -> bool {
    info.is_file() && !info.file_type().is_symlink()
}

/// `hardenPrivateFileAsync`: a missing file is fine; a symlink, special file, foreign file or a
/// hard link that is not this store's own in-flight publication (`owned_publication_paths`) is
/// refused. A healthy file is tightened to 0600.
pub fn harden_private_file(target: &Path, owned_publication_paths: &[PathBuf]) -> Result<(), StoreError> {
    harden_private_file_with(&RealStorageIo, target, owned_publication_paths)
}

/// [`harden_private_file`] over an injectable filesystem (tests: uid, link races, syscall counts).
pub fn harden_private_file_with(
    io: &dyn StorageIo,
    target: &Path,
    owned_publication_paths: &[PathBuf],
) -> Result<(), StoreError> {
    let resolved_target = resolve_lexically(target, Path::new("/"));
    let owned_others = || -> Vec<PathBuf> {
        let mut seen: Vec<PathBuf> = Vec::new();
        for other in owned_publication_paths {
            let resolved = resolve_lexically(other, Path::new("/"));
            if resolved != resolved_target && !seen.contains(&resolved) {
                seen.push(resolved);
            }
        }
        seen
    };
    let verify_owned_alias =
        |info: &Metadata, restat: &dyn Fn() -> Result<Option<Metadata>, StoreError>| -> Result<LinkCheck, StoreError> {
            let others = owned_others();
            if others.is_empty() {
                return Ok(LinkCheck::Mismatch);
            }
            let mut matched: Option<PathBuf> = None;
            for other in others {
                io.before_owned_alias_lstat(&other);
                if let Some(alias) = lstat_or_none(io, &other)?
                    && is_plain_file(&alias)
                    && same_inode(&alias, info)
                {
                    verify_owner(io, &alias, &other)?;
                    if alias.nlink() <= 1 {
                        return Ok(LinkCheck::Retry);
                    }
                    if alias.nlink() != 2 {
                        return Ok(LinkCheck::Mismatch);
                    }
                    matched = Some(other);
                    break;
                }
            }
            let Some(matched) = matched else { return Ok(LinkCheck::Mismatch) };
            io.before_owned_alias_restat(&matched, target);
            let Some(confirmed) = restat()? else { return Ok(LinkCheck::Retry) };
            if !is_plain_file(&confirmed) {
                return Ok(LinkCheck::Unsafe);
            }
            verify_owner(io, &confirmed, target)?;
            if !same_inode(&confirmed, info) {
                return Ok(LinkCheck::Retry);
            }
            match confirmed.nlink() {
                1 => return Ok(LinkCheck::Valid),
                0 => return Ok(LinkCheck::Retry),
                2 => {}
                _ => return Ok(LinkCheck::Unsafe),
            }
            io.before_owned_alias_recheck(&matched, target);
            if let Some(rechecked) = lstat_or_none(io, &matched)?
                && is_plain_file(&rechecked)
                && same_inode(&rechecked, info)
            {
                verify_owner(io, &rechecked, &matched)?;
                return Ok(match rechecked.nlink() {
                    2 => LinkCheck::Valid,
                    0 | 1 => LinkCheck::Retry,
                    _ => LinkCheck::Unsafe,
                });
            }
            let Some(after) = restat()? else { return Ok(LinkCheck::Retry) };
            if !is_plain_file(&after) {
                return Ok(LinkCheck::Unsafe);
            }
            verify_owner(io, &after, target)?;
            if !same_inode(&after, info) {
                return Ok(LinkCheck::Retry);
            }
            Ok(match after.nlink() {
                1 => LinkCheck::Valid,
                0 => LinkCheck::Retry,
                2 => LinkCheck::Mismatch,
                _ => LinkCheck::Unsafe,
            })
        };
    let check_links =
        |info: &Metadata, restat: &dyn Fn() -> Result<Option<Metadata>, StoreError>| -> Result<LinkCheck, StoreError> {
            match info.nlink() {
                1 => return Ok(LinkCheck::Valid),
                0 => return Ok(LinkCheck::Retry),
                2 => {
                    let alias = verify_owned_alias(info, restat)?;
                    if !matches!(alias, LinkCheck::Mismatch) {
                        return Ok(alias);
                    }
                }
                _ => {}
            }
            let Some(refreshed) = restat()? else { return Ok(LinkCheck::Retry) };
            if !is_plain_file(&refreshed) {
                return Ok(LinkCheck::Unsafe);
            }
            verify_owner(io, &refreshed, target)?;
            if !same_inode(&refreshed, info) {
                return Ok(LinkCheck::Retry);
            }
            match refreshed.nlink() {
                1 => return Ok(LinkCheck::Valid),
                0 => return Ok(LinkCheck::Retry),
                2 => {
                    let alias = verify_owned_alias(&refreshed, restat)?;
                    if !matches!(alias, LinkCheck::Mismatch) {
                        return Ok(alias);
                    }
                }
                _ => {}
            }
            Ok(LinkCheck::Unsafe)
        };

    for _attempt in 0..8 {
        let Some(before) = lstat_or_none(io, target)? else { return Ok(()) };
        if !is_plain_file(&before) {
            return Err(unsafe_storage(target));
        }
        verify_owner(io, &before, target)?;
        match check_links(&before, &|| lstat_or_none(io, target))? {
            LinkCheck::Unsafe | LinkCheck::Mismatch => return Err(unsafe_storage(target)),
            LinkCheck::Retry => continue,
            LinkCheck::Valid => {}
        }
        let handle = match io.open_file(target) {
            Ok(h) => h,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                let code = crate::error::io_code(&e);
                if matches!(code, Some("ELOOP" | "EMLINK")) {
                    return Err(unsafe_storage(target));
                }
                return Err(StoreError::io(&e, "open", target));
            }
        };
        let opened = handle.metadata()?;
        verify_owner(io, &opened, target)?;
        if !opened.is_file() {
            return Err(unsafe_storage(target));
        }
        if !same_inode(&opened, &before) {
            continue;
        }
        let handle_stat = || -> Result<Option<Metadata>, StoreError> { Ok(Some(handle.metadata()?)) };
        match check_links(&opened, &handle_stat)? {
            LinkCheck::Unsafe | LinkCheck::Mismatch => return Err(unsafe_storage(target)),
            LinkCheck::Retry => {
                if lstat_or_none(io, target)?.is_none() {
                    return Ok(());
                }
                continue;
            }
            LinkCheck::Valid => {}
        }
        if (opened.mode() & 0o7777) != 0o600 {
            handle.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        let Some(after) = lstat_or_none(io, target)? else { return Ok(()) };
        if !is_plain_file(&after) {
            return Err(unsafe_storage(target));
        }
        verify_owner(io, &after, target)?;
        if !same_inode(&after, &opened) {
            continue;
        }
        match check_links(&after, &|| lstat_or_none(io, target))? {
            LinkCheck::Unsafe | LinkCheck::Mismatch => return Err(unsafe_storage(target)),
            LinkCheck::Retry => continue,
            LinkCheck::Valid => return Ok(()),
        }
    }
    Err(unsafe_storage(target))
}
