//! The desktop's Remote workspace surface: the same `config.json` workspaces the window shows,
//! the approved-root browser, and the cached Git summaries, wired into the Remote router's
//! extension seam.
//!
//! `GET /workspaces` reads through the cache so a phone sees the branch and uncommitted count the
//! desktop's own list shows; `POST`/`PATCH`/`DELETE /workspaces` and the Git changes record in the
//! profile's shared operations ledger, so a retried phone request replays its recorded outcome
//! instead of creating twice.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_json::{Object, Value};
use aiden_remote_host::browser::{ApprovedRootsPort, BrowserOptions, RemoteWorkspaceBrowserService};
use aiden_remote_host::files::{
    AidenRemoteFileService, WorkspaceEnvironmentService, WorkspaceEnvironmentStore, WorkspaceOwnerRegistry,
};
use aiden_remote_host::git::{RemoteGitOptions, RemoteGitService};
use aiden_remote_host::handles::{ApprovedRootView, HandleStore, SystemFilesystem};
use aiden_remote_host::operations::OperationLedger;
use aiden_remote_host::ports::{WorkspaceManagementPort, WorkspacesPort};
use aiden_remote_host::state::StateRegistry;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::workspace_application::RemoteGitApplication;
use aiden_remote_host::workspace_service::{FolderCreationOptions, FolderIdentity, MutationOptions, WorkspaceService};
use aiden_remote_host::workspaces::{
    RemoteWorkspaceService, WorkspaceApplicationPort, WorkspaceGitSummaries, WorkspaceGitSummary,
    WorkspaceSelectionPort, WorkspaceServiceOptions,
};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use aiden_worktrees::remote_git_cache::{RemoteWorkspaceGitCache, RemoteWorkspaceGitSummary};

use crate::environment_ui::files::session::UnsavedFiles;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The Remote workspace surface over the shared [`WorkspaceService`].
pub struct DesktopWorkspaceApplication {
    service: Arc<WorkspaceService>,
    unsaved_files: Arc<UnsavedFiles>,
}

impl DesktopWorkspaceApplication {
    /// An application over `stores` alone: nothing runs in this host's workspaces.
    pub fn new(
        stores: Arc<PortableConfigStores>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        home: PathBuf,
        user_data: PathBuf,
    ) -> Self {
        let chats = Arc::new(aiden_chats::ChatStore::new(
            user_data.join("chats"),
            aiden_chats::ChatStoreOptions { clock: Some(Arc::clone(&clock)), ..Default::default() },
        ));
        let profile = crate::workspace_host::WorkspaceProfile {
            stores,
            chats,
            ids,
            clock,
            home,
            user_data,
            operations: Arc::new(aiden_chats::application::WorkspaceOperationRegistry::new()),
            mutations: Arc::new(aiden_skills::workspace_gate::WorkspaceMutationGate::new()),
        };
        Self::over(crate::workspace_host::DesktopWorkspaceHost::service(profile, None), Arc::default())
    }

    /// The same workspaces and rules the window uses.
    pub fn over(service: Arc<WorkspaceService>, unsaved_files: Arc<UnsavedFiles>) -> Self {
        Self { service, unsaved_files }
    }
}

/// Runs a change whose checks may refuse with a [`HostError`], so a paired device still gets the
/// refusal's own code rather than only its text.
fn checked<T>(
    assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    change: impl FnOnce(&dyn Fn(&Object) -> Result<(), String>) -> Result<T, String>,
) -> HostResult<T> {
    let refusal = std::cell::RefCell::new(None);
    let check = |current: &Object| {
        assert_current(current).map_err(|error| {
            let message = error.to_string();
            *refusal.borrow_mut() = Some(error);
            message
        })
    };
    let result = change(&check);
    result.map_err(|message| refusal.into_inner().unwrap_or_else(|| HostError::msg(message)))
}

impl WorkspaceEnvironmentStore for DesktopWorkspaceApplication {
    fn get_workspace(&self, workspace_id: &str) -> HostResult<Option<Object>> {
        WorkspaceApplicationPort::get(self, workspace_id)
    }
}

