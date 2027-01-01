//! Rust-only: the context a chat uses of a Claude or GPT model (v0.75.0, #1186), from the model list
//! that ships with the app to the meter and the request.

use std::sync::Arc;

use aiden_acp::antigravity::{ANTIGRAVITY_PROVIDER_ID, project_native_models};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_fake_provider::FakeProvider;
use aiden_json::{Value, json};
use aiden_protocol::AttachmentKind;

use super::account_sign_in::{choose, store};
use super::lmstudio_chat_attachments::{paste_clipboard_image, safe_png_bytes};

fn launched(provider: &str) -> AppHarness {
    let fake = Arc::new(FakeProvider::start().expect("the stand-in"));
    let hosted = fake.base_url().trim_end_matches("/v1").to_owned();
    let options = Options { hosted_providers: Some(hosted), ..Options::default() };
    let mut app = AppHarness::launch(options.with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.provider = fake;
    store(&mut app, provider, json!({ "type": "api_key", "key": "key" }));
    app
}

/// `customModelOptions` of a provider's saved record in `config.json`.
fn save_options(app: &mut AppHarness, provider: &str, kind: &str, url: &str, options: Value) {
    let record = json!({ "id": provider, "name": provider, "kind": kind, "baseUrl": url,
        "needsApiKey": provider != "my-proxy", "customModelOptions": options });
    let save = move |document: &mut Value| {
        let document = document.as_object_mut().expect("the document");
        let mut all = document.get("providers").and_then(Value::as_array).cloned().unwrap_or_default();
        all.push(record.clone());
        document.insert("providers", Value::Array(all));
        Ok(())
    };
    app.state().services.stores.portable.update(save, &|| true, None).expect("save the record");
    app.h.update(|s, _| s.reload_providers());
}

fn meter(app: &AppHarness) -> Option<f64> {
    app.state().composer_snap.context.as_ref().map(|context| context.context_window)
}

fn assert_meter(app: &mut AppHarness, provider: &str, model: &str, most: f64) {
    choose(app, provider, model);
    app.h.update(|s, _| s.sync());
    app.wait_until(model, |a| a.state().composer_snap.context.is_some());
    assert_eq!(meter(app), Some(most), "{provider}/{model}");
}

#[test]
fn the_meter_and_a_reply_use_the_smaller_context_of_a_claude_model() {
    const MODEL: &str = "anthropic/claude-opus-5.5:batch";
    let mut app = launched("openrouter");
    choose(&mut app, "openrouter", MODEL);
    app.send("Hello there");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("the turn ends", |a| a.button("Stop generating").is_none());
    app.wait_until("the meter", |a| meter(a).is_some());
    assert_eq!(meter(&app), Some(384_000.0));
    let turn = app.state().services.providers.native_model("openrouter", MODEL).expect("the model");
    assert_eq!(turn.context_window, 384_000.0, "what the turn was given");

    store(&mut app, "anthropic", json!({ "type": "api_key", "key": "key" }));
    store(&mut app, "openai", json!({ "type": "api_key", "key": "key" }));
    assert_meter(&mut app, "anthropic", "claude-opus-5-5", 384_000.0);
    assert_meter(&mut app, "openai", "gpt-6.2-sol-healthcare", 500_000.0);
    assert_meter(&mut app, "openai", "gpt-6.2-sol", 272_000.0);
}

#[test]
fn a_length_the_person_saved_for_a_built_in_model_is_kept() {
    let mut app = launched("anthropic");
    app.send("Hello there");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    assert_meter(&mut app, "anthropic", "claude-opus-5-5", 384_000.0);
    let own =
        json!({ "claude-opus-5-5": { "contextLength": 1_000_000 }, "claude-opus-4-6": { "contextLength": 100_000 } });
    save_options(&mut app, "anthropic", "anthropic", "https://api.anthropic.com", own);
    assert_meter(&mut app, "anthropic", "claude-opus-5-5", 1_000_000.0);
    assert_meter(&mut app, "anthropic", "claude-opus-4-6", 100_000.0);
    assert_meter(&mut app, "anthropic", "claude-sonnet-5-5", 384_000.0);
}

/// The details the picker shows come from the list that ships with the app: no refresh ran.
#[test]
fn the_model_details_need_no_download() {
    let app = launched("anthropic");
    let info = app.state().providers.models_info.clone().expect("the model facts");
    let claude = &info["anthropic"]["claude-opus-5-5"];
    assert!(claude.matched && claude.input_modalities.as_ref().is_some_and(|all| all.iter().any(|kind| kind == "pdf")));
}

/// The first public model of this name reads only text and reasons. A connection of the person's own
/// is another server: only what it says of itself, and what the person switched on, counts.
#[test]
fn a_public_model_of_the_same_name_says_nothing_about_a_private_server() {
    let mut app = launched("anthropic");
    let options = json!({ "gpt-oss-120b": { "manuallyAdded": true, "vision": true },
        "openai/gpt-oss-120b": { "manuallyAdded": true } });
    save_options(&mut app, "my-proxy", "openai", "https://my-proxy.example/v1", options);
    let info = app.state().providers.models_info.clone().expect("the model facts");
    let (seeing, plain) = (&info["my-proxy"]["gpt-oss-120b"], &info["my-proxy"]["openai/gpt-oss-120b"]);
    assert_eq!((seeing.vision, seeing.reasoning), (Some(true), Some(false)));
    assert_eq!((plain.vision, plain.reasoning), (Some(false), Some(false)));
    assert!(plain.matched && plain.name.is_some(), "its public name and price are still shown");

    let kinds = |a: &AppHarness| a.state().composer.attachments.iter().map(|a| a.kind).collect::<Vec<_>>();
    let paste = |app: &mut AppHarness, model: &str| {
        choose(app, "my-proxy", model);
        app.h.update(|s, _| s.sync());
        paste_clipboard_image(app, &safe_png_bytes(), "");
    };
    paste(&mut app, "openai/gpt-oss-120b");
    // Its path goes to a model that can't see it (main/handlers/attachments.ts:213-227).
    app.wait_until("the picture's path", |a| kinds(a) == [AttachmentKind::Text]);
    paste(&mut app, "gpt-oss-120b");
    app.wait_until("the image", |a| kinds(a) == [AttachmentKind::Text, AttachmentKind::Image]);
}

/// Google Antigravity is in no public list: what its own models say counts, for the models shown
/// before the first sign-in and for the catalog the agent reports.
#[test]
fn an_antigravity_model_takes_images_before_and_after_its_catalog_is_read() {
    let mut app = launched("anthropic");
    store(&mut app, ANTIGRAVITY_PROVIDER_ID, json!({ "type": "oauth", "access": "a", "refresh": "r", "expires": 1 }));
    let takes_images = |app: &mut AppHarness, model: &str, levels: &[&str]| {
        let state = app.state();
        let info = &state.providers.models_info.as_ref().expect("the model facts")[ANTIGRAVITY_PROVIDER_ID][model];
        assert_eq!((info.vision, info.reasoning), (Some(true), Some(true)), "{model}");
        let listed = state.providers.list.iter().find(|p| p.id == ANTIGRAVITY_PROVIDER_ID).expect("listed");
        assert_eq!(listed.default_model.as_deref(), Some(model));
        let offered = listed.metadata(model).and_then(|own| own.thinking_levels.clone());
        assert_eq!(
            offered.as_deref(),
            Some(levels.iter().map(|&level| level.to_owned()).collect::<Vec<_>>().as_slice())
        );
        choose(app, ANTIGRAVITY_PROVIDER_ID, model);
        app.h.update(|s, _| s.sync());
        paste_clipboard_image(app, &safe_png_bytes(), "");
        app.wait_until("the image", |a| a.button("Remove Pasted image.png").is_some());
        app.click_button("Remove Pasted image.png");
        app.wait_until("no image", |a| a.button("Remove Pasted image.png").is_none());
    };
    takes_images(&mut app, "gemini-3.8-flash", &["low", "medium", "high"]);

    let native = ["low", "high"].map(|tier| (format!("gemini-9-flash-{tier}"), format!("Gemini 9 Flash ({tier})")));
    let live = project_native_models(&native);
    app.state().services.provider_services.antigravity_provider.restore_stored(&live);
    app.h.update(|s, _| s.reload_providers());
    takes_images(&mut app, "gemini-9-flash", &["low", "high"]);
}
