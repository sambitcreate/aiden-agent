//! Rust-only behaviour checks for Settings → Providers' write flows: the API-key validation dialog,
//! the remove confirmation, the custom endpoint editor and the manual model-catalog refresh. They
//! cover what `tests/e2e/providers-settings.spec.ts` drives through the shipped app (wave 2), with
//! the IPC mock replaced by [`FakeProvidersHost`]: every action sends a [`ProvidersRequest`] and
//! shows whatever the app answers ([`ProvidersReply`]), never a canned failure.

use crate::{click, dialog_open, has_text, mount};
use aiden_feature_providers::dialogs::{EDITOR_DIALOG, EDITOR_NAME, EDITOR_URL, KEY_INPUT, REMOVE_DIALOG};
use aiden_feature_providers::fake::{FakeProvidersHost, FakeToast, builtin, provider};
use aiden_feature_providers::page::{ADD_CUSTOM_KEY, ADVANCED_KEY, HINT_KEY, UPDATE_CATALOGS_KEY};
use aiden_feature_providers::{CatalogStatus, CatalogUpdate, Discovery, ProvidersReply, ProvidersRequest, Runtime};
use aiden_provider_prefs::types::Provider;

fn custom() -> Provider {
    provider("custom:lmstudio", "LM Studio (local)", "http://127.0.0.1:1234/v1", &["qwen-coder"], false, false)
}

fn anthropic() -> Provider {
    let mut p = builtin("anthropic", "Anthropic", &["fixture-model"], false);
    p.auth_methods = Some(aiden_json::json!([{ "type": "api_key", "canLogin": true, "label": "API key" }]));
    p
}

fn toasts(h: &aiden_rune_test::Harness<FakeProvidersHost>) -> Vec<FakeToast> {
    h.state().toasts.clone()
}

/// Opens Settings → Providers → Advanced → Add custom endpoint.
fn open_custom(h: &mut aiden_rune_test::Harness<FakeProvidersHost>) {
    click(h, ADVANCED_KEY);
    click(h, ADD_CUSTOM_KEY);
}

/// Replaces a text field's contents the way a user would.
fn retype(h: &mut aiden_rune_test::Harness<FakeProvidersHost>, key: &str, value: &str) {
    h.focus(key);
    h.press("mod+a");
    h.press("Backspace");
    h.type_text(value);
    h.settle();
}

fn last_request(h: &aiden_rune_test::Harness<FakeProvidersHost>) -> ProvidersRequest {
    h.state().last_request().unwrap_or_else(|| panic!("no request sent")).1.clone()
}

