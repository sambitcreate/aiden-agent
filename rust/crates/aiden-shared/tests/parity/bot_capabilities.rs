//! port-of: renderer/shared/bot-capabilities.test.ts

use aiden_json::json;
use aiden_shared::bots::capabilities::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BotAccessUpdate, BotCapabilityCatalog, BotCapabilityOption, BotCustomSelection,
    BotFileScopeKind, BotFileScopeOption, BotModelOption, BotModelSelection, BotNoticeStatus, BotProviderOption,
    SelectionValidationOptions, bot_custom_selection_is_subset, bot_file_scope_selection_guidance,
    bot_file_scope_selection_is_coherent, bot_full_computer_label, intersect_bot_custom_selections,
    next_bot_file_scope_ids, parse_bot_access_update, validate_selection_against_catalog,
};

fn scopes() -> Vec<BotFileScopeOption> {
    vec![
        BotFileScopeOption {
            id: "home".into(),
            label: "Bot folder".into(),
            available: true,
            description: None,
            kind: BotFileScopeKind::BotHome,
        },
        BotFileScopeOption {
            id: "documents".into(),
            label: "Documents".into(),
            available: true,
            description: None,
            kind: BotFileScopeKind::ApprovedLocation,
        },
        BotFileScopeOption {
            id: "full".into(),
            label: "Full Mac".into(),
            available: true,
            description: None,
            kind: BotFileScopeKind::FullMac,
        },
    ]
}

fn selection(file_scope_ids: &[&str]) -> BotCustomSelection {
    BotCustomSelection {
        provider_id: "provider".into(),
        model_id: "model".into(),
        file_scope_ids: file_scope_ids.iter().map(|id| (*id).to_owned()).collect(),
        shell_enabled: false,
        connection_ids: Vec::new(),
        skill_ids: Vec::new(),
        other_capability_ids: Vec::new(),
    }
}

fn error_of<T: std::fmt::Debug>(
    result: Result<T, aiden_shared::bots::capabilities::BotCapabilityValidationError>,
) -> String {
    match result {
        Ok(value) => panic!("expected error, got {value:?}"),
        Err(error) => error.to_string(),
    }
}

/// ts: Full Mac is a semantic ceiling for Bot-home and approved-location chat reductions
#[test]
fn full_mac_is_a_semantic_ceiling_for_bot_home_and_approved_location_chat_reductions() {
    let scopes = scopes();
    let full = selection(&["full"]);
    assert!(bot_custom_selection_is_subset(&selection(&["home"]), &full, Some(&scopes)));
    assert!(bot_custom_selection_is_subset(&selection(&["home", "documents"]), &full, Some(&scopes)));
    assert!(!bot_custom_selection_is_subset(&full, &selection(&["home"]), Some(&scopes)));
}

/// ts: Full Bot access accepts only an exact optional provider/model pair
#[test]
fn full_bot_access_accepts_only_an_exact_optional_provider_model_pair() {
    let parsed = parse_bot_access_update(&json!({
        "accessMode": "full",
        "catalogRevision": "catalog:1",
        "confirmedForeground": true,
        "providerId": "provider:opaque",
        "modelId": "model/selected",
    }))
    .unwrap();
    assert_eq!(
        parsed,
        BotAccessUpdate::Full {
            catalog_revision: "catalog:1".into(),
            confirmed_foreground: true,
            provider_id: Some("provider:opaque".into()),
            model_id: Some("model/selected".into()),
            web_search_enabled: None,
            vision_model: None,
        }
    );
    let missing_model = error_of(parse_bot_access_update(&json!({
        "accessMode": "full",
        "catalogRevision": "catalog:1",
        "confirmedForeground": true,
        "providerId": "provider:opaque",
    })));
    assert!(missing_model.contains("Full Access"), "{missing_model}");

    let parsed_vision = parse_bot_access_update(&json!({
        "accessMode": "full",
        "catalogRevision": "catalog:1",
        "confirmedForeground": true,
        "providerId": "provider:opaque",
        "modelId": "model/text",
        "visionModel": { "providerId": "provider:vision", "modelId": "model/vision" },
    }))
    .unwrap();
    assert_eq!(
        parsed_vision,
        BotAccessUpdate::Full {
            catalog_revision: "catalog:1".into(),
            confirmed_foreground: true,
            provider_id: Some("provider:opaque".into()),
            model_id: Some("model/text".into()),
            web_search_enabled: None,
            vision_model: Some(Some(BotModelSelection {
                provider_id: "provider:vision".into(),
                model_id: "model/vision".into(),
            })),
        }
    );
    let bad_vision = error_of(parse_bot_access_update(&json!({
        "accessMode": "full",
        "catalogRevision": "catalog:1",
        "confirmedForeground": true,
        "visionModel": { "providerId": "provider:vision" },
    })));
    assert!(bad_vision.contains("foreground confirmation"), "{bad_vision}");

    let default_full = parse_bot_access_update(&json!({
        "accessMode": "full",
        "catalogRevision": "catalog:1",
        "confirmedForeground": true,
    }))
    .unwrap();
    match &default_full {
        BotAccessUpdate::Full { web_search_enabled, .. } => assert_eq!(*web_search_enabled, None),
        other => panic!("expected full: {other:?}"),
    }
    let enabled_full = parse_bot_access_update(&json!({
        "accessMode": "full",
        "catalogRevision": "catalog:1",
        "confirmedForeground": true,
        "webSearchEnabled": true,
    }))
    .unwrap();
    match &enabled_full {
        BotAccessUpdate::Full { web_search_enabled, .. } => assert_eq!(*web_search_enabled, Some(true)),
        other => panic!("expected full: {other:?}"),
    }
    let bad_web_search = error_of(parse_bot_access_update(&json!({
        "accessMode": "full",
        "catalogRevision": "catalog:1",
        "confirmedForeground": true,
        "webSearchEnabled": "true",
    })));
    assert!(bad_web_search.contains("Full Access"), "{bad_web_search}");
}

