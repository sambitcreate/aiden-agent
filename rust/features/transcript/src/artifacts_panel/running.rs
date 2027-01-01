//! What a saved page waits for: its refreshes (`useArtifactRefresh`) and its pressed button
//! (`useArtifactButtons`). The host runs both beside the window and answers here.

use std::collections::{BTreeMap, BTreeSet};

use aiden_artifacts::types::{
    WorkspaceArtifactPermission, WorkspaceArtifactSourceAccess, resolve_workspace_artifact_command,
};
use aiden_artifacts::view::{pick_workspace_artifact, workspace_artifact_page_access};
use aiden_ui::toast::{ToastId, ToastKind, ToastSpec};
use rune::Tx;

use super::{ArtifactsPanelHost, PendingActionDialog};
use crate::visuals::{AidenUiEvaluatedAction, strip_ipc_error_prefix};

/// A page's button whose command runs.
#[derive(Debug, Clone, PartialEq)]
pub struct ArtifactAction {
    pub workspace_id: String,
    pub artifact_id: String,
    pub name: String,
    pub label: String,
    pub args: Vec<serde_json::Value>,
    pub digest: String,
}

/// The work under way, by page.
#[derive(Debug, Clone, Default)]
pub struct ArtifactWork {
    /// How many refreshes run for each `(workspace, page)`: a new revision starts its own beside the
    /// old one's.
    refreshes: BTreeMap<(String, String), usize>,
    /// The pages whose approval is being written.
    approvals: BTreeSet<String>,
    action: Option<ArtifactAction>,
    /// The toast that says so.
    progress: Option<ToastId>,
}

/// What a button's command answered (`WorkspaceArtifactActionResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionSaid {
    pub ok: bool,
    pub output: String,
}

impl ArtifactWork {
    pub fn refresh_started(&mut self, workspace_id: &str, artifact_id: &str) {
        *self.refreshes.entry((workspace_id.to_owned(), artifact_id.to_owned())).or_default() += 1;
    }

    pub fn refresh_ended(&mut self, workspace_id: &str, artifact_id: &str) {
        let page = (workspace_id.to_owned(), artifact_id.to_owned());
        if let Some(left) = self.refreshes.get_mut(&page) {
            *left -= 1;
            if *left == 0 {
                self.refreshes.remove(&page);
            }
        }
    }

    pub fn refreshing(&self, workspace_id: &str, artifact_id: &str) -> bool {
        self.refreshes.contains_key(&(workspace_id.to_owned(), artifact_id.to_owned()))
    }

    /// The button whose command runs.
    pub fn action(&self) -> Option<&ArtifactAction> {
        self.action.as_ref()
    }

    pub fn approval_started(&mut self, artifact_id: &str) {
        self.approvals.insert(artifact_id.to_owned());
    }

    pub fn approval_ended(&mut self, artifact_id: &str) {
        self.approvals.remove(artifact_id);
    }

    pub fn approving(&self, artifact_id: &str) -> bool {
        self.approvals.contains(artifact_id)
    }
}

/// What a failed refresh shows before its reason.
pub(super) const REFRESH_FAILED: &str = "Couldn\u{2019}t refresh: ";

/// Whether `page` of `workspace` is the one on screen.
fn on_screen(host: &dyn ArtifactsPanelHost, workspace_id: &str, artifact_id: &str) -> bool {
    host.artifacts_workspace().is_some_and(|workspace| workspace.id == workspace_id)
        && host.artifacts_ui().rendered_page.as_ref().is_some_and(|(page, _)| page == artifact_id)
}

/// A refresh ended. Why it failed shows on its own page only, until a later one works.
pub fn artifact_refresh_ended(
    host: &mut dyn ArtifactsPanelHost,
    workspace_id: &str,
    artifact_id: &str,
    result: Result<(), String>,
) {
    let here = on_screen(host, workspace_id, artifact_id);
    let ui = host.artifacts_ui_mut();
    ui.work.refresh_ended(workspace_id, artifact_id);
    if !here {
        return;
    }
    match result {
        Err(error) => ui.notice = Some(format!("{REFRESH_FAILED}{}", strip_ipc_error_prefix(&error))),
        Ok(()) if ui.notice.as_deref().is_some_and(|notice| notice.starts_with(REFRESH_FAILED)) => ui.notice = None,
        Ok(()) => {}
    }
}