/// rust-only: (wave-2 e2e) Settings connects from a key and keeps catalog updates in Advanced
#[test]
fn the_key_dialog_validates_through_the_host_and_shows_its_answer() {
    let mut h = mount(FakeProvidersHost::with_providers(vec![anthropic()]));
    click(&mut h, aiden_feature_providers::page::CONNECT_KEY);
    let api_key = h
        .all_by_role("button")
        .into_iter()
        .find(|b| b.name().is_some_and(|n| n.contains("I have an API key")))
        .expect("api key method");
    h.click_node(&api_key);
    h.settle();
    let choice = h.by_role("button", "Anthropic").expect("Anthropic choice");
    h.click_node(&choice);
    h.settle();

    // Validate stays disabled until a key is typed.
    assert!(h.by_role("dialog", "Connect Anthropic").is_some());
    assert!(h.state().ui.key_dialog.as_ref().is_some_and(|d| d.key.text.is_empty()));
    let confirm = format!("{}-confirm", aiden_feature_providers::dialogs::KEY_DIALOG);
    assert!(crate::states(&h, &confirm).contains(&"disabled".to_owned()), "{:?}", crate::states(&h, &confirm));
    retype(&mut h, KEY_INPUT, "accepted-fixture");
    assert!(!crate::states(&h, &confirm).contains(&"disabled".to_owned()), "a typed key enables Validate key");
    assert_eq!(crate::a11y_field(&h, KEY_INPUT, "placeholder").as_deref(), Some("Paste your API key"));

    let validate = h.by_role("button", "Validate key").expect("Validate key");
    h.click_node(&validate);
    h.settle();
    assert!(h.by_role("button", "Validating…").is_some(), "the button says it is checking");
    assert_eq!(
        last_request(&h),
        ProvidersRequest::ValidateKey { provider_id: "anthropic".into(), key: "accepted-fixture".into() }
    );
    assert!(h.state().ui.key_dialog.as_ref().is_some_and(|d| d.dialog.busy), "the dialog is busy");

    h.update(|s, tx| {
        s.providers = Some(vec![{
            let mut p = anthropic();
            p.has_key = true;
            p
        }]);
        s.respond(ProvidersReply::Provider(Err("The key was rejected by Anthropic.".into())), tx);
    });
    h.settle();
    assert!(dialog_open(&h), "a rejected key keeps the dialog open");
    assert!(has_text(&h, "The key was rejected by Anthropic."), "the host's message is shown verbatim");
    assert!(h.by_role("button", "Validate key").is_some(), "the button is ready to retry");

    let validate = h.by_role("button", "Validate key").expect("Validate key");
    h.click_node(&validate);
    h.settle();
    h.update(|s, tx| {
        let mut p = anthropic();
        p.has_key = true;
        s.respond(ProvidersReply::Provider(Ok(p)), tx);
    });
    h.settle();
    assert!(!dialog_open(&h), "an accepted key closes the dialog");
    assert!(h.by_role("button", "Manage Anthropic").is_some(), "the saved connection is listed");
    assert_eq!(toasts(&h), vec![FakeToast::Success("Anthropic configured.".into())]);
    assert_eq!(h.state().refetches, 1);

    // The Advanced catalog button stays folded away until asked for.
    assert!(h.by_role("button", "Update model catalogs").is_none());
    click(&mut h, ADVANCED_KEY);
    assert!(h.by_role("button", "Update model catalogs").is_some());
}

/// rust-only: (wave-2 e2e) a failed provider removal stays open with the error, then succeeds on retry
#[test]
fn a_failed_removal_stays_open_with_the_host_s_error_then_succeeds_on_retry() {
    let mut h = mount(FakeProvidersHost::with_providers(vec![custom()]));
    let remove_key = "provider-remove-custom:lmstudio";
    click(&mut h, remove_key);
    assert!(h.by_role("alertdialog", "Remove this provider?").is_some());
    assert!(has_text(&h, "“LM Studio (local)” and its saved key will be removed."));
    assert!(h.state().requests.is_empty(), "opening the confirmation sends nothing");

    click(&mut h, &format!("{REMOVE_DIALOG}-confirm"));
    assert_eq!(last_request(&h), ProvidersRequest::Remove { provider_id: "custom:lmstudio".into() });
    assert!(h.by_role("button", "Removing…").is_some());

    h.update(|s, tx| s.respond(ProvidersReply::Removed(Err("Provider store is locked.".into())), tx));
    h.settle();
    assert!(h.by_role("alertdialog", "Remove this provider?").is_some(), "a failed removal keeps the dialog");
    assert!(has_text(&h, "Provider store is locked."), "the host's error is shown");
    assert!(h.by_role("button", "Remove").is_some(), "the confirm is ready to retry");

    click(&mut h, &format!("{REMOVE_DIALOG}-confirm"));
    assert_eq!(last_request(&h), ProvidersRequest::Remove { provider_id: "custom:lmstudio".into() });
    h.update(|s, tx| {
        s.providers = Some(Vec::new());
        s.respond(ProvidersReply::Removed(Ok(())), tx);
    });
    h.settle();
    assert!(!dialog_open(&h), "a successful removal closes the confirmation");
    assert!(h.by_role("button", "Remove LM Studio (local)").is_none(), "the removed row is gone");
    assert_eq!(h.state().refetches, 1);
}

/// rust-only: (wave-2 e2e) cancelling returns focus to the button that opened the confirmation
#[test]
fn cancelling_the_removal_returns_focus_to_its_button() {
    let mut h = mount(FakeProvidersHost::with_providers(vec![custom()]));
    let remove_key = "provider-remove-custom:lmstudio";
    click(&mut h, remove_key);
    click(&mut h, &format!("{REMOVE_DIALOG}-cancel"));
    assert!(!dialog_open(&h));
    assert_eq!(h.focused().as_deref(), Some(remove_key), "{:?}", h.focused());
    assert!(h.state().requests.is_empty(), "cancelling sends nothing");
}

