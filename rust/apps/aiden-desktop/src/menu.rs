//! The native menu: the macOS menu bar and the Linux popup menu built from `aiden-keymap`'s
//! menu model (`application-menu-core` semantics), with the keybinding overrides as key
//! equivalents.
//!
//! Two layers:
//!
//! - [`template`] is the model the tests and the Linux popup read: the TS template, with what the
//!   window cannot run now disabled ([`follow_commands`] keeps the menu bar level with that).
//! - [`install`] turns the same model into Rune `MenuItem`s. Registered command items carry their
//!   chord as a key equivalent, so the menu takes Cmd+N / Cmd+, before a focused text field does,
//!   exactly as Electron's `commandItem` does; shown items (`registerAccelerator: false`) use
//!   [`rune::MenuItem::keys_first`] so the page sees the key first, as in Electron.
//!
//! [`on_key`] runs the registered key equivalents in the app's own key handling. On macOS AppKit
//! fires the item before the view and Rune never sees the key; on Linux (no native menu bar) and
//! in the headless harness this is the route that makes the same keys work while the composer
//! has focus. [`popup_menu`] is the Linux app menu Rune can show (the model as a popup menu).

use std::collections::BTreeMap;
use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_keymap::accelerator::{KeyboardPlatform, pretty_accelerator_for_platform};
use aiden_keymap::menu::{
    CommandItemMode, MenuAction, MenuNode, MenuRole, MenuTemplateInput, application_menu_template,
};
use aiden_keymap::overrides::{
    KeybindingMutation, KeybindingOverrides, LegacyAssistantHotkey, LegacyGlobalKeybindings, Undefined,
    apply_keybinding_mutation, effective_bindings, migrate_legacy_keybindings, should_persist_canonical_keybindings,
};
use aiden_keymap::{COMMANDS, CommandId, normalize_accelerator};
use rune::{MenuItem, PopupAnchor, PopupItem, PopupMenu, Shortcut, Tx};

use crate::app::App;
use crate::core::shortcut_registration::{
    DesiredGlobalShortcut, RegisteredGlobalShortcut, ShortcutReconcileResult, ShortcutRegistrationPort,
    can_bind_portal_dictation_shortcut, exclude_portal_dictation_shortcut, reconcile_global_shortcuts,
};
use crate::core::shortcut_transaction::ShortcutTransactionQueue;
use crate::window_state::zoom::ZoomStep;

/// The app menu label (Electron's `app.getName()`).
pub const APP_NAME: &str = "Aiden";

/// The menu model: the TS `applicationMenuTemplate`.
#[must_use]
pub fn template(s: &App) -> Vec<MenuNode> {
    template_with(s, Some(&runnable_commands(s)))
}

/// [`template`] with only `available` enabled, or everything.
fn template_with(s: &App, available: Option<&[CommandId]>) -> Vec<MenuNode> {
    let platform = s.env.platform;
    let bindings = |id: CommandId| s.bindings().get(id).map(str::to_owned);
    let mut nodes =
        application_menu_template(&MenuTemplateInput { platform, app_name: APP_NAME, bindings: &bindings, available });
    if s.design_mode_enabled() {
        let enabled = !matches!(s.route(), aiden_shell_core::route::Route::Settings { .. })
            && s.open_chat_id().is_some_and(|cid| s.design_pane.mode_store.available(Some(cid)));
        let design_item = MenuNode {
            label: Some("Toggle Design Mode".to_owned()),
            accelerator: s.bindings().get(CommandId::DesignToggle).map(str::to_owned),
            register_accelerator: Some(false),
            enabled: Some(enabled),
            command: Some((CommandId::DesignToggle, CommandItemMode::Shown)),
            ..MenuNode::default()
        };
        if let Some(view_menu) = nodes.iter_mut().find(|n| n.name() == Some("View"))
            && let Some(items) = view_menu.submenu.as_mut()
        {
            let insert_at = items
                .iter()
                .position(|n| n.command.is_some_and(|(id, _)| id == CommandId::EnvironmentToggle))
                .map_or(items.len(), |i| i + 1);
            items.insert(insert_at, design_item);
        }
    }
    nodes
}

/// The commands the window can run now (`app:setMenuCommands`).
fn runnable_commands(s: &App) -> Vec<CommandId> {
    COMMANDS.iter().map(|command| command.id).filter(|id| s.kernel.commands.can_run(*id, s)).collect()
}

/// Every command in `items`, depth first.
fn commands_in(items: &[MenuNode], out: &mut Vec<(CommandId, CommandItemMode)>) {
    for item in items {
        if let Some(command) = item.command {
            out.push(command);
        }
        if let Some(submenu) = &item.submenu {
            commands_in(submenu, out);
        }
    }
}

