//! port-of: main/services/bot-capability-state-checkpoint.test.ts

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use serde_json::Value;

use aiden_bots::capability::contracts::{
    BootstrapMarkerPhase, BotCapabilityBootstrapMarker, BotCapabilityBootstrapMarkerState, BotCapabilityRollbackAnchor,
};
use aiden_bots::capability::errors::BotCapabilityUnavailableError;
use aiden_bots::capability::shared::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BotCapabilityCatalog, BotNoticeStatus, CapResult, CapabilityError, base64url_no_pad,
};
use aiden_bots::capability::state_checkpoint::{
    BOT_CAPABILITY_STATE_HEAD_FILE, BotCapabilityInitialBootstrapDisposition, BotCapabilityPersistence,
    BotCapabilityStateCheckpoint, BotCapabilityStateCheckpointOptions, boxed_any,
    create_bot_capability_state_checkpoint, with_bot_capability_state_checkpoint,
};
use aiden_bots::capability::store::{
    BOT_CAPABILITY_STATE_FILE, BotCapabilityStore, BotCapabilityStoreOptions, StoreCreateBotPolicyInput,
    StoreCreateChatPolicyInput,
};
use aiden_bots::capability::store_core::{BotCapabilityRevisionKind, BotCapabilityState, empty_bot_capability_state};
use aiden_bots::capability_key_store::{BotCapabilityOpaqueKeyStore, BotCapabilityOpaqueKeyStoreOptions};
use aiden_bots::runtime_inventory_lease::{BotRuntimeInventoryLeaseRegistry, BotRuntimeInventoryMutation};
use tempfile::TempDir;

use crate::capability_support::digest;

const STATE_FILE: &str = BOT_CAPABILITY_STATE_FILE;
const HEAD_FILE: &str = BOT_CAPABILITY_STATE_HEAD_FILE;

#[derive(Clone)]
struct MemoryMarker {
    value: Arc<Mutex<Option<BotCapabilityBootstrapMarkerState>>>,
    fail_after_phase: Arc<Mutex<Option<BootstrapMarkerPhase>>>,
    reads: Arc<AtomicUsize>,
}