/// rust-only: (provider editor) discovering and saving a custom endpoint shows each host result
#[test]
fn discovering_and_saving_a_custom_endpoint_shows_each_host_result() {
    let mut h = mount(FakeProvidersHost::default());
    open_custom(&mut h);
    assert!(h.by_role("dialog", "Configure Custom Provider").is_some());
    assert!(h.focused().is_some_and(|k| k.ends_with(EDITOR_NAME)), "{:?}", h.focused());
    assert!(h.state().requests.is_empty(), "opening the editor discovers nothing");

    retype(&mut h, EDITOR_URL, "http://127.0.0.1:9000/v1");
    assert!(has_text(&h, "Connection settings changed. Discover models again before saving."));
    click(&mut h, &format!("{EDITOR_DIALOG}-confirm"));
    assert!(h.state().requests.is_empty(), "Save is blocked until the settings are discovered");
    assert_eq!(
        toasts(&h).last(),
        Some(&FakeToast::Error("Connection settings changed. Discover models again before saving.".into()))
    );

    click(&mut h, "provider-editor-discover");
    let Some((_, ProvidersRequest::Discover { draft, api_key })) = h.state().last_request().cloned() else {
        panic!("expected a discovery, got {:?}", h.state().last_request());
    };
    assert_eq!(draft.base_url, "http://127.0.0.1:9000/v1");
    assert_eq!(api_key, None);
    h.update(|s, tx| {
        s.respond(
            ProvidersReply::Discovered(Ok(Discovery {
                models: vec!["alpha".into(), "beta".into()],
                ..Discovery::default()
            })),
            tx,
        )
    });
    h.settle();
    assert!(has_text(&h, "2 models found. Save to use them."));
    assert_eq!(
        toasts(&h).last(),
        Some(&FakeToast::Success("Endpoint reached — 2 models loaded. Save to use them.".into()))
    );

    click(&mut h, &format!("{EDITOR_DIALOG}-confirm"));
    let Some((_, ProvidersRequest::Save { provider: saved, api_key })) = h.state().last_request().cloned() else {
        panic!("expected a save, got {:?}", h.state().last_request());
    };
    assert_eq!(saved.base_url, "http://127.0.0.1:9000/v1");
    assert_eq!(saved.models, vec!["alpha".to_owned(), "beta".to_owned()]);
    assert_eq!(saved.default_model.as_deref(), Some("alpha"));
    assert_eq!(api_key, None);
    h.update(|s, tx| s.respond(ProvidersReply::Provider(Err("Endpoint rejected the save.".into())), tx));
    h.settle();
    assert!(dialog_open(&h), "a failed save keeps the editor open");
    assert!(has_text(&h, "Couldn't save provider: Endpoint rejected the save."));
    assert_eq!(
        toasts(&h).last(),
        Some(&FakeToast::Error("Couldn't save provider: Endpoint rejected the save.".into()))
    );

    click(&mut h, &format!("{EDITOR_DIALOG}-confirm"));
    h.update(|s, tx| s.respond(ProvidersReply::Provider(Ok(saved)), tx));
    h.settle();
    assert!(!dialog_open(&h), "a saved endpoint closes the editor");
    assert_eq!(h.state().refetches, 1);
}

