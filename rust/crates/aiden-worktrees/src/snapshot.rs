//! Managed-worktree archival snapshots (`main/services/managed-worktree-snapshot.ts`).
//!
//! A durable on-disk manifest plus the byte-exact blobs of ignored files Aiden provisioned into the
//! worktree. The Git side (`refs/aiden/snapshots/<id>`) lives in `aiden-git`; this module owns the
//! local archival storage under `userData/worktree-snapshots/<snapshot-id>/`, retained on disk for
//! manual recovery only — Aiden has no in-app restore.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::file_io::{ManagedWorktreeFileIoError, ManagedWorktreeRootIdentity, transfer_copy};

/// Maximum provisioned files in one snapshot.
pub const MAX_PROVISIONED_FILES: usize = 4_096;
/// Maximum bytes of one provisioned blob.
pub const MAX_PROVISIONED_BLOB_BYTES: u64 = 256 * 1024 * 1024;

/// A snapshot failure code (TS `ManagedWorktreeSnapshotErrorCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedWorktreeSnapshotErrorCode {
    /// The manifest or an entry is malformed.
    SnapshotInvalid,
    /// The snapshot is incomplete.
    SnapshotIncomplete,
    /// A blob is missing.
    BlobMissing,
    /// A blob's digest does not match.
    BlobCorrupt,
    /// The destination already exists.
    DestinationExists,
}

impl ManagedWorktreeSnapshotErrorCode {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SnapshotInvalid => "snapshot_invalid",
            Self::SnapshotIncomplete => "snapshot_incomplete",
            Self::BlobMissing => "blob_missing",
            Self::BlobCorrupt => "blob_corrupt",
            Self::DestinationExists => "destination_exists",
        }
    }
}

/// A snapshot failure.
#[derive(Debug, Error)]
#[error("{message}")]
pub struct ManagedWorktreeSnapshotError {
    /// The failure code.
    pub code: ManagedWorktreeSnapshotErrorCode,
    /// The user-facing message.
    pub message: String,
    /// The underlying reason, when any.
    pub cause: Option<String>,
}

impl ManagedWorktreeSnapshotError {
    /// A failure of `code` with `message`.
    pub fn new(code: ManagedWorktreeSnapshotErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), cause: None }
    }
}

/// One captured provisioned file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvisionedFileSnapshot {
    /// Worktree-relative path.
    pub relative_path: String,
    /// POSIX permission bits captured at snapshot time.
    pub mode: u32,
    /// Bytes.
    pub size: u64,
    /// sha256 hex of the captured bytes.
    pub digest: String,
    /// Path of the stored blob relative to the snapshot directory (`files/<digest>`).
    pub blob_path: String,
}

/// A snapshot manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedWorktreeSnapshot {
    /// Snapshot id (lowercase UUID).
    pub id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Source repository.
    pub repository_path: String,
    /// Checkout root.
    pub worktree_path: String,
    /// Worktree-relative workspace directory (`""` for the root).
    pub workspace_subpath: String,
    /// Branch.
    pub branch: String,
    /// The captured HEAD.
    pub original_head: String,
    /// `refs/aiden/snapshots/<id>`.
    pub snapshot_ref: String,
    /// The synthetic snapshot commit.
    pub snapshot_commit: String,
    /// The captured tree.
    pub snapshot_tree: String,
    /// Creation time (epoch ms).
    pub created_at: i64,
    /// Provisioned files.
    pub provisioned_files: Vec<ProvisionedFileSnapshot>,
    /// Lifecycle state.
    pub state: String,
}

fn is_snapshot_id(value: &str) -> bool {
    crate::params::is_draft_chat_id(value)
}