impl BotCapabilityBootstrapMarker for MemoryMarker {
    fn load(&self) -> Result<Option<BotCapabilityBootstrapMarkerState>, BotCapabilityUnavailableError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.value.lock().unwrap().clone())
    }

    fn store(
        &self,
        next: &BotCapabilityBootstrapMarkerState,
        expected: Option<&BotCapabilityBootstrapMarkerState>,
    ) -> Result<(), BotCapabilityUnavailableError> {
        {
            let current = self.value.lock().unwrap();
            if *current != expected.cloned() {
                return Err(BotCapabilityUnavailableError::with_message("marker conflict"));
            }
        }
        *self.value.lock().unwrap() = Some(next.clone());
        {
            let mut fail = self.fail_after_phase.lock().unwrap();
            if *fail == Some(next.phase) {
                *fail = None;
                return Err(BotCapabilityUnavailableError::with_message(format!(
                    "simulated marker crash after {}",
                    next.phase.as_str()
                )));
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
struct MemoryAnchor {
    value: Arc<Mutex<Option<String>>>,
    fail_next_store: Arc<AtomicBool>,
    marker: MemoryMarker,
    reads: Arc<AtomicUsize>,
}

impl MemoryAnchor {
    fn new() -> Self {
        Self {
            value: Arc::new(Mutex::new(None)),
            fail_next_store: Arc::new(AtomicBool::new(false)),
            marker: MemoryMarker {
                value: Arc::new(Mutex::new(None)),
                fail_after_phase: Arc::new(Mutex::new(None)),
                reads: Arc::new(AtomicUsize::new(0)),
            },
            reads: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn value(&self) -> Option<String> {
        self.value.lock().unwrap().clone()
    }

    fn set_value(&self, value: Option<String>) {
        *self.value.lock().unwrap() = value;
    }

    fn marker_value(&self) -> Option<BotCapabilityBootstrapMarkerState> {
        self.marker.value.lock().unwrap().clone()
    }

    fn fail_next_store(&self, fail: bool) {
        self.fail_next_store.store(fail, Ordering::SeqCst);
    }

    fn fail_marker_after(&self, phase: Option<BootstrapMarkerPhase>) {
        *self.marker.fail_after_phase.lock().unwrap() = phase;
    }

    fn reset_reads(&self) {
        self.reads.store(0, Ordering::SeqCst);
        self.marker.reads.store(0, Ordering::SeqCst);
    }

    fn total_authority_reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst) + self.marker.reads.load(Ordering::SeqCst)
    }
}

impl BotCapabilityRollbackAnchor for MemoryAnchor {
    fn load(&self) -> Result<Option<String>, BotCapabilityUnavailableError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.value())
    }

    fn store(&self, value: &str, expected: Option<&str>) -> Result<(), BotCapabilityUnavailableError> {
        {
            let current = self.value.lock().unwrap();
            if current.as_deref() != expected {
                return Err(BotCapabilityUnavailableError::with_message("anchor conflict"));
            }
        }
        if self.fail_next_store.swap(false, Ordering::SeqCst) {
            return Err(BotCapabilityUnavailableError::with_message("simulated anchor crash"));
        }
        self.set_value(Some(value.to_owned()));
        Ok(())
    }
}

fn service_root(root: &TempDir) -> PathBuf {
    root.path().join("bot-service")
}

#[derive(Default)]
struct Seams {
    before_head_write: Option<Arc<dyn Fn(&str) -> CapResult<()> + Send + Sync>>,
    after_head_write: Option<Arc<dyn Fn(&str) -> CapResult<()> + Send + Sync>>,
}

fn protected_store_with(
    root: &TempDir,
    anchor: &MemoryAnchor,
    seams: Seams,
    inspect: Arc<dyn Fn() -> BotCapabilityInitialBootstrapDisposition + Send + Sync>,
) -> BotCapabilityStore {
    let service_root_path = service_root(root);
    let key_root = service_root_path.clone();
    let key_store = BotCapabilityOpaqueKeyStore::new(
        BotCapabilityOpaqueKeyStoreOptions::new(move || key_root.clone()).with_random_key(|| vec![31u8; 32]),
    );
    let checkpoint_root = service_root_path.clone();
    let checkpoint = create_bot_capability_state_checkpoint(BotCapabilityStateCheckpointOptions {
        root: Arc::new(move || Ok(checkpoint_root.clone())),
        key_store,
        anchor: Arc::new(anchor.clone()),
        bootstrap_marker: Arc::new(anchor.marker.clone()),
        inspect_initial_bootstrap: inspect,
        before_head_write: seams.before_head_write,
        after_head_write: seams.after_head_write,
    });
    let incarnation = Arc::new(AtomicU64::new(0));
    BotCapabilityStore::new(
        BotCapabilityStoreOptions::new({
            let service_root_path = service_root(root);
            move || service_root_path.clone()
        })
        .with_now(|| 42)
        .with_mint_revision(|kind: BotCapabilityRevisionKind, sequence| {
            format!("revision:{}:{sequence}", kind.as_str())
        })
        .with_mint_incarnation(move || {
            let value = incarnation.fetch_add(1, Ordering::SeqCst) + 1;
            base64url_no_pad(&[value as u8; 32])
        })
        .with_leases(Arc::new(aiden_bots::capability_lease::BotCapabilityLeaseRegistry::new()))
        .with_checkpoint(checkpoint),
    )
}

fn protected_store(root: &TempDir, anchor: &MemoryAnchor) -> BotCapabilityStore {
    protected_store_with(root, anchor, Seams::default(), Arc::new(|| BotCapabilityInitialBootstrapDisposition::Clean))
}

fn test_catalog() -> BotCapabilityCatalog {
    BotCapabilityCatalog {
        revision: "catalog:one".to_owned(),
        providers: Vec::new(),
        file_scopes: Vec::new(),
        shell_available: false,
        connections: Vec::new(),
        skills: Vec::new(),
        skills_enabled: None,
        other_capabilities: Vec::new(),
        notice: BotNoticeStatus::Pending.to_value(),
    }
}

fn add_full_policy(store: &BotCapabilityStore, bot_id: &str) {
    let catalog = test_catalog();
    let access = serde_json::json!({
        "accessMode": "full",
        "catalogRevision": "catalog:one",
        "confirmedForeground": true,
    });
    store
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id,
            catalog: &catalog,
            access: &access,
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap();
}

fn read_head(root: &TempDir) -> (String, i64) {
    let text = std::fs::read_to_string(service_root(root).join(HEAD_FILE)).unwrap();
    let value: Value = serde_json::from_str(&text).unwrap();
    (value["phase"].as_str().unwrap_or("").to_owned(), value["sequence"].as_i64().unwrap_or(0))
}

fn copy_dir(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).unwrap();
    for entry in std::fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let dest = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &dest);
        } else {
            std::fs::copy(entry.path(), dest).unwrap();
        }
    }
}

fn as_unavailable(error: &CapabilityError) -> &str {
    match error {
        CapabilityError::Unavailable(message) => message,
        other => panic!("expected unavailable, got {other}"),
    }
}

struct InMemoryPersistence {
    value: Mutex<BotCapabilityState>,
}

