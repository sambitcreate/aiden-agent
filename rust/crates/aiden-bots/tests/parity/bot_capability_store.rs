//! port-of: main/services/bot-capability-store.test.ts

use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

use aiden_bots::capability::bindings::{
    BindBotCustomSelectionInput, assert_bound_bot_custom_selection_opaque_ids, assert_bound_bot_provider_model_current,
    bind_bot_custom_selection, create_bot_capability_opaque_id_mint, mint_legacy_bot_capability_opaque_id,
    with_bot_capability_tombstones,
};
use aiden_bots::capability::catalog_core::{
    BotCapabilityCatalogSnapshot, ClosureOpaqueIdMint, OpaqueNamespace,
    build_bot_capability_catalog_snapshot_from_value,
};
use aiden_bots::capability::shared::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BotCapabilityCatalog, BotCustomSelection, BotFileScopeKind, BotNoticeDecision,
    BotNoticeStatus, base64url_no_pad,
};
use aiden_bots::capability::store::{
    BotCapabilityStore, BotCapabilityStoreOptions, DataStoreCapabilityPersistence, StoreCreateBotPolicyInput,
    StoreCreateChatPolicyInput, StoreUpdateBotPolicyInput, StoreUpdateChatPolicyInput,
};
use aiden_bots::capability::store_core::{
    BotCapabilityRevisionKind, empty_bot_capability_state, parse_bot_capability_state,
};
use aiden_bots::capability_lease::BotCapabilityLeaseRegistry;
use aiden_bots::runtime_inventory_lease::{BotRuntimeInventoryLeaseRegistry, BotRuntimeInventoryMutation};
use tempfile::TempDir;

use crate::capability_support::digest;

const FILE: &str = "bot-capabilities.json";
const KEY: [u8; 32] = [9u8; 32];

fn inventory() -> Value {
    let connections: Vec<Value> = ["Mail", "Calendar"]
        .into_iter()
        .map(|label| {
            json!({
                "sourceId": format!("private-{}", label.to_lowercase()),
                "label": label,
                "available": true,
                "connectionFingerprint": digest(&format!("connection-{label}")),
                "tools": [{
                    "name": format!("{}_tool", label.to_lowercase()),
                    "inputSchemaFingerprint": digest(&format!("input-{label}")),
                    "outputSchemaFingerprint": digest(&format!("output-{label}")),
                    "effect": "mutating",
                    "effectFingerprint": digest(&format!("effect-{label}"))
                }]
            })
        })
        .collect();
    let skills: Vec<Value> = ["Writing", "Review"]
        .into_iter()
        .map(|label| {
            json!({
                "sourceId": format!("private-{}", label.to_lowercase()),
                "label": label,
                "available": true,
                "identityFingerprint": digest(&format!("identity-{label}")),
                "contentFingerprint": digest(&format!("content-{label}"))
            })
        })
        .collect();
    json!({
        "providers": [{
            "sourceId": "private-provider",
            "label": "Provider",
            "available": true,
            "connectionFingerprint": digest("provider"),
            "models": [
                { "sourceId": "private-model", "label": "Model", "available": true, "modelFingerprint": digest("model") },
                { "sourceId": "private-model-next", "label": "Model Next", "available": true, "supportsImages": true, "modelFingerprint": digest("model-next") }
            ]
        }],
        "fileScopes": [
            { "sourceId": "private-full", "label": "Full Mac", "available": true, "kind": "full_mac", "scopeFingerprint": digest("full") },
            { "sourceId": "private-home", "label": "Bot folder", "available": true, "kind": "bot_home", "scopeFingerprint": digest("home") }
        ],
        "shell": { "available": true, "shellFingerprint": digest("shell") },
        "connections": connections,
        "skills": skills,
        "otherCapabilities": [{
            "kind": "web",
            "label": "Web",
            "available": true,
            "capabilityFingerprint": digest("capability-web")
        }]
    })
}

fn snapshot_for(source: &Value) -> BotCapabilityCatalogSnapshot {
    let mint = create_bot_capability_opaque_id_mint(&KEY).unwrap();
    build_bot_capability_catalog_snapshot_from_value(source, BotNoticeStatus::Pending, &mint).unwrap()
}

fn snapshot() -> BotCapabilityCatalogSnapshot {
    snapshot_for(&inventory())
}

/// rust-only: a catalog that keeps what a Bot already holds has the revision of a plain one while nothing
/// changed, whatever ids a profile's key gives the Files choices. Main sorts them in two ways
/// (bot-capability-catalog-core.ts:610, bot-capability-bindings.ts:1576), so its two views differ for
/// about half of all profiles.
#[test]
fn keeping_a_bots_own_choices_does_not_change_the_catalogs_revision() {
    for key in 0..16u8 {
        let mint = create_bot_capability_opaque_id_mint(&[key; 32]).unwrap();
        let plain =
            build_bot_capability_catalog_snapshot_from_value(&inventory(), BotNoticeStatus::Pending, &mint).unwrap();
        let held = bind(&plain, &selection(&plain));
        let keeping = with_bot_capability_tombstones(&plain, &[held]).unwrap();
        assert_eq!(keeping.catalog.revision, plain.catalog.revision, "key {key}");
    }
}

fn catalog_of(current: &BotCapabilityCatalogSnapshot) -> BotCapabilityCatalog {
    current.catalog.clone()
}

fn selection(current: &BotCapabilityCatalogSnapshot) -> BotCustomSelection {
    let home = current.catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::BotHome).unwrap();
    BotCustomSelection {
        provider_id: current.catalog.providers[0].id.clone(),
        model_id: current.catalog.providers[0].models[0].id.clone(),
        file_scope_ids: vec![home.id.clone()],
        shell_enabled: true,
        connection_ids: current.catalog.connections.iter().map(|c| c.id.clone()).collect(),
        skill_ids: current.catalog.skills.iter().map(|s| s.id.clone()).collect(),
        other_capability_ids: current.catalog.other_capabilities.iter().map(|o| o.id.clone()).collect(),
    }
}

fn selection_for_model(current: &BotCapabilityCatalogSnapshot, index: usize) -> BotCustomSelection {
    let mut custom = selection(current);
    custom.model_id = current.catalog.providers[0].models[index].id.clone();
    custom
}

fn bind(
    current: &BotCapabilityCatalogSnapshot,
    custom: &BotCustomSelection,
) -> aiden_bots::capability::bindings::BoundBotCustomSelection {
    let value = serde_json::to_value(custom).unwrap();
    bind_bot_custom_selection(&BindBotCustomSelectionInput {
        selection: &value,
        catalog_revision: &current.catalog.revision,
        snapshot: current,
        retained_binding: None,
    })
    .unwrap()
}

fn model_binding(
    current: &BotCapabilityCatalogSnapshot,
    index: usize,
) -> aiden_bots::capability::bindings::BoundBotProviderModel {
    bind(current, &selection_for_model(current, index)).provider
}

fn access_full(catalog_revision: &str) -> Value {
    json!({ "accessMode": "full", "catalogRevision": catalog_revision, "confirmedForeground": true })
}

fn access_custom(catalog_revision: &str, custom: &BotCustomSelection) -> Value {
    json!({ "accessMode": "custom", "catalogRevision": catalog_revision, "custom": custom })
}