/// rust-only: (wave-2 e2e) connection settings changed after a discovery need another discovery
#[test]
fn changing_connection_settings_after_a_discovery_blocks_save_until_the_next_discovery() {
    let mut h = mount(FakeProvidersHost::default());
    open_custom(&mut h);
    click(&mut h, "provider-editor-discover");
    h.update(|s, tx| {
        s.respond(
            ProvidersReply::Discovered(Ok(Discovery { models: vec!["alpha".into()], ..Discovery::default() })),
            tx,
        )
    });
    h.settle();
    assert!(has_text(&h, "1 model found. Save to use them."));
    assert_eq!(
        toasts(&h).last(),
        Some(&FakeToast::Success("Endpoint reached — 1 model loaded. Save to use them.".into()))
    );

    retype(&mut h, EDITOR_URL, "http://127.0.0.1:9100/v1");
    assert!(has_text(&h, "Connection settings changed. Discover models again before saving."));
    let requests = h.state().requests.len();
    click(&mut h, &format!("{EDITOR_DIALOG}-confirm"));
    assert_eq!(h.state().requests.len(), requests, "the blocked Save sends nothing");
    assert_eq!(
        toasts(&h).last(),
        Some(&FakeToast::Error("Connection settings changed. Discover models again before saving.".into()))
    );

    click(&mut h, "provider-editor-discover");
    let Some((_, ProvidersRequest::Discover { draft, .. })) = h.state().last_request().cloned() else {
        panic!("expected another discovery, got {:?}", h.state().last_request());
    };
    assert_eq!(draft.base_url, "http://127.0.0.1:9100/v1");
    h.update(|s, tx| {
        s.respond(
            ProvidersReply::Discovered(Ok(Discovery { models: vec!["alpha".into()], ..Discovery::default() })),
            tx,
        )
    });
    h.settle();
    assert!(!has_text(&h, "Connection settings changed. Discover models again before saving."));
    click(&mut h, &format!("{EDITOR_DIALOG}-confirm"));
    assert!(matches!(h.state().last_request(), Some((_, ProvidersRequest::Save { .. }))));
}

/// rust-only: (wave-2 e2e) an endpoint with no models still saves, and says what is missing
#[test]
fn an_empty_discovery_clears_the_models_and_a_model_less_save_says_so() {
    let mut h = mount(FakeProvidersHost::default());
    open_custom(&mut h);
    click(&mut h, "provider-editor-discover");
    h.update(|s, tx| s.respond(ProvidersReply::Discovered(Ok(Discovery::default())), tx));
    h.settle();
    let found = "Endpoint reached, but no models were found. Load one in the server, then discover models again.";
    assert!(has_text(&h, found));
    assert!(h.all_by_role("alert").is_empty(), "no models is a status, not an error");
    assert!(h.state().ui.editor.as_ref().is_some_and(|e| e.models.is_empty()));
    assert_eq!(toasts(&h), vec![FakeToast::Info(found.into())]);

    click(&mut h, &format!("{EDITOR_DIALOG}-confirm"));
    assert!(
        matches!(h.state().last_request(), Some((_, ProvidersRequest::Save { provider, .. })) if provider.models.is_empty())
    );
    h.update(|s, tx| {
        let mut none = custom();
        none.id = "custom:connection-new".into();
        none.models.clear();
        s.respond(ProvidersReply::Provider(Ok(none)), tx);
    });
    h.settle();
    assert!(!dialog_open(&h));
    assert_eq!(
        toasts(&h).last(),
        Some(&FakeToast::Info("Saved without models. Discover models before sending a chat.".into()))
    );
}

fn catalogs(h: &aiden_rune_test::Harness<FakeProvidersHost>) -> usize {
    h.state().count(|r| matches!(r, ProvidersRequest::UpdateCatalogs))
}

