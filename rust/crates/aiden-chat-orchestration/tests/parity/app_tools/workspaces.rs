//! `main/services/workspace-manage-tool.test.ts`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_app_proposals::ProposalKind;
use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::app_tools::chats::Privilege;
use aiden_chat_orchestration::app_tools::workspaces::{
    Capability, FolderRules, ManagedWorkspace, WorkspaceManagePort, WorktreeSafety, aiden_manage_workspaces_tool,
    assert_safe_git_ref, assert_safe_workspace_folder,
};
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

use super::{Reply, answer, at, call, refused};

#[derive(Default)]
struct Port(Mutex<Vec<(String, &'static str, String)>>);

fn workspace(id: &str, permission: Privilege, worktree: Option<&str>) -> ManagedWorkspace {
    ManagedWorkspace {
        id: id.to_owned(),
        name: id.to_owned(),
        folder_path: Some(format!("/work/{id}")),
        permission,
        is_managed_worktree: worktree.is_some(),
        worktree_branch: worktree.map(str::to_owned),
        disabled_mcp_server_ids: vec![],
        disabled_skills: vec![],
    }
}

impl WorkspaceManagePort for Port {
    fn list(&self) -> Result<Vec<ManagedWorkspace>, String> {
        Ok(vec![
            workspace("ws-1", Privilege::Ask, None),
            workspace("ws-wt", Privilege::Ask, Some("feat/demo")),
            workspace("ws-full", Privilege::Full, None),
        ])
    }
    fn workspace(&self, id: &str) -> Result<Option<ManagedWorkspace>, String> {
        Ok(self.list()?.into_iter().find(|workspace| workspace.id == id))
    }
    fn switch(&self, _: &str, _: Option<&AbortSignal>) -> Result<Value, String> {
        Ok(json!({ "status": "opened" }))
    }
    fn worktrees(&self, _: &str, _: Option<&AbortSignal>) -> Result<Vec<Value>, String> {
        Ok(vec![json!({ "path": "/work/ws-1", "branch": "main", "isMain": true })])
    }
    fn worktree_safety(&self, _: &str, _: Option<&AbortSignal>) -> Result<Option<WorktreeSafety>, String> {
        Ok(Some(WorktreeSafety { dirty: true, uncommitted: 2, unpushed: 3, check_failed: false }))
    }
    fn disable(&self, id: &str, kind: Capability, target: &str) -> Result<Value, String> {
        self.0.lock().unwrap().push((id.to_owned(), kind.as_str(), target.to_owned()));
        Ok(json!({ "disabled": true }))
    }
}

#[test]
fn narrowing_is_immediate_and_more_access_is_out_of_reach() {
    let (reply, port) = (Reply::new(), Arc::new(Port::default()));
    let tool =
        aiden_manage_workspaces_tool(Arc::clone(&reply.turn), Privilege::Ask, FolderRules::default(), port.clone());
    call(&tool, json!({ "action": "disable_workspace_mcp", "targetId": "mcp-linear" })).unwrap();
    assert_eq!(*port.0.lock().unwrap(), [("ws-1".to_owned(), "mcp", "mcp-linear".to_owned())]);
    assert_eq!(reply.shown(), 0);
    let listed = answer(&tool, json!({ "action": "list" }));
    assert_eq!(at(&listed, "workspaces").as_array().unwrap().len(), 2);
    for action in [
        "disable_workspace_mcp",
        "disable_workspace_skill",
        "switch",
        "worktree_list",
        "propose_remove",
        "propose_worktree_create",
        "propose_worktree_remove",
        "propose_enable_workspace_mcp",
        "propose_enable_workspace_skill",
    ] {
        let args = json!({ "action": action, "workspaceId": "ws-full", "targetId": "mcp-1" });
        refused(&tool, args, "higher permissions");
    }
}

#[test]
fn removing_a_worktree_says_what_would_be_lost() {
    let reply = Reply::new();
    let port = Arc::new(Port::default());
    let tool = aiden_manage_workspaces_tool(Arc::clone(&reply.turn), Privilege::Ask, FolderRules::default(), port);
    let out = answer(&tool, json!({ "action": "propose_worktree_remove", "workspaceId": "ws-wt" }));
    let card = reply.card(&out);
    assert_eq!((card.kind, card.remote_supported), (ProposalKind::WorkspaceWorktreeRemove, Some(false)));
    assert_eq!(card.warnings.len(), 2);
    refused(&tool, json!({ "action": "propose_remove", "workspaceId": "ws-wt" }), "propose_worktree_remove");
    refused(&tool, json!({ "action": "propose_remove", "workspaceId": "default" }), "cannot be removed");
}

#[test]
fn a_new_worktrees_card_shows_the_name_it_will_get() {
    let reply = Reply::new();
    let port = Arc::new(Port::default());
    let tool = aiden_manage_workspaces_tool(Arc::clone(&reply.turn), Privilege::Ask, FolderRules::default(), port);
    let shown = |name: Option<&str>| {
        let mut args = json!({ "action": "propose_worktree_create", "workspaceId": "ws-1" });
        if let Some(name) = name {
            args.as_object_mut().unwrap().insert("name", name.into());
        }
        let out = answer(&tool, args);
        let named = reply.payload(&out).get("name").cloned();
        let row = reply.card(&out).details.into_iter().find(|row| row.label == "Name").map(|row| row.value);
        assert_eq!(named.as_ref().and_then(Value::as_str), row.as_deref());
        row
    };
    assert_eq!(shown(Some(" production ")).as_deref(), Some("production"));
    assert_eq!(shown(None), None);
}

#[test]
fn a_folder_is_judged_by_its_name_alone_and_never_resolved_for_the_model() {
    let (home, blocked) = (Path::new("/home/dev"), [PathBuf::from("/opt/aiden/userData")]);
    let check = |folder: &str| assert_safe_workspace_folder(folder, Some(home), &blocked);
    for folder in [
        "/",
        "/etc/",
        "/private/etc/ssh",
        "/proc",
        "/sys/kernel",
        "/home",
        "/home/dev",
        "/home/dev/.aiden",
        "/home/dev/.kube/x",
        "/home/dev/Library",
        "/home/dev/work/../.ssh",
        "/opt/aiden",
        "/opt/aiden/userData/x",
    ] {
        let refusal = check(folder).expect_err(folder);
        assert!(refusal.contains("Protected directory"), "{folder}: {refusal}");
    }
    assert!(check("work").unwrap_err().contains("absolute path"));
    assert_eq!(check("/home/dev/work/app/").unwrap(), Path::new("/home/dev/work/app"));
    assert_eq!(check("/etcetera").unwrap(), Path::new("/etcetera"));

    let reply = Reply::new();
    let rules = FolderRules { home: Some(home.to_owned()), blocked: blocked.to_vec() };
    let port = Arc::new(Port::default());
    let tool = aiden_manage_workspaces_tool(Arc::clone(&reply.turn), Privilege::Ask, rules, port);
    let out = answer(&tool, json!({ "action": "propose_add_folder", "folderPath": "/opt/does-not-exist" }));
    assert_eq!(out.get("folderPath"), None);
    assert_eq!(reply.payload(&out), json!({ "folderPath": "/opt/does-not-exist", "name": "does-not-exist" }));
}

#[test]
fn a_ref_can_never_be_an_option_or_an_expression() {
    for bad in ["-x", "a..b", "a@{1}", "/a", "a/", "a.lock", "a//b", "a b", "", "a\0"] {
        assert!(assert_safe_git_ref(bad, "branch").is_err(), "{bad:?}");
    }
    assert_eq!(assert_safe_git_ref(" feat/demo-1 ", "branch").unwrap(), "feat/demo-1");
}
