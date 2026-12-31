//! port-of: tests/e2e/chat-fork.spec.ts

use std::fs;
use std::path::Path;

use aiden_e2e::{AppHarness, Options};
use aiden_json::Value;

fn regular_chats(user_data: &Path) -> Vec<serde_json::Value> {
    let index_path = user_data.join("chats").join("index.json");
    let Ok(raw) = fs::read_to_string(&index_path) else {
        return Vec::new();
    };
    let metas: Vec<serde_json::Value> = serde_json::from_str(&raw).unwrap_or_default();
    metas
        .into_iter()
        .filter(|m| m.get("botId").is_none() && m.get("workspaceId").and_then(|v| v.as_str()) != Some("assistant"))
        .filter_map(|m| {
            let id = m.get("id")?.as_str()?;
            let body = fs::read_to_string(user_data.join("chats").join(format!("{id}.json"))).ok()?;
            serde_json::from_str(&body).ok()
        })
        .collect()
}

fn reply_count(chat: &serde_json::Value) -> usize {
    chat.get("messages")
        .and_then(|m| m.as_array())
        .map_or(0, |arr| arr.iter().filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("assistant")).count())
}

fn message_contents(chat: &serde_json::Value) -> Vec<String> {
    chat.get("messages")
        .and_then(|m| m.as_array())
        .map(|arr| arr.iter().filter_map(|m| m.get("content").and_then(|c| c.as_str()).map(str::to_owned)).collect())
        .unwrap_or_default()
}

fn workspace_record(app: &AppHarness, workspace_id: &str) -> Value {
    app.state().services.stores.get_workspace(workspace_id).expect("get workspace").expect("workspace exists")
}

