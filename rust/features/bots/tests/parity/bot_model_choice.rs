//! port-of: renderer/main/bots/bot-model-choice.test.ts

use aiden_feature_bots::bot_access_draft::{
    BotAccessUpdate, BotCapabilityCatalog, BotCapabilityOption, BotModelOption, BotModelSelection, BotNoticeStatus,
    BotProviderOption, VisionModelUpdate,
};
use aiden_feature_bots::bot_model_choice::{
    BotModelChoice, bot_full_access, choose_bot_model, choose_bot_vision_model, recommended_bot_model_choice,
    same_bot_model_choice,
};

fn catalog_fixture(models: bool, accepted: bool) -> BotCapabilityCatalog {
    BotCapabilityCatalog {
        revision: "catalog-1".to_owned(),
        providers: if models {
            vec![
                BotProviderOption::new(
                    "prov-text",
                    "Text Service",
                    true,
                    vec![BotModelOption::new("model-text", "Writer", true).supports_images(false)],
                ),
                BotProviderOption::new(
                    "prov-vision",
                    "Vision Service",
                    true,
                    vec![BotModelOption::new("model-vision", "Seer", true).supports_images(true)],
                ),
            ]
        } else {
            Vec::new()
        },
        file_scopes: Vec::new(),
        shell_available: true,
        connections: vec![BotCapabilityOption::new("conn-mail", "Mail", true)],
        skills: Vec::new(),
        skills_enabled: None,
        other_capabilities: Vec::new(),
        notice: if accepted { BotNoticeStatus::accepted_full() } else { BotNoticeStatus::requires_acknowledgement() },
    }
}

// Text Service/Writer reads text only; Vision Service/Seer reads images.
fn catalog() -> BotCapabilityCatalog {
    let base = catalog_fixture(true, true);
    let mut providers = base.providers;
    providers.push(BotProviderOption::new(
        "prov-off",
        "Signed Out",
        false,
        vec![BotModelOption::new("model-off", "Ghost", true).supports_images(true)],
    ));
    providers.push(BotProviderOption::new(
        "prov-more",
        "More Vision",
        true,
        vec![BotModelOption::new("model-eye", "Eye", true).supports_images(true)],
    ));
    BotCapabilityCatalog { providers, ..base }
}

/// ts: the recommended choice is the first model, paired with a photo model when it reads text only
#[test]
fn the_recommended_choice_is_the_first_model_paired_with_a_photo_model_when_it_reads_text_only() {
    assert_eq!(
        recommended_bot_model_choice(&catalog()),
        BotModelChoice {
            provider_id: Some("prov-text".to_owned()),
            model_id: Some("model-text".to_owned()),
            vision_provider_id: Some("prov-vision".to_owned()),
            vision_model_id: Some("model-vision".to_owned()),
        }
    );
}

/// ts: choosing a model that reads images drops the photo model
#[test]
fn choosing_a_model_that_reads_images_drops_the_photo_model() {
    let catalog = catalog();
    let next = choose_bot_model(&catalog, &recommended_bot_model_choice(&catalog), "prov-vision", "model-vision");
    assert_eq!(
        next,
        BotModelChoice {
            provider_id: Some("prov-vision".to_owned()),
            model_id: Some("model-vision".to_owned()),
            vision_provider_id: None,
            vision_model_id: None,
        }
    );
}

/// ts: choosing a text-only model keeps a still-valid photo model the person picked
#[test]
fn choosing_a_text_only_model_keeps_a_still_valid_photo_model_the_person_picked() {
    let catalog = catalog();
    let picked = choose_bot_vision_model(&catalog, &recommended_bot_model_choice(&catalog), "prov-more", "model-eye");
    let next = choose_bot_model(&catalog, &picked, "prov-text", "model-text");
    assert_eq!(next.vision_provider_id.as_deref(), Some("prov-more"));
    assert_eq!(next.vision_model_id.as_deref(), Some("model-eye"));
}

/// ts: choosing a text-only model with no photo model fills the first one available
#[test]
fn choosing_a_text_only_model_with_no_photo_model_fills_the_first_one_available() {
    let catalog = catalog();
    let next = choose_bot_model(
        &catalog,
        &BotModelChoice::with_primary("prov-vision", "model-vision"),
        "prov-text",
        "model-text",
    );
    assert_eq!(next.vision_provider_id.as_deref(), Some("prov-vision"));
    assert_eq!(next.vision_model_id.as_deref(), Some("model-vision"));
}

/// ts: a model from a provider that is not set up, or an unknown one, changes nothing
#[test]
fn a_model_from_a_provider_that_is_not_set_up_or_an_unknown_one_changes_nothing() {
    let catalog = catalog();
    let start = recommended_bot_model_choice(&catalog);
    assert_eq!(choose_bot_model(&catalog, &start, "prov-off", "model-off"), start);
    assert_eq!(choose_bot_model(&catalog, &start, "prov-text", "missing"), start);
}

/// ts: a text-only model can't become the photo model
#[test]
fn a_text_only_model_cant_become_the_photo_model() {
    let catalog = catalog();
    let start = recommended_bot_model_choice(&catalog);
    assert_eq!(choose_bot_vision_model(&catalog, &start, "prov-text", "model-text"), start);
}

/// ts: sameBotModelChoice compares all four parts
#[test]
fn same_bot_model_choice_compares_all_four_parts() {
    let catalog = catalog();
    let start = recommended_bot_model_choice(&catalog);
    assert!(same_bot_model_choice(&start, &start.clone()));
    assert!(!same_bot_model_choice(
        &start,
        &BotModelChoice { vision_model_id: Some("model-eye".to_owned()), ..start.clone() }
    ));
}

/// ts: Full access carries the chosen model and photo model, and no model keys when there is none
#[test]
fn full_access_carries_the_chosen_model_and_photo_model_and_no_model_keys_when_there_is_none() {
    let catalog = catalog();
    let with_model = bot_full_access(&catalog, &recommended_bot_model_choice(&catalog));
    assert!(with_model.has_model);
    assert_eq!(
        with_model.access,
        BotAccessUpdate::Full {
            catalog_revision: "catalog-1".to_owned(),
            confirmed_foreground: true,
            provider_id: Some("prov-text".to_owned()),
            model_id: Some("model-text".to_owned()),
            web_search_enabled: Some(true),
            vision_model: VisionModelUpdate::Selection(BotModelSelection::new("prov-vision", "model-vision")),
        }
    );
    let none = bot_full_access(&catalog_fixture(false, true), &BotModelChoice::default());
    assert!(!none.has_model);
    assert_eq!(
        none.access,
        BotAccessUpdate::Full {
            catalog_revision: "catalog-1".to_owned(),
            confirmed_foreground: true,
            provider_id: None,
            model_id: None,
            web_search_enabled: Some(true),
            vision_model: VisionModelUpdate::Omitted,
        }
    );
}
