//! port-of: renderer/components/composer-slash-palette.test.tsx

use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{COMPOSER_INPUT_KEY, SendCommand};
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

fn option_titles(h: &Harness<FakeComposerHost>) -> Vec<String> {
    h.all_by_role("option").into_iter().map(|n| n.name().unwrap_or_default().to_owned()).collect()
}

fn mount_with_design(controls: Option<aiden_feature_composer::DesignModeControls>) -> Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new();
    host.snap.chat_id = "chat-1".to_owned();
    host.design_mode_controls = controls;
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    h
}

/// ts: /design is offered only in a chat that can use design mode
#[test]
fn design_is_offered_only_in_a_chat_that_can_use_design_mode() {
    use aiden_feature_composer::DesignModeControls;

    for controls in [None, Some(DesignModeControls { chat_id: "another-chat".to_owned(), on: false })] {
        let mut h = mount_with_design(controls.clone());
        h.type_text("/des");
        h.settle();
        assert!(
            !option_titles(&h).iter().any(|t| t.contains("Design mode")),
            "design should not be offered for controls {controls:?}"
        );
    }

    let mut h = mount_with_design(Some(DesignModeControls { chat_id: "chat-1".to_owned(), on: false }));
    h.type_text("/des");
    h.settle();
    assert!(option_titles(&h).iter().any(|t| t.contains("Design mode")));
    assert!(h.state().design_mode_changes.is_empty());
}

/// ts: picking /design turns design mode on at once and clears the command
#[test]
fn picking_design_turns_design_mode_on_at_once_and_clears_the_command() {
    use aiden_feature_composer::{DesignModeControls, DesignModeSource};

    let mut h = mount_with_design(Some(DesignModeControls { chat_id: "chat-1".to_owned(), on: false }));
    h.type_text("/design");
    h.settle();
    h.press("Enter");
    h.settle();

    assert_eq!(h.state().design_mode_changes, vec![(true, DesignModeSource::Slash)]);
    assert_eq!(h.state().draft(), "", "the command is cleared");
    assert!(palette(&h).is_none());
    assert!(h.state().sent.is_empty());
}

/// ts: sending /design off turns design mode off, and any other word after /design is refused
#[test]
fn sending_design_off_turns_design_mode_off_and_any_other_word_after_design_is_refused() {
    use aiden_feature_composer::{DesignModeControls, DesignModeSource};

    let mut h = mount_with_design(Some(DesignModeControls { chat_id: "chat-1".to_owned(), on: false }));
    h.type_text("/design please");
    h.settle();
    h.press("Enter");
    h.settle();
    assert!(h.state().design_mode_changes.is_empty(), "not a design mode change");
    assert_eq!(h.state().draft(), "/design please", "the draft stays to fix");
    assert!(h.state().sent.is_empty(), "and it is not sent as a message");

    h.update(|s, _| s.state.put_back("/design off", true));
    h.settle();
    h.focus(COMPOSER_INPUT_KEY);
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().design_mode_changes, vec![(false, DesignModeSource::Slash)]);
    assert_eq!(h.state().draft(), "", "the command is cleared");
    assert!(h.state().sent.is_empty());
}

/// ts: the context meter shows in a chat and hides while that chat is in design mode
#[test]
fn the_context_meter_shows_in_a_chat_and_hides_while_that_chat_is_in_design_mode() {
    use aiden_composer_core::context_pressure::{ChatContextPressure, ContextPressureSource};
    use aiden_feature_composer::{DesignModeControls, METER_KEY};

    let pressure = ChatContextPressure {
        context_tokens: 40_000.0,
        context_window: 128_000.0,
        input_budget_tokens: 100_000.0,
        reserved_tokens: 28_000.0,
        percent_of_window: 31.25,
        percent_of_usable_input: 40.0,
        should_compact: false,
        compacted: None,
        message_tokens: 30_000.0,
        static_tokens: 10_000.0,
        provider_usage_tokens: None,
        added_after_usage_anchor_tokens: None,
        compressible_history_messages: 4.0,
        source: ContextPressureSource::Estimated,
        computed_at: 1_789_000_000_000.0,
        breakdown: None,
        prompt_cache: None,
        last_cache_miss: None,
    };

    for (controls, shown) in [
        (None, true),
        (Some(DesignModeControls { chat_id: "chat-1".to_owned(), on: false }), true),
        (Some(DesignModeControls { chat_id: "chat-1".to_owned(), on: true }), false),
    ] {
        let mut host = FakeComposerHost::new();
        host.snap.chat_id = "chat-1".to_owned();
        host.snap.show_context_meter = true;
        host.snap.context = Some(pressure.clone());
        host.design_mode_controls = controls.clone();
        let h = mount(host);
        let present = h.by_key(METER_KEY).is_some();
        assert_eq!(
            present,
            shown,
            "design mode {}: meter {}",
            if controls.as_ref().is_some_and(|c| c.on) { "on" } else { "off" },
            if present { "shown" } else { "hidden" }
        );
    }
}