fn acknowledgement(decision: &str) -> Value {
    json!({ "version": BOT_FULL_ACCESS_NOTICE_VERSION, "decision": decision, "confirmedForeground": true })
}

fn store_at(root: &TempDir) -> (Arc<BotCapabilityLeaseRegistry>, BotCapabilityStore) {
    let leases = Arc::new(BotCapabilityLeaseRegistry::new());
    let timestamp = Arc::new(AtomicI64::new(10_000));
    let incarnation = Arc::new(AtomicU64::new(0));
    let store = BotCapabilityStore::new(
        BotCapabilityStoreOptions::new({
            let root = root.path().to_path_buf();
            move || root.clone()
        })
        .with_leases(Arc::clone(&leases))
        .with_now(move || timestamp.fetch_add(1, Ordering::SeqCst) + 1)
        .with_mint_revision(|kind: BotCapabilityRevisionKind, sequence| {
            format!("revision:{}:{sequence}", kind.as_str())
        })
        .with_mint_incarnation(move || {
            let value = incarnation.fetch_add(1, Ordering::SeqCst) + 1;
            base64url_no_pad(&[value as u8; 32])
        }),
    );
    (leases, store)
}

fn admission_error<T>(
    result: Result<T, aiden_bots::capability::shared::CapabilityError>,
) -> aiden_bots::capability::shared::CapabilityError {
    match result {
        Err(error) => error,
        Ok(_) => panic!("admission must fail"),
    }
}

fn create_full(
    store: &BotCapabilityStore,
    current: &BotCapabilityCatalogSnapshot,
    bot_id: &str,
) -> aiden_bots::capability::shared::BotAccessView {
    store
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id,
            catalog: &current.catalog,
            access: &access_full(&current.catalog.revision),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap()
}

fn create_chat(
    store: &BotCapabilityStore,
    current: &BotCapabilityCatalogSnapshot,
    chat_id: &str,
    bot_id: &str,
    bot_revision: &str,
) -> aiden_bots::capability::shared::BotChatAccessView {
    store
        .create_chat_policy(&StoreCreateChatPolicyInput {
            chat_id,
            bot_id,
            expected_bot_policy_revision: bot_revision,
            catalog: &current.catalog,
            custom: None,
            assert_current: None,
        })
        .unwrap()
}

/// ts: durable policy and per-device notice state survive restart with private 0600 semantics
#[test]
fn durable_policy_and_per_device_notice_state_survive_restart_with_private_0600_semantics() {
    let root = TempDir::new().unwrap();
    let (_, first) = store_at(&root);
    first.initialize().unwrap();
    assert_eq!(std::fs::metadata(root.path().join(FILE)).unwrap().permissions().mode() & 0o777, 0o600);
    let current = snapshot();
    let policy = create_full(&first, &current, "bot:one");
    assert_eq!(policy.access_mode, "full");
    first.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    assert!(!first.notice_status("device:a").unwrap().requires_acknowledgement());
    assert!(first.notice_status("device:b").unwrap().requires_acknowledgement());
    std::fs::set_permissions(root.path().join(FILE), std::fs::Permissions::from_mode(0o644)).unwrap();
    let (_, restarted) = store_at(&root);
    restarted.initialize().unwrap();
    assert_eq!(std::fs::metadata(root.path().join(FILE)).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(restarted.get_bot_policy("bot:one").unwrap().access_mode, "full");
    assert!(!restarted.notice_status("device:a").unwrap().requires_acknowledgement());
    assert!(restarted.notice_status("device:b").unwrap().requires_acknowledgement());
    let error = admission_error(restarted.admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
        audience_id: "device:b",
        bot_id: "bot:one",
        chat_id: None,
        snapshot: None,
        skills_enabled: None,
        routine_model_grant: None,
    }));
    assert!(matches!(error, aiden_bots::capability::shared::CapabilityError::NoticeRequired));
    let admission = restarted
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: "bot:one",
            chat_id: None,
            snapshot: None,
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    admission.lease.assert_current().unwrap();
    let disk = std::fs::read_to_string(root.path().join(FILE)).unwrap();
    for forbidden in ["fingerprint", "credential", "/Users/"] {
        assert!(!disk.contains(forbidden), "{forbidden}");
    }
}

/// ts: Full model authority persists, revisions, and durably rebases only the canonical chat
#[test]
fn full_model_authority_persists_revisions_and_durably_rebases_only_the_canonical_chat() {
    let root = TempDir::new().unwrap();
    let (_, first) = store_at(&root);
    first.initialize().unwrap();
    let current = snapshot();
    let initial_selection = selection_for_model(&current, 0);
    let initial_binding = bind(&current, &initial_selection);
    let initial = first
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id: "bot:model-owner",
            catalog: &current.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current.catalog.revision,
                "confirmedForeground": true,
                "providerId": initial_selection.provider_id,
                "modelId": initial_selection.model_id,
            }),
            binding: None,
            model_binding: Some(&initial_binding.provider),
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap();
    let mail_id = current.catalog.connections[0].id.clone();
    let writing_id = current.catalog.skills[0].id.clone();
    let mut reduced = selection_for_model(&current, 0);
    reduced.shell_enabled = false;
    reduced.connection_ids = vec![mail_id.clone()];
    reduced.skill_ids = vec![writing_id.clone()];
    reduced.other_capability_ids.clear();
    let reduced_value = serde_json::to_value(&reduced).unwrap();
    let canonical = first
        .create_chat_policy(&StoreCreateChatPolicyInput {
            chat_id: "chat:canonical",
            bot_id: &initial.bot_id,
            expected_bot_policy_revision: &initial.revision,
            catalog: &current.catalog,
            custom: Some(&reduced_value),
            assert_current: None,
        })
        .unwrap();
    let legacy = first
        .create_chat_policy(&StoreCreateChatPolicyInput {
            chat_id: "chat:legacy",
            bot_id: &initial.bot_id,
            expected_bot_policy_revision: &initial.revision,
            catalog: &current.catalog,
            custom: Some(&reduced_value),
            assert_current: None,
        })
        .unwrap();
    let legacy_before = first.get_chat_policy(&legacy.chat_id).unwrap();
    let next_selection = selection_for_model(&current, 1);
    let next_binding = model_binding(&current, 1);
    let updated = first
        .update_bot_policy(&StoreUpdateBotPolicyInput {
            bot_id: &initial.bot_id,
            expected_revision: &initial.revision,
            catalog: &current.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current.catalog.revision,
                "confirmedForeground": true,
                "providerId": next_selection.provider_id,
                "modelId": next_selection.model_id,
            }),
            binding: None,
            model_binding: Some(&next_binding),
            vision_model_binding: None,
            canonical_chat_id: Some(&canonical.chat_id),
            assert_current: None,
        })
        .unwrap();
    assert_ne!(updated.revision, initial.revision);
    assert_ne!(updated.policy_epoch, initial.policy_epoch);
    let error = first
        .update_bot_policy(&StoreUpdateBotPolicyInput {
            bot_id: &initial.bot_id,
            expected_revision: &initial.revision,
            catalog: &current.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current.catalog.revision,
                "confirmedForeground": true,
                "providerId": initial_selection.provider_id,
                "modelId": initial_selection.model_id,
            }),
            binding: None,
            model_binding: Some(&initial_binding.provider),
            vision_model_binding: None,
            canonical_chat_id: Some(&canonical.chat_id),
            assert_current: None,
        })
        .expect_err("admission must fail");
    assert!(matches!(error, aiden_bots::capability::shared::CapabilityError::RevisionConflict(_)));
    let (_, restarted) = store_at(&root);
    restarted.initialize().unwrap();
    let authority = restarted.get_bot_model_authority(&initial.bot_id).unwrap().unwrap();
    assert_eq!(authority.selection.provider_id, next_selection.provider_id);
    assert_eq!(authority.selection.model_id, next_selection.model_id);
    let canonical_after = restarted.get_chat_policy(&canonical.chat_id).unwrap();
    assert_eq!(canonical_after.mode, "custom");
    let canonical_custom = canonical_after.custom.clone().unwrap();
    assert_eq!(canonical_custom.provider_id, next_selection.provider_id);
    assert_eq!(canonical_custom.model_id, next_selection.model_id);
    assert_eq!(canonical_custom.shell_enabled, false);
    assert_eq!(canonical_custom.connection_ids, vec![mail_id]);
    assert_eq!(canonical_custom.skill_ids, vec![writing_id]);
    assert_eq!(canonical_custom.other_capability_ids, Vec::<String>::new());
    assert_ne!(canonical_after.revision, canonical.revision);
    let legacy_after = restarted.get_chat_policy(&legacy.chat_id).unwrap();
    assert_eq!(legacy_after.mode, "custom");
    assert_eq!(legacy_after.revision, legacy_before.revision);
    assert_eq!(legacy_after.bot_policy_revision, updated.revision);
    assert_eq!(legacy_after.custom.unwrap(), legacy_before.custom.unwrap());
}