/// rust-only: (wave-2 e2e) Settings keeps catalog updates in Advanced and reports what refreshed
#[test]
fn the_catalog_field_names_its_source_and_announces_each_update() {
    let mut h = mount(FakeProvidersHost::default());
    click(&mut h, ADVANCED_KEY);
    assert!(h.by_role("button", "Update model catalogs").is_some(), "the idle label");
    assert!(has_text(&h, "Model details: bundled snapshot"), "the source line names the cache it reads");
    assert!(has_text(
        &h,
        "Updating contacts built-in catalog services and models.dev. It sends no prompts, chats or device identifier."
    ));

    h.update(|s, _| {
        s.catalog = CatalogStatus { source: "device-cache".into(), fetched_at: Some("Jan 2, 2026, 3:04 PM".into()) }
    });
    h.settle();
    assert!(has_text(&h, "Model details: device cache · updated Jan 2, 2026, 3:04 PM"));

    click(&mut h, UPDATE_CATALOGS_KEY);
    assert!(h.by_role("button", "Updating…").is_some());
    assert_eq!(catalogs(&h), 1);
    assert!(
        crate::states(&h, UPDATE_CATALOGS_KEY).contains(&"disabled".to_owned()),
        "a running update cannot be started again"
    );

    h.update(|s, tx| {
        s.respond(ProvidersReply::Catalogs(Ok(CatalogUpdate { inventory_ok: true, models_dev_ok: true })), tx)
    });
    h.settle();
    assert!(has_text(&h, "Provider inventory and model details are up to date."));
    assert_eq!(toasts(&h).last(), Some(&FakeToast::Success("Model catalogs updated.".into())));
    assert_eq!(h.state().refetches, 1);

    click(&mut h, UPDATE_CATALOGS_KEY);
    h.update(|s, tx| {
        s.respond(ProvidersReply::Catalogs(Ok(CatalogUpdate { inventory_ok: false, models_dev_ok: true })), tx)
    });
    h.settle();
    assert!(has_text(&h, "Provider inventory kept cached data; model details updated."));
    assert_eq!(
        toasts(&h).last(),
        Some(&FakeToast::Info("Provider inventory kept cached data; model details updated.".into()))
    );

    click(&mut h, UPDATE_CATALOGS_KEY);
    h.update(|s, tx| s.respond(ProvidersReply::Catalogs(Err("models.dev is unreachable.".into())), tx));
    h.settle();
    assert!(has_text(&h, "Catalog update failed; cached data is still available."));
    assert_eq!(toasts(&h).last(), Some(&FakeToast::Error("models.dev is unreachable.".into())));
    assert!(h.by_role("button", "Update model catalogs").is_some(), "the button is ready again");
    assert_eq!(catalogs(&h), 3);
}

/// rust-only: (wave-2 e2e) checking a local runtime discovers, saves and reports the host's failure
#[test]
fn the_local_dialog_checks_and_saves_through_the_host() {
    let mut h = mount(FakeProvidersHost::default());
    click(&mut h, aiden_feature_providers::page::CONNECT_KEY);
    let local = h
        .all_by_role("button")
        .into_iter()
        .find(|b| b.name().is_some_and(|n| n.contains("I run a local model")))
        .expect("local method");
    h.click_node(&local);
    h.settle();
    let studio = h.by_role("button", "LM Studio").expect("LM Studio");
    h.click_node(&studio);
    h.settle();
    assert!(matches!(h.state().ui.local_dialog.as_ref().map(|d| d.runtime), Some(Runtime::LmStudio)));

    click(&mut h, "local-provider-dialog-confirm");
    let Some((_, ProvidersRequest::Discover { draft, .. })) = h.state().last_request().cloned() else {
        panic!("expected a discovery, got {:?}", h.state().last_request());
    };
    assert_eq!(draft.id, "custom:lmstudio");
    h.update(|s, tx| {
        s.respond(ProvidersReply::Discovered(Ok(Discovery { models: vec!["qwen".into()], ..Discovery::default() })), tx)
    });
    h.settle();
    let Some((_, ProvidersRequest::Save { provider, .. })) = h.state().last_request().cloned() else {
        panic!("expected a save, got {:?}", h.state().last_request());
    };
    assert_eq!(provider.models, vec!["qwen".to_owned()]);
    h.update(|s, tx| s.respond(ProvidersReply::Provider(Ok(provider)), tx));
    h.settle();
    assert!(!dialog_open(&h));
    assert_eq!(toasts(&h), vec![FakeToast::Success("LM Studio (local) configured.".into())]);
}

/// rust-only: (wave-2 e2e) provider explanations open from the keyboard
#[test]
fn provider_explanations_open_from_the_keyboard_and_escape_returns_to_the_button() {
    let mut h = mount(FakeProvidersHost::default());
    h.focus(HINT_KEY);
    h.settle();
    assert!(!h.all_by_role("tooltip").is_empty(), "focus opens the explanation");
    assert!(!h.state().ui.hint.is_pinned(), "focus alone does not pin it");
    h.press("Enter");
    h.settle();
    assert!(h.state().ui.hint.is_pinned(), "Enter pins it, as a click does");
    assert!(!h.all_by_role("tooltip").is_empty());
    assert!(crate::states(&h, HINT_KEY).contains(&"expanded".to_owned()), "{:?}", crate::states(&h, HINT_KEY));
    h.press("Escape");
    h.settle();
    assert!(h.all_by_role("tooltip").is_empty(), "Escape hides it");
    assert_eq!(h.focused().as_deref(), Some(HINT_KEY), "focus stays on the button");
}

