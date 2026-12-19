//! port-of: main/services/assistant/project-tool.test.ts

use aiden_schedule::project_tool::{LIST_PROJECTS_TOOL_NAME, list_projects};
use serde_json::json;

/// ts: list_projects returns only eligible identities without folder paths
#[test]
fn list_projects_returns_only_eligible_identities_without_folder_paths() {
    let workspaces = [
        json!({ "id": "project-1", "name": "Website", "folderPath": "/private/website", "permission": "ask" }),
        json!({ "id": "no-access", "name": "Private", "folderPath": "/private/secret", "permission": "none" }),
        json!({ "id": "empty", "name": "No folder", "permission": "full" }),
    ];
    assert_eq!(LIST_PROJECTS_TOOL_NAME, "list_projects");
    let listed = list_projects(&workspaces, &json!({})).unwrap();
    assert_eq!(listed, json!({ "projects": [{ "id": "project-1", "name": "Website" }] }));
    assert!(!listed.to_string().contains("private/website"));
    let error = list_projects(&workspaces, &json!({ "extra": true })).unwrap_err();
    assert!(error.contains("does not accept arguments"), "{error}");
}
