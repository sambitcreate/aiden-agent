//! The desktop's Remote workspace surface: the same `config.json` workspaces the window shows,
//! the approved-root browser, and the cached Git summaries, wired into the Remote router's
//! extension seam.
//!
//! `GET /workspaces` reads through the cache so a phone sees the branch and uncommitted count the
//! desktop's own list shows; `POST`/`PATCH`/`DELETE /workspaces` use the durable idempotency
//! ledger in `<userData>/aiden-remote-workspaces-operations-v1.json`, so a retried phone request
//! replays its recorded outcome instead of creating twice.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_json::{Object, Value};
use aiden_remote_crypto::RandomSource;
use aiden_remote_host::browser::{ApprovedRootsPort, BrowserOptions, RemoteWorkspaceBrowserService};
use aiden_remote_host::files::{
    AidenRemoteFileService, WorkspaceEnvironmentService, WorkspaceEnvironmentStore, WorkspaceOwnerRegistry,
};
use aiden_remote_host::git::{RemoteGitOptions, RemoteGitService};
use aiden_remote_host::handles::{ApprovedRootView, HandleStore, SystemFilesystem};
use aiden_remote_host::operations::contract::{IdempotencyLedger, LedgerOptions};
use aiden_remote_host::operations::durable::PersistLedger;
use aiden_remote_host::ports::{WorkspaceManagementPort, WorkspacesPort};
use aiden_remote_host::state::StateRegistry;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::workspace_application::RemoteGitApplication;
use aiden_remote_host::workspaces::{
    RemoteWorkspaceService, WorkspaceApplicationPort, WorkspaceGitSummaries, WorkspaceGitSummary,
    WorkspaceSelectionPort, WorkspaceServiceOptions,
};
use aiden_remote_host::{HostError, HostResult};
use aiden_worktrees::remote_git_cache::{RemoteWorkspaceGitCache, RemoteWorkspaceGitSummary};

/// The file the workspace CRUD ledger is written to.
pub const WORKSPACE_LEDGER_FILE: &str = "aiden-remote-workspaces-operations-v1.json";

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn io_error(context: &str, error: std::io::Error) -> HostError {
    HostError::msg(format!("{context}: {error}"))
}

/// `saveWorkspace`/`removeWorkspace`/`createWorkspace`/`createFromFolder`/`createScratch` over the
/// portable `config.json` store.
pub struct DesktopWorkspaceApplication {
    stores: Arc<PortableConfigStores>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    home: PathBuf,
    /// The profile whose workspace artifacts a removal drops (`deps.workspaceArtifacts`).
    user_data: PathBuf,
}

impl DesktopWorkspaceApplication {
    /// An application over `stores` with the desktop's ids and clock.
    pub fn new(
        stores: Arc<PortableConfigStores>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        home: PathBuf,
        user_data: PathBuf,
    ) -> Self {
        Self { stores, ids, clock, home, user_data }
    }

    fn scratch_root(&self) -> PathBuf {
        self.home.join("aiden")
    }
}

fn store_error(error: impl std::fmt::Display) -> HostError {
    HostError::msg(error.to_string())
}

impl WorkspaceEnvironmentStore for DesktopWorkspaceApplication {
    fn get_workspace(&self, workspace_id: &str) -> HostResult<Option<Object>> {
        WorkspaceApplicationPort::get(self, workspace_id)
    }
}

impl WorkspaceApplicationPort for DesktopWorkspaceApplication {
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
            // 0700, private: the scratch project is the phone's workspace folder.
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
        // TS `remove`: the workspace's scheduled tasks stop first and come back if this fails.
        let permission = existing.get("permission").and_then(Value::as_str);
        let stores = &self.stores;
        crate::schedule_runtime::remove_workspace_with_schedules(stores, workspace_id, permission, || {
            stores.remove_workspace(workspace_id).map_err(|error| error.to_string())
        })
        .map_err(HostError::msg)?;
        // `deps.workspaceArtifacts?.removeWorkspace(id)`: a failure there does not undo the removal.
        crate::artifacts_ui::remove_workspace_artifacts(&self.user_data, workspace_id);
        Ok(())
    }
}

