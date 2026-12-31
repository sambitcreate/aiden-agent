//! A Bot's two models in its Settings: a model that reads text only gets one for photos, a model that
//! reads images needs none, and "Use recommended" changes both. Each waits for Save (`renderer/main/bots/bot-advanced.tsx`
//! 221-250 and 266-273, `bot-model-choice.ts`).

use aiden_e2e::{AppHarness, E2E_MODEL_DISPLAY_NAME, E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID};
use aiden_json::json;

use super::{BOT_ID, SETTINGS, open_panel, planner};

const MODEL: &str = "ba-model-btn";
const PHOTOS: &str = "ba-vision-btn";
const RECOMMENDED: &str = "ba-use-recommended";

/// Planner's Settings. The local service's model reads images. Of the second service, "words" reads
/// text only and "eyes" reads images. Which service is the first one differs by profile.
fn settings() -> AppHarness {
    let mut app = planner();
    app.h.update(|s, _| {
        let mut local = s.providers.list.iter().find(|p| p.id == LM_STUDIO_PROVIDER_ID).cloned().expect("LM Studio");
        let known = local.model_metadata.as_mut().expect("discovered models");
        known.get_mut(E2E_MODEL_ID).expect("the fake's model").overrides = Some(json!({ "vision": true }));
        aiden_desktop::providers::save_provider(&s.services.stores, &local).expect("saved");
    });
    second_service(&mut app, false);
    open_panel(&mut app);
    app.click_key(SETTINGS);
    app.wait_until("Settings", |a| a.h.by_key(MODEL).is_some());
    app
}

fn second_service(app: &mut AppHarness, waits_for_a_key: bool) {
    let service = json!({
        "id": "custom:box", "kind": "openai", "label": "Box", "baseUrl": "http://127.0.0.1:9/v1",
        "models": ["words", "eyes"], "needsKey": waits_for_a_key, "hasKey": false, "deployment": "local",
        "modelMetadata": {
            "words": { "source": "provider", "vision": false }, "eyes": { "source": "provider", "vision": true },
        },
    });
    let service = aiden_json::from_value(service).expect("a provider");
    app.h.update(|s, _| {
        aiden_desktop::providers::save_provider(&s.services.stores, &service).expect("saved");
        s.reload_providers();
    });
}

/// Without its key the second service offers nothing, so the local model is the first one, which is the
/// recommended one, whatever order this profile has.
fn recommend_the_local_model(app: &mut AppHarness) {
    second_service(app, true);
    press(app, MODEL);
    app.wait_until("its models to leave the list", |a| {
        let options = a.h.all_by_role("option");
        !options.is_empty() && !options.iter().any(|option| option.name().is_some_and(|name| name.starts_with("eyes")))
    });
    app.press("Escape");
    app.wait_until("something to change", |a| a.h.by_key(RECOMMENDED).is_some_and(|n| !n.info.disabled));
}

/// The Bot's model and its model for photos, as saved.
fn saved(app: &AppHarness) -> (Option<String>, Option<String>) {
    let store = &app.state().services.bots.runtime.capability_store;
    let id = |stored: Option<aiden_bots::capability::store_core::StoredBotModelAuthority>| {
        stored.map(|stored| stored.binding.source_model_id)
    };
    (
        id(store.get_bot_model_authority(BOT_ID).expect("the Bot's model")),
        id(store.get_bot_vision_model_authority(BOT_ID).expect("its model for photos")),
    )
}

fn press(app: &mut AppHarness, key: &str) {
    app.h.update(|_, tx| tx.scroll_into_view(key.to_owned()));
    app.h.settle();
    app.click_key(key);
    app.h.settle();
}

fn pick(app: &mut AppHarness, picker: &str, model: &str) {
    press(app, picker);
    app.click_starting("option", model);
    app.h.settle();
}

fn pick_and_save(app: &mut AppHarness, picker: &str, model: &str) {
    pick(app, picker, model);
    save(app);
}

fn save(app: &mut AppHarness) {
    app.click_button("Save");
    app.wait_until("the save", |a| !a.state().bots_ui.advanced.saving);
}

fn has(model: &str, photos: Option<&str>) -> (Option<String>, Option<String>) {
    (Some(model.to_owned()), photos.map(str::to_owned))
}

#[test]
fn a_model_that_reads_text_only_gets_one_for_photos_and_one_that_reads_images_drops_it() {
    let mut app = settings();
    pick_and_save(&mut app, MODEL, "eyes");
    assert_eq!(saved(&app), has("eyes", None));
    assert!(app.h.by_key(PHOTOS).is_none(), "no second model to choose");

    pick_and_save(&mut app, MODEL, "words");
    assert_eq!(saved(&app), has("words", Some("eyes")));
    let shown = app.h.by_key(PHOTOS).expect("the model for photos").info.path + "/";
    assert!(app.h.elements().iter().any(|e| e.path.starts_with(&shown) && e.text.as_deref() == Some("eyes")));

    // The model for photos can be another one, which leaves the Bot's model alone.
    pick_and_save(&mut app, PHOTOS, E2E_MODEL_DISPLAY_NAME);
    assert_eq!(saved(&app), has("words", Some(E2E_MODEL_ID)));

    pick_and_save(&mut app, MODEL, "eyes");
    assert_eq!(saved(&app), has("eyes", None));
}

#[test]
fn use_recommended_takes_the_model_for_photos_away_and_is_done() {
    let mut app = settings();
    pick_and_save(&mut app, MODEL, "words");
    assert_eq!(saved(&app), has("words", Some("eyes")));
    recommend_the_local_model(&mut app);
    press(&mut app, RECOMMENDED);
    save(&mut app);
    assert_eq!(saved(&app), has(E2E_MODEL_ID, None));
    assert!(app.h.by_key(RECOMMENDED).expect("the button").info.disabled, "nothing is left to change");
}

/// `onChange` and `revert` (renderer/main/bots/bot-advanced.tsx:222, 267 and 1016): a pick waits for Save.
#[test]
fn a_picked_model_waits_for_save_and_revert_takes_it_back() {
    let mut app = settings();
    pick_and_save(&mut app, MODEL, "eyes");
    let shown = |app: &AppHarness, model: &str| {
        let picker = app.h.by_key(MODEL).expect("the model").info.path + "/";
        app.h.elements().iter().any(|e| e.path.starts_with(&picker) && e.text.as_deref() == Some(model))
    };
    pick(&mut app, MODEL, "words");
    assert!(shown(&app, "words") && app.h.by_key(PHOTOS).is_some());
    assert_eq!(saved(&app), has("eyes", None), "nothing is saved yet");
    app.click_button("Revert");
    app.h.settle();
    assert!(shown(&app, "eyes") && app.h.by_key(PHOTOS).is_none());
    assert!(app.role("region", "Unsaved changes").is_none());
    assert_eq!(saved(&app), has("eyes", None));

    // The saved one picked again is no change.
    pick(&mut app, MODEL, "words");
    pick(&mut app, MODEL, "eyes");
    assert!(app.role("region", "Unsaved changes").is_none());

    recommend_the_local_model(&mut app);
    assert!(app.role("region", "Unsaved changes").is_none(), "nothing is picked yet");
    press(&mut app, RECOMMENDED);
    assert!(app.role("region", "Unsaved changes").is_some());
    assert_eq!(saved(&app), has("eyes", None), "Use recommended waits too");
    save(&mut app);
    assert_eq!(saved(&app), has(E2E_MODEL_ID, None));
}
