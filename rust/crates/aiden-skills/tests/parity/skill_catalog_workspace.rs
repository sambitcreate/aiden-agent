//! port-of: renderer/lib/skill-catalog-workspace.test.ts

use aiden_skills::workspace::resolve_skill_catalog_workspace_id;

const WORKSPACES: [&str; 2] = ["first", "second"];

/// ts: skill catalog workspace follows a valid stored workspace
#[test]
fn skill_catalog_workspace_follows_a_valid_stored_workspace() {
    assert_eq!(resolve_skill_catalog_workspace_id(Some(&WORKSPACES), Some("second")), Some("second".to_owned()));
}

/// ts: skill catalog workspace falls back after first run or a stale/deleted id
#[test]
fn skill_catalog_workspace_falls_back_after_first_run_or_a_stale_deleted_id() {
    assert_eq!(resolve_skill_catalog_workspace_id(Some(&WORKSPACES), None), Some("first".to_owned()));
    assert_eq!(resolve_skill_catalog_workspace_id(Some(&WORKSPACES), Some("deleted")), Some("first".to_owned()));
    assert_eq!(resolve_skill_catalog_workspace_id(Some(&[] as &[&str]), Some("deleted")), None);
}
