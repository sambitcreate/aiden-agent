//! port-of: main/services/bot-capability-production-shape.test.ts

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use aiden_bots::capability::abort::BotAbortSignal;

use aiden_bots::capability::catalog_main::{
    BindCustomInput, BotCapabilityCatalogMainService, BotCatalogMainHooks, CatalogSnapshotInput,
};
use aiden_bots::capability::credential_signatures_core::{
    BotProviderCredentialSignatureDependencies, WithoutClassifierModels, create_bot_provider_credential_signature_core,
};
use aiden_bots::capability::incarnation_store::StoreIncarnationAdapter;
use aiden_bots::capability::inventory_ports::{BotCapabilityInventoryPortDeps, create_bot_capability_inventory_ports};
use aiden_bots::capability::inventory_support::{AppSettings, BotResolvedSkill, ProviderConfig};
use aiden_bots::capability::shared::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BotCustomSelection, BotFileScopeKind, BotNoticeStatus, CapResult, base64url_no_pad,
};
use aiden_bots::capability::store::{
    BotCapabilityStore, BotCapabilityStoreOptions, StoreCreateBotPolicyInput, StoreCreateChatPolicyInput,
    StoreUpdateBotPolicyInput, StoreUpdateChatPolicyInput,
};
use aiden_bots::capability::store_core::BotCapabilityRevisionKind;
use aiden_bots::runtime_inventory_lease::{BotRuntimeInventoryLeaseRegistry, BotRuntimeInventoryMutation};
use tempfile::TempDir;

use crate::capability_support::digest;

const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct CredentialDeps {
    stored: Arc<Mutex<Option<Value>>>,
    custom: Arc<Mutex<Option<Value>>>,
}

impl BotProviderCredentialSignatureDependencies for CredentialDeps {
    fn read_builtin_credential(&self, _provider_id: &str) -> CapResult<Option<Value>> {
        Ok(self.stored.lock().unwrap().clone())
    }

    fn read_custom_credential(&self, _provider: &ProviderConfig) -> CapResult<Option<Value>> {
        Ok(self.custom.lock().unwrap().clone())
    }
}

fn builtin_provider(id: &str, is_builtin: bool) -> ProviderConfig {
    serde_json::from_value(json!({
        "id": id,
        "kind": "openai",
        "label": if is_builtin { "Builtin" } else { "Custom" },
        "baseUrl": "",
        "models": ["chat"],
        "needsKey": true,
        "hasKey": true,
        "isBuiltin": is_builtin
    }))
    .unwrap()
}

