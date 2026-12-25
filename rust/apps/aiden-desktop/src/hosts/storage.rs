//! Settings → Storage desktop host: `main/services/storage-usage-main.ts` over the app's real
//! stores, driving `aiden-feature-scheduled::storage_page` (React `storage-settings.tsx`).
//!
//! The scan, preview and cleanup run in [`aiden_storage_usage::StorageUsageService`] on the
//! tokio runtime, never on the UI thread, and only once the Storage page is open (React's mount
//! effect), not at startup. Answers come back over a channel that [`poll`] drains. A deletion
//! needs the window's own state (the chat cache, the workspace list, open terminals), so the
//! service's `removeChat`/`removeWorktree`/`clearLogs` ports hand it to the UI thread and wait:
//! the chat goes through the chat application service and `after_chat_removed` (the chat list's
//! own delete), the worktree through [`ManagedWorktrees::remove`] on a thread of its own
//! (`git:deleteManagedWorktree`), as Git can take its time.
//!
//! NOTE R-sched: split out of hosts/scheduled.rs so storage, Apps using Aiden and schedules have
//! separate owners.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_feature_scheduled::storage_page::{
    self, PreviewTicket, StorageChangeKind, StorageLoadMode, StoragePageHost, StorageSettingsState,
};
use aiden_git::GitService;
use aiden_json::Value;
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;
use aiden_storage_usage::service::AssertStillSafe;
use aiden_storage_usage::{
    StorageBroadcastEvent, StorageBroadcastKind, StorageChatMeta, StorageCleanupRequest, StorageCleanupScope,
    StorageItemInUseError, StorageManagedWorktree, StorageProtectionReason, StorageServiceDependencies,
    StorageServiceError, StorageUsageService, StorageWorkspace, WorktreeGitState, WorktreeGitStateTarget,
    aiden_browser_partition_name, create_storage_usage_service, is_browser_cache_directory_name,
};
use aiden_ui::toast::ToastKind;
use async_trait::async_trait;

use crate::app::{App, WakeSlot};
use crate::app_proposals::Window;
use crate::worktree_delete::ManagedWorktrees;

/// What the UI thread is asked to do for the service, with where to answer.
enum UiRequest {
    RemoveChat(String),
    RemoveWorktree(String),
    ClearLogs,
}

/// Where a [`UiRequest`] is answered.
type UiReply = tokio::sync::oneshot::Sender<Result<(), StorageServiceError>>;

enum StorageEvent {
    Report {
        id: u64,
        result: Result<aiden_storage_usage::StorageReport, String>,
    },
    Preview {
        request: StorageCleanupRequest,
        ticket: PreviewTicket,
        result: Result<aiden_storage_usage::StorageCleanupPreview, String>,
    },
    Cleanup {
        result: Result<aiden_storage_usage::StorageCleanupResult, String>,
    },
    Changed(StorageChangeKind),
    Ui {
        request: UiRequest,
        reply: UiReply,
    },
}

/// Facts only the UI thread knows, refreshed every frame for the service's synchronous checks.
#[derive(Default)]
struct UiFacts {
    /// Chats with a reply or a compaction running in this window.
    live_chats: HashSet<String>,
    /// Workspaces with a terminal, on screen or not.
    terminal_workspaces: HashSet<String>,
    /// Terminals are still arriving, and may belong to any workspace.
    terminals_arriving: bool,
    /// Workspaces a removal is running for (`workspaceMutationGate.isChanging`).
    changing: HashSet<String>,
}

impl UiFacts {
    fn may_have_terminal(&self, workspace_id: &str) -> bool {
        self.terminals_arriving || self.terminal_workspaces.contains(workspace_id)
    }
}

/// Settings → Storage's desktop state.
pub(crate) struct DesktopStorage {
    pub(crate) page: StorageSettingsState,
    service: Option<StorageUsageService>,
    runtime: Option<tokio::runtime::Handle>,
    /// Whether the service was built over the background half (and so sees its busy chats).
    with_background: bool,
    /// A runtime of our own when the app's background half has not started.
    own_runtime: Option<Arc<tokio::runtime::Runtime>>,
    facts: Arc<Mutex<UiFacts>>,
    tx: Sender<StorageEvent>,
    rx: Receiver<StorageEvent>,
}