/// ts: a chat forks from a reply or edits a prompt in a fork
#[test]
fn a_chat_forks_from_a_reply_or_edits_a_prompt_in_a_fork() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let user_data = app.paths().user_data.clone();

    app.send("Plan a weekend trip");
    app.wait_until("first reply saved", |_| regular_chats(&user_data).first().is_some_and(|c| reply_count(c) == 1));
    app.send("What should we eat?");
    app.wait_until("second reply saved", |_| regular_chats(&user_data).first().is_some_and(|c| reply_count(c) == 2));

    let source = regular_chats(&user_data).into_iter().next().expect("source chat");
    let source_id = source.get("id").and_then(|v| v.as_str()).unwrap().to_owned();
    let source_title = source.get("title").and_then(|v| v.as_str()).unwrap().to_owned();
    let source_ws_id = source.get("workspaceId").and_then(|v| v.as_str()).unwrap().to_owned();
    let msgs = source.get("messages").and_then(|m| m.as_array()).unwrap();
    let first_prompt_content = msgs[0].get("content").and_then(|v| v.as_str()).unwrap().to_owned();
    let first_reply_id = msgs[1].get("id").and_then(|v| v.as_str()).unwrap().to_owned();
    let first_reply_content = msgs[1].get("content").and_then(|v| v.as_str()).unwrap().to_owned();
    let second_prompt_id = msgs[2].get("id").and_then(|v| v.as_str()).unwrap().to_owned();
    let second_prompt_content = msgs[2].get("content").and_then(|v| v.as_str()).unwrap().to_owned();

    let source_home = workspace_record(&app, &source_ws_id);
    assert_eq!(source_home.get("noWorkspace").and_then(Value::as_bool), Some(true));
    let source_folder = Path::new(source_home.get("folderPath").and_then(Value::as_str).unwrap()).to_path_buf();
    fs::write(source_folder.join("source-only.txt"), "Source private file").expect("write private file");

    // Fork after the first reply.
    let fork_buttons: Vec<_> = app.all("button").into_iter().filter(|n| n.name() == Some("Fork from here")).collect();
    assert!(!fork_buttons.is_empty(), "Fork from here button should exist");
    app.h.click_node(&fork_buttons[0]);
    app.wait_until("fork created", |_| regular_chats(&user_data).len() == 2);

    let after_fork =
        regular_chats(&user_data).into_iter().find(|c| c.get("forkedFrom").is_some()).expect("forked chat");
    let after_fork_id = after_fork.get("id").and_then(|v| v.as_str()).unwrap().to_owned();
    let after_fork_ws_id = after_fork.get("workspaceId").and_then(|v| v.as_str()).unwrap().to_owned();
    assert_eq!(after_fork["forkedFrom"]["chatId"].as_str(), Some(source_id.as_str()));
    assert_eq!(after_fork["forkedFrom"]["messageId"].as_str(), Some(first_reply_id.as_str()));
    assert_eq!(after_fork["forkedFrom"]["position"].as_str(), Some("after"));
    assert_eq!(message_contents(&after_fork), vec![first_prompt_content.clone(), first_reply_content.clone()]);

    let after_fork_title = after_fork.get("title").and_then(|v| v.as_str()).unwrap().to_owned();
    let lineage_label = format!("Forked from “{source_title}”");
    app.wait_until("lineage source link visible", |a| a.button(&lineage_label).is_some());
    assert!(app.has_text_containing(&after_fork_title), "lineage shows the fork's title {after_fork_title:?}");

    // Private fork gets its own isolated noWorkspace folder with default "ask" permission.
    assert_ne!(after_fork_ws_id, source_ws_id);
    let fork_home = workspace_record(&app, &after_fork_ws_id);
    assert_eq!(fork_home.get("noWorkspace").and_then(Value::as_bool), Some(true));
    let fork_folder = Path::new(fork_home.get("folderPath").and_then(Value::as_str).unwrap()).to_path_buf();
    assert_ne!(fork_folder, source_folder);
    assert_eq!(fork_home.get("permission").and_then(Value::as_str), Some("ask"));
    assert!(!fork_folder.join("source-only.txt").exists());

    app.send("Continue in the private fork");
    app.wait_until("fork reply saved", |_| {
        regular_chats(&user_data)
            .iter()
            .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(after_fork_id.as_str()))
            .is_some_and(|c| reply_count(c) == 2)
    });
    let source_after = regular_chats(&user_data)
        .into_iter()
        .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(source_id.as_str()))
        .unwrap();
    assert_eq!(reply_count(&source_after), 2);
    assert_eq!(fs::read_to_string(source_folder.join("source-only.txt")).unwrap(), "Source private file");

    // Lineage link returns to source, where the second prompt can be edited in a fork.
    app.click_button(&lineage_label);
    app.wait_until("back on source with 2 Edit in fork buttons", |a| {
        a.state().open_chat_id() == Some(source_id.as_str())
            && a.all("button").into_iter().filter(|n| n.name() == Some("Edit in fork")).count() == 2
    });
    let edit_buttons: Vec<_> = app.all("button").into_iter().filter(|n| n.name() == Some("Edit in fork")).collect();
    let second_edit_key = edit_buttons[1].info.key.clone().expect("second Edit in fork key");
    app.h.focus(&second_edit_key);
    app.h.press("Space");
    app.pump();
    app.wait_until("edit fork created", |_| regular_chats(&user_data).len() == 3);
    assert_eq!(app.state().composer.edit.text, second_prompt_content);

    let edit_fork = regular_chats(&user_data)
        .into_iter()
        .find(|c| c["forkedFrom"]["position"].as_str() == Some("before"))
        .expect("edit fork");
    assert_eq!(edit_fork["forkedFrom"]["messageId"].as_str(), Some(second_prompt_id.as_str()));
    assert_eq!(message_contents(&edit_fork), vec![first_prompt_content.clone(), first_reply_content]);

    // Editing the very first prompt opens a prefilled draft and persists nothing until sent.
    app.click_button(&lineage_label);
    app.wait_until("back on source again", |a| {
        a.state().open_chat_id() == Some(source_id.as_str())
            && a.all("button").into_iter().filter(|n| n.name() == Some("Edit in fork")).count() == 2
    });
    let edit_buttons: Vec<_> = app.all("button").into_iter().filter(|n| n.name() == Some("Edit in fork")).collect();
    let first_edit_key = edit_buttons[0].info.key.clone().expect("first Edit in fork key");
    app.h.focus(&first_edit_key);
    app.h.press("Space");
    app.pump();
    assert_eq!(app.state().composer.edit.text, first_prompt_content);
    assert_eq!(regular_chats(&user_data).len(), 3);
}

