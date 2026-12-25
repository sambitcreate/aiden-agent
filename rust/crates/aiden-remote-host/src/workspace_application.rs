//! For the desktop and `aiden serve`: the portable adapters the Remote host's workspace, file,
//! Git and host-feed surfaces run over. Both apps share `config.json`, the state registry and
//! the Git summary cache, so the adapters live here instead of being copied into each binary.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_git::{
    CancelToken, CommitInput, CommitResult, Comparison, ComparisonDiffInput, DiffInput, FileDiff, GitBranches,
    GitReview, PushCapability, PushInput, PushResult, WorktreeListEntry,
};
use aiden_json::{Object, Value};
use aiden_remote_crypto::RandomSource;
use aiden_remote_proto::ErrorCode;

use crate::error::{HostError, HostResult};
use crate::files::{FilesApplication, WorkspaceEnvironmentStore, WorkspaceOwnerRegistry};
use crate::git::{CheckBranches, GitApplication, map_git_error};
use crate::host_feed::{HostFeedSource, HostFeedState};
use crate::state::StateRegistry;
use crate::util::BoxFut;
use crate::workspaces::{
    CloneFile, ConsumedSelection, WorkspaceApplicationPort, WorkspaceClonePort, WorkspaceSelectionPort,
    project_workspace,
};

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn store_error(error: impl std::fmt::Display) -> HostError {
    HostError::msg(error.to_string())
}

fn io_error(context: &str, error: std::io::Error) -> HostError {
    HostError::msg(format!("{context}: {error}"))
}

/// `createWorkspaceApplicationService` over the portable `config.json` store.
pub struct PortableWorkspaceApplication {
    stores: Arc<PortableConfigStores>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    home: PathBuf,
}

impl PortableWorkspaceApplication {
    /// An application over `stores`.
    pub fn new(
        stores: Arc<PortableConfigStores>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        home: PathBuf,
    ) -> Self {
        Self { stores, ids, clock, home }
    }

    fn scratch_root(&self) -> PathBuf {
        self.home.join("aiden")
    }
}

impl WorkspaceApplicationPort for PortableWorkspaceApplication {
    fn list(&self) -> HostResult<Vec<Object>> {
        Ok(self
            .stores
            .list_workspaces()
            .map_err(store_error)?
            .into_iter()
            .filter_map(|workspace| workspace.as_object().cloned())
            .collect())
    }

    fn get(&self, workspace_id: &str) -> HostResult<Option<Object>> {
        Ok(self
            .stores
            .get_workspace(workspace_id)
            .map_err(store_error)?
            .and_then(|workspace| workspace.as_object().cloned()))
    }

