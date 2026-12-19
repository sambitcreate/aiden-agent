//! port-of: renderer/components/keyboard-shortcuts-dialog.test.tsx

use aiden_desktop::menu;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options};
use aiden_keymap::overrides::KeybindingMutation;
use aiden_keymap::{CommandCapability, CommandId, KeyboardPlatform, shortcut_sheet};
use aiden_shell_core::route::Route;

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Shortcuts Dialog"));
    app.finish_lm_studio_onboarding();
    app
}

fn dialog_texts(app: &AppHarness, dialog_key: &str) -> Vec<String> {
    let Some(node) = app.h.by_key(dialog_key) else {
        return Vec::new();
    };
    let prefix = format!("{}/", node.info.path);
    app.h.elements().into_iter().filter(|e| e.path.starts_with(&prefix)).filter_map(|e| e.text).collect()
}

/// ts: ⌘/ lists every key as set in Settings, with the built-in ones, and search narrows it
#[test]
fn cmd_slash_lists_every_key_as_set_in_settings_with_the_built_in_ones_and_search_narrows_it() {
    let mut app = launched();
    // Override a command shortcut in Settings (Command+Shift+G). TS rebinds Find in chat, whose
    // surface is a later row (chat-find-bar.test.tsx), so the v0.2 port rebinds Search chats.
    app.h.update(|s, _| {
        menu::save_keybinding_override(
            s,
            KeybindingMutation::Bind {
                command_id: CommandId::ChatSearch,
                binding: "Command+Shift+G".to_owned(),
                replace: true,
            },
        )
        .expect("override shortcut");
    });
    app.h.settle();

    // Open via the real ⌘/ shortcut.
    app.press("mod+/");
    app.wait_until("Keyboard shortcuts dialog open", |a| a.role("dialog", "Keyboard shortcuts").is_some());

    let row = app.h.by_key("shortcut-row-chat.search").expect("Search chats row");
    let row_prefix = format!("{}/", row.info.path);
    let row_text: String = app
        .h
        .elements()
        .into_iter()
        .filter(|e| e.path.starts_with(&row_prefix))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        row_text.contains("⇧G") || row_text.contains("Shift+G"),
        "expected custom shortcut in row, got: {row_text}"
    );

    let all_texts = dialog_texts(&app, "shortcuts-dialog");
    assert!(all_texts.iter().any(|t| t == "Next / previous area"), "a built-in key");
    assert!(app.role("heading", "In a chat").is_some());

    // Search input is focused and narrows the list.
    assert!(app.h.focused().as_deref().is_some_and(|k| k.ends_with("shortcuts-dialog-search-input")), "ready to type");
    app.fill("shortcuts-dialog-search-input", "F6");
    app.h.settle();
    let list_node = app.h.by_key("shortcuts-dialog-list").expect("dialog list");
    let items = app.within(&list_node.info.path, "listitem");
    let item_labels: Vec<String> = items.into_iter().map(|n| n.name().unwrap_or_default().to_owned()).collect();
    assert_eq!(item_labels, vec!["Next / previous area"]);

    app.fill("shortcuts-dialog-search-input", "nothing like this");
    app.h.settle();
    let status = app.role("status", "No keys match “nothing like this”.");
    assert!(status.is_some(), "expected empty status message");
}

/// ts: Esc closes the list and gives focus back to the message box
#[test]
fn esc_closes_the_list_and_gives_focus_back_to_the_message_box() {
    let mut app = launched();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.h.settle();

    app.press("mod+/");
    app.wait_until("Keyboard shortcuts dialog open", |a| a.role("dialog", "Keyboard shortcuts").is_some());

    app.press("Escape");
    app.wait_until("Keyboard shortcuts dialog closed", |a| a.role("dialog", "Keyboard shortcuts").is_none());
    assert!(
        app.h.focused().as_deref().is_some_and(|k| k.ends_with(COMPOSER_INPUT_KEY)),
        "focus returned to message box, was: {:?}",
        app.h.focused()
    );
}

/// ts: Change keys… goes to Settings → Keyboard shortcuts
#[test]
fn change_keys_goes_to_settings_keyboard_shortcuts() {
    let mut app = launched();
    assert_eq!(app.state().history.len(), 1);

    app.press("mod+/");
    app.wait_until("Keyboard shortcuts dialog open", |a| a.role("dialog", "Keyboard shortcuts").is_some());
    app.click_role("button", "Change keys…");
    app.h.settle();

    assert_eq!(*app.state().route(), Route::Settings { section: Some("shortcut".to_owned()) });
    assert!(app.role("dialog", "Keyboard shortcuts").is_none());
    assert_eq!(app.state().history.len(), 2, "Settings opens as a new entry over the app");
}

/// ts: Change keys… from inside Settings keeps Settings one history entry
#[test]
fn change_keys_from_inside_settings_keeps_settings_one_history_entry() {
    let mut app = launched();
    app.h.update(|s, _| {
        s.navigate(Route::Settings { section: Some("appearance".to_owned()) });
    });
    app.h.settle();
    assert_eq!(app.state().history.len(), 2);

    app.press("mod+/");
    app.wait_until("Keyboard shortcuts dialog open", |a| a.role("dialog", "Keyboard shortcuts").is_some());
    app.click_role("button", "Change keys…");
    app.h.settle();

    assert_eq!(*app.state().route(), Route::Settings { section: Some("shortcut".to_owned()) });
    assert_eq!(app.state().history.len(), 2, "the Settings entry was replaced, not stacked");

    // Back leaves Settings back to the app.
    app.h.update(|s, _| {
        s.traverse_history(-1);
    });
    app.h.settle();
    assert!(!matches!(app.state().route(), Route::Settings { .. }));
}

