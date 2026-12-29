//! Managed worktrees (`main/services/git.ts`): registration, ownership markers, the
//! quarantine deletion journal with resumable phases, creation pinned to a captured commit,
//! rollback that preserves anything it cannot prove, and the recovery entry points the
//! workspace layer uses at startup.
//!
//! Every removal goes through a journal written before the destructive boundary. A checkout and
//! its administrative directory are renamed into `.aiden-removing-<token>` first, scanned into a
//! durable digest, and only then deleted; a crash anywhere in that sequence resumes from the
//! recorded phase. Version 4 records the deletion mode, the durable snapshot and the provisioned
//! ignored files, so a safe deletion admits the dirt its snapshot captured while a tree that
//! changed after its scan, a replacement at a recorded path, or a manifest the journal did not
//! authorize is preserved and marked `needs_review`. `restore_deleted_managed_worktree_checkout`
//! puts a checkout deleted outside Aiden back on its branch without ever creating or moving one.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cancel::CancelToken;
use crate::error::{GitError, GitErrorCode};
use crate::parse::parse_git_status;
use crate::service::{GitService, RepositoryPaths, RunOptions};
use crate::worktree_capacity::{check_worktree_allocation, create_private_directory};
use crate::worktrees::is_valid_branch_name;

/// The marker file Aiden writes inside a worktree's administrative directory.
pub const WORKTREE_OWNER_MARKER: &str = "aiden-owner";

const QUARANTINE_PREFIX: &str = ".aiden-removing-";
const AUTHORIZATION_PREFIX: &str = ".aiden-authorizing-";
const MANIFEST_PREFIX: &str = ".aiden-removal-manifest-";
const MANAGED_STATUS_ARGS: &[&str] =
    &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--ignored=matching"];
const MAX_MANAGED_ENTRIES: usize = 4_096;

/// One registered worktree (`GitWorktree`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWorktree {
    pub path: PathBuf,
    pub head: String,
    pub branch: Option<String>,
    pub bare: bool,
    pub detached: bool,
    pub current: bool,
}

/// A created managed worktree (`GitCreatedWorktree`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCreatedWorktree {
    pub path: PathBuf,
    pub head: String,
    pub branch: String,
    pub current: bool,
    pub workspace_path: PathBuf,
    pub repository_path: PathBuf,
    pub worktree_git_dir: PathBuf,
    pub ownership_token: String,
    pub worktree_device: u64,
    pub worktree_inode: u64,
    pub created_from_head: String,
}

/// The rollback identity captured at creation (`GitWorktreeRollbackIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRollbackIdentity {
    pub worktree_git_dir: PathBuf,
    pub ownership_token: String,
    pub worktree_device: u64,
    pub worktree_inode: u64,
}

/// The result of a managed deletion (`GitDeleteWorktreeResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitDeleteWorktreeResult {
    pub branch_deleted: bool,
}

/// Why the in-process remover refused or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoverFailure {
    IdentityChanged,
    MutationDetected,
    IoFailed,
    InvalidInput,
}

/// A remover failure (`ManagedWorktreeRemoverError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedRemoverError {
    pub failure: RemoverFailure,
    pub message: String,
}

impl ManagedRemoverError {
    pub fn new(failure: RemoverFailure) -> Self {
        let message = match failure {
            RemoverFailure::IdentityChanged => "The managed worktree identity changed during removal.",
            RemoverFailure::MutationDetected => "The managed worktree changed after its deletion scan.",
            RemoverFailure::IoFailed => "Aiden could not safely remove the managed worktree.",
            RemoverFailure::InvalidInput => "The managed worktree removal request is invalid.",
        };
        Self { failure, message: message.to_owned() }
    }

    pub fn with_message(failure: RemoverFailure, message: impl Into<String>) -> Self {
        Self { failure, message: message.into() }
    }
}

impl std::fmt::Display for ManagedRemoverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Everything the remover may inspect before it deletes a quarantined tree.
/// Records a scan digest durably; borrowed for the duration of one removal.
pub type RemovalAuthorizer<'a> = &'a dyn Fn(&Path, &str) -> Result<(), ManagedRemoverError>;

/// The injectable directory remover (TS `worktreeDirectoryRemover`).
pub type WorktreeDirectoryRemover = Arc<dyn Fn(&RemovalRequest<'_>) -> Result<(), ManagedRemoverError> + Send + Sync>;

/// Everything the remover may inspect before it deletes a quarantined tree.
pub struct RemovalRequest<'a> {
    /// The quarantine (or authorization) directory to remove.
    pub path: &'a Path,
    /// Where the durable scan manifest is written.
    pub manifest_path: &'a Path,
    /// The directory identity captured at creation.
    pub expected_device: u64,
    pub expected_inode: u64,
    /// Records the scan digest durably; `None` resumes a journaled digest instead.
    pub authorize: Option<RemovalAuthorizer<'a>>,
    /// The digest the deletion journal already authorized, when resuming.
    pub authorized_manifest_digest: Option<&'a str>,
}

/// The injectable manifest finalizer (TS `worktreeRemovalManifestFinalizer`).
pub type WorktreeManifestFinalizer = Arc<dyn Fn(&Path, &str) -> Result<(), ManagedRemoverError> + Send + Sync>;
/// The injectable manifest presence inspector (TS `worktreeRemovalManifestInspector`).
pub type WorktreeManifestInspector = Arc<dyn Fn(&Path) -> Result<bool, ManagedRemoverError> + Send + Sync>;

/// A deletion failure carrying whether the destructive boundary was crossed
/// (`GitManagedWorktreeDeleteError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedDeleteError {
    pub error: GitError,
    pub destructive_mutation_attempted: bool,
}

impl ManagedDeleteError {
    pub fn code(&self) -> GitErrorCode {
        self.error.code
    }

    pub fn message(&self) -> &str {
        &self.error.message
    }
}

impl std::fmt::Display for ManagedDeleteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.error.message)
    }
}

impl From<ManagedDeleteError> for GitError {
    fn from(value: ManagedDeleteError) -> Self {
        value.error
    }
}

/// A durable Git-side snapshot of a managed worktree (`ManagedWorktreeSnapshotCapture`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedWorktreeDeletionSnapshot {
    pub id: String,
    pub snapshot_ref: String,
    pub commit: String,
    pub tree: String,
}

/// The caller's deletion context (`ManagedWorktreeDeletionLifecycle`). A safe deletion with a
/// snapshot admits the dirt that snapshot captured; force skips the recoverability guards only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedWorktreeDeletionLifecycle {
    pub force: bool,
    pub snapshot: Option<ManagedWorktreeDeletionSnapshot>,
    pub provisioned_ignored: Vec<String>,
}

/// A restore hook with no arguments (`after_checkout_measure`).
pub type RestoreMeasureHook = Arc<dyn Fn() + Send + Sync>;
/// A restore hook that sees one path (`before_worktree_add`, `after_rollback_status`).
pub type RestorePathHook = Arc<dyn Fn(&Path) + Send + Sync>;
/// A restore hook that sees the set-aside record and its original Git directory.
pub type RestoreRecordHook = Arc<dyn Fn(&Path, &Path) + Send + Sync>;
/// A restore hook that replaces deleting a set-aside record; an `Err` keeps it.
pub type RestoreDiscardHook = Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

/// Restore observation seams (TS tests replace private methods during Restore). The app installs
/// none; each optional callback fires at the same boundary the TS test intercepts.
#[derive(Clone, Default)]
pub struct ManagedRestoreHooks {
    /// After the branch's checkout size was measured.
    pub after_checkout_measure: Option<RestoreMeasureHook>,
    /// Before `git worktree add` runs.
    pub before_worktree_add: Option<RestorePathHook>,
    /// After the stale record was renamed aside: `(set_aside, git_dir)`.
    pub after_set_aside_record: Option<RestoreRecordHook>,
    /// After a rollback status read looked at the checkout.
    pub after_rollback_status: Option<RestorePathHook>,
    /// Replaces the deletion of a set-aside record; an `Err` keeps it.
    pub before_discard_set_aside: Option<RestoreDiscardHook>,
}

/// The deletion journal (`GitWorktreeRemovalJournal`), version 4 with a version-3 read path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRemovalJournal {
    pub version: u32,
    pub phase: String,
    pub admin_device: i64,
    pub admin_gitdir_contents: String,
    pub admin_inode: i64,
    pub admin_manifest_digest: Option<String>,
    pub branch: String,
    pub checkout_device: i64,
    pub checkout_inode: i64,
    pub checkout_manifest_digest: Option<String>,
    pub checkout_path: PathBuf,
    pub checkout_authorization: PathBuf,
    pub checkout_quarantine: PathBuf,
    pub created_from_head: String,
    pub git_dir: PathBuf,
    pub git_dir_authorization: PathBuf,
    pub git_dir_quarantine: PathBuf,
    pub ownership_token: String,
    pub repository_path: PathBuf,
    /// Version 4: `"safe"` or `"force"`; absent in version 3.
    #[serde(default)]
    pub deletion_mode: Option<String>,
    /// Version 4: the durable snapshot persisted before quarantine began.
    #[serde(default)]
    pub snapshot_id: Option<String>,
    #[serde(default)]
    pub snapshot_ref: Option<String>,
    #[serde(default)]
    pub snapshot_commit: Option<String>,
    #[serde(default)]
    pub snapshot_tree: Option<String>,
    /// Version 4: worktree-relative ignored paths Aiden itself provisioned.
    #[serde(default)]
    pub provisioned_ignored: Option<Vec<String>>,
}

/// Phases the journal may hold.
pub const JOURNAL_PHASES: [&str; 7] = [
    "prepared",
    "quarantined",
    "checkout_cleanup_started",
    "checkout_complete",
    "admin_cleanup_started",
    "needs_review",
    "filesystem_complete",
];

impl WorktreeRemovalJournal {
    fn phase_allowed(&self, next: &str) -> bool {
        match self.phase.as_str() {
            "prepared" => matches!(next, "quarantined" | "checkout_cleanup_started" | "needs_review"),
            "quarantined" => matches!(next, "checkout_cleanup_started" | "needs_review"),
            "checkout_cleanup_started" => {
                matches!(next, "checkout_cleanup_started" | "checkout_complete" | "needs_review")
            }
            "checkout_complete" => matches!(next, "admin_cleanup_started" | "needs_review"),
            "admin_cleanup_started" => matches!(next, "admin_cleanup_started" | "filesystem_complete" | "needs_review"),
            "filesystem_complete" => next == "filesystem_complete",
            "needs_review" => next == "needs_review",
            _ => false,
        }
    }
}

/// The snapshot-ref prefix (`MANAGED_WORKTREE_SNAPSHOT_REF_PREFIX`).
pub const MANAGED_WORKTREE_SNAPSHOT_REF_PREFIX: &str = "refs/aiden/snapshots/";

/// The deletion mode (`deletionMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedDeletionMode {
    Safe,
    Force,
}

impl ManagedDeletionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Force => "force",
        }
    }
}

/// The normalized deletion policy the journal and the guards agree on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DeletionPolicy {
    mode: ManagedDeletionMode,
    snapshot_id: Option<String>,
    snapshot_ref: Option<String>,
    snapshot_commit: Option<String>,
    snapshot_tree: Option<String>,
    allowed_ignored: std::collections::BTreeSet<String>,
}

impl DeletionPolicy {
    fn strict() -> Self {
        Self {
            mode: ManagedDeletionMode::Safe,
            snapshot_id: None,
            snapshot_ref: None,
            snapshot_commit: None,
            snapshot_tree: None,
            allowed_ignored: std::collections::BTreeSet::new(),
        }
    }

    fn from_journal(journal: &WorktreeRemovalJournal) -> Self {
        Self {
            mode: if journal.deletion_mode.as_deref() == Some("force") {
                ManagedDeletionMode::Force
            } else {
                ManagedDeletionMode::Safe
            },
            snapshot_id: journal.snapshot_id.clone(),
            snapshot_ref: journal.snapshot_ref.clone(),
            snapshot_commit: journal.snapshot_commit.clone(),
            snapshot_tree: journal.snapshot_tree.clone(),
            allowed_ignored: journal.provisioned_ignored.clone().unwrap_or_default().into_iter().collect(),
        }
    }
}

/// A lowercase `8-4-4-4-12` hex UUID (`MANAGED_WORKTREE_SNAPSHOT_ID`).
fn is_snapshot_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let ok = match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(byte),
        };
        if !ok {
            return false;
        }
    }
    true
}

pub(crate) fn is_git_object_id(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `managedWorktreeSnapshotRef`.
fn managed_worktree_snapshot_ref(snapshot_id: &str) -> String {
    format!("{MANAGED_WORKTREE_SNAPSHOT_REF_PREFIX}{snapshot_id}")
}

/// `normalizedRelativeWorktreePath`.
pub(crate) fn normalized_relative_worktree_path(candidate: &str) -> Option<String> {
    if candidate.is_empty()
        || candidate.len() > 512
        || candidate.contains('\\')
        || candidate.contains('\0')
        || candidate.starts_with('/')
    {
        return None;
    }
    let trimmed = candidate.trim_end_matches('/');
    let mut normalized = PathBuf::new();
    for component in trimmed.split('/') {
        match component {
            "" | "." => {
                return None;
            }
            ".." => {
                if normalized.as_os_str().is_empty() {
                    return None;
                }
                normalized.pop();
            }
            other => normalized.push(other),
        }
    }
    if normalized.as_os_str().is_empty() || normalized.to_string_lossy() != trimmed {
        return None;
    }
    Some(trimmed.to_owned())
}

/// `normalizedDeletionPolicy`.
fn normalized_deletion_policy(
    lifecycle: Option<&ManagedWorktreeDeletionLifecycle>,
) -> Result<DeletionPolicy, GitError> {
    let snapshot = lifecycle.and_then(|lifecycle| lifecycle.snapshot.as_ref());
    if let Some(snapshot) = snapshot
        && (!is_snapshot_id(&snapshot.id)
            || snapshot.snapshot_ref != managed_worktree_snapshot_ref(&snapshot.id)
            || !is_git_object_id(&snapshot.commit)
            || !is_git_object_id(&snapshot.tree))
    {
        return Err(GitError::new(GitErrorCode::InvalidInput, "The managed worktree snapshot reference is invalid."));
    }
    let mut allowed_ignored = std::collections::BTreeSet::new();
    for entry in lifecycle.map(|lifecycle| lifecycle.provisioned_ignored.as_slice()).unwrap_or_default() {
        let Some(normalized) = normalized_relative_worktree_path(entry) else {
            return Err(GitError::new(GitErrorCode::InvalidInput, "A provisioned ignored path could not be verified."));
        };
        allowed_ignored.insert(normalized);
    }
    Ok(DeletionPolicy {
        mode: if lifecycle.is_some_and(|lifecycle| lifecycle.force) {
            ManagedDeletionMode::Force
        } else {
            ManagedDeletionMode::Safe
        },
        snapshot_id: snapshot.map(|snapshot| snapshot.id.clone()),
        snapshot_ref: snapshot.map(|snapshot| snapshot.snapshot_ref.clone()),
        snapshot_commit: snapshot.map(|snapshot| snapshot.commit.clone()),
        snapshot_tree: snapshot.map(|snapshot| snapshot.tree.clone()),
        allowed_ignored,
    })
}

/// Why a quarantine-boundary status read blocks deletion (`managedWorktreeDeletionBlocked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeletionBlocked {
    StrictDirty,
    UnknownIgnored,
    UnsnapshottedDirty,
}

/// A lowercase v4 UUID for ownership tokens (`randomUUID()`).
pub fn random_ownership_token(clock: &dyn aiden_core::Clock) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    static PROCESS: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
    let process = *PROCESS.get_or_init(|| {
        let mut seed = Sha256::new();
        seed.update((clock.now_ms() as u128).to_le_bytes());
        seed.update(std::process::id().to_le_bytes());
        let digest = seed.finalize();
        u128::from_le_bytes(digest[..16].try_into().unwrap_or([0; 16]))
    });
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut bytes = [0_u8; 16];
    let mixed = process ^ clock.monotonic().as_nanos() ^ u128::from(counter) ^ u128::from(std::process::id());
    bytes[..16].copy_from_slice(&mixed.to_le_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = |slice: &[u8]| slice.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    format!(
        "{}-{}-{}-{}-{}",
        hex(&bytes[0..4]),
        hex(&bytes[4..6]),
        hex(&bytes[6..8]),
        hex(&bytes[8..10]),
        hex(&bytes[10..16])
    )
}

/// Whether `value` is a lowercase v4 UUID (`WORKTREE_OWNER_TOKEN`).
pub fn is_worktree_ownership_token(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let ok = match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            14 => *byte == b'4',
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(byte),
        };
        if !ok {
            return false;
        }
    }
    true
}

fn hex_digest(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn is_hex_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize(path)
    } else {
        normalize(&std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(path))
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn resolve_against(base: &Path, value: &str) -> PathBuf {
    let path = Path::new(value);
    if path.is_absolute() { normalize(path) } else { normalize(&base.join(path)) }
}

fn path_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn same_path(left: &Path, right: &Path) -> bool {
    absolute(left) == absolute(right)
}

fn sync_directory(path: &Path) -> std::io::Result<()> {
    let directory = std::fs::File::open(path)?;
    directory.sync_all()
}

fn read_bounded_no_follow(path: &Path, max_bytes: u64, allow_empty: bool) -> std::io::Result<String> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() || metadata.len() > max_bytes || (!allow_empty && metadata.len() == 0) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "unsupported file"));
    }
    let bytes = std::fs::read(path)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn write_new_private(path: &Path, contents: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }
}

/// The identity of a directory at a fixed path (device, inode, non-symlink).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectoryIdentity {
    pub device: u64,
    pub inode: u64,
}

