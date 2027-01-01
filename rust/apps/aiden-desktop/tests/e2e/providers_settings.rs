//! port-of: tests/e2e/providers-settings.spec.ts

use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_feature_providers::dialogs::{KEY_DIALOG, KEY_INPUT};
use aiden_json::Value;

/// `openProviders`: finish LM Studio onboarding, then Settings → Providers.
fn open_providers(app: &mut AppHarness) {
    app.finish_lm_studio_onboarding();
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::Providers);
}

/// ts: provider explanations open from the keyboard
#[test]
fn provider_explanations_open_from_the_keyboard() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_providers(&mut app);
    let info = aiden_feature_providers::page::HINT_KEY.to_owned();
    app.h.focus(&info);
    app.pump();
    app.press("Enter");
    app.wait_until("the provider explanation", |a| !a.all("tooltip").is_empty());
    assert!(app.has_state("button", "About provider connections", "expanded"), "the trigger reports aria-expanded");
    app.press("Escape");
    app.wait_until("the explanation to close", |a| a.all("tooltip").is_empty());
    assert_eq!(app.h.focused().as_deref(), Some(info.as_str()), "focus returns to the trigger");
}

/// ts: a failed provider removal stays open with the error, then succeeds on retry
#[test]
fn a_failed_provider_removal_stays_open_with_the_error_then_succeeds_on_retry() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_providers(&mut app);

    let remove = "Remove LM Studio (local)";
    let confirm = "Remove this provider?";
    // Cancelling returns focus to the button that opened the confirmation.
    app.click_button(remove);
    app.click_button("Cancel");
    app.wait_until("the confirmation to close", |a| a.role("alertdialog", confirm).is_none());
    assert_eq!(app.h.focused().as_deref(), Some("provider-remove-custom:lmstudio"));

    aiden_desktop::providers::fail_next_provider_remove_for_test();
    app.click_button(remove);
    app.click_button("Remove");
    // `confirm.getByRole("alert")` contains the error.
    app.wait_until("the removal error", |a| {
        let Some(dialog) = a.role("alertdialog", confirm) else { return false };
        a.within(&dialog.info.path, "alert").iter().any(|alert| {
            let inside = format!("{}/", alert.info.path);
            a.h.elements().iter().any(|e| {
                (e.path == alert.info.path || e.path.starts_with(&inside))
                    && e.text.as_deref().is_some_and(|t| t.contains("Provider store is locked."))
            })
        })
    });
    assert!(app.role("alertdialog", confirm).is_some(), "the confirmation stays open");

    // The retry exercises the production removal path.
    app.click_button("Remove");
    app.wait_until("the confirmation to close", |a| a.role("alertdialog", confirm).is_none());
    assert!(app.button(remove).is_none(), "the provider row is gone");
}

/// ts: Enter in a dialog text field saves, and Escape still cancels
#[test]
fn enter_in_a_dialog_text_field_saves_and_escape_still_cancels() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_providers(&mut app);
    let configure = "provider-manage-custom:lmstudio";
    let dialog = "Configure LM Studio (local)";
    let name = "provider-editor-name";

    app.click_key(configure);
    app.wait_until("the editor", |a| a.role("dialog", dialog).is_some());
    app.fill(name, "Studio box");
    app.press("Escape");
    app.wait_until("the editor to close", |a| a.role("dialog", dialog).is_none());
    assert!(!app.has_text("Studio box"), "Escape discarded the name (getByText toHaveCount(0))");

    app.click_key(configure);
    app.wait_until("the editor", |a| a.role("dialog", dialog).is_some());
    app.fill(name, "Studio box");
    // Return from the single-line Name field presses the dialog's default Save.
    app.h.focus(name);
    app.pump();
    app.press("Enter");
    app.wait_until("the editor to save", |a| a.role("dialog", dialog).is_none());
    app.wait_until("the renamed provider", |a| a.has_text("Studio box"));
}

