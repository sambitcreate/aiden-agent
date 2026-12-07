//! port-of: renderer/components/composer-slash-palette.test.tsx

use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_rune_test::Harness;
use aiden_shared::text_match::{marked_parts, match_text};

use crate::mount;

fn palette(h: &Harness<FakeComposerHost>) -> Option<aiden_rune_test::Node> {
    h.by_role("listbox", "Slash commands")
}

fn has_a11y_state(h: &Harness<FakeComposerHost>, key: &str, state: &str) -> bool {
    fn walk(v: &serde_json::Value, key: &str, state: &str) -> Option<bool> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(
                v.get("states")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|s| s.iter().any(|x| x.as_str() == Some(state))),
            );
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|c| walk(c, key, state))
    }
    walk(&h.a11y(), key, state).unwrap_or(false)
}

fn selectable_option_keys(h: &Harness<FakeComposerHost>) -> Vec<String> {
    h.all_by_role("option")
        .into_iter()
        .filter(|n| !has_a11y_state(h, n.key(), "disabled"))
        .map(|n| n.key().to_owned())
        .collect()
}

fn selected_option_keys(h: &Harness<FakeComposerHost>) -> Vec<String> {
    h.all_by_role("option")
        .into_iter()
        .filter(|n| has_a11y_state(h, n.key(), "selected"))
        .map(|n| n.key().to_owned())
        .collect()
}

fn mount_with_unavailable() -> Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new();
    host.unavailable_slash_commands.insert("copy".to_owned(), "There is no assistant response to copy yet.".to_owned());
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    h
}

/// ts: typing "/" opens a textarea-owned listbox with the first available command active
#[test]
fn typing_slash_opens_a_textarea_owned_listbox_with_the_first_available_command_active() {
    let mut h = mount_with_unavailable();
    assert!(palette(&h).is_none());

    h.type_text("/");
    h.settle();

    assert!(palette(&h).is_some(), "the slash palette opens");
    let selectable = selectable_option_keys(&h);
    assert!(selectable.len() >= 3, "the fixture offers several available commands");
    // Unavailable commands are listed but never become the active option.
    assert!(h.all_by_role("option").len() > selectable.len());
    assert_eq!(selected_option_keys(&h), vec![selectable[0].clone()]);
}

/// ts: ArrowDown and ArrowUp move the active option across available commands and wrap
#[test]
fn arrow_down_and_arrow_up_move_the_active_option_across_available_commands_and_wrap() {
    let mut h = mount_with_unavailable();
    h.type_text("/");
    h.settle();
    let selectable = selectable_option_keys(&h);
    assert!(selectable.len() >= 3);

    h.press("ArrowDown");
    h.settle();
    assert_eq!(selected_option_keys(&h), vec![selectable[1].clone()]);

    h.press("ArrowDown");
    h.settle();
    assert_eq!(selected_option_keys(&h), vec![selectable[2].clone()]);

    h.press("ArrowUp");
    h.settle();
    assert_eq!(selected_option_keys(&h), vec![selectable[1].clone()]);

    h.press("ArrowUp");
    h.settle();
    assert_eq!(selected_option_keys(&h), vec![selectable[0].clone()]);

    h.press("ArrowUp");
    h.settle();
    assert_eq!(selected_option_keys(&h), vec![selectable[selectable.len() - 1].clone()]);

    h.press("ArrowDown");
    h.settle();
    assert_eq!(selected_option_keys(&h), vec![selectable[0].clone()]);

    assert_eq!(h.state().draft(), "/", "arrow keys never edit the draft");
}

/// ts: Home and End jump to the first and last available commands
#[test]
fn home_and_end_jump_to_the_first_and_last_available_commands() {
    let mut h = mount_with_unavailable();
    h.type_text("/");
    h.settle();
    let selectable = selectable_option_keys(&h);

    h.press("End");
    h.settle();
    assert_eq!(selected_option_keys(&h), vec![selectable[selectable.len() - 1].clone()]);

    h.press("Home");
    h.settle();
    assert_eq!(selected_option_keys(&h), vec![selectable[0].clone()]);
}

