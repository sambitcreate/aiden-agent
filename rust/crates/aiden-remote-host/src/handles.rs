//! `aiden-remote-opaque-handles.ts` and `aiden-remote-approved-roots.ts`: the opaque location,
//! cursor, selection and file handles Remote clients navigate with, their filesystem identity
//! checks, and the approved-root proof.
//!
//! Handles carry no path in their token: the store keeps the claims, and a token is bound to the
//! instance, device, approved root, policy revision, folder identity and expiry it was issued
//! under. Every lookup re-checks the folder, so a replaced, remounted or re-approved root fails
//! closed instead of authorizing a folder the phone never saw.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_remote_crypto::{OsRandom, RandomSource};
use aiden_remote_proto::ErrorCode;

use crate::error::HostError;

/// `AIDEN_REMOTE_ROOT_POLICY_REVISION`.
pub const ROOT_POLICY_REVISION: &str = "remote-browser-v1:no-hidden-system";

/// `AidenOpaqueHandleKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandleKind {
    /// `loc_`: an approved-root or folder location.
    Location,
    /// `cur_`: a directory page cursor.
    Cursor,
    /// `sel_`: a one-shot workspace selection.
    Selection,
    /// `file_`: a workspace file or directory entry.
    File,
}

impl HandleKind {
    /// The token prefix.
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Location => "loc",
            Self::Cursor => "cur",
            Self::Selection => "sel",
            Self::File => "file",
        }
    }
}

/// `AidenOpaqueHandleErrorCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleCode {
    /// Unknown or malformed.
    Invalid,
    /// Past its TTL.
    Expired,
    /// Another device's (or instance's) handle.
    WrongDevice,
    /// The approved root changed or was withdrawn.
    RootPolicyChanged,
    /// The folder changed identity since the handle was issued.
    FilesystemIdentityChanged,
    /// The path resolves outside its root.
    PathOutsideRoot,
    /// The store is full.
    Capacity,
}

impl HandleCode {
    /// The wire code.
    pub const fn error_code(self) -> ErrorCode {
        match self {
            Self::Invalid => ErrorCode::HandleInvalid,
            Self::Expired => ErrorCode::HandleExpired,
            Self::WrongDevice => ErrorCode::HandleWrongDevice,
            Self::RootPolicyChanged => ErrorCode::RootPolicyChanged,
            Self::FilesystemIdentityChanged => ErrorCode::FilesystemIdentityChanged,
            Self::PathOutsideRoot => ErrorCode::PathOutsideRoot,
            Self::Capacity => ErrorCode::HandleCapacity,
        }
    }

    /// `mapAidenOpaqueHandleError`'s status.
    pub const fn status(self) -> u16 {
        match self {
            Self::WrongDevice => 403,
            Self::Expired => 410,
            Self::Capacity => 429,
            Self::RootPolicyChanged | Self::FilesystemIdentityChanged | Self::PathOutsideRoot => 409,
            Self::Invalid => 400,
        }
    }

    /// `mapAidenOpaqueHandleError`'s message for `resourceKind`.
    pub const fn message(self, resource: HandleResource) -> &'static str {
        match (resource, self) {
            (HandleResource::File, Self::Expired) => "This file link expired. Refresh Files and try again.",
            (HandleResource::File, Self::Capacity) => "Aiden's file-handle capacity is temporarily full.",
            (HandleResource::File, _) => "This file link is no longer valid. Refresh Files and try again.",
            (HandleResource::FolderBrowser, Self::Expired) => {
                "This folder-browser link expired. Refresh the approved roots and try again."
            }
            (HandleResource::FolderBrowser, Self::Capacity) => {
                "Aiden's folder-browser handle capacity is temporarily full."
            }
            (HandleResource::FolderBrowser, _) => "This folder-browser link is no longer valid.",
        }
    }

    /// `mapAidenOpaqueHandleError`: the wire error.
    pub fn to_host_error(self, resource: HandleResource) -> HostError {
        let error = HostError::service(self.error_code(), self.message(resource), self.status());
        if self == Self::Capacity {
            if let HostError::Service(service) = error { HostError::Service(service.retryable()) } else { error }
        } else {
            error
        }
    }
}

/// `AidenOpaqueHandleResourceKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleResource {
    /// Workspace files.
    File,
    /// The approved-root browser.
    FolderBrowser,
}

