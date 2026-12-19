//! `main/services/assistant/project-tool.ts`: the `list_projects` tool. Folder paths and repository
//! state stay private; the agent only needs a name and id to bind the person's approval.

use serde_json::{Value, json};

/// `LIST_PROJECTS_TOOL_NAME`.
pub const LIST_PROJECTS_TOOL_NAME: &str = "list_projects";
/// The tool's label.
pub const LIST_PROJECTS_TOOL_LABEL: &str = "Projects";
/// The tool's description.
pub const LIST_PROJECTS_TOOL_DESCRIPTION: &str = "List folder-backed projects that are eligible for an Aiden automation. Use the exact returned project ID with schedule_task or edit_automation. This does not read project files or status.";

/// One call of the tool over the stored workspaces: `{ projects: [{ id, name }] }` for those with a
/// folder and some access.
pub fn list_projects(workspaces: &[Value], arguments: &Value) -> Result<Value, String> {
    if arguments.as_object().is_some_and(|given| !given.is_empty()) {
        return Err("list_projects does not accept arguments.".to_owned());
    }
    let text = |workspace: &Value, key: &str| workspace.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let projects: Vec<Value> = workspaces
        .iter()
        .filter(|workspace| !text(workspace, "folderPath").is_empty() && text(workspace, "permission") != "none")
        .map(|workspace| json!({ "id": text(workspace, "id"), "name": text(workspace, "name") }))
        .collect();
    Ok(json!({ "projects": projects }))
}
