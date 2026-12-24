//! port-of: renderer/shared/keybindings.test.ts
//!
//! TS `setUnavailableCommandCapabilities` is module state reset in `afterEach`; here each test
//! builds its own [`BindingRules`], so nothing leaks between tests.

use aiden_core::Platform;
use aiden_json::{Value, json};
use aiden_keymap::{
    BindingRules, CommandCapability, CommandId as C, KeybindingErrorCode, KeybindingMutation, KeyboardEventLike,
    KeyboardPlatform, LegacyAssistantHotkey, LegacyGlobalKeybindings, NavigatorLike, Undefined,
    accelerator_from_keyboard_event, accelerator_to_xdg_portal_trigger, apply_keybinding_mutation, command,
    detected_keyboard_platform, effective_binding, effective_bindings, electron_accelerator_for_platform,
    has_future_keybindings, migrate_legacy_keybindings, normalize_accelerator, normalize_keybinding_overrides,
    pretty_accelerator_for_platform, repair_keybinding_overrides, should_persist_canonical_keybindings,
    validate_effective_bindings,
};

fn bind(id: C, binding: &str) -> KeybindingMutation {
    KeybindingMutation::bind(id, binding)
}

fn eff(id: C, overrides: impl aiden_keymap::KeybindingInput) -> Option<String> {
    effective_binding(id, overrides, None)
}

fn s(value: &str) -> Option<String> {
    Some(value.to_owned())
}

fn code_of(result: Result<impl std::fmt::Debug, aiden_keymap::KeybindingValidationError>) -> KeybindingErrorCode {
    match result {
        Ok(value) => panic!("expected an error, got {value:?}"),
        Err(error) => error.code,
    }
}

fn event(key: &str, code: &str, meta: bool, ctrl: bool, shift: bool) -> KeyboardEventLike {
    KeyboardEventLike { meta_key: meta, ctrl_key: ctrl, shift_key: shift, ..KeyboardEventLike::new(key, Some(code)) }
}

/// ts: Environment keeps its command id and shortcut while Quick View has a separate command
#[test]
fn environment_keeps_its_command_id_and_shortcut_while_quick_view_has_a_separate_command() {
    let environment = command(C::EnvironmentToggle);
    assert_eq!(
        (environment.id.as_str(), environment.title, environment.default_binding),
        ("environment.toggle", "Toggle Environment", Some("Command+Shift+E"))
    );
    let quick_view = command(C::QuickViewToggle);
    assert_eq!(
        (quick_view.id.as_str(), quick_view.title, quick_view.default_binding),
        ("quick-view.toggle", "Toggle Quick View", None)
    );
}

/// ts: future keybinding documents are used defensively without being downgraded
#[test]
fn future_keybinding_documents_are_used_defensively_without_being_downgraded() {
    let future = json!({ "version": 2, "commands": { "chat.new": { "binding": "Command+J" } } });
    let legacy = LegacyGlobalKeybindings { shortcut_accelerator: s("Command+Shift+Space"), ..Default::default() };
    let canonical = migrate_legacy_keybindings(&future, Some(&legacy)).unwrap();

    assert!(has_future_keybindings(&future));
    assert!(!has_future_keybindings(json!({ "version": 1, "commands": {} })));
    assert!(!has_future_keybindings(json!({ "version": 1.5, "commands": {} })));
    assert!(!has_future_keybindings(json!({ "version": "2", "commands": {} })));
    assert!(!should_persist_canonical_keybindings(&future, &canonical));
    assert!(should_persist_canonical_keybindings(Undefined, &canonical));
    assert_eq!(
        code_of(apply_keybinding_mutation(&future, &bind(C::ChatNew, "Command+Alt+N"), None)),
        KeybindingErrorCode::FutureVersion
    );
}

/// ts: normalizes aliases, modifier order, and punctuation
#[test]
fn normalizes_aliases_modifier_order_and_punctuation() {
    assert_eq!(normalize_accelerator("shift+cmd+["), s("Command+Shift+["));
    assert_eq!(normalize_accelerator("option+control+space"), s("Control+Alt+Space"));
    assert_eq!(normalize_accelerator("K"), None);
    assert_eq!(pretty_accelerator_for_platform(Some("Command+Alt+Space"), KeyboardPlatform::Darwin), "⌘⌥Space");
}

/// ts: records physical letter and exact modifiers
#[test]
fn records_physical_letter_and_exact_modifiers() {
    let darwin = KeyboardPlatform::Darwin;
    assert_eq!(accelerator_from_keyboard_event(&event("k", "KeyK", true, false, false), darwin), s("Command+K"));
    assert_eq!(
        accelerator_from_keyboard_event(&event("{", "BracketLeft", true, false, true), darwin),
        s("Command+Shift+[")
    );
    assert_eq!(accelerator_from_keyboard_event(&event("+", "Equal", true, false, true), darwin), s("Command+Shift+="));
}

