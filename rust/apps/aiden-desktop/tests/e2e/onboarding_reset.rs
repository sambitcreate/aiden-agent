//! Settings → About → Reset and restart, through the real stores: setup goes, work stays.
//!
//! port-of: renderer/components/onboarding-get-started.test.tsx

use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_feature_settings::about::{ONBOARDING_KEY, RESET_DIALOG_KEY, RESET_KEY, copy};

fn open_about_settings(app: &mut AppHarness) {
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::About);
}

fn ask_to_reset(app: &mut AppHarness) {
    open_about_settings(app);
    app.click_role("button", copy::RESET_BUTTON);
    app.wait_until("the question", |a| a.role("alertdialog", copy::RESET_DIALOG_TITLE).is_some());
}

#[test]
fn reset_clears_setup_and_credentials_keeps_chats_and_reopens_onboarding() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default().with_workspace("Kept workspace"));
    app.finish_lm_studio_onboarding();
    app.click_button("New Agent");
    app.fill(aiden_feature_composer::COMPOSER_INPUT_KEY, "Keep this chat");
    app.press("Enter");
    app.wait_until("the reply", |a| a.has_text_containing(aiden_e2e::E2E_ASSISTANT_RESPONSE));
    let chats = app.state().services.chats.list(None).expect("chats").len();
    assert_eq!(chats, 1);
    let keys = std::sync::Arc::clone(&app.state().services.provider_services.key_store);
    keys.set_key("custom:lmstudio", "sk-reset-me").expect("a saved key");
    assert!(keys.has_key("custom:lmstudio"));

    ask_to_reset(&mut app);
    app.click_key(&format!("{RESET_DIALOG_KEY}-confirm"));
    assert!(app.state().settings_ui.about.resetting, "the app is on its way to a restart");
    assert_eq!(app.state().settings_ui.about.reset_error, None);

    assert!(!keys.has_key("custom:lmstudio"), "saved keys are gone");
    let settings = read_json(&app.paths().user_data.join("settings.json"));
    assert!(
        settings
            .get("settings")
            .and_then(aiden_json::Value::as_object)
            .is_none_or(|saved| saved.keys().next().is_none()),
        "{settings:?}"
    );

    let mut app = app.relaunch();
    app.wait_until("onboarding opens again", |a| a.role("dialog", "Set up Aiden").is_some());
    assert!(app.state().providers.list.iter().all(|provider| provider.id != "custom:lmstudio"));
    assert_eq!(app.state().services.chats.list(None).expect("chats").len(), chats, "chats stay");
    assert!(app.state().workspaces.iter().any(|workspace| workspace.name == "Kept workspace"), "workspaces stay");
}

#[test]
fn a_running_git_operation_holds_the_reset_and_nothing_is_cleared() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    ask_to_reset(&mut app);
    app.h.update(|s, _| s.environment_ui.git_busy = true);
    app.click_key(&format!("{RESET_DIALOG_KEY}-confirm"));
    app.wait_until("the Git question", |a| a.role("alertdialog", "Git operation in progress").is_some());
    app.click_button("Keep Aiden Open");
    app.wait_until("the reason", |a| a.role("alert", copy::RESET_HELD).is_some());
    assert!(!app.state().settings_ui.about.resetting, "it can be tried again");
    assert!(app.state().providers.list.iter().any(|provider| provider.id == "custom:lmstudio"), "nothing was cleared");
    app.click_key(&format!("{RESET_DIALOG_KEY}-cancel"));
    app.wait_until("focus returns", |a| a.h.focused().as_deref() == Some(RESET_KEY));
}

/// ts: dismissing Get started hides all mounted strips immediately and reopening onboarding from About restores them
/// Rust-only (B1 / m8): Settings → Storage & About → About → Show onboarding reopens onboarding
/// in the ready state (never stuck on "Checking setup…"), pre-fills the saved profile name so
/// Continue is enabled immediately, and clears Get started dismissal.
#[test]
fn show_onboarding_from_settings_about_reopens_ready_with_saved_name_and_restores_get_started() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    // Dismiss the Get started strip so reopening onboarding must restore it.
    app.wait_until("Get started strip", |a| a.role("region", "Get started").is_some());
    app.click_key(aiden_feature_onboarding::get_started::GET_STARTED_DISMISS_KEY);
    app.wait_until("Get started dismissed", |a| a.role("region", "Get started").is_none());

    open_about_settings(&mut app);
    app.click_key(ONBOARDING_KEY);

    // Reopening onboarding when profile + provider are already ready opens at Step 3 (matching
    // `onboardingStepIndex` in `onboarding-flow.tsx`), never stuck on "Checking setup…".
    app.wait_until("reopened onboarding ready on Project folder & safety", |a| {
        a.role("dialog", "Set up Aiden").is_some() && a.role("heading", "Project folder & safety").is_some()
    });
    assert!(!app.has_text("Checking setup…"), "reopened onboarding must never stay stuck checking");
    assert!(!app.is_disabled("button", "Back"), "Back is enabled on reopened onboarding");
    assert!(!app.is_disabled("button", "Start using Aiden"), "Start using Aiden is enabled");

    // Navigating back to Step 1 shows the saved profile name pre-filled with Continue enabled.
    app.click_button("Back");
    app.wait_until("Connect your AI", |a| a.role("heading", "Connect your AI").is_some());
    app.click_button("Back");
    app.wait_until("Welcome to Aiden", |a| a.role("heading", "Welcome to Aiden").is_some());
    assert_eq!(app.state().onboarding_ui.name.text, aiden_e2e::E2E_PROFILE_NAME, "saved profile name is pre-filled");
    assert!(!app.is_disabled("button", "Continue"), "Continue is enabled with the saved profile name");

    // Stepping forward finishes cleanly and restores the Get started strip.
    app.click_starting("button", "Continue");
    app.wait_until("Connect your AI again", |a| a.role("heading", "Connect your AI").is_some());
    app.click_button("Skip provider");
    app.wait_until("Project folder & safety again", |a| a.role("heading", "Project folder & safety").is_some());
    app.click_button("Start using Aiden");
    app.wait_until("onboarding closed", |a| a.role("dialog", "Set up Aiden").is_none());
    app.click_button("Back to app");
    app.wait_until("Get started restored", |a| a.role("region", "Get started").is_some());
}
