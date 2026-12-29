//! Workspace artifact IPC handler layer (`main/handlers/workspace-artifacts.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_agent_core::CancelSignal;
use aiden_genui_core::aiden_ui::{ChatUiVisualV1, parse_aiden_ui_state};
use indexmap::IndexMap;
use serde_json::Value;

use crate::file_policy::RegularFileError;
use crate::runner::{
    WorkspaceArtifactActionResult, WorkspaceArtifactRefreshOptions, WorkspaceArtifactRunContext,
    WorkspaceArtifactRunner,
};
use crate::store::WorkspaceArtifactContent;
use crate::store::WorkspaceArtifactStore;
use crate::store::WorkspaceArtifactWriteOptions;
use crate::transfer::{
    WORKSPACE_ARTIFACT_FILE_MAX_BYTES, WorkspaceArtifactImports, parse_workspace_artifact_page_file_text,
    workspace_artifact_page_file, workspace_artifact_page_file_name,
};
use crate::types::{
    WORKSPACE_ARTIFACT_LIMITS, WorkspaceArtifactChangeReason, WorkspaceArtifactImportPreview,
    WorkspaceArtifactRefreshV1, WorkspaceArtifactRevisionSummary, WorkspaceArtifactSourceResultV1,
    WorkspaceArtifactSourceV1, WorkspaceArtifactV1, WorkspaceArtifactView, WorkspaceArtifactsChangedEvent,
    is_workspace_artifact_id, is_workspace_artifact_name, is_workspace_artifact_revision,
    is_workspace_artifact_workspace_id, workspace_artifact_command_list,
};

/// `ASSISTANT_WORKSPACE_ID` (`"assistant"`).
pub const ASSISTANT_WORKSPACE_ID: &str = "assistant";

/// Runner abstraction for [`WorkspaceArtifactHandlers`] (implemented by [`WorkspaceArtifactRunner`]).
#[async_trait::async_trait]
pub trait WorkspaceArtifactRunnerLike: Send + Sync {
    async fn refresh(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        context: WorkspaceArtifactRunContext,
        signal: Option<CancelSignal>,
        options: WorkspaceArtifactRefreshOptions,
    ) -> Result<IndexMap<String, WorkspaceArtifactSourceResultV1>, String>;

    #[allow(clippy::too_many_arguments, reason = "mirrors WorkspaceArtifactRunner::run_action 1:1")]
    async fn run_action(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        action_name: &str,
        args: &[Value],
        context: WorkspaceArtifactRunContext,
        signal: Option<CancelSignal>,
        digest: &str,
    ) -> Result<WorkspaceArtifactActionResult, String>;
}

#[async_trait::async_trait]
impl WorkspaceArtifactRunnerLike for WorkspaceArtifactRunner {
    async fn refresh(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        context: WorkspaceArtifactRunContext,
        signal: Option<CancelSignal>,
        options: WorkspaceArtifactRefreshOptions,
    ) -> Result<IndexMap<String, WorkspaceArtifactSourceResultV1>, String> {
        WorkspaceArtifactRunner::refresh(self, workspace_id, artifact_id, context, signal, options).await
    }

    async fn run_action(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        action_name: &str,
        args: &[Value],
        context: WorkspaceArtifactRunContext,
        signal: Option<CancelSignal>,
        digest: &str,
    ) -> Result<WorkspaceArtifactActionResult, String> {
        WorkspaceArtifactRunner::run_action(self, workspace_id, artifact_id, action_name, args, context, signal, digest)
            .await
    }
}

type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// `WorkspaceArtifactChatMeta`: minimal chat fields checked by `keepVisual`.
#[derive(Debug, Clone)]
pub struct WorkspaceArtifactChatMeta {
    pub workspace_id: Option<String>,
    pub bot_id: Option<String>,
    pub owner: Option<String>,
}

/// `WorkspaceArtifactChatVisual`.
#[derive(Debug, Clone)]
pub struct WorkspaceArtifactChatVisual {
    pub chat: WorkspaceArtifactChatMeta,
    pub visual: Option<ChatUiVisualV1>,
}

/// Native file dialogs and I/O behind Export page and Import page (`WorkspaceArtifactFiles`).
#[async_trait::async_trait]
pub trait WorkspaceArtifactFiles: Send + Sync {
    async fn choose_export_path(&self, owner: &str, default_name: &str) -> Option<String>;
    async fn choose_import_file(&self, owner: &str) -> Option<String>;
    async fn write_file(&self, file_path: &str, text: &str) -> Result<(), String>;
    async fn read_file(&self, file_path: &str, max_bytes: usize) -> Result<Vec<u8>, RegularFileError>;
}