/// rust-only: (Providers Advanced) the model catalog hint explains what downloaded data changes
#[test]
fn the_model_catalog_explanation_opens_and_closes_from_its_own_button() {
    const COPY: &str =
        "Downloaded models.dev data changes display details only, never which models can run or their runtime limits.";
    let mut h = mount(FakeProvidersHost::default());
    click(&mut h, ADVANCED_KEY);
    let hint = h.by_role("button", "About model catalogs").expect("catalog hint");
    assert!(hint.key().ends_with("providers-catalog-hint"), "{:?}", hint.key());
    h.click_node(&hint);
    h.settle();
    assert!(has_text(&h, COPY));
    h.press("Escape");
    h.settle();
    assert!(!has_text(&h, COPY));
}

/// rust-only: (provider key dialog) editing a rejected key clears its error, and a stored key's catalog warning is shown
#[test]
fn editing_a_rejected_key_clears_its_error_and_a_catalog_warning_follows_the_save() {
    let mut h = mount(FakeProvidersHost::with_providers(vec![anthropic()]));
    h.update(|s, tx| aiden_feature_providers::dialogs::choose_builtin(s, &anthropic(), Some("api_key"), tx));
    h.settle();
    retype(&mut h, KEY_INPUT, "rejected-fixture");
    let confirm = format!("{}-confirm", aiden_feature_providers::dialogs::KEY_DIALOG);
    click(&mut h, &confirm);
    h.update(|s, tx| s.respond(ProvidersReply::Provider(Err("The key was rejected by Anthropic.".into())), tx));
    h.settle();
    assert!(has_text(&h, "The key was rejected by Anthropic."));
    assert_eq!(h.all_by_role("alert").len(), 1);

    // `onChange` clears the error as soon as the key changes.
    h.focus(KEY_INPUT);
    h.type_text("-2");
    h.settle();
    assert!(!has_text(&h, "The key was rejected by Anthropic."), "typing clears the error");
    assert!(h.all_by_role("alert").is_empty());

    click(&mut h, &confirm);
    assert_eq!(
        last_request(&h),
        ProvidersRequest::ValidateKey { provider_id: "anthropic".into(), key: "rejected-fixture-2".into() }
    );
    h.update(|s, tx| {
        let mut p = anthropic();
        p.has_key = true;
        s.respond(
            ProvidersReply::KeyStored {
                provider: p,
                catalog_warning: Some("Anthropic's model list couldn't be refreshed.".into()),
            },
            tx,
        );
    });
    h.settle();
    assert!(!dialog_open(&h), "a stored key closes the dialog even when its catalog refresh failed");
    assert_eq!(
        toasts(&h),
        vec![
            FakeToast::Success("Anthropic configured.".into()),
            FakeToast::Info("Anthropic's model list couldn't be refreshed.".into()),
        ]
    );
    assert_eq!(h.state().refetches, 1);
}