/// The commands the menu registers (Electron's `commandItem`): the menu owns their keys, so
/// these fire before a focused text field, as the native menu bar does.
#[must_use]
pub fn registered_commands(s: &App) -> Vec<CommandId> {
    let mut found = Vec::new();
    commands_in(&template_with(s, None), &mut found);
    let mut out: Vec<CommandId> = Vec::new();
    for (id, mode) in found {
        if mode == CommandItemMode::Registered && !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// The command a press runs through a menu key equivalent, if one owns the chord.
#[must_use]
pub fn command_for_key(s: &App, ev: &rune::KeyEvent, tx: &rune::Tx) -> Option<CommandId> {
    let dom = aiden_kernel::rune_input::from_tx(ev, tx, s.env.platform);
    let pressed =
        aiden_keymap::accelerator_from_keyboard_event(&dom.event, KeyboardPlatform::from_host(s.env.platform))?;
    registered_commands(s)
        .into_iter()
        .find(|id| s.bindings().get(*id).and_then(normalize_accelerator).as_deref() == Some(pressed.as_str()))
}

/// Whether the menu's keys fire this press: AppKit's key-equivalent priority over the focused
/// field, reproduced in the app's own key handling for Linux and headless runs.
pub fn on_key(s: &mut App, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if s.modal_open() {
        return false;
    }
    let Some(id) = command_for_key(s, ev, tx) else { return false };
    deliver(s, id, tx)
}

/// Runs a command the menu delivers, with the same gating the renderer applies to a menu click
/// (`commandExecutionAllowed`: a foreign dialog only lets the palette through).
pub fn deliver(s: &mut App, id: CommandId, tx: &mut Tx) -> bool {
    if id == CommandId::DesignToggle {
        if !s.design_mode_enabled() || s.modal_open() {
            return false;
        }
        return s.toggle_open_chat_design_mode(
            aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Shortcut,
        );
    }
    if s.modal_open() && id != CommandId::CommandPaletteToggle {
        return false;
    }
    crate::commands::run(s, id, tx)
}

/// Runs one model action (a Rune menu item's click).
pub fn run_action(s: &mut App, action: MenuAction, tx: &mut Tx) -> bool {
    match action {
        MenuAction::DeliverCommand(id) => deliver(s, id, tx),
        MenuAction::CheckForUpdates => {
            crate::updates_ui::start_manual_check(s);
            true
        }
        MenuAction::Reload { .. } => {
            // The Rune analogue of Electron's renderer reload: re-read the profile and rebuild.
            s.reload_settings();
            s.reload_providers();
            s.reload_workspaces();
            s.reload_chats();
            s.sync();
            true
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The Linux popup menu (Rune has no native menu bar off macOS).

/// The app menu as a Rune popup menu: every top-level model menu becomes a submenu.
#[must_use]
pub fn popup_menu(s: &App) -> PopupMenu {
    let mut menu = PopupMenu::new();
    for node in template(s) {
        if let Some((title, items)) = node.role.and_then(role_menu) {
            menu = menu.submenu(title, items);
            continue;
        }
        let Some(items) = &node.submenu else { continue };
        let Some(title) = node.name() else { continue };
        let submenu = popup_items(s, items);
        if !submenu.entries().is_empty() {
            menu = menu.submenu(title, submenu);
        }
    }
    menu
}

/// The menus Electron fills in itself off macOS (`role: "editMenu"` and `"windowMenu"`), without its
/// Zoom, which only macOS has.
fn role_menu(role: MenuRole) -> Option<(&'static str, PopupMenu)> {
    let item = |id: &str, label: &str, keys: &str| {
        let item = PopupItem::new(id, label);
        match rune_shortcut(keys) {
            Some(shortcut) => item.key_equivalent(shortcut),
            None => item,
        }
    };
    match role {
        MenuRole::EditMenu => {
            let mut menu = PopupMenu::new();
            for edit in EditItem::ALL {
                if matches!(edit, EditItem::Cut | EditItem::Delete) {
                    menu = menu.separator();
                }
                menu = menu.item(item(edit.id(), edit.label(), edit.keys()));
            }
            Some(("Edit", menu))
        }
        MenuRole::WindowMenu => Some((
            "Window",
            PopupMenu::new().item(item("role:minimize", "Minimize", "mod+m")).item(item(
                "role:close",
                "Close",
                "mod+w",
            )),
        )),
        _ => None,
    }
}

/// An item of the Edit menu. Each does what its keys do in the field that has the keyboard.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EditItem {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
}

impl EditItem {
    const ALL: [Self; 7] = [Self::Undo, Self::Redo, Self::Cut, Self::Copy, Self::Paste, Self::Delete, Self::SelectAll];

    const fn id(self) -> &'static str {
        match self {
            Self::Undo => "role:undo",
            Self::Redo => "role:redo",
            Self::Cut => "role:cut",
            Self::Copy => "role:copy",
            Self::Paste => "role:paste",
            Self::Delete => "role:delete",
            Self::SelectAll => "role:select-all",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::Cut => "Cut",
            Self::Copy => "Copy",
            Self::Paste => "Paste",
            Self::Delete => "Delete",
            Self::SelectAll => "Select All",
        }
    }

    const fn keys(self) -> &'static str {
        match self {
            Self::Undo => "mod+z",
            Self::Redo => "mod+shift+z",
            Self::Cut => "mod+x",
            Self::Copy => "mod+c",
            Self::Paste => "mod+v",
            // Electron shows none.
            Self::Delete => "",
            Self::SelectAll => "mod+a",
        }
    }

    /// The press that does it, on the system the app runs on.
    fn press(self) -> rune::KeyEvent {
        let mac = cfg!(target_os = "macos");
        let command = |letter: char, shift: bool| rune::KeyEvent {
            key: rune::Key::Command(letter),
            mods: rune::Mods { cmd: true, ctrl: !mac, logo: mac, shift, ..rune::Mods::default() },
        };
        match self {
            Self::Undo => command('z', false),
            Self::Redo => command('z', true),
            Self::Cut => command('x', false),
            Self::Copy => command('c', false),
            Self::Paste => command('v', false),
            Self::Delete => rune::KeyEvent { key: rune::Key::Delete, mods: rune::Mods::default() },
            Self::SelectAll => command('a', false),
        }
    }
}

fn popup_items(_s: &App, items: &[MenuNode]) -> PopupMenu {
    let mut out = PopupMenu::new();
    let mut last_separator = true;
    for item in items {
        if item.separator {
            if !last_separator {
                out = out.separator();
                last_separator = true;
            }
            continue;
        }
        if let (Some((id, _)), Some(label)) = (item.command, item.label.as_deref()) {
            let mut entry = PopupItem::new(id.as_str(), label).enabled(item.enabled.unwrap_or(true));
            if let Some(shortcut) = item.accelerator.as_deref().and_then(rune_shortcut) {
                entry = entry.key_equivalent(shortcut);
            }
            out = out.item(entry);
            last_separator = false;
            continue;
        }
        if let Some(role) = item.role {
            if let Some((id, label, shortcut)) = role_item(role) {
                let mut entry = PopupItem::new(id, label);
                if let Some(shortcut) = shortcut {
                    entry = entry.key_equivalent(shortcut);
                }
                out = out.item(entry);
                last_separator = false;
            }
            continue;
        }
        if let (Some(action), Some(label)) = (item.action, item.label.as_deref()) {
            let mut entry = PopupItem::new(action_id(action), label).enabled(item.enabled.unwrap_or(true));
            if let Some(shortcut) = item.accelerator.as_deref().and_then(rune_shortcut) {
                entry = entry.key_equivalent(shortcut);
            }
            out = out.item(entry);
            last_separator = false;
        }
    }
    out
}

fn role_item(role: MenuRole) -> Option<(&'static str, &'static str, Option<Shortcut>)> {
    match role {
        MenuRole::About => Some(("role:about", "About Aiden", None)),
        MenuRole::Quit => Some(("role:quit", "Quit Aiden", rune_shortcut("mod+q"))),
        MenuRole::Close => Some(("role:close", "Close Window", rune_shortcut("mod+w"))),
        MenuRole::ToggleFullscreen => Some((
            "role:fullscreen",
            "Toggle Full Screen",
            rune_shortcut(if cfg!(target_os = "macos") { "cmd+ctrl+f" } else { "f11" }),
        )),
        MenuRole::ResetZoom => Some(("role:reset-zoom", "Actual Size", rune_shortcut("mod+0"))),
        MenuRole::ZoomIn => Some(("role:zoom-in", "Zoom In", rune_shortcut("mod+plus"))),
        MenuRole::ZoomOut => Some(("role:zoom-out", "Zoom Out", rune_shortcut("mod+-"))),
        _ => None,
    }
}

fn action_id(action: MenuAction) -> &'static str {
    match action {
        MenuAction::CheckForUpdates => "action:check-updates",
        MenuAction::Reload { ignore_cache: false } => "action:reload",
        MenuAction::Reload { ignore_cache: true } => "action:force-reload",
        MenuAction::DeliverCommand(_) => "action:command",
    }
}

/// The popup menu's pick: the model id to the command or action it runs.
pub fn popup_pick(s: &mut App, picked: &str, tx: &mut Tx) -> bool {
    if let Some(id) = CommandId::parse(picked) {
        return deliver(s, id, tx);
    }
    if let Some(edit) = EditItem::ALL.into_iter().find(|item| item.id() == picked) {
        // The menu took the keyboard from the field the item is for.
        if let Some(field) = s.menu.edits.take() {
            tx.focus(field, true);
        }
        tx.send_key(edit.press());
        return true;
    }
    match picked {
        // Electron's own About window shows the version. Here that is on Settings' About page.
        "role:about" => {
            s.go_to(aiden_shell_core::route::Route::Settings { section: Some("about".to_owned()) });
            true
        }
        "role:minimize" => {
            tx.minimize();
            true
        }
        "role:quit" => {
            crate::create_images::quit(s, tx);
            true
        }
        "role:close" => {
            close_window(s, tx);
            true
        }
        "role:fullscreen" => {
            tx.toggle_full_screen();
            true
        }
        "role:reset-zoom" => zoom(s, ZoomStep::Reset, tx),
        "role:zoom-in" => zoom(s, ZoomStep::In, tx),
        "role:zoom-out" => zoom(s, ZoomStep::Out, tx),
        "action:check-updates" => run_action(s, MenuAction::CheckForUpdates, tx),
        "action:reload" => run_action(s, MenuAction::Reload { ignore_cache: false }, tx),
        "action:force-reload" => run_action(s, MenuAction::Reload { ignore_cache: true }, tx),
        _ => false,
    }
}

fn zoom(s: &mut App, step: ZoomStep, tx: &mut Tx) -> bool {
    crate::window_state::zoom::step(s, step, tx);
    true
}

/// Electron's `role: "close"` (`BrowserWindow.close()`): a user close request, so the app's
/// close flow (`App::handle_close_request`) runs exactly as for the title-bar button. A bare
/// `Tx::close_window` is a programmatic close that would skip it.
fn close_window(s: &mut App, tx: &mut Tx) {
    if s.handle_close_request(tx) == rune::CloseResponse::Close {
        tx.close_window();
    }
}

/// Opens the app menu at `point` (window points), as the window-controls `popupMenu` handler
/// pops `Menu.getApplicationMenu()`. macOS shows it natively; on Linux Rune hands it to the app's
/// `App::on_popup_menu` hook, or answers `None` when the app has none (Windows is unsupported for
/// v1.0).
pub fn open_popup(s: &mut App, point: (f32, f32), tx: &mut Tx) {
    let menu = popup_menu(s);
    s.menu.edits = tx.focused().map(str::to_owned);
    tx.popup_menu(menu, PopupAnchor::Point(point.0, point.1), |s: &mut App, picked, tx| {
        if let Some(id) = picked {
            let _ = popup_pick(s, id, tx);
        }
    });
}

// ---------------------------------------------------------------------------------------------
// The native menu bar.

/// Installs the menu bar and global-shortcut application on `app` at startup.
///
/// The menu depends on the profile's effective bindings, which only exist once the app state
/// does, so the items are built in a startup update rather than here.
pub fn install(app: rune::App<App>) -> rune::App<App> {
    let handle = app.handle();
    let install_handle = handle.clone();
    handle.update(move |s, _| {
        s.menu.attach(install_handle.clone());
        apply_shortcuts(s);
    });
    app.standard_menus()
}

/// The Rune menu items for the current model.
#[must_use]
pub fn native_items(s: &App) -> Vec<MenuItem<App>> {
    let mut out = Vec::new();
    for node in template(s) {
        let Some(items) = &node.submenu else {
            // A top-level role (Edit, Window) is Rune's standard menu.
            continue;
        };
        let Some(title) = node.name() else { continue };
        let location = if node.label.as_deref() == Some(APP_NAME) { None } else { Some(title) };
        match location {
            None => build_items(s, items, None, &mut out),
            Some(menu) => build_items(s, items, Some(menu), &mut out),
        }
    }
    out
}

fn build_items(s: &App, items: &[MenuNode], menu: Option<&str>, out: &mut Vec<MenuItem<App>>) {
    let place = |item: MenuItem<App>, menu: Option<&str>| match menu {
        Some(menu) => item.menu(menu),
        None => item,
    };
    let prefix = menu.unwrap_or("app");
    for node in items {
        if node.separator {
            out.push(place(MenuItem::separator(), menu));
            continue;
        }
        if let Some(items) = &node.submenu {
            // A nested submenu inside a bar menu (none in the v0.1 model, but legal).
            if let Some(title) = node.name() {
                out.push(place(MenuItem::submenu(title, build_nested(s, items)), menu));
            }
            continue;
        }
        if let (Some((id, mode)), Some(label)) = (node.command, node.label.as_deref()) {
            let item = match mode {
                CommandItemMode::Registered => {
                    // Electron's `commandItem`: the menu owns the chord, so AppKit fires it before
                    // a focused field (Cmd+N / Cmd+, while typing in the composer).
                    let mut item = registered_item(id, label).id(format!("{prefix}/{}", id.as_str()));
                    if let Some(shortcut) = node.accelerator.as_deref().and_then(rune_shortcut) {
                        item = item.key_equivalent(shortcut);
                    }
                    item.enabled(node.enabled.unwrap_or(true))
                }
                CommandItemMode::Shown => {
                    let mut item = shown_item(id, label).id(format!("{prefix}/{}", id.as_str()));
                    if let Some(shortcut) = node.accelerator.as_deref().and_then(rune_shortcut) {
                        item = item.key_equivalent(shortcut).keys_first();
                    }
                    item.enabled(node.enabled.unwrap_or(true))
                }
            };
            out.push(place(item, menu));
            continue;
        }
        if let Some(role) = node.role {
            // The macOS app menu's About/Hide/Services/Quit roles are AppKit's own defaults:
            // adding ours would duplicate them. File's Close and the Linux File > Quit are ours.
            if menu.is_none() {
                continue;
            }
            if let Some(item) = role_menu_item(role) {
                out.push(place(item, menu));
            }
            continue;
        }
        if let Some(action) = node.action {
            let Some(label) = node.label.as_deref() else { continue };
            let mut item = MenuItem::with_action(label, move |s: &mut App, tx| {
                run_action(s, action, tx);
            })
            .id(format!("{prefix}/{}", action_id(action)));
            if let Some(shortcut) = node.accelerator.as_deref().and_then(rune_shortcut) {
                item = item.key_equivalent(shortcut);
            }
            out.push(place(item, menu));
        }
    }
}

fn build_nested(_s: &App, items: &[MenuNode]) -> Vec<MenuItem<App>> {
    let mut out = Vec::new();
    for node in items {
        if node.separator {
            out.push(MenuItem::separator());
            continue;
        }
        if let (Some((id, mode)), Some(label)) = (node.command, node.label.as_deref()) {
            let mut item = registered_item(id, label);
            if let Some(shortcut) = node.accelerator.as_deref().and_then(rune_shortcut) {
                item = item.key_equivalent(shortcut);
                if mode == CommandItemMode::Shown {
                    item = item.keys_first();
                }
            }
            out.push(item.enabled(node.enabled.unwrap_or(true)));
            continue;
        }
        if let Some(role) = node.role
            && let Some(item) = role_menu_item(role)
        {
            out.push(item);
        }
    }
    out
}

fn registered_item(id: CommandId, label: &str) -> MenuItem<App> {
    MenuItem::with_action(label, move |s: &mut App, tx| {
        deliver(s, id, tx);
    })
    .id(id.as_str())
}

fn shown_item(id: CommandId, label: &str) -> MenuItem<App> {
    MenuItem::with_action(label, move |s: &mut App, tx| {
        deliver(s, id, tx);
    })
    .id(id.as_str())
}

fn role_menu_item(role: MenuRole) -> Option<MenuItem<App>> {
    let mut item = match role {
        MenuRole::Quit => {
            MenuItem::with_action("Quit Aiden", crate::create_images::quit).key_equivalent(rune_shortcut("mod+q")?)
        }
        MenuRole::Close => MenuItem::with_action("Close Window", |s: &mut App, tx: &mut Tx| close_window(s, tx))
            .key_equivalent(rune_shortcut("mod+w")?),
        MenuRole::ToggleFullscreen => MenuItem::with_action("Toggle Full Screen", |_, tx: &mut Tx| {
            tx.toggle_full_screen();
        })
        .key_equivalent(rune_shortcut(if cfg!(target_os = "macos") { "cmd+ctrl+f" } else { "f11" })?),
        MenuRole::ResetZoom => zoom_menu_item("Actual Size", "mod+0", ZoomStep::Reset)?,
        MenuRole::ZoomIn => zoom_menu_item("Zoom In", "mod+plus", ZoomStep::In)?,
        MenuRole::ZoomOut => zoom_menu_item("Zoom Out", "mod+-", ZoomStep::Out)?,
        _ => return None,
    };
    item = item.id(format!("role:{}", role.as_str()));
    Some(item)
}

/// A picture, a diagram or a canvas with the keyboard zooms itself, so the window hears the keys
/// before the menu does ([`crate::window_state::zoom::on_key`]).
fn zoom_menu_item(title: &str, keys: &str, step: ZoomStep) -> Option<MenuItem<App>> {
    let item = MenuItem::with_action(title, move |s: &mut App, tx: &mut Tx| {
        zoom(s, step, tx);
    });
    Some(item.key_equivalent(rune_shortcut(keys)?).keys_first())
}

/// An Electron accelerator ("Command+Shift+K", "CmdOrCtrl+R") as a Rune [`Shortcut`].
#[must_use]
pub fn rune_shortcut(accelerator: &str) -> Option<Shortcut> {
    let converted: Vec<&str> = accelerator
        .split('+')
        .map(|part| match part {
            "CommandOrControl" | "CmdOrCtrl" | "CommandOrCtrl" => "mod",
            "Command" | "Cmd" => "cmd",
            "Control" | "Ctrl" => "ctrl",
            "Option" | "Alt" => "alt",
            "Shift" => "shift",
            "Super" | "Meta" | "Win" => "super",
            other => other,
        })
        .collect();
    converted.join("+").parse().ok()
}

// ---------------------------------------------------------------------------------------------
// State, startup application and the shortcut cores.

/// The app's menu state: the native handle, the global-shortcut bookkeeping and the settings
/// transaction queue.
#[derive(Default)]
pub struct Menu {
    handle: Option<rune::AppHandle<App>>,
    /// Chords the OS holds now, with Rune's registration ids (none in a headless run, which asks
    /// no OS).
    held: BTreeMap<String, Option<rune::ShortcutId>>,
    /// Every registration the last reconcile left in place, by command.
    registered: BTreeMap<CommandId, RegisteredGlobalShortcut<CommandId>>,
    /// The dictation chord the last reconcile applied; changing it gives up the desktop's one.
    dictation_binding: Option<String>,
    /// The last reconcile result's shape, for the snapshot and tests.
    shortcut_status: BTreeMap<CommandId, bool>,
    /// Set whenever the app applied the shortcut settings (startup, a settings reload).
    pub shortcut_applies: u64,
    /// The serialized keybinding-override transaction queue.
    pub transactions: Arc<ShortcutTransactionQueue>,
    /// The last startup or override persistence error (logged, never a dialog: TS logs it).
    pub last_error: Option<String>,
    /// `recordingSuspended`: the shortcut recorder is capturing a chord, so every global
    /// accelerator is released until it ends (`setShortcutRecordingSuspended`).
    recording_suspended: bool,
    /// What had the keyboard when the popup menu opened: its Edit items are for that field.
    edits: Option<String>,
    /// What the menu bar's items were last enabled for, and when that was looked at.
    pub shown_commands: Vec<CommandId>,
    /// How often the menu bar was built again for that.
    pub rebuilds: u64,
    look: Look,
    /// `lastUnavailable`: the global shortcuts the system refused, with what to tell the person.
    refused: BTreeMap<CommandId, String>,
}

impl Menu {
    fn attach(&mut self, handle: rune::AppHandle<App>) {
        self.handle = Some(handle);
    }

    /// Rebuilds the native menu bar from the current state.
    pub fn refresh_native(&self, s: &App) {
        let Some(handle) = &self.handle else { return };
        let items = native_items(s);
        if let Err(error) = handle.set_menu(items) {
            // A native menu failure must never take the app down; the model and keys still work.
            eprintln!("aiden: the menu bar could not be updated: {error}");
        }
    }

    /// Whether the OS holds `accelerator` (the snapshot's global shortcut status).
    #[must_use]
    pub fn is_registered(&self, accelerator: &str) -> bool {
        self.held.contains_key(accelerator)
    }

    /// Every command whose global registration succeeded last.
    #[must_use]
    pub fn shortcut_status(&self) -> &BTreeMap<CommandId, bool> {
        &self.shortcut_status
    }

    /// Why the system refused `id`'s global shortcut.
    #[must_use]
    pub fn refusal(&self, id: CommandId) -> Option<&str> {
        self.refused.get(&id).map(String::as_str)
    }

    /// Whether the shortcut recorder holds global shortcuts released.
    #[must_use]
    pub fn recording_suspended(&self) -> bool {
        self.recording_suspended
    }

    /// The desktop agreed to hold `binding`. The next reconcile compares the saved chord with it:
    /// the chord may have changed while the desktop asked.
    pub(crate) fn desktop_holds(&mut self, binding: Option<String>) {
        self.dictation_binding = binding;
    }
}

/// How soon the menu bar looks again at what can run while polls crowd (a reply that streams polls
/// every frame): soon after a look that found a change, else seldom, since a look reads the whole
/// chat list and the open chat.
const LOOK_AGAIN_MS: i64 = 250;
const LOOK_SELDOM_MS: i64 = 1_000;

/// Polls this far apart do not crowd: each looks, and asks for no later one.
const QUIET_POLL_MS: i64 = 100;

/// What changes the commands most: the page, and whether its reply runs.
type Place = (aiden_shell_core::route::Route, bool);

/// When the menu bar last looked at what can run.
#[derive(Default)]
struct Look {
    polled_at: i64,
    at: i64,
    place: Option<Place>,
    changed: bool,
}

/// `app:setMenuCommands`: enables in the menu bar what the window can run now. Another chat, page or
/// panel changes that, and an item that is off does nothing, whatever its key. An idle window is not
/// woken for it: only a poll that puts its look off asks for a later one.
pub(crate) fn follow_commands(s: &mut App, tx: &mut Tx) {
    let now = s.now();
    let crowded = (0..QUIET_POLL_MS).contains(&(now - s.menu.look.polled_at));
    s.menu.look.polled_at = now;
    let place = (s.route().clone(), s.open_chat_busy());
    let every = if s.menu.look.changed { LOOK_AGAIN_MS } else { LOOK_SELDOM_MS };
    let wait = s.menu.look.at + every - now;
    if crowded && s.menu.look.place.as_ref() == Some(&place) && (1..=every).contains(&wait) {
        s.periodic_wakes.ask(tx, "menu-commands", std::time::Duration::from_millis(wait.unsigned_abs()));
        return;
    }
    let commands = runnable_commands(s);
    let changed = commands != s.menu.shown_commands;
    s.menu.look = Look { polled_at: now, at: now, place: Some(place), changed };
    if changed {
        s.menu.shown_commands = commands;
        s.menu.rebuilds += 1;
        s.menu.refresh_native(s);
    }
}

/// `setShortcutRecordingSuspended(suspended)` (`main/services/shortcut.ts`): while the Keyboard
/// shortcuts recorder captures a chord the OS gets every global accelerator back (so pressing
/// ⇧⌘Space records it instead of toggling Quick Chat); ending the recording re-applies them.
pub fn set_shortcut_recording(s: &mut App, suspended: bool) {
    if s.menu.recording_suspended == suspended && suspended {
        return;
    }
    s.menu.recording_suspended = suspended;
    apply_shortcuts(s);
}

impl std::fmt::Debug for Menu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Menu").field("native", &self.handle.is_some()).field("registered", &self.registered).finish()
    }
}

