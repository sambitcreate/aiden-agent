//! port-of: main/services/bot-capability-bindings.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::capability::bindings::{
    BindBotCustomSelectionInput, BoundBotCustomSelection, assert_bound_bot_custom_selection_current,
    assert_bound_bot_custom_selection_opaque_ids, bind_bot_custom_selection, bot_custom_selection_drift,
    bot_provider_model_drift, bound_bot_custom_selection_fingerprint, create_bot_capability_opaque_id_mint,
    mint_legacy_bot_capability_opaque_id, parse_bound_bot_custom_selection, parse_bound_bot_provider_model,
    reconcile_bound_bot_custom_selection, with_bot_capability_tombstones,
};
use aiden_bots::capability::catalog_core::{
    BotCapabilityCatalogSnapshot, OpaqueNamespace, build_bot_capability_catalog_snapshot_from_value,
};
use aiden_bots::capability::catalog_main::{
    AssertCurrentInput, AssertCurrentMode, BindCustomInput, BotCapabilityCatalogMainService, BotCatalogMainHooks,
    BotRetainedProvider, BotRuntimeSnapshotReuse, CapabilityInventoryPorts, CatalogSnapshotInput,
    ReconcileCatalogInput, RuntimeSnapshotInput,
};
use aiden_bots::capability::connection_identity::COMPOSIO_SERVICE_ACCESS_IDENTITY;
use aiden_bots::capability::shared::{
    BotCustomSelection, BotNoticeDecision, BotNoticeStatus, SelectionValidationOptions,
    validate_selection_against_catalog,
};

use crate::capability_support::{digest, is_sha256_hex};

const KEY: [u8; 32] = [19u8; 32];

fn notice() -> BotNoticeStatus {
    BotNoticeStatus::Pending
}

fn inventory() -> Value {
    json!({
        "providers": [{
            "sourceId": "private-provider-id",
            "label": "Provider",
            "available": true,
            "connectionFingerprint": digest("provider-connection"),
            "models": [{
                "sourceId": "private-model-id",
                "label": "Model",
                "available": true,
                "modelFingerprint": digest("model")
            }]
        }],
        "fileScopes": [
            { "sourceId": "private-full-mac", "label": "Full Mac", "available": true, "kind": "full_mac", "scopeFingerprint": digest("full-mac") },
            { "sourceId": "private-bot-home", "label": "Bot folder", "available": true, "kind": "bot_home", "scopeFingerprint": digest("bot-home") },
            { "sourceId": "private-approved-root", "label": "Documents", "available": true, "kind": "approved_location", "scopeFingerprint": digest("approved-root") }
        ],
        "shell": { "available": true, "shellFingerprint": digest("shell") },
        "connections": [{
            "sourceId": "private-connection-id",
            "label": "Calendar",
            "available": true,
            "connectionFingerprint": digest("connection-and-credential"),
            "tools": [{
                "name": "calendar_events",
                "inputSchemaFingerprint": digest("input-schema"),
                "outputSchemaFingerprint": digest("output-schema"),
                "effect": "mutating",
                "effectFingerprint": digest("unknown-means-mutating")
            }]
        }],
        "skills": [{
            "sourceId": "private-skill-id",
            "label": "Research",
            "available": true,
            "identityFingerprint": digest("skill-identity"),
            "contentFingerprint": digest("skill-content")
        }],
        "otherCapabilities": [{
            "kind": "web",
            "label": "Web",
            "available": true,
            "capabilityFingerprint": digest("web")
        }]
    })
}

fn snapshot_with(value: &Value, selection_key: &[u8]) -> BotCapabilityCatalogSnapshot {
    let mint = create_bot_capability_opaque_id_mint(selection_key).unwrap();
    build_bot_capability_catalog_snapshot_from_value(value, notice(), &mint).unwrap()
}

fn snapshot() -> BotCapabilityCatalogSnapshot {
    snapshot_with(&inventory(), &KEY)
}

fn full_selection(current: &BotCapabilityCatalogSnapshot) -> BotCustomSelection {
    let provider = &current.catalog.providers[0];
    let home = current
        .catalog
        .file_scopes
        .iter()
        .find(|scope| scope.kind == aiden_bots::capability::shared::BotFileScopeKind::BotHome)
        .unwrap();
    let approved = current
        .catalog
        .file_scopes
        .iter()
        .find(|scope| scope.kind == aiden_bots::capability::shared::BotFileScopeKind::ApprovedLocation)
        .unwrap();
    BotCustomSelection {
        provider_id: provider.id.clone(),
        model_id: provider.models[0].id.clone(),
        file_scope_ids: vec![approved.id.clone(), home.id.clone()],
        shell_enabled: true,
        connection_ids: vec![current.catalog.connections[0].id.clone()],
        skill_ids: vec![current.catalog.skills[0].id.clone()],
        other_capability_ids: vec![current.catalog.other_capabilities[0].id.clone()],
    }
}

fn binding_for(current: &BotCapabilityCatalogSnapshot) -> BoundBotCustomSelection {
    let selection = serde_json::to_value(full_selection(current)).unwrap();
    bind_bot_custom_selection(&BindBotCustomSelectionInput {
        selection: &selection,
        catalog_revision: &current.catalog.revision,
        snapshot: current,
        retained_binding: None,
    })
    .unwrap()
}

fn composio_inventory(service: bool) -> Value {
    let mut value = inventory();
    value["connections"][0]["sourceId"] = json!("preset-composio");
    value["connections"][0]["label"] = json!("Composio");
    value["connections"][0]["tools"][0]["name"] = json!(if service { "composio" } else { "COMPOSIO_SEARCH_TOOLS" });
    if service {
        value["connections"][0]["accessIdentity"] = json!(COMPOSIO_SERVICE_ACCESS_IDENTITY);
    }
    value
}

fn with_legacy_connection_id(bound: &BoundBotCustomSelection) -> BoundBotCustomSelection {
    let mut value = serde_json::to_value(bound).unwrap();
    let legacy_id = mint_legacy_bot_capability_opaque_id(
        &KEY,
        OpaqueNamespace::Connection,
        value["connections"][0]["sourceId"].as_str().unwrap(),
        value["connections"][0]["exactFingerprint"].as_str().unwrap(),
    )
    .unwrap();
    value["connections"][0]["option"]["id"] = json!(legacy_id);
    value["selection"]["connectionIds"] = json!([legacy_id]);
    parse_bound_bot_custom_selection(&value).unwrap()
}

struct StatefulPorts {
    inventory: Arc<Mutex<Value>>,
    key_loads: Arc<AtomicUsize>,
    notice_loads: Arc<Mutex<Vec<String>>>,
    provider_reads: Arc<AtomicUsize>,
    fail_providers: Arc<AtomicBool>,
    skills_enabled: Arc<Mutex<bool>>,
}