/// ts: Linux uses Control as the portable primary modifier
#[test]
fn linux_uses_control_as_the_portable_primary_modifier() {
    assert_eq!(pretty_accelerator_for_platform(Some("Command+Alt+Space"), KeyboardPlatform::Linux), "Ctrl+Alt+Space");
    assert_eq!(electron_accelerator_for_platform("Command+Shift+D", Platform::Linux), "CommandOrControl+Shift+D");
    assert_eq!(
        accelerator_from_keyboard_event(&event("k", "KeyK", false, true, false), KeyboardPlatform::Linux),
        s("Command+K")
    );
}

/// rust-only (a main v0.74 title): acceleratorToXdgPortalTrigger converts Aiden canonical bindings to XDG GlobalShortcuts syntax
/// (`main/services/linux-dictation-portal.test.ts`)
#[test]
fn accelerators_convert_to_xdg_global_shortcuts_triggers() {
    for (accelerator, trigger) in [
        ("Command+Shift+D", Some("CTRL+SHIFT+d")),
        ("Control+Alt+Space", Some("ALT+LOGO+space")),
        ("Command+Control+Alt+Shift+F9", Some("CTRL+ALT+SHIFT+LOGO+F9")),
        ("Alt+;", Some("ALT+semicolon")),
        ("Command+[", Some("CTRL+bracketleft")),
        ("Shift+Return", Some("SHIFT+Return")),
        ("", None),
        ("D", None),
    ] {
        assert_eq!(accelerator_to_xdg_portal_trigger(accelerator).as_deref(), trigger, "{accelerator}");
    }
}

fn navigator(data: Option<&str>, agent: Option<&str>) -> NavigatorLike {
    NavigatorLike { user_agent_data_platform: data.map(str::to_owned), user_agent: agent.map(str::to_owned) }
}

/// ts: detectedKeyboardPlatform reads navigator.userAgentData.platform, falls back to userAgent, and defaults to darwin without navigator
#[test]
fn detected_keyboard_platform_reads_navigator_user_agent_data_platform_falls_back_to_user_agent_and_defaults_to_darwin_without_navigator()
 {
    let pretty = |nav: Option<&NavigatorLike>| {
        pretty_accelerator_for_platform(Some("Command+K"), detected_keyboard_platform(nav))
    };
    let mac = navigator(Some("macOS"), Some("Mozilla/5.0 (X11; Linux x86_64)"));
    assert_eq!(detected_keyboard_platform(Some(&mac)), KeyboardPlatform::Darwin);
    assert_eq!(pretty(Some(&mac)), "⌘K");
    assert_eq!(detected_keyboard_platform(Some(&navigator(Some("iOS"), Some("")))), KeyboardPlatform::Darwin);
    let linux = navigator(Some("Linux"), Some("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)"));
    assert_eq!(detected_keyboard_platform(Some(&linux)), KeyboardPlatform::Linux);
    assert_eq!(pretty(Some(&linux)), "Ctrl+K");
    assert_eq!(detected_keyboard_platform(Some(&navigator(Some("Windows"), Some("")))), KeyboardPlatform::Other);
    assert_eq!(
        detected_keyboard_platform(Some(&navigator(
            None,
            Some("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36")
        ))),
        KeyboardPlatform::Darwin
    );
    assert_eq!(
        detected_keyboard_platform(Some(&navigator(
            Some(""),
            Some("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)")
        ))),
        KeyboardPlatform::Darwin
    );
    assert_eq!(
        detected_keyboard_platform(Some(&navigator(
            Some(""),
            Some("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36")
        ))),
        KeyboardPlatform::Linux
    );
    assert_eq!(detected_keyboard_platform(None), KeyboardPlatform::Darwin);
    assert_eq!(pretty(None), "⌘K");
}

/// ts: legacy global settings remain effective until overridden
#[test]
fn legacy_global_settings_remain_effective_until_overridden() {
    let none = LegacyGlobalKeybindings::default();
    assert_eq!(effective_binding(C::ComposerFocus, Undefined, Some(&none)), s("Command+Alt+Space"));
    assert_eq!(effective_binding(C::AssistantOpen, Undefined, Some(&none)), s("Command+Alt+A"));
    let custom = LegacyGlobalKeybindings {
        shortcut_enabled: Some(true),
        shortcut_accelerator: s("Command+Shift+Space"),
        ..Default::default()
    };
    assert_eq!(effective_binding(C::ComposerFocus, Undefined, Some(&custom)), s("Command+Shift+Space"));
    let off = LegacyGlobalKeybindings { dictation_enabled: Some(false), ..Default::default() };
    assert_eq!(effective_binding(C::DictationToggle, Undefined, Some(&off)), None);
    assert_eq!(effective_binding(C::DictationToggle, Undefined, Some(&none)), None);
    let on = LegacyGlobalKeybindings { dictation_enabled: Some(true), ..Default::default() };
    assert_eq!(effective_binding(C::DictationToggle, Undefined, Some(&on)), s("Command+Shift+D"));
}