impl Default for DesktopStorage {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            page: StorageSettingsState::default(),
            service: None,
            runtime: None,
            with_background: false,
            own_runtime: None,
            facts: Arc::default(),
            tx,
            rx,
        }
    }
}

impl DesktopStorage {
    /// `storageUsageService.shutdown()`: the quit waits for the item being deleted and no other
    /// one starts. `None` when Settings → Storage was never opened.
    pub(crate) fn end_cleanup(&mut self) -> Option<aiden_kernel::TeardownWork> {
        let (service, runtime) = (self.service.take()?, self.runtime.clone()?);
        // This thread is quitting and answers no more: whatever the cleanup asked it is dropped.
        (self.tx, self.rx) = channel();
        Some(Box::new(move || runtime.block_on(service.shutdown())))
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The service's ports over the desktop (`storage-usage-main.ts`).
struct DesktopStorageDeps {
    user_data: PathBuf,
    stores: Arc<aiden_config::PortableConfigStores>,
    chats: Arc<aiden_chats::ChatStore>,
    triage: Arc<aiden_chats::ChatTriageStore>,
    schedules: Arc<aiden_schedule::ScheduleStore>,
    generation: Option<aiden_chat_orchestration::GenerationService>,
    git: Arc<GitService>,
    facts: Arc<Mutex<UiFacts>>,
    clock: Arc<dyn aiden_core::Clock>,
    tx: Mutex<Sender<StorageEvent>>,
    wake: WakeSlot,
    post_turn_settlement: Arc<aiden_chat_orchestration::PostTurnSettlementQueue>,
}

impl DesktopStorageDeps {
    fn send(&self, event: StorageEvent) {
        drop(lock(&self.tx).send(event));
        self.wake.wake();
    }

    /// Hands `request` to the UI thread and waits for its answer.
    async fn on_ui(&self, request: UiRequest) -> Result<(), StorageServiceError> {
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.send(StorageEvent::Ui { request, reply });
        answer.await.unwrap_or_else(|_| Err(StorageServiceError::Other("Aiden was quitting.".to_owned())))
    }

    /// `llmClient.isChatBusy`: a reply or compaction is running for the chat.
    fn chat_busy(&self, chat_id: &str) -> bool {
        self.generation.as_ref().is_some_and(|service| service.is_busy(chat_id))
            || lock(&self.facts).live_chats.contains(chat_id)
    }
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn num_field(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_f64).unwrap_or(0.0) as i64
}

fn in_use(error: StorageItemInUseError) -> StorageServiceError {
    StorageServiceError::InUse(error)
}

#[async_trait]
impl StorageServiceDependencies for DesktopStorageDeps {
    fn profile_root(&self) -> PathBuf {
        self.user_data.clone()
    }

    async fn list_workspaces(&self) -> Result<Vec<StorageWorkspace>, String> {
        let local = self.stores.local.load().map_err(|error| error.to_string())?;
        Ok(local
            .get("workspaces")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|workspace| {
                let id = str_field(workspace, "id")?.to_owned();
                let managed_worktree = workspace.get("managedWorktree").and_then(|managed| {
                    Some(StorageManagedWorktree {
                        repository_path: PathBuf::from(str_field(managed, "repositoryPath")?),
                        worktree_path: PathBuf::from(str_field(managed, "worktreePath")?),
                        branch: str_field(managed, "branch")?.to_owned(),
                    })
                });
                Some(StorageWorkspace {
                    name: str_field(workspace, "name").unwrap_or("Workspace").to_owned(),
                    managed_worktree,
                    created_at: num_field(workspace, "createdAt"),
                    updated_at: num_field(workspace, "updatedAt"),
                    id,
                })
            })
            .collect())
    }

    async fn list_chats(&self) -> Result<Vec<StorageChatMeta>, String> {
        let rows = match self.chats.list(None) {
            Ok(rows) => rows,
            // A profile that never saved a chat has no index yet: `chatStore.list()` is empty.
            Err(_) if !self.user_data.join("chats").join("index.json").exists() => Vec::new(),
            Err(error) => return Err(error.to_string()),
        };
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let row = Value::Object(row);
                Some(StorageChatMeta {
                    id: str_field(&row, "id")?.to_owned(),
                    title: str_field(&row, "title").unwrap_or_default().to_owned(),
                    workspace_id: str_field(&row, "workspaceId").map(str::to_owned),
                    created_at: num_field(&row, "createdAt"),
                    updated_at: num_field(&row, "updatedAt"),
                    owned: row.get("owner").is_some_and(|v| !matches!(v, Value::Null))
                        || row.get("botId").is_some_and(|v| !matches!(v, Value::Null)),
                })
            })
            .collect())
    }

    fn is_chat_busy(&self, chat_id: &str) -> bool {
        self.chat_busy(chat_id)
    }

    fn is_workspace_changing(&self, workspace_id: &str) -> bool {
        lock(&self.facts).changing.contains(workspace_id)
    }

    fn has_open_terminal(&self, workspace_id: &str) -> bool {
        lock(&self.facts).may_have_terminal(workspace_id)
    }

    async fn pinned_chat_ids(&self) -> Result<HashSet<String>, String> {
        let snapshot = self.triage.snapshot().map_err(|error| error.to_string())?;
        Ok(snapshot.chats.into_iter().filter(|(_, entry)| entry.pinned_at.is_some()).map(|(id, _)| id).collect())
    }

    async fn scheduled_task_workspace_ids(&self) -> Result<Vec<String>, String> {
        Ok(self.schedules.list().await.into_iter().filter_map(|task| task.workspace_id).collect())
    }

    async fn remove_worktree(
        &self,
        workspace_id: &str,
        assert_still_safe: AssertStillSafe<'_>,
    ) -> Result<(), StorageServiceError> {
        // The validator runs before anything is stopped; the UI thread checks the window's own
        // facts again right before the removal (`workspaceWorktreeApplicationService.remove`).
        assert_still_safe().map_err(in_use)?;
        self.on_ui(UiRequest::RemoveWorktree(workspace_id.to_owned())).await
    }

    async fn remove_chat(
        &self,
        chat_id: &str,
        assert_still_safe: AssertStillSafe<'_>,
    ) -> Result<(), StorageServiceError> {
        assert_still_safe().map_err(in_use)?;
        crate::turns::post_turn::drain(&self.post_turn_settlement, chat_id).await;
        assert_still_safe().map_err(in_use)?;
        self.on_ui(UiRequest::RemoveChat(chat_id.to_owned())).await
    }

    async fn worktree_git_state(
        &self,
        repository_path: &Path,
        worktree_path: &Path,
        branch: &str,
    ) -> Result<WorktreeGitState, String> {
        let (git, repository, worktree, branch) =
            (Arc::clone(&self.git), repository_path.to_owned(), worktree_path.to_owned(), branch.to_owned());
        tokio::task::spawn_blocking(move || {
            let dirty = aiden_worktrees::managed_git::ManagedWorktreeGit::new(&git)
                .managed_worktree_dirty_state(&repository, &worktree)
                .map_err(|error| error.to_string())?;
            let unpushed =
                git.managed_worktree_unpushed_commits(&repository, &branch, None).map_err(|error| error.to_string())?;
            Ok(WorktreeGitState { uncommitted: dirty.uncommitted, unpushed: unpushed as usize })
        })
        .await
        .map_err(|error| error.to_string())?
    }

    async fn worktree_git_states(
        &self,
        targets: Vec<WorktreeGitStateTarget>,
        mut cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Vec<Option<WorktreeGitState>> {
        let (git, token, count) = (Arc::clone(&self.git), aiden_git::CancelToken::new(), targets.len());
        let mut reading = tokio::task::spawn_blocking({
            let token = token.clone();
            move || {
                let targets: Vec<_> = targets
                    .into_iter()
                    .map(|target| aiden_git::WorktreeStateTarget {
                        repository_path: target.repository_path,
                        worktree_path: target.worktree_path,
                        branch: target.branch,
                    })
                    .collect();
                git.managed_worktree_states(&targets, &token)
            }
        });
        let stopped = async move {
            if cancel.wait_for(|cancelled| *cancelled).await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        let states = tokio::select! {
            states = &mut reading => states,
            () = stopped => {
                token.cancel();
                reading.await
            }
        };
        let state = |state: aiden_git::WorktreeState| WorktreeGitState {
            uncommitted: state.uncommitted as usize,
            unpushed: state.unpushed as usize,
        };
        states.map_or_else(|_| vec![None; count], |states| states.into_iter().map(|s| s.map(state)).collect())
    }

    async fn read_transcript(&self, file_path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
        // `readRegularFile`: a regular file no larger than the bound, or nothing.
        let meta = tokio::fs::symlink_metadata(file_path).await.ok()?;
        if !meta.is_file() || meta.len() > max_bytes as u64 {
            return None;
        }
        let bytes = tokio::fs::read(file_path).await.ok()?;
        (bytes.len() <= max_bytes).then_some(bytes)
    }

    async fn clear_logs(&self) -> Result<(), String> {
        self.on_ui(UiRequest::ClearLogs).await.map_err(|error| error.to_string())
    }

    async fn clear_browser_cache(&self) -> Result<(), String> {
        // Only cache folders are emptied: the app's own `Cache`, `Code Cache` and `GPUCache`,
        // and the same folders inside each Aiden browser partition. Cookies and site data stay,
        // so nobody is signed out.
        let root = self.user_data.clone();
        tokio::task::spawn_blocking(move || clear_browser_caches(&root)).await.map_err(|error| error.to_string())?
    }

    fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    fn broadcast(&self, event: StorageBroadcastEvent) {
        self.send(StorageEvent::Changed(match event.kind {
            StorageBroadcastKind::ScanStarted => StorageChangeKind::ScanStarted,
            StorageBroadcastKind::ScanFinished => StorageChangeKind::ScanFinished,
        }));
    }

    fn log_error(&self, area: &str, message: &str, error: &str) {
        eprintln!("aiden: {area}: {message}: {error}");
    }
}

/// Empties every cache folder Clear cache owns under `root`.
fn clear_browser_caches(root: &Path) -> Result<(), String> {
    let mut targets: Vec<PathBuf> = ["Cache", "Code Cache", "GPUCache"].iter().map(|name| root.join(name)).collect();
    if let Ok(entries) = std::fs::read_dir(root.join("Partitions")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if aiden_browser_partition_name(&name).is_none() {
                continue;
            }
            if let Ok(inner) = std::fs::read_dir(entry.path()) {
                for cache in inner.flatten() {
                    if is_browser_cache_directory_name(&cache.file_name().to_string_lossy()) {
                        targets.push(cache.path());
                    }
                }
            }
        }
    }
    let mut failed = None;
    for target in targets {
        let Ok(meta) = std::fs::symlink_metadata(&target) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&target) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let removed = match entry.file_type() {
                Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(&path),
                _ => std::fs::remove_file(&path),
            };
            if let Err(error) = removed
                && error.kind() != std::io::ErrorKind::NotFound
            {
                failed = Some(error.to_string());
            }
        }
    }
    failed.map_or(Ok(()), Err)
}

