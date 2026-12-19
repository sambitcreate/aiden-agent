//! port-of: renderer/lib/new-chat-workspaces.test.ts
//!
//! The two "continue" cases are in the desktop's parity suite, next to the missing-folder notice
//! that offers them.

use aiden_feature_composer::WorkspaceEntry;
use aiden_feature_composer::format::new_chat_workspace_choices;

fn activity(chats: &[(&str, i64)]) -> Vec<(String, i64)> {
    chats.iter().map(|(id, at)| ((*id).to_owned(), *at)).collect()
}

/// ts: workspaces are ordered by their latest chat, with chatless ones by when they were added
#[test]
fn workspaces_are_ordered_by_their_latest_chat_with_chatless_ones_by_when_they_were_added() {
    let workspaces = [
        WorkspaceEntry::new("site", "site", 100),
        WorkspaceEntry::new("api", "api", 200),
        WorkspaceEntry::new("fresh", "fresh", 5_000),
    ];
    let choices = new_chat_workspace_choices(
        &workspaces,
        &activity(&[("site", 1_000), ("api", 9_000), ("site", 3_000), ("", 99_999)]),
        None,
    );
    let order: Vec<_> = choices.iter().map(|c| (c.workspace.id.as_str(), c.last_activity_at)).collect();
    assert_eq!(order, [("api", 9_000), ("fresh", 5_000), ("site", 3_000)]);
}

/// ts: managed worktrees are left out and only the current workspace is marked
#[test]
fn managed_worktrees_are_left_out_and_only_the_current_workspace_is_marked() {
    let worktree = WorkspaceEntry { managed_worktree: true, ..WorkspaceEntry::new("api-wt", "api", 300) };
    let workspaces = [WorkspaceEntry::new("site", "site", 100), WorkspaceEntry::new("api", "api", 200), worktree];
    let choices = new_chat_workspace_choices(&workspaces, &activity(&[("api-wt", 50_000)]), Some("site"));
    let marked: Vec<_> = choices.iter().map(|c| (c.workspace.id.as_str(), c.current)).collect();
    assert_eq!(marked, [("api", false), ("site", true)]);
}

/// ts: equal activity falls back to name order so the list is stable
#[test]
fn equal_activity_falls_back_to_name_order_so_the_list_is_stable() {
    let workspaces = [WorkspaceEntry::new("a", "beta", 10), WorkspaceEntry::new("b", "alpha", 10)];
    let choices = new_chat_workspace_choices(&workspaces, &[], None);
    assert_eq!(choices.iter().map(|c| c.workspace.name.as_str()).collect::<Vec<_>>(), ["alpha", "beta"]);
}