/// `applyShortcutFromSettings`: read the profile's keybindings, persist the canonical document
/// when it needs migration, and register the global commands. A development run claims none
/// ([`global_shortcuts_enabled`]); the rules still run, so the settings document is normalized.
pub fn apply_shortcuts(s: &mut App) {
    let queue = Arc::clone(&s.menu.transactions);
    let stores = s.services.stores.clone();
    let raw = match stores.settings.load() {
        Ok(document) => document.get("settings").and_then(Value::as_object).cloned().unwrap_or_default(),
        Err(error) => {
            s.menu.last_error = Some(error.to_string());
            return;
        }
    };
    let legacy = legacy_keybindings(&raw);
    let stored = raw.get("keybindings").cloned();
    let overrides = match migrate_legacy_keybindings(stored.as_ref(), Some(&legacy)) {
        Ok(overrides) => overrides,
        Err(error) => {
            // A document the rules reject falls back to defaults rather than half-applying.
            s.menu.last_error = Some(error.to_string());
            aiden_keymap::overrides::normalize_keybinding_overrides(Undefined)
        }
    };
    if should_persist_canonical_keybindings(stored.as_ref(), &overrides) {
        let mut patch = Object::new();
        patch.insert("keybindings", overrides.as_value().clone());
        if let Err(error) = stores.patch_settings(patch) {
            s.menu.last_error = Some(error.to_string());
        }
    }
    queue.run(|| {
        apply_overrides(s, &overrides);
        claim_globals(s, &overrides);
    });
    s.menu.shortcut_applies += 1;
}