// --- staged persistence helper ---

#[derive(Default)]
struct StagedState {
    armed: bool,
    entered: Option<Sender<()>>,
    release: Option<Receiver<()>>,
}

struct Staged {
    state: Arc<Mutex<StagedState>>,
}

impl Staged {
    fn new() -> Self {
        Self { state: Arc::new(Mutex::new(StagedState::default())) }
    }

    fn hook(&self) -> aiden_fs::store::Hook {
        let state = Arc::clone(&self.state);
        Arc::new(move || {
            let channels = {
                let mut guard = state.lock().unwrap();
                if !guard.armed {
                    return Ok(());
                }
                guard.armed = false;
                (guard.entered.take(), guard.release.take())
            };
            if let (Some(entered), Some(release)) = channels {
                let _ = entered.send(());
                let _ = release.recv();
            }
            Ok(())
        })
    }

    fn arm(&self) -> (Receiver<()>, Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let mut guard = self.state.lock().unwrap();
        guard.armed = true;
        guard.entered = Some(entered_tx);
        guard.release = Some(release_rx);
        (entered_rx, release_tx)
    }

    fn persistence(
        &self,
        root: &TempDir,
    ) -> Arc<dyn aiden_bots::capability::state_checkpoint::BotCapabilityPersistence> {
        let root_path = root.path().to_path_buf();
        Arc::new(DataStoreCapabilityPersistence::new(Arc::new(move || root_path.clone()), FILE, Some(self.hook())))
    }
}

fn staged_store(root: &TempDir, staged: &Staged, leases: Arc<BotCapabilityLeaseRegistry>) -> BotCapabilityStore {
    let timestamp = Arc::new(AtomicI64::new(20_000));
    let incarnation = Arc::new(AtomicU64::new(0));
    BotCapabilityStore::new(
        BotCapabilityStoreOptions::default()
            .with_persistence(staged.persistence(root))
            .with_leases(leases)
            .with_now(move || timestamp.fetch_add(1, Ordering::SeqCst) + 1)
            .with_mint_revision(|kind: BotCapabilityRevisionKind, sequence| {
                format!("revision:{}:{sequence}", kind.as_str())
            })
            .with_mint_incarnation(move || {
                let value = incarnation.fetch_add(1, Ordering::SeqCst) + 1;
                base64url_no_pad(&[value as u8; 32])
            }),
    )
}

/// ts: staged DataStore publication rechecks inventory leases for Bot and chat policies
#[test]
fn staged_datastore_publication_rechecks_inventory_leases_for_bot_and_chat_policies() {
    let root = TempDir::new().unwrap();
    let staged = Staged::new();
    let store = Arc::new(staged_store(&root, &staged, Arc::new(BotCapabilityLeaseRegistry::new())));
    store.initialize().unwrap();
    let current = snapshot();

    let inventory = BotRuntimeInventoryLeaseRegistry::new();
    let lease = inventory.acquire();
    let (entered, release) = staged.arm();
    let store_clone = Arc::clone(&store);
    let lease_clone = lease.clone();
    let current_clone = current.clone();
    let handle = thread::spawn(move || {
        let check = move || {
            lease_clone
                .assert_current()
                .map_err(|e| aiden_bots::capability::shared::CapabilityError::Message(e.to_string()))
        };
        store_clone.create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id: "bot:staged",
            catalog: &current_clone.catalog,
            access: &access_full(&current_clone.catalog.revision),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            assert_current: Some(&check),
        })
    });
    entered.recv().unwrap();
    inventory.invalidate(BotRuntimeInventoryMutation::ProviderConfiguration);
    let _ = release.send(());
    let error = handle.join().unwrap().unwrap_err();
    assert!(error.to_string().contains("capabilities changed"), "{error}");
    assert!(store.get_bot_policy("bot:staged").is_err());
    let disk = parse_bot_capability_state(
        &serde_json::from_str(&std::fs::read_to_string(root.path().join(FILE)).unwrap()).unwrap(),
    )
    .unwrap();
    assert!(disk.policies.is_empty());

    let committed = create_full(&store, &current, "bot:staged");
    let chat_inventory = BotRuntimeInventoryLeaseRegistry::new();
    let chat_lease = chat_inventory.acquire();
    let (entered, release) = staged.arm();
    let store_clone = Arc::clone(&store);
    let lease_clone = chat_lease.clone();
    let current_clone = current.clone();
    let committed_rev = committed.revision.clone();
    let handle = thread::spawn(move || {
        let check = move || {
            lease_clone
                .assert_current()
                .map_err(|e| aiden_bots::capability::shared::CapabilityError::Message(e.to_string()))
        };
        store_clone.create_chat_policy(&StoreCreateChatPolicyInput {
            chat_id: "chat:staged",
            bot_id: "bot:staged",
            expected_bot_policy_revision: &committed_rev,
            catalog: &current_clone.catalog,
            custom: None,
            assert_current: Some(&check),
        })
    });
    entered.recv().unwrap();
    chat_inventory.invalidate(BotRuntimeInventoryMutation::McpConfiguration);
    let _ = release.send(());
    let error = handle.join().unwrap().unwrap_err();
    assert!(error.to_string().contains("capabilities changed"), "{error}");
    assert!(store.get_chat_policy("chat:staged").is_err());
    let durable = parse_bot_capability_state(
        &serde_json::from_str(&std::fs::read_to_string(root.path().join(FILE)).unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(durable.policies.iter().map(|p| p.bot_id.clone()).collect::<Vec<_>>(), vec!["bot:staged"]);
    assert!(durable.chats.is_empty());
}

/// ts: companion replacement fences an active Bot lease before durable publication
#[test]
fn companion_replacement_fences_an_active_bot_lease_before_durable_publication() {
    let root = TempDir::new().unwrap();
    let staged = Staged::new();
    let leases = Arc::new(BotCapabilityLeaseRegistry::new());
    let store = Arc::new(staged_store(&root, &staged, Arc::clone(&leases)));
    store.initialize().unwrap();
    store.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    let current = snapshot();
    let primary = selection_for_model(&current, 0);
    let companion_model = current.catalog.providers[0].models.iter().find(|m| m.supports_images == Some(true)).unwrap();
    let mut companion = selection(&current);
    companion.model_id = companion_model.id.clone();
    let primary_binding = bind(&current, &primary).provider;
    let companion_binding = bind(&current, &companion).provider;
    let policy = store
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id: "bot:vision-fence",
            catalog: &current.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current.catalog.revision,
                "confirmedForeground": true,
                "providerId": primary.provider_id,
                "modelId": primary.model_id,
                "visionModel": { "providerId": companion.provider_id, "modelId": companion.model_id },
            }),
            binding: None,
            model_binding: Some(&primary_binding),
            vision_model_binding: Some(&companion_binding),
            assert_current: None,
        })
        .unwrap();
    create_chat(&store, &current, "chat:vision-fence", &policy.bot_id, &policy.revision);
    let admitted = store
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: &policy.bot_id,
            chat_id: Some("chat:vision-fence"),
            snapshot: Some(&current),
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    let (entered, release) = staged.arm();
    let store_clone = Arc::clone(&store);
    let current_clone = current.clone();
    let bot_id = policy.bot_id.clone();
    let revision = policy.revision.clone();
    let handle = thread::spawn(move || {
        store_clone.update_bot_policy(&StoreUpdateBotPolicyInput {
            bot_id: &bot_id,
            expected_revision: &revision,
            catalog: &current_clone.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current_clone.catalog.revision,
                "confirmedForeground": true,
                "visionModel": null,
            }),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
            assert_current: None,
        })
    });
    entered.recv().unwrap();
    assert!(admitted.lease.signal().aborted());
    assert!(admitted.lease.assert_current().is_err());
    let _ = release.send(());
    handle.join().unwrap().unwrap();
}

