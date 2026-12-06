//! Built-in (non-customizable) keyboard shortcuts (port of `renderer/shared/built-in-keys.ts`).
//!
//! Keys that work everywhere and cannot be changed in Settings: they do not use a modifier, or
//! only act in one place (an approval card, Find in chat). The `⌘/` list and Settings → Keyboard
//! shortcuts both read them from here.

use crate::command::CommandCapability;

/// Opens the model list from the composer's model popover. Not `⇧⌘M`: that is Change model (the
/// command palette), which the app catches first.
pub const OTHER_MODELS_SHORTCUT: &str = "Command+L";

/// TS `BuiltInKeySection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltInKeySection {
    MovingAround,
    InAChat,
    DesignCanvas,
}

impl BuiltInKeySection {
    /// The display heading.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MovingAround => "Moving around",
            Self::InAChat => "In a chat",
            Self::DesignCanvas => "Design canvas",
        }
    }
}

/// TS `BuiltInKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltInKey {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// Accelerator strings, shown with `pretty_accelerator_for_platform` in order.
    pub keys: &'static [&'static str],
    /// Another way to do the same, shown after "or".
    pub also_keys: &'static [&'static str],
    pub section: BuiltInKeySection,
    /// Listed only while this capability is on (design mode is experimental).
    pub requires_capability: Option<CommandCapability>,
}

