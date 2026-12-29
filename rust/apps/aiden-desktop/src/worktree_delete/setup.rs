//! The person's WorktreeSetup hooks in a managed worktree Aiden just made
//! (`workspace-worktree-application-service-main.ts` `onWorktreeCreated`,
//! `background-subagent-main.ts` `runWorktreeSetupHooks`): the window's worktrees, the ones a first
//! message, a phone or a started chat makes, and a helper's own.
//!
//! Only hooks the person approved run (the hook service decides that), with the project's own
//! scope, in the new folder. What makes the worktree waits for them, off the UI thread. A hook that
//! fails never takes the worktree back. While one runs it counts as work in the worktree, so
//! deleting the worktree stops it first.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aiden_chats::application::{SETTLEMENT_TIMEOUT_MESSAGE, WorkspaceOperationAdmission, WorkspaceOperationRegistry};
use aiden_config::PortableConfigStores;
use aiden_git::GitService;
use aiden_hooks::{ClosedFolder, HookDispatcher, HookService, WorktreeSetupHookInput};
use aiden_json::Value;
use aiden_skills::workspace_gate::WorkspaceMutationGate;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::app::{AppEvent, AppPaths, LaunchEnv, UiEvent, UiSender};
use crate::app_proposals::WindowTask;
use crate::quit::LateSlot;
use crate::workspace_host::run_to_end;

/// How long a stopped background hook may take to end before its folder is deleted.
const HOOK_SETTLEMENT: Duration = Duration::from_secs(5);

/// What running a new worktree's hooks needs. Shared by everything in the app that makes one.
#[derive(Clone)]
pub struct WorktreeSetup(Arc<Parts>);

struct Parts {
    hooks: HookService,
    stores: Arc<PortableConfigStores>,
    git: Arc<GitService>,
    operations: Arc<WorkspaceOperationRegistry>,
    mutations: Arc<WorkspaceMutationGate>,
    ui: UiSender,
    /// The background runtime while the app runs. A hook's background part outlives the wait.
    runtime: LateSlot<tokio::runtime::Handle>,
    /// Stops every run that is waited for; the app quits.
    quitting: CancellationToken,
    /// The runs that are waited for.
    runs: TaskTracker,
}

/// A worktree Aiden just created.
#[derive(Debug, Clone, Copy)]
pub struct NewWorktree<'a> {
    /// The workspace it was made from.
    pub source_workspace_id: &'a str,
    /// Its own workspace; a helper's worktree has none and names its parent's.
    pub workspace_id: &'a str,
    pub source_root: &'a Path,
    pub worktree_path: &'a Path,
    pub workspace_path: &'a Path,
    pub branch: &'a str,
}

/// Hooks waiting to run in one new worktree. From here on they are work in the worktree and in the
/// workspace it came from, so changing or deleting either one stops them first.
#[must_use = "the hooks run only when asked to"]
pub struct SetupRun {
    setup: WorktreeSetup,
    input: WorktreeSetupHookInput,
    stop: CancellationToken,
    held: Vec<(String, WorkspaceOperationAdmission)>,
}

impl std::fmt::Debug for WorktreeSetup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorktreeSetup").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for SetupRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SetupRun").field("worktree", &self.input.worktree_path).finish_non_exhaustive()
    }
}

impl WorktreeSetup {
    /// With the profile's hook service.
    pub fn open(
        paths: &AppPaths,
        env: &LaunchEnv,
        stores: &Arc<PortableConfigStores>,
        git: &Arc<GitService>,
        ui: &UiSender,
    ) -> Self {
        let ui = ui.clone();
        Self(Arc::new(Parts {
            hooks: crate::chat_hooks::open(&paths.user_data, &paths.home, env),
            stores: Arc::clone(stores),
            git: Arc::clone(git),
            operations: Arc::new(WorkspaceOperationRegistry::new()),
            mutations: Arc::new(WorkspaceMutationGate::new()),
            ui,
            runtime: LateSlot::default(),
            quitting: CancellationToken::new(),
            runs: TaskTracker::new(),
        }))
    }

    /// The profile's hook service.
    pub fn hooks(&self) -> HookService {
        self.0.hooks.clone()
    }

    /// `workspaceOperationRegistry`, the one everything in this profile shares.
    pub fn operations(&self) -> Arc<WorkspaceOperationRegistry> {
        Arc::clone(&self.0.operations)
    }

    /// `workspaceMutationGate`, the one everything in this profile shares.
    pub fn mutations(&self) -> Arc<WorkspaceMutationGate> {
        Arc::clone(&self.0.mutations)
    }

    /// The app started: hooks can run.
    pub fn attach(&self, runtime: tokio::runtime::Handle) {
        self.0.runtime.set(runtime);
    }

    /// The app closes: no more hooks start.
    pub fn detach(&self) {
        self.0.runtime.clear();
    }