fn legacy_keybindings(raw: &Object) -> LegacyGlobalKeybindings {
    let flag = |o: &Object, key: &str| o.get(key).and_then(Value::as_bool);
    let text = |o: &Object, key: &str| o.get(key).and_then(Value::as_str).map(str::to_owned);
    LegacyGlobalKeybindings {
        shortcut_enabled: flag(raw, "shortcutEnabled"),
        shortcut_accelerator: text(raw, "shortcutAccelerator"),
        dictation_enabled: flag(raw, "dictationEnabled"),
        dictation_accelerator: text(raw, "dictationAccelerator"),
        assistant: raw.get("assistant").and_then(Value::as_object).map(|a| LegacyAssistantHotkey {
            hotkey_enabled: flag(a, "hotkeyEnabled"),
            hotkey_accelerator: text(a, "hotkeyAccelerator"),
        }),
    }
}

fn apply_overrides(s: &mut App, overrides: &KeybindingOverrides) {
    s.set_bindings(effective_bindings(overrides, None), overrides.clone());
    s.menu.refresh_native(s);
}

/// Claims the global shortcuts. One the system refuses is left out, so that it costs neither the
/// others nor a change to an unrelated command (in main it costs both).
fn claim_globals(s: &mut App, overrides: &KeybindingOverrides) {
    s.menu.refused.clear();
    loop {
        let result = reconcile_globals(s, overrides);
        let Some(id) = result.failed_command_id else { return };
        let platform = KeyboardPlatform::from_host(s.env.platform);
        let chord = pretty_accelerator_for_platform(result.failed_accelerator.as_deref(), platform);
        let message = if result.rollback_failed == Some(true) {
            format!("{chord} could not be registered, and the system did not restore every previous shortcut.")
        } else {
            format!("{chord} is unavailable. Another app may be using it.")
        };
        s.menu.refused.insert(id, message);
    }
}