/// ts: Bot provider signatures bind stored and custom authority while rejecting ambient-only auth
#[test]
fn bot_provider_signatures_bind_stored_and_custom_authority_while_rejecting_ambient_only_auth() {
    let stored: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let custom: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let deps = Arc::new(CredentialDeps { stored: Arc::clone(&stored), custom: Arc::clone(&custom) });
    let sign = create_bot_provider_credential_signature_core(deps);
    let key = [7u8; 32];
    let signal = BotAbortSignal::new();
    let builtin = builtin_provider("builtin", true);
    let custom_provider = builtin_provider("custom:provider", false);

    *stored.lock().unwrap() = Some(json!({ "type": "api_key", "key": "stored-secret-a" }));
    let api_key_a = sign(&builtin, &key, &signal).unwrap();
    *stored.lock().unwrap() = Some(json!({ "type": "api_key", "key": "stored-secret-b" }));
    let api_key_b = sign(&builtin, &key, &signal).unwrap();
    *stored.lock().unwrap() =
        Some(json!({ "type": "oauth", "access": "oauth-a", "refresh": "refresh-a", "expires": 1 }));
    let oauth = sign(&builtin, &key, &signal).unwrap();

    *stored.lock().unwrap() = None;
    assert_eq!(sign(&builtin, &key, &signal).unwrap(), None);
    *stored.lock().unwrap() = Some(json!({ "type": "api_key", "env": { "AWS_PROFILE": "ambient-profile" } }));
    assert_eq!(sign(&builtin, &key, &signal).unwrap(), None);
    *stored.lock().unwrap() =
        Some(json!({ "type": "api_key", "key": "   ", "env": { "GOOGLE_APPLICATION_CREDENTIALS": "/adc" } }));
    assert_eq!(sign(&builtin, &key, &signal).unwrap(), None);

    *custom.lock().unwrap() = Some(json!("custom-secret-a"));
    let custom_a = sign(&custom_provider, &key, &signal).unwrap();
    *custom.lock().unwrap() = Some(json!("custom-secret-b"));
    let custom_b = sign(&custom_provider, &key, &signal).unwrap();
    let signatures = [api_key_a.clone(), api_key_b, oauth, custom_a, custom_b];
    assert!(signatures.iter().all(Option::is_some));
    let unique: std::collections::BTreeSet<String> = signatures.iter().filter_map(|value| value.clone()).collect();
    assert_eq!(unique.len(), signatures.len());
    for value in &signatures {
        let value = value.clone().unwrap();
        assert_eq!(value.len(), 64);
        assert!(value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    }
    let serialized = serde_json::to_string(&signatures).unwrap();
    for forbidden in ["stored-secret", "oauth-a", "custom-secret"] {
        assert!(!serialized.contains(forbidden), "{forbidden}");
    }
}

/// ts: Bot provider signatures survive an OAuth token refresh but not a different account or sign-out
#[test]
fn bot_provider_signatures_survive_an_oauth_token_refresh_but_not_a_different_account_or_sign_out() {
    let stored: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let custom: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let deps = Arc::new(CredentialDeps { stored: Arc::clone(&stored), custom });
    let sign = create_bot_provider_credential_signature_core(deps);
    let key = [7u8; 32];
    let signal = BotAbortSignal::new();
    let codex = builtin_provider("openai-codex", true);
    *stored.lock().unwrap() = Some(json!({
        "type": "oauth", "access": "access-1", "refresh": "refresh-1", "expires": 1_000, "accountId": "account-a"
    }));
    let signed_in = sign(&codex, &key, &signal).unwrap();
    *stored.lock().unwrap() = Some(json!({
        "type": "oauth", "access": "access-2", "refresh": "refresh-2", "expires": 4_600_000, "accountId": "account-a"
    }));
    assert_eq!(sign(&codex, &key, &signal).unwrap(), signed_in);
    *stored.lock().unwrap() = Some(json!({
        "type": "oauth", "access": "access-3", "refresh": "refresh-3", "expires": 9_000, "accountId": "account-b"
    }));
    assert_ne!(sign(&codex, &key, &signal).unwrap(), signed_in);
    *stored.lock().unwrap() = None;
    assert_eq!(sign(&codex, &key, &signal).unwrap(), None);
}

/// The signature an approval got before Copilot's list of decision models was stored.
#[test]
fn the_earlier_copilot_signature_is_the_one_without_the_list_of_decision_models() {
    let credential = json!({ "type": "oauth", "access": "a", "refresh": "r", "expires": 1, "aidenGrantId": "grant" });
    let mut listing = credential.clone();
    listing["availableClassifierModelIds"] = json!(["decides"]);
    let deps = |stored: &Value| {
        Arc::new(CredentialDeps { stored: Arc::new(Mutex::new(Some(stored.clone()))), custom: Arc::default() })
    };
    let copilot = builtin_provider("github-copilot", true);
    let (key, signal) = ([7u8; 32], BotAbortSignal::new());
    let present = create_bot_provider_credential_signature_core(deps(&listing))(&copilot, &key, &signal).unwrap();
    let earlier = create_bot_provider_credential_signature_core(Arc::new(WithoutClassifierModels(deps(&listing))));
    let before = create_bot_provider_credential_signature_core(deps(&credential))(&copilot, &key, &signal).unwrap();
    assert_ne!(present, before);
    assert_eq!(earlier(&copilot, &key, &signal).unwrap(), before);
}

struct Services {
    store: Arc<BotCapabilityStore>,
    catalog: BotCapabilityCatalogMainService,
}

struct SharedSkillState {
    skills_enabled: Arc<Mutex<bool>>,
    instruction: Arc<Mutex<String>>,
    discoveries: Arc<AtomicUsize>,
}

fn build_store(root: &TempDir, counter: &Arc<AtomicU64>) -> Arc<BotCapabilityStore> {
    let counter = Arc::clone(counter);
    let store = BotCapabilityStore::new(
        BotCapabilityStoreOptions::new({
            let root = root.path().to_path_buf();
            move || root.clone()
        })
        .with_mint_revision(|kind: BotCapabilityRevisionKind, sequence| {
            format!("revision:{}:{sequence}", kind.as_str())
        })
        .with_mint_incarnation(move || {
            let value = counter.fetch_add(1, Ordering::SeqCst) + 1;
            base64url_no_pad(&[value as u8; 32])
        }),
    );
    store.initialize().unwrap();
    Arc::new(store)
}

fn production_services(
    root: &TempDir,
    counter: &Arc<AtomicU64>,
    credential: Arc<Mutex<String>>,
    skills: Option<Arc<Mutex<Vec<BotResolvedSkill>>>>,
    shared: Option<&SharedSkillState>,
) -> Services {
    let store = build_store(root, counter);
    let incarnations = StoreIncarnationAdapter(Arc::clone(&store));
    let key = [9u8; 32];
    let store_for_notice = Arc::clone(&store);
    let mut deps =
        BotCapabilityInventoryPortDeps {
            load_opaque_selection_key: Some(Arc::new(move || Ok(key.to_vec()))),
            load_notice_status: Some(Arc::new(move |audience| store_for_notice.notice_status(audience))),
            list_providers: Some(Arc::new(|| {
                Ok(vec![serde_json::from_value(json!({
                "id": "provider", "kind": "openai", "label": "Provider", "baseUrl": "https://provider.invalid/v1",
                "models": ["chat"], "needsKey": true, "hasKey": true
            })).unwrap()])
            })),
            provider_credential_signature: Some(Arc::new(move |_, _| Ok(Some(credential.lock().unwrap().clone())))),
            list_mcp_servers: Some(Arc::new(|| Ok(Vec::new()))),
            inspect_mcp_scopes: Some(Arc::new(|_| Ok(Vec::new()))),
            incarnations: Some(Arc::new(incarnations)),
            list_approved_locations: Some(Arc::new(|| Ok(Vec::new()))),
            get_settings: Some(Arc::new(|| Ok(AppSettings::default()))),
            web_search_availability: Some(Arc::new(|| Ok(false))),
            subagents_available: Some(Arc::new(|| false)),
            ..BotCapabilityInventoryPortDeps::default()
        };
    if let Some(skills) = skills {
        deps.list_skills = Some(Arc::new(move |_| Ok(skills.lock().unwrap().clone())));
    } else if let Some(shared) = shared {
        let skills_enabled = Arc::clone(&shared.skills_enabled);
        let instruction = Arc::clone(&shared.instruction);
        let discoveries = Arc::clone(&shared.discoveries);
        deps.list_skills = Some(Arc::new(move |target| {
            discoveries.fetch_add(1, Ordering::SeqCst);
            let instruction = instruction.lock().unwrap().clone();
            let mut values = vec![BotResolvedSkill {
                source_id: "global-skill".to_owned(),
                label: "Global".to_owned(),
                description: "Global skill".to_owned(),
                instructions: instruction.clone(),
                available: true,
                incarnation_partition: None,
            }];
            if let Some(bot_id) = target {
                values.push(BotResolvedSkill {
                    source_id: format!("private-{bot_id}"),
                    label: "Private".to_owned(),
                    description: "Bot skill".to_owned(),
                    instructions: instruction,
                    available: true,
                    incarnation_partition: Some(format!("bot:{bot_id}")),
                });
            }
            Ok(values)
        }));
        deps.get_settings = Some(Arc::new(move || {
            Ok(AppSettings { skills_enabled: Some(*skills_enabled.lock().unwrap()), ..AppSettings::default() })
        }));
    } else {
        deps.list_skills = Some(Arc::new(|_| Ok(Vec::new())));
    }
    let catalog = BotCapabilityCatalogMainService::new(
        Arc::new(create_bot_capability_inventory_ports(deps)),
        BotCatalogMainHooks::new(),
    );
    Services { store, catalog }
}

/// ts: production-shaped catalogs keep restart identity and public ids across exact-grant rotation
#[test]
fn production_shaped_catalogs_keep_restart_identity_and_public_ids_across_exact_grant_rotation() {
    let root = TempDir::new().unwrap();
    let credential = Arc::new(Mutex::new(digest("credential-a")));
    let skills = Arc::new(Mutex::new(vec![BotResolvedSkill {
        source_id: "skill:resolved".to_owned(),
        label: "Resolved".to_owned(),
        description: "A discovered skill".to_owned(),
        instructions: "Private instructions".to_owned(),
        available: true,
        incarnation_partition: None,
    }]));
    let counter = Arc::new(AtomicU64::new(0));
    let create_service =
        || production_services(&root, &counter, Arc::clone(&credential), Some(Arc::clone(&skills)), None);
    let first = create_service().catalog.snapshot(&CatalogSnapshotInput::new("device_a")).unwrap();
    let restarted = create_service().catalog.snapshot(&CatalogSnapshotInput::new("device_a")).unwrap();
    assert_eq!(restarted.catalog.providers[0].id, first.catalog.providers[0].id);
    assert_eq!(restarted.catalog.skills[0].id, first.catalog.skills[0].id);
    *credential.lock().unwrap() = digest("credential-b");
    let rotated = create_service().catalog.snapshot(&CatalogSnapshotInput::new("device_a")).unwrap();
    assert_eq!(rotated.catalog.providers[0].id, first.catalog.providers[0].id);
    assert_ne!(
        rotated.resources.providers[0].connection_fingerprint,
        first.resources.providers[0].connection_fingerprint
    );
    *skills.lock().unwrap() = Vec::new();
    create_service().catalog.snapshot(&CatalogSnapshotInput::new("device_a")).unwrap();
    *skills.lock().unwrap() = vec![BotResolvedSkill {
        source_id: "skill:resolved".to_owned(),
        label: "Resolved".to_owned(),
        description: "A discovered skill".to_owned(),
        instructions: "Private instructions".to_owned(),
        available: true,
        incarnation_partition: None,
    }];
    let readded = create_service().catalog.snapshot(&CatalogSnapshotInput::new("device_a")).unwrap();
    assert_eq!(readded.catalog.skills[0].id, first.catalog.skills[0].id);
}

/// ts: Bot-targeted catalogs isolate managed-home skills and stay stable across restart
#[test]
fn bot_targeted_catalogs_isolate_managed_home_skills_and_stay_stable_across_restart() {
    let root = TempDir::new().unwrap();
    let counter = Arc::new(AtomicU64::new(0));
    let credential = Arc::new(Mutex::new(digest("absent")));
    let create_service = || {
        let store = build_store(&root, &counter);
        let incarnations = StoreIncarnationAdapter(Arc::clone(&store));
        let key = [17u8; 32];
        let deps = BotCapabilityInventoryPortDeps {
            load_opaque_selection_key: Some(Arc::new(move || Ok(key.to_vec()))),
            load_notice_status: Some(Arc::new(|_| Ok(BotNoticeStatus::Pending))),
            list_providers: Some(Arc::new(|| {
                Ok(vec![
                    serde_json::from_value(json!({
                        "id": "provider", "kind": "openai", "label": "Provider", "baseUrl": "",
                        "models": ["chat"], "needsKey": false, "hasKey": false
                    }))
                    .unwrap(),
                ])
            })),
            provider_credential_signature: Some(Arc::new(move |_, _| Ok(Some(digest("absent"))))),
            list_mcp_servers: Some(Arc::new(|| Ok(Vec::new()))),
            inspect_mcp_scopes: Some(Arc::new(|_| Ok(Vec::new()))),
            list_skills: Some(Arc::new(move |target| {
                let mut values = vec![BotResolvedSkill {
                    source_id: "skill:global".to_owned(),
                    label: "Global".to_owned(),
                    description: "Global skill".to_owned(),
                    instructions: "Global instructions".to_owned(),
                    available: true,
                    incarnation_partition: Some("global".to_owned()),
                }];
                if let Some(bot_id) = target {
                    values.push(BotResolvedSkill {
                        source_id: format!("skill:{bot_id}:private"),
                        label: format!("Private {bot_id}"),
                        description: "Private managed-home skill".to_owned(),
                        instructions: format!("Secret instructions for {bot_id}"),
                        available: true,
                        incarnation_partition: Some(format!("bot:{bot_id}")),
                    });
                }
                Ok(values)
            })),
            list_approved_locations: Some(Arc::new(|| Ok(Vec::new()))),
            incarnations: Some(Arc::new(incarnations)),
            get_settings: Some(Arc::new(|| Ok(AppSettings::default()))),
            web_search_availability: Some(Arc::new(|| Ok(false))),
            subagents_available: Some(Arc::new(|| false)),
            ..BotCapabilityInventoryPortDeps::default()
        };
        let _ = &credential;
        BotCapabilityCatalogMainService::new(
            Arc::new(create_bot_capability_inventory_ports(deps)),
            BotCatalogMainHooks::new(),
        )
    };
    let service = create_service();
    let mut bot_a_input = CatalogSnapshotInput::new("device_a");
    bot_a_input.bot_id = Some("bot:a");
    let bot_a = service.snapshot(&bot_a_input).unwrap();
    let mut bot_b_input = CatalogSnapshotInput::new("device_a");
    bot_b_input.bot_id = Some("bot:b");
    let bot_b = service.snapshot(&bot_b_input).unwrap();
    let create_bot = service.snapshot(&CatalogSnapshotInput::new("device_a")).unwrap();
    let labels = |snapshot: &aiden_bots::capability::catalog_core::BotCapabilityCatalogSnapshot| -> Vec<String> {
        let mut labels: Vec<String> = snapshot.catalog.skills.iter().map(|skill| skill.label.clone()).collect();
        labels.sort();
        labels
    };
    assert_eq!(labels(&bot_a), vec!["Global", "Private bot:a"]);
    assert_eq!(labels(&bot_b), vec!["Global", "Private bot:b"]);
    assert_eq!(labels(&create_bot), vec!["Global"]);
    let bot_a_json = serde_json::to_string(&bot_a.catalog).unwrap();
    assert!(!bot_a_json.contains("bot:b"));
    assert!(!bot_a_json.contains("Secret instructions"));
    let b_private_id = bot_b.catalog.skills.iter().find(|skill| skill.label == "Private bot:b").unwrap().id.clone();
    let provider = bot_a.catalog.providers[0].clone();
    let home = bot_a.catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::BotHome).unwrap().clone();
    let selection = BotCustomSelection {
        provider_id: provider.id.clone(),
        model_id: provider.models[0].id.clone(),
        file_scope_ids: vec![home.id.clone()],
        shell_enabled: false,
        connection_ids: Vec::new(),
        skill_ids: vec![b_private_id],
        other_capability_ids: Vec::new(),
    };
    let error = service
        .bind_custom(&BindCustomInput {
            audience_id: "device_a",
            selection: &selection,
            catalog_revision: &bot_a.catalog.revision,
            retained_bindings: None,
            signal: None,
            bot_id: Some("bot:a"),
            snapshot: None,
        })
        .unwrap_err();
    assert!(error.to_string().contains("unavailable skill"), "{error}");
    let restarted = create_service();
    let restarted_input = {
        let mut input = CatalogSnapshotInput::new("device_a");
        input.bot_id = Some("bot:a");
        input
    };
    let restarted_a = restarted.snapshot(&restarted_input).unwrap();
    let pairs =
        |snapshot: &aiden_bots::capability::catalog_core::BotCapabilityCatalogSnapshot| -> Vec<(String, String)> {
            snapshot.catalog.skills.iter().map(|skill| (skill.id.clone(), skill.label.clone())).collect()
        };
    assert_eq!(pairs(&restarted_a), pairs(&bot_a));
}

