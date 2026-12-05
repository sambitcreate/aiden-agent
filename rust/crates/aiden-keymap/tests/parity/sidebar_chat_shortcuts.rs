//! port-of: renderer/lib/sidebar-chat-shortcuts.test.ts

use aiden_keymap::KeyboardPlatform;
use aiden_keymap::chat_shortcuts::{
    COMMAND_CHAT_SHORTCUT_LIMIT, COMMAND_CHAT_SHORTCUT_REVEAL_MS, ChatIdentity, CommandChatShortcutEvent,
    chat_shortcut_reveal_modifier_sets, command_chat_shortcut_number, create_sidebar_chat_shortcut_assignments,
    sidebar_chat_navigation_targets,
};

#[derive(Debug, Clone, PartialEq)]
struct Chat {
    id: String,
    updated_at: u32,
}

impl ChatIdentity for Chat {
    fn chat_id(&self) -> &str {
        &self.id
    }
}

fn chat(id: &str, updated_at: u32) -> Chat {
    Chat { id: id.to_owned(), updated_at }
}

/// ts: assigns Command digits from the canonical sidebar order without sorting
#[test]
fn assigns_command_digits_from_the_canonical_sidebar_order_without_sorting() {
    let first = [chat("pinned", 1), chat("custom-first", 10)];
    let second = [chat("custom-second", 100)];
    let assignments = create_sidebar_chat_shortcut_assignments([&first[..], &second[..]]);
    let got: Vec<(&str, usize)> = assignments.iter().map(|a| (a.chat.id.as_str(), a.number)).collect();
    assert_eq!(got, [("pinned", 1), ("custom-first", 2), ("custom-second", 3)]);
    assert!(assignments.iter().all(|a| a.chat.updated_at > 0));
}

/// ts: caps shortcut assignments at nine ordered chats
#[test]
fn caps_shortcut_assignments_at_nine_ordered_chats() {
    let chats: Vec<Chat> = (1..=12).map(|index| chat(&format!("chat-{index}"), 0)).collect();
    let assignments = create_sidebar_chat_shortcut_assignments([&chats[..]]);
    assert_eq!(assignments.len(), COMMAND_CHAT_SHORTCUT_LIMIT);
    assert_eq!(assignments[0].chat.id, "chat-1");
    assert_eq!(assignments[8].chat.id, "chat-9");
}

/// ts: previous and next chat commands exist only when they have a target
#[test]
fn previous_and_next_chat_commands_exist_only_when_they_have_a_target() {
    let chats = [chat("first", 0), chat("second", 0), chat("third", 0)];
    let t = sidebar_chat_navigation_targets(&chats, Some("first"));
    assert_eq!((t.previous, t.next), (None, Some(&chats[1])));
    let t = sidebar_chat_navigation_targets(&chats, Some("second"));
    assert_eq!((t.previous, t.next), (Some(&chats[0]), Some(&chats[2])));
    let t = sidebar_chat_navigation_targets(&chats, Some("third"));
    assert_eq!((t.previous, t.next), (Some(&chats[1]), None));
    let t = sidebar_chat_navigation_targets(&chats[..1], Some("first"));
    assert_eq!((t.previous, t.next), (None, None));
}

/// ts: accepts only exact non-repeating Command digits one through nine
#[test]
fn accepts_only_exact_non_repeating_command_digits_one_through_nine() {
    let base = CommandChatShortcutEvent { key: "4".into(), meta_key: true, ..CommandChatShortcutEvent::default() };
    assert_eq!(command_chat_shortcut_number(&base), Some(4));
    assert_eq!(command_chat_shortcut_number(&CommandChatShortcutEvent { key: "0".into(), ..base.clone() }), None);
    assert_eq!(command_chat_shortcut_number(&CommandChatShortcutEvent { key: "a".into(), ..base.clone() }), None);
    assert_eq!(command_chat_shortcut_number(&CommandChatShortcutEvent { meta_key: false, ..base.clone() }), None);
    assert_eq!(command_chat_shortcut_number(&CommandChatShortcutEvent { alt_key: true, ..base.clone() }), None);
    assert_eq!(command_chat_shortcut_number(&CommandChatShortcutEvent { ctrl_key: true, ..base.clone() }), None);
    assert_eq!(command_chat_shortcut_number(&CommandChatShortcutEvent { shift_key: true, ..base.clone() }), None);
    assert_eq!(command_chat_shortcut_number(&CommandChatShortcutEvent { repeat: true, ..base.clone() }), None);
    assert_eq!(command_chat_shortcut_number(&CommandChatShortcutEvent { is_composing: true, ..base }), None);
}

/// ts: uses the requested half-second shortcut hint delay
#[test]
fn uses_the_requested_half_second_shortcut_hint_delay() {
    assert_eq!(COMMAND_CHAT_SHORTCUT_REVEAL_MS, 500);
}

/// ts: derives hint reveal modifiers from customized chat bindings
#[test]
fn derives_hint_reveal_modifiers_from_customized_chat_bindings() {
    assert_eq!(
        chat_shortcut_reveal_modifier_sets(
            &[Some("Control+1"), Some("Alt+2"), Some("Command+Shift+3"), None],
            KeyboardPlatform::Darwin
        ),
        vec![vec!["Control"], vec!["Alt"], vec!["Meta", "Shift"]]
    );
}

/// ts: maps hint reveal modifiers to Ctrl and Super outside macOS
#[test]
fn maps_hint_reveal_modifiers_to_ctrl_and_super_outside_macos() {
    assert_eq!(
        chat_shortcut_reveal_modifier_sets(
            &[Some("Command+1"), Some("Control+2"), Some("Command+Shift+3")],
            KeyboardPlatform::Linux
        ),
        vec![vec!["Control"], vec!["Meta"], vec!["Control", "Shift"]]
    );
}