    fn create(&self, name: &str, permission: &str) -> BoxFut<'_, HostResult<Object>> {
        let result = self
            .stores
            .create_workspace(&self.ids.uuid(), Some(name), Some(permission))
            .map_err(store_error)
            .and_then(|saved| saved.as_object().cloned().ok_or_else(|| HostError::msg("Invalid workspace.")));
        Box::pin(async move { result })
    }

    fn create_scratch(&self) -> BoxFut<'_, HostResult<Object>> {
        let result = (|| -> HostResult<Object> {
            let root = self.scratch_root();
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt as _;
                builder.mode(0o700);
            }
            builder.create(&root).map_err(|error| io_error("scratch root", error))?;
            let words = scratch_words();
            let token = self.ids.uuid();
            let bytes = aiden_fs::sha256::sha256(format!("{token}:scratch").as_bytes());
            let name = format!(
                "{}-{}-{}",
                words.0[usize::from(bytes[0]) % words.0.len()],
                words.1[usize::from(bytes[1]) % words.1.len()],
                words.2[usize::from(bytes[2]) % words.2.len()],
            );
            let folder = root.join(&name);
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt as _;
                builder.mode(0o700);
            }
            builder.create(&folder).map_err(|error| io_error("scratch folder", error))?;
            let now = self.clock.now_ms() as f64;
            let workspace = aiden_json::json!({
                "id": self.ids.uuid(),
                "name": name,
                "folderPath": folder.to_string_lossy(),
                "permission": "ask",
                "scratch": true,
                "createdAt": now,
                "updatedAt": now,
            });
            self.stores
                .save_workspace(&workspace, None)
                .map_err(store_error)
                .and_then(|saved| saved.as_object().cloned().ok_or_else(|| HostError::msg("Invalid workspace.")))
        })();
        Box::pin(async move { result })
    }

    fn create_from_folder<'a>(
        &'a self,
        folder_path: &'a str,
        name: Option<&'a str>,
        assert_current: &'a (dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<Object>> {
        let result = (|| -> HostResult<Object> {
            let identity = folder_identity(Path::new(folder_path))?;
            assert_current(&identity)?;
            self.stores
                .add_folder_workspace(&self.ids.uuid(), Path::new(folder_path), name, "ask")
                .map_err(store_error)
                .and_then(|saved| saved.as_object().cloned().ok_or_else(|| HostError::msg("Invalid workspace.")))
        })();
        Box::pin(async move { result })
    }

    fn update(
        &self,
        workspace_id: &str,
        patch: &Object,
        assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<Object> {
        let existing = self
            .stores
            .get_workspace(workspace_id)
            .map_err(store_error)?
            .ok_or_else(|| HostError::msg(format!("Workspace {workspace_id} not found.")))?;
        let existing_object = existing.as_object().ok_or_else(|| HostError::msg("Invalid workspace."))?;
        assert_current(existing_object)?;
        let mut next = existing_object.clone();
        for (key, value) in patch {
            next.insert(key.as_str(), value.clone());
        }
        let assert = |current: Option<&Value>| -> Result<(), aiden_fs::StoreError> {
            let object = current.and_then(Value::as_object).cloned().unwrap_or_default();
            assert_current(&object).map_err(|error| aiden_fs::StoreError::other(error.to_string()))
        };
        let saved = self.stores.save_workspace(&Value::Object(next), Some(&assert)).map_err(store_error)?;
        saved.as_object().cloned().ok_or_else(|| HostError::msg("Invalid workspace."))
    }

    fn remove(
        &self,
        workspace_id: &str,
        assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<()> {
        let Some(existing) = self.stores.get_workspace(workspace_id).map_err(store_error)? else {
            return Ok(());
        };
        if let Some(object) = existing.as_object() {
            assert_current(object)?;
            if object.get("managedWorktree").is_some() {
                return Err(HostError::msg("Delete worktree through the managed worktree workflow."));
            }
        }
        self.stores.remove_workspace(workspace_id).map_err(store_error)
    }
}

impl WorkspaceEnvironmentStore for PortableWorkspaceApplication {
    fn get_workspace(&self, workspace_id: &str) -> HostResult<Option<Object>> {
        WorkspaceApplicationPort::get(self, workspace_id)
    }
}

/// `capturePeerProjectRoot`'s identity fields for `assertCurrent`.
pub fn folder_identity(folder: &Path) -> HostResult<Object> {
    let canonical = std::fs::canonicalize(folder).map_err(|error| io_error("realpath", error))?;
    let metadata = std::fs::metadata(&canonical).map_err(|error| io_error("stat", error))?;
    #[cfg(unix)]
    let (device, inode) = {
        use std::os::unix::fs::MetadataExt as _;
        (metadata.dev(), metadata.ino())
    };
    #[cfg(not(unix))]
    let (device, inode) = (0_u64, 0_u64);
    let mut identity = Object::new();
    identity.insert("canonicalPath", canonical.to_string_lossy().as_ref().into());
    identity.insert("filesystemDevice", device.to_string().as_str().into());
    identity.insert("filesystemInode", inode.to_string().as_str().into());
    Ok(identity)
}

fn scratch_words() -> (&'static [&'static str], &'static [&'static str], &'static [&'static str]) {
    const LEADS: [&str; 12] =
        ["day", "calm", "kind", "blue", "fair", "keen", "mild", "neat", "bold", "cozy", "warm", "cool"];
    const NOUNS: [&str; 12] =
        ["game", "code", "bird", "dune", "fern", "moon", "star", "tree", "wave", "path", "pond", "rain"];
    const VERBS: [&str; 12] =
        ["run", "make", "grow", "roam", "sail", "spin", "jump", "play", "read", "draw", "hike", "glow"];
    (&LEADS, &NOUNS, &VERBS)
}

/// `AidenRemoteWorkspaceService` as `WorkspacesPort` (the Git-summary projection).
pub struct WorkspaceServiceReads(pub Arc<crate::workspaces::RemoteWorkspaceService>);

impl crate::ports::WorkspacesPort for WorkspaceServiceReads {
    fn list(&self) -> HostResult<Vec<Value>> {
        self.0.list(true)
    }