fn is_git_object_id(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn is_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// TS `normalizedRelativePath`: the candidate must already equal its `path.posix.normalize` form
/// (no `.`, `..` or empty segments; a single trailing `/` survives normalization) and must not
/// climb out. Unlike editor paths, `.git` segments are not refused here. Length is UTF-16 units.
fn normalized_relative_path(candidate: &str) -> Option<String> {
    if candidate.is_empty()
        || candidate.encode_utf16().count() > 512
        || candidate.contains('\\')
        || candidate.contains('\u{0}')
        || candidate.starts_with('/')
        || Path::new(candidate).is_absolute()
    {
        return None;
    }
    let body = candidate.strip_suffix('/').unwrap_or(candidate);
    let self_normalized = body.split('/').all(|segment| !segment.is_empty() && segment != "." && segment != "..");
    self_normalized.then(|| candidate.to_owned())
}

fn snapshot_dir(root: &Path, snapshot_id: &str) -> Result<PathBuf, ManagedWorktreeSnapshotError> {
    if !is_snapshot_id(snapshot_id) {
        return Err(ManagedWorktreeSnapshotError::new(
            ManagedWorktreeSnapshotErrorCode::SnapshotInvalid,
            "The managed worktree snapshot id is invalid.",
        ));
    }
    Ok(root.join(snapshot_id))
}

fn bounded(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max
}

/// `validatedManifest`: TS validation rules, in order.
pub fn validate_snapshot(
    manifest: &ManagedWorktreeSnapshot,
    snapshot_id: &str,
) -> Result<(), ManagedWorktreeSnapshotError> {
    let invalid = |message: &str| {
        Err(ManagedWorktreeSnapshotError::new(ManagedWorktreeSnapshotErrorCode::SnapshotInvalid, message))
    };
    if manifest.id != snapshot_id
        || !bounded(&manifest.workspace_id, 128)
        || !bounded(&manifest.repository_path, 4096)
        || !Path::new(&manifest.repository_path).is_absolute()
        || !bounded(&manifest.worktree_path, 4096)
        || !Path::new(&manifest.worktree_path).is_absolute()
        || (!manifest.workspace_subpath.is_empty()
            && normalized_relative_path(&manifest.workspace_subpath) != Some(manifest.workspace_subpath.clone()))
        || !bounded(&manifest.branch, 512)
        || !is_git_object_id(&manifest.original_head)
        || manifest.snapshot_ref != format!("refs/aiden/snapshots/{snapshot_id}")
        || !is_git_object_id(&manifest.snapshot_commit)
        || !is_git_object_id(&manifest.snapshot_tree)
        || manifest.provisioned_files.len() > MAX_PROVISIONED_FILES
        || !matches!(manifest.state.as_str(), "creating" | "ready" | "restoring" | "expired")
    {
        return invalid("The managed worktree snapshot manifest could not be verified.");
    }
    for entry in &manifest.provisioned_files {
        if normalized_relative_path(&entry.relative_path).as_deref() != Some(entry.relative_path.as_str())
            || entry.mode > 0o777
            || !is_digest(&entry.digest)
            || normalized_relative_path(&entry.blob_path).as_deref() != Some(entry.blob_path.as_str())
            || !entry.blob_path.starts_with("files/")
        {
            return invalid("A provisioned-file snapshot entry could not be verified.");
        }
    }
    Ok(())
}

fn persist_json_file(target: &Path, value: &ManagedWorktreeSnapshot) -> Result<(), ManagedWorktreeSnapshotError> {
    let body = serde_json::to_string(value).map_err(|error| {
        ManagedWorktreeSnapshotError::new(ManagedWorktreeSnapshotErrorCode::SnapshotInvalid, error.to_string())
    })?;
    let temp = target.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&temp, format!("{body}\n")).map_err(|error| {
        ManagedWorktreeSnapshotError::new(ManagedWorktreeSnapshotErrorCode::SnapshotInvalid, error.to_string())
    })?;
    if let Ok(file) = std::fs::File::open(&temp) {
        let _synced = file.sync_all();
    }
    std::fs::rename(&temp, target).map_err(|error| {
        let _removed = std::fs::remove_file(&temp);
        ManagedWorktreeSnapshotError::new(ManagedWorktreeSnapshotErrorCode::SnapshotInvalid, error.to_string())
    })?;
    if let Some(parent) = target.parent()
        && let Ok(dir) = std::fs::File::open(parent)
    {
        let _synced = dir.sync_all();
    }
    Ok(())
}