impl StatefulPorts {
    fn new(inventory: Value) -> Self {
        Self {
            inventory: Arc::new(Mutex::new(inventory)),
            key_loads: Arc::new(AtomicUsize::new(0)),
            notice_loads: Arc::new(Mutex::new(Vec::new())),
            provider_reads: Arc::new(AtomicUsize::new(0)),
            fail_providers: Arc::new(AtomicBool::new(false)),
            skills_enabled: Arc::new(Mutex::new(true)),
        }
    }
}

impl CapabilityInventoryPorts for StatefulPorts {
    fn load_opaque_selection_key(&self) -> aiden_bots::capability::shared::CapResult<Vec<u8>> {
        self.key_loads.fetch_add(1, Ordering::SeqCst);
        Ok(KEY.to_vec())
    }

    fn load_notice_status(&self, audience_id: &str) -> aiden_bots::capability::shared::CapResult<BotNoticeStatus> {
        self.notice_loads.lock().unwrap().push(audience_id.to_owned());
        if audience_id == "device_b" {
            Ok(BotNoticeStatus::Acknowledged {
                accepted_at: "2026-08-23T15:00:00.000Z".to_owned(),
                accepted_decision: BotNoticeDecision::ContinueFull,
            })
        } else {
            Ok(BotNoticeStatus::Pending)
        }
    }

    fn list_providers(
        &self,
        _signal: &BotAbortSignal,
        _retained: &[BotRetainedProvider],
    ) -> aiden_bots::capability::shared::CapResult<Value> {
        self.provider_reads.fetch_add(1, Ordering::SeqCst);
        if self.fail_providers.load(Ordering::SeqCst) {
            return Err(aiden_bots::capability::shared::CapabilityError::Message(
                "provider list unavailable".to_owned(),
            ));
        }
        Ok(self.inventory.lock().unwrap()["providers"].clone())
    }

    fn inspect_mac_files(&self, _signal: &BotAbortSignal) -> aiden_bots::capability::shared::CapResult<Value> {
        let inventory = self.inventory.lock().unwrap().clone();
        let scopes = inventory["fileScopes"].as_array().unwrap();
        let full = scopes.iter().find(|scope| scope["kind"] == "full_mac").unwrap();
        let home = scopes.iter().find(|scope| scope["kind"] == "bot_home").unwrap();
        let approved: Vec<Value> = scopes
            .iter()
            .filter(|scope| scope["kind"] == "approved_location")
            .map(|scope| {
                let mut map = serde_json::Map::new();
                map.insert("sourceId".to_owned(), scope["sourceId"].clone());
                map.insert("label".to_owned(), scope["label"].clone());
                if let Some(description) = scope.get("description") {
                    map.insert("description".to_owned(), description.clone());
                }
                map.insert("available".to_owned(), scope["available"].clone());
                map.insert("scopeFingerprint".to_owned(), scope["scopeFingerprint"].clone());
                Value::Object(map)
            })
            .collect();
        Ok(json!({
            "fullMac": { "available": full["available"], "scopeFingerprint": full["scopeFingerprint"] },
            "botHome": { "available": home["available"], "scopeFingerprint": home["scopeFingerprint"] },
            "approvedLocations": approved,
        }))
    }

    fn inspect_shell(&self, _signal: &BotAbortSignal) -> aiden_bots::capability::shared::CapResult<Value> {
        Ok(self.inventory.lock().unwrap()["shell"].clone())
    }

    fn inspect_connections(&self, _signal: &BotAbortSignal) -> aiden_bots::capability::shared::CapResult<Value> {
        Ok(self.inventory.lock().unwrap()["connections"].clone())
    }

    fn skills_enabled(&self) -> aiden_bots::capability::shared::CapResult<bool> {
        Ok(*self.skills_enabled.lock().unwrap())
    }

    fn inspect_skills(
        &self,
        _signal: &BotAbortSignal,
        _target_bot_id: Option<&str>,
    ) -> aiden_bots::capability::shared::CapResult<Value> {
        if !*self.skills_enabled.lock().unwrap() {
            return Ok(Value::Array(Vec::new()));
        }
        Ok(self.inventory.lock().unwrap()["skills"].clone())
    }

    fn inspect_other_capabilities(&self, _signal: &BotAbortSignal) -> aiden_bots::capability::shared::CapResult<Value> {
        Ok(self.inventory.lock().unwrap()["otherCapabilities"].clone())
    }
}