/// Handles a `run()`, `compose()`, or `sendPrompt()` action originating from the active artifact
/// page (`AidenUiBlock::onAction`).
pub fn handle_artifact_page_action(host: &mut dyn ArtifactsPanelHost, action: AidenUiEvaluatedAction, tx: &mut Tx) {
    let Some(ws) = host.artifacts_workspace().cloned() else { return };
    let state = host.artifacts_state().clone();
    if state.workspace_id.as_deref() != Some(ws.id.as_str()) {
        return;
    }
    let selected = host.artifacts_selected_id().map(str::to_owned);
    let Some(active_id) = pick_workspace_artifact(&state.views, selected.as_deref()).map(str::to_owned) else {
        return;
    };
    let Some(view) = state.views.iter().find(|v| v.artifact.id == active_id).cloned() else {
        return;
    };
    match action {
        AidenUiEvaluatedAction::Compose { text } => {
            host.artifacts_on_ui_action(&view, AidenUiEvaluatedAction::Compose { text }, tx);
        }
        AidenUiEvaluatedAction::Run { name, args } => {
            if refuse_second_action(host) {
                return;
            }
            let Some(def) = view.artifact.actions.iter().find(|a| a.name == name) else {
                let words = format!("This page has no button named \u{201c}{name}\u{201d}. Ask Aiden to change it.");
                refuse(host, ToastKind::Error, words);
                return;
            };
            let ws_ref = ws.as_ref();
            match workspace_artifact_page_access(&view, Some(&ws_ref)) {
                Some(WorkspaceArtifactSourceAccess::Run) => {}
                Some(WorkspaceArtifactSourceAccess::NeedsApproval) => {
                    refuse(host, ToastKind::Error, "Allow this page\u{2019}s commands first.".to_owned());
                    return;
                }
                Some(WorkspaceArtifactSourceAccess::Blocked) | None => {
                    let words = "Workspace access is off, so this page\u{2019}s buttons can\u{2019}t run.";
                    refuse(host, ToastKind::Error, words.to_owned());
                    return;
                }
            }
            let preview = match resolve_workspace_artifact_command(def, &args) {
                Ok(cmd) => cmd.preview().to_owned(),
                Err(err) => {
                    refuse(host, ToastKind::Error, err);
                    return;
                }
            };
            if ws.permission == WorkspaceArtifactPermission::Full {
                let action = ArtifactAction {
                    workspace_id: ws.id,
                    artifact_id: view.artifact.id.clone(),
                    name,
                    label: def.label.clone(),
                    args,
                    digest: view.digest.clone(),
                };
                start_action(host, action);
            } else {
                host.artifacts_ui_mut().confirm_action = Some(PendingActionDialog {
                    artifact_id: view.artifact.id.clone(),
                    digest: view.digest.clone(),
                    action_name: name,
                    label: def.label.clone(),
                    command_preview: preview,
                    args,
                });
            }
        }
    }
}

/// `toast.error(...)`: why a button does not run.
fn refuse(host: &mut dyn ArtifactsPanelHost, kind: ToastKind, title: String) {
    host.artifacts_toast(ToastSpec { kind, title, ..ToastSpec::default() }, None);
}

/// Whether another button's command still runs; the person hears so.
pub(super) fn refuse_second_action(host: &mut dyn ArtifactsPanelHost) -> bool {
    let running = host.artifacts_ui().work.action().is_some();
    if running {
        refuse(host, ToastKind::Info, "Another button on this page is still running.".to_owned());
    }
    running
}

/// Runs a page's button, one at a time.
pub(super) fn start_action(host: &mut dyn ArtifactsPanelHost, action: ArtifactAction) {
    if refuse_second_action(host) {
        return;
    }
    let progress = ToastSpec {
        kind: ToastKind::Loading,
        title: format!("{}\u{2026}", action.label),
        duration_ms: Some(f64::INFINITY),
        ..ToastSpec::default()
    };
    let progress = host.artifacts_toast(progress, None);
    let work = &mut host.artifacts_ui_mut().work;
    work.progress = progress;
    work.action = Some(action.clone());
    host.artifacts_run_action(&action);
}

/// The running button's command ended. Its toast says what came of it; the page reads its data again
/// either way.
pub fn artifact_action_ended(host: &mut dyn ArtifactsPanelHost, result: Result<ActionSaid, String>) {
    let work = &mut host.artifacts_ui_mut().work;
    let progress = work.progress.take();
    let Some(action) = work.action.take() else { return };
    let (kind, title, output) = match result {
        Ok(ActionSaid { ok: true, output }) => (ToastKind::Success, action.label.clone(), output),
        Ok(ActionSaid { ok: false, output }) => (ToastKind::Error, format!("{} failed", action.label), output),
        Err(error) => (ToastKind::Error, strip_ipc_error_prefix(&error).to_owned(), String::new()),
    };
    let description = Some(output).filter(|output| !output.is_empty());
    host.artifacts_toast(ToastSpec { kind, title, description, ..ToastSpec::default() }, progress);
    host.artifacts_refresh(&action.workspace_id, &action.artifact_id);
}
