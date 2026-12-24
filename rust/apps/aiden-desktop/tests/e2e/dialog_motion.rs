//! port-of: renderer/lib/dialog-motion-contract.test.ts
//!
//! The provider editor's one-shot return-focus target, driven through the real Settings →
//! Providers page and its dialogs.

use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, Options};

fn open_providers(app: &mut AppHarness) {
    app.finish_lm_studio_onboarding();
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::Providers);
    // `Add custom endpoint` sits under the Advanced disclosure on the page.
    app.click_starting("button", "Advanced");
}

/// ts: provider editor focus targets are path-specific, connected, and one-shot
#[test]
fn provider_editor_focus_targets_are_path_specific_connected_and_one_shot() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_providers(&mut app);
    let manage = "provider-manage-custom:lmstudio";
    let add = aiden_feature_providers::page::ADD_CUSTOM_KEY;
    let provider =
        app.state().providers.list.iter().find(|p| p.id == "custom:lmstudio").cloned().expect("LM Studio provider");

    // The Configure path returns focus to the control that opened it.
    app.click_key(manage);
    app.wait_until("the editor", |a| a.role("dialog", "Configure LM Studio (local)").is_some());
    app.press("Escape");
    app.wait_until("the editor closed", |a| a.role("dialog", "Configure LM Studio (local)").is_none());
    assert_eq!(app.h.focused().as_deref(), Some(manage), "Configure returns to its own button");

    // The Add path returns focus to its own trigger.
    app.click_key(add);
    app.wait_until("the custom editor", |a| a.role("dialog", "Configure Custom Provider").is_some());
    app.press("Escape");
    app.wait_until("the custom editor closed", |a| a.role("dialog", "Configure Custom Provider").is_none());
    assert_eq!(app.h.focused().as_deref(), Some(add), "Add returns to its own trigger");

    // A later open replaces an earlier Configure capture, and closing consumes it once: the
    // stale Manage target never steals focus.
    app.h.update(|s, tx| {
        aiden_feature_providers::dialogs::open_editor(s, provider.clone(), Some(manage), tx);
    });
    app.pump();
    app.h.update(|s, tx| {
        aiden_feature_providers::dialogs::open_editor(s, provider.clone(), Some(add), tx);
    });
    app.pump();
    app.press("Escape");
    app.wait_until("the editor closed", |a| a.role("dialog", "Configure LM Studio (local)").is_none());
    assert_eq!(app.h.focused().as_deref(), Some(add), "the Add path replaces a stale Configure target");
    // Consumed exactly once: the next close has nothing left to focus.
    app.h.update(|s, tx| {
        aiden_feature_providers::dialogs::open_editor(s, provider.clone(), Some(manage), tx);
    });
    app.pump();
    app.press("Escape");
    app.wait_until("the editor closed again", |a| a.role("dialog", "Configure LM Studio (local)").is_none());
    assert_eq!(app.h.focused().as_deref(), Some(manage));

    // A detached opener is never focused.
    app.h.update(|s, tx| {
        aiden_feature_providers::dialogs::open_editor(s, provider, Some("detached-manage"), tx);
    });
    app.pump();
    app.press("Escape");
    app.wait_until("the detached editor closed", |a| a.role("dialog", "Configure LM Studio (local)").is_none());
    assert_ne!(app.h.focused().as_deref(), Some("detached-manage"), "a detached control is never focused");

    // The chooser path returns to the chooser row that opened the key dialog.
    app.h.update(|s, _| {
        s.providers_ui.chooser_open = true;
        s.providers_ui.chooser.method = Some(aiden_feature_providers::host::ChooserMethod::ApiKey);
    });
    app.pump();
    let choice = "chooser-choice-openai";
    app.click_key(choice);
    app.wait_until("the key dialog", |a| a.state().providers_ui.key_dialog.is_some());
    app.pump();
    app.press("Escape");
    app.wait_until("the key dialog closed", |a| a.state().providers_ui.key_dialog.is_none());
    app.pump();
    assert_eq!(app.h.focused().as_deref(), Some(choice), "the chooser path returns to its own row");
}
