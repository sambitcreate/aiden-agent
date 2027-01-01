//! Command definition types (TS `CommandDefinition` and friends).

use crate::commands::{COMMANDS, CommandId};

/// An app capability a command can depend on: a Studio, design mode, or its live app frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CommandCapability {
    /// `createImages` (the Images studio).
    CreateImages,
    /// `designMode`.
    DesignMode,
    /// `designLive`.
    DesignLive,
}

impl CommandCapability {
    /// The TS string id.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CreateImages => "createImages",
            Self::DesignMode => "designMode",
            Self::DesignLive => "designLive",
        }
    }
}

/// TS `CommandCategory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandCategory {
    /// `Aiden`.
    Aiden,
    /// `Chat`.
    Chat,
    /// `Navigate`.
    Navigate,
    /// `Tools`.
    Tools,
    /// `Settings`.
    Settings,
}

/// TS `CommandScope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandScope {
    /// `global`.
    Global,
    /// `app`.
    App,
    /// `chat`.
    Chat,
    /// `fileEditor`.
    FileEditor,
    /// `composer`: a message box that has focus. The only scope whose key may be a bare Return.
    Composer,
}

impl CommandScope {
    /// Whether a key of this scope may be Return without a modifier (TS `allowBareReturn`).
    #[must_use]
    pub const fn allows_bare_return(self) -> bool {
        matches!(self, Self::Composer)
    }
}

/// TS `focusArea`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusArea {
    /// `designCanvas`.
    DesignCanvas,
}

/// TS `CommandDefinition`. Optional TS fields stay `Option` so `undefined` and `false` differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandDefinition {
    /// Command id.
    pub id: CommandId,
    /// Title.
    pub title: &'static str,
    /// Description.
    pub description: &'static str,
    /// Category.
    pub category: CommandCategory,
    /// Search keywords.
    pub keywords: &'static [&'static str],
    /// Catalog default chord (`None` is TS `null`).
    pub default_binding: Option<&'static str>,
    /// `defaultEnabled`.
    pub default_enabled: Option<bool>,
    /// Scope.
    pub scope: CommandScope,
    /// Registered as an OS-wide global shortcut.
    pub global: bool,
    /// `allowInEditable`.
    pub allow_in_editable: Option<bool>,
    /// `allowRepeat`.
    pub allow_repeat: Option<bool>,
    /// `nativeMenu`.
    pub native_menu: Option<bool>,
    /// `requiresCapability`.
    pub requires_capability: Option<CommandCapability>,
    /// `paletteWhenAvailable`.
    pub palette_when_available: Option<bool>,
    /// `focusArea`.
    pub focus_area: Option<FocusArea>,
    /// `showInPalette`.
    pub show_in_palette: bool,
    /// `showInSettings`.
    pub show_in_settings: bool,
}

/// TS `COMMAND_BY_ID[id]`.
#[must_use]
pub fn command(id: CommandId) -> &'static CommandDefinition {
    COMMANDS.iter().find(|definition| definition.id == id).unwrap_or(&COMMANDS[0])
}

/// TS `isCommandId`.
#[must_use]
pub fn is_command_id(value: &str) -> bool {
    CommandId::parse(value).is_some()
}

impl std::fmt::Display for CommandId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
