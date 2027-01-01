//! port-of: tests/e2e/workspace-settings.spec.ts

use aiden_desktop::environment_ui::{WS_SETTINGS_DIALOG_KEY, WS_SETTINGS_DONE_KEY};
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_feature_settings::workspace_settings::{
    WORKSPACE_MEMORY_SWITCH_KEY, WORKSPACE_NAME_INPUT_KEY, WorkspaceSettingsTab, tab_key,
};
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
        app.has_text("No connectors yet. Add one in Settings \u{2192} Skills & Connectors \u{2192} Connectors."),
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

/// The dialog's lists are the shared menu: Escape closes the list and not the dialog, arrows walk it,
/// Return chooses, and choosing the access already set saves nothing.
#[test]
fn workspace_settings_lists_take_the_keys() {
    const ACCESS: &str = aiden_feature_settings::workspace_settings::WORKSPACE_ACCESS_KEY;
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        let skill = json!({
            "id": "skill-release-notes", "name": "Release notes", "description": "Draft notes.",
            "instructions": "Write release notes.", "enabled": true
        });
        aiden_desktop::turns::skills::save_skill(s, &skill).expect("save_skill succeeds");
    });
    app.pump();
    app.press("mod+shift+,");
    app.wait_until("Workspace settings dialog", |a| a.role("dialog", "Workspace settings").is_some());

    // The folder's path is cut to one line.
    let path = app.h.by_key("workspace-settings-folder-path").expect("the folder's path").info;
    assert!(path.text.as_deref().is_some_and(|text| text.len() > 80), "a path too long for the row: {:?}", path.text);
    assert!(path.rect[3] < 24.0, "one line: {:?}", path.rect);

    let options = |app: &AppHarness| app.h.all_by_role("option").len();
    app.h.focus(ACCESS);
    app.press("Enter");
    app.pump();
    assert_eq!(options(&app), 2);
    app.press("Escape");
    app.pump();
    assert_eq!(options(&app), 0);
    assert!(app.role("dialog", "Workspace settings").is_some(), "Escape closed only the list");
    let before = workspace_record(&app);
    app.h.focus(ACCESS);
    app.press("Enter");
    app.pump();
    app.press("Enter");
    app.pump();
    assert_eq!((options(&app), workspace_record(&app)), (0, before), "the access already set");
    app.h.focus(ACCESS);
    app.press("Enter");
    app.pump();
    app.press("ArrowDown");
    app.press("Enter");
    app.pump();
    assert_eq!(options(&app), 0);
    app.wait_until("the access to be saved", |a| !a.is_disabled("combobox", "Folder access"));
    assert_eq!(workspace_record(&app).get("permission").and_then(Value::as_str), Some("none"));
    app.click_key(ACCESS);
    app.click_role("option", "Work in this folder");
    app.wait_until("the access to be saved", |a| !a.is_disabled("combobox", "Folder access"));
    assert_ne!(workspace_record(&app).get("permission").and_then(Value::as_str), Some("none"));

    app.click_role("tab", "Skills");
    app.pump();
    app.click_button("More skills actions");
    app.pump();
    assert!(app.role("menuitem", "Turn all on here").is_some());
    app.press("Escape");
    app.pump();
    assert!(app.role("menuitem", "Turn all on here").is_none());
    assert!(app.role("dialog", "Workspace settings").is_some());
    app.click_button("More skills actions");
    app.pump();
    app.click_role("menuitem", "Turn all off here");
    app.pump();
    assert!(!app.has_state("switch", "Use Release notes in this workspace", "checked"));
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

    // A choice that does not save says so, and the switch shows what is saved.
    let workspace = app.state().workspaces[0].id.clone();
    let gate = std::sync::Arc::clone(&app.state().workspace_changes.mutations);
    let held = gate.begin(&workspace).expect("another change holds the workspace");
    app.h.update(|_, tx| tx.scroll_into_view(WORKSPACE_MEMORY_SWITCH_KEY));
    app.pump();
    app.click_key(WORKSPACE_MEMORY_SWITCH_KEY);
    app.pump();
    drop(held);
    assert!(app.state().live_toasts().is_empty(), "the dialog's banner says it");
    assert!(app.has_text_containing("Couldn't change memory for this workspace."));
    assert!(app.has_state("switch", "Use memory in this workspace", "checked"));

    // The banner covers every tab, and Retry saves the choice.
    app.click_role("tab", "Skills");
    app.pump();
    app.click_button("Retry");
    app.wait_until("the banner to go", |a| !a.has_text_containing("Couldn't change memory for this workspace."));
    assert_eq!(workspace_record(&app).get("memoryEnabled"), Some(&Value::Bool(false)));
    app.click_role("tab", "General");
    app.pump();
    app.h.update(|_, tx| tx.scroll_into_view(WORKSPACE_MEMORY_SWITCH_KEY));
    app.pump();
    app.click_key(WORKSPACE_MEMORY_SWITCH_KEY);
    app.pump();
    assert!(app.has_state("switch", "Use memory in this workspace", "checked"));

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

    // This visit leads back to the dialog; a later one, by another route, leads back to the app.
    assert!(app.button("Back to Memory WS E2E").is_some());
    app.press("mod+n");
    app.pump();
    app.press("mod+,");
    app.wait_until("Settings again", |a| a.role("navigation", "Settings").is_some());
    assert!(app.button("Back to app").is_some());
}

/// rust-only: workspace-settings-dialog.tsx:990 (a row's link names its connector)
#[test]
fn a_connector_settings_decided_links_to_settings_by_name() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    let server = json!({
        "id": "mcp-files",
        "name": "Files",
        "transport": "stdio",
        "command": "/usr/bin/true",
        "args": [],
        "enabled": false
    });
    app.state()
        .services
        .stores
        .portable
        .update(
            |doc| {
                if let Some(object) = doc.as_object_mut() {
                    object.insert("mcpServers", Value::Array(vec![server]));
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("save mcpServers");

    app.click_button("Actions for Aiden E2E workspace");
    app.pump();
    app.click_role("menuitem", "Workspace settings\u{2026}");
    app.wait_until("Workspace settings dialog", |a| a.role("dialog", "Workspace settings").is_some());
    app.click_role("tab", "Connectors");
    app.wait_until("the link that names its connector", |a| a.role("button", "Change Files in Settings").is_some());
    app.click_button("Change Files in Settings");
    app.wait_until("Settings \u{2192} Connectors", |a| {
        a.h.by_key(WS_SETTINGS_DIALOG_KEY).is_none() && a.role("heading", "Connectors").is_some()
    });
}
