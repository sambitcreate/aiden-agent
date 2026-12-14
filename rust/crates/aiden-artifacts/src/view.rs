//! Pure view helpers for the Artifacts panel (`renderer/lib/workspace-artifacts-view.ts`).

use aiden_genui_core::aiden_ui::ChatUiVisualV1;

use crate::types::{
    WorkspaceArtifactChangeReason, WorkspaceArtifactPermission, WorkspaceArtifactRevisionSummary,
    WorkspaceArtifactSourceAccess, WorkspaceArtifactSourceStatus, WorkspaceArtifactView,
    WorkspaceArtifactsChangedEvent, workspace_artifact_command_access, workspace_artifact_data_json,
    workspace_artifact_source_access,
};

/// Minimal workspace summary consumed by the Artifacts view helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactWorkspaceRef {
    pub permission: WorkspaceArtifactPermission,
    pub folder_path: Option<String>,
}

fn workspace_access(workspace: Option<&ArtifactWorkspaceRef>) -> (WorkspaceArtifactPermission, bool) {
    match workspace {
        Some(ws) => (ws.permission, ws.folder_path.as_deref().is_some_and(|p| !p.is_empty())),
        None => (WorkspaceArtifactPermission::None, false),
    }
}

/// `workspaceArtifactPage(view)`.
pub fn workspace_artifact_page(view: &WorkspaceArtifactView) -> ChatUiVisualV1 {
    let data_json = workspace_artifact_data_json(&view.artifact.visual, &view.artifact.sources, view.snapshot.as_ref());
    let mut visual = view.artifact.visual.clone();
    visual.data_json = data_json;
    visual
}

/// `workspaceArtifactRevisionWaitsForApproval`.
pub fn workspace_artifact_revision_waits_for_approval(
    entry: &WorkspaceArtifactRevisionSummary,
    workspace: Option<&ArtifactWorkspaceRef>,
) -> bool {
    let (permission, has_folder) = workspace_access(workspace);
    entry.needs_approval
        && workspace_artifact_command_access(permission, has_folder, false)
            == WorkspaceArtifactSourceAccess::NeedsApproval
}

/// `WorkspaceArtifactImportAccess`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceArtifactImportAccess {
    NeedsApproval,
    Run,
    Off,
    NoFolder,
}

/// `workspaceArtifactImportAccess`.
pub fn workspace_artifact_import_access(workspace: Option<&ArtifactWorkspaceRef>) -> WorkspaceArtifactImportAccess {
    let (permission, has_folder) = workspace_access(workspace);
    if !has_folder {
        return WorkspaceArtifactImportAccess::NoFolder;
    }
    if permission == WorkspaceArtifactPermission::None {
        return WorkspaceArtifactImportAccess::Off;
    }
    if workspace_artifact_command_access(permission, has_folder, false) == WorkspaceArtifactSourceAccess::Run {
        WorkspaceArtifactImportAccess::Run
    } else {
        WorkspaceArtifactImportAccess::NeedsApproval
    }
}

/// `workspaceArtifactPageAccess`.
pub fn workspace_artifact_page_access(
    view: &WorkspaceArtifactView,
    workspace: Option<&ArtifactWorkspaceRef>,
) -> Option<WorkspaceArtifactSourceAccess> {
    if view.artifact.sources.is_empty() && view.artifact.actions.is_empty() {
        return None;
    }
    let (permission, has_folder) = workspace_access(workspace);
    let approved = view.artifact.approved_digest.as_deref() == Some(view.digest.as_str());
    let mut states: Vec<WorkspaceArtifactSourceAccess> = view
        .artifact
        .sources
        .iter()
        .map(|s| workspace_artifact_source_access(permission, has_folder, s, approved))
        .collect();
    if !view.artifact.actions.is_empty() {
        states.push(workspace_artifact_command_access(permission, has_folder, approved));
    }
    if states.contains(&WorkspaceArtifactSourceAccess::Blocked) {
        Some(WorkspaceArtifactSourceAccess::Blocked)
    } else if states.contains(&WorkspaceArtifactSourceAccess::NeedsApproval) {
        Some(WorkspaceArtifactSourceAccess::NeedsApproval)
    } else {
        Some(WorkspaceArtifactSourceAccess::Run)
    }
}

