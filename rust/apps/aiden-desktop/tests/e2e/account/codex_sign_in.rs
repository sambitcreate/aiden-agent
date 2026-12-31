//! Rust-only: ChatGPT / Codex in Settings → Providers through the whole app. No sign-in method is
//! ever chosen here, so nothing contacts OpenAI or opens a page.

use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, Options};
use aiden_json::json;

const CARD: &str = "ChatGPT / Codex";
/// `{"https://api.openai.com/auth":{"chatgpt_account_id":"acct_1"}}` as a JWT.
const ACCESS: &str = "h.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiYWNjdF8xIn19.s";

fn providers() -> AppHarness {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Providers);
    app
}

fn lists_codex(app: &AppHarness) -> bool {
    app.state().providers.list.iter().any(|provider| provider.id == "openai-codex")
}

/// Shows the card as choosing ChatGPT / Codex in the connection chooser does.
fn choose_codex(app: &mut AppHarness) {
    app.h.update(aiden_feature_providers::codex::choose);
    app.wait_until("the ChatGPT card", |a| a.role("group", CARD).is_some() && a.has_text("Sign in needed"));
}

#[test]
fn a_sign_in_asks_for_its_method_and_can_be_cancelled() {
    let mut app = providers();
    choose_codex(&mut app);
    app.click_key(aiden_feature_providers::codex::SIGN_IN_KEY);
    app.wait_until("the methods", |a| a.h.by_key(&aiden_feature_providers::codex::option_key(1)).is_some());
    app.click_button("Cancel sign-in");
    app.wait_until("the cancellation", |a| a.has_text("ChatGPT sign-in cancelled.") && a.has_text("Sign in needed"));
    assert!(!lists_codex(&app));
}

#[test]
fn leaving_the_page_ends_the_sign_in() {
    let mut app = providers();
    choose_codex(&mut app);
    app.click_key(aiden_feature_providers::codex::SIGN_IN_KEY);
    app.wait_until("the methods", |a| a.h.by_key(&aiden_feature_providers::codex::option_key(0)).is_some());
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Appearance);
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Providers);
    assert!(app.h.by_key(&aiden_feature_providers::codex::option_key(0)).is_none());
    // The earlier flow is over: another can start.
    choose_codex(&mut app);
    app.click_key(aiden_feature_providers::codex::SIGN_IN_KEY);
    app.wait_until("the methods again", |a| a.h.by_key(&aiden_feature_providers::codex::option_key(0)).is_some());
}

#[test]
fn a_stored_sign_in_lists_codex_live_and_signing_out_removes_it() {
    let mut app = providers();
    let codex = app.state().services.provider_services.codex.clone().expect("the ChatGPT service");
    let expires = (app.state().now() + 3_600_000) as f64;
    let credential =
        json!({ "type": "oauth", "access": ACCESS, "refresh": "r", "expires": expires, "accountId": "acct_1" });
    codex.service.commit_credential(&credential).expect("stored");
    app.wait_until("the card", |a| a.role("group", CARD).is_some() && a.has_text("Configured"));
    app.wait_until("Codex in the provider list", lists_codex);

    app.click_key(aiden_feature_providers::codex::SIGN_OUT_KEY);
    app.wait_until("the confirmation", |a| a.role("alertdialog", "Sign out of ChatGPT?").is_some());
    let dialog = app.role("alertdialog", "Sign out of ChatGPT?").expect("the confirmation");
    let confirm = app
        .within(&dialog.info.path, "button")
        .into_iter()
        .find(|button| button.name() == Some("Sign out"))
        .expect("the confirm button");
    app.h.click_node(&confirm);
    app.wait_until("the sign-out", |a| a.has_text("Signed out of ChatGPT on this device."));
    app.wait_until("Codex to leave the provider list", |a| !lists_codex(a));
    assert!(!codex.status().expect("readable").configured);
}

