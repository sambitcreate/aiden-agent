//! The three keys of a message box: send, new line, and the other busy action
//! (`renderer/lib/composer-shortcuts.ts` and their entries in `renderer/shared/keybindings.ts`).
//!
//! They are the only commands whose key may be a bare Return ([`CommandScope::Composer`]), and the
//! message box that has focus reads them itself: the window's dispatch never runs them.

use crate::accelerator::{
    KeyboardEventLike, KeyboardPlatform, matches_accelerator_in, pretty_accelerator_for_platform,
};
use crate::command::{CommandCategory, CommandDefinition, CommandScope};
use crate::commands::CommandId;
use crate::overrides::EffectiveBindings;

/// `composer.submit` in the catalog.
pub(crate) const SUBMIT: CommandDefinition = CommandDefinition {
    id: CommandId::ComposerSubmit,
    title: "Send message",
    description: "Submit your prompt from the chat composer, Quick Chat, or side questions.",
    category: CommandCategory::Chat,
    keywords: &["send", "submit", "enter", "return", "message", "prompt", "composer"],
    default_binding: Some("Return"),
    default_enabled: None,
    scope: CommandScope::Composer,
    global: false,
    allow_in_editable: Some(true),
    allow_repeat: None,
    native_menu: None,
    requires_capability: None,
    palette_when_available: None,
    focus_area: None,
    show_in_palette: false,
    show_in_settings: true,
};

/// `composer.newline` in the catalog.
pub(crate) const NEWLINE: CommandDefinition = CommandDefinition {
    id: CommandId::ComposerNewline,
    title: "Insert new line",
    description: "Add a line break in the message box without sending.",
    category: CommandCategory::Chat,
    keywords: &["newline", "new line", "line break", "enter", "return", "composer"],
    default_binding: Some("Shift+Return"),
    default_enabled: None,
    scope: CommandScope::Composer,
    global: false,
    allow_in_editable: Some(true),
    allow_repeat: Some(true),
    native_menu: None,
    requires_capability: None,
    palette_when_available: None,
    focus_area: None,
    show_in_palette: false,
    show_in_settings: true,
};

/// `composer.submitAlternate` in the catalog.
pub(crate) const SUBMIT_ALTERNATE: CommandDefinition = CommandDefinition {
    id: CommandId::ComposerSubmitAlternate,
    title: "Alternate busy send",
    description: "Use the opposite queue or steer action while a reply is running.",
    category: CommandCategory::Chat,
    keywords: &["send", "busy", "queue", "steer", "alternate", "enter", "return", "composer"],
    default_binding: Some("Command+Return"),
    default_enabled: None,
    scope: CommandScope::Composer,
    global: false,
    allow_in_editable: Some(true),
    allow_repeat: None,
    native_menu: None,
    requires_capability: None,
    palette_when_available: None,
    focus_area: None,
    show_in_palette: false,
    show_in_settings: true,
};

/// What a key press means in a message box (TS `ComposerKeyAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComposerKeyAction {
    /// Send, with the saved busy action while a reply runs.
    Submit,
    /// Send with the other busy action; the same as [`Self::Submit`] when nothing runs.
    SubmitAlternate,
    /// Put a line break at the caret.
    Newline,
}

/// The keys the message boxes use now (TS `ComposerShortcutBindings`). `None` is a key the person
/// turned off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerShortcutBindings {
    /// `composer.submit`.
    pub submit: Option<String>,
    /// `composer.newline`.
    pub newline: Option<String>,
    /// `composer.submitAlternate`.
    pub submit_alternate: Option<String>,
}

impl Default for ComposerShortcutBindings {
    /// TS `DEFAULT_COMPOSER_SHORTCUT_BINDINGS`: Return, Shift+Return and Command+Return.
    fn default() -> Self {
        let catalog = |definition: &CommandDefinition| definition.default_binding.map(str::to_owned);
        Self { submit: catalog(&SUBMIT), newline: catalog(&NEWLINE), submit_alternate: catalog(&SUBMIT_ALTERNATE) }
    }
}

impl ComposerShortcutBindings {
    /// TS `resolveComposerShortcutBindings` for bindings that have loaded.
    #[must_use]
    pub fn from_effective(bindings: &EffectiveBindings) -> Self {
        let of = |id| bindings.get(id).filter(|binding| !binding.is_empty()).map(str::to_owned);
        Self {
            submit: of(CommandId::ComposerSubmit),
            newline: of(CommandId::ComposerNewline),
            submit_alternate: of(CommandId::ComposerSubmitAlternate),
        }
    }

    /// TS `matchComposerKeyAction`. A key that belongs to an input method (its text is still being
    /// composed) must not get here: the caller knows whether its field composes.
    #[must_use]
    pub fn action(&self, event: &KeyboardEventLike, platform: KeyboardPlatform) -> Option<ComposerKeyAction> {
        let pressed = |binding: &Option<String>| {
            binding
                .as_deref()
                .is_some_and(|binding| matches_accelerator_in(CommandScope::Composer, event, binding, platform))
        };
        if pressed(&self.submit_alternate) {
            return Some(ComposerKeyAction::SubmitAlternate);
        }
        if pressed(&self.submit) {
            return Some(ComposerKeyAction::Submit);
        }
        if pressed(&self.newline) {
            return Some(ComposerKeyAction::Newline);
        }
        // The default other action answers both ⌘Return and Ctrl+Return.
        let other_modifier = self.submit_alternate.as_deref() == SUBMIT_ALTERNATE.default_binding
            && event.key == "Enter"
            && (event.meta_key || event.ctrl_key)
            && !event.alt_key
            && !event.shift_key;
        other_modifier.then_some(ComposerKeyAction::SubmitAlternate)
    }

    /// The label of a key that is on, for a hint that names it.
    #[must_use]
    pub fn label(binding: Option<&str>, platform: KeyboardPlatform) -> Option<String> {
        binding.filter(|b| !b.is_empty()).map(|b| pretty_accelerator_for_platform(Some(b), platform))
    }
}
