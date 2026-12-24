//! The native application menu model (TS `main/services/application-menu-core.ts`).
//!
//! A plain tree the desktop shell renders; clicking an item returns a [`MenuAction`] instead of
//! calling an actions object.

use aiden_core::Platform;

use crate::accelerator::electron_accelerator_for_platform;
use crate::commands::CommandId;

/// Electron menu roles used by the template (TS spelling via [`MenuRole::as_str`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MenuRole {
    /// `about`.
    About,
    /// `services`.
    Services,
    /// `hide`.
    Hide,
    /// `hideOthers`.
    HideOthers,
    /// `unhide`.
    Unhide,
    /// `quit`.
    Quit,
    /// `close`.
    Close,
    /// `editMenu`.
    EditMenu,
    /// `toggleDevTools`.
    ToggleDevTools,
    /// `resetZoom`.
    ResetZoom,
    /// `zoomIn`.
    ZoomIn,
    /// `zoomOut`.
    ZoomOut,
    /// `togglefullscreen`.
    ToggleFullscreen,
    /// `windowMenu`.
    WindowMenu,
    /// `help`.
    Help,
}

impl MenuRole {
    /// The Electron role string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::About => "about",
            Self::Services => "services",
            Self::Hide => "hide",
            Self::HideOthers => "hideOthers",
            Self::Unhide => "unhide",
            Self::Quit => "quit",
            Self::Close => "close",
            Self::EditMenu => "editMenu",
            Self::ToggleDevTools => "toggleDevTools",
            Self::ResetZoom => "resetZoom",
            Self::ZoomIn => "zoomIn",
            Self::ZoomOut => "zoomOut",
            Self::ToggleFullscreen => "togglefullscreen",
            Self::WindowMenu => "windowMenu",
            Self::Help => "help",
        }
    }
}

/// What choosing an item does (TS `ApplicationMenuActions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    /// `checkForUpdates()`.
    CheckForUpdates,
    /// `deliverCommand(id)`.
    DeliverCommand(CommandId),
    /// `reload(ignoreCache)`.
    Reload {
        /// Force reload.
        ignore_cache: bool,
    },
}

/// TS `MenuClickEvent`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "mirrors Electron's click event")]
pub struct MenuClickEvent {
    /// `triggeredByAccelerator`.
    pub triggered_by_accelerator: bool,
    /// `metaKey`.
    pub meta_key: bool,
    /// `ctrlKey`.
    pub ctrl_key: bool,
    /// `altKey`.
    pub alt_key: bool,
    /// `shiftKey`.
    pub shift_key: bool,
}

/// TS `firedByShortcut`: an accelerator activation with a modifier held (Return in an open menu
/// has none).
#[must_use]
pub fn fired_by_shortcut(event: Option<&MenuClickEvent>) -> bool {
    let Some(event) = event else { return false };
    event.triggered_by_accelerator && (event.meta_key || event.ctrl_key || event.alt_key || event.shift_key)
}

/// TS `platformMenuAccelerator`.
#[must_use]
pub fn platform_menu_accelerator(binding: Option<&str>, platform: Platform) -> Option<String> {
    binding.filter(|binding| !binding.is_empty()).map(|binding| electron_accelerator_for_platform(binding, platform))
}

/// TS `parseMenuCommandIds`: the known command ids the renderer reports it can run now.
#[must_use]
pub fn parse_menu_command_ids(value: Option<&aiden_json::Value>) -> Option<Vec<CommandId>> {
    let items = value?.as_array()?;
    let mut out: Vec<CommandId> = Vec::new();
    for id in items.iter().filter_map(aiden_json::Value::as_str).filter_map(CommandId::parse) {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Some(out)
}

/// How a command item treats its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandItemMode {
    /// `commandItem`: the menu owns and registers the key.
    Registered,
    /// `shownItem`: the key is shown but left to the page (`registerAccelerator: false`).
    Shown,
}

/// One menu entry (a TS `MenuItemConstructorOptions` subset).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MenuNode {
    /// `label`.
    pub label: Option<String>,
    /// `role`.
    pub role: Option<MenuRole>,
    /// `type: "separator"`.
    pub separator: bool,
    /// `accelerator` as Electron spells it.
    pub accelerator: Option<String>,
    /// `registerAccelerator` (`Some(false)` for shown items).
    pub register_accelerator: Option<bool>,
    /// `enabled` (`None` is Electron's default, enabled).
    pub enabled: Option<bool>,
    /// The command a command item delivers.
    pub command: Option<(CommandId, CommandItemMode)>,
    /// A non-command click action.
    pub action: Option<MenuAction>,
    /// `submenu`.
    pub submenu: Option<Vec<MenuNode>>,
}

