//! Desktop E2E: Settings → Web Search — saving a provider API key into the encrypted key store
//! (never into settings.json) and switching Web Search providers / routing policies.

use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_feature_settings::shell::CONTENT_KEY;
use aiden_feature_settings::web_search::{
    BROWSE_PROVIDERS_KEY, BROWSER_HEADING_KEY, DIALOG_KEY_INPUT_KEY, FIXED_PROVIDER_SELECT_KEY, ROUTING_TOGGLE_KEY,
    SETUP_DIALOG_KEY,
};
use aiden_web::extract_keys::{web_search_binding, web_search_secret_id};

fn reveal(app: &mut AppHarness, key: &str) {
    let Some(node) = app.h.by_key(key) else { return };
    let (_, y) = node.center();
    let (_, height) = app.options().viewport;
    if y > height - 160.0 || y < 60.0 {
        app.h.wheel(CONTENT_KEY, -(y - height / 2.0));
        app.pump();
    }
}

fn open_web_search_settings(app: &mut AppHarness) {
    app.finish_lm_studio_onboarding();
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::Websearch);
    app.wait_until("Web Search tab", |a| a.has_state("tab", "Web Search", "selected"));
}

#[test]
fn settings_web_search_saves_api_key_in_key_store_and_switches_providers() {
    const SECRET: &str = "sk-e2e-brave-sentinel-44c8";
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_web_search_settings(&mut app);

    // 1. Browse providers -> Brave Search -> Configure -> Save API key.
    assert!(app.h.click(BROWSE_PROVIDERS_KEY));
    app.wait_until("Browse providers heading", |a| a.h.by_key(BROWSER_HEADING_KEY).is_some());

    app.h.update(|s, _| s.settings_ui.web_search.search = rune::TextEdit::new("Brave"));
    assert!(app.h.click("settings-web-search-provider-row-brave"));
    assert!(app.h.click("ws-configure-brave"));
    app.wait_until("Brave setup dialog", |a| a.h.by_key(SETUP_DIALOG_KEY).is_some());

    // Typed into the masked (`type="password"`) field, as a person would.
    assert!(app.h.state().settings_ui.web_search.dialog.as_ref().unwrap().key_draft.is_secure());
    app.h.focus(DIALOG_KEY_INPUT_KEY);
    app.h.type_text(SECRET);
    assert!(app.h.click("ws-dialog-save-key"));
    app.wait_until("API key saved status", |a| {
        a.h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("API key saved")))
    });

    // Key is stored in ProviderKeyStore under exact TS id + binding, never in settings.json or UI.
    let binding = web_search_binding("brave", None).unwrap();
    let stored = app
        .h
        .state()
        .services
        .provider_services
        .key_store
        .get_provider_key(&web_search_secret_id("brave"), &binding)
        .map(|k| k.to_string());
    assert_eq!(stored.as_deref(), Some(SECRET));

    let settings_path = app.paths().user_data.join("settings.json");
    let raw_settings = std::fs::read_to_string(&settings_path).unwrap_or_default();
    assert!(!raw_settings.contains(SECRET), "API key must never be persisted to settings.json");
    assert!(
        !app.h.elements().iter().filter_map(|e| e.text.as_deref()).any(|t| t.contains(SECRET)),
        "API key must not be echoed back into the UI"
    );

    // Close dialog and return to Web Search overview.
    app.press("Escape");
    assert!(app.h.click("settings-web-search-back-all"));
    assert!(app.h.click("settings-web-search-back-overview"));
    app.wait_until("Web Search overview", |a| a.h.by_key(ROUTING_TOGGLE_KEY).is_some());

    // 2. Open Routing options, switch to Fixed provider, and pick Brave Search.
    reveal(&mut app, ROUTING_TOGGLE_KEY);
    assert!(app.h.click(ROUTING_TOGGLE_KEY));
    reveal(&mut app, "settings-web-search-policy-fixed");
    assert!(app.h.click("settings-web-search-policy-fixed"));
    app.pump();
    let sel_node = app.h.by_key(FIXED_PROVIDER_SELECT_KEY).unwrap_or_else(|| {
        let ws = &app.h.state().settings_ui.web_search;
        panic!(
            "FIXED_PROVIDER_SELECT_KEY missing after clicking policy-fixed; error={:?}, selection={:?}",
            app.state().settings_ui.save_state("web-search").and_then(|save| save.error()),
            ws.snapshot.as_ref().map(|s| &s.selection)
        );
    });
    let _ = sel_node;
    reveal(&mut app, FIXED_PROVIDER_SELECT_KEY);
    assert!(
        app.h.click(FIXED_PROVIDER_SELECT_KEY),
        "click FIXED_PROVIDER_SELECT_KEY failed; center={:?}, viewport={:?}",
        app.h.by_key(FIXED_PROVIDER_SELECT_KEY).map(|n| n.center()),
        app.options().viewport
    );
    reveal(&mut app, "ws-fixed-opt-brave");
    assert!(app.h.click("ws-fixed-opt-brave"));

    // Verify settings.json persisted the fixed Brave selection (without any secret).
    let doc = read_json(&settings_path);
    let selection = doc
        .get("settings")
        .and_then(|v| v.get("webSearch"))
        .and_then(|v| v.get("selection"))
        .expect("settings.webSearch.selection");
    assert_eq!(selection.get("mode").and_then(|v| v.as_str()), Some("fixed"));
    assert_eq!(selection.get("providerId").and_then(|v| v.as_str()), Some("brave"));
    assert_eq!(selection.get("credentialMode").and_then(|v| v.as_str()), Some("api-key"));
}