/// `lstat` a directory without following it.
pub fn directory_identity(path: &Path) -> Option<DirectoryIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::symlink_metadata(path).ok()?;
        if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
            return None;
        }
        Some(DirectoryIdentity { device: metadata.dev(), inode: metadata.ino() })
    }
    #[cfg(not(unix))]
    {
        let metadata = std::fs::symlink_metadata(path).ok()?;
        metadata.file_type().is_dir().then_some(DirectoryIdentity { device: 0, inode: 0 })
    }
}

/// The two quarantine roots and the journal path for one ownership token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalPaths {
    pub checkout: PathBuf,
    pub checkout_authorization: PathBuf,
    pub git_dir: PathBuf,
    pub git_dir_authorization: PathBuf,
    pub journal: PathBuf,
}

impl RemovalPaths {
    pub fn for_worktree(worktree_path: &Path, worktree_git_dir: &Path, token: &str) -> Self {
        let checkout_parent = worktree_path.parent().unwrap_or_else(|| Path::new("/"));
        let admin_parent = worktree_git_dir.parent().unwrap_or_else(|| Path::new("/"));
        Self {
            checkout: checkout_parent.join(format!("{QUARANTINE_PREFIX}{token}")),
            checkout_authorization: checkout_parent.join(format!("{AUTHORIZATION_PREFIX}{token}")),
            git_dir: admin_parent.join(format!("{QUARANTINE_PREFIX}{token}")),
            git_dir_authorization: admin_parent.join(format!("{AUTHORIZATION_PREFIX}{token}")),
            journal: checkout_parent.join(format!("{QUARANTINE_PREFIX}{token}.json")),
        }
    }

    /// The checkout quarantine manifest path.
    pub fn checkout_manifest(&self) -> PathBuf {
        manifest_for(&self.checkout)
    }

    /// The administrative quarantine manifest path.
    pub fn admin_manifest(&self) -> PathBuf {
        manifest_for(&self.git_dir)
    }
}

fn manifest_for(target: &Path) -> PathBuf {
    let token = target
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(QUARANTINE_PREFIX).or_else(|| name.strip_prefix(AUTHORIZATION_PREFIX)));
    target.parent().unwrap_or_else(|| Path::new("/")).join(format!("{MANIFEST_PREFIX}{}", token.unwrap_or("")))
}

fn token_from_target(target: &Path) -> Option<&str> {
    target
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(QUARANTINE_PREFIX).or_else(|| name.strip_prefix(AUTHORIZATION_PREFIX)))
}

/// Whether any manifest sidecar exists for `target` (`managedWorktreeRemovalManifestPresent`).
pub fn removal_manifest_present(target: &Path) -> Result<bool, ManagedRemoverError> {
    let token = token_from_target(target).ok_or(RemoverFailure::InvalidInput).map_err(ManagedRemoverError::new)?;
    if !target.is_absolute() || token.is_empty() {
        return Err(ManagedRemoverError::new(RemoverFailure::InvalidInput));
    }
    let manifest = manifest_for(target);
    let candidates = [
        manifest.clone(),
        PathBuf::from(format!("{}.finalizing", manifest.display())),
        PathBuf::from(format!("{}.deleting", manifest.display())),
    ];
    if candidates.iter().any(|candidate| path_exists(candidate)) {
        return Ok(true);
    }
    if let Some(parent) = manifest.parent() {
        let _ignored = sync_directory(parent);
    }
    Ok(candidates.iter().any(|candidate| path_exists(candidate)))
}

/// Finish a helper manifest only when it still carries the journaled digest
/// (`finalizeManagedWorktreeRemovalManifest`).
pub fn finalize_removal_manifest(target: &Path, expected_digest: &str) -> Result<(), ManagedRemoverError> {
    let token = token_from_target(target).ok_or(RemoverFailure::InvalidInput).map_err(ManagedRemoverError::new)?;
    if !target.is_absolute() || token.is_empty() || !is_hex_digest(expected_digest) {
        return Err(ManagedRemoverError::new(RemoverFailure::InvalidInput));
    }
    let manifest = manifest_for(target);
    for candidate in [
        manifest.clone(),
        PathBuf::from(format!("{}.finalizing", manifest.display())),
        PathBuf::from(format!("{}.deleting", manifest.display())),
    ] {
        let Ok(contents) = read_bounded_no_follow(&candidate, 64 * 1024, true) else {
            continue;
        };
        if contents.trim() != expected_digest {
            return Err(ManagedRemoverError::with_message(
                RemoverFailure::MutationDetected,
                "A managed worktree removal manifest changed during deletion.",
            ));
        }
        std::fs::remove_file(&candidate).map_err(|_| ManagedRemoverError::new(RemoverFailure::IoFailed))?;
    }
    if let Some(parent) = manifest.parent() {
        sync_directory(parent).map_err(|_| ManagedRemoverError::new(RemoverFailure::IoFailed))?;
    }
    Ok(())
}

/// Scan a quarantine tree into one digest: sorted relative paths, entry kinds, modes and content.
pub fn scan_worktree_manifest_digest(root: &Path) -> Result<String, ManagedRemoverError> {
    let identity = directory_identity(root).ok_or_else(|| ManagedRemoverError::new(RemoverFailure::IdentityChanged))?;
    let mut hash = Sha256::new();
    hash.update(b"aiden-managed-worktree-removal-v1\0");
    let mut stack = vec![root.to_path_buf()];
    let mut entries: BTreeMap<String, (char, u32, Vec<u8>)> = BTreeMap::new();
    while let Some(directory) = stack.pop() {
        let listing = std::fs::read_dir(&directory).map_err(|_| ManagedRemoverError::new(RemoverFailure::IoFailed))?;
        for entry in listing {
            let entry = entry.map_err(|_| ManagedRemoverError::new(RemoverFailure::IoFailed))?;
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
            if relative.is_empty() || relative.contains('\0') {
                return Err(ManagedRemoverError::new(RemoverFailure::MutationDetected));
            }
            let metadata =
                std::fs::symlink_metadata(&path).map_err(|_| ManagedRemoverError::new(RemoverFailure::IoFailed))?;
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                metadata.permissions().mode() & 0o777
            };
            #[cfg(not(unix))]
            let mode = 0;
            if metadata.file_type().is_symlink() {
                let target =
                    std::fs::read_link(&path).map_err(|_| ManagedRemoverError::new(RemoverFailure::IoFailed))?;
                entries.insert(relative, ('l', mode, target.to_string_lossy().into_owned().into_bytes()));
            } else if metadata.file_type().is_dir() {
                entries.insert(relative, ('d', mode, Vec::new()));
                stack.push(path);
            } else if metadata.file_type().is_file() {
                let bytes = std::fs::read(&path).map_err(|_| ManagedRemoverError::new(RemoverFailure::IoFailed))?;
                entries.insert(relative, ('f', mode, bytes));
            } else {
                return Err(ManagedRemoverError::new(RemoverFailure::IoFailed));
            }
        }
    }
    if entries.len() > MAX_MANAGED_ENTRIES.saturating_mul(64) {
        return Err(ManagedRemoverError::new(RemoverFailure::IoFailed));
    }
    for (relative, (kind, mode, contents)) in entries {
        hash.update(relative.as_bytes());
        hash.update(b"\0");
        hash.update([kind as u8]);
        hash.update(mode.to_le_bytes());
        hash.update((contents.len() as u64).to_le_bytes());
        if kind == 'f' {
            hash.update(Sha256::digest(&contents));
        } else {
            hash.update(&contents);
        }
    }
    if directory_identity(root) != Some(identity) {
        return Err(ManagedRemoverError::new(RemoverFailure::MutationDetected));
    }
    Ok(hex_digest(&hash.finalize()))
}

/// The production remover: verify, scan, authorize, re-verify, delete, leave the manifest for the
/// journal's finalizer.
pub fn remove_managed_worktree_directory(request: &RemovalRequest<'_>) -> Result<(), ManagedRemoverError> {
    let identity =
        directory_identity(request.path).ok_or_else(|| ManagedRemoverError::new(RemoverFailure::IdentityChanged))?;
    if identity.device != request.expected_device || identity.inode != request.expected_inode {
        return Err(ManagedRemoverError::new(RemoverFailure::IdentityChanged));
    }
    if let Some(digest) = request.authorized_manifest_digest {
        let manifest = std::fs::read_to_string(request.manifest_path).map_err(|_| {
            ManagedRemoverError::with_message(
                RemoverFailure::MutationDetected,
                "A managed worktree removal manifest changed during deletion.",
            )
        })?;
        if manifest.trim() != digest {
            return Err(ManagedRemoverError::with_message(
                RemoverFailure::MutationDetected,
                "A managed worktree removal manifest changed during deletion.",
            ));
        }
    }
    // Move the quarantine under its authorization name in one atomic rename so the scan
    // cannot race a tree that reuses the original pathname.
    let authorization = request
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(QUARANTINE_PREFIX))
        .map(|token| {
            request.path.parent().unwrap_or_else(|| Path::new("/")).join(format!("{AUTHORIZATION_PREFIX}{token}"))
        });
    let active = match authorization {
        Some(path) if !path_exists(&path) => {
            std::fs::rename(request.path, &path).map_err(|_| ManagedRemoverError::new(RemoverFailure::IoFailed))?;
            path
        }
        Some(_) => return Err(ManagedRemoverError::new(RemoverFailure::IdentityChanged)),
        None => request.path.to_path_buf(),
    };
    let digest = scan_worktree_manifest_digest(&active)?;
    match request.authorized_manifest_digest {
        Some(authorized) if authorized != digest => {
            return Err(ManagedRemoverError::new(RemoverFailure::MutationDetected));
        }
        Some(_) => {}
        None => {
            let Some(authorize) = request.authorize else {
                return Err(ManagedRemoverError::new(RemoverFailure::InvalidInput));
            };
            // Like the helper: the manifest is persisted (exclusively) before the parent
            // authorizes its digest; an existing unjournaled manifest is never rebound.
            write_new_private(request.manifest_path, &format!("{digest}\n")).map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    ManagedRemoverError::with_message(
                        RemoverFailure::MutationDetected,
                        "An unjournaled managed worktree removal manifest was preserved for review.",
                    )
                } else {
                    ManagedRemoverError::with_message(
                        RemoverFailure::IoFailed,
                        format!("Aiden could not record the deletion scan: {error}"),
                    )
                }
            })?;
            authorize(&active, &digest)?;
        }
    }
    let now = directory_identity(&active).ok_or_else(|| ManagedRemoverError::new(RemoverFailure::IdentityChanged))?;
    if now != identity {
        return Err(ManagedRemoverError::new(RemoverFailure::IdentityChanged));
    }
    // Re-scan after authorization: nothing may have appeared since the journaled scan.
    if scan_worktree_manifest_digest(&active)? != digest {
        return Err(ManagedRemoverError::new(RemoverFailure::MutationDetected));
    }
    std::fs::remove_dir_all(&active).map_err(|_| ManagedRemoverError::new(RemoverFailure::IoFailed))?;
    Ok(())
}

/// A proof that the Git routing, config files and executable that describe one workspace are the
/// same plain, include-free native Git the cached pure-FS admission depends on
/// (`VerifiedRepoIdentityProof`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRepoIdentityProof {
    pub common_dir: PathBuf,
    pub identity_paths: Vec<PathBuf>,
    pub config_files: Vec<PathBuf>,
    pub system_config_key: String,
    pub system_config_paths: Vec<PathBuf>,
    pub resolved_executable: PathBuf,
    pub exec_signature: String,
    pub paths: Vec<PathBuf>,
    pub signature: String,
}

/// The routing files that describe one workspace before any Git process runs (`rootReadIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RootReadIdentity {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) config_files: Vec<PathBuf>,
    pub(crate) signature: String,
    pub(crate) common_dir: PathBuf,
}

fn normalize_real(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

fn file_signature(path: &Path) -> String {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "missing".to_owned(),
        Err(_) => "unreadable".to_owned(),
        Ok(metadata) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if metadata.file_type().is_symlink() {
                    return "symlink".to_owned();
                }
                if metadata.file_type().is_dir() {
                    let real = normalize_real(path).unwrap_or_else(|| path.to_path_buf());
                    return format!("{}:{}:{}:{}", real.display(), metadata.dev(), metadata.ino(), metadata.mode());
                }
                format!(
                    "{}:{}:{}:{}:{}:{}",
                    metadata.dev(),
                    metadata.ino(),
                    metadata.mode(),
                    metadata.len(),
                    metadata.mtime(),
                    metadata.mtime_nsec()
                )
            }
            #[cfg(not(unix))]
            {
                format!("{}:{}", metadata.len(), metadata.file_type().is_dir())
            }
        }
    }
}

pub(crate) fn signature_over_paths(paths: &[PathBuf]) -> String {
    paths.iter().map(|path| file_signature(path)).collect::<Vec<_>>().join("|")
}

fn config_has_include(path: &Path) -> bool {
    let Ok(text) = read_bounded_no_follow(path, 256 * 1024, true) else {
        return false;
    };
    text.lines().any(|line| {
        let trimmed = line.trim_start_matches('\u{feff}').trim_start();
        let lowered = trimmed.to_ascii_lowercase();
        lowered.starts_with("[include")
            && lowered.as_bytes().get(8).is_none_or(|byte| matches!(*byte, b']' | b' ' | b'\t' | b'"'))
    })
}

fn native_executable(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0_u8; 2];
    use std::io::Read;
    let read = file.read(&mut head).unwrap_or(0);
    !(read >= 2 && &head == b"#!")
}

impl GitService {
    fn system_config_paths(&self) -> (String, Vec<PathBuf>) {
        let env = self.env_snapshot();
        let global = env.get("GIT_CONFIG_GLOBAL").map(str::to_owned);
        let no_system = env.get("GIT_CONFIG_NOSYSTEM").is_some_and(|value| value != "0");
        let key = format!(
            "{}|{}|{}",
            global.clone().unwrap_or_default(),
            if no_system { "1" } else { "0" },
            env.get("HOME").unwrap_or_default()
        );
        if global.as_deref() == Some("/dev/null") && no_system {
            return (key, Vec::new());
        }
        let mut paths = Vec::new();
        if let Some(global) = global.filter(|value| value != "/dev/null") {
            paths.push(PathBuf::from(global));
        } else if let Some(home) = env.get("HOME") {
            let home = PathBuf::from(home);
            let xdg = env.get("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
            paths.push(home.join(".gitconfig"));
            paths.push(xdg.join("git/config"));
        }
        if !no_system {
            paths.push(PathBuf::from("/etc/gitconfig"));
            paths.push(PathBuf::from("/Library/Developer/CommandLineTools/usr/share/git-core/gitconfig"));
        }
        (key, paths)
    }

    pub(crate) fn root_read_identity(&self, cwd: &Path) -> Option<RootReadIdentity> {
        root_read_identity(cwd)
    }
}

/// The routing files that describe one workspace before any Git process runs.
pub(crate) fn root_read_identity(cwd: &Path) -> Option<RootReadIdentity> {
    {
        let marker = cwd.join(".git");
        let base_paths = vec![cwd.to_path_buf(), marker.clone()];
        let base_signature = signature_over_paths(&base_paths);
        let metadata = std::fs::symlink_metadata(&marker).ok()?;
        let git_dir = if metadata.file_type().is_file() && !metadata.file_type().is_symlink() {
            let pointer = read_bounded_no_follow(&marker, 4_096, false).ok()?;
            let target = pointer.trim().strip_prefix("gitdir: ")?;
            resolve_against(cwd, target.trim())
        } else if metadata.file_type().is_dir() && !metadata.file_type().is_symlink() {
            marker.clone()
        } else {
            return None;
        };
        let common_pointer = git_dir.join("commondir");
        let admin_paths = vec![git_dir.clone(), common_pointer.clone()];
        let admin_signature = signature_over_paths(&admin_paths);
        let mut common_path = git_dir.clone();
        if let Ok(pointer) = read_bounded_no_follow(&common_pointer, 4_096, false) {
            common_path = resolve_against(&git_dir, pointer.trim());
        }
        let common_dir = normalize_real(&common_path)?;
        let config_files = vec![git_dir.join("config"), git_dir.join("config.worktree"), common_dir.join("config")];
        let mut paths = base_paths.clone();
        paths.extend(admin_paths.iter().cloned());
        paths.push(common_path);
        paths.push(common_dir.clone());
        paths.extend(config_files.iter().cloned());
        let signature = signature_over_paths(&paths);
        if signature_over_paths(&base_paths) != base_signature || signature_over_paths(&admin_paths) != admin_signature
        {
            return None;
        }
        Some(RootReadIdentity { paths, config_files, signature, common_dir })
    }
}

impl GitService {
    fn resolve_common_dir_pure_fs(&self, cwd: &Path) -> Option<PathBuf> {
        self.root_read_identity(cwd).map(|identity| identity.common_dir)
    }

    fn env_fenced(&self) -> bool {
        let env = self.env_snapshot();
        ["GIT_EXEC_PATH", "LD_PRELOAD", "DYLD_INSERT_LIBRARIES"]
            .iter()
            .any(|name| env.get(name).is_some_and(|value| !value.is_empty()))
    }

    fn executable_signature(&self, cwd: &Path, executable: &Path) -> Option<String> {
        if !native_executable(executable) {
            return None;
        }
        if self.exec_platform() == crate::executable::ExecPlatform::Darwin
            && !crate::executable::verify_apple_signed_git_binary(&executable.to_string_lossy(), self.clock())
        {
            return None;
        }
        let _ = cwd;
        Some(file_signature(executable))
    }

