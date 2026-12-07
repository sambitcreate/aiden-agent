//! port-of: tests/e2e/workspace-settings.spec.ts

use aiden_desktop::environment_ui::{WS_SETTINGS_DIALOG_KEY, WS_SETTINGS_DONE_KEY};
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_feature_settings::workspace_settings::{WORKSPACE_NAME_INPUT_KEY, WorkspaceSettingsTab, tab_key};
use aiden_json::{Value, json};
use aiden_shell::top_bar::TITLE_KEY;

fn request_with(app: &AppHarness, prompt: &str) -> String {
    app.provider
        .requests()
        .into_iter()
        .map(|r| aiden_json::to_string(&r.body))
        .rfind(|body| body.contains(prompt))
        .unwrap_or_default()
}

fn workspace_record(app: &AppHarness) -> Value {
    let local = read_json(&app.paths().user_data.join("config.json"));
    local.get("workspaces").and_then(Value::as_array).and_then(|list| list.first()).cloned().unwrap_or(Value::Null)
}

fn send(app: &mut AppHarness, text: &str) {
    app.fill(COMPOSER_INPUT_KEY, text);
    app.click_button("Send message");
    app.pump();
}

/// ts: a skill switched off in Workspace settings is gone from the next message
#[test]
fn a_skill_switched_off_in_workspace_settings_is_gone_from_the_next_message() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();

    // Seed configured skill via the real desktop skills:save handler.
    let skill = json!({
        "id": "skill-release-notes",
        "name": "Release notes",
        "description": "Draft release notes from merged changes.",
        "instructions": "Write release notes.",
        "enabled": true
    });
    app.h.update(|s, _| {
        aiden_desktop::turns::skills::save_skill(s, &skill).expect("save_skill succeeds");
    });
    app.pump();

    send(&mut app, "Workspace settings check one");
    app.wait_until("chat title menu", |a| a.h.by_key(TITLE_KEY).is_some() && a.state().top.persisted);
    app.wait_until("first request carries Release notes skill", |a| {
        request_with(a, "Workspace settings check one").contains("<name>Release notes</name>")
    });

    // Open Workspace settings from the workspace row's ⋯ menu in the sidebar.
    app.click_button("Actions for Aiden E2E workspace");
    app.pump();
    app.click_role("menuitem", "Workspace settings\u{2026}");
    app.wait_until("Workspace settings dialog", |a| a.role("dialog", "Workspace settings").is_some());
    app.pump();

    // Edit Workspace name, then press Escape: first Escape undoes the edit and keeps the dialog open.
    app.h.click(WORKSPACE_NAME_INPUT_KEY);
    app.pump();
    app.fill(WORKSPACE_NAME_INPUT_KEY, "Renamed by mistake");
    app.pump();
    // The closing menu never pulls focus out of the field (which would save the half-typed name).
    assert!(app.role("menuitem", "Workspace settings\u{2026}").is_none(), "the workspace menu has closed");
    assert_eq!(app.h.focused().as_deref(), Some(WORKSPACE_NAME_INPUT_KEY), "the name field keeps focus");
    assert_eq!(app.state().environment_ui.workspace_settings_ui.name_edit.text, "Renamed by mistake");

    app.press("Escape");
    app.pump();
    assert!(app.role("dialog", "Workspace settings").is_some(), "first Escape keeps dialog open");
    assert_eq!(
        app.state().environment_ui.workspace_settings_ui.name_edit.text,
        "Aiden E2E workspace",
        "first Escape reverts edited name"
    );

    // Switch to Skills tab and toggle Release notes off.
    app.click_role("tab", "Skills");
    app.pump();
    assert!(app.role("switch", "Use Release notes in this workspace").is_some(), "Release notes switch");
    assert!(app.has_state("switch", "Use Release notes in this workspace", "checked"), "skill starts on");
    app.click_role("switch", "Use Release notes in this workspace");
    app.pump();
    assert!(app.role("switch", "Use Release notes in this workspace").is_some(), "Release notes switch after toggle");
    assert!(!app.has_state("switch", "Use Release notes in this workspace", "checked"), "skill is now off");
    assert!(app.has_text("Off here"), "Off here badge is visible");

    let record = workspace_record(&app);
    assert_eq!(
        record.get("disabledSkills"),
        Some(&json!(["release notes"])),
        "disabledSkills persisted in workspace record: {record:?}"
    );
    assert_eq!(
        record.get("name").and_then(Value::as_str),
        Some("Aiden E2E workspace"),
        "half-typed name was never saved"
    );

    // Arrow keys move between sections, and Done closes the dialog.
    app.h.focus(tab_key(WorkspaceSettingsTab::Skills));
    app.pump();
    app.press("ArrowDown");
    app.pump();
    assert!(app.role("tab", "Connectors").is_some(), "Connectors tab");
    assert!(app.has_state("tab", "Connectors", "selected"), "ArrowDown selects Connectors tab");
    assert!(
        app.has_text("No connectors yet. Add one in Settings \u{2192} Connectors."),
        "empty connectors callout is visible"
    );

    app.h.click(WS_SETTINGS_DONE_KEY);
    app.wait_until("Workspace settings closed", |a| a.h.by_key(WS_SETTINGS_DIALOG_KEY).is_none());

    // Next message no longer includes Release notes in the prompt.
    send(&mut app, "Workspace settings check two");
    app.wait_until("second request sent", |a| !request_with(a, "Workspace settings check two").is_empty());
    let second_body = request_with(&app, "Workspace settings check two");
    assert!(
        !second_body.contains("<name>Release notes</name>"),
        "Release notes skill should be absent from next message: {second_body}"
    );

    // Shortcut Cmd/Ctrl+Shift+, opens the same dialog for the active workspace, and Escape closes it.
    app.h.click(COMPOSER_INPUT_KEY);
    app.pump();
    // `mod` is Meta on macOS and Control elsewhere (TS: Meta/Control+Shift+Comma).
    app.press("mod+shift+,");
    app.wait_until("shortcut opens Workspace settings dialog", |a| a.role("dialog", "Workspace settings").is_some());
    app.press("Escape");
    app.wait_until("Escape closes Workspace settings dialog", |a| a.role("dialog", "Workspace settings").is_none());
}