impl MenuNode {
    fn separator() -> Self {
        Self { separator: true, ..Self::default() }
    }

    fn role(role: MenuRole) -> Self {
        Self { role: Some(role), ..Self::default() }
    }

    fn submenu(label: &str, items: Vec<Self>) -> Self {
        Self { label: Some(label.to_owned()), submenu: Some(items), ..Self::default() }
    }

    /// `label ?? role`.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.label.as_deref().or_else(|| self.role.map(MenuRole::as_str))
    }

    /// The submenu entry named `name` (label or role).
    #[must_use]
    pub fn find<'a>(items: &'a [Self], name: &str) -> Option<&'a Self> {
        items.iter().find(|item| item.name() == Some(name))
    }

    /// Whether the item has a click handler.
    #[must_use]
    pub const fn clickable(&self) -> bool {
        self.command.is_some() || self.action.is_some()
    }

    /// TS `item.click(_, _, event)`: the action to run, if any. A shown item ignores a press its
    /// own (or a System Settings) shortcut fired.
    #[must_use]
    pub fn click(&self, event: Option<&MenuClickEvent>) -> Option<MenuAction> {
        if let Some((id, mode)) = self.command {
            if mode == CommandItemMode::Shown && fired_by_shortcut(event) {
                return None;
            }
            return Some(MenuAction::DeliverCommand(id));
        }
        self.action
    }
}

/// Inputs of TS `applicationMenuTemplate`.
pub struct MenuTemplateInput<'a> {
    /// Host platform.
    pub platform: Platform,
    /// The app menu label on macOS.
    pub app_name: &'a str,
    /// Effective chord of a command (`None` when unbound or absent).
    pub bindings: &'a dyn Fn(CommandId) -> Option<String>,
    /// Commands the renderer can run now; `None` until it says, when all are enabled.
    pub available: Option<&'a [CommandId]>,
}