/// `reconcileGlobalShortcuts` over the app's Rune registrations, without the ones refused so far.
fn reconcile_globals(s: &mut App, overrides: &KeybindingOverrides) -> ShortcutReconcileResult<CommandId> {
    let bindings = effective_bindings(overrides, None);
    let globals_enabled = global_shortcuts_enabled(s) && !s.menu.recording_suspended;
    let dictation_binding = bindings.get(CommandId::DictationToggle).map(str::to_owned);
    // The desktop portal's hold shortcut stands in for the dictation toggle until the toggle is
    // turned off, rebound or recorded over. A refused chord does not rebind it.
    let portal_active = s.dictation.linux_portal().active();
    let dictation_refused = s.menu.refused.contains_key(&CommandId::DictationToggle);
    let release_portal = portal_active
        && !dictation_refused
        && (!can_bind_portal_dictation_shortcut(
            global_shortcuts_enabled(s),
            dictation_binding.as_deref(),
            s.menu.recording_suspended,
        ) || dictation_binding != s.menu.dictation_binding);
    let portal_holds = (portal_active && !release_portal) || s.dictation.hold_bind_pending > 0;
    let desired: Vec<DesiredGlobalShortcut<CommandId>> = COMMANDS
        .iter()
        .filter(|definition| definition.global)
        .map(|definition| {
            let accelerator = if globals_enabled && !s.menu.refused.contains_key(&definition.id) {
                bindings.get(definition.id).and_then(normalize_accelerator)
            } else {
                None
            };
            DesiredGlobalShortcut { command_id: definition.id, accelerator, handler: definition.id }
        })
        .collect();
    let desired = exclude_portal_dictation_shortcut(&desired, portal_holds);
    let mut port = RuneShortcutPort { handle: s.menu.handle.clone(), platform: s.env.platform, held: &mut s.menu.held };
    let result = reconcile_global_shortcuts(&mut port, &s.menu.registered, &desired);
    s.menu.registered.clone_from(&result.registered);
    if release_portal && result.ok {
        s.dictation.linux_portal().close();
        crate::dictation::hold_portal::session_ended(s);
    }
    if result.ok && !dictation_refused {
        s.menu.dictation_binding = dictation_binding;
    }
    s.menu.shortcut_status = desired
        .iter()
        .map(|item| {
            let held_by_desktop = item.command_id == CommandId::DictationToggle && s.dictation.linux_portal().active();
            (item.command_id, held_by_desktop || result.registered.contains_key(&item.command_id))
        })
        .collect();
    crate::hosts::voice::refresh_hold_shortcut(s);
    result
}

