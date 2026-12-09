//! `main/services/aiden-remote-approved-roots.ts`: approving, re-approving and removing the
//! folders paired devices may browse.
//!
//! The inventory rules live here, not in the state document: a root is canonicalized, its live
//! filesystem identity is persisted, overlapping roots are refused, the entire home folder needs a
//! separate local confirmation, and a Bot-only root becomes visible to phones only through
//! `approveRootForPhones` (which keeps the same id and drops the Bot grant receipt).
//!
//! Every mutation and the phone approval share one inventory lock, exactly like the TS
//! `withInventoryLock` tail, so two approvals cannot both pass the overlap check.

use std::path::Path;
use std::sync::Arc;

use aiden_remote_crypto::RandomSource;

use crate::error::{HostError, HostResult};
use crate::handles::{FileStat, HandleFilesystem, ROOT_POLICY_REVISION, is_path_inside};
use crate::state::ApprovedRoot;
use crate::util::BoxFut;

/// `AIDEN_REMOTE_ROOT_POLICY_REVISION` (the same constant the browser reads).
pub const AIDEN_REMOTE_ROOT_POLICY_REVISION: &str = ROOT_POLICY_REVISION;

/// `MAX_APPROVED_ROOT_PATH_BYTES` (`Buffer.byteLength(selectedPath, "utf8") > 4_096`).
pub const MAX_APPROVED_ROOT_PATH_BYTES: usize = 4_096;

/// An optional `assertCurrent` fence the caller checks before the inventory decides.
pub type AssertCurrent = Arc<dyn Fn() -> HostResult<()> + Send + Sync>;

/// A persisted approved root's identity, as `verifyApprovedRootIdentity` takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedRootIdentityProof {
    /// Canonical folder.
    pub folder_path: String,
    /// Persisted device.
    pub device: String,
    /// Persisted inode.
    pub inode: String,
}

/// The state document operations the service needs (`snapshot`, `addApprovedRoot`,
/// `approveRootForPhones`, `removeApprovedRoot`).
pub trait ApprovedRootStore: Send + Sync {
    /// `state.snapshot().approvedRoots`.
    fn roots(&self) -> BoxFut<'_, HostResult<Vec<ApprovedRoot>>>;
    /// `state.addApprovedRoot(root, assertCurrent)`.
    fn add(&self, root: ApprovedRoot, assert_current: Option<AssertCurrent>) -> BoxFut<'_, HostResult<()>>;
    /// `state.approveRootForPhones(rootId)`.
    fn approve_for_phones(&self, root_id: String) -> BoxFut<'_, HostResult<ApprovedRoot>>;
    /// `state.removeApprovedRoot(rootId, ownedBy)`.
    fn remove(&self, root_id: String, owned_by: Option<String>) -> BoxFut<'_, HostResult<bool>>;
}

impl ApprovedRootStore for crate::state::StateRegistry {
    fn roots(&self) -> BoxFut<'_, HostResult<Vec<ApprovedRoot>>> {
        Box::pin(async move {
            let document = self.snapshot().await?;
            Ok(document.approved_roots.iter().filter_map(ApprovedRoot::from_object).collect())
        })
    }

    fn add(&self, root: ApprovedRoot, assert_current: Option<AssertCurrent>) -> BoxFut<'_, HostResult<()>> {
        Box::pin(async move {
            let check = move || assert_current.as_ref().map_or(Ok(()), |assert| assert());
            self.add_approved_root(&root, &check).await
        })
    }

    fn approve_for_phones(&self, root_id: String) -> BoxFut<'_, HostResult<ApprovedRoot>> {
        Box::pin(async move { self.approve_root_for_phones(&root_id).await })
    }

    fn remove(&self, root_id: String, owned_by: Option<String>) -> BoxFut<'_, HostResult<bool>> {
        Box::pin(async move { self.remove_approved_root(&root_id, owned_by.as_deref()).await })
    }
}

/// `addLocalFolder`'s options.
#[derive(Default, Clone)]
pub struct AddFolderOptions {
    /// `confirmHomeDirectory`: the person approved their whole home folder.
    pub confirm_home_directory: bool,
    /// `botsOnly`: a Bot-scoped grant, invisible to phones until approved for them.
    pub bots_only: bool,
    /// `operationId`: the Bot grant operation that owns this root.
    pub operation_id: Option<String>,
    /// `rootId`: a caller-chosen id (compensation reuses the id it pre-registered).
    pub root_id: Option<String>,
    /// `expectedIdentity`: the folder identity the picker inspected.
    pub expected_identity: Option<(String, String)>,
    /// `assertCurrent`: the caller's revision fence.
    pub assert_current: Option<AssertCurrent>,
}

impl std::fmt::Debug for AddFolderOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddFolderOptions")
            .field("confirm_home_directory", &self.confirm_home_directory)
            .field("bots_only", &self.bots_only)
            .field("operation_id", &self.operation_id)
            .field("root_id", &self.root_id)
            .field("expected_identity", &self.expected_identity)
            .field("has_assert_current", &self.assert_current.is_some())
            .finish()
    }
}

/// `AidenRemoteApprovedRootService`.
pub struct ApprovedRootService {
    store: Arc<dyn ApprovedRootStore>,
    filesystem: Arc<dyn HandleFilesystem>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    random: Arc<dyn RandomSource>,
    home_directory: Arc<dyn Fn() -> String + Send + Sync>,
    inventory: tokio::sync::Mutex<()>,
}