/// `capturePeerProjectRoot`'s identity fields for `assertCurrent`.
fn folder_identity(folder: &Path) -> HostResult<Object> {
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

/// The approved roots, read from the Remote state document (refreshed through the host runtime).
pub struct DesktopApprovedRoots {
    registry: Arc<StateRegistry>,
    approval_store: PathBuf,
    runtime: tokio::runtime::Handle,
    cache: Mutex<Vec<ApprovedRootView>>,
}

impl DesktopApprovedRoots {
    /// A view over `registry`'s `approvedRoots[]`.
    pub fn new(registry: Arc<StateRegistry>, approval_store: PathBuf, runtime: tokio::runtime::Handle) -> Self {
        Self { registry, approval_store, runtime, cache: Mutex::new(Vec::new()) }
    }

    /// The current approved roots as the browser reads them.
    fn approved_roots_now(&self) -> HostResult<Vec<ApprovedRootView>> {
        let snapshot = if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(|| self.runtime.block_on(self.registry.snapshot()))
        } else {
            self.runtime.block_on(self.registry.snapshot())
        };
        match snapshot {
            Ok(document) => {
                let roots: Vec<ApprovedRootView> =
                    document.approved_roots.iter().filter_map(ApprovedRootView::from_object).collect();
                *lock(&self.cache) = roots.clone();
                Ok(roots)
            }
            Err(_) => Ok(lock(&self.cache).clone()),
        }
    }
}

impl ApprovedRootsPort for DesktopApprovedRoots {
    fn approved_roots(&self) -> HostResult<Vec<ApprovedRootView>> {
        self.approved_roots_now()
    }

    fn approval_store(&self) -> PathBuf {
        self.approval_store.clone()
    }
}

/// The workspace Git cache behind the phone's summary.
pub struct DesktopGitSummaries {
    cache: Arc<RemoteWorkspaceGitCache>,
}

impl DesktopGitSummaries {
    /// A summary source over the background cache.
    pub fn new(cache: Arc<RemoteWorkspaceGitCache>) -> Self {
        Self { cache }
    }
}

impl WorkspaceGitSummaries for DesktopGitSummaries {
    fn peek(&self, folder_path: &str) -> Option<WorkspaceGitSummary> {
        self.cache.peek(folder_path).map(|summary: RemoteWorkspaceGitSummary| WorkspaceGitSummary {
            is_repo: summary.is_repo,
            branch: summary.branch,
            uncommitted: summary.uncommitted,
        })
    }
}

/// The desktop host's workspace hooks (TS `new AidenRemoteWorkspaceService({ clone:
/// workspaceIntakeService.clone, notifyChanged: () => broadcast("workspaces:changed") })`).
#[derive(Default)]
pub struct DesktopWorkspaceHooks {
    /// A remote create/update/remove happened: the host feed re-reads its workspaces.
    pub notify_changed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// `POST /workspaces` with `mode: "clone"` (desktop devices with folder browsing only).
    pub clone: Option<Arc<dyn aiden_remote_host::workspaces::WorkspaceClonePort>>,
}

/// The desktop's Remote workspace surface.
pub struct DesktopRemoteWorkspaces {
    service: Arc<RemoteWorkspaceService>,
    browser: Arc<RemoteWorkspaceBrowserService>,
    files: Arc<AidenRemoteFileService>,
    git: Arc<RemoteGitService>,
}

