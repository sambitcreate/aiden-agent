//! Free-space admission for the managed-worktree lifecycle
//! (`main/services/managed-worktree-capacity.ts`).
//!
//! Creation is deliberately stricter than snapshot/removal so a nearly-full disk can never trap
//! Aiden in "cannot snapshot → cannot delete → cannot free disk".

use std::path::{Path, PathBuf};

use thiserror::Error;

/// The estimator accepts at most 1 MiB of `ls-tree` records (<20k entries). Reserve room for
/// registration, refs and multiple index writes, not a second copy of repository objects, which
/// worktrees share with the original repository.
pub const WORKTREE_GIT_METADATA_BYTES: u64 = 16 * 1024 * 1024;

/// A capacity policy: always keep `reserve_bytes` free, and inflate the estimate by
/// `overhead_factor` for transient overhead.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiskCapacityPolicy {
    /// Always kept free after the operation.
    pub reserve_bytes: u64,
    /// Multiplies the estimate to cover transient overhead.
    pub overhead_factor: f64,
}

/// Creating a worktree needs a real reserve: checkout + hooks-free add.
pub const CREATE_CAPACITY_POLICY: DiskCapacityPolicy =
    DiskCapacityPolicy { reserve_bytes: 512 * 1024 * 1024, overhead_factor: 1.25 };
/// Snapshot/removal only preserves recoverable bytes — keep this cheap.
pub const SNAPSHOT_CAPACITY_POLICY: DiskCapacityPolicy =
    DiskCapacityPolicy { reserve_bytes: 64 * 1024 * 1024, overhead_factor: 1.1 };

/// Free space on one volume, from the user's view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeFilesystemCapacity {
    /// A stable device identifier.
    pub device: String,
    /// Bytes available to this user.
    pub available_bytes: u64,
}

/// What an allocation needs and what the volume has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskCapacityReport {
    /// Bytes available.
    pub available_bytes: u64,
    /// Bytes the policy requires (estimate × overhead + reserve).
    pub required_bytes: u64,
    /// The reserve the policy keeps.
    pub reserve_bytes: u64,
    /// The raw estimate.
    pub estimated_bytes: u64,
}

/// Free space could not be measured.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("Disk capacity could not be verified. Check that the worktree and repository volumes are available.")]
pub struct WorktreeCapacityUnavailableError;

/// The volume does not have room for the operation.
#[derive(Debug, Error, Clone, PartialEq)]
#[error("Not enough free disk space: {available_bytes} bytes available, {required_bytes} required.")]
pub struct InsufficientDiskSpaceError {
    /// Bytes available.
    pub available_bytes: u64,
    /// Bytes required.
    pub required_bytes: u64,
    /// The kept reserve.
    pub reserve_bytes: u64,
    /// The raw estimate.
    pub estimated_bytes: u64,
}

impl From<DiskCapacityReport> for InsufficientDiskSpaceError {
    fn from(report: DiskCapacityReport) -> Self {
        Self {
            available_bytes: report.available_bytes,
            required_bytes: report.required_bytes,
            reserve_bytes: report.reserve_bytes,
            estimated_bytes: report.estimated_bytes,
        }
    }
}

impl WorktreeCapacityUnavailableError {
    /// The TS error `code`.
    pub fn code(&self) -> &'static str {
        "capacity_unavailable"
    }
}

impl InsufficientDiskSpaceError {
    /// The TS error `code`.
    pub fn code(&self) -> &'static str {
        "insufficient_disk_space"
    }
}

/// The allocation estimate itself is not a usable size (TS `WorktreeCapacityUnavailableError`
/// with the allocation-size message; code `capacity_unavailable`).
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("The worktree allocation size could not be verified.")]
pub struct WorktreeAllocationSizeUnverifiedError;

impl WorktreeAllocationSizeUnverifiedError {
    /// The TS error `code`.
    pub fn code(&self) -> &'static str {
        "capacity_unavailable"
    }
}