/// ts: opaque ids stay stable across fingerprint churn and do not reveal source identity
#[test]
fn opaque_ids_stay_stable_across_fingerprint_churn_and_do_not_reveal_source_identity() {
    let mint = create_bot_capability_opaque_id_mint(&KEY).unwrap();
    use aiden_bots::capability::catalog_core::BotCapabilityOpaqueIdMint as _;
    let first = mint.mint(OpaqueNamespace::Skill, "private-skill-id", &digest("facts"));
    let restarted = create_bot_capability_opaque_id_mint(&KEY).unwrap().mint(
        OpaqueNamespace::Skill,
        "private-skill-id",
        &digest("facts"),
    );
    let changed_key = create_bot_capability_opaque_id_mint(&[20u8; 32]).unwrap().mint(
        OpaqueNamespace::Skill,
        "private-skill-id",
        &digest("facts"),
    );
    let changed_facts = mint.mint(OpaqueNamespace::Skill, "private-skill-id", &digest("changed-facts"));
    let other_source = mint.mint(OpaqueNamespace::Skill, "other-private-skill-id", &digest("facts"));
    let legacy =
        mint_legacy_bot_capability_opaque_id(&KEY, OpaqueNamespace::Skill, "private-skill-id", &digest("facts"))
            .unwrap();
    assert_eq!(restarted, first);
    assert_ne!(changed_key, first);
    assert_eq!(changed_facts, first);
    assert_ne!(other_source, first);
    assert_ne!(legacy, first);
    assert!(!first.contains("private-skill-id"));
    assert!(first.starts_with("bc_skill_"));
    assert!(first["bc_skill_".len()..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    let error = create_bot_capability_opaque_id_mint(&[0u8; 31]).unwrap_err();
    assert!(error.to_string().contains("32-byte key"), "{error}");
}

/// ts: Custom selection binds exact provider, file, shell, MCP tool, skill, and other facts
#[test]
fn custom_selection_binds_exact_provider_file_shell_mcp_tool_skill_and_other_facts() {
    let current = snapshot();
    let bound = binding_for(&current);
    assert_eq!(bound.version, 1);
    let mut sorted = bound.selection.file_scope_ids.clone();
    sorted.sort();
    assert_eq!(bound.selection.file_scope_ids, sorted);
    assert_eq!(bound.provider.source_provider_id, "private-provider-id");
    assert_eq!(bound.provider.source_model_id, "private-model-id");
    assert_eq!(bound.connections[0].tools[0].name, "calendar_events");
    assert_eq!(bound.connections[0].tools[0].effect, "mutating");
    assert_eq!(bound.skills[0].source_id, "private-skill-id");
    assert!(bound.shell.is_some());
    assert!(is_sha256_hex(&bound_bot_custom_selection_fingerprint(&bound).unwrap()));
    assert_eq!(bot_custom_selection_drift(&bound, &current, None).unwrap(), vec![]);
    assert_bound_bot_custom_selection_current(&bound, &current, None).unwrap();
}

/// ts: a closed global Skills gate suppresses only skill drift validation
#[test]
fn a_closed_global_skills_gate_suppresses_only_skill_drift_validation() {
    let current = snapshot();
    let bound = binding_for(&current);
    let mut without_skills = inventory();
    without_skills["skills"] = json!([]);
    let disabled =
        with_bot_capability_tombstones(&snapshot_with(&without_skills, &KEY), std::slice::from_ref(&bound)).unwrap();
    assert!(assert_bound_bot_custom_selection_current(&bound, &disabled, None).is_err());
    assert_bound_bot_custom_selection_current(&bound, &disabled, Some(false)).unwrap();
    assert_eq!(bot_custom_selection_drift(&bound, &disabled, Some(false)).unwrap(), vec![]);
}

/// ts: file choices enforce Full Mac exclusivity and approved-location Bot folder pairing
#[test]
fn file_choices_enforce_full_mac_exclusivity_and_approved_location_bot_folder_pairing() {
    let current = snapshot();
    let selection = full_selection(&current);
    let full_mac = current
        .catalog
        .file_scopes
        .iter()
        .find(|scope| scope.kind == aiden_bots::capability::shared::BotFileScopeKind::FullMac)
        .unwrap();
    let bot_home = current
        .catalog
        .file_scopes
        .iter()
        .find(|scope| scope.kind == aiden_bots::capability::shared::BotFileScopeKind::BotHome)
        .unwrap();
    let approved = current
        .catalog
        .file_scopes
        .iter()
        .find(|scope| scope.kind == aiden_bots::capability::shared::BotFileScopeKind::ApprovedLocation)
        .unwrap();
    let bind = |file_scopes: Vec<String>| -> Result<BoundBotCustomSelection, String> {
        let mut candidate = selection.clone();
        candidate.file_scope_ids = file_scopes;
        let value = serde_json::to_value(&candidate).unwrap();
        bind_bot_custom_selection(&BindBotCustomSelectionInput {
            selection: &value,
            catalog_revision: &current.catalog.revision,
            snapshot: &current,
            retained_binding: None,
        })
        .map_err(|e| e.to_string())
    };
    let error = bind(vec![full_mac.id.clone(), bot_home.id.clone()]).unwrap_err();
    assert!(error.contains("Full Mac, Bot folder") || error.contains("Full computer, Bot folder"), "{error}");
    let error = bind(vec![approved.id.clone()]).unwrap_err();
    assert!(error.contains("Full Mac, Bot folder") || error.contains("Full computer, Bot folder"), "{error}");
    bind(vec![]).unwrap();
    bind(vec![full_mac.id.clone()]).unwrap();
}

/// ts: MCP schema/effect drift keeps the public id and fail-closes the stored grant
#[test]
fn mcp_schema_effect_drift_keeps_the_public_id_and_fail_closes_the_stored_grant() {
    let current = snapshot();
    let bound = binding_for(&current);
    let mut changed_inventory = inventory();
    changed_inventory["connections"][0]["tools"][0]["inputSchemaFingerprint"] = json!(digest("changed-input-schema"));
    let changed = snapshot_with(&changed_inventory, &KEY);
    assert_eq!(changed.catalog.connections[0].id, current.catalog.connections[0].id);
    let result = reconcile_bound_bot_custom_selection(&bound, &changed).unwrap();
    assert_eq!(result.state, "drifted");
    assert_eq!(result.issues.len(), 1);
    assert_eq!(result.issues[0].group.as_str(), "connection");
    assert_eq!(result.issues[0].selection_id.as_deref(), Some(bound.selection.connection_ids[0].as_str()));
    assert_eq!(result.issues[0].reason, "changed_or_removed");
    let option =
        result.catalog_snapshot.catalog.connections.iter().find(|o| o.id == bound.selection.connection_ids[0]).unwrap();
    assert!(option.available);
    let selection_value = serde_json::to_value(&bound.selection).unwrap();
    bind_bot_custom_selection(&BindBotCustomSelectionInput {
        selection: &selection_value,
        catalog_revision: &changed.catalog.revision,
        snapshot: &changed,
        retained_binding: None,
    })
    .unwrap();
    validate_selection_against_catalog(
        &bound.selection,
        &result.catalog_snapshot.catalog,
        &SelectionValidationOptions::default(),
    )
    .unwrap();
    assert!(assert_bound_bot_custom_selection_current(&bound, &changed, None).is_err());
    let public_json = serde_json::to_string(&result.catalog_snapshot.catalog).unwrap();
    assert!(!public_json.contains("private-connection-id"));
    assert!(!public_json.contains("calendar_events"));
    assert!(!public_json.contains("Fingerprint"));
}

/// ts: Composio raw access stays an unavailable old choice until explicitly replaced by its service
#[test]
fn composio_raw_access_stays_an_unavailable_old_choice_until_explicitly_replaced_by_its_service() {
    let (handles, service) = make_service(composio_inventory(false), BotCatalogMainHooks::new());
    let before = service.snapshot(&CatalogSnapshotInput::new("device_a")).unwrap();
    let old = service
        .bind_custom(&BindCustomInput {
            audience_id: "device_a",
            selection: &full_selection(&before),
            catalog_revision: &before.catalog.revision,
            retained_bindings: None,
            signal: None,
            bot_id: None,
            snapshot: None,
        })
        .unwrap();
    *handles.inventory.lock().unwrap() = composio_inventory(true);
    let result = service
        .reconcile(
            &old,
            &ReconcileCatalogInput { audience_id: "device_a", bot_id: "bot:one", signal: None, snapshot: None },
        )
        .unwrap();
    assert_eq!(result.state, "drifted");
    let old_row = result
        .catalog_snapshot
        .catalog
        .connections
        .iter()
        .find(|row| row.id == old.selection.connection_ids[0])
        .unwrap();
    let new_row = result.catalog_snapshot.catalog.connections.iter().find(|row| row.available).unwrap();
    assert_eq!(result.catalog_snapshot.catalog.connections.len(), 2);
    assert_eq!(old_row.id, old.connections[0].option.id);
    assert_eq!(old_row.label, "Previous Composio access");
    assert!(!old_row.available);
    assert_ne!(new_row.id, old_row.id);
    assert_eq!(new_row.label, "Composio");
    let mut unrelated = old.selection.clone();
    unrelated.shell_enabled = false;
    let error = service
        .bind_custom(&BindCustomInput {
            audience_id: "device_a",
            selection: &unrelated,
            catalog_revision: &result.catalog_snapshot.catalog.revision,
            retained_bindings: Some(std::slice::from_ref(&old)),
            signal: None,
            bot_id: None,
            snapshot: None,
        })
        .unwrap_err();
    assert!(error.to_string().contains("unavailable"), "{error}");
    let mut explicit_selection = unrelated.clone();
    explicit_selection.connection_ids = vec![new_row.id.clone()];
    let explicit = service
        .bind_custom(&BindCustomInput {
            audience_id: "device_a",
            selection: &explicit_selection,
            catalog_revision: &result.catalog_snapshot.catalog.revision,
            retained_bindings: Some(std::slice::from_ref(&old)),
            signal: None,
            bot_id: None,
            snapshot: None,
        })
        .unwrap();
    assert_eq!(explicit.connections[0].access_identity.as_deref(), Some(COMPOSIO_SERVICE_ACCESS_IDENTITY));
    assert_eq!(explicit.connections[0].source_id, "preset-composio");
    assert_eq!(explicit.connections[0].tools[0].name, "composio");
    let parsed = parse_bound_bot_custom_selection(&serde_json::to_value(&explicit).unwrap()).unwrap();
    assert_bound_bot_custom_selection_opaque_ids(&parsed, &create_bot_capability_opaque_id_mint(&KEY).unwrap())
        .unwrap();
    service
        .assert_current(
            &explicit,
            &AssertCurrentInput { mode: AssertCurrentMode::Runtime { bot_id: "bot:one" }, signal: None },
        )
        .unwrap();
    assert!(!serde_json::to_string(&result.catalog_snapshot.catalog).unwrap().contains("accessIdentity"));
}

/// ts: Composio migration preserves distinct legacy ids and rejects collisions without consuming the service row
#[test]
fn composio_migration_preserves_distinct_legacy_ids_and_rejects_collisions_without_consuming_the_service_row() {
    let old = binding_for(&snapshot_with(&composio_inventory(false), &KEY));
    let legacy = with_legacy_connection_id(&old);
    assert_bound_bot_custom_selection_opaque_ids(&legacy, &create_bot_capability_opaque_id_mint(&KEY).unwrap())
        .unwrap();
    let current = snapshot_with(&composio_inventory(true), &KEY);
    let allowed = binding_for(&current);
    for retained in
        [vec![old.clone(), legacy.clone(), allowed.clone()], vec![allowed.clone(), legacy.clone(), old.clone()]]
    {
        let migrated = with_bot_capability_tombstones(&current, &retained).unwrap();
        let rows = &migrated.catalog.connections;
        assert_eq!(rows.len(), 3);
        let available: Vec<String> = rows.iter().filter(|row| row.available).map(|row| row.id.clone()).collect();
        assert_eq!(available, vec![allowed.selection.connection_ids[0].clone()]);
        let unavailable: std::collections::BTreeSet<String> =
            rows.iter().filter(|row| !row.available).map(|row| row.id.clone()).collect();
        let expected: std::collections::BTreeSet<String> =
            [old.selection.connection_ids[0].clone(), legacy.selection.connection_ids[0].clone()].into_iter().collect();
        assert_eq!(unavailable, expected);
        let again = with_bot_capability_tombstones(&migrated, &retained).unwrap();
        assert_eq!(serde_json::to_value(&again.catalog).unwrap(), serde_json::to_value(&migrated.catalog).unwrap());
    }
    let mut collision_value = serde_json::to_value(&old).unwrap();
    collision_value["connections"][0]["option"]["id"] = json!(allowed.selection.connection_ids[0]);
    collision_value["selection"]["connectionIds"] = json!([allowed.selection.connection_ids[0]]);
    let collision = parse_bound_bot_custom_selection(&collision_value).unwrap();
    let error = with_bot_capability_tombstones(&current, &[collision]).unwrap_err();
    assert!(error.to_string().contains("collision"), "{error}");
    assert!(current.catalog.connections[0].available);
}

/// ts: ordinary MCP retains legacy identity adoption while accepted Composio service grants stay stable
#[test]
fn ordinary_mcp_retains_legacy_identity_adoption_while_accepted_composio_service_grants_stay_stable() {
    let generic = with_legacy_connection_id(&binding_for(&snapshot()));
    let mut changed_inventory = inventory();
    changed_inventory["connections"][0]["tools"][0]["inputSchemaFingerprint"] = json!(digest("updated generic schema"));
    let generic_catalog =
        with_bot_capability_tombstones(&snapshot_with(&changed_inventory, &KEY), std::slice::from_ref(&generic))
            .unwrap();
    assert_eq!(generic_catalog.catalog.connections[0].id, generic.selection.connection_ids[0]);
    assert!(generic_catalog.catalog.connections[0].available);
    let selection_value = serde_json::to_value(&generic.selection).unwrap();
    let rebound = bind_bot_custom_selection(&BindBotCustomSelectionInput {
        selection: &selection_value,
        catalog_revision: &generic_catalog.catalog.revision,
        snapshot: &generic_catalog,
        retained_binding: None,
    })
    .unwrap();
    assert_ne!(rebound.connections[0].exact_fingerprint, generic.connections[0].exact_fingerprint);
    let mut service_inventory = composio_inventory(true);
    let accepted = binding_for(&snapshot_with(&service_inventory, &KEY));
    service_inventory["connections"][0]["label"] = json!("Renamed apps");
    let refreshed = snapshot_with(&service_inventory, &KEY);
    let reconciled = reconcile_bound_bot_custom_selection(&accepted, &refreshed).unwrap();
    assert_eq!(reconciled.state, "ready");
    assert_eq!(reconciled.catalog_snapshot.catalog.connections.len(), 1);
    assert_eq!(reconciled.catalog_snapshot.catalog.connections[0].id, accepted.selection.connection_ids[0]);
    assert_eq!(reconciled.catalog_snapshot.resources.connections[0].tools, accepted.connections[0].tools);
}

/// ts: a raw tool copying the service descriptor cannot acquire its selection or exact grant identity
#[test]
fn a_raw_tool_copying_the_service_descriptor_cannot_acquire_its_selection_or_exact_grant_identity() {
    let mut copied = composio_inventory(true);
    copied["connections"][0].as_object_mut().unwrap().remove("accessIdentity");
    let raw = snapshot_with(&copied, &KEY);
    let service = snapshot_with(&composio_inventory(true), &KEY);
    assert_eq!(raw.resources.connections[0].tools, service.resources.connections[0].tools);
    assert_ne!(raw.catalog.connections[0].id, service.catalog.connections[0].id);
    assert_ne!(raw.resources.connections[0].exact_fingerprint, service.resources.connections[0].exact_fingerprint);
    let retained = binding_for(&raw);
    let reconciled = reconcile_bound_bot_custom_selection(&retained, &service).unwrap();
    assert_eq!(reconciled.state, "drifted");
    let option = reconciled
        .catalog_snapshot
        .catalog
        .connections
        .iter()
        .find(|option| option.id == retained.selection.connection_ids[0])
        .unwrap();
    assert!(!option.available);
    let mut invalid_marker = composio_inventory(true);
    invalid_marker["connections"][0]["sourceId"] = json!("custom-composio");
    let error = build_bot_capability_catalog_snapshot_from_value(
        &invalid_marker,
        notice(),
        &create_bot_capability_opaque_id_mint(&KEY).unwrap(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("host-owned"), "{error}");
}

/// ts: provider recipient and skill-content drift keep public ids and fail closed until re-bind
#[test]
fn provider_recipient_and_skill_content_drift_keep_public_ids_and_fail_closed_until_rebind() {
    let current = snapshot();
    let bound = binding_for(&current);
    let mut changed_inventory = inventory();
    changed_inventory["providers"][0]["connectionFingerprint"] = json!(digest("changed-recipient"));
    changed_inventory["skills"][0]["contentFingerprint"] = json!(digest("changed-skill-content"));
    let changed = snapshot_with(&changed_inventory, &KEY);
    assert_eq!(changed.catalog.providers[0].id, current.catalog.providers[0].id);
    assert_eq!(changed.catalog.skills[0].id, current.catalog.skills[0].id);
    let reconciled = reconcile_bound_bot_custom_selection(&bound, &changed).unwrap();
    assert_eq!(reconciled.state, "drifted");
    let groups: Vec<&str> = reconciled.issues.iter().map(|issue| issue.group.as_str()).collect();
    assert_eq!(groups, vec!["model", "provider", "skill"]);
    assert!(
        reconciled
            .catalog_snapshot
            .catalog
            .providers
            .iter()
            .find(|provider| provider.id == bound.provider.provider_option.id)
            .unwrap()
            .available
    );
    assert!(
        reconciled
            .catalog_snapshot
            .catalog
            .skills
            .iter()
            .find(|skill| skill.id == bound.skills[0].option.id)
            .unwrap()
            .available
    );
    let selection_value = serde_json::to_value(&bound.selection).unwrap();
    bind_bot_custom_selection(&BindBotCustomSelectionInput {
        selection: &selection_value,
        catalog_revision: &changed.catalog.revision,
        snapshot: &changed,
        retained_binding: None,
    })
    .unwrap();
    assert!(assert_bound_bot_custom_selection_current(&bound, &changed, None).is_err());
}

/// ts: temporary unavailability preserves an opaque id but still fails closed
/// Only a path is refused as the name of a model: `/^(?:~\/|\/|[A-Za-z]:[\\/]|file:\/\/)/iu` (bot-capability-bindings.ts:302).
/// OpenRouter's "kt/midm-k-3.0-pro" once stopped every new Bot of a person whose list it led.
#[test]
fn a_model_named_by_a_path_can_be_chosen_and_saved() {
    let stored = |model: &str| {
        let mut value = inventory();
        value["providers"][0]["models"][0]["sourceId"] = json!(model);
        let current = snapshot_with(&value, &KEY);
        let selection = serde_json::to_value(full_selection(&current)).unwrap();
        let bound = bind_bot_custom_selection(&BindBotCustomSelectionInput {
            selection: &selection,
            catalog_revision: &current.catalog.revision,
            snapshot: &current,
            retained_binding: None,
        })
        .unwrap();
        serde_json::to_value(&bound).unwrap()
    };
    for model in ["kt/midm-k-3.0-pro", "ai/model", "a:latest", "C:", "é:/model", "~model", "file:model"] {
        let saved = stored(model);
        assert_eq!(saved["provider"]["sourceModelId"], model);
        let bound = parse_bound_bot_custom_selection(&saved).unwrap_or_else(|error| panic!("{model}: {error:?}"));
        assert_eq!(bound.provider.source_model_id, model);
    }
    for model in ["/models/a", "~/models/a", "C:/models/a", "c:\\models\\a", "file:///models/a", "FILE://models/a"] {
        let mut saved = stored(model);
        // Electron takes a file with a path in it for a damaged one (`bot-capability-bindings.ts:291-304`).
        assert_eq!(saved["provider"]["sourceModelId"], format!("path:{model}"));
        let bound = parse_bound_bot_custom_selection(&saved).unwrap_or_else(|error| panic!("{model}: {error:?}"));
        assert_eq!(bound.provider.source_model_id, model);
        saved["provider"]["sourceModelId"] = json!(model);
        assert!(parse_bound_bot_custom_selection(&saved).is_err(), "{model}");
    }
}

#[test]
fn temporary_unavailability_preserves_an_opaque_id_but_still_fails_closed() {
    let current = snapshot();
    let bound = binding_for(&current);
    let mut unavailable_inventory = inventory();
    unavailable_inventory["connections"][0]["available"] = json!(false);
    let unavailable = snapshot_with(&unavailable_inventory, &KEY);
    assert_eq!(unavailable.catalog.connections[0].id, current.catalog.connections[0].id);
    let issues = bot_custom_selection_drift(&bound, &unavailable, None).unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].group.as_str(), "connection");
    assert_eq!(issues[0].selection_id.as_deref(), Some(bound.selection.connection_ids[0].as_str()));
    assert_eq!(issues[0].reason, "unavailable");
}

/// ts: tampered bindings fail before tombstone projection or validation
#[test]
fn tampered_bindings_fail_before_tombstone_projection_or_validation() {
    let current = snapshot();
    let mut tampered_value = serde_json::to_value(binding_for(&current)).unwrap();
    tampered_value["selection"]["skillIds"] = json!([]);
    let error =
        with_bot_capability_tombstones(&current, &[serde_json::from_value(tampered_value).unwrap()]).unwrap_err();
    assert!(error.to_string().contains("does not match its public selection"), "{error}");

    let mut tampered_fp_value = serde_json::to_value(binding_for(&current)).unwrap();
    tampered_fp_value["skills"][0]["contentFingerprint"] = json!("not-a-digest");
    let tampered_fp: BoundBotCustomSelection = serde_json::from_value(tampered_fp_value).unwrap();
    let error = bot_custom_selection_drift(&tampered_fp, &current, None).unwrap_err();
    assert!(error.to_string().contains("exact SHA-256 digest"), "{error}");

    let selection_value = serde_json::to_value(full_selection(&current)).unwrap();
    let error = bind_bot_custom_selection(&BindBotCustomSelectionInput {
        selection: &selection_value,
        catalog_revision: "stale_catalog_revision",
        snapshot: &current,
        retained_binding: None,
    })
    .unwrap_err();
    assert!(error.to_string().contains("choices changed"), "{error}");
}

/// ts: strict private binding reload preserves identity-stable ids across fingerprint churn
#[test]
fn strict_private_binding_reload_preserves_identity_stable_ids_across_fingerprint_churn() {
    let before_restart = snapshot();
    let persisted = serde_json::to_string(&binding_for(&before_restart)).unwrap();
    assert!(!persisted.contains("/Users/"));
    let after_restart = parse_bound_bot_custom_selection(&serde_json::from_str(&persisted).unwrap()).unwrap();
    assert_eq!(after_restart, binding_for(&before_restart));
    assert_bound_bot_custom_selection_opaque_ids(&after_restart, &create_bot_capability_opaque_id_mint(&KEY).unwrap())
        .unwrap();
    let mut drifted_inventory = inventory();
    drifted_inventory["skills"][0]["contentFingerprint"] = json!(digest("skill-content-after-restart"));
    let after_drift = snapshot_with(&drifted_inventory, &KEY);
    assert_eq!(after_drift.catalog.skills[0].id, after_restart.selection.skill_ids[0]);
    let reconciled = reconcile_bound_bot_custom_selection(&after_restart, &after_drift).unwrap();
    assert_eq!(reconciled.state, "drifted");
    assert!(
        reconciled
            .catalog_snapshot
            .catalog
            .skills
            .iter()
            .find(|skill| skill.id == after_restart.selection.skill_ids[0])
            .unwrap()
            .available
    );
    assert!(assert_bound_bot_custom_selection_current(&after_restart, &after_drift, None).is_err());
    let selection_value = serde_json::to_value(&after_restart.selection).unwrap();
    bind_bot_custom_selection(&BindBotCustomSelectionInput {
        selection: &selection_value,
        catalog_revision: &after_drift.catalog.revision,
        snapshot: &after_drift,
        retained_binding: None,
    })
    .unwrap();
}

/// ts: legacy v1 opaque ids still verify after identity-stable minting
#[test]
fn legacy_v1_opaque_ids_still_verify_after_identity_stable_minting() {
    let current = snapshot();
    let bound = binding_for(&current);
    let skill = bound.skills[0].clone();
    let legacy_id =
        mint_legacy_bot_capability_opaque_id(&KEY, OpaqueNamespace::Skill, &skill.source_id, &skill.exact_fingerprint)
            .unwrap();
    let mut stored_value = serde_json::to_value(&bound).unwrap();
    stored_value["skills"][0]["option"]["id"] = json!(legacy_id);
    stored_value["selection"]["skillIds"] = json!([legacy_id]);
    let parsed = parse_bound_bot_custom_selection(&stored_value).unwrap();
    assert_bound_bot_custom_selection_opaque_ids(&parsed, &create_bot_capability_opaque_id_mint(&KEY).unwrap())
        .unwrap();
}

/// ts: removed sources keep unavailable tombstones with the stored public id
#[test]
fn removed_sources_keep_unavailable_tombstones_with_the_stored_public_id() {
    let current = snapshot();
    let bound = binding_for(&current);
    let mut removed_inventory = inventory();
    removed_inventory["skills"] = json!([]);
    let without_skill = snapshot_with(&removed_inventory, &KEY);
    let with_tombstones = with_bot_capability_tombstones(&without_skill, std::slice::from_ref(&bound)).unwrap();
    let option = with_tombstones.catalog.skills.iter().find(|skill| skill.id == bound.selection.skill_ids[0]).unwrap();
    assert!(!option.available);
    let issues = bot_custom_selection_drift(&bound, &without_skill, None).unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].group.as_str(), "skill");
    assert_eq!(issues[0].selection_id.as_deref(), Some(bound.selection.skill_ids[0].as_str()));
    assert_eq!(issues[0].reason, "changed_or_removed");
}