impl DesktopRemoteWorkspaces {
    /// Builds the workspace CRUD, the read projection and the approved-root browser.
    #[allow(clippy::too_many_arguments, reason = "one constructor over the desktop's services")]
    pub fn new(
        stores: Arc<PortableConfigStores>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        random: Arc<dyn RandomSource>,
        home: PathBuf,
        user_data: PathBuf,
        instance_id: String,
        registry: Arc<StateRegistry>,
        runtime: tokio::runtime::Handle,
        git: Option<Arc<RemoteWorkspaceGitCache>>,
        hooks: DesktopWorkspaceHooks,
    ) -> Arc<Self> {
        let handles = Arc::new(HandleStore::new());
        let instance_id_for_files = instance_id.clone();
        let browser = Arc::new(RemoteWorkspaceBrowserService::new(BrowserOptions {
            instance_id,
            roots: Arc::new(DesktopApprovedRoots::new(registry, user_data.clone(), runtime)),
            handles,
            filesystem: Arc::new(SystemFilesystem),
            now: {
                let clock = Arc::clone(&clock);
                Arc::new(move || clock.now_ms())
            },
        }));
        let selection: Arc<dyn WorkspaceSelectionPort> = browser.clone();
        let settings = Arc::clone(&stores);
        let ledger = load_workspace_ledger(&user_data, Arc::clone(&clock), Arc::clone(&random));
        let owners = Arc::new(WorkspaceOwnerRegistry::new());
        let environment = Arc::new(WorkspaceEnvironmentService::new(
            Arc::new(DesktopWorkspaceApplication::new(
                Arc::clone(&stores),
                Arc::clone(&ids),
                Arc::clone(&clock),
                home.clone(),
                user_data.clone(),
            )),
            Arc::new(aiden_chats::application::WorkspaceOperationRegistry::new()),
            Arc::new(|_: &str| false),
            Arc::new(|_: &Object| Ok(())),
            Arc::new(SystemFilesystem),
        ));
        let now_ms: Arc<dyn Fn() -> i64 + Send + Sync> = {
            let clock = Arc::clone(&clock);
            Arc::new(move || clock.now_ms())
        };
        let files = Arc::new(AidenRemoteFileService::new(
            instance_id_for_files,
            Arc::clone(&environment) as Arc<dyn aiden_remote_host::files::FilesApplication>,
            Arc::clone(&owners),
            Arc::new(HandleStore::new()),
            Arc::new(SystemFilesystem),
            Arc::clone(&now_ms),
        ));
        let platform =
            if cfg!(target_os = "macos") { aiden_git::ExecPlatform::Darwin } else { aiden_git::ExecPlatform::Linux };
        let git_service = Arc::new(aiden_git::GitService::new(aiden_git::GitServiceOptions {
            git_binary: None,
            max_buffer_bytes: None,
            read_timeout_ms: None,
            env: aiden_core::EnvSnapshot::capture_all(),
            platform,
            clock: Arc::clone(&clock),
            resolver: Arc::new(aiden_git::GitExecutableResolver::system(Arc::clone(&clock))),
        }));
        let git_application = Arc::new(RemoteGitApplication::new(
            environment as Arc<dyn aiden_remote_host::files::FilesApplication>,
            git_service,
            Arc::clone(&owners),
        ));
        let git_ledger = load_workspace_ledger(&user_data, Arc::clone(&clock), Arc::clone(&random));
        let remote_git = Arc::new(RemoteGitService::new(RemoteGitOptions {
            application: git_application,
            owners: Arc::clone(&owners),
            worktrees: None,
            list_workspaces: {
                let stores = Arc::clone(&stores);
                Arc::new(move || {
                    Ok(stores
                        .list_workspaces()
                        .map_err(|error| HostError::msg(error.to_string()))?
                        .into_iter()
                        .filter_map(|workspace| workspace.as_object().cloned())
                        .collect())
                })
            },
            idempotency: git_ledger,
            persist_idempotency: Some(workspace_ledger_persister(&user_data)),
            now: Arc::clone(&now_ms),
            on_pushed: None,
        }));
        let service = Arc::new(RemoteWorkspaceService::new(WorkspaceServiceOptions {
            application: Arc::new(DesktopWorkspaceApplication::new(
                stores,
                Arc::clone(&ids),
                Arc::clone(&clock),
                home,
                user_data.clone(),
            )),
            selection: Some(selection),
            supports_clone: hooks.clone.is_some(),
            clone: hooks.clone,
            idempotency: ledger,
            persist_idempotency: Some(workspace_ledger_persister(&user_data)),
            approval_mode: {
                // Read on every projection so an approval-mode edit shows up at once.
                Arc::new(move || desktop_approval_mode(&settings))
            },
            notify_changed: hooks.notify_changed,
            git_summaries: git.map(|cache| Arc::new(DesktopGitSummaries::new(cache)) as Arc<dyn WorkspaceGitSummaries>),
            is_workspace_hidden: None,
            filter_visible_workspaces: None,
            lifecycle: None,
        }));
        Arc::new(Self { service, browser, files, git: remote_git })
    }

