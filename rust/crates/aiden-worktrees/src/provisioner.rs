//! `.worktreeinclude` provisioning (`main/services/managed-worktree-provisioner.ts`).
//!
//! Copy explicitly selected ignored+untracked files from the source checkout into a freshly created
//! managed worktree. Git performs the pattern matching; this module performs the safe copies.

use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::file_io::{
    ManagedWorktreeFileIoCode, ManagedWorktreeRootIdentity, capture_managed_worktree_root_identity,
    provision_files_until,
};

/// The include file's name.
pub const INCLUDE_FILE: &str = ".worktreeinclude";
/// Largest accepted `.worktreeinclude`.
pub const MAX_INCLUDE_BYTES: u64 = 64 * 1024;
/// Most provisioned files.
pub const MAX_PROVISIONED_FILES: usize = 4_096;
/// Most provisioned bytes.
pub const MAX_PROVISIONED_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PATH_LENGTH: usize = 512;

/// A provisioning failure code (TS `ManagedWorktreeProvisionerErrorCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedWorktreeProvisionerErrorCode {
    /// `.worktreeinclude` is malformed.
    IncludeInvalid,
    /// Too many files.
    TooManyFiles,
    /// Too many bytes.
    TooManyBytes,
    /// The source root or a selected path is unsafe.
    UnsafeSource,
    /// A destination file exists.
    DestinationExists,
    /// A source file changed.
    SourceChanged,
}

impl ManagedWorktreeProvisionerErrorCode {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IncludeInvalid => "include_invalid",
            Self::TooManyFiles => "too_many_files",
            Self::TooManyBytes => "too_many_bytes",
            Self::UnsafeSource => "unsafe_source",
            Self::DestinationExists => "destination_exists",
            Self::SourceChanged => "source_changed",
        }
    }
}

/// A provisioning failure.
#[derive(Debug, Error)]
#[error("{message}")]
pub struct ManagedWorktreeProvisionerError {
    /// The failure code.
    pub code: ManagedWorktreeProvisionerErrorCode,
    /// The user-facing message.
    pub message: String,
}