impl BotCapabilityPersistence for InMemoryPersistence {
    fn load(&self) -> CapResult<BotCapabilityState> {
        Ok(self.value.lock().unwrap().clone())
    }

    fn save(&self, next: &BotCapabilityState, is_current: &dyn Fn() -> bool) -> CapResult<()> {
        if !is_current() {
            return Err(CapabilityError::Message("Bot runtime capabilities changed.".to_owned()));
        }
        *self.value.lock().unwrap() = next.clone();
        Ok(())
    }

    fn update(
        &self,
        mutation: &mut dyn FnMut(&mut BotCapabilityState) -> CapResult<Box<dyn Any + Send>>,
        is_current: &dyn Fn() -> bool,
    ) -> CapResult<Box<dyn Any + Send>> {
        let mut next = self.value.lock().unwrap().clone();
        let result = mutation(&mut next)?;
        if !is_current() {
            return Err(CapabilityError::Message("Bot runtime capabilities changed.".to_owned()));
        }
        *self.value.lock().unwrap() = next;
        Ok(result)
    }

    fn loaded_from_corrupt_file(&self) -> CapResult<bool> {
        Ok(false)
    }

    fn loaded_from_unsafe_file(&self) -> CapResult<bool> {
        Ok(false)
    }

    fn loaded_disk_contents(&self) -> CapResult<Option<Vec<u8>>> {
        Ok(None)
    }
}

struct BlockingCheckpoint {
    state: Mutex<(bool, bool)>, // entered, released
    cond: Condvar,
}

impl BotCapabilityStateCheckpoint for BlockingCheckpoint {
    fn initialize(&self, _state: &BotCapabilityState, _present: bool) -> CapResult<()> {
        Ok(())
    }

    fn commit(
        &self,
        _previous: &BotCapabilityState,
        _next: &BotCapabilityState,
        publish: &mut dyn FnMut() -> CapResult<Box<dyn Any + Send>>,
    ) -> CapResult<Box<dyn Any + Send>> {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        self.cond.notify_all();
        while !state.1 {
            state = self.cond.wait(state).unwrap();
        }
        drop(state);
        publish()
    }
}

/// ts: checkpoint persistence forwards the inventory fence through its publication callback
#[test]
fn checkpoint_persistence_forwards_the_inventory_fence_through_its_publication_callback() {
    let persistence = Arc::new(InMemoryPersistence { value: Mutex::new(empty_bot_capability_state()) });
    let persistence_trait: Arc<dyn BotCapabilityPersistence> = persistence.clone();
    let checkpoint = Arc::new(BlockingCheckpoint { state: Mutex::new((false, false)), cond: Condvar::new() });
    let protected = with_bot_capability_state_checkpoint(persistence_trait, checkpoint.clone());
    protected.load().unwrap();
    let inventory = BotRuntimeInventoryLeaseRegistry::new();
    let lease = inventory.acquire();
    let lease_clone = lease.clone();
    let protected_clone = Arc::clone(&protected);
    let handle = thread::spawn(move || {
        let is_current = move || lease_clone.assert_current().is_ok();
        protected_clone.update(
            &mut |draft| {
                draft.sequence += 1;
                Ok(boxed_any(7usize))
            },
            &is_current,
        )
    });
    {
        let mut state = checkpoint.state.lock().unwrap();
        while !state.0 {
            state = checkpoint.cond.wait(state).unwrap();
        }
    }
    inventory.invalidate(BotRuntimeInventoryMutation::SkillContent);
    {
        let mut state = checkpoint.state.lock().unwrap();
        state.1 = true;
        checkpoint.cond.notify_all();
    }
    let error = match handle.join().unwrap() {
        Err(error) => error,
        Ok(_) => panic!("update must fail"),
    };
    assert!(error.to_string().contains("capabilities changed"), "{error}");
    assert_eq!(persistence.value.lock().unwrap().sequence, 0);
}

/// ts: independent authority rejects a valid older capability document
#[test]
fn independent_authority_rejects_a_valid_older_capability_document() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let first = protected_store(&root, &anchor);
    first.initialize().unwrap();
    let old_state = std::fs::read(service_root(&root).join(STATE_FILE)).unwrap();
    add_full_policy(&first, "bot:one");
    std::fs::write(service_root(&root).join(STATE_FILE), old_state).unwrap();
    let restarted = protected_store(&root, &anchor);
    let error = restarted.initialize().unwrap_err();
    assert!(as_unavailable(&error).contains("independent rollback authority"), "{error}");
}

