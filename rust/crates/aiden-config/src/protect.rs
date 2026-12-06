//! `createCachedProtector` (`portable-config-core.ts:1314-1831`): `protectConfigDirectory`
//! behind a verified stat signature, so a warm read skips the directory scan and the file
//! harden while still noticing permission, symlink, ownership and hard-link changes.
//!
//! Every filesystem call goes through [`aiden_fs::StorageIo`], which is what lets a test fake
//! the uid, inject a file between the scan and the capture, and count syscalls.

use std::collections::HashSet;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_fs::{
    Existing, PrivateDirectoryResolution, StorageIo, StoreError, ensure_private_directory_with,
    harden_private_file_with, is_data_store_recovery_file,
};

use crate::stores::CONFIG_FILENAME;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn lstat(io: &dyn StorageIo, path: &Path) -> Result<Metadata, StoreError> {
    io.lstat(path).map_err(|e| StoreError::io(&e, "lstat", path))
}

fn lstat_maybe_missing(io: &dyn StorageIo, path: &Path) -> Result<Option<Metadata>, StoreError> {
    match io.lstat(path) {
        Ok(info) => Ok(Some(info)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(StoreError::io(&e, "lstat", path)),
    }
}

fn mtime_ns(info: &Metadata) -> i128 {
    i128::from(info.mtime()) * 1_000_000_000 + i128::from(info.mtime_nsec())
}

fn ctime_ns(info: &Metadata) -> i128 {
    i128::from(info.ctime()) * 1_000_000_000 + i128::from(info.ctime_nsec())
}

/// `ProtectAncestorSignature`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AncestorSignature {
    path: PathBuf,
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
}

/// `ProtectSymlinkHopSignature`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SymlinkHopSignature {
    path: PathBuf,
    target: PathBuf,
    require_current_user: bool,
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    size: u64,
    mtime_ns: i128,
    ctime_ns: i128,
    /// `birthtimeNs`: `st_birthtime` (macOS) or statx `btime` (Linux); `None` where the
    /// filesystem does not record one, which Node reports as a constant too.
    birthtime: Option<std::time::SystemTime>,
}

/// `ProtectTraversedDirSignature`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TraversedDirSignature {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

/// `ProtectFileSignature`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileSignature {
    path: PathBuf,
    dev: u64,
    ino: u64,
    size: u64,
    mtime_ns: i128,
    ctime_ns: i128,
}

/// `ProtectSignature["configFile"]`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ConfigFileSignature {
    Absent { path: PathBuf },
    Present(FileSignature),
}

/// `ProtectSignature`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProtectSignature {
    root: PathBuf,
    canonical: PathBuf,
    home_dir: PathBuf,
    uid: u32,
    ancestors: Vec<AncestorSignature>,
    symlink_hops: Vec<SymlinkHopSignature>,
    traversed_directories: Vec<TraversedDirSignature>,
    dir: FileSignature,
    config_file: ConfigFileSignature,
    secondary_files: Vec<FileSignature>,
}

fn is_safe_ancestor(info: &Metadata, uid: u32) -> bool {
    info.is_dir()
        && !info.file_type().is_symlink()
        && (info.uid() == 0 || info.uid() == uid)
        && ((info.mode() & 0o022) == 0 || (info.mode() & 0o1000) != 0)
}

fn is_valid_symlink_hop(info: &Metadata, require_current_user: bool, uid: u32) -> bool {
    info.file_type().is_symlink()
        && (if require_current_user { info.uid() == uid } else { info.uid() == 0 || info.uid() == uid })
}

fn is_private_dir(info: &Metadata, uid: u32) -> bool {
    info.is_dir() && !info.file_type().is_symlink() && info.uid() == uid && (info.mode() & 0o7777) == 0o700
}

fn is_private_single_link_file(info: &Metadata, uid: u32) -> bool {
    info.is_file()
        && !info.file_type().is_symlink()
        && info.uid() == uid
        && (info.mode() & 0o7777) == 0o600
        && info.nlink() == 1
}