    fn get(&self, workspace_id: &str) -> HostResult<Option<Value>> {
        match self.0.get(workspace_id) {
            Ok(workspace) => Ok(Some(workspace)),
            Err(error) if error.code() == Some(ErrorCode::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// `AidenRemoteWorkspaceBrowserService`'s approved roots from the Remote state document.
pub struct RegistryApprovedRoots {
    registry: Arc<StateRegistry>,
    approval_store: PathBuf,
    runtime: tokio::runtime::Handle,
    cache: Mutex<Vec<crate::handles::ApprovedRootView>>,
}

impl RegistryApprovedRoots {
    /// A live view over `registry`'s `approvedRoots[]`.
    pub fn new(registry: Arc<StateRegistry>, approval_store: PathBuf, runtime: tokio::runtime::Handle) -> Self {
        Self { registry, approval_store, runtime, cache: Mutex::new(Vec::new()) }
    }
}

impl crate::browser::ApprovedRootsPort for RegistryApprovedRoots {
    fn approved_roots(&self) -> HostResult<Vec<crate::handles::ApprovedRootView>> {
        let snapshot = if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(|| self.runtime.block_on(self.registry.snapshot()))
        } else {
            self.runtime.block_on(self.registry.snapshot())
        };
        match snapshot {
            Ok(document) => {
                let roots: Vec<crate::handles::ApprovedRootView> =
                    document.approved_roots.iter().filter_map(crate::handles::ApprovedRootView::from_object).collect();
                *lock(&self.cache) = roots.clone();
                Ok(roots)
            }
            Err(_) => Ok(lock(&self.cache).clone()),
        }
    }

    fn approval_store(&self) -> PathBuf {
        self.approval_store.clone()
    }
}

/// `WorkspaceIntakeService.clone` over the `git` executable: clone into the selected folder,
/// write the environment files, and register the workspace. Cancelling kills the child.
pub struct GitProjectClone {
    stores: Arc<PortableConfigStores>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    env: aiden_core::EnvSnapshot,
}

impl GitProjectClone {
    /// A clone port using `git` from the injected environment.
    pub fn new(
        stores: Arc<PortableConfigStores>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        env: aiden_core::EnvSnapshot,
    ) -> Self {
        Self { stores, ids, clock, env }
    }

    fn git_executable(&self) -> HostResult<PathBuf> {
        let deps = aiden_git::executable::SystemDeps::new(Arc::clone(&self.clock));
        aiden_git::resolve_git_executable("git", "/", &self.env, None, &deps).map(PathBuf::from).map_err(|_| {
            HostError::service(ErrorCode::WorkspaceUnavailable, "Git is not available on this computer.", 409)
        })
    }

    fn repo_name(url: &str) -> String {
        let trimmed = url.trim_end_matches('/');
        let name = trimmed.rsplit(['/', ':']).next().unwrap_or("project");
        let name = name.strip_suffix(".git").unwrap_or(name);
        let safe: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).collect();
        if safe.is_empty() { "project".to_owned() } else { safe }
    }
}

impl WorkspaceClonePort for GitProjectClone {
    fn clone_project<'a>(
        &'a self,
        _device_id: &'a str,
        selection: &'a ConsumedSelection,
        url: &'a str,
        files: &'a [CloneFile],
        aborted: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            let git = self.git_executable()?;
            let base = Path::new(&selection.canonical_path);
            if !base.is_dir() {
                return Err(HostError::service(
                    ErrorCode::WorkspaceUnavailable,
                    "This approved folder is no longer available for remote browsing.",
                    409,
                ));
            }
            let mut destination = base.join(Self::repo_name(url));
            let mut suffix = 1_u32;
            while destination.exists() {
                destination = base.join(format!("{}-{suffix}", Self::repo_name(url)));
                suffix += 1;
            }
            let mut command = std::process::Command::new(&git);
            command
                .args(["clone", "--", url])
                .arg(&destination)
                .env_clear()
                .envs(self.env.iter().map(|(key, value)| (key.to_owned(), value.to_owned())))
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped());
            // NOTE O-peers5: Git runs its transport helper (`git-remote-https`) as a child; Stop must
            // end the whole group (TS `execFile`'s abort sends SIGTERM, which Git forwards), or the
            // helper keeps the connection and the download alive after the clone was stopped.
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            let mut child = command.spawn().map_err(|error| io_error("git clone", error))?;
            loop {
                if aborted() {
                    crate::workspace_intake::terminate_process_group(&mut child).await;
                    std::fs::remove_dir_all(&destination).ok();
                    return Err(HostError::service(
                        ErrorCode::OperationStale,
                        "Project clone was stopped. Check the computer's project list before trying again.",
                        409,
                    ));
                }
                match child.try_wait() {
                    Ok(Some(status)) if status.success() => break,
                    Ok(Some(_)) => {
                        let mut stderr = String::new();
                        if let Some(mut pipe) = child.stderr.take() {
                            use std::io::Read as _;
                            pipe.read_to_string(&mut stderr).ok();
                        }
                        return Err(HostError::service(
                            ErrorCode::WorkspaceUnavailable,
                            "Aiden could not clone this repository.",
                            409,
                        ));
                    }
                    Ok(None) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
                    Err(error) => return Err(io_error("git clone", error)),
                }
            }
            for file in files {
                let path = destination.join(&file.name);
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).ok();
                }
                std::fs::write(&path, file.content.as_bytes()).ok();
            }
            let name = destination
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Project".to_owned());
            let saved = self
                .stores
                .add_folder_workspace(&self.ids.uuid(), &destination, Some(&name), "ask")
                .map_err(store_error)?;
            let _ = self.clock;
            Ok(project_workspace(
                &saved.as_object().cloned().unwrap_or_default(),
                aiden_approvals::approval_mode::ApprovalMode::Ask,
                None,
            ))
        })
    }
}