/// ts: independent authority rejects offline rollback that resurrects a deleted Bot's access
#[test]
fn independent_authority_rejects_offline_rollback_that_resurrects_a_deleted_bots_access() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let first = protected_store(&root, &anchor);
    first.initialize().unwrap();
    add_full_policy(&first, "bot:one");
    let active_state = std::fs::read(service_root(&root).join(STATE_FILE)).unwrap();
    assert_eq!(first.delete_bot_authority("bot:one").unwrap(), true);
    std::fs::write(service_root(&root).join(STATE_FILE), active_state).unwrap();
    let restarted = protected_store(&root, &anchor);
    let error = restarted.initialize().unwrap_err();
    assert!(as_unavailable(&error).contains("independent rollback authority"), "{error}");
}

/// ts: incarnations share the protected high-water chain and ignore the retired sidecar
#[test]
fn incarnations_share_the_protected_high_water_chain_and_ignore_the_retired_sidecar() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let first = protected_store(&root, &anchor);
    first.initialize().unwrap();
    let original = first
        .reconcile_namespace(
            aiden_bots::capability::store_core::BotCapabilityIncarnationNamespace::Provider,
            &[aiden_bots::capability::store_core::BotCapabilityIncarnationInput {
                source_id: "provider-one".to_owned(),
                credential_signature: digest("credential-a"),
            }],
            None,
        )
        .unwrap();
    let original_state = std::fs::read(service_root(&root).join(STATE_FILE)).unwrap();
    let rotated = first
        .reconcile_namespace(
            aiden_bots::capability::store_core::BotCapabilityIncarnationNamespace::Provider,
            &[aiden_bots::capability::store_core::BotCapabilityIncarnationInput {
                source_id: "provider-one".to_owned(),
                credential_signature: digest("credential-b"),
            }],
            None,
        )
        .unwrap();
    assert_ne!(rotated[0].credential_incarnation, original[0].credential_incarnation);
    std::fs::write(
        service_root(&root).join("bot-capability-incarnations.json"),
        r#"{"version":1,"namespaces":{"provider":[],"mcp":[],"skill":[]}}"#,
    )
    .unwrap();
    let again = first
        .reconcile_namespace(
            aiden_bots::capability::store_core::BotCapabilityIncarnationNamespace::Provider,
            &[aiden_bots::capability::store_core::BotCapabilityIncarnationInput {
                source_id: "provider-one".to_owned(),
                credential_signature: digest("credential-b"),
            }],
            None,
        )
        .unwrap();
    assert_eq!(again[0], rotated[0]);
    std::fs::write(service_root(&root).join(STATE_FILE), original_state).unwrap();
    let restarted = protected_store(&root, &anchor);
    let error = restarted.initialize().unwrap_err();
    assert!(as_unavailable(&error).contains("independent rollback authority"), "{error}");
}

/// ts: an interrupted incarnation commit recovers exactly the published generation
#[test]
fn an_interrupted_incarnation_commit_recovers_exactly_the_published_generation() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let first = protected_store(&root, &anchor);
    first.initialize().unwrap();
    anchor.fail_next_store(true);
    let error = first
        .reconcile_namespace(
            aiden_bots::capability::store_core::BotCapabilityIncarnationNamespace::Skill,
            &[aiden_bots::capability::store_core::BotCapabilityIncarnationInput {
                source_id: "skill-one".to_owned(),
                credential_signature: digest("absent"),
            }],
            None,
        )
        .unwrap_err();
    assert!(matches!(error, CapabilityError::CommitUncertain(_)));
    let published: Value =
        serde_json::from_str(&std::fs::read_to_string(service_root(&root).join(STATE_FILE)).unwrap()).unwrap();
    let published_resource = published["incarnations"]["skill"][0]["resourceIncarnation"].as_str().unwrap().to_owned();
    let restarted = protected_store(&root, &anchor);
    restarted.initialize().unwrap();
    let recovered = restarted
        .reconcile_namespace(
            aiden_bots::capability::store_core::BotCapabilityIncarnationNamespace::Skill,
            &[aiden_bots::capability::store_core::BotCapabilityIncarnationInput {
                source_id: "skill-one".to_owned(),
                credential_signature: digest("absent"),
            }],
            None,
        )
        .unwrap();
    assert_eq!(recovered[0].resource_incarnation, published_resource);
}