// ── App side ───────────────────────────────────────────────────────────────────────────────────

fn on_storage_page(app: &App) -> bool {
    matches!(app.route(), Route::Settings { .. }) && app.settings_ui.section == SettingsSection::Storage
}

/// Builds the service once (after the background half, so busy chats are known).
fn ensure_service(app: &mut App) {
    let background = app.services.background.as_ref();
    if app.storage.service.is_some() && (background.is_none() || app.storage.with_background) {
        return;
    }
    let runtime = match background {
        Some(background) => background.runtime.handle().clone(),
        None => {
            let own = match &app.storage.own_runtime {
                Some(own) => Arc::clone(own),
                None => match tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build() {
                    Ok(rt) => {
                        let rt = Arc::new(rt);
                        app.storage.own_runtime = Some(Arc::clone(&rt));
                        rt
                    }
                    Err(_) => return,
                },
            };
            own.handle().clone()
        }
    };
    let deps = DesktopStorageDeps {
        user_data: app.paths.user_data.clone(),
        stores: Arc::clone(&app.services.stores),
        chats: Arc::clone(&app.services.chats),
        triage: Arc::clone(&app.inbox.triage_store),
        schedules: Arc::clone(&app.scheduled.schedule_store),
        generation: background.map(|background| background.service.clone()),
        git: crate::workspace_folder::shared_git_service(app),
        facts: Arc::clone(&app.storage.facts),
        clock: app.env.clock.clone(),
        tx: Mutex::new(app.storage.tx.clone()),
        wake: app.services.wake.clone(),
        post_turn_settlement: Arc::clone(&app.services.post_turn_settlement),
    };
    if let Some(service) = app.storage.service.take() {
        // The background half started since: the next service sees its busy chats.
        runtime.spawn(async move { service.dispose().await });
    }
    app.storage.service = Some(create_storage_usage_service(Arc::new(deps)));
    app.storage.with_background = background.is_some();
    app.storage.runtime = Some(runtime);
}