/// A host-feed source over an app read closure.
pub struct ClosureHostFeedSource {
    read: Arc<dyn Fn() -> HostResult<HostFeedState> + Send + Sync>,
}

impl ClosureHostFeedSource {
    /// A source that calls `read` on every refresh.
    pub fn new(read: Arc<dyn Fn() -> HostResult<HostFeedState> + Send + Sync>) -> Self {
        Self { read }
    }
}

impl HostFeedSource for ClosureHostFeedSource {
    fn read(&self) -> BoxFut<'_, HostResult<HostFeedState>> {
        Box::pin(async move { (self.read)() })
    }
}

/// The production Git environment: `GitService` runs against the workspace folder resolved by
/// the same environment service Remote Files uses (admission, revocation and folder identity).
pub struct RemoteGitApplication {
    environment: Arc<dyn FilesApplication>,
    git: Arc<aiden_git::GitService>,
    owners: Arc<WorkspaceOwnerRegistry>,
}

impl RemoteGitApplication {
    /// A Git environment over `environment` and `git`.
    pub fn new(
        environment: Arc<dyn FilesApplication>,
        git: Arc<aiden_git::GitService>,
        owners: Arc<WorkspaceOwnerRegistry>,
    ) -> Self {
        Self { environment, git, owners }
    }

    fn with<T>(
        &self,
        device_id: &str,
        workspace_id: &str,
        operation: impl FnOnce(&Path, &CancelToken) -> HostResult<T>,
    ) -> HostResult<T> {
        let owner = self.owners.owner(device_id);
        let mut operation = Some(operation);
        let mut done = None;
        // Git stops when the phone is removed or the workspace is about to change.
        let cancel = CancelToken::new();
        let cancelled = cancel.clone();
        let stop = Box::new(move || cancelled.cancel());
        let ran =
            self.environment.run_cancellable(owner.as_ref(), device_id, workspace_id, stop, &mut |resolved, _| {
                if let Some(operation) = operation.take() {
                    done = Some(operation(Path::new(&resolved.folder_path), &cancel)?);
                }
                Ok(Value::Null)
            });
        match (ran, done) {
            (Ok(_), Some(done)) => Ok(done),
            (Err(error), _) if error.code().is_some() => Err(error),
            // Why the workspace could not be used stays on this computer.
            _ => Err(HostError::service(ErrorCode::InternalError, "Aiden could not complete this Git operation.", 500)),
        }
    }
}

impl RemoteGitApplication {
    /// The ref a phone means: its person types a branch as they know it (`main`, `origin/main`).
    fn full_branch_name(
        &self,
        folder: &Path,
        named: &str,
        cancel: &CancelToken,
    ) -> Result<String, aiden_git::GitError> {
        if named.starts_with("refs/") {
            return Ok(named.to_owned());
        }
        let known = self.git.branches(folder, Some(cancel))?;
        let has = |branches: &[String]| branches.iter().any(|branch| branch == named);
        let remote = !has(&known.branches) && has(&known.remote_branches);
        Ok(format!("refs/{}/{named}", if remote { "remotes" } else { "heads" }))
    }
}

