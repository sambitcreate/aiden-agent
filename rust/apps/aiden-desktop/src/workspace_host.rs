//! `main/services/workspace-application-service-main.ts`: the desktop's stores and running parts
//! behind the shared [`WorkspaceService`]. The window, a paired device and background clean-up all
//! change workspaces through one service, so replies, jobs, checks, scheduled tasks, terminals and
//! pages stop before a workspace's access, folder or record changes, and come back if it fails.
//!
//! Everything here may be called off the UI thread. Terminals and the Git watcher belong to the
//! window, so they close through an [`AppEvent`]; a caller on the UI thread closes them itself
//! first ([`crate::app::App::close_workspace_panes`]).

use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aiden_approvals::approval_rules::ApprovalRuleOwner;
use aiden_approvals::rules::ToolApprovalRuleBook;
use aiden_approvals::rules_page::ApprovalRuleBook;
use aiden_chat_orchestration::background_jobs::{BackgroundJobs, JobEndReason};
use aiden_chats::application::WorkspaceOperationRegistry;
use aiden_chats::application::chat_workspace_gate::ChatWorkspaceMutationGate;
use aiden_chats::store::ChatStoreError;
use aiden_chats::{ChatStore, application::ChatApplicationService};
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_fs::StoreError;
use aiden_github::follow_through::pull_request_follows::PullRequestFollows;
use aiden_json::{Object, Value};
use aiden_remote_host::scratch_workspace::{ScratchDirectory, create_scratch_workspace_directory, random_index_from};
use aiden_remote_host::workspace_service::{
    FinishFollowThrough, FinishMemoryMove, NoWorkspaceHost, SaveGuard, WorkspaceEvent, WorkspaceHost, WorkspaceService,
};
use aiden_skills::workspace_gate::{
    WorkspaceGeneration, WorkspaceGenerations, WorkspaceMutationGate, cancel_workspace_generations_and_settle,
};

use crate::app::{AppEvent, UiEvent, UiSender};
use crate::chat_application::DesktopChatApplicationDeps;
use crate::turns::goal_engine::GoalLinks;

/// How long a workspace's replies may take to stop.
const GENERATION_SETTLEMENT: Duration = Duration::from_secs(10);
const GENERATIONS_DID_NOT_STOP: &str = "Aiden could not stop this workspace before changing its access.";
/// Folder under `<userData>` that holds each No workspace chat's private folder.
const CHAT_FOLDERS_DIR: &str = "chat-folders";
/// The folder under the home directory that holds scratch workspaces.
const SCRATCH_DIR: &str = "aiden";

/// The running parts a workspace change stops or clears. Without them (a test's bare application,
/// or a host with no window) only the stores change.
pub struct WorkspaceRuntime {
    pub ui: UiSender,
    pub rules: Arc<ToolApprovalRuleBook>,
    pub approval_rules: Arc<ApprovalRuleBook>,
    pub links: Arc<GoalLinks>,
    pub goal_loop: Arc<aiden_goals::GoalLoop>,
    pub checks: Arc<aiden_goals::GoalCheckRunner>,
    pub background_jobs: Arc<BackgroundJobs>,
    pub pr_follows: PullRequestFollows,
    pub subagents: Arc<crate::subagents_ui::DesktopSubagentRuntime>,
    pub browser: Arc<aiden_browser::engine::BrowserService>,
    pub design: Arc<crate::design::DesktopDesignRuntime>,
    pub folder_memory_moves: aiden_memory::FolderMemoryMoves<aiden_memory::FileFolderMemoryMovesDeps>,
    pub analytics: Arc<aiden_analytics::service::AnalyticsService>,
    /// `chatApplicationService`, set once the app's stores exist; a replaced folder's chats learn
    /// where they run now through it.
    pub chat_application: crate::quit::LateSlot<ChatApplicationService<DesktopChatApplicationDeps>>,
}

/// [`WorkspaceHost`] over the desktop's profile.
pub struct DesktopWorkspaceHost {
    stores: Arc<PortableConfigStores>,
    chats: Arc<ChatStore>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    home: PathBuf,
    user_data: PathBuf,
    operations: Arc<WorkspaceOperationRegistry>,
    mutations: Arc<WorkspaceMutationGate>,
    runtime: Option<Arc<WorkspaceRuntime>>,
}