/// ts: rejects conflicts and reserved bindings without mutating the prior value
#[test]
fn rejects_conflicts_and_reserved_bindings_without_mutating_the_prior_value() {
    let current = normalize_keybinding_overrides(Undefined);
    assert_eq!(
        code_of(apply_keybinding_mutation(&current, &bind(C::ChatNew, "Command+K"), None)),
        KeybindingErrorCode::Conflict
    );
    for reserved in ["Command+Q", "Command+C", "Command+Shift+="] {
        assert_eq!(
            code_of(apply_keybinding_mutation(&current, &bind(C::ChatNew, reserved), None)),
            KeybindingErrorCode::Reserved
        );
    }
    assert_eq!(effective_bindings(&current, None).get(C::ChatNew), Some("Command+N"));
}

/// ts: New chat in… owns Command+Shift+N beside New chat and refuses to share it
#[test]
fn new_chat_in_owns_command_shift_n_beside_new_chat_and_refuses_to_share_it() {
    assert_eq!(eff(C::ChatNewIn, Undefined), s("Command+Shift+N"));
    assert_eq!(eff(C::ChatNew, Undefined), s("Command+N"));
    assert_eq!(
        code_of(apply_keybinding_mutation(Undefined, &bind(C::ChatNew, "Command+Shift+N"), None)),
        KeybindingErrorCode::Conflict
    );
    assert_eq!(
        code_of(apply_keybinding_mutation(Undefined, &bind(C::ChatNewIn, "Command+N"), None)),
        KeybindingErrorCode::Conflict
    );
}

/// ts: a shortcut saved before New chat in… existed keeps Command+Shift+N
#[test]
fn a_shortcut_saved_before_new_chat_in_existed_keeps_command_shift_n() {
    let saved = json!({ "version": 1, "commands": { "chat.new": { "binding": "Command+Shift+N" } } });
    let repaired = repair_keybinding_overrides(&saved).unwrap();
    assert_eq!([eff(C::ChatNew, &repaired), eff(C::ChatNewIn, &repaired)], [s("Command+Shift+N"), None]);
    assert!(should_persist_canonical_keybindings(&saved, &repaired), "the yield is saved once");
    assert_eq!(repair_keybinding_overrides(&repaired).unwrap(), repaired);
    let rebound = apply_keybinding_mutation(&repaired, &bind(C::ChatNewIn, "Command+Alt+N"), None).unwrap();
    assert_eq!([eff(C::ChatNew, &rebound), eff(C::ChatNewIn, &rebound)], [s("Command+Shift+N"), s("Command+Alt+N")]);

    let other = repair_keybinding_overrides(
        json!({ "version": 1, "commands": { "model.change": { "binding": "Command+Shift+N" } } }),
    )
    .unwrap();
    assert_eq!([eff(C::ModelChange, &other), eff(C::ChatNewIn, &other)], [s("Command+Shift+N"), None]);

    let untouched = repair_keybinding_overrides(
        json!({ "version": 1, "commands": { "chat.new": { "binding": "Command+Alt+N" } } }),
    )
    .unwrap();
    assert_eq!(eff(C::ChatNewIn, &untouched), s("Command+Shift+N"));
}

/// ts: back, forward, stop and attach get their keys unless a saved shortcut already uses them
#[test]
fn back_forward_stop_and_attach_get_their_keys_unless_a_saved_shortcut_already_uses_them() {
    let defaults = effective_bindings(Undefined, None);
    assert_eq!(
        [
            defaults.get(C::NavigateBack),
            defaults.get(C::NavigateForward),
            defaults.get(C::ChatStop),
            defaults.get(C::ComposerAttach)
        ],
        [Some("Command+["), Some("Command+]"), Some("Command+."), Some("Command+U")]
    );
    assert_eq!(defaults.get(C::ModelChange), Some("Command+Shift+M"));

    let saved = json!({ "version": 1, "commands": { "chat.search": { "binding": "Command+U" } } });
    let repaired = repair_keybinding_overrides(&saved).unwrap();
    assert_eq!(eff(C::ChatSearch, &repaired), s("Command+U"));
    assert_eq!(eff(C::ComposerAttach, &repaired), None);
    assert_eq!(eff(C::NavigateBack, &repaired), s("Command+["));
    assert_eq!(eff(C::ChatStop, &repaired), s("Command+."));
    let rebound = apply_keybinding_mutation(&repaired, &bind(C::ComposerAttach, "Command+Shift+U"), None).unwrap();
    assert_eq!(eff(C::ComposerAttach, &rebound), s("Command+Shift+U"));
}