    pub(crate) fn pure_fs_admission_proof(
        &self,
        cwd: &Path,
        cancel: Option<&CancelToken>,
    ) -> Option<VerifiedRepoIdentityProof> {
        if self.env_fenced() {
            return None;
        }
        let identity = self.root_read_identity(cwd)?;
        let (system_config_key, system_config_paths) = self.system_config_paths();
        let config_files: Vec<PathBuf> =
            identity.config_files.iter().chain(system_config_paths.iter()).cloned().collect();
        for file in &config_files {
            if config_file_present_and_unsafe(file) {
                return None;
            }
            if config_has_include(file) {
                return None;
            }
        }
        let executable = self.resolved_git_binary(&cwd.to_string_lossy(), cancel).ok()?;
        let real = normalize_real(Path::new(&executable))?;
        let exec_signature = self.executable_signature(cwd, &real)?;
        let mut paths = identity.paths.clone();
        paths.extend(system_config_paths.iter().cloned());
        paths.push(real.clone());
        let before = signature_over_paths(&paths);
        let after = signature_over_paths(&paths);
        if before != after {
            return None;
        }
        Some(VerifiedRepoIdentityProof {
            common_dir: identity.common_dir,
            identity_paths: identity.paths,
            config_files: identity.config_files,
            system_config_key,
            system_config_paths,
            resolved_executable: real,
            exec_signature,
            paths,
            signature: after,
        })
    }

    fn is_verified_repo_identity_current(&self, cwd: &Path, proof: &VerifiedRepoIdentityProof) -> bool {
        if self.env_fenced() {
            return false;
        }
        let (system_config_key, system_config_paths) = self.system_config_paths();
        if system_config_key != proof.system_config_key || system_config_paths != proof.system_config_paths {
            return false;
        }
        let Some(identity) = self.root_read_identity(cwd) else {
            return false;
        };
        if identity.config_files != proof.config_files || identity.common_dir != proof.common_dir {
            return false;
        }
        let mut paths = identity.paths;
        paths.extend(system_config_paths);
        paths.push(proof.resolved_executable.clone());
        if paths != proof.paths {
            return false;
        }
        if signature_over_paths(&proof.paths) != proof.signature {
            return false;
        }
        self.executable_signature(cwd, &proof.resolved_executable).as_deref() == Some(proof.exec_signature.as_str())
    }

    fn branch_ref_exists_pure_fs(&self, common_dir: &Path, branch: &str) -> Option<bool> {
        if branch.is_empty()
            || branch.contains('\0')
            || branch.contains("..")
            || branch.starts_with('/')
            || branch.ends_with('/')
            || branch.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Some(false);
        }
        if common_dir.join("reftable").is_dir() {
            return None;
        }
        let loose = common_dir.join("refs/heads").join(branch);
        if let Ok(contents) = read_bounded_no_follow(&loose, 512, false) {
            return Some(!contents.trim().is_empty());
        }
        if path_exists(&loose) {
            return Some(false);
        }
        let packed = read_bounded_no_follow(&common_dir.join("packed-refs"), 16 * 1024 * 1024, true).ok()?;
        let suffix = format!(" refs/heads/{branch}");
        Some(packed.lines().any(|line| !line.starts_with('#') && !line.starts_with('^') && line.ends_with(&suffix)))
    }

    #[allow(clippy::too_many_arguments)]
    fn pure_fs_managed_usable(
        &self,
        common_dir: &Path,
        worktree_path: &Path,
        branch: &str,
        worktree_git_dir: &Path,
        ownership_token: &str,
        worktree_device: u64,
        worktree_inode: u64,
    ) -> Option<bool> {
        let admin = normalize_real(worktree_git_dir)?;
        if admin.parent() != Some(common_dir.join("worktrees").as_path()) {
            return Some(false);
        }
        let marker = read_bounded_no_follow(&admin.join(WORKTREE_OWNER_MARKER), 128, false).ok()?;
        if marker.trim() != ownership_token {
            return Some(false);
        }
        let head = read_bounded_no_follow(&admin.join("HEAD"), 4_096, false).ok()?;
        if head.trim() != format!("ref: refs/heads/{branch}") {
            return Some(false);
        }
        let common_pointer = read_bounded_no_follow(&admin.join("commondir"), 4_096, false).ok()?;
        let resolved_common = normalize_real(&resolve_against(&admin, common_pointer.trim()))?;
        if resolved_common != common_dir {
            return Some(false);
        }
        let git_file = read_bounded_no_follow(&admin.join("gitdir"), 4_096, false).ok()?;
        let git_file = git_file.trim();
        if Path::new(git_file).file_name().and_then(|name| name.to_str()) != Some(".git") {
            return Some(false);
        }
        let registered = resolve_against(&admin, git_file);
        if !same_path(registered.parent()?, worktree_path) {
            return Some(false);
        }
        if !self.branch_ref_exists_pure_fs(common_dir, branch)? {
            return Some(false);
        }
        Some(self.checkout_matches(worktree_path, &admin, worktree_device, worktree_inode))
    }
}

fn config_file_present_and_unsafe(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return true;
            }
            if metadata.file_type().is_file() && metadata.len() > 256 * 1024 {
                return true;
            }
            false
        }
        Err(_) => false,
    }
}

impl GitService {
    fn validated_git_dir(&self, repo: &RepositoryPaths, value: &Path) -> Result<PathBuf, GitError> {
        let candidate = absolute(value);
        let root = absolute(&repo.common_dir.join("worktrees"));
        if candidate.parent() != Some(root.as_path())
            || candidate.file_name().and_then(|name| name.to_str()).is_none_or(str::is_empty)
        {
            return Err(GitError::new(GitErrorCode::CommandFailed, "The managed worktree identity is invalid."));
        }
        Ok(candidate)
    }

    fn validated_token(&self, value: &str) -> Result<String, GitError> {
        if !is_worktree_ownership_token(value) {
            return Err(GitError::new(GitErrorCode::CommandFailed, "The managed worktree ownership is invalid."));
        }
        Ok(value.to_owned())
    }

    fn require_repository(&self, cwd: &Path, cancel: Option<&CancelToken>) -> Result<RepositoryPaths, GitError> {
        self.repository_paths(cwd, cancel)?
            .ok_or_else(|| GitError::new(GitErrorCode::NotRepo, "This workspace is not a Git repository."))
    }

    fn repository_head(&self, repo: &RepositoryPaths, cancel: Option<&CancelToken>) -> Result<String, GitError> {
        let head = self.run(
            &repo.cwd,
            &["rev-parse", "--verify", "HEAD"],
            &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
        )?;
        if head.exit_code != 0 {
            return Err(GitError::new(
                GitErrorCode::Unborn,
                "Create the repository's first commit before creating a worktree.",
            ));
        }
        Ok(head.stdout.trim().to_owned())
    }

    /// `worktrees`: every registration, parsed from NUL-separated porcelain.
    pub fn worktrees(&self, cwd: &Path, cancel: Option<&CancelToken>) -> Result<Vec<GitWorktree>, GitError> {
        let repo = self.require_repository(cwd, cancel)?;
        self.stable_read(&repo.common_dir, cancel, || self.inspect_worktrees(&repo, &repo.top_level, cancel))
    }

    fn inspect_worktrees(
        &self,
        repo: &RepositoryPaths,
        current: &Path,
        cancel: Option<&CancelToken>,
    ) -> Result<Vec<GitWorktree>, GitError> {
        let result = self.run(
            &repo.cwd,
            &["worktree", "list", "--porcelain", "-z"],
            &RunOptions { cancel, ..RunOptions::default() },
        )?;
        Ok(parse_git_worktrees(&result.stdout, current))
    }

    fn persist_worktree_ownership(&self, worktree_git_dir: &Path, token: &str) -> Result<(), GitError> {
        let token = self.validated_token(token)?;
        let marker = worktree_git_dir.join(WORKTREE_OWNER_MARKER);
        write_new_private(&marker, &format!("{token}\n")).map_err(|error| {
            GitError::new(
                GitErrorCode::CommandFailed,
                format!("Aiden could not record the managed worktree ownership: {error}"),
            )
        })?;
        if let Ok(directory) = std::fs::File::open(worktree_git_dir) {
            let _ignored = directory.sync_all();
        }
        Ok(())
    }

    fn inspect_new_worktree(
        &self,
        repo: &RepositoryPaths,
        worktree_path: &Path,
        branch: &str,
        expected_head: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<(GitWorktree, PathBuf), GitError> {
        let failure = |detail: &str| GitError::new(GitErrorCode::CommandFailed, detail.to_owned());
        let canonical =
            std::fs::canonicalize(worktree_path).map_err(|_| failure("The managed worktree checkout is missing."))?;
        let dot_git = canonical.join(".git");
        let metadata =
            std::fs::symlink_metadata(&dot_git).map_err(|_| failure("The managed worktree checkout is invalid."))?;
        if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
            return Err(failure("The managed worktree checkout is invalid."));
        }
        let raw = read_bounded_no_follow(&dot_git, 4_096, false)
            .map_err(|_| failure("The managed worktree checkout is invalid."))?;
        let Some(target) = raw.trim().strip_prefix("gitdir: ") else {
            return Err(failure("The managed worktree checkout is invalid."));
        };
        let git_dir_raw = resolve_against(&canonical, target.trim());
        let worktree_git_dir =
            std::fs::canonicalize(&git_dir_raw).map_err(|_| failure("The managed worktree identity is invalid."))?;
        let worktree_git_dir = self.validated_git_dir(repo, &worktree_git_dir)?;
        let backlink = read_bounded_no_follow(&worktree_git_dir.join("gitdir"), 4_096, false)
            .map_err(|_| failure("The managed worktree identity is invalid."))?;
        let head = read_bounded_no_follow(&worktree_git_dir.join("HEAD"), 4_096, false)
            .map_err(|_| failure("The managed worktree identity is invalid."))?;
        let commondir = read_bounded_no_follow(&worktree_git_dir.join("commondir"), 4_096, false)
            .map_err(|_| failure("The managed worktree identity is invalid."))?;
        let backlink_path = resolve_against(&worktree_git_dir, backlink.trim());
        let commondir_path = resolve_against(&worktree_git_dir, commondir.trim());
        let resolved_backlink =
            std::fs::canonicalize(&backlink_path).map_err(|_| failure("The managed worktree identity is invalid."))?;
        let resolved_commondir =
            std::fs::canonicalize(&commondir_path).map_err(|_| failure("The managed worktree identity is invalid."))?;
        if resolved_backlink != canonical.join(".git") {
            return Err(failure("The managed worktree identity is invalid."));
        }
        if resolved_commondir != std::fs::canonicalize(&repo.common_dir).unwrap_or_else(|_| repo.common_dir.clone()) {
            return Err(failure("The managed worktree identity is invalid."));
        }
        if head.trim() != format!("ref: refs/heads/{branch}") {
            return Err(failure("The managed worktree changed branches while it was created."));
        }
        let registered = self.inspect_worktrees(repo, &repo.top_level, cancel)?;
        let Some(entry) = registered.iter().find(|entry| same_path(&entry.path, &canonical)).cloned() else {
            return Err(failure("The managed worktree was not registered."));
        };
        if entry.head != expected_head || entry.branch.as_deref() != Some(branch) {
            return Err(failure("The managed worktree changed identity while it was created."));
        }
        Ok((entry, worktree_git_dir))
    }

