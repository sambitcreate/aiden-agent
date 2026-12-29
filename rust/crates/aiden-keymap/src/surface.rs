//! The command surface: commands a program has no surface for never run there. The desktop app has
//! them all ([`CommandSurface::full`]). Binding rules and the persisted document are untouched, so
//! the shared settings file stays Electron-compatible.

use crate::commands::{COMMANDS, CommandId};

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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_full_surface_has_every_command_and_v0_1_its_own() {
        let first = CommandSurface::v0_1();
        for definition in &COMMANDS {
            assert!(CommandSurface::full().has(definition.id), "{}", definition.id);
            assert_eq!(first.has(definition.id), V0_1_COMMANDS.contains(&definition.id), "{}", definition.id);
        }
        assert!(first.has(CommandId::ChatJump9) && !first.has(CommandId::TerminalToggle));
    }
}
