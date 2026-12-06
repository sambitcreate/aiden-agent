//! `renderer/lib/skill-catalog-workspace.ts`: which workspace a Skills catalog is shown for.

/// `resolveSkillCatalogWorkspaceId`: the stored workspace when it still exists, else the first.
pub fn resolve_skill_catalog_workspace_id(
    workspaces: Option<&[impl AsRef<str>]>,
    stored_id: Option<&str>,
) -> Option<String> {
    let workspaces = workspaces?;
    workspaces
        .iter()
        .find(|workspace| Some(workspace.as_ref()) == stored_id)
        .map(|workspace| workspace.as_ref().to_owned())
        .or_else(|| workspaces.first().map(|workspace| workspace.as_ref().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_to_the_first_workspace() {
        let workspaces = ["first", "second"];
        assert_eq!(resolve_skill_catalog_workspace_id(Some(&workspaces), Some("second")), Some("second".to_owned()));
        assert_eq!(resolve_skill_catalog_workspace_id(Some(&workspaces), None), Some("first".to_owned()));
        assert_eq!(resolve_skill_catalog_workspace_id(Some(&workspaces), Some("deleted")), Some("first".to_owned()));
        assert_eq!(resolve_skill_catalog_workspace_id(Some(&[] as &[&str]), Some("deleted")), None);
        assert_eq!(resolve_skill_catalog_workspace_id(Option::<&[&str]>::None, Some("deleted")), None);
    }
}