/// ts: an unchanged incarnation reconcile answers without reading the rollback authority
#[test]
fn an_unchanged_incarnation_reconcile_answers_without_reading_the_rollback_authority() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let store = protected_store(&root, &anchor);
    store.initialize().unwrap();
    let resources = vec![
        aiden_bots::capability::store_core::BotCapabilityIncarnationInput {
            source_id: "server-one".to_owned(),
            credential_signature: digest("one"),
        },
        aiden_bots::capability::store_core::BotCapabilityIncarnationInput {
            source_id: "server-two".to_owned(),
            credential_signature: digest("two"),
        },
    ];
    let namespace = aiden_bots::capability::store_core::BotCapabilityIncarnationNamespace::Mcp;
    let minted = store.reconcile_namespace(namespace, &resources, None).unwrap();
    let committed_anchor = anchor.value();
    let committed_head = read_head(&root);
    anchor.reset_reads();
    for _ in 0..3 {
        assert_eq!(store.reconcile_namespace(namespace, &resources, None).unwrap(), minted);
    }
    assert_eq!(anchor.total_authority_reads(), 0);
    assert_eq!(anchor.value(), committed_anchor);
    assert_eq!(read_head(&root), committed_head);
    let rotated = store
        .reconcile_namespace(
            namespace,
            &[aiden_bots::capability::store_core::BotCapabilityIncarnationInput {
                source_id: "server-one".to_owned(),
                credential_signature: digest("rotated"),
            }],
            None,
        )
        .unwrap();
    assert!(anchor.total_authority_reads() > 0);
    assert_ne!(rotated[0].credential_incarnation, minted[0].credential_incarnation);
    assert_eq!(rotated[0].resource_incarnation, minted[0].resource_incarnation);
    assert_ne!(anchor.value(), committed_anchor);
    let returned = store.reconcile_namespace(namespace, &resources[1..], None).unwrap();
    let restarted = protected_store(&root, &anchor);
    restarted.initialize().unwrap();
    assert_eq!(restarted.reconcile_namespace(namespace, &resources[1..], None).unwrap(), returned);
}

/// ts: an unchanged incarnation reconcile still refuses after an uncertain commit
#[test]
fn an_unchanged_incarnation_reconcile_still_refuses_after_an_uncertain_commit() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let store = protected_store(&root, &anchor);
    store.initialize().unwrap();
    let namespace = aiden_bots::capability::store_core::BotCapabilityIncarnationNamespace::Skill;
    let resources = vec![aiden_bots::capability::store_core::BotCapabilityIncarnationInput {
        source_id: "skill-one".to_owned(),
        credential_signature: digest("one"),
    }];
    store.reconcile_namespace(namespace, &resources, None).unwrap();
    anchor.fail_next_store(true);
    let error = store
        .reconcile_namespace(
            namespace,
            &[aiden_bots::capability::store_core::BotCapabilityIncarnationInput {
                source_id: "skill-one".to_owned(),
                credential_signature: digest("two"),
            }],
            None,
        )
        .unwrap_err();
    assert!(matches!(error, CapabilityError::CommitUncertain(_)));
    let error = store.reconcile_namespace(namespace, &resources, None).unwrap_err();
    assert!(as_unavailable(&error).contains("uncertain commit"), "{error}");
}

/// main stops every Bot until a restart here (bot-capability-state-checkpoint.ts:457-461), though
/// nothing was written.
#[test]
fn a_save_that_lost_its_place_before_it_wrote_anything_leaves_the_store_usable() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let store = protected_store(&root, &anchor);
    store.initialize().unwrap();
    let state = service_root(&root).join(STATE_FILE);
    let saved = std::fs::read(&state).unwrap();
    let accept = |still_current: &dyn Fn() -> CapResult<()>| {
        let answer = serde_json::json!({
            "version": BOT_FULL_ACCESS_NOTICE_VERSION, "decision": "continue_full", "confirmedForeground": true,
        });
        store.acknowledge_notice("device:a", &answer, Some(still_current), false)
    };

    // What it stands on changes while it is being saved, at each point where the store asks.
    for good_for in 1..4 {
        let asked = AtomicUsize::new(0);
        let changing = || match asked.fetch_add(1, Ordering::SeqCst) {
            calls if calls < good_for => Ok(()),
            _ => Err(CapabilityError::Message("Bot runtime capabilities changed.".to_owned())),
        };
        assert_eq!(accept(&changing).unwrap_err().to_string(), "Bot runtime capabilities changed.");
        assert_eq!(std::fs::read(&state).unwrap(), saved);
        assert!(store.notice_status("device:a").unwrap().requires_acknowledgement());
    }

    assert!(!accept(&|| Ok(())).unwrap().requires_acknowledgement());
    let restarted = protected_store(&root, &anchor);
    restarted.initialize().unwrap();
    assert!(!restarted.notice_status("device:a").unwrap().requires_acknowledgement());
}

