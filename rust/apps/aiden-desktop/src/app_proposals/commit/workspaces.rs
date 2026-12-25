//! The `workspace.*` kinds.

use aiden_chat_orchestration::app_tools::workspaces::assert_safe_workspace_folder;
use aiden_json::{Object, Value};
use aiden_remote_host::workspace_service::{FolderCreationOptions, FolderIdentity};
use aiden_worktrees::WorktreeFromBaseRequest;

use super::{Approved, Committed, done, strings, workspace_record};
use crate::app::App;

/// Saves one list of a workspace's record and shows the change.
pub fn update(s: &mut App, id: &str, field: &str, list: Vec<String>) -> Result<(), String> {
    let mut patch = Object::new();
    patch.insert(field, list.into_iter().map(Value::from).collect::<Vec<_>>().into());
    s.workspace_changes.service.update(id, &Value::Object(patch), Default::default())?;
    s.reload_workspaces();
    s.sync();
    Ok(())
}

pub fn add(s: &mut App, change: &Approved) -> Committed {
    let folder = change.need("folderPath")?;
    let home = s.paths.home.clone();
    let blocked = [s.paths.user_data.clone(), s.paths.config_dir.clone()];
    let safe = |path: &str| assert_safe_workspace_folder(path, Some(&home), &blocked).map(drop);
    safe(folder)?;
    // A link is judged by where it leads.
    let assert_current = |identity: &FolderIdentity| safe(&identity.canonical_path);
    let options = FolderCreationOptions { from_path: true, assert_current: Some(&assert_current) };
    let saved = s.workspace_changes.service.create_from_folder(folder, change.text("name"), options)?;
    s.reload_workspaces();
    s.sync();
    let name = saved.get("name").and_then(Value::as_str).unwrap_or_default();
    done(format!("Added workspace \"{name}\" (Ask first permission)."))
}

pub fn remove(s: &mut App, change: &Approved) -> Committed {
    let id = change.need("workspaceId")?;
    if s.environment_ui.git_busy {
        return Err("Wait for the current Git operation to finish before removing this workspace.".to_owned());
    }
    if s.composer_snap.active_workspace_id.as_deref() == Some(id) {
        return Err("Open another workspace first, then remove this one.".to_owned());
    }
    refuse_unsaved_edit(s, id)?;
    s.workspace_changes.service.remove(id, Default::default())?;
    s.design_pane.discard_refused_canvas(id);
    s.reload_workspaces();
    s.reload_chats();
    s.sync();
    done("Removed workspace record (files on disk untouched).")
}

/// The person's own Remove names an unsaved edit and asks; a proposal never takes one along.
fn refuse_unsaved_edit(s: &App, id: &str) -> Result<(), String> {
    let folder = s.workspace_by_id(id).and_then(|workspace| workspace.folder_path.as_deref());
    match folder.and_then(|folder| s.environment_ui.unsaved_file_in(folder.as_ref())) {
        Some(file) => Err(format!("Save or discard the unsaved edits to {file} first, then remove this workspace.")),
        None => Ok(()),
    }
}

/// `Date.now().toString(36)`.
fn base36(mut number: u64) -> String {
    let mut digits = Vec::new();
    loop {
        digits.push(char::from_digit((number % 36) as u32, 36).unwrap_or('0'));
        number /= 36;
        if number == 0 {
            break digits.into_iter().rev().collect();
        }
    }
}

pub fn create_worktree(s: &mut App, change: &Approved) -> Committed {
    let source = change.need("sourceWorkspaceId")?;
    let (branch, name) = (change.text("branch"), change.text("name"));
    let created = if let Some(base) = change.text("baseRef") {
        let request = WorktreeFromBaseRequest {
            branch_name: branch.map(str::to_owned),
            auto_name_seed: branch.is_none().then(|| name.unwrap_or("worktree").to_owned()),
            requested_name: name.map(str::to_owned),
            ..WorktreeFromBaseRequest::new(base, false)
        };
        crate::worktree_delete::create_worktree_from_base(s, source, request)
    } else {
        let now = u64::try_from(s.env.clock.now_ms()).unwrap_or_default();
        let branch = branch.map_or_else(|| format!("worktree-{}", base36(now)), str::to_owned);
        crate::worktree_delete::create_named_worktree(s, source, &branch, name)
    };
    let created = created.map_err(|error| error.to_string())?;
    s.reload_workspaces();
    s.sync();
    let name = created.get("name").and_then(Value::as_str).unwrap_or_default();
    done(format!("Created managed git worktree \"{name}\"."))
}

pub fn remove_worktree(s: &mut App, change: &Approved) -> Committed {
    let id = change.need("workspaceId")?;
    refuse_unsaved_edit(s, id)?;
    crate::worktree_delete::remove(s, id, false).map_err(|error| error.to_string())?;
    s.reload_workspaces();
    s.reload_chats();
    s.sync();
    done("Removed managed git worktree.")
}

pub fn toggle(s: &mut App, change: &Approved) -> Committed {
    let (id, target) = (change.need("workspaceId")?, change.need("targetId")?);
    let workspace = workspace_record(s, id)?.ok_or_else(|| format!("Workspace \"{id}\" was not found."))?;
    let field = match change.text("capabilityKind") {
        Some("mcp") => "disabledMcpServerIds",
        Some("skill") => "disabledSkills",
        _ => return Err("Invalid proposal payload.".to_owned()),
    };
    let enabled = change.flag("enabled");
    let mut disabled = strings(workspace.get(field));
    disabled.retain(|entry| entry != target);
    if !enabled {
        disabled.push(target.to_owned());
    }
    update(s, id, field, disabled)?;
    let name = workspace.get("name").and_then(Value::as_str).unwrap_or(id);
    done(format!("{} \"{target}\" in \"{name}\".", if enabled { "Enabled" } else { "Disabled" }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn base36_spells_numbers_as_javascript_does() {
        assert_eq!(super::base36(0), "0");
        assert_eq!(super::base36(35), "z");
        assert_eq!(super::base36(1_767_225_600_000), "mjuohs00");
    }
}