/// Every way a capacity admission can refuse.
#[derive(Debug, Error, Clone, PartialEq)]
pub enum WorktreeCapacityError {
    /// Free space could not be measured.
    #[error(transparent)]
    Unavailable(#[from] WorktreeCapacityUnavailableError),
    /// The estimate is not a usable size.
    #[error(transparent)]
    AllocationSizeUnverified(#[from] WorktreeAllocationSizeUnverifiedError),
    /// The volume does not have room.
    #[error(transparent)]
    Insufficient(#[from] InsufficientDiskSpaceError),
}

impl WorktreeCapacityError {
    /// The TS error `code`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unavailable(error) => error.code(),
            Self::AllocationSizeUnverified(error) => error.code(),
            Self::Insufficient(error) => error.code(),
        }
    }
}

/// `Number.MAX_SAFE_INTEGER`: TS refuses sizes it cannot represent exactly.
const MAX_SAFE_BYTES: u64 = (1 << 53) - 1;

/// `path.resolve(dir)`: absolute and lexically normalized, without touching the filesystem.
fn resolve(dir: &Path) -> PathBuf {
    let absolute = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir().map(|cwd| cwd.join(dir)).unwrap_or_else(|_| dir.to_path_buf())
    };
    let mut result = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

/// Free bytes and device of `path` itself; `Err(true)` when it does not exist.
#[cfg(unix)]
fn measure(path: &Path) -> Result<WorktreeFilesystemCapacity, bool> {
    use std::os::unix::fs::MetadataExt;
    let not_found = |error: &std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    let metadata = std::fs::metadata(path).map_err(|error| not_found(&error))?;
    let stats = rustix::fs::statvfs(path).map_err(|error| not_found(&std::io::Error::from(error)))?;
    if stats.f_frsize == 0 || stats.f_frsize > MAX_SAFE_BYTES {
        return Err(false);
    }
    let available_bytes =
        stats.f_bavail.checked_mul(stats.f_frsize).filter(|bytes| *bytes <= MAX_SAFE_BYTES).ok_or(false)?;
    Ok(WorktreeFilesystemCapacity { device: metadata.dev().to_string(), available_bytes })
}

#[cfg(not(unix))]
fn measure(_path: &Path) -> Result<WorktreeFilesystemCapacity, bool> {
    Err(false)
}

/// `inspectFilesystemCapacity`: device id and free bytes for `dir`'s volume.
///
/// A new worktree root may not exist yet: the nearest existing parent is inspected, without
/// creating directories. Only a missing path walks up; any other failure (permission, I/O) fails
/// closed instead of measuring a different volume.
pub fn inspect_filesystem_capacity(dir: &Path) -> Result<WorktreeFilesystemCapacity, WorktreeCapacityUnavailableError> {
    let mut candidate = resolve(dir);
    loop {
        match measure(&candidate) {
            Ok(capacity) => return Ok(capacity),
            Err(true) => match candidate.parent() {
                Some(parent) if parent != candidate => candidate = parent.to_path_buf(),
                _ => return Err(WorktreeCapacityUnavailableError),
            },
            Err(false) => return Err(WorktreeCapacityUnavailableError),
        }
    }
}

/// Free bytes on the filesystem containing `dir`, from the user's view.
pub fn statfs_available_bytes(dir: &Path) -> Result<u64, WorktreeCapacityUnavailableError> {
    Ok(inspect_filesystem_capacity(dir)?.available_bytes)
}

fn capacity_report(
    available_bytes: u64,
    estimated_bytes: u64,
    policy: DiskCapacityPolicy,
) -> Result<DiskCapacityReport, WorktreeCapacityError> {
    if estimated_bytes > MAX_SAFE_BYTES || available_bytes > MAX_SAFE_BYTES {
        return Err(WorktreeAllocationSizeUnverifiedError.into());
    }
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "sizes are bounded by MAX_SAFE_BYTES, exactly representable as f64 (TS Math.ceil)"
    )]
    let inflated = (estimated_bytes as f64 * policy.overhead_factor).ceil() as u64;
    let required_bytes = inflated.saturating_add(policy.reserve_bytes);
    let report =
        DiskCapacityReport { available_bytes, required_bytes, reserve_bytes: policy.reserve_bytes, estimated_bytes };
    if available_bytes < required_bytes {
        return Err(InsufficientDiskSpaceError::from(report).into());
    }
    Ok(report)
}

/// `checkCapacity(dir, estimatedBytes, policy)`.
fn check_capacity(
    dir: &Path,
    estimated_bytes: u64,
    policy: DiskCapacityPolicy,
) -> Result<DiskCapacityReport, WorktreeCapacityError> {
    capacity_report(statfs_available_bytes(dir)?, estimated_bytes, policy)
}