/// ts: Custom file-scope toggles stay binder-coherent
#[test]
fn custom_file_scope_toggles_stay_binder_coherent() {
    let scopes = scopes();
    let ids = |values: &[&str]| values.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>();
    assert!(!bot_file_scope_selection_is_coherent(&ids(&["full", "home"]), &scopes));
    assert!(bot_file_scope_selection_is_coherent(&ids(&["home", "documents"]), &scopes));
    assert!(!bot_file_scope_selection_is_coherent(&ids(&["documents"]), &scopes));
    assert!(bot_file_scope_selection_is_coherent(&ids(&["full"]), &scopes));
    assert_eq!(next_bot_file_scope_ids(&ids(&["home"]), &scopes, "full", true), ids(&["full"]));
    let mut turned_on = next_bot_file_scope_ids(&ids(&["full"]), &scopes, "documents", true);
    turned_on.sort();
    let mut expected = ids(&["documents", "home"]);
    expected.sort();
    assert_eq!(turned_on, expected);
    assert_eq!(next_bot_file_scope_ids(&ids(&["home", "documents"]), &scopes, "home", false), Vec::<String>::new());
    assert!(bot_file_scope_selection_guidance(Some("darwin")).starts_with("Choose Full Mac, Bot folder"));
    assert!(bot_file_scope_selection_guidance(Some("linux")).starts_with("Choose Full computer, Bot folder"));
    assert_eq!(bot_full_computer_label(Some("linux")), "Full computer");
}

/// ts: file-scope intersection preserves a chat reduction below Full Mac
#[test]
fn file_scope_intersection_preserves_a_chat_reduction_below_full_mac() {
    let scopes = scopes();
    assert_eq!(
        intersect_bot_custom_selections(&selection(&["home", "documents"]), &selection(&["full"]), Some(&scopes))
            .file_scope_ids,
        vec!["home", "documents"]
    );
    assert_eq!(
        intersect_bot_custom_selections(&selection(&["full"]), &selection(&["home"]), Some(&scopes)).file_scope_ids,
        vec!["home"]
    );
}

fn option(id: &str, label: &str, available: bool) -> BotCapabilityOption {
    BotCapabilityOption { id: id.into(), label: label.into(), available, description: None }
}

/// ts: disabled catalog preserves only saved skill grants and leaves every other capability check strict
#[test]
fn disabled_catalog_preserves_only_saved_skill_grants_and_leaves_every_other_capability_check_strict() {
    let catalog = BotCapabilityCatalog {
        revision: "catalog:paused".into(),
        providers: vec![BotProviderOption {
            id: "provider".into(),
            label: "Provider".into(),
            available: true,
            models: vec![BotModelOption {
                id: "model".into(),
                label: "Model".into(),
                available: true,
                supports_images: None,
            }],
        }],
        file_scopes: scopes(),
        shell_available: true,
        connections: Vec::new(),
        skills: vec![option("saved", "Saved skill", false), option("other", "Other skill", true)],
        skills_enabled: Some(false),
        other_capabilities: Vec::new(),
        notice: BotNoticeStatus::Pending {
            version: BOT_FULL_ACCESS_NOTICE_VERSION.into(),
            requires_acknowledgement: true,
        },
    };
    let mut chosen = selection(&["home"]);
    chosen.skill_ids = vec!["saved".into()];
    let retained = vec!["saved".to_owned()];
    let options = SelectionValidationOptions { require_available: None, retained_skill_ids: Some(retained.clone()) };
    assert!(validate_selection_against_catalog(&chosen, &catalog, &options).is_ok());
    assert!(
        error_of(validate_selection_against_catalog(&chosen, &catalog, &SelectionValidationOptions::default()))
            .contains("disabled")
    );
    let mut other_skill = chosen.clone();
    other_skill.skill_ids = vec!["other".into()];
    assert!(error_of(validate_selection_against_catalog(&other_skill, &catalog, &options)).contains("disabled"));
    let mut unknown_connection = chosen.clone();
    unknown_connection.connection_ids = vec!["unknown".into()];
    assert!(
        error_of(validate_selection_against_catalog(&unknown_connection, &catalog, &options)).contains("connection")
    );
    let mut enabled = catalog;
    enabled.skills_enabled = Some(true);
    assert!(error_of(validate_selection_against_catalog(&chosen, &enabled, &options)).contains("skill"));
}