/// ts: initial bootstrap supports clean and one-time legacy profiles but rejects unknown inventory
#[test]
fn initial_bootstrap_supports_clean_and_one_time_legacy_profiles_but_rejects_unknown_inventory() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let disposition = Arc::new(Mutex::new(BotCapabilityInitialBootstrapDisposition::Deny));
    let store = protected_store_with(&root, &anchor, Seams::default(), {
        let disposition = Arc::clone(&disposition);
        Arc::new(move || *disposition.lock().unwrap())
    });
    let error = store.initialize().unwrap_err();
    assert!(as_unavailable(&error).contains("authority is missing"), "{error}");
    assert_eq!(anchor.value(), None);
    assert_eq!(anchor.marker_value(), None);
    *disposition.lock().unwrap() = BotCapabilityInitialBootstrapDisposition::Clean;
    store.initialize().unwrap();
    assert!(anchor.value().is_some());
    let marker = anchor.marker_value().unwrap();
    assert_eq!(marker.phase, BootstrapMarkerPhase::Consumed);
    assert_eq!(read_head(&root), ("committed".to_owned(), 0));
}

/// ts: a first legacy profile consumes bootstrap once and migrates explicit Full policies
#[test]
fn a_first_legacy_profile_consumes_bootstrap_once_and_migrates_explicit_full_policies() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let store = protected_store_with(
        &root,
        &anchor,
        Seams::default(),
        Arc::new(|| BotCapabilityInitialBootstrapDisposition::Legacy),
    );
    store.initialize().unwrap();
    let bots = vec!["bot:legacy".to_owned()];
    let chats = vec![("chat:legacy".to_owned(), "bot:legacy".to_owned())];
    let policies = store
        .migrate_legacy_bots_to_full(&aiden_bots::capability::store_core::MigrateLegacyBotsInput {
            bot_ids: &bots,
            archived_bot_ids: None,
            chats: Some(&chats),
            catalog_revision: "catalog:one",
            confirmed_explicit_full: true,
        })
        .unwrap();
    assert_eq!(policies[0].access_mode, "full");
    assert_eq!(store.get_chat_policy("chat:legacy").unwrap().mode, "inherit");
    assert_eq!(anchor.marker_value().unwrap().phase, BootstrapMarkerPhase::Consumed);
}

/// ts: a consumed marker blocks authority loss from reopening legacy Full migration
#[test]
fn a_consumed_marker_blocks_authority_loss_from_reopening_legacy_full_migration() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let first = protected_store_with(
        &root,
        &anchor,
        Seams::default(),
        Arc::new(|| BotCapabilityInitialBootstrapDisposition::Legacy),
    );
    first.initialize().unwrap();
    let bots = vec!["bot:legacy".to_owned()];
    first
        .migrate_legacy_bots_to_full(&aiden_bots::capability::store_core::MigrateLegacyBotsInput {
            bot_ids: &bots,
            archived_bot_ids: None,
            chats: None,
            catalog_revision: "catalog:one",
            confirmed_explicit_full: true,
        })
        .unwrap();
    std::fs::remove_dir_all(service_root(&root)).unwrap();
    anchor.set_value(None);
    let restarted = protected_store_with(
        &root,
        &anchor,
        Seams::default(),
        Arc::new(|| BotCapabilityInitialBootstrapDisposition::Legacy),
    );
    let error = restarted.initialize().unwrap_err();
    assert!(as_unavailable(&error).contains("bootstrap was consumed"), "{error}");
    assert_eq!(anchor.value(), None);
    assert_eq!(anchor.marker_value().unwrap().phase, BootstrapMarkerPhase::Consumed);
}

/// ts: key-bound bootstrap marker resumes crashes idempotently and mismatched keys fail closed
#[test]
fn key_bound_bootstrap_marker_resumes_crashes_idempotently_and_mismatched_keys_fail_closed() {
    // after pending claim
    {
        let root = TempDir::new().unwrap();
        let anchor = MemoryAnchor::new();
        anchor.fail_marker_after(Some(BootstrapMarkerPhase::Pending));
        let error = protected_store(&root, &anchor).initialize().unwrap_err();
        assert!(error.to_string().contains("simulated marker crash after pending"), "{error}");
        assert_eq!(anchor.value(), None);
        assert_eq!(anchor.marker_value().unwrap().phase, BootstrapMarkerPhase::Pending);
        protected_store(&root, &anchor).initialize().unwrap();
        assert!(anchor.value().is_some());
        assert_eq!(anchor.marker_value().unwrap().phase, BootstrapMarkerPhase::Consumed);
    }
    // after anchor creation
    {
        let root = TempDir::new().unwrap();
        let anchor = MemoryAnchor::new();
        anchor.fail_marker_after(Some(BootstrapMarkerPhase::Consumed));
        let error = protected_store(&root, &anchor).initialize().unwrap_err();
        assert!(error.to_string().contains("simulated marker crash after consumed"), "{error}");
        assert!(anchor.value().is_some());
        assert_eq!(anchor.marker_value().unwrap().phase, BootstrapMarkerPhase::Consumed);
        protected_store(&root, &anchor).initialize().unwrap();
        assert_eq!(read_head(&root), ("committed".to_owned(), 0));
    }
    // pending marker with a replaced local key
    {
        let root = TempDir::new().unwrap();
        let anchor = MemoryAnchor::new();
        anchor.fail_marker_after(Some(BootstrapMarkerPhase::Pending));
        assert!(protected_store(&root, &anchor).initialize().is_err());
        std::fs::write(service_root(&root).join("capability-opaque-key.bin"), vec![32u8; 32]).unwrap();
        let error = protected_store(&root, &anchor).initialize().unwrap_err();
        assert!(as_unavailable(&error).contains("does not match its installation key"), "{error}");
    }
}