    /// The workspace Files service (`GET`/`PUT /workspaces/{id}/files*`).
    pub fn files(&self) -> Arc<dyn aiden_remote_host::ports::FilesPort> {
        Arc::clone(&self.files) as Arc<dyn aiden_remote_host::ports::FilesPort>
    }

    /// The workspace Git service (`/workspaces/{id}/git/*`).
    pub fn git(&self) -> Arc<dyn aiden_remote_host::ports::GitPort> {
        Arc::clone(&self.git) as Arc<dyn aiden_remote_host::ports::GitPort>
    }

    /// The workspace CRUD port.
    pub fn management(&self) -> Arc<dyn WorkspaceManagementPort> {
        self.service.clone()
    }

    /// The read projection (`GET /workspaces`, `GET /workspaces/{id}`).
    pub fn reads(&self) -> Arc<dyn WorkspacesPort> {
        Arc::new(DesktopWorkspaceReads(Arc::clone(&self.service)))
    }

    /// The approved-root browser.
    pub fn browser(&self) -> Arc<dyn aiden_remote_host::ports::WorkspaceBrowserPort> {
        self.browser.clone()
    }
}

/// `GET /workspaces` over the service (Git summaries included).
pub struct DesktopWorkspaceReads(Arc<RemoteWorkspaceService>);

impl WorkspacesPort for DesktopWorkspaceReads {
    fn list(&self) -> HostResult<Vec<Value>> {
        RemoteWorkspaceService::list(&self.0, true)
    }

    fn get(&self, workspace_id: &str) -> HostResult<Option<Value>> {
        match RemoteWorkspaceService::get(&self.0, workspace_id) {
            Ok(workspace) => Ok(Some(workspace)),
            Err(error) if error.code() == Some(aiden_remote_proto::ErrorCode::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn load_workspace_ledger(user_data: &Path, clock: Arc<dyn Clock>, random: Arc<dyn RandomSource>) -> IdempotencyLedger {
    let snapshot = std::fs::read(user_data.join(WORKSPACE_LEDGER_FILE))
        .ok()
        .and_then(|bytes| aiden_json::parse_bytes(&bytes).ok());
    let options = LedgerOptions::new(
        {
            let clock = Arc::clone(&clock);
            Arc::new(move || clock.now_ms())
        },
        Arc::new(move || {
            format!("op_{}", random.bytes(24).map(|bytes| aiden_remote_host::util::b64url(&bytes)).unwrap_or_default())
        }),
    );
    // An unreadable ledger file falls back to an empty one; building an empty ledger cannot fail.
    #[allow(clippy::expect_used)]
    let ledger = IdempotencyLedger::new(snapshot.as_ref(), options).unwrap_or_else(|_| {
        IdempotencyLedger::new(
            None,
            LedgerOptions::new(
                {
                    let clock = Arc::clone(&clock);
                    Arc::new(move || clock.now_ms())
                },
                Arc::new(|| "op_workspaces_000000000000000000000".to_owned()),
            ),
        )
        .expect("an empty ledger")
    });
    ledger
}

fn workspace_ledger_persister(user_data: &Path) -> PersistLedger {
    let path = user_data.join(WORKSPACE_LEDGER_FILE);
    Arc::new(move |snapshot: Value| {
        let path = path.clone();
        Box::pin(async move {
            let bytes = aiden_json::to_string(&snapshot);
            let temporary = path.with_extension("tmp");
            std::fs::write(&temporary, bytes.as_bytes()).map_err(|error| io_error("workspace ledger", error))?;
            std::fs::rename(&temporary, &path).map_err(|error| io_error("workspace ledger", error))
        })
    })
}

/// The approval mode the phone's access tier reads under (`settings.json`'s `approvalMode`).
pub fn desktop_approval_mode(stores: &PortableConfigStores) -> aiden_approvals::approval_mode::ApprovalMode {
    let settings = stores.settings.load().unwrap_or(Value::Null);
    let inner = settings.get("settings").unwrap_or(&settings);
    aiden_approvals::approval_mode::parse_approval_mode(inner.get("approvalMode"))
        .unwrap_or(aiden_approvals::approval_mode::ApprovalMode::Ask)
}