/// ts: the Agent Slider steps get ⌥⌘[ and ⌥⌘] unless a saved shortcut already uses them
#[test]
fn the_agent_slider_steps_get_alt_cmd_brackets_unless_a_saved_shortcut_already_uses_them() {
    let defaults = effective_bindings(Undefined, None);
    assert_eq!(
        [defaults.get(C::AgentSliderPrevious), defaults.get(C::AgentSliderNext)],
        [Some("Command+Alt+["), Some("Command+Alt+]")]
    );
    assert!(validate_effective_bindings(&defaults).is_ok());

    let repaired = repair_keybinding_overrides(
        json!({ "version": 1, "commands": { "chat.search": { "binding": "Command+Alt+]" } } }),
    )
    .unwrap();
    assert_eq!(eff(C::ChatSearch, &repaired), s("Command+Alt+]"));
    assert_eq!(eff(C::AgentSliderNext, &repaired), None);
    assert_eq!(eff(C::AgentSliderPrevious, &repaired), s("Command+Alt+["));

    let rebound = apply_keybinding_mutation(Undefined, &bind(C::AgentSliderNext, "Command+Alt+N"), None).unwrap();
    assert_eq!(eff(C::AgentSliderNext, &rebound), s("Command+Alt+N"));
}

/// ts: Find in chat gets Command+F unless a saved shortcut already uses it
#[test]
fn find_in_chat_gets_command_f_unless_a_saved_shortcut_already_uses_it() {
    assert_eq!(eff(C::ChatFind, repair_keybinding_overrides(Undefined).unwrap()), s("Command+F"));
    let saved = json!({ "version": 1, "commands": { "chat.search": { "binding": "Command+F" } } });
    let repaired = repair_keybinding_overrides(&saved).unwrap();
    assert_eq!(eff(C::ChatSearch, &repaired), s("Command+F"));
    assert_eq!(eff(C::ChatFind, &repaired), None);
}

/// ts: design mode toggles on Command+Shift+L unless a saved shortcut already uses it
#[test]
fn design_mode_toggles_on_command_shift_l_unless_a_saved_shortcut_already_uses_it() {
    assert_eq!(eff(C::DesignToggle, repair_keybinding_overrides(Undefined).unwrap()), s("Command+Shift+L"));
    let saved = json!({ "version": 1, "commands": { "chat.search": { "binding": "Command+Shift+L" } } });
    let repaired = repair_keybinding_overrides(&saved).unwrap();
    assert_eq!(eff(C::ChatSearch, &repaired), s("Command+Shift+L"), "the saved choice wins");
    assert_eq!(eff(C::DesignToggle, &repaired), None);
    let dictation = apply_keybinding_mutation(
        Undefined,
        &KeybindingMutation::SetDisabled { command_id: C::DictationToggle, disabled: false },
        None,
    )
    .unwrap();
    assert_eq!(
        [eff(C::DictationToggle, &dictation), eff(C::DesignToggle, &dictation)],
        [s("Command+Shift+D"), s("Command+Shift+L")]
    );
}

/// ts: with design mode unavailable, Command+Shift+L stays free and nothing is saved for the toggle
#[test]
fn with_design_mode_unavailable_command_shift_l_stays_free_and_nothing_is_saved_for_the_toggle() {
    let rules = BindingRules::new().with_unavailable([CommandCapability::DesignMode]);
    assert_eq!(
        rules.effective_binding(C::DesignToggle, rules.repair_keybinding_overrides(Undefined).unwrap(), None),
        None
    );
    for replace in [false, true] {
        let next = rules
            .apply_keybinding_mutation(
                Undefined,
                &KeybindingMutation::Bind { command_id: C::ChatSearch, binding: "Command+Shift+L".into(), replace },
                None,
            )
            .unwrap();
        assert_eq!(rules.effective_binding(C::ChatSearch, &next, None), s("Command+Shift+L"));
        assert_eq!(next.command_entry("design.toggle"), None, "replace: {replace}");
    }
    let saved = json!({ "version": 1, "commands": { "chat.search": { "binding": "Command+Shift+L" } } });
    let repaired = rules.repair_keybinding_overrides(&saved).unwrap();
    assert_eq!(rules.effective_binding(C::ChatSearch, &repaired, None), s("Command+Shift+L"));
    assert_eq!(repaired.command_entry("design.toggle"), None, "no permanent disabled override");
    assert!(!should_persist_canonical_keybindings(&saved, &repaired));

    let all = BindingRules::new();
    let later = all.repair_keybinding_overrides(&repaired).unwrap();
    assert_eq!(all.effective_binding(C::ChatSearch, &later, None), s("Command+Shift+L"));
    assert_eq!(all.effective_binding(C::DesignToggle, &later, None), None);
    assert_eq!(
        all.effective_binding(C::DesignToggle, all.repair_keybinding_overrides(Undefined).unwrap(), None),
        s("Command+Shift+L")
    );
}

