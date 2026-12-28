//! Desktop workspace artifacts integration: real `WorkspaceArtifactStore`,
//! `WorkspaceArtifactRunner`, `WorkspaceArtifactHandlers`, `workspace_artifact` AgentTool,
//! Remote Saved Pages service, Keep-in-Artifacts transcript action, and the Environment panel's
//! `ArtifactsPanel` tab (`EnvironmentTab::Artifacts`).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_core::{AgentTool, CancelSignal};
use aiden_artifacts::file_policy::RegularFileError;
use aiden_artifacts::handlers::{
    WorkspaceArtifactChatMeta, WorkspaceArtifactChatVisual, WorkspaceArtifactFiles, WorkspaceArtifactHandlerDeps,
    WorkspaceArtifactHandlers,
};
use aiden_artifacts::runner::{
    WorkspaceArtifactRefreshOptions, WorkspaceArtifactRunContext, WorkspaceArtifactRunner, WorkspaceArtifactRunnerDeps,
};
use aiden_artifacts::store::{WorkspaceArtifactStore, WorkspaceArtifactStoreOptions};
use aiden_artifacts::tool::{WorkspaceArtifactToolOptions, create_workspace_artifact_tool};
use aiden_artifacts::types::{
    WorkspaceArtifactImportPreview, WorkspaceArtifactPermission, WorkspaceArtifactRevisionSummary,
    WorkspaceArtifactView, WorkspaceArtifactsChangedEvent,
};
use aiden_artifacts::view::workspace_artifact_change_request;
use aiden_chats::ChatStore;
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, EnvSnapshot};
use aiden_feature_transcript::TranscriptHost;
use aiden_feature_transcript::artifacts_panel::{
    ArtifactsPanelHost, ArtifactsPanelUi, ArtifactsState, ArtifactsWorkspace, artifacts_panel_sync,
    artifacts_panel_view, handle_artifact_page_action,
};
use aiden_feature_transcript::visuals::AidenUiEvaluatedAction;
use aiden_genui_core::aiden_ui::ChatUiVisualV1;
use aiden_json::Value as AidenValue;
use aiden_remote_server::workspace_artifacts::AidenRemoteWorkspaceArtifactService;
use rune::{El, Tx, col};

use crate::app::{App, UiSender};
use crate::environment_ui::EnvironmentTab;
use crate::remote_api::inbox_hints::{RemoteChange, RemoteChanges};

mod approval;

use approval::{ArtifactTurn, ArtifactTurns, on_own_runtime, store_options};

/// The path each owner's native dialog answered, taken by the handler call it was shown for.
type ChosenFiles = Arc<Mutex<HashMap<String, String>>>;

/// The desktop's page files (`workspaceArtifactFiles`). The window shows the native Export page /
/// Import page dialog (Rune's save/open panel) and hands its answer to the handler call, which
/// takes it here; with no answer the call is cancelled.
struct DesktopArtifactFiles {
    chosen: ChosenFiles,
}

#[async_trait::async_trait]
impl WorkspaceArtifactFiles for DesktopArtifactFiles {
    async fn choose_export_path(&self, owner: &str, _default_name: &str) -> Option<String> {
        self.chosen.lock().unwrap_or_else(PoisonError::into_inner).remove(owner)
    }

    async fn choose_import_file(&self, owner: &str) -> Option<String> {
        self.chosen.lock().unwrap_or_else(PoisonError::into_inner).remove(owner)
    }