/// ts: restoring state, local head, seal, and opaque key together cannot roll back authority
#[test]
fn restoring_state_local_head_seal_and_opaque_key_together_cannot_roll_back_authority() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let first = protected_store(&root, &anchor);
    first.initialize().unwrap();
    add_full_policy(&first, "bot:one");
    first
        .acknowledge_notice(
            "device:a",
            &serde_json::json!({
                "version": BOT_FULL_ACCESS_NOTICE_VERSION,
                "decision": "continue_full",
                "confirmedForeground": true,
            }),
            None,
            false,
        )
        .unwrap();
    std::fs::write(service_root(&root).join("bot-capability-migration-seal.json"), r#"{"version":1,"sealedAt":42}"#)
        .unwrap();
    let snapshot = root.path().join("old-bot-service-snapshot");
    copy_dir(&service_root(&root), &snapshot);
    first.revoke_notice_audience("device:a").unwrap();
    std::fs::remove_dir_all(service_root(&root)).unwrap();
    copy_dir(&snapshot, &service_root(&root));
    let restarted = protected_store(&root, &anchor);
    let error = restarted.initialize().unwrap_err();
    assert!(as_unavailable(&error).contains("independent rollback authority"), "{error}");
}

/// ts: deleting only the local crash journal is repaired from independent authority
#[test]
fn deleting_only_the_local_crash_journal_is_repaired_from_independent_authority() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let first = protected_store(&root, &anchor);
    first.initialize().unwrap();
    std::fs::remove_file(service_root(&root).join(HEAD_FILE)).unwrap();
    protected_store(&root, &anchor).initialize().unwrap();
    assert_eq!(read_head(&root), ("committed".to_owned(), 0));
}

/// ts: an interrupted commit before state publication recovers only the previous authority
#[test]
fn an_interrupted_commit_before_state_publication_recovers_only_the_previous_authority() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let crash_on_pending = Arc::new(AtomicBool::new(false));
    let first = protected_store_with(
        &root,
        &anchor,
        Seams {
            before_head_write: None,
            after_head_write: Some({
                let crash_on_pending = Arc::clone(&crash_on_pending);
                Arc::new(move |phase: &str| {
                    if phase == "pending" && crash_on_pending.load(Ordering::SeqCst) {
                        Err(CapabilityError::Message("simulated crash".to_owned()))
                    } else {
                        Ok(())
                    }
                })
            }),
        },
        Arc::new(|| BotCapabilityInitialBootstrapDisposition::Clean),
    );
    first.initialize().unwrap();
    crash_on_pending.store(true, Ordering::SeqCst);
    let catalog = test_catalog();
    let access =
        serde_json::json!({ "accessMode": "full", "catalogRevision": "catalog:one", "confirmedForeground": true });
    let error = first
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id: "bot:one",
            catalog: &catalog,
            access: &access,
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap_err();
    assert!(error.to_string().contains("simulated crash"), "{error}");
    let restarted = protected_store(&root, &anchor);
    restarted.initialize().unwrap();
    assert!(restarted.get_bot_policy("bot:one").is_err());
    assert_eq!(read_head(&root), ("committed".to_owned(), 0));
}

/// ts: an interrupted commit after state publication recovers exactly the new authority
#[test]
fn an_interrupted_commit_after_state_publication_recovers_exactly_the_new_authority() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let first = protected_store(&root, &anchor);
    first.initialize().unwrap();
    anchor.fail_next_store(true);
    let catalog = test_catalog();
    let access =
        serde_json::json!({ "accessMode": "full", "catalogRevision": "catalog:one", "confirmedForeground": true });
    let error = first
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id: "bot:one",
            catalog: &catalog,
            access: &access,
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap_err();
    assert!(matches!(error, CapabilityError::CommitUncertain(_)));
    assert_eq!(read_head(&root).0, "pending");
    let error = first.get_bot_policy("bot:one").unwrap_err();
    let message = as_unavailable(&error).to_lowercase();
    assert!(message.contains("restart aiden"), "{error}");
    let restarted = protected_store(&root, &anchor);
    restarted.initialize().unwrap();
    assert_eq!(restarted.get_bot_policy("bot:one").unwrap().access_mode, "full");
    assert_eq!(read_head(&root), ("committed".to_owned(), 1));
}

