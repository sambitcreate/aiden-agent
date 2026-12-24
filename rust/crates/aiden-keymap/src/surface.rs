//! The v0.1 command surface filter: commands with no v0.1 surface are removed from menus, the
//! Shortcuts list and dispatch. Binding rules and the persisted document are untouched, so the
//! shared settings file stays Electron-compatible.

use crate::command::{CommandDefinition, command};
use crate::commands::{COMMANDS, CommandId};
use crate::menu::MenuNode;

/// The commands that have a surface in v0.1 (master plan, w1-shell-core scope).
pub const V0_1_COMMANDS: [CommandId; 29] = [
    CommandId::ChatNew,
    CommandId::ChatPrevious,
    CommandId::ChatNext,
    CommandId::ChatJump1,
    CommandId::ChatJump2,
    CommandId::ChatJump3,
    CommandId::ChatJump4,
    CommandId::ChatJump5,
    CommandId::ChatJump6,
    CommandId::ChatJump7,
    CommandId::ChatJump8,
    CommandId::ChatJump9,
    CommandId::SidebarToggle,
    CommandId::NavigateBack,
    CommandId::NavigateForward,
    CommandId::SettingsOpen,
    CommandId::ChatStop,
    CommandId::ChatRename,
    CommandId::ChatDelete,
    CommandId::FocusSidebar,
    CommandId::FocusChat,
    CommandId::ShortcutsShow,
    CommandId::ModelChange,
    CommandId::ComposerAttach,
    CommandId::AgentSliderPrevious,
    CommandId::AgentSliderNext,
    CommandId::WorkspaceOpenFolder,
    CommandId::WorkspaceOpenPreferredEditor,
    CommandId::ChatNewIn,
];

/// The commands that have a surface in v0.2 (v0.1 plus Environment, Quick View, Terminal, Command Palette, Workspace settings, Quick Chat, Find in chat, and chat fork/copy/export).
pub const V0_2_COMMANDS: [CommandId; 47] = [
    CommandId::ChatNew,
    CommandId::ChatPrevious,
    CommandId::ChatNext,
    CommandId::ChatJump1,
    CommandId::ChatJump2,
    CommandId::ChatJump3,
    CommandId::ChatJump4,
    CommandId::ChatJump5,
    CommandId::ChatJump6,
    CommandId::ChatJump7,
    CommandId::ChatJump8,
    CommandId::ChatJump9,
    CommandId::SidebarToggle,
    CommandId::NavigateBack,
    CommandId::NavigateForward,
    CommandId::SettingsOpen,
    CommandId::ChatStop,
    CommandId::ChatRename,
    CommandId::ChatDuplicate,
    CommandId::ChatExport,
    CommandId::ChatFork,
    CommandId::ChatCopyLatest,
    CommandId::ChatCopyLink,
    CommandId::ChatFind,
    CommandId::ChatDelete,
    CommandId::FocusSidebar,
    CommandId::FocusChat,
    CommandId::ShortcutsShow,
    CommandId::ModelChange,
    CommandId::ComposerAttach,
    CommandId::AgentSliderPrevious,
    CommandId::AgentSliderNext,
    CommandId::WorkspaceOpenFolder,
    CommandId::WorkspaceOpenPreferredEditor,
    CommandId::WorkspaceSettings,
    CommandId::ChatNewIn,
    CommandId::EnvironmentToggle,
    CommandId::QuickViewToggle,
    CommandId::TerminalToggle,
    CommandId::CommandPaletteToggle,
    CommandId::ChatSearch,
    CommandId::ProviderManage,
    CommandId::SettingsSearch,
    CommandId::QuickChatToggle,
    // NOTE R-sched-A2: Go → Scheduled opens the Scheduled tasks view.
    CommandId::ScheduledOpen,
    CommandId::SubagentsToggleTray,
    CommandId::ToolsSubagents,
];

/// Which commands have a surface in this build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSurface {
    commands: Vec<CommandId>,
}

impl CommandSurface {
    /// The v0.1 surface.
    #[must_use]
    pub fn v0_1() -> Self {
        Self { commands: V0_1_COMMANDS.to_vec() }
    }

    /// The v0.2 surface.
    #[must_use]
    pub fn v0_2() -> Self {
        Self { commands: V0_2_COMMANDS.to_vec() }
    }