/// One handle operation's failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0:?}")]
pub struct HandleError(pub HandleCode);

impl HandleError {
    /// `mapAidenOpaqueHandleError`.
    pub fn map(self, resource: HandleResource) -> HostError {
        self.0.to_host_error(resource)
    }
}

/// `AidenOpaqueHandleClaims`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HandleClaims {
    /// Instance.
    pub instance_id: String,
    /// Device.
    pub device_id: String,
    /// Owning workspace (`file` handles require it).
    pub workspace_id: Option<String>,
    /// Approved root.
    pub root_id: String,
    /// Root policy revision.
    pub policy_revision: String,
    /// Canonical root.
    pub canonical_root_path: String,
    /// Canonical target.
    pub canonical_path: String,
    /// Device number.
    pub filesystem_device: String,
    /// Inode.
    pub filesystem_inode: String,
    /// The confined workspace root's device (`file` handles issued by lazy pages).
    pub confined_root_device: Option<String>,
    /// The confined workspace root's inode.
    pub confined_root_inode: Option<String>,
    /// Expiry, epoch milliseconds.
    pub expires_at: i64,
    /// Directory depth from the root.
    pub depth: Option<u32>,
    /// Page snapshot the handle belongs to.
    pub snapshot_id: Option<String>,
    /// Cursor offset.
    pub cursor_offset: Option<u32>,
    /// Digest of the parent location token.
    pub parent_handle_digest: Option<String>,
    /// Path relative to the workspace root.
    pub display_path: Option<String>,
    /// `directory` or `file`.
    pub kind: Option<String>,
}

impl HandleClaims {
    /// `kind === "directory"`.
    pub fn is_directory(&self) -> bool {
        self.kind.as_deref() == Some("directory")
    }
}

/// `inspectAidenFilesystemIdentity`'s result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesystemIdentity {
    /// Canonical root.
    pub canonical_root_path: String,
    /// Canonical target.
    pub canonical_path: String,
    /// Device number.
    pub filesystem_device: String,
    /// Inode.
    pub filesystem_inode: String,
    /// `directory` or `file`.
    pub kind: String,
}

/// `isPathInside(root, candidate)` with `path.relative`'s semantics.
pub fn is_path_inside(root: &str, candidate: &str) -> bool {
    let root = Path::new(root);
    let candidate = Path::new(candidate);
    let Ok(relative) = candidate.strip_prefix(root) else {
        return false;
    };
    if relative.as_os_str().is_empty() {
        return true;
    }
    // `path.relative` returns a path without a leading separator only inside the tree; a `..`
    // component means the candidate is a sibling or ancestor.
    !relative.starts_with("..")
}

/// The filesystem seam, so tests can drive swaps deterministically.
pub trait HandleFilesystem: Send + Sync {
    /// `realpath`, following links.
    fn realpath(&self, path: &Path) -> Result<PathBuf, String>;
    /// `stat` with device, inode, directory flag and link count.
    fn stat(&self, path: &Path) -> Result<FileStat, String>;
    /// `lstat`: like [`HandleFilesystem::stat`] but never following a final symlink.
    fn lstat(&self, path: &Path) -> Result<FileStat, String> {
        self.stat(path)
    }
}

/// One `stat` answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStat {
    /// Device.
    pub device: u64,
    /// Inode.
    pub inode: u64,
    /// Directory.
    pub is_directory: bool,
    /// Hard links.
    pub links: u64,
}

/// The process filesystem.
pub struct SystemFilesystem;

impl HandleFilesystem for SystemFilesystem {
    fn realpath(&self, path: &Path) -> Result<PathBuf, String> {
        std::fs::canonicalize(path).map_err(|error| error.to_string())
    }

    fn stat(&self, path: &Path) -> Result<FileStat, String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
            Ok(FileStat {
                device: metadata.dev(),
                inode: metadata.ino(),
                is_directory: metadata.is_dir(),
                links: metadata.nlink(),
            })
        }
        #[cfg(not(unix))]
        {
            let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
            Ok(FileStat { device: 0, inode: 0, is_directory: metadata.is_dir(), links: 1 })
        }
    }

    fn lstat(&self, path: &Path) -> Result<FileStat, String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            let metadata = std::fs::symlink_metadata(path).map_err(|error| error.to_string())?;
            Ok(FileStat {
                device: metadata.dev(),
                inode: metadata.ino(),
                is_directory: metadata.is_dir(),
                links: metadata.nlink(),
            })
        }
        #[cfg(not(unix))]
        {
            self.stat(path)
        }
    }
}