/// ts: Settings lists the built-in keys below the ones you can change, and its search finds them
#[test]
fn settings_lists_the_built_in_keys_below_the_ones_you_can_change_and_its_search_finds_them() {
    let mut app = launched();
    app.h.update(|s, _| {
        s.navigate(Route::Settings { section: Some("shortcut".to_owned()) });
    });
    app.h.settle();

    assert!(app.role("heading", "Built-in keys").is_some());
    let group_texts = dialog_texts(&app, "shortcuts-built-in");
    assert!(group_texts.iter().any(|t| t == "Allow once"));
    assert!(group_texts.iter().any(|t| t == "Next / previous area"));
    assert!(group_texts.iter().any(|t| t.contains("lists every key at once")), "points to the ⌘/ list");

    app.fill("shortcuts-search-input", "approval");
    app.h.settle();
    let filtered_texts = dialog_texts(&app, "shortcuts-built-in");
    assert!(filtered_texts.iter().any(|t| t == "Allow once"));
    assert!(!filtered_texts.iter().any(|t| t == "Next / previous area"));
}

/// ts: Settings offers the design mode shortcut only while design mode is on
#[test]
fn settings_offers_the_design_mode_shortcut_only_while_design_mode_is_on() {
    for (flag, design_mode) in [("0", false), ("1", true)] {
        let options = Options::default().with_workspace("Shortcuts Dialog").with_env("AIDEN_DESIGN_MODE", flag);
        let mut app = AppHarness::launch(options);
        app.finish_lm_studio_onboarding();
        app.h.update(|s, _| {
            s.navigate(Route::Settings { section: Some("shortcut".to_owned()) });
        });
        app.h.settle();
        assert!(app.role("heading", "Built-in keys").is_some());
        let page_texts = dialog_texts(&app, "shortcuts-page");
        assert_eq!(page_texts.iter().any(|t| t == "Toggle design mode"), design_mode, "design mode: {design_mode}");
    }

    // With designMode capability enabled, shortcut_sheet includes Toggle design mode.
    let app = launched();
    let on = shortcut_sheet(
        app.state().bindings(),
        |cap| cap == CommandCapability::DesignMode,
        KeyboardPlatform::Darwin,
        "",
    );
    assert!(on.iter().flat_map(|s| &s.rows).any(|r| r.title == "Toggle design mode"));
}

/// The menu model's item for `id`, depth first.
fn menu_item(nodes: &[aiden_keymap::menu::MenuNode], id: CommandId) -> Option<aiden_keymap::menu::MenuNode> {
    nodes.iter().find_map(|node| {
        if node.command.is_some_and(|(command, _)| command == id) {
            return Some(node.clone());
        }
        node.submenu.as_deref().and_then(|items| menu_item(items, id))
    })
}

fn menu_enabled(app: &AppHarness, id: CommandId) -> Option<bool> {
    menu_item(&menu::template(app.state()), id).map(|node| node.enabled.unwrap_or(true))
}

/// ts: the menu bar learns which commands can run now, and its items run them
#[test]
fn the_menu_bar_learns_which_commands_can_run_now_and_its_items_run_them() {
    let mut app = launched();
    // The v0.2 menu carries the palette and the shortcut list.
    assert_eq!(menu_enabled(&app, CommandId::ShortcutsShow), Some(true));
    assert_eq!(menu_enabled(&app, CommandId::CommandPaletteToggle), Some(true));
    // No chat is open, so Rename… is greyed out.
    assert_eq!(menu_enabled(&app, CommandId::ChatRename), Some(false), "greyed out while no chat can run it");

    // Open a saved chat: the menu learns Rename… can run.
    let ws_id = app.state().workspaces.first().map(|w| w.id.clone()).unwrap();
    let chats_dir = app.paths().user_data.join("chats");
    std::fs::create_dir_all(&chats_dir).unwrap();
    let chat = serde_json::json!({
        "id": "menu-chat", "workspaceId": ws_id, "title": "Menu chat", "createdAt": 1.0, "updatedAt": 1.0,
        "messages": [{ "id": "menu-chat-m1", "role": "user", "content": "Menu chat", "createdAt": 1.0 }]
    });
    std::fs::write(chats_dir.join("menu-chat.json"), chat.to_string()).unwrap();
    app.h.update(|s, tx| {
        s.reload_chats();
        s.sync();
        aiden_shell::host::SidebarHost::open_chat(s, "menu-chat", tx);
    });
    app.pump();
    assert_eq!(menu_enabled(&app, CommandId::ChatRename), Some(true));

    // Leave the chat (a new draft): greyed out again; back in the chat: enabled again.
    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    assert_eq!(menu_enabled(&app, CommandId::ChatRename), Some(false), "greyed out once no chat can run it");
    app.h.update(|s, tx| aiden_shell::host::SidebarHost::open_chat(s, "menu-chat", tx));
    app.pump();
    assert_eq!(menu_enabled(&app, CommandId::ChatRename), Some(true));

    // A click on the menu item runs it.
    app.h.update(|s, tx| {
        assert!(menu::deliver(s, CommandId::ChatRename, tx));
    });
    app.wait_until("Rename dialog", |a| a.role("dialog", "Rename chat").is_some());
    app.press("Escape");
    app.h.update(|s, tx| {
        assert!(menu::deliver(s, CommandId::ShortcutsShow, tx));
    });
    app.wait_until("menu item opens Keyboard shortcuts dialog", |a| a.role("dialog", "Keyboard shortcuts").is_some());
}