    /// Every command (the Electron app's surface).
    #[must_use]
    pub fn full() -> Self {
        Self { commands: COMMANDS.iter().map(|definition| definition.id).collect() }
    }

    /// Whether `id` has a surface.
    #[must_use]
    pub fn has(&self, id: CommandId) -> bool {
        self.commands.contains(&id)
    }

    /// The Settings → Keyboard Shortcuts list: `showInSettings` commands with a surface, in
    /// catalog order.
    #[must_use]
    pub fn shortcuts_list(&self) -> Vec<&'static CommandDefinition> {
        COMMANDS.iter().filter(|definition| definition.show_in_settings && self.has(definition.id)).collect()
    }

    /// Whether dispatch may run `id` (a resolved command without a surface is dropped).
    #[must_use]
    pub fn dispatchable(&self, id: CommandId) -> bool {
        self.has(id) && !command(id).global
    }

    /// Remove command items with no surface, then tidy separators and drop emptied submenus.
    #[must_use]
    pub fn filter_menu(&self, template: Vec<MenuNode>) -> Vec<MenuNode> {
        let mut out: Vec<MenuNode> = Vec::new();
        for mut node in template {
            if let Some((id, _)) = node.command
                && !self.has(id)
            {
                continue;
            }
            if let Some(items) = node.submenu.take() {
                let had_items = !items.is_empty();
                let filtered = self.filter_menu(items);
                if had_items && filtered.iter().all(|item| item.separator) {
                    continue;
                }
                node.submenu = Some(filtered);
            }
            if node.separator && out.last().is_none_or(|last| last.separator) {
                continue;
            }
            out.push(node);
        }
        while out.last().is_some_and(|last| last.separator) {
            out.pop();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use aiden_core::Platform;

    use super::*;
    use crate::menu::{MenuTemplateInput, application_menu_template};

    fn command_ids(items: &[MenuNode], out: &mut Vec<CommandId>) {
        for item in items {
            out.extend(item.command.map(|(id, _)| id));
            if let Some(submenu) = &item.submenu {
                command_ids(submenu, out);
            }
        }
    }

    fn no_stray_separators(items: &[MenuNode]) {
        assert!(!items.first().is_some_and(|i| i.separator) && !items.last().is_some_and(|i| i.separator));
        assert!(items.windows(2).all(|pair| !(pair[0].separator && pair[1].separator)));
        for item in items {
            if let Some(submenu) = &item.submenu {
                no_stray_separators(submenu);
            }
        }
    }

    #[test]
    fn v0_1_menus_keep_only_commands_with_a_surface() {
        let surface = CommandSurface::v0_1();
        for platform in [Platform::MacOs, Platform::Linux] {
            let bindings = |id: CommandId| command(id).default_binding.map(str::to_owned);
            let full = application_menu_template(&MenuTemplateInput {
                platform,
                app_name: "Aiden",
                bindings: &bindings,
                available: None,
            });
            let mut before = Vec::new();
            command_ids(&full, &mut before);
            let filtered = surface.filter_menu(full);
            let mut after = Vec::new();
            command_ids(&filtered, &mut after);
            assert!(after.iter().all(|id| surface.has(*id)), "{after:?}");
            let expected: Vec<CommandId> = before.into_iter().filter(|id| surface.has(*id)).collect();
            assert_eq!(after, expected, "nothing with a surface is dropped");
            no_stray_separators(&filtered);
            assert!(after.contains(&CommandId::ChatNew) && after.contains(&CommandId::ShortcutsShow));
            assert!(!after.contains(&CommandId::TerminalToggle) && !after.contains(&CommandId::BotsOpen));
        }
    }

    #[test]
    fn v0_1_shortcuts_list_and_dispatch_drop_commands_without_a_surface() {
        let surface = CommandSurface::v0_1();
        let listed: Vec<CommandId> = surface.shortcuts_list().iter().map(|d| d.id).collect();
        for definition in &COMMANDS {
            let expected = definition.show_in_settings && surface.has(definition.id);
            assert_eq!(listed.contains(&definition.id), expected, "{}", definition.id);
        }
        assert!(!surface.dispatchable(CommandId::TerminalToggle));
        assert!(!surface.dispatchable(CommandId::QuickChatToggle));
        assert!(surface.dispatchable(CommandId::ChatJump9));
        assert_eq!(
            CommandSurface::full().shortcuts_list().len(),
            COMMANDS.iter().filter(|d| d.show_in_settings).count()
        );
    }
}
