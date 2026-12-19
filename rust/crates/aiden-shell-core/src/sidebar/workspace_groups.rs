//! Local adapter for the sidebar projection (TS `renderer/lib/sidebar-workspace-groups.ts`
//! and the grouping half of `renderer/lib/no-workspace.ts`).

use std::collections::HashMap;

use aiden_protocol::chat::ChatMeta;

use super::organize::{LOCAL_SIDEBAR_HOST_ID, SidebarChatSummary, SidebarProjectSummary, project_order_key};

/// TS `NO_WORKSPACE_LABEL`.
pub const NO_WORKSPACE_LABEL: &str = "No workspace";
/// TS `NO_WORKSPACE_GROUP_LABEL`.
pub const NO_WORKSPACE_GROUP_LABEL: &str = "Chats";

/// The workspace fields the sidebar reads (TS `Workspace`).
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarWorkspace {
    /// Id.
    pub id: String,
    /// Name.
    pub name: String,
    /// Folder.
    pub folder_path: Option<String>,
    /// The branch of a managed worktree.
    pub worktree_branch: Option<String>,
    /// A hidden No workspace record.
    pub no_workspace: bool,
    /// Creation time (ms).
    pub created_at: f64,
    /// Update time (ms).
    pub updated_at: f64,
}

/// TS `isNoWorkspace`.
#[must_use]
pub fn is_no_workspace(workspace: Option<&SidebarWorkspace>) -> bool {
    workspace.is_some_and(|w| w.no_workspace)
}

/// TS `workspaceChoices`.
#[must_use]
pub fn workspace_choices(workspaces: &[SidebarWorkspace]) -> Vec<&SidebarWorkspace> {
    workspaces.iter().filter(|w| !w.no_workspace).collect()
}

/// TS `noWorkspaceHome`: the `default` hidden record, else the oldest.
#[must_use]
pub fn no_workspace_home(workspaces: &[SidebarWorkspace]) -> Option<&SidebarWorkspace> {
    let mut home: Option<&SidebarWorkspace> = None;
    for workspace in workspaces.iter().filter(|w| w.no_workspace) {
        if workspace.id == "default" {
            return Some(workspace);
        }
        if home.is_none_or(|h| workspace.created_at < h.created_at) {
            home = Some(workspace);
        }
    }
    home
}

/// TS `sidebarGroupWorkspaceId`.
#[must_use]
pub fn sidebar_group_workspace_id(workspace_id: &str, workspaces: &[SidebarWorkspace]) -> String {
    let Some(home) = no_workspace_home(workspaces) else { return workspace_id.to_owned() };
    if is_no_workspace(workspaces.iter().find(|w| w.id == workspace_id)) {
        home.id.clone()
    } else {
        workspace_id.to_owned()
    }
}

/// TS `localSidebarProjectKey`.
#[must_use]
pub fn local_sidebar_project_key(workspace_id: &str) -> String {
    project_order_key(LOCAL_SIDEBAR_HOST_ID, workspace_id)
}

/// TS `LocalSidebarProject`.
pub type LocalSidebarProject = SidebarProjectSummary<SidebarWorkspace>;
/// TS `LocalSidebarChat`.
pub type LocalSidebarChat = SidebarChatSummary<ChatMeta>;

/// TS `localSidebarProjects`: hidden No workspace records collapse into one Chats project.
#[must_use]
pub fn local_sidebar_projects(workspaces: &[SidebarWorkspace]) -> Vec<LocalSidebarProject> {
    let home = no_workspace_home(workspaces);
    workspaces
        .iter()
        .filter_map(|workspace| {
            // The home is one specific record (TS compares identity, not id).
            let is_home = home.is_some_and(|h| std::ptr::eq(h, workspace));
            if workspace.no_workspace && !is_home {
                return None;
            }
            let name = if is_home { NO_WORKSPACE_GROUP_LABEL.to_owned() } else { workspace.name.clone() };
            let search_text = if is_home {
                name.clone()
            } else {
                format!("{} {}", workspace.name, workspace.folder_path.as_deref().unwrap_or(""))
            };
            Some(SidebarProjectSummary {
                key: local_sidebar_project_key(&workspace.id),
                name,
                search_text: Some(search_text),
                created_at: Some(workspace.created_at),
                last_activity_at: Some(workspace.updated_at),
                data: workspace.clone(),
            })
        })
        .collect()
}

/// TS `localSidebarChats`: only chats owned by a registered workspace.
#[must_use]
pub fn local_sidebar_chats(workspaces: &[SidebarWorkspace], chats: &[ChatMeta]) -> Vec<LocalSidebarChat> {
    let mut registered: HashMap<&str, &SidebarWorkspace> = HashMap::new();
    for workspace in workspaces {
        registered.insert(workspace.id.as_str(), workspace);
    }
    let home = no_workspace_home(workspaces);
    chats
        .iter()
        .filter_map(|chat| {
            let workspace_id = chat.workspace_id.as_deref()?;
            let workspace = registered.get(workspace_id)?;
            let group = match home {
                Some(home) if workspace.no_workspace => home.id.as_str(),
                _ => workspace_id,
            };
            Some(SidebarChatSummary {
                key: chat.id.clone(),
                project_key: local_sidebar_project_key(group),
                title: chat.title.as_str().to_owned(),
                created_at: Some(chat.created_at),
                last_activity_at: Some(chat.updated_at),
                data: chat.clone(),
            })
        })
        .collect()
}

/// TS `scopedLocalSidebar`: the one project a scoped sidebar shows and its chats.
#[must_use]
pub fn scoped_local_sidebar<'a>(
    scope_workspace_id: Option<&str>,
    workspaces: &[SidebarWorkspace],
    projects: &'a [LocalSidebarProject],
    chats: &'a [LocalSidebarChat],
) -> Option<(&'a LocalSidebarProject, Vec<&'a LocalSidebarChat>)> {
    let scope = scope_workspace_id.filter(|s| !s.is_empty())?;
    if !workspaces.iter().any(|w| w.id == scope) {
        return None;
    }
    let key = local_sidebar_project_key(&sidebar_group_workspace_id(scope, workspaces));
    let project = projects.iter().find(|p| p.key == key)?;
    let project_chats: Vec<_> = chats.iter().filter(|c| c.project_key == key).collect();
    (!project_chats.is_empty()).then_some((project, project_chats))
}