/// ts: legacy provider bindings without image metadata do not drift after capability discovery
#[test]
fn legacy_provider_bindings_without_image_metadata_do_not_drift_after_capability_discovery() {
    let mut source = inventory();
    source["providers"][0]["models"][0]["supportsImages"] = json!(true);
    let current = snapshot_with(&source, &KEY);
    let bound = binding_for(&current);
    let mut serialized = serde_json::to_value(&bound.provider).unwrap();
    serialized["modelOption"].as_object_mut().unwrap().remove("supportsImages");
    let legacy = parse_bound_bot_provider_model(&serialized).unwrap();
    assert_eq!(legacy.model_option.supports_images, None);
    assert_eq!(bot_provider_model_drift(&legacy, &current).unwrap(), vec![]);
}

/// ts: strict private binding parser rejects extras, derived-fact tampering, unsafe labels, and forged opaque ids
#[test]
fn strict_private_binding_parser_rejects_extras_derived_fact_tampering_unsafe_labels_and_forged_opaque_ids() {
    let current = snapshot();
    let bound = binding_for(&current);
    let base = serde_json::to_value(&bound).unwrap();

    let mut extra = base.clone();
    extra["provider"]["path"] = json!("/Users/alice/private");
    let error = parse_bound_bot_custom_selection(&extra).unwrap_err();
    assert!(error.to_string().contains("unsafe or unexpected field"), "{error}");

    let mut effect = base.clone();
    effect["connections"][0]["tools"][0]["effect"] = json!("read");
    let error = parse_bound_bot_custom_selection(&effect).unwrap_err();
    assert!(error.to_string().contains("does not match its exact private facts"), "{error}");

    let mut unsafe_label = base.clone();
    unsafe_label["skills"][0]["option"]["label"] = json!("/Users/alice/private/SKILL.md");
    let error = parse_bound_bot_custom_selection(&unsafe_label).unwrap_err();
    assert!(error.to_string().contains("cannot be projected safely"), "{error}");

    let mut forged = base.clone();
    forged["skills"][0]["option"]["id"] = json!("bc_skill_forged");
    forged["selection"]["skillIds"] = json!(["bc_skill_forged"]);
    let coherently_forged = parse_bound_bot_custom_selection(&forged).unwrap();
    let error = assert_bound_bot_custom_selection_opaque_ids(
        &coherently_forged,
        &create_bot_capability_opaque_id_mint(&KEY).unwrap(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("opaque ids do not match"), "{error}");

    let mut sparse = base.clone();
    sparse["selection"]["skillIds"] = json!([null]);
    let error = parse_bound_bot_custom_selection(&sparse).unwrap_err();
    assert!(error.to_string().contains("sparse or unsafe entry"), "{error}");

    let mut undefined_shell = base;
    undefined_shell["shell"] = Value::Null;
    let error = parse_bound_bot_custom_selection(&undefined_shell).unwrap_err();
    assert!(error.to_string().contains("must be plain private data"), "{error}");
}

// --- Main catalog service tests ---

struct ServiceHandles {
    inventory: Arc<Mutex<Value>>,
    key_loads: Arc<AtomicUsize>,
    notice_loads: Arc<Mutex<Vec<String>>>,
    provider_reads: Arc<AtomicUsize>,
    fail_providers: Arc<AtomicBool>,
}

fn make_service(inventory: Value, hooks: BotCatalogMainHooks) -> (ServiceHandles, BotCapabilityCatalogMainService) {
    let state = StatefulPorts::new(inventory);
    let handles = ServiceHandles {
        inventory: Arc::clone(&state.inventory),
        key_loads: Arc::clone(&state.key_loads),
        notice_loads: Arc::clone(&state.notice_loads),
        provider_reads: Arc::clone(&state.provider_reads),
        fail_providers: Arc::clone(&state.fail_providers),
    };
    let service = BotCapabilityCatalogMainService::new(Arc::new(state), hooks);
    (handles, service)
}

/// ts: main catalog service uses injected inventories, stable persisted key, and explicit Mac file modes
#[test]
fn main_catalog_service_uses_injected_inventories_stable_persisted_key_and_explicit_mac_file_modes() {
    let (handles, service) = make_service(inventory(), BotCatalogMainHooks::new());
    let first = service.snapshot(&CatalogSnapshotInput::new("device_a")).unwrap();
    let second = service.snapshot(&CatalogSnapshotInput::new("device_a")).unwrap();
    assert_eq!(handles.key_loads.load(Ordering::SeqCst), 1);
    assert_eq!(*handles.notice_loads.lock().unwrap(), vec!["device_a".to_owned(), "device_a".to_owned()]);
    assert_eq!(second.catalog.revision, first.catalog.revision);
    let labels: Vec<(String, String)> = first.catalog.file_scopes[0..2]
        .iter()
        .map(|scope| (scope.kind.as_str().to_owned(), scope.label.clone()))
        .collect();
    let platform = if cfg!(target_os = "macos") { Some("darwin") } else { None };
    assert_eq!(
        labels,
        vec![
            ("full_mac".to_owned(), aiden_bots::capability::shared::bot_full_computer_label(platform)),
            ("bot_home".to_owned(), "Bot folder".to_owned()),
        ]
    );
    let bound = service
        .bind_custom(&BindCustomInput {
            audience_id: "device_a",
            selection: &full_selection(&first),
            catalog_revision: &first.catalog.revision,
            retained_bindings: None,
            signal: None,
            bot_id: None,
            snapshot: None,
        })
        .unwrap();
    service
        .assert_current(
            &bound,
            &AssertCurrentInput { mode: AssertCurrentMode::Runtime { bot_id: "bot:one" }, signal: None },
        )
        .unwrap();

    let mut forged_value = serde_json::to_value(&bound).unwrap();
    forged_value["skills"][0]["option"]["id"] = json!("bc_skill_forged");
    forged_value["selection"]["skillIds"] = json!(["bc_skill_forged"]);
    let forged = parse_bound_bot_custom_selection(&forged_value).unwrap();
    let error = service
        .assert_current(
            &forged,
            &AssertCurrentInput { mode: AssertCurrentMode::Runtime { bot_id: "bot:one" }, signal: None },
        )
        .unwrap_err();
    assert!(error.to_string().contains("opaque ids do not match"), "{error}");

    let mut source_collision = first.clone();
    source_collision.resources.skills[0].source_id = "different-private-skill".to_owned();
    assert_eq!(bot_custom_selection_drift(&bound, &source_collision, None).unwrap()[0].group.as_str(), "skill");

    handles.inventory.lock().unwrap()["connections"][0]["tools"][0]["effectFingerprint"] =
        json!(digest("changed-effect"));
    let reconciled = service
        .reconcile(
            &bound,
            &ReconcileCatalogInput { audience_id: "device_a", bot_id: "bot:one", signal: None, snapshot: None },
        )
        .unwrap();
    assert_eq!(reconciled.state, "drifted");
    assert_eq!(reconciled.issues[0].group.as_str(), "connection");
    assert_eq!(reconciled.selection.connection_ids[0], bound.selection.connection_ids[0]);
    let refreshed = service.snapshot(&CatalogSnapshotInput::new("device_a")).unwrap();
    assert_eq!(refreshed.catalog.connections[0].id, first.catalog.connections[0].id);
    service
        .bind_custom(&BindCustomInput {
            audience_id: "device_a",
            selection: &bound.selection,
            catalog_revision: &refreshed.catalog.revision,
            retained_bindings: None,
            signal: None,
            bot_id: None,
            snapshot: None,
        })
        .unwrap();
}

/// ts: main catalog service honors cancellation without app globals
#[test]
fn main_catalog_service_honors_cancellation_without_app_globals() {
    let (handles, service) = make_service(inventory(), BotCatalogMainHooks::new());
    let signal = BotAbortSignal::new();
    signal.abort("cancelled by test");
    let mut input = CatalogSnapshotInput::new("device_a");
    input.signal = Some(&signal);
    let error = service.snapshot(&input).unwrap_err();
    assert!(error.to_string().contains("cancelled by test"), "{error}");
    assert_eq!(handles.key_loads.load(Ordering::SeqCst), 0);
    assert!(handles.notice_loads.lock().unwrap().is_empty());
}

/// ts: main catalog service isolates notice state by paired audience
#[test]
fn main_catalog_service_isolates_notice_state_by_paired_audience() {
    let (handles, service) = make_service(inventory(), BotCatalogMainHooks::new());
    let pending = service.snapshot(&CatalogSnapshotInput::new("device_a")).unwrap();
    let accepted = service.snapshot(&CatalogSnapshotInput::new("device_b")).unwrap();
    assert_eq!(pending.catalog.notice, BotNoticeStatus::Pending.to_value());
    assert_eq!(
        accepted.catalog.notice,
        BotNoticeStatus::Acknowledged {
            accepted_at: "2026-08-23T15:00:00.000Z".to_owned(),
            accepted_decision: BotNoticeDecision::ContinueFull,
        }
        .to_value()
    );
    assert_eq!(pending.catalog.revision, accepted.catalog.revision);
    assert_eq!(*handles.notice_loads.lock().unwrap(), vec!["device_a".to_owned(), "device_b".to_owned()]);
    let before_runtime_loads = handles.notice_loads.lock().unwrap().len();
    let runtime = service.snapshot_for_runtime(&RuntimeSnapshotInput::default()).unwrap();
    assert_eq!(runtime.catalog.revision, pending.catalog.revision);
    assert_eq!(handles.notice_loads.lock().unwrap().len(), before_runtime_loads);
    let error = service.snapshot(&CatalogSnapshotInput::new("../../another-device")).unwrap_err();
    assert!(error.to_string().contains("valid paired-device audience"), "{error}");
    assert_eq!(*handles.notice_loads.lock().unwrap(), vec!["device_a".to_owned(), "device_b".to_owned()]);
}

fn reuse_hooks(
    revision: Arc<std::sync::atomic::AtomicI64>,
    ttl_ms: i64,
    now: Arc<std::sync::atomic::AtomicI64>,
) -> BotCatalogMainHooks {
    BotCatalogMainHooks {
        on_runtime_snapshot: None,
        runtime_reuse: Some(BotRuntimeSnapshotReuse {
            revision: Arc::new(move || revision.load(Ordering::SeqCst)),
            ttl_ms,
            now: Some(Arc::new(move || now.load(Ordering::SeqCst))),
        }),
    }
}

/// ts: runtime reads at one inventory revision share one inspection, and a moved revision reads the change at once
#[test]
fn runtime_reads_at_one_inventory_revision_share_one_inspection_and_a_moved_revision_reads_the_change_at_once() {
    use std::sync::atomic::AtomicI64;
    let revision = Arc::new(AtomicI64::new(1));
    let now = Arc::new(AtomicI64::new(1_000));
    let (handles, service) = make_service(inventory(), reuse_hooks(Arc::clone(&revision), 60_000, now));
    let input = RuntimeSnapshotInput { bot_id: Some("bot:one"), ..RuntimeSnapshotInput::default() };
    let first = service.snapshot_for_runtime(&input).unwrap();
    let second = service.snapshot_for_runtime(&input).unwrap();
    let third = service.snapshot_for_runtime(&input).unwrap();
    assert_eq!(handles.provider_reads.load(Ordering::SeqCst), 1);
    assert_eq!(second.catalog.revision, first.catalog.revision);
    assert_eq!(third.catalog.revision, first.catalog.revision);
    let mut first = first;
    first.catalog.providers.clear();
    assert_eq!(service.snapshot_for_runtime(&input).unwrap().catalog.providers.len(), 1);
    let other = RuntimeSnapshotInput { bot_id: Some("bot:two"), ..RuntimeSnapshotInput::default() };
    service.snapshot_for_runtime(&other).unwrap();
    assert_eq!(handles.provider_reads.load(Ordering::SeqCst), 2);
    {
        let mut inv = handles.inventory.lock().unwrap();
        let mut fresh = inventory();
        fresh["providers"][0]["label"] = json!("Renamed provider");
        *inv = fresh;
    }
    revision.fetch_add(1, Ordering::SeqCst);
    let changed = service.snapshot_for_runtime(&input).unwrap();
    assert_eq!(handles.provider_reads.load(Ordering::SeqCst), 3);
    assert_ne!(changed.catalog.revision, first.catalog.revision);
}

/// ts: a turn's bare provider choice and its full provider authority share one runtime inspection
#[test]
fn a_turns_bare_provider_choice_and_its_full_provider_authority_share_one_runtime_inspection() {
    use std::sync::atomic::AtomicI64;
    let (handles, service) =
        make_service(inventory(), reuse_hooks(Arc::new(AtomicI64::new(1)), 60_000, Arc::new(AtomicI64::new(1_000))));
    let provider_id = "private-provider-id".to_owned();
    let model_id = "private-model-id".to_owned();
    let bare = BotRetainedProvider { source_provider_id: provider_id.clone(), source_model_id: model_id.clone() };
    let authority = BotRetainedProvider { source_provider_id: provider_id, source_model_id: model_id };
    let admission_input = RuntimeSnapshotInput {
        bot_id: Some("bot:one"),
        retained_providers: Some(std::slice::from_ref(&bare)),
        ..RuntimeSnapshotInput::default()
    };
    let from_admission = service.snapshot_for_runtime(&admission_input).unwrap();
    let tools_input = RuntimeSnapshotInput {
        bot_id: Some("bot:one"),
        retained_providers: Some(std::slice::from_ref(&authority)),
        ..RuntimeSnapshotInput::default()
    };
    let from_tools = service.snapshot_for_runtime(&tools_input).unwrap();
    assert_eq!(handles.provider_reads.load(Ordering::SeqCst), 1);
    assert_eq!(from_tools, from_admission);
    let mut other_model = bare.clone();
    other_model.source_model_id = format!("{}-other", bare.source_model_id);
    let other_input = RuntimeSnapshotInput {
        bot_id: Some("bot:one"),
        retained_providers: Some(std::slice::from_ref(&other_model)),
        ..RuntimeSnapshotInput::default()
    };
    service.snapshot_for_runtime(&other_input).unwrap();
    assert_eq!(handles.provider_reads.load(Ordering::SeqCst), 2);
}

/// ts: an expired runtime read inspects again, a failed one is never reused, and one caller's cancel leaves the others
#[test]
fn an_expired_runtime_read_inspects_again_a_failed_one_is_never_reused_and_one_callers_cancel_leaves_the_others() {
    use std::sync::atomic::AtomicI64;
    let now = Arc::new(AtomicI64::new(1_000));
    let (handles, service) =
        make_service(inventory(), reuse_hooks(Arc::new(AtomicI64::new(1)), 3_000, Arc::clone(&now)));
    let input = RuntimeSnapshotInput { bot_id: Some("bot:one"), ..RuntimeSnapshotInput::default() };
    let original = service.snapshot_for_runtime(&input).unwrap();
    handles.inventory.lock().unwrap()["providers"][0]["label"] = json!("Renamed provider");
    now.fetch_add(2_999, Ordering::SeqCst);
    assert_eq!(service.snapshot_for_runtime(&input).unwrap().catalog.revision, original.catalog.revision);
    assert_eq!(handles.provider_reads.load(Ordering::SeqCst), 1);
    now.fetch_add(1, Ordering::SeqCst);
    let drifted = service.snapshot_for_runtime(&input).unwrap();
    assert_eq!(handles.provider_reads.load(Ordering::SeqCst), 2);
    assert_ne!(drifted.catalog.revision, original.catalog.revision);
    handles.fail_providers.store(true, Ordering::SeqCst);
    now.fetch_add(3_000, Ordering::SeqCst);
    let error = service.snapshot_for_runtime(&input).unwrap_err();
    assert!(error.to_string().contains("provider list unavailable"), "{error}");
    handles.fail_providers.store(false, Ordering::SeqCst);
    let recovered = service.snapshot_for_runtime(&input).unwrap();
    assert_eq!(handles.provider_reads.load(Ordering::SeqCst), 4);
    assert_eq!(recovered.catalog.revision, drifted.catalog.revision);
    now.fetch_add(3_000, Ordering::SeqCst);
    let leaving = BotAbortSignal::new();
    leaving.abort("left the chat");
    let cancelled_input =
        RuntimeSnapshotInput { bot_id: Some("bot:one"), signal: Some(&leaving), ..RuntimeSnapshotInput::default() };
    let error = service.snapshot_for_runtime(&cancelled_input).unwrap_err();
    assert!(error.to_string().contains("left the chat"), "{error}");
    let staying = service.snapshot_for_runtime(&input).unwrap();
    assert_eq!(staying.catalog.revision, drifted.catalog.revision);
    assert_eq!(handles.provider_reads.load(Ordering::SeqCst), 5);
}

/// ts: without reuse every runtime read inspects the inventory
#[test]
fn without_reuse_every_runtime_read_inspects_the_inventory() {
    let (handles, service) = make_service(inventory(), BotCatalogMainHooks::new());
    let input = RuntimeSnapshotInput { bot_id: Some("bot:one"), ..RuntimeSnapshotInput::default() };
    service.snapshot_for_runtime(&input).unwrap();
    service.snapshot_for_runtime(&input).unwrap();
    assert_eq!(handles.provider_reads.load(Ordering::SeqCst), 2);
}
