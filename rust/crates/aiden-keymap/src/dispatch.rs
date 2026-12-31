//! Key dispatch and palette listing (TS `renderer/lib/command-system-core.ts`).

use crate::accelerator::{KeyboardEventLike, KeyboardPlatform, accelerator_from_keyboard_event, normalize_accelerator};
use crate::command::{CommandCapability, CommandDefinition, CommandScope, FocusArea};
use crate::commands::{COMMANDS, CommandId};
use crate::overrides::EffectiveBindings;
use crate::studio::is_studio_path;

/// TS `CommandDispatchContext`. A trait so page-dependent fields are read lazily: a key that
/// matches no binding never asks for `editable`, `file_editor`, `terminal` or `modal`.
pub trait CommandDispatchContext {
    /// Focus is in an editable control.
    fn editable(&self) -> bool;
    /// Focus is in the file editor.
    fn file_editor(&self) -> bool;
    /// Focus is in the terminal.
    fn terminal(&self) -> bool;
    /// A modal is open.
    fn modal(&self) -> bool;
    /// The command palette is open.
    fn palette_open(&self) -> bool;
    /// IME composition is active.
    fn composing(&self) -> bool;
    /// The key is auto-repeating.
    fn repeat(&self) -> bool;
    /// Something already handled the event.
    fn default_prevented(&self) -> bool;
    /// A shortcut recorder is capturing keys.
    fn recording(&self) -> bool;
    /// Focus is in the design canvas region (not a text field, or in its find field).
    fn design_canvas(&self) -> bool;
}

/// A plain-data [`CommandDispatchContext`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "mirrors the TS context record")]
pub struct DispatchFlags {
    /// See [`CommandDispatchContext::editable`].
    pub editable: bool,
    /// See [`CommandDispatchContext::file_editor`].
    pub file_editor: bool,
    /// See [`CommandDispatchContext::terminal`].
    pub terminal: bool,
    /// See [`CommandDispatchContext::modal`].
    pub modal: bool,
    /// See [`CommandDispatchContext::palette_open`].
    pub palette_open: bool,
    /// See [`CommandDispatchContext::composing`].
    pub composing: bool,
    /// See [`CommandDispatchContext::repeat`].
    pub repeat: bool,
    /// See [`CommandDispatchContext::default_prevented`].
    pub default_prevented: bool,
    /// See [`CommandDispatchContext::recording`].
    pub recording: bool,
    /// See [`CommandDispatchContext::design_canvas`].
    pub design_canvas: bool,
}

impl CommandDispatchContext for DispatchFlags {
    fn editable(&self) -> bool {
        self.editable
    }
    fn file_editor(&self) -> bool {
        self.file_editor
    }
    fn terminal(&self) -> bool {
        self.terminal
    }
    fn modal(&self) -> bool {
        self.modal
    }
    fn palette_open(&self) -> bool {
        self.palette_open
    }
    fn composing(&self) -> bool {
        self.composing
    }
    fn repeat(&self) -> bool {
        self.repeat
    }
    fn default_prevented(&self) -> bool {
        self.default_prevented
    }
    fn recording(&self) -> bool {
        self.recording
    }
    fn design_canvas(&self) -> bool {
        self.design_canvas
    }
}

/// TS `CommandExecutionContext`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "mirrors the TS context record")]
pub struct CommandExecutionContext {
    /// An application-modal flow (shortcut recording, a native dialog) is running.
    pub application_modal: bool,
    /// A dialog is open.
    pub dialog_open: bool,
    /// The open dialog is not the palette.
    pub foreign_dialog: bool,
    /// The palette is open.
    pub palette_open: bool,
}

/// TS `commandExecutionAllowed`.
#[must_use]
pub fn command_execution_allowed(command_id: CommandId, context: &CommandExecutionContext) -> bool {
    if context.application_modal {
        return false;
    }
    if !context.dialog_open {
        return true;
    }
    command_id == CommandId::CommandPaletteToggle && context.palette_open && !context.foreign_dialog
}

/// TS `workspaceCommandVisibility`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceCommandVisibility {
    /// Environment commands have a mounted surface.
    pub environment: bool,
    /// Terminal commands have a mounted surface.
    pub terminal: bool,
}

/// TS `workspaceCommandVisibility`.
#[must_use]
pub fn workspace_command_visibility(pathname: &str) -> WorkspaceCommandVisibility {
    let bot_chat = pathname.strip_prefix("/bots/").is_some_and(|rest| {
        let parts: Vec<&str> = rest.split('/').collect();
        parts.len() == 3 && !parts[0].is_empty() && parts[1] == "chat" && !parts[2].is_empty()
    });
    WorkspaceCommandVisibility {
        environment: pathname != "/settings" && !is_studio_path(pathname),
        terminal: pathname == "/" || pathname.starts_with("/chat/") || bot_chat,
    }
}

/// TS `resolveCommandForKeyEvent`: the first command in catalog order whose chord matches and
/// whose scope the context allows.
#[must_use]
pub fn resolve_command_for_key_event(
    event: &KeyboardEventLike,
    bindings: &EffectiveBindings,
    context: &dyn CommandDispatchContext,
    platform: KeyboardPlatform,
) -> Option<CommandId> {
    if context.default_prevented() || context.composing() || context.recording() {
        return None;
    }
    let pressed = accelerator_from_keyboard_event(event, platform);
    for definition in &COMMANDS {
        // A message box runs its own keys (`ComposerShortcutBindings::action`).
        if definition.global || definition.scope == CommandScope::Composer {
            continue;
        }
        if definition.focus_area == Some(FocusArea::DesignCanvas) && !context.design_canvas() {
            continue;
        }
        let Some(binding) = bindings.get(definition.id).filter(|binding| !binding.is_empty()) else { continue };
        if pressed != normalize_accelerator(binding) {
            continue;
        }
        if context.repeat() && definition.allow_repeat != Some(true) {
            continue;
        }
        if context.modal() && (definition.id != CommandId::CommandPaletteToggle || !context.palette_open()) {
            continue;
        }
        if context.terminal() && definition.id != CommandId::TerminalToggle {
            continue;
        }
        if definition.scope == CommandScope::FileEditor && !context.file_editor() {
            continue;
        }
        if context.editable() && definition.allow_in_editable != Some(true) {
            continue;
        }
        return Some(definition.id);
    }
    None
}

/// Which capabilities are on, for [`palette_commands`] (missing means off).
pub trait CapabilitySet {
    /// Whether `capability` is on.
    fn has(&self, capability: CommandCapability) -> bool;
}

impl CapabilitySet for [(CommandCapability, bool)] {
    fn has(&self, capability: CommandCapability) -> bool {
        self.iter().any(|(c, on)| *c == capability && *on)
    }
}

impl<const N: usize> CapabilitySet for [(CommandCapability, bool); N] {
    fn has(&self, capability: CommandCapability) -> bool {
        self.as_slice().has(capability)
    }
}

/// TS `paletteCommands`: gated commands are absent (not disabled); commands that belong to what
/// is on screen are absent while nothing handles them.
pub fn palette_commands(
    capabilities: &(impl CapabilitySet + ?Sized),
    available: impl Fn(CommandId) -> bool,
) -> Vec<&'static CommandDefinition> {
    COMMANDS
        .iter()
        .filter(|definition| {
            definition.show_in_palette
                && definition.requires_capability.is_none_or(|capability| capabilities.has(capability))
                && (definition.palette_when_available != Some(true) || available(definition.id))
        })
        .collect()
}
