//! Workspaces in `<userData>/config.json` through the config store's own operations
//! (`workspaceApplicationService.create` and `createFromFolder`).

use std::path::Path;

use aiden_json::Value;

use crate::app::App;

fn id_of(saved: &Value) -> Result<String, String> {
    saved.get("id").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| "The workspace has no id.".to_owned())
}

/// "New empty workspace": a workspace named `name` with no folder (or on `folder`); returns its id.
pub fn create(s: &mut App, name: &str, folder: Option<&Path>) -> Result<String, String> {
    let id = s.env.ids.uuid();
    let stores = &s.services.stores;
    let saved = match folder {
        Some(folder) => stores.add_folder_workspace(&id, folder, Some(name), "ask"),
        None => stores.create_workspace(&id, Some(name), Some("ask")),
    }
    .map_err(|e| e.to_string())?;
    id_of(&saved)
}

/// Open folder as workspace: reuses a workspace already on `folder`, else adds one named after it.
pub fn add_folder(s: &mut App, folder: &Path) -> Result<String, String> {
    let canonical = std::fs::canonicalize(folder).map_err(|e| e.to_string())?;
    let text = canonical.to_string_lossy().into_owned();
    if let Some(existing) = s.workspaces.iter().find(|w| w.folder_path.as_deref() == Some(text.as_str())) {
        return Ok(existing.id.clone());
    }
    let id = s.env.ids.uuid();
    let saved = s.services.stores.add_folder_workspace(&id, &canonical, None, "ask").map_err(|e| e.to_string())?;
    id_of(&saved)
}