/// A composer with every command, and `text` submitted in it.
fn submitted(host: FakeComposerHost, text: &str) -> Harness<FakeComposerHost> {
    let mut h = mount(FakeComposerHost { supports_argument_slash_commands: true, ..host });
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text(text);
    h.settle();
    h.press("Enter");
    h.settle();
    h
}

/// rust-only (A2-3.5; `parseSubmittedSlashCommand` reads aliases, `slash-command-core.ts`): a
/// command by its other name takes the words after it, and none of it is a message.
#[test]
fn an_alias_with_words_runs_its_command() {
    for (text, command, argument) in [
        ("/rename Trip to Kyoto", "name", "Trip to Kyoto"),
        ("/side-question why?", "btw", "why?"),
        ("/RENAME Trip", "name", "Trip"),
    ] {
        let h = submitted(FakeComposerHost::new(), text);
        assert_eq!(h.state().slash_runs, [(command.to_owned(), argument.to_owned())], "{text}");
        assert!(h.state().sent.is_empty(), "{text} is not a message");
        assert_eq!(h.state().draft(), "", "{text} leaves the box");
    }
}

/// rust-only (A2-3.5): `/generative-ui <prompt>` sends the prompt to be drawn, without its command.
#[test]
fn a_prompt_to_draw_is_sent_without_its_alias() {
    let h = submitted(FakeComposerHost::new(), "/generative-ui a chart of rainfall");
    let words: Vec<&str> = h.state().sent.iter().map(|(draft, _)| draft.text.as_str()).collect();
    assert_eq!(words, ["a chart of rainfall"]);
    assert_eq!(h.state().sent_commands, [SendCommand::Visualize]);
}

/// rust-only (A2-3.1; `attempt.handled` in `selectSlashResult`, `composer.tsx`): a command the app
/// could not run keeps the person's words and says so.
#[test]
fn a_command_the_app_could_not_run_keeps_the_words() {
    let host = FakeComposerHost { refused_slash_commands: vec!["name".to_owned()], ..FakeComposerHost::new() };
    let h = submitted(host, "/rename Trip");
    assert_eq!(h.state().draft(), "/rename Trip");
    assert!(h.state().toasts.iter().any(|toast| toast == "That app action is unavailable right now."));
}

/// Tab leaves a list of several commands, and takes the only one left
/// (`slashTabAcceptsSelection`, `composer.tsx`).
#[test]
fn tab_takes_a_command_only_when_no_other_could_be_meant() {
    let mut h = mount(FakeComposerHost { supports_argument_slash_commands: true, ..FakeComposerHost::new() });
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("/co");
    h.settle();
    assert!(selectable_option_keys(&h).len() > 1);
    h.press("Tab");
    h.settle();
    assert!(h.state().slash_runs.is_empty(), "nothing ran");
    assert_eq!(h.state().draft(), "/co");
    assert_ne!(h.focused().as_deref(), Some(COMPOSER_INPUT_KEY), "the keyboard moves on");

    // Rows that cannot run do not count.
    let mut host = FakeComposerHost { supports_argument_slash_commands: true, ..FakeComposerHost::new() };
    for command in aiden_slash::catalog::SLASH_COMMANDS.iter().filter(|command| command.name != "name") {
        host.unavailable_slash_commands.insert(command.name.to_owned(), "Not now.".to_owned());
    }
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("/renam");
    h.settle();
    assert_eq!(selectable_option_keys(&h).len(), 1);
    h.press("Tab");
    h.settle();
    assert_eq!(h.state().draft(), "/name ");
}