/// rust-only (acceptance: Settings → Providers saves and removes API keys): a typed key is stored
/// bound to the connection through the process keyring, never in plaintext, and removal drops it.
#[test]
fn a_typed_key_is_stored_encrypted_and_removal_drops_it() {
    use aiden_feature_providers::dialogs::{EDITOR_AUTH, EDITOR_KEY};

    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_providers(&mut app);
    app.click_key("provider-manage-custom:lmstudio");
    let dialog = "Configure LM Studio (local)";
    app.wait_until("the editor", |a| a.role("dialog", dialog).is_some());

    // The local endpoint asks for a key: discover, then save with the typed key.
    app.click_key(EDITOR_AUTH);
    app.click_role("option", "API key");
    app.fill(EDITOR_KEY, "loopback-key");
    app.click_button("Discover models");
    app.wait_until("the discovered models", |a| {
        !a.has_text("Connection settings changed. Discover models again before saving.")
    });
    app.click_button("Save");
    app.wait_until("the editor to close", |a| a.role("dialog", dialog).is_none());

    let portable = read_json(&app.paths().config_dir.join("config.json"));
    let provider = portable
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|list| list.iter().find(|p| p.get("id").and_then(Value::as_str) == Some("custom:lmstudio")))
        .cloned()
        .expect("the edited provider");
    assert_eq!(provider.get("needsKey").and_then(Value::as_bool), Some(true));

    let keys = read_json(&app.paths().user_data.join("provider-keys.json"));
    let stored = keys.get("custom:lmstudio").and_then(Value::as_str).expect("the encrypted key entry");
    assert!(!stored.is_empty());
    assert!(!stored.contains("loopback-key"), "the key is never written in plaintext: {stored}");
    assert!(!format!("{}", app.h.tree()).contains("loopback-key"), "the key never appears in the tree");
    let provider_record =
        app.state().providers.list.iter().find(|p| p.id == "custom:lmstudio").cloned().expect("the provider row");
    assert!(provider_record.has_key, "the reloaded provider row reports has_key = true");
    assert!(
        app.state().services.provider_services.has_stored_key(&provider_record),
        "the key store releases the key for the saved connection"
    );

    // Removing the provider drops its key with the record.
    app.click_button("Remove LM Studio (local)");
    app.click_button("Remove");
    app.wait_until("the removal to settle", |a| a.role("alertdialog", "Remove this provider?").is_none());
    app.wait_until("the provider row to go", |a| a.button("Remove LM Studio (local)").is_none());
    let keys = read_json(&app.paths().user_data.join("provider-keys.json"));
    assert_eq!(keys.get("custom:lmstudio"), None, "the key family is removed with the provider");
}

/// rust-only (profile compatibility with Electron): a built-in provider's key is Pi's credential in
/// `pi-provider-credentials.json` (never `provider-keys.json`), encrypted, and it drives the list's
/// `hasKey`/`canLogout` and the key a turn authenticates with.
#[test]
fn a_builtin_providers_key_is_a_pi_credential() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let services = app.state().services.provider_services.clone();
    let anthropic = |app: &AppHarness| {
        app.state().providers.list.iter().find(|p| p.id == "anthropic").cloned().expect("the Anthropic row")
    };
    assert!(!anthropic(&app).has_key, "no ambient or stored credential in the harness");
    assert_eq!(anthropic(&app).can_logout, Some(false));

    services.store_pi_api_key("anthropic", "sk-ant-fixture", false).expect("the credential saves");
    app.h.update(|s, _| s.reload_providers());
    app.pump();

    let row = anthropic(&app);
    assert!(row.has_key, "a stored Pi credential configures the provider");
    assert_eq!(row.can_logout, Some(true));
    let source = aiden_desktop::providers::credential_source(services.clone());
    assert_eq!(source("anthropic"), Ok(Some("sk-ant-fixture".to_owned())), "turns authenticate with it");
    assert_eq!(source("openai"), Ok(None), "other built-ins stay keyless");

    let text = std::fs::read_to_string(app.paths().user_data.join("pi-provider-credentials.json")).unwrap();
    assert!(!text.contains("sk-ant-fixture"), "never written in plaintext");
    let pi = read_json(&app.paths().user_data.join("pi-provider-credentials.json"));
    let entries = pi.get("entries").and_then(Value::as_object).expect("Pi's credential entries");
    assert_eq!(entries.keys().cloned().collect::<Vec<_>>(), vec!["anthropic".to_owned()]);
    let keys = std::fs::read_to_string(app.paths().user_data.join("provider-keys.json")).unwrap_or_default();
    assert!(!keys.contains("anthropic"), "built-in keys never go to the custom-connection key file");
}