/// `inspectAidenFilesystemIdentity(rootPath, candidatePath)`.
pub fn inspect_filesystem_identity(
    filesystem: &dyn HandleFilesystem,
    root_path: &str,
    candidate_path: &str,
) -> Result<FilesystemIdentity, HandleError> {
    let root = filesystem.realpath(Path::new(root_path)).map_err(|_| HandleError(HandleCode::Invalid))?;
    let candidate = filesystem.realpath(Path::new(candidate_path)).map_err(|_| HandleError(HandleCode::Invalid))?;
    let canonical_root_path = root.to_string_lossy().into_owned();
    let canonical_path = candidate.to_string_lossy().into_owned();
    if !is_path_inside(&canonical_root_path, &canonical_path) {
        return Err(HandleError(HandleCode::PathOutsideRoot));
    }
    let identity = filesystem.stat(&candidate).map_err(|_| HandleError(HandleCode::Invalid))?;
    // Another name for a multiply-linked regular file can live outside the root.
    if !identity.is_directory && identity.links != 1 {
        return Err(HandleError(HandleCode::PathOutsideRoot));
    }
    Ok(FilesystemIdentity {
        canonical_root_path,
        canonical_path,
        filesystem_device: identity.device.to_string(),
        filesystem_inode: identity.inode.to_string(),
        kind: if identity.is_directory { "directory".into() } else { "file".into() },
    })
}

/// `verifyApprovedRootIdentity(root, approvalStore)`: the live identity, or `None` when the root
/// must be reviewed again.
pub fn verify_approved_root_identity(
    filesystem: &dyn HandleFilesystem,
    root: &ApprovedRootView,
    approval_store: &str,
) -> Option<ApprovedRootIdentity> {
    let canonical = filesystem.realpath(Path::new(&root.folder_path)).ok()?;
    let metadata = filesystem.stat(Path::new(&root.folder_path)).ok()?;
    if canonical.to_string_lossy() != root.folder_path
        || !metadata.is_directory
        || metadata.inode.to_string() != root.inode
    {
        return None;
    }
    if metadata.device.to_string() != root.device {
        let store = filesystem.stat(Path::new(approval_store)).ok()?;
        if store.device != metadata.device {
            return None;
        }
    }
    Some(ApprovedRootIdentity {
        root: canonical.to_string_lossy().into_owned(),
        device: metadata.device.to_string(),
        inode: root.inode.clone(),
    })
}

/// The live identity of an approved root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedRootIdentity {
    /// Canonical root.
    pub root: String,
    /// Live device (may differ from the persisted one after a remount).
    pub device: String,
    /// Inode.
    pub inode: String,
}

/// `AidenRemoteApprovedRoot` as the browser reads it from the state document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovedRootView {
    /// Root id.
    pub id: String,
    /// Person-facing label.
    pub label: String,
    /// Canonical folder.
    pub folder_path: String,
    /// Persisted device.
    pub device: String,
    /// Persisted inode.
    pub inode: String,
    /// Policy revision.
    pub policy_revision: String,
    /// Created at.
    pub created_at: i64,
    /// Bots only.
    pub bots_only: bool,
}

impl ApprovedRootView {
    /// Reads a state-document `approvedRoots[]` entry.
    pub fn from_object(object: &aiden_json::Object) -> Option<Self> {
        let text = |key: &str| object.get(key).and_then(aiden_json::Value::as_str).map(str::to_owned);
        Some(Self {
            id: text("id")?,
            label: text("label").unwrap_or_default(),
            folder_path: text("folderPath")?,
            device: text("device")?,
            inode: text("inode")?,
            policy_revision: text("policyRevision").unwrap_or_default(),
            created_at: object.get("createdAt").and_then(aiden_json::Value::as_f64).map(|ms| ms as i64).unwrap_or(0),
            bots_only: object.get("botsOnly") == Some(&aiden_json::Value::Bool(true)),
        })
    }
}

fn digest(token: &str) -> String {
    crate::util::b64url(&crate::util::sha256(token.as_bytes()))
}