/// `checkCreateCapacity` with every TS error kind (`capacity_unavailable` when free space cannot
/// be measured).
pub fn try_check_create_capacity(
    worktree_root: &Path,
    estimated_bytes: u64,
) -> Result<DiskCapacityReport, WorktreeCapacityError> {
    check_capacity(worktree_root, estimated_bytes, CREATE_CAPACITY_POLICY)
}

/// `checkSnapshotCapacity` with every TS error kind.
pub fn try_check_snapshot_capacity(
    snapshot_root: &Path,
    estimated_bytes: u64,
) -> Result<DiskCapacityReport, WorktreeCapacityError> {
    check_capacity(snapshot_root, estimated_bytes, SNAPSHOT_CAPACITY_POLICY)
}

/// [`try_check_create_capacity`] over an injected free-space observation (TS tests replace
/// `fs.statfs`): `available(dir)` returns the bytes available on `dir`'s volume.
pub fn try_check_create_capacity_with(
    worktree_root: &Path,
    estimated_bytes: u64,
    available: impl Fn(&Path) -> Result<u64, WorktreeCapacityUnavailableError>,
) -> Result<DiskCapacityReport, WorktreeCapacityError> {
    capacity_report(available(worktree_root)?, estimated_bytes, CREATE_CAPACITY_POLICY)
}

/// [`try_check_snapshot_capacity`] over an injected free-space observation.
pub fn try_check_snapshot_capacity_with(
    snapshot_root: &Path,
    estimated_bytes: u64,
    available: impl Fn(&Path) -> Result<u64, WorktreeCapacityUnavailableError>,
) -> Result<DiskCapacityReport, WorktreeCapacityError> {
    capacity_report(available(snapshot_root)?, estimated_bytes, SNAPSHOT_CAPACITY_POLICY)
}

/// Reserve the combined allocation against both observed free-space limits.
///
/// Different device IDs do not prove independent storage pools (APFS volumes can share a
/// container). Until independence can be established, each reading must accommodate the total,
/// including when a per-volume quota lowers it.
pub fn check_worktree_allocation(
    destination: &Path,
    common_directory: &Path,
    checkout_and_payload_bytes: u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    check_worktree_allocation_with(
        destination,
        common_directory,
        checkout_and_payload_bytes,
        inspect_filesystem_capacity,
    )
}

/// [`check_worktree_allocation`] with an injected inspector (tests, remote hosts).
pub fn check_worktree_allocation_with(
    destination: &Path,
    common_directory: &Path,
    checkout_and_payload_bytes: u64,
    inspect: impl Fn(&Path) -> Result<WorktreeFilesystemCapacity, WorktreeCapacityUnavailableError>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if checkout_and_payload_bytes > MAX_SAFE_BYTES {
        return Err(Box::new(WorktreeAllocationSizeUnverifiedError));
    }
    let checkout = inspect(destination)?;
    let metadata = inspect(common_directory)?;
    if checkout.device.is_empty() || metadata.device.is_empty() {
        return Err(Box::new(WorktreeCapacityUnavailableError));
    }
    let combined = checkout_and_payload_bytes + WORKTREE_GIT_METADATA_BYTES;
    let unbox = |error: WorktreeCapacityError| -> Box<dyn std::error::Error + Send + Sync> {
        match error {
            WorktreeCapacityError::Unavailable(error) => Box::new(error),
            WorktreeCapacityError::AllocationSizeUnverified(error) => Box::new(error),
            WorktreeCapacityError::Insufficient(error) => Box::new(error),
        }
    };
    capacity_report(checkout.available_bytes, combined, CREATE_CAPACITY_POLICY).map_err(unbox)?;
    capacity_report(metadata.available_bytes, combined, CREATE_CAPACITY_POLICY).map_err(unbox)?;
    Ok(())
}

/// The insufficient-space report an unmeasurable volume or unusable size falls back to in the
/// legacy signatures below: they fail closed with zero available bytes. Prefer the `try_` forms,
/// which keep TS's `capacity_unavailable` code.
fn legacy(
    estimated_bytes: u64,
    policy: DiskCapacityPolicy,
    error: WorktreeCapacityError,
) -> InsufficientDiskSpaceError {
    match error {
        WorktreeCapacityError::Insufficient(error) => error,
        WorktreeCapacityError::Unavailable(_) | WorktreeCapacityError::AllocationSizeUnverified(_) => {
            InsufficientDiskSpaceError {
                available_bytes: 0,
                required_bytes: u64::MAX,
                reserve_bytes: policy.reserve_bytes,
                estimated_bytes,
            }
        }
    }
}