/// ts: Web Search authority changes fence an active Bot lease before durable publication
#[test]
fn web_search_authority_changes_fence_an_active_bot_lease_before_durable_publication() {
    let root = TempDir::new().unwrap();
    let staged = Staged::new();
    let leases = Arc::new(BotCapabilityLeaseRegistry::new());
    let store = Arc::new(staged_store(&root, &staged, Arc::clone(&leases)));
    store.initialize().unwrap();
    store.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    let current = snapshot();
    let policy = create_full(&store, &current, "bot:web-fence");
    assert_eq!(store.get_bot_web_search_enabled(&policy.bot_id).unwrap(), false);
    create_chat(&store, &current, "chat:web-fence", &policy.bot_id, &policy.revision);
    let admitted = store
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: &policy.bot_id,
            chat_id: Some("chat:web-fence"),
            snapshot: Some(&current),
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    let (entered, release) = staged.arm();
    let store_clone = Arc::clone(&store);
    let current_clone = current.clone();
    let bot_id = policy.bot_id.clone();
    let revision = policy.revision.clone();
    let handle = thread::spawn(move || {
        store_clone.update_bot_policy(&StoreUpdateBotPolicyInput {
            bot_id: &bot_id,
            expected_revision: &revision,
            catalog: &current_clone.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current_clone.catalog.revision,
                "confirmedForeground": true,
                "webSearchEnabled": true,
            }),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
            assert_current: None,
        })
    });
    entered.recv().unwrap();
    assert!(admitted.lease.signal().aborted());
    assert!(admitted.lease.assert_current().is_err());
    let _ = release.send(());
    let enabled = handle.join().unwrap().unwrap();
    assert_eq!(store.get_bot_web_search_enabled(&policy.bot_id).unwrap(), true);
    let re_admitted = store
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: &policy.bot_id,
            chat_id: Some("chat:web-fence"),
            snapshot: Some(&current),
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    let (entered, release) = staged.arm();
    let store_clone = Arc::clone(&store);
    let current_clone = current.clone();
    let bot_id = policy.bot_id.clone();
    let revision = enabled.revision.clone();
    let handle = thread::spawn(move || {
        store_clone.update_bot_policy(&StoreUpdateBotPolicyInput {
            bot_id: &bot_id,
            expected_revision: &revision,
            catalog: &current_clone.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current_clone.catalog.revision,
                "confirmedForeground": true,
                "webSearchEnabled": false,
            }),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
            assert_current: None,
        })
    });
    entered.recv().unwrap();
    assert!(re_admitted.lease.signal().aborted());
    assert!(re_admitted.lease.assert_current().is_err());
    let _ = release.send(());
    handle.join().unwrap().unwrap();
    assert_eq!(store.get_bot_web_search_enabled(&policy.bot_id).unwrap(), false);
}

/// ts: Custom bindings survive restart, stay out of public views, and gate drift before leasing
#[test]
fn custom_bindings_survive_restart_stay_out_of_public_views_and_gate_drift_before_leasing() {
    let root = TempDir::new().unwrap();
    let (_, first) = store_at(&root);
    first.initialize().unwrap();
    first.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    let current = snapshot();
    let custom = selection(&current);
    let binding = bind(&current, &custom);
    let view = first
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id: "bot:one",
            catalog: &current.catalog,
            access: &access_custom(&current.catalog.revision, &custom),
            binding: Some(&binding),
            model_binding: None,
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap();
    let lower = serde_json::to_string(&view).unwrap().to_lowercase();
    for forbidden in ["binding", "sourceid", "fingerprint", "private-"] {
        assert!(!lower.contains(forbidden), "{forbidden}");
    }
    let mut private_clone = first.get_bot_binding("bot:one").unwrap().unwrap();
    private_clone.provider.source_provider_id = "mutated-return-value".to_owned();
    let private_clone_again = first.get_bot_binding("bot:one").unwrap().unwrap();
    assert_eq!(private_clone_again.provider.source_provider_id, "private-provider");
    let persisted = std::fs::read_to_string(root.path().join(FILE)).unwrap();
    assert!(persisted.contains("\"binding\""));
    assert!(persisted.contains("\"sourceProviderId\": \"private-provider\""));
    assert_eq!(std::fs::metadata(root.path().join(FILE)).unwrap().permissions().mode() & 0o777, 0o600);
    let (leases, restarted) = store_at(&root);
    restarted.initialize().unwrap();
    let view_text = serde_json::to_string(&restarted.get_bot_policy("bot:one").unwrap()).unwrap().to_lowercase();
    for forbidden in ["binding", "sourceid", "fingerprint", "private-"] {
        assert!(!view_text.contains(forbidden), "{forbidden}");
    }
    let error = admission_error(restarted.admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
        audience_id: "device:a",
        bot_id: "bot:one",
        chat_id: None,
        snapshot: None,
        skills_enabled: None,
        routine_model_grant: None,
    }));
    assert!(error.to_string().contains("bindings are required"), "{error}");
    let admission = restarted
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: "bot:one",
            chat_id: None,
            snapshot: Some(&current),
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    admission.lease.assert_current().unwrap();
    admission.lease.release();
    let mut changed_inventory = inventory();
    changed_inventory["skills"][0]["contentFingerprint"] = json!(digest("changed-skill-content"));
    let drifted = snapshot_for(&changed_inventory);
    let error = admission_error(restarted.admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
        audience_id: "device:a",
        bot_id: "bot:one",
        chat_id: None,
        snapshot: Some(&drifted),
        skills_enabled: None,
        routine_model_grant: None,
    }));
    assert!(error.to_string().contains("Some selected Bot access changed"), "{error}");
    assert_eq!(leases.active_count("bot:one").unwrap(), 0);
}