/// ts: duplicating a private chat opens an independent folder with its own access and follow-up turn
#[test]
fn duplicating_a_private_chat_opens_an_independent_folder_with_its_own_access_and_follow_up_turn() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let user_data = app.paths().user_data.clone();

    app.send("Start a chat to duplicate");
    app.wait_until("reply saved", |_| regular_chats(&user_data).first().is_some_and(|c| reply_count(c) == 1));

    let source = regular_chats(&user_data).into_iter().next().expect("source chat");
    let source_id = source.get("id").and_then(|v| v.as_str()).unwrap().to_owned();
    let source_title = source.get("title").and_then(|v| v.as_str()).unwrap().to_owned();
    let source_ws_id = source.get("workspaceId").and_then(|v| v.as_str()).unwrap().to_owned();
    let source_home = workspace_record(&app, &source_ws_id);
    assert_eq!(source_home.get("noWorkspace").and_then(Value::as_bool), Some(true));
    let source_folder = Path::new(source_home.get("folderPath").and_then(Value::as_str).unwrap()).to_path_buf();
    fs::write(source_folder.join("source-only.txt"), "Keep private").expect("write source-only.txt");

    app.h.update(|s, _| s.set_workspace_permission(&source_ws_id, "full"));
    app.wait_until("full access", |a| a.state().workspace_permission_for(&source_ws_id) == "full");

    // Open the chat title menu (top bar button, distinct from the sidebar chat row) and click "Duplicate chat".
    let title_button = app
        .all("button")
        .into_iter()
        .rfind(|n| n.name() == Some(source_title.as_str()))
        .expect("top bar chat title button");
    app.h.click_node(&title_button);
    app.wait_until("Duplicate chat menu item visible", |a| a.role("menuitem", "Duplicate chat").is_some());
    let dup_item = app.role("menuitem", "Duplicate chat").expect("Duplicate chat menuitem");
    app.h.click_node(&dup_item);
    app.wait_until("duplicate created", |_| regular_chats(&user_data).len() == 2);

    let copied = regular_chats(&user_data)
        .into_iter()
        .find(|c| c.get("id").and_then(|v| v.as_str()) != Some(source_id.as_str()))
        .expect("copied chat");
    let copied_id = copied.get("id").and_then(|v| v.as_str()).unwrap().to_owned();
    let copied_ws_id = copied.get("workspaceId").and_then(|v| v.as_str()).unwrap().to_owned();
    assert_eq!(message_contents(&copied), message_contents(&source));
    assert_ne!(copied_ws_id, source_ws_id);

    let copy_home = workspace_record(&app, &copied_ws_id);
    assert_eq!(copy_home.get("noWorkspace").and_then(Value::as_bool), Some(true));
    let copy_folder = Path::new(copy_home.get("folderPath").and_then(Value::as_str).unwrap()).to_path_buf();
    assert_ne!(copy_folder, source_folder);
    assert_eq!(copy_home.get("permission").and_then(Value::as_str), Some("ask"));
    assert_eq!(workspace_record(&app, &source_ws_id).get("permission").and_then(Value::as_str), Some("full"));
    assert!(!copy_folder.join("source-only.txt").exists());

    app.send("Continue in the duplicate");
    app.wait_until("duplicate reply saved", |_| {
        regular_chats(&user_data)
            .iter()
            .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(copied_id.as_str()))
            .is_some_and(|c| reply_count(c) == 2)
    });
    let source_after = regular_chats(&user_data)
        .into_iter()
        .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(source_id.as_str()))
        .unwrap();
    assert_eq!(reply_count(&source_after), 1);
    assert_eq!(fs::read_to_string(source_folder.join("source-only.txt")).unwrap(), "Keep private");
}
