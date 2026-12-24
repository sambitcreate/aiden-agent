//! port-of: main/services/application-menu-core.test.ts

use aiden_core::Platform;
use aiden_json::json;
use aiden_keymap::CommandId as C;
use aiden_keymap::menu::{
    MenuAction, MenuClickEvent, MenuNode, MenuRole, MenuTemplateInput, application_menu_template,
    parse_menu_command_ids, platform_menu_accelerator,
};

fn template(platform: Platform, bindings: &[(C, Option<&str>)], available: Option<&[C]>) -> Vec<MenuNode> {
    let lookup = |id: C| bindings.iter().find(|(c, _)| *c == id).and_then(|(_, b)| b.map(str::to_owned));
    application_menu_template(&MenuTemplateInput { platform, app_name: "Aiden Agent", bindings: &lookup, available })
}

fn submenu<'a>(menu: &'a [MenuNode], name: &str) -> &'a [MenuNode] {
    MenuNode::find(menu, name).and_then(|item| item.submenu.as_deref()).unwrap_or_else(|| panic!("{name} menu"))
}

fn item<'a>(items: &'a [MenuNode], label: &str) -> &'a MenuNode {
    items.iter().find(|entry| entry.label.as_deref() == Some(label)).unwrap_or_else(|| panic!("{label}"))
}

fn names(menu: &[MenuNode]) -> Vec<&str> {
    menu.iter().map(|item| item.name().unwrap_or_default()).collect()
}

fn all_labels(menu: &[MenuNode], out: &mut Vec<String>) {
    for item in menu {
        out.extend(item.label.clone());
        if let Some(items) = &item.submenu {
            all_labels(items, out);
        }
    }
}

/// ts: macOS menu retains application services and update entry
#[test]
fn macos_menu_retains_application_services_and_update_entry() {
    let menu = template(Platform::MacOs, &[], None);
    assert_eq!(menu[0].label.as_deref(), Some("Aiden Agent"));
    let app = menu[0].submenu.as_deref().unwrap();
    assert!(app.iter().any(|item| item.role == Some(MenuRole::Services)));
    assert!(app.iter().any(|item| item.label.as_deref() == Some("Check for Updates…")));
}

/// ts: Linux menu uses conventional File and Help ownership
#[test]
fn linux_menu_uses_conventional_file_and_help_ownership() {
    let menu = template(Platform::Linux, &[], None);
    assert_eq!(names(&menu), ["File", "editMenu", "View", "Go", "Chat", "windowMenu", "Help"]);
    let mut labels = Vec::new();
    all_labels(&menu, &mut labels);
    assert!(!labels.iter().any(|label| label.contains("Check for Updates")));
    fn has_role(items: &[MenuNode], role: MenuRole) -> bool {
        items.iter().any(|item| item.role == Some(role) || item.submenu.as_deref().is_some_and(|s| has_role(s, role)))
    }
    assert!(!has_role(&menu, MenuRole::Services));
    assert!(menu[0].submenu.as_deref().unwrap().iter().any(|item| item.role == Some(MenuRole::Quit)));
}

/// ts: Linux native menus translate canonical Command bindings to Ctrl
#[test]
fn linux_native_menus_translate_canonical_command_bindings_to_ctrl() {
    assert_eq!(
        platform_menu_accelerator(Some("Command+Shift+N"), Platform::Linux).as_deref(),
        Some("CommandOrControl+Shift+N")
    );
    assert_eq!(platform_menu_accelerator(Some("Control+K"), Platform::Linux).as_deref(), Some("Super+K"));
    assert_eq!(platform_menu_accelerator(Some("Command+Shift+N"), Platform::MacOs).as_deref(), Some("Command+Shift+N"));
    assert_eq!(platform_menu_accelerator(None, Platform::Linux), None);
}

