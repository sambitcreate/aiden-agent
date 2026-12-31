//! The 73 command ids, chords, overrides v1, conflicts, the menu model and dispatch.
//!
//! Tier 3 headless crate (docs/plans/rust-rune-port-plan.md, section 2.2). A port of
//! `renderer/shared/keybindings.ts`, `main/services/application-menu-core.ts`,
//! `renderer/lib/command-system-core.ts` and `renderer/lib/sidebar-chat-shortcuts.ts`.
//! The keyboard platform is always an input (D21).

#![forbid(unsafe_code)]

pub mod accelerator;
pub mod built_in_keys;
pub mod chat_shortcuts;
pub mod command;
pub mod commands;
pub mod composer_shortcuts;
pub mod dispatch;
pub mod menu;
pub mod overrides;
pub mod shortcut_sheet;
pub mod studio;
pub mod surface;

pub use accelerator::{
    KeyboardEventLike, KeyboardPlatform, NavigatorLike, accelerator_from_keyboard_event,
    accelerator_from_keyboard_event_in, accelerator_to_xdg_portal_trigger, aria_key_shortcut_for_platform,
    detected_keyboard_platform, electron_accelerator_for_platform, matches_accelerator, matches_accelerator_in,
    normalize_accelerator, normalize_accelerator_in, pretty_accelerator_for_platform,
};
pub use built_in_keys::{BUILT_IN_KEYS, BuiltInKey, BuiltInKeySection, OTHER_MODELS_SHORTCUT, v0_1_built_in_keys};
pub use command::{
    CommandCapability, CommandCategory, CommandDefinition, CommandScope, FocusArea, command, is_command_id,
};
pub use commands::{COMMAND_IDS, COMMANDS, CommandId};
pub use composer_shortcuts::{ComposerKeyAction, ComposerShortcutBindings};
pub use overrides::*;
pub use shortcut_sheet::{ShortcutSheetRow, ShortcutSheetSection, shortcut_sheet};
pub use studio::{StudioFeature, is_studio_path, studio_feature_for_path};
pub use surface::{CommandSurface, V0_1_COMMANDS};
