//! rust-only (native menu and window-state writes): the acceptance tests for the desktop-shell
//! package's menu and `main-window-state.json` steps, over the in-process [`AppHarness`].
//!
//! The menu model is `main/services/application-menu-core.ts` (`aiden-keymap`'s port); the window
//! state follows `main-window-state(-core).ts`.

use std::path::Path;

use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_desktop::{menu, window_state};
use aiden_e2e::{AppHarness, Options};
use aiden_keymap::CommandId;
use aiden_keymap::menu::{CommandItemMode, MenuAction, MenuNode, MenuRole};
use aiden_keymap::overrides::KeybindingMutation;
use aiden_shell_core::route::Route;

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

/// Every command in the model, depth first.
fn commands(items: &[MenuNode], out: &mut Vec<(CommandId, CommandItemMode)>) {
    for item in items {
        if let Some(command) = item.command {
            out.push(command);
        }
        if let Some(submenu) = &item.submenu {
            commands(submenu, out);
        }
    }
}

fn submenu<'a>(items: &'a [MenuNode], name: &str) -> &'a [MenuNode] {
    MenuNode::find(items, name)
        .and_then(|node| node.submenu.as_deref())
        .unwrap_or_else(|| panic!("the model has a {name} menu: {items:?}"))
}

fn item<'a>(items: &'a [MenuNode], name: &str) -> &'a MenuNode {
    MenuNode::find(items, name).unwrap_or_else(|| panic!("the model has a {name} item: {items:?}"))
}