/// What [`DesktopWorkspaceHost::service`] needs of the profile.
pub struct WorkspaceProfile {
    pub stores: Arc<PortableConfigStores>,
    pub chats: Arc<ChatStore>,
    pub ids: Arc<dyn IdSource>,
    pub clock: Arc<dyn Clock>,
    pub home: PathBuf,
    pub user_data: PathBuf,
    /// `workspaceOperationRegistry`, shared with the chat service.
    pub operations: Arc<WorkspaceOperationRegistry>,
    /// `workspaceMutationGate`, shared by everything that runs in this profile's workspaces.
    pub mutations: Arc<WorkspaceMutationGate>,
}

impl DesktopWorkspaceHost {
    /// The workspace service over `profile` and, in the app, what runs in it.
    pub fn service(profile: WorkspaceProfile, runtime: Option<Arc<WorkspaceRuntime>>) -> Arc<WorkspaceService> {
        Arc::new(WorkspaceService::new(Self::open(profile, runtime)))
    }

    fn open(profile: WorkspaceProfile, runtime: Option<Arc<WorkspaceRuntime>>) -> Arc<Self> {
        let WorkspaceProfile { stores, chats, ids, clock, home, user_data, operations, mutations } = profile;
        Arc::new(Self { stores, chats, ids, clock, home, user_data, operations, mutations, runtime })
    }

    pub(crate) fn stores(&self) -> &PortableConfigStores {
        &self.stores
    }

    pub(crate) fn user_data(&self) -> &Path {
        &self.user_data
    }

    pub(crate) fn operations(&self) -> &Arc<WorkspaceOperationRegistry> {
        &self.operations
    }

    pub(crate) fn mutations(&self) -> &Arc<WorkspaceMutationGate> {
        &self.mutations
    }

    /// The app's async runtime, once it has started.
    pub(crate) fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        self.runtime.as_ref().and_then(|runtime| runtime.links.handle())
    }

    /// The way to the window from another thread, in the app.
    pub(crate) fn window(&self) -> Option<crate::app_proposals::Window> {
        self.runtime.as_ref().map(|runtime| crate::app_proposals::Window::new(runtime.ui.clone()))
    }

    fn chat_ids(&self, workspace_id: Option<&str>) -> Result<Vec<Object>, String> {
        match self.chats.list(workspace_id) {
            Ok(list) => Ok(list),
            // No chat was ever saved in this profile.
            Err(ChatStoreError::Io(error))
                if error.kind() == std::io::ErrorKind::NotFound && !self.user_data.join("chats").exists() =>
            {
                Ok(Vec::new())
            }
            Err(error) => Err(error.to_string()),
        }
    }

    /// Runs `work` against the scheduler, if it runs in this profile.
    fn with_scheduler<F>(
        &self,
        work: impl FnOnce(Arc<aiden_schedule::service::ScheduleServiceCore>) -> F,
    ) -> Result<(), String>
    where
        F: Future<Output = Result<(), String>> + Send,
    {
        let Some(scheduler) = crate::schedule_runtime::scheduler_for(&self.stores) else { return Ok(()) };
        run_to_end(Some(scheduler.handle.clone()), work(Arc::clone(&scheduler.core)))?
    }
}

/// Runs `future` to its end from any thread, off the caller's own runtime.
pub(crate) fn run_to_end<F>(handle: Option<tokio::runtime::Handle>, future: F) -> Result<F::Output, String>
where
    F: Future + Send,
    F::Output: Send,
{
    let run = || match handle {
        Some(handle) => Ok(handle.block_on(future)),
        None => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map(|runtime| runtime.block_on(future))
            .map_err(|error| error.to_string()),
    };
    std::thread::scope(|scope| {
        scope.spawn(run).join().unwrap_or_else(|_| Err("The workspace change stopped unexpectedly.".to_owned()))
    })
}

fn saved_object(saved: Value) -> Result<Object, String> {
    saved.as_object().cloned().ok_or_else(|| "Invalid workspace.".to_owned())
}

fn text(record: &Object, key: &str) -> Option<String> {
    record.get(key).and_then(Value::as_str).filter(|value| !value.is_empty()).map(str::to_owned)
}

/// `cancelWorkspaceAndSettle`'s view of the live replies.
struct LiveGenerations<'a> {
    runtime: &'a WorkspaceRuntime,
    chats: &'a ChatStore,
}