fn git<T>(result: Result<T, aiden_git::GitError>) -> HostResult<T> {
    result.map_err(|error| map_git_error(&error))
}

impl GitApplication for RemoteGitApplication {
    fn review(&self, device_id: &str, workspace_id: &str) -> HostResult<GitReview> {
        self.with(device_id, workspace_id, |folder, cancel| git(self.git.review(folder, Some(cancel))))
    }
    fn diff(&self, device_id: &str, workspace_id: &str, input: &DiffInput) -> HostResult<FileDiff> {
        self.with(device_id, workspace_id, |folder, cancel| git(self.git.diff(folder, input, Some(cancel))))
    }
    fn branches(&self, device_id: &str, workspace_id: &str) -> HostResult<GitBranches> {
        self.with(device_id, workspace_id, |folder, cancel| git(self.git.branches(folder, Some(cancel))))
    }
    fn checkout(&self, device_id: &str, workspace_id: &str, branch: &str, check: CheckBranches<'_>) -> HostResult<()> {
        self.with(device_id, workspace_id, |folder, cancel| {
            check(&git(self.git.branches(folder, Some(cancel)))?)?;
            git(self.git.checkout(folder, branch, Some(cancel)))
        })
    }
    fn create_branch(
        &self,
        device_id: &str,
        workspace_id: &str,
        name: &str,
        check: CheckBranches<'_>,
    ) -> HostResult<()> {
        self.with(device_id, workspace_id, |folder, cancel| {
            check(&git(self.git.branches(folder, Some(cancel)))?)?;
            git(self.git.create_branch(folder, name, Some(cancel)))
        })
    }
    fn commit(&self, device_id: &str, workspace_id: &str, input: &CommitInput) -> HostResult<CommitResult> {
        self.with(device_id, workspace_id, |folder, cancel| git(self.git.commit(folder, input, Some(cancel))))
    }
    fn push_capability(&self, device_id: &str, workspace_id: &str) -> HostResult<PushCapability> {
        self.with(device_id, workspace_id, |folder, cancel| git(self.git.push_capability(folder, Some(cancel))))
    }
    fn push(&self, device_id: &str, workspace_id: &str, input: &PushInput) -> HostResult<PushResult> {
        self.with(device_id, workspace_id, |folder, cancel| git(self.git.push(folder, input, Some(cancel))))
    }
    fn compare(&self, device_id: &str, workspace_id: &str, base_ref: &str) -> HostResult<Comparison> {
        self.with(device_id, workspace_id, |folder, cancel| {
            let base = git(self.full_branch_name(folder, base_ref, cancel))?;
            git(self.git.compare(folder, &base, Some(cancel)))
        })
    }
    fn comparison_diff(
        &self,
        device_id: &str,
        workspace_id: &str,
        input: &ComparisonDiffInput,
    ) -> HostResult<FileDiff> {
        self.with(device_id, workspace_id, |folder, cancel| git(self.git.comparison_diff(folder, input, Some(cancel))))
    }
    fn worktrees(&self, device_id: &str, workspace_id: &str) -> HostResult<Vec<WorktreeListEntry>> {
        self.with(device_id, workspace_id, |folder, cancel| git(self.git.list_worktrees(folder, Some(cancel))))
    }
}

/// `ApprovalMode` the projection's access tier reads; the caller passes a live read.
pub fn approval_mode(stores: &PortableConfigStores) -> aiden_approvals::approval_mode::ApprovalMode {
    let settings = stores.settings.load().unwrap_or(Value::Null);
    let inner = settings.get("settings").unwrap_or(&settings);
    aiden_approvals::approval_mode::parse_approval_mode(inner.get("approvalMode"))
        .unwrap_or(aiden_approvals::approval_mode::ApprovalMode::Ask)
}

/// A random 43-character token (selections and workspace ids in tests).
pub fn random_token(random: &dyn RandomSource) -> String {
    random.bytes(32).map(|bytes| crate::util::b64url(&bytes)).unwrap_or_default()
}

/// The selection port shared by both apps.
pub type SharedSelection = Arc<dyn WorkspaceSelectionPort>;