/// ts: shipping Bot inventory is wired to canonical Pi providers and model drift fences
#[test]
fn shipping_bot_inventory_is_wired_to_canonical_pi_providers_and_model_drift_fences() {
    // Behavioral equivalent of the TS source-wiring contract: configured chat providers are
    // projected, agent-backed harnesses are excluded, and a moved inventory revision fences leases.
    let providers = vec![
        serde_json::from_value::<ProviderConfig>(json!({
            "id": "antigravity", "kind": "openai", "label": "Antigravity", "baseUrl": "",
            "models": ["gemini"], "needsKey": true, "hasKey": true, "isBuiltin": true
        }))
        .unwrap(),
        serde_json::from_value::<ProviderConfig>(json!({
            "id": "openai", "kind": "openai", "label": "OpenAI", "baseUrl": "https://api.invalid/v1",
            "models": ["gpt"], "needsKey": true, "hasKey": true, "isBuiltin": true
        }))
        .unwrap(),
    ];
    let deps = BotCapabilityInventoryPortDeps {
        list_providers: Some(Arc::new(move || Ok(providers.clone()))),
        provider_credential_signature: Some(Arc::new(|_, _| Ok(Some(HASH.to_owned())))),
        incarnations: Some(Arc::new(StoreTestIncarnations)),
        get_settings: Some(Arc::new(|| Ok(AppSettings::default()))),
        web_search_availability: Some(Arc::new(|| Ok(false))),
        subagents_available: Some(Arc::new(|| false)),
        list_mcp_servers: Some(Arc::new(|| Ok(Vec::new()))),
        inspect_mcp_scopes: Some(Arc::new(|_| Ok(Vec::new()))),
        list_skills: Some(Arc::new(|_| Ok(Vec::new()))),
        list_approved_locations: Some(Arc::new(|| Ok(Vec::new()))),
        ..BotCapabilityInventoryPortDeps::default()
    };
    let ports = create_bot_capability_inventory_ports(deps);
    let listed = ports.list_providers(&BotAbortSignal::new(), &[]).unwrap();
    assert_eq!(
        listed.as_array().unwrap().iter().map(|row| row["sourceId"].as_str().unwrap()).collect::<Vec<_>>(),
        vec!["openai"]
    );
    let inventory = BotRuntimeInventoryLeaseRegistry::new();
    let lease = inventory.acquire();
    lease.assert_current().unwrap();
    inventory.invalidate(BotRuntimeInventoryMutation::ProviderConfiguration);
    assert!(lease.assert_current().is_err());
}

