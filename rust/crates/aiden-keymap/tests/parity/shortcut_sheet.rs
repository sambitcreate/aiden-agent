//! port-of: renderer/lib/shortcut-sheet.test.ts

use aiden_keymap::{
    CommandCapability, CommandId, EffectiveBindings, KeybindingMutation, KeyboardPlatform, ShortcutSheetRow,
    ShortcutSheetSection, Undefined, apply_keybinding_mutation, effective_bindings, shortcut_sheet,
};

fn defaults() -> EffectiveBindings {
    effective_bindings(Undefined, None)
}

fn find_row<'a>(sections: &'a [ShortcutSheetSection], title: &str) -> Option<(&'static str, &'a ShortcutSheetRow)> {
    for section in sections {
        if let Some(entry) = section.rows.iter().find(|entry| entry.title == title) {
            return Some((section.title, entry));
        }
    }
    None
}

/// ts: the list groups keys as set, with ⌘1–⌘9 as one row and the built-in keys beside them
#[test]
fn the_list_groups_keys_as_set_with_cmd1_to_cmd9_as_one_row_and_the_built_in_keys_beside_them() {
    let sections = shortcut_sheet(&defaults(), |_| false, KeyboardPlatform::Darwin, "");
    let section_titles: Vec<&str> = sections.iter().map(|section| section.title).collect();
    assert_eq!(section_titles, vec!["General", "Moving around", "In a chat", "Workspace"]);

    let (find_section, find_row_entry) = find_row(&sections, "Find in chat").unwrap();
    assert_eq!(find_section, "In a chat");
    assert_eq!(find_row_entry.id, "chat.find");
    assert_eq!(find_row_entry.title, "Find in chat");
    assert_eq!(find_row_entry.keys, vec!["Command+F"]);

    let (_, jump) = find_row(&sections, "Open a chat by its number").unwrap();
    assert!(jump.range);
    assert_eq!(jump.keys, vec!["Command+1", "Command+9"]);
    assert!(find_row(&sections, "Open chat 3").is_none(), "not nine separate rows");
    assert_eq!(find_row(&sections, "Next / previous area").map(|(s, _)| s), Some("Moving around"));
    assert_eq!(find_row(&sections, "Allow once").map(|(s, _)| s), Some("In a chat"));
    // Commands without a key aren't listed.
    assert!(find_row(&sections, "Rename chat…").is_none());
}

/// ts: a changed key shows as changed, and a custom key for a number breaks the run into rows
#[test]
fn a_changed_key_shows_as_changed_and_a_custom_key_for_a_number_breaks_the_run_into_rows() {
    let overrides = apply_keybinding_mutation(
        Undefined,
        &KeybindingMutation::Bind {
            command_id: CommandId::ChatFind,
            binding: "Command+Shift+G".to_owned(),
            replace: false,
        },
        None,
    )
    .unwrap();
    let overrides = apply_keybinding_mutation(
        &overrides,
        &KeybindingMutation::Bind {
            command_id: CommandId::ChatJump2,
            binding: "Command+Alt+2".to_owned(),
            replace: false,
        },
        None,
    )
    .unwrap();
    let overrides = apply_keybinding_mutation(
        &overrides,
        &KeybindingMutation::SetDisabled { command_id: CommandId::ChatStop, disabled: true },
        None,
    )
    .unwrap();

    let sections = shortcut_sheet(&effective_bindings(&overrides, None), |_| false, KeyboardPlatform::Darwin, "");
    assert_eq!(
        find_row(&sections, "Find in chat").map(|(_, r)| r.keys.clone()),
        Some(vec!["Command+Shift+G".to_owned()])
    );
    assert!(find_row(&sections, "Stop reply").is_none(), "turned off");
    assert!(find_row(&sections, "Open a chat by its number").is_none());
    let (jump2_section, jump2) = find_row(&sections, "Open chat 2").unwrap();
    assert_eq!(jump2_section, "Moving around");
    assert_eq!(jump2.id, "chat.jump.2");
    assert_eq!(jump2.title, "Open chat 2");
    assert_eq!(jump2.keys, vec!["Command+Alt+2"]);
    assert_eq!(find_row(&sections, "Open chat 9").map(|(_, r)| r.keys.clone()), Some(vec!["Command+9".to_owned()]));
}

/// ts: a key given to a Studio command shows only while that Studio is on
#[test]
fn a_key_given_to_a_studio_command_shows_only_while_that_studio_is_on() {
    let mut bindings = defaults();
    bindings.set(CommandId::ImagesOpen, Some("Command+Alt+I"));
    assert!(
        find_row(&shortcut_sheet(&bindings, |_| false, KeyboardPlatform::Darwin, ""), "Open Create Images").is_none()
    );
    let with_cap =
        shortcut_sheet(&bindings, |cap| cap == CommandCapability::CreateImages, KeyboardPlatform::Darwin, "");
    assert_eq!(find_row(&with_cap, "Open Create Images").map(|(s, _)| s), Some("Moving around"));
}