fn spawn<F>(app: &App, future: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if let Some(runtime) = &app.storage.runtime {
        runtime.spawn(future);
    }
}

fn scope(request: &StorageCleanupRequest) -> StorageCleanupScope {
    StorageCleanupScope {
        action: request.action,
        inactive_days: request.inactive_days,
        target_ids: request.target_ids.clone(),
    }
}

fn refresh_facts(app: &App) {
    let mut facts = lock(&app.storage.facts);
    facts.live_chats = app.turns.live.keys().chain(app.turns.manual_compacting.keys()).cloned().collect();
    facts.terminal_workspaces = app.terminal.workspaces().map(str::to_owned).collect();
    facts.terminals_arriving = app.terminal.is_adopting();
}

/// `AppSpec::poll` hook: mounts the page when Settings shows Storage, unmounts it when it leaves,
/// and lands the service's answers.
pub(crate) fn poll(app: &mut App) -> bool {
    let mut changed = false;
    let showing = on_storage_page(app);
    if showing || app.storage.service.is_some() {
        refresh_facts(app);
    }
    if showing && !app.storage.page.mounted {
        ensure_service(app);
        storage_page::mount(app);
        changed = true;
    } else if !showing && app.storage.page.mounted {
        storage_page::unmount(app);
        changed = true;
    }
    while let Ok(event) = app.storage.rx.try_recv() {
        changed = true;
        match event {
            StorageEvent::Report { id, result } => storage_page::report_landed(app, id, result),
            StorageEvent::Preview { request, ticket, result } => {
                storage_page::preview_landed(app, request, ticket, result);
            }
            StorageEvent::Cleanup { result } => storage_page::cleanup_landed(app, result),
            StorageEvent::Changed(kind) => storage_page::storage_changed(app, kind),
            StorageEvent::Ui { request, reply } => run_on_ui(app, request, reply),
        }
    }
    changed
}