fn is_opaque_token_syntax(token: &str) -> bool {
    let Some((kind, rest)) = token.split_once('_') else {
        return false;
    };
    matches!(kind, "loc" | "cur" | "sel" | "file")
        && rest.len() == 43
        && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `AidenOpaqueHandleIssueOptions`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueOptions {
    /// Scope of the listing that issued this handle.
    pub listing: Option<String>,
    /// Generation of a lazy directory listing (`snapshotId`).
    pub generation: Option<String>,
    /// A lazy `children()` file or cursor handle.
    pub lazy_page: bool,
    /// A reserved or saved document handle.
    pub protected_document: bool,
}

/// `AidenOpaqueHandleResolveOptions`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResolveOptions {
    /// Remove the handle (a one-shot selection).
    pub consume: bool,
    /// Override the clock.
    pub now: Option<i64>,
    /// Directory/cursor navigation does not promote the handle to an opened document.
    pub navigation: bool,
}

#[derive(Debug, Clone)]
struct StoredHandle {
    kind: HandleKind,
    claims: HandleClaims,
    listing: Option<String>,
    generation: Option<String>,
    lazy_page: bool,
    superseded: bool,
    protected_document: bool,
}

const DEFAULT_MAX_ENTRIES: usize = 10_000;
const DEFAULT_MAX_ENTRIES_PER_DEVICE: usize = 5_000;
const SWEEP_INTERVAL_MS: i64 = 60_000;

struct Inner {
    handles: indexmap::IndexMap<String, StoredHandle>,
    device_counts: HashMap<String, usize>,
    listings: HashMap<String, indexmap::IndexSet<String>>,
    generations: HashMap<String, indexmap::IndexSet<String>>,
    device_reclaimable: HashMap<String, indexmap::IndexSet<String>>,
    device_lazy_lru: HashMap<String, indexmap::IndexSet<String>>,
    in_flight: HashMap<String, usize>,
    next_sweep_at: i64,
    last_sweep_at: i64,
}

/// `AidenOpaqueHandleStore`.
pub struct HandleStore {
    inner: Mutex<Inner>,
    max_entries: usize,
    max_entries_per_device: usize,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    random: Arc<dyn RandomSource>,
}

impl std::fmt::Debug for HandleStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandleStore").field("max_entries", &self.max_entries).finish_non_exhaustive()
    }
}

fn lock(inner: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(PoisonError::into_inner)
}

impl HandleStore {
    /// A store with the default limits and the system clock.
    pub fn new() -> Self {
        Self::with_options(
            DEFAULT_MAX_ENTRIES,
            DEFAULT_MAX_ENTRIES_PER_DEVICE,
            Arc::new(now_millis),
            Arc::new(OsRandom),
        )
    }

    /// A store with explicit limits, clock and randomness (tests, and a host's own clock).
    pub fn with_options(
        max_entries: usize,
        max_entries_per_device: usize,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
        random: Arc<dyn RandomSource>,
    ) -> Self {
        let max_entries = max_entries.max(1);
        let max_entries_per_device = max_entries.min(max_entries_per_device.max(1));
        Self {
            inner: Mutex::new(Inner {
                handles: indexmap::IndexMap::new(),
                device_counts: HashMap::new(),
                listings: HashMap::new(),
                generations: HashMap::new(),
                device_reclaimable: HashMap::new(),
                device_lazy_lru: HashMap::new(),
                in_flight: HashMap::new(),
                next_sweep_at: i64::MIN,
                last_sweep_at: i64::MIN,
            }),
            max_entries,
            max_entries_per_device,
            now,
            random,
        }
    }

    fn is_protected(inner: &Inner, key: &str, stored: &StoredHandle) -> bool {
        stored.protected_document || inner.in_flight.get(key).is_some_and(|count| *count > 0)
    }

    fn remove(inner: &mut Inner, key: &str) {
        let Some(stored) = inner.handles.shift_remove(key) else {
            return;
        };
        let device_id = stored.claims.device_id.clone();
        remove_from_set(&mut inner.device_reclaimable, &device_id, key);
        remove_from_set(&mut inner.device_lazy_lru, &device_id, key);
        if let Some(count) = inner.device_counts.get(&device_id) {
            if *count > 1 {
                inner.device_counts.insert(device_id, count - 1);
            } else {
                inner.device_counts.remove(&device_id);
            }
        }
        if let Some(listing) = &stored.listing {
            remove_from_set(&mut inner.listings, listing, key);
        }
        if let Some(generation) = &stored.generation {
            remove_from_set(&mut inner.generations, generation, key);
        }
    }

