//! The names of the sidebar's workspace groups.

use std::collections::HashMap;

use aiden_shell_core::sidebar::{NO_WORKSPACE_GROUP_LABEL, SidebarWorkspace};

/// Which workspaces share a name, so naming every group doesn't compare every pair.
pub(super) struct ScopeNames<'a> {
    all: &'a [SidebarWorkspace],
    /// By lowercase name: a workspace that has it, or `None` once a second one does.
    owners: HashMap<String, Option<&'a str>>,
}

impl<'a> ScopeNames<'a> {
    pub(super) fn of(all: &'a [SidebarWorkspace]) -> Self {
        let mut owners = HashMap::with_capacity(all.len());
        for workspace in all {
            owners
                .entry(workspace.name.to_lowercase())
                .and_modify(|owner: &mut Option<&str>| *owner = owner.filter(|id| *id == workspace.id))
                .or_insert(Some(workspace.id.as_str()));
        }
        Self { all, owners }
    }

    /// [`scope_name`]: a name no other workspace has is shown as it is.
    pub(super) fn name(&self, workspace: &SidebarWorkspace) -> String {
        let shared = self
            .owners
            .get(&workspace.name.to_lowercase())
            .is_some_and(|owner| owner.is_none_or(|id| id != workspace.id));
        if workspace.no_workspace || shared { scope_name(workspace, self.all) } else { workspace.name.clone() }
    }
}

/// A workspace's group name, told apart from others of the same name.
pub(super) fn scope_name(workspace: &SidebarWorkspace, all: &[SidebarWorkspace]) -> String {
    if workspace.no_workspace {
        return NO_WORKSPACE_GROUP_LABEL.to_owned();
    }
    aiden_shared::workspace_name::workspace_display_name(
        &workspace.id,
        &workspace.name,
        all.iter().map(|w| (w.id.as_str(), w.name.as_str())),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_names_from_one_pass_match_naming_each_workspace_alone() {
        let workspace = |id: &str, name: &str, no_workspace| SidebarWorkspace {
            id: id.to_owned(),
            name: name.to_owned(),
            folder_path: None,
            worktree_branch: None,
            no_workspace,
            created_at: 0.0,
            updated_at: 0.0,
        };
        let all = [
            workspace("one-aaaa", "Aiden", false),
            workspace("two-bbbb", "aiden", false),
            workspace("ten-bbbb", "AIDEN", false),
            workspace("four", "Rune", false),
            workspace("five", "Rune", true),
            workspace("six", "Alone", false),
        ];
        let names = ScopeNames::of(&all);
        let stranger = workspace("seven", "Alone", false);
        for w in all.iter().chain([&stranger]) {
            assert_eq!(names.name(w), scope_name(w, &all), "{}", w.id);
        }
        assert_eq!(names.name(&all[5]), "Alone");
        assert_ne!(names.name(&all[0]), "Aiden", "a shared name is told apart");
    }
}