/// ts: missing, future, or corrupt persisted Custom bindings are preserved and fail closed
#[test]
fn missing_future_or_corrupt_persisted_custom_bindings_are_preserved_and_fail_closed() {
    let cases: Vec<(&str, Box<dyn Fn(&mut Value)>)> = vec![
        (
            "missing binding",
            Box::new(|doc| {
                doc["policies"][0].as_object_mut().unwrap().remove("binding");
            }),
        ),
        (
            "future binding",
            Box::new(|doc| {
                doc["policies"][0]["binding"]["version"] = json!(99);
            }),
        ),
        (
            "corrupt binding fingerprint",
            Box::new(|doc| {
                doc["policies"][0]["binding"]["provider"]["connectionFingerprint"] = json!("0".repeat(64));
            }),
        ),
    ];
    for (name, mutate) in cases {
        let root = TempDir::new().unwrap();
        let (_, first) = store_at(&root);
        first.initialize().unwrap();
        let current = snapshot();
        let custom = selection(&current);
        let binding = bind(&current, &custom);
        first
            .create_bot_policy(&StoreCreateBotPolicyInput {
                bot_id: "bot:one",
                catalog: &current.catalog,
                access: &access_custom(&current.catalog.revision, &custom),
                binding: Some(&binding),
                model_binding: None,
                vision_model_binding: None,
                assert_current: None,
            })
            .unwrap();
        let path = root.path().join(FILE);
        let mut document: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        mutate(&mut document);
        let unsafe_contents = serde_json::to_string(&document).unwrap();
        std::fs::write(&path, &unsafe_contents).unwrap();
        let (_, restarted) = store_at(&root);
        let error = restarted.initialize().unwrap_err();
        assert!(error.is_unavailable(), "{name}: {error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), unsafe_contents, "{name}");
    }
}

/// ts: corrupt, old, future, and sequence-rollback documents remain preserved and fail closed
#[test]
fn corrupt_old_future_and_sequence_rollback_documents_remain_preserved_and_fail_closed() {
    let current = snapshot();
    let cases: Vec<(&str, String)> = vec![
        ("corrupt", "{not-json".to_owned()),
        (
            "old",
            serde_json::to_string(&json!({ "version": 1, "sequence": 0, "policies": [], "chats": [], "notices": [] }))
                .unwrap(),
        ),
        (
            "future",
            serde_json::to_string(&json!({ "version": 99, "sequence": 0, "policies": [], "chats": [], "notices": [] }))
                .unwrap(),
        ),
        (
            "rollback",
            serde_json::to_string(&json!({
                "version": 3,
                "sequence": 0,
                "policies": [{
                    "botId": "bot:one",
                    "accessMode": "full",
                    "catalogRevision": current.catalog.revision,
                    "policyEpoch": 1,
                    "revision": "revision:policy:1",
                    "revisionSequence": 1,
                    "createdAt": 1,
                    "updatedAt": 1
                }],
                "chats": [],
                "notices": []
            }))
            .unwrap(),
        ),
    ];
    for (name, contents) in cases {
        let root = TempDir::new().unwrap();
        let path = root.path().join(FILE);
        std::fs::write(&path, &contents).unwrap();
        let (_, store) = store_at(&root);
        let error = store.initialize().unwrap_err();
        assert!(error.is_unavailable(), "{name}: {error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents, "{name}");
    }
}

/// ts: optimistic revisions reject stale edits and narrowing fences active work immediately
#[test]
fn optimistic_revisions_reject_stale_edits_and_narrowing_fences_active_work_immediately() {
    let root = TempDir::new().unwrap();
    let (_, store) = store_at(&root);
    store.initialize().unwrap();
    store.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    let current = snapshot();
    let full = create_full(&store, &current, "bot:one");
    let inherited_chat = create_chat(&store, &current, "chat:one", "bot:one", &full.revision);
    let running = store
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: "bot:one",
            chat_id: Some("chat:one"),
            snapshot: None,
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    let mail_id = current.catalog.connections[0].id.clone();
    let mut custom_selection = selection(&current);
    custom_selection.shell_enabled = false;
    custom_selection.connection_ids = vec![mail_id];
    let custom_binding = bind(&current, &custom_selection);
    let custom = store
        .update_bot_policy(&StoreUpdateBotPolicyInput {
            bot_id: "bot:one",
            expected_revision: &full.revision,
            catalog: &current.catalog,
            access: &access_custom(&current.catalog.revision, &custom_selection),
            binding: Some(&custom_binding),
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
            assert_current: None,
        })
        .unwrap();
    assert!(running.lease.signal().aborted());
    assert!(running.lease.assert_current().is_err());
    assert_ne!(custom.policy_epoch, full.policy_epoch);
    let error = store
        .update_bot_policy(&StoreUpdateBotPolicyInput {
            bot_id: "bot:one",
            expected_revision: &full.revision,
            catalog: &current.catalog,
            access: &access_full(&current.catalog.revision),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
            assert_current: None,
        })
        .expect_err("admission must fail");
    assert!(matches!(error, aiden_bots::capability::shared::CapabilityError::RevisionConflict(_)));
    let before_widen = store
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: "bot:one",
            chat_id: Some("chat:one"),
            snapshot: Some(&current),
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    assert!(before_widen.effective_custom.is_some());
    let widened = store
        .update_bot_policy(&StoreUpdateBotPolicyInput {
            bot_id: "bot:one",
            expected_revision: &custom.revision,
            catalog: &current.catalog,
            access: &access_full(&current.catalog.revision),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
            assert_current: None,
        })
        .unwrap();
    assert_eq!(widened.access_mode, "full");
    assert!(!before_widen.lease.signal().aborted());
    before_widen.lease.assert_current().unwrap();
    let mut reduced = selection(&current);
    reduced.shell_enabled = false;
    reduced.connection_ids.clear();
    let full_chat_selection = selection(&current);
    let custom_chat = store
        .update_chat_policy(&StoreUpdateChatPolicyInput {
            chat_id: "chat:one",
            expected_revision: &inherited_chat.revision,
            catalog: &current.catalog,
            access: &json!({
                "mode": "custom",
                "catalogRevision": current.catalog.revision,
                "expectedBotPolicyRevision": widened.revision,
                "custom": full_chat_selection,
            }),
            assert_current: None,
        })
        .unwrap();
    let chat_running = store
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: "bot:one",
            chat_id: Some("chat:one"),
            snapshot: Some(&current),
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    store
        .update_chat_policy(&StoreUpdateChatPolicyInput {
            chat_id: "chat:one",
            expected_revision: &custom_chat.revision,
            catalog: &current.catalog,
            access: &json!({
                "mode": "custom",
                "catalogRevision": current.catalog.revision,
                "expectedBotPolicyRevision": widened.revision,
                "custom": reduced,
            }),
            assert_current: None,
        })
        .unwrap();
    assert!(chat_running.lease.signal().aborted());
}

/// ts: the public chat lifecycle fence invalidates an acquired lease synchronously
#[test]
fn the_public_chat_lifecycle_fence_invalidates_an_acquired_lease_synchronously() {
    let root = TempDir::new().unwrap();
    let (_, store) = store_at(&root);
    store.initialize().unwrap();
    store.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    let current = snapshot();
    let bot = create_full(&store, &current, "bot:one");
    create_chat(&store, &current, "chat:one", "bot:one", &bot.revision);
    let admission = store
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: "bot:one",
            chat_id: Some("chat:one"),
            snapshot: None,
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    store.invalidate_chat_authority("bot:one", "chat:one").unwrap();
    assert!(admission.lease.signal().aborted());
    assert!(admission.lease.assert_current().is_err());
}

/// ts: Bot delete fences live leases and stays erased across restart
#[test]
fn bot_delete_fences_live_leases_and_stays_erased_across_restart() {
    let root = TempDir::new().unwrap();
    let (_, first) = store_at(&root);
    first.initialize().unwrap();
    first.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    let current = snapshot();
    let policy = create_full(&first, &current, "bot:one");
    create_chat(&first, &current, "chat:one", "bot:one", &policy.revision);
    let running = first
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: "bot:one",
            chat_id: None,
            snapshot: None,
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    assert_eq!(first.delete_bot_authority("bot:one").unwrap(), true);
    assert!(running.lease.signal().aborted());
    assert!(
        first
            .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
                audience_id: "device:a",
                bot_id: "bot:one",
                chat_id: None,
                snapshot: None,
                skills_enabled: None,
                routine_model_grant: None,
            })
            .is_err()
    );
    assert_eq!(first.delete_bot_authority("bot:one").unwrap(), false);
    let (_, restarted) = store_at(&root);
    restarted.initialize().unwrap();
    assert!(restarted.get_bot_policy("bot:one").is_err());
    assert!(restarted.get_chat_policy("chat:one").is_err());
    assert!(restarted.audit_bot_inventory(&[]).unwrap().orphaned_bot_ids.is_empty());
}