/// ts: ⌘⇧L lists Toggle design mode only while design mode is available
#[test]
fn cmd_shift_l_lists_toggle_design_mode_only_while_design_mode_is_available() {
    assert!(
        find_row(&shortcut_sheet(&defaults(), |_| false, KeyboardPlatform::Darwin, ""), "Toggle design mode").is_none()
    );
    let on = shortcut_sheet(&defaults(), |cap| cap == CommandCapability::DesignMode, KeyboardPlatform::Darwin, "");
    let (section, entry) = find_row(&on, "Toggle design mode").unwrap();
    assert_eq!(entry.keys, vec!["Command+Shift+L"]);
    assert_eq!(section, "Workspace");
}

/// ts: the design canvas keys get their own section only while design mode is available
#[test]
fn the_design_canvas_keys_get_their_own_section_only_while_design_mode_is_available() {
    let off = shortcut_sheet(&defaults(), |_| false, KeyboardPlatform::Darwin, "");
    assert!(!off.iter().any(|section| section.title == "Design canvas"));
    assert!(find_row(&off, "Rename the selected frame").is_none());

    let on = shortcut_sheet(&defaults(), |cap| cap == CommandCapability::DesignMode, KeyboardPlatform::Darwin, "");
    assert_eq!(on.last().map(|s| s.title), Some("Design canvas"));
    assert_eq!(find_row(&on, "Rename the selected frame").map(|(_, r)| r.keys.clone()), Some(vec!["F2".to_owned()]));
    assert_eq!(find_row(&on, "Add a note").map(|(_, r)| r.keys.clone()), Some(vec!["N".to_owned()]));

    let found =
        shortcut_sheet(&defaults(), |cap| cap == CommandCapability::DesignMode, KeyboardPlatform::Darwin, "rename");
    assert!(find_row(&found, "Rename the selected frame").is_some());
}

/// ts: ⌘⇧D is not bound to anything
#[test]
fn cmd_shift_d_is_not_bound_to_anything() {
    let bindings = defaults();
    let sections =
        shortcut_sheet(&bindings, |cap| cap == CommandCapability::CreateImages, KeyboardPlatform::Darwin, "");
    let keys: Vec<&str> = sections
        .iter()
        .flat_map(|section| {
            section.rows.iter().flat_map(|entry| entry.keys.iter().chain(entry.also_keys.iter()).map(String::as_str))
        })
        .collect();
    assert!(!keys.is_empty());
    assert!(!keys.contains(&"Command+Shift+D"));
    assert!(bindings.iter().all(|(_, binding)| binding != Some("Command+Shift+D")), "no command reserves it either");
}

/// ts: searching matches titles, conditions and the keys as shown on this computer
#[test]
fn searching_matches_titles_conditions_and_the_keys_as_shown_on_this_computer() {
    let titles = |query: &str, platform: KeyboardPlatform| -> Vec<String> {
        shortcut_sheet(&defaults(), |_| false, platform, query)
            .into_iter()
            .flat_map(|section| section.rows.into_iter().map(|entry| entry.title))
            .collect()
    };
    assert_eq!(titles("F6", KeyboardPlatform::Darwin), vec!["Next / previous area"]);
    assert!(titles("⌘F", KeyboardPlatform::Darwin).iter().any(|t| t == "Find in chat"));
    assert!(titles("ctrl+f", KeyboardPlatform::Linux).iter().any(|t| t == "Find in chat"));
    assert_eq!(
        titles("approval", KeyboardPlatform::Darwin),
        vec!["Allow once", "Deny"],
        "words from when a key applies"
    );
    assert!(
        titles("⌘G", KeyboardPlatform::Darwin).iter().any(|t| t == "Next / previous match"),
        "the other way to do it"
    );
    assert!(shortcut_sheet(&defaults(), |_| false, KeyboardPlatform::Darwin, "zzz").is_empty());
}

/// ts: 3c: the live-page duplicate row shows only with designLive
#[test]
fn three_c_the_live_page_duplicate_row_shows_only_with_design_live() {
    let plain = shortcut_sheet(&defaults(), |cap| cap == CommandCapability::DesignMode, KeyboardPlatform::Darwin, "");
    assert!(find_row(&plain, "Duplicate a live page as a variant").is_none());

    let live = shortcut_sheet(
        &defaults(),
        |cap| matches!(cap, CommandCapability::DesignMode | CommandCapability::DesignLive),
        KeyboardPlatform::Darwin,
        "",
    );
    let (section, found) = find_row(&live, "Duplicate a live page as a variant").unwrap();
    assert_eq!(found.keys, vec!["Command+D"]);
    assert_eq!(section, "Design canvas");
}