/// `persistManagedWorktreeSnapshot`: create the record directory and write the durable manifest
/// last (tmp + rename), so a present manifest always implies every listed blob is complete.
pub fn persist_managed_worktree_snapshot(
    root: &Path,
    snapshot: &ManagedWorktreeSnapshot,
) -> Result<(), ManagedWorktreeSnapshotError> {
    let dir = snapshot_dir(root, &snapshot.id)?;
    validate_snapshot(snapshot, &snapshot.id)?;
    std::fs::create_dir_all(dir.join("files")).map_err(|error| {
        ManagedWorktreeSnapshotError::new(ManagedWorktreeSnapshotErrorCode::SnapshotInvalid, error.to_string())
    })?;
    // The copies got their names by a rename: only the folder's own sync keeps those after a power loss.
    std::fs::File::open(dir.join("files")).and_then(|files| files.sync_all()).map_err(|error| {
        ManagedWorktreeSnapshotError::new(ManagedWorktreeSnapshotErrorCode::SnapshotInvalid, error.to_string())
    })?;
    persist_json_file(&dir.join("manifest.json"), snapshot)
}

/// `captureProvisionedFile`: copy one ignored worktree file into private snapshot storage, 0o600,
/// hashed while streaming, recorded by the caller's manifest write.
pub fn capture_provisioned_file(
    snapshot_dir_path: &Path,
    worktree: &ManagedWorktreeRootIdentity,
    relative_path: &str,
) -> Result<ProvisionedFileSnapshot, ManagedWorktreeSnapshotError> {
    let normalized = normalized_relative_path(relative_path).ok_or_else(|| {
        ManagedWorktreeSnapshotError::new(
            ManagedWorktreeSnapshotErrorCode::SnapshotInvalid,
            "A provisioned file path could not be verified.",
        )
    })?;
    let temp_relative = format!("files/{}.tmp", uuid::Uuid::new_v4());
    let snapshot_root = crate::file_io::capture_managed_worktree_root_identity(snapshot_dir_path).map_err(
        |error: ManagedWorktreeFileIoError| ManagedWorktreeSnapshotError {
            code: ManagedWorktreeSnapshotErrorCode::SnapshotInvalid,
            message: "A provisioned file could not be captured safely.".to_owned(),
            cause: error.cause,
        },
    )?;
    let copied =
        transfer_copy(worktree, &normalized, &snapshot_root, &temp_relative, MAX_PROVISIONED_BLOB_BYTES, Some(0o600))
            .map_err(|error| ManagedWorktreeSnapshotError {
            code: ManagedWorktreeSnapshotErrorCode::SnapshotInvalid,
            message: "A provisioned file could not be captured safely.".to_owned(),
            cause: error.cause,
        })?;
    let blob_path = format!("files/{}", copied.digest);
    let blob_target = snapshot_dir_path.join(&blob_path);
    if blob_target.exists() {
        let existing = std::fs::read(&blob_target).map_err(|_| {
            ManagedWorktreeSnapshotError::new(ManagedWorktreeSnapshotErrorCode::BlobMissing, "Missing blob.")
        })?;
        let digest = sha256_hex(&existing);
        if digest != copied.digest {
            return Err(ManagedWorktreeSnapshotError::new(
                ManagedWorktreeSnapshotErrorCode::BlobCorrupt,
                "A provisioned-file snapshot blob failed verification.",
            ));
        }
        let _removed = std::fs::remove_file(snapshot_dir_path.join(&temp_relative));
    } else {
        std::fs::rename(snapshot_dir_path.join(&temp_relative), &blob_target).map_err(|error| {
            ManagedWorktreeSnapshotError::new(ManagedWorktreeSnapshotErrorCode::SnapshotInvalid, error.to_string())
        })?;
    }
    Ok(ProvisionedFileSnapshot {
        relative_path: normalized,
        mode: copied.mode,
        size: copied.size,
        digest: copied.digest,
        blob_path,
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(id: &str) -> ManagedWorktreeSnapshot {
        ManagedWorktreeSnapshot {
            id: id.to_owned(),
            workspace_id: "ws".to_owned(),
            repository_path: "/tmp/repo".to_owned(),
            worktree_path: "/tmp/wt".to_owned(),
            workspace_subpath: "packages/app".to_owned(),
            branch: "aiden/x".to_owned(),
            original_head: "a".repeat(40),
            snapshot_ref: format!("refs/aiden/snapshots/{id}"),
            snapshot_commit: "b".repeat(40),
            snapshot_tree: "c".repeat(40),
            created_at: 1,
            provisioned_files: Vec::new(),
            state: "ready".to_owned(),
        }
    }

    #[test]
    fn the_manifest_is_durably_written_last_behind_a_complete_blob_set() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let id = "00000000-0000-4000-8000-000000000000";
        persist_managed_worktree_snapshot(root.path(), &manifest(id)).expect("persist");
        let stored = std::fs::read_to_string(root.path().join(id).join("manifest.json")).expect("manifest");
        let parsed: ManagedWorktreeSnapshot = serde_json::from_str(&stored).expect("parse");
        assert_eq!(parsed, manifest(id));
        assert!(root.path().join(id).join("files").is_dir());
    }

    #[test]
    fn malformed_ids_paths_and_digests_fail_closed() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let bad_id = managed_snapshot_with("../escape");
        assert_eq!(
            persist_managed_worktree_snapshot(root.path(), &bad_id).expect_err("id").code,
            ManagedWorktreeSnapshotErrorCode::SnapshotInvalid
        );
        let mut bad = manifest("00000000-0000-4000-8000-000000000000");
        bad.workspace_subpath = "../escape".to_owned();
        assert!(validate_snapshot(&bad, &bad.id).is_err());
        let mut bad_file = manifest("00000000-0000-4000-8000-000000000000");
        bad_file.provisioned_files.push(ProvisionedFileSnapshot {
            relative_path: "a".to_owned(),
            mode: 0o600,
            size: 1,
            digest: "not-a-digest".to_owned(),
            blob_path: "files/x".to_owned(),
        });
        assert!(validate_snapshot(&bad_file, &bad_file.id).is_err());
    }

    #[test]
    fn manifest_paths_must_equal_their_posix_normal_form_like_ts() {
        // `path.posix.normalize(candidate) === candidate`, with no `.git` segment rule.
        for accepted in ["a", "packages/app", ".git/info/exclude", "dir/.GIT", "trailing/"] {
            assert_eq!(normalized_relative_path(accepted).as_deref(), Some(accepted), "{accepted}");
        }
        for refused in ["", ".", "..", "../a", "a/../b", "./a", "a/./b", "a//b", "/a", "a\\b", "a//"] {
            assert_eq!(normalized_relative_path(refused), None, "{refused}");
        }
        // 512 UTF-16 units: a 2-byte character counts once.
        assert!(normalized_relative_path(&"é".repeat(512)).is_some());
        assert!(normalized_relative_path(&"é".repeat(513)).is_none());
    }

    fn managed_snapshot_with(id: &str) -> ManagedWorktreeSnapshot {
        let mut value = manifest("00000000-0000-4000-8000-000000000000");
        value.id = id.to_owned();
        value
    }

    #[test]
    fn capturing_a_provisioned_file_stores_one_hashed_blob_per_content() {
        let worktree = tempfile::TempDir::new().expect("worktree");
        let snapshot = tempfile::TempDir::new().expect("snapshot");
        std::fs::create_dir_all(snapshot.path().join("files")).expect("files");
        std::fs::write(worktree.path().join(".env.local"), "SECRET=1\n").expect("write");
        let identity = crate::file_io::capture_managed_worktree_root_identity(worktree.path()).expect("identity");
        let entry = capture_provisioned_file(snapshot.path(), &identity, ".env.local").expect("capture");
        assert_eq!(entry.size, 9);
        assert_eq!(entry.mode, 0o600);
        assert_eq!(std::fs::read_to_string(snapshot.path().join(&entry.blob_path)).unwrap(), "SECRET=1\n");
        // A second capture of the same content reuses the blob.
        let again = capture_provisioned_file(snapshot.path(), &identity, ".env.local").expect("again");
        assert_eq!(again.blob_path, entry.blob_path);
    }
}