    /// The hooks that may run in `created`, or nothing when the caller need not wait.
    pub fn plan(&self, created: NewWorktree<'_>) -> Option<SetupRun> {
        // The project's hooks are kept under its folder as the person added it.
        let source = self.0.stores.get_workspace(created.source_workspace_id).ok().flatten();
        let source_folder = source
            .as_ref()
            .and_then(|workspace| workspace.get("folderPath"))
            .and_then(Value::as_str)
            .map_or_else(|| created.source_root.to_path_buf(), PathBuf::from);
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let input = WorktreeSetupHookInput {
            source_folder_path: text(&source_folder),
            source_root: text(created.source_root),
            worktree_path: text(created.worktree_path),
            workspace_path: text(created.workspace_path),
            workspace_id: created.workspace_id.to_owned(),
            branch: created.branch.to_owned(),
        };
        if !aiden_hooks::has_worktree_setup_hooks(&input, self.dispatcher()) {
            return None;
        }
        let stop = self.0.quitting.child_token();
        let mut held = vec![created.workspace_id];
        if created.source_workspace_id != created.workspace_id {
            held.push(created.source_workspace_id);
        }
        let held = held
            .into_iter()
            .map(|id| {
                let operation = self.0.operations.admit(id);
                let signal = stop.clone();
                operation.on_abort(move || signal.cancel());
                (id.to_owned(), operation)
            })
            .collect();
        Some(SetupRun { setup: self.clone(), input, stop, held })
    }

    /// Sets up the worktree saved as `workspace_id` and waits: a first message goes out in a worktree
    /// that is ready, as in main.
    pub fn set_up_saved(&self, source_workspace_id: &str, workspace_id: &str) {
        let saved = self.0.stores.get_workspace(workspace_id).ok().flatten();
        if let Some(run) = saved.and_then(|workspace| self.plan_saved(source_workspace_id, &workspace)) {
            run.run();
        }
    }

    fn plan_saved(&self, source_workspace_id: &str, workspace: &Value) -> Option<SetupRun> {
        let managed = workspace.get("managedWorktree")?;
        let text = |record: &Value, key: &str| record.get(key).and_then(Value::as_str).map(str::to_owned);
        self.plan(NewWorktree {
            source_workspace_id,
            workspace_id: &text(workspace, "id")?,
            source_root: Path::new(&text(managed, "repositoryPath")?),
            worktree_path: Path::new(&text(managed, "worktreePath")?),
            workspace_path: Path::new(&text(workspace, "folderPath")?),
            branch: &text(managed, "branch")?,
        })
    }

    /// Stops the background hooks that still work in `folder`, which is about to be deleted. None
    /// starts there while the answer is held: a reply that ends meanwhile runs the person's hooks once
    /// more. Nothing is held while the app does not run, because no hook runs then.
    ///
    /// # Errors
    /// When one did not end in time; the folder must stay then.
    pub fn close(&self, folder: &Path) -> Result<Option<ClosedFolder>, String> {
        let Some(runtime) = self.0.runtime.get() else { return Ok(None) };
        let hooks = self.0.hooks.dispatcher().clone();
        run_to_end(
            Some(runtime),
            async move { tokio::time::timeout(HOOK_SETTLEMENT, hooks.close_folder(folder)).await },
        )?
        .map(Some)
        .map_err(|_| SETTLEMENT_TIMEOUT_MESSAGE.to_owned())
    }

    /// The app quits (`before-quit` in `hook-service-main.ts:64-71`): no hook outlives it. The ones a
    /// new worktree still waits for stop too, and no background hook starts any more.
    pub async fn shut_down(&self) {
        self.0.quitting.cancel();
        let hooks = self.0.hooks.dispatcher();
        hooks.shut_down_background_hooks();
        self.0.runs.close();
        tokio::join!(self.0.runs.wait(), hooks.when_background_idle());
    }

    fn dispatcher(&self) -> Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync> {
        let service = self.0.hooks.clone();
        Arc::new(move || Arc::new(aiden_chat_orchestration::service::ServiceDispatcher(service.clone())))
    }
}

impl SetupRun {
    /// Runs the hooks and waits for them. Never on the UI thread.
    pub fn run(self) {
        let Self { setup, input, stop, held } = self;
        let parts = &setup.0;
        // A quit waits for this.
        let running = parts.runs.token();
        let Some(runtime) = parts.runtime.get() else { return };
        // A change that began before the hooks were held did not see them, so it can be deleting
        // this folder already.
        let changing = held.iter().any(|(id, _)| parts.mutations.is_changing(Some(id)));
        if stop.is_cancelled() || changing || !Path::new(&input.worktree_path).is_dir() {
            return;
        }
        let ran = run_to_end(
            Some(runtime),
            aiden_hooks::run_worktree_setup_hooks_with_result(&input, setup.dispatcher(), Some(stop)),
        );
        drop((held, running));
        let ran = match ran {
            Ok(ran) => ran,
            Err(error) => {
                let error = aiden_shared::redaction::redact_diagnostic_text(&error.to_string());
                eprintln!("aiden: hooks: A WorktreeSetup hook could not finish; the worktree was kept. {error}");
                return;
            }
        };
        for notice in aiden_hooks::hook_lines_for_log(&ran.notices) {
            eprintln!("aiden: hooks: {notice}");
        }
        if !ran.ran_hooks.is_empty() {
            // What a hook changed shows at once.
            parts.git.invalidate_worktree_display_cache(Path::new(&input.worktree_path));
            let workspace_id = input.workspace_id;
            let shown = WindowTask::from_fn(move |s| s.git_changed(&workspace_id));
            // Nothing is left to refresh when the window is gone.
            parts.ui.try_send(UiEvent::App(AppEvent::WindowTask(shown)));
        }
    }
}