/// rust-only (REVIEW-W1-13): the Agent Slider step commands are registered on the kernel and the
/// slider's durable home is the portable `config.json` (`agentSlider`), validated on read.
#[test]
fn agent_slider_steps_are_registered_and_the_slider_persists() {
    use aiden_feature_models::ModelsHost;
    use aiden_keymap::CommandId;
    use aiden_provider_prefs::agent_slider_view::{AgentSliderSettings, AgentSliderStop};

    let mut app = AppHarness::launch(Options::default());
    let slider = AgentSliderSettings {
        stops: ["fast", "balanced", "smart"]
            .iter()
            .map(|id| AgentSliderStop { id: (*id).to_owned(), label: (*id).to_owned(), ..AgentSliderStop::default() })
            .collect(),
        home_stop_id: "balanced".to_owned(),
    };
    app.h.update(|s, _| s.save_agent_slider(slider.clone()).expect("the slider saves"));
    app.pump();
    let stored = read_json(&app.paths().config_dir.join("config.json"));
    let saved = stored.get("agentSlider").expect("agentSlider is in the portable config");
    assert_eq!(saved.get("version").and_then(Value::as_f64), Some(1.0));
    assert_eq!(saved.get("stops").and_then(Value::as_array).map(Vec::len), Some(3));
    assert_eq!(saved.get("homeStopId").and_then(Value::as_str), Some("balanced"));

    // The two step commands are registered and enabled while a slider exists.
    let mut next = false;
    app.h.update(|s, tx| {
        next = aiden_desktop::commands::run(s, CommandId::AgentSliderNext, tx);
    });
    assert!(next, "agentSlider.next dispatched through the kernel");

    let mut app = app.relaunch();
    app.wait_until("the stored slider", |a| a.state().agent_slider.is_some());
    assert_eq!(app.state().agent_slider.as_ref().map(|s| s.home_stop_id.as_str()), Some("balanced"));
}

/// ts: Settings connects from a key and keeps catalog updates in Advanced
#[test]
fn settings_connects_from_a_key_and_keeps_catalog_updates_in_advanced() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_providers(&mut app);
    assert!(app.button("Update model catalogs").is_none(), "catalogs are hidden until Advanced opens");

    app.click_button("Connect another AI");
    app.click_starting("button", "I have an API key");
    app.wait_until("the API-key provider choices", |a| a.button("Anthropic").is_some());
    app.click_button("Anthropic");
    let dialog = "Connect Anthropic";
    app.wait_until("the key dialog", |a| a.role("dialog", dialog).is_some());
    assert!(app.is_disabled("button", "Validate key"), "Validate starts disabled");
    app.fill(KEY_INPUT, "fixture-key");
    assert!(!app.is_disabled("button", "Validate key"), "a key enables Validate");
    assert!(app.h.by_key(KEY_DIALOG).is_some(), "the key dialog is open");
    app.press("Escape");
    app.wait_until("the key dialog to close", |a| a.role("dialog", dialog).is_none());
    // `page.getByText("Advanced", { exact: true }).click()`: Playwright scrolls the disclosure into
    // view first (the chooser stays open above it), so wheel the Settings content the same way.
    let advanced = aiden_feature_providers::page::ADVANCED_KEY;
    if let Some(node) = app.h.by_key(advanced) {
        let (_, y) = node.center();
        let (_, height) = app.options().viewport;
        if y > height - 80.0 {
            app.h.wheel(aiden_feature_settings::shell::CONTENT_KEY, -(y - height / 2.0));
            app.pump();
        }
    }
    app.click_key(advanced);
    app.wait_until("the Advanced disclosure", |a| a.button("Update model catalogs").is_some());
}