    fn sweep(&self, inner: &mut Inner, now: i64) {
        let mut skipped_in_flight = false;
        let expired: Vec<String> = inner
            .handles
            .iter()
            .filter(|(_, stored)| stored.claims.expires_at <= now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in expired {
            if inner.in_flight.get(&key).is_some_and(|count| *count > 0) {
                skipped_in_flight = true;
                continue;
            }
            Self::remove(inner, &key);
        }
        if !skipped_in_flight {
            inner.last_sweep_at = now;
            inner.next_sweep_at = now + SWEEP_INTERVAL_MS;
        }
    }

    fn full(&self, inner: &Inner, device_id: &str) -> bool {
        inner.handles.len() >= self.max_entries
            || inner.device_counts.get(device_id).copied().unwrap_or(0) >= self.max_entries_per_device
    }

    fn make_room(&self, inner: &mut Inner, now: i64, device_id: &str) -> Result<(), HandleError> {
        if !self.full(inner, device_id) {
            return Ok(());
        }
        if now > inner.last_sweep_at {
            self.sweep(inner, now);
        }
        if !self.full(inner, device_id) {
            return Ok(());
        }
        let superseded: Vec<String> =
            inner.device_reclaimable.get(device_id).map(|set| set.iter().cloned().collect()).unwrap_or_default();
        for key in superseded {
            let Some(stored) = inner.handles.get(&key) else {
                remove_from_set(&mut inner.device_reclaimable, device_id, &key);
                continue;
            };
            if Self::is_protected(inner, &key, stored) {
                continue;
            }
            Self::remove(inner, &key);
            if !self.full(inner, device_id) {
                return Ok(());
            }
        }
        let lazy: Vec<String> =
            inner.device_lazy_lru.get(device_id).map(|set| set.iter().cloned().collect()).unwrap_or_default();
        for key in lazy {
            let Some(stored) = inner.handles.get(&key) else {
                remove_from_set(&mut inner.device_lazy_lru, device_id, &key);
                continue;
            };
            if Self::is_protected(inner, &key, stored) {
                continue;
            }
            Self::remove(inner, &key);
            if !self.full(inner, device_id) {
                return Ok(());
            }
        }
        if self.full(inner, device_id) {
            return Err(HandleError(HandleCode::Capacity));
        }
        Ok(())
    }

    /// `pin(token)`: protects a handle while an operation is in flight.
    pub fn pin(self: &Arc<Self>, token: Option<&str>) -> Pin {
        let Some(token) = token.filter(|token| is_opaque_token_syntax(token)) else {
            return Pin::empty();
        };
        let key = digest(token);
        let mut inner = lock(&self.inner);
        *inner.in_flight.entry(key.clone()).or_insert(0) += 1;
        Pin { store: Some(Arc::clone(self)), key, released: false }
    }

    /// `issue(kind, claims, options)`.
    pub fn issue(
        &self,
        kind: HandleKind,
        claims: &HandleClaims,
        options: &IssueOptions,
    ) -> Result<String, HandleError> {
        let now = (self.now)();
        if claims.expires_at <= now {
            return Err(HandleError(HandleCode::Expired));
        }
        if kind == HandleKind::File && claims.workspace_id.is_none() {
            return Err(HandleError(HandleCode::Invalid));
        }
        let mut inner = lock(&self.inner);
        if now >= inner.next_sweep_at {
            self.sweep(&mut inner, now);
        }
        self.make_room(&mut inner, now, &claims.device_id)?;
        let random = self.random.bytes(32).map_err(|_| HandleError(HandleCode::Invalid))?;
        let token = format!("{}_{}", kind.prefix(), crate::util::b64url(&random));
        let key = digest(&token);
        inner.handles.insert(
            key.clone(),
            StoredHandle {
                kind,
                claims: claims.clone(),
                listing: options.listing.clone(),
                generation: options.generation.clone(),
                lazy_page: options.lazy_page,
                superseded: false,
                protected_document: options.protected_document,
            },
        );
        *inner.device_counts.entry(claims.device_id.clone()).or_insert(0) += 1;
        if let Some(listing) = &options.listing {
            inner.listings.entry(listing.clone()).or_default().insert(key.clone());
        }
        if let Some(generation) = &options.generation {
            inner.generations.entry(generation.clone()).or_default().insert(key.clone());
        }
        if options.lazy_page && !options.protected_document {
            inner.device_lazy_lru.entry(claims.device_id.clone()).or_default().insert(key);
        }
        Ok(token)
    }

    fn mark_superseded(inner: &mut Inner, key: &str) {
        let Some(stored) = inner.handles.get_mut(key) else {
            return;
        };
        stored.superseded = true;
        let device_id = stored.claims.device_id.clone();
        let protected = stored.protected_document;
        remove_from_set(&mut inner.device_lazy_lru, &device_id, key);
        if !protected {
            inner.device_reclaimable.entry(device_id).or_default().insert(key.to_owned());
        }
    }

    /// `supersedeListing(listing)`.
    pub fn supersede_listing(&self, listing: &str) {
        let mut inner = lock(&self.inner);
        let Some(issued) = inner.listings.remove(listing) else {
            return;
        };
        for key in issued {
            if let Some(stored) = inner.handles.get(&key)
                && let Some(generation) = &stored.generation
            {
                let generation = generation.clone();
                remove_from_set(&mut inner.generations, &generation, &key);
            }
            Self::mark_superseded(&mut inner, &key);
        }
    }

    /// `retireGeneration(generation)`.
    pub fn retire_generation(&self, generation: &str) {
        let mut inner = lock(&self.inner);
        let Some(issued) = inner.generations.remove(generation) else {
            return;
        };
        for key in issued {
            if let Some(stored) = inner.handles.get(&key)
                && let Some(listing) = &stored.listing
            {
                let listing = listing.clone();
                remove_from_set(&mut inner.listings, &listing, &key);
            }
            Self::mark_superseded(&mut inner, &key);
        }
    }

    /// `updateReservedFileIdentity(token, device, inode)`.
    pub fn update_reserved_file_identity(&self, token: &str, device: &str, inode: &str) -> Result<(), HandleError> {
        let mut inner = lock(&self.inner);
        let key = digest(token);
        let Some(stored) = inner.handles.get_mut(&key).filter(|stored| stored.kind == HandleKind::File) else {
            return Err(HandleError(HandleCode::Invalid));
        };
        stored.claims.filesystem_device = device.to_owned();
        stored.claims.filesystem_inode = inode.to_owned();
        stored.protected_document = true;
        let device_id = stored.claims.device_id.clone();
        remove_from_set(&mut inner.device_reclaimable, &device_id, &key);
        remove_from_set(&mut inner.device_lazy_lru, &device_id, &key);
        Ok(())
    }

    /// `discard(token)`.
    pub fn discard(&self, token: &str) {
        let mut inner = lock(&self.inner);
        Self::remove(&mut inner, &digest(token));
    }

    /// `claimsFor(token, expectedKind)`.
    pub fn claims_for(&self, token: &str, expected_kind: HandleKind) -> Result<HandleClaims, HandleError> {
        let prefix = expected_kind.prefix();
        let valid = token.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('_')).is_some_and(|rest| {
            rest.len() == 43 && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        });
        if !valid {
            return Err(HandleError(HandleCode::Invalid));
        }
        let key = digest(token);
        let now = (self.now)();
        let mut inner = lock(&self.inner);
        let Some(stored) = inner.handles.get(&key) else {
            return Err(HandleError(HandleCode::Invalid));
        };
        if stored.kind != expected_kind {
            return Err(HandleError(HandleCode::Invalid));
        }
        if stored.claims.expires_at <= now {
            Self::remove(&mut inner, &key);
            return Err(HandleError(HandleCode::Expired));
        }
        Ok(stored.claims.clone())
    }

