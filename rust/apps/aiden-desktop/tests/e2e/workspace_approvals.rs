//! port-of: renderer/components/settings/approval-mode-settings.test.tsx
//!
//! The workspace half of the file, driven through the real Workspace settings dialog
//! (`Workspace settings…` in the workspace chip menu), which renders
//! `workspace_approval_fields` from the app's own workspace record and Settings.

use aiden_core::Platform;
use aiden_desktop::environment_ui::{WS_SETTINGS_DIALOG_KEY, WS_SETTINGS_DONE_KEY};
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_json::Value;
use aiden_shell::top_bar::{CHIP_KEY, TITLE_KEY};

fn launch(permission: &str, platform: Platform) -> AppHarness {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_workspace_permission(permission)
            .with_platform(platform),
    );
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    if permission != "full" {
        // `#1047` (`origin/main` `renderer/components/onboarding-flow.tsx:2022-2034`) writes
        // `approvalMode: "auto"` onto an uncustomized starter workspace at finish; reset to
        // follow Settings so these tests exercise the uncustomized ("Use Settings") state.
        app.h.update(|s, _| {
            aiden_feature_composer::ComposerHost::change_workspace_approvals(
                s,
                aiden_feature_composer::ComposerApprovalsPatch { approval_mode: Some(None), permission: None },
            )
            .expect("follow global mode");
        });
        app.pump();
    }
    app.fill(COMPOSER_INPUT_KEY, "Approvals check");
    app.click_button("Send message");
    app.wait_until("chat title menu", |a| a.h.by_key(TITLE_KEY).is_some() && a.state().top.persisted);
    open_workspace_settings(&mut app);
    app
}

fn open_workspace_settings(app: &mut AppHarness) {
    app.h.click(CHIP_KEY);
    app.pump();
    app.click_role("menuitem", "Workspace settings\u{2026}");
    app.wait_until("Workspace settings dialog", |a| a.h.by_key(WS_SETTINGS_DIALOG_KEY).is_some());
    app.pump();
}

fn close_workspace_settings(app: &mut AppHarness) {
    app.h.click(WS_SETTINGS_DONE_KEY);
    app.wait_until("Workspace settings closed", |a| a.h.by_key(WS_SETTINGS_DIALOG_KEY).is_none());
}

/// The first seeded workspace record.
fn workspace_record(app: &AppHarness) -> Value {
    let local = read_json(&app.paths().user_data.join("config.json"));
    local.get("workspaces").and_then(Value::as_array).and_then(|list| list.first()).cloned().unwrap_or(Value::Null)
}

fn set_global_mode(app: &mut AppHarness, mode: Option<&str>) {
    let mode = mode.map(str::to_owned);
    app.h.update(|s, _| {
        let settings = s.settings.as_mut().expect("settings loaded");
        settings.approval_mode = mode.clone();
        s.sync();
    });
    app.pump();
}

/// rust-only: a case main had until v0.75.0, "a workspace follows the global mode until customized"
#[test]
fn a_workspace_follows_the_global_mode_until_customized() {
    let mut app = launch("ask", Platform::MacOs);
    set_global_mode(&mut app, Some("never"));

    assert!(
        app.has_text_containing(
            "Follows Settings → Approvals & Automation → Approvals. Runs commands on your Mac, changes files"
        ),
        "the field follows the global Never ask mode"
    );
    assert!(
        app.has_state("radio", "Use Settings (Never ask)", "checked"),
        "the radio group selects the global choice until customized"
    );

    // Choosing Ask stores it on this workspace only (`#1134` RadioChoiceCard).
    app.click_role("radio", "Ask");
    app.pump();
    let record = workspace_record(&app);
    assert_eq!(record.get("approvalMode").and_then(Value::as_str), Some("ask"), "{record:?}");
    assert!(app.has_state("radio", "Ask", "checked"), "the choice now reads as customized");

    // Back to "Use Settings": the key is deleted (`applyWorkspaceApprovalChange`), never `null`.
    app.click_role("radio", "Use Settings (Never ask)");
    app.pump();
    let record = workspace_record(&app);
    let object = record.as_object().expect("workspace record");
    assert!(!object.contains_key("approvalMode"), "following Settings deletes the key: {record:?}");
    assert!(!object.contains_key("macGrants"), "no grants, no key: {record:?}");
    assert!(app.has_state("radio", "Use Settings (Never ask)", "checked"));
    close_workspace_settings(&mut app);
}

/// A malformed patch is refused and never widens this workspace's reach: an unknown mode, a grant
/// that only a Mac card may add, or a non-`true` clear leave the stored record as it was.
#[test]
fn a_malformed_workspace_approval_patch_is_refused() {
    use aiden_feature_settings::approvals::WorkspaceApprovalHost;
    let mut app = launch("ask", Platform::MacOs);
    let before = workspace_record(&app);
    for patch in [
        aiden_json::json!({ "approvalMode": "yolo" }),
        aiden_json::json!({ "grantMacGrant": "shell", "macGrants": { "shell": true, "files": true } }),
        aiden_json::json!({ "permission": "full" }),
        aiden_json::json!({ "revokeMacGrant": "everything" }),
        aiden_json::json!({ "clearMacGrants": "yes" }),
    ] {
        app.h.update(|s, _| s.patch_workspace(patch.clone()));
        app.pump();
        assert_eq!(workspace_record(&app), before, "{patch:?} leaves the workspace as it was");
    }
    close_workspace_settings(&mut app);
}

/// ts: on Linux a workspace on Never ask names the computer it runs commands on
#[test]
fn on_linux_a_workspace_on_never_ask_names_the_computer_it_runs_commands_on() {
    let mut app = launch("ask", Platform::Linux);
    set_global_mode(&mut app, Some("never"));
    assert!(
        app.has_text_containing(
            "Follows Settings → Approvals & Automation → Approvals. Runs commands on your computer, changes files"
        ),
        "Linux names the computer, not a Mac"
    );
    assert!(!app.has_text("Mac"), "no Mac wording on Linux");
    close_workspace_settings(&mut app);
}

/// ts: a Full workspace reads as Never ask with commands and file changes allowed, each removable
#[test]
fn a_full_workspace_reads_as_never_ask_with_commands_and_file_changes_allowed_each_removable() {
    let mut app = launch("full", Platform::MacOs);
    set_global_mode(&mut app, Some("ask"));

    assert!(app.has_state("radio", "Never ask", "checked"), "a legacy Full workspace reads Never ask");
    assert!(app.has_text("Run commands"), "the shell grant is listed");
    assert!(app.has_text("Change files"), "the files grant is listed");
    assert!(app.role("button", "Remove: Change files").is_some());

    app.click_button("Remove: Change files");
    app.pump();
    app.wait_until("Change files removed", |a| a.role("button", "Remove: Change files").is_none());
    let record = workspace_record(&app);
    assert_eq!(record.get("permission").and_then(Value::as_str), Some("ask"), "{record:?}");
    assert_eq!(record.get("approvalMode").and_then(Value::as_str), Some("never"), "{record:?}");
    let grants: Vec<&str> = record
        .get("macGrants")
        .and_then(|grants| grants.as_object())
        .map(|map| map.iter().filter(|(_, on)| **on == Value::Bool(true)).map(|(kind, _)| kind.as_str()).collect())
        .unwrap_or_default();
    assert_eq!(grants, ["shell"], "only the shell grant is left");
    assert!(app.has_text("Run commands"), "the other grant stays");
    close_workspace_settings(&mut app);
}
