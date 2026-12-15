//! port-of: main/services/bot-skill-inventory.test.ts

use std::sync::{Arc, Mutex};

use aiden_bots::skill_inventory::{
    BotSkillInventoryDeps, ConfiguredSkillInput, DiscoveredSkillInput, resolve_bot_capability_skills,
    resolve_bot_runtime_skill_bindings,
};

/// ts: Bot skills resolve configured, global, and only the selected Bot home without paths
#[test]
fn bot_skills_resolve_configured_global_and_only_the_selected_bot_home_without_paths() {
    let roots: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let r_c = roots.clone();
    let skills = resolve_bot_capability_skills(&BotSkillInventoryDeps {
        is_enabled: None,
        load_identity_key: Box::new(|| Ok(vec![7u8; 32])),
        list_configured: Box::new(|| {
            Ok(vec![ConfiguredSkillInput {
                id: "configured".into(),
                name: "Configured".into(),
                description: "Configured skill".into(),
                instructions: "Do configured work".into(),
                enabled: true,
            }])
        }),
        bot_id: Some("bot:a".into()),
        load_bot_home_path: Some(Box::new(|| Ok("/private/bot-a".into()))),
        is_home_skill_approved: Some(Box::new(|_, _| Ok(true))),
        on_unapproved_home_skills: None,
        discover: Box::new(move |root| {
            r_c.lock().unwrap().push(root.map(str::to_owned));
            Ok(match root {
                Some(h) => vec![DiscoveredSkillInput {
                    id: format!("workspace:{h}/.aiden/skills/home/SKILL.md"),
                    name: "Home A".into(),
                    description: "Home skill".into(),
                    instructions: "Do home work".into(),
                    source: "workspace".into(),
                    path: format!("{h}/.aiden/skills/home/SKILL.md"),
                    model_invocable: None,
                    user_invocable: None,
                }],
                None => vec![DiscoveredSkillInput {
                    id: "global:/private/.agents/global/SKILL.md".into(),
                    name: "Global".into(),
                    description: "Global skill".into(),
                    instructions: "Do global work".into(),
                    source: "global".into(),
                    path: "/private/.agents/global/SKILL.md".into(),
                    model_invocable: None,
                    user_invocable: None,
                }],
            })
        }),
    })
    .unwrap();

    let mut labels: Vec<String> = skills.iter().map(|s| s.label.clone()).collect();
    labels.sort();
    assert_eq!(labels, vec!["Configured", "Global", "Home A"]);
    assert_eq!(*roots.lock().unwrap(), vec![None, Some("/private/bot-a".into())]);
    let serialized = serde_json::to_string(&skills).unwrap();
    assert!(!serialized.contains("private"));
    assert!(!serialized.contains("SKILL.md"));
    assert!(skills.iter().all(|s| {
        s.source_id.starts_with("skill:")
            && s.source_id.len() == 6 + 43
            && s.source_id[6..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    }));
}

/// ts: create-Bot skill inventory never discovers a managed Bot home
#[test]
fn create_bot_skill_inventory_never_discovers_a_managed_bot_home() {
    let roots: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let r_c = roots.clone();
    let skills = resolve_bot_capability_skills(&BotSkillInventoryDeps {
        is_enabled: None,
        load_identity_key: Box::new(|| Ok(vec![8u8; 32])),
        list_configured: Box::new(|| Ok(vec![])),
        bot_id: None,
        load_bot_home_path: None,
        is_home_skill_approved: None,
        on_unapproved_home_skills: None,
        discover: Box::new(move |root| {
            r_c.lock().unwrap().push(root.map(str::to_owned));
            Ok(match root {
                None => vec![DiscoveredSkillInput {
                    id: "global:one".into(),
                    name: "Global".into(),
                    description: "Global".into(),
                    instructions: "Global".into(),
                    source: "global".into(),
                    path: "/hidden/global/SKILL.md".into(),
                    model_invocable: None,
                    user_invocable: None,
                }],
                Some(_) => vec![DiscoveredSkillInput {
                    id: "workspace:private".into(),
                    name: "Private".into(),
                    description: "Private".into(),
                    instructions: "Private".into(),
                    source: "workspace".into(),
                    path: "/hidden/bot/SKILL.md".into(),
                    model_invocable: None,
                    user_invocable: None,
                }],
            })
        }),
    })
    .unwrap();
    assert_eq!(*roots.lock().unwrap(), vec![None]);
    assert_eq!(skills.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), vec!["Global"]);
}