/// ts: a shortcut saved for New chat keeps Command+Shift+O ahead of Open folder
#[test]
fn a_shortcut_saved_for_new_chat_keeps_command_shift_o_ahead_of_open_folder() {
    let saved = json!({ "version": 1, "commands": { "chat.new": { "binding": "Command+Shift+O" } } });
    let repaired = repair_keybinding_overrides(&saved).unwrap();
    assert_eq!([eff(C::ChatNew, &repaired), eff(C::WorkspaceOpenFolder, &repaired)], [s("Command+Shift+O"), None]);
    assert_eq!(migrate_legacy_keybindings(&saved, None).unwrap(), repaired, "startup repairs through the same path");
    assert!(should_persist_canonical_keybindings(&saved, &repaired), "the yield is saved once");
    assert_eq!(repair_keybinding_overrides(&repaired).unwrap(), repaired);
    let rebound = apply_keybinding_mutation(&repaired, &bind(C::WorkspaceOpenFolder, "Command+Alt+O"), None).unwrap();
    assert_eq!(
        [eff(C::ChatNew, &rebound), eff(C::WorkspaceOpenFolder, &rebound)],
        [s("Command+Shift+O"), s("Command+Alt+O")]
    );
}

/// ts: a shortcut saved before the subagent tray existed keeps Command+Shift+S
#[test]
fn a_shortcut_saved_before_the_subagent_tray_existed_keeps_command_shift_s() {
    let saved = json!({ "version": 1, "commands": { "model.change": { "binding": "Command+Shift+S" } } });
    let repaired = migrate_legacy_keybindings(&saved, None).unwrap();
    assert_eq!([eff(C::ModelChange, &repaired), eff(C::SubagentsToggleTray, &repaired)], [s("Command+Shift+S"), None]);
    assert_eq!(repair_keybinding_overrides(&repaired).unwrap(), repaired);
    assert_eq!(
        eff(C::SubagentsToggleTray, repair_keybinding_overrides(json!({ "version": 1, "commands": {} })).unwrap()),
        s("Command+Shift+S")
    );
}

/// ts: catalog defaults remain conflict-free and avoid native role accelerators
#[test]
fn catalog_defaults_remain_conflict_free_and_avoid_native_role_accelerators() {
    assert!(validate_effective_bindings(&effective_bindings(Undefined, None)).is_ok());
    assert_eq!(eff(C::SidebarToggle, Undefined), s("Command+B"));
}

/// ts: reset removes only the selected override
#[test]
fn reset_removes_only_the_selected_override() {
    let changed = apply_keybinding_mutation(Undefined, &bind(C::ChatNew, "Command+Alt+N"), None).unwrap();
    let reset =
        apply_keybinding_mutation(&changed, &KeybindingMutation::Reset { command_id: C::ChatNew }, None).unwrap();
    assert_eq!(reset.command_entry("chat.new"), None);
    assert_eq!(eff(C::ChatNew, &reset), s("Command+N"));
}

/// ts: first mutation atomically migrates and preserves legacy global settings
#[test]
fn first_mutation_atomically_migrates_and_preserves_legacy_global_settings() {
    let legacy = LegacyGlobalKeybindings {
        shortcut_enabled: Some(true),
        shortcut_accelerator: s("Command+Shift+Space"),
        dictation_enabled: Some(false),
        assistant: Some(LegacyAssistantHotkey { hotkey_enabled: Some(true), hotkey_accelerator: s("Command+Shift+A") }),
        ..Default::default()
    };
    let changed =
        apply_keybinding_mutation(Undefined, &bind(C::TerminalToggle, "Command+Control+T"), Some(&legacy)).unwrap();
    assert_eq!(eff(C::ComposerFocus, &changed), s("Command+Shift+Space"));
    assert_eq!(eff(C::DictationToggle, &changed), None);
    assert_eq!(eff(C::AssistantOpen, &changed), s("Command+Shift+A"));
    assert_eq!(eff(C::TerminalToggle, &changed), s("Command+Control+T"));
}