#[test]
fn workspace_settings_dialog_memory_switch_and_open_memory_settings() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Memory WS E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    // Open the real app's Workspace settings dialog from the sidebar ⋯ menu.
    app.click_button("Actions for Memory WS E2E");
    app.pump();
    app.click_role("menuitem", "Workspace settings\u{2026}");
    app.wait_until("Workspace settings dialog", |a| a.role("dialog", "Workspace settings").is_some());
    app.pump();

    // Unset `memoryEnabled` on the workspace reads as checked (on) and enabled.
    assert!(app.role("switch", "Use memory in this workspace").is_some(), "workspace memory switch");
    assert!(app.has_state("switch", "Use memory in this workspace", "checked"), "unset memoryEnabled means on");
    assert!(!app.is_disabled("switch", "Use memory in this workspace"), "enabled when global memory is on");

    // Turn global memory off in Settings: the switch disables, shows the note, and Open Memory settings navigates to Settings → Memory.
    app.h.update(|s, _| {
        if let Some(settings) = s.settings.as_mut() {
            settings.extra.insert("memoryEnabled", Value::Bool(false));
        }
        s.sync();
    });
    app.pump();
    assert!(app.role("switch", "Use memory in this workspace").is_some(), "workspace memory switch when global off");
    assert!(app.is_disabled("switch", "Use memory in this workspace"), "disabled when global memory is off");
    assert!(app.has_text("Memory is off in Settings. This choice applies when it's back on."));

    app.click_button("Open Memory settings");
    app.wait_until("dialog closed and navigated to Memory settings", |a| {
        a.role("dialog", "Workspace settings").is_none()
            && a.state().settings_ui.section == aiden_settings_core::SettingsSection::Memory
    });
}
