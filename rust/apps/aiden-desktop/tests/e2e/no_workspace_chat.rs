//! port-of: tests/e2e/no-workspace-chat.spec.ts
//!
//! Partial: "a selected skill reaches the first turn after allocating a fresh private folder"
//! is excluded in the desktop ledger shard to v0.2 (Skills `$` picker and `skills:save` are plan
//! section 8.2).

use std::path::{Path, PathBuf};

use aiden_desktop::workspaces::CHAT_FOLDERS_DIR;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, read_json, read_optional_json};
use aiden_json::Value;
use aiden_rune_test::Node;

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app
}

fn regular_chats(user_data: &Path) -> Vec<Value> {
    let Some(index) = read_optional_json(&user_data.join("chats").join("index.json")) else {
        return Vec::new();
    };
    index
        .as_array()
        .into_iter()
        .flatten()
        .filter(|chat| {
            chat.get("botId").is_none() && chat.get("workspaceId").and_then(Value::as_str) != Some("assistant")
        })
        .cloned()
        .collect()
}

fn chat_messages(user_data: &Path, chat_id: &str) -> Vec<Value> {
    let chat = read_optional_json(&user_data.join("chats").join(format!("{chat_id}.json")));
    chat.as_ref().and_then(|c| c.get("messages")).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn saved_replies(user_data: &Path, chat_id: &str) -> usize {
    chat_messages(user_data, chat_id)
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
        .count()
}

fn persisted_workspaces(user_data: &Path) -> Vec<Value> {
    read_json(&user_data.join("config.json")).get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn find_workspace(user_data: &Path, id: &str) -> Option<Value> {
    persisted_workspaces(user_data).into_iter().find(|w| w.get("id").and_then(Value::as_str) == Some(id))
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_else(|| panic!("missing string field {key:?} in {value:?}"))
}

fn workspace_picker_button(app: &AppHarness) -> Option<Node> {
    app.all("button").into_iter().find(|n| n.name().is_some_and(|name| name.ends_with(". Choose a workspace.")))
}

fn workspace_chip_text(app: &AppHarness) -> String {
    app.h.by_key("workspace-chip-label").and_then(|n| n.info.text.clone()).unwrap_or_default()
}

fn sidebar_chats_group_buttons(app: &AppHarness) -> Vec<Node> {
    let Some(sidebar) = app.h.by_key("sidebar") else { return Vec::new() };
    app.within(&sidebar.info.path, "button")
        .into_iter()
        .filter(|n| matches!(n.name(), Some("Collapse Chats" | "Expand Chats")))
        .collect()
}

fn press_shift_f10(app: &mut AppHarness) {
    app.h.rt.key(rune::KeyEvent {
        key: rune::Key::Function(10),
        mods: rune::Mods { shift: true, ..rune::Mods::default() },
    });
    app.pump();
}

fn chat_title_menu_visible(app: &AppHarness) -> bool {
    app.h.by_key("chat-title").is_some_and(|n| n.info.role == "button")
}

/// ts: chat history IPC creates and reloads an ordinary chat after startup
#[test]
fn chat_history_ipc_creates_and_reloads_an_ordinary_chat_after_startup() {
    let mut app = launched();
    let user_data = app.paths().user_data.clone();
    let workspace_id = app.state().workspaces[0].id.clone();

    let mut created = None;
    app.h.update(|s, _| {
        let chat = aiden_desktop::workspaces::create_chat(s, Some(&workspace_id), Some("History startup check"))
            .expect("chats:create succeeds");
        s.reload_chats();
        s.sync();
        created = Some(chat);
    });
    app.pump();
    let created = created.expect("created chat");
    assert_eq!(created.get("title").and_then(Value::as_str), Some("History startup check"));
    assert_eq!(created.get("workspaceId").and_then(Value::as_str), Some(workspace_id.as_str()));
    let created_id = created.get("id").and_then(Value::as_str).expect("created id").to_owned();

    let chats = regular_chats(&user_data);
    assert!(chats.iter().any(|c| c.get("id").and_then(Value::as_str) == Some(created_id.as_str())));
    let loaded =
        app.state().services.chats.get(&created_id).expect("chats:get succeeds").expect("created chat exists on disk");
    assert_eq!(loaded.get("id").and_then(Value::as_str), Some(created_id.as_str()));
    assert_eq!(loaded.get("messages").and_then(Value::as_array).map(Vec::len), Some(0));
}

/// ts: No workspace chats each run in their own hidden folder and share one Chats group
#[test]
fn no_workspace_chats_each_run_in_their_own_hidden_folder_and_share_one_chats_group() {
    let mut app = launched();
    let user_data = app.paths().user_data.clone();

    let picker = workspace_picker_button(&app).expect("Choose a workspace button");
    app.h.click_node(&picker);
    app.pump();
    app.click_starting("option", "No workspace");
    assert_eq!(workspace_chip_text(&app), "No workspace");
    assert!(
        workspace_picker_button(&app).is_some_and(|n| n.name() == Some("No workspace. Choose a workspace.")),
        "picker shows No workspace"
    );
    assert!(app.h.by_key("new-chat-headline-workspace").is_none());
    assert!(!app.has_text_containing("What should we build in"));
    assert!(app.has_text("What’s on your mind?"));
    assert_eq!(sidebar_chats_group_buttons(&app).len(), 1);

    app.send("Plan a weekend trip");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("first regular chat", |a| {
        regular_chats(&a.paths().user_data).len() == 1 && chat_title_menu_visible(a)
    });
    let first = regular_chats(&user_data).into_iter().next().expect("first chat");
    let first_id = str_field(&first, "id").to_owned();
    let first_home = find_workspace(&user_data, str_field(&first, "workspaceId")).expect("first home workspace");
    assert_eq!(first_home.get("noWorkspace").and_then(Value::as_bool), Some(true));
    let first_folder = PathBuf::from(str_field(&first_home, "folderPath"));
    assert_eq!(first_folder.parent(), Some(user_data.join(CHAT_FOLDERS_DIR).as_path()));
    assert!(first_folder.is_dir());

    // A hidden folder that went missing is made again on the next message.
    // Wait for the first reply to finish: removing the folder mid-reply stops it.
    app.wait_until("first saved reply", |a| saved_replies(&a.paths().user_data, &first_id) == 1);
    std::fs::remove_dir_all(&first_folder).expect("remove first hidden folder");
    assert!(!first_folder.exists());
    app.send("And a packing list");
    app.wait_until("second saved reply", |a| saved_replies(&a.paths().user_data, &first_id) == 2);
    assert!(first_folder.is_dir());

    // A new chat from the Chats group gets a folder of its own, and the access chosen before
    // sending applies to it alone. A No workspace chat has no Workspace settings, so its
    // approvals chip always shows and offers Chat only.
    let chats_group_center = sidebar_chats_group_buttons(&app)[0].center();
    app.h.rt.pointer_move(chats_group_center.0, chats_group_center.1);
    app.pump();
    app.click_button("New chat without a workspace");
    app.click_starting("button", "Approvals: ");
    app.wait_until("Approvals radiogroup", |a| a.role("radiogroup", "Approvals").is_some());
    let group = app.role("radiogroup", "Approvals").expect("Approvals radiogroup");
    let chat_only = app
        .within(&group.info.path, "radio")
        .into_iter()
        .find(|n| n.name() == Some("Approvals: Chat only"))
        .expect("Approvals: Chat only option");
    app.h.click_node(&chat_only);
    app.pump();
    app.wait_until("Chat only approvals chip", |a| a.starting_with("button", "Approvals: Chat only.").is_some());

    app.send("Draft a soup recipe");
    app.wait_until("second regular chat", |a| {
        regular_chats(&a.paths().user_data).len() == 2 && chat_title_menu_visible(a)
    });
    let second = regular_chats(&user_data)
        .into_iter()
        .find(|c| c.get("id").and_then(Value::as_str) != Some(first_id.as_str()))
        .expect("second chat");
    let second_id = str_field(&second, "id").to_owned();
    app.wait_until("second saved reply", |a| saved_replies(&a.paths().user_data, &second_id) == 1);
    let second_home_id = str_field(&second, "workspaceId").to_owned();
    let second_home = find_workspace(&user_data, &second_home_id).expect("second home workspace");
    assert_eq!(second_home.get("noWorkspace").and_then(Value::as_bool), Some(true));
    let second_folder = PathBuf::from(str_field(&second_home, "folderPath"));
    assert_eq!(second_folder.parent(), Some(user_data.join(CHAT_FOLDERS_DIR).as_path()));
    assert!(second_folder.is_dir());
    assert_ne!(second_folder, first_folder);
    assert_eq!(second_home.get("permission").and_then(Value::as_str), Some("none"));
    assert_eq!(
        find_workspace(&user_data, str_field(&first_home, "id")).and_then(|w| w.get("permission").cloned()),
        Some(Value::from("ask"))
    );

    // One Chats group lists both, and the hidden folders never show as workspace rows.
    assert_eq!(sidebar_chats_group_buttons(&app).len(), 1);
    let sidebar = app.h.by_key("sidebar").expect("sidebar");
    let no_workspace_sidebar_buttons = app
        .within(&sidebar.info.path, "button")
        .into_iter()
        .filter(|n| n.name().is_some_and(|name| name.contains("No workspace")))
        .count();
    assert_eq!(no_workspace_sidebar_buttons, 0);

    // A new chat opened from the soup chat starts in its hidden workspace.
    let second_row_key = aiden_shell::sidebar::chat_key(&second_id);
    assert_eq!(app.state().open_chat_id(), Some(second_id.as_str()));
    assert!(app.h.by_key(&second_row_key).is_some());
    app.click_button("New Agent");
    app.wait_until("What's on your mind heading", |a| a.has_text("What’s on your mind?"));
    assert_eq!(app.state().composer_snap.active_workspace_id.as_deref(), Some(second_home_id.as_str()));

    // Deleting a chat releases its folder; the other chat keeps its own.
    app.h.focus(&second_row_key);
    app.pump();
    press_shift_f10(&mut app);
    app.click_role("menuitem", "Delete");
    app.wait_until("Delete alertdialog", |a| a.role("alertdialog", "Delete this chat?").is_some());
    let dialog = app.role("alertdialog", "Delete this chat?").expect("Delete alertdialog");
    let confirm_delete = app
        .within(&dialog.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Delete"))
        .expect("Delete button inside alertdialog");
    app.h.click_node(&confirm_delete);
    app.pump();
    app.wait_until("second hidden workspace and folder removed", |a| {
        find_workspace(&a.paths().user_data, &second_home_id).is_none() && !second_folder.exists()
    });
    assert!(first_folder.is_dir());

    // The open new chat stays in the Chats group and sends from a folder that still exists.
    assert_eq!(workspace_chip_text(&app), "No workspace");
    app.send("Suggest a book");
    app.wait_until("third regular chat", |a| {
        let chats = regular_chats(&a.paths().user_data);
        chats.len() == 2
            && chats.iter().any(|c| c.get("id").and_then(Value::as_str) != Some(first_id.as_str()))
            && chat_title_menu_visible(a)
    });
    let third = regular_chats(&user_data)
        .into_iter()
        .find(|c| c.get("id").and_then(Value::as_str) != Some(first_id.as_str()))
        .expect("third chat");
    let third_id = str_field(&third, "id").to_owned();
    app.wait_until("third saved reply", |a| saved_replies(&a.paths().user_data, &third_id) == 1);
    let third_home = find_workspace(&user_data, str_field(&third, "workspaceId")).expect("third home workspace");
    assert_eq!(third_home.get("noWorkspace").and_then(Value::as_bool), Some(true));
    let third_folder = PathBuf::from(str_field(&third_home, "folderPath"));
    assert_eq!(third_folder.parent(), Some(user_data.join(CHAT_FOLDERS_DIR).as_path()));
    assert_ne!(third_folder, first_folder);
    assert!(third_folder.is_dir());
}

/// ts: a selected skill reaches the first turn after allocating a fresh private folder
#[test]
fn a_selected_skill_reaches_the_first_turn_after_allocating_a_fresh_private_folder() {
    let mut app = launched();
    let user_data = app.paths().user_data.clone();
    app.h.update(|s, _| {
        aiden_desktop::turns::skills::save_skill(
            s,
            &aiden_json::json!({
                "id": "private-handoff-fixture",
                "name": "Private handoff fixture",
                "description": "A skill selected before its private folder exists.",
                "instructions": "PRIVATE_HANDOFF_INSTRUCTION: Apply the chosen review checklist.",
                "enabled": true,
            }),
        )
        .expect("skills:save succeeds");
        s.sync();
    });
    let mut app = app.relaunch();

    app.send("Populate the original private home");
    app.wait_until("first regular chat", |a| {
        regular_chats(&a.paths().user_data).len() == 1 && chat_title_menu_visible(a)
    });
    let source = regular_chats(&user_data).into_iter().next().expect("source chat");
    let source_id = str_field(&source, "id").to_owned();
    let source_ws_id = str_field(&source, "workspaceId").to_owned();
    app.wait_until("source saved reply", |a| saved_replies(&a.paths().user_data, &source_id) == 1);

    app.click_button("New Agent");
    app.wait_until("composer visible", |a| a.h.by_key(aiden_desktop::view::COMPOSER_INPUT_KEY).is_some());
    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "$");
    app.wait_until("Skills listbox", |a| a.role("listbox", "Skills").is_some());
    let listbox = app.role("listbox", "Skills").expect("Skills listbox");
    let option = app
        .within(&listbox.info.path, "option")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.contains("Private handoff fixture")))
        .expect("Private handoff fixture option");
    app.h.click_node(&option);
    app.pump();

    let prompt = "Apply my selected checklist in the new private chat";
    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, prompt);
    app.h.rt.key(rune::KeyEvent { key: rune::Key::Enter, mods: rune::Mods::default() });
    app.pump();

    app.wait_until("second regular chat", |a| regular_chats(&a.paths().user_data).len() == 2);
    let target = regular_chats(&user_data)
        .into_iter()
        .find(|c| c.get("id").and_then(Value::as_str) != Some(source_id.as_str()))
        .expect("target chat");
    let target_id = str_field(&target, "id").to_owned();
    let target_ws_id = str_field(&target, "workspaceId").to_owned();
    assert_ne!(target_ws_id, source_ws_id);
    app.wait_until("target saved reply", |a| saved_replies(&a.paths().user_data, &target_id) == 1);

    assert!(
        app.provider.requests().iter().any(|req| {
            let body = aiden_json::to_string(&req.body);
            body.contains(prompt) && body.contains("PRIVATE_HANDOFF_INSTRUCTION")
        }),
        "provider request for the new private chat must include both the prompt and the selected skill instruction"
    );
}