    /// `writeFileAtomic(filePath, text, { mode: 0o600 })`.
    async fn write_file(&self, file_path: &str, text: &str) -> Result<(), String> {
        let target = PathBuf::from(file_path);
        let bytes = text.as_bytes().to_vec();
        tokio::task::spawn_blocking(move || {
            aiden_fs::durable::write_file_atomic(
                &target,
                &bytes,
                aiden_fs::durable::WriteAtomic { mode: Some(0o600), ..Default::default() },
            )
            .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn read_file(&self, file_path: &str, max_bytes: usize) -> Result<Vec<u8>, RegularFileError> {
        let bytes = tokio::fs::read(file_path).await.map_err(|_| RegularFileError::Unreadable)?;
        if bytes.len() > max_bytes {
            return Err(RegularFileError::TooLarge);
        }
        Ok(bytes)
    }
}

/// An IPC rejection's message without Electron's `Error invoking remote method '…': ` prefix.
fn strip_ipc(error: &str) -> &str {
    aiden_feature_transcript::visuals::strip_ipc_error_prefix(error)
}

/// The profile's live artifact store (`workspaceArtifactStore`, one per user-data folder), so a
/// removal anywhere in the app waits for that store's in-flight history writes.
fn live_artifact_stores() -> std::sync::MutexGuard<'static, HashMap<PathBuf, WorkspaceArtifactStore>> {
    static STORES: std::sync::LazyLock<Mutex<HashMap<PathBuf, WorkspaceArtifactStore>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
    STORES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `removeWorkspaceArtifacts(workspaceId)`: drops a removed workspace's pages. The workspace record
/// is already gone, so a failure here only leaves clutter and is logged rather than returned.
pub(crate) fn remove_workspace_artifacts(user_data: &std::path::Path, workspace_id: &str) {
    let store = live_artifact_stores().get(user_data).cloned().unwrap_or_else(|| {
        let folder_of = Arc::new(|_: &str| Err("No window has this profile open.".to_owned()));
        WorkspaceArtifactStore::new(WorkspaceArtifactStoreOptions::for_profile(user_data, folder_of))
    });
    let result = on_own_runtime(store.remove_workspace(workspace_id));
    if let Err(error) = result {
        eprintln!("aiden: Could not remove the workspace's artifacts. {error}");
    }
}

/// The saved pages phones read (contract revision 71): the window's own store, so both see one state
/// of its files under the same file rules.
pub(crate) fn remote_pages(user_data: &std::path::Path) -> Option<Arc<AidenRemoteWorkspaceArtifactService>> {
    let store = live_artifact_stores().get(user_data).cloned()?;
    Some(Arc::new(AidenRemoteWorkspaceArtifactService::from_store(Arc::new(store), None)))
}

fn parse_permission(raw: Option<&str>) -> WorkspaceArtifactPermission {
    match raw {
        Some("full") => WorkspaceArtifactPermission::Full,
        Some("none") => WorkspaceArtifactPermission::None,
        _ => WorkspaceArtifactPermission::Ask,
    }
}

fn find_workspace_in_local(
    stores: &PortableConfigStores,
    workspace_id: &str,
) -> Option<(Option<PathBuf>, WorkspaceArtifactPermission)> {
    let local = stores.local.load_shared().ok()?;
    let list = local.get("workspaces")?.as_array()?;
    for entry in list {
        if entry.get("id").and_then(AidenValue::as_str) == Some(workspace_id) {
            let folder =
                entry.get("folderPath").and_then(AidenValue::as_str).filter(|s| !s.is_empty()).map(PathBuf::from);
            let perm = parse_permission(entry.get("permission").and_then(AidenValue::as_str));
            return Some((folder, perm));
        }
    }
    None
}

/// Process-wide desktop Workspace Artifacts service held on [`crate::app::Services`].
pub struct DesktopArtifacts {
    pub store: WorkspaceArtifactStore,
    pub runner: Arc<WorkspaceArtifactRunner>,
    pub handlers: Arc<WorkspaceArtifactHandlers>,
    stores: Arc<PortableConfigStores>,
    /// The artifact tools of the turns now running.
    turns: ArtifactTurns,
    pending_events: Arc<Mutex<Vec<WorkspaceArtifactsChangedEvent>>>,
    remote_changes: RemoteChanges,
    runtime: std::sync::OnceLock<tokio::runtime::Runtime>,
    /// The native dialogs' answers for [`DesktopArtifactFiles`].
    chosen_files: ChosenFiles,
}

/// The import token's owner: the desktop window (`event.sender` in TS).
const DESKTOP_OWNER: &str = "desktop";

impl Drop for DesktopArtifacts {
    /// A turn's tools share this service, so a turn on an async worker can be the last to let go of
    /// it. Dropping a runtime there panics, and that turn would never end.
    fn drop(&mut self) {
        if tokio::runtime::Handle::try_current().is_ok()
            && let Some(runtime) = self.runtime.take()
        {
            runtime.shutdown_background();
        }
    }
}

impl DesktopArtifacts {
    /// Initializes the real artifact store, runner, and handlers rooted at `user_data`.
    pub fn new(
        user_data: PathBuf,
        stores: Arc<PortableConfigStores>,
        chats: Arc<ChatStore>,
        env_snapshot: &EnvSnapshot,
        clock: Arc<dyn Clock>,
        ui: UiSender,
        remote_changes: &RemoteChanges,
    ) -> Self {
        let store = WorkspaceArtifactStore::new(store_options(&user_data, &stores));
        let chosen_files: ChosenFiles = Arc::default();
        live_artifact_stores().insert(user_data, store.clone());
        let pending_events: Arc<Mutex<Vec<WorkspaceArtifactsChangedEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let notify_events = Arc::clone(&pending_events);
        let notify_ui = ui.clone();
        let notify_remote = remote_changes.clone();
        let notify: Arc<dyn Fn(WorkspaceArtifactsChangedEvent) + Send + Sync> = Arc::new(move |ev| {
            notify_remote.note(RemoteChange::Workspaces);
            notify_events.lock().unwrap_or_else(PoisonError::into_inner).push(ev);
            notify_ui.wake();
        });

        let env_map: HashMap<String, String> = env_snapshot.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        let env_fn = Arc::new(move || env_map.clone());
        let mut runner_deps = WorkspaceArtifactRunnerDeps::production(store.clone(), env_fn, Arc::clone(&notify));
        let runner_clock = Arc::clone(&clock);
        runner_deps.now = Arc::new(move || runner_clock.now_ms().max(0) as u64);
        let runner = Arc::new(WorkspaceArtifactRunner::new(runner_deps));

        let exists_stores = Arc::clone(&stores);
        let ctx_stores = Arc::clone(&stores);
        let chat_store = Arc::clone(&chats);
        let handler_clock = Arc::clone(&clock);
        let handlers = Arc::new(WorkspaceArtifactHandlers::new(WorkspaceArtifactHandlerDeps {
            store: store.clone(),
            runner: Arc::clone(&runner) as Arc<dyn aiden_artifacts::handlers::WorkspaceArtifactRunnerLike>,
            files: Arc::new(DesktopArtifactFiles { chosen: Arc::clone(&chosen_files) }),
            now: Some(Arc::new(move || handler_clock.now_ms().max(0) as u64)),
            workspace_exists: Arc::new(move |ws_id: &str| {
                let exists = find_workspace_in_local(&exists_stores, ws_id).is_some();
                Box::pin(async move { exists })
            }),
            notify: Arc::clone(&notify),
            chat_visual: Arc::new(move |chat_id: &str, message_id: &str, visual_id: &str| {
                let chat_obj = chat_store.get(chat_id).ok().flatten();
                let found = chat_obj.map(|doc| {
                    let workspace_id = doc.get("workspaceId").and_then(AidenValue::as_str).map(str::to_owned);
                    let bot_id = doc.get("botId").and_then(AidenValue::as_str).map(str::to_owned);
                    let owner = doc.get("owner").and_then(AidenValue::as_str).map(str::to_owned);
                    let mut visual: Option<ChatUiVisualV1> = None;
                    if let Some(messages) = doc.get("messages").and_then(AidenValue::as_array) {
                        for msg in messages {
                            if msg.get("id").and_then(AidenValue::as_str) != Some(message_id) {
                                continue;
                            }
                            if let Some(visuals) = msg.get("uiVisuals").and_then(AidenValue::as_array) {
                                for raw in visuals {
                                    if raw.get("id").and_then(AidenValue::as_str) == Some(visual_id)
                                        && let Ok(val) = serde_json::to_value(raw)
                                        && let Ok(parsed) = serde_json::from_value::<ChatUiVisualV1>(val)
                                    {
                                        visual = Some(parsed);
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    WorkspaceArtifactChatVisual {
                        chat: WorkspaceArtifactChatMeta { workspace_id, bot_id, owner },
                        visual,
                    }
                });
                Box::pin(async move { found })
            }),
            resolve_run_context: Arc::new(move |ws_id: &str, _owner: &str| {
                let resolved = find_workspace_in_local(&ctx_stores, ws_id)
                    .map(|(folder_path, permission)| {
                        (WorkspaceArtifactRunContext { folder_path, permission }, CancelSignal::new())
                    })
                    .ok_or_else(|| "This workspace no longer exists.".to_owned());
                Box::pin(async move { resolved })
            }),
        }));

        Self {
            store,
            runner,
            handlers,
            stores,
            turns: ArtifactTurns::default(),
            pending_events,
            remote_changes: remote_changes.clone(),
            runtime: std::sync::OnceLock::new(),
            chosen_files,
        }
    }

    #[allow(clippy::expect_used, reason = "dedicated single-thread tokio runtime for artifact I/O")]
    fn rt(&self) -> &tokio::runtime::Runtime {
        self.runtime.get_or_init(|| {
            tokio::runtime::Builder::new_current_thread().enable_all().build().expect("artifacts runtime")
        })
    }

    /// `export`'s checks before its save dialog: the page's title and suggested file name.
    pub fn export_page_target_sync(&self, workspace_id: &str, artifact_id: &str) -> Result<(String, String), String> {
        self.rt().block_on(self.handlers.export_page_target(workspace_id, artifact_id))
    }

    /// `workspaces:artifacts:export` with the path the window's save dialog answered.
    pub fn export_page_to_sync(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        path: &std::path::Path,
    ) -> Result<aiden_artifacts::handlers::ExportPageStatus, String> {
        self.choose(path);
        let result = self.rt().block_on(self.handlers.export_page(DESKTOP_OWNER, workspace_id, artifact_id));
        self.chosen_files.lock().unwrap_or_else(PoisonError::into_inner).remove(DESKTOP_OWNER);
        result
    }

    /// `importPreview`'s checks before its file dialog.
    pub fn import_preflight_sync(&self, workspace_id: &str) -> Result<(), String> {
        self.rt().block_on(self.handlers.import_preflight(workspace_id))
    }

    /// `workspaces:artifacts:importPreview` with the file the window's open dialog answered.
    pub fn import_preview_from_sync(
        &self,
        workspace_id: &str,
        path: &std::path::Path,
    ) -> Result<WorkspaceArtifactImportPreview, String> {
        self.choose(path);
        let result = self.rt().block_on(self.handlers.import_preview(DESKTOP_OWNER, workspace_id));
        self.chosen_files.lock().unwrap_or_else(PoisonError::into_inner).remove(DESKTOP_OWNER);
        result
    }

    /// `workspaces:artifacts:importConfirm`.
    pub fn import_confirm_sync(
        &self,
        workspace_id: &str,
        token: &str,
    ) -> Result<aiden_artifacts::types::WorkspaceArtifactV1, String> {
        self.rt().block_on(self.handlers.import_confirm(DESKTOP_OWNER, workspace_id, token))
    }

    /// `workspaces:artifacts:importDiscard`.
    pub fn import_discard_sync(&self, workspace_id: &str, token: &str) {
        drop(self.handlers.import_discard(DESKTOP_OWNER, workspace_id, token));
    }

    fn choose(&self, path: &std::path::Path) {
        self.chosen_files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(DESKTOP_OWNER.to_owned(), path.to_string_lossy().into_owned());
    }

    /// Builds the `workspace_artifact` AgentTool for a workspace chat's `turn`.
    fn build_tool(&self, chat_id: &str, folder_path: Option<PathBuf>, turn: &Arc<ArtifactTurn>) -> Arc<dyn AgentTool> {
        let (workspace_id, permission) = (turn.workspace_id.as_str(), turn.permission);
        let notify_events = Arc::clone(&self.pending_events);
        let notify_remote = self.remote_changes.clone();
        let on_changed: Arc<dyn Fn(WorkspaceArtifactsChangedEvent) + Send + Sync> = Arc::new(move |ev| {
            notify_remote.note(RemoteChange::Workspaces);
            notify_events.lock().unwrap_or_else(PoisonError::into_inner).push(ev);
        });
        let mut opts = WorkspaceArtifactToolOptions::new(
            workspace_id,
            chat_id,
            permission,
            folder_path.is_some(),
            self.store.clone(),
            on_changed,
        );
        let approved = Arc::clone(turn);
        opts.take_approved_digest = Some(Arc::new(move |call_id| approved.take(call_id)));
        let (stores, checked) = (Arc::clone(&self.stores), workspace_id.to_owned());
        opts.workspace_exists = Some(Arc::new(move || {
            let exists = find_workspace_in_local(&stores, &checked).is_some();
            Box::pin(async move { exists })
        }));
        let runner_ref = Arc::clone(&self.runner);
        let ws_id_r = workspace_id.to_owned();
        let fp_r = folder_path.clone();
        opts.refresh = Some(Arc::new(move |artifact, sig, previous| {
            let runner = Arc::clone(&runner_ref);
            let ws_id = ws_id_r.clone();
            let fp = fp_r.clone();
            Box::pin(async move {
                let reuse_from = previous.map(|prev| (prev.revision, prev.sources));
                runner
                    .refresh(
                        &ws_id,
                        &artifact.id,
                        WorkspaceArtifactRunContext { folder_path: fp, permission },
                        sig,
                        WorkspaceArtifactRefreshOptions { reuse_from },
                    )
                    .await
            })
        }));
        let runner_chk = Arc::clone(&self.runner);
        let fp_chk = folder_path.clone();
        opts.check = Some(Arc::new(move |sources, approved, sig| {
            let runner = Arc::clone(&runner_chk);
            let fp = fp_chk.clone();
            Box::pin(async move {
                Ok(runner
                    .check(&sources, approved, WorkspaceArtifactRunContext { folder_path: fp, permission }, sig)
                    .await)
            })
        }));
        let runner_act = Arc::clone(&self.runner);
        let ws_id_a = workspace_id.to_owned();
        opts.run_action = Some(Arc::new(move |artifact_id, action_name, args, digest, sig| {
            let runner = Arc::clone(&runner_act);
            let ws_id = ws_id_a.clone();
            let fp = folder_path.clone();
            Box::pin(async move {
                runner
                    .run_action(
                        &ws_id,
                        &artifact_id,
                        &action_name,
                        &args,
                        WorkspaceArtifactRunContext { folder_path: fp, permission },
                        sig,
                        &digest,
                    )
                    .await
            })
        }));
        create_workspace_artifact_tool(opts)
    }

    /// Drains any pending change notifications emitted by background tools or handlers.
    pub fn take_events(&self) -> Vec<WorkspaceArtifactsChangedEvent> {
        std::mem::take(&mut *self.pending_events.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn list_sync(&self, workspace_id: &str) -> Result<Vec<WorkspaceArtifactView>, String> {
        self.rt().block_on(self.handlers.list(workspace_id))
    }

    pub fn refresh_sync(&self, workspace_id: &str, artifact_id: &str) -> Result<(), String> {
        self.rt().block_on(self.handlers.refresh(workspace_id, artifact_id, "desktop")).map(|_| ())
    }

    pub fn approve_sync(&self, workspace_id: &str, artifact_id: &str, digest: &str) -> Result<(), String> {
        self.rt().block_on(self.handlers.approve(workspace_id, artifact_id, digest)).map(|_| ())
    }

    pub fn rename_sync(&self, workspace_id: &str, artifact_id: &str, title: &str) -> Result<(), String> {
        self.rt().block_on(self.handlers.rename(workspace_id, artifact_id, title)).map(|_| ())
    }

    pub fn delete_sync(&self, workspace_id: &str, artifact_id: &str) -> Result<(), String> {
        self.rt().block_on(self.handlers.delete(workspace_id, artifact_id)).map(|_| ())
    }

    pub fn history_sync(
        &self,
        workspace_id: &str,
        artifact_id: &str,
    ) -> Result<Vec<WorkspaceArtifactRevisionSummary>, String> {
        self.rt().block_on(self.handlers.history(workspace_id, artifact_id))
    }

    pub fn restore_sync(&self, workspace_id: &str, artifact_id: &str, revision: u64) -> Result<(), String> {
        self.rt().block_on(self.handlers.restore(workspace_id, artifact_id, revision)).map(|_| ())
    }

    pub fn run_action_sync(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        action_name: &str,
        args: &[serde_json::Value],
        digest: &str,
    ) -> Result<Option<String>, String> {
        self.rt()
            .block_on(self.handlers.run("desktop", workspace_id, artifact_id, action_name, args, digest))
            .map(|r| (!r.output.is_empty()).then_some(r.output))
    }

    pub fn save_state_sync(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        revision: u64,
        state: &BTreeMap<String, serde_json::Value>,
    ) {
        let map: serde_json::Map<String, serde_json::Value> =
            state.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        drop(self.rt().block_on(self.handlers.save_state(
            workspace_id,
            artifact_id,
            revision,
            &serde_json::Value::Object(map),
        )));
    }

    pub fn keep_visual_sync(&self, chat_id: &str, message_id: &str, visual_id: &str) -> Result<(), String> {
        self.rt().block_on(self.handlers.keep_visual(chat_id, message_id, visual_id)).map(|_| ())
    }
}

/// Active workspace metadata projected for [`ArtifactsPanelHost`].
pub fn active_artifacts_workspace(app: &App) -> Option<ArtifactsWorkspace> {
    let ws_id = app.composer_snap.active_workspace_id.as_deref()?;
    let entry = app.workspaces.iter().find(|w| w.id == ws_id)?;
    let permission = find_workspace_in_local(&app.services.stores, ws_id)
        .map(|(_, perm)| perm)
        .unwrap_or(WorkspaceArtifactPermission::Ask);
    Some(ArtifactsWorkspace {
        id: entry.id.clone(),
        name: entry.name.clone(),
        folder_path: entry.folder_path.clone(),
        permission,
    })
}

/// Syncs `app.artifacts_tab` with the active chat/workspace and drains artifact change events.
pub fn sync_artifacts(app: &mut App) {
    let active_chat = app.open_chat_id().map(str::to_owned);
    let active_ws = app.composer_snap.active_workspace_id.clone();
    app.artifacts_tab.set_active_chat(active_chat.clone(), active_ws.clone());
    // Sync keep_visual_chat_id on transcript snapshot for settled local workspace chats.
    let can_keep = active_chat.as_deref().filter(|id| !id.is_empty()).is_some() && active_ws.is_some();
    let next_keep = if can_keep { active_chat } else { None };
    if app.transcript.keep_visual_chat_id != next_keep {
        app.transcript.keep_visual_chat_id = next_keep;
        app.bump_transcript_find_rev();
    }

    if let Some(ws_id) = active_ws.as_deref()
        && app.artifacts_tab.artifacts.workspace_id.as_deref() != Some(ws_id)
    {
        let res = app.services.artifacts.list_sync(ws_id);
        app.artifacts_tab.apply_list_result(ws_id, res);
    }

    let events = app.services.artifacts.take_events();
    for ev in events {
        let views = app.services.artifacts.list_sync(&ev.workspace_id).unwrap_or_default();
        let was_open = app.artifacts_tab.tools_open && app.artifacts_tab.active_tab == "artifacts";
        app.artifacts_tab.on_changed(&ev, views);
        if !was_open && app.artifacts_tab.tools_open && app.artifacts_tab.active_tab == "artifacts" {
            app.environment_ui.tools_open = true;
            app.environment_ui.select_tab(EnvironmentTab::Artifacts);
        } else if !app.artifacts_tab.open_tabs.iter().any(|t| t == "artifacts") {
            app.environment_ui.open_tabs.retain(|t| *t != EnvironmentTab::Artifacts);
            if app.environment_ui.active_tab == EnvironmentTab::Artifacts {
                app.environment_ui.active_tab =
                    app.environment_ui.open_tabs.first().copied().unwrap_or(EnvironmentTab::NewTab);
            }
        }
    }

    app.artifacts_workspace_cache = active_artifacts_workspace(app);
    artifacts_panel_sync(app);
}

/// Renders the Artifacts tab body inside the Environment panel (`EnvironmentTab::Artifacts`).
pub fn artifacts_panel(app: &App) -> El {
    let theme = app.markdown_theme();
    col()
        .key("environment-artifacts-panel")
        .role("tabpanel")
        .label("Artifacts")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(artifacts_panel_view(app, &theme))
}

/// Handles an artifact page's `run()` / `compose()` button from `TranscriptActions::artifact_ui_action`.
pub fn on_artifact_ui_action(app: &mut App, action: AidenUiEvaluatedAction, tx: &mut Tx) {
    handle_artifact_page_action(app, action, tx);
}

impl ArtifactsPanelHost for App {
    fn artifacts_workspace(&self) -> Option<&ArtifactsWorkspace> {
        self.artifacts_workspace_cache.as_ref()
    }

    fn artifacts_active(&self) -> bool {
        self.environment_ui.tools_open && self.environment_ui.active_tab == EnvironmentTab::Artifacts
    }

    fn artifacts_state(&self) -> &ArtifactsState {
        &self.artifacts_tab.artifacts
    }

    fn artifacts_selected_id(&self) -> Option<&str> {
        self.artifacts_tab.selected_artifact_id.as_deref()
    }

    fn artifacts_ui(&self) -> &ArtifactsPanelUi {
        &self.artifacts_ui
    }

    fn artifacts_ui_mut(&mut self) -> &mut ArtifactsPanelUi {
        &mut self.artifacts_ui
    }

    fn artifacts_can_draft_new_page(&self) -> bool {
        true
    }

    fn artifacts_new_page_unavailable(&self) -> Option<&str> {
        if self.open_chat_id().is_none() {
            Some("Open a chat in this workspace first, then draft the page there.")
        } else {
            None
        }
    }

    fn artifacts_composer_focus_key(&self) -> Option<&str> {
        Some("composer-input")
    }

    fn artifacts_select(&mut self, artifact_id: &str, _tx: &mut Tx) {
        self.artifacts_tab.selected_artifact_id = Some(artifact_id.to_owned());
        artifacts_panel_sync(self);
    }

    fn artifacts_reload(&mut self, _tx: &mut Tx) {
        if let Some(ws_id) = self.composer_snap.active_workspace_id.clone() {
            let res = self.services.artifacts.list_sync(&ws_id);
            self.artifacts_tab.apply_list_result(&ws_id, res);
            artifacts_panel_sync(self);
        }
    }

    fn artifacts_refresh(&mut self, workspace_id: &str, artifact_id: &str) {
        drop(self.services.artifacts.refresh_sync(workspace_id, artifact_id));
        let res = self.services.artifacts.list_sync(workspace_id);
        self.artifacts_tab.apply_list_result(workspace_id, res);
    }

    fn artifacts_approve(&mut self, workspace_id: &str, artifact_id: &str, digest: &str) {
        drop(self.services.artifacts.approve_sync(workspace_id, artifact_id, digest));
        let res = self.services.artifacts.list_sync(workspace_id);
        self.artifacts_tab.apply_list_result(workspace_id, res);
        artifacts_panel_sync(self);
    }

    fn artifacts_rename(&mut self, workspace_id: &str, artifact_id: &str, title: &str) -> Result<(), String> {
        self.services.artifacts.rename_sync(workspace_id, artifact_id, title)?;
        let res = self.services.artifacts.list_sync(workspace_id);
        self.artifacts_tab.apply_list_result(workspace_id, res);
        Ok(())
    }

    fn artifacts_delete(&mut self, workspace_id: &str, artifact_id: &str) {
        drop(self.services.artifacts.delete_sync(workspace_id, artifact_id));
        let res = self.services.artifacts.list_sync(workspace_id);
        self.artifacts_tab.apply_list_result(workspace_id, res);
        artifacts_panel_sync(self);
    }

    fn artifacts_history(
        &mut self,
        workspace_id: &str,
        artifact_id: &str,
    ) -> Result<Vec<WorkspaceArtifactRevisionSummary>, String> {
        self.services.artifacts.history_sync(workspace_id, artifact_id)
    }

    fn artifacts_restore(&mut self, workspace_id: &str, artifact_id: &str, revision: u64) -> Result<bool, String> {
        self.services.artifacts.restore_sync(workspace_id, artifact_id, revision)?;
        let res = self.services.artifacts.list_sync(workspace_id);
        self.artifacts_tab.apply_list_result(workspace_id, res);
        artifacts_panel_sync(self);
        Ok(true)
    }

    fn artifacts_run_action(
        &mut self,
        workspace_id: &str,
        artifact_id: &str,
        action_name: &str,
        args: &[serde_json::Value],
        digest: &str,
    ) -> Result<Option<String>, String> {
        let out = self.services.artifacts.run_action_sync(workspace_id, artifact_id, action_name, args, digest)?;
        let res = self.services.artifacts.list_sync(workspace_id);
        self.artifacts_tab.apply_list_result(workspace_id, res);
        Ok(out)
    }

    fn artifacts_save_state(
        &mut self,
        workspace_id: &str,
        artifact_id: &str,
        revision: u64,
        state: &BTreeMap<String, serde_json::Value>,
    ) {
        self.services.artifacts.save_state_sync(workspace_id, artifact_id, revision, state);
    }

    /// `exportPage(workspaceId, artifactId)`: the native save dialog ("Export page", an Aiden page
    /// `.json`), then the page file is written; `Exported “<title>”` on success.
    fn artifacts_export_page(&mut self, workspace_id: &str, artifact_id: &str, tx: &mut Tx) {
        let (title, default_name) = match self.services.artifacts.export_page_target_sync(workspace_id, artifact_id) {
            Ok(target) => target,
            Err(error) => {
                self.toast_error_now(strip_ipc(&error), None);
                return;
            }
        };
        let options = rune::FileDialogOptions {
            title: "Export page".to_owned(),
            file_name: Some(default_name),
            filters: vec![("Aiden page".to_owned(), vec!["json".to_owned()])],
            ..rune::FileDialogOptions::default()
        };
        let (ws, art) = (workspace_id.to_owned(), artifact_id.to_owned());
        tx.save_file(options, move |s: &mut App, result: rune::FileDialogResult, _tx: &mut Tx| {
            let path = match result {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(error) => {
                    s.toast_error_now(&error.to_string(), None);
                    return;
                }
            };
            match s.services.artifacts.export_page_to_sync(&ws, &art, &path) {
                Ok(aiden_artifacts::handlers::ExportPageStatus::Saved) => {
                    s.toast_now(
                        aiden_ui::toast::ToastKind::Success,
                        &format!("Exported \u{201c}{title}\u{201d}"),
                        None,
                    );
                }
                Ok(aiden_artifacts::handlers::ExportPageStatus::Cancelled) => {}
                Err(error) => s.toast_error_now(strip_ipc(&error), None),
            }
        });
    }

    /// `importPreview(workspaceId)`: the native open dialog ("Import page", an Aiden page
    /// `.json`), then the file is read and previewed. A second press while the dialog is up opens
    /// no other, and a preview read for a workspace no longer shown is discarded.
    fn artifacts_start_import(&mut self, workspace_id: &str, opener_key: Option<String>, tx: &mut Tx) {
        if self.artifacts_ui.import_choosing {
            return;
        }
        if let Err(error) = self.services.artifacts.import_preflight_sync(workspace_id) {
            aiden_feature_transcript::artifacts_panel::show_import_preview(self, Err(error), opener_key);
            return;
        }
        self.artifacts_ui.import_choosing = true;
        let options = rune::FileDialogOptions {
            title: "Import page".to_owned(),
            // ".aiden-page.json" ends in ".json", which is as far as file filters match.
            filters: vec![("Aiden page".to_owned(), vec!["json".to_owned()])],
            ..rune::FileDialogOptions::default()
        };
        let ws = workspace_id.to_owned();
        tx.open_file(options, move |s: &mut App, result: rune::FileDialogResult, _tx: &mut Tx| {
            s.artifacts_ui.import_choosing = false;
            let preview = match result {
                Ok(Some(path)) => s.services.artifacts.import_preview_from_sync(&ws, &path),
                Ok(None) => return,
                Err(error) => Err(error.to_string()),
            };
            if let Ok(WorkspaceArtifactImportPreview::Ready { token, .. }) = &preview
                && s.composer_snap.active_workspace_id.as_deref() != Some(ws.as_str())
            {
                s.services.artifacts.import_discard_sync(&ws, token);
                return;
            }
            aiden_feature_transcript::artifacts_panel::show_import_preview(s, preview, opener_key);
        });
    }

    /// `importConfirm`: the previewed page joins the workspace unapproved and is shown;
    /// `Imported “<title>”`.
    fn artifacts_import_confirm(&mut self, workspace_id: &str, token: &str) -> Result<Option<String>, String> {
        let artifact = self.services.artifacts.import_confirm_sync(workspace_id, token)?;
        let res = self.services.artifacts.list_sync(workspace_id);
        self.artifacts_tab.apply_list_result(workspace_id, res);
        self.toast_now(
            aiden_ui::toast::ToastKind::Success,
            &format!("Imported \u{201c}{}\u{201d}", artifact.visual.title),
            None,
        );
        Ok(Some(artifact.id))
    }

    fn artifacts_import_discard(&mut self, workspace_id: &str, token: &str) {
        self.services.artifacts.import_discard_sync(workspace_id, token);
    }

    fn artifacts_ask_aiden(&mut self, view: &WorkspaceArtifactView, _tx: &mut Tx) {
        let text = workspace_artifact_change_request(view);
        crate::turns::queue::deliver_draft(
            self,
            aiden_composer_core::draft_store::DraftDelivery::Staged {
                text,
                options: aiden_composer_core::draft_store::StageOptions::default(),
            },
        );
    }

    fn artifacts_draft_new_page(&mut self, request: &str, _tx: &mut Tx) {
        crate::turns::queue::deliver_draft(
            self,
            aiden_composer_core::draft_store::DraftDelivery::Staged {
                text: request.to_owned(),
                options: aiden_composer_core::draft_store::StageOptions::default(),
            },
        );
    }

    fn artifacts_on_ui_action(&mut self, _view: &WorkspaceArtifactView, action: AidenUiEvaluatedAction, _tx: &mut Tx) {
        if let AidenUiEvaluatedAction::Compose { text } = action {
            crate::turns::queue::deliver_draft(
                self,
                aiden_composer_core::draft_store::DraftDelivery::Staged {
                    // The page wrote it, so Send must not run it as a command.
                    text: aiden_slash::core::quote_leading_command(&text).into_owned(),
                    options: aiden_composer_core::draft_store::StageOptions::default(),
                },
            );
        }
    }
}