    /// `resolve(token, expectedKind, current, options)`.
    pub fn resolve(
        &self,
        token: &str,
        expected_kind: HandleKind,
        current: &HandleClaims,
        options: ResolveOptions,
    ) -> Result<HandleClaims, HandleError> {
        let prefix = expected_kind.prefix();
        let valid = token.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('_')).is_some_and(|rest| {
            rest.len() == 43 && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        });
        if !valid {
            return Err(HandleError(HandleCode::Invalid));
        }
        let key = digest(token);
        let now = options.now.unwrap_or_else(|| (self.now)());
        let mut inner = lock(&self.inner);
        let Some(stored) = inner.handles.get(&key) else {
            return Err(HandleError(HandleCode::Invalid));
        };
        if stored.kind != expected_kind {
            return Err(HandleError(HandleCode::Invalid));
        }
        let claims = stored.claims.clone();
        if now >= claims.expires_at {
            Self::remove(&mut inner, &key);
            return Err(HandleError(HandleCode::Expired));
        }
        if claims.instance_id != current.instance_id || claims.device_id != current.device_id {
            return Err(HandleError(HandleCode::WrongDevice));
        }
        if expected_kind == HandleKind::File
            && (claims.workspace_id.is_none()
                || current.workspace_id.is_none()
                || claims.workspace_id != current.workspace_id)
        {
            return Err(HandleError(HandleCode::RootPolicyChanged));
        }
        if claims.root_id != current.root_id || claims.policy_revision != current.policy_revision {
            return Err(HandleError(HandleCode::RootPolicyChanged));
        }
        if !is_path_inside(&current.canonical_root_path, &current.canonical_path) {
            return Err(HandleError(HandleCode::PathOutsideRoot));
        }
        if claims.canonical_root_path != current.canonical_root_path
            || claims.canonical_path != current.canonical_path
            || claims.filesystem_device != current.filesystem_device
            || claims.filesystem_inode != current.filesystem_inode
            || claims.confined_root_device != current.confined_root_device
            || claims.confined_root_inode != current.confined_root_inode
            || claims.kind != current.kind
            || claims.depth != current.depth
            || claims.snapshot_id != current.snapshot_id
            || claims.cursor_offset != current.cursor_offset
            || claims.parent_handle_digest != current.parent_handle_digest
            || claims.display_path != current.display_path
        {
            return Err(HandleError(HandleCode::FilesystemIdentityChanged));
        }
        if options.consume {
            Self::remove(&mut inner, &key);
            return Ok(claims);
        }
        if options.navigation {
            let Some(stored) = inner.handles.get_mut(&key) else {
                return Err(HandleError(HandleCode::Invalid));
            };
            if stored.lazy_page && !stored.protected_document && !stored.superseded {
                let device_id = claims.device_id.clone();
                let lru = inner.device_lazy_lru.entry(device_id).or_default();
                lru.shift_remove(&key);
                lru.insert(key.clone());
            }
        } else {
            if let Some(stored) = inner.handles.get_mut(&key) {
                stored.protected_document = true;
            }
            let device_id = claims.device_id.clone();
            remove_from_set(&mut inner.device_reclaimable, &device_id, &key);
            remove_from_set(&mut inner.device_lazy_lru, &device_id, &key);
        }
        Ok(claims)
    }

    /// `consumeSelection(token, current, create, now)`: resolves and removes the token, then
    /// returns what `create` makes of the claims.
    pub fn consume_selection<T>(
        &self,
        token: &str,
        current: &HandleClaims,
        now: i64,
        create: impl FnOnce(&HandleClaims) -> Result<T, HandleError>,
    ) -> Result<T, HandleError> {
        if current.kind.as_deref() != Some("directory") {
            return Err(HandleError(HandleCode::Invalid));
        }
        let claims = self.resolve(
            token,
            HandleKind::Selection,
            current,
            ResolveOptions { consume: true, now: Some(now), navigation: false },
        )?;
        create(&claims)
    }

    /// `storedTokenMaterialForTesting()`.
    pub fn stored_token_material(&self) -> Vec<String> {
        lock(&self.inner).handles.keys().cloned().collect()
    }

    /// `beginBatch(pinnedTokens)`.
    pub fn begin_batch(self: &Arc<Self>, pinned: Vec<Option<String>>) -> HandleBatch {
        let mut pins = Vec::new();
        for token in &pinned {
            pins.push(self.pin(token.as_deref()));
        }
        HandleBatch {
            store: Arc::clone(self),
            pins,
            issued: Vec::new(),
            issued_pins: Vec::new(),
            committed: false,
            disposed: false,
        }
    }
}

