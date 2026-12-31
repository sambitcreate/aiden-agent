//! port-of: renderer/components/chat-sidebar.test.tsx
//!
//! "Remove “name”" in the sidebar's ••• menu (`chat-sidebar.tsx`, `workspaces:remove`) through the
//! real app: the confirmation names the folder it acts on, so two workspaces with one name cannot be
//! confused, and removing keeps the folder and the chats on disk.

use aiden_desktop::workspace_remove::REMOVE_WORKSPACE_TITLE;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_json::json;

pub fn open_confirmation(app: &mut AppHarness, actions: &str) {
    let trigger = app.button(actions).expect("the group's ••• button");
    let (x, y) = trigger.center();
    app.h.rt.pointer_move(x, y);
    app.pump();
    app.click_button(actions);
    app.click_role("menuitem", "Remove “Aiden E2E workspace”");
    app.wait_until("the confirmation", |a| a.role("alertdialog", REMOVE_WORKSPACE_TITLE).is_some());
}

#[test]
fn removing_a_workspace_names_its_folder_and_keeps_the_folder_and_chats() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.send("Keep this conversation");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat = app.state().open_chat_id().expect("the open chat").to_owned();

    // A second workspace with the same name, in another folder.
    let twin = app.root().join("twin-checkout");
    std::fs::create_dir_all(&twin).unwrap();
    std::fs::write(twin.join("notes.txt"), "keep me").unwrap();
    let record = json!({
        "id": "twin-workspace-9876", "name": "Aiden E2E workspace", "folderPath": twin.to_string_lossy().as_ref(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1,
    });
    app.h.update(move |s, _| {
        s.services.stores.save_workspace(&record, None).expect("save the second workspace");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
    let first = aiden_e2e::E2E_WORKSPACE_ID;
    let twin_actions = "Actions for Aiden E2E workspace · 9876";
    let first_actions = format!("Actions for Aiden E2E workspace · {}", &first[first.len() - 4..]);
    assert!(app.button(&first_actions).is_some() && app.button(twin_actions).is_some(), "each twin has its own name");

    // Cancel keeps it.
    open_confirmation(&mut app, twin_actions);
    let description = format!(
        "“Aiden E2E workspace” will be removed. Its chats stay on disk but won’t be listed. The folder itself is not \
         touched. Target: {}.",
        twin.display()
    );
    assert!(app.has_text_containing(&description), "the confirmation names the folder");
    app.click_button("Cancel");
    app.wait_until("the confirmation closes", |a| a.role("alertdialog", REMOVE_WORKSPACE_TITLE).is_none());
    assert!(app.state().workspaces.iter().any(|w| w.id == "twin-workspace-9876"));

    // Removing the workspace whose chat is open leaves it for the remaining one first.
    open_confirmation(&mut app, &first_actions);
    let folder = app.workspace_dir().to_path_buf();
    assert!(app.has_text_containing(&format!("Target: {}", folder.display())), "the other twin names its own folder");
    app.click_button("Remove");
    app.wait_until("the workspace to go", |a| !a.state().workspaces.iter().any(|w| w.id == first));
    assert!(app.role("alertdialog", REMOVE_WORKSPACE_TITLE).is_none());
    assert_ne!(app.state().open_chat_id(), Some(chat.as_str()), "its open chat was left");
    assert_eq!(app.state().composer_snap.active_workspace_id.as_deref(), Some("twin-workspace-9876"));
    assert!(folder.is_dir(), "the folder is not touched");
    assert!(app.paths().user_data.join("chats").join(format!("{chat}.json")).is_file(), "its chat stays on disk");
    assert!(app.state().services.stores.get_workspace(first).unwrap().is_none(), "the record is gone");
    assert_eq!(std::fs::read_to_string(twin.join("notes.txt")).unwrap(), "keep me");
    // The name is unique again, and the last workspace cannot be removed.
    app.click_button("Actions for Aiden E2E workspace");
    app.wait_until("the last workspace's menu", |a| {
        a.role("menuitem", "Workspace settings…").is_some() || a.role("menuitem", "New chat").is_some()
    });
    assert!(app.starting_with("menuitem", "Remove").is_none(), "the last workspace stays");
}