/// TS `applicationMenuTemplate`.
#[must_use]
pub fn application_menu_template(input: &MenuTemplateInput<'_>) -> Vec<MenuNode> {
    let platform = input.platform;
    let darwin = platform == Platform::MacOs;
    let accelerator = |id: CommandId| platform_menu_accelerator((input.bindings)(id).as_deref(), platform);
    let command_item = |label: &str, id: CommandId| MenuNode {
        label: Some(label.to_owned()),
        accelerator: accelerator(id),
        command: Some((id, CommandItemMode::Registered)),
        ..MenuNode::default()
    };
    let shown_item = |label: &str, id: CommandId| MenuNode {
        label: Some(label.to_owned()),
        accelerator: accelerator(id),
        register_accelerator: Some(false),
        enabled: Some(input.available.is_none_or(|available| available.contains(&id))),
        command: Some((id, CommandItemMode::Shown)),
        ..MenuNode::default()
    };
    let action_item = |label: &str, accel: Option<&str>, action: MenuAction| MenuNode {
        label: Some(label.to_owned()),
        accelerator: accel.map(str::to_owned),
        action: Some(action),
        ..MenuNode::default()
    };

    let mut file_items = vec![
        command_item("New Chat", CommandId::ChatNew),
        command_item("New Chat in…", CommandId::ChatNewIn),
        command_item("Open Folder…", CommandId::WorkspaceOpenFolder),
        command_item("Open Workspace in Preferred Editor", CommandId::WorkspaceOpenPreferredEditor),
    ];
    if darwin {
        file_items.extend([MenuNode::separator(), MenuNode::role(MenuRole::Close)]);
    } else {
        file_items.extend([
            MenuNode::separator(),
            command_item("Settings…", CommandId::SettingsOpen),
            MenuNode::separator(),
            MenuNode::role(MenuRole::Quit),
        ]);
    }

    let mut template = Vec::new();
    if darwin {
        template.push(MenuNode::submenu(
            input.app_name,
            vec![
                MenuNode::role(MenuRole::About),
                action_item("Check for Updates…", None, MenuAction::CheckForUpdates),
                MenuNode::separator(),
                command_item("Command Palette…", CommandId::CommandPaletteToggle),
                command_item("Settings…", CommandId::SettingsOpen),
                MenuNode::separator(),
                MenuNode::role(MenuRole::Services),
                MenuNode::separator(),
                MenuNode::role(MenuRole::Hide),
                MenuNode::role(MenuRole::HideOthers),
                MenuNode::role(MenuRole::Unhide),
                MenuNode::separator(),
                MenuNode::role(MenuRole::Quit),
            ],
        ));
    }
    template.push(MenuNode::submenu("File", file_items));
    template.push(MenuNode::role(MenuRole::EditMenu));
    template.push(MenuNode::submenu(
        "View",
        vec![
            shown_item("Toggle Sidebar", CommandId::SidebarToggle),
            shown_item("Toggle Terminal", CommandId::TerminalToggle),
            shown_item("Toggle Environment", CommandId::EnvironmentToggle),
            MenuNode::separator(),
            shown_item("Focus Sidebar", CommandId::FocusSidebar),
            shown_item("Focus Conversation", CommandId::FocusChat),
            shown_item("Focus Side Panel", CommandId::FocusPanel),
            MenuNode::separator(),
            action_item("Reload", Some("CmdOrCtrl+R"), MenuAction::Reload { ignore_cache: false }),
            action_item("Force Reload", Some("CmdOrCtrl+Shift+R"), MenuAction::Reload { ignore_cache: true }),
            MenuNode::role(MenuRole::ToggleDevTools),
            MenuNode::separator(),
            MenuNode::role(MenuRole::ResetZoom),
            MenuNode::role(MenuRole::ZoomIn),
            MenuNode::role(MenuRole::ZoomOut),
            MenuNode::separator(),
            MenuNode::role(MenuRole::ToggleFullscreen),
        ],
    ));
    template.push(MenuNode::submenu(
        "Go",
        vec![
            shown_item("Back", CommandId::NavigateBack),
            shown_item("Forward", CommandId::NavigateForward),
            MenuNode::separator(),
            shown_item("Previous Chat", CommandId::ChatPrevious),
            shown_item("Next Chat", CommandId::ChatNext),
            shown_item("Search Chats…", CommandId::ChatSearch),
            MenuNode::separator(),
            shown_item("Bots", CommandId::BotsOpen),
            shown_item("Open a Bot…", CommandId::BotsSearch),
            shown_item("Scheduled", CommandId::ScheduledOpen),
            shown_item("Profile", CommandId::ProfileOpen),
        ],
    ));
    template.push(MenuNode::submenu(
        "Chat",
        vec![
            shown_item("Change Model…", CommandId::ModelChange),
            shown_item("Attach Files…", CommandId::ComposerAttach),
            shown_item("Find in Chat", CommandId::ChatFind),
            shown_item("Stop Reply", CommandId::ChatStop),
            MenuNode::separator(),
            shown_item("Rename…", CommandId::ChatRename),
            shown_item("Duplicate", CommandId::ChatDuplicate),
            shown_item("Fork…", CommandId::ChatFork),
            shown_item("Compact", CommandId::ChatCompact),
            shown_item("Export", CommandId::ChatExport),
            shown_item("Copy Last Reply", CommandId::ChatCopyLatest),
            shown_item("Copy Chat Link", CommandId::ChatCopyLink),
            shown_item("Chat Details", CommandId::ChatDetails),
            shown_item("Change Folder Access", CommandId::WorkspaceAccess),
            MenuNode::separator(),
            shown_item("Delete…", CommandId::ChatDelete),
        ],
    ));
    template.push(MenuNode::role(MenuRole::WindowMenu));
    if darwin {
        template.push(MenuNode {
            role: Some(MenuRole::Help),
            submenu: Some(vec![shown_item("Keyboard Shortcuts", CommandId::ShortcutsShow)]),
            ..MenuNode::default()
        });
    } else {
        template.push(MenuNode::submenu(
            "Help",
            vec![
                shown_item("Keyboard Shortcuts", CommandId::ShortcutsShow),
                command_item("Command Palette…", CommandId::CommandPaletteToggle),
                MenuNode::separator(),
                MenuNode::role(MenuRole::About),
            ],
        ));
    }
    template
}