pub struct StoreTestIncarnations;

impl aiden_bots::capability::incarnation_store::BotCapabilityIncarnationStore for StoreTestIncarnations {
    fn reconcile_namespace(
        &self,
        _namespace: aiden_bots::capability::store_core::BotCapabilityIncarnationNamespace,
        resources: &[aiden_bots::capability::store_core::BotCapabilityIncarnationInput],
        _partition: Option<&str>,
    ) -> CapResult<Vec<aiden_bots::capability::store_core::BotCapabilityIncarnation>> {
        Ok(resources
            .iter()
            .map(|resource| aiden_bots::capability::store_core::BotCapabilityIncarnation {
                source_id: resource.source_id.clone(),
                resource_incarnation: "a".repeat(43),
                credential_incarnation: "b".repeat(43),
            })
            .collect())
    }
}

/// ts: global Skills pause preserves real incarnations and exact saved Bot grants across catalog reads, edits, and restart
#[test]
fn global_skills_pause_preserves_real_incarnations_and_exact_saved_bot_grants_across_catalog_reads_edits_and_restart() {
    let root = TempDir::new().unwrap();
    let counter = Arc::new(AtomicU64::new(0));
    let credential = Arc::new(Mutex::new(digest("credential")));
    let shared = SharedSkillState {
        skills_enabled: Arc::new(Mutex::new(true)),
        instruction: Arc::new(Mutex::new("Private unchanged instructions".to_owned())),
        discoveries: Arc::new(AtomicUsize::new(0)),
    };
    let create_services = || {
        let services = production_services(&root, &counter, Arc::clone(&credential), None, Some(&shared));
        let store = services.store;
        let catalog = services.catalog;
        (store, catalog)
    };
    let (store, catalog) = create_services();
    let audience_id = "device_a";
    let bot_id = "bot:paused";
    store
        .acknowledge_notice(
            audience_id,
            &json!({
                "version": BOT_FULL_ACCESS_NOTICE_VERSION,
                "decision": "customize_first",
                "confirmedForeground": true,
            }),
            None,
            false,
        )
        .unwrap();
    let mut snapshot_input = CatalogSnapshotInput::new(audience_id);
    snapshot_input.bot_id = Some(bot_id);
    let enabled = catalog.snapshot(&snapshot_input).unwrap();
    let provider = enabled.catalog.providers[0].clone();
    let home =
        enabled.catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::BotHome).unwrap().clone();
    let custom = BotCustomSelection {
        provider_id: provider.id.clone(),
        model_id: provider.models[0].id.clone(),
        file_scope_ids: vec![home.id.clone()],
        shell_enabled: false,
        connection_ids: Vec::new(),
        skill_ids: enabled.catalog.skills.iter().map(|skill| skill.id.clone()).collect(),
        other_capability_ids: Vec::new(),
    };
    let saved = catalog
        .bind_custom(&BindCustomInput {
            audience_id,
            selection: &custom,
            catalog_revision: &enabled.catalog.revision,
            retained_bindings: None,
            signal: None,
            bot_id: Some(bot_id),
            snapshot: Some(&enabled),
        })
        .unwrap();
    let policy = store
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id,
            catalog: &enabled.catalog,
            access: &json!({
                "accessMode": "custom",
                "custom": custom,
                "catalogRevision": enabled.catalog.revision,
            }),
            binding: Some(&saved),
            model_binding: None,
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap();
    let chat = store
        .create_chat_policy(&StoreCreateChatPolicyInput {
            chat_id: "chat:paused",
            bot_id,
            expected_bot_policy_revision: &policy.revision,
            catalog: &enabled.catalog,
            custom: None,
            assert_current: None,
        })
        .unwrap();
    let discovery_count = shared.discoveries.load(Ordering::SeqCst);
    *shared.skills_enabled.lock().unwrap() = false;
    let mut paused_input = CatalogSnapshotInput::new(audience_id);
    paused_input.bot_id = Some(bot_id);
    paused_input.retained_bindings = Some(std::slice::from_ref(&saved));
    let paused = catalog.snapshot(&paused_input).unwrap();
    assert_eq!(paused.catalog.skills_enabled, Some(false));
    assert!(paused.catalog.skills.iter().all(|skill| !skill.available));
    assert_eq!(shared.discoveries.load(Ordering::SeqCst), discovery_count);
    let plain = catalog.snapshot(&CatalogSnapshotInput::new(audience_id)).unwrap();
    assert!(plain.catalog.skills.is_empty());
    store
        .assert_authority_bindings_current(&aiden_bots::capability::store_core::AssertAuthorityBindingsCurrentInput {
            bot_id,
            chat_id: Some(&chat.chat_id),
            snapshot: &paused,
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    let admitted = store
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id,
            bot_id,
            chat_id: Some(&chat.chat_id),
            snapshot: Some(&paused),
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    admitted.lease.release();
    let mut edited = custom.clone();
    edited.shell_enabled = true;
    let retained = catalog
        .bind_custom(&BindCustomInput {
            audience_id,
            selection: &edited,
            catalog_revision: &paused.catalog.revision,
            retained_bindings: Some(std::slice::from_ref(&saved)),
            signal: None,
            bot_id: Some(bot_id),
            snapshot: Some(&paused),
        })
        .unwrap();
    assert_eq!(retained.skills, saved.skills);
    let updated = store
        .update_bot_policy(&StoreUpdateBotPolicyInput {
            bot_id,
            expected_revision: &policy.revision,
            catalog: &paused.catalog,
            access: &json!({
                "accessMode": "custom",
                "custom": edited,
                "catalogRevision": paused.catalog.revision,
            }),
            binding: Some(&retained),
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
            assert_current: None,
        })
        .unwrap();
    store
        .update_chat_policy(&StoreUpdateChatPolicyInput {
            chat_id: &chat.chat_id,
            expected_revision: &chat.revision,
            catalog: &paused.catalog,
            access: &json!({
                "mode": "custom",
                "custom": custom,
                "expectedBotPolicyRevision": updated.revision,
                "catalogRevision": paused.catalog.revision,
            }),
            assert_current: None,
        })
        .unwrap();
    let error = catalog
        .bind_custom(&BindCustomInput {
            audience_id,
            selection: &edited,
            catalog_revision: &paused.catalog.revision,
            retained_bindings: None,
            signal: None,
            bot_id: Some(bot_id),
            snapshot: Some(&paused),
        })
        .expect_err("admission must fail");
    assert!(error.to_string().contains("disabled"), "{error}");
    let mut unknown_skill = edited.clone();
    unknown_skill.skill_ids.push("skill:unknown".to_owned());
    let error = catalog
        .bind_custom(&BindCustomInput {
            audience_id,
            selection: &unknown_skill,
            catalog_revision: &paused.catalog.revision,
            retained_bindings: Some(std::slice::from_ref(&saved)),
            signal: None,
            bot_id: Some(bot_id),
            snapshot: Some(&paused),
        })
        .unwrap_err();
    assert!(error.to_string().contains("disabled"), "{error}");

    let (store, catalog) = create_services();
    *shared.skills_enabled.lock().unwrap() = true;
    let mut resumed_input = CatalogSnapshotInput::new(audience_id);
    resumed_input.bot_id = Some(bot_id);
    resumed_input.retained_bindings = Some(std::slice::from_ref(&retained));
    let resumed = catalog.snapshot(&resumed_input).unwrap();
    assert_eq!(resumed.resources.skills, enabled.resources.skills);
    let resumed_admission = store
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id,
            bot_id,
            chat_id: Some(&chat.chat_id),
            snapshot: Some(&resumed),
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    resumed_admission.lease.release();
    *shared.skills_enabled.lock().unwrap() = false;
    let mut paused_input = CatalogSnapshotInput::new(audience_id);
    paused_input.bot_id = Some(bot_id);
    paused_input.retained_bindings = Some(std::slice::from_ref(&retained));
    catalog.snapshot(&paused_input).unwrap();
    *shared.instruction.lock().unwrap() = "Changed while paused".to_owned();
    *shared.skills_enabled.lock().unwrap() = true;
    let changed = catalog.snapshot(&paused_input).unwrap();
    let error = match store.admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
        audience_id,
        bot_id,
        chat_id: Some(&chat.chat_id),
        snapshot: Some(&changed),
        skills_enabled: None,
        routine_model_grant: None,
    }) {
        Err(error) => error,
        Ok(_) => panic!("admission must fail"),
    };
    let message = error.to_string().to_lowercase();
    assert!(message.contains("changed") || message.contains("current") || message.contains("capabilit"), "{error}");
}

/// Rust-only: provider credential signatures equal Electron's, with and without a declared `needsKey`
#[test]
fn provider_credential_signatures_equal_electrons() {
    let custom = Arc::new(Mutex::new(Some(json!({ "source": "keyless", "value": null }))));
    let sign =
        create_bot_provider_credential_signature_core(Arc::new(CredentialDeps { stored: Arc::default(), custom }));
    let provider = |needs_key: Option<bool>| -> ProviderConfig {
        let mut value = json!({
            "id": "custom:a", "kind": "openai", "label": "A", "baseUrl": "https://a.invalid/v1", "models": ["m"]
        });
        if let Some(needs_key) = needs_key {
            value["needsKey"] = json!(needs_key);
        }
        serde_json::from_value(value).unwrap()
    };
    let signed = |needs_key| sign(&provider(needs_key), &[7; 32], &BotAbortSignal::new()).unwrap().unwrap();
    assert_eq!(signed(None), "ee4be450d61d6b7c9aeb4e03203c1227db709f6ca9104e8d012c140ad51db1aa");
    assert_eq!(signed(Some(true)), "cdadf0fb08fa02552da92a59ddda62d095cbd524915e36667ae1819420514f5f");
}