impl WorkspaceGenerations for LiveGenerations<'_> {
    fn generations(&self) -> Vec<WorkspaceGeneration> {
        let Some(service) = self.runtime.links.generations() else { return Vec::new() };
        service
            .live_turns()
            .into_iter()
            .map(|(id, chat_id)| WorkspaceGeneration {
                id,
                workspace_id: self.chats.get_meta(&chat_id).ok().flatten().and_then(|chat| text(&chat, "workspaceId")),
            })
            .collect()
    }
    fn cancel(&self, generation_id: &str) {
        if let Some(service) = self.runtime.links.generations() {
            service.cancel_for_workspace_change(generation_id);
        }
    }
    fn abort_children(&self, workspace_id: &str) {
        self.runtime.subagents.runtime_registry().abort_workspace_now(workspace_id);
    }
    fn has_children(&self, workspace_id: &str) -> bool {
        self.runtime.subagents.runtime_registry().has_workspace_children_now(workspace_id)
    }
}

impl WorkspaceHost for DesktopWorkspaceHost {
    fn list_workspaces(&self) -> Result<Vec<Object>, String> {
        let workspaces = self.stores.list_workspaces().map_err(|error| error.to_string())?;
        Ok(workspaces.into_iter().filter_map(|workspace| workspace.as_object().cloned()).collect())
    }
    fn get_workspace(&self, workspace_id: &str) -> Result<Option<Object>, String> {
        let workspace = self.stores.get_workspace(workspace_id).map_err(|error| error.to_string())?;
        Ok(workspace.and_then(|workspace| workspace.as_object().cloned()))
    }
    fn save_workspace(&self, workspace: &Object, guard: Option<SaveGuard<'_>>) -> Result<Object, String> {
        let assert = |current: Option<&Value>| -> Result<(), StoreError> {
            guard.map_or(Ok(()), |guard| guard(current.and_then(Value::as_object)).map_err(StoreError::other))
        };
        let saved = self
            .stores
            .save_workspace(&Value::Object(workspace.clone()), Some(&assert))
            .map_err(|error| error.to_string())
            .and_then(saved_object)?;
        if let Some(runtime) = &self.runtime
            && let Some(id) = text(&saved, "id")
        {
            runtime.design.register_workspace(crate::design::DesignWorkspaceRecord {
                id,
                folder_path: text(&saved, "folderPath").map(PathBuf::from),
                permission: crate::design::design_workspace_permission(saved.get("permission").and_then(Value::as_str)),
                no_workspace: saved.get("noWorkspace") == Some(&Value::Bool(true)),
            });
        }
        Ok(saved)
    }
    fn remove_workspace(&self, workspace_id: &str) -> Result<(), String> {
        self.stores.remove_workspace(workspace_id).map(drop).map_err(|error| error.to_string())
    }

