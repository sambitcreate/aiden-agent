//! Design canvas cleanup when a chat or workspace is deleted or moved
//! (`main/services/design-canvas/cleanup.ts`).
//!
//! Implements [`aiden_chats::application::design::DesignChatCleanup`] and
//! [`aiden_chats::application::design::DeletedChatCanvasRecovery`] directly on the real store and
//! views types so `aiden-chats` hooks connect with zero fakes.

use std::sync::Arc;

use aiden_chats::application::AppResult;
pub use aiden_chats::application::design::{
    DeletedChatCanvasRecovery, DesignChatCleanup, DesignChatCleanupScope, recover_deleted_chat_canvas,
};
use aiden_design_core::chat_pages::{forget_chat_move, forget_chat_on_canvas};
use aiden_design_core::schema::DesignCanvas;
use aiden_json::Object;

use crate::canvas_store::carry::BroadcastCanvasUpdateFn;
use crate::canvas_store::store::{
    BoxFuture, DesignCanvasStore, DesignCanvasStoreError, DesignCanvasUpdated, UpdateOptions, block_on_sync,
};
use crate::canvas_store::views::DesignCanvasViews;

/// Store surface required by [`DesignChatCleanupService`] (implemented by [`DesignCanvasStore`]).
pub trait CleanupStoreBackend: Send + Sync {
    /// Runs a fallible update (skipping pre-v3 stores without migrating when supported).
    /// Returns `Ok(None)` if pre-v3 or if the mutator returned `Ok(None)` (nothing to drop).
    fn update_for_cleanup<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Option<DesignCanvas> + Send + 'a>,
    ) -> BoxFuture<'a, Result<Option<DesignCanvas>, String>>;
}

enum NothingToDrop {
    Skip,
    Store(DesignCanvasStoreError),
}

impl From<DesignCanvasStoreError> for NothingToDrop {
    fn from(value: DesignCanvasStoreError) -> Self {
        Self::Store(value)
    }
}

impl CleanupStoreBackend for DesignCanvasStore {
    fn update_for_cleanup<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Option<DesignCanvas> + Send + 'a>,
    ) -> BoxFuture<'a, Result<Option<DesignCanvas>, String>> {
        Box::pin(async move {
            match self
                .update_if_v3_try(
                    workspace_id,
                    |current| mutate(current).ok_or(NothingToDrop::Skip),
                    UpdateOptions::default(),
                )
                .await
            {
                Ok(doc) => Ok(doc),
                Err(NothingToDrop::Skip) => Ok(None),
                Err(NothingToDrop::Store(err)) => Err(err.to_string()),
            }
        })
    }
}

/// Views surface required by [`DesignChatCleanupService`] (implemented by [`DesignCanvasViews`]).
pub trait CleanupViewsBackend: Send + Sync {
    /// Forgets `chat_id`'s view in `workspace_id`.
    fn forget<'a>(&'a self, chat_id: &'a str, workspace_id: &'a str) -> BoxFuture<'a, Result<(), String>>;
}

impl CleanupViewsBackend for DesignCanvasViews {
    fn forget<'a>(&'a self, chat_id: &'a str, workspace_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { DesignCanvasViews::forget(self, chat_id, workspace_id).await.map_err(|e| e.to_string()) })
    }
}

/// Optional DESIGN.md style-watch cleaner cleared on chat forget (5b, S238).
pub trait StylesWatchCleanup: Send + Sync {
    /// Clears any DESIGN.md watches held by `chat_id`.
    fn clear_chat(&self, chat_id: &str);
}

/// Dependencies for [`DesignChatCleanupService`].
pub struct DesignChatCleanupDeps {
    /// Canvas store backend (e.g. `Arc<DesignCanvasStore>`).
    pub store: Arc<dyn CleanupStoreBackend>,
    /// Canvas views backend (e.g. `Arc<DesignCanvasViews>`).
    pub views: Arc<dyn CleanupViewsBackend>,
    /// Optional broadcast callback when canvas state is pruned.
    pub broadcast: Option<BroadcastCanvasUpdateFn>,
    /// Optional style-watch cleanup hook.
    pub styles_watch: Option<Arc<dyn StylesWatchCleanup>>,
}

fn without_chat_comments(doc: &DesignCanvas, chat_id: &str) -> DesignCanvas {
    if !doc.comments.iter().any(|c| c.chat_id.as_deref() == Some(chat_id)) {
        return doc.clone();
    }
    let mut next = doc.clone();
    next.comments.retain(|c| c.chat_id.as_deref() != Some(chat_id));
    next
}

