//! port-of: renderer/lib/approval-shortcuts.test.ts

use aiden_composer_core::keys::{ShortcutTarget, approval_shortcut_target_is_free};

/// ts: a sidebar row whose list is searching by typeahead leaves the approval keys free
#[test]
fn a_sidebar_row_whose_list_is_searching_by_typeahead_leaves_the_approval_keys_free() {
    // A typeahead row is a button: not a reserved typing surface and not a text field.
    let row = ShortcutTarget::default();
    assert!(!row.reserved_surface);
    assert!(approval_shortcut_target_is_free(row, [""]));
}

/// ts: the approval keys stay off in the terminal and while the message box holds a draft
#[test]
fn the_approval_keys_stay_off_in_the_terminal_and_while_the_message_box_holds_a_draft() {
    let terminal = ShortcutTarget { reserved_surface: true, ..ShortcutTarget::default() };
    assert!(!approval_shortcut_target_is_free(terminal, []));
    assert!(!approval_shortcut_target_is_free(ShortcutTarget::default(), ["half a reply"]));
}