/// ts: reset after migration returns the catalog default instead of the legacy value
#[test]
fn reset_after_migration_returns_the_catalog_default_instead_of_the_legacy_value() {
    let legacy = LegacyGlobalKeybindings {
        shortcut_enabled: Some(true),
        shortcut_accelerator: s("Command+Shift+Space"),
        ..Default::default()
    };
    let migrated = migrate_legacy_keybindings(Undefined, Some(&legacy)).unwrap();
    let changed = apply_keybinding_mutation(&migrated, &bind(C::ComposerFocus, "Command+Control+Space"), None).unwrap();
    let reset =
        apply_keybinding_mutation(&changed, &KeybindingMutation::Reset { command_id: C::ComposerFocus }, None).unwrap();
    assert_eq!(eff(C::ComposerFocus, &reset), s("Command+Alt+Space"));
}

/// ts: migration preserves a legacy global collision by disabling the new local default
#[test]
fn migration_preserves_a_legacy_global_collision_by_disabling_the_new_local_default() {
    let legacy = LegacyGlobalKeybindings {
        shortcut_enabled: Some(true),
        shortcut_accelerator: s("Command+N"),
        ..Default::default()
    };
    let migrated = migrate_legacy_keybindings(Undefined, Some(&legacy)).unwrap();
    assert_eq!(eff(C::ComposerFocus, &migrated), s("Command+N"));
    assert_eq!(eff(C::ChatNew, &migrated), None);
}