/// Real implementation of `createDesignChatCleanup` + [`aiden_chats::application::design::DesignChatCleanup`].
pub struct DesignChatCleanupService {
    deps: DesignChatCleanupDeps,
    runtime: Option<tokio::runtime::Handle>,
}

impl DesignChatCleanupService {
    /// Creates a new chat cleanup service.
    pub fn new(deps: DesignChatCleanupDeps) -> Self {
        Self { deps, runtime: tokio::runtime::Handle::try_current().ok() }
    }

    /// Attaches a long-lived Tokio runtime handle for the synchronous [`DesignChatCleanup`] bridge.
    pub fn with_runtime(mut self, handle: tokio::runtime::Handle) -> Self {
        self.runtime = Some(handle);
        self
    }

    /// Async implementation of `forgetChat(chatId, workspaceId, scope)`.
    pub async fn forget_chat_async(
        &self,
        chat_id: &str,
        workspace_id: &str,
        scope: DesignChatCleanupScope,
    ) -> AppResult<()> {
        // First, so a canvas write that fails below still leaves no watch behind.
        if let Some(ref watch) = self.deps.styles_watch {
            watch.clear_chat(chat_id);
        }
        let cid = chat_id.to_owned();
        let doc = self
            .deps
            .store
            .update_for_cleanup(
                workspace_id,
                Box::new(move |current: DesignCanvas| {
                    let mut next = without_chat_comments(&current, &cid);
                    match scope {
                        DesignChatCleanupScope::Comments => {}
                        DesignChatCleanupScope::All => {
                            next = forget_chat_on_canvas(&next, &cid);
                        }
                        DesignChatCleanupScope::Move => {
                            next = forget_chat_move(&next, &cid);
                        }
                    }
                    if next == current { None } else { Some(next) }
                }),
            )
            .await?;
        if let Some(saved) = doc
            && let Some(ref broadcast) = self.deps.broadcast
        {
            broadcast(DesignCanvasUpdated {
                workspace_id: workspace_id.to_owned(),
                chat_id: chat_id.to_owned(),
                revision: saved.revision,
                aiden_turn: None,
                step: None,
            });
        }
        self.deps.views.forget(chat_id, workspace_id).await?;
        Ok(())
    }
}

impl DesignChatCleanup for DesignChatCleanupService {
    fn forget_chat(&self, chat_id: &str, workspace_id: &str, scope: DesignChatCleanupScope) -> AppResult<()> {
        block_on_sync(self.runtime.as_ref(), self.forget_chat_async(chat_id, workspace_id, scope))?
    }
}

/// Factory mirroring `createDesignChatCleanup(deps)`.
pub fn create_design_chat_cleanup(deps: DesignChatCleanupDeps) -> DesignChatCleanupService {
    DesignChatCleanupService::new(deps)
}

type RecoveryMetaReader = Box<dyn Fn(&str) -> AppResult<Option<Object>> + Send + Sync>;
type RecoveryRemover = Box<dyn Fn(&str) -> AppResult<()> + Send + Sync>;
type RecoveryErrorHandler = Box<dyn Fn(&str) + Send + Sync>;

/// Real implementation of [`DeletedChatCanvasRecovery`] backed by [`DesignCanvasStore`] and
/// [`DesignChatCleanupService`].
pub struct DesignDeletedChatCanvasRecovery {
    store: Arc<DesignCanvasStore>,
    cleanup: DesignChatCleanupService,
    get_meta_fn: RecoveryMetaReader,
    remove_fn: RecoveryRemover,
    on_error_fn: RecoveryErrorHandler,
    runtime: Option<tokio::runtime::Handle>,
}

impl DesignDeletedChatCanvasRecovery {
    /// Creates a startup deleted-chat canvas recovery adapter over the real canvas store and cleanup service.
    pub fn new(
        store: Arc<DesignCanvasStore>,
        cleanup: DesignChatCleanupService,
        get_meta_fn: impl Fn(&str) -> AppResult<Option<Object>> + Send + Sync + 'static,
        remove_fn: impl Fn(&str) -> AppResult<()> + Send + Sync + 'static,
        on_error_fn: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        let runtime = store
            .runtime_handle()
            .or_else(|| cleanup.runtime.clone())
            .or_else(|| tokio::runtime::Handle::try_current().ok());
        Self {
            store,
            cleanup,
            get_meta_fn: Box::new(get_meta_fn),
            remove_fn: Box::new(remove_fn),
            on_error_fn: Box::new(on_error_fn),
            runtime,
        }
    }