impl ManagedWorktreeProvisionerError {
    /// A failure of `code` with `message`.
    pub fn new(code: ManagedWorktreeProvisionerErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

/// TS `normalizedRelativePath` (provisioner copy): bounded (UTF-16 units), no backslash or NUL,
/// relative, and already equal to its `path.posix.normalize` form without climbing out. `"."`
/// passes here exactly as in TS; the copy helper then refuses it.
fn is_normalized_relative_path(candidate: &str) -> bool {
    if candidate.is_empty()
        || candidate.encode_utf16().count() > MAX_PATH_LENGTH
        || candidate.contains('\\')
        || candidate.contains('\u{0}')
        || candidate.starts_with('/')
        || Path::new(candidate).is_absolute()
    {
        return false;
    }
    if candidate == "." {
        return true;
    }
    let body = candidate.strip_suffix('/').unwrap_or(candidate);
    body.split('/').all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// A usable `.worktreeinclude`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeInclude {
    /// Its absolute path.
    pub path: PathBuf,
}

/// `readWorktreeInclude(repositoryRoot)`: the file must be a regular, non-symlink, bounded file —
/// the exact same file is later handed to Git, so validation is on the filesystem object.
pub fn read_worktree_include(
    repository_root: &Path,
) -> Result<Option<WorktreeInclude>, ManagedWorktreeProvisionerError> {
    let candidate = repository_root.join(INCLUDE_FILE);
    let metadata = match std::fs::symlink_metadata(&candidate) {
        Ok(metadata) => metadata,
        Err(_) => return Ok(None),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > MAX_INCLUDE_BYTES {
        return Err(ManagedWorktreeProvisionerError::new(
            ManagedWorktreeProvisionerErrorCode::IncludeInvalid,
            ".worktreeinclude must be a small regular file at the repository root.",
        ));
    }
    Ok(Some(WorktreeInclude { path: candidate }))
}

/// Git queries the provisioner needs.
pub trait WorktreeProvisionerDependencies {
    /// Run `git <args>` in `cwd` and return raw (`-z`) stdout.
    fn list_files(&mut self, cwd: &Path, args: &[String]) -> Result<String, String>;
    /// Filter `paths` to those ignored by Git's standard rules (`git check-ignore -z --stdin`).
    fn check_ignored(&mut self, cwd: &Path, paths: &[String]) -> Result<Vec<String>, String>;
    /// Whether this host can copy included files (the TS production helper exists only on
    /// Darwin). The in-process Rust copy works wherever Aiden can read both folders.
    fn included_file_transfer_supported(&self) -> bool {
        true
    }
}

/// The provisioned result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionedWorktree {
    /// Worktree-relative paths actually provisioned, in order.
    pub provisioned: Vec<String>,
    /// Total bytes.
    pub total_bytes: u64,
}

/// Copy the `.worktreeinclude`-selected ignored+untracked files into the new managed worktree.
pub fn provision_worktree_included_files<D: WorktreeProvisionerDependencies + ?Sized>(
    dependencies: &mut D,
    source_root: &Path,
    worktree_path: &Path,
    mut on_provisioned: impl FnMut(&str),
    is_aborted: &mut dyn FnMut() -> bool,
) -> Result<ProvisionedWorktree, ManagedWorktreeProvisionerError> {
    if !dependencies.included_file_transfer_supported() {
        // No transfer capability: degrade to an empty record instead of failing the worktree.
        return Ok(ProvisionedWorktree { provisioned: Vec::new(), total_bytes: 0 });
    }
    let Some(include) = read_worktree_include(source_root)? else {
        return Ok(ProvisionedWorktree { provisioned: Vec::new(), total_bytes: 0 });
    };
    let canonical_source = std::fs::canonicalize(source_root).map_err(|_| {
        ManagedWorktreeProvisionerError::new(ManagedWorktreeProvisionerErrorCode::UnsafeSource, "unsafe source")
    })?;
    let canonical_worktree = std::fs::canonicalize(worktree_path).map_err(|_| {
        ManagedWorktreeProvisionerError::new(ManagedWorktreeProvisionerErrorCode::UnsafeSource, "unsafe destination")
    })?;
    if canonical_source == canonical_worktree {
        return Err(ManagedWorktreeProvisionerError::new(
            ManagedWorktreeProvisionerErrorCode::UnsafeSource,
            "The provisioning source and destination are the same directory.",
        ));
    }
    let source_identity: ManagedWorktreeRootIdentity = capture_managed_worktree_root_identity(&canonical_source)
        .map_err(|error| {
            ManagedWorktreeProvisionerError::new(ManagedWorktreeProvisionerErrorCode::UnsafeSource, error.to_string())
        })?;
    let destination_identity = capture_managed_worktree_root_identity(&canonical_worktree).map_err(|error| {
        ManagedWorktreeProvisionerError::new(ManagedWorktreeProvisionerErrorCode::UnsafeSource, error.to_string())
    })?;
    if source_identity.path != canonical_source || destination_identity.path != canonical_worktree {
        return Err(ManagedWorktreeProvisionerError::new(
            ManagedWorktreeProvisionerErrorCode::UnsafeSource,
            "A managed worktree root changed while provisioning was starting.",
        ));
    }

    let included_raw = dependencies
        .list_files(
            &canonical_source,
            &[
                "ls-files".to_owned(),
                "-z".to_owned(),
                "-o".to_owned(),
                "-i".to_owned(),
                format!("--exclude-from={}", include.path.display()),
                "--full-name".to_owned(),
            ],
        )
        .map_err(|error| {
            ManagedWorktreeProvisionerError::new(ManagedWorktreeProvisionerErrorCode::UnsafeSource, error)
        })?;
    if is_aborted() {
        return Err(ManagedWorktreeProvisionerError::new(
            ManagedWorktreeProvisionerErrorCode::UnsafeSource,
            "Provision aborted.",
        ));
    }
    let included: Vec<String> =
        included_raw.split('\u{0}').filter(|entry| !entry.is_empty()).map(str::to_owned).collect();
    if included.is_empty() {
        return Ok(ProvisionedWorktree { provisioned: Vec::new(), total_bytes: 0 });
    }
    let ignored = dependencies.check_ignored(&canonical_source, &included).map_err(|error| {
        ManagedWorktreeProvisionerError::new(ManagedWorktreeProvisionerErrorCode::UnsafeSource, error)
    })?;
    if is_aborted() {
        return Err(ManagedWorktreeProvisionerError::new(
            ManagedWorktreeProvisionerErrorCode::UnsafeSource,
            "Provision aborted.",
        ));
    }
    let ignored: std::collections::BTreeSet<String> = ignored.into_iter().collect();
    let mut eligible: Vec<String> = included
        .into_iter()
        .filter(|entry| ignored.contains(entry))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    eligible.sort();
    if eligible.len() > MAX_PROVISIONED_FILES {
        return Err(ManagedWorktreeProvisionerError::new(
            ManagedWorktreeProvisionerErrorCode::TooManyFiles,
            ".worktreeinclude selects more files than Aiden can safely provision.",
        ));
    }
    for entry in &eligible {
        if !is_normalized_relative_path(entry) {
            return Err(ManagedWorktreeProvisionerError::new(
                ManagedWorktreeProvisionerErrorCode::UnsafeSource,
                "A provisioned file path could not be verified.",
            ));
        }
    }
    let mut total = 0_u64;
    let provisioned = provision_files_until(
        &source_identity,
        &destination_identity,
        &eligible,
        MAX_PROVISIONED_BYTES,
        is_aborted,
        |name, bytes| {
            total = total.saturating_add(bytes);
            on_provisioned(name);
        },
    )
    .map_err(|error| {
        let code = match error.code {
            ManagedWorktreeFileIoCode::DestinationExists => ManagedWorktreeProvisionerErrorCode::DestinationExists,
            ManagedWorktreeFileIoCode::TooManyBytes => ManagedWorktreeProvisionerErrorCode::TooManyBytes,
            ManagedWorktreeFileIoCode::SourceChanged => ManagedWorktreeProvisionerErrorCode::SourceChanged,
            _ => ManagedWorktreeProvisionerErrorCode::UnsafeSource,
        };
        ManagedWorktreeProvisionerError::new(
            code,
            if error.code == ManagedWorktreeFileIoCode::Aborted {
                "Provision aborted."
            } else if code == ManagedWorktreeProvisionerErrorCode::DestinationExists {
                "A provisioned file would overwrite an existing worktree file."
            } else {
                "A provisioned file could not be copied safely."
            },
        )
    })?;
    Ok(ProvisionedWorktree {
        provisioned: provisioned.into_iter().map(|file| file.relative_path.to_string_lossy().into_owned()).collect(),
        total_bytes: total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeGit {
        included: Vec<String>,
        ignored: Vec<String>,
    }

    impl WorktreeProvisionerDependencies for FakeGit {
        fn list_files(&mut self, _cwd: &Path, _args: &[String]) -> Result<String, String> {
            Ok(self.included.iter().map(|entry| format!("{entry}\u{0}")).collect())
        }

        fn check_ignored(&mut self, _cwd: &Path, paths: &[String]) -> Result<Vec<String>, String> {
            Ok(paths.iter().filter(|entry| self.ignored.contains(entry)).cloned().collect())
        }
    }

    #[test]
    fn include_selected_ignored_files_are_copied_and_reported_in_order() {
        let source = tempfile::TempDir::new().expect("source");
        let destination = tempfile::TempDir::new().expect("destination");
        std::fs::write(source.path().join(".worktreeinclude"), ".env\n").expect("include");
        std::fs::write(source.path().join(".env"), "SECRET=1\n").expect("env");
        std::fs::write(source.path().join("tracked.txt"), "tracked").expect("tracked");
        let mut git =
            FakeGit { included: vec![".env".to_owned(), "tracked.txt".to_owned()], ignored: vec![".env".to_owned()] };
        let mut provisioned = Vec::new();
        let result = provision_worktree_included_files(
            &mut git,
            source.path(),
            destination.path(),
            |name| provisioned.push(name.to_owned()),
            &mut || false,
        )
        .expect("provision");
        assert_eq!(result.provisioned, vec![".env".to_owned()]);
        assert_eq!(result.total_bytes, 9);
        assert_eq!(provisioned, vec![".env".to_owned()]);
        assert_eq!(std::fs::read_to_string(destination.path().join(".env")).unwrap(), "SECRET=1\n");
        assert!(!destination.path().join("tracked.txt").exists());
    }

    #[test]
    fn a_missing_include_is_a_no_op_and_an_oversized_or_symlinked_one_is_refused() {
        let source = tempfile::TempDir::new().expect("source");
        assert!(read_worktree_include(source.path()).expect("absent").is_none());
        std::fs::write(source.path().join(".worktreeinclude"), "x").expect("include");
        std::os::unix::fs::symlink(source.path().join(".worktreeinclude"), source.path().join(".worktreeinclude.link"))
            .expect("link");
        std::fs::remove_file(source.path().join(".worktreeinclude")).expect("remove");
        std::fs::rename(source.path().join(".worktreeinclude.link"), source.path().join(".worktreeinclude"))
            .expect("rename");
        let error = read_worktree_include(source.path()).expect_err("symlink");
        assert_eq!(error.code, ManagedWorktreeProvisionerErrorCode::IncludeInvalid);
    }

    #[test]
    fn selected_paths_must_equal_their_posix_normal_form_like_ts() {
        for accepted in [".env", "config/nested/run.sh", ".git/info/exclude", "dir/", "."] {
            assert!(is_normalized_relative_path(accepted), "{accepted}");
        }
        for refused in ["", "..", "../a", "a/../b", "./a", "a/./b", "a//b", "/a", "a\\b", "a\u{0}b"] {
            assert!(!is_normalized_relative_path(refused), "{refused:?}");
        }
        assert!(is_normalized_relative_path(&"é".repeat(512)));
        assert!(!is_normalized_relative_path(&"é".repeat(513)));
    }

    #[test]
    fn an_escaping_selected_path_is_refused_before_any_copy() {
        let source = tempfile::TempDir::new().expect("source");
        let destination = tempfile::TempDir::new().expect("destination");
        std::fs::write(source.path().join(".worktreeinclude"), "../escape\n").expect("include");
        let mut git = FakeGit { included: vec!["../escape".to_owned()], ignored: vec!["../escape".to_owned()] };
        let error =
            provision_worktree_included_files(&mut git, source.path(), destination.path(), |_| {}, &mut || false)
                .expect_err("escape");
        assert_eq!(error.code, ManagedWorktreeProvisionerErrorCode::UnsafeSource);
    }
}