fn same_dir_baseline(left: &Metadata, right: &Metadata) -> bool {
    left.dev() == right.dev()
        && left.ino() == right.ino()
        && left.size() == right.size()
        && left.mtime() == right.mtime()
        && left.mtime_nsec() == right.mtime_nsec()
        && left.ctime() == right.ctime()
        && left.ctime_nsec() == right.ctime_nsec()
}

/// `verifyProtectSignature`: every recorded fact still holds, so the cache may be trusted.
fn verify_signature(io: &dyn StorageIo, sig: &ProtectSignature, root: &Path, home: &Path, uid: u32) -> bool {
    verify_signature_inner(io, sig, root, home, uid).unwrap_or(false)
}

fn verify_signature_inner(
    io: &dyn StorageIo,
    sig: &ProtectSignature,
    root: &Path,
    home: &Path,
    uid: u32,
) -> Result<bool, StoreError> {
    if sig.root != root || sig.uid != uid || sig.home_dir != home {
        return Ok(false);
    }
    for expected in &sig.ancestors {
        let actual = lstat(io, &expected.path)?;
        if !is_safe_ancestor(&actual, uid)
            || actual.dev() != expected.dev
            || actual.ino() != expected.ino
            || actual.mode() != expected.mode
            || actual.uid() != expected.uid
        {
            return Ok(false);
        }
    }
    for expected in &sig.symlink_hops {
        let actual = lstat(io, &expected.path)?;
        let target = io.read_link(&expected.path).map_err(|e| StoreError::io(&e, "readlink", &expected.path))?;
        if target != expected.target
            || !is_valid_symlink_hop(&actual, expected.require_current_user, uid)
            || actual.dev() != expected.dev
            || actual.ino() != expected.ino
            || actual.mode() != expected.mode
            || actual.uid() != expected.uid
            || actual.size() != expected.size
            || mtime_ns(&actual) != expected.mtime_ns
            || ctime_ns(&actual) != expected.ctime_ns
            || actual.created().ok() != expected.birthtime
        {
            return Ok(false);
        }
    }
    for expected in &sig.traversed_directories {
        let actual = lstat(io, &expected.path)?;
        if !actual.is_dir()
            || actual.file_type().is_symlink()
            || actual.dev() != expected.dev
            || actual.ino() != expected.ino
        {
            return Ok(false);
        }
    }
    let dir_stat = lstat(io, &sig.dir.path)?;
    if !is_private_dir(&dir_stat, uid)
        || dir_stat.dev() != sig.dir.dev
        || dir_stat.ino() != sig.dir.ino
        || dir_stat.size() != sig.dir.size
        || mtime_ns(&dir_stat) != sig.dir.mtime_ns
        || ctime_ns(&dir_stat) != sig.dir.ctime_ns
    {
        return Ok(false);
    }
    match &sig.config_file {
        ConfigFileSignature::Absent { path } => {
            if lstat_maybe_missing(io, path)?.is_some() {
                return Ok(false);
            }
        }
        ConfigFileSignature::Present(expected) => {
            let Some(actual) = lstat_maybe_missing(io, &expected.path)? else { return Ok(false) };
            if !is_private_single_link_file(&actual, uid)
                || actual.dev() != expected.dev
                || actual.ino() != expected.ino
                || actual.size() != expected.size
                || mtime_ns(&actual) != expected.mtime_ns
                || ctime_ns(&actual) != expected.ctime_ns
            {
                return Ok(false);
            }
        }
    }
    for expected in &sig.secondary_files {
        let actual = lstat(io, &expected.path)?;
        if !is_private_single_link_file(&actual, uid)
            || actual.dev() != expected.dev
            || actual.ino() != expected.ino
            || actual.size() != expected.size
            || mtime_ns(&actual) != expected.mtime_ns
            || ctime_ns(&actual) != expected.ctime_ns
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `captureProtectSignature`: record the protected state, or decline (`None`) when the scan was
/// incomplete or anything changed while it ran.
#[allow(clippy::too_many_arguments)]
fn capture_signature(
    io: &dyn StorageIo,
    root: &Path,
    home: &Path,
    portable_directory: bool,
    resolution: &PrivateDirectoryResolution,
    dir_before_scan: &Metadata,
    secondary_paths: &[PathBuf],
    uid: u32,
) -> Option<ProtectSignature> {
    capture_signature_inner(io, root, home, portable_directory, resolution, dir_before_scan, secondary_paths, uid)
        .ok()
        .flatten()
}

#[allow(clippy::too_many_arguments)]
fn capture_signature_inner(
    io: &dyn StorageIo,
    root: &Path,
    home: &Path,
    portable_directory: bool,
    resolution: &PrivateDirectoryResolution,
    dir_before_scan: &Metadata,
    secondary_paths: &[PathBuf],
    uid: u32,
) -> Result<Option<ProtectSignature>, StoreError> {
    if !is_private_dir(dir_before_scan, uid) {
        return Ok(None);
    }
    let config_path = root.join(CONFIG_FILENAME);
    let ancestor_stats =
        resolution.ancestors.iter().map(|path| lstat(io, path)).collect::<Result<Vec<_>, StoreError>>()?;
    let symlink_stats =
        resolution.symlink_hops.iter().map(|hop| lstat(io, &hop.path)).collect::<Result<Vec<_>, StoreError>>()?;
    let traversed_stats =
        resolution.traversed_directories.iter().map(|path| lstat(io, path)).collect::<Result<Vec<_>, StoreError>>()?;
    let dir_before_verify = lstat(io, &resolution.canonical)?;
    let verify_entries =
        io.read_dir(&resolution.canonical).map_err(|e| StoreError::io(&e, "scandir", &resolution.canonical))?;
    let config_stat = lstat_maybe_missing(io, &config_path)?;
    let secondary_stats = secondary_paths.iter().map(|path| lstat(io, path)).collect::<Result<Vec<_>, StoreError>>()?;
    let dir_stat = lstat(io, &resolution.canonical)?;
    if !is_private_dir(&dir_before_verify, uid)
        || !is_private_dir(&dir_stat, uid)
        || !same_dir_baseline(dir_before_scan, &dir_before_verify)
        || !same_dir_baseline(dir_before_scan, &dir_stat)
    {
        return Ok(None);
    }
    let scanned: HashSet<&Path> = secondary_paths.iter().map(PathBuf::as_path).collect();
    let mut verified_managed = 0usize;
    for entry in &verify_entries {
        let name = entry.to_string_lossy();
        let classified = classify_managed_secondary(&name, portable_directory, &config_path);
        if !classified.managed {
            continue;
        }
        let candidate = root.join(name.as_ref());
        if classified.is_archive {
            match io.lstat(&candidate) {
                Ok(info) if info.is_dir() => continue,
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(StoreError::io(&e, "lstat", &candidate)),
            }
        }
        if !scanned.contains(candidate.as_path()) {
            return Ok(None);
        }
        verified_managed += 1;
    }
    if verified_managed != secondary_paths.len() {
        return Ok(None);
    }

    let mut ancestors = Vec::with_capacity(resolution.ancestors.len());
    for (path, stat) in resolution.ancestors.iter().zip(&ancestor_stats) {
        if !is_safe_ancestor(stat, uid) {
            return Ok(None);
        }
        ancestors.push(AncestorSignature {
            path: path.clone(),
            dev: stat.dev(),
            ino: stat.ino(),
            mode: stat.mode(),
            uid: stat.uid(),
        });
    }
    let mut symlink_hops = Vec::with_capacity(resolution.symlink_hops.len());
    for (hop, stat) in resolution.symlink_hops.iter().zip(&symlink_stats) {
        if !is_valid_symlink_hop(stat, hop.require_current_user, uid) {
            return Ok(None);
        }
        symlink_hops.push(SymlinkHopSignature {
            path: hop.path.clone(),
            target: hop.target.clone(),
            require_current_user: hop.require_current_user,
            dev: stat.dev(),
            ino: stat.ino(),
            mode: stat.mode(),
            uid: stat.uid(),
            size: stat.size(),
            mtime_ns: mtime_ns(stat),
            ctime_ns: ctime_ns(stat),
            birthtime: stat.created().ok(),
        });
    }
    let mut traversed_directories = Vec::with_capacity(resolution.traversed_directories.len());
    for (path, stat) in resolution.traversed_directories.iter().zip(&traversed_stats) {
        if !stat.is_dir() || stat.file_type().is_symlink() {
            return Ok(None);
        }
        traversed_directories.push(TraversedDirSignature { path: path.clone(), dev: stat.dev(), ino: stat.ino() });
    }
    let config_file = match config_stat {
        None => ConfigFileSignature::Absent { path: config_path },
        Some(stat) => {
            if !is_private_single_link_file(&stat, uid) {
                return Ok(None);
            }
            ConfigFileSignature::Present(file_signature(config_path, &stat))
        }
    };
    let mut secondary_files = Vec::with_capacity(secondary_paths.len());
    for (path, stat) in secondary_paths.iter().zip(&secondary_stats) {
        if !is_private_single_link_file(stat, uid) {
            return Ok(None);
        }
        secondary_files.push(file_signature(path.clone(), stat));
    }
    Ok(Some(ProtectSignature {
        root: root.to_path_buf(),
        canonical: resolution.canonical.clone(),
        home_dir: home.to_path_buf(),
        uid,
        ancestors,
        symlink_hops,
        traversed_directories,
        dir: file_signature(resolution.canonical.clone(), &dir_stat),
        config_file,
        secondary_files,
    }))
}

fn file_signature(path: PathBuf, stat: &Metadata) -> FileSignature {
    FileSignature {
        path,
        dev: stat.dev(),
        ino: stat.ino(),
        size: stat.size(),
        mtime_ns: mtime_ns(stat),
        ctime_ns: ctime_ns(stat),
    }
}

/// `classifyManagedSecondaryEntry`.
pub(crate) struct ManagedSecondary {
    pub(crate) managed: bool,
    pub(crate) is_archive: bool,
}

/// `classifyManagedSecondaryEntry` (`portable-config-core.ts:1509-1547`): rescue copies,
/// conflicts, staged files and DataStore recovery files next to `config.json`.
pub(crate) fn classify_managed_secondary(
    entry: &str,
    portable_directory: bool,
    config_file: &Path,
) -> ManagedSecondary {
    use std::sync::LazyLock;
    static PATTERNS: LazyLock<Option<[regex::Regex; 4]>> = LazyLock::new(|| {
        const UUID: &str = "[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}";
        const ISO: &str = r"\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2}-\d{3}Z";
        Some([
            regex::Regex::new(&format!(r"^config\.json\.pre-aiden-dir\.recovery-{ISO}-{UUID}$")).ok()?,
            regex::Regex::new(&format!(r"^config\.json\.invalid-{ISO}-[a-f0-9]{{8}}$")).ok()?,
            regex::Regex::new(&format!(r"^config\.json\.conflict-{UUID}$")).ok()?,
            regex::Regex::new(&format!(
                r"^\.config\.json(?:\.pre-aiden-dir(?:\.recovery-{ISO}-{UUID})?)?\.{UUID}\.tmp$"
            ))
            .ok()?,
        ])
    });
    let Some([recovery, invalid, conflict, staged]) = PATTERNS.as_ref() else {
        return ManagedSecondary { managed: false, is_archive: false };
    };
    let is_archive = !portable_directory && (entry == "config.json.pre-aiden-dir" || recovery.is_match(entry));
    ManagedSecondary {
        managed: is_archive
            || invalid.is_match(entry)
            || conflict.is_match(entry)
            || staged.is_match(entry)
            || is_data_store_recovery_file(entry, config_file),
        is_archive,
    }
}

/// `protectConfigDirectory`: harden the root, the config file and every managed secondary file.
pub(crate) fn protect_config_directory(
    io: &dyn StorageIo,
    root: &Path,
    home: &Path,
    portable_directory: bool,
    live_owned: &[PathBuf],
) -> Result<(PrivateDirectoryResolution, Metadata, Vec<PathBuf>), StoreError> {
    let resolution = ensure_private_directory_with(io, root, Existing::Harden, home, Path::new("/"))?;
    let file = root.join(CONFIG_FILENAME);
    harden_private_file_with(io, &file, live_owned)?;
    let dir_before_scan = lstat(io, &resolution.canonical)?;
    let mut protected = Vec::new();
    for entry in io.read_dir(root).map_err(|e| StoreError::io(&e, "scandir", root))? {
        let name = entry.to_string_lossy().into_owned();
        let classified = classify_managed_secondary(&name, portable_directory, &file);
        if !classified.managed {
            continue;
        }
        let path = root.join(&name);
        if classified.is_archive {
            match io.lstat(&path) {
                Ok(info) if info.is_dir() => continue,
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(StoreError::io(&e, "lstat", &path)),
            }
        }
        harden_private_file_with(io, &path, live_owned)?;
        protected.push(path);
    }
    Ok((resolution, dir_before_scan, protected))
}

/// The legacy-archive paths a publication currently holds (`archivePublicationPaths`).
#[derive(Debug, Default)]
pub(crate) struct ArchivePublications {
    paths: Mutex<Vec<PathBuf>>,
}

impl ArchivePublications {
    pub(crate) fn hold(&self, path: PathBuf) {
        lock(&self.paths).push(path);
    }

    pub(crate) fn release(&self) {
        lock(&self.paths).clear();
    }

    fn snapshot(&self) -> Vec<PathBuf> {
        lock(&self.paths).clone()
    }

    fn is_empty(&self) -> bool {
        lock(&self.paths).is_empty()
    }
}

/// The cached protector for one root.
pub(crate) struct Protector {
    root: PathBuf,
    home: PathBuf,
    portable_directory: bool,
    io: Arc<dyn StorageIo>,
    archive: Arc<ArchivePublications>,
    cache: Mutex<Option<ProtectSignature>>,
    epoch: AtomicU64,
}

impl Protector {
    pub(crate) fn new(
        root: PathBuf,
        home: PathBuf,
        portable_directory: bool,
        io: Arc<dyn StorageIo>,
        archive: Arc<ArchivePublications>,
    ) -> Arc<Self> {
        Arc::new(Self {
            root,
            home,
            portable_directory,
            io,
            archive,
            cache: Mutex::new(None),
            epoch: AtomicU64::new(0),
        })
    }

    /// `createCachedProtector(...)` as the `DataStore` access hook.
    pub(crate) fn hook(self: &Arc<Self>) -> crate::stores::ProtectHook {
        let protector = Arc::clone(self);
        Arc::new(move |owned: &[PathBuf]| protector.protect(owned))
    }

    fn has_active_publications(&self, owned: &[PathBuf]) -> bool {
        !owned.is_empty() || !self.archive.is_empty()
    }

    fn live_owned(&self, owned: &[PathBuf]) -> Vec<PathBuf> {
        let mut live = owned.to_vec();
        live.extend(self.archive.snapshot());
        live
    }

    /// `protectConfigDirectory` through the cache: a verified signature returns without a scan.
    pub(crate) fn protect(&self, owned: &[PathBuf]) -> Result<(), StoreError> {
        let uid = self.io.uid();
        if self.has_active_publications(owned) {
            *lock(&self.cache) = None;
            self.epoch.fetch_add(1, Ordering::SeqCst);
            let live = self.live_owned(owned);
            protect_config_directory(self.io.as_ref(), &self.root, &self.home, self.portable_directory, &live)?;
            return Ok(());
        }
        let cached = lock(&self.cache).clone();
        if let Some(signature) = cached
            && verify_signature(self.io.as_ref(), &signature, &self.root, &self.home, uid)
        {
            return Ok(());
        }
        *lock(&self.cache) = None;
        let epoch_at_start = self.epoch.load(Ordering::SeqCst);
        let live = self.live_owned(owned);
        let (resolution, dir_before_scan, secondary) =
            protect_config_directory(self.io.as_ref(), &self.root, &self.home, self.portable_directory, &live)?;
        if epoch_at_start == self.epoch.load(Ordering::SeqCst) && !self.has_active_publications(owned) {
            let fresh_uid = self.io.uid();
            if fresh_uid == uid {
                let captured = capture_signature(
                    self.io.as_ref(),
                    &self.root,
                    &self.home,
                    self.portable_directory,
                    &resolution,
                    &dir_before_scan,
                    &secondary,
                    uid,
                );
                if epoch_at_start == self.epoch.load(Ordering::SeqCst) && !self.has_active_publications(owned) {
                    *lock(&self.cache) = captured;
                }
            }
        }
        Ok(())
    }
}