    fn begin_mutation(&self, workspace_id: &str) -> Result<Box<dyn Send>, String> {
        let mutation = self.mutations.begin(workspace_id).map_err(|refusal| refusal.to_string())?;
        Ok(Box::new(mutation))
    }
    fn settle_operations(&self, workspace_id: &str) -> Result<(), String> {
        self.operations.cancel_and_settle(workspace_id, None, None)
    }
    fn cancel_generations(&self, workspace_id: &str) -> Result<(), String> {
        let Some(runtime) = &self.runtime else { return Ok(()) };
        cancel_workspace_generations_and_settle(
            &LiveGenerations { runtime, chats: &self.chats },
            workspace_id,
            GENERATIONS_DID_NOT_STOP,
            GENERATION_SETTLEMENT,
        )
    }
    fn cancel_schedules(&self, workspace_id: &str) -> Result<(), String> {
        self.with_scheduler(|core| async move { core.cancel_workspace(workspace_id).await })
    }
    fn resume_schedules(&self, workspace_id: &str) -> Result<(), String> {
        self.with_scheduler(|core| async move { core.resume_workspace(workspace_id).await })
    }
    fn close_terminals(&self, workspace_id: &str) {
        if let Some(runtime) = &self.runtime {
            runtime.ui.try_send(UiEvent::App(AppEvent::CloseWorkspacePanes { workspace_id: workspace_id.to_owned() }));
        }
    }
    fn close_browser(&self, workspace_id: &str) {
        if let Some(runtime) = &self.runtime {
            runtime.browser.close_for_workspace(workspace_id);
        }
    }
    fn close_follow_through(&self, workspace_id: &str) -> Result<Option<FinishFollowThrough>, String> {
        let Some(runtime) = self.runtime.clone() else { return Ok(None) };
        let chat_ids: Vec<String> =
            self.chat_ids(Some(workspace_id))?.iter().filter_map(|chat| text(chat, "id")).collect();
        let resume_polls = runtime.pr_follows.pause_chats(chat_ids.clone());
        let interrupted = run_to_end(runtime.links.handle(), runtime.checks.interrupt_workspace(workspace_id));
        // Stopping the jobs clears each chat's quiet window through their change notice.
        let stopped = interrupted
            .and_then(|()| runtime.background_jobs.stop_workspace(workspace_id, JobEndReason::AccessChanged));
        if let Err(error) = stopped {
            resume_polls();
            return Err(error);
        }
        Ok(Some(Box::new(move |committed| {
            if committed {
                crate::github_pr::end_follows(&runtime.pr_follows, &chat_ids);
                runtime.goal_loop.access_changed(&chat_ids);
            }
            resume_polls();
            Ok(())
        })))
    }
    fn remove_artifacts(&self, workspace_id: &str) -> Result<(), String> {
        // Logs its own failure; a removal never fails because of it.
        crate::artifacts_ui::remove_workspace_artifacts(&self.user_data, workspace_id);
        Ok(())
    }
    fn forget_approval_rules(&self, workspace_id: &str) -> Result<(), String> {
        let Some(runtime) = &self.runtime else { return Ok(()) };
        let owner = ApprovalRuleOwner::Workspace { workspace_id: workspace_id.to_owned() };
        runtime.approval_rules.forget_owner(&owner).map(drop).map_err(|error| error.to_string())
    }
    fn forget_tool_approvals(&self, workspace_id: &str) -> Result<(), String> {
        let Some(runtime) = &self.runtime else { return Ok(()) };
        runtime.rules.forget_workspace(workspace_id).map(drop).map_err(|error| error.to_string())
    }
    fn revoke_design_grants(&self, workspace_root: &str) {
        if let Some(runtime) = &self.runtime {
            runtime.design.grants.revoke_root(workspace_root);
        }
    }
    fn remove_design_canvas(&self, workspace_id: &str, folder: Option<&str>) -> Result<(), String> {
        let Some(runtime) = &self.runtime else { return Ok(()) };
        let cleanup = Arc::clone(&runtime.design.workspace_cleanup);
        run_to_end(
            runtime.design.rt_handle.clone(),
            async move { cleanup.remove_workspace(workspace_id, folder).await },
        )?
    }
    fn forget_design_apps(&self, workspace_id: &str, folder: &str) -> Result<(), String> {
        let Some(runtime) = &self.runtime else { return Ok(()) };
        let cleanup = Arc::clone(&runtime.design.workspace_cleanup);
        run_to_end(runtime.design.rt_handle.clone(), async move {
            cleanup.forget_workspace_apps(workspace_id, Some(folder)).await
        })?
    }
    fn track_design_operation(&self) -> Box<dyn Send> {
        match &self.runtime {
            Some(runtime) => Box::new(runtime.design.loader.track_blocking()),
            None => Box::new(()),
        }
    }

    fn create_scratch_directory(&self) -> Result<ScratchDirectory, String> {
        create_scratch_workspace_directory(&self.home.join(SCRATCH_DIR), &mut random_index_from(self.ids.as_ref()))
    }
    fn no_workspace(&self) -> Option<&dyn NoWorkspaceHost> {
        Some(self)
    }
    fn folder_missing(&self, workspace: &Object) -> Result<bool, String> {
        Ok(crate::workspace_folder::workspace_folder_missing(&Value::Object(workspace.clone())))
    }
    fn after_folder_changed(&self, workspace: &Object, _previous_folder: &str) -> Result<(), String> {
        match self.runtime.as_ref().and_then(|runtime| runtime.chat_application.get()) {
            Some(chats) => chats.workspace_folder_changed(workspace),
            None => Ok(()),
        }
    }
    fn begin_folder_memory_move(
        &self,
        workspace_id: &str,
        previous_folder: &str,
        next_folder: &str,
    ) -> Result<Option<FinishMemoryMove>, String> {
        let Some(runtime) = &self.runtime else { return Ok(None) };
        let scope = |folder: &str| aiden_memory::shared_workspace_scope_id(Path::new(folder));
        let intent = runtime.folder_memory_moves.begin(aiden_memory::FolderMemoryMove {
            workspace_id: workspace_id.to_owned(),
            from: scope(previous_folder),
            to: scope(next_folder),
        })?;
        Ok(Some(Box::new(move |saved| intent.finish(saved))))
    }