/// The window's half of a deletion: the last live check, then the app's own deletion path.
fn run_on_ui(app: &mut App, request: UiRequest, reply: UiReply) {
    let answer = match request {
        UiRequest::RemoveChat(chat_id) => remove_chat(app, &chat_id),
        UiRequest::RemoveWorktree(workspace_id) => return remove_worktree(app, workspace_id, reply),
        UiRequest::ClearLogs => clear_logs(app).map_err(StorageServiceError::Other),
    };
    drop(reply.send(answer));
}

fn remove_chat(app: &mut App, chat_id: &str) -> Result<(), StorageServiceError> {
    let deleted_workspace = crate::workspaces::chat_workspace_id(app, chat_id);
    // `chatApplicationService.remove(chatId, { rejectFeatureOwned, assertCurrent })`:
    // `assertCurrent` runs once with admission closed, before anything is stopped, and
    // again in the final store write. Only the first may keep the chat; aborting at the
    // second would leave it half deleted.
    let generation = app.services.background.as_ref().map(|b| b.service.clone());
    let live_here = app.turns.live.contains_key(chat_id) || app.turns.manual_compacting.contains_key(chat_id);
    let checked = std::cell::Cell::new(false);
    let id = chat_id.to_owned();
    let assert_current = move |_: &aiden_json::Object| -> Result<(), String> {
        if checked.replace(true) {
            return Ok(());
        }
        let busy = live_here || generation.as_ref().is_some_and(|g| g.is_busy(&id));
        if busy { Err(IN_USE.to_owned()) } else { Ok(()) }
    };
    let service = app.chat_application();
    let options = aiden_chats::application::ChatMutationOptions {
        assert_current: Some(&assert_current),
        reject_feature_owned: true,
        ..Default::default()
    };
    match service.remove(chat_id, &options) {
        Ok(_) => {}
        Err(message) if message == IN_USE => {
            return Err(in_use(StorageItemInUseError::new(StorageProtectionReason::Active)));
        }
        Err(message) => return Err(StorageServiceError::Other(message)),
    }
    // The same follow-up the chat list's own delete does.
    app.after_chat_removed(chat_id, deleted_workspace.as_deref());
    Ok(())
}