/// Callback resolving whether a workspace exists.
pub type WorkspaceExistsFn = Arc<dyn Fn(&str) -> BoxFut<bool> + Send + Sync>;

/// Callback resolving a settled chat visual for Keep in Artifacts.
pub type ChatVisualLookupFn =
    Arc<dyn Fn(&str, &str, &str) -> BoxFut<Option<WorkspaceArtifactChatVisual>> + Send + Sync>;

/// A page's run its workspace admitted (`runInWorkspace`).
pub struct WorkspaceArtifactRun {
    pub context: WorkspaceArtifactRunContext,
    /// Ends the run, for example when the workspace changes.
    pub signal: CancelSignal,
    /// Dropped once the run has ended.
    pub held: Box<dyn Send>,
}

/// Callback admitting a page's run in its workspace.
pub type ResolveRunContextFn = Arc<dyn Fn(&str, &str) -> BoxFut<Result<WorkspaceArtifactRun, String>> + Send + Sync>;

/// Host dependencies for [`WorkspaceArtifactHandlers`].
pub struct WorkspaceArtifactHandlerDeps {
    pub store: WorkspaceArtifactStore,
    pub runner: Arc<dyn WorkspaceArtifactRunnerLike>,
    pub files: Arc<dyn WorkspaceArtifactFiles>,
    pub now: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    pub workspace_exists: WorkspaceExistsFn,
    pub notify: Arc<dyn Fn(WorkspaceArtifactsChangedEvent) + Send + Sync>,
    pub chat_visual: ChatVisualLookupFn,
    pub resolve_run_context: ResolveRunContextFn,
}

/// Export outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportPageStatus {
    Cancelled,
    Saved,
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn as_workspace_id(value: &str) -> Result<&str, String> {
    if !is_workspace_artifact_workspace_id(value) {
        return Err("The workspace identifier is invalid.".to_owned());
    }
    Ok(value)
}

fn as_artifact_id(value: &str) -> Result<&str, String> {
    if !is_workspace_artifact_id(value) {
        return Err("The artifact identifier is invalid.".to_owned());
    }
    Ok(value)
}

fn as_import_token(value: &str) -> Result<&str, String> {
    let ok =
        (16..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !ok {
        return Err("Invalid import.".to_owned());
    }
    Ok(value)
}

fn as_text<'a>(value: &'a str, name: &str, max: usize) -> Result<&'a str, String> {
    if value.is_empty() || value.len() > max {
        return Err(format!("Invalid {name}."));
    }
    Ok(value)
}

/// Strips server-only `markup` and `markupDropped` before sending a page to the renderer.
pub fn shown_artifact(mut artifact: WorkspaceArtifactV1) -> WorkspaceArtifactV1 {
    artifact.markup = None;
    artifact.markup_dropped = None;
    artifact
}

/// Registered workspace-artifact handlers (`registerWorkspaceArtifactHandlers`).
pub struct WorkspaceArtifactHandlers {
    deps: WorkspaceArtifactHandlerDeps,
    imports: Mutex<WorkspaceArtifactImports>,
}

impl WorkspaceArtifactHandlers {
    /// Creates a new handler instance.
    pub fn new(deps: WorkspaceArtifactHandlerDeps) -> Self {
        let imports = WorkspaceArtifactImports::new(deps.now.clone(), None, None);
        Self { deps, imports: Mutex::new(imports) }
    }