/// ts: accepting Full access while keeping a review-first choice never overwrites it
#[test]
fn accepting_full_access_while_keeping_a_review_first_choice_never_overwrites_it() {
    let root = TempDir::new().unwrap();
    let (_, store) = store_at(&root);
    store.initialize().unwrap();
    let accepted = store.acknowledge_notice("device:new", &acknowledgement("continue_full"), None, true).unwrap();
    match accepted {
        BotNoticeStatus::Acknowledged { accepted_decision, .. } => {
            assert_eq!(accepted_decision, BotNoticeDecision::ContinueFull)
        }
        _ => panic!("expected acknowledged"),
    }
    store.acknowledge_notice("device:careful", &acknowledgement("customize_first"), None, false).unwrap();
    let kept = store.acknowledge_notice("device:careful", &acknowledgement("continue_full"), None, true).unwrap();
    match kept {
        BotNoticeStatus::Acknowledged { accepted_decision, .. } => {
            assert_eq!(accepted_decision, BotNoticeDecision::CustomizeFirst)
        }
        _ => panic!("expected acknowledged"),
    }
    assert!(matches!(
        store.notice_status("device:careful").unwrap(),
        BotNoticeStatus::Acknowledged { accepted_decision: BotNoticeDecision::CustomizeFirst, .. }
    ));
    let widened = store.acknowledge_notice("device:careful", &acknowledgement("continue_full"), None, false).unwrap();
    match widened {
        BotNoticeStatus::Acknowledged { accepted_decision, .. } => {
            assert_eq!(accepted_decision, BotNoticeDecision::ContinueFull)
        }
        _ => panic!("expected acknowledged"),
    }
}

/// ts: device notice revocation is isolated and survives restart
#[test]
fn device_notice_revocation_is_isolated_and_survives_restart() {
    let root = TempDir::new().unwrap();
    let (_, store) = store_at(&root);
    store.initialize().unwrap();
    let current = snapshot();
    let full = create_full(&store, &current, "bot:one");
    store.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    store.acknowledge_notice("device:b", &acknowledgement("customize_first"), None, false).unwrap();
    assert!(
        store
            .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
                audience_id: "device:b",
                bot_id: "bot:one",
                chat_id: None,
                snapshot: None,
                skills_enabled: None,
                routine_model_grant: None,
            })
            .is_err()
    );
    let mut custom = selection(&current);
    custom.shell_enabled = false;
    let binding = bind(&current, &custom);
    store
        .update_bot_policy(&StoreUpdateBotPolicyInput {
            bot_id: "bot:one",
            expected_revision: &full.revision,
            catalog: &current.catalog,
            access: &access_custom(&current.catalog.revision, &custom),
            binding: Some(&binding),
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
            assert_current: None,
        })
        .unwrap();
    let phone_a = store
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: "bot:one",
            chat_id: None,
            snapshot: Some(&current),
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    let phone_b = store
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:b",
            bot_id: "bot:one",
            chat_id: None,
            snapshot: Some(&current),
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    assert_eq!(store.revoke_notice_audience("device:a").unwrap(), true);
    assert!(phone_a.lease.signal().aborted());
    assert!(!phone_b.lease.signal().aborted());
    assert!(store.notice_status("device:a").unwrap().requires_acknowledgement());
    assert!(!store.notice_status("device:b").unwrap().requires_acknowledgement());
    let (_, restarted) = store_at(&root);
    restarted.initialize().unwrap();
    assert!(restarted.notice_status("device:a").unwrap().requires_acknowledgement());
    assert!(!restarted.notice_status("device:b").unwrap().requires_acknowledgement());
}

/// ts: create compensation refuses committed identity and cannot remove another Bot
#[test]
fn create_compensation_refuses_committed_identity_and_cannot_remove_another_bot() {
    let root = TempDir::new().unwrap();
    let (_, store) = store_at(&root);
    store.initialize().unwrap();
    store.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    let current = snapshot();
    let first = create_full(&store, &current, "bot:first");
    create_chat(&store, &current, "chat:first", "bot:first", &first.revision);
    create_full(&store, &current, "bot:second");
    let running = store
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: "bot:first",
            chat_id: Some("chat:first"),
            snapshot: None,
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    assert_eq!(store.rollback_uncommitted_bot_policy("bot:missing", false).unwrap(), false);
    let error = store.rollback_uncommitted_bot_policy("bot:first", true).expect_err("admission must fail");
    assert!(error.to_string().contains("committed Bot identity"), "{error}");
    assert_eq!(store.get_bot_policy("bot:first").unwrap().bot_id, "bot:first");
    assert_eq!(store.rollback_uncommitted_bot_policy("bot:first", false).unwrap(), true);
    assert!(running.lease.signal().aborted());
    assert!(store.get_bot_policy("bot:first").is_err());
    assert_eq!(store.get_bot_policy("bot:second").unwrap().bot_id, "bot:second");
    assert!(store.get_chat_policy("chat:first").is_err());
}