/// ts: normalization tolerates malformed canonical data and preserves future commands
#[test]
fn normalization_tolerates_malformed_canonical_data_and_preserves_future_commands() {
    assert_eq!(eff(C::ChatNew, json!({ "version": 1 })), s("Command+N"));
    let normalized = normalize_keybinding_overrides(json!({
        "version": 1,
        "commands": {
            "future.command": { "binding": "Command+Shift+U", "metadata": { "source": "future" } },
            "chat.new": { "binding": "Command+N", "futurePolicy": { "mode": "future" } },
        },
    }));
    let changed = apply_keybinding_mutation(&normalized, &bind(C::TerminalToggle, "Command+Control+T"), None).unwrap();
    assert_eq!(
        changed.command_entry("future.command"),
        Some(&json!({ "binding": "Command+Shift+U", "metadata": { "source": "future" } }))
    );
    // deepEqual ignores key order; the JS spread puts future fields first, which the Rust
    // document also does (checked byte-for-byte below).
    assert_eq!(
        aiden_json::to_string(changed.command_entry("chat.new").unwrap()),
        r#"{"futurePolicy":{"mode":"future"},"binding":"Command+N"}"#
    );
    let rebound = apply_keybinding_mutation(&changed, &bind(C::ChatNew, "Command+Alt+N"), None).unwrap();
    assert_eq!(
        rebound.command_entry("chat.new"),
        Some(&json!({ "futurePolicy": { "mode": "future" }, "binding": "Command+Alt+N", "disabled": false }))
    );
    let reset =
        apply_keybinding_mutation(&rebound, &KeybindingMutation::Reset { command_id: C::ChatNew }, None).unwrap();
    assert_eq!(reset.command_entry("chat.new"), Some(&json!({ "futurePolicy": { "mode": "future" } })));

    // `__proto__` is an ordinary key here: kept as an unknown command, never a prototype.
    let prototype_safe = normalize_keybinding_overrides(
        aiden_json::parse(r#"{"version":1,"commands":{"__proto__":{"settings.open":{"binding":"NotAnAccelerator"}}}}"#)
            .unwrap(),
    );
    assert_eq!(
        prototype_safe.command_entry("__proto__"),
        Some(&json!({ "settings.open": { "binding": "NotAnAccelerator" } }))
    );
    assert_eq!(eff(C::SettingsOpen, &prototype_safe), s("Command+,"));
}

/// ts: current keybinding edits, resets, and repairs preserve unknown root fields
#[test]
fn current_keybinding_edits_resets_and_repairs_preserve_unknown_root_fields() {
    let policy = json!({ "owner": "newer-build", "revision": 3 });
    let source = json!({ "version": 1, "futurePolicy": policy.clone(), "commands": { "chat.new": { "binding": "Command+Alt+N" } } });
    let normalized = normalize_keybinding_overrides(&source);
    let edited = apply_keybinding_mutation(&normalized, &bind(C::TerminalToggle, "Command+Control+T"), None).unwrap();
    let reset =
        apply_keybinding_mutation(&edited, &KeybindingMutation::Reset { command_id: C::TerminalToggle }, None).unwrap();
    let repaired = repair_keybinding_overrides(json!({
        "version": 1, "futurePolicy": policy.clone(), "commands": { "chat.new": { "binding": "Command+C" } },
    }))
    .unwrap();
    for document in [&normalized, &edited, &reset, &repaired] {
        assert_eq!(document.root_field("futurePolicy"), Some(&policy));
    }
}

/// ts: an assigned default-unbound command can be disabled and re-enabled
#[test]
fn an_assigned_default_unbound_command_can_be_disabled_and_re_enabled() {
    let assigned = apply_keybinding_mutation(Undefined, &bind(C::ModelChange, "Command+Shift+M"), None).unwrap();
    let set = |doc: &aiden_keymap::KeybindingOverrides, disabled| {
        apply_keybinding_mutation(doc, &KeybindingMutation::SetDisabled { command_id: C::ModelChange, disabled }, None)
            .unwrap()
    };
    let disabled = set(&assigned, true);
    let reenabled = set(&disabled, false);
    assert_eq!(eff(C::ModelChange, &disabled), None);
    assert_eq!(eff(C::ModelChange, &reenabled), s("Command+Shift+M"));
}

/// ts: explicitly enabling dictation uses its opt-in default binding
#[test]
fn explicitly_enabling_dictation_uses_its_opt_in_default_binding() {
    let enabled = apply_keybinding_mutation(
        Undefined,
        &KeybindingMutation::SetDisabled { command_id: C::DictationToggle, disabled: false },
        None,
    )
    .unwrap();
    assert_eq!(eff(C::DictationToggle, &enabled), s("Command+Shift+D"));
    let round_trip = aiden_json::parse(&aiden_json::to_string(enabled.as_value())).unwrap();
    assert_eq!(eff(C::DictationToggle, normalize_keybinding_overrides(&round_trip)), s("Command+Shift+D"));
}

/// ts: enabling a persisted null binding restores its catalog default
#[test]
fn enabling_a_persisted_null_binding_restores_its_catalog_default() {
    let enabled = apply_keybinding_mutation(
        json!({ "version": 1, "commands": { "chat.new": { "binding": null } } }),
        &KeybindingMutation::SetDisabled { command_id: C::ChatNew, disabled: false },
        None,
    )
    .unwrap();
    assert_eq!(eff(C::ChatNew, &enabled), s("Command+N"));
    assert_eq!(enabled.command_entry("chat.new").and_then(|e| e.get("binding")), Some(&Value::from("Command+N")));
}

/// ts: disjoint renderer scopes can share a binding safely
#[test]
fn disjoint_renderer_scopes_can_share_a_binding_safely() {
    let shared = apply_keybinding_mutation(Undefined, &bind(C::TerminalToggle, "Command+S"), None).unwrap();
    assert_eq!(eff(C::TerminalToggle, &shared), s("Command+S"));
    assert_eq!(eff(C::FileSave, &shared), s("Command+S"));
}

/// ts: native menu accelerators cannot share a renderer-scoped binding
#[test]
fn native_menu_accelerators_cannot_share_a_renderer_scoped_binding() {
    assert_eq!(
        code_of(apply_keybinding_mutation(Undefined, &bind(C::ChatNew, "Command+S"), None)),
        KeybindingErrorCode::Conflict
    );
}

/// ts: repairs V1 bindings accepted before native-menu scope and role reservations
#[test]
fn repairs_v1_bindings_accepted_before_native_menu_scope_and_role_reservations() {
    let scoped = repair_keybinding_overrides(json!({
        "version": 1, "commands": { "chat.new": { "binding": "Command+S", "futurePolicy": { "version": 2 } } },
    }))
    .unwrap();
    assert_eq!(eff(C::ChatNew, &scoped), s("Command+N"));
    assert_eq!(eff(C::FileSave, &scoped), s("Command+S"));
    assert_eq!(scoped.command_entry("chat.new"), Some(&json!({ "futurePolicy": { "version": 2 } })));

    let role = migrate_legacy_keybindings(
        json!({ "version": 1, "commands": { "chat.new": { "binding": "Command+C" }, "future.command": { "binding": "Command+Shift+U" } } }),
        None,
    )
    .unwrap();
    assert_eq!(eff(C::ChatNew, &role), s("Command+N"));
    assert_eq!(role.command_entry("future.command"), Some(&json!({ "binding": "Command+Shift+U" })));
    assert!(validate_effective_bindings(&effective_bindings(&role, None)).is_ok());
}

/// ts: explicit replacement disables the previous owner atomically
#[test]
fn explicit_replacement_disables_the_previous_owner_atomically() {
    let replaced = apply_keybinding_mutation(
        Undefined,
        &KeybindingMutation::Bind { command_id: C::TerminalToggle, binding: "Command+N".into(), replace: true },
        None,
    )
    .unwrap();
    assert_eq!(eff(C::TerminalToggle, &replaced), s("Command+N"));
    assert_eq!(eff(C::ChatNew, &replaced), None);
}

/// ts: quickChat.toggle defaults to Command+Shift+Space but yields to legacy global bindings and V1 custom overrides
#[test]
fn quick_chat_toggle_defaults_to_command_shift_space_but_yields_to_legacy_global_bindings_and_v1_custom_overrides() {
    assert_eq!(eff(C::QuickChatToggle, Undefined), s("Command+Shift+Space"));
    let dictation = LegacyGlobalKeybindings {
        dictation_enabled: Some(true),
        dictation_accelerator: s("Command+Shift+Space"),
        ..Default::default()
    };
    let migrated = migrate_legacy_keybindings(Undefined, Some(&dictation)).unwrap();
    assert_eq!(eff(C::DictationToggle, &migrated), s("Command+Shift+Space"));
    assert_eq!(eff(C::QuickChatToggle, &migrated), None);

    let assistant = LegacyGlobalKeybindings {
        assistant: Some(LegacyAssistantHotkey {
            hotkey_enabled: Some(true),
            hotkey_accelerator: s("Command+Shift+Space"),
        }),
        ..Default::default()
    };
    let migrated = migrate_legacy_keybindings(Undefined, Some(&assistant)).unwrap();
    assert_eq!(eff(C::AssistantOpen, &migrated), s("Command+Shift+Space"));
    assert_eq!(eff(C::QuickChatToggle, &migrated), None);

    let repaired = repair_keybinding_overrides(
        json!({ "version": 1, "commands": { "chat.search": { "binding": "Command+Shift+Space" } } }),
    )
    .unwrap();
    assert_eq!(eff(C::ChatSearch, &repaired), s("Command+Shift+Space"));
    assert_eq!(eff(C::QuickChatToggle, &repaired), None);
}

/// ts: 4c: designCanvas.find and chat.find share Command+F without a conflict
#[test]
fn t4c_design_canvas_find_and_chat_find_share_command_f_without_a_conflict() {
    let bindings = effective_bindings(Undefined, None);
    assert!(validate_effective_bindings(&bindings).is_ok());
    assert_eq!(bindings.get(C::DesignCanvasFind), Some("Command+F"));
    assert_eq!(bindings.get(C::ChatFind), Some("Command+F"));
}

/// ts: 4c: designCanvas.find conflicts with every other chat and app command
#[test]
fn t4c_design_canvas_find_conflicts_with_every_other_chat_and_app_command() {
    for binding in ["Command+.", "Command+U", "Command+Shift+,"] {
        assert_eq!(
            code_of(apply_keybinding_mutation(Undefined, &bind(C::DesignCanvasFind, binding), None)),
            KeybindingErrorCode::Conflict,
            "{binding}"
        );
    }
}

/// ts: 4c: with designLive unavailable designCanvas.find claims no shortcut
#[test]
fn t4c_with_design_live_unavailable_design_canvas_find_claims_no_shortcut() {
    let rules = BindingRules::new().with_unavailable([CommandCapability::DesignLive]);
    assert_eq!(rules.effective_binding(C::DesignCanvasFind, Undefined, None), None);
    let overrides = rules.apply_keybinding_mutation(Undefined, &bind(C::ChatFind, "Command+G"), None).unwrap();
    let overrides = rules.apply_keybinding_mutation(&overrides, &bind(C::ChatStop, "Command+F"), None).unwrap();
    assert_eq!(rules.effective_binding(C::ChatStop, &overrides, None), s("Command+F"));
    assert_eq!(overrides.command_entry("designCanvas.find"), None, "nothing saved for it");
}

/// ts: 4c: a saved chat command on Command+F keeps it, and designCanvas.find is saved disabled
#[test]
fn t4c_a_saved_chat_command_on_command_f_keeps_it_and_design_canvas_find_is_saved_disabled() {
    let saved = json!({ "version": 1, "commands": { "chat.find": { "binding": "Command+G" }, "chat.stop": { "binding": "Command+F" } } });
    let repaired = repair_keybinding_overrides(&saved).unwrap();
    assert_eq!(eff(C::ChatStop, &repaired), s("Command+F"));
    assert_eq!(repaired.command_entry("designCanvas.find"), Some(&json!({ "disabled": true })));
    assert_eq!(eff(C::DesignCanvasFind, &repaired), None);
}

/// ts: 4c: rebinding Find a frame onto ⌘. is refused as Stop reply's
#[test]
fn t4c_rebinding_find_a_frame_onto_cmd_period_is_refused_as_stop_replys() {
    let current = normalize_keybinding_overrides(Undefined);
    let Err(error) = apply_keybinding_mutation(&current, &bind(C::DesignCanvasFind, "Command+."), None) else {
        panic!("expected a conflict");
    };
    assert_eq!(error.code, KeybindingErrorCode::Conflict);
    assert!(error.message.contains("already used by Stop reply"), "{}", error.message);
}