/// Removes the worktree off this thread and answers once it is gone, or stays with the reason.
fn remove_worktree(app: &mut App, workspace_id: String, reply: UiReply) {
    if let Some(reason) = worktree_in_use(app, &workspace_id) {
        drop(reply.send(Err(in_use(StorageItemInUseError::new(reason)))));
        return;
    }
    let worktrees = ManagedWorktrees::of(app);
    let window = Window::new(app.services.ui.clone());
    let id = workspace_id.clone();
    let removal = move || {
        let mut kept = None;
        // The person may have come back to it since: the window looks again right before anything
        // is stopped (`assertStillSafe`).
        let mut still_unused = |_: &Value| {
            let id = id.clone();
            kept = window.call(move |app| Ok(worktree_in_use(app, &id)))?;
            if kept.is_some() { Err(IN_USE.into()) } else { Ok(()) }
        };
        let removed = worktrees.remove(None, &id, Some(&mut still_unused));
        // Answered from here: a quit waits for this item, and its window answers no more.
        drop(reply.send(match (removed, kept) {
            (Ok(_), _) => Ok(()),
            (Err(_), Some(reason)) => Err(in_use(StorageItemInUseError::new(reason))),
            (Err(error), None) => Err(StorageServiceError::Other(error.message)),
        }));
        Ok(())
    };
    let changing = workspace_id.clone();
    // A `reply` dropped unanswered fails the item, as when its thread cannot start.
    let started = app.run_apart(removal, move |app, _| {
        lock(&app.storage.facts).changing.remove(&workspace_id);
        app.reload_workspaces();
        app.reload_chats();
        app.sync();
    });
    if started.is_ok() {
        lock(&app.storage.facts).changing.insert(changing);
    }
}

/// Why this window needs the worktree now.
fn worktree_in_use(app: &App, workspace_id: &str) -> Option<StorageProtectionReason> {
    refresh_facts(app);
    let mut live = app.turns.live.keys().chain(app.turns.manual_compacting.keys());
    if live.any(|chat_id| crate::workspaces::chat_workspace_id(app, chat_id).as_deref() == Some(workspace_id)) {
        return Some(StorageProtectionReason::Active);
    }
    // The review names no unsaved edit, so none goes with the worktree.
    let folder = app.workspace_by_id(workspace_id).and_then(|workspace| workspace.folder_path.as_deref());
    if folder.is_some_and(|folder| app.environment_ui.unsaved_file_in(folder.as_ref()).is_some()) {
        return Some(StorageProtectionReason::Uncommitted);
    }
    lock(&app.storage.facts).may_have_terminal(workspace_id).then_some(StorageProtectionReason::Terminal)
}

const IN_USE: &str = "This item came into use before it could be removed.";