/// `RuntimeProfile.globalShortcutsEnabled`: production, or development with
/// `AIDEN_DEV_GLOBAL_SHORTCUTS=1` (`main/runtime-profile-core.ts`).
fn global_shortcuts_enabled(s: &App) -> bool {
    !aiden_profile::is_development_runtime(&s.env.env_snapshot, !cfg!(debug_assertions))
        || s.env.env_snapshot.get("AIDEN_DEV_GLOBAL_SHORTCUTS").map(str::trim) == Some("1")
}

/// Whether the desktop portal may take the dictation shortcut now.
#[must_use]
pub fn can_bind_dictation_portal(s: &App) -> bool {
    can_bind_portal_dictation_shortcut(
        global_shortcuts_enabled(s),
        s.bindings().get(CommandId::DictationToggle),
        s.menu.recording_suspended,
    )
}

/// The registration port over Rune's global shortcuts (`AppHandle::register_shortcut`).
struct RuneShortcutPort<'a> {
    handle: Option<rune::AppHandle<App>>,
    platform: aiden_core::Platform,
    held: &'a mut BTreeMap<String, Option<rune::ShortcutId>>,
}

/// Does what the system-wide key of `command` is for, whichever app is in front.
pub fn run_global(s: &mut App, command: CommandId, tx: &mut Tx) {
    match command {
        // `toggleDictation`: the pill records without activating Aiden.
        CommandId::DictationToggle => crate::dictation::toggle(s),
        CommandId::AssistantOpen => crate::live::trigger_from_shortcut(s, tx),
        CommandId::ComposerFocus => crate::commands::pages::focus_composer_from_anywhere(s, tx),
        // Quick Chat runs in its own `launcher_panel()` secondary window: toggling it
        // opens/hides that panel without activating or raising the main window.
        _ => {
            crate::quick_chat::toggle(s, aiden_shell_core::quick_chat::QuickChatOpenSource::Hotkey);
        }
    }
}

