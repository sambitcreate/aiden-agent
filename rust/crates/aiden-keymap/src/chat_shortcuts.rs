//! Sidebar chat shortcuts (TS `renderer/lib/sidebar-chat-shortcuts.ts`).

use crate::accelerator::KeyboardPlatform;

/// TS `COMMAND_CHAT_SHORTCUT_LIMIT`.
pub const COMMAND_CHAT_SHORTCUT_LIMIT: usize = 9;
/// TS `COMMAND_CHAT_SHORTCUT_REVEAL_MS`.
pub const COMMAND_CHAT_SHORTCUT_REVEAL_MS: u64 = 500;

fn event_modifier_for_accelerator_part(part: &str, platform: KeyboardPlatform) -> Option<&'static str> {
    let darwin = platform == KeyboardPlatform::Darwin;
    match part {
        "Command" => Some(if darwin { "Meta" } else { "Control" }),
        "Control" => Some(if darwin { "Control" } else { "Meta" }),
        "Alt" => Some("Alt"),
        "Shift" => Some("Shift"),
        _ => None,
    }
}

/// TS `SidebarChatShortcut`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarChatShortcut<T> {
    /// The chat.
    pub chat: T,
    /// Its digit (1-9).
    pub number: usize,
}

/// TS `createSidebarChatShortcutAssignments`: digits follow the canonical section order and are
/// never re-sorted here.
pub fn create_sidebar_chat_shortcut_assignments<'a, T: Clone + 'a>(
    sections: impl IntoIterator<Item = &'a [T]>,
) -> Vec<SidebarChatShortcut<T>> {
    let mut assignments = Vec::new();
    for section in sections {
        for chat in section {
            assignments.push(SidebarChatShortcut { chat: chat.clone(), number: assignments.len() + 1 });
            if assignments.len() == COMMAND_CHAT_SHORTCUT_LIMIT {
                return assignments;
            }
        }
    }
    assignments
}

/// TS `sidebarChatNavigationTargets`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatNavigationTargets<'a, T> {
    /// The chat above the active one.
    pub previous: Option<&'a T>,
    /// The chat below the active one.
    pub next: Option<&'a T>,
}

/// Anything with a chat id (TS `T extends { id: string }`).
pub trait ChatIdentity {
    /// The chat id.
    fn chat_id(&self) -> &str;
}

/// TS `sidebarChatNavigationTargets`.
pub fn sidebar_chat_navigation_targets<'a, T: ChatIdentity>(
    chats: &'a [T],
    active_chat_id: Option<&str>,
) -> ChatNavigationTargets<'a, T> {
    let active = chats.iter().position(|chat| Some(chat.chat_id()) == active_chat_id);
    ChatNavigationTargets {
        previous: active.filter(|index| *index > 0).and_then(|index| chats.get(index - 1)),
        next: active.and_then(|index| chats.get(index + 1)),
    }
}

/// TS `CommandChatShortcutEvent`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "mirrors the TS event record")]
pub struct CommandChatShortcutEvent {
    /// `key`.
    pub key: String,
    /// `metaKey`.
    pub meta_key: bool,
    /// `altKey`.
    pub alt_key: bool,
    /// `ctrlKey`.
    pub ctrl_key: bool,
    /// `shiftKey`.
    pub shift_key: bool,
    /// `repeat`.
    pub repeat: bool,
    /// `isComposing`.
    pub is_composing: bool,
}

/// TS `commandChatShortcutNumber`: the digit of an exact, non-repeating Command+1..9.
#[must_use]
pub fn command_chat_shortcut_number(event: &CommandChatShortcutEvent) -> Option<u8> {
    if !event.meta_key || event.alt_key || event.ctrl_key || event.shift_key || event.repeat || event.is_composing {
        return None;
    }
    match event.key.as_bytes() {
        [digit @ b'1'..=b'9'] => Some(digit - b'0'),
        _ => None,
    }
}

/// TS `chatShortcutRevealModifierSets`: the complete modifier sets that can invoke at least one
/// chat-jump binding, unique, in first-seen order.
#[must_use]
pub fn chat_shortcut_reveal_modifier_sets(
    bindings: &[Option<&str>],
    platform: KeyboardPlatform,
) -> Vec<Vec<&'static str>> {
    let mut unique: Vec<(String, Vec<&'static str>)> = Vec::new();
    for binding in bindings.iter().flatten().filter(|binding| !binding.is_empty()) {
        let parts: Vec<&str> = binding.split('+').collect();
        let mut modifiers: Vec<&'static str> = parts[..parts.len().saturating_sub(1)]
            .iter()
            .filter_map(|part| event_modifier_for_accelerator_part(part, platform))
            .collect();
        modifiers.sort_unstable();
        if modifiers.is_empty() {
            continue;
        }
        let key = modifiers.join("+");
        match unique.iter_mut().find(|(existing, _)| *existing == key) {
            Some(slot) => slot.1 = modifiers,
            None => unique.push((key, modifiers)),
        }
    }
    unique.into_iter().map(|(_, modifiers)| modifiers).collect()
}