/// ts: an older install's folderless default workspace becomes the home of its chats on the next start
#[test]
fn an_older_installs_folderless_default_workspace_becomes_the_home_of_its_chats_on_the_next_start() {
    let mut app = launched();
    let user_data = app.paths().user_data.clone();
    app.send("Remember this chat");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("saved default chat", |a| {
        regular_chats(&a.paths().user_data).len() == 1 && chat_title_menu_visible(a)
    });
    let [chat]: [Value; 1] = regular_chats(&user_data).try_into().expect("one regular chat");
    assert_eq!(chat.get("workspaceId").and_then(Value::as_str), Some("default"));

    // Rewind the default workspace to how every install had it before this change.
    let config_path = user_data.join("config.json");
    let mut config = read_json(&config_path);
    if let Some(list) = config.as_object_mut().and_then(|o| o.get_mut("workspaces")).and_then(Value::as_array_mut) {
        for workspace in list {
            if workspace.get("id").and_then(Value::as_str) == Some("default")
                && let Some(obj) = workspace.as_object_mut()
            {
                obj.insert("name", Value::from("Workspace"));
                obj.remove("folderPath");
                obj.remove("noWorkspace");
            }
        }
    }
    aiden_fs::write_json_atomic(&config_path, &config, aiden_fs::WriteJson::default())
        .expect("rewind config.json default workspace");

    let mut app = app.relaunch();
    app.wait_until("migrated default noWorkspace", |a| {
        find_workspace(&a.paths().user_data, "default").and_then(|w| w.get("noWorkspace").and_then(Value::as_bool))
            == Some(true)
    });
    let home = find_workspace(&user_data, "default").expect("default workspace");
    let home_folder = PathBuf::from(str_field(&home, "folderPath"));
    assert_eq!(home_folder.parent(), Some(user_data.join(CHAT_FOLDERS_DIR).as_path()));
    assert!(home_folder.is_dir());
    let live_default = app.state().workspaces.iter().find(|w| w.id == "default").expect("loaded default workspace");
    assert!(live_default.no_workspace);
    assert_eq!(live_default.folder_path.as_deref(), Some(str_field(&home, "folderPath")));
    let workspace_ids: Vec<String> =
        regular_chats(&user_data).into_iter().map(|entry| str_field(&entry, "workspaceId").to_owned()).collect();
    assert_eq!(workspace_ids, vec!["default".to_owned()]);
    assert!(!sidebar_chats_group_buttons(&app).is_empty());
}