    fn create_id(&self) -> String {
        aiden_subagents::safe_text::new_safe_uuid(self.ids.as_ref())
    }
    fn now(&self) -> i64 {
        self.clock.now_ms()
    }
    fn changed(&self) {
        if let Some(runtime) = &self.runtime {
            runtime.ui.try_send(UiEvent::App(AppEvent::WorkspacesChanged));
        }
    }
    fn report(&self, event: WorkspaceEvent) {
        let Some(runtime) = &self.runtime else { return };
        let mut props = Object::new();
        let name = match event {
            WorkspaceEvent::Added(kind) => {
                props.insert("kind", kind.as_str().into());
                "workspace_added"
            }
            WorkspaceEvent::ApprovalModeChanged(mode) => {
                props.insert("mode", mode.map_or("global", |mode| mode.as_str()).into());
                props.insert("scope", "workspace".into());
                "approval_mode_changed"
            }
        };
        runtime.analytics.track_raw(name, Some(&props));
    }
    fn log_error(&self, area: &str, message: &str, error: &str) {
        eprintln!("aiden: {area}: {message} {error}");
    }
}

impl NoWorkspaceHost for DesktopWorkspaceHost {
    fn create_directory(&self) -> Result<PathBuf, String> {
        let root = self.user_data.join(CHAT_FOLDERS_DIR);
        aiden_fs::ensure_private_directory(&root, aiden_fs::Existing::Harden, &self.home, &self.user_data)
            .map_err(|error| error.to_string())?;
        create_scratch_workspace_directory(&root, &mut random_index_from(self.ids.as_ref()))
            .map(|created| created.folder_path)
    }
    fn workspace_ids_with_chats(&self) -> Result<HashSet<String>, String> {
        Ok(self.chat_ids(None)?.iter().filter_map(|chat| text(chat, "workspaceId")).collect())
    }
    fn chat_ids_in(&self, workspace_id: &str) -> Result<Vec<String>, String> {
        Ok(self.chat_ids(Some(workspace_id))?.iter().filter_map(|chat| text(chat, "id")).collect())
    }
    fn trash(&self, folder: &Path) -> Result<(), String> {
        // The person already removed it: nothing is left to keep.
        if !folder.exists() {
            return Ok(());
        }
        // Only a chat's own private folder is ever thrown away with the chat.
        let private = folder.parent() == Some(self.user_data.join(CHAT_FOLDERS_DIR).as_path())
            && std::fs::symlink_metadata(folder).is_ok_and(|metadata| metadata.is_dir());
        if !private {
            return Err("It is not one of Aiden's private chat folders.".to_owned());
        }
        crate::design::trash_file_to_os_trash(folder, &self.home)
    }
}

/// The app's workspace service and the gates its chats share.
pub struct DesktopWorkspaces {
    pub service: Arc<WorkspaceService>,
    /// The steps the service runs, for the managed-worktree transaction that removes a record itself.
    pub host: Arc<DesktopWorkspaceHost>,
    pub operations: Arc<WorkspaceOperationRegistry>,
    /// `workspaceMutationGate`: the one gate this app's chats, worktrees and phone turns share.
    pub mutations: Arc<WorkspaceMutationGate>,
    /// `chatWorkspaceMutationGate`: an empty chat moving against its first reply starting.
    pub chat_moves: ChatWorkspaceMutationGate,
    pub runtime: Arc<WorkspaceRuntime>,
    /// The Files editor's unsaved files, kept current by the window.
    pub unsaved: Arc<crate::environment_ui::files::session::UnsavedFiles>,
}

impl DesktopWorkspaces {
    /// One service over `profile` and what runs in it.
    pub fn new(profile: WorkspaceProfile, runtime: WorkspaceRuntime) -> Self {
        let operations = Arc::clone(&profile.operations);
        let mutations = Arc::clone(&profile.mutations);
        let runtime = Arc::new(runtime);
        let host = DesktopWorkspaceHost::open(profile, Some(Arc::clone(&runtime)));
        let service = Arc::new(WorkspaceService::new(Arc::clone(&host) as Arc<dyn WorkspaceHost>));
        Self {
            service,
            host,
            operations,
            mutations,
            chat_moves: ChatWorkspaceMutationGate::default(),
            runtime,
            unsaved: Arc::default(),
        }
    }
}

impl std::fmt::Debug for DesktopWorkspaces {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopWorkspaces").finish_non_exhaustive()
    }
}