/// ts: global disable withholds Bot catalogs and runtime bindings without reading skill content
#[test]
fn global_disable_withholds_bot_catalogs_and_runtime_bindings_without_reading_skill_content() {
    let deps = BotSkillInventoryDeps {
        is_enabled: Some(Box::new(|| Ok(false))),
        load_identity_key: Box::new(|| Err("Skill storage must not be read".into())),
        list_configured: Box::new(|| Err("Skill storage must not be read".into())),
        bot_id: None,
        load_bot_home_path: Some(Box::new(|| Err("Skill storage must not be read".into()))),
        is_home_skill_approved: None,
        on_unapproved_home_skills: None,
        discover: Box::new(|_| Err("Skill storage must not be read".into())),
    };
    assert!(resolve_bot_capability_skills(&deps).unwrap().is_empty());
    assert!(resolve_bot_runtime_skill_bindings(&deps).unwrap().is_empty());
}

/// ts: Bot automatic skill bindings honor model invocation independently of user menus
#[test]
fn bot_automatic_skill_bindings_honor_model_invocation_independently_of_user_menus() {
    let deps = BotSkillInventoryDeps {
        is_enabled: None,
        load_identity_key: Box::new(|| Ok(vec![7u8; 32])),
        list_configured: Box::new(|| Ok(vec![])),
        bot_id: None,
        load_bot_home_path: None,
        is_home_skill_approved: None,
        on_unapproved_home_skills: None,
        discover: Box::new(|_| {
            Ok(vec![
                DiscoveredSkillInput {
                    id: "user".into(),
                    name: "User".into(),
                    description: String::new(),
                    instructions: "Explicit".into(),
                    source: "global".into(),
                    path: "/skills/user/SKILL.md".into(),
                    model_invocable: Some(false),
                    user_invocable: Some(true),
                },
                DiscoveredSkillInput {
                    id: "model".into(),
                    name: "Model".into(),
                    description: String::new(),
                    instructions: "Automatic".into(),
                    source: "global".into(),
                    path: "/skills/model/SKILL.md".into(),
                    model_invocable: Some(true),
                    user_invocable: Some(false),
                },
            ])
        }),
    };
    let cap = resolve_bot_capability_skills(&deps).unwrap();
    assert!(!cap.iter().find(|s| s.label == "User").unwrap().available);
    assert!(cap.iter().find(|s| s.label == "Model").unwrap().available);
    let rt = resolve_bot_runtime_skill_bindings(&deps).unwrap();
    assert!(!rt.iter().find(|s| s.skill.label == "User").unwrap().skill.available);
    assert!(rt.iter().find(|s| s.skill.label == "Model").unwrap().skill.available);
}

/// ts: user-only skills cannot crowd automatic skills out of bounded Bot inventory
#[test]
fn user_only_skills_cannot_crowd_automatic_skills_out_of_bounded_bot_inventory() {
    let deps = BotSkillInventoryDeps {
        is_enabled: None,
        load_identity_key: Box::new(|| Ok(vec![7u8; 32])),
        list_configured: Box::new(|| Ok(vec![])),
        bot_id: None,
        load_bot_home_path: None,
        is_home_skill_approved: None,
        on_unapproved_home_skills: None,
        discover: Box::new(|_| {
            Ok((0..300)
                .map(|i| DiscoveredSkillInput {
                    id: format!("{i:04}"),
                    name: format!("Skill {i}"),
                    description: String::new(),
                    instructions: "Body".into(),
                    source: "global".into(),
                    path: format!("/skills/{i}/SKILL.md"),
                    model_invocable: Some(i == 299),
                    user_invocable: None,
                })
                .collect())
        }),
    };
    let cap = resolve_bot_capability_skills(&deps).unwrap();
    assert!(cap.iter().find(|s| s.label == "Skill 299").unwrap().available);
    let rt = resolve_bot_runtime_skill_bindings(&deps).unwrap();
    assert!(rt.iter().find(|s| s.skill.label == "Skill 299").unwrap().skill.available);
}
