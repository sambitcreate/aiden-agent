//! Rules behind the draft workspace menu (`renderer/lib/workspace-menu.ts`): what a typed path
//! row offers, how a clone's progress and failure read, and when the draft can't move. The
//! listed workspaces themselves come from [`crate::format::workspace_menu_list`].

use crate::{WorkspaceEntry, WorkspacePathInspection};

/// A typed query is a path when it starts like one: `/…`, `~…` or `.…`.
#[must_use]
pub fn is_workspace_path_query(query: &str) -> bool {
    query.trim().starts_with(['/', '~', '.'])
}

/// What choosing the row for a typed path does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspacePathRow {
    /// The folder is a workspace already.
    Select { input: String, workspace_id: String, path: String, label: String, detail: &'static str },
    /// Register the folder.
    Open { input: String, path: String, label: String, detail: Option<&'static str> },
    /// Create the folder, then register it.
    Create { input: String, path: String, label: String },
    /// Nothing to choose: the message says why.
    Invalid { input: String, message: String },
}

/// The row the menu shows for an inspection of `input`.
#[must_use]
pub fn workspace_path_row(
    input: &str,
    inspection: &WorkspacePathInspection,
    workspaces: &[WorkspaceEntry],
) -> WorkspacePathRow {
    let input = input.to_owned();
    match inspection {
        WorkspacePathInspection::ExistingWorkspace { workspace_id, path } => WorkspacePathRow::Select {
            input,
            workspace_id: workspace_id.clone(),
            path: path.clone(),
            label: workspaces.iter().find(|w| w.id == *workspace_id).map_or_else(|| path.clone(), |w| w.name.clone()),
            detail: "Already a workspace",
        },
        WorkspacePathInspection::Folder { path, is_git_repo } => WorkspacePathRow::Open {
            input,
            path: path.clone(),
            label: format!("Open {path}"),
            detail: is_git_repo.then_some("Git repository"),
        },
        WorkspacePathInspection::Creatable { path } => {
            WorkspacePathRow::Create { input, path: path.clone(), label: format!("Create folder and open {path}") }
        }
        WorkspacePathInspection::Invalid { reason, .. } => WorkspacePathRow::Invalid { input, message: reason.clone() },
    }
}

/// What `code` means when the host gave no sentence of its own.
fn clone_failure_fallback(code: &str, mac: bool) -> String {
    match code {
        "invalid-url" => "Enter an https:// or SSH repository URL, or owner/repo for GitHub.",
        "invalid-destination" => "Choose a different destination folder.",
        "destination-exists" => "That destination already exists. Choose another folder.",
        "busy" => "That folder is already being cloned.",
        "timeout" => "The clone took too long and was stopped.",
        "auth-failed" => "Git couldn't sign in. Check your Git credentials or SSH key for that host.",
        "host-key" => "The host's SSH key isn't trusted yet. Connect to it once from Terminal, then try again.",
        "not-found" => "That repository wasn't found, or you don't have access to it.",
        "network" => "Git couldn't reach that host. Check the URL and your connection.",
        "git-unavailable" => {
            return format!("Git isn't available on this {}.", if mac { "Mac" } else { "computer" });
        }
        "register-failed" => "The repository was cloned, but Aiden couldn't add it as a workspace.",
        _ => "Git couldn't clone that repository.",
    }
    .to_owned()
}

/// The inline message for a failed clone, `None` when the person cancelled it. The host's sentence
/// wins; a clone that landed on disk but could not be registered says where it is, so it can be
/// opened with Open folder….
#[must_use]
pub fn clone_failure_message(code: &str, reason: &str, destination: Option<&str>, mac: bool) -> Option<String> {
    if code == "cancelled" {
        return None;
    }
    let reason = match reason.trim() {
        "" => clone_failure_fallback(code, mac),
        said => said.to_owned(),
    };
    Some(match destination.filter(|at| code == "register-failed" && !at.is_empty()) {
        Some(at) => format!("{reason} It is in {at}."),
        None => reason,
    })
}

/// "Receiving objects · 42%", or "Cloning…" before Git reports a phase.
#[must_use]
pub fn clone_progress_label(progress: Option<(&str, Option<f64>)>) -> String {
    match progress {
        Some(("", _)) => "Cloning…".to_owned(),
        Some((phase, Some(percent))) => format!("{phase} · {:.0}%", (percent.clamp(0.0, 100.0) + 0.5).floor()),
        Some((phase, None)) => phase.to_owned(),
        None => "Cloning…".to_owned(),
    }
}

/// A fresh clone id from a random UUID that satisfies the host's `[A-Za-z0-9_-]{8,64}` routing
/// contract.
#[must_use]
pub fn new_clone_id(uuid: &str) -> String {
    let random = uuid.chars().filter(char::is_ascii_alphanumeric);
    "clone_".chars().chain(random).take(64).collect()
}

/// Why a draft can't change workspace right now: a draft being sent must not be retargeted
/// mid-send.
#[must_use]
pub fn workspace_change_busy_reason(sending: bool, generating: bool, git_busy: bool) -> Option<&'static str> {
    if sending {
        Some("Wait for the message to finish sending before changing workspaces.")
    } else if generating {
        Some("Stop the current response before changing workspaces.")
    } else if git_busy {
        Some("Wait for the current Git operation to finish before switching workspaces.")
    } else {
        None
    }
}