fn stale_model_snapshot() -> BotCapabilityCatalogSnapshot {
    let mut stale = inventory();
    stale["providers"][0]["models"][0]["modelFingerprint"] = json!(digest("model-with-old-context-window"));
    snapshot_for(&stale)
}

fn first_model_selection(source: &BotCapabilityCatalogSnapshot) -> BotCustomSelection {
    let provider = &source.resources.providers[0];
    let model = provider.models.iter().find(|model| model.source_id == "private-model").unwrap();
    let home = source.catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::BotHome).unwrap();
    BotCustomSelection {
        provider_id: provider.option.id.clone(),
        model_id: model.option.id.clone(),
        file_scope_ids: vec![home.id.clone()],
        shell_enabled: false,
        connection_ids: Vec::new(),
        skill_ids: Vec::new(),
        other_capability_ids: Vec::new(),
    }
}

fn create_stale_full_bot(
    store: &BotCapabilityStore,
    bot_id: &str,
) -> (BotCapabilityCatalogSnapshot, BotCustomSelection, aiden_bots::capability::shared::BotAccessView) {
    let stale = stale_model_snapshot();
    let chosen = first_model_selection(&stale);
    let binding = bind(&stale, &chosen);
    let view = store
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id,
            catalog: &stale.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": stale.catalog.revision,
                "confirmedForeground": true,
                "providerId": chosen.provider_id,
                "modelId": chosen.model_id,
            }),
            binding: None,
            model_binding: Some(&binding.provider),
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap();
    (stale, chosen, view)
}

/// ts: a stale model fingerprint is repaired at admission without widening or fencing authority
#[test]
fn a_stale_model_fingerprint_is_repaired_at_admission_without_widening_or_fencing_authority() {
    let root = TempDir::new().unwrap();
    let (_, first) = store_at(&root);
    first.initialize().unwrap();
    first.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    let (stale, chosen, view) = create_stale_full_bot(&first, "bot:chief");
    let reduced = first
        .create_chat_policy(&StoreCreateChatPolicyInput {
            chat_id: "chat:reduced",
            bot_id: "bot:chief",
            expected_bot_policy_revision: &view.revision,
            catalog: &stale.catalog,
            custom: Some(&serde_json::to_value(&chosen).unwrap()),
            assert_current: None,
        })
        .unwrap();
    let current_snapshot = snapshot();
    let current = first_model_selection(&current_snapshot);
    assert_eq!(current, chosen);
    let stale_binding = bind(&stale, &chosen);
    assert!(assert_bound_bot_provider_model_current(&stale_binding.provider, &current_snapshot).is_err());
    let admission = first
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: "bot:chief",
            chat_id: Some(&reduced.chat_id),
            snapshot: Some(&current_snapshot),
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    admission.lease.assert_current().unwrap();
    assert_eq!(format!("epoch:{}", admission.policy.policy_epoch), view.policy_epoch);
    assert_eq!(admission.model_authority.as_ref().unwrap().binding.source_model_id, "private-model");
    assert_eq!(admission.effective_custom.as_ref().unwrap().model_id, current.model_id);
    admission.lease.release();
    let (_, restarted) = store_at(&root);
    restarted.initialize().unwrap();
    let authority = restarted.get_bot_model_authority("bot:chief").unwrap().unwrap();
    assert_eq!(authority.selection.provider_id, current.provider_id);
    assert_eq!(authority.selection.model_id, current.model_id);
    let chat_after = restarted.get_chat_policy(&reduced.chat_id).unwrap();
    assert_eq!(chat_after.mode, "custom");
    assert_eq!(chat_after.custom.unwrap().model_id, current.model_id);
    let again = restarted
        .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: "bot:chief",
            chat_id: Some(&reduced.chat_id),
            snapshot: Some(&current_snapshot),
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    again.lease.release();
}

/// ts: model binding repair never covers a changed connection, image capability, or missing model
#[test]
fn model_binding_repair_never_covers_a_changed_connection_image_capability_or_missing_model() {
    let root = TempDir::new().unwrap();
    let (_, store) = store_at(&root);
    store.initialize().unwrap();
    store.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    let (_, chosen, _) = create_stale_full_bot(&store, "bot:chief");
    let mut reconnected = inventory();
    reconnected["providers"][0]["connectionFingerprint"] = json!(digest("provider-other-account"));
    let mut lost_images = inventory();
    lost_images["providers"][0]["models"][0]["supportsImages"] = json!(true);
    let mut removed = inventory();
    removed["providers"][0]["models"].as_array_mut().unwrap().remove(0);
    for source in [reconnected, lost_images, removed] {
        let snapshot = snapshot_for(&source);
        let error = admission_error(store.admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
            audience_id: "device:a",
            bot_id: "bot:chief",
            chat_id: None,
            snapshot: Some(&snapshot),
            skills_enabled: None,
            routine_model_grant: None,
        }));
        assert!(error.to_string().contains("Some selected Bot access changed"), "{error}");
    }
    let authority = store.get_bot_model_authority("bot:chief").unwrap().unwrap();
    assert_eq!(authority.selection.provider_id, chosen.provider_id);
    assert_eq!(authority.selection.model_id, chosen.model_id);
}

/// ts: a Custom Bot's stale model fingerprint fails closed and keeps its legacy ids verifiable
#[test]
fn a_custom_bots_stale_model_fingerprint_fails_closed_and_keeps_its_legacy_ids_verifiable() {
    let root = TempDir::new().unwrap();
    let (_, store) = store_at(&root);
    store.initialize().unwrap();
    store.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    let mut stale_inventory = inventory();
    stale_inventory["providers"][0]["models"][0]["modelFingerprint"] = json!(digest("model-with-old-context-window"));
    let legacy_mint = ClosureOpaqueIdMint(|namespace: OpaqueNamespace, source: &str, exact: &str| {
        mint_legacy_bot_capability_opaque_id(&KEY, namespace, source, exact).unwrap()
    });
    let legacy_stale =
        build_bot_capability_catalog_snapshot_from_value(&stale_inventory, BotNoticeStatus::Pending, &legacy_mint)
            .unwrap();
    let custom = first_model_selection(&legacy_stale);
    let stale_binding = bind(&legacy_stale, &custom);
    store
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id: "bot:custom",
            catalog: &legacy_stale.catalog,
            access: &access_custom(&legacy_stale.catalog.revision, &custom),
            binding: Some(&stale_binding),
            model_binding: None,
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap();
    let before = store.get_bot_binding("bot:custom").unwrap().unwrap();
    let tombstoned = with_bot_capability_tombstones(&snapshot(), std::slice::from_ref(&stale_binding)).unwrap();
    let error = admission_error(store.admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
        audience_id: "device:a",
        bot_id: "bot:custom",
        chat_id: None,
        snapshot: Some(&tombstoned),
        skills_enabled: None,
        routine_model_grant: None,
    }));
    assert!(error.to_string().contains("Some selected Bot access changed"), "{error}");
    let after = store.get_bot_binding("bot:custom").unwrap().unwrap();
    assert_eq!(after, before);
    assert_bound_bot_custom_selection_opaque_ids(&after, &create_bot_capability_opaque_id_mint(&KEY).unwrap()).unwrap();
}