    /// `createWorktree`: a managed checkout on a new branch at a captured commit.
    pub fn create_managed_worktree(
        &self,
        cwd: &Path,
        root: &Path,
        branch: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<GitCreatedWorktree, GitError> {
        if !is_valid_branch_name(branch) {
            return Err(GitError::new(GitErrorCode::InvalidRef, "Enter a valid Git branch name."));
        }
        let repo = self.require_repository(cwd, cancel)?;
        let owner = self;
        self.enqueue_mutation(&repo.common_dir, || {
            let created_from_head = owner.repository_head(&repo, cancel)?;
            let exists = owner.run(
                &repo.cwd,
                &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")],
                &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
            )?;
            if exists.exit_code == 0 {
                return Err(GitError::new(GitErrorCode::InvalidRef, format!("Branch “{branch}” already exists.")));
            }
            // Refused here, before anything is created, rather than by a full disk halfway.
            let checkout_bytes = owner.managed_worktree_checkout_bytes(&repo.top_level, &created_from_head, cancel)?;
            check_worktree_allocation(root, &repo.common_dir, checkout_bytes)?;
            let repository_name = repo
                .top_level
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .map(|name| {
                    name.chars().map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') { ch } else { '-' }).collect::<String>()
                })
                .filter(|name: &String| !name.is_empty())
                .unwrap_or_else(|| "repository".to_owned());
            let branch_slug = branch
                .chars()
                .map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') { ch } else { '-' })
                .collect::<String>()
                .trim_matches('-')
                .to_owned();
            let branch_slug = if branch_slug.is_empty() { "branch".to_owned() } else { branch_slug };
            create_private_directory(root)
                .map_err(|error| GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not create the worktree root: {error}")))?;
            let managed_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
            let hash = hex_digest(&Sha256::digest(repo.common_dir.to_string_lossy().as_bytes()));
            let repository_root = managed_root.join(format!("{repository_name}-{}", &hash[..12]));
            create_private_directory(&repository_root)
                .map_err(|error| GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not create the worktree folder: {error}")))?;
            let token = random_ownership_token(owner.clock());
            let worktree_path = repository_root.join(format!("{branch_slug}-{}", &token[..8]));
            let mut created_by_command = false;
            let mut identity: Option<WorktreeRollbackIdentity> = None;
            let outcome = (|| -> Result<GitCreatedWorktree, GitError> {
                let path_arg = worktree_path.to_string_lossy().into_owned();
                let config = [("core.hooksPath".to_owned(), "/dev/null".to_owned())];
                let added = owner.run(
                    &repo.cwd,
                    &["worktree", "add", "-b", branch, "--", &path_arg, &created_from_head],
                    &RunOptions { mutation: true, cancel, extra_config: &config, ..RunOptions::default() },
                )?;
                if added.exit_code != 0 {
                    return Err(GitError::new(GitErrorCode::CommandFailed, added.stderr));
                }
                created_by_command = true;
                let (entry, worktree_git_dir) =
                    owner.inspect_new_worktree(&repo, &worktree_path, branch, &created_from_head, cancel)?;
                let identity_dir = directory_identity(&entry.path).ok_or_else(|| {
                    GitError::new(GitErrorCode::CommandFailed, "The managed worktree checkout identity could not be verified.")
                })?;
                owner.persist_worktree_ownership(&worktree_git_dir, &token)?;
                identity = Some(WorktreeRollbackIdentity {
                    worktree_git_dir: worktree_git_dir.clone(),
                    ownership_token: token.clone(),
                    worktree_device: identity_dir.device,
                    worktree_inode: identity_dir.inode,
                });
                let relative = repo.cwd.strip_prefix(&repo.top_level).unwrap_or(Path::new("")).to_path_buf();
                // `path.join`: joining nothing adds no slash, which would make it another folder by its text.
                let workspace_path: PathBuf = entry.path.join(relative).components().collect();
                if !workspace_path.is_dir() {
                    return Err(GitError::new(
                        GitErrorCode::CommandFailed,
                        "The workspace subfolder is not present in HEAD, so Aiden did not widen access to the repository root.",
                    ));
                }
                Ok(GitCreatedWorktree {
                    path: entry.path,
                    head: entry.head,
                    branch: branch.to_owned(),
                    current: true,
                    workspace_path,
                    repository_path: repo.top_level.clone(),
                    worktree_git_dir,
                    ownership_token: token,
                    worktree_device: identity_dir.device,
                    worktree_inode: identity_dir.inode,
                    created_from_head: created_from_head.clone(),
                })
            })();
            match outcome {
                Ok(created) => Ok(created),
                Err(error) => {
                    let rollback_error = owner.rollback_created_worktree(
                        &repo,
                        &worktree_path,
                        branch,
                        &created_from_head,
                        created_by_command,
                        identity.as_ref(),
                        cancel,
                    );
                    match rollback_error {
                        None => Err(error),
                        Some(rollback) => Err(GitError::new(
                            GitErrorCode::CommandFailed,
                            format!(
                                "Git worktree creation failed, and Aiden could not fully roll it back. Inspect `git worktree list` before retrying. {rollback}"
                            ),
                        )),
                    }
                }
            }
        })
    }

    /// `rollbackWorktree`: undo one attempt, preserving anything it cannot prove.
    pub fn rollback_managed_worktree(
        &self,
        cwd: &Path,
        created: &GitCreatedWorktree,
        cancel: Option<&CancelToken>,
    ) -> Result<(), GitError> {
        let repo = self.require_repository(cwd, cancel)?;
        let identity = WorktreeRollbackIdentity {
            worktree_git_dir: created.worktree_git_dir.clone(),
            ownership_token: created.ownership_token.clone(),
            worktree_device: created.worktree_device,
            worktree_inode: created.worktree_inode,
        };
        self.enqueue_mutation(&repo.common_dir, || {
            match self.rollback_created_worktree(
                &repo,
                &created.path,
                &created.branch,
                &created.created_from_head,
                true,
                Some(&identity),
                cancel,
            ) {
                None => Ok(()),
                Some(error) => Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    format!("Aiden could not fully roll back the managed worktree. {error}"),
                )),
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn rollback_created_worktree(
        &self,
        repo: &RepositoryPaths,
        worktree_path: &Path,
        branch: &str,
        created_from_head: &str,
        created_by_command: bool,
        identity: Option<&WorktreeRollbackIdentity>,
        cancel: Option<&CancelToken>,
    ) -> Option<String> {
        let worktrees = match self.inspect_worktrees(repo, &repo.cwd, cancel) {
            Ok(worktrees) => worktrees,
            Err(error) => return Some(error.message),
        };
        let registration = worktrees
            .iter()
            .find(|entry| entry.branch.as_deref() == Some(branch) && same_path(&entry.path, worktree_path))
            .cloned();
        let Some(_registration) = registration else {
            if created_by_command
                && let Err(error) = self.delete_branch_ref_if_matches(repo, branch, created_from_head, cancel)
            {
                return Some(error.message);
            }
            return None;
        };
        let Some(identity) = identity else {
            return Some(
                "The partially created worktree has no stable ownership identity and was preserved.".to_owned(),
            );
        };
        let registered = match self.managed_worktree_registration(
            repo,
            &worktrees,
            worktree_path,
            branch,
            Some(&identity.worktree_git_dir),
            Some(&identity.ownership_token),
        ) {
            Ok(registered) => registered,
            Err(error) => return Some(error.message),
        };
        let Some(registered) = registered else {
            return Some("The partially created worktree changed ownership before rollback.".to_owned());
        };
        if registered.branch.as_deref() != Some(branch) || !same_path(&registered.path, worktree_path) {
            return Some("The partially created worktree changed ownership before rollback.".to_owned());
        }
        if registered.head != created_from_head {
            return Some("The partially created worktree changed identity before rollback.".to_owned());
        }
        if !self.checkout_matches(
            worktree_path,
            &identity.worktree_git_dir,
            identity.worktree_device,
            identity.worktree_inode,
        ) {
            return Some("The partially created worktree checkout identity could not be verified.".to_owned());
        }
        let status = match self.run(worktree_path, MANAGED_STATUS_ARGS, &RunOptions { cancel, ..RunOptions::default() })
        {
            Ok(status) => status,
            Err(error) => return Some(error.message),
        };
        let parsed = parse_git_status(&status.stdout);
        if parsed.uncommitted > 0 || parsed.ignored > 0 {
            return Some(
                "The partially created worktree contains uncommitted, untracked, or ignored files and was preserved for inspection."
                    .to_owned(),
            );
        }
        if !self.checkout_matches(
            worktree_path,
            &identity.worktree_git_dir,
            identity.worktree_device,
            identity.worktree_inode,
        ) {
            return Some("The partially created worktree changed identity at the rollback boundary.".to_owned());
        }
        let journal = match self.quarantine_and_remove_worktree(
            repo,
            worktree_path,
            &identity.worktree_git_dir,
            &identity.ownership_token,
            branch,
            created_from_head,
            None,
            None,
            cancel,
            &mut || {},
        ) {
            Ok(Some(journal)) => journal,
            Ok(None) => return Some("The managed worktree deletion journal could not be verified.".to_owned()),
            Err(error) => return Some(error.message),
        };
        let remaining = match self.inspect_worktrees(repo, &repo.cwd, cancel) {
            Ok(remaining) => remaining,
            Err(error) => return Some(error.message),
        };
        let registration_remains = remaining
            .iter()
            .any(|entry| entry.branch.as_deref() == Some(branch) && same_path(&entry.path, worktree_path));
        let branch_in_use = remaining.iter().any(|entry| entry.branch.as_deref() == Some(branch));
        if registration_remains || branch_in_use {
            return Some("The partially created worktree remained registered after rollback.".to_owned());
        }
        if let Err(error) = self.delete_branch_ref_if_matches(repo, branch, created_from_head, cancel) {
            return Some(error.message);
        }
        if let Err(error) = self.clear_journal(&journal) {
            return Some(error.message);
        }
        None
    }

    /// `managedWorktreeRegistration`: the Git registration proven by Aiden's ownership marker.
    #[allow(clippy::too_many_arguments)]
    pub fn managed_worktree_registration(
        &self,
        repo: &RepositoryPaths,
        worktrees: &[GitWorktree],
        worktree_path: &Path,
        branch: &str,
        worktree_git_dir: Option<&Path>,
        ownership_token: Option<&str>,
    ) -> Result<Option<GitWorktree>, GitError> {
        if worktree_git_dir.is_some() || ownership_token.is_some() {
            let (Some(worktree_git_dir), Some(ownership_token)) = (worktree_git_dir, ownership_token) else {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "The managed worktree ownership could not be verified.",
                ));
            };
            let candidate = self.validated_git_dir(repo, worktree_git_dir)?;
            let expected = self.validated_token(ownership_token)?;
            let directory = directory_identity(&candidate);
            let Some(_) = directory else {
                return Ok(None);
            };
            let git_marker = read_bounded_no_follow(&candidate.join("gitdir"), 4_096, false);
            let owner_marker = read_bounded_no_follow(&candidate.join(WORKTREE_OWNER_MARKER), 128, false);
            let (Ok(git_contents), Ok(actual)) = (git_marker, owner_marker) else {
                return Ok(None);
            };
            if actual.trim() != expected {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "The managed worktree ownership could not be verified.",
                ));
            }
            let git_file = git_contents.trim();
            if Path::new(git_file).file_name().and_then(|name| name.to_str()) != Some(".git") {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "The managed worktree identity could not be verified.",
                ));
            }
            let absolute_git_file = resolve_against(&candidate, git_file);
            let registered_path = absolute_git_file.parent().unwrap_or_else(|| Path::new("/"));
            return Ok(worktrees.iter().find(|entry| same_path(&entry.path, registered_path)).cloned());
        }
        if let Some(found) = worktrees
            .iter()
            .find(|entry| same_path(&entry.path, worktree_path) || entry.branch.as_deref() == Some(branch))
            .cloned()
        {
            return Ok(Some(found));
        }
        Ok(worktrees.iter().find(|entry| !entry.bare && !same_path(&entry.path, &repo.top_level)).cloned())
    }

    fn worktree_admin_registration_exists(
        &self,
        repo: &RepositoryPaths,
        worktrees: &[GitWorktree],
        worktree_git_dir: &Path,
    ) -> Result<bool, GitError> {
        let candidate = self.validated_git_dir(repo, worktree_git_dir)?;
        if directory_identity(&candidate).is_none() {
            return Ok(false);
        }
        let Ok(git_contents) = read_bounded_no_follow(&candidate.join("gitdir"), 4_096, false) else {
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                "The managed worktree administrative identity could not be verified.",
            ));
        };
        let git_file = git_contents.trim();
        if Path::new(git_file).file_name().and_then(|name| name.to_str()) != Some(".git") {
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                "The managed worktree administrative identity could not be verified.",
            ));
        }
        let registered = resolve_against(&candidate, git_file);
        let registered_path = registered.parent().unwrap_or_else(|| Path::new("/"));
        Ok(worktrees.iter().any(|entry| same_path(&entry.path, registered_path)))
    }

    /// `managedWorktreeRegistered`.
    pub fn managed_worktree_registered(
        &self,
        cwd: &Path,
        worktree_path: &Path,
        branch: &str,
        worktree_git_dir: Option<&Path>,
        ownership_token: Option<&str>,
        cancel: Option<&CancelToken>,
    ) -> Result<bool, GitError> {
        let repo = self.require_repository(cwd, cancel)?;
        self.stable_read(&repo.common_dir, cancel, || {
            let worktrees = self.inspect_worktrees(&repo, &repo.cwd, cancel)?;
            let registered = self.managed_worktree_registration(
                &repo,
                &worktrees,
                worktree_path,
                branch,
                worktree_git_dir,
                ownership_token,
            );
            let registered = match registered {
                Ok(registered) => registered,
                Err(_) => {
                    let still_registered = worktrees
                        .iter()
                        .any(|entry| same_path(&entry.path, worktree_path) || entry.branch.as_deref() == Some(branch));
                    if still_registered {
                        return Err(GitError::new(
                            GitErrorCode::CommandFailed,
                            "The managed worktree remains registered, but Aiden ownership could not be verified.",
                        ));
                    }
                    return Ok(false);
                }
            };
            if registered.is_some() {
                return Ok(true);
            }
            if let (Some(git_dir), Some(_)) = (worktree_git_dir, ownership_token)
                && (self.worktree_admin_registration_exists(&repo, &worktrees, git_dir)?
                    || worktrees
                        .iter()
                        .any(|entry| same_path(&entry.path, worktree_path) || entry.branch.as_deref() == Some(branch)))
            {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "The managed worktree remains registered, but Aiden ownership could not be verified.",
                ));
            }
            Ok(false)
        })
    }

    fn checkout_git_dir(&self, worktree_path: &Path, device: u64, inode: u64) -> Option<PathBuf> {
        let checkout = directory_identity(worktree_path)?;
        if checkout.device != device || checkout.inode != inode {
            return None;
        }
        let dot_git = worktree_path.join(".git");
        let metadata = std::fs::symlink_metadata(&dot_git).ok()?;
        if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
            return None;
        }
        let contents = read_bounded_no_follow(&dot_git, 4_096, false).ok()?;
        let target = contents.trim().strip_prefix("gitdir: ")?;
        Some(resolve_against(worktree_path, target.trim()))
    }

    fn checkout_matches(&self, worktree_path: &Path, git_dir: &Path, device: u64, inode: u64) -> bool {
        let Some(checkout_git_dir) = self.checkout_git_dir(worktree_path, device, inode) else {
            return false;
        };
        if !same_path(&checkout_git_dir, git_dir) {
            return false;
        }
        match (std::fs::canonicalize(&checkout_git_dir), std::fs::canonicalize(git_dir)) {
            (Ok(left), Ok(right)) => left == right,
            _ => false,
        }
    }

    fn checkout_root_matches(&self, worktree_path: &Path, device: u64, inode: u64) -> bool {
        directory_identity(worktree_path).is_some_and(|identity| identity.device == device && identity.inode == inode)
    }

    /// `managedWorktreeUsable`: stricter than deletion recovery; a moved checkout or branch drift
    /// never inherits a persisted workspace's authority.
    #[allow(clippy::too_many_arguments)]
    pub fn managed_worktree_usable(
        &self,
        cwd: &Path,
        worktree_path: &Path,
        branch: &str,
        worktree_git_dir: Option<&Path>,
        ownership_token: Option<&str>,
        worktree_device: Option<u64>,
        worktree_inode: Option<u64>,
        cancel: Option<&CancelToken>,
    ) -> Result<bool, GitError> {
        let (Some(git_dir), Some(token), Some(device), Some(inode)) =
            (worktree_git_dir, ownership_token, worktree_device, worktree_inode)
        else {
            return Ok(false);
        };
        if !is_worktree_ownership_token(token) {
            return Ok(false);
        }
        let canonical = std::fs::canonicalize(cwd).ok();
        if let Some(canonical) = &canonical {
            let proof =
                self.verified_repo_identities.lock().unwrap_or_else(|error| error.into_inner()).get(canonical).cloned();
            if let Some(proof) = proof
                && self.is_verified_repo_identity_current(canonical, &proof)
                && let Some(common) = self.resolve_common_dir_pure_fs(canonical)
                && common == proof.common_dir
                && let Some(direct) =
                    self.pure_fs_managed_usable(&common, worktree_path, branch, git_dir, token, device, inode)
            {
                if !direct {
                    return Ok(false);
                }
                if self.is_verified_repo_identity_current(canonical, &proof) {
                    return Ok(true);
                }
            }
        }
        let repo = self.require_repository(cwd, cancel)?;
        let admitted = self.stable_read(&repo.common_dir, cancel, || {
            let worktrees = self.inspect_worktrees(&repo, &repo.cwd, cancel)?;
            let registered = match self.managed_worktree_registration(
                &repo,
                &worktrees,
                worktree_path,
                branch,
                Some(git_dir),
                Some(token),
            ) {
                Ok(registered) => registered,
                Err(error) if error.is_aborted() => return Err(error),
                Err(_) => return Ok(false),
            };
            let Some(registered) = registered else {
                return Ok(false);
            };
            if !same_path(&registered.path, worktree_path) || registered.branch.as_deref() != Some(branch) {
                return Ok(false);
            }
            Ok(self.checkout_matches(worktree_path, git_dir, device, inode))
        });
        if let Some(canonical) = &canonical {
            let mut proofs = self.verified_repo_identities.lock().unwrap_or_else(|error| error.into_inner());
            proofs.remove(canonical);
            let root_level = repo.cwd == repo.top_level;
            if root_level
                && admitted.as_ref().is_ok_and(|value| *value)
                && let Some(proof) = self.pure_fs_admission_proof(canonical, cancel)
            {
                proofs.insert(canonical.clone(), proof);
                if proofs.len() > 64
                    && let Some(first) = proofs.keys().next().cloned()
                {
                    proofs.remove(&first);
                }
            }
        }
        admitted
    }

    /// `managedWorktreeDeletionPending`.
    pub fn managed_worktree_deletion_pending(
        &self,
        worktree_path: &Path,
        worktree_git_dir: &Path,
        ownership_token: &str,
    ) -> Result<bool, GitError> {
        let token = self.validated_token(ownership_token)?;
        let removal = RemovalPaths::for_worktree(worktree_path, worktree_git_dir, &token);
        let Some(journal) = self.read_journal(&removal.journal)? else {
            return Ok(false);
        };
        self.assert_journal_matches(&removal, &journal, worktree_path, worktree_git_dir, &token)?;
        Ok(true)
    }

    fn assert_journal_matches(
        &self,
        removal: &RemovalPaths,
        journal: &WorktreeRemovalJournal,
        worktree_path: &Path,
        worktree_git_dir: &Path,
        token: &str,
    ) -> Result<(), GitError> {
        let mismatch = || {
            GitError::new(
                GitErrorCode::CommandFailed,
                "The managed worktree deletion journal does not match this workspace.",
            )
        };
        if !same_path(&journal.checkout_path, worktree_path)
            || !same_path(&journal.checkout_authorization, &removal.checkout_authorization)
            || !same_path(&journal.checkout_quarantine, &removal.checkout)
            || !same_path(&journal.git_dir, worktree_git_dir)
            || !same_path(&journal.git_dir_authorization, &removal.git_dir_authorization)
            || !same_path(&journal.git_dir_quarantine, &removal.git_dir)
            || journal.ownership_token != token
        {
            return Err(mismatch());
        }
        Ok(())
    }

    fn read_journal(&self, journal_path: &Path) -> Result<Option<WorktreeRemovalJournal>, GitError> {
        let invalid = || {
            GitError::new(GitErrorCode::CommandFailed, "The managed worktree deletion journal could not be verified.")
        };
        let metadata = match std::fs::symlink_metadata(journal_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(invalid()),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                return Err(invalid());
            }
        }
        if !metadata.file_type().is_file()
            || metadata.file_type().is_symlink()
            || metadata.len() == 0
            || metadata.len() > 64 * 1024
        {
            return Err(invalid());
        }
        let contents = std::fs::read_to_string(journal_path).map_err(|_| invalid())?;
        let value: serde_json::Value = serde_json::from_str(&contents).map_err(|_| invalid())?;
        let journal: WorktreeRemovalJournal = serde_json::from_value(value).map_err(|_| invalid())?;
        let snapshot_consistent = journal.snapshot_id.is_some() == journal.snapshot_ref.is_some()
            && journal.snapshot_id.is_some() == journal.snapshot_commit.is_some()
            && journal.snapshot_id.is_some() == journal.snapshot_tree.is_some();
        let lifecycle_valid = match journal.version {
            3 => true,
            4 => {
                snapshot_consistent
                    && matches!(journal.deletion_mode.as_deref(), Some("safe" | "force"))
                    && journal.provisioned_ignored.as_ref().is_none_or(|entries| {
                        entries.len() <= MAX_MANAGED_ENTRIES
                            && entries
                                .iter()
                                .all(|entry| normalized_relative_worktree_path(entry).as_deref() == Some(entry))
                    })
                    && journal.snapshot_id.as_deref().is_none_or(|id| {
                        is_snapshot_id(id)
                            && journal.snapshot_ref.as_deref() == Some(managed_worktree_snapshot_ref(id).as_str())
                            && journal.snapshot_commit.as_deref().is_some_and(is_git_object_id)
                            && journal.snapshot_tree.as_deref().is_some_and(is_git_object_id)
                    })
            }
            _ => false,
        };
        if !(3..=4).contains(&journal.version)
            || !lifecycle_valid
            || !JOURNAL_PHASES.contains(&journal.phase.as_str())
            || !is_worktree_ownership_token(&journal.ownership_token)
            || !journal.checkout_path.is_absolute()
            || !journal.checkout_authorization.is_absolute()
            || !journal.checkout_quarantine.is_absolute()
            || !journal.git_dir.is_absolute()
            || !journal.git_dir_authorization.is_absolute()
            || !journal.git_dir_quarantine.is_absolute()
            || !journal.repository_path.is_absolute()
            || journal.admin_manifest_digest.as_deref().is_some_and(|digest| !is_hex_digest(digest))
            || journal.checkout_manifest_digest.as_deref().is_some_and(|digest| !is_hex_digest(digest))
        {
            return Err(invalid());
        }
        Ok(Some(journal))
    }

    fn persist_journal(&self, journal_path: &Path, journal: &WorktreeRemovalJournal) -> Result<(), GitError> {
        let contents = serde_json::to_string(journal).map_err(|error| {
            GitError::new(
                GitErrorCode::CommandFailed,
                format!("Aiden could not serialize the deletion journal: {error}"),
            )
        })?;
        match write_new_private(journal_path, &format!("{contents}\n")) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let existing = self.read_journal(journal_path)?;
                if existing.as_ref() != Some(journal) {
                    return Err(GitError::new(
                        GitErrorCode::CommandFailed,
                        "The managed worktree deletion journal could not be verified.",
                    ));
                }
            }
            Err(error) => {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    format!("Aiden could not write the deletion journal: {error}"),
                ));
            }
        }
        if let Some(parent) = journal_path.parent() {
            sync_directory(parent).map_err(|error| {
                GitError::new(
                    GitErrorCode::CommandFailed,
                    format!("Aiden could not persist the deletion journal: {error}"),
                )
            })?;
        }
        Ok(())
    }

    fn replace_journal(
        &self,
        journal_path: &Path,
        expected: &WorktreeRemovalJournal,
        phase: &str,
        updates: Option<(&str, Option<&str>)>,
    ) -> Result<WorktreeRemovalJournal, GitError> {
        let current = self.read_journal(journal_path)?;
        if current.as_ref() != Some(expected) {
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                "The managed worktree deletion journal could not be verified.",
            ));
        }
        if !expected.phase_allowed(phase) {
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                "The managed worktree deletion journal cannot move to that phase.",
            ));
        }
        let mut next = expected.clone();
        next.phase = phase.to_owned();
        if let Some((which, digest)) = updates {
            match which {
                "checkout" => next.checkout_manifest_digest = digest.map(str::to_owned),
                "admin" => next.admin_manifest_digest = digest.map(str::to_owned),
                _ => {}
            }
        }
        let contents = serde_json::to_string(&next).map_err(|error| {
            GitError::new(
                GitErrorCode::CommandFailed,
                format!("Aiden could not serialize the deletion journal: {error}"),
            )
        })?;
        let temporary =
            PathBuf::from(format!("{}.tmp-{}", journal_path.display(), random_ownership_token(self.clock())));
        write_new_private(&temporary, &format!("{contents}\n")).map_err(|error| {
            GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not write the deletion journal: {error}"))
        })?;
        std::fs::rename(&temporary, journal_path).map_err(|error| {
            let _ignored = std::fs::remove_file(&temporary);
            GitError::new(GitErrorCode::CommandFailed, format!("Aiden could not update the deletion journal: {error}"))
        })?;
        if let Some(parent) = journal_path.parent() {
            let _ignored = sync_directory(parent);
        }
        Ok(next)
    }

    fn clear_journal(&self, journal: &WorktreeRemovalJournal) -> Result<(), GitError> {
        let removal = RemovalPaths::for_worktree(&journal.checkout_path, &journal.git_dir, &journal.ownership_token);
        if let Some(persisted) = self.read_journal(&removal.journal)? {
            if &persisted != journal {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "The managed worktree deletion journal could not be verified.",
                ));
            }
            std::fs::remove_file(&removal.journal).map_err(|error| {
                GitError::new(
                    GitErrorCode::CommandFailed,
                    format!("Aiden could not clear the deletion journal: {error}"),
                )
            })?;
        }
        if let Some(parent) = removal.journal.parent() {
            let _ignored = sync_directory(parent);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn authorize_checkout_digest(
        &self,
        journal_path: &Path,
        journal: &WorktreeRemovalJournal,
        policy: &DeletionPolicy,
        request_path: &Path,
        device: u64,
        inode: u64,
        path: &Path,
        digest: &str,
    ) -> Result<(), ManagedRemoverError> {
        let Some(identity) = directory_identity(path) else {
            return Err(ManagedRemoverError::new(RemoverFailure::IdentityChanged));
        };
        let token = token_from_target(request_path);
        let same_removal =
            token.is_some() && token_from_target(path) == token && path.parent() == request_path.parent();
        if identity.device != device || identity.inode != inode || !same_removal {
            return Err(ManagedRemoverError::new(RemoverFailure::IdentityChanged));
        }
        // TS `authorize(scannedPath, manifestDigest)`: Git status of the tree the remover scanned,
        // against the quarantined administrative record, must still allow deletion. The digest
        // is the remover's own (the helper wrote its manifest before asking); it is journaled
        // as given, never recomputed with another algorithm.
        let admin_dir = [&journal.git_dir_quarantine, &journal.git_dir_authorization, &journal.git_dir]
            .into_iter()
            .find(|candidate| path_exists(candidate));
        let Some(admin_dir) = admin_dir else {
            return Err(ManagedRemoverError::with_message(
                RemoverFailure::MutationDetected,
                "The managed worktree changed after its deletion scan and was preserved for review.",
            ));
        };
        let blocked = self
            .managed_worktree_deletion_blocked(policy, admin_dir, path, None)
            .map_err(|error| ManagedRemoverError::with_message(RemoverFailure::IoFailed, error.message))?;
        if blocked.is_some() {
            return Err(ManagedRemoverError::with_message(
                RemoverFailure::MutationDetected,
                "The managed worktree changed after its deletion scan and was preserved for review.",
            ));
        }
        // The durable snapshot tree is the archival-capture boundary: recompute the captured
        // checkout and require equality so content changed after the snapshot can never be
        // silently discarded.
        if policy.mode == ManagedDeletionMode::Safe
            && let Some(snapshot_tree) = policy.snapshot_tree.as_deref()
        {
            // The snapshot ref keeps the captured commit reachable for manual recovery; a
            // removed or moved anchor must fail closed before the checkout is removed.
            let anchor = self
                .managed_worktree_snapshot_anchor_tree(
                    &journal.repository_path,
                    policy.snapshot_id.as_deref().unwrap_or_default(),
                    policy.snapshot_commit.as_deref(),
                )
                .map_err(|error| ManagedRemoverError::with_message(RemoverFailure::IoFailed, error.message))?;
            if anchor.as_deref() != Some(snapshot_tree) {
                return Err(ManagedRemoverError::with_message(
                    RemoverFailure::MutationDetected,
                    "The managed worktree's snapshot anchor no longer describes its captured tree. It was preserved for review.",
                ));
            }
            let index = self.temporary_index_path();
            let current_tree =
                self.capture_worktree_tree_oid(&journal.repository_path, Some(admin_dir), Some(path), &index, None);
            drop(std::fs::remove_file(&index));
            let current_tree = current_tree
                .map_err(|error| ManagedRemoverError::with_message(RemoverFailure::IoFailed, error.message))?;
            if current_tree != snapshot_tree {
                return Err(ManagedRemoverError::with_message(
                    RemoverFailure::MutationDetected,
                    "The managed worktree changed after its snapshot was captured and was preserved for review.",
                ));
            }
        }
        self.replace_journal(journal_path, journal, "checkout_cleanup_started", Some(("checkout", Some(digest))))
            .map_err(|error| ManagedRemoverError::with_message(RemoverFailure::IoFailed, error.message))?;
        Ok(())
    }

    fn authorize_admin_digest(
        &self,
        journal_path: &Path,
        journal: &WorktreeRemovalJournal,
        device: u64,
        inode: u64,
        path: &Path,
        digest: &str,
    ) -> Result<(), ManagedRemoverError> {
        let Some(identity) = directory_identity(path) else {
            return Err(ManagedRemoverError::new(RemoverFailure::IdentityChanged));
        };
        if identity.device != device || identity.inode != inode {
            return Err(ManagedRemoverError::new(RemoverFailure::IdentityChanged));
        }
        // TS `worktreeAdminIdentity(scannedPath, …)`: the scanned record still carries this
        // deletion's ownership token. The remover's digest is journaled as given.
        let owned = token_from_target(path).is_some_and(|token| {
            read_bounded_no_follow(&path.join(WORKTREE_OWNER_MARKER), 128, false)
                .is_ok_and(|marker| marker.trim() == token)
        });
        if !owned {
            return Err(ManagedRemoverError::with_message(
                RemoverFailure::IdentityChanged,
                "The managed worktree administrative identity changed during deletion.",
            ));
        }
        self.replace_journal(journal_path, journal, "admin_cleanup_started", Some(("admin", Some(digest))))
            .map_err(|error| ManagedRemoverError::with_message(RemoverFailure::IoFailed, error.message))?;
        Ok(())
    }

    fn finalize_missing_removal_root(
        &self,
        target: &Path,
        manifest_digest: Option<&str>,
        journal_path: &Path,
        journal: &WorktreeRemovalJournal,
        checkout: bool,
    ) -> Result<(), GitError> {
        let finalizer = Arc::clone(&self.worktree_manifest_finalizer);
        let outcome = (|| -> Result<(), ManagedRemoverError> {
            match manifest_digest {
                None => {
                    if (self.worktree_manifest_inspector)(target)? {
                        return Err(ManagedRemoverError::with_message(
                            RemoverFailure::MutationDetected,
                            "An unjournaled managed worktree removal manifest was preserved for review.",
                        ));
                    }
                    Ok(())
                }
                Some(digest) => finalizer(target, digest),
            }
        })();
        match outcome {
            Ok(()) => Ok(()),
            Err(error) => {
                if error.failure == RemoverFailure::MutationDetected {
                    drop(self.replace_journal(journal_path, journal, "needs_review", None));
                    return Err(GitError::new(GitErrorCode::CommandFailed, error.message));
                }
                let _ = checkout;
                Err(GitError::new(GitErrorCode::CommandFailed, error.message))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn remove_root_with_remover(
        &self,
        journal_path: &Path,
        journal: &WorktreeRemovalJournal,
        policy: &DeletionPolicy,
        target: &Path,
        device: u64,
        inode: u64,
        admin_stage: bool,
    ) -> Result<(), GitError> {
        let remover = Arc::clone(&self.worktree_directory_remover);
        let manifest_path = manifest_for(target);
        let callback = |path: &Path, digest: &str| {
            if admin_stage {
                self.authorize_admin_digest(journal_path, journal, device, inode, path, digest)
            } else {
                self.authorize_checkout_digest(journal_path, journal, policy, target, device, inode, path, digest)
            }
        };
        let authorize_fn: &dyn Fn(&Path, &str) -> Result<(), ManagedRemoverError> = &callback;
        let digest = if admin_stage {
            journal.admin_manifest_digest.as_deref()
        } else {
            journal.checkout_manifest_digest.as_deref()
        };
        let request = RemovalRequest {
            path: target,
            manifest_path: &manifest_path,
            expected_device: device,
            expected_inode: inode,
            authorize: Some(authorize_fn),
            authorized_manifest_digest: digest,
        };
        match remover(&request) {
            Ok(()) => Ok(()),
            Err(error) => {
                if matches!(error.failure, RemoverFailure::MutationDetected | RemoverFailure::IdentityChanged) {
                    drop(self.replace_journal(journal_path, journal, "needs_review", None));
                    // The authorization boundary may explain itself (a drifted snapshot); otherwise
                    // keep the remover failure's TS text.
                    let detail = if error.message.contains("preserved") {
                        error.message.as_str()
                    } else if error.failure == RemoverFailure::MutationDetected {
                        "The managed worktree changed after its deletion scan and was preserved for review."
                    } else {
                        "The managed worktree changed identity at the deletion boundary and was preserved for review."
                    };
                    return Err(GitError::new(GitErrorCode::CommandFailed, detail));
                }
                Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "Aiden could not safely remove the managed worktree. It remains quarantined for retry.",
                ))
            }
        }
    }

    /// Expand ignored status records to file granularity, because `--ignored=matching` collapses an
    /// ignored directory to its `dir/` record while the allowlist names files
    /// (`expandIgnoredStatusPaths`).
    fn expand_ignored_status_paths(
        &self,
        cwd: &Path,
        extra_args: &[String],
        ignored_paths: &[String],
        cancel: Option<&CancelToken>,
    ) -> Result<Option<Vec<String>>, GitError> {
        let mut expanded = Vec::new();
        for entry in ignored_paths {
            if !entry.ends_with('/') {
                expanded.push(entry.clone());
                continue;
            }
            let mut args: Vec<&str> = extra_args.iter().map(String::as_str).collect();
            args.extend_from_slice(&["ls-files", "-z", "-o", "-i", "--exclude-standard", "--", entry]);
            let result = self.run(cwd, &args, &RunOptions { cancel, ..RunOptions::default() })?;
            let files: Vec<String> =
                result.stdout.split('\0').filter(|file| !file.is_empty()).map(str::to_owned).collect();
            if files.len() + expanded.len() > MAX_MANAGED_ENTRIES {
                return Ok(None);
            }
            expanded.extend(files);
        }
        Ok(Some(expanded))
    }

    /// `managedWorktreeDeletionBlocked`: classify a quarantine-boundary status read against the
    /// deletion policy. `force` skips the recoverability guards; a snapshot admits the dirt it
    /// captured but still blocks ignored files Aiden never provisioned.
    fn managed_worktree_deletion_blocked(
        &self,
        policy: &DeletionPolicy,
        active_git_dir: &Path,
        checkout: &Path,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<DeletionBlocked>, GitError> {
        if policy.mode == ManagedDeletionMode::Force {
            return Ok(None);
        }
        let parsed = self.checkout_status(active_git_dir, checkout, cancel)?;
        let extra_args =
            [format!("--git-dir={}", active_git_dir.display()), format!("--work-tree={}", checkout.display())];
        self.deletion_blocked_from_status(policy, &parsed, checkout.parent().unwrap_or(checkout), &extra_args, cancel)
    }

    /// The policy classification over one already-parsed status read (`managedWorktreeDeletionBlocked`).
    fn deletion_blocked_from_status(
        &self,
        policy: &DeletionPolicy,
        parsed: &crate::parse::ParsedStatus,
        scan_cwd: &Path,
        scan_args: &[String],
        cancel: Option<&CancelToken>,
    ) -> Result<Option<DeletionBlocked>, GitError> {
        if policy.mode == ManagedDeletionMode::Force {
            return Ok(None);
        }
        let mut unknown_ignored = parsed.ignored as usize > parsed.ignored_paths.len();
        if !unknown_ignored {
            let expanded = self.expand_ignored_status_paths(scan_cwd, scan_args, &parsed.ignored_paths, cancel)?;
            unknown_ignored =
                expanded.is_none_or(|entries| entries.iter().any(|entry| !policy.allowed_ignored.contains(entry)));
        }
        if policy.snapshot_tree.is_none() && policy.allowed_ignored.is_empty() {
            return Ok((parsed.uncommitted > 0 || parsed.ignored > 0).then_some(DeletionBlocked::StrictDirty));
        }
        if unknown_ignored {
            return Ok(Some(DeletionBlocked::UnknownIgnored));
        }
        if parsed.uncommitted > 0 && policy.snapshot_tree.is_none() {
            return Ok(Some(DeletionBlocked::UnsnapshottedDirty));
        }
        Ok(None)
    }

    fn checkout_status(
        &self,
        active_git_dir: &Path,
        checkout: &Path,
        cancel: Option<&CancelToken>,
    ) -> Result<crate::parse::ParsedStatus, GitError> {
        let git_dir_arg = format!("--git-dir={}", active_git_dir.display());
        let work_tree_arg = format!("--work-tree={}", checkout.display());
        let mut args = vec![git_dir_arg.as_str(), work_tree_arg.as_str()];
        args.extend_from_slice(MANAGED_STATUS_ARGS);
        let status =
            self.run(checkout.parent().unwrap_or(checkout), &args, &RunOptions { cancel, ..RunOptions::default() })?;
        Ok(parse_git_status(&status.stdout))
    }

    /// The commit a snapshot ref resolves to (`managedWorktreeSnapshotCommit`), else `None`.
    fn managed_worktree_snapshot_commit(&self, cwd: &Path, snapshot_id: &str) -> Result<Option<String>, GitError> {
        if !is_snapshot_id(snapshot_id) {
            return Ok(None);
        }
        let reference = managed_worktree_snapshot_ref(snapshot_id);
        let result = self.run(
            cwd,
            &["for-each-ref", "--count=1", "--format=%(objectname)", &reference],
            &RunOptions::default(),
        )?;
        let commit = result.stdout.trim();
        Ok(is_git_object_id(commit).then(|| commit.to_owned()))
    }

    /// The captured tree a snapshot ref still anchors, or `None` when it no longer resolves
    /// (`managedWorktreeSnapshotAnchorTree`).
    fn managed_worktree_snapshot_anchor_tree(
        &self,
        cwd: &Path,
        snapshot_id: &str,
        expected_commit: Option<&str>,
    ) -> Result<Option<String>, GitError> {
        let Some(expected_commit) = expected_commit else {
            return Ok(None);
        };
        let Some(commit) = self.managed_worktree_snapshot_commit(cwd, snapshot_id)? else {
            return Ok(None);
        };
        if commit != expected_commit {
            return Ok(None);
        }
        let result =
            self.run(cwd, &["rev-parse", "--verify", &format!("{commit}^{{tree}}")], &RunOptions::default())?;
        let tree = result.stdout.trim();
        Ok(is_git_object_id(tree).then(|| tree.to_owned()))
    }

    /// Rebuild a checkout's complete non-ignored tree through an isolated index
    /// (`captureWorktreeTreeOid`), so snapshot verification never touches the real index.
    fn capture_worktree_tree_oid(
        &self,
        cwd: &Path,
        git_dir: Option<&Path>,
        work_tree: Option<&Path>,
        index_path: &Path,
        cancel: Option<&CancelToken>,
    ) -> Result<String, GitError> {
        let mut prefix: Vec<String> = Vec::new();
        if let Some(dir) = git_dir {
            prefix.push(format!("--git-dir={}", dir.display()));
        }
        if let Some(tree) = work_tree {
            prefix.push(format!("--work-tree={}", tree.display()));
        }
        let mut head_args = prefix.clone();
        head_args.extend(["rev-parse".to_owned(), "--verify".to_owned(), "HEAD".to_owned()]);
        let head_refs: Vec<&str> = head_args.iter().map(String::as_str).collect();
        let head =
            self.run(cwd, &head_refs, &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() })?;
        let head = (head.exit_code == 0).then(|| head.stdout.trim());
        let index = index_path.to_string_lossy().into_owned();
        let mut read_tree = prefix.clone();
        read_tree.extend(["read-tree".to_owned(), head.unwrap_or("--empty").to_owned()]);
        let read_tree_refs: Vec<&str> = read_tree.iter().map(String::as_str).collect();
        self.run(
            cwd,
            &read_tree_refs,
            &RunOptions { git_index_file: Some(&index), mutation: true, cancel, ..RunOptions::default() },
        )?;
        self.worktree_tree_over(cwd, prefix, index_path, cancel)
    }

    /// The tree of `cwd`'s non-ignored files, the files in the index at `index_path` counting as
    /// tracked.
    pub(crate) fn worktree_tree_over(
        &self,
        cwd: &Path,
        prefix: Vec<String>,
        index_path: &Path,
        cancel: Option<&CancelToken>,
    ) -> Result<String, GitError> {
        let index = index_path.to_string_lossy().into_owned();
        let mut add_args = prefix.clone();
        add_args.extend(["add".to_owned(), "-A".to_owned(), "--".to_owned(), ".".to_owned()]);
        let add_refs: Vec<&str> = add_args.iter().map(String::as_str).collect();
        self.run(
            cwd,
            &add_refs,
            &RunOptions { git_index_file: Some(&index), mutation: true, cancel, ..RunOptions::default() },
        )?;
        let mut tree_args = prefix;
        tree_args.push("write-tree".to_owned());
        let tree_refs: Vec<&str> = tree_args.iter().map(String::as_str).collect();
        let tree =
            self.run(cwd, &tree_refs, &RunOptions { git_index_file: Some(&index), cancel, ..RunOptions::default() })?;
        Ok(tree.stdout.trim().to_owned())
    }

    pub(crate) fn temporary_index_path(&self) -> PathBuf {
        std::env::temp_dir().join(format!("aiden-wt-index-{}", random_ownership_token(self.clock())))
    }

    #[allow(clippy::too_many_arguments)]
    fn quarantine_and_remove_worktree(
        &self,
        repo: &RepositoryPaths,
        worktree_path: &Path,
        worktree_git_dir: &Path,
        ownership_token: &str,
        branch: &str,
        created_from_head: &str,
        policy: Option<&DeletionPolicy>,
        hooks: Option<&ManagedRestoreHooks>,
        cancel: Option<&CancelToken>,
        on_destructive_mutation: &mut dyn FnMut(),
    ) -> Result<Option<WorktreeRemovalJournal>, GitError> {
        let token = self.validated_token(ownership_token)?;
        let git_dir = self.validated_git_dir(repo, worktree_git_dir)?;
        let removal = RemovalPaths::for_worktree(worktree_path, &git_dir, &token);
        let requested_policy = policy.cloned().unwrap_or_else(DeletionPolicy::strict);
        let mut journal = match self.read_journal(&removal.journal)? {
            Some(journal) => {
                self.assert_journal_matches(&removal, &journal, worktree_path, &git_dir, &token)?;
                journal
            }
            None => {
                let checkout = directory_identity(worktree_path).ok_or_else(|| {
                    GitError::new(
                        GitErrorCode::CommandFailed,
                        "The managed worktree checkout identity could not be verified.",
                    )
                })?;
                let admin = directory_identity(&git_dir).ok_or_else(|| {
                    GitError::new(
                        GitErrorCode::CommandFailed,
                        "The managed worktree administrative identity could not be verified.",
                    )
                })?;
                let admin_gitdir = read_bounded_no_follow(&git_dir.join("gitdir"), 4_096, false).map_err(|_| {
                    GitError::new(
                        GitErrorCode::CommandFailed,
                        "The managed worktree administrative identity could not be verified.",
                    )
                })?;
                let journal = WorktreeRemovalJournal {
                    version: 4,
                    phase: "prepared".to_owned(),
                    admin_device: admin.device as i64,
                    admin_gitdir_contents: admin_gitdir,
                    admin_inode: admin.inode as i64,
                    admin_manifest_digest: None,
                    branch: branch.to_owned(),
                    checkout_device: checkout.device as i64,
                    checkout_inode: checkout.inode as i64,
                    checkout_manifest_digest: None,
                    checkout_path: worktree_path.to_path_buf(),
                    checkout_authorization: removal.checkout_authorization.clone(),
                    checkout_quarantine: removal.checkout.clone(),
                    created_from_head: created_from_head.to_owned(),
                    git_dir: git_dir.clone(),
                    git_dir_authorization: removal.git_dir_authorization.clone(),
                    git_dir_quarantine: removal.git_dir.clone(),
                    ownership_token: token.clone(),
                    repository_path: repo.top_level.clone(),
                    deletion_mode: Some(requested_policy.mode.as_str().to_owned()),
                    snapshot_id: requested_policy.snapshot_id.clone(),
                    snapshot_ref: requested_policy.snapshot_ref.clone(),
                    snapshot_commit: requested_policy.snapshot_commit.clone(),
                    snapshot_tree: requested_policy.snapshot_tree.clone(),
                    provisioned_ignored: Some(requested_policy.allowed_ignored.iter().cloned().collect()),
                };
                self.persist_journal(&removal.journal, &journal)?;
                journal
            }
        };
        // Once a journal exists it is the authority on why this deletion was approved; a
        // recovered attempt must not be widened or narrowed by the caller's fresh arguments.
        let active_policy = DeletionPolicy::from_journal(&journal);
        if journal.phase == "needs_review" {
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                "The managed worktree changed during deletion and was preserved for review.",
            ));
        }
        if journal.phase == "filesystem_complete" {
            return Ok(Some(journal));
        }
        let checkout_device = journal.checkout_device as u64;
        let checkout_inode = journal.checkout_inode as u64;
        let admin_device = journal.admin_device as u64;
        let admin_inode = journal.admin_inode as u64;
        let checkout_quarantined = path_exists(&removal.checkout) || path_exists(&removal.checkout_authorization);
        let admin_quarantined = path_exists(&removal.git_dir) || path_exists(&removal.git_dir_authorization);
        if journal.phase == "admin_cleanup_started" && !checkout_quarantined && !admin_quarantined {
            let digest = journal.admin_manifest_digest.clone();
            self.finalize_missing_removal_root(&removal.git_dir, digest.as_deref(), &removal.journal, &journal, false)?;
            let journal = self.replace_journal(&removal.journal, &journal, "filesystem_complete", None)?;
            return Ok(Some(journal));
        }
        let mut moved_this_call = false;
        if checkout_quarantined || admin_quarantined {
            on_destructive_mutation();
        }
        let durable_before = journal.phase == "checkout_cleanup_started" && journal.checkout_manifest_digest.is_some();
        if path_exists(worktree_path) && !checkout_quarantined && !durable_before {
            // The recoverability guard runs on the captured checkout before it is renamed, so a
            // replacement swapped in at the recorded path is seen against the original inode.
            let active_before = if path_exists(&removal.git_dir) { removal.git_dir.clone() } else { git_dir.clone() };
            let blocked =
                self.managed_worktree_deletion_blocked(&active_policy, &active_before, worktree_path, cancel)?;
            if blocked.is_some() {
                return Err(GitError::new(
                    GitErrorCode::DirtyWorktree,
                    "The managed worktree contains uncommitted, untracked, or ignored files and was preserved.",
                ));
            }
            if let Some(hooks) = hooks {
                self.run_restore_status_hook(hooks, worktree_path);
            }
            if !self.checkout_root_matches(worktree_path, checkout_device, checkout_inode) {
                // Another folder took its place while Git looked at it: nothing may start there.
                // Electron looks after its own move, so it reports this as begun as well.
                on_destructive_mutation();
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "The managed worktree changed identity at the deletion boundary and was preserved for review.",
                ));
            }
        }
        if !checkout_quarantined && !admin_quarantined {
            if !self.checkout_root_matches(worktree_path, checkout_device, checkout_inode) {
                self.replace_journal(&removal.journal, &journal, "needs_review", None)?;
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "The managed worktree changed identity at the deletion boundary and was preserved.",
                ));
            }
            std::fs::rename(worktree_path, &removal.checkout).map_err(|error| {
                GitError::new(
                    GitErrorCode::CommandFailed,
                    format!("Aiden could not quarantine the managed worktree: {error}"),
                )
            })?;
            moved_this_call = true;
            on_destructive_mutation();
            if let Some(parent) = removal.checkout.parent() {
                let _ignored = sync_directory(parent);
            }
        }
        let live_checkout_quarantine = if path_exists(&removal.checkout) {
            Some(removal.checkout.clone())
        } else if path_exists(&removal.checkout_authorization) {
            Some(removal.checkout_authorization.clone())
        } else {
            None
        };
        if live_checkout_quarantine.is_none() {
            // The checkout root already vanished. Finish a journaled helper, or refuse an
            // unjournaled manifest, before moving on to the administrative record.
            if journal.phase == "prepared" {
                self.replace_journal(&removal.journal, &journal, "needs_review", None)?;
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "A managed worktree recovery path contains an unrelated checkout and was preserved.",
                ));
            }
            let digest = journal.checkout_manifest_digest.clone();
            self.finalize_missing_removal_root(&removal.checkout, digest.as_deref(), &removal.journal, &journal, true)?;
            if journal.phase != "checkout_complete"
                && journal.phase != "admin_cleanup_started"
                && journal.phase != "filesystem_complete"
            {
                journal = self.replace_journal(&removal.journal, &journal, "checkout_complete", None)?;
            }
            return self.finish_admin_stage(
                repo,
                &removal,
                journal,
                admin_device,
                admin_inode,
                &token,
                &active_policy,
                cancel,
            );
        }
        // A quarantine always carries the exact captured checkout identity.
        let checkout_target = live_checkout_quarantine.unwrap_or_else(|| removal.checkout.clone());
        if !self.checkout_root_matches(&checkout_target, checkout_device, checkout_inode) {
            if journal.phase == "checkout_cleanup_started"
                || journal.phase == "quarantined"
                || journal.phase == "prepared"
            {
                self.replace_journal(&removal.journal, &journal, "needs_review", None)?;
            }
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                "A managed worktree recovery path contains an unrelated checkout and was preserved.",
            ));
        }
        if !admin_quarantined {
            let current_admin = directory_identity(&git_dir).ok_or_else(|| {
                GitError::new(
                    GitErrorCode::CommandFailed,
                    "The managed worktree administrative identity changed during deletion.",
                )
            })?;
            if current_admin.device != admin_device || current_admin.inode != admin_inode {
                self.replace_journal(&removal.journal, &journal, "needs_review", None)?;
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "The managed worktree administrative identity changed during deletion.",
                ));
            }
        }
        let durable_checkout_digest =
            journal.phase == "checkout_cleanup_started" && journal.checkout_manifest_digest.is_some();
        if !durable_checkout_digest {
            // Re-run the recoverability guard against the captured inode before the durable scan.
            let active = if path_exists(&removal.git_dir) {
                removal.git_dir.clone()
            } else if path_exists(&removal.git_dir_authorization) {
                removal.git_dir_authorization.clone()
            } else {
                git_dir.clone()
            };
            let blocked = self.managed_worktree_deletion_blocked(&active_policy, &active, &checkout_target, cancel)?;
            if let Some(hooks) = hooks {
                self.run_restore_status_hook(hooks, &checkout_target);
            }
            if blocked.is_some() {
                if moved_this_call {
                    let _ignored = std::fs::rename(&removal.checkout, worktree_path);
                }
                if !moved_this_call && (journal.phase == "checkout_cleanup_started" || journal.phase == "quarantined") {
                    self.replace_journal(&removal.journal, &journal, "needs_review", None)?;
                }
                return Err(GitError::new(
                    GitErrorCode::DirtyWorktree,
                    "The managed worktree contains uncommitted, untracked, or ignored files and was preserved.",
                ));
            }
        }
        if !admin_quarantined {
            std::fs::rename(&git_dir, &removal.git_dir).map_err(|error| {
                GitError::new(
                    GitErrorCode::CommandFailed,
                    format!("Aiden could not quarantine the managed worktree record: {error}"),
                )
            })?;
            if let Some(parent) = removal.git_dir.parent() {
                let _ignored = sync_directory(parent);
            }
        }
        if journal.phase != "checkout_cleanup_started" {
            journal = self.replace_journal(&removal.journal, &journal, "checkout_cleanup_started", None)?;
        }
        let checkout_target = if path_exists(&removal.checkout) {
            removal.checkout.clone()
        } else {
            removal.checkout_authorization.clone()
        };
        self.remove_root_with_remover(
            &removal.journal,
            &journal,
            &active_policy,
            &checkout_target,
            checkout_device,
            checkout_inode,
            false,
        )?;
        journal = self.read_journal(&removal.journal)?.unwrap_or(journal);
        if let Some(digest) = journal.checkout_manifest_digest.clone() {
            drop(self.finalize_missing_removal_root(&checkout_target, Some(&digest), &removal.journal, &journal, true));
        }
        journal = self.replace_journal(&removal.journal, &journal, "checkout_complete", None)?;
        self.finish_admin_stage(repo, &removal, journal, admin_device, admin_inode, &token, &active_policy, cancel)
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_admin_stage(
        &self,
        _repo: &RepositoryPaths,
        removal: &RemovalPaths,
        mut journal: WorktreeRemovalJournal,
        admin_device: u64,
        admin_inode: u64,
        token: &str,
        policy: &DeletionPolicy,
        _cancel: Option<&CancelToken>,
    ) -> Result<Option<WorktreeRemovalJournal>, GitError> {
        if journal.phase == "checkout_complete" || journal.phase == "admin_cleanup_started" {
            let admin_target = if path_exists(&removal.git_dir) {
                removal.git_dir.clone()
            } else {
                removal.git_dir_authorization.clone()
            };
            if !path_exists(&admin_target) {
                let digest = journal.admin_manifest_digest.clone();
                self.finalize_missing_removal_root(
                    &removal.git_dir,
                    digest.as_deref(),
                    &removal.journal,
                    &journal,
                    false,
                )?;
            } else {
                if journal.admin_manifest_digest.is_none() {
                    // The record is still a live Git registration; its owner marker is the proof.
                    let marker = read_bounded_no_follow(&admin_target.join(WORKTREE_OWNER_MARKER), 128, false)
                        .map_err(|_| {
                            GitError::new(
                                GitErrorCode::CommandFailed,
                                "The managed worktree administrative identity changed during deletion.",
                            )
                        })?;
                    if marker.trim() != token {
                        self.replace_journal(&removal.journal, &journal, "needs_review", None)?;
                        return Err(GitError::new(
                            GitErrorCode::CommandFailed,
                            "The managed worktree administrative identity changed during deletion.",
                        ));
                    }
                }
                if journal.phase == "checkout_complete" {
                    journal = self.replace_journal(&removal.journal, &journal, "admin_cleanup_started", None)?;
                }
                self.remove_root_with_remover(
                    &removal.journal,
                    &journal,
                    policy,
                    &admin_target,
                    admin_device,
                    admin_inode,
                    true,
                )?;
                journal = self.read_journal(&removal.journal)?.unwrap_or(journal);
                if let Some(digest) = journal.admin_manifest_digest.clone() {
                    drop(self.finalize_missing_removal_root(
                        &admin_target,
                        Some(&digest),
                        &removal.journal,
                        &journal,
                        false,
                    ));
                }
            }
        }
        let journal = self.replace_journal(&removal.journal, &journal, "filesystem_complete", None)?;
        Ok(Some(journal))
    }

    fn delete_branch_ref_if_matches(
        &self,
        repo: &RepositoryPaths,
        branch: &str,
        expected_head: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<bool, GitError> {
        let ref_name = format!("refs/heads/{branch}");
        let deleted = self.run(
            &repo.cwd,
            &["update-ref", "-d", &ref_name, expected_head],
            &RunOptions { mutation: true, cancel, ..RunOptions::default() },
        );
        match deleted {
            Ok(_) => Ok(true),
            Err(error) => {
                if matches!(error.code, GitErrorCode::Aborted | GitErrorCode::OutputLimit | GitErrorCode::Timeout) {
                    return Err(error);
                }
                // Git answers 128 for a branch that is gone already. Main allows 1 alone (git.ts:7870), so
                // a deletion that was interrupted after this step could never be finished.
                let current = self.run(
                    &repo.cwd,
                    &["show-ref", "--verify", "--hash", &ref_name],
                    &RunOptions { allow_exit_codes: &[1, 128], cancel, ..RunOptions::default() },
                )?;
                if current.exit_code != 0 || current.stdout.trim() != expected_head {
                    return Ok(false);
                }
                Err(error)
            }
        }
    }

    /// `deleteManagedWorktree`: journaled quarantine deletion with recovery.
    #[allow(clippy::too_many_arguments)]
    pub fn delete_managed_worktree(
        &self,
        cwd: &Path,
        worktree_path: &Path,
        branch: &str,
        created_from_head: &str,
        worktree_git_dir: Option<&Path>,
        ownership_token: Option<&str>,
        worktree_device: Option<u64>,
        worktree_inode: Option<u64>,
        retain_removal_journal: bool,
        cancel: Option<&CancelToken>,
    ) -> Result<GitDeleteWorktreeResult, ManagedDeleteError> {
        self.delete_managed_worktree_with_lifecycle(
            cwd,
            worktree_path,
            branch,
            created_from_head,
            worktree_git_dir,
            ownership_token,
            worktree_device,
            worktree_inode,
            retain_removal_journal,
            None,
            cancel,
        )
    }

    /// `deleteManagedWorktree` with the caller's deletion lifecycle: a safe deletion may admit
    /// dirt a durable snapshot captured, while force skips only the recoverability guards.
    #[allow(clippy::too_many_arguments)]
    pub fn delete_managed_worktree_with_lifecycle(
        &self,
        cwd: &Path,
        worktree_path: &Path,
        branch: &str,
        created_from_head: &str,
        worktree_git_dir: Option<&Path>,
        ownership_token: Option<&str>,
        worktree_device: Option<u64>,
        worktree_inode: Option<u64>,
        retain_removal_journal: bool,
        lifecycle: Option<&ManagedWorktreeDeletionLifecycle>,
        cancel: Option<&CancelToken>,
    ) -> Result<GitDeleteWorktreeResult, ManagedDeleteError> {
        let mut destructive = false;
        let result = (|| -> Result<GitDeleteWorktreeResult, ManagedDeleteError> {
            let policy = normalized_deletion_policy(lifecycle)
                .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: false })?;
            let repo = self
                .require_repository(cwd, cancel)
                .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: false })?;
            let (Some(git_dir), Some(token), Some(device), Some(inode)) =
                (worktree_git_dir, ownership_token, worktree_device, worktree_inode)
            else {
                return Err(ManagedDeleteError {
                    error: GitError::new(
                        GitErrorCode::CommandFailed,
                        "This legacy managed worktree has no verifiable Aiden ownership marker and cannot be deleted automatically.",
                    ),
                    destructive_mutation_attempted: false,
                });
            };
            let token = self
                .validated_token(token)
                .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: false })?;
            let git_dir = self
                .validated_git_dir(&repo, git_dir)
                .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: false })?;
            let removal = RemovalPaths::for_worktree(worktree_path, &git_dir, &token);
            self.enqueue_mutation(&repo.common_dir, || {
                // A journal says that an earlier deletion began, also one that can't be read.
                destructive = path_exists(&removal.journal);
                let journal_pending = self
                    .read_journal(&removal.journal)
                    .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: false })?;
                let recovery_pending = path_exists(&removal.checkout)
                    || path_exists(&removal.checkout_authorization)
                    || path_exists(&removal.git_dir)
                    || path_exists(&removal.git_dir_authorization)
                    || journal_pending.is_some();
                if recovery_pending {
                    if let Some(journal) = &journal_pending {
                        self.assert_journal_matches(&removal, journal, worktree_path, &git_dir, &token)
                            .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: true })?;
                        if journal.phase == "needs_review" {
                            return Err(ManagedDeleteError {
                                error: GitError::new(
                                    GitErrorCode::CommandFailed,
                                    "The managed worktree deletion is preserved for review.",
                                ),
                                destructive_mutation_attempted: true,
                            });
                        }
                    }
                    let journal = self
                        .quarantine_and_remove_worktree(
                            &repo,
                            worktree_path,
                            &git_dir,
                            &token,
                            branch,
                            created_from_head,
                            Some(&policy),
                            None,
                            cancel,
                            &mut || destructive = true,
                        )
                        .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: false })?;
                    let branch_deleted = self
                        .delete_branch_ref_if_matches(&repo, branch, created_from_head, cancel)
                        .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: true })?;
                    if !retain_removal_journal
                        && let Some(journal) = &journal
                    {
                        self.clear_journal(journal)
                            .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: true })?;
                    }
                    return Ok(GitDeleteWorktreeResult { branch_deleted });
                }
                let worktrees = self
                    .inspect_worktrees(&repo, &repo.cwd, cancel)
                    .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: false })?;
                let registered = self
                    .managed_worktree_registration(&repo, &worktrees, worktree_path, branch, Some(&git_dir), Some(&token))
                    .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: false })?;
                let Some(registered) = registered else {
                    return Err(ManagedDeleteError {
                        error: GitError::new(GitErrorCode::CommandFailed, "This managed worktree is no longer registered."),
                        destructive_mutation_attempted: false,
                    });
                };
                if !same_path(&registered.path, worktree_path) {
                    return Err(ManagedDeleteError {
                        error: GitError::new(
                            GitErrorCode::CommandFailed,
                            "This managed worktree moved or changed identity outside Aiden. Restore its original path and branch before deleting it from Aiden.",
                        ),
                        destructive_mutation_attempted: false,
                    });
                }
                if registered.branch.as_deref() != Some(branch) {
                    return Err(ManagedDeleteError {
                        error: GitError::new(
                            GitErrorCode::CommandFailed,
                            "This managed worktree changed branches or became detached. Restore its original branch before deleting it from Aiden.",
                        ),
                        destructive_mutation_attempted: false,
                    });
                }
                let status = self
                    .run(worktree_path, MANAGED_STATUS_ARGS, &RunOptions { cancel, ..RunOptions::default() })
                    .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: false })?;
                let parsed = parse_git_status(&status.stdout);
                let blocked = self
                    .deletion_blocked_from_status(&policy, &parsed, worktree_path, &[], cancel)
                    .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: false })?;
                match blocked {
                    Some(DeletionBlocked::UnknownIgnored) => {
                        return Err(ManagedDeleteError {
                            error: GitError::new(
                                GitErrorCode::DirtyWorktree,
                                "This managed worktree contains ignored files Aiden did not provision. Remove them or confirm a force deletion.",
                            ),
                            destructive_mutation_attempted: false,
                        });
                    }
                    Some(_) => {
                        return Err(ManagedDeleteError {
                            error: GitError::new(
                                GitErrorCode::DirtyWorktree,
                                "Remove, commit, stash, or discard every uncommitted, untracked, and ignored file before deleting this worktree.",
                            ),
                            destructive_mutation_attempted: false,
                        });
                    }
                    None => {}
                }
                // A safe deletion requires a durable archival snapshot before removal, so prove the
                // Git anchor that keeps the captured commit reachable still describes the captured
                // tree before anything is quarantined or removed.
                if policy.mode == ManagedDeletionMode::Safe
                    && policy.snapshot_id.is_some()
                    && let Some(snapshot_tree) = policy.snapshot_tree.as_deref()
                {
                    let anchor = self
                        .managed_worktree_snapshot_anchor_tree(
                            &repo.cwd,
                            policy.snapshot_id.as_deref().unwrap_or_default(),
                            policy.snapshot_commit.as_deref(),
                        )
                        .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: false })?;
                    if anchor.as_deref() != Some(snapshot_tree) {
                        return Err(ManagedDeleteError {
                            error: GitError::new(
                                GitErrorCode::DirtyWorktree,
                                "This managed worktree's snapshot anchor no longer describes its captured tree. Keep this worktree or confirm a force deletion.",
                            ),
                            destructive_mutation_attempted: false,
                        });
                    }
                }
                if !self.checkout_matches(worktree_path, &git_dir, device, inode) {
                    return Err(ManagedDeleteError {
                        error: GitError::new(
                            GitErrorCode::CommandFailed,
                            "This managed worktree moved or changed identity outside Aiden. Restore its original path and branch before deleting it from Aiden.",
                        ),
                        destructive_mutation_attempted: false,
                    });
                }
                let journal = self
                    .quarantine_and_remove_worktree(
                        &repo,
                        worktree_path,
                        &git_dir,
                        &token,
                        branch,
                        created_from_head,
                        Some(&policy),
                        None,
                        cancel,
                        &mut || destructive = true,
                    )
                    .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: false })?;
                let branch_deleted = self
                    .delete_branch_ref_if_matches(&repo, branch, created_from_head, cancel)
                    .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: true })?;
                if !retain_removal_journal
                    && let Some(journal) = &journal
                {
                    self.clear_journal(journal)
                        .map_err(|error| ManagedDeleteError { error, destructive_mutation_attempted: true })?;
                }
                Ok(GitDeleteWorktreeResult { branch_deleted })
            })
        })();
        match result {
            Ok(value) => Ok(value),
            Err(mut error) => {
                error.destructive_mutation_attempted |= destructive;
                Err(error)
            }
        }
    }

    /// `finalizeManagedWorktreeDeletion`.
    pub fn finalize_managed_worktree_deletion(
        &self,
        worktree_path: &Path,
        worktree_git_dir: &Path,
        ownership_token: &str,
    ) -> Result<(), GitError> {
        let token = self.validated_token(ownership_token)?;
        let removal = RemovalPaths::for_worktree(worktree_path, worktree_git_dir, &token);
        let Some(journal) = self.read_journal(&removal.journal)? else {
            return Ok(());
        };
        self.assert_journal_matches(&removal, &journal, worktree_path, worktree_git_dir, &token)?;
        if journal.phase != "filesystem_complete" {
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                "The managed worktree deletion has not completed its filesystem transaction.",
            ));
        }
        if path_exists(&removal.checkout)
            || path_exists(&removal.checkout_authorization)
            || path_exists(&removal.git_dir)
            || path_exists(&removal.git_dir_authorization)
        {
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                "The managed worktree deletion is not ready to finalize.",
            ));
        }
        self.clear_journal(&journal)
    }

    /// `finalizeOrphanedManagedWorktreeDeletionJournals`.
    pub fn finalize_orphaned_managed_worktree_deletion_journals(
        &self,
        worktree_root: &Path,
        referenced_tokens: &[String],
    ) -> Result<u64, GitError> {
        let canonical_root = std::fs::canonicalize(worktree_root).map_err(|_| {
            GitError::new(GitErrorCode::CommandFailed, "Aiden's managed worktree root could not be verified.")
        })?;
        let metadata = std::fs::symlink_metadata(&canonical_root).map_err(|_| {
            GitError::new(GitErrorCode::CommandFailed, "Aiden's managed worktree root could not be verified.")
        })?;
        if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                "Aiden's managed worktree root could not be verified.",
            ));
        }
        let repositories = std::fs::read_dir(&canonical_root).map_err(|_| {
            GitError::new(GitErrorCode::CommandFailed, "Aiden could not read its managed worktree root.")
        })?;
        let mut finalized = 0_u64;
        for repository in repositories.flatten() {
            let repository_path = repository.path();
            if directory_identity(&repository_path).is_none() {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&repository_path) else { continue };
            if entries.into_iter().count() > MAX_MANAGED_ENTRIES {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "A managed worktree repository contains too many entries to reconcile safely.",
                ));
            }
            let Ok(entries) = std::fs::read_dir(&repository_path) else { continue };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(token) = name
                    .strip_prefix(QUARANTINE_PREFIX)
                    .and_then(|name| name.strip_suffix(".json"))
                    .filter(|token| is_worktree_ownership_token(token))
                else {
                    continue;
                };
                if referenced_tokens.iter().any(|referenced| referenced == token) {
                    continue;
                }
                let journal_path = entry.path();
                let Ok(Some(journal)) = self.read_journal(&journal_path) else { continue };
                let removal = RemovalPaths::for_worktree(&journal.checkout_path, &journal.git_dir, token);
                if journal_path != removal.journal || journal.ownership_token != token {
                    continue;
                }
                if journal.phase != "filesystem_complete" {
                    continue;
                }
                if path_exists(&journal.checkout_path)
                    || path_exists(&journal.checkout_authorization)
                    || path_exists(&journal.checkout_quarantine)
                    || path_exists(&journal.git_dir)
                    || path_exists(&journal.git_dir_authorization)
                    || path_exists(&journal.git_dir_quarantine)
                {
                    continue;
                }
                if self.clear_journal(&journal).is_ok() {
                    finalized += 1;
                }
            }
        }
        Ok(finalized)
    }

    fn run_restore_status_hook(&self, hooks: &ManagedRestoreHooks, checkout: &Path) {
        if let Some(hook) = hooks.after_rollback_status.as_ref() {
            hook(checkout);
        }
    }

    /// `restoreDeletedManagedWorktreeCheckout`: put back a managed worktree whose folder was
    /// deleted outside Aiden, at the same path and on its branch as it stands now. Git's stale
    /// registration is cleared only when it is the one Aiden recorded; the branch is never
    /// created, moved or deleted. `commit` records the restored checkout (the workspace save)
    /// while the repository's mutation lock is held; any failure afterwards removes the new
    /// checkout again so the folder stays missing and Restore can be retried.
    #[allow(clippy::too_many_arguments)]
    pub fn restore_deleted_managed_worktree_checkout(
        &self,
        cwd: &Path,
        root: &Path,
        worktree_path: &Path,
        branch: &str,
        worktree_git_dir: &Path,
        ownership_token: &str,
        workspace_subpath: &str,
        commit: &mut dyn FnMut(&GitCreatedWorktree) -> Result<(), GitError>,
        cancel: Option<&CancelToken>,
    ) -> Result<GitCreatedWorktree, GitError> {
        let repo = self.require_repository(cwd, cancel)?;
        if !is_valid_branch_name(branch) {
            return Err(GitError::new(GitErrorCode::InvalidRef, "Enter a valid Git branch name."));
        }
        if !workspace_subpath.is_empty() && normalized_relative_worktree_path(workspace_subpath).is_none() {
            return Err(GitError::new(GitErrorCode::InvalidInput, "The managed worktree workspace path is invalid."));
        }
        self.enqueue_mutation(&repo.common_dir, || {
            self.restore_deleted_managed_worktree_checkout_locked(
                &repo,
                root,
                worktree_path,
                branch,
                worktree_git_dir,
                ownership_token,
                workspace_subpath,
                commit,
                cancel,
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn restore_deleted_managed_worktree_checkout_locked(
        &self,
        repo: &RepositoryPaths,
        root: &Path,
        worktree_path: &Path,
        branch: &str,
        worktree_git_dir: &Path,
        ownership_token: &str,
        workspace_subpath: &str,
        commit: &mut dyn FnMut(&GitCreatedWorktree) -> Result<(), GitError>,
        cancel: Option<&CancelToken>,
    ) -> Result<GitCreatedWorktree, GitError> {
        let hooks = self.managed_restore_hooks.clone();
        let managed_root = std::fs::canonicalize(root).map_err(|_| {
            GitError::new(GitErrorCode::CommandFailed, "Aiden's worktree folder could not be verified.")
        })?;
        let requested_target = absolute(worktree_path);
        let canonical_parent = requested_target
            .parent()
            .and_then(|parent| {
                let metadata = std::fs::symlink_metadata(parent).ok()?;
                (metadata.file_type().is_dir() && !metadata.file_type().is_symlink())
                    .then(|| std::fs::canonicalize(parent).ok())
                    .flatten()
            })
            .ok_or_else(|| {
                GitError::new(GitErrorCode::CommandFailed, "Aiden's worktree folder could not be verified.")
            })?;
        let Some(name) = requested_target.file_name() else {
            return Err(GitError::new(
                GitErrorCode::InvalidInput,
                "The worktree must be restored inside Aiden's worktree folder.",
            ));
        };
        let target = canonical_parent.join(name);
        if !target.strip_prefix(&managed_root).is_ok_and(|rest| !rest.as_os_str().is_empty()) {
            return Err(GitError::new(
                GitErrorCode::InvalidInput,
                "The worktree must be restored inside Aiden's worktree folder.",
            ));
        }
        if path_exists(&target) {
            return Err(GitError::new(GitErrorCode::CommandFailed, "The worktree folder is already there."));
        }
        let removing =
            self.managed_worktree_deletion_pending(worktree_path, worktree_git_dir, ownership_token).unwrap_or(true);
        if removing {
            // Its files may sit in Aiden's quarantine, waiting for the removal to finish; a new
            // checkout here would strand them.
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                "Aiden was removing this worktree when it stopped, so it can't be restored.",
            ));
        }
        let worktrees = self.inspect_worktrees(repo, &repo.cwd, cancel)?;
        let stale = self.managed_worktree_registration(
            repo,
            &worktrees,
            worktree_path,
            branch,
            Some(worktree_git_dir),
            Some(ownership_token),
        )?;
        if let Some(stale) = &stale
            && !same_path(&stale.path, &requested_target)
            && !same_path(&stale.path, &target)
        {
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                "This worktree was moved, so Aiden can't restore it in its old place.",
            ));
        }
        let others: Vec<&GitWorktree> = worktrees
            .iter()
            .filter(|entry| stale.as_ref().is_none_or(|stale| !same_path(&entry.path, &stale.path)))
            .collect();
        if others.iter().any(|entry| entry.branch.as_deref() == Some(branch)) {
            return Err(GitError::new(
                GitErrorCode::InvalidRef,
                format!("The branch “{branch}” is checked out in another worktree, so this one can't be restored."),
            ));
        }
        if others.iter().any(|entry| same_path(&entry.path, &requested_target) || same_path(&entry.path, &target)) {
            return Err(GitError::new(GitErrorCode::CommandFailed, "Another worktree is registered at this folder."));
        }
        let Some(head) = self.managed_worktree_branch_head(&repo.cwd, branch)? else {
            return Err(GitError::new(
                GitErrorCode::InvalidRef,
                format!("The branch “{branch}” no longer exists, so the worktree can't be restored."),
            ));
        };
        // The branch may have changed since its first checkout: admit it the way creation does
        // (no checkout filters, room on both volumes) before Git's record is touched or any file
        // is written.
        let checkout_bytes = self.managed_worktree_checkout_bytes(&repo.top_level, &head, cancel)?;
        check_worktree_allocation(root, &repo.common_dir, checkout_bytes)?;
        if let Some(hook) = hooks.after_checkout_measure.as_ref() {
            hook();
        }
        let mut stale_record: Option<(PathBuf, PathBuf)> = None;
        if let Some(stale) = &stale {
            // Checked again here, after the slow size and space checks: a folder put back from the
            // Trash meanwhile holds work (ignored files too) that `worktree remove` would delete.
            if path_exists(&stale.path) || path_exists(&target) {
                return Err(GitError::new(GitErrorCode::CommandFailed, "The worktree folder is already there."));
            }
            let stale_git_dir = self.validated_git_dir(repo, worktree_git_dir)?;
            if path_exists(&stale_git_dir.join("locked")) {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "Git has this worktree locked, so Aiden can't restore it.",
                ));
            }
            // Only Git's record is cleared, never with `worktree remove`: that deletes a clean
            // checkout's folder, ignored files and all, if one came back after the check above.
            let set_aside = self.set_aside_worktree_record(repo, &stale_git_dir)?;
            if let Some(hook) = hooks.after_set_aside_record.as_ref() {
                hook(&set_aside, &stale_git_dir);
            }
            if path_exists(&stale.path) || path_exists(&target) {
                put_back_path(&set_aside, &stale_git_dir);
                return Err(GitError::new(GitErrorCode::CommandFailed, "The worktree folder is already there."));
            }
            stale_record = Some((set_aside, stale_git_dir));
        }
        // A folder that was moved rather than deleted (to the Trash, say) still points at the old
        // record's name. An empty placeholder holds that name while Git makes the new checkout, so
        // Git picks a fresh one and the moved copy can never share the new checkout's index/HEAD.
        let mut placeholder: Option<PathBuf> = None;
        if let Some((set_aside, stale_git_dir)) = &stale_record {
            if std::fs::create_dir(stale_git_dir).is_err() {
                put_back_path(set_aside, stale_git_dir);
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    "Aiden could not prepare the worktree's Git record for restore.",
                ));
            }
            placeholder = Some(stale_git_dir.clone());
        }
        if let Some(hook) = hooks.before_worktree_add.as_ref() {
            hook(&target);
        }
        let path_arg = target.to_string_lossy().into_owned();
        let config = [("core.hooksPath".to_owned(), "/dev/null".to_owned())];
        let added = self.run(
            &repo.cwd,
            &["worktree", "add", "--", &path_arg, branch],
            &RunOptions { mutation: true, cancel, extra_config: &config, ..RunOptions::default() },
        );
        match added {
            Ok(result) if result.exit_code == 0 => {}
            Ok(result) => {
                // A folder put back from the Trash after the last look gets its Git record back:
                // the old record is kept until the new checkout exists.
                if let Some(placeholder) = placeholder.take() {
                    let _ignored = std::fs::remove_dir(placeholder);
                }
                if let Some((set_aside, stale_git_dir)) = &stale_record {
                    put_back_path(set_aside, stale_git_dir);
                }
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    if result.stderr.trim().is_empty() {
                        "Could not restore the git worktree.".to_owned()
                    } else {
                        result.stderr.trim().to_owned()
                    },
                ));
            }
            Err(error) => {
                if let Some(placeholder) = placeholder.take() {
                    let _ignored = std::fs::remove_dir(placeholder);
                }
                if let Some((set_aside, stale_git_dir)) = &stale_record {
                    put_back_path(set_aside, stale_git_dir);
                }
                return Err(error);
            }
        }
        if let Some(placeholder) = placeholder {
            let _ignored = std::fs::remove_dir(&placeholder);
        }
        // The old record is out of Git's list already; failing to delete it only leaves a stray
        // folder in the Git directory, never a stranded checkout.
        if let Some((set_aside, _)) = &stale_record {
            let failed = hooks.before_discard_set_aside.as_ref().map(|hook| hook(set_aside).is_err()).unwrap_or(false);
            if !failed {
                let _ignored = std::fs::remove_dir_all(set_aside);
            }
        }
        // The folder this call made, so a rollback never touches a replacement.
        let added_identity = directory_identity(&target);
        let mut owned: Option<(PathBuf, String)> = None;
        let outcome = (|| -> Result<GitCreatedWorktree, GitError> {
            let registered = self
                .inspect_worktrees(repo, &target, cancel)?
                .into_iter()
                .find(|entry| entry.branch.as_deref() == Some(branch) && same_path(&entry.path, &target))
                .ok_or_else(|| {
                    GitError::new(GitErrorCode::CommandFailed, "The restored worktree could not be verified.")
                })?;
            let git_dir_result = self.run(
                &registered.path,
                &["rev-parse", "--path-format=absolute", "--git-dir"],
                &RunOptions { cancel, ..RunOptions::default() },
            )?;
            let new_git_dir_raw = std::fs::canonicalize(git_dir_result.stdout.trim())
                .unwrap_or_else(|_| PathBuf::from(git_dir_result.stdout.trim()));
            let new_git_dir = self.validated_git_dir(repo, &new_git_dir_raw)?;
            let new_token = random_ownership_token(self.clock());
            self.persist_worktree_ownership(&new_git_dir, &new_token)?;
            owned = Some((new_git_dir.clone(), new_token.clone()));
            let checkout = directory_identity(&registered.path).ok_or_else(|| {
                GitError::new(GitErrorCode::CommandFailed, "The restored worktree could not be verified.")
            })?;
            if !workspace_subpath.is_empty() {
                let workspace_folder = std::fs::symlink_metadata(registered.path.join(workspace_subpath));
                let valid = workspace_folder
                    .is_ok_and(|metadata| metadata.file_type().is_dir() && !metadata.file_type().is_symlink());
                if !valid {
                    return Err(GitError::new(
                        GitErrorCode::CommandFailed,
                        "The branch no longer has this workspace's folder, so the worktree can't be restored for it.",
                    ));
                }
            }
            let workspace_path = if workspace_subpath.is_empty() {
                registered.path.clone()
            } else {
                registered.path.join(workspace_subpath)
            };
            let restored = GitCreatedWorktree {
                path: registered.path,
                head: registered.head,
                branch: branch.to_owned(),
                current: registered.current,
                workspace_path,
                repository_path: repo.top_level.clone(),
                worktree_git_dir: new_git_dir,
                ownership_token: new_token,
                worktree_device: checkout.device,
                worktree_inode: checkout.inode,
                created_from_head: head.clone(),
            };
            commit(&restored)?;
            Ok(restored)
        })();
        match outcome {
            Ok(restored) => Ok(restored),
            Err(error) => {
                // Remove only the checkout this call just added, and only while it still holds
                // nothing but the branch's committed files: the folder is visible at once, so an
                // editor may already have written into it. The folder is moved aside before it is
                // checked, so nothing written after the check can be deleted with it.
                let mut kept: Option<GitError> = None;
                let now = directory_identity(&target);
                let same = added_identity.is_some() && now == added_identity;
                if now.is_some() && (!same || owned.is_none()) {
                    kept = Some(GitError::new(
                        GitErrorCode::DirtyWorktree,
                        "Restoring the worktree failed, and Aiden kept the folder it had made. Delete the folder, \
                         then choose Restore again.",
                    ));
                } else if let Some((owned_git_dir, owned_token)) = owned.as_ref() {
                    let removal = self.quarantine_and_remove_worktree(
                        repo,
                        &target,
                        owned_git_dir,
                        owned_token,
                        branch,
                        &head,
                        None,
                        Some(&hooks),
                        cancel,
                        &mut || {},
                    );
                    if let Err(removal_error) = removal {
                        let returned =
                            self.return_set_aside_restore(&target, owned_git_dir, owned_token, added_identity);
                        if !returned {
                            return Err(removal_error);
                        }
                        kept = Some(GitError::new(
                            GitErrorCode::DirtyWorktree,
                            "Restoring the worktree failed after something changed in its folder, so Aiden kept \
                             the folder. Copy out what you need, then delete the folder and choose Restore again.",
                        ));
                    }
                }
                // The workspace still names its old Git record, so a kept folder's new record must
                // match it, or the next Restore would refuse even after the folder is deleted.
                if kept.is_some() {
                    drop(self.settle_kept_restore_record(
                        repo,
                        &[target.clone(), requested_target.clone()],
                        owned.as_ref(),
                        worktree_git_dir,
                        ownership_token,
                    ));
                }
                Err(kept.unwrap_or(error))
            }
        }
    }

    /// `setAsideWorktreeRecord`: take a worktree's record out of Git's list in one rename, without
    /// touching any file at its checkout path.
    fn set_aside_worktree_record(&self, repo: &RepositoryPaths, git_dir: &Path) -> Result<PathBuf, GitError> {
        let record = self.validated_git_dir(repo, git_dir)?;
        let set_aside = repo.common_dir.join(format!("aiden-discarding-{}", random_ownership_token(self.clock())));
        std::fs::rename(&record, &set_aside).map_err(|error| {
            GitError::new(
                GitErrorCode::CommandFailed,
                format!("Aiden could not set the worktree record aside: {error}"),
            )
        })?;
        if let Some(parent) = record.parent() {
            let _ignored = sync_directory(parent);
        }
        let _ignored = sync_directory(&repo.common_dir);
        Ok(set_aside)
    }

    /// `returnSetAsideRestore`: undo a failed restore's own removal. True when the checkout and
    /// its Git record are both back in place.
    fn return_set_aside_restore(
        &self,
        target: &Path,
        git_dir: &Path,
        token: &str,
        checkout: Option<DirectoryIdentity>,
    ) -> bool {
        let removal = RemovalPaths::for_worktree(target, git_dir, token);
        let checkout_back = put_back_first(&[removal.checkout.clone(), removal.checkout_authorization.clone()], target)
            .unwrap_or_else(|| directory_identity(target).is_some() && directory_identity(target) == checkout);
        if !checkout_back {
            return false;
        }
        let record_back = put_back_first(&[removal.git_dir.clone(), removal.git_dir_authorization.clone()], git_dir)
            .unwrap_or_else(|| path_exists(git_dir));
        if !record_back {
            return false;
        }
        let _ignored = std::fs::remove_file(&removal.journal);
        true
    }

    /// `settleKeptRestoreRecord`: after a failed restore that kept its folder, make the checkout's
    /// Git record match the workspace's record again so "delete the folder, then Restore again"
    /// works. A record that carries another owner's marker is left alone.
    fn settle_kept_restore_record(
        &self,
        repo: &RepositoryPaths,
        targets: &[PathBuf],
        owned: Option<&(PathBuf, String)>,
        recorded_git_dir: &Path,
        recorded_token: &str,
    ) -> Result<(), GitError> {
        let recorded_git_dir = self.validated_git_dir(repo, recorded_git_dir)?;
        let candidates: Vec<PathBuf> = match owned {
            Some((git_dir, _)) => vec![git_dir.clone()],
            None => {
                let registrations = repo.common_dir.join("worktrees");
                std::fs::read_dir(&registrations)
                    .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
                    .unwrap_or_default()
            }
        };
        for candidate in candidates {
            let Ok(git_file) = read_bounded_no_follow(&candidate.join("gitdir"), 4_096, false) else {
                continue;
            };
            let checkout = resolve_against(&candidate, git_file.trim())
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| candidate.clone());
            if !targets.iter().any(|target| same_path(target, &checkout)) {
                continue;
            }
            let marker_path = candidate.join(WORKTREE_OWNER_MARKER);
            let marker = read_bounded_no_follow(&marker_path, 128, false).ok().map(|value| value.trim().to_owned());
            if marker.as_ref().is_some_and(|marker| owned.is_some_and(|(_, token)| marker != token)) {
                continue;
            }
            if same_path(&candidate, &recorded_git_dir) {
                let _ignored = std::fs::remove_file(&marker_path);
                self.persist_worktree_ownership(&candidate, recorded_token)?;
            } else if self.move_kept_record_to_recorded_name(&candidate, &recorded_git_dir, &checkout)? {
                let _ignored = std::fs::remove_file(recorded_git_dir.join(WORKTREE_OWNER_MARKER));
                self.persist_worktree_ownership(&recorded_git_dir, recorded_token)?;
            } else {
                let set_aside = self.set_aside_worktree_record(repo, &candidate)?;
                let _ignored = std::fs::remove_dir_all(set_aside);
            }
        }
        Ok(())
    }

    /// Renames a kept checkout's Git record to `recorded_git_dir` and points the checkout at it.
    fn move_kept_record_to_recorded_name(
        &self,
        candidate: &Path,
        recorded_git_dir: &Path,
        checkout: &Path,
    ) -> Result<bool, GitError> {
        let dot_git = checkout.join(".git");
        let is_file = std::fs::symlink_metadata(&dot_git)
            .is_ok_and(|metadata| metadata.file_type().is_file() && !metadata.file_type().is_symlink());
        if !is_file || path_exists(recorded_git_dir) {
            return Ok(false);
        }
        std::fs::rename(candidate, recorded_git_dir).map_err(|error| {
            GitError::new(
                GitErrorCode::CommandFailed,
                format!("Aiden could not restore the worktree's Git record: {error}"),
            )
        })?;
        if let Err(error) = std::fs::write(&dot_git, format!("gitdir: {}\n", recorded_git_dir.display())) {
            let _ignored = std::fs::rename(recorded_git_dir, candidate);
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                format!("Aiden could not restore the worktree's Git record: {error}"),
            ));
        }
        if let Some(parent) = recorded_git_dir.parent() {
            let _ignored = sync_directory(parent);
        }
        Ok(true)
    }

    /// `managedWorktreeBranchHead`: the exact branch's commit, or `None` when it does not exist.
    pub fn managed_worktree_branch_head(&self, cwd: &Path, branch: &str) -> Result<Option<String>, GitError> {
        let repo = self.require_repository(cwd, None)?;
        if !is_valid_branch_name(branch) {
            return Err(GitError::new(GitErrorCode::InvalidRef, "Enter a valid Git branch name."));
        }
        let result = self.run(
            &repo.cwd,
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
            &RunOptions { allow_exit_codes: &[1, 128], ..RunOptions::default() },
        )?;
        if result.exit_code != 0 {
            return Ok(None);
        }
        let commit = result.stdout.trim();
        Ok(is_git_object_id(commit).then(|| commit.to_owned()))
    }

    /// `managedWorktreeCheckoutBytes`: bound a complete immutable checkout, refusing filters,
    /// `ident` expansion and working-tree encodings before anything is written.
    fn managed_worktree_checkout_bytes(
        &self,
        cwd: &Path,
        commit: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<u64, GitError> {
        if !is_git_object_id(commit) {
            return Err(GitError::new(GitErrorCode::InvalidInput, "The checkout estimate requires a commit identity."));
        }
        let repo = self.require_repository(cwd, cancel)?;
        let listing = self.run(
            &repo.top_level,
            &["ls-tree", "--full-tree", "-rlz", commit, "--"],
            &RunOptions { cancel, ..RunOptions::default() },
        )?;
        let mut bytes: u64 = 0;
        let mut paths: Vec<String> = Vec::new();
        for record in listing.stdout.split('\0').filter(|record| !record.is_empty()) {
            let Some((size, path)) = parse_ls_tree_record(record) else {
                return Err(GitError::new(
                    GitErrorCode::UnsupportedScope,
                    "The checkout size could not be determined safely.",
                ));
            };
            bytes = bytes.saturating_add(match size {
                Some(size) => (size.max(0) as u64).saturating_mul(2).saturating_add(4_096),
                None => 4_096,
            });
            paths.push(path);
        }
        if paths.is_empty() {
            return Ok(bytes);
        }
        let index = self.temporary_index_path();
        let index_text = index.to_string_lossy().into_owned();
        let outcome = (|| -> Result<(), GitError> {
            self.run(
                &repo.top_level,
                &["read-tree", commit],
                &RunOptions { git_index_file: Some(&index_text), mutation: true, cancel, ..RunOptions::default() },
            )?;
            for batch in paths.chunks(16) {
                let mut args = vec!["check-attr", "--cached", "-z", "--all", "--"];
                args.extend(batch.iter().map(String::as_str));
                let result = self.run(
                    &repo.top_level,
                    &args,
                    &RunOptions { git_index_file: Some(&index_text), cancel, ..RunOptions::default() },
                )?;
                let fields: Vec<&str> = result.stdout.split('\0').collect();
                if fields.last() != Some(&"") || !(fields.len() - 1).is_multiple_of(3) {
                    return Err(GitError::new(
                        GitErrorCode::UnsupportedScope,
                        "The checkout attributes could not be verified safely.",
                    ));
                }
                for triple in fields[..fields.len() - 1].chunks(3) {
                    let (attribute, value) = (triple[1], triple[2]);
                    if attribute == "filter"
                        || attribute == "working-tree-encoding"
                        || (attribute == "ident" && value != "unset" && value != "unspecified")
                    {
                        return Err(GitError::new(
                            GitErrorCode::UnsupportedScope,
                            "Managed worktrees cannot safely estimate checkout filters, ident expansion or working-tree \
                             encodings. Use a checkout without these transformations.",
                        ));
                    }
                }
            }
            Ok(())
        })();
        let _ignored = std::fs::remove_file(&index);
        outcome?;
        Ok(bytes)
    }
}

