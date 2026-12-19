//! port-of: renderer/lib/sidebar-workspace-groups.test.ts

use aiden_json::json;
use aiden_protocol::chat::ChatMeta;
use aiden_shell_core::sidebar::{
    LocalSidebarChat, SidebarChatSort, SidebarOrganization, SidebarOrganizeInput, SidebarProjectSort, SidebarView,
    SidebarWorkspace, local_sidebar_chats, local_sidebar_projects, organize_sidebar,
};

fn workspace(id: &str, name: &str, folder: Option<&str>, created: f64, updated: f64) -> SidebarWorkspace {
    SidebarWorkspace {
        id: id.into(),
        name: name.into(),
        folder_path: folder.map(Into::into),
        worktree_branch: None,
        no_workspace: false,
        created_at: created,
        updated_at: updated,
    }
}

fn workspaces() -> Vec<SidebarWorkspace> {
    vec![
        workspace("alpha", "Alpha", Some("/code/alpha"), 1.0, 20.0),
        workspace("beta", "Beta", None, 2.0, 10.0),
        workspace("empty", "Empty", None, 3.0, 5.0),
    ]
}

fn meta(id: &str, title: &str, workspace_id: Option<&str>, created: f64, updated: f64) -> ChatMeta {
    let mut value = json!({ "id": id, "title": title, "createdAt": created, "updatedAt": updated });
    if let Some(ws) = workspace_id {
        value.as_object_mut().unwrap().insert("workspaceId", ws.into());
    }
    aiden_json::from_value(value).unwrap()
}

fn chats() -> Vec<ChatMeta> {
    let mut bot = meta("bot", "Bot chat", Some("bot-home"), 5.0, 60.0);
    bot.bot_id = Some("bot-1".into());
    vec![
        meta("alpha-old", "Older plan", Some("alpha"), 2.0, 30.0),
        meta("beta-new", "Ship release", Some("beta"), 3.0, 50.0),
        meta("alpha-new", "API review", Some("alpha"), 4.0, 40.0),
        bot,
        meta("assistant", "Assistant", Some("assistant"), 6.0, 70.0),
        meta("orphan", "Removed", Some("removed"), 7.0, 80.0),
        meta("unowned", "No workspace", None, 8.0, 90.0),
    ]
}

type Organized = SidebarOrganization<SidebarWorkspace, ChatMeta>;

fn organize_with(registry: &[SidebarWorkspace], chats: &[ChatMeta], search: &str, view: SidebarView) -> Organized {
    let projects = local_sidebar_projects(registry);
    let chats = local_sidebar_chats(registry, chats);
    organize_sidebar(&SidebarOrganizeInput {
        projects: &projects,
        chats: &chats,
        search,
        view,
        chat_sort: SidebarChatSort::LastActivity,
        project_sort: SidebarProjectSort::LastActivity,
        project_order: &[],
        now: 100.0,
        utc_offset_ms: 0,
    })
}

fn organize(search: &str, view: SidebarView) -> Organized {
    organize_with(&workspaces(), &chats(), search, view)
}

fn workspace_ids(result: &Organized) -> Vec<&str> {
    result.project_groups.iter().map(|g| g.project.data.id.as_str()).collect()
}

fn chat_ids(items: &[LocalSidebarChat]) -> Vec<&str> {
    items.iter().map(|c| c.data.id.as_str()).collect()
}

fn section_ids(result: &Organized) -> Vec<&str> {
    result.chat_sections.iter().flat_map(|s| chat_ids(&s.chats)).collect()
}

/// ts: projects every registered workspace and only its owned regular chats
#[test]
fn projects_registered_workspaces() {
    let result = organize("", SidebarView::Recent);
    assert_eq!(workspace_ids(&result), ["beta", "alpha", "empty"]);
    assert_eq!(chat_ids(&result.project_groups[1].chats), ["alpha-new", "alpha-old"]);
    assert!(result.project_groups[2].chats.is_empty());
    assert_eq!(section_ids(&result), ["beta-new", "alpha-new", "alpha-old"]);
}

/// ts: search matches the workspace folder path and chat titles without leaking orphans
#[test]
fn search_matches_folder_and_titles() {
    let by_workspace = organize("code/alpha", SidebarView::Recent);
    assert_eq!(workspace_ids(&by_workspace), ["alpha"]);
    assert_eq!(chat_ids(&by_workspace.project_groups[0].chats), ["alpha-new", "alpha-old"]);
    assert_eq!(section_ids(&by_workspace), ["alpha-new", "alpha-old"]);

    let by_chat = organize("removed", SidebarView::Recent);
    assert!(workspace_ids(&by_chat).is_empty());
    assert!(by_chat.chat_sections.is_empty());
}

/// ts: the Inbox view leaves chat sections to the Inbox model
#[test]
fn inbox_view_leaves_sections() {
    let result = organize("", SidebarView::Inbox);
    assert!(result.chat_sections.is_empty());
    assert_eq!(workspace_ids(&result), ["beta", "alpha", "empty"]);
}

/// ts: No workspace chats share one Chats group instead of a row per hidden folder
#[test]
fn no_workspace_chats_share_one_group() {
    let hidden = |id: &str, created: f64| SidebarWorkspace {
        id: id.into(),
        name: "No workspace".into(),
        folder_path: Some(format!("/data/chat-folders/{id}")),
        worktree_branch: None,
        no_workspace: true,
        created_at: created,
        updated_at: created,
    };
    let mut registry = workspaces();
    registry.push(hidden("chat-b", 12.0));
    registry.push(hidden("chat-a", 11.0));
    let mut all = chats();
    all.push(meta("trip", "Trip ideas", Some("chat-a"), 9.0, 95.0));
    all.push(meta("recipe", "Soup", Some("chat-b"), 9.0, 96.0));
    let result = organize_with(&registry, &all, "", SidebarView::Projects);
    let chats_group: Vec<_> = result.project_groups.iter().filter(|g| g.project.data.no_workspace).collect();
    assert_eq!(chats_group.len(), 1);
    assert_eq!(chats_group[0].project.name, "Chats");
    assert_eq!(chats_group[0].project.data.id, "chat-a", "the oldest hidden record stands for the group");
    assert_eq!(chat_ids(&chats_group[0].chats), ["recipe", "trip"]);
}