fn source_inventory() -> Value {
    let mut value = inventory();
    value["otherCapabilities"].as_array_mut().unwrap().push(json!({
        "kind": "schedules",
        "label": "Schedules",
        "available": true,
        "capabilityFingerprint": digest("schedules")
    }));
    value
}

fn source_selection(current: &BotCapabilityCatalogSnapshot) -> BotCustomSelection {
    let mut custom = selection(current);
    custom.other_capability_ids = current.catalog.other_capabilities.iter().map(|o| o.id.clone()).collect();
    custom
}

/// ts: source-only admission ignores model availability but preserves Bot, chat, schedule and exact connection ceilings
#[test]
fn source_only_admission_ignores_model_availability_but_preserves_bot_chat_schedule_and_exact_connection_ceilings() {
    let source_snapshot = snapshot_for(&source_inventory());
    let source_catalog = source_snapshot.catalog.clone();
    let chosen = source_selection(&source_snapshot);
    let binding = bind(&source_snapshot, &chosen);
    let root = TempDir::new().unwrap();
    let (_, store) = store_at(&root);
    store.initialize().unwrap();
    store.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    let policy = store
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id: "bot:source",
            catalog: &source_catalog,
            access: &access_custom(&source_catalog.revision, &chosen),
            binding: Some(&binding),
            model_binding: None,
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap();
    let chat = store
        .create_chat_policy(&StoreCreateChatPolicyInput {
            chat_id: "chat:source",
            bot_id: &policy.bot_id,
            expected_bot_policy_revision: &policy.revision,
            catalog: &source_catalog,
            custom: None,
            assert_current: None,
        })
        .unwrap();
    assert!(
        store
            .admit(&aiden_bots::capability::store::BotCapabilityAdmitInput {
                audience_id: "device:a",
                bot_id: &policy.bot_id,
                chat_id: Some(&chat.chat_id),
                snapshot: None,
                skills_enabled: None,
                routine_model_grant: None,
            })
            .is_err()
    );
    let first = store
        .admit_connector_source(&aiden_bots::capability::store::BotCapabilityConnectorSourceInput {
            audience_id: "device:a",
            bot_id: &policy.bot_id,
            chat_id: &chat.chat_id,
            server_id: "private-mail",
            source_selection_ids: None,
        })
        .unwrap();
    assert_eq!(first.connection.as_ref().unwrap().source_id, "private-mail");
    first.lease.assert_current().unwrap();
    assert!(
        store
            .admit_connector_source(&aiden_bots::capability::store::BotCapabilityConnectorSourceInput {
                audience_id: "device:a",
                bot_id: &policy.bot_id,
                chat_id: &chat.chat_id,
                server_id: "unselected-server",
                source_selection_ids: None,
            })
            .is_err()
    );
    assert!(
        store
            .admit_connector_source(&aiden_bots::capability::store::BotCapabilityConnectorSourceInput {
                audience_id: "unknown-person",
                bot_id: &policy.bot_id,
                chat_id: &chat.chat_id,
                server_id: "private-mail",
                source_selection_ids: None,
            })
            .is_err()
    );
    let mut narrowed = source_selection(&source_snapshot);
    narrowed.connection_ids.clear();
    store
        .update_chat_policy(&StoreUpdateChatPolicyInput {
            chat_id: &chat.chat_id,
            expected_revision: &chat.revision,
            catalog: &source_catalog,
            access: &json!({
                "mode": "custom",
                "catalogRevision": source_catalog.revision,
                "expectedBotPolicyRevision": policy.revision,
                "custom": narrowed,
            }),
            assert_current: None,
        })
        .unwrap();
    assert!(first.lease.signal().aborted());
    assert!(
        store
            .admit_connector_source(&aiden_bots::capability::store::BotCapabilityConnectorSourceInput {
                audience_id: "device:a",
                bot_id: &policy.bot_id,
                chat_id: &chat.chat_id,
                server_id: "private-mail",
                source_selection_ids: None,
            })
            .is_err()
    );
    first.lease.release();
}

/// ts: a Full Bot's chat reduction grants only its host-minted source and Schedules IDs
#[test]
fn a_full_bots_chat_reduction_grants_only_its_host_minted_source_and_schedules_ids() {
    let source_snapshot = snapshot_for(&source_inventory());
    let source_catalog = source_snapshot.catalog.clone();
    let standard = snapshot();
    let root = TempDir::new().unwrap();
    let (_, store) = store_at(&root);
    store.initialize().unwrap();
    store.acknowledge_notice("device:a", &acknowledgement("continue_full"), None, false).unwrap();
    let policy = create_full(&store, &source_snapshot, "bot:source-full");
    let mut custom = source_selection(&source_snapshot);
    custom.connection_ids = vec![standard.catalog.connections[0].id.clone()];
    let chat = store
        .create_chat_policy(&StoreCreateChatPolicyInput {
            chat_id: "chat:source-full",
            bot_id: &policy.bot_id,
            expected_bot_policy_revision: &policy.revision,
            catalog: &source_catalog,
            custom: Some(&serde_json::to_value(&custom).unwrap()),
            assert_current: None,
        })
        .unwrap();
    let schedules = source_snapshot.resources.other_capabilities.iter().find(|row| row.kind == "schedules").unwrap();
    let server_id = standard.resources.connections[0].source_id.as_str();
    let connection_id = custom.connection_ids[0].as_str();
    let schedules_id = schedules.option.id.as_str();
    let allowed = store
        .admit_connector_source(&aiden_bots::capability::store::BotCapabilityConnectorSourceInput {
            audience_id: "device:a",
            bot_id: &policy.bot_id,
            chat_id: &chat.chat_id,
            server_id,
            source_selection_ids: Some((connection_id, schedules_id)),
        })
        .unwrap();
    allowed.lease.release();
    assert!(
        store
            .admit_connector_source(&aiden_bots::capability::store::BotCapabilityConnectorSourceInput {
                audience_id: "device:a",
                bot_id: &policy.bot_id,
                chat_id: &chat.chat_id,
                server_id,
                source_selection_ids: Some((standard.catalog.connections[1].id.as_str(), schedules_id)),
            })
            .is_err()
    );
    let mut no_schedules = custom.clone();
    no_schedules.other_capability_ids.clear();
    let no_schedules_view = store
        .update_chat_policy(&StoreUpdateChatPolicyInput {
            chat_id: &chat.chat_id,
            expected_revision: &chat.revision,
            catalog: &source_catalog,
            access: &json!({
                "mode": "custom",
                "catalogRevision": source_catalog.revision,
                "expectedBotPolicyRevision": policy.revision,
                "custom": no_schedules,
            }),
            assert_current: None,
        })
        .unwrap();
    assert_eq!(no_schedules_view.mode, "custom");
    assert!(
        store
            .admit_connector_source(&aiden_bots::capability::store::BotCapabilityConnectorSourceInput {
                audience_id: "device:a",
                bot_id: &policy.bot_id,
                chat_id: &chat.chat_id,
                server_id,
                source_selection_ids: Some((connection_id, schedules_id)),
            })
            .is_err()
    );
}

// Keep helper imports referenced when test bodies change.
const _: fn() -> aiden_bots::capability::store_core::BotCapabilityState = empty_bot_capability_state;
const _: fn(&BotCapabilityCatalogSnapshot) -> BotCapabilityCatalog = catalog_of;
const _: Option<AtomicBool> = None;