/// Move a set-aside path back to its original place when that place is free (`restoreQuarantinedPath`).
fn put_back_path(set_aside: &Path, original: &Path) -> bool {
    if path_exists(original) {
        return false;
    }
    match std::fs::rename(set_aside, original) {
        Ok(()) => {
            if let Some(parent) = original.parent() {
                let _ignored = sync_directory(parent);
            }
            true
        }
        Err(_) => false,
    }
}

/// `putBack`: move the one existing set-aside candidate back; `None` when none exists.
fn put_back_first(candidates: &[PathBuf], original: &Path) -> Option<bool> {
    let moved: Vec<&PathBuf> = candidates.iter().filter(|candidate| path_exists(candidate)).collect();
    match moved.as_slice() {
        [] => None,
        [candidate] => Some(put_back_path(candidate, original)),
        _ => Some(false),
    }
}

/// Parse one `git ls-tree -rlz` record: `mode type object size\tpath` (`size` is `-` for links).
fn parse_ls_tree_record(record: &str) -> Option<(Option<i64>, String)> {
    let (metadata, path) = record.split_once('\t')?;
    let fields: Vec<&str> = metadata.split_whitespace().collect();
    if fields.len() != 4 {
        return None;
    }
    let kind = fields[1];
    let size = fields[3];
    if path.is_empty() {
        return None;
    }
    let size = match size {
        "-" => None,
        value => Some(value.parse::<i64>().ok()?),
    };
    if kind == "commit" && size.is_some() {
        return None;
    }
    Some((size, path.to_owned()))
}

