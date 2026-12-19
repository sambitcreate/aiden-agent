//! port-of: renderer/lib/new-chat-workspaces.test.ts
//!
//! The two "continue" cases; the rest are in the composer's suite.

use aiden_desktop::workspace_folder::{ContinueInChoice, continue_in_workspace_choices};
use aiden_feature_composer::WorkspaceEntry;

fn hidden(id: &str, created_at: i64) -> WorkspaceEntry {
    WorkspaceEntry { no_workspace: true, ..WorkspaceEntry::new(id, "hidden", created_at) }
}

fn worktree() -> WorkspaceEntry {
    WorkspaceEntry { managed_worktree: true, ..WorkspaceEntry::new("api-wt", "api", 300) }
}

fn project(id: &str, created_at: i64) -> WorkspaceEntry {
    WorkspaceEntry::new(id, id, created_at)
}

fn ids(choices: &[ContinueInChoice]) -> Vec<&str> {
    choices.iter().map(|choice| choice.workspace_id.as_str()).collect()
}

/// ts: a chat whose folder is gone can continue in No workspace or any other workspace, never its own
#[test]
fn a_chat_whose_folder_is_gone_can_continue_in_no_workspace_or_any_other_workspace_never_its_own() {
    let workspaces = [
        project("site", 100),
        project("api", 200),
        project("fresh", 5_000),
        worktree(),
        hidden("hidden-2", 20),
        hidden("hidden-1", 10),
        WorkspaceEntry::new("assistant", "Assistant", 1),
    ];
    let choice = |id: &str, name: &str, no_workspace| ContinueInChoice {
        workspace_id: id.to_owned(),
        name: name.to_owned(),
        no_workspace,
    };
    assert_eq!(
        continue_in_workspace_choices(&workspaces, "site", None),
        [choice("hidden-1", "No workspace", true), choice("api", "api", false), choice("fresh", "fresh", false)]
    );
}

/// ts: a deleted worktree's main checkout is offered first, and a No workspace chat is not offered No workspace again
#[test]
fn a_deleted_worktrees_main_checkout_is_offered_first_and_a_no_workspace_chat_is_not_offered_no_workspace_again() {
    let home = hidden("default", 10);
    let site = project("site", 100);
    let all = [site.clone(), project("api", 200), project("fresh", 5_000), worktree(), home.clone()];
    assert_eq!(ids(&continue_in_workspace_choices(&all, "api-wt", Some("site"))), ["default", "site", "api", "fresh"]);
    assert_eq!(ids(&continue_in_workspace_choices(&[site.clone(), home], "default", None)), ["site"]);
    assert!(continue_in_workspace_choices(&[site], "site", None).is_empty());
}