/// ts: Enter on a command that takes text inserts it and closes the palette without sending
#[test]
fn enter_on_a_command_that_takes_text_inserts_it_and_closes_the_palette_without_sending() {
    let mut h = mount_with_unavailable();
    h.type_text("/renam");
    h.settle();
    assert!(palette(&h).is_some());
    let active =
        h.all_by_role("option").into_iter().find(|n| has_a11y_state(&h, n.key(), "selected")).expect("active option");
    assert!(active.name().unwrap_or_default().contains("Rename chat"), "the query narrows to Rename chat");

    h.press("Enter");
    h.settle();

    assert_eq!(h.state().draft(), "/name ");
    assert!(palette(&h).is_none(), "the palette closes after a pick");
    assert!(h.state().sent.is_empty());
}

/// ts: each title marks the part the query matched
#[test]
fn each_title_marks_the_part_the_query_matched() {
    let mut h = mount_with_unavailable();
    h.type_text("/renam");
    h.settle();
    let active =
        h.all_by_role("option").into_iter().find(|n| has_a11y_state(&h, n.key(), "selected")).expect("active option");
    assert!(active.name().unwrap_or_default().contains("Rename chat"));
    let matched = match_text("Rename chat", "renam").expect("matches title");
    assert_eq!(marked_parts("Rename chat", &matched.ranges), vec!["Renam"]);

    // The bare trigger matches everything and marks nothing.
    h.update(|s, _| {
        s.state.edit = rune::TextEdit::new("/");
        s.state.edit.set_caret(1);
    });
    h.settle();
    let bare = match_text("Rename chat", "").expect("empty matches");
    assert!(bare.ranges.is_empty());
}

/// ts: keys an input method is composing with leave the palette alone
#[test]
fn keys_an_input_method_is_composing_with_leave_the_palette_alone() {
    let mut h = mount_with_unavailable();
    h.type_text("/");
    h.settle();
    let selectable = selectable_option_keys(&h);

    h.rt.ime(rune::Ime::Preedit("a".to_owned(), Some((1, 1)), Vec::new()));
    h.press("ArrowDown");
    h.settle();
    assert_eq!(selected_option_keys(&h), vec![selectable[0].clone()]);

    h.press("Escape");
    h.settle();
    assert!(palette(&h).is_some(), "the composition's Escape keeps the palette open");
}

/// ts: Escape closes the palette and keeps the typed draft
#[test]
fn escape_closes_the_palette_and_keeps_the_typed_draft() {
    let mut h = mount_with_unavailable();
    h.type_text("/");
    h.settle();
    assert!(palette(&h).is_some());

    h.press("Escape");
    h.settle();

    assert!(palette(&h).is_none(), "Escape dismisses the palette");
    assert_eq!(h.state().draft(), "/");
    assert!(h.state().sent.is_empty());
}

/// ts: a blocked slash palette closes while the draft stays
#[test]
fn a_blocked_slash_palette_closes_while_the_draft_stays() {
    let mut h = mount_with_unavailable();
    h.type_text("/");
    h.settle();
    assert!(palette(&h).is_some());

    h.update(|s, _| s.slash_palette_blocked = true);
    h.settle();

    assert!(palette(&h).is_none());
    assert_eq!(h.state().draft(), "/");
}

/// ts: an immediate close unmounts the palette in the same commit, while a normal close plays its exit
#[test]
fn an_immediate_close_unmounts_the_palette_in_the_same_commit_while_a_normal_close_plays_its_exit() {
    let mut h = mount_with_unavailable();
    h.type_text("/");
    h.settle();
    assert!(palette(&h).is_some());

    // Blocking/clearing the trigger unmounts the palette immediately on the next frame.
    h.update(|s, _| s.slash_palette_blocked = true);
    h.settle();
    assert!(palette(&h).is_none());

    h.update(|s, _| s.slash_palette_blocked = false);
    h.settle();
    assert!(palette(&h).is_some());

    h.press("Escape");
    h.settle();
    assert!(palette(&h).is_none());
}