#[test]
fn e2e_the_menu_model_has_every_item_with_the_effective_key_equivalents() {
    let app = launched();
    let model = menu::template(app.state());
    assert!(!model.is_empty());

    // File: New Chat is a registered command item with its chord as the key equivalent.
    let file = submenu(&model, "File");
    let new_chat = item(file, "New Chat");
    assert_eq!(new_chat.command, Some((CommandId::ChatNew, CommandItemMode::Registered)));
    assert_eq!(new_chat.accelerator.as_deref(), Some("Command+N"));
    assert_eq!(item(file, "New Chat in…").accelerator.as_deref(), Some("Command+Shift+N"));
    assert_eq!(item(file, "Open Workspace in Preferred Editor").accelerator.as_deref(), Some("Command+O"));

    // View (application-menu-core.ts:121-161).
    let view = submenu(&model, "View");
    assert!(MenuNode::find(view, "Toggle Terminal").is_some());
    assert!(MenuNode::find(view, "Toggle Environment").is_some());
    assert!(MenuNode::find(view, "Toggle Sidebar").is_some());
    assert!(MenuNode::find(view, "Reload").is_some());
    for (name, id) in [
        ("Focus Sidebar", CommandId::FocusSidebar),
        ("Focus Conversation", CommandId::FocusChat),
        ("Focus Side Panel", CommandId::FocusPanel),
    ] {
        assert_eq!(item(view, name).command, Some((id, CommandItemMode::Shown)));
    }
    for role in [MenuRole::ResetZoom, MenuRole::ZoomIn, MenuRole::ZoomOut] {
        assert!(view.iter().any(|node| node.role == Some(role)), "{role:?} in {view:?}");
    }

    // Go and Chat (application-menu-core.ts:162-203).
    let go = submenu(&model, "Go");
    assert!(MenuNode::find(go, "Back").is_some());
    assert!(MenuNode::find(go, "Scheduled").is_some());
    assert_eq!(item(go, "Bots").command, Some((CommandId::BotsOpen, CommandItemMode::Shown)));
    assert_eq!(item(go, "Open a Bot…").command, Some((CommandId::BotsSearch, CommandItemMode::Shown)));
    assert_eq!(item(go, "Profile").command, Some((CommandId::ProfileOpen, CommandItemMode::Shown)));
    let chat = submenu(&model, "Chat");
    assert!(MenuNode::find(chat, "Find in Chat").is_some());
    assert!(MenuNode::find(chat, "Rename…").is_some());
    assert!(MenuNode::find(chat, "Duplicate").is_some());
    assert!(MenuNode::find(chat, "Fork…").is_some());
    assert!(MenuNode::find(chat, "Export").is_some());
    assert!(MenuNode::find(chat, "Copy Last Reply").is_some());
    assert!(MenuNode::find(chat, "Delete…").is_some());
    // They act on an open chat, and there is none yet.
    for name in ["Compact", "Chat Details"] {
        assert_eq!(item(chat, name).enabled, Some(false), "{name}");
    }

    let mut all = Vec::new();
    commands(&model, &mut all);
    assert!(all.contains(&(CommandId::CommandPaletteToggle, CommandItemMode::Registered)), "{all:?}");
    assert!(all.iter().any(|(id, _)| *id == CommandId::ChatSearch), "{all:?}");
    assert!(all.iter().any(|(id, _)| *id == CommandId::TerminalToggle), "{all:?}");
    assert!(all.iter().any(|(id, _)| *id == CommandId::ChatFind), "{all:?}");
    assert!(all.iter().any(|(id, _)| *id == CommandId::ChatDuplicate), "{all:?}");
    assert!(all.iter().any(|(id, _)| *id == CommandId::ChatFork), "{all:?}");
    assert!(all.iter().any(|(id, _)| *id == CommandId::ChatExport), "{all:?}");
    assert!(all.iter().any(|(id, _)| *id == CommandId::ChatCopyLatest), "{all:?}");

    // The macOS app menu asks for an update by hand (application-menu-core.ts:93-96).
    let app_menu = MenuNode::find(&model, menu::APP_NAME).and_then(|node| node.submenu.as_deref());
    assert_eq!(app_menu.is_some(), app.state().env.platform == aiden_core::Platform::MacOs);
    if let Some(app_menu) = app_menu {
        assert_eq!(item(app_menu, "Check for Updates…").action, Some(MenuAction::CheckForUpdates));
    }

    // Shown items keep their key without owning it (`registerAccelerator: false`).
    let sidebar = item(view, "Toggle Sidebar");
    assert_eq!(sidebar.register_accelerator, Some(false));
    assert_eq!(sidebar.command, Some((CommandId::SidebarToggle, CommandItemMode::Shown)));

    // The Rune item list builds from the same model (the host validates ids at `set_menu`).
    assert!(!menu::native_items(app.state()).is_empty());

    // An override is the item's key equivalent: `applicationMenuTemplate` reads the same map.
    let mut app = app;
    app.h.update(|s, _| {
        menu::save_keybinding_override(s, KeybindingMutation::bind(CommandId::ChatNew, "Command+Shift+J"))
            .expect("the override saves");
    });
    let model = menu::template(app.state());
    assert_eq!(item(submenu(&model, "File"), "New Chat").accelerator.as_deref(), Some("Command+Shift+J"));
}

#[test]
fn e2e_cmd_n_and_cmd_comma_fire_while_the_composer_has_focus() {
    let mut app = launched();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("a draft the field owns");

    // Cmd+, opens Settings even though the composer has focus (the menu key equivalent wins).
    app.press("mod+,");
    assert_eq!(app.state().route(), &Route::Settings { section: None }, "Cmd+, opens Settings while typing");

    // Cmd+N starts a new chat (a new draft) while the composer has focus.
    app.h.update(|s, _| s.navigate(Route::Home));
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("another draft");
    let before = app.state().draft_id.clone();
    app.press("mod+n");
    assert_ne!(app.state().draft_id, before, "Cmd+N starts a new draft while typing");
    assert!(app.state().composer.edit.text.is_empty(), "the new draft starts empty");
    assert_eq!(app.state().route(), &Route::Home);
}