/// ts: checkpoint authentication is bound to the opaque key
#[test]
fn checkpoint_authentication_is_bound_to_the_opaque_key() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let first = protected_store(&root, &anchor);
    first.initialize().unwrap();
    let path = service_root(&root).join(HEAD_FILE);
    let mut head: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mac = head["mac"].as_str().unwrap().to_owned();
    let last = if mac.ends_with('0') { '1' } else { '0' };
    head["mac"] = Value::String(format!("{}{}", &mac[..mac.len() - 1], last));
    std::fs::write(&path, serde_json::to_string(&head).unwrap()).unwrap();
    let restarted = protected_store(&root, &anchor);
    let error = restarted.initialize().unwrap_err();
    assert!(as_unavailable(&error).contains("authentication failed"), "{error}");
}

/// ts: record deletions advance the authenticated document commit sequence
#[test]
fn record_deletions_advance_the_authenticated_document_commit_sequence() {
    // notice revocation
    {
        let root = TempDir::new().unwrap();
        let anchor = MemoryAnchor::new();
        let store = protected_store(&root, &anchor);
        store.initialize().unwrap();
        add_full_policy(&store, "bot:one");
        store
            .acknowledge_notice(
                "device:a",
                &serde_json::json!({
                    "version": BOT_FULL_ACCESS_NOTICE_VERSION,
                    "decision": "continue_full",
                    "confirmedForeground": true,
                }),
                None,
                false,
            )
            .unwrap();
        assert_eq!(store.revoke_notice_audience("device:a").unwrap(), true);
        assert_eq!(read_head(&root), ("committed".to_owned(), 3));
    }
    // chat policy deletion
    {
        let root = TempDir::new().unwrap();
        let anchor = MemoryAnchor::new();
        let store = protected_store(&root, &anchor);
        store.initialize().unwrap();
        add_full_policy(&store, "bot:one");
        let policy = store.get_bot_policy("bot:one").unwrap();
        let catalog = test_catalog();
        store
            .create_chat_policy(&StoreCreateChatPolicyInput {
                chat_id: "chat:one",
                bot_id: "bot:one",
                expected_bot_policy_revision: &policy.revision,
                catalog: &catalog,
                custom: None,
                assert_current: None,
            })
            .unwrap();
        assert_eq!(store.delete_chat_policy("chat:one", "bot:one").unwrap(), true);
        assert_eq!(read_head(&root), ("committed".to_owned(), 3));
    }
    // uncommitted Bot policy rollback
    {
        let root = TempDir::new().unwrap();
        let anchor = MemoryAnchor::new();
        let store = protected_store(&root, &anchor);
        store.initialize().unwrap();
        add_full_policy(&store, "bot:one");
        assert_eq!(store.rollback_uncommitted_bot_policy("bot:one", false).unwrap(), true);
        assert_eq!(read_head(&root), ("committed".to_owned(), 2));
    }
}

/// ts: committed mutations read the one-way bootstrap marker once per process and still fail closed on authority loss
#[test]
fn committed_mutations_read_the_one_way_bootstrap_marker_once_per_process_and_still_fail_closed_on_authority_loss() {
    let root = TempDir::new().unwrap();
    let anchor = MemoryAnchor::new();
    let store = protected_store(&root, &anchor);
    store.initialize().unwrap();
    assert_eq!(anchor.marker_value().unwrap().phase, BootstrapMarkerPhase::Consumed);
    anchor.reset_reads();
    add_full_policy(&store, "bot:one");
    add_full_policy(&store, "bot:two");
    assert_eq!(anchor.marker.reads.load(Ordering::SeqCst), 0);
    assert!(anchor.reads.load(Ordering::SeqCst) >= 2);
    anchor.set_value(None);
    let catalog = test_catalog();
    let access =
        serde_json::json!({ "accessMode": "full", "catalogRevision": "catalog:one", "confirmedForeground": true });
    let error = store
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id: "bot:three",
            catalog: &catalog,
            access: &access,
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap_err();
    assert!(as_unavailable(&error).contains("bootstrap was consumed"), "{error}");
    assert_eq!(anchor.marker.reads.load(Ordering::SeqCst), 1);
}
