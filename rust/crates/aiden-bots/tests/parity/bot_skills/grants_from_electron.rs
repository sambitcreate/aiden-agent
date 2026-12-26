//! rust-only: the skills that a person chose for a Bot in the Electron app are the same skills here,
//! and one that they switched off stays off. `electron-skill-grants.json` was written by main's own
//! code at f50cd3847e over real skill files (`discoverSkillCandidates`,
//! `resolveBotRuntimeSkillBindings`, `createBotCapabilityCatalogMainService().bindCustom`), with its
//! folders renamed; its key and incarnations are the ones below.

use std::sync::Arc;

use aiden_bots::capability::bindings::{assert_bound_bot_custom_selection_current, parse_bound_bot_custom_selection};
use aiden_bots::capability::catalog_main::{
    BotCapabilityCatalogMainService, BotCatalogMainHooks, CatalogSnapshotInput,
};
use aiden_bots::capability::inventory_ports::{BotCapabilityInventoryPortDeps, create_bot_capability_inventory_ports};
use aiden_bots::capability::inventory_support::{AppSettings, BotResolvedSkill};
use aiden_bots::capability::shared::BotNoticeStatus;
use aiden_bots::skill_inventory::{
    BotSkillInventoryDeps, ConfiguredSkillInput, DiscoveredSkillInput, resolve_bot_runtime_skill_bindings,
};
use serde_json::{Value, json};

use crate::bot_capability_production_shape::StoreTestIncarnations;
use crate::capability_support::digest;

const KEY: [u8; 32] = [17; 32];

fn fixture() -> Value {
    serde_json::from_str(include_str!("../../fixtures/electron-skill-grants.json")).expect("main's fixture")
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn rows(value: &Value) -> Vec<Value> {
    value.as_array().expect("a list").clone()
}

fn discovered(list: &Value) -> Vec<DiscoveredSkillInput> {
    let one = |skill: &Value| DiscoveredSkillInput {
        id: text(skill, "id"),
        name: text(skill, "name"),
        description: text(skill, "description"),
        instructions: text(skill, "instructions"),
        source: text(skill, "source"),
        path: text(skill, "path"),
        model_invocable: skill["modelInvocable"].as_bool(),
        user_invocable: skill["userInvocable"].as_bool(),
    };
    rows(list).iter().map(one).collect()
}

fn inventory(main: &Value) -> BotSkillInventoryDeps {
    let configured: Vec<ConfiguredSkillInput> = rows(&main["configured"])
        .iter()
        .map(|skill| ConfiguredSkillInput {
            id: text(skill, "id"),
            name: text(skill, "name"),
            description: text(skill, "description"),
            instructions: text(skill, "instructions"),
            enabled: skill["enabled"] == true,
        })
        .collect();
    let (home, found) = (text(main, "botHome"), main["discovered"].clone());
    BotSkillInventoryDeps {
        is_enabled: None,
        load_identity_key: Box::new(|| Ok(KEY.to_vec())),
        list_configured: Box::new(move || Ok(configured.clone())),
        bot_id: Some("bot:planner".to_owned()),
        load_bot_home_path: Some(Box::new(move || Ok(home.clone()))),
        discover: Box::new(move |root| Ok(discovered(&found[if root.is_some() { "withBotHome" } else { "global" }]))),
        is_home_skill_approved: Some(Box::new(|_, _| Ok(true))),
        on_unapproved_home_skills: None,
    }
}

#[test]
fn every_skill_has_the_identity_that_electron_gave_it() {
    let main = fixture();
    let ours: Vec<Value> = resolve_bot_runtime_skill_bindings(&inventory(&main))
        .expect("the Bot's skills")
        .iter()
        .map(|found| {
            json!({
                "sourceId": found.skill.source_id, "runtimeStableId": found.runtime_stable_id,
                "label": found.skill.label, "available": found.skill.available,
            })
        })
        .collect();
    assert_eq!(ours, rows(&main["skills"]));
}

#[test]
fn a_choice_that_electron_saved_still_holds_and_a_skill_that_is_off_stays_off() {
    let main = fixture();
    let skills = inventory(&main);
    let deps = BotCapabilityInventoryPortDeps {
        load_opaque_selection_key: Some(Arc::new(|| Ok(KEY.to_vec()))),
        load_notice_status: Some(Arc::new(|_| Ok(BotNoticeStatus::Pending))),
        list_providers: Some(Arc::new(|| {
            let provider = json!({
                "id": "provider", "kind": "openai", "label": "Provider", "baseUrl": "https://provider.invalid/v1",
                "models": ["chat"], "needsKey": false, "hasKey": false,
            });
            Ok(vec![serde_json::from_value(provider).expect("a provider")])
        })),
        provider_credential_signature: Some(Arc::new(|_, _| Ok(Some(digest("absent"))))),
        list_mcp_servers: Some(Arc::new(|| Ok(Vec::new()))),
        inspect_mcp_scopes: Some(Arc::new(|_| Ok(Vec::new()))),
        list_skills: Some(Arc::new(move |_| {
            let found = resolve_bot_runtime_skill_bindings(&skills).expect("the Bot's skills");
            let one = |found: aiden_bots::skill_inventory::BotRuntimeResolvedSkill| BotResolvedSkill {
                source_id: found.skill.source_id,
                label: found.skill.label,
                description: found.skill.description,
                instructions: found.skill.instructions,
                available: found.skill.available,
                incarnation_partition: Some(found.skill.incarnation_partition),
            };
            Ok(found.into_iter().map(one).collect())
        })),
        list_approved_locations: Some(Arc::new(|| Ok(Vec::new()))),
        incarnations: Some(Arc::new(StoreTestIncarnations)),
        get_settings: Some(Arc::new(|| Ok(AppSettings::default()))),
        web_search_availability: Some(Arc::new(|| Ok(false))),
        subagents_available: Some(Arc::new(|| false)),
        ..BotCapabilityInventoryPortDeps::default()
    };
    let service = BotCapabilityCatalogMainService::new(
        Arc::new(create_bot_capability_inventory_ports(deps)),
        BotCatalogMainHooks::new(),
    );
    let mut wanted = CatalogSnapshotInput::new("device_a");
    wanted.bot_id = Some("bot:planner");
    let now = service.snapshot(&wanted).expect("the Bot's catalog");
    assert_eq!(serde_json::to_value(&now.catalog.skills).unwrap(), main["catalogSkills"], "the ids a choice names");

    let saved = parse_bound_bot_custom_selection(&main["bound"]).expect("Electron's saved choice");
    assert_bound_bot_custom_selection_current(&saved, &now, None).expect("nothing about it has changed");
    let mut on: Vec<String> = saved.skills.iter().map(|skill| skill.option.label.clone()).collect();
    on.sort();
    assert_eq!(json!(on), main["on"]);
    for label in rows(&main["off"]).iter().filter_map(Value::as_str) {
        let off = now.catalog.skills.iter().find(|skill| skill.label == label).expect("a skill that can be chosen");
        assert!(off.available && !saved.selection.skill_ids.contains(&off.id), "{label} was switched off");
    }
}