#[test]
fn e2e_the_linux_menu_popup_lists_the_model_and_dispatches_a_pick() {
    let mut app = launched();
    let popup = menu::popup_menu(app.state());
    let file = popup
        .entries()
        .iter()
        .find_map(|entry| match entry {
            rune::PopupEntry::Submenu { title, menu, .. } if title == "File" => Some(menu),
            _ => None,
        })
        .expect("the popup has a File menu");
    let new_chat = file.find("chat.new").expect("New Chat is in File");
    assert!(new_chat.is_enabled());
    assert!(new_chat.key_equivalent_shortcut().is_some(), "New Chat shows its chord");

    // A pick runs the same command dispatch as a native item.
    app.h.update(|s, _| s.navigate(Route::Settings { section: None }));
    app.h.update(|s, tx| {
        assert!(menu::popup_pick(s, "chat.new", tx));
    });
    assert_eq!(app.state().route(), &Route::Home);

    // Zoom In, Zoom Out and Actual Size act on the window.
    let actual = app.state().zoom_factor();
    for (pick, larger) in [("role:zoom-in", true), ("role:reset-zoom", false)] {
        app.h.update(|s, tx| assert!(menu::popup_pick(s, pick, tx), "{pick}"));
        assert_eq!(app.state().zoom_factor() > actual, larger, "{pick}");
    }
}

