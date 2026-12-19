//! port-of: main/services/chat-attach-workspace.test.ts

use std::cell::Cell;

use aiden_json::{Object, Value, json};
use aiden_remote_host::HostError;
use aiden_remote_host::workspaces::filter_remote_visible_workspaces;

use super::aiden_remote_workspaces::{FixtureOptions, fixture};

fn workspace(id: &str, no_workspace: bool) -> Object {
    let mut record = json!({
        "id": id, "name": "No workspace", "folderPath": format!("/tmp/{id}"), "permission": "ask",
        "createdAt": 1, "updatedAt": 1,
    })
    .as_object()
    .cloned()
    .unwrap();
    if no_workspace {
        record.insert("noWorkspace", true.into());
    }
    record
}

fn ids(workspaces: &[Object]) -> Vec<&str> {
    workspaces.iter().filter_map(|workspace| workspace.get("id").and_then(Value::as_str)).collect()
}

/// ts: filterRemoteVisibleWorkspaces performs at most one chat-store scan across many No-workspace entries
#[test]
fn filtering_the_remote_workspace_list_scans_the_chats_at_most_once() {
    let mut workspaces = vec![workspace("default", true), workspace("ws-real", false)];
    let mut chats = Vec::new();
    for index in 0..40 {
        let id = format!("nows-ephem-{index}");
        workspaces.push(workspace(&id, true));
        chats.push(json!({ "workspaceId": id, "ephemeral": true }).as_object().cloned().unwrap());
    }
    for index in 0..10 {
        let id = format!("nows-saved-{index}");
        workspaces.push(workspace(&id, true));
        chats.push(json!({ "workspaceId": id }).as_object().cloned().unwrap());
    }
    let scans = Cell::new(0);
    let read = |chats: Vec<Object>| {
        scans.set(scans.get() + 1);
        Ok::<_, String>(chats)
    };
    let visible = filter_remote_visible_workspaces(&workspaces, || read(chats)).unwrap();
    assert_eq!(scans.get(), 1, "one scan however many No workspace folders there are");
    assert_eq!(visible.len(), 12, "default, the project and the ten saved chats' folders");
    assert!(!ids(&visible).iter().any(|id| id.starts_with("nows-ephem-")));

    // Nothing to hide: the chats are not read at all.
    let visible = filter_remote_visible_workspaces(&workspaces[..2], || read(Vec::new())).unwrap();
    assert_eq!(scans.get(), 1);
    assert_eq!(ids(&visible), ["default", "ws-real"]);
}

/// ts: AidenRemoteWorkspaceService hides ephemeral-only hidden workspaces from list, get, update, and remove
#[test]
fn the_remote_service_hides_temporary_only_workspaces_everywhere() {
    let options =
        FixtureOptions::hiding(|workspace| workspace.get("id").and_then(Value::as_str) == Some("nows-ephemeral"));
    let (remote, _, _) = fixture(vec![workspace("ws-1", false), workspace("nows-ephemeral", true)], options);
    let listed = remote.list(false).unwrap();
    let listed: Vec<&str> = listed.iter().filter_map(|w| w.get("id").and_then(Value::as_str)).collect();
    assert_eq!(listed, ["ws-1"]);
    let gone = |result: Result<(), HostError>| {
        let message = result.unwrap_err().to_string();
        assert!(message.contains("no longer exists"), "{message}");
    };
    gone(remote.get("nows-ephemeral").map(drop));
    gone(remote.update("nows-ephemeral", "rev_1", &json!({ "name": "X" })).map(drop));
    gone(remote.remove("nows-ephemeral", "rev_1"));
    assert_eq!(remote.get("ws-1").unwrap().get("id"), Some(&Value::from("ws-1")));
}