impl WorkspaceApplicationPort for DesktopWorkspaceApplication {
    fn list(&self) -> HostResult<Vec<Object>> {
        self.service.list().map_err(HostError::msg)
    }

    fn get(&self, workspace_id: &str) -> HostResult<Option<Object>> {
        self.service.get(workspace_id).map_err(HostError::msg)
    }

    fn create(&self, name: &str, permission: &str) -> BoxFut<'_, HostResult<Object>> {
        let input = aiden_json::json!({ "name": name, "permission": permission });
        let result = self.service.create(&input).map_err(HostError::msg);
        Box::pin(async move { result })
    }

    fn create_scratch(&self) -> BoxFut<'_, HostResult<Object>> {
        let result = self.service.create_scratch().map_err(HostError::msg);
        Box::pin(async move { result })
    }

    fn create_from_folder<'a>(
        &'a self,
        folder_path: &'a str,
        name: Option<&'a str>,
        assert_current: &'a (dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<Object>> {
        let result = checked(assert_current, |check| {
            let check_folder = |folder: &FolderIdentity| check(&identity_fields(folder));
            let options = FolderCreationOptions { from_path: true, assert_current: Some(&check_folder) };
            self.service.create_from_folder(folder_path, name, options)
        });
        Box::pin(async move { result })
    }

    fn update(
        &self,
        workspace_id: &str,
        patch: &Object,
        assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<Object> {
        checked(assert_current, |check| {
            let before_save = |current: Option<&Object>| check(current.unwrap_or(&Object::new()));
            let options = MutationOptions { assert_current: Some(check), before_save: Some(&before_save) };
            self.service.update(workspace_id, &Value::Object(patch.clone()), options)
        })
    }

    fn remove(
        &self,
        workspace_id: &str,
        assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<()> {
        if let Some(workspace) = WorkspaceApplicationPort::get(self, workspace_id)? {
            refuse_unsaved_edit(&self.unsaved_files, &workspace)?;
        }
        checked(assert_current, |check| {
            self.service.remove(workspace_id, MutationOptions { assert_current: Some(check), before_save: None })
        })
    }
}

/// The window asks the person before an unsaved edit goes; a phone has nobody there to ask.
pub(crate) fn refuse_unsaved_edit(unsaved_files: &UnsavedFiles, workspace: &Object) -> HostResult<()> {
    let folder = workspace.get("folderPath").and_then(Value::as_str);
    match folder.and_then(|folder| unsaved_files.file_in(folder.as_ref())) {
        Some(file) => Err(HostError::service(
            ErrorCode::WorkspaceUnavailable,
            format!("Save or discard the unsaved edits to {file} on the computer first."),
            409,
        )),
        None => Ok(()),
    }
}

/// `capturePeerProjectRoot`'s identity fields for `assertCurrent`.
fn identity_fields(folder: &FolderIdentity) -> Object {
    let mut identity = Object::new();
    identity.insert("canonicalPath", folder.canonical_path.as_str().into());
    identity.insert("filesystemDevice", folder.filesystem_device.clone().unwrap_or_default().into());
    identity.insert("filesystemInode", folder.filesystem_inode.clone().unwrap_or_default().into());
    identity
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

/// Told what a paired device has pushed.
pub type PushedHook = Arc<dyn Fn(&aiden_git::PushResult) + Send + Sync>;

/// The desktop host's workspace hooks (TS `new AidenRemoteWorkspaceService({ clone:
/// workspaceIntakeService.clone, notifyChanged: () => broadcast("workspaces:changed") })`).
#[derive(Default)]
pub struct DesktopWorkspaceHooks {
    /// The window's workspace service; without it only the stores change.
    pub workspaces: Option<Arc<WorkspaceService>>,
    /// The files the person still edits in the window.
    pub unsaved_files: Arc<UnsavedFiles>,
    /// A remote create/update/remove happened: the host feed re-reads its workspaces.
    pub notify_changed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// `POST /workspaces` with `mode: "clone"` (desktop devices with folder browsing only).
    pub clone: Option<Arc<dyn aiden_remote_host::workspaces::WorkspaceClonePort>>,
    /// `chatStore`: a No workspace folder holding only temporary chats stays on this computer.
    pub chats: Option<Arc<aiden_chats::ChatStore>>,
    /// `workspaceWorktreeApplicationService`: a phone makes and removes managed worktrees.
    pub worktrees: Option<Arc<dyn aiden_remote_host::git::RemoteWorktreesPort>>,
    /// A push from a paired device landed (`pullRequestBranchPushed`).
    pub on_pushed: Option<PushedHook>,
}

/// `listRemoteVisibleWorkspaces` over `workspaces`. When the chats can't be read, every private
/// folder stays hidden rather than a temporary chat's showing up.
pub(crate) fn remote_visible_workspaces(
    chats: &aiden_chats::ChatStore,
    workspaces: &[aiden_json::Object],
) -> Vec<aiden_json::Object> {
    aiden_remote_host::workspaces::filter_remote_visible_workspaces(workspaces, || chats.list(None)).unwrap_or_else(
        |error| {
            eprintln!("aiden: could not read chats for the paired workspace list: {error}");
            workspaces
                .iter()
                .filter(|workspace| {
                    workspace.get("noWorkspace") != Some(&Value::Bool(true))
                        || workspace.get("id").and_then(Value::as_str) == Some("default")
                })
                .cloned()
                .collect()
        },
    )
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
        home: PathBuf,
        user_data: PathBuf,
        operations: &OperationLedger,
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
        let owners = Arc::new(WorkspaceOwnerRegistry::new());
        let application = Arc::new(match hooks.workspaces.clone() {
            Some(service) => DesktopWorkspaceApplication::over(service, hooks.unsaved_files),
            None => DesktopWorkspaceApplication::new(
                Arc::clone(&stores),
                Arc::clone(&ids),
                Arc::clone(&clock),
                home.clone(),
                user_data.clone(),
            ),
        });
        let environment = Arc::new(WorkspaceEnvironmentService::new(
            Arc::clone(&application) as Arc<dyn WorkspaceEnvironmentStore>,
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
        let remote_git = Arc::new(RemoteGitService::new(RemoteGitOptions {
            application: git_application,
            owners: Arc::clone(&owners),
            worktrees: hooks.worktrees,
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
            idempotency: operations.ledger.clone(),
            persist_idempotency: Some(Arc::clone(&operations.persist)),
            now: Arc::clone(&now_ms),
            on_pushed: hooks.on_pushed,
        }));
        let service = Arc::new(RemoteWorkspaceService::new(WorkspaceServiceOptions {
            application,
            selection: Some(selection),
            supports_clone: hooks.clone.is_some(),
            clone: hooks.clone,
            idempotency: operations.ledger.clone(),
            persist_idempotency: Some(Arc::clone(&operations.persist)),
            approval_mode: {
                // Read on every projection so an approval-mode edit shows up at once.
                Arc::new(move || desktop_approval_mode(&settings))
            },
            notify_changed: hooks.notify_changed,
            git_summaries: git.map(|cache| Arc::new(DesktopGitSummaries::new(cache)) as Arc<dyn WorkspaceGitSummaries>),
            is_workspace_hidden: hooks.chats.clone().map(|chats| {
                Arc::new(move |workspace: &Object| {
                    remote_visible_workspaces(&chats, std::slice::from_ref(workspace)).is_empty()
                }) as Arc<dyn Fn(&Object) -> bool + Send + Sync>
            }),
            filter_visible_workspaces: hooks.chats.map(|chats| {
                Arc::new(move |workspaces: &[Object]| remote_visible_workspaces(&chats, workspaces))
                    as Arc<dyn Fn(&[Object]) -> Vec<Object> + Send + Sync>
            }),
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

/// The approval mode the phone's access tier reads under (`settings.json`'s `approvalMode`).
pub fn desktop_approval_mode(stores: &PortableConfigStores) -> aiden_approvals::approval_mode::ApprovalMode {
    let settings = stores.settings.load().unwrap_or(Value::Null);
    aiden_approvals::approval_mode::effective_approval_mode(settings.get("settings").or(Some(&settings)), true)
}