/// Twelve skills whose names all match the query `sk`.
fn mount_with_skills() -> Harness<FakeComposerHost> {
    let skill = |index: usize| aiden_slash::catalog::SkillCatalogEntry {
        invocation_id: format!("sk1_{index:043}"),
        name: format!("Skill {index:02}"),
        description: "Does one thing.".to_owned(),
        source: "workspace",
        available: true,
        unavailable_reason: None,
    };
    let mut host = FakeComposerHost { skills: (0..12).map(skill).collect(), ..FakeComposerHost::new() };
    // Local skills are read for the composer's workspace.
    host.snap.active_workspace_id = Some("workspace-1".to_owned());
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("$sk");
    h.settle();
    h
}

#[test]
fn tab_takes_a_skill_only_when_no_other_could_be_meant() {
    let mut h = mount_with_skills();
    assert!(selectable_option_keys(&h).len() > 1);
    h.press("Tab");
    h.settle();
    assert!(h.state().state.skill_selection.selected.is_none());
    assert_ne!(h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));

    let mut h = mount_with_skills();
    h.update(|s, _| s.skills.truncate(1));
    h.settle();
    assert_eq!(selectable_option_keys(&h).len(), 1);
    h.press("Tab");
    h.settle();
    assert!(h.state().state.skill_selection.selected.is_some());

    // The skill is a message that waits: Escape does not stop the reply over it.
    h.update(|s, _| s.snap.is_generating = true);
    h.press("Escape");
    assert_eq!(h.state().stops, 0);
}

/// `pageSlashSelectionId`: Page Down and Page Up move by a page and stop at the ends.
#[test]
fn page_keys_move_by_a_page_in_both_lists() {
    let commands = {
        let mut h = mount(FakeComposerHost { supports_argument_slash_commands: true, ..FakeComposerHost::new() });
        h.focus(COMPOSER_INPUT_KEY);
        h.type_text("/");
        h.settle();
        h
    };
    for mut h in [commands, mount_with_skills()] {
        let rows = selectable_option_keys(&h);
        assert!(rows.len() > 8, "more than a page");
        h.press("PageDown");
        h.settle();
        assert_eq!(selected_option_keys(&h), [rows[8].clone()]);
        let list = palette(&h).or_else(|| h.by_role("listbox", "Skills")).expect("the list").info.rect;
        let row = h.by_key(&rows[8]).expect("the row").info.rect;
        assert!(row[1] >= list[1] && row[1] + row[3] <= list[1] + list[3], "the row is in view: {row:?} in {list:?}");
        for _ in 0..rows.len() {
            h.press("PageDown");
        }
        h.settle();
        assert_eq!(selected_option_keys(&h), [rows[rows.len() - 1].clone()]);
        for _ in 0..rows.len() {
            h.press("PageUp");
        }
        h.settle();
        assert_eq!(selected_option_keys(&h), [rows[0].clone()]);
    }
}

/// rust-only: a goal's objective is sent as the message, marked by the composer that read the
/// command, so a host never has to look for commands in a message's text (`composer.tsx` `options.goal`)
#[test]
fn a_typed_goal_sends_its_objective_with_the_command_that_set_it() {
    let mut host = FakeComposerHost::new();
    host.supports_argument_slash_commands = true;
    let mut h = mount(host);
    for (typed, objective) in [("/goal Ship it", "Ship it"), ("/keep-going Fix the tests", "Fix the tests")] {
        h.focus(COMPOSER_INPUT_KEY);
        h.type_text(typed);
        h.settle();
        h.press("Enter");
        h.settle();
        let sent = h.state().sent.last().map(|(draft, _)| draft.text.as_str());
        assert_eq!(sent, Some(objective), "{typed}: {:?}", h.state().toasts);
    }
    assert_eq!(h.state().sent_commands, [SendCommand::Goal, SendCommand::Goal]);
}