/// `clearLogs`: Aiden's logs and diagnostics through the diagnostics owner, then the terminal
/// scrollback (`deleteAllDiagnosticData` + `pruneExpiredDiagnosticCrashDumps` + history).
fn clear_logs(app: &mut App) -> Result<(), String> {
    let logs = app.paths.user_data.join("logs");
    let crash_dumps = app.paths.user_data.join("Crashpad");
    let roots = aiden_analytics::diagnostic_support::SupportRoots { logs_path: &logs, crash_dumps_path: &crash_dumps };
    aiden_analytics::diagnostic_support::delete_all_diagnostic_data(
        &app.services.diagnostics,
        &app.services.diagnostic_health,
        &roots,
    )
    .map_err(|_| "Aiden could not clear its logs.".to_owned())?;
    drop(aiden_analytics::diagnostic_support::prune_expired_diagnostic_crash_dumps(&crash_dumps));
    let history = app.paths.user_data.join("terminal-history");
    if let Ok(entries) = std::fs::read_dir(&history) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "log") {
                drop(std::fs::remove_file(path));
            }
        }
    }
    Ok(())
}

impl StoragePageHost for App {
    fn storage_settings(&self) -> &StorageSettingsState {
        &self.storage.page
    }

    fn storage_settings_mut(&mut self) -> &mut StorageSettingsState {
        &mut self.storage.page
    }

    fn storage_computer_noun(&self) -> &'static str {
        aiden_settings_core::copy::local_computer_noun(self.env.platform)
    }

    fn storage_viewport(&self) -> (f32, f32) {
        self.viewport()
    }

    fn storage_reduced_motion(&self) -> bool {
        self.applied.reduce_motion
    }

    fn storage_format_time(&self, at_ms: i64) -> String {
        aiden_limits::usage_limits::format_clock_time(
            &aiden_limits::zone::FixedOffset(self.sidebar.utc_offset_ms),
            at_ms,
        )
    }

    fn storage_request_report(&mut self, mode: StorageLoadMode, request_id: u64) {
        let (Some(service), tx, wake) =
            (self.storage.service.clone(), self.storage.tx.clone(), self.services.wake.clone())
        else {
            storage_page::report_landed(self, request_id, Err("Storage is unavailable.".to_owned()));
            return;
        };
        spawn(self, async move {
            let report = match mode {
                StorageLoadMode::Read => service.report().await,
                StorageLoadMode::Refresh => service.refresh().await,
            };
            drop(tx.send(StorageEvent::Report { id: request_id, result: Ok(report) }));
            wake.wake();
        });
    }

    fn storage_request_preview(&mut self, request: StorageCleanupRequest, ticket: PreviewTicket) {
        let (Some(service), tx, wake) =
            (self.storage.service.clone(), self.storage.tx.clone(), self.services.wake.clone())
        else {
            storage_page::preview_landed(self, request, ticket, Err("Storage is unavailable.".to_owned()));
            return;
        };
        spawn(self, async move {
            let preview = service.preview(&scope(&request)).await;
            drop(tx.send(StorageEvent::Preview { request, ticket, result: Ok(preview) }));
            wake.wake();
        });
    }

    fn storage_request_cleanup(&mut self, request: StorageCleanupRequest) {
        let (Some(service), tx, wake) =
            (self.storage.service.clone(), self.storage.tx.clone(), self.services.wake.clone())
        else {
            storage_page::cleanup_landed(self, Err("Storage is unavailable.".to_owned()));
            return;
        };
        spawn(self, async move {
            let result = service.cleanup(&scope(&request)).await.map_err(|error| error.to_string());
            drop(tx.send(StorageEvent::Cleanup { result }));
            wake.wake();
        });
    }

    fn storage_toast(&mut self, error: bool, message: &str) {
        self.toast_now(if error { ToastKind::Error } else { ToastKind::Success }, message, None);
    }

    fn storage_can_open_section(&self, section: SettingsSection) -> bool {
        aiden_settings_core::section::is_settings_section_available(section, &super::settings_capabilities())
    }

    fn storage_open_section(&mut self, section: SettingsSection) {
        App::navigate(self, Route::Settings { section: Some(section.id().to_owned()) });
    }
}

impl App {
    /// Whether Settings → Storage holds a measurement (nothing is measured before it opens).
    pub fn storage_measured(&self) -> bool {
        self.storage.page.report.is_some()
    }
}