impl ShortcutRegistrationPort<CommandId> for RuneShortcutPort<'_> {
    fn register(&mut self, accelerator: &str, handler: &CommandId) -> bool {
        #[cfg(test)]
        if tests::taken_by_another_app(accelerator) {
            return false;
        }
        let Some(handle) = &self.handle else {
            // Headless (`AppHarness`): there is no host to claim a chord; the reconcile still
            // runs and reports what it would own.
            self.held.insert(accelerator.to_owned(), None);
            return true;
        };
        // `nativeAccelerator`: Command is Ctrl and Control is Super on Linux.
        let native = aiden_keymap::electron_accelerator_for_platform(accelerator, self.platform);
        let Some(shortcut) = rune_shortcut(&native) else { return false };
        let command = *handler;
        match handle.register_shortcut(shortcut, move |s: &mut App, tx: &mut Tx| {
            run_global(s, command, tx);
        }) {
            Ok(id) => {
                self.held.insert(accelerator.to_owned(), Some(id));
                true
            }
            Err(_) => false,
        }
    }

    fn unregister(&mut self, accelerator: &str) {
        let Some(Some(id)) = self.held.remove(accelerator) else { return };
        if let Some(handle) = &self.handle
            && let Err(error) = handle.unregister_shortcut(id)
        {
            eprintln!("aiden: global shortcut {accelerator} could not be released: {error}");
        }
    }
}

/// `shortcut:set`'s transaction: serialized keybinding-override persistence.
///
/// Reads the canonical document, applies `mutation`, applies the result to the app (bindings and
/// registrations), persists it, and rolls the app back to the previous document when the write
/// fails, all inside the one queue slot TS uses.
///
/// # Errors
/// An unreadable settings document, an invalid mutation, a global shortcut the system refuses, or a
/// write error after a successful rollback.
pub fn save_keybinding_override(s: &mut App, mutation: KeybindingMutation) -> Result<KeybindingOverrides, String> {
    let queue = Arc::clone(&s.menu.transactions);
    let stores = s.services.stores.clone();
    let result = queue.transact(
        || {
            let raw = stores.settings.load().map_err(|error| error.to_string())?;
            let settings = raw.get("settings").and_then(Value::as_object).cloned().unwrap_or_default();
            let stored = settings.get("keybindings").cloned();
            migrate_legacy_keybindings(stored.as_ref(), Some(&legacy_keybindings(&settings)))
                .map_err(|error| error.to_string())
        },
        |previous| {
            let next = previous_apply(previous, &mutation).map_err(|error| error.to_string())?;
            let patch = {
                let mut patch = Object::new();
                patch.insert("keybindings", next.as_value().clone());
                patch
            };
            let persist_stores = stores.clone();
            Ok(crate::core::shortcut_transaction::Prepared {
                next: next.clone(),
                persist: Box::new(move || persist_stores.patch_settings(patch).map_err(|error| error.to_string())),
                value: next,
            })
        },
        |next| {
            claim_globals(s, next);
            let wanted = effective_bindings(next, None);
            let refused = s.menu.refused.iter().find(|(id, _)| wanted.get(**id) != s.bindings().get(**id));
            if let Some(message) = refused.map(|(_, message)| message.clone()) {
                let previous = s.keybinding_overrides.clone();
                claim_globals(s, &previous);
                return Err(message);
            }
            apply_overrides(s, next);
            Ok(())
        },
    );
    match result {
        Ok(((), next)) => {
            s.menu.last_error = None;
            Ok(next)
        }
        Err(error) => {
            let message = error.to_string();
            s.menu.last_error = Some(message.clone());
            Err(message)
        }
    }
}