impl Default for HandleStore {
    fn default() -> Self {
        Self::new()
    }
}

/// `AidenOpaqueHandleStore.pin`'s release handle.
pub struct Pin {
    store: Option<Arc<HandleStore>>,
    key: String,
    released: bool,
}

impl Pin {
    fn empty() -> Self {
        Self { store: None, key: String::new(), released: true }
    }

    /// Releases the pin.
    pub fn release(self) {
        drop(self);
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        if let Some(store) = &self.store {
            let mut inner = lock(&store.inner);
            let count = inner.in_flight.get(&self.key).copied().unwrap_or(0);
            if count > 1 {
                inner.in_flight.insert(self.key.clone(), count - 1);
            } else {
                inner.in_flight.remove(&self.key);
            }
        }
    }
}

/// `AidenOpaqueHandleBatch`.
pub struct HandleBatch {
    store: Arc<HandleStore>,
    #[allow(dead_code, reason = "pins are held for the batch's lifetime")]
    pins: Vec<Pin>,
    issued: Vec<String>,
    issued_pins: Vec<Pin>,
    committed: bool,
    disposed: bool,
}

impl HandleBatch {
    /// `issue(kind, claims, options)`.
    pub fn issue(
        &mut self,
        kind: HandleKind,
        claims: &HandleClaims,
        options: &IssueOptions,
    ) -> Result<String, HandleError> {
        if self.disposed || self.committed {
            return Err(HandleError(HandleCode::Invalid));
        }
        let token = self.store.issue(kind, claims, options)?;
        self.issued_pins.push(self.store.pin(Some(&token)));
        self.issued.push(token.clone());
        Ok(token)
    }