#[test]
fn setup_shows_the_card_and_going_back_ends_the_sign_in() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default().empty());
    app.wait_until("onboarding panel", |a| a.h.by_key("onboarding-panel").is_some());
    app.fill(aiden_feature_onboarding::view::NAME_KEY, aiden_e2e::E2E_PROFILE_NAME);
    app.click_starting("button", "Continue");
    app.wait_until("the connection methods", |a| a.role("heading", "Connect your AI").is_some());
    app.click_key("onboarding-choice-chatgpt");
    app.wait_until("the ChatGPT card", |a| a.role("group", CARD).is_some() && a.has_text("Sign in needed"));
    // What a sign-in with OpenAI shares is said before one starts.
    assert!(app.has_text(aiden_feature_onboarding::view::copy::OPENAI_SIGN_IN_DISCLOSURE));
    assert!(app.button("Sign in with OpenAI").is_some() && !app.is_disabled("button", "Sign in with OpenAI"));
    app.click_key(aiden_feature_providers::codex::SIGN_IN_KEY);
    app.wait_until("the methods", |a| a.h.by_key(&aiden_feature_providers::codex::option_key(0)).is_some());

    // Collapsing ChatGPT ends the active sign-in.
    app.click_key("onboarding-choice-chatgpt");
    app.wait_until("the card to close", |a| a.role("group", CARD).is_none());
    assert!(app.state().providers_ui.codex.auth.step.is_none(), "the sign-in ended");

    // Re-entering Codex sign-in and clicking Skip provider also cancels and clears the route.
    app.click_key("onboarding-choice-chatgpt");
    app.wait_until("the ChatGPT card again", |a| a.role("group", CARD).is_some());
    app.click_key(aiden_feature_providers::codex::SIGN_IN_KEY);
    app.wait_until("the methods again", |a| a.h.by_key(&aiden_feature_providers::codex::option_key(0)).is_some());
    app.click_button("Skip provider");
    app.wait_until("tour step", |a| a.role("group", CARD).is_none());
    assert!(!app.state().providers_ui.codex.chosen);
    assert!(app.state().providers_ui.codex.auth.step.is_none());
}

#[test]
fn closing_the_window_cancels_an_active_sign_in() {
    let mut app = providers();
    choose_codex(&mut app);
    app.click_key(aiden_feature_providers::codex::SIGN_IN_KEY);
    app.wait_until("the methods", |a| a.h.by_key(&aiden_feature_providers::codex::option_key(0)).is_some());

    // Closing the main window on macOS (without quitting) invalidates the auth owner and ends the flow.
    app.h.update(|s, tx| {
        assert_eq!(s.handle_close_request(tx), rune::CloseResponse::Close);
    });
    assert!(app.state().providers_ui.codex.auth.step.is_none(), "active sign-in is cleared on close");
    assert!(!app.state().providers_ui.codex.chosen);
    let codex = app.state().services.provider_services.codex.clone().expect("the ChatGPT service");
    assert!(!codex.status().expect("readable").configured);
}

#[test]
fn opening_settings_refreshes_codex_status_and_codex_thinking_persists() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let codex = app.state().services.provider_services.codex.clone().expect("the ChatGPT service");
    let expires = (app.state().now() + 3_600_000) as f64;
    let credential =
        json!({ "type": "oauth", "access": ACCESS, "refresh": "r", "expires": expires, "accountId": "acct_1" });
    codex.service.commit_credential(&credential).expect("stored");
    app.wait_until("Codex in the provider list", lists_codex);

    // Opening Settings lands on Providers directly; status refreshes without clicking the sidebar item.
    app.click_button("Settings");
    app.wait_until("the ChatGPT card on default Providers tab", |a| {
        a.role("group", CARD).is_some() && a.has_text("Configured")
    });

    // Window activation while Settings → Providers is open triggers a status refresh.
    app.h.update(|s, _| {
        s.providers_ui.codex.status = None;
        s.providers_ui.codex.checking = None;
    });
    app.h.rt.window_focus(true);
    app.wait_until("status refreshed on window focus", |a| {
        a.state().providers_ui.codex.status.is_some_and(|st| st.configured)
    });

    // Selecting a Codex model and changing its thinking level validates via CodexProviderService and persists.
    let model = app
        .state()
        .providers
        .list
        .iter()
        .find(|p| p.id == "openai-codex")
        .and_then(|p| p.default_model.clone().or_else(|| p.models.first().cloned()))
        .expect("a Codex model");
    app.h.update(|s, _| {
        s.providers.selection = aiden_feature_models::ModelSelection {
            provider_id: "openai-codex".to_owned(),
            model: model.clone(),
            thinking_level: None,
        };
        s.change_model_thinking_level("high");
        // An invalid thinking level is rejected and preserves the saved value.
        s.change_model_thinking_level("not-a-level");
    });
    app.pump();
    let settings = aiden_e2e::read_json(&app.paths().user_data.join("settings.json"));
    assert_eq!(
        settings
            .get("settings")
            .and_then(|s| s.get("codexThinkingByModel"))
            .and_then(|map| map.get(&model))
            .and_then(aiden_json::Value::as_str),
        Some("high")
    );
}