impl ApprovedRootService {
    /// A service over `store` and the live filesystem.
    pub fn new(
        store: Arc<dyn ApprovedRootStore>,
        filesystem: Arc<dyn HandleFilesystem>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
        random: Arc<dyn RandomSource>,
        home_directory: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self { store, filesystem, now, random, home_directory, inventory: tokio::sync::Mutex::new(()) }
    }

    /// `addLocalFolder(selectedPath, options)`.
    pub async fn add_local_folder(&self, selected_path: &str, options: AddFolderOptions) -> HostResult<ApprovedRoot> {
        let _guard = self.inventory.lock().await;
        self.add_folder_unlocked(selected_path, options).await
    }

    /// `removeLocalRoot(rootId, ownedBy?)`.
    pub async fn remove_local_root(&self, root_id: &str, owned_by: Option<&str>) -> HostResult<bool> {
        let _guard = self.inventory.lock().await;
        self.store.remove(root_id.to_owned(), owned_by.map(str::to_owned)).await
    }

    /// `withInventoryLock`: runs `action` while no other inventory change can interleave. Nested
    /// callers must use the `*_unlocked` methods (a Rust future cannot carry the TS
    /// `AsyncLocalStorage` re-entrancy flag).
    pub async fn with_inventory_lock<T>(&self, action: impl std::future::Future<Output = T>) -> T {
        let _guard = self.inventory.lock().await;
        action.await
    }

    /// The live identity `verifyApprovedRootIdentity` proves for `root`.
    pub fn verify_root(
        &self,
        root: &ApprovedRootIdentityProof,
        approval_store: &str,
    ) -> Option<crate::handles::ApprovedRootIdentity> {
        let view = crate::handles::ApprovedRootView {
            folder_path: root.folder_path.clone(),
            device: root.device.clone(),
            inode: root.inode.clone(),
            ..crate::handles::ApprovedRootView::default()
        };
        crate::handles::verify_approved_root_identity(&*self.filesystem, &view, approval_store)
    }

    fn stat(&self, path: &str) -> Result<FileStat, HostError> {
        self.filesystem.stat(Path::new(path)).map_err(HostError::msg)
    }

    async fn add_folder_unlocked(&self, selected_path: &str, options: AddFolderOptions) -> HostResult<ApprovedRoot> {
        if !Path::new(selected_path).is_absolute() || selected_path.len() > MAX_APPROVED_ROOT_PATH_BYTES {
            return Err(HostError::msg("Select an absolute local folder."));
        }
        let canonical =
            self.filesystem.realpath(Path::new(selected_path)).map_err(HostError::msg)?.to_string_lossy().into_owned();
        let metadata = self.stat(&canonical)?;
        if !metadata.is_directory {
            return Err(HostError::msg("The approved root must be a directory."));
        }
        if let Some((device, inode)) = &options.expected_identity
            && (canonical != selected_path
                || device != &metadata.device.to_string()
                || inode != &metadata.inode.to_string())
        {
            return Err(HostError::msg("That folder changed. Ask for access again."));
        }
        if Path::new(&canonical).parent().is_none() {
            return Err(HostError::msg("The filesystem root cannot be approved for remote browsing."));
        }
        let home = self
            .filesystem
            .realpath(Path::new(&(self.home_directory)()))
            .map_err(HostError::msg)?
            .to_string_lossy()
            .into_owned();
        if canonical == home && !options.confirm_home_directory {
            return Err(HostError::msg("Approving the entire home directory requires local confirmation."));
        }

        let existing = self.store.roots().await?;
        if let Some(exact) = existing.iter().find(|root| root.folder_path == canonical) {
            if exact.device != metadata.device.to_string() || exact.inode != metadata.inode.to_string() {
                return Err(HostError::msg("That folder changed. Approve it again in Settings."));
            }
            if let Some(assert) = &options.assert_current {
                assert()?;
            }
            if !options.bots_only && exact.bots_only {
                return self.store.approve_for_phones(exact.id.clone()).await;
            }
            return Ok(exact.clone());
        }
        let overlapping: Vec<&ApprovedRoot> =
            existing.iter().filter(|root| options.bots_only || !root.bots_only).collect();
        if overlapping.iter().any(|root| is_path_inside(&root.folder_path, &canonical)) {
            return Err(HostError::msg("This folder is already covered by an approved root."));
        }
        if overlapping.iter().any(|root| is_path_inside(&canonical, &root.folder_path)) {
            return Err(HostError::msg("This folder would overlap an existing approved root."));
        }

        let id = match &options.root_id {
            Some(id) => id.clone(),
            None => {
                let bytes =
                    self.random.bytes(24).map_err(|_| HostError::msg("Aiden could not read secure randomness."))?;
                format!("root_{}", crate::util::b64url(&bytes))
            }
        };
        let export = ApprovedRoot {
            id,
            label: display_label(&canonical),
            folder_path: canonical,
            device: metadata.device.to_string(),
            inode: metadata.inode.to_string(),
            policy_revision: AIDEN_REMOTE_ROOT_POLICY_REVISION.to_owned(),
            created_at: (self.now)(),
            bots_only: options.bots_only,
            bot_grant_operation_id: options.bots_only.then(|| options.operation_id.clone()).flatten(),
        };
        if let Some(assert) = &options.assert_current {
            assert()?;
        }
        self.store.add(export.clone(), options.assert_current.clone()).await?;
        Ok(export)
    }
}

/// `displayLabel`: the folder's basename, or the path itself when it has none.
pub fn display_label(folder_path: &str) -> String {
    Path::new(folder_path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| folder_path.to_owned())
}