/// `workspaceArtifactCanRefresh`.
pub fn workspace_artifact_can_refresh(view: &WorkspaceArtifactView, workspace: Option<&ArtifactWorkspaceRef>) -> bool {
    let (permission, has_folder) = workspace_access(workspace);
    let approved = view.artifact.approved_digest.as_deref() == Some(view.digest.as_str());
    view.artifact.sources.iter().any(|s| {
        workspace_artifact_source_access(permission, has_folder, s, approved) == WorkspaceArtifactSourceAccess::Run
    })
}

/// `WorkspaceArtifactProblem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceArtifactProblem {
    pub name: String,
    pub status: WorkspaceArtifactSourceStatus,
    pub message: String,
}

/// `workspaceArtifactProblems`.
pub fn workspace_artifact_problems(view: &WorkspaceArtifactView) -> Vec<WorkspaceArtifactProblem> {
    let Some(ref snapshot) = view.snapshot else { return Vec::new() };
    let mut out = Vec::new();
    for source in &view.artifact.sources {
        let Some(result) = snapshot.sources.get(source.name()) else { continue };
        if result.status == WorkspaceArtifactSourceStatus::Ok {
            continue;
        }
        let fallback = if result.status == WorkspaceArtifactSourceStatus::Blocked { "Not run." } else { "Failed." };
        out.push(WorkspaceArtifactProblem {
            name: source.name().to_owned(),
            status: result.status,
            message: result.error.clone().unwrap_or_else(|| fallback.to_owned()),
        });
    }
    out
}

/// `pickWorkspaceArtifact`.
pub fn pick_workspace_artifact<'a>(
    views: &'a [WorkspaceArtifactView],
    selected_id: Option<&'a str>,
) -> Option<&'a str> {
    if let Some(id) = selected_id
        && views.iter().any(|v| v.artifact.id == id)
    {
        return Some(id);
    }
    views.first().map(|v| v.artifact.id.as_str())
}

/// `revealsWorkspaceArtifact`.
pub fn reveals_workspace_artifact(
    event: &WorkspaceArtifactsChangedEvent,
    active_chat_id: Option<&str>,
    active_workspace_id: Option<&str>,
) -> bool {
    event.reason == WorkspaceArtifactChangeReason::Created
        && event.chat_id.as_deref().is_some_and(|c| !c.is_empty() && Some(c) == active_chat_id)
        && Some(event.workspace_id.as_str()) == active_workspace_id
}

/// `workspaceArtifactChangeRequest`.
pub fn workspace_artifact_change_request(view: &WorkspaceArtifactView) -> String {
    format!("Update the \"{}\" artifact (id {}): ", view.artifact.visual.title, view.artifact.id)
}

/// `WorkspaceArtifactPageIdea`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceArtifactPageIdea {
    pub label: &'static str,
    pub subject: &'static str,
}

/// `WORKSPACE_ARTIFACT_PAGE_IDEAS`.
pub const WORKSPACE_ARTIFACT_PAGE_IDEAS: &[WorkspaceArtifactPageIdea] = &[
    WorkspaceArtifactPageIdea { label: "Open pull requests", subject: "this repository's open pull requests" },
    WorkspaceArtifactPageIdea { label: "CI status on main", subject: "CI status on main" },
    WorkspaceArtifactPageIdea { label: "TODO board from TODO.md", subject: "a TODO board from TODO.md" },
    WorkspaceArtifactPageIdea { label: "Release checklist", subject: "a release checklist" },
];

/// `workspaceArtifactNewPageRequest`.
pub fn workspace_artifact_new_page_request(subject: &str) -> String {
    let words = subject.trim();
    if words.is_empty() {
        return String::new();
    }
    let punct = if words.ends_with('.') || words.ends_with('?') || words.ends_with('!') { "" } else { "." };
    format!("Make a workspace artifact page that shows {words}{punct}")
}