/// ts: 4a: canvas-inspect is listed only with designLive
#[test]
fn four_a_canvas_inspect_is_listed_only_with_design_live() {
    let plain = shortcut_sheet(&defaults(), |cap| cap == CommandCapability::DesignMode, KeyboardPlatform::Darwin, "");
    assert!(find_row(&plain, "Inspect tool").is_none());

    let live = shortcut_sheet(
        &defaults(),
        |cap| matches!(cap, CommandCapability::DesignMode | CommandCapability::DesignLive),
        KeyboardPlatform::Darwin,
        "",
    );
    let (section, found) = find_row(&live, "Inspect tool").unwrap();
    assert_eq!(found.keys, vec!["X"]);
    assert_eq!(section, "Design canvas");
}

/// ts: 4c: Find a frame is listed under Design canvas only with designLive
#[test]
fn four_c_find_a_frame_is_listed_under_design_canvas_only_with_design_live() {
    let plain = shortcut_sheet(&defaults(), |cap| cap == CommandCapability::DesignMode, KeyboardPlatform::Darwin, "");
    assert!(find_row(&plain, "Find a frame").is_none());

    let live = shortcut_sheet(
        &defaults(),
        |cap| matches!(cap, CommandCapability::DesignMode | CommandCapability::DesignLive),
        KeyboardPlatform::Darwin,
        "",
    );
    let (section, found) = find_row(&live, "Find a frame").unwrap();
    assert_eq!(found.keys, vec!["Command+F"]);
    assert_eq!(section, "Design canvas");
}

/// ts: 4c: Tidy up, Copy as image and Keep a measurement are listed only with designLive
#[test]
fn four_c_tidy_up_copy_as_image_and_keep_a_measurement_are_listed_only_with_design_live() {
    let plain = shortcut_sheet(&defaults(), |cap| cap == CommandCapability::DesignMode, KeyboardPlatform::Darwin, "");
    for title in ["Tidy up", "Copy as image", "Keep a measurement"] {
        assert!(find_row(&plain, title).is_none(), "{title}");
    }

    let live = shortcut_sheet(
        &defaults(),
        |cap| matches!(cap, CommandCapability::DesignMode | CommandCapability::DesignLive),
        KeyboardPlatform::Darwin,
        "",
    );
    assert_eq!(find_row(&live, "Tidy up").map(|(_, r)| r.keys.clone()), Some(vec!["Shift+T".to_owned()]));
    let (_, copy) = find_row(&live, "Copy as image").unwrap();
    assert_eq!(copy.keys, vec!["Command+Shift+C"]);
    assert_eq!(copy.also_keys, vec!["Command+Alt+Shift+C"]);
    assert_eq!(find_row(&live, "Keep a measurement").map(|(_, r)| r.keys.clone()), Some(vec!["Alt+S".to_owned()]));
    for title in ["Tidy up", "Copy as image", "Keep a measurement"] {
        assert_eq!(find_row(&live, title).map(|(s, _)| s), Some("Design canvas"));
    }
    let inspect_desc = find_row(&live, "Inspect tool").and_then(|(_, r)| r.description.as_deref()).unwrap_or("");
    assert!(inspect_desc.contains("⌥S keeps it"), "description was: {inspect_desc}");

    let found = shortcut_sheet(
        &defaults(),
        |cap| matches!(cap, CommandCapability::DesignMode | CommandCapability::DesignLive),
        KeyboardPlatform::Darwin,
        "⌘⇧C",
    );
    assert!(find_row(&found, "Copy as image").is_some());
}

/// ts: composer shortcuts appear under In a chat with active bindings instead of fixed Send / new line
#[test]
fn composer_shortcuts_appear_under_in_a_chat_with_active_bindings() {
    let shown = |bindings: &EffectiveBindings| {
        let sheet = shortcut_sheet(bindings, |_| false, KeyboardPlatform::Darwin, "");
        assert!(find_row(&sheet, "Send / new line").is_none());
        ["Send message", "Insert new line", "Alternate busy send"].map(|title| {
            let (section, row) = find_row(&sheet, title).unwrap();
            assert_eq!(section, "In a chat");
            (row.id.clone(), row.keys.clone())
        })
    };
    let keys = |key: &str| vec![key.to_owned()];
    let row = |id: &str, key: &str| (id.to_owned(), keys(key));
    assert_eq!(
        shown(&defaults()),
        [
            row("composer.submit", "Return"),
            row("composer.newline", "Shift+Return"),
            row("composer.submitAlternate", "Command+Return"),
        ]
    );

    let mut overrides = aiden_keymap::normalize_keybinding_overrides(Undefined);
    for (id, binding) in [
        (CommandId::ComposerSubmitAlternate, "Command+Shift+Return"),
        (CommandId::ComposerSubmit, "Command+Return"),
        (CommandId::ComposerNewline, "Return"),
    ] {
        overrides = apply_keybinding_mutation(&overrides, &KeybindingMutation::bind(id, binding), None).unwrap();
    }
    assert_eq!(
        shown(&effective_bindings(&overrides, None)).map(|(_, keys)| keys),
        [keys("Command+Return"), keys("Return"), keys("Command+Shift+Return")]
    );
}