/// rust-only: (wave-2 e2e) Enter in a dialog text field saves, and Escape still cancels
#[test]
fn enter_in_an_editor_text_field_saves_and_escape_still_cancels() {
    let mut h = mount(FakeProvidersHost::with_providers(vec![custom()]));
    let manage = "provider-manage-custom:lmstudio";
    click(&mut h, manage);
    assert!(h.by_role("dialog", "Configure LM Studio (local)").is_some());
    retype(&mut h, EDITOR_NAME, "Studio box");
    h.press("Escape");
    h.settle();
    assert!(!dialog_open(&h), "Escape cancels");
    assert!(h.state().requests.is_empty(), "a cancelled edit is not saved");

    click(&mut h, manage);
    retype(&mut h, EDITOR_NAME, "Studio box");
    h.press("Enter");
    h.settle();
    let Some((_, ProvidersRequest::Save { provider: saved, .. })) = h.state().last_request().cloned() else {
        panic!("Enter should save, got {:?}", h.state().last_request());
    };
    assert_eq!(saved.label, "Studio box");
    assert_eq!(saved.models, vec!["qwen-coder".to_owned()], "a name edit keeps the discovered models");
    h.update(|s, tx| s.respond(ProvidersReply::Provider(Ok(saved)), tx));
    h.settle();
    assert!(!dialog_open(&h), "the saved editor closes");

    // Return on a focused button is that button's; Cmd+Return saves from anywhere in the dialog.
    click(&mut h, manage);
    h.focus("provider-editor-discover");
    h.press("Enter");
    h.settle();
    assert!(
        matches!(h.state().last_request(), Some((_, ProvidersRequest::Discover { .. }))),
        "plain Return on a button presses it and does not save: {:?}",
        h.state().last_request()
    );
    assert!(dialog_open(&h));
    h.update(|s, tx| {
        s.respond(
            ProvidersReply::Discovered(Ok(Discovery { models: vec!["qwen-coder".into()], ..Discovery::default() })),
            tx,
        )
    });
    h.settle();
    let sent = h.state().requests.len();
    h.press("mod+Enter");
    h.settle();
    assert_eq!(h.state().requests.len(), sent + 1);
    assert!(matches!(h.state().last_request(), Some((_, ProvidersRequest::Save { .. }))), "Cmd+Return saves");
}

/// rust-only: (provider editor) a connection edit stays stale until the next discovery, even when reverted
#[test]
fn a_reverted_connection_edit_still_needs_a_discovery() {
    let mut h = mount(FakeProvidersHost::with_providers(vec![custom()]));
    click(&mut h, "provider-manage-custom:lmstudio");
    retype(&mut h, EDITOR_URL, "http://127.0.0.1:9100/v1");
    h.focus(EDITOR_NAME);
    h.settle();
    retype(&mut h, EDITOR_URL, "http://127.0.0.1:1234/v1");
    h.focus(EDITOR_NAME);
    h.settle();
    assert!(has_text(&h, "Connection settings changed. Discover models again before saving."));
    click(&mut h, &format!("{EDITOR_DIALOG}-confirm"));
    assert!(h.state().requests.is_empty(), "markDiscoveryStale is not undone by typing the old address back");

    click(&mut h, "provider-editor-discover");
    h.update(|s, tx| {
        s.respond(
            ProvidersReply::Discovered(Ok(Discovery { models: vec!["qwen-coder".into()], ..Discovery::default() })),
            tx,
        )
    });
    h.settle();
    assert!(!has_text(&h, "Connection settings changed. Discover models again before saving."));
    click(&mut h, &format!("{EDITOR_DIALOG}-confirm"));
    assert!(matches!(h.state().last_request(), Some((_, ProvidersRequest::Save { .. }))));
}

/// rust-only: (provider editor) a new API key draft is a connection change
#[test]
fn typing_an_api_key_needs_a_discovery_before_saving() {
    let mut keyed = custom();
    keyed.needs_key = true;
    keyed.has_key = true;
    let mut h = mount(FakeProvidersHost::with_providers(vec![keyed]));
    click(&mut h, "provider-manage-custom:lmstudio");
    assert!(has_text(
        &h,
        "A key is saved. Enter it again to test a changed endpoint; it will not be sent to a different address."
    ));
    retype(&mut h, aiden_feature_providers::dialogs::EDITOR_KEY, "fresh-fixture-key");
    assert!(has_text(&h, "Connection settings changed. Discover models again before saving."));
    click(&mut h, &format!("{EDITOR_DIALOG}-confirm"));
    assert!(h.state().requests.is_empty(), "the new key has not been checked yet");

    click(&mut h, "provider-editor-discover");
    assert!(matches!(
        h.state().last_request(),
        Some((_, ProvidersRequest::Discover { api_key: Some(k), .. })) if k == "fresh-fixture-key"
    ));
    h.update(|s, tx| {
        s.respond(
            ProvidersReply::Discovered(Ok(Discovery { models: vec!["qwen-coder".into()], ..Discovery::default() })),
            tx,
        )
    });
    h.settle();
    click(&mut h, &format!("{EDITOR_DIALOG}-confirm"));
    assert!(matches!(
        h.state().last_request(),
        Some((_, ProvidersRequest::Save { api_key: Some(k), .. })) if k == "fresh-fixture-key"
    ));
}