/// Off macOS Electron fills in Edit and Window, and Help has About (`application-menu-core.ts:191-201`).
#[test]
fn e2e_the_linux_menu_popup_has_edit_window_and_about() {
    let mut app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::Linux));
    app.finish_lm_studio_onboarding();
    let menu = menu::popup_menu(app.state());
    let labels = |title: &str| -> Vec<String> {
        let items = menu
            .entries()
            .iter()
            .find_map(|entry| match entry {
                rune::PopupEntry::Submenu { title: found, menu, .. } if found == title => Some(menu),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no {title} menu"));
        items
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                rune::PopupEntry::Item(item) => Some(item.title().to_owned()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(labels("Edit"), ["Undo", "Redo", "Cut", "Copy", "Paste", "Delete", "Select All"]);
    assert_eq!(labels("Window"), ["Minimize", "Close"]);

    // Edit works on the field that had the keyboard when the menu opened.
    app.h.rt.set_in_window_popup_menus(true);
    app.h.rt.set_on_popup_menu(Some(aiden_desktop::on_popup_menu));
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("buy lemons");
    let edit = |app: &mut AppHarness, item: &str| {
        app.h.update(|s, tx| menu::open_popup(s, (12.0, 52.0), tx));
        app.pump();
        app.click_role("menuitem", "Edit");
        app.wait_until(item, |a| a.role("menuitem", item).is_some());
        app.click_role("menuitem", item);
        app.pump();
        app.state().composer.edit.text.clone()
    };
    edit(&mut app, "Select All");
    assert_eq!(edit(&mut app, "Cut"), "");
    assert_eq!(edit(&mut app, "Undo"), "buy lemons");
    assert_eq!(edit(&mut app, "Redo"), "");

    assert!(labels("Help").contains(&"About Aiden".to_owned()));
    app.h.update(|s, tx| assert!(menu::popup_pick(s, "role:about", tx)));
    app.wait_until("the version", |a| a.has_state("tab", "About", "selected"));
}

/// The menu bar is built again when another page or chat changes what can run, and only then.
#[test]
fn e2e_the_menu_bar_follows_what_can_run() {
    let mut app = launched();
    app.advance_clock(1_000);
    assert!(!app.state().menu.shown_commands.contains(&CommandId::ChatRename));
    app.send("Start the conversation");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.advance_clock(1_000);
    assert!(app.state().menu.shown_commands.contains(&CommandId::ChatRename));

    let built = app.state().menu.rebuilds;
    app.advance_clock(1_000);
    assert_eq!(app.state().menu.rebuilds, built, "nothing changed");
    app.h.update(|s, _| s.navigate(Route::Settings { section: None }));
    app.advance_clock(1_000);
    assert_eq!(app.state().menu.rebuilds, built + 1);
    assert!(!app.state().menu.shown_commands.contains(&CommandId::ChatRename));
}

/// Another page is in the menu bar at once, however many frames are drawn just then.
#[test]
fn e2e_another_page_is_in_the_menu_bar_at_once() {
    let mut app = launched();
    app.send("Start the conversation");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.advance_clock(1_000);
    assert!(app.state().menu.shown_commands.contains(&CommandId::ChatRename));
    app.h.update(|s, _| s.navigate(Route::Settings { section: None }));
    app.pump();
    assert!(!app.state().menu.shown_commands.contains(&CommandId::ChatRename));
}

/// The menu shows what can be done now, as main's does after each `app:setMenuCommands`.
#[test]
fn e2e_the_menu_offers_a_chats_commands_while_one_is_open() {
    let mut app = launched();
    let enabled = |app: &AppHarness, name: &str| {
        let model = menu::template(app.state());
        item(submenu(&model, "Chat"), name).enabled != Some(false)
    };
    assert!(!enabled(&app, "Compact") && !enabled(&app, "Chat Details"));
    app.send("Start the conversation");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    assert!(enabled(&app, "Compact") && enabled(&app, "Chat Details"));
    app.h.update(|s, _| s.navigate(Route::Settings { section: None }));
    assert!(!enabled(&app, "Compact") && !enabled(&app, "Change Folder Access"));
}

#[test]
fn e2e_main_window_state_saves_the_size_and_maximized_state_with_the_ts_bytes() {
    let mut app = launched();
    let path = app.paths().user_data.join("main-window-state.json");
    assert!(!path.exists(), "a launch whose size never changes writes nothing until close");

    app.resize((1_100.0, 700.0));
    app.advance_clock(window_state::SAVE_DEBOUNCE_MS as u64 + 100);
    assert_eq!(
        text(&path),
        "{\n  \"version\": 1,\n  \"bounds\": {\n    \"x\": 0,\n    \"y\": 0,\n    \"width\": 1100,\n    \"height\": 700\n  },\n  \"maximized\": false,\n  \"fullScreen\": false\n}\n",
        "the TS `JSON.stringify(state, null, 2)` + newline"
    );

    // Maximizing writes the flag and keeps the normal bounds (TS `getNormalBounds()`), not the
    // zoomed frame the window now has.
    app.h.rt.set_maximized(true);
    app.resize((1_728.0, 1_080.0));
    app.pump();
    app.pump();
    app.advance_clock(window_state::SAVE_DEBOUNCE_MS as u64 + 100);
    let saved = aiden_e2e::read_json(&path);
    assert_eq!(saved.get("maximized").and_then(aiden_json::Value::as_bool), Some(true));
    assert_eq!(saved.get("bounds").and_then(|b| b.get("width")).and_then(aiden_json::Value::as_f64), Some(1_100.0));
    assert_eq!(saved.get("bounds").and_then(|b| b.get("height")).and_then(aiden_json::Value::as_f64), Some(700.0));

    // A drag is debounced: several frames at different sizes write once, at the last size.
    app.h.rt.set_maximized(false);
    app.resize((1_100.0, 700.0));
    app.pump();
    app.pump();
    app.advance_clock(window_state::SAVE_DEBOUNCE_MS as u64 + 100);
    let writes = app.state().window_state.writes();
    app.resize((1_000.0, 650.0));
    app.resize((950.0, 620.0));
    app.advance_clock(window_state::SAVE_DEBOUNCE_MS as u64 + 100);
    assert_eq!(app.state().window_state.writes(), writes + 1, "one write for the drag");
    assert_eq!(
        aiden_e2e::read_json(&path).get("bounds").and_then(|b| b.get("width")).and_then(aiden_json::Value::as_f64),
        Some(950.0)
    );

    // Close writes the current state at once.
    app.h.update(window_state::close);
    assert_eq!(app.state().window_state.writes(), writes + 2);
}

#[test]
fn e2e_a_restored_position_is_kept_when_only_the_size_was_observed() {
    let app = launched();
    let path = app.paths().user_data.join("main-window-state.json");
    std::fs::write(
        &path,
        "{\n  \"version\": 1,\n  \"bounds\": {\n    \"x\": 300,\n    \"y\": 120,\n    \"width\": 1280,\n    \"height\": 800\n  },\n  \"maximized\": true,\n  \"fullScreen\": false\n}\n",
    )
    .expect("seed the saved state");
    let mut app = app.relaunch();
    app.resize((1_000.0, 640.0));
    app.advance_clock(window_state::SAVE_DEBOUNCE_MS as u64 + 100);
    app.h.update(window_state::close);
    let saved = aiden_e2e::read_json(&path);
    let bounds = saved.get("bounds").expect("bounds");
    assert_eq!(bounds.get("x").and_then(aiden_json::Value::as_f64), Some(300.0), "the stored x is kept");
    assert_eq!(bounds.get("y").and_then(aiden_json::Value::as_f64), Some(120.0), "the stored y is kept");
    assert_eq!(bounds.get("width").and_then(aiden_json::Value::as_f64), Some(1_000.0));
    assert_eq!(bounds.get("height").and_then(aiden_json::Value::as_f64), Some(640.0));
    assert_eq!(saved.get("maximized").and_then(aiden_json::Value::as_bool), Some(false));
}

#[test]
fn e2e_keybinding_overrides_persist_through_the_shortcut_transaction() {
    let mut app = launched();
    let settings_path = app.paths().user_data.join("settings.json");
    app.h.update(|s, _| {
        menu::save_keybinding_override(s, KeybindingMutation::bind(CommandId::SidebarToggle, "Command+Shift+J"))
            .expect("the transaction persists");
    });
    let settings = aiden_e2e::read_json(&settings_path);
    let commands = settings
        .get("settings")
        .and_then(|s| s.get("keybindings"))
        .and_then(|k| k.get("commands"))
        .and_then(aiden_json::Value::as_object)
        .expect("settings.json carries the canonical document");
    assert_eq!(
        commands.get("sidebar.toggle").and_then(|c| c.get("binding")).and_then(aiden_json::Value::as_str),
        Some("Command+Shift+J")
    );
    assert_eq!(app.state().bindings().get(CommandId::SidebarToggle), Some("Command+Shift+J"));
    assert!(app.state().binding_overridden(CommandId::SidebarToggle));

    // A reset removes the override so the catalog default applies again.
    app.h.update(|s, _| {
        menu::save_keybinding_override(s, KeybindingMutation::Reset { command_id: CommandId::SidebarToggle })
            .expect("reset persists");
    });
    assert_eq!(app.state().bindings().get(CommandId::SidebarToggle), Some("Command+B"));
    assert!(!app.state().binding_overridden(CommandId::SidebarToggle));
}

#[test]
fn e2e_a_test_app_applies_the_global_shortcuts_and_claims_none() {
    let app = launched();
    // `applyShortcutFromSettings` ran at startup and its reconcile result is the app's status.
    assert!(app.state().menu.shortcut_applies >= 1, "the app applies the shortcut settings at startup");
    let status = app.state().menu.shortcut_status();
    let globals: Vec<CommandId> =
        aiden_keymap::COMMANDS.iter().filter(|definition| definition.global).map(|definition| definition.id).collect();
    assert_eq!(status.len(), globals.len(), "every global command has a status");
    assert!(status.values().all(|registered| !registered), "a test app claims no system-wide key: {status:?}");
    assert!(!app.state().menu.is_registered("Command+Shift+Space"));
}

/// A changed global shortcut lets go of its old chord at once, and a disabled one of its only chord.
#[test]
fn e2e_changing_a_global_shortcut_releases_the_old_chord() {
    let mut app = AppHarness::launch(Options::default().with_env("AIDEN_DEV_GLOBAL_SHORTCUTS", "1"));
    let held =
        |app: &AppHarness| ["Command+Shift+Space", "Command+Alt+K"].map(|chord| app.state().menu.is_registered(chord));
    assert_eq!(held(&app), [true, false]);
    let mut save = |mutation| {
        app.h.update(move |s, _| {
            menu::save_keybinding_override(s, mutation).expect("the shortcut is saved");
        });
        held(&app)
    };
    let command_id = CommandId::QuickChatToggle;
    let bind = KeybindingMutation::Bind { command_id, binding: "Command+Alt+K".to_owned(), replace: false };
    assert_eq!(save(bind), [false, true]);
    assert_eq!(save(KeybindingMutation::SetDisabled { command_id, disabled: true }), [false, false]);
    assert_eq!(save(KeybindingMutation::Reset { command_id }), [true, false]);
    // The message box has a system-wide key of its own (keybindings.ts, `composer.focus`).
    assert!(app.state().menu.is_registered("Command+Alt+Space"));
}

fn text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("could not read {}: {e}", path.display()))
}