    /// `commit()`.
    pub fn commit(&mut self) {
        if self.disposed {
            return;
        }
        self.committed = true;
        self.issued_pins.clear();
        self.pins.clear();
    }

    /// `dispose()`.
    pub fn dispose(&mut self) {
        if self.disposed {
            return;
        }
        self.disposed = true;
        self.issued_pins.clear();
        self.pins.clear();
        if !self.committed {
            for token in std::mem::take(&mut self.issued) {
                self.store.discard(&token);
            }
        }
    }
}

fn remove_from_set(index: &mut HashMap<String, indexmap::IndexSet<String>>, key: &str, value: &str) {
    if let Some(set) = index.get_mut(key) {
        set.shift_remove(value);
        if set.is_empty() {
            index.remove(key);
        }
    }
}

/// The system clock in epoch milliseconds.
pub fn now_millis() -> i64 {
    use aiden_core::Clock as _;
    aiden_core::SystemClock::new().now_ms()
}

/// A pinned clock for tests (`now: () => value`).
#[derive(Debug, Default)]
pub struct ManualClock {
    current: AtomicI64,
}

impl ManualClock {
    /// A clock at `start`.
    pub fn new(start: i64) -> Arc<Self> {
        Arc::new(Self { current: AtomicI64::new(start) })
    }

    /// `now()`.
    pub fn now(&self) -> i64 {
        self.current.load(Ordering::SeqCst)
    }

    /// `advance(ms)`.
    pub fn advance(&self, ms: i64) {
        self.current.fetch_add(ms, Ordering::SeqCst);
    }

    /// `set(ms)`.
    pub fn set(&self, ms: i64) {
        self.current.store(ms, Ordering::SeqCst);
    }

    /// The `now` function.
    pub fn function(self: &Arc<Self>) -> Arc<dyn Fn() -> i64 + Send + Sync> {
        let clock = Arc::clone(self);
        Arc::new(move || clock.now())
    }
}

/// `rebindAidenFileHandleToSavedFile`: adopt only the inode the save installed; otherwise the
/// handle authorizes nothing.
pub fn rebind_file_handle_to_saved_file(
    handles: &HandleStore,
    filesystem: &dyn HandleFilesystem,
    token: &str,
    root_path: &str,
    display_path: &str,
    saved: (&str, &str),
) {
    let rebound = (|| -> Result<bool, HandleError> {
        let stored = handles.claims_for(token, HandleKind::File)?;
        let target = Path::new(root_path).join(display_path);
        let installed = inspect_filesystem_identity(filesystem, root_path, &target.to_string_lossy())?;
        Ok(installed.kind == "file"
            && installed.canonical_root_path == stored.canonical_root_path
            && installed.canonical_path == stored.canonical_path
            && installed.filesystem_device == saved.0
            && installed.filesystem_inode == saved.1)
    })()
    .unwrap_or(false);
    // TS: a rebind that throws falls through to the discard, like an unbound save.
    if !rebound || handles.update_reserved_file_identity(token, saved.0, saved.1).is_err() {
        handles.discard(token);
    }
}