fn previous_apply(
    previous: &KeybindingOverrides,
    mutation: &KeybindingMutation,
) -> Result<KeybindingOverrides, aiden_keymap::overrides::KeybindingValidationError> {
    apply_keybinding_mutation(previous, mutation, None)
}

// ---------------------------------------------------------------------------------------------
// Tests.

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Chords another app holds, for a run without a real system behind it.
        static TAKEN: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    pub(super) fn taken_by_another_app(accelerator: &str) -> bool {
        TAKEN.with_borrow(|taken| taken.contains(&accelerator))
    }

    fn app_with_global_shortcuts(temp: &tempfile::TempDir) -> App {
        crate::providers::services::install_memory_keyring_for_test();
        let paths = crate::launch::test_profile(temp.path());
        crate::launch::bootstrap(&paths).unwrap();
        let env = aiden_core::EnvSnapshot::from_pairs([("AIDEN_DEV_GLOBAL_SHORTCUTS", "1")]);
        App::new(paths, crate::launch::launch_env(&env, aiden_core::Platform::MacOs, (1280.0, 800.0)))
    }

    /// rust-only: main/services/shortcut.ts:213-219: a chord the system refuses is not saved, the
    /// earlier one keeps working, and the person is told
    #[test]
    fn a_global_shortcut_another_app_holds_is_refused_and_the_earlier_one_stays() {
        let temp = tempfile::TempDir::new().unwrap();
        let mut s = app_with_global_shortcuts(&temp);
        apply_shortcuts(&mut s);
        let quick_chat = CommandId::QuickChatToggle;
        let before = s.bindings().get(quick_chat).map(str::to_owned);
        TAKEN.set(vec!["Command+Shift+J"]);
        let refused = save_keybinding_override(&mut s, KeybindingMutation::bind(quick_chat, "Command+Shift+J"));
        assert_eq!(refused.unwrap_err(), "⌘⇧J is unavailable. Another app may be using it.");
        assert_eq!(s.bindings().get(quick_chat).map(str::to_owned), before);
        assert_eq!(s.menu.shortcut_status().get(&quick_chat), Some(&true));
        let saved = s.services.stores.settings.load().unwrap();
        assert!(!aiden_json::to_string(&saved).contains("Command+Shift+J"));

        TAKEN.set(Vec::new());
        save_keybinding_override(&mut s, KeybindingMutation::bind(quick_chat, "Command+Shift+J")).unwrap();
        assert_eq!(s.bindings().get(quick_chat), Some("Command+Shift+J"));
    }

    /// rust-only: main refuses every later change, and drops the other global shortcuts, while one is
    /// held by another app
    #[test]
    fn a_shortcut_held_elsewhere_since_the_start_costs_no_other_one() {
        let temp = tempfile::TempDir::new().unwrap();
        let mut s = app_with_global_shortcuts(&temp);
        TAKEN.set(vec!["Command+Shift+Space"]);
        apply_shortcuts(&mut s);
        let message = "⌘⇧Space is unavailable. Another app may be using it.";
        assert_eq!(s.menu.refusal(CommandId::QuickChatToggle), Some(message));
        assert_eq!(s.menu.shortcut_status().get(&CommandId::QuickChatToggle), Some(&false));
        assert_eq!(s.menu.shortcut_status().get(&CommandId::AssistantOpen), Some(&true));
        save_keybinding_override(&mut s, KeybindingMutation::bind(CommandId::ChatNew, "Command+Shift+J")).unwrap();
        assert_eq!(s.bindings().get(CommandId::ChatNew), Some("Command+Shift+J"));
        assert_eq!(s.menu.refusal(CommandId::QuickChatToggle), Some(message), "and it is still said");
        TAKEN.set(Vec::new());
    }

    #[test]
    fn electron_accelerators_convert_to_rune_shortcuts() {
        assert_eq!(rune_shortcut("Command+N").map(|s| s.to_string()), Some("super+n".to_owned()));
        assert_eq!(rune_shortcut("Command+,").map(|s| s.to_string()), Some("super+comma".to_owned()));
        // `mod` is ⌘ on macOS and Ctrl elsewhere: the same resolution Electron gives
        // CommandOrControl.
        let mod_r = rune_shortcut("CommandOrControl+R").map(|s| s.to_string());
        assert!(matches!(mod_r.as_deref(), Some("super+r" | "ctrl+r")), "{mod_r:?}");
        let mod_shift_r = rune_shortcut("CmdOrCtrl+Shift+R").map(|s| s.to_string());
        assert!(
            matches!(mod_shift_r.as_deref(), Some("shift+super+r" | "shift+ctrl+r" | "ctrl+shift+r")),
            "{mod_shift_r:?}"
        );
        assert_eq!(rune_shortcut("Command+Shift+,").map(|s| s.to_string()), Some("shift+super+comma".to_owned()));
    }

    #[test]
    fn the_commands_of_a_menu_are_read_with_their_submenus() {
        // `template` needs an App; the conversion helpers are the pure part here. The full model
        // is asserted through `AppHarness` in tests/e2e/menu_and_window.rs.
        let mut all = Vec::new();
        commands_in(
            &[MenuNode {
                submenu: Some(vec![
                    MenuNode {
                        command: Some((CommandId::ChatNew, CommandItemMode::Registered)),
                        ..MenuNode::default()
                    },
                    MenuNode { command: Some((CommandId::ProfileOpen, CommandItemMode::Shown)), ..MenuNode::default() },
                ]),
                ..MenuNode::default()
            }],
            &mut all,
        );
        assert_eq!(
            all,
            [(CommandId::ChatNew, CommandItemMode::Registered), (CommandId::ProfileOpen, CommandItemMode::Shown)]
        );
    }
}