/// ts: agent runtime focus follows its actions when install finishes or fails in the background
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn agent_runtime_focus_follows_its_actions_when_install_finishes_or_fails_in_the_background() {
    use aiden_acp::shared::{AcpHarnessInstallPhase, AcpHarnessRuntimeStatus, AcpHarnessRuntimeView};
    use aiden_desktop::providers::{push_agent_runtime, stub_agent_runtime};
    use aiden_feature_providers::harness_runtime::{
        HARNESS_CANCEL_KEY, HARNESS_INSTALL_KEY, HARNESS_KEEP_KEY, HARNESS_PROGRESS_KEY, HARNESS_REMOVE_KEY,
    };

    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_providers(&mut app);

    let mut initial = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::NotInstalled);
    initial.version = Some("1.3.0".to_owned());
    initial.download_bytes = Some(111_456_962);
    initial.required_bytes = Some(900_000_000);
    initial.download_host = Some("dl.google.com".to_owned());
    stub_agent_runtime(app.state(), initial);

    app.click_button("Connect another AI");
    app.click_key("chooser-advanced");
    app.click_button("Other setup methods");
    app.click_button("Google Antigravity");

    let dialog_title = "Set up Google Antigravity";
    app.wait_until("Set up Google Antigravity dialog", |a| a.role("dialog", dialog_title).is_some());
    app.wait_until("install disclosure", |a| {
        a.has_text_containing("Installing downloads 111 MB from dl.google.com and needs about 900 MB free.")
    });

    // Install from the keyboard: the button disables, then unmounts when progress arrives.
    app.h.focus(HARNESS_INSTALL_KEY);
    app.pump();
    app.press("Enter");

    let mut downloading = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing);
    downloading.version = Some("1.3.0".to_owned());
    downloading.phase = Some(AcpHarnessInstallPhase::Downloading);
    downloading.received_bytes = Some(55_000_000);
    downloading.total_bytes = Some(110_000_000);
    push_agent_runtime(app.state(), downloading, false);
    app.wait_until("Cancel installation button", |a| a.button("Cancel installation").is_some());
    assert_eq!(app.h.focused().as_deref(), Some(HARNESS_CANCEL_KEY));
    assert!(app.h.by_key(HARNESS_PROGRESS_KEY).is_some());
    // `toHaveAttribute("aria-valuenow", "50")`: the progressbar's accessibility range value.
    fn a11y_key(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(v.clone());
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|c| a11y_key(c, key))
    }
    let bar = a11y_key(&app.h.a11y(), HARNESS_PROGRESS_KEY).expect("progressbar in the accessibility tree");
    assert_eq!(bar.get("range").and_then(|r| r.get(0)).and_then(serde_json::Value::as_f64), Some(50.0), "{bar}");

    // A failure arriving while Cancel has focus hands focus to Retry, not the dialog.
    let mut failed = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Failed);
    failed.version = Some("1.3.0".to_owned());
    failed.message = Some("The download was interrupted.".to_owned());
    failed.download_bytes = Some(1);
    failed.required_bytes = Some(2);
    push_agent_runtime(app.state(), failed, true);
    app.wait_until("Retry installation button", |a| a.button("Retry installation").is_some());
    assert_eq!(app.h.focused().as_deref(), Some(HARNESS_INSTALL_KEY));

    // Retry, then a completion arriving while Cancel has focus hands focus to Remove runtime.
    app.press("Enter");
    let mut verifying = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing);
    verifying.version = Some("1.3.0".to_owned());
    verifying.phase = Some(AcpHarnessInstallPhase::Verifying);
    push_agent_runtime(app.state(), verifying, false);
    app.wait_until("Cancel installation during verifying", |a| a.button("Cancel installation").is_some());
    assert_eq!(app.h.focused().as_deref(), Some(HARNESS_CANCEL_KEY));
    assert!(app.h.all_by_role("progressbar").is_empty());

    let mut installed = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installed);
    installed.version = Some("1.3.0".to_owned());
    push_agent_runtime(app.state(), installed, true);
    app.wait_until("Remove runtime button", |a| a.button("Remove runtime").is_some());
    assert_eq!(app.h.focused().as_deref(), Some(HARNESS_REMOVE_KEY));

    // Escape backs out of the inline remove confirmation and leaves the dialog open.
    app.press("Enter");
    app.wait_until("Keep button", |a| a.button("Keep").is_some());
    assert_eq!(app.h.focused().as_deref(), Some(HARNESS_KEEP_KEY));
    app.press("Escape");
    app.wait_until("Remove runtime restored", |a| a.button("Remove runtime").is_some());
    assert!(app.role("dialog", dialog_title).is_some(), "the dialog stays open");
    assert_eq!(app.h.focused().as_deref(), Some(HARNESS_REMOVE_KEY));
}

/// rust-only (`portable-config-watch-core.ts`): somebody edits `~/.aiden/config.json` in an editor.
/// Coming back to Aiden shows the new name, and a connector's typed value moves into the key store.
#[test]
fn an_edit_of_config_json_made_outside_shows_when_the_window_is_in_front_again() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_providers(&mut app);
    let file = app.paths().config_dir.join("config.json");
    let written = std::fs::read_to_string(&file).expect("config.json");
    app.h.rt.window_focus(false);

    let mut edited: serde_json::Value = serde_json::from_str(&written).expect("json");
    let provider = edited["providers"]
        .as_array_mut()
        .and_then(|list| list.iter_mut().find(|provider| provider["id"] == "custom:lmstudio"))
        .expect("the provider");
    provider["label"] = "Edited by hand".into();
    edited["mcpServers"] = serde_json::json!([{
        "id": "notes", "name": "Notes", "transport": "http", "enabled": false,
        "url": "http://127.0.0.1:9/mcp", "headers": { "Authorization": "typed-by-hand" }
    }]);
    std::fs::write(&file, serde_json::to_string_pretty(&edited).expect("text")).expect("edited");
    app.pump();
    assert!(!app.has_text("Edited by hand"), "not before the window is in front");

    app.h.rt.window_focus(true);
    app.wait_until("the edited name", |a| a.has_text("Edited by hand"));
    let now = std::fs::read_to_string(&file).expect("config.json");
    assert!(now.contains("Edited by hand") && !now.contains("typed-by-hand"), "{now}");

    // A file that can't be read changes nothing on screen, and is left as it is.
    app.h.rt.window_focus(false);
    std::fs::write(&file, "{ \"providers\": [").expect("half written");
    app.h.rt.window_focus(true);
    app.advance_clock(1_000);
    app.pump();
    assert!(app.has_text("Edited by hand"));
    assert_eq!(std::fs::read_to_string(&file).expect("config.json"), "{ \"providers\": [");
}