/// Admission before `mkdir` + `git worktree add` (fails closed; see [`try_check_create_capacity`]).
pub fn check_create_capacity(
    worktree_root: &Path,
    estimated_bytes: u64,
) -> Result<DiskCapacityReport, InsufficientDiskSpaceError> {
    try_check_create_capacity(worktree_root, estimated_bytes)
        .map_err(|error| legacy(estimated_bytes, CREATE_CAPACITY_POLICY, error))
}

/// Admission before writing snapshot blobs into the snapshot root (fails closed; see
/// [`try_check_snapshot_capacity`]).
pub fn check_snapshot_capacity(
    snapshot_root: &Path,
    estimated_bytes: u64,
) -> Result<DiskCapacityReport, InsufficientDiskSpaceError> {
    try_check_snapshot_capacity(snapshot_root, estimated_bytes)
        .map_err(|error| legacy(estimated_bytes, SNAPSHOT_CAPACITY_POLICY, error))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(
        device: &str,
        available: u64,
    ) -> impl Fn(&Path) -> Result<WorktreeFilesystemCapacity, WorktreeCapacityUnavailableError> {
        let device = device.to_owned();
        move |_| Ok(WorktreeFilesystemCapacity { device: device.clone(), available_bytes: available })
    }

    #[test]
    fn creation_reserves_half_a_gigabyte_and_rounds_the_estimate_up() {
        let report = capacity_report(2 * 1024 * 1024 * 1024, 100, CREATE_CAPACITY_POLICY).expect("fits");
        assert_eq!(report.required_bytes, 125 + CREATE_CAPACITY_POLICY.reserve_bytes);
        let err = capacity_report(1024, 1024 * 1024, CREATE_CAPACITY_POLICY).expect_err("too small");
        let WorktreeCapacityError::Insufficient(err) = err else { panic!("insufficient expected") };
        assert_eq!(err.available_bytes, 1024);
        assert_eq!(err.code(), "insufficient_disk_space");
    }

    #[test]
    fn allocation_checks_both_volumes_against_the_combined_total() {
        // The metadata volume has room for the payload but not the combined allocation plus reserve.
        let destination = fake("1", 500 * 1024 * 1024);
        let common = fake("2", 500 * 1024 * 1024);
        let err = check_worktree_allocation_with(Path::new("/a"), Path::new("/b"), 0, |path| {
            if path == Path::new("/a") { destination(path) } else { common(path) }
        })
        .expect_err("combined allocation must not fit");
        assert!(err.to_string().contains("Not enough free disk space"));
        // Empty device ids fail closed before any report.
        let err = check_worktree_allocation_with(Path::new("/a"), Path::new("/b"), 0, fake("", u64::MAX))
            .expect_err("no device id");
        assert!(err.to_string().contains("Disk capacity could not be verified"));
    }

    #[test]
    fn unusable_sizes_and_unmeasurable_volumes_keep_the_capacity_unavailable_code() {
        let err = capacity_report(1, 1 << 60, SNAPSHOT_CAPACITY_POLICY).expect_err("unsafe size");
        assert_eq!(err.code(), "capacity_unavailable");
        assert_eq!(err.to_string(), "The worktree allocation size could not be verified.");
        let err = check_worktree_allocation_with(Path::new("/a"), Path::new("/b"), 1 << 60, fake("1", u64::MAX))
            .expect_err("unsafe allocation");
        assert_eq!(err.to_string(), "The worktree allocation size could not be verified.");
    }

    #[test]
    fn a_missing_root_is_measured_at_its_nearest_existing_parent() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let missing = dir.path().join("not").join("yet");
        let parent = inspect_filesystem_capacity(dir.path()).expect("parent");
        let capacity = inspect_filesystem_capacity(&missing).expect("nearest parent");
        assert_eq!(capacity.device, parent.device);
        assert!(!missing.exists(), "inspection never creates directories");
    }

    #[test]
    fn measuring_a_real_directory_reports_positive_space() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let capacity = inspect_filesystem_capacity(dir.path()).expect("capacity");
        assert!(!capacity.device.is_empty());
        assert!(capacity.available_bytes > 0);
    }
}