/// Parse `git worktree list --porcelain -z` (`parseGitWorktrees`).
pub fn parse_git_worktrees(raw: &str, current_path: &Path) -> Vec<GitWorktree> {
    let mut worktrees = Vec::new();
    let mut next: Option<(PathBuf, String, Option<String>, bool, bool)> = None;
    let finish = |next: &mut Option<(PathBuf, String, Option<String>, bool, bool)>,
                  worktrees: &mut Vec<GitWorktree>| {
        if let Some((path, head, branch, bare, detached)) = next.take() {
            worktrees.push(GitWorktree { current: same_path(&path, current_path), path, head, branch, bare, detached });
        }
    };
    for record in raw.split('\0') {
        if record.is_empty() {
            finish(&mut next, &mut worktrees);
            continue;
        }
        let (key, value) = record.split_once(' ').unwrap_or((record, ""));
        match key {
            "worktree" => next = Some((PathBuf::from(value), String::new(), None, false, false)),
            "HEAD" => {
                if let Some(entry) = next.as_mut() {
                    entry.1 = value.to_owned();
                }
            }
            "branch" => {
                if let Some(entry) = next.as_mut() {
                    entry.2 = Some(value.strip_prefix("refs/heads/").unwrap_or(value).to_owned());
                }
            }
            "bare" => {
                if let Some(entry) = next.as_mut() {
                    entry.3 = true;
                }
            }
            "detached" => {
                if let Some(entry) = next.as_mut() {
                    entry.4 = true;
                }
            }
            _ => {}
        }
    }
    finish(&mut next, &mut worktrees);
    worktrees
}

/// Read the ownership token stored in a worktree's administrative directory.
pub fn read_ownership_token(worktree_git_dir: &Path) -> Option<String> {
    let token = read_bounded_no_follow(&worktree_git_dir.join(WORKTREE_OWNER_MARKER), 128, false).ok()?;
    let token = token.trim().to_owned();
    is_worktree_ownership_token(&token).then_some(token)
}

/// Unused-import guard for `Clone`/`Deserialize` at the crate root.
#[allow(dead_code)]
fn _journal_shape_is_serializable(journal: &WorktreeRemovalJournal) -> WorktreeRemovalJournal {
    journal.clone()
}