/// ts: macOS gets View, Go and Chat menus, and Help lists Keyboard Shortcuts
#[test]
fn macos_gets_view_go_and_chat_menus_and_help_lists_keyboard_shortcuts() {
    let menu = template(
        Platform::MacOs,
        &[
            (C::ShortcutsShow, Some("Command+/")),
            (C::SidebarToggle, Some("Command+B")),
            (C::ChatFind, Some("Command+F")),
        ],
        None,
    );
    assert_eq!(names(&menu), ["Aiden Agent", "File", "editMenu", "View", "Go", "Chat", "windowMenu", "help"]);
    assert_eq!(item(submenu(&menu, "help"), "Keyboard Shortcuts").accelerator.as_deref(), Some("Command+/"));
    assert_eq!(item(submenu(&menu, "View"), "Toggle Sidebar").accelerator.as_deref(), Some("Command+B"));
    assert_eq!(item(submenu(&menu, "Chat"), "Find in Chat").accelerator.as_deref(), Some("Command+F"));
    let _copy_link = item(submenu(&menu, "Chat"), "Copy Chat Link");
    let _back = item(submenu(&menu, "Go"), "Back");
}

/// ts: menu items for in-app keys show the key as set, without taking it from the page
#[test]
fn menu_items_for_in_app_keys_show_the_key_as_set_without_taking_it_from_the_page() {
    let menu = template(Platform::Linux, &[(C::ChatFind, Some("Command+Shift+G")), (C::ChatStop, None)], None);
    let chat = submenu(&menu, "Chat");
    let find = item(chat, "Find in Chat");
    assert_eq!(find.accelerator.as_deref(), Some("CommandOrControl+Shift+G"));
    assert_eq!(find.register_accelerator, Some(false), "the page keeps the key");
    assert_eq!(item(chat, "Stop Reply").accelerator, None);
    let delivered = find.click(Some(&MenuClickEvent::default()));
    assert_eq!(delivered, Some(MenuAction::DeliverCommand(C::ChatFind)));
}

/// ts: on a Mac a menu item runs when chosen, by mouse or Return, but not when a shortcut fires it
#[test]
fn on_a_mac_a_menu_item_runs_when_chosen_by_mouse_or_return_but_not_when_a_shortcut_fires_it() {
    let menu = template(Platform::MacOs, &[(C::ChatFind, Some("Command+Shift+G")), (C::ModelChange, None)], None);
    let chat = submenu(&menu, "Chat");
    let mut delivered = Vec::new();
    let mut press = |label: &str, event: MenuClickEvent| {
        if let Some(MenuAction::DeliverCommand(id)) = item(chat, label).click(Some(&event)) {
            delivered.push(id);
        }
    };
    let accel = MenuClickEvent { triggered_by_accelerator: true, ..MenuClickEvent::default() };
    press("Find in Chat", MenuClickEvent::default());
    press("Find in Chat", accel);
    press("Change Model…", accel);
    press("Find in Chat", MenuClickEvent { meta_key: true, shift_key: true, ..accel });
    press("Find in Chat", MenuClickEvent { meta_key: true, alt_key: true, ..accel });
    press("Change Model…", MenuClickEvent { meta_key: true, alt_key: true, ..accel });
    assert_eq!(delivered, [C::ChatFind, C::ChatFind, C::ModelChange]);
}

/// ts: menu items grey out while the app can't run them, once it has said what it can run
#[test]
fn menu_items_grey_out_while_the_app_cant_run_them_once_it_has_said_what_it_can_run() {
    let before = template(Platform::MacOs, &[], None);
    assert_eq!(item(submenu(&before, "Chat"), "Rename…").enabled, Some(true), "everything works until the app reports");
    let available = [C::ChatFind, C::NavigateBack];
    let menu = template(Platform::MacOs, &[], Some(&available));
    assert_eq!(item(submenu(&menu, "Chat"), "Find in Chat").enabled, Some(true));
    assert_eq!(item(submenu(&menu, "Chat"), "Rename…").enabled, Some(false));
    assert_eq!(item(submenu(&menu, "Go"), "Back").enabled, Some(true));
    assert_eq!(item(submenu(&menu, "Go"), "Forward").enabled, Some(false));
    assert_ne!(item(submenu(&menu, "File"), "New Chat").enabled, Some(false));
}

/// ts: the app's list of runnable commands keeps only known command ids
#[test]
fn the_apps_list_of_runnable_commands_keeps_only_known_command_ids() {
    let parsed = parse_menu_command_ids(Some(&json!(["chat.find", "nope", 3, null, "navigate.back"])));
    assert_eq!(parsed, Some(vec![C::ChatFind, C::NavigateBack]));
    assert_eq!(parse_menu_command_ids(Some(&json!("chat.find"))), None);
    assert_eq!(parse_menu_command_ids(None), None);
}