    async fn existing_workspace<'a>(&self, value: &'a str) -> Result<&'a str, String> {
        let id = as_workspace_id(value)?;
        if !(self.deps.workspace_exists)(id).await {
            return Err("That workspace no longer exists.".to_owned());
        }
        Ok(id)
    }

    /// `workspaces:artifacts:list`.
    pub async fn list(&self, workspace_id: &str) -> Result<Vec<WorkspaceArtifactView>, String> {
        let ws = self.existing_workspace(workspace_id).await?;
        let views = self.deps.store.list(ws).await?;
        Ok(views.into_iter().map(|v| WorkspaceArtifactView { artifact: shown_artifact(v.artifact), ..v }).collect())
    }

    /// `workspaces:artifacts:rename`.
    pub async fn rename(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        title: &str,
    ) -> Result<WorkspaceArtifactV1, String> {
        let ws = self.existing_workspace(workspace_id).await?;
        let id = as_artifact_id(artifact_id)?;
        let title = as_text(title, "title", 200)?;
        let artifact = self.deps.store.rename(ws, id, title).await?;
        (self.deps.notify)(WorkspaceArtifactsChangedEvent {
            workspace_id: ws.to_owned(),
            artifact_id: artifact.id.clone(),
            reason: WorkspaceArtifactChangeReason::Updated,
            chat_id: None,
        });
        Ok(shown_artifact(artifact))
    }

    /// `workspaces:artifacts:delete`.
    pub async fn delete(&self, workspace_id: &str, artifact_id: &str) -> Result<bool, String> {
        let ws = self.existing_workspace(workspace_id).await?;
        let id = as_artifact_id(artifact_id)?;
        let removed = self.deps.store.delete(ws, id).await?;
        if removed {
            (self.deps.notify)(WorkspaceArtifactsChangedEvent {
                workspace_id: ws.to_owned(),
                artifact_id: id.to_owned(),
                reason: WorkspaceArtifactChangeReason::Deleted,
                chat_id: None,
            });
        }
        Ok(removed)
    }

    /// `workspaces:artifacts:saveState`.
    pub async fn save_state(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        revision: u64,
        state: &Value,
    ) -> Result<(), String> {
        let ws = self.existing_workspace(workspace_id).await?;
        if !is_workspace_artifact_revision(revision) {
            return Err("Invalid revision.".to_owned());
        }
        let id = as_artifact_id(artifact_id)?;
        let aiden_state = aiden_json::Value::from(state.clone());
        let parsed = parse_aiden_ui_state(&aiden_state).ok_or_else(|| "Invalid visual state.".to_owned())?;
        self.deps.store.save_state(ws, id, revision, parsed).await
    }

    /// `workspaces:artifacts:approve`.
    pub async fn approve(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        digest: &str,
    ) -> Result<WorkspaceArtifactV1, String> {
        let ws = self.existing_workspace(workspace_id).await?;
        if !is_hex64(digest) {
            return Err("Invalid approval.".to_owned());
        }
        let id = as_artifact_id(artifact_id)?;
        let artifact = self.deps.store.approve(ws, id, digest).await?;
        (self.deps.notify)(WorkspaceArtifactsChangedEvent {
            workspace_id: ws.to_owned(),
            artifact_id: artifact.id.clone(),
            reason: WorkspaceArtifactChangeReason::Updated,
            chat_id: None,
        });
        Ok(shown_artifact(artifact))
    }

    /// `workspaces:artifacts:history`.
    pub async fn history(
        &self,
        workspace_id: &str,
        artifact_id: &str,
    ) -> Result<Vec<WorkspaceArtifactRevisionSummary>, String> {
        let ws = self.existing_workspace(workspace_id).await?;
        let id = as_artifact_id(artifact_id)?;
        self.deps.store.history(ws, id).await
    }

    /// `workspaces:artifacts:restore`.
    pub async fn restore(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        revision: u64,
    ) -> Result<WorkspaceArtifactV1, String> {
        let ws = self.existing_workspace(workspace_id).await?;
        let id = as_artifact_id(artifact_id)?;
        if !is_workspace_artifact_revision(revision) {
            return Err("Invalid revision.".to_owned());
        }
        let artifact = self.deps.store.restore(ws, id, revision, Default::default()).await?;
        (self.deps.notify)(WorkspaceArtifactsChangedEvent {
            workspace_id: ws.to_owned(),
            artifact_id: artifact.id.clone(),
            reason: WorkspaceArtifactChangeReason::Updated,
            chat_id: None,
        });
        Ok(shown_artifact(artifact))
    }

    /// What `workspaces:artifacts:export` checks before its save dialog opens: the workspace and
    /// page exist. Returns the page's title and the file name the dialog suggests.
    pub async fn export_page_target(&self, workspace_id: &str, artifact_id: &str) -> Result<(String, String), String> {
        let ws = self.existing_workspace(workspace_id).await?;
        let id = as_artifact_id(artifact_id)?;
        let view = self
            .deps
            .store
            .get(ws, id)
            .await?
            .ok_or_else(|| "That artifact no longer exists in this workspace.".to_owned())?;
        let title = view.artifact.visual.title.clone();
        let default_name = workspace_artifact_page_file_name(&title);
        Ok((title, default_name))
    }

    /// What `workspaces:artifacts:importPreview` checks before its file dialog opens: the
    /// workspace exists and has room for one more page.
    pub async fn import_preflight(&self, workspace_id: &str) -> Result<(), String> {
        let ws = self.existing_workspace(workspace_id).await?;
        if self.deps.store.list(ws).await?.len() >= WORKSPACE_ARTIFACT_LIMITS.per_workspace {
            return Err(format!(
                "This workspace already has {} artifacts. Delete one before importing.",
                WORKSPACE_ARTIFACT_LIMITS.per_workspace
            ));
        }
        Ok(())
    }

    /// `workspaces:artifacts:export`.
    pub async fn export_page(
        &self,
        owner: &str,
        workspace_id: &str,
        artifact_id: &str,
    ) -> Result<ExportPageStatus, String> {
        let (_title, default_name) = self.export_page_target(workspace_id, artifact_id).await?;
        let ws = as_workspace_id(workspace_id)?;
        let id = as_artifact_id(artifact_id)?;
        let Some(target) = self.deps.files.choose_export_path(owner, &default_name).await else {
            return Ok(ExportPageStatus::Cancelled);
        };
        let latest = self
            .deps
            .store
            .get(ws, id)
            .await?
            .ok_or_else(|| "That artifact no longer exists in this workspace.".to_owned())?;
        let page_file = workspace_artifact_page_file(&latest.artifact);
        let text = format!("{}\n", serde_json::to_string_pretty(&page_file).map_err(|e| e.to_string())?);
        self.deps
            .files
            .write_file(&target, &text)
            .await
            .map_err(|_| "Aiden could not write the page file.".to_owned())?;
        Ok(ExportPageStatus::Saved)
    }

    /// `workspaces:artifacts:importPreview`.
    pub async fn import_preview(
        &self,
        owner: &str,
        workspace_id: &str,
    ) -> Result<WorkspaceArtifactImportPreview, String> {
        self.import_preflight(workspace_id).await?;
        let ws = as_workspace_id(workspace_id)?;
        let Some(file) = self.deps.files.choose_import_file(owner).await else {
            return Ok(WorkspaceArtifactImportPreview::Cancelled);
        };
        let too_large = || {
            format!(
                "This file is larger than {} MiB, so it isn’t an Aiden page.",
                WORKSPACE_ARTIFACT_FILE_MAX_BYTES / (1024 * 1024)
            )
        };
        let bytes = self.deps.files.read_file(&file, WORKSPACE_ARTIFACT_FILE_MAX_BYTES).await.map_err(|e| match e {
            RegularFileError::TooLarge => too_large(),
            RegularFileError::Unreadable => "Aiden could not read that file.".to_owned(),
        })?;
        if bytes.len() > WORKSPACE_ARTIFACT_FILE_MAX_BYTES {
            return Err(too_large());
        }
        let text = String::from_utf8_lossy(&bytes);
        let content = parse_workspace_artifact_page_file_text(&text)?;
        let title = content.title.clone();
        let description = content.description.clone();
        let commands = workspace_artifact_command_list(&content.sources, &content.actions);
        let files: Vec<String> = content
            .sources
            .iter()
            .filter_map(|s| match s {
                WorkspaceArtifactSourceV1::File { file, .. } => Some(file.clone()),
                WorkspaceArtifactSourceV1::Shell { .. } => None,
            })
            .collect();
        let refresh = (!content.sources.is_empty()).then(|| content.refresh.clone());
        let shell_sources = content.sources.iter().any(WorkspaceArtifactSourceV1::is_shell);
        let token = self.imports.lock().unwrap_or_else(std::sync::PoisonError::into_inner).hold(ws, owner, content);
        Ok(WorkspaceArtifactImportPreview::Ready { token, title, description, commands, files, refresh, shell_sources })
    }

    /// `workspaces:artifacts:importConfirm`.
    pub async fn import_confirm(
        &self,
        owner: &str,
        workspace_id: &str,
        token: &str,
    ) -> Result<WorkspaceArtifactV1, String> {
        let ws = self.existing_workspace(workspace_id).await?;
        let tok = as_import_token(token)?;
        let content = self.imports.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take(ws, owner, tok)?;
        let artifact = self
            .deps
            .store
            .create(ws, content, WorkspaceArtifactWriteOptions { unique_title: true, ..Default::default() })
            .await?;
        (self.deps.notify)(WorkspaceArtifactsChangedEvent {
            workspace_id: ws.to_owned(),
            artifact_id: artifact.id.clone(),
            reason: WorkspaceArtifactChangeReason::Created,
            chat_id: None,
        });
        Ok(shown_artifact(artifact))
    }

    /// `workspaces:artifacts:importDiscard`.
    pub fn import_discard(&self, owner: &str, workspace_id: &str, token: &str) -> Result<bool, String> {
        let ws = as_workspace_id(workspace_id)?;
        let tok = as_import_token(token)?;
        Ok(self.imports.lock().unwrap_or_else(std::sync::PoisonError::into_inner).discard(ws, owner, tok))
    }

    /// `workspaces:artifacts:keepVisual`.
    pub async fn keep_visual(
        &self,
        chat_id: &str,
        message_id: &str,
        visual_id: &str,
    ) -> Result<WorkspaceArtifactV1, String> {
        let chat_id = as_text(chat_id, "chat", 256)?;
        let message_id = as_text(message_id, "message", 256)?;
        let visual_id = as_text(visual_id, "visual", 256)?;
        let found = (self.deps.chat_visual)(chat_id, message_id, visual_id)
            .await
            .ok_or_else(|| "This chat is no longer available.".to_owned())?;
        let workspace_id = found.chat.workspace_id.as_deref().filter(|s| !s.is_empty()).unwrap_or("default");
        if found.chat.bot_id.as_deref().is_some_and(|s| !s.is_empty())
            || found.chat.owner.as_deref().is_some_and(|s| !s.is_empty())
            || workspace_id == ASSISTANT_WORKSPACE_ID
        {
            return Err("Visuals from this chat cannot be kept in Artifacts.".to_owned());
        }
        let ws = self.existing_workspace(workspace_id).await?;
        let mut visual = found.visual.ok_or_else(|| "That visual is no longer in this chat.".to_owned())?;
        visual.tool_call_id = None;
        let initial_state = visual.state.clone();
        let title = visual.title.clone();
        let artifact = self
            .deps
            .store
            .create(
                ws,
                WorkspaceArtifactContent {
                    title,
                    description: None,
                    visual,
                    markup: None,
                    markup_dropped: false,
                    initial_state,
                    sources: Vec::new(),
                    actions: Vec::new(),
                    refresh: WorkspaceArtifactRefreshV1 { on_open: false, interval_seconds: None },
                },
                WorkspaceArtifactWriteOptions {
                    unique_title: true,
                    chat_id: Some(chat_id.to_owned()),
                    ..Default::default()
                },
            )
            .await?;
        (self.deps.notify)(WorkspaceArtifactsChangedEvent {
            workspace_id: ws.to_owned(),
            artifact_id: artifact.id.clone(),
            reason: WorkspaceArtifactChangeReason::Created,
            chat_id: Some(chat_id.to_owned()),
        });
        Ok(shown_artifact(artifact))
    }

    /// `workspaces:artifacts:refresh`.
    pub async fn refresh(
        &self,
        owner: &str,
        workspace_id: &str,
        artifact_id: &str,
    ) -> Result<IndexMap<String, WorkspaceArtifactSourceResultV1>, String> {
        let ws = self.existing_workspace(workspace_id).await?;
        let id = as_artifact_id(artifact_id)?;
        let run = (self.deps.resolve_run_context)(owner, ws).await?;
        let options = WorkspaceArtifactRefreshOptions::default();
        let result = self.deps.runner.refresh(ws, id, run.context, Some(run.signal), options).await;
        drop(run.held);
        result
    }

    /// `workspaces:artifacts:run`.
    pub async fn run(
        &self,
        owner: &str,
        workspace_id: &str,
        artifact_id: &str,
        action_name: &str,
        args: &[Value],
        digest: &str,
    ) -> Result<WorkspaceArtifactActionResult, String> {
        let ws = self.existing_workspace(workspace_id).await?;
        let id = as_artifact_id(artifact_id)?;
        if !is_workspace_artifact_name(action_name) {
            return Err("Invalid button.".to_owned());
        }
        if args.len() > WORKSPACE_ARTIFACT_LIMITS.params {
            return Err("Invalid button values.".to_owned());
        }
        if !is_hex64(digest) {
            return Err("Invalid button request.".to_owned());
        }
        let run = (self.deps.resolve_run_context)(owner, ws).await?;
        let result =
            self.deps.runner.run_action(ws, id, action_name, args, run.context, Some(run.signal), digest).await;
        drop(run.held);
        result
    }
}