    /// Attaches a long-lived Tokio runtime handle for the synchronous [`DeletedChatCanvasRecovery`] bridge.
    pub fn with_runtime(mut self, handle: tokio::runtime::Handle) -> Self {
        self.cleanup = self.cleanup.with_runtime(handle.clone());
        self.runtime = Some(handle);
        self
    }
}

impl DeletedChatCanvasRecovery for DesignDeletedChatCanvasRecovery {
    fn get_meta(&self, chat_id: &str) -> AppResult<Option<Object>> {
        (self.get_meta_fn)(chat_id)
    }

    fn remove(&self, chat_id: &str) -> AppResult<()> {
        (self.remove_fn)(chat_id)
    }

    fn cleanup(&self) -> &dyn DesignChatCleanup {
        &self.cleanup
    }

    fn workspace_ids(&self) -> AppResult<Vec<String>> {
        block_on_sync(self.runtime.as_ref(), async { self.store.workspace_ids().await.map_err(|e| e.to_string()) })?
    }

    fn on_error(&self, error: &str) {
        (self.on_error_fn)(error);
    }
}

// ── Workspace cleanup ──

/// Store surface required by [`DesignWorkspaceCleanupService`].
pub trait WorkspaceCleanupStoreBackend: Send + Sync {
    /// Deletes the workspace's canvas file and corrupt copies.
    fn delete<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<(), String>>;
}

impl WorkspaceCleanupStoreBackend for DesignCanvasStore {
    fn delete<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { DesignCanvasStore::delete(self, workspace_id).await.map_err(|e| e.to_string()) })
    }
}

/// Views surface required by [`DesignWorkspaceCleanupService`].
pub trait WorkspaceCleanupViewsBackend: Send + Sync {
    /// Deletes the workspace's views file and suppresses further writes.
    fn remove_workspace<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<(), String>>;
}

impl WorkspaceCleanupViewsBackend for DesignCanvasViews {
    fn remove_workspace<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(
            async move { DesignCanvasViews::remove_workspace(self, workspace_id).await.map_err(|e| e.to_string()) },
        )
    }
}

/// Optional live design apps teardown hook.
pub trait WorkspaceAppsCleanup: Send + Sync {
    /// Stops dev/board servers, watches, snapshots, and service workers for `workspace_id`.
    fn forget_workspace<'a>(
        &'a self,
        workspace_id: &'a str,
        folder_path: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>>;
}

/// Dependencies for [`DesignWorkspaceCleanupService`].
pub struct DesignWorkspaceCleanupDeps {
    /// Canvas store backend.
    pub store: Arc<dyn WorkspaceCleanupStoreBackend>,
    /// Canvas views backend.
    pub views: Arc<dyn WorkspaceCleanupViewsBackend>,
    /// Optional live apps manager.
    pub apps: Option<Arc<dyn WorkspaceAppsCleanup>>,
}

/// Deletes a removed workspace's canvas, views, and live apps (`createDesignWorkspaceCleanup`).
pub struct DesignWorkspaceCleanupService {
    deps: DesignWorkspaceCleanupDeps,
}

impl DesignWorkspaceCleanupService {
    /// Creates a new workspace cleanup service.
    pub fn new(deps: DesignWorkspaceCleanupDeps) -> Self {
        Self { deps }
    }

    /// Deletes the workspace's canvas, corrupt copies, views file, and stops its apps concurrently.
    /// A failure to stop apps never prevents deleting the canvas and views.
    pub async fn remove_workspace(&self, workspace_id: &str, folder_path: Option<&str>) -> Result<(), String> {
        let apps_fut = async {
            match &self.deps.apps {
                Some(apps) => apps.forget_workspace(workspace_id, folder_path).await.err(),
                None => None,
            }
        };
        let delete_fut = async {
            self.deps.views.remove_workspace(workspace_id).await?;
            self.deps.store.delete(workspace_id).await?;
            Ok::<(), String>(())
        };
        let (apps_err, delete_res) = tokio::join!(apps_fut, delete_fut);
        delete_res?;
        if let Some(err) = apps_err {
            return Err(err);
        }
        Ok(())
    }

    /// Stops the workspace's running apps without removing its canvas or views.
    pub async fn forget_workspace_apps(&self, workspace_id: &str, folder_path: Option<&str>) -> Result<(), String> {
        if let Some(ref apps) = self.deps.apps {
            apps.forget_workspace(workspace_id, folder_path).await?;
        }
        Ok(())
    }
}

/// Factory mirroring `createDesignWorkspaceCleanup(deps)`.
pub fn create_design_workspace_cleanup(deps: DesignWorkspaceCleanupDeps) -> DesignWorkspaceCleanupService {
    DesignWorkspaceCleanupService::new(deps)
}