/// Built-in shortcuts matching `BUILT_IN_KEYS` in `renderer/shared/built-in-keys.ts`.
pub const BUILT_IN_KEYS: &[BuiltInKey] = &[
    BuiltInKey {
        id: "areas",
        title: "Next / previous area",
        description: "Sidebar, conversation, message box and side panel.",
        keys: &["F6", "Shift+F6"],
        also_keys: &[],
        section: BuiltInKeySection::MovingAround,
        requires_capability: None,
    },
    BuiltInKey {
        id: "rows",
        title: "Move through the sidebar",
        description: "Chats or Bots; Home and End jump to the first and last. Type a title's first letters to go to it.",
        keys: &["Up", "Down"],
        also_keys: &[],
        section: BuiltInKeySection::MovingAround,
        requires_capability: None,
    },
    BuiltInKey {
        id: "select-rows",
        title: "Select several chats",
        description: "In the sidebar, from the focused chat. ⌘-click (Ctrl-click on Linux) adds or removes one, Shift-click selects a run, Esc clears.",
        keys: &["Shift+Up", "Shift+Down"],
        also_keys: &[],
        section: BuiltInKeySection::MovingAround,
        requires_capability: None,
    },
    BuiltInKey {
        id: "folders",
        title: "Close / open a project folder",
        description: "In the sidebar; ← on a chat goes to its folder.",
        keys: &["Left", "Right"],
        also_keys: &[],
        section: BuiltInKeySection::MovingAround,
        requires_capability: None,
    },
    BuiltInKey {
        id: "row-menu",
        title: "Open a row's or message's menu",
        description: "The same menu as a right-click. The Menu key works too.",
        keys: &["Shift+F10"],
        also_keys: &[],
        section: BuiltInKeySection::MovingAround,
        requires_capability: None,
    },
    BuiltInKey {
        id: "dismiss",
        title: "Close a menu, dialog or Find",
        description: "Focus goes back to where it was. In the message box, Esc stops the reply.",
        keys: &["Escape"],
        also_keys: &[],
        section: BuiltInKeySection::MovingAround,
        requires_capability: None,
    },
    BuiltInKey {
        id: "send",
        title: "Send / new line",
        description: "In the message box.",
        keys: &["Return", "Shift+Return"],
        also_keys: &[],
        section: BuiltInKeySection::InAChat,
        requires_capability: None,
    },
    BuiltInKey {
        id: "slash",
        title: "Slash commands",
        description: "Type / at the start of the message box.",
        keys: &["/"],
        also_keys: &[],
        section: BuiltInKeySection::InAChat,
        requires_capability: None,
    },
    BuiltInKey {
        id: "mention",
        title: "Mention a workspace file",
        description: "Type @ in the message box; Return or Tab adds it as a chip, Backspace at the start removes the last one.",
        keys: &["@"],
        also_keys: &[],
        section: BuiltInKeySection::InAChat,
        requires_capability: None,
    },
    BuiltInKey {
        id: "edit-last",
        title: "Browse sent message history",
        description: "In an empty message box, shows earlier prompts with each paired reply; Down steps back, Return keeps the prompt, Esc restores the box, and Option+Return (Alt+Enter off macOS) edits a settled turn in a fork.",
        keys: &["Up", "Down"],
        also_keys: &[],
        section: BuiltInKeySection::InAChat,
        requires_capability: None,
    },
    BuiltInKey {
        id: "replies",
        title: "Previous / next reply",
        description: "From the conversation or an empty message box.",
        keys: &["Alt+Up", "Alt+Down"],
        also_keys: &[],
        section: BuiltInKeySection::InAChat,
        requires_capability: None,
    },
    BuiltInKey {
        id: "find-step",
        title: "Next / previous match",
        description: "While Find in chat is open.",
        keys: &["Return", "Shift+Return"],
        also_keys: &["Command+G", "Command+Shift+G"],
        section: BuiltInKeySection::InAChat,
        requires_capability: None,
    },
    BuiltInKey {
        id: "allow",
        title: "Allow once",
        description: "While an approval is waiting and the message box is empty.",
        keys: &["Command+Return"],
        also_keys: &[],
        section: BuiltInKeySection::InAChat,
        requires_capability: None,
    },
    BuiltInKey {
        id: "deny",
        title: "Deny",
        description: "Turn down the waiting approval, under the same conditions as Allow once.",
        keys: &["Command+Backspace"],
        also_keys: &[],
        section: BuiltInKeySection::InAChat,
        requires_capability: None,
    },
    BuiltInKey {
        id: "model-row-actions",
        title: "Pin a model",
        description: "On the highlighted model in a model list; pressed again, unpins it.",
        keys: &["Command+Shift+P"],
        also_keys: &[],
        section: BuiltInKeySection::InAChat,
        requires_capability: None,
    },
    BuiltInKey {
        id: "agent-slider",
        title: "Move the Agent Slider",
        description: "With the slider focused in the model popover; skips stops that can't run, and Home and End go to the first and last. Typing a letter opens the model list with it filled in.",
        keys: &["Left", "Right"],
        also_keys: &[],
        section: BuiltInKeySection::InAChat,
        requires_capability: None,
    },
    BuiltInKey {
        id: "agent-slider-other-models",
        title: "Other models",
        description: "In the model popover, opens the full model list.",
        keys: &[OTHER_MODELS_SHORTCUT],
        also_keys: &[],
        section: BuiltInKeySection::InAChat,
        requires_capability: None,
    },
    BuiltInKey {
        id: "canvas-tools",
        title: "Select / Hand tool",
        description: "On the design canvas, with the canvas focused.",
        keys: &["V", "H"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-note",
        title: "Add a note",
        description: "In the middle of the view, ready to type.",
        keys: &["N"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-draw",
        title: "Text / Frame tool",
        description: "Click to place, or drag to size. Each drawing tool goes back to Select once it has made something.",
        keys: &["T", "F"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-shapes",
        title: "Rectangle / Oval tool",
        description: "Drag to draw; Shift keeps it square or round.",
        keys: &["R", "O"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-lines",
        title: "Line / Arrow tool",
        description: "Drag between two points; an end dropped on a frame stays joined to it. Shift keeps 45° steps.",
        keys: &["L", "Shift+L"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-pencil",
        title: "Pencil / Pen tool",
        description: "The pen clicks corners and drags curves; Return, Esc or a double-click finishes.",
        keys: &["P", "Shift+P"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-format",
        title: "Bold / Italic / Underline",
        description: "Formats the selected words in a note or text item; links, lists, size and colours are on its formatting bar.",
        keys: &["Command+B", "Command+I", "Command+U"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-comment",
        title: "Comment tool",
        description: "Click an element of a page, a frame or the canvas to comment. Alt picks the element's parent; Esc leaves.",
        keys: &["C"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-inspect",
        title: "Inspect tool",
        description: "Point at an element of a live frame to read its sizes, type, spacing and colours. Shift-click adds it to your message; ⌥ measures; ⌥S keeps it. Esc leaves.",
        keys: &["X"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignLive),
    },
    BuiltInKey {
        id: "canvas-keep-measure",
        title: "Keep a measurement",
        description: "With Inspect measuring, keeps it on the frame. Its label opens it to remove.",
        keys: &["Alt+S"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignLive),
    },
    BuiltInKey {
        id: "canvas-tidy",
        title: "Tidy up",
        description: "Lays out the selection, or the page, the way Aiden's arrange does. Locked frames stay.",
        keys: &["Shift+T"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignLive),
    },
    BuiltInKey {
        id: "canvas-copy-image",
        title: "Copy as image",
        description: "The selection as drawn, or the whole view. Nothing is saved to a file.",
        keys: &["Command+Shift+C"],
        also_keys: &["Command+Alt+Shift+C"],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignLive),
    },
    BuiltInKey {
        id: "canvas-rename",
        title: "Rename the selected frame",
        description: "Or double-click its title. Return keeps the name, Esc cancels.",
        keys: &["F2"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-side-panel",
        title: "Show / hide the side panel",
        description: "Properties, Layers and Code. In Layers, Option+Up and Option+Down reorder, or Space on a row's grip picks it up; F2 renames.",
        keys: &["I"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-present",
        title: "Next / previous frame while presenting",
        description: "Space and Enter also go on, Home and End jump to the first and last frame, Esc stops presenting.",
        keys: &["Right", "Left"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-undo",
        title: "Undo / redo on the canvas",
        description: "Moves, edits, pages and renames.",
        keys: &["Command+Z", "Command+Shift+Z"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-duplicate",
        title: "Duplicate / remove the selection",
        description: "Delete works as well as Backspace.",
        keys: &["Command+D", "Backspace"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-duplicate-page",
        title: "Duplicate a live page as a variant",
        description: "With one live app frame selected, copies its page file as name-v2.",
        keys: &["Command+D"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignLive),
    },
    BuiltInKey {
        id: "canvas-fit",
        title: "Fit everything / the selection",
        description: "⇧0 resets the zoom; + and - zoom in and out; M shows the minimap.",
        keys: &["Shift+1", "Shift+2"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
    BuiltInKey {
        id: "canvas-enter",
        title: "Enter / leave a page frame",
        description: "Keys typed inside an entered page stay with that page. Return on text or a shape edits its words.",
        keys: &["Return", "Escape"],
        also_keys: &[],
        section: BuiltInKeySection::DesignCanvas,
        requires_capability: Some(CommandCapability::DesignMode),
    },
];

/// Built-in keys active for the v0.1 surface (no `DesignMode` or `DesignLive` capability).
#[must_use]
pub fn v0_1_built_in_keys() -> Vec<&'static BuiltInKey> {
    BUILT_IN_KEYS.iter().filter(|k| k.requires_capability.is_none()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_keys_match_sections_and_v0_1_filter() {
        assert_eq!(BUILT_IN_KEYS.len(), 37);
        assert_eq!(v0_1_built_in_keys().len(), 17);
        assert!(v0_1_built_in_keys().iter().all(|k| k.requires_capability.is_none()));
        assert_eq!(OTHER_MODELS_SHORTCUT, "Command+L");
    }
}
